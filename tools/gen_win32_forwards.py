#!/usr/bin/env python3
"""Extract pure versioned DLL forwarder entries into blood/data/versioned_forwards.tsv.

Parses the versioned wrapper modules in ``crates/win32-rt/src/misc/``, resolves
each exported symbol's target expression to a canonical Rust item path (without
guessing across version-specialized generic instantiations or local adapters),
matches it against the authoritative exporting DLL, deduplicates against
``db/wine12_exports.tsv`` and ``crates/port-manifest/src/{crt_forwards,d3dx_forwards}.rs``,
and cross-checks every emitted ``(dll, symbol)`` and ``(target_dll, target_key)``
against ``db/win32_apis.tsv``.

Run with ``python3 -B`` so no ``__pycache__/`` directory is created.
"""

from __future__ import annotations

import argparse
import os
import re
import sys
from pathlib import Path

HEADER = "dll\tsymbol\tordinal\ttarget_dll\ttarget_key"

# Versioned forwarder modules in crates/win32-rt/src/misc/ (excluding real
# canonical implementations such as vcomp140, msvcp140, d3dx9_43, d3dx10_43,
# d3dx11_43, d3dcompiler_47, xinput1_4, and xaudio2_9redist).
VERSIONED_STEMS: tuple[str, ...] = (
    # MSVCP family
    "msvcp60",
    "msvcp70",
    "msvcp71",
    "msvcp80",
    "msvcp90",
    "msvcp100",
    "msvcp110",
    "msvcp120",
    "msvcp120_app",  # currently absent as .rs (covered by db/wine12_exports.tsv)
    "msvcp140_1",
    "msvcp140_2",
    "msvcp140_atomic_wait",
    "msvcp140_codecvt_ids",
    "msvcp_win",
    # MSVCR family
    "msvcr80",
    "msvcr90",
    "msvcr100",
    "msvcr110",
    "msvcr120",
    "msvcr120_app",
    # D3DX family
    *(f"d3dx9_{v}" for v in range(24, 43)),
    *(f"d3dx10_{v}" for v in range(33, 43)),
    "d3dx11_42",
    # D3DCompiler family
    *(f"d3dcompiler_{v}" for v in range(33, 47)),
    # XInput family
    "xinput1_1",
    "xinput1_2",
    "xinput1_3",
    "xinput9_1_0",
    "xinputuap",
    # XAudio2 family
    "xaudio2_8",
    "xaudio2_9",
)

VERSIONED_DLLS: frozenset[str] = frozenset(f"{stem}.dll" for stem in VERSIONED_STEMS)

# Strict topological preference rank (smaller = more canonical owner).
# Every emitted forward satisfies rank(target_dll) < rank(source_dll), so the
# emitted table is a guaranteed acyclic 1-hop DAG (no forward cycles).
# Any canonical DLL not in VERSIONED_DLLS has rank 0.
CANONICAL_RANK: dict[str, int] = {
    "msvcp_win.dll": 10,
    "msvcp120.dll": 20,
    "msvcp110.dll": 30,
    "msvcp100.dll": 40,
    "msvcp90.dll": 50,
    "msvcp80.dll": 60,
    "msvcp71.dll": 70,
    "msvcp70.dll": 80,
    "msvcp60.dll": 90,
    "msvcr120.dll": 10,
    "msvcr120_app.dll": 20,
    "msvcr110.dll": 30,
    "msvcr100.dll": 40,
    "msvcr90.dll": 50,
    "msvcr80.dll": 60,
    **{f"d3dx9_{v}.dll": 100 - v for v in range(24, 43)},
    # d3dx10_37 owns D3DX10CreateReduction; d3dx10_38..39 forward it to 37,
    # while d3dx10_39's D3DX10ReflectShader is shared with 33..38.
    "d3dx10_37.dll": 50,
    "d3dx10_39.dll": 55,
    "d3dx10_38.dll": 60,
    **{f"d3dx10_{v}.dll": 100 - v for v in range(33, 37)},
    **{f"d3dx10_{v}.dll": 100 - v for v in range(40, 43)},
    "d3dx11_42.dll": 50,
    **{f"d3dcompiler_{v}.dll": 100 - v for v in range(33, 47)},
    "xinput1_3.dll": 10,
    "xinputuap.dll": 20,
    "xinput9_1_0.dll": 30,
    "xinput1_2.dll": 40,
    "xinput1_1.dll": 50,
    "xaudio2_9.dll": 10,
    "xaudio2_8.dll": 20,
}

# Preferred canonical rank-0 DLLs when multiple non-versioned DLLs export the
# exact same Rust symbol (e.g. ucrtbase vs msvcrt vs kernel32).
PRIMARY_IMPL_PRIORITY: dict[str, int] = {
    "msvcp140.dll": 0,
    "concrt140.dll": 1,
    "vcruntime140.dll": 2,
    "ucrtbase.dll": 3,
    "msvcrt.dll": 4,
    "crtdll.dll": 5,
    "kernel32.dll": 6,
    "ntdll.dll": 7,
    "d3dx9_43.dll": 8,
    "d3dx10_43.dll": 9,
    "d3dx11_43.dll": 10,
    "d3dcompiler_47.dll": 11,
    "d3d10.dll": 12,
    "xinput1_4.dll": 13,
    "xaudio2_9redist.dll": 14,
}

