//! Экраны исполнителя: заявка, заказы, отмена, арбитраж, рейтинг (ТЗ 7.5, 7.11).
//!
//! Логика экранов живёт здесь, а маршруты подключает координатор в `src/bot.rs`:
//! обработчики ничего не знают о том, как именно их вызвали.
//!
//! Тексты — без unicode-эмодзи: иконки берутся из реестра `crate::emojis`
//! через `ce(...)`, пользовательский текст экранируется.

use teloxide::prelude::*;
use teloxide::types::{ButtonStyle, ChatId, InlineKeyboardMarkup, ParseMode, UserId};
use tracing::{error, info, warn};

use crate::config::Settings;
use crate::emojis::*;
use crate::keyboards::*;
use crate::services::executors as exec_svc;
use crate::services::{
    admin as admin_svc, orders as orders_svc, profile, rating, semi, settings, AppState,
};

// ============================================================
// КЛЮЧИ FSM
// ============================================================

/// Текущий шаг анкеты: experience | hours | skills | review.
pub const FSM_APPLY_STEP: &str = "exec_apply_step";
/// Ответ «опыт».
pub const FSM_APPLY_EXPERIENCE: &str = "exec_apply_experience";
/// Ответ «сколько часов в день».
pub const FSM_APPLY_HOURS: &str = "exec_apply_hours";
/// Ответ «какие заказы готовы выполнять».
pub const FSM_APPLY_SKILLS: &str = "exec_apply_skills";
/// Пользователь вводит, сколько очков рейтинга купить.
pub const FSM_RATING_QTY: &str = "exec_rating_qty";
/// Заказ, по которому открывается арбитраж.
pub const FSM_ARB_ORDER: &str = "exec_arb_order";
/// Кто открывает арбитраж: buyer | executor | admin.
pub const FSM_ARB_ROLE: &str = "exec_arb_role";
/// Пользователь, которому админ правит рейтинг.
pub const FSM_ADMIN_RATING_USER: &str = "adm_exec_rating_user";

/// Режимы, которые читают следующее сообщение человека.
///
/// Живым должен быть ровно один: иначе «причина арбитража», набранная после
/// вопроса «сколько очков купить», уезжала в проверку числа, а админ, вошедший
/// в решение по спору, терял комментарий в анкете.
const INPUT_MODES: &[&str] = &[
    FSM_APPLY_STEP,
    FSM_RATING_QTY,
    FSM_ARB_ORDER,
    FSM_ADMIN_RATING_USER,
    crate::handlers::arbitration::FSM_ARB_DECISION,
];

/// Войти в режим ввода: снять чужие режимы и поставить свой.
pub(crate) async fn enter_input_mode(state: &AppState, tg_id: i64, mode: &str, value: &str) {
    for key in INPUT_MODES {
        if *key != mode {
            admin_svc::fsm_del(state, tg_id, key).await.ok();
        }
    }
    admin_svc::fsm_set(state, tg_id, mode, value).await.ok();
}

// ============================================================
// МЕЛОЧИ
// ============================================================

/// Экранировать пользовательский текст, чтобы он не ломал HTML.
use crate::html::{esc, fit, limit};

/// Ответить на колбэк. Текст показываем всплывающим окном — так его видно сразу.
async fn ack(bot: &Bot, cb: &CallbackQuery, text: Option<&str>) {
    let request = bot.answer_callback_query(cb.id.clone());
    let request = match text {
        Some(t) => request.text(crate::html::popup(t)).show_alert(true),
        None => request,
    };
    if let Err(e) = request.await {
        warn!("не ответили на колбэк: {e}");
    }
}

/// Перерисовать сообщение, из которого пришёл колбэк.
async fn edit(bot: &Bot, cb: &CallbackQuery, text: String, markup: InlineKeyboardMarkup) {
    let Some(msg) = cb.message.as_ref() else {
        return;
    };
    if let Err(e) = bot
        .edit_message_text(msg.chat().id, msg.id())
        .text(text)
        .parse_mode(ParseMode::Html)
        .reply_markup(markup)
        .await
    {
        // «message is not modified» — обычное дело при повторном нажатии.
        warn!("не перерисовали сообщение: {e}");
    }
}

/// Написать пользователю в личку.
async fn notify(bot: &Bot, tg_id: i64, text: &str, markup: Option<InlineKeyboardMarkup>) {
    let request = bot
        .send_message(ChatId(tg_id), text.to_string())
        .parse_mode(ParseMode::Html);
    let request = match markup {
        Some(m) => request.reply_markup(m),
        None => request,
    };
    if let Err(e) = request.await {
        warn!("не отправили сообщение {tg_id}: {e}");
    }
}

/// Уведомить всех админов. Рассылкой занимается фоновая задача бота.
async fn notify_admins(state: &AppState, text: &str) {
    // Анкета отвечает текстом пользователя: экранированные `<` раздувают
    // сообщение, и оно не влезает в лимит Telegram — админы заявку не увидят.
    if let Err(e) = state.alerts.send(crate::html::fit(text)) {
        warn!("уведомление админам не ушло: {e}");
    }
}

/// Число из callback_data по префиксу.
fn cb_number(cb: &CallbackQuery, prefix: &str) -> i32 {
    cb.data
        .as_deref()
        .and_then(|data| data.strip_prefix(prefix))
        .and_then(|rest| rest.parse().ok())
        .unwrap_or(0)
}

/// Зарегистрировать пользователя и вернуть его внутренний id.
async fn ensure_user(
    state: &AppState,
    tg_id: i64,
    username: Option<String>,
    first_name: Option<String>,
    last_name: Option<String>,
) -> Result<i32, sqlx::Error> {
    profile::upsert_user(state, tg_id, username, first_name, last_name).await
}

/// Чат, из которого пришёл колбэк.
fn cb_chat_of(cb: &CallbackQuery) -> Option<ChatId> {
    cb.message.as_ref().map(|msg| msg.chat().id)
}

// ============================================================
// ЗАЯВКА В ИСПОЛНИТЕЛИ
// ============================================================

/// Начать анкету: «Стать исполнителем».
pub async fn cb_exec_apply(bot: Bot, cb: CallbackQuery, state: AppState) -> ResponseResult<()> {
    let tg_id = cb.from.id.0 as i64;
    let user = match ensure_user(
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
            error!("пользователя {tg_id} не записали: {e}");
            ack(&bot, &cb, Some("Не удалось начать заявку. Попробуй позже.")).await;
            return Ok(());
        }
    };

    match profile::get_profile(&state, user).await {
        Ok(p) if p.is_executor => {
            ack(&bot, &cb, Some("Ты уже исполнитель.")).await;
            return Ok(());
        }
        Err(e) => error!("профиль {user} не прочитали: {e}"),
        Ok(_) => {}
    }

    match exec_svc::pending_application_id(&state, user).await {
        Ok(Some(_)) => {
            ack(&bot, &cb, Some("Заявка уже подана — ждём решения админа.")).await;
            return Ok(());
        }
        Err(e) => error!("заявки {user} не прочитали: {e}"),
        Ok(None) => {}
    }

    // Анкета уже начата — второй тап по кнопке не должен стирать ответы,
    // которые человек уже написал. Возвращаем к текущему вопросу.
    let step = admin_svc::fsm_get(&state, tg_id, FSM_APPLY_STEP)
        .await
        .ok()
        .flatten();

    if let Some(step) = step {
        let Some(chat_id) = cb_chat_of(&cb) else {
            ack(
                &bot,
                &cb,
                Some("Открой бота в чате и нажми кнопку ещё раз."),
            )
            .await;
            return Ok(());
        };

        let resumed = if step == "review" {
            send_review(&bot, &state, tg_id, chat_id).await
        } else {
            bot.send_message(
                chat_id,
                format!(
                    "{} Анкета уже начата. {question}",
                    ce(&EXECUTORS),
                    question = apply_question(&step)
                ),
            )
            .parse_mode(ParseMode::Html)
            .await
            .map(|_| ())
        };

        if let Err(e) = resumed {
            error!("анкету не показали: {e}");
        }

        ack(&bot, &cb, None).await;
        return Ok(());
    }

    // Анкета с нуля: прежние шаги могли остаться от прошлой попытки.
    for key in [
        FSM_APPLY_STEP,
        FSM_APPLY_EXPERIENCE,
        FSM_APPLY_HOURS,
        FSM_APPLY_SKILLS,
    ] {
        admin_svc::fsm_del(&state, tg_id, key).await.ok();
    }
    enter_input_mode(&state, tg_id, FSM_APPLY_STEP, "experience").await;

    let Some(chat_id) = cb_chat_of(&cb) else {
        ack(
            &bot,
            &cb,
            Some("Открой бота в чате и нажми кнопку ещё раз."),
        )
        .await;
        return Ok(());
    };

    bot.send_message(
        chat_id,
        format!(
            "{} <b>Заявка в исполнители NyxShop</b>\n\nАнкета из трёх коротких вопросов.\n\n{}",
            ce(&EXECUTORS),
            apply_question("experience")
        ),
    )
    .parse_mode(ParseMode::Html)
    .await?;

    ack(&bot, &cb, None).await;
    Ok(())
}

/// Вопрос шага анкеты. Один источник: его показывает и переход к шагу, и
/// повторное нажатие кнопки «Стать исполнителем» — иначе человек видел бы два
/// разных вопроса об одном и том же шаге.
fn apply_question(step: &str) -> &'static str {
    match step {
        "hours" => "<b>Шаг 2/3.</b> Сколько часов в день реально свободен для заказов? Например: 4 или 2-6",
        "skills" => "<b>Шаг 3/3.</b> Какие типы заказов готов выполнять?\n\nНапример: верификации сервисов, метки РКН на каналы, scam-метки.",
        "review" => "Анкета собрана — осталось проверить её и отправить.",
        _ => "<b>Шаг 1/3.</b> Расскажи про опыт: что уже делал и как давно работаешь с цифровыми товарами?",
    }
}

