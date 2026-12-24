#!/usr/bin/env python3
"""Standalone runner for Rust's headless Win64 guest corpus test suites.

Discovers test declarations directly from `crates/port-loader/tests/` and
`db/wine12_exports.tsv` so the suites can be executed against Blood's compiled
`port-runner` binary (or Rust's `port-runner`) without invoking `cargo test`
or modifying any repository sources.

Supported suites:
  - `os`:    `os_guest_corpus.rs` (inline C/C++ + `os_guests/*.c`)
  - `stubs`: `wine_stub_exceptions.rs` (all `stub`/`syscall` rows from TSV)
  - `abi`:   `wine_abi_guests.rs` (freestanding MSVC-ABI `clang` + `lld-link`)
  - `wine`:  `wine_guest_corpus.rs` (`wine/mod.rs`, `ordinal_pass/mod.rs`,
             and `wine_abi/paired.rs`)
  - `gpu`:   standalone GPU E2E C guests (`d3d12_e2e`, `d3d11_e2e`, `vulkan_e2e`,
             `opengl_e2e`, `sm13_e2e`, plus any standalone `os_guests/*.c`)
  - `e2e`:   standalone runtime E2E C guests (`create_process_guest`,
             `fail_loudly_e2e`, `run_limits_and_json`, `stub_report_e2e`)

Strictly Python 3.10+ standard library only.
"""

from __future__ import annotations

import argparse
from collections import Counter, defaultdict
from concurrent.futures import ThreadPoolExecutor, as_completed
from dataclasses import dataclass, field
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import signal
import struct
import subprocess
import sys
import tempfile
import threading
import time
from typing import Any


CACHE_SCHEMA_VERSION = "v1"
DEFAULT_CACHE_DIR = "/tmp/blood-guest-corpus-cache"
DEFAULT_TIMEOUT_SECS = 45.0
STUBS_TIMEOUT_SECS = 180.0
SUITES = ("os", "stubs", "abi", "wine", "gpu", "e2e")
MODES = ("interp", "jit", "aot")
FORBIDDEN_MARKERS = ("FAIL:", "PANIC", "UNIMPLEMENTED", "failed assertion")
# Environment variables propagated from the host into the otherwise clean
# runner environment (virtual drives and cache dirs are always overridden).
PASSTHROUGH_ENV_KEYS = (
    "PATH",
    "HOME",
    "USER",
    "TMPDIR",
    "LANG",
    "LC_ALL",
    "LC_CTYPE",
    "DYLD_LIBRARY_PATH",
    "DYLD_FALLBACK_LIBRARY_PATH",
    "PORT_AOT_OPT",
    "PORT_AOT_LSE2",
    "PORT_JIT_LSE2",
)


# ---------------------------------------------------------------------------
# Minimal Rust lexical scanner for test-declaration files
# ---------------------------------------------------------------------------

def _is_ident_start(ch: str) -> bool:
    return ch.isalpha() or ch == "_"


def _is_ident_cont(ch: str) -> bool:
    return ch.isalnum() or ch == "_"


def skip_ws_and_comments(src: str, pos: int) -> int:
    n = len(src)
    while pos < n:
        ch = src[pos]
        if ch.isspace():
            pos += 1
        elif ch == "/" and pos + 1 < n and src[pos + 1] == "/":
            nl = src.find("\n", pos + 2)
            pos = n if nl == -1 else nl + 1
        elif ch == "/" and pos + 1 < n and src[pos + 1] == "*":
            pos += 2
            depth = 1
            while pos + 1 < n and depth > 0:
                if src[pos] == "/" and src[pos + 1] == "*":
                    depth += 1
                    pos += 2
                elif src[pos] == "*" and src[pos + 1] == "/":
                    depth -= 1
                    pos += 2
                else:
                    pos += 1
            if depth > 0:
                return n
        else:
            break
    return pos


def read_rust_ident(src: str, pos: int) -> tuple[str | None, int]:
    pos = skip_ws_and_comments(src, pos)
    n = len(src)
    if pos < n and _is_ident_start(src[pos]):
        end = pos + 1
        while end < n and _is_ident_cont(src[end]):
            end += 1
        return src[pos:end], end
    return None, pos


def try_read_rust_raw_string(src: str, pos: int) -> tuple[str | None, int]:
    n = len(src)
    if pos >= n:
        return None, pos
    p = pos
    if src[p] == "b" and p + 1 < n and src[p + 1] == "r":
        p += 1
    if src[p] != "r":
        return None, pos
    if pos > 0 and _is_ident_cont(src[pos - 1]):
        return None, pos
    p += 1
    hashes = 0
    while p < n and src[p] == "#":
        hashes += 1
        p += 1
    if p >= n or src[p] != '"':
        return None, pos
    p += 1
    end_delim = '"' + ("#" * hashes)
    end = src.find(end_delim, p)
    if end == -1:
        raise ValueError(f"unterminated Rust raw string at offset {pos}")
    return src[p:end], end + len(end_delim)


def read_rust_cooked_string(src: str, pos: int) -> tuple[str, int]:
    n = len(src)
    if pos < n and src[pos] in ("b", "c") and pos + 1 < n and src[pos + 1] == '"':
        pos += 1
    if pos >= n or src[pos] != '"':
        raise ValueError(f"expected '\"' at offset {pos}")
    pos += 1
    out: list[str] = []
    simple_escapes = {
        "\\": "\\",
        '"': '"',
        "'": "'",
        "n": "\n",
        "r": "\r",
        "t": "\t",
        "0": "\0",
    }
    while pos < n:
        ch = src[pos]
        if ch == '"':
            return "".join(out), pos + 1
        if ch == "\\":
            pos += 1
            if pos >= n:
                raise ValueError("unterminated escape in Rust string")
            esc = src[pos]
            if esc in simple_escapes:
                out.append(simple_escapes[esc])
                pos += 1
            elif esc == "\n" or (esc == "\r" and pos + 1 < n and src[pos + 1] == "\n"):
                pos += 2 if esc == "\r" else 1
                while pos < n and src[pos] in (" ", "\t", "\n", "\r"):
                    pos += 1
            elif esc == "x":
                out.append(chr(int(src[pos + 1 : pos + 3], 16)))
                pos += 3
            elif esc == "u" and pos + 1 < n and src[pos + 1] == "{":
                close = src.index("}", pos + 2)
                code_hex = src[pos + 2 : close].replace("_", "")
                out.append(chr(int(code_hex, 16)))
                pos = close + 1
            else:
                out.append(esc)
                pos += 1
        else:
            out.append(ch)
            pos += 1
    raise ValueError("unterminated Rust string literal")


def read_rust_string(src: str, pos: int) -> tuple[str, int]:
    pos = skip_ws_and_comments(src, pos)
    raw, end = try_read_rust_raw_string(src, pos)
    if raw is not None:
        return raw, end
    return read_rust_cooked_string(src, pos)


def skip_rust_literal_or_comment(src: str, pos: int) -> tuple[int, bool]:
    n = len(src)
    if pos >= n:
        return pos, False
    ch = src[pos]
    if ch == "/" and pos + 1 < n and src[pos + 1] in ("/", "*"):
        return skip_ws_and_comments(src, pos), True
    if ch in ("r", "b") and (pos == 0 or not _is_ident_cont(src[pos - 1])):
        raw, end = try_read_rust_raw_string(src, pos)
        if raw is not None:
            return end, True
    if ch == '"':
        _, end = read_rust_cooked_string(src, pos)
        return end, True
    if ch in ("b", "c") and pos + 1 < n and src[pos + 1] == '"':
        if pos == 0 or not _is_ident_cont(src[pos - 1]):
            _, end = read_rust_cooked_string(src, pos)
            return end, True
    if ch == "'":
        # Distinguish char literals from lifetimes (`'static`).
        p = pos + 1
        if p < n and src[p] == "\\":
            p += 2
            while p < n and src[p] not in ("'", "\n") and p - pos <= 12:
                p += 1
            if p < n and src[p] == "'":
                return p + 1, True
        elif p + 1 < n and src[p] not in ("'", "\n") and src[p + 1] == "'":
            return p + 2, True
    return pos, False


def read_balanced(src: str, pos: int, open_ch: str, close_ch: str) -> tuple[str, int]:
    pos = skip_ws_and_comments(src, pos)
    n = len(src)
    if pos >= n or src[pos] != open_ch:
        raise ValueError(f"expected {open_ch!r} at offset {pos}")
    start = pos + 1
    pos = start
    depth = 1
    while pos < n and depth > 0:
        nxt, skipped = skip_rust_literal_or_comment(src, pos)
        if skipped:
            pos = nxt
            continue
        ch = src[pos]
        if ch == open_ch:
            depth += 1
        elif ch == close_ch:
            depth -= 1
            if depth == 0:
                return src[start:pos], pos + 1
        pos += 1
    raise ValueError(f"unbalanced {open_ch!r} starting at offset {start - 1}")


def split_top_level_commas(text: str) -> list[str]:
    parts: list[str] = []
    n = len(text)
    pos = 0
    start = 0
    depth = 0
    while pos < n:
        nxt, skipped = skip_rust_literal_or_comment(text, pos)
        if skipped:
            pos = nxt
            continue
        ch = text[pos]
        if ch in "([{":
            depth += 1
        elif ch in ")]}":
            depth = max(0, depth - 1)
        elif ch == "," and depth == 0:
            chunk = text[start:pos].strip()
            if chunk:
                parts.append(chunk)
            start = pos + 1
        pos += 1
    tail = text[start:n].strip()
    if tail:
        parts.append(tail)
    return parts


def find_call_args(body: str, callee: str) -> list[str]:
    """Return the parenthesized argument substring for every top-level call."""
    results: list[str] = []
    n = len(body)
    pos = 0
    clen = len(callee)
    while pos < n:
        nxt, skipped = skip_rust_literal_or_comment(body, pos)
        if skipped:
            pos = nxt
            continue
        if body.startswith(callee, pos):
            before_ok = pos == 0 or not _is_ident_cont(body[pos - 1])
            after = pos + clen
            after_ok = after >= n or not _is_ident_cont(body[after])
            if before_ok and after_ok:
                p = skip_ws_and_comments(body, after)
                if p < n and body[p] == "(":
                    inner, end = read_balanced(body, p, "(", ")")
                    results.append(inner)
                    pos = end
                    continue
        pos += 1
    return results


def parse_string_slice_expr(expr: str) -> list[str]:
    s = expr.strip()
    if s.startswith("&"):
        s = s[1:].strip()
    inner, _ = read_balanced(s, 0, "[", "]")
    return [read_rust_string(item, 0)[0] for item in split_top_level_commas(inner)]


def parse_include_str(expr: str) -> str | None:
    s = expr.strip()
    if not s.startswith("include_str!"):
        return None
    inner, _ = read_balanced(s, len("include_str!"), "(", ")")
    return read_rust_string(inner, 0)[0]


def parse_ident_slice_expr(expr: str) -> list[str]:
    s = expr.strip()
    if s.startswith("&"):
        s = s[1:].strip()
    inner, _ = read_balanced(s, 0, "[", "]")
    out: list[str] = []
    for item in split_top_level_commas(inner):
        ident, _ = read_rust_ident(item, 0)
        if ident is None:
            raise ValueError(f"expected identifier in slice element: {item!r}")
        out.append(ident)
    return out


# ---------------------------------------------------------------------------
# Data model
# ---------------------------------------------------------------------------

@dataclass(frozen=True)
class CompanionDll:
    output_name: str
    src_path: Path
    opt_flag: str = "-O2"
    extra_flags: tuple[str, ...] = ()
    rc_path: Path | None = None


@dataclass(frozen=True)
class MsvcLibSpec:
    dll: str
    symbols: str


@dataclass(frozen=True)
class TestCase:
    suite: str
    name: str
    full_name: str
    exe_stem: str
    build_kind: str  # "zig_c", "zig_cpp", "paired_driver", "paired_ime", "msvc_abi"
    src_path: Path | None = None
    src_inline: str | None = None
    src_prefix: str = ""
    header_kind: str = "none"  # "none", "core", "wine"
    extra_headers: tuple[tuple[str, str], ...] = ()
    libs: tuple[str, ...] = ()
    opt_flag: str = "-O2"
    werror: bool = False
    markers: tuple[str, ...] = ()
    default_timeout: float = DEFAULT_TIMEOUT_SECS
    companions: tuple[CompanionDll, ...] = ()
    needs_removable: bool = False
    exe_cases: tuple[str, ...] = ()  # renamed exe copies (zero_natural410)
    extra_kind: str = ""  # "", "cpu_topo", "wrong_arch_pe32"
    # MSVC ABI fields (`wine_abi_guests.rs`)
    msvc_ext: str = ""
    msvc_build: str = ""
    msvc_flags: tuple[str, ...] = ()
    msvc_libs: tuple[MsvcLibSpec, ...] = ()
    # Paired IME fields (`paired.rs`)
    ime_provider_path: Path | None = None
    ime_install_rc_path: Path | None = None
    ime_install_dll: bool = False
    # `wine-extensions` feature propagation (mirrors `compile_c_guest`)
    define_wine_extensions: bool = False
    # Optional per-case compile/run extensions (used by `gpu` and `e2e` suites).
    extra_c_flags: tuple[str, ...] = ()
    no_default_warnings: bool = False
    def_lib: tuple[str, str] | None = None
    extra_env: tuple[tuple[str, str], ...] = ()
    extra_runner_args: tuple[str, ...] = ()
    expected_exit_code: int = 0
    allow_forbidden: bool = False
    forbidden_markers: tuple[str, ...] = ()


@dataclass
class Toolchain:
    zig: Path | None
    clang: Path | None
    clangxx: Path | None
    lld_link: Path | None
    versions: dict[str, str] = field(default_factory=dict)


@dataclass(frozen=True)
class RunnerCaps:
    path: Path
    is_blood: bool
    has_no_jit: bool
    has_interp: bool
    has_jit: bool
    has_aot: bool
    has_no_aot: bool
    has_aot_dir: bool
    has_headless: bool
    has_removable_mount: bool


