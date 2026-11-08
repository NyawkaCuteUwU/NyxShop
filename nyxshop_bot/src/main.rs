mod bot;
mod config;
mod crypto;
mod db;
mod emojis;
mod handlers;
mod html;
mod keyboards;
mod models;
mod money;
mod services;
mod tasks;
mod web;

// Сквозные проверки заказов и денег на файловой базе (только под `cargo test`).
#[cfg(test)]
mod flow_tests;

use crate::bot::run;
use crate::config::Settings;
use crate::db::DatabasePool;
use crate::services::AppState;
use teloxide::prelude::Requester;
use tracing::{error, info};

/// Остановка с кодом 1.
///
/// Без этого бот выходил «успешно» (код 0) при битом конфиге или недоступной БД:
/// systemd и docker restart политика считали такой процесс нормально завершившимся
/// и не поднимали его, а в логах было только сообщение об ошибке.
fn fatal(message: &str) -> ! {
    eprintln!("{message}");
    error!("{message}");
    std::process::exit(1);
}

#[tokio::main]
async fn main() {
    let settings = match Settings::from_env() {
        Ok(s) => s,
        Err(e) => fatal(&format!("не удалось прочитать конфиг: {e}")),
    };

    // Уровень логов берём из LOG_LEVEL: RUST_LOG оставляем как более сильный
    // переключатель, иначе настройка из .env молча игнорировалась.
    let filter = std::env::var("RUST_LOG")
        .ok()
        .map(tracing_subscriber::EnvFilter::new)
        .unwrap_or_else(|| tracing_subscriber::EnvFilter::new(settings.log_level.clone()));

    tracing_subscriber::fmt().with_env_filter(filter).init();

    info!("NyxShop bot v{} starting", env!("CARGO_PKG_VERSION"));

    let pool = match DatabasePool::connect(&settings.database_url).await {
        Ok(p) => p,
        Err(e) => fatal(&format!("не удалось подключиться к БД: {e}")),
    };

    if let Err(e) = pool.run_migrations().await {
        fatal(&format!("миграции не применились: {e}"));
    }
    info!("БД готова, миграции применены");

    let cipher = match crypto::cipher_from_settings(&settings) {
        Ok(c) => c,
        Err(e) => fatal(&e),
    };

    let (alerts_tx, alerts_rx) = services::alerter::channel();
    let bot = teloxide::Bot::new(settings.bot_token.clone());

    let state = AppState::new(pool, settings.clone(), cipher, bot.clone(), alerts_tx);

    if let Err(e) = crate::services::settings::ensure_defaults(&state).await {
        fatal(&format!(
            "не удалось проставить настройки по умолчанию: {e}"
        ));
    }

    // Тексты правил и приветствия админ правит руками: проверяем, что значки
    // в них ещё живые, и говорим в лог, если какой-то id вне реестра.
    crate::services::settings::warn_about_unknown_tags(&state).await;

    // Токен проверяем до старта: иначе teloxide паникует внутри диспетчера
    // невнятным «Couldn't prepare dispatching context».
    match bot.get_me().await {
        Ok(me) => info!("бот авторизован как @{}", me.username()),
        Err(e) => fatal(&format!("BOT_TOKEN не принят Telegram: {e}")),
    }

    crate::tasks::spawn_all(state.clone());

    // HTTP-сервер MiniApp живёт в том же процессе: на хостинге это один слот
    // и один порт вместо двух приложений. Ошибка сервера не роняет бота —
    // Telegram-часть магазина должна работать, даже если фронтенд не собран.
    {
        let web_state = state.clone();
        let web_settings = settings.clone();
        tokio::spawn(async move {
            if let Err(e) = crate::web::serve(web_state, web_settings).await {
                error!("HTTP-сервер MiniApp остановился: {e}");
            }
        });
    }

    if let Err(e) = run(state, settings, alerts_rx).await {
        fatal(&format!("бот остановлен с ошибкой: {e}"));
    }
}
