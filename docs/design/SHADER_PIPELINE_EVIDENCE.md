# Evidence for the native shader compiler proposal

This is a planning snapshot for the [compiler design](NATIVE_SHADER_PIPELINE.md).
The source reviewed was `28804e3b`. On 4 December 2026 the local machine was an
Apple M3 Ultra running macOS 27.3 (26C5047e), Xcode 27.3 (27C5035i), Metal compiler
32023.925 and Metal Shader Converter (MSC) 4.0.1. The experiments used private local
captures and a project-owned fixture. No game data is needed for the fixture.

## What the captures contain

I read two existing portable app inventories with `precompiled::Bundle::verify` and
[PortablePsoManifest](../../crates/dxil-metal/src/pso_manifest.rs) with blob verification
enabled. I cross-checked each manifest with the factory command below. Both manifests ended
cleanly and all 4,375 referenced blobs verified, counting each bundle separately. This
checks inventory integrity. It does not exercise the game or verify a code signature.

| Recorded input | Alan Wake 2 | Marvel’s Spider-Man 2 |
|---|---:|---:|
| Unique pipeline state object (PSO) recipes | 1,464 | 6,286 |
| Compute | 581 | 514 |
| Graphics | 780 | 5,673 |
| Mesh | 103 | 0 |
| Geometry / tessellation | 0 / 0 | 2 / 97 |
| Distinct compute root signatures | 6 | 1 |
| Legacy compute, shader model 5.0 | 8 | 0 |
| DXIL compute | 573 at 6.5 | 514 at 6.6 |

Each compute recipe here has distinct shader bytes. No original DXIL compute hash occurred
in both sets. Recipes count recorded pipeline descriptions. They can include startup or
unused permutations, omit other levels and settings, and carry no execution frequencies.
In particular the current recipe codec has no full ray-tracing state-object record.

For identification, the portable recipe digests were `f90dc5b742aad6eaf4912fe28716b01d`
and `cf4585e44ddabd32bbe67ab329c0a954` in table order. To inspect another capture, set
`CACHE` to its `Contents/Resources/ShaderCache` directory and run

```sh
cargo opsdb -- pso-prewarm --pso-manifest "$CACHE/pso/pso_manifest" --inspect --verify-blobs --json
```

### What the DXIL actually uses

I read the [DXBC container](../../crates/dxil-metal/src/dxbc.rs) and root metadata, then
disassembled all 1,087 DXIL compute inputs with DXC (`IDxcCompiler3::Disassemble`).
A preliminary LLVM 19 `llvm-dis` run rejected a layout in the second set with
`Invalid ABI alignment, i8 must be naturally aligned`. All instruction counts below
use the successful DXC pass. Each row counts shaders with a feature at least once.
Rows can overlap. The eight legacy shaders are outside this table.

| Feature | Alan Wake 2 | Spider-Man 2 |
|---|---:|---:|
| Texture operation | 492 | 413 |
| `textureLoad` / `textureStore` | 414 / 432 | 283 / 361 |
| `sampleLevel` | 373 | 163 |
| Phi node | 470 | 266 |
| `barrier` | 82 | 91 |
| Wave or quad call | 107 | 6 |
| Typed buffer declared in `PSV0` | 1 | 130 |
| Unbounded range declared in `PSV0` | 69 | 0 |
| Direct resource heap permitted by the root signature | 0 | 514 |
| `createHandleFromHeap` call | 0 | 4 |

The last row agrees with the union of the direct resource and sampler feature bits.
A table access through `createHandle` or `createHandleFromBinding` can still use a
dynamic index. Treating all 510 remaining shaders as fixed-slot would also be wrong.

### A shortlist for the first importer

| Cumulative capability in the static filter | Alan Wake 2 | Spider-Man 2 | Both |
|---|---:|---:|---:|
| Constant, raw and structured buffers only | 41 | 16 | 57 |
| Also allow basic 2D load/store and dimensions | 108 | 109 | 217 |
| Also allow explicit LOD sampling | 289 | 153 | 442 |

