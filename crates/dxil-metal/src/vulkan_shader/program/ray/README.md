# Vulkan ray programs on a separate Metal host

`vulkan_shader::program::ray` compiles selected KHR ray stages into one
Metal compute kernel. The kernel runs the original entry bodies and uses
hardware acceleration structure queries for traversal. A native host must
supply the scene, final views, shader records and dispatch state below.
The stock MoltenVK bridge cannot submit this kernel as a Vulkan ray tracing
pipeline. This module changes no runtime default and registers no environment
switch.

## Source and grouping

Validate each original word stream for the Vulkan environment and enabled
features before calling the compiler. Supply host-order words, execution
model, entry name and original scalar specialization ID/bit pairs. This
backend accepts one named entry per module, SPIR-V 1.4 through 1.6 and the
GLSL450 memory model. It also checks the selected entry, declarations,
supported capabilities and operations, types, block edges, dominance,
phi inputs, calls and resource layouts. Its checks supplement the external
validator. They do not implement every Vulkan validity rule.

Naga's ordinary compute interface cannot describe these shader calls.
The ray importer keeps typed SPIR-V IDs, lowers a block at a time and
transfers all phis simultaneously on the incoming edge. Each load, store,
trace, intersection report and callable invocation occurs at its source
program point. Ordinary functions cannot recurse. The generated call graph has a checked default bound of eight nested trace or
callable calls combined (`MAX_DEPTH = 8`; use `translate_with_depth` or
`translate_groups_with_depth` to specialize `0..=8`).
Respect the source pipeline's own recursion and stack limits too.

| API | Inputs | Result |
| --- | --- | --- |
| `translate(stages)` | Ray generation first. Miss, closest-hit and callable records follow in their respective table orders. A closest-hit can be followed immediately by any-hit and then intersection, either optional. | A complete program with fixed shader records. |
| `translate_groups(stages, groups)` | Stage zero is ray generation. Use zero-based indices in `Groups { miss, hit, callable }` and `HitGroup { closest, any, intersection }`. | Explicit record sharing, repeated slots and groups without a closest-hit stage. An intersection stage selects procedural geometry. |
| `translate(&[stage])` for an independent non-raygen stage | The host provides one invocation frame per thread. | A kernel that executes that body and preserves its incoming state. Stages needing traversal, deferred execution, callable dispatch or reported intersections require a complete group. |
| `translate(&[raygen])` | The entry makes no calls that need other records. | A normal ray launch. |

