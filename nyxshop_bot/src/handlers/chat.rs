//! Экраны переписки по заказу (ТЗ 7.8) и поддержки (ТЗ 7.12).
//!
//! Портировано из `app/handlers/common/chat.py` и
//! `app/handlers/common/support.py`. Правила те же:
//! * форварды не принимаются — контакты уходят только через бота;
//! * типы сообщений: текст, фото, видео, документ, голосовое, всё остальное —
//!   вежливый отказ;
//! * контакты маскируются до сохранения и до отправки, поэтому обе стороны
//!   видят один и тот же текст;
//! * антифлуд: `chat_message_rate_per_min` на пару «заказ + роль»;
//! * админ отвечает по тикету обычным сообщением с пометкой `[Тикет #N]`.

use teloxide::{
    prelude::*,
    types::{ChatId, FileId, InlineKeyboardMarkup, InputFile, ParseMode},
};
use tracing::warn;

use crate::emojis::*;
use crate::html::{esc, limit, CAPTION_LIMIT};
use crate::keyboards::{back_to_menu, btn, kb};
use crate::services::admin::{fsm_del, fsm_get, fsm_set};
use crate::services::{chat as chat_service, support as support_service, AppState};

/// FSM: номер заказа, в котором открыта переписка.
pub const FSM_CHAT_ORDER: &str = "chat_order";
/// FSM: роль отправителя в переписке (`user` | `executor` | `admin`).
pub const FSM_CHAT_ROLE: &str = "chat_role";
/// FSM: открытый тикет поддержки.
pub const FSM_SUPPORT_TICKET: &str = "support_ticket";

/// Сколько последних сообщений показываем в переписке.
const HISTORY_LIMIT: i64 = 30;
/// Запас от лимита Telegram в 4096: префикс, экранирование и <tg-emoji>
/// раздувают текст, поэтому отсылаем не больше этого числа.
const SEND_LIMIT: usize = 3500;

// ============================================================
// ПЕРЕПИСКА ПО ЗАКАЗУ
// ============================================================

/// Открыть переписку по заказу (`chat:open:<order_id>`).
pub async fn cb_chat_open(bot: Bot, cb: CallbackQuery, state: AppState) -> ResponseResult<()> {
    let order_id = number_from(cb.data.as_deref(), "chat:open:");
    open_chat(bot, cb, state, order_id).await
}

/// Кнопка «Написать» по заказу (`chat:send:<order_id>`) — тот же вход в
/// переписку, только с явным намерением что-то написать.
pub async fn cb_chat_send(bot: Bot, cb: CallbackQuery, state: AppState) -> ResponseResult<()> {
    let order_id = number_from(cb.data.as_deref(), "chat:send:");
    open_chat(bot, cb, state, order_id).await
}

/// Выйти из переписки (`chat:close`).
pub async fn cb_chat_close(bot: Bot, cb: CallbackQuery, state: AppState) -> ResponseResult<()> {
    let tg_id = cb.from.id.0 as i64;
    fsm_del(&state, tg_id, FSM_CHAT_ORDER).await.ok();
    fsm_del(&state, tg_id, FSM_CHAT_ROLE).await.ok();

    if let Some(message) = cb.message.as_ref() {
        if let Err(e) = bot
            .edit_message_text(message.chat().id, message.id())
            .text(format!("{} Переписка закрыта.", ce(&SUPPORT)))
            .parse_mode(ParseMode::Html)
            .await
        {
            warn!("не удалось закрыть переписку в сообщении: {e}");
        }
    }

    bot.answer_callback_query(cb.id).await?;
    Ok(())
}

