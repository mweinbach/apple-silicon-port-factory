# Linked Direct3D graphics on Metal 4

A vertex translation and a pixel translation can each succeed and still fail to
link. The ordinary graphics path checks the original Direct3D interfaces,
selects a producer for the pair, validates the artifacts, and asks the Metal 4
compiler or archive for the actual render pipeline. The GPU tests also submit
draws and check their output.

## Selection, prewarm and diagnostics

`metal::pipeline::preflight_native_graphics(&GraphicsDesc)` checks the original
containers, both signatures, the input layout and portable fixed-function
state. This call needs no GPU or converter. The importers still check the
programs, resource declarations and interpolation. A successful preflight
alone gives no translation or rendering guarantee.

`PreparedGraphics` in `src/metal/pipeline/graphics/prepare.rs` supplies the live
descriptor and the expected device keys used for coverage. Both paths call
`ShaderPipeline::compile_graphics` with the same requests, root signature,
portable recipe key and layout check. The closure retains the checked layout
through selection. A native cache hit runs the same check.

| Compiler policy | Ordinary linked group |
| --- | --- |
| `msc` (opt-in) | Keeps the historical stage lookup, vertex fallback, null-fragment proof and v3 device key sequence. Historical entries can lack a producer tag. |
| `native` (default) | Requires native stages. A capability decline, invalid input, missing artifact or failed link is an error. |
| `prefer-native` | The shared compiler chooses both stages together. In exploratory mode only an explicit capability decline permits reference conversion. With a selection file, listed recipes require native and unlisted recipes use the reference path. |

`PORT_SHADER_COMPILER` selects this policy. `PORT_SHADER_BACKEND` independently
selects where compilation runs or restricts the process to cache reads. The
renderer never retries a single stage, falls back after a Metal error, or
combines different native importers. It verifies producers before fragment
elision. `NativeGraphicsError::Unsupported` maps to the shared capability
decline. `NativeGraphicsError::Invalid` maps to invalid input. Device and
encoder errors also propagate to the caller.

Use the **primary** portable recipe for selection. With lazy indirect command
buffers (ICBs), its flags are `lazy_icb=true, with_icb=false`. A later
`with_icb=true` record for the same description builds the ICB-capable Metal
variant from the same pair. With eager ICB support the primary flags are
`false, true`. This rule applies to recording, offline selection, live
creation, key prediction and archive replay. The native device key has its own
ABI domain and includes the actual stage producers and function names, stage
keys, resolved fetches, render state and applicable variant options. Shader
cache namespaces and portable recipe encoding remain owned by the shared
compiler and manifest code.

## Stage interface

* Read Direct3D inputs and outputs from the original container using
  `dxil_metal::signature`. The shared reader preserves raw masks, indices and
  packing. The renderer checks stage, semantic name (ASCII case-insensitive),
  semantic index, register, lanes, scalar type, overlapping declarations and
  required writes. The vertex stage must write a full float4 `SV_Position`.
  An optional PS may consume only a subset of the outputs.
* Set each function name to the actual Metal entry, use the matching stage
  and `StageInfo`, leave MSC JSON empty, and supply no MSC function constants.
  The production importers persist typed native bindings. When present, these
  records must match the producing importer. The handwritten control exercises
  an untyped entry. The graphics hazard and residency paths conservatively track
  possible buffer and texture accesses. They skip MSC reflection, legacy
  bytecode conversion, null-PS elision and speculative access narrowing.
* Use the resource heap, sampler heap and root argument image at Metal
  buffers 0, 1 and 2 respectively on both stages. Use Metal system inputs for
  draw IDs, with `needs_draw_params=false`. For the Direct3D IDs, subtract
  `base_vertex` from `vertex_id` and `base_instance` from `instance_id`.
  Vertex fetch still uses the original draw offsets.
* Reflect each IA input as its name followed by the decimal index, including
  zero. Reflected attribute `n` maps to `[[attribute(11 + n)]]` in
  `[[stage_in]]`, with `0 <= n < 20`. A D3D slot `s` uses dynamic-stride Metal
  buffer `6 + s`, with `0 <= s < 24`. The input layout can reorder semantics
  and use separate per-vertex and per-instance slots. Appended offsets advance
  independently per slot with the next format's alignment. Native fetch needs
  the declared input and a bound view. It accepts matching scalar categories
  and widths, plus R32 float pairs and triples expanded to float4. The latter
  fetch supplies zero for a missing Z component and one for a missing W.
* Ordinary varyings use `[[user(pf_<lowercase semantic>_<decimal index>)]]` with
  matching types and widths. The PS carries the original interpolation mode,
  including flat integer values. Position, render-target layer and viewport
  index travel as Metal built-ins. Primitive ID, facing and sample ID come
  from the rasterizer. Metal performs the final interface link.
* Map `SV_TargetN` to `[[color(N)]]`. Fragment reflection counts actual color
  outputs, sets bit N of `rt_index_int` for an integer output and records
  discard use. Depth and sample coverage do not count as color outputs.
  The fragment check accepts ordinary and conservative depth with a depth
  attachment. A shader coverage export requires a multisample pipeline.
  The shared `preflight_native_fragment(ps, blend, rtvs, dsv, samples, mask)`
  returns a `NativeFragment`. Its `validate` method checks the optional compiled
  PS against that contract. Mesh or emulation linkers must still check their
  own preceding stages, payloads, varyings and complete producer group.

