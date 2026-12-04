"""Offline DXIL comparison. Each run owns a fresh directory. No runtime cache writes."""

import argparse
from collections import Counter, defaultdict
from concurrent.futures import ThreadPoolExecutor
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys

from bindings import UNBOUNDED, plan
from build import BIN, HERE, PINS, STAMP, inputs
import roots

VALIDATE = ["--target-env", "vulkan1.3", "--uniform-buffer-standard-layout"]
# The optimizer CLI lacks --uniform-buffer-standard-layout. Its internal check
# omits layout. Both endpoints MUST pass our full external validator above.
SIMPLIFY = ["--target-env=vulkan1.3", "--skip-block-layout", "--simplify-instructions"]
METAL = [
    "xcrun",
    "-sdk",
    "macosx",
    "metal",
    "-std=metal4.0",
    "-mmacosx-version-min=27.0",
    "-fno-fast-math",
    "-ffp-contract=off",
]


def sha(data):
    return hashlib.sha256(data).hexdigest()


def write(file, obj):
    file.write_text(json.dumps(obj, indent=2, sort_keys=True) + "\n")


def lines(text):
    return [line.split("\t") for line in text.splitlines()]


def inspect(text):
    src = {}
    for field, *v in lines(text):
        if field == "range":
            src["ranges"].append(dict(zip(("type", "space", "first", "last", "kind"), map(int, v))))
        elif field == "psv":
            src["ranges"] = []
        elif field == "legacy":
            src["legacy"] = True
        elif field == "wave":
            src["wave"] = list(map(int, v))
        elif field == "features":
            src["features"] = int(v[0])
        else:
            src[field] = v[0]
    return src


def shortlist(src, dump):
    # Reproduce the design study's static filter on the original DXIL. This
    # deliberately says nothing about timing or safe runtime dispatch.
    code = "\n".join(line.split(";", 1)[0] for line in dump.splitlines())
    if not re.search(r"\bdefine\s+void\b", code) or "ranges" not in src:
        raise ValueError("missing compute definition or PSV0 for shortlist")
    calls = set(re.findall(r"\bcall\b[^@\n]*@dx\.op\.(\w+)", code))
    allowed = set(
        """createHandle createHandleFromBinding annotateHandle cbufferLoadLegacy
        threadId groupId threadIdInGroup flattenedThreadIdInGroup unary unaryBits binary tertiary
        dot2 dot3 dot4 rawBufferLoad rawBufferStore textureLoad textureStore getDimensions sampleLevel""".split()
    )
    kinds = {(2, 13), (4, 11), (5, 12), (7, 11), (8, 12), (1, 14), (3, 2), (6, 2)}
    simple = (
        not src["features"] & ~0x808
        and calls <= allowed
        and bool(calls & {"rawBufferStore", "textureStore"})
        and not re.search(r"\b(?:half|double|atomicrmw|cmpxchg)\b|addrspace\(3\)\s+(?:\w+\s+)*global", code)
        and all(r["first"] == r["last"] != UNBOUNDED and (r["type"], r["kind"]) in kinds for r in src["ranges"])
    )
    return {"shortlist": simple, "calls": sorted(calls)}


def msc_info(text):
    out = {"resources": [], "signed": False}
    for field, *v in lines(text):
        if field == "resource":
            out["resources"].append(
                dict(zip(("class", "space", "register", "offset", "bytes"), [v[0], *map(int, v[1:])]))
            )
        elif field == "threads":
            out[field] = list(map(int, v))
        elif field == "signed":
            out[field] = True
        else:
            out[field] = v[0]
    return out


class Failure(Exception):
    pass


def invoke(work, report, phase, cmd, data=None):
    try:
        p = subprocess.run(cmd, cwd=work, input=data, capture_output=True, timeout=90)
    except subprocess.TimeoutExpired as e:
        report["errors"][phase] = {"timeout": e.timeout}
        raise Failure from e
    log = p.stderr.decode(errors="replace").strip()
    if p.returncode:
        report["errors"][phase] = {"exit": p.returncode, "message": log or p.stdout.decode(errors="replace")}
        raise Failure
    if log:
        report.setdefault("diagnostics", {})[phase] = log
    return p.stdout.decode()


def compile_metal(work, r, name):
    file = work / (name + ".metallib")
    invoke(work, r, name + "_metal", METAL + [name + ".metal", "-o", file.name])
    if not file.read_bytes().startswith(b"MTLB"):
        raise ValueError(f"{name} produced no Metal library")


# Only for the separate masked.py probe and the authored side-effect test.
# One single-sample R11G11B10_FLOAT attachment. No consumer of any added lane.
MASKED_RGB = dict(format=26, samples=1, write_mask=0, blend=0, logic=0, coverage=0)


