#!/usr/bin/env python3
"""Generate and verify deterministic Blood fixed-ordinal tables for Win32 DLLs.

Reuses `tools/wine_exports.py` `.spec` and `db/win32_apis.tsv` parsing (zero
duplicated parser) to extract exact `(ordinal, symbol)` fixed-ordinal maps for:

  gdiplus.dll, oleaut32.dll, comctl32.dll, shlwapi.dll, shell32.dll,
  ole32.dll, uxtheme.dll, msi.dll, ws2_32.dll, user32.dll, gdi32.dll,
  advapi32.dll

Only binds ordinals for named exports that are already implemented in each
owning Blood `win32-*` package; never invents stub exports or binds
unimplemented ordinals.

Run with `python3 -B` so no `__pycache__/` directory is created:
  python3 -B tools/gen_blood_ordinals.py --write
  python3 -B tools/gen_blood_ordinals.py --check
"""

from __future__ import annotations

import argparse
from collections import defaultdict
import os
from pathlib import Path
import re
import subprocess
import sys

TOOLS_DIR = Path(__file__).resolve().parent
ROOT = TOOLS_DIR.parent
if str(TOOLS_DIR) not in sys.path:
    sys.path.insert(0, str(TOOLS_DIR))

import wine_exports as we  # noqa: E402

TARGET_DLLS: tuple[str, ...] = (
    "gdiplus.dll",
    "oleaut32.dll",
    "comctl32.dll",
    "shlwapi.dll",
    "shell32.dll",
    "ole32.dll",
    "uxtheme.dll",
    "msi.dll",
    "ws2_32.dll",
    "user32.dll",
    "gdi32.dll",
    "advapi32.dll",
)

REGEN_CMD = "python3 -B tools/gen_blood_ordinals.py --write"
MAX_MATCH_ARMS = 128


def resolve_wine_root(explicit: Path | None) -> Path:
    """Locate `third_party/wine-12` (supporting linked Git worktrees)."""
    if explicit is not None:
        if not (explicit / "dlls").is_dir():
            raise RuntimeError(f"Wine source root missing dlls/: {explicit}")
        return explicit
    local = ROOT / "third_party" / "wine-12"
    if (local / "dlls").is_dir():
        return local
    result = subprocess.run(
        ["git", "-C", str(ROOT), "rev-parse", "--path-format=absolute", "--git-common-dir"],
        capture_output=True,
        text=True,
        encoding="utf-8",
    )
    if result.returncode == 0:
        common = Path(result.stdout.strip()).resolve().parent / "third_party" / "wine-12"
        if (common / "dlls").is_dir():
            return common
    raise RuntimeError(
        "third_party/wine-12 not found (pass --wine PATH or populate via ./scripts/third_party.sh)"
    )


def spec_raw_symbol(spec_line: str) -> str:
    """Extract the declaration symbol token from a normalized `wine_exports.Export.spec`."""
    tokens = spec_line.split()
    idx = 2
    while idx < len(tokens) and tokens[idx].startswith("-"):
        idx += 1
    if idx >= len(tokens):
        raise RuntimeError(f"malformed normalized spec line: {spec_line!r}")
    return tokens[idx].split("(", 1)[0]


