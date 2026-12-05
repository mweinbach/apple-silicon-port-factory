# Ordered reuse of fresh placed images

## What the application promises

The legacy [placed resource rules](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/nf-d3d12-id3d12device-createplacedresource#remarks)
distinguish two models. Simple activation names the incoming alias. The
advanced model instead considers actual GPU accesses to overlapping bytes.
Inside one ExecuteCommandLists, switching resources over those bytes needs
an intervening aliasing barrier. Separate Execute calls provide that boundary
on an ordered queue. Different queues still need synchronization. A list
boundary within the same Execute does not suffice. A transition or UAV
barrier, implicit state promotion, a dependent read of a third resource and
a shader that happens to copy texels do not establish the missing grant.

A descriptor check can establish a **possible** access. For example, a
sample behind a branch can be dormant. A collision in the conservative walk
alone cannot prove that a guest executed both accesses or that a particular
texel was read. The runtime retains the complete simultaneous checks.

There is a separate [initialization and inheritance rule](https://microsoft.github.io/DirectX-Specs/d3d/ResourceHeaps.html#placed-resource-memory-aliasing-and-initialization).
Writing a non-equivalent overlapping opaque texture can invalidate the
whole old texture. The cases here involve different extents and nonshared
heaps with unknown D3D layout. They carry no promise of inherited texels.
Fresh renderable subresources need initialization before ordinary use.
The legacy API provides whole clear, full copy and discard operations. A
compute dispatch is still a dispatch even when all its threads store.
[Enhanced barriers](https://microsoft.github.io/DirectX-Specs/d3d/D3D12EnhancedBarriers.html#resource-aliasing)
have distinct synchronization, access, layout and discard rules. This
implementation consumes the recorded legacy operations.

## Compatibility decision

An accepted exceptional transfer logs a warning for each conflicting
destination. It identifies the possible earlier read, heap interval,
owners, sizes, format, binding and selected initialization. It assumes the
application gives up the old allocation at this point. This assumption
can change the result of an invalid program. No game identity, recipe
key, reference conversion, sampled value or state transition selects it.

1. Only a direct native compute pair in one recorded list can participate.
   The earlier operation has an exact singleton SRV read and writes an
   input that remains active until the consumer. Unrelated work can
   intervene. A separately guarded mip row still runs its own checks and
   cannot serve as either endpoint. Indirect or predicated dispatches
   cannot establish this evidence.
2. The ordinary ordered check must have failed on one intact, ungranted
   allocation. The new owner starts at the same heap offset and fits
   completely inside that allocation. At least one dimension shrinks
   and none grows. Both owners have the same supported typed format and
   matching creation flags. Each view is a whole, identity-mapped, single-sample,
   single-mip image. The heap is private DEFAULT storage, without shared
   or cross-adapter flags. The supported formats are RGBA16Float,
   RG11B10Float, RG16Float, R16Float and R8Unorm, subject to all ordinary
   shader and view checks. Unrelated future accesses retain their checks.
3. Admission resolves the final tracked descriptors again, including on
   retries. All images in the consuming dispatch are distinct whole placed
   images. No simultaneous overlap, read of the destination, or missing
   view can be repaired by the exception. A wrong named endpoint, a
   fragmented predecessor, a later failure or a stale allocation cannot
   supply a grant. If the new span is shorter, the suffix stays occupied
   by its old owner. Neither fragment carries the old evidence. No texels
   of the opaque old image are guaranteed to survive. An access crossing
   back still needs an ordinary grant.
4. Each conflicting destination must be fresh in the current admission
   and in every accepted submission of that exact allocation. Even a
   possible use or named alias endpoint counts against freshness. Reads,
   copies, clears, discards, attachments and indirect work use the ordinary
   retained owner set. Recording, closing, failed admission and retries
   alone do not publish a use. All queues check and publish under one lock
   after the last fallible admission step. Until GPU completion and report
   delivery, a different queue cannot admit the reserved owner. The same
   queue can reuse it after enqueue establishes order. Usual guest
   synchronization obligations still apply to the heap.
5. The mark belongs to the retained allocation and survives retirement of
   a batch. This direct path refuses a later resize reusing the same owner.
   Supporting reuse would require an ordered invalidating write that
   actually occurred, complete interval and layout information, and proof
   of no intervening defined contents on any queue. A possible sample
   cannot establish that invalidation.

The compiler checks the source and optimized graphs against the complete
binding plan, including on a cache hit. The renderer checks pipeline,
root, thread shape, dispatch extents and the current views separately.

* For UAV-only volumes, every in-range thread must perform the independent
  full-payload store from its corresponding still-active input. The source
  and destination extents and formats match. Literal zero origins work
  directly. Aligned CBV words used as translated origins are read on the
  GPU after preceding work. Only all-zero words enable the original
  indirect group counts. This matters because [mapped upload data](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/nf-d3d12-id3d12resource-map)
  can change behind a queue wait. As usual the application must keep it
  stable while the GPU consumes it.
* For render-target plus UAV color images, store coordinates must be the
  direct dispatch XY, with one Z invocation. The forward control flow must
  demonstrate an unconditional store to at least one conflicting fresh
  target. A second store may be conditional on the data. After the old
  use, a typed Metal kernel writes transparent black (positive zero in all
  stored channels) over **every texel of each qualifying fresh target**.
  This is the implementation's discard choice. It also consumes the old
  alias if a conditional sibling skips all stores. The original shader
  runs normally. Skipped texels have no defined source value and can
  differ from other implementations or from explicit nonzero
  initialization. Explicitly activated and independent destinations keep
  their own contents where the shader skips a write. No guest clear,
  copy or binding is synthesized.

## Ordering, faults and cost

[Metal producer barriers](https://developer.apple.com/documentation/metal/synchronizing-passes-with-producer-barriers)
order all stages before a later encoder on the same queue. The implementation
uses both device and [resource alias visibility](https://developer.apple.com/documentation/metal/mtl4visibilityoptions).
One dependency precedes any initialization or origin check. Another
publishes typed stores or indirect counts to the guest dispatch. The
implementation uses the real Metal textures, including for renderable
images, and assumes no byte mapping or compression metadata layout.
When a native texture view pool publishes a placed default view, the
renderer registers the exact source texture once in the residency set.
The last lease removes it. An ordinary small volume copy on Metal 4 with
heap membership alone produced a nonresident texture validation error
even with an explicit alias barrier.

Recording precedes volatile descriptor resolution. Consequently candidate
dispatches following direct compute can incur encoder splits, a small
resident argument allocation and utility dispatches even when final
bindings do not conflict. Disabled color records launch no threads.
Ordinary translated-origin records retain the original grid without reading
the candidate CBV. The two utility PSOs also participate in bundled
prewarming. A legacy utility library without either entry keeps the
explicit-only path. No public selector or compiler policy changes.

Synchronous rejection commits none of the batch and publishes no warning.
Once accepted, a bad live origin leaves zero groups for the original
dispatch and produces an **asynchronous failure**. This is ordered GPU
execution with no rollback. Earlier work and independently validated later
commands may have side effects. Outputs of a failed batch cannot be used
as successful results. A private event holds back subsequent queue signals
and timeline retirement until the observer processes the reports. The COM
observer removes the device. Fence notifications wake on removal and
[GetCompletedValue](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/nf-d3d12-id3d12fence-getcompletedvalue)
returns the removal sentinel. A notification alone carries no success
status for the batch. Raw Rust callers wait for physical progress and
check the native fault callback or `Queue::take_submission_error`. Private
synchronous timing checks the retained reports directly.

## Focused checks

Run on a Metal 4 device with the offline toolchain. The GPU test runs in
fresh native, loose cache-only and sealed cache-only processes. It uses
authored DXIL, physical placed textures and byte readbacks, including
untouched row padding. These checks establish the stated ordering and
discard choice. They cannot establish arithmetic parity for another shader
or full application coverage.

The controls compare an explicitly activated shifted copy, an incomplete
grid, late origin changes and a GPU-written origin. They verify skipped
color texels with two independent fills, black and a previously defined
nonconflicting target. They also cover split ranges, recrossing, descriptor
edits, retries, release, actual indirect use and competing queue admissions.
Check stderr for Metal validation failures even when the process succeeds.
The deliberate origin failures report zero dispatched groups.

```sh
export CARGO_BUILD_JOBS=2 MTL_DEBUG_LAYER=1 MTL_SHADER_VALIDATION=1
export MTL_SHADER_VALIDATION_ENABLE_ERROR_REPORTING=1 MTL_SHADER_VALIDATION_REPORT_TO_STDERR=1
export MTL_SHADER_VALIDATION_ABORT_ON_FAULT=1
cargo test --locked -p dxil-metal --test image_stores --target aarch64-apple-darwin -- --test-threads=1
cargo test --locked -p d3d12-metal --lib --target aarch64-apple-darwin -- native::registry:: --test-threads=1
cargo test --locked -p d3d12-metal --test gpu_native_bindings --target aarch64-apple-darwin -- handoff::placed_image_submission --test-threads=1 --nocapture
cargo test --locked -p win32-rt --lib --target aarch64-apple-darwin -- d3d12::fence:: --test-threads=1
```