# Canonical non-versioned DLLs whose exports may serve as forward targets.
CORE_IMPL_FILES: dict[str, list[str]] = {
    "ucrtbase.dll": ["ucrt.rs", "ucrt"],
    "msvcrt.dll": ["msvcrt.rs", "msvcrt"],
    "kernel32.dll": ["kernel32", "sync.rs", "unwind.rs"],
    "ntdll.dll": ["ntdll.rs", "ntdll"],
    "advapi32.dll": ["advapi32.rs", "advapi32"],
    "user32.dll": ["user32"],
    "msvcp140.dll": ["misc/msvcp140.rs"],
    "concrt140.dll": ["misc/concrt140.rs"],
    "vcruntime140.dll": ["misc/vcruntime140.rs"],
    "vcruntime140_1.dll": ["misc/vcruntime140_1.rs"],
    "crtdll.dll": ["misc/crtdll.rs"],
    "msvcm80.dll": ["misc/msvcm80.rs"],
    "d3dx9_43.dll": ["misc/d3dx9_43.rs"],
    "d3dx10_43.dll": ["misc/d3dx10_43.rs"],
    "d3dx11_43.dll": ["misc/d3dx11_43.rs"],
    "d3d10.dll": ["misc/d3d10.rs"],
    "d3dcompiler_47.dll": ["misc/d3dcompiler_47.rs"],
    "xinput1_4.dll": ["misc/xinput1_4.rs"],
    "xaudio2_9redist.dll": ["misc/xaudio2_9redist.rs"],
}

RUST_KEYWORDS = frozenset(
    {
        "as",
        "async",
        "await",
        "break",
        "const",
        "continue",
        "crate",
        "else",
        "enum",
        "extern",
        "false",
        "fn",
        "for",
        "if",
        "impl",
        "in",
        "let",
        "loop",
        "match",
        "mod",
        "move",
        "mut",
        "pub",
        "ref",
        "return",
        "self",
        "Self",
        "static",
        "struct",
        "super",
        "trait",
        "true",
        "type",
        "unsafe",
        "use",
        "where",
        "while",
    }
)

RE_USE_STMT = re.compile(r"\b(pub(?:\([^)]*\))?\s+)?use\s+([^;]+);")
RE_PUB_WIN64_FN = re.compile(
    r'^pub\s+(?:unsafe\s+)?extern\s+"win64"\s+fn\s+([A-Za-z_][A-Za-z0-9_]*)'
)
RE_ORDINALS = re.compile(r"\bpub\s+(?:static|const)\s+ORDINALS\s*:[^=]+=\s*([^;]+);", re.S)
RE_ORD_PAIR = re.compile(r'\(\s*(\d+)\s*,\s*"([^"]+)"\s*\)')
RE_EXPORT_HEAD = re.compile(r'\b(?:crate::)?Export\s*\{\s*name:\s*"([^"]+)"\s*,\s*ptr:\s*')
RE_SHARED_CONCRT = re.compile(r'^(?:super::msvcr120::)?shared_concrt\(\s*"([^"]+)"\s*\)$')
RE_BRIDGE_ENTRY = re.compile(r"^(?:crate::)?bridge_entry!\(\s*([A-Za-z_][A-Za-z0-9_:]*)\s*\)$")
RE_CAST_SUFFIX = re.compile(
    r"\s+as\s+\*(?:const|mut)\s+(?:\(\)|_|[A-Za-z_][A-Za-z0-9_:]*)\s*$"
)
RE_PATH_TOK = re.compile(r"([A-Za-z_][A-Za-z0-9_]*(?:::[A-Za-z_][A-Za-z0-9_]*)*)")


def dll_rank(dll: str) -> int:
    if dll not in VERSIONED_DLLS:
        return 0
    return CANONICAL_RANK.get(dll, 100)


def is_defined_in_dll(dll: str, key: tuple[str, str], dll_mod_prefixes: dict[str, tuple[str, ...]]) -> bool:
    """True if ``key`` denotes a Rust item residing inside ``dll``'s own module tree."""
    if key[0] != "item":
        return False
    canon = key[1]
    base = canon.split("::<", 1)[0]
    for pref in dll_mod_prefixes.get(dll, ()):
        if base.startswith(pref):
            return True
    return False


def owner_sort_key(
    dll: str,
    sym: str,
    want_sym: str,
    key: tuple[str, str],
    dll_mod_prefixes: dict[str, tuple[str, ...]],
) -> tuple[int, int, int, str, str]:
    defined_here = is_defined_in_dll(dll, key, dll_mod_prefixes)
    if defined_here:
        tier = 0
    elif dll == "msvcm80.dll":
        # C++/CLI mixed-mode wrapper; never hijack ownership of unrelated DLL exports.
        tier = 3
    elif dll not in VERSIONED_DLLS:
        tier = 1
    else:
        tier = 2
    r, p, d = dll_sort_key(dll)
    return (tier, r, p, d, "" if sym == want_sym else sym)


