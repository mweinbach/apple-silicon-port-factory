# Automatic linear layout for D3D12 compute

Set `PORT_SHADER_LINEAR=1` **before startup** on a development Mac to compare two
Metal Shader Converter (MSC) compilations of the original DXIL. The default stays
on the explicit D3D12 root signature. The experiment uses [Apple's automatic
layout](https://github.com/apple/game-porting-toolkit/blob/main/docs/metal-shader-converter/binding-model.md)
and puts a flat array of 24-byte descriptors at Metal buffer index 2. It costs an
extra upload on every successful direct dispatch. There is no automatic performance
decision and there is no change to graphics, indirect dispatch or portable recipes.

## Renderer integration

1. [ComputePipeline::new_with_all_opts](../../crates/d3d12-metal/src/metal/pipeline/compute.rs)
   builds the compatible PSO as usual. An enabled pipeline gets a
   [LinearTrial](../../crates/d3d12-metal/src/metal/linear.rs). A serial background
   queue checks eligibility and compiles the same bytes without a root, ignoring
   embedded signatures. It uses the existing in-process or helper backend and the
   same threadgroup and descriptor options. The original PSO must succeed first.
2. [CommandList::dispatch](../../crates/d3d12-metal/src/metal/cmdlist/compute.rs)
   keeps the original root image, access tracking, barriers, residency and dispatch
   size. After these decisions it tries the ready adapter. Success changes the PSO,
   pass contributor and actual slot 2 address together. The next compatible bind
   restores both the pipeline and address. Pending work, declines, invalid bindings
   and GPU NaN capture use the compatible path. Recording never waits for conversion.
3. `ComputePipeline::linear_trial()` returns `None` when no experiment is attached.
   `LinearTrial::result()` is nonblocking. `wait()` is for offline tests. Inspect its
   error for preparation failures, `first_guard_failure()` for the first rejected
   live image, and `stats()` for encoded, pending and declined direct attempts,
   successful upload bytes and elapsed remap nanoseconds. Time includes failed
   attempts and ring locking. Bytes exclude allocator padding and the original
   root. These counters describe CPU encoding. GPU success requires readback.
   Pass timing labels the candidate `msc-linear` with its own device key and the
   original portable recipe key.
4. Keep any future capture of D3D bindings on the original root and heaps. Record
   the chosen variant at the final bind. A new PSO constructor with a different
   source ABI should initialize `linear` to `None`. A native selector can use the
   adapter below independently. Choose only one final PSO and matching image.

MSC trials are off on iOS, in cache-only or strict archive lookups, in sealed
bundles and during Metal pipeline export. Strict restrictions are checked on the
caller before work can leave its thread. Prewarm and expected portable keys use
the original constructor. Trial conversions bypass Tier 1 and its manifest, so
creating another pipeline may repeat conversion. The existing device PSO cache
uses a distinct key domain covering the adapter ABI, root, shader, library bytes,
entry, resolved offsets, threadgroup and descriptor options. No second shader
store, exporter, worker protocol or package format is needed. The
[environment catalog](../../crates/port-manifest/src/knobs.rs) declares the switch
and attributes the child-process backend settings to the test harness. Only the
private capture tests consume `PORT_TEST_LINEAR_*`.

## Using the adapter independently

- [dxil_metal::linear](../../crates/dxil-metal/src/linear.rs) is available without
  the Metal feature. Start with `Layout::parse(&root_signature, original_dxil)`.
  It needs validated standalone compute DXIL with usable PSV0 and SFI0. A deferred
  root signature suffices. Call `require_live()` to reject volatile sources before
  compiling a live variant.
- MSC uses `layout.with_reflection(&shader.reflection)`. Another compiler can
  enumerate `layout.sources()` and pass `layout.with_offsets(&slots)`, with one
  `Slot { register: Register { class, space, register }, offset }` per register.
  Offsets are bytes at index 2. They must be 8-byte aligned, nonoverlapping, and
  contiguous in register order within each bounded shader array. Holes and reordered
  declarations are allowed. Emit the shader against exactly these offsets. The
  adapter cannot inspect the arithmetic of independently generated MSL.
- `LinearPlan` exposes `bindings()`, `root_hash()`, `image_bytes()` and
  `upload_bytes()`. Include `ABI_VERSION` and the actual mapping in any producer's
  own key. [encode_live and encode_snapshot](../../crates/dxil-metal/src/linear/encode.rs)
  take the original root bytes, a `Bindings` resolver, the destination GPU address
  and its writable bytes. Check the root hash and use a fresh 256-byte-aligned
  allocation. Discard the whole allocation on error. Keep it and its resources
  resident and alive through the last execution.
- To reuse the renderer's [Metal resolver](../../crates/d3d12-metal/src/metal/linear/bindings.rs),
  call `d3d12_metal::metal::linear::enable_binding_tracking()` **before** creating
  roots, resources, heaps or samplers. This records metadata only. Late activation
  fails because objects would be missing. The MSC experiment enables tracking
  itself. Register resources at their stable addresses with `Resource::register_ptr`.
  Construct `LinearEncoder::new(&root_signature, plan)`. Pass the command allocator's
  shared `UploadRing`, a populated `RootState` and the exact bound
  `[resource_heap_base, sampler_heap_base]` to `upload_live`. Bind the returned
  address at index 2 with the matching pipeline. Preserve the renderer's ordinary
  synchronization and lifetime rules. A standalone caller must also track heap and
  indirect invalidation or rebuild the state from fresh bindings.
- For a frozen replay, `LinearCompute::build(&root_signature, dxil, pin_tg, immut_opt)`
  synchronously prepares MSC even for a volatile layout in development mode. Use its
  `encoder.upload_snapshot` with `[Option<HeapImage>; 2]` in the same order.
  Populate the root through its setters. Each table pointer must address its image
  relative to `HeapImage::base`. Supply immutable **final execution-time** entries,
  with all resource addresses, texture IDs and sampler IDs relocated to live replay
  objects. Static samplers come from the recreated root. Repeat this for each
  execution whose descriptors changed. A portable PSO manifest alone has no such
  snapshot. The renderer never uses this API on a live volatile heap.

## What the guards prove

The bounded control handles SM 6.0 through 6.6 compute, up to 256 declared slots
and a 64 KiB flat image before inline storage. It resolves each class, space and
register through the existing compute-visible root layout, including explicit gaps,
APPEND offsets, interior table starts and static sampler **declaration** order. It
requires exact, unique reflected coverage or an equally complete native map.
The [DXIL feature bits](https://github.com/microsoft/DirectXShaderCompiler/blob/main/include/dxc/DXIL/DxilConstants.h)
may request 64 UAVs and additional typed UAV loads. Other bits, direct heap access,
unbounded shader arrays, split ranges, function constants, typed buffers, counters
and extra static sampler flags decline. A root that merely permits direct heap
indexing can still qualify.

[Descriptor volatility](https://learn.microsoft.com/en-us/windows/win32/direct3d12/root-signature-version-1-1)
is separate from mutable data. Version 1.0 tables and selected `DESCRIPTORS_VOLATILE`
ranges require replay. A live static table must obey D3D12's stability promise
through final execution. Only the selected slots are read. The lookup pins their
heap storage and checks its kind, exact base, alignment and bounds. Data remains
behind the original resource addresses and can change where D3D12 permits it.
The control declines the explicit keep-buffer-bounds flag pending separate proof.

The live root must match the plan. All selected root words must be explicitly set,
including zero values. A heap change invalidates table bindings. An
[ExecuteIndirect](https://learn.microsoft.com/en-us/windows/win32/direct3d12/indirect-drawing)
patch invalidates the whole affected parameter for the adapter until rebound.
Predication and indirect work always use compatible images. Every remap reads the
current root even when the binding generation stayed constant. Inline constants
get fresh zero-padded 256-byte blocks following the flat image. A failure rolls
back the unpublished ring reservation. Successful images survive allocator reuse
under the same GPU completion contract as the original root.

All declared array elements must be valid. The Metal resolver accepts registered
committed buffers, primary 2D texture IDs and cached samplers. It checks buffer
extents, simple view metadata, access flags and allocation identity. Null, unknown,
placed, ambiguous, secondary texture views and repeated writable owners decline.
For [root descriptors](https://learn.microsoft.com/en-us/windows/win32/direct3d12/using-descriptors-directly-in-the-root-signature)
the address has no view length. The adapter uses the remaining logical allocation
and declines unrepresentable sizes. Table entries retain their exact metadata.

The caller must supply valid D3D12 shader inputs, view formats, strides, indices
and lifetimes. PSV0 and a 24-byte entry cannot prove all shader reads, sampler
semantics or format compatibility. The experiment assumes defined accesses. It
does not validate arbitrary DXIL, establish out-of-bounds parity, replace resource
barriers or make releasing objects early safe.

## Reproduce

Use separate processes for the startup modes. The comparisons need a Metal 4 Mac
and the project's MSC installation (`METAL_IRCONVERTER_DYLIB` can override the
location). The independent MSL test only needs the Metal toolchain. Physical tests
are ignored in ordinary CI and fail if explicitly invoked without their prerequisites.
The checked-in DXIL fixtures are built from the neighboring project-owned HLSL by
[`build_fixtures.sh`](../../crates/dxil-metal/tools/build_fixtures.sh).
When running the full renderer library suite with an isolated home, point
`AW2_DXILCONV` at the installed legacy converter for the existing graphics tests.

```sh
export CARGO_BUILD_JOBS=4 CARGO_TARGET_DIR="$PWD/target"
export PORT_SHADER_CACHE="$PWD/out/linear/shaders" PORT_PSO_CACHE="$PWD/out/linear/pso"
export PORT_SHADER_CACHE_FALLBACK=0
unset PORT_PSO_MANIFEST_FALLBACK PORT_SHADER_MANIFEST_FALLBACK
export PORT_SHADER_MANIFEST=0 PORT_PSO_MANIFEST=0 MTL_DEBUG_LAYER=1
export PORT_SHADER_LINEAR=1 PORT_SHADER_BACKEND=inprocess
cargo test -p dxil-metal --no-default-features --lib --target aarch64-apple-darwin -- linear:: --test-threads=1
gpu() {
  cargo test -p d3d12-metal --test gpu_linear_compute --target aarch64-apple-darwin -- \
    "$1" --ignored --test-threads=1 --nocapture
}
gpu control_
gpu measure_changed_root_uploads
cargo build -p dxil-metal --bin dxil-metald --target aarch64-apple-darwin
PORT_SHADER_BACKEND=helper PORT_SHADERD_WORKERS=1 \
  PORT_SHADERD="$CARGO_TARGET_DIR/aarch64-apple-darwin/debug/dxil-metald" gpu control_
PORT_SHADER_LINEAR=0 PORT_SHADER_BACKEND=cache-only \
  PORT_SHADER_CACHE="$PWD/out/linear/empty" gpu native_offsets_without_msc
```

The [physical controls](../../crates/d3d12-metal/tests/gpu_linear_compute.rs) compare
both MSC layouts, authored compatible and flat MSL, and compiler-assigned sparse
offsets. They check entire outputs and guard words. Deliberately reversing samplers
must spoil 16 of 32 float4s in each negative control. Other controls cover a bounded
dynamic array, inline constants, fallback on one list, heap rebinding, GPU patches,
predication, late volatile descriptors, a texture store, buffer dimensions, late
CBV data and fresh cache-only processes. The optional CPU measurement times changing
one word, flushing the compatible image and optionally adding the remap. It omits
GPU execution and full command-list overhead.

[Private capture tests](../../crates/d3d12-metal/tests/linear/capture.rs) read a
portable recipe directory without modifying it. Use the same shell setup above.

```sh
export PORT_TEST_LINEAR_MANIFEST="$SHADER_CACHE_INPUT/pso/pso_manifest"
PORT_TEST_LINEAR_LIST="$SELECTED_HASHES" gpu capture::build_selected_recipes
PORT_TEST_LINEAR_CS="$AUDITED_HASH" PORT_TEST_LINEAR_EXPECT="$EXPECTED_WORDS" \
  gpu capture::readback_buffer_kernel
```

The list has one 32-digit hexadecimal compute blob hash per line. The
[study filter](SHADER_PIPELINE_EVIDENCE.md#a-shortlist-for-the-first-importer)
defines the original shortlist. The build check requires every selected recipe
pair, compares group sizes and reports replay restrictions. It issues no dispatches.

Only select a readback kernel **after inspecting its original code**. The harness
dispatches one group, accepts exactly one raw or structured output, and compares
the specified prefix plus every untouched word and guard. It provides 12 KiB data
views. Optional `PORT_TEST_LINEAR_INPUT` supplies one SRV and `PORT_TEST_LINEAR_CONSTANTS`
one 64 KiB CBV. Each variable contains comma-separated decimal u32 words. Inputs
are zero-extended. Omit variables for absent inputs. The output starts at a guard
pattern. The harness cannot infer safe access bounds from reflection. These are
constructed inputs to the selected shader, with no scene state or frame-rate claim.

## Local evidence

On an Apple M3 Ultra running macOS 27.3 with MSC 4.0.1 and Metal API validation,
the in-process and helper controls passed. In a separate cache-only process,
authored MSL with independent offsets matched every sampler output and guard
without initializing the shader pipeline. This verifies the adapter independently
of MSC conversion. The test MSL is handwritten.

Both pipelines built for all 289 and 153 recipes in the two study shortlists.
**All 442 needed frozen tables.** The live guard rejected every one. Flat images
ranged from 24 to 696 bytes. Four individually inspected originals, two per
collection, matched CPU expectations and every guard under compatible dispatch
and frozen linear replay. They covered single-UAV writes and structured buffer
copies with both root and table CBVs. No other shortlisted kernel has a readback
from this test.

Two local runs of the CPU control measured 16 ns per changed 40-byte root in
both runs. Adding the checked 512-byte upload brought the totals to 508 ns and
731 ns. Each number is the median of eleven batches of 2,048 iterations on a
shared host. They exclude GPU time. No scene, other GPU family or iOS device
was measured.
