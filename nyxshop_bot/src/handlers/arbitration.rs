//! Экраны арбитража и заявок на вывод (ТЗ 7.9, 7.10).
//!
//! Две стороны одного экрана: админ видит очередь споров, карточку дела,
//! кнопки решения и журнал выплат; исполнитель — свой баланс и заявку на
//! вывод. Порт Python-версии (`app/handlers/admin/ops_admin.py`,
//! `app/handlers/common/cancel_arb.py`, `app/handlers/executor/main.py`).
//!
//! Кнопки решений показывает только админ, взявший спор в работу: это
//! проверяется и в интерфейсе, и в самой транзакции решения.

use teloxide::prelude::*;
use teloxide::types::{
    ButtonStyle, InlineKeyboardButton, InlineKeyboardMarkup, InputFile, ParseMode,
};

use crate::emojis::*;
use crate::keyboards::{btn, btn_color, kb};
use crate::money::format_cents;
use crate::services::admin as admin_svc;
use crate::services::{arbitration as arb_svc, withdrawals as wd_svc, AppState};

// ============================================================
// FSM-состояния
// ============================================================

/// Админ ждёт комментарий к решению. Значение: `<arb_id>:<decision>`.
pub const FSM_ARB_DECISION: &str = "arb_decision";
/// Админ вводит возврат покупателю R. Значение: `<arb_id>`.
pub const FSM_ARB_PARTIAL_REFUND: &str = "arb_partial_refund";
/// Админ вводит выплату исполнителю E. Значение: `<arb_id>:<refund_cents>`.
pub const FSM_ARB_PARTIAL_PAYOUT: &str = "arb_partial_payout";
/// Админ пишет комментарий к частичному решению. Значение: `<arb_id>:<R>:<E>`.
pub const FSM_ARB_PARTIAL_NOTE: &str = "arb_partial_note";
/// Админ пишет причину отклонения вывода. Значение: `<wd_id>`.
pub const FSM_WD_REJECT: &str = "wd_reject_reason";
/// Исполнитель вводит сумму вывода.
pub const FSM_EXEC_WITHDRAW: &str = "exec_withdraw_amount";

// ============================================================
// Мелкие помощники
// ============================================================

/// Экранировать пользовательский текст: иначе `<` и `&` ломают HTML Telegram.
use crate::html::esc;

/// ID из callback_data: `adm:arb:take:12` -> 12.
fn parse_id(data: &str, prefix: &str) -> i32 {
    data.strip_prefix(prefix)
        .and_then(|rest| rest.split(':').next())
        .and_then(|part| part.parse().ok())
        .unwrap_or(0)
}

/// Внутренний ID админа (нужен для аудита). 0 — если админа нет в базе.
async fn admin_id(state: &AppState, tg_id: i64) -> i32 {
    match crate::services::profile::get_user_by_tg_id(state, tg_id).await {
        Ok(Some(user)) => user.id,
        Ok(None) => {
            match crate::services::profile::upsert_user(state, tg_id, None, None, None).await {
                Ok(id) => id,
                Err(e) => {
                    tracing::error!("админ {tg_id} не найден в базе: {e}");
                    0
                }
            }
        }
        Err(e) => {
            tracing::error!("админ {tg_id}: {e}");
            0
        }
    }
}

/// Перерисовать сообщение с колбэком.
async fn edit(
    bot: &Bot,
    cb: &CallbackQuery,
    text: String,
    markup: InlineKeyboardMarkup,
) -> ResponseResult<()> {
    let Some(message) = cb.message.as_ref() else {
        return Ok(());
    };
    bot.edit_message_text(message.chat().id, message.id())
        .text(text)
        .parse_mode(ParseMode::Html)
        .reply_markup(markup)
        .await?;
    Ok(())
}

/// Ответить на колбэк текстом (всплывашка).
async fn alert(bot: &Bot, cb: &CallbackQuery, text: &str) -> ResponseResult<()> {
    bot.answer_callback_query(cb.id.clone())
        .text(crate::html::popup(text))
        .show_alert(true)
        .await?;
    Ok(())
}

/// Уведомить всех админов.
///
/// Список берём из `support::all_admin_tg_ids`, а не из ADMIN_IDS в `.env`:
/// админ, добавленный через базу, разбирал бы тикеты и заявки, но про выводы
/// и логи не узнавал бы никогда.
async fn notify_admins(bot: &Bot, state: &AppState, text: &str, markup: InlineKeyboardMarkup) {
    for admin_tg in crate::services::support::all_admin_tg_ids(state).await {
        if let Err(e) = bot
            .send_message(ChatId(admin_tg), text)
            .parse_mode(ParseMode::Html)
            .reply_markup(markup.clone())
            .await
        {
            tracing::warn!("админ {admin_tg} не уведомлён: {e}");
        }
    }
}

/// Решение спора по статусу — для показа итога в карточке.
fn decision_of_status(status: &str) -> &'static str {
    match status {
        arb_svc::STATUS_RESOLVED_REFUND_BUYER => arb_svc::DECISION_REFUND_BUYER,
        arb_svc::STATUS_RESOLVED_PAY_EXECUTOR => arb_svc::DECISION_PAY_EXECUTOR,
        arb_svc::STATUS_RESOLVED_PARTIAL => arb_svc::DECISION_PARTIAL,
        arb_svc::STATUS_RETURNED_TO_WORK => arb_svc::DECISION_RETURN_TO_WORK,
        _ => "",
    }
}

// ============================================================
// АДМИН: ОЧЕРЕДЬ СПОРОВ
// ============================================================

/// Очередь арбитражей: открытые и взятые в работу.
pub async fn cb_adm_arbs(bot: Bot, cb: CallbackQuery, state: AppState) -> ResponseResult<()> {
    let tg_id = cb.from.id.0 as i64;
    if !crate::services::support::is_admin(&state, tg_id).await {
        bot.answer_callback_query(cb.id).await?;
        return Ok(());
    }

    let arbs = match arb_svc::open_queue(&state).await {
        Ok(list) => list,
        Err(e) => {
            tracing::error!("очередь споров: {e}");
            Vec::new()
        }
    };

    if arbs.is_empty() {
        return edit(
            &bot,
            &cb,
            format!(
                "{} <b>Споров нет</b>\n\nОткрытых арбитражей сейчас нет.",
                ce(&ADMIN_ARBITRATION)
            ),
            kb(vec![vec![btn(&BACK, "В админку", "adm:menu")]]),
        )
        .await;
    }

    let mut rows: Vec<Vec<InlineKeyboardButton>> = Vec::new();
    for arb in &arbs {
        let label = format!(
            "Спор #{} по заказу #{} ({})",
            arb.id,
            arb.order_id,
            arb_svc::status_text(&arb.status)
        );
        rows.push(vec![btn(
            &ADMIN_ARBITRATION,
            &label,
            &format!("adm:arb:view:{}", arb.id),
        )]);
    }
    rows.push(vec![btn(&BACK, "В админку", "adm:menu")]);

    edit(
        &bot,
        &cb,
        format!(
            "{} <b>Очередь споров</b>\n\nСпоров в работе: {}",
            ce(&ADMIN_ARBITRATION),
            arbs.len()
        ),
        kb(rows),
    )
    .await?;

    bot.answer_callback_query(cb.id).await?;
    Ok(())
}

