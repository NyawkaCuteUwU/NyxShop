//! Экраны админ-панели, которых не было: исполнители, промокоды, настройки,
//! аудит и сверка (ТЗ 7.4, 7.10, 7.11, 7.12, 7.13).
//!
//! Отдельный модуль, потому что `handlers/admin.rs` — это витрина (каталог,
//! заказы, баланс), а здесь эксплуатационные экраны со своими FSM-вводами.

use teloxide::{
    prelude::*,
    types::{ButtonStyle, InlineKeyboardButton, InlineKeyboardMarkup, ParseMode},
};

use crate::config::Settings;
use crate::emojis::*;
use crate::keyboards::*;
use crate::services::admin as admin_svc;
use crate::services::executors as exec_svc;
use crate::services::{promo, settings as settings_svc, AppState};

/// Как показать человека: @username, иначе имя, иначе заглушка.
fn person(username: Option<&str>, first_name: Option<&str>) -> String {
    username
        .map(|u| format!("@{u}"))
        .unwrap_or_else(|| first_name.unwrap_or("без имени").to_string())
}

/// Экранировать то, что ввёл пользователь: `<` и `&` ломают HTML экрана.
use crate::html::esc;

/// Перерисовать сообщение по колбэку; если сообщения нет — отправить новым.
async fn show(bot: &Bot, cb: &CallbackQuery, text: String, markup: InlineKeyboardMarkup) {
    // Админский экран — это список из базы, и на длинном списке он упирается в
    // лимит Telegram. Обрезаем с пометкой, а не молча.
    let text = crate::html::fit(&text);
    match cb.message.as_ref() {
        Some(message) => {
            bot.edit_message_text(message.chat().id, message.id())
                .text(text)
                .parse_mode(ParseMode::Html)
                .reply_markup(markup)
                .await
                .ok();
        }
        None => {
            let chat = ChatId(cb.from.id.0 as i64);
            bot.send_message(chat, text)
                .parse_mode(ParseMode::Html)
                .reply_markup(markup)
                .await
                .ok();
        }
    }
}

/// Обрезать длинный ответ анкеты: экран должен остаться читаемым.
fn clip(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text.to_string();
    }
    let mut out: String = text.chars().take(limit).collect();
    out.push('…');
    out
}

/// Внутренний id админа — по нему журнал аудита показывает, кто менял (ТЗ 7.10).
async fn admin_user_id(state: &AppState, from: &teloxide::types::User) -> i32 {
    crate::services::profile::upsert_user(
        state,
        from.id.0 as i64,
        from.username.clone(),
        Some(from.first_name.clone()),
        from.last_name.clone(),
    )
    .await
    .unwrap_or(0)
}

/// Все админские экраны начинаются с этой проверки.
async fn is_admin(state: &AppState, cb: &CallbackQuery) -> bool {
    crate::services::support::is_admin(state, cb.from.id.0 as i64).await
}

// ============================================================
// ИСПОЛНИТЕЛИ (ТЗ 7.11)
// ============================================================

/// Сколько заявок и исполнителей на одной странице админского экрана.
const PAGE_ROWS: usize = 6;

