# GPU selection of raw buffer SRVs

A compute dispatch can read a few members of a large descriptor
table. The index can come from a previous dispatch, change between loop
iterations or differ by lane. Even a one-slot range can have a computed
index. A CPU scan of the selector buffer at submission cannot predict
which loads will execute.

## What can use the check

The [DXIL compiler](../dxil-metal/src/native_dxil/indexed.rs) can mark
one finite table interval. It checks every use of every marked handle.
Only ordinary 32-bit raw SRV loads qualify. Repeated selections of the
same interval share the directory. When several intervals qualify the
compiler prefers the widest one. Other operands retain their ordinary
admission, including other uses of the same physical slots. A dimensions
query on a selected handle would need its own checked lowering.

Each executed load checks the actual unsigned DXIL register against both
ends of the interval before looking up a descriptor. This includes wrap
below a nonzero base and a readable heap slot immediately beyond the range.
A branch that skips the load never evaluates the check. An out-of-range
descriptor selection has no useful portable result. The runtime stops it
before dereference.

Within an admitted view the original [DXIL byte offsets](https://github.com/microsoft/DirectXShaderCompiler/blob/main/docs/DXIL.rst)
and per-word extent checks still apply. A managed table also admits a
stride-four structured SRV for these specific loads when its address,
exact byte extent and identity mapping are proved. This is a runtime
extension. D3D distinguishes these [buffer view descriptions](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/ns-d3d12-d3d12_buffer_srv).
Other strides, typed data and component remaps cannot use it.

## What the queue retains

1. On each submission attempt the [queue](src/metal/native/indexed.rs)
   checks the bound heap generation and the entire physical interval. It
   admits ordinary operands first. The registry stays locked while it
   walks the final tracked writes in slot order, including staged copies.
2. A readable view needs matching bytes, SRV class, live publication,
   allocation generation, permitted resource flags and an exact in-bounds
   extent. The queue excludes even a partial overlap with an incompatible
   access, including an output. It distinguishes ordinary and atomic word
   reads using the same stage information as ordinary admission. Conflicting
   placed allocations still reject the submission. The queue pins every
   possible admitted owner through GPU completion.
3. Each group of 32 slots has a readable mask, an explicit null mask and
   an offset into packed address and length pairs. Only an explicitly
   written compatible null can read as zero without backing. A hole,
   damaged copy, failed write, stale view or excluded alias has neither bit.
   The directory costs 12 bytes per 32 slots plus 16 bytes per admitted
   non-null view, plus alignment. An empty directory reserves space for
   one view so its pointer stays inside the allocation. The queue can
   [reuse immutable pages](NATIVE_INDEXED_DRAW.md#reuse-during-submission)
   across operations in this attempt. It rebuilds them on retry.
   The guest heap and root arguments remain unchanged.

The application must still obey [descriptor and data lifetime rules](https://microsoft.github.io/DirectX-Specs/d3d/ResourceBinding.html).
An unmanaged table requires ordinary admission of every slot and still
gets a GPU bounds report. Only a tracked write proves the origin of a
null in a checked range. An ordinary reader of the same physical slot
still needs that evidence, even through a different root table or
[graphics stage](NATIVE_INDEXED_DRAW.md).

Each direct dispatch keeps two private status words per directory after
its argument records. For [indirect and predicated dispatch](NATIVE_INDEXED_TEXTURE.md#indirect-and-predicated-dispatch),
each expanded command has its own reports. The queue retains the
GPU-expanded dimensions to distinguish skipped work from a missing
report. A mixed entry also reports its checked texture selections.
Unmarked entries retain ordinary admission.

## Failed loads and wave participation

A dispatch records the first rejected logical register atomically.
The queue checks the report before the next guest fence. Synchronous timing
also checks it after Metal feedback. An absent or inconsistent report
fails. Earlier stores and independent work can survive a fault. Callers
must discard the failed result.

For independent lanes a bad selection stops the lane. Returning one lane
before a wave reduction could let its peers publish a partial result.
The [collective check](../dxil-metal/src/native_dxil/indexed_raw/vote.rs)
keeps bypassing lanes at each vote, including lanes that left a loop or
reached a source return. Only lanes in the original block evaluate the
selector, consume a view, execute source wave operations or copy phi
values. A rejected selection stops the wave before that load. The loop
continues while any member needs another iteration.

Nested loops qualify when each loop has one back edge and one exit edge
and the compiler also proves the masks on paths from exits to joins.
The inner loop finishes for the whole collective before the outer loop
can advance. For example, an outer wave sum can follow an inner loop
whose trip count varies by lane. The sum must include precisely the
lanes reaching it on that outer iteration.

Leader election compares the lane index with the first active lane's
broadcast index. This keeps `WaveIsFirstLane` and `WaveReadLaneFirst`
in agreement when lane zero has already returned. On an M3 Ultra,
using `simd_is_first()` for the election missed the leader's texture
read in the nested fixture.

For eligible shared storage the entire threadgroup votes instead. One
shared atomic word holds the result. Barriers separate reset, publication,
observation and reuse. The compiler requires room for the word, excludes
interlocked work and UAV reads on this path, and requires a proven loop
schedule. Source barriers, quad operations, competing private arguments
and unproved schedules retain ordinary admission. These checks do not
repair a race in the source shader.

## Replay and local checks

DXIL binding tag 10 and raw kind parameter 1 identify marked rows. The
reader checks the common interval and compute reflection. Legacy plans
cannot opt in by changing just their tag. No live addresses, slot masks
or decisions travel with the library. Rebuild native payloads under the
compiler fingerprint of the integrated sources. A portable shader hit
can still require a destination-local Metal pipeline build.

The [physical tests](tests/gpu_native_bindings/indexed_raw.rs) compare all
40 output words including guards. The GPU copies requests after admission.
The tests cover late edits, nulls and holes, stale generations, selected
and skipped output aliases, divergent loops, partial waves of active lanes,
an interlocked reduction, shared storage, queue ordering and failed batch
retry. The nested test expects the floating-point pixel
`[21872, 11, 1, 1]`. The first channel includes the two reductions and
the second is the texel broadcast by lane one. Binding that output as
the input texture must still fail admission. Fixture sources include
the DXC commands for the
[scalar](../dxil-metal/src/native_dxil/fixtures/indexed_raw.hlsl),
[collective](../dxil-metal/src/native_dxil/fixtures/indexed_wave.hlsl)
and [nested](../dxil-metal/src/native_dxil/fixtures/indexed_nested.hlsl)
inputs.

Run from the repository root with a Metal 4 device and both Apple SDKs.

```sh
export CARGO_BUILD_JOBS=2 MTL_DEBUG_LAYER=1 MTL_SHADER_VALIDATION=1
export MTL_SHADER_VALIDATION_ENABLE_ERROR_REPORTING=1
export MTL_SHADER_VALIDATION_REPORT_TO_STDERR=1 MTL_SHADER_VALIDATION_ABORT_ON_FAULT=1
tmp=$(mktemp -d)
export PORT_SHADER_CACHE="$tmp/shaders" PORT_PSO_CACHE="$tmp/psos"
export PORT_SHADER_CACHE_FALLBACK=0 PORT_PSO_MANIFEST=0 PORT_SHADER_MANIFEST=0
target=aarch64-apple-darwin
cargo test --locked --offline -p dxil-metal --lib --target "$target" -- \
  indexed_raw --include-ignored --test-threads=1
PORT_SHADER_COMPILER=native PORT_SHADER_BACKEND=inprocess METAL_IRCONVERTER_DYLIB="$tmp/absent" \
  cargo test --locked --offline -p d3d12-metal --target "$target" --test gpu_native_bindings -- \
  indexed_raw::physical --exact --ignored --test-threads=1 --nocapture
cargo test --locked --offline -p d3d12-metal --target "$target" --test gpu_native_bindings -- \
  native_descriptor_submission --exact --test-threads=1 --nocapture
```

Check the producer, loose cache player and sealed player logs. Both
players must execute the readbacks with zero conversions. For a reference
run use the physical command with `PORT_SHADER_COMPILER=msc` and a real
converter. Reference comparisons cover in-bounds reads. On an M3 Ultra
with MSC 4.0.1 a short volatile view returned three further words from
its backing. The native test independently requires zero for each word
outside that view. Verify saved archives separately with GPU shader
instrumentation disabled as described in the [shader kit](../../docs/SHADER_KIT.md).
