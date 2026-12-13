"""Count static branch sites in saved shader disassembly. Never changes policy."""

import argparse
from collections import Counter
import gzip
import hashlib
import json
from pathlib import Path
import re
import zlib


# dxc -dumpbin and metal-objdump print one definition header per line.
# Keep a quoted LLVM name intact, including escapes in mangled symbols.
SYMBOL = r'(?:"[^"]+"|[-a-zA-Z$._0-9]+)'
FUNCTION = re.compile(r"define\s+[^@]*@(" + SYMBOL + r")\(.*\).*{\s*$")
ASSIGN = re.compile(r"^%" + SYMBOL + r"\s*=\s*")
TARGET = re.compile(r'target triple\s*=\s*"([^"]+)"')
CALL = re.compile(r"(?:(?:musttail|notail|tail)\s+)?call\s+.*?@(" + SYMBOL + r")\(")
DXIL_SAMPLE = re.compile(r"dx\.op\.sample(?:Cmp)?(?:Bias|Grad|Level|LevelZero)?\.")
INTEGER = r"(?:-?[0-9]+|true|false)"
LABEL = r"label\s+%" + SYMBOL
SWITCH = re.compile(
    r"switch\s+i([1-9][0-9]*)\s+(?:%" + SYMBOL + "|" + INTEGER
    + r"|undef|poison)\s*,\s*" + LABEL + r"\s*\[(.*)"
)
CASE = re.compile(r"i([1-9][0-9]*)\s+(" + INTEGER + r")\s*,\s*" + LABEL)
# Attachments and disassembler comments are not case labels.
TRAILING = re.compile(r"\s*(?:,\s*![^;\n]+)?(?:;.*)?$")
OTHER_TRANSFERS = {
    "indirectbr", "callbr", "invoke", "resume", "catchret", "catchswitch", "cleanupret"
}
TEXTURE_COLUMNS = (
    "texture_null_tests", "texture_reads", "texture_block_reads", "texture_gathers",
    "texture_samples",
)
COLUMNS = (
    "br", "conditional_br", "unconditional_br", "switch", "other_transfers",
    "switch_cases", "branch_sites", "branch_successors",
    "phi", "select", "load", "store", "quad_any", "quad_ballot", "quad_min",
    *TEXTURE_COLUMNS,
)


def texture_site(name):
    """Classify one named intrinsic, independent of its result width."""
    if name.startswith("air.is_null_texture_"):
        return "texture_null_tests"
    if name.startswith(("air.block_read_texture_", "air.sparse_block_read_texture_")):
        return "texture_block_reads"
    if name.startswith(("air.read_texture_", "dx.op.textureLoad.")):
        return "texture_reads"
    if name.startswith(("air.gather_texture_", "air.gather_depth_", "air.gather_compare_",
                        "dx.op.textureGather.", "dx.op.textureGatherCmp.", "dx.op.textureGatherRaw.")):
        return "texture_gathers"
    if name.startswith("air.sample_") or DXIL_SAMPLE.match(name):
        return "texture_samples"
    return None


def count_instruction(counts, line):
    instr = ASSIGN.sub("", line, count=1)
    op = instr.split(None, 1)[0]
    if op == "br":
        if re.match(r"br\s+label\s+%", instr):
            counts["unconditional_br"] += 1
        elif re.match(r"br\s+i1\s+", instr):
            counts["conditional_br"] += 1
        else:
            raise ValueError(f"unsupported branch syntax: {line[:120]}")
        counts["br"] += 1
    elif op in {"switch", "phi", "select", "load", "store"}:
        counts[op] += 1
    elif op in OTHER_TRANSFERS:
        counts["other_transfers"] += 1
    elif match := CALL.match(instr):
        name = match[1].strip('"')
        if name in {"air.quad_any", "air.quad_ballot"}:
            counts[name[4:]] += 1
        elif name.startswith("air.quad_min."):
            counts["quad_min"] += 1
        elif category := texture_site(name):
            counts[category] += 1
    return op