/// Ответ на первый вопрос: опыт.
async fn msg_apply_experience(
    bot: &Bot,
    msg: &Message,
    state: &AppState,
    tg_id: i64,
    text: &str,
) -> ResponseResult<()> {
    if text.chars().count() < 3 {
        bot.send_message(msg.chat.id, "Расскажи хотя бы пару слов об опыте:")
            .await?;
        return Ok(());
    }

    let value: String = text.chars().take(1000).collect();
    admin_svc::fsm_set(state, tg_id, FSM_APPLY_EXPERIENCE, &value)
        .await
        .ok();
    admin_svc::fsm_set(state, tg_id, FSM_APPLY_STEP, "hours")
        .await
        .ok();

    bot.send_message(msg.chat.id, apply_question("hours"))
        .parse_mode(ParseMode::Html)
        .await?;
    Ok(())
}

/// Часы в текст анкеты: 4.00 → «4», 2.5 → «2.5».
fn trim_hours(value: f64) -> String {
    let text = format!("{value:.2}");
    text.trim_end_matches('0').trim_end_matches('.').to_string()
}

/// Ответ на второй вопрос: часов в день.
async fn msg_apply_hours(
    bot: &Bot,
    msg: &Message,
    state: &AppState,
    tg_id: i64,
    text: &str,
) -> ResponseResult<()> {
    // Вопрос про часы обязан остаться числом: «много» в анкете админу ни о чём
    // не скажет. Формат тот, что и в вопросе: «4» или вилка «2-6».
    let raw = text.trim().replace(',', ".");
    let (from, to) = match raw.split_once('-') {
        Some((a, b)) => (a.trim(), b.trim()),
        None => (raw.as_str(), raw.as_str()),
    };
    let parsed = |value: &str| value.parse::<f64>().ok();
    let (Some(from), Some(to)) = (parsed(from), parsed(to)) else {
        bot.send_message(msg.chat.id, "Нужно число часов, например 4 или 2-6:")
            .await?;
        return Ok(());
    };
    let (from, to) = (from.min(to), from.max(to));
    if !(from >= 1.0 && to <= 24.0) {
        bot.send_message(
            msg.chat.id,
            "В сутках 24 часа. Напиши от 1 до 24 — можно вилкой, например 2-6:",
        )
        .await?;
        return Ok(());
    }

    let value = if (from - to).abs() < f64::EPSILON {
        trim_hours(from)
    } else {
        format!("{from}–{to}")
    };
    admin_svc::fsm_set(state, tg_id, FSM_APPLY_HOURS, &value)
        .await
        .ok();
    admin_svc::fsm_set(state, tg_id, FSM_APPLY_STEP, "skills")
        .await
        .ok();

    bot.send_message(msg.chat.id, apply_question("skills"))
        .parse_mode(ParseMode::Html)
        .await?;
    Ok(())
}

/// Ответ на третий вопрос: навыки. Дальше — проверка анкеты перед отправкой.
async fn msg_apply_skills(
    bot: &Bot,
    msg: &Message,
    state: &AppState,
    tg_id: i64,
    text: &str,
) -> ResponseResult<()> {
    if text.chars().count() < 3 {
        bot.send_message(msg.chat.id, "Уточни, что готов выполнять:")
            .await?;
        return Ok(());
    }

    let value: String = text.chars().take(1000).collect();
    admin_svc::fsm_set(state, tg_id, FSM_APPLY_SKILLS, &value)
        .await
        .ok();
    admin_svc::fsm_set(state, tg_id, FSM_APPLY_STEP, "review")
        .await
        .ok();

    send_review(bot, state, tg_id, msg.chat.id).await
}

/// Экран проверки анкеты: ответы из FSM + правила + кнопки.
///
/// Отдельная функция, потому что на него попадаем двумя дорогами: после третьего
/// ответа и повторным нажатием «Стать исполнителем» на шаге проверки. Второй
/// случай без пересборки экрана был тупиком: текст показывали, а кнопок «отправить
/// заявку» человек не видел.
async fn send_review(
    bot: &Bot,
    state: &AppState,
    tg_id: i64,
    chat_id: ChatId,
) -> ResponseResult<()> {
    let experience = admin_svc::fsm_get(state, tg_id, FSM_APPLY_EXPERIENCE)
        .await
        .ok()
        .flatten()
        .unwrap_or_default();
    let hours = admin_svc::fsm_get(state, tg_id, FSM_APPLY_HOURS)
        .await
        .ok()
        .flatten()
        .unwrap_or_default();
    let skills = admin_svc::fsm_get(state, tg_id, FSM_APPLY_SKILLS)
        .await
        .ok()
        .flatten()
        .unwrap_or_default();
    let rules = settings::text(state, "executor_rules_text").await;

    bot.send_message(
        chat_id,
        fit(&format!(
            "{} <b>Проверь анкету</b>\n\n1. Опыт: {}\n2. Часов в день: {}\n3. Заказы: {}\n\n{}\n\nОтправляя заявку, соглашаешься с правилами выше.",
            ce(&RULES),
            // Правила сами по себе ~2,3 тыс. знаков, ответы по тысяче: без запаса
            // экран упирается в 4096 и не уходит вовсе, а FSM уже ждёт нажатия
            // кнопки, которой человек не видел.
            esc(&limit(&experience, 400)),
            esc(&limit(&hours, 60)),
            esc(&limit(&skills, 400)),
            limit(&rules, 2000)
        )),
    )
    .parse_mode(ParseMode::Html)
    .reply_markup(kb(vec![
        vec![btn_color(
                &CHECK,
                ButtonStyle::Success,
                "Отправить заявку",
                "exec:apply:confirm",
            )],
        vec![btn_color(
                &CROSS,
                ButtonStyle::Danger,
                "Отменить",
                "exec:apply:cancel",
            )],
    ]))
    .await?;

    Ok(())
}

/// Отправить заявку админам.
pub async fn cb_exec_apply_confirm(
    bot: Bot,
    cb: CallbackQuery,
    state: AppState,
) -> ResponseResult<()> {
    let tg_id = cb.from.id.0 as i64;

    let experience = admin_svc::fsm_get(&state, tg_id, FSM_APPLY_EXPERIENCE)
        .await
        .ok()
        .flatten()
        .unwrap_or_default();
    let hours = admin_svc::fsm_get(&state, tg_id, FSM_APPLY_HOURS)
        .await
        .ok()
        .flatten()
        .unwrap_or_default();
    let skills = admin_svc::fsm_get(&state, tg_id, FSM_APPLY_SKILLS)
        .await
        .ok()
        .flatten()
        .unwrap_or_default();

    if experience.trim().is_empty() {
        // Ответы живут FSM_TTL_MINUTES и протухают по одному ключу: шаг «review»
        // мог пережить опыт, часы и навыки. Один лишь текст «сначала заполни
        // анкету» был тупиком — человек стоял перед кнопкой, которая никогда не
        // сработает. Сбрасываем анкету и ведём её заново.
        for key in [
            FSM_APPLY_STEP,
            FSM_APPLY_EXPERIENCE,
            FSM_APPLY_HOURS,
            FSM_APPLY_SKILLS,
        ] {
            admin_svc::fsm_del(&state, tg_id, key).await.ok();
        }
        enter_input_mode(&state, tg_id, FSM_APPLY_STEP, "experience").await;

        if let Some(chat_id) = cb_chat_of(&cb) {
            bot.send_message(
                chat_id,
                format!(
                    "{} Ответы анкеты протухли, пока ты думал. Начнём заново.\n\n{}",
                    ce(&EXECUTORS),
                    apply_question("experience")
                ),
            )
            .parse_mode(ParseMode::Html)
            .await?;
        }

        ack(&bot, &cb, None).await;
        return Ok(());
    }

    let user = match ensure_user(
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
            error!("пользователя {tg_id} не записали: {e}");
            ack(
                &bot,
                &cb,
                Some("Не удалось отправить заявку. Попробуй позже."),
            )
            .await;
            return Ok(());
        }
    };

    if let Ok(Some(_)) = exec_svc::pending_application_id(&state, user).await {
        ack(&bot, &cb, Some("Заявка уже подана — ждём решения админа.")).await;
        return Ok(());
    }

    let answers = exec_svc::Answers {
        experience: experience.clone(),
        hours: hours.clone(),
        skills: skills.clone(),
    };

    match exec_svc::create_application(&state, user, &answers).await {
        Ok(application_id) => {
            notify_admins(
                &state,
                &format!(
                    "Новая заявка в исполнители\n\nПользователь: {} (@{}, tg_id={})\n1. Опыт: {}\n2. Часов в день: {}\n3. Заказы: {}\n\nЗаявка #{}. Откройте: Админ-панель {} Исполнители.",
                    esc(&cb.from.first_name.clone()),
                    esc(&cb.from.username.clone().unwrap_or_else(|| "—".to_string())),
                    tg_id,
                    esc(&experience),
                    esc(&hours),
                    esc(&skills),
                    application_id,
                    ce(&ARROW)
                ),
            )
            .await;

            for key in [
                FSM_APPLY_STEP,
                FSM_APPLY_EXPERIENCE,
                FSM_APPLY_HOURS,
                FSM_APPLY_SKILLS,
            ] {
                admin_svc::fsm_del(&state, tg_id, key).await.ok();
            }

            edit(
                &bot,
                &cb,
                format!(
                    "{} Заявка отправлена! Ответ придёт сообщением, когда админ решит.",
                    ce(&SUCCESS)
                ),
                back_to_menu(),
            )
            .await;
        }
        Err(e) => {
            error!("заявку не сохранили: {e}");
            ack(
                &bot,
                &cb,
                Some("Не удалось отправить заявку. Попробуй позже."),
            )
            .await;
        }
    }

    ack(&bot, &cb, None).await;
    Ok(())
}

