#!/usr/bin/env python3
"""Generate pure-Blood embedded TSV modules for `blood/packages/port-dll-tables/`.

Reads `blood/data/versioned_forwards.tsv` and `db/wine12_exports.tsv`, validates
their tabular structure, and emits deterministic raw-string Blood source files
(`versioned_forwards_data.blood` and `wine12_exports_data.blood`).

Run with `python3 -B` so no `__pycache__/` directory is created.
"""

from __future__ import annotations

import argparse
import os
import re
import sys
from dataclasses import dataclass
from pathlib import Path

FNV1A_64_OFFSET = 0xCBF29CE484222325
FNV1A_64_PRIME = 0x100000001B3
FNV1A_64_MASK = 0xFFFFFFFFFFFFFFFF

# Keep strict for port-dll-tables/ (matches non-win32 rule in scripts/audit_repo_hygiene.sh [10/10]).
FORBIDDEN_ATTRIBUTION_RE = re.compile(
    r"\bLGPL|\bWine\s+project\s+authors\b|\bCodeWeavers\b|\bJulliard\b",
    re.IGNORECASE,
)


@dataclass(frozen=True)
class TableSpec:
    src_rel: str
    out_name: str
    prefix: str
    expected_header: str
    column_label: str


TABLES: tuple[TableSpec, ...] = (
    TableSpec(
        src_rel="blood/data/versioned_forwards.tsv",
        out_name="versioned_forwards_data.blood",
        prefix="VERSIONED_FORWARDS",
        expected_header="dll\tsymbol\tordinal\ttarget_dll\ttarget_key",
        column_label="versioned forward",
    ),
    TableSpec(
        src_rel="db/wine12_exports.tsv",
        out_name="wine12_exports_data.blood",
        prefix="WINE12_EXPORTS",
        expected_header="module\tsymbol\tordinal\troute\ttarget",
        column_label="export supplement",
    ),
)


@dataclass(frozen=True)
class TableStats:
    src_rel: str
    out_rel: str
    byte_len: int
    row_count: int
    dll_count: int
    fnv1a: int


def fnv1a_64(data: bytes) -> int:
    h = FNV1A_64_OFFSET
    for b in data:
        h ^= b
        h = (h * FNV1A_64_PRIME) & FNV1A_64_MASK
    return h


def raw_string_hashes(payload: str) -> str:
    """Return the shortest `#` run (>= 1) so `r<hashes>"<payload>"<hashes>` is unambiguous."""
    count = 1
    while True:
        hashes = "#" * count
        if ('"' + hashes) not in payload:
            return hashes
        count += 1


def load_and_validate(repo_root: Path, spec: TableSpec) -> tuple[str, TableStats]:
    src_path = repo_root / spec.src_rel
    if not src_path.is_file():
        raise RuntimeError(f"missing source TSV: {spec.src_rel}")
    raw = src_path.read_bytes()
    if b"\x00" in raw:
        raise RuntimeError(f"{spec.src_rel}: unexpected NUL byte")
    try:
        text = raw.decode("utf-8")
    except UnicodeDecodeError as exc:
        raise RuntimeError(f"{spec.src_rel}: invalid UTF-8: {exc}") from exc

    if "\r" in text:
        raise RuntimeError(f"{spec.src_rel}: expected LF-only line endings (found CR)")
    if not text.endswith("\n"):
        raise RuntimeError(f"{spec.src_rel}: expected trailing newline")
    if any((b < 0x20 and b not in (0x09, 0x0A)) or b == 0x7F for b in raw):
        raise RuntimeError(f"{spec.src_rel}: unexpected ASCII control character")

    lines = text[:-1].split("\n")
    if not lines or lines[0] != spec.expected_header:
        raise RuntimeError(
            f"{spec.src_rel}: unexpected header {lines[0]!r} (expected {spec.expected_header!r})"
        )

    dlls: set[str] = set()
    rows = lines[1:]
    if not rows:
        raise RuntimeError(f"{spec.src_rel}: contains header only (0 data rows)")

    for idx, line in enumerate(rows, start=2):
        if not line:
            raise RuntimeError(f"{spec.src_rel}:{idx}: empty line")
        cols = line.split("\t")
        if len(cols) != 5 or any(not col for col in cols):
            raise RuntimeError(f"{spec.src_rel}:{idx}: expected 5 non-empty tab-separated columns")
        if FORBIDDEN_ATTRIBUTION_RE.search(line):
            raise RuntimeError(f"{spec.src_rel}:{idx}: line matches hygiene attribution pattern")
        dll = cols[0]
        if dll != dll.lower():
            raise RuntimeError(f"{spec.src_rel}:{idx}: DLL name {dll!r} is not lowercase")
        dlls.add(dll)

    out_rel = f"blood/packages/port-dll-tables/{spec.out_name}"
    stats = TableStats(
        src_rel=spec.src_rel,
        out_rel=out_rel,
        byte_len=len(raw),
        row_count=len(rows),
        dll_count=len(dlls),
        fnv1a=fnv1a_64(raw),
    )
    return text, stats


