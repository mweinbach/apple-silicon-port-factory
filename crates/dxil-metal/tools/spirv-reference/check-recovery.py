"""Exercise recover-samples.py with real inputs. Only mutate temporary copies."""

import argparse
import hashlib
import json
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

HERE = Path(__file__).resolve().parent


def check(args, work):
    pins = json.loads((HERE / "recovery.json").read_text())
    samples, parent, out = work / "samples", work / "parent", work / "out"
    for name, pin in pins["files"].items():
        relative = Path("shaders") / name
        copies = [(args.samples, samples, relative)]
        if "source" in pin:
            copies.append((args.samples, samples, relative.with_suffix(".slang")))
        else:
            copies.append((args.parent, parent, relative))
        for src, dst, file in copies:
            (dst / file).parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(src / file, dst / file)

    cmd = [
        sys.executable,
        HERE / "recover-samples.py",
        "--samples",
        samples,
        "--parent",
        parent,
        "--slangc",
        args.slangc,
        "--spirv-val",
        args.spirv_val,
        "--out",
    ]

    def reject(directory, message):
        result = subprocess.run([*cmd, directory], capture_output=True, text=True)
        if result.returncode != 2 or message not in result.stderr:
            raise AssertionError(result)

    subprocess.run([*cmd, out], check=True, stdout=subprocess.DEVNULL)
    report = (out / "report.json").read_bytes()
    rows = json.loads(report)
    if rows["counts_toward_original_coverage"] is not False or len(rows["files"]) != 5:
        raise AssertionError("expected five alternate inputs only")
    for row in rows["files"]:
        for key, code in (("original", 1), ("alternate", 0)):
            if [c["exit"] for c in row[key]["validation"]] != [code] * 4:
                raise AssertionError(row)
        alt = row["alternate"]
        actual = hashlib.sha256((out / alt["file"]).read_bytes()).hexdigest()
        if actual != alt["sha256"] or actual != pins["files"][row["file"]][alt["kind"]]:
            raise AssertionError(alt)

    reject(out, "new output")
    if (out / "report.json").read_bytes() != report:
        raise AssertionError("overwrote existing report")
    (work / "alias").symlink_to(samples, target_is_directory=True)
    for tree in (parent, work / "alias"):
        reject(tree / "nested", "outside both")
        if (tree / "nested").exists():
            raise AssertionError("created output in input tree")

    def tamper(file, data):
        original = file.read_bytes()
        file.write_bytes(data)
        reject(work / "bad", "SHA-256")
        if (work / "bad").exists():
            raise AssertionError("published a partial result")
        file.write_bytes(original)

    grid = samples / "shaders/dynamic_line_rasterization/slang/grid.frag.slang"
    tamper(grid, grid.read_bytes() + b"\n")
    tamper(grid.with_suffix(".spv"), b"changed")

    # Change the f32 constant 1.0. The new bytes still validate and decode to
    # identical text. The historical digest must reject this ambiguous inverse.
    obj = parent / "shaders/fragment_shader_barycentric/hlsl/object.vert.spv"
    old = obj.read_bytes()
    other = old.replace(bytes.fromhex("0000803f"), bytes.fromhex("0000813f"), 1)
    if old == other or old.decode(errors="replace") != other.decode(errors="replace"):
        raise AssertionError("expected different bytes decoding to the same text")
    subprocess.run([args.spirv_val, "--target-env", "vulkan1.3", "-"], input=other, check=True)
    tamper(obj, other)
    print("Passed original failures, alternate validation, output isolation and three input mutations")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--samples", required=True, type=Path)
    parser.add_argument("--parent", required=True, type=Path)
    parser.add_argument("--slangc", default="slangc")
    parser.add_argument("--spirv-val", default="spirv-val")
    with tempfile.TemporaryDirectory() as tmp:
        check(parser.parse_args(), Path(tmp))