/// Карточка спора: заказ, стороны, суммы и кнопки.
pub async fn cb_adm_arb_view(bot: Bot, cb: CallbackQuery, state: AppState) -> ResponseResult<()> {
    let tg_id = cb.from.id.0 as i64;
    if !crate::services::support::is_admin(&state, tg_id).await {
        bot.answer_callback_query(cb.id).await?;
        return Ok(());
    }

    let data = cb.data.clone().unwrap_or_default();
    let arb_id = parse_id(&data, "adm:arb:view:");
    render_case(&bot, &cb, &state, arb_id).await?;

    bot.answer_callback_query(cb.id).await?;
    Ok(())
}

/// Нарисовать карточку спора.
async fn render_case(
    bot: &Bot,
    cb: &CallbackQuery,
    state: &AppState,
    arb_id: i32,
) -> ResponseResult<()> {
    let view = match arb_svc::case_view(state, arb_id).await {
        Ok(Some(view)) => view,
        Ok(None) => {
            return edit(
                bot,
                cb,
                format!("{} Спор не найден.", ce(&ALERT)),
                kb(vec![vec![btn(&BACK, "К очереди", "adm:arbs")]]),
            )
            .await;
        }
        Err(e) => {
            tracing::error!("карточка спора #{arb_id}: {e}");
            return edit(
                bot,
                cb,
                format!(
                    "{} Не удалось открыть спор: {}",
                    ce(&ALERT),
                    esc(&e.to_string())
                ),
                kb(vec![vec![btn(&BACK, "К очереди", "adm:arbs")]]),
            )
            .await;
        }
    };

    let tg_id = cb.from.id.0 as i64;
    let my_id = admin_id(state, tg_id).await;

    let executor = match (view.executor_alias.as_deref(), view.executor_tg_id) {
        (Some(alias), Some(tg)) => format!("{alias} ({tg})"),
        (None, Some(tg)) => format!("tg {tg}"),
        (Some(alias), None) => alias.to_string(),
        (None, None) => "-".to_string(),
    };

    let mut text = format!(
        "{} <b>Спор #{}</b> по заказу #{}\n\nСтатус: {}\nЗаказ сейчас: {}\nОткрыл: {} от {}\nПричина: {}\n\nТовар: {}\nЦена: {} USDT\nИсполнителю: {} USDT\nПокупатель: {}\nИсполнитель: {}\n",
        ce(&ADMIN_ARBITRATION),
        view.id,
        view.order_id,
        arb_svc::status_text(&view.status),
        esc(&view.order_status),
        arb_svc::opened_by_text(&view.opened_by),
        view.created_at.format("%d.%m.%Y %H:%M"),
        esc(view.reason.as_deref().unwrap_or("-")),
        esc(&view.product_title),
        format_cents(view.price),
        format_cents(view.executor_amount),
        view.buyer_tg_id,
        esc(&executor),
    );

    // Если спор уже решён — админ должен видеть, кто и когда решил, иначе
    // карточка выглядит как незаконченная.
    if let Some(resolved_at) = view.resolved_at {
        text.push_str(&format!(
            "\nРешение: {} · админ #{} · {}\n",
            arb_svc::decision_text(decision_of_status(&view.status)),
            view.resolved_by.unwrap_or_default(),
            resolved_at.format("%d.%m.%Y %H:%M"),
        ));
    }

    let mut rows: Vec<Vec<InlineKeyboardButton>> = Vec::new();

    match view.status.as_str() {
        arb_svc::STATUS_OPEN => {
            rows.push(vec![btn_color(
                &CHECK,
                ButtonStyle::Primary,
                "Взять в работу",
                &format!("adm:arb:take:{}", view.id),
            )]);
        }
        arb_svc::STATUS_IN_REVIEW => {
            if view.taken_by_admin_id == Some(my_id) {
                text.push_str("\nУ тебя спор: выбери решение.\n");
                rows.push(vec![btn_color(
                    &REFUND,
                    ButtonStyle::Success,
                    "Возврат покупателю",
                    &format!(
                        "adm:arb:decide:{}:{}",
                        view.id,
                        arb_svc::DECISION_REFUND_BUYER
                    ),
                )]);
                rows.push(vec![btn_color(
                    &PAID,
                    ButtonStyle::Primary,
                    "Выплата исполнителю",
                    &format!(
                        "adm:arb:decide:{}:{}",
                        view.id,
                        arb_svc::DECISION_PAY_EXECUTOR
                    ),
                )]);
                rows.push(vec![btn(
                    &PARTY,
                    "Частичное решение",
                    &format!("adm:arb:decide:{}:{}", view.id, arb_svc::DECISION_PARTIAL),
                )]);
                rows.push(vec![btn(
                    &REPEAT,
                    "Вернуть в работу",
                    &format!("adm:arb:return:{}", view.id),
                )]);
            } else {
                text.push_str("\nСпор в работе у другого админа: решение принимает он.\n");
            }
        }
        _ => {
            let decision = decision_of_status(&view.status);
            text.push_str(&format!(
                "\n<b>Решение</b>: {}\nВозврат покупателю: {} USDT\nВыплата исполнителю: {} USDT\nКомментарий: {}\n",
                arb_svc::decision_text(decision),
                format_cents(view.refund_to_buyer.unwrap_or(0)),
                format_cents(view.payout_to_executor.unwrap_or(0)),
                esc(view.resolution_note.as_deref().unwrap_or("-")),
            ));
        }
    }

    // Кнопка живёт всегда: метка «логи отправлены» — справка, а не замок.
    // Спор мог разбирать другой админ, который файлов не получал.
    rows.push(vec![btn(
        &FILE,
        "Логи переписки",
        &format!("adm:arb:logs:{}", view.id),
    )]);
    if view.logs_sent_at.is_some() {
        text.push_str("\nЛоги уже отправляли админам — кнопка пришлёт их ещё раз.\n");
    }

    rows.push(vec![btn(&BACK, "К очереди споров", "adm:arbs")]);

    // Комментарий решения и причина спора — текст людей: экран может выйти за
    // лимит Telegram, тогда карточка не откроется вовсе.
    edit(bot, cb, crate::html::fit(&text), kb(rows)).await
}

