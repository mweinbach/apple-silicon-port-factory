# Returning to an opaque R16_FLOAT render target

An indirect dispatch can read a placed image before a draw loads a different
size at the same heap offset. The dispatch might do no work. The draw
might touch only one pixel, or none. Neither command proves that the
returning image's previous contents may be discarded.

This is a narrow, warned compatibility case in [native placement
admission](NATIVE_PLACED_RESOURCES.md). The runtime needs independent
evidence that an earlier submission actually wrote the reader's image
*after every previous contact* with the returning one. Only then can it
initialize the returning image and run the original Load.

## What is defined

Microsoft's [aliasing and inheritance rules](https://learn.microsoft.com/en-us/windows/win32/direct3d12/memory-aliasing-and-data-inheritance)
invalidate overlapping resources on incompatible access. Here the images
have different dimensions, an opaque layout and a private heap. They
cannot inherit data or use a known layout to limit invalidation to
particular tiles. Access through a real write to one resource invalidates
the other in either size order. A sample may be anywhere in the larger
image. Its location in heap bytes is unknown.

The [advanced placed-resource model](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/nf-d3d12-id3d12device-createplacedresource)
still requires a barrier between overlapping uses in one Execute and
initialization on render target reuse. The application omitted that
permission in this case. Admission warns about the missing barrier and
the earlier invalidation. Positive zero is a deterministic compatibility
choice for contents with no promised value. The result cannot establish
what an application intended to display in untouched pixels.

## Evidence for the earlier write

* Only strict native DXIL on the classic temporal queue path qualifies.
  Both images must be live private DEFAULT placements, plain one-mip,
  single-slice, single-sample R16_FLOAT render targets with no other
  resource flags. The returning image must grow in both dimensions or
  shrink in both dimensions at the same base. Allocation spans must
  change in the same direction or coincide after rounding.
