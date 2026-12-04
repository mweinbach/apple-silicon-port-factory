"""Load named Metal entries and build pipelines serially, without encoding a draw or dispatch."""

import argparse
from collections import Counter, defaultdict
import json
from pathlib import Path

from bindings import compute_issues, reflection_issues, varying_issues, vertex_attributes
from build import BIN
from compare import environment, sha, write
from verify import DriverFailure, Rejected, function, gpu, load, require


def entries(survey, rows, out, run):
    # In particular, successful Naga module emission can omit a rejected
    # entry. A valid MTLB header doesn't answer this question.
    funcs = {}
    counts = defaultdict(Counter)
    missing = []
    for h, r in rows.items():
        for backend in ("cross", "naga"):
            if backend in r and backend + "_metal" not in r["errors"]:
                funcs[backend, h] = function(survey / h, backend)
    keys = sorted(funcs)
    for i in range(0, len(keys), 32):
        batch = keys[i : i + 32]
        result = run({"entries": [funcs[k] for k in batch]}, f"entries-{i}")
        require(len(result["found"]) == len(batch), "incomplete entry probe")
        for (backend, h), ok in zip(batch, result["found"]):
            stage = rows[h]["source"]["profile"].split("_")[0]
            for group in (backend, backend + "_" + stage):
                counts[group]["libraries"] += 1
                counts[group]["named"] += int(ok)
            if not ok:
                missing.append((backend, h))
                del funcs[backend, h]
    write(out / "entries.json", {"counts": counts, "missing": missing})
    return funcs, counts


def select(recipe, rows, funcs):
    """Return a unique probe key or a precise exclusion. Only link ordinary VS/PS pairs."""
    kind = recipe["kind"]
    shaders = tuple(recipe["shaders"])
    if kind not in ("compute", "graphics"):
        return "other_pipeline"
    if any(("cross", h) not in funcs for h in shaders):
        return "no_named_library"
    if kind == "compute":
        require(len(shaders) == 1 and rows[shaders[0]]["cross"]["model"] == "GLCompute", "compute stage mismatch")
        return ("cross_compute", shaders, "{}")
    if len(shaders) != 2:
        return "no_pair"
    vs, ps = (rows[h] for h in shaders)
    require(vs["cross"]["model"] == "Vertex" and ps["cross"]["model"] == "Fragment", "graphics stage mismatch")
    targets = recipe["targets"]
    if targets["samples"] != 1:
        return "multisample"
    if varying_issues(vs, ps):
        return "varying_mismatch"
    try:
        attrs = vertex_attributes(vs, targets["inputs"])
    except ValueError as e:
        return str(e)
    state = dict(colors=targets["colors"], topology=targets["topology"], attributes=attrs)
    return ("cross_graphics", shaders, json.dumps(state, sort_keys=True))


def probe(key, recipes, rows, funcs, run, label):
    kind, shaders, state = key
    state = json.loads(state)
    graphics = kind == "cross_graphics"
    naga = kind == "naga_compute"
    result = dict(kind=kind, shaders=shaders, recipes=list(recipes), created=False, **state)
    if graphics:
        vs, ps = shaders
        job = dict(vertex=funcs["cross", vs], fragment=funcs["cross", ps], **state)
    else:
        job = dict(compute=funcs["naga" if naga else "cross", shaders[0]])
    try:
        device = run(job, label)
    except Rejected as error:
        result["error"] = str(error)
        return result
    except DriverFailure as error:
        result["driver_failure"] = str(error)
        return result
    result.update(created=True, metal=device)
    issues = [] if graphics else compute_issues(rows[shaders[0]], device)
    if not naga:
        for i, h in enumerate(shaders):
            plan = rows[h]["plan"]
            issues.extend(plan["issues"])
            if any(b["argument_array"] for b in plan["resources"]) and not device["tier2"]:
                issues.append("tier 2 required")
            reflected = device[("vertex_bindings", "fragment_bindings")[i] if graphics else "bindings"]
            attrs = state["attributes"] if graphics and i == 0 else ()
            issues.extend(reflection_issues(plan, reflected, attrs))
        result["matching_recipes"] = [
            k
            for k, recipe in recipes.items()
            if not issues and all(not rows[h]["routes"][recipe["root"]]["issues"] for h in shaders)
        ]
    result["issues"] = issues
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--survey", required=True, type=Path, help="completed compare.py --manifest --metal output")
    parser.add_argument("--out", required=True, type=Path, help="fresh private output directory")
    args = parser.parse_args()
    survey, out = args.survey.resolve(), args.out.resolve()
    run_file = survey / "run.json"
    require("metal" in json.loads(run_file.read_text()), "survey needs --metal")
    inv = json.loads((survey / "recipes.json").read_text())
    require(json.loads((survey / "summary.json").read_text())["digest"] == inv["digest"], "survey digest mismatch")
    rows = {h: load(survey / h) for h in sorted({s for r in inv["recipes"].values() for s in r["shaders"]})}
    require(all(r["source"]["hash"] == h for h, r in rows.items()), "wrong shader in survey")
    out.mkdir(parents=True)
    environment(out)
    device = gpu({"device_only": True}, out / "device.metal.log")

    def run(job, label):
        data = gpu(job, out / (label + ".metal.log"))
        require(data["registry_id"] == device["registry_id"], "device changed during probe")
        return data

    funcs, counts = entries(survey, rows, out, run)
    jobs = defaultdict(dict)
    skipped = {}
    for k, recipe in inv["recipes"].items():
        selected = select(recipe, rows, funcs)
        if isinstance(selected, str):
            skipped[k] = selected
        else:
            jobs[selected][k] = recipe
        if recipe["kind"] == "compute" and ("naga", recipe["shaders"][0]) in funcs:
            jobs["naga_compute", tuple(recipe["shaders"]), "{}"][k] = recipe
    write(out / "skipped.json", skipped)
    totals = defaultdict(Counter)
    for i, (key, recipes) in enumerate(sorted(jobs.items())):
        label = f"pipeline-{i}"
        r = probe(key, recipes, rows, funcs, run, label)
        write(out / (label + ".json"), r)
        g = totals[key[0]]
        g["attempted"] += 1
        g["created"] += int(r["created"])
        g["driver_failures"] += int("driver_failure" in r)
        g["recipes_probed"] += len(recipes)
        if key[0].startswith("cross"):
            g["matched_slots_and_limits"] += int(r["created"] and not r["issues"])
            g["matched_recipe_routes"] += len(r.get("matching_recipes", []))
    require(any(g["created"] for g in totals.values()), "no pipelines created, see probe records")
    summary = dict(
        schema=1,
        device=device,
        digest=inv["digest"],
        run_sha256=sha(run_file.read_bytes()),
        gpu_sha256=sha((BIN / "gpu").read_bytes()),
        entries=counts,
        pipelines=totals,
        skipped_cross_recipes=Counter(skipped.values()),
        dispatched=0,
    )
    write(out / "summary.json", summary)
    print(json.dumps(summary, indent=2))
    if any(g["driver_failures"] for g in totals.values()):
        raise SystemExit("Metal driver failures recorded. Inspect pipeline logs.")


if __name__ == "__main__":
    main()
