"""Read-only inspection of trusted portable MSC 4.0.1 caches with llvm-dis 19.

Check the known native texture-buffer branch before reusing metadata bits 48–54.
This is a deliberately narrow regression check. A new IR shape needs review.
It does not validate cache integrity, every possible alias, or the device binary.
"""

import argparse
import re
import struct
import subprocess
from collections import Counter
from pathlib import Path


def require(condition, reason):
    if not condition:
        raise ValueError(reason)


def modules(record):
    # Legacy wire::put_shader ends in length + metallib, then the cache checksum.
    require(record[:8] == b"AW2SHC02", "unknown cache record")
    end = len(record) - 16
    starts = [
        m.start()
        for m in re.finditer(b"MTLB", record)
        if struct.unpack_from("<Q", record, m.start() - 8)[0] == end - m.start()
    ]
    require(len(starts) == 1, "expected one trailing metallib")
    lib = record[starts[0] : end]
    require(struct.unpack_from("<Q", lib, 16)[0] == len(lib), "metallib length")
    start, size = struct.unpack_from("<QQ", lib, 72)
    section = lib[start : start + size]
    require(len(section) == size and size > 0, "missing AIR")
    # Each LLVM wrapper has a 20-byte header and optional zero padding.
    while section:
        magic, version, offset, length = struct.unpack_from("<4I", section)
        require((magic, version, offset) == (0x0B17C0DE, 0, 20), "unknown AIR wrapper")
        code = section[offset : offset + length]
        require(len(code) == length and code.startswith(b"BC\xc0\xde"), "missing bitcode")
        yield code
        section = section[offset + length :].lstrip(b"\0")


def check_branch(body):
    # For this writer the first three blocks select by function constant,
    # check the software tag, then issue the native intrinsic and return.
    lines = [line.split(";", 1)[0].strip() for line in body.splitlines() if line.strip()]
    require(len(lines) >= 21 and lines[20].startswith("ret "), "unknown native block")
    require(
        "bitcast ptr addrspace(2) @__port_tbuf_" in lines[0]
        and "@air.is_function_constant_defined(" in lines[1]
        and "load i64, ptr addrspace(2) @__port_tbuf_" in lines[2]
        and all(" = " + op in line for op, line in zip(("select ", "and ", "icmp "), lines[3:6])),
        "function constant",
    )
    branch = re.fullmatch(r"br i1 %\d+, label %(\d+), label %(\d+)", lines[6])
    require(branch is not None, "specialization branch")
    native, test = branch.groups()
    require(lines[7] == test + ":" and lines[17] == native + ":", "unexpected branch targets")

    def result(i, expression):
        name, _, rhs = lines[i].partition(" = ")
        require(name[1:].isdigit() and rhs == expression, f"expected {expression}, got {lines[i]}")
        return name

    p = result(8, "bitcast ptr addrspace(2) %0 to ptr addrspace(2)")
    addr = result(9, f"getelementptr inbounds i8, ptr addrspace(2) {p}, i64 8")
    ptr = result(10, f"bitcast ptr addrspace(2) {addr} to ptr addrspace(2)")
    meta = result(11, f"load i64, ptr addrspace(2) {ptr}, align 8")
    high = result(12, f"lshr i64 {meta}, 40")
    bits = result(13, f"trunc i64 {high} to i32")
    fmt = result(14, f"and i32 {bits}, 63")
    zero = result(15, f"icmp eq i32 {fmt}, 0")
    require(lines[16].startswith(f"br i1 {zero}, label %{native}, label %"), "native selector")
    tex = result(18, "load ptr addrspace(1), ptr addrspace(2) %0, align 8")
    require(f"(ptr addrspace(1) {tex}" in lines[19] and "texture_buffer" in lines[19], "native texture")
    # Generated parameters precede the first temporary. Neither the intrinsic
    # arguments nor its return may use a value derived from the metadata.
    first = int(lines[0].split(" = ")[0][1:])
    result_ids = set(re.findall(r"%(\d+) = call", lines[19]))
    allowed = {str(i) for i in range(first)} | {tex[1:]} | result_ids
    require(set(re.findall(r"%(\d+)", lines[19] + lines[20])) <= allowed, "native arguments")


def inspect(ir, counts):
    counts["modules"] += 1
    if "texture_buffer" not in ir and "__port_tbuf_" not in ir:
        return
    counts["typed modules"] += 1
    before = counts["native branches"]
    for fn in re.split(r"^define ", ir, flags=re.M)[1:]:
        header, body = fn.split("\n}", 1)[0].split("\n", 1)
        name = header.split("@", 1)[1].split("(", 1)[0]
        calls = re.findall(r"call [^@\n]*@air\.[^\s(]*texture_buffer", body)
        if name.startswith("__port_tbuf_") and not name.endswith("_slow"):
            require(len(calls) == 1, "unknown native intrinsic count")
            check_branch(body)
            counts["native branches"] += 1
            continue
        require(not calls, "unwrapped texture-buffer call")
        if name.startswith("__port_tbuf_"):
            counts["software helpers"] += 1
            continue
        # In the reviewed typed modules, every other scalar i64 constant
        # load is truncated to the low word. Flag new uses for inspection.
        for value in re.findall(r"(%[\w.]+) = load i64, ptr addrspace\(2\)", body):
            uses = re.findall(rf"{re.escape(value)}(?![\w.])", body)
            require(len(uses) == 2 and f"trunc i64 {value} to i32" in body, "other i64 load")
            counts["low word loads"] += 1
    require(counts["native branches"] > before, "typed module without known wrappers")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--llvm-dis", default="llvm-dis")
    parser.add_argument("roots", nargs="+", type=Path)
    args = parser.parse_args()
    for root in args.roots:
        counts = Counter()
        for file in sorted(root.rglob("*.aw2s")):
            try:
                for code in modules(file.read_bytes()):
                    ir = subprocess.check_output([args.llvm_dis, "-o", "-", "-"], input=code)
                    inspect(ir.decode(), counts)
            except (ValueError, IndexError, struct.error) as exc:
                raise SystemExit(f"{file}: {exc}") from exc
            counts["records"] += 1
        require(counts["native branches"], f"no typed dispatch wrappers under {root}")
        print(root, dict(counts), flush=True)


if __name__ == "__main__":
    main()