def extract_fixed_ordinals(
    wine: Path,
    catalog: dict[str, dict[object, list[we.Binding]]],
    dlls: tuple[str, ...] = TARGET_DLLS,
) -> dict[str, dict[str, list[tuple[int, str]]]]:
    """Return `dll -> symbol -> sorted [(ordinal, source)]` for fixed ordinals.

    `source` is `"wine+catalog"`, `"wine"`, or `"catalog"`.
    Public named fixed ordinals from Wine `.spec` are cross-checked against
    `db/win32_apis.tsv` (failing closed on any disagreement). Catalog-only
    `real`/`partial` named fixed ordinals are included only when Wine does not
    assign a different symbol or `-private` visibility to that slot.
    """
    result: dict[str, dict[str, list[tuple[int, str]]]] = {}
    for dll in dlls:
        stem = dll[:-4]
        spec_path = wine / "dlls" / stem / f"{stem}.spec"
        if not spec_path.is_file():
            raise RuntimeError(f"missing Wine spec: {spec_path}")
        entries = we.parse_spec(spec_path.read_text(encoding="utf-8"), f"dlls/{stem}/{stem}.spec")
        bindings = catalog.get(dll, {})

        wine_by_ord: dict[int, we.Export] = {}
        wine_public_by_ord: dict[int, str] = {}
        for entry in entries.values():
            if entry.ordinal is None:
                continue
            wine_by_ord[entry.ordinal] = entry
            if entry.name is not None and entry.visibility == "public":
                wine_public_by_ord[entry.ordinal] = entry.name

        by_symbol: dict[str, list[tuple[int, str]]] = defaultdict(list)
        for ordinal, symbol in sorted(wine_public_by_ord.items()):
            slot_named = sorted(
                {b.name for b in bindings.get(ordinal, ()) if not b.name.startswith("#")}
            )
            if slot_named and slot_named != [symbol]:
                raise RuntimeError(
                    f"{dll}!#{ordinal}: Wine spec declares {symbol!r} but catalog lists {slot_named!r}"
                )
            src = "wine+catalog" if slot_named else "wine"
            by_symbol[symbol].append((ordinal, src))

        for key, slot_bindings in sorted(
            ((k, v) for k, v in bindings.items() if isinstance(k, int)),
            key=lambda kv: kv[0],
        ):
            if key in wine_public_by_ord:
                continue
            wine_entry = wine_by_ord.get(key)
            if wine_entry is not None and wine_entry.visibility == "private":
                continue
            impl_names = sorted(
                {
                    b.name
                    for b in slot_bindings
                    if b.kind in {"real", "partial"} and not b.name.startswith("#")
                }
            )
            if len(impl_names) != 1:
                continue
            symbol = impl_names[0]
            if wine_entry is not None:
                raw = spec_raw_symbol(wine_entry.spec)
                if raw != symbol:
                    continue
            by_symbol[symbol].append((key, "catalog"))

        for symbol in by_symbol:
            by_symbol[symbol].sort(key=lambda pair: pair[0])
        result[dll] = dict(sorted(by_symbol.items()))
    return result


def parse_const_u64(text: str, name: str, rel: str) -> int:
    match = re.search(rf"^\s*(?:pub|priv)\s+const\s+{re.escape(name)}\s*:\s*u(?:32|64)\s*=\s*([0-9_]+)(?:u(?:32|64))?\s*$", text, re.M)
    if not match:
        raise RuntimeError(f"{rel}: missing constant {name}")
    return int(match.group(1).replace("_", ""))


def parse_str_array(text: str, name: str, rel: str) -> list[str]:
    match = re.search(
        rf"^\s*(?:pub|priv)\s+const\s+{re.escape(name)}\s*:\s*\[str;\s*(\d+)\]\s*=\s*\[(.*?)\n\]",
        text,
        re.M | re.S,
    )
    if not match:
        raise RuntimeError(f"{rel}: missing string array {name}")
    expected = int(match.group(1))
    # Strip trailing line comments so quoted strings inside comments are ignored.
    body_lines = [line.split("//", 1)[0] for line in match.group(2).splitlines()]
    items = re.findall(r'"([^"]+)"', "\n".join(body_lines))
    if len(items) != expected:
        raise RuntimeError(f"{rel}: {name} declared length {expected}, parsed {len(items)}")
    return items


def parse_fn_body(text: str, fn_name: str, rel: str) -> str:
    match = re.search(rf"^\s*(?:pub|priv)\s+fn\s+{re.escape(fn_name)}\s*\([^{{]*\{{", text, re.M)
    if not match:
        raise RuntimeError(f"{rel}: missing function {fn_name}")
    depth = 1
    pos = match.end()
    while pos < len(text) and depth > 0:
        ch = text[pos]
        if ch == "{":
            depth += 1
        elif ch == "}":
            depth -= 1
        pos += 1
    if depth != 0:
        raise RuntimeError(f"{rel}: unterminated function {fn_name}")
    return text[match.end() : pos - 1]


