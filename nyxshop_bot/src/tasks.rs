//! Фоновые задачи в одном процессе (ТЗ 2.4 — никаких внешних воркеров).
//!
//! Подтверждение оплаты, пересчёт статистики, недельный дайджест и watchdog
//! молчания исполнителей.

use chrono::{Datelike, Timelike};
use std::time::Duration;
use teloxide::{
    prelude::*,
    types::{ChatId, ParseMode},
};
use tracing::{info, warn};

use crate::emojis::{ce, GIFT};
use crate::services::{phone_change, promo, rating, semi, settings, stats, AppState};

/// Запуск всех фоновых циклов под надзором.
pub fn spawn_all(state: AppState) -> Vec<tokio::task::JoinHandle<()>> {
    let jobs: Vec<(&str, AppState)> = vec![
        ("invoice-poller", state.clone()),
        ("stats-refresher", state.clone()),
        ("weekly-digest", state.clone()),
        ("silence-watchdog", state.clone()),
        // Один воркер на процесс: два цикла купили бы номер на один заказ дважды.
        ("phone-change-worker", state.clone()),
        ("welcome-promos", state.clone()),
        ("reconcile-watch", state),
    ];

    jobs.into_iter()
        .map(|(name, state)| {
            let runner: Runner = match name {
                "invoice-poller" => |state| Box::pin(loop_invoice_poller(state)),
                "stats-refresher" => |state| Box::pin(loop_stats_refresher(state)),
                "weekly-digest" => |state| Box::pin(loop_digest(state)),
                "silence-watchdog" => |state| Box::pin(loop_watchdogs(state)),
                "phone-change-worker" => |state| Box::pin(phone_change::worker_loop(state)),
                "welcome-promos" => |state| Box::pin(loop_welcome_promos(state)),
                _ => |state| Box::pin(loop_reconcile(state)),
            };
            supervised(name, state, runner)
        })
        .collect()
}

/// Тело фонового цикла.
type Runner = fn(AppState) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>>;

/// Запустить цикл под надзором: паника или неожиданное завершение не убивают
/// задачу молча и навсегда.
///
/// Без этой обёртки, например, отравленный мьютекс в кэше прайсов 5sim или
/// `.expect` в HTTP-клиенте останавливали подтверждение оплат посреди рабочей
/// смены — и никаких следов в логе, кроме потерянных платежей. Пауза растёт до
/// пяти минут, чтобы падающий цикл не сжигал CPU и не засыпал лог.
pub fn supervised(
    name: &'static str,
    state: AppState,
    runner: Runner,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut delay = 5u64;
        loop {
            let outcome = tokio::spawn(runner(state.clone())).await;
            let problem = match outcome {
                Ok(()) => format!("цикл «{name}» завершился сам — перезапускаем"),
                Err(e) => format!("цикл «{name}» упал ({e}) — перезапускаем"),
            };
            warn!("{problem}");
            state.alerts.send(problem).ok();

            tokio::time::sleep(Duration::from_secs(delay)).await;
            delay = (delay * 2).min(300);
        }
    })
}

/// Счёт на оплату: единственный путь подтверждения оплаты, пока в сборке нет
/// HTTP-сервера для вебхука CryptoBot.
async fn loop_invoice_poller(state: AppState) {
    loop {
        match crate::services::payments::poll_open_invoices(&state).await {
            Ok(0) => crate::services::alerter::record_success("cryptopay"),
            Ok(n) => {
                crate::services::alerter::record_success("cryptopay");
                info!("опрос счетов: обработано {n}");
            }
            // В лог каждые 15 секунд писать нельзя: при мёртвом токене CryptoPay
            // он забивал весь вывод. Серию считает alerter и шумит админам не
            // чаще раза в пять минут.
            Err(e) => crate::services::alerter::record_error(&state, "cryptopay", &e).await,
        }

        // Интервал читаем каждый цикл: правка из админки действует со следующего тика.
        let every = settings::count(&state, "orders_poll_interval_sec")
            .await
            .max(5) as u64;
        tokio::time::sleep(Duration::from_secs(every)).await;
    }
}

