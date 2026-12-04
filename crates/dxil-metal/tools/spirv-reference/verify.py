"""Serial Metal 4 correctness checks. This driver never runs a manifest as a workload."""

import argparse
import base64
import json
import os
from pathlib import Path
import shutil
import struct
import subprocess
import sys

from bindings import compute_issues, reflection_issues, varying_issues, vertex_attributes
from build import BIN, HERE
from compare import MASKED_RGB, environment, masked_variant, sha, write


def require(condition, message):
    if not condition:
        raise ValueError(message)


class Rejected(Exception):
    """A reported pipeline rejection. Crashes and infrastructure failures remain fatal."""


class DriverFailure(Exception):
    """The helper did not return an ordinary pipeline result."""


def gpu(job, log):
    try:
        p = subprocess.run(
            [BIN / "gpu"],
            input=json.dumps(job).encode(),
            capture_output=True,
            timeout=90,
            env=dict(os.environ, MTL_DEBUG_LAYER="1"),
        )
    except subprocess.TimeoutExpired as e:
        log.write_bytes(e.stderr or b"")
        raise DriverFailure(f"Metal timeout, see {log}") from e
    log.write_bytes(p.stderr)
    if p.returncode == 2:
        raise Rejected(p.stderr.decode(errors="replace").strip())
    if p.returncode:
        raise DriverFailure(f"Metal 4 exit {p.returncode}, see {log}\n{p.stderr.decode(errors='replace')}")
    require(
        b"Metal API Validation Enabled" in p.stderr and b"validation error" not in p.stderr.lower(),
        f"Metal validation unavailable or failed, see {log}",
    )
    return json.loads(p.stdout)


def load(directory):
    return json.loads((directory / "result.json").read_text())


def function(directory, backend="cross", *, masked_state=None):
    r = load(directory)
    require(r.get("masked_target") == masked_state, "library requires its recorded color state")
    lib = directory / (backend + ".metallib")
    require(
        backend in r and backend + "_metal" not in r["errors"] and sha(lib.read_bytes()) == r["artifacts"][lib.name],
        f"missing or changed {backend} library",
    )
    return {"file": str(lib.resolve()), "entry": r[backend]["entry"]}


def convert(out, name, file, simplify, msc=False, root=None):
    directory = out / name
    cmd = [sys.executable, HERE / "compare.py", "--shader", file, "--out", directory, "--metal"]
    if msc:
        cmd.append("--msc")
    if simplify:
        cmd.append("--simplify")
    if root:
        cmd.extend(["--root", root])
    with (out / (name + ".log")).open("w") as log:
        p = subprocess.run(cmd, stdout=log)
    require(p.returncode == 0, f"conversion failed, see {directory}/shader/result.json")
    return directory / "shader"


def pack(fmt, values):
    return struct.pack("<" + fmt * len(values), *values)


def resource(data, **fields):
    return dict(kind="texture" if fields else "buffer", data=base64.b64encode(data).decode(), **fields)


def texture(w, h, values):
    return resource(pack("f", values), width=w, height=h)


def logical(row):
    if row.get("heap"):
        return row["class"] + "_heap"
    return f"{row['class']}{row['register']}.{row['space']}"


def explicit_tables(r, mapping):
    root = r["root"]
    routes = r["routes"][root["hash"]]
    require(not routes["issues"], routes["issues"])
    slots = {b["binding"]: b for b in r["plan"]["resources"]}
    tables = {}
    for row in routes["routes"]:
        b = slots[row["binding"]]
        require(
            row["kind"] == "table" and not b["counter"] and b["count"] == 1 and b["kind"] == 2,
            "explicit control requires scalar Texture2D table entries",
        )
        param = row["parameter"]
        length = max(e["first"] + e["count"] for e in root["entries"] if e["parameter"] == param)
        require(0 < length <= 4096, "fixture needs a small bounded table")
        t = tables.setdefault(param, dict(offset=row["offset"], count=length, items=[]))
        require(all(item["index"] != row["first"] for item in t["items"]), "overlapping table entries")
        t["items"].append(dict(index=row["first"], name=mapping[logical(b)]))
    return dict(bytes=root["bytes"], tables=list(tables.values()))