/// Взять спор в работу. Атомарно: спор берёт ровно один админ.
pub async fn cb_adm_arb_take(bot: Bot, cb: CallbackQuery, state: AppState) -> ResponseResult<()> {
    let tg_id = cb.from.id.0 as i64;
    if !crate::services::support::is_admin(&state, tg_id).await {
        bot.answer_callback_query(cb.id).await?;
        return Ok(());
    }

    let data = cb.data.clone().unwrap_or_default();
    let arb_id = parse_id(&data, "adm:arb:take:");
    let my_id = admin_id(&state, tg_id).await;
    if my_id == 0 {
        return alert(&bot, &cb, "Админ не найден в базе").await;
    }

    match arb_svc::take_for_review(&state, arb_id, my_id).await {
        Ok(()) => {
            render_case(&bot, &cb, &state, arb_id).await?;
            bot.answer_callback_query(cb.id).await?;
        }
        Err(e) => {
            alert(&bot, &cb, &e).await?;
        }
    }
    Ok(())
}

/// Решение спору: refund_buyer / pay_executor / partial.
pub async fn cb_adm_arb_decide(bot: Bot, cb: CallbackQuery, state: AppState) -> ResponseResult<()> {
    let tg_id = cb.from.id.0 as i64;
    if !crate::services::support::is_admin(&state, tg_id).await {
        bot.answer_callback_query(cb.id).await?;
        return Ok(());
    }

    let data = cb.data.clone().unwrap_or_default();
    let rest = data.strip_prefix("adm:arb:decide:").unwrap_or("");
    let mut parts = rest.splitn(2, ':');
    let arb_id: i32 = parts.next().unwrap_or("").parse().unwrap_or(0);
    let decision = parts.next().unwrap_or("").to_string();

    if !matches!(
        decision.as_str(),
        arb_svc::DECISION_REFUND_BUYER | arb_svc::DECISION_PAY_EXECUTOR | arb_svc::DECISION_PARTIAL
    ) {
        return alert(&bot, &cb, "Неизвестное решение").await;
    }

    // Решение принимает тот, кто взял спор в работу.
    if !is_my_case(&state, arb_id, tg_id).await {
        return alert(&bot, &cb, "Спор в работе у другого админа").await;
    }

    let Some(message) = cb.message.as_ref() else {
        bot.answer_callback_query(cb.id).await?;
        return Ok(());
    };
    let chat_id = message.chat().id;

    if decision == arb_svc::DECISION_PARTIAL {
        admin_svc::fsm_set(&state, tg_id, FSM_ARB_PARTIAL_REFUND, &arb_id.to_string())
            .await
            .ok();
        bot.send_message(
            chat_id,
            format!(
                "{} Возврат покупателю R (USDT).\nЦена заказа — {}, больше суммы взять нельзя.",
                ce(&PARTY),
                esc(&price_hint(&state, arb_id).await)
            ),
        )
        .parse_mode(ParseMode::Html)
        .await?;
    } else {
        crate::handlers::executors::enter_input_mode(
            &state,
            tg_id,
            FSM_ARB_DECISION,
            &format!("{arb_id}:{decision}"),
        )
        .await;
        bot.send_message(
            chat_id,
            format!(
                "{} Комментарий к решению (обязательно): его увидят обе стороны и он попадёт в аудит.",
                ce(&INFO)
            ),
        )
        .parse_mode(ParseMode::Html)
        .await?;
    }

    bot.answer_callback_query(cb.id).await?;
    Ok(())
}

/// Вернуть заказ в работу.
pub async fn cb_adm_arb_return(bot: Bot, cb: CallbackQuery, state: AppState) -> ResponseResult<()> {
    let tg_id = cb.from.id.0 as i64;
    if !crate::services::support::is_admin(&state, tg_id).await {
        bot.answer_callback_query(cb.id).await?;
        return Ok(());
    }

    let data = cb.data.clone().unwrap_or_default();
    let arb_id = parse_id(&data, "adm:arb:return:");

    if !is_my_case(&state, arb_id, tg_id).await {
        return alert(&bot, &cb, "Спор в работе у другого админа").await;
    }

    let Some(message) = cb.message.as_ref() else {
        bot.answer_callback_query(cb.id).await?;
        return Ok(());
    };
    let chat_id = message.chat().id;

    crate::handlers::executors::enter_input_mode(
        &state,
        tg_id,
        FSM_ARB_DECISION,
        &format!("{arb_id}:{}", arb_svc::DECISION_RETURN_TO_WORK),
    )
    .await;

    bot.send_message(
        chat_id,
        format!(
            "{} Комментарий (обязательно): заказ вернётся в прежний статус.",
            ce(&REPEAT)
        ),
    )
    .parse_mode(ParseMode::Html)
    .await?;

    bot.answer_callback_query(cb.id).await?;
    Ok(())
}

/// Спор в работе у этого админа?
async fn is_my_case(state: &AppState, arb_id: i32, tg_id: i64) -> bool {
    let my_id = admin_id(state, tg_id).await;
    match arb_svc::case_view(state, arb_id).await {
        Ok(Some(view)) => {
            view.status == arb_svc::STATUS_IN_REVIEW && view.taken_by_admin_id == Some(my_id)
        }
        Ok(None) => false,
        Err(e) => {
            tracing::error!("проверка спора #{arb_id}: {e}");
            false
        }
    }
}

/// Цена заказа по спору — для подсказки при частичном решении.
async fn price_hint(state: &AppState, arb_id: i32) -> String {
    match arb_svc::case_view(state, arb_id).await {
        Ok(Some(view)) => format!("{} USDT", format_cents(view.price)),
        _ => "неизвестна".to_string(),
    }
}

