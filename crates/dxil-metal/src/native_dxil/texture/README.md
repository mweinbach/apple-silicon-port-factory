# DXIL Texture1D and Texture1DArray

Keep the logical dimension in `native_dxil::ResourceKind` from declaration
or SM 6.6 handle annotation through queue submission. The existing DXIL
v3 binding record uses the DXIL kind values 1 and 6 and the existing
component field. Its size and the descriptor table ABI are unchanged.
Readers that predate this extension reject the unknown tags. The v1 and v2
readers still accept their original kinds.

Metal 1D allocations cannot hold a mip chain. Native and mixed D3D players
allocate a height-one Metal 2D texture, or 2D array, including for a single
level. Allocation queries, placed textures, views, copies and UAV clears
must agree. The default converter path keeps its existing single-level
color allocations. Mipmapped and depth resources use the one-row layout
regardless of compiler. An external Metal caller must supply the one-row
layout for these native bindings.

The renderer checks the D3D dimension as well as the Metal representation.
A one-row D3D 2D view cannot satisfy a 1D binding. An array view with one
visible slice is still an array. Mip and slice indices are relative to the
view. Check all candidate slots again at submission, including on cache
hits. A successful translation or PSO link cannot establish that a live
heap satisfies the contracts.

## Coordinates and results

* `GetDimensions` returns width in x, array length in y when present, and
  SRV mip count in w. A mip past the view returns zero extents and the
  view's level count. Reading an unavailable DXIL result lane declines.
* Loads and full-mask UAV stores use row zero. A constant signed texel
  offset applies to x only. Integer array indices do not round or clamp.
  Metal out-of-range reads retain format defaults and view swizzles.
  Out-of-range stores have no effect. Null resources return all zeros
  and drop stores.
* Sample at y = 0.5 to keep linear filtering on the single row, even with
  V border addressing. Floating array indices round to nearest even and
  clamp to the exposed slice range. The slice is separate from the spatial
  offset and both gradients. Explicit derivatives are `(du/dx, 0)` and
  `(du/dy, 0)`. The fragment path also accepts implicit LOD and instruction
  bias under its existing derivative checks.
* Ordinary sampling needs a matching float or normalized view and a
  representable sampler. The renderer rejects nonzero sampler bias.
  Explicit gradients additionally record the zero-bias requirement.
  Nonzero resource minimum LOD, instruction clamps, dynamic offsets,
  gathers and typed atomics are outside this 1D path.

See the [DXIL instruction and resource definitions](https://github.com/microsoft/DirectXShaderCompiler/blob/main/docs/DXIL.rst)
and the [Direct3D functional specification](https://microsoft.github.io/DirectX-Specs/d3d/archive/D3D11_3_FunctionalSpec.htm)
for load, dimension query and sampler behavior.

## Reproduce

From the workspace root on a Metal 4 Mac, run the compiler and wire tests
and then the command-list harness. The latter uses private caches and
repeats the workload in a fresh cache-only process with fallback disabled.
Check the child output for a device, disk hits and zero reload conversions.

```sh
export CARGO_BUILD_JOBS=2 CARGO_TARGET_DIR="$PWD/target" MTL_DEBUG_LAYER=1
export PORT_SHADER_MANIFEST=0 PORT_PSO_MANIFEST=0
cargo test --locked -p dxil-metal --lib --target aarch64-apple-darwin -- texture1d --test-threads=1
cargo test --locked -p d3d12-metal --test gpu_native_bindings --target aarch64-apple-darwin -- --exact native_descriptor_submission --test-threads=1 --nocapture
```

The project-authored `fixtures/texture1d.hlsl` supplies the DXC rebuild
command. The dispatch checks exact words for mip and slice subviews,
trilinear LOD, both gradient directions, signed and unsigned UAVs, missing
channels, nulls and untouched subresources. It also changes descriptors
after recording to check that incompatible live views block submission.
