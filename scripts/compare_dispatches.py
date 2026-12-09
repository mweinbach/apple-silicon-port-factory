#!/usr/bin/env python3
"""Compare two trusted check_dispatches.py result directories, including all failed comparisons."""

import argparse
from collections import Counter
import json
from pathlib import Path
import re
import sys

import check_dispatches as check
from check_dispatches import PHASES, require


def index(directory, require_pins):
    file = directory / "summary.json"
    batch = json.loads(file.read_bytes())
    require(batch["schema"] == "dispatch-checks.v1", "unknown batch format")
    require(re.fullmatch("[0-9a-f]{64}", batch["replay_sha256"]), "invalid replay hash")
    pinned = "evidence" in batch
    require(not pinned or batch["evidence"] == "dispatch-evidence.v1", "unknown evidence format")
    require(pinned or not require_pins, "historical batch has no evidence hashes")
    captures = {}
    for row in batch["captures"]:
        sha = row["sha256"]
        require(re.fullmatch("[0-9a-f]{64}", sha) and sha not in captures,
                "invalid or duplicate capture identity")
        require("diagnostic" not in row, f"{sha} has incomplete replay evidence")
        require(row["files"] and isinstance(row["files"], list), f"{sha} has no source")
        require(("evidence_sha256" in row) == pinned, f"{sha} inconsistent evidence format")
        captures[sha] = row
    require(captures and len(captures) == batch["distinct"], "wrong distinct count")
    require(sum(len(row["files"]) for row in captures.values()) == batch["files"],
            "wrong file count")
    counts = Counter(row["status"] for row in captures.values())
    require(dict(counts) == batch["counts"], "wrong status counts")
    changed = sum(row["status"] == "match" and row["build"]["candidate"]["changed_in_capture"] > 0
                  for row in captures.values())
    require(batch["matches_with_changed_bytes"] == changed and
            batch["matches_without_changed_bytes"] == counts["match"] - changed,
            "wrong productive match count")
    batch.pop("captures")
    return dict(batch, summary_sha256=check.digest(file), pinned=pinned), captures


def read_capture(directory, row):
    sha = row["sha256"]
    base = directory / sha
    pins = check.evidence_hashes(base)
    if "evidence_sha256" in row:
        require(row["evidence_sha256"] == pins, f"{sha} changed evidence")
    docs = {}
    for phase in PHASES:
        root = base / phase
        code = int((root / "exit").read_text())
        doc = check.read_comparison(root, code, phase == "validated")
        observed = check.outcome(doc)
        # Older summaries lack this count. The instrumented process log
        # still has to prove validation for every completed pipeline.
        if "evidence_sha256" not in row and "verified_pipelines" not in row[phase]:
            observed.pop("verified_pipelines")
        require(row[phase] == observed, f"{sha} inconsistent {phase} summary")
        docs[phase] = doc
    build = docs["build"]
    require(row.get("snapshot_checksum") == build.get("snapshot_checksum"),
            f"{sha} wrong snapshot checksum")
    require(row["artifact"] == build["candidate_artifact"], f"{sha} wrong artifact")
    require(row["miss_verified"] is True, f"{sha} missing negative control")
    status = check.verdict(*(docs[phase] for phase in PHASES))
    require(status == row["status"], f"{sha} inconsistent verdict")
    require(build["replay_device"] and all(
        d["replay_device"] == build["replay_device"] for d in docs.values()
    ), f"{sha} mixed devices")
    return docs


def changes(a, b):
    """Compare individual saved readbacks, preserving missing comparisons."""
    if a is None or b is None:
        return [] if a is b else [{"before_available": a is not None, "after_available": b is not None}]
    left, right = a["resources"], b["resources"]
    require(len(left) == len(right), "resource count changed")
    changed = []
    for x, y in zip(left, right):
        require(all(x.get(k) == y.get(k) for k in ("id", "bytes", "capture_extent", "changed_in_capture")),
                "resource identity or saved capture layout changed")
        # Older v1 reports predate the optional input comparison. Compare
        # every shared byte diagnostic and all hashes. Keep the distinction
        # between an absent diagnostic and a value of zero in describe().
        if ("byte_outcomes" in x) != ("byte_outcomes" in y):
            same = ({k: z for k, z in x.items() if k != "byte_outcomes"} ==
                    {k: z for k, z in y.items() if k != "byte_outcomes"})
        else:
            same = x == y
        if not same:
            changed.append(dict(id=x["id"], before=x, after=y))
    return changed


def repeat_changes(docs):
    """Separate ordinary replay drift from differences with instrumentation."""
    result = {}
    for phase in ("replay", "validated", "missing"):
        for who in ("recorded", "candidate"):
            if phase == "missing" and who == "candidate":
                continue
            baseline, repeat = docs["build"][who], docs[phase][who]
            if baseline is None or repeat is None:
                if baseline is not repeat:
                    result[f"{phase}/{who}"] = {"available": repeat is not None}
                continue
            resources = [r["id"] for r in changes(baseline, repeat)]
            if resources:
                result[f"{phase}/{who}"] = {"resources": resources}
    return result


def review(before, after, require_pins=False):
    a, left = index(before, require_pins)
    b, right = index(after, require_pins)
    require(left.keys() == right.keys(), "capture sets differ")
    rows = []
    for sha in sorted(left):
        old, new = left[sha], right[sha]
        prior, current = read_capture(before, old), read_capture(after, new)
        for key in ("capture", "replay_device"):
            require(prior["build"][key] == current["build"][key], f"{sha} changed {key}")
        if "snapshot_checksum" in old and "snapshot_checksum" in new:
            require(old["snapshot_checksum"] == new["snapshot_checksum"],
                    f"{sha} different snapshot payloads")
        delta = {}
        for phase in PHASES:
            for who in ("recorded", "candidate"):
                diff = changes(prior[phase][who], current[phase][who])
                if diff:
                    delta[f"{phase}/{who}"] = diff
        # The two compiler namespaces and compiled binaries may intentionally
        # differ. Keep all identities, errors and negative controls in view.
        def describe(row, docs):
            has_outcomes = any(
                "byte_outcomes" in r
                for d in docs.values() for key in ("recorded", "candidate")
                if d[key] is not None for r in d[key]["resources"]
            )
            return dict(changes_from_build=repeat_changes(docs), byte_outcomes_available=has_outcomes,
                        snapshot_checksum=row.get("snapshot_checksum"),
                        status=row["status"], namespace=row["namespace"], artifact=row["artifact"],
                        errors={p: row[p]["error"] for p in PHASES if row[p]["error"]})

        rows.append(dict(sha256=sha, device=current["build"]["replay_device"],
                         before=describe(old, prior), after=describe(new, current), readback_changes=delta))
    different = sum(bool(r["readback_changes"]) for r in rows)
    return dict(schema="dispatch-review.v1", before=a, after=b, captures=rows,
                captures_with_readback_changes=different,
                both_strict=all(s["matches_with_changed_bytes"] == len(rows) for s in (a, b)))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("before", type=Path)
    parser.add_argument("after", type=Path)
    parser.add_argument("--require-pins", action="store_true",
                        help="reject older summaries without hashes of each process report, log and exit")
    args = parser.parse_args()
    try:
        result = review(args.before, args.after, args.require_pins)
    except (OSError, ValueError, KeyError, TypeError, AttributeError) as exc:
        parser.error(str(exc))
    json.dump(result, sys.stdout, indent=2)
    print()
    return int(not result["both_strict"] or result["captures_with_readback_changes"] != 0)


if __name__ == "__main__":
    sys.exit(main())
