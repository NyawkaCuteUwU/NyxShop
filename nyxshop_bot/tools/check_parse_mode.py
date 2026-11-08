"""Найти сообщения с HTML-разметкой, отправленные без parse_mode.

Тег `<tg-emoji …>`, `<b>`, `<code>` без `ParseMode::Html` Telegram показывает
прямо текстом — ровно то, что было видно в скриншоте. Компиляция этого не
видит, тесты тоже: проверка по исходникам.

Запуск: python tools/check_parse_mode.py   (0 — всё размечено, 1 — есть дыры)
"""
from __future__ import annotations

import pathlib
import re
import sys

sys.stdout.reconfigure(encoding="utf-8", errors="replace")

ROOT = pathlib.Path(__file__).resolve().parents[1]
SRC = ROOT / "src"

SEND = re.compile(r"\.(send_message|edit_message_text|send_photo|send_document|reply)\s*\(")
MARKUP = re.compile(r"<tg-emoji|<b>|</b>|<i>|<code>|ce\(&")
NEEDED = re.compile(r"parse_mode|ParseMode|Html")


def statement(text: str, start: int) -> str:
    """Вызов до закрывающей скобки — этого хватает, чтобы увидеть всю цепочку.

    Скобки внутри строковых литералов не считаются: сообщение «подтверди (или
    откажись)» иначе закрыло бы вызов раньше времени.
    """
    depth = 0
    i = text.index("(", start)
    while i < len(text):
        c = text[i]
        if c == '"':
            i = skip_string(text, i)
            continue
        if c == "(":
            depth += 1
        elif c == ")":
            depth -= 1
            if depth == 0:
                return text[start : i + 1]
        i += 1
    return text[start:]


def skip_string(text: str, quote_at: int) -> int:
    """Позиция сразу за закрывающей кавычкой строки."""
    i = quote_at + 1
    while i < len(text):
        if text[i] == "\\":
            i += 2
            continue
        if text[i] == '"':
            return i + 1
        i += 1
    return i


def chain(text: str, call_end: int) -> str:
    """И цепочку билдеров после вызова: .text(…).parse_mode(…).await?"""
    tail = text[call_end : call_end + 900]
    stop = semicolon_outside_string(tail)
    return tail[:stop]


def semicolon_outside_string(tail: str) -> int:
    """Индекс первой `;`, которая не спрятана в тексте сообщения."""
    i = 0
    while i < len(tail):
        if tail[i] == '"':
            i = skip_string(tail, i)
            continue
        if tail[i] == ";":
            return i
        i += 1
    return len(tail)


def main() -> int:
    problems = 0
    for path in sorted(SRC.rglob("*.rs")):
        if path.name == "emojis.rs":
            continue
        text = path.read_text(encoding="utf-8")
        for match in SEND.finditer(text):
            stmt = statement(text, match.start()) + chain(text, match.end())
            if MARKUP.search(stmt) and not NEEDED.search(stmt):
                line = text[: match.start()].count("\n") + 1
                snippet = re.sub(r"\s+", " ", stmt)[:120]
                print(f"{path.relative_to(ROOT)}:{line}: разметка без parse_mode → {snippet}")
                problems += 1
    print("дыр в разметке:", problems)
    return 1 if problems else 0


if __name__ == "__main__":
    sys.exit(main())
