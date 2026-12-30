#!/usr/bin/env python3
"""Navigate Blood package dependencies without opening a compiler store."""

from __future__ import annotations

import argparse
from collections import Counter, defaultdict
import json
from pathlib import Path
import re

ROOT = Path(__file__).resolve().parents[1]
INDEX = ROOT / "docs/ARCHITECTURE.md"
START, END = "<!-- workspace:begin -->", "<!-- workspace:end -->"


def graph(root):
    spec = json.loads((root / "blood/data/win32_shards.json").read_text())
    owners = {}
    domains = {}
    for shard in spec["shards"]:
        domains[shard["package"]] = shard["domain"]
        for p in shard["packages"]:
            name = p["pkg"]
            if name in owners:
                raise ValueError(f"{name}: duplicate shard ownership")
            owners[name] = shard["domain"]
    packages = {}
    for manifest in sorted(root.glob("blood/packages/*/package.blood")):
        source = manifest.read_text()
        directory = manifest.parent.name
        # Build scripts consume the same simple literal Package and Dep forms.
        raw = re.sub(r"//.*", "", source)
        names = re.findall(r'\bPackage\s*\{\s*name:\s*"([^"]+)"', raw)
        deps = re.findall(r'\bDep\s*\{\s*name:\s*"([^"]+)"', raw)
        if len(names) != 1 or names[0] in packages or len(deps) != len(set(deps)):
            raise ValueError(f"invalid or duplicate manifest/dependency at {directory}")
        if len(deps) != len(re.findall(r"\bDep\s*\{", raw)):
            raise ValueError(f"unindexed dependency at {directory}")
        files = sorted(manifest.parent.glob("*.blood"))
        docs = " ".join(re.findall(r"^/// ?(.*)$", source, re.M)).replace(chr(96), "")
        about = re.sub(r"\s+", " ", docs.removeprefix(names[0] + ": ")).strip()
        about = re.sub(r"Blood 0\.0\.\d+ ", "Blood ", about)
        selected = [f for f in files if f != manifest and "test" not in f.stem]
        selected.sort(key=lambda f: (f.name != "lib.blood", -f.stat().st_size))
        packages[names[0]] = dict(
            name=directory,
            path=str(manifest.parent.relative_to(root)),
            area=family(directory),
            shard=owners.get(directory) or domains.get(directory, ""),
            description=about[:200].rsplit(" ", 1)[0] + "…"
            if len(about) > 200
            else about,
            depends=sorted(deps),
            consumers=[],
            files=[p.name for p in selected[:4]],
            tests=[p.name for p in files if p.stem.endswith("_tests")],
        )
    if not packages:
        raise ValueError("empty workspace")
    for key, package in packages.items():
        for dep in package["depends"]:
            if dep not in packages:
                raise ValueError(f"{key}: unknown dependency {dep}")
            packages[dep]["consumers"].append(key)
    missing = (set(owners) | set(domains)) - {p["name"] for p in packages.values()}
    if (
        missing
        or len(owners) != spec["sharded_pkg_count"]
        or len(domains) != spec["shard_count"]
    ):
        raise ValueError(f"invalid shard counts or unknown packages {sorted(missing)}")
    return packages


def family(n):
    for label, prefixes in (
        ("Win32 domain archives", ("win32-shard-",)),
        ("Win32 APIs", ("win32-",)),
        (
            "CPU and translation",
            ("x86-", "a64-", "aot-", "port-signals", "port-guest-"),
        ),
        ("Factory and reports", ("factory-", "port-factory")),
        (
            "Shaders",
            (
                "dxbc-",
                "dxil-",
                "hlsl-",
                "llvm-",
                "native-",
                "spirv-",
                "shader-",
                "ms-cfb",
            ),
        ),
        (
            "GPU backends",
            (
                "metal-",
                "port-metal",
                "d3d12-",
                "vulkan-",
                "dlss",
                "cubin-",
                "opengl-",
                "opendlss-",
                "sm13-",
                "pso-",
            ),
        ),
        ("Media", ("bink", "wwise-", "faudio")),
    ):
        if n.startswith(prefixes):
            return label
    return "PE loading, runtime and utilities"


