use crate::config::Settings;
use crate::emojis::*;
use crate::handlers::common::{cb_chat, cb_msg};
use crate::keyboards::{back_to_menu, btn, kb, main_menu};
use crate::services::AppState;
use teloxide::{prelude::*, types::ParseMode};
use tracing::info;

pub async fn cmd_start(
    bot: Bot,
    msg: Message,
    state: AppState,
    _settings: Settings,
) -> ResponseResult<()> {
    let tg_id = msg.from.as_ref().unwrap().id.0 as i64;
    info!("команда /start от пользователя {tg_id}");

    let internal_id = crate::services::profile::upsert_user(
        &state,
        tg_id,
        msg.from.as_ref().unwrap().username.clone(),
        Some(msg.from.as_ref().unwrap().first_name.clone()),
        msg.from.as_ref().unwrap().last_name.clone(),
    )
    .await
    .unwrap_or(0);

    let is_admin = crate::services::support::is_admin(&state, tg_id).await;
    let is_executor = crate::services::profile::get_profile(&state, internal_id)
        .await
        .map(|p| p.is_executor)
        .unwrap_or(false);
    let support_on = crate::services::settings::flag(&state, "support_enabled").await;

    // Приветствие берётся из таблицы settings: админ правит текст в ⚙️ Настройки,
    // и он меняется у всех без пересборки и рестарта.
    let text = crate::services::settings::text(&state, "buyer_welcome_text").await;
    // Текст пишет админ: без ограничения длинная приветственная настройка
    // ломала бы и `/start`, и экран правил — Telegram отвечает ошибкой на
    // сообщение длиннее 4096 символов.
    let name = msg
        .from
        .as_ref()
        .map(|u| u.first_name.clone())
        .unwrap_or_default();
    let greeting = if name.trim().is_empty() {
        text
    } else {
        format!("{text}\n\n{}", esc(&name))
    };
    let text = fit(&greeting);

    bot.send_message(msg.chat.id, text)
        .parse_mode(ParseMode::Html)
        .reply_markup(main_menu(is_admin, is_executor, support_on))
        .await?;

    Ok(())
}

pub async fn cb_menu(
    bot: Bot,
    cb: CallbackQuery,
    state: AppState,
    _settings: Settings,
) -> ResponseResult<()> {
    let tg_id = cb.from.id.0 as i64;
    let is_admin = crate::services::support::is_admin(&state, tg_id).await;
    let is_executor = crate::services::profile::get_user_by_tg_id(&state, tg_id)
        .await
        .ok()
        .flatten()
        .map(|u| u.is_executor)
        .unwrap_or(false);
    let support_on = crate::services::settings::flag(&state, "support_enabled").await;

    let text = format!("{} <b>Главное меню</b>", ce(&TELEGRAM));

    bot.edit_message_text(cb_chat(&cb.message, cb.from.id), cb_msg(&cb.message))
        .text(text)
        .parse_mode(ParseMode::Html)
        .reply_markup(main_menu(is_admin, is_executor, support_on))
        .await?;

    bot.answer_callback_query(cb.id).await?;
    Ok(())
}

/// Публичная статистика магазина (ТЗ 7.14): витрине нужны факты, а не обещания.
pub async fn cb_stats(bot: Bot, cb: CallbackQuery, state: AppState) -> ResponseResult<()> {
    let stats = crate::services::stats::public_stats_cached(&state).await;

    let orders = stats
        .get("orders")
        .and_then(|v| v.as_i64())
        .unwrap_or_default();
    let revenue = stats
        .get("revenue_cents")
        .and_then(|v| v.as_i64())
        .unwrap_or_default();

    let mut lines = vec![
        format!("{} <b>Магазин в цифрах</b>", ce(&STATS)),
        String::new(),
        format!(
            "Выдано заказов: {}
Оборот: {} USDT",
            orders,
            crate::money::format_cents(revenue)
        ),
    ];

    let hits = stats
        .get("top_hits")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    if !hits.is_empty() {
        lines.push(String::new());
        lines.push("<b>Чаще всего берут:</b>".to_string());
        for hit in hits.iter().take(5) {
            let title = hit.get("title").and_then(|v| v.as_str()).unwrap_or("—");
            let count = hit
                .get("orders")
                .and_then(|v| v.as_i64())
                .unwrap_or_default();
            lines.push(format!("• {} — {} шт.", esc(title), count));
        }
    }

    bot.edit_message_text(cb_chat(&cb.message, cb.from.id), cb_msg(&cb.message))
        .text(lines.join("\n"))
        .parse_mode(ParseMode::Html)
        .reply_markup(back_to_menu())
        .await?;

    bot.answer_callback_query(cb.id).await?;
    Ok(())
}

