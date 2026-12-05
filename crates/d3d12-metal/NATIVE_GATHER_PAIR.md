# Adjacent indirect gathers on overlapping placed images

Strict native D3D12 can check one particular sequence in a single
`ExecuteCommandLists`. An earlier indirect command may read a placed
image. A later command may write a larger or smaller image at the same
heap offset. The next command may read that incoming image. All three keep
their original shaders, views and argument sources. Only the GPU knows
which grids run.

The [D3D12 placed resource rules](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/nf-d3d12-id3d12device-createplacedresource#remarks)
require an aliasing barrier between conflicting accesses inside that
Execute. Binding an SRV alone leaves the actual read unknown. A write to
one of these differently sized opaque textures invalidates the other
under the [heap initialization and inheritance rules](https://microsoft.github.io/DirectX-Specs/d3d/ResourceHeaps.html#metadata-initialization-and-resource-invalidation-for-placed-textures).
Applications should order the switch and initialize the incoming renderable
subresource explicitly.

When the checks below establish both prior invalidation and a real incoming
store, Metal orders the switch and initializes that incoming image to
transparent black before the original stores. This compatibility choice
can change visible results. Sparse stores leave holes, a later shader can
read them, and D3D supplies no particular value for invalidated contents.
The reference in the [public test](tests/gpu_native_bindings/handoff/pair.rs)
uses an explicit alias barrier and a whole render-target clear. Changing
only that clear also changes downstream bytes.

## Source and binding checks

[TiledStores](../dxil-metal/src/native_dxil/tiles.rs) checks the imported
and optimized graphs, then matches the complete binding plan of the loaded
library on both compilation and replay. Its original `from_dxil` domain
still uses the [mandatory positive tile check](NATIVE_TILED_HANDOFF.md).
A zero or a miss still fails whenever that check requires a hit.

`including_gathers` also recognizes verified
[DXIL TextureGather](https://github.com/microsoft/DirectXShaderCompiler/blob/main/docs/DXIL.rst#texturegather)
(opcode 73). This texture read can affect values. The independent address
proof still requires a single block of 64 lanes, one four-byte structured
word at group X, and an unconditional full store per lane per output.
The low 16 bits select tile X and the high 16 select tile Y. Lanes cover
the 8 by 8 tile in row-major order. Neither a gather result nor a branch
may select which coordinates get stored. The proof
allows no extra output effects, dynamic indexing or mip guards. It makes
no assumption about distinct tiles, pixel changes, full image coverage,
the value of the payload or the consumer's sampling footprint.

The [submission walk](src/metal/native/registry/handoff/pair.rs) starts with
two valid independent [empty checks](NATIVE_TILED_HANDOFF.md#proving-an-empty-dispatch).
Each must have just one unresolved image conflict with the **same** intact
earlier possible reader. Both must have gather proofs. The first must be
the incoming generation's first use, with that whole UAV as its only
destination. The adjacent second group must bind that very generation
as the sole conflicting whole SRV and use a texel load on that row. Its
other inputs and outputs remain subject to ordinary validation. The three
groups must be in one recorded list. Independent work may separate the
earlier reader from the pair.

These are plain single-command indirect dispatches with no count buffer,
predicate or root changes in the indirect command. Admission checks
the final managed table writes, resource generations, ranges, residency,
samplers, simultaneous operands and the actual argument reads. Equal
descriptor bytes or a common heap address cannot establish identity.
Projected bindings cannot supply the proof. Each list capacity comes from
its own submitted structured view. A retry starts with fresh private
arguments, even if a previous admission installed roles and then failed.

## What must hold on either GPU outcome

* The images must be compatible private single-subresource RT/UAV placements
  of the same supported format. At least one dimension changes and all
  changes point in one direction. The rounded allocations must nest in that
  direction and may be equal. Both groups need the earlier reader's intact
  tag over its entire allocation, with no grants. Growth retains its
  [extension checks](NATIVE_IMAGE_GROWTH.md).
* When the image shrinks, the empty path preserves the entire old placement.
  The [live placement check](src/metal/native/registry/resize.rs) covers that
  interval, including padding, even for equal rounded sizes.
  It resolves both exact owners and rejects shifted, released, untracked
  or equivalent aliases. A heap with any retired placement lacks enough
  history for this check. Other live registrations must be distinct
  compatible same-base images with dimensions comparable to the destination.
  Each must have continuous tracking, fresh or ordered history on this
  queue, no reservation and no contact anywhere in this Execute. Only
  the exact predecessor can have earlier work pending over the interval,
  in order on this queue. An idle sibling supplies neither a grant nor
  evidence of invalidation.
* Under the publication locks require a completely tracked submission,
  continuous placement histories and a confirmed ordinary write to the
  earlier reader's image. That write must occur on this queue strictly
  after the destination's last contact. A fresh destination,
  a queued write, an invalidation in the same admission as that prior
  contact or an observed grid alone is insufficient. See
  [ordered history](NATIVE_TILED_HISTORY.md).
* The ordinary placement walk retains the permissions valid for empty work.
  The optional path cannot spend a grant, create a grant or supply conditional
  write evidence. Check the entire suffix across lists, even for work
  that might never run. Exclude any later contact or named endpoint on
  either target span, including the old tail. Exclude a new owner or named
  endpoint on other pair operands, or a decision depending on a possibly
  consumed writer tag or indexed selection. The other operands can still
  serve same-owner work valid on both paths. Publication considers at
  most one pair per Execute. It takes the first growth candidate if
  present, otherwise the first shrink candidate.
* Protect both complete rounded spans and the placed operands of all three
  groups through joined feedback, including inputs, list and argument
  buffers. Check outstanding reservations in both submission orders,
  including retired owners and newly registered aliases. Keep the real
  owners and views pinned. Failed protected work leaves its affected
  placements quarantined.

If this extra proof declines, both original empty obligations remain.
An ordinary conflict with no valid check still fails admission.

## What the GPU checks

[The optional utility](src/metal/image_handoff.metal)
`port_check_image_pair_v1` reads each actual argument record at its own
ordered dispatch. It writes a private launch grid. Guest argument storage
stays untouched. The second checker reads the first private result and its
own live arguments. Even equal addresses require separate observations.

An empty grid has at least one zero and all three components at most 65535.
Real work here requires `[X,1,1]` with X from 1 through the lesser of 65535
and the view capacity. The writer scans only the executed list prefix.
One tile whose origin is in bounds witnesses an actual store, including
the case where one clipped pixel receives exactly its prior value.

| Writer | Reader | Effect |
|---|---|---|
| Hit (1) | Work (5) | Initialize once, then forward both original grids in order. The reader needs no store hit. |
| Hit (1) | Empty (4) | Initialize and run the writer alone. |
| Empty (4) | Independently empty (4) | Neither shader runs. No initialization, transfer or write evidence. |
| Empty (4) | Work | Suppress the reader and fail. |
| Positive miss (3), malformed or denied (2), or absent GPU status | Any | Keep dependent work closed and fail. |
| Hit (1) | Malformed, denied or missing | Fail. Earlier GPU writes can already have occurred. |

[Ordered verification](src/metal/native/tiles/pair.rs) checks both reports
against the admitted records, including observed grids, addresses, status,
witness, initialization and forwarded counts. A closed launch alone proves
nothing. A missing completion or an inconsistent report fails verification
even if a command already ran. Pair diagnostics retain both measured grids,
statuses and argument addresses on success and ordered denial when the
reports are available. Only successful ordered checks
and physical feedback for the whole submission publish a pair notice.
The positive notice identifies the witness and initialization choice.
The empty notice grants no ownership. Accepted submissions still count
as conservative contacts. Unrelated compatibility warnings, including
color clears and R16 render loads, remain admission diagnostics even if a
later failure prevents history credit.

The utility adds one optional compute variant to
[`clear::prewarm_compute_variants`](src/metal/clear.rs). There is no new
runtime switch. A sealed library without this entry can still use the
older independent empty checker when available. Without either utility,
the overlap needs ordinary permission. A broken or incomplete dependency
cannot authorize work. Explicitly ordered commands retain their ordinary
grids and initialization.

## Focused reproduction

Use the [public HLSL and its DXC commands](../dxil-metal/tests/fixtures/tiled_gather.hlsl)
and the checked-in fixtures. Run on a Metal 4 device and inspect stderr,
including the deliberate denials. Require actual child runs and readbacks.
The neighboring color and R16 test also needs the classic temporal path
on an Apple9 device without Apple10 support. Check that both admission
messages appear on that host.

```sh
export CARGO_BUILD_JOBS=2
export MTL_DEBUG_LAYER=1 MTL_SHADER_VALIDATION=1
export MTL_SHADER_VALIDATION_ENABLE_ERROR_REPORTING=1
export MTL_SHADER_VALIDATION_REPORT_TO_STDERR=1 MTL_SHADER_VALIDATION_ABORT_ON_FAULT=1
cargo test --locked -p dxil-metal --target aarch64-apple-darwin --test tiled_gather -- --test-threads=1
cargo test --locked -p dxil-metal --target aarch64-apple-darwin --lib -- native_dxil::tiles::tests --test-threads=1
cargo test --locked -p d3d12-metal --target aarch64-apple-darwin --lib -- native::tiles::pair native::empty::tests native::registry::handoff::tests native::registry::activity::tests native::registry::invalidation::tests native::registry::placement::tests native::registry::resize::tests native::submission::depth --test-threads=1
cargo test --locked -p d3d12-metal --target aarch64-apple-darwin --test gpu_native_bindings -- handoff::tiles::pair::gather_pair_submission --exact --test-threads=1 --nocapture
cargo test --locked -p d3d12-metal --target aarch64-apple-darwin --test gpu_native_bindings -- handoff::tiles::tiled_image_submission --exact --test-threads=1 --nocapture
cargo test --locked -p d3d12-metal --target aarch64-apple-darwin --test gpu_native_bindings -- handoff::tiles::tiled_image_history --exact --test-threads=1 --nocapture
```

The fixture compares whole readbacks with explicit controls in both
directions, including equal rounded sizes. The
[denial cases](tests/gpu_native_bindings/handoff/pair/guards.rs) distinguish
two independent zeros from suppressed positive work. The
[shrink cases](tests/gpu_native_bindings/handoff/pair/returning.rs) check
the full reader tag, growth priority, absence of speculative permission
and quarantine of a new last-page alias after release. The tests repeat
in fresh loose and sealed cache-only children. Require zero shader compiles
and positive cache hits in each replay. This exercises shader libraries
and device execution. A device archive and application behavior each
need their own evidence.