def strip_cfg_test(src: str) -> str:
    """Drop everything starting at the first non-comment ``#[cfg(test)]``."""
    out: list[str] = []
    for line in src.splitlines(True):
        trimmed = line.lstrip()
        if not trimmed.startswith("//"):
            code = trimmed.split("//", 1)[0]
            if "#[cfg(test)]" in code:
                break
        out.append(line)
    return "".join(out)


def strip_comments_preserving_strings(src: str) -> str:
    """Strip ``//`` and ``/* */`` comments without corrupting string literals."""
    out: list[str] = []
    i = 0
    n = len(src)
    while i < n:
        ch = src[i]
        if ch == '"':
            start = i
            i += 1
            while i < n:
                if src[i] == "\\":
                    i = min(i + 2, n)
                elif src[i] == '"':
                    i += 1
                    break
                else:
                    i += 1
            out.append(src[start:i])
        elif ch == "r" and i + 1 < n and src[i + 1] in ('"', "#") and (
            i == 0 or not (src[i - 1].isalnum() or src[i - 1] == "_")
        ):
            start = i
            p = i + 1
            hashes = 0
            while p < n and src[p] == "#":
                hashes += 1
                p += 1
            if p < n and src[p] == '"':
                end_pat = '"' + ("#" * hashes)
                found = src.find(end_pat, p + 1)
                i = found + len(end_pat) if found != -1 else n
                out.append(src[start:i])
            else:
                out.append(ch)
                i += 1
        elif ch == "/" and i + 1 < n and src[i + 1] == "/":
            nl = src.find("\n", i + 2)
            i = nl if nl != -1 else n
        elif ch == "/" and i + 1 < n and src[i + 1] == "*":
            depth = 1
            i += 2
            while i + 1 < n and depth > 0:
                if src[i] == "/" and src[i + 1] == "*":
                    depth += 1
                    i += 2
                elif src[i] == "*" and src[i + 1] == "/":
                    depth -= 1
                    i += 2
                else:
                    i += 1
            out.append(" ")
        else:
            out.append(ch)
            i += 1
    return "".join(out)


def parse_use_tree(prefix: str, body: str) -> list[tuple[str, str]]:
    """Expand a Rust ``use`` tree into ``(raw_full_path, local_name)`` pairs."""
    body = body.strip()
    if body.startswith("{") and body.endswith("}"):
        inner = body[1:-1]
        depth = 0
        cur: list[str] = []
        parts: list[str] = []
        for ch in inner:
            if ch == "{":
                depth += 1
            elif ch == "}":
                depth -= 1
            elif ch == "," and depth == 0:
                parts.append("".join(cur))
                cur = []
                continue
            cur.append(ch)
        if cur:
            parts.append("".join(cur))
        out: list[tuple[str, str]] = []
        for part in parts:
            part = part.strip()
            if not part:
                continue
            if "{" in part:
                idx = part.index("{")
                sub = part[:idx].strip().rstrip(":")
                next_prefix = f"{prefix}::{sub}" if (prefix and sub) else (prefix or sub)
                out.extend(parse_use_tree(next_prefix, part[idx:]))
            else:
                out.extend(parse_use_tree(prefix, part))
        return out
    if " as " in body:
        lhs, alias = (x.strip() for x in body.split(" as ", 1))
        if alias == "_":
            return []
        if lhs == "self":
            return [(prefix, alias)] if prefix else []
        full = f"{prefix}::{lhs}" if prefix else lhs
        return [(full, alias)]
    if body == "self":
        return [(prefix, prefix.rsplit("::", 1)[-1])] if prefix else []
    if body == "*":
        return []
    full = f"{prefix}::{body}" if prefix else body
    return [(full, body.rsplit("::", 1)[-1])]


def parse_uses(clean_src: str) -> tuple[dict[str, str], dict[str, str]]:
    """Return ``(all_uses, pub_uses)`` mapping local ident -> raw Rust path."""
    all_uses: dict[str, str] = {}
    pub_uses: dict[str, str] = {}
    # Scan top-level `use` statements only (brace-depth 0), skipping `{...}`
    # bodies of functions, impls, and inline `mod` blocks.
    n = len(clean_src)
    pos = 0
    depth = 0
    in_str = False
    while pos < n:
        ch = clean_src[pos]
        if in_str:
            if ch == "\\":
                pos += 2
                continue
            if ch == '"':
                in_str = False
            pos += 1
            continue
        if ch == '"':
            in_str = True
            pos += 1
            continue
        if depth == 0:
            m = RE_USE_STMT.match(clean_src, pos)
            if m and (pos == 0 or not (clean_src[pos - 1].isalnum() or clean_src[pos - 1] == "_")):
                is_pub = bool(m.group(1))
                expr = " ".join(m.group(2).split())
                if "{" in expr:
                    idx = expr.index("{")
                    pref = expr[:idx].strip().rstrip(":")
                    items = parse_use_tree(pref, expr[idx:])
                else:
                    items = parse_use_tree("", expr)
                for full, local in items:
                    all_uses[local] = full
                    if is_pub:
                        pub_uses[local] = full
                pos = m.end()
                continue
        if ch == "{":
            depth += 1
        elif ch == "}":
            depth = max(0, depth - 1)
        pos += 1
    return all_uses, pub_uses


