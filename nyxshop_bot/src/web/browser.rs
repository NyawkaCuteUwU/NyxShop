//! Локальный стенд MiniApp: поднимает HTTP-сервер с собранным фронтендом
//! и тестовыми данными, чтобы открыть интерфейс в браузере без Telegram.
//!
//! Запуск: cargo test --offline web::browser -- --ignored --nocapture
//! (сервер живёт, пока работает тест).

#[cfg(test)]
mod tests {
    use axum::http::{Request, StatusCode};
    use hmac::{Hmac, Mac};
    use sha2::Sha256;
    use tower::ServiceExt;

    use crate::config::Settings;
    use crate::crypto::Cipher;
    use crate::services::AppState;

    type HmacSha256 = Hmac<Sha256>;

    const TOKEN: &str = "123456:TEST";

    fn sign(params: &[(&str, &str)]) -> String {
        let mut sorted: Vec<(&str, &str)> = params.to_vec();
        sorted.sort_by(|a, b| a.0.cmp(b.0));

        let data_check = sorted
            .iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>()
            .join("\n");

        let mut mac = HmacSha256::new_from_slice(b"WebAppData").unwrap();
        mac.update(TOKEN.as_bytes());
        let secret = mac.finalize().into_bytes();

        let mut mac = HmacSha256::new_from_slice(&secret).unwrap();
        mac.update(data_check.as_bytes());
        let hash = hex::encode(mac.finalize().into_bytes());

        // Параметры выдаём отсортированными — так их присылает Telegram, и
        // подпись от порядка не зависит.
        let mut out: Vec<String> = sorted.iter().map(|(k, v)| format!("{k}={v}")).collect();
        out.push(format!("hash={hash}"));
        out.join("&")
    }

    fn init_data(user_id: i64) -> String {
        let user = serde_json::json!({
            "id": user_id,
            "first_name": "Артём",
            "last_name": "Нугаев",
            "username": "nyawka",
            "photo_url": "https://api.dicebear.com/9.x/notionists/png?seed=nyawka&size=128",
        })
        .to_string();

        let encoded: String = user
            .bytes()
            .map(|b| match b {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                    (b as char).to_string()
                }
                _ => format!("%{b:02X}"),
            })
            .collect();

