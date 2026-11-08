"""Генератор реестра кастомных эмодзи NyxShop.

Читает пакеты из SkillsByNyawka (Other/EmojiPacks/*.txt), собирает каталог
id -> (имя, описание) и генерирует src/emojis.rs: одна константа на смысл,
у каждой — id кастомного эмодзи и unicode-фолбэк.

Зачем фолбэк: Telegram отклоняет `<tg-emoji>` без эмодзи внутри
(ENTITY_TEXT_INVALID) — внутри тега должен стоять один символ-эмодзи. Когда пакет
известен клиенту, показывается кастомная иконка, фолбэк не виден.

Подбор идёт по ТОЧНОМУ имени записи в паке: описание для людей, имя — для кода.
Ручной выбор: векторные иконки, подобранные раньше, зашиты ids (у них в паке
имен нет).

Запуск:
    python tools/emoji_codegen.py          # пересобрать реестр
"""

from __future__ import annotations

import collections
import io
import json
import re
import sys
from pathlib import Path

sys.stdout = io.TextIOWrapper(sys.stdout.buffer, encoding="utf-8", errors="replace")

SKILLS = Path(r"D:/SkillsByNyawka v0.0.1 first release/Other/EmojiPacks")
CRATE = Path(__file__).resolve().parent.parent
CATALOG_OUT = CRATE / "tools" / "emoji_catalog.json"
RUST_OUT = CRATE / "src" / "emojis.rs"

VEC = "VectorIcons_Pack"
AYAN = "ayanamirei_emoji_Pack"

