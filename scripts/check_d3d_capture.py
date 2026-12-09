#!/usr/bin/env python3
"""Build and check a private Direct3D capture on a Metal 4 Mac."""

import argparse
import hashlib
import json
import os
import re
from pathlib import Path
import subprocess


def require(condition, message):
    if not condition:
        raise ValueError(message)


def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def rows_sha256(rows):
    """Hash ordered report rows without another full copy of the inventory."""
    digest = hashlib.sha256()
    for row in rows:
        digest.update(json.dumps(
            row, sort_keys=True, separators=(",", ":"), allow_nan=False
        ).encode("ascii"))
        digest.update(b"\n")
    return digest.hexdigest()


def stage_rows(report):
    """Select only contract-checked native DXBC and DXIL exports."""
    require(report["scope"] == "standalone_stage" and report["schema"] == 1
            and report["phase"] == "metallib" and report["complete"]
            and not report["errors"], "expected a complete standalone build")
    stages = {}
    for row in report["requests"]:
        shader, source, artifact = row["request"], row["translation"], row["artifact"]
        require(row["loss"] is None and artifact and source, "incomplete stage")
        if shader["kind"] != "Direct3D":
            continue
        key = artifact["key"]
        data = (
            shader["input_sha256"], source["msl_sha256"],
            artifact["aw2s_sha256"], artifact["metallib_sha256"],
        )
        require(source["producer"] == artifact["producer"]
                and source["producer"] in ("native-dxil", "native-dxbc")
                and source["stage"] == artifact["stage"]
                and source["metal_entry"] == artifact["metal_entry"],
                "inconsistent standalone contract")
        require(re.fullmatch("[0-9a-f]{32}", key)
                and all(re.fullmatch("[0-9a-f]{64}", h) for h in data),
                "malformed standalone key or digest")
        require(stages.setdefault(key, data) == data, f"inconsistent standalone key {key}")
    require(stages, "no standalone Direct3D libraries")
    return stages


def reopened_identity(rows):
    """Compare the exact ordered requests and artifacts in two processes."""
    fields = ("index", "offset", "framed_bytes", "frame_hash", "request", "artifact", "loss")
    return rows_sha256({name: row[name] for name in fields} for row in rows)


def stage_index(out, namespace, stages):
    require(re.fullmatch("pf2-native-[0-9a-f]{32}", namespace),
            "expected a strict native namespace")
    path = out / "stage-index.tsv"
    data = hashlib.sha256()
    with path.open("xb") as target:
        def emit(line):
            chunk = (line + "\n").encode("ascii")
            data.update(chunk)
            target.write(chunk)

        emit("PFSTAGE1\t" + namespace)
        for key, values in sorted(stages.items()):
            emit("\t".join([key, *values]))
    return path, data.hexdigest()


def compare_outputs(reference, actual):
    """Compare each completed phase before starting more work."""
    if reference is None:
        return
    for key, value in actual.items():
        if key == "rows_sha256":
            previous = reference.get(key)
            require(isinstance(previous, dict), "reference has no report row hashes")
            for phase, digest in value.items():
                require(
                    previous.get(phase) == digest,
                    f"capture comparison failed for {phase}. Compare the two {phase}.json files",
                )
        else:
            require(
                key in reference and reference[key] == value,
                f"capture comparison needs the same {key}",
            )


def run(out, name, command, env, expected=0):
    report = out / f"{name}.json"
    log = out / f"{name}.log"
    print(f"Running {name}", flush=True)
    with report.open("xb") as stdout, log.open("xb") as stderr:
        status = subprocess.run(
            command, cwd=out, env=env, stdout=stdout, stderr=stderr
        ).returncode
    require(
        status == expected,
        f"{name} exited {status}, expected {expected}. See {report} and {log}",
    )
    return json.loads(report.read_bytes())