/// Сообщение в переписке по заказу.
pub async fn msg_chat(bot: Bot, msg: Message, state: AppState) -> ResponseResult<()> {
    let Some(tg_id) = msg.from.as_ref().map(|u| u.id.0 as i64) else {
        return Ok(());
    };
    let Ok(Some(order_raw)) = fsm_get(&state, tg_id, FSM_CHAT_ORDER).await else {
        return Ok(());
    };
    let Ok(order_id) = order_raw.parse::<i32>() else {
        return Ok(());
    };

    // Форварды — это готовый обход бота, в переписке их не принимаем.
    if is_forward(&msg) {
        bot.send_message(
            msg.chat.id,
            format!(
                "{} Форварды в переписке не принимаются. Напиши сообщение своими словами.",
                ce(&NOENTRY)
            ),
        )
        .parse_mode(ParseMode::Html)
        .await?;
        return Ok(());
    }

    let Some(ctype) = chat_service::content_type_of(&msg) else {
        bot.send_message(
            msg.chat.id,
            format!(
                "{} Могу передать только текст, фото, видео, документ или голосовое.",
                ce(&QUESTION)
            ),
        )
        .parse_mode(ParseMode::Html)
        .await?;
        return Ok(());
    };

    let Some(part) = chat_service::participants(&state, order_id)
        .await
        .unwrap_or(None)
    else {
        fsm_del(&state, tg_id, FSM_CHAT_ORDER).await.ok();
        bot.send_message(
            msg.chat.id,
            format!("{} Заказ не найден — переписка закрыта.", ce(&ERROR)),
        )
        .parse_mode(ParseMode::Html)
        .await?;
        return Ok(());
    };

    // Роль считаем из текущего состояния заказа, а не из FSM: исполнителя могли
    // снять или заблокировать, пока переписка открыта. Иначе бывший участник
    // продолжал бы писать покупателю с подписью «Исполнитель:».
    let role = match chat_service::participants(&state, order_id)
        .await
        .ok()
        .flatten()
    {
        Some(part) if part.buyer_tg_id == tg_id => chat_service::ROLE_USER.to_string(),
        Some(part) if part.executor_tg_id == Some(tg_id) => {
            let blocked: i64 =
                sqlx::query_scalar("SELECT COALESCE(is_blocked, 1) FROM users WHERE tg_id = $1")
                    .bind(tg_id)
                    .fetch_one(state.db.inner())
                    .await
                    .unwrap_or(1);
            if blocked != 0 {
                bot.send_message(
                    msg.chat.id,
                    format!(
                        "{} Твой доступ к заказу закрыт — аккаунт исполнителя заблокирован. Пиши в поддержку.",
                        ce(&NOENTRY)
                    ),
                )
                .parse_mode(ParseMode::Html)
                .await?;
                return Ok(());
            }
            chat_service::ROLE_EXECUTOR.to_string()
        }
        _ if support_service::is_admin(&state, tg_id).await => chat_service::ROLE_ADMIN.to_string(),
        _ => {
            bot.send_message(
                msg.chat.id,
                format!("{} Ты больше не участник этой переписки.", ce(&NOENTRY)),
            )
            .parse_mode(ParseMode::Html)
            .await?;
            return Ok(());
        }
    };

    // Антифлуд: лишнее сообщение — вежливый отказ, а не ошибка.
    if !chat_service::rate_limit_ok(&state, order_id, &role).await {
        bot.send_message(
            msg.chat.id,
            format!(
                "{} Слишком много сообщений. Подожди минуту.",
                ce(&HOURGLASS)
            ),
        )
        .parse_mode(ParseMode::Html)
        .await?;
        return Ok(());
    }

    let raw_text = if ctype == chat_service::ContentType::Text {
        msg.text()
    } else {
        msg.caption()
    };
    let masked = raw_text.map(chat_service::mask_contacts);
    let file_id = chat_service::extract_file_id(&msg);

    if let Err(e) = chat_service::save_message(
        &state,
        order_id,
        &role,
        ctype,
        masked.as_deref(),
        file_id.as_deref(),
    )
    .await
    {
        warn!("не удалось сохранить сообщение по заказу #{order_id}: {e}");
        bot.send_message(
            msg.chat.id,
            format!(
                "{} Не получилось сохранить сообщение. Попробуй ещё раз.",
                ce(&ERROR)
            ),
        )
        .parse_mode(ParseMode::Html)
        .await?;
        return Ok(());
    }

    let targets: Vec<i64> = match role.as_str() {
        chat_service::ROLE_USER => part.executor_tg_id.into_iter().collect(),
        chat_service::ROLE_EXECUTOR => vec![part.buyer_tg_id],
        _ => {
            let mut list = vec![part.buyer_tg_id];
            list.extend(part.executor_tg_id);
            list
        }
    };

    if targets.is_empty() {
        bot.send_message(
            msg.chat.id,
            format!(
                "{} По заказу пока нет исполнителя — сообщение сохранено.",
                ce(&HOURGLASS)
            ),
        )
        .parse_mode(ParseMode::Html)
        .await?;
        return Ok(());
    }

    let prefix = role_prefix(&role);
    for target in targets {
        if deliver(
            &bot,
            target,
            &prefix,
            ctype,
            masked.as_deref(),
            file_id.as_deref(),
        )
        .await
        .is_err()
        {
            bot.send_message(
                msg.chat.id,
                format!(
                    "{} Не удалось доставить сообщение второй стороне.",
                    ce(&ERROR)
                ),
            )
            .parse_mode(ParseMode::Html)
            .await?;
            break;
        }
    }

    Ok(())
}