/// Экранировать названия из статистики: товар мог быть назван со скобкой `<`.
use crate::html::{esc, fit};

/// Правила сервиса — текст из настроек, не из кода.
pub async fn cb_rules(bot: Bot, cb: CallbackQuery, state: AppState) -> ResponseResult<()> {
    let text = crate::services::settings::text(&state, "rules_text").await;

    bot.edit_message_text(cb_chat(&cb.message, cb.from.id), cb_msg(&cb.message))
        .text(fit(&text))
        .parse_mode(ParseMode::Html)
        .reply_markup(back_to_menu())
        .await?;

    bot.answer_callback_query(cb.id).await?;
    Ok(())
}

/// Политика конфиденциальности — тоже из настроек.
pub async fn cb_privacy(bot: Bot, cb: CallbackQuery, state: AppState) -> ResponseResult<()> {
    let text = crate::services::settings::text(&state, "privacy_policy_text").await;

    bot.edit_message_text(cb_chat(&cb.message, cb.from.id), cb_msg(&cb.message))
        .text(fit(&text))
        .parse_mode(ParseMode::Html)
        .reply_markup(back_to_menu())
        .await?;

    bot.answer_callback_query(cb.id).await?;
    Ok(())
}

pub async fn cb_profile(bot: Bot, cb: CallbackQuery, state: AppState) -> ResponseResult<()> {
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

    let profile = crate::services::profile::get_profile(&state, user)
        .await
        .unwrap_or_default();

    let executor_text = if profile.is_executor {
        "Да <tg-emoji emoji-id=\"5454310635707853545\">🏁</tg-emoji>"
    } else {
        "Нет <tg-emoji emoji-id=\"5220197908342648622\">❗</tg-emoji>"
    };

    let text = format!(
        "{} <b>Твой профиль</b>\n\n<tg-emoji emoji-id=\"5264892613630111886\">👤</tg-emoji> Имя: {}\n<tg-emoji emoji-id=\"5217890643321300022\">✈️</tg-emoji> Username: {}\n<tg-emoji emoji-id=\"5454249887690415056\">🔑</tg-emoji> Telegram ID: {}\n<tg-emoji emoji-id=\"5431374840332302296\">💰</tg-emoji> Баланс покупателя: {} USDT\n<tg-emoji emoji-id=\"5258450231405595367\">💳</tg-emoji> Баланс исполнителя: {} USDT\n<tg-emoji emoji-id=\"5257987903945986017\">⭐</tg-emoji> Рейтинг: {}\n<tg-emoji emoji-id=\"5364052602357044385\">🕵️</tg-emoji> Исполнитель: {}",
        ce(&PROFILE),
        esc(&profile.first_name.unwrap_or_default()),
        esc(&profile.username.map(|u| format!("@{u}")).unwrap_or_else(|| "не указан".to_string())),
        profile.tg_id,
        crate::money::format_cents(profile.balance_buyer),
        crate::money::format_cents(profile.balance_executor),
        profile.rating_points,
        executor_text
    );

    let mut rows = vec![
        vec![btn(&BALANCE, "Баланс", "balance")],
        vec![btn(&ORDERS, "Мои заказы", "orders:list:0")],
    ];
    if profile.is_executor {
        // Про рейтинг бот рассказывал только на экране, куда вела кнопка с
        // самого экрана — то есть никуда. Вход кладём сюда.
        rows.push(vec![btn(&STAR, "Рейтинг и комиссия", "exec:rating")]);
    }
    rows.push(vec![btn(&BACK, "В главное меню", "menu")]);

    bot.edit_message_text(cb_chat(&cb.message, cb.from.id), cb_msg(&cb.message))
        .text(text)
        .parse_mode(ParseMode::Html)
        .reply_markup(kb(rows))
        .await?;

    bot.answer_callback_query(cb.id).await?;
    Ok(())
}
