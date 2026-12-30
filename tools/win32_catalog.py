#!/usr/bin/env python3
"""Compare the checked-in Win32 interface with the universal Blood DllRegistry.

The lightweight check uses the last reviewed registry receipt. Only a full runner
test can refresh it. A native function pointer is not proof of API behavior.
"""

from __future__ import annotations

import argparse
import hashlib
from collections import Counter, defaultdict
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
CATALOG = "db/win32_apis.tsv"
RECEIPT = "db/win32_registry.tsv"
HEADER = "dll\tsymbol\tordinal\tprovider\timpl_kind"
V1 = "dll\tsymbol\tordinal\tcategory\timpl_kind\trust_path\tsource_file"
SUMMARY = "dll\tcategory\trows\tbuiltin_keys\textra_keys\troute_sha256"
KINDS = {"real", "partial", "stub", "failing"}
WINE = "db/wine12_exports.tsv"
# The PE headers intentionally have no names for these descriptive catalog labels.
ORDINAL_DLLS = {"profapi.dll", "wmp.dll", "xpsprint.dll"}


def fingerprint(raw):
    """Mirror std.hash.fnv1a in doctor. A deterministic drift check, not a trust boundary."""
    value = 14695981039346656037
    for b in raw:
        value = ((value ^ b) * 1099511628211) & ((1 << 64) - 1)
    return str(value)


def rows(file, header):
    with file.open(encoding="utf-8", newline="") as stream:
        if stream.readline().rstrip("\r\n") != header:
            raise ValueError(f"{file.name}: invalid header")
        for i, line in enumerate(stream, 2):
            cells = line.rstrip("\r\n").split("\t")
            if len(cells) != header.count("\t") + 1 or not all(cells):
                raise ValueError(f"{file.name}:{i}: invalid row")
            yield cells


def load(root):
    entries = {}
    slots = set()
    previous = None
    for d, name, num, provider, kind in rows(root / CATALOG, HEADER):
        key = d, name, num
        if key in entries or provider not in {"builtin", "wine12"} or kind not in KINDS:
            raise ValueError(f"{key}: duplicate export or invalid classification")
        if d != d.lower() or (previous and (d, name) < previous):
            raise ValueError(f"{key}: expected sorted (DLL, name) and lowercase DLL")
        if num != "-":
            if (
                not num.isascii()
                or not num.isdecimal()
                or not 1 <= int(num) <= 65535
                or str(int(num)) != num
            ):
                raise ValueError(f"{key}: invalid ordinal")
            if (d, num) in slots or (name.startswith("#") and name != "#" + num):
                raise ValueError(f"{key}: ambiguous ordinal")
            slots.add((d, num))
        elif name.startswith("#"):
            raise ValueError(f"{key}: missing ordinal")
        previous = d, name
        entries[key] = (provider, kind)
    if not entries:
        raise ValueError("empty Win32 catalog")
    return entries


def receipt(root):
    with (root / RECEIPT).open(encoding="utf-8") as f:
        fields = f.readline().rstrip("\n").split("\t")
        if (
            len(fields) != 2
            or fields[0] != "catalog_fnv1a64"
            or not fields[1].isdecimal()
        ):
            raise ValueError("invalid catalog receipt")
        if f.readline().rstrip("\n") != SUMMARY:
            raise ValueError("invalid registry header")
        modules = {}
        for line in f:
            dll, category, count, keys, extra, digest = line.rstrip("\n").split("\t")
            if (
                dll in modules
                or category not in {"CORE_OS", "CRT_STL", "WINDOW_INPUT_COM", "NET_RPC", "GRAPHICS_MEDIA_AUDIO", "ENGINE_MIDDLEWARE"}
                or len(digest) != 64
                or any(c not in "0123456789abcdef" for c in digest)
                or not all(n.isascii() and n.isdecimal() for n in (count, keys, extra))
                or int(extra) > int(keys)
            ):
                raise ValueError(f"{dll}: invalid registry receipt")
            modules[dll] = (category, int(count), int(keys), int(extra), digest)
        return fields[1], modules


