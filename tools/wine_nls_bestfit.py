#!/usr/bin/env python3
# SPDX-License-Identifier: LGPL-2.1-or-later
"""Reproduce the sparse Win32 best-fit aliases from the pinned offline Wine tree.

Run from the repository root. The default is a read-only check. Pass --write
to regenerate the Rust data file. No network or build-time generation is used.

The input layout follows Wine 12.0-rc2 dlls/ntdll/locale_private.h
(init_codepage_table) and tools/make_unicode (dump_msdata_codepage,
dump_binary_sbcs_table and dump_binary_dbcs_table). Copyright 2000 Alexandre
Julliard. The source mappings are Microsoft's Windows Supported Code Page
Data Files as recorded in tools/make_unicode. See LICENSE-LGPL-2.1.
"""

from __future__ import annotations

import argparse
import collections
import hashlib
import itertools
import struct
from pathlib import Path

# Hash the filename, one NUL, and contents of each c_*.nls in filename order.
INPUT_DIGEST = "6aa178d899a63a142a714e8642d0355587eb9d0339700c4f760413baf67c3446"
OUTPUT = Path("crates/win32-rt/src/kernel32/string/bestfit.rs")
HEADER = """// SPDX-License-Identifier: LGPL-2.1-or-later
// Windows legacy-code-page best-fit aliases adapted from Wine 12.0-rc2
// nls/c_*.nls at a2dbe4e6354dfa797077a08d9674ddd274530a98. The source
// mappings come from Microsoft's Windows Supported Code Page Data Files.
// Wine tools/make_unicode (dump_msdata_codepage, dump_binary_sbcs_table,
// dump_binary_dbcs_table), copyright 2000 Alexandre Julliard.
// See LICENSE-LGPL-2.1. No NLS binaries are included or read at runtime.
//
// Generated offline by python3 tools/wine_nls_bestfit.py --write.
// The entries are Unicode-to-Unicode aliases for lossy conversion only.
// Code pages share a group when all its aliases are valid or superseded by
// an exact round trip. Direct encodings always win. No alias is chained.
"""


def read_page(raw: bytes) -> tuple[int, set[int], dict[int, int]]:
    """Return the page number, exact Unicode inputs, and lossy Unicode aliases."""
    words = struct.unpack(f"<{len(raw) // 2}H", raw)
    header, cp, width, default = words[:4]
    wide = header + 1 + words[header]
    reverse = raw[2 * wide:] if width == 1 else words[wide:]
    if width not in (1, 2) or len(reverse) != 65536:
        raise ValueError(f"Unexpected inverse map on CP{cp}")
    single = header + 1
    glyph = single + 256
    rows = glyph + words[glyph] + 2

    exact = set()
    aliases = {}
    for source, code in enumerate(reverse):
        lead, trail = divmod(code, 256)
        if lead:
            target = words[rows + words[rows + lead] + trail]
        else:
            target = words[single + trail]
        if target == source:
            exact.add(source)
        elif code != default:
            # Almost all lossy outputs have a unique round-trip byte value.
            # Mac Japanese substitutes byte ff for U+00ff, though U+2026
            # normally encodes as 8163. codepages.rs treats it separately.
            if reverse[target] != code and (cp, source, code, target) != (10001, 0xff, 0xff, 0x2026):
                raise ValueError(f"Unexpected duplicate encoding on CP{cp} for U+{source:04X}")
            aliases[source] = target
    return cp, exact, aliases


def load(directory: Path) -> tuple[dict[int, set[int]], dict[int, dict[int, int]]]:
    pages = sorted(directory.glob("c_*.nls"))
    digest = hashlib.sha256()
    exact, aliases = {}, {}
    for page in pages:
        raw = page.read_bytes()
        digest.update(page.name.encode("ascii") + b"\0" + raw)
        cp, direct, bestfit = read_page(raw)
        exact[cp] = direct
        aliases[cp] = bestfit
    if digest.hexdigest() != INPUT_DIGEST:
        raise ValueError("Expected the 68 c_*.nls files in the pinned Wine 12.0-rc2 nls directory")
    return exact, aliases


def groups(exact, aliases):
    """Coalesce page lists only where an exact encoding overrides an extra alias."""
    assignments = collections.defaultdict(set)
    for cp, mapping in aliases.items():
        for pair in mapping.items():
            assignments[pair].add(cp)

    # Each Unicode pair requires a minimum set of pages. Additional pages
    # are safe only if they already round-trip that input directly.
    candidates = []
    for pair, required in assignments.items():
        allowed = required | {cp for cp in exact if pair[0] in exact[cp]}
        candidates.append((required, allowed, pair))
    candidates.sort(key=lambda item: (len(item[1] - item[0]), -len(item[0]), item[2]))

    batches = []
    for required, allowed, pair in candidates:
        compatible = [b for b in batches if required <= b[1] and b[0] <= allowed]
        if not compatible:
            batches.append((required, allowed, [pair]))
            continue

        def score(batch):
            return len(batch[0] & required), len(batch[1] & allowed), len(batch[2])

        merged, possible, pairs = max(compatible, key=score)
        merged.update(required)
        possible.intersection_update(allowed)
        pairs.append(pair)

    for required, _, pairs in batches:
        yield tuple(sorted(required)), sorted(pairs)


