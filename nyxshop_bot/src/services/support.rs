//! Тикеты поддержки (ТЗ 7.12, 6.17).
//!
//! Портировано из `app/models/support.py` и `app/handlers/common/support.py`:
//! один открытый тикет на пользователя, сообщения с ролью отправителя,
//! привязка тикета к заказу и закрытие тикета админом.

use tracing::info;

use crate::services::AppState;

/// Тикет открыт.
pub const STATUS_OPEN: &str = "open";
/// Тикет закрыт админом.
pub const STATUS_CLOSED: &str = "closed";

/// Сообщение от пользователя.
pub const ROLE_USER: &str = "user";
/// Сообщение от администратора.
pub const ROLE_ADMIN: &str = "admin";

/// Тикет поддержки (`support_tickets`).
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct SupportTicket {
    pub id: i32,
    pub status: String,
    pub admin_id: Option<i32>,
    pub created_at: String,
    pub closed_at: Option<String>,
    pub order_id: Option<i32>,
}

/// Сообщение в тикете (`support_messages`).
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct SupportMessage {
    pub sender_role: String,
    pub content_type: String,
    pub text: Option<String>,
    pub created_at: String,
}

/// Открыть тикет поддержки или продолжить уже открытый.
///
/// Открытый тикет на пользователя всегда один: новый не заводится, пока
/// старый не закрыт. Заказ привязывается к тому тикету, который уже открыт.
pub async fn open_ticket(
    state: &AppState,
    user_id: i32,
    order_id: Option<i32>,
) -> Result<i32, String> {
    // Поиск идёт вне транзакции: SELECT в начале транзакции в SQLite может
    // отлететь с SQLITE_BUSY_SNAPSHOT.
    let existing: Option<(i32, Option<i32>)> = sqlx::query_as(
        r#"
        SELECT id, order_id FROM support_tickets
        WHERE user_id = $1 AND status = 'open'
        ORDER BY id DESC
        LIMIT 1
        "#,
    )
    .bind(user_id)
    .fetch_optional(state.db.inner())
    .await
    .map_err(|e| e.to_string())?;

    if let Some((ticket_id, _)) = existing {
        if let Some(order) = order_id {
            sqlx::query("UPDATE support_tickets SET order_id = $1 WHERE id = $2")
                .bind(order)
                .bind(ticket_id)
                .execute(state.db.inner())
                .await
                .map_err(|e| e.to_string())?;
        }
        return Ok(ticket_id);
    }

    let ticket_id: i32 = sqlx::query_scalar(
        r#"
        INSERT INTO support_tickets (user_id, status, order_id, created_at)
        VALUES ($1, 'open', $2, strftime('%Y-%m-%dT%H:%M:%SZ','now'))
        RETURNING id
        "#,
    )
    .bind(user_id)
    .bind(order_id)
    .fetch_one(state.db.inner())
    .await
    .map_err(|e| e.to_string())?;

    info!("открыт тикет поддержки #{ticket_id} (user={user_id})");
    Ok(ticket_id)
}

/// Тикет по номеру.
pub async fn ticket(
    state: &AppState,
    ticket_id: i32,
) -> Result<Option<SupportTicket>, sqlx::Error> {
    sqlx::query_as::<_, SupportTicket>(
        r#"
        SELECT id, status, admin_id, created_at, closed_at, order_id
        FROM support_tickets
        WHERE id = $1
        "#,
    )
    .bind(ticket_id)
    .fetch_optional(state.db.inner())
    .await
}

/// Открытый тикет пользователя (если есть).
pub async fn open_ticket_of(
    state: &AppState,
    user_id: i32,
) -> Result<Option<SupportTicket>, sqlx::Error> {
    sqlx::query_as::<_, SupportTicket>(
        r#"
        SELECT id, status, admin_id, created_at, closed_at, order_id
        FROM support_tickets
        WHERE user_id = $1 AND status = 'open'
        ORDER BY id DESC
        LIMIT 1
        "#,
    )
    .bind(user_id)
    .fetch_optional(state.db.inner())
    .await
}

/// Telegram ID владельца тикета.
pub async fn ticket_owner_tg_id(
    state: &AppState,
    ticket_id: i32,
) -> Result<Option<i64>, sqlx::Error> {
    sqlx::query_scalar(
        r#"
        SELECT u.tg_id FROM support_tickets t
        JOIN users u ON u.id = t.user_id
        WHERE t.id = $1
        "#,
    )
    .bind(ticket_id)
    .fetch_optional(state.db.inner())
    .await
}

/// Сообщения тикета (последние `limit`).
pub async fn ticket_messages(
    state: &AppState,
    ticket_id: i32,
    limit: i64,
) -> Result<Vec<SupportMessage>, sqlx::Error> {
    sqlx::query_as::<_, SupportMessage>(
        r#"
        SELECT sender_role, content_type, text, created_at FROM (
            SELECT sender_role, content_type, text, created_at, id
            FROM support_messages
            WHERE ticket_id = $1
            ORDER BY id DESC
            LIMIT $2
        )
        ORDER BY id
        "#,
    )
    .bind(ticket_id)
    .bind(limit)
    .fetch_all(state.db.inner())
    .await
}