pub async fn executors(
    bot: Bot,
    cb: CallbackQuery,
    state: AppState,
    _settings: Settings,
) -> ResponseResult<()> {
    if !is_admin(&state, &cb).await {
        bot.answer_callback_query(cb.id).await?;
        return Ok(());
    }

    // `adm:executors` — первая страница, `adm:executors:{offset}` — дальше.
    let offset: usize = cb
        .data
        .as_deref()
        .and_then(|data| data.strip_prefix("adm:executors"))
        .and_then(|rest| rest.trim_start_matches(':').parse().ok())
        .unwrap_or(0);

    let applications = crate::services::executors::list_applications(&state, "pending")
        .await
        .unwrap_or_default();
    let executors = crate::services::executors::list_executors(&state)
        .await
        .unwrap_or_default();

    let mut lines = Vec::new();
    if applications.is_empty() {
        lines.push("Заявок нет.".to_string());
    } else {
        lines.push(format!(
            "<b>Заявки: {}</b> (показаны {}–{})",
            applications.len(),
            offset + 1,
            (offset + PAGE_ROWS).min(applications.len())
        ));
        for app in applications.iter().skip(offset).take(PAGE_ROWS) {
            lines.push(format!(
                "• заявка #{} · id {} · {} · tg {} · {}",
                app.id,
                app.user_id,
                esc(&person(app.username.as_deref(), app.first_name.as_deref())),
                app.tg_id,
                app.created_at
                    .replace('T', " ")
                    .split('.')
                    .next()
                    .unwrap_or(&app.created_at)
            ));
            // Ответы анкеты — чтобы решать было чем, а не наугад.
            let answers = exec_svc::application_answers(&state, app.id)
                .await
                .unwrap_or_default();
            for (label, value) in [
                ("Опыт", answers.experience),
                ("Часов в день", answers.hours),
                ("Что выполняет", answers.skills),
            ] {
                let value = value.trim();
                if !value.is_empty() {
                    lines.push(format!("   {label}: {}", esc(&clip(value, 90))));
                }
            }
        }
    }
    lines.push(String::new());
    if executors.is_empty() {
        lines.push("Исполнителей пока нет.".to_string());
    } else {
        lines.push(format!("<b>Исполнители: {}</b>", executors.len()));
        for executor in executors.iter().skip(offset).take(PAGE_ROWS) {
            lines.push(format!(
                "• id {} · {} · tg {} · рейтинг {} · баланс {} USDT{}",
                executor.id,
                esc(&executor.executor_alias.clone().unwrap_or_else(|| person(
                    executor.username.as_deref(),
                    executor.first_name.as_deref()
                ))),
                executor.tg_id,
                executor.rating_points,
                crate::money::format_cents(executor.balance_executor),
                if executor.is_blocked {
                    " · блок"
                } else {
                    ""
                }
            ));
        }
    }

    let mut rows: Vec<Vec<InlineKeyboardButton>> = Vec::new();
    for app in applications.iter().skip(offset).take(PAGE_ROWS) {
        rows.push(vec![
            btn_color(
                &PAID,
                ButtonStyle::Primary,
                "Одобрить",
                // Номер в callback — id заявки, а не пользователя: id
                // пользователей и заявок нумеруются независимо, и по user_id
                // админ мог одобрить чужую заявку.
                &format!("adm:executor:approve:{}", app.id),
            ),
            btn_color(
                &CROSS,
                ButtonStyle::Danger,
                "Отклонить",
                &format!("adm:executor:reject:{}", app.id),
            ),
        ]);
    }
    for executor in executors.iter().skip(offset).take(PAGE_ROWS) {
        let mut row = vec![btn(
            &STAR,
            "Рейтинг",
            &format!("adm:executor:rating:{}", executor.id),
        )];
        row.push(if executor.is_blocked {
            btn(
                &IN_STOCK,
                "Разблокировать",
                &format!("adm:executor:unblock:{}", executor.id),
            )
        } else {
            btn_color(
                &NOENTRY,
                ButtonStyle::Danger,
                "Заблокировать",
                &format!("adm:executor:block:{}", executor.id),
            )
        });
        rows.push(row);
    }

    // Страницы обязательны: без них шестая заявка и девятый исполнитель
    // физически недоступны, хотя админ видит, что их больше.
    let total = applications.len().max(executors.len());
    let mut nav: Vec<InlineKeyboardButton> = Vec::new();
    if offset > 0 {
        nav.push(btn(
            &BACK,
            "Предыдущие",
            &format!("adm:executors:{}", offset.saturating_sub(PAGE_ROWS)),
        ));
    }
    if offset + PAGE_ROWS < total {
        nav.push(btn(
            &ARROW,
            "Следующие",
            &format!("adm:executors:{}", offset + PAGE_ROWS),
        ));
    }
    if !nav.is_empty() {
        rows.push(nav);
    }

    rows.push(vec![btn(&BACK, "Назад", "adm:menu")]);

    show(
        &bot,
        &cb,
        format!(
            "{} <b>Исполнители</b>\n\n{}",
            ce(&EXECUTORS),
            lines.join("\n")
        ),
        kb(rows),
    )
    .await;

    bot.answer_callback_query(cb.id).await?;
    Ok(())
}

