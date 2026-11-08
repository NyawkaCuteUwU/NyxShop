//! Полуавтоматические заказы: публикация, атомарный захват, переходы статусов (ТЗ 7.5).
//!
//! Порт Python-версии (app/services/semi.py). Ключевое отличие: захват заказа
//! делается одним UPDATE с проверкой `status='published' AND executor_id IS NULL`,
//! поэтому два исполнителя не могут взять одну заявку.

use teloxide::prelude::*;

use crate::services::{balance, rating, settings, state_machine, AppState};

/// Текст заявки для темы исполнителей (ТЗ 7.5.2).
///
/// До взятия показываем базовую сумму (рейтинг 0): фактическая комиссия
/// исполнителя зависит от его рейтинга и считается при захвате.
pub async fn publish_text(state: &AppState, order_id: i32) -> Result<String, sqlx::Error> {
    let row: Option<(i32, String, String, i64)> = sqlx::query_as(
        r#"
        SELECT o.id, p.title, c.title, o.executor_amount
        FROM orders o
        JOIN products p ON p.id = o.product_id
        JOIN categories c ON c.id = p.category_id
        WHERE o.id = $1
        "#,
    )
    .bind(order_id)
    .fetch_optional(state.db.inner())
    .await?;

    let Some((id, product_title, cat_title, executor_amount)) = row else {
        return Ok("Заказ не найден".into());
    };

    Ok(format!(
        "{} Новая заявка #{id}\n{}\nТовар: {}\nВыплата: не меньше {} USDT — точная сумма зависит от рейтинга",
        crate::emojis::ce(&crate::emojis::MEGAPHONE),
        esc(&cat_title),
        esc(&product_title),
        crate::money::format_cents(executor_amount)
    ))
}

/// Текст заказа публикуется в группе как HTML: `<` в названии товара иначе
/// сломает разметку всего поста.
use crate::html::esc;

/// Что возвращает атомарный захват: цена, базовая комиссия, прежняя сумма
/// исполнителя и coordinates заявки в группе (чат + сообщение).
type TakeRow = (i64, i64, i64, Option<i64>, Option<i32>);

/// Строка отмены: покупатель, исполнитель, сумма, статус и кто предложил отменить.
type CancelRow = (i32, Option<i32>, i64, String, Option<String>);