def render_blood_module(spec: TableSpec, text: str, stats: TableStats) -> bytes:
    hashes = raw_string_hashes(text)
    header_escaped = spec.expected_header.replace("\\", "\\\\").replace('"', '\\"').replace("\t", "\\t")
    lines = [
        "// Generated tabular DLL forward/export metadata index from",
        "// `blood/data/versioned_forwards.tsv` and `db/wine12_exports.tsv` via",
        "// `tools/gen_blood_dll_tables.py`.",
        "// Do not edit by hand; regenerate with `python3 -B tools/gen_blood_dll_tables.py --write`.",
        "namespace port_dll_tables",
        "",
        f"/// Exact TSV header line for `{spec.src_rel}`.",
        f'pub const {spec.prefix}_HEADER: str = "{header_escaped}"',
        f"/// Exact number of {spec.column_label} data rows in `{spec.src_rel}` (excluding header).",
        f"pub const {spec.prefix}_ROW_COUNT: u64 = {stats.row_count}",
        f"/// Exact number of distinct lowercase DLL/module names in `{spec.src_rel}`.",
        f"pub const {spec.prefix}_DLL_COUNT: u64 = {stats.dll_count}",
        f"/// Exact byte length of `{spec.src_rel}` (UTF-8, including header and trailing newline).",
        f"pub const {spec.prefix}_BYTES: u64 = {stats.byte_len}",
        f"/// 64-bit FNV-1a checksum of `{spec.src_rel}`.",
        f"pub const {spec.prefix}_FNV1A: u64 = 0x{stats.fnv1a:016x}",
        "",
        f"priv const {spec.prefix}_TSV: str = r{hashes}\"{text}\"{hashes}",
        "",
    ]
    rendered = "\n".join(lines)
    if FORBIDDEN_ATTRIBUTION_RE.search(rendered):
        raise RuntimeError(f"{stats.out_rel}: generated output matches hygiene attribution pattern")
    return rendered.encode("utf-8")


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument(
        "--write",
        action="store_true",
        help="Write generated `.blood` files into blood/packages/port-dll-tables/ (default)",
    )
    mode.add_argument(
        "--check",
        action="store_true",
        help="Verify generated `.blood` files match the source TSVs byte-for-byte",
    )
    args = parser.parse_args(argv)
    check_only = args.check

    repo_root = Path(__file__).resolve().parent.parent
    out_dir = repo_root / "blood" / "packages" / "port-dll-tables"
    mismatches = 0

    for spec in TABLES:
        text, stats = load_and_validate(repo_root, spec)
        rendered = render_blood_module(spec, text, stats)
        out_path = out_dir / spec.out_name
        if check_only:
            if not out_path.is_file():
                print(
                    f"error: {stats.out_rel} does not exist (run python3 -B tools/gen_blood_dll_tables.py --write)",
                    file=sys.stderr,
                )
                mismatches += 1
                continue
            actual = out_path.read_bytes()
            if actual != rendered:
                print(
                    f"error: {stats.out_rel} is out of date "
                    f"(expected {len(rendered)} bytes, found {len(actual)} bytes; "
                    f"run python3 -B tools/gen_blood_dll_tables.py --write)",
                    file=sys.stderr,
                )
                mismatches += 1
                continue
            print(
                f"ok: {stats.out_rel} "
                f"({stats.row_count} rows, {stats.dll_count} dlls, {stats.byte_len} tsv bytes, "
                f"fnv1a=0x{stats.fnv1a:016x})"
            )
        else:
            out_dir.mkdir(parents=True, exist_ok=True)
            tmp_path = out_path.with_suffix(out_path.suffix + ".tmp")
            tmp_path.write_bytes(rendered)
            os.replace(tmp_path, out_path)
            print(
                f"wrote: {stats.out_rel} "
                f"({stats.row_count} rows, {stats.dll_count} dlls, {stats.byte_len} tsv bytes, "
                f"fnv1a=0x{stats.fnv1a:016x})"
            )

    return 1 if mismatches else 0


if __name__ == "__main__":
    raise SystemExit(main())
