#!/usr/bin/env python3
"""Diagnose wave-ordered append streams without granting strict replay credit."""

import argparse
from dataclasses import asdict, dataclass
import hashlib
import json
import operator
from pathlib import Path
import struct
import sys


def require(ok, message):
    if not ok:
        raise ValueError(message)


@dataclass(frozen=True)
class Layout:
    grid: tuple[int, int]
    extent: tuple[int, int]
    wave: tuple[int, int]
    bits: tuple[int, int]

    def __post_init__(self):
        for pair in (self.grid, self.extent, self.wave, self.bits):
            require(len(pair) == 2 and all(type(v) is int and v > 0 for v in pair),
                    "expected pairs of positive integers")
        require(sum(self.bits) <= 32, "coordinate fields exceed the word size")
        for n, size, tile, bits in zip(self.grid, self.extent, self.wave, self.bits):
            require(size <= n <= 1 << bits, "extent or grid exceeds its bounds")
            require(n % tile == 0, "wave tiles must cover the dispatch exactly")


@dataclass(frozen=True)
class Stream:
    counter: bytes
    records: bytes

    @property
    def end(self):
        require(len(self.counter) == 4, "expected a single 32-bit counter")
        require(len(self.records) % 4 == 0, "partial record")
        n, = struct.unpack("<I", self.counter)
        require(n <= len(self.records) // 4, "counter exceeds capacity")
        return n

    def describe(self):
        return dict(count=self.end, counter_sha256=hashlib.sha256(self.counter).hexdigest(),
                    records_sha256=hashlib.sha256(self.records).hexdigest())


def entries(layout, before, after, info):
    start, end = before.end, after.end
    require(start <= end, "counter went backwards")
    require(len(before.records) == len(after.records), "capacity changed")
    old, new = memoryview(before.records), memoryview(after.records)
    require(old[:4 * start] == new[:4 * start], "modified seeded prefix")
    require(old[4 * end:] == new[4 * end:], "modified tail after counter")
    width, height = layout.grid
    nx, ny = layout.extent
    tw, th = layout.wave
    xb, yb = layout.bits
    xm, ym = (1 << xb) - 1, (1 << yb) - 1
    active = previous = None
    seen = set()
    zeros = padded = 0
    info.update(after.describe(), first_wave=None)
    for i, (word,) in enumerate(struct.iter_unpack("<I", new[4 * start:4 * end]), start):
        x, y = word & xm, (word >> xb) & ym
        if x >= width or y >= height:
            raise ValueError(f"coordinate outside grid at record {i}")
        wave = y // th * (width // tw) + x // tw
        lane = (y % th) * tw + x % tw
        if wave != active:
            if wave in seen:
                raise ValueError(f"split wave at record {i}")
            if active is None:
                info["first_wave"] = wave
            seen.add(wave)
            active = wave
        else:
            # These two checks also enforce uniqueness of every coordinate.
            if lane <= previous:
                raise ValueError(f"duplicate or reversed lane at record {i}")
        previous = lane
        zeros += word >> (xb + yb) == 0
        padded += x >= nx or y >= ny
        yield y * width + x, word
    info.update(appended=end - start, untouched_words=len(new) // 4 - end,
                waves=len(seen), encoded_zero=zeros, padded=padded)


def compare(layout, before, reference, candidate):
    left, right = {}, {}
    # Keep one map bounded by the actual stream, even for a sparse dispatch.
    remaining = dict(entries(layout, before, reference, left))
    groups = {k: dict(count=0, padded=0, first=None, reference_zero=0, candidate_zero=0)
              for k in ("reference_only", "candidate_only", "changed_payload")}
    same = 0
    payload_shift = sum(layout.bits)

    def difference(kind, pos, old, new):
        y, x = divmod(pos, layout.grid[0])
        bucket = groups[kind]
        bucket["count"] += 1
        bucket["reference_zero"] += old is not None and old >> payload_shift == 0
        bucket["candidate_zero"] += new is not None and new >> payload_shift == 0
        bucket["padded"] += x >= layout.extent[0] or y >= layout.extent[1]
        if bucket["first"] is None or (y, x) < (bucket["first"][1], bucket["first"][0]):
            bucket["first"] = [x, y]

    for pos, word in entries(layout, before, candidate, right):
        expected = remaining.pop(pos, None)
        if expected is None:
            difference("candidate_only", pos, None, word)
        elif expected != word:
            difference("changed_payload", pos, expected, word)
        else:
            same += 1
    for pos, word in remaining.items():
        difference("reference_only", pos, word, None)

    # The checks above establish equal lengths. Compare all bytes, including
    # the counter, prefix and tail. A different interval order still fails.
    counter = sum(map(operator.ne, reference.counter, candidate.counter))
    records = sum(map(operator.ne, reference.records, candidate.records))
    strict = counter == records == 0
    changed = sum(g["count"] for g in groups.values())
    return dict(layout=asdict(layout), before=before.describe(), reference=left, candidate=right,
                strict_match=strict, differing_bytes=dict(counter=counter, records=records),
                identical_words=same, differences=groups,
                interval_permutation_only=not strict and changed == 0)


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    for name, help_text in (("grid", "dispatched dimensions including padding"),
                            ("extent", "logical dimensions"),
                            ("wave", "row-major lane tile dimensions"),
                            ("bits", "low X bits followed by Y bits")):
        parser.add_argument("--" + name, required=True, nargs=2, type=int,
                            metavar=("X", "Y"), help=help_text)
    for name in ("before", "reference", "candidate"):
        parser.add_argument("--" + name, required=True, nargs=2, type=Path,
                            metavar=("COUNTER", "RECORDS"))
    opts = parser.parse_args(argv)

    def read(files):
        for f in files:
            require(f.is_file() and not f.is_symlink(), f"expected a regular file for {f.name}")
        return Stream(*(f.read_bytes() for f in files))

    try:
        layout = Layout(*map(tuple, (opts.grid, opts.extent, opts.wave, opts.bits)))
        report = compare(layout, read(opts.before), read(opts.reference), read(opts.candidate))
    except (ValueError, OSError) as error:
        print(f"invalid append comparison: {error}", file=sys.stderr)
        return 2
    print(json.dumps(report, sort_keys=True))
    return 0 if report["strict_match"] else 1


if __name__ == "__main__":
    sys.exit(main())
