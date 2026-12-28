# Live Windows Vulkan shader processing

*(MoltenVK helpers live under `tools/moltenvk/` and Windows Vulkan guest headers live under
`tests/guest-corpus/vulkan/`. The standalone Rust `vulkan-store` binary and historical `crates/`
links/`cargo` commands below are archived on `legacy-rust`.)*

> **Default native backend (`blood/packages/vulkan-*`):** Unless `PORT_VULKAN_DYLIB`
> (or a signed `vulkan-bundle` / legacy `moltenvk` bundle) is set, or
> `PORT_VULKAN_BACKEND=moltenvk` is selected explicitly, `vulkan-1.dll` now runs
> on the built-in `vulkan-metal` Metal 4 runtime with **zero MoltenVK** on both
> macOS and iOS (sharing `metal-core` with D3D12, D3D11, SM 1–3, and OpenGL,
> with no dependency on `d3d12-metal`). In native mode, SPIR-V stages and
> pipelines flow through the unified `dxil-metal` / `metal-core` cache
> (`ManifestKind::Vulkan`, `PsoRecipe::Vulkan`, `ShaderCache/`,
> `precompiled.tsv`, and `MTL4Archive`) —
> the same pipeline used by Direct3D, SM 1–3, and desktop OpenGL. Native mode
> also supports descriptor arrays/indexing (`VK_EXT_descriptor_indexing`,
> including `VK_DESCRIPTOR_BINDING_PARTIALLY_BOUND_BIT`), shader-side
> `bufferDeviceAddress`, descriptor update templates, fullscreen-shader
> `vkCmdBlitImage` (scaling/flips/format conversion/depth) and
> `vkCmdResolveImage`, occlusion/timestamp/AS-compacted-size query pools,
> placement-sparse binding (`vkQueueBindSparse`), inline ray query + BLAS/TLAS
> (`VK_KHR_ray_query` / `VK_KHR_acceleration_structure`, with GPU-side instance
> conversion including `arrayOfPointers` for `StorageModePrivate` buffers),
> YCbCr multi-planar and packed 4:2:2 sampler conversion
> (`VK_KHR_sampler_ycbcr_conversion`, `VK_IMAGE_CREATE_DISJOINT_BIT`, linear
> layouts, resolved via a cached `RGBA16Float` compute pass),
> `VK_EXT_mesh_shader` (`TaskEXT`/`MeshEXT`, lowered via `dxil-metal/vulkan-mesh/v3`
> with up to 1024 invocations per task/mesh workgroup, push constants at slot 30,
> textures/samplers, dynamic task child grids clamped to `1_048_575` total
> (`65_535` per dimension) on `Apple9+` and `1024` on `Apple7`/`Apple8`,
> 16368 B payload after 16-byte grid dims,
> and GPU-clamped `StorageModePrivate` `vkCmdDrawMeshTasksIndirectCountEXT`;
> the standalone `vulkan-mesh/v1` API remains strict), and linked multi-stage
> Vulkan pipelines (`VulkanRecipe::{Geometry, Tessellation, TessellationGeometry,
> `RayTracing}` via `NativeBindings::VulkanProgram`): geometry shaders
> (`VS + GS + FS?` with read/write `StorageBuffer` including runtime arrays and
> 32-bit atomics, sampled 2D textures/samplers including combined image samplers,
> and 2D storage images including formatless views, GPU vertex unpacking,
> non-uniform SIMD-packed expansion via `dispatchThreads`, and deterministic
> parallel prefix-scan compaction into a single submission-ordered indirect
> draw), tessellation shaders (`VS + TCS + TES + FS?` with `equal_spacing`,
> `fractional_even_spacing`, and `fractional_odd_spacing`, `triangles` / `quads`
> / `isolines` domains, `PointMode`, read/write fixed-size `StorageBuffer` with
> atomics and 2D storage images, Naga VS-to-compute lowering, dynamic
> `vkCmdSetPatchControlPointsEXT`, and fragment descriptor arrays — executed
> purely on Metal 4), combined tessellation + geometry pipelines
> (`VS + TCS + TES + GS + FS?`, executed purely on Metal 4 via
> `equal_spacing` / `fractional_even_spacing` / `fractional_odd_spacing`
> triangle/quad/isoline/point-mode GPU tessellation, a 256-wide SIMD/threadgroup
> exclusive prefix scan, a zero-stall GPU-indirect path when worst-case output
> fits the per-generation inline scratch budget, a compute `pf_tess_evaluate_cs_*`
> evaluation kernel preserving Vulkan clip-space Y, SIMD-packed `[G, F?]`
> expansion, and single-draw compaction), and `VK_KHR_ray_tracing_pipeline`
> (`vkCreateRayTracingPipelinesKHR`, `vkGetRayTracingShaderGroupHandlesKHR`,
> `vkCmdTraceRaysKHR`, and `vkCmdTraceRaysIndirectKHR` including
> `StorageModePrivate` SBTs and indirect buffers, dispatched as coherent 2D
> tiles via `dispatchThreads` / `dispatchThreadsWithIndirectBuffer`, with
> recursion depth specialized to `maxPipelineRayRecursionDepth` up to `3` on
> `Apple7`/`Apple8` and `8` on `Apple9+` via `translate_groups_with_depth`;
> standalone `ray::translate` and `ray::translate_groups` now default to
> `MAX_DEPTH = 8`, with `translate_with_depth` / `translate_groups_with_depth`
> specializing `0..=8`).
> Shared per-generation tuning lives in `metal_core::AppleGpuProfile` (covering
> `Apple7`–`Apple11+`: mesh-grid ceilings, preferred task/mesh workgroup sizes,
> SIMD-aligned 1D utility widths, geometry expansion widths, coherent 2D ray
> tiles, ray recursion cap, and inline tessellation scratch budgets), alongside
> `MTL4ComputePipelineDescriptor` static threadgroup / SIMD-width / non-ICB
> hints (`port-factory/vulkan-pso/v2`, `port-factory/vulkan-program-pso/v2`) and
> parallel atomic pipeline-statistics kernels behind a single trailing barrier. When unsealed, `pipelineStatisticsQuery` is `VK_TRUE` and
> `VK_QUERY_TYPE_PIPELINE_STATISTICS` supports all 11 core counters (`0x07FF`):
> bits 0–5 and 8–10 via exact GPU/draw-observable counters (`IA_VERTICES`,
> `IA_PRIMITIVES`, `VS_INVOCATIONS`, `GS_INVOCATIONS`, `GS_PRIMITIVES`,
> `CLIPPING_INVOCATIONS`, `TCS_PATCHES`, `TES_INVOCATIONS`, `CS_INVOCATIONS`),
> bit 6 (`CLIPPING_PRIMITIVES_BIT`) via exact GPU Sutherland-Hodgman frustum
> clipping (4 planes when depth-clamped, 6 otherwise, plus up to 8 user
> `ClipDistance` planes and up to 8 `CullDistance` planes on graphics vertex
> shaders; standalone tessellation clips directly from the single
> `pf_tess_evaluate_cs_*` vertex buffer without re-evaluating TES), bit 7
> (`FRAGMENT_SHADER_INVOCATIONS_BIT`) via lazily-compiled SIMD-reduced wait-free
> 64-bit fragment atomic counters (slot 28, excluding helper threads, counting
> discarded fragments, adding `[[early_fragment_tests]]` when no depth output,
> `discard_fragment`, or writable fragment resource is present — including
> writable geometry-fragment storage buffers/images), and mesh
> `CLIPPING_INVOCATIONS`/`CLIPPING_PRIMITIVES` via lazily-compiled `MeshStats`
> instrumentation. In sealed playback (`source_compilation_disabled()`),
> `pipelineStatisticsQuery` stays `VK_FALSE` and `vkCreateQueryPool` only allows
> the 9 uninstrumented core bits (`0x073F`); unknown bits (`>= 1 << 11`) are
> always rejected with `VK_ERROR_FEATURE_NOT_PRESENT`. Set `PORT_VULKAN_SEALED_STATS = "1"` in the game's `[knobs]` to build those
> programs into the bundle and enable the feature there as well. Remaining honest limits:
> Apple's Metal 4.1 framework still exposes only `MTL4CounterHeapType::{Invalid,
> Timestamp}` (no `MTLCommonCounterSetStatistic` — `MTLDevice.counterSets`
> contains only `GPUTimestamp`), no fixed-function `drawPatches` on
> `MTL4RenderCommandEncoder` (replaced by the object and mesh stages below, which
> also cover `isolines` and `PointMode`), and a 16384 B task payload limit
> (16368 B usable); `sparseResidencyNonResidentStrict` stays `VK_FALSE`
> (matching `dxil-metal`'s `sparse_texture_v1` non-strict contract; on Apple M3
> Ultra under MSL 4.1, live probes show same-kernel writes to unmapped
> placement-sparse `MTLBuffer` pages still forward on the adjacent word `b[1]`
> (`0x22222222` / `0x44444444`) even under `device volatile coherent(device)
> uint*` unless bracketed by `thread_scope_device` `seq_cst` fences or
> `atomic_*`, `texture2d::write` + `fence()` + `read` and
> `sparse_read().value()` forward written values on unmapped tiles even while
> `resident() == 0`, and unmapped sampled `Depth32Float` reads `(0, 0, 0, 0)`);
> `Apple7`/`Apple8` stay capped at a 1024-threadgroup mesh grid; and standalone
> `dxil-metal::vulkan_shader::program` modules still remain bounded by their
> documented subsets (e.g. `ray` max recursion depth `8` and no physical writes,
> `tessellation` fixed-size storage buffers, and `geometry` 2D non-arrayed
> textures/storage buffers without `OpArrayLength` or helper calls). The `PORT_VULKAN_SHADER_MODE` options below apply only to
> the optional external MoltenVK driver path.

The Windows `vulkan-1.dll` bridge can process the guest's own SPIR-V at
compute and graphics pipeline creation. **Leave `PORT_VULKAN_SHADER_MODE`
unset for ordinary driver passthrough.** Choose the mode before launch.
The runner accepts the registered mode in `game.toml` under `[knobs]`.
An explicit environment value takes precedence. Use `port-runner --knobs`
to inspect the selection. The mode does not change translated CPU code.
MoltenVK still provides the Vulkan device, descriptor binding, pipeline and
queue implementation, synchronization, presentation and Apple compilation.

| Mode | Compute | Graphics | If preparation is unsupported |
| --- | --- | --- | --- |
| unset, `off`, `passthrough` | driver | driver | forward as usual |
| `spirv` | optimize SPIR-V | optimize vertex and fragment SPIR-V | log and forward that original pipeline |
| `spirv-required` | same | same | reject the batch |
| `mixed-msl` | direct MSL | optimized SPIR-V vertex and direct MSL fragment | log and forward that original pipeline |
| `mixed-msl-required` | same | same | reject the batch |
| `direct-msl` | direct MSL | direct MSL for every stage | log and forward that original pipeline |
| `direct-msl-required` | same | same | reject the batch |
| `capture` | direct MSL and record | direct MSL and record | reject the batch |
| `cache-only` | exact Metal library | exact Metal libraries for every stage | reject the batch |

An unknown mode fails closed. Each pipeline call checks the shared compiler
policy. Explicit or automatically selected cache-only shader backends, sealed
bundles, thread-local cache-only and archive-only sections, and iOS disable
live processing. The same compatibility or required policy applies. Ordinary
driver passthrough may still compile shaders inside MoltenVK. Vulkan
`cache-only` remains available when live source processing is disabled.
Selecting a Direct3D backend alone does not select Vulkan replay.

For example, with `PORT_VULKAN_DYLIB` pointing to the driver, launch a
Windows Vulkan executable with either policy below.

```sh
PORT_VULKAN_SHADER_MODE=spirv-required RUST_LOG=vulkan=info \
  ./out/port-runner --pe /path/to/application.exe
