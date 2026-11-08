//! Провайдер виртуальных номеров: 5sim (ТЗ 7.6).
//!
//! Слоя «несколько провайдеров» здесь два: `SmsProvider` как интерфейс и
//! `FiveSim` как единственная реализация — ровно как в Python-версии, где
//! `get_sms_provider` умел только `SIM_PROVIDER=fivesim`.
//!
//! Про деньги. Цены 5sim приходят в валюте из `sim_price_currency` (по умолчанию
//! RUB) дробным числом. Перевод в USDT делаем целыми: стоимость в копейках
//! умножается на курс, помноженный на 10^9, и делится на 10^9. float не участвует.

use serde_json::Value;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};
use tracing::warn;

use crate::services::{alerter, settings, AppState};

const BASE: &str = "https://5sim.biz/v1";
const MAX_RETRIES: u32 = 4;
const SOURCE: &str = "5sim";

#[derive(Debug)]
pub enum SmsError {
    /// Номеров нет — это не авария провайдера, а сигнал «попробуй другого».
    NoNumbersAvailable,
    /// Сеть/5xx/битый JSON: подлежит ретраю и алерту.
    Transient(String),
    /// Настройки неверны: ретрай бессмысленен, чинить надо .env, а не сервис.
    Config(String),
}

impl std::fmt::Display for SmsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SmsError::NoNumbersAvailable => write!(f, "нет свободных номеров"),
            SmsError::Transient(e) => write!(f, "{e}"),
            SmsError::Config(e) => write!(f, "{e}"),
        }
    }
}

#[derive(Debug, Clone)]
pub struct BoughtNumber {
    pub order_id: String,
    pub phone: String,
}

#[derive(Debug, Clone)]
pub struct CheckResult {
    pub code: Option<String>,
}

/// Оператор в прайс-листе провайдера.
#[derive(Debug, Clone)]
pub struct OperatorPrice {
    pub name: String,
    /// Стоимость провайдера в центах USDT (уже пересчитанная).
    pub price_cents: i64,
}

/// Страна и её операторы.
#[derive(Debug, Clone)]
pub struct CountryPrice {
    pub country: String,
    pub operators: Vec<OperatorPrice>,
}

fn client() -> Result<&'static reqwest::Client, SmsError> {
    static CLIENT: OnceLock<Option<reqwest::Client>> = OnceLock::new();
    let slot = CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .timeout(Duration::from_secs(30))
            .build()
            .ok()
    });
    // Паника здесь убила бы фоновый воркер навсегда, поэтому возвращаем ошибку.
    slot.as_ref()
        .ok_or_else(|| SmsError::Transient("HTTP-клиент не собрался".to_string()))
}

/// Кэш сырого прайс-листа: 60 секунд, как в оригинале.
fn price_cache() -> &'static Mutex<(Instant, Value)> {
    static CACHE: OnceLock<Mutex<(Instant, Value)>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new((Instant::now() - Duration::from_secs(600), Value::Null)))
}

async fn get_json(state: &AppState, path: &str) -> Result<Value, SmsError> {
    // Реализован один провайдер. Если в .env прописали другой — это ошибка
    // конфигурации, а не повод молча слать запросы в никуда.
    if !state.settings.sim_provider.eq_ignore_ascii_case("fivesim") {
        return Err(SmsError::Transient(format!(
            "провайдер {:?} не поддерживается: реализован только fivesim",
            state.settings.sim_provider
        )));
    }

    // Ключ обязателен: без него запросы всё равно падают, но каждый тик воркера
    // сжигал бы по 4 ретрая с 30-секундным таймаутом — и покупатель ждал бы
    // номер вместо мгновенной «настройки не заданы».
    if state.settings.sim_api_key.trim().is_empty() {
        return Err(SmsError::Config(
            "SIM_API_KEY не задан — провайдер номеров недоступен".to_string(),
        ));
    }

    let url = format!("{BASE}{path}");
    let mut last = String::new();

    for attempt in 0..MAX_RETRIES {
        let result = client()?
            .get(&url)
            .header(
                "Authorization",
                format!("Bearer {}", state.settings.sim_api_key),
            )
            .header("Accept", "application/json")
            .send()
            .await;

        match result {
            Err(e) => {
                last = format!("сеть: {e}");
            }
            Ok(response) => {
                let status = response.status();
                if status.as_u16() == 404 && path.contains("/buy/") {
                    alerter::record_success(SOURCE);
                    return Err(SmsError::NoNumbersAvailable);
                }
                if matches!(status.as_u16(), 500 | 502 | 503 | 504) {
                    last = format!("провайдер ответил {status}");
                } else if !status.is_success() {
                    last = format!("провайдер ответил {status}");
                    alerter::record_error(state, SOURCE, &last).await;
                    return Err(SmsError::Transient(last));
                } else {
                    let text = response.text().await.map_err(|e| {
                        SmsError::Transient(format!("не удалось прочитать ответ: {e}"))
                    })?;
                    if text.trim().is_empty() {
                        return Ok(Value::Object(serde_json::Map::new()));
                    }
                    match serde_json::from_str::<Value>(&text) {
                        Ok(value) => {
                            alerter::record_success(SOURCE);
                            return Ok(value);
                        }
                        Err(e) => last = format!("битый JSON: {e}"),
                    }
                }
            }
        }

        if attempt + 1 < MAX_RETRIES {
            let pause = 2u64.pow(attempt);
            warn!("5sim: попытка {attempt} не удалась ({last}), повторяю через {pause} с");
            tokio::time::sleep(Duration::from_secs(pause)).await;
        }
    }

    alerter::record_error(state, SOURCE, &last).await;
    Err(SmsError::Transient(last))
}

