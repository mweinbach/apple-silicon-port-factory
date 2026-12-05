# Native D3D descriptor admission on Metal 4

The renderer uses the binding records stored with each native DXIL or SM 4/5
DXBC stage, including records loaded from the shader cache. The existing
descriptor ABI stays at 24 bytes. MSC-only stages need no native admission.
A rejection leaves the requested shader and compiler policy unchanged.

## Recording and submission

`CommandList::record_native_bindings(kind, rs, shaders, patches)` is the
crate-internal hook for a complete stage group. Call it before encoding work,
with the root signature used to build the pipeline and the actual compiled
stages. The ordinary draw and indexed draw paths include VS and PS. Emulated
geometry includes GS. Tessellation includes HS, DS and any following GS.
Mesh draws include amplification and pixel stages when present. Direct and
indirect dispatch share the compute checks. Native ray dispatch also checks
its global bindings and supplies additional submission checks for ray work.
An indirect command may patch in-range root constants. A GPU-written root
address cannot be proved from a CPU copy of the argument buffer and is declined.

Recording checks register, space, visibility, root offsets and static sampler
order. It saves the root addresses and bound heap bases for that operation.
It never resolves mutable table entries into a recording-time plan. Native
work uses conservative dependencies when early descriptor inspection could
elide a clear or barrier. The final check runs at the renderer queue boundary,
after list preparation and before any part of the batch can reach Metal or an
asynchronous commit worker.

When a shader may need a private view, recording saves the original root
image and reserves a separate range for each operation. The
[allocator](../../crates/d3d12-metal/src/metal/native/storage.rs) packs
small ranges into 64 KiB pages at 256-byte boundaries. Submission starts
from the saved bytes, validates the current descriptors and applies any
view changes to private copies. The queue holds the backing storage until
completion. This keeps a retry independent of an earlier failed attempt
and leaves the guest's tables intact.

Consecutive [read-only draws](NATIVE_DRAW_PASSES.md) can share an initial
wait and a render pass when their attachments and access agree. Each draw
still has its own admission checks and any GPU fault report it needs.

| Queue API | Result on native rejection |
| --- | --- |
| `try_submit`, `try_submit_immediate_list` | `Err(String)` instead of a timeline value |
| `try_submit_prepared`, `try_execute_command_lists` | `Err(String)` instead of an `ExecuteResult` |
| Existing submission methods | Log the error and preserve timeline progress with an empty submission. The list result reports zero submitted buffers. `take_submission_error()` consumes the most recent such rejection. |

These results cover rejection before commit. Some native operations also
check a value on the GPU. Wait for completion and consume the submission
error before trusting the result. The guest path uses
`try_submit_prepared_with_native_fault` to deliver a failure before dependent
queue signals. Already submitted work can have side effects. A failed GPU
check has no rollback guarantee. Committing a Metal command buffer outside
the renderer bypasses these checks.