MVK_CONFIG_USE_METAL_ARGUMENT_BUFFERS=0 PORT_VULKAN_SHADER_MODE=mixed-msl \
  ./out/port-runner -v --pe /path/to/application.exe
```

Set `RUST_LOG=vulkan=info` for `PORT_VK_SHADER` records. A `submitted` record
identifies a stage, guest module, layout, entry, input and output digests,
rewrite count, returned pipeline handle and batch result. Check the handle
and result before counting a success. MSL also reports the emitted entry,
group dimensions and shared compiler passes. `passthrough` and `rejected`
include reasons. Incompatible preparation in required mode returns
`VK_ERROR_UNKNOWN` (-13) and clears **all** batch outputs. A driver failure
creating a temporary module propagates even in compatibility mode.


## Geometry and tessellation inside the render pass

`vulkan-metal` runs `VS + GS + FS` and `VS + TCS + TES + FS?` draws as Metal 4 mesh
pipelines (`PORT_VULKAN_MESH_STAGES`, default on). They stay in the application's render
encoder, so a draw causes no tile store/load and uses no scratch buffer between stages.

| Pipeline | Object function | Mesh function |
|---|---|---|
| Geometry | none | One threadgroup per invocation: pulls and shades its vertices, runs GS, emits the mesh |
| Tessellation | One threadgroup per patch: VS, TCS, primitive count | Subdivides its share of the patch, runs TES once per shared vertex |

Vertex pulling and subdivision are the same MSL as in the compute kernels
(`dxil-metal/src/vulkan_shader/shared_msl.rs`), and `gpu_*_mesh_matches_compute` requires
identical images from both. The functions are extra exports of the existing program
artifacts, so sealed bundles carry them without new recipe entries.

A draw uses the compute pre-pass instead when it is inside a pipeline-statistics query,
discards all rasterization, combines tessellation with geometry, declares more output than
Metal's 32 KiB mesh or 16 KiB payload limit, or would need more than 64 mesh commands
(65,535 threadgroups each on Apple9+, 1,024 before).

## Texel buffers, float controls and minimum LOD

* `vkCreateBufferView` supports uniform and storage texel buffers. Naga has no
  `Dim = Buffer`, so `spirv_metal/vulkan_prepass.rs` imports them as 1D images and restores
  `metal::texture_buffer` in the emitted source. A module that also uses real 1D images is
  rejected. `RGB8/16/32` formats are uniform only and need Apple10+.
* `VK_KHR_shader_float_controls` reports the modes Metal provides. `RoundingModeRTZ 16` and
  `FPRoundingMode RTZ` compile that shader with MSL 4.1's `-fmetal-rtz-fp-conversion`. Other
  requested modes fail pipeline creation.
* `VK_EXT_image_view_min_lod` is listed only on Apple10+. Earlier GPUs accept the Metal
  property and ignore it.

## What stays with the driver

Static PE imports, `vkGetInstanceProcAddr` and `vkGetDeviceProcAddr` reach the
same Win64 wrappers. Dynamic lookups still require a real driver proc.
The tracked DLL exports include `vkCreateComputePipelines`, `vkCreateGraphicsPipelines`,
`vkDestroyPipeline` and the create/destroy pairs for `DescriptorSetLayout`,
`PipelineLayout` and `RenderPass`. Both shader module exports already existed.
The guest always gets the original driver shader module. The opt-in bridge
copies module words while they are valid, tracks handles per device, declines
ambiguous handles and snapshots set layouts when building a pipeline layout.
The guest can free the source and destroy set layouts at the normal times.

Only temporary copies of pipeline create infos refer to translated modules.
The bridge submits the original batch order once, keeping the Vulkan pipeline
cache, derivative indices, feedback pointers, allocator sanitization and output
positions. Whole direct programs bake specialization into each temporary
stage and clear its map in the driver's copy. Driver errors and partial pipeline handles
pass through. There is no retry after submission. Temporary modules are
destroyed on return, including failure paths. All public handles, bindings,
commands, barriers, fences and queue execution remain Vulkan objects and
operations. See the [Vulkan pipeline creation rules](https://docs.vulkan.org/spec/latest/chapters/pipelines.html).

Processing is synchronous. A changed shader can give the driver a different
cache key. Direct MSL bypasses MoltenVK's SPIRV-Cross shader-library cache.
The required modes cover the two intercepted pipeline creation APIs.
Cache-only also restricts entry points outside this path. No speedup is
assumed.

## Independent SPIR-V pass

[`dxil_metal::vulkan_shader::optimize_spirv(words, stage, entry)`](../crates/dxil-metal/src/vulkan_shader.rs)
checks framing and entry identity and assumes Vulkan-valid input. It keeps the
module's entries, IDs, interfaces, decorations, specialization, externally
visible memory operations and synchronization. It folds exact undecorated
scalar unsigned 32-bit arithmetic, replaces eligible power-of-two multiply,
divide and remainder, and reuses repeated simple function-local loads in one
block. Possible pointer escape, memory operands or even ambiguous literal
references exclude the local. See the [SPIR-V instruction rules](https://registry.khronos.org/SPIR-V/specs/unified1/SPIRV.html).

`OptimizedSpirv.rewrites == 0` is an inspected, byte-identical module. The
bridge then keeps the original module. It handles ordinary compute, vertex
and vertex/fragment stages, including a sole maintenance5 inline module on
the SPIR-V route. Unknown chains, non-SPIR-V input, modules over 64 MiB,
pipeline libraries, binaries, identifiers, disable-optimization and
fail-on-compile-required flags are examples that trigger the selected policy.
Feedback and dynamic rendering chains are retained. The pass can leave
instructions outside Naga's subset intact.

## Whole direct programs

Use `direct-msl-required` to require a project-generated Metal function for
**every** stage of a supported compute or graphics pipeline. Use `direct-msl`
to allow per-pipeline passthrough when preparation cannot prove the interface.
Capture and replay use the same admission checks as the required mode.

Stock MoltenVK 1.4 can take a private source or library envelope for ordinary
compute. It lacks the metadata needed by direct graphics, argument buffers
and implicit size tables. In particular, [graphics pipeline creation](https://github.com/KhronosGroup/MoltenVK/blob/v1.4.0/MoltenVK/MoltenVK/GPUObjects/MVKPipeline.mm#L947-L986)
reads vertex SPIR-V even when the module already contains a Metal library.
Stock direct graphics therefore fails admission. As a control,
[`store::metadata_graphics`](../crates/port-loader/tests/vulkan/store.rs)
submits the compiled modules directly to stock 1.4.0. The driver accepted
module creation, then failed to reflect the vertex outputs because it had
no SPIR-V for that library.

### Optional driver for macOS arm64

The [build script](../tools/moltenvk/build.sh) fetches
hash-pinned upstream 1.4.0 sources and dependencies into a fresh private
directory, applies the [metadata patch](../tools/moltenvk/metadata-v1.patch)
and builds the normal MoltenVK dylib with Xcode. It gives the modified
sources a distinct pipeline cache UUID. It installs nothing. Keep build
inputs, logs and captures outside source control. Use the resulting library
explicitly in an individual launch. Preserve the upstream licenses and
notices from the fetched sources when distributing a build.

```sh
tools/moltenvk/build.sh "$PWD/out/mvk-direct"
export PORT_VULKAN_DYLIB="$PWD/out/mvk-direct/libMoltenVK.dylib"
CARGO_BUILD_JOBS=2 cargo build --locked -p port-loader --bin port-runner --target aarch64-apple-darwin
PORT_VULKAN_SHADER_MODE=direct-msl-required RUST_LOG=vulkan=info \
  target/aarch64-apple-darwin/debug/port-runner --pe /path/to/application.exe
