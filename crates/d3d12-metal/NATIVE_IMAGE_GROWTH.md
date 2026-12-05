# Direct compute handoffs to larger placed images

This extends the [direct image handoff](NATIVE_IMAGE_HANDOFF.md) when
the incoming image grows along at least one axis and shrinks along none.
The ordinary alias check runs first. An explicit activation can use
different shapes, partial writes and the application's own initialization.
Only a failed ordinary check can reach this compatibility path. Each
accepted exception warns with the two owners, intervals and action.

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
dimension and heap base match. Two direct native compute operations in
one list must link the possible reader to the consumer through a still
active input. Every conflicting output needs its own proof. All final
descriptors, simultaneous operands and later operations keep their
ordinary checks.

For a predecessor covering `[base, end)` and destination covering
`[base, limit)`, growth requires `end <= limit`. Rounding can make them
equal. The destination must first appear here in this Execute.

* The active interval must be the intact predecessor, without grants.
  Recheck its identity and the entire extension after the other operands.
  A single occupied or granted byte beyond a gap defeats the proof.
* Exclude any other contacted placement overlapping the switch. At
  publication also reject every other live placement over `[end, limit)`,
  including idle objects and alignment padding. A released object can
  still have submitted work. Check pending intervals independently. Only
  the exact predecessor can remain pending over this range in queue order.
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

**Renderable 2D UAVs.** The existing typed discard writes transparent
black. A previously used destination still needs a confirmed invalidating
write on the other owner after every prior destination contact. Each
renewed conditional output also needs its own
[store witness](NATIVE_IMAGE_WITNESS.md). Missing a required witness
suppresses all discards and the original grid. A skipped texel of a
discarded alias has no portable value. Black can visibly differ from
explicit nonzero initialization. The explicit path preserves defined
unwritten values.

## Publication and completion

Under the common publication lock, recheck the retained generations and
complete queue histories for both owners and, for volumes, the exact copy
input. Every previous contact must already have been enqueued on this
queue. A later local use cannot repair a mixed or ambiguous history.
Reserve the whole larger interval and the linked input against unordered
overlaps in both directions, including newly created aliases. A global
barrier alone carries no storage contact.

The existing [Metal producer barriers](https://developer.apple.com/documentation/metal/synchronizing-passes-with-producer-barriers)
provide device and alias visibility around the switch and its GPU checks.
Admission warnings describe intended work. Only physical completion of
the batch and successful ordered reports release protected intervals as
successful. A failure quarantines the queue and live protected ranges.
Earlier and later commands in the admitted batch can still have effects.
Synchronous rejection publishes neither ownership evidence nor warnings.

## Physical checks

Run on Metal 4 with the offline toolchain. The test starts fresh producer,
loose cache-only and sealed cache-only processes.

```sh
MTL_DEBUG_LAYER=1 MTL_SHADER_VALIDATION=1 CARGO_BUILD_JOBS=2 \
  cargo test --locked -p d3d12-metal --test gpu_native_bindings \
  --target aarch64-apple-darwin -- handoff::placed_image_submission \
  --test-threads=1 --nocapture
```

The [volume tests](tests/gpu_native_bindings/handoff/volume/growth.rs)
read every row and check padding, live and retired suffixes, changed
descriptors, queue order, denial and explicit initialization. Comparing
both physical alias views across a denied operation checks that it did
no writes. It assigns no D3D value to an invalid alias.
The [color tests](tests/gpu_native_bindings/handoff/color/growth.rs)
check independent invalidations and both outputs on a late witness miss.
