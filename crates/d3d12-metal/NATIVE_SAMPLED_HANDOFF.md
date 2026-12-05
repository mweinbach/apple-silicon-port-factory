# A full sampled overwrite after a possible indirect read

The strict native renderer logs a warning when it accepts this pattern.
The application may have omitted a legacy aliasing barrier inside one
`ExecuteCommandLists` call. The [D3D12 advanced placement rules](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/nf-d3d12-id3d12device-createplacedresource#remarks)
require ordering between actual conflicting accesses. A bound SRV alone
cannot tell us whether the first access ran. Separate Execute calls on one
queue provide an ordering boundary. Other queues still need synchronization.

The [heap initialization and invalidation rules](https://microsoft.github.io/DirectX-Specs/d3d/ResourceHeaps.html#metadata-initialization-and-resource-invalidation-for-placed-textures)
also matter. These differently sized opaque render targets cannot inherit
each other's values. Writing either one invalidates the entire other
image. The application still has the usual render target
initialization obligations. Proving full compute coverage does not turn a
dispatch into a D3D clear, copy or [discard](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/nf-d3d12-id3d12graphicscommandlist-discardresource).

## What makes initialization safe here

Call the old allocation A, the intermediate image B and the destination C.
An indirect operation may read A and may write B. Its GPU arguments can
specify zero work. Even a live thread can skip either access. A later direct
dispatch samples B and unconditionally writes every component of every
texel of C. B is independent storage. The exact values in B can depend on
the earlier operation, including on an unspecified read of A.

After all earlier uses, Metal orders the aliases, initializes the whole
of C to transparent black, orders again, then runs the original dispatch.
The [queue barriers](https://developer.apple.com/documentation/metal/mtl4commandencoder/barrier%28afterstages%3Abeforequeuestages%3Avisibilityoptions%3A%29)
cover all stages with device and [resource alias visibility](https://developer.apple.com/documentation/metal/mtl4visibilityoptions/resourcealias).
No operation can observe the extra store before the dispatch replaces it.
The dispatch cannot read C or any alias of C. For the same inputs and
defined shader execution, the result therefore cannot depend on the
initialization value. Writing C would invalidate A even if the indirect
operation did nothing.

The warnings identify the possible access, the physical overlap, the
independent earlier write, its order, the initialization and the missing
grant. They report admission. Only successful GPU feedback can confirm
the new write. This choice can affect visible results when the source lacks
ordering or reads invalidated data. No prior value is reconstructed or
promised. A rejected Execute publishes no handoff.

## Conditions checked before publication

* The [store analysis](../dxil-metal/src/native_dxil/overwrite.rs) checks
  both the imported and optimized shader and must agree with the native
  library's binding plan, including on cache hits. The final operation has one
  fixed-level sampled input at mip zero and one write-only 2D output. The
  store covers every return with a full mask at dispatch XY. The direct
  grid covers both dimensions from zero with exactly one Z invocation.
  Predication, conditional coverage, dynamic offsets and any private
  projection or gate that could suppress the store are ineligible.
* The ordinary descriptor, sampler, mip, simultaneous access and lifetime
  checks run on the final bindings. The [submission check](src/metal/native/registry/handoff/sample.rs)
  requires both whole-image tags to come from the same earlier plain
  indirect step in this list. B must still have that
  possible output tag when sampled. A must still have that possible input
  tag at the conflict. A changed generation, broken link, split range or
  intervening grant cannot supply this evidence.
* The only conflict is C, at its first use in this Execute. The renderer
  retains the exact images. A and C share a private default heap, base,
  format and RT plus UAV flags. Each is single-sampled, single-slice,
  single-mip and has unknown D3D layout. C either shrinks or grows, with
  at least one strictly changed dimension. Mixed directions are excluded.
  Both ranges are nonempty. Equal allocation byte counts are possible.
* The [history check](src/metal/native/registry/invalidation.rs) runs
  before publishing the whole submission. Both exact generations must have
  ordered enqueues on the same queue. We additionally require a tracked
  write on A. Its recording must have completed successfully, including
  all physical parts, required ordered reports and any required GPU witness.
  A binding, admission, CPU copy of indirect arguments or pending callback
  cannot supply that write.

| Earlier history | What the confirmed write establishes |
| --- | --- |
| Every earlier contact with C was enqueued before admission of the write on A | That write invalidated C. |
| The write was in the last submission touching A, enqueued before admission of the last fully tracked contact with C | A was written. C might still hold data, and A may itself have become invalid. |

These two orders cover the ordinary proof. Safety of the
extra initialization follows from the **current whole overwrite**. A
delayed confirmation for an older submission cannot satisfy the second
order. A full sampled store supplies feedback only to this proof. Neither
that extra evidence nor the second order broadens the [other direct](NATIVE_IMAGE_HANDOFF.md)
or [tiled](NATIVE_TILED_HANDOFF.md) cases.

### An independent clear when C shrinks

Sometimes the last contact with A comes after the last contact with C,
but the confirmed write on A is from an older submission. Neither row
above applies. In that case the renderer can check a third placement D.
It still requires a confirmed write on A from a distinct admission that
began before the last admission of C. Only D supplies evidence that C
was invalidated. D must have a completed whole clear admitted strictly
after **every** earlier enqueue of C on this queue.

The [live heap walk](src/metal/native/registry/invalidation/sibling.rs)
checks the same registration, continuity, contact and clear evidence as
the [independent tiled history check](NATIVE_TILED_HISTORY.md). For a full
sampled overwrite, D may cover A or fit inside C. The logical image
dimensions must differ in the corresponding direction, even if Metal
rounds the allocations to equal byte counts. All three images start at
the same heap offset. A write through a non-equivalent overlapping opaque
image invalidates the **whole** image under the
[D3D12 aliasing rules](https://microsoft.github.io/DirectX-Specs/d3d/ResourceHeaps.html).
This does not supply the missing alias barrier, define A's reads, or let
the smaller clear qualify a sparse writer.

The renderer retains D, protects its span along with A and B through
diagnosis, and names all three generations in the admission warning.
The full direct overwrite has no conditional tile report. Confirmation
of the new store still waits for successful completion. D gains no access
or grant. Any retirement, gap in tracking, competing use of D or stale
clear defeats this proof.

## Range checks in both directions

When C shrinks it occupies a prefix of A. Any unused suffix stays occupied
and loses its whole-image tag. Crossing back still requires ordering.

When C grows it covers all of A. The [growth checks](src/metal/native/registry/resize.rs)
cover the entire new allocation, including padding. They require intact
ordered histories and a fully tracked submission. No third owner may
have contacted this range in the prefix of this Execute. A prior interval
or grant in the extension blocks the replacement. Even on the same queue
an outstanding use there blocks it. A live object crossing the extension
must have the same base and an exact, idle registration with fresh or
fully tracked ordered history. It cannot supply the independent write on
A. The renderer rechecks this under the publication lock.

The reservation spans the larger of A and C, plus B. The renderer checks
earlier outstanding work and later competing submissions, including new
allocations over the same bytes. A wildcard alias barrier orders work on
its queue and still edits the grants in that Execute. It performs no
storage access of its own. Named endpoints and real accesses between
wildcards retain their ranges. Opaque work and missing
recordings remain exclusions. Protection lasts through physical completion
and ordered diagnosis. Failed protected execution poisons the queue and
keeps overlapping live heap ranges unavailable. Reading an error cannot
restore permission.

## Reproduce on a Metal 4 device

The [fixture](tests/fixtures/placed_sample.hlsl) includes its DXC commands.
The [readback test](tests/gpu_native_bindings/handoff/sample.rs) runs a
fresh native build and separate loose and sealed cache-only processes. It
checks every texel and transfer padding for both resize directions, compares
explicit initialization, and exercises a zero indirect grid as well as useful
indirect work. The larger images exercise both equal byte counts and a real
extension. In the second order the test keeps the indirect operation
empty so the expected bytes never depend on invalidated texels.
The [independent clear cases](tests/gpu_native_bindings/handoff/sample/sibling.rs)
check both allowed sizes, a stale clear followed by a real later clear on
the same recording's retry, missing reader evidence and broken histories.
Negative controls include short
coverage, predication, broken links, incomplete and failed feedback, stale
owners, racing queues, and an overlapping copy between wildcard barriers.
The injected fractional LOD failures must be diagnosed. Check the output
for all three child runs and zero compiles on both replays. A host without
Metal 4 skips this readback test.

```sh
export CARGO_BUILD_JOBS=2 MTL_DEBUG_LAYER=1 MTL_SHADER_VALIDATION=1
export MTL_SHADER_VALIDATION_ENABLE_ERROR_REPORTING=1
export MTL_SHADER_VALIDATION_REPORT_TO_STDERR=1 MTL_SHADER_VALIDATION_ABORT_ON_FAULT=1
cargo test --locked -p d3d12-metal --target aarch64-apple-darwin --lib -- \
  metal::native::registry::invalidation --test-threads=1
cargo test --locked -p d3d12-metal --target aarch64-apple-darwin \
  --test gpu_native_bindings -- handoff::sampled_image_submission --test-threads=1 --nocapture
```
