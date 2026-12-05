# Dimension queries on a clamped direct heap view

A native DXIL fragment can select one `Texture2D<float4>` or
`Texture2DArray<float4>` for `GetDimensions` and another for a sample.
The selectors can coincide at submission. Check each selection separately.
The query uses the original view. The [sample](NATIVE_VIEW_LOD.md) still
needs its own image permission, sampler links and live sampler checks.

## What the query returns

D3D12 places the [resource minimum in the SRV](https://microsoft.github.io/DirectX-Specs/d3d/ResourceHeaps.html#deprecated-resource-properties).
Here [MostDetailedMip](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/ns-d3d12-d3d12_tex2d_array_srv)
is zero. For a view with `N` levels and integral minimum `m` strictly
between zero and `N`, the [Direct3D functional specification, §22.4.14](https://microsoft.github.io/DirectX-Specs/d3d/archive/D3D11_3_FunctionalSpec.htm)
distinguishes the count from the sizes.

| Requested level | Mip count | Width, height and applicable array size |
| --- | --- | --- |
| Below `m` | `N` | Unspecified. Native Metal returns the ordinary sizes. |
| `m` through `N - 1` | `N` | Sizes at that level in the view |
| Outside the view | `N` | Zero |

For example, reading just the count at zero and then the layer count
at `N - 1` consumes two defined results. A five-level, one-layer view
with a minimum of two gives five and one. Removing the first two mips
would change the count, level numbering and sampling footprint.

## Why the existing binding record suffices

The [texture verifier and emitter](../dxil-metal/src/native_dxil/texture.rs)
accumulate the following facts for each color SRV selection. The
[explicit sample](../dxil-metal/src/native_dxil/texture/explicit.rs) and
[gather](../dxil-metal/src/native_dxil/texture/gather.rs) paths also set
the sample bit.

| Verified use | `read` | `sampled` | `texel_load` |
| --- | --- | --- | --- |
| `GetDimensions` | yes | no | no |
| `TextureLoad` | yes | no | yes |
| Sample, comparison or gather | yes | yes | no |

A mixed row retains the union. Among these verified uses only a
dimension query can set the read bit alone. Every [native DXIL binding
encoding](../dxil-metal/src/wire/bindings.rs) that supports direct heaps
stores all three bits. Version 1 has no direct heaps. This also works on
cache replay without reconstructing the shader. An empty sampler list
alone proves nothing. Older sampled rows lacking the image permission
still decline a positive minimum. A future operation that reads a color
SRV must retain a distinct access contract or disable this inference.

[Recording](src/metal/native/record.rs) checks native DXIL provenance,
fragment stage and reflection, and the [exact query access fields](src/metal/native/view_lod.rs).
The selection must be uniform and unguarded. Only a proved, initialized
inline root word that stays fixed for the command can narrow a dynamic
selection. Otherwise every reachable slot in a finite span must pass.
SSA numbers carry no authority to merge or narrow rows.

[Submission](src/metal/native/validate.rs) checks the final managed write,
live generation, retained allocation, published Metal ID, mapping,
format, type, mip interval, slice interval and hardware minimum. The
view must be readable, sampleable, match the requested 2D or array type
and start at mip zero. Aliasing and placement checks cover the full
view. No sampler receives a limit from the query. A sample that reaches
the same slot still contributes its own minimum. A load there still
declines. Fractional, negative, nonfinite and empty minima retain their
existing refusals. This adds no table projection, compiler setting,
wire field or cache namespace.

## Reproduction

The [public HLSL](tests/fixtures/heap_dimensions.hlsl) includes the DXC
commands. The [tests](tests/gpu_native_bindings/view_lod/heap/dimensions.rs)
check signed inputs, both translation modes, independent selectors,
late copies, retries, matching and conflicting views, and invalid
reflection. A ranged query checks the required results and the native
choice for unspecified sizes separately. A one-layer 1024 × 128
[BC7 mode 5](https://learn.microsoft.com/en-us/windows/win32/direct3d11/bc7-format-mode-reference)
sRGB array tags levels zero, two and four in red and alpha. Each draw
checks every output pixel, row padding and the guest descriptor bytes.

On a Metal 4 Mac, run from the repository root. The offline test also
needs the iOS and Simulator Metal tools. The final test runs the draws
in fresh producer, loose cache and sealed cache processes. Check that
both players report disk hits, zero conversions and no loaded converter.

```sh
set -eu
work=$(mktemp -d)
export CARGO_BUILD_JOBS=2 CARGO_TARGET_DIR="$PWD/target"
export PORT_SHADER_CACHE="$work/shaders" PORT_PSO_CACHE="$work/psos"
export PORT_SHADER_CACHE_FALLBACK=0 PORT_SHADER_MANIFEST=0 PORT_PSO_MANIFEST=0
export PORT_SHADER_MANIFEST_FALLBACK=0 PORT_PSO_MANIFEST_FALLBACK=0
export MTL_DEBUG_LAYER=1 MTL_SHADER_VALIDATION=1
export MTL_SHADER_VALIDATION_ENABLE_ERROR_REPORTING=1
export MTL_SHADER_VALIDATION_REPORT_TO_STDERR=1 MTL_SHADER_VALIDATION_ABORT_ON_FAULT=1
run() {
  cargo test --locked -p d3d12-metal --test gpu_native_bindings \
    --target aarch64-apple-darwin -- --test-threads=1 --nocapture "$@"
}
unset PORT_SHADER_FINGERPRINT AW2_SHADER_FINGERPRINT
export PORT_SHADER_BACKEND=inprocess PORT_SHADER_COMPILER=native
run --include-ignored view_lod::heap::dimensions::
run --ignored --exact view_lod::heap::operations::offline
run --exact native_descriptor_submission
```