/// Общий вход в переписку: проверяем участника и показываем историю.
async fn open_chat(
    bot: Bot,
    cb: CallbackQuery,
    state: AppState,
    order_id: i32,
) -> ResponseResult<()> {
    let tg_id = cb.from.id.0 as i64;

    if order_id <= 0 {
        bot.answer_callback_query(cb.id)
            .text("Заказ не найден")
            .show_alert(true)
            .await?;
        return Ok(());
    }

    let Some(part) = chat_service::participants(&state, order_id)
        .await
        .unwrap_or(None)
    else {
        bot.answer_callback_query(cb.id)
            .text("Заказ не найден")
            .show_alert(true)
            .await?;
        return Ok(());
    };

    let is_buyer = part.buyer_tg_id == tg_id;
    let is_executor = part.executor_tg_id == Some(tg_id);
    let is_admin = support_service::is_admin(&state, tg_id).await;

    if !(is_buyer || is_executor || is_admin) {
        bot.answer_callback_query(cb.id)
            .text("Ты не участник этого заказа")
            .show_alert(true)
            .await?;
        return Ok(());
    }

    let role = if is_buyer {
        chat_service::ROLE_USER
    } else if is_executor {
        chat_service::ROLE_EXECUTOR
    } else {
        chat_service::ROLE_ADMIN
    };

    fsm_set(&state, tg_id, FSM_CHAT_ORDER, &order_id.to_string())
        .await
        .ok();
    fsm_set(&state, tg_id, FSM_CHAT_ROLE, role).await.ok();

    let history = chat_service::order_history(&state, order_id, HISTORY_LIMIT)
        .await
        .unwrap_or_default();

    let mut text = format!(
        "{} <b>Переписка по заказу #{}</b>\n",
        ce(&SUPPORT),
        part.order_id
    );
    let title = part
        .product_title
        .clone()
        .unwrap_or_else(|| "товар".to_string());
    text.push_str(&format!(
        "{} — {}\n\n",
        esc(&title),
        order_status_text(&part.status)
    ));
    if history.is_empty() {
        text.push_str("Сообщений пока нет — напиши первым.\n\n");
    } else {
        text.push_str(&tail_chars(&render_chat_history(&history), 2500));
        text.push('\n');
    }
    text.push_str(
        "Пиши прямо здесь. Контакты (@username, t.me, телефоны) скрываются автоматически.",
    );

    let chat_id = cb
        .message
        .as_ref()
        .map(|m| m.chat().id)
        .unwrap_or(ChatId(0));

    bot.send_message(chat_id, tail_chars(&text, SEND_LIMIT))
        .parse_mode(ParseMode::Html)
        .reply_markup(chat_keyboard(order_id))
        .await?;

    bot.answer_callback_query(cb.id).await?;
    Ok(())
}

/// Клавиатура переписки.
fn chat_keyboard(order_id: i32) -> InlineKeyboardMarkup {
    kb(vec![
        vec![btn(&CLOSE, "Выйти из переписки", "chat:close")],
        vec![
            btn(
                &ORDERS,
                &format!("Заказ #{order_id}"),
                &format!("order:view:{order_id}"),
            ),
            btn(&BACK, "В главное меню", "menu"),
        ],
    ])
}

/// Пометка отправителя в переписке.
fn role_prefix(role: &str) -> String {
    match role {
        chat_service::ROLE_EXECUTOR => format!("{} Исполнитель:", ce(&EXECUTORS)),
        chat_service::ROLE_ADMIN => format!("{} Поддержка:", ce(&SUPPORT)),
        _ => format!("{} Покупатель:", ce(&USER)),
    }
}

/// Статус заказа словами: «awaiting_payment» покупателю ничего не говорит.
fn order_status_text(status: &str) -> &'static str {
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
        _ => "статус неизвестен",
    }
}

/// Переписка в виде текста: кто написал, когда и что.
fn render_chat_history(messages: &[chat_service::OrderMessage]) -> String {
    let mut out = String::new();
    for message in messages {
        let who = match message.sender_role.as_str() {
            chat_service::ROLE_EXECUTOR => format!("{} Исполнитель:", ce(&EXECUTORS)),
            chat_service::ROLE_ADMIN => format!("{} Поддержка:", ce(&SUPPORT)),
            _ => format!("{} Покупатель:", ce(&USER)),
        };
        let body = match message.text.as_deref() {
            Some(text) if !text.trim().is_empty() => esc(text),
            _ => format!(
                "({})",
                chat_service::ContentType::from_db(&message.content_type).label()
            ),
        };
        out.push_str(&format!(
            "{} — {who}: {body}\n\n",
            short_time(&message.created_at)
        ));
    }
    out
}

// ============================================================
// ПОДДЕРЖКА
// ============================================================

