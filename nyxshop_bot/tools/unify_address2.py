"""Последние «вы» в интерфейсных текстах -> «ты».

Юридические тексты (правила, политика) намеренно остаются на «вы»: там это
норма. Здесь только реплики бота в экранах.

Запуск: python tools/unify_address2.py
"""
from __future__ import annotations

import pathlib
import sys

sys.stdout.reconfigure(encoding="utf-8")

ROOT = pathlib.Path(__file__).resolve().parent.parent / "src"

PAIRS = [
    (
        "\"{} Вы подписаны на поступление «{}». Уведомим, как появится в наличии.\",",
        "\"{} Подписал тебя на «{}». Напишу, как только товар появится.\",",
    ),
    (
        ".text(\"Вы не участник этого заказа\")",
        ".text(\"Ты не участник этого заказа\")",
    ),
    (
        "<b>Вы взяли заказ #{order_id}</b>",
        "<b>Ты взял заказ #{order_id}</b>",
    ),
    (
        "Some(&format!(\"Вы взяли заказ #{order_id}\"))",
        "Some(&format!(\"Взял — заказ #{order_id} теперь за тобой\"))",
    ),
    (
        "\"{} Спор открыт. Админ свяжется с вами по заказу.\",",
        "\"{} Спор открыт. Админ свяжется с тобой по заказу.\",",
    ),
    (
        "\"{} Вы заблокированы в NyxShop. Обращайтесь в поддержку.\",",
        "\"{} Тебя заблокировали в NyxShop. Напиши в поддержку.\",",
    ),
]

total = 0
for path in sorted(ROOT.rglob("*.rs")):
    text = path.read_text(encoding="utf-8")
    original = text
    for old, new in PAIRS:
        text = text.replace(old, new)
    if text != original:
        hits = sum(original.count(old) for old, _ in PAIRS)
        print(f"{path.relative_to(ROOT)}: {hits}")
        total += hits
        path.write_text(text, encoding="utf-8", newline="\n")

print("заменено:", total)
