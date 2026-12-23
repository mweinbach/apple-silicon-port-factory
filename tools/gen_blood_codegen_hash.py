#!/usr/bin/env python3
"""Generate or verify the deterministic SHA-256 digest of Blood AOT codegen sources.

Walks all non-test `.blood` files under:
  - blood/packages/a64-encode
  - blood/packages/x86-cpu
  - blood/packages/x86-ir
  - blood/packages/x86-jit
  - blood/packages/x86-jit-ext
  - blood/packages/x86-aot-cache
  - blood/packages/aot-format
  - blood/packages/factory-bundle/static_aot.blood

Excludes any `*_tests.blood` file, any `.blood/` store directory, and the
generated output file itself (`blood/packages/x86-aot-cache/codegen_digest.blood`
plus the active `--out` target). Computes a domain-separated, length-prefixed
SHA-256 over sorted POSIX repo-relative paths and raw file contents, taking the
first 16 bytes as two little-endian `u64` values (`LO`, `HI`) alongside the
exact file count.

Run with `python3 -B` so no `__pycache__/` directory is created.
"""

from __future__ import annotations

import argparse
import hashlib
import os
import struct
import sys
from pathlib import Path

DOMAIN = b"aspf-blood-codegen-digest-v1\x00"

CODEGEN_DIRS: tuple[str, ...] = (
    "blood/packages/a64-encode",
    "blood/packages/x86-cpu",
    "blood/packages/x86-ir",
    "blood/packages/x86-jit",
    "blood/packages/x86-jit-ext",
    "blood/packages/x86-aot-cache",
    "blood/packages/aot-format",
)

CODEGEN_FILES: tuple[str, ...] = (
    "blood/packages/factory-bundle/static_aot.blood",
)

DEFAULT_OUT_REL = "blood/packages/x86-aot-cache/codegen_digest.blood"


def collect_codegen_files(repo_root: Path, out_path: Path) -> list[tuple[str, Path]]:
    """Return sorted `(posix_rel_path, abs_path)` pairs for all codegen sources."""
    root_resolved = repo_root.resolve()
    out_resolved = out_path.resolve()
    default_out_resolved = (root_resolved / DEFAULT_OUT_REL).resolve()
    found: dict[str, Path] = {}

    def maybe_add(candidate: Path) -> None:
        if candidate.is_symlink():
            raise RuntimeError(f"refusing to hash symlink: {candidate}")
        if not candidate.is_file():
            raise RuntimeError(f"expected regular file: {candidate}")
        name = candidate.name
        if not name.endswith(".blood") or name.endswith("_tests.blood"):
            return
        cand_resolved = candidate.resolve()
        if cand_resolved == out_resolved or cand_resolved == default_out_resolved:
            return
        rel = cand_resolved.relative_to(root_resolved).as_posix()
        if rel == DEFAULT_OUT_REL:
            return
        found[rel] = cand_resolved

    for rel_dir in CODEGEN_DIRS:
        dir_path = root_resolved / rel_dir
        if dir_path.is_symlink():
            raise RuntimeError(f"refusing to walk symlink directory: {rel_dir}")
        if not dir_path.is_dir():
            raise RuntimeError(f"missing codegen package directory: {rel_dir}")
        for walk_root, dirs, files in os.walk(dir_path):
            dirs[:] = sorted(d for d in dirs if d != ".blood")
            walk_path = Path(walk_root)
            for fname in sorted(files):
                if not fname.endswith(".blood") or fname.endswith("_tests.blood"):
                    continue
                maybe_add(walk_path / fname)

    for rel_file in CODEGEN_FILES:
        file_path = root_resolved / rel_file
        if file_path.is_symlink():
            raise RuntimeError(f"refusing to hash symlink: {rel_file}")
        if not file_path.is_file():
            raise RuntimeError(f"missing codegen source file: {rel_file}")
        maybe_add(file_path)

    return sorted(found.items(), key=lambda item: item[0].encode("utf-8"))


