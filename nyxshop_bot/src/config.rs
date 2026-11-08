/// Конфигурация бота из переменных окружения (.env).
#[derive(Clone, Debug)]
pub struct Settings {
    pub bot_token: String,
    /// SQLite: путь к файлу базы (`sqlite://nyxshop.db?mode=rwc`)
    pub database_url: String,
    pub admin_ids: Vec<i64>,
    /// Пароль второго фактора для админки MiniApp.
    ///
    /// В Telegram админка открыта по ADMIN_IDS, а веб-панель доступна всем,
    /// кто знает адрес, — пароль здесь второй рубеж. Пусто — веб-админка
    /// закрыта вовсе, а не открыта «на словах».
    pub admin_password: Option<String>,
    pub cryptopay_api_token: String,
    pub cryptopay_asset: String,
    /// База API CryptoPay. Для тестов: https://testnet-pay.crypt.bot/api
    /// (токен от @CryptoTestnetBot). По умолчанию — боевой pay.crypt.bot.
    pub cryptopay_api_url: String,
    /// Форум исполнителей: в него публикуются полуавтоматические заявки.
    pub forum_chat_id: i64,
    /// Провайдер виртуальных номеров. Единственная реализация — `fivesim`.
    pub sim_provider: String,
    pub sim_api_key: String,
    /// Минимальная сумма вывода исполнителем, в USDT («2.5»); парсится центами.
    pub min_withdraw: String,
    pub log_level: String,
    pub file_encryption_key: String,
    /// Порт HTTP-сервера MiniApp. Хостинг (bothost.ru) требует именно PORT.
    pub port: u16,
    /// Каталог собранного фронтенда MiniApp. Пусто — статика не раздаётся.
    pub webapp_dir: Option<std::path::PathBuf>,
    /// Публичный HTTPS-адрес MiniApp: кнопка «Открыть магазин» в боте.
    pub webapp_url: Option<String>,
}

impl Settings {
    pub fn from_env() -> Result<Self, String> {
        // Конфиг бота лежит рядом с ним же (nyxshop_bot/.env), а в корне репозитория
        // лежит .env второй ветки (TMA, PostgreSQL). Свой файл читается ПЕРЕЗАПИСЬЮ
        // окружения: бот умеет только SQLite, и случайная DATABASE_URL из шелла
        // (её оставляют после работы с Python-веткой) не должна ни ронять бота, ни
        // уводить его в чужую базу. В docker/production .env в образ не кладут
        // (он в .gitignore), поэтому там читать нечего и переменные окружения
        // работают как обычно.
        dotenvy::from_path_override(format!("{}/.env", env!("CARGO_MANIFEST_DIR"))).ok();
        // Дальше — общий .env, но уже без перезаписи: он добирает то, чего нет в
        // конфиге бота.
        dotenvy::dotenv().ok();

        let env = |k: &str| -> Result<String, String> {
            std::env::var(k).map_err(|_| format!("не задана переменная окружения {k}"))
        };

        let admin_ids: Vec<i64> = std::env::var("ADMIN_IDS")
            .unwrap_or_default()
            .split(|c: char| c == ',' || c == ';' || c.is_whitespace())
            .filter_map(|s| s.trim().parse::<i64>().ok())
            .collect();

        let forum_chat_id: i64 = std::env::var("FORUM_CHAT_ID")
            .unwrap_or_else(|_| "0".to_string())
            .parse()
            .map_err(|_| "FORUM_CHAT_ID должен быть числом".to_string())?;

        let port: u16 = std::env::var("PORT")
            .unwrap_or_else(|_| "8080".to_string())
            .parse()
            .map_err(|_| "PORT должен быть числом".to_string())?;

        Ok(Self {
            bot_token: env("BOT_TOKEN")?,
            database_url: env("DATABASE_URL")?,
            admin_ids,
            admin_password: std::env::var("ADMIN_PASSWORD")
                .ok()
                .filter(|p| !p.trim().is_empty()),
            cryptopay_api_token: env("CRYPTOPAY_API_TOKEN")?,
            cryptopay_asset: std::env::var("CRYPTOPAY_ASSET")
                .unwrap_or_else(|_| "USDT".to_string()),
            cryptopay_api_url: std::env::var("CRYPTOPAY_API_URL")
                .unwrap_or_else(|_| "https://pay.crypt.bot/api".to_string()),
            forum_chat_id,
            sim_provider: std::env::var("SIM_PROVIDER").unwrap_or_else(|_| "fivesim".to_string()),
            sim_api_key: std::env::var("SIM_API_KEY").unwrap_or_default(),
            min_withdraw: std::env::var("MIN_WITHDRAW").unwrap_or_else(|_| "10".to_string()),
            log_level: std::env::var("LOG_LEVEL").unwrap_or_else(|_| "info".to_string()),
            file_encryption_key: env("FILE_ENCRYPTION_KEY")?,
            port,
            webapp_dir: std::env::var("WEBAPP_DIR")
                .ok()
                .filter(|d| !d.trim().is_empty())
                .map(std::path::PathBuf::from),
            webapp_url: std::env::var("WEBAPP_URL")
                .ok()
                .filter(|u| !u.trim().is_empty()),
        })
    }

    pub fn is_admin(&self, tg_id: i64) -> bool {
        self.admin_ids.contains(&tg_id)
    }

    /// Конфигурация для тестов: без сети и без файлов.
    ///
    /// Один набор на все тесты — иначе каждое новое поле конфига приходилось
    /// бы дописывать в каждом наборе заново, и тесты падали бы не по делу.
    #[cfg(test)]
    pub fn for_tests() -> Self {
        Self {
            bot_token: "123456:TEST".to_string(),
            database_url: "sqlite://:memory:".to_string(),
            admin_ids: vec![1],
            admin_password: Some("test-password".to_string()),
            cryptopay_api_token: "test".to_string(),
            cryptopay_asset: "USDT".to_string(),
            cryptopay_api_url: "https://pay.crypt.bot/api".to_string(),
            forum_chat_id: 0,
            sim_provider: "fivesim".to_string(),
            sim_api_key: String::new(),
            min_withdraw: "1".to_string(),
            log_level: "warn".to_string(),
            file_encryption_key: "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=".to_string(),
            port: 8080,
            webapp_dir: None,
            webapp_url: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn own_env() -> String {
        format!("{}/.env", env!("CARGO_MANIFEST_DIR"))
    }

    /// Свой `.env` обязан побеждать переменную шелла.
    ///
    /// В этом репозитории рядом лежит `.env` второй ветки с PostgreSQL, и
    /// `DATABASE_URL` из окружения (его оставляют после Python-разработки) ронял
    /// старт бота с невнятной ошибкой конфигурации. Бот умеет только SQLite.
    #[test]
    fn конфиг_бота_сильнее_переменной_окружения() {
        if !std::path::Path::new(&own_env()).exists() {
            // Без рабочего .env (CI, свежий клон) проверять нечего.
            return;
        }

        std::env::set_var("DATABASE_URL", "postgresql://user:pass@host:5432/db");
        let parsed = Settings::from_env();
        std::env::remove_var("DATABASE_URL");

        let settings = parsed.expect("в nyxshop_bot/.env заданы все обязательные ключи");
        assert!(
            settings.database_url.starts_with("sqlite"),
            "ожидали sqlite из nyxshop_bot/.env, получили {:?}",
            settings.database_url
        );
    }
}
