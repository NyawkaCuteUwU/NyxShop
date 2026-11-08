//! Загрузка и хранение файлов аккаунтов (ТЗ 7.9, 11.4).
//!
//! Правила:
//! * `.session` проверяется структурно — обязан открываться как SQLite и содержать
//!   таблицу `sessions`, иначе идёт в брак и не попадает в партию;
//! * `.zip` разворачивается рекурсивно, его содержимое разбирается теми же
//!   правилами;
//! * любой другой файл — единица товара типа `other`: ключи, ссылки, тексты.
//!   Валидировать нечего, отдать покупателю можно;
//! * дедупликация по sha256 байт единицы, существующая строка `files` переиспользуется;
//! * на покое каждый файл лежит Fernet-токеном, оригинальные байты в БД не остаются;
//! * лимит по размеру считается по whole загруженному документу до распаковки.

use chrono::{TimeZone, Utc};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sqlx::Connection;
use std::io::Read;
use tracing::warn;

use crate::services::{audit, settings, AppState};

const SQLITE_MAGIC: &[u8] = b"SQLite format 3\0";

pub const KIND_SESSION: &str = "sqlite_session";
/// Единица товара, которая не сессия: любой файл, который продаётся как есть.
///
/// Значение в базе остаётся прежним (`other`), но имя переименовано: в том же
/// коде «other» — это ещё и тип товара, и путаница между ними стоила бы
/// времени в отладке.
pub const KIND_PLAIN: &str = "other";

/// Одна позиция товара после разворачивания архива.
pub struct Unit {
    pub filename: String,
    pub bytes: Vec<u8>,
    pub kind: &'static str,
}

#[derive(Debug, Default)]
pub struct IngestReport {
    pub accepted: usize,
    pub broken: Vec<String>,
    pub duplicates: Vec<String>,
    /// Сколько единиц приняли как «обычный файл», а не как сессию. Товару типа
    /// `other` это норма, товару `acc` — сигнал, что в партию легло не то.
    pub plain_files: usize,
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex::encode(hasher.finalize())
}

fn has_extension(name: &str, ext: &str) -> bool {
    name.to_ascii_lowercase().ends_with(ext)
}

/// Разворачивает zip, ничего не записывая на диск.
///
/// Имена записей внутри архива приходят от загружающего и могут содержать `../`,
/// поэтому они нигде не используются как путь: в БД уходит текст имени, а временный
/// файл для проверки открывается под именем, которое сгенерировали мы.
fn explode(
    name: String,
    bytes: Vec<u8>,
    out: &mut Vec<Unit>,
    broken: &mut Vec<String>,
    depth: u8,
    budget: &mut u64,
) {
    if has_extension(&name, ".zip") {
        if depth > 4 {
            broken.push(format!("{name} — слишком глубокая вложенность архивов"));
            return;
        }
        let mut archive = match zip::ZipArchive::new(std::io::Cursor::new(bytes)) {
            Ok(archive) => archive,
            Err(e) => {
                warn!("битый архив {name}: {e}");
                broken.push(format!("{name} — битый архив"));
                return;
            }
        };

        let before = out.len() + broken.len();
        for i in 0..archive.len() {
            let mut entry = match archive.by_index(i) {
                Ok(entry) => entry,
                Err(e) => {
                    warn!("не удалось прочитать запись {i} в {name}: {e}");
                    broken.push(format!("{name} — запись {i} не читается"));
                    continue;
                }
            };
            if entry.is_dir() {
                continue;
            }
            // Распакованный объём тоже ограничиваем: zip-бомба иначе съедает память.
            let entry_size = entry.size();
            if entry_size > *budget {
                broken.push(format!("{name} — архив распаковывается слишком большим"));
                break;
            }
            *budget = budget.saturating_sub(entry_size);

            let entry_name = match entry.name() {
                Ok(name) => name.to_string(),
                Err(_) => format!("{name} — запись {i}"),
            };
            let mut buf = Vec::new();
            if let Err(e) = entry.read_to_end(&mut buf) {
                warn!("не удалось распаковать {entry_name}: {e}");
                broken.push(format!("{entry_name} — не читается"));
                continue;
            }
            explode(entry_name, buf, out, broken, depth + 1, budget);
        }

        if out.len() + broken.len() == before {
            broken.push(format!("{name} — пустой архив"));
        }
        return;
    }

    if has_extension(&name, ".session") {
        out.push(Unit {
            filename: name,
            bytes,
            kind: KIND_SESSION,
        });
        return;
    }

    out.push(Unit {
        filename: name,
        bytes,
        kind: KIND_PLAIN,
    });
}

