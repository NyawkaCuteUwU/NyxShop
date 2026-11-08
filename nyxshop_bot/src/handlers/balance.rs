use crate::emojis::*;
use crate::handlers::common::{cb_chat, cb_msg};
use crate::html::{esc, fit};
use crate::keyboards::*;
use crate::services::AppState;
use teloxide::{
    prelude::*,
    types::{ButtonStyle, ParseMode},
};

pub async fn cb_balance(bot: Bot, cb: CallbackQuery, state: AppState) -> ResponseResult<()> {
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

    let balance = crate::services::balance::get_balance(&state, user)
        .await
        .unwrap_or_default();

    let text = format!(
        "{} <b>Твой баланс</b>\n\n<tg-emoji emoji-id=\"5431374840332302296\">💰</tg-emoji> Покупатель: {} USDT\n<tg-emoji emoji-id=\"5258450231405595367\">💳</tg-emoji> Исполнитель: {} USDT",
        ce(&BALANCE),
        crate::money::format_cents(balance.balance_buyer),
        crate::money::format_cents(balance.balance_executor)
    );

    bot.edit_message_text(cb_chat(&cb.message, cb.from.id), cb_msg(&cb.message))
        .text(text)
        .parse_mode(ParseMode::Html)
        .reply_markup(kb(vec![
            vec![btn_color(
                &PAID,
                ButtonStyle::Success,
                "Пополнить баланс",
                "deposit:start",
            )],
            vec![btn(&TRANSACTIONS, "История транзакций", "balance:tx")],
            vec![btn(&BACK, "В главное меню", "menu")],
        ]))
        .await?;

    bot.answer_callback_query(cb.id).await?;
    Ok(())
}

pub async fn cb_deposit_start(bot: Bot, cb: CallbackQuery) -> ResponseResult<()> {
    bot.edit_message_text(cb_chat(&cb.message, cb.from.id), cb_msg(&cb.message))
        .text(format!(
            "{} <b>Пополнение баланса</b>\n\nНа какую сумму пополняем?",
            ce(&DEPOSIT)
        ))
        .parse_mode(ParseMode::Html)
        .reply_markup(deposit_presets())
        .await?;

    bot.answer_callback_query(cb.id).await?;
    Ok(())
}

pub async fn cb_deposit_preset(bot: Bot, cb: CallbackQuery, state: AppState) -> ResponseResult<()> {
    let data = cb.data.unwrap_or_default();
    let amount =
        crate::money::parse_cents(data.strip_prefix("deposit:").unwrap_or("0")).unwrap_or(0);

    if amount <= 0 {
        bot.edit_message_text(cb_chat(&cb.message, cb.from.id), cb_msg(&cb.message))
            .text("Сколько пополняем? От 1 до 1000 USDT.")
            .parse_mode(ParseMode::Html)
            .reply_markup(back_cb("balance"))
            .await?;
        bot.answer_callback_query(cb.id).await?;
        return Ok(());
    }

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

    match crate::services::payments::create_deposit_invoice(&state, user, amount).await {
        Ok(pay_url) => {
            bot.edit_message_text(cb_chat(&cb.message, cb.from.id), cb_msg(&cb.message))
                .text(format!(
                    "{} <b>Пополнение на {} USDT</b>\n\nНажми «Оплатить» и переведи USDT:",
                    ce(&PAID),
                    crate::money::format_cents(amount)
                ))
                .parse_mode(ParseMode::Html)
                .reply_markup(kb(vec![
                    vec![btn_url(&PAY, "Оплатить", &pay_url)],
                    vec![btn(&BACK, "Назад", "balance")],
                ]))
                .await?;
        }
        Err(e) => {
            bot.edit_message_text(cb_chat(&cb.message, cb.from.id), cb_msg(&cb.message))
                .text(format!("{} Ошибка: {}", ce(&ALERT), esc(&e)))
                .parse_mode(ParseMode::Html)
                .reply_markup(back_cb("balance"))
                .await?;
        }
    }

    bot.answer_callback_query(cb.id).await?;
    Ok(())
}