// ============================================================
// ПРОМОКОДЫ (ТЗ 7.4)
// ============================================================

/// Размер скидки по-человечески: проценты из базисных пунктов или центы.
fn discount_text(promo_row: &promo::Promo) -> String {
    match promo_row.discount_type.as_str() {
        "percent" => format!("{}%", promo_row.discount_value as f64 / 100.0),
        _ => format!(
            "{} USDT",
            crate::money::format_cents(promo_row.discount_value)
        ),
    }
}

async fn promos_screen(bot: &Bot, cb: &CallbackQuery, state: &AppState, note: &str) {
    let promos = promo::list(state).await.unwrap_or_default();

    let mut lines = Vec::new();
    if !note.is_empty() {
        lines.push(format!("{} {}", ce(&SUCCESS), esc(note)));
        lines.push(String::new());
    }
    if promos.is_empty() {
        lines.push("Активных промокодов нет.".to_string());
    } else {
        for item in &promos {
            let used = match item.max_uses {
                Some(limit) => format!("{}/{}", item.used_count, limit),
                None => item.used_count.to_string(),
            };
            lines.push(format!(
                "• <code>{}</code> — {} · использовано {}",
                esc(&item.code),
                discount_text(item),
                used
            ));
        }
    }

    let mut rows: Vec<Vec<InlineKeyboardButton>> = vec![vec![btn_color(
        &PLUS,
        ButtonStyle::Primary,
        "Создать промокод",
        "adm:promo:new",
    )]];
    for item in promos.iter().take(8) {
        rows.push(vec![btn_color(
            &DELETE,
            ButtonStyle::Danger,
            &format!("Выключить {}", item.code),
            &format!("adm:promo:off:{}", item.id),
        )]);
    }
    rows.push(vec![btn(&BACK, "Назад", "adm:menu")]);

    show(
        bot,
        cb,
        format!(
            "{} <b>Промокоды</b>\n\n{}",
            ce(&ADMIN_PROMOS),
            lines.join("\n")
        ),
        kb(rows),
    )
    .await;
}

pub async fn promos(
    bot: Bot,
    cb: CallbackQuery,
    state: AppState,
    _settings: Settings,
) -> ResponseResult<()> {
    let tg_id = cb.from.id.0 as i64;
    if !is_admin(&state, &cb).await {
        bot.answer_callback_query(cb.id).await?;
        return Ok(());
    }

    let data = cb.data.clone().unwrap_or_default();

    if let Some(raw) = data.strip_prefix("adm:promo:off:") {
        let promo_id: i32 = raw.parse().unwrap_or(0);
        let note = match promo::deactivate(&state, promo_id).await {
            Ok(Some(code)) => {
                let admin_id = admin_user_id(&state, &cb.from).await;
                crate::services::audit::log_standalone(
                    &state,
                    admin_id,
                    "promo.deactivate",
                    Some("promo_code"),
                    Some(i64::from(promo_id)),
                    serde_json::json!({ "code": code }),
                )
                .await
                .ok();
                format!("Промокод {code} выключен.")
            }
            Ok(None) => "Такого промокода нет.".to_string(),
            Err(e) => {
                tracing::error!("промокод {promo_id} не выключился: {e}");
                "Не выключить промокод.".to_string()
            }
        };
        promos_screen(&bot, &cb, &state, &note).await;
        bot.answer_callback_query(cb.id).await?;
        return Ok(());
    }

    if data == "adm:promo:new" {
        admin_svc::fsm_set(&state, tg_id, admin_svc::FSM_ADMIN_PROMO_PERCENT, "await")
            .await
            .ok();
        bot.send_message(
            cb.message
                .as_ref()
                .map(|m| m.chat().id)
                .unwrap_or(ChatId(tg_id)),
            format!(
                "{} Напиши скидку в процентах — например 5. Промокод будет на всё и на 30 дней.",
                ce(&ADMIN_PROMOS)
            ),
        )
        .parse_mode(ParseMode::Html)
        .reply_markup(kb(vec![vec![btn(&BACK, "Отмена", "adm:promos")]]))
        .await?;
        bot.answer_callback_query(cb.id).await?;
        return Ok(());
    }

    promos_screen(&bot, &cb, &state, "").await;
    bot.answer_callback_query(cb.id).await?;
    Ok(())
}

