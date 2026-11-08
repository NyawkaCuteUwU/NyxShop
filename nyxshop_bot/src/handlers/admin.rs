use crate::emojis::*;
use crate::handlers::common::{cb_chat, cb_msg};
use crate::keyboards::*;
use crate::services::AppState;
use teloxide::{
    prelude::*,
    types::{InlineKeyboardButton, ParseMode},
};

use crate::config::Settings;
/// Экранировать текст товара: `<` в описании иначе сломает карточку.
use crate::html::esc;

pub async fn cmd_admin(
    bot: Bot,
    msg: Message,
    state: AppState,
    _settings: Settings,
) -> ResponseResult<()> {
    let tg_id = msg.from.as_ref().unwrap().id.0 as i64;
    if !crate::services::support::is_admin(&state, tg_id).await {
        bot.send_message(msg.chat.id, "<tg-emoji emoji-id=\"5339286072876614251\">✖️</tg-emoji> У тебя нет доступа к админ-панели.").parse_mode(ParseMode::Html)
            .await?;
        return Ok(());
    }

    bot.send_message(
        msg.chat.id,
        format!(
            "{} <b>Админ-панель NyxShop</b>\n\nВыбери, что нужно:",
            ce(&ADMIN_SETTINGS)
        ),
    )
    .parse_mode(ParseMode::Html)
    .reply_markup(admin_menu())
    .await?;

    Ok(())
}

pub async fn cb_admin_menu_cb(
    bot: Bot,
    cb: CallbackQuery,
    state: AppState,
    _settings: Settings,
) -> ResponseResult<()> {
    let tg_id = cb.from.id.0 as i64;
    if !crate::services::support::is_admin(&state, tg_id).await {
        bot.answer_callback_query(cb.id).await?;
        return Ok(());
    }

    bot.edit_message_text(cb_chat(&cb.message, cb.from.id), cb_msg(&cb.message))
        .text(format!(
            "{} <b>Админ-панель NyxShop</b>\n\nВыбери, что нужно:",
            ce(&ADMIN_SETTINGS)
        ))
        .parse_mode(ParseMode::Html)
        .reply_markup(admin_menu())
        .await?;

    bot.answer_callback_query(cb.id).await?;
    Ok(())
}

pub async fn cb_admin_stats(
    bot: Bot,
    cb: CallbackQuery,
    state: AppState,
    _settings: Settings,
) -> ResponseResult<()> {
    let tg_id = cb.from.id.0 as i64;
    if !crate::services::support::is_admin(&state, tg_id).await {
        bot.answer_callback_query(cb.id).await?;
        return Ok(());
    }

    let stats = crate::services::admin::get_stats(&state)
        .await
        .unwrap_or_default();
    let recent = crate::services::admin::recent_orders(&state)
        .await
        .unwrap_or_default();

    let mut recent_lines: Vec<String> = Vec::new();
    for order in recent.iter().take(5) {
        recent_lines.push(format!(
            "• Заказ #{}: {} — {} USDT ({})",
            order.id,
            esc(&order.product_title),
            crate::money::format_cents(order.price),
            crate::handlers::orders::status_text(&order.status)
        ));
    }

    let text = format!(
        "{} <b>Статистика NyxShop</b>\n\n<tg-emoji emoji-id=\"5343636681473935403\">📦</tg-emoji> Всего заказов: {}\n<tg-emoji emoji-id=\"5454310635707853545\">🏁</tg-emoji> Завершённых: {}\n<tg-emoji emoji-id=\"5431374840332302296\">💰</tg-emoji> Оборот: {} USDT\n<tg-emoji emoji-id=\"5258024802010026053\">⏳</tg-emoji> Активных: {}\n<tg-emoji emoji-id=\"5264892613630111886\">👤</tg-emoji> Пользователей: {}\n\n<b>Последние заказы:</b>\n{}",
        ce(&ADMIN_STATS),
        stats.total_orders,
        stats.completed_orders,
        crate::money::format_cents(stats.total_revenue),
        stats.active_orders,
        stats.total_users,
        if recent_lines.is_empty() { "—".to_string() } else { recent_lines.join("\n") }
    );

    bot.edit_message_text(cb_chat(&cb.message, cb.from.id), cb_msg(&cb.message))
        .text(text)
        .parse_mode(ParseMode::Html)
        .reply_markup(kb(vec![vec![btn(&BACK, "Назад", "adm:menu")]]))
        .await?;

    bot.answer_callback_query(cb.id).await?;
    Ok(())
}

