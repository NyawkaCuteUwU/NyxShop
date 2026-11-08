use serde::Deserialize;
use tracing::{error, info, warn};

use teloxide::prelude::*;

use crate::money::format_cents;
use crate::services::{settings, AppState};

/// Минимальное и максимальное пополнение за раз, в центах.
pub const MIN_DEPOSIT_CENTS: i64 = 100;
pub const MAX_DEPOSIT_CENTS: i64 = 100_000;

#[derive(Debug, Deserialize, Clone)]
struct CryptoPayInvoice {
    invoice_id: i64,
    #[allow(dead_code)]
    status: String,
    #[serde(default)]
    pay_url: String,
    #[serde(default)]
    bot_invoice_url: String,
}

#[derive(Debug, Deserialize)]
struct CryptoPayResponse<T> {
    ok: bool,
    result: Option<T>,
    #[serde(default)]
    error: Option<serde_json::Value>,
}

async fn cryptopay_call<T: for<'de> Deserialize<'de>>(
    state: &AppState,
    method: &str,
    params: serde_json::Value,
) -> Result<T, String> {
    let client = reqwest::Client::new();
    let resp = client
        .post(format!(
            "{}/{method}",
            state.settings.cryptopay_api_url.trim_end_matches('/')
        ))
        .header("Crypto-Pay-API-Token", &state.settings.cryptopay_api_token)
        .json(&params)
        .timeout(std::time::Duration::from_secs(30))
        .send()
        .await
        .map_err(|e| format!("CryptoPay: сеть недоступна ({e})"))?;

    // Читаем ответ текстом, а не сразу в структуру: на битом токене или ошибке
    // прокси приходит HTML или JSON другой формы, и дежурное «error decoding
    // response body» не объясняло админу ровным счётом ничего. Тут в ошибке —
    // код состояния и начало ответа.
    let status = resp.status();
    let text = resp
        .text()
        .await
        .map_err(|e| format!("CryptoPay: ответ не прочитать ({e})"))?;

    let body: CryptoPayResponse<T> = serde_json::from_str(&text).map_err(|e| {
        let snippet: String = text.chars().take(180).collect();
        format!("CryptoPay {method}: HTTP {status}, ответ не разобран ({e}): «{snippet}»")
    })?;

    if !body.ok {
        return Err(format!(
            "CryptoPay {}: {}",
            method,
            body.error
                .map(|e| e.to_string())
                .unwrap_or_else(|| "unknown error".into())
        ));
    }

    body.result
        .ok_or_else(|| format!("CryptoPay {method}: пустой result"))
}

/// Создание инвойса CryptoBot. Сумму отдаём строкой с двумя знаками — как просит API.
async fn create_invoice(
    state: &AppState,
    amount: i64,
    description: &str,
    payload: &str,
) -> Result<CryptoPayInvoice, String> {
    cryptopay_call::<CryptoPayInvoice>(
        state,
        "createInvoice",
        serde_json::json!({
            "asset": state.settings.cryptopay_asset,
            "amount": format_cents(amount),
            "description": description,
            "payload": payload,
        }),
    )
    .await
}

/// Пометить инвойс оплаченным (идемпотентно).
///
/// Если деньги или заказ закрыть не удалось, счёт возвращается в 'created':
/// иначе он навсегда остался бы «paid» без движения, и оплата пропала бы.
async fn mark_invoice_paid(
    state: &AppState,
    external_id: &str,
) -> Option<(i32, String, Option<i32>, i32)> {
    let row: Option<(i32, String, Option<i32>, i32)> = sqlx::query_as(
        r#"
        UPDATE invoices SET status = 'paid', paid_at = strftime('%Y-%m-%dT%H:%M:%SZ','now')
        WHERE external_id = $1 AND status IN ('created', 'expired')
        RETURNING id, purpose, order_id, user_id
        "#,
    )
    .bind(external_id)
    .fetch_optional(state.db.inner())
    .await
    .ok()
    .flatten();
    row
}