/// Кнопка «Поддержка» (`support:open`, `support:start`) и «Проблема с заказом»
/// (`support:order:<order_id>`): открываем тикет и привязываем к нему заказ.
pub async fn cb_support_open(bot: Bot, cb: CallbackQuery, state: AppState) -> ResponseResult<()> {
    let data = cb.data.clone().unwrap_or_default();
    let order_id = data
        .strip_prefix("support:order:")
        .and_then(|s| s.parse::<i32>().ok())
        .filter(|id| *id > 0);

    if !crate::services::settings::flag(&state, "support_enabled").await {
        bot.answer_callback_query(cb.id)
            .text("Поддержка временно недоступна")
            .show_alert(true)
            .await?;
        return Ok(());
    }

    let tg_id = cb.from.id.0 as i64;
    let user_id = crate::services::profile::upsert_user(
        &state,
        tg_id,
        cb.from.username.clone(),
        Some(cb.from.first_name.clone()),
        cb.from.last_name.clone(),
    )
    .await
    .unwrap_or(0);

    if user_id == 0 {
        bot.answer_callback_query(cb.id)
            .text("Не удалось открыть обращение")
            .show_alert(true)
            .await?;
        return Ok(());
    }

    // Заказ в обращении можно упомянуть только своего: иначе любой тап по
    // чужому id рассылает админам «Проблема с заказом #N» и отравляет очередь.
    if let Some(order_id) = order_id {
        let mine = chat_service::participants(&state, order_id)
            .await
            .ok()
            .flatten()
            .map(|part| part.buyer_tg_id == tg_id || part.executor_tg_id == Some(tg_id))
            .unwrap_or(false);
        if !mine && !crate::services::support::is_admin(&state, tg_id).await {
            bot.answer_callback_query(cb.id)
                .text("Это не твой заказ — напиши в поддержку без привязки")
                .show_alert(true)
                .await?;
            return Ok(());
        }
    }

    // Открытый тикет на пользователя всегда один: если он уже был, продолжаем
    // его, а не заводим второй.
    let previous = support_service::open_ticket_of(&state, user_id)
        .await
        .unwrap_or(None);

    let ticket_id = match support_service::open_ticket(&state, user_id, order_id).await {
        Ok(id) => id,
        Err(e) => {
            warn!("не удалось открыть тикет поддержки: {e}");
            bot.answer_callback_query(cb.id)
                .text("Не удалось открыть обращение")
                .show_alert(true)
                .await?;
            return Ok(());
        }
    };

    let continued = previous
        .map(|ticket| ticket.id == ticket_id)
        .unwrap_or(false);

    fsm_set(&state, tg_id, FSM_SUPPORT_TICKET, &ticket_id.to_string())
        .await
        .ok();

    // По заказу админы узнают о проблеме сразу, а не когда пользователь напишет.
    if let Some(order) = order_id {
        for admin in support_service::all_admin_tg_ids(&state).await {
            let notice = format!(
                "{} Проблема с заказом #{order} — тикет #{ticket_id} от пользователя {tg_id}.",
                ce(&NOTIFY)
            );
            if let Err(e) = bot
                .send_message(ChatId(admin), notice)
                .parse_mode(ParseMode::Html)
                .await
            {
                warn!("не удалось уведомить админа {admin} о тикете #{ticket_id}: {e}");
            }
        }
    }

    let text = match order_id {
        Some(order) => format!(
            "{} Обращение #{ticket_id} по заказу #{order}. Опиши проблему сообщением прямо здесь.",
            ce(&SUPPORT)
        ),
        None if continued => format!(
            "{} Продолжаем обращение #{ticket_id}. Опиши проблему сообщением прямо здесь.",
            ce(&SUPPORT)
        ),
        None => format!(
            "{} Обращение #{ticket_id} открыто. Опиши проблему сообщением прямо здесь.\n\nКонтакты маскируются, админ ответит через бота.",
            ce(&SUPPORT)
        ),
    };

    let chat_id = cb
        .message
        .as_ref()
        .map(|m| m.chat().id)
        .unwrap_or(ChatId(0));
    bot.send_message(chat_id, text)
        .parse_mode(ParseMode::Html)
        .reply_markup(support_keyboard(ticket_id))
        .await?;

    bot.answer_callback_query(cb.id).await?;
    Ok(())
}

