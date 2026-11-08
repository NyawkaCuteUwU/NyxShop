use chrono::Utc;
use teloxide::prelude::*;
use tracing::info;

use crate::models::CreateOrderRequest;
use crate::money::{fee_cents, format_cents};
use crate::services::{catalog, AppState};

/// Потолок единиц в одном заказе.
///
/// Ограничение покупательское, а не складское: оно бережёт и выдачу, и очередь
/// исполнителей от одного заказа на весь сток. Про него же пишет и экран ввода
/// количества — цифры в тексте и в коде обязаны совпадать.
pub const MAX_QUANTITY: i32 = 100;

/// Сколько заказов умещается на одной странице списка.
pub const LIST_PAGE: i64 = 10;

/// Страница заказов покупателя, начиная с `offset` (0 — самые свежие).
pub async fn list_orders(
    state: &AppState,
    buyer_id: i32,
    offset: i64,
) -> Result<Vec<crate::models::Order>, sqlx::Error> {
    sqlx::query_as::<_, crate::models::Order>(
        r#"
        SELECT o.id, o.buyer_id, o.product_id, o.kind, o.status, o.quantity, o.price,
               o.base_price, o.discount_amount, o.fee_percent, o.fee_amount,
               o.executor_amount, o.executor_id, o.cancel_initiator, o.created_at, o.updated_at,
               o.paid_at, o.code_delivered_at, p.title AS product_title,
               p.kind AS product_kind, o.delivery_kind
        FROM orders o
        JOIN products p ON p.id = o.product_id
        WHERE o.buyer_id = $1
        ORDER BY o.id DESC
        LIMIT $2 OFFSET $3
        "#,
    )
    .bind(buyer_id)
    .bind(LIST_PAGE)
    .bind(offset.max(0))
    .fetch_all(state.db.inner())
    .await
}

/// Заказ по ID (только своего покупателя).
pub async fn get_order(
    state: &AppState,
    order_id: i32,
    buyer_id: i32,
) -> Result<Option<crate::models::Order>, sqlx::Error> {
    sqlx::query_as::<_, crate::models::Order>(
        r#"
        SELECT o.id, o.buyer_id, o.product_id, o.kind, o.status, o.quantity, o.price,
               o.base_price, o.discount_amount, o.fee_percent, o.fee_amount,
               o.executor_amount, o.executor_id, o.cancel_initiator, o.created_at, o.updated_at,
               o.paid_at, o.code_delivered_at, p.title AS product_title,
               p.kind AS product_kind, o.delivery_kind
        FROM orders o
        JOIN products p ON p.id = o.product_id
        WHERE o.id = $1 AND o.buyer_id = $2
        "#,
    )
    .bind(order_id)
    .bind(buyer_id)
    .fetch_optional(state.db.inner())
    .await
}

/// Исполнитель ли этого заказа данный пользователь.
pub async fn is_executor_of(state: &AppState, order_id: i32, user_id: i32) -> bool {
    let found: Option<i32> =
        sqlx::query_scalar("SELECT 1 FROM orders WHERE id = $1 AND executor_id = $2 LIMIT 1")
            .bind(order_id)
            .bind(user_id)
            .fetch_optional(state.db.inner())
            .await
            .ok()
            .flatten();

    found.is_some()
}

