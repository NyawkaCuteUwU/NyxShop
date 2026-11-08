//! Проверка подписи Telegram initData.
//!
//! MiniApp присылает `X-Telegram-Init-Data` — строку, подписанную Telegram.
//! Подпись проверяется HMAC-SHA-256 от bot_token, поэтому подделать её нельзя:
//! без верного токена сервера запрос не проходит.
//!
//! Схема проверки — документация Telegram:
//! https://core.telegram.org/bots/webapps#validating-data-received-via-the-mini-app

use axum::{
    body::Body,
    extract::State,
    http::{Request, StatusCode},
    middleware::Next,
    response::Response,
};
use hmac::{Hmac, Mac};
use sha2::Sha256;
use tracing::warn;

use crate::services::AppState;

type HmacSha256 = Hmac<Sha256>;

/// Подписанный пользователь MiniApp. Кладётся в extensions запроса.
#[derive(Debug, Clone)]
pub struct AuthUser {
    /// id строки в `users` — по нему считаются заказы и баланс.
    pub internal_id: i32,
    /// Аватар из initData: в базе его нет, а профиль в MiniApp его показывает.
    pub photo_url: Option<String>,
    pub is_admin: bool,
}

/// Данные пользователя из initData.
#[derive(Debug)]
struct TelegramUser {
    tg_id: i64,
    first_name: Option<String>,
    last_name: Option<String>,
    username: Option<String>,
    photo_url: Option<String>,
}