/// Вернуть счёт в 'created', чтобы опрос подхватил его снова.
async fn reopen_invoice(state: &AppState, external_id: &str) {
    if let Err(e) = sqlx::query(
        "UPDATE invoices SET status = 'created' WHERE external_id = $1 AND status = 'paid'",
    )
    .bind(external_id)
    .execute(state.db.inner())
    .await
    {
        warn!("счёт {external_id} не вернули в очередь: {e}");
    }
}

/// Создать инвойс на оплату заказа. Возвращает pay_url.
pub async fn create_order_invoice(
    state: &AppState,
    order_id: i32,
    user_internal_id: i32,
) -> Result<String, String> {
    let order: Option<(i32, i64, String)> =
        sqlx::query_as("SELECT buyer_id, price, status FROM orders WHERE id = $1")
            .bind(order_id)
            .fetch_optional(state.db.inner())
            .await
            .map_err(|e| e.to_string())?;

    let (buyer_id, price, status) = order.ok_or("заказ не найден")?;
    if buyer_id != user_internal_id {
        return Err("это не твой заказ".into());
    }
    if status != "awaiting_payment" {
        return Err("заказ уже оплачен или отменён".into());
    }

    // активный счёт уже есть — возвращаем его ссылку
    let existing: Option<String> = sqlx::query_scalar(
        "SELECT pay_url FROM invoices WHERE order_id = $1 AND purpose = 'order' AND status = 'created' ORDER BY id DESC LIMIT 1",
    )
    .bind(order_id)
    .fetch_optional(state.db.inner())
    .await
    .map_err(|e| e.to_string())?
    .flatten();
    if let Some(url) = existing {
        if !url.is_empty() {
            return Ok(url);
        }
    }

    let inv = create_invoice(
        state,
        price,
        &format!("NyxShop — заказ №{order_id}"),
        &format!("order:{order_id}"),
    )
    .await?;

    let url = invoice_url(&inv).ok_or("CryptoPay не вернул ссылку на оплату")?;

    sqlx::query(
        r#"
        INSERT INTO invoices (external_id, purpose, order_id, user_id, amount, asset, pay_url, status, created_at)
        VALUES ($1, 'order', $2, $3, $4, $5, $6, 'created', strftime('%Y-%m-%dT%H:%M:%SZ','now'))
        ON CONFLICT (external_id) DO UPDATE SET status = 'created', paid_at = NULL
        "#,
    )
    .bind(inv.invoice_id.to_string())
    .bind(order_id)
    .bind(user_internal_id)
    .bind(price)
    .bind(&state.settings.cryptopay_asset)
    .bind(&url)
    .execute(state.db.inner())
    .await
    .map_err(|e| e.to_string())?;

    info!("инвойс {} создан для заказа #{order_id}", inv.invoice_id);
    Ok(url)
}

/// Ссылка на оплату ещё не закрытого счёта заказа.
///
/// Нужна карточке заказа: покупатель мог выйти с экрана оплаты, а счёт живёт
/// дольше — без кнопки ему пришлось бы оформлять новый заказ.
pub async fn open_pay_url(state: &AppState, order_id: i32) -> Option<String> {
    sqlx::query_scalar::<_, String>(
        r#"
        SELECT pay_url FROM invoices
        WHERE order_id = $1 AND status = 'created' AND pay_url IS NOT NULL
        ORDER BY id DESC
        LIMIT 1
        "#,
    )
    .bind(order_id)
    .fetch_optional(state.db.inner())
    .await
    .ok()
    .flatten()
}