/// Публичная статистика: пересчёт раз в stats_cache_ttl_sec.
async fn loop_stats_refresher(state: AppState) {
    loop {
        let every = settings::count(&state, "stats_cache_ttl_sec").await.max(60) as u64;
        tokio::time::sleep(Duration::from_secs(every)).await;

        match stats::refresh_public_cache(&state).await {
            Ok(()) => info!("публичная статистика пересчитана"),
            Err(e) => warn!("статистику не пересчитали: {e}"),
        }
    }
}

/// Недельный дайджест админам: в digest_weekday (1 = понедельник) в
/// digest_hour_utc. Отметка «за неделю отправлено» лежит в settings, чтобы
/// перезапуск бота не прислал дайджест дважды.
async fn loop_digest(state: AppState) {
    loop {
        let weekday = settings::count(&state, "digest_weekday").await.clamp(1, 7);
        let hour = settings::count(&state, "digest_hour_utc")
            .await
            .clamp(0, 23);

        let now = chrono::Utc::now();
        let today = now.weekday().num_days_from_monday() as i64 + 1;
        let mut days_ahead = (weekday - today).rem_euclid(7);
        if days_ahead == 0 && now.hour() as i64 > hour {
            days_ahead = 7;
        }
        let day = (now + chrono::Duration::days(days_ahead)).date_naive();
        let mut target = match day.and_hms_opt(hour as u32, 0, 0) {
            Some(naive) => naive.and_utc(),
            None => now,
        };
        if target <= now {
            target += chrono::Duration::days(1);
        }

        let sleep = (target - now).num_seconds().max(60) as u64;
        tokio::time::sleep(Duration::from_secs(sleep)).await;

        // Отметка о последней отправке живёт в settings: без неё рестарт бота в
        // нужный час присылал бы дайджест второй раз за неделю.
        let last = settings::text(&state, "digest_last_sent_at").await;
        let already_sent = chrono::DateTime::parse_from_rfc3339(&last)
            .map(|t| {
                chrono::Utc::now()
                    .signed_duration_since(t.with_timezone(&chrono::Utc))
                    .num_hours()
                    < 24 * 6
            })
            .unwrap_or(false);
        if already_sent {
            info!("дайджест на этой неделе уже уходил — пропускаем");
            continue;
        }

        match send_digest(&state).await {
            Ok(text) => {
                // Пишем до рассылки: если бот упадёт на середине, после
                // перезапуска админы не получат одно и то же дважды.
                settings::set(
                    &state,
                    "digest_last_sent_at",
                    &format!("\"{}\"", chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ")),
                )
                .await
                .ok();
                for admin_id in crate::services::support::all_admin_tg_ids(&state).await {
                    // Текст собирается с <b> и <tg-emoji>: без parse_mode
                    // админы читали бы голые теги.
                    state
                        .bot
                        .send_message(teloxide::types::ChatId(admin_id), &text)
                        .parse_mode(ParseMode::Html)
                        .await
                        .ok();
                }
                info!("дайджест отправлен админам");
            }
            Err(e) => warn!("дайджест не собрался: {e}"),
        }
    }
}

/// Собрать текст дайджеста.
async fn send_digest(state: &AppState) -> Result<String, String> {
    let data = stats::weekly_digest_data(state)
        .await
        .map_err(|e| e.to_string())?;

    Ok(format!(
        "{}\n<b>Итоги недели</b>\n\nНовых заявок в исполнители: {}\nОткрытых арбитражей: {}\nВыводов на проверке: {}\nВыплат подтверждено: {} на {} USDT\nОплачено смен номера: {}\nОтменено смен: {}\n\nРазобрать: Админ-панель · Арбитраж / Выводы",
        crate::emojis::ce(&crate::emojis::MEGAPHONE),
        data["new_applications"],
        data["open_arbitrations"],
        data["withdrawals_pending"],
        data["withdrawals_paid"],
        crate::money::format_cents(
            data["withdrawals_paid_cents"]
                .as_i64()
                .unwrap_or_default()
        ),
        data["phone_change_paid"],
        data["phone_change_cancelled"],
    ))
}

/// Watchdog: молчание исполнителя дольше executor_silence_timeout_hours →
/// системный арбитраж и штраф рейтинга; отмена, на которую не ответили дольше
/// cancel_request_timeout_hours, отклоняется сама.
async fn loop_watchdogs(state: AppState) {
    loop {
        tokio::time::sleep(Duration::from_secs(60)).await;

        if let Err(e) = check_silence(&state).await {
            warn!("watchdog молчания: {e}");
        }
        if let Err(e) = check_stale_done(&state).await {
            warn!("watchdog подтверждения: {e}");
        }
        if let Err(e) = check_stuck_cancels(&state).await {
            warn!("watchdog отмен: {e}");
        }
        if let Err(e) = check_stale_published(&state).await {
            warn!("watchdog очереди: {e}");
        }
    }
}

/// Заказ «Выполнено», который покупатель не подтверждает.
///
/// Без этого цикла исполнитель зависает навсегда: денег нет, а `done` считается
/// занятым слотом — два таких молчуна при малом рейтинге закрывают ему доступ к
/// заявкам. Сначала напоминание, потом системный арбитраж: в одностороннем
/// порядке двигать деньги покупателя мы не вправе.
async fn check_stale_done(state: &AppState) -> Result<(), String> {
    let hours = settings::count(state, "buyer_confirm_timeout_hours")
        .await
        .clamp(1, 720);

    let rows: Vec<(i32, Option<i32>, i32)> = sqlx::query_as(
        r#"
        SELECT id, executor_id, buyer_id FROM orders
        WHERE status = 'done'
          AND updated_at <= strftime('%Y-%m-%dT%H:%M:%SZ', 'now', '-' || $1 || ' hours')
          AND json_extract(COALESCE(NULLIF(meta, ''), '{}'), '$.done_reminded_at') IS NULL
        ORDER BY id
        LIMIT 20
        "#,
    )
    .bind(hours)
    .fetch_all(state.db.inner())
    .await
    .map_err(|e| e.to_string())?;

    for (order_id, executor_id, buyer_id) in rows {
        sqlx::query(
            r#"
            UPDATE orders
            SET meta = json_set(COALESCE(NULLIF(meta, ''), '{}'), '$.done_reminded_at',
                                 strftime('%Y-%m-%dT%H:%M:%SZ','now'))
            WHERE id = $1 AND status = 'done'
            "#,
        )
        .bind(order_id)
        .execute(state.db.inner())
        .await
        .map_err(|e| e.to_string())?;

        if let Ok(Some(tg_id)) = crate::services::executors::tg_id(state, buyer_id).await {
            let _ = state
                .bot
                .send_message(
                    ChatId(tg_id),
                    format!(
                        "{} Заказ #{order_id} ждёт твоего подтверждения уже {hours} ч. Подтверди — исполнитель получит деньги, или открой спор, если работа не сделана.",
                        crate::emojis::ce(&crate::emojis::HOURGLASS)
                    ),
                )
                .parse_mode(ParseMode::Html)
                .await;
        }

        // Исполнитель должен знать, что его заказ не забыли, а ушёл в разбор.
        if let Some(executor_id) = executor_id {
            if let Ok(Some(tg_id)) = crate::services::executors::tg_id(state, executor_id).await {
                let _ = state
                    .bot
                    .send_message(
                        ChatId(tg_id),
                        format!(
                            "{} Заказ #{order_id}: покупатель молчит {hours} ч. Напомнил ему; не ответит ещё через {hours} ч — открою арбитраж, деньги не потеряются.",
                            crate::emojis::ce(&crate::emojis::HOURGLASS)
                        ),
                    )
                    .parse_mode(ParseMode::Html)
                    .await;
            }
        }
    }

    // Напоминание не подействовало ещё сутки — спор открывает система.
    let escalate: Vec<i32> = sqlx::query_scalar(
        r#"
        SELECT id FROM orders
        WHERE status = 'done'
          AND json_extract(COALESCE(NULLIF(meta, ''), '{}'), '$.done_reminded_at') IS NOT NULL
          AND updated_at <= strftime('%Y-%m-%dT%H:%M:%SZ', 'now', '-' || $1 || ' hours')
        ORDER BY id
        LIMIT 20
        "#,
    )
    .bind(hours * 2)
    .fetch_all(state.db.inner())
    .await
    .map_err(|e| e.to_string())?;

    for order_id in escalate {
        if semi::open_arbitrage(
            state,
            order_id,
            "system",
            "Покупатель не подтвердил выполнение",
        )
        .await
        .is_ok()
        {
            state
                .alerts
                .send(format!(
                    "{} Заказ #{order_id}: выполнение не подтверждено, открыт системный арбитраж.",
                    crate::emojis::ce(&crate::emojis::ADMIN_ARBITRATION)
                ))
                .ok();
        }
    }

    Ok(())
}

/// Заявки, которые никто не берёт.
///
/// Полуавтоматический заказ висит в `published`, пока исполнитель не нажмёт
/// «Взять». Если никто не взялся дольше `published_alert_hours`, покупатель уже
/// заплатил и просто ждёт — админ должен узнать об этом раньше клиента.
/// Отметку кладём в meta заказа, чтобы не гонять одно и то же предупреждение
/// каждый час.
async fn check_stale_published(state: &AppState) -> Result<(), String> {
    let hours = settings::count(state, "published_alert_hours")
        .await
        .clamp(1, 72);

    let rows: Vec<(i32, i64, Option<i32>)> = sqlx::query_as(
        r#"
        SELECT id, price, buyer_id FROM orders
        WHERE status = 'published'
          AND updated_at <= strftime('%Y-%m-%dT%H:%M:%SZ', 'now', '-' || $1 || ' hours')
          AND COALESCE(json_extract(COALESCE(NULLIF(meta, ''), '{}'), '$.published_alerted'), 0) = 0
        LIMIT 20
        "#,
    )
    .bind(hours)
    .fetch_all(state.db.inner())
    .await
    .map_err(|e| e.to_string())?;

    for (order_id, price, buyer) in rows {
        sqlx::query(
            r#"
            UPDATE orders
            SET meta = json_set(COALESCE(NULLIF(meta, ''), '{}'), '$.published_alerted',
                                 strftime('%Y-%m-%dT%H:%M:%SZ','now'))
            WHERE id = $1 AND status = 'published'
            "#,
        )
        .bind(order_id)
        .execute(state.db.inner())
        .await
        .map_err(|e| e.to_string())?;

        state.alerts.send(format!(
            "{} Заказ #{order_id} ждёт исполнителя уже {hours} ч. Покупатель заплатил {} USDT — загляни в очередь.",
            crate::emojis::ce(&crate::emojis::ALERT),
            crate::money::format_cents(price)
        ))
        .ok();

        // Покупателя тоже не бросаем: тишина после оплаты выглядит как обман.
        if let Some(buyer_id) = buyer {
            if let Ok(Some(tg_id)) = crate::services::executors::tg_id(state, buyer_id).await {
                let _ = state
                    .bot
                    .send_message(
                        ChatId(tg_id),
                        format!(
                            "{} Заказ #{order_id} ещё ищет исполнителя. Деньги не потеряны: нажми «Отменить» — сумма вернётся на баланс. Не терпится — напиши в {} Поддержку.",
                            crate::emojis::ce(&crate::emojis::HOURGLASS),
                            crate::emojis::ce(&crate::emojis::SUPPORT)
                        ),
                    )
                    .parse_mode(ParseMode::Html)
                    .await;
            }
        }
    }

    Ok(())
}

/// Заказы, по которым исполнитель давно не отвечал.
///
/// Только `taken`: статус `done` значит, что исполнитель свою часть сделал и ждёт
/// подтверждения покупателя. Штрафовать его за чужое молчание — обидная ошибка,
/// которую исполнитель замечает сразу.
async fn check_silence(state: &AppState) -> Result<(), String> {
    let hours = settings::count(state, "executor_silence_timeout_hours")
        .await
        .max(1);

    let rows: Vec<(i32, i32, Option<i32>)> = sqlx::query_as(
        r#"
        SELECT id, executor_id, buyer_id FROM orders
        WHERE status = 'taken'
          AND executor_id IS NOT NULL
          AND COALESCE(last_executor_activity_at, taken_at)
              <= strftime('%Y-%m-%dT%H:%M:%SZ', 'now', '-' || $1 || ' hours')
        ORDER BY id
        LIMIT 20
        "#,
    )
    .bind(hours)
    .fetch_all(state.db.inner())
    .await
    .map_err(|e| e.to_string())?;

    for (order_id, executor_id, buyer_id) in rows {
        if semi::open_arbitrage(state, order_id, "system", "Таймаут молчания исполнителя")
            .await
            .is_err()
        {
            continue;
        }

        let _ = rating::penalize_silence(state, executor_id).await;

        let _ = state.alerts.send(format!(
            "{} Заказ #{order_id}: исполнитель молчит {hours} ч. Открыт системный арбитраж, рейтинг снижен.",
            crate::emojis::ce(&crate::emojis::ALERT)
        ));

        if let Some(buyer_id) = buyer_id {
            if let Ok(Some(user)) =
                crate::services::profile::user_by_internal_id(state, buyer_id).await
            {
                let _ = state
                    .bot
                    .send_message(
                        teloxide::types::ChatId(user.tg_id),
                        format!(
                            "{} Заказ #{order_id}: исполнитель долго не отвечает, открыт арбитраж. Мы вернёмся к нему.",
                            crate::emojis::ce(&crate::emojis::ALERT)
                        ),
                    ).parse_mode(ParseMode::Html)
                    .await;
            }
        }
    }

    Ok(())
}

/// Отмены, на которые никто не ответил: возвращаем заказ в работу.
async fn check_stuck_cancels(state: &AppState) -> Result<(), String> {
    let hours = settings::count(state, "cancel_request_timeout_hours")
        .await
        .max(1);

    let rows: Vec<i32> = sqlx::query_scalar(
        r#"
        SELECT id FROM orders
        WHERE status = 'cancel_requested'
          AND updated_at <= strftime('%Y-%m-%dT%H:%M:%SZ', 'now', '-' || $1 || ' hours')
        ORDER BY id
        LIMIT 20
        "#,
    )
    .bind(hours)
    .fetch_all(state.db.inner())
    .await
    .map_err(|e| e.to_string())?;

    for order_id in rows {
        if semi::decline_cancel(state, order_id).await.is_err() {
            continue;
        }
        info!("заказ #{order_id}: отмена без ответа, возврат в работу");

        // Молча вернуть заказ в работу нельзя: человек считает, что отменил, и
        // ждёт денег, а работа пошла дальше.
        let parties: Option<(i64, Option<i64>)> = sqlx::query_as(
            r#"
            SELECT b.tg_id, e.tg_id
            FROM orders o
            JOIN users b ON b.id = o.buyer_id
            LEFT JOIN users e ON e.id = o.executor_id
            WHERE o.id = $1
            "#,
        )
        .bind(order_id)
        .fetch_optional(state.db.inner())
        .await
        .ok()
        .flatten();

        let Some((buyer_tg, executor_tg)) = parties else {
            continue;
        };

        let _ = state
            .bot
            .send_message(
                ChatId(buyer_tg),
                format!(
                    "{} Отмену заказа #{order_id} вторая сторона не подтвердила, заказ снова в работе. Если он действительно не нужен — запроси отмену ещё раз или напиши в поддержку.",
                    crate::emojis::ce(&crate::emojis::HOURGLASS)
                ),
            )
            .parse_mode(ParseMode::Html)
            .await;

        if let Some(executor_tg) = executor_tg {
            let _ = state
                .bot
                .send_message(
                    ChatId(executor_tg),
                    format!(
                        "{} Отмена заказа #{order_id} не подтвердилась — можно работать дальше.",
                        crate::emojis::ce(&crate::emojis::SUCCESS)
                    ),
                )
                .parse_mode(ParseMode::Html)
                .await;
        }
    }

    Ok(())
}

/// Приветственный промокод: выдача и короткое сообщение покупателю.
///
/// Выдаётся один раз и только после первого завершённого заказа — условие
/// живёт в `promo::issue_welcome_promo`, здесь лишь цикл и доставка.
async fn maybe_issue_welcome_promo(state: &AppState, buyer_id: i32) {
    let code = match promo::issue_welcome_promo(state, buyer_id).await {
        Ok(Some(code)) => code,
        Ok(None) => return,
        Err(e) => {
            warn!("приветственный промокод не выдан: {e}");
            return;
        }
    };

    let Some(tg_id) = crate::services::executors::tg_id(state, buyer_id)
        .await
        .ok()
        .flatten()
    else {
        warn!("покупателя {buyer_id} нет в базе — промокод {code} не кому отправить");
        return;
    };

    let text = format!(
        "{} Держи промокод <code>{code}</code> — скидка {} на любой заказ, действует {} дней.",
        ce(&GIFT),
        promo_percent_label(state).await,
        settings::count(state, "welcome_promo_valid_days")
            .await
            .max(1)
    );
    let sent = state
        .bot
        .send_message(ChatId(tg_id), text)
        .parse_mode(ParseMode::Html)
        .await;
    if let Err(e) = sent {
        info!("покупатель {buyer_id} не прочитал промокод: {e}");
    }
}

/// Скидка в человеческом виде: 3.00% → «3%».
async fn promo_percent_label(state: &AppState) -> String {
    let bp = settings::percent_bp(state, "welcome_promo_percent").await;
    let percent = bp as f64 / 100.0;
    if percent.fract() == 0.0 {
        format!("{}%", percent as i64)
    } else {
        format!("{percent}%")
    }
}

/// Цикл приветственных промокодов: раз в welcome_promo_poll_sec.
async fn loop_welcome_promos(state: AppState) {
    loop {
        let every = settings::count(&state, "welcome_promo_poll_sec")
            .await
            .max(60) as u64;
        tokio::time::sleep(Duration::from_secs(every)).await;

        let buyers: Vec<i32> = match sqlx::query_scalar(
            r#"
            SELECT u.id FROM users u
            WHERE u.welcome_promo_issued = 0
              AND EXISTS (SELECT 1 FROM orders o WHERE o.buyer_id = u.id AND o.status = 'completed')
            ORDER BY u.id
            LIMIT 20
            "#,
        )
        .fetch_all(state.db.inner())
        .await
        {
            Ok(rows) => rows,
            Err(e) => {
                warn!("не нашли покупателей без промокода: {e}");
                continue;
            }
        };

        for buyer_id in buyers {
            maybe_issue_welcome_promo(&state, buyer_id).await;
        }
    }
}

/// Сверка балансов раз в час: расхождение — это инцидент, а не округление, и
/// узнать о нём надо до того, как его заметит покупатель.
async fn loop_reconcile(state: AppState) {
    loop {
        tokio::time::sleep(Duration::from_secs(3600)).await;

        match crate::services::reconcile::check(&state).await {
            Ok((true, _)) => {}
            Ok((false, issues)) => {
                for issue in issues {
                    warn!("сверка: {issue}");
                    state
                        .alerts
                        .send(format!(
                            "{} Сверка не сошлась: {issue}",
                            crate::emojis::ce(&crate::emojis::ADMIN_RECONCILE)
                        ))
                        .ok();
                }
            }
            Err(e) => warn!("сверка не прошла: {e}"),
        }

        // Режимы ввода живут в таблице fsm_states и протухают по времени
        // (admin::FSM_TTL_MINUTES). Удаляем то, что уже нельзя прочитать:
        // без этого строки копятся годами. Запас — час сверх TTL, чтобы не
        // стереть запись, которую читающий поток собирался прочитать.
        let dropped = sqlx::query(
            r#"
            DELETE FROM fsm_states
            WHERE updated_at < strftime('%Y-%m-%dT%H:%M:%SZ','now', $1)
            "#,
        )
        .bind(format!(
            "-{} minutes",
            crate::services::admin::FSM_TTL_MINUTES + 60
        ))
        .execute(state.db.inner())
        .await
        .map(|r| r.rows_affected())
        .unwrap_or(0);
        if dropped > 0 {
            info!("чистка состояний ввода: удалено строк {dropped}");
        }

        // SMS-код — часть реквизита входа в аккаунт. Он нужен кнопке
        // «Копировать», пока заказ свежий; дальше в базе лежит ключ, которым
        // уже воспользовались. Обнуляем доставленное, заказ и сумма при этом
        // остаются: по ним сверка и гарантия.
        let kept_days = settings::count(&state, "phone_change_code_keep_days")
            .await
            .clamp(1, 90);
        let cleared = sqlx::query(
            r#"
            UPDATE orders SET code_text = NULL
            WHERE kind = 'phone_change' AND code_text IS NOT NULL
              AND code_delivered_at IS NOT NULL
              AND code_delivered_at <= strftime('%Y-%m-%dT%H:%M:%SZ','now', $1)
            "#,
        )
        .bind(format!("-{kept_days} days"))
        .execute(state.db.inner())
        .await
        .map(|r| r.rows_affected())
        .unwrap_or(0);
        if cleared > 0 {
            info!("чистка доставленных кодов: обнулено заказов {cleared}");
        }
    }
}