/// Создание заказа: резерв единиц + awaiting_payment. Только файловые товары (kind='unit').
///
/// Резерв без `FOR UPDATE SKIP LOCKED`: в такой блокировки нет, зато один
/// `UPDATE ... WHERE status='available' ... RETURNING` выполняется атомарно
/// (писатель в SQLite всегда один), а недобор единиц виден по rows_affected.
/// Тогда же он и откатывается, если параллельный заказ успел забрать позицию.
pub async fn create_order(
    state: &AppState,
    buyer_id: i32,
    req: &CreateOrderRequest,
    promo_code: Option<&str>,
) -> Result<(i32, i64), String> {
    let quantity = req.quantity.unwrap_or(1).clamp(1, MAX_QUANTITY);

    let product: crate::models::Product = sqlx::query_as(
        "SELECT p.*, 0 AS stock_count FROM products p WHERE p.id = $1 AND p.is_active = 1",
    )
    .bind(req.product_id)
    .fetch_optional(state.db.inner())
    .await
    .map_err(|e| e.to_string())?
    .ok_or("товар не найден или скрыт")?;

    // Тип товара определяет путь выдачи (ТЗ 7.3, 7.5): складские (`acc`,
    // `other`) резервируют единицы и отдаются автоматом, `semi` уходит в очередь
    // исполнителей. `phone` — не здесь: смена номера оформляется отдельным
    // сценарием с выбором страны и оператора, и обычный заказ не купит номер.
    let delivery = product
        .delivery()
        .ok_or_else(|| format!("товар с типом «{}» здесь не оформляется", product.kind))?;

    let kind = match delivery {
        crate::models::Delivery::Acc | crate::models::Delivery::Other => "auto",
        crate::models::Delivery::Semi => "semi",
        crate::models::Delivery::Phone => {
            return Err("смена номера оформляется через выбор страны и оператора".into())
        }
    };

    if delivery.is_stock() {
        let available: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM product_items WHERE product_id = $1 AND status = 'available'",
        )
        .bind(req.product_id)
        .fetch_one(state.db.inner())
        .await
        .map_err(|e| e.to_string())?;

        if available < quantity as i64 {
            return Err(format!("в наличии только {available} шт."));
        }
    }

    let (base_price, mut discount_amount, mut price) =
        catalog::apply_bulk_tier(&product, quantity)?;

    // Промокод применяем до расчёта комиссии: скидка уменьшает сумму, значит и
    // комиссия сервиса считается от уже уменьшенной цены.
    let mut promo_id: Option<i32> = None;
    if let Some(code) = promo_code.map(str::trim).filter(|code| !code.is_empty()) {
        let promo =
            crate::services::promo::find_active(state, code, req.product_id, product.category_id)
                .await
                .map_err(|e| e.to_string())?;

        if let Some(promo) = promo {
            // Ограничиваем цену заказа, а не базовую: опт-ступень уже срезала
            // price, и скидка от base_price могла бы увести сумму в минус.
            let discount = crate::services::promo::discount_for(state, &promo, price)
                .await
                .min(price.max(0));
            if discount > 0 {
                price -= discount;
                discount_amount += discount;
                promo_id = Some(promo.id);
            }
        }
    }

    if price <= 0 {
        return Err("скидка перекрывает цену заказа".into());
    }

    let fee_bp = state
        .get_effective_fee_bp(req.product_id)
        .await
        .map_err(|e| e.to_string())?;
    let fee_amount = fee_cents(price, fee_bp);
    let executor_amount = price - fee_amount;

    let mut tx = state.db.inner().begin().await.map_err(|e| e.to_string())?;

    let now = catalog::now_iso();
    let order_id: i32 = sqlx::query_scalar(
        r#"
        INSERT INTO orders (buyer_id, product_id, kind, status, quantity, price, base_price,
                            discount_amount, promo_code_id, fee_percent, fee_amount, executor_amount,
                            delivery_kind, created_at, updated_at)
        VALUES ($1, $2, $3, 'awaiting_payment', $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $13)
        RETURNING id
        "#,
    )
    .bind(buyer_id)
    .bind(req.product_id)
    .bind(kind)
    .bind(quantity)
    .bind(price)
    .bind(base_price)
    .bind(discount_amount)
    .bind(promo_id)
    .bind(fee_bp)
    .bind(fee_amount)
    .bind(executor_amount)
    // Тип выдачи фиксируется здесь: дальше админ может переключить тип товара,
    // а обещания по этому заказу останутся прежними.
    .bind(delivery.as_str())
    .bind(&now)
    .fetch_one(&mut *tx)
    .await
    .map_err(|e| e.to_string())?;

    // Резерв склада — только у складских типов: у полуавтоматики товара на
    // складе нет, его выполняет исполнитель.
    if delivery.is_stock() {
        let reserved: Vec<i32> = sqlx::query_scalar(
            r#"
            UPDATE product_items
            SET status = 'reserved', order_id = $1
            WHERE id IN (
                SELECT id FROM product_items
                WHERE product_id = $2 AND status = 'available'
                ORDER BY id
                LIMIT $3
            ) AND status = 'available'
            RETURNING id
            "#,
        )
        .bind(order_id)
        .bind(req.product_id)
        .bind(quantity)
        .fetch_all(&mut *tx)
        .await
        .map_err(|e| e.to_string())?;

        if reserved.len() != quantity as usize {
            // Кто-то успел забрать позицию раньше нас — откатываем и заказ, и резерв.
            tx.rollback().await.ok();
            return Err("товар закончился, попробуй ещё раз".into());
        }
    }

    // Промокод занимаем внутри этой же транзакции: если лимит выбили пока мы
    // считали цену, откатываем весь заказ, а не отдаём скидку дважды.
    if let Some(promo_id) = promo_id {
        if !crate::services::promo::claim(&mut tx, promo_id)
            .await
            .map_err(|e| e.to_string())?
        {
            tx.rollback().await.ok();
            return Err("промокод только что закончился".into());
        }
    }

    tx.commit().await.map_err(|e| e.to_string())?;

    info!(
        "заказ #{order_id} создан: user={buyer_id} qty={quantity} price={} USDT",
        format_cents(price)
    );
    Ok((order_id, price))
}

