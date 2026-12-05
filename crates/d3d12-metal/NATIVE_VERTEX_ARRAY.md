# Vertex reads from a single 2D image

A fixed native DXIL `Texture2DArray` reader can receive a tracked
`Texture2D` SRV over one color image. The renderer binds a real one-layer
[Metal texture view](https://developer.apple.com/documentation/metal/mtltexture/maketextureview%28pixelformat%3Atexturetype%3Alevels%3Aslices%3A%29)
of the same storage in private arguments. This is a compatibility choice.
[Direct3D validation](https://learn.microsoft.com/en-us/windows-hardware/test/hlk/testref/a4663f21-fd2e-49e5-8b52-9d3b31c0f3ed)
diagnoses shader access with a mismatched dimension. No portable result
is claimed for that access.

The renderer warns once per process when it first prepares such a vertex
table. It names the stage key, register and space. A later check can still
reject the submission. Even on a successful draw, the shader may branch
around the read. The warning establishes neither execution nor a layer
value.

## What the renderer checks

* The [single-image rules](NATIVE_SINGLE_SLICE.md) require a fixed,
  singleton table SRV with an ordinary read. A varying layer is fine.
  Dynamic descriptor selection, comparison reads and guarded inactive
  reads cannot use this route. A dimension query alone is insufficient.
* At submission, the final tracked write or copy must still identify
  the live, readable, single-sample 2D allocation with exactly one
  image. The renderer checks the typed format, plane, mip interval and
  component mapping against the physical view. Sampling also needs format and
  sampler support. A vertex array projection requires zero resource
  minimum LOD, even when the SRV starts above mip zero. Matching array
  views retain their own [minimum LOD rules](NATIVE_VIEW_LOD.md).
* Only the texture ID changes in the private copy for this projection.
  The guest heap stays intact. Other readers of the same private slot
  must agree. The original placement and subresources still participate
  in overlap checks. The queue retains the storage, sibling and private
  arguments through completion. A retry resolves the current entry,
  including a replacement array or explicit null.

The shader keeps both its original layer expression and sampler.
[Array sampling](https://learn.microsoft.com/en-us/windows/win32/direct3dhlsl/sample--sm4---asm-)
rounds the layer to nearest even and clamps it to the view. For example,
two [`SampleLevel`](https://learn.microsoft.com/en-us/windows/win32/direct3dhlsl/dx-graphics-hlsl-to-samplelevel)
sites can use `z` and `z + 0.5` and reach different
layers in an ordinary array. Both select the sole layer in the projected
view. Integer [loads](https://learn.microsoft.com/en-us/windows/win32/direct3dhlsl/ld--sm4---asm-)
retain their bounds behavior, including missing-channel defaults.
Dimensions describe the selected mips and layer count. No compiler,
cache layout or policy change is required.

## Physical checks

Run from the repository root on a Metal 4 Mac with the offline tools.
Keep stderr and check that both validation layers start without reporting
faults. The [public shader](tests/fixtures/vertex_array.hlsl) makes the
vertex stage the only texture reader. The [draw test](tests/gpu_native_bindings/slice/vertex.rs)
checks both filtered samples, a load and dimensions in separate pixels
against explicit expected values. It covers real one- and two-layer
arrays, rebased and swizzled views, RGBA and single-channel defaults,
out-of-range loads, indirect constants, late copies, rejection and retry,
overlapping placements and release behind a fence.

```sh
export CARGO_BUILD_JOBS=2 MTL_DEBUG_LAYER=1 MTL_SHADER_VALIDATION=1
export MTL_SHADER_VALIDATION_ENABLE_ERROR_REPORTING=1
export MTL_SHADER_VALIDATION_REPORT_TO_STDERR=1 MTL_SHADER_VALIDATION_ABORT_ON_FAULT=1
cache=$(mktemp -d)
export PORT_SHADER_CACHE="$cache/shaders" PORT_PSO_CACHE="$cache/pso"
export PORT_SHADER_CACHE_FALLBACK=0 PORT_SHADER_MANIFEST=0 PORT_PSO_MANIFEST=0
bindings() {
  cargo test --locked -p d3d12-metal --test gpu_native_bindings \
    --target aarch64-apple-darwin -- --test-threads=1 --nocapture "$@"
}
PORT_SHADER_COMPILER=native PORT_SHADER_BACKEND=inprocess \
  bindings --ignored --exact slice::physical
PORT_SHADER_COMPILER=native PORT_SHADER_BACKEND=inprocess \
  bindings --ignored --exact view_lod::heap::operations::physical
bindings --exact native_descriptor_submission
```

The second test checks a matching array with a resource minimum, rejects
a 2D mismatch with a nonzero minimum and retries the same draw with a
zero minimum and a different base mip. The submission test builds
the fixtures and repeats them in fresh loose and sealed cache-only
processes. With the reference converter installed, repeat
`slice::physical` in a separate cache with `PORT_SHADER_COMPILER=msc`
and `PORT_SHADER_BACKEND=inprocess` for the matching array controls.
Only native draws exercise the mismatched binding.