def switch_cases(line, width, cases, number):
    """Consume a disassembler case list. Include repeated destinations."""
    line = line.lstrip()
    while line and not line.startswith(";"):
        if line.startswith("]") and TRAILING.fullmatch(line[1:]):
            return True
        match = CASE.match(line)
        if not match or match[1] != width:
            raise ValueError(f"malformed switch case on line {number}")
        raw = match[2]
        if raw in {"true", "false"} and width != "1":
            raise ValueError(f"wrong boolean case type on line {number}")
        value = int({"true": "1", "false": "0"}.get(raw, raw))
        # Shader integer widths only. Treat -1 and the maximum unsigned
        # value as the same case, and never allocate a caller-sized bitset.
        if len(width) > 3 or int(width) > 128:
            raise ValueError(f"unsupported switch width on line {number}")
        modulus = 1 << int(width)
        if not -(modulus // 2) <= value < modulus or value % modulus in cases:
            raise ValueError(f"invalid or duplicate switch case on line {number}")
        cases.add(value % modulus)
        line = line[match.end():].lstrip()
    return False


def inspect(lines, entry):
    """Read one LLVM module. Keep the selected function and all helpers separate."""
    digest = hashlib.sha256()
    target = active = last = None
    switch_width = None
    cases = set()
    functions = {}
    for number, raw in enumerate(lines, start=1):
        digest.update(raw)
        line = raw.decode("utf-8").strip()
        if not line or line.startswith(";"):
            continue
        if switch_width is not None:
            if switch_cases(line, switch_width, cases, number):
                functions[active]["switch_cases"] += len(cases)
                switch_width = None
            continue
        if m := TARGET.fullmatch(line):
            if target is not None or active is not None:
                raise ValueError("multiple or nested LLVM modules")
            target = m[1]
        elif line.startswith("define "):
            m = FUNCTION.fullmatch(line)
            if active is not None or m is None:
                raise ValueError(f"invalid definition header on line {number}")
            active = m[1].strip('"')
            if active in functions:
                raise ValueError(f"duplicate definition of {active}")
            functions[active] = Counter(dict.fromkeys(COLUMNS, 0))
            last = None
        elif line == "}":
            if active is None or last not in OTHER_TRANSFERS | {
                "ret", "unreachable", "br", "switch"
            }:
                raise ValueError(f"unexpected end of function on line {number}")
            active = None
        elif active is not None:
            last = count_instruction(functions[active], line)
            if last == "switch":
                match = SWITCH.fullmatch(line)
                if not match:
                    raise ValueError(f"unsupported switch syntax on line {number}")
                cases.clear()
                if switch_cases(match[2], match[1], cases, number):
                    functions[active]["switch_cases"] += len(cases)
                else:
                    switch_width = match[1]
    if active is not None:
        raise ValueError(f"truncated function {active}")
    if not target or not re.match(r"^(?:air(?:32|64)(?:_|-)|dxil-)", target):
        raise ValueError("expected a DXIL or AIR target")
    if entry not in functions:
        raise ValueError(f"no definition of {entry}")
    total = Counter(dict.fromkeys(COLUMNS, 0))
    for row in functions.values():
        row["branch_sites"] = row["br"] + row["switch"]
        row["branch_successors"] = (
            row["branch_sites"] + row["conditional_br"] + row["switch_cases"]
        )
        total.update(row)
    return {
        "entry_name": entry,
        "target": target,
        "text_sha256": digest.hexdigest(),
        "entry": functions[entry],
        "module": total,
        "helpers": {k: v for k, v in functions.items() if k != entry},
    }


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--stage", action="append", required=True, nargs=3,
        metavar=("LABEL", "ENTRY", "DISASSEMBLY"),
        help="Label, function name, and one saved DXIL or AIR listing (optionally gzipped)",
    )
    stages = {}
    for label, entry, filename in parser.parse_args(argv).stage:
        if label in stages:
            parser.error(f"duplicate stage label {label!r}")
        source = Path(filename)
        try:
            with (gzip.open(source, "rb") if source.suffix == ".gz" else source.open("rb")) as f:
                stages[label] = inspect(f, entry)
        except (OSError, EOFError, ValueError, zlib.error) as error:
            parser.error(f"{source}: {error}")
    print(json.dumps({
        "scope": "Static instruction sites. No execution, parity or performance inference.",
        "stages": stages,
    }, sort_keys=True, indent=2))


if __name__ == "__main__":
    main()