pub async fn cb_admin_cats(
    bot: Bot,
    cb: CallbackQuery,
    state: AppState,
    _settings: Settings,
) -> ResponseResult<()> {
    let tg_id = cb.from.id.0 as i64;
    if !crate::services::support::is_admin(&state, tg_id).await {
        bot.answer_callback_query(cb.id).await?;
        return Ok(());
    }

    let categories = state.get_categories().await.unwrap_or_default();
    let cat_list: Vec<(i32, String, Option<i32>)> = categories
        .iter()
        .map(|c| (c.id, c.title.clone(), c.parent_id))
        .collect();

    bot.edit_message_text(cb_chat(&cb.message, cb.from.id), cb_msg(&cb.message))
        .text(format!("{} <b>Категории</b>", ce(&ADMIN_CATEGORIES)))
        .parse_mode(ParseMode::Html)
        .reply_markup(admin_categories_list(cat_list))
        .await?;

    bot.answer_callback_query(cb.id).await?;
    Ok(())
}

pub async fn cb_admin_prods(
    bot: Bot,
    cb: CallbackQuery,
    state: AppState,
    _settings: Settings,
) -> ResponseResult<()> {
    let tg_id = cb.from.id.0 as i64;
    if !crate::services::support::is_admin(&state, tg_id).await {
        bot.answer_callback_query(cb.id).await?;
        return Ok(());
    }

    let products = state.get_all_products().await.unwrap_or_default();
    let mut prod_list: Vec<(i32, String, i32, String, i64)> = Vec::new();
    for p in &products {
        let kind_label = p
            .delivery()
            .map(|d| d.label())
            .unwrap_or("без типа")
            .to_string();
        // Остаток уже посчитан в запросе товаров: отдельный запрос на каждый
        // товар превращал список в N+1 запросов.
        prod_list.push((
            p.id,
            p.title.clone(),
            p.category_id,
            kind_label,
            p.stock_count,
        ));
    }

    bot.edit_message_text(cb_chat(&cb.message, cb.from.id), cb_msg(&cb.message))
        .text(format!("{} <b>Товары</b>", ce(&ADMIN_PRODUCTS)))
        .parse_mode(ParseMode::Html)
        .reply_markup(admin_products_list(prod_list))
        .await?;

    bot.answer_callback_query(cb.id).await?;
    Ok(())
}

pub async fn cb_admin_orders(
    bot: Bot,
    cb: CallbackQuery,
    state: AppState,
    _settings: Settings,
) -> ResponseResult<()> {
    let tg_id = cb.from.id.0 as i64;
    if !crate::services::support::is_admin(&state, tg_id).await {
        bot.answer_callback_query(cb.id).await?;
        return Ok(());
    }

    let orders = sqlx::query_as::<_, crate::models::Order>(
        "SELECT o.*, p.title AS product_title, p.kind AS product_kind FROM orders o JOIN products p ON p.id = o.product_id ORDER BY o.id DESC LIMIT 20",
    )
    .fetch_all(state.db.inner())
    .await
    .unwrap_or_default();

    if orders.is_empty() {
        bot.edit_message_text(cb_chat(&cb.message, cb.from.id), cb_msg(&cb.message))
            .text(format!(
                "{} <b>Заказы</b>\n\nЗаказов пока нет.",
                ce(&ADMIN_ORDERS)
            ))
            .parse_mode(ParseMode::Html)
            .reply_markup(kb(vec![vec![btn(&BACK, "Назад", "adm:menu")]]))
            .await?;
        bot.answer_callback_query(cb.id).await?;
        return Ok(());
    }

    let mut lines: Vec<String> = Vec::new();
    let mut rows: Vec<Vec<InlineKeyboardButton>> = Vec::new();

    for order in &orders {
        lines.push(format!(
            "• Заказ #{}: {} — {} USDT ({})",
            order.id,
            esc(order.product_title.as_deref().unwrap_or("")),
            crate::money::format_cents(order.price),
            crate::handlers::orders::status_text(&order.status)
        ));
        // Кнопки просмотра заказа в админке нет: отдельного экрана ещё не
        // сделано, а кнопка, ведущая в список, обещает больше, чем даёт.
    }

    rows.push(vec![btn(&BACK, "Назад", "adm:menu")]);

    bot.edit_message_text(cb_chat(&cb.message, cb.from.id), cb_msg(&cb.message))
        .text(crate::html::fit(&format!(
            "{} <b>Все заказы</b>\n\n{}",
            ce(&ADMIN_ORDERS),
            lines.join("\n")
        )))
        .parse_mode(ParseMode::Html)
        .reply_markup(kb(rows))
        .await?;

    bot.answer_callback_query(cb.id).await?;
    Ok(())
}