def summary(packages):
    groups = defaultdict(list)
    for row in packages.values():
        groups[row["area"]].append(row)
    edges = sum(len(p["depends"]) for p in packages.values())
    out = [
        START,
        "",
        f"The workspace has **{len(packages)} packages** and {edges:,} declared direct dependencies.",
        "The domain columns below follow the Win32 shard manifest. Other groups use package prefixes.",
        "",
        "| Subsystem | Packages | Examples |",
        "|---|---:|---|",
    ]
    for name, members in sorted(groups.items()):
        examples = sorted(members, key=lambda r: (-len(r["consumers"]), r["name"]))[:3]
        links = [f"[{p['name']}](../{p['path']}/)" for p in examples]
        out.append(f"| {name} | {len(members)} | {', '.join(links)} |")
    shards = [r for r in packages.values() if r["area"] == "Win32 domain archives"]
    counts = Counter(
        r["shard"]
        for r in packages.values()
        if r["area"] == "Win32 APIs" and r["shard"]
    )
    out += [
        "",
        f"**{len(shards)} domain archives** compile {sum(counts.values())} leaf packages. The runner also links direct providers.",
        "",
        "| Domain | Static library package | Leaves |",
        "|---|---|---:|",
    ]
    for r in shards:
        out.append(
            f"| {r['shard']} | [{r['name']}](../{r['path']}/) | {counts[r['shard']]} |"
        )
    return "\n".join(out + ["", END])


def explorer(packages):
    # Use textContent for workspace text, including untrusted PR manifest comments.
    data = json.dumps(packages, separators=(",", ":"), ensure_ascii=True).replace(
        "<", "\\u003c"
    )
    template = Path(__file__).with_name("workspace.html").read_text()
    return template.replace("/*WORKSPACE*/", data)


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "query", nargs="?", default="", help="package, namespace, domain or keyword"
    )
    parser.add_argument(
        "--reverse", action="store_true", help="show immediate consumers"
    )
    parser.add_argument(
        "--json", action="store_true", help="print dependency and package metadata"
    )
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument(
        "--html", type=Path, help="write a self-contained package explorer"
    )
    mode.add_argument(
        "--check", action="store_true", help="validate the package graph and guide"
    )
    mode.add_argument(
        "--write", action="store_true", help="regenerate just the marked guide section"
    )
    args = parser.parse_args(argv)
    try:
        entries = graph(ROOT)
        if args.check or args.write:
            raw = INDEX.read_text()
            if (
                raw.count(START) != 1
                or raw.count(END) != 1
                or raw.index(START) >= raw.index(END)
            ):
                raise ValueError("missing or duplicate workspace markers")
            new = (
                raw[: raw.index(START)]
                + summary(entries)
                + raw[raw.index(END) + len(END) :]
            )
            if new != raw:
                if args.check:
                    raise ValueError(
                        "workspace index drift. Run ./dev packages --write"
                    )
                INDEX.write_text(new)
            print(
                f"Workspace index: {len(entries)} packages, dependency references and shard assignments verified"
            )
            return 0
        if args.html:
            args.html.parent.mkdir(exist_ok=True, parents=True)
            with args.html.open("x", encoding="utf-8") as out:
                out.write(explorer(entries))
            print(args.html)
            return 0
        query = args.query.casefold()
        matched = {
            k: p
            for k, p in entries.items()
            if query
            in " ".join(
                [k, p["name"], p["shard"], p["area"], p["description"]]
            ).casefold()
        }
        exact = [k for k, p in matched.items() if query in (k, p["name"])]
        if exact:
            matched = {k: entries[k] for k in exact}
        if args.json:
            print(json.dumps(matched, indent=2))
        else:
            for name, p in matched.items():
                route = f" → {p['shard']}" if p["shard"] else ""
                print(f"{p['path']:<55} {p['area']}{route}")
                if args.reverse or len(matched) == 1:
                    if len(matched) == 1:
                        print("  " + p["description"])
                        print(
                            "  Direct dependencies:", ", ".join(p["depends"]) or "none"
                        )
                    print("  Direct consumers:", ", ".join(p["consumers"]) or "none")
        return 0 if matched else 1
    except (ValueError, KeyError, OSError) as exc:
        parser.exit(1, f"workspace: {exc}\n")


if __name__ == "__main__":
    raise SystemExit(main())
