# Ordered reuse of placed images

## What the application promises

The legacy [placed resource rules](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/nf-d3d12-id3d12device-createplacedresource#remarks)
distinguish two models. Simple activation names the incoming alias. The
advanced model instead considers actual GPU accesses to overlapping bytes.
Inside one ExecuteCommandLists, switching resources over those bytes needs
an intervening aliasing barrier. Separate [ExecuteCommandLists calls](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/nf-d3d12-id3d12commandqueue-executecommandlists)
provide that boundary on one queue. Different queues still need synchronization. A list
boundary within the same Execute does not suffice. A transition or UAV
barrier, implicit state promotion, a dependent read of a third resource and
a shader that happens to copy texels do not establish the missing grant.

A descriptor check can establish a **possible** access. For example, a
sample behind a branch can be dormant. A collision in the conservative walk
alone cannot prove that a guest executed both accesses or that a particular
texel was read. The runtime retains the complete simultaneous checks.

There is a separate [initialization and inheritance rule](https://microsoft.github.io/DirectX-Specs/d3d/ResourceHeaps.html#placed-resource-memory-aliasing-and-initialization).
Writing one non-equivalent overlapping opaque texture invalidates the
other as a whole. The cases here involve different extents and nonshared
heaps with unknown D3D layout. They carry no promise of inherited texels.
Fresh renderable subresources need initialization before ordinary use.
The legacy API provides whole clear, full copy and
[discard](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/nf-d3d12-id3d12graphicscommandlist-discardresource)
operations with their own state requirements. A compute dispatch is still
a dispatch even when all its threads store.
[Enhanced barriers](https://microsoft.github.io/DirectX-Specs/d3d/D3D12EnhancedBarriers.html#resource-aliasing)
have distinct synchronization, access, layout and discard rules. This
implementation consumes the recorded legacy operations.

## Direct compute

An accepted exceptional transfer logs a warning for each conflicting
destination. It identifies the possible earlier read, heap interval,
owners, sizes, format, binding and selected initialization. It assumes the
application gives up the old allocation at this point. This assumption
can change the result of an invalid program. No game identity, recipe
key, reference conversion or state transition selects it.

In an application this path requires the strict native descriptor layout.
A mixed compiler policy can submit accesses outside native tracking.
Even if both particular shaders were compiled natively, such a process
cannot use this exception. The offline player can isolate native replay
resources. An isolated dispatch alone cannot establish a predecessor.

1. This path requires two direct native compute operations in one recorded
   list. The earlier operation has an exact singleton SRV that it may
   read and a possible write to an input that remains active until the
   consumer. Unrelated work can intervene. A separately guarded mip row
   still runs its own checks and cannot serve as either endpoint.
   Indirect or predicated dispatches cannot establish this evidence.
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
4. The conflicting use must be the first contact with the destination in
   this entire Execute. Normally this must also be the first accepted use
   of the allocation in its lifetime. The sole exception here is a 2D
   renderable destination with independently proven invalidation, as
   described below. Volumes still require lifetime freshness.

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
  demonstrate an unconditional store to at least one conflicting
  target. Another store may be conditional on the data. After the old
  use, a typed Metal kernel writes transparent black (positive zero in all
  stored channels) over **every texel of each qualifying target**.
  This is the implementation's discard choice. For a fresh conditional
  sibling the discard consumes the old alias even if all its stores skip.
  Reusing a previously submitted conditional target additionally requires
  a [GPU store witness](NATIVE_IMAGE_WITNESS.md) for that target. On a
  required miss the GPU suppresses every discard in the operation and
  the original dispatch. On success the original shader runs normally.
  The source leaves the skipped texels of these discarded aliases
  undefined. Explicit nonzero initialization can produce different
  values. A later operation, even in another Execute, can sample them
  and change values the application observes. The proof never assumes those
  texels are dead. On the ordinary explicitly activated path and on
  independent destinations this implementation adds no initialization.
  Their defined texels survive a skipped store. No guest clear, copy or
  binding is synthesized.

## Evidence for a previously used color image

Consider a smaller image S and a larger image L at the same heap offset.
S might have been cleared long ago. An earlier **possible** read of L
cannot establish that the contents of S have become invalid. The lifetime
check instead requires this sequence on one queue.

| Order | Required evidence |
| --- | --- |
| Earlier submissions | Every possible contact with S has already been enqueued. Even a named alias endpoint counts. |
| A later submission | L actually receives a qualifying write. No contact with S occurs in that submission or afterward before the proposed transfer. |
| Current Execute | S first appears at the proposed transfer. The ordered and simultaneous checks must still pass. The earlier write to L must already have successful completion evidence. |

The write to L establishes that S lost its prior contents. The runtime
still needs a separate decision about consuming L now, synchronization,
and real initialization of S. No permission is granted to adjacent
allocations or to an independently valid output. The
[tiled dispatch path](NATIVE_TILED_HANDOFF.md) shares this lifetime check
and has its own consumer and GPU requirements.

The [lifetime implementation](src/metal/native/registry/invalidation.rs)
accepts the following positive evidence for L.

* An eligible nonempty direct dispatch with an exact whole destination,
  checked XY coverage and an unconditional store. For a conditional
  store, a successful witness for that particular submission establishes
  a real write. One proven write suffices to invalidate the overlapping
  opaque image. It makes no claim about values at the remaining texels.
* An unpredicated whole
  [render-target clear](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/nf-d3d12-id3d12graphicscommandlist-clearrendertargetview)
  on the exact backing, emitted by a supported render clear or deferred
  typed compute batch. The predicate belongs to the request. A deferred
  request that is replaced, dropped or folded into another pass supplies
  no evidence through this path.
* An unpredicated typed
  [UAV clear](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/nf-d3d12-id3d12graphicscommandlist-clearunorderedaccessviewuint)
  that actually encodes a full dispatch on that backing. The direct
  renderer API supplies the resource and view. For guest calls, the
  bridge authenticates the CPU staging descriptor at the call, before
  command-stream deferral or CPU slot reuse. Admission independently
  checks the final GPU slot in the captured shader-visible heap generation.
  Both tracked views must describe the same exact whole typed image.
  A legacy descriptor fallback cannot prove a write. A UAV clear has
  compute ordering requirements. This check supplies no missing ordering
  for guest operations surrounding that clear.

Copies, discards, render attachments, indirect work and other possible
uses still count as contacts. A request, binding, transition, possible
access or equal bytes in a readback alone cannot establish invalidation.
The explicit alias barrier path retains its original rules.

All queues check and publish contacts under one lock after the last
fallible admission step. Recording, closing, failed admission and retries
alone publish nothing. The mark belongs to the retained allocation
generation and survives retirement of a batch. A released address cannot
pass evidence to a replacement. The proof refuses mixed queues, ambiguous
enqueue order on either generation, late contact with S and unconfirmed
writes. It can decline a transfer while a completion callback is pending,
even after the GPU has reached a timeline value. A late callback cannot
overwrite newer evidence or erase a later contact.

The actual [Metal commit feedback](https://developer.apple.com/documentation/metal/mtl4commitfeedback/error)
must report success. Any ordered GPU reports in this Execute must also
succeed. Either check can finish first.

Classic temporal scaling can split a logical recording into multiple
physical commits. For a recording with `n` such passes and candidate
writes, the [completion check](src/metal/native/submission/feedback.rs)
requires all `1 + 2n` results. The native prefix and each continuation
need error-free Metal 4 feedback. Each intervening classic command
buffer must reach [completed status](https://developer.apple.com/documentation/metal/mtlcommandbufferstatus/completed)
without error. Each callback identifies one part, even when the queue
combines lists in the prefix. The dispatch snapshot and replay commit
handler forwards the same results. Recording a reference dispatch still
requires the compatible reference producer.
A duplicate callback cannot fill a missing part. If the recorded and
submitted counts disagree, a result fails or a callback never arrives,
the recording supplies no positive writes. It still publishes contacts.
This check installs completion callbacks only where a recording has
candidate writes. The CPU does not wait for GPU completion to collect
this evidence. The queue keeps its ordinary driver error handling.

Until GPU completion and report delivery, a different queue cannot admit
a reserved destination. A transfer relying on invalidation also reserves
the predecessor. The same queue can reuse a reserved owner after enqueue
establishes order. Usual guest synchronization obligations still apply
to the heap. An accepted batch that later fails its GPU check consumes
its contact marks and contributes no positive evidence.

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

Recording precedes volatile descriptor resolution. Candidate dispatches
can incur encoder splits, resident argument storage and utility dispatches
even when final bindings do not conflict. Disabled color records launch
no threads. Eligible first direct dispatches can contribute observations
without discarding anything. A conditional observation may add an ordered
report. The lifetime check keeps per-owner state for eligible placed
images and requests commit feedback where a write could supply evidence.
Ordinary translated-origin records retain the original grid without reading
the candidate CBV. The origin and discard utility PSOs participate in
bundled prewarming. A legacy utility library without those entries keeps
the explicit-only direct path. No public selector or compiler policy changes.

Synchronous rejection commits none of the batch and publishes no warning.
An admission warning describes an intended direct transfer. A bad live
origin or missing required GPU witness leaves zero groups for the original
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
The reuse tests include delayed execution, earlier real clears and stores,
replacement under predication, a late GPU descriptor change, a foreign
queue and reservations of both generations. An independent last clear
in the same commit proves that earlier clear observations have finished
before testing negative cases. On devices using the classic temporal
queue, the test also reads back two distinct temporal outputs and checks
clears from all three native parts and both neighboring lists. The unit
test covers missing, failed, duplicate and reordered completions.
The [guest COM checks](../win32-rt/tests/d3d12_native_errors/image_handoff.rs)
reuse the staging slot immediately, exercise a late change to the GPU
slot, and poll a fence while a queued origin check runs. They verify both
the event notification and the first value visible to the guest. The
driver varies command streaming and asynchronous commit in fresh
processes.
Check stderr for Metal validation failures even when the process succeeds.
The deliberate origin failures report zero dispatched groups.

```sh
export CARGO_BUILD_JOBS=2 MTL_DEBUG_LAYER=1 MTL_SHADER_VALIDATION=1
export MTL_SHADER_VALIDATION_ENABLE_ERROR_REPORTING=1 MTL_SHADER_VALIDATION_REPORT_TO_STDERR=1
export MTL_SHADER_VALIDATION_ABORT_ON_FAULT=1
cargo test --locked -p dxil-metal --test image_stores --target aarch64-apple-darwin -- --test-threads=1
cargo test --locked -p d3d12-metal --lib --target aarch64-apple-darwin -- native::registry:: native::submission::feedback:: --test-threads=1
cargo test --locked -p d3d12-metal --test gpu_native_bindings --target aarch64-apple-darwin -- handoff::placed_image_submission --test-threads=1 --nocapture
cargo test --locked -p win32-rt --lib --target aarch64-apple-darwin -- d3d12::fence:: --test-threads=1
PORT_REQUIRE_NATIVE_TESTS=1 PORT_SHADER_COMPILER=native cargo test --locked -p win32-rt --test d3d12_native_errors --target aarch64-apple-darwin -- native_guest_errors --test-threads=1 --nocapture
```
