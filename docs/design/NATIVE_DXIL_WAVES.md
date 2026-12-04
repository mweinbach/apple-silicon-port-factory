# Native DXIL waves

The native importer accepts checked scalar wave calls in compute and pixel shaders. Use
`native_dxil::translate` or the normal native compiler policy on the original
container. The default producer and the cache format are unchanged.

## Device and control flow

D3D advertises a 32-lane wave. The importer checks exact SM 6.6 and 6.7
`WaveSize` properties, SM 6.8 ranges and preferences, and agreement with
`PSV0` when present. A well-formed range excluding 32 is unsupported. Invalid
metadata is an input error. The preferred width is a hint inside the range.
Wave calls require the DXIL entry flag and, if present, the SFI0 feature.
`IsHelperLane` alone needs neither.

A standalone compute consumer must call
`native_dxil::ComputeWaveRequirement::from_dxil(original)?.check(width)`
before dispatch. Supply the final pipeline's `threadExecutionWidth`. The
D3D12 path checks new pipelines, archive hits and re-specializations. Missing
container evidence conservatively requires 32. This check needs no converter.

Metal supplies the lane and width. Collectives stay at their SSA instruction,
including inside structured branches and loops. A forward-only block selector
visits each block once after all predecessors, which preserves the mask across
switch fallthrough. A selector loop can split a group across iterations.
Calls before or after the loop are allowed when their guards run once.
Calls inside repeated intervals decline, including the fallback that
repeats a whole function. Optimizers must preserve these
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
initializes storage because Metal passes it by value. The contributing lane
overwrites that initializer for every observable broadcast. A later
broadcast with a different mask or an ordinary use of the undefined input
still fails.

An election may also require `WaveActiveCountBits(keep) != 0`. If no lane
wants an item, there is no reservation to broadcast. The verifier accepts
this case only when the same `keep` predicate guards every observable use.
It allows wrapping integer index additions before this branch and checks
their uses too. Reversing the branch or counting a different predicate
invalidates the proof.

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
fragment invocation. There is no fixed-width prefix or ballot assumption in
the fragment emitter. The draw test checks the advertised width of 32 on
the test device. A new target with a different fragment width would also
need a matching D3D capabilities policy. The emitter queries helper state
at the instruction,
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
following from the repository root on a physical Metal 4 Mac. Tests named
`against_reference` also need Metal Shader Converter.

```sh
export CARGO_TARGET_DIR="$PWD/target" CARGO_BUILD_JOBS=2 MTL_DEBUG_LAYER=1
export PORT_SHADER_CACHE="$PWD/target/wave-cache" PORT_SHADER_CACHE_FALLBACK=0
export PORT_PSO_CACHE="$PWD/target/wave-pso"
export PORT_SHADER_MANIFEST=0 PORT_PSO_MANIFEST=0
cargo test -p dxil-metal --lib --target aarch64-apple-darwin -- native_dxil --test-threads=1
cargo test -p dxil-metal --lib --target aarch64-apple-darwin -- wave --include-ignored --test-threads=1 --nocapture
cargo test -p d3d12-metal --test gpu_native_waves --target aarch64-apple-darwin -- --ignored --test-threads=1 --nocapture
```

The 45-thread fixture checks two dispatch groups against a CPU model. It
recovers wave membership before comparing results so that the test does not
require a particular assignment of group indices to waves. It checks sparse
participation, reconvergence, wrapping arithmetic, all four ballot words,
untouched stores and guard words. The partition test changes the mask at
each loop iteration, checks wraparound and exercises infinities, signed zeros
and NaN payloads. Quad tests dispatch in all three dimensions and cover both
full and partial waves.

The last command builds real native compute pipelines and a fragment library
in a temporary cache. A fresh cache-only process has an empty tool search
path and must report disk hits and zero conversions. Both processes dispatch
two groups through the D3D12 command list and check all 64 output words.
The library tests separately compile Metal libraries for macOS 26 and iOS
26. The hardware results below are from an Apple M3 Ultra running macOS.

## Local captures

Set `PORT_NATIVE_DXIL_MANIFEST` to a read-only portable PSO manifest directory
containing `records.p2m` and `blobs/`. Repeat the last command once per
manifest. It counts distinct inputs with the SFI0 WaveOps bit by stage,
reports declines by distinct compute recipe, builds the admitted compute
pipelines and replays exactly those keys in the cache-only process. It does
not dispatch arbitrary captured pipelines. Recipes alone lack resource
contents and dispatch dimensions.

With shared code at `1aee5252` and the wave changes through `aa91167f`, the
Alan Wake 2 manifest had 107 compute and six mesh inputs with WaveOps. Compute
included votes, width queries, compaction, reductions and neighbor reads.
The mesh entries used integer sums, prefixes, leader election and broadcast.
The Spider-Man 2 manifest had five compute compactions and one compute quad case.
Neither manifest had a WaveOps vertex or pixel input. None of the inspected
wave entries requested a width. The authored fragment and width tests cover
those gaps.

At that revision, 42 distinct compute pipelines from the first manifest built
and replayed. Of the remaining 65, 32 lacked a group convergence proof, 28
needed descriptor arrays, two needed texture atomics and one each needed an
undefined-input proof, different control flow or additional UAV semantics.
The second manifest declined five typed buffer atomics and one group barrier.
These counts depend on the other resource and stage implementations in the
checkout. The survey prints current counts. A pipeline build alone says
nothing about output equivalence.

### Original texture dispatch

For inspected kernels that use fixed float texture tables in space zero, a
separate test can supply deterministic data. Each case line gives the hex
recipe key, three group counts, then comma-separated square texture sizes
in SRV register order and UAV register order. Only use cases whose lane
sources, accesses and complete finite output coverage have been checked
for those dimensions. For the first manifest the tested cases were

```text
de7e675ce4536f87d144b2de5b69da6d 2 2 1 8,8,4,4,16,8,4 16,16,8,8,4,4
c65499151e97f34f11e72d98f67a02bd 2 2 1 8,8,8,4,4,4,16,8,4 16,16,16,8,8,8,4,4,4
db54adf378c9d10b7017e56918321e4d 2 2 1 8,8,8,4,4,4,16,8,4 16,16,16,8,8,8,4,4,4
64bd78b3c821b0a0267bf170929a7e34 2 2 1 8,8,4,4,16,8,4 16,16,8,8,4,4
```

Save the four lines in a local file and point `PORT_TEST_WAVE_TEXTURE_CASES`
at it. With the matching manifest still selected, run

```sh
cargo test -p dxil-metal --lib --target aarch64-apple-darwin -- subgroup_captures --ignored --test-threads=1 --nocapture
```

Each original shader and root signature runs through both native modes and
the reference converter. For each native mode all 13,440 constant-input
output words matched exactly. With varied inputs 9,630 of 13,440 words
matched exactly and the maximum absolute difference was below `4.8e-7`.
The test rejects nonfinite values and differences above
`1e-5 * max(1, abs(reference))`. This exercises synthetic texture data,
with no claim of frame parity or performance.

See the [DXIL specification](https://github.com/microsoft/DirectXShaderCompiler/blob/main/docs/DXIL.rst),
[wave size ranges](https://microsoft.github.io/hlsl-specs/proposals/0013-wave-size-range/),
[compute quad mapping](https://microsoft.github.io/DirectX-Specs/d3d/HLSL_SM_6_6_Derivatives.html),
[partition semantics](https://microsoft.github.io/DirectX-Specs/d3d/HLSL_ShaderModel6_5.html)
and the [Metal Shading Language specification](https://developer.apple.com/metal/Metal-Shading-Language-Specification.pdf).