/// Отменить заполнение анкеты.
pub async fn cb_exec_apply_cancel(
    bot: Bot,
    cb: CallbackQuery,
    state: AppState,
) -> ResponseResult<()> {
    let tg_id = cb.from.id.0 as i64;
    for key in [
        FSM_APPLY_STEP,
        FSM_APPLY_EXPERIENCE,
        FSM_APPLY_HOURS,
        FSM_APPLY_SKILLS,
    ] {
        admin_svc::fsm_del(&state, tg_id, key).await.ok();
    }

    edit(
        &bot,
        &cb,
        format!(
            "{} Заявка отменена. Подать снова можно кнопкой «Стать исполнителем».",
            ce(&CROSS)
        ),
        back_to_menu(),
    )
    .await;

    ack(&bot, &cb, None).await;
    Ok(())
}

// ============================================================
// ЗАКАЗЫ ИСПОЛНИТЕЛЯ
// ============================================================

/// Исполнитель берёт заказ.
pub async fn cb_exec_take(bot: Bot, cb: CallbackQuery, state: AppState) -> ResponseResult<()> {
    let order_id = cb_number(&cb, "exec:take:");
    let tg_id = cb.from.id.0 as i64;

    let user = match ensure_user(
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
            error!("пользователя {tg_id} не записали: {e}");
            ack(&bot, &cb, Some("Не удалось взять заказ. Попробуй позже.")).await;
            return Ok(());
        }
    };

    let profile_row = match profile::get_user_by_tg_id(&state, tg_id).await {
        Ok(Some(p)) => p,
        Ok(None) => {
            ack(&bot, &cb, Some("Не удалось взять заказ. Попробуй позже.")).await;
            return Ok(());
        }
        Err(e) => {
            error!("профиль {user} не прочитали: {e}");
            ack(&bot, &cb, Some("Не удалось взять заказ. Попробуй позже.")).await;
            return Ok(());
        }
    };
    if !profile_row.is_executor {
        ack(&bot, &cb, Some("Ты не исполнитель. Подай заявку в боте.")).await;
        return Ok(());
    }
    if profile_row.is_blocked {
        ack(&bot, &cb, Some("Ты заблокирован. Напиши в поддержку.")).await;
        return Ok(());
    }

    let card = match exec_svc::order_card(&state, order_id).await {
        Ok(Some(card)) => card,
        Ok(None) => {
            ack(&bot, &cb, Some("Заказ не найден.")).await;
            return Ok(());
        }
        Err(e) => {
            error!("заказ #{order_id} не прочитали: {e}");
            ack(&bot, &cb, Some("Не удалось взять заказ. Попробуй позже.")).await;
            return Ok(());
        }
    };

    if card.buyer_id == user {
        ack(&bot, &cb, Some("Нельзя взять свой заказ.")).await;
        return Ok(());
    }
    if card.status != "published" {
        ack(&bot, &cb, Some("Заявку уже взяли или её закрыли.")).await;
        return Ok(());
    }

    let rating_points = profile_row.rating_points as i64;
    if let Err(e) = semi::check_can_take(&state, user, rating_points).await {
        ack(&bot, &cb, Some(&e)).await;
        return Ok(());
    }

    match semi::take_order(&state, order_id, user, rating_points).await {
        Ok(amount) => {
            info!("исполнитель {user} взял заказ #{order_id}");

            // Исполнителю — карточка с кнопками работы.
            notify(
                &bot,
                tg_id,
                &format!(
                    "{} <b>Ты взял заказ #{order_id}</b>\n\nКатегория: {}\nТовар: {}\nК получению: <b>{} USDT</b>\n\nВыполни заказ и нажми «Выполнено».",
                    ce(&EXECUTORS),
                    esc(&card.category_title.clone().unwrap_or_default()),
                    esc(&card.product_title.clone().unwrap_or_default()),
                    crate::money::format_cents(amount)
                ),
                Some(kb(vec![
                    vec![btn_color(
                &DONE,
                ButtonStyle::Primary,
                "Выполнено",
                &format!("exec:done:{order_id}"),
            )],
                    vec![btn(
                &CROSS,
                "Отменить",
                &format!("exec:cancel:{order_id}"),
            )],
                ])),
            )
            .await;

            // Покупателю — кто взял заказ. Псевдоним смотрим после взятия:
            // до него у заказа исполнителя не было вовсе.
            let alias = exec_svc::alias(&state, user)
                .await
                .ok()
                .flatten()
                .unwrap_or_else(|| "Исполнитель".to_string());
            let executor_rating = profile_row.rating_points;
            notify(
                &bot,
                card.buyer_tg_id,
                &format!(
                    "{} Заказ #{order_id} взял {} | рейтинг {executor_rating}",
                    ce(&ORDERS),
                    esc(&alias)
                ),
                Some(kb(vec![vec![btn_color(
                    &CROSS,
                    ButtonStyle::Danger,
                    "Отменить заказ",
                    &format!("cancel:request:{order_id}"),
                )]])),
            )
            .await;

            edit(
                &bot,
                &cb,
                format!(
                    "{} Заказ #{order_id} взят. Сумма к получению: {} USDT",
                    ce(&CHECK),
                    crate::money::format_cents(amount)
                ),
                kb(vec![vec![btn(&BACK, "В главное меню", "menu")]]),
            )
            .await;

            ack(
                &bot,
                &cb,
                Some(&format!("Взял — заказ #{order_id} теперь за тобой")),
            )
            .await;
        }
        Err(e) => {
            warn!("заказ #{order_id} не взяли: {e}");
            ack(&bot, &cb, Some(&e)).await;
        }
    }

    Ok(())
}

/// Исполнитель нажал «Выполнено».
pub async fn cb_exec_done(bot: Bot, cb: CallbackQuery, state: AppState) -> ResponseResult<()> {
    let order_id = cb_number(&cb, "exec:done:");
    let tg_id = cb.from.id.0 as i64;

    let user = match ensure_user(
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
            error!("пользователя {tg_id} не записали: {e}");
            ack(
                &bot,
                &cb,
                Some("Не удалось отметить заказ. Попробуй позже."),
            )
            .await;
            return Ok(());
        }
    };

    if let Err(e) = exec_svc::ensure_active_executor(&state, user).await {
        ack(&bot, &cb, Some(&e)).await;
        return Ok(());
    }

    let card = match exec_svc::order_card(&state, order_id).await {
        Ok(Some(card)) => card,
        Ok(None) => {
            ack(&bot, &cb, Some("Заказ не найден.")).await;
            return Ok(());
        }
        Err(e) => {
            error!("заказ #{order_id} не прочитали: {e}");
            ack(&bot, &cb, Some("Не удалось отметить заказ.")).await;
            return Ok(());
        }
    };

    if card.executor_id != Some(user) {
        ack(&bot, &cb, Some("Это не твой заказ.")).await;
        return Ok(());
    }

    match semi::executor_done(&state, order_id).await {
        Ok(()) => {
            notify(
                &bot,
                card.buyer_tg_id,
                &format!(
                    "{} Исполнитель отметил заказ #{order_id} выполненным.\nПодтверди получение:",
                    ce(&DONE)
                ),
                Some(kb(vec![
                    vec![btn_color(
                        &CHECK,
                        ButtonStyle::Success,
                        "Подтвердить",
                        &format!("confirm:done:{order_id}"),
                    )],
                    vec![btn_color(
                        &ADMIN_ARBITRATION,
                        ButtonStyle::Primary,
                        "Арбитраж",
                        &format!("arb:open:{order_id}"),
                    )],
                ])),
            )
            .await;

            edit(
                &bot,
                &cb,
                format!(
                    "{} Заказ #{order_id} отмечен выполненным. Покупателю отправлен запрос подтверждения.",
                    ce(&DONE)
                ),
                kb(vec![vec![btn(&BACK, "В главное меню", "menu")]]),
            )
            .await;

            ack(&bot, &cb, None).await;
        }
        Err(e) => {
            warn!("заказ #{order_id} не отметили выполненным: {e}");
            ack(&bot, &cb, Some(&e)).await;
        }
    }

    Ok(())
}

