# Minimum mip levels on sampled views

The native DXIL renderer supports two ways to apply a positive integral
`ResourceMinLODClamp` in a fragment shader. Both keep the original mip
chain and guest descriptors. A nonzero minimum needs one of these proofs.

| Image and sampler | Where the minimum applies |
| --- | --- |
| Direct heap float `Texture2D` or `Texture2DArray` and direct heap sampler | Each ordinary sample reads its own image descriptor. Several images can share one sampler. |
| Fixed float `Texture2D` or `Texture2DArray` and exclusive fixed table sampler | A private copy of the sampler table carries the minimum for this draw. |

## Which level the shader samples

D3D12 moved the [resource clamp](https://microsoft.github.io/DirectX-Specs/d3d/ResourceHeaps.html#deprecated-resource-properties)
into the [SRV description](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/ns-d3d12-d3d12_tex2d_array_srv).
We use the numbering and order in the [Direct3D functional specification](https://microsoft.github.io/DirectX-Specs/d3d/archive/D3D11_3_FunctionalSpec.htm)
§§5.8 and 7.18. The sampler counts from the first mip of the view.
The resource minimum counts from mip zero of the allocation and applies
after the sampler limits. Microsoft [recommends leaving one of the two
fields at zero](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/ns-d3d12-d3d12_tex2d_srv).
When both are set, the fixed table path intersects the view with the
resource range. For a view starting at mip 2, a minimum of 4 therefore
selects at least view level 2. A minimum of 1 leaves this view unrestricted.

Let `r = max(0, ResourceMinLODClamp - MostDetailedMip)`. Require
`r < mip_count` and `r <= sampler_max`. Over that interval the two
clamps compose by replacing the sampler minimum with
`max(sampler_min, r)`. The sampler ID, filter, anisotropy,
maximum, bias and texture metadata all survive. The existing
[filter](../dxil-metal/src/native_dxil/texture/lod.metal) computes the
footprint at the original extent and applies the limits before rounding
or splitting the mip lookup. Array selection, spatial offsets and the
[anisotropic approximation](NATIVE_SAMPLER_LOD.md) are unchanged.

The [physical sampler](https://developer.apple.com/documentation/metal/mtlsamplerdescriptor/lodminclamp)
can clamp each explicit tap again. An integral new minimum cannot lie
inside the interval between adjacent integer taps. Existing fractional
sampler endpoints keep their shortened interpolation interval. A simple
per-tap clamp at a fractional boundary can change the answer. On a float
mip ramp on M3 Ultra, a physical minimum of 4.25 gave 4.5 for a fetch at
4.5 and 4.625 for the mean of separately requested levels 4 and 5.
Fractional **resource** minima remain unsupported.

[Metal texture view minLOD](https://developer.apple.com/documentation/metal/mtltextureviewdescriptor/minlod)
applies after the view offset. When the getter exists, the retained view
must report zero or the exact requested resource minimum. The latter is
redundant for the admitted taps. Availability of the API alone is
insufficient. An M3 Ultra exposed the descriptor but rejected a nonzero
hardware minimum under API validation. Both paths work with the
ordinary view on this device. The hardware view case needs separate
device verification.

## Direct heap selections

[Shader Model 6.6](https://microsoft.github.io/DirectX-Specs/d3d/HLSL_SM_6_6_DynamicResources.html)
allows shaders to select resources and samplers independently. For example,
two indices can select views with minima 0 and 2 and use one sampler with
a minimum of 0. A single replacement sampler cannot implement both lookups.
This path requires indices declared uniform. If the program varies such
an index without marking it nonuniform, the source result can be undefined.

Rebasing the view also changes filtering. The native anisotropic filter
limits the tap count by the major span measured in original texels. A
gradient spanning 2 by 0.5 texels uses two taps at anisotropy 2. Starting
the view two mips later reduces those spans by four and leaves one tap,
even on a power-of-two image. On M3 Ultra a bright column centered between
the two taps gave 0.875 at the resource floor. The rebased lookup gave 1.
This checks the native approximation. Direct3D permits implementation
differences in anisotropic filtering.

### Compiler and cache proof

* [Inspect every surviving handle use](../dxil-metal/src/native_dxil/heap_lod.rs)
  before emitting Metal. A qualifying image row is a uniform, direct
  heap float 2D or 2D-array SRV. Every consumer must be an ordinary
  `dx.op.sample` (60) with no instruction minimum and a qualifying direct
  heap sampler. A second operation such as a gather or dimension query
  disqualifies that row even if the aggregate access flags look identical.
  Other rows can qualify independently.
* The sampler row must also be uniform and carry positive evidence for
  the footprint calculation (`ImplicitGradient`, `BiasedGradient` or
  `DimensionAware`) and the absence of an instruction clamp. A sampler
  can have other users that satisfy these constraints. Guarded selections,
  comparison samplers and rows requiring zero bias do not qualify.
* [Emit the minimum](../dxil-metal/src/native_dxil/texture/lod.rs) only for
  proven rows. Read the low 32 bits of the selected image's metadata as
  a float in the packed sampler path. Apply the larger lower endpoint
  before choosing mips. The view starts at resource mip zero, so the
  value is already relative to the view. Keep the original derivatives,
  spatial taps, offsets, layer, bias and sampler. The unpacked sampler
  branch remains available for zero resource minima.
* Each proven image records all its sampler row numbers. Number the
  original stage plan from zero, counting inline constants even though
  submission skips their descriptor checks. The JSON report calls this list
  `heap_lod_sampler_rows`. An empty list supplies no heap permission.
* The [binding wire format](../dxil-metal/src/wire/bindings.rs) uses
  wrapper tag 16 only for a nonempty link stream around an existing
  native DXIL plan. Each linked image also requires kind 19 with
  parameter 2 or 7 for the two shapes. Its stream entry identifies the
  image row and a nonempty, strictly increasing list of sampler rows.
  Each sampler ordinal carries its bitwise complement. The reader checks
  both markers, lengths, row order, complements, indices, complete stream
  consumption and the underlying plan's ordinary rules. Stage and
  reflection must describe a fragment entry. Both cache load and live
  recording check the linked row contracts. The standalone descriptor
  check still rejects a nonzero minimum because it cannot see the paired
  samplers or retained image.
* Legacy plans retain their exact encodings and restrictions. An older
  reader rejects the new tags. Loading or re-exporting an old library,
  even one with matching sample flags, cannot confer the new proof.
  The compiler namespace changes with the lowering. Regenerate libraries
  to use this path. The guest slot remains 24 bytes.

### Submission

1. Resolve each resource and sampler selection against the recorded root
   arguments. A proven inline selector can narrow a span. Otherwise check
   the full reachable range, including when indirect writes can change a
   selector. Decline if the range cannot be validated. Never infer a
   choice from mutable buffer contents.
2. Under the registry lock, check the final descriptor writes and copies.
   A clamped image requires the exact managed generation and publication,
   readable color format, matching 2D or array type, plane, swizzle, mip
   and slice intervals and retained allocation. The slot carries no mip
   offset, so a nonzero minimum requires `MostDetailedMip == 0`. Keep
   the published texture ID and the entire original subresource span for
   alias, placement and lifetime checks. Every other consumer of the
   same slot, including another stage, must qualify independently.
3. After ordinary sampler validation, [check all linked selections](src/metal/native/view_lod.rs)
   under the same lock. Each reachable sampler needs authenticated packed
   limits, ordinary non-comparison sampling, no border addressing and a
   maximum that reaches the image minimum. Taking the greatest required
   minimum per sampler row makes this last check cheaper. That number is
   never sent to the shader. Sampler publication visibility and resource
   pins through completion still apply. No heap entry or selector changes.

## Exclusive fixed table pair

* At graphics pipeline creation, [inspect the complete native binding
  plan](src/metal/native/view_lod.rs) and [check the original fragment
  module](src/metal/pipeline/dxil_hk.rs). Require one fixed sampled
  float `Texture2D` or `Texture2DArray` binding, ordinary implicit samples without an
  instruction minimum, and one fixed table sampler. A sample plus a gather
  can have exactly the same saved binding rows as a sample alone. The
  module check limits handle consumers to known operations, including
  loads on other bindings. This same check runs on archive hits. It
  reads bitcode already supplied to the pipeline and needs no source
  tools, compiler invocation or new artifact identity.
* At submission, check every participating stage. The sampler must be
  exclusive to this pair, and its root parameter must have no other user.
  The shader may sample repeatedly and vary the layer. The packed limits
  must agree with the final physical sampler and pass ordinary
  [visibility](NATIVE_SAMPLER_VISIBILITY.md) and comparison checks.
  A shared layout with no packed limits cannot qualify.
* Resolve the final [volatile writes and copies](https://learn.microsoft.com/en-us/windows/win32/direct3d12/root-signature-version-1-1)
  under the registry lock. Require a managed SRV and verify its generation,
  format, plane, component mapping, clamp, mip and slice intervals against
  the retained view and allocation. Matching 2D and array views keep
  their original texture IDs. The [single-image interpretation](NATIVE_SINGLE_SLICE.md)
  also permits a 2D view as a one-layer array, or an array view of
  exactly one selected slice as a 2D image. Only these mismatches need
  a sibling view. Each retains the same absolute mip and slice ranges
  and swizzle. Neither mismatch has a portable Direct3D result.
* Raise only the low 12 bits of the packed limits, in units of 1/64 mip.
  Publish the selected sampler slot in private storage. Leave holes and
  other draws alone. Restore the original root images on a retry. Keep
  placement and alias checks over the entire original range. Pin the
  allocation, views, pool slots and private tables through completion.

## Boundaries

* A minimum beyond the last view level requires format-aware out-of-bounds
  behavior. A minimum above the physical sampler maximum can override
  that maximum in Direct3D, but the retained sampler cannot reach it.
  Both cases decline. Border addressing also declines because clamped
  border accesses have separate out-of-bounds rules.
* Loads and gathers have integer availability rules. Comparison, a load
  on the clamped binding, a gather, an unknown handle consumer or an
  ambiguous pairing cannot use either path. Static samplers, depth
  planes and untracked clamped SRV bytes also decline.
* On the fixed path dimension queries keep the view's original mip count.
  Below the minimum, §22.4.14 permits either the ordinary dimensions or the
  out-of-bounds dimensions. The native path keeps the ordinary sizes.
  Tests exercise that choice. Implicit derivatives still require suitable
  quad participation for defined results.

## Public checks

Run from the repository root on a Metal 4 Mac with the offline Metal
tools. The descriptor test builds the [public fixtures](tests/fixtures/view_lod.hlsl)
and repeats the [draw checks](tests/gpu_native_bindings/view_lod.rs) from
loose and sealed caches. Confirm that all three processes ran on a device.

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

```sh
export CARGO_BUILD_JOBS=2 CARGO_TARGET_DIR="$PWD/target"
export MTL_DEBUG_LAYER=1 MTL_SHADER_VALIDATION=1
export MTL_SHADER_VALIDATION_ENABLE_ERROR_REPORTING=1
export MTL_SHADER_VALIDATION_REPORT_TO_STDERR=1 MTL_SHADER_VALIDATION_ABORT_ON_FAULT=1
target_triple=aarch64-apple-darwin
cargo test --locked -p dxil-metal --lib --target "$target_triple" -- \
  wire::bindings --test-threads=1
cargo test --locked -p d3d12-metal --test gpu_native_bindings --target "$target_triple" -- \
  --exact view_lod::heap::proof_follows_all_handle_uses --test-threads=1
cargo test --locked -p d3d12-metal --lib --target "$target_triple" -- \
  metal::native:: metal::pipeline::dxil_hk::tests:: \
  metal41_view_min_lod_creates_hardware_min_lod_view_when_enabled --test-threads=1
cargo test --locked -p d3d12-metal --test gpu_native_bindings --target "$target_triple" -- \
  --exact native_descriptor_submission --test-threads=1 --nocapture
```

For a shorter physical run and a separate mixed layout refusal check,
use fresh private caches. The second command needs the reference converter.

```sh
work=$(mktemp -d)
export PORT_SHADER_CACHE="$work/shaders" PORT_PSO_CACHE="$work/psos"
export PORT_SHADER_CACHE_FALLBACK=0 PORT_PSO_CACHE_FALLBACK=0
export PORT_SHADER_MANIFEST=0 PORT_PSO_MANIFEST=0
export PORT_SHADER_MANIFEST_FALLBACK=0 PORT_PSO_MANIFEST_FALLBACK=0
PORT_SHADER_COMPILER=native PORT_SHADER_BACKEND=inprocess METAL_IRCONVERTER_DYLIB="$work/absent" \
  cargo test --locked -p d3d12-metal --test gpu_native_bindings --target "$target_triple" -- \
  --ignored --exact view_lod::physical --test-threads=1 --nocapture
PORT_SHADER_COMPILER=prefer-native PORT_SHADER_BACKEND=inprocess \
  cargo test --locked -p d3d12-metal --test gpu_native_bindings --target "$target_triple" -- \
  --ignored --exact view_lod::shared_layout --test-threads=1 --nocapture
```
