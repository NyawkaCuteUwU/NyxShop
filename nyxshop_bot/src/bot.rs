use crate::config::Settings;
use crate::emojis::{ce, ADMIN_CATEGORIES, ADMIN_PRODUCTS, ALERT, BACK, BALANCE, CHECK, SUCCESS};
use crate::html::esc;
use crate::keyboards::{btn, btn_color, kb};
use crate::services::AppState;
use teloxide::{
    dispatching::Dispatcher,
    errors::{ApiError, RequestError},
    prelude::*,
    types::{ButtonStyle, ParseMode},
};
use tracing::{info, warn};

/// Кнопка меню чата, открывающая MiniApp.
///
/// Требуется HTTPS: Telegram не открывает Web App по обычной http-ссылке,
/// и такая кнопка просто не появится.
fn webapp_menu_button(url: &str) -> Option<teloxide::types::MenuButton> {
    use teloxide::types::{MenuButton, WebAppInfo};

    let parsed = reqwest::Url::parse(url).ok()?;
    if parsed.scheme() != "https" {
        return None;
    }

    Some(MenuButton::WebApp {
        text: "Магазин".to_string(),
        web_app: WebAppInfo { url: parsed },
    })
}

/// Убрать теги, оставив их содержимое: для отправки без HTML.
fn strip_emoji_tags(text: &str) -> String {
    crate::html::strip_tags(text)
}

/// Убрать сырую разметку из текста алерта, сохранив нашу.
///
/// Алерты складываются из ответов внешних сервисов и названий из базы: `<` и
/// `&` внутри таких строк Telegram читает как теги и отвечает ошибкой разметки.
/// При этом часть строк уже прошла через `esc` — обычный `esc` ещё раз
/// превратил бы `&lt;` в `&amp;lt;`, и админ вместо знака увидел бы код.
/// `escape_loose` идемпотентен: чинит и то, и другое за один проход.
fn sanitize_alert(text: &str) -> String {
    crate::html::escape_loose(text)
}

pub async fn run(
    state: AppState,
    settings: Settings,
    mut alerts_rx: tokio::sync::mpsc::UnboundedReceiver<String>,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let bot = state.bot.clone();

    // Алерты админам: одна задача, один канал, никаких знаний о вызывающем коде.
    {
        let bot = bot.clone();
        let state = state.clone();
        tokio::spawn(async move {
            while let Some(raw) = alerts_rx.recv().await {
                // Текст алерта пишет код: `<` из названия товара или ответа API
                // иначе ломает разметку, и уведомление не уходит вообще. Если
                // Telegram всё же отверг HTML, уведомление уходит обычным текстом.
                let text = crate::html::fit(&sanitize_alert(&raw));
                for tg_id in crate::services::support::all_admin_tg_ids(&state).await {
                    // Алерты приходят уже с <tg-emoji>, поэтому HTML включён. Если
                    // Telegram отверг разметку, уведомление всё равно уходит —
                    // обычным текстом без тегов.
                    let sent = bot
                        .send_message(ChatId(tg_id), text.clone())
                        .parse_mode(ParseMode::Html)
                        .await
                        .is_ok();
                    if !sent {
                        bot.send_message(ChatId(tg_id), strip_emoji_tags(&text))
                            .await
                            .ok();
                    }
                }
            }
        });
    }

    bot.set_my_commands(vec![
        teloxide::types::BotCommand::new("start", "Открыть магазин"),
        teloxide::types::BotCommand::new("admin", "Админ-панель"),
    ])
    .await
    .ok();

    // Кнопка меню чата ведёт в MiniApp. Ставится сама, а не вручную через
    // BotFather: адрес MiniApp задаётся в WEBAPP_URL, и без этого кнопка
    // вела бы в пустоту или в общий чат бота.
    if let Some(webapp_url) = settings.webapp_url.as_deref() {
        match webapp_menu_button(webapp_url) {
            Some(menu_button) => {
                if bot
                    .set_chat_menu_button()
                    .menu_button(menu_button)
                    .await
                    .is_err()
                {
                    warn!("не удалось поставить кнопку меню MiniApp");
                } else {
                    info!("кнопка меню MiniApp: {webapp_url}");
                }
            }
            None => warn!("WEBAPP_URL некорректен: {webapp_url}"),
        }
    }

    info!("Бот запущен. Поллинг…");

    let handler = dptree::entry()
        .branch(Update::filter_message().endpoint(handle_message))
        .branch(Update::filter_callback_query().endpoint(handle_callback));

    Dispatcher::builder(bot, handler)
        .dependencies(dptree::deps![state.clone(), settings.clone()])
        .build()
        .dispatch()
        .await;

    Ok(())
}