```

The driver remains upstream MoltenVK with an explicit host extension. The
bridge checks the owners of the loaded entry points, the exact driver version,
the configuration captured at instance creation and the current configuration.
It never sets a global driver option. The optional C symbol
`portSetShaderMetadataMVK1` copies metadata onto each temporary direct module
before submission. Guest proc lookups never expose this symbol. Original
vertex SPIR-V and the Vulkan entry name remain available for reflection.
The driver selects the separate emitted function name in the supplied source
or library. It checks the requested slots against its actual pipeline
configuration and records stage usage for descriptor binding and residency.
Compute sets the effective dimensions through `vkSetWorkgroupSizeMVK`.

### Inputs and limits

[`compile_program`](../crates/dxil-metal/src/vulkan_shader/direct.rs) accepts
a handle-free [ProgramRequest](../crates/dxil-metal/src/vulkan_shader/request.rs).
Supply Vulkan-valid input. Include the original words, selected entries,
32-bit specialization payloads, all set layouts (even empty sets and unused
bindings), push ranges and the graphics interface. The live bridge snapshots
these from the caller. It keeps Vulkan pipeline state and the guest handles
with MoltenVK. Offline code can call the same compiler without a device.

- A graphics request contains a rasterizing vertex and an optional fragment,
  in submission order. The bridge reads classic render passes, render pass 2
  or dynamic rendering. It checks vertex formats, streams, sample count,
  color outputs and varying locations and types. The Metal stages share
  location annotations. Fragment inputs specify interpolation. The vertex
  transform uses the driver's actual `shaderConversionFlipVertexY` setting.
  Ordinary per-vertex and per-instance attributes remain Metal stage inputs.
  MoltenVK maps stream binding B to buffer 30 minus B and handles vertex
  fetch. The compiler reserves the same upper range, including sparse
  bindings. For different vector widths the generated input matches the
  physical attribute. Code after fetch drops surplus components and supplies
  the [Vulkan defaults](https://docs.vulkan.org/spec/latest/chapters/fxvertex.html)
  for missing components. This path requires a declared stream, a supported
  format and matching 32-bit shader numeric class. It declines translated
  attributes that cross a nonzero stride. See [Vulkan vertex fetch](https://docs.vulkan.org/spec/latest/chapters/fxvertex.html),
  [stage interfaces](https://docs.vulkan.org/spec/latest/chapters/interfaces.html)
  and [MoltenVK vertex input setup](https://github.com/KhronosGroup/MoltenVK/blob/v1.4.0/MoltenVK/MoltenVK/GPUObjects/MVKPipeline.mm).
- MoltenVK retains raster state such as culling, front face, depth tests and
  blending. Ordinary dynamic state and selected dynamic tests, enables and
  front-face/cull controls can vary without changing generated code. Dynamic
  topology, discard, vertex input and masked-off samples are outside this
  contract. The store identifies shader programs and their interfaces.
  Multiple Vulkan pipelines with different fixed state can use one program.
- Discrete descriptors use separate buffer, texture and sampler indices.
  Push constants take slot zero for a stage with a push range. Stage-visible
  descriptors consume slots in set and binding order. Supported resources
  include scalar uniform and storage buffers, dynamic offsets, ordinary
  sampled and storage images, separate samplers and combined image samplers.
  Active descriptor arrays and immutable samplers need additional handling.
- The optional driver also handles tier-2 argument buffers. Each set uses
  its own buffer index. The Metal structure preserves the driver's sorted
  resource IDs and intervening fields, including those visible only to
  another stage. A combined binding uses both a texture ID and a sampler ID.
  A set with buffers reserves ID zero for a pointer to its byte ranges.
  With descriptor sets, push data uses slot eight. A layout with no sets
  still uses slot zero for push data. It retains the device's argument
  buffer mode in the metadata. The driver verifies the optional dynamic offset
  table and the index of each used dynamic descriptor. See the upstream
  [set layout](https://github.com/KhronosGroup/MoltenVK/blob/v1.4.0/MoltenVK/MoltenVK/GPUObjects/MVKDescriptorSet.mm)
  and [descriptor encoding](https://github.com/KhronosGroup/MoltenVK/blob/v1.4.0/MoltenVK/MoltenVK/GPUObjects/MVKDescriptor.mm).
- Runtime array lengths come from the bound descriptor range. The adapter
  counts complete strides after the member offset, including zero. See the
  [SPIR-V instruction](https://registry.khronos.org/SPIR-V/specs/unified1/SPIRV.html#OpArrayLength)
  and [the calculation in the pinned SPIRV-Cross reference](https://github.com/KhronosGroup/SPIRV-Cross/blob/0a88b2d5c08708d45692b7096a0a84e7bfae366c/spirv_msl.cpp#L10187-L10196).
  Discrete shaders use the implicit table indexed by Metal buffer slot. Argument
  shaders read each set's own table. The patch keeps logical
  [`VK_WHOLE_SIZE` relative to the Vulkan buffer](https://docs.vulkan.org/refpages/latest/refpages/source/VkDescriptorBufferInfo.html)
  when it occupies a memory suballocation. It refreshes the implicit table
  and resource usage when a pipeline starts using an already bound set.
  These two driver fixes apply to ordinary conversion on that build too.
  A dynamic descriptor covering the remaining buffer must have a
  [zero dynamic offset](https://docs.vulkan.org/refpages/latest/refpages/source/vkCmdBindDescriptorSets.html).
- Scalar specialization selects code, array extents and workgroup dimensions.
  The bridge requires four-byte map entries. It declines unsupported payloads.
  Statically sized workgroup storage stays in the Metal kernel. No implicit
  initialization is added. Explicit SPIR-V workgroup initializers need a
  separate implementation. Reads of unspecified source values have no
  portable expected result.
- This interface assumes ordinary in-range accesses. For layouts with
  descriptor sets, the bridge rejects enabled robust buffer or image access
  and unrecognized device feature chains. It also declines unproved pipeline
  and resource layouts, multiview and input subpasses. The ordinary
  adapter declines extension-specific emission contracts. A separate native
  backend or an offline library for an advanced stage does not establish a
  compatible MoltenVK layout. Check diagnostics for the specific request.

### Offline capture and replay

See the [Vulkan store guide](VULKAN_STORE.md) for inventory checks and
failure controls. Use `PORT_VULKAN_SHADER_STORE` with `capture` or
`cache-only`. Capture saves original inputs and records a linked batch only
after driver success with all handles present. A recording failure is
logged and leaves successful guest handles intact. Use the
[store tool](../crates/dxil-metal/src/bin/vulkan-store.rs)
to build the linked programs for an explicit deployment target. Keep the
same driver ABI, descriptor configuration and Y convention for replay.

```sh
export RUST_LOG=vulkan=info
runner=target/aarch64-apple-darwin/debug/port-runner
PORT_VULKAN_SHADER_MODE=capture PORT_VULKAN_SHADER_STORE="$PWD/out/capture" \
  "$runner" --pe /path/to/application.exe
