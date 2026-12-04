# Native DXIL waves

The native importer accepts checked scalar wave calls in compute and pixel shaders. Use
`native_dxil::translate` or the normal native compiler policy on the original
container. The default producer and the cache format are unchanged.

## Device and control flow

D3D advertises a 32-lane wave. The importer checks exact SM 6.6 and 6.7
`WaveSize` properties, SM 6.8 ranges and preferences, and agreement with
`PSV0` when present. A well-formed range excluding 32 is unsupported. Invalid
metadata is an input error. The preferred width is a hint inside the range.

A standalone compute consumer must call
`native_dxil::ComputeWaveRequirement::from_dxil(original)?.check(width)`
before dispatch. Supply the final pipeline's `threadExecutionWidth`. The
D3D12 path checks new pipelines, archive hits and re-specializations. Missing
container evidence conservatively requires 32. This check needs no converter.

Metal supplies the lane and width. Collectives stay at their SSA instruction,
including inside structured branches and loops. A forward-only block selector
visits each block once after all predecessors, which preserves the mask across
switch fallthrough. A selector with a backward edge can split a group across
iterations and is rejected. Optimizers must preserve these
calls across mask changes. Entry wrappers append `wave::parameters(ir)` to an
existing parameter list and use the shared checked body.

## Operations

* Lane queries, first and indexed reads, votes, integer and Boolean equality,
  ballots and bit counts operate on the current active lanes. Ballots clear
  every bit outside the real SIMD width, including the unused DXIL words.
  Reads of inactive lanes have no defined DXIL result and use the caller as a
  safe Metal source. Shuffles preserve floating-point bit patterns.
* Integer sums and products wrap. Signed extrema compare signed values.
  Floating sums and products permit the reduction order allowed by DXIL.
  Floating extrema reduce ordered integer keys, skip NaNs when numbers exist,
  preserve infinities and distinguish signed zeros.
* SM 6.5 integer `WaveMatch` removes a whole matching set per iteration.
  Multi-prefix count uses a ballot. For bitwise, sum and product each lane
  links to its nearest preceding peer. Five shuffle rounds cover a 32-lane
  wave, then one final shuffle reads the exclusive prefix. Even lanes with
  no preceding peers stay active. Masks may differ in inactive or
  out-of-width bits. The active bits must describe disjoint partitions.
  Floating equality and floating match decline because signed-zero and NaN
  equivalence is unresolved.
* Quad reads, swaps and SM 6.7 votes use groups of four. For whole compute
  waves the entry assigns logical thread IDs from the hardware SIMD index and
  lane. SM 6.6 2D quads cover adjacent 2 by 2 tiles within one Z plane. Linear
  quads cover four consecutive indices. Every dispatch ID, group-local ID and
  flattened group index uses that same assignment. For partial waves a
  quad-only shader uses native quad indices. Observable mixed ordering there
  and unproven shapes decline. Dispatch whole groups of the reflected size.

Compute wrappers call `wave::compute_parameters` and `wave::compute_ids` in
addition to `wave::parameters`. Verifiers call `wave::check_layout` after
checking individual instructions. The layout check applies to lane-index
implementations of neighbor reads too.

### Group barriers

The final pipeline width is uniform across a threadgroup, including its last
partial wave. For a group that fits in one admitted wave, a converged vote,
ballot, active reduction or first-lane broadcast is also group-uniform.
The barrier verifier retains divergent control and phi-edge checks. It
cannot infer a group-wide decision from two independent wave votes. The
barrier fixtures exchange shared values within one wave and across two waves
and check rejection of a nested divergent vote.

### Atomic append and undefined inputs

DXC sometimes leaves a phi input undefined on lanes that skip a reservation.
A group shader may broadcast this phi immediately after reconvergence when
the verifier proves the first active lane took the defining arm. It recognizes
`WaveIsFirstLane` and an exclusive bit count compared with zero. It checks a
single-entry arm, an unconditional join and every use of the phi. The emitter
initializes the nonleader storage because Metal passes it by value. The
contributing lane always overwrites that initializer. A later broadcast with
a different mask or an ordinary use of the undefined input still fails.

