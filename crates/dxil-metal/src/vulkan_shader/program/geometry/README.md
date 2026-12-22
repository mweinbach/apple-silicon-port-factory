# Vulkan geometry programs on Metal 4

`vulkan_shader::program::geometry` compiles original SPIR-V to MSL for a
separate Metal host. The caller assembles primitives and supplies the final
shader inputs. The stock MoltenVK bridge cannot dispatch this interface.
The backend makes no change to Vulkan device features or runtime policy.

## Accepted programs

Pass stages in pipeline order to `geometry::translate`. Each module must
already have passed validation for the intended Vulkan environment. Supply
host-order words, the exact model and entry name, and optional per-stage
`(SpecId, u32 bits)` overrides. The supported subset has one entry and one
void body per module. Numeric 32-bit scalar specializations are baked,
including defaults. There are no Metal function constants.

| Sources | Metal pipeline states | Input supplied by the caller |
| --- | --- | --- |
| G | Expansion kernel | Assembled post-vertex fields |
| V, G | Expansion kernel including V | Assembled vertex attributes |
| G, F | Expansion and render | Assembled post-vertex fields |
| V, G, F | Expansion including V and a render pipeline | Assembled vertex attributes |

V, G and F denote the original vertex, geometry and fragment bodies. The
kernel runs G once per input primitive and invocation. When present, V is
pure and can be evaluated again for a shared vertex. Adding F exports a
vertex function that fetches the expanded stream and the translated
fragment function. Without F the stream is the result, and the host refuses
a raster draw.

V, G, F programs also export a mesh function (`Interface::mesh`) when every
vertex input is a location, `VertexIndex` or `InstanceIndex`. It runs one
invocation per threadgroup, pulls its vertices from the constants at
`MESH_DRAW_SLOT` (`GeometryMeshDraw` in `mesh.metal`) and feeds the same fragment
function, so no pass precedes the render pass. `translate_compute` omits it for
outputs that exceed Metal's mesh limits.

The importer checks the execution modes, instruction subset, type and
pointer identities, storage, declarations and entry. It preserves logical
decorations separately and imports a library function through the existing
Naga SPIR-V reader and validator. Two distinct private stores mark the
ordered emit and cut operations. The MSL writer consumes them directly,
materializing loads at their original evaluation points. No input filename,
shader source text or debug name participates in lowering.

