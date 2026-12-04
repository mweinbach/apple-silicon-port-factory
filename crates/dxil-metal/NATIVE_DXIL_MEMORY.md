# Native DXIL memory

The D3D compute path imports original DXIL into the shared SSA and emits
Metal 4 source. Use `native_dxil::translate` for the optimized translation,
`translate_unoptimized` for the same path without optional passes, and
`inspect` for the before/after IR. The default compiler policy is unchanged.
Native cache playback needs no converter.

## Storage and aliases

* `decode/storage.rs` checks LLVM types while the type table is available.
  The two accepted DXIL layouts agree on the supported 32-bit words.
  The reader handles i32/f32 scalars, nested arrays and structures of these
  words. It resolves global initializers in the module namespace. Inline
  DATA elements keep their bits, including signed zero.
  Other stage importers can reuse `decode::Import::module` for globals,
  `Import::body` for instructions and `decode::storage::storage_bytes`
  for the checked size of a supported pointee.
* Address space 0 supports fixed entry-block alloca and internal or private
  immutable initialized globals. The emitter keeps storage alive through
  the whole invocation after checking LLVM lifetime markers. Address
  space 3 uses uninitialized threadgroup arrays, limited to 32 KiB in
  total. No implicit zeroing or initialization barrier is inserted. To
  bound expansion, the importer limits materialized constants to 4 MiB
  and the verifier limits private alloca storage to 1 MiB per invocation.
* The first getelementptr index steps across whole pointees. Later indices
  descend through the aggregate. The importer folds constant indices,
  including truncated constant i64, and retains dynamic i32 byte strides.
  Signed offsets wrap in the 32-bit address space before the final access.
  An intermediate offset need not address a live word.
* `verify::check` computes `Plan.memory` through `memory::layout`. A custom
  stage verifier using `emit::body` must set `plan.memory = memory::layout(ir)?`
  after checking instructions on the final graph. Keep the common MSL
  preamble for the buffer helpers. The layout tracks one allocation
  through GEP, same-space pointer bitcasts, selects and loop phis. The
  runtime SSA value is just the byte offset. A merge between allocations,
  a store through an immutable alias or an unresolved pointer is rejected.
* Loads, stores, fences and atomics stay at their source program points.
  A shared allocation touched by any atomic uses one `atomic_uint` array.
  All its ordinary aliases use relaxed atomic word accesses, including
  float bitcasts. Raw and structured UAV atomics similarly select atomic
  word accesses for ordinary raw and structured buffer operations that
  could alias through other descriptors.

The source must obey initialization, race and alignment rules. Final local
accesses are guarded to avoid forming an out-of-allocation Metal address.
Bounds guards do not define otherwise undefined DXIL behavior. Table
buffer operations use the descriptor's visible byte count and handle null.
D3D root buffer addresses carry no size. Their accesses must be in range.

## Ordering and control flow