def bind(job, r, mapping, backend):
    # Require complete, unambiguous inputs on both sides of the comparison.
    layout = r["msc"] if backend == "msc" else r["plan"]
    rows = layout["resources"]
    require(sorted(map(logical, rows)) == sorted(mapping), "unexpected or ambiguous resource set")
    if backend == "msc":
        require(
            sorted(b["offset"] for b in rows) == list(range(0, len(rows) * 24, 24))
            and all(b["bytes"] == 24 for b in rows),
            "unexpected MSC linear layout",
        )
        job["linear"] = [dict(offset=b["offset"], name=mapping[logical(b)]) for b in rows]
        return
    require(not layout["issues"], layout["issues"])
    if backend == "rooted":
        job["rooted"] = explicit_tables(r, mapping)
        return
    sizes = [0] * 31
    job["bindings"] = []
    for b in rows:
        value = mapping[logical(b)]
        require(
            not b["counter"] and b["slots"] == 1 and isinstance(value, list) == b["argument_array"],
            "fixture needs a scalar slot or a complete argument array",
        )
        names = value if isinstance(value, list) else [value]
        require(b["runtime_array"] or len(names) == b["count"], "wrong fixed array length")
        require(names and all(job["resources"][n]["kind"] == b["element"] for n in names), "wrong resource kind")
        row = {"slot": b["slot"], "array" if b["argument_array"] else "name": value}
        job["bindings"].append(row)
        if b["size_lookup"]:
            require(b["element"] == "buffer" and not b["runtime_array"], "unsupported size lookup")
            sizes[b["slot"]] = len(base64.b64decode(job["resources"][value]["data"]))
    if layout["sizes_buffer"] is not None:
        job["resources"]["sizes"] = resource(pack("I", sizes))
        job["bindings"].append(dict(slot=layout["sizes_buffer"], name="sizes"))


def execute(
    out,
    label,
    directory,
    resources,
    mapping,
    *,
    backend="cross",
    vertex=None,
    groups=(1, 1, 1),
    outputs=("out",),
    inputs=(),
    streams=None,
):
    r = load(directory)
    job = dict(resources=dict(resources), output=outputs)
    if vertex:
        vs = load(vertex)
        require(not vs["plan"]["resources"] and not varying_issues(vs, r), "unexpected vertex interface")
        state = r.get("masked_target")
        if state is not None:
            require(state == MASKED_RGB, "unsupported masked target")
            job.update(colors=[state["format"]], write_mask=state["write_mask"], white_clear=True)
        job.update(vertex=function(vertex), fragment=function(directory, masked_state=state))
        attrs = job["attributes"] = vertex_attributes(vs, inputs)
        slots = {a["slot"]: a["buffer"] for a in attrs}
        require(set(slots) == set(streams), "vertex streams differ")
        job["vertex_table"] = dict(streams=[dict(buffer=index, **streams[s]) for s, index in slots.items()])
    else:
        threads = r["lower"]["threads"]
        if backend in ("msc", "rooted"):
            require(threads == r[backend]["threads"], "MSC group dimensions differ")
        job.update(compute=function(directory, backend), threads=threads, groups=groups)
        low, high, _ = r["lower"]["wave_range"]
        if low:
            require(high in (0, low), "fixture expects a fixed wave size")
            job["wave"] = low
    bind(job, r, mapping, backend)
    result = gpu(job, out / (label + ".metal.log"))
    issues = []
    if vertex:
        issues.extend(reflection_issues(vs["plan"], result["vertex_bindings"], attrs))
        issues.extend(reflection_issues(r["plan"], result["fragment_bindings"]))
    else:
        issues.extend(compute_issues(r, result))
        if backend == "cross":
            issues.extend(reflection_issues(r["plan"], result["bindings"]))
    require(not issues, issues)
    data = base64.b64decode(result.pop("data"), validate=True)
    result.update(bytes=len(data), sha256=sha(data), backend=backend, shader=r["input_sha256"])
    write(out / (label + ".json"), result)
    (out / (label + ".readback")).write_bytes(data)
    print(f"{label} on {result['device']}  {len(data)} bytes  {sha(data)}")
    return data


