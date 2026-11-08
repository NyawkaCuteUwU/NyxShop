//! Рейтинг исполнителя: ступени комиссии, лимиты заявок, кулдаун (ТЗ 7.11).
//!
//! Деньги и проценты — в целых: суммы в центах, проценты в базисных пунктах.

use chrono::{DateTime, Duration, Utc};

use crate::services::{settings, AppState};

/// Ступень скидки за рейтинг: каждые rating_fee_step_points очков минус
/// rating_fee_step_percent комиссии, максимум 6 ступеней.
pub fn steps_for_rating(rating: i64, step_points: i64) -> i64 {
    (rating / step_points.max(1)).clamp(0, 6)
}

/// Эффективная комиссия из уже прочитанных настроек.
///
/// Чистая функция нужна потому, что в `take_order` настройки читаются ДО
/// транзакции: запрос к пулу поверх открытой write-транзакции в SQLite
/// блокирует всю базу.
pub fn fee_bp_from(base_bp: i64, rating: i64, step_points: i64, step_bp: i64) -> i64 {
    (base_bp - steps_for_rating(rating, step_points) * step_bp).max(0)
}

pub async fn fee_steps(state: &AppState, rating: i64) -> i64 {
    let step_points = settings::count(state, "rating_fee_step_points")
        .await
        .max(1);
    steps_for_rating(rating, step_points)
}

/// Эффективная комиссия с учётом рейтинга: base_bp минус ступени, но не ниже нуля.
pub async fn effective_fee_bp(state: &AppState, base_bp: i64, rating: i64) -> i64 {
    let step_points = settings::count(state, "rating_fee_step_points").await;
    let step_bp = settings::percent_bp(state, "rating_fee_step_percent").await;
    fee_bp_from(base_bp, rating, step_points, step_bp)
}

/// Лимит одновременных заявок по рейтингу. None — без ограничений.
pub fn active_orders_limit(rating: i64) -> Option<i64> {
    match rating {
        r if r <= 49 => Some(2),
        r if r <= 100 => Some(5),
        r if r <= 250 => Some(10),
        r if r <= 500 => Some(50),
        _ => None,
    }
}

/// Сколько заказов исполнитель сейчас держит: taken, done и запрошенная
/// отмена.
///
/// `cancel_requested` — это всё ещё занятый слот: работу не сдали, а по
/// отмене кто-то должен решить. Без него лимит обходился так: взять два заказа
/// при рейтинге ≤49, запросить отмену обоих, получить «свободно» и взять
/// сколько угодно заказов, а при отказе покупателя они все возвращаются в работу.
pub async fn count_active_orders(state: &AppState, executor_id: i32) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT COUNT(*) FROM orders WHERE executor_id = $1 AND status IN ('taken', 'done', 'cancel_requested')",
    )
    .bind(executor_id)
    .fetch_one(state.db.inner())
    .await
}

/// Может ли исполнитель взять ещё заказ.
pub async fn can_take_more(
    state: &AppState,
    executor_id: i32,
    rating: i64,
) -> Result<(bool, String), sqlx::Error> {
    let Some(limit) = active_orders_limit(rating) else {
        return Ok((true, String::new()));
    };
    let active = count_active_orders(state, executor_id).await?;
    if active >= limit {
        return Ok((
            false,
            format!(
                "Достигнут лимит одновременных заказов ({limit}) при рейтинге {rating}. Закончи текущие или повысь рейтинг."
            ),
        ));
    }
    Ok((true, String::new()))
}

/// Начислить очки за выполненный заказ, с потолком rating_max.
pub async fn grant_for_completed(state: &AppState, executor_id: i32) -> Result<i64, sqlx::Error> {
    let points = settings::count(state, "rating_per_completed_order").await;
    let max = settings::count(state, "rating_max").await;
    let rating: i64 = sqlx::query_scalar(
        "UPDATE users SET rating_points = MIN(rating_points + $1, $2) WHERE id = $3 RETURNING rating_points",
    )
    .bind(points)
    .bind(max)
    .bind(executor_id)
    .fetch_one(state.db.inner())
    .await?;
    Ok(rating)
}