The [DXIL operation definitions](https://github.com/microsoft/DirectXShaderCompiler/blob/main/docs/DXIL.rst)
distinguish LLVM shared atomics from UAV interlocked operations. The supported
32-bit operations are add, and, or, xor, signed and unsigned min/max,
exchange and compare-exchange. Each operation returns the word it observed
immediately before its own update or failed comparison. An unused result
never removes the update. Strong compare-exchange (CAS) retries a weak
operation only on a spurious failure. LLVM cmpxchg also returns the success
bit. Signed buffer and shared min/max use a bit-preserving CAS loop on the
same unsigned word and recompute the candidate on each retry.

UAV interlocked operations use relaxed device atomicity without adding an
execution barrier. For LLVM shared read-modify-write (RMW), the importer carries
the requested ordering and checks the compare failure order. In
[Metal 4.0](https://developer.apple.com/metal/Metal-Shading-Language-Specification.pdf)
the RMW primitive itself is relaxed. Release edges get a preceding
sequentially consistent fence and acquire edges a following one. Sequentially
consistent updates have both. These fences cover shared, device and texture
memory within the group, the complete set of observers of that allocation.
This can strengthen weaker orders, including a failed comparison. It does
not require the other threads to rendezvous.

Legacy barrier mode bits and the
[SM 6.8 memory and semantic flags](https://microsoft.github.io/DirectX-Specs/d3d/WorkGraphs.html#barrier)
select shared and/or UAV memory, visibility scope and execution sync.
Handle barriers conservatively order all UAV aliases. A per-thread fence
can occur on a divergent path. Group sync requires both a group-uniform
execution path and structured MSL. The verifier propagates varying data
and control through postdominators, join phis and loop backedges. Unknown
effects are varying. A structured switch can pass, while a crossing region
that requires the block selector declines. Device memory scope never
implements a grid-wide execution barrier.

Unsupported cases in this slice include dynamic allocation, mixed-base
pointers, volatile accesses, sub-word and 64-bit storage atomics, weak
source cmpxchg, node barriers and unproved group convergence. Capability
declines can use the caller's existing fallback policy. Invalid operand
encodings or contradictory IR remain hard errors.

## Binding contract

`ResourceAccess.atomic: bool` accompanies `read` and `write` for each
interlocked UAV. It survives the native binding cache codec. Check the final descriptors
at submission and keep them stable and resident. Validate all candidates
in `descriptor_range` and union overlapping accesses. Exclude aliases that
would mix atomic word operations with ordinary accesses through a different
representation, including typed or texture-backed views of buffers. Never
use an SSA index or a read/write bit as proof of a compatible texture view.

The direct translator can emit atomic R32Sint and R32Uint operations on
2D, 2D array and 3D UAVs. The same binding's ordinary accesses use atomic
loads and stores. Matching signedness is required for texture min/max.
The ordinary slot check declines a non-null atomic texture. With the
`metal` feature, call `access.check_atomic_texture(slot, view, creation_usage)`
on each such view. It checks the resource ID, device
family, dimension, format, identity swizzle and usage. Supply the original
allocation's recorded usage including
[`ShaderAtomic`](https://developer.apple.com/documentation/metal/mtltextureusage/shaderatomic).
The tested Apple M3 Ultra reported only read/write when querying a texture
created with all three flags. Decline if the creation flags are unknown.
The caller must also prove lifetime, the D3D mip and slice range (full
depth for a volume), and absence of conflicting aliases through other
views. A null slot uses `check_descriptor`.

Automatic compilation declines atomic textures until submission can
establish that proof. This check runs before mixed policy chooses a producer,
including linked graphics preflight. Explicit translation and the hardware
tests can supply the live checks independently. An offline translation or
pipeline count can therefore include a shader that automatic dispatch
would decline. Strict native mode reports the decline. Exploratory
`prefer-native` can use the reference converter and records its producer.
An explicitly approved native recipe cannot silently switch producers.

## Authored tests

The memory fixtures in `src/native_dxil/fixtures` include the HLSL and DXC
invocations. The native tests use the paired DXIL inputs directly. The
reference harness recomputes the container checksum on a temporary copy.
On a Mac with the two Metal SDKs, physical Metal 4 hardware and the
reference converter, run

```sh
export CARGO_BUILD_JOBS=2 CARGO_TARGET_DIR="$PWD/target" MTL_DEBUG_LAYER=1
export PORT_SHADER_TARGET=macos-26.0 PORT_SHADER_CACHE_FALLBACK=0
export PORT_SHADER_CACHE="$CARGO_TARGET_DIR/shaders" PORT_PSO_CACHE="$CARGO_TARGET_DIR/pso"
unset PORT_SHADER_SELECTION
cargo test -p dxil-metal --lib --target aarch64-apple-darwin -- \
  native_dxil::decode::storage native_dxil::tests::storage \
  native_dxil::tests::atomics native_dxil::tests::gpu::storage \
  native_dxil::tests::gpu::atomics --include-ignored --test-threads=1 --nocapture
cargo check -p dxil-metal --lib --no-default-features --target aarch64-apple-darwin
cargo check -p dxil-metal --lib --target aarch64-apple-ios
```

Use `--skip _reference` when the converter is unavailable. Without
`--include-ignored` the command runs the portable unit tests. The requested
hardware and SDK tests fail on missing prerequisites. The cache test
builds native libraries, opens a separate cache-only reader, verifies the
serialized contracts and dispatches the recovered libraries. The SDK test
builds macOS and iOS metallibs. It makes no iOS device claim.

The CPU checks include a reduction spanning SIMD groups, untouched guard
words, a root and a bounded descriptor aliasing the same bytes,
integer wraparound, signed extrema, null and short views, and layer versus
depth coordinates. Scheduling-dependent checks validate all tickets, a
single CAS winner, failed comparisons and a complete exchange predecessor
chain. In `publish.hlsl` every lane publishes one shared word and one
device word before exchanging the head of a list. The test checks both
words for each observed predecessor, with no execution barrier between
publication and observation. The order can differ on every dispatch.

## Replaying a portable compute recipe

The optional Metal 4 tests in `src/native_dxil/tests/gpu/memory_cases.rs`
use the original shader and root signature from a read-only portable manifest.
They take independent input and expected output images. This lets a local
capture exercise production translation without checking application data
or application-specific logic into the compiler.

Use trusted cases with valid dispatch dimensions, complete resources and
in-bounds root addresses. There is no inference of a safe dispatch from a
shader hash. The manifest must have one root for each selected shader.

Set `PORT_NATIVE_DXIL_MANIFEST` to the directory with `records.p2m` and
`blobs/`. Set `PORT_NATIVE_DXIL_CASES` to a directory with one subdirectory
per shader, named for its hexadecimal blob hash. In each subdirectory supply

* `groups` with three positive space-separated group counts.
* One file per used binding named by class, register and space, such as
  `b0.0`, `t1.0`, `u2.0` or `s6.1`. Buffers contain the initial little-endian
  words. Supply full inline constants. Extra padding words must be zero.
* For a single-mip 2D texture, tightly packed row-major words and an
  additional `.size` file (for example `t1.0.size`) with width and height.
  The case convention uses RGBA32Float for floats, RG32Uint for ordinary
  unsigned images, and R32Uint or R32Sint for atomic images.
  The supported sampler file contains the text `linear-clamp`.
* A full `.expected` image for every writable binding, including padding and
  guards. At least one output must change. Read-only images must stay intact.
  Use deterministic kernels and data. For scheduling-dependent results see
  the separate contention tests in `src/native_dxil/tests/gpu/atomics.rs`.

Singleton bindings use separate allocations. See the
[optional case inputs](../../docs/design/NATIVE_DXIL_DEFINEDNESS.md#optional-inputs-for-the-local-case-reader)
for read-only texture arrays, 3D textures, explicitly repeated 2D views
in finite descriptor tables, integer R32 buffer views and paired cases
that leave every word unchanged. The reader checks slots before dispatch
and opts into live R32 view checks for texture atomics.

Run the following command on a physical Mac. Use `compare_memory_cases`
in place of `dispatch_memory_cases` to also require Apple's reference
converter. Both tests dispatch optimized and unoptimized native code with
fresh images for each path. Neither test warms a gameplay cache.
To check an offline native library, use the separate
[`dispatch_compiled_memory_cases` command](../../docs/design/NATIVE_DXIL_DEFINEDNESS.md#reproduction).
It requires memory-only storage and prints the artifact key and library
hash for comparison with a linked coverage report.

```sh
MTL_DEBUG_LAYER=1 CARGO_BUILD_JOBS=2 CARGO_TARGET_DIR="$PWD/target" \
  cargo test -p dxil-metal --lib --target aarch64-apple-darwin -- \
  dispatch_memory_cases --ignored --test-threads=1 --nocapture
```

For a manifest-wide inventory with the same original inputs, use
`translate_manifest` or `compile_manifest` as the filter and set only
`PORT_NATIVE_DXIL_MANIFEST`. The former checks deterministic translation.
The latter also builds a Metal 4 compute pipeline for each accepted recipe
on the selected GPU. Both report unsupported cases separately. Neither
compares outputs or establishes safe bindings for an application dispatch.