# concept -> (пак, запись, фолбэк, человеческое имя)
# Запись — точное имя из пака, либо id для векторных иконок (у них имён нет).
CONCEPTS: list[tuple[str, str, str, str, str]] = [
    # --- разделы ------------------------------------------------------
    ("CATALOG", VEC, "5258056717912000584", "🛒", "Каталог"),
    ("HITS", VEC, "5222148368955877900", "🔥", "Хиты"),
    ("SEARCH", VEC, "5258212320282168974", "🔍", "Поиск"),
    ("ORDERS", VEC, "5343636681473935403", "📦", "Мои заказы"),
    ("ADMIN_ORDERS", VEC, "5343636681473935403", "🧾", "Заказы в админке"),
    ("PRODUCT", VEC, "5246863809800318186", "🏷️", "Товар"),
    ("ADMIN_PRODUCTS", VEC, "5246863809800318186", "📦", "Товары в админке"),
    ("ADMIN_CATEGORIES", VEC, "5465542769755826716", "🗂️", "Категории"),
    ("BALANCE", VEC, "5431374840332302296", "💰", "Баланс"),
    ("TRANSACTIONS", VEC, "5431374840332302296", "🧾", "История операций"),
    ("PROFILE", VEC, "5454206993852029667", "👤", "Профиль"),
    ("USER", VEC, "5264892613630111886", "👤", "Пользователь"),
    ("SUPPORT", VEC, "5258396243666681152", "💬", "Поддержка"),
    ("EXECUTORS", VEC, "5364052602357044385", "🕵️", "Исполнители"),
    ("ADMIN_ARBITRATION", VEC, "5454172148782359440", "⚖️", "Арбитраж"),
    ("RULES", VEC, "5258387666616994756", "📋", "Правила"),
    ("FILE", VEC, "5258387666616994756", "📄", "Файл"),
    ("PRIVACY", VEC, "5391118489824015979", "🔒", "Конфиденциальность"),
    ("SHIELD", VEC, "5391118489824015979", "🛡️", "Гарантия"),
    ("SETTINGS", VEC, "5258023599419171861", "⚙️", "Настройки"),
    ("ADMIN_SETTINGS", VEC, "5258023599419171861", "🛠️", "Настройки админа"),
    ("EDIT", VEC, "5258023599419171861", "✏️", "Изменить"),
    ("STATS", VEC, "5301096984617166561", "📊", "Статистика"),
    ("ADMIN_STATS", VEC, "5301096984617166561", "📈", "Сводка админа"),
    ("ADMIN_RECONCILE", VEC, "5222241728659988366", "🧮", "Сверка"),
    ("AUDIT", VEC, "5258274739041883702", "📜", "Журнал изменений"),
    ("NOTIFY", VEC, "5386521874089914548", "🔔", "Уведомления"),
    ("MUTE", VEC, "5278619986238122736", "🔕", "Подписка снята"),
    ("MEGAPHONE", VEC, "5258039825805624495", "💡", "Объявление"),
    ("INFO", VEC, "5220046725493828505", "ℹ️", "Информация"),
    ("QUESTION", VEC, "5220053623211305785", "❓", "Вопрос"),
    ("SMILE", VEC, "5220070652756635426", "🙂", "Пусто"),
    # --- статусы ------------------------------------------------------
    ("SUCCESS", VEC, "5397730656400714154", "✅", "Успех"),
    ("PAID", VEC, "5276489300207217985", "💳", "Оплачено"),
    ("CHECK", VEC, "5219899949281453881", "✔️", "Подтвердить"),
    ("DONE", VEC, "5454310635707853545", "🏁", "Готово"),
    ("PARTY", VEC, "5377377257356537351", "🎉", "Праздник"),
    ("IN_STOCK", VEC, "5283232570660634549", "🟢", "В наличии"),
    ("OUT_OF_STOCK", VEC, "5246942081284320100", "⛔", "Нет в наличии"),
    ("CLOSE", VEC, "5339286072876614251", "✖️", "Закрыть"),
    # «Нет/отказ» — табличка OFF (выключено), «удалить» — мина: разрушение без
    # возврата. Раньше стояло наоборот, и «Отменить» выглядело как взрывоопасный
    # объект, а удаление — как выключатель.
    ("DELETE", VEC, "5454232969814238500", "🗑️", "Удалить"),
    ("CROSS", VEC, "5258217809250372293", "🚫", "Отказать"),
    ("NOENTRY", VEC, "5341684837881235158", "⛔", "Заблокирован"),
    ("ALERT", VEC, "5220197908342648622", "⚠️", "Внимание"),
    ("ERROR", VEC, "5220197908342648622", "❗", "Ошибка"),
    ("HOURGLASS", VEC, "5258024802010026053", "⏳", "Ожидание"),
    ("ROCKET", VEC, "5258113901106580375", "🎈", "Запуск"),
    ("LIGHTNING", VEC, "5219943216781995020", "⚡", "Быстро"),
    ("STAR", VEC, "5257987903945986017", "⭐", "Рейтинг"),
    ("DOT", VEC, "5454360341364363439", "⚫", "Точка списка"),
    # --- деньги -------------------------------------------------------
    ("PRICE", VEC, "5258450231405595367", "💵", "Цена"),
    ("PAY", VEC, "5258450231405595367", "💳", "Оплата"),
    ("DEPOSIT", VEC, "5246794802560774143", "⬆️", "Пополнение"),
    # Вывод — валютные значки со стрелками по кругу; возврат — стрелки перевода.
    # Кольцо загрузки для «возврата» читалось как «идёт процесс», а не как деньги назад.
    ("WITHDRAW", VEC, "5258421738592553935", "💸", "Вывод"),
    ("ADMIN_WITHDRAWALS", VEC, "5258421738592553935", "🏦", "Заявки на вывод"),
    ("REFUND", VEC, "5453969572354878595", "↩️", "Возврат"),
    ("GIFT", VEC, "5391034312759980875", "🎁", "Подарок"),
    ("ADMIN_PROMOS", VEC, "5391034312759980875", "🎟️", "Промокоды"),
    # --- действия -----------------------------------------------------
    ("PLUS", VEC, "5294524383279198295", "✨", "Создать"),
    ("REPEAT", VEC, "5454386656628991407", "🔄", "Повторить"),
    ("COPY", VEC, "5247213725080890199", "📑", "Скопировать"),
    ("ARROW", VEC, "5364174510708764528", "➡️", "Далее"),
    ("BACK", VEC, "5452051336881271172", "⬅️", "Назад"),
    ("ADMIN_UPLOAD", VEC, "5453976908159016299", "📎", "Загрузить файл"),
    ("KEY", VEC, "5454249887690415056", "🔑", "Ключ"),
    ("CODE", VEC, "5452002073606384268", "🔢", "Код"),
    ("PHONE", VEC, "5454409660473827001", "📞", "Номер"),
    ("TELEGRAM", VEC, "5217890643321300022", "✈️", "Telegram"),
    ("GREET", AYAN, "gm_greeting", "👋", "Приветствие"),

]