/// Создать инвойс на пополнение баланса.
pub async fn create_deposit_invoice(
    state: &AppState,
    user_internal_id: i32,
    amount: i64,
) -> Result<String, String> {
    if amount < MIN_DEPOSIT_CENTS {
        return Err("минимальная сумма пополнения — 1 USDT".into());
    }
    if amount > MAX_DEPOSIT_CENTS {
        return Err("слишком большая сумма за один раз".into());
    }

    // Открытый счёт на ту же сумму переиспользуем: каждый тап пресета создавал
    // новый invoice, таблица разрасталась, а старые ссылки оставались
    // платёжеспособными.
    let existing: Option<String> = sqlx::query_scalar(
        r#"
        SELECT pay_url FROM invoices
        WHERE user_id = $1 AND purpose = 'deposit' AND amount = $2 AND status = 'created'
          AND created_at >= strftime('%Y-%m-%dT%H:%M:%SZ','now','-' || $3 || ' seconds')
        ORDER BY id DESC LIMIT 1
        "#,
    )
    .bind(user_internal_id)
    .bind(amount)
    .bind(settings::count(state, "invoice_ttl_sec").await.max(60))
    .fetch_optional(state.db.inner())
    .await
    .map_err(|e| e.to_string())?
    .flatten();

    if let Some(url) = existing {
        if !url.is_empty() {
            return Ok(url);
        }
    }

    let inv = create_invoice(
        state,
        amount,
        "NyxShop — пополнение баланса",
        &format!("deposit:{user_internal_id}"),
    )
    .await?;

    let url = invoice_url(&inv).ok_or("CryptoPay не вернул ссылку на оплату")?;

    // Список колонок и значений должен совпадать по длине: в прошлой версии
    // сюда не попадал pay_url, и вставка падала на любом движке.
    sqlx::query(
        r#"
        INSERT INTO invoices (external_id, purpose, user_id, amount, asset, pay_url, status, created_at)
        VALUES ($1, 'deposit', $2, $3, $4, $5, 'created', strftime('%Y-%m-%dT%H:%M:%SZ','now'))
        ON CONFLICT (external_id) DO UPDATE SET status = 'created', paid_at = NULL
        "#,
    )
    .bind(inv.invoice_id.to_string())
    .bind(user_internal_id)
    .bind(amount)
    .bind(&state.settings.cryptopay_asset)
    .bind(&url)
    .execute(state.db.inner())
    .await
    .map_err(|e| e.to_string())?;

    Ok(url)
}

/// CryptoPay отдаёт bot_invoice_url (открывается в Telegram) или pay_url.
/// Ссылка на оплату из ответа CryptoPay.
///
/// Пустая строка — это не «ссылки нет», а отсутствующее поле, поэтому проверяем
/// и разбираемость: битую ссылку нельзя отдавать кнопке, иначе покупатель
/// уйдёт по ней в никуда и решит, что payment пропал.
fn invoice_url(inv: &CryptoPayInvoice) -> Option<String> {
    for candidate in [inv.bot_invoice_url.as_str(), inv.pay_url.as_str()] {
        if candidate.is_empty() {
            continue;
        }
        if reqwest::Url::parse(candidate).is_ok() {
            return Some(candidate.to_string());
        }
        tracing::warn!("CryptoPay вернул неразбираемую ссылку: {candidate}");
    }
    None
}