def parse_str_consts(text: str) -> dict[str, str]:
    return dict(
        re.findall(r'^\s*(?:pub|priv)\s+const\s+([A-Z0-9_]+)\s*:\s*str\s*=\s*"([^"]+)"\s*$', text, re.M)
    )


def parse_dll_selector_fn(text: str, fn_name: str, consts: dict[str, str], count: int, rel: str) -> list[str]:
    """Evaluate a simple `if id < N / == N / >= A && id <= B { return .Some(DLL) }` selector."""
    body = parse_fn_body(text, fn_name, rel)
    rules: list[tuple[str, int, int, str]] = []
    for line in body.splitlines():
        code = line.split("//", 1)[0].strip()
        if not code.startswith("if id "):
            continue
        m_lt = re.fullmatch(r"if id < (\d+)(?:u32)?\s*\{\s*return \.Some\((\w+)\)\s*\}", code)
        if m_lt:
            rules.append(("lt", int(m_lt.group(1)), 0, m_lt.group(2)))
            continue
        m_eq = re.fullmatch(r"if id == (\w+)\s*\{\s*return \.Some\((\w+)\)\s*\}", code)
        if m_eq:
            raw = m_eq.group(1).removesuffix("u32")
            val = int(raw) if raw.isdigit() else parse_const_u64(text, raw, rel)
            rules.append(("eq", val, 0, m_eq.group(2)))
            continue
        m_rng = re.fullmatch(
            r"if id >= (\d+)(?:u32)?\s*&&\s*id <= (\d+)(?:u32)?\s*\{\s*return \.Some\((\w+)\)\s*\}",
            code,
        )
        if m_rng:
            rules.append(("rng", int(m_rng.group(1)), int(m_rng.group(2)), m_rng.group(3)))
            continue
        raise RuntimeError(f"{rel}: unsupported selector clause in {fn_name}: {code!r}")

    out: list[str] = []
    for idx in range(count):
        matched: str | None = None
        for kind, lo, hi, dll_const in rules:
            if (kind == "lt" and idx < lo) or (kind == "eq" and idx == lo) or (kind == "rng" and lo <= idx <= hi):
                if dll_const not in consts:
                    raise RuntimeError(f"{rel}: unknown DLL constant {dll_const}")
                matched = consts[dll_const]
                break
        if matched is None:
            raise RuntimeError(f"{rel}: {fn_name} did not assign a DLL for id {idx}")
        out.append(matched)
    return out


def render_dense_table(
    *,
    namespace: str,
    origin_lines: tuple[str, ...],
    count_const: str,
    array_const: str,
    entries: list[tuple[int, str, str, int]],
    doc_summary: str,
) -> bytes:
    """Render a dense `[u16; N]` ordinal-by-index Blood module (`0u16` = unbound)."""
    bound = sum(1 for _, _, _, ordinal in entries if ordinal != 0)
    lines = [
        "// SPDX-License-Identifier: LGPL-2.1-or-later",
        *origin_lines,
        "// Generated by tools/gen_blood_ordinals.py; do not edit by hand.",
        f"// Regenerate with: {REGEN_CMD}",
        f"namespace {namespace}",
        "",
        f"/// {doc_summary}",
        f"pub const {count_const}: u64 = {bound}",
        "",
        f"/// Fixed PE32+ ordinal indexed by dispatch slot (`0u16` = no fixed ordinal).",
        f"priv const {array_const}: [u16; {len(entries)}] = [",
    ]
    for idx, dll, symbol, ordinal in entries:
        lines.append(f"    {ordinal}u16 // {idx}: {dll}!{symbol}")
    lines.append("]")
    lines.append("")
    return ("\n".join(lines)).encode("utf-8")


