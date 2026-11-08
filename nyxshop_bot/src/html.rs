//! Текст для сообщений с parse_mode=HTML.
//!
//! В разметку попадают строки, которые написал не мы: названия товаров и
//! категорий, псевдонимы исполнителей, причины споров, имена файлов из архива
//! админа. Один `<` внутри такой строки ломает всё сообщение — Telegram
//! отвечает «can't parse entities», и экран не открывается вовсе. Отсюда два
//! правила: пользовательское значение всегда через `esc`, а долина текста,
//! которая может вырасти, — через `limit`.

/// Экранировать символы, из которых Telegram собирает разметку.
pub fn esc(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// Экранировать текст, который возможно уже размечен.
///
/// Так чинят «двойное экранирование»: алерты складываются из кусков, часть из
/// которых прошла через `esc` ранее, и обычный `esc` превращает `&lt;` в
/// `&amp;lt;` — админ читает `&lt;` вместо знака. Здесь:
/// * `&` экранируется только если НЕ начинает готовую сущность (`&lt;`, `&#39;`);
/// * `<` экранируется, кроме наших тегов кастомных эмодзи.
///
/// Функция идемпотентна: повторный проход по результату ничего не меняет.
pub fn escape_loose(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;

    loop {
        let Some(pos) = rest.find('<') else {
            out.push_str(&escape_text(rest));
            return out;
        };
        out.push_str(&escape_text(&rest[..pos]));
        let tail = &rest[pos..];

        match emoji_element(tail) {
            Some(element) => {
                out.push_str(&element);
                rest = &tail[element.len()..];
            }
            None => {
                out.push_str("&lt;");
                rest = &tail[1..];
            }
        }
    }
}

/// Экранировать обычный текст: `&` (если не сущность) и `>`.
fn escape_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;

    while let Some(pos) = rest.find('&') {
        out.push_str(&rest[..pos]);
        let len = entity_len(&rest[pos..]);
        if len > 0 {
            out.push_str(&rest[pos..pos + len]);
            rest = &rest[pos + len..];
        } else {
            out.push_str("&amp;");
            rest = &rest[pos + 1..];
        }
    }

    out.push_str(rest);
    out.replace('>', "&gt;")
}

/// Длина готовой HTML-сущности в начале строки, 0 — если это не сущность.
///
/// Учитываются только сущности, которые понимает Telegram: `amp`, `lt`, `gt`,
/// `quot`, `apos` и числовые. Любая другая («&b;», «&ampb;») для Telegram —
/// мусор: он либо покажет её как есть, либо отвергнет разметку целиком.
fn entity_len(text: &str) -> usize {
    let Some(rest) = text.get(1..) else { return 0 };
    let Some(end) = rest.find(';') else { return 0 };
    let body = &rest[..end];

    let valid = if let Some(digits) = body.strip_prefix('#') {
        match digits
            .strip_prefix('x')
            .or_else(|| digits.strip_prefix('X'))
        {
            Some(hex) => !hex.is_empty() && hex.chars().all(|c| c.is_ascii_hexdigit()),
            None => !digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit()),
        }
    } else {
        matches!(body, "amp" | "lt" | "gt" | "quot" | "apos")
    };

    usize::from(valid) * (end + 2)
}

/// Наш элемент кастомного эмодзи целиком: тег, содержимое и закрывающий тег.
///
/// Только он и пропускается без экранирования: эти теги вставляют сборщики
/// уведомлений, а экранированный тег админ видит как текст (ровно та картинка,
/// что присылалась из «Новой заявки в исполнители»).
///
/// Внутри тега — только запасной эмодзи. Если там чужой вложенный тег,
/// Telegram отвергнет сообщение целиком, поэтому такой элемент не считаем
/// нашим и гасим как обычный текст.
fn emoji_element(text: &str) -> Option<String> {
    let rest = text.strip_prefix('<')?;
    let rest = rest.strip_prefix("tg-emoji")?;
    let open_end = rest.find('>')?;
    if rest[..open_end].contains('<') {
        return None;
    }
    let open = &text[..1 + "tg-emoji".len() + open_end + 1];

    let body = &rest[open_end + 1..];
    let close = body.find("</tg-emoji>")?;
    let content = &body[..close];
    if content.contains('<') {
        return None;
    }
    // Внутри нашего тега — запасной эмодзи. Пустой или «текстовый» запасной
    // (например, «x») Telegram не примет: элемент без эмодзи в теле он считает
    // ошибкой разметки и отвергает сообщение целиком.
    if content.is_ascii() {
        return None;
    }

    let mut out = String::with_capacity(open.len() + content.len() + 11);
    out.push_str(open);
    out.push_str(&escape_text(content));
    out.push_str("</tg-emoji>");
    Some(out)
}

