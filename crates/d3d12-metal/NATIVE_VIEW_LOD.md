# Minimum mip levels on sampled array views

The native DXIL renderer can honor a positive integral
`ResourceMinLODClamp` on a fixed color array sampled by a fragment shader.
It keeps the original mip chain and applies the minimum in the draw's
private sampler table. The compiler, cache format and guest descriptors
stay unchanged. The ordinary descriptor check still rejects a nonzero
minimum outside this case.

## Which level the shader samples

D3D12 moved the [resource clamp](https://microsoft.github.io/DirectX-Specs/d3d/ResourceHeaps.html#deprecated-resource-properties)
into the [SRV description](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/ns-d3d12-d3d12_tex2d_array_srv).
We use the numbering and order in the [Direct3D functional specification](https://microsoft.github.io/DirectX-Specs/d3d/archive/D3D11_3_FunctionalSpec.htm)
§§5.8 and 7.18. The sampler counts from the first mip of the view.
The resource minimum counts from mip zero of the allocation and applies
after the sampler limits. Microsoft [recommends leaving one of the two
fields at zero](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/ns-d3d12-d3d12_tex1d_srv).
When both are set, this implementation intersects the view with the
resource range. For a view starting at mip 2, a minimum of 4 therefore
selects at least view level 2. A minimum of 1 leaves this view unrestricted.

Let `r = max(0, ResourceMinLODClamp - MostDetailedMip)`. Require
`r < mip_count` and `r <= sampler_max`. Over that interval the two
clamps compose by replacing the sampler minimum with
`max(sampler_min, r)`. The renderer changes only the low 12 bits of the
packed limits, in units of 1/64 mip. The sampler ID, filter, anisotropy,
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
hardware minimum under API validation. The private table works with the
ordinary view on this device. The hardware view case needs separate
device verification.

## What establishes the pairing

* At graphics pipeline creation, [inspect the complete native binding
  plan](src/metal/native/view_lod.rs) and [check the original fragment
  module](src/metal/pipeline/dxil_hk.rs). Require one fixed sampled
  float `Texture2DArray` binding, ordinary implicit samples without an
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
  the retained view and allocation. Keep a matching array. For a 2D view
  of exactly one image, the existing [single-image interpretation](NATIVE_SINGLE_SLICE.md)
  can supply a one-layer sibling with the same mip range and swizzle.
  This dimension mismatch has no portable Direct3D result.
* Publish the selected sampler slot in private storage. Leave holes and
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
  ambiguous pairing cannot use this path. Dynamic descriptor selection,
  static samplers, depth planes and untracked SRV bytes also decline.
* Dimension queries keep the view's original mip count. Below the
  minimum, §22.4.14 permits either the ordinary dimensions or the
  out-of-bounds dimensions. The native path keeps the ordinary sizes.
  Tests exercise that choice. Implicit derivatives still require suitable
  quad participation for defined results.

## Public checks

Run from the repository root on a Metal 4 Mac with the offline Metal
tools. The descriptor test builds the [public fixtures](tests/fixtures/view_lod.hlsl)
and repeats the [draw checks](tests/gpu_native_bindings/view_lod.rs) from
loose and sealed caches. Confirm that all three processes ran on a device.

```sh
export CARGO_BUILD_JOBS=2 CARGO_TARGET_DIR="$PWD/target"
export MTL_DEBUG_LAYER=1 MTL_SHADER_VALIDATION=1
export MTL_SHADER_VALIDATION_ENABLE_ERROR_REPORTING=1
export MTL_SHADER_VALIDATION_REPORT_TO_STDERR=1 MTL_SHADER_VALIDATION_ABORT_ON_FAULT=1
target_triple=aarch64-apple-darwin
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