/// Опрос статусов неподтверждённых счетов.
///
/// В этой версии бота нет HTTP-сервера, поэтому вебхук CryptoBot физически
/// некуда принять: подтверждение оплаты приходит только опросом — как делала
/// Python-версия своим `invoice_poller`. Обработанные счета помечаются атомарным
/// UPDATE ... WHERE status='created', так что двойного зачисления не будет даже
/// если параллельно прилетит настоящий вебхук.
pub async fn poll_open_invoices(state: &AppState) -> Result<usize, String> {
    let batch = settings::count(state, "invoice_poll_batch").await.max(1) as i64;

    let pending: Vec<(i32, String)> = sqlx::query_as(
        // Просроченные локально счета тоже опрашиваем: счёт живёт на стороне
        // CryptoBot, и оплаченный после нашего TTL платёж иначе исчез бы бесследно.
        //
        // Порядок и окно обязательны: старые просроченные строки никуда не
        // уходят, и при `ORDER BY id` свежее пополнение просто не попадало бы в
        // батч — деньги принимались бы молча. Берём самых свежих и только за
        // последние 30 дней.
        r#"
        SELECT id, external_id FROM invoices
        WHERE status IN ('created', 'expired')
          AND created_at >= strftime('%Y-%m-%dT%H:%M:%SZ','now','-30 days')
        ORDER BY (status = 'created') DESC, id DESC
        LIMIT $1
        "#,
    )
    .bind(batch)
    .fetch_all(state.db.inner())
    .await
    .map_err(|e| e.to_string())?;

    if pending.is_empty() {
        return Ok(0);
    }

    let ids = pending
        .iter()
        .map(|(_, id)| id.as_str())
        .collect::<Vec<_>>()
        .join(",");
    // CryptoPay отдаёт счета объектом со списком в «items», а не массивом. С
    // ожиданием массива опрос падал на разборе ответа каждую минуту, и оплаченные
    // по ссылке заказы не применялись вовсе.
    let body = cryptopay_call::<serde_json::Value>(
        state,
        "getInvoices",
        serde_json::json!({ "invoice_ids": ids }),
    )
    .await
    .map_err(|e| e.to_string())?;

    let invoices: Vec<serde_json::Value> = match body {
        serde_json::Value::Object(map) => map
            .get("items")
            .and_then(|v| v.as_array())
            .cloned()
            .ok_or("CryptoPay getInvoices: в ответе нет списка счетов")?,
        serde_json::Value::Array(items) => items,
        _ => return Err("CryptoPay getInvoices: незнакомая форма ответа".into()),
    };

    let ttl = settings::count(state, "invoice_ttl_sec").await.max(60);
    let mut processed = 0usize;

    for invoice in invoices {
        let Some(id) = invoice.get("invoice_id").map(|v| match v {
            serde_json::Value::String(s) => s.clone(),
            other => other.to_string(),
        }) else {
            continue;
        };
        let status = invoice.get("status").and_then(|v| v.as_str()).unwrap_or("");

        if status == "paid" {
            // Вебхук-формат ждёт число; нечисловой id иначе молча выпадал из
            // обработки — счёт оставался «created», а оплата никогда не
            // применялась. Разбираем и логируем, чтобы такое было видно.
            let numeric: Option<i64> = id.trim().parse().ok().or_else(|| {
                warn!("CryptoPay вернул нечисловой invoice_id: {id}");
                None
            });
            if numeric.is_none() {
                continue;
            }
            handle_paid_update(
                state,
                &WebhookBody {
                    update_type: "invoice_paid".into(),
                    payload: Some(WebhookPayload {
                        invoice_id: numeric,
                        payload: None,
                    }),
                },
            )
            .await;
            processed += 1;
        } else if status == "expired" || is_expired(state, &id, ttl).await {
            expire_invoice(state, &id).await;
            processed += 1;
        }
    }

    // Добираем оплаченные счета, деньги по которым не дошли: процесс мог упасть
    // между «status=paid» и выдачей/зачислением.
    let recovered = recover_paid_invoices(state).await;

    Ok(processed + recovered)
}

/// Счета со статусом `paid`, у которых нет соответствующего движения.
///
/// Заказ всё ещё `awaiting_payment`, депозит без записи в журнале, или заявка на
/// очки всё ещё `created` — значит прошлая попытка оборвалась на полуслове.
/// Повтор безопасен: выдача, зачисление и возврат дубля идемпотентны по статусу
/// заказа, статусу заявки и уникальности строки журнала.
async fn recover_paid_invoices(state: &AppState) -> usize {
    let rows: Vec<(i32, String, String, Option<i32>, i32)> = match sqlx::query_as(
        r#"
        SELECT i.id, i.external_id, i.purpose, i.order_id, i.user_id
        FROM invoices i
        WHERE i.status = 'paid'
          AND (
                (i.purpose = 'order' AND EXISTS (
                    SELECT 1 FROM orders o WHERE o.id = i.order_id AND o.status = 'awaiting_payment'
                ))
             OR (i.purpose = 'deposit' AND NOT EXISTS (
                    SELECT 1 FROM transactions t WHERE t.invoice_id = i.id AND t.type = 'deposit'
                ))
             OR (i.purpose = 'rating_purchase' AND EXISTS (
                    SELECT 1 FROM rating_purchases rp
                    WHERE rp.external_id = i.external_id AND rp.status = 'created'
                ))
          )
        ORDER BY i.id DESC
        LIMIT 20
        "#,
    )
    .fetch_all(state.db.inner())
    .await
    {
        Ok(rows) => rows,
        Err(e) => {
            warn!("не удалось найти оплаченные без движения счета: {e}");
            return 0;
        }
    };

    let mut done = 0usize;
    for (invoice_id, external_id, purpose, order_id, user_id) in rows {
        warn!("счёт {external_id} оплачен, а движения нет — повторяем применение ({purpose})");
        apply_paid_invoice(state, invoice_id, &purpose, order_id, user_id, &external_id).await;
        done += 1;
    }

    done
}