@dataclass
class TestResult:
    suite: str
    name: str
    full_name: str
    mode: str
    status: str  # "passed", "failed", "skipped", "compile_err", "timeout"
    failure_kind: str | None  # None, "compile_error", "runtime_error", "missing_marker", "timeout", "skipped"
    exit_code: int | None
    elapsed_ms: int
    cache_hit: bool
    reason: str | None = None
    tmp_dir: str | None = None
    output_tail: str | None = None


@dataclass(frozen=True)
class CompiledArtifacts:
    exe_name: str
    files: dict[str, Path]
    cache_hit: bool


# ---------------------------------------------------------------------------
# Discovery parsers
# ---------------------------------------------------------------------------

def _iter_rust_items(
    src: str,
) -> list[tuple[str, tuple[str, ...], list[str], str, str]]:
    """Scan top-level and `mod { ... }` items while skipping `macro_rules!`.

    Returns tuples of `(kind, mod_path, attrs, name, payload)` where:
      - `kind == "test"`:  `payload` is the function body inside `{ ... }`.
      - `kind == "macro"`: `name` is the macro identifier (without `!`),
                           `payload` is the argument text inside `(...)`.
    """
    items: list[tuple[str, tuple[str, ...], list[str], str, str]] = []
    n = len(src)

    def walk(start: int, end: int, mod_path: tuple[str, ...]) -> None:
        pos = start
        attrs: list[str] = []
        while pos < end:
            pos = skip_ws_and_comments(src, pos)
            if pos >= end:
                break
            if src.startswith("#[", pos):
                inner, pos = read_balanced(src, pos + 1, "[", "]")
                attrs.append(inner.strip())
                continue
            if src.startswith("#![", pos):
                _, pos = read_balanced(src, pos + 2, "[", "]")
                continue
            if src[pos] == ";":
                pos += 1
                attrs.clear()
                continue
            if src[pos] == "}":
                pos += 1
                continue
            if src[pos] in "{([":
                open_ch = src[pos]
                close = {"{": "}", "(": ")", "[": "]"}[open_ch]
                _, pos = read_balanced(src, pos, open_ch, close)
                if open_ch == "{":
                    attrs.clear()
                continue
            ident, ident_end = read_rust_ident(src, pos)
            if ident is None:
                nxt, skipped = skip_rust_literal_or_comment(src, pos)
                pos = nxt if skipped else pos + 1
                continue
            after = skip_ws_and_comments(src, ident_end)
            if ident == "macro_rules" and after < end and src[after] == "!":
                _, p = read_rust_ident(src, after + 1)
                p = skip_ws_and_comments(src, p)
                if p < end and src[p] in "{([":
                    close = {"{": "}", "(": ")", "[": "]"}[src[p]]
                    _, pos = read_balanced(src, p, src[p], close)
                else:
                    pos = p
                attrs.clear()
                continue
            if ident == "pub":
                p = after
                if p < end and src[p] == "(":
                    _, p = read_balanced(src, p, "(", ")")
                pos = p
                continue
            if ident == "mod":
                mname, p = read_rust_ident(src, after)
                p = skip_ws_and_comments(src, p)
                if mname and p < end and src[p] == "{":
                    body, pos = read_balanced(src, p, "{", "}")
                    body_start = p + 1
                    body_end = body_start + len(body)
                    walk(body_start, body_end, mod_path + (mname,))
                else:
                    semi = src.find(";", p)
                    pos = end if semi == -1 else semi + 1
                attrs.clear()
                continue
            if ident == "fn":
                fname, p = read_rust_ident(src, after)
                # Advance past optional generics/params/return type/where clause to `{` or `;`.
                while p < end and src[p] not in ("{", ";"):
                    nxt, skipped = skip_rust_literal_or_comment(src, p)
                    if skipped:
                        p = nxt
                        continue
                    if src[p] in "([":
                        close = ")" if src[p] == "(" else "]"
                        _, p = read_balanced(src, p, src[p], close)
                        continue
                    p += 1
                if p < end and src[p] == "{":
                    body, pos = read_balanced(src, p, "{", "}")
                    if fname and any(a == "test" for a in attrs):
                        items.append(("test", mod_path, list(attrs), fname, body))
                elif p < end and src[p] == ";":
                    pos = p + 1
                else:
                    pos = p
                attrs.clear()
                continue
            if ident in ("const", "static", "use", "type"):
                # Skip to terminating `;`, skipping string literals and `{}`.
                p = after
                while p < end and src[p] != ";":
                    nxt, skipped = skip_rust_literal_or_comment(src, p)
                    if skipped:
                        p = nxt
                        continue
                    if src[p] == "{":
                        _, p = read_balanced(src, p, "{", "}")
                        continue
                    p += 1
                pos = p + 1 if p < end else end
                attrs.clear()
                continue
            if after < end and src[after] == "!":
                p = skip_ws_and_comments(src, after + 1)
                if p < end and src[p] == "(":
                    inner, pos = read_balanced(src, p, "(", ")")
                    items.append(("macro", mod_path, list(attrs), ident, inner))
                    pos = skip_ws_and_comments(src, pos)
                    if pos < end and src[pos] == ";":
                        pos += 1
                elif p < end and src[p] in "{[":
                    close = "}" if src[p] == "{" else "]"
                    _, pos = read_balanced(src, p, src[p], close)
                else:
                    pos = p
                attrs.clear()
                continue
            pos = ident_end

    walk(0, n, ())
    return items


def _parse_str_consts(src: str) -> dict[str, str]:
    consts: dict[str, str] = {}
    pat = re.compile(r"^\s*(?:pub\s+)?const\s+([A-Z0-9_]+)\s*:\s*&str\s*=", re.MULTILINE)
    for m in pat.finditer(src):
        val, _ = read_rust_string(src, m.end())
        consts[m.group(1)] = val
    return consts


def discover_os_suite(tests_dir: Path, wine_extensions: bool) -> list[TestCase]:
    rs_path = tests_dir / "os_guest_corpus.rs"
    src = rs_path.read_text(encoding="utf-8")
    consts = _parse_str_consts(src)
    cases: list[TestCase] = []

    for kind, _mod_path, _attrs, name, body in _iter_rust_items(src):
        if kind != "test":
            continue
        core_calls = find_call_args(body, "run_core_guest")
        if core_calls:
            args = split_top_level_commas(core_calls[0])
            exe_stem = read_rust_string(args[0], 0)[0]
            rel_src = parse_include_str(args[1])
            if rel_src is None:
                raise ValueError(f"os_guest_corpus.rs:{name}: expected include_str!")
            libs = tuple(parse_string_slice_expr(args[2]))
            cases.append(
                TestCase(
                    suite="os",
                    name=name,
                    full_name=name,
                    exe_stem=exe_stem,
                    build_kind="zig_c",
                    src_path=(tests_dir / rel_src).resolve(),
                    header_kind="core",
                    libs=libs,
                    markers=(f"PASS {exe_stem}",),
                    define_wine_extensions=wine_extensions,
                )
            )
            continue

        c_calls = find_call_args(body, "compile_c_guest")
        cpp_calls = find_call_args(body, "compile_cpp_guest")
        if c_calls:
            build_kind = "zig_c"
            c_args = split_top_level_commas(c_calls[0])
        elif cpp_calls:
            build_kind = "zig_cpp"
            c_args = split_top_level_commas(cpp_calls[0])
        else:
            raise ValueError(f"os_guest_corpus.rs:{name}: no compile call found")

        exe_stem = read_rust_string(c_args[2], 0)[0]
        src_expr = c_args[3].strip()
        rel_src = parse_include_str(src_expr)
        src_path: Path | None = None
        src_inline: str | None = None
        if rel_src is not None:
            src_path = (tests_dir / rel_src).resolve()
        elif src_expr in consts:
            src_inline = consts[src_expr]
        else:
            raise ValueError(f"os_guest_corpus.rs:{name}: unresolved source {src_expr!r}")
        libs = tuple(parse_string_slice_expr(c_args[4]))

        run_calls = find_call_args(body, "run_guest_both_modes")
        if not run_calls:
            raise ValueError(f"os_guest_corpus.rs:{name}: missing run_guest_both_modes")
        r_args = split_top_level_commas(run_calls[0])
        markers = tuple(parse_string_slice_expr(r_args[3]))

        header_kind = "core" if "check.h" in body else "none"
        companions: list[CompanionDll] = []
        if "notify_fixture.dll" in body:
            companions.append(
                CompanionDll(
                    output_name="notify_fixture.dll",
                    src_path=(tests_dir / "os_guests/notify_dll.c").resolve(),
                    opt_flag="-O2",
                )
            )
        extra_kind = ""
        if name == "guest_cpu_topology_and_cross_thread_priority":
            extra_kind = "cpu_topo"
        elif name == "guest_wrong_arch_pe32_fallback_and_prewarm":
            extra_kind = "wrong_arch_pe32"

        cases.append(
            TestCase(
                suite="os",
                name=name,
                full_name=name,
                exe_stem=exe_stem,
                build_kind=build_kind,
                src_path=src_path,
                src_inline=src_inline,
                header_kind=header_kind,
                libs=libs,
                markers=markers,
                companions=tuple(companions),
                extra_kind=extra_kind,
                define_wine_extensions=(wine_extensions and build_kind == "zig_c"),
            )
        )
    return cases


def _c_string_literal(text: str) -> str:
    """Format an ASCII string as a C literal matching Rust `{:?}` output."""
    out = ['"']
    for ch in text:
        code = ord(ch)
        if ch == "\\":
            out.append("\\\\")
        elif ch == '"':
            out.append('\\"')
        elif ch == "\n":
            out.append("\\n")
        elif ch == "\r":
            out.append("\\r")
        elif ch == "\t":
            out.append("\\t")
        elif 0x20 <= code <= 0x7E:
            out.append(ch)
        else:
            out.append(f"\\x{code:02x}")
    out.append('"')
    return "".join(out)


def generate_wine_stubs_header(tsv_path: Path) -> tuple[str, int]:
    """Generate `wine-stubs.h` matching `wine_stub_exceptions.rs` exactly."""
    lines = tsv_path.read_text(encoding="utf-8").splitlines()
    if not lines or lines[0] != "module\tsymbol\tordinal\troute\ttarget":
        raise ValueError(f"{tsv_path}: unexpected header {lines[0] if lines else '<empty>'!r}")
    rows_out: list[str] = []
    count = 0
    for lineno, line in enumerate(lines[1:], start=2):
        fields = line.split("\t")
        if len(fields) != 5:
            raise ValueError(f"{tsv_path}:{lineno}: expected 5 fields, got {len(fields)}")
        module, key, slot, kind, target = fields
        if kind not in ("stub", "syscall"):
            continue
        syscall = kind == "syscall"
        if slot == "-":
            ordinal: int | None = None
        else:
            ordinal = int(slot)
            if ordinal <= 0 or ordinal > 0xFFFF or str(ordinal) != slot:
                raise ValueError(f"{tsv_path}:{lineno}: invalid ordinal {slot!r}")
        hidden = key.startswith("#")
        if hidden:
            if ordinal is None or key[1:] != slot:
                raise ValueError(f"{tsv_path}:{lineno}: malformed hidden key {key!r}")
            key_c = "NULL"
            if target == "-":
                target_name: str | None = None
            else:
                target_name = target
        else:
            if target != "=":
                raise ValueError(f"{tsv_path}:{lineno}: expected '=' target, got {target!r}")
            key_c = _c_string_literal(key)
            target_name = key
        if syscall:
            if hidden or not module.endswith(".dll"):
                raise ValueError(f"{tsv_path}:{lineno}: invalid syscall row")
            module_c = module[: -len(".dll")]
        else:
            module_c = module
        if target_name is not None:
            target_c = _c_string_literal(target_name)
        else:
            assert ordinal is not None
            target_c = f"MAKEINTRESOURCEA({ordinal})"
        rows_out.append(
            f"{{{_c_string_literal(module)}, {key_c}, {_c_string_literal(module_c)}, "
            f"{target_c}, {ordinal or 0}, {1 if syscall else 0}}},\n"
        )
        count += 1
    if count == 0:
        raise ValueError(f"{tsv_path}: no stub/syscall rows found")
    return "".join(rows_out), count


def discover_stubs_suite(repo_root: Path, tests_dir: Path, wine_extensions: bool) -> list[TestCase]:
    header_text, count = generate_wine_stubs_header(repo_root / "db/wine12_exports.tsv")
    src_path = (tests_dir / "os_guests/wine/ordinal_pass/exception/exception_wine_stub.c").resolve()
    return [
        TestCase(
            suite="stubs",
            name="wine_stub_exceptions",
            full_name="wine_stub_exceptions",
            exe_stem="wine_stub_exceptions",
            build_kind="zig_c",
            src_path=src_path,
            src_prefix="#define CHECK_ALL_WINE_STUBS\n",
            header_kind="wine",
            extra_headers=(("wine-stubs.h", header_text),),
            markers=(f"PASS wine_stub_exceptions {count}",),
            default_timeout=STUBS_TIMEOUT_SECS,
            define_wine_extensions=wine_extensions,
        )
    ]


def discover_abi_suite(tests_dir: Path) -> list[TestCase]:
    rs_path = tests_dir / "wine_abi_guests.rs"
    src = rs_path.read_text(encoding="utf-8")

    # Parse `const NAME: Library = ("dll", "..." | include_str!("..."));`
    libs_map: dict[str, MsvcLibSpec] = {}
    lib_pat = re.compile(r"const\s+([A-Z0-9_]+)\s*:\s*Library\s*=")
    for m in lib_pat.finditer(src):
        tuple_inner, _ = read_balanced(src, m.end(), "(", ")")
        parts = split_top_level_commas(tuple_inner)
        if len(parts) != 2:
            raise ValueError(f"wine_abi_guests.rs: bad Library const {m.group(1)}")
        dll = read_rust_string(parts[0], 0)[0]
        rel = parse_include_str(parts[1])
        if rel is not None:
            symbols = (tests_dir / rel).read_text(encoding="utf-8")
        else:
            symbols = read_rust_string(parts[1], 0)[0]
        libs_map[m.group(1)] = MsvcLibSpec(dll=dll, symbols=symbols)
    if "KERNEL" not in libs_map:
        raise ValueError("wine_abi_guests.rs: missing KERNEL Library definition")
    kernel_lib = libs_map["KERNEL"]

    msvc_dir = tests_dir / "os_guests/wine_abi/msvc"
    cases: list[TestCase] = []
    for kind, _mod_path, _attrs, macro_name, inner in _iter_rust_items(src):
        if kind != "macro" or macro_name != "fixture":
            continue
        args = split_top_level_commas(inner)
        if len(args) != 6:
            raise ValueError(f"wine_abi_guests.rs: expected 6 fixture! args, got {len(args)}")
        name, _ = read_rust_ident(args[0], 0)
        assert name is not None
        ext = read_rust_string(args[1], 0)[0]
        marker = read_rust_string(args[2], 0)[0]
        build, _ = read_rust_ident(args[3], 0)
        assert build is not None
        flags = tuple(parse_string_slice_expr(args[4]))
        lib_names = parse_ident_slice_expr(args[5])
        msvc_libs = (kernel_lib,) + tuple(libs_map[ln] for ln in lib_names)
        cases.append(
            TestCase(
                suite="abi",
                name=name,
                full_name=name,
                exe_stem=name,
                build_kind="msvc_abi",
                src_path=(msvc_dir / f"{name}{ext}").resolve(),
                markers=(marker,),
                msvc_ext=ext,
                msvc_build=build,
                msvc_flags=flags,
                msvc_libs=msvc_libs,
            )
        )
    return cases


