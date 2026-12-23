#!/usr/bin/env python3
"""Generate `codebooks.blood` from a user-supplied vgmstream `vorbis_codebooks_wwise.h`.

Matches the parsing contract of `crates/wwise-audio/build.rs`:
- Reads `static const uint8_t <name>[] = { ... };` byte arrays.
- Reads `vcb_info_t vcb_list_standard[] = { ... };` and
  `vcb_info_t vcb_list_aotuv603[] = { ... };` index lists of `{id, size, name}` entries.
- Verifies every referenced array exists and its byte length matches `size`.
- Emits `codebooks.blood` with deduplicated static byte storage and lookup helpers,
  never committing third-party codebook bytes into git.

Usage:
  python3 -B gen_codebooks.py [--input PATH] [--output PATH] [--allow-missing | --empty]
"""

from __future__ import annotations

import argparse
from pathlib import Path
import re
import sys

SCRIPT_DIR = Path(__file__).resolve().parent
DEFAULT_OUTPUT = SCRIPT_DIR / "codebooks.blood"
DEFAULT_INPUT = (
    SCRIPT_DIR.parent.parent.parent
    / "third_party"
    / "vgmstream"
    / "src"
    / "coding"
    / "libs"
    / "vorbis_codebooks_wwise.h"
)

EMPTY_STUB = """\
namespace wwise_vorbis.codebooks

// Default empty stub for the optional Wwise Vorbis packed-codebook tables.
//
// The third-party packed codebook bytes (from vgmstream's
// `src/coding/libs/vorbis_codebooks_wwise.h`, matching `crates/wwise-audio/build.rs`)
// are intentionally never committed to this repository. When `AVAILABLE` is `false`,
// Wwise Vorbis decoding returns `CodecError.CodebooksUnavailable` instead of faking
// silence or success.
//
// To populate this file locally from a user-supplied checkout (after running
// `./scripts/third_party.sh vgmstream`), run:
//   python3 -B blood/packages/wwise-vorbis/gen_codebooks.py

/// `true` when packed Wwise Vorbis codebook tables have been generated into this module.
pub const AVAILABLE: bool = false

/// Look up a packed codebook by 10-bit ID in the standard Wwise codebook library.
pub fn lookup_standard(id: u32) -> Option<Vec<u8>> {
    let _ = id
    .None
}

/// Look up a packed codebook by 10-bit ID in the aoTuV 6.03 Wwise codebook library.
pub fn lookup_aotuv603(id: u32) -> Option<Vec<u8>> {
    let _ = id
    .None
}
"""

_COMMENT_RE = re.compile(r"//[^\n]*|/\*.*?\*/", re.DOTALL)
_ARRAY_RE = re.compile(
    r"static\s+const\s+uint8_t\s+([A-Za-z_][A-Za-z0-9_]*)\s*\[\s*\d*\s*\]\s*=\s*\{([^}]*)\}\s*;",
    re.DOTALL,
)
_ENTRY_RE = re.compile(
    r"\{\s*(0[xX][0-9A-Fa-f]+|\d+)\s*,\s*(0[xX][0-9A-Fa-f]+|\d+)\s*,\s*([A-Za-z_][A-Za-z0-9_]*)\s*\}"
)


def _strip_comments(src: str) -> str:
    return _COMMENT_RE.sub("", src)


def _parse_int_hex_or_dec(token: str) -> int:
    token = token.strip()
    if token.lower().startswith("0x"):
        return int(token, 16)
    return int(token, 10)


def parse_header(src: str) -> tuple[dict[str, bytes], list[tuple[int, int, str]], list[tuple[int, int, str]]]:
    clean = _strip_comments(src)

    arrays: dict[str, bytes] = {}
    for m in _ARRAY_RE.finditer(clean):
        name = m.group(1)
        body = m.group(2)
        vals = bytearray()
        for tok in body.split(","):
            t = tok.strip()
            if not t:
                continue
            b = _parse_int_hex_or_dec(t)
            if not (0 <= b <= 0xFF):
                raise ValueError(f"array {name!r}: byte value out of range: {t!r}")
            vals.append(b)
        arrays[name] = bytes(vals)

    def parse_list(list_name: str) -> list[tuple[int, int, str]]:
        pat = re.compile(
            rf"vcb_info_t\s+{re.escape(list_name)}\s*\[\s*\d*\s*\]\s*=\s*\{{(.*?)\}}\s*;",
            re.DOTALL,
        )
        m = pat.search(clean)
        if m is None:
            raise ValueError(f"{list_name} not found in header")
        entries: list[tuple[int, int, str]] = []
        for em in _ENTRY_RE.finditer(m.group(1)):
            cb_id = _parse_int_hex_or_dec(em.group(1))
            size = _parse_int_hex_or_dec(em.group(2))
            name = em.group(3)
            entries.append((cb_id, size, name))
        return entries

    standard = parse_list("vcb_list_standard")
    aotuv603 = parse_list("vcb_list_aotuv603")
    return arrays, standard, aotuv603


