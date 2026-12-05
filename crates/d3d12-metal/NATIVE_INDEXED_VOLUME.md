# Checked compute reads from a direct resource heap

A compute shader can load a descriptor index from a constant buffer inside
a conditional loop. Even if the loop runs at most three times, the
loaded DWORD can name any slot. Under
[Shader Model 6.6 dynamic resources](https://microsoft.github.io/DirectX-Specs/d3d/HLSL_SM_6_6_DynamicResources.html)
the index is absolute and the descriptor and data are volatile. Earlier
GPU work can change the selector. The compiler keeps `count = None` and
the original SSA value. The queue proves which slots are safe to read.
The GPU checks membership at each executed operation.

## Which shaders qualify

The [compiler](../dxil-metal/src/native_dxil/indexed/heap.rs) recognizes
dynamic, directly indexed float `Texture3D` SRVs in native DXIL compute.
Every consumer of each marked handle must use a checked `Load`,
`GetDimensions`, `SampleLevel` or `SampleGrad`. Sampling requires verified
sampler links. The [existing participation checks](../dxil-metal/src/native_dxil/indexed.rs)
must allow the fault exit or prove a converged vote. The contract excludes
UAV reads, atomics, counters, conflicting private argument layouts and
other unproved dependencies. Ordinary outputs can include typed buffers.
Other bindings retain their ordinary checks and application obligations.

The source must satisfy D3D's indexing, synchronization and resource
lifetime rules. A varying index without the required nonuniform annotation
can have undefined results. Tests that vary by lane use
`NonUniformResourceIndex`. The guard preserves the actual selector. Results
that the source leaves unspecified remain so.

[Binding tag 20](../dxil-metal/src/wire/bindings.rs) sits inside the optional
sampler wrapper. It requires native compute, guarded heap location 6 and
matching membership and access bits. At PSO creation the host reconstructs the
optimized consumers from the recipe, including on cache hits. Binding
checks shader, PSO, root and threadgroup identity. Rebuild libraries to
get the guard. An older unmarked unbounded row still fails ordinary
admission. [Finite indexed tables](NATIVE_INDEXED_TEXTURE.md) keep their
own mapping and encoding. [Dispatch snapshot replay](src/metal/dispatch_snapshot/execute/native/coverage.rs)
still requires finite coverage. This path serves live submissions and
replay of compiled shader libraries with live bindings.

## Submission and GPU access

1. Recording checks the direct root flag and captures the exact bound heap.
   Under the registry lock each submission attempt pins that generation and
   obtains its nonzero slot count. Only a managed resource heap qualifies.
   This count determines the directory size. Each slot needs separate
   permission.
2. The [registry](src/metal/native/registry/resource_heap.rs) filters the
   sparse write log by publication kind before comparing destination bytes.
   A live candidate needs all 24 bytes, provenance through copies, a current
   owner, a readable compatible 3D view, supported format, mip range and
   mapping, representable LOD and visibility in the recording's view pool.
   Holes and unrelated descriptors need no payload reads for this lookup.
   Ordinary readers inside the heap still need provenance and validation.
3. A [compatible explicit null](https://microsoft.github.io/DirectX-Specs/d3d/ResourceBinding.html#null-descriptors)
   needs its own tracked SRV description. Equal zero bytes alone prove
   nothing. This path accepts identity mapping, a supported single-plane
   format, zero minimum LOD clamp and possible
   [3D mip fields](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/ns-d3d12-d3d12_tex3d_srv).
   The [2048 axis limit](https://github.com/microsoft/DirectX-Headers/blob/main/include/directx/d3d12.h)
   allows at most twelve levels. The 3D union arm places the clamp
   immediately after the level count. [Null SRVs](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/nf-d3d12-id3d12device-createshaderresourceview)
   preserve unbound reads. For these operations that includes zero sample
   components, dimensions and total mip count under the
   [functional specification, sections 7.18.17 and 22.4.14](https://microsoft.github.io/DirectX-Specs/d3d/archive/D3D11_3_FunctionalSpec.htm).
4. The [directory builder](src/metal/native/indexed/cache.rs) intersects
   the final sampler requirements of all checked consumers. This can
   exclude a candidate even when one individual use would work. Shared
   views cannot borrow missing half-filter metadata. Overlap with an
   incompatible ordinary access also excludes a candidate. A volume mip
   covers its full depth. All selectable owners and their residency stay
   pinned through completion under the
   [Metal 4 lifetime rules](https://developer.apple.com/documentation/metal/understanding-the-metal-4-core-api).
   Invalid ordinary bindings or a stale bound heap can reject submission
   before any branch runs. Retry checks current writes and ordering again.
5. Metal buffer 2 starts with a mandatory private dispatch record pointing
   at the admitted root, directory, packed views and report. Each group of
   32 slots uses a 12-byte page with live and null masks and a first packed index.
   The shader bounds the unsigned selector before addressing pages, using
   page zero for an out-of-range probe. For a missing or null slot it chooses
   packed index zero **before** computing the address. Packed record zero
   always exists. Only a proven null may use it for a resource operation.
   A live slot uses its mask rank and the original view bytes. An
   untaken branch performs no lookup. Guest descriptors stay intact.

## Overlapping placements

[D3D12 placed resources](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/nf-d3d12-id3d12device-createplacedresource)
can reserve the same memory. The advanced model requires ordering between
different owners using the same bytes within one `ExecuteCommandLists` call.
The [placement check](src/metal/native/registry/placement/volume.rs) uses
the full Metal allocation on its parent heap, including padding. Two
different mip numbers on different owners cannot prove disjointness.

The host checks ordinary operands first. For this direct heap only, it
then removes possible reads conflicting with mandatory placements or
lacking permission from earlier operations and aliasing barriers. This
pass reads the current state without consuming any grant. Among the
remaining candidates, overlapping distinct owners all lose permission.
Sorting by heap and start groups connected overlaps, including nested
spans, in O(n log n) time for n placed views. Several views of the same
owner may coexist. Adjacent spans and different heaps stay independent.

For example, if A and B overlap and both are otherwise eligible, selecting
either faults. A branch that uses neither can proceed. If an ordinary
operand already needs A, B is excluded before the peer check. A compatible
read of A can still work. Descriptor order gives neither owner priority.

The host pins only the surviving candidates and includes them in
ordered activity and depth invalidation. A possible read counts even if
the GPU later skips its branch. This can still prevent a later mandatory
use without a barrier. Every direct operation repeats the placement
checks, including when the ordinary texture writes match. Reusing packed
pages requires identical per-view outcomes and the same heap, interval,
visibility, access and sampler policies in one submission. Reuse also
replays the placement checks required by intervening grants or changes
to depth history. A denied slot has no readable entry and cannot consume
a grant. This proof infers no ownership transfer or inherited contents.

## Completion and failure

The [GPU report](src/metal/native/indexed.rs) accumulates started (1),
failed (2), live selection (4) and explicit null selection (8). A selected
hole, excluded view or out-of-range index records failure before the
resource operation and stops the lane or participating group. The first
lane to set failure supplies its exact absolute slot, including zero or
`UINT_MAX`. Which lane wins can vary. Valid selections and earlier writes
can survive a later fault. Discard the failed dispatch's results.

Ordered completion checks the report before a dependent guest fence.
A started report with no other bits distinguishes an untaken operation.
Success bits identify categories across the dispatch, without a count or
individual successful index. [Indirect and predicated work](src/metal/native/indexed/indirect.rs)
uses separate reports and the actual GPU-expanded dimensions. Only
commands with a proven empty grid accept a zero report. Missing or
inconsistent reports fail.

## Reproduce

The [authored HLSL](../dxil-metal/src/native_dxil/fixtures/indexed_volume.hlsl)
includes both fixture build commands. On a Metal 4 Mac with both SDKs,
run the following from the workspace root. The separate mixed-policy
control also needs the reference library for namespace discovery.

```sh
export CARGO_BUILD_JOBS=2 MTL_DEBUG_LAYER=1 MTL_SHADER_VALIDATION=1
export MTL_SHADER_VALIDATION_ENABLE_ERROR_REPORTING=1
export MTL_SHADER_VALIDATION_REPORT_TO_STDERR=1 MTL_SHADER_VALIDATION_ABORT_ON_FAULT=1
scratch=$(mktemp -d)
export PORT_SHADER_CACHE="$scratch/shaders" PORT_PSO_CACHE="$scratch/pso"
export PORT_SHADER_CACHE_FALLBACK=0 PORT_PSO_MANIFEST=0 PORT_SHADER_MANIFEST=0
export PORT_PSO_MANIFEST_FALLBACK=0 PORT_SHADER_MANIFEST_FALLBACK=0
cargo test --locked -p dxil-metal --lib --target aarch64-apple-darwin -- \
  native_dxil::tests::indexed_texture native_dxil::tests::indexed_raw wire::bindings \
  --include-ignored --test-threads=1
cargo test --locked -p d3d12-metal --lib --target aarch64-apple-darwin -- \
  metal::native::registry::placement metal::native::registry::activity \
  metal::native::indexed metal::native::packed_filter --test-threads=1
cargo test --locked -p d3d12-metal --target aarch64-apple-darwin --test gpu_native_bindings -- \
  indexed_volume::final_heap_and_cache --exact --nocapture --test-threads=1
PORT_SHADER_COMPILER=prefer-native PORT_SHADER_BACKEND=inprocess \
  cargo test --locked -p d3d12-metal --target aarch64-apple-darwin --test gpu_native_bindings -- \
  indexed_volume::controls::shared_filter --ignored --exact --nocapture --test-threads=1
```

Both fixtures built offline for macOS 27 and iOS 26 with and without
frontend optimization. On an M3 Ultra the [physical test](tests/gpu_native_bindings/indexed_volume.rs)
checked exact readbacks after late selector copies, descriptor replacement,
repeated and divergent selection, swizzled filtering, dimensions and loads.
[Controls](tests/gpu_native_bindings/indexed_volume/controls.rs) covered
stale, malformed and missing slots, ordinary failures, prior GPU writes,
alias barriers, pool visibility, lifetime, indirect suppression and fault
ordering. [Placement tests](tests/gpu_native_bindings/indexed_volume/placement.rs)
reversed slot order, changed ownership between uses of the same heap and
checked whether a later operand could still use a grant.

The fresh strict native process built two shaders. Separate loose and
sealed cache-only processes each hit both, compiled none and rejected an
absent recipe. Check the child counts and validator diagnostics because
the harness can skip on a host without Metal 4. The mixed-policy test
verified the native producer, point sampling, refusal of an unproved
linear read, explicit null and cache-only replay. The physical results
cover these macOS fixtures. iOS execution, application branch coverage
and other shader backends require separate evidence.
