# Compute participation and shared publication

These compute cases extend the [convergence checks](NATIVE_DXIL_CONVERGENCE.md)
and retain the [pipeline width check](NATIVE_DXIL_WAVES.md). Both native modes
verify the original graph. The optimizer verifies the graph again after each
changed pass.

## Which lanes execute a wave call

A reduction observes the lanes executing **that instruction on that visit**.
For example, see Microsoft's [WaveActiveMax](https://learn.microsoft.com/en-us/windows/win32/direct3dhlsl/waveallmax)
and Apple's [Metal language specification](https://developer.apple.com/metal/Metal-Shading-Language-Specification.pdf)
on active SIMD-group reductions and threadgroup barriers.

When ordinary structured reconstruction fails, a compute loop containing
wave operations can use the scoped schedule. The extra proof requires a
natural loop with one back edge, one exit edge and no nested loop. Removing
the back edge gives a forward schedule. Every incoming edge has transferred
its values before a destination tests its block ID. A lane that exits waits
outside the loop. A continuing lane executes the next iteration only after
the current one. This preserves fallthrough, parallel phi copies and masks
even when one arm reaches the join earlier than another.

A call on a deferred side exit still needs the existing separate proof.
Flat repeated sweeps, interleaved selector intervals and partially exited
loops gain no such permission. A wave result alone cannot establish
threadgroup agreement across several waves.

The schedule leaves the existing
[SM 6.6 compute quad mapping](https://microsoft.github.io/DirectX-Specs/d3d/HLSL_SM_6_6_Derivatives.html)
intact. In a group with even X and Y, neighboring quad lanes correspond
to adjacent logical coordinates in a two-by-two tile. A shader may then
permute its own image coordinates. Tests of neighboring reads must apply
that permutation after identifying the logical neighbors.

## An empty return around a rendezvous

[GroupMemoryBarrierWithGroupSync](https://learn.microsoft.com/en-us/windows/win32/direct3dhlsl/groupmemorybarrierwithgroupsync)
leaves divergent group participation undefined. Metal requires the group
to rendezvous together. Sometimes the entry branches either directly to
the only return or to work that must pass a single shared-only barrier
(DXIL mode 9). The return must be empty and the barrier must be outside
all loops. In that case the compiler can keep bypassing lanes present for
the barrier without assuming a bound, a descriptor alias rule or a uniform
buffer value.

The generated schedule guards the prefix and suffix separately. Only the
rendezvous runs unconditionally. A whole group taking the return observes
no new memory effect. A whole group taking the work path keeps the original
effects. A partial group still has no portable D3D result. In particular
the transformation supplies no missing writers for shared data.

## Publication across waves

The [DXIL specification](https://github.com/microsoft/DirectXShaderCompiler/blob/main/docs/DXIL.rst)
uses address space 3 for per-group allocations. The
[Direct3D memory model](https://microsoft.github.io/DirectX-Specs/d3d/archive/D3D11_3_FunctionalSpec.htm)
distinguishes atomicity from ordering in section 7.14. The
[barrier flags](https://microsoft.github.io/DirectX-Specs/d3d/WorkGraphs.html)
also distinguish an execution rendezvous from memory visibility.

* A one-word flag can be reset and reused. The additional proof requires
  direct accesses, constant plain stores, a dominating write and a shared
  rendezvous before the read in the same block. From that rendezvous every
  possible writer, including on a back edge, must wait for another shared
  rendezvous. Metal uses relaxed atomic accesses throughout the allocation
  so concurrent copies of a flag store cannot race in Metal. The proof
  needs only agreement after publication. It predicts no winner.
* A conditional append can have no initializer anywhere in the source.
  The only writer to the counter must reserve one ticket by atomic addition,
  at most once per lane. All uses of the ticket must address disjoint fields
  in shared records that fit even if every lane contributes. Other accesses
  to those arrays must follow publication. The sole direct counter read
  follows a shared rendezvous in the immediate successor. Only that read
  is eligible for uniformity. Each returned ticket still depends on the
  order of real atomic operations.
* Without an initializer the source supplies no starting count. Choosing
  zero is a compiler decision. It allows the full group to append within
  the checked storage. Lane zero also supplies backing bits for fixed loads
  of fields in record zero, which a reduction can read even before selecting
  an empty result. An entry rendezvous publishes exactly those words and the
  counter. A real reservation of ticket zero overwrites those fields. Other
  allocations and records retain their original initialization obligations.
  The [HLSL specification](https://microsoft.github.io/hlsl-specs/specs/hlsl.pdf)
  discusses uninitialized reads. No unique cross-compiler result follows
  from this choice.

Every source rendezvous used by these proofs must itself pass the whole
group control check. Storage choices survive removal of dependent branches.
The compiler leaves resource effects, reduction arithmetic, bounds checks
and source fences in place.

## Reading the result

`native_dxil::Translation` and `NativeTranslation` expose
`group_refinements` before library compilation. `PaddedBarrier` identifies
the source instruction. `SerializedStores` identifies a promoted allocation.
`UnspecifiedSharedWord` identifies each selected initial word. Allocation
IDs are local to the imported entry. These diagnostics describe emitted
choices. They cannot tell whether a particular dispatch takes a partial
exit, has colliding writes or observes unspecified data. They do not alter
producer selection, binding requirements or the on-disk format.

## Reproduction

The [authored source](../../crates/dxil-metal/src/native_dxil/fixtures/collectives.hlsl)
includes the DXC regeneration command. On a Metal 4 Mac with the reference
converter and both offline Metal toolchains, run

```sh
CARGO_BUILD_JOBS=2 MTL_DEBUG_LAYER=1 MTL_SHADER_VALIDATION=1 \
  cargo test --locked -p dxil-metal --lib --target aarch64-apple-darwin -- \
  collectives --include-ignored --test-threads=1
```

The physical checks compare all words, including skipped lanes and guards,
against CPU expectations. They cover changing iteration masks, an atomic
effect before a bypassed rendezvous, an exchange after it, flag reuse across
two waves and reductions with zero, one, 37 and 64 contributors. The
reference comparison uses whole-group bypass and an explicitly initialized
append. Agreement for repeated identical flag stores is an observation.
The partial bypass and the uninitialized append have separate native checks.

For private inputs, the existing
[memory case reader](../../crates/dxil-metal/src/native_dxil/tests/gpu/memory_cases.rs)
also accepts writable 3D and array textures. Provide tightly packed RGBA32
planes, increasing Z or slice order, and all expected output words. The
reader checks the execution width on each actual pipeline.
