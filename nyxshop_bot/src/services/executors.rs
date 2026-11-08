//! Хранение заявок исполнителей и админские операции над исполнителями (ТЗ 7.5, 7.11).
//!
//! Ответы анкеты в `executor_applications` положить некуда: колонки для них нет,
//! а схему миграции менять нельзя. Поэтому ответы лежат в отдельной таблице
//! `executor_application_answers`, которая создаётся на лету. Так же и покупки
//! рейтинга: сколько очков купил пользователь, хранится в `rating_purchases`.
//!
//! Деньги — только целые центы, даты — строки ISO-8601, как и везде в проекте.

use serde_json::json;
use sqlx::{FromRow, SqliteConnection};
use tracing::info;

use crate::services::{audit, balance, rating, settings, AppState};

// ============================================================
// ЗАЯВКИ
// ============================================================

/// Ответы анкеты исполнителя.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct Answers {
    pub experience: String,
    pub hours: String,
    pub skills: String,
}

/// Заявка и её автор — для админского списка.
#[derive(Debug, Clone, FromRow)]
pub struct ApplicationRow {
    pub id: i32,
    pub user_id: i32,
    pub tg_id: i64,
    pub username: Option<String>,
    pub first_name: Option<String>,
    pub created_at: String,
}

/// Найденная заявка для админского действия.
#[derive(Debug, Clone, FromRow)]
pub struct ApplicationTarget {
    pub application_id: i32,
    pub tg_id: i64,
}

/// Создать заявку: запись в `executor_applications` и ответы — одной транзакцией.
pub async fn create_application(
    state: &AppState,
    user_id: i32,
    answers: &Answers,
) -> Result<i32, String> {
    let payload = serde_json::to_string(answers).unwrap_or_else(|_| "{}".to_string());

    let mut tx = state.db.inner().begin().await.map_err(|e| e.to_string())?;

    // Заявку заводим условным INSERT: отдельная проверка «нет ли уже pending»
    // перед записью оставила бы окно, в которое двойной тап создаёт две
    // одинаковые анкеты. Условие внутри INSERT атомарно со вставкой.
    let application_id: Option<i32> = sqlx::query_scalar(
        r#"
        INSERT INTO executor_applications (user_id, status, created_at)
        SELECT $1, 'pending', strftime('%Y-%m-%dT%H:%M:%SZ','now')
        WHERE NOT EXISTS (
            SELECT 1 FROM executor_applications
            WHERE user_id = $1 AND status = 'pending'
        )
        RETURNING id
        "#,
    )
    .bind(user_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(|e| e.to_string())?;

    let Some(application_id) = application_id else {
        tx.rollback().await.ok();
        return Err("Заявка уже на рассмотрении".into());
    };

    sqlx::query(
        r#"
        INSERT INTO executor_application_answers (application_id, answers, created_at)
        VALUES ($1, $2, strftime('%Y-%m-%dT%H:%M:%SZ','now'))
        "#,
    )
    .bind(application_id)
    .bind(payload)
    .execute(&mut *tx)
    .await
    .map_err(|e| e.to_string())?;

    tx.commit().await.map_err(|e| e.to_string())?;
    info!("заявка исполнителя #{application_id} от user={user_id}");
    Ok(application_id)
}

/// Есть ли у пользователя необработанная заявка.
pub async fn pending_application_id(
    state: &AppState,
    user_id: i32,
) -> Result<Option<i32>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT id FROM executor_applications WHERE user_id = $1 AND status = 'pending' ORDER BY id DESC LIMIT 1",
    )
    .bind(user_id)
    .fetch_optional(state.db.inner())
    .await
}

/// Ответы заявки (пустые, если их нет).
pub async fn application_answers(
    state: &AppState,
    application_id: i32,
) -> Result<Answers, sqlx::Error> {
    let raw: Option<String> = sqlx::query_scalar(
        "SELECT answers FROM executor_application_answers WHERE application_id = $1",
    )
    .bind(application_id)
    .fetch_optional(state.db.inner())
    .await?;
    Ok(raw
        .and_then(|text| serde_json::from_str::<Answers>(&text).ok())
        .unwrap_or_default())
}

