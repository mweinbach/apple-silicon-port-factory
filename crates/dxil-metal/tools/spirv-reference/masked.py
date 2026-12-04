"""Retry rejected graphics recipes with recorded color masks. Never replace the baseline."""

import argparse
from collections import Counter
import json
from pathlib import Path
import subprocess

from build import BIN, PINS, STAMP, inputs
from compare import MASKED_RGB, METAL, environment, lines, masked_variant, sha, write
from probe import probe, select
from verify import function, gpu, load, require


def states(manifest, digest):
    text = subprocess.check_output([BIN / "inspect", "masks", manifest], text=True)
    (tag, actual, _), *records = lines(text)
    require(tag == "digest" and actual == digest, "wrong manifest for mask probe")
    result = {}
    for tag, key, *values in records:
        require(tag == "mask" and len(values) == len(MASKED_RGB), "invalid mask record")
        state = dict(zip(MASKED_RGB, map(int, values)))
        require(key not in result or result[key] == state, "conflicting color state")
        result[key] = state
    return result


def retry(survey, dest, recipe_key, recipe, state, registry):
    vs, ps = recipe["shaders"]
    rows = {h: load(survey / h) for h in (vs, ps)}
    require(all(r["source"]["hash"] == h for h, r in rows.items()), "survey stage mismatch")
    funcs = {("cross", h): function(survey / h) for h in rows}
    key = select(recipe, rows, funcs)
    require(not isinstance(key, str) and key[0] == "cross_graphics", "expected a probed VS/PS pair")
    args = json.loads(key[2])
    require(args["colors"] == [state["format"]] and state["samples"] == 1, "color target mismatch")
    args["write_mask"] = state["write_mask"]
    key = key[0], key[1], json.dumps(args, sort_keys=True)

    def run(job, label):
        data = gpu(job, dest / (label + ".metal.log"))
        require(data["registry_id"] == registry, "device changed during mask probe")
        return data

    def link(label):
        result = probe(key, {recipe_key: recipe}, rows, funcs, run, label)
        write(dest / (label + ".json"), result)
        require("driver_failure" not in result, f"Metal driver failure in {dest}")
        return result

    if link("original")["created"]:
        return "original_with_mask_created"
    if state != MASKED_RGB:
        return "excluded_color_state"
    if any(r["plan"]["issues"] or r["routes"][recipe["root"]]["issues"] for r in rows.values()):
        return "excluded_bindings"
    work = dest / "fragment"
    variant = masked_variant(survey / ps, work, state)
    if variant["errors"]:
        for error in variant["errors"].values():
            require(error.get("exit", -1) > 0, f"compiler crash or timeout in {work}")
        return "variant_compile_rejected"
    funcs["cross", ps] = function(work, masked_state=state)
    result = link("widened")
    if not result["created"]:
        return "variant_link_rejected"
    return "variant_matched" if result["matching_recipes"] else "variant_binding_mismatch"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--manifest", type=Path, required=True, help="original records.p2m directory")
    parser.add_argument("--survey", type=Path, required=True, help="tier 2 compare.py --manifest --metal output")
    parser.add_argument("--probe", type=Path, required=True, help="completed probe.py output for the survey")
    parser.add_argument("--out", type=Path, required=True, help="fresh private output directory")
    args = parser.parse_args()
    survey, baseline, out = args.survey.resolve(), args.probe.resolve(), args.out.resolve()
    require(not out.is_relative_to(args.manifest.resolve()), "keep output outside the manifest")
    require(json.loads(STAMP.read_text()) == inputs(), "rebuild the offline tools first")
    parent = (survey / "run.json").read_bytes()
    original = json.loads(parent)
    require(original["argument_buffers_tier"] == 2 and original["metal"] == METAL, "need tier 2 and matching flags")
    require(original["sources"] == json.loads(PINS.read_text()), "different compiler pins")
    inv = json.loads((survey / "recipes.json").read_text())
    summary = json.loads((baseline / "summary.json").read_text())
    require(summary["run_sha256"] == sha(parent) and summary["digest"] == inv["digest"], "unrelated baseline")
    state = states(args.manifest, inv["digest"])
    out.mkdir(parents=True)
    environment(out)
    device = gpu({"device_only": True}, out / "device.metal.log")
    require(device["registry_id"] == summary["device"]["registry_id"], "use the original device")
    compiler = subprocess.check_output(METAL[:4] + ["--version"], text=True).strip()
    require(compiler == original["compiler"], "Metal compiler differs from baseline")
    results = {}
    jobs = 0
    for file in sorted(baseline.glob("pipeline-*.json")):
        base = json.loads(file.read_text())
        if base["kind"] != "cross_graphics":
            continue
        jobs += 1
        require("driver_failure" not in base, "resolve baseline driver failures first")
        if base["created"]:
            continue
        for key in base["recipes"]:
            recipe = inv["recipes"][key]
            require(recipe["shaders"] == base["shaders"] and key not in results, "invalid baseline recipe")
            if key not in state:
                results[key] = "excluded_attachment_count"
                continue
            dest = out / key
            dest.mkdir()
            write(dest / "state.json", dict(recipe=key, baseline=file.name, color=state[key]))
            results[key] = retry(survey, dest, key, recipe, state[key], device["registry_id"])
    require(jobs == summary["pipelines"].get("cross_graphics", {}).get("attempted", 0), "incomplete baseline")
    write(out / "recipes.json", results)
    report = dict(
        schema=1,
        digest=inv["digest"],
        run_sha256=sha(parent),
        tools={n: sha((BIN / n).read_bytes()) for n in ("inspect", "translate", "spirv-val", "gpu")},
        device=device,
        rejected_recipes=len(results),
        outcomes=Counter(results.values()),
        dispatched=0,
        runtime_approved=False,
    )
    write(out / "summary.json", report)
    print(json.dumps(report, indent=2))


if __name__ == "__main__":
    main()