def masked_variant(original, work, state):
    if state != MASKED_RGB:
        raise ValueError("cannot widen a potentially observable color output")
    parent = (original / "result.json").read_bytes()
    src = json.loads(parent)
    if not src.get("validated") or src["cross"]["model"] != "Fragment" or src["plan"]["issues"]:
        raise ValueError("need a validated fragment with a matching plan")
    spv = (original / "shader.spv").read_bytes()
    if sha(spv) != src["artifacts"]["shader.spv"]:
        raise ValueError("changed fragment SPIR-V")
    work.mkdir()
    (work / "shader.spv").write_bytes(spv)
    r = {k: src[k] for k in ("schema", "input_sha256", "source", "lower", "plan", "routes")}
    r.update(masked_target=state, parent_sha256=sha(parent), errors={})
    try:
        invoke(work, r, "validation", [BIN / "spirv-val", *VALIDATE, "shader.spv"])
        r["validated"] = True
        cross = json.loads(invoke(work, r, "cross", [BIN / "translate", "masked-rgb"]))
        if cross != src["cross"]:
            raise ValueError("masked variant changed entry, capabilities or resource layout")
        r["cross"] = cross
        compile_metal(work, r, "cross")
    except Failure:
        pass
    r["artifacts"] = {p.name: sha(p.read_bytes()) for p in work.iterdir() if p.is_file()}
    write(work / "result.json", r)
    return r


def read_root(data):
    text = subprocess.check_output([BIN / "inspect", "root"], input=data).decode()
    return dict(roots.parse(text), sha256=sha(data))


def convert(args, work, file, expected=None, layouts=()):
    work.mkdir()
    data = file.read_bytes()
    r = {"schema": 1, "input_sha256": sha(data), "errors": {}}

    def run(phase, cmd, blob=None):
        return invoke(work, r, phase, cmd, blob)

    try:
        src = r["source"] = inspect(run("inspect", [BIN / "inspect", "inspect"], data))
        if expected and src["hash"] != expected:
            raise ValueError(f"blob changed after manifest verification: {expected}")
        compute = src["profile"].startswith("cs_")
        if src.get("legacy"):
            r["errors"]["legacy"] = {"message": "SHDR/SHEX excluded from DXIL comparison"}
            raise Failure
        if args.root:
            root_bytes = args.root.read_bytes()
            r["root"] = read_root(root_bytes)
            layouts = [r["root"]]
        if args.dxc and compute:
            # DXC reads a file. Disassemble the same snapshot as both converters.
            tmp = work / "original.dxil"
            tmp.write_bytes(data)
            try:
                r["study"] = shortlist(src, run("dxc", [args.dxc, "-dumpbin", tmp.name]))
            except Failure:
                pass
            finally:
                tmp.unlink()
        if args.msc and compute:
            try:
                r["msc"] = msc_info(run("msc", [BIN / "inspect", "msc"], data))
            except Failure:
                pass
            if args.root:
                tmp = work / "root.tmp"
                tmp.write_bytes(root_bytes)
                try:
                    r["rooted"] = msc_info(run("rooted", [BIN / "inspect", "rooted"], data))
                except Failure:
                    pass
                finally:
                    tmp.unlink()
        lower = r["lower"] = json.loads(run("dxil", [BIN / "translate", "lower"], data))
        run("validation", [BIN / "spirv-val", *VALIDATE, "shader.spv"])
        if args.simplify:
            (work / "shader.spv").rename(work / "original.spv")
            run("simplify", [BIN / "spirv-opt", *SIMPLIFY, "original.spv", "-o", "shader.spv"])
            run("revalidation", [BIN / "spirv-val", *VALIDATE, "shader.spv"])
        r["validated"] = True
        if args.naga:
            try:
                spv = (work / "shader.spv").read_bytes()
                r["naga"] = dict(lines(run("naga", [BIN / "inspect", "naga"], spv)))
                if args.metal:
                    compile_metal(work, r, "naga")
            except Failure:
                pass
        cross = r["cross"] = json.loads(run("cross", [BIN / "translate", "tier1" if args.tier1 else "cross"]))
        r["plan"] = plan(src, lower, cross)
        r["routes"] = {root["hash"]: roots.resolve(root, src, r["plan"]) for root in layouts}
        if args.metal:
            compile_metal(work, r, "cross")
    except Failure:
        pass
    r["artifacts"] = {p.name: sha(p.read_bytes()) for p in work.iterdir() if p.is_file()}
    write(work / "result.json", r)
    return r