/// Заявки со статусом (для админского списка).
pub async fn list_applications(
    state: &AppState,
    status: &str,
) -> Result<Vec<ApplicationRow>, sqlx::Error> {
    sqlx::query_as::<_, ApplicationRow>(
        r#"
        SELECT a.id, a.user_id, u.tg_id, u.username, u.first_name, a.created_at
        FROM executor_applications a
        JOIN users u ON u.id = a.user_id
        WHERE a.status = $1
        ORDER BY a.id DESC
        LIMIT 50
        "#,
    )
    .bind(status)
    .fetch_all(state.db.inner())
    .await
}

/// Найти заявку по номеру.
///
/// Номер в колбэке — id самой заявки. Искать по `user_id` нельзя: нумерации
/// пользователей и заявок независимы, и «одобрить Васю» попадало в Петю.
pub async fn resolve_application(
    state: &AppState,
    application_id: i32,
) -> Result<Option<ApplicationTarget>, sqlx::Error> {
    sqlx::query_as::<_, ApplicationTarget>(
        r#"
        SELECT a.id AS application_id, u.tg_id
        FROM executor_applications a
        JOIN users u ON u.id = a.user_id
        WHERE a.id = $1 AND a.status = 'pending'
        "#,
    )
    .bind(application_id)
    .fetch_optional(state.db.inner())
    .await
}

