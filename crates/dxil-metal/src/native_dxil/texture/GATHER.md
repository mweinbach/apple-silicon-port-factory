# Native DXIL texture gathers

`dx.op.textureGather` (73) accepts two programmable offsets on a 2D SRV or
2D array SRV. Each is a signed six-bit value, including when DXC folded it to
a constant. Both omitted means zero. A partially undefined pair declines.
The channel must be a constant in 0 through 3. The existing float and 32-bit
integer overloads return four taps. DXC expands the four-offset HLSL overload
into individual gathers and selects a lane from each.

[Microsoft's programmable gather](https://learn.microsoft.com/en-us/windows/win32/direct3dhlsl/gather4-po--sm5---asm-)
allows −32 through 31. The four-bit rule for other
[SM 6.7 texture operations](https://microsoft.github.io/DirectX-Specs/d3d/HLSL_SM_6_7_Advanced_Texture_Ops.html)
does not change gathers. Sample and load offset checks stay separate.
Ordinary cube and cube-array gathers keep the existing offset-free Metal path
and its restriction on nonuniform graphics bindings.

## How the 2D address is formed

For each spatial axis with view extent `N`, the D3D reference left tap before
offset is

```text
floor(roundEven((u * N - 1/2) * 256) / 256)
```

This chooses the reference eight-bit subtexel snap in the
[D3D functional specification](https://microsoft.github.io/DirectX-Specs/d3d/archive/D3D11_3_FunctionalSpec.htm)
§§3.2.4.1, 7.18.4–9 and 22.4.2–5. D3D permits some implementation variation
near a tie. For example, with width 2 the floats at and immediately below
`255/1024` select different left taps. Adding `8/2` to either in float32
gives the same value.

[The MSL helper](gather.metal) instead finds the integer **right** tap.

1. Remove the nearest whole number of two-unit periods. The residual in
   [−1, 1] is exact for finite float inputs. Restoring any whole period
   preserves wrap and mirror phase.
2. In cell `k`, the right tap advances at `k + 255/512`, including equality.
   The tie rounds to an even multiple of 256. With D3D extents up to 16,384
   this threshold is exactly representable throughout the reduced range.
   A fused multiply-add tests the sign of the product minus the threshold.
   This handles products that would round onto the threshold from below.
   If the rounded product crosses an integer, either adjacent cell gives
   the same right tap there.
3. Restore at most 18 signed periods and add the sign-extended low six bits.
   Section 7.18.6 illustrates padding for four-bit offsets. We extend that
   padding to keep the same taps for six-bit offsets. Where the cap applies,
   each tap has magnitude at least `36*N - N - 32 - 1 > N`, even for
   extent one. Both taps stay on their original side and outside even the
   reflected image. This preserves clamp, border and mirror-once across
   the full programmable range. NaN converts
   to fixed zero, hence right tap one. Infinity uses the same phase for
   periodic addressing and the far signed side otherwise. Only finite
   coordinates reach Metal.
4. Divide the translated integer boundary by the extent. The numerator has
   magnitude at most `37*N + 32` and is exact in float32. Even 2.5 ULP of
   division error here is below 0.19 texel. The chosen boundary is about
   half a texel from either change of footprint. Keep the native compiler's
   safe math and explicit FMA.

`experimental-gather-snap` replaces step 2 in compute shaders. Multiply
the reduced coordinate by `256*N` and add `3*2^22` in one FMA. The
result lies in `[2^23, 2^24]`, where every integer is representable.
The bias and the half-texel shift of 128 are even, so ties round in
the same direction. In this range the float bits advance by one per
integer, including the upper endpoint. Add 128, shift right by eight,
then subtract the shifted bias to obtain the signed right tap. Steps
1, 3 and 4 are shared with the cell test.

One zero-offset Metal gather now fetches the exact neighborhood using the
original sampler. This preserves independent per-tap addressing, border
values, format conversion, component defaults and view swizzles. D3D
[leaves border and swizzle ordering open](https://microsoft.github.io/DirectX-Specs/d3d/HLSL_SM_6_7_Advanced_Texture_Ops.html#integer-sampling).
The tests check the order observed on Metal. Both APIs order the taps
lower left, lower right, upper right, upper left. The array
index rounds to nearest even and clamps separately to the view's slices.
A null SRV returns four zeros before querying dimensions.

Gathers use the view's first mip. Derivatives, filter weights, sampler bias
and sampler LOD limits do not enter the address calculation. The fragment
test checks large gradients and alternating null descriptors with a
trilinear sampler whose minimum LOD is one. See Apple's
[MSL specification](https://developer.apple.com/metal/Metal-Shading-Language-Specification.pdf)
§§6.13 and 8 and the [view minimum LOD rules](https://developer.apple.com/documentation/metal/mtltextureviewdescriptor/minlod).

## Repeated color gathers

`experimental-gather-runs` shares the live null check and snapped footprints
for 3 to 16 fixed compute gathers using the same 2D float view and sampler.
Only identical SSA coordinates and offsets reuse a footprint. The pass keeps
the original gather order and channels, and stops before an operation other
than a gather or extract, or a gather that consumes a local extract.
`dispatch_gather_runs` checks all four channels against the CPU tap oracle,
including dynamic offsets, boundaries, addressing modes and a null view.

## Limits and integration

The public translation entry points, compiler selection, descriptor layout
and serialized access records are unchanged. A gather marks the SRV read
and sampled and the ordinary sampler read. Existing submission checks still
apply, including view type, numeric class, sampler compatibility, residency
and lifetime. Nonzero resource minimum LOD, missing samplers, arbitrary border
colors, nonzero sampler bias and unsupported filters still decline. Direct
Metal integer-border tests exercise the three representable Metal colors.
They do not add D3D12 integer sampler descriptor support. Rebuild native
shader entries under the new source fingerprint.

Comparison gathers (74) decline. D3D §22.4.3 requires subnormal values to
flush before comparison. To reproduce the difference, fill row zero of a
2×2 Depth32Float texture with zeros and row one with bits `0x80000001`.
At UV (0.5, 0.5) a plain depth gather returned those negative subnormals
in the first two lanes. These are the results of `gather_compare` with
each indicated sampler function and reference.

| Comparison | D3D expected | M3 Ultra, safe math |
| --- | --- | --- |
| Reference bits `0x00000001` ≤ depth | 1111 | 0000 |
| Zero > depth | 0000 | 1100 |

Flushing just the reference would still leave the second discrepancy.
A future implementation needs correct comparison behavior for both operands,
including the live predicate for dynamic samplers. Raw gathers (223) require
separate format handling. Their SM 6.7 feature flag normally declines first.
Residency status, volume and 1D gathers remain unsupported.

## Reproduction

From the repository root, use a physical Metal 4 Mac and the three Metal
SDKs. The checked [compute](../fixtures/gather.hlsl) and
[fragment](../fixtures/gather_pixel.hlsl) sources include DXC rebuild commands.
The checked containers were generated without the optional DXIL signing
library. Only the independent converter tests need Metal Shader Converter.

```sh
export CARGO_BUILD_JOBS=4 CARGO_TARGET_DIR="$PWD/target" MTL_DEBUG_LAYER=1
export PORT_SHADER_CACHE=off PORT_SHADER_CACHE_FALLBACK=0 PORT_PSO_CACHE=off
export PORT_PSO_MANIFEST=0 PORT_SHADER_MANIFEST=0
host=aarch64-apple-darwin
cargo test --locked -p dxil-metal --lib --target "$host" -- \
  '::gather::' --include-ignored --test-threads=1 --nocapture
bindings() {
  cargo test --locked -p d3d12-metal --test gpu_native_bindings --target "$host" -- \
    --exact "$@" --test-threads=1 --nocapture
}
bindings native_descriptor_submission
bindings gather::portable::sealed_gathers --ignored
cargo check --locked -p dxil-metal --lib --no-default-features --target "$host"
for target in aarch64-apple-ios aarch64-apple-ios-sim; do
  cargo check --locked -p dxil-metal -p d3d12-metal --lib --target "$target"
done
```

The CPU oracle rounds in double precision and addresses integer taps
independently. The GPU tests exercise all 4,096 offset pairs, high-bit
aliases, snap neighbors, large and nonfinite coordinates, mip and slice
subviews, all five address modes, three borders, nulls and guarded output.
They check optimized, unoptimized and reloaded code. The independent DXC
`Loads` entry executes through MSC using explicit integer texel loads on
an exactly representable finite grid. MSC 4.0.1's own wide gathers differed
from the reference on the tested M3 Ultra. Execution on other GPU families
and comparison against a Windows device remain unverified.

### Optional original compute recipes

Set `PORT_TEST_GATHER_MANIFEST` to a read-only portable PSO manifest and
`PORT_TEST_GATHER_CASES` to a directory of trusted synthetic cases. Each
subdirectory supplies the following files. Binary scalars are little-endian.

| File | Contents |
| --- | --- |
| `recipe` | Hexadecimal compute recipe key |
| `shape` | Decimal group counts X Y, input width height, output width height. Z is one. Use 0 0 for no image output. |
| `cbv` | Exactly 256 bytes of constants |
| `srv` | Tightly packed R32Float rows, width at most 64 |
| `expected` | If present as an output, every R8Unorm byte, width at most 256. Untouched pixels start at 0xcd. |
| `append` | When using a counter, expected unordered u32 words, including duplicates. An empty file expects zero appends. |

Use one constant buffer, one sampled input and one point-clamp sampler,
with a mask output, a structured append output or both. The harness expects
one exact slot per binding at table indices below 128. Counter cases require
the separate native counter implementation and at most 1,024 threads with
at most one append each. Supply only cases with known bounds and independent
expected output. No original shaders or case data are included.

```sh
bindings gather::capture::captured_libraries --ignored
bindings gather::portable::sealed_gathers --ignored
PORT_SHADER_COMPILER=msc PORT_SHADER_BACKEND=inprocess \
  bindings gather::capture::captured_converter --ignored
```

The SDK test checks deployment headers for macOS, iOS and iOS Simulator.
The sealed test builds native libraries, captures the actual pipeline
recipes and verifies the inventory in a fresh cache-only process with a
separate device cache. It runs the draw and any supplied dispatches again.
Device pipeline compilation remains local. The optional MSC comparison uses
the same strict expected bytes and can fail on wide offsets. Successful
library builds alone establish neither device execution nor frame parity.
