# Sampling a BC1 array through a direct heap line binding

An executed `Texture1D` access to a `Texture2DArray` SRV has no portable
Direct3D sample value. Microsoft tests for this [dimension mismatch](https://learn.microsoft.com/en-us/windows-hardware/test/hlk/testref/a4663f21-fd2e-49e5-8b52-9d3b31c0f3ed)
and assigns [GPU validation message 940](https://learn.microsoft.com/en-us/windows/win32/api/d3d12sdklayers/ne-d3d12sdklayers-d3d12_message_id)
to the SRV error. The renderer warns once when preparing the compatibility
view. A bound descriptor, a warning, or unchanged targets tell us nothing
conclusive about whether the sample executed.

## Choice of coordinates

The [DXIL](https://github.com/microsoft/DirectXShaderCompiler/blob/main/docs/DXIL.rst)
line sample supplies one spatial coordinate. We follow a concrete
interpretation of the missing dimensions. In [Metal Shader Converter](https://developer.apple.com/metal/shader-converter/)
4.0.1, `--forceTextureArray` translates the sample in the
[fixture](tests/fixtures/heap_line.hlsl) to a typed 2D array sample at
`(u, 0.5)` with array index zero. This selects the **first layer exposed by
the SRV**. Halfway up the image, linear filtering can combine two rows.
The rows, layers and mip levels may all contain different data.

Inspect the generated AIR with the converter and Xcode tools on the path.
Follow the first `air.sample_texture_2d_array` call back to the construction
of its coordinates and check its separate integer layer operand.

```sh
work=$(mktemp -d)
metal-shaderconverter --forceTextureArray -o "$work/array.metallib" \
  crates/d3d12-metal/tests/fixtures/heap_line.ps.dxil
xcrun metal-objdump -ml -d "$work/array.metallib"
```

[Native line sampling](../dxil-metal/src/native_dxil/texture/README.md)
already uses a Metal 2D image at the same coordinates. We bind a
[texture view](https://developer.apple.com/documentation/metal/mtltexture/maketextureview%28pixelformat%3Atexturetype%3Alevels%3Aslices%3Aswizzle%3A%29)
of that layer, preserving all visible levels, width, height, format,
sRGB decoding and swizzle. The original shader and [native sampler
rules](NATIVE_SAMPLER_LOD.md) still determine filtering, offsets and LOD.
The converter supplies independent evidence for the coordinates and
layer. Numerical agreement depends on the operation and sampler.

## When the renderer can bind this view

* Ordinary direct or indexed draws must use a native DXIL fragment stage
  sampling a float line through the resource heap. Exclude nonuniform
  selectors, guarded accesses, texel loads, comparisons and writes.
  Indirect, predicated and separate emulation paths retain their checks.
* Every directly indexed resource across both stages must have a single
  known slot. Each fragment sampler must also be known and use the
  dimension-aware sampler contract. The proof accepts a literal index or
  an exact selection from initialized inline root constants. Conflicting
  direct roles for one slot within a draw keep ordinary admission.
* [Direct heap descriptors are volatile](https://microsoft.github.io/DirectX-Specs/d3d/HLSL_SM_6_6_DynamicResources.html).
  Recording reserves a private resource heap address. Draws can share
  it when the original heap generation and common slot roles agree.
  Each submission attempt copies only reachable direct entries while
  validating the live heap. Only the selected texture ID changes in the
  private copy. The original descriptor, other root tables and sampler
  heap keep their own meanings, including when a table uses the same
  physical slot as an array.
* The final tracked write or copy must identify an explicit readable
  `BC1_UNORM` or `BC1_UNORM_SRGB` 2D array SRV with zero minimum LOD.
  Check the owner, publication, typed view, parent, levels, slices,
  mapping, plane, usage and view pool visibility. Ordinary matching
  lines still use their original views. Unsupported mismatches remain
  subject to the existing rejection paths.
* The whole source range participates in overlap and placement checks.
  The queue retains the private heap and backing resources through
  completion. A failed check prevents submission. A retry must refresh
  the entries even if a genuine line has replaced the array.

## Reproduce the checks

Run from the workspace root on a Metal 4 Mac with the offline Metal tools.
Only the independent comparison needs Metal Shader Converter. It runs
the same authored DXIL in separate processes. The [reference](tests/gpu_native_bindings/texture1d/heap/reference.rs)
uses real Metal array arguments and the converter flag. The [native
draws](tests/gpu_native_bindings/texture1d/heap.rs) also check expected
colors and untouched readback padding. A blue stripe below the center
gives 1 with point filtering and 0.5 with linear filtering. Red identifies
the layer, and green changes with horizontal position and mip. The second
target checks an adjacent swizzled entry and the original array table.

```sh
work=$(mktemp -d)
export CARGO_BUILD_JOBS=2 MTL_DEBUG_LAYER=1 MTL_SHADER_VALIDATION=1
export MTL_SHADER_VALIDATION_ENABLE_ERROR_REPORTING=1
export MTL_SHADER_VALIDATION_REPORT_TO_STDERR=1 MTL_SHADER_VALIDATION_ABORT_ON_FAULT=1
export PORT_SHADER_CACHE="$work/shaders" PORT_PSO_CACHE="$work/psos"
export PORT_SHADER_CACHE_FALLBACK=0 PORT_PSO_CACHE_FALLBACK=0
export PORT_SHADER_MANIFEST=0 PORT_PSO_MANIFEST=0
export PORT_SHADER_COMPILER=native PORT_SHADER_BACKEND=inprocess
check_line() {
  cargo test --locked -p d3d12-metal --target aarch64-apple-darwin \
    --test gpu_native_bindings -- --ignored --exact "texture1d::$1" \
    --test-threads=1 --nocapture
}
check_line heap::direct >"$work/build.log" 2>&1
cat "$work/build.log"
check_line heap::reference::typed_array
(
  unset PORT_SHADER_COMPILER PORT_SHADER_TARGET
  export PORT_SHADER_BACKEND=cache-only
  export PORT_SHADER_FINGERPRINT=$(awk '/^namespace / {print $2}' "$work/build.log")
  check_line heap::direct
)
MTL_SHADER_VALIDATION=0 check_line sealed::heap_lines
```

Repeat the cache-only command with a fresh empty shader cache to see
the required cache miss. The direct test also checks unproved selection,
conflicting roles, a neighboring view minimum, a wrong sampler, missing
write tracking, overlapping placements, late copies, retry and retirement
behind a fence.

The sealed test builds the utilities offline and prewarms two destination
pipelines in a fresh player with empty home and tool paths. It verifies the
bundle and repeats the readbacks with zero shader conversions. Keep Metal
API validation enabled. On the tested M3 Ultra, GPU instrumentation changes
the serialized archive header and fails the normal archive integrity check.
Use both validation layers for the independent comparison and ordinary
cache-only readbacks.