// ============================================================
// НАСТРОЙКИ (ТЗ 7.13)
// ============================================================

/// Настроек больше, чем места в одной клавиатуре: показываем по десять.
const PAGE: usize = 10;

async fn settings_screen(bot: &Bot, cb: &CallbackQuery, state: &AppState, offset: usize) {
    let mut lines = vec![
        format!("{} <b>Настройки</b>", ce(&ADMIN_SETTINGS)),
        String::new(),
    ];
    let mut rows: Vec<Vec<InlineKeyboardButton>> = Vec::new();

    for (key, _) in settings_svc::VALUE_DEFAULTS.iter().skip(offset).take(PAGE) {
        let value = settings_svc::display(&settings_svc::value(state, key).await);
        lines.push(format!("• <code>{key}</code> = {}", esc(&value)));
        rows.push(vec![btn(&EDIT, key, &format!("adm:settings:edit:{key}"))]);
    }

    if offset + PAGE < settings_svc::VALUE_DEFAULTS.len() {
        rows.push(vec![btn(
            &ARROW,
            "Ещё настройки",
            &format!("adm:settings:{}", offset + PAGE),
        )]);
    } else {
        rows.push(vec![btn(&INFO, "Тексты интерфейса", "adm:settings:texts")]);
    }
    if offset > 0 {
        rows.push(vec![btn(
            &BACK,
            "Предыдущие",
            &format!("adm:settings:{}", offset.saturating_sub(PAGE)),
        )]);
    }
    rows.push(vec![btn(&BACK, "Назад", "adm:menu")]);

    show(bot, cb, lines.join("\n"), kb(rows)).await;
}

async fn texts_screen(bot: &Bot, cb: &CallbackQuery, state: &AppState) {
    let mut lines = vec![
        format!("{} <b>Тексты интерфейса</b>", ce(&ADMIN_SETTINGS)),
        String::new(),
    ];
    let mut rows: Vec<Vec<InlineKeyboardButton>> = Vec::new();

    for (key, _) in settings_svc::TEXT_DEFAULTS.iter() {
        let current = settings_svc::text(state, key).await;
        let preview: String = current.chars().take(60).collect();
        lines.push(format!("• <code>{key}</code>: {}", esc(preview.trim())));
        rows.push(vec![btn(&FILE, key, &format!("adm:settings:text:{key}"))]);
    }
    rows.push(vec![btn(&BACK, "К числам", "adm:settings")]);
    rows.push(vec![btn(&BACK, "Назад", "adm:menu")]);

    show(bot, cb, lines.join("\n"), kb(rows)).await;
}