def check(args, reference=None):
    kit, requests, recipes, out = (
        p.resolve() for p in (args.kit, args.requests, args.recipes, args.out)
    )
    inputs = [requests / "records.aw2m", recipes / "records.p2m"]
    pins = [sha(p) for p in inputs]
    for expected, actual, file in zip(
        (args.requests_sha256, args.recipes_sha256), pins, inputs
    ):
        require(
            not expected or actual == expected.lower(), f"unexpected SHA-256 for {file}"
        )
    compare_outputs(reference, dict(
        requests_sha256=pins[0], recipes_sha256=pins[1],
        target=args.target, libraries_only=args.libraries_only,
    ))
    out.mkdir(parents=True)
    cache = out / "libraries"
    empty = out / "empty"
    empty.mkdir()
    for name in ("home", "tmp", "missing"):
        (out / name).mkdir()
    # Both programs check the original blobs and request identities. Exclude
    # ambient selection, compatibility, fallback and namespace overrides.
    common = dict(
        PORT_SHADER_COMPILER="native",
        PORT_SHADER_TARGET=args.target,
        PORT_SHADER_CACHE_FALLBACK="0",
        PORT_SHADERD=str(empty / "helper"),
        METAL_IRCONVERTER_DYLIB=str(empty / "msc"),
        AW2_DXILCONV=str(empty / "dxilconv"),
        MTL_DEBUG_LAYER="1",
        MTL_SHADER_VALIDATION="1",
        MTL_SHADER_VALIDATION_ENABLE_ERROR_REPORTING="1",
        MTL_SHADER_VALIDATION_REPORT_TO_STDERR="1",
        MTL_SHADER_VALIDATION_ABORT_ON_FAULT="1",
    )
    env = {
        k: v
        for k, v in os.environ.items()
        if not k.startswith(("PORT_", "AW2_", "MTL_"))
    }
    env.update(
        common,
        PORT_SHADER_BACKEND="inprocess",
        PORT_SHADER_CACHE_MEM_MB="4096",
        PORT_SHADER_CACHE=str(out / "shaders"),
        PORT_PSO_CACHE=str(out / "pso"),
    )
    jobs = ["--jobs", str(args.jobs)]
    reuse = (
        ["--msl-cache-mib", str(args.msl_cache_mib)] if args.msl_cache_mib else []
    )
    device_check = not args.libraries_only
    stage = [
        kit / "standalone-coverage",
        "--json",
        *(["--load"] if device_check else []),
        *jobs,
        "--expect-sha256",
        pins[0],
    ]
    built = run(out, "build", [*stage, "--metallib", cache, *reuse, requests], env)
    count = built["summary"]["records"]
    require(
        count
        and built["complete"]
        and built["records_sha256"] == pins[0]
        and len(built["requests"]) == count,
        "incomplete stage build",
    )

    # Keep the complete reports on disk. Holding all request
    # arrays here would overlap four full inventories and the next worker.
    if args.reuse_standalone:
        stages = stage_rows(built)
        standalone = reopened_identity(built["requests"])
    hashes = {"build": rows_sha256(built.pop("requests"))}
    compare_outputs(reference, dict(native_compiler=built["namespace"], rows_sha256=hashes))

    # Use the original requests to derive the real player keys. The fresh
    # process must get the executable bytes from the read-only library cache.
    player = dict(
        common,
        HOME=str(out / "home"),
        PATH=str(empty),
        TMPDIR=str(out / "tmp") + "/",
        PORT_SHADER_BACKEND="cache-only",
        PORT_SHADER_FINGERPRINT=built["namespace"],
    )
    policy = r"""(version 1) (allow default)
        (deny network-outbound (remote ip "*:*"))
        (deny file-write* (subpath (param "CACHE")) (subpath (param "MISSING")))
        (deny file-read* (regex #"/lib(metalirconverter|dxilconv)\.dylib$"))
        (deny process-exec* (regex #"/(metal|metallib|xcrun|dxil-metald|dxc)$"))"""
    replay = [
        "/usr/bin/sandbox-exec",
        "-D",
        f"CACHE={cache}",
        "-D",
        f"MISSING={out / 'missing'}",
        "-p",
        policy,
        *stage,
        "--against",
        out / "build.json",
        "--cache-only",
    ]
    opened = run(out, "replay", [*replay, cache, requests], player)
    functions = opened["summary"]["requests_by_loaded_function"]
    require(
        opened["complete"]
        and len(opened["requests"]) == count
        and opened["cache"]["disk_hits"] == count
        and opened["target"] == built["target"]
        and opened["device"] == built["device"]
        and bool(opened["device"]) == device_check
        and sum(functions.values()) == (count if device_check else 0)
        and functions == built["summary"]["requests_by_loaded_function"],
        "incomplete standalone replay",
    )
    if args.reuse_standalone:
        require(opened["namespace"] == built["namespace"]
                and reopened_identity(opened["requests"]) == standalone,
                "standalone replay changed an indexed artifact")
    hashes["replay"] = rows_sha256(opened.pop("requests"))
    missed = run(
        out, "missing", [*replay, out / "missing", requests], player, expected=4
    )
    require(
        not missed["errors"]
        and len(missed["requests"]) == count
        and not missed["cache"]["disk_hits"]
        and missed["summary"]["losses"] == {"cache_only": count}
        and all(
            "precompiled shader cache miss" in r["loss"]["reason"]
            for r in missed["requests"]
        ),
        "the empty-cache control did not miss every original request",
    )
    hashes["missing"] = rows_sha256(missed.pop("requests"))
    for result in (opened, missed):
        require(
            "msl_reuse" not in result["summary"]
            and not any(
                result["cache"][k]
                for k in (
                    "compiles",
                    "disk_bytes_written",
                    "disk_errors",
                    "memory_hits",
                )
            ),
            "unexpected work in the isolated player",
        )

    compare_outputs(reference, dict(rows_sha256=hashes))
    stage_args = []
    if args.reuse_standalone:
        index, pin = stage_index(out, built["namespace"], stages)
        stage_args = ["--stage-index", index, pin]
    mode = "pso" if device_check else "metallib"
    pipelines = run(
        out,
        "pipelines",
        [kit / "native-coverage", "--json", f"--{mode}", "--require-all", *jobs, *reuse, *stage_args, recipes],
        env,
    )
    counts = pipelines["summary"]["totals"]
    require(
        pipelines["inventory_complete"]
        and pipelines["coverage_complete"]
        and pipelines["requested"] == ("link" if device_check else "metallib")
        and bool(pipelines["device"]) == device_check
        and counts["metallibs"] == counts["recipes"] == len(pipelines["recipes"]) > 0
        and counts["linked_psos"] == (counts["recipes"] if device_check else 0)
        and pipelines["native_compiler"] == built["namespace"],
        "incomplete native pipeline checks",
    )
    imports = 0
    if args.reuse_standalone:
        stats = pipelines["summary"]["standalone_reuse"]
        imports = stats["imports"]
        require(sha(index) == pin and stats["indexed"] == len(stages)
                and stats["failures"] == 0
                and 0 <= imports <= pipelines["summary"]["compile_attempts"],
                "invalid standalone import evidence")
    if reuse:
        for report, artifacts in (
            (built, built["cache"]["compiles"]),
            (pipelines, pipelines["summary"]["compile_attempts"] - imports),
        ):
            stats = report["summary"]["msl_reuse"]
            require(
                stats["limit_bytes"] == args.msl_cache_mib << 20
                and 0 <= stats["resident_bytes"] <= stats["limit_bytes"]
                and not stats["build_failures"]
                and not stats["shared_failures"]
                and stats["build_attempts"] + stats["reuses"] <= artifacts,
                "unexpected Metal library reuse counters",
            )
        require(
            built["summary"]["msl_reuse"]["build_attempts"]
            + built["summary"]["msl_reuse"]["reuses"]
            == built["cache"]["compiles"],
            "standalone builds were not accounted for",
        )
    hashes["pipelines"] = rows_sha256(pipelines.pop("recipes"))
    require([sha(p) for p in inputs] == pins, "a capture changed during the run")
    return dict(
        target=args.target,
        device=pipelines["device"],
        libraries_only=args.libraries_only,
        native_compiler=built["namespace"],
        requests_sha256=pins[0],
        recipes_sha256=pins[1],
        rows_sha256=hashes,
        standalone=built["summary"],
        reopened_functions=functions,
        replay=opened["cache"],
        empty_cache_misses=count,
        pipelines=counts,
        **({"stage_index_sha256": pin,
            "standalone_reuse": pipelines["summary"]["standalone_reuse"]}
           if args.reuse_standalone else {}),
        **({"pipeline_msl_reuse": pipelines["summary"]["msl_reuse"]} if reuse else {}),
    )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("kit", type=Path, help="directory from build_shader_kit.sh")
    parser.add_argument("requests", type=Path, help="directory containing records.aw2m")
    parser.add_argument("recipes", type=Path, help="directory containing records.p2m")
    parser.add_argument("out", type=Path, help="new private output directory")
    parser.add_argument(
        "--against", type=Path, metavar="SUMMARY",
        help="require the same compiler, target, device, captures and all report rows as this prior summary.json",
    )
    parser.add_argument("--requests-sha256")
    parser.add_argument("--recipes-sha256")
    parser.add_argument("--target", default="macos-27.0")
    parser.add_argument(
        "--libraries-only",
        action="store_true",
        help="build libraries and repeat disk lookups without device loads or links (for example, with --target ios-26.0)",
    )
    parser.add_argument(
        "--msl-cache-mib", type=int,
        help="share identical DXBC/DXIL Metal libraries per build process (1–1024 MiB)",
    )
    parser.add_argument(
        "--reuse-standalone", action="store_true",
        help="import the freshly verified standalone libraries during pipeline builds (requires --msl-cache-mib)",
    )
    parser.add_argument("--jobs", type=int, default=1)
    args = parser.parse_args()
    if args.msl_cache_mib is not None and not 1 <= args.msl_cache_mib <= 1024:
        parser.error("--msl-cache-mib must be between 1 and 1024")
    if args.reuse_standalone and args.msl_cache_mib is None:
        parser.error("--reuse-standalone requires --msl-cache-mib")
    if not 1 <= args.jobs <= 64:
        parser.error("--jobs must be between 1 and 64")
    reference = None
    if args.against is not None:
        reference = json.loads(args.against.read_bytes())
        require(isinstance(reference, dict), "expected a capture summary object")
        require(isinstance(reference.get("rows_sha256"), dict),
                "reference has no report row hashes")
    result = check(args, reference)
    compare_outputs(reference, dict(device=result["device"], rows_sha256=result["rows_sha256"]))
    summary = json.dumps(result, indent=2)
    (args.out / "summary.json").write_text(summary + "\n")
    print(summary)


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError) as error:
        raise SystemExit(str(error)) from error