/// Отправить админам логи переписки по спору (файл .txt).
pub async fn cb_adm_arb_logs(bot: Bot, cb: CallbackQuery, state: AppState) -> ResponseResult<()> {
    let tg_id = cb.from.id.0 as i64;
    if !crate::services::support::is_admin(&state, tg_id).await {
        bot.answer_callback_query(cb.id).await?;
        return Ok(());
    }

    let data = cb.data.clone().unwrap_or_default();
    let arb_id = parse_id(&data, "adm:arb:logs:");

    let logs = match arb_svc::build_logs(&state, arb_id).await {
        Ok(Some(logs)) => logs,
        Ok(None) => return alert(&bot, &cb, "Спор не найден").await,
        Err(e) => return alert(&bot, &cb, &e).await,
    };

    let file =
        InputFile::memory(logs.content.clone().into_bytes()).file_name(logs.filename.clone());
    // Всем админам, а не только списку из .env: админ, добавленный через базу,
    // иначе остаётся без улик по спору.
    for admin_tg in crate::services::support::all_admin_tg_ids(&state).await {
        if let Err(e) = bot
            .send_document(ChatId(admin_tg), file.clone())
            .caption(logs.caption.as_str())
            .await
        {
            tracing::warn!("логи спора #{arb_id} не отправлены админу {admin_tg}: {e}");
        }
    }

    // Отправлено один раз: метка в arbitrations.
    if let Err(e) = arb_svc::mark_logs_sent(&state, arb_id).await {
        tracing::error!("метка logs_sent_at для спора #{arb_id}: {e}");
    }

    let Some(message) = cb.message.as_ref() else {
        bot.answer_callback_query(cb.id).await?;
        return Ok(());
    };
    bot.send_message(
        message.chat().id,
        format!(
            "{} Логи переписки по спору #{} отправлены админам.",
            ce(&SUCCESS),
            arb_id
        ),
    )
    .parse_mode(ParseMode::Html)
    .await?;

    bot.answer_callback_query(cb.id).await?;
    Ok(())
}

// ============================================================
// АДМИН: РЕШЕНИЕ (ввод комментария и сумм)
// ============================================================

/// Комментарий к решению: возврат / выплата / возврат в работу.
pub async fn msg_arb_decision(bot: Bot, msg: Message, state: AppState) -> ResponseResult<()> {
    let Some(tg_id) = msg.from.as_ref().map(|u| u.id.0 as i64) else {
        return Ok(());
    };
    if !crate::services::support::is_admin(&state, tg_id).await {
        return Ok(());
    }

    let Some(raw) = admin_svc::fsm_get(&state, tg_id, FSM_ARB_DECISION)
        .await
        .ok()
        .flatten()
    else {
        return Ok(());
    };
    let mut parts = raw.split(':');
    let arb_id: i32 = parts.next().unwrap_or("").parse().unwrap_or(0);
    let decision = parts.next().unwrap_or("").to_string();
    let note = msg.text().unwrap_or("").trim().to_string();

    // Ключ снимаем только когда решение точно применимо: иначе пустой комментарий
    // или отказ сервиса съедали набранный текст, и админу приходилось заново
    // открывать разбор и заново печатать объяснение.
    let known = matches!(
        decision.as_str(),
        arb_svc::DECISION_REFUND_BUYER
            | arb_svc::DECISION_PAY_EXECUTOR
            | arb_svc::DECISION_RETURN_TO_WORK
    );
    if !known || note.is_empty() || arb_id == 0 {
        let why = if known {
            "Комментарий к решению обязателен — напиши его одним сообщением."
        } else {
            "Решение потерялось. Открой разбор заново."
        };
        bot.send_message(msg.chat.id, format!("{} {why}", ce(&ALERT)))
            .parse_mode(ParseMode::Html)
            .await?;
        return Ok(());
    }

    admin_svc::fsm_del(&state, tg_id, FSM_ARB_DECISION)
        .await
        .ok();

    let my_id = admin_id(&state, tg_id).await;
    if my_id == 0 {
        bot.send_message(
            msg.chat.id,
            format!("{} Админ не найден в базе.", ce(&ALERT)),
        )
        .parse_mode(ParseMode::Html)
        .await?;
        return Ok(());
    }

    let result = match decision.as_str() {
        arb_svc::DECISION_REFUND_BUYER => {
            arb_svc::resolve_refund_buyer(&state, arb_id, my_id, &note).await
        }
        arb_svc::DECISION_PAY_EXECUTOR => {
            arb_svc::resolve_pay_executor(&state, arb_id, my_id, &note).await
        }
        arb_svc::DECISION_RETURN_TO_WORK => {
            arb_svc::return_to_work(&state, arb_id, my_id, &note).await
        }
        _ => Err("Неизвестное решение".into()),
    };

    match result {
        Ok(outcome) => {
            notify_parties(&bot, &state, &outcome).await;
            bot.send_message(
                msg.chat.id,
                format!(
                    "{} Спор #{} закрыт: {}.",
                    ce(&SUCCESS),
                    arb_id,
                    arb_svc::decision_text(outcome.decision)
                ),
            )
            .parse_mode(ParseMode::Html)
            .await?;
        }
        Err(e) => {
            bot.send_message(
                msg.chat.id,
                format!("{} Не получилось: {}", ce(&ALERT), esc(&e)),
            )
            .parse_mode(ParseMode::Html)
            .await?;
        }
    }
    Ok(())
}

/// Частичное решение: сумма возврата покупателю.
pub async fn msg_arb_partial_refund(bot: Bot, msg: Message, state: AppState) -> ResponseResult<()> {
    let Some(tg_id) = msg.from.as_ref().map(|u| u.id.0 as i64) else {
        return Ok(());
    };
    let Some(raw) = admin_svc::fsm_get(&state, tg_id, FSM_ARB_PARTIAL_REFUND)
        .await
        .ok()
        .flatten()
    else {
        return Ok(());
    };
    let arb_id: i32 = raw.parse().unwrap_or(0);
    let caller = cb_from_id(&msg);
    if !crate::services::support::is_admin(&state, caller).await {
        return Ok(());
    }

    let text = msg.text().unwrap_or("").trim().to_string();
    let Some(refund) = arb_svc::parse_amount_cents(&text) else {
        bot.send_message(msg.chat.id, "Введи сумму числом, например 12.50")
            .await?;
        return Ok(());
    };
    if refund < 0 {
        bot.send_message(msg.chat.id, "Сумма не может быть отрицательной")
            .await?;
        return Ok(());
    }

    admin_svc::fsm_del(&state, tg_id, FSM_ARB_PARTIAL_REFUND)
        .await
        .ok();
    admin_svc::fsm_set(
        &state,
        tg_id,
        FSM_ARB_PARTIAL_PAYOUT,
        &format!("{arb_id}:{refund}"),
    )
    .await
    .ok();

    bot.send_message(
        msg.chat.id,
        format!(
            "{} Выплата исполнителю E (USDT).\nВозврат покупателю: {} USDT.",
            ce(&PARTY),
            format_cents(refund)
        ),
    )
    .parse_mode(ParseMode::Html)
    .await?;
    Ok(())
}

