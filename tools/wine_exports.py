#!/usr/bin/env python3
"""Audit selected Wine x86_64 DLL declarations against the Win32 source catalog.

  python3 tools/wine_exports.py xinput1_4 ws2_32.dll
  python3 tools/wine_exports.py --summary kernel32 ntdll
  python3 tools/wine_exports.py --check-bound-ordinals
  python3 tools/wine_exports.py --all-dlls
  python3 tools/wine_exports.py --ordinal-limits
  python3 tools/wine_exports.py --since wine-11.23 fwpuclnt gdiplus vcomp140

TSV output covers single-line declarations in dlls/NAME/NAME.spec, including
-private exports. Explicit DLLs and the default catalog check use declaration
flags only. Discovery additionally filters Makefile.in by MODULE and ENABLE_ARCHS.
A local-alias uses a differently named handler. Names are case-sensitive.
No API-set, DLL, local handler or forwarder substitution. Wine 'function' and
catalog 'real' are source labels. Neither verifies an ABI, data layout, built
PE, forward target, runtime resolution or behavior.

An @ ordinal is assigned at build time and is never guessed. For -noname and
anonymous exports the catalog kind comes from the ordinal slot alone. Occupied
means a slot exists, with no assertion about the target. -ordinal retains the
exported name. Conflicts include differently assigned or multiply owned slots.
"""

from __future__ import annotations

import argparse
from collections import Counter, defaultdict
import os
from pathlib import Path
import re
import subprocess
import sys
from typing import NamedTuple


ROOT = Path(__file__).resolve().parents[1]
HEADER = "dll\tsymbol\tordinal\tcategory\timpl_kind\trust_path\tsource_file"
DECLARATION = re.compile(
    r"(@|[0-9]+)\s+(stdcall|cdecl|thiscall|varargs|stub|extern)\s+"
    r"((?:-\S+\s+)*)([a-zA-Z0-9/$:_@?<>-]+)"
    r"(?:\s*\(([^()]*)\))?(?:\s+([^()\s]+))?"
)
FLAGS = {"-norelay", "-noname", "-ret64", "-private", "-ordinal", "-thiscall",
         "-fastcall", "-syscall", "-import", "-i386"}
CPUS = {"i386", "i486", "i586", "i686", "i786", "x86_64", "amd64", "arm",
        "arm64", "aarch64", "arm64ec"}


class Export(NamedTuple):
    name: str | None
    ordinal: int | None
    kind: str
    visibility: str
    spec: str


class Binding(NamedTuple):
    name: str
    ordinal: int | None
    kind: str


def x86_64(flags):
    # Wine 12.0-rc2 tools/winebuild/parser.c, parse_spec_flags: positive
    # selectors are unioned with the complement of all negative selectors.
    arches = {"i386"} if "-i386" in flags else set()
    for flag in flags:
        if flag.startswith("-arch="):
            arches.update(flag[6:].split(","))
        elif flag not in FLAGS and not re.fullmatch(r"-syscall=(?:0x[\da-fA-F]+|\d+)", flag):
            raise ValueError(f"unsupported Wine flag {flag!r}")
    excluded = {a[1:] for a in arches if a.startswith("!")}
    selectors = {a for a in arches if not a.startswith("!")}
    if excluded - CPUS or selectors - CPUS - {"win32", "win64"}:
        raise ValueError(f"unsupported architecture in {sorted(arches)}")
    if not arches or selectors & {"win64", "x86_64", "amd64"}:
        return True
    return bool(excluded) and not excluded & {"x86_64", "amd64"}


def ordinal_number(value):
    if not re.fullmatch("[0-9]+", value) or not 1 <= int(value) <= 65535:
        raise ValueError(f"invalid ordinal {value!r}")
    return int(value)


def parse_line(line):
    # Keep '#' inside a target such as other.#123.
    line = re.split(r"(?<!\S)[#;]|(?<=\))[#;]", line, maxsplit=1)[0].strip()
    if not line or line.split(maxsplit=1)[0] == "apiset":
        return None
    match = DECLARATION.fullmatch(line)
    if not match:
        raise ValueError(f"unsupported Wine declaration {line!r}")
    number, convention, options, symbol, args, target = match.groups()
    flags = sorted(options.split())
    if not x86_64(flags):
        return None
    ordinal = None if number == "@" else ordinal_number(number)
    if not ordinal and (symbol == "@" or "-noname" in flags or "-ordinal" in flags):
        raise ValueError("ordinal export needs a fixed ordinal")
    named = symbol != "@" and ("-noname" not in flags or "-ordinal" in flags)
    if convention == "extern":
        if args is not None:
            raise ValueError("unexpected arguments for extern")
        kind = "data-forwarder" if "." in (target or "") else "data"
    elif convention == "stub":
        kind = "stub"
    elif args is None:
        raise ValueError("missing function signature")
    elif "-import" in flags:
        kind = "import"
    elif target and "." in target:
        kind = "forwarder"
    elif target and target != symbol:
        kind = "local-alias"
    else:
        kind = "function"

    signature = symbol if args is None else symbol + "(" + " ".join(args.split()) + ")"
    spec = " ".join([number, convention, *flags, signature, target or ""]).rstrip()
    visibility = "private" if "-private" in flags else "public"
    return Export(symbol if named else None, ordinal, kind, visibility, spec)