/// Минимальный percent-декодер: Telegram кодирует user через
/// encodeURIComponent, поэтому '+' остаётся плюсом.
fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(b) = u8::from_str_radix(
                std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or("zz"),
                16,
            ) {
                out.push(b);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Проверка подписи initData.
///
/// ВАЖНО: data-check-string собирается из СЫРЫХ значений initData —
/// именно так, как их подписал Telegram. Декодировать %XX можно только
/// после того, как подпись сверена.
fn verify_init_data(bot_token: &str, raw: &str) -> Result<TelegramUser, String> {
    let pairs: Vec<(String, String)> = raw
        .split('&')
        .filter_map(|chunk| {
            let (k, v) = chunk.split_once('=')?;
            Some((k.to_owned(), v.to_owned()))
        })
        .collect();

    let hash_value = pairs
        .iter()
        .find(|(k, _)| k == "hash")
        .map(|(_, v)| v.clone())
        .ok_or("нет поля hash")?;

    let mut rest: Vec<(String, String)> =
        pairs.iter().filter(|(k, _)| k != "hash").cloned().collect();
    rest.sort_by(|a, b| a.0.cmp(&b.0));

    let data_check = rest
        .iter()
        .map(|(k, v)| format!("{}={}", k, v))
        .collect::<Vec<_>>()
        .join("\n");

    // secret = HMAC_SHA256(key="WebAppData", msg=bot_token)
    let mut mac = HmacSha256::new_from_slice(b"WebAppData").map_err(|e| e.to_string())?;
    mac.update(bot_token.as_bytes());
    let secret = mac.finalize().into_bytes();

    // hash = hex(HMAC_SHA256(key=secret, msg=data_check_string))
    let mut mac = HmacSha256::new_from_slice(&secret).map_err(|e| e.to_string())?;
    mac.update(data_check.as_bytes());
    let computed = hex::encode(mac.finalize().into_bytes());

    // сравнение фиксированной длины — устойчиво к подделке длины
    if computed.len() != hash_value.len() || !computed.eq_ignore_ascii_case(&hash_value) {
        return Err("подпись не сошлась".into());
    }

    // replay-защита: initData старше суток не принимаем
    if let Some(auth_date) = rest.iter().find(|(k, _)| k == "auth_date").map(|(_, v)| v) {
        let ts: i64 = auth_date.parse().map_err(|_| "битый auth_date")?;
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        if now - ts > 86_400 {
            return Err("initData устарел, переоткрой приложение".into());
        }
    }

    let user_json = rest
        .iter()
        .find(|(k, _)| k == "user")
        .map(|(_, v)| percent_decode(v.as_str()))
        .ok_or("нет поля user")?;

    let user: serde_json::Value =
        serde_json::from_str(&user_json).map_err(|e| format!("битый user json: {e}"))?;

    let tg_id = user["id"].as_i64().ok_or("нет user.id")?;

    let opt = |k: &str| user[k].as_str().map(|s| s.to_owned());
    Ok(TelegramUser {
        tg_id,
        first_name: opt("first_name"),
        last_name: opt("last_name"),
        username: opt("username"),
        photo_url: opt("photo_url"),
    })
}

/// Слой авторизации: проверяет подпись, апсертит пользователя,
/// кладёт `AuthUser` в extensions. Без подписи — 401.
pub async fn init_data_auth(
    State(state): State<AppState>,
    mut req: Request<Body>,
    next: Next,
) -> Result<Response, StatusCode> {
    let header = req
        .headers()
        .get("X-Telegram-Init-Data")
        .and_then(|v| v.to_str().ok())
        .ok_or_else(|| {
            warn!("нет X-Telegram-Init-Data на {}", req.uri().path());
            StatusCode::UNAUTHORIZED
        })?
        .to_owned();

    let telegram_user = match verify_init_data(&state.settings.bot_token, &header) {
        Ok(u) => u,
        Err(e) => {
            warn!("initData не прошёл проверку: {e}");
            return Err(StatusCode::UNAUTHORIZED);
        }
    };

    let internal_id = crate::services::profile::upsert_user(
        &state,
        telegram_user.tg_id,
        telegram_user.username.clone(),
        telegram_user.first_name.clone(),
        telegram_user.last_name.clone(),
    )
    .await
    .map_err(|e| {
        warn!("upsert_user не удался: {e}");
        StatusCode::INTERNAL_SERVER_ERROR
    })?;

    // Заблокированный пользователь в магазин не пускаем: блокировка в боте
    // закрывает доступ к заказу, а не только к переписке.
    let blocked: i64 =
        sqlx::query_scalar("SELECT COALESCE(is_blocked, 0) FROM users WHERE id = $1")
            .bind(internal_id)
            .fetch_one(state.db.inner())
            .await
            .unwrap_or(0);
    if blocked != 0 {
        return Err(StatusCode::FORBIDDEN);
    }

    let is_admin = crate::services::support::is_admin(&state, telegram_user.tg_id).await;

    req.extensions_mut().insert(AuthUser {
        internal_id,
        photo_url: telegram_user.photo_url,
        is_admin,
    });

    Ok(next.run(req).await)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Тот же токен, что и в tools/gen_initdata.py: подпись считается
    /// независимо от кода проверки, иначе тест ничего не проверял бы.
    const TOKEN: &str = "123456:TEST";

    fn sign(params: &[(&str, &str)]) -> String {
        let mut sorted: Vec<(&str, &str)> = params.to_vec();
        sorted.sort_by(|a, b| a.0.cmp(b.0));

        let data_check = sorted
            .iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>()
            .join("\n");

        let mut mac = HmacSha256::new_from_slice(b"WebAppData").unwrap();
        mac.update(TOKEN.as_bytes());
        let secret = mac.finalize().into_bytes();

        let mut mac = HmacSha256::new_from_slice(&secret).unwrap();
        mac.update(data_check.as_bytes());
        let hash = hex::encode(mac.finalize().into_bytes());

        let mut out: Vec<String> = params.iter().map(|(k, v)| format!("{k}={v}")).collect();
        out.push(format!("hash={hash}"));
        out.join("&")
    }

    fn init_data() -> String {
        let user = serde_json::json!({
            "id": 42,
            "first_name": "Тест",
            "username": "tester",
        })
        .to_string();
        sign(&[
            ("query_id", "AA"),
            ("user", &percent_encode(&user)),
            ("auth_date", "2000000000"),
        ])
    }

    /// percent-encoding ровно как делает Telegram (encodeURIComponent).
    fn percent_encode(s: &str) -> String {
        let mut out = String::new();
        for byte in s.as_bytes() {
            match byte {
                b'A'..=b'Z'
                | b'a'..=b'z'
                | b'0'..=b'9'
                | b'-'
                | b'_'
                | b'.'
                | b'!'
                | b'~'
                | b'*'
                | b'\''
                | b'('
                | b')' => out.push(*byte as char),
                _ => out.push_str(&format!("%{byte:02X}")),
            }
        }
        out
    }

    #[test]
    fn подпись_проходит_и_пользователь_читается() {
        let user = verify_init_data(TOKEN, &init_data()).expect("подпись должна сойтись");
        assert_eq!(user.tg_id, 42);
        assert_eq!(user.first_name.as_deref(), Some("Тест"));
        assert_eq!(user.username.as_deref(), Some("tester"));
    }

    #[test]
    fn подделка_подписи_отвергается() {
        let tampered = init_data().replace("hash=", "hash=0");
        let err = verify_init_data(TOKEN, &tampered).unwrap_err();
        assert!(err.contains("подпись"), "неожиданная ошибка: {err}");
    }

    #[test]
    fn чужой_токен_отвергается() {
        let err = verify_init_data("999:OTHER", &init_data()).unwrap_err();
        assert!(err.contains("подпись"), "неожиданная ошибка: {err}");
    }

    #[test]
    #[allow(non_snake_case)]
    fn старый_initData_отвергается() {
        let user = serde_json::json!({"id": 1}).to_string();
        let raw = sign(&[("user", &percent_encode(&user)), ("auth_date", "1")]);
        let err = verify_init_data(TOKEN, &raw).unwrap_err();
        assert!(err.contains("устарел"), "неожиданная ошибка: {err}");
    }

    #[test]
    fn percent_декодер_разворачивает_кириллицу() {
        assert_eq!(
            percent_decode("%D0%9F%D1%80%D0%B8%D0%B2%D0%B5%D1%82"),
            "Привет"
        );
    }
}
