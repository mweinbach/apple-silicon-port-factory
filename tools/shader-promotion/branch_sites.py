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
OTHER_TRANSFERS = {
    "indirectbr", "callbr", "invoke", "resume", "catchret", "catchswitch", "cleanupret"
}
COLUMNS = (
    "br", "conditional_br", "unconditional_br", "switch", "other_transfers",
    "phi", "select", "load", "store", "quad_any", "quad_ballot",
    "texture_null_tests", "texture_reads", "texture_samples",
)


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
        elif name.startswith("air.is_null_texture_"):
            counts["texture_null_tests"] += 1
        elif name.startswith(("air.read_texture_", "dx.op.textureLoad.")):
            counts["texture_reads"] += 1
        elif name.startswith("air.sample_") or DXIL_SAMPLE.match(name):
            counts["texture_samples"] += 1
    return op


def inspect(lines, entry):
    """Read one LLVM module. Keep the selected function and all helpers separate."""
    digest = hashlib.sha256()
    target = active = last = None
    in_switch = False
    functions = {}
    for number, raw in enumerate(lines, start=1):
        digest.update(raw)
        line = raw.decode("utf-8").strip()
        if not line or line.startswith(";"):
            continue
        if in_switch:
            if line.startswith("]"):
                in_switch = False
            elif not re.match(r"i[0-9]+\s+[^,]+,\s*label\s+%", line):
                raise ValueError(f"malformed switch on line {number}")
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
                if "[" not in line:
                    raise ValueError(f"unsupported switch syntax on line {number}")
                in_switch = "]" not in line.split("[", 1)[1]
    if active is not None:
        raise ValueError(f"truncated function {active}")
    if not target or not re.match(r"^(?:air(?:32|64)(?:_|-)|dxil-)", target):
        raise ValueError("expected a DXIL or AIR target")
    if entry not in functions:
        raise ValueError(f"no definition of {entry}")
    total = Counter(dict.fromkeys(COLUMNS, 0))
    for row in functions.values():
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