/// Полная проверка `.session`: открывается ли как SQLite и есть ли таблица `sessions`.
/// Возвращает метаданные для `files.meta` — колонки и dc_id, чтобы дальше понять,
/// можно ли держать эту сессию на стороне бота.
pub async fn validate_session(bytes: &[u8]) -> Result<Value, String> {
    if !bytes.starts_with(SQLITE_MAGIC) {
        return Err("это не SQLite-файл сессии".into());
    }

    // Временный файл — расшифрованная сессия, то есть ключи доступа чужого
    // аккаунта. Поэтому: отдельный подкаталог только для бота, имя из
    // криптографического генратора и создание с create_new (O_EXCL) — заранее
    // подставленный симлинк на такой схеме не перезаписать.
    let dir = std::env::temp_dir().join("nyxshop-session-check");
    std::fs::create_dir_all(&dir)
        .map_err(|e| format!("не удалось создать временный каталог: {e}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        // 0700: на shared-хосте другие пользователи не должны видеть ни файл,
        // ни само имя случайного временного объекта.
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))
            .map_err(|e| format!("не удалось закрыть временный каталог: {e}"))?;
    }

    let mut random = [0u8; 16];
    getrandom::fill(&mut random).map_err(|e| format!("нет случайных байтов: {e}"))?;
    let path = dir.join(format!("check_{}.session", hex::encode(random)));

    let prepared = (|| -> std::io::Result<()> {
        use std::io::Write;
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
        }
        file.write_all(bytes)
    })();
    prepared.map_err(|e| format!("не удалось подготовить временный файл: {e}"))?;

    let url = format!(
        "sqlite://{}?mode=ro",
        path.to_string_lossy().replace('\\', "/")
    );

    let outcome = async {
        let mut conn = sqlx::sqlite::SqliteConnection::connect(&url)
            .await
            .map_err(|e| format!("сессия не открывается как SQLite: {e}"))?;

        let tables: Vec<String> =
            sqlx::query_scalar("SELECT name FROM sqlite_master WHERE type='table'")
                .fetch_all(&mut conn)
                .await
                .map_err(|e| format!("не удалось прочитать sqlite_master: {e}"))?;

        if !tables.iter().any(|t| t == "sessions") {
            return Err(format!(
                "в файле нет таблицы sessions (найдено: {})",
                tables.join(", ")
            ));
        }

        let columns: Vec<String> = sqlx::query_scalar("PRAGMA table_info(sessions)")
            .fetch_all(&mut conn)
            .await
            .unwrap_or_default();

        let dc_id: Option<i64> = sqlx::query_scalar("SELECT dc_id FROM sessions LIMIT 1")
            .fetch_optional(&mut conn)
            .await
            .ok()
            .flatten();

        let _ = conn.close().await;
        Ok(json!({ "kind": KIND_SESSION, "tables": tables, "columns": columns, "dc_id": dc_id }))
    }
    .await;

    let _ = std::fs::remove_file(&path);
    outcome
}