def parse_spec(text, source):
    exports, ordinals = {}, set()
    for i, line in enumerate(text.splitlines(), 1):
        try:
            entry = parse_line(line)
            if entry:
                key = entry.name or entry.ordinal
                if key in exports or entry.ordinal in ordinals:
                    raise ValueError(f"duplicate name or ordinal in {line!r}")
                exports[key] = entry
                if entry.ordinal:
                    ordinals.add(entry.ordinal)
        except ValueError as exc:
            raise ValueError(f"{source}:{i}: {exc}") from exc
    return exports


def read_catalog(path, dlls=None):
    # One symbol can legitimately be registered under several ordinals.
    index = {dll: defaultdict(list) for dll in dlls or ()}
    with path.open(encoding="utf-8") as stream:
        if stream.readline().rstrip("\n") != HEADER:
            raise ValueError(f"{path}: invalid Win32 catalog header")
        for i, line in enumerate(stream, 2):
            try:
                dll, name, number, _, kind, _, _ = line.rstrip("\n").split("\t")
                if not dll or not name or kind not in {"real", "partial", "stub", "failing"}:
                    raise ValueError("bad DLL, symbol or impl_kind")
                ordinal = None if number == "-" else ordinal_number(number)
            except ValueError as exc:
                raise ValueError(f"{path}:{i}: {exc}") from exc
            if dlls is None and dll.lower() not in index:
                index[dll.lower()] = defaultdict(list)
            if (bindings := index.get(dll.lower())) is not None:
                entry = Binding(name, ordinal, kind)
                bindings[name].append(entry)
                if ordinal:
                    bindings[ordinal].append(entry)
    return index


def compare(entry, bindings):
    named = bindings.get(entry.name, [])
    slot = bindings.get(entry.ordinal, [])
    ordinals = sorted({b.ordinal for b in named if b.ordinal})
    if entry.ordinal is None:
        status = "auto"
    elif len({b.name for b in slot}) > 1 or (slot and entry.name and slot[0].name != entry.name):
        status = "conflict"
    elif slot:
        status = "match" if entry.name else "occupied"
    else:
        status = "conflict" if ordinals else "missing"
    hits = named if entry.name else slot
    return {
        "catalog_kind": ",".join(sorted({b.kind for b in hits})) or "missing",
        "ordinal_status": status,
        "named_ordinals": ",".join(map(str, ordinals)) or "-",
        "slot": ",".join(sorted({f"{b.name}={b.kind}" for b in slot})) or "-",
    }


def at_tag(wine, tag, relative):
    # Disallow lazy fetching, including in a partial clone. Never switch HEAD.
    env = dict(os.environ, GIT_ALLOW_PROTOCOL="", GIT_NO_LAZY_FETCH="1", GIT_OPTIONAL_LOCKS="0")
    ref = f"refs/tags/{tag}:{relative}"
    result = subprocess.run(
        ["git", "-C", wine, "--git-dir=.git", "cat-file", "blob", ref],
        env=env, capture_output=True, text=True, encoding="utf-8",
    )
    if result.returncode:
        raise ValueError(f"cannot read local {ref}: {result.stderr.strip()}")
    return parse_spec(result.stdout, ref)


