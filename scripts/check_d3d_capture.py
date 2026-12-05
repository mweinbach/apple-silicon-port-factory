#!/usr/bin/env python3
"""Build and check a private Direct3D capture on a Metal 4 Mac."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess


def require(condition, message):
    if not condition:
        raise ValueError(message)


def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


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


def check(args):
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
    device_check = not args.libraries_only
    stage = [
        kit / "standalone-coverage",
        "--json",
        *(["--load"] if device_check else []),
        *jobs,
        "--expect-sha256",
        pins[0],
    ]
    built = run(out, "build", [*stage, "--metallib", cache, requests], env)
    count = built["summary"]["records"]
    require(
        count and built["complete"] and built["records_sha256"] == pins[0],
        "incomplete stage build",
    )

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
        and opened["cache"]["disk_hits"] == count
        and opened["target"] == built["target"]
        and opened["device"] == built["device"]
        and bool(opened["device"]) == device_check
        and sum(functions.values()) == (count if device_check else 0)
        and functions == built["summary"]["requests_by_loaded_function"],
        "incomplete standalone replay",
    )
    missed = run(
        out, "missing", [*replay, out / "missing", requests], player, expected=4
    )
    require(
        not missed["errors"]
        and not missed["cache"]["disk_hits"]
        and missed["summary"]["losses"] == {"cache_only": count}
        and all(
            "precompiled shader cache miss" in r["loss"]["reason"]
            for r in missed["requests"]
        ),
        "the empty-cache control did not miss every original request",
    )
    for result in (opened, missed):
        require(
            not any(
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

    mode = "pso" if device_check else "metallib"
    pipelines = run(
        out,
        "pipelines",
        [kit / "native-coverage", "--json", f"--{mode}", "--require-all", *jobs, recipes],
        env,
    )
    counts = pipelines["summary"]["totals"]
    require(
        pipelines["inventory_complete"]
        and pipelines["coverage_complete"]
        and pipelines["requested"] == ("link" if device_check else "metallib")
        and bool(pipelines["device"]) == device_check
        and counts["metallibs"] == counts["recipes"] > 0
        and counts["linked_psos"] == (counts["recipes"] if device_check else 0)
        and pipelines["native_compiler"] == built["namespace"],
        "incomplete native pipeline checks",
    )
    require([sha(p) for p in inputs] == pins, "a capture changed during the run")
    return dict(
        target=args.target,
        device=pipelines["device"],
        libraries_only=args.libraries_only,
        native_compiler=built["namespace"],
        requests_sha256=pins[0],
        recipes_sha256=pins[1],
        standalone=built["summary"],
        reopened_functions=functions,
        replay=opened["cache"],
        empty_cache_misses=count,
        pipelines=counts,
    )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("kit", type=Path, help="directory from build_shader_kit.sh")
    parser.add_argument("requests", type=Path, help="directory containing records.aw2m")
    parser.add_argument("recipes", type=Path, help="directory containing records.p2m")
    parser.add_argument("out", type=Path, help="new private output directory")
    parser.add_argument("--requests-sha256")
    parser.add_argument("--recipes-sha256")
    parser.add_argument("--target", default="macos-27.0")
    parser.add_argument(
        "--libraries-only",
        action="store_true",
        help="build libraries and repeat disk lookups without device loads or links (for example, with --target ios-26.0)",
    )
    parser.add_argument("--jobs", type=int, default=1)
    args = parser.parse_args()
    if not 1 <= args.jobs <= 64:
        parser.error("--jobs must be between 1 and 64")
    summary = json.dumps(check(args), indent=2)
    (args.out / "summary.json").write_text(summary + "\n")
    print(summary)


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError) as error:
        raise SystemExit(str(error)) from error
