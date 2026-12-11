"""Measure static AIR value lifetimes in a trusted, saved Metal disassembly."""

import argparse
from collections import Counter, deque
from contextlib import contextmanager
from dataclasses import dataclass
import gzip
from io import BytesIO
import json
from pathlib import Path
import re
import zlib

import branch_sites


@dataclass(frozen=True)
class Step:
    number: int
    result: int  # zero for a void instruction
    sources: frozenset
    opcode: str
    callee: str = ""


@dataclass
class Block:
    # All phi definitions are simultaneous. Incoming values belong to
    # predecessor edges and never appear in the instruction stream.
    phis: set
    steps: list
    successors: set


def solve(blocks, edges):
    """Compute the live sets on either side of each block, including loops."""
    count = len(blocks)
    predecessors = [set() for _ in blocks]
    defined, needed = [], []
    for index, block in enumerate(blocks):
        defs = set(block.phis)
        uses = set()
        for step in block.steps:
            uses.update(step.sources - defs)
            if step.result:
                defs.add(step.result)
        defined.append(defs)
        needed.append(uses)
        for child in block.successors:
            predecessors[child].add(index)
    if any(a not in predecessors[b] for a, b in edges):
        raise ValueError("phi refers to a nonexistent edge")

    before = [set() for _ in blocks]
    after = [set() for _ in blocks]
    queue = deque(reversed(range(count)))
    pending = set(queue)
    while queue:
        index = queue.popleft()
        pending.remove(index)
        out = set()
        for child in blocks[index].successors:
            out.update(before[child])
            out.update(edges.get((index, child), ()))
        after[index] = out
        live = needed[index] | (out - defined[index])
        if live != before[index]:
            before[index] = live
            for pred in predecessors[index] - pending:
                queue.append(pred)
                pending.add(pred)
    return before, after


def words(ty, layout):
    """Count a word per scalar up to 32 bits, without aggregate padding."""
    kind = ty.type_kind.name
    if kind == "pointer":
        return (layout.get_abi_size(ty) + 3) // 4
    if kind in ("integer", "float", "half", "bfloat", "double"):
        return (ty.type_width + 31) // 32
    if kind in ("vector", "array"):
        element, = ty.elements
        return ty.element_count * words(element, layout)
    if kind == "struct" and not ty.is_opaque_struct:
        return sum(words(t, layout) for t in ty.elements)
    raise ValueError(f"unsupported AIR value type {ty}")


def graph(function, layout):
    labels = list(function.blocks)
    blocks = {b: n for n, b in enumerate(labels)}
    steps = [list(b.instructions) for b in labels]
    arguments = list(function.arguments)
    ids = {}
    sizes = {}
    definitions = {}
    positions = {}
    for value in arguments + [i for group in steps for i in group]:
        if value.type.type_kind.name != "void":
            index = len(ids) + 1
            ids[value] = index
            sizes[index] = words(value.type, layout)
            definitions[index] = "argument"
            positions[index] = 0

    result, edges = [], {}
    sites = Counter()
    number = 0
    for index, group in enumerate(steps):
        if not group or group[-1].opcode not in ("br", "switch", "ret", "unreachable"):
            raise ValueError("unsupported AIR terminator")
        block = Block(set(), [], set())
        for inst in group:
            number += 1
            op = inst.opcode
            sites[op] += 1
            dest = ids.get(inst, 0)
            if dest:
                definitions[dest] = op
                positions[dest] = number
            operands = list(inst.operands)
            if op == "phi":
                block.phis.add(dest)
                for value, parent in zip(operands, inst.incoming_blocks, strict=True):
                    incoming = edges.setdefault((blocks[parent], index), set())
                    if value in ids:
                        incoming.add(ids[value])
                continue
            if op in ("br", "switch"):
                block.successors.update(blocks[v] for v in operands if v in blocks)
                sites["successors"] += sum(v in blocks for v in operands)
            name = ""
            if op == "call":
                if not operands or operands[-1].value_kind.name != "function":
                    raise ValueError("indirect call in AIR entry")
                name = operands[-1].name
            sources = frozenset(ids[v] for v in operands if v in ids)
            block.steps.append(Step(number, dest, sources, op, name))
        result.append(block)
    return result, edges, sizes, definitions, positions, sites


