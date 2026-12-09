# Pixel gradients in the native DXIL compiler

The unit of differentiation is one rasterized 2×2 quad of one primitive.
It includes helper lanes at primitive boundaries and lanes demoted by an
earlier discard. Two quads in one wave can take different paths.

## Source guarantees

| Operation or operand | What the compiler must preserve |
| --- | --- |
| Fine X or Y | The corresponding horizontal or vertical pair at this pixel |
| Coarse X or Y | A permitted pair shared by the quad. The emitter broadcasts the first lane's corresponding fine difference |
| Direct pixel input | The actual interpolant of each neighbor, even if its path bypasses the operation. This includes flat inputs and position |
| Literal or statically addressed constant | The same value at each neighbor. A skipped lane needs no extra constant buffer read |
| Computed spatial temporary | All four lanes' actual values when the quad executes the operation together. A partial quad leaves this gradient undefined in D3D, even if the expression was computed earlier |
| Implicit `Sample`, `SampleBias`, `SampleCmp` | The spatial footprint for the selected texture and sampler. Array layer, offset, comparison reference, bias and clamp are separate operands |
| Explicit level, explicit gradients, level-zero comparison, fixed-level gather or load | No implicit quad difference at this instruction. Computing a gradient supplied to a later explicit operation may independently need one |