def path_to_mod(src_root: Path, file_path: Path) -> str:
    rel = file_path.relative_to(src_root).with_suffix("")
    parts = list(rel.parts)
    if parts and parts[-1] == "mod":
        parts.pop()
    return "crate::" + "::".join(parts)


def resolve_path(
    raw_path: str,
    cur_mod: str,
    all_uses: dict[str, str],
    mod_pub_uses: dict[str, dict[str, str]],
) -> str:
    """Resolve a relative or imported Rust path to a canonical ``crate::...`` path."""
    parts = [p for p in raw_path.split("::") if p]
    if not parts:
        return ""
    if parts[0] in ("std", "core", "alloc", "libc", "port_manifest"):
        return "::".join(parts)
    if parts[0] in all_uses and parts[0] not in ("crate", "super", "self"):
        expanded = all_uses[parts[0]]
        if len(parts) > 1:
            expanded = expanded + "::" + "::".join(parts[1:])
        parts = [p for p in expanded.split("::") if p]
    if parts[0] == "crate":
        res = list(parts)
    elif parts[0] == "self":
        res = cur_mod.split("::") + parts[1:]
    elif parts[0] == "super":
        res = cur_mod.split("::")
        idx = 0
        while idx < len(parts) and parts[idx] == "super":
            if len(res) > 1:
                res.pop()
            idx += 1
        res.extend(parts[idx:])
    else:
        res = cur_mod.split("::") + parts

    # Follow pub-use re-exports on known module prefixes (cycle-safe).
    seen: set[str] = set()
    cur = "::".join(res)
    while cur not in seen:
        seen.add(cur)
        segs = cur.split("::")
        rewritten = False
        for split in range(len(segs) - 1, 0, -1):
            mod_name = "::".join(segs[:split])
            item_name = segs[split]
            pub_map = mod_pub_uses.get(mod_name)
            if pub_map and item_name in pub_map:
                target = pub_map[item_name]
                tail = segs[split + 1 :]
                cur = target + ("::" + "::".join(tail) if tail else "")
                rewritten = True
                break
        if not rewritten:
            break
    return cur


def extract_extra_exports(clean_src: str) -> list[tuple[str, str]]:
    """Parse ``Export { name: "...", ptr: <expr> }`` records using balanced braces."""
    out: list[tuple[str, str]] = []
    pos = 0
    n = len(clean_src)
    while pos < n:
        m = RE_EXPORT_HEAD.search(clean_src, pos)
        if not m:
            break
        sym = m.group(1)
        i = m.end()
        brace_depth = 1
        in_str = False
        while i < n and brace_depth > 0:
            ch = clean_src[i]
            if in_str:
                if ch == "\\":
                    i += 2
                    continue
                if ch == '"':
                    in_str = False
                i += 1
                continue
            if ch == '"':
                in_str = True
            elif ch == "{":
                brace_depth += 1
            elif ch == "}":
                brace_depth -= 1
            i += 1
        if brace_depth != 0:
            break
        raw_ptr = clean_src[m.end() : i - 1].strip()
        if raw_ptr.endswith(","):
            raw_ptr = raw_ptr[:-1].strip()
        out.append((sym, " ".join(raw_ptr.split())))
        pos = i
    return out