* The [draw observer](../../crates/d3d12-metal/src/metal/native/registry/render_load.rs)
  can arm only as an existing pass opens on an aliasable placement. It
  checks the exact original RTV and parent, one color attachment with
  [Load](https://developer.apple.com/documentation/metal/mtlloadaction/load)
  and [Store](https://developer.apple.com/documentation/metal/mtlstoreaction/store),
  and an issued, unpredicated direct triangle or strip draw of three
  vertices and one instance at zero offsets. It excludes guest visibility
  queries, depth attachments, blending, coverage, discard, alternate draw
  routes and writable shader bindings. Red must be enabled.
* The [native linker](../../crates/dxil-metal/src/native_dxil/graphics/outputs.rs)
  checks the cached color contract against the original
  pixel DXIL. [Source dataflow](../../crates/dxil-metal/src/native_dxil/graphics/intrinsic.rs)
  intersects definite stores at joins, including loop edges. Any surviving
  return missing required red sets the corresponding `possibly_unwritten`
  bit or fails linking. Only a proved unconditional discard can end a path
  early in this analysis. The observer separately rejects a linked
  fragment reporting discard. A declared output alone supplies no proof.
* A fresh private eight-byte [reset](https://developer.apple.com/documentation/metal/mtlvisibilityresulttype/reset)
  result brackets that single draw. Metal [counts passing samples](https://developer.apple.com/documentation/metal/mtlvisibilityresultmode/counting).
  The counter is disabled immediately afterwards. A positive result
  together with the export and render state proves at least one red
  write. The count supplies neither a pixel map nor a full overwrite.
* Credit waits for every required physical completion and any ordered
  reports. Partial batches, failures, absent feedback and zero counts
  cannot establish a write. Admission compares actual enqueue and
  admission stamps on the same queue, independent of callback order.
  A newer contact with the returning generation invalidates stale proof.
  Even a successful write in the same Execute as its last contact is
  insufficient. Switching back requires an independent later write.

## Where initialization can run

1. Resolve the actual final managed descriptor writes. Require an intact
   same-base predecessor from a plain one-command indirect dispatch with
   a 12-byte argument and an exact whole SRV as its sole operand on those
   bytes. This is a possible read, independent of the effective group count.
2. Require one existing ordered classic temporal split. Recheck its
   identity against the physical recording. Every old contact must precede
   the insertion point. Even cached indexed uses are recorded again across
   that boundary. The first returning contact must be the qualifying
   attachment Load. An ordinary permitted Load retains its original values.
3. Check the entire Execute under placement publication, including named
   endpoints, simultaneous operands, pending work, padding and later lists.
   Require continuous, ordered histories and both original registrations.
   Reject any placement retirement on the heap, duplicate overlapping
   image descriptions, extra contacts, conflicting queues or missing
   proof. Idle overlapping siblings must themselves be distinct, tracked
   same-base render images. On shrink, the [interval tracker](../../crates/d3d12-metal/src/metal/native/registry/activity.rs)
   keeps the old suffix occupied for ordinary conflict checks. Neither
   fragment carries a grant or predecessor proof. No value in the suffix
   is promised. The live placement walk still covers the larger span.
4. Install commands only on acceptance. A rejected list can be retried
   with different final descriptors. After the prefix and temporal wait,
   a private whole [Clear](https://developer.apple.com/documentation/metal/mtlloadaction/clear)
   and Store to the retained returning parent precedes the unchanged
   continuation. Stage barriers publish device and [alias visibility](https://developer.apple.com/documentation/metal/mtl4visibilityoptions/resourcealias)
   on both sides. Initialization and continuation share a Metal commit
   and its [error result](https://developer.apple.com/documentation/metal/mtl4commitfeedback/error).
   The existing protected placement join covers every segment, list and
   ordered report before downstream progress. Failure quarantines the whole
   larger interval, including aliases registered after admission.

Observation adds a resident shared counter, two visibility mode changes
and completion bookkeeping to each qualifying opening draw. It does
not break a kept pass, borrow a guest query, wait synchronously for proof
or add a shader variant. An accepted switch additionally encodes a clear
and two ordering encoders in one private command buffer. It uses the
existing continuation commit. No new configuration is required.

For scale, one M3 Ultra measurement in a sealed cache reader interleaved
121 serialized submissions per case after warmup. Each drew once in a
synthetic 484 by 272 pass. Median recording
time was 48 and 62 microseconds for an independent placement and an
observed alias respectively. Median submission took 19 and 26 microseconds.
Both used one pass. This measures the whole difference between those cases
in an unoptimized test build of the renderer, with validation off for
timing. It includes alias tracking. It gives no frame-time bound.

## Reproduction

Run on a classic temporal MetalFX device with the Metal toolchain. Put
DXC on `PATH` for the optional source control. It builds project-owned
HLSL only in the producer. The test checks that the emitted DXIL really
retains the conditional red store. The normal cases use existing fixtures.

```sh
export CARGO_BUILD_JOBS=2 MTL_DEBUG_LAYER=1 MTL_SHADER_VALIDATION=1
export MTL_SHADER_VALIDATION_ENABLE_ERROR_REPORTING=1
export MTL_SHADER_VALIDATION_REPORT_TO_STDERR=1 MTL_SHADER_VALIDATION_ABORT_ON_FAULT=1
export PORT_ENC_STATS=1
cargo test --locked -p d3d12-metal --target aarch64-apple-darwin --test gpu_native_bindings -- ordered_render_load --include-ignored --test-threads=1 --nocapture
cargo test --locked -p d3d12-metal --target aarch64-apple-darwin --lib -- native::registry::invalidation:: native::registry::placement:: native::submission::feedback:: native::submission::depth:: --test-threads=1
```

The [physical tests](../../crates/d3d12-metal/tests/gpu_native_bindings/handoff/clear_growth/render_load.rs)
compare complete readbacks with explicit barriers and initialization in
both size orders. They exercise a partial earlier writer, zero effective
groups, empty and partial returning draws, depth and temporal work,
unchanged ordinary pass counts, exact guest query results and a refused
recording retried with a disjoint SRV and nonzero Load sentinel. They
also check alternating reuse of the same registrations, equal rounded
spans, a shifted suffix owner, missing stores, discard, stale or pending
results, lifetime and conflicting queues. An intentional failing
SampleLevel report must quarantine even the suffix. Only defined lanes
are compared in the conditional export test.

Each GPU case runs an offline producer and fresh loose and sealed
cache-only readers. The sealed reader has no tools on its search path.
Check the child logs for actual execution, positive cache hits and zero
reader compiles. An unavailable classic queue can skip these cases.
This evidence covers runtime admission and physical bytes on controlled
inputs. It supplies no new compiler coverage or application parity claim.