/// Принять один документ, загруженный админом: развернуть, проверить, задедуплить,
/// зашифровать, сохранить и приписать к открытой партии.
pub async fn ingest(
    state: &AppState,
    batch_id: i32,
    filename: String,
    bytes: Vec<u8>,
) -> Result<IngestReport, String> {
    let max_mb = settings::count(state, "max_file_size_mb").await.max(1) as u64;
    if bytes.len() as u64 > max_mb * 1024 * 1024 {
        return Err(format!("файл больше {max_mb} МБ"));
    }

    let mut report = IngestReport::default();

    let mut units: Vec<Unit> = Vec::new();
    // Бюджет распаковки — столько же, сколько разрешено на сам файл.
    let mut budget = (max_mb * 1024 * 1024) as u64;
    explode(
        filename,
        bytes,
        &mut units,
        &mut report.broken,
        0,
        &mut budget,
    );

    // Весь разбор — одна транзакция: оборвать её на середине значит оставить
    // файлы без единиц товара и неверный счётчик партии.
    let mut tx = state.db.inner().begin().await.map_err(|e| e.to_string())?;

    // Транзакция SQLite начинается с записи: отложенная, начатая с чтения,
    // она отлетает с SQLITE_BUSY_SNAPSHOT, как только параллельный писатель
    // (поллер счетов) что-то закоммитит. Этот UPDATE ничего не меняет — он
    // только берёт write-блокировку.
    sqlx::query("UPDATE batches SET status = status WHERE id = $1")
        .bind(batch_id)
        .execute(&mut *tx)
        .await
        .map_err(|e| e.to_string())?;

    for unit in units {
        // Пустой файл — не товар: продавать нечего, а в выдаче он превратится
        // в пустое сообщение и будет считаться «отправленным».
        if unit.bytes.is_empty() {
            report
                .broken
                .push(format!("{} — файл пустой", unit.filename));
            continue;
        }

        let (kind, meta) = if unit.kind == KIND_SESSION {
            match validate_session(&unit.bytes).await {
                Ok(meta) => (KIND_SESSION, meta),
                Err(reason) => {
                    report.broken.push(format!("{} — {reason}", unit.filename));
                    continue;
                }
            }
        } else {
            (KIND_PLAIN, json!({ "kind": KIND_PLAIN }))
        };

        let sha = sha256_hex(&unit.bytes);
        let existing: Option<i32> = sqlx::query_scalar("SELECT id FROM files WHERE sha256 = $1")
            .bind(&sha)
            .fetch_optional(&mut *tx)
            .await
            .map_err(|e| e.to_string())?;

        if existing.is_some() {
            report.duplicates.push(unit.filename);
            continue;
        }

        // Считаем обычные файлы только среди принятых: дубликат в партию не
        // попал, и в отчёте админу он числиться не должен.
        if kind == KIND_PLAIN {
            report.plain_files += 1;
        }

        let stored = state.cipher.encrypt(&unit.bytes, sha.as_bytes());

        let file_id: i32 = sqlx::query_scalar(
            r#"
            INSERT INTO files (filename, size_bytes, sha256, content, is_encrypted, meta, created_at)
            VALUES ($1, $2, $3, $4, 1, $5, strftime('%Y-%m-%dT%H:%M:%SZ','now'))
            RETURNING id
            "#,
        )
        .bind(&unit.filename)
        .bind(unit.bytes.len() as i64)
        .bind(&sha)
        .bind(&stored)
        .bind(meta.to_string())
        .fetch_one(&mut *tx)
        .await
        .map_err(|e| e.to_string())?;

        sqlx::query(
            r#"
            INSERT INTO product_items (product_id, batch_id, file_id, status, session_kind, created_at)
            VALUES (NULL, $1, $2, 'available', $3, strftime('%Y-%m-%dT%H:%M:%SZ','now'))
            "#,
        )
        .bind(batch_id)
        .bind(file_id)
        .bind(kind)
        .execute(&mut *tx)
        .await
        .map_err(|e| e.to_string())?;

        report.accepted += 1;
    }

    sqlx::query("UPDATE batches SET item_count = item_count + $1 WHERE id = $2")
        .bind(report.accepted as i64)
        .bind(batch_id)
        .execute(&mut *tx)
        .await
        .map_err(|e| e.to_string())?;

    tx.commit().await.map_err(|e| e.to_string())?;
    Ok(report)
}

/// Открыть партию под загрузку.
pub async fn open_batch(state: &AppState, admin_id: i32) -> Result<i32, String> {
    let id: i32 = sqlx::query_scalar(
        r#"
        INSERT INTO batches (admin_id, item_count, status, created_at)
        VALUES ($1, 0, 'unlabeled', strftime('%Y-%m-%dT%H:%M:%SZ','now'))
        RETURNING id
        "#,
    )
    .bind(admin_id)
    .fetch_one(state.db.inner())
    .await
    .map_err(|e| e.to_string())?;
    Ok(id)
}

/// Непривязанные партии по N штук — для списка в админке.
pub async fn unlabeled_batches(
    state: &AppState,
    limit: i64,
) -> Result<Vec<(i32, i64, String)>, String> {
    sqlx::query_as::<_, (i32, i64, String)>(
        "SELECT id, item_count, created_at FROM batches WHERE status = 'unlabeled' ORDER BY id DESC LIMIT $1",
    )
    .bind(limit)
    .fetch_all(state.db.inner())
    .await
    .map_err(|e| e.to_string())
}