pub async fn cb_admin_balance(
    bot: Bot,
    cb: CallbackQuery,
    state: AppState,
    _settings: Settings,
) -> ResponseResult<()> {
    let tg_id = cb.from.id.0 as i64;
    if !crate::services::support::is_admin(&state, tg_id).await {
        bot.answer_callback_query(cb.id).await?;
        return Ok(());
    }

    // Устанавливаем состояние FSM: админ вводит Telegram ID пользователя
    crate::services::admin::fsm_set(
        &state,
        tg_id,
        crate::services::admin::FSM_ADMIN_BALANCE_LOOKUP,
        "awaiting_tg_id",
    )
    .await
    .ok();

    bot.edit_message_text(cb_chat(&cb.message, cb.from.id), cb_msg(&cb.message))
        .text(format!(
            "{} <b>Баланс пользователя</b>\n\nУкажи Telegram ID:",
            ce(&BALANCE)
        ))
        .parse_mode(ParseMode::Html)
        .reply_markup(kb(vec![vec![btn(&BACK, "Назад", "adm:menu")]]))
        .await?;

    bot.answer_callback_query(cb.id).await?;
    Ok(())
}

/// Начислить или списать баланс пользователя: спрашиваем сумму.
pub async fn cb_admin_balance_action(
    bot: Bot,
    cb: CallbackQuery,
    state: AppState,
    _settings: Settings,
) -> ResponseResult<()> {
    let tg_id = cb.from.id.0 as i64;
    if !crate::services::support::is_admin(&state, tg_id).await {
        bot.answer_callback_query(cb.id).await?;
        return Ok(());
    }

    let data = cb.data.clone().unwrap_or_default();
    let (action, target) = if let Some(rest) = data.strip_prefix("adm:balance:credit:") {
        ("credit", rest.to_string())
    } else if let Some(rest) = data.strip_prefix("adm:balance:debit:") {
        ("debit", rest.to_string())
    } else {
        bot.answer_callback_query(cb.id).await?;
        return Ok(());
    };

    crate::services::admin::fsm_set(
        &state,
        tg_id,
        crate::services::admin::FSM_ADMIN_BALANCE_AMOUNT,
        &format!("{action}:{target}"),
    )
    .await
    .ok();

    let verb = if action == "debit" {
        "списать"
    } else {
        "начислить"
    };
    bot.edit_message_text(cb_chat(&cb.message, cb.from.id), cb_msg(&cb.message))
        .text(format!(
            "{} Сколько USDT {verb}? Напиши сумму числом, например 25.50.",
            ce(&BALANCE)
        ))
        .parse_mode(ParseMode::Html)
        .reply_markup(kb(vec![vec![btn(&BACK, "Отмена", "adm:menu")]]))
        .await?;

    bot.answer_callback_query(cb.id).await?;
    Ok(())
}

pub async fn cb_admin_deposit(
    bot: Bot,
    cb: CallbackQuery,
    state: AppState,
    _settings: Settings,
) -> ResponseResult<()> {
    let tg_id = cb.from.id.0 as i64;
    if !crate::services::support::is_admin(&state, tg_id).await {
        bot.answer_callback_query(cb.id).await?;
        return Ok(());
    }

    bot.edit_message_text(cb_chat(&cb.message, cb.from.id), cb_msg(&cb.message))
        .text(format!(
            "{} <b>Пополнение баланса пользователя</b>\n\nКакую сумму?",
            ce(&DEPOSIT)
        ))
        .parse_mode(ParseMode::Html)
        .reply_markup(deposit_presets_admin())
        .await?;

    bot.answer_callback_query(cb.id).await?;
    Ok(())
}

