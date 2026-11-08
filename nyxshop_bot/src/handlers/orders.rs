use crate::emojis::*;
use crate::handlers::common::{cb_chat, cb_msg};
use crate::html::{esc, fit};
use crate::keyboards::*;
use crate::services::AppState;
use teloxide::{
    prelude::*,
    types::{ButtonStyle, InlineKeyboardButton, ParseMode},
};

/// Статус заказа словами, а не внутренним кодом: покупателю «awaiting_payment»
/// ничего не говорит. Используется и админкой, поэтому публичная.
pub fn status_text(status: &str) -> &'static str {
    match status {
        "awaiting_payment" => "ждёт оплаты",
        "paid" => "оплачен",
        "completed" => "выполнен",
        "cancelled" => "отменён",
        "active" => "в работе",
        "done" => "готов",
        "published" => "ищет исполнителя",
        "taken" => "взял исполнитель",
        "cancel_requested" => "запрошена отмена",
        "arbitrage" => "на рассмотрении",
        "failed_refunded" => "ошибка, возврат",
        _ => "неизвестный статус",
    }
}

pub async fn cb_orders_list(bot: Bot, cb: CallbackQuery, state: AppState) -> ResponseResult<()> {
    // Экран листается: «orders:list:0» — свежие, дальше смещение в заказах.
    let mut offset: i64 = cb
        .data
        .as_deref()
        .and_then(|data| data.strip_prefix("orders:list:"))
        .and_then(|raw| raw.parse().ok())
        .unwrap_or(0)
        .max(0);

    let tg_id = cb.from.id.0 as i64;
    let user = crate::services::profile::upsert_user(
        &state,
        tg_id,
        cb.from.username.clone(),
        Some(cb.from.first_name.clone()),
        cb.from.last_name.clone(),
    )
    .await
    .unwrap_or(0);

    let mut orders = crate::services::orders::list_orders(&state, user, offset)
        .await
        .unwrap_or_default();

    // Страница могла уехать за конец списка — например заказы пересчитали.
    // Тогда возвращаем к свежим, а не показываем пустой экран.
    if orders.is_empty() && offset > 0 {
        offset = 0;
        orders = crate::services::orders::list_orders(&state, user, 0)
            .await
            .unwrap_or_default();
    }

    if orders.is_empty() {
        bot.edit_message_text(cb_chat(&cb.message, cb.from.id), cb_msg(&cb.message))
            .text(format!(
                "{} <b>Мои заказы</b>\n\nУ тебя пока нет заказов.",
                ce(&ORDERS)
            ))
            .parse_mode(ParseMode::Html)
            .reply_markup(back_to_menu())
            .await?;
        bot.answer_callback_query(cb.id).await?;
        return Ok(());
    }

    let mut lines: Vec<String> = Vec::new();
    let mut rows: Vec<Vec<InlineKeyboardButton>> = Vec::new();

    for order in &orders {
        // Иконка статуса. Живые состояния нельзя собирать под «неизвестный»:
        // полуавтоматика проходит через published/taken/cancel_requested, и без
        // своих arms список выглядел так, будто заказ сломан.
        let status_emoji = match order.status.as_str() {
            "awaiting_payment" | "cancel_requested" => {
                "<tg-emoji emoji-id=\"5258024802010026053\">⏳</tg-emoji>"
            }
            "paid" => "<tg-emoji emoji-id=\"5276489300207217985\">💳</tg-emoji>",
            "completed" | "done" => "<tg-emoji emoji-id=\"5454310635707853545\">🏁</tg-emoji>",
            "cancelled" | "failed_refunded" => {
                "<tg-emoji emoji-id=\"5220197908342648622\">❗</tg-emoji>"
            }
            "published" => "<tg-emoji emoji-id=\"5258113901106580375\">🎈</tg-emoji>",
            "active" | "taken" => "<tg-emoji emoji-id=\"5364174510708764528\">➡️</tg-emoji>",
            "arbitrage" => "<tg-emoji emoji-id=\"5454172148782359440\">⚖️</tg-emoji>",
            _ => "<tg-emoji emoji-id=\"5220053623211305785\">❓</tg-emoji>",
        };
        lines.push(format!(
            "{status_emoji} Заказ #{}: {} — {} USDT ({})",
            order.id,
            esc(&order.product_title.clone().unwrap_or_default()),
            crate::money::format_cents(order.price),
            status_text(&order.status)
        ));
        // Цвет кнопки — это состояние заказа, а не украшение: закрытый (отменён
        // или возврат) — красный, выполненный — зелёный, всё живое — дефолтное.
        // Так список читается одним взглядом, без чтения статуса в тексте.
        let button = match order.status.as_str() {
            "cancelled" | "failed_refunded" => btn_color(
                &ORDERS,
                ButtonStyle::Danger,
                &format!("Заказ #{}", order.id),
                &format!("order:view:{}", order.id),
            ),
            "completed" | "done" => btn_color(
                &ORDERS,
                ButtonStyle::Success,
                &format!("Заказ #{}", order.id),
                &format!("order:view:{}", order.id),
            ),
            _ => btn(
                &ORDERS,
                &format!("Заказ #{}", order.id),
                &format!("order:view:{}", order.id),
            ),
        };
        rows.push(vec![button]);
    }

    // Листание: шаг по странице, а не прыжок в начало — поэтому «Новее/Старее»,
    // а не «Свежие», которая обещала бы первый экран. Кнопку «Старее» показываем
    // только когда страница заполнена целиком — иначе за ней точно ничего нет.
    let mut page_row: Vec<InlineKeyboardButton> = Vec::new();
    if offset > 0 {
        page_row.push(btn(
            &REPEAT,
            "Новее",
            &format!(
                "orders:list:{}",
                (offset - crate::services::orders::LIST_PAGE).max(0)
            ),
        ));
    }
    if orders.len() as i64 == crate::services::orders::LIST_PAGE {
        page_row.push(btn(
            &ARROW,
            "Старее",
            &format!(
                "orders:list:{}",
                offset + crate::services::orders::LIST_PAGE
            ),
        ));
    }
    if !page_row.is_empty() {
        rows.push(page_row);
    }

    rows.push(vec![btn(&BACK, "В главное меню", "menu")]);

    let text = fit(&format!(
        "{} <b>Мои заказы</b>\n\n{}",
        ce(&ORDERS),
        lines.join("\n")
    ));

    bot.edit_message_text(cb_chat(&cb.message, cb.from.id), cb_msg(&cb.message))
        .text(text)
        .parse_mode(ParseMode::Html)
        .reply_markup(kb(rows))
        .await?;

    bot.answer_callback_query(cb.id).await?;
    Ok(())
}