/// Исполнитель берёт заказ. Возвращает сумму исполнителя после пересчёта комиссии.
pub async fn take_order(
    state: &AppState,
    order_id: i32,
    executor_id: i32,
    executor_rating: i64,
) -> Result<i64, String> {
    // Комиссия читается ДО транзакции: запрос к пулу поверх открытой write-
    // транзакции в SQLite блокирует всю базу, а `max_connections` всего четыре.
    let step_points = settings::count(state, "rating_fee_step_points").await;
    let step_bp = settings::percent_bp(state, "rating_fee_step_percent").await;

    let buyer_id: Option<i32> = sqlx::query_scalar("SELECT buyer_id FROM orders WHERE id = $1")
        .bind(order_id)
        .fetch_optional(state.db.inner())
        .await
        .map_err(|e| e.to_string())?;

    // Свой заказ исполнитель брать не должен: это способ вернуть себе деньги
    // за «выполненную» работу и нарастить рейтинг на пустом месте.
    if buyer_id == Some(executor_id) {
        return Err("Этот заказ оформил ты — взять его нельзя.".into());
    }

    let mut tx = state.db.inner().begin().await.map_err(|e| e.to_string())?;

    let row: Option<TakeRow> = sqlx::query_as(
        r#"
        UPDATE orders
        SET executor_id = $1, status = 'taken', taken_at = strftime('%Y-%m-%dT%H:%M:%SZ','now'),
            last_executor_activity_at = strftime('%Y-%m-%dT%H:%M:%SZ','now')
        WHERE id = $2 AND status = 'published' AND executor_id IS NULL AND buyer_id <> $1
        RETURNING price, fee_percent, executor_amount, forum_chat_id, forum_message_id
        "#,
    )
    .bind(executor_id)
    .bind(order_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(|e| e.to_string())?;

    let Some((price, base_fee_bp, _executor_amount, forum_chat, forum_message)) = row else {
        tx.rollback().await.ok();
        return Err("Заявку уже взяли или её закрыли".into());
    };

    // Комиссия пересчитывается по рейтингу взявшего; в fee_percent остаётся
    // базовый снимок (ТЗ 7.11.2), эффективный — в meta.
    let effective_bp = rating::fee_bp_from(base_fee_bp, executor_rating, step_points, step_bp);
    let fee_amount = crate::money::fee_cents(price, effective_bp);
    let executor_amount = price - fee_amount;

    // meta правится точечно: простым присваиванием сюда затёрлись бы
    // prev_status (нужен для возврата после отмены) и published_alerted.
    sqlx::query(
        r#"
        UPDATE orders
        SET fee_amount = $1, executor_amount = $2,
            meta = json_set(COALESCE(NULLIF(meta, ''), '{}'), '$.effective_fee_bp', $3)
        WHERE id = $4
        "#,
    )
    .bind(fee_amount)
    .bind(executor_amount)
    .bind(effective_bp)
    .bind(order_id)
    .execute(&mut *tx)
    .await
    .map_err(|e| e.to_string())?;

    // Потолок одновременных заказов проверяем внутри транзакции: заявка уже
    // захвачена этим UPDATE, и второй тап того же исполнителя увидит её здесь,
    // а не в проверке «до вызова» — иначе два нажатия обходят лимит.
    // Набор статусов тот же, что в rating::count_active_orders: запрошенная
    // отмена слот тоже занимает.
    if let Some(limit) = rating::active_orders_limit(executor_rating) {
        let active: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM orders WHERE executor_id = $1 AND status IN ('taken', 'done', 'cancel_requested')",
        )
        .bind(executor_id)
        .fetch_one(&mut *tx)
        .await
        .map_err(|e| e.to_string())?;

        if active > limit {
            tx.rollback().await.ok();
            return Err(format!(
                "Больше {limit} активных заказов при рейтинге {executor_rating} нельзя: закончи текущие или подними рейтинг."
            ));
        }
    }

    tx.commit().await.map_err(|e| e.to_string())?;

    // Заявка больше не нужна в группе: исполнитель её забрал. Сообщение мог быть
    // удалён вручную — это не ошибка, просто нечего удалять.
    if let (Some(chat), Some(message)) = (forum_chat, forum_message) {
        state
            .bot
            .delete_message(
                teloxide::types::ChatId(chat),
                teloxide::types::MessageId(message),
            )
            .await
            .ok();
        sqlx::query("UPDATE orders SET forum_message_id = NULL WHERE id = $1")
            .bind(order_id)
            .execute(state.db.inner())
            .await
            .ok();
    }

    Ok(executor_amount)
}