// ============================================================
// КАТЕГОРИИ — АДМИН CRUD
// ============================================================

pub async fn cb_admin_cat_add(
    bot: Bot,
    cb: CallbackQuery,
    state: AppState,
    _settings: Settings,
) -> ResponseResult<()> {
    let tg_id = cb.from.id.0 as i64;
    if !crate::services::support::is_admin(&state, tg_id).await {
        bot.answer_callback_query(cb.id).await?;
        return Ok(());
    }

    crate::services::admin::fsm_set(
        &state,
        tg_id,
        crate::services::admin::FSM_ADMIN_CAT_ADD_TITLE,
        "awaiting_title",
    )
    .await
    .ok();

    bot.edit_message_text(cb_chat(&cb.message, cb.from.id), cb_msg(&cb.message))
        .text(
            "{} <b>Добавление категории</b>\n\nВведи название категории:"
                .replace("{}", &ce(&ADMIN_CATEGORIES)),
        )
        .parse_mode(ParseMode::Html)
        .reply_markup(kb(vec![vec![btn(&BACK, "Отмена", "adm:cats")]]))
        .await?;

    bot.answer_callback_query(cb.id).await?;
    Ok(())
}

pub async fn cb_admin_cat_edit(
    bot: Bot,
    cb: CallbackQuery,
    state: AppState,
    _settings: Settings,
) -> ResponseResult<()> {
    let tg_id = cb.from.id.0 as i64;
    if !crate::services::support::is_admin(&state, tg_id).await {
        bot.answer_callback_query(cb.id).await?;
        return Ok(());
    }

    let data = cb.data.unwrap_or_default();
    let cat_id: i32 = data
        .strip_prefix("adm:cat:edit:")
        .unwrap_or("")
        .parse()
        .unwrap_or(0);

    // Сохраняем ID категории в FSM для последующего редактирования
    crate::services::admin::fsm_set(&state, tg_id, "admin_cat_edit_id", &cat_id.to_string())
        .await
        .ok();
    crate::services::admin::fsm_set(
        &state,
        tg_id,
        crate::services::admin::FSM_ADMIN_CAT_EDIT_TITLE,
        "awaiting_title",
    )
    .await
    .ok();

    bot.edit_message_text(cb_chat(&cb.message, cb.from.id), cb_msg(&cb.message))
        .text(format!(
            "{} <b>Редактирование категории</b>\n\nВведи новое название категории:",
            ce(&ADMIN_CATEGORIES)
        ))
        .parse_mode(ParseMode::Html)
        .reply_markup(kb(vec![vec![btn(&BACK, "Отмена", "adm:cats")]]))
        .await?;

    bot.answer_callback_query(cb.id).await?;
    Ok(())
}

pub async fn cb_admin_cat_delete(
    bot: Bot,
    cb: CallbackQuery,
    state: AppState,
    _settings: Settings,
) -> ResponseResult<()> {
    let tg_id = cb.from.id.0 as i64;
    if !crate::services::support::is_admin(&state, tg_id).await {
        bot.answer_callback_query(cb.id).await?;
        return Ok(());
    }

    let data = cb.data.unwrap_or_default();
    let cat_id: i32 = data
        .strip_prefix("adm:cat:del:")
        .unwrap_or("")
        .parse()
        .unwrap_or(0);

    if let Err(e) = crate::services::admin::delete_category(&state, cat_id).await {
        bot.answer_callback_query(cb.id).await?;
        bot.edit_message_text(
            cb_chat(&cb.message, cb.from.id),
            cb_msg(&cb.message),
        )
        .text(format!(
            "<tg-emoji emoji-id=\"5220197908342648622\">⚠️</tg-emoji> Ошибка удаления категории: {}",
            esc(&e.to_string())
        ))
        .parse_mode(ParseMode::Html)
        .reply_markup(kb(vec![vec![btn(
            &BACK,
            "Назад",
            "adm:cats",
        )]]))
        .await?;
        return Ok(());
    }

    bot.edit_message_text(cb_chat(&cb.message, cb.from.id), cb_msg(&cb.message))
        .text("<tg-emoji emoji-id=\"5219899949281453881\">✔️</tg-emoji> Категория удалена.")
        .parse_mode(ParseMode::Html)
        .reply_markup(kb(vec![vec![btn(&BACK, "К категориям", "adm:cats")]]))
        .await?;

    bot.answer_callback_query(cb.id).await?;
    Ok(())
}