def equal(got, expected, what):
    require(len(got) == len(expected), f"{what} readback size differs")
    if got != expected:
        i = next(i for i, (a, b) in enumerate(zip(got, expected)) if a != b)
        raise ValueError(f"{what} mismatch at byte {i}, got {got[i]}, wanted {expected[i]}")


def compare(out, label, directory, resources, mapping, **opts):
    a = execute(out, label + "-cross", directory, resources, mapping, **opts)
    b = execute(out, label + "-msc", directory, resources, mapping, backend="msc", **opts)
    equal(a, b, label + " vs MSC")
    if "root" in load(directory):
        c = execute(out, label + "-rooted", directory, resources, mapping, backend="rooted", **opts)
        equal(a, c, label + " vs explicit-root MSC")
    return a


def texels(base):
    return [float(base + 4 * i + c) for i in range(4) for c in range(4)]


def sampler_test(out, simplify):
    file = HERE.parents[1] / "tests/fixtures/static_samplers.cs.dxil"
    directory = convert(out, "samplers", file, simplify, msc=True)
    pixels = texels(1)
    resources = dict(
        tex=texture(4, 1, pixels),
        mirror=dict(kind="sampler", mirror=True),
        clamp=dict(kind="sampler", mirror=False),
        out=resource(bytes(32 * 16)),
    )
    mapping = {"t0.0": "tex", "u0.0": "out", "s0.0": "mirror", "s1.0": "clamp"}
    got = compare(out, "samplers", directory, resources, mapping)
    expected = []
    for i in range(16):
        u = -1 + (i + 0.5) * 3 / 16
        for coord in (1 - abs(u % 2 - 1), min(1, max(0, u))):
            j = min(3, int(coord * 4))
            expected.extend(pixels[4 * j : 4 * j + 4])
    equal(got, pack("f", expected), "samplers vs CPU")
    mapping.update({"s0.0": "clamp", "s1.0": "mirror"})
    wrong = execute(out, "swapped-samplers", directory, resources, mapping)
    mismatch = sum(got[i : i + 16] != wrong[i : i + 16] for i in range(0, len(got), 16))
    require(mismatch > 0, "wrong sampler order went undetected")
    print(f"Reversing samplers changed {mismatch}/32 float4 values")


def hard_test(out, directory):
    x = list(range(32))
    y = [37 + 3 * i for i in x]
    bias = 19
    resources = dict(
        x=resource(pack("I", x)),
        y=resource(pack("I", y)),
        params=resource(pack("I", [bias, 0, 0, 0])),
        out=resource(bytes(33 * 4)),
    )
    mapping = {"t0.1": "x", "t0.2": "y", "b0.1": "params", "u0.1": "out"}
    got = compare(out, "reduction", directory, resources, mapping)
    v = [(a + b if a & 1 else a ^ b) + bias for a, b in zip(x, y)]
    expected = [sum(v) + n + 128 for n in reversed(v)] + [sum(v)]
    equal(got, pack("I", expected), "wave, shared memory, size and atomic vs CPU")