The portable [program request](../../../../../../docs/VULKAN_PROGRAMS.md#select-ray-records-explicitly)
also accepts `ray_groups`. Three explicit nulls in one hit record select a
triangle group without hit shaders. This corresponds to a
[zero shader group](https://docs.vulkan.org/spec/latest/chapters/raytracing.html#shader-binding-table)
for triangle traversal. An accepted hit still suppresses the miss shader.
There is no closest-hit invocation to overwrite the payload. The table
must still contain the indexed record. Positional grouping never invents
one for a missing stage. The example host exercises this arrangement with
the original reflection generator and primary miss under a separate label.

Keep the returned MSL, `functions` and JSON `interface` together during
offline production. Compile MSL 4 with safe math and contraction disabled.
The kit's `MetalToolchain::discover(MetalTarget::macos(26, 0))` supplies
those flags. Ship the resulting library with the exact functions and
interface. The export name fingerprints the canonical interface, including
module keys and effective specialization bits. These local identity keys
use the project's `hash128`. Use the enclosing artifact's authenticated
digest and provenance for distribution.

## Execution semantics

The [Vulkan ray pipeline interface](https://docs.vulkan.org/spec/latest/chapters/interfaces.html#interfaces-raypipeline)
requires matching payload and callable structures. This backend compares
their recursive scalar, signedness, vector, matrix, array and member types.
Each selected call passes the actual source variable by reference. A
statically incompatible known route is rejected at translation. Dynamic
record selection checks bounds, geometry and the incoming shape before
entering the selected body. A program can contain several payload types,
including a distinct shadow miss. Locations are source metadata. The
instruction operand identifies the variable passed to the callee.

For triangle hits the strict Vulkan attribute is `float2`. The separate
native host also supports two explicit adaptations, recorded in
`stages[].triangle_adapter`. A single-member wrapper receives the two
barycentrics in its vector. A three-component declaration is accepted
only when all reads select constant x or y. A whole-vector read or access
to z fails. Those adaptations give native semantics to the consumed
coordinates and confer no strict Vulkan interface validity. Procedural
consumers must match the intersection declaration. An independent stage
always takes its declared attributes directly from the supplied frame.

The [traversal rules](https://docs.vulkan.org/spec/latest/chapters/raytraversal.html)
and [shader execution rules](https://docs.vulkan.org/spec/latest/chapters/shaders.html#shaders-any-hit)
allow implementation-dependent candidate order. This implementation reuses
the project's Metal query helper, searches triangles first and uses a
conservative box interval. Triangles use open endpoints. Procedural reports
use the inclusive current interval and can replace an equally distant hit.
Each report snapshots the current attributes. Ignore keeps any-hit payload
effects, discards the candidate and leaves the prior winner intact. Acceptance
updates the winner and the intersection shader's current maximum. Termination
keeps the accepted hit and stops further reports. Opaque hits bypass any-hit.
The skip-closest flag preserves prior effects. A miss retains the original
maximum. Reported kinds must be in 0 through 127 under
[VUID 06998](https://docs.vulkan.org/spec/latest/appendices/spirvenv.html#VUID-RuntimeSpirv-OpReportIntersectionKHR-06998).

The supported
[NV hit-object operations](https://github.khronos.org/SPIRV-Registry/extensions/NV/SPV_NV_shader_invocation_reorder.html)
separate traversal and confirmation from execution of the selected closest
hit or miss. The object retains the hit state. Execution uses its own
payload operand. Hit/miss tests and instance ordinal are available. Reorder
hints keep the current schedule, a permitted choice. No subgroup-observable
operations or scheduling speedup are claimed.

Uninitialized source words and `OpUndef` can take a representative value.
No value is promised for those lanes. Incoming payloads, partial writes,
accepted attributes and explicit constants retain their defined bits.
Portable comparisons must also account for floating-point tolerances,
traversal order, equal-distance choices and any source-undefined math.

## Host interface `vulkan-ray/v1`

The typed [interface](abi.rs), embedded [wire description](wire.json) and
[Metal binding API](bindings.rs) describe the same layout. The exported
object includes all effective limits, capability numbers, stage variable
IDs, layouts, final binding indices, record order and minimum extents.
`groups: null` selects independent invocation frames.

1. On a Metal 4 device with Tier 2 argument buffers, load the supplied
   metallib. Traversal also needs ray tracing. Call
   `ray::pipeline(device, library, functions, interface)` to resolve the
   exact named kernel and build the compute PSO. `ray::link` performs the
   same check and drops the PSO. There are no linked shader functions or
   Metal function constants. Device pipeline creation still occurs during
   replay.
2. Decode with `Interface::decode`. Construct a `Launch` with the exact
   nonzero 3D grid and one `Resource` per entry of `bindings`, in order.
   Call `prepare(device, residency, functions, interface, launch)`. It
   checks the supplied final views, builds the argument and status buffers,
   and adds direct allocations and listed indirect ranges to the residency
   set. The submitting host knows the original scene, descriptor, sampler,
   synchronization and alias state. It must establish their equivalence.
3. Add referenced BLAS and any further indirect allocations, commit the
   residency set and use it on the command buffer. Put `Prepared::address()`
   at Metal buffer index zero in the argument table. Dispatch exactly the
   supplied grid, one thread per ray or independent invocation. Retain the
   prepared block and every external resource and sampler through completion.
4. Require successful Metal command feedback and then call
   `unsafe { prepared.check_status() }`. It requires zero fault bits and
   exactly one completion per thread. Discard the entire submission on any
   failure. Earlier writes cannot be rolled back. The example
   [Metal host](../../../../examples/vulkan_ray/verify/gpu.rs) shows this
   sequence.

### Views and scene

* All offsets in `Layout` are bytes. Matrices count columns and describe
  the column's element stride independently, including row-major memory.
  Runtime tails have count zero and contribute only their starting offset
  to the minimum span. Buffer arguments are GPU address and byte extent.
  Bind the final descriptor offset and range, including dynamic offsets.
  Push bytes have a separate view for each declaring stage.
* Combined image samplers have two binding entries at the same source set
  and binding. Supply every element in source order. Use float-compatible
  2D color views, a single level for writable storage views, and equivalent
  argument-buffer-capable normalized samplers. No null, sparse, robust or
  conflicting aliased views. Raw buffer access checks the effective range
  and alignment. For physical reads, put actual 64-bit Metal GPU addresses
  in the source data, consult `physical_views` for converted pointee layouts
  and include all allowed resident ranges in `Launch::physical`. Each stage
  reports explicit alignment promises by SPIR-V pointer ID in `aligned_bytes`.
* Use a static two-level Metal scene with equivalent masks, opacity,
  transforms, geometry and primitive order. The low four Vulkan instance
  flag bits map directly to Metal instance options. Disable duplicate
  intersection invocation in the BLAS descriptors. Supply the 24-bit
  custom index as Metal user ID. Pass a separate array of original 24-bit
  SBT bases in TLAS instance order. The scene header shares the existing
  64-byte acceleration prefix and appends the instance count. The host
  attests box presence and position availability because a finished TLAS
  cannot expose all original build choices.
* For [triangle position fetch](https://github.khronos.org/SPIRV-Registry/extensions/KHR/SPV_KHR_ray_tracing_position_fetch.html),
  supply BLAS primitive data containing nine packed floats per triangle,
  in source vertex order, in object space after the geometry transform.
  Keep this scene triangle-only. Metal exposes this data and the candidate
  and committed transforms through its intersection query. See the
  [Metal Shading Language specification](https://developer.apple.com/metal/Metal-Shading-Language-Specification.pdf),
  section 6.19.
* Use fixed non-null SBT records in raygen, miss, hit and callable order.
  Strip the Vulkan handle from each record's data span. Keep repeated
  records separate. Omit the span table only when every record minimum
  is zero. Hit selection uses
  `instanceBase + (offset & 15) + geometry * (stride & 15)`. Miss uses
  the low 16 bits. Callable uses the whole index. These masks and the call
  operands follow [SPV_KHR_ray_tracing](https://github.khronos.org/SPIRV-Registry/extensions/KHR/SPV_KHR_ray_tracing.html).

At most 64 stages, 65,536 records, 128 elements per descriptor binding and
4,096 argument words are supported. Payloads and callable data have up to
64 scalar words. Hit attributes have up to eight. Independent frames use
129 little-endian u32 words, x fastest. See `wire.invocation_offsets_u32`
for every field. Supply real launch, ray, hit, transform and record state
as applicable. Payload starts at word 65, in packed logical order, and
is updated in place. Any-hit writes ignore, accept or terminate as 0, 1
or 2 at word 21. An independent intersection can return attributes only
if it makes no reports.

The supported subset excludes motion, opacity micromaps, pipeline skip
flags, null shader groups, physical writes, synchronization instructions,
intersection external stores, arbitrary descriptor types and unsupported
numeric widths or opcodes. A shader using a feature outside the accepted
subset must fail translation or a documented host/dispatch check. The
host remains responsible for valid Vulkan dynamic inputs and equivalent
Metal resources. A successful PSO link alone cannot establish those facts.

## Reproduce the checks

On macOS with Metal 4 hardware and Xcode's Metal tools, supply a checkout
of [Vulkan-Samples at 65d2ec56](https://github.com/KhronosGroup/Vulkan-Samples/tree/65d2ec562c5d34ab025e208b4588be102b9f86b7/shaders),
a GLSL compiler with KHR ray support, and current SPIRV-Tools. Run from
the project root.

```sh
crates/dxil-metal/examples/vulkan_ray/verify.sh \
  "$VULKAN_SAMPLES/shaders" "$(command -v glslc)" "$(command -v spirv-val)"
```

The script uses two Cargo jobs, runs the focused library tests and builds
the `vulkan_ray` example for `aarch64-apple-darwin`. It compiles authored
controls, validates the external binaries, builds offline libraries and
checks Metal diagnostics. It then copies only the executable, JSON and
libraries into a fresh replay directory under ignored `out/vulkan-ray/`.
The isolated process has an empty home and tool path, cache-only policy,
fallback disabled, Metal API and GPU validation enabled, and sandbox
denials for source inputs and compiler tools. The script checks the
denials, inspects stderr and requires a missing library to fail. This is
a library replay test. Signing, package installation, application linkage
and live Vulkan dispatch are separate integration work.

### Public cases

The [verification driver](../../../../examples/vulkan_ray/verify.rs)
selects original binaries by path for the tests only. No source text,
filename or sample identity participates in translation. There are 41
files, 36 distinct byte streams, with 12 ray generation, 13 miss and
16 closest-hit entries. Forty pass plain `spirv-val --target-env vulkan1.4`.
All 41 pass with `--scalar-block-layout`. The reflection closest hit uses
the scalar layout for a vector at byte 12.

Each row starts with `raygen.rgen.spv`, then the listed miss and hit records.
Use the `.rmiss.spv` and `.rchit.spv` suffixes respectively. Entries are
`main`. The directories below are relative to `shaders/`.

| Directory | Miss order | Closest-hit order | Checked behavior |
| --- | --- | --- | --- |
| `ray_tracing_basic/{glsl,hlsl,slang}` | miss | closesthit | Transformed barycentrics, both misses, untouched guard pixel |
| `ray_tracing_position_fetch/{glsl,hlsl,slang}` | miss | closesthit | GLSL and Slang fetch positions and compute normals. The HLSL binary uses constant zero vertices. Only its defined display-mode result is checked. |
| `ray_tracing_extended/{glsl,hlsl,slang}` | miss | closesthit | Default shading and secondary rays, then specialization ID 0 set to 1 for raygen and hit. Independent lanes also exercise different texture and sampler indices. |
| `ray_tracing_reflection` | miss, missShadow | closesthit | Packed physical reads, nested boolean shadow payload, reflected miss, lit and occluded scenes |
| `ray_tracing_invocation_reorder/glsl` | miss | closesthit_normal, closesthit_refraction, closesthit_flame | All three SBT bases, ordinary and split traversal, both hint settings, default and specialized modes |
| `ray_tracing_invocation_reorder/slang` | miss | same three | Rejected. Its miss receives a structure with one float3. Its caller passes a structure with three float4 members. The independent miss is exercised with its own declared type. |

There are eleven accepted same-directory programs. Nine use an explicit
native triangle attribute adaptation. The two position-fetch programs
from GLSL and HLSL need no adaptation. This count describes the separate
host. It gives no Vulkan pipeline conformance credit. A distinct twelfth
test program explicitly combines the Slang reorder raygen and hit files
with the compatible GLSL miss. Both reorder raygen files are byte-identical.
The mismatched original tuple stays rejected.

The 28 independent exports cover every miss and every closest hit except
reflection. The remaining 13 entries depend on other records. In the
extended barycentric mode, primary misses forward unspecified incoming
color. The tests compare the hit and guard, and check exact preservation
of seeded miss fields independently. The reorder binaries initialize
that color and their miss pixels are checked. The position-fetch HLSL
normal path normalizes a zero vector and earns no position-fetch proof.

The replay checks 53 offline libraries on the physical Apple M3 Ultra.
They comprise 28 independent originals, 11 same-directory groups, one
explicit composition, five specialization variants and eight authored
programs. The authored cases cover procedural reporting, any-hit exits
through helpers, nonzero payload preservation on a zero hit record,
callable recursion, repeated records,
geometry stride, instance identity, facing, masks, opacity, endpoints,
mixed triangle and box traversal, and explicit failures. Floating-point
comparisons use an absolute tolerance of 0.0002 where needed. Integer
payloads, untouched fields and guard data are checked exactly. No other
GPU, iOS target, performance gain or general Vulkan ray support is implied.
