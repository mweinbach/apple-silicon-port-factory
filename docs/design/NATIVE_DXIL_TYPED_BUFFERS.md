# Native DXIL typed buffers

Set `PORT_SHADER_COMPILER=native` to require native translation of
`Buffer<T>` and `RWBuffer<T>` from the original DXIL and root signature.
The native compiler is the default. Translation does not inspect live descriptors.
The same program can see different formats, offsets and storage paths on
successive dispatches.

## From DXIL to a bound view

The [DXIL resource kind](https://github.com/microsoft/DirectXShaderCompiler/blob/main/docs/DXIL.rst)
is 10. The importer, handle verifier and persisted binding list use
`native_dxil::ResourceKind::TypedBuffer { component }`. The component describes
the shader value (4 signed, 5 unsigned, 9 float, 13 signed normalized, 14
unsigned normalized). A float shader can read normalized storage. The format,
number of stored channels and byte width come from the actual descriptor.

The common verifier checks handle selection, SSA, signatures and effects.
[Typed checks and emission](../../crates/dxil-metal/src/native_dxil/typed_buffer.rs)
handle the following operations.

| DXIL | Checks and result |
| --- | --- |
| `bufferLoad` (68) | One unsigned element index, no byte offset, matching i32 or f32 overload. Returns four lanes before extraction. |
| `bufferStore` (69) | UAV, no byte offset, four defined values and [mask 15](https://github.com/microsoft/DirectXShaderCompiler/blob/main/lib/DxilValidation/DxilValidation.cpp#L2063-L2092). The view chooses the stored channels. |
| `getDimensions` (72) | Element count in X. A query alone does not require typed UAV load support. |
| `atomicBinOp` (78), `atomicCompareExchange` (79) | One coordinate, i32 payload, UAV, exact matching R32 integer view at submission. |

Root addresses cannot describe typed views. Use a descriptor table or a
verified direct heap selection. The verifier diagnoses invalid shapes and
inconsistent annotations. Unsupported cases include a used residency result, raster
ordering, globally coherent typed resources, counters on typed views, other
payload widths and atomics on packed, floating or multichannel storage.
Ordinary textures, raw buffers and structured buffers have their own lowering.
Stage restrictions and the common structured-control checks still apply.

## Bounds, mapping and conversion

The [renderer](../../crates/d3d12-metal/src/metal/views.rs) chooses an exact
Metal texture-buffer range or a software view for an unsupported device format,
unaligned start or more than 2²⁸ elements. It rejects software views larger
than `u32::MAX` bytes. See [view selection](TYPED_BUFFER_VIEWS.md) and
[descriptor encodings and compatibility tests](TYPED_BUFFER_METADATA.md).
All three 64-bit words of the original slot ABI remain in place.

* An all-zero slot has width zero, returns zero in every lane and discards writes.
  For a bound view, an out-of-range read zeros the stored channels, fills missing
  W with one and bypasses the SRV mapping. A store outside the view does nothing.
* A native texture supplies the width. Subtract any proven legacy identity
  prefix and check the logical index before adding it. A saturated auxiliary
  byte count cannot shorten a large texture. For an identity miss, reading
  exactly at the texture width supplies the format defaults. See texture
  reads in the [Metal Shading Language specification](https://developer.apple.com/metal/Metal-Shading-Language-Specification.pdf).
* A mapped native SRV uses `runtime::buffer_metadata_mapped(size, format)`.
  The texture applies the mapping on a hit. Bits 48–53 carry the original
  `SwTypedFormat` so a miss can supply the defaults even when the mapping
  overwrites W. An untagged legacy texture needs proof of identity mapping.
* A software slot has no texture ID. Bits 40–45 select a nonzero format and
  bits 48–59 retain all four mapping selectors, including all-red encoding
  zero. The address already points at the first visible byte. Divide the
  exact byte length by stride before indexing. Apply the mapping once, on
  successful SRV reads only.

The [Metal helpers](../../crates/dxil-metal/src/native_dxil/typed_buffer.metal)
use scalar alignment for three-channel elements. Software views implement
integer extension and saturating narrowing, float and normalized conversion, packed
10:10:10:2 and 11:11:10, and BGRA/BGRX channel order. BGRX supplies alpha one.
Float narrowing truncates toward zero, clamps finite overflow to finite
magnitude and handles infinities and NaNs separately. See sections 3.2.2 and
3.2.3 of the [Direct3D functional specification](https://microsoft.github.io/DirectX-Specs/d3d/archive/D3D11_3_FunctionalSpec.htm).
The renderer's advertised capabilities decide which formats allow reads,
stores and typed UAV loads. RGB32 and BGRX are SRV-only here. The renderer
excludes A8 and sRGB from its typed buffer formats.

## Ordering and submission

`ResourceAccess::needs_texture_read_write(stage)` selects a fenced Metal
read/write texture when a typed UAV load in the stage could observe a typed
store, including through another handle. This is conservative across the
stage. In the absence of a possible reader a writer can use `access::write`
on a store-only format. Ordinary software views access the
backing buffer. Group device barriers cover both buffer and texture memory.

An interlocked typed handle always uses device words. A native R32 integer
UAV carries `runtime::buffer_metadata_word_uav(size, signed)`, with the same
format field as a mapped SRV and bit 54 set. Interpret that marker only for a
typed native view with a nonzero texture ID and zero software selector. A
software R32 UAV keeps its normal identity mapping. Both paths require exact
signedness, zero bias and an aligned complete word range. The shader widens
the element index before multiplying by four and tests the range before
forming the atomic pointer. Out-of-range atomic writes are discarded. The
tests never rely on the undefined returned bits of such operations.

The [shared interlocked lowering](../../crates/dxil-metal/src/native_dxil/memory/atomic.rs)
uses relaxed device atomics, including signed and unsigned extrema, bitwise
operations, exchange, and a retry on spurious compare-exchange failure.
Min and max must match the signedness of the view, as in section 22.17 of
the [Direct3D functional specification](https://microsoft.github.io/DirectX-Specs/d3d/archive/D3D11_3_FunctionalSpec.htm).
Interlocked operations do not add a group rendezvous. Ordinary loads and
stores through possible word aliases use the same atomic representation.
This path needs access to the backing buffer. The texture does not need
Metal texture atomic support.

Record the persisted contracts with `CommandList::record_native_bindings`
for each operation and propagate failures from `Queue::try_submit`. The
[submission checks](NATIVE_DESCRIPTOR_ADMISSION.md) must see the final
live descriptors, including replacements after recording and every candidate
in each `descriptor_range`. The compact hazard key discards metadata needed
here. For each selection the following checks work together.

1. `ResourceAccess::check_descriptor(slot)` validates the structural encoding.
   Verify the creation record, class, view format, supported usage, actual
   range and underlying allocation separately. Check that the resource
   permits UAV or SRV access as appropriate. Keep the resource and any
   required view resident through completion.
2. `ResourceAccess::uses_atomic_buffer_words(stage, slot)` reports the generated
   access path. Supply the complete access list for that emitting stage and
   the already validated slot, or `None` for a root address. The result covers
   raw and structured accesses as well as eligible typed UAVs in a stage with
   a buffer read-modify-write.
3. Reject unproven overlaps. In particular a word atomic cannot safely share
   writable bytes with an ordinary incompatible path. A texture fence alone
   does not prove visibility through another Metal view or a buffer pointer.
   Preserve ordinary Direct3D alias and volatility rules. See the
   [resource binding specification](https://microsoft.github.io/DirectX-Specs/d3d/ResourceBinding.html).

The native cache carries the binding list, including read, write, texel-load
and atomic effects. Hardware/software selection never needs a recompile.
The build fingerprint includes Rust and Metal sources. Regenerate native
artifacts after changing the emitter. The metadata extensions retain the
older MSC layout and were tested against specific cached libraries. There
is no general compatibility claim for unknown producers.

## Reproduction

Run from the repository root with Xcode Metal tools. The differential test
also needs Metal Shader Converter. See the original [HLSL and DXIL
fixtures](../../crates/dxil-metal/src/native_dxil/fixtures) for the DXC
switches. The test signs the outer container when required.

```sh
export CARGO_BUILD_JOBS=2 CARGO_TARGET_DIR="$PWD/target" MTL_DEBUG_LAYER=1
export PORT_SHADER_CACHE="$CARGO_TARGET_DIR/typed-check/shaders"
export PORT_PSO_CACHE=off PORT_SHADER_CACHE_FALLBACK=0
export PORT_PSO_MANIFEST=0 PORT_SHADER_MANIFEST=0
host=aarch64-apple-darwin
cargo test -p dxil-metal --lib --target "$host" -- native_dxil::typed_buffer dispatch_descriptor_edge --include-ignored --test-threads=1 --nocapture
cargo test -p d3d12-metal --test gpu_native_typed_buffers --target "$host" -- --include-ignored --test-threads=1 --nocapture
PORT_SHADER_COMPILER=native PORT_SHADER_BACKEND=inprocess PORT_TEST_STRICT_WARP=1 \
  cargo test -p d3d12-metal --test gpu_buffer_views --target "$host" -- dxil_typed_views --test-threads=1 --nocapture
PORT_SHADER_COMPILER=native PORT_SHADER_BACKEND=cache-only PORT_TEST_STRICT_WARP=1 \
  cargo test -p d3d12-metal --test gpu_buffer_views --target "$host" -- dxil_typed_views --test-threads=1 --nocapture
cargo test -p dxil-metal --test gpu_typed_buffer_fallback --target "$host" -- --test-threads=1
```

The [Metal 4 suite](../../crates/d3d12-metal/tests/gpu_native_typed_buffers.rs)
uses fresh child processes and temporary cache directories. Run
`native_and_cache_only` alone for a converter-free check. Both native runs
must satisfy the CPU expectations. With no private inputs, the first native
dispatch closes its command list with two null slots. Only then does it
create the mapped SRV and writable Metal views. This exercises
[texture IDs reserved before recording](NATIVE_DESCRIPTOR_ADMISSION.md#views-created-after-recording).
For GPU validation, set `MTL_SHADER_VALIDATION=1` and
`MTL_SHADER_VALIDATION_REPORT_TO_STDERR=1`. Check [validator messages](https://developer.apple.com/documentation/xcode/validating-your-apps-metal-shader-usage)
on standard error even when the readbacks match. Repeat with
`PORT_TEXTURE_VIEW_POOL=0 PORT_ASYNC_COMMIT=1` to cover retained
source views and asynchronous commit. Native registration still reserves
IDs in this configuration.

These renderer tests allocate CPU-visible Metal buffers with UAV
permission so they can examine the guard bytes. The Windows comparison
uses separate default and staging resources.
The MSC comparison covers a subset of the authored cases. It compares a
common byte stream and checks nondeterministic atomic results by their
permitted sets. Normalized reads allow final-bit rounding differences.
Signed zero, finite float copies, integer data, destinations and guards
have exact checks.

MSC 4.0.1 on the tested M3 Ultra differed in two places. Software misses can
lose missing alpha, and mapped native misses can retain the mapping. The
software R32 compare-exchange fixtures also returned the old values without
updating their targets. The latter reproduced with the legacy high bits.
The reference test reports and recognizes only these specific results.
Set `PORT_TEST_STRICT_TYPED_MSC=1` to require the CPU answers from MSC too.
The strict WARP test compares the [recorded Windows
readback](../../crates/d3d12-metal/tests/fixtures/buffer_views.warp.txt).
Running it on a Mac does not establish Windows hardware behavior.

## Optional original inputs

`PORT_TYPED_BUFFER_MANIFESTS` accepts colon-separated portable PSO manifest
directories. The test checks the manifest and blobs read-only, identifies
compute recipes with PSV kind 10, translates the original shaders and builds
the supported PSOs with their original options. It reports declines and
unknown PSV kinds separately. This survey never dispatches those recipes.

`PORT_TYPED_BUFFER_CASES` accepts colon-separated directories of individually
reviewed programs and independent expected outputs. Only supply shaders
whose bindings, bounds and dispatch have been inspected. The small runner
supports fixed selections, bounded tables and optional root CBVs.

| File | Contents |
| --- | --- |
| `shader.dxil`, `root.bin` | Original shader container and matching serialized root signature |
| `uav.bin`, `uav.dxgi`, `expected.bin` | Initial bytes, decimal DXGI format and complete expected typed output |
| `srv.bin`, `srv.dxgi`, optional `srv.map` | Optional typed input and decimal low 12 mapping bits |
| `cbv.bin` or `cbv-SPACE-REGISTER.bin` | One constant buffer or a separate file per binding, padded to 256 bytes |
| `records.bin`, `expected-records.bin` | Optional second output, a structured UAV of four-byte records |
| `unordered.txt` | Optional first record and count in decimal. Only this interval may be permuted. Duplicates and all other bytes still matter. |
| `groups.txt` | Optional three decimal group counts, each 1 through 65535. Defaults to one group. |

The runner puts guards around each output and checks them on the CPU.
Keep private inputs and derived data outside version control. Passing these
vectors establishes only the inspected dispatches.

When supplied, these cases run first in each fresh process. The native
cache-only run delays creation of volatile typed views until after the
command list closes. The runner sets static descriptors before dispatch.
The log reports how many late descriptors used Metal texture IDs. The
producer and MSC runs create all views before recording the dispatch.

To compare older packaged libraries, set `PORT_TYPED_BUFFER_PREVIOUS_CACHE`
to an isolated copy of the cache root containing the original converter
namespace. Select only cases whose keys exist there and run
`compare_with_msc`. A third child blocks the converter, requires cache-only
entries with the legacy `Unrecorded` producer and compares their captured
outputs. For both reference paths the test translates the source separately
to determine bindings. Only the native replay consumes persisted native
binding metadata.

For example, point `manifest` at a private `ShaderCache/pso/pso_manifest`
and `cases` at one or more prepared vector directories. These commands
survey once and exercise the same inputs against both references.

```sh
export PORT_TYPED_BUFFER_CASES="$cases"
PORT_TYPED_BUFFER_MANIFESTS="$manifest" \
  cargo test -p d3d12-metal --test gpu_native_typed_buffers --target "$host" -- native_and_cache_only --ignored --test-threads=1 --nocapture
cargo test -p d3d12-metal --test gpu_native_typed_buffers --target "$host" -- compare_with_msc --ignored --test-threads=1 --nocapture
```

## Measured coverage

Xcode 27.3 compiled the generated MSL from 13 authored DXIL fixtures for
macOS 27 and iOS 26. Device execution here used an Apple M3 Ultra on
macOS 27.3 with Metal API validation. Fresh native compilation and a
separate cache-only process passed the following checks.

* Two starting offsets, seven component mappings for each of 44 advertised
  SRV formats, stores to all 40 writable formats and immediate readback
  through each of the 21 formats with typed UAV loads. Late replacements
  using any of the 19 store-only formats for a UAV load failed submission
  at both offsets. The renderer selected software views at one or both
  offsets for 41 SRV and 37 UAV formats. The selection depends on the device.
* One nonuniform indexed dispatch used a native view and a software view
  of the same word. All 64 lanes received distinct consecutive tickets.
  Four replacements after recording failed before any output changed,
  including an unused array element with the wrong format, an untagged
  entry, an altered address and an incompatible overlapping write.
* Six Windows WARP rows matched in full, including the alignment boundary,
  the texture width limit and mapped out-of-range reads.

Ten private cases exercised six original compute shaders. They covered a
bounded copy with two mappings, fills, scalar updates and four wave
compactions. The latter appended 64, 0, 25 and 105 records to a nonempty
output. The last used six groups. Both native runs and fresh MSC matched
the independently prepared outputs. Four previous cache entries also
matched across five of these cases. The tests use inspected inputs and
real Metal command lists. They establish no whole-frame or timing result.

A follow-up on the reserved texture ID implementation (`02037d55`) used
Metal API and GPU validation. Cache-only replay created all 12 typed views
in these ten cases after closing their lists. Each had a Metal texture ID.
All outputs and guards matched with the default settings and again with
`PORT_TEXTURE_VIEW_POOL=0 PORT_ASYNC_COMMIT=1`. After the renderer added
explicit residency for the copied source views (`03074b8a`), both the
authored and private runs passed under both settings with no validator
diagnostics on standard error.

Separately, two portable manifests yielded 1 of 1 and 104 of 130 built
compute pipelines declaring kind 10. Eight recipes with unknown resource
kinds were outside those counts. At `fbb9a84a` the compiler
declined 19 for group synchronization, one for wave control flow, four
for resource kind 1, one for a possibly live undefined value and one for
UAV flags. A built pipeline still needs compatible live bindings. There
was no dispatch sweep over these manifests.