async fn handle_message(
    bot: Bot,
    msg: Message,
    state: AppState,
    settings: Settings,
) -> ResponseResult<()> {
    // В режиме переписки сюда отдаём только НЕтекстовый контент: фото, голос,
    // файл. У анкет, сумм и промокодов текст всегда есть, и перехватывать их
    // чату нельзя — иначе ответ «12» из анкеты уходил в переписку, а анкета
    // оставалась висеть на первом шаге.
    {
        let from_id = msg.from.as_ref().map(|u| u.id.0 as i64).unwrap_or(0);
        if msg.text().is_none() && crate::handlers::chat::is_active(&state, from_id).await {
            crate::handlers::chat::msg_text(bot, msg, state).await?;
            return Ok(());
        }
    }

    // Документы приходят на том же апдейте message, поэтому разбираем их до ветки
    // с текстом: у документа текста нет, и дальше он просто игнорировался.
    if msg.document().is_some() {
        return crate::handlers::upload::msg_document(bot, msg, state, settings).await;
    }

    if let Some(text) = msg.text() {
        // Команда — первое слово без упоминания бота: Telegram присылает
        // `/start@nyxshop_bot` и `/cancel ` с хвостом, и точное сравнение с
        // "/start" такие сообщения теряло.
        let command = text
            .split_whitespace()
            .next()
            .unwrap_or("")
            .split('@')
            .next()
            .unwrap_or("");

        if command == "/start" {
            crate::handlers::start::cmd_start(bot, msg, state, settings).await?;
        } else if command == "/cancel" || command == "/stop" {
            // Пустое сообщение Telegram не принимает, поэтому текст обязан быть.
            let tg_id = msg.from.as_ref().map(|u| u.id.0 as i64).unwrap_or(0);
            crate::services::admin::fsm_clear_all(&state, tg_id)
                .await
                .ok();
            let is_executor = crate::services::profile::get_user_by_tg_id(&state, tg_id)
                .await
                .ok()
                .flatten()
                .map(|u| u.is_executor)
                .unwrap_or(false);
            bot.send_message(msg.chat.id, "Отменил. Выбери, что нужно:")
                .reply_markup(crate::keyboards::main_menu(
                    crate::services::support::is_admin(&state, tg_id).await,
                    is_executor,
                    crate::services::settings::flag(&state, "support_enabled").await,
                ))
                .await?;
        } else if command == "/admin" {
            crate::handlers::admin::cmd_admin(bot, msg, state, settings).await?;
        } else {
            // Одиночные ввод-режимы идут первыми: они ждут ровно одно сообщение
            // и сами его закрывают. Режим переписки — фоновый, он разбирает
            // текст в самом конце, иначе ответ из анкеты («12») съедался чатом.
            if crate::handlers::arbitration::msg_fsm(bot.clone(), msg.clone(), state.clone()).await
            {
                return Ok(());
            }
            if crate::handlers::executors::msg_executor_flow(
                bot.clone(),
                msg.clone(),
                state.clone(),
            )
            .await?
            {
                return Ok(());
            }
            if crate::handlers::catalog::msg_search(bot.clone(), msg.clone(), state.clone()).await?
            {
                return Ok(());
            }
            // Промокод и значения настроек админ тоже вводит текстом.
            if crate::handlers::admin::msg_prod_field(
                bot.clone(),
                msg.clone(),
                state.clone(),
                settings.clone(),
            )
            .await?
            {
                return Ok(());
            }
            if crate::handlers::admin_ops::msg_text(
                bot.clone(),
                msg.clone(),
                state.clone(),
                settings.clone(),
            )
            .await?
            {
                return Ok(());
            }

            // Ввод промокода: работает для любого покупателя, поэтому проверяем
            // его до админских состояний.
            let tg_id = msg.from.as_ref().map(|u| u.id.0 as i64).unwrap_or(0);
            let pending_promo = crate::services::admin::fsm_get(
                &state,
                tg_id,
                crate::handlers::catalog::PROMO_INPUT,
            )
            .await
            .ok()
            .flatten();

            if let Some(product_raw) = pending_promo {
                crate::services::admin::fsm_del(
                    &state,
                    tg_id,
                    crate::handlers::catalog::PROMO_INPUT,
                )
                .await
                .ok();

                let product_id: i32 = product_raw.parse().unwrap_or(0);
                let code = text.trim().to_uppercase();

                match state.get_product(product_id).await.ok().flatten() {
                    Some(product) => {
                        let found = crate::services::promo::find_active(
                            &state,
                            &code,
                            product_id,
                            product.category_id,
                        )
                        .await;

                        match found {
                            Ok(Some(promo)) => {
                                // Показываем правило скидки, а не сумму: итог
                                // считается от цены заказа с оптовыми ступенями,
                                // и «скидка 3.00» за один товар оказалось бы
                                // неправдой при покупке пяти.
                                let note = match promo.discount_type.as_str() {
                                    "percent" => format!(
                                        "скидка {}",
                                        crate::money::format_percent(promo.discount_value)
                                    ),
                                    _ => format!(
                                        "скидка {} USDT",
                                        crate::money::format_cents(promo.discount_value)
                                    ),
                                };
                                crate::services::admin::fsm_set(
                                    &state,
                                    tg_id,
                                    crate::handlers::catalog::PROMO_APPLIED,
                                    &format!("{product_id}:{code}"),
                                )
                                .await
                                .ok();

                                bot.send_message(
                                    msg.chat.id,
                                    format!(
                                        "{} Промокод <code>{}</code> принят — {}. Считаем при оформлении заказа.",
                                        crate::emojis::ce(&crate::emojis::SUCCESS),
                                        crate::html::esc(code.trim()),
                                        crate::html::esc(&note),
                                    ),
                                )
                                .parse_mode(ParseMode::Html)
                                .await?;
                            }
                            Ok(None) => {
                                bot.send_message(
                                    msg.chat.id,
                                    format!(
                                        "{} Промокод не подошёл. Можно купить без скидки.",
                                        crate::emojis::ce(&crate::emojis::ALERT)
                                    ),
                                )
                                .parse_mode(ParseMode::Html)
                                .await?;
                            }
                            Err(e) => {
                                warn!("промокод не проверился: {e}");
                            }
                        }
                    }
                    None => {
                        bot.send_message(msg.chat.id, "Товар не найден.").await?;
                    }
                }
                return Ok(());
            }

            // FSM: админ
            if let Some(tg_id) = msg.from.as_ref().map(|u| u.id.0 as i64) {
                if crate::services::support::is_admin(&state, tg_id).await {
                    // 1) Баланс пользователя: по Telegram ID показываем баланс
                    //    и предлагаем начислить или списать.
                    let fsm_state = crate::services::admin::fsm_get(
                        &state,
                        tg_id,
                        crate::services::admin::FSM_ADMIN_BALANCE_LOOKUP,
                    )
                    .await
                    .ok()
                    .flatten();
                    if let Some(step) = fsm_state {
                        if step == "awaiting_tg_id" {
                            crate::services::admin::fsm_del(
                                &state,
                                tg_id,
                                crate::services::admin::FSM_ADMIN_BALANCE_LOOKUP,
                            )
                            .await
                            .ok();
                            let target_tg_id: i64 = text.trim().parse().unwrap_or(0);
                            if target_tg_id == 0 {
                                bot.send_message(
                                    msg.chat.id,
                                    format!("{} Неверный Telegram ID.", ce(&ALERT)),
                                )
                                .parse_mode(ParseMode::Html)
                                .reply_markup(kb(vec![vec![btn(&BACK, "В админку", "adm:menu")]]))
                                .await?;
                                return Ok(());
                            }

                            match crate::services::balance::get_balance_by_tg_id(
                                &state,
                                target_tg_id,
                            )
                            .await
                            {
                                Some((buyer, executor)) => {
                                    bot.send_message(msg.chat.id, format!(
                                        "{} <b>Баланс {target_tg_id}</b>\n\nПокупатель: {} USDT\nИсполнитель: {} USDT",
                                        ce(&BALANCE),
                                        crate::money::format_cents(buyer),
                                        crate::money::format_cents(executor)
                                    ))
                                    .parse_mode(ParseMode::Html)
                                    .reply_markup(kb(vec![
                                        vec![btn_color(&SUCCESS, ButtonStyle::Success, "Начислить", &format!("adm:balance:credit:{target_tg_id}"))],
                                        vec![btn_color(&ALERT, ButtonStyle::Danger, "Списать", &format!("adm:balance:debit:{target_tg_id}"))],
                                        vec![btn(&BACK, "В админку", "adm:menu")],
                                    ]))
                                    .await?;
                                }
                                None => {
                                    bot.send_message(
                                        msg.chat.id,
                                        format!(
                                            "{} Пользователь с ID {target_tg_id} не найден.",
                                            ce(&ALERT)
                                        ),
                                    )
                                    .parse_mode(ParseMode::Html)
                                    .reply_markup(kb(vec![vec![btn(
                                        &BACK,
                                        "В админку",
                                        "adm:menu",
                                    )]]))
                                    .await?;
                                }
                            }
                            return Ok(());
                        }
                    }

                    // 1б) Сумма начисления или списания.
                    let fsm_state = crate::services::admin::fsm_get(
                        &state,
                        tg_id,
                        crate::services::admin::FSM_ADMIN_BALANCE_AMOUNT,
                    )
                    .await
                    .ok()
                    .flatten();
                    if let Some(step) = fsm_state {
                        crate::services::admin::fsm_del(
                            &state,
                            tg_id,
                            crate::services::admin::FSM_ADMIN_BALANCE_AMOUNT,
                        )
                        .await
                        .ok();
                        let mut parts = step.split(':');
                        let action = parts.next().unwrap_or("credit").to_string();
                        let target_tg_id: i64 = parts.next().unwrap_or("0").parse().unwrap_or(0);
                        let amount = crate::money::parse_cents(text.trim()).unwrap_or(0);

                        if target_tg_id == 0 || amount <= 0 {
                            bot.send_message(
                                msg.chat.id,
                                format!("{} Нужна положительная сумма в USDT.", ce(&ALERT)),
                            )
                            .parse_mode(ParseMode::Html)
                            .reply_markup(kb(vec![vec![btn(&BACK, "В админку", "adm:menu")]]))
                            .await?;
                            return Ok(());
                        }

                        let result = crate::services::admin::adjust_user_balance(
                            &state,
                            target_tg_id,
                            amount,
                            &action,
                            tg_id,
                        )
                        .await;

                        match result {
                            Ok(balance) => {
                                let verb = if action == "debit" {
                                    "Списал"
                                } else {
                                    "Начислил"
                                };
                                bot.send_message(
                                    msg.chat.id,
                                    format!(
                                        "{} {verb} {} USDT. Баланс покупателя: {} USDT",
                                        ce(&SUCCESS),
                                        crate::money::format_cents(amount),
                                        crate::money::format_cents(balance)
                                    ),
                                )
                                .parse_mode(ParseMode::Html)
                                .reply_markup(kb(vec![vec![btn(&BACK, "В админку", "adm:menu")]]))
                                .await?;
                            }
                            Err(e) => {
                                bot.send_message(
                                    msg.chat.id,
                                    format!(
                                        "{} Не получилось: {}",
                                        ce(&ALERT),
                                        esc(&e.to_string())
                                    ),
                                )
                                .parse_mode(ParseMode::Html)
                                .reply_markup(kb(vec![vec![btn(&BACK, "В админку", "adm:menu")]]))
                                .await?;
                            }
                        }
                        return Ok(());
                    }

                    // 2) Категория — шаг 1: название
                    let fsm_state = crate::services::admin::fsm_get(
                        &state,
                        tg_id,
                        crate::services::admin::FSM_ADMIN_CAT_ADD_TITLE,
                    )
                    .await
                    .ok()
                    .flatten();
                    if fsm_state.is_some() {
                        crate::services::admin::fsm_del(
                            &state,
                            tg_id,
                            crate::services::admin::FSM_ADMIN_CAT_ADD_TITLE,
                        )
                        .await
                        .ok();
                        crate::services::admin::fsm_set(
                            &state,
                            tg_id,
                            crate::services::admin::FSM_ADMIN_CAT_ADD_DESC,
                            "awaiting_desc",
                        )
                        .await
                        .ok();
                        crate::services::admin::fsm_set(
                            &state,
                            tg_id,
                            "admin_cat_add_title_val",
                            text.trim(),
                        )
                        .await
                        .ok();
                        bot.send_message(msg.chat.id, format!(
                            "{} <b>Добавление категории</b>\n\nВведи описание категории (или «-» для пропуска):",
                            ce(&ADMIN_CATEGORIES)
                        ))
                        .parse_mode(ParseMode::Html)
                        .reply_markup(kb(vec![vec![btn(
                            &BACK,
                            "Отмена",
                            "adm:cats",
                        )]]))
                        .await?;
                        return Ok(());
                    }

                    // 3) Категория — описание, и сразу создаём.
                    // Тип у категории не спрашиваем: тип выдачи — свойство товара.
                    let fsm_state = crate::services::admin::fsm_get(
                        &state,
                        tg_id,
                        crate::services::admin::FSM_ADMIN_CAT_ADD_DESC,
                    )
                    .await
                    .ok()
                    .flatten();
                    if fsm_state.is_some() {
                        crate::services::admin::fsm_del(
                            &state,
                            tg_id,
                            crate::services::admin::FSM_ADMIN_CAT_ADD_DESC,
                        )
                        .await
                        .ok();
                        let title_val: String = crate::services::admin::fsm_get(
                            &state,
                            tg_id,
                            "admin_cat_add_title_val",
                        )
                        .await
                        .ok()
                        .flatten()
                        .unwrap_or_default();
                        let desc_opt = if text.trim() == "-" {
                            None
                        } else {
                            Some(text.trim().to_string())
                        };
                        crate::services::admin::fsm_del(&state, tg_id, "admin_cat_add_title_val")
                            .await
                            .ok();

                        match crate::services::admin::create_category(
                            &state,
                            &title_val,
                            desc_opt.as_deref(),
                            "files",
                        )
                        .await
                        {
                            Ok(_) => {
                                bot.send_message(
                                    msg.chat.id,
                                    format!("{} Категория «{}» создана.", ce(&SUCCESS), title_val),
                                )
                                .parse_mode(ParseMode::Html)
                                .reply_markup(kb(vec![vec![btn(
                                    &ADMIN_CATEGORIES,
                                    "К категориям",
                                    "adm:cats",
                                )]]))
                                .await?;
                            }
                            Err(e) => {
                                bot.send_message(
                                    msg.chat.id,
                                    format!("{} Не создал: {}", ce(&ALERT), esc(&e.to_string())),
                                )
                                .parse_mode(ParseMode::Html)
                                .reply_markup(kb(vec![vec![btn(&BACK, "В админку", "adm:menu")]]))
                                .await?;
                            }
                        }
                        return Ok(());
                    }

                    // 5) Редактирование категории — название
                    let fsm_state = crate::services::admin::fsm_get(
                        &state,
                        tg_id,
                        crate::services::admin::FSM_ADMIN_CAT_EDIT_TITLE,
                    )
                    .await
                    .ok()
                    .flatten();
                    if fsm_state.is_some() {
                        let cat_id_str: String =
                            crate::services::admin::fsm_get(&state, tg_id, "admin_cat_edit_id")
                                .await
                                .ok()
                                .flatten()
                                .unwrap_or_default();
                        let _cat_id: i32 = cat_id_str.parse().unwrap_or(0);
                        crate::services::admin::fsm_del(
                            &state,
                            tg_id,
                            crate::services::admin::FSM_ADMIN_CAT_EDIT_TITLE,
                        )
                        .await
                        .ok();
                        crate::services::admin::fsm_set(
                            &state,
                            tg_id,
                            crate::services::admin::FSM_ADMIN_CAT_EDIT_DESC,
                            "awaiting_desc",
                        )
                        .await
                        .ok();
                        crate::services::admin::fsm_set(
                            &state,
                            tg_id,
                            "admin_cat_edit_title_val",
                            text.trim(),
                        )
                        .await
                        .ok();
                        bot.send_message(msg.chat.id, format!(
                            "{} <b>Редактирование категории</b>\n\nВведи новое описание (или «-» для пропуска):",
                            ce(&ADMIN_CATEGORIES)
                        ))
                        .parse_mode(ParseMode::Html)
                        .reply_markup(kb(vec![vec![btn(
                            &BACK,
                            "Отмена",
                            "adm:cats",
                        )]]))
                        .await?;
                        return Ok(());
                    }

                    // 6) Редактирование категории — описание и сохранение
                    let fsm_state = crate::services::admin::fsm_get(
                        &state,
                        tg_id,
                        crate::services::admin::FSM_ADMIN_CAT_EDIT_DESC,
                    )
                    .await
                    .ok()
                    .flatten();
                    if fsm_state.is_some() {
                        let desc = if text.trim() == "-" {
                            None
                        } else {
                            Some(text.trim().to_string())
                        };
                        let cat_id_str: String =
                            crate::services::admin::fsm_get(&state, tg_id, "admin_cat_edit_id")
                                .await
                                .ok()
                                .flatten()
                                .unwrap_or_default();
                        let cat_id: i32 = cat_id_str.parse().unwrap_or(0);
                        let title_val: String = crate::services::admin::fsm_get(
                            &state,
                            tg_id,
                            "admin_cat_edit_title_val",
                        )
                        .await
                        .ok()
                        .flatten()
                        .unwrap_or_default();
                        crate::services::admin::fsm_del(
                            &state,
                            tg_id,
                            crate::services::admin::FSM_ADMIN_CAT_EDIT_DESC,
                        )
                        .await
                        .ok();
                        crate::services::admin::fsm_del(&state, tg_id, "admin_cat_edit_id")
                            .await
                            .ok();
                        crate::services::admin::fsm_del(&state, tg_id, "admin_cat_edit_title_val")
                            .await
                            .ok();

                        let current_type: Option<String> =
                            sqlx::query_scalar("SELECT cat_type FROM categories WHERE id = $1")
                                .bind(cat_id)
                                .fetch_optional(state.db.inner())
                                .await
                                .ok()
                                .flatten();

                        if let Err(e) = crate::services::admin::update_category(
                            &state,
                            cat_id,
                            &title_val,
                            desc.as_deref(),
                            current_type.as_deref().unwrap_or("files"),
                        )
                        .await
                        {
                            bot.send_message(msg.chat.id, format!("<tg-emoji emoji-id=\"5220197908342648622\">⚠️</tg-emoji> Ошибка: {e}")).parse_mode(ParseMode::Html)
                                .reply_markup(kb(vec![vec![btn(
                                    &BACK,
                                    "Назад",
                                    "adm:cats",
                                )]]))
                                .await?;
                            return Ok(());
                        }

                        bot.send_message(msg.chat.id, "<tg-emoji emoji-id=\"5219899949281453881\">✔️</tg-emoji> Категория обновлена.")
                            .parse_mode(ParseMode::Html)
                            .reply_markup(kb(vec![vec![btn(
                                &BACK,
                                "К категориям",
                                "adm:cats",
                            )]]))
                            .await?;
                        return Ok(());
                    }

                    // 7) Товар — шаг 1: название
                    let fsm_state = crate::services::admin::fsm_get(
                        &state,
                        tg_id,
                        crate::services::admin::FSM_ADMIN_PROD_ADD_TITLE,
                    )
                    .await
                    .ok()
                    .flatten();
                    if fsm_state.is_some() {
                        crate::services::admin::fsm_del(
                            &state,
                            tg_id,
                            crate::services::admin::FSM_ADMIN_PROD_ADD_TITLE,
                        )
                        .await
                        .ok();
                        crate::services::admin::fsm_set(
                            &state,
                            tg_id,
                            crate::services::admin::FSM_ADMIN_PROD_ADD_DESC,
                            "awaiting_desc",
                        )
                        .await
                        .ok();
                        crate::services::admin::fsm_set(
                            &state,
                            tg_id,
                            "admin_prod_add_title_val",
                            text.trim(),
                        )
                        .await
                        .ok();
                        bot.send_message(msg.chat.id, format!(
                            "{} <b>Добавление товара</b>\n\nВведи описание товара (или «-» для пропуска):",
                            ce(&ADMIN_PRODUCTS)
                        ))
                        .parse_mode(ParseMode::Html)
                        .reply_markup(kb(vec![vec![btn(
                            &BACK,
                            "Отмена",
                            "adm:prods",
                        )]]))
                        .await?;
                        return Ok(());
                    }

                    // 8) Товар — шаг 2: описание -> выбор категории
                    let fsm_state = crate::services::admin::fsm_get(
                        &state,
                        tg_id,
                        crate::services::admin::FSM_ADMIN_PROD_ADD_DESC,
                    )
                    .await
                    .ok()
                    .flatten();
                    if fsm_state.is_some() {
                        let desc = if text.trim() == "-" {
                            None
                        } else {
                            Some(text.trim().to_string())
                        };
                        crate::services::admin::fsm_del(
                            &state,
                            tg_id,
                            crate::services::admin::FSM_ADMIN_PROD_ADD_DESC,
                        )
                        .await
                        .ok();
                        crate::services::admin::fsm_set(
                            &state,
                            tg_id,
                            crate::services::admin::FSM_ADMIN_PROD_ADD_CATEGORY,
                            "awaiting_category",
                        )
                        .await
                        .ok();
                        crate::services::admin::fsm_set(
                            &state,
                            tg_id,
                            "admin_prod_add_desc_val",
                            &desc.unwrap_or_default(),
                        )
                        .await
                        .ok();

                        let categories = state.get_categories().await.unwrap_or_default();
                        if categories.is_empty() {
                            bot.send_message(msg.chat.id, "<tg-emoji emoji-id=\"5220197908342648622\">⚠️</tg-emoji> Нет категорий — сначала создай категорию.").parse_mode(ParseMode::Html)
                                .reply_markup(kb(vec![vec![btn(
                                    &BACK,
                                    "Отмена",
                                    "adm:prods",
                                )]]))
                                .await?;
                            return Ok(());
                        }

                        let mut rows: Vec<Vec<teloxide::types::InlineKeyboardButton>> = categories
                            .iter()
                            .map(|c| {
                                vec![crate::keyboards::btn(
                                    &crate::emojis::ADMIN_CATEGORIES,
                                    &c.title,
                                    &format!("prod_add_cat:{}", c.id),
                                )]
                            })
                            .collect();
                        rows.push(vec![crate::keyboards::btn(&BACK, "Отмена", "adm:prods")]);
                        bot.send_message(
                            msg.chat.id,
                            format!(
                                "{} <b>Добавление товара</b>\n\nВыбери категорию товара:",
                                ce(&ADMIN_PRODUCTS)
                            ),
                        )
                        .parse_mode(ParseMode::Html)
                        .reply_markup(crate::keyboards::kb(rows))
                        .await?;
                        return Ok(());
                    }

                    // 9) Товар — шаг 3: цена
                    let fsm_state = crate::services::admin::fsm_get(
                        &state,
                        tg_id,
                        crate::services::admin::FSM_ADMIN_PROD_ADD_PRICE,
                    )
                    .await
                    .ok()
                    .flatten();
                    if fsm_state.is_some() {
                        if crate::money::parse_cents(text.trim()).is_none() {
                            bot.send_message(msg.chat.id, "<tg-emoji emoji-id=\"5220197908342648622\">⚠️</tg-emoji> Неверная цена. Введи число (например: 99.99):")
                                    .parse_mode(ParseMode::Html)
                                    .reply_markup(kb(vec![vec![btn(
                                        &BACK,
                                        "Отмена",
                                        "adm:prods",
                                    )]]))
                                    .await?;
                            return Ok(());
                        }
                        crate::services::admin::fsm_del(
                            &state,
                            tg_id,
                            crate::services::admin::FSM_ADMIN_PROD_ADD_PRICE,
                        )
                        .await
                        .ok();
                        crate::services::admin::fsm_set(
                            &state,
                            tg_id,
                            crate::services::admin::FSM_ADMIN_PROD_ADD_KIND,
                            "awaiting_kind",
                        )
                        .await
                        .ok();
                        // В FSM кладём исходный ввод, а не центовое число: иначе при
                        // повторном разборе масштаб применится дважды.
                        crate::services::admin::fsm_set(
                            &state,
                            tg_id,
                            "admin_prod_add_price_val",
                            text.trim(),
                        )
                        .await
                        .ok();
                        bot.send_message(msg.chat.id, format!(
                            "{} <b>Добавление товара</b>\n\nТип товара:\n• {} — файлы аккаунтов со склада, с гарантией\n• {} — любой файл со склада (ссылки, ключи, тексты)\n• {} — работу выполняет исполнитель\n• {} — номер для смены через SMS\n\nНапиши одно из этих слов: acc, other, semi, phone.",
                            ce(&ADMIN_PRODUCTS),
                            crate::models::Delivery::Acc.label(),
                            crate::models::Delivery::Other.label(),
                            crate::models::Delivery::Semi.label(),
                            crate::models::Delivery::Phone.label(),
                        ))
                        .parse_mode(ParseMode::Html)
                        .reply_markup(kb(vec![vec![btn(
                            &BACK,
                            "Отмена",
                            "adm:prods",
                        )]]))
                        .await?;
                        return Ok(());
                    }

                    // 10) Товар — шаг 4: тип и создание
                    let fsm_state = crate::services::admin::fsm_get(
                        &state,
                        tg_id,
                        crate::services::admin::FSM_ADMIN_PROD_ADD_KIND,
                    )
                    .await
                    .ok()
                    .flatten();
                    if fsm_state.is_some() {
                        // Тип проверяем до создания: товар с неизвестным kind
                        // висел бы в каталоге без рабочей кнопки покупки, и
                        // заметил бы это только покупатель.
                        let kind = match crate::models::Delivery::parse(text.trim()) {
                            Some(d) => d.as_str().to_string(),
                            None => {
                                bot.send_message(
                                    msg.chat.id,
                                    "Тип: acc, other, semi или phone. Попробуй ещё раз.",
                                )
                                .await?;
                                return Ok(());
                            }
                        };
                        let title_val: String = crate::services::admin::fsm_get(
                            &state,
                            tg_id,
                            "admin_prod_add_title_val",
                        )
                        .await
                        .ok()
                        .flatten()
                        .unwrap_or_default();
                        let desc_val: String = crate::services::admin::fsm_get(
                            &state,
                            tg_id,
                            "admin_prod_add_desc_val",
                        )
                        .await
                        .ok()
                        .flatten()
                        .unwrap_or_default();
                        let price_val: String = crate::services::admin::fsm_get(
                            &state,
                            tg_id,
                            "admin_prod_add_price_val",
                        )
                        .await
                        .ok()
                        .flatten()
                        .unwrap_or_default();
                        let cat_id: i32 =
                            crate::services::admin::fsm_get(&state, tg_id, "admin_prod_add_cat_id")
                                .await
                                .ok()
                                .flatten()
                                .unwrap_or("0".to_string())
                                .parse()
                                .unwrap_or(0);
                        let desc_opt = if desc_val.is_empty() {
                            None
                        } else {
                            Some(desc_val)
                        };
                        let price_opt = if price_val.is_empty() {
                            None
                        } else {
                            crate::money::parse_cents(&price_val)
                        };

                        crate::services::admin::fsm_del(
                            &state,
                            tg_id,
                            crate::services::admin::FSM_ADMIN_PROD_ADD_KIND,
                        )
                        .await
                        .ok();
                        crate::services::admin::fsm_del(&state, tg_id, "admin_prod_add_title_val")
                            .await
                            .ok();
                        crate::services::admin::fsm_del(&state, tg_id, "admin_prod_add_desc_val")
                            .await
                            .ok();
                        crate::services::admin::fsm_del(&state, tg_id, "admin_prod_add_price_val")
                            .await
                            .ok();
                        crate::services::admin::fsm_del(&state, tg_id, "admin_prod_add_cat_id")
                            .await
                            .ok();

                        match crate::services::admin::create_product(
                            &state,
                            cat_id,
                            &title_val,
                            desc_opt.as_deref(),
                            price_opt,
                            &kind,
                        )
                        .await
                        {
                            Ok(_) => {
                                bot.send_message(
                                    msg.chat.id,
                                    format!("{} Товар создан.", ce(&CHECK)),
                                )
                                .parse_mode(ParseMode::Html)
                                .reply_markup(kb(vec![vec![btn(&BACK, "К товарам", "adm:prods")]]))
                                .await?;
                            }
                            Err(e) => {
                                bot.send_message(msg.chat.id, format!("<tg-emoji emoji-id=\"5220197908342648622\">⚠️</tg-emoji> Ошибка: {e}")).parse_mode(ParseMode::Html)
                                    .reply_markup(kb(vec![vec![btn(
                                        &BACK,
                                        "Назад",
                                        "adm:prods",
                                    )]]))
                                    .await?;
                            }
                        }
                        return Ok(());
                    }
                }
            }
            // Пользователь ждёт сумму пополнения — разбираем текст как сумму.
            // Во всех остальных случаях обычный текст не значит ничего: отвечаем
            // подсказкой, а не молчим.
            let tg_id = msg.from.as_ref().map(|u| u.id.0 as i64).unwrap_or(0);

            // Пользователь вводит количество вручную.
            let pending_product = crate::services::admin::fsm_get(
                &state,
                tg_id,
                crate::handlers::catalog::AWAIT_BUY_QUANTITY,
            )
            .await
            .ok()
            .flatten();

            if let Some(raw_product) = pending_product {
                crate::services::admin::fsm_del(
                    &state,
                    tg_id,
                    crate::handlers::catalog::AWAIT_BUY_QUANTITY,
                )
                .await
                .ok();

                let product_id: i32 = raw_product.parse().unwrap_or(0);
                let quantity: i32 = text.trim().parse().unwrap_or(0);

                // Верхняя граница зависит от типа: со склада больше, чем лежит,
                // не взять, а полуавтоматику выдаёт исполнитель — у неё склада
                // нет вовсе, и «от 1 до 0» для неё было бы тупиком.
                let product = state
                    .get_product(product_id)
                    .await
                    .unwrap_or_default()
                    .filter(|p| p.is_active);

                let max = match &product {
                    Some(p) if p.delivery().is_some_and(|d| d.is_stock()) => state
                        .available_count(product_id)
                        .await
                        .unwrap_or(0)
                        .min(crate::services::orders::MAX_QUANTITY as i64),
                    Some(_) => crate::services::orders::MAX_QUANTITY as i64,
                    None => 0,
                };

                if product.is_none() || quantity < 1 || quantity as i64 > max {
                    bot.send_message(
                        msg.chat.id,
                        if product.is_none() {
                            "Этот товар больше не продаётся. Выбери другой.".to_string()
                        } else {
                            format!("Нужно от 1 до {max} шт. Напиши число ещё раз.")
                        },
                    )
                    .await?;
                    return Ok(());
                }

                let user = crate::services::profile::upsert_user(
                    &state,
                    tg_id,
                    msg.from.as_ref().and_then(|u| u.username.clone()),
                    msg.from.as_ref().map(|u| u.first_name.clone()),
                    msg.from.as_ref().and_then(|u| u.last_name.clone()),
                )
                .await
                .unwrap_or(0);

                let promo =
                    crate::handlers::catalog::applied_promo(&state, tg_id, product_id).await;
                match crate::handlers::catalog::start_purchase(
                    &state, user, product_id, quantity, promo,
                )
                .await
                {
                    Ok((order_id, price, pay_url)) => {
                        crate::handlers::catalog::show_payment(
                            bot,
                            &state,
                            user,
                            msg.chat.id,
                            msg.id,
                            order_id,
                            price,
                            Some(&pay_url),
                        )
                        .await
                        .ok();
                    }
                    Err(e) => {
                        bot.send_message(msg.chat.id, e).await?;
                    }
                }
                return Ok(());
            }

            let awaiting_amount = crate::services::admin::fsm_get(
                &state,
                tg_id,
                crate::handlers::balance::AWAIT_DEPOSIT_AMOUNT,
            )
            .await
            .ok()
            .flatten()
            .is_some();

            if awaiting_amount {
                crate::services::admin::fsm_del(
                    &state,
                    tg_id,
                    crate::handlers::balance::AWAIT_DEPOSIT_AMOUNT,
                )
                .await
                .ok();
                crate::handlers::balance::msg_deposit_amount(bot, msg, state).await?;
            } else if crate::handlers::chat::msg_text(bot.clone(), msg.clone(), state.clone())
                .await?
            {
                // Текст относился к переписке по заказу или к обращению в поддержку.
            } else {
                crate::handlers::common::msg_text(bot, msg).await?;
            }
        }
    }
    Ok(())
}

