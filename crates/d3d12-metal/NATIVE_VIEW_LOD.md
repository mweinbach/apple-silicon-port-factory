# Minimum mip levels on sampled views

A native DXIL graphics or compute shader can honor a fractional or integral
`ResourceMinLODClamp` on a float `Texture2D` or `Texture2DArray`. The
compiler records which samplers each image actually uses. At submission
the renderer checks the final views and all those samplers. Each lookup
then applies its own image minimum. For example, two views with minima
1 and 3 can share a sampler without changing its state.

| Image selection | Allowed operations for this proof | Where the shader gets the minimum |
| --- | --- | --- |
| Fixed table slot | `Sample`, `SampleBias`, `SampleLevel`, `SampleGrad`, optional `GetDimensions` | Selected image metadata, adjusted in a private table when the first mip is nonzero |
| Uniform direct heap selection | `Sample`, `SampleBias`, `SampleLevel`, `SampleGrad`, optional `GetDimensions` | Original image metadata on a matching view starting at mip zero |
| Uniform direct heap selection in a fragment | [Only `GetDimensions`](NATIVE_HEAP_DIMENSIONS.md) | Query the unchanged view after checking the minimum and the final descriptor |
| Older library with one exclusive fixed table pair | Implicit `Sample`, optional dimension queries, checked against the original module | Private copy of the sampler slot, integral minima only |

The first two rows allow table, static and uniform direct heap samplers
when the checks below hold. The fragment path supports all four operations.
Compute and pre-raster stages use explicit levels or gradients. Guest
descriptors stay unchanged. A zero resource minimum needs no extra permission.

## Which level the shader samples

