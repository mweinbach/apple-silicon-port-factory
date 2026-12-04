# DXIL unordered access views

[Rasterizer-ordered views](../../../../../docs/design/NATIVE_RASTER_ORDER.md)
use a separate fragment contract for ordering accesses across overlapping
primitives. That path currently declines combinations with atomics, counters
or global coherence.

## Extension slots

The [NVAPI shader extension protocol](https://github.com/NVIDIA/nvapi/blob/main/nvHLSLExtnsInternal.h)
uses a structured UAV with 256-byte elements. A driver can interpret
counter increments as command arguments and results. A DXIL request has
no record of which slot the application registered. Names can be stripped.
The importer therefore declines counter UAVs of that stride, including
ordinary buffers whose layout is ambiguous. Supporting them requires
extension registration provenance or an independent proof of ordinary use.

In a read-only Tier 1 capture, 74 inline ray requests (72 distinct shaders)
used this protocol. DXC disassembly showed candidate cluster queries in
all 72 and committed cluster queries in 64. The [vendor opcode table](https://github.com/NVIDIA/nvapi/blob/main/nvShaderExtnEnums.h)
defines these as 94 and 95. Neither allocating tickets nor returning a
constant establishes a valid cluster ID for the active acceleration structure.

## Structured counters

Compute supports ordinary append, consume, increment and decrement on
structured UAV slots. The compiler cross-checks the declaration, PSV
counter kind, stride, and the SM 6.6 annotation on each update. DXC can omit
the counter bit on a separate data-only handle for the same declaration.
A root GPU address cannot carry a counter. A direct heap selection keeps
its lane's index and the usual requirement to validate every possible slot.

Opcode 70 updates the existing descriptor's R32Uint buffer texture at the
encoded element bias. A fetch-add returns the previous unsigned ticket.
A fetch-sub returns the previous ticket minus one. Both wrap modulo 2^32.
The update stays effectful when the result is unused. No operation allocates,
resets, clamps, or implicitly publishes the data associated with a ticket.
The application initializes the counter and supplies appropriate barriers.

The counter word and the data use independent paths. A counter update
sets the read and write requirements even if the shader discards its
result. `ResourceAccess::atomic` describes interlocked operations on
the data. The `counter` bit always requires the atomic counter texture,
including when `atomic` is clear. A plain append can therefore store
ordinary words. If the same shader also performs a data interlocked
operation, possible aliases of that data still use atomic words.
Older cached counter kernels set both bits and retain their original
atomic data requirements when decoded.

A standalone caller must capture the actual atomic view with
`CounterView::from_metal` and validate the final slot with
`ResourceAccess::check_counter_descriptor`. The returned GPU address
identifies the four-byte word for alias checks. This copyable proof does
not retain the allocation. The ordinary byte-only descriptor check refuses
counter bindings, including nulls.

D3D records creation facts in native-capable processes. At submission it
matches the exact slot, stride, original span and counter address, rejects
stale or ambiguous views and pins both owners through completion. Two
different slots must not share a counter word in a dispatch. No shader
data view may cover a counter word. A disjoint word in the same allocation
is valid. The existing element bias supports subaligned internal views.
Applications creating D3D12 views must still follow the
[4096-byte placement rule for CreateUnorderedAccessView](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/nf-d3d12-id3d12device-createunorderedaccessview).
Counter hazards cover buffer and texture access. Reference-only processes
keep their existing descriptor path.

The native DXIL binding wire format uses tag 5 for these properties.
Each record extends tag 4 with a byte whose low two bits encode
`counter` and `globally_coherent`, respectively. Both default to false
when reading older entries. Tag 6 retains that byte when an inline root
selector is present. Ordinary records retain tag 4. Compiler selection
and fallback policies are unchanged.

## Visibility and ordering

Compute accepts device-coherent raw and structured words and ordinary
2D and 2D-array UAV texels. The original handle property survives the
root address, table or heap lookup. The emitted Metal uses
`coherent(device)` through each buffer pointer and atomic cast, relaxed
word operations, and `memory_coherence_device` on read/write textures.
Submission checks each live view and rejects overlapping coherent and
ordinary access paths. Coherent texture writes retain the same-thread
texture fence. Cross-thread visibility requires separate synchronization.
See [Metal sections 4.8, 6.10, 6.13 and 6.16](https://developer.apple.com/metal/Metal-Shading-Language-Specification.pdf).

Execution synchronization is always local to a threadgroup. The memory
scope comes from the [DXIL barrier flags](https://microsoft.github.io/DirectX-Specs/d3d/WorkGraphs.html).
A device UAV fence orders device and texture memory. For a device fence
with group synchronization in a shader using these views, explicit
device fences bracket the group rendezvous. Group scope stays local even
on globally coherent storage. No operation waits for all groups to arrive.

[Interlocked operations](https://learn.microsoft.com/en-us/windows/win32/direct3dhlsl/interlockedadd)
do not supply a publication fence. When coherent data and UAV interlocked
operations coexist, admission tracks pending stores and subsequent reads
across branches and loop backedges. If the shader stores coherent data,
every path to a signaling update needs a device UAV fence. A later store
requires another fence. A path from an update to a coherent read needs a
device UAV fence too. A handle-only fence cannot establish this whole-UAV
condition. The check is conservative and can decline independent accesses.
It does not prove race freedom, forward progress or the application's
dispatch protocol. Coherent counters, coherent texture interlocked access
and mixed coherent data with noncoherent interlocked updates remain declined.

## Capture findings

Two read-only portable sets contained 573 and 514 distinct DXIL compute
inputs. DXC disassembly showed no rasterizer-ordered compute views.
The second set had 19 ordinary structured counter shaders. Both translation
modes accepted 17 and the optimized results linked as Metal pipelines.
Two require gather offsets outside the current Metal lowering. For one
accepted shader, the original DXIL and root signature ran on an M3 Ultra
with constructed inputs. Each native mode and the reference producer
appended the expected 128 words, with exact counts and untouched guards.
Linking the other shaders provides no evidence about their live bindings.

Separating data and counter operations changed four atomic load sites
and 41 atomic store sites to ordinary accesses across those 17 optimized
kernels. All 33 counter updates remained. To reproduce the source counts,
use the same manifest and sum occurrences of `pf_atomic_load(p,`,
`pf_atomic_store(p,` and `slot.counter.atomic_fetch_` in the accepted
counter translations' `msl` before and after the change. These are static
call sites. Runtime frequency and elapsed time were not measured.

The first set had four coherent kernels and the second had one. They
communicate through an interlocked update and use only legacy barrier
mode 9, which synchronizes group-shared memory and group execution. All
five remain declined. Four fail the publication check and one encounters
unsupported storage earlier. The inline ray extension counts above are
from a separate Tier 1 manifest. Recheck them with
`PORT_RAY_QUERY_MANIFEST` pointing to its directory and the ignored
`native_rayquery_manifest` integration test. In DXC disassembly inspect
the structured UAV stride, the opcode stores and the uses of
`bufferUpdateCounter` results before interpreting an increment as a ticket.

## Verification

Use a private shader and PSO cache. Run hardware tests serially with
`MTL_DEBUG_LAYER=1`. The DXC commands in `../fixtures/counters.hlsl` rebuild
the counter inputs. See `../fixtures/coherence.hlsl` for the publication,
group exchange and negative examples.

```sh
cargo test -p dxil-metal --lib native_dxil::tests::uav -- --test-threads=1
cargo test -p dxil-metal --lib wire::bindings -- --test-threads=1
cargo test -p dxil-metal --lib gpu::uav::compare_counters -- --ignored --test-threads=1
cargo test -p dxil-metal --lib gpu::uav::coherence -- --ignored --test-threads=1
cargo test -p dxil-metal --test native_uav_targets -- --ignored --test-threads=1 --nocapture
cargo test -p dxil-metal --test native_rayquery_manifest -- --ignored --test-threads=1 --nocapture
cargo test -p d3d12-metal --test gpu_native_bindings -- --test-threads=1
```

The differential compares both native modes and the reference producer
against exact CPU invariants on D3D-aligned words. It includes an ignored
increment, wrapping tickets, nonzero append/consume bases and guards.
The separate `../fixtures/counter_data.hlsl` input uses one descriptor
for both a counter increment and an interlocked data update. It checks
both final words and every returned value without assuming that the two
operations issue tickets in the same order.
The tested converter updated element zero when given an internal nonzero
element bias. Only native runs that extra layout against the CPU. Use
`gpu::uav::dispatch_counters` to run without the converter.

Publication runs 128 groups, each with 32 lanes, and checks every word
read by the final group against the CPU. The test resets sentinels between
dispatches. Both native modes run SM 6.5, 6.6 and 6.8. The converter
comparison covers 6.5 and 6.6. The tested converter diagnosed its SM 6.8
memory-type barrier lowering as unimplemented, so the 6.8 oracle is the
CPU. A separate SM 6.8 exchange uses group scope alone. The live D3D test
also reopens compiled bindings in a fresh cache-only process.

For read-only portable inputs set `PORT_NATIVE_DXIL_MANIFEST` to the
directory containing `records.p2m`. The ignored test
`gpu::uav::capture::link_extended_uavs` reports translation separately
from the number of accepted extended UAV kernels linked on Metal.
`gpu::uav::capture::compare_captured_append` also accepts
`PORT_TEST_COUNTER_CS` (hexadecimal blob key) and
`PORT_TEST_COUNTER_WORDS` (comma-separated decimal words). Only select a
previously inspected 8×8 compute recipe that safely appends at most 256
words for a 2×2 group dispatch. The 16×16 RGBA32Float input has red
`((3*x + 5*y) % 4) / 4.0`, green and blue zero, and alpha one. Supply the
independently calculated multiset. The test checks every appended word,
the counter and all unused output space in both native modes and MSC.

## Single-dispatch replay

Native replay accepts captured counters in bounded descriptor tables.
The existing snapshot records the original D3D view, the data byte range
and the counter texture's independent resource, geometry and element bias.
The PSV counter declaration and compiled requirement must agree. Replay
relocates an atomic view, checks the recorded counter offset, rebuilds the
original UAV and compares all 24 descriptor bytes. The checked queue then
verifies the structure stride, both allocations, usage and overlaps.
An absent or ambiguous D3D description cannot establish that proof.
The snapshot format and reference relocation are unchanged.

```sh
cargo test -p d3d12-replay --test gpu_dispatch counter_round_trip -- --ignored --test-threads=1 --nocapture
cargo test -p d3d12-replay --test gpu_dispatch dispatch_round_trip -- --ignored --test-threads=1 --nocapture
```

The counter test records the second of two updates in a private directory.
It checks the complete data and counter images against CPU expectations,
replays the reference, runs strict native and reopens the native result
in a fresh cache-only CLI process. It also changes the counter bias in
a synthetic copy with CPU-calculated images and checks rejection of
inconsistent descriptions, lost permissions and missing counter metadata.
Even a single descriptor is rejected if its data covers its own counter.
The larger replay suite checks two overlapping read-only views alongside
a separate counter and rejects an SRV moved onto the counter word.

For an optional external input set `PORT_NATIVE_DXIL_MANIFEST` and
`PORT_TEST_COUNTER_CS` as above, and `PORT_TEST_COUNTER_PIXEL_WORD` to the
independently expected decimal output word. Use only an inspected kernel
that takes one RGBA32Float 2D SRV and one structured uint counter UAV at
the start of separate finite tables. One 8×8 group must append exactly
one word on an 8×8 zero texture with red set to one at (3, 5). This makes
bytewise replay deterministic without assuming any order between lanes.
Only the shader and root signature come from the portable set. Both the
authored and external cases passed on the M3 Ultra with constructed inputs.
