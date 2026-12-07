"""Inputs and arithmetic references for the optional SQLite experiment."""

from pathlib import Path


def files(src):
    if src is None or any(not (Path(src) / name).is_file() for name in ("sqlite3.c", "sqlite3.h")):
        raise ValueError("expected a directory containing sqlite3.c and sqlite3.h")
    return [Path(src).resolve() / name for name in ("sqlite3.c", "sqlite3.h")]


def control(elements, iterations):
    values = [(i * 7919 + 31 + (i * 641) % 65521) & 65535 for i in range(elements)]

    def scan(salt):
        mask = (salt & 255) | 1
        return sum(v for i, v in enumerate(values) if i & mask)

    def join(salt):
        return sum((17 * v + values[(313 * i + salt) % elements]) & 65535 for i, v in enumerate(values))

    def group(salt):
        buckets = [[] for _ in range(64)]
        for v in values[1 + salt % (elements // 4):]:
            buckets[v % 64].append(v)
        return sum(23 * max(b) + 19 * min(b) + len(b) for b in buckets if b)

    out = {}
    for query in (scan, join, group):
        digest = 0x7f4a7c159e3779b9
        for i in range(iterations // elements):
            digest = ((digest ^ query(digest + i)) * 0xd6e8feb86659fd93) % (1 << 64)
        out[f"sql_{query.__name__}"] = digest
    return out
