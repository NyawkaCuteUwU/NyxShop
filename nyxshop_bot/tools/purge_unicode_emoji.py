"""Вычищает юникод-эмодзи из текстов бота, заменяя их кастомными.

ВНИМАНИЕ: после каждого прогона обязателен `python tools/fix_nested_emoji.py` —
он схлопывает двойные теги и сверяет фолбэки с реестром. Сам по себе этот
скрипт правит строки регэкспом и в прошлых версиям оборачивал тег вокруг уже
готового тега; такой HTML Telegram отклоняет.

Правило: в сообщениях бота не должно быть ни одного юникод-эмодзи — только
кастомные. Telegram не умеет красить обычный текст, поэтому вместо символа
подставляется готовый тег `<tg-emoji emoji-id="...">...</tg-emoji>`.

Подстановка идёт прямо в строковый литерал, а не выражением в format!: в
формат-строках Rust допустимы только идентификаторы и индексы, `{ce(&X)}` не
компилируется. Тег — обычный текст, поэтому сообщения остаются HTML-разметкой.

Фолбэк внутри тега — это единственное место, где остаётся юникод-символ: без
эмодзи внутри Telegram отвечает ENTITY_TEXT_INVALID. Когда пакет известен
клиенту, показывается кастомная иконка, а фолбэк не виден.

Запуск:
    python tools/purge_unicode_emoji.py
"""

from __future__ import annotations

import io
import re
import sys
from pathlib import Path

sys.stdout = io.TextIOWrapper(sys.stdout.buffer, encoding="utf-8", errors="replace")

CRATE = Path(__file__).resolve().parent.parent
REGISTRY = CRATE / "src" / "emojis.rs"

# юникод-символ -> смысл в реестре
MAP = {
    "\U0001F44B": "GREET", "\U0001F464": "USER", "\U0001F465": "EXECUTORS",
    "\U0001F4B0": "BALANCE", "\U0001F4B5": "DEPOSIT", "\U0001F4B3": "CARD",
    "\U0001F4E6": "BAG", "\U0001F4C1": "ADMIN_CATEGORIES", "\U0001F4C4": "FILE",
    "\U0001F4CE": "PAPERCLIP", "\U0001F4E5": "ADMIN_UPLOAD", "\U0001F4E4": "ADMIN_UPLOAD",
    "\U0001F6D2": "CATALOG", "\U0001F4CA": "STATS", "\U0001F4C8": "STATS",
    "\U0001F4C9": "ADMIN_STATS", "\U0001F4CB": "RULES", "\U0001F4DD": "FILE",
    "\U0001F5C2": "FILE", "\U0001F4DC": "RULES", "\U0001F512": "PRIVACY",
    "\U0001F511": "KEY", "⚙": "SETTINGS", "\U0001F3B1": "STATS",
    "\U0001F50B": "BATTERY", "\U0001F575": "EXECUTORS", "\U0001F3F3": "ADMIN_PROMOS",
    "\U0001F9FE": "ADMIN_ORDERS", "\U0001F4A7": "ADMIN_RECONCILE", "\U0001F4A5": "ALERT",
    "⚠": "ALERT", "\U0001F6A8": "ALERT", "⛔": "NOENTRY", "✅": "SUCCESS",
    "❌": "CROSS", "❓": "QUESTION", "ℹ": "INFO", "➕": "PLUS", "✏": "EDIT",
    "\U0001F5D1": "DELETE", "\U0001F4CB": "COPY", "\U0001F501": "REPEAT",
    "➡": "ARROW", "⬅": "BACK", "✔": "CHECK", "\U0001F522": "CODE",
    "⚡": "LIGHTNING", "\U0001F517": "LINK", "\U0001F3E6": "BANK", "\U0001F916": "BOT",
    "\U0001F4E2": "MEGAPHONE", "\U0001F381": "GIFT", "\U0001F514": "BELL",
    "\U0001F515": "MUTE", "\U0001F91D": "HANDSHAKE", "✨": "SPARKLE",
    "\U0001F4AD": "THINK", "\U0001F634": "SLEEP", "\U0001F642": "SMILE",
    "\U0001F620": "ANGRY", "\U0001F622": "CRY", "\U0001F3B5": "VOICE",
    "\U0001F4F7": "FILE", "\U0001F3A5": "VIDEO", "\U0001F3A4": "VOICE",
    "\U0001F50A": "VOICE", "\U0001F7E2": "DOT_GREEN", "\U0001F534": "DOT_RED",
    "\U0001F7E1": "DOT_YELLOW", "⚪": "DOT_GREY", "\U0001F7E0": "DOT_ORANGE",
    "\U0001F535": "SEAL", "⏳": "HOURGLASS", "⏰": "CLOCK", "\U0001F6E1": "SHIELD",
    "\U0001F4AC": "SUPPORT", "\U0001F525": "HITS", "\U0001F3C1": "DONE",
    "\U0001F504": "ARROW", "✈": "TELEGRAM", "\U0001F964": "DEPOSIT",
    "\U0001FA99": "COIN", "\U0001F3F7": "PRICE", "\U0001F6A9": "ADMIN_UPLOAD",
    "↩": "REFUND", "→": "ARROW", "✖": "CLOSE", "\U0001F4A2": "WITHDRAW",
    "\U0001F4B8": "ADMIN_RECONCILE", "\U0001F4E3": "ADMIN_UPLOAD", "\U0001F4F8": "FILE",
    "\U0001F3AF": "DONE", "\U0001F60A": "SMILE", "\U0001F614": "SMILE",
    "❤": "SMILE", "♥": "SMILE", "\U0001F495": "SMILE", "\U0001F496": "SMILE",
    "\U0001F4AF": "PAID", "\U0001F6AB": "NOENTRY", "\U0001F9FF": "PAID",
    "\U0001F3B6": "DONE", "\U0001F31F": "DONE", "\U0001F4E2\uFE0F": "MEGAPHONE",
}