/// Сохранить сообщение в тикет.
pub async fn save_message(
    state: &AppState,
    ticket_id: i32,
    role: &str,
    content_type: &str,
    text: Option<&str>,
    file_id: Option<&str>,
) -> Result<i64, String> {
    let id: i64 = sqlx::query_scalar(
        r#"
        INSERT INTO support_messages (ticket_id, sender_role, content_type, text, tg_file_id, created_at)
        VALUES ($1, $2, $3, $4, $5, strftime('%Y-%m-%dT%H:%M:%SZ','now'))
        RETURNING id
        "#,
    )
    .bind(ticket_id)
    .bind(role)
    .bind(content_type)
    .bind(text)
    .bind(file_id)
    .fetch_one(state.db.inner())
    .await
    .map_err(|e| e.to_string())?;
    Ok(id)
}

/// Закрыть тикет админом: `status='closed'` и `closed_at`.
///
/// Запись идёт первой в транзакции — так она не может отлететь с
/// SQLITE_BUSY_SNAPSHOT. `Ok(false)` — тикет уже закрыт.
pub async fn close_ticket(state: &AppState, ticket_id: i32, admin_id: i32) -> Result<bool, String> {
    let mut tx = state.db.inner().begin().await.map_err(|e| e.to_string())?;

    let closed = sqlx::query(
        r#"
        UPDATE support_tickets
        SET status = 'closed',
            closed_at = strftime('%Y-%m-%dT%H:%M:%SZ','now'),
            admin_id = $2
        WHERE id = $1 AND status = 'open'
        "#,
    )
    .bind(ticket_id)
    .bind(admin_id)
    .execute(&mut *tx)
    .await
    .map_err(|e| e.to_string())?
    .rows_affected();

    tx.commit().await.map_err(|e| e.to_string())?;

    if closed > 0 {
        info!("тикет поддержки #{ticket_id} закрыт админом {admin_id}");
    }
    Ok(closed > 0)
}

/// Запомнить админа, который ответил по тикету.
pub async fn assign_admin(state: &AppState, ticket_id: i32, admin_id: i32) -> Result<(), String> {
    sqlx::query("UPDATE support_tickets SET admin_id = $1 WHERE id = $2")
        .bind(admin_id)
        .bind(ticket_id)
        .execute(state.db.inner())
        .await
        .map_err(|e| e.to_string())?;
    Ok(())
}

/// Все админы бота: из `ADMIN_IDS` и те, у кого в профиле стоит флаг.
///
/// Один и тот же админ может быть прописан в обоих местах — повторяться в
/// рассылке нельзя, поэтому список собирается без повторов.
pub async fn all_admin_tg_ids(state: &AppState) -> Vec<i64> {
    let from_db: Vec<i64> =
        sqlx::query_scalar("SELECT tg_id FROM users WHERE is_admin = 1 AND is_blocked = 0")
            .fetch_all(state.db.inner())
            .await
            .unwrap_or_default();

    let mut out: Vec<i64> = Vec::with_capacity(from_db.len() + state.settings.admin_ids.len());
    for tg_id in from_db
        .into_iter()
        .chain(state.settings.admin_ids.iter().copied())
    {
        if !out.contains(&tg_id) {
            out.push(tg_id);
        }
    }
    out
}

/// Админ ли этот пользователь (по профилю в базе или по `ADMIN_IDS`).
/// Админ ли этот Telegram ID.
///
/// Единственная точка, откуда все экраны берут ответ: `.env` (ADMIN_IDS) или
/// `users.is_admin` в базе. Раньше панель проверяла только список из `.env`,
/// и админ, добавленный через базу, получал тикеты и алерты, но в саму панель
/// не попадал. Заблокированный админ доступа не имеет ни там, ни там.
pub async fn is_admin(state: &AppState, tg_id: i64) -> bool {
    if state.settings.is_admin(tg_id) {
        return true;
    }
    let flag: Option<i32> = sqlx::query_scalar(
        "SELECT is_admin FROM users WHERE tg_id = $1 AND COALESCE(is_blocked, 0) = 0",
    )
    .bind(tg_id)
    .fetch_optional(state.db.inner())
    .await
    .ok()
    .flatten();
    flag.unwrap_or(0) != 0
}

/// Не больше `chat_message_rate_per_min` сообщений в минуту на тикет.
///
/// Копия каждого сообщения уходит всем админам, поэтому без лимита одно
/// обращение превращается в флуд-рассылку и упирает бота в лимиты Telegram —
/// после чего не доходят уже легитимные алерты и выдача товаров.
pub async fn rate_limit_ok(state: &AppState, ticket_id: i32, role: &str) -> bool {
    let limit = crate::services::settings::count(state, "chat_message_rate_per_min").await;
    let limit = if limit > 0 { limit } else { 30 };

    let since = (chrono::Utc::now() - chrono::Duration::minutes(1))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();

    let count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM support_messages WHERE ticket_id = $1 AND sender_role = $2 AND created_at >= $3",
    )
    .bind(ticket_id)
    .bind(role)
    .bind(&since)
    .fetch_one(state.db.inner())
    .await
    .unwrap_or(0);

    count < limit
}
