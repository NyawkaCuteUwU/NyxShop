"""Инвентарь сырых <tg-emoji> тегов в исходниках.

Скрипт только читает: печатает, какие id и фолбэки стоят в коде и есть ли
несоответствия с реестром src/emojis.rs. Нужен потому, что сырые теги минуем
реестр: если id и фолбэк расходятся, клиент без пака рисует не тот значок.
"""
from __future__ import annotations

import collections
import pathlib
import re
import sys

sys.stdout.reconfigure(encoding="utf-8")

ROOT = pathlib.Path(__file__).resolve().parent.parent / "src"
TAG = re.compile(r"emoji-id=\\?\"(\d+)\\?\">(.*?)</tg-emoji>")

registry: dict[str, list[tuple[str, str]]] = collections.defaultdict(list)
emoji_rs = ROOT / "emojis.rs"
for name, eid, fb in re.findall(
    r'emoji!\((\w+),\s*"(\d+)",\s*"([^"]*)"\)',
    emoji_rs.read_text(encoding="utf-8"),
):
    registry[eid].append((name, fb))

by_pair: collections.Counter = collections.Counter()
by_file: collections.Counter = collections.Counter()
mismatched: list[str] = []

for path in sorted(ROOT.rglob("*.rs")):
    if path == emoji_rs:
        continue
    text = path.read_text(encoding="utf-8")
    for m in TAG.finditer(text):
        eid, fb = m.group(1), m.group(2)
        by_pair[(eid, fb)] += 1
        by_file[str(path.relative_to(ROOT))] += 1
        known = registry.get(eid, [])
        if known and all(fb != k_fb for _, k_fb in known):
            line = text[: m.start()].count("\n") + 1
            mismatched.append(
                f"{path.relative_to(ROOT)}:{line} id={eid} фолбэк={fb!r} "
                f"в реестре={[k[1] for k in known]}"
            )

print("сырых тегов:", sum(by_pair.values()))
print("id вне реестра:", [p[0] for p in by_pair if p[0] not in registry])
print("--- пары id/фолбэк ---")
for (eid, fb), n in by_pair.most_common():
    names = [k for k, _ in registry.get(eid, [])]
    print(f"{eid} {fb!r} x{n} -> {names}")
print("--- файлы ---")
for f, n in by_file.most_common():
    print(f"{n:>4} {f}")
print("--- фолбэки не из реестра ---")
for m in mismatched[:80]:
    print(m)
print("итого расхождений:", len(mismatched))
