//! Сквозные проверки заказов и денег на реальной SQLite-базе.
//!
//! Комппилятор не докажет, что `$1`-плейсхолдеры, `strftime`-даты и атомарный
//! захват заявки работают вместе. Здесь именно это и проверяется — на файловой
//! базе, без сети: Telegram-объект собран с фиктивным токеном, а все отправки в
//! проверяемых путях либо не делаются, либо терпят ошибку молча.

#[cfg(test)]
mod tests {
    use crate::config::Settings;
    use crate::models::CreateOrderRequest;
    use crate::services::{
        arbitration, balance, chat, promo, rating, reconcile, semi, settings, stats, support,
        withdrawals, AppState,
    };
    use crate::{crypto, db::DatabasePool};

    /// Отдельная база на сценарий: тесты не должны зависеть друг от друга.
    async fn state(tag: &str) -> AppState {
        let url = format!("sqlite://target/flow_{tag}.db?mode=rwc");
        for suffix in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("target/flow_{tag}.db{suffix}"));
        }

        let settings = Settings {
            database_url: url.clone(),
            ..Settings::for_tests()
        };

        let pool = DatabasePool::connect(&settings.database_url)
            .await
            .expect("бада поднимается");
        pool.run_migrations().await.expect("миграции применяются");

        let cipher = crypto::Cipher::from_key(&settings.file_encryption_key).unwrap();
        let (alerts_tx, _alerts_rx) = crate::services::alerter::channel();
        let state = AppState::new(
            pool,
            settings,
            cipher,
            teloxide::Bot::new("123456:TEST"),
            alerts_tx,
        );

        settings::ensure_defaults(&state)
            .await
            .expect("настройки по умолчанию");
        state
    }

    async fn scalar_i64(state: &AppState, sql: &str) -> i64 {
        sqlx::query_scalar::<_, i64>(sql)
            .fetch_one(state.db.inner())
            .await
            .unwrap_or_else(|e| panic!("запрос «{sql}» не прошёл: {e}"))
    }

    async fn order_status(state: &AppState, order_id: i32) -> String {
        sqlx::query_scalar::<_, String>("SELECT status FROM orders WHERE id = $1")
            .bind(order_id)
            .fetch_one(state.db.inner())
            .await
            .unwrap()
    }

    /// Категория + товар + склад из `count` позиций. Возвращает (product_id, category_id).
    async fn seed_product(
        state: &AppState,
        kind: &str,
        price_cents: i64,
        stock: i64,
    ) -> (i32, i32) {
        let admin = crate::services::profile::upsert_user(
            state,
            1,
            Some("admin".to_string()),
            Some("Админ".to_string()),
            None,
        )
        .await
        .unwrap();

        let category_id: i32 = sqlx::query_scalar(
            "INSERT INTO categories (title, cat_type, is_active) VALUES ('Тест', 'files', 1) RETURNING id",
        )
        .fetch_one(state.db.inner())
        .await
        .unwrap();

        let product_id: i32 = sqlx::query_scalar(
            "INSERT INTO products (category_id, title, price, kind, is_active) VALUES ($1, 'Товар', $2, $3, 1) RETURNING id",
        )
        .bind(category_id)
        .bind(price_cents)
        .bind(kind)
        .fetch_one(state.db.inner())
        .await
        .unwrap();

        // Склад нужен только автоматической выдаче: позиции ссылается на файл и партию.
        if stock > 0 {
            let batch_id: i32 = sqlx::query_scalar(
                "INSERT INTO batches (admin_id, item_count, status) VALUES ($1, $2, 'labeled') RETURNING id",
            )
            .bind(admin)
            .bind(stock)
            .fetch_one(state.db.inner())
            .await
            .unwrap();

            for n in 0..stock {
                let file_id: i32 = sqlx::query_scalar(
                    "INSERT INTO files (filename, size_bytes, sha256, content) VALUES ($1, 3, $2, X'010203') RETURNING id",
                )
                .bind(format!("{kind}-{n}.session"))
                .bind(format!("sha-{kind}-{n}"))
                .fetch_one(state.db.inner())
                .await
                .unwrap();

                sqlx::query(
                    "INSERT INTO product_items (product_id, batch_id, file_id, status) VALUES ($1, $2, $3, 'available')",
                )
                .bind(product_id)
                .bind(batch_id)
                .bind(file_id)
                .execute(state.db.inner())
                .await
                .unwrap();
            }
        }

        (product_id, category_id)
    }

    async fn user(state: &AppState, tg_id: i64, name: &str) -> i32 {
        crate::services::profile::upsert_user(
            state,
            tg_id,
            Some(name.to_string()),
            Some(name.to_string()),
            None,
        )
        .await
        .unwrap()
    }

    /// Счёт должен быть закрыт иначе, чем через CryptoBot: в тестах сети нет.
    async fn mark_order_paid(state: &AppState, order_id: i32) -> String {
        crate::services::orders::complete_paid_order(state, order_id)
            .await
            .unwrap()
            .expect("заказ перевёлся в оплаченный статус")
    }

    #[tokio::test]
    async fn типы_выдачи_после_переименования() {
        // `acc`, `other` и унаследованный `unit` — один и тот же путь: склад
        // резервируется, заказ закрывается, единицы уходят в sold. Если какая-то
        // ветка кода знает только одно написание, товар перестанет продаваться.
        for kind in ["acc", "other", "unit"] {
            let state = state(&format!("kind_{kind}")).await;
            let (product_id, _) = seed_product(&state, kind, 1000, 2).await;
            let buyer = user(&state, 700, "buyer").await;

            let (order_id, price) = crate::services::orders::create_order(
                &state,
                buyer,
                &CreateOrderRequest {
                    product_id,
                    quantity: Some(1),
                },
                None,
            )
            .await
            .unwrap_or_else(|e| panic!("{kind}: заказ не оформился: {e}"));

            assert_eq!(price, 1000);
            assert_eq!(
                state.available_count(product_id).await.unwrap(),
                1,
                "{kind}: склад не зарезервирован"
            );

            let status = mark_order_paid(&state, order_id).await;
            assert_eq!(status, "completed", "{kind}: заказ не закрыт");
            assert_eq!(
                state.available_count(product_id).await.unwrap(),
                1,
                "{kind}: со склада ушло не то"
            );

            // Тип выдачи влияет на обещания покупателю: гарантия есть только у
            // аккаунтов, и `other` не должен её получать.
            let order = crate::services::orders::get_order(&state, order_id, buyer)
                .await
                .unwrap()
                .expect("заказ читается");
            assert_eq!(
                order.is_account_product(),
                matches!(kind, "acc" | "unit"),
                "{kind}: тип заказа определён неверно"
            );
        }
    }

    #[tokio::test]
    async fn неизвестный_тип_товара_не_продаётся() {
        let state = state("kind_bad").await;
        let (product_id, _) = seed_product(&state, "аыва", 1000, 1).await;
        let buyer = user(&state, 700, "buyer").await;

        let error = crate::services::orders::create_order(
            &state,
            buyer,
            &CreateOrderRequest {
                product_id,
                quantity: Some(1),
            },
            None,
        )
        .await
        .expect_err("товар без понятного типа продавать нельзя");
        assert!(error.contains("аыва"), "причина не названа: {error}");
    }

    #[tokio::test]
    async fn смена_номера_не_оформляется_общим_путём() {
        // У товара типа `phone` номер покупает отдельный сценарий с выбором
        // страны и оператора. Общий путь создал бы заказ без номера: покупатель
        // заплатил бы и не получил ничего.
        let state = state("kind_phone").await;
        let (product_id, _) = seed_product(&state, "phone", 1000, 0).await;
        let buyer = user(&state, 700, "buyer").await;

        let error = crate::services::orders::create_order(
            &state,
            buyer,
            &CreateOrderRequest {
                product_id,
                quantity: Some(1),
            },
            None,
        )
        .await
        .expect_err("смена номера через общий путь оформляться не должна");
        assert!(
            error.contains("смена номера"),
            "причина не названа: {error}"
        );
    }

    #[tokio::test]
    async fn тип_выдачи_в_заказе_не_меняется_вместе_с_товаром() {
        // Админ может переключить тип товара уже после выдачи. Обещания по
        // оплаченному заказу (гарантия, меню «Аккаунт») от этого меняться не
        // должны: покупатель брал аккаунт.
        let state = state("kind_frozen").await;
        let (product_id, _) = seed_product(&state, "acc", 1000, 2).await;
        let buyer = user(&state, 700, "buyer").await;

        let (order_id, _) = crate::services::orders::create_order(
            &state,
            buyer,
            &CreateOrderRequest {
                product_id,
                quantity: Some(1),
            },
            None,
        )
        .await
        .unwrap();
        mark_order_paid(&state, order_id).await;

        sqlx::query("UPDATE products SET kind = 'other' WHERE id = $1")
            .bind(product_id)
            .execute(state.db.inner())
            .await
            .unwrap();

        let order = crate::services::orders::get_order(&state, order_id, buyer)
            .await
            .unwrap()
            .expect("заказ читается");
        assert!(
            order.is_account_product(),
            "тип выдачи в заказе послушался смены типа товара"
        );
    }

    #[tokio::test]
    async fn автоматическая_выдача_и_гарантия() {
        let state = state("auto").await;
        let (product_id, _) = seed_product(&state, "unit", 1000, 2).await;
        let buyer = user(&state, 700, "buyer").await;

        let (order_id, price) = crate::services::orders::create_order(
            &state,
            buyer,
            &CreateOrderRequest {
                product_id,
                quantity: Some(1),
            },
            None,
        )
        .await
        .unwrap();
        assert_eq!(price, 1000, "цена заказа — базовая цена товара в центах");
        assert_eq!(
            scalar_i64(
                &state,
                "SELECT COUNT(*) FROM product_items WHERE status='reserved'"
            )
            .await,
            1
        );

        assert_eq!(mark_order_paid(&state, order_id).await, "completed");
        assert_eq!(order_status(&state, order_id).await, "completed");
        assert_eq!(
            scalar_i64(
                &state,
                "SELECT COUNT(*) FROM product_items WHERE status='sold'"
            )
            .await,
            1
        );
        // Гарантия 7 дней из настроек должна быть проставлена на проданной позиции.
        assert_eq!(
            scalar_i64(&state, "SELECT COUNT(*) FROM product_items WHERE status='sold' AND warranty_expires_at IS NOT NULL")
            .await,
            1
        );

        let (ok, issues) = reconcile::check(&state).await.unwrap();
        assert!(ok, "сверка чистая: {issues:?}");
    }

    #[tokio::test]
    async fn оплата_с_баланса_списывает_один_раз() {
        let state = state("balance_pay").await;
        let (product_id, _) = seed_product(&state, "unit", 1000, 3).await;
        let buyer = user(&state, 780, "buyer").await;

        // 25.00 на балансе. Начисление как админское: депозит в сверке требует
        // оплаченного счёта, а сети в тестах нет.
        let mut tx = state.db.inner().begin().await.unwrap();
        balance::credit_user_in_tx(&mut tx, buyer, 2500, "admin_credit", None, false)
            .await
            .unwrap();
        tx.commit().await.unwrap();

        let (order_id, _) = crate::services::orders::create_order(
            &state,
            buyer,
            &CreateOrderRequest {
                product_id,
                quantity: Some(2),
            },
            None,
        )
        .await
        .unwrap();

        // Ровно тот путь, который идёт по кнопке «С баланса»: списание и
        // закрытие заказа в одной транзакции, журнал — внутри списания.
        let mut tx = state.db.inner().begin().await.unwrap();
        let rest = balance::debit_user_in_tx(
            &mut tx,
            buyer,
            2000,
            "balance_payment",
            Some(order_id),
            false,
        )
        .await
        .unwrap();
        let status = crate::services::orders::complete_paid_order_tx(&mut tx, order_id, 7)
            .await
            .unwrap();
        tx.commit().await.unwrap();

        assert_eq!(status.as_deref(), Some("completed"), "автозаказ закрыт");
        assert_eq!(rest, 500, "остаток 25.00 − 20.00");
        assert_eq!(
            balance::get_balance(&state, buyer)
                .await
                .unwrap()
                .balance_buyer,
            500,
            "деньги списаны ровно один раз"
        );

        let (ok, issues) = reconcile::check(&state).await.unwrap();
        assert!(ok, "сверка чистая: {issues:?}");
    }

    /// Регрессия: возврат по смене номера. Раньше «резерв» стоял в самом
    /// возврате и требовал `sim_order_id IS NULL`, а у оплаченного заказа номер
    /// уже куплен — значит возврат падал навсегда, деньги висели в заказе, а
    /// воркер крутил таймаут по кругу.
    #[tokio::test]
    async fn смена_номера_возвращает_деньги_после_покупки_номера() {
        let state = state("phc_refund").await;
        let (product_id, _) = seed_product(&state, "phone_change", 1500, 0).await;
        let buyer = user(&state, 790, "buyer").await;

        let order_id = crate::services::phone_change::create_order(
            &state, buyer, product_id, 1500, "ru", "beeline",
        )
        .await
        .unwrap();
        mark_order_paid(&state, order_id).await;

        // Так выглядит заказ после того, как воркер купил номер у провайдера.
        sqlx::query("UPDATE orders SET status='active', sim_order_id='777', phone_number='9998877665' WHERE id = $1")
            .bind(order_id)
            .execute(state.db.inner())
            .await
            .unwrap();

        let outcome = crate::services::phone_change::cancel_order(&state, order_id, buyer)
            .await
            .unwrap();
        assert_eq!(outcome.refunded_cents, 1500, "цена возвращена полностью");
        assert_eq!(order_status(&state, order_id).await, "cancelled");
        assert_eq!(
            balance::get_balance(&state, buyer)
                .await
                .unwrap()
                .balance_buyer,
            1500
        );

        let (ok, issues) = reconcile::check(&state).await.unwrap();
        assert!(ok, "сверка чистая: {issues:?}");
    }

    #[tokio::test]
    async fn полуавтоматика_взять_выполнить_подтвердить() {
        let state = state("semi").await;
        let (product_id, _) = seed_product(&state, "semi", 1000, 0).await;
        let buyer = user(&state, 710, "buyer").await;
        let executor = user(&state, 711, "exec").await;
        // Исполнитель должен быть исполнителем в базе.
        sqlx::query("UPDATE users SET is_executor = 1 WHERE id = $1")
            .bind(executor)
            .execute(state.db.inner())
            .await
            .unwrap();

        let (order_id, _) = crate::services::orders::create_order(
            &state,
            buyer,
            &CreateOrderRequest {
                product_id,
                quantity: Some(1),
            },
            None,
        )
        .await
        .unwrap();
        assert_eq!(mark_order_paid(&state, order_id).await, "published");

        // Текст заявки собирается без обращения к группе.
        let text = semi::publish_text(&state, order_id).await.unwrap();
        assert!(text.contains("Новая заявка"), "текст заявки: {text}");

        semi::check_can_take(&state, executor, 0).await.unwrap();
        // Рейтинг 300 даёт две ступени скидки по 1% → комиссия 18% вместо 20%.
        let payout = semi::take_order(&state, order_id, executor, 300)
            .await
            .unwrap();
        assert_eq!(payout, 820, "скидка рейтинга применена к сумме исполнителя");
        assert_eq!(order_status(&state, order_id).await, "taken");

        // Второй исполнитель не может взять занятую заявку.
        let other = user(&state, 712, "exec2").await;
        assert!(semi::take_order(&state, order_id, other, 0).await.is_err());

        semi::executor_done(&state, order_id).await.unwrap();
        assert_eq!(order_status(&state, order_id).await, "done");

        semi::buyer_confirm(&state, order_id).await.unwrap();
        assert_eq!(order_status(&state, order_id).await, "completed");

        let balances = balance::get_balance(&state, executor).await.unwrap();
        assert_eq!(balances.balance_executor, 820, "выплата легла исполнителю");
        let profile = crate::services::profile::get_profile(&state, executor)
            .await
            .unwrap();
        assert_eq!(
            profile.rating_points, 10,
            "за завершённый заказ начислены очки рейтинга"
        );

        let (ok, issues) = reconcile::check(&state).await.unwrap();
        assert!(ok, "сверка чистая: {issues:?}");
    }

    #[tokio::test]
    async fn отмена_по_согласию_возвращает_деньги_и_ставит_кулдаун() {
        let state = state("cancel").await;
        let (product_id, _) = seed_product(&state, "semi", 1500, 0).await;
        let buyer = user(&state, 720, "buyer").await;
        let executor = user(&state, 721, "exec").await;

        let (order_id, _) = crate::services::orders::create_order(
            &state,
            buyer,
            &CreateOrderRequest {
                product_id,
                quantity: Some(1),
            },
            None,
        )
        .await
        .unwrap();
        mark_order_paid(&state, order_id).await;
        semi::take_order(&state, order_id, executor, 0)
            .await
            .unwrap();

        // Инициатор — исполнитель: он же и получает кулдаун (ТЗ 7.9).
        semi::request_cancel(&state, order_id, "executor")
            .await
            .unwrap();
        assert_eq!(order_status(&state, order_id).await, "cancel_requested");

        // Инициатор не может подтвердить свою же отмену: иначе исполнитель,
        // которому заказ разонравился, уводит деньги без слова покупателя.
        let self_accept = semi::accept_cancel(&state, order_id, executor).await;
        assert!(self_accept.is_err(), "самовзятая отмена отклонена");
        assert_eq!(order_status(&state, order_id).await, "cancel_requested");

        // Подтверждает вторая сторона — покупатель.
        semi::accept_cancel(&state, order_id, buyer).await.unwrap();
        assert_eq!(order_status(&state, order_id).await, "cancelled");

        let balances = balance::get_balance(&state, buyer).await.unwrap();
        assert_eq!(
            balances.balance_buyer, 1500,
            "покупатель получил возврат полностью"
        );
        assert!(rating::cooldown_remaining(&state, executor).await.unwrap() > 0);

        let (ok, issues) = reconcile::check(&state).await.unwrap();
        assert!(ok, "сверка чистая: {issues:?}");
    }

    #[tokio::test]
    async fn арбитраж_возврат_покупателю() {
        let state = state("arb").await;
        let (product_id, _) = seed_product(&state, "semi", 2000, 0).await;
        let buyer = user(&state, 730, "buyer").await;
        let executor = user(&state, 731, "exec").await;
        let admin = user(&state, 1, "admin").await;

        let (order_id, _) = crate::services::orders::create_order(
            &state,
            buyer,
            &CreateOrderRequest {
                product_id,
                quantity: Some(1),
            },
            None,
        )
        .await
        .unwrap();
        mark_order_paid(&state, order_id).await;
        semi::take_order(&state, order_id, executor, 0)
            .await
            .unwrap();

        let arb_id = semi::open_arbitrage(&state, order_id, "buyer", "товар не выдан")
            .await
            .unwrap();
        assert_eq!(order_status(&state, order_id).await, "arbitrage");

        arbitration::take_for_review(&state, arb_id, admin)
            .await
            .unwrap();
        let outcome = arbitration::resolve_refund_buyer(&state, arb_id, admin, "возврат полностью")
            .await
            .unwrap();
        assert_eq!(outcome.refund_cents, 2000);
        assert_eq!(order_status(&state, order_id).await, "cancelled");

        let balances = balance::get_balance(&state, buyer).await.unwrap();
        assert_eq!(balances.balance_buyer, 2000);

        let (ok, issues) = reconcile::check(&state).await.unwrap();
        assert!(ok, "сверка чистая: {issues:?}");
    }

    #[tokio::test]
    async fn промокод_уменьшает_цену_и_комиссию() {
        let state = state("promo").await;
        let (product_id, category_id) = seed_product(&state, "unit", 1000, 3).await;
        let buyer = user(&state, 740, "buyer").await;

        let code = promo::create(
            &state,
            Some(1000),
            None,
            "global",
            None,
            None,
            Some(5),
            Some(30),
        )
        .await
        .unwrap();
        let found = promo::find_active(&state, &code, product_id, category_id)
            .await
            .unwrap()
            .expect("свежий промокод находится");
        assert_eq!(promo::discount_for(&state, &found, 1000).await, 100);

        let (order_id, price) = crate::services::orders::create_order(
            &state,
            buyer,
            &CreateOrderRequest {
                product_id,
                quantity: Some(1),
            },
            Some(&code),
        )
        .await
        .unwrap();
        assert_eq!(price, 900, "скидка применена до расчёта комиссии");
        // Комиссия 20% уже от уменьшенной цены.
        assert_eq!(
            scalar_i64(
                &state,
                &format!("SELECT fee_amount FROM orders WHERE id = {order_id}")
            )
            .await,
            180
        );
        assert_eq!(
            scalar_i64(
                &state,
                &format!("SELECT used_count FROM promo_codes WHERE code = '{code}'")
            )
            .await,
            1,
            "промокод засчитан один раз"
        );
    }

    #[tokio::test]
    async fn отмена_заказа_возвращает_промокод() {
        let state = state("promo_cancel").await;
        let (product_id, category_id) = seed_product(&state, "unit", 1000, 3).await;
        let buyer = user(&state, 741, "buyer").await;

        let code = promo::create(
            &state,
            Some(1000),
            None,
            "global",
            None,
            None,
            Some(1),
            Some(30),
        )
        .await
        .unwrap();

        let (order_id, _) = crate::services::orders::create_order(
            &state,
            buyer,
            &CreateOrderRequest {
                product_id,
                quantity: Some(1),
            },
            Some(&code),
        )
        .await
        .unwrap();

        // Лимит из одного использования выбран не случайно: пока счёт не
        // освобождён, второй заказ с этим кодом не оформляется.
        assert!(
            promo::find_active(&state, &code, product_id, category_id)
                .await
                .unwrap()
                .is_none(),
            "израсходованный промокод не находится"
        );

        crate::services::orders::cancel_order(&state, order_id, buyer)
            .await
            .unwrap();

        assert_eq!(
            scalar_i64(
                &state,
                &format!("SELECT used_count FROM promo_codes WHERE code = '{code}'")
            )
            .await,
            0,
            "отменённый заказ не сжигает промокод"
        );
        assert!(
            promo::find_active(&state, &code, product_id, category_id)
                .await
                .unwrap()
                .is_some(),
            "промокод снова можно применить"
        );

        // Повторная отмена того же заказа не должна уводить счёт в минус.
        let mut tx = state.db.inner().begin().await.unwrap();
        promo::release(&mut tx, order_id).await.unwrap();
        tx.commit().await.unwrap();
        assert_eq!(
            scalar_i64(
                &state,
                &format!("SELECT used_count FROM promo_codes WHERE code = '{code}'")
            )
            .await,
            0,
            "второй вызов ничего не меняет"
        );
    }

    #[tokio::test]
    async fn промокод_с_неизвестной_областью_не_работает_глобально() {
        let state = state("promo_scope").await;
        let (product_id, category_id) = seed_product(&state, "unit", 1000, 3).await;

        // Прямая вставка: через админку такие коды не создаются, но в базе
        // уже может лежать код с опечаткой в scope.
        sqlx::query(
            r#"
            INSERT INTO promo_codes (code, discount_type, discount_value, scope, category_id,
                                     max_uses, used_count, is_active, created_at)
            VALUES ('TYPO1', 'percent', 1000, 'сat', NULL, NULL, 0, 1,
                    strftime('%Y-%m-%dT%H:%M:%SZ','now'))
            "#,
        )
        .execute(state.db.inner())
        .await
        .unwrap();

        assert!(
            promo::find_active(&state, "TYPO1", product_id, category_id)
                .await
                .unwrap()
                .is_none(),
            "опечатка в scope не открывает скидку на весь каталог"
        );
    }

    #[tokio::test]
    async fn комиссия_не_съедает_цену_а_нулевая_выплата_не_ломает_заказ() {
        let state = state("fee_clamp").await;
        let (product_id, _) = seed_product(&state, "unit", 1, 3).await;
        let buyer = user(&state, 780, "buyer").await;

        // Столько можно ввести и в настройках, и в админке: процент приходит
        // из строки, его никто не ограничивает сверху.
        sqlx::query("UPDATE products SET service_fee_percent = 20000 WHERE id = $1")
            .bind(product_id)
            .execute(state.db.inner())
            .await
            .unwrap();

        let (order_id, price) = crate::services::orders::create_order(
            &state,
            buyer,
            &CreateOrderRequest {
                product_id,
                quantity: Some(1),
            },
            None,
        )
        .await
        .unwrap();
        assert_eq!(price, 1);

        let (fee, executor_amount): (i64, i64) =
            sqlx::query_as("SELECT fee_amount, executor_amount FROM orders WHERE id = $1")
                .bind(order_id)
                .fetch_one(state.db.inner())
                .await
                .unwrap();
        assert_eq!(fee, 1, "комиссия ограничена ценой заказа");
        assert_eq!(executor_amount, 0, "доля исполнителя не уходит в минус");

        // Нулевая выплата — не ошибка, иначе «Подтвердить» по такому заказу не
        // прошёл бы никогда, и он завис бы в «done» навсегда.
        let mut tx = state.db.inner().begin().await.unwrap();
        let before = balance::get_balance(&state, buyer)
            .await
            .unwrap()
            .balance_executor;
        assert_eq!(
            balance::credit_user_in_tx(&mut tx, buyer, 0, "executor_payout", Some(order_id), true)
                .await
                .unwrap(),
            before
        );
        tx.commit().await.unwrap();

        assert_eq!(
            sqlx::query_scalar::<_, i64>(
                "SELECT COUNT(*) FROM transactions WHERE order_id = $1 AND type = 'executor_payout'",
            )
            .bind(order_id)
            .fetch_one(state.db.inner())
            .await
            .unwrap(),
            0,
            "нулевое движение не засоряет журнал"
        );

        let (ok, issues) = reconcile::check(&state).await.unwrap();
        assert!(ok, "сверка чистая: {issues:?}");
    }

    #[tokio::test]
    async fn вывод_исполнителя_забирает_и_возвращает_холд() {
        let state = state("wd").await;
        let executor = user(&state, 750, "exec").await;
        let admin = user(&state, 1, "admin").await;
        // Вывод разрешён только действующему исполнителю.
        sqlx::query("UPDATE users SET is_executor = 1 WHERE id = $1")
            .bind(executor)
            .execute(state.db.inner())
            .await
            .unwrap();

        // Баланс исполнителя не зарабатывается депозитом (тот кладётся на
        // покупательскую сторону), поэтому начисляем как админское начисление.
        let mut tx = state.db.inner().begin().await.unwrap();
        balance::credit_user_in_tx(&mut tx, executor, 500, "admin_credit", None, true)
            .await
            .unwrap();
        tx.commit().await.unwrap();

        let wd_id = withdrawals::request(&state, executor, 300).await.unwrap();
        assert_eq!(
            balance::get_balance(&state, executor)
                .await
                .unwrap()
                .balance_executor,
            200
        );

        let info = withdrawals::mark_paid(&state, wd_id as i32, admin, None)
            .await
            .unwrap();
        assert_eq!(info.amount_cents, 300);

        // Отклонённая заявка возвращает холд.
        let wd2 = withdrawals::request(&state, executor, 100).await.unwrap();
        withdrawals::reject(&state, wd2 as i32, admin, "нет реквизитов")
            .await
            .unwrap();
        assert_eq!(
            balance::get_balance(&state, executor)
                .await
                .unwrap()
                .balance_executor,
            200
        );

        // Отзыв своей заявки исполнителем возвращает холд тем же движком.
        let wd3 = withdrawals::request(&state, executor, 100).await.unwrap();
        assert_eq!(
            withdrawals::cancel_pending(&state, wd3 as i32, executor)
                .await
                .unwrap(),
            100
        );
        assert_eq!(
            balance::get_balance(&state, executor)
                .await
                .unwrap()
                .balance_executor,
            200,
            "отозванная заявка вернула деньги на баланс"
        );

        // Повторный отзыв той же заявки ничего не добавляет.
        assert!(withdrawals::cancel_pending(&state, wd3 as i32, executor)
            .await
            .is_err());

        let (ok, issues) = reconcile::check(&state).await.unwrap();
        assert!(ok, "сверка чистая: {issues:?}");
    }

    #[tokio::test]
    async fn выданный_аккаунт_номер_гарантия_и_сброс() {
        let state = state("session").await;
        let (product_id, _) = seed_product(&state, "unit", 1000, 1).await;
        let buyer = user(&state, 770, "buyer").await;

        // Файл с распознанной pyrogram-сессией: meta заполняет админ при загрузке.
        let item_id: i32 = sqlx::query_scalar(
            "SELECT pi.id FROM product_items pi JOIN files f ON f.id = pi.file_id WHERE pi.product_id = $1 LIMIT 1",
        )
        .bind(product_id)
        .fetch_one(state.db.inner())
        .await
        .unwrap();
        sqlx::query("UPDATE files SET meta = '{\"kind\":\"sqlite_session\",\"phone\":\"+79990001122\",\"dc_id\":2,\"api_id\":123}' WHERE id = (SELECT file_id FROM product_items WHERE id = $1)")
            .bind(item_id)
            .execute(state.db.inner())
            .await
            .unwrap();
        sqlx::query("UPDATE product_items SET session_kind = 'sqlite_session' WHERE id = $1")
            .bind(item_id)
            .execute(state.db.inner())
            .await
            .unwrap();

        let (order_id, _) = crate::services::orders::create_order(
            &state,
            buyer,
            &CreateOrderRequest {
                product_id,
                quantity: Some(1),
            },
            None,
        )
        .await
        .unwrap();
        mark_order_paid(&state, order_id).await;

        let meta = crate::services::files::session_meta(&state, item_id)
            .await
            .unwrap()
            .expect("мета сессии читается");
        assert_eq!(meta.phone.as_deref(), Some("+79990001122"));
        assert_eq!(meta.dc_id, Some(2));

        assert!(
            crate::services::files::item_owned_by(&state, item_id, buyer)
                .await
                .unwrap()
        );
        let stranger = user(&state, 771, "stranger").await;
        assert!(
            !crate::services::files::item_owned_by(&state, item_id, stranger)
                .await
                .unwrap(),
            "чужую позицию экран аккаунта не покажет"
        );

        assert_eq!(
            crate::services::files::warranty_days_left(&state, order_id).await,
            7
        );
        crate::services::files::register_session_reset(&state, item_id)
            .await
            .unwrap();
        assert_eq!(
            crate::services::files::warranty_days_left(&state, order_id).await,
            0,
            "после сброса гарантии не остаётся"
        );
        assert_eq!(
            scalar_i64(
                &state,
                &format!("SELECT session_resets FROM product_items WHERE id = {item_id}")
            )
            .await,
            1
        );
    }

    #[tokio::test]
    async fn переписка_тикет_и_статистика() {
        let state = state("chat").await;
        let (product_id, _) = seed_product(&state, "semi", 1000, 0).await;
        let buyer = user(&state, 760, "buyer").await;
        let executor = user(&state, 761, "exec").await;

        let (order_id, _) = crate::services::orders::create_order(
            &state,
            buyer,
            &CreateOrderRequest {
                product_id,
                quantity: Some(1),
            },
            None,
        )
        .await
        .unwrap();
        mark_order_paid(&state, order_id).await;
        semi::take_order(&state, order_id, executor, 0)
            .await
            .unwrap();

        assert!(chat::rate_limit_ok(&state, order_id, "user").await);
        chat::save_message(
            &state,
            order_id,
            "user",
            chat::ContentType::Text,
            Some("привет"),
            None,
        )
        .await
        .unwrap();
        let history = chat::order_history(&state, order_id, 10).await.unwrap();
        assert_eq!(history.len(), 1);

        // Контакты в переписке маскируются — это требование политики.
        let masked = chat::mask_contacts("мой ник @someone, телефон +79998887766");
        assert!(!masked.contains("@someone"));
        assert!(!masked.contains("+79998887766"));

        // Сообщение исполнителя двигает таймер активности — watchdog не должен
        // снимать рейтинг за заказ, по которому он только что ответил.
        let activity: i64 = sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM orders WHERE id = $1 AND last_executor_activity_at IS NOT NULL",
        )
        .bind(order_id)
        .fetch_one(state.db.inner())
        .await
        .unwrap();
        assert_eq!(activity, 1);

        let ticket_id = support::open_ticket(&state, buyer, Some(order_id))
            .await
            .unwrap();
        support::save_message(&state, ticket_id, "user", "text", Some("помогите"), None)
            .await
            .unwrap();
        let messages = support::ticket_messages(&state, ticket_id, 20)
            .await
            .unwrap();
        assert_eq!(messages.len(), 1);

        let public = stats::public_stats(&state).await.unwrap();
        assert!(
            public.get("orders").is_some(),
            "публичная статистика собрана: {public}"
        );
        assert!(
            public.get("revenue_cents").is_some(),
            "выручка в статистике: {public}"
        );
    }

    /// Регрессия на реальный сбой: правка текстов из админки оставляла в базе
    /// `\"` внутри HTML-тегов, Telegram отвечал «can't parse entities», и анкета
    /// исполнителя не приходила вовсе. Старт обязан это починить.
    #[tokio::test]
    async fn старт_чинит_двойное_экранирование_в_текстах() {
        let state = state("settings_repair").await;

        let broken = serde_json::Value::String(
            r#"Привет! <tg-emoji emoji-id=\"5258056717912000584\">🛒</tg-emoji>"#.to_string(),
        )
        .to_string();
        sqlx::query("UPDATE settings SET value = $1 WHERE key = 'buyer_welcome_text'")
            .bind(&broken)
            .execute(state.db.inner())
            .await
            .unwrap();

        settings::ensure_defaults(&state).await.unwrap();

        let text = settings::text(&state, "buyer_welcome_text").await;
        assert!(
            !text.contains("\\\""),
            "двойное экранирование осталось: {text}"
        );
        assert!(
            text.contains(r#"emoji-id="5258056717912000584""#),
            "тег не починился: {text}"
        );
    }

    /// Занять очки у потолка рейтинга той же вставкой, которой их покупает бот.
    async fn claim(
        state: &AppState,
        external_id: &str,
        user_id: i32,
        points: i64,
        max: i64,
    ) -> u64 {
        let mut tx = state.db.inner().begin().await.unwrap();
        let rows = crate::services::executors::claim_rating_purchase(
            &mut tx,
            external_id,
            user_id,
            points,
            max,
        )
        .await
        .unwrap();
        tx.commit().await.unwrap();
        rows
    }

    /// Живой счёт на покупку очков — тот, что ещё можно оплатить.
    async fn live_invoice(state: &AppState, external_id: &str, user_id: i32, amount: i64) {
        sqlx::query(
            "INSERT INTO invoices (external_id, purpose, user_id, amount, asset, pay_url, status, created_at) VALUES ($1, 'rating_purchase', $2, $3, 'USDT', 'https://example.test/pay', 'created', strftime('%Y-%m-%dT%H:%M:%SZ','now'))",
        )
        .bind(external_id)
        .bind(user_id)
        .bind(amount)
        .execute(state.db.inner())
        .await
        .unwrap();
    }

    /// Потолок рейтинга нельзя обойти двумя покупками подряд: вторая заявка
    /// должна встать в очередь за первой, иначе зачисление срежет очки, а деньги
    /// уже взяты.
    #[tokio::test]
    async fn потолок_рейтинга_занят_неоплаченными_заявками() {
        let state = state("rating_cap").await;
        let seller = user(&state, 740, "executor").await;

        sqlx::query("UPDATE users SET rating_points = 5 WHERE id = $1")
            .bind(seller)
            .execute(state.db.inner())
            .await
            .unwrap();

        // 5 из 10 уже есть: шестёрка не пролезает, пятёрка — ровно пролезает.
        assert_eq!(claim(&state, "9101", seller, 6, 10).await, 0);
        assert_eq!(claim(&state, "9102", seller, 5, 10).await, 1);

        // Пока счёт жив, его очки считаются заказанными.
        live_invoice(&state, "9102", seller, 250).await;
        assert_eq!(claim(&state, "9103", seller, 5, 10).await, 0);

        // Просроченный счёт больше не держит потолок.
        sqlx::query("UPDATE invoices SET status = 'expired' WHERE external_id = '9102'")
            .execute(state.db.inner())
            .await
            .unwrap();
        assert_eq!(claim(&state, "9104", seller, 5, 10).await, 1);
    }

    /// Оплата с баланса закрывает заказ, а счёт CryptoBot ещё жив. Платёж по
    /// ссылке после этого — второй за одну вещь: его возвращаем на баланс, а не
    /// оставляем висеть на сервере с одним лишь алертом админу.
    #[tokio::test]
    async fn второй_платёк_по_закрытому_заказу_возвращается_на_баланс() {
        let state = state("dup_pay").await;
        let (product_id, _) = seed_product(&state, "unit", 1000, 2).await;
        let buyer = user(&state, 750, "buyer").await;

        let (order_id, price) = crate::services::orders::create_order(
            &state,
            buyer,
            &CreateOrderRequest {
                product_id,
                quantity: Some(1),
            },
            None,
        )
        .await
        .unwrap();
        let (open_id, _) = crate::services::orders::create_order(
            &state,
            buyer,
            &CreateOrderRequest {
                product_id,
                quantity: Some(1),
            },
            None,
        )
        .await
        .unwrap();

        let invoice_id: i32 = sqlx::query_scalar(
            "INSERT INTO invoices (external_id, purpose, order_id, user_id, amount, asset, pay_url, status, created_at) VALUES ('9201', 'order', $1, $2, $3, 'USDT', 'https://example.test/pay', 'created', strftime('%Y-%m-%dT%H:%M:%SZ','now')) RETURNING id",
        )
        .bind(order_id)
        .bind(buyer)
        .bind(price)
        .fetch_one(state.db.inner())
        .await
        .unwrap();

        assert_eq!(mark_order_paid(&state, order_id).await, "completed");

        assert_eq!(
            crate::services::orders::refund_duplicate_payment(&state, order_id, invoice_id)
                .await
                .unwrap(),
            1000
        );
        assert_eq!(
            balance::get_balance(&state, buyer)
                .await
                .unwrap()
                .balance_buyer,
            1000
        );

        // Тот же счёт второй раз удвоил бы возврат.
        assert!(
            crate::services::orders::refund_duplicate_payment(&state, order_id, invoice_id)
                .await
                .is_err()
        );
        assert_eq!(
            balance::get_balance(&state, buyer)
                .await
                .unwrap()
                .balance_buyer,
            1000
        );

        // Заказ, который ещё ждёт оплаты, — это не дубль.
        assert!(
            crate::services::orders::refund_duplicate_payment(&state, open_id, invoice_id)
                .await
                .is_err()
        );

        let (ok, issues) = reconcile::check(&state).await.unwrap();
        assert!(ok, "сверка чистая: {issues:?}");
    }

    /// Потолок срезал купленные очки — за них заплатили, значит несчитанное
    /// возвращается деньгами, а не остаётся у сервиса с одним лишь алертом.
    #[tokio::test]
    async fn очки_под_потолок_возвращаются_деньгами() {
        let state = state("rating_refund").await;
        let seller = user(&state, 760, "seller").await;

        sqlx::query("UPDATE settings SET value = '10' WHERE key = 'rating_max'")
            .execute(state.db.inner())
            .await
            .unwrap();
        sqlx::query("UPDATE users SET rating_points = 9 WHERE id = $1")
            .bind(seller)
            .execute(state.db.inner())
            .await
            .unwrap();

        live_invoice(&state, "9301", seller, 500).await;
        sqlx::query(
            "INSERT INTO rating_purchases (external_id, user_id, points, status, created_at) VALUES ('9301', $1, 10, 'created', strftime('%Y-%m-%dT%H:%M:%SZ','now'))",
        )
        .bind(seller)
        .execute(state.db.inner())
        .await
        .unwrap();

        let settled = crate::services::executors::settle_rating_purchase(&state, "9301")
            .await
            .unwrap();
        assert_eq!(settled.granted, 1, "в потолок влезло одно очко");
        assert_eq!(
            settled.refunded, 450,
            "за девять несчитанных очков возвращаем 450 ц."
        );
        assert_eq!(
            balance::get_balance(&state, seller)
                .await
                .unwrap()
                .balance_buyer,
            450
        );

        // Повторная обработка того же счёта не удваивает ни очки, ни возврат.
        let again = crate::services::executors::settle_rating_purchase(&state, "9301")
            .await
            .unwrap();
        assert_eq!(again.granted, 0);
        assert_eq!(again.refunded, 0);
        assert_eq!(
            balance::get_balance(&state, seller)
                .await
                .unwrap()
                .balance_buyer,
            450
        );

        let (ok, issues) = reconcile::check(&state).await.unwrap();
        assert!(ok, "сверка чистая: {issues:?}");
    }

    /// Потолок опустили ниже уже заработанного: покупка очков не обязана ни
    /// срезать рейтинг, ни вернуть больше, чем взяли.
    #[tokio::test]
    async fn очки_под_опущенным_потолком_не_трогают_рейтинг() {
        let state = state("rating_over_cap").await;
        let seller = user(&state, 770, "seller").await;

        sqlx::query("UPDATE settings SET value = '3' WHERE key = 'rating_max'")
            .execute(state.db.inner())
            .await
            .unwrap();
        sqlx::query("UPDATE users SET rating_points = 9 WHERE id = $1")
            .bind(seller)
            .execute(state.db.inner())
            .await
            .unwrap();

        live_invoice(&state, "9401", seller, 500).await;
        sqlx::query(
            "INSERT INTO rating_purchases (external_id, user_id, points, status, created_at) VALUES ('9401', $1, 10, 'created', strftime('%Y-%m-%dT%H:%M:%SZ','now'))",
        )
        .bind(seller)
        .execute(state.db.inner())
        .await
        .unwrap();

        let settled = crate::services::executors::settle_rating_purchase(&state, "9401")
            .await
            .unwrap();
        assert_eq!(
            settled.granted, 0,
            "под опущенный потолок не влезает ни одно очко"
        );
        assert_eq!(
            settled.refunded, 500,
            "взятое возвращается целиком и не больше"
        );
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT rating_points FROM users WHERE id = $1")
                .bind(seller)
                .fetch_one(state.db.inner())
                .await
                .unwrap(),
            9,
            "покупка очков не уменьшила заработанный рейтинг"
        );
        assert_eq!(
            balance::get_balance(&state, seller)
                .await
                .unwrap()
                .balance_buyer,
            500
        );

        let (ok, issues) = reconcile::check(&state).await.unwrap();
        assert!(ok, "сверка чистая: {issues:?}");
    }
}