D3D12 moved the [resource clamp](https://microsoft.github.io/DirectX-Specs/d3d/ResourceHeaps.html#deprecated-resource-properties)
into the [SRV description](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/ns-d3d12-d3d12_tex2d_array_srv).
We use the numbering and order in the [Direct3D functional specification](https://microsoft.github.io/DirectX-Specs/d3d/archive/D3D11_3_FunctionalSpec.htm)
§§5.8 and 7.18. The sampler counts from the first mip of the view.
The resource minimum counts from mip zero of the allocation and applies
after the sampler limits. Microsoft [recommends leaving one of the two
fields at zero](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/ns-d3d12-d3d12_tex2d_srv).
When both are set, the fixed table path intersects the view with the
resource range. For a view starting at mip 2, a minimum of 4.25 therefore
selects at least view level 2.25. A minimum of 1 leaves this view unrestricted.

Let `r = max(0, ResourceMinLODClamp - MostDetailedMip)`. Keep this value
as a float. Require a nonempty view and `r <= mip_count - 1`. Even the
next float past the last level makes the interval empty (§5.8.5). For
example, 5.1 on six levels requires format-dependent out-of-bounds
results. Submission refuses this case before any rounding.

Sampled views also reject positive subnormal resource minima. The
[Direct3D float rules](https://microsoft.github.io/DirectX-Specs/d3d/archive/D3D11_3_FunctionalSpec.htm)
allow hardware to flush subnormal state. This path requires a positive
floor to survive filter selection. On M3 Ultra, an `R16G16_FLOAT` texture
with point magnification, linear minification and a black border made the
difference visible at a corner. The smallest positive normal minimum
gave a quarter of the texel. The largest subnormal gave the entire
texel, just like zero. Both results were normal floats. A query alone
does no filtering and can still use a subnormal within the view.

Hardware sampling also requires `r <= sampler_max`. The
[packed limits](../dxil-metal/src/native_dxil/sampler.rs) already
require matching minification and magnification filters and representable
endpoints over levels 0 through 31. Only these sampler endpoints use
the 1/64 grid. Compute the biased request at the original extent and
apply the sampler limits, the image minimum and the last available level.
For finite requests the effective level is
`min(last, max(r, clamp(request, sampler_min, sampler_max)))`.
The [filter](../dxil-metal/src/native_dxil/texture/lod.metal) retains
its existing NaN handling, spatial offsets, array selection and
[anisotropic approximation](NATIVE_SAMPLER_LOD.md).

Choose taps **after** this clamp. Nearest takes the upper level at a
half tie. Linear filtering blends adjacent levels in float. With an
unrestricted sampler and a request below 1.1, a resource minimum of
1.1 uses levels 1 and 2 and gives level 2 a weight of about 0.1.
Asking Metal to fetch directly at 1.1 loses precision on M3 Ultra.

The [physical sampler](https://developer.apple.com/documentation/metal/mtlsamplerdescriptor/lodminclamp)
can clamp each explicit tap again. Only its endpoints shorten a linear
interpolation interval. For example, with a physical minimum of 4.25,
the M3 Ultra returned 4.5 for one fetch at 4.5 on a float mip ramp.
Averaging fetches at 4 and 5 gave 4.625. To reconstruct 4.5, blend
the physical endpoints 4.25 and 5 with upper weight 1/3. This remains
true if a fractional image minimum raised the request to 4.5.

The [packed texel filter](NATIVE_PACKED_FILTER.md) for authenticated
`R11G11B10_FLOAT`, [half](NATIVE_HALF_FILTER.md) and supported
[decoded float](../../docs/design/NATIVE_DECODED_FLOAT_FILTERING.md)
views reads individual integer levels. It can apply an image minimum
above the sampler maximum. A hardware-filtered image sharing that
sampler still needs the reach check above. Both paths need authenticated
live sampler metadata.

[Metal texture view minLOD](https://developer.apple.com/documentation/metal/mtltextureviewdescriptor/minlod)
applies after the view offset. When the getter exists, the retained view
must report zero or the exact requested **integral** resource minimum.
The latter is redundant for the admitted taps. A fractional hardware
minimum could clamp the lower tap a second time, so submission refuses
it even when it matches the descriptor. Availability of the API alone is
insufficient. An M3 Ultra exposed the descriptor but rejected a nonzero
hardware minimum under API validation. The readbacks on this device
use an ordinary Metal view. A nonzero hardware minimum still needs a
test on a device that supports it.

## Why keep the entire view

Moving the first mip can change filtering. The native anisotropic filter
limits the tap count by the major span measured in original texels. A
gradient spanning 2 by 0.5 texels uses two taps at anisotropy 2. Starting
the view two mips later reduces those spans by four and leaves one tap,
even on a power-of-two image. On M3 Ultra a bright column centered between
the two taps gave 0.875 at the resource floor. The rebased lookup gave 1.
This checks the native approximation. Direct3D permits implementation
differences in anisotropic filtering.

## Proving the image and sampler selections

[Inspect each handle use](../dxil-metal/src/native_dxil/heap_lod.rs) in
the final verified IR. A fixed image must resolve to one literal
table slot. A constant selection in a larger range can qualify.
[Shader Model 6.6](https://microsoft.github.io/DirectX-Specs/d3d/HLSL_SM_6_6_DynamicResources.html)
also permits independently indexed resource and sampler heaps. The proof
requires uniform selections without conditional guards. Varying an index
without the required nonuniform annotation can leave the source result
undefined.

For each eligible image, collect the sampler operand of every supported
[DXIL operation](https://github.com/microsoft/DirectXShaderCompiler/blob/main/docs/DXIL.rst).
Both paths accept `Sample` (60), `SampleBias` (61), `SampleLevel` (62)
and `SampleGrad` (63) where the stage supports them. They permit
`GetDimensions` (72) alongside sampling. A query alone grants no link.
A load, gather, comparison, instruction minimum or unrecognized
consumer disqualifies that image.
Other images can still qualify, even if they share a sampler. The sampler
must prove absence of instruction clamps and support the existing LOD
lowering. A single image may use several samplers. Even when a line or
volume elsewhere in the stage makes the sampler classification
`DimensionAware`, inspect the operation on this image. That classification
alone cannot distinguish an ordinary gradient from an incompatible use.

Compute compilation and reconstruction derive the links after guarded
selections. The hull control-point and patch constant functions prove
their uses separately. When combining their rows, rebase only existing
links to retained sampler rows. A second stage using the same descriptor
must prove its own accesses. Reach checks use the shader key, stage and
row together.

[Emit the lower bound](../dxil-metal/src/native_dxil/texture/lod.rs)
only on proven lookups. Both filters read the low 32 bits of the
selected image metadata as a float. The packed filter can combine this
with the sampler minimum because it reads individual texels. The
hardware path keeps the physical endpoints separate. Neither changes
the stored sampler or any independent cube lookup.

### Cache representation

Each proven image records all its sampler row numbers, sorted and unique.
The JSON report calls this list `heap_lod_sampler_rows` for both paths.
The ordinals start at zero within the original stage and count inline
constants. An empty list confers no per-lookup permission. A nonempty
list alone proves only integral minima. The additional `fractional_lod`
flag identifies code that keeps the resource limit separate from the
physical sampler endpoints.

The [binding encoding](../dxil-metal/src/wire/bindings.rs) keeps one
stream in stage row order. Plans with [packed filter links](NATIVE_PACKED_FILTER.md)
use wrapper 19. On an image of kind 22 the shape parameter includes a
bit (8) that makes the same checked sampler list apply to the resource
minimum. Without it a filtering link grants no minimum. Bit 30 grants
fractional minima. The decoder checks the parameter and its complement.
For the new emitter every linked minimum in a stage must have bit 30,
the half filter flag (31), identical packed links and the exact stage
code starting at bit 9, including fragments. The stage must agree with
reflection. Older readers reject the extended shape.

Libraries predating bit 30 keep their original stage encoding and
integral limits. Matching freshly reconstructed dispatch and store
proofs against such a library removes only the unavailable permissions
from the reconstruction for the entire stage. It still compares every
field of every ordered row, including guards. An old sampled row cannot
inherit a fraction from a query, another stage or a matching sampler list.

The following earlier encodings keep their original restrictions.

| Contents of the stream | Wrapper tag | Kind of every image carrying a minimum | Cube kind |
| --- | --- | --- | --- |
| Only direct heap images linked to direct heap samplers | 16 | 19 | Absent |
| Cube links, optionally with the same direct heap links | 17 | 19 when present | 20 |
| Any minimum with a table or static operand, optionally with direct heap and cube links | 18 | 21 | 20 when present |

The decoder checks the image marker, shape, row order, lengths, sampler
ordinals and their complements, and full consumption of the stream. It
derives the required wrapper from the decoded rows and checks it exactly.
An older wrapper cannot carry the new permission. Both cache loading and
live recording check the stage, reflection and linked row contracts.
The standalone descriptor check still declines a nonzero minimum because
it cannot see the retained image or the paired samplers.

Regenerate libraries in the new compiler namespace to obtain these
links. Reading or re-exporting older plans preserves their restrictions.
The guest slot remains 24 bytes. No new setting is required.

## Submission

1. Resolve image and sampler selections against the recorded root
   arguments. A proven inline selector can narrow a span. Otherwise
   check the entire reachable range, including when indirect writes
   can change a selector. Decline an uncheckable range.
2. Under the registry lock, authenticate the final
   [descriptor writes and copies](https://learn.microsoft.com/en-us/windows/win32/direct3d12/root-signature-version-1-1).
   A clamped image needs a managed SRV and a matching live generation,
   readable color format, plane, component mapping, mip and slice
   intervals and retained allocation. Every other use of the slot,
   including another stage, must qualify independently.
3. [Check the actual samplers](src/metal/native/view_lod.rs) under that
   same lock. Each reachable choice needs ordinary non-comparison
   sampling and authenticated metadata. For hardware sampling require
   packed limits, no border addressing and a maximum that reaches the
   relative image minimum. Ordinary
   [publication visibility](NATIVE_SAMPLER_VISIBILITY.md) still applies.
   The greatest required minimum per sampler row is only a shortcut for
   checking reach. Each lookup still reads its own value.
4. Direct heap images must match the requested type and start at mip
   zero. Keep the original ID. Fixed views starting at mip zero already
   carry the right minimum. For a later start, [copy the admitted table
   ranges](src/metal/native/tables.rs) into private storage and write
   `r` into that slot's low metadata word, preserving the upper word.
   Distinct slots in the same table can require different adjustments.

   An explicit [Texture2D descriptor](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/ns-d3d12-d3d12_tex2d_srv)
   has no array selector. For an array-backed 2D resource the runtime
   recognizes the existing view of layer zero only when the shader also
   asks for 2D. This follows the one-layer interpretation used by
   [vkd3d-proton](https://github.com/HansKristian-Work/vkd3d-proton/blob/master/libs/vkd3d/resource.c).
   The creation proof checks the backing array length, plane, mip interval,
   format, mapping and positive clamp. Submission checks the exact live
   publication, Metal parent, level and slice origins, swizzle and view ID.
   A separate witness keeps this case out of the single-image projection
   rule. The same view still fails when an array shader asks to reinterpret
   it. The physical test distinguishes the first two layers of a BC1 sRGB
   mip ramp and checks a shifted, swizzled fractional floor on RGBA32Float.
5. A fixed view can also use the existing
   [single-slice interpretation](NATIVE_SINGLE_SLICE.md). A 2D view can
   supply a one-layer array, or an array view selecting exactly one slice
   can supply a 2D image. Preserve its absolute mip and slice intervals
   and swizzle when publishing the sibling ID. These mismatches have
   no portable Direct3D result. Other users of a copied slot must accept
   all its changes. Exact matching types can use relative minima without
   extending the stages allowed to make a sibling view.
6. Leave holes and guest tables alone. Restore the original root images
   on retry. Check placement and aliases over the entire original view.
   Pin the allocation, views, pool slots and private tables through
   completion.

## Older exclusive fixed table pair

An older fragment without image links can still use its original packed
sampler path in one case. At graphics pipeline creation, inspect the
complete native plan and [check the original DXIL](src/metal/pipeline/dxil_hk.rs),
including on archive hits. Require one fixed sampled float image, ordinary
implicit samples without an instruction minimum and one fixed table
sampler. Aggregate flags alone cannot distinguish a sample from a sample
plus a gather. The module check limits handle consumers to known
operations and allows loads only on other bindings.

At submission require an integral resource minimum and exclusive use of
the sampler and its root parameter across participating stages. Apply
the same view and sampler checks. In a private copy of the selected
sampler slot, raise only the low 12 bits of the packed limits, in
units of 1/64 mip. The original Metal ID, bias
and other fields survive. This path reads the supplied bitcode without
source tools or a compiler invocation.

## Boundaries

* Negative and nonfinite resource minima decline. Sampled subnormals
  also decline. An empty mip interval requires format-aware
  out-of-bounds behavior and declines.
  On the hardware sampling path, an unreachable mip and border addressing
  also decline. The separate packed texel path retains its own rules.
* Indexed table images without a fixed slot, depth planes, untracked
  clamped SRVs and shared layouts without packed limits cannot use
  these paths. The proof adds no formats or filter modes.
* Linked ray dispatches use a separate global and local record layout.
  They have no ordinary compute stage proof or private table publication
  for these minima. Their packed filtering links grant no permission here.
* Loads and gathers have separate integer availability rules. Implicit
  derivatives still need suitable quad participation for defined results.
  For `GetDimensions` below `floor(r)`, §22.4.14 of the
  [functional specification](https://microsoft.github.io/DirectX-Specs/d3d/archive/D3D11_3_FunctionalSpec.htm)
  leaves the returned sizes unspecified. Both paths choose ordinary
  dimensions there. Sizes at `floor(r)` remain defined for nonempty
  intervals. The mip count must always describe the entire view.
  Thus querying just the count at level zero and then the array size at
  the last available level has defined results even with a positive floor.

## Public checks

The [fixed table tests](tests/gpu_native_bindings/view_lod/links.rs) check
the exact sampler links and generated lookup sites. Draws cover all four
sample operations, two independent pairs, two images sharing two samplers,
a static sampler, mixed table and direct heap selections, a computed
sampler range, a neighboring gather and two different relative minima in
one table. They include a missing sampler proof at recording, failures at
submission and repaired late copies. The rectangular
[BC7 mode 5](https://learn.microsoft.com/en-us/windows/win32/direct3d11/bc7-format-mode-reference)
sRGB case checks converted red within 0.002 and exact alpha at the minimum
and halfway to the next mip. The other readbacks check mip tags, queried
widths and counts, array layers, table restoration, aliasing and lifetime.

Run from the repository root on a Metal 4 Mac with the offline Metal
tools. Both the focused replay and the descriptor test compile the
checked-in DXIL from the [public fixtures](tests/fixtures/view_lod.hlsl)
and repeat the [draw checks](tests/gpu_native_bindings/view_lod.rs)
from loose and sealed caches. Confirm that all three processes ran on
a device. The focused loose player also retries the identical compute
request with an empty cache in the same namespace and must report the
missing key. The offline tests build six fixed table and fifteen direct
or linked shader variants for macOS, iOS and iOS Simulator. The device
readbacks below run on macOS.

The [heap fixtures](tests/fixtures/heap_lod.hlsl) and
[indexed readbacks](tests/gpu_native_bindings/view_lod/heap.rs) cover
shared and distinct samplers, late copies and retries, a computed range,
the two-tap column, offsets, layers, swizzles, fractional sampler endpoints
and nearest mip rounding. They check every pixel, padding and heap bytes.
Negative cases include conflicting consumers, missing proof, stale writes,
retirement, overlapping attachments and allocations, and unreachable
floors. The mixed layout test rejects a nonzero minimum without packed
limits. Run device archive reloads separately with API validation alone
on systems where GPU instrumentation prevents archive serialization.

The [query and sample tests](tests/gpu_native_bindings/view_lod/heap/dimensions.rs)
use a BC5 array whose red channel is zero at mip zero and one at mip
one. The expected result preserves the exact bits of the tested
fractional image minima between them, down to the smallest normal float.
A late alias checks that older links still refuse the fraction while
allowing the query and integral sample separately. Other controls use
two physical endpoints in one interval, adjacent floats at the upper
reach and nearest midpoint, a shifted fixed view, and a packed image
that can read above the shared sampler maximum.

The [direct operation tests](tests/gpu_native_bindings/view_lod/heap/operations.rs)
use [public DXIL inputs](tests/fixtures/image_minimum.hlsl). Three
`Texture2DArray<float4>` handles sample red from
[BC4_UNORM](https://learn.microsoft.com/en-us/windows/win32/direct3d10/d3d10-graphics-programming-guide-resources-block-compression)
arrays. Each gradient has two spatial components. There is no layer
derivative or instruction clamp. A tagged white mip and layer distinguish
each image's minimum from a shared sampler change. The query selects a
layer using only the two defined results described above. A square
16-texel footprint and sampler bias of −0.5 must preserve a half blend at
level 3.5. A separate volume makes the state classification
`DimensionAware` for two arrays sharing the same sampler. Only the array
without a gather can accept a minimum. Removing its positive permission
while keeping both packed links also forces refusal. Other cases cover
signed instruction biases, explicit levels, both filter paths, late repair,
nonuniform indexing and guarded output from a compute dispatch.

The [linked draws](tests/gpu_native_bindings/view_lod/heap/linked.rs)
read back amplification, mesh, hull, patch constant, domain and geometry
samples. Raising the patch image minimum above its sampler maximum
after recording must invalidate the draw. Increasing that sampler's
maximum lets the same list run. The vertex and mesh checks also cover
fixed arrays that need private relative minima while retaining their
exact texture type.

```sh
set -e
export CARGO_BUILD_JOBS=2 CARGO_TARGET_DIR="$PWD/target"
work=$(mktemp -d)
unset PORT_SHADER_COMPILER PORT_SHADER_FINGERPRINT AW2_SHADER_FINGERPRINT PORT_SHADER_BACKEND
export PORT_SHADER_CACHE="$work/shaders" PORT_PSO_CACHE="$work/psos"
export PORT_SHADER_CACHE_FALLBACK=0 PORT_PSO_CACHE_FALLBACK=0
export PORT_SHADER_MANIFEST=0 PORT_PSO_MANIFEST=0
export PORT_SHADER_MANIFEST_FALLBACK=0 PORT_PSO_MANIFEST_FALLBACK=0
export MTL_DEBUG_LAYER=1 MTL_SHADER_VALIDATION=1
export MTL_SHADER_VALIDATION_ENABLE_ERROR_REPORTING=1
export MTL_SHADER_VALIDATION_REPORT_TO_STDERR=1 MTL_SHADER_VALIDATION_ABORT_ON_FAULT=1
target_triple=aarch64-apple-darwin
cargo test --locked -p dxil-metal --lib --target "$target_triple" -- \
  wire::bindings --test-threads=1
cargo test --locked -p d3d12-metal --test gpu_native_bindings --target "$target_triple" -- \
  view_lod:: --test-threads=1
cargo test --locked -p d3d12-metal --test gpu_native_bindings --target "$target_triple" -- \
  --ignored --exact view_lod::links::offline view_lod::heap::operations::offline \
  --test-threads=1 --nocapture
cargo test --locked -p d3d12-metal --lib --target "$target_triple" -- \
  metal::native:: metal::pipeline::dxil_hk::tests:: \
  metal41_view_min_lod_creates_hardware_min_lod_view_when_enabled --test-threads=1
cargo test --locked -p d3d12-metal --test gpu_native_bindings --target "$target_triple" -- \
  --ignored --exact view_lod::cache_replay --test-threads=1 --nocapture
cargo test --locked -p d3d12-metal --test gpu_native_bindings --target "$target_triple" -- \
  --exact native_descriptor_submission --test-threads=1 --nocapture
```

For focused physical checks, keep the shell setup above and run the
native draw twice in separate processes. The second process should
report disk hits and zero conversions. The last test checks refusal
on the mixed layout and needs the reference converter.

```sh
PORT_SHADER_COMPILER=native PORT_SHADER_BACKEND=inprocess METAL_IRCONVERTER_DYLIB="$work/absent" \
  cargo test --locked -p d3d12-metal --test gpu_native_bindings --target "$target_triple" -- \
  --ignored --exact view_lod::physical --test-threads=1 --nocapture >"$work/seed.log" 2>&1
cat "$work/seed.log"
namespace=$(awk '/^namespace / {print $2}' "$work/seed.log")
test -n "$namespace"
PORT_SHADER_FINGERPRINT="$namespace" PORT_SHADER_BACKEND=cache-only \
  cargo test --locked -p d3d12-metal --test gpu_native_bindings --target "$target_triple" -- \
  --ignored --exact view_lod::physical --test-threads=1 --nocapture
PORT_SHADER_COMPILER=prefer-native PORT_SHADER_BACKEND=inprocess \
  cargo test --locked -p d3d12-metal --test gpu_native_bindings --target "$target_triple" -- \
  --ignored --exact view_lod::shared_layout --test-threads=1 --nocapture
```