pub async fn cb_order_view(bot: Bot, cb: CallbackQuery, state: AppState) -> ResponseResult<()> {
    // clone, а не move: ниже колбэк целиком уходит в экран исполнителя.
    let data = cb.data.clone().unwrap_or_default();
    let order_id: i32 = data
        .strip_prefix("order:view:")
        .unwrap_or("")
        .parse()
        .unwrap_or(0);

    let tg_id = cb.from.id.0 as i64;
    let user = crate::services::profile::upsert_user(
        &state,
        tg_id,
        cb.from.username.clone(),
        Some(cb.from.first_name.clone()),
        cb.from.last_name.clone(),
    )
    .await
    .unwrap_or(0);

    let order = crate::services::orders::get_order(&state, order_id, user)
        .await
        .unwrap_or_default();

    let Some(order) = order else {
        // Карточка собрана для покупателя. Но по этой кнопке из экранов
        // исполнителя («Ждём покупателя», «В арбитраже») заходит исполнитель —
        // для него заказ чужой, и молчаливый ответ означал бы сломанную кнопку.
        if crate::services::orders::is_executor_of(&state, order_id, user).await {
            return crate::handlers::executors::cb_exec_queue(bot, cb.clone(), state).await;
        }
        bot.answer_callback_query(cb.id)
            .text(crate::html::popup("Заказ не найден"))
            .show_alert(true)
            .await?;
        return Ok(());
    };

    let status_text = status_text(&order.status);

    let mut lines = vec![
        format!(
            "{} Товар: {}",
            ce(&PRODUCT),
            esc(&order.product_title.clone().unwrap_or_default())
        ),
        format!(
            "{} Цена: {} USDT",
            ce(&PRICE),
            crate::money::format_cents(order.price)
        ),
        format!("{} Статус: {status_text}", ce(&INFO)),
        // ISO с T и Z человеку нечитабелен, а `order.created_at` в format! даёт именно его.
        format!(
            "{} Дата: {}",
            ce(&HOURGLASS),
            order.created_at.format("%d.%m.%Y %H:%M")
        ),
    ];

    if order.is_account_product() && order.status == "completed" {
        let days = crate::services::files::warranty_days_left(&state, order.id).await;
        lines.push(if days > 0 {
            format!(
                "{} Гарантия ещё {days} дн.: если аккаунт не заработал — напиши в поддержку, заменим.",
                ce(&SHIELD)
            )
        } else {
            format!(
                "{} Гарантия истекла — аккаунт остаётся у тебя.",
                ce(&SHIELD)
            )
        });
    }

    let text = fit(&format!(
        "{} <b>Заказ #{}</b>\n\n{}",
        ce(&ORDERS),
        order.id,
        lines.join("\n")
    ));

    // Ссылка на оплату живёт в открыто счёте заказа: без неё кнопка «Оплатить»
    // в карточке появится битой.
    let pay_url = if order.status == "awaiting_payment" {
        crate::services::payments::open_pay_url(&state, order.id).await
    } else {
        None
    };

    bot.edit_message_text(cb_chat(&cb.message, cb.from.id), cb_msg(&cb.message))
        .text(text)
        .parse_mode(ParseMode::Html)
        .reply_markup(order_card_buyer(
            order.id,
            &order.status,
            &order.kind,
            order.is_account_product(),
            order.code_delivered_at.is_some(),
            order.cancel_initiator.as_deref(),
            pay_url.as_deref(),
        ))
        .await?;

    bot.answer_callback_query(cb.id).await?;
    Ok(())
}

