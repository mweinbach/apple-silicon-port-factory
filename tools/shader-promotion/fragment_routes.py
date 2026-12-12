#!/usr/bin/env python3
"""Count completed fragment filter checks in one port-runner log."""
import argparse
from collections import Counter, defaultdict
import hashlib
import json
from pathlib import Path
import re
import sys

# Route::selection validates the private GPU record before publishing these
# fields. The two grids and the version word are not in this diagnostic.
REASONS = {
    0: "selected",
    1: "table tag",
    2: "missing table or root",
    3: "selector budget",
    4: "selector range",
    5: "missing page entry",
    6: "loop trip count",
    7: "iteration budget",
    8: "root or buffer access",
    9: "empty grid",
    10: "non-null sentinel",
    11: "record index",
    12: "required null, null texture or special format",
    13: "dimensions or mip count",
    14: "no live mips",
    15: "sampler table",
    16: "sampler state or limits",
    17: "first mip bias",
    18: "last mip bias",
}
TARGET = b"d3d::fragment_filters"
ROW = re.compile(
    rb"\[\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d\.\d{3}Z DEBUG d3d::fragment_filters\]"
    rb" shader=([0-9a-f]{32}) selected=(true|false) reason=(0|[1-9]\d?)"
    rb" grid=\[(0|[1-9]\d{0,9}), (0|[1-9]\d{0,9}), (0|[1-9]\d{0,9})\]\n"
)


def parse(line):
    """Return a shader key, reason code and original grid, or None for unrelated lines."""
    if TARGET not in line:
        return None
    # An environment dump can mention the log filter without reporting a grid.
    if TARGET + b"]" not in line and b"DEBUG " + TARGET not in line:
        return None
    match = ROW.fullmatch(line)
    if not match:
        raise ValueError("malformed fragment filter diagnostic")
    reason = int(match[3])
    grid = tuple(int(word) for word in match.groups()[3:])
    if reason not in REASONS or any(word > 0xFFFF_FFFF for word in grid):
        raise ValueError("out-of-range reason or grid")
    if (reason == 0) != (match[2] == b"true") or (reason == 9) != (0 in grid):
        raise ValueError("inconsistent route, reason or empty grid")
    return match[1].decode("ascii"), reason, grid


def summarize(log):
    counts = defaultdict(Counter)
    digest = hashlib.sha256()
    for number, line in enumerate(log, 1):
        digest.update(line)
        try:
            row = parse(line)
        except ValueError as error:
            raise ValueError(f"line {number} {error}") from error
        if row is None:
            continue
        key, reason, _ = row
        counts[key][reason] += 1

    shaders = {}
    for key, reasons in counts.items():
        total = sum(reasons.values())
        shaders[key] = {
            "reports": total,
            "selected": reasons[0],
            "ordinary_nonempty": total - reasons[0] - reasons[9],
            "empty": reasons[9],
            "reasons": {
                str(k): {"name": REASONS[k], "reports": n}
                for k, n in sorted(reasons.items())
            },
        }
    return {
        "log_sha256": digest.hexdigest(),
        "reports": sum(row["reports"] for row in shaders.values()),
        "shaders": shaders,
    }


def main(argv=None):
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("log", type=Path, help="one unmodified port-runner log, including timestamps")
    args = cli.parse_args(argv)
    try:
        with args.log.open("rb") as f:
            report = summarize(f)
    except (OSError, ValueError) as error:
        cli.error(str(error))
    print(json.dumps(report, sort_keys=True, indent=2))
    if not report["reports"]:
        print("No completed checks found in this log.", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
