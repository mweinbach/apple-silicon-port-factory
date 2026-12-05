# DXIL Texture1D and Texture1DArray

Keep the logical dimension in `native_dxil::ResourceKind` from declaration
or SM 6.6 handle annotation through queue submission. `Texture1d` and
`Texture1dArray` carry the existing `component: u32` and use DXIL kind
values 1 and 6. DXIL binding records from v3 onward can carry either kind.
The record version applies to the entire stage, including when a different
binding needs v4 UAV fields or a v5 root index. Record sizes and the GPU
descriptor layout are unchanged. Readers predating this extension reject
the unknown kinds. The v1 and v2 readers still accept their original kinds.

Both native DXIL and Metal Shader Converter use height-one Metal 2D textures
and arrays for D3D 1D resources. Metal 1D allocations cannot hold a mip chain.
Even with a single mip, binding a Metal 1D texture to the converter's shader
lost the source texels in the regression below. Allocation queries, committed
and placed resources, views, copies and UAV clears use the same one-row
layout for every compiler selection, including cache-only replay. An external
Metal caller must supply that layout for these native bindings.

The isolated draw creates the first singleton array views after closing
the command list. These use the renderer's shared native view IDs reserved
at list begin. The draw checks both a channel swizzle and a depth comparison
through the submitted views.

The renderer checks the D3D dimension as well as the Metal representation.
A one-row D3D 2D view cannot satisfy a 1D binding. An array view with one
visible slice is still an array. Mip and slice indices are relative to the
view. Check all candidate slots again at submission, including on cache
hits. The [descriptor selection rules](../arrays/README.md) can narrow
that set using a proven, initialized root word. Ordinary interval validation
rejects incompatible live candidates even when the shaders translated
and linked.

## Coordinates and results

* `GetDimensions` returns width in x, array length in y when present, and
  SRV mip count in w. A mip past the view returns zero extents and the
  view's level count, following the [Direct3D resource query rules](https://learn.microsoft.com/en-us/windows/win32/direct3dhlsl/resinfo--sm4---asm-).
  Reading an unavailable DXIL result lane declines.
* Loads and full-mask UAV stores use row zero. A constant signed texel
  offset in `[-8, 7]` applies to x only on reads. Integer array indices do
  not round or clamp.
  Metal out-of-range reads retain format defaults and view swizzles.
  Out-of-range stores have no effect. Null resources return all zeros
  and drop stores.
* Sample at y = 0.5 to keep linear filtering on the single row, even with
  V border addressing. Floating array indices round to nearest even and
  clamp to the exposed slice range. The slice is separate from the spatial
  offset and both gradients. Explicit derivatives are `(du/dx, 0)` and
  `(du/dy, 0)`. The fragment path also accepts implicit LOD and instruction
  bias under its existing derivative checks.
* Color sampling needs a matching float or normalized view. The
  [native sampler contract](../../../../d3d12-metal/NATIVE_SAMPLER_LOD.md)
  covers addressing, border, filter, bias, clamp and cache requirements.
  A line uses isotropic LOD even with an anisotropic sampler. Both implicit
  and explicit derivatives measure the longer spatial difference in texels
  at the first visible mip. The compiler adds the sampler bias before any
  instruction bias. `SampleLevel` adds the sampler bias to the given level.
  A nonzero bias needs verified packed limits.
* `Sample`, `SampleBias` and `SampleGrad` support an instruction minimum.
  Intersect it with the sampler and view limits before mip rounding. An
  empty interval reads outside the actual mapped view, preserving missing
  components. A null view still returns zero. A nonzero resource minimum
  needs the [per-view checks](../../../../d3d12-metal/NATIVE_VIEW_LOD.md)
  for eligible 2D and array fragment samples. Lines still reject nonzero
  resource minima, dynamic offsets and gathers.
* Stages sampling lines or volumes mark used samplers `DimensionAware`
  (wire kind 18, parameter 1). This proves that each lookup handles the
  actual dimension, including in a stage that also samples 2D images.
  Older libraries still decline effective anisotropy in such a stage.
  Preserve any legacy `zero_bias` requirement on import and re-export.
* `SampleCmpLevelZero` and fragment `SampleCmp` require an identity
  R32_FLOAT SRV on D32_FLOAT storage and a comparison sampler. Metal
  performs the depth comparisons at each filtered level. The native
  packed path blends those comparison results. A per-instruction minimum
  on the comparison still declines. Ordinary samples and loads on that
  same comparison view may read red only.
  Depth bindings without the comparison contract are outside this path.
* The existing 32-bit interlocked operations require a live matching
  R32_SINT or R32_UINT UAV with atomic usage. Check the physical view
  as well as the logical dimension. An out-of-range atomic returns zero
  and leaves storage unchanged.