See the [Direct3D functional specification](https://microsoft.github.io/DirectX-Specs/d3d/archive/D3D11_3_FunctionalSpec.htm)
for input assembly and sample coverage, the [D3D12 graphics PSO checks](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/ns-d3d12-d3d12_graphics_pipeline_state_desc)
for output compatibility and the [Metal shading language specification](https://developer.apple.com/metal/Metal-Shading-Language-Specification.pdf)
for stage attributes.

## Current limits

The ordinary linker handles line and triangle pipelines. Static partial sample
masks are supported across DXIL (ANDed with explicit `SV_Coverage` when
present), DXBC, null-PS pipelines (via a specialized `[[sample_mask]]`
utility fragment shader, including geometry, tessellation and mesh), and
single-sample raster-order views (ROVs) when `SampleMask & 1 == 0` (suppressing
RTV, DSV and ROV writes via early discard/return per D3D11.3 §15.4.1). The linker declines mixed
DXIL/DXBC pairs, unsupported system values or precision, width conversions
outside the tested fetch cases, non-unit instance rates, ROVs (in the
ordinary linker or with MSAA / conservative depth / explicit `SV_Coverage`), unbound color exports,
dual-source blend, unsupported logic operations and alpha-to-coverage. Individual importers can have stricter limits.
A float DXIL export to R32_UINT explicitly requires reference compatibility.
On the tested reference path a 0.5 red value arrived as `0x3f000000`. No
portable numeric conversion is inferred from that observation.

Encoder-only state is absent from the portable producer decision. Native
creation rejects conservative or unsupported line rasterization, forced sample
counts and depth bounds. Draws check topology, indexed strip restart, vertex
views, viewport/scissor counts, layered attachment lengths, sample counts and
programmable sample patterns. Indirect commands that replace vertex or index views need
separate fetch validation and are declined. The renderer cannot statically
prove shader-generated layer indices, indirect argument contents or every
runtime buffer access. Geometry, tessellation and mesh use separate group
hooks. Their helper stages need their own validated native paths.

## Reproduce

Run the tests serially on a Metal 4 Mac with the Metal compiler installed.
Private child processes keep the authored control, live producers and sealed
readers separate. With MSC installed, the default run includes the reference,
exploratory mixed and explicit selection comparisons. DXILConv enables the
additional same-bytecode legacy fallback comparison. An outer strict native
policy skips reference comparisons. Cache-only hosts can run the pure checks.

```sh
export CARGO_BUILD_JOBS=2 CARGO_TARGET_DIR="$PWD/target"
export PORT_SHADER_CACHE="$PWD/target/graphics-test/shaders"
export PORT_PSO_CACHE="$PWD/target/graphics-test/pso"
export PORT_SHADER_CACHE_FALLBACK=0
unset PORT_PSO_MANIFEST_FALLBACK PORT_SHADER_MANIFEST_FALLBACK
export MTL_DEBUG_LAYER=1
cargo test -p dxil-metal --lib --no-default-features --target aarch64-apple-darwin -- signature::tests --test-threads=1
cargo test -p d3d12-metal --lib --target aarch64-apple-darwin -- metal::pipeline::graphics::native --test-threads=1
PORT_REQUIRE_NATIVE_TESTS=1 cargo test -p d3d12-metal --test gpu_native_graphics --target aarch64-apple-darwin -- --test-threads=1 --nocapture
```

The project-owned HLSL and SM4/5 token streams exercise actual translators.
The handwritten `linked.metal` control uses sparse attributes in a private
test cache. A second version deliberately breaks one varying so that two
individually compiled functions must fail Metal linking. The controls cover
direct, indexed, indirect and counted indexed draws, root updates, offset
vertex and instance IDs, layer-relative subviews, depth, blending and replay.
The counted indexed test checks that the encoder used the GPU ICB path and
that its root update reached both stages.
The tests compare all 64 pixels of each 8×8 color result bitwise. The layered
test checks color and depth across four slices. For four-sample coverage,
samples zero and two must resolve to `[0.5, 0.5, 0.25, 0.5]` with each
conservative depth direction. The vertex-only case checks pipeline creation
and archive reuse. Archive tests build a fresh primary and ICB pair, reopen
it with strict hits and change the recipe digest to force key prediction.
Portable shader entries and device-local Metal archives are verified separately.

To rebuild the DXIL fixtures, use DXC in `tests/fixtures`. The repository's
`crates/dxil-metal/tools/dxc_compile.cpp` driver can also generate the unsigned
containers. Tests recompute the container checksum in memory.

```sh
for name in linked layered; do
  dxc -T vs_6_0 -E VS -validator-version 1.6 -Fo "$name.vs.dxil" "$name.hlsl"
  dxc -T ps_6_0 -E PS -validator-version 1.6 -Fo "$name.ps.dxil" "$name.hlsl"
done
dxc -T ps_6_0 -E PS -validator-version 1.6 -Fo samples.ps.dxil samples.hlsl
dxc -T ps_6_0 -E PS -validator-version 1.6 -DLESS=1 -Fo samples_less.ps.dxil samples.hlsl
```

For an owned local capture, set `PORT_TEST_GRAPHICS_MANIFEST` to the directory
containing `records.p2m` and `PORT_TEST_GRAPHICS_KEYS` to comma-separated
hexadecimal graphics recipe keys. Keep the writable cache paths above outside
the capture. This optional test links the selected pipelines, checks predicted
keys against the new device index and reopens the archive without compiling.
It does not issue the original scene's draws.

```sh
PORT_SHADER_COMPILER=native PORT_SHADER_BACKEND=inprocess \
  cargo test -p d3d12-metal --lib --target aarch64-apple-darwin -- \
  captured_graphics_links_and_archive_keys --ignored --test-threads=1 --nocapture
```
