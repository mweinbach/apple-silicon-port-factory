# A whole color clear after an indirect read

The strict native D3D12 renderer can order a requested whole clear of a
resized placement after a possible indirect read of its previous owner.
Each accepted implicit switch logs `compatibility placed color clear`
with the register, steps, heap, owners, sizes, byte intervals and clear
method. This rule is separate from the [direct sampling rule](NATIVE_PLACED_COLOR_CLEAR.md).
It adds no policy, descriptor layout or shader variant.

## What the warning means

The [advanced placed resource rules](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/nf-d3d12-id3d12device-createplacedresource)
require an aliasing barrier between distinct owners accessing the same bytes
within one Execute. Applications also owe resource initialization, valid
states and cross-queue synchronization. The warning describes a compatibility
decision when the caller omitted that barrier. A transition alone gives no
alias grant.

There is no portable [data inheritance](https://learn.microsoft.com/en-us/windows/win32/direct3d12/memory-aliasing-and-data-inheritance)
between the two differently sized opaque textures. If another alias already
invalidated the earlier image, its sampled values and outputs depending on
them can be unspecified. The runtime executes the original commands, leaves
the earlier read alone and writes the caller's requested clear value. It
makes no assumption about whether any lane read a texel. A zero indirect
grid is possible. Only the real later clear can initialize the incoming
image here.

## Which operations qualify

Both owners are private default-heap 2D color images with render-target and
unordered-access flags, the same typed format and exactly one mip, slice and
sample. The clear has no predicate or rectangles, and covers the entire
original allocation's logical texture. Padding still counts for overlap.

| Format | Requested operation | What establishes the write |
| --- | --- | --- |
| RGBA16_FLOAT (10) | [ClearUnorderedAccessViewUint](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/nf-d3d12-id3d12graphicscommandlist-clearunorderedaccessviewuint) in unordered-access state | The ordinary utility dispatch covers the exact texture. Each low half word is positive zero or a finite normal half. |
| R11G11B10_FLOAT (26) | [ClearRenderTargetView](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/nf-d3d12-id3d12graphicscommandlist-clearrendertargetview) in render-target state | A separate render pass clears and stores the exact original RTV. Components must be finite and non-subnormal. |

Uint uses the [low bits of each channel](https://microsoft.github.io/DirectX-Specs/d3d/archive/D3D11_3_FunctionalSpec.htm).
The accepted half patterns round-trip through the existing float kernel.
Other patterns, float UAV requests, normalized array views and rectangular
requests cannot authorize this switch. Ordinary explicit access remains
subject to its usual checks.

The CPU staging UAV is consumed on the calling thread and can then be
reused. Admission follows the exact recorded write to its shader-visible
partner. The GPU handle must resolve under the registry lock in the bound
heap generation, in range and aligned, to the same live whole typed UAV.
Both sides need managed view provenance. Equal bytes alone are insufficient.
The visible heap and resources stay pinned through execution. An ordinary
clear with a late mismatch can lose historical credit. Here a mismatch also
rejects the implicit switch before submission.

The earlier operation in the same direct command list must be a successfully
encoded native [ExecuteIndirect](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/nf-d3d12-id3d12graphicscommandlist-executeindirect)
of one plain dispatch. It uses the original pipeline and root, one 12-byte
argument, no patches, count buffer or predicate, and fixed singleton table
accesses. The exact final ordinary 2D SRV permits sampling or texel load and
covers the whole old image with identity mapping. It must be the sole
operand reaching that placement. All inputs, outputs, descriptors, argument
ranges and simultaneous uses still undergo ordinary admission. Projected
bindings and guarded or suppressed work cannot supply the read. There is
no requirement to prove writes by that shader.

## Ordering, publication and completion

* [Ordinary placement admission](NATIVE_PLACED_RESOURCES.md) runs first.
  For the exception, the clear must be the first contact with the incoming
  owner in the Execute. The preceding possible read must still describe the
  entire active, ungranted interval. Another storage use consumes that
  evidence. An aliasing barrier ends this implicit window, even if it names
  the wrong owner. A different command list cannot supply the read.
* The owners start at the same heap offset. At least one axis changes and
  the other cannot move in the opposite direction. Allocation spans must
  agree with that direction and may round equal. Growth requires an empty extension,
  including padding and granted bytes. A live registration there must be
  a provably idle, tracked same-base sibling, fresh or ordered on this queue.
  Inspection gives it no access or write credit. On shrink the old suffix
  stays occupied and loses both kinds of read evidence.
* At publication the whole Execute must be tracked. Check both owners'
  queue histories, all physical reservations and the larger interval again.
  A competing third contact, even a later named endpoint, fails the batch.
  Pending incoming and third uses conflict even on this queue. An ordered
  earlier use of the outgoing owner is allowed. Newly created or retired
  aliases cannot evade interval protection. Each adjacent clear needs its
  own proof. Rejection publishes no provisional switch or warning.
* Volatile tables can change after recording. For a candidate, bracket the
  real clear with all-stage Metal [producer barriers](https://developer.apple.com/documentation/metal/synchronizing-passes-with-producer-barriers)
  including device and [resource alias visibility](https://developer.apple.com/documentation/metal/mtl4visibilityoptions/resourcealias).
  A disjoint final binding can therefore cost extra ordering. An encoding
  failure poisons the recording.
* An independently admitted depth copy and replacement may intervene if
  all three placements are disjoint. One classic temporal split may carry
  the read across its tracked operands. The prefix releases aliases before
  the existing [event chain](https://developer.apple.com/documentation/metal/mtlevent)
  orders the companion and continuation. Other opaque boundaries still cut
  the window. A logical list remains one list across this split.
* A warning records admission. Historical credit still requires actual
  successful physical feedback for the whole recording and the ordered
  batch result. Failure quarantines the protected interval, including a
  shrinking suffix. A registered view, an accepted submission or one
  successful prefix alone proves no history. Partial stores, sampled
  overwrites and tiled reuse retain their own independent requirements.

## Reproduction

Use a Metal 4 device and the offline Metal tools. Check stderr for the API
and GPU validation banners, executed child tests, cache statistics and
unexpected diagnostics. The harness can skip on a host without Metal.

```sh
export CARGO_BUILD_JOBS=2 MTL_DEBUG_LAYER=1 MTL_SHADER_VALIDATION=1
export MTL_SHADER_VALIDATION_ENABLE_ERROR_REPORTING=1
export MTL_SHADER_VALIDATION_ABORT_ON_FAULT=1 MTL_SHADER_VALIDATION_REPORT_TO_STDERR=1
cargo test --locked -p d3d12-metal --target aarch64-apple-darwin --lib -- \
  metal::native::registry:: metal::native::submission:: --test-threads=1
cargo test --locked -p d3d12-metal --target aarch64-apple-darwin --test gpu_native_bindings -- \
  handoff::clear_growth::whole_clear_growth packed_filter::color_order::placed_color_clear \
  placed_stencil::reuse::depth_copy_order --test-threads=1 --nocapture
```

With the reference converter installed, also run the mixed-policy controls
in a fresh process with private caches.

```sh
cache=$(mktemp -d)
PORT_SHADER_COMPILER=prefer-native PORT_SHADER_BACKEND=inprocess \
PORT_SHADER_CACHE="$cache/shaders" PORT_PSO_CACHE="$cache/psos" \
PORT_SHADER_CACHE_FALLBACK=0 PORT_SHADER_MANIFEST=0 PORT_PSO_MANIFEST=0 \
PORT_SHADER_MANIFEST_FALLBACK=0 PORT_PSO_MANIFEST_FALLBACK=0 \
cargo test --locked -p d3d12-metal --target aarch64-apple-darwin --test gpu_native_bindings -- \
  mixed_requires_barrier --ignored --test-threads=1 --nocapture
```

On M3 Ultra the public clear test compares initialized reads and nonzero
clears against explicit controls, checks every texel and readback padding,
and repairs a rejected final binding on the same closed list. The classic
temporal case checks the changed command buffer, scaler output, both depth
and stencil planes, both earlier reads and two adjacent continuation clears.
The negative cases cover changed, retired and untracked descriptors, mixed
policy, incomplete requests, competing operands, displaced or occupied
extensions, late contacts, foreign and pending uses and wrapper retirement.
In a separate split the clear executes in the prefix. A later list in that
Execute deliberately submits SampleLevel LOD 1.5 outside its allowed set.
The test expects its rejection diagnostic and checks quarantine on both
the cleared prefix and the old suffix despite successful pixel readbacks.

The native clear test built two fixture shaders. Fresh loose and sealed
cache-only replays each reported zero shader conversions and two disk hits.
The sealed player uses the verified inventory and offline utility library
with compilation tools absent. These controlled renderer tests establish
neither gameplay nor a portable alias inheritance rule.