// ============================================================
// ТОВАРЫ — АДМИН CRUD
// ============================================================

pub async fn cb_admin_prod_add(
    bot: Bot,
    cb: CallbackQuery,
    state: AppState,
    _settings: Settings,
) -> ResponseResult<()> {
    let tg_id = cb.from.id.0 as i64;
    if !crate::services::support::is_admin(&state, tg_id).await {
        bot.answer_callback_query(cb.id).await?;
        return Ok(());
    }

    crate::services::admin::fsm_set(
        &state,
        tg_id,
        crate::services::admin::FSM_ADMIN_PROD_ADD_TITLE,
        "awaiting_title",
    )
    .await
    .ok();

    bot.edit_message_text(cb_chat(&cb.message, cb.from.id), cb_msg(&cb.message))
        .text(format!(
            "{} <b>Добавление товара</b>\n\nВведи название товара:",
            ce(&ADMIN_PRODUCTS)
        ))
        .parse_mode(ParseMode::Html)
        .reply_markup(kb(vec![vec![btn(&BACK, "Отмена", "adm:prods")]]))
        .await?;

    bot.answer_callback_query(cb.id).await?;
    Ok(())
}

/// Карточка товара с полями, которые можно поменять.
pub async fn cb_admin_prod_edit(
    bot: Bot,
    cb: CallbackQuery,
    state: AppState,
    _settings: Settings,
) -> ResponseResult<()> {
    let tg_id = cb.from.id.0 as i64;
    if !crate::services::support::is_admin(&state, tg_id).await {
        bot.answer_callback_query(cb.id).await?;
        return Ok(());
    }

    let prod_id: i32 = cb
        .data
        .clone()
        .unwrap_or_default()
        .strip_prefix("adm:prod:edit:")
        .unwrap_or("")
        .parse()
        .unwrap_or(0);

    prod_card(&bot, &cb, &state, prod_id).await;
    bot.answer_callback_query(cb.id).await?;
    Ok(())
}

async fn prod_card(bot: &Bot, cb: &CallbackQuery, state: &AppState, prod_id: i32) {
    let row: Option<(String, Option<String>, Option<i64>, String)> =
        sqlx::query_as("SELECT title, description, price, kind FROM products WHERE id = $1")
            .bind(prod_id)
            .fetch_optional(state.db.inner())
            .await
            .unwrap_or(None);

    let Some((title, description, price, kind)) = row else {
        bot.answer_callback_query(cb.id.clone())
            .text("Товар не найден")
            .show_alert(true)
            .await
            .ok();
        return;
    };

    let price_text = match price {
        Some(cents) => format!("{} USDT", crate::money::format_cents(cents)),
        None => "уточняется".to_string(),
    };
    let rows = vec![
        vec![btn(
            &EDIT,
            "Название",
            &format!("adm:prod:set:{prod_id}:title"),
        )],
        vec![btn(
            &FILE,
            "Описание",
            &format!("adm:prod:set:{prod_id}:description"),
        )],
        vec![btn(
            &PRICE,
            "Цена",
            &format!("adm:prod:set:{prod_id}:price"),
        )],
        vec![btn(
            &ADMIN_PRODUCTS,
            "Тип выдачи",
            &format!("adm:prod:set:{prod_id}:kind"),
        )],
        vec![btn(&BACK, "К товарам", "adm:prods")],
    ];

    // Тип показываем человеческим словом: `acc` админ путает с `other`, а
    // наследие базы (`unit`, `phone_change`) вообще ни о чём не говорит.
    let kind_text = match crate::models::Delivery::parse(&kind) {
        Some(d) => format!("{} (`{}`)", d.label(), esc(&kind)),
        None => format!(
            "НЕИЗВЕСТНЫЙ тип «{}» — заказ по такому товару не оформить",
            esc(&kind)
        ),
    };

    let text = format!(
        "{} <b>{}</b>

Описание: {}
Цена: {}
Тип: {}

Что поменять?",
        ce(&ADMIN_PRODUCTS),
        esc(&title),
        esc(description.as_deref().unwrap_or("—")),
        price_text,
        kind_text,
    );

    let Some(message) = cb.message.as_ref() else {
        return;
    };
    bot.edit_message_text(message.chat().id, message.id())
        .text(text)
        .parse_mode(ParseMode::Html)
        .reply_markup(kb(rows))
        .await
        .ok();
}