/// Исполнитель просит отменить заказ.
pub async fn cb_exec_cancel(bot: Bot, cb: CallbackQuery, state: AppState) -> ResponseResult<()> {
    let order_id = cb_number(&cb, "exec:cancel:");
    let tg_id = cb.from.id.0 as i64;

    let user = match ensure_user(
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
            error!("пользователя {tg_id} не записали: {e}");
            ack(&bot, &cb, Some("Не удалось отменить заказ.")).await;
            return Ok(());
        }
    };

    if let Err(e) = exec_svc::ensure_active_executor(&state, user).await {
        ack(&bot, &cb, Some(&e)).await;
        return Ok(());
    }

    let card = match exec_svc::order_card(&state, order_id).await {
        Ok(Some(card)) => card,
        Ok(None) => {
            ack(&bot, &cb, Some("Заказ не найден.")).await;
            return Ok(());
        }
        Err(e) => {
            error!("заказ #{order_id} не прочитали: {e}");
            ack(&bot, &cb, Some("Не удалось отменить заказ.")).await;
            return Ok(());
        }
    };

    if card.executor_id != Some(user) {
        ack(&bot, &cb, Some("Это не твой заказ.")).await;
        return Ok(());
    }

    match semi::request_cancel(&state, order_id, "executor").await {
        Ok(()) => {
            notify(
                &bot,
                card.buyer_tg_id,
                &format!(
                    "{} Исполнитель предлагает отменить заказ #{order_id}.\nСогласиться — деньги вернутся покупателю, отклонить — работа продолжится.",
                    ce(&HOURGLASS)
                ),
                Some(kb(vec![vec![
                    btn_color(
                        &CHECK,
                        ButtonStyle::Success,
                        "Согласиться",
                        &format!("cancel:accept:{order_id}"),
                    ),
                    btn_color(
                        &CROSS,
                        ButtonStyle::Danger,
                        "Отклонить",
                        &format!("cancel:decline:{order_id}"),
                    ),
                ]])),
            )
            .await;

            edit(
                &bot,
                &cb,
                format!(
                    "{} Запрос отмены по заказу #{order_id} отправлен покупателю.",
                    ce(&HOURGLASS)
                ),
                kb(vec![vec![btn(&BACK, "В главное меню", "menu")]]),
            )
            .await;

            ack(&bot, &cb, None).await;
        }
        Err(e) => {
            warn!("отмену по заказу #{order_id} не отправили: {e}");
            ack(&bot, &cb, Some(&e)).await;
        }
    }

    Ok(())
}

/// Отмена заказа: покупатель или исполнитель нажимает «Отменить».
///
/// До принятия заказа отменять может только покупатель, и деньги возвращаются
/// на баланс. После принятия — это запрос отмены, на который вторая сторона
/// отвечает согласием или отказом.
pub async fn cb_cancel_request(bot: Bot, cb: CallbackQuery, state: AppState) -> ResponseResult<()> {
    let order_id = cb_number(&cb, "cancel:request:");
    let tg_id = cb.from.id.0 as i64;

    let user = match ensure_user(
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
            error!("пользователя {tg_id} не записали: {e}");
            ack(&bot, &cb, Some("Не удалось отменить заказ.")).await;
            return Ok(());
        }
    };

    let card = match exec_svc::order_card(&state, order_id).await {
        Ok(Some(card)) => card,
        Ok(None) => {
            ack(&bot, &cb, Some("Заказ не найден.")).await;
            return Ok(());
        }
        Err(e) => {
            error!("заказ #{order_id} не прочитали: {e}");
            ack(&bot, &cb, Some("Не удалось отменить заказ.")).await;
            return Ok(());
        }
    };

    let is_buyer = card.buyer_id == user;
    let is_executor = card.executor_id == Some(user);
    if !is_buyer && !is_executor {
        ack(&bot, &cb, Some("Ты не участник этого заказа.")).await;
        return Ok(());
    }

    match card.status.as_str() {
        "awaiting_payment" => {
            if !is_buyer {
                ack(&bot, &cb, Some("Неоплаченный заказ отменяет покупатель.")).await;
                return Ok(());
            }
            match orders_svc::cancel_order(&state, order_id, user).await {
                Ok(()) => {
                    edit(
                        &bot,
                        &cb,
                        format!("{} Заказ #{order_id} отменён.", ce(&CROSS)),
                        kb(vec![vec![btn(&BACK, "Мои заказы", "orders:list:0")]]),
                    )
                    .await;
                }
                Err(e) => ack(&bot, &cb, Some(&e)).await,
            }
        }
        "published" => {
            if !is_buyer {
                ack(
                    &bot,
                    &cb,
                    Some("До принятия заказа отменить может только покупатель."),
                )
                .await;
                return Ok(());
            }
            match exec_svc::cancel_published_order(&state, order_id, user).await {
                Ok(price) => {
                    edit(
                        &bot,
                        &cb,
                        format!(
                            "{} Заказ #{order_id} отменён. {} USDT вернулись на баланс.",
                            ce(&CROSS),
                            crate::money::format_cents(price)
                        ),
                        kb(vec![vec![btn(&BACK, "Мои заказы", "orders:list:0")]]),
                    )
                    .await;
                }
                Err(e) => ack(&bot, &cb, Some(&e)).await,
            }
        }
        "taken" | "done" => {
            let initiator = if is_executor { "executor" } else { "buyer" };
            match semi::request_cancel(&state, order_id, initiator).await {
                Ok(()) => {
                    let counterpart = if is_executor {
                        card.buyer_tg_id
                    } else {
                        card.executor_tg_id.unwrap_or_default()
                    };
                    notify(
                        &bot,
                        counterpart,
                        &format!(
                            "{} Вторая сторона предлагает отменить заказ #{order_id}.\nСогласиться — деньги вернутся покупателю, отклонить — работа продолжится.",
                            ce(&HOURGLASS)
                        ),
                        Some(kb(vec![vec![
                            btn_color(
                                &CHECK,
                                ButtonStyle::Success,
                                "Согласиться",
                                &format!("cancel:accept:{order_id}"),
                            ),
                            btn_color(
                                &CROSS,
                                ButtonStyle::Danger,
                                "Отклонить",
                                &format!("cancel:decline:{order_id}"),
                            ),
                        ]])),
                    )
                    .await;

                    edit(
                        &bot,
                        &cb,
                        format!(
                            "{} Запрос отмены по заказу #{order_id} отправлен второй стороне.",
                            ce(&HOURGLASS)
                        ),
                        kb(vec![vec![btn(&BACK, "В главное меню", "menu")]]),
                    )
                    .await;
                }
                Err(e) => {
                    warn!("отмену по заказу #{order_id} не отправили: {e}");
                    ack(&bot, &cb, Some(&e)).await;
                }
            }
        }
        other => {
            ack(
                &bot,
                &cb,
                Some(&format!("Отмена недоступна в статусе {other}")),
            )
            .await;
        }
    }

    ack(&bot, &cb, None).await;
    Ok(())
}

/// Вторая сторона согласилась на отмену.
pub async fn cb_cancel_accept(bot: Bot, cb: CallbackQuery, state: AppState) -> ResponseResult<()> {
    let order_id = cb_number(&cb, "cancel:accept:");
    let tg_id = cb.from.id.0 as i64;

    let user = match ensure_user(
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
            error!("пользователя {tg_id} не записали: {e}");
            ack(&bot, &cb, Some("Не удалось отменить заказ.")).await;
            return Ok(());
        }
    };

    let card = match exec_svc::order_card(&state, order_id).await {
        Ok(Some(card)) => card,
        Ok(None) => {
            ack(&bot, &cb, Some("Заказ не найден.")).await;
            return Ok(());
        }
        Err(e) => {
            error!("заказ #{order_id} не прочитали: {e}");
            ack(&bot, &cb, Some("Не удалось отменить заказ.")).await;
            return Ok(());
        }
    };

    if card.buyer_id != user && card.executor_id != Some(user) {
        ack(&bot, &cb, Some("Ты не участник этого заказа.")).await;
        return Ok(());
    }
    if card.status != "cancel_requested" {
        ack(&bot, &cb, Some("Запрос отмены неактуален.")).await;
        return Ok(());
    }

    // Сервис сам проверяет, чьё согласие засчитается: инициатору отмены оно не
    // принадлежит. Кулдаун получит тот, кто отменил.
    match semi::accept_cancel(&state, order_id, user).await {
        Ok(()) => {
            let text = format!(
                "{} Заказ #{order_id} отменён (согласовано). {} USDT вернулись покупателю.",
                ce(&CROSS),
                crate::money::format_cents(card.price)
            );
            notify(&bot, card.buyer_tg_id, &text, None).await;
            if let Some(executor_tg) = card.executor_tg_id {
                notify(&bot, executor_tg, &text, None).await;
            }

            edit(
                &bot,
                &cb,
                format!("{} Заказ #{order_id} отменён.", ce(&CROSS)),
                kb(vec![vec![btn(&BACK, "В главное меню", "menu")]]),
            )
            .await;

            ack(&bot, &cb, None).await;
        }
        Err(e) => {
            warn!("отмену по заказу #{order_id} не приняли: {e}");
            ack(&bot, &cb, Some(&e)).await;
        }
    }

    Ok(())
}

/// Вторая сторона отказалась от отмены.
pub async fn cb_cancel_decline(bot: Bot, cb: CallbackQuery, state: AppState) -> ResponseResult<()> {
    let order_id = cb_number(&cb, "cancel:decline:");
    let tg_id = cb.from.id.0 as i64;

    let user = match ensure_user(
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
            error!("пользователя {tg_id} не записали: {e}");
            ack(&bot, &cb, Some("Не удалось отклонить отмену.")).await;
            return Ok(());
        }
    };

    let card = match exec_svc::order_card(&state, order_id).await {
        Ok(Some(card)) => card,
        Ok(None) => {
            ack(&bot, &cb, Some("Заказ не найден.")).await;
            return Ok(());
        }
        Err(e) => {
            error!("заказ #{order_id} не прочитали: {e}");
            ack(&bot, &cb, Some("Не удалось отклонить отмену.")).await;
            return Ok(());
        }
    };

    if card.buyer_id != user && card.executor_id != Some(user) {
        ack(&bot, &cb, Some("Ты не участник этого заказа.")).await;
        return Ok(());
    }
    if card.status != "cancel_requested" {
        ack(&bot, &cb, Some("Запрос отмены неактуален.")).await;
        return Ok(());
    }

    match semi::decline_cancel(&state, order_id).await {
        Ok(()) => {
            let text = format!(
                "{} Отмена заказа #{order_id} отклонена. Работа продолжается.",
                ce(&NOENTRY)
            );
            notify(&bot, card.buyer_tg_id, &text, None).await;
            if let Some(executor_tg) = card.executor_tg_id {
                notify(&bot, executor_tg, &text, None).await;
            }

            edit(
                &bot,
                &cb,
                format!("{} Отмена заказа #{order_id} отклонена.", ce(&NOENTRY)),
                kb(vec![vec![btn(&BACK, "В главное меню", "menu")]]),
            )
            .await;

            ack(&bot, &cb, None).await;
        }
        Err(e) => {
            warn!("отмену по заказу #{order_id} не отклонили: {e}");
            ack(&bot, &cb, Some(&e)).await;
        }
    }

    Ok(())
}