/// Убрать теги разметки, оставив их содержимое: для отправки без parse_mode.
///
/// Снимаются только известные теги Telegram. Случайные «<» и «>» в тексте
/// (например, «a < b > c») остаются как есть: иначе запасной путь отправки
/// без разметки съедал бы куски сообщения.
pub fn strip_tags(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;

    loop {
        let Some(pos) = rest.find('<') else {
            out.push_str(rest);
            return out;
        };
        out.push_str(&rest[..pos]);
        let tail = &rest[pos..];

        match known_tag_len(tail) {
            Some(len) => rest = &tail[len..],
            None => {
                out.push('<');
                rest = &tail[1..];
            }
        }
    }
}

/// Теги, которые понимает Telegram и которые снимает `strip_tags`.
const KNOWN_TAGS: &[&str] = &[
    "b",
    "i",
    "u",
    "s",
    "a",
    "code",
    "pre",
    "blockquote",
    "tg-emoji",
];

/// Длина известного тега в начале строки, None — если это не наш тег.
fn known_tag_len(text: &str) -> Option<usize> {
    let rest = text.strip_prefix('<')?;
    let closing = rest.starts_with('/');
    let rest = rest.strip_prefix('/').unwrap_or(rest);
    let name_end = rest
        .find(|c: char| !c.is_ascii_alphabetic() && c != '-')
        .unwrap_or(rest.len());
    let name = &rest[..name_end];
    if !KNOWN_TAGS.contains(&name) {
        return None;
    }
    let end = rest.find('>')?;
    if rest[..end].contains('<') {
        return None;
    }
    // «<» + необязательный «/» + содержимое до «>» включительно.
    Some(1 + usize::from(closing) + end + 1)
}

/// Урезать текст до лимита Telegram, считая символы, а не байты.
///
/// Лимиты: 4096 в сообщении, 1024 в подписи. Урезаем по границе символа и
/// оставляем многоточие, чтобы было видно: текст не поместился целиком.
pub fn limit(text: &str, max: usize) -> String {
    let count = text.chars().count();
    if count <= max {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max.saturating_sub(1)).collect();

    // Резать разметку пополам нельзя: Telegram на оборванный тег или сущность
    // отвечает ошибкой парсинга, и экран не откроется вовсе. Обрезанный текст
    // лучше несуществующего, поэтому висячий хвост убираем.
    if let Some(open) = out.rfind('<') {
        if !out[open..].contains('>') {
            out.truncate(open);
        }
    }
    if let Some(amp) = out.rfind('&') {
        // В корректной разметке «&» встречается только внутри сущности
        // (`&amp;`, `&lt;`): голый `&` Telegram в HTML-режиме не принимает.
        // Значит незакрытая `&` — это обрезанная на границе сущность, и её
        // надо убрать целиком.
        if !out[amp..].contains(';') {
            out.truncate(amp);
        }
    }

    // Тег, который успел открыться до границы, обязан закрыться: на незакрытый
    // `<b>` Telegram отвечает тем же «can't parse entities».
    close_dangling_tags(&mut out);

    out.push('…');
    out
}

/// Дописать закрывающие теги для тех, что остались открытыми после обрезки.
fn close_dangling_tags(text: &mut String) {
    for tag in [
        "tg-emoji",
        "blockquote",
        "code",
        "pre",
        "b",
        "i",
        "u",
        "s",
        "a",
    ] {
        let opens = text.matches(&format!("<{tag}")).count();
        let closes = text.matches(&format!("</{tag}>")).count();
        for _ in closes..opens {
            text.push_str(&format!("</{tag}>"));
        }
    }
}

/// Сообщение с html-разметкой: не больше 4096 символов.
pub const TEXT_LIMIT: usize = 4096;
/// Подпись файла: не больше 1024 символов.
pub const CAPTION_LIMIT: usize = 1024;
/// Всплывающий ответ на нажатие кнопки: не больше 200 символов.
pub const POPUP_LIMIT: usize = 200;

/// Текст всплывашки (`answer_callback_query.text`) по лимиту Telegram.
///
/// Сюда попадают тексты ошибок сервисов — с названиями товаров и ответов API,
/// которые длиннее лимита. Telegram на такую всплывашку отвечает ошибкой, и
/// человек не видит ничего: кнопка просто крутится.
pub fn popup(text: &str) -> String {
    limit(text, POPUP_LIMIT)
}