/// Выбор поля для правки: запоминаем `<id>:<поле>` и ждём новое значение.
pub async fn cb_admin_prod_set(
    bot: Bot,
    cb: CallbackQuery,
    state: AppState,
    _settings: Settings,
) -> ResponseResult<()> {
    let tg_id = cb.from.id.0 as i64;
    if !crate::services::support::is_admin(&state, tg_id).await {
        bot.answer_callback_query(cb.id).await?;
        return Ok(());
    }

    let data = cb.data.clone().unwrap_or_default();
    let Some(rest) = data.strip_prefix("adm:prod:set:") else {
        bot.answer_callback_query(cb.id).await?;
        return Ok(());
    };
    let Some((id_raw, field)) = rest.split_once(':') else {
        bot.answer_callback_query(cb.id).await?;
        return Ok(());
    };
    let Ok(prod_id) = id_raw.parse::<i32>() else {
        bot.answer_callback_query(cb.id).await?;
        return Ok(());
    };
    if !matches!(field, "title" | "description" | "price" | "kind") {
        bot.answer_callback_query(cb.id).await?;
        return Ok(());
    }

    // Тип выдачи — выбор из четырёх кнопок, а не рукописное слово. Ошибка в
    // тексте («ацк», «acount») превращает товар в витрину без кнопки покупки,
    // и админ узнаёт об этом только от покупателя.
    if field == "kind" {
        return prod_kind_picker(bot, cb, state, prod_id).await;
    }

    crate::services::admin::fsm_set(
        &state,
        tg_id,
        crate::services::admin::FSM_ADMIN_PROD_FIELD,
        &format!("{prod_id}:{field}"),
    )
    .await
    .ok();

    let hint = match field {
        "title" => "Новое название товара:",
        "description" => "Новое описание (или «-», чтобы убрать):",
        _ => "Новая цена в USDT (или «-» — цена уточняется):",
    };
    bot.send_message(
        cb.message
            .as_ref()
            .map(|m| m.chat().id)
            .unwrap_or(ChatId(tg_id)),
        format!("{} {hint}", ce(&EDIT)),
    )
    .parse_mode(ParseMode::Html)
    .reply_markup(kb(vec![vec![btn(
        &BACK,
        "Отмена",
        &format!("adm:prod:edit:{prod_id}"),
    )]]))
    .await?;

    bot.answer_callback_query(cb.id).await?;
    Ok(())
}

/// Экран выбора типа выдачи для товара.
async fn prod_kind_picker(
    bot: Bot,
    cb: CallbackQuery,
    state: AppState,
    prod_id: i32,
) -> ResponseResult<()> {
    let current: Option<String> = sqlx::query_scalar("SELECT kind FROM products WHERE id = $1")
        .bind(prod_id)
        .fetch_optional(state.db.inner())
        .await
        .ok()
        .flatten();

    let rows: Vec<Vec<_>> = crate::models::Delivery::ALL
        .iter()
        .map(|d| {
            let is_current = current.as_deref() == Some(d.as_str())
                || crate::models::Delivery::parse(current.as_deref().unwrap_or("")) == Some(*d);
            let label = if is_current {
                format!("{} — сейчас", d.label())
            } else {
                d.label().to_string()
            };
            vec![btn(
                &ADMIN_PRODUCTS,
                &label,
                &format!("adm:prod:kind:{prod_id}:{}", d.as_str()),
            )]
        })
        .collect();

    bot.edit_message_text(cb_chat(&cb.message, cb.from.id), cb_msg(&cb.message))
        .text(format!(
            "{} <b>Тип выдачи</b>\n\n{} — что покупатель получает после оплаты?",
            ce(&ADMIN_PRODUCTS),
            esc(&current.unwrap_or_default())
        ))
        .parse_mode(ParseMode::Html)
        .reply_markup(kb(rows))
        .await?;

    bot.answer_callback_query(cb.id).await?;
    Ok(())
}