def check_sources(root, entries):
    # Wine rows can use aliases (e.g. the literal provider name vs. canonical DLL).
    # Compare every supplement declaration, including all exception routes.
    if __package__:
        from .wine_bindings import PUBLIC_MODULES
    else:
        from wine_bindings import PUBLIC_MODULES
    mapped = {
        (PUBLIC_MODULES.get(d, d), n, o): k
        for (d, n, o), (p, k) in entries.items()
        if p == "wine12"
    }
    supplement = {}
    for dll, sym, ordinal, route, target in rows(
        root / WINE, "module\tsymbol\tordinal\troute\ttarget"
    ):
        key = dll, sym, ordinal
        if key in supplement or key not in mapped:
            raise ValueError(f"unmatched Wine supplement key {key}")
        supplement[key] = route in ("stub", "syscall")
        if supplement[key] != (mapped[key] == "stub"):
            raise ValueError(f"Wine route and catalog kind disagree at {key}")
    if len(mapped) != len(supplement) or len(mapped) != sum(
        p == "wine12" for p, _ in entries.values()
    ):
        raise ValueError("Wine supplement and Win32 provider keys disagree")
    if any(k == "stub" and p != "wine12" for p, k in entries.values()):
        raise ValueError("unexpected native stub")


def compare(entries, snapshot):
    routes = defaultdict(dict)
    for dll, key, route in rows(snapshot, "dll\tkey\troute"):
        if key in routes[dll] or route not in {
            "function",
            "data",
            "forward",
            "wine-stub",
        }:
            raise ValueError(f"invalid or duplicate route for {dll}!{key}")
        routes[dll][key] = route
    expected = defaultdict(set)
    errors = []
    counts = Counter()
    missing_failures = []
    for (dll, sym, num), (_, kind) in entries.items():
        counts[dll] += 1
        dk = routes.get(dll, {})
        use_name = not sym.startswith("#") and not (
            dll in ORDINAL_DLLS and num != "-" and sym not in dk
        )
        keys = ([sym] if use_name else []) + (["#" + num] if num != "-" else [])
        for k in keys:
            expected[dll].add(k)
            route = dk.get(k)
            if route is None and kind == "failing":
                missing_failures.append((dll, k))
            elif not route or (kind == "stub") != (route == "wine-stub"):
                errors.append(f"{dll}!{k} ({kind}) got {route or 'missing'}")
    if errors:
        raise ValueError(f"{len(errors)} registry mismatches: " + ", ".join(errors[:8]))
    return routes, counts, expected, missing_failures