/// Из чего состоит партия: сколько сессий и сколько обычных файлов.
///
/// Нужен при привязке: товар «аккаунты со склада», в который легли только
/// `.txt`, покупатель получит не то, что купил.
pub async fn batch_summary(state: &AppState, batch_id: i32) -> (i64, i64) {
    let row: (i64, i64) = sqlx::query_as(
        r#"
        SELECT
            COUNT(*) FILTER (WHERE session_kind = 'sqlite_session'),
            COUNT(*) FILTER (WHERE session_kind <> 'sqlite_session')
        FROM product_items
        WHERE batch_id = $1
        "#,
    )
    .bind(batch_id)
    .fetch_one(state.db.inner())
    .await
    .unwrap_or((0, 0));
    row
}

/// Привязать партию к товару. Возвращает (сколько единиц привязано, кому сообщить
/// о поступлении). Подписки удаляются в той же транзакции, чтобы не уведомить дважды.
pub async fn label_batch(
    state: &AppState,
    batch_id: i32,
    product_id: i32,
    admin_id: i32,
) -> Result<(i64, Vec<i32>), String> {
    let mut tx = state.db.inner().begin().await.map_err(|e| e.to_string())?;

    let bound: Vec<i32> = sqlx::query_scalar(
        r#"
        UPDATE product_items SET product_id = $1
        WHERE batch_id = $2 AND product_id IS NULL
        RETURNING id
        "#,
    )
    .bind(product_id)
    .bind(batch_id)
    .fetch_all(&mut *tx)
    .await
    .map_err(|e| e.to_string())?;

    sqlx::query(
        "UPDATE batches SET status = 'labeled', labeled_at = strftime('%Y-%m-%dT%H:%M:%SZ','now') WHERE id = $1",
    )
    .bind(batch_id)
    .execute(&mut *tx)
    .await
    .map_err(|e| e.to_string())?;

    let subscribers: Vec<i32> =
        sqlx::query_scalar("SELECT user_id FROM notify_subscriptions WHERE product_id = $1")
            .bind(product_id)
            .fetch_all(&mut *tx)
            .await
            .map_err(|e| e.to_string())?;

    sqlx::query("DELETE FROM notify_subscriptions WHERE product_id = $1")
        .bind(product_id)
        .execute(&mut *tx)
        .await
        .map_err(|e| e.to_string())?;

    audit::log(
        &mut tx,
        admin_id,
        "batches.batch_label",
        Some("batch"),
        Some(batch_id as i64),
        json!({ "product_id": product_id, "items": bound.len() }),
    )
    .await
    .map_err(|e| e.to_string())?;

    tx.commit().await.map_err(|e| e.to_string())?;
    Ok((bound.len() as i64, subscribers))
}

/// Расшифровать файл для выдачи покупателю.
pub async fn load_for_delivery(
    state: &AppState,
    file_id: i32,
) -> Result<(String, Vec<u8>), String> {
    let row: (String, Vec<u8>, bool, String) =
        sqlx::query_as("SELECT filename, content, is_encrypted, sha256 FROM files WHERE id = $1")
            .bind(file_id)
            .fetch_optional(state.db.inner())
            .await
            .map_err(|e| e.to_string())?
            .ok_or("файл не найден")?;

    let (filename, content, is_encrypted, sha) = row;
    if !is_encrypted {
        return Ok((filename, content));
    }
    // Контрольная сумма строки — тот же aad, что ставил метку при записи:
    // шифрограмму, переложенную из другой записи, GCM не пропустит.
    let bytes = state.cipher.decrypt(&content, sha.as_bytes())?;
    Ok((filename, bytes))
}

/// Единицы заказа: (item_id, file_id, имя файла, вид сессии).
pub async fn items_of_order(
    state: &AppState,
    order_id: i32,
) -> Result<Vec<(i32, i32, String, String)>, String> {
    sqlx::query_as::<_, (i32, i32, String, String)>(
        r#"
        SELECT pi.id, f.id, f.filename, pi.session_kind
        FROM product_items pi
        JOIN files f ON f.id = pi.file_id
        WHERE pi.order_id = $1
        ORDER BY pi.id
        "#,
    )
    .bind(order_id)
    .fetch_all(state.db.inner())
    .await
    .map_err(|e| e.to_string())
}