def canonicalize_ptr_expr(
    raw: str,
    cur_mod: str,
    all_uses: dict[str, str],
    mod_pub_uses: dict[str, dict[str, str]],
) -> tuple[str, str]:
    """Return a canonical ``(kind, value)`` key for an ``Export.ptr`` expression."""
    r = raw.strip()
    mc = RE_SHARED_CONCRT.match(r)
    if mc:
        return ("concrt_name", mc.group(1))
    if re.fullmatch(r"[A-Za-z_][A-Za-z0-9_:]*", r):
        return ("item", resolve_path(r, cur_mod, all_uses, mod_pub_uses))
    if r.startswith("crate::Ptr(") and r.endswith(")"):
        inner = r[len("crate::Ptr(") : -1].strip()
    elif r.startswith("Ptr(") and r.endswith(")"):
        inner = r[len("Ptr(") : -1].strip()
    else:
        return ("raw", r)

    mb = RE_BRIDGE_ENTRY.match(inner)
    if mb:
        return ("item", resolve_path(mb.group(1), cur_mod, all_uses, mod_pub_uses))

    while True:
        stripped = RE_CAST_SUFFIX.sub("", inner).strip()
        if stripped == inner:
            break
        inner = stripped
    if inner.startswith("&"):
        inner = inner[1:].strip()

    # Handle turbofish paths like `foo::bar::<80, 2>`.
    compact = re.sub(r"\s+", "", inner)
    if "::<" in compact and re.fullmatch(r"[A-Za-z_][A-Za-z0-9_:]*::<[A-Za-z0-9_:,]+>", compact):
        base, tf = compact.split("::<", 1)
        return ("item", resolve_path(base, cur_mod, all_uses, mod_pub_uses) + "::<" + tf)
    if re.fullmatch(r"[A-Za-z_][A-Za-z0-9_:]*", compact):
        return ("item", resolve_path(compact, cur_mod, all_uses, mod_pub_uses))

    # Normalize member/method calls like `CERR.get().cast()` by resolving any
    # non-method leading path token (i.e. not preceded by `.`).
    def repl(match: re.Match[str]) -> str:
        start = match.start()
        tok = match.group(1)
        if tok in RUST_KEYWORDS:
            return tok
        if start > 0 and inner[start - 1] == ".":
            return tok
        return resolve_path(tok, cur_mod, all_uses, mod_pub_uses)

    normalized = RE_PATH_TOK.sub(repl, inner)
    normalized = re.sub(r"\s+", "", normalized)
    return ("expr", normalized)


def dll_sort_key(dll: str) -> tuple[int, int, str]:
    r = dll_rank(dll)
    p = PRIMARY_IMPL_PRIORITY.get(dll, 1000) if r == 0 else r
    return (r, p, dll)


def collect_dll_files(src_root: Path) -> tuple[dict[str, list[Path]], dict[str, tuple[str, ...]]]:
    dll_files: dict[str, list[Path]] = {}
    dll_mod_prefixes: dict[str, tuple[str, ...]] = {}
    for dll, rels in CORE_IMPL_FILES.items():
        paths: list[Path] = []
        prefixes: list[str] = []
        for rel in rels:
            p = src_root / rel
            if p.is_file():
                paths.append(p)
                prefixes.append(path_to_mod(src_root, p) + "::")
            elif p.is_dir():
                paths.extend(sorted(p.rglob("*.rs")))
                prefixes.append("crate::" + "::".join(Path(rel).parts) + "::")
        dll_files[dll] = paths
        dll_mod_prefixes[dll] = tuple(dict.fromkeys(prefixes))
    for stem in VERSIONED_STEMS:
        p = src_root / "misc" / f"{stem}.rs"
        if p.is_file():
            dll = f"{stem}.dll"
            dll_files[dll] = [p]
            dll_mod_prefixes[dll] = (f"crate::misc::{stem}::",)
    return dll_files, dll_mod_prefixes


def load_wine12_forwards(path: Path) -> set[tuple[str, str]]:
    """Return ``(dll, symbol)`` pairs already forwarded by ``db/wine12_exports.tsv``."""
    out: set[tuple[str, str]] = set()
    with path.open(encoding="utf-8") as fh:
        header = fh.readline().rstrip("\r\n")
        if header != "module\tsymbol\tordinal\troute\ttarget":
            raise RuntimeError(f"unexpected header in {path}: {header!r}")
        for line in fh:
            cols = line.rstrip("\r\n").split("\t")
            if len(cols) != 5:
                continue
            dll, sym, _ord, route, _target = cols
            if route not in ("stub", "syscall"):
                out.add((dll.lower(), sym))
    return out


def load_crt_forwards(path: Path) -> dict[tuple[str, str], str]:
    """Parse ``crates/port-manifest/src/crt_forwards.rs`` into ``(dll, sym) -> target_dll``."""
    src = path.read_text(encoding="utf-8")
    out: dict[tuple[str, str], str] = {}
    m_shared = re.search(r"const\s+SHARED\s*:[^=]+=\s*&\[(.*?)\];", src, re.S)
    if not m_shared:
        raise RuntimeError(f"could not locate SHARED table in {path}")
    bit_to_dll = (
        (0b0001, "msvcr80.dll"),
        (0b0010, "msvcr90.dll"),
        (0b0100, "msvcr100.dll"),
        (0b1000, "msvcr110.dll"),
    )
    for sym, mask_str in re.findall(r'\(\s*"([^"]+)"\s*,\s*(0b[01_]+|\d+)\s*\)', m_shared.group(1)):
        mask = int(mask_str.replace("_", ""), 0)
        for bit, dll in bit_to_dll:
            if mask & bit:
                out[(dll, sym)] = "msvcr120.dll"
    m_compat = re.search(r"const\s+MSVCRT_COMPAT\s*:[^=]+=\s*&\[(.*?)\];", src, re.S)
    if m_compat:
        for sym in re.findall(r'"([^"]+)"', m_compat.group(1)):
            out[("msvcrt.dll", sym)] = "ucrtbase.dll"
    return out