pub async fn settings(
    bot: Bot,
    cb: CallbackQuery,
    state: AppState,
    _admin_settings: Settings,
) -> ResponseResult<()> {
    let tg_id = cb.from.id.0 as i64;
    if !is_admin(&state, &cb).await {
        bot.answer_callback_query(cb.id).await?;
        return Ok(());
    }

    let data = cb.data.clone().unwrap_or_default();
    let chat = cb
        .message
        .as_ref()
        .map(|m| m.chat().id)
        .unwrap_or(ChatId(tg_id));

    if let Some(key) = data.strip_prefix("adm:settings:edit:") {
        if settings_svc::VALUE_DEFAULTS.iter().any(|(k, _)| *k == key) {
            admin_svc::fsm_set(&state, tg_id, admin_svc::FSM_ADMIN_SETTING_VALUE, key)
                .await
                .ok();
            let current = settings_svc::display(&settings_svc::value(&state, key).await);
            bot.send_message(
                chat,
                format!(
                    "{} <code>{key}</code> сейчас = {}\n\nНапиши новое значение.",
                    ce(&EDIT),
                    esc(&current)
                ),
            )
            .parse_mode(ParseMode::Html)
            .reply_markup(kb(vec![vec![btn(&BACK, "Отмена", "adm:settings")]]))
            .await?;
            bot.answer_callback_query(cb.id).await?;
            return Ok(());
        }
    }

    if let Some(key) = data.strip_prefix("adm:settings:text:") {
        if settings_svc::TEXT_DEFAULTS.iter().any(|(k, _)| *k == key) {
            admin_svc::fsm_set(&state, tg_id, admin_svc::FSM_ADMIN_SETTING_TEXT, key)
                .await
                .ok();
            bot.send_message(
                chat,
                format!(
                    "{} Напиши новый текст <code>{key}</code> одним сообщением. Разметку можно сохранять.",
                    ce(&FILE)
                ),
            )
            .parse_mode(ParseMode::Html)
            .reply_markup(kb(vec![vec![btn(&BACK, "Отмена", "adm:settings:texts")]]))
            .await?;
            bot.answer_callback_query(cb.id).await?;
            return Ok(());
        }
    }

    if data == "adm:settings:texts" {
        texts_screen(&bot, &cb, &state).await;
        bot.answer_callback_query(cb.id).await?;
        return Ok(());
    }

    let offset = data
        .strip_prefix("adm:settings:")
        .and_then(|rest| rest.parse::<usize>().ok())
        .unwrap_or(0);
    settings_screen(&bot, &cb, &state, offset).await;
    bot.answer_callback_query(cb.id).await?;
    Ok(())
}

// ============================================================
// АУДИТ (ТЗ 7.10) И СВЕРКА (ТЗ 7.12)
// ============================================================

pub async fn audit(
    bot: Bot,
    cb: CallbackQuery,
    state: AppState,
    _settings: Settings,
) -> ResponseResult<()> {
    if !is_admin(&state, &cb).await {
        bot.answer_callback_query(cb.id).await?;
        return Ok(());
    }

    let data = cb.data.clone().unwrap_or_default();
    let offset = data
        .strip_prefix("adm:audit:")
        .and_then(|rest| rest.parse::<i64>().ok())
        .unwrap_or(0)
        .max(0);

    let entries = crate::services::audit::recent(&state, offset, None, None)
        .await
        .unwrap_or_default();

    let mut lines = vec![format!("{} <b>Аудит</b>", ce(&AUDIT)), String::new()];
    if entries.is_empty() {
        lines.push("Записей нет.".to_string());
    } else {
        for entry in &entries {
            let when = entry
                .created_at
                .replace('T', " ")
                .split('.')
                .next()
                .unwrap_or(&entry.created_at)
                .to_string();
            let who = match (entry.admin_name.as_deref(), entry.admin_tg_id) {
                (Some(name), _) => format!("@{name}"),
                (None, Some(tg)) => format!("tg {tg}"),
                (None, None) => "система".to_string(),
            };
            let subject = match (entry.entity_type.as_deref(), entry.entity_id) {
                (Some(kind), Some(id)) => format!(" {kind} #{id}"),
                (Some(kind), None) => format!(" {kind}"),
                _ => String::new(),
            };
            let details = if entry.details.is_empty() {
                String::new()
            } else {
                format!(" — {}", esc(&entry.details))
            };
            lines.push(format!(
                "#{} · {} · {}{}{details}",
                entry.id,
                when,
                esc(&who),
                esc(&format!("{}{subject}", entry.action))
            ));
        }
    }

    let mut rows = vec![
        vec![btn(&ARROW, "Старше", &format!("adm:audit:{}", offset + 10))],
        vec![btn(&BACK, "Назад", "adm:menu")],
    ];
    if offset > 0 {
        rows.insert(
            0,
            vec![btn(
                &BACK,
                "Новее",
                &format!("adm:audit:{}", (offset - 10).max(0)),
            )],
        );
    }

    show(&bot, &cb, lines.join("\n"), kb(rows)).await;
    bot.answer_callback_query(cb.id).await?;
    Ok(())
}

