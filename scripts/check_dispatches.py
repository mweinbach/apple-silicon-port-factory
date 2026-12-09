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


def snapshot_checksum(file):
    """Read the recorded checksum. Validation belongs to the snapshot decoder."""
    with file.open("rb") as stream:
        stream.seek(-16, os.SEEK_END)
        trailer = stream.read(16)
    require(len(trailer) == 16, "missing snapshot checksum")
    return f"{int.from_bytes(trailer, 'little'):032x}"


def validate_byte_outcomes(resource):
    """Check the disjoint partition for players that also compare against input."""
    counts = resource["byte_outcomes"]
    fields = {"all_equal", "reproduced_change", "changed_only_in_replay",
              "retained_input", "all_distinct"}
    require(isinstance(counts, dict) and counts.keys() == fields
            and all(type(n) is int and n >= 0 for n in counts.values()),
            "invalid three-way byte counts")
    missed = counts["retained_input"] + counts["all_distinct"]
    require(
        sum(counts.values()) == resource["bytes"]
        and counts["reproduced_change"] + missed == resource["changed_in_capture"]
        and counts["changed_only_in_replay"] == resource["mismatches_at_unchanged_bytes"]
        and counts["changed_only_in_replay"] + missed == resource["mismatches"],
        "three-way counts disagree with comparison",
    )


def validate_result(result):
    """Validate byte accounting before the report can contribute a match."""
    resources = result["resources"]
    require(isinstance(resources, list) and resources, "empty resource comparison")
    for i, resource in enumerate(resources):
        size = resource["bytes"]
        changed = resource["changed_in_capture"]
        different = resource["mismatches"]
        require(
            type(resource["id"]) is int and resource["id"] == i
            and all(type(x) is int for x in (size, changed, different))
            and 0 <= changed <= size
            and 0 <= different <= size,
            "invalid resource counts or order",
        )
        require(re.fullmatch("[0-9a-f]{32}", resource["actual_hash"]), "invalid readback hash")
        if "byte_outcomes" in resource:
            validate_byte_outcomes(resource)
        first = resource["first"]
        require((first is None) == (different == 0), "missing or spurious difference")
        if first is not None:
            require(
                all(type(first[k]) is int for k in ("offset", "expected", "actual"))
                and 0 <= first["offset"] <= size - different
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
                    all(type(span[k]) is int for k in ("start", "end", "runs"))
                    and 0 <= span["start"] < span["end"] <= size
                    and 1 <= runs <= count
                    and count + runs - 1 <= width
                    and (runs == 1) == (count == width),
                    "invalid byte extent",
                )
            unchanged = resource["mismatches_at_unchanged_bytes"]
            require(
                type(unchanged) is int and 0 <= unchanged <= size - changed
                and 0 <= different - unchanged <= changed,
                "inconsistent unchanged byte count",
            )
            if different:
                require(
                    resource["mismatch_extent"]["start"] == first["offset"],
                    "first difference disagrees with extent",
                )
    count = sum(r["mismatches"] for r in resources)
    require(
        all(type(result[k]) is int for k in ("total_mismatches", "retained_bytes", "changed_in_capture"))
        and count == result["total_mismatches"]
        and result["matched"] is (count == 0)
        and sum(r["bytes"] for r in resources) == result["retained_bytes"]
        and sum(r["changed_in_capture"] for r in resources) == result["changed_in_capture"],
        "inconsistent byte counts",
    )


def execute(exe, source, directory, env, player, options):
    directory.mkdir()
    cmd = [*player, exe, "--dispatch", source, *options, "--json"]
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
    return rc


def compare(exe, source, directory, env, player=()):
    rc = execute(exe, source, directory, env, player, ["--native"])
    return read_comparison(directory, rc, env["MTL_SHADER_VALIDATION"] == "1")


def read_process(directory, rc):
    """Validate Metal diagnostics independently of the JSON output."""
    report = directory / "report.json"
    label = directory.name
    validated = 0
    with (directory / "stderr").open("rb") as stream:
        for line in stream:
            if line.rstrip() == b"dispatch replay: verified Metal shader validation on compute pipeline":
                validated += 1
            require(
                not re.search(
                    rb"validation (?:error|failed)|MTLCommandBufferErrorDomain|"
                    rb"failed assertion|Invalid Metal usage|Error detected in dispatch",
                    line, re.I,
                ),
                f"{label} reported a Metal validation or command buffer error",
            )
    require(report.stat().st_size, f"{label} exited {rc} without a report")
    doc = json.loads(report.read_bytes())
    return doc, validated


