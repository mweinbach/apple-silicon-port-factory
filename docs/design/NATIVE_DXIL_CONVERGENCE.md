# DXIL rendezvous and fragment gradients

The native translator uses the same control checks for
`translate_unoptimized` and `translate`. Optional rewrites are verified
again. The entry points, binding ABI, default producer, runtime admission
and cache format are unchanged. Keep the existing final pipeline width
check described in [Native DXIL waves](NATIVE_DXIL_WAVES.md), including on
cache hits.

## When lanes meet

A branch can have several exits and a switch can fall through into another
arm. Translating a whole function as repeated sweeps through a block number
can split a single visit across sweeps, or combine different visits. Both
are observable at a barrier, wave operation or derivative.

* `cfg` computes immediate postdominators and natural loops. A backward edge
  in reverse postorder must return to a dominating header. The reverse
  predecessor walk stops at that header. Multiple latches contribute to
  the same loop.
* `emit/flow` still tries ordinary branches, switches and single-exit loops
  first. For a reducible graph with crossing transfers and a rendezvous or
  derivative, `scoped` groups each loop at its header. Within one iteration,
  every forward predecessor runs before its destination. A lane carries
  its exact next block through intervening guards. Continuing skips to the
  matching loop test. Exiting defers the destination until outside the
  loop, even if DFS interleaved it with the body. A block with no pending
  transfer past it needs no guard. Phi copies remain simultaneous on the
  original edge. Returns, discards and resource operations stay in place.
* Both guarded schedules reject wave or quad operations inside repeated
  intervals. The scoped schedule also rejects these operations between
  a side exit and the first common join outside the loop. A wave before
  a source break can distinguish lanes that leave on different iterations.
  A flat repeated sweep admits no wave sites. Multiple-entry cycles and
  nesting beyond 64 cannot use the new schedule.

## What must be uniform

`convergence` propagates possible variation through operands, branches and
loop-carried values to a fixed point. Diverging arms taint their definitions
and the phis selected at the join. If one arm can pass through a loop header
before reaching a join inside that loop, static postdominance can mix
iterations. Variation then extends through the loop to an outside join.

