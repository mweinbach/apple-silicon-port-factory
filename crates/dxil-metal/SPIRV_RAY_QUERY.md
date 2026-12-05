# Inline Vulkan ray queries on Metal

The native vertex, fragment and compute producer handles the core
[SPV_KHR_ray_query instructions](https://github.khronos.org/SPIRV-Registry/extensions/KHR/SPV_KHR_ray_query.html).
A stage using this path has an extra `ray_query.v1` requirement. It needs a
host that can build and bind the scene below. Reject a stage if any requirement
is unmet. An ordinary MoltenVK acceleration descriptor does not supply this
layout. This compiler path leaves the Vulkan device and runtime policy alone.

## Compiler boundary

Validate the **original** binary for the Vulkan version and enabled features.
This includes block layout, ray tracing features and
[Vulkan execution constraints](https://docs.vulkan.org/spec/latest/appendices/spirvenv.html).
As with the other SPIR-V paths, importer checks and Naga validation complement
environment validation. Use `prepare` and `emit_vulkan` with the actual entry,
specialization and bindings. Only consume the finished translation and its
reflection. The intermediate Naga module contains private compiler intrinsics.
Use the offline target's precise floating-point settings (`-fno-fast-math`
and `-ffp-contract=off`). The interval code handles infinity and uses
`nextafter` at box endpoints.

The importer carries traversal operations as typed calls through validation,
specialization and optimization. This preserves the side effect of a discarded
`Proceed` result, the caller's control flow, ordinary stores and barriers.
Intersection selectors must resolve to 0 or 1 from a 32-bit integer constant,
including a direct specialized scalar. The emitter checks the reserved symbol
namespace, selected declarations, argument shapes and exact descriptor
dependencies. A writer mismatch is an error. No original descriptor number
is assumed to be a Metal slot.

Each Function or Private query owns independent per-invocation state. A fixed
one-dimensional query array may be indexed dynamically. Metal restricts
copying and embedding `intersection_query`, so each element points to its own
local traversal object. See [MSL sections 2.17.8 and 6.19.5](https://developer.apple.com/metal/Metal-Shading-Language-Specification.pdf).

## Native scene contract

Read `spirv_metal::extensions::query::Requirements::from_reflection` on the
compiled or cached library. The JSON string in `requirements["ray_query.v1"]`
contains the following fields.

| Field | Consumer obligation |
| --- | --- |
| `layout = "static_tlas64"` | Build a static, two-level Metal triangle and/or bounding-box scene as below. |
| `descriptors` | Each original `set` and `binding` needs the scene header at the reflected Metal `buffer` slot in this stage. Reflection describes a read-only 64-byte buffer with 16-byte alignment. |
| `device_addresses` | For `OpConvertUToAccelerationStructureKHR`, supply the header's **GPU address**, as unsigned 64 bits or two unsigned 32-bit words, low first. Arrange this in every producer of such addresses. A raw Vulkan address or Metal resource ID is insufficient. |
| `reads_sbt_offset` | The shader reads the original 24-bit per-instance shader binding table record offset. Supply the ordered offset array in the header. The encoder always writes it. |
| `ray_tracing_from_render` | Require ray tracing from render stages as well as device ray tracing support. |

1. Preserve all instance ordinals, geometry indices, primitive indices, vertex
   order and transforms. Build the corresponding Metal bottom-level structures
   with the original geometry opacity and duplicate-invocation policy. Apply
   any geometry-space vertex transform before instance traversal. Do not
   compact away inactive ordinals. A masked instance referencing a resident
   dummy bottom-level structure can preserve an inactive instance slot.
2. Fill `Instance` in the original order. Its `metal_descriptor()` encodes the
   72-byte indirect Metal instance, transposing the row-major 3-by-4 transform
   into Metal's column-major layout. Supply valid invertible transforms. The
   ray-visible instance ID is the ordinal. Metal's user ID holds the 24-bit
   custom index. The mask and the four core Vulkan instance flags retain
   their bit positions. The Metal intersection-function-table offset is zero.
   Inline queries do not dispatch hit programs. See the
   [Vulkan instance definition](https://docs.vulkan.org/refpages/latest/refpages/source/VkAccelerationStructureInstanceKHR.html)
   and [Metal indirect descriptor](https://developer.apple.com/documentation/metal/mtlindirectaccelerationstructureinstancedescriptor).
3. Build the Metal top-level structure from those indirect descriptors.
   Allocate `scene_bytes(instances.len())` bytes with at least 16-byte
   alignment and observe the device's binding alignment. Call `encode_header`
   with the final GPU address, top-level `gpuResourceID` and the same ordered
   instances. This writes the shared `PFAccelerationStructure` prefix. Bytes
   0–7 contain the resource ID, bytes 8–15 the GPU address of the offsets,
   bytes 16–63 are reserved, and byte 64 starts one little-endian u32 offset
   per instance. Re-encode after relocation or resource replacement.
4. Keep the header, offsets, top-level structure and all referenced allocations
   resident and alive through completion. Order builds, updates and writes
   before their readers. Resolve descriptor updates and any other stage
   contracts at submission. No extra vertex inputs, buffer slots outside the
   binding plan, attachments or shader tables are added by the query path.

This contract covers direct acceleration descriptors and header addresses,
static triangles and procedural AABBs. It excludes acceleration descriptor
arrays, pointer parameters to those descriptors, nested or runtime query
arrays, motion, micromaps, position fetch and standalone ray programs.
Unsupported host geometry and ray features must be declined by the host.
The shader alone cannot establish their absence.
In particular, ensure runtime flags obey the source capabilities. The
[SPIR-V ray flags](https://registry.khronos.org/SPIR-V/specs/unified1/SPIRV.html#Ray_Flags)
for skipping triangles or AABBs require `RayTraversalPrimitiveCullingKHR`.

## Traversal and results

The implementation shares the project's Metal intersection-query traversal
with DXR. It follows [Vulkan Ray Traversal](https://docs.vulkan.org/spec/latest/chapters/raytraversal.html).
Triangle candidates use the open ray interval. Opaque triangles commit
automatically. A nonopaque triangle requires confirmation. Both opaque and
nonopaque AABBs can become candidates. Their conservative search includes
the endpoints. For a stationary ray the search uses a nonzero segment that
includes the point and reports the original zero object direction. Applications
must check their own procedural geometry and respect the current hit interval.

This implementation visits triangles before boxes, carries the committed
triangle across the traversal reset and exposes separate candidate and committed
enumerants. A generated hit updates the visible state immediately. Multiple
reports for a box can shorten the interval. At the next advance, the Metal
search receives the final conservative bound for that candidate. Termination
preserves the committed result. Reinitializing a query replaces its state.

Vulkan permits traversal-order variation, conservative box candidates and
equal-distance choices. Here an initial procedural report at the upper endpoint
is accepted and a later equal procedural report keeps the current winner.
The overlapping-box test checks the first observed instance without prescribing
which one Metal visits first. Only read getters defined for the current state.
For example, after a miss the committed type is defined but its distance is
undefined. A candidate is available only after a successful advance. No
cross-device equality is claimed for unspecified order, ties or precision.

## Reproduce

From the repository root, run the portable tests with the following command.

```sh
CARGO_BUILD_JOBS=2 cargo test --locked -p dxil-metal --lib \
  --target aarch64-apple-darwin -- spirv_metal::extensions::query --test-threads=1
```

For the physical tests install the Apple Metal tools and put DXC on PATH.
Use the checked-in binaries from
[Vulkan-Samples 65d2ec56](https://github.com/KhronosGroup/Vulkan-Samples/tree/65d2ec562c5d34ab025e208b4588be102b9f86b7/shaders).
Keep those external inputs outside the repository.

```sh
export PORT_TEST_VULKAN_SAMPLES=/path/to/Vulkan-Samples/shaders
export PORT_TEST_SPIRV_VAL=/path/to/spirv-val
export CARGO_TARGET_DIR="$PWD/target" CARGO_BUILD_JOBS=2
unset PORT_SHADER_BACKEND
export PORT_SHADER_CACHE_FALLBACK=0
export MTL_DEBUG_LAYER=1 MTL_SHADER_VALIDATION=1 MTL_SHADER_VALIDATION_REPORT_TO_STDERR=1
cargo test --locked -p dxil-metal --lib --target aarch64-apple-darwin -- \
  spirv_metal::extensions::query --include-ignored --nocapture --test-threads=1
```

The physical tests validate source SPIR-V, produce macOS 26 Metal libraries
offline, then start a process with an empty home and tool path. That process
reopens the disk records by key, checks reflection and library hashes, rejects
deliberate misses, links Metal 4 pipelines with shader validation, builds real
acceleration structures and checks readbacks. Cache-only applies to shader
production. Device pipeline linking still runs on the destination.

The three original shadow vertex/fragment pairs cover misses, ignored
nonopaque candidates, shadows and analytically checked ambient occlusion.
Authored vertex and compute controls cover both address encodings, helper
calls, query arrays, barriers, transforms, culling, instance metadata, multiple
reports, rejecting the first triangle and divergent termination.
The dynamic-flags fixture declares `RayTraversalPrimitiveCullingKHR` before
validation if DXC cannot infer it from the uniform input. A separate fixture
uses that capability's implicit query declaration. The original external
modules are validated and imported byte for byte.

### Separate scalar-layout cases

Of the 592 tagged modules, five execute inline queries. The three shadow
fragments pass default Vulkan 1.3 and 1.4 validation. Two further fragments
in `mobile_nerf_rayquery` place a two-component vector at byte 12 of a
20-byte record. Both fail default validation and pass with
`--scalar-block-layout`. Keep that feature requirement explicit. A shared
vertex header with an unused acceleration declaration adds no traversal
execution. Modules that declare the capability for standalone ray pipelines
also do not add inline-query cases.

The scalar-layout test checks the default rejection and validates the original
bytes with the feature enabled. It links the original quad vertex with each
fragment and supplies both `ray_query.v1` and
[`descriptor_arrays.v1`](SPIRV_DESCRIPTOR_ARRAYS.md). Run query lowering before
the descriptor-array pass so ordinary arrays retain their original access
chains. In a single draw, two adjacent pixels hit primitive 1 in different
instances with custom indices opposite to their ordinals. The original loads
through divergent buffer pointers carry NonUniform, as do the sampled images
used with explicit LOD. The test checks packed UV interpolation, both texture
tables, and the network output against a CPU calculation. Swapping one table
changes both predictions. Masking the instances must leave the clear intact.

These are native stage and host contract tests. They establish neither a
MoltenVK bridge ABI nor full application or signed-package execution.