def _has_wine_extensions_cfg(attrs: list[str]) -> bool:
    for a in attrs:
        compact = "".join(ch for ch in a if not ch.isspace())
        if 'cfg(feature="wine-extensions")' in compact:
            return True
    return False


def _discover_wine_mod_file(
    rs_path: Path,
    base_dir: Path,
    mod_prefix: str,
    wine_extensions: bool,
) -> list[TestCase]:
    src = rs_path.read_text(encoding="utf-8")
    cases: list[TestCase] = []
    for kind, mod_path, attrs, ident, payload in _iter_rust_items(src):
        if _has_wine_extensions_cfg(attrs) and not wine_extensions:
            continue
        scope = "::".join((mod_prefix,) + mod_path)
        if kind == "macro" and ident == "guest":
            args = split_top_level_commas(payload)
            sub_dir, _ = read_rust_ident(args[0], 0)
            name, _ = read_rust_ident(args[1], 0)
            assert sub_dir is not None and name is not None
            libs = tuple(read_rust_string(a, 0)[0] for a in args[2:])
            cases.append(
                TestCase(
                    suite="wine",
                    name=name,
                    full_name=f"{scope}::{name}",
                    exe_stem=name,
                    build_kind="zig_c",
                    src_path=(base_dir / sub_dir / f"{name}.c").resolve(),
                    header_kind="wine",
                    libs=libs,
                    markers=(f"PASS {name}",),
                    define_wine_extensions=wine_extensions,
                )
            )
        elif kind == "macro" and ident == "facet_slot":
            args = split_top_level_commas(payload)
            name, _ = read_rust_ident(args[0], 0)
            assert name is not None
            provider = args[1].strip()
            slot = args[2].strip()
            prefix = f"#define FACET_PROVIDER {provider}\n#define FACET_SLOT {slot}\n"
            cases.append(
                TestCase(
                    suite="wine",
                    name=name,
                    full_name=f"{scope}::{name}",
                    exe_stem="msvcp_locale_purecall",
                    build_kind="zig_c",
                    src_path=(base_dir / "msvcp/msvcp_locale_purecall.c").resolve(),
                    src_prefix=prefix,
                    header_kind="wine",
                    markers=("PASS msvcp_locale_purecall",),
                    define_wine_extensions=wine_extensions,
                )
            )
        elif kind == "macro" and ident == "fh4":
            args = split_top_level_commas(payload)
            name, _ = read_rust_ident(args[0], 0)
            assert name is not None
            feature = read_rust_string(args[1], 0)[0]
            cases.append(
                TestCase(
                    suite="wine",
                    name=name,
                    full_name=f"{scope}::{name}",
                    exe_stem="ucrt_fh4",
                    build_kind="zig_c",
                    src_path=(base_dir / "ucrt/ucrt_fh4.c").resolve(),
                    src_prefix=f"#define {feature} 1\n",
                    header_kind="wine",
                    markers=("PASS ucrt_fh4",),
                    define_wine_extensions=wine_extensions,
                )
            )
        elif kind == "macro" and ident == "first_bind":
            args = split_top_level_commas(payload)
            name, _ = read_rust_ident(args[0], 0)
            assert name is not None
            entry = args[1].strip()
            prefix = f'#define FIRST {entry}\n#define TEST_NAME "{name}"\n'
            cases.append(
                TestCase(
                    suite="wine",
                    name=name,
                    full_name=f"{scope}::{name}",
                    exe_stem=name,
                    build_kind="zig_c",
                    src_path=(base_dir / "providers/zero_bind623.c").resolve(),
                    src_prefix=prefix,
                    header_kind="wine",
                    markers=(f"PASS {name}",),
                    define_wine_extensions=wine_extensions,
                )
            )
        elif kind == "test":
            c_calls = find_call_args(payload, "compile_c_guest")
            r_calls = find_call_args(payload, "run_guest_both_modes")
            if not c_calls or not r_calls:
                raise ValueError(f"{rs_path}:{ident}: unsupported standalone test")
            c_args = split_top_level_commas(c_calls[0])
            exe_stem = read_rust_string(c_args[2], 0)[0]
            rel_src = parse_include_str(c_args[3])
            if rel_src is None:
                raise ValueError(f"{rs_path}:{ident}: expected include_str!")
            libs = tuple(parse_string_slice_expr(c_args[4]))
            r_args = split_top_level_commas(r_calls[0])
            markers = tuple(parse_string_slice_expr(r_args[3]))

            needs_removable = 'join("removable")' in payload
            companions: list[CompanionDll] = []
            dll_pat = re.compile(
                r'\(\s*"([^"]+)"\s*,\s*include_str!\s*\(\s*"([^"]+)"\s*\)\s*\)'
            )
            for dm in dll_pat.finditer(payload):
                stem, dll_rel = dm.group(1), dm.group(2)
                companions.append(
                    CompanionDll(
                        output_name=f"{stem}.dll",
                        src_path=(base_dir / dll_rel).resolve(),
                        opt_flag="-O2",
                        extra_flags=("-Wall", "-Wextra"),
                    )
                )
            exe_cases: tuple[str, ...] = ()
            case_m = re.search(r"for\s+case\s+in\s*(\[[^\]]+\])", payload)
            if case_m:
                exe_cases = tuple(parse_string_slice_expr(case_m.group(1)))

            cases.append(
                TestCase(
                    suite="wine",
                    name=ident,
                    full_name=f"{scope}::{ident}",
                    exe_stem=exe_stem,
                    build_kind="zig_c",
                    src_path=(base_dir / rel_src).resolve(),
                    header_kind="wine",
                    libs=libs,
                    markers=markers,
                    companions=tuple(companions),
                    needs_removable=needs_removable,
                    exe_cases=exe_cases,
                    define_wine_extensions=wine_extensions,
                )
            )
    return cases


def _discover_paired(tests_dir: Path) -> list[TestCase]:
    base_dir = tests_dir / "os_guests/wine_abi"
    rs_path = base_dir / "paired.rs"
    src = rs_path.read_text(encoding="utf-8")
    cases: list[TestCase] = []
    for kind, _mod_path, _attrs, name, body in _iter_rust_items(src):
        if kind != "test":
            continue
        drv_calls = find_call_args(body, "driver")
        if drv_calls:
            args = split_top_level_commas(drv_calls[0])
            tname = read_rust_string(args[0], 0)[0]
            guest_rel = parse_include_str(args[1])
            provider = read_rust_string(args[2], 0)[0]
            drv_rel = parse_include_str(args[3])
            assert guest_rel is not None and drv_rel is not None
            rc_expr = args[4].strip()
            rc_path: Path | None = None
            if rc_expr.startswith("Some"):
                some_inner, _ = read_balanced(rc_expr, len("Some"), "(", ")")
                rc_rel = parse_include_str(some_inner)
                assert rc_rel is not None
                rc_path = (base_dir / rc_rel).resolve()
            cases.append(
                TestCase(
                    suite="wine",
                    name=name,
                    full_name=f"paired::{name}",
                    exe_stem=tname,
                    build_kind="paired_driver",
                    src_path=(base_dir / guest_rel).resolve(),
                    header_kind="wine",
                    libs=("advapi32", "user32"),
                    opt_flag="-O1",
                    werror=True,
                    markers=(f"{tname} OK",),
                    companions=(
                        CompanionDll(
                            output_name=provider,
                            src_path=(base_dir / drv_rel).resolve(),
                            opt_flag="-O1",
                            extra_flags=("-Wall", "-Wextra", "-Werror"),
                            rc_path=rc_path,
                        ),
                    ),
                )
            )
            continue
        ime_calls = find_call_args(body, "ime")
        if ime_calls:
            args = split_top_level_commas(ime_calls[0])
            tname = read_rust_string(args[0], 0)[0]
            guest_rel = parse_include_str(args[1])
            marker = read_rust_string(args[2], 0)[0]
            assert guest_rel is not None
            is_install = tname == "imm_install"
            cases.append(
                TestCase(
                    suite="wine",
                    name=name,
                    full_name=f"paired::{name}",
                    exe_stem=tname,
                    build_kind="paired_ime",
                    src_path=(base_dir / guest_rel).resolve(),
                    header_kind="wine",
                    libs=("user32",),
                    opt_flag="-O1",
                    werror=True,
                    markers=(marker,),
                    ime_provider_path=(base_dir / "ime_provider.c").resolve(),
                    ime_install_rc_path=(
                        (base_dir / "ime_install.rc").resolve() if is_install else None
                    ),
                    ime_install_dll=is_install,
                )
            )
            continue
        raise ValueError(f"paired.rs:{name}: unsupported test body")
    return cases


def discover_wine_suite(tests_dir: Path, wine_extensions: bool) -> list[TestCase]:
    cases: list[TestCase] = []
    cases.extend(
        _discover_wine_mod_file(
            tests_dir / "os_guests/wine/mod.rs",
            tests_dir / "os_guests/wine",
            "bindings",
            wine_extensions,
        )
    )
    cases.extend(
        _discover_wine_mod_file(
            tests_dir / "os_guests/wine/ordinal_pass/mod.rs",
            tests_dir / "os_guests/wine/ordinal_pass",
            "ordinal_pass",
            wine_extensions,
        )
    )
    cases.extend(_discover_paired(tests_dir))
    return cases


def _parse_u32_slice_const(src: str, const_name: str) -> list[str] | None:
    pat = re.compile(
        rf"^\s*(?:pub\s+)?const\s+{re.escape(const_name)}\s*:\s*&\s*\[\s*u32\s*\]\s*=",
        re.MULTILINE,
    )
    m = pat.search(src)
    if not m:
        return None
    pos = skip_ws_and_comments(src, m.end())
    if pos < len(src) and src[pos] == "&":
        pos += 1
    inner, _ = read_balanced(src, pos, "[", "]")
    words: list[str] = []
    for item in split_top_level_commas(inner):
        tok = item.split("//", 1)[0].strip().replace("_", "")
        if tok:
            words.append(tok if tok.endswith("u") else f"{tok}u")
    return words if words else None


