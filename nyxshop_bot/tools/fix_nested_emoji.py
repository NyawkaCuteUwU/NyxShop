"""Чистота кастомных эмодзи в исходниках.

Три проверки, все — последствия прошлых прогонов purge_unicode_emoji.py:

1. Вложенные теги. Скрипт однажды обернул тег вокруг уже существующего тега,
   и Telegram такой HTML отклоняет. Схлопываем в один тег, id берём из
   реестра по unicode-фолбэку.
2. Фолбэк разошёлся с id — экран покажет не ту иконку, и ни компиляция, ни
   тесты этого не видят. Символ приводится к фолбэку реестра, вместе с VS16:
   без него Telegram считает знак текстом и отвечает ENTITY_TEXT_INVALID.
3. Тег внутри подписи кнопки. В кнопках HTML не работает, иконка задаётся
   только icon_custom_emoji_id.

Запуск: python tools/fix_nested_emoji.py — правит и проверяет, 0 если чисто.
"""
from __future__ import annotations

import pathlib
import re
import sys

sys.stdout.reconfigure(encoding="utf-8", errors="replace")

ROOT = pathlib.Path(__file__).resolve().parents[1]
SRC = ROOT / "src"

# вариант выбора emoji-представления: в реестре ⚠️, в тексте мог остаться ⚠
VS16 = "️"


def norm(char: str) -> str:
    return char.replace(VS16, "")


# знаки с текстовым представлением по умолчанию — без VS16 это не эмодзи
TEXT_DEFAULT = [
    (0x203C, 0x2049), (0x2122, 0x2122), (0x2194, 0x21A8), (0x21AA, 0x21AA),
    (0x231A, 0x231B), (0x2328, 0x2328), (0x23CF, 0x23CF), (0x23E9, 0x23F3),
    (0x23F8, 0x23FA), (0x24C2, 0x24C2), (0x25AA, 0x25AB), (0x25B6, 0x25B6),
    (0x25C0, 0x25C0), (0x25FB, 0x25FE), (0x2600, 0x26FF), (0x2700, 0x27BF),
    (0x2934, 0x2935), (0x2B00, 0x2BFF), (0x1F004, 0x1F004), (0x1F0CF, 0x1F0CF),
    (0x1F18E, 0x1F18E), (0x1F191, 0x1F19A), (0x1F201, 0x1F202), (0x1F21A, 0x1F21A),
    (0x1F22F, 0x1F22F), (0x1F232, 0x1F23A), (0x1F248, 0x1F24F), (0x1F300, 0x1F300),
    (0x1F321, 0x1F321), (0x1F570, 0x1F579), (0x1F587, 0x1F587), (0x1F58A, 0x1F58D),
    (0x1F590, 0x1F590), (0x1F5A5, 0x1F5A5), (0x1F5A8, 0x1F5A8), (0x1F5B1, 0x1F5B2),
    (0x1F5BC, 0x1F5BC), (0x1F5C2, 0x1F5C4), (0x1F5D1, 0x1F5D3), (0x1F5DC, 0x1F5DE),
    (0x1F5E1, 0x1F5E1), (0x1F5E3, 0x1F5E3), (0x1F5E8, 0x1F5E8), (0x1F5EF, 0x1F5EF),
    (0x1F5F3, 0x1F5F3),
]
# …но у части из них emoji-представление включено по умолчанию
EP_YES = {
    0x2049, 0x2139, 0x231A, 0x231B, 0x23E9, 0x23EA, 0x23EB, 0x23EC, 0x23F0, 0x23F3,
    0x25FD, 0x25FE, 0x2614, 0x2615, 0x2648, 0x2649, 0x264A, 0x264B, 0x264C, 0x264D,
    0x264E, 0x264F, 0x2650, 0x2651, 0x2652, 0x2653, 0x267F, 0x2693, 0x26A1, 0x26AA,
    0x26AB, 0x26BD, 0x26BE, 0x26C4, 0x26C5, 0x26C8, 0x26CE, 0x26D4, 0x26EA, 0x26F2,
    0x26F3, 0x26F5, 0x26FA, 0x26FD, 0x2705, 0x2728, 0x274C, 0x274E, 0x2753, 0x2755,
    0x2757, 0x2795, 0x2796, 0x2797, 0x27B0, 0x27BF, 0x2B06, 0x2B07, 0x2B1B, 0x2B1C,
    0x2B50, 0x2B55,
}


def needs_vs16(char: str) -> bool:
    cp = ord(char[0])
    if len(char) > 1 and ord(char[1]) == 0xFE0F:
        return False
    return any(a <= cp <= b for a, b in TEXT_DEFAULT) and cp not in EP_YES


# тег в обычной строке (кавычки экранированы) и в raw-строке
NESTED = re.compile(
    r'<tg-emoji emoji-id=\\?"(?P<a>\d+)\\?">'
    r'(?P<inner><tg-emoji emoji-id=\\?"(?P<b>\d+)\\?">(?P<char>[^<]{1,8})</tg-emoji>)'
    r'</tg-emoji>'
)
INLINE = re.compile(r'<tg-emoji emoji-id=\\?"(?P<id>\d+)\\?">(?P<char>[^<]{1,8})</tg-emoji>')
CONST = re.compile(r'emoji!\s*\(\s*(?P<name>\w+)\s*,\s*"(?P<id>\d+)"\s*,\s*"(?P<char>[^"]*)"\s*\)')


