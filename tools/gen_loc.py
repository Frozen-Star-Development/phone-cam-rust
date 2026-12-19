# -*- coding: utf-8 -*-
"""Генератор common/src/loc.rs из Loc.cs (единственный источник строк).

Запуск из корня PhoneCamRust:  python tools/gen_loc.py
Читает Loc.cs (корень репо), пишет common/src/loc.rs.
Файл loc.rs не править вручную — только через этот генератор.
"""
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SRC = ROOT / "Loc.cs"
OUT = ROOT / "common" / "src" / "loc.rs"

txt = SRC.read_text(encoding="utf-8")

# --- коды языков ---
m = re.search(r'Codes\s*=\s*\{([^}]*)\}', txt)
codes = re.findall(r'"([a-z]{2})"', m.group(1))

# --- отображаемые имена ---
names_block = re.search(r'_names\s*=\s*new Dictionary<string, string>\s*\{(.*?)\};', txt, re.S).group(1)
names = dict(re.findall(r'\{\s*"([a-z]{2})"\s*,\s*"((?:[^"\\]|\\.)*)"\s*\}', names_block))

# --- таблицы перевода ---
tables = {}
for lang, body in re.findall(
    r'Add\("([a-z]{2})"\s*,\s*new Dictionary<string, string>\s*\{(.*?)\}\s*\);',
    txt, re.S,
):
    pairs = re.findall(r'\{\s*"([^"]+)"\s*,\s*"((?:[^"\\]|\\.)*)"\s*\}', body)
    tables[lang] = pairs

# --- проверки ---
if len(codes) != 10:
    sys.exit(f"ожидалось 10 языков, найдено {len(codes)}")
for c in codes:
    if c not in tables:
        sys.exit(f"нет таблицы для языка {c}")
    if c not in names:
        sys.exit(f"нет имени для языка {c}")
    keys = [k for k, _ in tables[c]]
    if len(keys) != len(set(keys)):
        sys.exit(f"дубли ключей в таблице {c}")
n_en = len(tables["en"])
for c in codes:
    if len(tables[c]) != n_en:
        sys.exit(f"таблица {c}: {len(tables[c])} ключей, ожидалось {n_en}")

def rust_str(s: str) -> str:
    # C#-экранки \n, \" совпадают с Rust; контрольные символы не ожидались
    assert '"' not in s, f"неожидальная кавычка в строке: {s!r}"
    return s

out = []
out.append("// AUTO-GENERATED из Loc.cs (tools/gen_loc.py) — не править вручную; источник: ../../Loc.cs")
out.append("// Таблицы перевода: 10 языков, плейсхолдеры вида {0}, {1}.")
out.append("")
out.append(f"pub const CODES: [&str; {len(codes)}] = [" + ", ".join(f'"{c}"' for c in codes) + "];")
out.append("")
out.append("pub fn display_name(code: &str) -> &'static str {")
out.append("    match code {")
for c in codes:
    out.append(f'        "{c}" => "{names[c]}",')
out.append('        _ => "English",')
out.append("    }")
out.append("}")
out.append("")
for c in codes:
    up = c.upper()
    out.append(f"static {up}: [(&str, &str); {len(tables[c])}] = [")
    for k, v in tables[c]:
        out.append(f'    ("{k}", "{rust_str(v)}"),')
    out.append("];")
    out.append("")
out.append("fn table(code: &str) -> &'static [(&'static str, &'static str)] {")
out.append("    match code {")
for c in codes:
    out.append(f'        "{c}" => &{c.upper()},')
out.append("        _ => &EN,")
out.append("    }")
out.append("}")
out.append("")
out.append("""/// Перевод строки: таблица языка, затем EN, затем сам ключ как есть.
pub fn t(lang: &str, key: &str) -> String {
    for &(k, s) in table(lang) {
        if k == key {
            return s.to_string();
        }
    }
    for &(k, s) in &EN {
        if k == key {
            return s.to_string();
        }
    }
    key.to_string()
}

/// Перевод с подстановкой аргументов в плейсхолдеры вида {0}, {1}, ...
pub fn f(lang: &str, key: &str, args: &[&str]) -> String {
    let mut s = t(lang, key);
    for (i, a) in args.iter().enumerate() {
        let ph = format!("{{{}}}", i);
        s = s.replace(&ph, a);
    }
    s
}
""")

OUT.write_text("\n".join(out) + "\n", encoding="utf-8", newline="\n")
print(f"OK: {len(codes)} языков x {n_en} ключей -> {OUT.relative_to(ROOT)}")