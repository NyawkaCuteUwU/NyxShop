// Кастомные эмодзи NyxShop.
//
// Файл сгенерирован: tools/emoji_codegen.py. Руками id не правим —
// после правки пака перегенерировать, иначе реестр разъедется с манифестами.
//
// У каждой константы id кастомного эмодзи и unicode-фолбэк. Фолбэк обязателен:
// Telegram отклоняет <tg-emoji> без эмодзи внутри (ENTITY_TEXT_INVALID).
// Если пакет известен клиенту — рисуется кастомная иконка, фолбэк не виден.
//
// Реестр — вся палитра бота. Правило: служебные значки только из
// VectorIcons (один плоский стиль), маскот — из Ayanami Rei, логотипы
// платежей — только на экранах оплаты. Один смысл = один значок;
// повтор внутри семьи (цена/оплата, ошибка/внимание) осознанный.
#![allow(dead_code)]

/// Значок интерфейса: id кастомного эмодзи и запасной символ.
#[derive(Clone, Copy, Debug)]
pub struct Emoji {
    pub id: &'static str,
    pub fallback: &'static str,
}

macro_rules! emoji {
    ($name:ident, $id:literal, $fallback:literal) => {
        pub const $name: Emoji = Emoji {
            id: $id,
            fallback: $fallback,
        };
    };
}

/// Реестр целиком: пары (id, запасной символ).
///
/// Нужен не только для отрисовки: тем же списком проверяются тексты в
/// исходниках и тексты, сохранённые в базе, — чтобы id из старой генерации
/// пака не остался в правилах, где Telegram просто не покажет значок.
static REGISTRY: &[(&str, &str)] = &[
    (CATALOG.id, CATALOG.fallback),
    (HITS.id, HITS.fallback),
    (SEARCH.id, SEARCH.fallback),
    (ORDERS.id, ORDERS.fallback),
    (ADMIN_ORDERS.id, ADMIN_ORDERS.fallback),
    (PRODUCT.id, PRODUCT.fallback),
    (ADMIN_PRODUCTS.id, ADMIN_PRODUCTS.fallback),
    (ADMIN_CATEGORIES.id, ADMIN_CATEGORIES.fallback),
    (BALANCE.id, BALANCE.fallback),
    (TRANSACTIONS.id, TRANSACTIONS.fallback),
    (PROFILE.id, PROFILE.fallback),
    (USER.id, USER.fallback),
    (SUPPORT.id, SUPPORT.fallback),
    (EXECUTORS.id, EXECUTORS.fallback),
    (ADMIN_ARBITRATION.id, ADMIN_ARBITRATION.fallback),
    (RULES.id, RULES.fallback),
    (FILE.id, FILE.fallback),
    (PRIVACY.id, PRIVACY.fallback),
    (SHIELD.id, SHIELD.fallback),
    (SETTINGS.id, SETTINGS.fallback),
    (ADMIN_SETTINGS.id, ADMIN_SETTINGS.fallback),
    (EDIT.id, EDIT.fallback),
    (STATS.id, STATS.fallback),
    (ADMIN_STATS.id, ADMIN_STATS.fallback),
    (ADMIN_RECONCILE.id, ADMIN_RECONCILE.fallback),
    (AUDIT.id, AUDIT.fallback),
    (NOTIFY.id, NOTIFY.fallback),
    (MUTE.id, MUTE.fallback),
    (MEGAPHONE.id, MEGAPHONE.fallback),
    (INFO.id, INFO.fallback),
    (QUESTION.id, QUESTION.fallback),
    (SMILE.id, SMILE.fallback),
    (SUCCESS.id, SUCCESS.fallback),
    (PAID.id, PAID.fallback),
    (CHECK.id, CHECK.fallback),
    (DONE.id, DONE.fallback),
    (PARTY.id, PARTY.fallback),
    (IN_STOCK.id, IN_STOCK.fallback),
    (OUT_OF_STOCK.id, OUT_OF_STOCK.fallback),
    (CLOSE.id, CLOSE.fallback),
    (DELETE.id, DELETE.fallback),
    (CROSS.id, CROSS.fallback),
    (NOENTRY.id, NOENTRY.fallback),
    (ALERT.id, ALERT.fallback),
    (ERROR.id, ERROR.fallback),
    (HOURGLASS.id, HOURGLASS.fallback),
    (ROCKET.id, ROCKET.fallback),
    (LIGHTNING.id, LIGHTNING.fallback),
    (STAR.id, STAR.fallback),
    (DOT.id, DOT.fallback),
    (PRICE.id, PRICE.fallback),
    (PAY.id, PAY.fallback),
    (DEPOSIT.id, DEPOSIT.fallback),
    (WITHDRAW.id, WITHDRAW.fallback),
    (ADMIN_WITHDRAWALS.id, ADMIN_WITHDRAWALS.fallback),
    (REFUND.id, REFUND.fallback),
    (GIFT.id, GIFT.fallback),
    (ADMIN_PROMOS.id, ADMIN_PROMOS.fallback),
    (PLUS.id, PLUS.fallback),
    (REPEAT.id, REPEAT.fallback),
    (COPY.id, COPY.fallback),
    (ARROW.id, ARROW.fallback),
    (BACK.id, BACK.fallback),
    (ADMIN_UPLOAD.id, ADMIN_UPLOAD.fallback),
    (KEY.id, KEY.fallback),
    (CODE.id, CODE.fallback),
    (PHONE.id, PHONE.fallback),
    (TELEGRAM.id, TELEGRAM.fallback),
    (GREET.id, GREET.fallback),
];

