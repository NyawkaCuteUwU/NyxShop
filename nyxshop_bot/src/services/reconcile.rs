//! Сверка балансов: журнал операций против фактических остатков (ТЗ 7.15).
//!
//! Порт app/services/reconcile.py. Сумма журнала сравнивается с суммой всех
//! балансов; расхождение больше одного цента — это уже инцидент, а не
//! округление.

use crate::services::AppState;

/// Проверить расхождение. Возвращает (в порядке, список замечаний).
pub async fn check(state: &AppState) -> Result<(bool, Vec<String>), sqlx::Error> {
    let mut issues: Vec<String> = Vec::new();

    let journal: i64 = sqlx::query_scalar("SELECT COALESCE(SUM(amount), 0) FROM transactions")
        .fetch_one(state.db.inner())
        .await?;

    let balances: i64 = sqlx::query_scalar(
        "SELECT COALESCE(SUM(balance_buyer), 0) + COALESCE(SUM(balance_executor), 0) FROM users",
    )
    .fetch_one(state.db.inner())
    .await?;

    let delta = journal - balances;
    if delta.abs() > 1 {
        issues.push(format!(
            "Баланс не сходится: по журналу {} ц., фактические балансы {} ц. (дельта {} ц.)",
            crate::money::format_cents(journal),
            crate::money::format_cents(balances),
            crate::money::format_cents(delta)
        ));
    }

    // Общая сумма сходится — это ещё не значит, что всё в порядке: ошибки двух
    // аккаунтов могут компенсировать друг друга. Поэтому проверяем каждого.
    let drifters: Vec<(i32, i64, i64)> = sqlx::query_as(
        r#"
        SELECT u.id,
               COALESCE(SUM(t.amount), 0),
               u.balance_buyer + u.balance_executor
        FROM users u
        LEFT JOIN transactions t ON t.user_id = u.id
        GROUP BY u.id, u.balance_buyer, u.balance_executor
        HAVING ABS(COALESCE(SUM(t.amount), 0) - (u.balance_buyer + u.balance_executor)) > 1
        ORDER BY u.id
        LIMIT 10
        "#,
    )
    .fetch_all(state.db.inner())
    .await?;

    for (user_id, journal, balance) in drifters {
        issues.push(format!(
            "Аккаунт {user_id}: по журналу {} ц., на балансе {} ц. (разница {} ц.)",
            crate::money::format_cents(journal),
            crate::money::format_cents(balance),
            crate::money::format_cents(journal - balance)
        ));
    }

    // Оплаченные счета на пополнение должны ровно соответствовать записям о зачислении.
    let paid_invoices: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM invoices WHERE purpose = 'deposit' AND status = 'paid'",
    )
    .fetch_one(state.db.inner())
    .await?;

    let deposits: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM transactions WHERE type = 'deposit'")
            .fetch_one(state.db.inner())
            .await?;

    if paid_invoices != deposits {
        issues.push(format!(
            "Оплаченных счетов на пополнение: {paid_invoices}, зачислений в журнале: {deposits}."
        ));
    }

    // Выплаты исполнителям и возвраты должны сходиться с заказами.
    let payouts: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM transactions WHERE type = 'executor_payout'")
            .fetch_one(state.db.inner())
            .await?;

    let completed_semi: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM orders WHERE kind = 'semi' AND status = 'completed'",
    )
    .fetch_one(state.db.inner())
    .await?;

    if payouts > completed_semi {
        issues.push(format!(
            "Выплат исполнителям: {payouts}, а завершённых полуавтоматических заказов: {completed_semi}."
        ));
    }

    Ok((issues.is_empty(), issues))
}

/// Подробный разбор по типам операций — для админского экрана «Сверка».
pub async fn breakdown(state: &AppState) -> Result<Vec<(String, i64, i64)>, sqlx::Error> {
    sqlx::query_as(
        r#"
        SELECT type, COUNT(*), COALESCE(SUM(amount), 0)
        FROM transactions
        GROUP BY type
        ORDER BY type
        "#,
    )
    .fetch_all(state.db.inner())
    .await
}
