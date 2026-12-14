# Native DXIL compute translation

Pass the original DXBC container and the matching global root signature to
`dxil_metal::native_dxil`. The translator reads the DXIL program directly in
Rust. It produces MSL and a binding contract without loading a converter,
creating a device, opening a cache, or selecting a runtime policy.

```rust
use dxil_metal::{native_dxil, CompileOptions, CompileRequest, RootSignature, RootSignatureDesc};

fn translate(bytes: &[u8], desc: RootSignatureDesc)
    -> Result<native_dxil::Translation, native_dxil::Error>
{
    let root = RootSignature::new_deferred(desc);
    let options = CompileOptions::default();
    let req = CompileRequest::new(bytes, Some(&root), &options);
    native_dxil::translate(&req)
}
```

The single compute entry and stage can both be implicit. An explicit entry
or stage must agree. `Translation.source_entry` identifies the original.
Compile `msl` as Metal 4 with safe math and precise floating-point functions.
Look up exactly `reflection.function_name` (default `port_compute`). The MSL
uses `host_name` and disables implicit contraction. Dispatch with the original
`StageInfo::Compute.threadgroup_size` after checking the device and pipeline
limits. The library producer must enforce the requested GPU family and OS
target and include them, the effective flags, pass selection and compiler
identity in any artifact key. Reflection lists root locations, has empty
`json`, and needs no converter function constants. `access` describes
possible resource use.

Only `Error::Unsupported` returns true from `is_unsupported()`. Callers may
choose a compatible reference for that case. Propagate `Invalid`, failed
postconditions, Metal errors and runtime contract violations. A caller must
resolve an incompatible binding before encoding. Translation checks the
invariants needed by this subset. It does not authenticate the input, verify
container signatures, or implement the full DXC validator.

This standalone entry handles a subset of single-definition `cs_6_0` through
`cs_6_8` programs. Use default compile options and an explicit global root
for resources. Legacy bytecode, library exports, embedded root selection,
unsupported options and other stages require their own paths. The supported
compatibility flags here are bounds checking, disabling NaN/Inf optimization
and sampler LOD bias. Even with default flags the native path bounds table
loads, uses safe math and honors separate sampler bias.

## Import and optimization

