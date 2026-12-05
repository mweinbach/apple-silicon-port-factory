# Overlapping depth clears after a whole copy

The strict native D3D12 path can preserve certain reads of a placed depth
texture when the application requests a full clear of a differently sized
texture at the same heap offset. Within one recording it can finish the
reads before the clear. The clear always executes in its original submission.
For a later submission there is a narrower way to recover both planes
temporarily from the application's independent whole copy.

A `d3d` warning identifies the missing aliasing barrier and the two intervals
only when the queue accepts the entire producer batch. A separate warning
identifies a successful recovery, its three owners and the restored clear
values. Neither warning asserts portable results.

This is a compatibility interpretation. Portable code should finish the old
reads, issue the aliasing barrier, then initialize the new attachment.
Microsoft describes the same-submission requirement, separate
`ExecuteCommandLists` boundaries and attachment initialization in
[CreatePlacedResource](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/nf-d3d12-id3d12device-createplacedresource).
The application remains responsible for states, cross-queue synchronization
and subsequent reinitialization.

## Ordering within one recording

1. A direct list encodes an unconditional
   [CopyResource](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/nf-d3d12-id3d12graphicscommandlist-copyresource)
   as a real whole-texture blit. Both endpoints have identical typeless
   D32S8 descriptions and distinct private default placement heaps. Each
   texture has one mip, one slice, one sample, an opaque layout and only
   depth-stencil usage in its D3D flags. The runtime checks the actual
   Metal allocations, offsets, shape and format.
2. The next recorded placement operation requests a whole, writable
   D32S8 depth clear. The target has the same restrictions, allows typeless
   or typed storage, starts at the source offset and differs in width or
   height. The clear needs an exact view, no rectangles or predication and
   a finite, non-subnormal depth in range. An explicit alias barrier here
   takes the ordinary path.
3. The clear stays separate from ordinary pending clears. A draw can bind
   the new DSV only if the effective pipeline and actual memoryless pass
   avoid its storage. The usual simultaneous binding checks still apply.
   Supported native shader reads can use the old texture, including its real
   stencil. Submission resolves volatile descriptors again. A descriptor
   reaching the replacement while pending conflicts with the active source.
   Intervening fixed uses of either placement, alias barriers and operations
   with incomplete placement evidence prevent the move.
