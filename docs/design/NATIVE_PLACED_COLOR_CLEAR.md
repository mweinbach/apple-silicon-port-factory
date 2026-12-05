# A whole color clear after sampling an overlapping placement

The strict native D3D12 path can order one narrowly defined switch between
two placed textures. Admission logs `compatibility placed color clear` for
each accepted switch that lacks the required D3D aliasing barrier. The
warning identifies the possible reader, clear, heap interval and owners.
There is no new setting or shader variant.

## Source contract

In the [advanced placed resource model](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/nf-d3d12-id3d12device-createplacedresource),
accesses to different owners of overlapping memory within one
`ExecuteCommandLists` require an intervening aliasing barrier. A transition
alone cannot grant that access. The missing barrier is a compatibility
case. The application still owes valid resource states, initialization and
cross-queue synchronization. The ordinary [placement checks](NATIVE_PLACED_RESOURCES.md)
continue to handle explicit barriers.

Opaque render targets with different dimensions have no guarantee of
[inherited contents](https://learn.microsoft.com/en-us/windows/win32/direct3d12/memory-aliasing-and-data-inheritance).
If previous aliasing already invalidated history, the sample can have an
unspecified value. We execute the original shader before overwriting the
storage. We never infer whether a lane sampled, choose a history value, or
copy bytes from one layout to the other.

A real [ClearRenderTargetView](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/nf-d3d12-id3d12graphicscommandlist-clearrendertargetview)
in render-target state can initialize the new image independently of the
old one. Its color comes from this call. Earlier use in a *different*
Execute does not affect this full clear. A speculative compute discard
still requires its own proof and freshness checks.

## What admission proves

* Both owners are live private DEFAULT placements with the same heap and
  starting byte. Each is a single-sample, single-mip,
  single-slice 2D `R11G11B10_FLOAT` texture with opaque layout and exactly
  the render-target and UAV flags. Their dimensions differ.
* On the same direct list, a successfully recorded direct native DXIL
  dispatch can sample an ordinary, whole, identity 2D SRV. The bindings
  have fixed singleton selections. Execute resolves the actual final
  descriptor writes and checks every operand. The old allocation must
  occur just once in that dispatch. Repeated dispatches can renew the proof.
* The clear has no [predication](https://learn.microsoft.com/en-us/windows/win32/direct3d12/predication)
  and no rectangles. All supplied components are finite and non-subnormal.
  The [original RTV](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/ns-d3d12-d3d12_render_target_view_desc)
  must be the default view or a matching 2D view of mip and plane zero.
  The runtime checks this before narrowing descriptor fields, then verifies
  the exact backing texture. Missing arguments defaulted by the COM bridge
  cannot qualify. Neither a discard nor a memoryless attachment supplies
  this initialization.
* Ordinary admission runs first. To resolve a conflict the clear must be
  the destination's first contact in this Execute. The possible read must
  still describe the last storage access to the entire ungranted interval.
  Disjoint work can intervene. A split, another storage access, an explicit
  alias request, an opaque group, a scaler boundary or another list cannot
  carry this evidence forward. The switch consumes it and grants no return
  access. A later conflict still rejects the entire batch before publication,
  including its provisional warning.

Admission compares the complete allocation ranges, including padding.
For equal sizes the new owner takes that interval. For a shrink the old
owner still occupies the suffix. Both image proofs expire on the entire old
interval. A later user of the suffix needs independent ordering against its
actual owner, and cannot assume the old data survived. For a grow the entire
extension must be empty in this Execute. Even a grant attached to another
owner there cannot combine with this decision. Neighbors outside both ranges
keep their ordinary history.

## Metal ordering

Descriptors can change after recording. When the immutable facts permit a
candidate, recording flushes pending work and ends the preceding encoder
with ordering across all stages. A separate render pass clears and stores
the original texture. A second ordering point precedes any consumer. Both
use Metal 4 [producer barriers](https://developer.apple.com/documentation/metal/synchronizing-passes-with-producer-barriers)
from all stages to all queue stages, with device and
[resource alias visibility](https://developer.apple.com/documentation/metal/mtl4visibilityoptions/resourcealias).
Encoding failure invalidates the recording. A disjoint final binding can
therefore pay for an extra pass without requiring a switch or warning.

Normal submission pins retain both allocations and the parent heap through
completion. Active reservations still participate in admission. These
same-queue barriers provide no ordering between independent queues.

## Reproduction

Run with a Metal 4 device, DXC on `PATH` and the offline Metal toolchain.
Check that all three GPU child processes ran, since the shared harness can
skip on hosts without a device.

```sh
export CARGO_BUILD_JOBS=2 MTL_DEBUG_LAYER=1 MTL_SHADER_VALIDATION=1
export MTL_SHADER_VALIDATION_ENABLE_ERROR_REPORTING=1
export MTL_SHADER_VALIDATION_ABORT_ON_FAULT=1 MTL_SHADER_VALIDATION_REPORT_TO_STDERR=1
cargo test --locked -p d3d12-metal --target aarch64-apple-darwin --lib -- \
  metal::native::registry:: --test-threads=1
cargo test --locked -p d3d12-metal --target aarch64-apple-darwin --test gpu_native_bindings -- \
  packed_filter::color_order::placed_color_clear --exact --test-threads=1 --nocapture
```

On M3 Ultra the native build and fresh loose and sealed cache-only processes
checked three old reads, a requested nonzero clear, every packed destination
pixel, padding, guards and warning counts. Both replays reported zero shader
conversions and a disk hit. Named and wildcard barriers gave the same bytes.
A separate zero clear waited behind a fence until both wrappers were retired.
Rejections cover malformed views, partial or predicated clears, shifted
spans, same-operation conflicts, intervening use, late descriptor changes,
wrong explicit endpoints, prior use in the batch and release before Execute.
The resize cases also check both directions at a nonzero offset, an occupied
extension, reuse of either suffix and a correctly ordered independent clear
after shrinking.

The additional mixed-policy control requires the reference converter.
Use private writable cache directories. The existing packed filtering
refusal must survive even an explicit barrier. A separate pair of ordinary
clears checks that the explicit path works there.

```sh
cache=$(mktemp -d)
PORT_SHADER_COMPILER=prefer-native PORT_SHADER_BACKEND=inprocess \
PORT_SHADER_CACHE="$cache/shaders" PORT_PSO_CACHE="$cache/psos" \
cargo test --locked -p d3d12-metal --target aarch64-apple-darwin --test gpu_native_bindings -- \
  packed_filter::color_order::guards::mixed_requires_barrier --ignored --exact --test-threads=1
```
