#!/usr/bin/env python3
"""Measure, package and replay the pinned Khronos sample set on a Metal 4 host.

Success means the observed links *and refusals* matched the regression cases.
The strict source and replay results, including their failures, remain on disk.
"""

import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess


EXAMPLE = (
    Path(__file__).resolve().parents[1] / "crates/dxil-metal/examples/vulkan-coverage"
)
PROFILES = ("plain", "scalar", "plain-zero")
# SHA-256 of sorted [relative path, original SHA-256] rows, compact JSON.
PIN = "c570aa83aa8e80b35710f241c06fc9dfa57e48d266ee9d260d7df3460ce57994"
MANIFEST = "b12c66087eb9cf2c19171d3e8f2381d6435fb00d5739c22419725ae042fcae20"
INVALID = {
    "dynamic_line_rasterization/slang/grid.frag.spv",
    "dynamic_line_rasterization/slang/grid.vert.spv",
    "fragment_shader_barycentric/hlsl/object.vert.spv",
    "fragment_shader_barycentric/hlsl/skybox.frag.spv",
    "fragment_shader_barycentric/hlsl/skybox.vert.spv",
}
SCALAR_ONLY = {
    "mobile_nerf_rayquery/rayquery_morpheus.frag.spv",
    "mobile_nerf_rayquery/rayquery_morpheus_combo.frag.spv",
    "ray_tracing_reflection/closesthit.rchit.spv",
}
GENERATOR = "ray_tracing_reflection/raygen.rgen.spv"
VALIDATION = {
    "MTL_DEBUG_LAYER": "1",
    "MTL_SHADER_VALIDATION": "1",
    "MTL_SHADER_VALIDATION_REPORT_TO_STDERR": "1",
    "MTL_SHADER_VALIDATION_ENABLE_ERROR_REPORTING": "1",
    "MTL_SHADER_VALIDATION_ABORT_ON_FAULT": "1",
}


def require(ok, reason):
    if not ok:
        raise ValueError(reason)


def digest(data):
    return hashlib.sha256(data).hexdigest()


def group_files(profile):
    yield EXAMPLE / "samples-programs.json"
    if profile == "plain-zero":
        yield EXAMPLE / "samples-zero-hit.json"


def check_link(programs, module, entry):
    """Follow the exact link witness, including default specialization and entry."""
    witness = entry["default_direct"]["metal_link"]
    if witness == "entry":
        require(entry["synthetic_link"]["status"] == "passed", "missing entry link")
        return
    index = witness["program"]
    require(
        index in entry["programs"] and 0 <= index < len(programs),
        "link references unrelated program",
    )
    program = programs[index]
    require(program["link"]["status"] == "passed", "missing program link")
    stage = dict(
        sha256=module["sha256"],
        model=entry["execution_model"],
        entry=entry["name"],
        specialization=[],
    )
    require(
        stage in program["group"]["stages"], "wrong program entry or specialization"
    )


