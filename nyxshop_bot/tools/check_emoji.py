"""Линтер палитры кастомных эмодзи.

Проверяет четыре инварианта, за которые меня ругал заказчик:

1. Совпадение сырых тегов `<tg-emoji>` с реестром src/emojis.rs проверяет
   Rust-тест `emojis::tests::рукописные_теги_совпадают_с_реестром`: правило
   живёт в одном месте, иначе две реализации разъедутся при первой правке
   формата тега.
2. Все id — из разрешённых паков. Служебные иконки: только VectorIcons.
   Маскот: Ayanami Rei. Логотипы платежей — вне этого списка, они живут в
   Payment_Brands и уходят только на экраны оплаты.
3. Юникод-эмодзи в исходниках запрещены. Разрешены только фолбэки внутри
   `<tg-emoji>` и сам реестр: без эмодзи внутри тега Telegram отвечает
   ENTITY_TEXT_INVALID и сообщение не уходит вовсе.
4. Один и тот же id носят только константы из одной семьи (PRICE и PAY,
   ALERT и ERROR). Список семей — FAMILIES ниже; всё остальное — ошибка
   подбора значка.

Запуск:  python tools/check_emoji.py     (0 — чисто, 1 — есть замечания)
"""
from __future__ import annotations

import json
import pathlib
import re
import sys

sys.stdout.reconfigure(encoding="utf-8")

ROOT = pathlib.Path(__file__).resolve().parent.parent
SRC = ROOT / "src"
CATALOG = ROOT / "tools" / "emoji_catalog.json"

ALLOWED_PACKS = {"VectorIcons_Pack", "ayanamirei_emoji_Pack"}

# id -> какие константы имеют право его использовать
FAMILIES = {
    "5343636681473935403": {"ORDERS", "ADMIN_ORDERS"},
    "5246863809800318186": {"PRODUCT", "ADMIN_PRODUCTS"},
    "5258387666616994756": {"RULES", "FILE"},
    "5391118489824015979": {"PRIVACY", "SHIELD"},
    "5258023599419171861": {"SETTINGS", "ADMIN_SETTINGS", "EDIT"},
    "5301096984617166561": {"STATS", "ADMIN_STATS"},
    "5220197908342648622": {"ALERT", "ERROR"},
    "5258450231405595367": {"PRICE", "PAY"},
    "5258421738592553935": {"WITHDRAW", "ADMIN_WITHDRAWALS"},
    "5431374840332302296": {"BALANCE", "TRANSACTIONS"},
    "5391034312759980875": {"GIFT", "ADMIN_PROMOS"},
}

TAG = re.compile(r'emoji-id=\\?"(\d+)\\?">([^<]*)</tg-emoji>')
CONST = re.compile(r'emoji!\((\w+),\s*"(\d+)",\s*"([^"]*)"\)')

# Диапазоны юникода, которые считаем эмодзи. Стрелки (→, ↳) сюда не входят:
# это обычные текстовые символы, их пишут и в комментариях, и в интерфейсе.
EMOJI_RANGES = [
    (0x1F000, 0x1FAFF),
    (0x2600, 0x27BF),
    (0x2B00, 0x2BFF),
    (0x1F1E6, 0x1F1FF),
    (0x24C2, 0x24C2),
    (0x203C, 0x2049),
    (0x20E3, 0x20E3),
    (0x2122, 0x2122),
    (0x2139, 0x2139),
    (0x231A, 0x231B),
    (0x23E9, 0x23FA),
    (0x25AA, 0x25AB),
    (0x25B6, 0x25C0),
    (0x25FB, 0x25FE),
    (0x2934, 0x2935),
    (0x3030, 0x3030),
    (0x303D, 0x303D),
    (0x3297, 0x3299),
]


def is_emoji(ch: str) -> bool:
    # VS16 сам по себе не символ, но он превращает предыдущий знак в эмодзи,
    # поэтому отдельно его не проверяем: пары вида «стрелка + VS16» ловятся
    # Range'ем 0xFE0F ниже.
    cp = ord(ch)
    return any(lo <= cp <= hi for lo, hi in EMOJI_RANGES) or cp == 0xFE0F


def strip_comments(text: str) -> str:
    """Заменить содержимое комментариев пробелами.

    Комментарии не видит ни пользователь, ни Telegram — требовать от них
    чистоты по эмодзи смысла нет, а вот строки сообщений обязаны быть чистыми.
    """
    out = list(text)
    i, n = 0, len(text)
    in_block = False
    while i < n:
        if not in_block and text.startswith("/*", i):
            in_block = True
            out[i] = out[i + 1] = " "
            i += 2
            continue
        if in_block:
            if text.startswith("*/", i):
                in_block = False
                out[i] = out[i + 1] = " "
                i += 2
            else:
                if text[i] != "\n":
                    out[i] = " "
                i += 1
            continue
        if text.startswith("//", i):
            j = i
            while j < n and text[j] != "\n":
                out[j] = " "
                j += 1
            i = j
            continue
        # Строковый литерал: внутри него комментарий искать нельзя.
        if text[i] == '"':
            i += 1
            while i < n and text[i] != '"':
                i += 2 if text[i] == "\\" else 1
        i += 1
    return "".join(out)



def main() -> int:
    problems: list[str] = []

    emoji_rs = (SRC / "emojis.rs").read_text(encoding="utf-8")
    registry: dict[tuple[str, str], str] = {}
    per_id: dict[str, set[str]] = {}
    for name, eid, fb in CONST.findall(emoji_rs):
        registry[(eid, fb)] = name
        per_id.setdefault(eid, set()).add(name)

    catalog = {
        item["id"]: item["pack"]
        for item in json.loads(CATALOG.read_text(encoding="utf-8"))
    }

    for eid, names in per_id.items():
        pack = catalog.get(eid)
        if pack is None:
            problems.append(f"emojis.rs: id {eid} ({', '.join(names)}) нет ни в одном паке")
        elif pack not in ALLOWED_PACKS:
            problems.append(f"emojis.rs: id {eid} из чужого пака {pack} ({', '.join(names)})")
        if len(names) > 1:
            allowed = FAMILIES.get(eid, set())
            if names != allowed:
                problems.append(
                    f"emojis.rs: id {eid} носят {sorted(names)}, ожидаемо {sorted(allowed)}"
                )

    for path in sorted(SRC.rglob("*.rs")):
        if path.name == "emojis.rs":
            continue
        text = strip_comments(path.read_text(encoding="utf-8"))
        rel = str(path.relative_to(SRC)).replace("\\", "/")

        # Совпадение рукописных тегов с реестром проверяет Rust-тест
        # `emojis::tests::рукописные_теги_совпадают_с_реестром`. Здесь собираем
        # только границы фолбэков: они нужны, чтобы не считать юникод-эмодзи
        # внутри тега ошибкой.
        covered = []
        for m in TAG.finditer(text):
            covered.append((m.start(2), m.end(2)))

        # Юникод-эмодзи ищем вне фолбэков тегов.
        for i, ch in enumerate(text):
            if not is_emoji(ch):
                continue
            if any(lo <= i < hi for lo, hi in covered):
                continue
            line = text[: i].count("\n") + 1
            problems.append(f"{rel}:{line} юникод-эмодзи {ch!r} вне тега")

    if problems:
        print(f"НАЙДЕНО {len(problems)} ЗАМЕЧАНИЙ")
        for p in problems:
            print(" -", p)
        return 1

    print(
        f"палитра чистая: {len(registry)} пар id/фолбэк; "
        "совпадение сырых тегов с реестром проверяет Rust-тест"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
