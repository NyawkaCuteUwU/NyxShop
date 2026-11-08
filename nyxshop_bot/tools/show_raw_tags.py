"""Показать каждый сырой тег <tg-emoji> в коде с контекстом строки.

Нужен перед правкой палитры: по соседнему тексту видно, какой смысл стоял за
значком (например «➕ Ошибка» — это ALERT, а не PLUS).
"""
from __future__ import annotations

import pathlib
import re
import sys

sys.stdout.reconfigure(encoding="utf-8")

ROOT = pathlib.Path(__file__).resolve().parent.parent / "src"
TAG = re.compile(r'emoji-id=\\?"(\d+)\\?">(.*?)</tg-emoji>')

for path in sorted(ROOT.rglob("*.rs")):
    if path.name == "emojis.rs":
        continue
    text = path.read_text(encoding="utf-8")
    for m in TAG.finditer(text):
        line = text[: m.start()].count("\n") + 1
        tail = text[m.end() : m.end() + 45].replace("\\n", " ")
        print(f"{path.relative_to(ROOT)}:{line} {m.group(1)} {m.group(2)!r} -> {tail}")
