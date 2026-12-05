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

A recorded attachment, fixed placement use or named barrier captures the
actual registration while the resource is alive. Submission checks that it
is still live under the registry lock. Only after admission do queue leases
keep allocations, views, pool slots and parent heaps resident through the
timeline. An older lease cannot make a retired owner usable by a later list.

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

The GPU also needs ordering. At an alias batch the renderer flushes preceding
work, including deferred clears, and ends the pass with device visibility
across all queue stages. A barrier-only list participates even with empty
list elision. A trailing [Metal 4 producer barrier](https://developer.apple.com/documentation/metal/synchronizing-passes-with-producer-barriers)
orders potentially placed native work across separate Execute calls,
including when Metal commits are coalesced. Each Execute starts a new
history. Across queues the application must supply fence synchronization.

## Limits and checks

Applications still own valid resource states, initialization and cross-queue
dependencies. The check does not reconstruct arbitrary shader writes,
opaque reference-stage bindings or subresource contents. D3D only defines
inheritance for compatible layouts and states. An invalidated render target
or depth surface requires appropriate initialization such as a clear,
discard or full subresource copy. A discard alone promises no texel value.
A successful admission makes no assertion about unspecified contents.

The [authored draw and list tests](../../crates/d3d12-metal/tests/gpu_native_bindings/gather/placed.rs)
initialize each texture before reading it. They test late replacement,
direct and indirect draws, named and wildcard barriers, unrelated and
reversed barriers, retirement behind a fence, guarded readbacks, separate
Execute calls and cross-queue waits. The
[guest COM test](../../crates/win32-rt/tests/d3d12_native_errors/placed.rs)
also checks defined buffer inheritance with no intervening initialization
of the destination. Both harnesses run cache-only readers.

```sh
export CARGO_BUILD_JOBS=2 MTL_DEBUG_LAYER=1 MTL_SHADER_VALIDATION=1
export MTL_SHADER_VALIDATION_REPORT_TO_STDERR=1
cargo test --locked -p d3d12-metal --target aarch64-apple-darwin --test gpu_native_bindings -- --exact native_descriptor_submission --test-threads=1 --nocapture
cargo test --locked -p d3d12-metal --target aarch64-apple-darwin --test gpu_placed_resources -- --test-threads=1
PORT_SHADER_COMPILER=native PORT_REQUIRE_NATIVE_TESTS=1 cargo test --locked -p win32-rt --target aarch64-apple-darwin --test d3d12_native_errors -- --test-threads=1 --nocapture
```

Repeat the draw test with `MTL_SHADER_VALIDATION=0 PORT_EI_ICB=1` for the
ordinary indirect command buffer path. Keep API validation enabled.