def heap_test(out, directory):
    values = [texels(base) for base in (1, 51, 101, 201)]
    resources = {n: texture(4, 1, v) for n, v in zip("abcd", values)}
    resources.update(
        clamp=dict(kind="sampler", mirror=False), mirror=dict(kind="sampler", mirror=True), out=resource(bytes(16 * 16))
    )
    mapping = {
        "t_heap": ["c", "a", "c", "b"],
        "s_heap": ["mirror", "mirror", "clamp", "mirror"],
        "t5.2": ["c", "d"],
        "u0.0": "out",
    }
    got = execute(out, "heaps", directory, resources, mapping)
    expected = []
    for i in range(16):
        for c in range(4):
            a = values[i & 1][4 * ((i >> 1) & 1) + c]
            b = values[2 + ((i >> 2) & 1)][4 * (i & 3) + c]
            expected.append(a + b)
    equal(got, pack("f", expected), "nonuniform heaps and unbounded table vs CPU")
    mapping["t_heap"] = ["c", "b", "c", "a"]
    wrong = execute(out, "swapped-heap", directory, resources, mapping)
    require(wrong != got, "wrong absolute heap indices went undetected")


def wide_test(out, directory):
    names = [f"image{i}" for i in range(12)]
    resources = dict(params=resource(pack("f", [7, 0, 0, 0])))
    expected = []
    for i, name in enumerate(names):
        pixel = texels(10 * i)[:4]
        resources[name] = texture(1, 1, pixel)
        expected.extend([2 * c + 7 + (11 - i) for c in pixel])
    got = execute(out, "wide", directory, resources, {"u2.3": names, "b0.0": "params"}, outputs=names)
    equal(got, pack("f", expected), "all twelve read/write images vs CPU")