def discover_gpu_suite(repo_root: Path, tests_dir: Path) -> list[TestCase]:
    """Discover standalone GPU E2E C guest fixtures when their files exist."""
    cases: list[TestCase] = []

    # 1. `d3d12_e2e` (`d3d12/triangle_compute.c`)
    d3d12_c = tests_dir / "d3d12/triangle_compute.c"
    if d3d12_c.is_file():
        markers: tuple[str, ...] = (
            "D3D12_E2E: device+queue+fence created",
            "D3D12_E2E: graphics+compute PSOs created",
            "D3D12_E2E: fence signaled value=1",
            "D3D12_E2E: pixels corner=(0,64,255,255) center=(0,255,0,255) far=(0,64,255,255)",
            "D3D12_E2E: compute dispatch verified (64/64 float4 exact match)",
            "D3D12_E2E: PASS ALL",
        )
        d3d12_rs = tests_dir / "d3d12_e2e.rs"
        if d3d12_rs.is_file():
            rs_src = d3d12_rs.read_text(encoding="utf-8")
            calls = find_call_args(rs_src, "run_guest_both_modes")
            if calls:
                r_args = split_top_level_commas(calls[0])
                if len(r_args) >= 4:
                    markers = tuple(parse_string_slice_expr(r_args[3]))
        cases.append(
            TestCase(
                suite="gpu",
                name="d3d12_e2e_triangle_and_compute",
                full_name="d3d12_e2e::d3d12_e2e_triangle_and_compute",
                exe_stem="d3d12_e2e_guest",
                build_kind="zig_c",
                src_path=d3d12_c.resolve(),
                libs=("d3d12", "kernel32"),
                markers=markers,
                default_timeout=60.0,
                extra_env=(("PORT_SHADER_COMPILER", "native"),),
            )
        )

    # 2. `d3d11_e2e` standalone inline stress guest (other d3d11_e2e/*.c files
    #    require Rust `dxil_metal::dxbc::build_container` or external SDL2).
    d3d11_rs = tests_dir / "d3d11_e2e.rs"
    if d3d11_rs.is_file():
        d3d11_consts = _parse_str_consts(d3d11_rs.read_text(encoding="utf-8"))
        stress_src = d3d11_consts.get("STRESS_GUEST_C_SOURCE")
        if stress_src:
            cases.append(
                TestCase(
                    suite="gpu",
                    name="d3d11_e2e_stress_4096",
                    full_name="d3d11_e2e::d3d11_e2e_stress_4096",
                    exe_stem="d3d11_stress_4096",
                    build_kind="zig_c",
                    src_inline=stress_src,
                    libs=("d3d11", "dxgi", "user32", "kernel32", "uuid"),
                    markers=(
                        "D3D11_STRESS: center=(0,255,255,255)",
                        "D3D11_STRESS: PASS",
                    ),
                    default_timeout=90.0,
                    extra_env=(("PORT_SHADER_COMPILER", "native"),),
                )
            )

    # 3. `vulkan_e2e` headless guest (synthesizes `shader_words.h` from plain
    #    u32 SPIR-V fixture arrays + `vulkan/compute.h` + `vulkan-1.def`).
    vk_rs = tests_dir / "vulkan_e2e.rs"
    vk_compute_h = tests_dir / "vulkan/compute.h"
    vk_comp_rs = repo_root / "crates/dxil-metal/tests/fixtures/vulkan_compute.rs"
    vk_frag_rs = repo_root / "crates/dxil-metal/tests/fixtures/vulkan_fragment.rs"
    if vk_rs.is_file() and vk_compute_h.is_file() and vk_comp_rs.is_file() and vk_frag_rs.is_file():
        vk_consts = _parse_str_consts(vk_rs.read_text(encoding="utf-8"))
        vk_c = vk_consts.get("VULKAN_E2E_C")
        vk_def = vk_consts.get("VULKAN_DEF")
        comp_words = _parse_u32_slice_const(vk_comp_rs.read_text(encoding="utf-8"), "COMPUTE")
        frag_words = _parse_u32_slice_const(vk_frag_rs.read_text(encoding="utf-8"), "FRAGMENT")
        if vk_c and vk_def and comp_words and frag_words:
            shader_words_h = (
                f"static const uint32_t COMPUTE_SPV[] = {{{','.join(comp_words)}}};\n"
                f"static const uint32_t FRAG_SPV[] = {{{','.join(frag_words)}}};\n"
            )
            cases.append(
                TestCase(
                    suite="gpu",
                    name="vulkan_e2e_headless",
                    full_name="vulkan_e2e::vulkan_e2e_headless",
                    exe_stem="vulkan_e2e",
                    build_kind="zig_c",
                    src_inline=vk_c,
                    extra_headers=(
                        ("shader_words.h", shader_words_h),
                        ("compute.h", vk_compute_h.read_text(encoding="utf-8")),
                    ),
                    libs=("user32", "kernel32"),
                    markers=("VK_E2E_START", "VK_E2E_PASS"),
                    default_timeout=90.0,
                    no_default_warnings=True,
                    def_lib=("vulkan-1.def", vk_def),
                    extra_env=(("AW2_NO_ACTIVATE", "1"),),
                )
            )

    # 4. `opengl_e2e` (`opengl/guest.c`, freestanding Win64 C11)
    gl_c = tests_dir / "opengl/guest.c"
    if gl_c.is_file():
        gl_base_flags = (
            "-std=c11",
            "-ffreestanding",
            "-fno-stack-protector",
            "-nostdlib",
            "-Wl,-e,mainCRTStartup",
            "-Wl,--subsystem,console",
        )
        cases.append(
            TestCase(
                suite="gpu",
                name="opengl_e2e_wgl_default",
                full_name="opengl_e2e::opengl_e2e_wgl_default",
                exe_stem="opengl_guest_1",
                build_kind="zig_c",
                src_path=gl_c.resolve(),
                libs=("opengl32", "gdi32", "kernel32"),
                opt_flag="-O1",
                markers=("WGL_DEFAULT_OK", "WGL_FIXED_OK"),
                default_timeout=120.0,
                extra_c_flags=(*gl_base_flags, "-DCASE=1"),
                no_default_warnings=True,
                extra_env=(("AW2_NO_ACTIVATE", "1"),),
            )
        )
        cases.append(
            TestCase(
                suite="gpu",
                name="opengl_e2e_wgl_programmable",
                full_name="opengl_e2e::opengl_e2e_wgl_programmable",
                exe_stem="opengl_guest_0",
                build_kind="zig_c",
                src_path=gl_c.resolve(),
                libs=("opengl32", "gdi32", "kernel32"),
                opt_flag="-O1",
                markers=(
                    "WGL_DRAW_OK",
                    "WGL_COMPUTE_OK",
                    "WGL_STRIP_OK",
                    "WGL_FIXED_OK",
                    "WGL_REPLAYABLE_OK",
                ),
                default_timeout=120.0,
                extra_c_flags=(*gl_base_flags, "-DCASE=0"),
                no_default_warnings=True,
                extra_env=(("AW2_NO_ACTIVATE", "1"), ("PORT_GL_PROGRAMMABLE", "1")),
            )
        )

    # 5. `sm13_e2e` standalone guests (`policy.c`, `d3d8.c`, `d3d9.c`; `yuv.c`
    #    and `blit.c` require external SDL2/ANGLE sources).
    sm13_dir = tests_dir / "sm13_guests"
    sm13_check = sm13_dir / "check.h"
    sm13_dev9 = sm13_dir / "device9.h"
    if sm13_check.is_file():
        check_txt = sm13_check.read_text(encoding="utf-8")
        dev9_txt = sm13_dev9.read_text(encoding="utf-8") if sm13_dev9.is_file() else None
        sm13_specs = (
            ("sm13_policy", "policy.c", True, "#define EXPECT_NATIVE 1\n#define EXPECT_SEALED 0\n", ("SM13 POLICY PASS",)),
            (
                "sm13_d3d8",
                "d3d8.c",
                False,
                "",
                (
                    "SM13 D3D8 PASS",
                    "SM13 D3D8 clipped clears and masked redraw verified",
                    "needs a live programmable pixel shader",
                ),
            ),
            (
                "sm13_d3d9",
                "d3d9.c",
                True,
                "",
                (
                    "SM13 D3D9 PASS",
                    "SM13 D3D9 clipped clears and additive redraw verified",
                    "render target is also a sampled texture",
                    "outside declared minimum",
                    "stream 0 instancing",
                    "cannot mix SM3",
                    "D3DRS_ZENABLE",
                ),
            ),
        )
        for name, rel_c, needs_d3d9, prefix, mk in sm13_specs:
            c_path = sm13_dir / rel_c
            if not c_path.is_file() or (needs_d3d9 and dev9_txt is None):
                continue
            hdrs: tuple[tuple[str, str], ...] = (
                (("check.h", check_txt), ("device9.h", dev9_txt))
                if needs_d3d9 and dev9_txt is not None
                else (("check.h", check_txt),)
            )
            cases.append(
                TestCase(
                    suite="gpu",
                    name=name,
                    full_name=f"sm13_e2e::{name}",
                    exe_stem=name,
                    build_kind="zig_c",
                    src_path=c_path.resolve(),
                    src_prefix=prefix,
                    extra_headers=hdrs,
                    libs=("d3d9", "kernel32") if needs_d3d9 else ("kernel32",),
                    markers=mk,
                    default_timeout=90.0,
                    extra_env=(("PORT_SHADER_COMPILER", "native"),),
                )
            )

    # 6. Optional standalone `.c` overrides placed directly under `os_guests/`.
    for stem in ("d3d12_e2e", "d3d11_e2e", "vulkan_e2e", "opengl_e2e", "sm13_e2e"):
        cand = tests_dir / "os_guests" / f"{stem}.c"
        if cand.is_file():
            cases.append(
                TestCase(
                    suite="gpu",
                    name=f"{stem}_standalone",
                    full_name=f"{stem}::{stem}_standalone",
                    exe_stem=stem,
                    build_kind="zig_c",
                    src_path=cand.resolve(),
                    header_kind="core",
                    libs=("kernel32",),
                    markers=(f"PASS {stem}",),
                    default_timeout=90.0,
                )
            )

    return cases


def discover_e2e_suite(tests_dir: Path) -> list[TestCase]:
    """Discover standalone runtime E2E C guest fixtures when their files exist.

    Note: `create_process_guest.rs` and `run_limits_and_json.rs` currently
    assemble raw PE bytes inline in Rust; they are included automatically if
    standalone `.c` counterparts are placed under `crates/port-loader/tests/os_guests/`.
    """
    cases: list[TestCase] = []

    fl_rs = tests_dir / "fail_loudly_e2e.rs"
    if fl_rs.is_file():
        fl_consts = _parse_str_consts(fl_rs.read_text(encoding="utf-8"))
        nt_src = fl_consts.get("GUEST_NTSYSCALL_C")
        if nt_src:
            cases.append(
                TestCase(
                    suite="e2e",
                    name="fail_loudly_ntsyscall",
                    full_name="fail_loudly_e2e::fail_loudly_ntsyscall",
                    exe_stem="ntsyscall_guest",
                    build_kind="zig_c",
                    src_inline=nt_src,
                    libs=("kernel32",),
                    markers=("NTSYSCALL_E2E: PASS ALL",),
                )
            )
        unimpl_src = fl_consts.get("GUEST_UNIMPL_OP_C")
        if unimpl_src:
            cases.append(
                TestCase(
                    suite="e2e",
                    name="fail_loudly_unimpl_op_default",
                    full_name="fail_loudly_e2e::fail_loudly_unimpl_op_default",
                    exe_stem="unimpl_op_guest",
                    build_kind="zig_c",
                    src_inline=unimpl_src,
                    libs=("kernel32",),
                    markers=("UNIMPLEMENTED mnemonic Rdpkru",),
                    expected_exit_code=86,
                    allow_forbidden=True,
                    forbidden_markers=("SURVIVED_UNIMPL_OP",),
                )
            )
            cases.append(
                TestCase(
                    suite="e2e",
                    name="fail_loudly_unimpl_op_opt_out",
                    full_name="fail_loudly_e2e::fail_loudly_unimpl_op_opt_out",
                    exe_stem="unimpl_op_guest",
                    build_kind="zig_c",
                    src_inline=unimpl_src,
                    libs=("kernel32",),
                    markers=("SURVIVED_UNIMPL_OP",),
                    extra_env=(("PORT_FAIL_ON_UNIMPL_OP", "0"),),
                    allow_forbidden=True,
                )
            )
        com_src = fl_consts.get("GUEST_COM_TRAP_C")
        if com_src:
            cases.append(
                TestCase(
                    suite="e2e",
                    name="fail_loudly_com_trap",
                    full_name="fail_loudly_e2e::fail_loudly_com_trap",
                    exe_stem="com_trap_guest",
                    build_kind="zig_c",
                    src_inline=com_src,
                    libs=("dxgi", "ole32", "kernel32", "uuid"),
                    markers=("UNIMPLEMENTED IDXGIOutput6::GetGammaControlCapabilities",),
                    expected_exit_code=0x39,
                    allow_forbidden=True,
                )
            )

    sr_rs = tests_dir / "stub_report_e2e.rs"
    if sr_rs.is_file():
        sr_consts = _parse_str_consts(sr_rs.read_text(encoding="utf-8"))
        clean_src = sr_consts.get("CLEAN_WIN32_GUEST_C")
        if clean_src:
            cases.append(
                TestCase(
                    suite="e2e",
                    name="stub_report_clean_win32",
                    full_name="stub_report_e2e::stub_report_clean_win32",
                    exe_stem="clean_win32_guest",
                    build_kind="zig_c",
                    src_inline=clean_src,
                    libs=("ws2_32", "crypt32", "advapi32", "dbghelp", "user32", "oleaut32", "kernel32"),
                    markers=("GUEST_WIN32_PASS",),
                )
            )
        stub_src = sr_consts.get("STUB_HITTING_GUEST_C")
        if stub_src:
            cases.append(
                TestCase(
                    suite="e2e",
                    name="stub_report_stub_hit",
                    full_name="stub_report_e2e::stub_report_stub_hit",
                    exe_stem="stub_hit_guest",
                    build_kind="zig_c",
                    src_inline=stub_src,
                    libs=("ws2_32", "user32", "kernel32"),
                    markers=("GUEST_STUBS_DONE",),
                )
            )
        cred_src = sr_consts.get("CRED_WRITER_GUEST_C")
        if cred_src:
            cases.append(
                TestCase(
                    suite="e2e",
                    name="stub_report_cred_writer",
                    full_name="stub_report_e2e::stub_report_cred_writer",
                    exe_stem="cred_writer",
                    build_kind="zig_c",
                    src_inline=cred_src,
                    libs=("advapi32", "crypt32", "kernel32"),
                    markers=("CRED_WRITER_PASS",),
                )
            )

    for stem in ("create_process_guest", "fail_loudly_e2e", "run_limits_and_json", "stub_report_e2e"):
        cand = tests_dir / "os_guests" / f"{stem}.c"
        if cand.is_file():
            cases.append(
                TestCase(
                    suite="e2e",
                    name=stem,
                    full_name=f"{stem}::{stem}",
                    exe_stem=stem,
                    build_kind="zig_c",
                    src_path=cand.resolve(),
                    header_kind="core",
                    libs=("kernel32",),
                    markers=(f"PASS {stem}",),
                )
            )

    return cases


def discover_suites(
    repo_root: Path, selected: tuple[str, ...], wine_extensions: bool
) -> list[TestCase]:
    tests_dir = repo_root / "crates/port-loader/tests"
    out: list[TestCase] = []
    for suite in selected:
        if suite == "os":
            out.extend(discover_os_suite(tests_dir, wine_extensions))
        elif suite == "stubs":
            out.extend(discover_stubs_suite(repo_root, tests_dir, wine_extensions))
        elif suite == "abi":
            out.extend(discover_abi_suite(tests_dir))
        elif suite == "wine":
            out.extend(discover_wine_suite(tests_dir, wine_extensions))
        elif suite == "gpu":
            out.extend(discover_gpu_suite(repo_root, tests_dir))
        elif suite == "e2e":
            out.extend(discover_e2e_suite(tests_dir))
        else:
            raise ValueError(f"unknown suite: {suite}")
    return out


# ---------------------------------------------------------------------------
# Toolchain & runner probing
# ---------------------------------------------------------------------------

def _resolve_tool(
    explicit: str | None, env_var: str, exe_name: str, fallbacks: tuple[str, ...]
) -> Path | None:
    if explicit:
        p = Path(os.path.expanduser(explicit))
        return p if p.is_file() else None
    env_val = os.environ.get(env_var, "").strip()
    if env_val:
        p = Path(os.path.expanduser(env_val))
        if p.is_file():
            return p
    found = shutil.which(exe_name)
    if found:
        return Path(found)
    for cand in fallbacks:
        p = Path(os.path.expanduser(cand))
        if p.is_file():
            return p
    return None


def _probe_version(cmd: list[str]) -> str:
    try:
        proc = subprocess.run(
            cmd,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            timeout=10,
            check=False,
        )
        first = proc.stdout.decode("utf-8", errors="replace").splitlines()
        return first[0].strip() if first else ""
    except (OSError, subprocess.TimeoutExpired):
        return ""


