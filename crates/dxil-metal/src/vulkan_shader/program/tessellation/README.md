# Vulkan tessellation on a Metal patch host

`dxil_metal::vulkan_shader::program::tessellation` translates one control
module, one evaluation module, or the ordered pair `[control, evaluation]`.
Each `Stage` names a single entry in Vulkan-validated, host-order SPIR-V.
Execution models are 1 and 2. Specialization pairs contain a SpecId and the
raw bits of a 32-bit integer, float or boolean (0 or 1). Omitted constants
use their declared defaults. V1 refuses duplicate and unresolved IDs.

The result needs a host that assembles the previous vertex stage's outputs,
dispatches control, then submits a Metal patch draw. The stock MoltenVK
module bridge cannot consume this ABI. This backend changes no Vulkan
runtime defaults. A successful stage link covers only that stage. Even a
linked pair still needs the caller's preceding vertex processing, resources,
draw state and any fragment stage.

## Supported source programs

The importer checks framing, result IDs, memory and interface accesses,
entry, execution modes, storage, decorations, opcode subset and
specialization. The shared Naga importer validates and emits the arithmetic,
control flow, calls, uniform reads and explicit-LOD texture operations.
Internally it sees a parameterless body with the stage interface detached.
Its entry becomes an ordinary helper. The only exports are the actual
control kernel and/or evaluation patch vertex function.