/// Открыть арбитраж: причина приходит текстом от участника заказа.
pub async fn cb_open_arbitrage(bot: Bot, cb: CallbackQuery, state: AppState) -> ResponseResult<()> {
    let order_id = cb_number(&cb, "arb:open:");
    let tg_id = cb.from.id.0 as i64;

    let user = match ensure_user(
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
            error!("пользователя {tg_id} не записали: {e}");
            ack(&bot, &cb, Some("Не удалось открыть арбитраж.")).await;
            return Ok(());
        }
    };

    let card = match exec_svc::order_card(&state, order_id).await {
        Ok(Some(card)) => card,
        Ok(None) => {
            ack(&bot, &cb, Some("Заказ не найден.")).await;
            return Ok(());
        }
        Err(e) => {
            error!("заказ #{order_id} не прочитали: {e}");
            ack(&bot, &cb, Some("Не удалось открыть арбитраж.")).await;
            return Ok(());
        }
    };

    let opened_by = if card.buyer_id == user {
        "buyer"
    } else if card.executor_id == Some(user) {
        "executor"
    } else {
        ack(&bot, &cb, Some("Ты не участник этого заказа.")).await;
        return Ok(());
    };

    if !matches!(card.status.as_str(), "taken" | "done" | "cancel_requested") {
        ack(
            &bot,
            &cb,
            Some(&format!("Арбитраж недоступен в статусе {}", card.status)),
        )
        .await;
        return Ok(());
    }

    enter_input_mode(&state, tg_id, FSM_ARB_ORDER, &order_id.to_string()).await;
    admin_svc::fsm_set(&state, tg_id, FSM_ARB_ROLE, opened_by)
        .await
        .ok();

    let Some(chat_id) = cb_chat_of(&cb) else {
        ack(
            &bot,
            &cb,
            Some("Открой бота в чате и нажми кнопку ещё раз."),
        )
        .await;
        return Ok(());
    };

    bot.send_message(
        chat_id,
        format!(
            "{} Опиши проблему для арбитража (до 1000 символов):",
            ce(&ADMIN_ARBITRATION)
        ),
    )
    .parse_mode(ParseMode::Html)
    .await?;

    ack(&bot, &cb, None).await;
    Ok(())
}

/// Причина арбитража от участника заказа.
async fn msg_open_arbitration(
    bot: &Bot,
    msg: &Message,
    state: &AppState,
    tg_id: i64,
    text: &str,
) -> ResponseResult<()> {
    let order_id: i32 = admin_svc::fsm_get(state, tg_id, FSM_ARB_ORDER)
        .await
        .ok()
        .flatten()
        .and_then(|raw| raw.parse().ok())
        .unwrap_or(0);
    let opened_by = admin_svc::fsm_get(state, tg_id, FSM_ARB_ROLE)
        .await
        .ok()
        .flatten()
        .unwrap_or_else(|| "buyer".to_string());

    if order_id == 0 {
        bot.send_message(msg.chat.id, "Заказ не найден.").await?;
        return Ok(());
    }
    if text.trim().is_empty() {
        // Режим не трогаем: следующее сообщение — это та же причина спора,
        // а не новый ввод.
        bot.send_message(msg.chat.id, "Опиши, в чём проблема:")
            .await?;
        return Ok(());
    }
    admin_svc::fsm_del(state, tg_id, FSM_ARB_ORDER).await.ok();
    admin_svc::fsm_del(state, tg_id, FSM_ARB_ROLE).await.ok();

    let reason: String = text.chars().take(1000).collect();

    match semi::open_arbitrage(state, order_id, &opened_by, &reason).await {
        Ok(arbitration_id) => {
            notify_admins(
                state,
                &format!(
                    "Открыт спор по заказу #{order_id} (открыл: {opened_by}).\nПричина: {}\n\nАрбитраж #{arbitration_id}.",
                    esc(&reason)
                ),
            )
            .await;

            if let Ok(Some(card)) = exec_svc::order_card(state, order_id).await {
                let text = format!(
                    "{} По заказу #{order_id} открыт арбитраж. Решение примет админ.",
                    ce(&ADMIN_ARBITRATION)
                );
                notify(bot, card.buyer_tg_id, &text, None).await;
                if let Some(executor_tg) = card.executor_tg_id {
                    notify(bot, executor_tg, &text, None).await;
                }
            }

            bot.send_message(
                msg.chat.id,
                format!(
                    "{} Спор открыт. Админ свяжется с тобой по заказу.",
                    ce(&ADMIN_ARBITRATION)
                ),
            )
            .parse_mode(ParseMode::Html)
            .await?;
        }
        Err(e) => {
            warn!("арбитраж по заказу #{order_id} не открыли: {e}");
            bot.send_message(
                msg.chat.id,
                format!("{} Не открыть арбитраж: {}", ce(&ALERT), esc(&e)),
            )
            .parse_mode(ParseMode::Html)
            .await?;
        }
    }

    Ok(())
}

// ============================================================
// РЕЙТИНГ
// ============================================================

/// Экран исполнителя: рейтинг, ступень, комиссия, лимит, кулдаун.
pub async fn cb_exec_rating(bot: Bot, cb: CallbackQuery, state: AppState) -> ResponseResult<()> {
    let tg_id = cb.from.id.0 as i64;
    let user = match ensure_user(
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
            error!("пользователя {tg_id} не записали: {e}");
            ack(&bot, &cb, Some("Не удалось открыть профиль.")).await;
            return Ok(());
        }
    };

    let profile_row = match profile::get_profile(&state, user).await {
        Ok(p) => p,
        Err(e) => {
            error!("профиль {user} не прочитали: {e}");
            ack(&bot, &cb, Some("Не удалось открыть профиль.")).await;
            return Ok(());
        }
    };

    let rating_points = profile_row.rating_points as i64;
    let steps = rating::fee_steps(&state, rating_points).await;
    let base_bp = settings::percent_bp_or(&state, "default_fee_percent", 2000).await;
    let effective_bp = rating::effective_fee_bp(&state, base_bp, rating_points).await;
    let limit = rating::active_orders_limit(rating_points);
    let active = rating::count_active_orders(&state, user).await.unwrap_or(0);
    let cooldown = rating::cooldown_remaining(&state, user).await.unwrap_or(0);
    let max_rating = settings::count(&state, "rating_max").await;
    let alias = exec_svc::alias(&state, user).await.ok().flatten();

    let limit_text = match limit {
        Some(value) => format!("{value} (в работе: {active})"),
        None => format!("без ограничений (в работе: {active})"),
    };
    let cooldown_text = if cooldown > 0 {
        // Округление вверх без запаса в минуту: 61 секунда — это 2 минуты,
        // а 60 секунд — ровно одна.
        format!("ещё {} мин", (cooldown + 59) / 60)
    } else {
        "нет".to_string()
    };

    let text = format!(
        "{} <b>Профиль исполнителя</b>\n\n{} Псевдоним: {}\n{} Рейтинг: {} / {}\n{} Ступень комиссии: {}\n{} Эффективная комиссия: {}\n{} Лимит заказов: {}\n{} Кулдаун после отмены: {}\n{} Баланс: {} USDT",
        ce(&EXECUTORS),
        ce(&USER),
        esc(&alias.unwrap_or_else(|| "не назначен".to_string())),
        ce(&STAR),
        rating_points,
        max_rating,
        ce(&STATS),
        steps,
        ce(&PRICE),
        crate::money::format_percent(effective_bp),
        ce(&ORDERS),
        limit_text,
        ce(&HOURGLASS),
        cooldown_text,
        ce(&BALANCE),
        crate::money::format_cents(profile_row.balance_executor),
    );

    edit(
        &bot,
        &cb,
        text,
        kb(vec![
            vec![btn_color(
                &STAR,
                ButtonStyle::Success,
                "Купить очки рейтинга",
                "exec:rating:buy",
            )],
            vec![btn(&REPEAT, "Обновить", "exec:rating")],
            vec![btn(&BACK, "В главное меню", "menu")],
        ]),
    )
    .await;

    ack(&bot, &cb, None).await;
    Ok(())
}