def parse_pack(path: Path) -> list[tuple[str, str, str]]:
    """Возвращает список (имя, id, описание). Поддерживает оба формата паков."""
    entries: list[tuple[str, str, str]] = []
    try:
        text = path.read_text(encoding="utf-8", errors="replace")
    except OSError:
        return entries

    for raw in text.splitlines():
        line = raw.strip()
        if not line or line.startswith(("ПАК:", "Скриншоты", "Всего")):
            continue

        # Формат 1: "name" "id" -- описание
        m = re.match(r'^"([^"]+)"\s+"(\d+)"\s+--\s+(.*)$', line)
        if m:
            entries.append((m.group(1), m.group(2), m.group(3).strip()))
            continue

        # Формат 2: описание -- "id"  (Vector Icons, имён нет)
        m = re.match(r'^(.*?)\s+--\s+"(\d+)"\s*$', line)
        if m:
            desc = m.group(1).strip()
            name = re.sub(r"[^a-zA-Z0-9]+", "_", desc.split()[0] if desc else "emoji")
            entries.append((name.strip("_").lower(), m.group(2), desc))

    return entries


def build_catalog() -> list[dict]:
    catalog: list[dict] = []
    seen: set[str] = set()
    for path in sorted(SKILLS.glob("*.txt")):
        for name, eid, desc in parse_pack(path):
            if eid in seen:
                continue
            seen.add(eid)
            catalog.append({"id": eid, "name": name, "desc": desc, "pack": path.stem})
    return catalog