/// Частичное решение: сумма выплаты исполнителю.
pub async fn msg_arb_partial_payout(bot: Bot, msg: Message, state: AppState) -> ResponseResult<()> {
    let Some(tg_id) = msg.from.as_ref().map(|u| u.id.0 as i64) else {
        return Ok(());
    };
    let Some(raw) = admin_svc::fsm_get(&state, tg_id, FSM_ARB_PARTIAL_PAYOUT)
        .await
        .ok()
        .flatten()
    else {
        return Ok(());
    };

    let mut parts = raw.split(':');
    let arb_id: i32 = parts.next().unwrap_or("").parse().unwrap_or(0);
    let caller = cb_from_id(&msg);
    if !crate::services::support::is_admin(&state, caller).await {
        return Ok(());
    }
    let refund: i64 = parts.next().unwrap_or("0").parse().unwrap_or(0);

    let text = msg.text().unwrap_or("").trim().to_string();
    let Some(payout) = arb_svc::parse_amount_cents(&text) else {
        bot.send_message(msg.chat.id, "Введи сумму числом, например 7.50")
            .await?;
        return Ok(());
    };
    if payout < 0 {
        bot.send_message(msg.chat.id, "Сумма не может быть отрицательной")
            .await?;
        return Ok(());
    }

    admin_svc::fsm_del(&state, tg_id, FSM_ARB_PARTIAL_PAYOUT)
        .await
        .ok();
    admin_svc::fsm_set(
        &state,
        tg_id,
        FSM_ARB_PARTIAL_NOTE,
        &format!("{arb_id}:{refund}:{payout}"),
    )
    .await
    .ok();

    bot.send_message(
        msg.chat.id,
        format!(
            "{} Комментарий к частичному решению (обязательно):\nПокупателю {} USDT, исполнителю {} USDT.",
            ce(&PARTY),
            format_cents(refund),
            format_cents(payout)
        ),
    )
    .parse_mode(ParseMode::Html)
    .await?;
    Ok(())
}

/// Частичное решение: комментарий и проведение.
pub async fn msg_arb_partial_note(bot: Bot, msg: Message, state: AppState) -> ResponseResult<()> {
    let Some(tg_id) = msg.from.as_ref().map(|u| u.id.0 as i64) else {
        return Ok(());
    };
    if !crate::services::support::is_admin(&state, tg_id).await {
        return Ok(());
    }
    let Some(raw) = admin_svc::fsm_get(&state, tg_id, FSM_ARB_PARTIAL_NOTE)
        .await
        .ok()
        .flatten()
    else {
        return Ok(());
    };
    admin_svc::fsm_del(&state, tg_id, FSM_ARB_PARTIAL_NOTE)
        .await
        .ok();

    let mut parts = raw.split(':');
    let arb_id: i32 = parts.next().unwrap_or("").parse().unwrap_or(0);
    let refund: i64 = parts.next().unwrap_or("0").parse().unwrap_or(0);
    let payout: i64 = parts.next().unwrap_or("0").parse().unwrap_or(0);
    let note = msg.text().unwrap_or("").trim().to_string();

    let my_id = admin_id(&state, tg_id).await;
    if my_id == 0 {
        bot.send_message(
            msg.chat.id,
            format!("{} Админ не найден в базе.", ce(&ALERT)),
        )
        .parse_mode(ParseMode::Html)
        .await?;
        return Ok(());
    }

    match arb_svc::resolve_partial(&state, arb_id, my_id, refund, payout, &note).await {
        Ok(outcome) => {
            notify_parties(&bot, &state, &outcome).await;
            bot.send_message(
                msg.chat.id,
                format!(
                    "{} Спор #{} закрыт: покупателю {} USDT, исполнителю {} USDT.",
                    ce(&SUCCESS),
                    arb_id,
                    format_cents(outcome.refund_cents),
                    format_cents(outcome.payout_cents)
                ),
            )
            .parse_mode(ParseMode::Html)
            .await?;
        }
        Err(e) => {
            bot.send_message(
                msg.chat.id,
                format!("{} Не получилось: {}", ce(&ALERT), esc(&e)),
            )
            .parse_mode(ParseMode::Html)
            .await?;
        }
    }
    Ok(())
}

/// Уведомить обе стороны о решении: что решили, суммы и комментарий.
async fn notify_parties(bot: &Bot, _state: &AppState, outcome: &arb_svc::Outcome) {
    let mut text = format!(
        "{} Решение арбитража по заказу #{}: {}",
        ce(&ADMIN_ARBITRATION),
        outcome.order_id,
        arb_svc::decision_text(outcome.decision)
    );

    if outcome.decision != arb_svc::DECISION_RETURN_TO_WORK {
        // Обе суммы падают на внутренние балансы, а не приходят криптой: человек
        // должен видеть, где именно его искать.
        text.push_str(&format!(
            "\nВозврат покупателю на баланс: {} USDT\nВыплата исполнителю на баланс: {} USDT",
            format_cents(outcome.refund_cents),
            format_cents(outcome.payout_cents)
        ));
    }
    text.push_str(&format!("\nКомментарий: {}", esc(&outcome.note)));

    let text = crate::html::fit(&text);

    for tg in [outcome.buyer_tg_id, outcome.executor_tg_id]
        .into_iter()
        .flatten()
    {
        if let Err(e) = bot
            .send_message(ChatId(tg), text.as_str())
            .parse_mode(ParseMode::Html)
            .await
        {
            tracing::warn!("уведомление о решении не доставлено (tg {tg}): {e}");
        }
    }
}

// ============================================================
// АДМИН: ЗАЯВКИ НА ВЫВОД
// ============================================================

/// Очередь заявок на вывод.
pub async fn cb_adm_wd(bot: Bot, cb: CallbackQuery, state: AppState) -> ResponseResult<()> {
    let tg_id = cb.from.id.0 as i64;
    if !crate::services::support::is_admin(&state, tg_id).await {
        bot.answer_callback_query(cb.id).await?;
        return Ok(());
    }

    let list = match wd_svc::pending_list(&state).await {
        Ok(list) => list,
        Err(e) => {
            tracing::error!("очередь выводов: {e}");
            Vec::new()
        }
    };

    if list.is_empty() {
        return edit(
            &bot,
            &cb,
            format!(
                "{} <b>Заявок на вывод нет</b>\n\nОчередь пуста.",
                ce(&ADMIN_WITHDRAWALS)
            ),
            kb(vec![vec![btn(&BACK, "В админку", "adm:menu")]]),
        )
        .await;
    }

    let mut rows: Vec<Vec<InlineKeyboardButton>> = Vec::new();
    let mut lines = Vec::new();
    for wd in &list {
        let alias = wd
            .executor_alias
            .clone()
            .unwrap_or_else(|| format!("tg {}", wd.executor_tg_id));
        lines.push(format!(
            "• #{} · {} USDT · @{} · {}",
            wd.id,
            format_cents(wd.amount),
            esc(&alias),
            wd.created_at.format("%d.%m %H:%M")
        ));
        rows.push(vec![btn(
            &ADMIN_WITHDRAWALS,
            &format!("#{}: {} USDT - {}", wd.id, format_cents(wd.amount), alias),
            &format!("adm:wd:view:{}", wd.id),
        )]);
    }
    rows.push(vec![btn(&BACK, "В админку", "adm:menu")]);

    edit(
        &bot,
        &cb,
        crate::html::fit(&format!(
            "{} <b>Очередь выводов</b>\n\nЗаявок на рассмотрении: {}\n\n{}\n\nВыплата вручную: переведи USDT исполнителю вне бота, потом отметь заявку выплаченной.",
            ce(&ADMIN_WITHDRAWALS),
            list.len(),
            lines.join("\n")
        )),
        kb(rows),
    )
    .await?;

    bot.answer_callback_query(cb.id).await?;
    Ok(())
}