cargo build --locked -p dxil-metal --bin vulkan-store --target aarch64-apple-darwin
store=target/aarch64-apple-darwin/debug/vulkan-store
"$store" build out/capture out/libraries --target macos-26.0
PORT_SHADER_TARGET=macos-26.0 PORT_VULKAN_SHADER_MODE=cache-only PORT_VULKAN_SHADER_STORE="$PWD/out/libraries" \
  "$runner" --pe /path/to/application.exe
"$store" verify out/libraries --target macos-26.0 --capture out/capture --links /path/to/port-runner.log
"$store" reproduce out/libraries out/capture
```

Replay submits only exact compiled group hits, including the true byte
length of each Metal library without alignment padding. It rejects raw
guest MSL and library envelopes, nonempty Vulkan pipeline cache imports
(which [can compile serialized MSL](https://github.com/KhronosGroup/MoltenVK/blob/v1.4.0/MoltenVK/MoltenVK/GPUObjects/MVKPipeline.mm#L2629-L2685))
and alternate shader creation routes. It does not run the translation
frontend or Apple build tools on a miss. This guarantee covers the guest
programs. Ordinary MoltenVK can compile its own command utilities during
device setup. Driver pipeline creation, device code generation, package
signing and final application readback are separate checks. The final
`reproduce` command belongs on the build host. It recompiles from the
capture and checks the inventory and library bytes.

### Reproduce direct Windows readbacks

Use the optional driver above, Zig, Xcode with the Metal tools, SPIRV-Tools
and the original [Khronos Vulkan-Samples shaders at 65d2ec56](https://github.com/KhronosGroup/Vulkan-Samples/tree/65d2ec562c5d34ab025e208b4588be102b9f86b7/shaders).
The [test](../crates/port-loader/tests/vulkan/direct.rs) pins the external
input hashes, generates the authored controls and builds a
[Win64 guest](../tests/guest-corpus/vulkan/direct.h) at test time.
Set the optional output directory to retain binaries, captures, inventories,
driver dumps and combined logs. Omit it for temporary storage.

```sh
export CARGO_BUILD_JOBS=2 PORT_TEST_MOLTENVK=1
export PORT_VULKAN_DYLIB="$PWD/out/mvk-direct/libMoltenVK.dylib"
export PORT_TEST_VULKAN_SAMPLES=/path/to/Vulkan-Samples/shaders
export PORT_TEST_SPIRV_VAL=/path/to/spirv-val
export PORT_TEST_VULKAN_STORE_OUT="$PWD/out/vk-readbacks"
export MTL_DEBUG_LAYER=1 MTL_SHADER_VALIDATION=1 MTL_SHADER_VALIDATION_REPORT_TO_STDERR=1
cargo test --locked -p dxil-metal --lib --target aarch64-apple-darwin -- vulkan_shader --test-threads=1 --nocapture
cargo test --locked -p win32-rt --lib --target aarch64-apple-darwin -- misc::vulkan_1 --test-threads=1
cargo test --locked -p port-loader --test vulkan_e2e --target aarch64-apple-darwin -- external_whole_programs --test-threads=1 --nocapture
```

With an ordinary metadata driver, the test runs the same PE through
MoltenVK's SPIRV-Cross conversion, required direct source, capture and
strict replay. It rebuilds each capture for macOS 26 offline, starts a new
process with unavailable build tools for replay and checks linked group
receipts. It compares MoltenVK's device counters with a separate startup
process, checks for unexpected conversions and inspects Metal validation
diagnostics. Set `PORT_TEST_VULKAN_REPLAY_DYLIB` to an ABI-compatible
sealed driver to require zero startup and replay source compilations.
Keep the ordinary metadata build for the reference and capture processes.

- Each draw reads a 32 by 32 RGBA8 target. The triangle, ImGui and
  separate-image/sampler pairs use the original vertex and fragment modules.
  They cover sparse vertex streams, instance fetch, normalized color,
  matrices in push and uniform data, combined and separate sampling, and
  both render pass creation APIs. An authored draw uses Vulkan dynamic
  rendering, two outputs, dynamic culling and front face, runtime buffer
  lengths in both stages, unequal clip W and flat, perspective and
  screen-linear interpolation. All five images are compared byte for byte
  against the reference, including the diagonal excluded from the CPU
  triangle coverage check. Analytic channel checks allow one quantization
  step where rounding can differ.
- The original N-body integration kernel checks all 768 bytes against the
  CPU. For the original force kernel the guest specializes five constants
  and uses two complete four-lane groups and a four-element tile. Every lane
  participates in both barriers. It checks positions and guards exactly and
  all 32 velocity components within `1e-5`. Partial groups and mismatched
  tile widths have no credit from that test.
- Additional controls check four specialized compute pipelines, five
  descriptor ranges (including zero complete elements and partial padding),
  workgroup communication, a switch to a kernel that first needs sizes
  without rebinding, and two dispatches with different dynamic offsets and
  a storage image. The last check compares an entire 8192-byte allocation.
  The test runs discrete and tier-2 bindings, both Y settings and both heap
  allocation strategies. A changed orientation must miss the previous
  inventory and clear the output. Disabled optimization must fail
  preparation in the required modes.
- Pointing the same test at a reviewed **stock** driver exercises the
  independent reference, required graphics rejection and compatibility
  fallback. That control starts a new encoder and rebinds descriptors
  between the two length-test pipelines. Stock 1.4.0 can miss the newly
  needed size table otherwise. This run gives no direct graphics credit.

The two descriptor checks isolate different driver problems. To reproduce
the range check, retain the stock test PE and run it again in `off` mode
with `MVK_CONFIG_USE_METAL_ARGUMENT_BUFFERS=0`,
`MVK_CONFIG_SHADER_CONVERSION_FLIP_VERTEX_Y=1` and
`MVK_CONFIG_USE_MTLHEAP=0`. The last range starts 256 bytes into a
368-byte Vulkan buffer. The 16-byte prefix leaves six complete 16-byte
elements. With a nonzero allocation placement the stock 1.4.0 control
reported two. The optional build reported six. The metadata test PE
additionally keeps the set bound across a compatible pipeline switch.
Before the resource refresh fix, Metal API validation caught the missing
implicit size table at that switch. Both checks exercise the original
driver conversion path as well as the project compiler on the corrected
build.

### Measured direct coverage

The Win64 `direct::external_whole_programs` test ran on an Apple M3 Ultra
with macOS 27.3, Xcode 27.3, Zig 0.16.0 and Metal API and GPU validation
enabled. Its external inputs were **eight unmodified stages** from the
pinned Khronos tree. They are the three graphics pairs and both N-body
kernels above. The remaining
checks use authored inputs. These are individual pipeline workloads. A
run of the sample applications or a different stage family needs its own
evidence.

For each descriptor configuration, the guest captured 11 successful
batches containing 13 programs. Four were graphics pairs and nine were
compute pipelines, for 17 stages in all. Each macOS 26 store contained 17
distinct Metal libraries. Replay linked every group. Independent rebuilds
matched the inventories and library bytes. All five RGBA8 images matched
the conversion reference byte for byte. The buffer and image dispatch
checks passed too. Changing Y orientation changed the reference images.
Direct source matched the new images in both configurations. Strict
replay of the earlier inventory rejected the first draw.

The successful direct runs had no Metal API or GPU validation errors.
The source frontend logged unhandled
[`RelaxedPrecision`](https://registry.khronos.org/SPIR-V/specs/unified1/SPIRV.html#RelaxedPrecision)
decorations. They permit reduced precision. Matching these inputs makes
no claim that every permitted precision choice yields identical bytes.

The table gives per-process MoltenVK counters with either discrete
descriptors or tier-2 argument buffers. It includes driver startup work.

| Successful run | SPIR-V conversions | MSL compilations | Library loads | Metal pipeline compilations |
| --- | ---: | ---: | ---: | ---: |
| Required direct source | 0 | 18 | 0 | 13 |
| Capture | 0 | 18 | 0 | 13 |
| Replay with the metadata driver | 0 | 1 | 17 | 13 |
| Replay with the sealed utility build | 0 | 0 | 18 | 13 |

A device-only PE accounted for one source compilation with the ordinary
driver and one library load with the sealed build. The stock control
rejected required graphics and matched the reference in compatibility
mode with graphics passthrough. Only the whole direct runs count as direct
graphics. Application packaging, distribution signing and hardware-specific
Metal archives have separate verification requirements.

## Existing mixed MSL modes

Use the **direct dylib** for MoltenVK 1.4.0, 1.4.1 or 1.4.2. The bridge checks
version and symbol ownership. The list is exact. For a new release, check
the [configuration prefix](https://github.com/KhronosGroup/MoltenVK/blob/v1.4.1/MoltenVK/MoltenVK/API/mvk_private_api.h#L205-L243),
the [per-stage slot allocation](https://github.com/KhronosGroup/MoltenVK/blob/v1.4.1/MoltenVK/MoltenVK/GPUObjects/MVKPipeline.mm#L346-L396)
and the direct module path, then run the Windows tests with that dylib.
Upstream documents the [source envelope](https://github.com/KhronosGroup/MoltenVK/blob/v1.4.0/MoltenVK/MoltenVK/API/mvk_private_api.h#L408-L451)
in its private API and explicitly labels direct MSL loading **unsupported**.
The [direct library path](https://github.com/KhronosGroup/MoltenVK/blob/v1.4.0/MoltenVK/MoltenVK/GPUObjects/MVKShaderModule.mm#L398-L418)
lacks normal conversion metadata. Mixed mode works without the optional patch.

[`compile_moltenvk_msl(words, stage, entry, &MoltenVkLayout, specialization)`](../crates/dxil-metal/src/vulkan_shader/msl.rs)
takes the complete stage-visible discrete buffer layout, push byte count and
pairs of Vulkan constant ID and 32-bit payload. The layout is
`MoltenVkLayout { buffers: Vec<Buffer>, push_bytes: u32 }`. Each
`Buffer { set, binding, kind }` has a `BufferKind::Storage` or
`BufferKind::Uniform` kind. The SPIR-V and mixed-mode functions accept `&[u32]`,
`ShaderStage` and `&str` for the first three arguments. The MSL function
also takes `&MoltenVkLayout` and `&[(u32, u32)]`. Both return a `Result`
with `Failure::Invalid`, `Failure::Unsupported` or `Failure::Compiler` errors.

The MSL route freezes scalar values in a private copy, runs the shared
[`spirv_metal` checked cleanup and optimizing translator](../crates/dxil-metal/SPIRV_METAL.md)
and checks the byte layout, stage interface and emitted binding plan.
`MoltenVkMsl` contains word-padded
NUL-terminated MSL source with the driver header, actual Metal entry,
optional workgroup shape and pass counts. It targets MSL 3.1 source.
MoltenVK controls the actual Metal compiler settings.

- Compute needs a literal nonzero local size. The bridge sets it on each
  temporary module via [`vkSetWorkgroupSizeMVK`](https://github.com/KhronosGroup/MoltenVK/blob/v1.4.0/MoltenVK/MoltenVK/API/mvk_deprecated_api.h#L254-L271).
- A direct fragment has no inputs and one float4 color at location zero.
  It requires an ordinary single-sample color pass or equivalent dynamic
  rendering, with RGBA8 or BGRA8 linear/sRGB or RGBA16F. The reviewed drivers
  accept a direct vertex module and then fail pipeline creation with -3
  during [vertex SPIR-V output reflection](https://github.com/KhronosGroup/MoltenVK/blob/v1.4.2/MoltenVK/MoltenVK/GPUObjects/MVKPipeline.mm#L1176-L1188).
  Mixed mode explicitly retains SPIR-V for the vertex.
- For layouts with descriptor sets, set
  `MVK_CONFIG_USE_METAL_ARGUMENT_BUFFERS=0` **before process startup**.
  This changes the driver's binding strategy process-wide. The bridge never
  changes it automatically. It requires confirmed discrete bindings at
  instance creation and use, declines possible layer overrides and refuses
  robust buffer access or unrecognized device feature chains. Empty layouts
  need no switch. Following [MoltenVK's layout order](https://github.com/KhronosGroup/MoltenVK/blob/v1.4.0/MoltenVK/MoltenVK/GPUObjects/MVKPipeline.mm#L149-L208),
  stage-visible push constants start at byte zero in slot zero. All visible
  buffers follow in set and [binding order](https://github.com/KhronosGroup/MoltenVK/blob/v1.4.0/MoltenVK/MoltenVK/GPUObjects/MVKDescriptorSet.mm#L385-L412),
  including unused layout entries. Without push constants buffers start at zero.
- The allow-list covers one entry, basic integer operations, simple control
  flow and selected compute built-ins. Blocks must contain tightly packed
  32-bit scalars or fixed arrays of them. Single uniform buffers are eligible
  in either stage and single storage buffers in compute. Use ordinary in-bounds
  accesses. Textures, runtime arrays, descriptor arrays, dynamic descriptors,
  auxiliary size buffers, inter-stage varyings, atomics, barriers, volatile
  memory, specialized workgroup sizes and unknown semantics are outside this
  direct path. The bridge rejects workgroup storage and any nonempty
  `BindingPlan.threadgroup_memory`. Each entry would require
  `setThreadgroupMemoryLength` on an encoder that MoltenVK owns.
  Scalar specialization accepts 32-bit integers and ordinary f32
  values. It declines non-normal f32 payloads other than positive zero, and
  bitcasts in modules declaring float types. Use SPIR-V mode for broader
  Vulkan workloads.

## Reproduce the original mixed and SPIR-V checks

On an Apple Silicon Mac use Zig, one reviewed direct dylib and optionally
`spirv-val`. The environment gate on the Windows tests skips when Zig or
MoltenVK is missing. Check the printed guest markers. Run GPU tests serially.

```sh
export CARGO_BUILD_JOBS=2 CARGO_TARGET_DIR="$PWD/target" MTL_DEBUG_LAYER=1
export PORT_TEST_MOLTENVK=1 PORT_VULKAN_DYLIB=/path/to/libMoltenVK.dylib
export PORT_TEST_SPIRV_VAL=spirv-val  # omit if unavailable
export PORT_AOT_DIR="$CARGO_TARGET_DIR/vulkan-test/aot" TRANSLATOR_HOME="$CARGO_TARGET_DIR/vulkan-test/drive"
export PORT_SHADER_CACHE="$CARGO_TARGET_DIR/vulkan-test/cache" PORT_SHADER_CACHE_FALLBACK=0
mkdir -p "$PORT_AOT_DIR" "$TRANSLATOR_HOME" "$PORT_SHADER_CACHE"
cargo test -p dxil-metal --lib --target aarch64-apple-darwin -- vulkan_shader --test-threads=1 --nocapture
cargo test -p win32-rt --lib --target aarch64-apple-darwin -- misc::vulkan_1 --test-threads=1
cargo test -p port-loader --test vulkan_e2e --target aarch64-apple-darwin -- --test-threads=1 --nocapture
```

The [Windows x86-64 guest](../crates/port-loader/tests/vulkan_e2e.rs) uses
static imports and both proc lookups. It selects required SPIR-V through a
temporary manifest and exercises the other modes through the environment.
It checks complete pre/post-resize frame
hashes against passthrough and compares all 192 words after each of four
[compute dispatches](../tests/guest-corpus/vulkan/compute.h) with a CPU
reference. The test reads the driver's actual SPIR-V dumps, exercises two
layouts and specialization variants, and checks argument-buffer, disabled
optimization, cache-only and direct vertex failure cases. The final vertex
probe intentionally elicits a MoltenVK error and then draws normally. On an
unreviewed version the test checks rejection and passthrough, explicitly
reports the absence of direct MSL execution and omits that probe.

### External inputs

For reproducible third-party inputs, point `PORT_TEST_VULKAN_SAMPLES` at the
`shaders` directory from [Khronos Vulkan-Samples at 65d2ec56](https://github.com/KhronosGroup/Vulkan-Samples/tree/65d2ec562c5d34ab025e208b4588be102b9f86b7/shaders).
Use the checked-in binaries from that revision. They stay outside this
repository. Run the following with [SPIRV-Tools v2026.5](https://github.com/KhronosGroup/SPIRV-Tools/releases/tag/v2026.5).

```sh
export PORT_TEST_VULKAN_SAMPLES=/path/to/Vulkan-Samples/shaders
cargo test -p dxil-metal --lib --target aarch64-apple-darwin -- validate_external_vulkan_samples --test-threads=1 --nocapture
cargo test -p port-loader --test vulkan_e2e --target aarch64-apple-darwin -- external_samples --test-threads=1 --nocapture
```

Under the validator's Vulkan 1.3 defaults, 513 of 520 vertex, fragment and
compute files validated before processing. Seven were excluded. All 92 changed
outputs validated after 263 rewrites. The other 421 were byte-identical.
This corpus check covers binary validity only.

The second command runs **two** of those external modules on the GPU through
the same Windows executable. It checks their identities before dispatch.

- The [particle integration kernel](https://github.com/KhronosGroup/Vulkan-Samples/blob/65d2ec562c5d34ab025e208b4588be102b9f86b7/shaders/compute_nbody/glsl/particle_integrate.comp)
  uses a runtime storage array, uniform buffer and specialized local X size.
  The guest requests four lanes and four groups via the instance proc lookup.
  It checks all 768 mapped bytes against a CPU update of 16 particles. The
  harness also requires the two local-load rewrites in the driver's SPIR-V
  input. Mixed compatibility must log passthrough and execute the original.
  Mixed required must reject that pipeline and clear its output.
- The [constant-color fragment](https://github.com/KhronosGroup/Vulkan-Samples/blob/65d2ec562c5d34ab025e208b4588be102b9f86b7/shaders/extended_dynamic_state2/glsl/tess.frag)
  is paired with the fixture's vertex stage. The harness compares both full
  frame hashes with ordinary passthrough and checks the fragment submission
  digest and driver dumps in direct mode. This exercises the fragment alone,
  without the sample application's tessellation pipeline.

### Earlier mixed and SPIR-V hardware evidence

The following runs used an Apple M3 Ultra, macOS 27.3 (26C5047e), Zig 0.16
and Metal API validation. Each run loaded the dylib directly. The hash
prefixes identify the tested builds. Runtime checks use the reported version,
symbol ownership and configuration.

| MoltenVK | Dylib SHA-256 prefix | Windows guest result |
| --- | --- | --- |
| 1.4.0 | `404f73f075b9` | All four tests, including direct compute and fragment |
| [1.4.1](https://github.com/KhronosGroup/MoltenVK/releases/tag/v1.4.1) | `d3ee87b2d98c` | Same |
| [1.4.2](https://github.com/KhronosGroup/MoltenVK/releases/tag/v1.4.2) | `aef00b13bcc8` | Same |
| [1.3.0](https://github.com/KhronosGroup/MoltenVK/releases/tag/v1.3.0) | `aa6c1c237782` | Shader and sample tests only. Optimized SPIR-V ran. Mixed mode logged passthrough or rejected the batch according to policy. No direct MSL was submitted. |

On the three reviewed builds, required mixed mode produced only the vertex
SPIR-V dump for the authored workload. The fragment submission reported one
removed Nop and one removed dead instruction. All four compute readbacks
matched. Pre/post-resize hashes matched ordinary passthrough
(`0cb7f4c2e8f2b575`, `f7aaa5dccccc0b25`). The external fragment produced
`f37dfd599de8dab1` and `b0aa15ea41f91f25`. Hashes are observations on this
host. Tests compare against a local passthrough run.

These checks cover the named inputs, drivers and GPU. They give no game
coverage or performance estimate. iOS and Intel macOS checks cover compilation
only.