async fn is_expired(state: &AppState, external_id: &str, ttl_sec: i64) -> bool {
    let created: Option<String> =
        sqlx::query_scalar("SELECT created_at FROM invoices WHERE external_id = $1")
            .bind(external_id)
            .fetch_optional(state.db.inner())
            .await
            .ok()
            .flatten();

    let Some(created) = created else { return false };
    match chrono::NaiveDateTime::parse_from_str(&created, "%Y-%m-%dT%H:%M:%SZ") {
        Ok(at) => {
            use chrono::{TimeZone, Utc};
            Utc.from_utc_datetime(&at) + chrono::Duration::seconds(ttl_sec) < Utc::now()
        }
        Err(_) => false,
    }
}

/// Гасим открытые счета заказа: оплата ему больше не нужна, а ссылка живёт до
/// своего TTL и приглашает заплатить второй раз.
///
/// Просроченный счёт опрос всё равно проверяет, так что платёж, пришедший уже
/// после отмены или возврата, не теряется — см. `refund_duplicate_payment`.
pub async fn expire_order_invoices(state: &AppState, order_id: i32) {
    sqlx::query(
        "UPDATE invoices SET status = 'expired' WHERE order_id = $1 AND status = 'created'",
    )
    .bind(order_id)
    .execute(state.db.inner())
    .await
    .ok();
}

/// То же внутри чужой транзакции: в SQLite запрос к пулу поверх открытой
/// write-транзакции блокирует всю базу.
pub(crate) async fn expire_order_invoices_tx(
    tx: &mut sqlx::SqliteConnection,
    order_id: i32,
) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE invoices SET status = 'expired' WHERE order_id = $1 AND status = 'created'")
        .bind(order_id)
        .execute(&mut *tx)
        .await
        .map(|_| ())
}

/// Счёт протух: сам счёт в 'expired', неоплаченный заказ отменяется с возвратом резерва.
async fn expire_invoice(state: &AppState, external_id: &str) {
    let row: Option<(i32, String, Option<i32>)> = sqlx::query_as(
        r#"
        UPDATE invoices SET status = 'expired'
        WHERE external_id = $1 AND status = 'created'
        RETURNING id, purpose, order_id
        "#,
    )
    .bind(external_id)
    .fetch_optional(state.db.inner())
    .await
    .ok()
    .flatten();

    let Some((_invoice_id, purpose, order_id)) = row else {
        return;
    };
    if purpose == "order" {
        if let Some(order_id) = order_id {
            if let Err(e) = crate::services::orders::expire_unpaid_order(state, order_id).await {
                warn!("не удалось отменить просроченный заказ #{order_id}: {e}");
            }
        }
    }
}

// ---------- вебхук ----------

#[derive(Debug, Deserialize)]
pub struct WebhookBody {
    pub update_type: String,
    #[serde(default)]
    pub payload: Option<WebhookPayload>,
}

#[derive(Debug, Deserialize)]
pub struct WebhookPayload {
    #[serde(default)]
    pub invoice_id: Option<i64>,
    #[allow(dead_code)]
    #[serde(default)]
    pub payload: Option<String>,
}

/// Обработка платежа из вебхука CryptoBot.
pub async fn handle_paid_update(state: &AppState, body: &WebhookBody) {
    if body.update_type != "invoice_paid" {
        return;
    }
    let Some(payload) = &body.payload else { return };
    let Some(external_id) = payload.invoice_id.map(|i| i.to_string()) else {
        return;
    };

    let Some((db_invoice_id, purpose, order_id, user_id)) =
        mark_invoice_paid(state, &external_id).await
    else {
        return; // уже обработан или неизвестный инвойс
    };

    apply_paid_invoice(
        state,
        db_invoice_id,
        &purpose,
        order_id,
        user_id,
        &external_id,
    )
    .await;
}