/// Тикет по номеру (`support:ticket:<id>`): владелец пишет в него, админ
/// смотрит историю.
pub async fn cb_support_ticket(bot: Bot, cb: CallbackQuery, state: AppState) -> ResponseResult<()> {
    let ticket_id = number_from(cb.data.as_deref(), "support:ticket:");
    let tg_id = cb.from.id.0 as i64;

    let Some(ticket) = support_service::ticket(&state, ticket_id)
        .await
        .unwrap_or(None)
    else {
        bot.answer_callback_query(cb.id)
            .text("Обращение не найдено")
            .show_alert(true)
            .await?;
        return Ok(());
    };

    let owner_tg = support_service::ticket_owner_tg_id(&state, ticket_id)
        .await
        .unwrap_or(None);
    let is_owner = owner_tg == Some(tg_id);
    let is_admin = support_service::is_admin(&state, tg_id).await;

    if !(is_owner || is_admin) {
        bot.answer_callback_query(cb.id)
            .text("Обращение не найдено")
            .show_alert(true)
            .await?;
        return Ok(());
    }

    if is_owner {
        fsm_set(&state, tg_id, FSM_SUPPORT_TICKET, &ticket_id.to_string())
            .await
            .ok();
    }

    let messages = support_service::ticket_messages(&state, ticket_id, HISTORY_LIMIT)
        .await
        .unwrap_or_default();

    let mut text = format!("{} <b>Тикет #{ticket_id}</b>\n", ce(&SUPPORT));
    let state_text = if ticket.status == support_service::STATUS_CLOSED {
        "закрыт"
    } else {
        "открыт"
    };
    text.push_str(&format!("Статус: {state_text}\n"));
    text.push_str(&format!("Открыт: {}\n", short_time(&ticket.created_at)));
    if let Some(closed) = ticket.closed_at.as_deref() {
        text.push_str(&format!("Закрыт: {}\n", short_time(closed)));
    }
    if let Some(order) = ticket.order_id {
        text.push_str(&format!("Заказ: #{order}\n"));
    }
    if let Some(admin) = ticket.admin_id {
        text.push_str(&format!("Отвечает админ: #{admin}\n"));
    }
    text.push('\n');
    if messages.is_empty() {
        text.push_str("Сообщений пока нет.\n\n");
    } else {
        text.push_str(&tail_chars(&render_ticket_history(&messages), 2500));
        text.push('\n');
    }
    text.push_str(if is_admin {
        "Ответь в чате с пометкой [Тикет #N] — сообщение уйдёт пользователю."
    } else {
        "Пиши сюда — сообщение уйдёт админу."
    });

    let chat_id = cb
        .message
        .as_ref()
        .map(|m| m.chat().id)
        .unwrap_or(ChatId(0));
    bot.send_message(chat_id, tail_chars(&text, SEND_LIMIT))
        .parse_mode(ParseMode::Html)
        .reply_markup(ticket_keyboard(ticket_id, is_admin))
        .await?;

    bot.answer_callback_query(cb.id).await?;
    Ok(())
}

/// Закрыть обращение (`support:close:<id>`).
///
/// Админу закрывает тикет (статус и время закрытия). Владелец только выходит
/// из диалога — тикет остаётся открытым, чтобы админ мог дочитать переписку.
pub async fn cb_support_close(bot: Bot, cb: CallbackQuery, state: AppState) -> ResponseResult<()> {
    let ticket_id = number_from(cb.data.as_deref(), "support:close:");
    let tg_id = cb.from.id.0 as i64;

    let is_admin = support_service::is_admin(&state, tg_id).await;
    let text = if is_admin {
        let admin_id = crate::services::profile::upsert_user(
            &state,
            tg_id,
            cb.from.username.clone(),
            Some(cb.from.first_name.clone()),
            cb.from.last_name.clone(),
        )
        .await
        .unwrap_or(0);

        let closed = support_service::close_ticket(&state, ticket_id, admin_id)
            .await
            .unwrap_or(false);
        if closed {
            format!("{} Тикет #{ticket_id} закрыт.", ce(&SUCCESS))
        } else {
            format!("{} Тикет #{ticket_id} уже закрыт.", ce(&QUESTION))
        }
    } else {
        fsm_del(&state, tg_id, FSM_SUPPORT_TICKET).await.ok();
        format!(
            "{} Диалог поддержки закрыт. Тикет #{ticket_id} остаётся открытым для админа.",
            ce(&SUPPORT)
        )
    };

    let chat_id = cb
        .message
        .as_ref()
        .map(|m| m.chat().id)
        .unwrap_or(ChatId(0));
    bot.send_message(chat_id, text)
        .parse_mode(ParseMode::Html)
        .reply_markup(back_to_menu())
        .await?;

    bot.answer_callback_query(cb.id).await?;
    Ok(())
}