- Inputs may be points, lines, triangles, or lines or triangles with
  adjacency. The outer geometry input array has the corresponding 1, 2,
  3, 4 or 6 vertices. Location matching checks scalar type, width, and the
  remaining array and structure shape. The fragment input selects flat,
  center perspective or center linear interpolation.
  [Vulkan stage interfaces](https://docs.vulkan.org/spec/latest/chapters/interfaces.html)
- Each [OpEmitVertex](https://registry.khronos.org/SPIR-V/specs/unified1/SPIRV.html#OpEmitVertex)
  snapshots the current fields and invalidates output writes. The next emit
  needs fresh writes on every reaching path. A cut keeps the current values
  and starts a new strip. Returning ends the last strip. Only complete
  primitives enter the index list, including degenerate ones.
  [Vulkan geometry shading](https://docs.vulkan.org/spec/latest/chapters/geometry.html)
- Triangle windows starting at strip vertex `j` use `j,j+1,j+2` for even
  `j` and `j,j+2,j+1` for odd `j`. This preserves winding and the first
  provoking vertex. Line windows use adjacent pairs. Points use each vertex.
  [Vulkan primitive assembly](https://docs.vulkan.org/spec/latest/chapters/drawing.html)
- A never-written vertex field can pass through direct copies to an unused
  varying. It has `defined: false` and no storage. The compiler rejects an
  observable use, mixed defined and unspecified selections, or a partially
  written required field. For example, the material vertex entry below never
  writes location 4. The chosen fragment ignores it. With G as the first
  stage the host supplies that location and its bits survive expansion.
- Arithmetic includes float vectors and matrices, sine, cosine, cross,
  dot, normalization and a pivoted float4x4 inverse. Use in-range accesses
  and defined source operands. Singular or poorly conditioned inverses have
  no specified numeric reference.
  [GLSL.std.450](https://registry.khronos.org/SPIR-V/specs/unified1/GLSL.std.450.html)

Resources include read-only uniform blocks, push constants, read/write
storage buffers (including runtime arrays and 32-bit integer atomics), sampled
2D float/uint/sint textures and samplers (including combined image samplers via
`Interface::textures` / `Interface::samplers`, omitted from JSON when empty),
and 2D storage images (including formatless views). Call `Pipelines::bind_resources`
when textures or samplers are present. The compiler still rejects helper calls,
multiple streams, transform feedback, `OpArrayLength`, descriptor arrays,
row-major blocks, routed layers, custom clipping and fragment builtins. Only complete
field stores at a statically identified destination are supported. Dynamic
array reads must resolve to supported fields on every possible path.
This host excludes multiview, tessellation effects, robustness substitution
and pipeline statistics. Validate the original pipeline, specializations,
limits, compatible resource ranges and raster state before selecting it.

## The `vulkan-geometry/v1` interface

Keep `Translation.interface`, the ordered `functions` array and the compiled
library together. Compile offline with Metal 4.0, safe math and contraction
off. The test uses `MetalToolchain` with `MetalTarget::macos(26, 0)`.
`Interface::read` checks the schema, reconstructed layout, block extents and
export names. Each symbol ends in SHA-256 of the compact recursively
key-sorted interface JSON. This covers the original little-endian module
hashes, entry names, effective specializations and `template_sha256` of the
MSL before suffix insertion. The enclosing package must authenticate its
contents, library digest and deployment target.

`stages` lists inputs and outputs. A field gives a semantic, scalar, lane
count, aggregate path from outer to inner, interpolation and defined status.
The path omits the geometry input vertex axis. `input` and `vertex` are
packed records with a `words` stride and `[offset, field]` pairs. Offsets
here are in little-endian 32-bit words. Preserve each lane's bits, including
signed indices. There is no Metal vector padding. Empty input records still
occupy one word.

Call `Interface::plan(P)` for exact minimum byte sizes. Skip empty draws.
For one complete instance with `P` input primitives, let `K` be
`modes.invocations`, `T = P*K`, `M = modes.max_vertices` and
`I = indices_per_invocation`. Thread `t = p*K + k` receives zero-based
primitive `p` and invocation `k`. Preserve primitive order across restart
and reset the primitive number at the next instance.
[PrimitiveId](https://docs.vulkan.org/refpages/latest/refpages/source/PrimitiveId.html)

| Metal buffer | Layout and ownership |
| --- | --- |
| 0 | Read-only `P * input_vertices_per_primitive` input records in Vulkan assembly order, including adjacency. Resolve indexing, restart, vertex format conversion and instance stepping first. Supply the final VertexIndex and InstanceIndex when requested. Duplicate shared vertices. |
| 1 | `T*M` emitted vertex records. Word zero counts prior emits since the last cut or invocation start. Positions retain Vulkan clip coordinates. |
| 2 | `T*I` absolute indices into buffer 1. Each thread has a fixed segment starting at `t*I`. For list width `w`, `I = max(1, w * max(0, M-w+1))`. |
| 3 | Six words per thread, in order `vertexCount, instanceCount=1, vertexStart=t*I, baseInstance=0, emitted, overflow`. The first four form [Metal draw arguments](https://developer.apple.com/documentation/metal/mtldrawprimitivesindirectarguments). |
| 4 and up | Read-only Vulkan block images at the slots in `bindings`. A uniform is identified by set and binding. Copy from the final descriptor offset including dynamic offsets. The single compatible push image starts at Vulkan byte zero. |

`bindings[].views` identifies every consuming stage and member byte layout.
`mN` selects structure member N and `[N]` selects an array element or
matrix column. Preserve gaps through `min_bytes`. A live block needs its
full described byte extent. Stages sharing a descriptor see the same bytes.
Overlapping push ranges must see compatible updates.
[Vulkan push constants](https://docs.vulkan.org/refpages/latest/refpages/source/vkCmdPushConstants.html)

The backend admits 1–32 invocations, 1–256 output vertices, user locations
0–31, at most 31 buffers and 64 KiB per block. Imported aggregates have
at most 4096 scalar components plus structure nodes and depth 32.
The planner checks 32-bit word arithmetic. The device can impose tighter
resource limits.

## Host sequence

1. Load the exact library bytes with `program::load_library`. Use
   `geometry::link` for a link check or retain `Pipelines::build` for use.
   Both resolve every export and build all required Metal 4 pipeline states.
2. Allocate separate, nonaliasing resident buffers at offset zero. Pass
   them in slot order to `Pipelines::bind`. It checks device, addresses,
   sizes and slot count. Add them to a residency set with
   `Bound::add_residency`, include the separate target when drawing, commit
   the set and use it for the commands. Keep all allocations, binding and
   residency alive through completion.
3. On the same device, call unsafe `Bound::expand` on a compute encoder.
   This dispatches `T` groups of one thread. Keep input bytes immutable.
   Order writes before every CPU, indirect or vertex read. The test waits
   for completion and reads the shared draw records. Check GPU errors and
   call `Bound::check_results` on those words. An excessive emit sets
   overflow, bounds writes and suppresses that invocation's draw. Reject
   the result. Only the first `emitted` vertices and `vertexCount` indices
   of each successful segment have meaning.
4. For programs with F, use `Bound::check_target` and unsafe `Bound::draw`
   on a recording command buffer. Supply an independent backed 2D
   RGBA32Float render target, one sample, level zero. An optional clear
   color selects clear instead of load. The pass stores color zero. It
   issues [indirect draws](https://developer.apple.com/documentation/metal/mtl4rendercommandencoder/drawprimitives%28primitivetype%3Aindirectbuffer%3A%29)
   in ascending thread order at byte offsets `24*t`. Vertex fetch reads
   buffers 1 and 2, without a vertex descriptor.

The render contract uses a full positive-height Vulkan viewport, depth
0–1, fill, first provoking vertex, no culling, blending, depth or stencil.
Only final vertex fetch negates clip Y. Use one-pixel lines. For points,
supply supported positive sizes or use an original configuration that
specifies unit size when absent.
[PointSize](https://docs.vulkan.org/refpages/latest/refpages/source/PointSize.html)
Coverage near edges follows Metal rasterization. The tests compare defined
interiors and stream contents and do not establish Vulkan raster conformance.

## Reproduction

The portable unit tests use authored SPIR-V. The opt-in tests take the
checked-in binaries from [Khronos Vulkan-Samples at 65d2ec56](https://github.com/KhronosGroup/Vulkan-Samples/tree/65d2ec562c5d34ab025e208b4588be102b9f86b7/shaders).
All original entries use `main` without overrides. Run each row as G,
G/F, V/G and V/G/F.

| Relative directory | V | G | F |
| --- | --- | --- | --- |
| `gshader_to_mshader/{glsl,slang}` | `gshader_to_mshader_base.vert.spv` | `gshader_to_mshader.geom.spv` | `gshader_to_mshader_base.frag.spv` |
| `shader_object` | `material_scene.vert.spv` | `material_{gen_normals,pass_sin_offset,pass_through}.geom.spv` | `material_normals.frag.spv` |

From the workspace root, with Xcode Metal tools and SPIRV-Tools v2026.5,
set `PORT_TEST_VULKAN_SAMPLES` to that shaders directory and
`PORT_TEST_SPIRV_VAL` to the validator executable. The first command
checks Vulkan 1.3 inputs and builds the offline libraries.

```sh
export CARGO_BUILD_JOBS=2 CARGO_TARGET_DIR="$PWD/target"
export MTL_DEBUG_LAYER=1 MTL_SHADER_VALIDATION=1
mkdir -p out
proof=$(mktemp -d "$PWD/out/geometry.XXXXXX")
export PORT_SHADER_CACHE="$proof/build" PORT_SHADER_CACHE_FALLBACK=0
export PORT_PSO_CACHE="$proof/pso" CLANG_MODULE_CACHE_PATH="$proof/clang"
cargo test --locked -p dxil-metal --lib --target aarch64-apple-darwin -- \
  vulkan_shader::program::geometry --include-ignored --skip gpu::replay \
  --test-threads=1 --nocapture
```

Set `test_bin` to the executable path printed on Cargo's
`Running unittests` line. Run it from the same directory. This separate
process gets only library bytes and JSON as inputs, with an empty home and
tool search path. It checks that source compilation is disabled and tool
discovery fails. Metal still creates device pipeline states.

```sh
mkdir -p "$proof/sealed/geometry-proof" "$proof/home" "$proof/empty"
cp "$proof/build/geometry-proof/"*.metallib "$proof/build/geometry-proof/"*.json \
  "$proof/sealed/geometry-proof/"
env -u PORT_TEST_VULKAN_SAMPLES -u PORT_TEST_SPIRV_VAL \
  HOME="$proof/home" PATH="$proof/empty" PORT_SHADER_BACKEND=cache-only \
  PORT_SHADER_CACHE="$proof/sealed" "$test_bin" \
  vulkan_shader::program::geometry::tests::gpu::replay \
  --ignored --test-threads=1 --nocapture
```

Inspect stderr for both validation banners and diagnostics. On an M3 Ultra
the five original geometry binaries give 20 kernel readbacks and 10 linked
render readbacks. Seven authored programs exercise all remaining input
topologies, nested arrays, padded shared uniforms, specialization, multiple
invocations, early return, cuts, odd winding, flat and linear interpolation,
point size and an overflow refusal. Four of those also draw. The test
compares every buffer word including unused capacity and guards, then
checks 64×64 float pixels against independent calculations. Other controls
reject stale or conditional writes, incompatible shapes, observable
unwritten fields, bad metadata, mismatched libraries, bad buffers and an
incompatible target. This measures the separate host on those fixtures.
Application linkage, signed distribution and live Vulkan require their own
evidence.