/// Опубликовать заявку в группе исполнителей (ТЗ 7.5.2).
///
/// Каталог исполнителей читает её и оттуда, и из экрана «Заявки исполнителя»:
/// пост в группе — чтобы не ждать, пока кто-то зайдёт в бота.
pub async fn publish(state: &AppState, order_id: i32) -> Result<(), String> {
    let row: Option<(String, Option<i64>, Option<i32>, i64)> = sqlx::query_as(
        r#"
        SELECT o.status, c.forum_chat_id, c.forum_topic_id, o.executor_amount
        FROM orders o
        JOIN products p ON p.id = o.product_id
        JOIN categories c ON c.id = p.category_id
        WHERE o.id = $1
        "#,
    )
    .bind(order_id)
    .fetch_optional(state.db.inner())
    .await
    .map_err(|e| e.to_string())?;

    let Some((status, category_chat, category_topic, _amount)) = row else {
        return Err("заказ не найден".into());
    };
    if status != "published" {
        return Err(format!("нельзя публиковать заказ со статусом {status}"));
    }

    let chat = category_chat.unwrap_or(state.settings.forum_chat_id);
    if chat == 0 {
        // Группы исполнителей нет — заявка всё равно видна в экране «Заявки».
        return Ok(());
    }
    let topic = category_topic.map(|id| teloxide::types::ThreadId(teloxide::types::MessageId(id)));

    let text = publish_text(state, order_id)
        .await
        .map_err(|e| e.to_string())?;

    let keyboard = crate::keyboards::kb(vec![vec![crate::keyboards::btn_color(
        &crate::emojis::ROCKET,
        teloxide::types::ButtonStyle::Success,
        "Взять заказ",
        &format!("exec:take:{order_id}"),
    )]]);

    let mut request = state
        .bot
        .send_message(teloxide::types::ChatId(chat), text)
        .parse_mode(teloxide::types::ParseMode::Html)
        .reply_markup(keyboard);
    if let Some(thread) = topic {
        request = request.message_thread_id(thread);
    }

    match request.await {
        Ok(message) => {
            sqlx::query("UPDATE orders SET forum_chat_id = $1, forum_topic_id = $2, forum_message_id = $3 WHERE id = $4")
                .bind(chat)
                .bind(category_topic)
                .bind(message.id.0)
                .bind(order_id)
                .execute(state.db.inner())
                .await
                .map_err(|e| e.to_string())?;
            Ok(())
        }
        Err(e) => {
            // Бот не в группе или её закрыли: заявка остаётся в экране исполнителей.
            tracing::warn!("заявку #{order_id} не выложили в группу: {e}");
            Ok(())
        }
    }
}

/// Сообщить покупателю, что его полуавтоматический заказ ушёл исполнителям.
pub async fn notify_published(state: &AppState, order_id: i32) {
    let row: Option<(i64, i64)> = sqlx::query_as(
        r#"
        SELECT u.tg_id, o.price FROM orders o
        JOIN users u ON u.id = o.buyer_id
        WHERE o.id = $1 AND o.status = 'published'
        "#,
    )
    .bind(order_id)
    .fetch_optional(state.db.inner())
    .await
    .unwrap_or(None);

    let Some((tg_id, price)) = row else { return };

    let text = format!(
        "{} Заказ #{order_id} оплачен. Ищем исполнителя — как только кто-то возьмётся, пришлём ему детали и напишем тебе.\n\nСумма: {} USDT",
        crate::emojis::ce(&crate::emojis::HOURGLASS),
        crate::money::format_cents(price)
    );
    let keyboard = crate::keyboards::kb(vec![
        vec![crate::keyboards::btn(
            &crate::emojis::SUPPORT,
            "Переписка",
            &format!("chat:open:{order_id}"),
        )],
        vec![crate::keyboards::btn_color(
            &crate::emojis::CROSS,
            teloxide::types::ButtonStyle::Danger,
            "Отменить",
            &format!("cancel:request:{order_id}"),
        )],
    ]);

    let _ = state
        .bot
        .send_message(teloxide::types::ChatId(tg_id), text)
        .parse_mode(teloxide::types::ParseMode::Html)
        .reply_markup(keyboard)
        .await;
}

/// Исполнитель нажал «Выполнено»: taken → done.
pub async fn executor_done(state: &AppState, order_id: i32) -> Result<(), String> {
    let status: Option<String> = sqlx::query_scalar("SELECT status FROM orders WHERE id = $1")
        .bind(order_id)
        .fetch_optional(state.db.inner())
        .await
        .map_err(|e| e.to_string())?;

    let Some(status) = status else {
        return Err("Заказ не найден".into());
    };
    state_machine::transition(&status, "done")?;

    // Условие на прежний статус обязательно: пока читали, заказ могли увести в
    // арбитраж или отменить. Молча «принять» выполнение в таком случае — значит
    // сказать исполнителю одно, а покупателю показать другое.
    let updated = sqlx::query(
        "UPDATE orders SET status = 'done', updated_at = strftime('%Y-%m-%dT%H:%M:%SZ','now') WHERE id = $1 AND status = 'taken'",
    )
    .bind(order_id)
    .execute(state.db.inner())
    .await
    .map_err(|e| e.to_string())?
    .rows_affected();

    if updated == 0 {
        return Err("заказ уже не в работе — обнови экран".into());
    }
    Ok(())
}

