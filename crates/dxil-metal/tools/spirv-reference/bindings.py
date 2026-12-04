"""Reconcile DXBC PSV0 ranges, dxil-spirv callbacks and post-emission MSL indices."""

from collections import defaultdict

UNBOUNDED = 0xFFFFFFFF
CLASSES = {1: "s", 2: "b", 3: "t", 4: "t", 5: "t", 6: "u", 7: "u", 8: "u", 9: "u"}
LIMITS = {"buffer": 31, "texture": 128, "sampler": 16}
MODELS = {
    "cs": "GLCompute",
    "vs": "Vertex",
    "ps": "Fragment",
    "ms": "MeshEXT",
    "as": "TaskEXT",
    "hs": "TessellationControl",
    "ds": "TessellationEvaluation",
    "gs": "Geometry",
}


def key(row):
    return row["class"], row["space"], row["register"]


def check_psv(ranges, bindings):
    if ranges is None:
        return ["missing PSV0 ranges"]
    want = {}
    for r in ranges:
        k = CLASSES.get(r["type"]), r["space"], r["first"]
        if k in want or k[0] is None or r["last"] < r["first"]:
            return ["duplicate or invalid PSV0 range"]
        count = UNBOUNDED if r["last"] == UNBOUNDED else r["last"] - r["first"] + 1
        want[k] = (count, r["kind"], r["type"] == 9)
    # Direct heaps have no PSV register. Counter descriptors belong to their UAV.
    declared = [b for b in bindings if not b["heap"] and not b["counter"]]
    counters = [key(b) for b in bindings if not b["heap"] and b["counter"]]
    if (
        len(declared) != len(want)
        or set(map(key, declared)) != set(want)
        or sorted(counters) != sorted(k for k, (_, _, c) in want.items() if c)
    ):
        return ["PSV0 register or counter set differs"]
    for b in declared:
        count, kind, _ = want[key(b)]
        if b["count"] != count or (kind and b["kind"] != kind):
            return [f"PSV0 kind or extent differs at {key(b)}"]
    return []


def element(src):
    if src["counter"] or src["kind"] in (11, 12, 13):
        return "buffer"
    if src["kind"] == 14:
        return "sampler"
    if 1 <= src["kind"] <= 10:
        return "texture"
    return "unsupported"


def plan(source, lower, cross):
    """Produce an inspection record. An empty issues list proves only a structural match."""
    bindings = lower["bindings"]
    issues = check_psv(source.get("ranges"), bindings)
    if source["entry"] and source["entry"] != lower["entry"]:
        issues.append("entry differs from container")
    stage = source["profile"].split("_")[0]
    if MODELS.get(stage) != cross["model"] or not lower["entry"] or not cross["entry"]:
        issues.append("missing entry or mismatched execution model")
    if "Float64" in cross["capabilities"]:
        issues.append("Metal has no native Float64")
    if cross.get("unmapped_auxiliary") or cross["specializations"]:
        issues.append("additional Metal bindings or specialization needed")

    used = defaultdict(list)
    for slot in cross["slots"]:
        if slot["set"] != 0 or not 0 <= slot["binding"] < len(bindings):
            issues.append(f"unknown SPIR-V descriptor %{slot['id']}")
        elif slot["active"] or slot["slot"] != UNBOUNDED:
            used[slot["binding"]].append(slot)
    occupied = set()
    if "sizes_buffer" in cross:
        occupied.add(("buffer", cross["sizes_buffer"]))
    rows = []
    for index, src in enumerate(bindings):
        views = used[index]
        # SPIRV-Cross can coalesce several active, aliased SSBO declarations
        # into one void* parameter. Keep every ID for auditing that cast.
        emitted = [v for v in views if v["slot"] != UNBOUNDED]
        if len(emitted) != 1:
            issues.append(f"binding {index} has {len(emitted)} emitted slots")
            continue
        v = emitted[0]
        array = src["count"] == UNBOUNDED
        if any(x["type"] != element(src) or x["count"] != (0 if array else src["count"]) for x in views):
            issues.append(f"binding {index} descriptor type or extent mismatch")
        if any("secondary" in x for x in views):
            issues.append(f"binding {index} requires a secondary Metal resource")
        # A runtime array or packed fixed UAV array consumes ONE buffer slot,
        # even for textures and samplers. Other arrays consume consecutive slots.
        indirect = array or "member" in v
        if "member" in v and (v["member"] != 0 or array or v["type"] != "texture"):
            issues.append(f"binding {index} unsupported argument buffer member")
        namespace = "buffer" if indirect else v["type"]
        n = 1 if indirect else src["count"]
        start = v["slot"]
        if not n or start + n > LIMITS.get(namespace, 0):
            issues.append(f"binding {index} exceeds the {namespace} budget or is unsupported")
        else:
            for i in range(start, start + n):
                if (namespace, i) in occupied:
                    issues.append(f"overlapping {namespace}({i})")
                occupied.add((namespace, i))
        sized = any(x["size_lookup"] for x in views)
        if sized and ("sizes_buffer" not in cross or indirect or namespace != "buffer"):
            issues.append(f"binding {index} unsupported length lookup")
        rows.append(
            dict(
                src,
                binding=index,
                namespace=namespace,
                slot=start,
                slots=n,
                element=v["type"],
                runtime_array=array,
                argument_array=indirect,
                ids=[x["id"] for x in views],
                size_lookup=sized,
            )
        )
    return {
        "abi": "discrete-msl-v1",
        "resources": rows,
        "sizes_buffer": cross.get("sizes_buffer"),
        "issues": issues,
        "runtime_approved": False,
    }