def load_d3dx_forwards(path: Path) -> dict[tuple[str, str], str]:
    """Parse ``crates/port-manifest/src/d3dx_forwards.rs`` into ``(dll, sym) -> target_dll``."""
    src = path.read_text(encoding="utf-8")
    out: dict[tuple[str, str], str] = {}
    specs = (
        ("D3DX9", "d3dx9", range(24, 43), "d3dx9_43.dll"),
        ("D3DX10", "d3dx10", range(33, 43), "d3dx10_43.dll"),
        ("D3DX11", "d3dx11", (42,), "d3dx11_43.dll"),
    )
    for const_name, family, versions, target in specs:
        m = re.search(rf"const\s+{const_name}\s*:[^=]+=\s*&\[(.*?)\];", src, re.S)
        if not m:
            raise RuntimeError(f"could not locate {const_name} table in {path}")
        for sym, first_str in re.findall(r'\(\s*"([^"]+)"\s*,\s*(\d+)\s*\)', m.group(1)):
            first = int(first_str)
            for ver in versions:
                if ver >= first:
                    out[(f"{family}_{ver}.dll", sym)] = target
    return out


def load_win32_apis(path: Path) -> dict[tuple[str, str], str]:
    """Load ``db/win32_apis.tsv`` into ``(dll_lower, symbol) -> ordinal``."""
    out: dict[tuple[str, str], str] = {}
    with path.open(encoding="utf-8") as fh:
        header = fh.readline().rstrip("\r\n")
        if not header.startswith("dll\tsymbol\tordinal\t"):
            raise RuntimeError(f"unexpected header in {path}: {header!r}")
        for line in fh:
            cols = line.rstrip("\r\n").split("\t")
            if len(cols) < 3:
                continue
            out[(cols[0].lower(), cols[1])] = cols[2]
    return out


def parse_ordinals(clean_src: str) -> dict[str, int] | str:
    m = RE_ORDINALS.search(clean_src)
    if not m:
        return {}
    rhs = m.group(1).strip()
    if rhs == "&[]":
        return {}
    ref = re.fullmatch(r"super::([A-Za-z0-9_]+)::ORDINALS", rhs)
    if ref:
        return ref.group(1)
    pairs: dict[str, int] = {}
    for ord_str, sym in RE_ORD_PAIR.findall(rhs):
        ord_val = int(ord_str)
        if 1 <= ord_val <= 65535:
            pairs[sym] = ord_val
    return pairs