/// Покупка очков рейтинга: спрашиваем количество.
pub async fn cb_exec_rating_buy(
    bot: Bot,
    cb: CallbackQuery,
    state: AppState,
) -> ResponseResult<()> {
    let tg_id = cb.from.id.0 as i64;
    let unit_price = rating::rating_purchase_price(&state, 1).await;
    // Потолок берём из настройки: «1000» в тексте при rating_max = 500
    // обещает то, что сервис не позволит.
    let max_rating = std::cmp::max(
        1,
        crate::services::settings::count(&state, "rating_max").await,
    );

    enter_input_mode(&state, tg_id, FSM_RATING_QTY, "awaiting").await;

    let Some(chat_id) = cb_chat_of(&cb) else {
        ack(
            &bot,
            &cb,
            Some("Открой бота в чате и нажми кнопку ещё раз."),
        )
        .await;
        return Ok(());
    };

    bot.send_message(
        chat_id,
        format!(
            "{} Цена 1 очка рейтинга: {} USDT.\nСколько очков купить (1..{max_rating})? Вместе с текущим больше {max_rating} не будет.",
            ce(&STAR),
            crate::money::format_cents(unit_price)
        ),
    )
    .parse_mode(ParseMode::Html)
    .await?;

    ack(&bot, &cb, None).await;
    Ok(())
}

/// Пользователь ввёл количество очков: выставляем счёт CryptoBot.
async fn msg_rating_qty(
    bot: &Bot,
    msg: &Message,
    state: &AppState,
    tg_id: i64,
    text: &str,
) -> ResponseResult<()> {
    let points: i64 = match text.trim().parse() {
        Ok(value) => value,
        Err(_) => {
            // Режим остаётся включённым: человек правит число, а не заводит
            // покупку заново.
            bot.send_message(msg.chat.id, "Введи число очков, например 50:")
                .await?;
            return Ok(());
        }
    };
    admin_svc::fsm_del(state, tg_id, FSM_RATING_QTY).await.ok();

    let user = match ensure_user(
        state,
        tg_id,
        msg.from.as_ref().and_then(|u| u.username.clone()),
        msg.from.as_ref().map(|u| u.first_name.clone()),
        msg.from.as_ref().and_then(|u| u.last_name.clone()),
    )
    .await
    {
        Ok(id) => id,
        Err(e) => {
            error!("пользователя {tg_id} не записали: {e}");
            bot.send_message(msg.chat.id, "Не удалось купить рейтинг. Попробуй позже.")
                .await?;
            return Ok(());
        }
    };

    // Рейтинг покупают исполнители: счёт CryptoPay и начисление очков не
    // должны доставаться случайному пользователю.
    if let Err(e) = exec_svc::ensure_active_executor(state, user).await {
        bot.send_message(msg.chat.id, format!("{} {}", ce(&ALERT), esc(&e)))
            .parse_mode(ParseMode::Html)
            .await?;
        return Ok(());
    }

    match rating::can_purchase_rating(state, user, points).await {
        Ok((true, _)) => {}
        Ok((false, reason)) => {
            bot.send_message(msg.chat.id, format!("{} {}", ce(&ALERT), esc(&reason)))
                .parse_mode(ParseMode::Html)
                .await?;
            return Ok(());
        }
        Err(e) => {
            error!("проверку покупки рейтинга не сделали: {e}");
            bot.send_message(msg.chat.id, "Не удалось купить рейтинг. Попробуй позже.")
                .await?;
            return Ok(());
        }
    }

    match exec_svc::create_rating_invoice(state, user, points).await {
        Ok((pay_url, amount)) => {
            bot.send_message(
                msg.chat.id,
                format!(
                    "{} Счёт на {} USDT за {points} очков рейтинга:",
                    ce(&PAY),
                    crate::money::format_cents(amount)
                ),
            )
            .parse_mode(ParseMode::Html)
            .reply_markup(kb(vec![
                vec![btn_url(&PAY, "Оплатить", &pay_url)],
                vec![btn(&BACK, "Назад", "exec:rating")],
            ]))
            .await?;
        }
        Err(e) => {
            error!("счёт на рейтинг не создали: {e}");
            bot.send_message(
                msg.chat.id,
                format!("{} Не выставил счёт: {}", ce(&ALERT), esc(&e)),
            )
            .parse_mode(ParseMode::Html)
            .await?;
        }
    }

    Ok(())
}

// ============================================================
// АДМИНСКИЕ ДЕЙСТВИЯ
// ============================================================

/// Одобрить заявку: роль исполнителя и псевдоним.
pub async fn cb_adm_executor_approve(
    bot: Bot,
    cb: CallbackQuery,
    state: AppState,
    _settings: Settings,
) -> ResponseResult<()> {
    let tg_id = cb.from.id.0 as i64;
    if !crate::services::support::is_admin(&state, tg_id).await {
        ack(&bot, &cb, Some("Только для админов.")).await;
        return Ok(());
    }

    let number = cb_number(&cb, "adm:executor:approve:");
    let target = match exec_svc::resolve_application(&state, number).await {
        Ok(Some(target)) => target,
        Ok(None) => {
            ack(&bot, &cb, Some("Заявка не найдена или уже обработана.")).await;
            return Ok(());
        }
        Err(e) => {
            error!("заявку {number} не прочитали: {e}");
            ack(&bot, &cb, Some("Не удалось одобрить заявку.")).await;
            return Ok(());
        }
    };

    let admin_id = match ensure_user(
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
            error!("админа {tg_id} не записали: {e}");
            ack(&bot, &cb, Some("Не удалось одобрить заявку.")).await;
            return Ok(());
        }
    };

    match exec_svc::approve_application(&state, target.application_id, admin_id).await {
        Ok((user_id, alias)) => {
            notify(
                &bot,
                target.tg_id,
                &format!(
                    "{} Заявка одобрена. Ты теперь исполнитель.\nПсевдоним: {}",
                    ce(&SUCCESS),
                    esc(&alias)
                ),
                None,
            )
            .await;

            edit(
                &bot,
                &cb,
                format!(
                    "{} Заявка одобрена. Исполнитель: {} (tg_id={}).",
                    ce(&SUCCESS),
                    esc(&alias),
                    target.tg_id
                ),
                kb(vec![vec![btn(&BACK, "К исполнителям", "adm:executors")]]),
            )
            .await;

            info!("заявка исполнителя одобрена: user={user_id}, alias={alias}");
            ack(&bot, &cb, None).await;
        }
        Err(e) => {
            warn!("заявку не одобрили: {e}");
            ack(&bot, &cb, Some(&e)).await;
        }
    }

    Ok(())
}

/// Отклонить заявку.
pub async fn cb_adm_executor_reject(
    bot: Bot,
    cb: CallbackQuery,
    state: AppState,
    _settings: Settings,
) -> ResponseResult<()> {
    let tg_id = cb.from.id.0 as i64;
    if !crate::services::support::is_admin(&state, tg_id).await {
        ack(&bot, &cb, Some("Только для админов.")).await;
        return Ok(());
    }

    let number = cb_number(&cb, "adm:executor:reject:");
    let target = match exec_svc::resolve_application(&state, number).await {
        Ok(Some(target)) => target,
        Ok(None) => {
            ack(&bot, &cb, Some("Заявка не найдена или уже обработана.")).await;
            return Ok(());
        }
        Err(e) => {
            error!("заявку {number} не прочитали: {e}");
            ack(&bot, &cb, Some("Не удалось отклонить заявку.")).await;
            return Ok(());
        }
    };

    let admin_id = match ensure_user(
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
            error!("админа {tg_id} не записали: {e}");
            ack(&bot, &cb, Some("Не удалось отклонить заявку.")).await;
            return Ok(());
        }
    };

    match exec_svc::reject_application(&state, target.application_id, admin_id).await {
        Ok(_) => {
            notify(
                &bot,
                target.tg_id,
                &format!("{} Заявка в исполнители отклонена.", ce(&CROSS)),
                None,
            )
            .await;

            edit(
                &bot,
                &cb,
                format!("{} Заявка отклонена.", ce(&CROSS)),
                kb(vec![vec![btn(&BACK, "К исполнителям", "adm:executors")]]),
            )
            .await;

            ack(&bot, &cb, None).await;
        }
        Err(e) => {
            warn!("заявку не отклонили: {e}");
            ack(&bot, &cb, Some(&e)).await;
        }
    }

    Ok(())
}

/// Заблокировать исполнителя: роль в боте и кик из группы исполнителей.
pub async fn cb_adm_executor_block(
    bot: Bot,
    cb: CallbackQuery,
    state: AppState,
    settings: Settings,
) -> ResponseResult<()> {
    let tg_id = cb.from.id.0 as i64;
    if !crate::services::support::is_admin(&state, tg_id).await {
        ack(&bot, &cb, Some("Только для админов.")).await;
        return Ok(());
    }

    let user_id = cb_number(&cb, "adm:executor:block:");
    let admin_id = match ensure_user(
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
            error!("админа {tg_id} не записали: {e}");
            ack(&bot, &cb, Some("Не удалось заблокировать.")).await;
            return Ok(());
        }
    };

    let target_tg = match exec_svc::tg_id(&state, user_id).await {
        Ok(Some(value)) => value,
        Ok(None) => {
            ack(&bot, &cb, Some("Исполнитель не найден.")).await;
            return Ok(());
        }
        Err(e) => {
            error!("исполнителя {user_id} не прочитали: {e}");
            ack(&bot, &cb, Some("Не удалось заблокировать.")).await;
            return Ok(());
        }
    };

    if let Err(e) = exec_svc::set_blocked(&state, user_id, true, Some(admin_id)).await {
        warn!("исполнителя {user_id} не заблокировали: {e}");
        ack(&bot, &cb, Some(&e)).await;
        return Ok(());
    }

    // Кик из группы исполнителей: без этого заблокированный продолжит брать заказы.
    if settings.forum_chat_id != 0 {
        if let Err(e) = bot
            .ban_chat_member(ChatId(settings.forum_chat_id), UserId(target_tg as u64))
            .await
        {
            warn!("из группы исполнителей не забанили {target_tg}: {e}");
        }
    }

    // Заказы в работе уходят в арбитраж: покупатель не должен ждать вечно.
    let orders = exec_svc::active_order_ids(&state, user_id)
        .await
        .unwrap_or_default();
    let mut arbitrated = 0usize;
    for order_id in &orders {
        match semi::open_arbitrage(
            &state,
            *order_id,
            "admin",
            "Исполнитель заблокирован администратором",
        )
        .await
        {
            Ok(_) => arbitrated += 1,
            Err(e) => warn!("заказ #{order_id} в арбитраж не ушёл: {e}"),
        }
    }

    notify(
        &bot,
        target_tg,
        &format!(
            "{} Тебя заблокировали в NyxShop. Напиши в поддержку.",
            ce(&NOENTRY)
        ),
        None,
    )
    .await;

    notify_admins(
        &state,
        &format!(
            "Исполнитель {user_id} (tg_id={target_tg}) заблокирован. Его заказов в арбитраже: {arbitrated}."
        ),
    )
    .await;

    edit(
        &bot,
        &cb,
        format!(
            "{} Исполнитель заблокирован. Его заказов в арбитраже: {arbitrated}.",
            ce(&NOENTRY)
        ),
        kb(vec![vec![btn(&BACK, "К исполнителям", "adm:executors")]]),
    )
    .await;

    ack(&bot, &cb, None).await;
    Ok(())
}