def discover_dlls(wine):
    """Find literal x86_64 DLL specs, including DLLs with no local provider.

    Based on Wine 12.0-rc2 tools/makedep.c and configure.ac. Include the
    conditional C++ DLLs when considering what an x64 toolchain can build.
    Pure resource DLLs have no spec. Fail closed on unknown architectures.
    """
    found = []
    for manifest in sorted((wine / "dlls").glob("*/Makefile.in")):
        text = manifest.read_text(encoding="utf-8")
        modules = re.findall(r"^[ \t]*MODULE[ \t]*=[ \t]*(\S+)", text, re.M)
        specs = list(manifest.parent.glob("*.spec"))
        if not modules and not specs:
            continue
        if len(modules) != 1 or len(specs) > 1:
            raise ValueError(f"{manifest}: ambiguous MODULE or specification")
        dll = modules[0].lower()
        if not dll.endswith(".dll") or not specs:
            continue
        if not re.fullmatch(r"[a-z0-9_][a-z0-9_.+-]*\.dll", dll):
            raise ValueError(f"{manifest}: invalid DLL name {dll!r}")
        if dll != manifest.parent.name + ".dll" or specs[0].stem != manifest.parent.name:
            raise ValueError(f"{manifest}: unexpected spec for {dll}")
        archs = re.findall(r"^[ \t]*ENABLE_ARCHS[ \t]*=[ \t]*([^#\n]*)", text, re.M)
        if len(archs) > 1:
            raise ValueError(f"{manifest}: multiple ENABLE_ARCHS")
        if archs:
            value = archs[0].strip()
            if value == "$(WIN16_ARCH)":
                continue
            if value != "$(CXX_PE_ARCHS)":
                targets = set(value.split())
                if not targets or targets - {"i386", "x86_64", "arm", "aarch64", "arm64ec", "none"}:
                    raise ValueError(f"{manifest}: unsupported ENABLE_ARCHS {value!r}")
                if "x86_64" not in targets:
                    continue
        found.append(dll)
    if not found:
        raise ValueError(f"{wine}: no x86_64 Wine DLL specifications")
    return found


def ordinal_limits(wine, dlls):
    """Reserve every explicit slot, even a stub, private or anonymous one."""
    limits = {}
    for dll in dlls:
        spec = wine / "dlls" / dll[:-4] / f"{dll[:-4]}.spec"
        entries = parse_spec(spec.read_text(encoding="utf-8"), spec)
        limit = max((entry.ordinal or 0 for entry in entries.values()), default=0)
        if limit:
            limits[dll] = limit
    print("// Generated by python3 tools/wine_exports.py --ordinal-limits (Wine 12.0-rc2).")
    print("// Per-DLL upper bounds only. No inferred exports or ordinal assignments.")
    print("pub(super) const FIXED_ORDINAL_LIMITS: &[(&str, u16)] = &[")
    for dll, limit in sorted(limits.items()):
        print(f'    ("{dll}", {limit}),')
    print("];")


def rows(wine, catalog, tag):
    for dll, bindings in catalog.items():
        stem = dll[:-4]
        relative = f"dlls/{stem}/{stem}.spec"
        manifest = wine / "dlls" / stem / "Makefile.in"
        if manifest.exists():
            module = re.search(r"^[ \t]*MODULE[ \t]*=[ \t]*(\S+)", manifest.read_text(encoding="utf-8"), re.M)
            if not module or module[1].lower() != dll:
                raise ValueError(f"{manifest}: expected MODULE = {dll}")
        current = parse_spec((wine / relative).read_text(encoding="utf-8"), relative)
        old = at_tag(wine, tag, relative) if tag else {}
        for key in current | old:
            before, now = old.get(key), current.get(key)
            if before == now:
                continue
            entry = now or before
            row = dict(dll=dll, symbol=entry.name or "-", ordinal=entry.ordinal or "@",
                       wine_kind=entry.kind, visibility=entry.visibility, **compare(entry, bindings))
            row["spec"] = now.spec if now else "-"
            if tag:
                row["change"] = "removed" if not now else "changed" if before else "added"
                row["previous_kind"] = before.kind if before else "-"
                row["previous_spec"] = before.spec if before else "-"
            yield row


