# Compute handoffs to larger placed images and back to used volumes

The [direct image handoff](NATIVE_IMAGE_HANDOFF.md),
[sampled handoff](NATIVE_SAMPLED_HANDOFF.md) and
[tiled handoff](NATIVE_TILED_HANDOFF.md) share the interval checks below
when the incoming image grows along at least one axis and shrinks along none.
A direct full-volume store can also return to a previously used smaller
volume under the conditions below.
The ordinary alias check runs first. An explicit activation can use
different shapes, partial writes and the application's own initialization.
Only a failed ordinary check can reach this compatibility path. A warning
identifies the owners and action for each accepted exception.

The [legacy placed resource rules](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/nf-d3d12-id3d12device-createplacedresource#remarks)
require ordering when both overlapping accesses actually occur in one
Execute. A possible read in the descriptor walk can be dormant. The runtime
orders the switch on Metal and assumes the application relinquishes the
old alias. This can change the results of a program missing a required
barrier. The guest remains responsible for resource states, initialization,
queue synchronization and the stability of live operands. No state
transition, alias grant, inheritance or enhanced barrier is inferred.

## Which bytes change owners

Both images must satisfy the existing typed whole-view, single-mip,
single-sample and private DEFAULT heap checks. Their formats, flags,
dimension and heap base match. For a direct transfer, two native compute
operations in one list must link the possible reader to the consumer
through a still active input. Every conflicting output needs its own proof. All final
descriptors, simultaneous operands and later operations keep their
ordinary checks.

For a predecessor covering `[base, end)` and destination covering
`[base, limit)`, growth requires `end <= limit`. Rounding can make them
equal. For a transfer, the destination must first appear here in this
Execute. The following checks apply even when the rounded sizes match.

* The active interval must be the intact predecessor, without grants.
  Recheck its identity and the entire extension after the other operands.
  A single occupied or granted byte beyond a gap defeats the proof.
* Exclude any other prior contact overlapping the switch. At publication
  check every live placement over `[end, limit)`, including padding.
  Reject a shifted placement. A same-base object can be idle. Resolve its
  exact weak registration, including images with no published view.
  Require a tracked opaque image with a genuinely fresh or complete
  single-queue history, no contact anywhere in this Execute and no pending
  reservation. This inspection adds no lifetime contact or permission.
* A released object can still have submitted work. Check pending intervals
  independently. Only the exact predecessor can remain pending over the
  range in queue order.
* Consume the previous evidence and occupy the entire incoming span.
  A later crossing still needs permission. Shrinking uses the separate
  containment check and leaves the old suffix occupied without a promise
  that its bytes retain any useful interpretation.

## What supplies the next values

The [opaque image rules](https://microsoft.github.io/DirectX-Specs/d3d/ResourceHeaps.html#placed-resource-memory-aliasing-and-initialization)
allow a write through one non-equivalent alias to invalidate the other
as a whole. A possible read alone proves no invalidation.

**UAV-only volumes.** The original dispatch must cover every destination
texel and unconditionally store all components from the corresponding
coordinate of its exact, equally sized and formatted input. The store
cannot depend on the previous destination. This also permits replacing a
previously used growing volume even when its contents are valid. A read
of an already invalidated predecessor has no promised value and can still
affect the result through the input. The runtime never clears a volume.
For a dynamic origin the GPU reads the final words after prior work.
Only zero enables the requested grid. A miss leaves zero groups for the
entire dispatch, including its other outputs, and reports an error.

**Return to a smaller used volume.** The same direct full store, source,
origin and queue proofs apply. The entire larger predecessor must still
be active and ungranted, with no intervening contact by another alias.
The new volume starts at the same base, shrinks along at least one axis,
grows along none and fits inside the previous allocation. Either exact
owner can have earlier work pending in order on this queue. A third
pending overlap anywhere in the larger interval rejects the return.
Only the smaller span changes owners. The old owner still occupies the
suffix, and the whole larger interval and exact input stay protected
through diagnosis. A fresh smaller volume keeps its original first-use
check. No partial writer gains permission to reuse valid contents.

**Direct 2D UAVs.** The existing typed discard writes transparent
black. A previously used destination still needs a confirmed invalidating
write on the other owner after every prior destination contact. Each
renewed conditional output also needs its own
[store witness](NATIVE_IMAGE_WITNESS.md). Missing a required witness
suppresses all discards and the original grid. A skipped texel of a
discarded alias has no portable value. Black can visibly differ from
explicit nonzero initialization. The explicit path preserves defined
unwritten values.

**Fixed-level sample with a full store.** This separate proof can use an
earlier indirect reader. It requires the complete replacement and the
specific ordered write history in the [sampled handoff](NATIVE_SAMPLED_HANDOFF.md).
Its older write evidence cannot satisfy an ordinary partial transfer.

**Indirect tiles.** This path uses its own pair of indirect operations.
The first supplies a possible whole read. The second still requires one
conflicting write-only target, independently confirmed invalidation and
an actual in-bounds tile on the GPU. Only that target receives the typed
discard. Unwritten texels in the peer keep their previous bytes. If only a
peer would be hit, both the discard and original grid stay closed and the
queue reports failure. No full replacement or freshness shortcut applies.

**GPU-empty indirect work.** The separate empty-grid check can also
recognize the larger shape when the active extension is empty. Each
command must independently prove zero work from its live GPU arguments.
It takes no ownership, spends no grant and establishes no write. The real
argument read and conservative lifetime contacts still count. A nonempty
conflict on this path fails with zero launched groups.

## Publication and completion

For each growth or return, recheck the retained generations and complete
queue histories under the common publication lock. This covers both
owners and, for volumes, the exact copy input. Every previous contact
must already have been enqueued on this queue. A later local use cannot
repair a mixed or ambiguous history.
Reserve the whole larger interval and the linked input (or the other
tile images) against unordered overlaps in both directions, including
newly created aliases. A global barrier alone carries no storage contact.

The existing [Metal producer barriers](https://developer.apple.com/documentation/metal/synchronizing-passes-with-producer-barriers)
provide device and alias visibility around the switch and its GPU checks.
Admission warnings describe intended work. Protected intervals remain
reserved through physical completion of the batch and ordered delivery
of its reports. A failure quarantines the queue and live protected ranges.
Earlier and later commands in the admitted batch can still have effects.
Synchronous rejection publishes neither ownership evidence nor warnings.

## Physical checks

Run on Metal 4 with the offline toolchain. The test starts fresh producer,
loose cache-only and sealed cache-only processes.

```sh
MTL_DEBUG_LAYER=1 MTL_SHADER_VALIDATION=1 CARGO_BUILD_JOBS=2 \
  cargo test --locked -p d3d12-metal --test gpu_native_bindings \
  --target aarch64-apple-darwin -- handoff:: \
  --test-threads=1 --nocapture
```

The [volume tests](tests/gpu_native_bindings/handoff/volume/growth.rs)
read every row and check padding, live and retired suffixes, changed
descriptors, queue order, denial and explicit initialization. Comparing
both physical alias views across a denied operation checks that it did
no writes. It assigns no D3D value to an invalid alias.
The [return tests](tests/gpu_native_bindings/handoff/volume/returns.rs)
grow and shrink the same pair, check an explicit suffix grant and verify
both physical views after a late origin denial.
The [color tests](tests/gpu_native_bindings/handoff/color/growth.rs)
check independent invalidations and both outputs on a late witness miss.
The [tile tests](tests/gpu_native_bindings/handoff/tile_growth.rs)
check idle generations, release, pending use, peer bytes and a late miss.
An idle sibling still fails after another confirmed clear until a real
contact followed by a new clear supplies independent evidence.
The [empty tests](tests/gpu_native_bindings/handoff/empty.rs) change the
same argument words between the two operations and keep the old owner.
