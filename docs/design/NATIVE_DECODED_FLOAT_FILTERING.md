# Native filtering of BC6H and RGB9E5

On an M3 Ultra, an ordinary linear Metal sample of these formats can lose
bits even when integer-coordinate reads recover every bit of the decoded
color. The native D3D path reads the original typed view at each contributing
texel and uses the existing signed half filter. This needs no expanded copy,
new setting, compiler policy change, or change to the descriptor size.

## A distinguishing sample

The [fixture](../../crates/d3d12-metal/tests/fixtures/decoded_float.hlsl)
writes both a load and a sample as binary32 words. Put two constant BC6H
UF16 mode 11 blocks side by side. Set the first RGB endpoint codes to
`(495,0,494)` and `(496,495,495)` respectively and all indices to zero.
At the join, green measures the actual weight of 1/2. Both the decoded
endpoints and the following interpolation are exactly representable.

| Result at the join | R | G | B | A |
| --- | ---: | ---: | ---: | ---: |
| Source arithmetic and checked native | 1.01513671875 | 0.5 | 0.992431640625 | 1 |
| Previous native and forced Metal Shader Converter (MSC) | 1.015625 | 0.5 | 0.99267578125 | 1 |

Across all 257 weights `i/256`, point samples and loads matched their
respective source values. The previous native renderer and forced MSC each
missed 255 linear results per format on this device, including the separate
signed BC6H and shared-exponent ramps.
Both current native layouts matched every step, cold and cache-only.
The forced comparison remains a failing test on this device.

The signed ramp negates red. The shared-exponent ramp blends red from
`2^-15` to `1` while green again measures the weight. At the midpoint,
the checked red is `0.5000152587890625`. The old result was `0.5`.