pub async fn cb_balance_tx(bot: Bot, cb: CallbackQuery, state: AppState) -> ResponseResult<()> {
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

    let txs = crate::services::balance::list_transactions(&state, user)
        .await
        .unwrap_or_default();

    if txs.is_empty() {
        bot.edit_message_text(cb_chat(&cb.message, cb.from.id), cb_msg(&cb.message))
            .text(format!(
                "{} <b>История транзакций</b>\n\nТранзакций пока нет.",
                ce(&TRANSACTIONS)
            ))
            .parse_mode(ParseMode::Html)
            .reply_markup(back_cb("balance"))
            .await?;
        bot.answer_callback_query(cb.id).await?;
        return Ok(());
    }

    let mut lines: Vec<String> = Vec::new();
    for tx in &txs {
        // Тип операции и дата — по-человечески: «purchase» и «2026-11-03T09:29:23Z»
        // в истории платежей выглядят как слив логов.
        let (emoji, kind) = match tx.r#type.as_str() {
            "deposit" => (
                "<tg-emoji emoji-id=\"5246794802560774143\">⬆️</tg-emoji>",
                "пополнение",
            ),
            "purchase" => (
                "<tg-emoji emoji-id=\"5258421738592553935\">💸</tg-emoji>",
                "покупка",
            ),
            "refund" => (
                "<tg-emoji emoji-id=\"5453969572354878595\">↩️</tg-emoji>",
                "возврат",
            ),
            "withdraw_hold" => (
                "<tg-emoji emoji-id=\"5258024802010026053\">⏳</tg-emoji>",
                "вывод на проверке",
            ),
            "withdraw_paid" => (
                "<tg-emoji emoji-id=\"5246794802560774143\">⬆️</tg-emoji>",
                "вывод выплачен",
            ),
            "withdraw_cancelled" => (
                "<tg-emoji emoji-id=\"5454360341364363439\">⚫</tg-emoji>",
                "вывод отменён",
            ),
            "executor_payout" => (
                "<tg-emoji emoji-id=\"5246794802560774143\">⬆️</tg-emoji>",
                "выплата исполнителю",
            ),
            "admin_credit" => (
                "<tg-emoji emoji-id=\"5246794802560774143\">⬆️</tg-emoji>",
                "начисление от админа",
            ),
            "admin_debit" => (
                "<tg-emoji emoji-id=\"5258421738592553935\">💸</tg-emoji>",
                "списание админом",
            ),
            "rating_purchase" => (
                "<tg-emoji emoji-id=\"5257987903945986017\">⭐</tg-emoji>",
                "покупка рейтинга",
            ),
            "balance_payment" => (
                "<tg-emoji emoji-id=\"5258421738592553935\">💸</tg-emoji>",
                "оплата с баланса",
            ),
            _ => (
                "<tg-emoji emoji-id=\"5454360341364363439\">⚫</tg-emoji>",
                "операция",
            ),
        };
        lines.push(format!(
            "{emoji} {} USDT · {} · {}",
            crate::money::format_cents(tx.amount),
            kind,
            tx.created_at.format("%d.%m.%Y %H:%M")
        ));
    }

    let text = fit(&format!(
        "{} <b>История транзакций</b>\n\n{}",
        ce(&TRANSACTIONS),
        lines.join("\n")
    ));

    bot.edit_message_text(cb_chat(&cb.message, cb.from.id), cb_msg(&cb.message))
        .text(text)
        .parse_mode(ParseMode::Html)
        .reply_markup(back_cb("balance"))
        .await?;

    bot.answer_callback_query(cb.id).await?;
    Ok(())
}

/// Ключ FSM: пользователь ждёт сумму пополнения.
pub const AWAIT_DEPOSIT_AMOUNT: &str = "await_deposit_amount";

pub async fn cb_deposit_custom(bot: Bot, cb: CallbackQuery, state: AppState) -> ResponseResult<()> {
    // Помечаем, что ждём именно сумму: иначе любое сообщение пользователя
    // бот принимал бы за сумму пополнения.
    let tg_id = cb.from.id.0 as i64;
    crate::services::admin::fsm_set(&state, tg_id, AWAIT_DEPOSIT_AMOUNT, "1")
        .await
        .ok();

    bot.edit_message_text(cb_chat(&cb.message, cb.from.id), cb_msg(&cb.message))
        .text("Введи сумму пополнения (от 1 до 1000 USDT):")
        .parse_mode(ParseMode::Html)
        .reply_markup(back_cb("balance"))
        .await?;

    bot.answer_callback_query(cb.id).await?;
    Ok(())
}

pub async fn msg_deposit_amount(bot: Bot, msg: Message, state: AppState) -> ResponseResult<()> {
    let text = msg.text().unwrap_or("0");
    let amount_cents = crate::money::parse_cents(text.trim()).unwrap_or(0);

    if !(crate::services::payments::MIN_DEPOSIT_CENTS
        ..=crate::services::payments::MAX_DEPOSIT_CENTS)
        .contains(&amount_cents)
    {
        bot.send_message(msg.chat.id, "Нужна сумма от 1 до 1000 USDT.")
            .parse_mode(ParseMode::Html)
            .reply_markup(deposit_presets())
            .await?;
        return Ok(());
    }

    let tg_id = msg.from.as_ref().unwrap().id.0 as i64;
    let user = crate::services::profile::upsert_user(
        &state,
        tg_id,
        msg.from.as_ref().unwrap().username.clone(),
        Some(msg.from.as_ref().unwrap().first_name.clone()),
        msg.from.as_ref().unwrap().last_name.clone(),
    )
    .await
    .unwrap_or(0);

    match crate::services::payments::create_deposit_invoice(&state, user, amount_cents).await {
        Ok(pay_url) => {
            bot.send_message(
                msg.chat.id,
                format!(
                    "{} <b>Пополнение на {} USDT</b>\n\nНажми «Оплатить» и переведи USDT:",
                    ce(&PAID),
                    crate::money::format_cents(amount_cents)
                ),
            )
            .parse_mode(ParseMode::Html)
            .reply_markup(kb(vec![
                vec![btn_url(&PAY, "Оплатить", &pay_url)],
                vec![btn(&BACK, "Назад", "balance")],
            ]))
            .await?;
        }
        Err(e) => {
            bot.send_message(msg.chat.id, format!("{} Ошибка: {}", ce(&ALERT), esc(&e)))
                .parse_mode(ParseMode::Html)
                .reply_markup(deposit_presets())
                .await?;
        }
    }

    Ok(())
}
