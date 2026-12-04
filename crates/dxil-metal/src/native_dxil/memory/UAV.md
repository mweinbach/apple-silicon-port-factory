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
[D3D12 counter placement rules](https://learn.microsoft.com/en-us/windows/win32/direct3d12/uav-counters).
Counter hazards cover buffer and texture access. Reference-only processes
keep their existing descriptor path.

The native DXIL binding wire format uses tag 5 when either new property
occurs. Each record extends tag 4 with a byte whose low two bits encode
`counter` and `globally_coherent`, respectively. Both default to false
when reading older entries. Ordinary records retain tag 4. No compiler
selection or fallback policy changes.

### Counter verification

Use a private shader and PSO cache. Run hardware tests serially with
`MTL_DEBUG_LAYER=1`. The DXC commands in `../fixtures/counters.hlsl` rebuild
the authored inputs.

```sh
cargo test -p dxil-metal --lib native_dxil::tests::uav -- --test-threads=1
cargo test -p dxil-metal --lib wire::bindings -- --test-threads=1
cargo test -p dxil-metal --lib gpu::uav::compare_counters -- --ignored --test-threads=1
cargo test -p d3d12-metal --test gpu_native_bindings -- --test-threads=1
```

The differential compares both native modes and the reference producer
against exact CPU invariants on D3D-aligned words. It includes an ignored
increment, wrapping tickets, nonzero append/consume bases and guards.
The tested converter updated element zero when given an internal nonzero
element bias. Only native runs that extra layout against the CPU. Use
`gpu::uav::dispatch_counters` to run without the converter.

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