/// Обработчик колбэка с гарантией ответа.
///
/// Ответ на callback Telegram ждёт, иначе спиннер на кнопке крутится до
/// устаревания самой заявки, и бот выглядит зависшим для всех, кто её тронул.
async fn handle_callback(
    bot: Bot,
    cb: CallbackQuery,
    state: AppState,
    settings: Settings,
) -> ResponseResult<()> {
    let cb_id = cb.id.clone();
    let outcome = route_callback(bot.clone(), cb, state, settings).await;

    let Err(error) = outcome else {
        return Ok(());
    };

    if is_not_modified(&error) {
        // Повторный тап по той же кнопке: новый экран совпал со старым. Штатная
        // ситуация, показывать её человеку нельзя.
        bot.answer_callback_query(cb_id).await.ok();
        return Ok(());
    }

    warn!("колбэк не отработал: {error}");
    bot.answer_callback_query(cb_id).await.ok();
    Err(error)
}

/// «Message is not modified» в любом виде, которым он приходит: собственным
/// вариантом teloxide или текстом ответа Telegram.
fn is_not_modified(error: &RequestError) -> bool {
    match error {
        RequestError::Api(ApiError::MessageNotModified) => true,
        // Telegram иногда отдаёт ту же ошибку другой формулировкой.
        RequestError::Api(inner) => inner.to_string().to_lowercase().contains("not modified"),
        _ => false,
    }
}

