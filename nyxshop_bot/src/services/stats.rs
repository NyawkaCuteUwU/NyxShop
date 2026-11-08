//! Статистика: публичная, админская и данные недельного дайджеста (ТЗ 7.14).
//!
//! Порт app/services/stats.py. Деньги — целые центы, агрегаты считаются в SQL
//! по INTEGER-колонкам, поэтому точность не теряется.

use serde_json::{json, Value};

use crate::services::{settings, AppState};

/// Публичная статистика для витрины: сколько продано, по категориям за 30 дней
/// и что заходит лучше всего.
pub async fn public_stats(state: &AppState) -> Result<Value, sqlx::Error> {
    let hits_count = settings::count(state, "top_hits_count").await.max(1);
    let hits_days = settings::count(state, "top_hits_days").await.max(1);

    let (orders, revenue): (i64, i64) = sqlx::query_as(
        "SELECT COUNT(*), COALESCE(SUM(price), 0) FROM orders WHERE status = 'completed'",
    )
    .fetch_one(state.db.inner())
    .await?;

    let categories: Vec<(i64, i64, i64)> = sqlx::query_as(
        r#"
        SELECT p.category_id, COUNT(o.id), COALESCE(SUM(o.price), 0)
        FROM orders o
        JOIN products p ON p.id = o.product_id
        WHERE o.status = 'completed'
          AND o.paid_at >= strftime('%Y-%m-%dT%H:%M:%SZ', 'now', '-' || $1 || ' days')
        GROUP BY p.category_id
        ORDER BY COUNT(o.id) DESC
        "#,
    )
    .bind(hits_days)
    .fetch_all(state.db.inner())
    .await?;

    let hits: Vec<(String, i64, i64)> = sqlx::query_as(
        r#"
        SELECT p.title, COUNT(o.id), COALESCE(SUM(o.price), 0)
        FROM orders o
        JOIN products p ON p.id = o.product_id
        WHERE o.status = 'completed'
          AND o.paid_at >= strftime('%Y-%m-%dT%H:%M:%SZ', 'now', '-' || $1 || ' days')
        GROUP BY p.id, p.title
        ORDER BY COUNT(o.id) DESC
        LIMIT $2
        "#,
    )
    .bind(hits_days)
    .bind(hits_count)
    .fetch_all(state.db.inner())
    .await?;

    let built_at = chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string();

    Ok(json!({
        "orders": orders,
        "revenue_cents": revenue,
        "categories": categories
            .iter()
            .map(|(category_id, count, sum)| json!({
                "category_id": category_id, "orders": count, "revenue_cents": sum
            }))
            .collect::<Vec<_>>(),
        "top_hits": hits
            .iter()
            .map(|(title, count, sum)| json!({
                "title": title, "orders": count, "revenue_cents": sum
            }))
            .collect::<Vec<_>>(),
        "built_at": built_at,
    }))
}

/// Публичная статистика из кэша, если он свежий.
///
/// Счётчики по заказам — единственный запрос, который растёт вместе с базой,
/// поэтому витрина ходит в кэш (settings, `public_stats_cache`), а пересчёт
/// делает фоновая задача раз в stats_cache_ttl_sec.
pub async fn public_stats_cached(state: &AppState) -> Value {
    if let Some(cached) = crate::services::settings::cached_json(state, "public_stats_cache").await
    {
        return cached;
    }
    public_stats(state).await.unwrap_or_else(|_| json!({}))
}

/// Пересчитать публичную статистику и положить в кэш (settings, ключ
/// public_stats_cache). Кэш живёт в той же таблице — отдельной сущности не нужно.
pub async fn refresh_public_cache(state: &AppState) -> Result<(), sqlx::Error> {
    let stats = public_stats(state).await?;
    crate::services::settings::set(state, "public_stats_cache", &stats.to_string()).await
}