See the [DXIL instruction and resource definitions](https://github.com/microsoft/DirectXShaderCompiler/blob/main/docs/DXIL.rst)
and the [Direct3D functional specification](https://microsoft.github.io/DirectX-Specs/d3d/archive/D3D11_3_FunctionalSpec.htm)
for load, dimension query and sampler behavior. The texture functions in
the [Metal Shading Language specification](https://developer.apple.com/metal/Metal-Shading-Language-Specification.pdf)
define out-of-range reads and writes for coordinates, slices and mip levels.

## Reproduce

From the workspace root on a Metal 4 Mac, run the compiler, wire and
command-list tests serially. The sealed test also needs the offline Metal
compiler from Xcode. It seals a private portable inventory, activates it
in a new process with empty home and tool paths, prewarms four destination
pipelines and checks the same GPU results with zero shader conversions.
The ordinary descriptor test covers fingerprint-based reload separately.
The last command checks the default producer on single-mip color resources
and needs an installed Metal Shader Converter.

Keep API and GPU validation enabled for the descriptor readbacks. Run the
separate archive test with API validation alone. On the tested M3 Ultra,
GPU instrumentation changed the serialized archive header to `cf fa ed fe`.
The archive reader requires the universal container header `cb fe ba be`.
The same sealed inputs passed that check with instrumentation off.

```sh
export CARGO_BUILD_JOBS=2 CARGO_TARGET_DIR="$PWD/target" MTL_DEBUG_LAYER=1
export MTL_SHADER_VALIDATION=1 MTL_SHADER_VALIDATION_ABORT_ON_FAULT=1
export MTL_SHADER_VALIDATION_ENABLE_ERROR_REPORTING=1 MTL_SHADER_VALIDATION_REPORT_TO_STDERR=1
export PORT_SHADER_CACHE="$CARGO_TARGET_DIR/line-shaders" PORT_PSO_CACHE="$CARGO_TARGET_DIR/line-psos"
export PORT_SHADER_CACHE_FALLBACK=0 PORT_PSO_CACHE_FALLBACK=0
export PORT_SHADER_MANIFEST=0 PORT_PSO_MANIFEST=0
export PORT_SHADER_MANIFEST_FALLBACK=0 PORT_PSO_MANIFEST_FALLBACK=0
cargo test --locked -p dxil-metal --lib --target aarch64-apple-darwin -- texture1d wire::bindings --test-threads=1
cargo test --locked -p d3d12-metal --test gpu_native_bindings --target aarch64-apple-darwin -- --exact native_descriptor_submission --test-threads=1 --nocapture
MTL_SHADER_VALIDATION=0 cargo test --locked -p d3d12-metal --test gpu_native_bindings --target aarch64-apple-darwin -- --ignored --exact texture1d::sealed::reload --test-threads=1 --nocapture
cargo test --locked -p d3d12-metal --test gpu_native_bindings --target aarch64-apple-darwin -- --ignored --exact texture1d::single_level_converter --test-threads=1 --nocapture
```

The project-authored `fixtures/texture1d.hlsl`, `lines_ps.hlsl`,
`lines_depth.hlsl` and `lines_atomic.hlsl` include DXC rebuild commands.
For these local DXC builds without the Windows validator, the container
checksum at bytes 4 through 19 was filled with the repository's
`hash::dxbc_checksum` over the bytes starting at 20. The tests compare
exact words for mip and slice subviews, trilinear LOD, both gradient
directions, missing channels, nulls, comparison filtering, integer atomics
and untouched subresources. Changing descriptors after recording checks
that incompatible live views block submission.

For a private original corpus run `native-coverage --json MANIFEST` before
and after the change. Compare translation results by portable recipe key
with the same records hash. To isolate newly accepted recipes, copy each
original frame using its reported wire offset and framed byte count, plus
the referenced blobs, into a private manifest. Run
`native-coverage --pso --require-all --json PRIVATE_MANIFEST` on that set.
This measures translation and device linking. Report actual submissions,
input provenance and output comparisons separately.

## Scope of the original-input check

Across two private captures with 7,750 original recipes, the initial 1D
change alone added 185 translations (183 graphics and two compute).
None of the previously translated recipes regressed. This comparison
uses the same records on both builds. Later compiler work changes the
totals, so count the difference on the same baseline when repeating it.

On M3 Ultra, a separate probe ran both original compute pipelines and
two recorded graphics configurations of one original vertex/fragment
pair. It supplied synthetic descriptors, constants and inputs. Changing
one 1D source texel affected every case. A fresh player reproduced both
inputs byte for byte from each sealed inventory. Compared with Metal
Shader Converter, the integer and draw outputs matched exactly. The
maximum absolute difference across the floating outputs was below
`1.2e-7`. The originals exercised non-array resources. The array,
comparison and atomic checks above use project-authored shaders.
These results do not establish scene parity or change compiler selection.