/// Начало рукописного тега кастомного эмодзи: им же ищутся теги в
/// исходниках и в текстах из базы.
pub const TAG_IN_SOURCE: &str = "<tg-emoji emoji-id=";

/// Кастомный эмодзи в тексте сообщения.
///
/// Фолбэк внутри тега — обязательный: без эмодзи Telegram отвечает
/// ENTITY_TEXT_INVALID и не отправляет сообщение вовсе.
pub fn ce(icon: &Emoji) -> String {
    format!(
        "<tg-emoji emoji-id=\"{}\">{}</tg-emoji>",
        icon.id, icon.fallback
    )
}

/// Известен ли такой id кастомного эмодзи.
pub fn is_known_id(id: &str) -> bool {
    REGISTRY.iter().any(|(known, _)| *known == id)
}

/// Подходит ли запасной символ к этому id.
///
/// У одного id бывает несколько запасных символов (замок и щит — одна иконка),
/// поэтому проверяем «есть ли такая пара», а не «совпадает ли один символ».
pub fn fallback_matches(id: &str, fallback: &str) -> bool {
    REGISTRY
        .iter()
        .any(|(known, known_fallback)| *known == id && *known_fallback == fallback)
}

/// Проблемы в тексте: теги с неизвестным id или с чужим запасным символом.
///
/// Пустой список — текст в порядке. Используется и для исходников, и для
/// текстов, сохранённых в базе: правила и приветствие админ правит руками, и
/// id из старой генерации пака там никто не проверяет.
pub fn validate_tags(text: &str) -> Vec<String> {
    const TAG: &str = "<tg-emoji emoji-id=";

    let mut problems = Vec::new();
    let mut rest = text;

    while let Some(pos) = rest.find(TAG) {
        let tail = &rest[pos..];
        rest = &tail[1..];

        let Some((id, fallback)) = literal_at(tail) else {
            continue;
        };
        if !is_known_id(&id) {
            problems.push(format!("id {id} вне реестра"));
        } else if !fallback_matches(&id, &fallback) {
            problems.push(format!(
                "id {id}: запасной символ «{fallback}» не из реестра"
            ));
        }
    }

    problems
}

/// Разобрать один литерал тега. `None` — это не тег, а упоминание в
/// комментарии или в тестовой строке-обрывке.
fn literal_at(rest: &str) -> Option<(String, String)> {
    const TAG: &str = "<tg-emoji emoji-id=";

    let after = rest.get(TAG.len()..)?;
    // В обычном строковом литерале кавычки экранированы (`\"`), в raw — нет.
    let after = after.strip_prefix('\\').unwrap_or(after);
    let after = after.strip_prefix('"')?;
    let digits_end = after.find(|c: char| !c.is_ascii_digit())?;
    let id = after[..digits_end].to_string();
    let after = &after[digits_end..];
    let after = after.strip_prefix('\\').unwrap_or(after);
    let after = after.strip_prefix('"')?;
    let after = after.strip_prefix('>')?;

    // Запасной символ — один-два значка, не больше. Если закрывающего тега нет
    // рядом, перед нами не рабочий литерал.
    let close = after.find("</tg-emoji>")?;
    let fallback = after[..close].to_string();
    if fallback.chars().count() > 4 || fallback.contains("<tg-emoji") {
        return None;
    }
    Some((id, fallback))
}

// Каталог
emoji!(CATALOG, "5258056717912000584", "🛒");

