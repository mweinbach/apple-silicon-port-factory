# Native DXIL sampler filtering and LOD

The native compiler records how each sampler can be used. Submission checks
the final descriptor, including copies and replacements made after recording.
A static sampler goes through the same checks. A successful translation alone
cannot establish that a particular sampler is admissible.

## Filtering

[D3D12 sampler descriptions](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/ns-d3d12-d3d12_sampler_desc)
specify the anisotropy limit. The [D3D11.3 functional specification](https://microsoft.github.io/DirectX-Specs/d3d/archive/D3D11_3_FunctionalSpec.htm)
describes mip selection, filtering and bias in §§7.18.10–13 and 22.4.15–20.

* Filters `0x55` and `0xd5` use linear minification, magnification and mip
  filtering, the actual [Metal anisotropy limit](https://developer.apple.com/documentation/metal/mtlsamplerdescriptor/maxanisotropy)
  and, for comparison, the D3D comparison function. Limit 1 is isotropic.
  The supported limits are 1, 2, 4, 8 and 16. On an M3 Ultra, a sampler
  reporting 3 chose the same footprint as 4 on a discriminating mip chain.
  The same upward rounding occurred between 4 and 8 and between 8 and 16.
  The reported state alone cannot establish those intermediate limits.
* The bridge does not advertise the [optional point-mip anisotropic feature](https://microsoft.github.io/DirectX-Specs/d3d/VulkanOn12.html#anisotropic-sampler-with-mip-point).
  Its filters, reduction modes, malformed bit patterns and unrepresentable
  border colors still decline. Ordinary nearest-mip filtering is independent.
* `SampleLevel` and `SampleCmpLevelZero` are isotropic even with an anisotropic
  sampler. The compiler adds the descriptor bias once to the supplied level
  or zero. An implicit isotropic lookup with bias starts from the unclamped
  spatial LOD. `SampleBias` adds its instruction bias after the sampler bias.
  Comparison blends the results of the depth tests.
* [`SampleGrad`](https://learn.microsoft.com/en-us/windows/win32/direct3dhlsl/dx-graphics-hlsl-to-samplegrad)
  supplies spatial derivatives independently at each invocation. Implicit
  samples obtain them from the quad. Array selection, constant texel offsets
  and the comparison reference stay outside that calculation. A gather uses
  its fixed mip.

The bridge keeps [Metal's sampler bias](https://developer.apple.com/documentation/metal/mtlsamplerdescriptor/lodbias)
at zero. Its documented S4.6 precision cannot carry every D3D bias. In a
separate M3 Ultra render probe, changing that property from −1 to 0 to +1
changed the descriptor getter but left the sampled mip unchanged for an
8 by 1 footprint. The probe used a full mip chain with a distinct constant
color per level, linear minification, magnification and mip filtering,
and anisotropy limits of 1 and 2.

## Spatial filtering

The [native MSL helpers](../dxil-metal/src/native_dxil/texture/lod.metal)
use the actual dimensions of the first visible mip. An isotropic lookup
uses the longer of the two scaled differences. Keeping squared lengths
through the logarithm preserves exact half levels such as the LOD of a
unit diagonal. Logical 1D lines ignore the synthetic row. Volumes include
the depth differential. Both use isotropic LOD even when the same sampler
also filters a 2D image anisotropically. Cubes project onto the primary
face, including the change along its major coordinate, and use trilinear
filtering with an anisotropic sampler as permitted by §7.18.13. Metal
handles addressing and the cube edges at each sampled level.

For effective anisotropy on a 2D image or array layer, the compiler uses
the following approximation to §7.18.11.

1. Work in texels. For two finite, nonparallel, nonperpendicular differences,
   find the principal axis and squared major length of their ellipse.
   Scale both by a common power of two during this calculation. Parallel,
   perpendicular and single nonzero differences use the longer input.
   Two zeros give a single tap and negative infinite LOD. With nonfinite
   differences the helper skips the ellipse and avoids converting a
   nonfinite ratio to an integer.
2. Let `M` be the major length, `A` the absolute determinant and `N`
   the sampler limit. The minor length is `m = max(A/M, M/N)`. The LOD
   starts at `log2(m)`. Retain negative LOD so a subsequent positive bias
   can still reach the most detailed mip.
3. Take `ceil(clamp(min(M/m, M), 1, N))` equally weighted taps at the
   centers of equal subdivisions along the original major axis. Reducing
   the count when the minor length is subtexel avoids extra taps during
   magnification. Add sampler bias, then any per-pixel instruction bias,
   to LOD. Apply the clamps before selecting levels. Keep the tap
   locations independent of those adjustments.

For example, an 8 by 1 footprint limited to 2× gives a minor length of
4, LOD 2 and two taps spaced four base texels apart. Bias −0.5 selects
LOD 1.5 with that same spacing. Scaling the gradients would move the taps.
In an M3 Ultra probe, using a hardware instruction bias of +1 on this
footprint selected mip 2 where the D3D order gives mip 3.

The source permits approximations to the ellipse and leaves latitude in
the anisotropic filter. The tap placement above is the native compiler's
choice. A different conforming implementation can return different colors
on spatially varying data. Mip ramps and directional steps test separate
properties. Neither implies bitwise agreement for arbitrary imagery.

## Precision and empty intervals

The [Metal shading language](https://developer.apple.com/metal/Metal-Shading-Language-Specification.pdf)
provides an unclamped implicit LOD, explicit levels, comparison sampling and
format-aware out-of-bounds reads. On an M3 Ultra a direct fractional fetch
lost a 1/256 mip step, an exact nearest midpoint selected the lower mip, and
an empty minimum clamp could still return a real texel.

With packed limits, even a plain implicit lookup rounds nearest midpoints
up. For linear mips the shader blends neighboring filtered levels in float.
When a physical clamp lies inside that interval, interpolation ends at the
exact clamp. Nearby finite endpoints have an exact difference and use a
fused multiply-add. Separate weighted products handle distant endpoints,
including opposite signs where subtraction could overflow. Keep finite
results within the input range and preserve constant colors, as required
by §7.18.16. Each spatial tap costs one filtered fetch at an integral level
or exact endpoint and up to two elsewhere. At 16× this can require 32
fetches. The tests establish results without measuring a frame-time cost.

For `Sample`, `SampleBias` and `SampleGrad`, an instruction
minimum is interpreted as intersecting the sampler interval and the visible
mip interval, all in view-relative units. A lower bound strictly above the
upper bound is empty (D3D11.3 §§5.8.5 and 5.9.4.5.4). The comparison
precedes rounding and also applies to uniform lookups. Only physical
sampler clamps shorten the interpolation interval. For implicit lookups
the compiler evaluates derivatives before the per-lane empty test. Existing
quad participation and descriptor selection rules still apply. A spatial
temporary missing on a skipped lane or an unmarked divergent resource index
can leave the source result unspecified.

An empty interval reads outside the actual Metal view. This preserves absent
components and component mapping, including a missing alpha of one. A null
view retains its separate D3D result. An ordinary sampler without an instruction
minimum still selects an available mip. Comparison instructions with a
per-instruction minimum remain unsupported.

A [resource minimum](NATIVE_VIEW_LOD.md) belongs to the
image. Fixed table and direct heap samples can share a sampler across
images with different minima. For eligible samples the compiler records all
sampler rows used with each image. The queue checks the final views and
samplers. The shader applies each image's own minimum before splitting
the filter across levels. A fixed table can privately adjust the minimum
for the first visible mip. A direct heap requires a matching 2D or 2D
array view starting at mip zero. Fractional minima require a library that
preserves the floating request separately from physical tap endpoints.
Older entries without sampler links still reject a nonzero minimum on
the heap path. A separate legacy check can raise the minimum on a
private copy of an exclusive table sampler to an integral resource floor.

## Slots and compatibility

The descriptor stays 24 bytes. It carries the Metal sampler ID and the
original float bias in the low 32 metadata bits. Strict native heaps and
private native replay can additionally use the upper 32 metadata bits.
The separate texture ID field is zero for shared samplers. Strict native
code also checks spatial filter information there for
[packed cube filtering](NATIVE_CUBE_FILTER.md).

| Bits of the upper word | Meaning |
| --- | --- |
| 31–24 | `a1` linear mips, `a3` nearest mips, `b2` / `b4` / `b8` / `c0` linear mips with 2× / 4× / 8× / 16× anisotropy |
| 23–12 | Maximum LOD in units of 1/64 |
| 11–0 | Minimum LOD in units of 1/64 |

Zero means no extension. Reject the former `a2` tag because it omitted
the actual limit. Any packed limits must agree with the live sampler
description. The packed form requires matching spatial filters.
Endpoints outside 0 through 31 saturate beyond distinguishable D3D view levels.
Negative maxima decline because an instruction minimum can distinguish them.
Interior endpoints must already be exactly representable. Nearest mips need
integer endpoints. Comparison samplers also need integer endpoints for
the new paths. A fractional endpoint can round its comparison to UNORM8
before the shader can apply the intended mip weights. A managed write records
the description alongside its exact bytes. Raw entries require unambiguous
facts for the encoded identity. The independent [sampler visibility check](NATIVE_SAMPLER_VISIBILITY.md)
still runs after these checks. Projected mip access still requires a
zero-bias ordinary sampler, matching spatial filters and an unclamped range
covering the selected mip and rebased zero.

MSC and mixed heaps retain the original zero upper word. Native submission
requires the extension for effective anisotropy or nonzero sampler bias.
With a zero upper word, a clamped native instruction requires independent
proof of unrestricted isotropic linear mip filtering and zero bias. Other
ordinary zero-word samples retain their existing hardware mip selection.
The two static table layouts are cached separately. Timed replay restores
the selected table and refreshes managed native writes between completed
submissions.

The [binding wire format](../dxil-metal/src/wire/bindings.rs) records
sampler capabilities independently of the enclosing plan version. Row
width and mip links stay unchanged.

| Sampler kind | Parameter | Required evidence |
| --- | --- | --- |
| 14 | 0 | Legacy. Preserve missing clamp information on re-export. Decline bias and effective anisotropy without that proof. Old ordinary fragment programs that might contain unchecked clamps require rebuilding. |
| 17 | 0 | Positive operation and explicit yes/no instruction-clamp bits. Existing `zero_bias` restrictions and the old implicit anisotropy restrictions still apply. New level-only programs can also use this kind. |
| 18 | 0 | Footprint bit `0x80` plus a gradient, implicit or instruction-bias operation code (`4`, `8` or `16`) and the clamp bits. These programs can bias the limited footprint. |
| 18 | 1 | `DimensionAware` needs `0x9c` and the clamp bits. Each lookup handles its own dimension. This stronger proof covers all operations of each used sampler in a stage sampling a line or volume. |

For kinds 17 and 18 the clamp bits are `0x20` for absent and `0x40`
for present. Comparison is a separate bit. Unknown combinations fail
decoding. The stage contract does not pair each texture with a sampler.
If a stage samples any line or volume, effective anisotropy therefore
requires the dimension proof even on another sampler. This protects
libraries predating the dimension handling, including kind 18 parameter 0.

## Reproduction

The project-authored HLSL fixtures give their DXC commands on the first
lines. Run with private shader and PSO cache directories. The hardware tests
need Metal 4, the offline Xcode Metal tools and, for mixed or reference
replay, Metal Shader Converter.

```sh
export CARGO_BUILD_JOBS=2 CARGO_TARGET_DIR="$PWD/target"
export MTL_DEBUG_LAYER=1 MTL_SHADER_VALIDATION=1
export MTL_SHADER_VALIDATION_ENABLE_ERROR_REPORTING=1
export MTL_SHADER_VALIDATION_REPORT_TO_STDERR=1 MTL_SHADER_VALIDATION_ABORT_ON_FAULT=1
cache=$(mktemp -d)
export PORT_SHADER_CACHE="$cache/shaders" PORT_PSO_CACHE="$cache/psos"
export PORT_SHADER_CACHE_FALLBACK=0 PORT_PSO_CACHE_FALLBACK=0
export PORT_SHADER_MANIFEST=0 PORT_PSO_MANIFEST=0
export PORT_SHADER_MANIFEST_FALLBACK=0 PORT_PSO_MANIFEST_FALLBACK=0
t=aarch64-apple-darwin
cargo test --locked -p dxil-metal --lib --target "$t" -- wire::bindings sampler_lod --include-ignored --test-threads=1
PORT_SHADER_COMPILER=native PORT_SHADER_BACKEND=inprocess cargo test --locked -p d3d12-metal --test gpu_native_bindings --target "$t" -- anisotropy::sampler_gradients --ignored --test-threads=1
cargo test --locked -p d3d12-metal --test gpu_native_bindings --target "$t" -- --exact native_descriptor_submission --test-threads=1 --nocapture
PORT_SHADER_COMPILER=prefer-native PORT_SHADER_BACKEND=inprocess cargo test --locked -p d3d12-metal --test gpu_native_bindings --target "$t" -- shared_sampler_layout --ignored --test-threads=1
cargo test --locked -p d3d12-replay --test gpu_dispatch --target "$t" -- anisotropic_sampler_round_trip --ignored --test-threads=1 --nocapture
```

The descriptor test repeats cold, loose cache-only and sealed cache-only
readbacks. [Gradient tests](tests/gpu_native_bindings/anisotropy.rs) check
negative and positive bias, 1/256 steps, parallel and sheared derivatives,
tap direction, offsets, comparison filtering and late edits. The
[mixed-dimension draw](tests/gpu_native_bindings/anisotropy/dimensions.rs)
uses a shared sampler across a line, a volume, an array and two cube
views. Downgrading its cached proof must fail before touching the outputs.

[Replay](../d3d12-replay/tests/support/anisotropy.rs) records actual
reference bytes and checks independent mip colors, untouched bytes and
negative controls. On the tested M3 Ultra the reference conversion
ignored a −0.5 sampler bias on both explicit levels and gradients. For
the 8 by 1 gradient, limit 2 and red `10 + mip`, the recorded value was
12 and the D3D expectation was 11.5. The test checks reference
reproduction and native results separately and requires the CLI's exact
comparison to report each mismatch.