def graphics_test(out, vertex, fragment, masked):
    # Deliberate padding, sparse input slots and nonzero draw bases. Metal
    # fetch must apply the starts even though the guest shader sees IDs from 0.
    coords = [0] * (5 * 4)
    for u, v in ((0, 0), (2, 0), (0, 2)):
        coords.extend([-1, u, v, -1])
    resources = dict(
        a=texture(1, 1, [1] * 4),
        b=texture(1, 1, [2] * 4),
        coords=resource(pack("f", coords)),
        tags=resource(pack("I", [0] * 9 + [7])),
        out=texture(8, 8, [0] * 256),
    )
    inputs = [
        dict(semantic="texcoord", index=0, format=42, slot=4, offset=0, kind=1, step=1),
        dict(semantic="POSITION", index=3, format=16, slot=2, offset=4, kind=0, step=0),
    ]
    streams = {2: dict(name="coords", stride=16), 4: dict(name="tags", stride=4)}
    got = execute(
        out, "graphics", fragment, resources, {"t_heap": ["a", "b"]}, vertex=vertex, inputs=inputs, streams=streams
    )
    expected = []
    for y in range(8):
        for x in range(8):
            expected.extend([(x + 0.5) / 8, (y + 0.5) / 8, 2.25, 8 + x % 2] if x else [0] * 4)
    # Raster interpolation can round. Only the two positive interpolants
    # get a one-float32-ULP allowance. Cleared pixels and both other channels
    # (derivatives plus position.w, flat tag plus heap load) stay bit exact.
    want = pack("f", expected)
    require(len(got) == len(want), "wrong render target size")
    rounded = 0
    for i, (a, b) in enumerate(zip(struct.iter_unpack("<I", got), struct.iter_unpack("<I", want))):
        tolerance = int(i % 4 < 2 and (i // 4) % 8 != 0)
        require(abs(a[0] - b[0]) <= tolerance, f"graphics mismatch at pixel {i // 4}, channel {i % 4}")
        rounded += a != b
    print(f"Linked draw matched 64 pixels, {rounded} interpolated components differed by one ULP")

    # Keep the same vertex fetch. Color must remain at the packed white clear
    # while live fragments still update their UAV and discarded ones do not.
    widened = out / "masked-rgb"
    result = masked_variant(masked, widened, MASKED_RGB)
    require(not result["errors"], result["errors"])
    resources["out"] = resource(bytes(64 * 4), width=8, height=8, rgb11=True)
    resources["seen"] = resource(bytes(64 * 4))
    got = execute(
        out,
        "masked",
        widened,
        resources,
        {"u0.0": "seen"},
        vertex=vertex,
        inputs=inputs,
        streams=streams,
        outputs=("out", "seen"),
    )
    white = (15 << 6) | (15 << 17) | (15 << 27)
    seen = [0 if i % 8 == 0 else 7 + i for i in range(64)]
    equal(got, pack("I", [white] * 64 + seen), "masked RGB and fragment UAV vs CPU")


def draw_test(out, survey, file):
    # The caller supplies a reviewed strip, uniforms, float textures, point
    # samplers and independent expected bytes. Recipe metadata alone never
    # authorizes guessing resource contents, dynamic indices or draw bounds.
    case = json.loads(file.read_text())
    recipe = json.loads((survey / "recipes.json").read_text())["recipes"][case["recipe"]]
    require(recipe["kind"] == "graphics" and len(recipe["shaders"]) == 2, "need an ordinary VS/PS pair")
    targets = recipe["targets"]
    require(
        not targets["inputs"]
        and targets["samples"] == 1
        and targets["topology"] == 3
        and targets["colors"] in ([61], [2]),
        "need triangles without inputs, one sample and R8 or RGBA32F",
    )
    vs, ps = [load(survey / h) for h in recipe["shaders"]]
    require(
        vs["cross"]["model"] == "Vertex"
        and ps["cross"]["model"] == "Fragment"
        and not any(v["direction"] == "in" for v in vs["lower"]["io"])
        and not varying_issues(vs, ps),
        "incompatible shader interfaces",
    )
    w, h = case["width"], case["height"]
    r8 = targets["colors"] == [61]
    expected = bytes.fromhex(case["expected_hex"])
    require(
        min(w, h) > 0 and case["vertices"] >= 3 and len(expected) == w * h * (1 if r8 else 16),
        "invalid strip or expected image size",
    )
    resources = {"out": resource(bytes(len(expected)), width=w, height=h, r8=r8)}
    job = dict(
        colors=targets["colors"],
        topology=targets["topology"],
        strip_vertices=case["vertices"],
        resources=resources,
        output=["out"],
    )
    for stage, shader, digest in zip(("vertex", "fragment"), (vs, ps), recipe["shaders"]):
        require(
            shader["source"]["hash"] == digest and not shader["routes"][recipe["root"]]["issues"],
            "wrong stage hash or unresolved root",
        )
        require(
            all(
                b["kind"] in (2, 13, 14) and b["count"] == 1 and b["class"] != "u" for b in shader["plan"]["resources"]
            ),
            "draw supports scalar CBVs, 2D textures and samplers",
        )
        job[stage] = function(survey / digest)
        mapping = {}
        for key, value in case[stage].items():
            name = mapping[key] = stage + key
            if key.startswith("b"):
                resources[name] = resource(pack("f", value))
            elif key.startswith("s"):
                require(value in ("clamp", "mirror"), "expected point clamp or mirror")
                resources[name] = dict(kind="sampler", mirror=value == "mirror")
            else:
                resources[name] = texture(value["width"], value["height"], value["pixels"])
        table = job if stage == "fragment" else job.setdefault("vertex_table", {})
        table["resources"] = resources
        bind(table, shader, mapping, "cross")
    result = gpu(job, out / "draw.metal.log")
    data = base64.b64decode(result.pop("data"), validate=True)
    result.update(recipe=case["recipe"], case_sha256=sha(file.read_bytes()), sha256=sha(data))
    write(out / "draw.json", result)
    (out / "draw.readback").write_bytes(data)
    issues = reflection_issues(vs["plan"], result["vertex_bindings"]) + reflection_issues(
        ps["plan"], result["fragment_bindings"]
    )
    require(not issues, issues)
    equal(data, expected, "recorded pair vs supplied image")
    print(f"Linked strip matched {w * h} pixels on {result['device']}  {sha(data)}")


def texture_test(out, file, simplify, root):
    # Only for a reviewed t0/u0 float kernel that stays in bounds with two
    # groups per axis. A PSO recipe cannot establish those preconditions.
    directory = convert(out, "textures", file, simplify, msc=True, root=root)
    r = load(directory)
    require(
        r["lower"]["threads"] == [8, 8, 1]
        and all(b["kind"] == 2 for b in r["plan"]["resources"])
        and all(s["image"]["base"] == "float" and s["image"]["bits"] == 32 for s in r["cross"]["slots"]),
        "expected 8x8x1 and two Texture2D bindings",
    )
    for seed in (1, 7):
        n = 16 * 16 * 4
        src = [(i * 13 + seed) % 251 / 256 for i in range(n)]
        dst = [(i * 5 + 3 * seed) % 239 / 256 for i in range(n)]
        resources = dict(src=texture(16, 16, src), out=texture(16, 16, dst))
        got = compare(out, f"texture-{seed}", directory, resources, {"t0.0": "src", "u0.0": "out"}, groups=(2, 2, 1))
        require(got != pack("f", dst), "unchanged destination")


def fixtures(out, dxc, simplify):
    def compile_fixture(source, entry, stage="cs", msc=False):
        file = out / (entry + ".dxil")
        subprocess.run([dxc, "-T", stage + "_6_6", "-E", entry, HERE / "fixtures" / source, "-Fo", file], check=True)
        return convert(out, entry, file, simplify, msc)

    sampler_test(out, simplify)
    hard_test(out, compile_fixture("hard.hlsl", "reduce", msc=True))
    heap_test(out, compile_fixture("heap.hlsl", "gather"))
    wide_test(out, compile_fixture("wide.hlsl", "updateImages"))
    # The unsimplified pointer copy is a negative compile test in test_reference.py.
    if simplify:
        directory = compile_fixture("exchange.hlsl", "exchange", msc=True)
        got = compare(out, "exchange", directory, {"out": resource(bytes(128))}, {"u0.0": "out"})
        equal(got, pack("f", [3.5 * i for i in reversed(range(32))]), "shared pointer copy vs CPU")
    graphics_test(
        out,
        compile_fixture("graphics.hlsl", "drawVS", "vs"),
        compile_fixture("graphics.hlsl", "shade", "ps"),
        compile_fixture("graphics.hlsl", "mark", "ps"),
    )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", required=True, type=Path, help="fresh private output directory")
    group = parser.add_mutually_exclusive_group(required=True)
    group.add_argument("--fixtures", action="store_true", help="build and execute the authored checks")
    group.add_argument("--texture", type=Path, help="reviewed t0/u0 8x8 float4 kernel on synthetic inputs")
    group.add_argument("--draw", type=Path, help="reviewed triangle strip case JSON with expected output")
    parser.add_argument("--survey", type=Path, help="completed --manifest --metal survey supplying the draw pair")
    parser.add_argument("--dxc", default="dxc")
    parser.add_argument("--root", type=Path, help="also run the original table layout for a reviewed texture kernel")
    parser.add_argument("--simplify", action="store_true", help="test the validated SPIRV-Tools variant")
    args = parser.parse_args()
    if args.root and not args.texture:
        parser.error("--root requires --texture")
    if bool(args.draw) != bool(args.survey) or (args.draw and args.simplify):
        parser.error("--draw and --survey go together. The survey fixes the optimizer.")
    out = args.out.resolve()
    out.mkdir(parents=True)
    environment(out)
    if args.fixtures:
        exe = shutil.which(args.dxc)
        require(exe, "provide --dxc for the authored fixtures")
        (out / "dxc.txt").write_bytes(subprocess.check_output([exe, "--version"]))
        fixtures(out, exe, args.simplify)
    elif args.draw:
        draw_test(out, args.survey, args.draw)
    else:
        texture_test(out, args.texture, args.simplify, args.root)
    print("All requested readback comparisons passed")


if __name__ == "__main__":
    main()