/// Отмена неоплаченного заказа: снятие резерва + status=cancelled.
pub async fn cancel_order(state: &AppState, order_id: i32, buyer_id: i32) -> Result<(), String> {
    let mut tx = state.db.inner().begin().await.map_err(|e| e.to_string())?;

    // Первым идёт UPDATE, а не SELECT: транзакция в SQLite отложенная, и если
    // она начата с чтения, то апгрейд до записи может отлететь с
    // SQLITE_BUSY_SNAPSHOT — busy_timeout этот код не спасает.
    let cancelled = sqlx::query(
        r#"
        UPDATE orders
        SET status = 'cancelled', cancelled_at = $1, updated_at = $1, cancel_initiator = 'buyer'
        WHERE id = $2 AND buyer_id = $3 AND status = 'awaiting_payment'
        "#,
    )
    .bind(catalog::now_iso())
    .bind(order_id)
    .bind(buyer_id)
    .execute(&mut *tx)
    .await
    .map_err(|e| e.to_string())?
    .rows_affected();

    if cancelled == 0 {
        tx.rollback().await.ok();
        return Err("этот заказ уже нельзя отменить".into());
    }

    // Резерв единиц возвращаем в наличие.
    sqlx::query(
        "UPDATE product_items SET status = 'available', order_id = NULL WHERE order_id = $1",
    )
    .bind(order_id)
    .execute(&mut *tx)
    .await
    .map_err(|e| e.to_string())?;

    // Счёт на оплату гасим: оставленный открытым счёт можно оплатить уже после
    // отмены, и деньги уйдут в никуда.
    sqlx::query(
        "UPDATE invoices SET status = 'expired' WHERE order_id = $1 AND status = 'created'",
    )
    .bind(order_id)
    .execute(&mut *tx)
    .await
    .map_err(|e| e.to_string())?;

    // Скидка не состоялась — освобождаем использование промокода.
    crate::services::promo::release(&mut tx, order_id)
        .await
        .map_err(|e| e.to_string())?;

    tx.commit().await.map_err(|e| e.to_string())?;
    Ok(())
}

