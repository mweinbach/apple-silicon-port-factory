# Native DXIL vertex and pixel stages

`dxil_metal::native_dxil::translate(&CompileRequest)` accepts original single-entry
DXIL vertex, pixel and compute programs. A graphics result contains the MSL,
source entry, logical resource accesses, optional optimization trace and
`ShaderReflection`. Use `translate_unoptimized` for a baseline,
`translate_with_passes` to select transformations or `inspect` for both
verified IR dumps. Create roots with `RootSignature::new_deferred`
for inspection. For execution, select `PORT_SHADER_COMPILER=native`, use
`ShaderPipeline::root_signature` and submit both stages together through
`ShaderPipeline::compile_graphics` with the renderer's preflight callback.
This keeps root conversion lazy and lets the renderer reject an incompatible
layout even on a cache hit. The default compiler policy is unchanged.

## Link and binding contract

* The exported Metal name is `reflection.function_name`. Defaults are
  `port_vertex` and `port_fragment`. An explicit `metal_function_name` becomes
  the exact library export. Native reflection has empty converter JSON and
  no function constants.
* DXIL signature IDs, row indices and relative columns address the entry
  metadata. The reader expands static arrays, checks register packing against the
  container signatures and preserves the signedness of each field. The linker
  still has to validate the actual VS/PS pair, layout, attachments and state.
  See the [DXC metadata definitions](https://github.com/microsoft/DirectXShaderCompiler/blob/main/include/dxc/DXIL/DxilMetadataHelper.h).
  When present, the [PSV runtime information](https://github.com/microsoft/DirectXShaderCompiler/blob/main/include/dxc/DxilContainer/DxilPipelineStateValidation.h)
  must agree on position, depth and sample frequency. A declared
  `SV_SampleIndex` requests a Metal sample ID even if the shader never reads it.
* Only IA fields appear in `StageInfo::Vertex.inputs`. Each name appends the
  decimal semantic index. Attribute `n` uses Metal `attribute(11 + n)` for
  `0 <= n < 20`. Resolve each name case-insensitively against the input layout,
  including its format, offset and step function. Bind the dynamic-stride
  vertex buffer at `6 + input_slot` for slots 0 through 23. Missing inputs fail.
* Vertex and instance IDs subtract the corresponding Metal base in unsigned
  arithmetic. Extended draw intrinsics read the bases themselves. No legacy
  draw uniform is required. Position uses `[[position]]`. User varyings use
  `[[user(pf_<lowercase semantic>_<index>)]]` with matching component type and
  width. The pixel input carries the interpolation mode. Integer varyings are
  flat. See the [D3D functional specification](https://microsoft.github.io/DirectX-Specs/d3d/archive/D3D11_3_FunctionalSpec.htm)
  and [Metal language specification](https://developer.apple.com/metal/Metal-Shading-Language-Specification.pdf).
* `SV_TargetN` uses color attachment N. Fragment reflection counts declared
  targets even in sparse layouts, sets bits by attachment index for signed
  and unsigned integer outputs, and reports discard instructions. The
  verifier checks that each returning path defines every declared output
  component. Some system outputs expressible in MSL may still fail renderer
  preflight.
* Keep the existing descriptor and sampler heap slots 0 and 1 reserved.
  Table addresses, constants and root descriptors come from the same root
  image at buffer 2 in both stages. Visibility and deny bits apply per stage.
  Static sampler indices retain their original order, including invisible
  entries. See [D3D root flags](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/ne-d3d12-d3d12_root_signature_flags).
* Pixel `Sample` and `SampleBias` share coordinate and view handling with
  the common texture emitter for 2D, 2D array, 3D, cube and cube array views.
  They use the sampler's stored bias, constant offsets where allowed and the
  optional view-relative instruction LOD clamp. DXC may set
  the tiled-resources flag solely for that clamp. Use resident, compatible
  views. Residency status reads stay unsupported. Check the final slots with
  `ResourceAccess::check_descriptor`, including its rejection of a nonzero
  resource-relative clamp. The descriptor alone cannot prove view type,
  aliasing, residency, lifetime or synchronization.

The stages reuse the common verifier and control-flow emitter. Coarse
derivatives broadcast one active lane's derivative across the quad. Fine
derivatives use the Metal derivative directly. Derivatives and implicit-LOD
samples decline a fallback block selector that could change lane convergence.
Unsupported cases include dynamic signature rows, unhandled system semantics,
partial output definitions, threadgroup storage, barrier opcode 80 and
unhandled interpolation or resource operations. The importer checks the subset
it executes and assumes valid DXIL for the remaining source-language rules.

Two reference differences in the shared texture code reproduced in
`native_dxil::tests::gpu::dispatch_against_reference` on the M3 Ultra. For
an unbound SRV, native returned zero dimensions and MSC reported 1×1 with
one mip. For explicit `SampleLevel`, native applied the sampler bias of +1
and MSC ignored it. Keep automatic selection for these cases gated pending
independent parity checks. The graphics draw below tests ordinary sampling
and `SampleBias`.

## Reproduce

Run tests serially in a private target directory.

```sh
export CARGO_TARGET_DIR="$PWD/target" CARGO_BUILD_JOBS=2 MTL_DEBUG_LAYER=1
export PORT_SHADER_CACHE="$PWD/target/test-shaders" PORT_SHADER_CACHE_FALLBACK=0
export PORT_REQUIRE_NATIVE_TESTS=1
cargo test -p dxil-metal --target aarch64-apple-darwin --lib -- native_dxil --test-threads=1
cargo test -p dxil-metal --target aarch64-apple-darwin --test native_dxil_graphics -- --test-threads=1 --nocapture
cargo test -p dxil-metal --target aarch64-apple-darwin --no-default-features --test native_dxil_graphics -- --test-threads=1
cargo test -p dxil-metal --target aarch64-apple-darwin --test native_dxil_graphics -- --ignored --exact offline_graphics_targets --test-threads=1 --nocapture
```

The linked test builds two metallibs, looks up the reflected exports,
links a Metal 4 PSO and compares every pixel of three 8×8 targets with a CPU
calculation. It covers direct and indexed draws with nonzero bases, including
a negative base vertex, two visible meanings of b0, a nonzero descriptor
offset, two static sampler entries, normal and null SRVs, interpolation with
unequal clip w, front face, discard, sampler and instruction bias, a LOD
clamp, signed texel offsets and quad derivatives. The optimizer narrows the
vertex constant load from four words to one. The same pixels must match with
optional passes disabled. A fresh cache-only child repeats the optimized
draws with no command-line tools, two disk hits and zero shader compiles.
These draws passed Metal API validation on an M3 Ultra. The offline test
compiled all six entries against the macOS, iOS and iOS Simulator 26 targets.
The additional texture shapes, sparse outputs and sample-frequency cases
have compiler coverage only. Mobile execution remains untested.

### Recorded shaders and pipelines

To survey an existing portable PSO manifest, point
`PORT_TEST_GRAPHICS_MANIFEST` at its directory containing `records.p2m` and
`blobs/`. The test reads the original stages and roots, counts unique
combinations with default compile options, and fails on malformed inputs.
Set `PORT_TEST_GRAPHICS_LIBRARIES=1` to build every accepted stage with the
native policy. The separate renderer test selects translatable VS/PS entries,
reports preflight refusals and copies accepted recipes and original blobs
into a temporary directory. It runs production prewarm and repeats in a
fresh cache-only child with no tools. The second process reads cached shader
libraries and metadata. Each process creates device pipelines from scratch.

```sh
export PORT_TEST_GRAPHICS_MANIFEST=/path/to/pso_manifest
PORT_SHADER_COMPILER=native PORT_TEST_GRAPHICS_LIBRARIES=1 cargo test -p dxil-metal --target aarch64-apple-darwin --test native_dxil_graphics -- --ignored --exact capture::original_graphics --test-threads=1 --nocapture
cargo test -p d3d12-metal --target aarch64-apple-darwin --test native_dxil_graphics_capture -- --ignored --exact recorded_dxil_graphics --test-threads=1 --nocapture
```

The table records an M3 Ultra run with Metal validation on the graphics
branch at `be092d5c`, including renderer `f4da11da` and the shared DXIL
texture and storage paths from `57dffbeb` and `0719c4fd`.
Stage counts use distinct DXIL shader and root combinations.
Triple counts include all unique VS, PS and root combinations, including
legacy inputs. Recipe counts retain layout and pipeline variants.

| Manifest digest | VS libraries | PS libraries | Triples translated | Recipes with both translations | Recipes linked and replayed |
| --- | ---: | ---: | ---: | ---: | ---: |
| `f90dc5b742aad6eaf4912fe28716b01d` | 68/155 | 416/603 | 253/702 | 304/780 | 273 |
| `cf4585e44ddabd32bbe67ab329c0a954` | 19/341 | 179/2010 | 66/2154 | 182/5647 | 2 |

All 682 accepted stage combinations compiled. Optional passes changed
16 in the first capture and 166 in the second. These counts measure
rewrites, without a timing claim. Common declines included descriptor arrays,
direct heaps and typed views on this revision. Renderer preflight declined
30 vertex format conversions and one incompatible target in the first
capture, then 174 vertex conversions and six blend states in the second.
All remaining recipes linked in both runs. Six recipes in the first capture
reused device pipelines within each run, leaving 267 new device compilations
in the first capture and two in the second. The cache-only processes reported
293 and two shader disk hits respectively, with zero shader compiles.

A separate local draw check used one original recipe from each manifest,
synthetic resources, the renderer's graphics pipeline constructor and a
direct Metal 4 encoder. Recipe `948dd23e9548f6ec323fbabc49921797` used
a vertex buffer and constant color on an RGBA16F target. Recipe
`7ff06b119ee7f92b5ad920c313db8375` sampled an R8 ramp and wrote an R8
target. Native and MSC runs each matched all 64 expected pixels per recipe.
The capture-specific input setup stays local. The committed survey and
prewarm commands stop before drawing. Full scenes remain untested.

### Regenerate the authored fixtures

Set `DXCOMPILER` to a compatible DXC shared library. The checked-in fixtures
were built with DXC 1.8 without a signing library. The native reader accepts
these unsigned test containers. The commands below use the repository driver.

```sh
mkdir -p target
clang++ -std=c++17 crates/dxil-metal/tools/dxc_compile.cpp -o target/dxc_compile
f=crates/dxil-metal/tests/fixtures/native_graphics
target/dxc_compile "$f.hlsl" "$f.vs.dxil" vs_6_6 VS -Qstrip_reflect
target/dxc_compile "$f.hlsl" "$f.ps.dxil" ps_6_6 PS -Qstrip_reflect
target/dxc_compile "${f}_images.hlsl" "${f}_images.ps.dxil" ps_6_6 PS -Qstrip_reflect
f=${f}_system
target/dxc_compile "$f.hlsl" "$f.vs.dxil" vs_6_8 VS -Qstrip_reflect
target/dxc_compile "$f.hlsl" "$f.ps.dxil" ps_6_6 PS -Qstrip_reflect
target/dxc_compile "$f.hlsl" "$f.empty.dxil" ps_6_6 NoColor -Qstrip_reflect
```
