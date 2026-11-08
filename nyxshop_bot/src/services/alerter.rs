//! Алерты о сбоевших интеграциях (ТЗ 7.13).
//!
//! Механика перенесена из Python: считаем подряд идущие ошибки по источнику,
//! при достижении порога пишем админам, но не чаще раза в 5 минут на источник.
//! Успешный вызов обнуляет счётчик — иначе одна удачная покупка номера не
//! « простит» серию ошибок.
//!
//! Сам алерт уходит в канал, а не в Telegram прямо отсюда: вызывающий код не
//! должен знать про бота и список админов, а рассылкой занимается одна фоновая
//! задача.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::services::{settings, AppState};

const COOLDOWN: Duration = Duration::from_secs(300);

/// Серия ошибок по источнику: сколько подряд и когда последний раз слали.
type Streaks = HashMap<String, (u32, Option<Instant>)>;

fn streaks() -> &'static Mutex<Streaks> {
    static MAP: OnceLock<Mutex<Streaks>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Интеграция отработала нормально — серия ошибок сброшена.
pub fn record_success(source: &str) {
    if let Some(entry) = streaks()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get_mut(source)
    {
        entry.0 = 0;
    }
}

/// Ошибка интеграции. Если их набралось достаточно и cooldown истёк — алерт в канал.
pub async fn record_error(state: &AppState, source: &str, reason: &str) {
    let threshold = settings::count(state, "alert_error_streak").await.max(1) as u32;

    let should_send = {
        let mut map = streaks()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let entry = map.entry(source.to_string()).or_insert((0, None));
        entry.0 += 1;

        let cooled_down = entry.1.map(|t| t.elapsed() >= COOLDOWN).unwrap_or(true);
        if entry.0 >= threshold && cooled_down {
            entry.1 = Some(Instant::now());
            Some(entry.0)
        } else {
            None
        }
    };

    if let Some(count) = should_send {
        tracing::warn!("алерт: {source}, подряд ошибок: {count} (последняя: {reason})");
        let _ = state.alerts.send(format!(
            "{} Алерт: {count} подряд ошибок интеграции «{source}». Последняя: {}. Проверь сервис.",
            crate::emojis::ce(&crate::emojis::ALERT),
            crate::html::esc(reason)
        ));
    }
}

/// Сторонний канал алертов для AppState.
pub fn channel() -> (
    tokio::sync::mpsc::UnboundedSender<String>,
    tokio::sync::mpsc::UnboundedReceiver<String>,
) {
    tokio::sync::mpsc::unbounded_channel()
}