def detect_toolchain(args: argparse.Namespace) -> Toolchain:
    zig = _resolve_tool(
        args.zig, "ZIG", "zig", ("/opt/homebrew/bin/zig", "/usr/local/bin/zig")
    )
    clang = _resolve_tool(
        args.clang,
        "CLANG",
        "clang",
        ("/opt/homebrew/opt/llvm/bin/clang", "/usr/bin/clang"),
    )
    clangxx = _resolve_tool(
        args.clangxx,
        "CLANGXX",
        "clang++",
        ("/opt/homebrew/opt/llvm/bin/clang++", "/usr/bin/clang++"),
    )
    lld_link = _resolve_tool(
        args.lld_link,
        "LLD_LINK",
        "lld-link",
        (
            "~/.swiftly/bin/lld-link",
            "/opt/homebrew/opt/lld/bin/lld-link",
            "/opt/homebrew/opt/llvm/bin/lld-link",
            "/usr/local/opt/lld/bin/lld-link",
        ),
    )
    versions: dict[str, str] = {}
    if zig:
        versions["zig"] = f"{zig}|{_probe_version([str(zig), 'version'])}"
    if clang:
        versions["clang"] = f"{clang}|{_probe_version([str(clang), '--version'])}"
    if clangxx:
        versions["clangxx"] = f"{clangxx}|{_probe_version([str(clangxx), '--version'])}"
    if lld_link:
        versions["lld_link"] = f"{lld_link}|{_probe_version([str(lld_link), '--version'])}"
    return Toolchain(zig=zig, clang=clang, clangxx=clangxx, lld_link=lld_link, versions=versions)


def probe_runner(runner_path: Path) -> RunnerCaps:
    help_text = ""
    ver_text = ""
    for flag, target in (("--help", "help"), ("--version", "ver")):
        try:
            proc = subprocess.run(
                [str(runner_path), flag],
                stdin=subprocess.DEVNULL,
                stdout=subprocess.PIPE,
                stderr=subprocess.STDOUT,
                timeout=10,
                check=False,
            )
            txt = proc.stdout.decode("utf-8", errors="replace")
            if target == "help":
                help_text = txt
            else:
                ver_text = txt
        except (OSError, subprocess.TimeoutExpired):
            pass

    if "--pe" not in help_text:
        # Unrecognized runner help output (e.g. wrapper script); default to
        # Blood `port-runner`'s CLI contract (`--no-jit`, `--jit`, `--aot`, `--no-aot`).
        return RunnerCaps(
            path=runner_path,
            is_blood=True,
            has_no_jit=True,
            has_interp=False,
            has_jit=True,
            has_aot=True,
            has_no_aot=True,
            has_aot_dir=True,
            has_headless=False,
            has_removable_mount=False,
        )

    tokens = set(re.findall(r"--[a-z0-9-]+", help_text))
    is_blood = "blood" in (ver_text + "\n" + help_text).lower()
    has_removable = ("removable:" in help_text) or (not is_blood and "--mount" in tokens)
    return RunnerCaps(
        path=runner_path,
        is_blood=is_blood,
        has_no_jit="--no-jit" in tokens,
        has_interp="--interp" in tokens,
        has_jit="--jit" in tokens,
        has_aot="--aot" in tokens,
        has_no_aot="--no-aot" in tokens,
        has_aot_dir="--aot-dir" in tokens,
        has_headless="--headless" in tokens,
        has_removable_mount=has_removable,
    )


def _sysctl_u32(key: str) -> int | None:
    if sys.platform != "darwin":
        return None
    try:
        proc = subprocess.run(
            ["sysctl", "-n", key],
            stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE,
            stderr=subprocess.DEVNULL,
            timeout=5,
            check=False,
        )
        if proc.returncode == 0:
            return int(proc.stdout.decode("ascii", errors="ignore").strip())
    except (OSError, ValueError, subprocess.TimeoutExpired):
        pass
    return None


@dataclass(frozen=True)
class HostCpuInfo:
    logical: int
    p_cores: int


def detect_host_cpu() -> HostCpuInfo:
    raw_logical = _sysctl_u32("hw.logicalcpu") or (os.cpu_count() or 4)
    logical = max(1, min(64, raw_logical))
    raw_p = _sysctl_u32("hw.perflevel0.logicalcpu") or logical
    p_cores = max(1, min(logical, raw_p))
    return HostCpuInfo(logical=logical, p_cores=p_cores)


# ---------------------------------------------------------------------------
# Subprocess helper & shared compile cache
# ---------------------------------------------------------------------------

def _run_cmd(
    cmd: list[str],
    *,
    cwd: Path | None = None,
    env: dict[str, str] | None = None,
    timeout: float,
) -> tuple[int | None, str, str, bool]:
    """Run a subprocess in its own process group and kill the group on timeout."""
    proc = subprocess.Popen(
        cmd,
        cwd=str(cwd) if cwd else None,
        env=env,
        stdin=subprocess.DEVNULL,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        start_new_session=True,
    )
    try:
        out_b, err_b = proc.communicate(timeout=timeout)
        return (
            proc.returncode,
            out_b.decode("utf-8", errors="replace"),
            err_b.decode("utf-8", errors="replace"),
            False,
        )
    except subprocess.TimeoutExpired:
        try:
            os.killpg(proc.pid, signal.SIGKILL)
        except OSError:
            proc.kill()
        out_b, err_b = proc.communicate()
        return (
            None,
            out_b.decode("utf-8", errors="replace"),
            err_b.decode("utf-8", errors="replace"),
            True,
        )


def _link_or_copy(src: Path, dst: Path) -> None:
    if dst.exists():
        dst.unlink()
    try:
        os.link(src, dst)
    except OSError:
        shutil.copy2(src, dst)


def _tail_text(text: str, max_lines: int = 40, max_chars: int = 4096) -> str:
    lines = text.splitlines()
    if len(lines) > max_lines:
        lines = lines[-max_lines:]
    joined = "\n".join(lines)
    if len(joined) > max_chars:
        joined = joined[-max_chars:]
    return joined


def _expected_outputs(case: TestCase) -> list[str]:
    outs = [f"{case.exe_stem}.exe"]
    for comp in case.companions:
        outs.append(comp.output_name)
    if case.build_kind == "paired_ime":
        outs.append("imefixture.dll")
        if case.ime_install_dll:
            outs.append("imeinstall.dll")
    return outs


def _compute_cache_key(
    case: TestCase,
    tools: Toolchain,
    headers: dict[str, bytes],
    src_bytes: bytes,
) -> str:
    h = hashlib.sha256()

    def feed(tag: str, data: bytes) -> None:
        h.update(tag.encode("utf-8"))
        h.update(b"\0")
        h.update(str(len(data)).encode("ascii"))
        h.update(b":")
        h.update(data)
        h.update(b"\n")

    feed("schema", CACHE_SCHEMA_VERSION.encode("ascii"))
    feed("suite", case.suite.encode("utf-8"))
    feed("build_kind", case.build_kind.encode("utf-8"))
    feed("exe_stem", case.exe_stem.encode("utf-8"))
    feed("opt_flag", case.opt_flag.encode("utf-8"))
    feed("werror", b"1" if case.werror else b"0")
    feed("wine_ext", b"1" if case.define_wine_extensions else b"0")
    for lib in case.libs:
        feed("lib", lib.encode("utf-8"))
    if case.build_kind == "msvc_abi":
        feed("clang", tools.versions.get("clang", "").encode("utf-8"))
        feed("clangxx", tools.versions.get("clangxx", "").encode("utf-8"))
        feed("lld_link", tools.versions.get("lld_link", "").encode("utf-8"))
        feed("msvc_ext", case.msvc_ext.encode("utf-8"))
        feed("msvc_build", case.msvc_build.encode("utf-8"))
        for fl in case.msvc_flags:
            feed("msvc_flag", fl.encode("utf-8"))
        for mlib in case.msvc_libs:
            feed("msvc_lib_dll", mlib.dll.encode("utf-8"))
            feed("msvc_lib_syms", mlib.symbols.encode("utf-8"))
    else:
        feed("zig", tools.versions.get("zig", "").encode("utf-8"))

    if case.header_kind != "none":
        feed("check_h", headers[case.header_kind])
    for hname, htext in case.extra_headers:
        feed(f"hdr:{hname}", htext.encode("utf-8"))
    feed("src", src_bytes)
    for comp in case.companions:
        feed("comp_out", comp.output_name.encode("utf-8"))
        feed("comp_opt", comp.opt_flag.encode("utf-8"))
        feed("comp_flags", " ".join(comp.extra_flags).encode("utf-8"))
        feed("comp_src", comp.src_path.read_bytes())
        if comp.rc_path is not None:
            feed("comp_rc", comp.rc_path.read_bytes())
    if case.ime_provider_path is not None:
        feed("ime_prov", case.ime_provider_path.read_bytes())
    if case.ime_install_rc_path is not None:
        feed("ime_rc", case.ime_install_rc_path.read_bytes())
    for fl in case.extra_c_flags:
        feed("extra_c_flag", fl.encode("utf-8"))
    if case.no_default_warnings:
        feed("no_default_warnings", b"1")
    if case.def_lib is not None:
        feed("def_lib_name", case.def_lib[0].encode("utf-8"))
        feed("def_lib_body", case.def_lib[1].encode("utf-8"))
    return h.hexdigest()


class CompileError(Exception):
    def __init__(self, message: str, output: str = "") -> None:
        super().__init__(message)
        self.output = output


class SkipTest(Exception):
    pass


def _compile_checked(
    cmd: list[str], cwd: Path, env: dict[str, str], label: str, timeout: float = 120.0
) -> None:
    rc, out, err, timed_out = _run_cmd(cmd, cwd=cwd, env=env, timeout=timeout)
    combined = (out + ("\n" if out and err else "") + err).strip()
    if timed_out:
        raise CompileError(f"{label} timed out after {timeout:g}s", combined)
    if rc != 0:
        raise CompileError(f"{label} exited with {rc}", combined)


def _zig_env(build_dir: Path) -> dict[str, str]:
    env = dict(os.environ)
    env["ZIG_LOCAL_CACHE_DIR"] = str(build_dir / "zig-cache")
    return env