/// Карточка заявки на вывод.
pub async fn cb_adm_wd_view(bot: Bot, cb: CallbackQuery, state: AppState) -> ResponseResult<()> {
    let tg_id = cb.from.id.0 as i64;
    if !crate::services::support::is_admin(&state, tg_id).await {
        bot.answer_callback_query(cb.id).await?;
        return Ok(());
    }

    let data = cb.data.clone().unwrap_or_default();
    let wd_id = parse_id(&data, "adm:wd:view:");

    let wd = match wd_svc::get(&state, wd_id).await {
        Ok(Some(wd)) => wd,
        Ok(None) => {
            return edit(
                &bot,
                &cb,
                format!("{} Заявка не найдена.", ce(&ALERT)),
                kb(vec![vec![btn(&BACK, "К очереди", "adm:wd")]]),
            )
            .await;
        }
        Err(e) => {
            tracing::error!("заявка на вывод #{wd_id}: {e}");
            return alert(&bot, &cb, "Не удалось открыть заявку").await;
        }
    };

    let executor = match (wd.executor_alias.as_deref(), wd.executor_tg_id) {
        (Some(alias), Some(tg)) => format!("{alias} ({tg})"),
        (None, Some(tg)) => format!("tg {tg}"),
        (Some(alias), None) => alias.to_string(),
        (None, None) => "-".to_string(),
    };

    let mut text = format!(
        "{} <b>Заявка на вывод #{}</b>\n\nСумма: {} USDT\nСтатус: {}\nИсполнитель: {}\nСоздана: {}\n",
        ce(&ADMIN_WITHDRAWALS),
        wd.id,
        format_cents(wd.amount),
        wd_svc::status_text(&wd.status),
        esc(&executor),
        wd.created_at.format("%d.%m.%Y %H:%M")
    );
    if let Some(resolved_at) = wd.resolved_at {
        text.push_str(&format!(
            "Закрыта: {} · админ #{}\n",
            resolved_at.format("%d.%m.%Y %H:%M"),
            wd.admin_id.unwrap_or_default()
        ));
    }
    if let Some(note) = wd.note.as_deref().filter(|note| !note.is_empty()) {
        text.push_str(&format!("Комментарий: {}\n", esc(note)));
    }
    text.push_str(
        "\nВыплата вручную: переведи USDT исполнителю вне бота, затем отметь заявку выплаченной.",
    );

    let mut rows: Vec<Vec<InlineKeyboardButton>> = Vec::new();
    if wd.status == wd_svc::STATUS_PENDING {
        rows.push(vec![
            btn_color(
                &PAID,
                ButtonStyle::Success,
                "Выплачено",
                &format!("adm:wd:paid:{}", wd.id),
            ),
            btn_color(
                &CROSS,
                ButtonStyle::Danger,
                "Отклонить",
                &format!("adm:wd:reject:{}", wd.id),
            ),
        ]);
    }
    rows.push(vec![btn(&BACK, "К очереди", "adm:wd")]);

    edit(&bot, &cb, crate::html::fit(&text), kb(rows)).await?;
    bot.answer_callback_query(cb.id).await?;
    Ok(())
}

/// Отметить заявку выплаченной (перевод админ делает вне бота).
pub async fn cb_adm_wd_paid(bot: Bot, cb: CallbackQuery, state: AppState) -> ResponseResult<()> {
    let tg_id = cb.from.id.0 as i64;
    if !crate::services::support::is_admin(&state, tg_id).await {
        bot.answer_callback_query(cb.id).await?;
        return Ok(());
    }

    let data = cb.data.clone().unwrap_or_default();
    let wd_id = parse_id(&data, "adm:wd:paid:");

    let my_id = admin_id(&state, tg_id).await;
    if my_id == 0 {
        return alert(&bot, &cb, "Админ не найден в базе").await;
    }

    match wd_svc::mark_paid(&state, wd_id, my_id, None).await {
        Ok(info) => {
            if let Some(executor_tg) = info.executor_tg_id {
                if let Err(e) = bot
                    .send_message(
                        ChatId(executor_tg),
                        format!(
                            "{} Твой вывод #{} на {} USDT выплачен.",
                            ce(&PAID),
                            info.id,
                            format_cents(info.amount_cents)
                        ),
                    )
                    .parse_mode(ParseMode::Html)
                    .await
                {
                    tracing::warn!("исполнитель {executor_tg} не уведомлён: {e}");
                }
            }
            edit(
                &bot,
                &cb,
                format!(
                    "{} Вывод #{} на {} USDT отмечен выплаченным.",
                    ce(&SUCCESS),
                    info.id,
                    format_cents(info.amount_cents)
                ),
                kb(vec![vec![btn(&BACK, "К очереди", "adm:wd")]]),
            )
            .await?;
        }
        Err(e) => {
            return alert(&bot, &cb, &e).await;
        }
    }

    bot.answer_callback_query(cb.id).await?;
    Ok(())
}

/// Отклонить заявку: спрашиваем причину.
pub async fn cb_adm_wd_reject(bot: Bot, cb: CallbackQuery, state: AppState) -> ResponseResult<()> {
    let tg_id = cb.from.id.0 as i64;
    if !crate::services::support::is_admin(&state, tg_id).await {
        bot.answer_callback_query(cb.id).await?;
        return Ok(());
    }

    let data = cb.data.clone().unwrap_or_default();
    let wd_id = parse_id(&data, "adm:wd:reject:");

    let Some(message) = cb.message.as_ref() else {
        bot.answer_callback_query(cb.id).await?;
        return Ok(());
    };
    let chat_id = message.chat().id;

    admin_svc::fsm_set(&state, tg_id, FSM_WD_REJECT, &wd_id.to_string())
        .await
        .ok();

    bot.send_message(
        chat_id,
        format!(
            "{} Причина отклонения (обязательно): сумма вернётся на баланс исполнителя.",
            ce(&CROSS)
        ),
    )
    .parse_mode(ParseMode::Html)
    .await?;

    bot.answer_callback_query(cb.id).await?;
    Ok(())
}

