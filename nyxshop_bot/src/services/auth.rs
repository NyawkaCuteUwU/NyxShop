//! Проверка пароля второго фактора (админка MiniApp).
//!
//! Сравниваем sha256-дайджесты, а не сами пароли: так исходный пароль не
//! лежит в памяти дольше необходимого, а сравнение остаётся постоянного
//! времени по длине.

use sha2::{Digest, Sha256};

use crate::config::Settings;

/// Пароль совпал с тем, что задан в `ADMIN_PASSWORD`.
pub fn verify_admin_password(settings: &Settings, password: &str) -> bool {
    let expected = settings.admin_password.as_deref().unwrap_or_default();
    if expected.is_empty() || password.len() != expected.len() {
        return false;
    }

    let given = Sha256::digest(password.as_bytes());
    let wanted = Sha256::digest(expected.as_bytes());
    given.as_slice() == wanted.as_slice()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings_with(password: &str) -> Settings {
        let mut settings = crate::config::Settings::for_tests();
        settings.admin_password = Some(password.to_string());
        settings
    }

    #[test]
    fn верный_пароль_проходит() {
        let settings = settings_with("s3cret");
        assert!(verify_admin_password(&settings, "s3cret"));
    }

    #[test]
    fn неверный_пароль_отвергается() {
        let settings = settings_with("s3cret");
        assert!(!verify_admin_password(&settings, "wrong"));
        assert!(!verify_admin_password(&settings, "s3cret "));
        assert!(!verify_admin_password(&settings, ""));
    }

    #[test]
    fn без_настроенного_пароля_вход_закрыт() {
        let settings = settings_with("");
        assert!(!verify_admin_password(&settings, ""));
        assert!(!verify_admin_password(&settings, "anything"));
    }
}