/// Поставить товару тип выдачи из кнопок.
pub async fn cb_admin_prod_kind(
    bot: Bot,
    cb: CallbackQuery,
    state: AppState,
    _settings: Settings,
) -> ResponseResult<()> {
    let tg_id = cb.from.id.0 as i64;
    if !crate::services::support::is_admin(&state, tg_id).await {
        bot.answer_callback_query(cb.id).await?;
        return Ok(());
    }

    let data = cb.data.clone().unwrap_or_default();
    let Some(rest) = data.strip_prefix("adm:prod:kind:") else {
        bot.answer_callback_query(cb.id).await?;
        return Ok(());
    };
    let Some((id_raw, kind)) = rest.split_once(':') else {
        bot.answer_callback_query(cb.id).await?;
        return Ok(());
    };
    let Ok(prod_id) = id_raw.parse::<i32>() else {
        bot.answer_callback_query(cb.id).await?;
        return Ok(());
    };

    // Значение берём из реестра типов, а не из URL кнопки: чужой callback_data
    // иначе записал бы в базу то, что бот не понимает.
    let Some(delivery) = crate::models::Delivery::parse(kind) else {
        bot.answer_callback_query(cb.id)
            .text("Такого типа выдачи нет")
            .show_alert(true)
            .await?;
        return Ok(());
    };

    match crate::services::admin::update_product_field(&state, prod_id, "kind", delivery.as_str())
        .await
    {
        Ok(()) => prod_card(&bot, &cb, &state, prod_id).await,
        Err(e) => {
            bot.answer_callback_query(cb.id)
                .text(crate::html::popup(&format!("Не сохранить: {e}")))
                .show_alert(true)
                .await?;
            return Ok(());
        }
    }

    bot.answer_callback_query(cb.id).await?;
    Ok(())
}

/// Текст админа для правки поля товара. `Ok(true)` — сообщение было про товар.
pub async fn msg_prod_field(
    bot: Bot,
    msg: Message,
    state: AppState,
    _settings: Settings,
) -> ResponseResult<bool> {
    let Some(tg_id) = msg.from.as_ref().map(|u| u.id.0 as i64) else {
        return Ok(false);
    };
    if !crate::services::support::is_admin(&state, tg_id).await {
        return Ok(false);
    }

    let Some(spec) = crate::services::admin::fsm_get(
        &state,
        tg_id,
        crate::services::admin::FSM_ADMIN_PROD_FIELD,
    )
    .await
    .ok()
    .flatten() else {
        return Ok(false);
    };
    crate::services::admin::fsm_del(&state, tg_id, crate::services::admin::FSM_ADMIN_PROD_FIELD)
        .await
        .ok();

    let Some((id_raw, field)) = spec.split_once(':') else {
        return Ok(false);
    };
    let Ok(prod_id) = id_raw.parse::<i32>() else {
        return Ok(false);
    };

    let raw = msg.text().unwrap_or_default().trim().to_string();
    let value = match field {
        "title" => {
            if raw.is_empty() || raw.chars().count() > 120 {
                bot.send_message(msg.chat.id, "Название от 1 до 120 символов.")
                    .await?;
                return Ok(true);
            }
            raw
        }
        "description" => {
            if raw.chars().count() > 900 {
                bot.send_message(msg.chat.id, "Описание слишком длинное.")
                    .await?;
                return Ok(true);
            }
            if raw == "-" {
                String::new()
            } else {
                raw
            }
        }
        "price" => {
            if raw == "-" {
                String::new()
            } else {
                match crate::money::parse_cents(&raw) {
                    Some(cents) => cents.to_string(),
                    None => {
                        bot.send_message(msg.chat.id, "Цена — число, например 9.90, или «-».")
                            .await?;
                        return Ok(true);
                    }
                }
            }
        }
        // Тип выдачи правится только кнопками (`adm:prod:kind:`): в рукописном
        // слове легко опечататься, и товар перестаёт продаваться.
        _ => return Ok(false),
    };

    match crate::services::admin::update_product_field(&state, prod_id, field, &value).await {
        Ok(()) => {
            bot.send_message(msg.chat.id, format!("{} Поле обновлено.", ce(&SUCCESS)))
                .parse_mode(ParseMode::Html)
                .await?;
        }
        Err(e) => {
            tracing::error!("товар #{prod_id}: поле {field} не обновлено: {e}");
            // Причину пишем админу: «не сохранить» без объяснения отправляет
            // человека править то же поле заново. Текст ошибки — из базы, в нём
            // бывает `<`, поэтому экранируем: иначе Telegram отвергнет всё
            // сообщение, и админ не увидит даже этого.
            bot.send_message(
                msg.chat.id,
                format!("{} Не сохранить изменение: {}", ce(&ALERT), esc(&e)),
            )
            .parse_mode(ParseMode::Html)
            .await?;
        }
    }
    Ok(true)
}

