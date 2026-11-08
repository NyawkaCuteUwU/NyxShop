//! Пробник диалекта SQLite перед массовой перепиской запросов.
//!
//! Проверяет ровно то, что компилятор не проверит за нас: поведение `$1`
//! против `?1`, чтение TEXT-дат в chrono, bool из INTEGER 0/1, JSON в TEXT,
//! BLOB и `CURRENT_TIMESTAMP` вместо PostgreSQL-ного `NOW()`.
//!
//! Запуск: cargo run --example sqlite_probe

use chrono::{DateTime, Utc};
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
use sqlx::Row;
use std::str::FromStr;

macro_rules! probe {
    ($label:expr, $expr:expr) => {{
        let outcome = $expr;
        println!("{:<34} {:?}", $label, outcome);
    }};
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    // Пробник не идемпотентен: фиксированные tg_id и sha256 упираются в UNIQUE,
    // если файл остался с прошлого раза. Поэтому начинаем с чистого файла.
    let _ = std::fs::remove_file("target/probe.db");
    let _ = std::fs::remove_file("target/probe.db-wal");
    let _ = std::fs::remove_file("target/probe.db-shm");

    let options = SqliteConnectOptions::from_str("sqlite://target/probe.db?mode=rwc")?
        .create_if_missing(true)
        .foreign_keys(true);

    let pool = SqlitePoolOptions::new()
        .max_connections(2)
        .connect_with(options)
        .await?;

    sqlx::migrate!("./migrations").run(&pool).await?;
    println!("миграции применились, таблиц:");
    let tables: Vec<String> = sqlx::query_scalar(
        "SELECT name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%' ORDER BY name",
    )
    .fetch_all(&pool)
    .await?;
    println!("  {} шт.: {:?}", tables.len(), tables);

    // --- плейсхолдеры ---
    probe!(
        "$1",
        sqlx::query_scalar::<_, i64>("SELECT 40 + $1")
            .bind(2i64)
            .fetch_one(&pool)
            .await
    );
    probe!(
        "?1",
        sqlx::query_scalar::<_, i64>("SELECT 40 + ?1")
            .bind(2i64)
            .fetch_one(&pool)
            .await
    );
    probe!(
        "? без номера",
        sqlx::query_scalar::<_, i64>("SELECT 40 + ?")
            .bind(2i64)
            .fetch_one(&pool)
            .await
    );
    probe!(
        "$1 второй раз",
        sqlx::query_scalar::<_, i64>("SELECT $1 + $1")
            .bind(2i64)
            .fetch_one(&pool)
            .await
    );

    // --- вставка с RETURNING и чтение даты/bool ---
    let inserted: Result<i64, sqlx::Error> = sqlx::query_scalar(
        "INSERT INTO users (tg_id, username, first_name, is_executor) VALUES (?1, ?2, ?3, ?4) RETURNING id",
    )
    .bind(777001i64)
    .bind("probe")
    .bind("Пробник")
    .bind(true)
    .fetch_one(&pool)
    .await;
    println!("RETURNING id: {:?}", inserted);

    if let Ok(id) = inserted {
        let row =
            sqlx::query("SELECT created_at, is_executor, balance_buyer FROM users WHERE id = ?1")
                .bind(id)
                .fetch_one(&pool)
                .await?;
        probe!(
            "created_at -> DateTime<Utc>",
            row.try_get::<DateTime<Utc>, _>("created_at")
        );
        probe!("INTEGER 0/1 -> bool", row.try_get::<bool, _>("is_executor"));
        probe!(
            "INTEGER -> i64 (центы)",
            row.try_get::<i64, _>("balance_buyer")
        );
    }

    // --- NOW() против CURRENT_TIMESTAMP ---
    probe!(
        "NOW()",
        sqlx::query("UPDATE users SET updated_at = NOW() WHERE id = 1")
            .execute(&pool)
            .await
            .map(|r| r.rows_affected())
    );
    probe!(
        "CURRENT_TIMESTAMP",
        sqlx::query("UPDATE users SET updated_at = CURRENT_TIMESTAMP WHERE id = 1")
            .execute(&pool)
            .await
            .map(|r| r.rows_affected())
    );
    probe!(
        "strftime -> DateTime<Utc>",
        sqlx::query_scalar::<_, DateTime<Utc>>("SELECT strftime('%Y-%m-%dT%H:%M:%SZ','now')")
            .fetch_one(&pool)
            .await
    );

    // --- ON CONFLICT (нужен fsm_states) ---
    probe!(
        "ON CONFLICT DO UPDATE",
        sqlx::query(
            "INSERT INTO fsm_states (user_id, key, state, updated_at) VALUES (?1, ?2, ?3, CURRENT_TIMESTAMP) ON CONFLICT (user_id, key) DO UPDATE SET state = ?3, updated_at = CURRENT_TIMESTAMP"
        )
        .bind(1i64).bind("k").bind("s").execute(&pool).await.map(|r| r.rows_affected())
    );

    // --- JSON в TEXT и BLOB ---
    probe!(
        "json() -> serde_json::Value",
        sqlx::query_scalar::<_, serde_json::Value>("SELECT json_object('a', 1)")
            .fetch_one(&pool)
            .await
    );
    let blob_write = sqlx::query("INSERT INTO files (filename, size_bytes, sha256, content) VALUES (?1, ?2, ?3, ?4) RETURNING id")
        .bind("x.session")
        .bind(3i64)
        .bind("abc123")
        .bind(vec![1u8, 2, 3])
        .fetch_one(&pool)
        .await;
    println!("BLOB insert: {:?}", blob_write.is_ok());
    if let Ok(row) = blob_write {
        let id: i64 = row.try_get("id")?;
        let back = sqlx::query("SELECT content FROM files WHERE id = ?1")
            .bind(id)
            .fetch_one(&pool)
            .await?;
        probe!("BLOB -> Vec<u8>", back.try_get::<Vec<u8>, _>("content"));
    }

    // --- SUM по целым ценам (точность денег) ---
    probe!(
        "SUM точная?",
        sqlx::query_scalar::<_, i64>(
            "SELECT COALESCE(SUM(v), 0) FROM (SELECT 1999999999999 AS v UNION ALL SELECT 1)"
        )
        .fetch_one(&pool)
        .await
    );

    let _ = std::fs::remove_file("target/probe.db");
    println!("готово");
    Ok(())
}
