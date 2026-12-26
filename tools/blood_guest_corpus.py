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
  - `gpu`:   standalone GPU E2E C guests (`d3d12_e2e`, `d3d12_advanced_e2e`,
             `d3d11_e2e`, `d3d10_e2e`, `vulkan_e2e`, `opengl_e2e`, `sm13_e2e`,
             `sm13_precompiled`, plus any standalone `os_guests/*.c`)
  - `e2e`:   standalone runtime E2E C guests (`create_process_guest`,
             `fail_loudly_e2e`, `run_limits_and_json`, `stub_report_e2e`)

Strictly Python 3.10+ standard library only.
"""

from __future__ import annotations

import argparse
from collections import Counter, defaultdict
from concurrent.futures import ThreadPoolExecutor, as_completed
import atexit
from dataclasses import dataclass, field, replace
import hashlib
import json
import math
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
_ACTIVE_CACHE_DIR = Path(DEFAULT_CACHE_DIR)
DEFAULT_TIMEOUT_SECS = 45.0
STUBS_TIMEOUT_SECS = 180.0
SUITES = ("os", "stubs", "abi", "wine", "gpu", "e2e")
MODES = ("interp", "jit", "aot", "aot-only", "aot-strict")


def _mode_uses_aot(mode: str) -> bool:
    return mode in ("aot", "aot-only", "aot-strict")


def _mode_is_aot_only(mode: str) -> bool:
    return mode in ("aot-only", "aot-strict")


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
    "PORT_AOT_ONLY",
    "PORT_AOT_STRICT",
    "PORT_AOT_CPU_FEATS",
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
    extra_link_flags: tuple[str, ...] = ()
    two_step_link: bool = False
    no_default_warnings: bool = False
    def_lib: tuple[str, str] | None = None
    extra_env: tuple[tuple[str, str], ...] = ()
    extra_runner_args: tuple[str, ...] = ()
    expected_exit_code: int = 0
    allow_forbidden: bool = False
    forbidden_markers: tuple[str, ...] = ()
    windowed: bool = False
    compile_skip_reason: str | None = None
    external_builder: str = ""
    sub_cases: tuple[TestCase, ...] = ()
    gpu_meta: tuple[tuple[str, Any], ...] = ()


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
    has_aot_only: bool = False
    has_aot_max_blocks: bool = False
    has_prewarm_shaders: bool = False
    has_verify_pso_cache: bool = False
    has_report_json: bool = False
    has_verify_vulkan_package: bool = False
    port_factory: Path | None = None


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


# ---------------------------------------------------------------------------
# GPU fixture helpers (DXBC containers, XXH64, optional external asset probes)
# ---------------------------------------------------------------------------

_MASK32 = 0xFFFF_FFFF
_MASK64 = 0xFFFF_FFFF_FFFF_FFFF
_XXH_P1 = 0x9E37_79B1_85EB_CA87
_XXH_P2 = 0xC2B2_AE3D_27D4_EB4F
_XXH_P3 = 0x1656_67B1_9E37_79F9
_XXH_P4 = 0x85EB_CA77_C2B2_AE63
_XXH_P5 = 0x27D4_EB2F_1656_67C5
_MD5_K = tuple(int(abs(math.sin(i + 1)) * 4294967296.0) & _MASK32 for i in range(64))
_MD5_S = (
    (7, 12, 17, 22),
    (5, 9, 14, 20),
    (4, 11, 16, 23),
    (6, 10, 15, 21),
)
_METAL_ERROR_MARKERS = (
    "MTLDebugRenderCommandEncoder",
    "MTLDebugComputeCommandEncoder",
    "Shader Validation Error",
    "GPU Address Error",
    "GPU Address Fault",
    "IOGPUCommandBufferError",
)
_D3D12_ADVANCED_FORBIDDEN = (
    "GPU Address Fault",
    "IOGPUCommandBufferError",
    "Shader Validation Error",
    "Invalid Metal usage",
    "Error detected in dispatch",
    "Invalid device load",
    "Invalid device store",
    "FAIL ",
)
_D3D12_ADVANCED_MARKERS = (
    "ADVANCED DXR matched 24 ray payloads and both guards",
    "ADVANCED RayQuery matched 16 rays through table and root SRVs",
    "ADVANCED AS+MS+PS matched all 1024 RGBA8 pixels",
    "ADVANCED counted AS+MS+PS matched all 1024 RGBA8 pixels",
    "ADVANCED MS+PS matched all 1024 RGBA8 pixels",
    "ADVANCED VS+GS+PS matched all 1024 RGBA8 pixels",
    "ADVANCED tri VS+HS+DS+PS matched all 1024 RGBA8 pixels",
    "ADVANCED tri VS+HS+DS+GS+PS matched all 1024 RGBA8 pixels",
    "ADVANCED quad VS+HS+DS+PS matched all 1024 RGBA8 pixels",
    "ADVANCED PASS",
)
_D3D12_ADVANCED_DXIL = (
    ("native_ray", "d3d12-metal", "native_ray"),
    ("ray_query", "d3d12-metal", "rayquery.cs"),
    ("mesh_as", "d3d12-metal", "mesh.as"),
    ("mesh_ms", "d3d12-metal", "mesh.ms"),
    ("mesh_direct", "d3d12-metal", "mesh_direct.ms"),
    ("mesh_ps", "d3d12-metal", "mesh.ps"),
    ("gs_vs", "dxil-metal", "geometry/VS"),
    ("gs_tri", "dxil-metal", "geometry/Triangles"),
    ("gs_ps", "dxil-metal", "geometry/Color"),
    ("tri_vs", "d3d12-metal", "tess_tri.vs"),
    ("tri_hs", "d3d12-metal", "tess_tri.hs"),
    ("tri_ds", "d3d12-metal", "tess_tri.ds"),
    ("quad_vs", "d3d12-metal", "tess_quad.vs"),
    ("quad_hs", "d3d12-metal", "tess_quad.hs"),
    ("quad_ds", "d3d12-metal", "tess_quad.ds"),
    ("tess_gs", "d3d12-metal", "tess_swizzle.gs"),
    ("tess_ps", "d3d12-metal", "tess_color.ps"),
)
_D3D11_E2E_MARKERS = (
    "D3D11_E2E: window created",
    "D3D11_E2E: device+swapchain created",
    "D3D11_E2E: QI chain verified",
    "D3D11_E2E: original signatures and thread group verified",
    "D3D11_E2E: 256x256 frame1 corner=(0,64,255,255) center=(0,255,0,255)",
    "D3D11_E2E: 256x256 frame2 corner=(0,64,255,255) center=(0,255,0,255)",
    "D3D11_E2E: 320x200 corner=(128,0,128,255) center=(255,255,0,255) far=(128,0,128,255)",
    "D3D11_E2E: separate VS and PS b0 verified",
    "D3D11_E2E: auto-resize 192x160 verified",
    "D3D11_E2E: compute dispatch verified (64/64 float4 exact match)",
    "D3D11_E2E: PASS ALL",
)
_D3D11_LIBS = ("d3d11", "dxgi", "user32", "kernel32", "uuid")
_D3D11_SDL_NAMES = (
    "VertexShader",
    "PixelShader_Colors",
    "PixelShader_Textures",
    "PixelShader_YUV_JPEG",
    "PixelShader_YUV_BT601",
    "PixelShader_YUV_BT709",
    "PixelShader_NV12_JPEG",
    "PixelShader_NV12_BT601",
    "PixelShader_NV12_BT709",
    "PixelShader_NV21_JPEG",
    "PixelShader_NV21_BT601",
    "PixelShader_NV21_BT709",
)
_SM13_ANGLE_NAMES = (
    "standardvs",
    "passthroughps",
    "componentmaskps",
    "componentmaskpremultps",
    "componentmaskunmultps",
    "luminanceps",
    "luminancepremultps",
    "luminanceunmultps",
)
_VULKAN_E2E_MARKERS = (
    "VK_E2E_START",
    "WINDOW_CREATED",
    "STATIC_IMPORT_OK",
    "DYNAMIC_LOAD_OK",
    "INSTANCE_CREATED",
    "WIN32_SURFACE_CREATED",
    "PHYSICAL_DEVICE",
    "DEVICE_CREATED",
    "DEVICE_PROCS_RESOLVED",
    "ALLOCATOR_SANITIZE_OK",
    "PIPELINE_CREATED",
    "SWAPCHAIN1_CREATED",
    "PRE_RESIZE_FRAME_0_PRESENTED",
    "PRE_RESIZE_FRAME_1_PRESENTED",
    "PIXEL_READBACK pre_resize_corner",
    "PIXEL_READBACK pre_resize_center",
    "PRE_RESIZE_READBACK_OK",
    "PRE_RESIZE_FRAME_2_PRESENTED",
    "WINDOW_RESIZED client=320x200",
    "SWAPCHAIN2_CREATED",
    "POST_RESIZE_FRAME_0_PRESENTED",
    "POST_RESIZE_FRAME_1_PRESENTED",
    "PIXEL_READBACK post_resize_corner",
    "PIXEL_READBACK post_resize_center",
    "POST_RESIZE_READBACK_OK",
    "POST_RESIZE_FRAME_2_PRESENTED",
    "VK_E2E_PASS",
)
_VULKAN_COMPUTE_MARKERS = tuple(
    f"COMPUTE_READBACK layout={layout} spec={spec} words=192"
    for layout in (0, 1)
    for spec in (0, 1)
)
_VULKAN_DIRECT_SAMPLES = (
    ("TRI_V", "triangle.vert", "ce3b705e8360f0f16ea76d5bcfddc103"),
    ("TRI_F", "triangle.frag", "ad78f697008a53ad180373d6fd749629"),
    ("UI_V", "imgui.vert", "b01a7f60851320a1446087054e1a0a5a"),
    ("UI_F", "imgui.frag", "c8a25384aaefe2add4777bb5fbcc1e9d"),
    ("SEP_V", "separate_image_sampler/glsl/separate_image_sampler.vert", "23eaa3ee38403d036d6e5a527139fda0"),
    ("SEP_F", "separate_image_sampler/glsl/separate_image_sampler.frag", "c04365190246ecbb89b02cf8fc1231f0"),
    ("FORCES", "compute_nbody/glsl/particle_calculate.comp", "96af51d09871bd8d56cda8db35f9b91c"),
    ("PARTICLE", "compute_nbody/glsl/particle_integrate.comp", "d0105d3f9c19c6842a387cbbcf4587d5"),
)
_VULKAN_DIRECT_WGSL = (
    ("LENGTH", "vulkan_lengths.wgsl"),
    ("DYNAMIC", "vulkan_dynamic.wgsl"),
    ("RASTER_V", "vulkan_raster_vertex.wgsl"),
    ("RASTER_F", "vulkan_raster_fragment.wgsl"),
)
_VULKAN_TIMELINE_INPUTS = (
    ("G_INIT", "glsl/game_of_life_init.comp.spv", "750b4cd83ef560f503269435a26b04cbad3f8ad79d20fc0a26555801dbf29162"),
    ("G_UPDATE", "glsl/game_of_life_update.comp.spv", "866c3bb9485a44caa2aa5a5ea076f20814fcec5039d6082aba8d1b089a6df0f3"),
    ("G_MUTATE", "glsl/game_of_life_mutate.comp.spv", "7ebc3881722dd7d7dbb84325efbfc07f66a789066f7f89093cdac66840536292"),
    ("G_VERT", "glsl/render.vert.spv", "c2c64247e3c003305e050680ec7ab175cd2a7f377a7a65da129dcb72c2349725"),
    ("G_FRAG", "glsl/render.frag.spv", "aaed3b8f6e834a96e35c4f3e5bdabc002214a5c5751b370cf72571d45d5fe103"),
    ("S_INIT", "slang/game_of_life_init.comp.spv", "af953e4a63479c484fad2ae4b982ad88642455e734f17eb7067151c74e085c3a"),
    ("S_UPDATE", "slang/game_of_life_update.comp.spv", "a2df8899b20fd97f4916cd5e070f326ecc6e61a154038673011fa1b7b633a8d3"),
    ("S_MUTATE", "slang/game_of_life_mutate.comp.spv", "f3a309a8872217e43d917dd23938827f511c0c752183c5094040bfdd93ebaffd"),
    ("S_VERT", "slang/render.vert.spv", "8470649487b064e572fe2887e6af40d02a34048de26f8f1c0575daf0110cf1aa"),
    ("S_FRAG", "slang/render.frag.spv", "906d2e49d422d1c31c115e7932d21794002464e60bb3d49932270688df9b189e"),
)


def _rotl32(val: int, shift: int) -> int:
    val &= _MASK32
    return ((val << shift) | (val >> (32 - shift))) & _MASK32


def _rotl64(val: int, shift: int) -> int:
    val &= _MASK64
    return ((val << shift) | (val >> (64 - shift))) & _MASK64


def _xxh64(data: bytes, seed: int) -> int:
    """Reference XXH64 matching `crates/dxil-metal/src/hash.rs`."""
    def xround(acc: int, inp: int) -> int:
        return (_rotl64((acc + ((inp * _XXH_P2) & _MASK64)) & _MASK64, 31) * _XXH_P1) & _MASK64

    def xmerge(acc: int, val: int) -> int:
        return (((acc ^ xround(0, val)) * _XXH_P1) + _XXH_P4) & _MASK64

    n = len(data)
    i = 0
    if n >= 32:
        v = [
            (seed + _XXH_P1 + _XXH_P2) & _MASK64,
            (seed + _XXH_P2) & _MASK64,
            seed & _MASK64,
            (seed - _XXH_P1) & _MASK64,
        ]
        while i + 32 <= n:
            for k in range(4):
                v[k] = xround(v[k], struct.unpack_from("<Q", data, i + k * 8)[0])
            i += 32
        h = (_rotl64(v[0], 1) + _rotl64(v[1], 7) + _rotl64(v[2], 12) + _rotl64(v[3], 18)) & _MASK64
        for vk in v:
            h = xmerge(h, vk)
    else:
        h = (seed + _XXH_P5) & _MASK64
    h = (h + n) & _MASK64
    while i + 8 <= n:
        h ^= xround(0, struct.unpack_from("<Q", data, i)[0])
        h = ((_rotl64(h, 27) * _XXH_P1) + _XXH_P4) & _MASK64
        i += 8
    if i + 4 <= n:
        h ^= (struct.unpack_from("<I", data, i)[0] * _XXH_P1) & _MASK64
        h = ((_rotl64(h, 23) * _XXH_P2) + _XXH_P3) & _MASK64
        i += 4
    while i < n:
        h ^= (data[i] * _XXH_P5) & _MASK64
        h = (_rotl64(h, 11) * _XXH_P1) & _MASK64
        i += 1
    h ^= h >> 33
    h = (h * _XXH_P2) & _MASK64
    h ^= h >> 29
    h = (h * _XXH_P3) & _MASK64
    return (h ^ (h >> 32)) & _MASK64


def _dxil_hash128_hex(data: bytes) -> str:
    """Two-lane XXH64 hex digest matching `dxil_metal::hash::hash128`."""
    hi = _xxh64(data, 0x4157_3253_4841_4452)
    lo = _xxh64(data, 0x6177_3273_6861_6472)
    return f"{hi:016x}{lo:016x}"


def _dxbc_checksum(data: bytes) -> bytes:
    """Modified MD5 DXBC checksum matching `dxil_metal::hash::dxbc_checksum`."""
    state = [0x6745_2301, 0xEFCD_AB89, 0x98BA_DCFE, 0x1032_5476]

    def transform(block: bytes | bytearray) -> None:
        x = struct.unpack("<16I", block)
        a, b, c, d = state
        for i in range(64):
            q = i >> 4
            if q == 0:
                f, g = (b & c) | ((~b & _MASK32) & d), i
            elif q == 1:
                f, g = (d & b) | ((~d & _MASK32) & c), (5 * i + 1) & 15
            elif q == 2:
                f, g = b ^ c ^ d, (3 * i + 5) & 15
            else:
                f, g = c ^ (b | (~d & _MASK32)), (7 * i) & 15
            t = d
            d = c
            c = b
            b = (b + _rotl32(a + f + _MD5_K[i] + x[g], _MD5_S[q][i & 3])) & _MASK32
            a = t
        state[0] = (state[0] + a) & _MASK32
        state[1] = (state[1] + b) & _MASK32
        state[2] = (state[2] + c) & _MASK32
        state[3] = (state[3] + d) & _MASK32

    n = len(data)
    full = n // 64
    for blk in range(full):
        transform(data[blk * 64 : blk * 64 + 64])
    rem = data[full * 64 :]
    bits = (n << 3) & _MASK32
    tail = (1 | (n << 1)) & _MASK32
    last = bytearray(64)
    if len(rem) < 56:
        struct.pack_into("<I", last, 0, bits)
        last[4 : 4 + len(rem)] = rem
        last[4 + len(rem)] = 0x80
        struct.pack_into("<I", last, 60, tail)
        transform(last)
    else:
        row = bytearray(64)
        row[: len(rem)] = rem
        row[len(rem)] = 0x80
        transform(row)
        struct.pack_into("<I", last, 0, bits)
        struct.pack_into("<I", last, 60, tail)
        transform(last)
    return struct.pack("<4I", *state)


def _dxbc_build_container(parts: list[tuple[bytes, bytes]]) -> bytes:
    """Build a signed DXBC container matching `dxil_metal::dxbc::build_container`."""
    header = 32 + len(parts) * 4
    total = header + sum(8 + len(d) for _, d in parts)
    out = bytearray()
    out.extend(b"DXBC")
    out.extend(b"\x00" * 16)
    out.extend(struct.pack("<HHII", 1, 0, total, len(parts)))
    off = header
    for _, d in parts:
        out.extend(struct.pack("<I", off))
        off += 8 + len(d)
    for fourcc, d in parts:
        out.extend(fourcc)
        out.extend(struct.pack("<I", len(d)))
        out.extend(d)
    out[4:20] = _dxbc_checksum(bytes(out[20:]))
    return bytes(out)


def _dxbc_sign_container(raw: bytes) -> bytes:
    """Populate a zero DXBC checksum and verify existing non-zero checksums."""
    if len(raw) < 32 or raw[:4] != b"DXBC":
        raise ValueError("invalid DXBC container header")
    size = struct.unpack_from("<I", raw, 24)[0]
    if size < 32 or size > len(raw):
        raise ValueError(f"invalid DXBC container size {size}")
    digest = _dxbc_checksum(raw[20:size])
    if raw[4:20] == b"\x00" * 16:
        buf = bytearray(raw)
        buf[4:20] = digest
        return bytes(buf)
    if raw[4:20] != digest:
        raise ValueError("DXBC container checksum mismatch")
    return raw


def _u32_le(words: list[int] | tuple[int, ...]) -> bytes:
    return struct.pack(f"<{len(words)}I", *(w & _MASK32 for w in words))


def _f32_bits(val: float) -> int:
    return struct.unpack("<I", struct.pack("<f", val))[0]


def _c_u8_array(name: str, data: bytes) -> str:
    return f"static const unsigned char {name}[] = {{{','.join(str(b) for b in data)}}};\n"


def _d3d11_scale_vertex_dxbc() -> bytes:
    inp = _u32_le((1, 8, 32, 0, 0, 3, 0, 0x0F0F)) + b"POSITION\x00\x00\x00\x00"
    out = _u32_le((1, 8, 32, 0, 1, 3, 0, 0x000F)) + b"SV_Position\x00"
    prog = _u32_le((
        0x10040, 22,
        0x04000059, 0x00208E46, 0, 1,
        0x0300005F, 0x001010F2, 0,
        0x04000067, 0x001020F2, 0, 1,
        0x08000038, 0x001020F2, 0, 0x00101E46, 0, 0x00208E46, 0, 0,
        0x0100003E,
    ))
    return _dxbc_build_container([(b"ISGN", inp), (b"OSGN", out), (b"SHDR", prog)])


def _d3d11_sparse_compute_dxbc(cb: int) -> bytes:
    body = (
        0x0100406A,
        0x04000059, 0x00208E46, cb, 1,
        0x030000A1, 0x00107000, 3,
        0x0300009D, 0x0011E000, 1,
        0x0200005F, 0x00020012,
        0x02000068, 2,
        0x0400009B, 4, 1, 1,
        0x06000029, 0x00100012, 0, 0x0002000A, 0x00004001, 2,
        0x070000A5, 0x00100012, 1, 0x0010000A, 0, 0x00107006, 3,
        0x0800001E, 0x00100012, 1, 0x0010000A, 1, 0x0020800A, cb, 0,
        0x070000A6, 0x0011E012, 1, 0x0010000A, 0, 0x0010000A, 1,
        0x0100003E,
    )
    prog = _u32_le((0x50050, len(body) + 2, *body))
    empty = _u32_le((0, 8))
    return _dxbc_build_container([(b"ISGN", empty), (b"OSGN", empty), (b"SHEX", prog)])


def _d3d11_mrt_pixel_dxbc() -> bytes:
    out = _u32_le((2, 8, 56, 0, 0, 3, 0, 15, 56, 1, 0, 3, 1, 15)) + b"SV_Target\x00\x00\x00"
    prog = _u32_le((
        0x50, 25,
        0x04000059, 0x00208E46, 2, 2,
        0x03000065, 0x001020F2, 0,
        0x03000065, 0x001020F2, 1,
        0x06000036, 0x001020F2, 0, 0x00208E46, 2, 0,
        0x06000036, 0x001020F2, 1, 0x00208E46, 2, 1,
        0x0100003E,
    ))
    return _dxbc_build_container([(b"ISGN", _u32_le((0, 8))), (b"OSGN", out), (b"SHEX", prog)])


def _d3d11_input_dxbc() -> tuple[bytes, bytes]:
    vs_in = (
        _u32_le((3, 8, 80, 0, 0, 3, 0, 0xF0F, 89, 0, 0, 3, 1, 0x407, 89, 1, 0, 3, 2, 0xE0F))
        + b"POSITION\x00VALUE\x00\x00"
    )
    vs_out = _u32_le((2, 8, 56, 0, 0, 3, 0, 15, 62, 0, 1, 3, 1, 15)) + b"VALUE\x00SV_Position\x00\x00\x00"
    vs_prog = _u32_le((
        0x10040, 34,
        0x0300005F, 0x001010F2, 0,
        0x0300005F, 0x00101072, 1,
        0x0300005F, 0x001010F2, 2,
        0x03000065, 0x001020F2, 0,
        0x04000067, 0x001020F2, 1, 1,
        0x05000036, 0x00102012, 0, 0x00101AA6, 1,
        0x05000036, 0x001020E2, 0, 0x00101E46, 2,
        0x05000036, 0x001020F2, 1, 0x00101E46, 0,
        0x0100003E,
    ))
    ps_in = _u32_le((1, 8, 32, 0, 0, 3, 0, 0xF0F)) + b"VALUE\x00\x00\x00"
    ps_out = _u32_le((1, 8, 32, 0, 0, 3, 0, 15)) + b"SV_Target\x00\x00\x00"
    ps_prog = _u32_le((
        0x40, 14,
        0x03000862, 0x001010F2, 0,
        0x03000065, 0x001020F2, 0,
        0x05000036, 0x001020F2, 0, 0x00101E46, 0,
        0x0100003E,
    ))
    return (
        _dxbc_build_container([(b"ISGN", vs_in), (b"OSGN", vs_out), (b"SHDR", vs_prog)]),
        _dxbc_build_container([(b"ISGN", ps_in), (b"OSGN", ps_out), (b"SHDR", ps_prog)]),
    )


def _d3d10_signature(name: str, system: int, mask: int) -> bytes:
    raw = bytearray(_u32_le((1, 8, 32, 0, system, 3, 0, mask)))
    raw.extend(name.encode("ascii") + b"\x00")
    while len(raw) % 4:
        raw.append(0)
    return bytes(raw)


def _d3d10_shaders_header(case_kind: str) -> str:
    """Synthesize `shaders.h` matching `crates/port-loader/tests/d3d10_e2e.rs`."""
    header = [
        "#define HLSL 0\n",
        f"#define SAMPLE {1 if case_kind == 'sample' else 0}\n",
        f"#define GEOMETRY {1 if case_kind == 'geometry' else 0}\n",
        f"#define STREAM_OUT {1 if case_kind == 'stream' else 0}\n",
        f"#define INSTANCED {1 if case_kind == 'instanced' else 0}\n",
    ]
    empty = _u32_le((0, 8))
    target = _d3d10_signature("SV_Target", 0, 0xF)
    pos_out = _d3d10_signature("SV_Position", 1, 0xF)
    for minor in (0, 1):
        model = 0x40 | minor
        if case_kind == "instanced":
            vs_prog = _u32_le((
                0x0001_0000 | model, 20,
                0x0300_005F, 0x0010_10F2, 0,
                0x0300_005F, 0x0010_10F2, 1,
                0x0400_0067, 0x0010_20F2, 0, 1,
                0x0700_0000, 0x0010_20F2, 0, 0x0010_1E46, 0, 0x0010_1E46, 1,
                0x0100_003E,
            ))
            vs_in = _u32_le((2, 8, 56, 0, 0, 3, 0, 0xF0F, 65, 0, 0, 3, 1, 0xF0F)) + b"POSITION\x00OFFSET\x00"
        else:
            vs_prog = _u32_le((
                0x0001_0000 | model, 15,
                0x0300_005F, 0x0010_10F2, 0,
                0x0400_0067, 0x0010_20F2, 0, 1,
                0x0500_0036, 0x0010_20F2, 0, 0x0010_1E46, 0,
                0x0100_003E,
            ))
            vs_in = _d3d10_signature("POSITION", 0, 0xF0F)
        if case_kind == "sample":
            ps_prog = _u32_le((
                model, 27,
                0x0400_0059, 0x0020_8E46, 2, 1,
                0x0300_005A, 0x0010_6000, 1,
                0x0400_1858, 0x0010_7000, 3, 0x5555,
                0x0300_0065, 0x0010_20F2, 0,
                0x0A00_0045, 0x0010_20F2, 0, 0x0020_8E46, 2, 0,
                0x0010_7E46, 3, 0x0010_6000, 1,
                0x0100_003E,
            ))
            ps_parts: list[tuple[bytes, bytes]] = []
        else:
            ps_prog = _u32_le((
                model, 16,
                0x0400_0059, 0x0020_8E46, 2, 1,
                0x0300_0065, 0x0010_20F2, 0,
                0x0600_0036, 0x0010_20F2, 0, 0x0020_8E46, 2, 0,
                0x0100_003E,
            ))
            rdef = _u32_le((
                1, 28, 1, 52, 0xFFFF_0400 | minor, 0, 0,
                124, 1, 84, 16, 0, 0,
                124, 0, 0, 0, 0, 2, 1, 0,
                132, 0, 16, 2, 108, 0,
                0x0003_0001, 0x0004_0001, 0, 0,
            )) + b"Params\x00\x00tint\x00\x00\x00\x00"
            ps_parts = [(b"RDEF", rdef)]
        ps_parts.extend([(b"ISGN", empty), (b"OSGN", target), (b"SHDR", ps_prog)])
        stages: list[tuple[str, bytes]] = [
            ("vs", _dxbc_build_container([(b"ISGN", vs_in), (b"OSGN", pos_out), (b"SHDR", vs_prog)])),
            ("ps", _dxbc_build_container(ps_parts)),
        ]
        if case_kind in ("geometry", "stream"):
            gs_words = [
                0x0002_0000 | model, 39,
                0x0100_085D,
                0x0100_285C,
                0x0200_005E, 3,
                0x0400_0067, 0x0010_20F2, 0, 1,
            ]
            one = _f32_bits(1.0)
            for vx, vy in ((-1.0, 1.0), (3.0, 1.0), (-1.0, -3.0)):
                gs_words.extend((
                    0x0800_0036, 0x0010_20F2, 0, 0x0000_4002,
                    _f32_bits(vx), _f32_bits(vy), 0, one,
                    0x0100_0013,
                ))
            gs_words.extend((0x0100_0009, 0x0100_003E))
            stages.append((
                "gs",
                _dxbc_build_container([(b"ISGN", empty), (b"OSGN", pos_out), (b"SHDR", _u32_le(gs_words))]),
            ))
        for sname, sbytes in stages:
            header.append(_c_u8_array(f"{sname}{minor}", sbytes))
    return "".join(header)


def _d3d12_advanced_shaders_header(repo_root: Path) -> str:
    crates = repo_root / "crates"
    lines: list[str] = []
    for name, krate, rel in _D3D12_ADVANCED_DXIL:
        raw = (crates / krate / "tests/fixtures" / f"{rel}.dxil").read_bytes()
        signed = _dxbc_sign_container(raw)
        lines.append(f"static const unsigned char {name}[] = {{\n")
        for off in range(0, len(signed), 32):
            lines.append(",".join(str(b) for b in signed[off : off + 32]) + ",\n")
        lines.append("};\n")
    return "".join(lines)


def _env_file(var: str) -> Path | None:
    val = os.environ.get(var, "").strip()
    if not val:
        return None
    p = Path(os.path.expanduser(val))
    return p if p.is_file() else None


def _env_dir(var: str) -> Path | None:
    val = os.environ.get(var, "").strip()
    if not val:
        return None
    p = Path(os.path.expanduser(val))
    return p if p.is_dir() else None


_NAGA_HELPER_CACHE: Path | None = None
_NAGA_HELPER_TRIED = False


def _ensure_naga_helper() -> Path | None:
    """Build `tools/naga-wgsl2spv` offline in a staged temp dir so the repo stays clean."""
    global _NAGA_HELPER_CACHE, _NAGA_HELPER_TRIED
    if _NAGA_HELPER_TRIED:
        return _NAGA_HELPER_CACHE
    _NAGA_HELPER_TRIED = True
    helper_dir = Path(__file__).resolve().parent / "naga-wgsl2spv"
    manifest = helper_dir / "Cargo.toml"
    src_main = helper_dir / "src/main.rs"
    cargo = shutil.which("cargo")
    if not (manifest.is_file() and src_main.is_file() and cargo):
        return None
    digest = hashlib.sha256(manifest.read_bytes() + src_main.read_bytes()).hexdigest()[:12]
    cache_bin = _ACTIVE_CACHE_DIR / f"naga-wgsl2spv-{digest}"
    if cache_bin.is_file() and os.access(cache_bin, os.X_OK):
        _NAGA_HELPER_CACHE = cache_bin
        return cache_bin
    try:
        with tempfile.TemporaryDirectory(prefix="bgc-naga-build-") as td:
            tdir = Path(td)
            (tdir / "src").mkdir()
            shutil.copy2(manifest, tdir / "Cargo.toml")
            shutil.copy2(src_main, tdir / "src/main.rs")
            root_lock = Path(__file__).resolve().parent.parent / "Cargo.lock"
            if root_lock.is_file():
                shutil.copy2(root_lock, tdir / "Cargo.lock")
            env = dict(os.environ)
            env["CARGO_TARGET_DIR"] = str(tdir / "target")
            res = subprocess.run(
                [cargo, "build", "--offline", "--release", "--manifest-path", str(tdir / "Cargo.toml")],
                env=env,
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
                timeout=120,
                check=False,
            )
            built = tdir / "target/release/naga-wgsl2spv"
            if res.returncode != 0 or not built.is_file():
                return None
            cache_bin.parent.mkdir(parents=True, exist_ok=True)
            tmp_out = cache_bin.with_suffix(".tmp")
            shutil.copy2(built, tmp_out)
            os.replace(tmp_out, cache_bin)
            _NAGA_HELPER_CACHE = cache_bin
            return cache_bin
    except (OSError, subprocess.SubprocessError):
        return None


def _find_naga_cli() -> Path | None:
    found = _resolve_tool(None, "NAGA", "naga", ("/opt/homebrew/bin/naga", "/usr/local/bin/naga"))
    return found if found is not None else _ensure_naga_helper()


def _find_dxc() -> tuple[Path | None, Path | None]:
    """Return `(dylib, cli)` for optional DXC runtime HLSL compilation."""
    dxcompiler = os.environ.get("DXCOMPILER", "").strip()
    dylib_cands = [
        "~/.local/lib/libdxcompiler.dylib",
        "~/.local/src/DirectXShaderCompiler/build/lib/libdxcompiler.dylib",
        "/opt/homebrew/lib/libdxcompiler.dylib",
        "/usr/local/lib/libdxcompiler.dylib",
    ]
    if dxcompiler:
        dylib_cands.insert(0, dxcompiler)
    dylib = _resolve_tool(None, "DXC_DYLIB", "libdxcompiler.dylib", tuple(dylib_cands))
    cli = _resolve_tool(
        None,
        "DXC",
        "dxc",
        (
            "~/.local/bin/dxc",
            "/opt/homebrew/bin/dxc",
            "/usr/local/bin/dxc",
            "/opt/homebrew/opt/directx-shader-compiler/bin/dxc",
        ),
    )
    return dylib, cli


def _find_moltenvk_dylib() -> Path | None:
    cands: list[str] = []
    for var in ("PORT_VULKAN_DYLIB", "PORT_MOLTENVK_DYLIB", "MOLTENVK_DYLIB"):
        val = os.environ.get(var, "").strip()
        if val:
            cands.append(val)
    cands.extend(("/opt/homebrew/lib/libMoltenVK.dylib", "/usr/local/lib/libMoltenVK.dylib"))
    sdk = os.environ.get("VULKAN_SDK", "").strip()
    if sdk:
        cands.append(str(Path(sdk) / "lib/libMoltenVK.dylib"))
    for avar in ("ANDROID_HOME", "ANDROID_SDK_ROOT"):
        asdk = os.environ.get(avar, "").strip()
        if asdk:
            cands.append(str(Path(asdk) / "emulator/lib64/vulkan/libMoltenVK.dylib"))
    cands.append("~/Library/Android/sdk/emulator/lib64/vulkan/libMoltenVK.dylib")
    for cand in cands:
        p = Path(os.path.expanduser(cand))
        if p.is_file():
            return p
    return None


def _dylib_exports_symbol(dylib: Path, symbol: str) -> bool:
    rc, out, _, timed_out = _run_cmd(["nm", "-gU", str(dylib)], timeout=10.0)
    return (not timed_out) and rc == 0 and symbol in out


def _has_xcode_metal() -> bool:
    if sys.platform != "darwin":
        return False
    rc, _, _, timed_out = _run_cmd(["xcrun", "--find", "metal"], timeout=10.0)
    return (not timed_out) and rc == 0


def _require_moltenvk(require_metadata: bool = False) -> tuple[Path | None, str | None]:
    if os.environ.get("PORT_TEST_MOLTENVK", "").strip() != "1":
        return None, (
            "set PORT_TEST_MOLTENVK=1 (and optionally PORT_VULKAN_DYLIB=/path/to/libMoltenVK.dylib)"
        )
    drv = _find_moltenvk_dylib()
    if drv is None:
        return None, "libMoltenVK.dylib not found (set PORT_VULKAN_DYLIB)"
    if require_metadata and not _dylib_exports_symbol(drv, "_portSetShaderMetadataMVK1"):
        return None, "requires metadata v1 MoltenVK dylib exporting _portSetShaderMetadataMVK1"
    return drv, None


_RETAINED_VK_TIMELINE_LOCK = threading.Lock()
_RETAINED_VK_TIMELINE: dict[str, Path] = {}
_RETAINED_VK_TIMELINE_ROOT: Path | None = None


def _sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as fh:
        for chunk in iter(lambda: fh.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def _resolve_port_factory(caps: RunnerCaps | None) -> Path | None:
    cands: list[Path] = []
    if caps is not None and caps.port_factory is not None:
        cands.append(caps.port_factory)
    env_pf = _env_file("PORT_FACTORY")
    if env_pf is not None:
        cands.append(env_pf)
    kit = _env_dir("PORT_TEST_VULKAN_KIT")
    if kit is not None:
        cands.append(kit / "port-factory")
    if caps is not None:
        cands.append(caps.path.parent / "port-factory")
    for cand in cands:
        if cand.is_file() and os.access(cand, os.X_OK):
            return cand.resolve()
    return None


def _find_retained_vk_timeline(base: Path | None, layout: str) -> Path | None:
    if base is None or not base.is_dir():
        return None
    prefix = f"vk-timeline-{layout}-"
    matches = sorted(
        p for p in base.iterdir()
        if p.is_dir() and not p.is_symlink() and p.name.startswith(prefix)
        and (p / "capture").is_dir() and (p / "vulkan_e2e.exe").is_file()
    )
    if len(matches) != 1:
        return None
    return matches[0].resolve()


def _has_both_retained_vk_timelines() -> bool:
    base = _env_dir("PORT_TEST_VULKAN_STORE_OUT")
    return (
        _find_retained_vk_timeline(base, "discrete") is not None
        and _find_retained_vk_timeline(base, "arguments") is not None
    )


def _retain_vk_timeline(layout: str, exe_path: Path, capture_dir: Path, rgba: bytes) -> Path:
    global _RETAINED_VK_TIMELINE_ROOT
    def _write_into(dst: Path) -> None:
        if dst.exists():
            shutil.rmtree(dst)
        dst.mkdir(parents=True, exist_ok=True)
        shutil.copytree(capture_dir, dst / "capture")
        shutil.copy2(exe_path, dst / "vulkan_e2e.exe")
        rb = dst / "reference/drive_c/drive_c/vulkan-life.rgba"
        rb.parent.mkdir(parents=True, exist_ok=True)
        rb.write_bytes(rgba)

    store_out = _env_dir("PORT_TEST_VULKAN_STORE_OUT")
    if store_out is not None and _find_retained_vk_timeline(store_out, layout) is None:
        target = store_out / f"vk-timeline-{layout}-{os.getpid()}"
        _write_into(target)
        with _RETAINED_VK_TIMELINE_LOCK:
            _RETAINED_VK_TIMELINE[layout] = target.resolve()
        return target.resolve()

    with _RETAINED_VK_TIMELINE_LOCK:
        if _RETAINED_VK_TIMELINE_ROOT is None:
            _RETAINED_VK_TIMELINE_ROOT = Path(tempfile.mkdtemp(prefix="bgc-vk-tl-retain-")).resolve()
            atexit.register(lambda d=_RETAINED_VK_TIMELINE_ROOT: shutil.rmtree(d, ignore_errors=True))
        target = _RETAINED_VK_TIMELINE_ROOT / f"vk-timeline-{layout}-{os.getpid()}"
        _write_into(target)
        _RETAINED_VK_TIMELINE[layout] = target.resolve()
        return target.resolve()


def _find_sealed_moltenvk(kit: Path | None = None) -> tuple[Path, Path] | None:
    def _pair(drv: Path, notices: Path | None) -> tuple[Path, Path] | None:
        if not drv.is_file() or not _dylib_exports_symbol(drv, "_portSealedUtilitiesMVK1"):
            return None
        cand_not = notices if notices is not None else drv.parent / "MoltenVK-notices.txt"
        if not cand_not.is_file():
            return None
        return drv.resolve(), cand_not.resolve()

    if kit is not None:
        found = _pair(kit / "moltenvk/sealed/libMoltenVK.dylib", kit / "moltenvk/sealed/MoltenVK-notices.txt")
        if found is not None:
            return found

    replay_drv = _env_file("PORT_TEST_VULKAN_REPLAY_DYLIB")
    replay_not = _env_file("PORT_TEST_VULKAN_REPLAY_NOTICES")
    if replay_drv is not None:
        found = _pair(replay_drv, replay_not)
        if found is not None:
            return found

    drv = _find_moltenvk_dylib()
    if drv is not None:
        res = drv.resolve()
        rel_cands: list[Path] = [res.parent.parent / "sealed/libMoltenVK.dylib"]
        if len(res.parents) >= 4:
            rel_root = res.parents[3] / "releases"
            if rel_root.is_dir():
                rel_cands.extend(sorted(rel_root.glob("*/bin/moltenvk/sealed/libMoltenVK.dylib"), reverse=True))
        for cand in rel_cands:
            found = _pair(cand, replay_not)
            if found is not None:
                return found
    return None


def _read_spv_words(path: Path) -> list[str]:
    raw = path.read_bytes()
    if len(raw) % 4 != 0:
        raise CompileError(f"{path.name}: SPIR-V byte length {len(raw)} is not a multiple of 4")
    return [f"{w}u" for w in struct.unpack(f"<{len(raw) // 4}I", raw)]


def _read_pinned_spv_hash128(root: Path, rel: str, expected_hex: str) -> list[str]:
    p = root / rel
    if not p.is_file():
        raise SkipTest(f"missing Vulkan-Samples SPIR-V file: {p}")
    raw = p.read_bytes()
    got = _dxil_hash128_hex(raw)
    if got != expected_hex:
        raise CompileError(
            f"{rel}: pinned hash128 mismatch (got {got}, expected {expected_hex})"
        )
    return _read_spv_words(p)


def _read_pinned_spv_sha256(root: Path, rel: str, expected_sha: str) -> list[str]:
    p = root / rel
    if not p.is_file():
        raise SkipTest(f"missing Vulkan-Samples SPIR-V file: {p}")
    raw = p.read_bytes()
    got = hashlib.sha256(raw).hexdigest()
    if got != expected_sha:
        raise CompileError(f"{rel}: pinned sha256 mismatch (got {got}, expected {expected_sha})")
    return _read_spv_words(p)


def _build_external_gpu_sources(
    case: TestCase, repo_root: Path
) -> tuple[str, tuple[tuple[str, str], ...]]:
    """Build prefix C source and extra headers for externally sourced GPU guests."""
    kind = case.external_builder
    if kind == "d3d11_sdl":
        sdl_path = _env_file("PORT_D3D11_SDL_SOURCE")
        if sdl_path is None:
            raise SkipTest("requires PORT_D3D11_SDL_SOURCE (SDL 2.32.10 SDL_shaders_d3d11.c)")
        text = sdl_path.read_text(encoding="utf-8")
        out: list[str] = []
        dxbc_magic = struct.unpack("<I", b"DXBC")[0]
        for idx, name in enumerate(_D3D11_SDL_NAMES):
            tag = f"static const DWORD D3D11_{name}[] = {{"
            bodies = text.split(tag)[1:]
            if len(bodies) != 2:
                raise CompileError(f"{sdl_path.name}: {name}: expected 2 FXC profiles, got {len(bodies)}")
            for prof, body in enumerate(bodies):
                words = [
                    int(tok.removeprefix("0x"), 16)
                    for tok in (t.strip() for t in body.split("}", 1)[0].split(","))
                    if tok
                ]
                if not words or words[0] != dxbc_magic or (len(words) > 6 and words[6] != len(words) * 4):
                    raise CompileError(f"{sdl_path.name}: {name}[{prof}]: invalid DXBC header")
                vals = ",".join(f"0x{w:08x}" for w in words)
                out.append(f"static const unsigned s{prof}_{idx}[] = {{{vals}}};\n")
        out.append("struct blob { const unsigned *data; unsigned size; };\n")
        out.append("static const struct blob shaders[2][12] = {\n")
        for prof in (0, 1):
            entries = ",".join(
                f"{{s{prof}_{idx}, sizeof(s{prof}_{idx})}}" for idx in range(len(_D3D11_SDL_NAMES))
            )
            out.append(f"{{{entries}}},\n")
        out.append("};\n")
        return "".join(out), ()

    if kind == "sm13_sdl":
        sdl_path = _env_file("PORT_SM13_SDL_SOURCE")
        if sdl_path is None:
            raise SkipTest("requires PORT_SM13_SDL_SOURCE (SDL2 SDL_shaders_d3d.c)")
        text = sdl_path.read_text(encoding="utf-8")
        out = ['#include "device9.h"\n']
        for idx, name in enumerate(("JPEG", "BT601", "BT709")):
            tag = f"D3D9_PixelShader_YUV_{name}[] = {{"
            if tag not in text:
                raise CompileError(f"{sdl_path.name}: missing {tag}")
            body = text.split(tag, 1)[1].split("}", 1)[0]
            words = [
                int(tok.removeprefix("0x"), 16)
                for tok in (t.strip() for t in body.split(","))
                if tok
            ]
            out.append(f"static const DWORD ps{idx}[] = {{{','.join(f'0x{w:08x}' for w in words)}}};\n")
        return "".join(out), ()

    if kind == "sm13_angle":
        angle_dir = _env_dir("PORT_SM13_ANGLE_DIR")
        if angle_dir is None:
            raise SkipTest("requires PORT_SM13_ANGLE_DIR (ANGLE compiled blit headers)")
        out = ['#include "device9.h"\n']
        for name in _SM13_ANGLE_NAMES:
            hp = angle_dir / f"{name}.h"
            if not hp.is_file():
                raise SkipTest(f"missing ANGLE blit header: {hp}")
            body = hp.read_text(encoding="utf-8").split("[] = {", 1)[1].split("}", 1)[0]
            raw = bytes(int(tok) for tok in (t.strip() for t in body.split(",")) if tok)
            if len(raw) % 4 != 0:
                raise CompileError(f"{hp.name}: byte array length {len(raw)} not multiple of 4")
            words = struct.unpack(f"<{len(raw) // 4}I", raw)
            out.append(f"static const DWORD {name}[] = {{{','.join(f'0x{w:08x}' for w in words)}}};\n")
        return "".join(out), ()

    if kind in ("vulkan_external_samples", "vulkan_store_external"):
        samples = _env_dir("PORT_TEST_VULKAN_SAMPLES")
        if samples is None:
            raise SkipTest("requires PORT_TEST_VULKAN_SAMPLES (pinned Vulkan-Samples shaders directory)")
        comp_rs = repo_root / "crates/dxil-metal/tests/fixtures/vulkan_compute.rs"
        comp_words = _parse_u32_slice_const(comp_rs.read_text(encoding="utf-8"), "COMPUTE")
        assert comp_words is not None
        part_words = _read_pinned_spv_hash128(
            samples, "compute_nbody/glsl/particle_integrate.comp.spv", "d0105d3f9c19c6842a387cbbcf4587d5"
        )
        frag_words = _read_pinned_spv_hash128(
            samples, "extended_dynamic_state2/glsl/tess.frag.spv", "668d863e9170163a9b6e4a0b80aff841"
        )
        hdr = (
            "#define VERIFY_SAMPLES 1\n"
            f"static const uint32_t COMPUTE_SPV[] = {{{','.join(comp_words)}}};\n"
            f"static const uint32_t PARTICLE_SPV[] = {{{','.join(part_words)}}};\n"
            f"static const uint32_t FRAG_SPV[] = {{{','.join(frag_words)}}};\n"
        )
        if kind == "vulkan_store_external":
            hdr += "#define STORE_TRACE\n"
        return "", (("shader_words.h", hdr),)

    if kind == "vulkan_direct_programs":
        samples = _env_dir("PORT_TEST_VULKAN_SAMPLES")
        if samples is None:
            raise SkipTest("requires PORT_TEST_VULKAN_SAMPLES (pinned Vulkan-Samples shaders directory)")
        naga = _find_naga_cli()
        if naga is None:
            raise SkipTest(
                "requires naga CLI (on PATH or NAGA) to compile WGSL fixtures to SPIR-V "
                "(or run cargo test -p port-loader --test vulkan_e2e direct::external_whole_programs)"
            )
        comp_rs = repo_root / "crates/dxil-metal/tests/fixtures/vulkan_compute.rs"
        comp_words = _parse_u32_slice_const(comp_rs.read_text(encoding="utf-8"), "COMPUTE")
        assert comp_words is not None
        drv = _find_moltenvk_dylib()
        keep_bound = drv is not None and _dylib_exports_symbol(drv, "_portSetShaderMetadataMVK1")
        lines = ["#define DIRECT_PROGRAMS 1\n#define VERIFY_SAMPLES 1\n"]
        if keep_bound:
            lines.append("#define KEEP_SET_BOUND 1\n")
        lines.append(f"static const uint32_t COMPUTE_SPV[] = {{{','.join(comp_words)}}};\n")
        for label, stem, hhex in _VULKAN_DIRECT_SAMPLES:
            words = _read_pinned_spv_hash128(samples, f"{stem}.spv", hhex)
            lines.append(f"static const uint32_t {label}_SPV[] = {{{','.join(words)}}};\n")
        wgsl_sources: list[tuple[str, str]] = [
            (
                "PREFIX",
                "@group(0) @binding(1) var<storage, read_write> mark: u32; "
                "@compute @workgroup_size(1) fn main() { mark = 0x13579bdfu; }\n",
            )
        ]
        fix_dir = repo_root / "crates/dxil-metal/tests/fixtures"
        for label, fname in _VULKAN_DIRECT_WGSL:
            wgsl_sources.append((label, (fix_dir / fname).read_text(encoding="utf-8")))
        with tempfile.TemporaryDirectory(prefix="bgc-naga-") as td:
            tdir = Path(td)
            for label, wgsl in wgsl_sources:
                in_p = tdir / f"{label}.wgsl"
                out_p = tdir / f"{label}.spv"
                in_p.write_text(wgsl, encoding="utf-8")
                _compile_checked([str(naga), str(in_p), str(out_p)], tdir, dict(os.environ), f"naga {label}")
                words = _read_spv_words(out_p)
                lines.append(f"static const uint32_t {label}_SPV[] = {{{','.join(words)}}};\n")
        return "", (("shader_words.h", "".join(lines)),)

    if kind == "vulkan_timeline_programs":
        samples = _env_dir("PORT_TEST_VULKAN_SAMPLES")
        if samples is None:
            raise SkipTest("requires PORT_TEST_VULKAN_SAMPLES (pinned Vulkan-Samples shaders directory)")
        troot = samples / "timeline_semaphore"
        lines = ["#define TIMELINE_PROGRAMS 1\n#define STORE_TRACE 1\n"]
        for label, rel, sha in _VULKAN_TIMELINE_INPUTS:
            words = _read_pinned_spv_sha256(troot, rel, sha)
            lines.append(f"static const uint32_t {label}_SPV[] = {{{','.join(words)}}};\n")
        return "", (("shader_words.h", "".join(lines)),)

    raise ValueError(f"unknown external_builder: {kind!r}")


def _vk_shader_words_header(
    comp_words: list[str], frag_words: list[str], extra: str = ""
) -> str:
    return (
        f"static const uint32_t COMPUTE_SPV[] = {{{','.join(comp_words)}}};\n"
        f"static const uint32_t FRAG_SPV[] = {{{','.join(frag_words)}}};\n"
        f"{extra}"
    )


def discover_gpu_suite(repo_root: Path, tests_dir: Path) -> list[TestCase]:
    """Discover GPU E2E Win64 guest-PE fixtures from `crates/port-loader/tests/`.

    Covers all 40 guest-PE tests across the 43 Rust `#[test]` functions in
    `d3d12_e2e`, `d3d12_advanced_e2e`, `d3d11_e2e` (incl. `input.rs`, `sdl.rs`),
    `d3d10_e2e`, `vulkan_e2e` (incl. `direct.rs`, `store.rs`, `timeline.rs`,
    `timeline/package.rs`), `opengl_e2e`, `sm13_e2e`, and `sm13_precompiled`.

    Omitted pure-Rust unit tests (never compile or execute a guest PE):
      - `d3d11_e2e::sparse_translation_matches_the_runtime_root_and_access_plan`
      - `vulkan_e2e::timeline::oracle::wraps_the_board_and_preserves_alpha_on_a_lower_counter`
      - `vulkan_e2e::timeline::oracle::exact_reference_detects_a_single_component_and_short_reads`
      - `shader_playback::dxbc::required_native_needs_all_installed_stages_and_rejects_mixed_or_stale_evidence`
        (shared helper unit test included by both `d3d10_e2e` and `d3d11_e2e`)

    Tests requiring external downloaded files/tools skip honestly with the
    required environment variable rather than failing or faking success.
    """
    cases: list[TestCase] = []
    d3d11_forbidden = (*_METAL_ERROR_MARKERS, "format conversion not implemented")
    d3d10_forbidden = (*_METAL_ERROR_MARKERS, "panicked at", "FAIL line ")

    # 1. `d3d12_e2e` (`d3d12/triangle_compute.c`) + `d3d12_advanced_e2e` (`d3d12/advanced.c`)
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

    adv_c = tests_dir / "d3d12/advanced.c"
    crates_dir = repo_root / "crates"
    if adv_c.is_file() and all(
        (crates_dir / krate / "tests/fixtures" / f"{rel}.dxil").is_file()
        for _, krate, rel in _D3D12_ADVANCED_DXIL
    ):
        adv_hdr = _d3d12_advanced_shaders_header(repo_root)
        adv_common: dict[str, Any] = dict(
            suite="gpu",
            exe_stem="d3d12_advanced",
            build_kind="zig_c",
            src_path=adv_c.resolve(),
            extra_headers=(("shaders.h", adv_hdr),),
            libs=("d3d12", "kernel32", "ucrtbase"),
            werror=True,
            two_step_link=True,
            extra_link_flags=("-nostdlib", "-Wl,-e,mainCRTStartup", "-Wl,--subsystem,console"),
            markers=_D3D12_ADVANCED_MARKERS,
            default_timeout=180.0,
        )
        # `advanced_guest_archive` exercises `MTL_SHADER_VALIDATION=0` build,
        # `--prewarm-shaders`, `--verify-pso-cache`, loose cache-only replay,
        # and `--bad-sbt`. The Rust-only `Bundle::seal()` / `ray_dispatch_key()`
        # signed-bundle phase remains in
        # `cargo test -p port-loader --test d3d12_advanced_e2e -- --ignored`.
        cases.append(
            TestCase(
                name="advanced_guest_execution",
                full_name="d3d12_advanced_e2e::advanced_guest_execution",
                extra_kind="d3d12_advanced_exec",
                **adv_common,
            )
        )
        cases.append(
            TestCase(
                name="advanced_guest_archive",
                full_name="d3d12_advanced_e2e::advanced_guest_archive",
                extra_kind="d3d12_advanced_archive",
                **adv_common,
            )
        )

    # 2. `d3d11_e2e` (existing `stress_4096` + 8 remaining guest-PE tests;
    #    `sparse_translation_matches_the_runtime_root_and_access_plan` is pure Rust).
    d3d11_rs = tests_dir / "d3d11_e2e.rs"
    d3d11_dir = tests_dir / "d3d11_e2e"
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
                    libs=_D3D11_LIBS,
                    markers=(
                        "D3D11_STRESS: center=(0,255,255,255)",
                        "D3D11_STRESS: PASS",
                    ),
                    default_timeout=90.0,
                    extra_env=(("PORT_SHADER_COMPILER", "native"),),
                )
            )

        scale_vs = _d3d11_scale_vertex_dxbc()
        sparse_cs2 = _d3d11_sparse_compute_dxbc(2)

        sparse_c = d3d11_dir / "sparse.c"
        if sparse_c.is_file():
            bad_body = _dxbc_build_container([
                (b"SHEX", _u32_le((0x50050, 8, 0x0400009B, 4, 1, 1, 0x010007FF, 0x0100003E)))
            ])
            sparse_prefix = (
                _c_u8_array("kBadBody", bad_body)
                + _c_u8_array("kOutsideRoot", _d3d11_sparse_compute_dxbc(14))
                + "#define REQUIRE_NATIVE\n"
                + _c_u8_array("kShader", sparse_cs2)
            )
            sparse_case: TestCase | None = TestCase(
                suite="gpu",
                name="d3d11_e2e_sparse_compute",
                full_name="d3d11_e2e::d3d11_e2e_sparse_compute",
                exe_stem="d3d11_sparse",
                build_kind="zig_c",
                src_path=sparse_c.resolve(),
                src_prefix=sparse_prefix,
                libs=_D3D11_LIBS,
                markers=(
                    "D3D11_SPARSE: rejected b14 and invalid body during validation and creation",
                    "D3D11_SPARSE: rejected structured t3 at submit, no stale readback or query",
                    "D3D11_SPARSE: b2 t3 u1, two dispatches, 64 results and 16 guards verified",
                ),
                default_timeout=120.0,
                extra_kind="d3d11_e2e",
                forbidden_markers=d3d11_forbidden,
                gpu_meta=(("min_stages", 1), ("min_archives", 1), ("check_control", False)),
            )
            cases.append(sparse_case)
        else:
            sparse_case = None

        guest_src = d3d11_consts.get("GUEST_C_SOURCE")
        if guest_src:
            vs_prefix = _c_u8_array("kVsScale", scale_vs)
            headless_case: TestCase | None = TestCase(
                suite="gpu",
                name="d3d11_e2e_headless_offscreen",
                full_name="d3d11_e2e::d3d11_e2e_headless_offscreen",
                exe_stem="d3d11_e2e_guest",
                build_kind="zig_c",
                src_inline=guest_src,
                src_prefix=vs_prefix,
                libs=_D3D11_LIBS,
                markers=_D3D11_E2E_MARKERS,
                default_timeout=120.0,
                extra_kind="d3d11_e2e",
                forbidden_markers=d3d11_forbidden,
                gpu_meta=(("min_stages", 4), ("min_archives", 3), ("check_control", True)),
            )
            cases.append(headless_case)
            cases.append(
                TestCase(
                    suite="gpu",
                    name="d3d11_e2e_windowed_nswindow_swapchain",
                    full_name="d3d11_e2e::d3d11_e2e_windowed_nswindow_swapchain",
                    exe_stem="d3d11_e2e_guest",
                    build_kind="zig_c",
                    src_inline=guest_src,
                    src_prefix=vs_prefix,
                    libs=_D3D11_LIBS,
                    markers=_D3D11_E2E_MARKERS,
                    default_timeout=120.0,
                    extra_kind="d3d11_e2e",
                    extra_env=(("AW2_NO_ACTIVATE", "1"),),
                    forbidden_markers=(*d3d11_forbidden, "2 buffers, offscreen"),
                    windowed=True,
                    gpu_meta=(("min_stages", 4), ("min_archives", 3), ("check_control", True)),
                )
            )
        else:
            headless_case = None

        mrt_c = d3d11_dir / "mrt.c"
        if mrt_c.is_file():
            mrt_prefix = (
                _c_u8_array("kPs", _d3d11_mrt_pixel_dxbc())
                + _c_u8_array("kVs", scale_vs)
                + _c_u8_array("kCs", sparse_cs2)
            )
            mrt_case: TestCase | None = TestCase(
                suite="gpu",
                name="d3d11_e2e_compute_to_mrt",
                full_name="d3d11_e2e::d3d11_e2e_compute_to_mrt",
                exe_stem="d3d11_mrt",
                build_kind="zig_c",
                src_path=mrt_c.resolve(),
                src_prefix=mrt_prefix,
                libs=_D3D11_LIBS,
                markers=(
                    "D3D11_MRT: verified 11 stream words including guards",
                    "D3D11_MRT: verified 24 buffer words and 2340 pixels across eight subresources",
                ),
                default_timeout=120.0,
                extra_kind="d3d11_e2e",
                forbidden_markers=d3d11_forbidden,
                gpu_meta=(("min_stages", 3), ("min_archives", 2), ("check_control", False)),
            )
            cases.append(mrt_case)
        else:
            mrt_case = None

        input_c = d3d11_dir / "input.c"
        if input_c.is_file():
            in_vs, in_ps = _d3d11_input_dxbc()
            input_case: TestCase | None = TestCase(
                suite="gpu",
                name="d3d11_e2e_float2_input_defaults",
                full_name="d3d11_e2e::d3d11_e2e_float2_input_defaults",
                exe_stem="d3d11_inputs",
                build_kind="zig_c",
                src_path=input_c.resolve(),
                src_prefix=_c_u8_array("ps", in_ps) + _c_u8_array("vs", in_vs),
                libs=_D3D11_LIBS,
                markers=("D3D11_INPUT: 32 exact float4 pixels (0,-4,0,1)",),
                default_timeout=120.0,
                extra_kind="d3d11_e2e",
                forbidden_markers=d3d11_forbidden,
                gpu_meta=(("min_stages", 2), ("min_archives", 1), ("check_control", False)),
            )
            cases.append(input_case)
        else:
            input_case = None

        if mrt_case and input_case and headless_case and sparse_case:
            cases.append(
                TestCase(
                    suite="gpu",
                    name="d3d11_prepared_playback",
                    full_name="d3d11_e2e::d3d11_prepared_playback",
                    exe_stem="d3d11_prepared_playback",
                    build_kind="zig_c",
                    src_inline="",
                    default_timeout=180.0,
                    extra_kind="d3d11_prepared_playback",
                    sub_cases=(mrt_case, input_case, headless_case, sparse_case),
                )
            )

        sdl_c = d3d11_dir / "sdl.c"
        if sdl_c.is_file():
            sdl_skip = (
                None
                if _env_file("PORT_D3D11_SDL_SOURCE") is not None
                else "requires PORT_D3D11_SDL_SOURCE (SDL 2.32.10 SDL_shaders_d3d11.c)"
            )
            for tname, prepared in (
                ("external_sdl2_readback", False),
                ("external_sdl2_prepared_playback", True),
            ):
                cases.append(
                    TestCase(
                        suite="gpu",
                        name=tname,
                        full_name=f"d3d11_e2e::{tname}",
                        exe_stem="d3d11_sdl",
                        build_kind="zig_c",
                        src_path=sdl_c.resolve(),
                        libs=_D3D11_LIBS,
                        markers=(
                            "D3D11_SDL: verified 1408 exact pixels for 22 original FXC pairs",
                        ),
                        default_timeout=180.0,
                        extra_kind="d3d11_e2e",
                        forbidden_markers=d3d11_forbidden,
                        compile_skip_reason=sdl_skip,
                        external_builder="d3d11_sdl",
                        gpu_meta=(
                            ("min_stages", 24),
                            ("min_archives", 22),
                            ("check_control", False),
                            ("prepared", prepared),
                        ),
                    )
                )

    # 3. `d3d10_e2e` (all 7 guest-PE tests using `d3d10/draw.c`)
    d3d10_c = tests_dir / "d3d10/draw.c"
    if d3d10_c.is_file():
        sm4_subs: list[TestCase] = []
        for tname, ckind, min_stages in (
            ("sm4_draw_readback", "color", 4),
            ("sm4_sample_readback", "sample", 4),
            ("sm4_geometry_readback", "geometry", 6),
            ("sm4_stream_output_readback", "stream", 4),
            ("sm4_instanced_readback", "instanced", 4),
        ):
            sub = TestCase(
                suite="gpu",
                name=tname,
                full_name=f"d3d10_e2e::{tname}",
                exe_stem=f"d3d10_{ckind}",
                build_kind="zig_c",
                src_path=d3d10_c.resolve(),
                extra_headers=(("shaders.h", _d3d10_shaders_header(ckind)),),
                libs=("d3d10", "kernel32"),
                markers=("D3D10 PASS sm4.0", "D3D10 PASS sm4.1"),
                default_timeout=90.0,
                extra_kind="d3d10_sm4",
                forbidden_markers=d3d10_forbidden,
                gpu_meta=(
                    ("case_kind", ckind),
                    ("min_stages", min_stages),
                    ("stream_out", ckind == "stream"),
                ),
            )
            cases.append(sub)
            sm4_subs.append(sub)
        cases.append(
            TestCase(
                suite="gpu",
                name="sm4_prepared_playback",
                full_name="d3d10_e2e::sm4_prepared_playback",
                exe_stem="d3d10_prepared_playback",
                build_kind="zig_c",
                src_inline="",
                default_timeout=180.0,
                extra_kind="d3d10_prepared_playback",
                sub_cases=tuple(sm4_subs),
            )
        )
        cases.append(
            TestCase(
                suite="gpu",
                name="d3d10_compile_shader_readback",
                full_name="d3d10_e2e::d3d10_compile_shader_readback",
                exe_stem="d3d10_hlsl",
                build_kind="zig_c",
                src_path=d3d10_c.resolve(),
                extra_headers=((
                    "shaders.h",
                    "#define HLSL 1\n#define SAMPLE 0\n#define GEOMETRY 0\n"
                    "#define STREAM_OUT 0\n#define INSTANCED 0\n",
                ),),
                libs=("d3d10", "kernel32"),
                markers=("D3D10 PASS HLSL",),
                default_timeout=90.0,
                extra_kind="d3d10_hlsl",
                forbidden_markers=(*d3d10_forbidden, "D3D10 draw failed"),
            )
        )

    # 4. `vulkan_e2e` (existing native headless + 12 remaining guest-PE tests;
    #    2 pure-Rust tests in `vulkan/timeline/oracle.rs` are omitted).
    #    Offline `vulkan_store::rebuild()` replay, `optimize_spirv()` byte
    #    checks, and the Rust CPU Game-of-Life oracle remain in
    #    `cargo test -p port-loader --test vulkan_e2e`.
    vk_rs = tests_dir / "vulkan_e2e.rs"
    vk_dir = tests_dir / "vulkan"
    vk_compute_h = vk_dir / "compute.h"
    vk_comp_rs = repo_root / "crates/dxil-metal/tests/fixtures/vulkan_compute.rs"
    vk_frag_rs = repo_root / "crates/dxil-metal/tests/fixtures/vulkan_fragment.rs"
    if vk_rs.is_file() and vk_compute_h.is_file() and vk_comp_rs.is_file() and vk_frag_rs.is_file():
        vk_consts = _parse_str_consts(vk_rs.read_text(encoding="utf-8"))
        vk_c = vk_consts.get("VULKAN_E2E_C")
        vk_def = vk_consts.get("VULKAN_DEF")
        comp_words = _parse_u32_slice_const(vk_comp_rs.read_text(encoding="utf-8"), "COMPUTE")
        frag_words = _parse_u32_slice_const(vk_frag_rs.read_text(encoding="utf-8"), "FRAGMENT")
        if vk_c and vk_def and comp_words and frag_words:
            compute_h_txt = vk_compute_h.read_text(encoding="utf-8")
            shader_words_h = _vk_shader_words_header(comp_words, frag_words)
            vk_std_headers = (
                ("shader_words.h", shader_words_h),
                ("compute.h", compute_h_txt),
            )
            vk_std_common: dict[str, Any] = dict(
                suite="gpu",
                exe_stem="vulkan_e2e",
                build_kind="zig_c",
                src_inline=vk_c,
                extra_headers=vk_std_headers,
                libs=("user32", "kernel32"),
                default_timeout=90.0,
                no_default_warnings=True,
                def_lib=("vulkan-1.def", vk_def),
            )
            # Existing native headless guest (maps to
            # `windows_x86_64_vulkan_native_headless_present_resize_and_readback`).
            cases.append(
                TestCase(
                    name="vulkan_e2e_headless",
                    full_name="vulkan_e2e::vulkan_e2e_headless",
                    markers=("VK_E2E_START", "VK_E2E_PASS"),
                    extra_env=(("AW2_NO_ACTIVATE", "1"),),
                    **vk_std_common,
                )
            )
            cases.append(
                TestCase(
                    name="windows_x86_64_vulkan_windowed_present_resize_and_readback",
                    full_name="vulkan_e2e::windows_x86_64_vulkan_windowed_present_resize_and_readback",
                    markers=(*_VULKAN_E2E_MARKERS, *_VULKAN_COMPUTE_MARKERS),
                    extra_kind="vulkan_moltenvk_basic",
                    windowed=True,
                    **vk_std_common,
                )
            )
            cases.append(
                TestCase(
                    name="windows_x86_64_vulkan_headless_present_resize_and_readback",
                    full_name="vulkan_e2e::windows_x86_64_vulkan_headless_present_resize_and_readback",
                    markers=(*_VULKAN_E2E_MARKERS, *_VULKAN_COMPUTE_MARKERS),
                    extra_kind="vulkan_moltenvk_basic",
                    **vk_std_common,
                )
            )
            vk_std_case = TestCase(
                name="_vk_std",
                full_name="vulkan_e2e::_vk_std",
                **vk_std_common,
            )
            vk_probe_case = TestCase(
                name="_vk_direct_vertex",
                full_name="vulkan_e2e::_vk_direct_vertex",
                extra_c_flags=("-DVERIFY_MOLTENVK_VERTEX",),
                **{**vk_std_common, "exe_stem": "vulkan_e2e_direct_vertex"},
            )
            cases.append(
                TestCase(
                    suite="gpu",
                    name="windows_x86_64_vulkan_shader_processing",
                    full_name="vulkan_e2e::windows_x86_64_vulkan_shader_processing",
                    exe_stem="vulkan_e2e_shader_processing",
                    build_kind="zig_c",
                    src_inline="",
                    default_timeout=120.0,
                    extra_kind="vulkan_shader_processing",
                    sub_cases=(vk_std_case, vk_probe_case),
                )
            )

            samples_skip = (
                None
                if _env_dir("PORT_TEST_VULKAN_SAMPLES") is not None
                else "requires PORT_TEST_VULKAN_SAMPLES (pinned Vulkan-Samples shaders directory)"
            )
            cases.append(
                TestCase(
                    suite="gpu",
                    name="windows_x86_64_vulkan_external_samples",
                    full_name="vulkan_e2e::windows_x86_64_vulkan_external_samples",
                    exe_stem="vulkan_e2e_external",
                    build_kind="zig_c",
                    src_inline=vk_c,
                    extra_headers=(("compute.h", compute_h_txt),),
                    libs=("user32", "kernel32"),
                    default_timeout=120.0,
                    no_default_warnings=True,
                    def_lib=("vulkan-1.def", vk_def),
                    extra_kind="vulkan_external_samples",
                    compile_skip_reason=samples_skip,
                    external_builder="vulkan_external_samples",
                )
            )

            vk_direct_h = vk_dir / "direct.h"
            vk_resources_h = vk_dir / "resources.h"
            if vk_direct_h.is_file() and vk_resources_h.is_file():
                direct_skip = samples_skip
                if direct_skip is None and _find_naga_cli() is None:
                    direct_skip = (
                        "requires naga CLI (on PATH or NAGA) to compile WGSL fixtures to SPIR-V "
                        "(or run cargo test -p port-loader --test vulkan_e2e direct::external_whole_programs)"
                    )
                cases.append(
                    TestCase(
                        suite="gpu",
                        name="external_whole_programs",
                        full_name="vulkan_e2e::direct::external_whole_programs",
                        exe_stem="vulkan_e2e_direct",
                        build_kind="zig_c",
                        src_inline=vk_c,
                        extra_headers=(
                            ("compute.h", compute_h_txt),
                            ("direct.h", vk_direct_h.read_text(encoding="utf-8")),
                            ("resources.h", vk_resources_h.read_text(encoding="utf-8")),
                        ),
                        libs=("user32", "kernel32"),
                        default_timeout=180.0,
                        no_default_warnings=True,
                        def_lib=("vulkan-1.def", vk_def),
                        extra_kind="vulkan_direct_programs",
                        compile_skip_reason=direct_skip,
                        external_builder="vulkan_direct_programs",
                    )
                )

            vk_store_compute_h = vk_dir / "store_compute.h"
            vk_store_probe_h = vk_dir / "store_probe.h"
            vk_volume_rs = vk_dir / "volume.rs"
            if vk_store_compute_h.is_file() and vk_store_probe_h.is_file():
                store_hdrs = (
                    ("compute.h", compute_h_txt),
                    ("store_compute.h", vk_store_compute_h.read_text(encoding="utf-8")),
                    ("store_probe.h", vk_store_probe_h.read_text(encoding="utf-8")),
                )

                def _vk_store_sub(stem: str, cwords: list[str], extra_def: str) -> TestCase:
                    hdr = _vk_shader_words_header(cwords, frag_words, f"#define STORE_TRACE\n{extra_def}")
                    return TestCase(
                        suite="gpu",
                        name=f"_{stem}",
                        full_name=f"vulkan_e2e::store::_{stem}",
                        exe_stem=stem,
                        build_kind="zig_c",
                        src_inline=vk_c,
                        extra_headers=(("shader_words.h", hdr), *store_hdrs),
                        libs=("user32", "kernel32"),
                        default_timeout=120.0,
                        no_default_warnings=True,
                        def_lib=("vulkan-1.def", vk_def),
                    )

                if vk_volume_rs.is_file():
                    vol_words = _parse_u32_slice_const(vk_volume_rs.read_text(encoding="utf-8"), "VOLUME")
                    if vol_words:
                        vol_sub = _vk_store_sub(
                            "vk_store_volume",
                            vol_words,
                            "#define STORE_COMPUTE_ONLY\n#define STORE_VOLUME\n",
                        )
                        cases.append(
                            TestCase(
                                suite="gpu",
                                name="metadata_volume",
                                full_name="vulkan_e2e::store::metadata_volume",
                                exe_stem="vk_store_volume",
                                build_kind="zig_c",
                                src_inline="",
                                default_timeout=120.0,
                                extra_kind="vulkan_store_volume",
                                sub_cases=(vol_sub,),
                            )
                        )

                stock_main = _vk_store_sub("vk_store_stock", comp_words, "#define STORE_COMPUTE_ONLY\n")
                stock_startup = _vk_store_sub(
                    "vk_store_startup", comp_words, "#define STORE_COMPUTE_ONLY\n#define STORE_DEVICE_ONLY\n"
                )
                stock_export = _vk_store_sub(
                    "vk_store_export", comp_words, "#define STORE_COMPUTE_ONLY\n#define STORE_EXPORT_CACHE\n"
                )
                cases.append(
                    TestCase(
                        suite="gpu",
                        name="stock_compute",
                        full_name="vulkan_e2e::store::stock_compute",
                        exe_stem="vk_store_stock",
                        build_kind="zig_c",
                        src_inline="",
                        default_timeout=120.0,
                        extra_kind="vulkan_store_compute",
                        sub_cases=(stock_main, stock_startup, stock_export),
                    )
                )

                gfx_sub = _vk_store_sub("vk_store_graphics", comp_words, "")
                cases.append(
                    TestCase(
                        suite="gpu",
                        name="metadata_graphics",
                        full_name="vulkan_e2e::store::metadata_graphics",
                        exe_stem="vk_store_graphics",
                        build_kind="zig_c",
                        src_inline="",
                        default_timeout=120.0,
                        extra_kind="vulkan_store_graphics",
                        sub_cases=(gfx_sub,),
                        gpu_meta=(("external", False),),
                    )
                )
                cases.append(
                    TestCase(
                        suite="gpu",
                        name="metadata_external",
                        full_name="vulkan_e2e::store::metadata_external",
                        exe_stem="vk_store_external",
                        build_kind="zig_c",
                        src_inline=vk_c,
                        extra_headers=store_hdrs,
                        libs=("user32", "kernel32"),
                        default_timeout=120.0,
                        no_default_warnings=True,
                        def_lib=("vulkan-1.def", vk_def),
                        extra_kind="vulkan_store_graphics",
                        compile_skip_reason=samples_skip,
                        external_builder="vulkan_store_external",
                        gpu_meta=(("external", True),),
                    )
                )

            vk_timeline_h = vk_dir / "timeline.h"
            if vk_timeline_h.is_file() and vk_resources_h.is_file():
                tl_hdrs = (
                    ("compute.h", compute_h_txt),
                    ("timeline.h", vk_timeline_h.read_text(encoding="utf-8")),
                    ("resources.h", vk_resources_h.read_text(encoding="utf-8")),
                )
                for tname, argbuf in (
                    ("compute_to_present_discrete", False),
                    ("compute_to_present_arguments", True),
                ):
                    cases.append(
                        TestCase(
                            suite="gpu",
                            name=tname,
                            full_name=f"vulkan_e2e::timeline::{tname}",
                            exe_stem="vulkan_e2e_timeline",
                            build_kind="zig_c",
                            src_inline=vk_c,
                            extra_headers=tl_hdrs,
                            libs=("user32", "kernel32"),
                            default_timeout=180.0,
                            no_default_warnings=True,
                            def_lib=("vulkan-1.def", vk_def),
                            extra_kind="vulkan_timeline",
                            compile_skip_reason=samples_skip,
                            external_builder="vulkan_timeline_programs",
                            gpu_meta=(("argument_buffers", argbuf),),
                        )
                    )
                has_retained = _has_both_retained_vk_timelines()
                cases.append(
                    TestCase(
                        suite="gpu",
                        name="signed_playback",
                        full_name="vulkan_e2e::timeline::package::signed_playback",
                        exe_stem="vulkan_e2e_timeline" if not has_retained else "vulkan_e2e_signed_playback",
                        build_kind="zig_c",
                        src_inline="" if has_retained else vk_c,
                        extra_headers=() if has_retained else tl_hdrs,
                        libs=() if has_retained else ("user32", "kernel32"),
                        default_timeout=180.0,
                        no_default_warnings=not has_retained,
                        def_lib=None if has_retained else ("vulkan-1.def", vk_def),
                        extra_kind="vulkan_signed_playback",
                        compile_skip_reason=None if has_retained else samples_skip,
                        external_builder=None if has_retained else "vulkan_timeline_programs",
                    )
                )

    # 5. `opengl_e2e` (`opengl/guest.c`, freestanding Win64 C11)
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

    # 6. `sm13_e2e` (3 standalone + 2 externally gated) + `sm13_precompiled`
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
        sm13_by_name: dict[str, TestCase] = {}
        for name, rel_c, needs_d3d9, prefix, mk in sm13_specs:
            c_path = sm13_dir / rel_c
            if not c_path.is_file() or (needs_d3d9 and dev9_txt is None):
                continue
            hdrs: tuple[tuple[str, str], ...] = (
                (("check.h", check_txt), ("device9.h", dev9_txt))
                if needs_d3d9 and dev9_txt is not None
                else (("check.h", check_txt),)
            )
            tc = TestCase(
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
            cases.append(tc)
            sm13_by_name[name] = tc

        if dev9_txt is not None:
            d3d9_hdrs = (("check.h", check_txt), ("device9.h", dev9_txt))
            yuv_c = sm13_dir / "yuv.c"
            if yuv_c.is_file():
                yuv_skip = (
                    None
                    if _env_file("PORT_SM13_SDL_SOURCE") is not None
                    else "requires PORT_SM13_SDL_SOURCE (SDL2 SDL_shaders_d3d.c)"
                )
                yuv_tc = TestCase(
                    suite="gpu",
                    name="external_sdl2_yuv",
                    full_name="sm13_e2e::external_sdl2_yuv",
                    exe_stem="sm13_yuv",
                    build_kind="zig_c",
                    src_path=yuv_c.resolve(),
                    extra_headers=d3d9_hdrs,
                    libs=("d3d9", "kernel32"),
                    markers=("SM13 YUV PASS",),
                    default_timeout=90.0,
                    extra_env=(("PORT_SHADER_COMPILER", "native"),),
                    compile_skip_reason=yuv_skip,
                    external_builder="sm13_sdl",
                )
                cases.append(yuv_tc)
                if yuv_skip is None:
                    sm13_by_name["yuv"] = yuv_tc

            blit_c = sm13_dir / "blit.c"
            if blit_c.is_file():
                blit_skip = (
                    None
                    if _env_dir("PORT_SM13_ANGLE_DIR") is not None
                    else "requires PORT_SM13_ANGLE_DIR (ANGLE compiled blit headers)"
                )
                blit_tc = TestCase(
                    suite="gpu",
                    name="external_angle_blits",
                    full_name="sm13_e2e::external_angle_blits",
                    exe_stem="sm13_blit",
                    build_kind="zig_c",
                    src_path=blit_c.resolve(),
                    extra_headers=d3d9_hdrs,
                    libs=("d3d9", "kernel32"),
                    markers=("SM13 BLIT PASS",),
                    default_timeout=90.0,
                    extra_env=(("PORT_SHADER_COMPILER", "native"),),
                    compile_skip_reason=blit_skip,
                    external_builder="sm13_angle",
                )
                cases.append(blit_tc)
                if blit_skip is None:
                    sm13_by_name["blit"] = blit_tc

            if "sm13_d3d8" in sm13_by_name and "sm13_d3d9" in sm13_by_name:
                pre_subs = [sm13_by_name["sm13_d3d8"], sm13_by_name["sm13_d3d9"]]
                if "yuv" in sm13_by_name:
                    pre_subs.append(sm13_by_name["yuv"])
                if "blit" in sm13_by_name:
                    pre_subs.append(sm13_by_name["blit"])
                # Exercises live capture and exit-flushed live-archive replay over
                # `draw8`/`draw9` (plus optional `yuv`/`blit`). The Rust-only
                # `sm13::export()` + `package::sign()` + tampered-bundle checks
                # remain in `cargo test -p port-loader --test sm13_precompiled -- --ignored`.
                cases.append(
                    TestCase(
                        suite="gpu",
                        name="signed_pairs_only_guests",
                        full_name="sm13_precompiled::signed_pairs_only_guests",
                        exe_stem="sm13_precompiled",
                        build_kind="zig_c",
                        src_inline="",
                        default_timeout=180.0,
                        extra_kind="sm13_precompiled",
                        sub_cases=tuple(pre_subs),
                    )
                )

    # 7. Optional standalone `.c` overrides placed directly under `os_guests/`.
    for stem in ("d3d12_e2e", "d3d11_e2e", "d3d10_e2e", "vulkan_e2e", "opengl_e2e", "sm13_e2e"):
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
            has_aot_only=True,
            has_aot_max_blocks=True,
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
        has_aot_only="--aot-only" in tokens,
        has_aot_max_blocks="--aot-max-blocks" in tokens,
        has_prewarm_shaders="--prewarm-shaders" in tokens,
        has_verify_pso_cache="--verify-pso-cache" in tokens,
        has_report_json="--report-json" in tokens,
        has_verify_vulkan_package="--verify-vulkan-package" in tokens,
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
    dynamic_headers: tuple[tuple[str, str], ...] = (),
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
    if case.two_step_link:
        feed("two_step_link", b"1")
    for fl in case.extra_link_flags:
        feed("extra_link_flag", fl.encode("utf-8"))
    for hname, htext in dynamic_headers:
        feed(f"dyn_hdr:{hname}", htext.encode("utf-8"))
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
    dynamic_headers: tuple[tuple[str, str], ...] = (),
) -> None:
    if case.header_kind != "none":
        (build_dir / "check.h").write_bytes(headers[case.header_kind])
    for hname, htext in (*case.extra_headers, *dynamic_headers):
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
        if case.two_step_link:
            obj_name = f"{case.exe_stem}.o"
            _compile_checked(
                [*cmd, "-c", src_file.name, "-o", obj_name],
                build_dir,
                env,
                f"zig {'c++' if is_cpp else 'cc'} -c {case.exe_stem}",
            )
            link_cmd = [zig, "c++" if is_cpp else "cc", "-target", "x86_64-windows-gnu"]
            link_cmd.extend(case.extra_link_flags)
            link_cmd.append(obj_name)
            for lib in case.libs:
                link_cmd.append(f"-l{lib}")
            link_cmd.extend(["-o", f"{case.exe_stem}.exe"])
            _compile_checked(link_cmd, build_dir, env, f"zig link {case.exe_stem}")
            return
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
    repo_root: Path | None = None,
) -> CompiledArtifacts:
    if case.compile_skip_reason is not None:
        raise SkipTest(case.compile_skip_reason)
    if case.build_kind == "msvc_abi":
        if (tools.clangxx if case.msvc_ext == ".cpp" else tools.clang) is None:
            raise SkipTest(f"missing {'clang++' if case.msvc_ext == '.cpp' else 'clang'}")
        if tools.lld_link is None:
            raise SkipTest("missing lld-link")
    elif tools.zig is None:
        raise SkipTest("missing zig compiler")

    dyn_prefix = ""
    dyn_headers: tuple[tuple[str, str], ...] = ()
    if case.external_builder:
        assert repo_root is not None
        dyn_prefix, dyn_headers = _build_external_gpu_sources(case, repo_root)

    if case.src_inline is not None:
        raw_src = case.src_inline
    else:
        assert case.src_path is not None
        raw_src = case.src_path.read_text(encoding="utf-8")
    src_bytes = (dyn_prefix + case.src_prefix + raw_src).encode("utf-8")
    digest = _compute_cache_key(case, tools, headers, src_bytes, dyn_headers)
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
        _build_into_dir(case, tools, headers, src_bytes, tmp_build, dyn_headers)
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
    extra: dict[str, str | None] | None = None,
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
        for key, val in extra.items():
            if val is None:
                env.pop(key, None)
            else:
                env[key] = val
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


_COMPANION_PE_SUFFIXES = (".dll", ".drv", ".cpl", ".ime", ".ocx", ".exe")


def _is_pe32_plus_image(pe_path: Path) -> bool:
    if pe_path.is_symlink() or not pe_path.is_file():
        return False
    try:
        with pe_path.open("rb") as fh:
            dos = fh.read(0x40)
            if len(dos) < 0x40 or dos[:2] != b"MZ":
                return False
            e_lfanew = struct.unpack_from("<I", dos, 0x3C)[0]
            if e_lfanew > 16 * 1024 * 1024:
                return False
            fh.seek(e_lfanew)
            hdr = fh.read(26)
            if len(hdr) < 26 or hdr[:4] != b"PE\x00\x00":
                return False
            machine = struct.unpack_from("<H", hdr, 4)[0]
            opt_magic = struct.unpack_from("<H", hdr, 24)[0]
            return machine == 0x8664 and opt_magic == 0x020B
    except OSError:
        return False


def _prewarm_single_pe(
    caps: RunnerCaps,
    target_pe: Path,
    aot_dir: Path,
    env: dict[str, str],
    timeout: float,
    log_dir: Path,
    tag: str,
) -> tuple[_ExecFailure | None, str, int]:
    cmd = [str(caps.path), "--pe", str(target_pe), "--prewarm-aot"]
    if caps.has_aot_dir:
        cmd.extend(["--aot-dir", str(aot_dir)])
    if caps.has_aot_max_blocks:
        cmd.extend(["--aot-max-blocks", "0"])
    rc, out, err, timed_out = _run_cmd(cmd, cwd=target_pe.parent, env=env, timeout=max(60.0, timeout))
    combined = _combine_output(log_dir, out, err)
    if timed_out:
        return _ExecFailure("timeout", "timeout", None, f"{tag} timed out after {max(60.0, timeout):g}s", combined), combined, -1
    if rc != 0:
        diag = _first_diagnostic_line(combined)
        msg = f"{tag} exited {rc}" + (f": {diag}" if diag else "")
        return _ExecFailure("failed", "runtime_error", rc, msg, combined), combined, rc
    return None, combined, rc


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

    env = _clean_runner_env(repo_root, drive_c, aot_dir, log_dir, pso_dir)
    fail, combined, rc = _prewarm_single_pe(caps, exe_path, aot_dir, env, timeout, log_dir, tag)
    if fail is not None:
        return fail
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
    if expect_aot and exe_path.suffix.lower() == ".exe":
        seen: set[Path] = {exe_path.resolve()}
        for sdir in (exe_path.parent, drive_c / "Windows/system32"):
            if not sdir.is_dir():
                continue
            for cand in sorted(sdir.iterdir(), key=lambda p: p.name.lower()):
                if cand.suffix.lower() not in _COMPANION_PE_SUFFIXES:
                    continue
                if not _is_pe32_plus_image(cand):
                    continue
                resolved = cand.resolve()
                if resolved in seen:
                    continue
                seen.add(resolved)
                c_log = work_dir / f"logs-{tag}-{cand.name}"
                c_log.mkdir(parents=True, exist_ok=True)
                c_env = _clean_runner_env(repo_root, drive_c, aot_dir, c_log, pso_dir)
                c_fail, _, _ = _prewarm_single_pe(
                    caps, cand, aot_dir, c_env, timeout, c_log, f"{tag}:{cand.name}"
                )
                if c_fail is not None:
                    return c_fail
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
    extra_env: dict[str, str | None] | None = None,
    extra_runner_args: tuple[str, ...] = (),
    expected_exit_code: int = 0,
    allow_forbidden: bool = False,
    forbidden_markers: tuple[str, ...] = (),
    windowed: bool = False,
    tag: str | None = None,
    out_log: list[str] | None = None,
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
    if caps.has_headless and not windowed:
        cmd.append("--headless")

    mode_env: dict[str, str | None] = {}
    if windowed:
        mode_env.update({"PORT_HEADLESS": "0", "AW2_HEADLESS": "0"})
    aot_report_path: Path | None = None
    if mode == "interp":
        if caps.has_no_jit:
            cmd.append("--no-jit")
        elif caps.has_interp:
            cmd.append("--interp")
        if caps.has_no_aot:
            cmd.append("--no-aot")
        mode_env.update({"PORT_AOT_ONLY": "0", "PORT_JIT": "0", "AW2_JIT": "0", "PORT_AOT": "0", "AW2_DLL_AOT": "0"})
    elif mode == "jit":
        if caps.has_jit:
            cmd.append("--jit")
        if caps.has_no_aot:
            cmd.append("--no-aot")
        mode_env.update({"PORT_AOT_ONLY": "0", "PORT_JIT": "1", "AW2_JIT": "1", "PORT_AOT": "0", "AW2_DLL_AOT": "0"})
    elif mode == "aot":
        if caps.has_jit:
            cmd.append("--jit")
        if caps.has_aot:
            cmd.append("--aot")
        if caps.has_aot_dir:
            cmd.extend(["--aot-dir", str(aot_dir)])
        mode_env.update({"PORT_AOT_ONLY": "0", "PORT_JIT": "1", "AW2_JIT": "1", "PORT_AOT": "1", "AW2_DLL_AOT": "1"})
    elif _mode_is_aot_only(mode):
        if not caps.has_aot_only:
            return _ExecFailure("failed", "runtime_error", None, f"{mode} mode requires runner --aot-only support", "")
        if not caps.has_report_json:
            return _ExecFailure("failed", "runtime_error", None, f"{mode} mode requires runner --report-json support", "")
        cmd.append("--aot-only")
        if caps.has_aot:
            cmd.append("--aot")
        if caps.has_aot_dir:
            cmd.extend(["--aot-dir", str(aot_dir)])
        mode_env.update({"PORT_AOT_ONLY": "1", "PORT_JIT": "0", "AW2_JIT": "0", "PORT_AOT": "1", "AW2_DLL_AOT": "1"})
        if mode == "aot-strict":
            mode_env["PORT_AOT_STRICT"] = "fail"
        for idx, arg in enumerate(extra_runner_args):
            if arg == "--report-json" and idx + 1 < len(extra_runner_args):
                aot_report_path = Path(extra_runner_args[idx + 1])
                break
            if arg.startswith("--report-json="):
                aot_report_path = Path(arg.removeprefix("--report-json="))
                break
        if aot_report_path is None:
            safe_tag = re.sub(r"[^A-Za-z0-9_.-]+", "_", run_tag)
            aot_report_path = work_dir / f"report-aot-{safe_tag}.json"
            if aot_report_path.exists():
                try:
                    aot_report_path.unlink()
                except OSError:
                    pass
            cmd.extend(["--report-json", str(aot_report_path)])
    else:
        raise ValueError(f"unknown mode: {mode}")

    if extra_runner_args:
        cmd.extend(extra_runner_args)

    if extra_env:
        mode_env.update(extra_env)
    env = _clean_runner_env(repo_root, drive_c, aot_dir, log_dir, pso_dir, mode_env)
    rc, out, err, timed_out = _run_cmd(cmd, cwd=exe_path.parent, env=env, timeout=timeout)
    combined = _combine_output(log_dir, out, err)
    if out_log is not None:
        out_log.append(combined)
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
    if aot_report_path is not None:
        if aot_report_path.is_file():
            try:
                root = json.loads(aot_report_path.read_text(encoding="utf-8"))
            except (OSError, json.JSONDecodeError) as exc:
                return _ExecFailure("failed", "runtime_error", rc, f"invalid {aot_report_path.name}: {exc}", combined)
            aot_fb = root.get("aot_fallbacks")
            tiers = root.get("tiers")
            if not isinstance(aot_fb, dict):
                return _ExecFailure("failed", "runtime_error", rc, f"{aot_report_path.name} missing 'aot_fallbacks' object", combined)
            rt_jit = aot_fb.get("runtime_jit_compiles")
            if rt_jit != 0:
                return _ExecFailure("failed", "runtime_error", rc, f"{mode}: runtime_jit_compiles={rt_jit} (expected 0)", combined)
            if isinstance(tiers, dict) and "jit_blocks_compiled" in tiers and tiers.get("jit_blocks_compiled") != 0:
                return _ExecFailure("failed", "runtime_error", rc, f"{mode}: jit_blocks_compiled={tiers.get('jit_blocks_compiled')} (expected 0)", combined)
        elif expected_exit_code == 0:
            return _ExecFailure("failed", "runtime_error", rc, f"{mode}: missing boot report {aot_report_path.name}", combined)
    return None


def _stage_artifact_exe(
    artifacts: CompiledArtifacts, bin_dir: Path, is_ime: bool = False
) -> Path:
    bin_dir.mkdir(parents=True, exist_ok=True)
    for fname, fpath in artifacts.files.items():
        if is_ime and fname in ("imefixture.dll", "imeinstall.dll"):
            continue
        _link_or_copy(fpath, bin_dir / fname)
    return bin_dir / artifacts.exe_name


def _check_control_channel(
    ctl_dir: Path, api: str, shot_name: str, expected_size: tuple[int, int] | None, log: str
) -> _ExecFailure | None:
    if (ctl_dir / "cmd.txt").exists():
        return _ExecFailure("failed", "runtime_error", 0, f"PORT_CONTROL_DIR cmd.txt not consumed ({api})", log)
    status_path = ctl_dir / "status.json"
    if not status_path.is_file():
        return _ExecFailure("failed", "missing_marker", 0, f"missing {status_path.name}", log)
    try:
        status = json.loads(status_path.read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError) as exc:
        return _ExecFailure("failed", "runtime_error", 0, f"invalid status.json: {exc}", log)
    if status.get("api") != api:
        return _ExecFailure("failed", "runtime_error", 0, f"status.json api={status.get('api')!r} (expected {api!r})", log)
    if status.get("cmds") != 1:
        return _ExecFailure("failed", "runtime_error", 0, f"status.json cmds={status.get('cmds')!r} (expected 1)", log)
    shot = ctl_dir / shot_name
    if not shot.is_file():
        return _ExecFailure("failed", "missing_marker", 0, f"missing screenshot {shot_name}", log)
    png = shot.read_bytes()
    if len(png) <= 24 or png[:8] != b"\x89PNG\r\n\x1a\n" or png[12:16] != b"IHDR":
        return _ExecFailure("failed", "runtime_error", 0, f"invalid PNG header in {shot_name}", log)
    w, h = struct.unpack_from(">II", png, 16)
    if expected_size is not None and (w, h) != expected_size:
        return _ExecFailure(
            "failed", "runtime_error", 0, f"{shot_name} size {w}x{h} (expected {expected_size[0]}x{expected_size[1]})", log
        )
    if expected_size is None and (w == 0 or h == 0):
        return _ExecFailure("failed", "runtime_error", 0, f"{shot_name} zero size {w}x{h}", log)
    return None


def _verify_shader_report(
    report_path: Path, min_stages: int, min_archives: int | None, log: str
) -> _ExecFailure | None:
    if not report_path.is_file():
        return _ExecFailure("failed", "missing_marker", 0, f"missing {report_path.name}", log)
    try:
        root = json.loads(report_path.read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError) as exc:
        return _ExecFailure("failed", "runtime_error", 0, f"invalid {report_path.name}: {exc}", log)
    stats = root.get("shaders")
    if not isinstance(stats, dict):
        return _ExecFailure("failed", "runtime_error", 0, f"{report_path.name} missing 'shaders' object", log)
    if stats.get("tier1_compiles") != 0:
        return _ExecFailure("failed", "runtime_error", 0, f"tier1_compiles={stats.get('tier1_compiles')} (expected 0)", log)
    disk_hits = stats.get("tier1_disk_hits", -1)
    if not isinstance(disk_hits, int) or disk_hits < min_stages:
        return _ExecFailure("failed", "runtime_error", 0, f"tier1_disk_hits={disk_hits} (expected >= {min_stages})", log)
    if min_stages > 0 and stats.get("tier1_failures") != 0:
        return _ExecFailure("failed", "runtime_error", 0, f"tier1_failures={stats.get('tier1_failures')}", log)
    if min_archives is not None:
        if stats.get("pso_compiles") != 0:
            return _ExecFailure("failed", "runtime_error", 0, f"pso_compiles={stats.get('pso_compiles')} (expected 0)", log)
        if stats.get("pso_failures") != 0:
            return _ExecFailure("failed", "runtime_error", 0, f"pso_failures={stats.get('pso_failures')}", log)
        arc_hits = stats.get("pso_archive_hits", -1)
        if not isinstance(arc_hits, int) or arc_hits < min_archives:
            return _ExecFailure(
                "failed", "runtime_error", 0, f"pso_archive_hits={arc_hits} (expected >= {min_archives})", log
            )
    return None


def _extract_shader_namespace(log: str, cache_dir: Path) -> str | None:
    for line in log.splitlines():
        if "D3D11_PSO " in line and "namespace=" in line:
            for tok in line.split():
                if tok.startswith("namespace="):
                    ns = tok.removeprefix("namespace=")
                    if ns and "/" not in ns:
                        return ns
    if cache_dir.is_dir():
        dirs = [p.name for p in sorted(cache_dir.iterdir()) if p.is_dir() and not p.name.startswith(".")]
        if len(dirs) == 1:
            return dirs[0]
    return None


def _unreviewed_moltenvk(log: str) -> str | None:
    for line in log.splitlines():
        if "unverified MoltenVK version" in line:
            return line.strip()
    return None


def _frame_hashes(log: str) -> list[str]:
    return [ln.strip() for ln in log.splitlines() if ln.strip().startswith("FRAME_HASH ")]


def _invoke_runner_cli(
    caps: RunnerCaps,
    repo_root: Path,
    work_dir: Path,
    aot_dir: Path,
    args: tuple[str, ...],
    extra_env: dict[str, str | None],
    timeout: float,
    tag: str,
) -> tuple[_ExecFailure | None, str]:
    drive_c = work_dir / f"drive_c-{tag}"
    log_dir = work_dir / f"logs-{tag}"
    pso_dir = work_dir / f"pso-{tag}"
    for d in (drive_c, log_dir, pso_dir, aot_dir):
        d.mkdir(parents=True, exist_ok=True)
    env = _clean_runner_env(repo_root, drive_c, aot_dir, log_dir, pso_dir, extra_env)
    rc, out, err, timed_out = _run_cmd([str(caps.path), *args], cwd=work_dir, env=env, timeout=timeout)
    combined = _combine_output(log_dir, out, err)
    if timed_out:
        return _ExecFailure("timeout", "timeout", None, f"[{tag}] timed out after {timeout:g}s", combined), out
    if rc != 0:
        diag = _first_diagnostic_line(combined)
        msg = f"[{tag}] exit {rc}" + (f": {diag}" if diag else "")
        return _ExecFailure("failed", "runtime_error", rc, msg, combined), out
    return None, out


def _check_gpu_runtime_prereqs(case: TestCase, caps: RunnerCaps | None = None) -> str | None:
    kind = case.extra_kind
    if kind in ("d3d12_advanced_exec", "d3d12_advanced_archive"):
        if not _has_xcode_metal():
            return "requires macOS with Xcode Metal tools (xcrun --find metal)"
    elif kind == "sm13_precompiled":
        if sys.platform != "darwin":
            return "requires macOS Metal 4 device"
    elif kind == "d3d10_hlsl":
        dylib, cli = _find_dxc()
        if dylib is None and cli is None:
            return "requires DXC (libdxcompiler.dylib via DXC_DYLIB or dxc on PATH) for SM 6.0 D3D10CompileShader"
    elif kind in (
        "vulkan_moltenvk_basic",
        "vulkan_shader_processing",
        "vulkan_external_samples",
        "vulkan_direct_programs",
        "vulkan_store_compute",
    ):
        _, reason = _require_moltenvk(require_metadata=False)
        return reason
    elif kind in ("vulkan_store_volume", "vulkan_store_graphics", "vulkan_timeline"):
        _, reason = _require_moltenvk(require_metadata=True)
        return reason
    elif kind == "vulkan_signed_playback":
        if sys.platform != "darwin" or not _has_xcode_metal():
            return "requires macOS with Xcode Metal tools (xcrun --find metal) and signing tools"
        kit = _env_dir("PORT_TEST_VULKAN_KIT")
        if kit is not None:
            needed = (
                kit / "SHA256SUMS",
                kit / "port-factory",
                kit / "port-runner",
                kit / "moltenvk/sealed/libMoltenVK.dylib",
                kit / "moltenvk/sealed/MoltenVK-notices.txt",
            )
            missing = [str(p.relative_to(kit)) for p in needed if not p.is_file()]
            if missing:
                return f"PORT_TEST_VULKAN_KIT missing: {', '.join(missing)}"
        else:
            if _resolve_port_factory(caps) is None:
                return "requires --port-factory, PORT_FACTORY, or PORT_TEST_VULKAN_KIT for signed_playback"
            if _find_sealed_moltenvk(None) is None and _env_dir("PORT_TEST_VULKAN_ARCHIVES") is None:
                return (
                    "requires PORT_TEST_VULKAN_KIT, PORT_TEST_VULKAN_REPLAY_DYLIB (with MoltenVK-notices.txt), "
                    "or PORT_TEST_VULKAN_ARCHIVES for sealed MoltenVK"
                )
        if not _has_both_retained_vk_timelines():
            _, reason = _require_moltenvk(require_metadata=True)
            if reason is not None:
                return reason
    return None


def _run_d3d11_guest(
    case: TestCase,
    mode: str,
    artifacts: CompiledArtifacts,
    caps: RunnerCaps,
    repo_root: Path,
    work_dir: Path,
    timeout: float,
    prepared: bool,
) -> _ExecFailure | None:
    meta = dict(case.gpu_meta)
    min_stages = int(meta["min_stages"])
    min_archives = int(meta["min_archives"]) if (prepared or meta.get("prepared")) else None
    check_control = bool(meta.get("check_control"))
    exe_path = _stage_artifact_exe(artifacts, work_dir / "bin")
    aot_dir = work_dir / "aot"
    if _mode_uses_aot(mode):
        fail = _invoke_prewarm(caps, repo_root, exe_path, work_dir, aot_dir, artifacts, False, timeout)
        if fail is not None:
            return fail
    shaders_dir = work_dir / "shaders"
    pso_dir = work_dir / "pso"
    shaders_dir.mkdir(parents=True, exist_ok=True)
    pso_dir.mkdir(parents=True, exist_ok=True)
    cold_ns: str | None = None
    for replay in (False, True):
        phase = "cache-only" if replay else "cold"
        pdir = work_dir / phase
        ctl_dir = pdir / "ctl"
        ctl_dir.mkdir(parents=True, exist_ok=True)
        (ctl_dir / "cmd.txt").write_text("shot d3d11_frame.png\n", encoding="utf-8")
        report_path = pdir / "report.json"
        env: dict[str, str | None] = {
            **dict(case.extra_env),
            "PORT_PREWARM_SHADERS": "off",
            "PORT_PSO_HYDRATE": "0",
            "PORT_SHADER_COMPILER": "native",
            "PORT_SHADER_BACKEND": "inprocess",
            "PORT_SHADER_CACHE": str(shaders_dir),
            "PORT_PSO_CACHE": str(pso_dir),
            "PORT_SHADER_CACHE_FALLBACK": "0",
            "PORT_SHADER_MANIFEST": "off",
            "PORT_PSO_MANIFEST": "off",
            "PORT_CONTROL_DIR": str(ctl_dir),
            "RUST_LOG": "info,d3d11_shader=debug",
        }
        if replay:
            empty = pdir / "empty"
            empty.mkdir(parents=True, exist_ok=True)
            env["PORT_SHADER_BACKEND"] = "cache-only"
            env["PATH"] = str(empty)
            env["PORT_SHADERD"] = str(pdir / "absent-worker")
            if cold_ns is not None:
                env["PORT_SHADER_FINGERPRINT"] = cold_ns
                env["PORT_SHADER_COMPILER"] = None
        r_args = ("--report-json", str(report_path)) if caps.has_report_json else ()
        markers = list(case.markers)
        if not caps.is_blood:
            if case.windowed:
                markers.append("NSWindow for hwnd")
            elif check_control:
                markers.append("offscreen")
        logs: list[str] = []
        fail = _invoke_once(
            caps,
            repo_root,
            exe_path,
            pdir,
            aot_dir,
            mode,
            tuple(markers),
            artifacts,
            False,
            timeout,
            extra_env=env,
            extra_runner_args=r_args,
            forbidden_markers=case.forbidden_markers,
            windowed=case.windowed,
            tag=f"{mode}-{phase}",
            out_log=logs,
        )
        if fail is not None:
            fail.reason = f"[pass={phase}] {fail.reason}"
            return fail
        log = logs[-1]
        if check_control:
            fail = _check_control_channel(ctl_dir, "d3d11", "d3d11_frame.png", (256, 256), log)
            if fail is not None:
                fail.reason = f"[pass={phase}] {fail.reason}"
                return fail
        if not replay:
            cold_ns = _extract_shader_namespace(log, shaders_dir)
        elif caps.has_report_json:
            fail = _verify_shader_report(report_path, min_stages, min_archives, log)
            if fail is not None:
                fail.reason = f"[pass={phase}] {fail.reason}"
                return fail
        else:
            return _ExecFailure("failed", "runtime_error", 0, f"[pass={phase}] runner lacks --report-json", log)
    return None


def _run_d3d10_sm4(
    case: TestCase,
    mode: str,
    artifacts: CompiledArtifacts,
    caps: RunnerCaps,
    repo_root: Path,
    work_dir: Path,
    timeout: float,
    prepared: bool,
) -> _ExecFailure | None:
    meta = dict(case.gpu_meta)
    min_stages = int(meta["min_stages"])
    stream_out = bool(meta.get("stream_out"))
    exe_path = _stage_artifact_exe(artifacts, work_dir / "bin")
    aot_dir = work_dir / "aot"
    if _mode_uses_aot(mode):
        fail = _invoke_prewarm(caps, repo_root, exe_path, work_dir, aot_dir, artifacts, False, timeout)
        if fail is not None:
            return fail
    shaders_dir = work_dir / "shaders"
    shaders_dir.mkdir(parents=True, exist_ok=True)
    phases = ("compile", "cache", "miss", "prepared") if prepared else ("compile", "cache", "miss")
    for phase in phases:
        pdir = work_dir / phase
        pdir.mkdir(parents=True, exist_ok=True)
        cache_root = pdir if phase == "miss" else work_dir
        (cache_root / "shaders").mkdir(parents=True, exist_ok=True)
        if phase == "miss":
            for entry in shaders_dir.iterdir():
                if entry.is_dir():
                    (cache_root / "shaders" / entry.name).mkdir(parents=True, exist_ok=True)
        pso_dir = (work_dir / "cache/pso") if phase == "prepared" else (pdir / "pso")
        report_path = pdir / "report.json"
        env: dict[str, str | None] = {
            "PORT_D3D11": "0",
            "PORT_SHADER_COMPILER": "native",
            "PORT_SHADER_BACKEND": "inprocess" if phase == "compile" else "cache-only",
            "PORT_PREWARM_SHADERS": "0",
            "PORT_PSO_HYDRATE": "0",
            "PORT_SHADER_CACHE": str(cache_root / "shaders"),
            "PORT_SHADER_CACHE_FALLBACK": "0",
            "PORT_SHADER_MANIFEST": str(pdir / "manifest"),
            "PORT_SHADER_MANIFEST_FALLBACK": "0",
            "PORT_PSO_CACHE": str(pso_dir),
            "PORT_PSO_MANIFEST": str(pdir / "recipes"),
            "PORT_PSO_MANIFEST_FALLBACK": "0",
            "RUST_LOG": "info,d3d11_shader=debug",
            "MTL_DEBUG_LAYER": "1",
        }
        if phase != "compile":
            empty = pdir / "empty"
            empty.mkdir(parents=True, exist_ok=True)
            env["HOME"] = str(empty)
            env["PATH"] = str(empty)
            env["PORT_SHADERD"] = str(pdir / "absent")
        r_args = ("--report-json", str(report_path)) if caps.has_report_json else ()
        markers: list[str] = []
        if stream_out:
            markers.extend(("D3D10 STREAM sm4.0", "D3D10 STREAM sm4.1"))
        if not caps.is_blood:
            markers.extend((
                "D3D10 draw rejected input layout: missing input POSITION0",
                "D3D10 draw requires a vertex shader",
            ))
        if phase == "miss":
            markers.extend(("D3D10 REMOVED sm4.0", "D3D10 REMOVED sm4.1"))
            if not caps.is_blood:
                markers.extend(("D3D10 draw failed", "cache miss", "D3D11 rejected recording"))
            exp_exit = 3
            forbid = (*case.forbidden_markers, "D3D10 PASS")
        else:
            markers.extend(("D3D10 PASS sm4.0", "D3D10 PASS sm4.1"))
            exp_exit = 0
            forbid = (*case.forbidden_markers, "D3D10 draw failed")
        logs: list[str] = []
        fail = _invoke_once(
            caps,
            repo_root,
            exe_path,
            pdir,
            aot_dir,
            mode,
            tuple(markers),
            artifacts,
            False,
            timeout,
            extra_env=env,
            extra_runner_args=r_args,
            expected_exit_code=exp_exit,
            forbidden_markers=forbid,
            tag=f"{mode}-{phase}",
            out_log=logs,
        )
        if fail is not None:
            fail.reason = f"[pass={phase}] {fail.reason}"
            return fail
        if phase in ("cache", "prepared"):
            if not caps.has_report_json:
                return _ExecFailure("failed", "runtime_error", 0, f"[pass={phase}] runner lacks --report-json", logs[-1])
            fail = _verify_shader_report(
                report_path, min_stages, 2 if phase == "prepared" else None, logs[-1]
            )
            if fail is not None:
                fail.reason = f"[pass={phase}] {fail.reason}"
                return fail
    return None


def _run_d3d12_advanced(
    mode: str,
    artifacts: CompiledArtifacts,
    caps: RunnerCaps,
    repo_root: Path,
    work_dir: Path,
    timeout: float,
    archive_mode: bool,
) -> _ExecFailure | None:
    exe_path = _stage_artifact_exe(artifacts, work_dir / "bin")
    aot_dir = work_dir / "aot"
    if _mode_uses_aot(mode):
        fail = _invoke_prewarm(caps, repo_root, exe_path, work_dir, aot_dir, artifacts, False, timeout)
        if fail is not None:
            return fail
    store = work_dir / "store"
    recipes = store / "pso/pso_manifest"
    pso_dir = work_dir / "pso"
    util_dir = work_dir / "utility-cache"
    empty = work_dir / "empty"
    for d in (store, pso_dir, util_dir, empty):
        d.mkdir(parents=True, exist_ok=True)
    validation = not archive_mode

    def base_env(cache_only: bool) -> dict[str, str | None]:
        return {
            "AW2_NO_ACTIVATE": "1",
            "AW2_RAYTRACING": "1",
            "PORT_EI_ICB": "1",
            "PORT_CHILD_STDIO": "1",
            "PORT_PREWARM_SHADERS": "off",
            "PORT_PSO_HYDRATE": "0",
            "PORT_SHADER_COMPILER": "native",
            "PORT_SHADER_TARGET": "macos-27.0",
            "PORT_SHADER_CACHE": str(store),
            "PORT_PSO_CACHE": "off" if validation else str(pso_dir),
            "PORT_SHADER_CACHE_FALLBACK": "0",
            "PORT_SHADER_MANIFEST": "off",
            "PORT_PSO_MANIFEST": "off" if cache_only else str(recipes),
            "PORT_SHADER_BACKEND": "cache-only" if cache_only else "inprocess",
            "PORT_METAL_UTILITY_DIR": str(util_dir),
            "METAL_IRCONVERTER_DYLIB": str(work_dir / "absent"),
            "AW2_DXILCONV": str(work_dir / "absent"),
            "MTL_DEBUG_LAYER": "1",
            "MTL_SHADER_VALIDATION": "1" if validation else "0",
            "MTL_SHADER_VALIDATION_REPORT_TO_STDERR": "1",
            "PATH": str(empty) if cache_only else "/usr/bin:/bin",
        }

    def play(label: str, cache_only: bool, fault: bool) -> _ExecFailure | None:
        if fault:
            mk: tuple[str, ...] = ("ADVANCED rejected damaged shader identifier and retired fence",)
            if not caps.is_blood:
                mk = (*mk, "native DispatchRays GPU fault", "identifier")
            forbid = _D3D12_ADVANCED_FORBIDDEN
            r_args: tuple[str, ...] = ("--", "--bad-sbt")
        else:
            mk = _D3D12_ADVANCED_MARKERS
            forbid = (*_D3D12_ADVANCED_FORBIDDEN, "native DispatchRays GPU fault")
            r_args = ()
        fail = _invoke_once(
            caps,
            repo_root,
            exe_path,
            work_dir / label,
            aot_dir,
            mode,
            mk,
            artifacts,
            False,
            timeout,
            extra_env=base_env(cache_only),
            extra_runner_args=r_args,
            forbidden_markers=forbid,
            tag=f"{mode}-{label}",
        )
        if fail is not None:
            fail.reason = f"[phase={label}] {fail.reason}"
        return fail

    fail = play("build", False, False)
    if fail is not None:
        return fail
    if archive_mode:
        if not caps.has_prewarm_shaders:
            return _ExecFailure("failed", "runtime_error", 0, "[phase=prepare-loose] runner lacks --prewarm-shaders", "")
        fail, _ = _invoke_runner_cli(
            caps,
            repo_root,
            work_dir,
            aot_dir,
            ("--prewarm-shaders", "--prewarm-jobs", "1", "--json", "--pso-manifest", str(recipes)),
            base_env(False),
            timeout,
            "prepare-loose",
        )
        if fail is not None:
            return fail
        if not caps.has_verify_pso_cache:
            return _ExecFailure("failed", "runtime_error", 0, "[phase=verify-loose] runner lacks --verify-pso-cache", "")
        fail, vout = _invoke_runner_cli(
            caps,
            repo_root,
            work_dir,
            aot_dir,
            ("--verify-pso-cache", "--prewarm-jobs", "1", "--json", "--pso-manifest", str(recipes)),
            base_env(True),
            timeout,
            "verify-loose",
        )
        if fail is not None:
            return fail
        try:
            vdata = json.loads(vout)
            verify = vdata.get("data", {}).get("verify", {})
            if verify.get("passed") is not True:
                return _ExecFailure("failed", "runtime_error", 0, f"[phase=verify-loose] verify.passed={verify.get('passed')!r}", vout)
        except json.JSONDecodeError as exc:
            return _ExecFailure("failed", "runtime_error", 0, f"[phase=verify-loose] invalid JSON: {exc}", vout)
    fail = play("loose", True, False)
    if fail is not None:
        return fail
    return play("bad-record", True, True)


def _run_sm13_precompiled(
    case: TestCase,
    mode: str,
    sub_artifacts: list[CompiledArtifacts],
    caps: RunnerCaps,
    repo_root: Path,
    work_dir: Path,
    timeout: float,
) -> _ExecFailure | None:
    specs: list[tuple[str, CompiledArtifacts, tuple[str, ...], int]] = []
    for sub, art in zip(case.sub_cases, sub_artifacts):
        if sub.name == "sm13_d3d8":
            specs.append(("draw8", art, sub.markers, 6))
        elif sub.name == "sm13_d3d9":
            specs.append(("draw9", art, sub.markers, 5))
        elif sub.name == "external_sdl2_yuv":
            specs.append(("yuv", art, sub.markers, 3))
        elif sub.name == "external_angle_blits":
            specs.append(("blit", art, sub.markers, 7))
    capture = work_dir / "capture"
    live_device = work_dir / "live/device"
    pairs = capture / "pso/pso_manifest"
    for d in (capture, live_device):
        d.mkdir(parents=True, exist_ok=True)
    for label, art, markers, min_archives in specs:
        gdir = work_dir / label
        exe_path = _stage_artifact_exe(art, gdir / "bin")
        aot_dir = gdir / "aot"
        if _mode_uses_aot(mode):
            fail = _invoke_prewarm(caps, repo_root, exe_path, gdir, aot_dir, art, False, timeout)
            if fail is not None:
                fail.reason = f"[{label}] {fail.reason}"
                return fail
        cap_env: dict[str, str | None] = {
            "PORT_SHADER_COMPILER": "native",
            "PORT_SHADER_CACHE": str(capture),
            "PORT_SHADER_CACHE_FALLBACK": "0",
            "PORT_PSO_CACHE": str(live_device),
            "PORT_PSO_MANIFEST": str(pairs),
            "PORT_SHADER_MANIFEST": "0",
            "PORT_PREWARM_SHADERS": "0",
            "PORT_PSO_HYDRATE": "0",
            "MTL_DEBUG_LAYER": "1",
        }
        fail = _invoke_once(
            caps,
            repo_root,
            exe_path,
            gdir / "capture",
            aot_dir,
            mode,
            markers,
            art,
            False,
            timeout,
            extra_env=cap_env,
            forbidden_markers=_METAL_ERROR_MARKERS,
            tag=f"{mode}-capture",
        )
        if fail is not None:
            fail.reason = f"[{label}/capture] {fail.reason}"
            return fail
        rep_dir = gdir / "live-archive"
        rep_dir.mkdir(parents=True, exist_ok=True)
        report_path = rep_dir / "report.json"
        r_args = ("--report-json", str(report_path)) if caps.has_report_json else ()
        rep_env: dict[str, str | None] = {
            "PORT_SHADER_COMPILER": "native",
            "PORT_SHADER_CACHE": str(rep_dir / "shaders"),
            "PORT_SHADER_CACHE_FALLBACK": "0",
            "PORT_PSO_CACHE": str(live_device),
            "PORT_PSO_MANIFEST": "off",
            "PORT_SHADER_MANIFEST": "off",
            "PORT_PREWARM_SHADERS": "0",
            "PORT_PSO_HYDRATE": "0",
            "MTL_DEBUG_LAYER": "1",
        }
        logs: list[str] = []
        fail = _invoke_once(
            caps,
            repo_root,
            exe_path,
            rep_dir,
            aot_dir,
            mode,
            markers,
            art,
            False,
            timeout,
            extra_env=rep_env,
            extra_runner_args=r_args,
            forbidden_markers=_METAL_ERROR_MARKERS,
            tag=f"{mode}-live-archive",
            out_log=logs,
        )
        if fail is not None:
            fail.reason = f"[{label}/live-archive] {fail.reason}"
            return fail
        if not caps.has_report_json:
            return _ExecFailure("failed", "runtime_error", 0, f"[{label}/live-archive] runner lacks --report-json", logs[-1])
        fail = _verify_shader_report(report_path, 0, min_archives, logs[-1])
        if fail is not None:
            fail.reason = f"[{label}/live-archive] {fail.reason}"
            return fail
    return None


def _vk_invoke(
    caps: RunnerCaps,
    repo_root: Path,
    exe_path: Path,
    artifacts: CompiledArtifacts,
    aot_dir: Path,
    mode: str,
    moltenvk: Path,
    run_dir: Path,
    timeout: float,
    tag: str,
    *,
    windowed: bool = False,
    shader_mode: str | None = None,
    argument_buffers: bool = False,
    cache_only: bool = False,
    extra_env: dict[str, str | None] | None = None,
    markers: tuple[str, ...] = (),
    expected_exit_code: int | None = 0,
    forbidden_markers: tuple[str, ...] = (),
) -> tuple[_ExecFailure | None, str, Path, int | None]:
    ctl_dir = run_dir / "ctl"
    ctl_dir.mkdir(parents=True, exist_ok=True)
    (ctl_dir / "cmd.txt").write_text("shot vk_frame.png\n", encoding="utf-8")
    drv_dump = run_dir / "driver"
    drv_dump.mkdir(parents=True, exist_ok=True)
    env: dict[str, str | None] = {
        "PORT_VULKAN_BACKEND": "moltenvk",
        "PORT_VULKAN_DYLIB": str(moltenvk),
        "PORT_CONTROL_DIR": str(ctl_dir),
        "PORT_SHADER_CACHE": str(run_dir / "shaders"),
        "PORT_SHADER_CACHE_FALLBACK": "0",
        "AW2_NO_ACTIVATE": "1",
    }
    if shader_mode is not None:
        env["PORT_VULKAN_SHADER_MODE"] = shader_mode
        env["MVK_CONFIG_USE_METAL_ARGUMENT_BUFFERS"] = "1" if argument_buffers else "0"
        env["MVK_CONFIG_SHADER_DUMP_DIR"] = str(drv_dump)
        if cache_only:
            env["PORT_SHADER_BACKEND"] = "cache-only"
    if extra_env:
        env.update(extra_env)
    logs: list[str] = []
    fail = _invoke_once(
        caps,
        repo_root,
        exe_path,
        run_dir,
        aot_dir,
        mode,
        markers if expected_exit_code is not None else (),
        artifacts,
        False,
        timeout,
        extra_env=env,
        expected_exit_code=expected_exit_code if expected_exit_code is not None else 0,
        allow_forbidden=(expected_exit_code is None),
        forbidden_markers=forbidden_markers,
        windowed=windowed,
        tag=f"{mode}-{tag}",
        out_log=logs,
    )
    log = logs[-1] if logs else ""
    if expected_exit_code is None and fail is not None and fail.status == "failed" and fail.exit_code is not None:
        return None, log, ctl_dir, fail.exit_code
    return fail, log, ctl_dir, 0 if fail is None else fail.exit_code


def _check_vk_markers(log: str, rc: int | None, label: str) -> _ExecFailure | None:
    if rc != 0:
        diag = _first_diagnostic_line(log)
        return _ExecFailure("failed", "runtime_error", rc, f"[{label}] exit {rc}" + (f": {diag}" if diag else ""), log)
    for bad in ("FAIL:", "UNIMPLEMENTED"):
        if bad in log:
            return _ExecFailure("failed", "runtime_error", rc, f"[{label}] forbidden marker {bad!r}", log)
    for mk in _VULKAN_E2E_MARKERS:
        if mk not in log:
            return _ExecFailure("failed", "missing_marker", rc, f"[{label}] missing {mk!r}", log)
    if "vkCreateMetalSurfaceEXT=0" not in log and "vkCreateMacOSSurfaceMVK=0" not in log:
        return _ExecFailure("failed", "missing_marker", rc, f"[{label}] missing Metal/macOS surface creation marker", log)
    return None


def _run_gpu_case_mode(
    case: TestCase,
    mode: str,
    artifacts: CompiledArtifacts | None,
    sub_artifacts: list[CompiledArtifacts],
    caps: RunnerCaps,
    repo_root: Path,
    tmp_dir: Path,
    timeout: float,
) -> _ExecFailure | None:
    kind = case.extra_kind
    if kind == "d3d12_advanced_exec":
        assert artifacts is not None
        return _run_d3d12_advanced(mode, artifacts, caps, repo_root, tmp_dir, timeout, False)
    if kind == "d3d12_advanced_archive":
        assert artifacts is not None
        return _run_d3d12_advanced(mode, artifacts, caps, repo_root, tmp_dir, timeout, True)
    if kind == "d3d11_e2e":
        assert artifacts is not None
        return _run_d3d11_guest(case, mode, artifacts, caps, repo_root, tmp_dir, timeout, False)
    if kind == "d3d11_prepared_playback":
        for sub, art in zip(case.sub_cases, sub_artifacts):
            fail = _run_d3d11_guest(sub, mode, art, caps, repo_root, tmp_dir / sub.name, timeout, True)
            if fail is not None:
                fail.reason = f"[{sub.name}] {fail.reason}"
                return fail
        return None
    if kind == "d3d10_sm4":
        assert artifacts is not None
        return _run_d3d10_sm4(case, mode, artifacts, caps, repo_root, tmp_dir, timeout, False)
    if kind == "d3d10_prepared_playback":
        for sub, art in zip(case.sub_cases, sub_artifacts):
            fail = _run_d3d10_sm4(sub, mode, art, caps, repo_root, tmp_dir / sub.name, timeout, True)
            if fail is not None:
                fail.reason = f"[{sub.name}] {fail.reason}"
                return fail
        return None
    if kind == "d3d10_hlsl":
        assert artifacts is not None
        exe_path = _stage_artifact_exe(artifacts, tmp_dir / "bin")
        aot_dir = tmp_dir / "aot"
        if _mode_uses_aot(mode):
            fail = _invoke_prewarm(caps, repo_root, exe_path, tmp_dir, aot_dir, artifacts, False, timeout)
            if fail is not None:
                return fail
        dylib, _ = _find_dxc()
        env: dict[str, str | None] = {
            "PORT_D3D11": "0",
            "PORT_SHADER_COMPILER": "native",
            "PORT_SHADER_CACHE": str(tmp_dir / "shaders"),
            "PORT_SHADER_CACHE_FALLBACK": "0",
            "MTL_DEBUG_LAYER": "1",
        }
        if dylib is not None:
            env["DXC_DYLIB"] = str(dylib)
            env["PORT_HLSL_COMPILER"] = "dxc"
        mk = list(case.markers)
        if not caps.is_blood:
            mk.extend((
                "D3D10 draw rejected input layout: missing input POSITION0",
                "D3D10 draw requires a vertex shader",
            ))
        return _invoke_once(
            caps, repo_root, exe_path, tmp_dir, aot_dir, mode, tuple(mk), artifacts, False, timeout,
            extra_env=env, forbidden_markers=case.forbidden_markers,
        )
    if kind == "sm13_precompiled":
        return _run_sm13_precompiled(case, mode, sub_artifacts, caps, repo_root, tmp_dir, timeout)
    if kind == "vulkan_signed_playback":
        return _run_vulkan_signed_playback(mode, artifacts, caps, repo_root, tmp_dir, timeout)

    # Vulkan MoltenVK-backed multi-phase / gated tests.
    req_meta = kind in ("vulkan_store_volume", "vulkan_store_graphics", "vulkan_timeline")
    moltenvk, reason = _require_moltenvk(require_metadata=req_meta)
    assert moltenvk is not None, reason or "MoltenVK required"

    if kind == "vulkan_moltenvk_basic":
        assert artifacts is not None
        exe_path = _stage_artifact_exe(artifacts, tmp_dir / "bin")
        aot_dir = tmp_dir / "aot"
        if _mode_uses_aot(mode):
            fail = _invoke_prewarm(caps, repo_root, exe_path, tmp_dir, aot_dir, artifacts, False, timeout)
            if fail is not None:
                return fail
        extra_mk = list(case.markers)
        if not caps.is_blood:
            extra_mk.append("NSWindow for hwnd" if case.windowed else "created headless offscreen CAMetalLayer")
        fail, log, ctl_dir, rc = _vk_invoke(
            caps, repo_root, exe_path, artifacts, aot_dir, mode, moltenvk, tmp_dir, timeout, "run",
            windowed=case.windowed, markers=tuple(extra_mk),
        )
        if fail is not None:
            return fail
        fail = _check_vk_markers(log, rc, "windowed" if case.windowed else "headless")
        if fail is not None:
            return fail
        return _check_control_channel(ctl_dir, "vulkan", "vk_frame.png", None, log)

    if kind == "vulkan_shader_processing":
        std_art, probe_art = sub_artifacts[0], sub_artifacts[1]
        exe_path = _stage_artifact_exe(std_art, tmp_dir / "bin-std")
        aot_dir = tmp_dir / "aot-std"
        if _mode_uses_aot(mode):
            fail = _invoke_prewarm(caps, repo_root, exe_path, tmp_dir, aot_dir, std_art, False, timeout)
            if fail is not None:
                return fail
        reference: list[str] = []
        unverified = False
        for smode, argbuf in (
            ("off", False),
            ("spirv-required", False),
            ("mixed-msl-required", False),
            ("mixed-msl", True),
            ("mixed-msl-required", True),
        ):
            label = f"{smode}-{int(argbuf)}"
            fail, log, _, rc = _vk_invoke(
                caps, repo_root, exe_path, std_art, aot_dir, mode, moltenvk, tmp_dir / label, timeout, label,
                shader_mode=smode, argument_buffers=argbuf, expected_exit_code=None,
            )
            if fail is not None:
                return fail
            if smode.startswith("mixed-msl") and (unverified or _unreviewed_moltenvk(log) is not None):
                unverified = True
                if smode.endswith("-required"):
                    if rc != 23 or "GRAPHICS_REQUIRED_REJECTED" not in log:
                        return _ExecFailure("failed", "runtime_error", rc, f"[{label}] expected exit 23 rejection on unverified driver", log)
                else:
                    fail = _check_vk_markers(log, rc, label)
                    if fail is not None:
                        return fail
                continue
            fail = _check_vk_markers(log, rc, label)
            if fail is not None:
                return fail
            if "[mvk-error]" in log or "failed assertion" in log:
                return _ExecFailure("failed", "runtime_error", rc, f"[{label}] driver error", log)
            frames = _frame_hashes(log)
            if len(frames) != 2:
                return _ExecFailure("failed", "missing_marker", rc, f"[{label}] expected 2 FRAME_HASH lines", log)
            if smode == "off":
                reference = frames
            elif frames != reference:
                return _ExecFailure("failed", "runtime_error", rc, f"[{label}] FRAME_HASH mismatch vs off", log)
            ctrl = "GRAPHICS_REJECTED_BOTH_NULL" if smode.endswith("-required") else "GRAPHICS_CONTROL_FORWARDED"
            if ctrl not in log:
                return _ExecFailure("failed", "missing_marker", rc, f"[{label}] missing {ctrl}", log)
        for smode in ("spirv", "spirv-required"):
            label = f"cache-only-{smode}"
            fail, log, _, rc = _vk_invoke(
                caps, repo_root, exe_path, std_art, aot_dir, mode, moltenvk, tmp_dir / label, timeout, label,
                shader_mode=smode, cache_only=True, expected_exit_code=None,
            )
            if fail is not None:
                return fail
            if smode.endswith("-required"):
                if rc != 23 or "GRAPHICS_REQUIRED_REJECTED" not in log:
                    return _ExecFailure("failed", "runtime_error", rc, f"[{label}] expected exit 23 rejection", log)
            else:
                fail = _check_vk_markers(log, rc, label)
                if fail is not None:
                    return fail
        if not unverified:
            probe_exe = _stage_artifact_exe(probe_art, tmp_dir / "bin-probe")
            probe_aot = tmp_dir / "aot-probe"
            if _mode_uses_aot(mode):
                fail = _invoke_prewarm(caps, repo_root, probe_exe, tmp_dir / "probe", probe_aot, probe_art, False, timeout)
                if fail is not None:
                    return fail
            fail, log, _, rc = _vk_invoke(
                caps, repo_root, probe_exe, probe_art, probe_aot, mode, moltenvk, tmp_dir / "probe", timeout, "probe",
                markers=("DIRECT_VERTEX_MODULE_ACCEPTED_PIPELINE_REJECTED",),
            )
            if fail is not None:
                fail.reason = f"[direct-vertex-probe] {fail.reason}"
                return fail
            return _check_vk_markers(log, rc, "direct-vertex-probe")
        return None

    if kind == "vulkan_external_samples":
        assert artifacts is not None
        exe_path = _stage_artifact_exe(artifacts, tmp_dir / "bin")
        aot_dir = tmp_dir / "aot"
        if _mode_uses_aot(mode):
            fail = _invoke_prewarm(caps, repo_root, exe_path, tmp_dir, aot_dir, artifacts, False, timeout)
            if fail is not None:
                return fail
        reference = []
        for smode in ("off", "spirv-required", "mixed-msl", "mixed-msl-required"):
            fail, log, _, rc = _vk_invoke(
                caps, repo_root, exe_path, artifacts, aot_dir, mode, moltenvk, tmp_dir / smode, timeout, smode,
                shader_mode=smode, expected_exit_code=None,
            )
            if fail is not None:
                return fail
            if _unreviewed_moltenvk(log) is not None and smode == "mixed-msl-required":
                if rc != 23 or "GRAPHICS_REQUIRED_REJECTED" not in log:
                    return _ExecFailure("failed", "runtime_error", rc, f"[{smode}] expected exit 23 rejection", log)
                continue
            fail = _check_vk_markers(log, rc, smode)
            if fail is not None:
                return fail
            frames = _frame_hashes(log)
            if smode == "off":
                reference = frames
            elif frames != reference:
                return _ExecFailure("failed", "runtime_error", rc, f"[{smode}] FRAME_HASH mismatch", log)
            want = "PARTICLE_REJECTED_NULL" if smode == "mixed-msl-required" else "PARTICLE_READBACK records=16 bytes=768"
            if want not in log:
                return _ExecFailure("failed", "missing_marker", rc, f"[{smode}] missing {want}", log)
        return None

    if kind == "vulkan_direct_programs":
        assert artifacts is not None
        exe_path = _stage_artifact_exe(artifacts, tmp_dir / "bin")
        aot_dir = tmp_dir / "aot"
        if _mode_uses_aot(mode):
            fail = _invoke_prewarm(caps, repo_root, exe_path, tmp_dir, aot_dir, artifacts, False, timeout)
            if fail is not None:
                return fail
        has_meta = _dylib_exports_symbol(moltenvk, "_portSetShaderMetadataMVK1")
        extra_base: dict[str, str | None] = {
            "MVK_CONFIG_SHADER_CONVERSION_FLIP_VERTEX_Y": "1",
            "PORT_VULKAN_SHADER_STORE": str(tmp_dir / "captured"),
            "MTL_DEBUG_LAYER": "1",
        }
        if not has_meta:
            fail, log, _, rc = _vk_invoke(
                caps, repo_root, exe_path, artifacts, aot_dir, mode, moltenvk, tmp_dir / "direct-msl-required",
                timeout, "direct-msl-required", shader_mode="direct-msl-required", extra_env=extra_base,
                expected_exit_code=None,
            )
            if fail is not None:
                return fail
            if rc == 0:
                return _ExecFailure("failed", "runtime_error", 0, "[direct-msl-required] expected non-zero on stock driver", log)
            if _unreviewed_moltenvk(log) is not None:
                return None
            if "DIRECT_DRAW_REJECTED 0" not in log or "metadata v1" not in log:
                return _ExecFailure("failed", "missing_marker", rc, "[direct-msl-required] missing stock metadata v1 rejection", log)
        mk = (
            "DIRECT_PROGRAMS_PASS",
            "DYNAMIC_IMAGE_PASS bytes=8192",
            "FORCES_PASS particles=8",
            "LENGTH 4 got=9,8,7,6",
            "PARTICLE_READBACK records=16 bytes=768",
            *_VULKAN_COMPUTE_MARKERS,
        )
        run_modes = ("off", "direct-msl-required", "capture") if has_meta else ("off", "direct-msl")
        ref_pixels: list[str] = []
        for smode in run_modes:
            fail, log, _, _ = _vk_invoke(
                caps, repo_root, exe_path, artifacts, aot_dir, mode, moltenvk, tmp_dir / smode, timeout, smode,
                shader_mode=smode, extra_env=extra_base, markers=mk, forbidden_markers=(*_METAL_ERROR_MARKERS, "[mvk-error]"),
            )
            if fail is not None:
                fail.reason = f"[{smode}] {fail.reason}"
                return fail
            px = sorted(ln.split("PIXELS ", 1)[1].strip() for ln in log.splitlines() if "PIXELS " in ln)
            if smode == "off":
                ref_pixels = px
            elif px != ref_pixels:
                return _ExecFailure("failed", "runtime_error", 0, f"[{smode}] PIXELS output mismatch vs off", log)
        return None

    store_env: dict[str, str | None] = {
        "PORT_VULKAN_SHADER_STORE": str(tmp_dir / "capture"),
        "MTL_DEBUG_LAYER": "1",
        "MVK_CONFIG_PERFORMANCE_TRACKING": "1",
        "MVK_CONFIG_ACTIVITY_PERFORMANCE_LOGGING_STYLE": "2",
    }
    if kind in ("vulkan_store_compute", "vulkan_store_volume"):
        main_art = sub_artifacts[0]
        ref_art = main_art
        if kind == "vulkan_store_compute":
            start_art = sub_artifacts[1]
            ref_art = sub_artifacts[2]
            start_exe = _stage_artifact_exe(start_art, tmp_dir / "bin-startup")
            start_aot = tmp_dir / "aot-startup"
            if _mode_uses_aot(mode):
                fail = _invoke_prewarm(caps, repo_root, start_exe, tmp_dir / "startup", start_aot, start_art, False, timeout)
                if fail is not None:
                    return fail
            fail, _, _, _ = _vk_invoke(
                caps, repo_root, start_exe, start_art, start_aot, mode, moltenvk, tmp_dir / "startup", timeout, "startup",
                shader_mode="off", extra_env=store_env, markers=("STORE_DEVICE_ONLY_FINISHED",),
            )
            if fail is not None:
                fail.reason = f"[startup] {fail.reason}"
                return fail
        mk = (*_VULKAN_COMPUTE_MARKERS, "STORE_COMPUTE_FINISHED") if kind == "vulkan_store_compute" else _VULKAN_COMPUTE_MARKERS
        for label, smode, art in (("reference", "off", ref_art), ("live", "capture", main_art)):
            exe_path = _stage_artifact_exe(art, tmp_dir / f"bin-{label}")
            aot_dir = tmp_dir / f"aot-{label}"
            if _mode_uses_aot(mode):
                fail = _invoke_prewarm(caps, repo_root, exe_path, tmp_dir / label, aot_dir, art, False, timeout)
                if fail is not None:
                    return fail
            fail, _, _, _ = _vk_invoke(
                caps, repo_root, exe_path, art, aot_dir, mode, moltenvk, tmp_dir / label, timeout, label,
                shader_mode=smode, extra_env=store_env, markers=mk, forbidden_markers=(*_METAL_ERROR_MARKERS, "[mvk-error]"),
            )
            if fail is not None:
                fail.reason = f"[{label}] {fail.reason}"
                return fail
        return None

    if kind == "vulkan_store_graphics":
        art = artifacts if artifacts is not None else sub_artifacts[0]
        external = bool(dict(case.gpu_meta).get("external"))
        exe_path = _stage_artifact_exe(art, tmp_dir / "bin")
        aot_dir = tmp_dir / "aot"
        if _mode_uses_aot(mode):
            fail = _invoke_prewarm(caps, repo_root, exe_path, tmp_dir, aot_dir, art, False, timeout)
            if fail is not None:
                return fail
        mk_list = list(_VULKAN_COMPUTE_MARKERS)
        if external:
            mk_list.append("PARTICLE_READBACK records=16 bytes=768")
        ref_frames: list[str] = []
        for label, smode in (("reference", "off"), ("live", "capture")):
            fail, log, _, rc = _vk_invoke(
                caps, repo_root, exe_path, art, aot_dir, mode, moltenvk, tmp_dir / label, timeout, label,
                shader_mode=smode, extra_env=store_env, markers=tuple(mk_list),
                forbidden_markers=(*_METAL_ERROR_MARKERS, "[mvk-error]"),
            )
            if fail is not None:
                fail.reason = f"[{label}] {fail.reason}"
                return fail
            fail = _check_vk_markers(log, rc, label)
            if fail is not None:
                return fail
            frames = _frame_hashes(log)
            if label == "reference":
                ref_frames = frames
            elif frames != ref_frames:
                return _ExecFailure("failed", "runtime_error", 0, f"[{label}] FRAME_HASH mismatch vs reference", log)
        return None

    if kind == "vulkan_timeline":
        assert artifacts is not None
        argbuf = bool(dict(case.gpu_meta).get("argument_buffers"))
        exe_path = _stage_artifact_exe(artifacts, tmp_dir / "bin")
        aot_dir = tmp_dir / "aot"
        if _mode_uses_aot(mode):
            fail = _invoke_prewarm(caps, repo_root, exe_path, tmp_dir, aot_dir, artifacts, False, timeout)
            if fail is not None:
                return fail
        layout = "arguments" if argbuf else "discrete"
        capture_dir = tmp_dir / "capture"
        ref_rgba: bytes | None = None
        for label, smode in (
            ("reference", "off"),
            ("optimized", "spirv-required"),
            ("direct", "direct-msl-required"),
            ("record", "capture"),
        ):
            rdir = tmp_dir / label
            tl_env: dict[str, str | None] = {
                **store_env,
                "MVK_CONFIG_SHADER_CONVERSION_FLIP_VERTEX_Y": "1",
                "PORT_SHADER_TARGET": "macos-27.0",
                "PORT_VULKAN_SHADER_STORE": str(capture_dir) if smode == "capture" else None,
            }
            fail, log, _, _ = _vk_invoke(
                caps, repo_root, exe_path, artifacts, aot_dir, mode, moltenvk, rdir, timeout, label,
                shader_mode=smode, argument_buffers=argbuf, extra_env=tl_env,
                markers=("STORE_BEFORE_SHADERS", "LIFE_FINISHED", "VK_E2E_PASS"),
                forbidden_markers=(*_METAL_ERROR_MARKERS, "[mvk-error]"),
            )
            if fail is not None:
                fail.reason = f"[{label}] {fail.reason}"
                return fail
            rgba_path = rdir / f"drive_c-{mode}-{label}" / "drive_c/vulkan-life.rgba"
            if not rgba_path.is_file():
                rgba_path = rdir / f"drive_c-{mode}-{label}" / "vulkan-life.rgba"
            if not rgba_path.is_file():
                return _ExecFailure("failed", "missing_marker", 0, f"[{label}] missing vulkan-life.rgba", log)
            rgba = rgba_path.read_bytes()
            if ref_rgba is None:
                ref_rgba = rgba
            elif rgba != ref_rgba:
                return _ExecFailure("failed", "runtime_error", 0, f"[{label}] vulkan-life.rgba differs from reference", log)
        if ref_rgba is not None and capture_dir.is_dir():
            _retain_vk_timeline(layout, exe_path, capture_dir, ref_rgba)
        return None

    raise ValueError(f"unknown GPU extra_kind: {kind!r}")


_VK_PLAYBACK_FORBIDDEN = (
    "fail:",
    "unimplemented",
    "[mvk-error]",
    "failed assertion",
    "gpu address fault",
    "gpu fault",
    "validation error",
    "validation failure",
    "execution of the command buffer was aborted",
    "command buffer error",
    "[mtldebug",
    "mtlcommandbuffererrordomain",
    "iogpucommandbuffererror",
    "port_vk_shader passthrough",
    "port_vk_shader rejected",
)


def _vk_mvk_counter(log: str, description: str) -> int | None:
    rows = [ln for ln in log.splitlines() if description in ln and "count: " in ln]
    if len(rows) != 1:
        return None
    try:
        return int(rows[0].rsplit("count: ", 1)[1].strip())
    except ValueError:
        return None


def _vk_sandbox_cmd(hidden: list[Path], protected: Path, allowed: list[Path]) -> list[str]:
    profile = [
        "(version 1)",
        "(allow default)",
        "(deny network*)",
        '(deny file-read* (regex #"[.](spv|metal|air|glsl|slang|comp|vert|frag)$")',
        '    (regex #"/(libmetalirconverter|libdxilconv|libdxcompiler|libspirv-cross)[^/]*[.]dylib$"))',
        '(deny file-write* (subpath (param "STORE")))',
        "(deny process-exec)",
    ]
    cmd = ["/usr/bin/sandbox-exec"]
    for i, inp in enumerate(hidden):
        cmd.extend(["-D", f"INPUT{i}={inp.resolve()}"])
        profile.append(f'(deny file-read* (subpath (param "INPUT{i}")))')
    for i, exe in enumerate(allowed):
        cmd.extend(["-D", f"EXE{i}={exe.resolve()}"])
        profile.append(f'(allow process-exec (literal (param "EXE{i}")))')
    cmd.extend(["-D", f"STORE={protected.resolve()}", "-p", "\n".join(profile) + "\n"])
    return cmd


def _vk_verify_sandbox(hidden: list[Path], protected: Path, allowed: list[Path], label: str) -> _ExecFailure | None:
    def _blocked(cmd: list[str], desc: str) -> _ExecFailure | None:
        rc, out, err, timed_out = _run_cmd(cmd, env={"LC_ALL": "C"}, timeout=15.0)
        if timed_out or rc == 0 or "Operation not permitted" not in err:
            return _ExecFailure(
                "failed", "runtime_error", rc,
                f"[{label}/sandbox] expected denial for {desc} (rc={rc})",
                out + err,
            )
        return None

    fail = _blocked([*_vk_sandbox_cmd(hidden, protected, allowed), "/usr/bin/xcrun", "--version"], "xcrun")
    if fail is not None:
        return fail
    for d in hidden:
        sample = next(
            (p for p in sorted(d.iterdir()) if p.is_file() and not p.is_symlink() and p.suffix != ".spv"),
            None,
        )
        if sample is not None:
            fail = _blocked(
                [*_vk_sandbox_cmd(hidden, protected, [Path("/usr/bin/head")]), "/usr/bin/head", "-c", "1", str(sample)],
                f"read {sample.name}",
            )
            if fail is not None:
                return fail
    return _blocked(
        [*_vk_sandbox_cmd(hidden, protected, [Path("/usr/bin/touch")]), "/usr/bin/touch", str(protected / "unexpected-write")],
        "write inside app bundle",
    )


def _stage_vulkan_shader_kit(
    caps: RunnerCaps,
    repo_root: Path,
    tmp_dir: Path,
    timeout: float,
) -> tuple[Path | None, _ExecFailure | None]:
    explicit = _env_dir("PORT_TEST_VULKAN_KIT")
    if explicit is not None:
        return explicit.resolve(), None
    pf = _resolve_port_factory(caps)
    if pf is None:
        return None, _ExecFailure("failed", "runtime_error", None, "missing port-factory binary", "")
    sealed = _find_sealed_moltenvk(None)
    if sealed is None:
        archives = _env_dir("PORT_TEST_VULKAN_ARCHIVES")
        if archives is None:
            return None, _ExecFailure("failed", "runtime_error", None, "missing sealed MoltenVK driver and notices", "")
        built_root = tmp_dir / "built-sealed"
        built_root.mkdir(parents=True, exist_ok=True)
        build_sh = repo_root / "crates/dxil-metal/tools/moltenvk/build.sh"
        notices_py = repo_root / "crates/dxil-metal/tools/moltenvk/notices.py"
        rc, out, err, timed_out = _run_cmd(
            ["/bin/bash", str(build_sh), "--sealed", "--archives", str(archives), "--out", str(built_root)],
            cwd=repo_root, timeout=max(timeout, 600.0),
        )
        if timed_out or rc != 0:
            return None, _ExecFailure("failed", "runtime_error", rc, f"[kit] build.sh --sealed failed (rc={rc})", out + err)
        drv = built_root / "libMoltenVK.dylib"
        notf = built_root / "MoltenVK-notices.txt"
        if not notf.is_file() and notices_py.is_file():
            rc, out, err, timed_out = _run_cmd(
                [sys.executable, str(notices_py), "--archives", str(archives), "--driver", str(drv), "--out", str(notf)],
                cwd=repo_root, timeout=60.0,
            )
            if timed_out or rc != 0:
                return None, _ExecFailure("failed", "runtime_error", rc, f"[kit] notices.py failed (rc={rc})", out + err)
        sealed = (drv, notf)

    kit = (tmp_dir / "staged-kit").resolve()
    (kit / "moltenvk/sealed").mkdir(parents=True, exist_ok=True)
    files = {
        "port-factory": (pf, 0o755),
        "port-runner": (caps.path.resolve(), 0o755),
        "moltenvk/sealed/libMoltenVK.dylib": (sealed[0], 0o644),
        "moltenvk/sealed/MoltenVK-notices.txt": (sealed[1], 0o644),
    }
    sums: list[str] = []
    for rel in sorted(files):
        src, fmode = files[rel]
        dst = kit / rel
        shutil.copy2(src, dst)
        os.chmod(dst, fmode)
        sums.append(f"{_sha256_file(dst)}  {rel}\n")
    (kit / "SHA256SUMS").write_text("".join(sums), encoding="utf-8")
    return kit, None


def _run_vulkan_signed_playback(
    mode: str,
    artifacts: CompiledArtifacts | None,
    caps: RunnerCaps,
    repo_root: Path,
    tmp_dir: Path,
    timeout: float,
) -> _ExecFailure | None:
    if not caps.has_verify_vulkan_package:
        return _ExecFailure("failed", "runtime_error", None, "runner lacks --verify-vulkan-package", "")

    kit, fail = _stage_vulkan_shader_kit(caps, repo_root, tmp_dir, timeout)
    if fail is not None or kit is None:
        return fail
    factory = kit / "port-factory"
    driver_dir = kit / "moltenvk/sealed"

    def _run_step(label: str, log_dir: Path, cmd: list[str], *, cwd: Path | None = None, env: dict[str, str] | None = None, step_timeout: float | None = None) -> tuple[_ExecFailure | None, str]:
        rc, out, err, timed_out = _run_cmd(cmd, cwd=cwd, env=env, timeout=step_timeout or max(timeout, 120.0))
        combined = out + err
        (log_dir / f"{label}.log").write_text(combined, encoding="utf-8")
        if timed_out:
            return _ExecFailure("timeout", "timeout", None, f"[{label}] timed out", combined), combined
        if rc != 0:
            diag = _first_diagnostic_line(combined)
            return _ExecFailure("failed", "runtime_error", rc, f"[{label}] exit {rc}" + (f": {diag}" if diag else ""), combined), combined
        return None, combined

    def _ensure_fixture(layout: str) -> tuple[Path | None, _ExecFailure | None]:
        found = _find_retained_vk_timeline(_env_dir("PORT_TEST_VULKAN_STORE_OUT"), layout)
        if found is not None:
            return found, None
        with _RETAINED_VK_TIMELINE_LOCK:
            cached = _RETAINED_VK_TIMELINE.get(layout)
            if cached is not None and (cached / "capture").is_dir() and (cached / "vulkan_e2e.exe").is_file():
                return cached, None
        if artifacts is None:
            return None, _ExecFailure("failed", "runtime_error", None, f"[{layout}] missing retained fixture and compiled timeline PE", "")
        moltenvk, reason = _require_moltenvk(require_metadata=True)
        if moltenvk is None:
            return None, _ExecFailure("failed", "runtime_error", None, reason or "MoltenVK required", "")
        fdir = tmp_dir / f"gen-{layout}"
        exe_path = _stage_artifact_exe(artifacts, fdir / "bin")
        aot_dir = fdir / "aot"
        if _mode_uses_aot(mode):
            pw_fail = _invoke_prewarm(
                caps, repo_root, exe_path, fdir, aot_dir, artifacts, False, timeout, tag=f"prewarm-{layout}"
            )
            if pw_fail is not None:
                pw_fail.reason = f"[{layout}/fixture-prewarm] {pw_fail.reason}"
                return None, pw_fail
        cap_dir = fdir / "capture"
        argbuf = layout == "arguments"
        ref_rgba: bytes | None = None
        for phase, smode in (("reference", "off"), ("record", "capture")):
            rdir = fdir / phase
            tl_env: dict[str, str | None] = {
                "PORT_VULKAN_SHADER_STORE": str(cap_dir) if smode == "capture" else None,
                "MTL_DEBUG_LAYER": "1",
                "MVK_CONFIG_SHADER_CONVERSION_FLIP_VERTEX_Y": "1",
                "PORT_SHADER_TARGET": "macos-27.0",
            }
            ef, log, _, _ = _vk_invoke(
                caps, repo_root, exe_path, artifacts, aot_dir, mode, moltenvk, rdir, timeout, f"tl-{layout}-{phase}",
                shader_mode=smode, argument_buffers=argbuf, extra_env=tl_env,
                markers=("STORE_BEFORE_SHADERS", "LIFE_FINISHED", "VK_E2E_PASS"),
                forbidden_markers=(*_METAL_ERROR_MARKERS, "[mvk-error]"),
            )
            if ef is not None:
                ef.reason = f"[{layout}/fixture-{phase}] {ef.reason}"
                return None, ef
            rb = rdir / f"drive_c-{mode}-tl-{layout}-{phase}" / "drive_c/vulkan-life.rgba"
            if not rb.is_file():
                rb = rdir / f"drive_c-{mode}-tl-{layout}-{phase}" / "vulkan-life.rgba"
            if not rb.is_file():
                return None, _ExecFailure("failed", "missing_marker", 0, f"[{layout}/fixture-{phase}] missing vulkan-life.rgba", log)
            if phase == "reference":
                ref_rgba = rb.read_bytes()
        assert ref_rgba is not None
        return _retain_vk_timeline(layout, exe_path, cap_dir, ref_rgba), None

    root = (tmp_dir / f"vk-signed-timeline-{os.getpid()}").resolve()
    root.mkdir(parents=True, exist_ok=True)
    prior: bytes | None = None
    pkg_timeout = max(timeout, 180.0)

    for layout in ("discrete", "arguments"):
        fixture, fail = _ensure_fixture(layout)
        if fail is not None or fixture is None:
            return fail
        ref_rb = fixture / "reference/drive_c/drive_c/vulkan-life.rgba"
        if not ref_rb.is_file():
            ref_rb = fixture / "reference/vulkan-life.rgba"
        if not ref_rb.is_file():
            return _ExecFailure("failed", "missing_marker", None, f"[{layout}] missing reference vulkan-life.rgba in {fixture}", "")
        expected_rgba = ref_rb.read_bytes()

        wdir = (root / layout).resolve()
        inp = wdir / "builder"
        game = inp / "Game"
        game.mkdir(parents=True, exist_ok=True)
        pe = game / "guest.exe"
        shutil.copy2(fixture / "vulkan_e2e.exe", pe)
        source = fixture / "capture"
        build = inp / "Timeline.app"
        app = wdir / "Relocated Timeline.app"

        build_env = dict(os.environ)
        build_env.pop("PORT_RUNNER", None)
        build_env.update({
            "PORT_SHADER_COMPILER": "native",
            "PORT_SHADER_TARGET": "macos-27.0",
            "PORT_AOT_DIR": str(inp / "aot"),
            "PORT_LOG_DIR": str(inp / "logs"),
            "TRANSLATOR_HOME": str(inp / "drive"),
        })
        fail, _ = _run_step(
            f"{layout}-build", inp,
            [
                str(factory), "steam-convert", str(pe),
                "--out", str(build),
                "--sign-identity", "-",
                "--shader-kit", str(kit),
                "--vulkan-capture", str(source),
                "--moltenvk", str(driver_dir / "libMoltenVK.dylib"),
                "--moltenvk-notices", str(driver_dir / "MoltenVK-notices.txt"),
            ],
            env=build_env, step_timeout=pkg_timeout,
        )
        if fail is not None:
            return fail

        archive = inp / "Timeline.zip"
        fail, _ = _run_step(f"{layout}-archive", wdir, ["/usr/bin/ditto", "-c", "-k", "--sequesterRsrc", "--keepParent", str(build), str(archive)])
        if fail is not None:
            return fail
        fail, _ = _run_step(f"{layout}-extract", wdir, ["/usr/bin/ditto", "-x", "-k", str(archive), str(wdir)])
        if fail is not None:
            return fail
        (wdir / "Timeline.app").rename(app)

        fail, _ = _run_step(f"{layout}-codesign-before", wdir, ["/usr/bin/codesign", "--verify", "--deep", "--strict", str(app)])
        if fail is not None:
            return fail

        fail, bundle_out = _run_step(f"{layout}-bundle-verify", wdir, [str(factory), "bundle-verify", str(app), "--full", "--json"])
        if fail is not None:
            return fail
        if "sealed_utilities_v1=true" not in bundle_out:
            return _ExecFailure("failed", "missing_marker", 0, f"[{layout}/bundle-verify] missing sealed_utilities_v1=true", bundle_out)

        contents = app / "Contents"
        inv_path = contents / "Resources/VulkanShaders/Store/inventory.json"
        if not inv_path.is_file():
            return _ExecFailure("failed", "missing_marker", 0, f"[{layout}] missing inventory.json", "")
        inv_doc = json.loads(inv_path.read_text(encoding="utf-8"))
        store_id = inv_doc["sha256"]
        fixture_store = fixture / "store/inventory.json"
        if fixture_store.is_file():
            fix_id = json.loads(fixture_store.read_text(encoding="utf-8"))["sha256"]
            if store_id != fix_id:
                return _ExecFailure("failed", "runtime_error", 0, f"[{layout}] inventory id {store_id} != fixture {fix_id}", "")

        if layout == "discrete":
            reimport_store = inp / "reimport-store"
            shutil.copytree(contents / "Resources/VulkanShaders/Store", reimport_store)
            reimport_app = inp / "Reimport.app"
            fail, _ = _run_step(
                "discrete-reimport", inp,
                [
                    str(factory), "steam-convert", str(pe),
                    "--out", str(reimport_app),
                    "--sign-identity", "-",
                    "--shader-kit", str(kit),
                    "--vulkan-store", str(reimport_store),
                    "--vulkan-capture", str(source),
                    "--moltenvk", str(driver_dir / "libMoltenVK.dylib"),
                    "--moltenvk-notices", str(driver_dir / "MoltenVK-notices.txt"),
                ],
                env=build_env, step_timeout=pkg_timeout,
            )
            if fail is not None:
                return fail
            re_id = json.loads((reimport_app / "Contents/Resources/VulkanShaders/Store/inventory.json").read_text(encoding="utf-8"))["sha256"]
            if re_id != store_id:
                return _ExecFailure("failed", "runtime_error", 0, f"[discrete-reimport] inventory id mismatch {re_id} != {store_id}", "")

        rc, exe_out, exe_err, _ = _run_cmd(
            ["/usr/bin/plutil", "-extract", "CFBundleExecutable", "raw", "-o", "-", str(contents / "Info.plist")],
            timeout=15.0,
        )
        if rc != 0 or not exe_out.strip():
            return _ExecFailure("failed", "runtime_error", rc, f"[{layout}] plutil CFBundleExecutable failed", exe_out + exe_err)
        launcher = (contents / "MacOS" / exe_out.strip()).resolve()
        runner = (contents / "MacOS/port-runner").resolve()
        bundled = (contents / "Frameworks/libMoltenVK.dylib").resolve()
        hidden = [fixture, kit, inp]
        fail = _vk_verify_sandbox(hidden, app, [launcher, runner], layout)
        if fail is not None:
            return fail

        def _hostile_env(home: Path) -> dict[str, str]:
            env = {
                "HOME": str(home),
                "CFFIXED_USER_HOME": str(home),
                "TMPDIR": str(home),
                "TRANSLATOR_HOME": str(home / "drive"),
                "PATH": str(home / "no-tools"),
                "PORT_LOG_DIR": str(home / "logs"),
                "PORT_CHILD_STDIO": "1",
                "PORT_CHILD_LOG_STDERR": "1",
                "PORT_HEADLESS": "1",
                "AW2_NO_ACTIVATE": "1",
                "RUST_LOG": "warn,vulkan=info,d3d=info",
                "MTL_DEBUG_LAYER": "1",
                "MTL_SHADER_VALIDATION": "1",
                "MTL_SHADER_VALIDATION_REPORT_TO_STDERR": "1",
                "MTL_SHADER_VALIDATION_ABORT_ON_FAULT": "1",
                "MVK_CONFIG_LOG_LEVEL": "3",
                "MVK_CONFIG_PERFORMANCE_TRACKING": "1",
                "MVK_CONFIG_ACTIVITY_PERFORMANCE_LOGGING_STYLE": "2",
                "PORT_VULKAN_SHADER_MODE": "capture",
                "PORT_SHADER_BACKEND": "inprocess",
                "MVK_CONFIG_SHADER_CONVERSION_FLIP_VERTEX_Y": "0",
                "PORT_VULKAN_SHADER_STORE": str(home / "wrong-store"),
                "PORT_VULKAN_DYLIB": str(home / "missing-driver"),
                "MVK_CONFIG_USE_METAL_ARGUMENT_BUFFERS": "0" if layout == "arguments" else "1",
            }
            if _mode_is_aot_only(mode):
                env.update({"PORT_AOT_ONLY": "1", "PORT_JIT": "0", "PORT_AOT": "1"})
            if mode == "aot-strict":
                env["PORT_AOT_STRICT"] = "fail"
            return env

        pre_home = (wdir / "preflight").resolve()
        (pre_home / "logs").mkdir(parents=True, exist_ok=True)
        fail, pre_out = _run_step(
            f"{layout}-preflight", wdir,
            [*_vk_sandbox_cmd(hidden, app, [launcher, runner]), str(launcher), "--verify-vulkan-package", "--json"],
            cwd=pre_home, env=_hostile_env(pre_home), step_timeout=timeout,
        )
        if fail is not None:
            return fail
        for field_txt in (
            '"ok": true',
            '"sealed_utilities_v1": true',
            f'"inventory": "{store_id}"',
            f'"argument_buffers": {"true" if layout == "arguments" else "false"}',
            f'"driver_sha256": "{_sha256_file(bundled)}"',
            f'"pe_sha256": "{_sha256_file(pe)}"',
        ):
            if field_txt not in pre_out:
                return _ExecFailure("failed", "missing_marker", 0, f"[{layout}/preflight] missing {field_txt}", pre_out)

        play_home = (wdir / "play").resolve()
        (play_home / "logs").mkdir(parents=True, exist_ok=True)
        fail, play_log = _run_step(
            f"{layout}-play", wdir,
            [*_vk_sandbox_cmd(hidden, app, [launcher, runner]), str(launcher)],
            cwd=play_home, env=_hostile_env(play_home), step_timeout=timeout,
        )
        if fail is not None:
            return fail
        for marker in (
            f"mode=cache-only sealed_utilities_v1=true driver={bundled}",
            "STORE_BEFORE_SHADERS",
            "LIFE_FINISHED",
            "VK_E2E_PASS",
            f"PORT_VK_STORE linked inventory={store_id}",
        ):
            if marker not in play_log:
                return _ExecFailure("failed", "missing_marker", 0, f"[{layout}/play] missing {marker!r}", play_log)
        if "PORT_VK_STORE captured" in play_log:
            return _ExecFailure("failed", "runtime_error", 0, f"[{layout}/play] unexpected PORT_VK_STORE captured", play_log)
        lower = play_log.lower()
        for bad in _VK_PLAYBACK_FORBIDDEN:
            if bad in lower:
                return _ExecFailure("failed", "runtime_error", 0, f"[{layout}/play] unexpected {bad!r}", play_log)
        submitted = [ln for ln in play_log.splitlines() if "PORT_VK_SHADER submitted" in ln]
        if len(submitted) != 10 or not all(" backend=metallib " in ln and " batch_result=0 " in ln for ln in submitted):
            return _ExecFailure("failed", "runtime_error", 0, f"[{layout}/play] expected 10 metallib submissions, got {len(submitted)}", play_log)
        counts = [
            _vk_mvk_counter(play_log, "Convert SPIR-V to MSL source code"),
            _vk_mvk_counter(play_log, "Compile MSL into a MTLLibrary"),
            _vk_mvk_counter(play_log, "Load pre-compiled MSL into a MTLLibrary"),
            _vk_mvk_counter(play_log, "Compile MTLFunctions into a pipeline"),
        ]
        if counts != [0, 0, 11, 8]:
            return _ExecFailure("failed", "runtime_error", 0, f"[{layout}/play] unexpected MVK counters {counts} (expected [0, 0, 11, 8])", play_log)
        if _vk_mvk_counter(play_log, "Read MSL from pipeline cache") != 0:
            return _ExecFailure("failed", "runtime_error", 0, f"[{layout}/play] unexpected pipeline cache import", play_log)

        rb_path = play_home / "drive/drive_c/vulkan-life.rgba"
        if not rb_path.is_file():
            rb_path = play_home / "drive/vulkan-life.rgba"
        if not rb_path.is_file():
            return _ExecFailure("failed", "missing_marker", 0, f"[{layout}/play] missing vulkan-life.rgba", play_log)
        got_rgba = rb_path.read_bytes()
        if got_rgba != expected_rgba:
            return _ExecFailure("failed", "runtime_error", 0, f"[{layout}/play] vulkan-life.rgba differs from reference", play_log)
        if prior is not None and prior != got_rgba:
            return _ExecFailure("failed", "runtime_error", 0, f"[{layout}/play] discrete and arguments readbacks disagree", play_log)
        prior = got_rgba

        fail, _ = _run_step(f"{layout}-codesign-after", wdir, ["/usr/bin/codesign", "--verify", "--deep", "--strict", str(app)])
        if fail is not None:
            return fail

        if layout == "discrete":
            tampered = (wdir / "Tampered.app").resolve()
            shutil.copytree(app, tampered, symlinks=True)
            t_launcher = tampered / "Contents/MacOS" / exe_out.strip()
            t_libs = sorted((tampered / "Contents/Resources/VulkanShaders/Store").glob("*.metallib"))
            if not t_libs:
                return _ExecFailure("failed", "runtime_error", 0, "[tamper] no .metallib found", "")
            orig_lib = t_libs[0].read_bytes()
            t_libs[0].write_bytes(orig_lib[:-1] + bytes([orig_lib[-1] ^ 1]))
            rc_bv, _, _, _ = _run_cmd([str(factory), "bundle-verify", str(tampered), "--full"], timeout=timeout)
            rc_lv, _, _, _ = _run_cmd([str(t_launcher), "--verify-vulkan-package"], cwd=pre_home, env=_hostile_env(pre_home), timeout=timeout)
            if rc_bv == 0 or rc_lv == 0:
                return _ExecFailure("failed", "runtime_error", 0, f"[tamper/metallib] expected non-zero (bundle-verify={rc_bv}, launcher={rc_lv})", "")
            t_libs[0].write_bytes(orig_lib)
            orphan = tampered / "Contents/Resources/VulkanShaders/orphan.txt"
            orphan.write_text("tamper\n", encoding="utf-8")
            rc_or, _, _, _ = _run_cmd([str(t_launcher), "--verify-vulkan-package"], cwd=pre_home, env=_hostile_env(pre_home), timeout=timeout)
            if rc_or == 0:
                return _ExecFailure("failed", "runtime_error", 0, "[tamper/orphan] expected non-zero", "")
            shutil.rmtree(tampered / "Contents/Resources/VulkanShaders")
            rc_del, _, _, _ = _run_cmd([str(t_launcher), "--verify-vulkan-package"], cwd=pre_home, env=_hostile_env(pre_home), timeout=timeout)
            if rc_del == 0:
                return _ExecFailure("failed", "runtime_error", 0, "[tamper/deleted-dir] expected non-zero", "")
    return None


_GPU_EXTRA_KINDS = frozenset({
    "d3d12_advanced_exec",
    "d3d12_advanced_archive",
    "d3d11_e2e",
    "d3d11_prepared_playback",
    "d3d10_sm4",
    "d3d10_prepared_playback",
    "d3d10_hlsl",
    "sm13_precompiled",
    "vulkan_moltenvk_basic",
    "vulkan_shader_processing",
    "vulkan_external_samples",
    "vulkan_direct_programs",
    "vulkan_store_compute",
    "vulkan_store_volume",
    "vulkan_store_graphics",
    "vulkan_timeline",
    "vulkan_signed_playback",
})


def _run_case_mode(
    case: TestCase,
    mode: str,
    artifacts: CompiledArtifacts | None,
    caps: RunnerCaps,
    repo_root: Path,
    host_cpu: HostCpuInfo,
    timeout: float,
    keep_tmp: bool,
    sub_artifacts: list[CompiledArtifacts] | None = None,
) -> TestResult:
    t0 = time.monotonic()
    safe = re.sub(r"[^A-Za-z0-9_.-]+", "_", case.name)[:48]
    tmp_dir = Path(tempfile.mkdtemp(prefix=f"bgc-{safe}-{mode}-"))
    is_ime = case.build_kind == "paired_ime"
    failure: _ExecFailure | None = None
    cache_hit = (
        artifacts.cache_hit
        if artifacts is not None
        else all(a.cache_hit for a in (sub_artifacts or ()))
    )

    try:
        if case.extra_kind in _GPU_EXTRA_KINDS:
            failure = _run_gpu_case_mode(
                case, mode, artifacts, sub_artifacts or [], caps, repo_root, tmp_dir, timeout
            )
        elif case.exe_cases:
            assert artifacts is not None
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
                if _mode_uses_aot(mode):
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
            assert artifacts is not None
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
            if _mode_uses_aot(mode):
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
                    windowed=case.windowed,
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
            cache_hit=cache_hit,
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
        cache_hit=cache_hit,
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

    def _skipped(reason: str) -> list[TestResult]:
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
                reason=reason,
            )
            for m in (("compile",) if compile_only else modes)
        ]

    if case.compile_skip_reason is not None:
        return _skipped(case.compile_skip_reason)
    if not compile_only and case.extra_kind in _GPU_EXTRA_KINDS:
        rt_skip = _check_gpu_runtime_prereqs(case, caps)
        if rt_skip is not None:
            return _skipped(rt_skip)

    t_compile = time.monotonic()
    artifacts: CompiledArtifacts | None = None
    sub_artifacts: list[CompiledArtifacts] = []
    try:
        if case.sub_cases:
            for sub in case.sub_cases:
                sub_artifacts.append(ensure_compiled(sub, tools, headers, cache_dir, repo_root))
        elif case.extra_kind == "vulkan_signed_playback" and not case.src_inline:
            artifacts = None
        else:
            artifacts = ensure_compiled(case, tools, headers, cache_dir, repo_root)
    except SkipTest as exc:
        return _skipped(str(exc))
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
        hit = (
            artifacts.cache_hit
            if artifacts is not None
            else all(a.cache_hit for a in sub_artifacts)
        )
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
                cache_hit=hit,
            )
        ]

    assert caps is not None
    timeout = timeout_override if timeout_override is not None else case.default_timeout
    results: list[TestResult] = []
    for mode in modes:
        if stop_event.is_set():
            break
        results.append(
            _run_case_mode(
                case,
                mode,
                artifacts,
                caps,
                repo_root,
                host_cpu,
                timeout,
                keep_tmp,
                sub_artifacts=sub_artifacts,
            )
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
        "--port-factory",
        dest="port_factory",
        type=Path,
        default=None,
        help="Path to port-factory executable for sealed Vulkan packaging tests (default: PORT_FACTORY, PORT_TEST_VULKAN_KIT/port-factory, or sibling next to --runner).",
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
        if args.port_factory is not None:
            pf_path = args.port_factory.expanduser().resolve()
            if not pf_path.is_file() or not os.access(pf_path, os.X_OK):
                print(f"error: port-factory binary not found or not executable: {pf_path}", file=sys.stderr)
                return 2
            caps = replace(caps, port_factory=pf_path)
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
    global _ACTIVE_CACHE_DIR
    cache_dir = args.cache_dir.expanduser().resolve()
    cache_dir.mkdir(parents=True, exist_ok=True)
    _ACTIVE_CACHE_DIR = cache_dir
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