/// Прайс-лист по странам: страна → операторы с ценами провайдера.
///
/// Разбор понимает обе формы ответа 5sim:
///   `{"telegram": {"russia": {"beeline": {...}}}}` — продукт сверху (формат
///   `/guest/prices`, актуальный) и
///   `{"russia": {"telegram": {"beeline": {...}}}}` — страна сверху (формат
///   `/guest/countries`).
/// Операторы «any»/«*» и те, у которых нет свободных номеров, скрываются.
pub async fn price_table(state: &AppState) -> Result<Vec<CountryPrice>, SmsError> {
    let body = fetch_prices(state).await?;

    let currency = settings::text(state, "sim_price_currency").await;
    let fx = settings::fx_nano(state, &currency).await;
    if fx == 0 {
        warn!("нет курса {currency} в sim_fx, считаю цены как есть");
    }

    Ok(parse_prices(&body, fx))
}

/// Сырой ответ прайс-листа с кэшем на 60 секунд.
async fn fetch_prices(state: &AppState) -> Result<Value, SmsError> {
    {
        let cache = price_cache()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if cache.0.elapsed() < Duration::from_secs(60) && !cache.1.is_null() {
            return Ok(cache.1.clone());
        }
    }

    let body = get_json(state, "/guest/prices?product=telegram").await?;

    let mut cache = price_cache()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    cache.1 = body.clone();
    cache.0 = Instant::now();
    Ok(body)
}

/// Разбор ответа прайс-листа в страны и операторов.
fn parse_prices(body: &Value, fx: i128) -> Vec<CountryPrice> {
    let Some(root) = body.as_object() else {
        return Vec::new();
    };

    // Срез по продукту: если сверху лежит продукт, дальше идут страны.
    let countries: &serde_json::Map<String, Value> = match root.get("telegram") {
        Some(value) if value.is_object() => value.as_object().unwrap(),
        _ => root,
    };

    let mut result: Vec<CountryPrice> = Vec::new();

    for (country, payload) in countries {
        let Some(payload) = payload.as_object() else {
            continue;
        };
        let Some(operators) = operators_of(payload) else {
            continue;
        };

        let mut list: Vec<OperatorPrice> = Vec::new();
        for (name, detail) in operators {
            // «Любой оператор» отдельной кнопкой не показываем.
            if name.eq_ignore_ascii_case("any") || name == "*" {
                continue;
            }
            let Some(detail) = detail.as_object() else {
                continue;
            };

            let cost = detail
                .get("Cost")
                .or_else(|| detail.get("cost"))
                .and_then(|v| {
                    v.as_str()
                        .map(|s| s.to_string())
                        .or_else(|| v.as_f64().map(|f| f.to_string()))
                });
            let count = detail
                .get("Count")
                .or_else(|| detail.get("count"))
                .and_then(|v| v.as_i64())
                .unwrap_or(0);

            let Some(cost) = cost else { continue };
            if count <= 0 {
                continue;
            }

            // Стоимость провайдера в «миллионных» долях валюты: 0.15 -> 150000.
            let Some(raw) = parse_scaled(&cost) else {
                warn!("5sim: не понял цену {country}/{name} = {cost:?}");
                continue;
            };

            let price_cents = if fx > 0 {
                // raw(×10^6 валюты) * fx(×10^9 USDT за единицу валюты) / 10^6 / 10^9 * 100
                (raw as i128 * fx * 100 / 1_000_000 / 1_000_000_000).max(1) as i64
            } else {
                (raw as i128 * 100 / 1_000_000).max(1) as i64
            };

            list.push(OperatorPrice {
                name: name.clone(),
                price_cents,
            });
        }

        if list.is_empty() {
            continue;
        }
        list.sort_by_key(|o| o.price_cents);
        result.push(CountryPrice {
            country: country.clone(),
            operators: list,
        });
    }

    result
}