- `stream` reads bounded LLVM records and abbreviations. `decode` resolves
  types, symbols, constants, relative value IDs and function bodies.
  `metadata` cross-checks the profile, entry point, resources, group size
  and available PSV records. See the [DXIL specification](https://github.com/microsoft/DirectXShaderCompiler/blob/main/docs/DXIL.rst).
- `ir` retains typed SSA values, source instruction positions and explicit
  terminators. `cfg` checks dominance, branch targets and incoming phi edges.
  `verify` also checks signatures, access masks, handle annotations and
  optional operands. Both ordinary handles and SM 6.6 binding handles resolve
  symbolically. An unsupported instruction is checked even if later passes
  could remove it.
- `emit::body` accepts a stage-specific return statement. It emits parallel
  edge copies, diamonds, switches and natural loops. Crossing regions can
  use guarded blocks. For group rendezvous and fragment gradients the
  [convergence checks](../../../../docs/design/NATIVE_DXIL_CONVERGENCE.md)
  require matching source iterations and preserve the original sites.
  A dead incoming value may be omitted. For supported live `undef` edges,
  the compiler chooses and records bits and keeps subsequent effects. See
  [PHI inputs](../../../../docs/design/NATIVE_DXIL_PHI_REFINEMENT.md),
  [workgroup synchronization](../../../../docs/design/NATIVE_DXIL_COMPUTE_SYNCHRONIZATION.md)
  and [fragment gradients](FRAGMENT_GRADIENTS.md). Inspect
  `NativeTranslation::source_notes()` for source choices and assumptions.
- Compute operations include thread and group IDs, scalar Boolean, 32-bit
  integer and float operations, comparisons, casts, bit operations, dot
  products, selected math intrinsics and legacy packed half conversions.
  See [precision](PRECISION.md) for additional scalar and storage rules.
  Explicit denormal modes, unsupported precision/feature flags, live
  undefined operands and unimplemented intrinsics decline. The packed
  conversion uses bit operations for round-toward-zero and signed subnormals.
  See [Direct3D 11.3 §3.2.2 and 22.4](https://microsoft.github.io/DirectX-Specs/d3d/archive/D3D11_3_FunctionalSpec.htm).

`translate_unoptimized(req)` uses the same importer, verifier, ABI and
emitter as `translate(req)`. `translate_with_passes(req, passes)` accepts an
individual selection starting from `Passes::NONE` or `Passes::default()`.
`inspect(req, passes)` also returns the input and output SSA dumps. Their
debug spelling can change. The ordered `translation.optimizations` records
identify the pass, original block, instruction or exit, value and reason.

The optional passes simplify exact integer and bit operations, prune constant
edges and unreachable blocks, merge identical local expressions and remove
dead pure values. Each changed IR pass reruns verification and rebuilds the
access plan. Four rounds bound the work. The final lowering can narrow
read-only buffer loads to observed words. Legacy address-only loads always
respect observed lanes because no descriptor limit protects extra reads.
The DXIL disable-optimization flag suppresses all optional changes. A small
allowlist keeps new memory, stage and subgroup operations ordered and live.

The off-by-default Cargo feature `experimental-scope-guards` sets
`Passes::group_guards` for compute. It changes only the scoped emitter.
In the verified loop schedule, the first pending forward destination
beyond a block bounds a region that can only be entered at that block.
One outer test can guard this region. A fresh frontier inside the test
retains all internal skips and restores the enclosing frontier at the
join. The emitter never splits a nested loop or moves a phi copy, wave
operation or memory access. Split barriers and masked schedules retain
their original guards. Compare the emitted MSL for this scheduling choice.
It does not rewrite the SSA or add an instruction rewrite record.

The opt-in `experimental-checked-wave-width` feature sets
`Passes::checked_wave_width`. It specializes compute
[WaveGetLaneCount](https://learn.microsoft.com/en-us/windows/win32/direct3dhlsl/wavegetlanecount)
to 32 only under the existing device contract. The result includes
inactive lanes, even in a partially populated group. The compiler folds
constant integer or Boolean phi inputs only when all incoming edges
agree. It rechecks the optimized graph before emission.

For every native compute pipeline, reconstruct `ComputeWaveRequirement`
from the original DXIL. Check the final Metal
[threadExecutionWidth](https://developer.apple.com/documentation/metal/mtlcomputepipelinestate/threadexecutionwidth)
even after a cache hit, archive load or respecialization. The optimized
library may have lost every wave call. A different execution width
must still fail when the original shader requires 32. Leave the pass
disabled in any driver that cannot enforce this contract.

The separate `experimental-branch-regions` feature sets
`Passes::branch_regions` for compute. In a scoped schedule, a forward
destination with a single incoming arm can run immediately after the
edge copies and selector assignment. That arm ends at the first pending
external entry or enclosing boundary. Switch labels sharing a target
use one arm. A later join still observes the union of incoming lanes.
Loop latches keep their selector through the entire iteration. The
scheduler limits optional nesting to 32 levels and uses the iterative
writer for deep natural loops. Masked and split schedules take precedence,
then branch regions, then grouped guards. The tests exercise crossing
diamonds, loop exits, switch phis, duplicate edges and convergence.
For a reducible compute graph that otherwise needs a repeated block
selector, the feature can also choose this schedule when the whole
shader is free of wave and quad calls. This includes the side exits.
A second eligible shape has every wave or quad operation in an acyclic
prefix before the first loop. The prefix retains the original selectors,
lane masks and edge copies. Only the independent suffix changes. A lane
can bypass a loop entirely, so the first loop still checks all incoming
transfers. Votes inside or after the loop prevent this transformation.
Irreducible graphs retain the original selector and admission rules.

The prefix fixture compares a ballot, a prefix sum and a divergent loop
with a CPU reference. It also checks the storage left by lanes that
exited early. Run the hardware checks with and without Metal validation.
The second hardware command additionally needs Metal Shader Converter.

```sh
wave_tests() {
  cargo test --locked -p dxil-metal --lib --target aarch64-apple-darwin \
    --features experimental-checked-wave-width,experimental-branch-regions \
    -- --test-threads=1 "$@"
}
wave_tests native_dxil::tests::waves:: native_dxil::tests::convergence:: native_dxil::emit::flow::
wave_tests --ignored --exact native_dxil::tests::gpu::waves::dispatch_independent_loop_after_wave_prefix
wave_tests --ignored --exact native_dxil::tests::gpu::waves::dispatch_wave_prefix_against_reference
```

Build a separate player and cache for each feature set. Rebuilding without
the feature restores the ordinary emitter. `Passes::NONE` and the DXIL
disable-optimization flag also suppress grouping. The feature is a test
configuration and has no whole-frame promotion evidence.

The opt-in `experimental-indexed-reuse` feature enables
`Passes::reuse_texture_slots` in fragment shaders. A checked directory
entry can supply another explicit sample, load or size query when all
incoming paths leave the same verified binding row and SSA index selected.
The first check retains its quad rejection vote when helpers are required.
By itself, reuse preserves each instruction's null test and read. An
implicit sample, derivative, different selection, discard, effect or
unknown predecessor invalidates the proof. A single reverse-postorder
pass treats every unvisited predecessor as unknown, so loop headers cannot
inherit a selection from a previous iteration. `indexed_draw::physical` covers divergent
indices, uncovered neighbors, nulls and unwritten slots in both vertex and
mesh pipelines, including cache-only playback.

The additional `experimental-grouped-texture-loads` feature uses that
same slot proof to share a null test across independent 2D float SRV
loads in one block. The directory check stays at the first access. Only
the coordinates' independent unsigned integer arithmetic can move ahead
of a read. Extracted values stay after their producers, and a dependent
address, another resource, a derivative or any effect ends the group.
Null results remain zero. Each non-null read uses the original mip and
offset. The feature requires its own cache namespace.

The opt-in `experimental-quad-read-loops` pass reconstructs a single
iteration of a read-only loop before a later derivative. The header
still waits for all lanes in the quad, including helpers. Only active
lanes enter the body. Each denied selection stops its lane before the
load. At the iteration boundary, one vote rejects the quad if necessary.
The fault path picks the earliest failed site in masked execution order
and then the lowest lane at that site. A loop with a discard, derivative,
nested loop, effect, unrecognized operation or ambiguous exit keeps its
original schedule. A root SRV with no view length also rules out the pass. The pass uses a separate cache namespace.

With `experimental-iteration-vote` the same eligible read loops use
one quad minimum after each step. Lanes report the first fault rank,
`UINT_MAX - 1` to continue or `UINT_MAX` to exit. A failing lane always
wins over continued work. A ballot still picks the lowest lane at the
earliest site. Lanes that skip the loop do no work in its body and
stay present for the first vote.

The opt-in `experimental-constant-srvs` pass applies to static raw and
structured SRV tables on read-only indexed fragment paths. It selects an
in-range word address or a constant zero word before each load. A grouped
record uses a constant zero record sized for the largest eligible stride.
A partial [raw load](https://learn.microsoft.com/en-us/windows/win32/direct3dhlsl/ld-raw--sm5---asm-)
keeps its in-bounds components. Root SRVs, dynamic arrays, inactive
bindings, atomics, writable stages and ordered layouts retain the original
address space. Descriptor validation and the table ABI are unchanged.

The optional `experimental-predicated-pages` lowering extends the shared
texture base. Only a valid sparse lookup can select real page memory.
Direct mode uses a constant all-present page to describe linear records.
Rejected indices also use this metadata for the calculation, but the
independent range test still rejects them before any record access. A
missing sparse bit fails, a written null resolves to the reserved null
slot, and a populated entry uses the same prefix popcount. This changes
neither the directory layout nor the timing or order of fault votes.

With `experimental-shared-pages`, a fragment shader can reuse a sparse
directory page across a run of checked registers. The index must be an
aligned left shift with a constant low-bit suffix. For an unaligned
directory origin, the suffix must be at least the low bits of the origin
in that aligned span. A lookup can only use a page selected on every
incoming path, after the last derivative when one is present. Each
executed lookup must satisfy the original range, resident and null
checks, and reports the original register on failure. A skipped arm
does no lookup. The direct table retains its original slot numbering.

The separate `experimental-page-groups` option checks up to eight
unconditional accesses to one such page together. The base index must
have exactly the same valid interval at every member. A missing bit
rejects the first request in program order, even when several bits are
absent. An explicit null is present. Each actual access retains its
own null check. A later use of the same immutable row can reuse a
checked slot from a dominating group within the same page run. A join
requires all predecessors to agree on the owner and every saved slot.
Unknown edges, including loop backedges, stop reuse. Other requests
keep their own checks. A shared fault routine arbitrates the first
report with the same atomics.

The opt-in `experimental-repeat-levels` pass recognizes an indexed
SampleLevel in a read-only fragment loop header. A zero-based induction
variable increments by one, and the texture register is a fixed base plus
a descending unsigned ordinal shifted right by 1 to 4 bits. Each lane
checks and samples on entry and on every change of quotient, including
wraparound. Only a single user of the descriptor row with invariant
coordinates, sampler and LOD is eligible. Shared page state, helper-lane
votes and gradient sites stay on their original paths.

The opt-in `experimental-channel-vectors` pass recognizes a private
four-float array initialized from the four components of one SampleLevel
result. A single load masked to lanes 0 through 3 can read the original
vector directly. An aliasing store, another consumer of the allocation,
a different source, or a control-flow edge between transfers prevents
the transformation. Sampler, resource and null handling stay at the
original sample site.

The opt-in `experimental-predicated-scalars` pass uses Metal selects for
fractional parts and checked float-to-integer conversions in compute and
ordinary fragment stages. The conversion sees an in-range operand even
when both arms execute. Incoming infinities still produce NaN for
[`frc`](https://learn.microsoft.com/en-us/windows/win32/direct3dhlsl/frc--sm4---asm-).
Overflow still clamps and NaN converts to zero for
[`ftoi`](https://learn.microsoft.com/en-us/windows/win32/direct3dhlsl/ftoi--sm4---asm-)
and [`ftou`](https://learn.microsoft.com/en-us/windows/win32/direct3dhlsl/ftou--sm4---asm-).
A proved texture coordinate retains its narrower conversion. Linked
geometry and tessellation preambles keep the original lowering.
`fractional_parts_and_saturating_casts_preserve_defined_bits` compares
all outputs of the two paths under both root layouts and checks an
independent CPU result. This includes the device's denormal choice for
the fixture, which does not request preservation.

The opt-in `experimental-mip-extents` feature reuses a level-zero
`GetDimensions` on a checked fragment Texture2D. Every predecessor must
carry the same query and view. An intervening read of inline root words
leaves the checked slot intact. A buffer-backed constant load remains
a barrier to reuse. At a reused level-zero producer the shader queries
the base of the bound view under its original null check and selects
zero sizes for a zero count. Halving each view dimension with floor
and clamping to one follows [Metal's mipmap layout](https://developer.apple.com/library/archive/documentation/Miscellaneous/Conceptual/MetalProgrammingGuide/Mem-Obj/Mem-Obj.html).
The shift stays in range even for a rejected mip. Invalid levels return
zero sizes and retain the view count. An explicit null has count zero.
[Direct3D resinfo, §22.4.14](https://microsoft.github.io/DirectX-Specs/d3d/archive/D3D11_3_FunctionalSpec.htm)
defines dimensions relative to the bound view. For mips hidden by an LOD
clamp this preserves the existing dimensions of the view.

The opt-in `experimental-shared-texture-base` feature selects the table
or sparse directory base once for repeated indexed fragment reads of
2D float textures. The checked register and slot intervals must have a
common end and rebasing. Each site still tests its own range before
reading any directory page and resolves explicit nulls separately from
unwritten entries. An invalid lookup cannot address a record. Quad fault
votes, helper participation and typed resource reads stay in place.

The opt-in `experimental-constant-cbv` feature uses Metal's read-only
constant address space for ordinary fragment root CBVs. Each live word
still checks the pointer and declared byte length. A failed check selects
a separate constant word containing the existing zero result before any
load. Submission still validates the root address, complete allocation
range, lifetime and aliasing. Inline constants, table CBVs, ordered and
atomic accesses retain their existing paths.

The opt-in `experimental-coordinate-casts` feature traces scalar SSA
values from a 2D SRV's width, height or mip count. The
[Metal feature tables](https://developer.apple.com/metal/Metal-Feature-Set-Tables.pdf)
bound these extents by 32,768 on supported families. Multiplying by a
proven unit-interval value cannot overflow a uint. Subtracting half a
texel still needs a lower clamp. A mip limited by both zero and the
level count is safe even if the original input was nonfinite. The
pass leaves arbitrary values, buffer sizes, unknown products and
merges on the [checked conversion](https://learn.microsoft.com/en-us/windows/win32/direct3dhlsl/ftou--sm4---asm-)
path. It never changes an address calculation's texture or residency
checks.

With `experimental-shared-sample-guards`, compatible explicit
2D filters share the texture null test. All callers of a helper must
address fixed sampler slots in one root table. The caller still checks
the texture register and sparse directory. The helper returns zero for
a null texture before addressing the selected sampler or calling any
texture member. The sampler state and bias remain dynamic. A variable
slot, mixed table, excluded binding or ordered access preserves the
per-site check for the whole group. The inline endpoint wrapper keeps
its own caller guards.

With `experimental-level-endpoints`, an ordinary 2D SampleLevel can
take a direct first or last mip fetch when the biased request and both
the view and sampler allow that endpoint. The shared helper handles
packed formats, legacy metadata, nonfinite requests without a provable
endpoint and fractional intervals. This never substitutes a fractional
hardware LOD for the explicit two-level blend.

The opt-in `experimental-primary-mip` feature enables the shared
gradient and explicit level helpers. For ordinary 2D samplers, choose
the first mip before fetching. Point samples use the original rounding
rule. Exact integers and clamped endpoints take one fetch. Interior
blends use the same two endpoints, weight and order as before. Packed
textures, zero-word samplers and nonzero offsets retain their existing
paths.

The optional `experimental-shared-levels` feature enables
`experimental-shared-filters`. With four or more compatible explicit
2D mip samples, the pixel shader shares the level selection, hardware
and packed filtering code. Each call stays behind its own null check
with its own texture, sampler, coordinates and unbiased LOD. The helper
adds the signed sampler bias once. Projected mips, nonzero offsets,
comparisons, implicit derivatives and view floors do not qualify.

The opt-in `experimental-short-gradient-lines` feature enables
`experimental-shared-gradients` and specializes its ordinary one- and
two-tap filters. It keeps the original footprint, bias, mip selection,
sample positions and blend. Longer lines still run the complete loop.
Packed views retain the mapped border, address modes and integer
accumulation in a separate function. This applies only to repeated
explicit 2D gradients with zero offsets and no instruction clamp.
Descriptor validation and the null result stay in the caller.

In a fragment, `experimental-structured-fields` checks one complete
structured SRV element for successive reads through the same static
table handle and SSA index. Independent fields may span scalar unpacking
such as masks, fixed shifts, bitcasts and arithmetic. The arithmetic stays
in its original order. A different index, a different resource, a call
or an effect ends the group. The descriptor validator already rejects
partial elements. The emitter proves the last byte of each live field
fits in the stride, widens the index before multiplication and checks
the pointer and view length before accessing memory. Null and out-of-view
loads return zero. Raw views, dynamic field offsets, root addresses and
atomic aliases retain the existing checks.

The compute pass `experimental-structured-words` is independent of the
fragment grouping above. For a single structured SRV in a static
descriptor table it can check each live 32-bit word separately. The
stride must be 4 to 2,048 bytes. Both the stride and literal field
offset must be multiples of four. Every requested lane must fit in
the declared record. The pass excludes
dynamic handles, counters, coherent or raster-ordered views, possible
atomic aliases, writes and root addresses.

The descriptor's low 32 bits specify a byte count. For a stride of
`s` words, no record starting at index `ceil(2^30 / s)` or later can
contain a readable word. The compiler caps the unsigned index there
**before** multiplying. Even the final lane stays below
`2^30 + 2 * 512`. A read needs both a non-null buffer and a word index
below `byte_count >> 2`. Only the successful arm forms the address.
This preserves the byte check even on deliberately truncated test
views. Runtime descriptor validation still requires complete records.

Turning on **both** features also groups compute loads from one
verified element. Each member must qualify for the word checks above.
The first read tests the non-null buffer and the exclusive end of the
last requested word, including any gaps. The complete path then forms
one pointer and reads only the requested lanes. A short view takes the
[per-field fallback](emit/partial_record.metal), which checks each
requested word and leaves missing words at zero. The compiler gives
each lane its own lifetime so a partial vector assignment does not
keep the other lanes alive across a loop.

The [test shader](fixtures/read_record.hlsl) reads ten words per
40-byte element and leaves two output words untouched per thread.
The physical test checks all three configurations against 64-bit host
addresses, including a null descriptor, byte limits inside a word,
and indices whose 32-bit byte offsets would wrap. Run the device
tests once without validation and again with the API and GPU validation
layers enabled.

```sh
cargo test --locked -p dxil-metal --lib --target aarch64-apple-darwin \
  --features experimental-structured-words,experimental-structured-fields \
  -- structured_words --test-threads=1
cargo test --locked -p dxil-metal --lib --target aarch64-apple-darwin \
  --features experimental-structured-words,experimental-structured-fields \
  -- structured_words --ignored --test-threads=1
```

### Static constant rows and half conversion

`experimental-table-rows` checks the last requested word of a fixed
table CBV row once. A row that uses only Y and W still needs 16 bytes
for the fast path. A shorter view can supply Y alone. The
[fallback](emit/partial_record.metal) checks each live word and returns
zero for a missing word or a null binding. This pass works in compute
and ordinary graphics stages, independently of structured SRV grouping.

`experimental-draw-half-carry` and `experimental-half-carry` select
the same widening operation for graphics and compute respectively.
The [fragment test](fixtures/draw_half.hlsl) exposes the bits of both
results as integers. Each pixel receives a different low half and its
complement in the high half. The test compares all 65,536 pairs with a
CPU oracle, including the sign and signaling bit of each NaN.

Run the [math proofs](../../../../docs/design/NATIVE_COMPUTE_PASSES.md)
and check the emitted code on a physical Metal 4 device. Repeat the
device checks with Metal API and shader validation enabled.

```sh
cargo test --locked -p dxil-metal --lib --target aarch64-apple-darwin \
  -- --ignored dispatch_cbv_spans half_widen_preserves_every_encoding \
  draw_half_carry_preserves_every_encoding --test-threads=1
```

### Static runs and cube terms

Two independent compute experiments share checks at different points in
the shader. Both are disabled by default.

* `experimental-static-runs` enables `static_fields` and `structured_words`.
  A [run](emit/record_reads/static_runs.rs) contains two to eight adjacent
  four-word loads from one structured SRV handle in one basic block.
  All four lanes of each load must be requested. The emitter rechecks
  the handle, offsets, types and intervening instructions before moving
  the loads to the first site. Pure scalar work stays in place. A null
  pointer or a byte length short of the final word takes the per-field
  path, which still returns every complete word in the requested range.
  The [fixture](fixtures/static_run.hlsl) exercises every byte length
  from 0 through 128 and null pointers with nonzero lengths.
* `experimental-cube-terms` enables `cube_weights`, `cube_centers` and
  `rgb_words`. The [weighted filter](texture/cube_centers.metal) already
  selects the primary tap in place of each inactive neighbor before
  testing whether the packed RGB sum fits in one word. The primary
  weight is positive, including at a cube corner. If the sum needs the
  wider RGB accumulator, repeating the selected primary bits with a
  weight of zero leaves both the integer sum and the special-value
  maximum unchanged. This removes three weight tests per
  fallback without reading an absent texel. It leaves signed formats,
  corner division, mip interpolation and the
  [packed sampling requirements](../../../d3d12-metal/NATIVE_CUBE_FILTER.md)
  intact.

Run the emitter tests first. The two offline checks need the Metal tools.
Repeat the final dispatch with Metal API and shader validation enabled.

```sh
compute_checks() {
  cargo test --locked -p dxil-metal --lib --target aarch64-apple-darwin \
    --features experimental-static-runs,experimental-cube-terms \
    -- --test-threads=1 "$@"
}
compute_checks native_dxil::tests::static_run:: native_dxil::tests::sampler_lod::centers::terms::
compute_checks --ignored --exact native_dxil::tests::static_run::compile_static_run_for_apple_targets
compute_checks --ignored --exact native_dxil::tests::sampler_lod::centers::terms::compile_masked_rgb_terms_for_each_target
compute_checks --ignored --exact native_dxil::tests::gpu::static_run::preserve_every_prefix_of_a_static_run
```

For compute, `terminal_texture_writes` can omit the per-thread fence after
an ordinary texture store. [MSL §6.13.17](https://developer.apple.com/metal/Metal-Shading-Language-Specification.pdf)
defines the fence in terms of later reads by that thread. The pass walks
backwards through all predecessors, including loop edges. It requires every
path after the store to contain only pure work. A possible read through a
different handle is enough to keep the fence. Atomic and globally coherent
stores retain their ordering. Resource declarations, submission checks and
command barriers are unchanged. The `terminal_store.hlsl` fixture checks
the retained loop fence and the final store against an integer CPU result.

The experimental `direct_zero_lod` pass applies to a compute entry with
one ordinary `SampleLevel` outside any loop and a verified positive-zero
level. The `experimental-sample-lod` build feature opts the default pass
list into this experiment. The generated code checks the live texture
and sampler inside the original guards. It issues one level-zero fetch
only when the full filter would do the same. Other bindings enter a
separate function. A point sample of a tagged noncube image can reuse
the exact per-level reader there when both floors and bias are zero
and the sampler has ordinary nonzero limits. All other cases keep
the full filter. Restricting the pass to one site outside loops bounds
the number of calls to one per invocation. The
`packed_filter::physical` test rebinds both descriptors after recording
and checks the returned words, null behavior and rejection of an invalid
view minimum.

### Combining the fragment passes

Each feature below is off by default. Build the producer and playback
tools together, identify the
[actual linked compiler](../../../../tools/shader-promotion/COMPILER_BUILD.md),
and prepare a new cache for the exact feature set. A smaller entry can
still cost more on the GPU. See the
[measurements and controls](../../../../docs/FRAGMENT_PERFORMANCE.md).

* `experimental-distinct-mips` uses an existing checked mip count
  and a comparison between two unsigned levels capped by that count.
  A null view cannot take the unequal edge when both levels become
  zero. Keep the guard for a different view, an ambiguous predecessor
  or a cap that could wrap.
* `experimental-fragment-joins` removes a block predicate only when
  every scheduled path must reach that block. The check accounts for
  loop exits and lanes parked at a return. It does not remove a
  descriptor check or change the derivative schedule.
* `experimental-shared-pixel-outputs` matches equivalent terminal
  blocks in lockstep. Select the differing operands of matching color
  operations. Require identical operation flags, control flow,
  dependencies and output order, then revalidate the graph. A kill
  or an unrecognized effect prevents merging.
* `experimental-coordinate-fractions` uses the existing finite range
  proof for a texture coordinate to avoid checking it a second time
  at [`Frc`](https://github.com/microsoft/DirectXShaderCompiler/blob/main/docs/DXIL.rst#frc).
  A finite fraction is strictly below one. Fold its direct comparisons
  with that exact literal in either operand order. Retain comparisons
  with zero and interior weights. An unbounded input can produce NaN
  and keeps both the exceptional case and its original comparison.
* `experimental-early-page-rank` calculates the prefix rank with
  the group availability mask. It never reads a texture record before
  rejection has been ruled out. `experimental-directory-loads` reads
  the invariant directory fields under the original tag. A direct
  table and a sparse directory still use their respective layouts.
* `experimental-null-regions` skips a read-only texture region only
  when its complete observable result for an explicit null is known
  to be positive zero. The original slot selection has to succeed
  first. The proof includes view dimensions, dependent values and
  exits to the rest of the shader. A missing slot must still fault.
* `experimental-ordered-saturate` selects the upper-clamped value only
  on an ordered positive input. This maps NaNs and both zero signs to
  positive zero as required for
  [saturation](https://learn.microsoft.com/en-us/windows/win32/direct3dhlsl/saturate--sm4---asm-).
  An arbitrary pair of floating min and max operations need not have
  those semantics. The separate `experimental-native-saturate` switch
  takes precedence if both are selected.
* `experimental-packed-taps` shares the packed 2D spatial filter for
  compatible explicit and gradient mip requests. Shifted taps follow
  their own address calculation.
* `experimental-complement-comparisons` expresses an unordered
  inequality as the negation of the opposite ordered relation.
  [LLVM comparison predicates](https://llvm.org/docs/LangRef.html#fcmp-instruction)
  define the unordered result when either operand is NaN.
* `experimental-guarded-roots` selects the input of a square root
  only when the alternate result is positive zero and the branch
  has no other effects. Negative zero remains distinct.
* `experimental-joined-arithmetic` shares the last scalar instruction
  after an operand join. Its flags and operand order must agree.
  `experimental-adjacent-tests` combines two pure tests on paths
  with identical incoming results. `experimental-direct-phi-edges`
  bypasses a single-predecessor empty jump and updates every affected
  [phi](https://llvm.org/docs/LangRef.html#phi-instruction) together.
* `experimental-linear-mip-pairs` computes one or two tap positions
  once for neighboring linear mips over a full view range.
  `experimental-guarded-endpoints` handles a proven first or last
  explicit level after the null check. Both keep the general filter
  when a clamp, format or sampler prevents the shortcut.
* `experimental-directory-owner` selects a valid read-only record
  for an untagged root before reading directory fields. It preserves
  the original root, the nullable fault pointer and dense addressing.
* `experimental-entry-words` reuses components from a constant,
  fully covered entry-block [legacy buffer row](https://github.com/microsoft/DirectXShaderCompiler/blob/main/docs/DXIL.rst#cbufferloadlegacy).
  Type, handle and row must match and writes and atomics disqualify
  the shader. Per-word checks remain in the original load.
* `experimental-shared-footprints` reuses the normalized line for
  equal explicit 2D gradient operands in a block. Scaling requires
  a square power-of-two view, a compatible two-tap filter and a
  checked exponent range. Size, sampler, bias and null handling
  remain per lookup.
* `experimental-footprint-edges` carries that calculation to a successor
  with exactly one incoming edge when the same immutable operands are
  available. The original leader still executes first.
* `experimental-outline-footprints` shares the builder body when at
  least two distinct reusable plans are present. Samples retain their
  own view checks and fallback paths.
* `experimental-loop-defaults` initializes a nested loop's join
  from the guest's literal zero-trip edge. A nonempty loop still
  executes the parallel edge copies. Undefined or refined operands
  and ambiguous joins keep the original schedule.
* `experimental-constant-rows` shares the checked base across two or
  more live words of a fixed, fully covered 16-byte legacy root CBV
  row. A null root selects an indexed zero backing of at most 256
  bytes. No load widens. Dynamic, partial and out-of-budget rows
  retain the individual word checks.
* `experimental-coordinate-clamps` omits a clamp only when the
  coordinate and bound trace to the same scalar extent. Dimensions
  from a different query cannot supply the proof. The zero-extent
  case and unsigned wraparound are part of the analysis.
* `experimental-capped-mips` uses the dimensions from a checked
  level-zero query when the requested mip is capped by that query's
  own level count. Null views still have zero dimensions. An arbitrary
  level keeps the full bounds test.
* `experimental-srv-bounds` checks raw bytes, constant fields or
  complete records against the immutable view's 32-bit byte length.
  The GPU address stays full width. Short records and unaligned final
  words must retain the original per-access result.
* `experimental-compact-footprints` packs two bounded scale fields
  in an existing shared gradient plan. The reserved zero value uses
  the complete filter. This pass preserves the one-tap threshold,
  explicit bias, per-view extent and mip checks.
* `experimental-bounded-saturates` drops the upper clamp only where
  every incoming path proves the ordered test against one false.
  The lower test still handles NaN and negative zero.
* `experimental-falling-ramps` reuses a live power-of-two product
  for an isolated pair of saturations. Only the matched five-operation
  chain and exact reciprocal constants qualify. Unordered inputs
  still produce the upper endpoint.
* `experimental-inert-channels` can stop processing components in
  a reverse loop when the next step is an identity and the remaining
  weight cannot increase. It keeps the descriptor checks and the
  original threshold. A live change on the skipped edge disqualifies
  the transformation.
* `experimental-mip-pairs` chooses the first required neighborhood
  in a closed null region and visits the second only if both are
  required. The read-only arms must agree on the view, coordinates,
  components and operations apart from the mip. An unproved fraction,
  escaping intermediate or different swizzle keeps the original arms.

`experimental-fragment-visibility` also needs runtime support. A
separate compute function validates a bounded set of possible texture
selectors for a single indirect dispatch. The fragment can test an
immutable copy of the read-only depth input only after the sidecar
passes its checks. Rejection, a missing sidecar or a mismatched
version keeps the ordinary checked behavior. The final depth test
remains in place. **Keep this experiment out of default playback.**
The observed difference between fragment and stored depth is not a
general error bound for the GPU.

## Binding and submission contract

Use the existing `RootSignatureLayout` and `runtime::DescriptorTableEntry`.
Buffer 2 holds the root image. Offsets in
`Binding` are bytes in that image. Tables point to arrays of 24-byte slots.
Their indices include explicit offsets and APPEND ranges. Static sampler
indices follow declaration order, including reversed register order. Preserve
padding, register spaces and visibility. Root descriptors are GPU addresses.
Inline constants occupy exactly the stated number of words. A referenced row
must fit and have a known index.

The ordinary submission checks follow. Cached libraries need the same
evidence as fresh builds. Some plans additionally require private arguments
or GPU checks. The renderer documents [mip views](../../../d3d12-metal/NATIVE_MIP_PROJECTION.md),
[inactive reads](../../../d3d12-metal/NATIVE_INACTIVE_SRVS.md),
[indexed buffers](../../../d3d12-metal/NATIVE_INDEXED_RAW.md) and
[indexed textures](../../../d3d12-metal/NATIVE_INDEXED_TEXTURE.md).
Honor each plan's root layout, final view checks and completion reports.
Decline a variant if its required host contract is unavailable.

1. Resolve each potentially accessed slot, including static samplers. Call
   `ResourceAccess::check_descriptor` on the final, stable bytes of every
   table slot. Keep tables, views, root arguments and backing allocations
   alive, ordered and resident through completion. Check aliasing separately.
   The access flags cannot justify weaker barriers or prove disjoint views.
2. Match raw, structured and constant buffer view kinds and exact strides.
   Table sizes must be faithfully represented by the low 32 metadata bits.
   Prove the true backing extent independently of the encoded size. A null
   buffer reads zero and drops stores. Word accesses outside a table view
   do the same. Supply aligned, valid addresses and in-range accesses for
   root descriptors, which carry no allocation size. An unsized root buffer
   cannot answer a dimensions query.
3. Match the actual texture dimension, array or cube shape, mip/slice range,
   component mapping, numeric class, format conversion and Metal usage.
   Require compatible filtering and write rounding. For example, keep
   unverified reduced-precision stores out of promotion. Ordinary color
   operations include load, store, dimensions, explicit level and gather
   where defined for the dimension. A null texture reads zero and drops
   writes. A bound out-of-range load retains missing component defaults.
   See the [Metal Shading Language specification](https://developer.apple.com/metal/Metal-Shading-Language-Specification.pdf).
   Nonzero resource minimum LOD requires the separate
   [fragment sample proof](../../../d3d12-metal/NATIVE_VIEW_LOD.md).
   The [packed cube path](../../../d3d12-metal/NATIVE_CUBE_FILTER.md)
   also tracks sampler operands to enforce spatial filtering precision.
   Partial volume views, multisampling and residency feedback are outside
   this contract.
4. Check the actual sampler, including addressing, representable border,
   min/mag/mip filters, clamps and reduction mode. The slot contains an
   opaque state ID and a separate finite mip bias. Apply the bias exactly
   once. Null samplers decline. Preserve the following facts through
   serialization and merging of possible accesses.

| Access fact | Required evidence |
|---|---|
| `comparison` on an SRV | For every non-null slot require an identity-mapped, shader-readable Metal `Depth32Float` view with the correct D3D depth aspect, 2D or 2D array shape, slices and levels. Reject ordinary `R32Float` color views. |
| `comparison` on a sampler | Require D3D comparison filtering and the matching Metal comparison predicate, addressing, clamps and filter state. Ordinary sampling needs a non-comparison sampler. Reconstruct the state from trusted creation facts. The opaque ID alone is insufficient. |
| `zero_bias` on a sampler | Require positive or negative zero in the final slot and no independent bias in the Metal state. `check_descriptor` rejects a nonzero encoded bias. The compiler also checks known static bias. |
| `sampler_lod` and `instruction_clamp` | Check the operations proved for this sampler and the limits encoded for this heap. Keep older plans within their original restrictions. |

`SampleCmpLevelZero` marks **both** the sampler and the depth SRV. It starts
at level zero, applies the separate bias, and filters comparison results.
Dimensions, red-only loads, `SampleLevel` and `SampleGrad` can use that same
depth SRV. Ordinary sampling still uses a separate non-comparison sampler.
Other depth fetch components decline. Metadata sampler kind 1 and bit 15 of a
sampler annotation must agree. On direct heap paths this bit must be decoded
for samplers independently of UAV counter semantics, or the case must decline.

`SampleGrad` supplies explicit per-invocation gradients. The
[sampler LOD rules](../../../d3d12-metal/NATIVE_SAMPLER_LOD.md) describe
how the native path applies bias, filters across levels and handles an
empty interval. Check [visibility](../../../d3d12-metal/NATIVE_SAMPLER_VISIBILITY.md)
when a table changes after encoding.
Keep conflicting requirements on overlapping ranges distinct and reject
incompatible uses. Never infer a depth view or comparison state from the
numeric component code alone.

## Checking a change

Run from the repository root. The CPU tests use checked-in DXIL produced
from project-authored HLSL. Each source under `fixtures` starts with its DXC
rebuild command, run in that directory. The sampler control also uses the
existing crate fixture. Only explicitly named reference tests need Apple
Metal Shader Converter.

```sh
export CARGO_BUILD_JOBS=2 CARGO_TARGET_DIR="$PWD/target"
export MTL_DEBUG_LAYER=1 PORT_SHADER_CACHE=off PORT_PSO_CACHE=off
export PORT_SHADER_CACHE_FALLBACK=0 PORT_PSO_MANIFEST=0 PORT_SHADER_MANIFEST=0
host=aarch64-apple-darwin
cargo test -p dxil-metal --lib --target "$host" native_dxil -- --test-threads=1
cargo test -p dxil-metal --doc --target "$host" native_dxil
cargo check -p dxil-metal --lib --no-default-features --target "$host"
cargo check -p dxil-metal --lib --target aarch64-apple-ios

gpu() {
    cargo test -p dxil-metal --lib --target "$host" "native_dxil::tests::gpu::$1" \
        -- --exact --ignored --test-threads=1 --nocapture
}
empty_home=$(mktemp -d)
native_gpu() (
    export RUSTUP_HOME="${RUSTUP_HOME:-$HOME/.rustup}" CARGO_HOME="${CARGO_HOME:-$HOME/.cargo}"
    export HOME="$empty_home" METAL_IRCONVERTER_DYLIB="$empty_home/absent.dylib"
    export PORT_SHADER_BACKEND=cache-only PORT_NATIVE_DXIL_ASSERT_NO_CONVERTER=1
    gpu "$1"
)
native_gpu dispatch_native
gpu dispatch_against_reference
```

The loader searches several fallback paths after the override. The
test-only assertion checks every candidate in the test process. If the
converter is installed system-wide the independence run will fail. Plain
`gpu dispatch_native` still runs the native control on such machines.

The ignored tests fail if the explicitly requested hardware or inputs are
absent. Run the following for each read-only portable recipe directory.
The manifest tests verify blob integrity, deduplicate full compute keys,
use original shader and root blobs, compare repeated translations and
baseline reflection, and print separate declines, errors and optional edits.
`compile_manifest` also creates a Metal 4 pipeline per accepted optimized
shader and checks its thread limit. It never dispatches arbitrary recipes.

```sh
export PORT_NATIVE_DXIL_MANIFEST="$capture_root/pso/pso_manifest"
cargo test -p dxil-metal --lib --target "$host" \
    native_dxil::tests::corpus::translate_manifest -- --ignored --test-threads=1 --nocapture
native_gpu compile_manifest
```

Only set `PORT_NATIVE_DXIL_COPY` after independently verifying the selected
original kernel copies one float color texel per XY invocation with the
bindings checked by the test. A matching signature alone cannot establish
its behavior. Supply the hexadecimal original shader blob key from the same
manifest. The test binds synthetic inputs to that recipe's actual root.

```sh
export PORT_NATIVE_DXIL_COPY="$trusted_copy_shader_key"
native_gpu copy_from_manifest
gpu compare_copy_from_manifest
```

### An original image kernel with a numerical oracle

The case test requires a trusted kernel with optional edits, one CBV, one
read-only SRV and one write-only float image UAV. It supports table slots
and buffer root addresses. Supply the inputs and CPU expectations **before**
running the test. Check the kernel's behavior and address bounds first,
especially for root descriptors. Keep all inputs outside source control.

| File under `PORT_NATIVE_DXIL_CASE` | Contents |
|---|---|
| `shader` | Hexadecimal shader blob key with a unique root in this manifest |
| `shape` | Six positive decimal integers, group counts X Y Z followed by width, height and layer count |
| `cbv` | Little-endian constant bytes padded to a multiple of 256 |
| `srv` | Raw or structured buffer bytes, or a single tightly packed 2D RGBA32 plane of the indicated numeric type |
| `expected` | Complete tightly packed RGBA32Float image in layer, row, pixel order, including untouched words initialized to `0xcdcdcdcd` |
| `upper` (optional) | Same shape. Where the two files agree the check is bitwise. Else they give inclusive finite float bounds. |

Both native modes must agree on every bit even where the CPU oracle admits
an interval. Every run checks the inputs and requires both writes and guards.
The reference is checked independently and differences from baseline are
reported.

```sh
export PORT_NATIVE_DXIL_CASE="$case_directory"
native_gpu case::dispatch_from_manifest
gpu case::compare_from_manifest
```

## Earlier standalone compute evidence, 2026-12-04

These counts describe the original compute milestone. Use the
[kit capture check](../../../../docs/SHADER_KIT.md#check-a-direct3d-capture)
for current standalone functions and complete pipeline recipes.

These counts cover the compute compiler here before separately developed
stage, storage, wave, typed-buffer and descriptor-indexing extensions. Two
private portable captures were read on an Apple M3 Ultra, macOS 27.3,
Xcode 27.3, with Metal API validation and serial tests. The isolated native
GPU runs checked that all converter search paths were absent. Counts use unique
compute recipe keys, including eight legacy inputs in A. Both manifests had
valid tails and intact blobs. Every accepted optimized translation built a
Metal 4 pipeline. There were zero invalid requests or pipeline failures.

| Capture | Recipes | Translated and built | Explicit declines | Recipes changed by optional passes | Read masks narrowed |
|---|---:|---:|---:|---:|---:|
| A | 581 | 232 | 349 | 42 | 240 |
| B | 514 | 254 | 260 | 184 | 851 |

All observed optional changes in these accepted inputs were read narrowing.
Other passes have synthetic tests. The earlier static shortlist contained
289 recipes from A and 153 from B. Of these, 189 and 142 translated. The
remaining 111 first stopped at module storage or LLVM allocation. Outside
the shortlist, other first declines included waves, descriptor arrays,
atomics, typed views and legacy bytecode. A first decline does not establish
what else a shader needs. Comparison and gradient opcodes occurred behind
other declines. Their independent evidence here comes from authored tests.

Four original compute kernels ran on synthetic bindings using their original
roots. Tests compared baseline and optimized native dispatches, CPU answers,
and a separately requested reference. All input and guard checks passed.

- One color copy per capture matched bitwise for 384 RGBA32Float texels per
  kernel plus an untouched row and column.
- One optimized kernel from A evaluated second-order spherical harmonics
  using packed coefficients. Six 16 by 16 dispatch regions exercised the
  six orientations. Each wrote one layer of a 17 by 17 by 7 image. Bounds
  came from a double-precision normalized basis with an absolute allowance
  of 2^-18 before clamping and rounding endpoints to float. Native modes
  agreed bitwise. The reference differed from native in 2,025 of 6,144
  written words. All were inside the predeclared intervals. The largest
  native/reference absolute difference was 1.1920929e-7.
- One optimized kernel from B selected a float constant using an integer
  texture mask. Two different constants, each over 384 texels and an
  untouched row and column, matched bitwise across all paths.

Three deliberate negative runs failed as expected. The path assertion
detected an installed converter in the ordinary home. The reference failed
to load in the isolated home. Flipping one expected mask bit failed the
readback at that exact word.

Authored controls also exercised nonzero spaces and table offsets, padded
inline constants, direct addresses, loop-carried swaps, nested transfers
over 4,096 lanes, guarded undefined inputs, null and short views, same-view
read after write, arrays, volumes, cubes, gathers, explicit gradients and
depth comparisons. Reversing the correct sampler slots intentionally changed
16 of 32 results for each table and static layout. Native numeric checks
covered all 65,536 half encodings, with NaN class checks and exact defined
bits. The reference numeric subset used 1,024 exact finite inputs. The
single-channel large-index test and short-view edge cases used CPU answers.

Two default reference discrepancies are explicit in the tests. An unbound
texture reported 1 by 1 and one mip. A +1 sampler bias was ignored by
`SampleLevel` until the reference bias option was enabled. The native tests
require zero dimensions and the biased mip respectively, following
[Direct3D 11.3 §22.4.14 and §22.4.18](https://microsoft.github.io/DirectX-Specs/d3d/archive/D3D11_3_FunctionalSpec.htm).
These observations cover the tested device and inputs only. There was no
captured scene replay, Windows comparison, game performance measurement,
device archive delivery test or automatic promotion.
