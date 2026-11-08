//! Шифрование файлов аккаунтов на покое (ТЗ 11.4).
//!
//! Формат: `nonce(12 байт) || AES-256-GCM(ключ из FILE_ENCRYPTION_KEY)`.
//! Аадом (дополнительным блоком) шифра служит контрольная сумма файла:
//! подменить содержимое строки
//! `files.content` другой шифрограммой из этой же базы не выйдет — GCM сверяет
//! метку вместе с данными, и чужой блок не расшифруется.
//!
//! Отступление от Python-версии, сделанное сознательно: там был Fernet
//! (CBC + HMAC), а Fernet в Rust требует OpenSSL, которого в этой сборке нет.
//! AES-256-GCM — тот же AES из ТЗ, заодно с аутентификацией, и чистый Rust.
//! Совместимость со старыми токенами не нужна: на SQLite база поднимается с нуля,
//! зашифрованных файлов из прошлой жизни в ней нет.
//!
//! Ключ — те же 32 байта в base64, что лежат в `FILE_ENCRYPTION_KEY`.

use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use base64::Engine;
use std::sync::Arc;

#[derive(Clone)]
pub struct Cipher {
    inner: Arc<Aes256Gcm>,
}

fn decode_key(key: &str) -> Option<[u8; 32]> {
    let key = key.trim();
    for engine in [
        base64::engine::general_purpose::STANDARD,
        base64::engine::general_purpose::URL_SAFE,
        base64::engine::general_purpose::URL_SAFE_NO_PAD,
    ] {
        if let Ok(bytes) = engine.decode(key) {
            if bytes.len() == 32 {
                let mut out = [0u8; 32];
                out.copy_from_slice(&bytes);
                return Some(out);
            }
        }
    }
    None
}

impl Cipher {
    /// Плохой ключ — это не «зашифруем чем попало», а остановка на старте:
    /// файлы, зашифрованные одним ключом, потом не прочитать другим.
    pub fn from_key(key: &str) -> Result<Self, String> {
        let bytes = decode_key(key)
            .ok_or_else(|| "FILE_ENCRYPTION_KEY должен быть 32 байтами в base64".to_string())?;
        Ok(Self {
            inner: Arc::new(Aes256Gcm::new_from_slice(&bytes).map_err(|e| e.to_string())?),
        })
    }

    /// `aad` — контекст строки (для файлов это sha256 содержимого). Он не
    /// шифруется и не меняется, но входит в метку: шифрограмму нельзя переставить
    /// в другую запись.
    pub fn encrypt(&self, plain: &[u8], aad: &[u8]) -> Vec<u8> {
        let mut raw = [0u8; 12];
        getrandom::fill(&mut raw).expect("системный генератор случайных чисел недоступен");
        let nonce = Nonce::try_from(raw.as_slice()).expect("12 байт — размер nonce AES-GCM");

        self.inner
            .encrypt(&nonce, Payload { msg: plain, aad })
            .map(|cipher| [raw.as_slice(), cipher.as_slice()].concat())
            // Ключ верный, данные in-memory — отказать шифрованию нечему.
            .unwrap_or_else(|e| panic!("шифрование не удалось: {e}"))
    }

    pub fn decrypt(&self, token: &[u8], aad: &[u8]) -> Result<Vec<u8>, String> {
        if token.len() < 12 {
            return Err("файл слишком короткий, чтобы быть шифрограммой".into());
        }
        let (nonce, cipher) = token.split_at(12);
        let nonce = Nonce::try_from(nonce).map_err(|_| "обрыв шифрограммы".to_string())?;
        self.inner
            .decrypt(
                &nonce,
                Payload {
                    msg: cipher,
                    aad,
                },
            )
            .map_err(|_| {
                "не удалось расшифровать файл: ключ не подходит, файл повреждён или это чужая шифрограмма".to_string()
            })
    }
}

/// Собирается один раз при старте процесса.
pub fn cipher_from_settings(settings: &crate::config::Settings) -> Result<Cipher, String> {
    Cipher::from_key(&settings.file_encryption_key)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key() -> String {
        let mut bytes = [0u8; 32];
        for (i, b) in bytes.iter_mut().enumerate() {
            *b = i as u8;
        }
        base64::engine::general_purpose::STANDARD.encode(bytes)
    }

    #[test]
    fn roundtrip() {
        let cipher = Cipher::from_key(&key()).unwrap();
        let token = cipher.encrypt(b"Telegram session bytes", b"sha-originals");
        assert_ne!(token, b"Telegram session bytes".to_vec());
        assert_eq!(
            cipher.decrypt(&token, b"sha-originals").unwrap(),
            b"Telegram session bytes"
        );
    }

    #[test]
    fn чужой_контекст_не_расшифровывает() {
        let cipher = Cipher::from_key(&key()).unwrap();
        let token = cipher.encrypt(b"data", b"sha-one");
        // Тот же ключ, тот же файл, но метка ставилась на другую запись.
        assert!(cipher.decrypt(&token, b"sha-two").is_err());
    }

    #[test]
    fn other_key_does_not_decrypt() {
        let cipher = Cipher::from_key(&key()).unwrap();
        let token = cipher.encrypt(b"data", b"sha");
        let other =
            Cipher::from_key(&base64::engine::general_purpose::STANDARD.encode([7u8; 32])).unwrap();
        assert!(other.decrypt(&token, b"sha").is_err());
    }

    #[test]
    fn rejects_bad_keys() {
        assert!(Cipher::from_key("не base64").is_err());
        assert!(
            Cipher::from_key(&base64::engine::general_purpose::STANDARD.encode([0u8; 16])).is_err()
        );
    }
}