/// Внутри страны операторы лежат либо сразу (`{op: price}`), либо под
/// продуктом (`{product: {op: price}}`) — отличаем по наличию Cost/cost.
fn operators_of(
    payload: &serde_json::Map<String, Value>,
) -> Option<&serde_json::Map<String, Value>> {
    if !payload.values().all(|value| value.is_object()) {
        return None;
    }

    let sample = payload.values().next();
    let sample_inner = sample
        .and_then(|value| value.as_object())
        .and_then(|map| map.values().next());

    match sample_inner {
        Some(inner) if inner.get("Cost").is_some() || inner.get("cost").is_some() => {
            // payload = {product: {op: price}} — берём наш продукт.
            payload
                .get("telegram")
                .or_else(|| payload.get("activate"))
                .and_then(|value| value.as_object())
        }
        _ => Some(payload),
    }
}

/// "0.15" -> 150000 (×10^6). Целые дроби приводим кscale 6 знаками.
fn parse_scaled(text: &str) -> Option<i64> {
    let text = text.trim();
    let (whole, frac) = text.split_once('.').unwrap_or((text, ""));
    if whole.is_empty() || !whole.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    if !frac.chars().all(|c| c.is_ascii_digit()) || frac.len() > 6 {
        return None;
    }
    let mut scaled: i64 = whole.parse::<i64>().ok()? * 1_000_000;
    if !frac.is_empty() {
        let mut digits = frac.to_string();
        while digits.len() < 6 {
            digits.push('0');
        }
        scaled += digits.parse::<i64>().ok()?;
    }
    Some(scaled)
}

/// Цена для покупателя: стоимость провайдера плюс наценка сервиса.
///
/// План по провайдерам (задан владельцем бота): #1 — getSms (по умолчанию),
/// #2 — greedySms, #3 — 5Sim, наценка 25% к цене номера из API. Сейчас
/// реализован только 5Sim и наценка берётся из настройки
/// `phone_change_margin_percent` (по умолчанию 20%): автоматической смены
/// номера в боте пока нет, и менять наценку задним числом нельзя — по старым
/// заказам она уже посчитана.
pub async fn price_for_buyer(state: &AppState, provider_cents: i64) -> i64 {
    let margin_bp = settings::percent_bp(state, "phone_change_margin_percent").await;
    let markup = provider_cents as i128 * margin_bp as i128 / 10_000;
    provider_cents + markup as i64
}

pub async fn buy_number(
    state: &AppState,
    country: &str,
    operator: &str,
) -> Result<BoughtNumber, SmsError> {
    let retries = settings::count(state, "phone_change_buy_retries")
        .await
        .max(1) as u32;
    let mut last = SmsError::Transient("не пытался купить".into());

    for attempt in 0..retries {
        let path = format!(
            "/user/buy/activation/{}/{}/telegram",
            url_bit(country),
            url_bit(operator)
        );
        match get_json(state, &path).await {
            Ok(body) => {
                let id = body.get("id").map(|v| match v {
                    Value::String(s) => s.clone(),
                    other => other.to_string(),
                });
                let phone = body
                    .get("phone")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string());
                match (id, phone) {
                    (Some(order_id), Some(phone)) if !phone.is_empty() => {
                        return Ok(BoughtNumber { order_id, phone })
                    }
                    _ => last = SmsError::Transient("провайдер вернул ответ без id/phone".into()),
                }
            }
            Err(e) => last = e,
        }

        if attempt + 1 < retries {
            warn!("5sim: покупка не удалась ({last}), повторяю через 15 с");
            tokio::time::sleep(Duration::from_secs(15)).await;
        }
    }

    Err(last)
}

pub async fn check_code(
    state: &AppState,
    provider_order_id: &str,
) -> Result<CheckResult, SmsError> {
    let body = get_json(
        state,
        &format!("/user/check/{}", url_bit(provider_order_id)),
    )
    .await?;

    let code = body
        .get("sms_list")
        .or_else(|| body.get("sms"))
        .and_then(|v| v.as_array())
        .and_then(|list| list.last())
        .and_then(|sms| sms.get("code"))
        .and_then(|c| c.as_str())
        .map(|s| s.to_string());

    Ok(CheckResult { code })
}

/// Отказаться от номера (возврат денег на баланс провайдера).
pub async fn ban_number(state: &AppState, provider_order_id: &str) -> Result<(), SmsError> {
    get_json(state, &format!("/user/ban/{}", url_bit(provider_order_id))).await?;
    Ok(())
}

/// Подтвердить получение кода — номер перестаёт считаться выданным.
pub async fn finish_number(state: &AppState, provider_order_id: &str) -> Result<(), SmsError> {
    get_json(
        state,
        &format!("/user/finish/{}", url_bit(provider_order_id)),
    )
    .await?;
    Ok(())
}

fn url_bit(value: &str) -> String {
    // Страны и операторы приходят от провайдера же; экранируем, чтобы имя вида
    // "united states/att" не сломало URL.
    value.replace(' ', "-")
}