/// Просроченная неоплаченная заявка: снимаем резерв единиц и закрываем заказ.
/// От `cancel_order` отличается тем, что инициатор — время, а не покупатель,
/// и проверяет он только статус ожидания оплаты.
pub async fn expire_unpaid_order(state: &AppState, order_id: i32) -> Result<(), String> {
    let mut tx = state.db.inner().begin().await.map_err(|e| e.to_string())?;

    let updated = sqlx::query(
        r#"
        UPDATE orders
        SET status = 'cancelled', cancelled_at = $1, updated_at = $1, cancel_initiator = 'timeout'
        WHERE id = $2 AND status = 'awaiting_payment'
        "#,
    )
    .bind(catalog::now_iso())
    .bind(order_id)
    .execute(&mut *tx)
    .await
    .map_err(|e| e.to_string())?
    .rows_affected();

    if updated == 0 {
        tx.commit().await.map_err(|e| e.to_string())?;
        return Ok(());
    }

    let released_items: i64 = sqlx::query(
        "UPDATE product_items SET status = 'available', order_id = NULL WHERE order_id = $1",
    )
    .bind(order_id)
    .execute(&mut *tx)
    .await
    .map_err(|e| e.to_string())?
    .rows_affected() as i64;

    crate::services::promo::release(&mut tx, order_id)
        .await
        .map_err(|e| e.to_string())?;

    tx.commit().await.map_err(|e| e.to_string())?;
    info!("заказ #{order_id} просрочен, резерв снят ({released_items} шт.)");

    // Покупатель ждал счёт — молча исчезнувший заказ читается как потеря
    // денег. Пишем, что случилось и что делать.
    let buyer_tg: Option<i64> = sqlx::query_scalar(
        "SELECT u.tg_id FROM orders o JOIN users u ON u.id = o.buyer_id WHERE o.id = $1",
    )
    .bind(order_id)
    .fetch_optional(state.db.inner())
    .await
    .ok()
    .flatten();

    if let Some(tg_id) = buyer_tg {
        state
            .bot
            .send_message(
                teloxide::types::ChatId(tg_id),
                format!(
                    "{} Заказ #{order_id} не оплатили вовремя — заказ закрыт, товар вернулся в продажу. Ничего не списано: оформи заново, когда будешь готов.",
                    crate::emojis::ce(&crate::emojis::HOURGLASS)
                ),
            )
            .parse_mode(teloxide::types::ParseMode::Html)
            .await
            .ok();
    }

    Ok(())
}

