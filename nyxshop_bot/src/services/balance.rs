use crate::money::format_cents;
use crate::services::AppState;

#[derive(Debug, Clone, sqlx::FromRow, Default)]
pub struct BalanceRow {
    pub balance_buyer: i64,
    pub balance_executor: i64,
}

#[derive(Debug, Clone, sqlx::FromRow, Default)]
pub struct TransactionRow {
    pub r#type: String,
    pub amount: i64,
    pub created_at: chrono::DateTime<chrono::Utc>,
}

/// Получить баланс пользователя.
pub async fn get_balance(state: &AppState, user_id: i32) -> Result<BalanceRow, sqlx::Error> {
    sqlx::query_as::<_, BalanceRow>(
        "SELECT balance_buyer, balance_executor FROM users WHERE id = $1",
    )
    .bind(user_id)
    .fetch_one(state.db.inner())
    .await
}

/// Список транзакций (последние 20).
pub async fn list_transactions(
    state: &AppState,
    user_id: i32,
) -> Result<Vec<TransactionRow>, sqlx::Error> {
    sqlx::query_as::<_, TransactionRow>(
        "SELECT type, amount, created_at FROM transactions WHERE user_id = $1 ORDER BY id DESC LIMIT 20",
    )
    .bind(user_id)
    .fetch_all(state.db.inner())
    .await
}

/// Зачисление на баланс покупателя. Идемпотентность — UNIQUE(invoice_id, type).
pub async fn credit_balance(
    state: &AppState,
    user_id: i32,
    amount: i64,
    invoice_db_id: i32,
    tx_type: &str,
) -> Result<bool, String> {
    let mut tx = state.db.inner().begin().await.map_err(|e| e.to_string())?;

    let already: Option<i32> =
        sqlx::query_scalar("SELECT id FROM transactions WHERE invoice_id = $1 AND type = $2")
            .bind(invoice_db_id)
            .bind(tx_type)
            .fetch_optional(&mut *tx)
            .await
            .map_err(|e| e.to_string())?;

    if already.is_some() {
        tx.commit().await.map_err(|e| e.to_string())?;
        return Ok(false);
    }

    let balance_after = credit_tx(
        &mut tx,
        user_id,
        amount,
        "balance_buyer",
        tx_type,
        None,
        Some(invoice_db_id),
    )
    .await?;

    tx.commit().await.map_err(|e| e.to_string())?;
    tracing::info!(
        "зачислено {} USDT user={user_id} (invoice={invoice_db_id}), баланс={}",
        format_cents(amount),
        format_cents(balance_after)
    );
    Ok(true)
}

/// Баланс покупателя и исполнителя по Telegram ID.
pub async fn get_balance_by_tg_id(state: &AppState, tg_id: i64) -> Option<(i64, i64)> {
    sqlx::query_as::<_, (i64, i64)>(
        "SELECT balance_buyer, balance_executor FROM users WHERE tg_id = $1",
    )
    .bind(tg_id)
    .fetch_optional(state.db.inner())
    .await
    .ok()
    .flatten()
}

/// Списать у пользователя с баланса в рамках открытой транзакции.
///
/// Отличается от начисления тем, что движение денег обязано быть атомарным
/// вместе с проверкой остатка: `WHERE {column} >= сумма` внутри UPDATE не даст
/// уйти в минус, если параллельный заказ списал баланс между чтением и записью.
/// Возвращает Err("не хватило"), если изменена ноль строк. Журнал пишется здесь
/// же — иначе сверка считает каждый балансовый платёж расхождением на сумму.
pub async fn debit_user_in_tx(
    tx: &mut sqlx::SqliteConnection,
    user_id: i32,
    amount: i64,
    tx_type: &str,
    order_id: Option<i32>,
    executor_side: bool,
) -> Result<i64, String> {
    if amount <= 0 {
        return Err("списание должно быть положительной суммы".into());
    }

    let column = if executor_side {
        "balance_executor"
    } else {
        "balance_buyer"
    };
    let sql = format!(
        "UPDATE users SET {column} = {column} - $1, updated_at = strftime('%Y-%m-%dT%H:%M:%SZ','now') WHERE id = $2 AND {column} >= $1 RETURNING {column}"
    );

    let rest: Option<i64> = sqlx::query_scalar(&sql)
        .bind(amount)
        .bind(user_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|e| e.to_string())?;

    let balance_after = rest.ok_or_else(|| "не хватило средств".to_string())?;

    sqlx::query(
        r#"
        INSERT INTO transactions (user_id, order_id, type, amount, balance_after, created_at)
        VALUES ($1, $2, $3, $4, $5, strftime('%Y-%m-%dT%H:%M:%SZ','now'))
        "#,
    )
    .bind(user_id)
    .bind(order_id)
    .bind(tx_type)
    .bind(-amount)
    .bind(balance_after)
    .execute(&mut *tx)
    .await
    .map_err(|e| e.to_string())?;

    Ok(balance_after)
}

/// Начислить сумму и вернуть новый баланс. Ноль — успешно и без строки журнала.
///
/// Нулевая сумма встречается по-настоящему: заказ на 1 цент при комиссии 100%
/// оставляет исполнителю 0. Если бы это читалось как ошибка, покупатель не мог
/// бы подтвердить такой заказ, и он навсегда остался бы «в работе».
pub(crate) async fn credit_tx(
    tx: &mut sqlx::SqliteConnection,
    user_id: i32,
    amount: i64,
    column: &str,
    tx_type: &str,
    order_id: Option<i32>,
    invoice_id: Option<i32>,
) -> Result<i64, String> {
    if amount < 0 {
        return Err("начисление не может быть отрицательным".into());
    }
    if amount == 0 {
        return get_balance_by_column(tx, user_id, column).await;
    }

    let sql = format!(
        "UPDATE users SET {column} = {column} + $1, updated_at = strftime('%Y-%m-%dT%H:%M:%SZ','now') WHERE id = $2 RETURNING {column}"
    );

    let balance_after: i64 = sqlx::query_scalar(&sql)
        .bind(amount)
        .bind(user_id)
        .fetch_one(&mut *tx)
        .await
        .map_err(|e| e.to_string())?;

    sqlx::query(
        r#"
        INSERT INTO transactions (user_id, order_id, invoice_id, type, amount, balance_after, created_at)
        VALUES ($1, $2, $3, $4, $5, $6, strftime('%Y-%m-%dT%H:%M:%SZ','now'))
        "#,
    )
    .bind(user_id)
    .bind(order_id)
    .bind(invoice_id)
    .bind(tx_type)
    .bind(amount)
    .bind(balance_after)
    .execute(&mut *tx)
    .await
    .map_err(|e| e.to_string())?;

    Ok(balance_after)
}

/// Текущий баланс выбранной колонки — для случая нулевой суммы.
async fn get_balance_by_column(
    tx: &mut sqlx::SqliteConnection,
    user_id: i32,
    column: &str,
) -> Result<i64, String> {
    let sql = format!("SELECT {column} FROM users WHERE id = $1");
    sqlx::query_scalar::<_, i64>(&sql)
        .bind(user_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "пользователь не найден".to_string())
}

/// Начислить пользователю в уже открытой транзакции.
pub async fn credit_user_in_tx(
    tx: &mut sqlx::SqliteConnection,
    user_id: i32,
    amount: i64,
    tx_type: &str,
    order_id: Option<i32>,
    executor_side: bool,
) -> Result<i64, String> {
    let column = if executor_side {
        "balance_executor"
    } else {
        "balance_buyer"
    };
    credit_tx(tx, user_id, amount, column, tx_type, order_id, None).await
}