def compute_digest(files: list[tuple[str, Path]]) -> tuple[int, int, int]:
    """Return `(lo, hi, file_count)` from domain-separated SHA-256 of sorted files."""
    hasher = hashlib.sha256()
    hasher.update(DOMAIN)
    hasher.update(struct.pack("<Q", len(files)))
    for rel, abs_path in files:
        rel_bytes = rel.encode("utf-8")
        data = abs_path.read_bytes()
        hasher.update(struct.pack("<Q", len(rel_bytes)))
        hasher.update(rel_bytes)
        hasher.update(struct.pack("<Q", len(data)))
        hasher.update(data)
    digest = hasher.digest()
    lo, hi = struct.unpack_from("<QQ", digest, 0)
    return lo, hi, len(files)


def render_blood_module(lo: int, hi: int, file_count: int) -> bytes:
    """Render deterministic Blood source matching `namespace x86_aot_cache`."""
    lines = [
        "/// Auto-generated deterministic digest of Blood AOT codegen sources.",
        "/// Do not edit manually; regenerate with:",
        "///   python3 -B tools/gen_blood_codegen_hash.py --write",
        "namespace x86_aot_cache",
        "",
        "/// Low 64 bits (little-endian bytes 0..8) of the domain-separated SHA-256 digest",
        "/// over all non-test Blood AOT codegen source files (sorted POSIX relative paths).",
        f"pub const CODEGEN_SOURCE_DIGEST_LO: u64 = 0x{lo:016x}",
        "",
        "/// High 64 bits (little-endian bytes 8..16) of the domain-separated SHA-256 digest",
        "/// over all non-test Blood AOT codegen source files (sorted POSIX relative paths).",
        f"pub const CODEGEN_SOURCE_DIGEST_HI: u64 = 0x{hi:016x}",
        "",
        "/// Exact count of non-test `.blood` files hashed into `CODEGEN_SOURCE_DIGEST_{LO,HI}`.",
        f"pub const CODEGEN_SOURCE_FILE_COUNT: u64 = {file_count}",
        "",
    ]
    return "\n".join(lines).encode("utf-8")


def write_atomic(out_path: Path, payload: bytes) -> None:
    """Atomically write `payload` to `out_path` via a sibling `.tmp` file."""
    out_path.parent.mkdir(parents=True, exist_ok=True)
    tmp_path = out_path.with_name(f"{out_path.name}.tmp-{os.getpid()}")
    try:
        tmp_path.write_bytes(payload)
        os.replace(tmp_path, out_path)
    except BaseException:
        try:
            tmp_path.unlink()
        except OSError:
            pass
        raise


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument(
        "--write",
        action="store_true",
        help=f"Write generated Blood digest module (default: {DEFAULT_OUT_REL})",
    )
    mode.add_argument(
        "--check",
        action="store_true",
        help=f"Verify generated Blood digest module is up to date (default: {DEFAULT_OUT_REL})",
    )
    parser.add_argument(
        "--out",
        type=Path,
        default=None,
        help=f"Override output/check file path (default: <repo-root>/{DEFAULT_OUT_REL})",
    )
    parser.add_argument(
        "--repo-root",
        type=Path,
        default=None,
        help="Override repository root directory (default: parent of tools/)",
    )
    args = parser.parse_args(argv)

    repo_root = (
        args.repo_root.resolve()
        if args.repo_root is not None
        else Path(__file__).resolve().parent.parent
    )
    out_path = args.out if args.out is not None else (repo_root / DEFAULT_OUT_REL)

    files = collect_codegen_files(repo_root, out_path)
    lo, hi, count = compute_digest(files)
    rendered = render_blood_module(lo, hi, count)

    if args.check:
        if not out_path.is_file():
            print(
                f"error: {out_path} does not exist "
                "(run python3 -B tools/gen_blood_codegen_hash.py --write)",
                file=sys.stderr,
            )
            return 1
        actual = out_path.read_bytes()
        if actual != rendered:
            print(
                f"error: {out_path} is out of date "
                f"(expected lo=0x{lo:016x} hi=0x{hi:016x} files={count}; "
                "run python3 -B tools/gen_blood_codegen_hash.py --write)",
                file=sys.stderr,
            )
            return 1
        print(f"ok: {out_path} (lo=0x{lo:016x}, hi=0x{hi:016x}, files={count})")
        return 0

    write_atomic(out_path, rendered)
    print(f"wrote: {out_path} (lo=0x{lo:016x}, hi=0x{hi:016x}, files={count})")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