async fn route_callback(
    bot: Bot,
    cb: CallbackQuery,
    state: AppState,
    settings: Settings,
) -> ResponseResult<()> {
    let data = cb.data.clone().unwrap_or_default();

    match data.as_str() {
        "menu" => crate::handlers::start::cb_menu(bot, cb, state, settings).await,
        "rules" => crate::handlers::start::cb_rules(bot, cb, state).await,
        "stats" => crate::handlers::start::cb_stats(bot, cb, state).await,
        "privacy" => crate::handlers::start::cb_privacy(bot, cb, state).await,
        "support:start" => crate::handlers::chat::cb_support_open(bot, cb, state).await,
        "executor:apply" => crate::handlers::executors::cb_exec_apply(bot, cb, state).await,
        "profile" | "exec:profile" => crate::handlers::start::cb_profile(bot, cb, state).await,
        "hits" => crate::handlers::catalog::cb_hits(bot, cb, state).await,

        s if s == "catalog:root" || s.starts_with("catalog:root:") => {
            crate::handlers::catalog::cb_catalog_root(bot, cb, state).await
        }
        s if s.starts_with("catalog:cat:") => {
            crate::handlers::catalog::cb_catalog_cat(bot, cb, state).await
        }
        "catalog:search" => crate::handlers::catalog::cb_catalog_search(bot, cb, state).await,
        s if s.starts_with("catalog:prod:") => {
            crate::handlers::catalog::cb_product(bot, cb, state).await
        }
        s if s.starts_with("notify:subscribe:") => {
            crate::handlers::catalog::cb_notify_subscribe(bot, cb, state).await
        }
        s if s.starts_with("notify:unsubscribe:") => {
            crate::handlers::catalog::cb_notify_unsubscribe(bot, cb, state).await
        }
        s if s.starts_with("promo:start:") => {
            crate::handlers::catalog::cb_promo_start(bot, cb, state).await
        }
        s if s.starts_with("buy:qty:") => {
            crate::handlers::catalog::cb_buy_qty(bot, cb, state).await
        }
        s if s.starts_with("buy:custom:") => {
            crate::handlers::catalog::cb_buy_custom(bot, cb, state).await
        }
        s if s.starts_with("buy:confirm:") => {
            crate::handlers::catalog::cb_buy_confirm(bot, cb, state).await
        }
        s if s.starts_with("buy:semi:") => {
            crate::handlers::catalog::cb_buy_semi(bot, cb, state).await
        }

        s if s.starts_with("orders:list") || s == "orders:list:0" => {
            crate::handlers::orders::cb_orders_list(bot, cb, state).await
        }
        s if s.starts_with("order:view:") => {
            crate::handlers::orders::cb_order_view(bot, cb, state).await
        }
        s if s.starts_with("order:resend:") => {
            crate::handlers::orders::cb_resend_files(bot, cb, state).await
        }
        s if s.starts_with("repeat:") => {
            crate::handlers::orders::cb_repeat_order(bot, cb, state).await
        }
        s if s.starts_with("cancel:request:") => {
            crate::handlers::executors::cb_cancel_request(bot, cb, state).await
        }
        s if s.starts_with("cancel:accept:") => {
            crate::handlers::executors::cb_cancel_accept(bot, cb, state).await
        }
        s if s.starts_with("cancel:decline:") => {
            crate::handlers::executors::cb_cancel_decline(bot, cb, state).await
        }
        s if s.starts_with("confirm:done:") => {
            crate::handlers::executors::exec_confirm_done(bot, cb, state).await
        }
        s if s.starts_with("support:order:") => {
            crate::handlers::chat::cb_support_open(bot, cb, state).await
        }
        s if s.starts_with("pay:balance:") => {
            crate::handlers::catalog::cb_pay_balance(bot, cb, state.clone()).await
        }
        s if s.starts_with("pay:cancel:") => {
            crate::handlers::catalog::cb_pay_cancel(bot, cb, state.clone()).await
        }

        // Переписка по заказу и обращения в поддержку (ТЗ 7.6, 7.8)
        s if s.starts_with("chat:open:") => {
            crate::handlers::chat::cb_chat_open(bot, cb, state).await
        }
        s if s.starts_with("chat:send:") => {
            crate::handlers::chat::cb_chat_send(bot, cb, state).await
        }
        "chat:close" => crate::handlers::chat::cb_chat_close(bot, cb, state).await,
        s if s.starts_with("support:ticket:") => {
            crate::handlers::chat::cb_support_ticket(bot, cb, state).await
        }
        s if s.starts_with("support:close:") => {
            crate::handlers::chat::cb_support_close(bot, cb, state).await
        }

        // Исполнители: анкета, захват заказа, отмены и покупка рейтинга (ТЗ 7.5, 7.9, 7.11)
        "exec:apply:confirm" => {
            crate::handlers::executors::cb_exec_apply_confirm(bot, cb, state).await
        }
        "exec:apply:cancel" => {
            crate::handlers::executors::cb_exec_apply_cancel(bot, cb, state).await
        }
        s if s.starts_with("exec:take:") => {
            crate::handlers::executors::cb_exec_take(bot, cb, state).await
        }
        s if s.starts_with("exec:done:") => {
            crate::handlers::executors::cb_exec_done(bot, cb, state).await
        }
        s if s.starts_with("exec:cancel:") => {
            crate::handlers::executors::cb_exec_cancel(bot, cb, state).await
        }
        s if s.starts_with("arb:open:") => {
            crate::handlers::executors::cb_open_arbitrage(bot, cb, state).await
        }
        "exec:rating" => crate::handlers::executors::cb_exec_rating(bot, cb, state).await,
        "exec:rating:buy" => crate::handlers::executors::cb_exec_rating_buy(bot, cb, state).await,

        // Смена номера через 5sim (ТЗ 7.7)
        s if s.starts_with("phc:start:") => {
            crate::handlers::phone_change::cb_phc_start(bot, cb, state).await
        }
        s if s.starts_with("phc:ops:") || s.starts_with("phc:country:") => {
            crate::handlers::phone_change::cb_phc_country(bot, cb, state).await
        }
        s if s.starts_with("phc:operator:") => {
            crate::handlers::phone_change::cb_phc_operator(bot, cb, state).await
        }
        s if s.starts_with("phc:copy:") => {
            crate::handlers::phone_change::cb_phc_copy(bot, cb, state).await
        }
        s if s.starts_with("phc:check:") => {
            crate::handlers::phone_change::cb_phc_check(bot, cb, state).await
        }
        s if s.starts_with("phc:swap:") => {
            crate::handlers::phone_change::cb_phc_swap(bot, cb, state).await
        }
        s if s.starts_with("phc:cancel:") => {
            crate::handlers::phone_change::cb_phc_cancel(bot, cb, state).await
        }

        // Выданный аккаунт: номер, гарантия и сброс сессии (ТЗ 7.5, 11)
        s if s.starts_with("sess:menu:") => crate::handlers::sessions::menu(bot, cb, state).await,
        s if s.starts_with("sess:phone:") => crate::handlers::sessions::phone(bot, cb, state).await,
        s if s.starts_with("sess:reset_yes:") => {
            crate::handlers::sessions::reset_yes(bot, cb, state).await
        }
        s if s.starts_with("sess:reset:") => {
            crate::handlers::sessions::reset_ask(bot, cb, state).await
        }

        "balance" => crate::handlers::balance::cb_balance(bot, cb, state).await,
        "deposit:start" => crate::handlers::balance::cb_deposit_start(bot, cb).await,
        // Порядок важен: "deposit:custom" должен проверяться раньше "deposit:",
        // иначе своя сумма unreachable и сценарий молча уводит в пресеты.
        "deposit:custom" => crate::handlers::balance::cb_deposit_custom(bot, cb, state).await,
        s if s.starts_with("deposit:") => {
            crate::handlers::balance::cb_deposit_preset(bot, cb, state).await
        }
        "balance:tx" => crate::handlers::balance::cb_balance_tx(bot, cb, state).await,

        s if s.starts_with("exec:orders") => {
            crate::handlers::executors::cb_exec_queue(bot, cb, state).await
        }

        s if s.starts_with("adm:menu") => {
            crate::handlers::admin::cb_admin_menu_cb(bot, cb, state, settings).await
        }
        s if s.starts_with("adm:stats") => {
            crate::handlers::admin::cb_admin_stats(bot, cb, state, settings).await
        }
        s if s.starts_with("adm:cat:add") => {
            crate::handlers::admin::cb_admin_cat_add(bot, cb, state, settings).await
        }
        s if s.starts_with("adm:cat:edit:") => {
            crate::handlers::admin::cb_admin_cat_edit(bot, cb, state, settings).await
        }
        s if s.starts_with("adm:cat:del:") => {
            crate::handlers::admin::cb_admin_cat_delete(bot, cb, state, settings).await
        }
        s if s.starts_with("adm:cats") => {
            crate::handlers::admin::cb_admin_cats(bot, cb, state, settings).await
        }
        s if s.starts_with("prod_add_cat:") => {
            crate::handlers::admin::cb_admin_prod_add_cat(bot, cb, state, settings).await
        }
        s if s.starts_with("adm:prod:add") => {
            crate::handlers::admin::cb_admin_prod_add(bot, cb, state, settings).await
        }
        s if s.starts_with("adm:prod:edit:") => {
            crate::handlers::admin::cb_admin_prod_edit(bot, cb, state, settings).await
        }
        s if s.starts_with("adm:prod:set:") => {
            crate::handlers::admin::cb_admin_prod_set(bot, cb, state, settings).await
        }
        s if s.starts_with("adm:prod:kind:") => {
            crate::handlers::admin::cb_admin_prod_kind(bot, cb, state, settings).await
        }
        s if s.starts_with("adm:prod:del:") => {
            crate::handlers::admin::cb_admin_prod_delete(bot, cb, state, settings).await
        }
        s if s.starts_with("adm:prods") => {
            crate::handlers::admin::cb_admin_prods(bot, cb, state, settings).await
        }
        s if s.starts_with("adm:orders") => {
            crate::handlers::admin::cb_admin_orders(bot, cb, state, settings).await
        }
        s if s.starts_with("adm:balance:credit:") || s.starts_with("adm:balance:debit:") => {
            crate::handlers::admin::cb_admin_balance_action(bot, cb, state, settings).await
        }
        s if s.starts_with("adm:balance") => {
            crate::handlers::admin::cb_admin_balance(bot, cb, state, settings).await
        }
        s if s.starts_with("adm:deposit") => {
            crate::handlers::admin::cb_admin_deposit(bot, cb, state, settings).await
        }
        "adm:upload" | "adm:upload:open" => {
            crate::handlers::upload::cb_open(bot, cb, state, settings).await
        }
        "adm:upload:finish" => crate::handlers::upload::cb_finish(bot, cb, state, settings).await,
        s if s.starts_with("adm:batch:products:") => {
            crate::handlers::upload::cb_batch_products(bot, cb, state, settings).await
        }
        s if s.starts_with("adm:batch:label:") => {
            crate::handlers::upload::cb_batch_label(bot, cb, state, settings).await
        }
        // Арбитраж: очередь, карточка дела, решения и журнал (ТЗ 7.9)
        s if s.starts_with("adm:arb:view:") => {
            crate::handlers::arbitration::cb_adm_arb_view(bot, cb, state).await
        }
        s if s.starts_with("adm:arb:take:") => {
            crate::handlers::arbitration::cb_adm_arb_take(bot, cb, state).await
        }
        s if s.starts_with("adm:arb:decide:") => {
            crate::handlers::arbitration::cb_adm_arb_decide(bot, cb, state).await
        }
        s if s.starts_with("adm:arb:return:") => {
            crate::handlers::arbitration::cb_adm_arb_return(bot, cb, state).await
        }
        s if s.starts_with("adm:arb:logs:") => {
            crate::handlers::arbitration::cb_adm_arb_logs(bot, cb, state).await
        }
        "adm:arbs" => crate::handlers::arbitration::cb_adm_arbs(bot, cb, state).await,
        // Выводы: очередь, карточка, выплата и отказ (ТЗ 7.10)
        s if s.starts_with("adm:wd:view:") => {
            crate::handlers::arbitration::cb_adm_wd_view(bot, cb, state).await
        }
        s if s.starts_with("adm:wd:paid:") => {
            crate::handlers::arbitration::cb_adm_wd_paid(bot, cb, state).await
        }
        s if s.starts_with("adm:wd:reject:") => {
            crate::handlers::arbitration::cb_adm_wd_reject(bot, cb, state).await
        }
        "adm:wd" | "adm:withdrawals" => {
            crate::handlers::arbitration::cb_adm_wd(bot, cb, state).await
        }
        "exec:withdraw:request" => {
            crate::handlers::arbitration::cb_exec_withdraw_request(bot, cb, state).await
        }
        s if s.starts_with("exec:wd:cancel:") => {
            crate::handlers::arbitration::cb_exec_wd_cancel(bot, cb, state).await
        }
        // Экран вывода открывается только по этому адресу: пагинации в нём нет.
        "exec:withdraw" => crate::handlers::arbitration::cb_exec_withdraw(bot, cb, state).await,
        // Исполнители: заявки, блокировки и ручной рейтинг (ТЗ 7.11)
        s if s.starts_with("adm:executor:approve:") => {
            crate::handlers::executors::cb_adm_executor_approve(bot, cb, state, settings).await
        }
        s if s.starts_with("adm:executor:reject:") => {
            crate::handlers::executors::cb_adm_executor_reject(bot, cb, state, settings).await
        }
        s if s.starts_with("adm:executor:block:") => {
            crate::handlers::executors::cb_adm_executor_block(bot, cb, state, settings).await
        }
        s if s.starts_with("adm:executor:unblock:") => {
            crate::handlers::executors::cb_adm_executor_unblock(bot, cb, state, settings).await
        }
        s if s.starts_with("adm:executor:rating:") => {
            crate::handlers::executors::cb_adm_executor_rating(bot, cb, state, settings).await
        }
        s if s.starts_with("adm:executors") => {
            crate::handlers::admin_ops::executors(bot, cb, state, settings).await
        }
        s if s.starts_with("adm:promo") => {
            crate::handlers::admin_ops::promos(bot, cb, state, settings).await
        }
        s if s.starts_with("adm:settings") => {
            crate::handlers::admin_ops::settings(bot, cb, state, settings).await
        }
        s if s.starts_with("adm:audit") => {
            crate::handlers::admin_ops::audit(bot, cb, state, settings).await
        }
        s if s.starts_with("adm:reconcile") => {
            crate::handlers::admin_ops::reconcile(bot, cb, state, settings).await
        }

        _ => crate::handlers::common::cb_unknown(bot, cb).await,
    }
}