/// Разблокировать исполнителя.
pub async fn cb_adm_executor_unblock(
    bot: Bot,
    cb: CallbackQuery,
    state: AppState,
    settings: Settings,
) -> ResponseResult<()> {
    let tg_id = cb.from.id.0 as i64;
    if !crate::services::support::is_admin(&state, tg_id).await {
        ack(&bot, &cb, Some("Только для админов.")).await;
        return Ok(());
    }

    let user_id = cb_number(&cb, "adm:executor:unblock:");
    let admin_id = match ensure_user(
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
            error!("админа {tg_id} не записали: {e}");
            ack(&bot, &cb, Some("Не удалось разблокировать.")).await;
            return Ok(());
        }
    };

    if let Err(e) = exec_svc::set_blocked(&state, user_id, false, Some(admin_id)).await {
        warn!("исполнителя {user_id} не разблокировали: {e}");
        ack(&bot, &cb, Some(&e)).await;
        return Ok(());
    }

    if settings.forum_chat_id != 0 {
        if let Ok(Some(target_tg)) = exec_svc::tg_id(&state, user_id).await {
            if let Err(e) = bot
                .unban_chat_member(ChatId(settings.forum_chat_id), UserId(target_tg as u64))
                .await
            {
                warn!("из группы исполнителей не вернули {target_tg}: {e}");
            }
        }
    }

    // О блокировке человеку пишет бот, а о том, что его вернули, — нет. Без
    // этого сообщения исполнитель узнаёт о разблокировке только случайно.
    if let Ok(Some(target_tg)) = exec_svc::tg_id(&state, user_id).await {
        notify(
            &bot,
            target_tg,
            &format!(
                "{} Администратор снял блокировку — можно снова брать заказы.",
                ce(&SUCCESS)
            ),
            None,
        )
        .await;
    }

    edit(
        &bot,
        &cb,
        format!("{} Исполнитель разблокирован.", ce(&SUCCESS)),
        kb(vec![vec![btn(&BACK, "К исполнителям", "adm:executors")]]),
    )
    .await;

    ack(&bot, &cb, None).await;
    Ok(())
}

/// Попросить поправку рейтинга.
pub async fn cb_adm_executor_rating(
    bot: Bot,
    cb: CallbackQuery,
    state: AppState,
    _settings: Settings,
) -> ResponseResult<()> {
    let tg_id = cb.from.id.0 as i64;
    if !crate::services::support::is_admin(&state, tg_id).await {
        ack(&bot, &cb, Some("Только для админов.")).await;
        return Ok(());
    }

    let user_id = cb_number(&cb, "adm:executor:rating:");
    if user_id == 0 {
        ack(&bot, &cb, Some("Исполнитель не найден.")).await;
        return Ok(());
    }

    enter_input_mode(&state, tg_id, FSM_ADMIN_RATING_USER, &user_id.to_string()).await;

    let Some(chat_id) = cb_chat_of(&cb) else {
        ack(
            &bot,
            &cb,
            Some("Открой бота в чате и нажми кнопку ещё раз."),
        )
        .await;
        return Ok(());
    };

    bot.send_message(
        chat_id,
        format!(
            "{} Введи поправку рейтинга: например +50 или -25.",
            ce(&STAR)
        ),
    )
    .parse_mode(ParseMode::Html)
    .await?;

    ack(&bot, &cb, None).await;
    Ok(())
}

/// Поправка рейтинга админом.
async fn msg_admin_rating_adjust(
    bot: &Bot,
    msg: &Message,
    state: &AppState,
    tg_id: i64,
    text: &str,
) -> ResponseResult<()> {
    let raw = text.replace(' ', "").trim().to_string();

    let Some(user_id) = admin_svc::fsm_get(state, tg_id, FSM_ADMIN_RATING_USER)
        .await
        .ok()
        .flatten()
        .and_then(|value| value.parse::<i32>().ok())
    else {
        return Ok(());
    };

    let delta: i64 = match raw.parse() {
        Ok(value) => value,
        Err(_) => {
            // Режим ввода не снимаем: набранный текст ещё может стать числом, а
            // потерянный пользователь означал бы «введи ещё раз» для обоих шагов.
            bot.send_message(msg.chat.id, "Формат: +50 или -25.")
                .await?;
            return Ok(());
        }
    };
    if delta == 0 {
        bot.send_message(msg.chat.id, "Поправка не может быть нулём.")
            .await?;
        return Ok(());
    }

    admin_svc::fsm_del(state, tg_id, FSM_ADMIN_RATING_USER)
        .await
        .ok();

    let admin_id = match ensure_user(
        state,
        tg_id,
        msg.from.as_ref().and_then(|u| u.username.clone()),
        msg.from.as_ref().map(|u| u.first_name.clone()),
        msg.from.as_ref().and_then(|u| u.last_name.clone()),
    )
    .await
    {
        Ok(id) => id,
        Err(e) => {
            error!("админа {tg_id} не записали: {e}");
            bot.send_message(msg.chat.id, "Не удалось поправить рейтинг.")
                .await?;
            return Ok(());
        }
    };

    match exec_svc::adjust_rating(state, user_id, delta, Some(admin_id)).await {
        Ok(new_rating) => {
            bot.send_message(
                msg.chat.id,
                format!("{} Рейтинг исполнителя {user_id}: {new_rating}.", ce(&STAR)),
            )
            .parse_mode(ParseMode::Html)
            .await?;
        }
        Err(e) => {
            warn!("рейтинг исполнителя {user_id} не поправили: {e}");
            bot.send_message(
                msg.chat.id,
                format!("{} Не поправить рейтинг: {}", ce(&ALERT), esc(&e)),
            )
            .parse_mode(ParseMode::Html)
            .await?;
        }
    }

    Ok(())
}

// ============================================================
// ТЕКСТОВЫЕ ШАГИ
// ============================================================

/// Разобрать текстовое сообщение: анкета, покупка рейтинга, арбитраж, рейтинг.
///
/// `Ok(true)` — сообщение обработано, `Ok(false)` — состояния нет, сообщение
/// можно обрабатывать дальше.
pub async fn msg_executor_flow(bot: Bot, msg: Message, state: AppState) -> ResponseResult<bool> {
    let Some(from) = msg.from.as_ref() else {
        return Ok(false);
    };
    let tg_id = from.id.0 as i64;
    let text = msg.text().unwrap_or_default().trim().to_string();

    if let Some(step) = admin_svc::fsm_get(&state, tg_id, FSM_APPLY_STEP)
        .await
        .ok()
        .flatten()
    {
        match step.as_str() {
            "experience" => {
                msg_apply_experience(&bot, &msg, &state, tg_id, &text).await?;
                return Ok(true);
            }
            "hours" => {
                msg_apply_hours(&bot, &msg, &state, tg_id, &text).await?;
                return Ok(true);
            }
            "skills" => {
                msg_apply_skills(&bot, &msg, &state, tg_id, &text).await?;
                return Ok(true);
            }
            // Анкета собрана и ждёт нажатия кнопки. Ответить текстом здесь нельзя:
            // без этой ветки следующее сообщение уезжало в переписку по заказу, и
            // человек получал «по заказу пока нет исполнителя» вместо подтверждения.
            "review" => {
                bot.send_message(
                    msg.chat.id,
                    format!(
                        "{} Анкета собрана. Подтверди её кнопкой под сообщением — или отмени, если передумал.",
                        ce(&RULES)
                    ),
                )
                .parse_mode(ParseMode::Html)
                .await?;
                return Ok(true);
            }
            _ => {}
        }
    }

    if admin_svc::fsm_get(&state, tg_id, FSM_RATING_QTY)
        .await
        .ok()
        .flatten()
        .is_some()
    {
        msg_rating_qty(&bot, &msg, &state, tg_id, &text).await?;
        return Ok(true);
    }

    if admin_svc::fsm_get(&state, tg_id, FSM_ARB_ORDER)
        .await
        .ok()
        .flatten()
        .is_some()
    {
        msg_open_arbitration(&bot, &msg, &state, tg_id, &text).await?;
        return Ok(true);
    }

    if admin_svc::fsm_get(&state, tg_id, FSM_ADMIN_RATING_USER)
        .await
        .ok()
        .flatten()
        .is_some()
    {
        msg_admin_rating_adjust(&bot, &msg, &state, tg_id, &text).await?;
        return Ok(true);
    }

    Ok(false)
}