Thus 385 additional candidates involve ordinary 2D textures, of which 225 use
`sampleLevel`. Of the 442 candidates, 262 contain phi nodes. This suggests implementing
branch merges early. **The shortlist describes input complexity.** Only execution can
establish correctness and time saved.

To reproduce the filter, deduplicate `PsoRecipe::Compute.cs_hash`, read the original blob
and exclude legacy token streams. Count actual calls in disassembly, ignoring comments
and declarations. Use the family name after `dx.op.` and before any type suffix.

1. Require single-register `PSV0` ranges. Allow CBVs, raw or structured SRV/UAVs without
   counters, ordinary samplers, and 2D SRV/UAV textures. Require an output store.
2. Exclude group-shared globals, atomic operations, half or double types and feature bits
   outside `64UAVs` and `TypedUAVLoadAdditionalFormats`. The latter bit still requires
   checking the actual view format before accepting a translation.
3. Allow only these DXIL call families. Classify by whether a 2D texture is present and
   whether `sampleLevel` is called.

```text
createHandle  createHandleFromBinding  annotateHandle  cbufferLoadLegacy
threadId  groupId  threadIdInGroup  flattenedThreadIdInGroup
unary  unaryBits  binary  tertiary  dot2  dot3  dot4
rawBufferLoad  rawBufferStore  textureLoad  textureStore  getDimensions  sampleLevel
```

This filter does not validate individual math opcodes inside families, every LLVM
instruction, control-flow shape, aliasing, root layout, precision, samplers, robustness or
hardware support. A real importer must prove each one or explain why it declined.

## How much can we test with the existing converter?

