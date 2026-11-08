//! HTTP-сервер MiniApp.
//!
//! Живёт в том же процессе, что и бот: на хостинге (bothost.ru) это один
//! слот и один порт вместо двух приложений. Проверка `initData` обязательна
//! на каждом запросе: без подписи Telegram запрос не проходит.

pub mod api;
pub mod auth;

#[cfg(test)]
mod api_tests;
#[cfg(test)]
mod browser;

use axum::{
    routing::{get, post},
    Router,
};
use std::net::SocketAddr;
use tower_http::{cors::CorsLayer, services::ServeDir, trace::TraceLayer};
use tracing::info;

use crate::config::Settings;
use crate::services::AppState;

/// Собрать роутер MiniApp.
pub fn router(state: AppState, settings: &Settings) -> Router {
    // Каталог и профиль — только для подписанного пользователя.
    let protected = Router::new()
        .route("/api/catalog/categories", get(api::list_categories))
        .route("/api/catalog/products", get(api::list_products))
        .route("/api/catalog/top", get(api::top_products))
        .route("/api/orders", get(api::list_orders).post(api::create_order))
        .route("/api/orders/{id}/cancel", post(api::cancel_order))
        .route("/api/orders/{id}/pay", post(api::pay_order))
        .route("/api/profile", get(api::get_profile))
        .route("/api/profile/balance", get(api::get_balance))
        .route("/api/profile/transactions", get(api::list_transactions))
        .route("/api/profile/deposit", post(api::create_deposit))
        .route("/api/admin/auth", post(api::admin_auth))
        .route("/api/admin/stats", get(api::admin_stats))
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            auth::init_data_auth,
        ));

    let mut app = Router::new()
        .route("/health", get(|| async { "ok" }))
        .merge(protected)
        .with_state(state);

    // Собранный фронтенд: один origin для API и MiniApp, CORS не нужен.
    // Но CORS оставляем разрешённым: при отдельном деплое фронтенда (Node-слот
    // на хостинге) запросы пойдут с чужого origin, и без заголовков браузер
    // их заблокирует. Данные всё равно защищены подписью initData.
    app = app
        .layer(CorsLayer::permissive())
        .layer(TraceLayer::new_for_http());

    if let Some(dir) = settings.webapp_dir.as_ref() {
        // SPA-роутинг: неизвестный путь отдаёт index.html, иначе при перезагрузке
        // страницы приложение падало бы с 404.
        app = app.fallback_service(
            ServeDir::new(dir)
                .fallback(tower_http::services::ServeFile::new(dir.join("index.html"))),
        );
        info!("MiniApp раздаётся из {}", dir.display());
    } else {
        warn_about_missing_frontend();
    }

    app
}

/// Фронтента нет — это не поломка, но MiniApp без него не откроется.
fn warn_about_missing_frontend() {
    tracing::warn!(
        "каталог фронтенда не найден: MiniApp не откроется, но API работает. \
         Соберите frontend (npm ci && npm run build) и укажите путь в WEBAPP_DIR"
    );
}

/// Поднять сервер и ждать его остановки.
pub async fn serve(state: AppState, settings: Settings) -> Result<(), std::io::Error> {
    let addr = SocketAddr::from(([0, 0, 0, 0], settings.port));
    let app = router(state, &settings);

    let listener = tokio::net::TcpListener::bind(addr).await?;
    info!("API MiniApp слушает {addr}");

    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await
}

/// Остановка по Ctrl-C: контейнер на хостинге шлёт SIGTERM, а не Ctrl-C,
/// поэтому ловим оба сигнала.
async fn shutdown_signal() {
    let ctrl_c = async {
        tokio::signal::ctrl_c()
            .await
            .expect("не удалось повесить обработчик Ctrl-C");
    };

    #[cfg(unix)]
    let terminate = async {
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .expect("не удалось повесить обработчик SIGTERM")
            .recv()
            .await;
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => {}
        _ = terminate => {}
    }

    info!("HTTP-сервер останавливается");
}
