#!/usr/bin/env python3
"""Compare trusted D3D12 dispatch captures with a native build and a fresh player."""

import argparse
from collections import Counter
import hashlib
import json
import os
import re
from pathlib import Path
import subprocess
import sys


def digest(file):
    h = hashlib.sha256()
    with file.open("rb") as stream:
        for block in iter(lambda: stream.read(1024 * 1024), b""):
            h.update(block)
    return h.hexdigest()


def require(condition, message):
    if not condition:
        raise ValueError(message)


def validate_result(result):
    """Validate byte accounting before the report can contribute a match."""
    resources = result["resources"]
    require(isinstance(resources, list) and resources, "empty resource comparison")
    for i, resource in enumerate(resources):
        size = resource["bytes"]
        changed = resource["changed_in_capture"]
        different = resource["mismatches"]
        require(
            resource["id"] == i
            and all(type(x) is int for x in (size, changed, different))
            and 0 <= changed <= size
            and 0 <= different <= size,
            "invalid resource counts or order",
        )
        first = resource["first"]
        require((first is None) == (different == 0), "missing or spurious difference")
        if first is not None:
            require(
                0 <= first["offset"] <= size - different
                and 0 <= first["expected"] <= 255
                and 0 <= first["actual"] <= 255
                and first["expected"] != first["actual"],
                "invalid first difference",
            )
        # Older v1 players lack extents. When supplied, both summaries must
        # agree with their counts and with the original first difference.
        if "capture_extent" in resource or "mismatch_extent" in resource:
            for key, count in (("capture_extent", changed), ("mismatch_extent", different)):
                span = resource[key]
                require((span is None) == (count == 0), "invalid empty extent")
                if span is None:
                    continue
                width = span["end"] - span["start"]
                runs = span["runs"]
                require(
                    0 <= span["start"] < span["end"] <= size
                    and 1 <= runs <= count
                    and count + runs - 1 <= width
                    and (runs == 1) == (count == width),
                    "invalid byte extent",
                )
            unchanged = resource["mismatches_at_unchanged_bytes"]
            require(
                0 <= unchanged <= size - changed and 0 <= different - unchanged <= changed,
                "inconsistent unchanged byte count",
            )
            if different:
                require(
                    resource["mismatch_extent"]["start"] == first["offset"],
                    "first difference disagrees with extent",
                )
    count = sum(r["mismatches"] for r in resources)
    require(
        count == result["total_mismatches"]
        and result["matched"] is (count == 0)
        and sum(r["bytes"] for r in resources) == result["retained_bytes"]
        and sum(r["changed_in_capture"] for r in resources) == result["changed_in_capture"],
        "inconsistent byte counts",
    )


def compare(exe, source, directory, env, player=()):
    directory.mkdir()
    cmd = [*player, exe, "--dispatch", source, "--native", "--json"]
    report = directory / "report.json"
    with report.open("xb") as stdout, (directory / "stderr").open("xb") as stderr:
        rc = subprocess.run(
            cmd,
            env=dict(env, HOME=str(directory), PORT_PSO_CACHE=str(directory / "pso")),
            cwd=directory,
            stdout=stdout,
            stderr=stderr,
        ).returncode
    (directory / "exit").write_text(f"{rc}\n")
    label = directory.name
    require(report.stat().st_size, f"{label} exited {rc} without a report")
    with (directory / "stderr").open("rb") as stream:
        for line in stream:
            require(
                not re.search(
                    rb"validation (?:error|failed)|MTLCommandBufferErrorDomain|failed assertion",
                    line, re.I,
                ),
                f"{label} reported a Metal validation or command buffer error",
            )
    doc = json.loads(report.read_bytes())
    require(doc["schema"] == "dispatch-comparison.v1", "unknown replay report")
    status = doc["status"]
    require(status in ("match", "mismatch", "error"), f"unknown status {status}")
    require(rc == int(status != "match"), f"{label} reported {status} but exited {rc}")
    require(doc["mode"] == "native", "expected strict native replay")
    require((status == "error") == bool(doc["error"]), "inconsistent error diagnostic")
    for name in ("recorded", "candidate"):
        if doc[name] is not None:
            validate_result(doc[name])
    if status != "error":
        recorded = doc["recorded"]
        require(
            (recorded is None) == doc["recorded_skipped"]
            and doc["recorded_skipped"] == doc["capture"]["guarded_native_required"],
            "inconsistent reference selection",
        )
        require(doc["candidate"] is not None, "missing native result")
        results = [doc["candidate"]] + ([] if recorded is None else [recorded])
        require(
            (status == "match") == all(r["matched"] for r in results),
            "inconsistent comparison status",
        )
    return doc


def outcome(doc):
    result = dict(
        status=doc["status"],
        error=doc["error"],
        recorded_skipped=doc["recorded_skipped"],
    )
    for name in ("recorded", "candidate"):
        comparison = doc[name]
        result[name] = (
            None
            if comparison is None
            else {
                k: comparison[k]
                for k in ("matched", "total_mismatches", "changed_in_capture")
            }
        )
    return result