def split_rows(batches):
    """Represent consecutive Unicode sources as linear runs or target lists."""
    linear, spans, sparse = [], [], []
    for pages, pairs in batches:
        unmatched = []
        for _, run in itertools.groupby(enumerate(pairs), key=lambda item: item[1][0] - item[0]):
            chunk = [pair for _, pair in run]
            first, last = chunk[0][0], chunk[-1][0]
            targets = [value for _, value in chunk]
            if len(chunk) < 6:
                unmatched.extend(chunk)
            elif all(t == targets[0] + i for i, t in enumerate(targets)):
                linear.append((pages, first, last, targets[0]))
            else:
                spans.append((pages, first, targets))
        if unmatched:
            sparse.append((pages, unmatched))
    return linear, spans, sparse


def verify(rows, exact, aliases):
    """Reconstruct and check every alias after both compaction steps."""
    linear, spans, sparse = rows
    recovered = {cp: {} for cp in exact}

    def add(pages, source, target):
        for cp in pages:
            if source in exact[cp]:
                continue
            if source in recovered[cp] or target not in exact[cp]:
                raise ValueError(f"Ambiguous or missing target on CP{cp} for U+{source:04X}")
            recovered[cp][source] = target

    for pages, first, last, target in linear:
        for source in range(first, last + 1):
            add(pages, source, target + source - first)
    for pages, first, targets in spans:
        for source, target in enumerate(targets, first):
            add(pages, source, target)
    for pages, pairs in sparse:
        for source, target in pairs:
            add(pages, source, target)
    if recovered != aliases:
        raise ValueError("Compacted aliases differ from the pinned tables")


def array(items, limit):
    text = ", ".join(items)
    if len(text) <= limit:
        return f"&[{text}]"
    lines = []
    line = ""
    for item in items:
        if len(line) + len(item) + 2 > 116:
            lines.append("        " + line.rstrip())
            line = ""
        line += item + ", "
    return "&[\n" + "\n".join(lines + ["        " + line.rstrip()]) + "\n    ]"


def table(name, shape, entries, description):
    out = ["", "// " + description, "#[rustfmt::skip]", f"pub(super) const {name}: &[{shape}] = &["]
    for pages, fields, values in entries:
        ids = array([str(cp) for cp in pages], 85)
        suffix = ""
        if values:
            limit = 115 - len(ids.rsplit("\n", 1)[-1]) - len(fields) - 6
            suffix = ", " + array(values, limit)
        out.append(f"    ({ids}{fields}{suffix}),")
    return "\n".join(out + ["];\n"])


def render(rows):
    linear, spans, sparse = rows
    output = HEADER
    output += table(
        "LINEAR", "(&[u32], u16, u16, u16)",
        [(p, f", 0x{x:04x}, 0x{y:04x}, 0x{v:04x}", []) for p, x, y, v in sorted(linear, key=lambda r: r[1])],
        "Page IDs, inclusive first and last sources, first target.",
    )
    output += table(
        "SPANS", "(&[u32], u16, &[u16])",
        [(p, f", 0x{x:04x}", [f"0x{v:04x}" for v in vs]) for p, x, vs in sorted(spans, key=lambda r: r[1])],
        "Page IDs, first source, targets for successive source code points.",
    )
    output += table(
        "PAIRS", "(&[u32], &[(u16, u16)])",
        [(p, "", [f"(0x{u:04x}, 0x{v:04x})" for u, v in vs]) for p, vs in sorted(sparse, key=lambda r: (r[1][0], r[0]))],
        "Page IDs, explicit (source, target) Unicode pairs.",
    )
    return output


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--wine", type=Path, default=Path("third_party/wine-12"), help="offline Wine 12.0-rc2 tree")
    parser.add_argument("--output", type=Path, default=OUTPUT)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--check", action="store_true", help="verify the existing file (default)")
    mode.add_argument("--write", action="store_true", help="regenerate the Rust source")
    args = parser.parse_args()
    try:
        exact, aliases = load(args.wine / "nls")
        rows = split_rows(groups(exact, aliases))
        verify(rows, exact, aliases)
        output = render(rows)
        if args.write:
            args.output.write_text(output, encoding="utf-8")
        elif args.output.read_text(encoding="utf-8") != output:
            parser.error("Stale best-fit aliases. Run with --write to regenerate.")
    except (OSError, ValueError, struct.error, IndexError) as exc:
        parser.error(str(exc))
    print(f"{len(exact)} code pages, {sum(map(len, aliases.values()))} verified best-fit aliases")


if __name__ == "__main__":
    main()