def _build_into_dir(
    case: TestCase,
    tools: Toolchain,
    headers: dict[str, bytes],
    src_bytes: bytes,
    build_dir: Path,
) -> None:
    if case.header_kind != "none":
        (build_dir / "check.h").write_bytes(headers[case.header_kind])
    for hname, htext in case.extra_headers:
        (build_dir / hname).write_text(htext, encoding="utf-8")

    if case.build_kind in ("zig_c", "zig_cpp"):
        if tools.zig is None:
            raise SkipTest("missing zig compiler")
        zig = str(tools.zig)
        env = _zig_env(build_dir)
        for comp in case.companions:
            c_in = build_dir / f"{Path(comp.output_name).stem}.c"
            c_in.write_bytes(comp.src_path.read_bytes())
            cmd = [
                zig,
                "cc",
                "-target",
                "x86_64-windows-gnu",
                comp.opt_flag,
                "-shared",
                *comp.extra_flags,
                c_in.name,
                "-o",
                comp.output_name,
            ]
            _compile_checked(cmd, build_dir, env, f"zig cc {comp.output_name}")

        is_cpp = case.build_kind == "zig_cpp"
        ext = ".cpp" if is_cpp else ".c"
        src_file = build_dir / f"{case.exe_stem}{ext}"
        src_file.write_bytes(src_bytes)
        cmd = [zig, "c++" if is_cpp else "cc", "-target", "x86_64-windows-gnu", case.opt_flag]
        if is_cpp:
            cmd.append("-static")
        if not case.no_default_warnings:
            cmd.extend(["-Wall", "-Wextra"])
        if case.werror:
            cmd.append("-Werror")
        if case.define_wine_extensions and not is_cpp:
            cmd.append("-DPORT_TEST_WINE_EXTENSIONS=1")
        if case.extra_c_flags:
            cmd.extend(case.extra_c_flags)
        cmd.append(src_file.name)
        if case.def_lib is not None:
            def_name, def_body = case.def_lib
            lib_name = f"lib{Path(def_name).stem}.a"
            (build_dir / def_name).write_text(def_body, encoding="utf-8")
            _compile_checked(
                [zig, "dlltool", "-d", def_name, "-l", lib_name, "-m", "i386:x86-64"],
                build_dir,
                env,
                f"zig dlltool {def_name}",
            )
            cmd.append(lib_name)
        cmd.extend(["-o", f"{case.exe_stem}.exe"])
        for lib in case.libs:
            cmd.append(f"-l{lib}")
        _compile_checked(cmd, build_dir, env, f"zig {'c++' if is_cpp else 'cc'} {case.exe_stem}")
        return

    if case.build_kind == "paired_driver":
        if tools.zig is None:
            raise SkipTest("missing zig compiler")
        zig = str(tools.zig)
        env = _zig_env(build_dir)
        base = [zig, "cc", "-target", "x86_64-windows-gnu", "-O1", "-Wall", "-Wextra", "-Werror"]
        (build_dir / "guest.c").write_bytes(src_bytes)
        comp = case.companions[0]
        (build_dir / "driver.c").write_bytes(comp.src_path.read_bytes())
        drv_args = ["-shared", "driver.c", "-o", comp.output_name]
        if comp.rc_path is not None:
            (build_dir / "fixture.rc").write_bytes(comp.rc_path.read_bytes())
            _compile_checked([zig, "rc", "--", "fixture.rc", "fixture.res"], build_dir, env, "zig rc")
            drv_args.append("fixture.res")
        _compile_checked(base + drv_args, build_dir, env, f"zig cc {comp.output_name}")
        _compile_checked(
            base + ["guest.c", "-ladvapi32", "-luser32", "-o", f"{case.exe_stem}.exe"],
            build_dir,
            env,
            f"zig cc {case.exe_stem}",
        )
        return

    if case.build_kind == "paired_ime":
        if tools.zig is None:
            raise SkipTest("missing zig compiler")
        assert case.ime_provider_path is not None
        zig = str(tools.zig)
        env = _zig_env(build_dir)
        base = [zig, "cc", "-target", "x86_64-windows-gnu", "-O1", "-Wall", "-Wextra", "-Werror"]
        (build_dir / "guest.c").write_bytes(src_bytes)
        (build_dir / "ime.c").write_bytes(case.ime_provider_path.read_bytes())
        _compile_checked(base + ["-c", "ime.c", "-o", "ime.obj"], build_dir, env, "zig cc ime.obj")
        _compile_checked(
            base + ["-shared", "-nostdlib", "-Wl,--entry,DllMain", "ime.obj", "-o", "imefixture.dll"],
            build_dir,
            env,
            "zig cc imefixture.dll",
        )
        if case.ime_install_dll:
            assert case.ime_install_rc_path is not None
            (build_dir / "ime_install.rc").write_bytes(case.ime_install_rc_path.read_bytes())
            _compile_checked(
                [zig, "rc", "--", "ime_install.rc", "ime_install.res"],
                build_dir,
                env,
                "zig rc ime_install.rc",
            )
            _compile_checked(
                base
                + [
                    "-shared",
                    "-nostdlib",
                    "-Wl,--entry,DllMain",
                    "ime.obj",
                    "ime_install.res",
                    "-o",
                    "imeinstall.dll",
                ],
                build_dir,
                env,
                "zig cc imeinstall.dll",
            )
        _compile_checked(
            base + ["guest.c", "-luser32", "-o", f"{case.exe_stem}.exe"],
            build_dir,
            env,
            f"zig cc {case.exe_stem}",
        )
        return

    if case.build_kind == "msvc_abi":
        is_cpp = case.msvc_ext == ".cpp"
        cc_path = tools.clangxx if is_cpp else tools.clang
        if cc_path is None:
            raise SkipTest(f"missing {'clang++' if is_cpp else 'clang'}")
        if tools.lld_link is None:
            raise SkipTest("missing lld-link")
        env = dict(os.environ)
        src_name = f"{case.exe_stem}{case.msvc_ext}"
        (build_dir / src_name).write_bytes(src_bytes)

        def compile_obj(obj_name: str, extra: tuple[str, ...]) -> None:
            cmd = [
                str(cc_path),
                "--target=x86_64-pc-windows-msvc",
                "-fms-extensions",
                "-fno-stack-protector",
                "-ffreestanding",
                "-fno-builtin",
                "-O1",
                "-Wall",
                "-Wextra",
                "-Werror",
            ]
            if is_cpp:
                cmd.append("-std=c++17")
            if case.msvc_build == "C":
                pass
            elif case.msvc_build == "CSeh":
                cmd.append("-fexceptions")
            elif case.msvc_build == "CppSeh":
                cmd.extend(["-fexceptions", "-fno-cxx-exceptions"])
            elif case.msvc_build == "CppNoExceptions":
                cmd.extend(["-fno-exceptions", "-fno-rtti"])
            else:
                cmd.extend(["-fexceptions", "-fcxx-exceptions"])
            cmd.extend(extra)
            cmd.extend(["-c", src_name, "-o", obj_name])
            _compile_checked(cmd, build_dir, env, f"{cc_path.name} {obj_name}")

        compile_obj("guest.obj", case.msvc_flags)
        link_cmd = [
            str(tools.lld_link),
            "/machine:x64",
            "/subsystem:console",
            "/nodefaultlib",
            "/entry:entry",
            f"/out:{case.exe_stem}.exe",
            "guest.obj",
        ]
        anchor_map = {
            "CppAnchor": ("-DTYPE_INFO_ANCHOR",),
            "CppAnchorNoRtti": ("-DTYPE_INFO_ANCHOR", "-fno-rtti"),
            "LegacyAnchor": ("-DLEGACY_ANCHOR",),
        }
        anchor_flags = anchor_map.get(case.msvc_build)
        if anchor_flags:
            compile_obj("anchor.obj", anchor_flags)
            link_cmd.append("anchor.obj")
        if case.msvc_build in ("Cpp", "CppAnchor", "LegacyAnchor"):
            for idx in range(1, 6):
                link_cmd.append(
                    f"/alternatename:??_7type_info@@6B@.{idx}=??_7type_info@@6B@"
                )
        for mlib in case.msvc_libs:
            def_name = f"{mlib.dll}.def"
            lib_name = f"{mlib.dll}.lib"
            exports = "\n".join(mlib.symbols.split())
            (build_dir / def_name).write_text(
                f"LIBRARY {mlib.dll}.dll\nEXPORTS\n{exports}\n", encoding="utf-8"
            )
            _compile_checked(
                [str(tools.lld_link), "/lib", "/machine:x64", f"/def:{def_name}", f"/out:{lib_name}"],
                build_dir,
                env,
                f"lld-link /lib {lib_name}",
            )
            link_cmd.append(lib_name)
        _compile_checked(link_cmd, build_dir, env, f"lld-link {case.exe_stem}.exe")
        return

    raise ValueError(f"unknown build_kind: {case.build_kind}")


def ensure_compiled(
    case: TestCase,
    tools: Toolchain,
    headers: dict[str, bytes],
    cache_dir: Path,
) -> CompiledArtifacts:
    if case.build_kind == "msvc_abi":
        if (tools.clangxx if case.msvc_ext == ".cpp" else tools.clang) is None:
            raise SkipTest(f"missing {'clang++' if case.msvc_ext == '.cpp' else 'clang'}")
        if tools.lld_link is None:
            raise SkipTest("missing lld-link")
    elif tools.zig is None:
        raise SkipTest("missing zig compiler")

    if case.src_inline is not None:
        raw_src = case.src_inline
    else:
        assert case.src_path is not None
        raw_src = case.src_path.read_text(encoding="utf-8")
    src_bytes = (case.src_prefix + raw_src).encode("utf-8")
    digest = _compute_cache_key(case, tools, headers, src_bytes)
    expected = _expected_outputs(case)
    slot_dir = cache_dir / case.suite / digest[:2] / digest
    ready_file = slot_dir / "ready.ok"

    if ready_file.is_file() and all((slot_dir / f).is_file() for f in expected):
        return CompiledArtifacts(
            exe_name=expected[0],
            files={f: slot_dir / f for f in expected},
            cache_hit=True,
        )

    slot_dir.parent.mkdir(parents=True, exist_ok=True)
    tmp_build = Path(
        tempfile.mkdtemp(prefix=f".build-{digest[:12]}-", dir=str(slot_dir.parent))
    )
    tmp_stage = Path(
        tempfile.mkdtemp(prefix=f".stage-{digest[:12]}-", dir=str(slot_dir.parent))
    )
    try:
        _build_into_dir(case, tools, headers, src_bytes, tmp_build)
        for fname in expected:
            built = tmp_build / fname
            if not built.is_file():
                raise CompileError(f"expected compiled artifact missing: {fname}")
            shutil.copy2(built, tmp_stage / fname)
        (tmp_stage / "ready.ok").write_text("ok\n", encoding="ascii")
        try:
            os.replace(tmp_stage, slot_dir)
        except OSError:
            # Another concurrent worker populated the identical content-addressed slot.
            if not (ready_file.is_file() and all((slot_dir / f).is_file() for f in expected)):
                raise
    finally:
        shutil.rmtree(tmp_build, ignore_errors=True)
        shutil.rmtree(tmp_stage, ignore_errors=True)

    return CompiledArtifacts(
        exe_name=expected[0],
        files={f: slot_dir / f for f in expected},
        cache_hit=False,
    )


# ---------------------------------------------------------------------------
# Guest execution & assertions
# ---------------------------------------------------------------------------

def build_synthetic_pe32_dll() -> bytes:
    """Mirror `build_synthetic_pe32_dll` in `os_guest_corpus.rs`."""
    buf = bytearray(0x400)
    buf[0:2] = b"MZ"
    pe = 0x80
    struct.pack_into("<I", buf, 0x3C, pe)
    struct.pack_into("<I", buf, pe, 0x0000_4550)
    struct.pack_into("<H", buf, pe + 4, 0x014C)  # IMAGE_FILE_MACHINE_I386
    struct.pack_into("<H", buf, pe + 6, 0)
    struct.pack_into("<H", buf, pe + 20, 224)  # PE32 optional header size
    struct.pack_into("<H", buf, pe + 22, 0x2022)  # DLL | EXECUTABLE | LARGE_ADDRESS_AWARE
    opt = pe + 24
    struct.pack_into("<H", buf, opt, 0x010B)  # IMAGE_NT_OPTIONAL_HDR32_MAGIC
    struct.pack_into("<I", buf, opt + 28, 0x1000_0000)
    struct.pack_into("<I", buf, opt + 32, 0x1000)
    struct.pack_into("<I", buf, opt + 36, 0x200)
    struct.pack_into("<I", buf, opt + 56, 0x2000)
    struct.pack_into("<I", buf, opt + 60, 0x200)
    struct.pack_into("<I", buf, opt + 92, 16)
    return bytes(buf)


def _clean_runner_env(
    repo_root: Path,
    drive_c: Path,
    aot_dir: Path,
    log_dir: Path,
    pso_dir: Path,
    extra: dict[str, str] | None = None,
) -> dict[str, str]:
    env: dict[str, str] = {}
    for key in PASSTHROUGH_ENV_KEYS:
        val = os.environ.get(key)
        if val is not None:
            env[key] = val
    env.update(
        {
            "PORT_HEADLESS": "1",
            "AW2_HEADLESS": "1",
            "PORT_AUDIO": "0",
            "PORT_AUDIO_BACKEND": "null",
            "PORT_AOT_GUARD": "0",
            "PORT_REPO_ROOT": str(repo_root),
            "TRANSLATOR_HOME": str(drive_c),
            "AW2_DRIVE_C": str(drive_c),
            "PORT_AOT_DIR": str(aot_dir),
            "AW2_DLL_AOT_DIR": str(aot_dir),
            "PORT_LOG_DIR": str(log_dir),
            "PORT_PSO_CACHE": str(pso_dir),
            "AW2_PSO_CACHE": str(pso_dir),
            "RUST_LOG": "info",
        }
    )
    if extra:
        env.update(extra)
    return env


def _combine_output(log_dir: Path, stdout: str, stderr: str) -> str:
    chunks: list[str] = []
    if log_dir.is_dir():
        for entry in sorted(log_dir.iterdir()):
            if entry.is_file():
                try:
                    txt = entry.read_text(encoding="utf-8", errors="replace")
                    if txt:
                        chunks.append(txt)
                except OSError:
                    pass
    if stdout:
        chunks.append(stdout)
    if stderr:
        chunks.append(stderr)
    return "\n".join(chunks)


def _has_aot_file(aot_dir: Path) -> bool:
    if not aot_dir.is_dir():
        return False
    return any(p.is_file() and p.suffix.lower() == ".aot" for p in aot_dir.rglob("*"))


def _populate_ime_system32(drive_c: Path, artifacts: CompiledArtifacts) -> None:
    sys32 = drive_c / "Windows/system32"
    sys32.mkdir(parents=True, exist_ok=True)
    for dll in ("imefixture.dll", "imeinstall.dll"):
        if dll in artifacts.files:
            _link_or_copy(artifacts.files[dll], sys32 / dll)


def _first_diagnostic_line(text: str) -> str | None:
    for needle in ("UNIMPLEMENTED", "PANIC", "panicked at", "failed assertion", "FAIL:"):
        for line in text.splitlines():
            if needle in line:
                return line.strip()[:200]
    for line in text.splitlines():
        s = line.strip()
        if not s:
            continue
        low = s.lower()
        if any(tok in low for tok in ("error:", "fatal:", "fault", "unknown argument", "sigsegv", "sigbus", "sigabrt", "abort")):
            return s[:200]
    lines = [ln.strip() for ln in text.splitlines() if ln.strip()]
    return lines[-1][:200] if lines else None


@dataclass
class _ExecFailure:
    status: str  # "failed" or "timeout"
    failure_kind: str  # "runtime_error", "missing_marker", "timeout"
    exit_code: int | None
    reason: str
    output: str


def _invoke_prewarm(
    caps: RunnerCaps,
    repo_root: Path,
    exe_path: Path,
    work_dir: Path,
    aot_dir: Path,
    artifacts: CompiledArtifacts,
    is_ime: bool,
    timeout: float,
    expect_aot: bool = True,
    tag: str = "prewarm",
) -> _ExecFailure | None:
    drive_c = work_dir / f"drive_c-{tag}"
    log_dir = work_dir / f"logs-{tag}"
    pso_dir = work_dir / f"pso-{tag}"
    for d in (drive_c, log_dir, pso_dir, aot_dir):
        d.mkdir(parents=True, exist_ok=True)
    if is_ime:
        _populate_ime_system32(drive_c, artifacts)

    cmd = [str(caps.path), "--pe", str(exe_path), "--prewarm-aot"]
    if caps.has_aot_dir:
        cmd.extend(["--aot-dir", str(aot_dir)])
    env = _clean_runner_env(repo_root, drive_c, aot_dir, log_dir, pso_dir)
    rc, out, err, timed_out = _run_cmd(cmd, cwd=exe_path.parent, env=env, timeout=max(60.0, timeout))
    combined = _combine_output(log_dir, out, err)
    if timed_out:
        return _ExecFailure("timeout", "timeout", None, f"{tag} timed out after {max(60.0, timeout):g}s", combined)
    if rc != 0:
        diag = _first_diagnostic_line(combined)
        msg = f"{tag} exited {rc}" + (f": {diag}" if diag else "")
        return _ExecFailure("failed", "runtime_error", rc, msg, combined)
    has_aot = _has_aot_file(aot_dir)
    if expect_aot and not has_aot:
        return _ExecFailure("failed", "runtime_error", rc, f"{tag} produced no .aot cache file", combined)
    if not expect_aot:
        if has_aot:
            return _ExecFailure("failed", "runtime_error", rc, f"{tag} unexpectedly produced .aot file", combined)
        if not caps.is_blood and ("skipping non-PE32+" not in combined or "SKIPPED" not in combined):
            return _ExecFailure(
                "failed",
                "missing_marker",
                rc,
                f"{tag} missing Rust PE32 skip markers",
                combined,
            )
    return None