pub async fn reconcile(
    bot: Bot,
    cb: CallbackQuery,
    state: AppState,
    _settings: Settings,
) -> ResponseResult<()> {
    if !is_admin(&state, &cb).await {
        bot.answer_callback_query(cb.id).await?;
        return Ok(());
    }

    let (ok, problems) = match crate::services::reconcile::check(&state).await {
        Ok(result) => result,
        Err(e) => {
            tracing::error!("сверка не прошла: {e}");
            (false, vec![format!("Сверка упала: {e}")])
        }
    };
    let breakdown = crate::services::reconcile::breakdown(&state)
        .await
        .unwrap_or_default();

    let head = if ok {
        format!("{} <b>Сходится</b>", ce(&SUCCESS))
    } else {
        format!("{} <b>Есть расхождения</b>", ce(&ALERT))
    };

    let mut lines = vec![head, String::new()];
    if ok {
        lines.push("Журнал операций и балансы совпадают.".to_string());
    } else {
        for problem in problems.iter().take(10) {
            lines.push(format!("• {}", esc(problem)));
        }
    }
    if !breakdown.is_empty() {
        lines.push(String::new());
        lines.push("<b>Операции по типам:</b>".to_string());
        for (kind, count, sum) in breakdown.iter().take(12) {
            lines.push(format!(
                "• {}: {count} · {} USDT",
                esc(kind),
                crate::money::format_cents(*sum)
            ));
        }
    }

    show(
        &bot,
        &cb,
        lines.join("\n"),
        kb(vec![
            vec![btn(&ADMIN_RECONCILE, "Проверить снова", "adm:reconcile")],
            vec![btn(&BACK, "Назад", "adm:menu")],
        ]),
    )
    .await;
    bot.answer_callback_query(cb.id).await?;
    Ok(())
}

// ============================================================
// ВВОД АДМИНА: промокоды и настройки
// ============================================================

