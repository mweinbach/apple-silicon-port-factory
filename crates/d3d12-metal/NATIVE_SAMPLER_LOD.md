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
* Effective anisotropy retains Metal's spatial footprint for unbiased implicit
  samples and explicit gradients. The stage must exclude sampled 1D and 3D
  views because the plan does not pair every texture with a sampler. The
  source permits approximations to the footprint and latitude for cube maps.
  No particular tap pattern is promised.
* Effective anisotropy with implicit bias or an instruction minimum declines.
  With an 8 by 1 footprint, a 2× limit and instruction bias +1, an M3 Ultra
  selected mip 2 where bias after the D3D ratio limit gives mip 3.
  Explicit gradients still require zero sampler bias. A gradient anywhere
  in the uses of a slot keeps this requirement. A gather uses its fixed mip.

The bridge keeps [Metal's sampler bias](https://developer.apple.com/documentation/metal/mtlsamplerdescriptor/lodbias)
at zero. Its documented S4.6 precision cannot carry every D3D bias. In a
separate M3 Ultra render probe, changing that property from −1 to 0 to +1
changed the descriptor getter but left the sampled mip unchanged for an
8 by 1 footprint. The probe used a full mip chain with a distinct constant
color per level, linear minification, magnification and mip filtering,
and anisotropy limits of 1 and 2.

## Precision and empty intervals

The [Metal shading language](https://developer.apple.com/metal/Metal-Shading-Language-Specification.pdf)
provides an unclamped implicit LOD, explicit levels, comparison sampling and
format-aware out-of-bounds reads. On an M3 Ultra a direct fractional fetch
lost a 1/256 mip step, an exact nearest midpoint selected the lower mip, and
an empty minimum clamp could still return a real texel.

For a proven sampler, the native explicit-level path rounds nearest midpoints
up. For linear mips it blends neighboring filtered levels in float. When a
physical clamp lies inside that interval, interpolation ends at the exact
clamp. This can cost a second fetch. Integral levels and exact endpoints
need one. Plain unbiased implicit lookups retain hardware sampling.

For `Sample`, `SampleBias` and the supported `SampleGrad` shapes, an instruction
minimum is interpreted as intersecting the sampler interval and the visible
mip interval, all in view-relative units. A lower bound strictly above the
upper bound is empty (D3D11.3 §§5.8.5 and 5.9.4.5.4). The comparison
precedes rounding and also applies to uniform lookups. A clamped isotropic
gradient uses the scaled spatial derivative lengths at the first view
level. For implicit lookups,
the compiler evaluates derivatives before the per-lane empty test. Existing
quad participation and descriptor selection rules still apply. A spatial
temporary missing on a skipped lane or an unmarked divergent resource index
can leave the source result unspecified.

An empty interval reads outside the actual Metal view. This preserves absent
components and component mapping, including a missing alpha of one. A null
view retains its separate D3D result. An ordinary sampler without an instruction
minimum still selects an available mip. Comparison instructions with a
per-instruction minimum and nonzero resource-relative clamps remain unsupported.

## Slots and compatibility

The descriptor stays 24 bytes. Its Metal ID, zero texture ID and low 32 bits
of metadata (the original float bias) retain their meanings. Strict native
heaps and private native replay can additionally use the upper 32 bits.

| Bits of the upper word | Meaning |
| --- | --- |
| 31–24 | `a1` linear mips, `a2` effective anisotropy, `a3` nearest mips |
| 23–12 | Maximum LOD in units of 1/64 |
| 11–0 | Minimum LOD in units of 1/64 |

Zero means no extension. The packed form requires matching spatial filters.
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

Sampler resource kind 17 requires a positive operation and a yes/no
instruction-clamp proof in every cached row. The plan version, mip links
and row width stay independent. Older readers reject the new kind. Older
kind 14 stays legacy on re-export. Without the proof, admission excludes
new bias and effective anisotropy. Old ordinary DXIL fragment entries that
could contain the former unchecked uniform clamp need rebuilding. A
missing requirement never proves that an interval is nonempty.

## Reproduction

The project-authored HLSL fixtures give their DXC commands on the first
lines. Run with private shader and PSO cache directories. The hardware tests
need Metal 4, the offline Xcode Metal tools and, for mixed or reference
replay, Metal Shader Converter.

```sh
export CARGO_BUILD_JOBS=2 MTL_DEBUG_LAYER=1 MTL_SHADER_VALIDATION=1
export MTL_SHADER_VALIDATION_ENABLE_ERROR_REPORTING=1
export MTL_SHADER_VALIDATION_REPORT_TO_STDERR=1 MTL_SHADER_VALIDATION_ABORT_ON_FAULT=1
cache=$(mktemp -d)
export PORT_SHADER_CACHE="$cache/shaders" PORT_PSO_CACHE="$cache/psos"
export PORT_SHADER_CACHE_FALLBACK=0 PORT_PSO_CACHE_FALLBACK=0
export PORT_SHADER_MANIFEST=0 PORT_PSO_MANIFEST=0
t=aarch64-apple-darwin
cargo test --locked -p dxil-metal --lib --target "$t" -- wire::bindings sampler_lod --include-ignored --test-threads=1
cargo test --locked -p d3d12-metal --test gpu_native_bindings --target "$t" native_descriptor_submission -- --test-threads=1 --nocapture
PORT_SHADER_COMPILER=prefer-native PORT_SHADER_BACKEND=inprocess cargo test --locked -p d3d12-metal --test gpu_native_bindings --target "$t" shared_sampler_layout -- --ignored --test-threads=1
cargo test --locked -p d3d12-replay --test gpu_dispatch --target "$t" anisotropic_sampler_round_trip -- --ignored --test-threads=1 --nocapture
```

The descriptor test repeats cold, loose cache-only and sealed cache-only
readbacks. Replay records actual reference bytes and also checks independent
mip colors, untouched bytes and negative controls. On the tested M3 Ultra
the reference conversion ignored a −0.5 sampler bias on explicit levels.
The comparison against that capture must report a mismatch when native
returns the D3D values. The test retains both results.