def render_sparse_match(
    *,
    namespace: str,
    origin_lines: tuple[str, ...],
    count_const: str,
    fn_name: str,
    id_type: str,
    entries: list[tuple[int, str, str, int]],
    doc_summary: str,
) -> bytes:
    """Render a sparse `pub fn` mapping `id -> Option<u16>` (splitting at `<= 128` arms)."""
    if len(entries) > MAX_MATCH_ARMS:
        raise RuntimeError(f"{namespace}.{fn_name}: {len(entries)} entries exceeds {MAX_MATCH_ARMS}-arm limit")
    lines = [
        "// SPDX-License-Identifier: LGPL-2.1-or-later",
        *origin_lines,
        "// Generated by tools/gen_blood_ordinals.py; do not edit by hand.",
        f"// Regenerate with: {REGEN_CMD}",
        f"namespace {namespace}",
        "",
        f"/// {doc_summary}",
        f"pub const {count_const}: u64 = {len(entries)}",
        "",
        "/// Return the verified fixed PE32+ ordinal for dispatch ID `id`, when bound.",
        f"pub fn {fn_name}(id: {id_type}) -> Option<u16> {{",
        "    match id {",
    ]
    for idx, dll, symbol, ordinal in entries:
        lines.append(f"        {idx}{id_type} => .Some({ordinal}u16) // {dll}!{symbol}")
    lines.extend([
        "        _ => .None",
        "    }",
        "}",
        "",
    ])
    return ("\n".join(lines)).encode("utf-8")


def single_ordinal(
    maps: dict[str, dict[str, list[tuple[int, str]]]],
    dll: str,
    symbol: str,
    *,
    wine_only: bool = True,
) -> int:
    candidates = maps.get(dll, {}).get(symbol, [])
    if wine_only:
        candidates = [(o, s) for o, s in candidates if s in {"wine", "wine+catalog"}]
    if not candidates:
        return 0
    if len(candidates) > 1:
        ords = [o for o, _ in candidates]
        raise RuntimeError(f"{dll}!{symbol}: expected at most 1 fixed ordinal, found {ords}")
    return candidates[0][0]


def check_unique_ordinals(entries: list[tuple[int, str, str, int]], label: str) -> None:
    seen: dict[tuple[str, int], tuple[int, str]] = {}
    for idx, dll, symbol, ordinal in entries:
        if ordinal == 0:
            continue
        key = (dll, ordinal)
        if key in seen:
            prev_idx, prev_sym = seen[key]
            raise RuntimeError(
                f"{label}: duplicate ordinal {dll}!#{ordinal} for slot {prev_idx} ({prev_sym}) and {idx} ({symbol})"
            )
        seen[key] = (idx, symbol)


def build_gdiplus(maps: dict[str, dict[str, list[tuple[int, str]]]]) -> tuple[str, bytes, dict[str, int]]:
    rel_dispatch = "blood/packages/win32-gdiplus/dispatch.blood"
    rel_lib = "blood/packages/win32-gdiplus/lib.blood"
    names = parse_str_array((ROOT / rel_dispatch).read_text(encoding="utf-8"), "GDIPLUS_EXPORT_NAMES", rel_dispatch)
    count = parse_const_u64((ROOT / rel_lib).read_text(encoding="utf-8"), "GDIPLUS_EXPORT_COUNT", rel_lib)
    if len(names) != count:
        raise RuntimeError(f"{rel_lib}: GDIPLUS_EXPORT_COUNT={count} != {len(names)}")
    entries = [(i, "gdiplus.dll", sym, single_ordinal(maps, "gdiplus.dll", sym)) for i, sym in enumerate(names)]
    check_unique_ordinals(entries, "win32-gdiplus")
    data = render_dense_table(
        namespace="win32_gdiplus",
        origin_lines=(
            "// Derived from Wine 12.0-rc2 dlls/gdiplus/gdiplus.spec (cross-checked with db/win32_apis.tsv).",
            "// Copyright (C) 2007 Google (Evan Stade) and the Wine project authors.",
        ),
        count_const="GDIPLUS_FIXED_ORDINAL_COUNT",
        array_const="GDIPLUS_ORDINALS_BY_INDEX",
        entries=entries,
        doc_summary="Number of implemented `gdiplus.dll` exports with a verified fixed ordinal.",
    )
    bound = sum(1 for _, _, _, o in entries if o != 0)
    return "blood/packages/win32-gdiplus/ordinals_data.blood", data, {"gdiplus.dll": bound}