The append test compares the exact output multiset and guard words. Atomic
reservation order between waves is intentionally unspecified.

## Mesh and amplification integration

The wave module accepts SM 6.5+ mesh and amplification profiles. This alone
does not implement either stage. Their entry readers must call `wave::entry`,
supply the actual `ir.threads` and run `wave::check_module`. Their wrappers
supply `group`, append both compute and wave parameter strings, emit the ID
mapping before any use of group-local coordinates and reuse the checked
body. They must check `ComputeWaveRequirement` separately on each native
stage, using the final render pipeline's `meshThreadExecutionWidth` and
`objectThreadExecutionWidth` respectively. This includes cache hits. The
group hook unit test checks only the shared contract. Stage support and draw
validation depend on the corresponding wrapper.

## Pixel helpers

Pixel entries use native raster quads. Lane and width come from the Metal
fragment invocation. The emitter queries helper state at the instruction,
including after discard. It excludes helpers from default wave collectives,
returns false for `WaveIsFirstLane` on helpers and keeps quad reads, votes,
lane queries and `IsHelperLane` available to helpers. Other collective results
on helpers are undefined in DXIL. The SM 6.7
[include-helper attribute](https://microsoft.github.io/DirectX-Specs/d3d/HLSL_SM_6_7_Wave_Ops_Include_Helper_Lanes.html)
declines because it requires helper lifetime through the last wave operation.
Vertex waves and unsupported scalar widths also decline.

The physical draw uses a triangle edge and interior discards. It checks
neighbor IDs, helper votes, first-lane identity, ballot membership, count,
prefix and sum, including untouched pixels. This exercises a single-sample
render pass. No vertex wave or multisample coverage is claimed.

## Reproduction

The authored HLSL next to each DXIL fixture records the DXC command. Run the
following from the repository root on a physical Metal 4 Mac. The separately
named reference comparison also needs Metal Shader Converter.

```sh
export CARGO_TARGET_DIR="$PWD/target" CARGO_BUILD_JOBS=2 MTL_DEBUG_LAYER=1
export PORT_SHADER_CACHE="$PWD/target/wave-cache" PORT_SHADER_CACHE_FALLBACK=0
export PORT_PSO_CACHE="$PWD/target/wave-pso"
cargo test -p dxil-metal --lib --target aarch64-apple-darwin -- native_dxil --test-threads=1
cargo test -p dxil-metal --lib --target aarch64-apple-darwin -- compile_waves_for_both_platforms --ignored --test-threads=1
cargo test -p dxil-metal --lib --target aarch64-apple-darwin -- native_dxil::tests::gpu::waves --ignored --test-threads=1 --nocapture
```

The 45-thread fixture checks two dispatch groups against a CPU model. It
recovers wave membership before comparing results so that the test does not
require a particular assignment of group indices to waves. It checks sparse
participation, reconvergence, wrapping arithmetic, all four ballot words,
untouched stores and guard words. The partition test changes the mask at
each loop iteration, checks wraparound and exercises infinities, signed zeros
and NaN payloads. Quad tests dispatch in all three dimensions and cover both
full and partial waves.

See the [DXIL specification](https://github.com/microsoft/DirectXShaderCompiler/blob/main/docs/DXIL.rst),
[wave size ranges](https://microsoft.github.io/hlsl-specs/proposals/0013-wave-size-range/)
[compute quad mapping](https://microsoft.github.io/DirectX-Specs/d3d/HLSL_SM_6_6_Derivatives.html),
[partition semantics](https://microsoft.github.io/DirectX-Specs/d3d/HLSL_ShaderModel6_5.html)
and the [Metal Shading Language specification](https://developer.apple.com/metal/Metal-Shading-Language-Specification.pdf).