/// Подогнать длинный экран под лимит Telegram и честно сказать об этом.
///
/// Списки (журнал, партии, очереди заявок) растут из базы, и молча обрезанная
/// половина экрана читается как «строк больше нет». Хвост режем, пометку
/// добавляем, размер держим в пределах лимита.
pub fn fit(text: &str) -> String {
    const NOTE: &str = "\n\nСписок не влез целиком — часть строк скрыта.";
    if text.chars().count() <= TEXT_LIMIT {
        return text.to_string();
    }
    format!("{}{NOTE}", limit(text, TEXT_LIMIT - NOTE.chars().count()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn экранирует_разметку() {
        assert_eq!(esc("<b>&</b>"), "&lt;b&gt;&amp;&lt;/b&gt;");
        assert_eq!(esc("обычный текст"), "обычный текст");
    }

    #[test]
    fn обрезает_по_символам() {
        assert_eq!(limit("привет", 10), "привет");
        let cut = limit("一二三四五六七八九十", 5);
        assert_eq!(cut.chars().count(), 5);
        assert!(cut.ends_with('…'));
    }

    #[test]
    fn обрезка_не_ломает_разметку() {
        // Тег, попавший под границу, убирается целиком: полу-тег Telegram не
        // разбирает, и экран не открылся бы вообще.
        let tag = "<tg-emoji emoji-id=\"5220046725493828505\">ℹ️</tg-emoji>";
        let long = format!("{tag} текст после тега, очень длинный и обрезается");
        let cut = limit(&long, 20);
        assert!(!cut.contains("emoji-id"), "оборванный тег не дожит");
        assert!(cut.ends_with('…'));

        // Граница внутри сущности: «&amp» без точки с запятой Telegram не
        // принимает, поэтому хвост убирается вместе с самой «&».
        let entity = format!("{}{}", "x".repeat(18), "&amp; б");
        let cut = limit(&entity, 23);
        assert!(!cut.contains('&'), "оборванная сущность");
        assert!(cut.ends_with('…'));

        // Граница прошла внутри пары тегов — закрывающий тег дописан, иначе
        // Telegram отверг бы всё сообщение.
        let bold = format!("<b>{}после</b>", "x".repeat(20));
        let cut = limit(&bold, 12);
        assert!(cut.contains("</b>"), "незакрытый <b>");
    }

    #[test]
    fn свободное_экранирование_не_удваивает_сущности() {
        // Уже экранированный ответ пользователя (`esc` отработал раньше) не
        // должен превращаться в `&amp;lt;`: админ читает «&lt;» вместо «<».
        let once = esc("кнопка <нажми> & амперсанд");
        let twice = escape_loose(&once);
        assert_eq!(twice, once, "идемпотентность потеряна");

        // Сырой же `<` всё равно гасится, а наш тег эмодзи — жив.
        let tag = crate::emojis::ce(&crate::emojis::INFO);
        let dirty = format!("{tag} Ответ API: <html> & <b>теги</b>");
        let safe = escape_loose(&dirty);
        assert!(safe.contains(tag.as_str()), "тег эмодзи испорчен: {safe}");
        assert!(safe.contains("&lt;html&gt;"));
        assert!(safe.contains("&amp;"));
        assert!(!safe.contains("<b>"), "чужая разметка не должна дожить");

        // Численная сущность тоже не удваивается.
        assert_eq!(escape_loose("&#39;кавычка"), "&#39;кавычка");

        // Сущность, которую Telegram не знает, экранируется: иначе разметка
        // может быть отвергнута целиком.
        assert_eq!(escape_loose("&b;"), "&amp;b;");
        assert_eq!(escape_loose("&ampb;"), "&amp;ampb;");

        // Чужой вложенный тег внутрь нашего не проходит: Telegram такое
        // сообщение не примет. Идентификатор подставляем в строку — сырой
        // литерал в исходниках проверяет тест-страж палитры.
        let nested = format!(
            "{} вложенный <tg-emoji emoji-id=\"{}\">x</tg-emoji>",
            crate::emojis::ce(&crate::emojis::INFO),
            crate::emojis::INFO.id
        );
        let safe = escape_loose(&nested);
        // Наш тег на месте, чужой — экранирован.
        assert_eq!(
            safe.matches("<tg-emoji emoji-id=").count(),
            1,
            "чужой тег не экранирован: {safe}"
        );
        assert!(safe.contains("&lt;tg-emoji"), "{safe}");
    }

    #[test]
    fn теги_снимаются_целиком() {
        let tag = crate::emojis::ce(&crate::emojis::INFO);
        assert_eq!(
            strip_tags(&format!("{tag} <b>текст</b>")),
            format!("{} текст", crate::emojis::INFO.fallback)
        );
        assert_eq!(strip_tags("обычный текст"), "обычный текст");

        // Случайные угловые скобки — часть текста, а не теги: иначе запасной
        // путь отправки без разметки съел бы куски сообщения.
        assert_eq!(strip_tags("a < b > c"), "a < b > c");
    }
}
