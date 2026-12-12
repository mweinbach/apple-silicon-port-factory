"""Attribute static AIR branches and selects to the predicates that drive them."""

import argparse
from collections import Counter
import gzip
import hashlib
import json
from pathlib import Path
import re
import zlib

from air_liveness import verified_module


def cyclic(successors, predecessors):
    """Return exactly the blocks on directed cycles, including single-block loops."""
    # Two iterative traversals also handle very long chains in unoptimized AIR.
    finished = []
    seen = set()
    for root in range(len(successors)):
        if root in seen:
            continue
        stack = [(root, False)]
        while stack:
            node, visited = stack.pop()
            if visited:
                finished.append(node)
            elif node not in seen:
                seen.add(node)
                stack.append((node, True))
                stack.extend((n, False) for n in successors[node] if n not in seen)

    loops = set()
    while finished:
        root = finished.pop()
        if root not in seen:
            continue
        component = {root}
        stack = [root]
        seen.remove(root)
        while stack:
            for pred in predecessors[stack.pop()]:
                if pred in seen:
                    seen.remove(pred)
                    component.add(pred)
                    stack.append(pred)
        if len(component) > 1 or root in successors[root]:
            loops.update(component)
    return loops


def callee(inst):
    target = list(inst.operands)[-1]
    if target.value_kind.name != "function" or not target.name:
        raise ValueError("indirect or unnamed AIR call")
    return target.name


def predicate(value, definitions):
    inst = definitions.get(value)
    if inst is None:
        if value.value_kind.name == "argument":
            return "argument"
        if value.is_constant:
            return "constant"
        raise ValueError("no definition for AIR predicate")
    if inst.opcode == "icmp":
        if any(arg.value_kind.name == "constant_pointer_null" for arg in inst.operands):
            return "icmp.pointer_null"
    if inst.opcode == "call":
        return "call." + callee(inst)
    return inst.opcode


INTEGER_BINARY = frozenset((
    "add", "sub", "mul", "udiv", "sdiv", "urem", "srem",
    "shl", "lshr", "ashr", "and", "or", "xor",
))
INTEGER_CAST = frozenset(("sext", "zext", "trunc"))


def operand_shape(ty):
    """Preserve vector shape. An integer comparison can also test pointers."""
    if ty.type_kind.name == "vector":
        element, = ty.elements
        return f"v{ty.element_count}{operand_shape(element)}"
    if ty.type_kind.name == "integer":
        return f"i{ty.type_width}"
    if ty.type_kind.name == "pointer":
        return "ptr"
    raise ValueError(f"unsupported AIR integer operand type {ty}")


def integer_operation(inst):
    op = inst.opcode
    if op in INTEGER_BINARY:
        return f"{op}.{operand_shape(inst.type)}"
    if op == "icmp" or op in INTEGER_CAST:
        # The result of icmp is a predicate regardless of the input width.
        source = operand_shape(next(iter(inst.operands)).type)
        if op == "icmp":
            return f"{op}.{source}"
        return f"{op}.{source}.{operand_shape(inst.type)}"
    return None


def function_counts(function):
    """Count each transfer as printed. Only join detection deduplicates edges."""
    blocks = list(function.blocks)
    indices = {block: i for i, block in enumerate(blocks)}
    body = [list(b.instructions) for b in blocks]
    definitions = {inst: inst for group in body for inst in group if inst.type.type_kind.name != "void"}
    following = [set() for _ in blocks]
    incoming = [set() for _ in blocks]
    counts = Counter()
    conditions = Counter()
    calls = Counter()
    operations = Counter()
    integer_ops = Counter()
    tests = Counter()
    select_conditions = Counter()
    select_tests = Counter()
    for index, group in enumerate(body):
        end = group[-1]
        if end.opcode not in ("br", "switch", "ret", "unreachable"):
            raise ValueError("unsupported AIR terminator")
        for inst in group:
            operations[inst.opcode] += 1
            key = integer_operation(inst)
            if key is not None:
                integer_ops[key] += 1
            if inst.opcode == "call":
                calls[callee(inst)] += 1
        for operand in end.operands:
            if operand.value_kind.name == "basic_block":
                child = indices[operand]
                following[index].add(child)
                incoming[child].add(index)
                counts["branch_successors"] += 1

    loops = cyclic(following, incoming)
    for index, group in enumerate(body):
        for inst in group:
            if inst.opcode != "select":
                continue
            value = next(iter(inst.operands))
            select_conditions[predicate(value, definitions)] += 1
            if index in loops:
                counts["select_on_cycle"] += 1
            if not value.is_constant:
                select_tests[value] += 1
        end = group[-1]
        if end.opcode not in ("br", "switch"):
            continue
        counts[end.opcode] += 1
        if index in loops:
            counts[end.opcode + "_on_cycle"] += 1
        if end.opcode == "switch":
            continue
        operands = list(end.operands)
        if len(operands) == 1:
            counts["unconditional_br"] += 1
            dest, = following[index]
            if len(incoming[dest]) > 1:
                counts["jumps_to_join"] += 1
                if body[dest][0].opcode == "phi":
                    counts["jumps_to_phi_join"] += 1
        else:
            counts["conditional_br"] += 1
            value = operands[0]
            conditions[predicate(value, definitions)] += 1
            if not value.is_constant:
                tests[value] += 1
    counts["repeated_condition_sites"] = sum(n - 1 for n in tests.values())
    # Resolve the overlap after seeing every branch, including later blocks.
    # An SSA condition shared by 18 selects can still be computed only once.
    counts["select_with_branch_predicate"] = sum(n for v, n in select_tests.items() if v in tests)
    fanout = Counter(str(n) for n in select_tests.values())
    return counts, conditions, calls, operations, select_conditions, fanout, integer_ops