/// Причина отклонения заявки на вывод.
pub async fn msg_wd_reject(bot: Bot, msg: Message, state: AppState) -> ResponseResult<()> {
    let Some(tg_id) = msg.from.as_ref().map(|u| u.id.0 as i64) else {
        return Ok(());
    };
    if !crate::services::support::is_admin(&state, tg_id).await {
        return Ok(());
    }
    let Some(raw) = admin_svc::fsm_get(&state, tg_id, FSM_WD_REJECT)
        .await
        .ok()
        .flatten()
    else {
        return Ok(());
    };
    admin_svc::fsm_del(&state, tg_id, FSM_WD_REJECT).await.ok();

    let wd_id: i32 = raw.parse().unwrap_or(0);
    let reason = msg.text().unwrap_or("").trim().to_string();

    let my_id = admin_id(&state, tg_id).await;
    if my_id == 0 {
        bot.send_message(
            msg.chat.id,
            format!("{} Админ не найден в базе.", ce(&ALERT)),
        )
        .parse_mode(ParseMode::Html)
        .await?;
        return Ok(());
    }

    match wd_svc::reject(&state, wd_id, my_id, &reason).await {
        Ok(info) => {
            if let Some(executor_tg) = info.executor_tg_id {
                if let Err(e) = bot
                    .send_message(
                        ChatId(executor_tg),
                        crate::html::fit(&format!(
                            "{} Вывод #{} на {} USDT отклонён: {}. Средства вернулись на баланс.",
                            ce(&CROSS),
                            info.id,
                            format_cents(info.amount_cents),
                            esc(&reason)
                        )),
                    )
                    .parse_mode(ParseMode::Html)
                    .await
                {
                    tracing::warn!("исполнитель {executor_tg} не уведомлён: {e}");
                }
            }
            bot.send_message(
                msg.chat.id,
                crate::html::fit(&format!(
                    "{} Вывод #{} отклонён: {}.",
                    ce(&SUCCESS),
                    info.id,
                    esc(&reason)
                )),
            )
            .parse_mode(ParseMode::Html)
            .await?;
        }
        Err(e) => {
            bot.send_message(
                msg.chat.id,
                format!("{} Не получилось: {}", ce(&ALERT), esc(&e)),
            )
            .parse_mode(ParseMode::Html)
            .await?;
        }
    }
    Ok(())
}

// ============================================================
// ИСПОЛНИТЕЛЬ: ВЫВОД СРЕДСТВ
// ============================================================

/// Экран вывода: баланс исполнителя, минимум, заявки.
pub async fn cb_exec_withdraw(bot: Bot, cb: CallbackQuery, state: AppState) -> ResponseResult<()> {
    let tg_id = cb.from.id.0 as i64;
    let user = match crate::services::profile::upsert_user(
        &state,
        tg_id,
        cb.from.username.clone(),
        Some(cb.from.first_name.clone()),
        cb.from.last_name.clone(),
    )
    .await
    {
        Ok(id) => id,
        Err(e) => {
            tracing::error!("исполнитель {tg_id}: {e}");
            return alert(&bot, &cb, "Не удалось найти пользователя").await;
        }
    };

    let is_executor = crate::services::profile::get_user_by_tg_id(&state, tg_id)
        .await
        .ok()
        .flatten()
        .map(|u| u.is_executor)
        .unwrap_or(false);

    if !is_executor {
        return alert(&bot, &cb, "Вывод доступен только исполнителям").await;
    }

    let balance = crate::services::balance::get_balance(&state, user)
        .await
        .unwrap_or_default();
    let min = wd_svc::min_withdraw_cents(&state);
    let my_list = wd_svc::list_for_executor(&state, user)
        .await
        .unwrap_or_default();

    let mut text = format!(
        "{} <b>Вывод средств</b>\n\nБаланс исполнителя: {} USDT\nМинимальная сумма вывода: {} USDT\n\nВыплата делается вручную: админ переведёт USDT вне бота и отметит заявку выплаченной.",
        ce(&WITHDRAW),
        format_cents(balance.balance_executor),
        format_cents(min)
    );

    if !my_list.is_empty() {
        text.push_str("\n\n<b>Твои заявки</b>");
        for wd in my_list.iter().take(5) {
            text.push_str(&format!(
                "\n#{}: {} USDT - {}",
                wd.id,
                format_cents(wd.amount),
                wd_svc::status_text(&wd.status)
            ));
        }
    }

    let mut rows: Vec<Vec<InlineKeyboardButton>> = Vec::new();

    // Заявку ещё не взял админ — исполнитель может её отозвать и вернуть
    // деньги из холда обратно на баланс. Кнопки рисуются ровно на те строки,
    // что показаны списком: четвёртая заявка без кнопки означала бы застрявший
    // холд, который не разморозить.
    for wd in my_list
        .iter()
        .filter(|wd| wd.status == wd_svc::STATUS_PENDING)
        .take(5)
    {
        rows.push(vec![btn_color(
            &CROSS,
            ButtonStyle::Danger,
            &format!("Отменить вывод #{}", wd.id),
            &format!("exec:wd:cancel:{}", wd.id),
        )]);
    }

    if balance.balance_executor >= min {
        rows.push(vec![btn_color(
            &WITHDRAW,
            ButtonStyle::Success,
            "Заказать вывод",
            "exec:withdraw:request",
        )]);
    } else {
        text.push_str("\n\nНа балансе пока не хватает на минимальный вывод.");
    }
    rows.push(vec![btn(&BACK, "В главное меню", "menu")]);

    edit(&bot, &cb, text, kb(rows)).await?;
    bot.answer_callback_query(cb.id).await?;
    Ok(())
}

/// Отзыв ещё не взятой админом заявки на вывод.
pub async fn cb_exec_wd_cancel(bot: Bot, cb: CallbackQuery, state: AppState) -> ResponseResult<()> {
    let wd_id = cb
        .data
        .as_deref()
        .and_then(|data| data.strip_prefix("exec:wd:cancel:"))
        .and_then(|raw| raw.parse::<i32>().ok())
        .unwrap_or(0);

    let tg_id = cb.from.id.0 as i64;
    let user = match crate::services::profile::upsert_user(
        &state,
        tg_id,
        cb.from.username.clone(),
        Some(cb.from.first_name.clone()),
        cb.from.last_name.clone(),
    )
    .await
    {
        Ok(id) => id,
        Err(e) => {
            tracing::error!("исполнитель {tg_id}: {e}");
            return alert(&bot, &cb, "Не удалось найти пользователя").await;
        }
    };

    match wd_svc::cancel_pending(&state, wd_id, user).await {
        Ok(amount) => {
            edit(
                &bot,
                &cb,
                format!(
                    "{} Вывод на {} USDT отменён, деньги снова на балансе исполнителя.",
                    ce(&SUCCESS),
                    format_cents(amount)
                ),
                kb(vec![vec![btn(&BACK, "К выводам", "exec:withdraw")]]),
            )
            .await?;
            bot.answer_callback_query(cb.id).await?;
        }
        Err(e) => return alert(&bot, &cb, &e).await,
    }

    Ok(())
}

