#!/usr/bin/env python3
"""Validate (and canonicalize) ``blood/data/versioned_forwards.tsv``.

``blood/data/versioned_forwards.tsv`` is the canonical table of pure versioned
DLL forwarders (originally extracted from the Rust ``win32-rt`` wrapper modules,
now archived on ``legacy-rust``). This script does not read ``crates/``; instead
it validates schema, sorting, uniqueness, acyclicity, and cross-references every
row against:

- ``db/win32_apis.tsv`` (both source and target exports must exist)
- ``db/wine12_exports.tsv`` (no duplicate forwards already handled there)
- ``blood/packages/port-manifest/{crt_forwards,crt_forwards_data}.blood``
- ``blood/packages/port-manifest/{d3dx_forwards,d3dx_forwards_data}.blood``

Run with ``python3 -B`` so no ``__pycache__/`` directory is created.
"""

from __future__ import annotations

import argparse
import os
import re
import sys
from pathlib import Path

HEADER = "dll\tsymbol\tordinal\ttarget_dll\ttarget_key"

# Versioned forwarder DLLs (excluding canonical primary implementations such as
# vcomp140, msvcp140, d3dx9_43, d3dx10_43, d3dx11_43, d3dcompiler_47, xinput1_4,
# and xaudio2_9redist).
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
    "msvcp120_app",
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


def _extract_blood_raw_tsv(src: str, const_name: str, path: Path) -> list[str]:
    m = re.search(rf'priv\s+const\s+{re.escape(const_name)}\s*:\s*str\s*=\s*r#"(.*?)"#', src, re.S)
    if not m:
        raise RuntimeError(f"could not locate raw string constant {const_name} in {path}")
    return [line for line in m.group(1).splitlines() if line]


def _extract_blood_u64(src: str, const_name: str, path: Path) -> int:
    m = re.search(rf"pub\s+const\s+{re.escape(const_name)}\s*:\s*u64\s*=\s*(\d+)", src)
    if not m:
        raise RuntimeError(f"could not locate count constant {const_name} in {path}")
    return int(m.group(1))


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


def load_crt_forwards(manifest_dir: Path) -> dict[tuple[str, str], str]:
    """Load CRT forward tables from ``blood/packages/port-manifest/crt_forwards*.blood``."""
    logic_path = manifest_dir / "crt_forwards.blood"
    data_path = manifest_dir / "crt_forwards_data.blood"
    logic_src = logic_path.read_text(encoding="utf-8")
    data_src = data_path.read_text(encoding="utf-8")

    m_target = re.search(r'pub\s+const\s+TARGET\s*:\s*str\s*=\s*"([^"]+)"', logic_src)
    if not m_target:
        raise RuntimeError(f"could not locate TARGET constant in {logic_path}")
    shared_target = m_target.group(1).lower()

    bit_to_dll: list[tuple[int, str]] = []
    for dll_str, mask_str in re.findall(r'"(msvcr\d+\.dll)"\s*=>\s*(0b[01_]+|\d+)', logic_src):
        bit_to_dll.append((int(mask_str.replace("_", ""), 0), dll_str.lower()))
    if not bit_to_dll:
        raise RuntimeError(f"could not locate version_bit table in {logic_path}")

    compat_lines = _extract_blood_raw_tsv(data_src, "MSVCRT_COMPAT_TSV", data_path)
    compat_count = _extract_blood_u64(data_src, "MSVCRT_COMPAT_COUNT", data_path)
    if len(compat_lines) != compat_count:
        raise RuntimeError(
            f"{data_path}: MSVCRT_COMPAT_COUNT={compat_count} does not match {len(compat_lines)} rows"
        )

    shared_lines = _extract_blood_raw_tsv(data_src, "SHARED_TSV", data_path)
    shared_count = _extract_blood_u64(data_src, "SHARED_COUNT", data_path)
    if len(shared_lines) != shared_count:
        raise RuntimeError(
            f"{data_path}: SHARED_COUNT={shared_count} does not match {len(shared_lines)} rows"
        )

    out: dict[tuple[str, str], str] = {}
    for sym in compat_lines:
        out[("msvcrt.dll", sym)] = "ucrtbase.dll"
    for line in shared_lines:
        sym, mask_str = line.split("\t", 1)
        mask = int(mask_str)
        for bit, dll in bit_to_dll:
            if mask & bit:
                out[(dll, sym)] = shared_target
    return out