/// Оплата подтверждена → заказ завершается, единицы уходят в sold.
///
/// Версия поверх уже открытой транзакции: списание с баланса и закрытие заказа
/// должны жить в одной транзакции. Срок гарантии передаётся снаружи — внутри
/// транзакции нельзя ходить в пул за настройкой, он забьётся соединениями.
///
/// `Ok(true)` — заказ закрыт сейчас, `Ok(false)` — закрывать нечего: он уже
/// оплачен или отменён.
/// Оплата подтверждена. Возвращает статус, в который заказ перешёл, или None,
/// если заказа уже нет в очереди оплаты (отменили, пока платили).
pub async fn complete_paid_order_tx(
    tx: &mut sqlx::SqliteConnection,
    order_id: i32,
    warranty_days: i64,
) -> Result<Option<String>, String> {
    // Тип заказа читаем до перевода: у автоматической выдаче товар уходит со
    // склада и заказ завершается, у полуавтоматической он только публикуется
    // для исполнителей (ТЗ 7.5.3).
    let kind: Option<String> = sqlx::query_scalar("SELECT kind FROM orders WHERE id = $1")
        .bind(order_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|e| e.to_string())?;

    let now = catalog::now_iso();

    if kind.as_deref() == Some("semi") {
        let updated = sqlx::query(
            r#"
            UPDATE orders SET status = 'published', paid_at = $1, updated_at = $1
            WHERE id = $2 AND status = 'awaiting_payment'
            "#,
        )
        .bind(&now)
        .bind(order_id)
        .execute(&mut *tx)
        .await
        .map_err(|e| e.to_string())?
        .rows_affected();

        return if updated == 0 {
            Ok(None)
        } else {
            info!("заказ #{order_id} оплачен и опубликован для исполнителей");
            Ok(Some("published".to_string()))
        };
    }

    let updated = sqlx::query(
        r#"
        UPDATE orders
        SET status = 'completed', paid_at = $1, completed_at = $1, updated_at = $1
        WHERE id = $2 AND status = 'awaiting_payment'
        "#,
    )
    .bind(&now)
    .bind(order_id)
    .execute(&mut *tx)
    .await
    .map_err(|e| e.to_string())?
    .rows_affected();

    if updated == 0 {
        return Ok(None);
    }

    let sold_at = Utc::now();
    let warranty_until = (sold_at + chrono::Duration::days(warranty_days))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();

    sqlx::query(
        r#"
        UPDATE product_items
        SET status = 'sold', sold_at = $1, warranty_expires_at = $2
        WHERE order_id = $3
        "#,
    )
    .bind(sold_at.format("%Y-%m-%dT%H:%M:%SZ").to_string())
    .bind(&warranty_until)
    .bind(order_id)
    .execute(&mut *tx)
    .await
    .map_err(|e| e.to_string())?;

    info!("заказ #{order_id} оплачен и завершён, гарантия до {warranty_until}");
    Ok(Some("completed".to_string()))
}

/// Оплата подтверждена (счёт CryptoBot): своя транзакция.
pub async fn complete_paid_order(
    state: &AppState,
    order_id: i32,
) -> Result<Option<String>, String> {
    // Настройки читаем до открытия транзакции: внутри неё ходить в пул нельзя.
    let warranty_days = crate::services::settings::warranty_days(state).await;

    let mut tx = state.db.inner().begin().await.map_err(|e| e.to_string())?;
    let status = complete_paid_order_tx(&mut tx, order_id, warranty_days).await?;

    if status.is_some() {
        tx.commit().await.map_err(|e| e.to_string())?;
    } else {
        tx.rollback().await.ok();
    }
    Ok(status)
}