VARIATION_SELECTOR = "️"
QUOTE = chr(34)
BACKSLASH = chr(92)

REGISTRY_ROW = re.compile(r'emoji!\((\w+),\s*"(\d+)",\s*"(.*?)"\);')


def load_registry() -> dict[str, tuple[str, str]]:
    """concept -> (id, fallback) из сгенерированного реестра."""
    text = REGISTRY.read_text(encoding="utf-8")
    out: dict[str, tuple[str, str]] = {}
    for name, eid, fallback in REGISTRY_ROW.findall(text):
        out[name] = (eid, fallback)
    if not out:
        raise SystemExit("реестр пуст — сначала tools/emoji_codegen.py")
    return out


def literals(text: str) -> list[tuple[int, int, str, bool]]:
    """Возвращает (начало, конец, содержимое, is_raw)."""
    out: list[tuple[int, int, str, bool]] = []
    i = 0
    n = len(text)
    while i < n:
        ch = text[i]
        if ch == QUOTE:
            j = i + 1
            buf: list[str] = []
            while j < n:
                if text[j] == BACKSLASH and j + 1 < n:
                    buf.append(text[j : j + 2])
                    j += 2
                    continue
                if text[j] == QUOTE:
                    break
                buf.append(text[j])
                j += 1
            out.append((i, j + 1, "".join(buf), False))
            i = j + 1
            continue
        if ch == "r" and i + 1 < n and text[i + 1] in "#" + QUOTE:
            k = i + 1
            hashes = 0
            while k < n and text[k] == "#":
                hashes += 1
                k += 1
            if k < n and text[k] == QUOTE:
                close = QUOTE + "#" * hashes
                end = text.find(close, k + 1)
                if end != -1:
                    out.append((i, end + len(close), text[k + 1 : end], True))
                    i = end + len(close)
                    continue
        i += 1
    return out


TAG_RE = None


def normalize_tags(text: str, registry: dict[str, tuple[str, str]]) -> str:
    """Переписывает id в уже вставленных тегах по текущему реестру.

    Иначе после смены id в паке старые теги продолжали бы ссылаться на прежние
    иконки: скрипт должен быть идемпотентным, а не одноразовым.
    """
    import re as _re

    by_fallback = {fb: eid for eid, fb in registry.values()}

    def repl(match: "re.Match[str]") -> str:
        inner = match.group(2)
        # Внутри уже готовый тег: оборачивать повторно нельзя — Telegram такой
        # HTML отклоняет. Это и был источник вложенных тегов в прошлых прогонах.
        if inner.lstrip().startswith("<tg-emoji"):
            return match.group(0)
        base = inner[0] if inner else ""
        eid = by_fallback.get(base)
        if not eid:
            return match.group(0)
        return '<tg-emoji emoji-id="' + eid + '">' + inner + "</tg-emoji>"

    return _re.sub(r'<tg-emoji emoji-id="(\d+)">(.*?)</tg-emoji>', repl, text)


def main() -> int:
    registry = load_registry()
    tags: dict[str, str] = {}
    for char, concept in MAP.items():
        if concept not in registry:
            continue
        eid, fallback = registry[concept]
        tags[char] = '<tg-emoji emoji-id="' + eid + '">' + fallback + "</tg-emoji>"

    unknown = sorted({c for c in MAP if c not in registry and MAP[c] not in registry})
    if unknown:
        print("нет таких смыслов в реестре:", ", ".join(sorted({MAP[c] for c in unknown})))

    changed = 0
    for path in sorted(CRATE.joinpath("src").rglob("*.rs")):
        if path.name == "emojis.rs":
            continue
        text = path.read_text(encoding="utf-8")
        original = text
        text = normalize_tags(text, registry)
        for start, end, content, is_raw in reversed(literals(text)):
            # Меняем только содержимое литерала: разделители (кавычки или r#"...")
            # должны остаться на месте.
            open_delim = QUOTE if not is_raw else text[start:end].split(QUOTE, 1)[0] + QUOTE
            close_delim = QUOTE if not is_raw else QUOTE + open_delim.split(QUOTE)[0]
            content_start = start + len(open_delim)
            content_end = end - len(close_delim)

            new = content
            for char, tag in tags.items():
                if is_raw:
                    new = new.replace(char, tag)
                else:
                    # В обычной строке кавычки тега нужно экранировать.
                    new = new.replace(char, tag.replace(QUOTE, BACKSLASH + QUOTE))
            new = new.replace(VARIATION_SELECTOR, "")
            if new != content:
                text = text[:content_start] + new + text[content_end:]
        if text != original:
            path.write_text(text, encoding="utf-8", newline="\n")
            changed += 1
            print("вычищен", path.relative_to(CRATE))
    print("файлов изменено:", changed)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