/// Текстовые шаги админских экранов. `Ok(true)` — сообщение относилось сюда.
pub async fn msg_text(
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
    let raw = msg.text().unwrap_or_default().trim().to_string();
    if raw.is_empty() {
        return Ok(false);
    }

    if let Some(key) = admin_svc::fsm_get(&state, tg_id, admin_svc::FSM_ADMIN_SETTING_VALUE)
        .await
        .ok()
        .flatten()
    {
        admin_svc::fsm_del(&state, tg_id, admin_svc::FSM_ADMIN_SETTING_VALUE)
            .await
            .ok();
        let reply = match settings_svc::set_from_admin_input(&state, &key, &raw).await {
            Ok(value) => {
                let admin_id = admin_user_id(&state, msg.from.as_ref().unwrap()).await;
                crate::services::audit::log_standalone(
                    &state,
                    admin_id,
                    "settings.set",
                    Some("setting"),
                    None,
                    serde_json::json!({ "key": key, "value": value, "input": raw }),
                )
                .await
                .ok();
                format!("{} <code>{key}</code> = {}", ce(&SUCCESS), esc(&value))
            }
            Err(e) => format!("{} {}", ce(&ALERT), esc(&e)),
        };
        bot.send_message(msg.chat.id, reply)
            .parse_mode(ParseMode::Html)
            .reply_markup(kb(vec![vec![btn(&BACK, "К настройкам", "adm:settings")]]))
            .await?;
        return Ok(true);
    }

    if let Some(key) = admin_svc::fsm_get(&state, tg_id, admin_svc::FSM_ADMIN_SETTING_TEXT)
        .await
        .ok()
        .flatten()
    {
        admin_svc::fsm_del(&state, tg_id, admin_svc::FSM_ADMIN_SETTING_TEXT)
            .await
            .ok();
        let json = serde_json::to_string(&raw).unwrap_or_else(|_| "\"\"".to_string());
        let reply = match settings_svc::set(&state, &key, &json).await {
            Ok(()) => {
                let admin_id = admin_user_id(&state, msg.from.as_ref().unwrap()).await;
                crate::services::audit::log_standalone(
                    &state,
                    admin_id,
                    "settings.set_text",
                    Some("setting"),
                    None,
                    serde_json::json!({ "key": key, "length": raw.chars().count() }),
                )
                .await
                .ok();
                format!("{} Текст обновлён.", ce(&SUCCESS))
            }
            Err(e) => {
                tracing::error!("текст {key} не записан: {e}");
                format!("{} Не записать текст.", ce(&ALERT))
            }
        };
        bot.send_message(msg.chat.id, reply)
            .parse_mode(ParseMode::Html)
            .reply_markup(kb(vec![vec![btn(
                &BACK,
                "К настройкам",
                "adm:settings:texts",
            )]]))
            .await?;
        return Ok(true);
    }

    if admin_svc::fsm_get(&state, tg_id, admin_svc::FSM_ADMIN_PROMO_PERCENT)
        .await
        .ok()
        .flatten()
        .is_some()
    {
        admin_svc::fsm_del(&state, tg_id, admin_svc::FSM_ADMIN_PROMO_PERCENT)
            .await
            .ok();

        let percent: f64 = match raw.replace(',', ".").parse() {
            Ok(value) => value,
            Err(_) => {
                bot.send_message(
                    msg.chat.id,
                    format!("{} Нужно число, например 5.", ce(&ALERT)),
                )
                .parse_mode(ParseMode::Html)
                .await?;
                return Ok(true);
            }
        };
        if !(0.05..=90.0).contains(&percent) {
            bot.send_message(
                msg.chat.id,
                format!("{} Скидка должна быть от 0,05% до 90%.", ce(&ALERT)),
            )
            .parse_mode(ParseMode::Html)
            .await?;
            return Ok(true);
        }

        let percent_bp = (percent * 100.0).round() as i64;
        match promo::create(
            &state,
            Some(percent_bp),
            None,
            "global",
            None,
            None,
            None,
            Some(30),
        )
        .await
        {
            Ok(code) => {
                let admin_id = admin_user_id(&state, msg.from.as_ref().unwrap()).await;
                crate::services::audit::log_standalone(
                    &state,
                    admin_id,
                    "promo.create",
                    Some("promo_code"),
                    None,
                    serde_json::json!({ "code": code, "percent_bp": percent_bp }),
                )
                .await
                .ok();
                bot.send_message(
                    msg.chat.id,
                    format!(
                        "{} Промокод <code>{}</code> создан: {percent}% на 30 дней.",
                        ce(&GIFT),
                        esc(code.trim())
                    ),
                )
                .parse_mode(ParseMode::Html)
                .reply_markup(kb(vec![vec![btn(&BACK, "К промокодам", "adm:promos")]]))
                .await?;
            }
            Err(e) => {
                tracing::error!("промокод не создан: {e}");
                bot.send_message(msg.chat.id, format!("{} Не создать промокод.", ce(&ALERT)))
                    .parse_mode(ParseMode::Html)
                    .await?;
            }
        }
        return Ok(true);
    }

    Ok(false)
}
