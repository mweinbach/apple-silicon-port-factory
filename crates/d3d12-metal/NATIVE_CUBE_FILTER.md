# Precision of packed float cube samples

Strict native DXIL reads the original `R11G11B10_FLOAT` cube or cube array
and rounds each finite bilinear sum once to binary32. Two tests explain
why this costs extra work. A hardware linear sample lost precision at
half weight. Rounding two rows separately in binary32 still let a flat
ramp reverse direction. Both strict image comparisons below still fail.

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
Metal Shader Converter (MSC) did the same in a matching dispatch with
one contributing sample of unit weight. The result is consistent with
intermediate rounding to half.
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

## A monotonicity failure with exact weights

[Direct3D §7.18.16.3](https://microsoft.github.io/DirectX-Specs/d3d/archive/D3D11_3_FunctionalSpec.htm#GeneralSamplingInvariants)
requires a bilinear result to be monotone as either weight changes.
Use a 2×2 checkerboard with packed red rows (1, 1185) and (1185, 1).
The two codes decode to 2⁻²⁰ and 97/8. At vertical weight 1/2, both
horizontal endpoints returned the same exact mean on the device,
binary32 `0x40c20001`. Monotonicity then requires the same red at
every intermediate weight.

On M3 Ultra the earlier explicit filter at `64dbc9af` dipped to
`0x40c20000` at six of 257 weights, starting at 85/256. It did this
both on one face and along the seam between +Z and +Y. A separate
corner test holds the vertical weight at 1/2 and moves toward +X.
Give +Z, +X and +Y red codes 1, 850 and 914 respectively. With the
reference corner split, red at horizontal distance `t` is
`82/256 + (3 - 2t) * 2^-20 / 6`. The old result increased four times
on this decreasing ramp. The [regression](tests/gpu_native_bindings/cube/precision/monotone.rs)
checks every step, a one-texel mip, zero-weight exceptional inputs and
a corner just above a rounding tie. Pinning the earlier cached object
reproduces the first checkerboard failure.

### Why the spatial sum is monotone

* A finite packed component, including mapped zero or one, is a
  nonnegative integer below 2³⁶ in units of 2⁻²⁰. The snapped bilinear
  weights have denominator 65,536. At a corner, give each real tap
  integer weight `3*w + w_missing` and use denominator `3*65536`.
  This keeps the chosen thirds exact through the entire sum. Even the
  corner numerator fits in 54 bits.
* [The shared arithmetic](../dxil-metal/src/native_dxil/texture/lod.metal)
  rounds that integer once. Away from corners the remaining scale is
  an exact power of two. At corners it also divides by three. It shifts
  small numerators up by 32 bits and compensates in the scale, so the
  quotient's low bit is always below the binary32 halfway bit. Setting
  that bit for a nonzero remainder preserves the distinction between
  an exact tie and a value just above it. Splitting the divide into
  two words uses `2^32 = 3 * 0x55555555 + 1`. The sum of the two
  remainders is at most four, so it contributes at most one carry.
* For a fixed footprint and one fixed weight the exact result is
  affine in the other weight. A single nearest-even rounding preserves
  its order, including on seams and with the chosen corner rule. This
  argument concerns one bilinear operation. It gives no global ordering
  across changing projections, footprints or levels.
* Skip taps with zero weight. For positive weights, a NaN takes
  precedence over positive infinity, independently in each mapped
  component. Finite lanes in the same sample retain their own sum.
  NaN payloads are unspecified. The zero-weight choice is permitted by
  [§7.18.16.2](https://microsoft.github.io/DirectX-Specs/d3d/archive/D3D11_3_FunctionalSpec.htm#TextureFilteringArithmeticPrecision).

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
  trilinear quality. See [§§7.18.12–13](https://microsoft.github.io/DirectX-Specs/d3d/archive/D3D11_3_FunctionalSpec.htm#7.18.12%20TextureCube%20Edge%20and%20Corner%20Handling).
* After rounding each spatial result, keep the existing float mip
  interpolation. Preserve equal colors, bound finite mip blends to the
  endpoint interval and select endpoints directly at zero opposite
  weight. A NaN scaled coordinate converts to
  fixed zero under [§3.2.4.1](https://microsoft.github.io/DirectX-Specs/d3d/archive/D3D11_3_FunctionalSpec.htm#FLOATtoFIXED).
  The tests make no claim of unique NaN payloads, a unique result for
  degenerate directions or exhaustive agreement near projection ties.

## Selecting it safely

Rebuild native objects under the new compiler fingerprint. The arithmetic
change leaves checked bindings intact. A pinned older library retains
its compiled arithmetic even when its binding metadata is valid.

1. [Final DXIL operands](../dxil-metal/src/native_dxil/packed_filter.rs)
   link each sampled float cube SRV to the actual ordinary sampler rows
   used by Sample, SampleBias, SampleLevel and SampleGrad. Row numbers
   belong to one entry and stage. An empty list can describe a gather
   alone. An absent list supplies no proof. The
   [wire decoder](../dxil-metal/src/wire/bindings.rs) distinguishes
   earlier cube links (tag 17, also carried with view minima under
   tag 18) from the current [packed sampler links](NATIVE_PACKED_FILTER.md)
   (tag 19). It checks row kinds, references and stage reflection.
2. Strict native keeps the 24-byte slots. The physical RG11B10Float cube
   or array sets the high image metadata word to 26. The low word retains
   the resource floor, whose existing cube restrictions still apply. The
   second sampler word has low two bits equal to one for ordinary
   linear min and mag, including eligible anisotropic samplers. Earlier
   cube libraries compared the entire word to one, so an extended word
   that would miss their linear path cannot qualify. A mip filter alone
   cannot distinguish point spatial filtering from linear.
3. [Admission](src/metal/native/packed_filter.rs) checks the final image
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

Each cell reports unequal bytes and pixels. Both comparisons remain
strict failures.

| Comparison | Hardware linear | Rounded rows | Single spatial rounding |
| --- | ---: | ---: | ---: |
| Stock projected native vs captured after-image | 82,784 / 21,824 | 82,786 / 21,824 | 82,786 / 21,824 |
| Matching native vs matching MSC | 1,633 / 1,481 | 1,689 / 1,529 | 1,689 / 1,529 |

Stock uses only the saved after-image as reference. No mismatched MSC
dispatch was run. For the matching comparison both producers saw the
same six faces through a genuine one-element array SRV. In each build
native produced identical stock and matching bytes. Switching from
hardware to explicit reads changed 162 bytes in 154 pixels, by at most
one code per channel. The matching MSC image stayed identical. Its
remaining disagreement is at most one code per channel on this input.

On the face and mip pulses the largest code difference grew from
seven to 35 after switching to explicit reads. At that pixel, green codes 224
and 259 decode to about 0.000366 and 0.000511. One contributing corner
on the last mip distinguishes the choices. Its green tap is 0.339081
with thirds and 0.374428 with an even split between neighbors. The old
hardware tap was 0.480469, consistent here with assigning the entire
missing weight to the green neighbor. The thirds calculation predicts
the pixel exactly.

Rounding once changed 543 of 1,505,152 contributing cube samples by up
to two binary32 steps. Eight of 21,824 wide output pixels changed by one
step. Truncation hid every one of these changes in the packed store.
All 16 packed readbacks were unchanged, including the original controls
with independently expanded RGBA32Float input. Five of six pulse cases
also changed wide outputs, by up to two steps. The two implementations
of exact division by three agreed on every wide and packed byte.

A separate diagnostic shader evaluated directions, weights and levels
from the same constants. On the original valid writers the array index
was zero. Contributing rays were finite and nonzero. Requested levels
ranged from 1.43 to 7.25 and 199,808 samples clamped to level five.
A CPU model decoded packed words and built borders by projecting
neighboring texel centers. It scaled the entire padded face by three
to represent corner means, then rounded by integer division at the
spacing of the destination float. An isolated run of the emitted helper
matched all 1,505,152 predictions bit for bit. Clamping at edges changed
150,301 predictions. Splitting between two neighbors changed 5,583 of
5,591 corner samples.
After the original ordered accumulation and division the model predicted
**every native RGB float bit and packed word**. This also held across
six face and mip pulses and five controlled weight cases. The rays use
the selected arithmetic order. This is evidence for that evaluation.
[DXIL fast arithmetic](https://github.com/microsoft/DirectXShaderCompiler/blob/main/docs/DXIL.rst#precise-qualifier)
and the permitted corner choices leave room for different bits.

Two controls distinguish the remaining effects.

* Before explicit spatial reads, changing only the model to a single
  fractional hardware sample reduced the matching disagreement to
  60 pixels. A 257-step mip ramp through that sample yielded only
  65 distinct red levels on this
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

## Cost on the matching dispatch

On a shared M3 Ultra we rotated through all six orders of three cache-only
processes. Each restored its input and checked its saved output. We
discarded six warmups per build and kept 96 GPU intervals per build,
excluding upload and readback. API validation stayed on. The libraries
below were built on the same `64dbc9af` base.

| Spatial arithmetic | Library bytes | Median µs | 10th–90th percentile µs |
| --- | ---: | ---: | ---: |
| Earlier rounded rows | 14,962 | 936 | 926–952 |
| Exact sum with a 64-bit divide | 15,458 | 1,688 | 1,642–1,720 |
| Exact sum with two 32-bit words | 15,714 | 1,319 | 1,309–1,331 |

The final path cost about 41% over the earlier rounded rows. Splitting
the division saved about 22% against the first exact version and was
faster in all 96 pairs. With GPU validation also on, 24 intervals per
build gave medians of 941, 1,660 and 1,324 µs respectively. In separate
64-pair controls, spatial point moved from 465 to 471 µs and a real
RGBA32Float source moved from 474 to 480 µs. These are dispatch costs
on this device. They do not predict a frame rate.

### Earlier measurements

The earlier float implementation shared reads between edge and corner
cases. This reduced the cost while retaining the order of additions.
All 32 wide and packed results in 16 cases stayed byte-identical between
the two float versions. A separate run used the same timing protocol
before the general packed image filter changes.

| Filter in the measured build | Library bytes | Median µs | 10th–90th percentile µs |
| --- | ---: | ---: | ---: |
| Hardware spatial interpolation | 9,778 | 446 | 443–449 |
| First explicit filter with rounded rows | 16,210 | 1,652 | 1,638–1,674 |
| Shared reads with rounded rows | 14,930 | 933 | 930–938 |

Sharing reads was faster in all 96 pairs. It still cost about 487 µs
over the hardware path on this dispatch. With GPU instrumentation
also on, the two explicit filters measured 1,652 and 930 µs.

## Hardware point samples on two lighting inputs

A separate M3 Ultra experiment used the original packed cube, directions
and requested levels from two lighting dispatches. It compared each
sample before the rest of the shader used the result. Both original
full-dispatch comparisons remain strict failures.

The reference uses an independent CPU model of the 1/256 spatial grid,
rotated seams, exact corner weights and the selected mip interpolation.
The experiment kept those operations in the shader. A Metal nearest
sampler fetched each positive-weight texel at its center. On a face of
width `N`, the major component has magnitude `N` and the two minors
use `2*i + 1 - N` with the face's orientation. On a crossing, the
outgoing minor becomes the new major and the old major moves to
magnitude `N - 1`. The major is unique even on the last 1×1 level.
For powers of two through 1,024 these normalized centers are exact
binary fractions. The experiment retained explicit reads for other
widths and retained the original point-filter path.

| Cube SRV | Input rays | RGB components checked | Point fetch differences | Linear sample differences |
| --- | ---: | ---: | ---: | ---: |
| t15 | 1,053,889 | 3,161,667 | 0 | 2,909,213 |
| t7 | 76,888 | 230,664 | 0 | 197,081 |

The differences count individual RGB components against the reference.
The original explicit reader also matched all 3,392,331 components.
Reversing a seam direction changed 2,045,275 components. The two runs,
one with API and shader validation and one without, gave identical
counts. A separate 32,766-texel check compared the raw point fetch
and explicit read across all faces and mips of a 64-square cube,
including infinities and NaNs.

Across the two inputs, 1,038,169 rays had at least two distinct packed
words among their active taps. Unrestricted hardware linear sampling
matched all three reference components on only **137** of those rays.
Every hardware triple in these captures survived a binary16 round trip.
This observation gives no guarantee about a different device or input.
The results support testing hardware point fetches with exact arithmetic.
They establish neither a performance gain nor agreement with the
recorded final images.

## Reproduction and limits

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
dispatch.

Separate offline probes exercised the emitted helper with API and GPU
validation. All 36,892 sweep results matched the oracle. The old filter
reversed on 113 of 284 ramps. A second set swept along and across all
12 seams and approached each of the eight corners from its three
incident seams. All 9,264 samples matched. The old filter reversed on
20 of those 48 ramps. Another 2,254,858 finite queries covered
interiors, rotated edges, corners, odd, even and one-texel faces, shifted
views and swizzles. All matched the independent integer model. The
division helper also matched 696,252 integer cases including ties and
their immediate neighbors. The 39,304 special-value queries checked
finite bits, infinity signs and NaN classes. A separate comparison on
262,144 directions with exceptional coordinates preserved the previous
face choices using exactly representable labels. That comparison makes
no conformance claim for unspecified inputs. Cross-device behavior and
application-wide parity remain open.