I asked MSC to use [automatic linear layout](https://github.com/apple/game-porting-toolkit/blob/main/docs/metal-shader-converter/binding-model.md)
on every shortlisted shader. This puts descriptors directly in a flat argument buffer.
It provides a control for measuring the effect of one fewer table lookup with the same
converter. The CPU has to construct that buffer and preserve the original binding behavior.

For each original compute blob, call [`compile_uncached`](../../crates/dxil-metal/src/compiler.rs)
with no explicit root signature, `ignore_embedded_root_signature = true` and the compute
stage. The target here was Apple9 and macOS 27. Compare the distinct reflected triples
(resource class, space, register) against `PSV0`. Require nonempty reflection and no
duplicate reflected triples. Load the library and use the project's pipeline cache to
create a compute PSO through Apple's Metal 4 compiler with Metal API validation on.

| Automatic layout | Alan Wake 2 | Spider-Man 2 |
|---|---:|---:|
| Selected / converted | 289 / 289 | 153 / 153 |
| Matching register sets | 289 | 153 |
| Metal 4 PSOs created | 289 | 153 |
| Game shaders dispatched in this test | 0 | 0 |

This is a useful pool for replay experiments. A matching register set does not verify
descriptor contents, view semantics, synchronization, remapping cost or outputs. No
automatic DXIL-to-MSL importer was used in this test.

## Can handwritten MSL and linear MSC use the same fixture inputs?

**Both worked for the sampler fixture.** I adapted the project’s
[static sampler fixture harness](../../crates/dxil-metal/tests/gpu_static_samplers.rs) in a
scratch build. I compiled its original DXIL with MSC, and separately hand-wrote the
following equivalent MSL for the [fixture HLSL](../../crates/dxil-metal/tests/fixtures/static_samplers.hlsl).
I wrote MSL only for this project-owned fixture. No game shader was replaced.

```metal
#include <metal_stdlib>
using namespace metal;
struct TexSlot { ulong unused; texture2d<float> tex; ulong meta; };
struct SamplerSlot { sampler state; ulong unused; ulong meta; };
struct Root { constant TexSlot* textures; device float4* results; constant SamplerSlot* samplers; };
static_assert(sizeof(TexSlot)==24 && sizeof(SamplerSlot)==24 && sizeof(Root)==24, "layout");
template<uint s0, uint s1> inline void run(constant Root &r, uint i) {
    float2 uv(-1.0f + (float(i) + 0.5f) / 16.0f * 3.0f, 0.5f);
    r.results[2*i]   = r.textures[0].tex.sample(r.samplers[s0].state, uv, level(0));
    r.results[2*i+1] = r.textures[0].tex.sample(r.samplers[s1].state, uv, level(0));
}
kernel void table_order(constant Root& r [[buffer(2)]], uint i [[thread_position_in_grid]]) {
    run<0,1>(r,i);
}
kernel void static_order(constant Root& r [[buffer(2)]], uint i [[thread_position_in_grid]]) {
    run<1,0>(r,i);
}
```

Build the test library with

```sh
xcrun -sdk macosx metal -std=metal4.0 -mmacosx-version-min=27.0 -fno-fast-math -c sampler.metal -o sampler.air
xcrun -sdk macosx metallib sampler.air -o sampler.metallib
```

For each root signature in the harness, encode the original texture table, root output
pointer and sampler table with `TopLevelArgumentBuffer`. Make all resources resident.
Create each PSO through `PipelineCache::compute_pipeline_from_function` and bind the root
image at index 2 of an `MTL4ArgumentTable`.

For the linear MSC control, compile the same fixture without the root signature. Use the
reflected byte offsets to fill four 24-byte descriptors. Copy the texture entry. Expand
the output address from the root image into a buffer descriptor with the known allocation
length. Look up each sampler by register in the declared static order or index the ordinary
table. Bind this 96-byte image at the same index in place of the 24-byte root image.
This adapter is specific to the fixture.

Dispatch one group of 16 threads per case through the Metal 4 queue. Check every output
after completion. As negative controls, run the opposite MSL entry point and separately
reverse the sampler inputs to the linear adapter. Metal API validation was enabled.

| Source layout | CPU agreement per path | Bitwise agreement across all three paths | Wrong-order mismatches per control |
|---|---:|---:|---:|
| Descriptor table in register order | 32 / 32 float4 | 32 / 32 | 16 / 32 |
| Static samplers declared in reverse order | 32 / 32 float4 | 32 / 32 | 16 / 32 |

The handwritten kernel reused the existing descriptor layout. The flat mapping preserved
the result while increasing the bytes in the top-level image. Both order checks detected
errors. Automatic DXIL lowering, general bindless behavior, full command-list integration,
speed, other GPU families and iOS remain untested by this experiment.

## Baseline test conflict

I ran these existing tests in the unchanged runtime with Metal API validation enabled.

```sh
export MTL_DEBUG_LAYER=1
cargo test -p dxil-metal --test gpu_static_samplers --test gpu_typed_buffer_fallback \
  --target aarch64-apple-darwin -- --test-threads=1 --nocapture
cargo test -p d3d12-metal --lib --target aarch64-apple-darwin -- \
  typed_buffer_software_fallback_for_rgb32_and_oversized_views --test-threads=1 --nocapture
cargo test -p d3d12-metal --test gpu_buffer_views \
  --target aarch64-apple-darwin -- --test-threads=1 --nocapture
```

The first two commands passed eight tests and one test respectively. The third passed
one of three on both runs. Two [integration assertions](../../crates/d3d12-metal/tests/gpu_buffer_views.rs)
conflict with the current [view implementation](../../crates/d3d12-metal/src/metal/views.rs).

- The oversized-view test requires a nonzero native texture ID and a clamped range.
  The software path retains the larger range and sets that ID to zero.
- The invalid-format test expects rejection of DXGI format 29. The runtime has an sRGB
  software encoding for it.

Before using these cases to judge a compiler, establish the allowed SRV and UAV behavior
separately with native Direct3D reference checks. Verify last valid and first invalid
accesses, channel mapping and conversion by readback. Keep invalid cases failing where
the API requires it. The proposal leaves these tests and the implementation unchanged.

## Why fresh gameplay profiles come first

One historical local Spider-Man 2 report from 2 December, frames 3700–5099, recorded
5.70 ms/frame of compute encoder duration. Its largest compute entry averaged about
61 dispatches per frame. Other windows were CPU-limited. That earlier aggregate cannot
identify the cost of a particular shader or establish current performance. Use the
[current frame profiler](../../crates/port-loader/src/frame_breakdown.rs) with fixed scene
windows and full recipe IDs. No fresh gameplay benchmark or speedup is claimed here.
