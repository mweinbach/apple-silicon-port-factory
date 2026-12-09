#!/usr/bin/env python3
"""Repeat a pinned native dispatch batch from its read-only libraries, one capture at a time."""

import argparse
from collections import Counter
import json
from pathlib import Path
import re
import sys

import check_dispatches as check
from check_dispatches import digest, require
import compare_dispatches as compare
import locate_dispatch as locate


def sources(files, rows):
    inputs = {}
    for file in files:
        source = file.resolve(strict=True)
        require(source.is_file(), f"expected a capture file: {file}")
        inputs.setdefault(digest(source), source)
    require(inputs.keys() == rows.keys(), "provide the exact checked capture set")
    return inputs


def library(batch, row):
    key = row["artifact"]["key"]
    namespace = row["namespace"]
    require(re.fullmatch("[0-9a-f]{32}", key)
            and re.fullmatch("pf2-native-[0-9a-f]{32}", namespace), "invalid native library identity")
    cache = batch / row["sha256"] / "libraries"
    entry = cache / namespace / key[:2] / (key + ".aw2s")
    require(entry.resolve(strict=True) == entry and entry.is_file(), "expected a regular library")
    return cache, entry


def series(inventory, original, doc, rc, pipelines, count, instrumented):
    """Preserve an error as a failed series, including any completed prefix in the raw report."""
    locate.same_capture(inventory, doc, "dispatch-repetitions.v1")
    require(doc["mode"] == "native" and locate.unsigned(doc["repetitions"]["requested"], 2) == count,
            "unexpected replay mode or count")
    for field in ("replay_device", "candidate_artifact", "recorded_skipped"):
        require(doc[field] == original[field], f"changed {field}")
    status = doc["status"]
    require(status in ("match", "mismatch", "error") and rc == int(status != "match"),
            "inconsistent replay exit or status")
    target = count * (1 if original["recorded_skipped"] else 2) if instrumented else 0
    result = dict(status=status, verified_pipelines=pipelines)
    if status == "error":
        require(doc["error"] and 0 <= pipelines <= target, "inconsistent replay error")
        return dict(result, error=doc["error"])
    require(pipelines == target, "incorrect number of validated pipelines")
    details = locate.repeated_locations(inventory, doc)
    sides = {}
    for name, side in details["sides"].items():
        prior = original[name]
        changed = None if prior is None else [r["id"] for r in compare.changes(prior, doc[name])]
        sides[name] = dict(stable=side["stable"], matches_capture=side["matches_capture"],
                           first_changed_resources_vs_batch=changed,
                           mismatches=[r["mismatches"] for r in side["runs"]],
                           drift_bytes=[r["drift_from_first"]["bytes"] for r in side["runs"][1:]])
    return dict(result, sides=sides)


def process(exe, source, work, env, player, options):
    rc = check.execute(exe, source, work, env, player, options)
    doc, pipelines = check.read_process(work, rc)
    return doc, rc, pipelines


def repeat(exe, batch, source, work, row, counts):
    original = compare.read_capture(batch, row)
    cache, entry = library(batch, row)
    pins = {entry: digest(entry), source: row["sha256"]}
    require(digest(source) == pins[source] and
            check.snapshot_checksum(source) == row["snapshot_checksum"], "capture changed")
    work.mkdir()
    empty = work / "empty"
    empty.mkdir()
    player, env = check.offline_player(cache, empty, row["namespace"])
    inventory, rc, pipelines = process(exe, source, work / "inventory", env, player, ["--inspect"])
    require(rc == pipelines == 0, "failed offline inspection")
    locate.same_capture(inventory, original["build"])
    phases = {}
    for phase, n in counts.items():
        debug = phase == "validated"
        args = ["--native", "--repeat", str(n)]
        observation = process(exe, source, work / phase, check.validated_environment(env) if debug else env,
                              player, args)
        phases[phase] = series(inventory, original[phase], *observation, n, debug)
    require(all(digest(file) == sha for file, sha in pins.items()), "capture or library changed")
    evidence = {
        f"{phase}/{file}": digest(work / phase / file)
        for phase in ("inventory", *counts) for file in ("report.json", "stderr", "exit")
    }
    statuses = {row["status"], *(p["status"] for p in phases.values())}
    status = "error" if "error" in statuses else "mismatch" if "mismatch" in statuses else "match"
    productive = status == "match" and row["build"]["candidate"]["changed_in_capture"] > 0
    return dict(status=status, original_status=row["status"], productive_match=productive,
                library_sha256=pins[entry], artifact=row["artifact"], namespace=row["namespace"],
                phases=phases, evidence_sha256=evidence)


def run(exe, batch, out, files, counts):
    origin, rows = compare.index(batch, require_pins=True)
    binary = digest(exe)
    require(binary == origin["replay_sha256"], "replay executable differs from checked batch")
    inputs = sources(files, rows)
    require(not out.is_relative_to(batch), "place new results outside the checked batch")
    out.mkdir(mode=0o700, parents=True)
    observations = []
    for sha, row in rows.items():
        try:
            result = repeat(exe, batch, inputs[sha], out / sha, row, counts)
        except (OSError, ValueError, KeyError, TypeError, AttributeError) as exc:
            result = dict(status="error", diagnostic=str(exc), productive_match=False)
        observations.append(dict(result, sha256=sha))
        print(result["status"], sha, result.get("diagnostic", ""), file=sys.stderr, flush=True)
    require(digest(exe) == binary and digest(batch / "summary.json") == origin["summary_sha256"],
            "executable or original batch changed")
    summary = dict(schema="dispatch-stability.v1", original_sha256=origin["summary_sha256"],
                   replay_sha256=binary, repetitions=counts, distinct=len(rows),
                   counts=dict(Counter(row["status"] for row in observations)),
                   productive_matches=sum(row["productive_match"] for row in observations),
                   captures=observations)
    (out / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
    return summary


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("bin", type=Path, help="directory containing the original d3d12-replay")
    parser.add_argument("batch", type=Path, help="trusted pinned check_dispatches.py results with libraries")
    parser.add_argument("out", type=Path, help="new private results directory")
    parser.add_argument("files", nargs="+", type=Path, help="the original capture files, in any order")
    for name, default in (("runs", 4), ("validated-runs", 3)):
        parser.add_argument("--" + name, type=int, choices=range(2, 33), metavar="N", default=default,
                            help=f"executions per kernel from 2 through 32 (default {default})")
    args = parser.parse_args()
    try:
        result = run(args.bin.resolve() / "d3d12-replay", args.batch.resolve(), args.out.resolve(),
                     args.files, dict(replay=args.runs, validated=args.validated_runs))
    except (OSError, ValueError, KeyError, TypeError, AttributeError) as exc:
        parser.error(str(exc))
    json.dump(result, sys.stdout, indent=2)
    print()
    return int(result["productive_matches"] != result["distinct"])


if __name__ == "__main__":
    sys.exit(main())