[D3D11.3 §§3.1, 7.18.16 and 19.5.13](https://microsoft.github.io/DirectX-Specs/d3d/archive/D3D11_3_FunctionalSpec.htm)
separate coordinate quantization, block decoding and floating filter
arithmetic. Spatial weights here lie exactly on the eight-fractional-bit
grid. Returning a half-rounded color loses required precision even though
the format stores narrow texels. The ramp also checks the point selection,
the endpoints, the range of the result and monotonicity.

## Which taps qualify

The [inventory test](../../crates/d3d12-metal/tests/gpu_native_bindings/packed_filter/decoded/storage.rs)
enumerates every typed `Num::Float` entry advertising `SHADER_SAMPLE` in the
renderer. The physical test exercises all ten with controlled 2D values.

| DXGI | Storage | Ordinary native route |
| --- | --- | --- |
| 2, 16, 41 | RGBA32, RG32, R32 float | Retain full floats. The control preserves bits below half precision. |
| 10, 34, 54 | RGBA16, RG16, R16 float | Existing signed half arithmetic |
| 26 | R11G11B10 float | Existing packed RGB contract |
| 67 | R9G9B9E5 shared exponent | Checked half arithmetic on decoded RGB |
| 95, 96 | BC6H unsigned and signed | Checked half arithmetic on decoded RGB |

RGB32 float (6) is a buffer case here. Depth, normalized, sRGB, comparison
and gather paths have separate rules. This inventory establishes no new
claims about them, other devices, Vulkan, or whole-application parity.

* BC6H forms a palette in the encoded integer domain and finishes in
  binary16. Decode each texel before spatial filtering. Signed blocks can
  produce negative infinity. Reserved modes decode to zero RGB with alpha
  one. See [Microsoft's BC6H description](https://learn.microsoft.com/en-us/windows/win32/direct3d11/bc6h-format).
* Under D3D11.3 §19.3.2 each shared-exponent component is
  `m * 2^(e-24)` with `0 <= m <= 511` and `0 <= e <= 31`. Even the
  smallest nonzero value and the largest value, 65408, fit binary16 exactly.
* Thus finite taps in either case have at most eleven significant bits,
  are integral multiples of `2^-24` and have magnitude below `2^16`.
  The [spatial sums](../../crates/dxil-metal/src/native_dxil/texture/lod.metal)
  fit in unsigned 64 bits even with the volume weight denominator `2^24`.
  Separate positive and negative volume sums preserve cancellation.
  Planar weights, including cube thirds, fit a signed sum. The shader
  handles infinities separately, rounds the spatial result once and uses
  the existing float mip blend.

D3D permits variation. Zero-weight taps need not propagate NaNs or signed
zero. This filter omits them. The cube corner test checks our equal-thirds
choice under §7.18.12, which permits another split. The point exception for
binary32 denormals does not apply to widened nonzero binary16 subnormals.
Tests of a guarded single-slice or single-cube projection check the chosen
renderer interpretation. A mismatched shader and view dimension has no
portable D3D result. Only matching dimensions enter the MSC comparison.
These exact linear controls do not prescribe an implementation-specific
anisotropic footprint.

## Admission and replay

The [format table](https://learn.microsoft.com/en-us/windows/win32/direct3ddxgi/hardware-support-for-direct3d-12-0-formats)
allows BC6H on 2D, arrays, cubes, cube arrays and 3D. RGB9E5 additionally
has 1D and 1D array forms. A typeless BC6H allocation requires a typed SRV.
The view selects the sign. With `CastingFullyTypedFormatSupported`,
[D3D12 relaxed casting](https://microsoft.github.io/DirectX-Specs/d3d/RelaxedCasting.html)
permits both directions of this same-family float cast. Placement sizing
and allocation both request Metal's
[`pixelFormatView` usage](https://developer.apple.com/documentation/metal/mtltextureusage/pixelformatview).
An isolated cast without this usage triggered a Metal validation assertion.
Adding it left size and alignment unchanged in the tested M3 Ultra cases
(both signs, one and six layers, square sides 8, 64, 256 and 1024).

The [high word](../../crates/dxil-metal/src/native_dxil/packed_filter.rs)
retains the actual DXGI type in bits 0–7. Four three-bit Metal selectors
start at bit 8. Absent alpha becomes one before applying the mapping,
including on borders and empty intervals. A null descriptor still returns
four zeros. The renderer verifies the actual Metal view, original managed
write and final sampler. Changing a slot to another valid type still fails.
In a shared heap only the checked private table or indexed directory gets
the extra words. Guest bytes stay intact. Direct shared heap pairs without
the checked words cannot perform weighted filtering of these formats.

The [pair check](../../crates/d3d12-metal/src/metal/native/packed_filter.rs)
requires the loaded library's signed filter capability and the actual sample
links for weighted spatial or multi-level linear mip filtering. It uses
`float16_filter` and `packed_samplers` for DXIL and the verified sample links
on supported SM5 tokens. The original half-capable MSL already distinguishes
these words from format 26. The source change updates the normal cache
namespace. Selecting an older namespace does not add capability to an old
library. Point-only uses can still qualify, including point spatial with
one visible mip and a linear mip sampler.

One point case also needs the checked path. A fully weighted signed border
can expose `-0`, which the Metal hardware border colors lose. Admission uses
the original per-axis sampler facts and the final mapped components for
10, 34, 54 and 96. Unused axes, cube addressing, absent channels and forced
constants cannot expose that sign. For unsigned channels we interpret the
lower clamp at zero as a permitted zero tie under §§7.18.9.1 and 3.1.3.2.
The checked path preserves the requested sign here too. Unsupported custom
borders, minimum/maximum reduction and unproved LOD states still fail.

PFCDSP keeps physical view facts and rebuilds the native words during
admission. A serialized high word grants no permission. Transfer accounts
for each BC6H volume slice and sub-block mip. The added 1D replay cases
require actual RGB9E5 lines or line arrays despite Metal's height-one 2D
storage. Other compressed volumes and other 1D formats remain outside this
replay extension. Existing origin, range and guarded replay checks still apply.

## Reproduce on a BC-capable Mac

Run from the repository root with the offline Metal toolchain. For the
shared policy, capture and forced comparison, install the normal reference
converters. The DXIL inputs are checked in with their HLSL build commands.
Use a fresh directory per policy and validation mode.

```sh
export CARGO_BUILD_JOBS=2 CARGO_TARGET_DIR="$PWD/target"
export MTL_DEBUG_LAYER=1 MTL_SHADER_VALIDATION=1
export MTL_SHADER_VALIDATION_ENABLE_ERROR_REPORTING=1
export MTL_SHADER_VALIDATION_REPORT_TO_STDERR=1 MTL_SHADER_VALIDATION_ABORT_ON_FAULT=1
export PORT_SHADER_CACHE_FALLBACK=0 PORT_SHADER_MANIFEST=0 PORT_PSO_MANIFEST=0
mkdir -p out
work=$(mktemp -d "$PWD/out/decoded.XXXXXXXX")
cargo test --locked -p d3d12-metal --test gpu_native_bindings \
    --target aarch64-apple-darwin -- packed_filter::decoded::storage::sampled_float_classes \
    --exact --test-threads=1
case_test() {
    cargo test --locked -p d3d12-metal --test gpu_native_bindings \
        --target aarch64-apple-darwin -- "packed_filter::decoded::$1" \
        --ignored --exact --nocapture --test-threads=1
}
pair() (
    export PORT_SHADER_COMPILER="$1" PORT_SHADER_BACKEND=inprocess
    export PORT_SHADER_CACHE="$work/$3/shaders" PORT_PSO_CACHE="$work/$3/psos"
    unset PORT_SHADER_FINGERPRINT
    case_test "$2" || return 1
    export PORT_SHADER_FINGERPRINT="$(ls "$PORT_SHADER_CACHE")"
    export PORT_SHADER_BACKEND=cache-only
    export METAL_IRCONVERTER_DYLIB="$work/missing" AW2_DXILCONV="$work/missing"
    case_test "$2" || return 1
    if PORT_SHADER_CACHE="$work/empty" case_test "$2" >"$work/$3/miss.log" 2>&1
    then
        return 1
    fi
    grep 'precompiled shader cache miss' "$work/$3/miss.log"
)
pair native physical strict
pair prefer-native mixed shared
case_test replay::snapshot
case_test replay::line_snapshot
```

Each `pair` checks two successful readbacks and an empty-cache refusal.
Inspect stderr. Repeat the pairs with `MTL_SHADER_VALIDATION` unset and
fresh directory names for device archives. On the M3 Ultra each
fresh reader reported 12 shader disk hits, 12 pipeline archive hits and zero
compiles in both caches. The loose cache loads the runtime ExecuteIndirect
utility source first and requires its pipeline to hit too. Guest pipelines
then run archive-only. A cache containing just the utility pipeline failed
on the first missing guest pipeline. Instrumented runs check shader replay
separately. Neither test requires a packaged release.

The snapshot tests make their own fresh processes, compare compatible
replay to the recording and check native bytes against the source oracle.
On this device the native outputs still differ from the matched MSC captures
by 25 and 6754 bytes respectively.

Keep both forced MSC failures visible. Run the two invocations individually
if the shell stops on errors.

```sh
export PORT_SHADER_CACHE="$work/msc/shaders" PORT_PSO_CACHE="$work/msc/psos"
unset PORT_SHADER_FINGERPRINT
PORT_SHADER_COMPILER=msc PORT_SHADER_BACKEND=inprocess case_test reference
PORT_SHADER_COMPILER=msc PORT_SHADER_BACKEND=cache-only \
    PORT_SHADER_FINGERPRINT="$(ls "$PORT_SHADER_CACHE")" case_test reference
```

For a real pre-half artifact use the following historical source if available.
The current reader loads two unchanged entries, checks point results and
rejects late weighted replacements and observable signed border loss.

```sh
mkdir "$work/old"
GIT_LFS_SKIP_SMUDGE=1 git archive -o "$work/old.tar" 51f5eb5b1bca15c454d5784ed3bdb42550412732
tar -xf "$work/old.tar" -C "$work/old"
export PORT_SHADER_COMPILER=native PORT_SHADER_BACKEND=inprocess
export PORT_SHADER_CACHE="$work/old-shaders" PORT_PSO_CACHE="$work/old-psos"
unset PORT_SHADER_FINGERPRINT
CARGO_TARGET_DIR="$work/old-target" cargo test --locked \
    --manifest-path "$work/old/Cargo.toml" -p d3d12-metal \
    --test gpu_native_bindings --target aarch64-apple-darwin -- \
    packed_filter::physical --ignored --exact --nocapture --test-threads=1
PORT_SHADER_BACKEND=cache-only PORT_SHADER_FINGERPRINT="$(ls "$PORT_SHADER_CACHE")" \
    case_test previous
```

## Decode evidence

The [public tests](../../crates/d3d12-metal/tests/gpu_native_bindings/packed_filter/decoded/decode.rs)
check every mode 14 first endpoint code in each channel for both signs,
a transformed two-subset block, all mode 11 palette indices, all reserved
modes and every shared exponent/mantissa pair per channel. Other cases
exercise signed cancellation at cube seams, volume weights, late views,
indexing, SM5 tokens and a linked fragment draw.

An independent M3 Ultra check compared `texture2d<float>.read` against
[DirectXTex BC6H decode](https://github.com/microsoft/DirectXTex/blob/368b2d89c2278fd59bec49b04abb1159183ce1ab/DirectXTex/BC6HBC7.cpp).
Both signs matched all four binary32 words at 1,048,576 texels each.
To regenerate the blocks, iterate the decimal mode prefixes
`0,1,2,6,10,14,18,22,26,30,3,7,11,15,19,23,27,31` as listed.
For each prefix `m`, start `i` at zero and take 4096 blocks, or 2048 for
each of the last four reserved prefixes. Use the first 16 digest bytes of
SHA-256 over the ASCII string `bc6h-{m}-{i}` with unpadded decimal numbers.
Replace the low two bits of byte zero for prefixes 0 and 1, otherwise the
low five bits, with the prefix. Lay blocks out in row order in a 1024-square
texture. The concatenated block bytes hash to
`efd1f0c97ab013184d9772d295d084ea5a28f208e4f0e39d6d2dab60f79af4d2`.
This samples every mode and does not exhaust the 128-bit block space.