def blob(directory, h):
    return directory / "blobs" / h[:2] / (h + ".bin")


def inventory(directory):
    text = subprocess.check_output([BIN / "inspect", "manifest", directory], text=True)
    (tag, digest, blobs), *records = lines(text)
    if tag != "digest":
        raise ValueError("missing manifest digest")
    recipes = {}
    for tag, key, *values in records:
        if tag == "targets":
            topology, samples, depth, *colors = map(int, values)
            recipes[key]["targets"] = dict(inputs=[], topology=topology, samples=samples, depth=depth, colors=colors)
        elif tag == "attribute":
            name, *numbers = values
            index, fmt, slot, offset, kind, step = map(int, numbers)
            recipes[key]["targets"]["inputs"].append(
                dict(semantic=name, index=index, format=fmt, slot=slot, offset=offset, kind=kind, step=step)
            )
        elif tag == "recipe":
            kind, root, *shaders = values
            row = dict(kind=kind, root=root, shaders=shaders)
            if not shaders or (key in recipes and any(recipes[key][k] != v for k, v in row.items())):
                raise ValueError("invalid or conflicting portable recipe")
            recipes[key] = row
        else:
            raise ValueError("unknown manifest record")
    layouts = {}
    for h in sorted({recipe["root"] for recipe in recipes.values()}):
        layouts[h] = read_root(blob(directory, h).read_bytes())
        if layouts[h]["hash"] != h:
            raise ValueError(f"root changed after manifest verification: {h}")
    return dict(digest=digest, verified_blobs=int(blobs), recipes=recipes, roots=layouts)


def totals(results):
    groups = defaultdict(Counter)
    for r in results:
        src = r.get("source", {})
        stage = src.get("profile", "unknown").split("_")[0]
        tags = [stage, "all"]
        if r.get("study", {}).get("shortlist"):
            tags.append("shortlist")
        if any(b["heap"] for b in r.get("lower", {}).get("bindings", [])):
            tags.append("direct_heap")
        if any(b["last"] == UNBOUNDED for b in src.get("ranges", [])):
            tags.append("unbounded_table")
        for tag in tags:
            g = groups[tag]
            g["inputs"] += 1
            for field in ("lower", "validated", "cross", "naga", "msc"):
                g[field] += int(field in r)
            for backend in ("cross", "naga"):
                g[backend + "_library"] += int(
                    backend + ".metallib" in r["artifacts"] and backend + "_metal" not in r["errors"]
                )
            g["matched_plan"] += int("plan" in r and not r["plan"]["issues"])
            routes = r.get("routes", {})
            g["matched_all_roots"] += int(
                bool(routes) and not r["plan"]["issues"] and all(not x["issues"] for x in routes.values())
            )
            if "plan" in r and not r["plan"]["issues"]:
                # Static counts across distinct stages, including unused permutations.
                # A projection of an unknown-length heap counts once, regardless of its population.
                rows = r["plan"]["resources"]
                sizes = int(r["plan"]["sizes_buffer"] is not None)
                g["top_level_slots"] += sum(b["slots"] for b in rows) + sizes
                g["sizes_tables"] += sizes
                g["heap_arrays"] += sum(b["heap"] for b in rows)
                g["table_arrays"] += sum(b["runtime_array"] and not b["heap"] for b in rows)
                g["packed_fixed_arrays"] += sum(b["argument_array"] and not b["runtime_array"] for b in rows)
            g["cross_metal_diagnostics"] += int("cross_metal" in r.get("diagnostics", {}))
            if "original.spv" in r["artifacts"] and r.get("validated"):
                g["changed_spirv"] += int(r["artifacts"]["original.spv"] != r["artifacts"]["shader.spv"])
            g.update("failed_" + phase for phase in r["errors"])
            g.update("crashed_" + phase for phase, err in r["errors"].items() if err.get("exit", 0) < 0)
    return groups


def environment(out):
    scratch = out / "scratch"
    scratch.mkdir()
    os.environ.update(
        TMPDIR=str(scratch),
        CLANG_MODULE_CACHE_PATH=str(scratch / "modules"),
        PORT_SHADER_CACHE=str(scratch / "shaders"),
        PORT_PSO_CACHE=str(scratch / "pso"),
        PORT_SHADER_CACHE_FALLBACK="0",
        PORT_SHADER_MANIFEST="0",
        PORT_PSO_MANIFEST="0",
    )