def _invoke_once(
    caps: RunnerCaps,
    repo_root: Path,
    exe_path: Path,
    work_dir: Path,
    aot_dir: Path,
    mode: str,
    markers: tuple[str, ...],
    artifacts: CompiledArtifacts,
    is_ime: bool,
    timeout: float,
    *,
    needs_removable: bool = False,
    manifest_toml: str | None = None,
    extra_env: dict[str, str] | None = None,
    extra_runner_args: tuple[str, ...] = (),
    expected_exit_code: int = 0,
    allow_forbidden: bool = False,
    forbidden_markers: tuple[str, ...] = (),
    tag: str | None = None,
) -> _ExecFailure | None:
    run_tag = tag or mode
    drive_c = work_dir / f"drive_c-{run_tag}"
    log_dir = work_dir / f"logs-{run_tag}"
    pso_dir = work_dir / f"pso-{run_tag}"
    for d in (drive_c, log_dir, pso_dir, aot_dir):
        d.mkdir(parents=True, exist_ok=True)
    if is_ime:
        _populate_ime_system32(drive_c, artifacts)

    cmd = [str(caps.path), "--pe", str(exe_path)]
    if needs_removable:
        media = work_dir / "removable" / run_tag
        media.mkdir(parents=True, exist_ok=True)
        mount_spec = f"removable:R:\\={media}" if caps.has_removable_mount else f"R:\\={media}"
        cmd.extend(["--mount", mount_spec])
    if manifest_toml is not None:
        mpath = work_dir / f"{run_tag}.toml"
        mpath.write_text(manifest_toml, encoding="utf-8")
        cmd.extend(["--manifest", str(mpath)])
    if caps.has_headless:
        cmd.append("--headless")

    mode_env: dict[str, str] = {}
    if mode == "interp":
        if caps.has_no_jit:
            cmd.append("--no-jit")
        elif caps.has_interp:
            cmd.append("--interp")
        if caps.has_no_aot:
            cmd.append("--no-aot")
        mode_env.update({"PORT_JIT": "0", "AW2_JIT": "0", "PORT_AOT": "0", "AW2_DLL_AOT": "0"})
    elif mode == "jit":
        if caps.has_jit:
            cmd.append("--jit")
        if caps.has_no_aot:
            cmd.append("--no-aot")
        mode_env.update({"PORT_JIT": "1", "AW2_JIT": "1", "PORT_AOT": "0", "AW2_DLL_AOT": "0"})
    elif mode == "aot":
        if caps.has_jit:
            cmd.append("--jit")
        if caps.has_aot:
            cmd.append("--aot")
        if caps.has_aot_dir:
            cmd.extend(["--aot-dir", str(aot_dir)])
        mode_env.update({"PORT_JIT": "1", "AW2_JIT": "1", "PORT_AOT": "1", "AW2_DLL_AOT": "1"})
    else:
        raise ValueError(f"unknown mode: {mode}")

    if extra_runner_args:
        cmd.extend(extra_runner_args)

    if extra_env:
        mode_env.update(extra_env)
    env = _clean_runner_env(repo_root, drive_c, aot_dir, log_dir, pso_dir, mode_env)
    rc, out, err, timed_out = _run_cmd(cmd, cwd=exe_path.parent, env=env, timeout=timeout)
    combined = _combine_output(log_dir, out, err)
    if timed_out:
        return _ExecFailure("timeout", "timeout", None, f"timed out after {timeout:g}s", combined)
    if rc != expected_exit_code:
        diag = _first_diagnostic_line(combined)
        expect_note = f" (expected {expected_exit_code})" if expected_exit_code != 0 else ""
        msg = f"exit {rc}{expect_note}" + (f": {diag}" if diag else "")
        return _ExecFailure("failed", "runtime_error", rc, msg, combined)
    active_forbidden = forbidden_markers if allow_forbidden else (*FORBIDDEN_MARKERS, *forbidden_markers)
    for forbidden in active_forbidden:
        if forbidden in combined:
            line = next((ln.strip()[:200] for ln in combined.splitlines() if forbidden in ln), forbidden)
            return _ExecFailure(
                "failed",
                "runtime_error",
                rc,
                f"forbidden marker {forbidden!r}: {line}",
                combined,
            )
    for marker in markers:
        if marker not in combined:
            diag = _first_diagnostic_line(combined)
            msg = f"missing marker {marker!r}" + (f" ({diag})" if diag else "")
            return _ExecFailure("failed", "missing_marker", rc, msg, combined)
    return None


def _run_case_mode(
    case: TestCase,
    mode: str,
    artifacts: CompiledArtifacts,
    caps: RunnerCaps,
    repo_root: Path,
    host_cpu: HostCpuInfo,
    timeout: float,
    keep_tmp: bool,
) -> TestResult:
    t0 = time.monotonic()
    safe = re.sub(r"[^A-Za-z0-9_.-]+", "_", case.name)[:48]
    tmp_dir = Path(tempfile.mkdtemp(prefix=f"bgc-{safe}-{mode}-"))
    is_ime = case.build_kind == "paired_ime"
    failure: _ExecFailure | None = None

    try:
        if case.exe_cases:
            # e.g. `zero_natural410`: run 5 renamed copies in isolated dirs.
            for sub in case.exe_cases:
                sub_dir = tmp_dir / sub
                sub_dir.mkdir(parents=True, exist_ok=True)
                exe_path = sub_dir / f"{sub}.exe"
                _link_or_copy(artifacts.files[artifacts.exe_name], exe_path)
                for fname, fpath in artifacts.files.items():
                    if fname != artifacts.exe_name:
                        _link_or_copy(fpath, sub_dir / fname)
                aot_dir = sub_dir / "aot"
                if mode == "aot":
                    failure = _invoke_prewarm(
                        caps, repo_root, exe_path, sub_dir, aot_dir, artifacts, is_ime, timeout
                    )
                    if failure is not None:
                        failure.reason = f"[case={sub}] {failure.reason}"
                        break
                failure = _invoke_once(
                    caps,
                    repo_root,
                    exe_path,
                    sub_dir,
                    aot_dir,
                    mode,
                    case.markers,
                    artifacts,
                    is_ime,
                    timeout,
                    needs_removable=case.needs_removable,
                )
                if failure is not None:
                    failure.reason = f"[case={sub}] {failure.reason}"
                    break
        else:
            bin_dir = tmp_dir / "bin"
            bin_dir.mkdir(parents=True, exist_ok=True)
            exe_path = bin_dir / artifacts.exe_name
            for fname, fpath in artifacts.files.items():
                if is_ime and fname in ("imefixture.dll", "imeinstall.dll"):
                    continue
                _link_or_copy(fpath, bin_dir / fname)
            if case.extra_kind == "wrong_arch_pe32":
                pe32 = build_synthetic_pe32_dll()
                for dll_name in ("dbghelp.dll", "version.dll", "only32.dll"):
                    (bin_dir / dll_name).write_bytes(pe32)

            aot_dir = tmp_dir / "aot"
            if mode == "aot":
                failure = _invoke_prewarm(
                    caps, repo_root, exe_path, tmp_dir, aot_dir, artifacts, is_ime, timeout
                )
            if failure is None:
                failure = _invoke_once(
                    caps,
                    repo_root,
                    exe_path,
                    tmp_dir,
                    aot_dir,
                    mode,
                    case.markers,
                    artifacts,
                    is_ime,
                    timeout,
                    needs_removable=case.needs_removable,
                    extra_env=dict(case.extra_env) if case.extra_env else None,
                    extra_runner_args=case.extra_runner_args,
                    expected_exit_code=case.expected_exit_code,
                    allow_forbidden=case.allow_forbidden,
                    forbidden_markers=case.forbidden_markers,
                )
            if failure is None and case.extra_kind == "cpu_topo":
                cap_below = 2 if host_cpu.logical > 2 else 1
                cap_below_toml = (
                    f'[app]\nid = "topo-cap"\n[cpu]\nmode = "cap"\nmax_cores = {cap_below}\n'
                )
                overrides = [
                    ("manifest-cap-below", cap_below_toml, None, min(cap_below, host_cpu.logical)),
                    (
                        "manifest-cap-4",
                        '[app]\nid = "topo-cap"\n[cpu]\nmode = "cap"\nmax_cores = 4\n',
                        None,
                        min(4, host_cpu.logical),
                    ),
                    ("env-num-cpus-6", cap_below_toml, {"PORT_NUM_CPUS": "6"}, 6),
                    (
                        "manifest-pcores",
                        '[app]\nid = "topo-pcores"\n[cpu]\nmode = "p_cores"\n',
                        None,
                        host_cpu.p_cores,
                    ),
                ]
                for otag, toml_body, oenv, expected_cpus in overrides:
                    failure = _invoke_once(
                        caps,
                        repo_root,
                        exe_path,
                        tmp_dir,
                        aot_dir,
                        mode,
                        (f"CORPUS_CPU: count={expected_cpus}", "CORPUS_CPU: PASS ALL"),
                        artifacts,
                        False,
                        timeout,
                        manifest_toml=toml_body,
                        extra_env=oenv,
                        tag=f"{mode}-{otag}",
                    )
                    if failure is not None:
                        failure.reason = f"[override={otag}] {failure.reason}"
                        break
            if failure is None and case.extra_kind == "wrong_arch_pe32":
                direct_aot = tmp_dir / "aot-direct-pe32"
                failure = _invoke_prewarm(
                    caps,
                    repo_root,
                    bin_dir / "only32.dll",
                    tmp_dir,
                    direct_aot,
                    artifacts,
                    False,
                    timeout,
                    expect_aot=False,
                    tag=f"{mode}-direct-pe32-prewarm",
                )
                if failure is not None:
                    failure.reason = f"[direct-pe32-prewarm] {failure.reason}"
    except OSError as exc:
        failure = _ExecFailure("failed", "runtime_error", None, f"runner error: {exc}", "")
    finally:
        if failure is None or not keep_tmp:
            shutil.rmtree(tmp_dir, ignore_errors=True)

    elapsed_ms = int((time.monotonic() - t0) * 1000)
    if failure is None:
        return TestResult(
            suite=case.suite,
            name=case.name,
            full_name=case.full_name,
            mode=mode,
            status="passed",
            failure_kind=None,
            exit_code=0,
            elapsed_ms=elapsed_ms,
            cache_hit=artifacts.cache_hit,
        )
    return TestResult(
        suite=case.suite,
        name=case.name,
        full_name=case.full_name,
        mode=mode,
        status=failure.status,
        failure_kind=failure.failure_kind,
        exit_code=failure.exit_code,
        elapsed_ms=elapsed_ms,
        cache_hit=artifacts.cache_hit,
        reason=failure.reason,
        tmp_dir=str(tmp_dir) if keep_tmp else None,
        output_tail=_tail_text(failure.output),
    )


def _execute_case(
    case: TestCase,
    modes: tuple[str, ...],
    tools: Toolchain,
    headers: dict[str, bytes],
    cache_dir: Path,
    caps: RunnerCaps | None,
    repo_root: Path,
    host_cpu: HostCpuInfo,
    timeout_override: float | None,
    keep_tmp: bool,
    compile_only: bool,
    stop_event: threading.Event,
) -> list[TestResult]:
    if stop_event.is_set():
        return []
    t_compile = time.monotonic()
    try:
        artifacts = ensure_compiled(case, tools, headers, cache_dir)
    except SkipTest as exc:
        return [
            TestResult(
                suite=case.suite,
                name=case.name,
                full_name=case.full_name,
                mode=m,
                status="skipped",
                failure_kind="skipped",
                exit_code=None,
                elapsed_ms=0,
                cache_hit=False,
                reason=str(exc),
            )
            for m in (("compile",) if compile_only else modes)
        ]
    except CompileError as exc:
        elapsed_ms = int((time.monotonic() - t_compile) * 1000)
        return [
            TestResult(
                suite=case.suite,
                name=case.name,
                full_name=case.full_name,
                mode=m,
                status="compile_err",
                failure_kind="compile_error",
                exit_code=None,
                elapsed_ms=elapsed_ms,
                cache_hit=False,
                reason=str(exc),
                output_tail=_tail_text(exc.output),
            )
            for m in (("compile",) if compile_only else modes)
        ]

    if compile_only:
        elapsed_ms = int((time.monotonic() - t_compile) * 1000)
        return [
            TestResult(
                suite=case.suite,
                name=case.name,
                full_name=case.full_name,
                mode="compile",
                status="passed",
                failure_kind=None,
                exit_code=0,
                elapsed_ms=elapsed_ms,
                cache_hit=artifacts.cache_hit,
            )
        ]

    assert caps is not None
    timeout = timeout_override if timeout_override is not None else case.default_timeout
    results: list[TestResult] = []
    for mode in modes:
        if stop_event.is_set():
            break
        results.append(
            _run_case_mode(case, mode, artifacts, caps, repo_root, host_cpu, timeout, keep_tmp)
        )
    return results


# ---------------------------------------------------------------------------
# Reporting & failure bucketing
# ---------------------------------------------------------------------------

_UNIMPL_ADDR_RE = re.compile(r"\s*\((?:from|ret=).*?\)\s*$")
_HEX_RE = re.compile(r"0x[0-9a-fA-F]{6,}")
_COMPILE_LOC_RE = re.compile(r"^[^:\s]+:\d+(?::\d+)?:\s*")


def _bucket_key(res: TestResult) -> str:
    if res.status == "timeout":
        return res.reason or "timeout"
    if res.status == "compile_err":
        text = res.output_tail or ""
        for line in text.splitlines():
            if "error:" in line or "error LNK" in line or "undefined symbol" in line:
                cleaned = _COMPILE_LOC_RE.sub("", line.strip())
                return f"compile: {cleaned[:120]}"
        return f"compile: {(res.reason or 'compile error')[:120]}"

    text = res.output_tail or ""
    for line in text.splitlines():
        idx = line.find("UNIMPLEMENTED")
        if idx != -1:
            msg = line[idx:].strip()
            msg = _UNIMPL_ADDR_RE.sub("", msg)
            msg = _HEX_RE.sub("0x<hex>", msg)
            return msg[:120]
    for needle in ("PANIC", "panicked at", "failed assertion"):
        for line in text.splitlines():
            if needle in line:
                return _HEX_RE.sub("0x<hex>", line.strip())[:120]
    for line in text.splitlines():
        idx = line.find("FAIL:")
        if idx != -1:
            return line[idx:].strip()[:120]
    reason = res.reason or "failed"
    return _HEX_RE.sub("0x<hex>", reason)[:120]