def read_comparison(directory, rc, instrumented):
    """Check the process result against the PSOs and comparisons it completed."""
    label = directory.name
    doc, validated = read_process(directory, rc)
    require(doc["schema"] == "dispatch-comparison.v1", "unknown replay report")
    status = doc["status"]
    require(status in ("match", "mismatch", "error"), f"unknown status {status}")
    require(rc == int(status != "match"), f"{label} reported {status} but exited {rc}")
    require(doc["mode"] == "native", "expected strict native replay")
    if "snapshot_checksum" in doc:
        value = doc["snapshot_checksum"]
        require(isinstance(value, str) and re.fullmatch("[0-9a-f]{32}", value),
                "invalid snapshot checksum")
    require(type(doc["recorded_skipped"]) is bool, "invalid reference flag")
    require((status == "error") == bool(doc["error"]), "inconsistent error diagnostic")
    for name in ("recorded", "candidate"):
        if doc[name] is not None:
            validate_result(doc[name])
    if instrumented:
        # Failed admission can stop after PSO creation. Every completed
        # comparison still needs a checked, instrumented compute pipeline.
        completed = sum(doc[k] is not None for k in ("recorded", "candidate"))
        require(
            completed <= validated <= 2 if status == "error" else validated == completed,
            f"{label} lacks per-pipeline shader validation evidence",
        )
    else:
        require(not validated, f"{label} unexpectedly used shader validation")
    if status != "error":
        recorded = doc["recorded"]
        require(
            (recorded is None) == doc["recorded_skipped"]
            and doc["recorded_skipped"] is doc["capture"]["guarded_native_required"],
            "inconsistent reference selection",
        )
        require(doc["candidate"] is not None, "missing native result")
        results = [doc["candidate"]] + ([] if recorded is None else [recorded])
        require(
            (status == "match") == all(r["matched"] for r in results),
            "inconsistent comparison status",
        )
    # Derived from the process log, independent of the executable's JSON.
    doc["verified_pipelines"] = validated
    return doc


def outcome(doc):
    result = dict(
        status=doc["status"],
        error=doc["error"],
        recorded_skipped=doc["recorded_skipped"],
        verified_pipelines=doc["verified_pipelines"],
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


def build_environment(cache, empty):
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
        MTL_SHADER_VALIDATION="0",
    )
    return env


def offline_player(cache, empty, namespace):
    env = build_environment(cache, empty)
    # Keep device caches separate. Deny all players write access to the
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
    return player, env


def validated_environment(env):
    return dict(
        env,
        MTL_SHADER_VALIDATION="1",
        MTL_SHADER_VALIDATION_ENABLE_ERROR_REPORTING="1",
        MTL_SHADER_VALIDATION_REPORT_TO_STDERR="1",
        MTL_SHADER_VALIDATION_ABORT_ON_FAULT="1",
    )


def check(exe, out, row):
    source = Path(row["files"][0])
    directory = out / row["sha256"]
    directory.mkdir()
    cache, empty = directory / "libraries", directory / "empty"
    cache.mkdir()
    empty.mkdir()
    env = build_environment(cache, empty)
    cold = compare(exe, source, directory / "build", env)
    row["build"] = outcome(cold)
    if "snapshot_checksum" in cold:
        row["snapshot_checksum"] = snapshot_checksum(source)
        require(cold["snapshot_checksum"] == row["snapshot_checksum"],
                "build did not read the expected snapshot")
    artifact = row["artifact"] = cold["candidate_artifact"]
    require(artifact, cold["error"] or "no native artifact")
    require(
        artifact["producer"] in ("native-dxil", "native-dxbc"), "unexpected producer"
    )
    key = artifact["key"]
    entries = list(cache.glob(f"pf2-native-*/{key[:2]}/{key}.aw2s"))
    require(len(entries) == 1, "expected one native cache entry for the reported key")
    namespace = row["namespace"] = entries[0].parents[1].name

    player, env = offline_player(cache, empty, namespace)
    warm = compare(exe, source, directory / "replay", env, player)
    row["replay"] = outcome(warm)
    # Instrumentation can change floating-point lowering. Preserve a pair
    # with the original descriptor and repeat in a separate debug process
    # against the exact same persisted library and original postimages.
    debug_env = validated_environment(env)
    # Preserve the independent miss check even if Metal rejects or aborts
    # an instrumented kernel before the diagnostic player can print JSON.
    missing = compare(
        exe, source, directory / "missing", dict(env, PORT_SHADER_CACHE=str(empty)), player
    )
    row["missing"] = outcome(missing)
    row["miss_verified"] = verified_miss(missing, key)
    debug = compare(exe, source, directory / "validated", debug_env, player)
    row["validated"] = outcome(debug)
    row["evidence_sha256"] = evidence_hashes(directory)
    require(
        all(digest(Path(p)) == row["sha256"] for p in row["files"]), "input changed"
    )
    return verdict(cold, warm, debug, missing)


