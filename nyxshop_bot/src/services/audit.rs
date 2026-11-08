//! Аудит действий администраторов (ТЗ 7.10).
//!
//! Запись пишется в той же транзакции, что и само действие: не должно быть
//! ситуации, когда действие откатилось, а след о нём остался, и наоборот.

use serde_json::Value;
use sqlx::SqliteConnection;

use crate::services::AppState;

pub async fn log(
    tx: &mut SqliteConnection,
    admin_id: i32,
    action: &str,
    entity_type: Option<&str>,
    entity_id: Option<i64>,
    details: Value,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"
        INSERT INTO admin_actions (admin_id, action, entity_type, entity_id, details, created_at)
        VALUES ($1, $2, $3, $4, $5, strftime('%Y-%m-%dT%H:%M:%SZ','now'))
        "#,
    )
    .bind(admin_id)
    .bind(action)
    .bind(entity_type)
    .bind(entity_id)
    .bind(details.to_string())
    .execute(tx)
    .await?;
    Ok(())
}

/// То же вне явной транзакции — для действий, которые ничего не меняют в базе
/// (например, экспорт CSV).
pub async fn log_standalone(
    state: &AppState,
    admin_id: i32,
    action: &str,
    entity_type: Option<&str>,
    entity_id: Option<i64>,
    details: Value,
) -> Result<(), sqlx::Error> {
    let mut tx = state.db.inner().begin().await?;
    let result = log(&mut tx, admin_id, action, entity_type, entity_id, details).await;
    tx.commit().await?;
    result
}

#[derive(Debug, Clone)]
pub struct Entry {
    pub id: i32,
    pub admin_tg_id: Option<i64>,
    pub admin_name: Option<String>,
    pub action: String,
    pub entity_type: Option<String>,
    pub entity_id: Option<i64>,
    pub details: String,
    pub created_at: String,
}

// Экран «📜 Аудит» ещё не подключён (задача 10) — читатели ждут своего места.
/// Последние 10 записей. Фильтры — по админу и по префиксу типа действия: ТЗ 7.10
/// требует оба, в Python-версии они были только в сигнатуре функции.
pub async fn recent(
    state: &AppState,
    offset: i64,
    admin_tg_id: Option<i64>,
    action_prefix: Option<&str>,
) -> Result<Vec<Entry>, sqlx::Error> {
    let rows = sqlx::query_as::<_, (i32, Option<i64>, Option<String>, String, Option<String>, Option<i64>, String, String)>(
        r#"
        SELECT a.id, u.tg_id, u.username, a.action, a.entity_type, a.entity_id, a.details, a.created_at
        FROM admin_actions a
        LEFT JOIN users u ON u.id = a.admin_id
        WHERE ($1 IS NULL OR u.tg_id = $1)
          AND ($2 IS NULL OR a.action LIKE $2)
        ORDER BY a.id DESC
        LIMIT 10 OFFSET $3
        "#,
    )
    .bind(admin_tg_id)
    .bind(action_prefix.map(|prefix| format!("{prefix}%")))
    .bind(offset)
    .fetch_all(state.db.inner())
    .await?;

    Ok(rows
        .into_iter()
        .map(|row| Entry {
            id: row.0,
            admin_tg_id: row.1,
            admin_name: row.2,
            action: row.3,
            entity_type: row.4,
            entity_id: row.5,
            details: row.6,
            created_at: row.7,
        })
        .collect())
}