def validate(root, snapshot=None, write=False, report=None):
    entries = load(root)
    check_sources(root, entries)
    sig, recorded = receipt(root)
    catalog_id = fingerprint((root / CATALOG).read_bytes())
    if snapshot is None:
        if sig != catalog_id or Counter(k[0] for k in entries) != Counter(
            {d: v[1] for d, v in recorded.items() if v[1]}
        ):
            raise ValueError(
                "Win32 catalog changed since registry review. Run ./dev catalogs registry"
            )
        print(
            f"Win32: {len(entries):,} rows. Snapshot matches the last review. Live registry was not loaded."
        )
        return
    routes, counts, expected, misses = compare(entries, snapshot)
    if report:
        # Do not put tens of thousands of live keys or any addresses in Git.
        # Keep a human-readable list of exceptions next to the local evidence.
        with report.open("x", encoding="utf-8") as f:
            f.write("dll\tkey\tregistry\treview\n")
            for dll in sorted(routes):
                for key in sorted(routes[dll].keys() - expected[dll]):
                    f.write(f"{dll}\t{key}\t{routes[dll][key]}\textra\n")
            for dll, key in sorted(misses):
                f.write(f"{dll}\t{key}\tmissing\tfailing\n")
        print(f"Review extra and unavailable keys in {report}")
    lines = [f"catalog_fnv1a64\t{catalog_id}", SUMMARY]
    extras = 0
    for dll in sorted(routes.keys() | counts.keys()):
        keys = routes.get(dll, {})
        additional = keys.keys() - expected[dll]
        extras += len(additional)
        # Canonicalize targets by route only. Address identity is asserted by the runner test.
        raw = "".join(f"{k}\t{keys[k]}\n" for k in sorted(keys))
        cat = recorded.get(dll, (None,))[0]
        if not cat:
            raise ValueError(
                f"new module {dll}: add a reviewed category before refresh"
            )
        digest = hashlib.sha256(raw.encode()).hexdigest()
        lines.append(
            f"{dll}\t{cat}\t{counts[dll]}\t{len(keys)}\t{len(additional)}\t{digest}"
        )
    print(
        f"Live registry: {sum(len(m) for m in routes.values()):,} keys, {extras:,} additional keys, "
        f"{len(misses)} unavailable routes classified failing. Registration only."
    )
    payload = ("\n".join(lines) + "\n").encode()
    if payload != (root / RECEIPT).read_bytes():
        if not write:
            changed = set(lines) ^ set((root / RECEIPT).read_text().splitlines())
            raise ValueError(
                "unreviewed registry drift: "
                + ", ".join(sorted({item.split("\t")[0] for item in changed})[:12])
            )
        (root / RECEIPT).write_bytes(payload)
        print("Updated registry receipt. Review the changed modules before committing.")


def expand(root, output, history=None):
    """Emit the old seven-column interface. History is supplied explicitly, never scanned."""
    entries = load(root)
    _, modules = receipt(root)
    prior = {}
    if history:
        for d, s, o, cat, kind, ref, src in rows(history, V1):
            if (d, s, o) in prior:
                raise ValueError(f"duplicate provenance for {d}!{s}@{o}")
            prior[d, s, o] = (ref, src)
    out = [V1]
    for (d, s, o), (provider, kind) in entries.items():
        origin = WINE if provider == "wine12" else CATALOG
        path, source = prior.get((d, s, o), ("-", origin))
        if (source == WINE) != (provider == "wine12"):
            path, source = "-", origin
        out.append("\t".join([d, s, o, modules[d][0], kind, path, source]))
    with output.open("xb") as f:
        f.write(("\n".join(out) + "\n").encode())


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--repo", type=Path, default=ROOT)
    subs = parser.add_subparsers(dest="command", required=True)
    subs.add_parser("check", help="validate reviewed rows and Wine routes")
    live = subs.add_parser(
        "registry", help="compare against a full port-runner snapshot"
    )
    live.add_argument("snapshot", type=Path)
    live.add_argument(
        "--report", type=Path, help="save extras and known unavailable routes to a new TSV"
    )
    live.add_argument(
        "--reviewed", action="store_true", help="write receipt after independent review"
    )
    legacy = subs.add_parser(
        "expand", help="write the seven-column compatibility projection"
    )
    legacy.add_argument("--out", required=True, type=Path)
    legacy.add_argument(
        "--provenance", type=Path, help="optional archived seven-column provenance file"
    )
    ns = parser.parse_args()
    root = ns.repo.resolve()
    try:
        if ns.command == "expand":
            if ns.out.exists() or ns.out.is_symlink():
                raise ValueError(
                    "choose a new destination for the compatibility projection"
                )
            expand(root, ns.out, ns.provenance)
        elif ns.command == "registry":
            validate(root, ns.snapshot, ns.reviewed, ns.report)
        else:
            validate(root)
    except (ValueError, OSError, KeyError) as exc:
        parser.exit(1, f"catalog error: {exc}\n")


if __name__ == "__main__":
    main()