/// Одобрить заявку: роль исполнителя и уникальный псевдоним.
///
/// Алиас вида `Executor-000`; если такой уже есть — берётся следующий свободный.
pub async fn approve_application(
    state: &AppState,
    application_id: i32,
    admin_id: i32,
) -> Result<(i32, String), String> {
    let mut tx = state.db.inner().begin().await.map_err(|e| e.to_string())?;

    // Сначала запись: транзакция в SQLite отложенная, и чтение до записи
    // может отлететь с SQLITE_BUSY_SNAPSHOT.
    let user_id: Option<i32> = sqlx::query_scalar(
        r#"
        UPDATE executor_applications
        SET status = 'approved', admin_id = $2, resolved_at = strftime('%Y-%m-%dT%H:%M:%SZ','now')
        WHERE id = $1 AND status = 'pending'
        RETURNING user_id
        "#,
    )
    .bind(application_id)
    .bind(admin_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(|e| e.to_string())?;

    let Some(user_id) = user_id else {
        tx.rollback().await.ok();
        return Err("Заявка уже обработана".into());
    };

    let alias = next_alias(&mut tx).await?;
    let assigned: Option<String> = sqlx::query_scalar(
        r#"
        UPDATE users
        SET is_executor = 1, executor_alias = COALESCE(executor_alias, $2),
            updated_at = strftime('%Y-%m-%dT%H:%M:%SZ','now')
        WHERE id = $1
        RETURNING executor_alias
        "#,
    )
    .bind(user_id)
    .bind(&alias)
    .fetch_optional(&mut *tx)
    .await
    .map_err(|e| e.to_string())?
    .flatten();

    audit::log(
        &mut tx,
        admin_id,
        "executor_approve",
        Some("user"),
        Some(user_id as i64),
        json!({ "application_id": application_id, "alias": assigned }),
    )
    .await
    .map_err(|e| e.to_string())?;

    tx.commit().await.map_err(|e| e.to_string())?;
    Ok((user_id, assigned.unwrap_or(alias)))
}

/// Отклонить заявку.
pub async fn reject_application(
    state: &AppState,
    application_id: i32,
    admin_id: i32,
) -> Result<i32, String> {
    let mut tx = state.db.inner().begin().await.map_err(|e| e.to_string())?;

    let user_id: Option<i32> = sqlx::query_scalar(
        r#"
        UPDATE executor_applications
        SET status = 'rejected', admin_id = $2, resolved_at = strftime('%Y-%m-%dT%H:%M:%SZ','now')
        WHERE id = $1 AND status = 'pending'
        RETURNING user_id
        "#,
    )
    .bind(application_id)
    .bind(admin_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(|e| e.to_string())?;

    let Some(user_id) = user_id else {
        tx.rollback().await.ok();
        return Err("Заявка уже обработана".into());
    };

    audit::log(
        &mut tx,
        admin_id,
        "executor_reject",
        Some("user"),
        Some(user_id as i64),
        json!({ "application_id": application_id }),
    )
    .await
    .map_err(|e| e.to_string())?;

    tx.commit().await.map_err(|e| e.to_string())?;
    Ok(user_id)
}

/// Следующий свободный псевдоним `Executor-NNN`.
async fn next_alias(conn: &mut SqliteConnection) -> Result<String, String> {
    let taken: Vec<String> = sqlx::query_scalar(
        "SELECT executor_alias FROM users WHERE executor_alias LIKE 'Executor-%'",
    )
    .fetch_all(conn)
    .await
    .map_err(|e| e.to_string())?;

    let mut used = [false; 1000];
    for alias in taken {
        if let Some(num) = alias
            .strip_prefix("Executor-")
            .and_then(|rest| rest.parse::<usize>().ok())
        {
            if num < used.len() {
                used[num] = true;
            }
        }
    }

    for (num, busy) in used.iter().enumerate() {
        if !busy {
            return Ok(format!("Executor-{num:03}"));
        }
    }
    Err("Свободных псевдонимов не осталось".into())
}

// ============================================================
// ИСПОЛНИТЕЛИ
// ============================================================

/// Исполнитель — для админского списка.
#[derive(Debug, Clone, FromRow)]
pub struct ExecutorRow {
    pub id: i32,
    pub tg_id: i64,
    pub username: Option<String>,
    pub first_name: Option<String>,
    pub executor_alias: Option<String>,
    pub rating_points: i32,
    pub is_blocked: bool,
    pub balance_executor: i64,
}

/// Все исполнители (последние 50).
pub async fn list_executors(state: &AppState) -> Result<Vec<ExecutorRow>, sqlx::Error> {
    sqlx::query_as::<_, ExecutorRow>(
        r#"
        SELECT id, tg_id, username, first_name, executor_alias, rating_points, is_blocked, balance_executor
        FROM users
        WHERE is_executor = 1
        ORDER BY id DESC
        LIMIT 50
        "#,
    )
    .fetch_all(state.db.inner())
    .await
}

/// Исполнитель активен: роль есть и блокировки нет.
///
/// Проверка живёт в сервисе, а не в хендлере, потому что путей два: экранный
/// колбэк и фоновое закрытие оплаты. Заблокированный исполнитель не должен ни
/// двигать свои заказы, ни выводить заработанное.
pub async fn ensure_active_executor(state: &AppState, user_id: i32) -> Result<(), String> {
    let row: Option<(bool, bool)> =
        sqlx::query_as("SELECT is_executor, is_blocked FROM users WHERE id = $1")
            .bind(user_id)
            .fetch_optional(state.db.inner())
            .await
            .map_err(|e| e.to_string())?;

    match row {
        Some((true, false)) => Ok(()),
        Some((true, true)) => Err("аккаунт исполнителя заблокирован".into()),
        Some((false, _)) => Err("нужно сначала стать исполнителем".into()),
        None => Err("исполнитель не найден".into()),
    }
}

/// Псевдоним исполнителя.
pub async fn alias(state: &AppState, user_id: i32) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar("SELECT executor_alias FROM users WHERE id = $1")
        .bind(user_id)
        .fetch_optional(state.db.inner())
        .await
}

/// Telegram ID пользователя по внутреннему id.
pub async fn tg_id(state: &AppState, user_id: i32) -> Result<Option<i64>, sqlx::Error> {
    sqlx::query_scalar("SELECT tg_id FROM users WHERE id = $1")
        .bind(user_id)
        .fetch_optional(state.db.inner())
        .await
}

/// Заблокировать или разблокировать исполнителя.
pub async fn set_blocked(
    state: &AppState,
    user_id: i32,
    blocked: bool,
    admin_id: Option<i32>,
) -> Result<(), String> {
    let mut tx = state.db.inner().begin().await.map_err(|e| e.to_string())?;

    let updated = sqlx::query(
        r#"
        UPDATE users
        SET is_blocked = $2, updated_at = strftime('%Y-%m-%dT%H:%M:%SZ','now')
        WHERE id = $1
        "#,
    )
    .bind(user_id)
    .bind(blocked)
    .execute(&mut *tx)
    .await
    .map_err(|e| e.to_string())?
    .rows_affected();

    if updated == 0 {
        tx.rollback().await.ok();
        return Err("Исполнитель не найден".into());
    }

    if let Some(admin_id) = admin_id {
        audit::log(
            &mut tx,
            admin_id,
            if blocked {
                "executor_block"
            } else {
                "executor_unblock"
            },
            Some("user"),
            Some(user_id as i64),
            json!({}),
        )
        .await
        .map_err(|e| e.to_string())?;
    }

    tx.commit().await.map_err(|e| e.to_string())?;
    Ok(())
}

/// Поправить рейтинг исполнителя: от 0 до rating_max.
pub async fn adjust_rating(
    state: &AppState,
    user_id: i32,
    delta: i64,
    admin_id: Option<i32>,
) -> Result<i64, String> {
    // Настройки читаем до транзакции: внутри неё ходить в пул нельзя.
    let max = settings::count(state, "rating_max").await;

    let mut tx = state.db.inner().begin().await.map_err(|e| e.to_string())?;

    let new_rating: Option<i64> = sqlx::query_scalar(
        r#"
        UPDATE users
        SET rating_points = MAX(0, MIN(rating_points + $1, $2)),
            updated_at = strftime('%Y-%m-%dT%H:%M:%SZ','now')
        WHERE id = $3
        RETURNING rating_points
        "#,
    )
    .bind(delta)
    .bind(max)
    .bind(user_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(|e| e.to_string())?;

    let Some(new_rating) = new_rating else {
        tx.rollback().await.ok();
        return Err("Исполнитель не найден".into());
    };

    if let Some(admin_id) = admin_id {
        audit::log(
            &mut tx,
            admin_id,
            "rating_adjust",
            Some("user"),
            Some(user_id as i64),
            json!({ "delta": delta, "new": new_rating }),
        )
        .await
        .map_err(|e| e.to_string())?;
    }

    tx.commit().await.map_err(|e| e.to_string())?;
    Ok(new_rating)
}

/// Заказы исполнителя, которые надо увести в арбитраж при блокировке.
pub async fn active_order_ids(state: &AppState, executor_id: i32) -> Result<Vec<i32>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT id FROM orders WHERE executor_id = $1 AND status IN ('taken', 'done', 'cancel_requested')",
    )
    .bind(executor_id)
    .fetch_all(state.db.inner())
    .await
}