def measure(blocks, edges, sizes, definitions, positions, details=False):
    before, after = solve(blocks, edges)
    peak_words = peak_values = largest_carry = helper_carry = 0
    site = None
    calls = []
    for index, block in enumerate(blocks):
        live = set(after[index])
        for step in reversed(block.steps):
            live.discard(step.result)
            if step.opcode == "call":
                carry = sum(sizes[i] for i in live)
                largest_carry = max(largest_carry, carry)
                if not step.callee.startswith(("air.", "llvm.")):
                    helper_carry = max(helper_carry, carry)
                row = {
                    "instruction": step.number, "block": index, "callee": step.callee,
                    "across_values": len(live), "across_words": carry,
                }
                if details:
                    row["across_ids"] = sorted(live)
                calls.append(row)
            live.update(step.sources)
            width = sum(sizes[i] for i in live)
            peak_values = max(peak_values, len(live))
            if site is None or width > peak_words:
                peak_words = width
                site = {
                    "instruction": step.number, "block": index, "opcode": step.opcode,
                    "live_values": len(live),
                    "origins": dict(Counter(definitions[i] for i in live)),
                }
                if details:
                    site["live_ids"] = sorted(live)
        if live - block.phis != before[index]:
            raise ValueError("inconsistent backward transfer")
    calls.sort(key=lambda x: x["instruction"])
    result = {
        "blocks": len(blocks), "peak_words": peak_words, "peak_values": peak_values,
        "peak_site": site, "max_across_call_words": largest_carry,
        "max_across_helper_words": helper_carry, "calls": calls,
    }
    if details:
        result["values"] = [
            {"id": v, "words": size, "definition": definitions[v], "instruction": positions[v]} for v, size in sizes.items()
        ]
    return result


@contextmanager
def verified_module(data, entry):
    """Keep LLVM handles inside the verified module's lifetime."""
    # Only the optional, offline analysis imports LLVM. The branch counter
    # independently checks the unmodified disassembly and hashes all its bytes.
    try:
        import llvmlite.binding as llvm
    except ImportError as error:
        raise ValueError("this offline diagnostic requires llvmlite") from error
    stats = branch_sites.inspect(BytesIO(data), entry)
    if not stats["target"].startswith("air64"):
        raise ValueError("expected a 64-bit AIR module")
    text = data.decode("utf-8")
    starts = list(re.finditer(r"^source_filename\s*=", text, re.M))
    if len(starts) != 1:
        raise ValueError("expected one AIR source filename")
    start = starts[0].start()
    # metal-objdump prefixes the assembly with a file and a module label.
    if re.search(r"^\s*(?:define\s|declare\s|target\s|@|%|!)", text[:start], re.M):
        raise ValueError("unexpected module contents before source filename")
    with llvm.create_context() as context, llvm.parse_assembly(text[start:], context) as module:
        module.verify()
        if entry not in {f.name for f in module.functions if not f.is_declaration}:
            raise ValueError("LLVM could not resolve the requested AIR definition")
        if module.triple != stats["target"] or not module.data_layout:
            raise ValueError("missing data layout or ambiguous target")
        yield llvm, module, stats


def inspect(data, entry, details=False):
    with verified_module(data, entry) as (llvm, module, stats):
        with llvm.create_target_data(module.data_layout) as layout:
            blocks, edges, sizes, definitions, positions, sites = graph(
                module.get_function(entry), layout
            )
        for key, field in (("br", "br"), ("switch", "switch"), ("phi", "phi"),
                           ("successors", "branch_successors")):
            if sites[key] != stats["entry"][field]:
                raise ValueError(f"independent {field} counts differ")
    return {
        "entry_name": entry, "target": stats["target"], "text_sha256": stats["text_sha256"],
        "llvm_version": list(llvm.llvm_version_info),
        "entry": measure(blocks, edges, sizes, definitions, positions, details),
    }


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("disassembly", type=Path)
    parser.add_argument("--entry", required=True)
    parser.add_argument("--details", action="store_true")
    args = parser.parse_args(argv)
    try:
        data = args.disassembly.read_bytes()
        if data.startswith(b"\x1f\x8b"):
            data = gzip.decompress(data)
        result = inspect(data, args.entry, args.details)
    except (ValueError, RuntimeError, OSError, EOFError, zlib.error) as error:
        parser.error(str(error))
    print(json.dumps(result, sort_keys=True))


if __name__ == "__main__":
    main()
