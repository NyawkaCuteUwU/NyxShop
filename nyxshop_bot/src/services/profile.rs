use crate::models::{ProfileResponse, User};
use crate::services::AppState;

pub async fn get_profile(
    state: &AppState,
    internal_id: i32,
) -> Result<ProfileResponse, sqlx::Error> {
    let row: User = sqlx::query_as(
        r#"
        SELECT id, tg_id, username, first_name, last_name,
               balance_buyer, balance_executor, rating_points, is_executor,
               is_admin, is_blocked, executor_alias, created_at, updated_at
        FROM users WHERE id = $1
        "#,
    )
    .bind(internal_id)
    .fetch_one(state.db.inner())
    .await?;

    Ok(ProfileResponse {
        id: row.id,
        tg_id: row.tg_id,
        username: row.username,
        first_name: row.first_name,
        last_name: row.last_name,
        balance_buyer: row.balance_buyer,
        balance_executor: row.balance_executor,
        rating_points: row.rating_points,
        is_executor: row.is_executor,
        is_admin: row.is_admin,
        is_blocked: row.is_blocked,
    })
}

/// Вставить или обновить пользователя по tg_id, вернуть внутренний id.
pub async fn upsert_user(
    state: &AppState,
    tg_id: i64,
    username: Option<String>,
    first_name: Option<String>,
    last_name: Option<String>,
) -> Result<i32, sqlx::Error> {
    let row: (i32,) = sqlx::query_as(
        r#"
        INSERT INTO users (tg_id, username, first_name, last_name, created_at, updated_at)
        VALUES ($1, $2, $3, $4, strftime('%Y-%m-%dT%H:%M:%SZ','now'), strftime('%Y-%m-%dT%H:%M:%SZ','now'))
        ON CONFLICT (tg_id) DO UPDATE SET
            username = EXCLUDED.username,
            first_name = EXCLUDED.first_name,
            last_name = EXCLUDED.last_name,
            updated_at = strftime('%Y-%m-%dT%H:%M:%SZ','now')
        RETURNING id
        "#,
    )
    .bind(tg_id)
    .bind(username)
    .bind(first_name)
    .bind(last_name)
    .fetch_one(state.db.inner())
    .await?;
    Ok(row.0)
}

/// Найти пользователя по Telegram ID.
pub async fn get_user_by_tg_id(state: &AppState, tg_id: i64) -> Result<Option<User>, sqlx::Error> {
    sqlx::query_as::<_, User>(
        r#"
        SELECT id, tg_id, username, first_name, last_name,
               balance_buyer, balance_executor, rating_points, is_executor,
               is_admin, is_blocked, executor_alias, created_at, updated_at
        FROM users WHERE tg_id = $1
        "#,
    )
    .bind(tg_id)
    .fetch_optional(state.db.inner())
    .await
}

/// Пользователь по внутреннему id (нужно, когда известен id из заказа).
pub async fn user_by_internal_id(
    state: &AppState,
    internal_id: i32,
) -> Result<Option<crate::models::User>, sqlx::Error> {
    sqlx::query_as::<_, crate::models::User>(
        r#"
        SELECT id, tg_id, username, first_name, last_name, is_executor, is_admin, is_blocked,
               executor_alias, balance_buyer, balance_executor, rating_points, created_at, updated_at
        FROM users WHERE id = $1
        "#,
    )
    .bind(internal_id)
    .fetch_optional(state.db.inner())
    .await
}