See the [D3D11.3 functional specification](https://microsoft.github.io/DirectX-Specs/d3d/archive/D3D11_3_FunctionalSpec.htm)
§§16.8, 16.13 and 22.5, the direct-input and temporary examples in
[Shader Model 6.7](https://microsoft.github.io/DirectX-Specs/d3d/HLSL_SM_6_7_QuadAny_QuadAll.html),
and [SampleCmp](https://learn.microsoft.com/en-us/windows/win32/direct3dhlsl/dx-graphics-hlsl-to-samplecmp).

The [D3D12 binding specification](https://microsoft.github.io/DirectX-Specs/d3d/ResourceBinding.html#shader-derivatives-and-divergent-indexing)
describes independent LOD and sampling for each selected resource. The
[SM 5.1 programming guidance](https://learn.microsoft.com/en-us/windows/win32/direct3d12/resource-binding-in-hlsl#divergence-and-derivatives)
also warns that divergent indices can leave derivatives undefined and
requires marking potentially divergent indices. We implement the per-pair
interpretation. We make no claim of bit parity for behavior left open by the
source or for a divergent unmarked index. Marking an index cannot establish
that all four lanes computed a temporary coordinate.

## Lowering

The emitter analyzes the final verified graph with its final binding plan,
including when optional optimizations are off. The analysis asks separately
whether all four lanes reach a site together and whether they select the same
texture **and** sampler. A proven uniform site keeps its existing code. A flat
attribute can prove agreement within one primitive's quad. This proof never
licenses a wave broadcast.

* If participation can split, the emitter schedules each block once per
  enclosing source iteration. A loop containing a gradient continues while
  any lane of the quad still targets its header. A lane leaving early retains
  its destination, including a parked return. Source branches, simultaneous
  phi copies, reads, writes, atomics, discards and wave operations retain their
  participation masks. Only the gradient operation is widened. An empty mask
  does no lookup.
* A natural loop can run independently on the lanes that enter its header
  when its entire body is free of derivatives, implicit samples and wave or
  quad operations. The emitter first applies the usual convergence checks.
  It then tries ordinary branches and loops, requiring one break destination
  per loop and exactly one emission of every member of the nest. Otherwise
  it keeps the guarded schedule. Both paths snapshot the incoming values on
  each edge before assigning any [phi results](https://llvm.org/docs/LangRef.html#phi-instruction).
  Bypassing lanes retain their destinations and reach later widened sites
  with their neighbors. Separate guards can make iteration-local values
  appear live across the back edge. Using ordinary branches here reduces
  that extra work for Metal's register allocator.
* A direct input loaded inside a skipped block can be read from the raster
  argument. A dominating quad-wide definition is already available unless
  its phi can omit a copy. For an unavailable temporary the emitter borrows
  the first participating lane's value only for missing neighbors. This
  choice gives Metal defined operands without guessing a shader expression,
  reading an unset slot or running arbitrary code on the skipped path.
* For differing descriptors, elect a pending lane, broadcast its exact
  subscripts within the quad, execute the checked lookup and commit only to
  lanes requesting that pair. Repeat until the mask is empty. Each iteration
  consumes at least one lane, so there are at most four lookups per lane.
  Every iteration sees the full spatial coordinates, including those of
  previously served lanes. Only a participating lane can supply an address.
  The ordinary null test is now quad-wide too. Descriptor bounds, residency,
  view compatibility and the root layout retain their usual checks.
* The shared texture emitter computes the footprint with the participating
  quad. Depending on the operation and final sampler it can use the hardware
  lookup or select levels and taps explicitly. Supported comparison lookups
  use Metal depth views and a scalar result.

For both uniform and widened `Sample` and `SampleBias`, an instruction minimum
can exceed the maximum allowed by the sampler or view. D3D11.3 §5.9.4.5.4
requires an out-of-bounds value in that case. In a direct Metal test on M3
Ultra, sampler maximum 0 and instruction minimum 2 still sampled mip 0.
The compiler records the instruction clamp and tests the interval. An empty
interval uses an out-of-range read on the actual view to preserve mapped
component defaults. Null resources have a separate result. Comparison
instructions with a minimum still decline. See the
[sampler contract](../../../d3d12-metal/NATIVE_SAMPLER_LOD.md) for the
native slot encoding, compatibility checks and restrictions on older plans.

The lowering uses Metal quad votes, broadcasts, derivatives, depth sampling and
post-discard helper execution as described in the
[Metal Shading Language specification](https://developer.apple.com/metal/Metal-Shading-Language-Specification.pdf),
especially §§6.10.3 and 6.11.1. Metal leaves derivatives undefined in
nonuniform control flow. We interpret uniformity here at the quad scope
that Apple describes for gradient helpers. The device tests exercise
neighboring quads taking different branches. The implementation makes no
draw-wide uniform assertion. Earlier effects survive discard. Subsequent
helper stores cannot update visible memory. Existing wave checks still apply,
including restrictions on repeated or deferred wave operations. Irreducible
gradient control flow and genuinely live undefined operands still decline.

## Sharing repeated explicit filters

The `dxil-metal/experimental-shared-gradients` feature outlines the
filter when an ordinary fragment shader has at least four eligible
`SampleGrad` instructions. The coordinate, explicit derivatives, resource
selection and null guard stay at the call site. The helper takes the
validated texture and sampler values and runs the same filter and LOD
calculation as the inline path. Each call still performs its own sample.
The pass changes the producer fingerprint.

Eligibility is limited to ordinary floating-point 2D views with the
verified packed-filter contract, no nonzero offset, and no instruction
minimum, mip guard or heap LOD sampler list. A separate pass may share
packed fallback code at other sites. Implicit derivatives retain their
original control flow. A final check revalidates every selected operation
before emitting the helper.

The [indexed draw fixture](fixtures/indexed_draw.hlsl) exercises mirrored
coordinates, signed derivatives and offsets expressed in the coordinate.
The translation test checks that four inlined filter bodies become one
while four sample calls remain. The physical indexed-draw test uses this
entry and a separate offset-based shader with the same expected output.
Code size alone does not qualify a shader for deployment.

## Inspecting a translation

Both `native_dxil::Translation` and `native::NativeTranslation` expose
`fragment_gradients`. Each widened site on the final graph records its
original DXIL block, instruction and opcode. For example, if an optional
pass removes an identity select, the remaining operand can be a direct
input. The emitted MSL also has a `PF_QUAD_GRADIENT`
comment. These are static possibilities, so counting sites cannot count
executions with undefined results.

* `masked` means the source may execute on a partial quad.
* `temporary` means such a split may affect a computed spatial operand.
  A quad that stays together still has defined gradients.
* `indexed` means one or both descriptor subscripts may differ within a quad.
* `unmarked_index` means at least one such subscript lacks the nonuniform
  annotation. This diagnostic is scoped to the quad analysis. The source
  must independently meet wave-level indexing requirements.

These records describe compilation and do not change the cache format,
backend selection or runtime defaults.

## Reproduction

The adjacent `fixtures/masked_gradients.hlsl` and `fixtures/quad_loops.hlsl`
list the DXC commands for the authored stages. From the workspace root on
an Apple Silicon Mac with Metal 4 and both offline SDKs, run

```sh
CARGO_BUILD_JOBS=2 MTL_DEBUG_LAYER=1 MTL_SHADER_VALIDATION=1 \
  MTL_SHADER_VALIDATION_REPORT_TO_STDERR=1 \
  cargo test --locked -p dxil-metal --lib --target aarch64-apple-darwin -- \
  native_dxil::emit::flow:: \
  native_dxil::tests::convergence::gradients:: \
  native_dxil::tests::gpu::convergence::gradients:: \
  --include-ignored --test-threads=1 --nocapture
```

The 8×8 draws use different slopes on adjacent triangles, spatially varying
mip texels, independently selected textures and samplers, null views, depth
comparisons and guard words around counted effects. CPU expectations distinguish
fine pairs, the chosen coarse pair, discarded helpers and differing iteration
counts. The nested-loop draw swaps two loop-carried values, accumulates
per-pixel atomic sums and differentiates direct inputs after lanes skip or
leave the nest. It checks all four channels by bit pattern, all sums and
four guard words. A checked IR variant places interpolant reads inside the
loop and has two returns. The single-participant temporary case checks our
documented choice only. A fresh cache-only child matches request keys and
library hashes, rejects a changed request and draws again. It creates local
device pipelines. A sealed device archive replay is a separate check.