def provenance(args):
    if not STAMP.is_file() or json.loads(STAMP.read_text()) != inputs():
        raise SystemExit("Missing or outdated tools. Run build.py first.")
    versions = {
        "schema": 1,
        "sources": json.loads(PINS.read_text()),
        "validator": VALIDATE,
        "argument_buffers_tier": 1 if args.tier1 else 2,
        "optimizer": SIMPLIFY if args.simplify else [],
        "build_inputs": inputs(),
        "driver": {p.name: sha(p.read_bytes()) for p in HERE.glob("*.py")},
        "tools": {n: sha((BIN / n).read_bytes()) for n in ("inspect", "translate", "spirv-val", "spirv-opt")},
        "compare_naga": args.naga,
        "compare_msc_compute": args.msc,
    }
    if args.metal:
        versions["metal"] = METAL
        versions["compiler"] = subprocess.check_output(METAL[:4] + ["--version"], text=True).strip()
        versions["sdk"] = subprocess.check_output(["xcrun", "--sdk", "macosx", "--show-sdk-version"], text=True).strip()
    if args.dxc:
        versions["dxc"] = subprocess.check_output([args.dxc, "--version"], text=True).strip()
        versions["dxc_sha256"] = sha(Path(args.dxc).read_bytes())
    if args.msc:
        fingerprint, file = subprocess.check_output([BIN / "inspect", "converter"], input=b"").decode().splitlines()
        versions["msc"] = dict(fingerprint=fingerprint, sha256=sha(Path(file).read_bytes()))
    return versions


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    group = parser.add_mutually_exclusive_group(required=True)
    group.add_argument("--shader", type=Path, help="single DXBC container with one DXIL shader")
    group.add_argument("--manifest", type=Path, help="survey a records.p2m directory, counting rejected stages")
    parser.add_argument("--out", required=True, type=Path, help="fresh private output directory")
    parser.add_argument("--tier1", action="store_true", help="control without tier 2 descriptor arrays")
    parser.add_argument(
        "--simplify", action="store_true", help="run and revalidate one SPIRV-Tools simplification pass"
    )
    parser.add_argument("--metal", action="store_true", help="also build macOS 27 Metal 4 libraries")
    parser.add_argument("--naga", action="store_true", help="also feed validated SPIR-V to the repository Naga path")
    parser.add_argument("--msc", action="store_true", help="also build MSC automatic linear compute controls")
    parser.add_argument(
        "--root",
        type=Path,
        help="resolve one shader against this RTS0 or root container. With --msc also build the explicit-root control",
    )
    parser.add_argument("--dxc", metavar="EXE", help="also classify the original study's compute shortlist")
    parser.add_argument("--jobs", type=int, choices=range(1, 5), default=1, help="parallel offline conversions")
    args = parser.parse_args()
    if args.root and args.manifest:
        parser.error("manifest recipes already supply roots")
    if args.dxc:
        if not (exe := shutil.which(args.dxc)):
            parser.error("DXC executable missing")
        args.dxc = str(Path(exe).resolve())
    out = args.out.resolve()
    if args.manifest and out.is_relative_to(args.manifest.resolve()):
        parser.error("keep reports outside the input manifest")
    out.mkdir(parents=True, exist_ok=False)
    environment(out)
    write(out / "run.json", provenance(args))
    if args.shader:
        r = convert(args, out / "shader", args.shader)
        print(json.dumps(r, indent=2))
        if args.msc and "msc" not in r and "msc" not in r["errors"]:
            print("MSC control requires a compute shader", file=sys.stderr)
            return 1
        return int(
            bool(
                r["errors"]
                or r.get("plan", {}).get("issues")
                or any(layout["issues"] for layout in r.get("routes", {}).values())
            )
        )

    inv = inventory(args.manifest)
    write(out / "recipes.json", inv)
    by_shader = defaultdict(set)
    for recipe in inv["recipes"].values():
        for h in recipe["shaders"]:
            by_shader[h].add(recipe["root"])

    def one(h):
        layouts = [inv["roots"][k] for k in sorted(by_shader[h])]
        return convert(args, out / h, blob(args.manifest, h), h, layouts)

    with ThreadPoolExecutor(max_workers=args.jobs) as pool:
        results = list(pool.map(one, sorted(by_shader)))
    summary = {"digest": inv["digest"], "recipes": len(inv["recipes"]), "groups": totals(results)}
    write(out / "summary.json", summary)
    print(json.dumps(summary, indent=2))
    # A survey counts unsupported shaders and compiler rejections. Infrastructure
    # errors, unreadable inputs, crashes and timeouts must remain conspicuous.
    return int(
        any(
            phase in ("inspect", "dxc") or "timeout" in err or err.get("exit", 0) < 0
            for r in results
            for phase, err in r["errors"].items()
        )
    )


if __name__ == "__main__":
    sys.exit(main())
