# Precision of packed float cube samples

Strict native DXIL filters linear samples of `R11G11B10_FLOAT` cubes and
cube arrays in float. This fixes a case where native and Metal Shader
Converter (MSC) used to agree on an incorrect result. It costs extra
texture reads. Both strict image comparisons below still fail.

## A result with a known answer

Use a matching float cube view, explicit level zero and direction
`(1, 0, 0)`. Give the 2×2 positive X face two identical rows.

| Column | Packed word | Red | Green | Blue |
| --- | --- | ---: | ---: | ---: |
| Left | `0x7fc003ff` | 1.984375 | 0 | 1.96875 |
| Right | `0x4fde023f` | 127/8192 | 1 | 63/2048 |

The horizontal weight is exactly one half. Green measures it directly.
Both products and their sum are exactly representable in binary32. The
answer is **(1 − 2⁻¹⁴, 0.5, 1 − 2⁻¹², 1)**. There is no seam, derivative,
fractional mip, arithmetic reduction or store conversion in this test.
[Direct3D §7.18.16.2](https://microsoft.github.io/DirectX-Specs/d3d/archive/D3D11_3_FunctionalSpec.htm#TextureFilteringArithmeticPrecision)
requires floating point filter arithmetic even for narrow float formats.

On M3 Ultra the old native hardware sample returned (1, 0.5, 1, 1).
MSC did the same in a matching dispatch with one contributing sample of
unit weight. The result is consistent with intermediate rounding to half.
That observation does not identify the internal hardware implementation.
Allocating a real RGBA32Float cube and uploading independently decoded
texels fixed this example for both producers. Integer reads and point
samples at texel centers also recovered the exact values on the original
packed allocation. The new native path uses integer reads and passes the
example. In a separate 40-case matrix the old build failed all 12 packed
linear cases. The new build passed all 40, including spatial point and
expanded-format controls, both view shapes and static and late samplers.
An independent [round toward zero](https://microsoft.github.io/DirectX-Specs/d3d/archive/D3D11_3_FunctionalSpec.htm#FloatConversion)
encoder gives RGB codes (959, 896, 479) for the answer and (960, 896, 480)
for the old result.

## Filtering and its limits

* [Lowering](../dxil-metal/src/native_dxil/texture/lod.rs) computes the
  existing requested LOD, including derivatives and bias, before the
  format decision. It preserves array selection, null behavior and the
  instruction minimum including the empty interval case. Integer reads
  bypass physical sampler clamps, so clamp once to the effective visible
  interval. Nearest mip breaks a half tie upward. Linear mip interpolates
  the actual adjacent integer levels at the full remaining fraction,
  including fractional endpoints.
* [The cube helper](../dxil-metal/src/native_dxil/texture/cube.metal)
  projects onto the major face with Z, Y, X tie priority, converts to
  texel centers and rounds to the nearest 1/256 texel. It uses the
  selected view's width at each level. [Metal cube reads](https://developer.apple.com/metal/Metal-Shading-Language-Specification.pdf#page=261)
  take integer coordinates, face, optional array element and level. They
  retain the view's format, mapping and relative mip and slice origins.
* Carry an off-face tap to the adjacent face, reversing the along-edge
  index when required. Even a one-texel face can spill. At corners share
  the missing tap equally among the three incident texels. D3D also
  permits sharing it between the two neighbors. Cube anisotropy uses
  trilinear quality. See [§§7.18.8–13 and 7.18.16](https://microsoft.github.io/DirectX-Specs/d3d/archive/D3D11_3_FunctionalSpec.htm#LinearSampling).
* Interpolate in float across X, Y and then mip. Keep equal colors and
  bound finite blends to the endpoint interval. Select an endpoint
  directly at zero opposite weight. A NaN scaled coordinate converts to
  fixed zero under [§3.2.4.1](https://microsoft.github.io/DirectX-Specs/d3d/archive/D3D11_3_FunctionalSpec.htm#FLOATtoFIXED).
  The tests make no claim of unique NaN payloads, a unique result for
  degenerate directions or exhaustive agreement near projection ties.

## Selecting it safely

The following describes the initial tag 17 libraries at `5f5e6682`.
Rebuild native objects under the new compiler fingerprint. Later sampler
encodings must account for this version's exact comparison with one.

1. [Final DXIL operands](../dxil-metal/src/native_dxil/cube_filter.rs)
   link each sampled float cube SRV to the actual ordinary sampler rows
   used by Sample, SampleBias, SampleLevel and SampleGrad. Row numbers
   belong to one entry and stage. An empty list can describe a gather
   alone. An absent list supplies no proof. [Wire tag 17](../dxil-metal/src/wire/bindings.rs)
   records sorted unique links with complemented indices and a distinct
   cube row kind (20). The same stream can carry the existing heap LOD links.
   Decode checks the row kinds, references and stage reflection.
2. Strict native keeps the 24-byte slots. The physical RG11B10Float cube
   or array sets the high image metadata word to 26. The low word retains
   the resource floor, whose existing cube restrictions still apply. The
   second sampler word is one for ordinary linear min and mag with
   representable limits, including eligible anisotropic samplers. The
   bias and mip limits keep their earlier encoding. A mip filter alone
   cannot distinguish point spatial filtering from linear.
3. [Admission](src/metal/native/cube_filter.rs) checks the final image
   format, linked sampler descriptions and actual words under the live
   registry lock. It checks static samplers, late writes and copies in
   tables and directly indexed heaps. Every remaining candidate must
   qualify after proven selector narrowing. Missing or ambiguous evidence,
   mixed min/mag or unrepresentable limits cannot authorize packed linear
   filtering. Older native objects without links can still sample a
   packed cube when all potentially relevant ordinary samplers are
   provably spatial point. Replaying an actual older object confirmed
   the linear refusal and the point result on exact and projected views.
4. [One-cube](NATIVE_CUBE_ARRAY.md) and [reverse](NATIVE_SINGLE_CUBE.md)
   projections keep their own admission, peer, alias and lifetime checks.
   Private table copies preserve the format word when replacing an ID.
   A view mismatch remains a compatibility choice. Capture keeps the
   canonical descriptor descriptions. Replay builds the producer's
   slots and restores the matching bytes and provenance between runs.
   Mixed and MSC layouts keep their original bytes. An affected native
   linear use lacking the checked words fails admission there.

Point spatial filtering, gathers, comparisons, other formats and noncube
operations retain their existing paths in this change. The source DXIL,
policy defaults, capture format and strict comparator are unchanged.
There is no new setting.

## What changed on a captured compute dispatch

The original DXIL uses SampleLevel on a float cube array at t60 in
space 1. The input has six 256-square faces and six levels. Sampler s2
has linear min, mag and mip filtering, zero bias and unrestricted limits.
The shader accumulates a weighted sum and divides.
The 31×31 groups of 8×8 threads address five disjoint output squares.
Each of the 21,824 valid pixels has one writer. [Out-of-range typed
stores](https://microsoft.github.io/DirectX-Specs/d3d/archive/D3D11_3_FunctionalSpec.htm#inst_STORE_UAV_TYPED)
drop. Input bytes and the untouched last 16 pixels were checked on every
readback.

| Strict comparison | Before, unequal bytes / pixels | After, unequal bytes / pixels |
| --- | ---: | ---: |
| Stock projected native vs captured after-image | 82,784 / 21,824 | 82,786 / 21,824 |
| Matching native vs matching MSC | 1,633 / 1,481 | 1,689 / 1,529 |

Stock uses only the saved after-image as reference. No mismatched MSC
dispatch was run. For the matching comparison both producers saw the
same six faces through a genuine one-element array SRV. In each build
native produced identical stock and matching bytes. The fix changed 162
bytes in 154 pixels, by at most one code per channel. The matching MSC
image stayed identical. Its remaining disagreement is at most one code
per channel on this input. On the face and mip pulses below the largest
code difference grew from seven to 35. At that pixel, green codes 224
and 259 decode to about 0.000366 and 0.000511. One contributing corner
on the last mip distinguishes the choices. Its green tap is 0.339081
with thirds and 0.374428 with an even split between neighbors. The old
hardware tap was 0.480469, consistent here with assigning the entire
missing weight to the green neighbor. The thirds calculation predicts
the new pixel exactly.

A separate diagnostic shader evaluated directions, weights and levels
from the same constants. On the original valid writers the array index
was zero. Contributing rays were finite and nonzero. Requested levels
ranged from 1.43 to 7.25 and 199,808 samples clamped to level five.
A CPU model decoded packed words, built borders
by projecting neighboring texel centers, filtered 1,505,152 contributing
samples, accumulated in order and divided. It predicted **every native
RGB float bit and packed word** after the change. This also held across
six face and mip pulses and five controlled weight cases. The rays use
the selected arithmetic order. This is evidence for that evaluation.
[DXIL fast arithmetic](https://github.com/microsoft/DirectXShaderCompiler/blob/main/docs/DXIL.rst#precise-qualifier)
and the permitted corner choices leave room for different bits.

Two controls distinguish the remaining effects.

* Before the fix, changing only the model to a single fractional hardware
  sample reduced the matching disagreement to 60 pixels. A 257-step mip
  ramp through that sample yielded only 65 distinct red levels on this
  GPU. Using fast ray arithmetic, fused accumulation and reciprocal
  multiplication reproduced the matching MSC image exactly. This is
  consistent with its results and supplies no reason to discard mip
  precision.
* With constant blue one, contributing taps stayed one. Native divided
  equal sums to one and stored code 480 throughout. The reciprocal model
  reproduced MSC's values just below one and code 479 in 8,633 pixels.
  Independent truncation of wide stores predicted both producers'
  packed bytes. Nearest-even encoding disagreed on 19,102 pixels of the
  corrected original. Narrowing explains this amplification.

## Cost and checks

The filter reads the original texture. It projects the direction, maps
up to four taps to the appropriate faces and interpolates in float.
Trilinear filtering can evaluate two levels. Sharing reads between edge
and corner cases reduced the cost while keeping the order of additions.
All 32 wide and packed results in 16 cases stayed byte-identical between
the two versions of the explicit filter.

On the matching-view dispatch we interleaved three cache-only processes
on a shared M3 Ultra. We rotated through all six orders, discarded six
warmups per build and kept 96 intervals per build. Upload and readback
were outside the GPU interval. Each result matched its own saved image.

| Filter in the measured build | Library bytes | Median µs | 10th–90th percentile µs |
| --- | ---: | ---: | ---: |
| Hardware spatial interpolation | 9,778 | 446 | 443–449 |
| First explicit float filter | 16,210 | 1,652 | 1,638–1,674 |
| Shared reads | 14,930 | 933 | 930–938 |

Sharing reads was faster in all 96 pairs. It still cost about 487 µs
over the hardware path on this dispatch. The table used API validation.
With GPU instrumentation also on, the two explicit filters measured
1,652 and 930 µs. These measurements precede the general packed image
filter changes. They do not measure frame rate.

The [public physical test](tests/gpu_native_bindings/cube/precision.rs)
uses [authored DXIL fixtures](tests/fixtures/cube_precision.hlsl).
It compares raw bits, checks guards, mutates tracked entries after
recording and rejects changed metadata. It covers 294 directions and
levels with shifted, swizzled, exact and projected views, shared slots
in both directions, and a fragment draw selecting both direct heaps.
Run from the repository root on a Metal host with the offline toolchain.

```sh
export CARGO_BUILD_JOBS=2 CARGO_TARGET_DIR="$PWD/target"
mkdir -p out
scratch=$(mktemp -d "$PWD/out/cube.XXXXXX")
export PORT_SHADER_CACHE="$scratch/shaders" PORT_PSO_CACHE="$scratch/pso"
export PORT_SHADER_CACHE_FALLBACK=0 PORT_PSO_CACHE_FALLBACK=0
export PORT_SHADER_MANIFEST=0 PORT_PSO_MANIFEST=0
export PORT_SHADER_COMPILER=native PORT_SHADER_BACKEND=inprocess
export MTL_DEBUG_LAYER=1 MTL_SHADER_VALIDATION=1
export MTL_SHADER_VALIDATION_ENABLE_ERROR_REPORTING=1
export MTL_SHADER_VALIDATION_REPORT_TO_STDERR=1 MTL_SHADER_VALIDATION_ABORT_ON_FAULT=1
check_cube() {
  cargo test --locked -p d3d12-metal --test gpu_native_bindings \
    --target aarch64-apple-darwin -- --exact cube::precision::physical \
    --ignored --test-threads=1 --nocapture
}
check_cube
# Substitute the namespace printed above.
PORT_SHADER_BACKEND=cache-only PORT_SHADER_FINGERPRINT='<namespace>' check_cube
```

On the measured build this compiled three entries and then reopened
three with zero compiles. Separate read-only cache runs denied converter
and compiler access. An empty cache failed. All 16 replay cases reproduced
their own bytes. Missing and truncated replay entries failed before
dispatch. A separate probe compiled the emitted filter helper and checked
155,658 seam and interior queries on even, odd and unit faces, plus
8,200 special-value queries. Integer reads and center point samples
agreed with the CPU model, comparing NaNs by class. Clamping at an edge
or changing the corner split changed the expected probes. These checks
cover this compiler path on the tested device. Cross-device behavior and
application-wide parity remain open.