/// Повторная выдача файлов: Telegram может не принять одно из сообщений,
/// и покупать не должен из-за этого писать в поддержку.
pub async fn cb_resend_files(bot: Bot, cb: CallbackQuery, state: AppState) -> ResponseResult<()> {
    let order_id: i32 = cb
        .data
        .as_deref()
        .and_then(|d| d.strip_prefix("order:resend:"))
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);

    let tg_id = cb.from.id.0 as i64;
    let user = crate::services::profile::upsert_user(
        &state,
        tg_id,
        cb.from.username.clone(),
        Some(cb.from.first_name.clone()),
        cb.from.last_name.clone(),
    )
    .await
    .unwrap_or(0);

    let notice = match crate::services::delivery::resend(&state, order_id, user).await {
        Ok(outcome) if outcome.failed.is_empty() => {
            format!("Прислал заново: {} шт.", outcome.sent)
        }
        Ok(outcome) => format!(
            "Дошло {} из {}, остальное — в поддержку, сами разберёмся.",
            outcome.sent,
            outcome.sent + outcome.failed.len()
        ),
        Err(e) => e,
    };

    bot.answer_callback_query(cb.id)
        .text(crate::html::popup(&notice))
        .show_alert(true)
        .await?;
    Ok(())
}

pub async fn cb_repeat_order(bot: Bot, cb: CallbackQuery, state: AppState) -> ResponseResult<()> {
    let data = cb.data.unwrap_or_default();
    let order_id: i32 = data
        .strip_prefix("repeat:")
        .unwrap_or("")
        .parse()
        .unwrap_or(0);

    let tg_id = cb.from.id.0 as i64;
    let user = crate::services::profile::upsert_user(
        &state,
        tg_id,
        cb.from.username.clone(),
        Some(cb.from.first_name.clone()),
        cb.from.last_name.clone(),
    )
    .await
    .unwrap_or(0);

    let order = crate::services::orders::get_order(&state, order_id, user)
        .await
        .unwrap_or_default();
    if order.is_none() {
        bot.answer_callback_query(cb.id).await?;
        return Ok(());
    }
    let order = order.unwrap();

    let product = state
        .get_product(order.product_id)
        .await
        .unwrap_or_default();
    if product.is_none() {
        bot.answer_callback_query(cb.id).await?;
        return Ok(());
    }
    let product = product.unwrap();

    // Смену номера нельзя «повторить» числом единиц: её заказ оформляется
    // через выбор страны и оператора, и обычный путь заказа номер не покупает.
    if order.kind == "phone_change" {
        let mut rows = vec![vec![btn(
            &PHONE,
            "Выбрать страну",
            &format!("phc:start:{}", product.id),
        )]];
        rows.push(vec![btn(&BACK, "Мои заказы", "orders:list:0")]);
        bot.edit_message_text(
            cb_chat(&cb.message, cb.from.id),
            cb_msg(&cb.message),
        )
        .text(fit(&format!(
            "{} <b>Повтор покупки</b>\n\nТовар: {}\n\nСмена номера выбирается заново: страна и оператор.",
            ce(&EXECUTORS),
            esc(&product.title)
        )))
        .parse_mode(ParseMode::Html)
        .reply_markup(kb(rows))
        .await?;
        bot.answer_callback_query(cb.id).await?;
        return Ok(());
    }

    // Для полуавтоматики склад ни при чём: заказ становится заявкой исполнителя,
    // и единиц можно взять столько, сколько позволяет общий потолок. Автоматике
    // оставляем реальный остаток, но ноль показывать кнопкой «1 шт.» нельзя —
    // она гарантированно упёрлась бы в «в наличии только 0 шт.».
    let available = if order.kind == "semi" {
        crate::services::orders::MAX_QUANTITY as i64
    } else {
        state.available_count(product.id).await.unwrap_or(0).max(0)
    };

    if available == 0 {
        let rows = vec![
            vec![btn(
                &NOTIFY,
                "Уведомить о поступлении",
                &format!("notify:subscribe:{}", product.id),
            )],
            vec![btn(&BACK, "Мои заказы", "orders:list:0")],
        ];
        bot.edit_message_text(
            cb_chat(&cb.message, cb.from.id),
            cb_msg(&cb.message),
        )
        .text(fit(&format!(
            "{} <b>Повтор покупки</b>\n\nТовар: {}\n\nСейчас свободных штук нет — как только появятся, напишу.",
            ce(&EXECUTORS),
            esc(&product.title)
        )))
        .parse_mode(ParseMode::Html)
        .reply_markup(kb(rows))
        .await?;
        bot.answer_callback_query(cb.id).await?;
        return Ok(());
    }

    bot.edit_message_text(cb_chat(&cb.message, cb.from.id), cb_msg(&cb.message))
        .text(fit(&format!(
            "{} <b>Повтор покупки</b>\n\nТовар: {}\n\nСколько нужно?",
            ce(&EXECUTORS),
            esc(&product.title)
        )))
        .parse_mode(ParseMode::Html)
        .reply_markup(quantity_pick(order.product_id, available))
        .await?;

    bot.answer_callback_query(cb.id).await?;
    Ok(())
}