def load_d3dx_forwards(manifest_dir: Path) -> dict[tuple[str, str], str]:
    """Load D3DX forward tables from ``blood/packages/port-manifest/d3dx_forwards*.blood``."""
    logic_path = manifest_dir / "d3dx_forwards.blood"
    data_path = manifest_dir / "d3dx_forwards_data.blood"
    logic_src = logic_path.read_text(encoding="utf-8")
    data_src = data_path.read_text(encoding="utf-8")

    if "D3DX9_TSV" not in logic_src or "D3DX10_TSV" not in logic_src or "D3DX11_TSV" not in logic_src:
        raise RuntimeError(f"expected D3DX9_TSV/D3DX10_TSV/D3DX11_TSV references in {logic_path}")

    out: dict[tuple[str, str], str] = {}
    specs = (
        ("D3DX9", "d3dx9", range(24, 43), "d3dx9_43.dll"),
        ("D3DX10", "d3dx10", range(33, 43), "d3dx10_43.dll"),
        ("D3DX11", "d3dx11", (42,), "d3dx11_43.dll"),
    )
    for const_prefix, family, versions, target in specs:
        lines = _extract_blood_raw_tsv(data_src, f"{const_prefix}_TSV", data_path)
        count = _extract_blood_u64(data_src, f"{const_prefix}_COUNT", data_path)
        if len(lines) != count:
            raise RuntimeError(
                f"{data_path}: {const_prefix}_COUNT={count} does not match {len(lines)} rows"
            )
        for line in lines:
            sym, first_str = line.split("\t", 1)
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


def validate_and_load_rows(
    repo_root: Path, tsv_path: Path
) -> tuple[list[tuple[str, str, str, str, str]], dict[str, int]]:
    """Parse and validate ``versioned_forwards.tsv`` against Blood/DB catalogs."""
    if not tsv_path.is_file():
        raise RuntimeError(
            f"{tsv_path} does not exist (canonical table; original Rust extraction is archived on legacy-rust)"
        )

    raw_text = tsv_path.read_text(encoding="utf-8", newline="")
    lines = raw_text.splitlines()
    if not lines or lines[0] != HEADER:
        got = lines[0] if lines else "<empty>"
        raise RuntimeError(f"unexpected header in {tsv_path}: {got!r} (expected {HEADER!r})")

    manifest_dir = repo_root / "blood" / "packages" / "port-manifest"
    win32_apis = load_win32_apis(repo_root / "db" / "win32_apis.tsv")
    wine12_forwards = load_wine12_forwards(repo_root / "db" / "wine12_exports.tsv")
    crt_forwards = load_crt_forwards(manifest_dir)
    d3dx_forwards = load_d3dx_forwards(manifest_dir)
    manifest_forwards = {**crt_forwards, **d3dx_forwards}

    rows: list[tuple[str, str, str, str, str]] = []
    seen_pairs: set[tuple[str, str]] = set()
    fwd_edges: dict[tuple[str, str], tuple[str, str]] = {}
    with_ordinal = 0
    renamed = 0
    errors: list[str] = []

    for line_no, line in enumerate(lines[1:], 2):
        cols = line.split("\t")
        if len(cols) != 5:
            errors.append(f"{tsv_path}:{line_no}: expected 5 columns, got {len(cols)}")
            continue
        dll, sym, ord_str, target_dll, target_key = cols
        if not dll or not sym or not ord_str or not target_dll or not target_key:
            errors.append(f"{tsv_path}:{line_no}: empty field in row {line!r}")
            continue
        if dll != dll.lower():
            errors.append(f"{tsv_path}:{line_no}: source dll must be lowercase: {dll!r}")
        if target_dll != target_dll.lower():
            errors.append(f"{tsv_path}:{line_no}: target dll must be lowercase: {target_dll!r}")
        if dll not in VERSIONED_DLLS:
            errors.append(f"{tsv_path}:{line_no}: source dll {dll!r} is not in VERSIONED_DLLS")
        if dll == target_dll:
            errors.append(f"{tsv_path}:{line_no}: self-forwarding row for {dll}!{sym}")
        if ord_str != "-" and not (ord_str.isdigit() and 1 <= int(ord_str) <= 65535):
            errors.append(f"{tsv_path}:{line_no}: invalid ordinal {ord_str!r} for {dll}!{sym}")

        if target_key == sym:
            target_key = "="
        resolved_target = sym if target_key == "=" else target_key

        if (dll, sym) not in win32_apis:
            errors.append(f"{tsv_path}:{line_no}: source missing from db/win32_apis.tsv: {dll}!{sym}")
        if (target_dll, resolved_target) not in win32_apis:
            errors.append(
                f"{tsv_path}:{line_no}: target missing from db/win32_apis.tsv: "
                f"{dll}!{sym} -> {target_dll}!{resolved_target}"
            )
        if (dll, sym) in wine12_forwards:
            errors.append(
                f"{tsv_path}:{line_no}: duplicate of db/wine12_exports.tsv forward: {dll}!{sym}"
            )
        if ord_str == "-" and target_key == "=" and manifest_forwards.get((dll, sym)) == target_dll:
            errors.append(
                f"{tsv_path}:{line_no}: duplicate of port-manifest forward: {dll}!{sym} -> {target_dll}"
            )
        if (dll, sym) in seen_pairs:
            errors.append(f"{tsv_path}:{line_no}: duplicate row for {dll}!{sym}")
            continue
        seen_pairs.add((dll, sym))

        if ord_str != "-":
            with_ordinal += 1
        if target_key != "=":
            renamed += 1
        fwd_edges[(dll, sym)] = (target_dll, resolved_target)
        rows.append((dll, sym, ord_str, target_dll, target_key))

    if errors:
        preview = "\n".join(errors[:25])
        suffix = f"\n... ({len(errors) - 25} more)" if len(errors) > 25 else ""
        raise RuntimeError(f"validation failed with {len(errors)} error(s):\n{preview}{suffix}")

    if not rows:
        raise RuntimeError(f"{tsv_path} contains zero forwarder rows")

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

    rows.sort()
    stats = {
        "emitted": len(rows),
        "with_ordinal": with_ordinal,
        "renamed": renamed,
        "max_hops": max_hops,
        "wine12_forwards": len(wine12_forwards),
        "manifest_forwards": len(manifest_forwards),
    }
    return rows, stats


