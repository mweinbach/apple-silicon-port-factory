# Sparse samples and coarse fragments in the direct SPIR-V compiler

Use the [ordinary offline producer](SPIRV_METAL.md) and validate the original
module for the target Vulkan environment. The public host helpers are in
`dxil_metal::spirv_metal::extensions::image`. Check
`PreparedShader::has_extensions()` before interpreting intermediate IR.
Only final emission has the Metal code, slots and complete obligations.
Require support for **every** key in `ShaderTranslation::requirements()`
or the cached reflection's `requirements` object. Each value below is a
JSON string. Preserve it with the library.

Both contracts require an explicit consumer. Neither changes MoltenVK,
advertises a Vulkan device feature, or enables automatic runtime selection.
A caller unable to establish the resource and draw preconditions must
decline the direct path. The GPU tests exercise a native Metal host.

## Native sparse sampling

`sparse_texture_v1` describes every active sampled pair by original
`set` and `binding`, `sampler_set` and `sampler_binding`, and final
Metal `texture` and `sampler` slots. Both source coordinates coincide for
a combined descriptor. Call `sparse_images(value, residency_non_resident_strict)`
and bind those slots alongside the ordinary reflected resources. Check the
source device property explicitly. The parser rejects strict residency.

The [SPIR-V sparse operations](https://registry.khronos.org/SPIR-V/specs/unified1/SPIRV.html#OpImageSparseSampleExplicitLod)
yield a code and a texel from the same footprint. This path accepts sampled
float 2D images, direct immutable descriptor selection, signed or unsigned
32-bit codes and float4 results. It supports implicit LOD with optional
bias, explicit LOD or gradients, and a literal signed int2 `ConstOffset`
in the Metal range −8 through 7. Stage rules still apply. Unsupported
forms include comparison, projected, fetch, gather, storage reads, descriptor
arrays and extra image operands.

The importer gives each sparse site a private typed function before the
ordinary combined-descriptor split. Coordinates and dynamic operands stay
at the original call site. The temporary pair carries an instruction ID so
Naga can type-check, specialize and assign slots. Emission checks the unique
function, ID, operand kinds, arguments and resource bindings again. It
consumes the complete matching MSL helper body or fails. A missing helper,
including one lost to compaction, declines. Ordinary samples remain ordinary.
Each final helper executes one `sparse_sample`, takes its `value()` and
tests `resident()` as specified by the
[Metal Shading Language, section 6.13](https://developer.apple.com/metal/Metal-Shading-Language-Specification.pdf).
The local code convention is zero for resident and one for a miss. Any
code crossing an interface must come from this convention. The residency
test checks zero, including for a bitwise OR of codes.

The host must match the source view, format, sampler, mip selection and
resident texel set throughout each access. Reject unrepresentable tile
boundaries, mip tails, aliasing or filtering. On Metal 4 the
[readback host](src/spirv_metal/extensions/image/tests/gpu/metal.rs) uses
a [placement sparse texture](https://developer.apple.com/documentation/metal/mtltexturedescriptor/placementsparsepagesize),
a compatible placement heap, queue tile mappings, a resource-state barrier
before upload, and completion before remapping. Include **both** the texture
and the backing heap in residency sets. Query the device's tile dimensions.

Under [non-strict Vulkan residency](https://docs.vulkan.org/spec/latest/chapters/sparsemem.html)
a read of unbound data returns poison. The residency decision remains
observable. The compiler preserves the native sampled value and never
substitutes a fallback color. Strict zero-filled backing would require
correct per-texel behavior through filtering and format conversion, which
this contract does not provide.

## Whole-cell fragment draws

`fragment_regions_v1` identifies the original `builtin`, an extra fragment
`buffer` slot, its ordered `uint4` fields, the raster restrictions and the
resolve. The uniform participates in normal slot allocation. Its internal
set and binding are excluded from source descriptor reflection. Load the
contract with `FragmentContract::parse`.

1. Supply rectangular regions in top-left logical pixels. Each has an
   origin, extent and **final** fragment width and height from {1, 2, 4}.
   For KHR, finish [rate combination and device clamping](https://docs.vulkan.org/spec/latest/chapters/primsrast.html)
   first. `FragmentRegion::shading_rate` decodes the resulting mask. A
   pipeline-only or attachment-replace rate can be used directly when
   already final. A disabled rate uses one pixel per dimension.
2. For EXT, supply the actual integer area after
   [density fetch, conversion, optional filtering and clamping](https://docs.vulkan.org/spec/latest/chapters/fragmentdensitymapops.html).
   `FragmentRegion::density_rg8` offers one explicit choice for a fetched
   and component-mapped RG8_UNORM texel. It uses no neighbor filtering and
   rounds each reciprocal down to the largest supported dimension. Zero
   density has undefined area and is rejected. Device choices can differ.
3. Call `FragmentContract::render` with the framebuffer extent, regions,
   a tightly packed logical output slice, and a draw callback. Before the
   first draw it checks exact coverage, disjointness, arithmetic and cell
   and derivative quad alignment. For each callback bind the four native
   u32 words (origin X, origin Y, width, height) to the indicated fragment
   slot. Use the returned Metal viewport, the original depth range and a
   full scissor on a fresh single-sample target of `physical_size`. Return
   one value per physical pixel in row order. A value can group all color
   targets. The helper replicates each result over its whole logical cell.
   Discard the output if any draw fails.

The typed entry wrapper feeds the original input an integer pair for
`FragSizeEXT` or the KHR mask with the width exponent in bits 2 and 3
and the height exponent in bits 0 and 1. It scales physical position XY
and adds the logical origin. Interpolated depth and reciprocal W pass
through. The scaled viewport places interpolants at the corresponding
logical centers. Adjacent Metal invocations span one coarse fragment, so
derivatives and implicit texture footprints follow that spacing. See
[Vulkan built-ins](https://docs.vulkan.org/spec/latest/chapters/interfaces.html)
and [interpolation, quads and derivatives](https://docs.vulkan.org/spec/latest/chapters/shaders.html).

**Host limits.** Use one full-coverage triangle, a full untransformed
logical viewport, compatible clip Y, winding and flat provoking vertex,
center or flat inputs, one invocation per cell and color replacement only.
Match the logical color formats and write all relevant channels. Under
[Vulkan fragment operations](https://docs.vulkan.org/spec/latest/chapters/fragops.html)
partial coverage and extra density invocations would need more state.
Ensure device viewport and target limits permit every scaled draw. The
original vertex stage must be safe to repeat with identical inputs. Keep
sampled resources immutable across regions. Exclude partial coverage,
multiple layers, depth/stencil, blending, sample shading, multisampling,
queries, feedback, observable side effects, additional density invocations,
subsampled storage or reconstruction, and Metal rasterization rate maps.
The compiler rejects unsupported built-ins, discard, input attachments
and writable fragment resources. The caller must check the remaining
pipeline state. The helper produces logical colors and leaves attachment
addressing, rate policy and actual Metal submission to the host.

## Reproduce

Use a physical Metal 4 Mac with placement sparse support, the offline
Metal tools, a validator supporting both Vulkan 1.3 and 1.4, and the
[65d2ec56 shader directory](https://github.com/KhronosGroup/Vulkan-Samples/tree/65d2ec56/shaders).
The two environment paths below are existing test inputs. The ordinary
unit tests need neither. Omit `--include-ignored` for those tests alone.

```sh
export PORT_TEST_VULKAN_SAMPLES=/path/to/Vulkan-Samples/shaders
export PORT_TEST_SPIRV_VAL=spirv-val
export CARGO_TARGET_DIR="$PWD/target" CARGO_BUILD_JOBS=2
export MTL_DEBUG_LAYER=1 MTL_SHADER_VALIDATION=1
cargo test --locked -p dxil-metal --lib --target aarch64-apple-darwin -- \
  spirv_metal::extensions::image --include-ignored --nocapture --test-threads=1
```

Inspect stderr for both validation banners and diagnostics. The
[producer](src/spirv_metal/extensions/image/tests/gpu.rs) checks each
original SPIR-V input and the intermediate sparse function signatures
with SPIRV-Tools. It builds macOS 26.0 libraries offline. A fresh child
has an empty tool search path and home, cache-only policy and fallback
disabled. It checks discovery refusal, a missing key, library hashes,
reflection equality and zero shader compiles. It still links device
pipelines from the cached libraries.

In the 592-file revision, both validator environments agree. Of 520
vertex, fragment and compute files, 513 validate. Of the other 72, 68
have valid other-stage entries, one fails and three validate without
entries. All nine affected inputs are valid fragments. On M3 Ultra the
[original pairs](src/spirv_metal/extensions/image/tests/gpu/readback.rs)
run with the optional Rust passes off and on. Both use Metal `-O2`, a
positive-height Vulkan viewport and flipped clip Y in the translated vertices.

* Three sparse pairs exercise mapped, unmapped and remapped tiles, a
  resident coarser mip and optional highlighting. The
  [GLSL loop](https://github.com/KhronosGroup/Vulkan-Samples/blob/65d2ec56/shaders/sparse_image/glsl/sparse.frag)
  can exhaust its bound with an unspecified texel. The
  [HLSL](https://github.com/KhronosGroup/Vulkan-Samples/blob/65d2ec56/shaders/sparse_image/hlsl/sparse.frag.hlsl)
  and [Slang](https://github.com/KhronosGroup/Vulkan-Samples/blob/65d2ec56/shaders/sparse_image/slang/sparse.frag.slang)
  loops require an eventual hit to terminate. Tests keep mip one resident
  and highlight indices in bounds.
* Four rate pairs and two density pairs run nine sizes at multiple origins.
  The tests check all logical pixels, both defined object branches where
  present, the dynamic shader's integer second target and its logical
  position image read. They make no color claim for uninitialized switch
  results. For 1×4 and 4×1, the
  [HLSL](https://github.com/KhronosGroup/Vulkan-Samples/blob/65d2ec56/shaders/fragment_shading_rate/hlsl/scene.frag.hlsl)
  and [Slang](https://github.com/KhronosGroup/Vulkan-Samples/blob/65d2ec56/shaders/fragment_shading_rate/slang/scene.frag.slang)
  visualizers keep their default display factors. The
  [GLSL visualizer](https://github.com/KhronosGroup/Vulkan-Samples/blob/65d2ec56/shaders/fragment_shading_rate/glsl/scene.frag)
  tests independent bits. The density sky check subtracts the matching
  original base sky to isolate the tint from floating-point hash variation.
* Authored controls also cover vertex and compute residency, a bilinear
  footprint crossing a hole, a nonzero offset, gradients, bias, a retained
  ordinary sample, logical centers, derivatives, depth and reciprocal W.

These checks establish specific native stage and host behavior. Whole
applications, signed packages and ordinary Vulkan runtime compatibility
require separate evidence.
