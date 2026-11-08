use crate::config::Settings;
use crate::crypto::Cipher;
use crate::db::DatabasePool;
use teloxide::prelude::Bot;
use tokio::sync::mpsc::UnboundedSender;

/// Общее состояние приложения, клонируемое между хендлерами.
///
/// Бот лежит здесь, а не только в `run()`: доставка товара случается из вебхука
/// CryptoBot и из фоновых задач, кудаotherwise пришлось бы прокидывать отдельный
/// экземпляр. `Bot` внутри teloxide — Arc, клонируется дёшево.
#[derive(Clone)]
pub struct AppState {
    pub db: DatabasePool,
    pub settings: Settings,
    pub cipher: Cipher,
    pub bot: Bot,
    /// Куда уходят тексты алертов; рассылкой админам занимается фоновая задача.
    pub alerts: UnboundedSender<String>,
}

impl AppState {
    pub fn new(
        db: DatabasePool,
        settings: Settings,
        cipher: Cipher,
        bot: Bot,
        alerts: UnboundedSender<String>,
    ) -> Self {
        Self {
            db,
            settings,
            cipher,
            bot,
            alerts,
        }
    }
}

pub mod admin;
pub mod alerter;
pub mod arbitration;
pub mod audit;
pub mod auth;
pub mod balance;
pub mod catalog;
pub mod chat;
pub mod delivery;
pub mod executors;
pub mod files;
pub mod orders;
pub mod payments;
pub mod phone_change;
pub mod profile;
pub mod promo;
pub mod rating;
pub mod reconcile;
pub mod semi;
pub mod settings;
pub mod sms;
pub mod state_machine;
pub mod stats;
pub mod support;
pub mod withdrawals;