/// Сообщение пользователя в тикет поддержки.
pub async fn msg_support(bot: Bot, msg: Message, state: AppState) -> ResponseResult<()> {
    let Some(tg_id) = msg.from.as_ref().map(|u| u.id.0 as i64) else {
        return Ok(());
    };
    let Ok(Some(ticket_raw)) = fsm_get(&state, tg_id, FSM_SUPPORT_TICKET).await else {
        return Ok(());
    };
    let Ok(ticket_id) = ticket_raw.parse::<i32>() else {
        return Ok(());
    };

    if is_forward(&msg) {
        bot.send_message(
            msg.chat.id,
            format!(
                "{} Форварды не принимаются. Напиши своими словами.",
                ce(&NOENTRY)
            ),
        )
        .parse_mode(ParseMode::Html)
        .await?;
        return Ok(());
    }

    // Антифлуд: копия каждого сообщения уходит всем админам.
    if !support_service::rate_limit_ok(&state, ticket_id, support_service::ROLE_USER).await {
        bot.send_message(
            msg.chat.id,
            format!(
                "{} Слишком часто. Напиши через минуту — обращение никуда не денется.",
                ce(&HOURGLASS)
            ),
        )
        .parse_mode(ParseMode::Html)
        .await?;
        return Ok(());
    }

    let Some(ctype) = chat_service::content_type_of(&msg) else {
        bot.send_message(
            msg.chat.id,
            format!(
                "{} Могу передать только текст, фото, видео, документ или голосовое.",
                ce(&QUESTION)
            ),
        )
        .parse_mode(ParseMode::Html)
        .await?;
        return Ok(());
    };

    let raw_text = if ctype == chat_service::ContentType::Text {
        msg.text()
    } else {
        msg.caption()
    };
    let masked = raw_text.map(chat_service::mask_contacts);
    let file_id = chat_service::extract_file_id(&msg);

    if let Err(e) = support_service::save_message(
        &state,
        ticket_id,
        support_service::ROLE_USER,
        ctype.as_str(),
        masked.as_deref(),
        file_id.as_deref(),
    )
    .await
    {
        warn!("не удалось сохранить сообщение в тикет #{ticket_id}: {e}");
        bot.send_message(
            msg.chat.id,
            format!(
                "{} Не получилось отправить сообщение. Попробуй ещё раз.",
                ce(&ERROR)
            ),
        )
        .parse_mode(ParseMode::Html)
        .await?;
        return Ok(());
    }

    // Админам уходит копия с пометкой тикета — по ней они и отвечают.
    for admin in support_service::all_admin_tg_ids(&state).await {
        let notice = format!("{} [Тикет #{ticket_id}] Пользователь:", ce(&SUPPORT));
        let outcome = deliver(
            &bot,
            admin,
            &notice,
            ctype,
            masked.as_deref(),
            file_id.as_deref(),
        )
        .await;
        if let Err(e) = outcome {
            warn!("не удалось доставить сообщение тикета #{ticket_id} админу {admin}: {e}");
        }
    }

    bot.send_message(
        msg.chat.id,
        format!("{} Сообщение отправлено в поддержку.", ce(&SUCCESS)),
    )
    .parse_mode(ParseMode::Html)
    .await?;

    Ok(())
}

/// Ответ админа по тикету: обычное сообщение с пометкой `[Тикет #N]`.
///
/// True — сообщение относилось к тикету (отправлено или отклонено с ответом),
/// false — админ писал не в обращение, обработчик его не трогал.
pub async fn msg_ticket_reply(bot: Bot, msg: Message, state: AppState) -> ResponseResult<bool> {
    let Some(tg_id) = msg.from.as_ref().map(|u| u.id.0 as i64) else {
        return Ok(false);
    };
    if !support_service::is_admin(&state, tg_id).await {
        return Ok(false);
    }

    let raw_text = msg
        .text()
        .map(str::to_string)
        .or_else(|| msg.caption().map(str::to_string));
    let Some(raw_text) = raw_text else {
        return Ok(false);
    };

    // Пометка тикета может быть в самом сообщении админа или в том, на которое
    // он ответил: тогда текстом ответа остаётся всё сообщение.
    let (ticket_id, body) = match extract_ticket_marker(&raw_text) {
        Some(pair) => pair,
        None => match msg
            .reply_to_message()
            .and_then(|m| m.text())
            .and_then(extract_ticket_marker)
        {
            Some((id, _)) => (id, raw_text.clone()),
            None => return Ok(false),
        },
    };

    let ticket = support_service::ticket(&state, ticket_id)
        .await
        .unwrap_or(None);
    let owner_tg = support_service::ticket_owner_tg_id(&state, ticket_id)
        .await
        .unwrap_or(None);

    let closed = match (&ticket, owner_tg) {
        (Some(ticket), Some(_)) => ticket.status != support_service::STATUS_OPEN,
        _ => true,
    };
    if closed {
        bot.send_message(
            msg.chat.id,
            format!("{} Обращение не найдено или уже закрыто.", ce(&ERROR)),
        )
        .parse_mode(ParseMode::Html)
        .await?;
        return Ok(true);
    }
    let Some(owner_tg) = owner_tg else {
        return Ok(true);
    };

    let masked = chat_service::mask_contacts(&body);
    let admin_id = crate::services::profile::upsert_user(
        &state,
        tg_id,
        msg.from.as_ref().and_then(|u| u.username.clone()),
        msg.from.as_ref().map(|u| u.first_name.clone()),
        msg.from.as_ref().and_then(|u| u.last_name.clone()),
    )
    .await
    .unwrap_or(0);

    let ctype = chat_service::content_type_of(&msg).unwrap_or(chat_service::ContentType::Text);
    let file_id = chat_service::extract_file_id(&msg);

    if let Err(e) = support_service::save_message(
        &state,
        ticket_id,
        support_service::ROLE_ADMIN,
        ctype.as_str(),
        Some(masked.as_str()),
        file_id.as_deref(),
    )
    .await
    {
        warn!("не удалось сохранить ответ админа по тикету #{ticket_id}: {e}");
        bot.send_message(
            msg.chat.id,
            format!("{} Не получилось отправить ответ.", ce(&ERROR)),
        )
        .parse_mode(ParseMode::Html)
        .await?;
        return Ok(true);
    }
    if admin_id > 0 {
        support_service::assign_admin(&state, ticket_id, admin_id)
            .await
            .ok();
    }

    let prefix = format!("{} Поддержка:", ce(&SUPPORT));
    if deliver(
        &bot,
        owner_tg,
        &prefix,
        ctype,
        Some(masked.as_str()),
        file_id.as_deref(),
    )
    .await
    .is_err()
    {
        bot.send_message(
            msg.chat.id,
            format!("{} Не удалось доставить ответ.", ce(&ERROR)),
        )
        .parse_mode(ParseMode::Html)
        .await?;
        return Ok(true);
    }

    bot.send_message(
        msg.chat.id,
        format!(
            "{} Ответ отправлен пользователю (тикет #{ticket_id}).",
            ce(&SUCCESS)
        ),
    )
    .parse_mode(ParseMode::Html)
    .await?;

    Ok(true)
}

