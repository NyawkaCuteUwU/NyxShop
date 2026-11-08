use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePool, SqlitePoolOptions};
use std::path::Path;
use std::str::FromStr;
use std::time::Duration;

/// Обёртка над пулом соединений SQLite.
#[derive(Clone, Debug)]
pub struct DatabasePool {
    inner: SqlitePool,
}

impl DatabasePool {
    /// `DATABASE_URL` вида `sqlite://nyxshop.db?mode=rwc` или просто путь к файлу.
    ///
    /// Каталог под файл создаётся сам: на чистом VPS путь вроде `/app/data/nyxshop.db`
    /// иначе даёт не «файл не найден», а молчаливый отказ при старте.
    pub async fn connect(database_url: &str) -> Result<Self, sqlx::Error> {
        let raw = database_url.trim();

        // Бот работает на SQLite. Если в .env остался postgres-урл (так было в
        // старом конфиге), молча создался бы файл с именем «postgresql://…» —
        // и бот работал бы с пустой базой. Лучше честно остановиться.
        if !(raw.starts_with("sqlite:") || raw.starts_with("sqlite://") || raw.starts_with("file:"))
        {
            return Err(sqlx::Error::Configuration(Box::new(BadDatabaseUrl(
                raw.to_string(),
            ))));
        }

        // Относительный путь всегда от каталога бота: база не должна зависеть от
        // того, из какой директории запустили.
        let url = resolve_path(raw);
        // Куда именно легла база — первое, что спрашивают при переносе бота на
        // сервер: «где мои товары» обычно означает «база создалась в другой папке».
        tracing::info!("база данных: {}", url.split('?').next().unwrap_or(&url));

        create_parent_dir(&url);

        let options = SqliteConnectOptions::from_str(&url)?
            .create_if_missing(true)
            .journal_mode(SqliteJournalMode::Wal)
            .busy_timeout(Duration::from_secs(5))
            .foreign_keys(true);

        // Писатель в SQLite всегда один, остальные ждут в busy_timeout.
        // Больше 4 соединений смысла нет: очередь записи не растёт от числа читателей.
        let inner = SqlitePoolOptions::new()
            .max_connections(4)
            .min_connections(1)
            .acquire_timeout(Duration::from_secs(30))
            .connect_with(options)
            .await?;

        Ok(Self { inner })
    }

    pub fn inner(&self) -> &SqlitePool {
        &self.inner
    }

    /// Применяет миграции из директории ./migrations.
    pub async fn run_migrations(&self) -> Result<(), sqlx::Error> {
        sqlx::migrate!("./migrations").run(&self.inner).await?;
        Ok(())
    }
}

/// DATABASE_URL указывает не на SQLite — бот не станет создавать файл с именем
/// целого урла, а скажет об этом прямо.
#[derive(Debug)]
struct BadDatabaseUrl(String);

impl std::fmt::Display for BadDatabaseUrl {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "DATABASE_URL должен указывать на SQLite (например sqlite://nyxshop.db?mode=rwc), а не {:?}.",
            self.0
        )?;
        if self.0.starts_with("postgres") {
            // Классическая ловушка этого репозитория: в корне лежит .env второй
            // ветки (Python + PostgreSQL), а dotenvy никогда не перекрывает
            // переменную, которая уже задана в окружении шелла.
            write!(
                f,
                " Похоже, DATABASE_URL пришёл из окружения и перекрывает nyxshop_bot/.env: в PowerShell проверь `$env:DATABASE_URL` и убери её через `Remove-Item Env:DATABASE_URL`, либо запускай бота из нового окна cmd."
            )?;
        }
        Ok(())
    }
}

impl std::error::Error for BadDatabaseUrl {}

/// Путь к файлу базы: относительный путь привязывается к постоянному месту.
///
/// На машине разработчика это каталог бота: иначе файл появлялся бы там, откуда
/// запустили, и из корня репозитория это был бы один магазин, а из `nyxshop_bot/`
/// другой. В контейнере же каталог сборки (`/src`) в рантайм-образ не попадает, а
/// хостинг монтирует том (`/app/data`) — поэтому если каталог сборки отсутствует,
/// считаем путь от текущей директории. Иначе база молча создалась бы в слое
/// контейнера и пропала при первом redeploy.
fn resolve_path(url: &str) -> String {
    let raw = url
        .strip_prefix("sqlite://")
        .or_else(|| url.strip_prefix("sqlite:"))
        .unwrap_or(url)
        .split('?')
        .next()
        .unwrap_or(url)
        .to_string();

    if raw.is_empty() || raw == ":memory:" {
        return url.to_string();
    }

    let path = Path::new(&raw);
    if path.is_absolute() {
        return url.to_string();
    }

    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    let base = if manifest.exists() {
        manifest.to_path_buf()
    } else {
        std::env::current_dir().unwrap_or_else(|_| manifest.to_path_buf())
    };

    let absolute = base.join(path);
    format!(
        "sqlite://{}?mode=rwc",
        absolute.to_string_lossy().replace('\\', "/")
    )
}

fn create_parent_dir(url: &str) {
    let path = url
        .strip_prefix("sqlite://")
        .or_else(|| url.strip_prefix("sqlite:"))
        .unwrap_or(url)
        .split('?')
        .next()
        .unwrap_or(url);

    if path == ":memory:" || path.is_empty() {
        return;
    }

    if let Some(parent) = Path::new(path).parent() {
        if !parent.as_os_str().is_empty() {
            let _ = std::fs::create_dir_all(parent);
        }
    }
}
