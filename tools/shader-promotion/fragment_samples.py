#!/usr/bin/env python3
"""Independently verify the saved 32-bit attachment words in a fragment replay."""
import argparse
import hashlib
import json
import operator
from pathlib import Path
import re
import sys


def require(condition, message):
    if not condition:
        raise ValueError(message)


def number(value):
    require(type(value) is int and value >= 0, "expected an unsigned integer")
    return value


def unique(pairs):
    result = {}
    for key, value in pairs:
        require(key not in result, f"duplicate JSON key {key!r}")
        result[key] = value
    return result


def document(path, expected):
    require(path.is_file() and not path.is_symlink(), f"missing regular file {path.name}")
    data = path.read_bytes()
    digest = hashlib.sha256(data).hexdigest()
    require(expected == digest, f"bad digest for {path.name}")
    return json.loads(data, object_pairs_hook=unique)


class Samples:
    """A content key names exactly one saved image. Retain counts, never images."""

    def __init__(self, directory, pins):
        self.directory = directory
        self.pins = pins
        self.counts = {}
        self.keys = set()

    def file(self, key, size):
        require(re.fullmatch("[0-9a-f]{64}", key), "invalid image key")
        name = key + ".samples"
        path = self.directory / name
        require(self.pins[name] == key, f"unbound sample {name}")
        require(path.is_file() and not path.is_symlink() and path.stat().st_size == size,
                f"wrong image size or type for {name}")
        return path

    def count(self, a, b, pixels):
        size = 4 * pixels
        pair = (a, b, size)
        if pair in self.counts:
            return self.counts[pair]
        left, right = self.file(a, size), self.file(b, size)
        first, second = hashlib.sha256(), hashlib.sha256()
        changed = 0
        with left.open("rb") as before, right.open("rb") as after:
            remaining = size
            while remaining:
                n = min(remaining, 64 * 1024)
                one, two = before.read(n), after.read(n)
                require(len(one) == len(two) == n, "short sample read")
                first.update(one)
                second.update(two)
                if one != two:
                    # Equality is independent of host endianness. Do not convert
                    # floats or count the individual bytes of an altered pixel.
                    changed += sum(map(operator.ne, memoryview(one).cast("I"),
                                       memoryview(two).cast("I")))
                remaining -= n
            require(not before.read(1) and not after.read(1), "trailing sample bytes")
        require(first.hexdigest() == a and second.hexdigest() == b, "changed sample bytes")
        self.keys.update((a, b))
        self.counts[pair] = changed
        return changed


def verify_draw(row, summary, order, samples, slots):
    require(row["gpuSuccess"] is True and row["argumentsEqual"] is True,
            "GPU execution or argument comparison failed")
    require(isinstance(order, list) and len(order) >= 3 and order[0] == order[-1] == "signed"
            and any(label != "signed" for label in order), "expected a bracketed comparison")
    require(all(isinstance(label, str) and label for label in order)
            and row["sequence"] == order == summary["order"]
            and [r["name"] for r in row["renders"]] == order, "different render order")
    require(len(row["planes"]) == len(row["attachments"]) == slots, "incomplete attachments")
    changed = []
    for i, (attachment, plane) in enumerate(zip(row["attachments"], row["planes"])):
        require(number(attachment["slot"]) == i == number(plane["slot"]), "wrong slot")
        pixels = number(attachment["width"]) * number(attachment["height"])
        require(pixels > 0 and len(plane["outputs"]) == len(order), "missing pixels or outputs")
        base, reference = plane["preimage"], plane["original"]
        written = samples.count(base, reference, pixels)
        require(written == number(plane["writtenDiff"]), f"wrong reference count at slot {i}")
        changed.append(written)
        for j, output in enumerate(plane["outputs"]):
            key = output["sha"]
            # A repeated key references the same file checked above. When a
            # different key appears, recount its differences before rejecting.
            if key != reference:
                difference = samples.count(reference, key, pixels)
                raise ValueError(f"slot {i} render {j} ({order[j]}), differing words = {difference}")
            require(number(output["changed"]) == written and number(output["differences"]) == 0,
                    f"wrong output counters at slot {i}, render {j}")
    require(any(changed[:-1]), "no color writes in the reference")
    require([number(n) for n in summary["changed"]] == changed
            and [[number(n) for n in line] for line in summary["differences"]]
            == [[0] * slots for _ in order], "receipt counters disagree")
    return changed


def verify(directory, receipt, digest, slots=6):
    """Check attachment evidence only. Timing and routing require separate checks."""
    require(number(slots) >= 2, "expected color and depth")
    info = document(receipt, digest)
    require(info["complete"] is True and info["control_match"] is True
            and number(info["exit"]) == 0, "failed replay")
    pins = info["observations"]
    plan = document(directory / "replay.json", pins["replay.json"])
    draws = plan["draws"]
    require(number(plan["version"]) == 1 and isinstance(draws, dict) and draws
            and set(draws) == set(info["draws"]), "different draw lists or unsupported version")
    samples = Samples(directory, pins)
    results = {}
    devices = set()
    for name, config in draws.items():
        match = re.fullmatch(r"draw-(0|[1-9][0-9]*)-(0|[1-9][0-9]*)", name)
        require(match and config["save"] is True, f"missing saved draw {name!r}")
        file = name + ".json"
        row = document(directory / file, pins[file])
        frame, index = map(int, match.groups())
        require(number(row["frame"]) == frame and number(row["ordinal"]) == index,
                f"wrong draw identity for {name}")
        key = row["recipe"]
        require(re.fullmatch("[0-9a-f]{32}", key) and plan["recipes"][str(index)] == key,
                f"unexpected shader recipe for {name}")
        require(isinstance(row["device"], str) and row["device"] and number(row["registry"]) > 0,
                "missing GPU identity")
        devices.add((row["device"], row["registry"]))
        order = config["order"]
        changed = verify_draw(row, info["draws"][name], order, samples, slots)
        results[name] = dict(changed=changed, recipe=key, renders=len(order))
    require(len(devices) == 1, "mixed devices")
    device, registry = devices.pop()
    return dict(receipt_sha256=digest, device=device, registry=registry, draws=results,
                slots=slots, distinct_images=len(samples.keys), samples_exact=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path, help="directory containing replay.json")
    parser.add_argument("receipt", type=Path, help="completed replay statistics JSON")
    parser.add_argument("--sha256", required=True, help="expected SHA-256 of the receipt")
    parser.add_argument("--slots", type=int, default=6, help="color attachments plus final depth")
    args = parser.parse_args()
    try:
        print(json.dumps(verify(args.directory, args.receipt, args.sha256, args.slots),
                         indent=2, sort_keys=True))
    except (KeyError, IndexError, TypeError, ValueError, OSError) as error:
        print(f"fragment samples rejected: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