def check(exe, out, row):
    source = Path(row["files"][0])
    directory = out / row["sha256"]
    directory.mkdir()
    cache, empty = directory / "libraries", directory / "empty"
    cache.mkdir()
    empty.mkdir()
    env = {
        k: v
        for k, v in os.environ.items()
        if not k.startswith(("PORT_", "AW2_", "MTL_"))
    }
    env.update(
        PORT_SHADER_COMPILER="native",
        PORT_SHADER_BACKEND="inprocess",
        PORT_SHADER_CACHE=str(cache),
        PORT_SHADER_CACHE_FALLBACK="0",
        METAL_IRCONVERTER_DYLIB=str(empty / "msc"),
        AW2_DXILCONV=str(empty / "dxilconv"),
        MTL_DEBUG_LAYER="1",
        MTL_SHADER_VALIDATION="1",
        MTL_SHADER_VALIDATION_REPORT_TO_STDERR="1",
        MTL_SHADER_VALIDATION_ABORT_ON_FAULT="1",
    )
    cold = compare(exe, source, directory / "build", env)
    row["build"] = outcome(cold)
    artifact = row["artifact"] = cold["candidate_artifact"]
    require(artifact, cold["error"] or "no native artifact")
    require(
        artifact["producer"] in ("native-dxil", "native-dxbc"), "unexpected producer"
    )
    key = artifact["key"]
    entries = list(cache.glob(f"pf2-native-*/{key[:2]}/{key}.aw2s"))
    require(len(entries) == 1, "expected one native cache entry for the reported key")
    namespace = row["namespace"] = entries[0].parents[1].name

    # Keep device caches separate. Deny both players write access to the
    # shader stores and access to the tools used to produce the library.
    policy = r"""(version 1) (allow default)
        (deny network-outbound (remote ip "*:*"))
        (deny file-write* (subpath (param "CACHE")) (subpath (param "EMPTY")))
        (deny file-read* (regex #"/lib(metalirconverter|dxilconv)([.][^/]*)?[.]dylib$"))
        (deny process-exec* (regex #"/(metal|metal-ar|metal-tt|metallib|metal-shaderconverter|xcrun|dxil-metald|dxilconv|dxc)$"))"""
    player = [
        "/usr/bin/sandbox-exec",
        "-D",
        f"CACHE={cache}",
        "-D",
        f"EMPTY={empty}",
        "-p",
        policy,
    ]
    env.update(
        PORT_SHADER_BACKEND="cache-only",
        PORT_SHADER_FINGERPRINT=namespace,
        PATH=str(empty),
    )
    warm = compare(exe, source, directory / "replay", env, player)
    row["replay"] = outcome(warm)
    env["PORT_SHADER_CACHE"] = str(empty)
    missing = compare(exe, source, directory / "missing", env, player)
    row["missing"] = outcome(missing)
    row["miss_verified"] = (
        missing["status"] == "error"
        and missing["candidate_artifact"] is None
        and missing["candidate"] is None
        and f"precompiled shader cache miss for key {key}" in (missing["error"] or "")
    )
    require(row["miss_verified"], "empty store did not reject the exact shader key")
    require(
        warm["candidate_artifact"] == artifact, "player artifact differs from the build"
    )
    require(
        cold["capture"] == warm["capture"] == missing["capture"],
        "capture identity changed",
    )
    require(
        cold["recorded_skipped"] == warm["recorded_skipped"],
        "reference selection changed",
    )
    require(
        all(digest(Path(p)) == row["sha256"] for p in row["files"]), "input changed"
    )
    # The postimage used for each comparison must describe the same capture,
    # including in a reference run that precedes an expected shader cache miss.
    layout = None
    for doc in (cold, warm, missing):
        for name in ("recorded", "candidate"):
            if doc[name] is not None:
                current = [
                    (r["bytes"], r["changed_in_capture"], r.get("capture_extent"))
                    for r in doc[name]["resources"]
                ]
                require(layout is None or layout == current, "capture byte counts changed")
                layout = current
    # A repeat may differ even when both attempts fail. Keep both full
    # comparisons. Agreement between two wrong results earns no match.
    statuses = {cold["status"], warm["status"]}
    if "error" in statuses:
        return "error"
    return "mismatch" if "mismatch" in statuses else "match"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("bin", type=Path, help="directory containing d3d12-replay")
    parser.add_argument("out", type=Path, help="new private results directory")
    parser.add_argument(
        "files", type=Path, nargs="+", help="trusted dispatch capture files"
    )
    args = parser.parse_args()
    exe = args.bin.resolve() / "d3d12-replay"
    out = args.out.resolve()
    rows = {}
    try:
        binary = digest(exe)
        for file in args.files:
            sha = digest(file)
            rows.setdefault(sha, dict(sha256=sha, files=[]))["files"].append(
                str(file.resolve())
            )
        out.mkdir(mode=0o700, parents=True)
    except OSError as exc:
        parser.error(str(exc))
    for row in rows.values():
        try:
            row["status"] = check(exe, out, row)
        except (OSError, ValueError, KeyError, TypeError, AttributeError) as exc:
            row.update(status="error", diagnostic=str(exc))
        print(row["status"], row["files"][0], flush=True, file=sys.stderr)
    counts = Counter(row["status"] for row in rows.values())
    changed_matches = sum(
        row["status"] == "match" and row["build"]["candidate"]["changed_in_capture"] > 0
        for row in rows.values()
    )
    summary = dict(
        schema="dispatch-checks.v1",
        matches_with_changed_bytes=changed_matches,
        matches_without_changed_bytes=counts["match"] - changed_matches,
        replay_sha256=binary,
        files=len(args.files),
        distinct=len(rows),
        counts=counts,
        captures=list(rows.values()),
    )
    report = json.dumps(summary, indent=2) + "\n"
    (out / "summary.json").write_text(report)
    sys.stdout.write(report)
    # Preserve the strict byte verdict. A no-op could match an unchanged
    # postimage, so that input cannot qualify a batch on its own or in a mix.
    return int(changed_matches != len(rows))


if __name__ == "__main__":
    sys.exit(main())