/// Снять очки за таймаут молчания.
pub async fn penalize_silence(state: &AppState, executor_id: i32) -> Result<i64, sqlx::Error> {
    let penalty = settings::count(state, "rating_silence_penalty").await;
    let rating: i64 = sqlx::query_scalar(
        "UPDATE users SET rating_points = MAX(rating_points - $1, 0) WHERE id = $2 RETURNING rating_points",
    )
    .bind(penalty)
    .bind(executor_id)
    .fetch_one(state.db.inner())
    .await?;
    Ok(rating)
}

/// Кулдаун после само-отмены (ТЗ 7.11.6): до этого времени новые заказы не берём.
pub async fn set_cooldown(state: &AppState, executor_id: i32) -> Result<(), sqlx::Error> {
    let minutes = settings::count(state, "executor_cancel_cooldown_min").await;
    let until = Utc::now() + Duration::minutes(minutes);
    sqlx::query("UPDATE users SET executor_cooldown_until = $1 WHERE id = $2")
        .bind(until.format("%Y-%m-%dT%H:%M:%SZ").to_string())
        .bind(executor_id)
        .execute(state.db.inner())
        .await?;
    Ok(())
}

/// Сколько секунд осталось кулдауна (0 — кулдауна нет).
pub async fn cooldown_remaining(state: &AppState, executor_id: i32) -> Result<i64, sqlx::Error> {
    let until: Option<String> =
        sqlx::query_scalar("SELECT executor_cooldown_until FROM users WHERE id = $1")
            .bind(executor_id)
            .fetch_optional(state.db.inner())
            .await?;

    let Some(until) = until else { return Ok(0) };
    let Ok(naive) = chrono::NaiveDateTime::parse_from_str(&until, "%Y-%m-%dT%H:%M:%SZ") else {
        return Ok(0);
    };
    let until = DateTime::<Utc>::from_naive_utc_and_offset(naive, Utc);
    Ok((until - Utc::now()).num_seconds().max(0))
}

/// Можно ли купить очки рейтинга.
pub async fn can_purchase_rating(
    state: &AppState,
    user_id: i32,
    points: i64,
) -> Result<(bool, String), sqlx::Error> {
    let max = settings::count(state, "rating_max").await;
    let current: i64 = sqlx::query_scalar("SELECT rating_points FROM users WHERE id = $1")
        .bind(user_id)
        .fetch_optional(state.db.inner())
        .await?
        .unwrap_or(0);

    // Неоплаченные заявки тоже считаем: без них две покупки по 1000 при рейтинге
    // 0 проходят проверку обе, а зачисление второй упирается в потолок — деньги
    // взяты, очки потеряны. Просроченный счёт занятые очки не держит.
    let pending: i64 = sqlx::query_scalar(
        r#"
        SELECT COALESCE(SUM(rp.points), 0) FROM rating_purchases rp
        JOIN invoices i ON i.external_id = rp.external_id
        WHERE rp.user_id = $1 AND rp.status = 'created' AND i.status = 'created'
        "#,
    )
    .bind(user_id)
    .fetch_one(state.db.inner())
    .await?;

    if !(1..=1000).contains(&points) {
        return Ok((false, "Очков рейтинга: от 1 до 1000.".into()));
    }
    let total = current.saturating_add(pending).saturating_add(points);
    if total > max {
        return Ok((
            false,
            format!("Сейчас {current}, ещё {pending} в неоплаченных заявках, максимум {max}."),
        ));
    }
    Ok((true, String::new()))
}

/// Цена покупки очков в центах.
pub async fn rating_purchase_price(state: &AppState, points: i64) -> i64 {
    let unit = settings::cents(state, "rating_purchase_price").await;
    unit * points
}