// Хиты
emoji!(HITS, "5222148368955877900", "🔥");

// Поиск
emoji!(SEARCH, "5258212320282168974", "🔍");

// Мои заказы
emoji!(ORDERS, "5343636681473935403", "📦");

// Заказы в админке
emoji!(ADMIN_ORDERS, "5343636681473935403", "🧾");

// Товар
emoji!(PRODUCT, "5246863809800318186", "🏷️");

// Товары в админке
emoji!(ADMIN_PRODUCTS, "5246863809800318186", "📦");

// Категории
emoji!(ADMIN_CATEGORIES, "5465542769755826716", "🗂️");

// Баланс
emoji!(BALANCE, "5431374840332302296", "💰");

// История операций
emoji!(TRANSACTIONS, "5431374840332302296", "🧾");

// Профиль
emoji!(PROFILE, "5454206993852029667", "👤");

// Пользователь
emoji!(USER, "5264892613630111886", "👤");

// Поддержка
emoji!(SUPPORT, "5258396243666681152", "💬");

// Исполнители
emoji!(EXECUTORS, "5364052602357044385", "🕵️");

// Арбитраж
emoji!(ADMIN_ARBITRATION, "5454172148782359440", "⚖️");

// Правила
emoji!(RULES, "5258387666616994756", "📋");

// Файл
emoji!(FILE, "5258387666616994756", "📄");

// Конфиденциальность
emoji!(PRIVACY, "5391118489824015979", "🔒");

// Гарантия
emoji!(SHIELD, "5391118489824015979", "🛡️");

// Настройки
emoji!(SETTINGS, "5258023599419171861", "⚙️");

// Настройки админа
emoji!(ADMIN_SETTINGS, "5258023599419171861", "🛠️");

// Изменить
emoji!(EDIT, "5258023599419171861", "✏️");

// Статистика
emoji!(STATS, "5301096984617166561", "📊");

// Сводка админа
emoji!(ADMIN_STATS, "5301096984617166561", "📈");

// Сверка
emoji!(ADMIN_RECONCILE, "5222241728659988366", "🧮");

// Журнал изменений
emoji!(AUDIT, "5258274739041883702", "📜");

// Уведомления
emoji!(NOTIFY, "5386521874089914548", "🔔");

// Подписка снята
emoji!(MUTE, "5278619986238122736", "🔕");

// Объявление
emoji!(MEGAPHONE, "5258039825805624495", "💡");

// Информация
emoji!(INFO, "5220046725493828505", "ℹ️");

// Вопрос
emoji!(QUESTION, "5220053623211305785", "❓");

// Пусто
emoji!(SMILE, "5220070652756635426", "🙂");

// Успех
emoji!(SUCCESS, "5397730656400714154", "✅");

// Оплачено
emoji!(PAID, "5276489300207217985", "💳");

// Подтвердить
emoji!(CHECK, "5219899949281453881", "✔️");

// Готово
emoji!(DONE, "5454310635707853545", "🏁");

// Праздник
emoji!(PARTY, "5377377257356537351", "🎉");

// В наличии
emoji!(IN_STOCK, "5283232570660634549", "🟢");

// Нет в наличии
emoji!(OUT_OF_STOCK, "5246942081284320100", "⛔");

// Закрыть
emoji!(CLOSE, "5339286072876614251", "✖️");

// Удалить
emoji!(DELETE, "5454232969814238500", "🗑️");

// Отказать
emoji!(CROSS, "5258217809250372293", "🚫");

// Заблокирован
emoji!(NOENTRY, "5341684837881235158", "⛔");

// Внимание
emoji!(ALERT, "5220197908342648622", "⚠️");

// Ошибка
emoji!(ERROR, "5220197908342648622", "❗");

// Ожидание
emoji!(HOURGLASS, "5258024802010026053", "⏳");

// Запуск
emoji!(ROCKET, "5258113901106580375", "🎈");

// Быстро
emoji!(LIGHTNING, "5219943216781995020", "⚡");

// Рейтинг
emoji!(STAR, "5257987903945986017", "⭐");

// Точка списка
emoji!(DOT, "5454360341364363439", "⚫");

// Цена
emoji!(PRICE, "5258450231405595367", "💵");

// Оплата
emoji!(PAY, "5258450231405595367", "💳");

// Пополнение
emoji!(DEPOSIT, "5246794802560774143", "⬆️");

// Вывод
emoji!(WITHDRAW, "5258421738592553935", "💸");