4. Before a temporal upscale or list close, a Metal producer barrier orders
   all earlier stages before the dedicated clear. Both planes use a clear
   load and a store. A subsequent encoder publishes both stores. The two
   barriers each cover all stages with device and aliased-resource visibility.
   See Apple's [producer barriers](https://developer.apple.com/documentation/metal/synchronizing-passes-with-producer-barriers)
   and [resource alias visibility](https://developer.apple.com/documentation/metal/mtl4visibilityoptions/resourcealias).
5. Admission checks the original live registrations. The source must own
   its exact interval and be the only active owner intersecting the clear.
   Growth cannot absorb another active tail. On shrink, the normal interval
   transfer leaves the suffix occupied. The ordinary alias and access
   operations consume the transfer and invalidate indexed reuse. A later
   return to the source needs proof of initialization or the recovery
   described below. Existing submission leases keep accepted work resident
   through completion.

## Observable stencil

The copy actually reads the overlapping owner. Under Microsoft's
[invalidation and inheritance rules](https://learn.microsoft.com/en-us/windows/win32/direct3d12/memory-aliasing-and-data-inheritance),
that access invalidates the **whole** differently shaped opaque replacement,
even if the intersection covers only its prefix. Prior stencil on that
replacement cannot be inherited. No assumption about the old stencil's
bits, the shader output or the target's first lifetime use is needed.

If the caller requests stencil, the pass stores the supplied byte. Otherwise
it initializes this invalidated plane to zero. **Later reads of the replacement
can observe that zero.** The warning reports this choice. The old stencil
remains intact through its final admitted read before the transfer.
An ordinary [depth-only clear](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/nf-d3d12-id3d12graphicscommandlist-cleardepthstencilview)
on initialized storage continues to preserve defined stencil.

## Reading the old image in a later submission

Separate calls to
[ExecuteCommandLists](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/nf-d3d12-id3d12commandqueue-executecommandlists)
on the same queue order execution. The D3D12 aliasing rules still invalidate
the old opaque image when the replacement is cleared. In particular, a late
stencil load cannot rely on the shared allocation retaining the old bits.
The compatibility choice is to read the actual prior image while preserving
the requested replacement. Applications can express this unambiguously by
reading the independent copy directly.

The [history checks](../../crates/d3d12-metal/src/metal/native/registry/depth_history.rs)
mark the old registration invalid on each such transfer. A marker can exist
without permission to recover. Recovery requires all of the following.

* The replacement covers the entire source at the same offset. The last
  relevant operation before replacement was the exact whole copy, apart
  from checked old stencil loads. A shrinking transfer can still use the
  single-recording rule, but cannot support this later read.
* The same source, independent copy and replacement registrations must
  still be live. Every relevant contact must remain ordered on the original
  physical queue. A stored replacement contact, a named alias barrier
  touching the proof, an overlapping third owner, or an unsupported use
  of the independent copy ends eligibility. The temporal scaler may read
  that exact copy as its [depth input](https://developer.apple.com/documentation/metalfx/mtlfxtemporalscalerbase/depthtexture).
* Every real old-image contact in the **entire** reading batch must be a
  supported read. This includes earlier and later lists in the same call.
  Admission checks the final descriptor publications even for a list
  recorded before the producer ran. One batch can recover one image.
  While a live invalidation remains, admission conservatively refuses
  work whose storage footprint is unknown, including ray groups, even
  when the application intended to use unrelated storage.

There are two admitted reads of the old parent.

1. A direct native compute dispatch can load a single fixed table SRV of
   the stencil plane (`X32_TYPELESS_G8X24_UINT`). The ordinary validation
   must resolve the exact texture view, parent, mip and slice.
2. An unpredicated direct draw can test depth on the exact DSV. Each draw's
   own pipeline must disable depth writes, stencil on both faces and depth
   bounds. The actual pass must load and store **both** planes of the
   original parent. A subsequent writer in the same encoder disqualifies
   the batch. A shared Metal state identifier alone proves none of this.
   An unused memoryless attachment makes no stored read and needs no
   recovery.

The [private command buffers](../../crates/d3d12-metal/src/metal/native/registry/depth_order.rs)
surround the original commands. The first blits the whole independent
copy back to the source. The last repeats the exact replacement clear
and stores both planes. This reconstructs the last legitimate contents
because no other replacement use was allowed. Device and alias visibility
barriers order the transfers and guest encoders. Guest descriptors, shader
code, resource identities and signal positions stay unchanged. Repeated
eligible submissions repeat both transfers. This costs extra GPU work.

An unsupported read of the marked source fails admission even after the
proof expires. An alias grant alone cannot initialize it. With ordinary
ordering, a real full clear of both planes or a qualifying whole copy
into the old resource can define it again. Depth-only and partial clears
cannot discharge the marker. Strict native materializes a qualifying
two-plane clear even on a pre-recorded list, which can cost an extra
encoder. A pending reset is usable in order and becomes final on successful
completion. Destruction retires the registration. Reuse of its address
cannot reuse the proof.

## Admission and completion

Placement reservations and the proposed history change are checked and
published together. Rejection leaves the prior history available for
retry. Private transfers pin all three real parents. Pending access to
the protected spans, including through another owner, requires actual
prior enqueue on the same queue. Otherwise it must wait for completion
or fail admission. These guarantees cover the runtime's tracked native
submissions. They require the caller to keep external Metal work away
from these placements.

For watched batches a private queue event orders later signals behind
the [completion check](../../crates/d3d12-metal/src/metal/native/submission/depth.rs).
The GPU signals work completion, executes a separate synchronization
pass with no resource accesses and waits for CPU acknowledgement. In
physical tests the separate commit let Metal deliver earlier feedback
even under validation. The callback joins ordered reports with actual
[commit feedback](https://developer.apple.com/documentation/metal/mtl4commitfeedback/error)
for every recording, including both transfers, each native segment and
each classic temporal companion. Either side may finish first. Earlier
dependent outcomes must also have succeeded. See Apple's
[queue signals](https://developer.apple.com/documentation/metal/mtl4commandqueue/signalevent%28_%3Avalue%3A%29)
and [queue waits](https://developer.apple.com/documentation/metal/mtl4commandqueue/waitforevent%28_%3Avalue%3A%29).

No admission lock waits for a guest fence. A one-second deadline for
missing feedback starts **after** the GPU completion report. Dropped,
failed or overdue feedback fails closed. This depends on Metal delivering
the event and honoring the queue wait. Late feedback can therefore trigger
device removal. A driver hang before that event has no deadline here.

The guest device receives terminal failure before acknowledgement can
release a following guest signal. Work already queued can still execute.
There is no rollback or guarantee of contents after device loss. Raw Rust
queue fences report timeline progress and callers must check
`take_submission_error`. Consuming that diagnostic does not clear the
queue's failure. Failed protected intervals remain unavailable through
other queues while their affected heaps live.

## Focused check

On a physical Metal 4 device with the offline shader tools installed, run

```sh
export CARGO_BUILD_JOBS=2 MTL_DEBUG_LAYER=1 MTL_SHADER_VALIDATION=1
export MTL_SHADER_VALIDATION_ENABLE_ERROR_REPORTING=1 MTL_SHADER_VALIDATION_REPORT_TO_STDERR=1
export MTL_SHADER_VALIDATION_ABORT_ON_FAULT=1
cargo test --locked -p d3d12-metal --lib --target aarch64-apple-darwin \
  -- native::registry:: native::submission:: --test-threads=1
for worker in 0 1
do
  PORT_ASYNC_COMMIT="$worker" \
  cargo test --locked -p d3d12-metal --test gpu_native_bindings \
  --target aarch64-apple-darwin -- --exact \
  resource_heap::placed_stencil::reuse::depth_copy_order --test-threads=1 --nocapture
done
```

Check that the native producer, loose cache reader and sealed player all
ran. The fixture skips on hosts without Metal. The
[readback test](../../crates/d3d12-metal/tests/gpu_native_bindings/placed_stencil/reuse.rs)
checks both planes, padding, nonuniform late shader results, previously used
targets, growth, shrink and explicit ordering. It exercises descriptor
replacement, rejected batches, acceptance warnings and retirement while
the GPU waits. The [later submission controls](../../crates/d3d12-metal/tests/gpu_native_bindings/placed_stencil/reuse/recovery.rs)
also check depth-tested color, repeated reads, empty draws, a writer in
the same pass, pre-recording, retries, conflicting queues, stale references,
proof expiry and real reinitialization. The
[implementation](../../crates/d3d12-metal/src/metal/native/registry/depth_reuse.rs)
uses the [ordinary placement checks](NATIVE_PLACED_RESOURCES.md) throughout.