def generate_rows(repo_root: Path) -> tuple[list[tuple[str, str, str, str, str]], dict[str, int]]:
    src_root = repo_root / "crates" / "win32-rt" / "src"
    dll_files, dll_mod_prefixes = collect_dll_files(src_root)

    # Pass 1: parse source text and `use` tables for all scanned files.
    parsed: dict[Path, tuple[str, str, str, dict[str, str], dict[str, str]]] = {}
    raw_mod_pub_uses: dict[str, dict[str, str]] = {}
    for files in dll_files.values():
        for fpath in files:
            if fpath in parsed:
                continue
            raw = fpath.read_text(encoding="utf-8")
            prod = strip_cfg_test(raw)
            clean = strip_comments_preserving_strings(prod)
            cur_mod = path_to_mod(src_root, fpath)
            all_uses, pub_uses = parse_uses(clean)
            parsed[fpath] = (prod, clean, cur_mod, all_uses, pub_uses)
            if pub_uses:
                mod_map = raw_mod_pub_uses.setdefault(cur_mod, {})
                for local, target in pub_uses.items():
                    mod_map[local] = resolve_path(target, cur_mod, all_uses, {})

    # Transitively normalize raw_mod_pub_uses (e.g. d3dx10_39 -> d3d10).
    mod_pub_uses: dict[str, dict[str, str]] = {}
    for mod_name, mapping in raw_mod_pub_uses.items():
        resolved_map: dict[str, str] = {}
        for local, target in mapping.items():
            resolved_map[local] = resolve_path(target, mod_name, {}, raw_mod_pub_uses)
        mod_pub_uses[mod_name] = resolved_map

    # Pass 2: collect ORDINALS for versioned files (resolving `super::foo::ORDINALS`).
    pending_ord_refs: dict[str, str] = {}
    stem_ordinals: dict[str, dict[str, int]] = {}
    for stem in VERSIONED_STEMS:
        fpath = src_root / "misc" / f"{stem}.rs"
        if fpath not in parsed:
            continue
        _, clean, _, _, _ = parsed[fpath]
        res = parse_ordinals(clean)
        if isinstance(res, str):
            pending_ord_refs[stem] = res
        else:
            stem_ordinals[stem] = res
    for stem, target_stem in pending_ord_refs.items():
        stem_ordinals[stem] = dict(stem_ordinals.get(target_stem, {}))

    # Pass 3: index every exported symbol across canonical & versioned DLLs by
    # canonical target key.
    win32_apis = load_win32_apis(repo_root / "db" / "win32_apis.tsv")
    key_owners: dict[tuple[str, str], list[tuple[str, str]]] = {}
    dll_candidates: dict[str, list[tuple[str, tuple[str, str]]]] = {}

    for dll, files in sorted(dll_files.items(), key=lambda kv: dll_sort_key(kv[0])):
        is_versioned = dll in VERSIONED_DLLS
        cands: list[tuple[str, tuple[str, str]]] = []
        seen_syms: set[str] = set()
        for fpath in files:
            prod, clean, cur_mod, all_uses, pub_uses = parsed[fpath]
            # Top-level `// @exports ...` and `pub [unsafe] extern "win64" fn`.
            for line in prod.splitlines():
                trimmed = line.lstrip()
                if trimmed.startswith("// @exports "):
                    for sym in trimmed[len("// @exports ") :].split():
                        if sym in seen_syms:
                            continue
                        if sym in pub_uses:
                            canon = resolve_path(pub_uses[sym], cur_mod, all_uses, mod_pub_uses)
                        else:
                            canon = f"{cur_mod}::{sym}"
                        if (dll, sym) not in win32_apis:
                            continue
                        seen_syms.add(sym)
                        key = ("item", canon)
                        key_owners.setdefault(key, []).append((dll, sym))
                        # Also register the module's own exported path for cross-DLL re-exports.
                        self_key = ("item", f"{cur_mod}::{sym}")
                        if self_key != key:
                            key_owners.setdefault(self_key, []).append((dll, sym))
                        if is_versioned:
                            cands.append((sym, key))
                    continue
                if trimmed == line:
                    mf = RE_PUB_WIN64_FN.match(line)
                    if mf:
                        sym = mf.group(1)
                        if sym in seen_syms or (dll, sym) not in win32_apis:
                            continue
                        seen_syms.add(sym)
                        key = ("item", f"{cur_mod}::{sym}")
                        key_owners.setdefault(key, []).append((dll, sym))
                        # Direct `pub fn` is a local implementation, never a forward candidate.
            for sym, raw_ptr in extract_extra_exports(clean):
                if sym in seen_syms or (dll, sym) not in win32_apis:
                    continue
                seen_syms.add(sym)
                key = canonicalize_ptr_expr(raw_ptr, cur_mod, all_uses, mod_pub_uses)
                if key[0] != "raw":
                    key_owners.setdefault(key, []).append((dll, sym))
                if is_versioned and key[0] != "raw":
                    cands.append((sym, key))
        if is_versioned:
            dll_candidates[dll] = cands

    # Load deduplication tables.
    wine12_forwards = load_wine12_forwards(repo_root / "db" / "wine12_exports.tsv")
    crt_forwards = load_crt_forwards(repo_root / "crates" / "port-manifest" / "src" / "crt_forwards.rs")
    d3dx_forwards = load_d3dx_forwards(repo_root / "crates" / "port-manifest" / "src" / "d3dx_forwards.rs")
    manifest_forwards = {**crt_forwards, **d3dx_forwards}

    # Pass 4: emit pure forwarders where a strictly higher-priority (lower-rank)
    # owner exports the exact same canonical target.
    rows: list[tuple[str, str, str, str, str]] = []
    stats: dict[str, int] = {
        "files_scanned": sum(len(dll_files[d]) for d in VERSIONED_DLLS if d in dll_files),
        "candidates": 0,
        "emitted": 0,
        "dedup_wine12": 0,
        "dedup_manifest": 0,
        "no_lower_rank_owner": 0,
        "with_ordinal": 0,
        "renamed": 0,
    }

    for dll in sorted(dll_candidates):
        stem = dll[:-4]
        my_rank = dll_rank(dll)
        ordinals = stem_ordinals.get(stem, {})
        for sym, key in dll_candidates[dll]:
            stats["candidates"] += 1
            if key[0] == "concrt_name":
                target_dll = "concrt140.dll"
                target_sym = key[1]
                if (target_dll, target_sym) not in win32_apis or dll_rank(target_dll) >= my_rank:
                    stats["no_lower_rank_owner"] += 1
                    continue
            else:
                # Never forward an item that lives in this DLL's own module tree.
                if is_defined_in_dll(dll, key, dll_mod_prefixes):
                    stats["no_lower_rank_owner"] += 1
                    continue
                my_order = owner_sort_key(dll, sym, sym, key, dll_mod_prefixes)[:4]
                owners = [
                    (od, osym)
                    for od, osym in key_owners.get(key, ())
                    if od != dll and owner_sort_key(od, osym, sym, key, dll_mod_prefixes)[:4] < my_order
                ]
                if not owners:
                    stats["no_lower_rank_owner"] += 1
                    continue
                # Prefer the defining module, then lowest-rank canonical DLL,
                # breaking ties toward the matching export symbol name (`=`).
                owners.sort(
                    key=lambda pair: (
                        owner_sort_key(pair[0], pair[1], sym, key, dll_mod_prefixes)[:4],
                        0 if pair[1] == sym else 1,
                        pair[1],
                    )
                )
                target_dll, target_sym = owners[0]

            ord_val = ordinals.get(sym)
            if ord_val is None:
                api_ord = win32_apis.get((dll, sym), "-")
                if api_ord != "-" and api_ord.isdigit() and 1 <= int(api_ord) <= 65535:
                    ord_val = int(api_ord)
            ord_str = str(ord_val) if ord_val is not None else "-"

            # Deduplicate against wine12_exports.tsv forwards and
            # port-manifest crt_forwards / d3dx_forwards (only when no ordinal
            # is attached, since manifest forward tables are name-only).
            if (dll, sym) in wine12_forwards:
                stats["dedup_wine12"] += 1
                continue
            if ord_str == "-" and sym == target_sym and manifest_forwards.get((dll, sym)) == target_dll:
                stats["dedup_manifest"] += 1
                continue

            # Cross-check both source and target exist in db/win32_apis.tsv.
            if (dll, sym) not in win32_apis:
                raise RuntimeError(f"emitted source missing from db/win32_apis.tsv: {dll}!{sym}")
            if (target_dll, target_sym) not in win32_apis:
                raise RuntimeError(
                    f"emitted target missing from db/win32_apis.tsv: {dll}!{sym} -> {target_dll}!{target_sym}"
                )
            if "\t" in sym or "\n" in sym or "\r" in sym:
                raise RuntimeError(f"invalid control character in symbol: {dll}!{sym!r}")

            target_key = "=" if target_sym == sym else target_sym
            if ord_str != "-":
                stats["with_ordinal"] += 1
            if target_key != "=":
                stats["renamed"] += 1
            rows.append((dll, sym, ord_str, target_dll, target_key))

    # Deterministic sort by (dll, symbol) — also verify uniqueness and zero cycles.
    rows.sort(key=lambda r: (r[0], r[1], r[2], r[3], r[4]))
    seen_pairs: set[tuple[str, str]] = set()
    fwd_edges: dict[tuple[str, str], tuple[str, str]] = {}
    for dll, sym, _ord_str, target_dll, target_key in rows:
        if (dll, sym) in seen_pairs:
            raise RuntimeError(f"duplicate emitted row for {dll}!{sym}")
        seen_pairs.add((dll, sym))
        resolved_target = sym if target_key == "=" else target_key
        fwd_edges[(dll, sym)] = (target_dll, resolved_target)

    max_hops = 0
    for start in fwd_edges:
        cur = start
        visited: set[tuple[str, str]] = set()
        hops = 0
        while cur in fwd_edges:
            if cur in visited:
                raise RuntimeError(f"forward cycle detected starting at {start[0]}!{start[1]}")
            visited.add(cur)
            cur = fwd_edges[cur]
            hops += 1
            if hops > 16:
                raise RuntimeError(f"forward depth exceeds 16 at {start[0]}!{start[1]}")
        if hops > max_hops:
            max_hops = hops

    stats["emitted"] = len(rows)
    stats["max_hops"] = max_hops
    return rows, stats


