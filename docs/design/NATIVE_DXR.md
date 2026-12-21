# Native DXIL libraries and DispatchRays

Use `PORT_SHADER_COMPILER=native` for a strict whole-state translation. The
default remains the reference converter. This page describes the native and
mixed paths added after the [reference capture design](DXR_SHADER_PIPELINE.md).
It covers D3D12 ray pipelines. Compute and graphics shaders that use an inline
ray query can compile independently.

## From a library to a Metal kernel

* `dxil_metal::native_dxil::ray::LibraryInfo::read` checks a DXBC library,
  RDAT extents, the export directory and agreement with DXIL entry names.
  It accepts matching shader model 6.3 through 6.9 and DXIL 1.3 through
  1.9 pairs. Each participating function must still pass translation.
  `resolve` accepts a decorated name or an unambiguous short name. Indexing
  alone says nothing about whether a body compiles.
* `d3d12_metal::rt::native::pipeline` projects the resolved state object into
  `ray::Pipeline`. Each `Record` has an export name, a `Program` and its
  effective local root. Hit groups contain references to original exports,
  which can come from different libraries. Group members must agree on the
  local root. Collections and renames are resolved before this step. The
  executable needs a ray generation export, shader and pipeline configs,
  state flags zero and node mask zero or one.
* `ray::translate` imports each participating definition through the shared
  bitstream, type, metadata, memory and SSA readers. It checks stage roles,
  intrinsic overloads, payload and attribute layouts, control flow, dominance,
  resource provenance and root bindings. The shared optimizer rechecks each
  changed graph. `translate_with_passes` accepts `Passes::NONE` for a baseline.
  The returned `Translation` contains MSL, deterministic identifiers and
  per-export `Stage` records with global and local accesses and pass reports.
* The compiler links the functions into one Metal compute entry,
  `pf_dispatch_rays`. The GPU selects records at the time of each call.
  Trace depth specializes the reachable call graph into finite Metal functions.
  Each call passes its own checked slice of thread storage. Any-hit updates
  survive IgnoreHit. Accepted procedural attributes follow the winning report.
  Callable data uses a separate size check and consumes no trace level.