/// Запрос суммы вывода.
pub async fn cb_exec_withdraw_request(
    bot: Bot,
    cb: CallbackQuery,
    state: AppState,
) -> ResponseResult<()> {
    let tg_id = cb.from.id.0 as i64;
    let Some(message) = cb.message.as_ref() else {
        bot.answer_callback_query(cb.id).await?;
        return Ok(());
    };
    let chat_id = message.chat().id;

    let is_executor = crate::services::profile::get_user_by_tg_id(&state, tg_id)
        .await
        .ok()
        .flatten()
        .map(|u| u.is_executor)
        .unwrap_or(false);
    if !is_executor {
        return alert(&bot, &cb, "Вывод доступен только исполнителям").await;
    }

    let min = wd_svc::min_withdraw_cents(&state);
    admin_svc::fsm_set(&state, tg_id, FSM_EXEC_WITHDRAW, "1")
        .await
        .ok();

    bot.send_message(
        chat_id,
        format!(
            "{} Введи сумму вывода в USDT (минимум {}).",
            ce(&WITHDRAW),
            format_cents(min)
        ),
    )
    .parse_mode(ParseMode::Html)
    .await?;

    bot.answer_callback_query(cb.id).await?;
    Ok(())
}

/// Сумма вывода от исполнителя: создаём заявку и резервируем деньги.
pub async fn msg_exec_withdraw(bot: Bot, msg: Message, state: AppState) -> ResponseResult<()> {
    let Some(tg_id) = msg.from.as_ref().map(|u| u.id.0 as i64) else {
        return Ok(());
    };
    if admin_svc::fsm_get(&state, tg_id, FSM_EXEC_WITHDRAW)
        .await
        .ok()
        .flatten()
        .is_none()
    {
        return Ok(());
    }

    let user_id = match crate::services::profile::upsert_user(
        &state,
        tg_id,
        msg.from.as_ref().and_then(|u| u.username.clone()),
        msg.from.as_ref().map(|u| u.first_name.clone()),
        msg.from.as_ref().and_then(|u| u.last_name.clone()),
    )
    .await
    {
        Ok(id) => id,
        Err(e) => {
            tracing::error!("исполнитель {tg_id}: {e}");
            bot.send_message(
                msg.chat.id,
                format!("{} Не удалось найти пользователя.", ce(&ALERT)),
            )
            .parse_mode(ParseMode::Html)
            .await?;
            return Ok(());
        }
    };

    let text = msg.text().unwrap_or("").trim().to_string();
    let Some(amount) = arb_svc::parse_amount_cents(&text) else {
        // Режим не снимаем: человек исправляет ошибку, а не начинает ввод
        // заново. Удалить его здесь — значит отправить следующую цифру в чат
        // заказа или в анкету.
        bot.send_message(msg.chat.id, "Введи сумму числом, например 25.50")
            .await?;
        return Ok(());
    };
    admin_svc::fsm_del(&state, tg_id, FSM_EXEC_WITHDRAW)
        .await
        .ok();

    match wd_svc::request(&state, user_id, amount).await {
        Ok(wd_id) => {
            let alias = crate::services::profile::get_user_by_tg_id(&state, tg_id)
                .await
                .ok()
                .flatten()
                .and_then(|u| u.executor_alias)
                .unwrap_or_else(|| format!("tg {tg_id}"));

            notify_admins(
                &bot,
                &state,
                &format!(
                    "{} Заявка на вывод #{}: {} USDT от {}.\nВыплата вручную вне бота.",
                    ce(&ADMIN_WITHDRAWALS),
                    wd_id,
                    format_cents(amount),
                    esc(&alias)
                ),
                kb(vec![vec![btn(&ADMIN_WITHDRAWALS, "К выводам", "adm:wd")]]),
            )
            .await;

            bot.send_message(
                msg.chat.id,
                format!(
                    "{} Заявка на вывод #{} создана на {} USDT. Средства зарезервированы до решения админа.",
                    ce(&SUCCESS),
                    wd_id,
                    format_cents(amount)
                ),
            )
            .parse_mode(ParseMode::Html)
            .await?;
        }
        Err(e) => {
            bot.send_message(
                msg.chat.id,
                format!("{} Не получилось: {}", ce(&ALERT), esc(&e)),
            )
            .parse_mode(ParseMode::Html)
            .await?;
        }
    }
    Ok(())
}

// ============================================================
// ЕДИНАЯ ТОЧКА ВВОДА ТЕКСТА
// ============================================================

/// Разобрать текстовое сообщение по FSM-состояниям этого модуля.
///
/// Возвращает true, если сообщение обработано: маршрутизатору (bot.rs) в этом
/// случае отвечать на сообщение не нужно.
pub async fn msg_fsm(bot: Bot, msg: Message, state: AppState) -> bool {
    let Some(tg_id) = msg.from.as_ref().map(|u| u.id.0 as i64) else {
        return false;
    };

    let has = |key: &'static str| {
        let state = state.clone();
        async move {
            admin_svc::fsm_get(&state, tg_id, key)
                .await
                .ok()
                .flatten()
                .is_some()
        }
    };

    if has(FSM_ARB_DECISION).await {
        let _ = msg_arb_decision(bot.clone(), msg, state).await;
        return true;
    }
    if has(FSM_ARB_PARTIAL_REFUND).await {
        let _ = msg_arb_partial_refund(bot.clone(), msg, state).await;
        return true;
    }
    if has(FSM_ARB_PARTIAL_PAYOUT).await {
        let _ = msg_arb_partial_payout(bot.clone(), msg, state).await;
        return true;
    }
    if has(FSM_ARB_PARTIAL_NOTE).await {
        let _ = msg_arb_partial_note(bot.clone(), msg, state).await;
        return true;
    }
    if has(FSM_WD_REJECT).await {
        let _ = msg_wd_reject(bot.clone(), msg, state).await;
        return true;
    }
    if has(FSM_EXEC_WITHDRAW).await {
        let _ = msg_exec_withdraw(bot.clone(), msg, state).await;
        return true;
    }
    false
}

/// Telegram ID автора сообщения.
fn cb_from_id(msg: &Message) -> i64 {
    msg.from.as_ref().map(|u| u.id.0 as i64).unwrap_or(0)
}