/// Пользователь сейчас в переписке по заказу или в обращении в поддержку.
///
/// По этому признаку `bot.rs` отдаёт сюда и медиа (фото, голос, файл), а не
/// только текст — иначе присланный в чат документ молча пропадал.
pub async fn is_active(state: &AppState, tg_id: i64) -> bool {
    fsm_get(state, tg_id, FSM_CHAT_ORDER)
        .await
        .ok()
        .flatten()
        .is_some()
        || fsm_get(state, tg_id, FSM_SUPPORT_TICKET)
            .await
            .ok()
            .flatten()
            .is_some()
}

/// Любой текст пользователя, пока он «в разговоре»: переписка заказа или обращение
/// в поддержку. False — ни один режим не активен, сообщение идёт дальше по маршруту.
///
/// Порядок важен: режим переписки перекрывает админский ответ в тикет, потому что
/// админ мог открыть чат заказа и не выйти из него.
pub async fn msg_text(bot: Bot, msg: Message, state: AppState) -> ResponseResult<bool> {
    let Some(tg_id) = msg.from.as_ref().map(|u| u.id.0 as i64) else {
        return Ok(false);
    };

    if fsm_get(&state, tg_id, FSM_CHAT_ORDER)
        .await
        .ok()
        .flatten()
        .is_some()
    {
        msg_chat(bot, msg, state).await?;
        return Ok(true);
    }
    if fsm_get(&state, tg_id, FSM_SUPPORT_TICKET)
        .await
        .ok()
        .flatten()
        .is_some()
    {
        msg_support(bot, msg, state).await?;
        return Ok(true);
    }
    msg_ticket_reply(bot, msg, state).await
}

/// Клавиатура открытого обращения.
fn support_keyboard(ticket_id: i32) -> InlineKeyboardMarkup {
    kb(vec![
        vec![btn(
            &CLOSE,
            "Выйти из обращения",
            &format!("support:close:{ticket_id}"),
        )],
        vec![btn(&BACK, "В главное меню", "menu")],
    ])
}

/// Клавиатура тикета: у админа есть «Закрыть тикет», у пользователя — выход.
fn ticket_keyboard(ticket_id: i32, is_admin: bool) -> InlineKeyboardMarkup {
    let mut rows = Vec::new();
    if is_admin {
        rows.push(vec![btn(
            &CLOSE,
            "Закрыть тикет",
            &format!("support:close:{ticket_id}"),
        )]);
    } else {
        rows.push(vec![btn(
            &CLOSE,
            "Выйти из обращения",
            &format!("support:close:{ticket_id}"),
        )]);
    }
    rows.push(vec![btn(&BACK, "В главное меню", "menu")]);
    kb(rows)
}

/// Переписка в тикете в виде текста.
fn render_ticket_history(messages: &[support_service::SupportMessage]) -> String {
    let mut out = String::new();
    for message in messages {
        let who = if message.sender_role == support_service::ROLE_ADMIN {
            format!("{} Поддержка:", ce(&SUPPORT))
        } else {
            format!("{} Пользователь:", ce(&USER))
        };
        let body = match message.text.as_deref() {
            Some(text) if !text.trim().is_empty() => esc(text),
            _ => format!(
                "({})",
                chat_service::ContentType::from_db(&message.content_type).label()
            ),
        };
        out.push_str(&format!(
            "{} — {who}: {body}\n\n",
            short_time(&message.created_at)
        ));
    }
    out
}

// ============================================================
// ОБЩИЕ ХЕЛПЕРЫ
// ============================================================