def _tally(results: list[TestResult]) -> dict[str, int]:
    counts = Counter(r.status for r in results)
    return {
        "total": len(results),
        "passed": counts.get("passed", 0),
        "failed": counts.get("failed", 0),
        "skipped": counts.get("skipped", 0),
        "compile_err": counts.get("compile_err", 0),
        "timeout": counts.get("timeout", 0),
    }


def _print_summary(
    results: list[TestResult],
    selected_suites: tuple[str, ...],
    modes: tuple[str, ...],
    compile_only: bool,
    elapsed_ms: int,
) -> tuple[dict[str, dict[str, int]], dict[str, dict[str, int]], list[dict[str, Any]]]:
    by_suite: dict[str, list[TestResult]] = defaultdict(list)
    by_mode: dict[str, list[TestResult]] = defaultdict(list)
    for r in results:
        by_suite[r.suite].append(r)
        by_mode[r.mode].append(r)

    summary_suites: dict[str, dict[str, int]] = {}
    summary_modes: dict[str, dict[str, int]] = {}

    cols = ("suite", "total", "passed", "failed", "skipped", "compile_err", "timeout")
    header = f"{cols[0]:<8} | {cols[1]:>6} | {cols[2]:>6} | {cols[3]:>6} | {cols[4]:>7} | {cols[5]:>11} | {cols[6]:>7}"
    sep = "-" * len(header)
    mode_label = "compile-only" if compile_only else ", ".join(modes)
    print(f"\nResults ({mode_label}) in {elapsed_ms / 1000.0:.2f}s:")
    print(header)
    print(sep)
    for s in selected_suites:
        t = _tally(by_suite.get(s, []))
        summary_suites[s] = t
        print(
            f"{s:<8} | {t['total']:>6} | {t['passed']:>6} | {t['failed']:>6} | "
            f"{t['skipped']:>7} | {t['compile_err']:>11} | {t['timeout']:>7}"
        )
    tot = _tally(results)
    summary_suites["total"] = tot
    if len(selected_suites) > 1:
        print(sep)
        print(
            f"{'total':<8} | {tot['total']:>6} | {tot['passed']:>6} | {tot['failed']:>6} | "
            f"{tot['skipped']:>7} | {tot['compile_err']:>11} | {tot['timeout']:>7}"
        )

    active_modes = ("compile",) if compile_only else modes
    for m in active_modes:
        summary_modes[m] = _tally(by_mode.get(m, []))
    if len(active_modes) > 1:
        print("\nBy mode:")
        m_header = header.replace("suite   ", "mode    ", 1)
        print(m_header)
        print(sep)
        for m in active_modes:
            t = summary_modes[m]
            print(
                f"{m:<8} | {t['total']:>6} | {t['passed']:>6} | {t['failed']:>6} | "
                f"{t['skipped']:>7} | {t['compile_err']:>11} | {t['timeout']:>7}"
            )

    buckets: dict[str, list[str]] = defaultdict(list)
    for r in results:
        if r.status in ("failed", "compile_err", "timeout"):
            label = f"{r.suite}:{r.name}" + (f"[{r.mode}]" if len(active_modes) > 1 else "")
            buckets[_bucket_key(r)].append(label)

    sorted_buckets = sorted(buckets.items(), key=lambda kv: (-len(kv[1]), kv[0]))
    bucket_rows = [
        {"bucket": key, "count": len(names), "samples": names[:5]}
        for key, names in sorted_buckets
    ]
    if sorted_buckets:
        print(f"\nTop failure buckets ({len(sorted_buckets)} distinct):")
        for key, names in sorted_buckets[:20]:
            sample_str = ", ".join(names[:3])
            more = f", +{len(names) - 3} more" if len(names) > 3 else ""
            print(f"  {len(names):>4}x  {key}")
            print(f"         e.g. {sample_str}{more}")

    return summary_suites, summary_modes, bucket_rows


# ---------------------------------------------------------------------------
# CLI entry point
# ---------------------------------------------------------------------------

def build_arg_parser() -> argparse.ArgumentParser:
    default_root = Path(__file__).resolve().parent.parent
    default_jobs = min(8, os.cpu_count() or 4)
    p = argparse.ArgumentParser(
        description="Run Rust's Win64 guest corpus suites against a port-runner binary.",
    )
    p.add_argument(
        "--runner",
        type=Path,
        help="Path to port-runner executable (required unless --list or --compile-only).",
    )
    p.add_argument(
        "--suite",
        choices=(*SUITES, "all"),
        default="os",
        help="Suite to run (default: os).",
    )
    p.add_argument(
        "--mode",
        choices=(*MODES, "all"),
        default="jit",
        help="Execution mode (default: jit).",
    )
    p.add_argument(
        "-k",
        "--filter",
        dest="filter_expr",
        default=None,
        help="Substring or regex filter matched against test name.",
    )
    p.add_argument(
        "--limit",
        type=int,
        default=None,
        help="Run at most N matching tests.",
    )
    p.add_argument(
        "-j",
        "--jobs",
        type=int,
        default=default_jobs,
        help=f"Parallel worker threads (default: {default_jobs}).",
    )
    p.add_argument(
        "--cache-dir",
        type=Path,
        default=Path(DEFAULT_CACHE_DIR),
        help=f"Directory caching compiled PE artifacts by SHA-256 (default: {DEFAULT_CACHE_DIR}).",
    )
    p.add_argument(
        "--timeout",
        type=float,
        default=None,
        help=f"Per-run timeout in seconds (default: {int(DEFAULT_TIMEOUT_SECS)}, {int(STUBS_TIMEOUT_SECS)} for stubs).",
    )
    p.add_argument(
        "--json",
        dest="json_path",
        type=Path,
        default=None,
        help="Write detailed JSON summary to PATH.",
    )
    p.add_argument(
        "--list",
        action="store_true",
        help="Print discovered test names and counts per suite without running.",
    )
    p.add_argument(
        "--compile-only",
        action="store_true",
        help="Compile and cache matching fixtures without executing --runner.",
    )
    p.add_argument(
        "--keep-tmp",
        action="store_true",
        help="Keep per-test temporary directories on failure.",
    )
    p.add_argument(
        "--repo-root",
        type=Path,
        default=default_root,
        help=f"Repository root directory (default: {default_root}).",
    )
    p.add_argument(
        "--wine-extensions",
        action="store_true",
        help="Include #[cfg(feature = \"wine-extensions\")] tests and pass -DPORT_TEST_WINE_EXTENSIONS=1.",
    )
    p.add_argument("--zig", default=None, help="Explicit path to zig binary.")
    p.add_argument("--clang", default=None, help="Explicit path to clang binary.")
    p.add_argument(
        "--clangxx",
        "--clang++",
        dest="clangxx",
        default=None,
        help="Explicit path to clang++ binary.",
    )
    p.add_argument("--lld-link", dest="lld_link", default=None, help="Explicit path to lld-link binary.")
    p.add_argument("-v", "--verbose", action="store_true", help="Print per-test results.")
    return p


def _filter_cases(cases: list[TestCase], expr: str | None) -> list[TestCase]:
    if not expr:
        return cases
    try:
        pat = re.compile(expr)
        return [c for c in cases if pat.search(c.name) or pat.search(c.full_name)]
    except re.error:
        return [c for c in cases if expr in c.name or expr in c.full_name]


def main(argv: list[str] | None = None) -> int:
    parser = build_arg_parser()
    args = parser.parse_args(argv)

    if not args.list and not args.compile_only and args.runner is None:
        parser.error("--runner is required unless --list or --compile-only is specified")
    if args.jobs < 1:
        parser.error("--jobs must be >= 1")
    if args.limit is not None and args.limit < 0:
        parser.error("--limit must be >= 0")
    if args.timeout is not None and args.timeout <= 0:
        parser.error("--timeout must be > 0")

    repo_root = args.repo_root.expanduser().resolve()
    tests_dir = repo_root / "crates/port-loader/tests"
    if not tests_dir.is_dir():
        print(f"error: tests directory not found: {tests_dir}", file=sys.stderr)
        return 2

    selected_suites = SUITES if args.suite == "all" else (args.suite,)
    modes = MODES if args.mode == "all" else (args.mode,)

    cases = discover_suites(repo_root, selected_suites, args.wine_extensions)
    cases = _filter_cases(cases, args.filter_expr)
    if args.limit is not None:
        cases = cases[: args.limit]

    if args.list:
        grouped: dict[str, list[TestCase]] = defaultdict(list)
        for c in cases:
            grouped[c.suite].append(c)
        for s in selected_suites:
            items = grouped.get(s, [])
            for c in items:
                print(f"{s}\t{c.full_name}")
        print("---")
        for s in selected_suites:
            print(f"{s}: {len(grouped.get(s, []))}")
        print(f"total: {len(cases)}")
        return 0

    caps: RunnerCaps | None = None
    if not args.compile_only:
        assert args.runner is not None
        runner_path = args.runner.expanduser().resolve()
        if not runner_path.is_file():
            print(f"error: runner binary not found: {runner_path}", file=sys.stderr)
            return 2
        if not os.access(runner_path, os.X_OK):
            print(f"error: runner is not executable: {runner_path}", file=sys.stderr)
            return 2
        caps = probe_runner(runner_path)
        if args.verbose:
            print(
                f"runner: {caps.path} (blood={caps.is_blood}, "
                f"interp_flag={'--no-jit' if caps.has_no_jit else ('--interp' if caps.has_interp else 'env-only')}, "
                f"removable_prefix={caps.has_removable_mount})",
                file=sys.stderr,
            )

    if not cases:
        print("0 matching tests.")
        return 0

    tools = detect_toolchain(args)
    check_h = (tests_dir / "os_guests/check.h").read_bytes()
    runtime_h = (tests_dir / "os_guests/wine/runtime.h").read_bytes()
    headers = {
        "core": check_h,
        "wine": check_h + b"\n" + runtime_h,
    }
    cache_dir = args.cache_dir.expanduser().resolve()
    cache_dir.mkdir(parents=True, exist_ok=True)
    host_cpu = detect_host_cpu()

    stop_event = threading.Event()
    results: list[TestResult] = []
    t_start = time.monotonic()
    total_cases = len(cases)
    completed_cases = 0
    is_tty = sys.stderr.isatty()
    running_counts: Counter[str] = Counter()

    pool = ThreadPoolExecutor(max_workers=args.jobs)
    try:
        futures = {
            pool.submit(
                _execute_case,
                case,
                modes,
                tools,
                headers,
                cache_dir,
                caps,
                repo_root,
                host_cpu,
                args.timeout,
                args.keep_tmp,
                args.compile_only,
                stop_event,
            ): case
            for case in cases
        }
        for fut in as_completed(futures):
            case_results = fut.result()
            results.extend(case_results)
            completed_cases += 1
            for r in case_results:
                running_counts[r.status] += 1
                if args.verbose:
                    tag = r.status.upper()
                    extra = f" — {r.reason}" if r.reason else ""
                    kept = f" (tmp={r.tmp_dir})" if r.tmp_dir else ""
                    print(
                        f"[{tag:<11}] {r.suite}:{r.name} ({r.mode}, {r.elapsed_ms}ms"
                        f"{', cached' if r.cache_hit else ''}){extra}{kept}",
                        file=sys.stderr,
                    )
            if not args.verbose and total_cases > 20 and (
                completed_cases % 50 == 0 or completed_cases == total_cases
            ):
                msg = (
                    f"[{completed_cases:>{len(str(total_cases))}}/{total_cases}] "
                    f"pass={running_counts['passed']} fail={running_counts['failed']} "
                    f"skip={running_counts['skipped']} cerr={running_counts['compile_err']} "
                    f"to={running_counts['timeout']}"
                )
                if is_tty:
                    print(f"\r{msg}", end="", file=sys.stderr, flush=True)
                else:
                    print(msg, file=sys.stderr, flush=True)
        if not args.verbose and is_tty and total_cases > 20:
            print(file=sys.stderr)
        pool.shutdown(wait=True)
    except KeyboardInterrupt:
        stop_event.set()
        pool.shutdown(wait=False, cancel_futures=True)
        print("\nInterrupted.", file=sys.stderr)
        return 130

    elapsed_ms = int((time.monotonic() - t_start) * 1000)
    # Deterministic ordering matching discovery order.
    order = {(c.suite, c.full_name): i for i, c in enumerate(cases)}
    mode_order = {m: i for i, m in enumerate((*MODES, "compile"))}
    results.sort(key=lambda r: (order.get((r.suite, r.full_name), 0), mode_order.get(r.mode, 0)))

    summary_suites, summary_modes, bucket_rows = _print_summary(
        results, selected_suites, modes, args.compile_only, elapsed_ms
    )

    if args.json_path is not None:
        args.json_path.parent.mkdir(parents=True, exist_ok=True)
        payload = {
            "schema_version": 1,
            "runner": str(caps.path) if caps else None,
            "runner_is_blood": caps.is_blood if caps else None,
            "repo_root": str(repo_root),
            "cache_dir": str(cache_dir),
            "suites": list(selected_suites),
            "modes": list(("compile",) if args.compile_only else modes),
            "filter": args.filter_expr,
            "limit": args.limit,
            "compile_only": args.compile_only,
            "elapsed_ms": elapsed_ms,
            "summary": summary_suites,
            "summary_by_mode": summary_modes,
            "failure_buckets": bucket_rows,
            "results": [
                {
                    "suite": r.suite,
                    "name": r.name,
                    "full_name": r.full_name,
                    "mode": r.mode,
                    "status": r.status,
                    "failure_kind": r.failure_kind,
                    "exit_code": r.exit_code,
                    "elapsed_ms": r.elapsed_ms,
                    "cache_hit": r.cache_hit,
                    "reason": r.reason,
                    "tmp_dir": r.tmp_dir,
                    "output_tail": r.output_tail,
                }
                for r in results
            ],
        }
        args.json_path.write_text(json.dumps(payload, indent=2) + "\n", encoding="utf-8")

    tot = summary_suites["total"]
    return 0 if (tot["failed"] == 0 and tot["compile_err"] == 0 and tot["timeout"] == 0) else 1


if __name__ == "__main__":
    raise SystemExit(main())