def check_bound_ordinals(report, checked, skipped):
    """Require a matching slot for each bound public name with a fixed Wine ordinal."""
    failures = []
    matches = 0
    differences = []
    for row in report:
        if row["visibility"] != "public" or row["symbol"] == "-" or row["ordinal"] == "@":
            continue
        if row["ordinal_status"] == "match":
            matches += 1
        elif (row["dll"], row["spec"], row["slot"], row["named_ordinals"]) == (
                "odbc32.dll", "86 stub ODBSetTryWaitValue", "ODBCSetTryWaitValue=real", "-"
        ) and row["catalog_kind"] in ("missing", "real"):
            # The Windows spelling owns #86. Preserve the literal catalog
            # difference. The compiled audit also requires pointer identity
            # for the unnumbered Wine spelling when present.
            differences.append(row)
        elif row["ordinal_status"] == "conflict" or row["catalog_kind"] != "missing":
            failures.append(row)
    for row in differences:
        print(f"{row['dll']}!#{row['ordinal']} Windows spelling {row['slot']}, "
              f"Wine stub {row['symbol']} is "
              f"{'unbound' if row['catalog_kind'] == 'missing' else 'an alias'}", file=sys.stderr)
    for row in failures:
        print(f"{row['dll']}!{row['symbol']} #{row['ordinal']}: {row['ordinal_status']}, "
              f"named ordinals {row['named_ordinals']}, slot {row['slot']}", file=sys.stderr)
    print(f"{checked} DLLs checked, {skipped} without a literal spec, {matches} matching fixed "
          f"ordinals, {len(failures)} missing or conflicting slots"
          + (f", {len(differences)} documented spelling differences" if differences else ""))
    if failures:
        raise SystemExit(1)


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("dll", nargs="*", help="explicit DLL stem or name, e.g. kernel32 or kernel32.dll")
    parser.add_argument("--wine", type=Path, default=ROOT / "third_party/wine-12",
                        help="local Wine source root (default: third_party/wine-12)")
    parser.add_argument("--catalog", type=Path, default=ROOT / "db/win32_apis.tsv",
                        help="Win32 catalog (default: db/win32_apis.tsv)")
    parser.add_argument("--since", metavar="TAG", help="only normalized declaration changes since a local "
                        "Git tag, e.g. wine-11.23. Both specs must exist. Removed rows use prior declarations.")
    parser.add_argument("--summary", action="store_true", help="group TSV counts by DLL and classification")
    scope = parser.add_mutually_exclusive_group()
    scope.add_argument("--all-dlls", action="store_true",
                       help="discover x86_64 Wine DLL specs, including unbound providers")
    scope.add_argument("--ordinal-limits", action="store_true",
                       help="emit Rust fixed-slot upper bounds for the builtin PE builder")
    parser.add_argument("--check-bound-ordinals", action="store_true",
                        help="fail on missing fixed slots for bound public names or conflicting public "
                        "slots (default scope: all catalog DLLs with a matching Wine spec)")
    args = parser.parse_args(argv)
    if (args.all_dlls or args.ordinal_limits) and (args.dll or args.since):
        parser.error("discovery cannot be combined with explicit DLLs or --since")
    if args.ordinal_limits and (args.check_bound_ordinals or args.summary):
        parser.error("--ordinal-limits is a standalone output mode")
    if not (args.dll or args.all_dlls or args.ordinal_limits or args.check_bound_ordinals):
        parser.error("expected a DLL name, --all-dlls or --check-bound-ordinals")
    if args.check_bound_ordinals and (args.since or args.summary):
        parser.error("--check-bound-ordinals cannot be combined with --since or --summary")
    dlls = list(dict.fromkeys(name.lower().removesuffix(".dll") + ".dll" for name in args.dll))
    if args.since is not None and not re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9._-]*", args.since):
        parser.error("expected a simple local Git tag")
    try:
        if args.all_dlls or args.ordinal_limits:
            dlls = discover_dlls(args.wine)
        if args.ordinal_limits:
            return ordinal_limits(args.wine, dlls)
        catalog = read_catalog(args.catalog, dlls or None)
        if any(not re.fullmatch(r"[a-z0-9_][a-z0-9_.+-]*\.dll", dll) for dll in catalog):
            parser.error("expected explicit DLL names without paths")
        skipped = 0
        if not dlls:
            available = {dll: bindings for dll, bindings in catalog.items()
                         if (args.wine / "dlls" / dll[:-4] / f"{dll[:-4]}.spec").is_file()}
            skipped = len(catalog) - len(available)
            if not available:
                parser.error("no matching Wine specifications for the catalog")
            catalog = available
        report = rows(args.wine, catalog, args.since)
        if args.check_bound_ordinals:
            return check_bound_ordinals(report, len(catalog), skipped)
        report = list(report)
    except (ValueError, OSError) as exc:
        parser.error(str(exc))
    if args.summary:
        fields = ["dll", "wine_kind", "visibility", "catalog_kind", "ordinal_status"]
        if args.since:
            fields.extend(["change", "previous_kind"])
        counts = Counter(tuple(row[k] for k in fields) for row in report)
        print(*fields, "count", sep="\t")
        for key, count in sorted(counts.items()):
            print(*key, count, sep="\t")
    else:
        fields = ["dll", "symbol", "ordinal", "wine_kind", "visibility", "catalog_kind",
                  "ordinal_status", "named_ordinals", "slot", "spec"]
        if args.since:
            fields.extend(["change", "previous_kind", "previous_spec"])
        print(*fields, sep="\t")
        for row in report:
            print(*(row[k] for k in fields), sep="\t")


if __name__ == "__main__":
    try:
        main()
    except BrokenPipeError:
        sys.exit(1)