// ============================================================
// ЗАКАЗЫ
// ============================================================

/// Карточка заказа для экранов исполнителя: участники, суммы, статус.
///
/// Username покупателя здесь нет намеренно: контакты между сторонами показывать
/// нельзя (правила исполнителей), а для экранов он не нужен.
#[derive(Debug, Clone, FromRow)]
pub struct OrderCard {
    pub buyer_id: i32,
    pub executor_id: Option<i32>,
    pub status: String,
    pub price: i64,
    pub executor_amount: i64,
    pub product_title: Option<String>,
    pub category_title: Option<String>,
    pub buyer_tg_id: i64,
    pub executor_tg_id: Option<i64>,
}

/// Заказ по номеру (без ограничения по покупателю).
pub async fn order_card(state: &AppState, order_id: i32) -> Result<Option<OrderCard>, sqlx::Error> {
    sqlx::query_as::<_, OrderCard>(
        r#"
        SELECT o.buyer_id, o.executor_id, o.status, o.price, o.executor_amount,
               p.title AS product_title, c.title AS category_title,
               bu.tg_id AS buyer_tg_id,
               ex.tg_id AS executor_tg_id
        FROM orders o
        JOIN products p ON p.id = o.product_id
        LEFT JOIN categories c ON c.id = p.category_id
        JOIN users bu ON bu.id = o.buyer_id
        LEFT JOIN users ex ON ex.id = o.executor_id
        WHERE o.id = $1
        "#,
    )
    .bind(order_id)
    .fetch_optional(state.db.inner())
    .await
}