def check_report(report, profile):
    scalar = profile == "scalar"
    invalid = INVALID if scalar else INVALID | SCALAR_ONLY
    summary = report["summary"]
    require(
        report["strict"] and summary["exit_code"] == 3,
        "expected strict invalid-input status",
    )
    require(
        report["requested"] == "synthetic_link"
        and len(report["roots"]) == 1
        and report["roots"][0]["manifest_sha256"] == MANIFEST
        and summary["inventory_complete"]
        and not report["inventory_errors"]
        and not report["setup_errors"],
        "incomplete scan",
    )
    validator = report["validator"]
    require(
        validator["target_env"] == "vulkan1.3"
        and validator["flags"] == (["--scalar-block-layout"] if scalar else []),
        "wrong validation profile",
    )

    rows = []
    linked = []
    for module in report["modules"]:
        require(len(module["entries"]) == 1, "unexpected entry count in pinned module")
        entry = module["entries"][0]
        witness = entry["default_direct"]
        if witness["metal_link"] is not None:
            check_link(report["programs"], module, entry)
        for item in module["paths"]:
            name = item["path"]
            row = (name, module["sha256"])
            rows.append(row)
            valid = name not in invalid
            expected = valid and (name != GENERATOR or profile != "plain")
            require(
                module["original"]["status"] == ("passed" if valid else "invalid"),
                f"unexpected validator result for {name}",
            )
            for level in ("msl", "metallib", "device_function", "metal_link"):
                require(
                    (witness[level] is not None) == expected,
                    f"unexpected {level} for {name}",
                )
            if expected:
                linked.append(row)
    require(
        digest(json.dumps(sorted(rows), separators=(",", ":")).encode()) == PIN,
        "original path or digest differs from Vulkan-Samples 65d2ec56",
    )
    distinct = len({sha for _, sha in linked})
    for key, count in (("files", len(linked)), ("unique", distinct)):
        require(
            summary[key]["all"]["default_direct"]["metal_link"] == count,
            f"incorrect {key} link total",
        )

    requested = [p for p in report["programs"] if p["source"] is not None]
    expected_groups = []
    for file in group_files(profile):
        for group in json.loads(file.read_bytes()):
            for stage in group["stages"]:
                stage.setdefault("specialization", [])
            expected_groups.append(group)
    require(
        len(requested) == 34 + (profile == "plain-zero")
        and [p["group"] for p in requested] == expected_groups,
        "changed program list, order or stages",
    )
    for p in requested:
        label = p["group"]["label"]
        if label == "ray_tracing_invocation_reorder/slang":
            require(
                p["msl"]["status"] == "invalid"
                and "payload mismatch" in p["msl"]["detail"]
                and p["link"]["status"] == "not_run",
                "expected incompatible Slang miss",
            )
        elif label == "ray_tracing_reflection" and not scalar:
            require(
                p["inputs"]["status"] == "invalid" and p["link"]["status"] == "not_run",
                "original reflection closest hit needs scalar block layout",
            )
        else:
            require(p["link"]["status"] == "passed", f"missing group link for {label}")
    return dict(
        profile=profile,
        original_paths=len(rows),
        invalid=sorted(invalid),
        validated=len(rows) - len(invalid),
        linked=len(linked),
        linked_distinct=distinct,
        requested_groups=len(requested),
        linked_groups=sum(p["link"]["status"] == "passed" for p in requested),
        strict_source_exit=summary["exit_code"],
    )


def run(out, name, cmd, env, expected=0):
    result = out / (name + ".json")
    log = out / (name + ".log")
    with result.open("xb") as stdout, log.open("xb") as stderr:
        rc = subprocess.run(
            cmd, cwd=out, env=env, stdout=stdout, stderr=stderr
        ).returncode
    require(
        rc == expected,
        f"{name} exited {rc}, expected {expected}. See {log} and {result}",
    )
    return json.loads(result.read_bytes())


