"""Locate each Metal input in the matching D3D root. No descriptor contents are inferred."""

from bindings import UNBOUNDED

# D3D12_SHADER_VISIBILITY and the corresponding DENY_*_SHADER_ROOT_ACCESS flag.
VISIBILITY = {
    "cs": (0, 0),
    "vs": (1, 0x02),
    "hs": (2, 0x04),
    "ds": (3, 0x08),
    "gs": (4, 0x10),
    "ps": (5, 0x20),
    "as": (6, 0x100),
    "ms": (7, 0x200),
}


def parse(text):
    header, *rows = (line.split("\t") for line in text.splitlines())
    tag, digest, version, flags, size = header
    if tag != "root":
        raise ValueError("expected root header")
    entries = []
    fields = ("visibility", "space", "register", "count", "parameter", "offset", "first", "bytes", "flags")
    for kind, cls, *values in rows:
        if len(values) != len(fields):
            raise ValueError("invalid root row")
        entries.append({"kind": kind, "class": cls, **dict(zip(fields, map(int, values)))})
    return dict(hash=digest, version=version, flags=int(flags), bytes=int(size), entries=entries)


def locate(root, stage, b):
    vis, deny = VISIBILITY[stage]
    if root["flags"] & 0x80:
        raise ValueError("local root requires linkage")
    if root["flags"] & deny:
        raise ValueError("root denies stage access")
    if b["heap"]:
        sampler = b["class"] == "s"
        if not root["flags"] & (0x800 if sampler else 0x400):
            raise ValueError("direct heap flag missing")
        return {"kind": "sampler_heap" if sampler else "resource_heap", "first": 0, "available": None}
    candidates = []
    for entry in root["entries"]:
        if entry["visibility"] not in (0, vis) or entry["class"] != b["class"] or entry["space"] != b["space"]:
            continue
        delta = b["register"] - entry["register"]
        if delta < 0:
            continue
        left = None if entry["count"] == UNBOUNDED else entry["count"] - delta
        if left is not None and left <= 0:
            continue
        candidates.append((entry, delta, left))
    if len(candidates) != 1:
        raise ValueError(f"{len(candidates)} visible root sources at first register")
    entry, delta, left = candidates[0]
    # HLSL permits an unbounded declaration backed by a finite table. Retain
    # the actual bound so replay can check dynamic indices against it.
    if entry["kind"] != "table":
        if b["count"] != 1 or b["counter"]:
            raise ValueError("array or UAV counter needs a table")
        if entry["kind"] == "descriptor" and b["kind"] not in (11, 12, 13):
            raise ValueError("root descriptor needs a buffer address")
    if b["count"] != UNBOUNDED and left is not None and b["count"] > left:
        raise ValueError("range spans more than one root source")
    first = entry["first"] + delta
    if first >= UNBOUNDED or (left is not None and first + left > UNBOUNDED):
        raise ValueError("descriptor offset overflow")
    return dict(
        kind=entry["kind"],
        parameter=entry["parameter"],
        offset=entry["offset"],
        bytes=entry["bytes"],
        first=first,
        available=left,
        flags=entry["flags"],
    )


def resolve(root, source, plan):
    routes, issues = [], []
    stage = source["profile"].split("_")[0]
    if stage not in VISIBILITY:
        return {"routes": [], "issues": ["unknown root visibility"]}
    for b in plan["resources"]:
        try:
            routes.append(dict(binding=b["binding"], counter=b["counter"], **locate(root, stage, b)))
        except ValueError as e:
            issues.append(f"binding {b['binding']} {e}")
    return {"routes": routes, "issues": issues}