pub async fn cb_admin_prod_delete(
    bot: Bot,
    cb: CallbackQuery,
    state: AppState,
    _settings: Settings,
) -> ResponseResult<()> {
    let tg_id = cb.from.id.0 as i64;
    if !crate::services::support::is_admin(&state, tg_id).await {
        bot.answer_callback_query(cb.id).await?;
        return Ok(());
    }

    let data = cb.data.unwrap_or_default();
    let prod_id: i32 = data
        .strip_prefix("adm:prod:del:")
        .unwrap_or("")
        .parse()
        .unwrap_or(0);

    if let Err(e) = crate::services::admin::delete_product(&state, prod_id).await {
        bot.answer_callback_query(cb.id).await?;
        bot.edit_message_text(cb_chat(&cb.message, cb.from.id), cb_msg(&cb.message))
            .text(format!(
            "<tg-emoji emoji-id=\"5220197908342648622\">⚠️</tg-emoji> Ошибка удаления товара: {}",
            esc(&e.to_string())
        ))
            .parse_mode(ParseMode::Html)
            .reply_markup(kb(vec![vec![btn(&BACK, "Назад", "adm:prods")]]))
            .await?;
        return Ok(());
    }

    bot.edit_message_text(cb_chat(&cb.message, cb.from.id), cb_msg(&cb.message))
        .text("<tg-emoji emoji-id=\"5219899949281453881\">✔️</tg-emoji> Товар удалён.")
        .parse_mode(ParseMode::Html)
        .reply_markup(kb(vec![vec![btn(&BACK, "К товарам", "adm:prods")]]))
        .await?;

    bot.answer_callback_query(cb.id).await?;
    Ok(())
}

// ============================================================
// ВЫБОР КАТЕГОРИИ ПРИ ДОБАВЛЕНИИ ТОВАРА
// ============================================================

pub async fn cb_admin_prod_add_cat(
    bot: Bot,
    cb: CallbackQuery,
    state: AppState,
    _settings: Settings,
) -> ResponseResult<()> {
    let tg_id = cb.from.id.0 as i64;
    if !crate::services::support::is_admin(&state, tg_id).await {
        bot.answer_callback_query(cb.id).await?;
        return Ok(());
    }

    let data = cb.data.unwrap_or_default();
    let cat_id: i32 = data
        .strip_prefix("prod_add_cat:")
        .unwrap_or("")
        .parse()
        .unwrap_or(0);

    crate::services::admin::fsm_set(&state, tg_id, "admin_prod_add_cat_id", &cat_id.to_string())
        .await
        .ok();
    crate::services::admin::fsm_del(
        &state,
        tg_id,
        crate::services::admin::FSM_ADMIN_PROD_ADD_CATEGORY,
    )
    .await
    .ok();
    crate::services::admin::fsm_set(
        &state,
        tg_id,
        crate::services::admin::FSM_ADMIN_PROD_ADD_PRICE,
        "awaiting_price",
    )
    .await
    .ok();

    let cat_title: Option<String> =
        sqlx::query_scalar("SELECT title FROM categories WHERE id = $1")
            .bind(cat_id)
            .fetch_optional(state.db.inner())
            .await
            .ok()
            .flatten();
    let cat_title = cat_title.unwrap_or_else(|| "категорию".to_string());

    bot.edit_message_text(
        cb_chat(&cb.message, cb.from.id),
        cb_msg(&cb.message),
    )
    .text(format!(
        "{} <b>Добавление товара</b>\n\nКатегория: <b>{}</b>\n\nВведи цену товара (например: 99.99):",
        ce(&ADMIN_PRODUCTS),
        esc(&cat_title)
    ))
    .parse_mode(ParseMode::Html)
    .reply_markup(kb(vec![vec![btn(
        &BACK,
        "Отмена",
        "adm:prods",
    )]]))
    .await?;

    bot.answer_callback_query(cb.id).await?;
    Ok(())
}