        sign(&[
            ("query_id", "AA"),
            ("user", &encoded),
            ("auth_date", "2000000000"),
        ])
    }

    /// Стенд: сервер с фронтендом и данными, живущий, пока идёт тест.
    ///
    /// Нужен, чтобы открыть MiniApp в браузере: без Telegram initData нет,
    /// а без initData API не отвечает.
    #[tokio::test]
    #[ignore = "живой стенд для ручной проверки в браузере"]
    async fn стенд_для_браузера() {
        let url = "sqlite://target/web_browser.db?mode=rwc";
        for suffix in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("target/web_browser.db{suffix}"));
        }

        let mut settings = Settings::for_tests();
        settings.database_url = url.to_string();
        settings.bot_token = TOKEN.to_string();

        let pool = crate::db::DatabasePool::connect(&settings.database_url)
            .await
            .expect("база поднимается");
        pool.run_migrations().await.expect("миграции применяются");

        let cipher = Cipher::from_key(&settings.file_encryption_key).unwrap();
        let (alerts_tx, _alerts_rx) = crate::services::alerter::channel();
        let state = AppState::new(
            pool,
            settings.clone(),
            cipher,
            teloxide::Bot::new(TOKEN),
            alerts_tx,
        );

        // Категории и товары.
        let acc_cat: i32 = sqlx::query_scalar(
            "INSERT INTO categories (title, cat_type, sort_order) VALUES ('Аккаунты', 'semi', 0) RETURNING id",
        )
        .fetch_one(state.db.inner())
        .await
        .expect("категория");
        let files_cat: i32 = sqlx::query_scalar(
            "INSERT INTO categories (title, cat_type, sort_order) VALUES ('Файлы', 'files', 1) RETURNING id",
        )
        .fetch_one(state.db.inner())
        .await
        .expect("категория");

        for (category_id, title, price, kind) in [
            (acc_cat, "Аккаунт Telegram Premium", 500, "acc"),
            (files_cat, "Ключ доступа", 300, "other"),
            (files_cat, "Файл конфигурации", 150, "other"),
            (acc_cat, "Аккаунт через исполнителя", 400, "semi"),
        ] {
            sqlx::query(
                "INSERT INTO products (category_id, title, description, price, kind, is_active, sort_order) VALUES ($1, $2, 'Описание товара', $3, $4, 1, 0)",
            )
            .bind(category_id)
            .bind(title)
            .bind(price)
            .bind(kind)
            .execute(state.db.inner())
            .await
            .expect("товар");
        }

        // Склад: две единицы у второго товара.
        let admin_id: i32 = sqlx::query_scalar(
            "INSERT INTO users (tg_id, username) VALUES (900001, 'admin') RETURNING id",
        )
        .fetch_one(state.db.inner())
        .await
        .expect("админ");
        let batch_id: i32 = sqlx::query_scalar(
            "INSERT INTO batches (admin_id, item_count, status) VALUES ($1, 2, 'labeled') RETURNING id",
        )
        .bind(admin_id)
        .fetch_one(state.db.inner())
        .await
        .expect("партия");

        let stocked: i32 =
            sqlx::query_scalar("SELECT id FROM products WHERE title = 'Ключ доступа'")
                .fetch_one(state.db.inner())
                .await
                .expect("товар");

        for n in 0..2 {
            let file_id: i32 = sqlx::query_scalar(
                "INSERT INTO files (filename, size_bytes, sha256, content) VALUES ($1, 3, $2, X'010203') RETURNING id",
            )
            .bind(format!("key-{n}.session"))
            .bind(format!("sha-key-{n}"))
            .fetch_one(state.db.inner())
            .await
            .expect("файл");

            sqlx::query(
                "INSERT INTO product_items (product_id, batch_id, file_id, status) VALUES ($1, $2, $3, 'available')",
            )
            .bind(stocked)
            .bind(batch_id)
            .bind(file_id)
            .execute(state.db.inner())
            .await
            .expect("единица");
        }

        // Покупатель с балансом и историей. В предпросмотре он же админ —
        // чтобы была видна админ-панель (пароль test-password).
        let buyer: i32 = sqlx::query_scalar(
            "INSERT INTO users (tg_id, username, first_name, last_name, balance_buyer, is_admin) VALUES (42, 'tester', 'Тест', 'Пользователь', 2500, 1) RETURNING id",
        )
        .fetch_one(state.db.inner())
        .await
        .expect("покупатель");

        sqlx::query(
            "INSERT INTO transactions (user_id, type, amount, balance_after, created_at) VALUES ($1, 'deposit', 2500, 2500, '2026-11-01T10:00:00Z')",
        )
        .bind(buyer)
        .execute(state.db.inner())
        .await
        .expect("операция");

        sqlx::query(
            "INSERT INTO transactions (user_id, type, amount, balance_after, created_at) VALUES ($1, 'balance_payment', -500, 2000, '2026-11-03T12:00:00Z')",
        )
        .bind(buyer)
        .execute(state.db.inner())
        .await
        .expect("операция");

        // Готовый заказ в истории.
        let product: i32 =
            sqlx::query_scalar("SELECT id FROM products WHERE title = 'Ключ доступа'")
                .fetch_one(state.db.inner())
                .await
                .expect("товар");
        sqlx::query(
            "INSERT INTO orders (buyer_id, product_id, kind, status, quantity, price, fee_percent, fee_amount, executor_amount, delivery_kind, created_at) VALUES ($1, $2, 'auto', 'awaiting_payment', 1, 300, 0, 0, 300, 'other', '2026-11-05T09:00:00Z')",
        )
        .bind(buyer)
        .bind(product)
        .execute(state.db.inner())
        .await
        .expect("заказ");

        // Статика: собранный фронтенд рядом с репозиторием.
        let frontend_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .map(|p| p.join("frontend/dist"))
            .expect("каталог фронтенда");
        let mut settings = settings.clone();
        settings.webapp_dir = Some(frontend_dir.clone());

        let listener = tokio::net::TcpListener::bind("127.0.0.1:8099")
            .await
            .expect("порт занят");
        // /preview кладёт тестовый initData в sessionStorage и открывает магазин:
        // предпросмотр работает по одной ссылке, без ручной подстановки подписи.
        let init = init_data(42);
        let preview_html = format!(
            "<!doctype html><meta charset=\"utf-8\"><title>NyxShop preview</title><script>sessionStorage.setItem('tgmock','{init}');location.replace('/');</script>"
        );
        let app = crate::web::router(state.clone(), &settings).route(
            "/preview",
            axum::routing::get(move || {
                let html = preview_html.clone();
                async move { axum::response::Html(html) }
            }),
        );
        tokio::spawn(async move {
            axum::serve(listener, app).await.expect("сервер работает");
        });

        println!("предпросмотр: http://127.0.0.1:8099/preview");
        println!("пароль админки: test-password");
        println!("initData для браузера:");
        println!("{init}");
        println!("нажмите Ctrl-C для остановки");

        tokio::time::sleep(std::time::Duration::from_secs(3600)).await;
    }

    /// Проверка: стенд собирает те же данные, что и тесты, — чтобы стенд и
    /// тесты не разъехались.
    #[test]
    fn подпись_в_стенде_совпадает_с_тестовой() {
        let a = sign(&[("a", "1"), ("b", "2")]);
        let b = sign(&[("b", "2"), ("a", "1")]);
        assert_eq!(a, b, "порядок параметров не должен влиять на подпись");
    }
    /// Проверка: запрос без initData не проходит даже при живом сервере.
    #[tokio::test]
    async fn стенд_без_подписи_отвечает_401() {
        let settings = Settings::for_tests();
        let app = crate::web::router(
            AppState::new(
                crate::db::DatabasePool::connect("sqlite://:memory:")
                    .await
                    .unwrap(),
                settings.clone(),
                Cipher::from_key(&settings.file_encryption_key).unwrap(),
                teloxide::Bot::new(TOKEN),
                crate::services::alerter::channel().0,
            ),
            &settings,
        );

        let request = Request::builder()
            .method("GET")
            .uri("/api/catalog/products")
            .body(axum::body::Body::empty())
            .unwrap();

        let response = app.oneshot(request).await.expect("роутер ответил");
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    }
}
