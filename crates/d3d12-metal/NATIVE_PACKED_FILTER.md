# Native DXIL sampling of R11G11B10_FLOAT

Strict native DXIL reads the mapped texels of an ordinary DXGI 26 view and
filters them in the shader. This covers admitted `Sample`, `SampleBias`,
`SampleLevel` and `SampleGrad` uses of lines, planes, their arrays and
volumes. A logical line uses one row of a Metal 2D view. The compiler keeps
the existing image, sampler and control-flow guards around the operation.
The producer default, MSC layout and cache selection policy are unchanged.
See [cube filtering](NATIVE_CUBE_FILTER.md) for face selection and seams.

## Why individual texels matter

On an M3 Ultra, linear hardware filtering of `RG11B10Float` can lose bits
even when the shader asks for `float4`. At equal weights, packed words
`0x7fc003ff` and `0x4fde023f` give the exact RGB
`(1 - 2^-14, 0.5, 1 - 2^-12)`. A hardware path returned `(1, 0.5, 1)`.
Widening the filtered value cannot recover those bits.

The [Direct3D functional specification](https://microsoft.github.io/DirectX-Specs/d3d/archive/D3D11_3_FunctionalSpec.htm)
§7.18.16 applies floating-point rules even to narrow floating formats.
It also requires exact point selections, bounded results, constant colors
and monotonic bilinear ramps in either spatial weight. Rounding intermediate
rows independently can break the last rule. For example, put red codes 1
and 1185 on opposite checkerboard diagonals. Holding one weight at one
half should give a constant along the other axis. Separately rounded rows
changed that result by one binary32 rounding step at six of the 257 test
positions.

### The spatial result

* [Coordinate conversion and addressing](../dxil-metal/src/native_dxil/texture/packed.metal)
  follow §§3.2.4.1 and 7.18.5–10. Reduce periodic coordinates before scaling
  by the selected mip's extent. For linear filtering subtract half a texel.
  Snap to eight fractional texel bits, nearest with even ties. A fused
  residual checks the side of the midpoint even when a rounded product on
  an odd extent would land on the midpoint. Apply the integer instruction
  offset before addressing each neighbor. Wrap, mirror, clamp, border and
  mirror-once work independently on each spatial axis. Array selection
  stays separate.
* In-bounds reads use the actual Metal view. A border or empty instruction
  interval uses source channel defaults and the
  [SRV mapping](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/ne-d3d12-d3d12_shader_component_mapping).
  Packed RGB supplies alpha one even for transparent black. A null image
  uses the existing unbound-resource result.
* Every finite component, including swizzle and border constants, is a
  nonnegative multiple of `2^-20` below `2^16`. Integer corner weights
  total `256^3` with weight 256 on each unused or collapsed axis. The
  [accumulator](../dxil-metal/src/native_dxil/texture/lod.metal) therefore
  needs at most 60 bits per lane. Convert the complete unsigned sum to
  binary32 once and scale exactly by `2^-44`. Integer-to-float conversion
  rounds ties to even under the
  [Metal Shading Language specification](https://developer.apple.com/metal/Metal-Shading-Language-Specification.pdf)
  §2.23. This is monotone because the exact sum is affine in any one
  weight with the others fixed, and final rounding is monotone.
* The single-texel path returns the mapped value directly. Other footprints
  skip zero weights and combine duplicate addresses along an axis. The
  specification permits a choice about propagation of NaNs and signed
  zeros on zero-weight taps (§7.18.16.2). Here those taps never
  contribute. Among positive weights, a NaN wins over
  positive infinity, independently after mapping each lane. Tests check
  the NaN class without requiring a payload.

### Mips and footprints

[LOD lowering](../dxil-metal/src/native_dxil/texture/lod.rs) uses the
existing derivative and bias rules (§§7.18.10–11). It adds sampler bias,
then instruction bias when present. The effective minimum takes precedence
over the maximum. A proved [resource floor](NATIVE_VIEW_LOD.md) retains
its fraction relative to the selected view, including a shifted
`MostDetailedMip`. The instruction minimum has its own empty-interval
rule (§5.9.4.5.4). The clamped LOD
selects magnification at or below zero and minification above zero, even
when only one mip is available. Then restrict level selection to the view.

Point mip choice takes the upper level at a half tie. Linear mip choice
uses the full binary32 fraction and skips the second read at zero. Each
level rounds its spatial result before the bounded float mip blend. For
anisotropic 2D and 2D-array derivatives the existing footprint selects a
bounded line of spatial samples per level and averages them in float.
Explicit levels have no derivative footprint. Lines and volumes use the
isotropic LOD. See [sampler LOD](NATIVE_SAMPLER_LOD.md) and
[resource minima](NATIVE_VIEW_LOD.md) for the underlying admission rules.
The specification permits variation in coordinate precision and footprint
choice. Exact spatial rounding on this grid does not imply bitwise
agreement with another device, converter or complete shader.

## Experimental signed planar accumulator

The `dxil-metal/experimental-plane-words` Cargo feature changes the
signed half path for planar footprints and cube faces. R11G11B10
still has its own unsigned path. The experiment keeps the same texel
selection, address rules, component mapping and special-value handling.
Rebuild the native cache for the selected producer.

Finite half texels are integer multiples of `2^-24`. Their largest
integer magnitude is below `2^40`. A positive planar weight is at most
`3 × 2^16`, including the contribution from a shared cube corner.
Multiplying its 11-bit significand by this weight fits in a signed
32-bit word. Shift that product into a pair of unsigned words, with
sign extension and carry. The exact signed sum has magnitude below
`2^58`, so the high bit uniquely determines its sign. A full 3D
footprint needs a wider signed range and keeps separate positive and
negative totals.

The final conversion keeps enough leading bits for a binary32 rounding
and collects all lower bits into the last retained bit. At a cube corner
the remainder from division by three also contributes to that bit.
This distinguishes a tie from a value just above it. The
[half reference](tests/gpu_native_bindings/packed_filter/half/oracle.rs)
uses independent wide signed arithmetic and exercises every pair of
eight-bit spatial fractions. A faster accumulator alone cannot establish
agreement with a recorded shader.

```sh
cargo test --target aarch64-apple-darwin -p d3d12-metal \
  --features dxil-metal/experimental-plane-words --test gpu_native_bindings \
  -- --ignored --exact packed_filter::half::physical cube::physical --test-threads=1
```

## Binding evidence and replay

The [compiler](../dxil-metal/src/native_dxil/packed_filter.rs) records the
sampler row ordinals used by each sampled ordinary float image in the final
IR. Normalized float siblings also need this information because they can
share a sampler. Links are local to the stage or separately linked body and
are remapped when appending a body. An explicit empty list proves gather
only. An absent list provides no such evidence. Integer gathers retain
their separate physical path.

* [Wire wrapper 19, image kind 22](../dxil-metal/src/wire/bindings.rs)
  stores shape, component type and the row list. Bit 8 of the parameter
  also certifies that the same nonempty list carries a resource floor.
  Older cube links retain their original interpretation, including the
  whole-word linear check. Older ordinary sampled entries need rebuilding
  before using a packed image.
* A strict texture slot keeps the resource floor in the low half of
  metadata. The high half contains 26 in bits 0–7 and the mapped black
  and white masks in bits 8–11 and 12–15. Cube views retain 26 alone.
* In a strict ordinary sampler slot, the second word gives the spatial
  filters (point, linear, mag only, min only) in bits 0–1. Three address
  modes XOR 3 occupy bits 2–10. Bit 11 selects a white border. The bias
  occupies the low half of metadata. Its high half normally encodes the
  [mip mode and limits](../dxil-metal/src/native_dxil/sampler.rs).
  Tag `0x4e` instead preserves both original float endpoints. Bits 16–47
  of the second word hold MinLOD and bits 48–63 hold the low half of MaxLOD.
  The tagged word carries the mode in bits 16–23 and the high half of
  MaxLOD in bits 0–15.
* [Submission checks](src/metal/native/packed_filter.rs) use the retained
  descriptions and complete slot bytes after root narrowing and late
  writes. A normalized Metal object ID alone cannot establish the D3D
  description. Admission checks all reachable states for each linked
  image, including static, table and direct heap operands. Sparse
  directory reuse includes that policy. A hardware-filtered sibling
  keeps its own restrictions.
  Private line, mip and table projections preserve the relevant words.
  Capture and replay reconstruct the descriptors from the recorded source
  views and restore the original bytes for the recorded library.
* Two different border descriptions can produce the same Metal sampler
  ID and the same slot bytes. An [immutable table](src/metal/binding.rs)
  retains the declaration at each index and checks its published bytes,
  root identity and address. Managed heaps keep the actual write through
  descriptor copies. A raw slot with ambiguous semantics still fails.

Shared layouts lack the required private facts. Ambiguous or missing facts
on affected accesses, unsupported floors, arbitrary border colors, reduction
filters and unproved anisotropy limits remain explicit failures. On devices
below Apple10, creating a minimum or maximum reduction sampler can itself
abort Metal validation. The builder reports the unsupported state first,
following Apple's [feature tables](https://developer.apple.com/metal/Metal-Feature-Set-Tables.pdf).

## Reproduce on a Metal 4 Mac

The [public tests](tests/gpu_native_bindings/packed_filter.rs) use authored
[DXIL fixtures](tests/fixtures/packed_filter.hlsl), guarded readbacks and
independent CPU expectations. They include the checkerboard, a volume sum
one integer unit above a float midpoint, exceptional lanes, shifted views,
offsets, opposing sampler choices, descriptor replacement and corruption.
The descriptor submission test runs fresh native, loose cache-only and
sealed cache-only children. The optional reference reports differences
from the same oracle and needs MSC. On an M3 Ultra, strict native matched
all 257 weights on each of the 2D and 3D ramps, both fresh and cache-only.
The reference matched the two endpoints on each ramp.

```sh
export CARGO_BUILD_JOBS=2 CARGO_TARGET_DIR="$PWD/target"
export MTL_DEBUG_LAYER=1 MTL_SHADER_VALIDATION=1
export MTL_SHADER_VALIDATION_ENABLE_ERROR_REPORTING=1
export MTL_SHADER_VALIDATION_REPORT_TO_STDERR=1 MTL_SHADER_VALIDATION_ABORT_ON_FAULT=1
work=$(mktemp -d)
export PORT_SHADER_CACHE="$work/shaders" PORT_PSO_CACHE="$work/psos"
export PORT_SHADER_CACHE_FALLBACK=0 PORT_SHADER_MANIFEST=0 PORT_PSO_MANIFEST=0
target=aarch64-apple-darwin
bindings() {
  cargo test --locked -p d3d12-metal --target "$target" --test gpu_native_bindings \
    -- --test-threads=1 --nocapture "$@"
}
PORT_SHADER_BACKEND=inprocess PORT_SHADER_COMPILER=native bindings --ignored --exact packed_filter::physical
PORT_SHADER_BACKEND=inprocess PORT_SHADER_COMPILER=native bindings --ignored --exact sampler_heap::immutable_after_ambiguous_write
bindings --exact native_descriptor_submission
PORT_SHADER_BACKEND=inprocess PORT_SHADER_COMPILER=msc bindings --ignored --exact packed_filter::reference
```

The linked fixtures are `packed::packed_samples_across_patch_bodies` in
`gpu_tessellation` and `native::textures::packed_samples_across_exports`
in `gpu_dispatch_rays`. Both are ignored physical tests. Inspect validator
stderr as well as the exit status. A passing sample probe does not waive
any full-postimage mismatch in dispatch replay.
