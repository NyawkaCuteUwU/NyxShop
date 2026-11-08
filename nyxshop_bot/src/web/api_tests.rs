//! Проверки HTTP-слоя MiniApp на настоящей базе.
//!
//! Компилятор не докажет, что middleware проверяет подпись, что деньги в
//! ответе приходят в долларах, а не в центах, и что чужой товар нельзя
//! купить чужим заказом. Здесь это проверяется целиком: подписанный
//! initData → запрос к роутеру → JSON в ответе.

#[cfg(test)]
mod tests {
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use hmac::{Hmac, Mac};
    use sha2::Sha256;
    use tower::ServiceExt;

    use crate::config::Settings;
    use crate::crypto::Cipher;
    use crate::services::AppState;

    type HmacSha256 = Hmac<Sha256>;

    const TOKEN: &str = "123456:TEST";

    /// Состояние на отдельной базе: тесты не должны видеть данные друг друга.
    async fn state(tag: &str) -> (AppState, Settings) {
        let url = format!("sqlite://target/web_{tag}.db?mode=rwc");
        for suffix in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("target/web_{tag}.db{suffix}"));
        }

        let mut settings = Settings::for_tests();
        settings.database_url = url.clone();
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

        (state, settings)
    }

    /// Подписать initData так же, как это делает Telegram.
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

        let mut out: Vec<String> = params.iter().map(|(k, v)| format!("{k}={v}")).collect();
        out.push(format!("hash={hash}"));
        out.join("&")
    }

    /// Подписанный initData пользователя с id 42.
    fn init_data(user_id: i64) -> String {
        let user = serde_json::json!({ "id": user_id, "first_name": "Тест", "username": "tester" })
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

    /// Запрос к API с подписью.
    async fn call(
        state: &AppState,
        settings: &Settings,
        method: &str,
        path: &str,
        body: Option<serde_json::Value>,
        init_data: Option<String>,
    ) -> (StatusCode, serde_json::Value) {
        call_with_admin(state, settings, method, path, body, init_data, None).await
    }

    /// Запрос к API с паролем админки в заголовке.
    async fn call_admin(
        state: &AppState,
        settings: &Settings,
        method: &str,
        path: &str,
        body: Option<serde_json::Value>,
        init_data: Option<String>,
        password: &str,
    ) -> (StatusCode, serde_json::Value) {
        call_with_admin(
            state,
            settings,
            method,
            path,
            body,
            init_data,
            Some(password),
        )
        .await
    }

    async fn call_with_admin(
        state: &AppState,
        settings: &Settings,
        method: &str,
        path: &str,
        body: Option<serde_json::Value>,
        init_data: Option<String>,
        admin_password: Option<&str>,
    ) -> (StatusCode, serde_json::Value) {
        let app = crate::web::router(state.clone(), settings);

        let mut builder = Request::builder().method(method).uri(path);
        if let Some(init_data) = init_data {
            builder = builder.header("X-Telegram-Init-Data", init_data);
        }
        if let Some(password) = admin_password {
            builder = builder.header("X-Admin-Password", password);
        }

        let request = match body {
            Some(body) => builder
                .header("Content-Type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
            None => builder.body(Body::empty()).unwrap(),
        };

        let response = app.oneshot(request).await.expect("роутер ответил");
        let status = response.status();

        let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
            .await
            .expect("тело прочитано");
        let json = if bytes.is_empty() {
            serde_json::Value::Null
        } else {
            serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null)
        };

        (status, json)
    }

    /// Товар со складом: цена 3.00 USDT, две единицы на складе.
    async fn seed_product(state: &AppState) -> i32 {
        let category_id: i32 = sqlx::query_scalar(
            "INSERT INTO categories (title, cat_type, sort_order) VALUES ('Файлы', 'files', 0) RETURNING id",
        )
        .fetch_one(state.db.inner())
        .await
        .expect("категория создана");

        let product_id: i32 = sqlx::query_scalar(
            "INSERT INTO products (category_id, title, price, kind, is_active, sort_order) VALUES ($1, 'Ключ', 300, 'other', 1, 0) RETURNING id",
        )
        .bind(category_id)
        .fetch_one(state.db.inner())
        .await
        .expect("товар создан");

        // Единица товара ссылается на файл и партию, поэтому без них склад
        // не завести: сначала админ-запись, потом партия, потом файлы.
        let admin_id: i32 = sqlx::query_scalar(
            "INSERT INTO users (tg_id, username) VALUES (900001, 'admin') RETURNING id",
        )
        .fetch_one(state.db.inner())
        .await
        .expect("админ создан");

        let batch_id: i32 = sqlx::query_scalar(
            "INSERT INTO batches (admin_id, item_count, status) VALUES ($1, 2, 'labeled') RETURNING id",
        )
        .bind(admin_id)
        .fetch_one(state.db.inner())
        .await
        .expect("партия создана");

        for n in 0..2 {
            let file_id: i32 = sqlx::query_scalar(
                "INSERT INTO files (filename, size_bytes, sha256, content) VALUES ($1, 3, $2, X'010203') RETURNING id",
            )
            .bind(format!("key-{n}.session"))
            .bind(format!("sha-key-{n}"))
            .fetch_one(state.db.inner())
            .await
            .expect("файл создан");

            sqlx::query(
                "INSERT INTO product_items (product_id, batch_id, file_id, status) VALUES ($1, $2, $3, 'available')",
            )
            .bind(product_id)
            .bind(batch_id)
            .bind(file_id)
            .execute(state.db.inner())
            .await
            .expect("единица создана");
        }

        product_id
    }

    #[tokio::test]
    async fn без_подписи_запрос_отклоняется() {
        let (state, settings) = state("auth").await;

        let (status, _) = call(
            &state,
            &settings,
            "GET",
            "/api/catalog/categories",
            None,
            None,
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);

        let (status, _) = call(
            &state,
            &settings,
            "GET",
            "/api/catalog/categories",
            None,
            Some("hash=подделка".to_string()),
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn каталог_отдаёт_цены_в_долларах() {
        let (state, settings) = state("catalog").await;
        seed_product(&state).await;

        let (status, body) = call(
            &state,
            &settings,
            "GET",
            "/api/catalog/products",
            None,
            Some(init_data(42)),
        )
        .await;

        assert_eq!(status, StatusCode::OK);
        let products = body["products"].as_array().expect("список товаров");
        let product = products.first().expect("товар есть");

        assert_eq!(product["price"], "3.00", "цена должна быть в долларах");
        assert_eq!(product["stock_count"], 2);
        assert_eq!(product["available"], true);
    }

    #[tokio::test]
    async fn категории_отдаются_без_вложенности_в_поле() {
        let (state, settings) = state("categories").await;
        seed_product(&state).await;

        let (status, body) = call(
            &state,
            &settings,
            "GET",
            "/api/catalog/categories",
            None,
            Some(init_data(42)),
        )
        .await;

        assert_eq!(status, StatusCode::OK);
        let categories = body["categories"].as_array().expect("список категорий");
        assert!(!categories.is_empty());
        assert!(categories[0]["title"].is_string());
    }

    #[tokio::test]
    async fn заказ_создаётся_и_попадает_в_историю() {
        let (state, settings) = state("orders").await;
        let product_id = seed_product(&state).await;

        let (status, body) = call(
            &state,
            &settings,
            "POST",
            "/api/orders",
            Some(serde_json::json!({ "product_id": product_id, "quantity": 2 })),
            Some(init_data(42)),
        )
        .await;

        assert_eq!(status, StatusCode::OK);
        let order_id = body["order_id"].as_i64().expect("id заказа");
        assert_eq!(body["price"], "6.00", "цена заказа — в долларах");

        let (status, body) = call(
            &state,
            &settings,
            "GET",
            "/api/orders",
            None,
            Some(init_data(42)),
        )
        .await;

        assert_eq!(status, StatusCode::OK);
        let orders = body["orders"].as_array().expect("список заказов");
        assert_eq!(orders.len(), 1);
        assert_eq!(orders[0]["id"], order_id);
        assert_eq!(orders[0]["price"], "6.00");
        assert_eq!(orders[0]["status"], "awaiting_payment");
    }

    #[tokio::test]
    async fn чужие_заказы_не_видны() {
        let (state, settings) = state("orders_private").await;
        let product_id = seed_product(&state).await;

        let (_, body) = call(
            &state,
            &settings,
            "POST",
            "/api/orders",
            Some(serde_json::json!({ "product_id": product_id, "quantity": 1 })),
            Some(init_data(42)),
        )
        .await;
        assert!(body["order_id"].is_i64());

        // Второй пользователь видит пустую историю.
        let (_, body) = call(
            &state,
            &settings,
            "GET",
            "/api/orders",
            None,
            Some(init_data(99)),
        )
        .await;
        assert!(body["orders"].as_array().expect("список").is_empty());
    }

    #[tokio::test]
    async fn заказать_больше_склада_нельзя() {
        let (state, settings) = state("orders_stock").await;
        let product_id = seed_product(&state).await;

        let (status, body) = call(
            &state,
            &settings,
            "POST",
            "/api/orders",
            Some(serde_json::json!({ "product_id": product_id, "quantity": 5 })),
            Some(init_data(42)),
        )
        .await;

        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(body["error"]
            .as_str()
            .expect("текст ошибки")
            .contains("наличии"));
    }

    #[tokio::test]
    async fn профиль_отдаёт_баланс_в_долларах() {
        let (state, settings) = state("profile").await;

        let (status, body) = call(
            &state,
            &settings,
            "GET",
            "/api/profile",
            None,
            Some(init_data(42)),
        )
        .await;

        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["balance_buyer"], "0.00");
        assert_eq!(body["is_admin"], false);
    }

    #[tokio::test]
    async fn админка_закрыта_для_обычного_пользователя() {
        let (state, settings) = state("admin").await;

        let (status, _) = call(
            &state,
            &settings,
            "GET",
            "/api/admin/stats",
            None,
            Some(init_data(42)),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
    }

    #[tokio::test]
    async fn админ_входит_с_паролем_и_видит_сводку() {
        let (state, settings) = state("admin_ok").await;
        // Админ по ADMIN_IDS (в for_tests это tg_id = 1).
        let init_data = init_data(1);

        let (status, body) = call_admin(
            &state,
            &settings,
            "POST",
            "/api/admin/auth",
            Some(serde_json::json!({ "password": "test-password" })),
            Some(init_data.clone()),
            "test-password",
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["ok"], true);

        let (status, body) = call_admin(
            &state,
            &settings,
            "GET",
            "/api/admin/stats",
            None,
            Some(init_data),
            "test-password",
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["stats"]["total_orders"], 0);
    }

    #[tokio::test]
    async fn статистика_без_пароля_не_отдаётся() {
        let (state, settings) = state("admin_stats_guard").await;

        // Даже админ по ADMIN_IDS не видит сводку без пароля: иначе второй
        // фактор обходится прямым запросом.
        let (status, _) = call(
            &state,
            &settings,
            "GET",
            "/api/admin/stats",
            None,
            Some(init_data(1)),
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn неверный_пароль_админки_отвергается() {
        let (state, settings) = state("admin_bad").await;

        let (status, _) = call_admin(
            &state,
            &settings,
            "POST",
            "/api/admin/auth",
            Some(serde_json::json!({ "password": "неверный" })),
            Some(init_data(1)),
            "неверный",
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn пополнение_требует_числовую_сумму() {
        let (state, settings) = state("deposit").await;

        let (status, body) = call(
            &state,
            &settings,
            "POST",
            "/api/profile/deposit",
            Some(serde_json::json!({ "amount": "не число" })),
            Some(init_data(42)),
        )
        .await;

        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(body["error"].is_string());
    }

    #[tokio::test]
    async fn health_отвечает_без_подписи() {
        let (state, settings) = state("health").await;

        let (status, _) = call(&state, &settings, "GET", "/health", None, None).await;
        assert_eq!(status, StatusCode::OK);
    }

    /// Живая проверка: настоящий сервер на порту и настоящие HTTP-запросы.
    ///
    /// Проверки выше бьют по роутеру напрямую, без сокета. Здесь поднимается
    /// реальный сервер — так видно, что заголовки, статусы и разбор JSON
    /// работают так же, как их увидит MiniApp в Telegram.
    #[tokio::test]
    async fn сервер_отвечает_по_http() {
        let (state, settings) = state("live").await;
        seed_product(&state).await;

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("порт занят");
        let addr = listener.local_addr().expect("адрес известен");

        let app = crate::web::router(state.clone(), &settings);
        tokio::spawn(async move {
            axum::serve(listener, app).await.expect("сервер работает");
        });

        let client = reqwest::Client::new();
        let init_data = init_data(42);

        // Без подписи — 401.
        let res = client
            .get(format!("http://{addr}/api/catalog/products"))
            .send()
            .await
            .expect("ответ получен");
        assert_eq!(res.status(), StatusCode::UNAUTHORIZED);

        // С подписью — каталог с ценами в долларах.
        let res = client
            .get(format!("http://{addr}/api/catalog/products"))
            .header("X-Telegram-Init-Data", &init_data)
            .send()
            .await
            .expect("ответ получен");
        assert_eq!(res.status(), StatusCode::OK);

        let body: serde_json::Value = res.json().await.expect("тело — JSON");
        let product = &body["products"][0];
        assert_eq!(product["price"], "3.00");
        assert_eq!(product["available"], true);

        // Заказ создаётся и цена приходит в долларах.
        let product_id = product["id"].as_i64().expect("id товара");
        let res = client
            .post(format!("http://{addr}/api/orders"))
            .header("X-Telegram-Init-Data", &init_data)
            .json(&serde_json::json!({ "product_id": product_id, "quantity": 2 }))
            .send()
            .await
            .expect("ответ получен");
        assert_eq!(res.status(), StatusCode::OK);

        let body: serde_json::Value = res.json().await.expect("тело — JSON");
        assert_eq!(body["price"], "6.00");

        // Здоровье — без подписи.
        let res = client
            .get(format!("http://{addr}/health"))
            .send()
            .await
            .expect("ответ получен");
        assert_eq!(res.status(), StatusCode::OK);
    }
}