def registry() -> tuple[dict[str, list[str]], dict[str, str]]:
    """(фолбэк без VS16 → id, id → фолбэк) по константам из src/emojis.rs."""
    by_char: dict[str, list[str]] = {}
    by_id: dict[str, str] = {}
    for match in CONST.finditer((SRC / "emojis.rs").read_text(encoding="utf-8")):
        by_char.setdefault(norm(match["char"]), []).append(match["id"])
        by_id[match["id"]] = match["char"]
    return by_char, by_id


def tag(eid: str, glyph: str, escaped: bool) -> str:
    q = '\\"' if escaped else '"'
    return f'<tg-emoji emoji-id={q}{eid}{q}>{glyph}</tg-emoji>'


def collapse(text: str, by_char: dict[str, list[str]]) -> tuple[str, int]:
    """Схлопнуть <tg-emoji><tg-emoji>X</tg-emoji></tg-emoji> в один тег."""
    changed = 0
    while True:
        match = NESTED.search(text)
        if match is None:
            return text, changed
        char, outer, inner = match["char"], match["a"], match["b"]
        candidates = by_char.get(norm(char), [])
        chosen = next((c for c in (inner, outer) if c in candidates), inner)
        text = (
            text[: match.start()]
            + tag(chosen, char, '\\"' in match.group(0))
            + text[match.end():]
        )
        changed += 1


def migrate_ids(text: str, by_char: dict[str, list[str]], by_id: dict[str, str]) -> tuple[str, int]:
    """Заменить id, которого нет в реестре, на реестровый по тому же символу.

    В экранах ~90 тегов вписаны литералом, и в них остались старые id из
    мультипачного набора: реестр уже один пак, а сообщения — нет.
    """
    changed = 0

    def sub(match: re.Match) -> str:
        nonlocal changed
        if match["id"] in by_id:
            return match.group(0)
        candidates = by_char.get(norm(match["char"]), [])
        if len(candidates) != 1:
            return match.group(0)
        changed += 1
        return tag(candidates[0], by_id[candidates[0]], '\"' in match.group(0))

    return INLINE.sub(sub, text), changed


def normalize_glyphs(text: str, by_id: dict[str, str]) -> tuple[str, int]:
    """Символ внутри тега = ровно фолбэк реестра для этого id."""
    changed = 0

    def sub(match: re.Match) -> str:
        nonlocal changed
        glyph = by_id.get(match["id"])
        if glyph is None or glyph == match["char"]:
            return match.group(0)
        changed += 1
        return tag(match["id"], glyph, '\\"' in match.group(0))

    return INLINE.sub(sub, text), changed


def fix_file(path: pathlib.Path, by_char: dict[str, list[str]], by_id: dict[str, str]) -> int:
    text = path.read_text(encoding="utf-8")
    text, collapsed = collapse(text, by_char)
    text, migrated = migrate_ids(text, by_char, by_id)
    text, normalized = normalize_glyphs(text, by_id)
    if collapsed or migrated or normalized:
        path.write_text(text, encoding="utf-8")
        print(f"{path.relative_to(ROOT)}: вложенность {collapsed}, id {migrated}, фолбэки {normalized}")
    return collapsed + migrated + normalized


# живой unicode-эмодзи в исходнике: в тексте сообщения его должен заменять тег
RAW_EMOJI = [
    (0x1F000, 0x1FAFF), (0x2600, 0x27BF), (0x2B00, 0x2BFF), (0x2190, 0x21FF),
    (0x25A0, 0x25FF), (0x203C, 0x2049), (0x2122, 0x2122),
]


def raw_emoji(text: str) -> list[str]:
    """Символы-эмодзи вне тегов — их Telegram покажет юникодом, а не иконкой пака."""
    clean = INLINE.sub("", text)
    found = []
    for ch in set(clean):
        cp = ord(ch)
        if any(a <= cp <= b for a, b in RAW_EMOJI) and cp != 0xFE0F:
            found.append(ch)
    return sorted(found)


def check() -> list[str]:
    problems: list[str] = []
    for match in CONST.finditer((SRC / "emojis.rs").read_text(encoding="utf-8")):
        if needs_vs16(match["char"]):
            problems.append(f"emojis.rs: {match['name']} — фолбэк «{match['char']}» не эмодзи без VS16")
    for path in sorted(SRC.rglob("*.rs")):
        if path.name == "emojis.rs":
            continue
        rel = str(path.relative_to(ROOT))
        text = path.read_text(encoding="utf-8")
        if NESTED.search(text):
            problems.append(f"{rel}: осталась вложенность тегов")
        for lineno, line in enumerate(text.splitlines(), 1):
            if "tg-emoji" in line and re.search(r"\bbtn(_color)?\(", line):
                problems.append(f"{rel}:{lineno}: тег внутри подписи кнопки")
    return problems


def main() -> int:
    by_char, by_id = registry()
    total = 0
    for path in sorted(SRC.rglob("*.rs")):
        if path.name == "emojis.rs":
            continue
        total += fix_file(path, by_char, by_id)
    print(f"исправлено тегов: {total}")
    problems = check()
    for line in problems:
        print("ПРОБЛЕМА:", line)
    return 1 if problems else 0


if __name__ == "__main__":
    sys.exit(main())