/// Вернуть оплату за заказ, который покупатель отменил, а счёт всё равно оплатили.
/// Без этого деньги уходили в никуда: заказ закрыт, баланс не пополнен.
pub async fn refund_cancelled_order(state: &AppState, order_id: i32) -> Result<i64, String> {
    let mut tx = state.db.inner().begin().await.map_err(|e| e.to_string())?;

    let order: Option<(i32, i64, String)> =
        sqlx::query_as("SELECT buyer_id, price, status FROM orders WHERE id = $1")
            .bind(order_id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(|e| e.to_string())?;

    let Some((buyer_id, price, status)) = order else {
        tx.rollback().await.ok();
        return Err("заказ не найден".into());
    };

    if status != "cancelled" {
        tx.rollback().await.ok();
        return Err("заказ не отменён — возвращать нечего".into());
    }

    // Возврат делаем один раз: транзакция-журнал защищает от повторной обработки.
    let already: Option<i32> = sqlx::query_scalar(
        "SELECT id FROM transactions WHERE order_id = $1 AND type = 'refund' LIMIT 1",
    )
    .bind(order_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(|e| e.to_string())?;

    if already.is_some() {
        tx.rollback().await.ok();
        return Err("возврат уже был".into());
    }

    let balance_after: i64 = sqlx::query_scalar(
        "UPDATE users SET balance_buyer = balance_buyer + $1, updated_at = strftime('%Y-%m-%dT%H:%M:%SZ','now') WHERE id = $2 RETURNING balance_buyer",
    )
    .bind(price)
    .bind(buyer_id)
    .fetch_one(&mut *tx)
    .await
    .map_err(|e| e.to_string())?;

    sqlx::query(
        r#"
        INSERT INTO transactions (user_id, order_id, type, amount, balance_after, created_at)
        VALUES ($1, $2, 'refund', $3, $4, strftime('%Y-%m-%dT%H:%M:%SZ','now'))
        "#,
    )
    .bind(buyer_id)
    .bind(order_id)
    .bind(price)
    .bind(balance_after)
    .execute(&mut *tx)
    .await
    .map_err(|e| e.to_string())?;

    tx.commit().await.map_err(|e| e.to_string())?;
    info!(
        "возврат по отменённому заказу #{order_id}: {} центов на баланс",
        price
    );
    Ok(price)
}

/// Вернуть покупателю второй платёж по уже закрытому заказу.
///
/// Так бывает, когда покупатель оплатил заказ с баланса, а ссылку счёта
/// дооткрыл и заплатил по ней (или наоборот: опрос ещё не принёс `paid`, а
/// кнопка «С баланса» уже списала деньги). Первый платёж заказ и закрыл, второй
/// — это чужие деньги на балансе сервиса, и держать их мы не вправе.
pub async fn refund_duplicate_payment(
    state: &AppState,
    order_id: i32,
    invoice_db_id: i32,
) -> Result<i64, String> {
    let mut tx = state.db.inner().begin().await.map_err(|e| e.to_string())?;

    // Транзакция начинается с записи: отложенный BEGIN, перешедший в write уже
    // после чтения, на конкуренции даёт SQLITE_BUSY_SNAPSHOT.
    sqlx::query("UPDATE orders SET status = status WHERE id = $1")
        .bind(order_id)
        .execute(&mut *tx)
        .await
        .map_err(|e| e.to_string())?;

    let order: Option<(i32, String)> =
        sqlx::query_as("SELECT buyer_id, status FROM orders WHERE id = $1")
            .bind(order_id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(|e| e.to_string())?;

    let Some((buyer_id, status)) = order else {
        tx.rollback().await.ok();
        return Err("заказ не найден".into());
    };

    // «awaiting_payment» — значит заказ ещё не оплачен и это вообще не дубль;
    // «cancelled» — работа refund_cancelled_order, у неё своя формулировка.
    if matches!(status.as_str(), "awaiting_payment" | "cancelled") {
        tx.rollback().await.ok();
        return Err(format!("заказ в статусе «{status}» — дубликата оплаты нет"));
    }

    // Дубль привязан к счёту: вебхук и опрос не вернут одну и ту же оплату
    // дважды, даже если придут одновременно.
    let already: Option<i32> =
        sqlx::query_scalar("SELECT id FROM transactions WHERE invoice_id = $1 AND type = 'refund'")
            .bind(invoice_db_id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(|e| e.to_string())?;

    if already.is_some() {
        tx.rollback().await.ok();
        return Err("этот счёт уже возвращали".into());
    }

    let amount: i64 = sqlx::query_scalar("SELECT amount FROM invoices WHERE id = $1")
        .bind(invoice_db_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|e| e.to_string())?
        .ok_or("счёт не найден")?;

    if amount <= 0 {
        tx.rollback().await.ok();
        return Err("у счёта нет суммы".into());
    }

    let credited = crate::services::balance::credit_tx(
        &mut tx,
        buyer_id,
        amount,
        "balance_buyer",
        "refund",
        Some(order_id),
        Some(invoice_db_id),
    )
    .await;

    match credited {
        Ok(_) => {
            tx.commit().await.map_err(|e| e.to_string())?;
            info!(
                "заказ #{order_id}: дубль оплаты счёта {invoice_db_id} возвращён на баланс покупателю {buyer_id}"
            );
            Ok(amount)
        }
        Err(e) => {
            tx.rollback().await.ok();
            Err(e)
        }
    }
}