def exercise(args, profile, validator):
    out = args.out / profile
    out.mkdir()
    audit = args.kit / "vulkan-coverage"
    tool = args.kit / "vulkan-program"
    source = out / "source.json"
    package = out / "package"
    env = dict(
        os.environ,
        **VALIDATION,
        PORT_SHADER_TARGET=args.target,
        PORT_SHADER_BACKEND="inprocess",
        PORT_SHADER_CACHE_FALLBACK="0",
    )
    flags = ["--spirv-val", validator, "--target-env", "vulkan1.3"]
    if profile == "scalar":
        flags.append("--scalar-block-layout")
    groups = [arg for file in group_files(profile) for arg in ("--programs", file)]
    print(f"Checking {profile} in {out}", flush=True)
    report = run(
        out,
        "source",
        [audit, "--json", "--strict", "--pso", *flags, *groups, args.shaders],
        env,
        expected=3,
    )
    result = check_report(report, profile)
    jq = ["jq", "-e", "-f", EXAMPLE / "package-programs.jq", source]
    run(out, "requests", jq, env)
    built = run(
        out,
        "build",
        [
            tool,
            "build",
            args.shaders,
            "--out",
            package,
            "--programs",
            out / "requests.json",
            "--target",
            args.target,
            *flags,
        ],
        env,
    )
    run(
        out,
        "by-module",
        [*jq[:2], "--slurpfile", "package", package / "programs.json", *jq[2:]],
        env,
    )
    rebuilt = run(
        out,
        "reproduce",
        [tool, "reproduce", package, args.shaders, "--spirv-val", validator],
        env,
    )
    pin = built["inventory_sha256"]
    require(
        rebuilt["reproduced"] and rebuilt["inventory_sha256"] == pin,
        "reproduction changed the package",
    )

    # Replay needs only the library package and the earlier report for grouping.
    # Keep tools off PATH and deny reads of the original tree even by absolute path.
    for name in ("empty", "home", "tmp"):
        (out / name).mkdir()
    cold = dict(
        VALIDATION,
        HOME=str(out / "home"),
        PATH=str(out / "empty"),
        TMPDIR=str(out / "tmp") + "/",
        PORT_SHADER_BACKEND="cache-only",
        PORT_SHADER_CACHE_FALLBACK="0",
        PORT_SHADER_CACHE=str(out / "cache"),
        PORT_PSO_CACHE=str(out / "pso"),
    )
    sandbox = [
        "/usr/bin/sandbox-exec",
        "-D",
        f"INPUT={args.shaders}",
        "-D",
        f"VALIDATOR={validator}",
        "-D",
        f"PACKAGE={package}",
        "-p",
        r"""
        (version 1) (allow default)
        (deny file-read* (subpath (param "INPUT")))
        (deny file-write* (subpath (param "PACKAGE")))
        (deny process-exec (literal (param "VALIDATOR"))
            (regex #"/(xcrun|metal|metallib|spirv-val|dxil-metald)$"))""",
    ]
    run(
        out,
        "verify",
        [
            *sandbox,
            tool,
            "verify",
            package,
            "--id",
            pin,
            "--target",
            args.target,
            "--load",
        ],
        cold,
    )
    report_id = digest(source.read_bytes())
    replay = run(
        out,
        "replay",
        [
            *sandbox,
            audit,
            "replay",
            package,
            "--id",
            pin,
            "--report",
            source,
            "--report-sha256",
            report_id,
            "--json",
            "--strict",
        ],
        cold,
        expected=5,
    )
    summary = replay["summary"]
    require(
        summary["matched"] and summary["exit_code"] == 5 and not replay["errors"],
        "device replay did not reproduce the report",
    )
    # Both culling singletons need their partner. Their complete group links.
    partial = [p for p in report["programs"] if p["link"]["status"] == "unsupported"]
    require(
        len(partial) == 2
        and all("partial mesh export" in p["link"]["detail"] for p in partial),
        "unexpected partial exports",
    )
    count = summary["package_requests"]
    require(
        summary["load"]["passed"] == count
        and summary["link"]["passed"] == count - 2
        and summary["link"]["unsupported"] == 2,
        "unexpected package results",
    )
    witnesses = replay["default_direct"]
    require(
        witnesses["linked_report_occurrences"] == result["linked"]
        and witnesses["linked_distinct_entries"] == result["linked_distinct"],
        "replay changed entry coverage",
    )
    result.update(
        strict_replay_exit=summary["exit_code"],
        package_requests=count,
        linked_requests=count - 2,
        libraries=summary["distinct_libraries"],
        inventory_sha256=pin,
        report_sha256=report_id,
    )
    print(json.dumps(result, indent=2), flush=True)
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("kit", type=Path, help="bin directory from build_shader_kit.sh")
    parser.add_argument(
        "shaders", type=Path, help="Vulkan-Samples 65d2ec56 shaders directory"
    )
    parser.add_argument(
        "out", type=Path, help="new directory for reports, logs and packages"
    )
    parser.add_argument("--spirv-val", default="spirv-val")
    parser.add_argument("--target", default="macos-26.0")
    parser.add_argument(
        "--profile", choices=PROFILES, help="run one profile (default runs all)"
    )
    args = parser.parse_args()
    validator = shutil.which(args.spirv_val)
    require(validator and shutil.which("jq"), "install spirv-val and jq")
    args.kit, args.shaders, args.out = (
        p.resolve() for p in (args.kit, args.shaders, args.out)
    )
    require(
        args.shaders.is_dir() and args.shaders not in args.out.parents,
        "supply an existing shaders directory and a separate output directory",
    )
    args.out.mkdir(parents=True)
    results = [
        exercise(args, p, Path(validator).resolve())
        for p in ([args.profile] if args.profile else PROFILES)
    ]
    (args.out / "summary.json").write_text(json.dumps(results, indent=2) + "\n")
    print(
        "The observed links and expected refusals matched. No application execution was tested."
    )


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError) as exc:
        raise SystemExit(str(exc)) from exc