// Заявки на вывод
emoji!(ADMIN_WITHDRAWALS, "5258421738592553935", "🏦");

// Возврат
emoji!(REFUND, "5453969572354878595", "↩️");

// Подарок
emoji!(GIFT, "5391034312759980875", "🎁");

// Промокоды
emoji!(ADMIN_PROMOS, "5391034312759980875", "🎟️");

// Создать
emoji!(PLUS, "5294524383279198295", "✨");

// Повторить
emoji!(REPEAT, "5454386656628991407", "🔄");

// Скопировать
emoji!(COPY, "5247213725080890199", "📑");

// Далее
emoji!(ARROW, "5364174510708764528", "➡️");

// Назад
emoji!(BACK, "5452051336881271172", "⬅️");

// Загрузить файл
emoji!(ADMIN_UPLOAD, "5453976908159016299", "📎");

// Ключ
emoji!(KEY, "5454249887690415056", "🔑");

// Код
emoji!(CODE, "5452002073606384268", "🔢");

// Номер
emoji!(PHONE, "5454409660473827001", "📞");

// Telegram
emoji!(TELEGRAM, "5217890643321300022", "✈️");

// Приветствие
emoji!(GREET, "6016839347326688218", "👋");

#[cfg(test)]
mod tests {
    //! Реестр — единственный источник id. Значки в текстах экранов бывают двух
    //! видов: через `ce(&CONST)` (тогда расхождение невозможно по построению) и
    //! рукописным `<tg-emoji emoji-id="…">` внутри строки. Вторые переживают
    //! перегенерацию пака молча: id перестаёт существовать, Telegram не рендерит
    //! эмодзи — или отвергает сообщение целиком, и экран не открывается вовсе.
    //! Этот тест сверяет каждый такой литерал с реестром.

    use super::{fallback_matches, is_known_id, literal_at, validate_tags, TAG_IN_SOURCE};
    use std::path::Path;

    /// Все `.rs` исходников бота, кроме этого файла с реестром.
    fn sources(dir: &Path, out: &mut Vec<std::path::PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                sources(&path, out);
            } else if path.extension().and_then(|e| e.to_str()) == Some("rs")
                && path.file_name().and_then(|n| n.to_str()) != Some("emojis.rs")
            {
                out.push(path);
            }
        }
    }

    #[test]
    fn рукописные_теги_совпадают_с_реестром() {
        let mut root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        root.push("src");
        let mut files = Vec::new();
        sources(&root, &mut files);
        assert!(files.len() > 10, "исходники не найдены: {root:?}");

        let mut problems = Vec::new();
        let mut checked = 0usize;
        let mut total_tags = 0usize;
        for file in files {
            let Ok(text) = std::fs::read_to_string(&file) else {
                continue;
            };
            total_tags += text.matches(TAG_IN_SOURCE).count();
            for (index, _) in text.match_indices(TAG_IN_SOURCE) {
                let Some((id, fallback)) = literal_at(&text[index..]) else {
                    continue;
                };
                checked += 1;
                let line = text[..index].matches('\n').count() + 1;
                if !is_known_id(&id) {
                    problems.push(format!(
                        "{}:{line}: id {id} вне реестра — Telegram не отрендерит эмодзи, а без фолбэка и вовсе отвергнет сообщение",
                        file.display()
                    ));
                } else if !fallback_matches(&id, &fallback) {
                    problems.push(format!(
                        "{}:{line}: id {id} — запасной символ «{fallback}» не совпадает с реестром",
                        file.display()
                    ));
                }
            }
        }

        // Сканер проверяет себя: если в исходниках есть теги, он обязан хоть
        // один раз их распознать. Порога «сколько их должно быть» нет: рукописные
        // теги переводят на `ce()`, и тест не должен ругаться на правильный шаг.
        assert!(
            total_tags == 0 || checked > 0,
            "сканер тегов не работает: нашёл {total_tags} вхождений, проверил {checked}"
        );
        assert!(
            problems.is_empty(),
            "рукописные теги разошлись с реестром:\n{}",
            problems.join("\n")
        );
    }

    #[test]
    fn неизвестный_id_ловится() {
        // Текст собирается из кусков: сырой литерал в исходнике проверяет
        // тест-страж выше.
        let text = format!(
            "<tg-emoji emoji-id=\"{}\">{}</tg-emoji>",
            "9999999999999999999",
            super::GREET.fallback
        );
        let problems = validate_tags(&text);
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(problems[0].contains("вне реестра"), "{problems:?}");
    }
}