* The kernel uses Metal `intersection_query` and the same acceleration
  structure header and traversal as inline queries. The triangle interval is
  open. A separate box search permits inclusive ReportHit endpoints, ties
  and stationary rays. Traversal order is implementation dependent. Instance
  contributions, geometry multipliers, masks, culling, opacity, first-hit
  termination and skip flags participate in routing. Pipeline skip flags
  affect traversal while RayFlags exposes the original call flags. See the
  [DXR functional spec](https://microsoft.github.io/DirectX-Specs/d3d/Raytracing.html)
  and [pipeline flags](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/ne-d3d12-d3d12_raytracing_pipeline_flags).

For compiler inspection, project the same resolved state the renderer uses.
The returned stages report the original entry, kind, payload and attribute
bytes, both sets of resource accesses and optimization decisions.

```rust
pub fn inspect(
    desc: &d3d12_metal::rt::pipeline::StateObjectDesc,
) -> Result<dxil_metal::native_dxil::ray::Translation, String> {
    let pipeline = d3d12_metal::rt::native::pipeline(desc).map_err(|e| e.to_string())?;
    dxil_metal::native_dxil::ray::translate(&pipeline).map_err(|e| e.to_string())
}
```

## Policy and replay

`ShaderPipeline::compile_ray_dispatch` takes the canonical portable recipe
key, ray compile options and a lazy projection of that same resolved state.
`PsoRecipe::Raytracing` (kind 8) captures the link inputs. Capture the PSO
manifest even if there are zero standalone shader requests. The native link
produces one ordinary Tier-1 compute artifact with all executable global
binding contracts. `RaytracingPipeline::native_shader()` exposes it. The
reference visible and intersection function tables are optional on the
pipeline and absent on a native link.

| Selection | Behavior |
| --- | --- |
| Explicit `msc` | Preserve reference export, helper, fusion and device keys, including older reference replay. |
| `native` (default) | Require the linked native artifact. A failed import, build or admission is an error. |
| `prefer-native` | Select the whole recipe. An explicit producer decision must match on hits and misses. Without a decision, only a reported unsupported translation allows a reference build. Malformed inputs, Metal errors and invalid live bindings are errors. |
| `cache-only` backend | Recover the actual cached producer from the selected namespace. A missing, corrupt or conflicting artifact fails. No import, conversion or producer substitution occurs on a dispatch hit. Device archives are separate and can require destination preparation. |

Native and mixed lookups share `cache::ray_dispatch_key`. The key includes
the portable recipe, compiler namespace, options, entry and dispatch ABI.
The device link also identifies the producer and exact library bytes.
`Pipeline::layout` reconstructs the state-specific 32-byte shader identifiers
from the same ordered records on a warm hit. No separate ray compiler policy,
manifest input kind, worker opcode or cache directory is needed. With the
helper backend a linked miss requires a matching local build toolchain. A
strict native link uses neither reference exports nor synthesized converter
helpers. Reference-only synthesis still follows the shared reference policy.

Sealing and verifying a v2 bundle derive the exact dispatch key for each
ray recipe. The artifact at that key identifies the selected producer.
A native dispatch contains the whole link. For a reference dispatch,
`dxil_metal::ray::ReferencePlan` assigns the same visible function slots,
Metal names, local root associations and closest-hit sharing as runtime
linking. The inventory checks both generated intersection helpers and every
visible or fused function. Keys, checksums, producer, stage and reflection
must agree even if there is no standalone request manifest. These checks
need neither a device nor a converter. The v1 reference inventory and the
other pipeline kinds retain their existing rules.

The v2 portable tests independently withhold each required library and require
the offline seal to fail with its path. They then restore the capture, remove
the build selection and use fresh processes for activation, device prewarm,
archive verification and dispatch. The native fixture has two recipes and
no standalone requests. The mixed fixture has one recipe per producer,
eight libraries and three standalone reference requests. Both check exact
output and unchanged device keys. These are isolated resource trees without
application signing or a game launch.

## What is checked at dispatch

1. `CommandList::dispatch_rays` checks dimensions, address and stride
   alignment, overflow and record limits. It records the common native
   global checks with compute root arguments and ALL visibility. The linked
   artifact includes stage accesses even when only a hit or callable uses
   the resource. Global textures that can alias across exports get the same
   Metal read/write and fence treatment as accesses within one shader.
2. Submit through the renderer queue, for example `Queue::try_submit`.
   [Descriptor admission](NATIVE_DESCRIPTOR_ADMISSION.md) checks the final
   global slots and their live views. Library GEPs are relative to a DXIL
   declaration. They become absolute SSA register indices once and then use
   the shared array analysis. Every possible global slot needs a valid view.
   Submission also checks and retains every declared shader-table range.
   Rejected batches can be repaired and retried before commit.
3. The GPU can write a shader table before dispatch. The kernel checks each
   selected record against the live table bytes, including zero stride,
   partial last strides, all-zero null shaders, identifier ownership, role,
   local bytes and payload extent. Use the usual D3D ordering barriers for
   producers and consumers. For dynamic local addresses the queue publishes
   sorted live allocation intervals and unambiguous buffer view facts. The
   GPU checks bounds, class, creation permissions and structured stride
   before dereferencing them. It checks the actual accessed dwords of root
   SRVs and UAVs. A table address must belong to the bound heap.
4. Call `StateObject::check_dispatch_status()` after `Queue::wait_idle()`
   for a native pipeline. Outstanding records report pending until queue
   collection or allocator recycling. GPU faults are logged and latched on
   that state. Further recording or submission on it fails. A fault can
   follow earlier valid writes. Discard the affected output. Reference
   states have no native status. Ordinary D3D resource lifetime and allocator
   reset rules still apply.

The local address directory is conservative. If the recipe declares a local
address or table, all eligible live buffers are potential targets and stay
pinned through the queue timeline. The directory is shared within a recording
at submission. Constants-only local roots avoid it. Ambiguous placed buffers
and ambiguous descriptor encodings cannot authorize a local access. Large
heaps and high trace depths can be expensive. No scene performance claim
follows from these correctness tests.

## Scope

The checked subset includes ray generation, miss, triangle and procedural
hit groups, intersection, any-hit, closest-hit and callable exports. It
supports word-addressed private records, scalar and selected vector loads,
ordinary branches and loops, checked buffer and texture operations, inline
queries, and nested TraceRay up to the configured bound. The device tests
exercise two active trace levels. They do not establish practical compiler
or stack limits for every legal depth.

The shared importer checks original dominance and lowers fixed LLVM vectors
of 1 to 16 `i1`, `i32` or `float` lanes to ordinary scalar SSA. It handles
packed constants, constant lane insertion, extraction and shuffle, selected
arithmetic and casts, comparisons, selects and loop phis. It rejects dynamic
lane indices, bitcasts that change lane layout and unsupported storage
padding. See the [DXIL vector specification](https://microsoft.github.io/hlsl-specs/proposals/0030-dxil-vectors.html).
Supported DXIL 1.9 calls include elementwise math, boolean reductions,
two- through four-lane dot products and raw or structured word loads and
stores. Vector memory calls use only the requested lanes. Accesses wider
than four words need a proven constant byte offset so each chunk can advance
without wrapping. The structured element index can vary. Observing a
residency status is unsupported.

The importer declines unsupported instructions and layouts. Examples include
payload access qualifiers (also available by opt-in in SM 6.6), unproved live
undef values, nested CallShader, group storage or execution barriers, direct
descriptor heaps, typed buffers in ray stages, vendor counter protocols and
local textures, samplers or acceleration structures. Local constants, CBVs
and raw or structured buffers are supported subject to the checks above.
Unsupported state flags, node masks, embedded subobjects, incompatible roots
or unresolved associations cannot silently become a different state.
Translation and queue admission are separate requirements. Compilation
alone does not establish that an application's resources will pass.

## Reproduce

Run from the repository root on a Mac with Metal 4 ray tracing and Xcode Metal
tools. Keep device work serial. These examples use fresh private output.
The GPU tests are deliberately opt-in. The ray tracing runtime must be enabled.

```sh
export CARGO_BUILD_JOBS=2 CARGO_TARGET_DIR="$PWD/target"
mkdir -p "$CARGO_TARGET_DIR"
work=$(mktemp -d "$CARGO_TARGET_DIR/native-dxr.XXXXXX")
export PORT_SHADER_CACHE="$work/shaders" PORT_PSO_CACHE="$work/pso" PORT_METAL_CACHE="$work"
export PORT_SHADER_CACHE_FALLBACK=0 PORT_SHADER_MANIFEST=0 PORT_PSO_MANIFEST=0
export MTL_DEBUG_LAYER=1 AW2_RAYTRACING=1 PORT_SHADER_BACKEND=inprocess
unset PORT_SHADER_COMPILER PORT_SHADER_FINGERPRINT PORT_SHADER_SELECTION PORT_REQUIRED_SHADER_NAMESPACE
host=aarch64-apple-darwin
cargo test -p dxil-metal --lib --target "$host" -- \
  native_dxil::decode::vector native_dxil::ray:: --include-ignored \
  --skip original_library_inventory --test-threads=1
cargo test -p dxil-metal --lib --target "$host" -- ray:: precompiled:: --test-threads=1
PORT_SHADER_COMPILER=native METAL_IRCONVERTER_DYLIB="$work/absent" \
  cargo test -p d3d12-metal --target "$host" --test gpu_dispatch_rays -- \
  --include-ignored --skip external_ --skip mixed_ray_selection --skip shipped_game \
  --test-threads=1 --nocapture
PORT_SHADER_COMPILER=native cargo test -p d3d12-metal --target "$host" \
  --test gpu_rayquery -- --test-threads=1
cargo check -p dxil-metal -p d3d12-metal --all-targets --target "$host"
cargo check -p dxil-metal -p d3d12-metal --lib --target aarch64-apple-ios
cargo check -p dxil-metal --no-default-features --lib --target "$host"
```

To exercise a linked miss with the helper selected, use another empty cache.
The worker supplies the namespace. The matching local Metal tools build the
linked kernel.

```sh
cargo build -p dxil-metal --bin dxil-metald --target "$host"
PORT_SHADER_BACKEND=helper PORT_SHADERD="$CARGO_TARGET_DIR/$host/debug/dxil-metald" \
  PORT_SHADERD_WORKERS=1 PORT_SHADER_COMPILER=native METAL_IRCONVERTER_DYLIB="$work/absent" \
  PORT_SHADER_CACHE="$work/helper-shaders" PORT_PSO_CACHE="$work/helper-pso" \
  cargo test -p d3d12-metal --target "$host" --test gpu_dispatch_rays \
  vector_calls_across_profiles -- --ignored --test-threads=1
```

With the reference converter installed, run these additional comparisons.

```sh
PORT_SHADER_COMPILER=msc cargo test -p d3d12-metal --target "$host" \
  --test gpu_dispatch_rays -- --skip shipped_game --test-threads=1 --nocapture
PORT_SHADER_COMPILER=msc cargo test -p d3d12-metal --target "$host" \
  --test gpu_dispatch_rays indexed_textures_across_exports -- --ignored --test-threads=1
PORT_SHADER_COMPILER=prefer-native cargo test -p d3d12-metal --target "$host" \
  --test gpu_dispatch_rays portable:: -- --include-ignored --test-threads=1 --nocapture
```

The project-owned HLSL beside each new DXIL fixture gives its DXC build
command. Tests compare exact words, including guard words, against analytic
triangle and box cases. They also check invalid state and record roles,
post-close descriptor edits, GPU-authored records, per-lane dynamic
permissions and bounds, recursion overflow, missing entries, damaged cache
data and fresh-process producer selection.

On an M3 Ultra with Metal API validation, the cross-profile fixture linked
a 6.9 ray generator with 6.6 hit and miss programs. It matched 44 CPU words
including guards. A cold helper-selected run also matched these words and
wrote one linked library under the worker's native namespace with the
reference converter unavailable. The texture fixture matched 32 expected words
under native and reference compilation across 6.5, 6.6, 6.7 and 6.9.
Each sealed native, mixed and reference replay loaded 71 utility pipelines
and two ray pipelines from the device archive with zero new compiles.
Counts depend on the utility set and device. Xcode compiled optimized and
baseline Metal source for macOS and iOS. The iOS checks cover compilation
only. The iOS bundle inventory still rejects DXBC pipeline recipes,
including ray states. The sealed replay tests target macOS.

### Optional private inputs

Keep all originals, constants, texture data and logs outside tracked files.
The two portable request captures examined here contained no standalone DXIL
ray libraries. Separate owner-supplied original libraries were tested as
follows.

* Set `PORT_NATIVE_RAY_LIBRARIES` to a directory of original `.dxil`
  containers. Run the compiler test `original_library_inventory` with
  `-- --ignored --nocapture --test-threads=1`. It reports indexing,
  full translation and actual Metal compilation separately. The covering
  global root and independent hit groups are synthetic.
* For a compatible four-byte floating point distance payload, set
  `PORT_NATIVE_RAY_DISTANCE_LIBRARY`, `PORT_NATIVE_RAY_CLOSEST` and
  `PORT_NATIVE_RAY_MISS`. Run the GPU test `external_scalar_payload` with
  `-- --ignored --test-threads=1` under native policy. The project launcher
  expects closest-hit to store current T and miss to retain the initial value.
  The eight expected distances are 1, 1, −17, 2, 2, −17, 1 and 2.
* For a complete compatible original, set `PORT_NATIVE_RAY_TEXTURE_CASE`
  to a directory with the files below. Run the GPU test
  `external_texture_library` with `-- --ignored --nocapture --test-threads=1`
  under each producer. Both use the same two-instance test scene, depth one,
  four payload bytes, eight triangle attribute bytes and broadcast hit and
  miss records. At least one lane must trace. The native control repeats
  with omitted tables and requires the corresponding GPU fault.

| File | Contents |
| --- | --- |
| `library.dxil` | Complete original DXBC library |
| `size` | Width and height as decimal words, separated by whitespace |
| `exports` | Launch, miss, closest and optional any-hit names in that order, separated by whitespace |
| `srv0`, `srv1`, … | Tightly packed little-endian R32 or RGBA32 float images of that size, bound consecutively from t0. The next SRV is the test TLAS. |
| `cb0`, `cb1`, … | Optional consecutive raw constant buffers starting at b0 |
| `initial`, `expected` | Packed R32 float UAV u0 before dispatch and its independently expected result |

The inventory indexed all 930 original libraries. With the synthetic state,
30 of 288 shader model 6.5 libraries linked and passed macOS Metal compilation.
None of the 642 shader model 6.9 libraries completed that path. The first
unsupported operation or proof obligation for each of the other 900 was
recorded once.

| First reason for declining the link | Libraries |
| --- | ---: |
| Possible vendor counter protocol | 450 |
| Live undefined operand | 240 |
| Loop-carried phi with a potentially observable undefined input | 129 |
| Hit-object intrinsic | 81 |

Indexing, compiling and dispatching cover different amounts of this input.
One complete private original matched all 32 expected output words under both
producers. A separate private closest-hit and miss pair matched the eight
distances. These runs used synthetic state, bindings and geometry. Neither
replays an original application frame. No private shader or resource data
is part of the tests in Git.
