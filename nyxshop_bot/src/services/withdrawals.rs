//! Заявки исполнителей на вывод средств (ТЗ 7.10, 6.12).
//!
//! Порт Python-версии (`app/services/withdrawals.py`). Важное из ТЗ: автоматической
//! выплаты крипты нет — админ переводит USDT исполнителю вне бота и только потом
//! отмечает заявку выплаченной. Поэтому транзакция `withdraw_paid` — информационная:
//! баланс при ней не меняется, деньги пришли по внешнему каналу.
//!
//! Сумма при подаче заявки резервируется: `withdraw_hold` удерживает её на
//! `balance_executor`, и при отклонении холд возвращается (`withdraw_cancelled`).

use chrono::{DateTime, Utc};
use serde_json::json;

use crate::money::format_cents;
use crate::services::{arbitration, audit, AppState};

/// Минимальная сумма вывода по умолчанию, если MIN_WITHDRAW не задан.
const DEFAULT_MIN_WITHDRAW_CENTS: i64 = 10 * 100;

/// Статусы заявки.
pub const STATUS_PENDING: &str = "pending";
pub const STATUS_PAID: &str = "paid";
pub const STATUS_REJECTED: &str = "rejected";
/// Отменена самим исполнителем до того, как админ её увидел.
pub const STATUS_CANCELLED: &str = "cancelled";

/// Заявка на вывод.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct Withdrawal {
    pub id: i32,
    pub amount: i64,
    pub status: String,
    pub admin_id: Option<i32>,
    pub note: Option<String>,
    pub created_at: DateTime<Utc>,
    pub resolved_at: Option<DateTime<Utc>>,
    /// Кого уведомлять и как подписать заявку в карточке.
    pub executor_tg_id: Option<i64>,
    pub executor_alias: Option<String>,
}

/// Заявка из очереди админа: с именем и Telegram ID исполнителя.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct PendingWithdrawal {
    pub id: i32,
    pub amount: i64,
    pub created_at: DateTime<Utc>,
    pub executor_tg_id: i64,
    pub executor_alias: Option<String>,
}

/// Итог решения по заявке: кому и сколько.
#[derive(Debug, Clone)]
pub struct WithdrawalInfo {
    pub id: i32,
    pub amount_cents: i64,
    pub executor_tg_id: Option<i64>,
}