Repairing a rejected batch and retrying is supported. A successful native
recording can be committed once. On the tested device Metal validation aborts
on another commit of the same recording, including after completion. The
renderer diagnoses that case, including duplicates within one batch. Use
`CommandList::begin`, record and close again for the next execution. Starting a
new recording preserves an older prepared batch's command buffer and checks.
Apple describes the recording lifecycle in
[Understanding the Metal 4 core API](https://developer.apple.com/documentation/metal/understanding-the-metal-4-core-api).
General D3D closed-list replay would require re-encoding the whole command stream.

## Indirect draws under Metal Shader Validation

[Apple requires pipeline and buffer inheritance](https://developer.apple.com/documentation/xcode/validating-your-apps-metal-shader-usage)
when using indirect command buffers (ICBs) with Shader Validation. Draw and
mesh expansion bind per-command buffers, including patched root data. On an
M3 Ultra an instrumented ICB draw could silently leave the clear value in
the attachment. Both native and MSC pipelines reproduced this.

When the Metal device has Shader Validation active, the renderer reports the
restriction once and uses its other GPU expansion path for both producers.
The GPU applies patches and counts and supplies arguments to ordinary indirect
commands. This can encode more commands than an ICB. It keeps the original
shader and validation active, including in cache-only runs. API validation
alone leaves the normal ICB choice intact. An ICB draw with per-command
vertex or index views cannot take this alternate route safely. It fails
explicitly because a CPU mirror could miss a later GPU update.

Run both variants to check the actual encoding counters and rendered values.
Live shader instrumentation also conflicts with Metal binary archives.
Both runs build the primary and ICB pipelines. The API-only run checks
strict archive reload and predicted keys.

```sh
for sv in 0 1; do
  MTL_DEBUG_LAYER=1 MTL_SHADER_VALIDATION=$sv PORT_EI_ICB=1 CARGO_BUILD_JOBS=2 \
    cargo test -p d3d12-metal --target aarch64-apple-darwin --test gpu_native_graphics -- --test-threads=1 --nocapture
done
```

## Views created after recording

On the tested M3 Ultra, creating the first Metal texture view pool after
closing a list could produce incorrect pixels, zero samples or unchanged
typed-buffer outputs. Metal API and shader validation allowed submission.
Waiting for an intervening commit did not repair the recording. Ordinary
retained views also returned incorrect data when thousands of new IDs were
allocated between recording and choosing the final view.

Native recording now reserves Metal texture IDs before encoding begins.
The allocator tries to keep at least 4,096 free IDs visible at that point.
It uses recycled slots and the unfilled tail of the current pool before
advancing into reserved space. A descriptor written after close can thus
cross a pool boundary. All lists share this capacity. An allocation failure
or a larger burst can still leave a new pool outside the recording.
When a native-capable resource supplies a shader view, the renderer uses
[Metal's default-view copy](https://developer.apple.com/documentation/metal/mtltextureviewpool/settextureview%28texture%3Aindex%3A%29)
to publish the exact retained view in a pool slot. This includes whole
textures, subviews, hardware typed buffers and counters. The association
records the pool and the original Metal ID for atomic object checks. The
descriptor contains the published ID. Byte copies, late replacements and
GPU alias checks all use that ID. The queue retains both objects and slots
through completion. A slot can be populated after closing a list.

The renderer adds each distinct source texture used for a pool copy to
the device residency set before publishing the ID. A copy of the backing
texture itself reuses its existing membership. On the tested device, making
only the allocation resident allowed a copied mip to read as zero under
Shader Validation. The validator reported a nonresident texture when stderr
reporting was enabled. The final queue lease retires membership, including
when the D3D owner is released while the GPU waits on a fence.

If the final slot belongs to a pool added after the recording began, the
queue declines the batch. Supply a view from an earlier pool or record the
list again. This check uses the actual pool allocation, without inferring
anything from the numerical value of an opaque Metal ID. No descriptor
contents are copied at record time.

`PORT_TEXTURE_VIEW_POOL=0` disables lightweight view construction. Native
admission still needs the reserved IDs, including with that setting.
Native-capable processes pay for retained source views and their slots.
Reference-only processes keep the existing optional view pool behavior.

## What the checks establish

* Ordinarily, every potentially selected slot must be valid. This includes
  bounded dynamic and nonuniform selections, overlapping requirements,
  and direct resource and sampler heaps. A rebased constant or a proved
  finite range can fit inside an unbounded D3D declaration. A selector can
  also use an initialized inline root word that no indirect argument can
  patch. Without a proved upper bound the renderer declines. Scanning the
  remaining heap could touch unrelated volatile bytes.
* Some compiler plans carry additional proofs. The renderer checks the
  final bindings, supplies private arguments where needed and consumes a
  GPU report. See the contracts for [sampled mips](../../crates/d3d12-metal/NATIVE_MIP_PROJECTION.md),
  [inactive SRVs](../../crates/d3d12-metal/NATIVE_INACTIVE_SRVS.md),
  [indexed raw loads](../../crates/d3d12-metal/NATIVE_INDEXED_RAW.md) and
  [indexed textures](../../crates/d3d12-metal/NATIVE_INDEXED_TEXTURE.md).
  A guard covers only its marked operations. Preserve the physical extent,
  every other consumer's checks and the distinction between a compatible
  explicit null and a slot with no tracked write. A successful execution
  proves nothing about the next selection on the same pipeline.
  [Draws and dispatches can share checked pages](../../crates/d3d12-metal/NATIVE_INDEXED_DRAW.md#reuse-during-submission)
  while the queue holds the registry lock for one submission. Each
  operation retains its own roots, conflicting ranges and completion
  checks. Aliasing barriers still change which placements can be used.
  A retry or a new submission starts with the current descriptors.
* Submitters may update volatile descriptors up to submission. Keep all candidate
  slots stable until completion and obey any stronger static declarations.
  See [Root Signature 1.1](https://learn.microsoft.com/en-us/windows/win32/direct3d12/root-signature-version-1-1).
  The renderer holds the live heaps, backing allocations, placed parents, view
  IDs and root uploads through the queue timeline, including coalesced work.
  Normal command allocator reset, resource aliasing and synchronization rules
  still apply. No early snapshot of volatile bytes is reused.
* The compiler checks the final bytes, including the null encoding and typed
  software format. A null resource needs no residency. A sampler must be real.
  The renderer checks table alignment, heap kind, extent, buffer backing, exact
  stride and format, and the texture type, usage and subresource range.
  Root and table UAVs require `ALLOW_UNORDERED_ACCESS`. Ordinary buffer and
  texture SRVs respect `DENY_SHADER_RESOURCE`. Hardware texture buffers can
  have an exact physical width even when the
  auxiliary 32-bit byte count saturates. A shorter encoded raw or software
  range cannot stand in for a longer requested view. Raw and structured
  pointer loads cannot apply a component remap. These views require the
  identity mapping, including the legacy zero spelling.
* The 24 bytes omit some creation facts. The D3D12 bridge uses
  [managed resource heaps](../../crates/d3d12-metal/src/metal/native/registry/resource_heap.rs).
  A tracked write and its descriptor copies carry the exact view and
  allocation generation, including a separate counter owner where needed.
  A late edit must agree with the final bytes. Failed writes, retirement,
  partial overwrites and untracked ambiguous addresses cannot supply this
  proof. Use the managed writers and copy routines together. Keep the
  compiler or cache profile fixed from before resource creation. Native
  tracking does not need a converter. Reference-only queues skip admission.
* A root address has no descriptor length. Admission proves live backing for
  the declared constant buffer or the first complete raw/structured element.
  Code supplying a root address remains responsible for all dynamic accesses.
  See the [D3D resource binding specification](https://microsoft.github.io/DirectX-Specs/d3d/ResourceBinding.html).
  A null acceleration structure is a miss. A non-null one requires a registered
  TLAS and its result buffer. Existing AS build ordering, BLAS lifetimes and
  retirement rules still apply.
* Native indirect compute and ordinary draws also check argument stride,
  patch sources, the full maximum command extent, count and predicate addresses.
  The queue pins those allocations and the internal upload and scratch rings.
  GPU-written counts never narrow the candidate range on the CPU.
* Comparison sampling needs a comparison sampler and compatible depth view.
  See [R32 depth reads](../../crates/d3d12-metal/NATIVE_R32_DEPTH.md) for
  ordinary color channel defaults. Native DXIL compute, vertex and fragment
  shaders can also read [D32S8 planes](../../crates/d3d12-metal/NATIVE_PACKED_DEPTH.md).
  The queue verifies each final view, including the D3D component mapping.
  Check the actual
  [filter, bias, mip limits and sampler proof](../../crates/d3d12-metal/NATIVE_SAMPLER_LOD.md).
  A late edit may select a different state already available when the
  operation was encoded. Re-record if it introduces an unseen state.
  See the [visibility test](../../crates/d3d12-metal/NATIVE_SAMPLER_VISIBILITY.md).
* Eligible fragment samples can honor a nonzero integral
  [resource minimum](../../crates/d3d12-metal/NATIVE_VIEW_LOD.md).
  The artifact identifies the sampler operands of each image. The queue
  checks the selected views and all linked samplers. This lets several
  images share a sampler while retaining separate minima. A fixed table
  can supply a private view-relative minimum for a rebased mip range.
  Direct heaps require a matching view starting at mip zero. Older fixed
  entries need the separate proof for one exclusive sampler before the
  queue can raise its minimum in a private copy.
* For [packed float filtering](../../crates/d3d12-metal/NATIVE_PACKED_FILTER.md),
  check the exact format and every linked sampler. Linear sampling of
  R11G11B10_FLOAT requires the float32 texel path. A float declaration
  alone cannot select it. The [cube implementation](../../crates/d3d12-metal/NATIVE_CUBE_FILTER.md)
  also maps taps across face boundaries.
* A D3D12 draw can test and sample the same depth image. The
  [attachment check](../../crates/d3d12-metal/NATIVE_DEPTH_ATTACHMENT.md)
  accepts matching single-sample D16 and D32 views
  without a read-only view flag when the real attachment is bound and the
  pipeline disables depth writes, bounds and stencil. A change in effective
  access can split the pass, including pending indirect draws. A clear still
  writes. A compatible packed D32S8 attachment can share reads when both
  flags and the effective state prevent writes to either plane. D3D12
  also permits this path with the real attachment bound and depth writes,
  bounds and stencil disabled. Both planes share the same owner.
  The caller must establish the corresponding
  [resource states](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/ne-d3d12-d3d12_resource_states).
  A portable pipeline recipe alone cannot prove the live depth state.
  D3D11 requires the read-only flag on each shared plane. The shim masks
  writes to those planes and includes both flags in its in-memory state key.
* Some shaders and bound views disagree on dimension. For fixed sampled
  bindings in compute, vertex and fragment stages the renderer can expose
  a [single cube](../../crates/d3d12-metal/NATIVE_SINGLE_CUBE.md) from a
  one-cube array or supply a real
  [one-cube array](../../crates/d3d12-metal/NATIVE_CUBE_ARRAY.md) for a single cube.
  The same stages can read exactly one
  [selected array slice](../../crates/d3d12-metal/NATIVE_SELECTED_IMAGE.md)
  as a 2D image.
  Compute and fragment bindings can also expose a
  [single image as an array](../../crates/d3d12-metal/NATIVE_SINGLE_SLICE.md)
  of length one. Loads retain out-of-range behavior. Ordinary filtered
  samples select layer zero. The renderer checks each final view, uses
  a private table and warns on first use. The guest descriptors stay
  intact. Test these choices against matching views.
  An observed result from a mismatched D3D binding has no portable guarantee.
  A separate [fragment heap rule](../../crates/d3d12-metal/NATIVE_HEAP_LINES.md)
  exposes the first visible BC1 array layer to a proved line sample.
  It preserves the selected heap index and samples at vertical coordinate
  0.5. Other consumers must retain their own required views.
* A [fixed compute array UAV](../../crates/d3d12-metal/NATIVE_ARRAY_UAV.md)
  can also need a private view of one 2D image. A null must come from
  a compatible tracked write. Sharing an image between ordinary and
  coherent slots requires the same final texture ID, a compatible
  table and type, and checked access through both slots. A common ID
  supplies no ordering between the shader's reads and writes.
* The [paired R32 rule](../../crates/d3d12-metal/NATIVE_PAIRED_R32.md)
  covers a linked fragment that exports
  float bits to an unsigned target. Two fixed slots must identify the same
  whole R32_UINT render image. The integer load sees its original words.
  The float sample uses a private R32Float view of the same bits. This
  interpretation can affect filtering. The first use warns. Eligible
  native allocations request Metal pixel format views, which may also
  affect compression.
* Typed buffer interlocked operations require a matching, exact R32_UINT or
  R32_SINT UAV range. The emitted device-word path can safely share storage
  with other proved atomic word accesses. The runtime uses the compiler's
  per-stage predicate on the final slot to distinguish those from ordinary
  device pointers and texture-buffer IDs. Conflicting overlapping paths fail.
  This includes ordinary SRV or CBV ranges overlapping a raw or structured
  UAV write in the same operation.
  A root raw or structured address can reach its entire remaining allocation
  for this overlap check.
* A raw or structured UAV used solely for ordinary pointer loads can overlap
  a read such as an indirect argument. Check every intersecting range. A
  second UAV that writes even part of the argument still conflicts. The
  [device test](../../crates/d3d12-metal/tests/gpu_native_bindings/uav.rs)
  moves a writer over the argument after recording, checks rejection, repairs
  the slot and verifies both the dispatch result and unchanged arguments.
  This checks Metal memory access. The caller remains responsible for
  Direct3D [resource states](https://learn.microsoft.com/en-us/windows/win32/direct3d12/using-resource-barriers-to-synchronize-resource-states-in-direct3d-12),
  including the [ExecuteIndirect argument state](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/nf-d3d12-id3d12graphicscommandlist-executeindirect).
* In a native-capable process, eligible single-sample R32 integer UAV textures
  request Metal shader atomic usage at allocation. Committed and placed
  resources retain the actual creation flags. A view can omit the atomic bit
  when queried. The retained source view lets the compiler check its
  exact ID, type, format, swizzle,
  device and usage at submission. Translation and coverage can therefore
  include texture atomics before the live views exist. Array and volume views
  must describe the represented slices and the full selected mip depth.
  Overlap checks compare actual mip and slice ranges across all stages of
  one operation.
* Compute structured UAV counters require exact data bounds and stride, a
  live atomic R32_UINT counter view and the correct word address. Both
  allocations are pinned. See the [UAV ordering rules](../../crates/dxil-metal/src/native_dxil/memory/UAV.md)
  for the admitted device-coherent operations. Unproved view encodings,
  other resource LOD clamps, unsupported sampler modes, partial 3D UAV
  depth ranges and unsupported typed access are declined.

## When Metal shares a sampler ID

Two D3D descriptions can produce identical Metal descriptor bytes. For
example, Metal can map a custom border and transparent black to the same
fixed color. Only the exact transparent black request is representable.

The D3D12 bridge creates both CPU and visible sampler heaps through
[`descriptor::sampler_heap`](../../crates/d3d12-metal/src/metal/native/registry/sampler_heap.rs).
It owns all writes to those heaps. In a native-capable process, a write
retains the comparison mode or the reason to decline, together with all
24 bytes. Both descriptor copy calls propagate that information. Copying
from an unknown slot erases the previous result. Destroying a heap removes
its entries before the CPU address can be reused.

Submission checks the current bytes and the selected slot's result. An
ordinary raw heap has no write history and still rejects an ambiguous ID.
Rust callers using the tracked constructor must use its write and copy
functions for every update. Raw writers should use `DescriptorHeap::new`.
The [border test](../../crates/d3d12-metal/tests/gpu_native_bindings/sampler_heap.rs)
changes a sampler after close, verifies rejection before any writes, then
repairs the slot, releases the source heap and checks every output channel.
On the M3 Ultra the two borders had identical descriptor bytes.

## Reusing placed storage

The [placement checks](NATIVE_PLACED_RESOURCES.md) cover whole backing
intervals and command order. Two live objects can occupy the same bytes at
different points in an ordered submission. Distinct overlapping placements
cannot be operands of the same operation, even for two reads. Multiple views
of one allocation still need compatible accesses. Use the exact tracked
owner where the API names one. A bare GPU address must resolve uniquely.
The caller still owns D3D synchronization and initialization. Final API
release prevents new admission even when a prior submission pins the object.

## Device checks for typed texture reads and writes

Apple's [Metal feature tables](https://developer.apple.com/metal/Metal-Feature-Set-Tables.pdf)
list writes for ordinary RG11B10Float textures. The texture-buffer table lists
separate read and write access. The format is absent from Apple's
[Tier 2 read/write list](https://developer.apple.com/documentation/metal/mtlreadwritetexturetier/tier2).
An operation that loads an old pixel and stores its replacement through the
same UAV really needs `access::read_write`. A write-only handle cannot express
that load. Reinterpreting storage as R32_UINT would require a compatible view,
explicit conversion and separate alias checks.

Native DXIL compute can bind the following exact typed allocations through
a single table slot for a load, a store or both.

| Metal storage | DXIL component |
| --- | --- |
| RG11B10Float, RG32Float, RG16Float | float |
| RG32Uint, RG16Uint, RG8Uint | unsigned integer |
| RG16Unorm, RG8Unorm | float or unsigned normalized float |

The [format checks](../../crates/d3d12-metal/src/metal/native/read_write.rs)
require the matching typed parent even if Metal can make another view.
Another UAV in the shader can force
Metal read/write access even when this slot only stores. The renderer checks
each final view and rejects conflicting overlaps. The view must select one
complete mip of a single-sample, non-array 2D texture or a 3D volume. For a
volume it must start at W slice zero and cover the full depth at that mip.
An implicit view selects mip zero. Atomic, ordered and globally coherent
operations remain outside this path.

The renderer checks the **execution** device at submission, including
on cache-only players. It requires Tier 2 and
the exact identity `Apple M3 Ultra | Version 27.3 (Build 26C5047e)` on arm64
macOS. An unknown build, localized identity mismatch or unproved view fails
admission with a diagnostic. No device approval travels in the library.

The [RG32Uint texture buffer check](NATIVE_RG32_BUFFER.md) on that device
covers a fixed UAV that loads and stores unsigned pairs in direct and
indirect compute dispatches. It checks the actual Metal buffer, offset,
extent, format, mapping and usage behind the final table entry. The range
must be disjoint from other arguments, including indirect arguments and
counts. The proof excludes atomic and globally coherent access.

The public D3D format bits keep their existing limits. See Microsoft's
[typed UAV load groups and feature queries](https://learn.microsoft.com/en-us/windows/win32/direct3d12/typed-unordered-access-view-loads).

To qualify another execution device, run the independent reference test below
and the native test with a candidate identity locally. Require exact guarded
readback on that device under Metal validation, both fresh and cache-only.
Retain the unsupported-device and invalid late-view controls. The [fixture](../../crates/d3d12-metal/tests/gpu_native_bindings/packed.rs)
checks RG32Float channel defaults and readback separately. The
[two-channel controls](../../crates/d3d12-metal/tests/gpu_native_bindings/packed/split.rs)
also exercise RG16Float narrowing and nonzero results. For RG11B10Float the fixture
checks packed words, both loads around the store, default alpha and neighboring
pixels. Its vectors cover negative clamp, finite overflow, infinity,
subnormals and NaN classification. Replacing the final slot with a partial mip
or another unsupported packed format must fail before either output changes.
Rounding matters. The
[MSL specification, section 1.6.7](https://developer.apple.com/metal/Metal-Shading-Language-Specification.pdf)
leaves the default texture write mode to hardware. The halfway control checks
the truncation required for narrowing by the
[D3D conversion rules, section 3.2.2](https://microsoft.github.io/DirectX-Specs/d3d/archive/D3D11_3_FunctionalSpec.htm).
The [split access tests](../../crates/d3d12-metal/tests/gpu_native_bindings/packed/split.rs)
exercise separate readers and writers. The [mip and volume tests](../../crates/d3d12-metal/tests/gpu_native_bindings/packed/mips.rs)
vary the mip, W range, owner and overlap. The [two-channel tests](../../crates/d3d12-metal/tests/gpu_native_bindings/packed/pairs.rs)
check conversion and reloads. The qualification applies only to the
tested device and OS build.

## Reproduce

Run on a physical Metal 4 Mac with the offline Metal tools installed.
The fixture builds the utility library with Metal 4.1 when available.
On older tools it uses Metal 4.0 unless round-toward-zero conversion
is requested, which requires 4.1.

```sh
export CARGO_TARGET_DIR="$PWD/target" CARGO_BUILD_JOBS=2 MTL_DEBUG_LAYER=1
export MTL_SHADER_VALIDATION_ENABLE_ERROR_REPORTING=1 MTL_SHADER_VALIDATION_REPORT_TO_STDERR=1
cargo test -p d3d12-metal --target aarch64-apple-darwin --test gpu_native_bindings -- --test-threads=1 --nocapture
MTL_SHADER_VALIDATION=1 PORT_TEXTURE_VIEW_POOL=0 PORT_ASYNC_COMMIT=1 cargo test -p d3d12-metal --target aarch64-apple-darwin --test gpu_native_bindings -- --test-threads=1 --nocapture
MTL_SHADER_VALIDATION=1 cargo test -p d3d12-metal --target aarch64-apple-darwin --test gpu_native_bindings -- --ignored mixed_root_reset --test-threads=1 --nocapture
```

The test uses project shaders and private temporary caches in three processes.
The producer compiles the shaders and utility library. A loose cache-only
reader inherits the exact native namespace and disables fallback. The third
process runs a copy of the test executable inside a temporary app layout
with a sealed inventory, an empty home and an empty directory as its tool
search path. After production activation it clears the compiler and
fingerprint hints to exercise registration from the verified inventory alone.
Both readers must report disk hits and zero shader conversions. They can
still create destination Metal pipelines. Each process checks that neither
converter remains loaded. The parent verifies the inventory again after
execution. This tests shader packaging and activation without
signing an application or launching a game. The test reports a skip on
hosts without a Metal 4 device.

The optional `mixed_root_reset` control requires MSC. It starts with a cold
single-mip view and uses the same original compute program across both
producers in both orders. Its fresh reader reuses the mixed cache.

Coverage includes table edits after preparation, different valid submissions,
a failed batch followed by repair, root snapshots, indirect constants and count,
SM5 typed UAV guard words, a sampled mip, static and mutable samplers, VS/PS
visibility, null reads and writes, and indexed ranges. One dispatch swaps in a
fresh mip after closing. The test releases its texture and both heaps behind
a GPU wait, checks that the source view stays resident, then checks retirement
and the replacement pixels after completion. A draw creates thousands of ordinary
views after closing, publishes a mip in an existing pool, then grows the pool.
It checks rejection of the newer ID, repair with the earlier slot and a
different pixel from the newer view after re-recording.
Additional cases exercise comparison and
gradient reads, word atomics through overlapping roots and views, typed
atomics with protected suffixes, placed texture mips and array and volume atomics.
For independent Windows typed-buffer comparisons see
[the buffer view tests](TYPED_BUFFER_VIEWS.md).

The compiler also tests the texture contract directly, including a fresh
cache reader and independent reference kernels. The reference test requires
Metal Shader Converter.

```sh
export PORT_SHADER_CACHE="$CARGO_TARGET_DIR/contract-shaders" PORT_SHADER_CACHE_FALLBACK=0
export PORT_PSO_CACHE="$CARGO_TARGET_DIR/contract-psos"
PORT_SHADER_COMPILER=msc PORT_SHADER_BACKEND=inprocess MTL_SHADER_VALIDATION=1 \
  cargo test -p d3d12-metal --target aarch64-apple-darwin --test gpu_native_bindings -- --ignored packed::reference --test-threads=1 --nocapture
cargo test -p dxil-metal --lib --target aarch64-apple-darwin -- texture_atomics_require_live_view_proof_even_for_write_only_source --test-threads=1
cargo test -p dxil-metal --lib --target aarch64-apple-darwin -- --ignored dispatch_cached_memory dispatch_texture_atomics_native dispatch_texture_atomics_reference --test-threads=1
PORT_SHADER_COMPILER=native PORT_SHADER_BACKEND=inprocess PORT_TEST_STRICT_WARP=1 \
  cargo test -p d3d12-metal --target aarch64-apple-darwin --test gpu_buffer_views -- dxil_typed_views_read_and_write_the_declared_range --test-threads=1
```

### External compute recipes

Optionally supply a trusted, deterministic single-group compute recipe from
a local portable PSO manifest. It must use one table UAV, raw or structured
with a four-byte stride. Give its hexadecimal recipe key and the expected
comma-separated decimal words. The test binds an offset view between guard
words, replaces it with an incompatible view after recording, checks the
rejection, restores the valid slot and checks every word. No process
modifies the manifest. The optional reference run requires MSC and uses the
same original shader, root signature, offset and input.

```sh
export PORT_TEST_UAV_MANIFEST="$manifest" PORT_TEST_UAV_KEY="$key" PORT_TEST_UAV_WORDS="$words"
cargo test -p d3d12-metal --target aarch64-apple-darwin --test gpu_native_bindings -- --test-threads=1 --nocapture
PORT_SHADER_BACKEND=inprocess PORT_SHADER_COMPILER=msc \
  PORT_SHADER_CACHE="$CARGO_TARGET_DIR/reference-shaders" PORT_SHADER_CACHE_FALLBACK=0 \
  PORT_PSO_CACHE="$CARGO_TARGET_DIR/reference-psos" \
  cargo test -p d3d12-metal --target aarch64-apple-darwin --test gpu_native_bindings -- --ignored capture::captured_reference --test-threads=1 --nocapture
```