def render_tsv(rows: list[tuple[str, str, str, str, str]]) -> str:
    lines = [HEADER]
    lines.extend("\t".join(row) for row in rows)
    return "\n".join(lines) + "\n"


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument(
        "--write",
        action="store_true",
        help="Validate and rewrite blood/data/versioned_forwards.tsv in canonical sorted LF form",
    )
    mode.add_argument(
        "--check",
        action="store_true",
        help="Validate blood/data/versioned_forwards.tsv against db/ and port-manifest Blood tables",
    )
    parser.add_argument("--stats", action="store_true", help="Print validation summary statistics")
    parser.add_argument(
        "--output",
        type=Path,
        default=None,
        help="Override TSV path (default: blood/data/versioned_forwards.tsv)",
    )
    args = parser.parse_args(argv)

    repo_root = Path(__file__).resolve().parent.parent
    out_path = (
        args.output if args.output is not None else repo_root / "blood" / "data" / "versioned_forwards.tsv"
    )

    try:
        rows, stats = validate_and_load_rows(repo_root, out_path)
    except RuntimeError as exc:
        print(f"error: {exc}", file=sys.stderr)
        return 1

    rendered_bytes = render_tsv(rows).encode("utf-8")

    if args.write:
        tmp_path = out_path.with_suffix(out_path.suffix + ".tmp")
        tmp_path.write_bytes(rendered_bytes)
        os.replace(tmp_path, out_path)
        print(
            f"wrote {out_path} ({stats['emitted']} rows, {len(rendered_bytes)} bytes, "
            f"max_hops={stats['max_hops']})"
        )
    else:
        actual = out_path.read_bytes()
        if actual != rendered_bytes:
            print(
                f"error: {out_path} is not in canonical sorted/LF form "
                f"(expected {stats['emitted']} rows / {len(rendered_bytes)} bytes, "
                f"found {len(actual)} bytes); run with --write",
                file=sys.stderr,
            )
            return 1
        print(
            f"ok: {out_path} ({stats['emitted']} rows, {len(rendered_bytes)} bytes, "
            f"max_hops={stats['max_hops']})"
        )

    if args.stats:
        for k, v in sorted(stats.items()):
            print(f"  {k}: {v}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