#[cfg(test)]
mod tests {
    use super::strip_emoji_tags;
    use crate::emojis::{ce, ALERT};

    #[test]
    fn tags_become_fallback_glyphs() {
        // Тег берём из реестра: правка значка не должна ломать тест.
        let html = format!("{} <b>Алерт</b>: 5 ошибок", ce(&ALERT));
        assert_eq!(
            strip_emoji_tags(&html),
            format!("{} Алерт: 5 ошибок", ALERT.fallback)
        );
    }

    #[test]
    fn plain_text_untouched() {
        assert_eq!(strip_emoji_tags("обычный текст"), "обычный текст");
    }

    #[test]
    fn алерт_экранирует_чужое_но_оставляет_эмодзи() {
        use super::sanitize_alert;
        use crate::emojis::ce;

        let tag = ce(&crate::emojis::ALERT);
        let dirty = format!("{} Ответ API: <html> & <b>теги</b>", tag);
        let safe = sanitize_alert(&dirty);
        assert!(safe.starts_with("<tg-emoji emoji-id="), "тег эмодзи целое");
        // Тег обязан остаться ровно таким, каким его понимает Telegram:
        // экранирование «>» в конце открывающего тега давало «&gt;», Telegram
        // отвергал разметку, и админ вместо эмодзи видел сырой тег.
        assert!(safe.contains(&tag), "открывающий тег испорчен: {safe}");
        assert!(safe.contains("&lt;html&gt;"));
        assert!(safe.contains(" &amp; "));
        assert!(!safe.contains("<b>"), "чужая разметка не должна дожить");
    }
}