def build_com_shell(maps: dict[str, dict[str, list[tuple[int, str]]]]) -> tuple[str, bytes, dict[str, int]]:
    rel_dispatch = "blood/packages/win32-com-shell/dispatch.blood"
    rel_lib = "blood/packages/win32-com-shell/lib.blood"
    dtext = (ROOT / rel_dispatch).read_text(encoding="utf-8")
    consts = {**parse_str_consts((ROOT / rel_lib).read_text(encoding="utf-8")), **parse_str_consts(dtext)}
    names = parse_str_array(dtext, "COM_SHELL_EXPORT_NAMES", rel_dispatch)
    dlls = parse_dll_selector_fn(dtext, "primary_dll_for_id", consts, len(names), rel_dispatch)
    owned = {"oleaut32.dll", "shlwapi.dll", "shell32.dll", "ole32.dll"}
    entries: list[tuple[int, str, str, int]] = []
    counts: dict[str, int] = {d: 0 for d in sorted(owned)}
    for i, (dll, sym) in enumerate(zip(dlls, names)):
        ordinal = single_ordinal(maps, dll, sym) if dll in owned else 0
        if ordinal != 0:
            counts[dll] += 1
        entries.append((i, dll, sym, ordinal))
    check_unique_ordinals(entries, "win32-com-shell")
    data = render_dense_table(
        namespace="win32_com_shell",
        origin_lines=(
            "// Derived from Wine 12.0-rc2 dlls/{oleaut32,shell32,shlwapi,ole32}/*.spec (cross-checked with db/win32_apis.tsv).",
            "// Copyright (C) 1993-2026 the Wine project authors; 1997 Marcus Meissner, 1998-2002 Juergen Schmied, 2003 Jon Griffiths.",
        ),
        count_const="COM_SHELL_FIXED_ORDINAL_COUNT",
        array_const="COM_SHELL_ORDINALS_BY_ID",
        entries=entries,
        doc_summary="Number of implemented `win32_com_shell` exports (`oleaut32`, `shell32`, `shlwapi`, `ole32`) with a verified fixed ordinal.",
    )
    return "blood/packages/win32-com-shell/ordinals_data.blood", data, counts


def build_msi(maps: dict[str, dict[str, list[tuple[int, str]]]]) -> tuple[str, bytes, dict[str, int]]:
    rel_dispatch = "blood/packages/win32-msi/dispatch.blood"
    dtext = (ROOT / rel_dispatch).read_text(encoding="utf-8")
    names = parse_str_array(dtext, "MSI_EXPORT_NAMES", rel_dispatch)
    entries = [(i, "msi.dll", sym, single_ordinal(maps, "msi.dll", sym)) for i, sym in enumerate(names)]
    check_unique_ordinals(entries, "win32-msi")
    data = render_dense_table(
        namespace="win32_msi",
        origin_lines=(
            "// Derived from Wine 12.0-rc2 dlls/msi/msi.spec (cross-checked with db/win32_apis.tsv).",
            "// Copyright (C) 2002-2005 Mike McCormack for CodeWeavers and the Wine project authors.",
        ),
        count_const="MSI_FIXED_ORDINAL_COUNT",
        array_const="MSI_ORDINALS_BY_INDEX",
        entries=entries,
        doc_summary="Number of implemented `msi.dll` exports with a verified fixed ordinal.",
    )
    bound = sum(1 for _, _, _, o in entries if o != 0)
    return "blood/packages/win32-msi/ordinals_data.blood", data, {"msi.dll": bound}


