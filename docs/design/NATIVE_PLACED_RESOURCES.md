# Placed resources in native D3D12 submissions

A live texture can have a dormant neighbor at the same offset. Creation,
descriptor publication and CPU lifetime alone do not say which object the
GPU uses. Native submission checks the actual command order and the final
reachable views, including every possible slot of an indexed access.

## Storage and identity

The backend allocates both buffers and textures at explicit offsets in a
[Metal placement heap](https://developer.apple.com/documentation/metal/mtlheaptype/placement).
Overlapping allocations share storage. The implementation keeps the original
Metal objects and issues the original clears, copies and shader work. It never
copies or clears contents merely because ownership changes.

For each heap, compare the entire placement against its neighbors. Include
the device's size requirement, the allocation's reported size, and D3D
alignment padding. A short buffer can invalidate a 4 KiB texture elsewhere
in its 64 KiB allocation. Opaque texture views cannot establish disjoint
physical subranges of two placements. See Microsoft's
[memory aliasing and data inheritance rules](https://learn.microsoft.com/en-us/windows/win32/direct3d12/memory-aliasing-and-data-inheritance).

The optimizer's overlap bit stays conservative after retirement. Native
draws and dispatches with complete operands can use finer evidence. In one
operation, two different reachable objects must occupy disjoint placements,
even for two reads. Repeated uses of one object still undergo the ordinary
view, access and subresource checks. This includes the effective framebuffer,
required vertex and index buffers, indirect argument and count ranges,
predication and all linked native stages. Shader tables and acceleration
structures can reach additional objects and retain conservative checks.

Binding a depth/stencil view can constrain the framebuffer even when
[depth and stencil state](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/ns-d3d12-d3d12_depth_stencil_desc)
makes both planes irrelevant. A native pipeline that declares the format,
always passes depth, disables depth writes and bounds, and disables both
stencil faces can draw without accessing the placed depth/stencil bytes.
The Metal pipeline still requires a matching attachment. Use a
[memoryless texture](https://developer.apple.com/documentation/metal/mtlstoragemode/memoryless)
of the selected mip size, format, sample count and layer count. Neither
plane loads or stores. Keep the exact D3D registration alive and split
passes when the pipeline starts using the real planes. Explicit clears
still operate on the original texture, even if recorded before a draw
that uses a memoryless attachment. An ordinary transition in this case
does not transfer ownership or imply data inheritance between objects.

Admission checks the original
[typed DSV](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/ns-d3d12-d3d12_depth_stencil_view_desc)
before using this path. A clamped array range, a narrowed mip index or
a format from a different DXGI family cannot establish a match. The
bound DSV participates in same-draw conflicts even when its bytes are
unused. If the shader samples that same resource through a compatible
read-only binding, the sample counts as an actual heap access and must
be ordered against earlier aliases. A deferred indirect batch uses the
pipeline captured for the batch even if the current binding has changed.

A recorded attachment, fixed placement use or named barrier captures the
actual registration while the resource is alive. Submission checks that it
is still live under the registry lock. Only after admission do queue leases
keep allocations, views, pool slots and parent heaps resident through the
timeline. An older lease cannot make a retired owner usable by a later list.

An address-only root, vertex, index, predicate or indirect binding records
the allocation generation. Submission must find the same unique live buffer.
An equal GPU address can belong to a replacement. A predecessor lookup can
also hide an enclosing allocation, so the registry checks for overlapping
addresses on both sides of a potentially aliased buffer. An ambiguous raw
address fails even if an alias barrier has ordered the GPU work.

For [indirect commands](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/nf-d3d12-id3d12graphicscommandlist-executeindirect)
and [predication](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/nf-d3d12-id3d12graphicscommandlist-setpredication),
the guest bridge and trace reader know the exact argument, count and
predicate buffers. They use `IndirectBuffer::new`, `execute_indirect_buffers`
and `set_predication_buffer` to carry that identity through deferred encoding.
Offsets, alignment and extents must fit those buffers. Each named owner
must survive until submission, including when another live buffer has the
same address.

A volatile table can still change after Close and undergoes the normal
final slot and view checks. A tracked SRV or UAV write identifies the exact
resource even if two live Metal buffers have identical GPU addresses.
A tracked copy preserves that identity. Check the descriptor bytes,
class, publication generation and
access type, then look up that owner at its own registered base. Check the
entire extent against that allocation and its flags. For a
[structured UAV counter](https://learn.microsoft.com/en-us/windows/win32/direct3d12/uav-counters),
do this independently for the data and the counter word. Both participate
in placement checks, including the case where they belong to the same
resource. A raw overwrite loses the write history. Final guest release
removes the owner from address lookup even if deferred destruction or
earlier queue work keeps its Metal allocation alive.

## Ordered reuse

The [advanced D3D model](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/nf-d3d12-id3d12device-createplacedresource)
allows first use without an explicit activation. Within one
`ExecuteCommandLists`, switching between distinct uses of overlapping bytes
requires an intervening [aliasing barrier](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/ns-d3d12-d3d12_resource_aliasing_barrier).
Submission walks all lists in array order. It includes fixed placement uses
such as clears, copies, discards, resolves and upscales, even in lists without
a shader. A barrier can name either endpoint, both or neither. A named
handoff applies only where the two placements intersect. A real access
consumes earlier permissions for the bytes it uses. A rejected submission
discards the entire history before any command buffer is committed.

UAV barriers, state transitions and internal renderer dependencies cannot
authorize an alias switch. The original state and split barrier handling
remains in effect. The COM bridge and trace reader preserve both alias
endpoints. Rust callers can use `aliasing_barrier(before, after)` or supply
the ordered pairs for a mixed `barrier_list_scoped` batch. The public
`barrier()` and plain `Barrier::Full` represent the two-null case.
When the guest records asynchronously, a list containing only placed
copies, clears or alias barriers also waits for admission at Execute.
The GPU can still be running when Execute returns.

The GPU also needs ordering. At an alias batch the renderer flushes preceding
work, including deferred clears, and ends the pass with device visibility
across all queue stages. A barrier-only list participates even with empty
list elision. A trailing [Metal 4 producer barrier](https://developer.apple.com/documentation/metal/synchronizing-passes-with-producer-barriers)
orders potentially placed native work across separate Execute calls,
including when Metal commits are coalesced. Each Execute starts a new
history. Across queues the application must supply fence synchronization.

### Missing barriers during a resize

The explicit barrier rules above apply to portable code. Strict native
playback also recognizes a few cases where a program omitted the barrier
between differently sized opaque images. The renderer checks the final
owners and operations, orders the Metal accesses and reports each such
decision when it accepts the submission. An ordinary state transition
still grants no alias permission.

* A requested full color clear supplies all the new texels. The renderer
  can order it after a qualified read of the overlapping image.
* The [compute checks](../../crates/d3d12-metal/NATIVE_IMAGE_HANDOFF.md)
  distinguish full overwrites from partial stores. A discard can leave
  visible holes. The warning identifies the initialization choice.
* A [deferred depth clear](NATIVE_DEPTH_COPY_REUSE.md) lets the last
  stencil reader finish on its original texture. The renderer must
  account for every intervening operation before reusing the bytes.

None of these paths permits simultaneous use of overlapping owners or
establishes portable data inheritance. See the
[resize experiments](SHADER_KIT_COVERAGE.md#what-happens-when-the-resolution-changes)
for readbacks and limitations.

## Limits and checks

Applications still own valid resource states, initialization and cross-queue
dependencies. The check does not reconstruct arbitrary shader writes,
opaque reference-stage bindings or subresource contents. D3D only defines
inheritance for compatible layouts and states. An invalidated render target
or depth surface requires appropriate initialization such as a clear,
discard or full subresource copy. A discard alone promises no texel value.
A successful admission makes no assertion about unspecified contents.

The [authored draw and list tests](../../crates/d3d12-metal/tests/gpu_native_bindings/gather/placed.rs)
fully clear each new placed render target. A separate test writes two rows
through one texture and reads them through another. Both have the same
description, offset, creation method and clear value, and both are in COMMON
at the handoff. For this opaque layout the test requires inherited pixels
only with `D3D12_HEAP_FLAG_SHARED`. Without it the test reports the observed
values and checks the untouched row padding. This exercises local placement.
It does not test interprocess sharing. These tests cover late replacement,
direct and indirect draws, named and wildcard barriers, unrelated and
reversed barriers, retirement behind a fence, guarded readbacks, separate
Execute calls and cross-queue waits. The
[fixed root test](../../crates/d3d12-metal/tests/gpu_native_bindings/batches/placed.rs)
checks replacement, nested placements and retirement with a guarded
compute readback. The
[depth/stencil test](../../crates/d3d12-metal/tests/gpu_native_bindings/placed_stencil.rs)
reads an initialized stencil plane following direct and indirect color
draws with an unused overlapping DSV. Enabling depth or adding an explicit
clear must reject that unordered combination. A separate positive case
uses an aliasing barrier and clears both new planes. Other cases switch
stencil writes on and off without rebinding the DSV and verify the explicit
clear outside a scissor. In addition to the compute read, the
[packed plane tests](../../crates/d3d12-metal/tests/gpu_native_bindings/placed_stencil/planes.rs)
read depth and stencil in graphics passes. Both planes share an owner.
See the [attachment and store requirements](../../crates/d3d12-metal/NATIVE_PACKED_DEPTH.md).
A separate D32 fragment load reads a read-only depth view after a late slot repair.
The [attachment shape cases](../../crates/d3d12-metal/tests/gpu_native_bindings/placed_stencil/shape.rs)
check a D16 array view starting at mip one and slice one, and a four-sample
D32 pass with a color resolve. The
[shader source](../../crates/d3d12-metal/tests/fixtures/placed_stencil.hlsl)
includes the DXC commands for reproducing all three inputs. The
[structured view](../../crates/d3d12-metal/tests/gpu_native_bindings/placed_views.rs)
and [counter](../../crates/d3d12-metal/tests/gpu_native_bindings/placed_counter.rs)
cases switch between live aliases and repair a staged descriptor after
Close. The counter test checks the exact count, padding and set of values.
The source issues two separate [atomic operations](https://learn.microsoft.com/en-us/windows/win32/direct3dhlsl/interlockedadd),
so it leaves the order of returned values open. The
[guest COM test](../../crates/win32-rt/tests/d3d12_native_errors/placed.rs)
also checks defined buffer inheritance with no intervening initialization
of the destination, final Release while the Metal allocation survives,
and a predicated indirect dispatch with an overlapping dormant buffer.
Substituting that neighbor in any one role must reject the entire batch.
Both harnesses run cache-only readers.

```sh
export CARGO_BUILD_JOBS=2 CARGO_TARGET_DIR="$PWD/target"
export PORT_REQUIRE_NATIVE_TESTS=1 PORT_SHADER_CACHE="$PWD/out/placed/shaders"
export PORT_PSO_CACHE="$PWD/out/placed/psos" PORT_SHADER_CACHE_FALLBACK=0
export PORT_PSO_MANIFEST=0 PORT_PSO_MANIFEST_FALLBACK=0
export PORT_SHADER_MANIFEST=0 PORT_SHADER_MANIFEST_FALLBACK=0
export MTL_DEBUG_LAYER=1 MTL_SHADER_VALIDATION=1
export MTL_SHADER_VALIDATION_ENABLE_ERROR_REPORTING=1 MTL_SHADER_VALIDATION_ABORT_ON_FAULT=1
export MTL_SHADER_VALIDATION_REPORT_TO_STDERR=1
cargo test --locked -p d3d12-metal --target aarch64-apple-darwin --lib -- metal::native:: metal::cmdlist::tests::overlap_hk:: metal::resource::tests::placed --test-threads=1
PORT_EI_ICB=1 PORT_ASYNC_COMMIT=1 AW2_SUBMIT_COALESCE=1 PORT_EMPTY_ENC_ELIDE=1 cargo test --locked -p d3d12-metal --target aarch64-apple-darwin --test gpu_native_bindings -- --exact native_descriptor_submission --test-threads=1 --nocapture
cargo test --locked -p d3d12-metal --target aarch64-apple-darwin --test gpu_placed_resources -- --test-threads=1
PORT_SHADER_COMPILER=native cargo test --locked -p win32-rt --target aarch64-apple-darwin --test d3d12_native_errors -- --test-threads=1 --nocapture
PORT_SHADER_COMPILER=native cargo test --locked -p win32-rt --target aarch64-apple-darwin --lib -- --exact d3d12::resource::tests::placed_texture_residency_and_deferred_com_release_on_gpu --test-threads=1
PORT_SHADER_COMPILER=native MTL_SHADER_VALIDATION=0 PORT_EI_ICB=1 cargo test --locked -p d3d12-metal --target aarch64-apple-darwin --test gpu_native_graphics -- --exact linked_graphics_control --test-threads=1 --nocapture
cargo check --locked -p d3d12-replay --target aarch64-apple-darwin
cargo test --locked -p d3d12-replay --lib --target aarch64-apple-darwin -- metal_backend_barrier_chains_and_golden metal_backend_indirect_ indirect_va_offsets_tracks_all_address_bearing_arguments predication_clear_state_stencil_and_clear_rects_validation --test-threads=1 --nocapture
```

Repeat the binding and guest COM tests with `MTL_SHADER_VALIDATION=0 PORT_EI_ICB=1` for the
ordinary indirect command buffer path. Keep API validation enabled. On an
M3 Ultra, the same live placements shared GPU addresses in this mode and
had distinct addresses with shader validation enabled. Each test reports
which address layout it observed.

For deferred expansion, repeat the binding test with
`MTL_SHADER_VALIDATION=0 PORT_EI_ICB=1 PORT_ICB_PREPASS_COMPUTE=1 PORT_ENC_STATS=1`.
Check the reported number of compute prepasses while recording the inactive
DSV. Repeat the guest COM test with the parent compiler selector unset
to include mixed producers on a host with the reference converter.