fn parse_ts(raw: &str) -> Option<chrono::DateTime<chrono::Utc>> {
    chrono::NaiveDateTime::parse_from_str(raw, "%Y-%m-%dT%H:%M:%SZ")
        .map(|dt| Utc.from_utc_datetime(&dt))
        .ok()
}

/// Ближайший конец гарантии среди единиц заказа.
pub async fn warranty_deadline(
    state: &AppState,
    order_id: i32,
) -> Option<chrono::DateTime<chrono::Utc>> {
    let raw: Option<String> = sqlx::query_scalar(
        "SELECT MIN(warranty_expires_at) FROM product_items WHERE order_id = $1",
    )
    .bind(order_id)
    .fetch_optional(state.db.inner())
    .await
    .ok()
    .flatten();

    raw.as_deref().and_then(parse_ts)
}

/// Сколько дней гарантии осталось (0 — кончилась или её сбрасывали).
///
/// Округляем вверх: `num_days()` отрезает остаток, и сразу после покупки
/// покупатель видел бы «6 дней» вместо семи.
pub async fn warranty_days_left(state: &AppState, order_id: i32) -> i64 {
    let Some(deadline) = warranty_deadline(state, order_id).await else {
        return 0;
    };
    let left = (deadline - chrono::Utc::now()).num_seconds();
    if left <= 0 {
        return 0;
    }
    (left + 86_399) / 86_400
}

/// Сброс сессии покупателем: гарантия обнуляется, счётчик растёт.
pub async fn register_session_reset(state: &AppState, item_id: i32) -> Result<(), String> {
    sqlx::query(
        "UPDATE product_items SET session_resets = session_resets + 1, warranty_expires_at = NULL WHERE id = $1",
    )
    .bind(item_id)
    .execute(state.db.inner())
    .await
    .map_err(|e| e.to_string())?;
    Ok(())
}

/// Что бот знает о сессии единицы товара — из `files.meta` при загрузке.
#[derive(Debug, Clone, Default)]
pub struct SessionMeta {
    pub kind: String,
    pub phone: Option<String>,
    pub dc_id: Option<i64>,
    pub api_id: Option<i64>,
}

/// Мета-данные сессии по единице товара. `None` — позиции нет в заказе или она не сессия.
pub async fn session_meta(state: &AppState, item_id: i32) -> Result<Option<SessionMeta>, String> {
    let row: Option<(String, Option<String>)> = sqlx::query_as(
        r#"
        SELECT pi.session_kind, f.meta
        FROM product_items pi
        JOIN files f ON f.id = pi.file_id
        WHERE pi.id = $1
        "#,
    )
    .bind(item_id)
    .fetch_optional(state.db.inner())
    .await
    .map_err(|e| e.to_string())?;

    let Some((kind, meta)) = row else {
        return Ok(None);
    };

    let meta: serde_json::Value = meta
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or(serde_json::Value::Null);

    Ok(Some(SessionMeta {
        kind,
        phone: meta
            .get("phone")
            .and_then(|v| v.as_str())
            .map(str::to_string),
        dc_id: meta.get("dc_id").and_then(|v| v.as_i64()),
        api_id: meta.get("api_id").and_then(|v| v.as_i64()),
    }))
}

/// Принадлежит ли позиция покупателю и выдан ли уже заказ.
///
/// Проверяется и заказ, и его статус: без этого ссылку на чужую сессию мог бы
/// открыть любой, кто угадает номер позиции.
pub async fn item_owned_by(state: &AppState, item_id: i32, buyer_id: i32) -> Result<bool, String> {
    let found: Option<i32> = sqlx::query_scalar(
        r#"
        SELECT pi.id FROM product_items pi
        JOIN orders o ON o.id = pi.order_id
        WHERE pi.id = $1 AND o.buyer_id = $2 AND o.status = 'completed'
        "#,
    )
    .bind(item_id)
    .bind(buyer_id)
    .fetch_optional(state.db.inner())
    .await
    .map_err(|e| e.to_string())?;

    Ok(found.is_some())
}
