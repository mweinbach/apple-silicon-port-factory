# A whole RTV clear after a possible fragment read

The strict native D3D12 renderer can order a requested whole color clear
after a draw that may read an overlapping placed texture. On admission it
warns about the missing aliasing barrier. Look for
`possible fragment SRV read` in the warning. It identifies the last
qualifying step, register, space, pixel shader, heap, both owners, extents,
byte intervals and clear step.

## What the clear establishes

Under the [D3D12 advanced placed resource rules](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/nf-d3d12-id3d12device-createplacedresource),
accessing the same bytes through different resources within one Execute
requires an aliasing barrier. Separate ordered Executes can supply that
ordering. A state transition alone grants no alias access. The application
still owes the correct states, initialization and queue synchronization.

This compatibility path executes the original draw and the caller's
[ClearRenderTargetView](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/nf-d3d12-id3d12graphicscommandlist-clearrendertargetview)
in order. The clear initializes the incoming logical image even if that
owner was used in an earlier ordered Execute. The two differently sized
opaque textures have no portable [data inheritance](https://learn.microsoft.com/en-us/windows/win32/direct3d12/memory-aliasing-and-data-inheritance).
If a previous alias already invalidated the sampled image, its samples and
dependent outputs can be unspecified. The renderer leaves the sample
alone. It neither infers which invocations read nor fills the earlier image.

## Admission

* Both resources must be distinct, live, tracked private default-heap
  placements at the same offset. Both are opaque 2D `R11G11B10_FLOAT`
  (DXGI 26), with exactly the render-target and UAV flags, one sample, one
  slice and one mip. One or both dimensions must change in the same
  direction. Allocation sizes can round equal.
* Only a successfully issued ordinary unpredicated direct draw or indexed
  draw can contribute a read. Its original linked Metal pipeline, native
  DXIL vertex and fragment stages, root signature and vertex slots must
  match. Shader resource accesses must be read-only with proven singleton
  selections. Independent heap selections can use proven inline root
  words. Guarded indexing, deferred indirect commands and emulation paths
  cannot supply this evidence.
* At Execute, normal validation resolves the final volatile bindings.
  The candidate is a fixed, sampled float 2D fragment SRV in an ordinary
  table. It needs the exact managed write for a whole, readable,
  identity-mapped view. A raw copy of the descriptor bytes is insufficient.
  A projected candidate table cannot qualify. The placement must occur
  just once among the draw operands. Other bindings, attachments, feedback
  checks and publication still have to pass.
* Ordinary alias admission runs first. Only a refused first contact with
  the incoming owner in this Execute can use the exception. The same
  logical list must still have the intact, ungranted outgoing interval.
  A later storage access consumes its read evidence. Another qualifying
  draw can renew it. An explicit aliasing barrier ends the implicit window.
* The requested RTV must be the exact original whole view, with no
  rectangles or predicate and only finite, non-subnormal components.
  Recording requires a fresh write observation for that very registration
  from a separate clear and store on the real backing texture. A draw,
  discard, earlier clear or recorded request alone cannot supply the write.

The [fragment checks](../../crates/d3d12-metal/src/metal/native/registry/color/fragment.rs)
only supply the possible read to the existing placement checks. They grant
no [direct compute](NATIVE_PLACED_COLOR_CLEAR.md),
[indirect compute](NATIVE_PLACED_INDIRECT_CLEAR.md), sampled overwrite,
sparse or [render Load](NATIVE_RENDER_LOAD.md) exception.

## Ordering and completion

Recording brackets a candidate clear with all-stage Metal
[producer barriers](https://developer.apple.com/documentation/metal/synchronizing-passes-with-producer-barriers)
using device and [resource alias visibility](https://developer.apple.com/documentation/metal/mtl4visibilityoptions/resourcealias).
This can add ordering even if the final slots turn out to be disjoint.
One tracked classic temporal split can carry the read across physical
command buffers. The prefix releases aliases before the existing event
chain orders the companion and continuation. Other opaque scaler
boundaries end the window. A disjoint depth replacement still needs its
own independent proof.

The [resize checks](../../crates/d3d12-metal/src/metal/native/registry/resize.rs)
protect the larger interval through completion, including padding. Growth
needs an unused extension. A same-base sibling there must be provably idle
with fresh or ordered history. Shrink leaves the untouched suffix occupied
without read evidence. Publication checks the whole Execute, both
histories, competing contacts, live registrations and queued reservations.
Rejection publishes no switch, warning or write. An admission warning alone
earns no write history. Confirmation waits for successful physical feedback
and ordered reports for the batch. Failure quarantines the protected
interval, including the suffix.

## Reproduce on Metal 4

Use the offline Metal tools. Check stderr for both validation banners,
child runs, cache counts and unexpected diagnostics. A host without Metal
can skip the fixture. The classic split also needs a supported scaler.

```sh
export CARGO_BUILD_JOBS=2 MTL_DEBUG_LAYER=1 MTL_SHADER_VALIDATION=1
export MTL_SHADER_VALIDATION_ENABLE_ERROR_REPORTING=1
export MTL_SHADER_VALIDATION_REPORT_TO_STDERR=1 MTL_SHADER_VALIDATION_ABORT_ON_FAULT=1
cargo test --locked -p d3d12-metal --target aarch64-apple-darwin --lib -- \
  metal::native::registry:: metal::native::submission:: --test-threads=1
cargo test --locked -p d3d12-metal --target aarch64-apple-darwin --test gpu_native_bindings -- \
  handoff::clear_growth::fragment::fragment_before_whole_clear --exact --test-threads=1 --nocapture
```

On M3 Ultra the [public fixture](../../crates/d3d12-metal/tests/gpu_native_bindings/handoff/clear_growth/fragment.rs)
compared initialized inputs against named barriers. It checked every
logical pixel and transfer guards for growth and shrink, repeated draws,
and a split with independent depth and stencil readbacks and a scaler
probe. A sole empty-scissor draw resolved zero visible samples, left its
output unchanged and still preceded the full clear. The cold process
compiled five shaders. Fresh loose and verified sealed players each
reported zero compiles, five disk hits and neither converter loaded.
This checks shader cache replay. Device pipelines can still link locally.

The refusal cases cover final slot changes and retries, duplicate inputs,
simultaneous output feedback, untracked bytes, view changes, predication,
partial or malformed requests, placement geometry, list and scaler
boundaries, lifetime and queue conflicts. One deliberate bad LOD report
logs an error after real clear pixels appear. The test requires subsequent
access to fail across the protected interval.

Run the mixed-policy control separately with private caches. Even when
both stages select native code, the existing packed-filtering check rejects
this case with either barrier choice.

```sh
cache=$(mktemp -d)
PORT_SHADER_CACHE="$cache/shaders" PORT_PSO_CACHE="$cache/psos" \
PORT_SHADER_COMPILER=prefer-native PORT_SHADER_BACKEND=inprocess \
cargo test --locked -p d3d12-metal --target aarch64-apple-darwin --test gpu_native_bindings -- \
  handoff::clear_growth::fragment::mixed_requires_barrier --exact --ignored --test-threads=1 --nocapture
```