* Standalone `tessellation::translate` covers `triangles`, `quads`, and
  `isolines` patch lists with `equal_spacing`, `fractional_even_spacing`, and
  `fractional_odd_spacing`, either winding (optional for `isolines`), optional
  `PointMode`, upper-left domain origin, and a positive-height Vulkan viewport.
  (The Metal 3 `link` probe rejects `isolines` and `PointMode` because
  `MTLPatchType` omits them; `isolines` exports `pf_tess_evaluate_cs_*` plus
  `pf_tess_fetch_*` for pure Metal 4 compute execution.) The domain,
  winding, spacing and output count may be split between modules. Repeated
  modes must agree. A standalone control export needs `OutputVertices`.
  A standalone evaluation export needs its domain. Pairing closes any other
  open modes. See the [Vulkan tessellation rules](https://docs.vulkan.org/spec/latest/chapters/tessellation.html).
* Active user fields are whole locations containing one to four f32
  components. A consumer needs a producer with the same semantic and width.
  The array dimension belongs to the patch. Positions may be direct or in
  built-in blocks. A declared, unused clip array in such a block is harmless.
  Accessing it fails translation. See [Vulkan shader interfaces](https://docs.vulkan.org/spec/latest/chapters/interfaces.html).
* Control can use `InvocationId`, `PatchVertices` and `PrimitiveId`.
  Evaluation can use the last two, raw levels, per-patch fields and
  [TessCoord](https://docs.vulkan.org/refpages/latest/refpages/source/TessCoord.html).
  Its third component is zero on quads. `PatchVertices` counts assembled
  inputs in control and control outputs in evaluation.
* Without a barrier, one thread runs the original invocations in sequence.
  This handles equal concurrent patch writes without a Metal race. With
  barriers, one thread per output point cooperates through threadgroup
  outputs. Each supported `OpControlBarrier` becomes an actual threadgroup
  barrier with memory visibility. V1 requires unconditional phase boundaries
  in the entry, point stores indexed by invocation, patch stores guarded by
  invocation zero and no possible cross-lane read of a field written in that
  phase. The last barrier precedes packing by lane zero. Other ownership or
  synchronization patterns fail closed.
* Resources include read-only uniform blocks, push constants, fixed-size
  read-only and read/write storage buffers (including 32-bit integer atomics),
  sampled 2D float/uint/sint textures with explicit LOD or `OpImageFetch`
  (including combined samplers), and 2D storage images (`read`, `write`,
  `read_write`, including formatless views). The compiler checks native array
  and matrix layouts and emits Metal assertions for struct offsets and sizes.
  Row-major matrices require member access so the transpose survives. Runtime-sized
  storage arrays, unsupported built-ins, and interpolation decorations are still
  rejected.

The caller must validate the original module for its Vulkan environment
and provide a compatible pipeline. All source accesses must be in bounds.
There is no robust-access emulation. Source poison has no promised value.
Unwritten output components and inactive point tails get quiet NaNs where
the wrapper needs initialized storage. These sentinels carry no semantic
guarantee. `undef_instructions` counts original `OpUndef` instructions,
including ones never observed. It cannot identify all unspecified results.

## Export, link and draw

Keep the emitted `functions`, `interface` and offline library together under
the exporter’s integrity checks. Compile the single MSL translation unit
with the project's explicit `MetalToolchain` target (MSL 4.0, safe math,
contraction off). There are no Metal function constants. Replay uses
`program::load_library` and `tessellation::link` on Apple GPU family 7 or
later. No source compiler runs at link time. Metal still creates device
pipeline states.

The `vulkan-tessellation/v1` JSON object contains fixed host facts in `abi`
and optional `control` and `evaluation` layouts. Each includes the SHA-256 of
the original little-endian words, entry, effective compile-time modes,
resolved specialization bits, active inputs, outputs and final resources.
A symbol incorporates its stage layout. `Interface::parse` validates the
schema. `link` checks names, function kinds, device and patch type. It
creates the compute pipeline and checks its limits when control is present.
For evaluation it creates a rasterizing, depth-only `Depth32Float` render
pipeline, one sample, with the real vertex function. An open winding gets
both link checks. The probe supplies no fragment function.

1. Use a paired interface or `Interface::pair` on two independently linked
   exports. Call `draw(patch_count, input_points)` to validate dimensions
   and get byte counts and dispatch state. Both point counts are in 1..32.
   Allocate for a nonempty list with all shader indices fitting u32.
2. Assemble complete patches in primitive order, expanding any upstream
   indexing first. Preserve the original vertex shader's **Vulkan clip
   position** here. Apply no Y flip at that earlier stage. Use a separate
   submission per instance, starting with primitive ID zero. V1 requires
   single-view drawing without geometry, transform feedback or query
   emulation.
3. Resolve `resources` separately per stage. `descriptor` is the original
   `[set, binding]`, or null for push constants. Bind at `slot` in the
   corresponding Metal namespace. `combined` pairs a texture and sampler
   from the same descriptor. Preserve the original bytes, offsets inside
   blocks, view, normalized addressing, filtering, LOD and shared descriptor
   contents. Make each buffer at least `bytes` long, including tail padding.
   All Metal binding offsets are zero.
4. `Interface::bind` accepts the device, dimensions, `PatchBuffers` and a
   resolver returning `Argument`. It checks buffer spans and direct
   overlaps, device ownership, resource kinds, texture use and sampler
   coordinates before encoding. Its 2D view subset covers R, RG and RGBA
   unorm8, unorm16, float16 and filterable float32, plus BGRA8 unorm and
   RGBA8/BGRA8 sRGB. The caller owns source contents, lifetime, residency,
   hidden heap aliases and synchronization.
5. Select the linked control pipeline and call `BoundDraw::dispatch`. Use
   one 1D threadgroup per patch and `threads_per_patch` threads. Make its
   writes visible to the vertex stage and fixed-function tessellator. The
   tests use tracked resources and successive encoders in one command buffer.
6. Use `configure_render(&descriptor, &draw)` on the real render descriptor.
   Select the evaluation function, no vertex descriptor, a matching
   fragment if needed, and compatible attachment formats and sample count.
   Outputs are position and `user(locN)` floats for ordinary perspective
   center inputs. Evaluation negates clip Y. With this domain and viewport,
   CW source generation uses counterclockwise Metal generation and vice
   versa. Set the original front face, culling and remaining raster state.
   Bind fragment arguments independently. Call `BoundDraw::draw` on the
   active render encoder. It submits non-indexed patches, start zero, one
   instance at base zero. See [Apple's Metal tessellation guide](https://developer.apple.com/library/archive/documentation/Miscellaneous/Conceptual/MetalProgrammingGuide/Tessellation/Tessellation.html).

### Buffer layout for other hosts

| Metal buffer | Contents | Access |
| --- | --- | --- |
| 0 | Five little-endian u32 words from `Draw::state` | Both stages read |
| 1 | Assembled input point records | Control reads |
| 2 | Patch records in primitive order | Control writes, evaluation reads |
| 3 | Packed half levels, also bound as the tessellation factor buffer | Control writes, hardware reads |
| 4..30 | Original uniform and push arguments | Per-stage reads |

The five words are input points, output points, output point width, patch
header width and edge count (3 or 4). Widths count 16-byte float4 slots.
Use the first `components` lanes of each field. Ignore unused lanes and
holes. In any point record, slot zero holds position and slot `1+n` holds
location n. Use one past the highest producer slot, minimum one. Input
width comes from `control.inputs` and output width from `control.outputs`.
Each patch header holds the original four outer levels at slot zero, the
two inner levels at slot one, and patch location n at `2+n`. Its width is
one past the highest slot, minimum two. Append `output_points` point
records immediately after each header.

The separate hardware buffer uses per-patch stepping, no scaling and zero
instance stride. Triangles use outer 0..2 and inner 0 (8 bytes). Quads
use outer 0..3 then inner 0..1 (12 bytes). Nonpositive and NaN relevant
outer levels discard the patch. Positive levels clamp to 1..64 and round
up **before** converting to half. A unit inner level on an otherwise
subdivided patch is promoted to two. This realizes equal spacing with
integer partitioning, even for a source value just above an integer.
Evaluation always sees the original f32 levels, including ignored lanes.


## Focused reproduction

The CPU tests construct SPIR-V directly. The optional GPU tests use
[Khronos Vulkan-Samples at 65d2ec56](https://github.com/KhronosGroup/Vulkan-Samples/tree/65d2ec56/shaders)
and three small authored GLSL files. The eight pairs use `main`, no source
overrides and matching `.tesc.spv` and `.tese.spv` files.

| Relative stem | Language directories |
| --- | --- |
| `extended_dynamic_state2/<language>/tess` | glsl, slang |
| `patch_control_points/<language>/tess` | glsl, hlsl, slang |
| `terrain_tessellation/<language>/terrain` | glsl, hlsl, slang |

Use a clean ignored `out/tess` in this checkout, an existing samples
`shaders` directory, `glslangValidator`, recent `spirv-val` (including
Slang source language support), Xcode's Metal tools and a physical Apple
GPU. Run from the repository root in zsh. Set the shell variable
`shaders` to the absolute samples directory. Only the authored fixtures
need a GLSL compiler. The reference run used glslang 11.0.0 and
SPIRV-Tools v2026.5.

```sh
set -eu
export CARGO_BUILD_JOBS=2 CARGO_TARGET_DIR="$PWD/target"
export PORT_SHADER_CACHE="$PWD/out/tess/cache" PORT_PSO_CACHE="$PWD/out/tess/pso"
export MTL_DEBUG_LAYER=1 MTL_SHADER_VALIDATION=1 MTL_SHADER_VALIDATION_REPORT_TO_STDERR=1
t=crates/dxil-metal/tests/vulkan_tessellation
a=out/tess/authored
mkdir -p "$a"
ln -s "$shaders" out/tess/shaders
glslangValidator -V "$t/phase.tesc" -o "$a/phase.tesc.spv"
glslangValidator -V "$t/phase.tese" -o "$a/phase.tese.spv"
glslangValidator -V -DQUAD "$t/phase.tese" -o "$a/quad.tese.spv"
glslangValidator -V "$t/overlap.tesc" -o "$a/read.tesc.spv"
glslangValidator -V -DSHARED_WRITERS "$t/overlap.tesc" -o "$a/write.tesc.spv"
for f in "$a"/*.spv \
  "$shaders"/extended_dynamic_state2/{glsl,slang}/tess.{tesc,tese}.spv \
  "$shaders"/patch_control_points/{glsl,hlsl,slang}/tess.{tesc,tese}.spv \
  "$shaders"/terrain_tessellation/{glsl,hlsl,slang}/terrain.{tesc,tese}.spv \
  "$shaders"/terrain_tessellation/glsl/terrain.frag.spv
do
  spirv-val --target-env vulkan1.4 "$f"
done
cargo test --locked -p dxil-metal --target aarch64-apple-darwin --lib \
  -- vulkan_shader::program --test-threads=1
cargo test --locked -p dxil-metal --target aarch64-apple-darwin \
  --test vulkan_tessellation -- build_libraries --ignored --nocapture --test-threads=1
```

The offline test writes private debug source under `out/tess/sources` and
only libraries and metadata under `out/tess/libraries`. Use the exact test
executable reported by Cargo if there are multiple builds. Start replay
in a fresh process, with no tools on PATH. Keep stderr and check both
validation banners and diagnostics. See [Apple shader validation](https://developer.apple.com/documentation/xcode/validating-your-apps-metal-shader-usage).

```sh
exe=("$CARGO_TARGET_DIR"/aarch64-apple-darwin/debug/deps/vulkan_tessellation-*(*om[1]))
run=$(mktemp -d "$PWD/out/tess/replay.XXXXXX")
cp -R out/tess/libraries "$run/"
cp "$exe" "$run/test"
(
  cd "$run"
  mkdir home empty cache tmp
  env -i HOME="$PWD/home" PATH="$PWD/empty" TMPDIR="$PWD/tmp/" \
    PORT_SHADER_BACKEND=cache-only PORT_SHADER_CACHE_FALLBACK=0 \
    PORT_SHADER_CACHE="$PWD/cache" PORT_PSO_CACHE="$PWD/cache" \
    MTL_DEBUG_LAYER=1 MTL_SHADER_VALIDATION=1 MTL_SHADER_VALIDATION_REPORT_TO_STDERR=1 \
    ./test replay_ --ignored --nocapture --test-threads=1
)
```

The replay reader checks digests and calls the actual library link API.
Withholding `libraries/phase/pair/stage.metallib` must fail the authored run.
This exercises relocatable library-only use in the explicit host. Packaging,
signing, device archives, a full application and live bridge compatibility
need separate evidence.

### Interpreting the checks

* Both replay modes draw the same inputs. One uses the grouped library and
  one combines the two independent exports. A separate observer fragment
  reads depth, face and real varyings. Tests also inspect the raw patch
  records and hardware levels. The GLSL terrain path additionally links its
  original fragment from the ordinary translator with its reflected texture
  and sampler slots. The CPU predicts the lit, fogged center color and the
  frustum rejection case must leave the render target clear.
* `phase.tesc` overrides SpecId 9 with 1.5, transforms four inputs to three
  output points and exchanges both point and patch values across two
  barriers. Tests cover both windings, a discarded first primitive,
  subdivision visible through interpolated squared coordinates, ignored
  triangle levels, subnormal and barely noninteger levels, clamp, promotion,
  NaN and discard. Both `overlap.tesc` variants must fail translation.
  Replay also rejects stale metadata, missing functions, wrong libraries,
  short or overlapping buffers, missing arguments, a non-readable texture
  and unnormalized sampling.
* In the GLSL patch-control sample, multiple invocations write the outer
  levels and read them in the same phase. Under the
  [Vulkan control execution rules](https://docs.vulkan.org/spec/latest/chapters/shaders.html#shaders-tessellation-control-execution)
  these reads can be poison. The color and the mixed inner level on the
  adaptive branch are observations only. The tests assert the defined outer
  levels, point positions and the independent unit-level branch. They avoid
  inferring general guarantees from `OpUndef` or unused lanes in other inputs.
  The HLSL patch-control color has an undefined alternative. The checked
  inputs select its defined blue branch. The HLSL terrain loop also has an
  undefined phi input that does not determine the tested culling decision.


### Domain checks on Apple M3 Ultra

For the authored pair, set the 64×64 Vulkan viewport and scissor to the
full target, front face clockwise, culling off, one sample. Supply the
four points from `phase_input` in the [readback test](../../../../tests/vulkan_tessellation/cases.rs).
Use outer levels (4,2,4,2), inner (2,4) and SpecId 9 at 1.5. A Vulkan
reference draw can use a vertex shader that selects these inputs by
`gl_VertexIndex` and a fragment shader returning the first two `probe`
components, signed face and depth in RGBA32Float. Compare zero-based pixels.

* **Quads.** The Vulkan chapter's prose associates the first inner
  level with vertical edges. The
  [Khronos CTS reference generator](https://github.com/KhronosGroup/VK-GL-CTS/blob/main/external/vulkancts/modules/vulkan/tessellation/vktTessellationUtil.cpp#L511-L568)
  uses it along u. V1 follows CTS. Both a stock MoltenVK 1.4.0 Vulkan draw
  and the direct patch draw gave (0.09765625, 0.048828125) at (12,12)
  and (0.37890625, 0.357421875) at (37,37), front facing, depth 0.359375.
  Independently subdividing each outer edge also checks edge order.
* **Triangles.** The [triangle subdivision rules](https://docs.vulkan.org/spec/latest/chapters/tessellation.html)
  use only inner 0. At level two the only inner vertex is the center.
  Interpolating along the median at (12,12) gives about 0.065104 for both
  squared coordinates. Direct Metal returned 0.065106, back facing, depth
  0.359375. Changing the ignored inner level between 1, 4 and 8 preserved
  this result. On the same device the stock Vulkan reference draw changed
  from about 0.065106 to 0.04209 to 0.03971. This observation is specific
  to that reference path and input. The test checks the Vulkan rule.
  In general the order and interior triangulation can vary by implementation.