def render_blood(
    arrays: dict[str, bytes],
    standard: list[tuple[int, int, str]],
    aotuv603: list[tuple[int, int, str]],
) -> str:
    blob = bytearray()
    spans: dict[str, tuple[int, int]] = {}

    for entries in (standard, aotuv603):
        for _cb_id, size, name in entries:
            if name not in arrays:
                raise ValueError(f"missing byte array {name!r}")
            data = arrays[name]
            if len(data) != size:
                raise ValueError(f"size mismatch for {name!r}: {len(data)} != {size}")
            if name not in spans:
                off = len(blob)
                blob.extend(data)
                spans[name] = (off, len(data))

    # Preserve first-match semantics per ID while allowing compact lookup.
    def resolve_index(entries: list[tuple[int, int, str]]) -> list[tuple[int, int, int]]:
        seen: set[int] = set()
        out: list[tuple[int, int, int]] = []
        for cb_id, _size, name in entries:
            if cb_id in seen:
                continue
            seen.add(cb_id)
            off, length = spans[name]
            out.append((cb_id, off, length))
        return out

    std_idx = resolve_index(standard)
    ao_idx = resolve_index(aotuv603)

    lines: list[str] = [
        "namespace wwise_vorbis.codebooks",
        "",
        "// GENERATED FILE — DO NOT COMMIT.",
        "// Generated from a local `vorbis_codebooks_wwise.h` by `gen_codebooks.py`.",
        "// To restore the clean empty stub: `python3 -B gen_codebooks.py --empty`.",
        "",
        "/// `true` when packed Wwise Vorbis codebook tables have been generated into this module.",
        "pub const AVAILABLE: bool = true",
        "",
        f"priv const BLOB: [u8; {len(blob)}] = [",
    ]
    for i in range(0, len(blob), 16):
        chunk = ", ".join(f"0x{b:02x}u8" for b in blob[i : i + 16])
        lines.append(f"    {chunk},")
    lines.append("]")
    lines.append("")

    def emit_index(const_name: str, items: list[tuple[int, int, int]]) -> None:
        lines.append(f"priv const {const_name}: [(u32, u32, u32); {len(items)}] = [")
        for cb_id, off, length in items:
            lines.append(f"    (0x{cb_id:04x}u32, {off}u32, {length}u32),")
        lines.append("]")
        lines.append("")

    emit_index("STANDARD_INDEX", std_idx)
    emit_index("AOTUV603_INDEX", ao_idx)

    lines.extend(
        [
            "priv fn lookup_in(index: [(u32, u32, u32)], id: u32) -> Option<Vec<u8>> {",
            "    for i in 0u64..index.len() {",
            "        let entry = index[i]",
            "        if entry.0 == id {",
            "            let off = entry.1.to_u64()",
            "            let len = entry.2.to_u64()",
            "            let out: Vec<u8> = Vec.with_capacity(len)",
            "            out.push_bytes(BLOB[off..off + len])",
            "            return .Some(move out)",
            "        }",
            "    }",
            "    .None",
            "}",
            "",
            "/// Look up a packed codebook by 10-bit ID in the standard Wwise codebook library.",
            "pub fn lookup_standard(id: u32) -> Option<Vec<u8>> {",
            "    lookup_in(STANDARD_INDEX, id)",
            "}",
            "",
            "/// Look up a packed codebook by 10-bit ID in the aoTuV 6.03 Wwise codebook library.",
            "pub fn lookup_aotuv603(id: u32) -> Option<Vec<u8>> {",
            "    lookup_in(AOTUV603_INDEX, id)",
            "}",
            "",
        ]
    )
    return "\n".join(lines)


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(
        description="Generate codebooks.blood from vgmstream's vorbis_codebooks_wwise.h."
    )
    parser.add_argument(
        "--input",
        type=Path,
        default=DEFAULT_INPUT,
        help="Path to vorbis_codebooks_wwise.h (default: repo third_party/vgmstream checkout).",
    )
    parser.add_argument(
        "--output",
        type=Path,
        default=DEFAULT_OUTPUT,
        help="Output .blood file path (default: codebooks.blood beside this script).",
    )
    parser.add_argument(
        "--empty",
        action="store_true",
        help="Write the empty AVAILABLE = false stub without reading an input header.",
    )
    parser.add_argument(
        "--allow-missing",
        action="store_true",
        help="If --input does not exist, emit the empty stub instead of exiting with an error.",
    )
    args = parser.parse_args(argv)

    if args.empty:
        args.output.write_text(EMPTY_STUB, encoding="utf-8")
        return 0

    if not args.input.is_file():
        if args.allow_missing:
            print(
                "gen_codebooks.py: input header not found; writing empty stub "
                "(run ./scripts/third_party.sh vgmstream to fetch codebooks)",
                file=sys.stderr,
            )
            args.output.write_text(EMPTY_STUB, encoding="utf-8")
            return 0
        print(
            "gen_codebooks.py: input header not found: "
            f"{args.input} (run ./scripts/third_party.sh vgmstream, pass --input, or use --empty)",
            file=sys.stderr,
        )
        return 1

    src = args.input.read_text(encoding="utf-8", errors="replace")
    try:
        arrays, standard, aotuv603 = parse_header(src)
        rendered = render_blood(arrays, standard, aotuv603)
    except ValueError as exc:
        print(f"gen_codebooks.py: parse error: {exc}", file=sys.stderr)
        return 1

    args.output.write_text(rendered, encoding="utf-8")
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