def summary(rows):
    totals = [Counter() for _ in range(7)]
    for row in rows:
        for dest, values in zip(totals, row, strict=True):
            dest.update(values)
    counts, conditions, calls, operations, select_conditions, fanout, integer_ops = totals
    fields = ("br", "conditional_br", "unconditional_br", "switch", "branch_successors",
              "br_on_cycle", "switch_on_cycle", "jumps_to_join", "jumps_to_phi_join",
              "repeated_condition_sites", "select_on_cycle", "select_with_branch_predicate")
    return {
        **{k: counts[k] for k in fields},
        "conditions": dict(conditions), "calls": dict(calls), "operations": dict(operations),
        "integer_operations": dict(integer_ops),
        "select_conditions": dict(select_conditions), "select_fanout": dict(fanout),
    }


def inspect(data, entry):
    with verified_module(data, entry) as (llvm, module, stats):
        bodies = {}
        for function in module.functions:
            if function.is_declaration:
                continue
            if not function.name or function.name in bodies:
                raise ValueError("unnamed or duplicate AIR body")
            bodies[function.name] = function_counts(function)
        reachable = set()
        todo = [entry]
        while todo:
            name = todo.pop()
            if name in reachable:
                continue
            reachable.add(name)
            todo.extend(c for c in bodies[name][2] if c in bodies and c not in reachable)
        result = {
            "entry_name": entry,
            "target": stats["target"],
            "text_sha256": stats["text_sha256"],
            "llvm_version": list(llvm.llvm_version_info),
            "entry": summary([bodies[entry]]),
            "reachable": summary(bodies[k] for k in sorted(reachable)),
            "reachable_names": sorted(reachable),
            "module": summary(bodies.values()),
            "functions": {k: summary([v]) for k, v in bodies.items()},
        }
        for scope in ("entry", "module"):
            if sum(result[scope]["select_conditions"].values()) != stats[scope]["select"]:
                raise ValueError(f"independent {scope} select counts differ")
            for key in ("br", "conditional_br", "unconditional_br", "switch", "branch_successors"):
                if result[scope][key] != stats[scope][key]:
                    raise ValueError(f"independent {scope} {key} counts differ")
    return result


def inspect_library(data):
    """Verify every labelled definition in one metal-objdump MODULE_LIST."""
    header = re.match(rb"[^\r\n]+:\r?\nDisassembly of section MODULE_LIST:\r?\n\r?\n", data)
    labels = list(re.finditer(rb"^0x([0-9a-fA-F]{1,16}) -- ([-a-zA-Z$._0-9]+):\r?\n", data, re.M))
    if not header or not labels or header.end() != labels[0].start():
        raise ValueError("expected a Metal MODULE_LIST with labelled entries")
    previous = -1
    modules = {}
    for i, label in enumerate(labels):
        offset = int(label[1], 16)
        name = label[2].decode("ascii")
        if offset <= previous or name in modules:
            raise ValueError("duplicate name or out-of-order Metal module")
        previous = offset
        end = labels[i + 1].start() if i + 1 < len(labels) else len(data)
        # Require the label, source name and an actual function definition to
        # agree. Never let one module supply a missing entry in another.
        expected = b'source_filename = "' + label[2] + b'"'
        if not data.startswith((expected + b"\n", expected + b"\r\n"), label.end(), end):
            raise ValueError("Metal module label and source filename disagree")
        modules[name] = inspect(data[label.start():end], name)
    if len({row["target"] for row in modules.values()}) != 1:
        raise ValueError("mixed AIR targets in Metal library")
    return {"text_sha256": hashlib.sha256(data).hexdigest(), "modules": modules}


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("disassembly", type=Path)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--entry", help="function in a single AIR module")
    mode.add_argument("--module-list", action="store_true",
                      help="report each labelled module of one Metal library separately")
    args = parser.parse_args(argv)
    try:
        data = args.disassembly.read_bytes()
        if data.startswith(b"\x1f\x8b"):
            data = gzip.decompress(data)
        result = inspect_library(data) if args.module_list else inspect(data, args.entry)
    except (OSError, EOFError, ValueError, RuntimeError, zlib.error) as error:
        parser.error(str(error))
    print(json.dumps(result, sort_keys=True))


if __name__ == "__main__":
    main()
