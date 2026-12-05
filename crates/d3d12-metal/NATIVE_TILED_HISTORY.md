# A confirmed clear on a third placed image

The strict native [tiled transfer](NATIVE_TILED_HANDOFF.md) can encounter
three different placements on one heap. Call the possible reader A, the
smaller destination B and a larger image C. Consider this sequence of
separate submissions on one queue.

1. A receives a confirmed write.
2. B is defined and used. Its last submission finishes enqueueing.
3. C receives a whole clear. The actual command completes successfully.
4. In a new submission an indirect operation might read A. A later
   indirect operation might write only some tiles of B.

The first write is too early to invalidate B. The possible read supplies
no evidence of a write. The clear on C can independently establish that B
lost its contents. Under the [Direct3D resource heap rules](https://microsoft.github.io/DirectX-Specs/d3d/ResourceHeaps.html#metadata-initialization-and-resource-invalidation-for-placed-textures),
writing a different, overlapping opaque texture invalidates the whole
non-equivalent texture. Layouts with tile-level inheritance are excluded.
Any possible contact with B between that clear and step 4 defeats the
proof. A startup clear value, even exact positive zero, supplies no
permission to overwrite B.

The conflict within step 4 still lacks the required [D3D aliasing barrier](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/nf-d3d12-id3d12device-createplacedresource#remarks).
This is a warned compatibility decision. An invalidated read can affect
the result. The runtime makes no alias grant and promises no particular
guest value for unwritten texels.

## What the runtime checks

- The [publication check](src/metal/native/registry/invalidation/sibling.rs)
  runs only for a shrinking tiled demand when the ordinary invalidation
  proof is missing. A still needs its own confirmed write. The existing
  checks for an intact earlier reader, exact operands and first use of B
  remain in force.
- Every placement on the private heap must have its original live
  registration. All must be distinct same-base, single-subresource opaque
  color images of matching format. Each other image must be strictly
  smaller or larger than B.
  A retirement, missing registration, equivalent placement, mixed queue
  or ambiguous order disqualifies the heap. An unused image supplies no
  permission. C must be larger than A and cover its entire allocation.
  Only A and B on this heap may participate in the current submission.
  An active transfer reservation on any other owner, including C, also
  disqualifies the heap.
- The [write record](src/metal/native/registry/invalidation.rs) retains a
  whole clear separately from ordinary and sampled writes. It requires the
  actual full encoder target, including the matching final shader-visible
  view for a paired UAV clear. Admission must start strictly after B's
  previous enqueue. The recording must receive successful
  [Metal feedback](https://developer.apple.com/documentation/metal/mtl4commitfeedback/error)
  for every physical part and pass any ordered reports.
- A published opaque operation or missing native recording breaks
  continuity for every existing registration. Placements created while
  such work is outstanding also lack proof. Even a raw submission with
  no attached recordings holds its lease through retirement. This can
  also block another protected transfer while unknown work is pending.
  Rejected attempts leave continuity intact. A single private presentation
  can establish independence from placed heaps by construction, with a
  check of the actual back buffer where applicable. This classification
  lasts for that call only. Normal queue admission and callbacks still run.
  As with the ordinary check, the runtime owns the recorded commands.
  External Metal submissions or edits to closed command buffers outside
  its queue API are outside this contract.

The runtime retains C separately from current contacts and reserves its
span and the operands through execution and diagnosis. The existing
[Metal producer barriers](https://developer.apple.com/documentation/metal/synchronizing-passes-with-producer-barriers)
order alias access. The GPU must still find an in-bounds tile for B.
A miss suppresses initialization and the dispatch, preserving A and the
peer. On a hit the existing initialization chooses transparent black for
B's unspecified contents. The original dispatch supplies the actual
writes. Only successful physical completion and ordered reports publish
the new warning. Failed protected ranges remain quarantined.

## Reproduction

On a Metal 4 Mac with offline shader tools, run

```sh
CARGO_BUILD_JOBS=2 MTL_DEBUG_LAYER=1 MTL_SHADER_VALIDATION=1 \
MTL_SHADER_VALIDATION_ENABLE_ERROR_REPORTING=1 \
MTL_SHADER_VALIDATION_REPORT_TO_STDERR=1 MTL_SHADER_VALIDATION_ABORT_ON_FAULT=1 \
cargo test --locked -p d3d12-metal --test gpu_native_bindings \
  --target aarch64-apple-darwin -- handoff::tiles::tiled_image_history \
  --test-threads=1 --nocapture
```

The [fixture](tests/gpu_native_bindings/handoff/tile_history.rs) uses
nonzero definitions, actual indirect arguments and byte readbacks.
It checks the chosen hole values separately from preserved defined
data. Negative cases include a real unrecorded redefinition, delayed
feedback, a mismatched final handle, release and replacement aliases,
a peer-only hit and a failed neighboring report. The harness replays in
fresh loose and sealed cache-only processes.