def build_user_gdi_advapi(maps: dict[str, dict[str, list[tuple[int, str]]]]) -> tuple[str, bytes, dict[str, int]]:
    rel_dispatch = "blood/packages/win32-user-gdi-advapi/dispatch.blood"
    rel_boot = "blood/packages/win32-user-gdi-advapi/ext_boot.blood"
    dtext = (ROOT / rel_dispatch).read_text(encoding="utf-8")
    btext = (ROOT / rel_boot).read_text(encoding="utf-8")
    consts = {**parse_str_consts(dtext), **parse_str_consts(btext)}
    id_consts = {
        name: int(val.replace("_", ""))
        for name, val in re.findall(
            r"^\s*(?:pub|priv)\s+const\s+(EXPORT_[A-Z0-9_]+|BOOT_EXPORT_BASE)\s*:\s*u32\s*=\s*([0-9_]+)(?:u32)?\s*$",
            dtext + "\n" + btext,
            re.M,
        )
    }
    boot_base = id_consts["BOOT_EXPORT_BASE"]
    boot_count = parse_const_u64(btext, "BOOT_EXPORT_COUNT", rel_boot)

    by_id: dict[int, tuple[str, str]] = {}
    for const_name, dll_const, sym in re.findall(
        r"(\bEXPORT_[A-Z0-9_]+)\s*=>\s*\.Some\(ExportEntry\s*\{\s*id,\s*dll:\s*(DLL_\w+),\s*symbol:\s*\"([^\"]+)\"\s*\}\)",
        dtext,
    ):
        by_id[id_consts[const_name]] = (consts[dll_const], sym)
    boot_body = parse_fn_body(btext, "boot_export_spec", rel_boot)
    for raw_idx, dll_const, sym in re.findall(
        r"(\d+)u64\s*=>\s*\.Some\(\s*\(\s*(DLL_\w+)\s*,\s*\"([^\"]+)\"\s*\)\s*\)",
        boot_body,
    ):
        by_id[boot_base + int(raw_idx)] = (consts[dll_const], sym)

    expected_total = boot_base + boot_count
    if len(by_id) != expected_total:
        raise RuntimeError(f"{rel_dispatch}: parsed {len(by_id)} exports, expected {expected_total}")

    owned = ("user32.dll", "gdi32.dll", "advapi32.dll")
    entries: list[tuple[int, str, str, int]] = []
    counts = {d: 0 for d in owned}
    for idx in sorted(by_id):
        dll, sym = by_id[idx]
        if dll not in owned:
            continue
        ordinal = single_ordinal(maps, dll, sym)
        if ordinal != 0:
            entries.append((idx, dll, sym, ordinal))
            counts[dll] += 1
    check_unique_ordinals(entries, "win32-user-gdi-advapi")
    data = render_sparse_match(
        namespace="win32_user_gdi_advapi",
        origin_lines=(
            "// Derived from Wine 12.0-rc2 dlls/{user32,gdi32,advapi32}/*.spec (cross-checked with db/win32_apis.tsv).",
            "// Copyright (C) 1993-2026 the Wine project authors.",
        ),
        count_const="UGA_FIXED_ORDINAL_COUNT",
        fn_name="ordinal_for_id",
        id_type="u32",
        entries=entries,
        doc_summary="Number of implemented `win32_user_gdi_advapi` exports (`user32`, `gdi32`, `advapi32`) with a verified fixed ordinal.",
    )
    return "blood/packages/win32-user-gdi-advapi/ordinals_data.blood", data, counts


def verify_shell_misc(maps: dict[str, dict[str, list[tuple[int, str]]]]) -> dict[str, int]:
    rel_dispatch = "blood/packages/win32-shell-misc/dispatch.blood"
    rel_lib = "blood/packages/win32-shell-misc/lib.blood"
    dtext = (ROOT / rel_dispatch).read_text(encoding="utf-8")
    consts = {**parse_str_consts((ROOT / rel_lib).read_text(encoding="utf-8")), **parse_str_consts(dtext)}
    names = parse_str_array(dtext, "EXPORT_NAMES", rel_dispatch)
    dlls = parse_dll_selector_fn(dtext, "dll_for_export_id", consts, len(names), rel_dispatch)
    u32_consts = {
        k: int(v.replace("_", ""))
        for k, v in re.findall(r"^\s*(?:pub|priv)\s+const\s+([A-Z0-9_]+)\s*:\s*u32\s*=\s*([0-9_]+)\s*$", dtext, re.M)
    }
    u16_consts = {
        k: int(v.replace("_", ""))
        for k, v in re.findall(r"^\s*(?:pub|priv)\s+const\s+([A-Z0-9_]+)\s*:\s*u16\s*=\s*([0-9_]+)\s*$", dtext, re.M)
    }
    ord_body = parse_fn_body(dtext, "ordinal_for_export_id", rel_dispatch)
    bound: dict[int, int] = {}
    for exp_c, ord_c in re.findall(r"\b(EXP_[A-Z0-9_]+)\s*=>\s*\.Some\((ORD_[A-Z0-9_]+)\)", ord_body):
        bound[u32_consts[exp_c]] = u16_consts[ord_c]
    only_body = parse_fn_body(dtext, "is_ordinal_only_export", rel_dispatch)
    ordinal_only = {u32_consts[c] for c in re.findall(r"\bEXP_[A-Z0-9_]+\b", only_body)}

    counts = {"comctl32.dll": 0, "uxtheme.dll": 0}
    for i, (dll, sym) in enumerate(zip(dlls, names)):
        if dll not in counts:
            continue
        if i in ordinal_only:
            continue
        expected = single_ordinal(maps, dll, sym, wine_only=False)
        actual = bound.get(i, 0)
        if expected != actual:
            raise RuntimeError(
                f"{rel_dispatch}: {dll}!{sym} (id {i}) has ordinal {actual}, expected {expected}"
            )
        if actual != 0:
            counts[dll] += 1
    return counts