def reflection_issues(plan, reflected, attributes=()):
    """Match top-level namespaces and indices. No claims about pointees or access rights."""
    if any(not 1 <= b["slots"] <= LIMITS.get(b["namespace"], 0) for b in plan["resources"]):
        return ["invalid descriptor count for reflection"]
    expected = {(b["namespace"], i) for b in plan["resources"] for i in range(b["slot"], b["slot"] + b["slots"])}
    if plan["sizes_buffer"] is not None:
        expected.add(("buffer", plan["sizes_buffer"]))
    expected.update(("buffer", a["buffer"]) for a in attributes)
    actual = {(b["namespace"], i) for b in reflected for i in range(b["slot"], b["slot"] + b["count"])}
    return [f"absent from reflection {k}" for k in sorted(expected - actual)] + [
        f"unexpected reflection {k}" for k in sorted(actual - expected)
    ]


def compute_issues(r, device):
    x, y, z = r["lower"]["threads"]
    issues = []
    if min(x, y, z) < 1 or x * y * z > device["max_threads"]:
        issues.append("threadgroup exceeds pipeline limit or is empty")
    lo, hi, _ = r["lower"]["wave_range"]
    width = device["width"]
    if lo and not lo <= width <= (hi or lo):
        issues.append("device width outside DXIL wave range")
    if "wave" in r["source"]:
        lo, hi = r["source"]["wave"]
        if not lo <= width <= hi:
            issues.append("device width outside PSV0 wave range")
    return issues


def varying_issues(vertex, fragment):
    # A necessary check on non-system values. Metal still has to link the
    # types and interpolation qualifiers and the host must handle system values.
    def rows(r, direction):
        return [
            (v["semantic"].upper(), v["index"], v["location"], v["component"])
            for v in r["lower"]["io"]
            if v["direction"] == direction
        ]

    supplied = rows(vertex, "out")
    needed = rows(fragment, "in")
    return [f"unmatched varying {v}" for v in needed if supplied.count(v) != 1]


def vertex_attributes(vertex, inputs):
    """Use explicit D3D offsets. The draw must supply the actual stride of each view."""
    plan = vertex["plan"]
    free = set(range(LIMITS["buffer"]))
    free.discard(plan["sizes_buffer"])
    for b in plan["resources"]:
        if b["namespace"] == "buffer":
            free.difference_update(range(b["slot"], b["slot"] + min(b["slots"], 31)))
    streams = {}
    attrs = []
    for v in vertex["lower"]["io"]:
        if v["direction"] != "in":
            continue
        # The vertex callback records the row count. The subsequent generic
        # stage callback records the final location, including packing.
        if "rows" in v:
            if v["rows"] != 1:
                raise ValueError("multirow_vertex_input")
            continue
        matches = [a for a in inputs if a["semantic"].upper() == v["semantic"].upper() and a["index"] == v["index"]]
        if len(matches) != 1:
            raise ValueError("unmatched_vertex_input")
        a = matches[0]
        if v["component"] or v["location"] >= 31 or any(r["location"] == v["location"] for r in attrs):
            raise ValueError("packed_vertex_input")
        if a["offset"] == UNBOUNDED or (a["kind"], a["step"]) not in ((0, 0), (1, 1)):
            raise ValueError("unsupported_vertex_offset_or_rate")
        if a["slot"] not in streams:
            if not free:
                raise ValueError("no_free_vertex_slot")
            index = max(free)
            free.remove(index)
            streams[a["slot"]] = index, a["kind"]
        index, kind = streams[a["slot"]]
        if kind != a["kind"]:
            raise ValueError("inconsistent_vertex_rate")
        attrs.append(dict(a, buffer=index, location=v["location"]))
    return attrs
