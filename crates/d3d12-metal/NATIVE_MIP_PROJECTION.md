# Disjoint mips in a native compute dispatch

A shader can bind a full mip chain for sampling and write one or more levels
of the same texture. For example, a four-level SRV starting at physical mip 1
and a UAV writing physical mip 3 overlap on paper. A view-relative
`SampleLevel` of 1 reads physical mip 2. A level of 2 would read the UAV.
The distinction must survive descriptor edits, later batches and changes to
the upload buffer that supplies the level.

## What the compiler proves

The native DXIL compiler can mark **one** ordinary floating-point 2D or
2D-array SRV in a direct compute entry. It checks the actual uses of all
handles mapped to that row. Every use must be an explicit `SampleLevel`
through the same singleton sampler. Every operand must name the same exact
integer literal in the supported range or the same float32 lane of a fixed
legacy load through a root CBV. The latter establishes a uniform source
under the normal D3D synchronization contract. It leaves the value unknown.

Every path to the first emitted sample must be free of effects and
synchronization. A path that skips every sample must stay free of them all
the way to return. The control-flow walk handles branches and loops, and
excludes instructions omitted by emission. In particular it cannot let a
peer enter a group barrier while another thread returns on a failed check.
If the emitter widens a barrier to bypassing lanes, the entry retains full
admission because the source edges alone cannot prove that rendezvous safe.
The compiler leaves the CBV read on its original path. A skipped loop need
never evaluate its LOD.

Implicit gradients, texture queries or loads through the same row, varying
or computed levels, changing samplers, additional unproved uses and earlier
stores or barriers prevent the proof. Other rows retain their ordinary
footprints. A proof of mip selection says nothing about independent races
between writes, group memory ordering or unspecified inputs in the source.

## What the queue proves

1. A direct dispatch can bind a private argument block. Its marker occupies
   the position of an aligned descriptor table pointer. A separate field
   points to the original immutable arguments. Indirect and predicated work
   retain ordinary binding and full overlap checks.
2. On **every** submission attempt, admission resolves the final descriptors,
   including copied slots, live allocation identities, format, ranges, access
   and placement. A null or disjoint SRV keeps the ordinary sampling path,
   including fractional levels, filtering and clamps. Rebuilding the private
   arguments on retry prevents an earlier rejected batch from leaving a
   narrowed view active.
3. For an overlap, admission removes each mip intersecting any incompatible
   use on **any** slice of this view. A literal further restricts the set.
   Distinct objects backed by overlapping placed storage still fail. An
   empty set fails before submission. This path requires an ordinary
   point or linear sampler with matching minification and magnification
   filters, zero bias, and clamps that preserve the entire view interval
   including zero. The resource clamp must leave the view unchanged.
   The final [sampler also has to be visible](NATIVE_SAMPLER_VISIBILITY.md).
4. For each permitted mip the runtime publishes a one-level sibling view
   of the same allocation with the same format, swizzle, type and slice
   interval. All those subresources go back through ordinary alias checking.
   Each view needs a slot in a pool visible to the recording. The allocation
   lease pins the views and slots through completion. No guest descriptor,
   input texture or constant buffer is patched.

For an exact integer level a point mip filter selects that level. With
linear mip filtering the neighboring level has zero weight and contributes
nothing. The one-level view preserves that level's dimensions, so normalized
coordinates, addressing, array selection, spatial filtering and signed
texel offsets are unchanged. The shader passes level zero to this view.
Equal spatial filters make the minification choice immaterial. See
[HLSL SampleLevel](https://learn.microsoft.com/en-us/windows/win32/direct3dhlsl/dx-graphics-hlsl-to-samplelevel),
[Direct3D filtering, including §5.9.4.5.3](https://microsoft.github.io/DirectX-Specs/d3d/archive/D3D11_3_FunctionalSpec.htm),
[Metal texture views](https://developer.apple.com/documentation/metal/mtltexture/maketextureview(pixelformat:texturetype:levels:slices:swizzle:))
and [Metal Shading Language texture functions](https://developer.apple.com/metal/Metal-Shading-Language-Specification.pdf).

## What executes

Earlier GPU work can change a CBV after CPU submission. The runtime tests
also exercise a persistently mapped upload behind a queue wait. See
[ID3D12Resource::Map](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/nf-d3d12-id3d12resource-map)
and [D3D12 resource binding and data volatility](https://microsoft.github.io/DirectX-Specs/d3d/ResourceBinding.html).
Applications must honor the data lifetime promised by their root signature.
Admission never predicts the value from mapped bytes. For a
projected dispatch each invocation checks the raw bits of the actual SSA
operand at its first sample. Either sign of zero is allowed. Fractional,
negative nonzero, subnormal, nonfinite, out-of-view and conflicting levels
fail before that invocation can sample or store. The common source and the
control-flow proof prevent shader effects on a failed dispatch. Applications
must synchronize writes against GPU use as usual.

Thread zero reports a checked level or a skipped path. Any invocation can
atomically report failure, which takes precedence. Missing or contradictory
evidence also fails. The queue reads the report after GPU completion and
orders the native fault callback before the guest completion signal. The
D3D bridge reports device removal. A raw queue consumer must drain and
check `take_submission_error` if it did not supply a fault handler.
An execution-time failure cannot roll back other work already submitted.

## Caches and verification

Native DXIL binding tag 8 carries the optional link to the sampler and
level source. Decoding checks the linked rows and compute stage. Older
rows remain readable and use full admission without that link. The record
does not cache an upload value, live sampler identity, view or allowed set.
Native snapshot replay and timing use the same argument preparation and
completion checks. No compiler policy or fallback setting changes.

Run the focused tests from the repository root on a Metal 4 host.

```sh
export CARGO_BUILD_JOBS=2 MTL_DEBUG_LAYER=1 MTL_SHADER_VALIDATION=1
export MTL_SHADER_VALIDATION_REPORT_TO_STDERR=1 MTL_SHADER_VALIDATION_ENABLE_ERROR_REPORTING=1
cargo test --locked -p dxil-metal --lib --target aarch64-apple-darwin \
  -- mip_projection wire::bindings --test-threads=1
cargo test --locked -p d3d12-metal --lib --test gpu_native_bindings \
  --target aarch64-apple-darwin -- metal::native native_descriptor_submission --test-threads=1 --nocapture
```

The small HLSL inputs and their DXC commands are in
`crates/dxil-metal/src/native_dxil/fixtures/mip*.hlsl`. The GPU harness
repeats the tests in fresh compiler, loose cache-only and sealed cache-only
processes. It moves both the selected mip and the writable view, changes
upload bytes behind a queue fence, checks an untaken loop and a fault outside
thread zero, and rejects an overlapping placed object. It checks the defined
pixels of every mip and slice, leaving copy-footprint padding out of the
comparison. It also exercises late slot changes, a failed submission retry,
sampler and resource clamps, a literal level and indirect dispatch.
The separate `mip_bypass.hlsl` test checks translation only. It verifies
that a widened barrier disables projection. Direct3D leaves a divergent
[GroupMemoryBarrierWithGroupSync](https://learn.microsoft.com/en-us/windows/win32/direct3dhlsl/groupmemorybarrierwithgroupsync)
undefined, so this case has no portable pixel oracle.