// ============================================================
// ПОДТВЕРЖДЕНИЕ ПОКУПАТЕЛЕМ
// ============================================================

/// Покупатель подтвердил выполнение заказа: выплата исполнителю и очки рейтинга.
///
/// Отдельное имя, потому что в `handlers/orders.rs` уже есть заглушка с таким
/// же колбэком: маршрут `confirm:done:` переключается на этот обработчик.
pub async fn exec_confirm_done(bot: Bot, cb: CallbackQuery, state: AppState) -> ResponseResult<()> {
    let order_id = cb_number(&cb, "confirm:done:");
    let tg_id = cb.from.id.0 as i64;

    let user = match ensure_user(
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
            error!("пользователя {tg_id} не записали: {e}");
            ack(&bot, &cb, Some("Не удалось подтвердить заказ.")).await;
            return Ok(());
        }
    };

    let card = match exec_svc::order_card(&state, order_id).await {
        Ok(Some(card)) => card,
        Ok(None) => {
            ack(&bot, &cb, Some("Заказ не найден.")).await;
            return Ok(());
        }
        Err(e) => {
            error!("заказ #{order_id} не прочитали: {e}");
            ack(&bot, &cb, Some("Не удалось подтвердить заказ.")).await;
            return Ok(());
        }
    };

    if card.buyer_id != user {
        ack(&bot, &cb, Some("Это не твой заказ.")).await;
        return Ok(());
    }
    if card.status != "done" {
        ack(
            &bot,
            &cb,
            Some(&format!(
                "Подтверждение недоступно в статусе {}",
                card.status
            )),
        )
        .await;
        return Ok(());
    }

    match semi::buyer_confirm(&state, order_id).await {
        Ok(()) => {
            if let Some(executor_tg) = card.executor_tg_id {
                notify(
                    &bot,
                    executor_tg,
                    &format!(
                        "{} Тебе зачислено {} USDT (заказ #{order_id})",
                        ce(&BALANCE),
                        crate::money::format_cents(card.executor_amount)
                    ),
                    None,
                )
                .await;
            }

            edit(
                &bot,
                &cb,
                format!("{} Заказ #{order_id} завершён. Спасибо!", ce(&PARTY)),
                kb(vec![vec![btn(
                    &REPEAT,
                    "Повторить заказ",
                    &format!("repeat:{order_id}"),
                )]]),
            )
            .await;

            ack(&bot, &cb, None).await;
        }
        Err(e) => {
            warn!("заказ #{order_id} не подтвердили: {e}");
            ack(&bot, &cb, Some(&e)).await;
        }
    }

    Ok(())
}

// ============================================================
// ОЧЕРЕДЬ ИСПОЛНИТЕЛЯ
// ============================================================

/// Экран исполнителя: свободные заявки и его заказы в работе (ТЗ 7.5.2).
///
/// Заказов обычно немного и они меняются быстро, поэтому список собирается
/// каждый раз заново — кэша тут нет и быть не должно.
pub async fn cb_exec_queue(bot: Bot, cb: CallbackQuery, state: AppState) -> ResponseResult<()> {
    let tg_id = cb.from.id.0 as i64;
    let user = match ensure_user(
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
            error!("пользователя {tg_id} не записали: {e}");
            ack(&bot, &cb, Some("Не удалось тебя найти.")).await;
            return Ok(());
        }
    };

    let profile_row = profile::get_profile(&state, user).await.unwrap_or_default();
    if !profile_row.is_executor {
        ack(&bot, &cb, Some("Сначала стань исполнителем.")).await;
        return Ok(());
    }

    let offers: Vec<(i32, String, i64, i32)> = match sqlx::query_as(
        r#"
        SELECT o.id, p.title, o.executor_amount, o.buyer_id
        FROM orders o
        JOIN products p ON p.id = o.product_id
        WHERE o.kind = 'semi' AND o.status = 'published'
        ORDER BY o.id
        LIMIT 10
        "#,
    )
    .fetch_all(state.db.inner())
    .await
    {
        Ok(rows) => rows,
        Err(e) => {
            error!("свободные заявки не прочитали: {e}");
            ack(&bot, &cb, Some("Не загрузить заявки.")).await;
            return Ok(());
        }
    };

    let mine: Vec<(i32, String, String, Option<String>)> = sqlx::query_as(
        r#"
        SELECT o.id, p.title, o.status, o.cancel_initiator
        FROM orders o
        JOIN products p ON p.id = o.product_id
        WHERE o.executor_id = $1 AND o.status IN ('taken', 'done', 'cancel_requested', 'arbitrage')
        ORDER BY o.id DESC
        LIMIT 10
        "#,
    )
    .bind(user)
    .fetch_all(state.db.inner())
    .await
    .unwrap_or_default();

    let mut lines = vec![format!(
        "{} <b>Заявки исполнителя</b>\n\nРейтинг: {} · заказов в работе: {}",
        ce(&EXECUTORS),
        profile_row.rating_points,
        mine.len()
    )];

    // Заблокированному экран всё равно нужен: его заказы уже в работе. Но
    // брать новые он не сможет, и об этом лучше сказать сразу, а не после
    // десятого нажатия «Взять».
    if profile_row.is_blocked {
        lines.push(format!(
            "\n{} Ты заблокирован — новые заказы брать нельзя. Напиши в поддержку.",
            ce(&ALERT)
        ));
    }

    let mut rows: Vec<Vec<teloxide::types::InlineKeyboardButton>> = Vec::new();

    // Свои заказы исполнитель не берет (сервис откажет), и кнопку показывать
    // нельзя: она выглядывает как сломанная.
    let offers: Vec<(i32, String, i64)> = offers
        .into_iter()
        .filter(|(_, _, _, buyer)| *buyer != user)
        .map(|(id, title, amount, _)| (id, title, amount))
        .collect();

    lines.push(String::new());
    if offers.is_empty() {
        lines.push("Свободных заявок сейчас нет.".to_string());
    } else {
        lines.push("<b>Свободные заявки</b>".to_string());
        for (order_id, title, amount) in &offers {
            lines.push(format!(
                "• #{order_id} {} — не меньше {} USDT",
                esc(title),
                crate::money::format_cents(*amount)
            ));
            rows.push(vec![btn_color(
                &ROCKET,
                ButtonStyle::Success,
                &format!("Взять #{order_id}"),
                &format!("exec:take:{order_id}"),
            )]);
        }
    }

    if !mine.is_empty() {
        lines.push(String::new());
        lines.push("<b>Мои заказы</b>".to_string());
        for (order_id, title, status, initiator) in &mine {
            lines.push(format!(
                "• #{order_id} {} — {}",
                esc(title),
                exec_status_text(status)
            ));
            let mut row = Vec::new();
            match status.as_str() {
                "taken" => {
                    row.push(btn_color(
                        &DONE,
                        ButtonStyle::Primary,
                        "Выполнено",
                        &format!("exec:done:{order_id}"),
                    ));
                    row.push(btn_color(
                        &CROSS,
                        ButtonStyle::Danger,
                        "Отменить",
                        &format!("exec:cancel:{order_id}"),
                    ));
                    row.push(btn_color(
                        &ADMIN_ARBITRATION,
                        ButtonStyle::Primary,
                        "Арбитраж",
                        &format!("arb:open:{order_id}"),
                    ));
                }
                "done" => {
                    row.push(btn(
                        &HOURGLASS,
                        "Ждём покупателя",
                        &format!("exec:orders:{order_id}"),
                    ));
                    // Долгое «не подтверждаешь» без спора — это тупик: кнопки
                    // арбитража был только у покупателя.
                    row.push(btn_color(
                        &ADMIN_ARBITRATION,
                        ButtonStyle::Primary,
                        "Арбитраж",
                        &format!("arb:open:{order_id}"),
                    ));
                }
                "cancel_requested" => {
                    // Кнопка «Согласен» только тому, кто отмену не предлагал:
                    // инициатору сервис её всё равно не зачтёт, а висящая кнопка
                    // выглядит как сломанная.
                    if initiator.as_deref() == Some("executor") {
                        row.push(btn(
                            &HOURGLASS,
                            "Ждём ответа покупателя",
                            &format!("exec:orders:{order_id}"),
                        ));
                    } else {
                        row.push(btn_color(
                            &CHECK,
                            ButtonStyle::Success,
                            "Согласен",
                            &format!("cancel:accept:{order_id}"),
                        ));
                        row.push(btn_color(
                            &CROSS,
                            ButtonStyle::Danger,
                            "Отклонить",
                            &format!("cancel:decline:{order_id}"),
                        ));
                    }
                }
                _ => row.push(btn(
                    &ADMIN_ARBITRATION,
                    "В арбитраже",
                    &format!("order:view:{order_id}"),
                )),
            }
            row.push(btn(&SUPPORT, "Переписка", &format!("chat:open:{order_id}")));
            rows.push(row);
        }
    }

    rows.push(vec![btn(&BACK, "В меню", "menu")]);

    edit(&bot, &cb, crate::html::fit(&lines.join("\n")), kb(rows)).await;
    ack(&bot, &cb, None).await;
    Ok(())
}

/// Статус заказа человеческим языком — для экрана исполнителя.
fn exec_status_text(status: &str) -> &'static str {
    match status {
        "taken" => "в работе",
        "done" => "ждёт подтверждения",
        "cancel_requested" => "просят отменить",
        "arbitrage" => "арбитраж",
        _ => "неизвестно",
    }
}