def verify_ws2(maps: dict[str, dict[str, list[tuple[int, str]]]]) -> dict[str, int]:
    rel_dispatch = "blood/packages/win32-ws2/dispatch.blood"
    dtext = (ROOT / rel_dispatch).read_text(encoding="utf-8")
    enum_to_name = dict(
        re.findall(r"\.(\w+)\s*=>\s*\"([^\"]+)\"", parse_fn_body(dtext, "Ws2Export.name", rel_dispatch))
    )
    bound: dict[str, set[int]] = defaultdict(set)
    for variant, raw_ord in re.findall(
        r"\.(\w+)\s*=>\s*\.Some\((\d+)u16\)", parse_fn_body(dtext, "Ws2Export.ordinal", rel_dispatch)
    ):
        bound[enum_to_name[variant]].add(int(raw_ord))
    entry_body = parse_fn_body(dtext, "export_entry", rel_dispatch)
    for sym, raw_ord in re.findall(r"=>\s*\(\"([^\"]+)\",\s*\.Some\((\d+)u16\)\)", entry_body):
        bound[sym].add(int(raw_ord))
    direct_names = set(enum_to_name.values()) - {
        "WSARecvMsg",
        "AcceptEx",
        "ConnectEx",
        "GetAcceptExSockaddrs",
        "TransmitFile",
    }
    direct_names.update(re.findall(r"=>\s*\(\"([^\"]+)\",", entry_body))

    reg_body = "\n".join(
        line.split("//", 1)[0]
        for line in parse_fn_body(dtext, "register_all_exports", rel_dispatch).splitlines()
    )
    if re.search(
        r"let\s+(\w+)\s*=\s*export_ordinals_for_id\(id\)\s*for\s+(\w+)\s+in\s+\1\s*\{\s*reg\.register_export\(DLL_NAME,\s*\.Ordinal\(\2\),\s*\.FnPtr\(va\)\)\s*\}",
        reg_body,
        re.S,
    ):
        int_consts = {
            k: int(v.replace("_", ""))
            for k, v in re.findall(
                r"^\s*(?:pub|priv)\s+const\s+([A-Z0-9_]+)\s*:\s*u(?:16|32|64)\s*=\s*([0-9_]+)(?:u(?:16|32|64))?(?:\s*//.*)?$",
                dtext,
                re.M,
            )
        }
        id_to_name: dict[int, str] = {
            int(raw_id): enum_to_name[variant]
            for raw_id, variant in re.findall(
                r"(\d+)u32\s*=>\s*\.Some\(\.(\w+)\)",
                parse_fn_body(dtext, "legacy_export_from_id", rel_dispatch),
            )
        }
        for raw_id, sym in re.findall(r"(\d+)u32\s*=>\s*\(\"([^\"]+)\",", entry_body):
            id_to_name[int(raw_id)] = sym

        def resolve_int(tok: str) -> int:
            raw = re.sub(r"u(?:16|32|64)$", "", tok).replace("_", "")
            if raw.isdigit():
                return int(raw)
            if tok not in int_consts:
                raise RuntimeError(f"{rel_dispatch}: unknown integer constant {tok}")
            return int_consts[tok]

        ords_for_id_body = "\n".join(
            line.split("//", 1)[0]
            for line in parse_fn_body(dtext, "export_ordinals_for_id", rel_dispatch).splitlines()
        )
        for id_tok, ord_tok in re.findall(
            r"\bif\s+id\s*==\s*(\w+)\s*\{\s*out\.push\((\w+)\)\s*\}",
            ords_for_id_body,
            re.S,
        ):
            slot_id = resolve_int(id_tok)
            if slot_id not in id_to_name:
                raise RuntimeError(
                    f"{rel_dispatch}: export_ordinals_for_id references unknown slot {slot_id}"
                )
            sym = id_to_name[slot_id]
            if sym in direct_names:
                bound[sym].add(resolve_int(ord_tok))

    total = 0
    for sym in sorted(direct_names):
        expected = {o for o, _ in maps["ws2_32.dll"].get(sym, [])}
        actual = bound.get(sym, set())
        if expected != actual:
            raise RuntimeError(
                f"{rel_dispatch}: ws2_32.dll!{sym} has ordinals {sorted(actual)}, expected {sorted(expected)}"
            )
        total += len(actual)
    return {"ws2_32.dll": total}


