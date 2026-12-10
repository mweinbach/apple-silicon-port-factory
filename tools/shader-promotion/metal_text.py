#!/usr/bin/env python3
"""Measure named stages of a local, single-pipeline Metal 4 binary archive.

Use the installed Metal tools for architecture selection, section tables
and symbols. Hash the actual section bytes. Never execute the archive.
"""
import argparse
import hashlib
import json
import re
import subprocess
import tempfile
from pathlib import Path


MAX_BYTES = 64 << 20
HEADER = re.compile(
    r"^MH_MAGIC_64\s+(\d+)\s+(\d+)\s+0x[0-9a-f]+\s+(\w+)\s+\d+\s+(\d+)\s+",
    re.MULTILINE,
)
SECTION = re.compile(
    r"^Section\n +sectname (\S+)\n +segname (\S+)\n +addr (0x[0-9a-f]+)\n"
    r" +size (0x[0-9a-f]+)\n +offset (\d+)\n", re.MULTILINE,
)
FUNCTION = re.compile(r"^([0-9a-f]+) [lg] +F __TEXT,__text (\S+)$", re.MULTILINE)
ENTRY = "_agc.main"


def digest(blob):
    return hashlib.sha256(blob).hexdigest()


def read(path):
    if not path.is_file() or not 0 < path.stat().st_size <= MAX_BYTES:
        raise ValueError(f"expected a nonempty archive of at most {MAX_BYTES} bytes")
    with path.open("rb") as stream:
        data = stream.read(MAX_BYTES + 1)
    if not 0 < len(data) <= MAX_BYTES:
        raise ValueError("invalid size after read")
    return data


def header(report, kind):
    rows = HEADER.findall(report)
    if len(rows) != 1 or rows[0][2] != kind:
        raise ValueError(f"expected one {kind} Mach header")
    cpu, subtype, _, commands = rows[0]
    return (cpu, subtype), 32 + int(commands)


def section(image, report, name, minimum):
    rows = SECTION.findall(report)
    if not rows or len(rows) != len(re.findall(r"^Section$", report, re.MULTILINE)):
        raise ValueError("incomplete section table")
    matching = [(addr, size, start) for key, seg, addr, size, start in rows
                if (seg, key) == ("__TEXT", name)]
    if len(matching) != 1:
        raise ValueError(f"expected exactly one __TEXT,{name} section")
    address, size, offset = [int(n, 0) for n in matching[0]]
    if not size or offset < minimum or offset + size > len(image):
        raise ValueError(f"bad __TEXT,{name} bounds")
    for key, seg, _, length, pos in rows:
        if (seg, key) == ("__TEXT", name) or not int(length, 0):
            continue
        if max(offset, int(pos)) < min(offset + size, int(pos) + int(length, 0)):
            raise ValueError(f"overlapping __TEXT,{name} section")
    return address, image[offset:offset + size]


def measure_object(image, report, target):
    cpu, minimum = header(report, "OBJECT")
    if target != cpu:
        raise ValueError("stage and archive targets disagree")
    base, code = section(image, report, "__text", minimum)
    matches = FUNCTION.findall(report)
    if len(matches) != report.count("F __TEXT,__text "):
        raise ValueError("unrecognized function symbol")
    starts = sorted((int(address, 16) - base, label) for address, label in matches)
    names = {name for _, name in starts}
    if len(names) != len(starts) or ENTRY not in names or starts[0][0] != 0:
        raise ValueError("expected unique functions covering the text with one entry")
    spans = []
    for (pos, name), (end, _) in zip(starts, starts[1:] + [(len(code), "")]):
        if not 0 <= pos < end <= len(code):
            raise ValueError("invalid or aliased function offsets")
        spans.append(dict(symbol=name, start=pos, end=end, span=end - pos,
                          sha256=digest(code[pos:end])))
    entry = next(s for s in spans if s["symbol"] == ENTRY)
    return dict(object_sha256=digest(image), text_sha256=digest(code),
                text_bytes=len(code), entry_span=entry["span"], spans=spans)


def tool(*args):
    process = subprocess.run(
        ["xcrun", *args], text=True, capture_output=True, timeout=45, check=False,
    )
    if process.returncode or process.stderr.strip():
        raise ValueError(f"{args[0]} failed or issued a diagnostic: {process.stderr[:300]}")
    return process.stdout


def architecture(listing):
    gpu = [word for word in listing.split() if word.startswith("applegpu_")]
    if len(gpu) != 1 or not re.fullmatch("applegpu_[a-z0-9_]+", gpu[0]):
        raise ValueError("expected one Apple GPU architecture")
    return gpu[0]


def inspect_archive(path, stages):
    archive = read(path)
    with tempfile.TemporaryDirectory(prefix="metal-text-") as folder:
        root = Path(folder)
        source = root / "capture.mtl4a"
        source.write_bytes(archive)
        arch = architecture(tool("metal-lipo", "-archs", source))
        thin = root / "device.o"
        tool("metal-lipo", source, "-thin", arch, "-output", thin)
        binary = read(thin)
        listing = tool("metal-objdump", "--macho", "--private-headers", thin)
        cpu, minimum = header(listing, "GPU_EXECUTE")
        objects = {}
        for stage in stages:
            _, data = section(binary, listing, "__" + stage, minimum)
            obj = root / "stage.o"
            obj.write_bytes(data)
            symbols = tool("metal-objdump", "--macho", "--private-headers", "--syms", obj)
            objects[stage] = measure_object(data, symbols, cpu)
    return dict(archive_sha256=digest(archive), arch=arch, stages=objects)


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--archive", nargs=2, action="append", required=True,
                        metavar=("LABEL", "MTL4A"))
    parser.add_argument("--stage", choices=("fragment", "mesh", "vertex", "compute"),
                        action="append", required=True)
    args = parser.parse_args(argv)
    if len(set(args.stage)) != len(args.stage):
        parser.error("duplicate stage")
    result = {}
    for label, filename in args.archive:
        if label in result or not re.fullmatch(r"[A-Za-z0-9_.-]+", label):
            parser.error("invalid or duplicate label")
        try:
            row = inspect_archive(Path(filename), args.stage)
        except (ValueError, OSError, subprocess.TimeoutExpired) as error:
            parser.error(f"{label}: {error}")
        if result and row["arch"] != next(iter(result.values()))["arch"]:
            parser.error("different GPU architectures")
        result[label] = row
    print(json.dumps(dict(schema="port-metal-text-v1", archives=result), indent=2))


if __name__ == "__main__":
    main()