**Group synchronization.** [D3D group synchronization](https://learn.microsoft.com/en-us/windows/win32/direct3dhlsl/groupmemorybarrierwithgroupsync)
requires the group to reach the same rendezvous. A per-thread fence remains
a fence. The memory flags and scope on the original operation are preserved.

* A checked group-stage `WaveGetLaneCount` can be taken as 32 in the proof
  because the final pipeline must pass `ComputeWaveRequirement`. A vote can
  represent the group only in a converged single-wave group. A group ID,
  a singleton thread axis, or a read from a constant buffer at a uniform
  address can also be uniform. Raw and structured SRV reads require uniform
  operands and no potentially writable buffer in the plan. Keep views and
  inputs stable for the invocation and honor the usual alias and binding
  contracts.
* A direct load of one shared atomic word can see the same final reduction
  in all lanes. Require a dominating initializing store or exchange, an
  earlier shared-memory rendezvous in the load block, and no possible
  subsequent writer to the allocation. Aliases, other arms and back edges
  count. The returned old value of a read-modify-write gets no such proof.
  The compiler supplies no initialization and retains the source's own
  bounds, initialization and race-freedom obligations.
* An early lane return can be possible only when a later group-uniform test
  bypasses a barrier. For an otherwise unproved site, try a dominating
  branch predicate defined once outside loops. Check **both** values
  separately, including paths where the site is unreachable. The proof
  propagates exact integer equality, Boolean operations, selects and
  agreeing reachable phi inputs on a private graph. It tries up to eight
  predicates per function and four rounds per projection. An unresolved
  site declines. Neither the chosen predicate nor a width fact specializes
  the emitted code.

**Fragment derivatives.** Directly reconstructed source branches retain
the source requirement of defined derivative control. For newly guarded
control, prove quad participation at each derivative, implicit sample and
bias sample. For a sample marked nonuniform on either descriptor, also
prove that both selected indices agree within each quad. This protects the
generated null-texture check. Flat primitive inputs can differ across
quads in one wave. Keep the actual descriptor, nonuniform flag, possible
range, helper participation, sample bias and clamp. There is no broadcast,
hoist, replacement LOD or speculative texture access. The separate gather
restriction remains.

The quad test follows the participating neighbors in
[D3D resource divergence and derivatives](https://learn.microsoft.com/en-us/windows/win32/direct3d12/resource-binding-in-hlsl#divergence-and-derivatives)
and the fragment helper model in the
[Metal Shading Language specification](https://developer.apple.com/metal/Metal-Shading-Language-Specification.pdf)
§6.11.1. Metal 2.3 and later preserve derivative uniformity across
`discard_fragment`. This target uses Metal 4. No draw-wide MSL `uniform<T>`
promise is made. The hardware test checks the quad interpretation at
primitive edges and after discard.

## Capture evidence

The baseline was `970ea503`. The measured compiler includes `51d59929`
and its partial-exit check in `d1f3f126`. A and B are portable manifests
for Alan Wake 2 (`f90dc5b742aad6eaf4912fe28716b01d`) and Marvel's
Spider-Man 2 (`cf4585e44ddabd32bbe67ab329c0a954`). Each row counts
distinct original shader and root signature pairs with default options
in that recipe class.
Mesh pixel rows can share shader bytes with graphics rows. The denominator
includes all inputs, even legacy declines.

| Capture and stage | Total | Baseline accepted | Baseline convergence declines | Recovered by these proofs | Accepted including wave refinement |
| --- | ---: | ---: | ---: | ---: | ---: |
| A compute | 581 | 504 | 50 | 48 | 556 |
| A graphics pixel | 603 | 519 | 66 | 52 | 571 |
| A mesh pixel | 59 | 25 | 33 | 24 | 49 |
| B compute | 514 | 456 | 24 | 22 | 479 |
| B graphics pixel | 2,028 | 1,197 | 71 | 71 | 1,268 |

The independent repeated-interval wave refinement in `a91eb386` accounts
for four further compute successes in A and one in B. Neither capture lost
a baseline success. These counts measure stage translation. A linked draw
still needs compatible interfaces, pipeline state, bindings and admission.

To compare revisions, call `native_dxil::translate` on each distinct
`(recipe class, shader hash, root hash)` as in `compile_convergent_manifest`
below. Join on all three fields. Count recoveries only for a baseline
diagnostic about group synchronization, implicit derivatives or fragment
derivatives followed by a successful translation. Across those 217
recoveries, the default optimizer reported edits and emitted different
MSL for 211. The unchanged six include the first compute replay below.
Admission alone says nothing about speed.

In A, 32 direct-light compute variants combine a wave predicate, a width
test and an early return. Six shadow filters branch on a synchronized
minimum. The remaining compute declines include a possible buffer alias
and a lane-dependent bounds exit. Some pixel sites still have unproved
control or descriptor choice. One shader gets past the sampling check and
fails a separate output completeness check. In B, 19 compute cases need
crossing control, three use group-indexed read-only data, and 61 of the
71 recovered pixel shaders are forward-light variants. Two compute cases
still lack a safe shared-value proof.

## Verification

Run in a private build directory on a Metal 4 Mac. The ordinary suite
includes divergent exits, mixed iterations, votes spanning two waves,
mutable and varying index sources, incomplete fences, alias writes, old
atomic values and irreducible control. The authored DXIL comes from the
commands in `native_dxil/fixtures/{rendezvous,published,quad_gradients}.hlsl`.
Only tests named `compare_*` below require Apple's converter.

```sh
export CARGO_BUILD_JOBS=2 CARGO_TARGET_DIR="$PWD/target" MTL_DEBUG_LAYER=1
export PORT_SHADER_CACHE="$PWD/out/convergence/shaders" PORT_PSO_CACHE="$PWD/out/convergence/pso"
export PORT_SHADER_CACHE_FALLBACK=0 PORT_SHADER_MANIFEST=0 PORT_PSO_MANIFEST=0
test_dxil() {
  cargo test -p dxil-metal --lib --target aarch64-apple-darwin -- "$@" --test-threads=1 --nocapture
}
test_dxil native_dxil
test_dxil --ignored native_dxil::tests::convergence::compile_convergence_for_both_platforms
test_dxil --ignored native_dxil::tests::gpu::convergence:: --skip capture::
PORT_REQUIRE_NATIVE_TESTS=1 cargo test -p dxil-metal --test native_dxil_graphics --target aarch64-apple-darwin -- --test-threads=1
cargo check -p dxil-metal --lib --no-default-features --target aarch64-apple-darwin
cargo check -p dxil-metal --lib --target aarch64-apple-ios
cargo check -p dxil-metal --lib --no-default-features --target aarch64-apple-ios
# Repeat for each directory containing records.p2m and blobs/.
export PORT_NATIVE_DXIL_MANIFEST="$MANIFEST"
test_dxil --ignored native_dxil::tests::corpus::translate_manifest
test_dxil --ignored native_dxil::tests::gpu::convergence::capture::compile_convergent_manifest
```

The last test reports translation totals for the three recipe classes.
It builds both native modes for accepted compute entries with a group
rendezvous, checking the actual PSO width and capacity. It builds Metal
libraries and looks up fragment functions for accepted guarded or
nonuniform entries containing sampling or derivative operations. This
selection includes older successes. It does not infer dispatch arguments
or link arbitrary captured graphics pipelines.

For the selected entries the test also compares the ordered DXIL opcodes
and original instruction locations of barriers, wave and quad operations,
derivatives, implicit samples and discards before and after optimization.
Only an explicitly pruned unreachable block can remove one of these sites.
With unchanged control it compares the emitted barrier and fence flags and
scopes as well. These are static checks.

With Metal validation on an Apple M3 Ultra (macOS 27.3, build 26C5047e,
Metal 32023.925), both modes built all 338 selected pairs. Joining the
`BUILD` lines to the baseline comparison confirmed that this covers all
217 recoveries. Each row counts a pair once. A checked site is one
retained instruction from the categories above in one pair.

| Capture and stage | Built in both modes | Pairs with optional edits | Checked sites |
| --- | ---: | ---: | ---: |
| A compute pipelines | 76 | 71 | 247 |
| A graphics pixel functions | 74 | 64 | 397 |
| A mesh pixel functions | 30 | 30 | 205 |
| B compute pipelines | 82 | 78 | 297 |
| B graphics pixel functions | 76 | 76 | 912 |

As a separate check on just the recovered pairs, compare the
`inspect` input and output dumps by original instruction location and
opcode, adding explicit-level samples and gathers to the categories above.
All 4,964 such sites matched in order. Comparing `translate_unoptimized`
with `translate` also gave the same physical bindings and the same lexical
order of emitted fences, barriers, discards, gradient, sample, gather,
null-test, SIMD and quad calls. Lexical order alone cannot establish
which lanes reach a site. The replays below check selected dynamic paths.

On the same device, the authored tests compared both native modes
and the original DXIL via the converter against CPU
expectations. Four groups exercise full, partial and empty wave masks,
and four two-wave groups run zero through three exchanges across nested
control. The 8×8 draw checks fine derivatives and two different mip
choices across a primitive edge and discarded neighbors. The native-only
draw also selects a null view on one primitive.
With the 27.3 SDKs, the offline tools compiled both native modes of all
four authored stages targeting macOS 26 and iOS 26. iOS device execution
remains untested.

### Repeat the original input comparisons

Use only trusted manifests, shaders and case files. These opt-in tests read
the original container and its actual recipe root. They run the same
synthetic resources through the unoptimized and optimized native shaders
and the reference converter, which signs a private copy. Each mode must
match independently supplied bytes. The two native modes must agree on
the binding plan, including every range and nonuniform flag. A dynamic
index's local SSA number may change. These are isolated correctness tests.
They do not reproduce a scene, measure speed or authorize a runtime path.

The two compute cases use two 8×8 groups, with an extra guard row and
column. In A, the branch enables both barriers. The first lane publishes
each group's count and the guide clears. The other UAV stays untouched.
In B, the first group loads shared data, synchronizes and filters a constant
signal. An SRV bit skips the entire second group. The outputs matched all
texture words in all three modes, including 520 changed words in A and
256 in B.

Both pixel cases supply their own compatible vertex stages. They use
nearest sampling, an 8×8 pass and two triangles. They test the original
fragments independently of the application's vertex processing and
pipeline state.

In A the shader follows a flat ID through raw and structured buffers to a
nonuniform texture array. Bind a 16×16 mip chain with level colors
`10 + mip` in every candidate slot except the indicated relative slot,
which has `20 + mip`. The triangles select different descriptors and
levels. The fragment writes two `float3` values. Metal rejected an
`RGBA32Float` pipeline here even with alpha writes masked. This test
uses the recipe's two `RG11B10Float` targets and checks every packed bit.
It makes no changes to the shader or to target specialization.
The reference pipeline sets the converter's reflected Boolean
`dualSourceBlendingEnabled` to false for this unblended draw. The test
rejects other reflected constants.

In B an extra `RGBA32Float` draw exposes the implicit sample's mip number
`m` as alpha. Fine derivatives of a displaced plane give a normal proportional to
`(-m, 0, 1)`. The shader normalizes it, subtracts the original plane
normal and adds the interpolated offset. Two empty lookup masks take
the loop back edge and then use the default environment. With the eye
above the plane the resulting reflection points to +Z for mip 1 and
−X for mip 2. The [Metal cube slice order](https://developer.apple.com/documentation/metal/mtltexturetype)
gives face colors 5 and 2 respectively. The final RGB adds the input
color. Repeat with the `RG11B10Float` format from one set of recipes.
All expected components are exactly representable. The separate UNORM
format, captured blend and depth state are outside this test.

On the same M3 Ultra all three fragment draws matched every expected
word in all three modes. In A, 28 pixels selected 11 and 36 selected 22
in the second target. In B, the same split selected mip 1 with the +Z
face and mip 2 with the −X face. The packed draw matched the expected RGB
bits too.

Set `A` and `B` to the corresponding read-only manifest directories.
Run the shell setup above first. This example writes only fresh synthetic
case files and requires DXC for the caller-supplied vertex stage.

```sh
export CASES=$(mktemp -d)
python3 - <<'PY'
import os
from pathlib import Path
from struct import pack, unpack

cases = Path(os.environ["CASES"])
def case(name, shader):
    global folder
    folder = cases / name
    folder.mkdir()
    put("shader", shader.encode())

def put(name, data):
    (folder / name).write_bytes(data)

def image(name, pixel):
    put(name, b"".join(pixel(x, y) for y in range(9) for x in range(17)))

def u(*v): return pack("<4I", *v)
def f(*v): return pack("<4f", *v)
guard = u(*([0xcdcdcdcd] * 4))
case("a", "2c197a80d2951f93ce892b62ca4501f7")
put("shape", b"2 1 1 17 9")  # groups XYZ, texture width and height
put("Cbv-0-0", bytes(1280))
put("Cbv-0-1", bytes(16) + u(1, 1, 0, 0) + bytes(224))
for n in (0, 2, 3):
    image(f"Srv-0-{n}", lambda x, y: bytes(16))
def contributes(x, y): return (x + 3*y) % 5 != 0
image("Srv-0-1", lambda x, y: f(0, contributes(x,y), 0, 0))
for n in range(3):
    image(f"Uav-0-{n}", lambda x, y: guard)
counts = [sum(contributes(x,y) for y in range(8) for x in range(i,i+8)) for i in (0,8)]
image("Uav-0-0.expected", lambda x, y: guard)
image("Uav-0-1.expected", lambda x, y: u(*([counts[x]]*4)) if x < 2 and y == 0 else guard)
image("Uav-0-2.expected", lambda x, y: bytes(16) if x < 16 and y < 8 else guard)

case("b", "bc43b8d9566bdd26a057c64156099381")
put("shape", b"2 1 1 17 9")
cb = bytearray(256)
for i in range(4):
    cb[16+20*i:20+20*i] = pack("<f", 1)
cb[208:228] = pack("<2I3f", 16, 8, 1/16, 1/8, 1)
put("Cbv-0-2", cb)
image("Srv-0-0", lambda x, y: f(.5,0,0,0))
image("Srv-0-1", lambda x, y: u(0x800800,0,0,0))
put("Srv-0-2", pack("<2I", 0, 1))
image("Srv-0-3", lambda x, y: f(.5,0,0,0))
image("Uav-0-0", lambda x, y: guard)
image("Uav-0-0.expected", lambda x, y: f(.5,0,.5,.5) if x < 8 and y < 8 else guard)

case("pixel", "94dd5a5fb2efeb92a65e3e76684b29a5")
put("root", b"ef63364e04ca5b73fd8edf308ab0016d")
put("targets", b"rg11b10 rg11b10")
put("Srv-1-5", b"10 16 20")  # mip base, exceptional relative slot and its base
put("Srv-0-1", u(0,0,0,0) + u(0,0,1,0))
put("Srv-0-0", (bytes(8) + pack("<If", 0xffffff, 1) + bytes(40)) * 2)
def rgb(r,g,b):
    # Positive exact values with five exponent bits and zero low mantissa bits.
    r,g,b = unpack("<3H", pack("<3e", r,g,b))
    assert (r | g) & 15 == 0 and b & 31 == 0
    return pack("<I", (r >> 4) | ((g >> 4) << 11) | ((b >> 5) << 22))
put("target0.expected", bytes(8*8*4))
put("target1.expected", b"".join(rgb(v,v,v) for y in range(8) for x in range(8)
                                for v in [11 if x+y < 7 else 22]))

case("cube", "c4dd2af8647ac29e4a1a05d8665b2818")
put("root", b"4a4bf430aa4d52479df091da30934e2b")
put("targets", b"rgba32")
put("Srv-0-0", b"0")  # mip base
put("Srv-1-58", b"".join(f(i,i,i,1) for i in range(1,7)))
put("Srv-1-59", bytes(2*16))  # two 1x1 slices
put("Srv-1-60", bytes(6*16))  # one cube
put("Srv-1-61", bytes(128))
put("Srv-1-62", bytes(2*16))  # one row of two texels
put("Srv-1-63", f(0,1,0,0))
view = bytearray(768)
view[48:64] = f(0,0,1024,0)
put("Cbv-0-0", view)
world = bytearray(1280)
world[59*16:61*16] = f(1,1,1,1) + u(0,0,0,2)
put("Cbv-0-6", world)
colors = [(c+.25,c+.5,c+.75,m) for y in range(8) for x in range(8)
          for c,m in [(5,1) if x+y < 7 else (2,2)]]
put("target0.expected", b"".join(f(*p) for p in colors))
put("target0.packed", b"".join(rgb(*p[:3]) for p in colors))
PY
cat > "$CASES/pixel/vertex.hlsl" <<'HLSL'
void Triangles(uint vertex : SV_VertexID, out uint id : RMD_DRAWID0,
               out float2 uv : TEXCOORD0, out float4 p : SV_Position)
{
    id = vertex / 3;
    uint v = vertex % 3;
    float2 xy = float2(v == 1 ? 1 : -1, v == 2 ? -1 : 1);
    p = float4(id == 0 ? xy : -xy, 0.5, 1);
    uv = (p.xy + 1) * (id == 0 ? 0.5 : 1.0);
}
HLSL
cat > "$CASES/cube/vertex.hlsl" <<'HLSL'
void Triangles(uint vertex : SV_VertexID, out float4 p : SV_Position,
               out float4 color : TEXCOORD0, out float3 offset : TEXCOORD1,
               out float2 uv : TEXCOORD2, out float3 plane : TEXCOORD3)
{
    uint v = vertex % 3;
    float2 xy = float2(v == 1 ? 1 : -1, v == 2 ? -1 : 1);
    p = float4(vertex < 3 ? xy : -xy, 0.5, 1);
    color = float4(0.25, 0.5, 0.75, 1);
    uv = (p.xy + 1) * (vertex < 3 ? 0.5 : 1.0);
    plane = float3(p.xy / 64, 0);
    offset = float3(0, 0, 2.25 + plane.x);
}
HLSL
for name in pixel cube; do
  (cd "$CASES/$name" && dxc -T vs_6_5 -E Triangles -validator-version 1.7 \
    -Qstrip_debug -Qstrip_reflect -Fo vertex.dxil vertex.hlsl)
done
cp -R "$CASES/cube" "$CASES/cube-rgb"
printf rg11b10 > "$CASES/cube-rgb/targets"
mv "$CASES/cube-rgb/target0.packed" "$CASES/cube-rgb/target0.expected"
prefix=native_dxil::tests::gpu::convergence::capture
PORT_NATIVE_DXIL_MANIFEST="$A" PORT_NATIVE_DXIL_CASE="$CASES/a" \
  test_dxil --ignored --exact "${prefix}::compare_barrier_capture"
PORT_NATIVE_DXIL_MANIFEST="$B" PORT_NATIVE_DXIL_CASE="$CASES/b" \
  test_dxil --ignored --exact "${prefix}::compare_barrier_capture"
PORT_NATIVE_DXIL_MANIFEST="$A" PORT_NATIVE_DXIL_CASE="$CASES/pixel" \
  test_dxil --ignored --exact "${prefix}::compare_fragment_capture"
PORT_NATIVE_DXIL_MANIFEST="$B" PORT_NATIVE_DXIL_CASE="$CASES/cube" \
  test_dxil --ignored --exact "${prefix}::compare_fragment_capture"
PORT_NATIVE_DXIL_MANIFEST="$B" PORT_NATIVE_DXIL_CASE="$CASES/cube-rgb" \
  test_dxil --ignored --exact "${prefix}::compare_fragment_capture"
```
