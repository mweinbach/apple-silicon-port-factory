#!/usr/bin/env python3
"""Regenerate the exact Wine 12 stub payloads and reviewed module forwards.

Read the compiled wine_gaps --include-stubs TSV on stdin. Recheck every
input against the pinned public x64 specs. Write the supplement to stdout.
Unknown names and ordinary unimplemented functions never become stubs here.
"""

from __future__ import annotations

import argparse
import csv
from pathlib import Path
import sys

if __package__:
    from .wine_exports import DECLARATION, HEADER, V1_HEADER, ROOT, discover_dlls, parse_spec
else:
    from wine_exports import DECLARATION, HEADER, V1_HEADER, ROOT, discover_dlls, parse_spec

# These modules previously shared an entire export directory. Limit the
# forwards to each requesting module's own public spec. A new API in a donor
# must never become a new public name or fill a reserved alias slot by accident.
PEERS = {
    "cfgmgr32.dll": "setupapi.dll",
    "cryptdll.dll": "advapi32.dll",
    "davclnt.dll": "netapi32.dll",
    "msvcp120_app.dll": "msvcp120.dll",
    "msvcr120_app.dll": "msvcr120.dll",
    "netutils.dll": "netapi32.dll",
    "sechost.dll": "advapi32.dll",
    "sppc.dll": "slc.dll",
    "srvcli.dll": "netapi32.dll",
    "sspicli.dll": "secur32.dll",
    "wkscli.dll": "netapi32.dll",
}
OUTPUT = "module\tsymbol\tordinal\troute\ttarget"
GAPS = "dll\tsymbol\tordinal\twine_kind\tgap\tslot_owner\tspec"
SOURCE = "db/wine12_exports.tsv"
# Rust module identifiers differ from the original PE filenames. Keep
# exception payloads and the audit keyed by the literal Wine DLL name.
PUBLIC_MODULES = {
    "vulkan_1.dll": "vulkan-1.dll",
    "windows_networking.dll": "windows.networking.dll",
    "windows_storage.dll": "windows.storage.dll",
}


def declarations(wine: Path):
    result = {}
    for dll in discover_dlls(wine):
        spec = wine / "dlls" / dll[:-4] / f"{dll[:-4]}.spec"
        for entry in parse_spec(spec.read_text(encoding="utf-8"), spec).values():
            if entry.visibility == "public":
                result[dll, entry.name or f"#{entry.ordinal}"] = entry
    return result


def read_gaps(stream, public):
    rows = csv.DictReader(stream, delimiter="\t")
    if rows.fieldnames != GAPS.split("\t"):
        raise ValueError("expected wine_gaps --include-stubs output")
    result = set()
    for row in rows:
        number, symbol = row["ordinal"], row["symbol"]
        key = row["dll"], symbol if symbol != "-" else f"#{number}"
        entry = public.get(key)
        expected = "missing-ordinal" if symbol == "-" else "unresolved-name"
        if (None in row or row["gap"] not in (expected, "wine-stub")
                or not entry or entry.visibility != "public"
                or (entry.name or "-") != symbol
                or entry.spec != row["spec"] or entry.kind != row["wine_kind"]
                or str(entry.ordinal or "@") != number or key in result
                or row["slot_owner"] not in ("-", key[1])):
            raise ValueError(f"stale, duplicate or conflicting declaration: {row}")
        result.add(key)
    return result


def providers(stream):
    rows = csv.DictReader(stream, delimiter="\t")
    if rows.fieldnames not in (HEADER.split("\t"), V1_HEADER.split("\t")):
        raise ValueError("invalid Win32 catalog")
    native = set()
    for row in rows:
        provider = row.get("provider") if "provider" in row else (
            "wine12" if row.get("source_file") == SOURCE else "builtin" if row.get("source_file") else None)
        if (None in row or provider not in {"wine12", "builtin"} or not row["dll"] or not row["symbol"]
                or row["impl_kind"] not in {"real", "partial", "stub", "failing"}):
            raise ValueError(f"invalid Win32 catalog row: {row}")
        if provider != "wine12":
            native.add((PUBLIC_MODULES.get(row["dll"], row["dll"]), row["symbol"]))
    return native


def generate(public, gaps, native):
    """Return sorted public declarations with exact release provenance."""
    yield OUTPUT
    for (dll, key), entry in sorted(public.items()):
        identity = dll, key
        if identity in native:
            continue
        _, convention, flags, original, _, target = DECLARATION.fullmatch(entry.spec).groups()
        peer = PEERS.get(dll)
        if peer and (peer, key) in native:
            route, payload = peer, "="
        elif convention == "stub" and identity in gaps:
            route = "syscall" if any(f.split("=")[0] == "-syscall" for f in flags.split()) else "stub"
            payload = "=" if entry.name else "-" if original == "@" else original
        elif (key == "D3DX10GetDriverLevel" and dll in
              {"d3dx10_33.dll", "d3dx10_34.dll", "d3dx10_35.dll", "d3dx10_36.dll"}
              and entry.kind == "forwarder" and target == "d3dx10_37." + key):
            # This retired entry disappears after v37. Forward to precisely
            # the provider indicated, including its exception when unavailable.
            route, payload = "d3dx10_37.dll", "="
        elif dll == "sfc.dll" and not entry.name and entry.kind == "forwarder":
            # SFC forwards anonymous slots to named SFC_OS functions. Keep
            # their identity even when the destination itself is a stub.
            module, payload = target.split(".", 1)
            if module != "sfc_os":
                raise ValueError(f"unexpected SFC target {target}")
            route = module + ".dll"
        else:
            continue
        yield "\t".join((dll, key, str(entry.ordinal or "-"), route, payload))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--wine", type=Path, default=ROOT / "third_party/wine-12")
    parser.add_argument("--catalog", type=Path, default=ROOT / "db/win32_apis.tsv")
    args = parser.parse_args()
    public = declarations(args.wine)
    gaps = read_gaps(sys.stdin, public)
    with args.catalog.open(encoding="utf-8") as stream:
        native = providers(stream)
    print("\n".join(generate(public, gaps, native)))


if __name__ == "__main__":
    main()