/// Применить оплаченный счёт: выдать заказ, зачислить депозит или начислить очки.
///
/// Вынесено из обработки вебхука, потому что тот же шаг нужен добирающему
/// циклу опроса: если процесс упал между «счёт paid» и движением денег, оплата
/// иначе осталась бы навсегда не применённой.
async fn apply_paid_invoice(
    state: &AppState,
    db_invoice_id: i32,
    purpose: &str,
    order_id: Option<i32>,
    user_id: i32,
    external_id: &str,
) {
    match purpose {
        "order" => {
            if let Some(order_id) = order_id {
                match crate::services::orders::complete_paid_order(state, order_id).await {
                    Ok(Some(status)) => {
                        if status == "published" {
                            // Полуавтоматика: товар не выдаём, заявку — в очередь
                            // исполнителей и покупателю о том, что её приняли.
                            crate::services::semi::publish(state, order_id).await.ok();
                            crate::services::semi::notify_published(state, order_id).await;
                        } else {
                            // Выдача идёт в фоне: она растягивается на паузу между
                            // сообщениями (Telegram не даёт больше одного в секунду),
                            // и в цикле опроса счётов такая пауза задерживала бы
                            // оплату других покупателей.
                            let state = state.clone();
                            tokio::spawn(async move {
                                crate::services::delivery::deliver_and_notify(&state, order_id)
                                    .await;
                            });
                        }
                    }
                    Ok(None) => {
                        // Заказ уже не ждёт оплаты: закрыт или отменён. Если отменён —
                        // деньги вернём на баланс, иначе они просто исчезнут.
                        let refund =
                            match crate::services::orders::refund_cancelled_order(state, order_id)
                                .await
                            {
                                Ok(amount) => {
                                    crate::services::delivery::notify_refund(
                                        state, order_id, amount,
                                    )
                                    .await;
                                    return;
                                }
                                // Отмена ни при чём: заказ уже оплачен другим способом, а
                                // значит этот платёж — второй. Его тоже возвращаем на
                                // баланс, иначе деньги останутся висеть у сервиса.
                                Err(e) => crate::services::orders::refund_duplicate_payment(
                                    state,
                                    order_id,
                                    db_invoice_id,
                                )
                                .await
                                .map_err(|e2| format!("{e}; дубликат не возвращён: {e2}")),
                            };
                        match refund {
                            Ok(amount) => {
                                warn!(
                                    "заказ #{order_id}: вторая оплата по счёту {external_id} — возвращаем {} USDT на баланс",
                                    format_cents(amount)
                                );
                                let _ = state.alerts.send(format!(
                                    "{} Заказ #{order_id} оплатили дважды (счёт {external_id}). Дубль {} USDT вернули покупателю на баланс.",
                                    crate::emojis::ce(&crate::emojis::ALERT),
                                    format_cents(amount)
                                ));
                                notify_duplicate(state, order_id, amount).await;
                            }
                            Err(e) => {
                                warn!("оплаченный заказ #{order_id} закрыть нельзя: {e}");
                                // Автоматический повтор здесь опаснее, чем ручное
                                // решение: счёт уже `paid`, и вторая попытка могла бы
                                // вернуть деньги там, где их уже вернули. Поэтому
                                // алерт несуммой, а суммой — её надо отдать человеку.
                                let amount: Option<i64> =
                                    sqlx::query_scalar("SELECT amount FROM invoices WHERE id = $1")
                                        .bind(db_invoice_id)
                                        .fetch_optional(state.db.inner())
                                        .await
                                        .ok()
                                        .flatten();

                                let _ = state.alerts.send(format!(
                                    "{} Заказ #{order_id} оплачен, но закрыть его не вышло: {}. Деньги по счёту {external_id}{} надо вернуть покупателю вручную.",
                                    crate::emojis::ce(&crate::emojis::ALERT),
                                    crate::html::esc(&e.to_string()),
                                    amount
                                        .map(|cents| format!(" ({} USDT)", format_cents(cents)))
                                        .unwrap_or_default()
                                ));
                            }
                        }
                    }
                    Err(e) => {
                        error!("не удалось завершить заказ #{order_id}: {e}");
                        // Счёт возвращаем в очередь: иначе оплата пропала бы навсегда.
                        reopen_invoice(state, external_id).await;
                    }
                }
            }
        }
        "deposit" => {
            let amount: Option<i64> =
                sqlx::query_scalar("SELECT amount FROM invoices WHERE id = $1")
                    .bind(db_invoice_id)
                    .fetch_one(state.db.inner())
                    .await
                    .ok();
            match amount {
                Some(amount) => {
                    if let Err(e) = crate::services::balance::credit_balance(
                        state,
                        user_id,
                        amount,
                        db_invoice_id,
                        "deposit",
                    )
                    .await
                    {
                        error!("не удалось зачислить депозит (invoice={db_invoice_id}): {e}");
                        reopen_invoice(state, external_id).await;
                    }
                }
                None => {
                    warn!("не нашли сумму инвойса {db_invoice_id}");
                    reopen_invoice(state, external_id).await;
                }
            }
        }
        "rating_purchase" => {
            match crate::services::executors::settle_rating_purchase(state, external_id).await {
                Ok(settled) if settled.granted > 0 || settled.refunded > 0 => {
                    // Покупателю важно, что рейтинг действительно вырос — и что
                    // несчитанные очки не пропали молча.
                    if let Ok(Some(tg_id)) = crate::services::executors::tg_id(state, user_id).await
                    {
                        let text = if settled.refunded > 0 {
                            format!(
                                "{} Очков рейтинга начислено {}, остальное помешал потолок — {} USDT вернули на баланс.",
                                crate::emojis::ce(&crate::emojis::SUCCESS),
                                settled.granted,
                                format_cents(settled.refunded)
                            )
                        } else {
                            format!(
                                "{} Оплату приняли, очки рейтинга начислены.",
                                crate::emojis::ce(&crate::emojis::SUCCESS)
                            )
                        };
                        let _ = state
                            .bot
                            .send_message(
                                teloxide::types::ChatId(tg_id),
                                format!("{} {}", text, crate::emojis::ce(&crate::emojis::STAR)),
                            )
                            .parse_mode(teloxide::types::ParseMode::Html)
                            .await;
                    }
                }
                // Заявка уже закрыта — повторная оплата не должна начислять очки дважды.
                Ok(_) => {}
                Err(e) => {
                    error!("покупку рейтинга не закрыли (invoice={db_invoice_id}): {e}");
                    reopen_invoice(state, external_id).await;
                }
            }
        }
        other => warn!("неизвестный purpose инвойса: {other}"),
    }
}

/// Покупателю — о том, что вторая оплата по уже закрытому заказу вернулась на
/// баланс. Молча зачислить деньги нельзя: человек видит два списания и ни одного
/// объяснения.
async fn notify_duplicate(state: &AppState, order_id: i32, amount_cents: i64) {
    let tg_id: Option<i64> = sqlx::query_scalar(
        "SELECT u.tg_id FROM orders o JOIN users u ON u.id = o.buyer_id WHERE o.id = $1",
    )
    .bind(order_id)
    .fetch_optional(state.db.inner())
    .await
    .ok()
    .flatten();

    let Some(tg_id) = tg_id else { return };
    let _ = state
        .bot
        .send_message(
            teloxide::types::ChatId(tg_id),
            format!(
                "{} Заказ #{order_id} уже был оплачен, а по ссылке ты заплатил ещё раз. Дубликат {} USDT вернули на баланс — им можно закрыть следующий заказ.",
                crate::emojis::ce(&crate::emojis::SUCCESS),
                format_cents(amount_cents)
            ),
        )
        .parse_mode(teloxide::types::ParseMode::Html)
        .await;
}