/// Сводка для админки: периоды, разбивка по видам заказа, топ исполнителей.
pub async fn admin_summary(state: &AppState) -> Result<Value, sqlx::Error> {
    let periods: Vec<(String, i64, i64, i64)> = sqlx::query_as(
        r#"
        SELECT label, orders, revenue_cents, fee_cents FROM (
            SELECT 'today' AS label, COUNT(*) AS orders, COALESCE(SUM(price), 0) AS revenue_cents,
                   COALESCE(SUM(fee_amount), 0) AS fee_cents
            FROM orders WHERE status = 'completed'
              AND paid_at >= strftime('%Y-%m-%dT%H:%M:%SZ', 'now', 'start of day')
            UNION ALL
            SELECT '7d', COUNT(*), COALESCE(SUM(price), 0), COALESCE(SUM(fee_amount), 0)
            FROM orders WHERE status = 'completed'
              AND paid_at >= strftime('%Y-%m-%dT%H:%M:%SZ', 'now', '-7 days')
            UNION ALL
            SELECT '30d', COUNT(*), COALESCE(SUM(price), 0), COALESCE(SUM(fee_amount), 0)
            FROM orders WHERE status = 'completed'
              AND paid_at >= strftime('%Y-%m-%dT%H:%M:%SZ', 'now', '-30 days')
            UNION ALL
            SELECT 'all', COUNT(*), COALESCE(SUM(price), 0), COALESCE(SUM(fee_amount), 0)
            FROM orders WHERE status = 'completed'
        )
        "#,
    )
    .fetch_all(state.db.inner())
    .await?;

    let by_kind: Vec<(String, i64, i64)> = sqlx::query_as(
        r#"
        SELECT kind, COUNT(*), COALESCE(SUM(price), 0)
        FROM orders WHERE status = 'completed'
        GROUP BY kind
        "#,
    )
    .fetch_all(state.db.inner())
    .await?;

    let top_executors: Vec<(String, i64, i64)> = sqlx::query_as(
        r#"
        SELECT COALESCE(u.executor_alias, u.username, u.tg_id), COUNT(o.id), COALESCE(SUM(o.executor_amount), 0)
        FROM orders o
        JOIN users u ON u.id = o.executor_id
        WHERE o.status = 'completed'
        GROUP BY o.executor_id
        ORDER BY SUM(o.executor_amount) DESC
        LIMIT 5
        "#,
    )
    .fetch_all(state.db.inner())
    .await?;

    let (delivered, refunded): (i64, i64) = sqlx::query_as(
        r#"
        SELECT
            (SELECT COUNT(*) FROM orders WHERE kind = 'phone_change' AND status = 'completed'),
            (SELECT COUNT(*) FROM orders WHERE kind = 'phone_change' AND status = 'failed_refunded')
        "#,
    )
    .fetch_one(state.db.inner())
    .await?;

    Ok(json!({
        "periods": periods
            .iter()
            .map(|(label, orders, revenue, fee)| json!({
                "period": label, "orders": orders, "revenue_cents": revenue, "fee_cents": fee
            }))
            .collect::<Vec<_>>(),
        "by_kind": by_kind
            .iter()
            .map(|(kind, orders, revenue)| json!({
                "kind": kind, "orders": orders, "revenue_cents": revenue
            }))
            .collect::<Vec<_>>(),
        "top_executors": top_executors
            .iter()
            .map(|(alias, orders, paid)| json!({
                "executor": alias, "orders": orders, "paid_cents": paid
            }))
            .collect::<Vec<_>>(),
        "phone_change": { "delivered": delivered, "refunded": refunded },
    }))
}

/// Данные недельного дайджеста админам (ТЗ 7.14).
pub async fn weekly_digest_data(state: &AppState) -> Result<Value, sqlx::Error> {
    let (new_executors, open_arbitrations, pending_withdrawals, paid_withdrawals): (i64, i64, i64, i64) =
        sqlx::query_as(
            r#"
            SELECT
                (SELECT COUNT(*) FROM executor_applications
                   WHERE status = 'pending' AND created_at >= strftime('%Y-%m-%dT%H:%M:%SZ', 'now', '-7 days')),
                (SELECT COUNT(*) FROM arbitrations WHERE status IN ('open', 'in_review')),
                (SELECT COUNT(*) FROM withdrawals WHERE status = 'pending'),
                (SELECT COUNT(*) FROM withdrawals WHERE status = 'paid'
                   AND resolved_at >= strftime('%Y-%m-%dT%H:%M:%SZ', 'now', '-7 days'))
            "#,
        )
        .fetch_one(state.db.inner())
        .await?;

    let (pc_paid, pc_cancelled): (i64, i64) = sqlx::query_as(
        r#"
        SELECT
            (SELECT COUNT(*) FROM orders WHERE kind = 'phone_change' AND status = 'completed'
               AND paid_at >= strftime('%Y-%m-%dT%H:%M:%SZ', 'now', '-7 days')),
            (SELECT COUNT(*) FROM orders WHERE kind = 'phone_change' AND status IN ('cancelled', 'failed_refunded')
               AND cancelled_at >= strftime('%Y-%m-%dT%H:%M:%SZ', 'now', '-7 days'))
        "#,
    )
    .fetch_one(state.db.inner())
        .await?;

    let summary = admin_summary(state).await?;

    // Сколько денег реально ушло исполнителям за неделю. «Выплачено: 4» без
    // суммы админ читает как «4 USDT».
    let paid_cents: i64 = sqlx::query_scalar(
        r#"
        SELECT COALESCE(SUM(amount), 0) FROM withdrawals
        WHERE status = 'paid' AND resolved_at >= strftime('%Y-%m-%dT%H:%M:%SZ', 'now', '-7 days')
        "#,
    )
    .fetch_one(state.db.inner())
    .await?;

    Ok(json!({
        "new_applications": new_executors,
        "open_arbitrations": open_arbitrations,
        "withdrawals_pending": pending_withdrawals,
        "withdrawals_paid": paid_withdrawals,
        "withdrawals_paid_cents": paid_cents,
        "phone_change_paid": pc_paid,
        "phone_change_cancelled": pc_cancelled,
        "summary": summary,
    }))
}