def dump_tsv(maps: dict[str, dict[str, list[tuple[int, str]]]]) -> None:
    print("dll\tordinal\tsymbol\tsource")
    for dll in TARGET_DLLS:
        rows = sorted(
            (ordinal, symbol, source)
            for symbol, pairs in maps[dll].items()
            for ordinal, source in pairs
        )
        for ordinal, symbol, source in rows:
            print(f"{dll}\t{ordinal}\t{symbol}\t{source}")


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--write", action="store_true", help="Write generated ordinals_data.blood files (default)")
    mode.add_argument("--check", action="store_true", help="Verify generated files and existing bindings are up to date")
    mode.add_argument("--dump-tsv", action="store_true", help="Print extracted (dll, ordinal, symbol, source) TSV")
    parser.add_argument("--wine", type=Path, default=None, help="Local Wine source root (default: third_party/wine-12)")
    parser.add_argument("--catalog", type=Path, default=ROOT / "db" / "win32_apis.tsv",
                        help="Win32 catalog (default: db/win32_apis.tsv)")
    args = parser.parse_args(argv)

    try:
        wine = resolve_wine_root(args.wine)
        catalog = we.read_catalog(args.catalog, TARGET_DLLS)
        maps = extract_fixed_ordinals(wine, catalog, TARGET_DLLS)
        if args.dump_tsv:
            dump_tsv(maps)
            return 0

        outputs = [
            build_gdiplus(maps),
            build_com_shell(maps),
            build_msi(maps),
            build_user_gdi_advapi(maps),
        ]
        mismatches = 0
        for rel_path, rendered, counts in outputs:
            out_path = ROOT / rel_path
            summary = ", ".join(f"{dll}={n}" for dll, n in sorted(counts.items()))
            if args.check:
                if not out_path.is_file():
                    print(f"error: {rel_path} missing (run {REGEN_CMD})", file=sys.stderr)
                    mismatches += 1
                    continue
                if out_path.read_bytes() != rendered:
                    print(f"error: {rel_path} out of date (run {REGEN_CMD})", file=sys.stderr)
                    mismatches += 1
                    continue
                print(f"ok: {rel_path} ({summary})")
            else:
                tmp_path = out_path.with_suffix(out_path.suffix + ".tmp")
                tmp_path.write_bytes(rendered)
                os.replace(tmp_path, out_path)
                print(f"wrote: {rel_path} ({summary})")

        sm_counts = verify_shell_misc(maps)
        ws2_counts = verify_ws2(maps)
        print("verified: blood/packages/win32-shell-misc/dispatch.blood ("
              + ", ".join(f"{dll}={n}" for dll, n in sorted(sm_counts.items())) + ")")
        print("verified: blood/packages/win32-ws2/dispatch.blood ("
              + ", ".join(f"{dll}={n}" for dll, n in sorted(ws2_counts.items())) + ")")
        return 1 if mismatches else 0
    except (RuntimeError, ValueError, OSError) as exc:
        print(f"error: {exc}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
