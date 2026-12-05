# Filtering binary16 textures in native Direct3D shaders

This note covers ordinary samples of `R16_FLOAT`, `R16G16_FLOAT` and
`R16G16B16A16_FLOAT` views (DXGI 54, 34 and 10). The format belongs to
the final SRV. A shader can see different formats on successive uses.
The change keeps the producer policy, public 24-byte slots and portable
cache container unchanged.

## Why read individual texels

On an M3 Ultra, put red half words `3800` and `3801` in adjacent columns
of both rows of a 2×2 image. Green is 0.25 and 0.75. At the center a
linear hardware sample into `float4` returned green 0.5 and red
0.50048828125. The exact red midpoint is **0.500244140625**. The same
off-line Metal test on RGBA32F preserved all 257 weights from one texel
center to the other. On RGBA16F every interior red differed. The
reference converter also exhibited the loss. These are device observations.

[Direct3D 11.3 §7.18.16](https://microsoft.github.io/DirectX-Specs/d3d/archive/D3D11_3_FunctionalSpec.htm#TextureSamplingPrecision)
applies the [floating point rules](https://microsoft.github.io/DirectX-Specs/d3d/archive/D3D11_3_FunctionalSpec.htm#FloatingPointRules)
to floating formats at every storage width. It also requires exact point
selection, constant and bounded finite results, and monotonicity of a
bilinear sample along either weight. The example uses exactly representable
inputs, weights, products and sum. Widening a filtered half cannot recover
the midpoint.

## Spatial arithmetic

* [Ordinary coordinates](../dxil-metal/src/native_dxil/texture/packed.metal)
  use a 1/256 texel grid. Range reduction preserves the period. A fused
  residual tests the exact product against the half-step before rounding
  to even. Point takes the floor after snapping. Linear centers texels
  before snapping. Immediate offsets precede addressing each neighbor.
  Wrap, mirror, clamp, border and mirror-once are independent per axis.
  The array layer is selected separately. Direct3D specifies a precision
  minimum and permits latitude in
  [fixed point conversion](https://microsoft.github.io/DirectX-Specs/d3d/archive/D3D11_3_FunctionalSpec.htm#FLOATtoFIXED).
  A device can choose a different grid near a boundary.
* Reads use the original mapped Metal view. For
  [border colors](https://microsoft.github.io/DirectX-Specs/d3d/archive/D3D11_3_FunctionalSpec.htm#BorderColor)
  and empty instruction intervals, resolve absent channels to zero, with
  absent alpha one, then apply the SRV selectors. A forced constant stays
  constant. An unbound image retains the separate null result.
* The [sum](../dxil-metal/src/native_dxil/texture/lod.metal) uses integer
  multiples of `2^-24`. This also covers the existing
  [DXGI 26 filter](NATIVE_PACKED_FILTER.md). The bounds here describe
  the current shared accumulator.
  Every finite half has at most eleven significant bits and magnitude at
  most 65504. For lines and planes the weights total `2^16`. A single
  unsigned accumulator per lane can represent the signed result modulo
  `2^64`, even with three times that weight at a cube corner. Volumes
  have total weight `2^24`. The extreme magnitude can exceed signed
  64-bit range. Each positive or negative magnitude is at most
  `65504 * 2^48`, below `2^64`. Subtract the smaller before conversion.
* Round the complete spatial result once to binary32. Integer conversion
  uses ties to even ([Metal Shading Language §2.23](https://developer.apple.com/metal/Metal-Shading-Language-Specification.pdf)).
  Scaling by the remaining power of two is exact. Holding one bilinear
  weight fixed makes the exact result affine in the other. Rounding
  once preserves monotonicity even across cancellation.
* [Cubes](../dxil-metal/src/native_dxil/texture/cube.metal) use the existing
  face projection and nearest-even grid in projected space. Edges read
  the adjacent face. At a corner Direct3D gives latitude in distributing
  the fourth weight. This implementation gives a third to each of the
  three real texels. It keeps the integer numerator, normalizes small
  magnitudes and retains a nonzero remainder below the halfway bit
  before converting the quotient. See [cube filtering](NATIVE_CUBE_FILTER.md).
* Zero-weight neighbors are omitted. Direct3D permits variation in their
  NaN and signed-zero propagation. A single contributing texel returns
  its mapped value. For positive weights, any NaN or conflicting infinity
  signs give a NaN in that lane. Otherwise a contributing infinity wins.
  All negative zeros preserve negative zero. Mixed zero signs and finite
  exact cancellation give positive zero. Tests classify NaNs independently
  of payload.

## Mips, shapes and limits

[DXIL lowering](../dxil-metal/src/native_dxil/texture/lod.rs) covers admitted
`Sample`, `SampleBias`, `SampleLevel` and `SampleGrad` uses of lines,
planes, their arrays, volumes, cubes and cube arrays. The existing SM4/5
[token importer](../dxil-metal/src/native_dxbc/resource_msl.rs) shares the
spatial implementation for its supported 2D, 2D array and cube samples.
Loads, gathers and comparison operations retain their own semantics.
This grants no new shader stages, operands, standalone descriptor layout,
legacy fixed-function route or Vulkan contract.

The sample uses the checked sampler bias and bounds, applicable resource
floor and instruction minimum. An empty instruction interval uses the
mapped outside value. Minification and magnification can differ. Selection
uses the clamped LOD before clipping to the physical chain. Explicit
levels use the sampler bias and no directional footprint. Mip blending
and the existing gradient footprint combine spatial results in float.
The single-rounding claim is for one spatial footprint at one mip.
The [LOD implementation](NATIVE_SAMPLER_LOD.md) chooses a bounded 2D
anisotropic line using the admitted ratio. Cubes use the permitted
[trilinear behavior](https://microsoft.github.io/DirectX-Specs/d3d/archive/D3D11_3_FunctionalSpec.htm#TexCubeAniso).
Neither the tap pattern nor the resulting low bits are a portable
reference-converter equality guarantee.

Existing restrictions still apply, including supported formats, stage
and dimension checks, integer view floors on eligible DXIL paths,
sampler limits, offsets, descriptor visibility and overlap. The supported
border colors are transparent black, opaque black and opaque white.
The half path preserves the signs of declared border zeros. Reduction
filters, arbitrary borders and unsupported anisotropy limits remain
refusals. A packed RGB use sharing a signed border which it cannot encode
also refuses. The hardware path of a different view sharing a sampler
still has to prove its own limits.

## Which library may use the words

* [DXIL](../dxil-metal/src/native_dxil/packed_filter.rs) records
  `float16_filter` on the actual ordinary float sample rows and links
  their sampler ordinals in the final stage. Linked bodies rebase the
  indices. A proven gather-only row has no ordinary pair. For a token
  program's float image the [inspection output](../port-factory/src/json_output/shader.rs)
  reports the linked sampler registers in `float16_sampler_mask`.
  Zero proves no ordinary sampler. Null on such an image means an older
  plan. These fields describe the library. Live view formats still have
  to be checked.
* The [wire reader](../dxil-metal/src/wire/bindings.rs) checks these
  extensions inside the existing native record. Use a matching reader
  for newly marked entries. An older reader can reject their new
  encodings. Re-export retains missing permission. Reconstructing a
  dispatch use, image store or indexed proof can match an otherwise
  identical old library by dropping the new permission from the source
  proof. This never adds it to a library. A pinned old entry that needs
  weighted half filtering reports that it requires a rebuild. Unaffected
  entries can reopen. A point-only use can retain its hardware path,
  including point spatial sampling with linear mip selection on a
  single-level view, subject to the other checks. Do not infer signed
  border preservation from a hardware point read. The signed-zero
  results above apply to the checked software path.
* [Submission](src/metal/native/packed_filter.rs) checks the final narrowed
  pairs under the registry lock. The high image word identifies the
  arithmetic and four resolved selectors. The low word keeps the view
  minimum. Sampler words carry the spatial state, border, bias and limits.
  Strict native publication verifies the physical view and the complete
  descriptor. A copied or static sampler uses the corresponding recorded
  description. An ambiguous raw encoding cannot prove a weighted pair.
* Shared heaps keep their original bytes for MSC. Where a native root
  can carry [private tables](src/metal/native/tables/half.rs), submission
  copies only admitted ranges and adds the checked words there. It retains
  original IDs, visibility, residency and alias checks. Projected mips
  retain the mapping. Linked ray exports use the same private global
  root for one dispatch. Their local records and the ordinary compute
  root stay intact.
* [Indexed publication](src/metal/native/indexed/cache.rs) records where
  each checked row reads its descriptors. Rows with private pages can
  share a root parameter with ordinary projected views. Only the
  ordinary ranges need copying in that case. Selection and denial
  depend on every applicable sampler link at the slot, including
  permissions in the directory cache key. Selecting a sparse hole
  still faults. Without pages the indexed read follows the ordinary
  root. Every dense slot must pass live admission and be included in
  any replacement table, even if the current invocation skips it.
* Weighted shared uses without a proven private pair fail visibly. This
  includes directly addressed shared heaps and conflicting or ambiguous
  table projections. Strict directly addressed heaps can carry the words
  on the original slots. Dispatch snapshots retain source metadata.
  Native replay recreates private words from the checked view. Alternating
  recorded and native variants restores each layout.

## Reproduction and cost

Run from the repository root on a physical Metal 4 Mac with the offline
tools. Use an empty private cache for the first run. The reference,
mixed and capture tests also need the reference converter.

```sh
export CARGO_BUILD_JOBS=2 MTL_DEBUG_LAYER=1 MTL_SHADER_VALIDATION=1
export MTL_SHADER_VALIDATION_ENABLE_ERROR_REPORTING=1 MTL_SHADER_VALIDATION_REPORT_TO_STDERR=1 MTL_SHADER_VALIDATION_ABORT_ON_FAULT=1
export PORT_SHADER_CACHE="$PWD/out/half-proof/shaders" PORT_PSO_CACHE="$PWD/out/half-proof/psos"
export PORT_SHADER_CACHE_FALLBACK=0 PORT_PSO_CACHE_FALLBACK=0 PORT_SHADER_BACKEND=inprocess
t=aarch64-apple-darwin
bindings() {
  cargo test --locked -p d3d12-metal --target "$t" --test gpu_native_bindings -- --test-threads=1 --nocapture --exact "$@"
}
PORT_SHADER_COMPILER=native bindings --ignored packed_filter::half::physical cube::physical indexed_draw::physical
PORT_SHADER_COMPILER=msc bindings --ignored packed_filter::half::reference
PORT_SHADER_COMPILER=prefer-native bindings --ignored packed_filter::half::shared
PORT_SHADER_COMPILER=prefer-native bindings --ignored packed_filter::half::routes::both_producers
bindings native_descriptor_submission
cargo test --locked -p d3d12-replay --target "$t" --test gpu_dispatch -- --ignored --exact anisotropic_sampler_round_trip --test-threads=1 --nocapture
for p in native prefer-native; do
  PORT_SHADER_COMPILER=$p cargo test --locked -p d3d12-metal --target "$t" --test gpu_tessellation --test gpu_dispatch_rays -- --ignored half_samples_across --test-threads=1 --nocapture
done
```

The [oracle](tests/gpu_native_bindings/packed_filter/half/oracle.rs)
decodes half bits independently, sums integer products in 128 bits
and rounds rational results with a quotient and remainder. Its pair
sweep exercises every half encoding with varied neighbors and positive
weights. Separate tests cover full volume sums, exceptional values,
cube thirds, signed borders, floors, late writes, old plans and ordered
faults. The descriptor test repeats in loose and sealed cache players.
The mixed producer test checks the same original shader and tables in
both orders and a fresh cache player. Capture tests keep exact mismatch
reporting even when the independent numerical answer differs.

For the linked stages repeat `half_samples_across_patch_bodies` and
`half_samples_across_exports` in a fresh process. Run the same test
binaries with `PORT_SHADER_BACKEND=cache-only` and
`PORT_SHADER_FINGERPRINT` set to the exact populated namespace for
each policy. Keep the private shader cache, use empty home and tool
directories and point both converter paths at absent files.

The extra reads and integer arithmetic have a real cost. A plane needs
up to four reads per mip and a volume up to eight, before additional
mip or directional taps. The point and collapsed cases avoid unused
reads. To measure one dispatch, check every output first. Then compare
GPU intervals on the same capture and device after warmup, alternating
the recorded and native kernels. Keep validation enabled for separate
readbacks. Report any disagreement with the recording even when a
source reconstruction predicts the corrected output exactly.