/// Доставить сообщение второй стороне: текст или медиа с подписью.
async fn deliver(
    bot: &Bot,
    target: i64,
    prefix: &str,
    ctype: chat_service::ContentType,
    text: Option<&str>,
    file_id: Option<&str>,
) -> Result<(), String> {
    let chat = ChatId(target);
    let body = text.map(esc).unwrap_or_default();
    let caption = if body.is_empty() {
        prefix.to_string()
    } else {
        format!("{prefix} {body}")
    };
    // Лимиты Telegram: 4096 символа в сообщении и 1024 в подписи к медиа.
    // Длинное письмо от покупателя иначе не уйдёт вовсе, и вторая сторона так
    // и не узнает о сообщении.
    let text_body = limit(&caption, SEND_LIMIT);
    let media_caption = limit(&caption, CAPTION_LIMIT);

    let outcome: Result<(), String> = match ctype {
        chat_service::ContentType::Text => bot
            .send_message(chat, text_body.as_str())
            .parse_mode(ParseMode::Html)
            .await
            .map(|_| ())
            .map_err(|e| e.to_string()),
        chat_service::ContentType::Photo => match file_id {
            Some(id) => bot
                .send_photo(chat, InputFile::file_id(FileId(id.to_string())))
                .caption(media_caption.clone())
                .parse_mode(ParseMode::Html)
                .await
                .map(|_| ())
                .map_err(|e| e.to_string()),
            None => Err("у фото нет file_id".to_string()),
        },
        chat_service::ContentType::Video => match file_id {
            Some(id) => bot
                .send_video(chat, InputFile::file_id(FileId(id.to_string())))
                .caption(media_caption.clone())
                .parse_mode(ParseMode::Html)
                .await
                .map(|_| ())
                .map_err(|e| e.to_string()),
            None => Err("у видео нет file_id".to_string()),
        },
        chat_service::ContentType::Document => match file_id {
            Some(id) => bot
                .send_document(chat, InputFile::file_id(FileId(id.to_string())))
                .caption(media_caption.clone())
                .parse_mode(ParseMode::Html)
                .await
                .map(|_| ())
                .map_err(|e| e.to_string()),
            None => Err("у документа нет file_id".to_string()),
        },
        chat_service::ContentType::Voice => match file_id {
            Some(id) => bot
                .send_voice(chat, InputFile::file_id(FileId(id.to_string())))
                .caption(media_caption.clone())
                .parse_mode(ParseMode::Html)
                .await
                .map(|_| ())
                .map_err(|e| e.to_string()),
            None => Err("у голосового нет file_id".to_string()),
        },
    };

    if let Err(e) = &outcome {
        warn!("не удалось доставить сообщение: {e}");
    }
    outcome
}

/// Последние `max` символов текста — начало длинной переписки не влезет в
/// одно сообщение Telegram.
fn tail_chars(text: &str, max: usize) -> String {
    let count = text.chars().count();
    if count <= max {
        return text.to_string();
    }
    text.chars().skip(count - max).collect()
}

/// Время сообщения покороче: `2026-11-04T12:30:00Z` → `04.11 12:30`.
fn short_time(raw: &str) -> String {
    let chars: Vec<char> = raw.chars().collect();
    if chars.len() < 16 {
        return raw.to_string();
    }
    let stamp: String = chars[..16].iter().collect();
    format!("{}.{} {}", &stamp[8..10], &stamp[5..7], &stamp[11..16])
}

/// Число из callback-данных: `chat:open:12` → 12.
fn number_from(data: Option<&str>, prefix: &str) -> i32 {
    data.and_then(|d| d.strip_prefix(prefix))
        .and_then(|s| s.parse::<i32>().ok())
        .unwrap_or(0)
}

/// Форвард или репост — в переписке и поддержке их не принимаем.
fn is_forward(msg: &Message) -> bool {
    msg.forward_date().is_some()
        || msg.forward_from_user().is_some()
        || msg.forward_from_chat().is_some()
}

/// Вытащить пометку `[Тикет #N]` из текста. Возвращает номер тикета и текст
/// без пометки.
fn extract_ticket_marker(text: &str) -> Option<(i32, String)> {
    let chars: Vec<char> = text.chars().collect();
    let marker: Vec<char> = "[тикет #".chars().collect();
    let marker_len = marker.len();

    let mut start = None;
    let mut i = 0usize;
    while i + marker_len <= chars.len() {
        let same = chars[i..i + marker_len]
            .iter()
            .zip(marker.iter())
            .all(|(a, b)| a.to_lowercase().eq(b.to_lowercase()));
        if same {
            start = Some(i);
            break;
        }
        i += 1;
    }
    let start = start?;

    let mut j = start + marker_len;
    let mut digits = String::new();
    while j < chars.len() && chars[j].is_ascii_digit() {
        digits.push(chars[j]);
        j += 1;
    }
    if digits.is_empty() {
        return None;
    }
    let ticket_id: i32 = digits.parse().ok()?;

    let mut cut = j;
    if j < chars.len() && chars[j] == ']' {
        cut = j + 1;
    }

    let mut cleaned: String = chars[..start].iter().collect();
    cleaned.extend(chars[cut..].iter());
    Some((ticket_id, cleaned.trim().to_string()))
}