PHASES = ("build", "replay", "validated", "missing")


def evidence_hashes(directory):
    """Pin the raw readback reports, process exits and independent validation logs."""
    return {
        f"{phase}/{file}": digest(directory / phase / file)
        for phase in PHASES for file in ("report.json", "stderr", "exit")
    }


def verified_miss(missing, key):
    return (
        missing["status"] == "error"
        and missing["candidate_artifact"] is None
        and missing["candidate"] is None
        and re.fullmatch("[0-9a-f]{32}", key) is not None
        and re.search(rf"precompiled shader cache miss for key {key}\b", missing["error"] or "") is not None
    )


def verdict(cold, warm, debug, missing):
    """Use the same strict verdict for live checks and relocated batch review."""
    artifact = cold["candidate_artifact"]
    require(artifact and artifact["producer"] in ("native-dxil", "native-dxbc"),
            "no native artifact")
    require(verified_miss(missing, artifact["key"]),
            "empty store did not reject the exact shader key")
    require(
        warm["candidate_artifact"] == debug["candidate_artifact"] == artifact,
        "player artifact differs from the build",
    )
    require(
        cold["capture"] == warm["capture"] == debug["capture"] == missing["capture"],
        "capture identity changed",
    )
    require(all(d.get("snapshot_checksum") == cold.get("snapshot_checksum")
                for d in (warm, debug, missing)), "different snapshot payloads")
    require(
        cold["recorded_skipped"] == warm["recorded_skipped"] == debug["recorded_skipped"],
        "reference selection changed",
    )
    # The postimage used for each comparison must describe the same capture,
    # including in a reference run that precedes an expected shader cache miss.
    layout = None
    matched_hashes = {}
    outcomes_available = None
    classifications = {}
    for doc in (cold, warm, debug, missing):
        for name in ("recorded", "candidate"):
            if doc[name] is not None:
                current = [
                    (r["bytes"], r["changed_in_capture"], r.get("capture_extent"))
                    for r in doc[name]["resources"]
                ]
                require(layout is None or layout == current, "capture byte counts changed")
                layout = current
                # Two matches against the same retained resource must have
                # identical bytes, even if some other resource mismatched.
                for resource in doc[name]["resources"]:
                    available = "byte_outcomes" in resource
                    require(outcomes_available in (None, available),
                            "inconsistent three-way reporting")
                    outcomes_available = available
                    if available:
                        k = (resource["id"], resource["actual_hash"])
                        counts = resource["byte_outcomes"]
                        require(classifications.setdefault(k, counts) == counts,
                                "same readback has different three-way counts")
                    if resource["mismatches"] == 0:
                        h = resource["actual_hash"]
                        require(matched_hashes.setdefault(resource["id"], h) == h,
                                "contradictory hashes for a matching resource")
    # Preserve all strict results, including instrumented-only differences.
    statuses = {cold["status"], warm["status"], debug["status"]}
    if "error" in statuses:
        return "error"
    # This player still executes the recorded reference when available.
    # A bad readback remains a mismatch even beside an expected cache miss.
    require(
        (missing["recorded"] is None) == cold["recorded_skipped"]
        and missing["recorded_skipped"] == cold["recorded_skipped"],
        "empty store changed reference selection",
    )
    if missing["recorded"] is not None and not missing["recorded"]["matched"]:
        return "mismatch"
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
        evidence="dispatch-evidence.v1",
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