/// Отменить свою заявку, которую админ ещё не успел обработать.
///
/// Без отмены исполнитель, ошибшийся в сумме, держит деньги в холде до тех пор,
/// пока админ не разберётся: ни вывести, ни потратить на заказы их нельзя.
/// Холд возвращается ровно тем же движком, что и при отклонении, — сумма в
/// журнале одинаковая, отличается только инициатор.
pub async fn cancel_pending(state: &AppState, wd_id: i32, executor_id: i32) -> Result<i64, String> {
    let mut tx = state.db.inner().begin().await.map_err(|e| e.to_string())?;

    let amount: Option<i64> = sqlx::query_scalar(
        r#"
        UPDATE withdrawals
        SET status = 'cancelled',
            resolved_at = strftime('%Y-%m-%dT%H:%M:%SZ','now'),
            note = 'отменил исполнитель'
        WHERE id = $1 AND executor_id = $2 AND status = 'pending'
        RETURNING amount
        "#,
    )
    .bind(wd_id)
    .bind(executor_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(|e| e.to_string())?;

    let Some(amount) = amount else {
        tx.rollback().await.ok();
        return Err("Заявка уже обработана или её не существует".into());
    };

    let balance_after: i64 = sqlx::query_scalar(
        r#"
        UPDATE users
        SET balance_executor = balance_executor + $1,
            updated_at = strftime('%Y-%m-%dT%H:%M:%SZ','now')
        WHERE id = $2
        RETURNING balance_executor
        "#,
    )
    .bind(amount)
    .bind(executor_id)
    .fetch_one(&mut *tx)
    .await
    .map_err(|e| e.to_string())?;

    if let Err(e) = sqlx::query(
        r#"
        INSERT INTO transactions (user_id, type, amount, balance_after, meta, created_at)
        VALUES ($1, 'withdraw_cancelled', $2, $3, $4, strftime('%Y-%m-%dT%H:%M:%SZ','now'))
        "#,
    )
    .bind(executor_id)
    .bind(amount)
    .bind(balance_after)
    .bind(json!({ "withdrawal_id": wd_id }).to_string())
    .execute(&mut *tx)
    .await
    .map_err(|e| e.to_string())
    {
        tx.rollback().await.ok();
        return Err(e.to_string());
    }

    tx.commit().await.map_err(|e| e.to_string())?;

    tracing::info!(
        "вывод #{wd_id} на {} USDT отменён исполнителем, холд возвращён",
        format_cents(amount)
    );

    Ok(amount)
}

// ============================================================
// Чтение
// ============================================================

/// Очередь заявок на вывод (Python: `pending_list`).
pub async fn pending_list(state: &AppState) -> Result<Vec<PendingWithdrawal>, sqlx::Error> {
    sqlx::query_as::<_, PendingWithdrawal>(
        r#"
        SELECT w.id, w.amount, w.created_at,
               u.tg_id AS executor_tg_id, u.executor_alias
        FROM withdrawals w
        JOIN users u ON u.id = w.executor_id
        WHERE w.status = 'pending'
        ORDER BY w.id
        "#,
    )
    .fetch_all(state.db.inner())
    .await
}

/// Заявка по ID.
pub async fn get(state: &AppState, wd_id: i32) -> Result<Option<Withdrawal>, sqlx::Error> {
    sqlx::query_as::<_, Withdrawal>(
        r#"
        SELECT w.id, w.amount, w.status, w.admin_id, w.note, w.created_at, w.resolved_at,
               u.tg_id AS executor_tg_id, u.executor_alias
        FROM withdrawals w
        LEFT JOIN users u ON u.id = w.executor_id
        WHERE w.id = $1
        "#,
    )
    .bind(wd_id)
    .fetch_optional(state.db.inner())
    .await
}

/// История заявок исполнителя (для его экрана вывода).
pub async fn list_for_executor(
    state: &AppState,
    executor_id: i32,
) -> Result<Vec<Withdrawal>, sqlx::Error> {
    sqlx::query_as::<_, Withdrawal>(
        r#"
        SELECT w.id, w.amount, w.status, w.admin_id, w.note, w.created_at, w.resolved_at,
               u.tg_id AS executor_tg_id, u.executor_alias
        FROM withdrawals w
        LEFT JOIN users u ON u.id = w.executor_id
        WHERE w.executor_id = $1
        ORDER BY id DESC
        LIMIT 10
        "#,
    )
    .bind(executor_id)
    .fetch_all(state.db.inner())
    .await
}

/// Минимальная сумма вывода в центах: MIN_WITHDRAW из окружения.
pub fn min_withdraw_cents(state: &AppState) -> i64 {
    match arbitration::parse_amount_cents(&state.settings.min_withdraw) {
        Some(cents) if cents > 0 => cents,
        _ => DEFAULT_MIN_WITHDRAW_CENTS,
    }
}

// ============================================================
// Действия
// ============================================================

/// Заявка исполнителя на вывод. Сумма резервируется на балансе (hold).
///
/// Возвращает ID созданной заявки.
pub async fn request(state: &AppState, executor_id: i32, amount_cents: i64) -> Result<i64, String> {
    if amount_cents <= 0 {
        return Err("Сумма вывода должна быть положительной".into());
    }
    crate::services::executors::ensure_active_executor(state, executor_id).await?;

    let min = min_withdraw_cents(state);
    if amount_cents < min {
        return Err(format!(
            "Минимальная сумма вывода: {} USDT",
            format_cents(min)
        ));
    }

    let mut tx = state.db.inner().begin().await.map_err(|e| e.to_string())?;

    // Первым идёт UPDATE: холд забирает сумму атомарно и не даёт балансу
    // уйти в минус, а транзакция не начинается с чтения (SQLITE_BUSY_SNAPSHOT).
    let balance_after: Option<i64> = sqlx::query_scalar(
        r#"
        UPDATE users
        SET balance_executor = balance_executor - $1,
            updated_at = strftime('%Y-%m-%dT%H:%M:%SZ','now')
        WHERE id = $2 AND balance_executor >= $1
        RETURNING balance_executor
        "#,
    )
    .bind(amount_cents)
    .bind(executor_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(|e| e.to_string())?;

    let Some(balance_after) = balance_after else {
        tx.rollback().await.ok();
        return Err("Недостаточно средств на балансе исполнителя".into());
    };

    // Заявку заводим раньше строки журнала: запись в журнале обязана говорить,
    // какого именно вывода касается холд. Без id сверка не отличит один вывод
    // от другого, а их у исполнителя может быть несколько.
    let wd_id: i64 = match sqlx::query_scalar(
        r#"
        INSERT INTO withdrawals (executor_id, amount, status, created_at)
        VALUES ($1, $2, 'pending', strftime('%Y-%m-%dT%H:%M:%SZ','now'))
        RETURNING id
        "#,
    )
    .bind(executor_id)
    .bind(amount_cents)
    .fetch_one(&mut *tx)
    .await
    {
        Ok(id) => id,
        Err(e) => {
            tx.rollback().await.ok();
            return Err(e.to_string());
        }
    };

    if let Err(e) = sqlx::query(
        r#"
        INSERT INTO transactions (user_id, type, amount, balance_after, meta, created_at)
        VALUES ($1, 'withdraw_hold', $2, $3, $4, strftime('%Y-%m-%dT%H:%M:%SZ','now'))
        "#,
    )
    .bind(executor_id)
    .bind(-amount_cents)
    .bind(balance_after)
    .bind(json!({ "kind": "withdraw_hold", "withdrawal_id": wd_id }).to_string())
    .execute(&mut *tx)
    .await
    .map_err(|e| e.to_string())
    {
        tx.rollback().await.ok();
        return Err(e.to_string());
    }

    tx.commit().await.map_err(|e| e.to_string())?;

    tracing::info!(
        "исполнитель {executor_id}: холд {} USDT на вывод #{wd_id}",
        format_cents(amount_cents)
    );
    Ok(wd_id)
}

/// Отметить заявку выплаченной.
///
/// Реальный перевод USDT админ делает вне бота; здесь только фиксируем факт.
pub async fn mark_paid(
    state: &AppState,
    wd_id: i32,
    admin_id: i32,
    note: Option<&str>,
) -> Result<WithdrawalInfo, String> {
    let mut tx = state.db.inner().begin().await.map_err(|e| e.to_string())?;

    let row: Option<(i32, i64)> = sqlx::query_as(
        r#"
        UPDATE withdrawals
        SET status = 'paid', admin_id = $2, note = $3,
            resolved_at = strftime('%Y-%m-%dT%H:%M:%SZ','now')
        WHERE id = $1 AND status = 'pending'
        RETURNING executor_id, amount
        "#,
    )
    .bind(wd_id)
    .bind(admin_id)
    .bind(note)
    .fetch_optional(&mut *tx)
    .await
    .map_err(|e| e.to_string())?;

    let Some((executor_id, amount)) = row else {
        tx.rollback().await.ok();
        return Err("Заявка уже обработана".into());
    };

    // Холд уже списал сумму и записал её в журнал. Запись о выплате —
    // информационная: amount = 0, иначе журнал показал бы два списания там,
    // где деньги ушли один раз, и сверка обязана была бы вырезать весь тип.
    let balance_after: i64 = sqlx::query_scalar("SELECT balance_executor FROM users WHERE id = $1")
        .bind(executor_id)
        .fetch_one(&mut *tx)
        .await
        .map_err(|e| e.to_string())?;

    if let Err(e) = sqlx::query(
        r#"
        INSERT INTO transactions (user_id, type, amount, balance_after, meta, created_at)
        VALUES ($1, 'withdraw_paid', 0, $2, $3, strftime('%Y-%m-%dT%H:%M:%SZ','now'))
        "#,
    )
    .bind(executor_id)
    .bind(balance_after)
    .bind(json!({ "withdrawal_id": wd_id, "paid_cents": amount }).to_string())
    .execute(&mut *tx)
    .await
    .map_err(|e| e.to_string())
    {
        tx.rollback().await.ok();
        return Err(e.to_string());
    }

    if let Err(e) = audit::log(
        &mut tx,
        admin_id,
        "withdraw_paid",
        Some("withdrawal"),
        Some(wd_id as i64),
        json!({ "amount_cents": amount, "note": note }),
    )
    .await
    {
        tx.rollback().await.ok();
        return Err(e.to_string());
    }

    let executor_tg_id = fetch_executor(&mut tx, executor_id).await?;

    tx.commit().await.map_err(|e| e.to_string())?;

    tracing::info!(
        "вывод #{wd_id} на {} USDT отмечен выплаченным",
        format_cents(amount)
    );

    Ok(WithdrawalInfo {
        id: wd_id,
        amount_cents: amount,
        executor_tg_id,
    })
}

/// Отклонить заявку: холд возвращается на баланс исполнителя.
pub async fn reject(
    state: &AppState,
    wd_id: i32,
    admin_id: i32,
    reason: &str,
) -> Result<WithdrawalInfo, String> {
    let reason = reason.trim();
    if reason.is_empty() {
        return Err("Причина отклонения обязательна".into());
    }

    let mut tx = state.db.inner().begin().await.map_err(|e| e.to_string())?;

    let row: Option<(i32, i64)> = sqlx::query_as(
        r#"
        UPDATE withdrawals
        SET status = 'rejected', admin_id = $2, note = $3,
            resolved_at = strftime('%Y-%m-%dT%H:%M:%SZ','now')
        WHERE id = $1 AND status = 'pending'
        RETURNING executor_id, amount
        "#,
    )
    .bind(wd_id)
    .bind(admin_id)
    .bind(reason)
    .fetch_optional(&mut *tx)
    .await
    .map_err(|e| e.to_string())?;

    let Some((executor_id, amount)) = row else {
        tx.rollback().await.ok();
        return Err("Заявка уже обработана".into());
    };

    // Возврат холда на баланс исполнителя.
    let balance_after: i64 = sqlx::query_scalar(
        r#"
        UPDATE users
        SET balance_executor = balance_executor + $1,
            updated_at = strftime('%Y-%m-%dT%H:%M:%SZ','now')
        WHERE id = $2
        RETURNING balance_executor
        "#,
    )
    .bind(amount)
    .bind(executor_id)
    .fetch_one(&mut *tx)
    .await
    .map_err(|e| e.to_string())?;

    if let Err(e) = sqlx::query(
        r#"
        INSERT INTO transactions (user_id, type, amount, balance_after, meta, created_at)
        VALUES ($1, 'withdraw_cancelled', $2, $3, $4, strftime('%Y-%m-%dT%H:%M:%SZ','now'))
        "#,
    )
    .bind(executor_id)
    .bind(amount)
    .bind(balance_after)
    .bind(json!({ "withdrawal_id": wd_id }).to_string())
    .execute(&mut *tx)
    .await
    .map_err(|e| e.to_string())
    {
        tx.rollback().await.ok();
        return Err(e.to_string());
    }

    if let Err(e) = audit::log(
        &mut tx,
        admin_id,
        "withdraw_rejected",
        Some("withdrawal"),
        Some(wd_id as i64),
        json!({ "amount_cents": amount, "reason": reason }),
    )
    .await
    {
        tx.rollback().await.ok();
        return Err(e.to_string());
    }

    let executor_tg_id = fetch_executor(&mut tx, executor_id).await?;

    tx.commit().await.map_err(|e| e.to_string())?;

    tracing::info!(
        "вывод #{wd_id} на {} USDT отклонён, холд возвращён",
        format_cents(amount)
    );

    Ok(WithdrawalInfo {
        id: wd_id,
        amount_cents: amount,
        executor_tg_id,
    })
}

/// Telegram ID исполнителя — на него отправляем итог решения по заявке.
async fn fetch_executor(
    tx: &mut sqlx::SqliteConnection,
    executor_id: i32,
) -> Result<Option<i64>, String> {
    sqlx::query_scalar::<_, i64>("SELECT tg_id FROM users WHERE id = $1")
        .bind(executor_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|e| e.to_string())
}

/// Статус заявки по-человечески.
pub fn status_text(status: &str) -> &'static str {
    match status {
        STATUS_PENDING => "на рассмотрении",
        STATUS_PAID => "выплачено",
        STATUS_REJECTED => "отклонено",
        STATUS_CANCELLED => "отменено",
        _ => "неизвестный статус",
    }
}