def render_tsv(rows: list[tuple[str, str, str, str, str]]) -> str:
    lines = [HEADER]
    lines.extend("\t".join(row) for row in rows)
    return "\n".join(lines) + "\n"


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--write", action="store_true", help="Write blood/data/versioned_forwards.tsv")
    mode.add_argument("--check", action="store_true", help="Verify blood/data/versioned_forwards.tsv is up to date")
    parser.add_argument("--stats", action="store_true", help="Print generation summary statistics")
    parser.add_argument(
        "--output",
        type=Path,
        default=None,
        help="Override output TSV path (default: blood/data/versioned_forwards.tsv)",
    )
    args = parser.parse_args(argv)

    repo_root = Path(__file__).resolve().parent.parent
    out_path = args.output if args.output is not None else repo_root / "blood" / "data" / "versioned_forwards.tsv"

    rows, stats = generate_rows(repo_root)
    rendered = render_tsv(rows)
    rendered_bytes = rendered.encode("utf-8")

    if args.write:
        out_path.parent.mkdir(parents=True, exist_ok=True)
        tmp_path = out_path.with_suffix(out_path.suffix + ".tmp")
        tmp_path.write_bytes(rendered_bytes)
        os.replace(tmp_path, out_path)
        print(f"wrote {out_path} ({stats['emitted']} rows, {len(rendered_bytes)} bytes, max_hops={stats['max_hops']})")
    else:
        if not out_path.is_file():
            print(f"error: {out_path} does not exist (run with --write)", file=sys.stderr)
            return 1
        actual = out_path.read_bytes()
        if actual != rendered_bytes:
            print(
                f"error: {out_path} is out of date "
                f"(expected {stats['emitted']} rows / {len(rendered_bytes)} bytes, found {len(actual)} bytes); "
                "run with --write",
                file=sys.stderr,
            )
            return 1
        print(f"ok: {out_path} ({stats['emitted']} rows, {len(rendered_bytes)} bytes, max_hops={stats['max_hops']})")

    if args.stats:
        for k, v in sorted(stats.items()):
            print(f"  {k}: {v}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