/// Отмена опубликованного заказа покупателем: статус и возврат денег.
///
/// До принятия заказа исполнителем отменять может только покупатель, и
/// деньги возвращаются на баланс (как при согласованной отмене).
pub async fn cancel_published_order(
    state: &AppState,
    order_id: i32,
    buyer_id: i32,
) -> Result<i64, String> {
    let mut tx = state.db.inner().begin().await.map_err(|e| e.to_string())?;

    let row: Option<(i32, i64)> = sqlx::query_as(
        r#"
        UPDATE orders
        SET status = 'cancelled', cancelled_at = strftime('%Y-%m-%dT%H:%M:%SZ','now'),
            updated_at = strftime('%Y-%m-%dT%H:%M:%SZ','now')
        WHERE id = $1 AND buyer_id = $2 AND status = 'published'
        RETURNING buyer_id, price
        "#,
    )
    .bind(order_id)
    .bind(buyer_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(|e| e.to_string())?;

    let Some((buyer_id, price)) = row else {
        tx.rollback().await.ok();
        return Err("Заказ уже нельзя отменить".into());
    };

    balance::credit_user_in_tx(&mut tx, buyer_id, price, "refund", Some(order_id), false).await?;

    // Счёт на оплату гасим: оплата после отмены ушла бы в никуда.
    sqlx::query(
        "UPDATE invoices SET status = 'expired' WHERE order_id = $1 AND status = 'created'",
    )
    .bind(order_id)
    .execute(&mut *tx)
    .await
    .map_err(|e| e.to_string())?;

    crate::services::promo::release(&mut tx, order_id)
        .await
        .map_err(|e| e.to_string())?;

    tx.commit().await.map_err(|e| e.to_string())?;
    Ok(price)
}

// ============================================================
// РЕЙТИНГ: ПОКУПКА ОЧКОВ
// ============================================================

#[derive(Debug, serde::Deserialize)]
struct CryptoPayInvoice {
    invoice_id: i64,
    #[serde(default)]
    pay_url: String,
    #[serde(default)]
    bot_invoice_url: String,
}

#[derive(Debug, serde::Deserialize)]
struct CryptoPayResponse<T> {
    ok: bool,
    result: Option<T>,
}

/// Счёт CryptoBot. Дублирует помощник из payments.rs: там он приватный, а
/// payments.rs в этой задаче не трогаем.
async fn create_cryptopay_invoice(
    state: &AppState,
    amount_cents: i64,
    description: &str,
    payload: &str,
) -> Result<(String, String), String> {
    let client = reqwest::Client::new();
    let response = client
        .post(format!(
            "{}/createInvoice",
            state.settings.cryptopay_api_url.trim_end_matches('/')
        ))
        .header("Crypto-Pay-API-Token", &state.settings.cryptopay_api_token)
        .json(&serde_json::json!({
            "asset": state.settings.cryptopay_asset,
            "amount": crate::money::format_cents(amount_cents),
            "description": description,
            "payload": payload,
        }))
        .timeout(std::time::Duration::from_secs(30))
        .send()
        .await
        .map_err(|e| format!("CryptoPay: сеть недоступна ({e})"))?;

    let body: CryptoPayResponse<CryptoPayInvoice> = response
        .json()
        .await
        .map_err(|e| format!("CryptoPay: не удалось разобрать ответ ({e})"))?;

    if !body.ok {
        return Err("CryptoPay не создал счёт".into());
    }
    let invoice = body.result.ok_or("CryptoPay вернул пустой счёт")?;

    let pay_url = if !invoice.bot_invoice_url.is_empty() {
        invoice.bot_invoice_url
    } else {
        invoice.pay_url
    };
    if pay_url.is_empty() {
        return Err("CryptoPay не вернул ссылку на оплату".into());
    }

    Ok((invoice.invoice_id.to_string(), pay_url))
}

/// Выставить счёт на покупку очков рейтинга.
///
/// Возвращает `(ссылка на оплату, сумма в центах)`. Счёт падает в invoices с
/// purpose `rating_purchase`, а число очков — в rating_purchases: зачислять
/// их должен тот, кто закрывает счёт (см. `settle_rating_purchase`).
pub async fn create_rating_invoice(
    state: &AppState,
    user_id: i32,
    points: i64,
) -> Result<(String, i64), String> {
    let amount = rating::rating_purchase_price(state, points).await;
    if amount <= 0 {
        return Err("Цена очков рейтинга не задана".into());
    }

    let (external_id, pay_url) = create_cryptopay_invoice(
        state,
        amount,
        &format!("NyxShop — покупка рейтинга ({points} очк.)"),
        &format!("rating:{user_id}:{points}"),
    )
    .await?;

    // Настройки читаем до транзакции: запрос к пулу поверх открытой write-
    // транзакции в SQLite блокирует всю базу.
    let max = settings::count(state, "rating_max").await;

    let mut tx = state.db.inner().begin().await.map_err(|e| e.to_string())?;

    sqlx::query(
        r#"
        INSERT INTO invoices (external_id, purpose, user_id, amount, asset, pay_url, status, created_at)
        VALUES ($1, 'rating_purchase', $2, $3, $4, $5, 'created', strftime('%Y-%m-%dT%H:%M:%SZ','now'))
        ON CONFLICT (external_id) DO UPDATE SET status = 'created', paid_at = NULL
        "#,
    )
    .bind(&external_id)
    .bind(user_id)
    .bind(amount)
    .bind(&state.settings.cryptopay_asset)
    .bind(&pay_url)
    .execute(&mut *tx)
    .await
    .map_err(|e| e.to_string())?;

    // Потолок проверяет сама вставка, а не код до неё: между «можно купить» и
    // этой строкой встаёт вторая заявка на те же очки, зачисление второй упирается
    // в максимум, и деньги остаются взятыми за ничего.
    let rows = match claim_rating_purchase(&mut tx, &external_id, user_id, points, max).await {
        Ok(rows) => rows,
        Err(e) => {
            tx.rollback().await.ok();
            return Err(e.to_string());
        }
    };

    if rows == 0 {
        tx.rollback().await.ok();
        return Err("до потолка рейтинга не хватает — уменьши количество очков".into());
    }

    tx.commit().await.map_err(|e| e.to_string())?;
    info!("счёт на рейтинг: user={user_id}, очков={points}, сумма={amount} центов");
    Ok((pay_url, amount))
}

/// Заявка на покупку очков, если она влезает в потолок рейтинга.
///
/// Возвращает 0 строк, когда не влезает: сумма уже начисленных очков, очков
/// неоплаченных заявок и этой покупки больше максимума. Неоплаченной считаем
/// заявку, пока жив её счёт, — просроченный никто не оплатит, и он держал бы
/// потолок занятым вечно.
pub(crate) async fn claim_rating_purchase(
    tx: &mut SqliteConnection,
    external_id: &str,
    user_id: i32,
    points: i64,
    max: i64,
) -> Result<u64, sqlx::Error> {
    sqlx::query(
        r#"
        INSERT INTO rating_purchases (external_id, user_id, points, status, created_at)
        SELECT $1, $2, $3, 'created', strftime('%Y-%m-%dT%H:%M:%SZ','now')
        WHERE (SELECT COALESCE(rating_points, 0) FROM users WHERE id = $2)
            + (SELECT COALESCE(SUM(rp.points), 0) FROM rating_purchases rp
               JOIN invoices i ON i.external_id = rp.external_id
               WHERE rp.user_id = $2 AND rp.status = 'created' AND i.status = 'created')
            + $3 <= $4
        ON CONFLICT (external_id) DO UPDATE SET points = $3, status = 'created'
        "#,
    )
    .bind(external_id)
    .bind(user_id)
    .bind(points)
    .bind(max)
    .execute(tx)
    .await
    .map(|result| result.rows_affected())
}

/// Итог зачисления покупки рейтинга: сколько очков реально начислено и сколько
/// денег пришлось вернуть из-за потолка.
#[derive(Debug, Default)]
pub struct RatingSettlement {
    pub granted: i64,
    pub refunded: i64,
}

/// Зачесть очки рейтинга за оплаченный счёт.
///
/// Вызывать из обработчика оплаты счётов (purpose `rating_purchase`).
/// Нулевой `granted` — счёт уже был зачтён или неизвестен.
pub async fn settle_rating_purchase(
    state: &AppState,
    external_id: &str,
) -> Result<RatingSettlement, String> {
    let max = settings::count(state, "rating_max").await;

    let mut tx = state.db.inner().begin().await.map_err(|e| e.to_string())?;

    // Сначала запись: UPDATE ... WHERE status='created' защищает от двойного
    // зачисления, если оплата придёт повторно.
    let row: Option<(i32, i64)> = sqlx::query_as(
        r#"
        UPDATE rating_purchases
        SET status = 'paid'
        WHERE external_id = $1 AND status = 'created'
        RETURNING user_id, points
        "#,
    )
    .bind(external_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(|e| e.to_string())?;

    let Some((user_id, points)) = row else {
        tx.rollback().await.ok();
        return Ok(RatingSettlement::default());
    };

    let before: i64 = sqlx::query_scalar("SELECT rating_points FROM users WHERE id = $1")
        .bind(user_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|e| e.to_string())?
        .unwrap_or(0);

    // Покупка очков никогда не уменьшает рейтинг: админ мог опустить rating_max
    // ниже уже начисленного, и без MAX(…) «зачисление» срезало бы очки человеку,
    // который их заработал раньше.
    let after: i64 = sqlx::query_scalar(
        r#"
        UPDATE users
        SET rating_points = MAX(rating_points, MIN(rating_points + $1, $2)),
            updated_at = strftime('%Y-%m-%dT%H:%M:%SZ','now')
        WHERE id = $3
        RETURNING rating_points
        "#,
    )
    .bind(points)
    .bind(max)
    .bind(user_id)
    .fetch_one(&mut *tx)
    .await
    .map_err(|e| e.to_string())?;

    let granted = (after - before).max(0);

    // Потолок срезал часть купленных очков, а за них уже заплатили: рапортовать
    // «начислено» было бы враньём, а молчать — значит оставить чужие деньги у
    // себя. Несчитанные очки возвращаем на баланс тем же платежом.
    let mut refunded = 0i64;
    if granted < points {
        let invoice: Option<(i32, i64)> =
            sqlx::query_as("SELECT id, amount FROM invoices WHERE external_id = $1")
                .bind(external_id)
                .fetch_optional(&mut *tx)
                .await
                .map_err(|e| e.to_string())?;

        if let Some((invoice_id, amount)) = invoice {
            // Несчитанных очков не может быть больше купленных, а возврата —
            // больше взятого: любая из этих границ при сбое данных превратилась бы
            // в печать денег.
            let share = (points - granted).clamp(0, points);
            // Центы — пропорционально несчитанным очкам, округление вниз: в
            // пользу сервиса, но никогда в ущерб уже заплаченному. i128, потому
            // что цена за сотни очков в умножении легко переполняет i64.
            refunded = (((amount as i128 * share as i128) / points as i128).min(i64::MAX as i128)
                as i64)
                .clamp(0, amount);
            if refunded > 0 {
                crate::services::balance::credit_tx(
                    &mut tx,
                    user_id,
                    refunded,
                    "balance_buyer",
                    "refund",
                    None,
                    Some(invoice_id),
                )
                .await?;
            }
        }
    }

    tx.commit().await.map_err(|e| e.to_string())?;
    info!("зачислено {granted} очков рейтинга user={user_id} (куплено {points})");

    if refunded > 0 {
        let _ = state.alerts.send(format!(
            "{} Покупка рейтинга: пользователь {user_id} заплатил за {points} очков, начислено {granted} — помешал потолок {max}. Разницу {} USDT вернули на баланс.",
            crate::emojis::ce(&crate::emojis::ALERT),
            crate::money::format_cents(refunded)
        ));
    }
    Ok(RatingSettlement { granted, refunded })
}
