#!/usr/bin/env python3
"""Reproduce five alternate Vulkan-Samples inputs offline. See RECOVERY.md."""

import argparse
import hashlib
import json
from pathlib import Path
import shutil
import subprocess
import tempfile


PINS = json.loads(Path(__file__).with_name("recovery.json").read_text())
PROFILES = [
    ["--target-env", env, *layout]
    for env in ("vulkan1.3", "vulkan1.4")
    for layout in ([], ["--scalar-block-layout"])
]


def digest(data):
    return hashlib.sha256(data).hexdigest()


def pinned(file, expected):
    data = file.read_bytes()
    actual = digest(data)
    if actual != expected:
        raise ValueError(f"{file} SHA-256 {actual}, expected {expected}")
    return data


def tool(name, flag):
    found = shutil.which(name)
    if not found:
        raise ValueError(f"executable missing: {name}")
    exe = Path(found).resolve()
    result = subprocess.run([exe, flag], capture_output=True, text=True)
    version = (result.stdout + result.stderr).strip()
    if result.returncode or not version:
        raise ValueError(f"{name} {flag} failed: {version}")
    return exe, {"version": version.splitlines()[0], "sha256": digest(exe.read_bytes())}


def validate(validator, name, data, expected_error=None):
    checks = []
    for flags in PROFILES:
        result = subprocess.run([validator, *flags, "-"], input=data, capture_output=True)
        log = (result.stderr + result.stdout).decode().strip()
        if expected_error is None:
            ok = result.returncode == 0
        else:
            ok = result.returncode == 1 and log.startswith("error: ") and expected_error in log
        if not ok:
            raise ValueError(
                f"unexpected spirv-val result for {name} {flags} (exit {result.returncode}): {log}"
            )
        checks.append({"flags": flags, "exit": result.returncode, "diagnostic": log})
    return {"sha256": digest(data), "bytes": len(data), "validation": checks}


def text_damage(data):
    # Many byte sequences give the same output. Only test the forward map.
    return data.decode("utf-8", errors="replace").replace("\r\n", "\n").replace("\r", "\n").encode()


def reproduce(samples, parent, slangc, validator, stage):
    rows = []
    for name, pin in PINS["files"].items():
        original = pinned(samples / "shaders" / name, pin["original"])
        row = {"file": name, "original": validate(validator, name, original, pin["error"])}
        if "predecessor" in pin:
            kind = "predecessor"
            data = pinned(parent / "shaders" / name, pin[kind])
            if text_damage(data) != original:
                raise ValueError(f"{name} does not reproduce the damaged bytes")
            row["forward_transform"] = {
                "matches_original": True,
                "replacement_characters": original.count(b"\xef\xbf\xbd"),
                "carriage_returns_before": data.count(b"\r"),
            }
        else:
            kind = "recompiled"
            src = Path(name).with_suffix(".slang")
            source = pinned(samples / "shaders" / src, pin["source"])
            # Run on a private copy. Even a failed compiler cannot leave a stale
            # output beside the original or consume an earlier build.
            with tempfile.TemporaryDirectory(dir=stage) as tmp:
                (Path(tmp) / src.name).write_bytes(source)
                output = Path(name).name
                args = [
                    src.name,
                    "-profile",
                    "spirv_1_4",
                    "-matrix-layout-column-major",
                    "-target",
                    "spirv",
                    "-o",
                    output,
                    "-entry",
                    "main",
                ]
                result = subprocess.run([slangc, *args], cwd=tmp, capture_output=True, text=True)
                log = (result.stdout + result.stderr).strip()
                if result.returncode:
                    raise ValueError(f"slangc failed for {src}: {log}")
                data = pinned(Path(tmp) / output, pin[kind])
            row["source"] = {
                "file": str(src),
                "sha256": digest(source),
                "slangc_args": args,
                "diagnostic": log,
            }
        relative = Path(kind) / name
        row["alternate"] = {"kind": kind, "file": str(relative), **validate(validator, relative, data)}
        target = stage / relative
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_bytes(data)
        rows.append(row)
    return rows


def run(args):
    samples, parent = (p.resolve(strict=True) for p in (args.samples, args.parent))
    out = args.out.resolve()
    if args.out.is_symlink() or out.exists():
        raise ValueError("use a new output directory")
    # Account for case aliases on macOS as well as directory symlinks.
    if any(p.exists() and (p.samefile(samples) or p.samefile(parent)) for p in out.parents):
        raise ValueError("keep output outside both input trees")

    validator, val_info = tool(args.spirv_val, "--version")
    slangc, slang_info = tool(args.slangc, "-version")
    if slang_info["version"] != PINS["slang_version"]:
        raise ValueError(f"expected Slang {PINS['slang_version']}, got {slang_info['version']}")
    out.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=out.parent) as tmp:
        stage = Path(tmp)
        report = {
            "experiment": "vulkan-samples-alternates/v1",
            "counts_toward_original_coverage": False,
            "samples": PINS["samples"],
            "damage_commit": PINS["damage_commit"],
            "parent": PINS["parent"],
            "spirv_val": val_info,
            "slangc": slang_info,
            "files": reproduce(samples, parent, slangc, validator, stage),
        }
        # Reserve a fresh directory only after every check. Write the report last.
        out.mkdir()
        for kind in ("predecessor", "recompiled"):
            (stage / kind).rename(out / kind)
        (out / "report.json").write_text(json.dumps(report, indent=2) + "\n")
    print(out / "report.json")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--samples", required=True, type=Path, help="pinned root containing shaders/")
    parser.add_argument(
        "--parent", required=True, type=Path, help="predecessor root containing shaders/"
    )
    parser.add_argument("--slangc", default="slangc")
    parser.add_argument("--spirv-val", default="spirv-val")
    parser.add_argument("--out", required=True, type=Path, help="new directory outside both trees")
    try:
        run(parser.parse_args())
    except (OSError, ValueError) as exc:
        parser.error(str(exc))


if __name__ == "__main__":
    main()