/// Покупатель подтвердил: done → completed, выплата исполнителю и очки рейтинга.
pub async fn buyer_confirm(state: &AppState, order_id: i32) -> Result<(), String> {
    let row: Option<(Option<i32>, i64, String)> =
        sqlx::query_as("SELECT executor_id, executor_amount, status FROM orders WHERE id = $1")
            .bind(order_id)
            .fetch_optional(state.db.inner())
            .await
            .map_err(|e| e.to_string())?;

    let Some((executor_id, executor_amount, status)) = row else {
        return Err("Заказ не найден".into());
    };
    let Some(executor_id) = executor_id else {
        return Err("У заказа нет исполнителя".into());
    };
    state_machine::transition(&status, "completed")?;

    let mut tx = state.db.inner().begin().await.map_err(|e| e.to_string())?;

    let updated = sqlx::query(
        r#"
        UPDATE orders
        SET status = 'completed', completed_at = strftime('%Y-%m-%dT%H:%M:%SZ','now'),
            updated_at = strftime('%Y-%m-%dT%H:%M:%SZ','now')
        WHERE id = $1 AND status = 'done'
        "#,
    )
    .bind(order_id)
    .execute(&mut *tx)
    .await
    .map_err(|e| e.to_string())?
    .rows_affected();

    if updated == 0 {
        tx.rollback().await.ok();
        return Err("Заказ уже не в статусе «готов»".into());
    }

    balance::credit_user_in_tx(
        &mut tx,
        executor_id,
        executor_amount,
        "executor_payout",
        Some(order_id),
        true,
    )
    .await?;

    tx.commit().await.map_err(|e| e.to_string())?;

    rating::grant_for_completed(state, executor_id)
        .await
        .map_err(|e| e.to_string())?;
    Ok(())
}

/// Запрос отмены: taken|done → cancel_requested. Прежний статус сохраняем,
/// чтобы по «отклонил» вернуть заказ в работу.
pub async fn request_cancel(
    state: &AppState,
    order_id: i32,
    initiator: &str,
) -> Result<(), String> {
    let status: Option<String> = sqlx::query_scalar("SELECT status FROM orders WHERE id = $1")
        .bind(order_id)
        .fetch_optional(state.db.inner())
        .await
        .map_err(|e| e.to_string())?;

    let Some(status) = status else {
        return Err("Заказ не найден".into());
    };
    // Отмену уже запросила вторая сторона: перезаписать инициатора нельзя, иначе
    // исполнитель и покупатель договором снимают кулдаун с отменившего и
    // переводят стрелку «кто просил отменить».
    if status == "cancel_requested" {
        return Err("отмену уже запросила вторая сторона — жди её решения".into());
    }
    state_machine::transition(&status, "cancel_requested")?;

    // Guard по прежнему статусу: за время чтения заказа его мог перевести
    // админ или вторая сторона. Без него отмена «наложится» на чужой переход.
    let updated = sqlx::query(
        r#"
        UPDATE orders
        SET status = 'cancel_requested', cancel_initiator = $1,
            meta = json_set(COALESCE(NULLIF(meta, ''), '{}'), '$.prev_status', $2),
            updated_at = strftime('%Y-%m-%dT%H:%M:%SZ','now')
        WHERE id = $3 AND status = $2
        "#,
    )
    .bind(initiator)
    .bind(&status)
    .bind(order_id)
    .execute(state.db.inner())
    .await
    .map_err(|e| e.to_string())?
    .rows_affected();

    if updated == 0 {
        return Err("заказ уже изменился — обнови экран".into());
    }
    Ok(())
}

