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

### What the source promises

The [D3D shader memory model, §§7.14.2–4](https://microsoft.github.io/DirectX-Specs/d3d/archive/D3D11_3_FunctionalSpec.htm#ShaderMemoryConsistencyModel)
serializes atomics on one word in an unspecified order. UAV loads and stores
also respect those atomic updates at 32-bit granularity. A multiword access
can observe different updates in different words. Group-shared memory has a
separate restriction on mixing unsynchronized stores with atomics.

For ordinary UAV loads, `globallycoherent` allows visibility across groups.
[InterlockedAdd](https://learn.microsoft.com/en-us/windows/win32/direct3dhlsl/interlockedadd)
does not order accesses to other locations. In particular,
[DXIL BarrierMode](https://github.com/microsoft/DirectXShaderCompiler/blob/main/include/dxc/DXIL/DxilConstants.h)
9 combines group execution sync (1) and a group-shared fence (8). Neither
UAV fence bit is set. See the [sync scopes](https://microsoft.github.io/DirectX-Specs/d3d/archive/D3D11_3_FunctionalSpec.htm#inst_SYNC)
and the [SM 6.8 memory and semantic flags](https://microsoft.github.io/DirectX-Specs/d3d/WorkGraphs.html#barrier).

For example, A writes a texel and gets ticket 0. B gets ticket 1, shares
it with its group using mode 9, then reads A's texel. DXIL permits B to
observe the older texel. The tickets and the shared broadcast still have
defined requirements. A source-level publication protocol needs ordering
on **both** sides of the signal. A full result from one device or converter
cannot prove the source orders the payload.

`native_dxil::Translation` and `native::NativeTranslation` expose
`uav_ordering` for the checked DXIL entering emission. Its flags
`may_signal_without_device_fence` and `may_observe_without_device_fence`
report possible store-to-update and update-to-load paths respectively
on a thread without an intervening device fence covering all UAVs.
They include branches and loop backedges. A handle fence may cover the
relevant location, branches may be correlated, and resources may be
independent. Treat a flag as a reason to inspect the protocol. Clear flags
cannot prove synchronization among different lanes or exclude races.

### Metal lowering and ticket ordering

The [Metal Shading Language specification](https://developer.apple.com/metal/Metal-Shading-Language-Specification.pdf)
describes the following parts of the implementation.

* **Coherence (§4.8).** Keep `coherent(device)` on raw and structured
  buffer pointers through the atomic cast. Use `memory_coherence_device`
  for coherent read/write 2D textures and arrays. Coherence bounds who can
  observe synchronized memory. A texture's `.fence()` addresses same-thread
  access (§6.13.17).
* **Atomicity (§§6.13, 6.16).** Use relaxed operations on coherent buffer
  words. On a texture binding with interlocked operations, use the R32
  atomic path for its ordinary loads and stores as well. For example,
  simultaneous zero resets remain individual atomic stores. This preserves
  the serialization against increments even if a reset comes early. Live
  admission checks signedness, usage and view identity, and rejects
  overlapping atomic and ordinary texture paths. Coherent hidden counters
  and mixed coherent data with noncoherent interlocked updates remain
  outside admission.
* **Ordering (§6.16.1–3).** For each coherent interlocked operation, issue a
  device-scope sequentially consistent fence on device and texture memory
  before and after the operation. On the Metal 4.0 target these fences
  provide release and acquire ordering around the relaxed update. A failed
  compare-exchange observes a value but publishes no modification. The
  fences stay at the operation even in divergent control flow and loops.
* **Transfer to peers (§6.10).** In such a kernel, widen the memory effects
  of existing group rendezvous to include device and texture memory at
  device scope, keeping any required group-shared fence. An explicit
  source device barrier with group sync retains its surrounding device
  fences. The widened group barrier itself transfers visibility among
  peers (§6.10, Table 6.13). This lets an elected lane publish writes
  ordered before it by a rendezvous or pass acquired data to peers after
  the rendezvous. Only threads in the group wait. A fence without group
  sync remains a per-thread operation.

Here is the ordering argument for a contiguous chain of read-modify-write
operations on one coherent word. Metal defines its atomics as a subset of
C++17 and gives texture atomics the same semantics. Applying the
[C++17 fence rule](https://timsong-cpp.github.io/cppwp/n4659/atomics.fences#2),
each earlier release fence precedes an update. The last update
[reads its predecessor](https://timsong-cpp.github.io/cppwp/n4659/atomics.order),
which is either that update or in the hypothetical
[release sequence](https://timsong-cpp.github.io/cppwp/n4659/intro.races)
it would head. Intervening read-modify-writes extend that sequence. The final acquire
fence follows this read. Thus the final invocation can observe writes
ordered before each earlier release, including when the unsigned counter
wraps. This argument uses modification order on **one location**. It does
not infer a total order on relaxed accesses to unrelated locations.

The argument is conditional. A read in the middle has no corresponding
guarantee for later tickets. A reset can interrupt the sequence. A lane's
release cannot publish another lane's unordered stores. Incorrect counts,
aliased data, competing writers or reads racing a later overwrite may change
the result. The compiler preserves the original coordinates, comparison,
initial counter, updates and resets. It inserts no grid wait and assumes no
particular group wins, no matching dispatch count and no forward progress
between groups. Applications still need race-free access to ordinary
payload data. In particular an input causing an unordered conflicting
ordinary texture access has no portable readback guarantee here.

### Proving a shared broadcast

A later group barrier may depend on a group-shared copy of an arbitrary
ticket. For a plain word, require exactly one direct full-word store and
exclude writes through every pointer alias. The store must be guarded
by equality of an in-range literal and a unique group lane ID.
Both arms must go directly to the join, one through the store. A component
ID works only when the other two group dimensions are one. Require a
direct load in that join after a group rendezvous with group-shared memory
ordering. Reject any reachable later write, including a return to the
writer on a backedge. This proves the value is uniform **if** the group
reaches the rendezvous together. Only that load gets the uniformity fact.
The existing convergence check still has to prove every rendezvous,
including the publishing one. The atomic result stays lane-dependent.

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

### Coherent reductions

The first set had four coherent kernels and the second had one. In all five,
the path to the ticket writes one reduced texel per participating group.
In four kernels the writer has a flattened lane index below four with the
low two bits clear. In the fifth the guard directly tests lane zero. That
same lane performs the interlocked increment, stores the old ticket in
a dedicated shared word and joins its peers at mode 9. Each lane reads
the word and compares it with a supplied count minus one. The selected
group resets the counter and consumes the reduced texture. Both source
ordering diagnostics apply. Neither the count nor the initial counter
is a compiler invariant.

With one ticket per tile, separate destinations, a matching target for
the last ticket and no intervening reset, the stronger Metal order makes
the earlier tiles available to every reader in that group. The controlled
tests check that result. They also request a ticket beyond the last group
(no consumption or reset), start near wraparound, and stop after the
tile phase (counter untouched). A manifest supplies shaders, root
signatures and pipeline options. It does not supply these dispatch inputs.

On the M3 Ultra the original four ran with generated depth, linear color,
encoded color and luminance inputs. A CPU reduction checks each output
level, including the stored values fed back into the next reduction.
The fifth also requires the legacy minimum-precision importer. With that
importer, the array reduction ran with separate tickets for up to six
slices. Its dyadic inputs keep the tested sums exact at either precision.
Fresh cache-only processes repeated the readbacks. The reference producer
met the same expectations on these inputs. This is controlled dispatch
evidence. Other legal source interleavings, formats and application inputs
can give different observations.

The luminance test uses an ordinary RG32Float read/write exposure view.
[Apple's Tier 2 list](https://developer.apple.com/documentation/metal/mtlreadwritetexturetier/tier2)
does not guarantee that combination. Like the measured packed format, the
extra native compute admission covers only a whole, single-mip 2D float
table UAV with one slot, loads and stores, on the tested arm64 macOS
Tier 2 execution device (Apple M3 Ultra, build 26C5047e). Other devices,
subviews and coherent or atomic uses retain their checks. The general D3D
format bits stay unchanged.

### Other captures

The inline ray extension counts above are from a separate Tier 1
manifest. Recheck them with
`PORT_RAY_QUERY_MANIFEST` pointing to its directory and the ignored
`native_rayquery_manifest` integration test. In DXC disassembly inspect
the structured UAV stride, the opcode stores and the uses of
`bufferUpdateCounter` results before interpreting an increment as a ticket.

## Verification

Use a private shader and PSO cache. Run hardware tests serially with
`MTL_DEBUG_LAYER=1`. The DXC commands in `../fixtures/counters.hlsl` rebuild
the counter inputs. See `../fixtures/coherence.hlsl` for the publication,
group exchange and conditional paths. The ticket and prefix fixtures give
their DXC commands in the source files.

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
also reopens compiled bindings in fresh loose and sealed cache-only processes.
It rejects a wrong signed format and overlapping atomic and ordinary texture
access before retrying the same list. The two-channel control also checks
both rows of the underlying storage, absent-channel defaults and rejection
of a multi-mip allocation.

`coherent_ticket.hlsl` uses only mode 9. A nonzero lane stores a payload,
increments a wrapping R32Uint texture ticket and broadcasts it. The winner
takes a second rendezvous. Check the exact ticket permutation, the identity
of the holder of the last ticket in that particular run, every payload and
the reset. Identical scheduling across runs would also be legal.

`coherent_prefix.hlsl` uses explicit device fences and signed array texels.
It checks both successful and failed compare-exchange. The reader is chosen
by ticket, including the first and a middle ticket. Earlier publications
must be visible. For later tickets the reader may see either the initial
value or the corresponding store. A later group need never run before the
reader finishes.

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