def main() -> int:
    if not SKILLS.exists():
        print(f"нет паков: {SKILLS}")
        return 1

    # фолбэк внутри тега обязан быть эмодзи: пустой или один VS16 Telegram
    # считает текстом и отвечает ENTITY_TEXT_INVALID на всё сообщение
    for const, _pack, _entry, fallback, _title in CONCEPTS:
        if fallback.replace("️", "").replace("‍", "") == "":
            raise SystemExit(
                f"CONST {const}: фолбэк пустой — Telegram отклонит тег с ENTITY_TEXT_INVALID"
            )

    catalog = build_catalog()
    CATALOG_OUT.parent.mkdir(parents=True, exist_ok=True)
    CATALOG_OUT.write_text(
        json.dumps(catalog, ensure_ascii=False, indent=1), encoding="utf-8", newline="\n"
    )

    by_pack_name = {(item["pack"], item["name"]): item for item in catalog}
    by_id = {item["id"]: item for item in catalog}

    chosen: dict[str, dict] = {}
    missing: list[str] = []
    used: set[str] = set()
    for const, pack, entry, fallback, title in CONCEPTS:
        item = None
        for candidate in entry.split("|"):
            found = by_pack_name.get((pack, candidate))
            if found is None and candidate.isdigit():
                found = by_id.get(candidate)
            if found is None:
                continue
            # один и тот же значок может служить нескольким концептам
            # («закрыть», «ошибка», «отмена»): стиль важнее уникальности.
            item = found
            break
        if item is None:
            missing.append(f"{const} ({pack}/{entry})")
            continue
        used.add(item["id"])
        chosen[const] = {
            "id": item["id"],
            "fallback": fallback,
            "title": title,
            "pack": item["pack"],
            "desc": item["desc"][:90],
        }

    if missing:
        print("НЕ НАЙДЕНО:")
        for item in missing:
            print("  -", item)

    # Одна картинка на два смысла — тот самый дефект, который искало ревью.
    # Внутри одной семьи (списание и списание админа, цена и оплата) это
    # осознанное повторение, вне семьи — ошибка подбора.
    by_id_used: dict[str, list[str]] = {}
    for const, item in chosen.items():
        by_id_used.setdefault(item["id"], []).append(const)
    for eid, consts in by_id_used.items():
        if len(consts) > 1:
            print(f"ПОВТОР id {eid}: {', '.join(consts)}")

    # Пара id+фолбэк должна быть уникальной: по ней tools/sync_raw_tags.py
    # находит константу для сырых тегов в коде.
    pairs = collections.Counter((item["id"], item["fallback"]) for item in chosen.values())
    for (eid, fb), n in pairs.items():
        if n > 1:
            print(f"НЕОДНОЗНАЧНАЯ ПАРА {eid} {fb!r}: встречается {n} раз")

    print(f"каталог: {len(catalog)} эмодзи, реестр: {len(chosen)}/{len(CONCEPTS)} констант")

    lines = [
        "// Кастомные эмодзи NyxShop.",
        "//",
        "// Файл сгенерирован: tools/emoji_codegen.py. Руками id не правим —",
        "// после правки пака перегенерировать, иначе реестр разъедется с манифестами.",
        "//",
        "// У каждой константы id кастомного эмодзи и unicode-фолбэк. Фолбэк обязателен:",
        "// Telegram отклоняет <tg-emoji> без эмодзи внутри (ENTITY_TEXT_INVALID).",
        "// Если пакет известен клиенту — рисуется кастомная иконка, фолбэк не виден.",
        "//",
        "// Реестр — вся палитра бота. Правило: служебные значки только из",
        "// VectorIcons (один плоский стиль), маскот — из Ayanami Rei, логотипы",
        "// платежей — только на экранах оплаты. Один смысл = один значок;",
        "// повтор внутри семьи (цена/оплата, ошибка/внимание) осознанный.",
        "#![allow(dead_code)]",
        "",
        "/// Значок интерфейса: id кастомного эмодзи и запасной символ.",
        "#[derive(Clone, Copy, Debug)]",
        "pub struct Emoji {",
        "    pub id: &'static str,",
        "    pub fallback: &'static str,",
        "}",
        "",
        "macro_rules! emoji {",
        "    ($name:ident, $id:literal, $fallback:literal) => {",
        "        pub const $name: Emoji = Emoji { id: $id, fallback: $fallback };",
        "    };",
        "}",
        "",
        "/// Кастомный эмодзи в тексте сообщения.",
        "///",
        "/// Фолбэк внутри тега — обязательный: без эмодзи Telegram отвечает",
        "/// ENTITY_TEXT_INVALID и не отправляет сообщение вовсе.",
        "pub fn ce(icon: &Emoji) -> String {",
        "    format!(",
        "        \"<tg-emoji emoji-id=\\\"{}\\\">{}</tg-emoji>\",",
        "        icon.id, icon.fallback",
        "    )",
        "}",
        "",
    ]

    for const, pack, entry, fallback, title in CONCEPTS:
        item = chosen.get(const)
        if item is None:
            continue
        lines.append(f"// {title}")
        lines.append(f'emoji!({const}, "{item["id"]}", "{item["fallback"]}");')
        lines.append("")

    RUST_OUT.write_text("\n".join(lines), encoding="utf-8", newline="\n")
    print(f"реестр -> {RUST_OUT}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