/// Вторая сторона согласилась: отмена и возврат покупателю.
///
/// Согласие засчитывается только тому участнику, который отмену НЕ заводил. Иначе
/// исполнитель, которому заказ разонравился, «принимает» её сам — и деньги
/// покупателя уходят без его слова. Кулдаун по-прежнему тому, кто отменял (ТЗ 7.9).
pub async fn accept_cancel(state: &AppState, order_id: i32, actor_id: i32) -> Result<(), String> {
    let row: Option<CancelRow> = sqlx::query_as(
        "SELECT buyer_id, executor_id, price, status, cancel_initiator FROM orders WHERE id = $1",
    )
    .bind(order_id)
    .fetch_optional(state.db.inner())
    .await
    .map_err(|e| e.to_string())?;

    let Some((buyer_id, executor_id, price, status, initiator)) = row else {
        return Err("Заказ не найден".into());
    };

    let actor_role = if actor_id == buyer_id {
        "buyer"
    } else if Some(actor_id) == executor_id {
        "executor"
    } else {
        return Err("ты не участник этого заказа".into());
    };
    if initiator.as_deref() == Some(actor_role) {
        return Err("отмену запросил ты — подтвердить её должна вторая сторона".into());
    }

    state_machine::transition(&status, "cancelled")?;

    let mut tx = state.db.inner().begin().await.map_err(|e| e.to_string())?;

    let updated = sqlx::query(
        r#"
        UPDATE orders
        SET status = 'cancelled', cancelled_at = strftime('%Y-%m-%dT%H:%M:%SZ','now'),
            updated_at = strftime('%Y-%m-%dT%H:%M:%SZ','now')
        WHERE id = $1 AND status = 'cancel_requested'
        "#,
    )
    .bind(order_id)
    .execute(&mut *tx)
    .await
    .map_err(|e| e.to_string())?
    .rows_affected();

    if updated == 0 {
        tx.rollback().await.ok();
        return Err("Заказ уже не ждёт отмены".into());
    }

    balance::credit_user_in_tx(&mut tx, buyer_id, price, "refund", Some(order_id), false).await?;

    // Ссылка на оплату после согласованной отмены остаётся живой до своего TTL:
    // гасим счёт, чтобы покупатель не заплатил второй раз за уже возвращенное.
    crate::services::payments::expire_order_invoices_tx(&mut tx, order_id)
        .await
        .map_err(|e| e.to_string())?;

    crate::services::promo::release(&mut tx, order_id)
        .await
        .map_err(|e| e.to_string())?;

    tx.commit().await.map_err(|e| e.to_string())?;

    if initiator.as_deref() == Some("executor") {
        if let Some(executor_id) = executor_id {
            rating::set_cooldown(state, executor_id)
                .await
                .map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

/// Отклонение отмены: заказ возвращается в прежний статус (taken или done).
///
/// Если исполнителя заблокировали, прежний статус возвращать нельзя — заказ
/// завис бы у человека, который не может его вести. Такие заявки снова уходят в
/// очередь и публикуются заново.
pub async fn decline_cancel(state: &AppState, order_id: i32) -> Result<(), String> {
    let row: Option<(String, Option<String>, Option<i32>)> = sqlx::query_as(
        r#"
        SELECT status,
               json_extract(COALESCE(NULLIF(meta, ''), '{}'), '$.prev_status'),
               executor_id
        FROM orders WHERE id = $1
        "#,
    )
    .bind(order_id)
    .fetch_optional(state.db.inner())
    .await
    .map_err(|e| e.to_string())?;

    let Some((status, prev, executor_id)) = row else {
        return Err("Заказ не найден".into());
    };

    let blocked = match executor_id {
        Some(id) => {
            sqlx::query_scalar::<_, i64>("SELECT is_blocked FROM users WHERE id = $1")
                .bind(id)
                .fetch_optional(state.db.inner())
                .await
                .map_err(|e| e.to_string())?
                .unwrap_or(1)
                != 0
        }
        None => false,
    };

    let back = if blocked {
        "published".to_string()
    } else {
        prev.unwrap_or_else(|| "taken".to_string())
    };
    state_machine::transition(&status, &back)?;

    let updated = sqlx::query(
        r#"
        UPDATE orders
        SET status = $1,
            executor_id = CASE WHEN $1 = 'published' THEN NULL ELSE executor_id END,
            updated_at = strftime('%Y-%m-%dT%H:%M:%SZ','now')
        WHERE id = $2 AND status = 'cancel_requested'
        "#,
    )
    .bind(&back)
    .bind(order_id)
    .execute(state.db.inner())
    .await
    .map_err(|e| e.to_string())?
    .rows_affected();

    if updated == 0 {
        return Err("заказ уже изменился — обнови экран".into());
    }

    if blocked {
        // Заявка снова свободна: кладём её в группу, иначе её никто не увидит —
        // прошлое сообщение удалили при взятии.
        publish(state, order_id).await.ok();
    }
    Ok(())
}

/// Открыть арбитраж: taken|done → arbitrage. Прежний статус сохраняется,
/// чтобы админ мог вернуть заказ в работу.
pub async fn open_arbitrage(
    state: &AppState,
    order_id: i32,
    opened_by: &str,
    reason: &str,
) -> Result<i32, String> {
    let row: Option<(String,)> = sqlx::query_as("SELECT status FROM orders WHERE id = $1")
        .bind(order_id)
        .fetch_optional(state.db.inner())
        .await
        .map_err(|e| e.to_string())?;

    let Some((status,)) = row else {
        return Err("Заказ не найден".into());
    };
    state_machine::transition(&status, "arbitrage")?;

    let mut tx = state.db.inner().begin().await.map_err(|e| e.to_string())?;

    let updated = sqlx::query(
        r#"
        UPDATE orders
        SET status = 'arbitrage',
            meta = json_set(COALESCE(NULLIF(meta, ''), '{}'), '$.prev_status', $1),
            updated_at = strftime('%Y-%m-%dT%H:%M:%SZ','now')
        WHERE id = $2 AND status = $1
        "#,
    )
    .bind(&status)
    .bind(order_id)
    .execute(&mut *tx)
    .await
    .map_err(|e| e.to_string())?
    .rows_affected();

    // Статус ушёл из-под нас: запись арбитража на уже переведённый заказ
    // добавила бы «открытый спор», которого админ не находит.
    if updated == 0 {
        tx.rollback().await.ok();
        return Err("заказ уже изменился — обнови экран".into());
    }

    let arbitration_id: i32 = sqlx::query_scalar(
        r#"
        INSERT INTO arbitrations (order_id, opened_by, reason, status, created_at)
        VALUES ($1, $2, $3, 'open', strftime('%Y-%m-%dT%H:%M:%SZ','now'))
        RETURNING id
        "#,
    )
    .bind(order_id)
    .bind(opened_by)
    .bind(reason)
    .fetch_one(&mut *tx)
    .await
    .map_err(|e| e.to_string())?;

    tx.commit().await.map_err(|e| e.to_string())?;
    Ok(arbitration_id)
}

/// Проверить, что исполнитель может взять заказ: кулдаун и лимит по рейтингу.
pub async fn check_can_take(
    state: &AppState,
    executor_id: i32,
    rating_points: i64,
) -> Result<(), String> {
    let cooldown = rating::cooldown_remaining(state, executor_id)
        .await
        .map_err(|e| e.to_string())?;
    if cooldown > 0 {
        return Err(format!(
            "Кулдаун после отмены: подожди ещё {} мин.",
            (cooldown + 59) / 60
        ));
    }

    let (allowed, reason) = rating::can_take_more(state, executor_id, rating_points)
        .await
        .map_err(|e| e.to_string())?;
    if !allowed {
        return Err(reason);
    }
    Ok(())
}
