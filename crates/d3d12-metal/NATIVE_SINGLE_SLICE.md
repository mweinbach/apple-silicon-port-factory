# Reading a single 2D image through an array binding

A native DXIL [vertex](NATIVE_VERTEX_ARRAY.md), fragment or compute shader
can declare a fixed `Texture2DArray` SRV and receive a tracked `Texture2D`
view of one image. For ordinary color reads the renderer can give that
shader a real Metal array with one layer. Other consumers keep the
original descriptor.

This interpretation is a compatibility choice. Direct3D distinguishes
the [2D](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/ns-d3d12-d3d12_tex2d_srv)
and [array](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/ns-d3d12-d3d12_tex2d_array_srv)
descriptions. Its [validation messages](https://learn.microsoft.com/en-us/windows/win32/api/d3d12sdklayers/ne-d3d12sdklayers-d3d12_message_id)
include an SRV dimension mismatch (940). The renderer warns once for
vertex projections and separately for fragment or compute projections.
Comparing with a matching one-layer array tests this interpretation.
It cannot establish a portable Direct3D result for the mismatch.

## Layer and channel values

The shader keeps its original coordinates, layer and mip. A load from
layer zero reads the image. Any other integer layer, including a negative
value converted to unsigned, is outside a one-layer view.
[Direct3D texel loads](https://learn.microsoft.com/en-us/windows/win32/direct3dhlsl/ld--sm4---asm-)
and [Metal texture reads](https://developer.apple.com/metal/Metal-Shading-Language-Specification.pdf#page=239)
return zero for stored components outside the view and the format
defaults for missing components. With identity mapping, an out-of-range
`R32_UINT` read yields `(0, 0, 0, 1)`. A four-channel integer texture
has a stored alpha and yields `(0, 0, 0, 0)`. A component mapping still
belongs to the view. Bounds and dimension queries use the actual view.

[Sampling](https://learn.microsoft.com/en-us/windows/win32/direct3dhlsl/sample--sm4---asm-)
rounds a floating layer to nearest even and clamps it to the available
range. For a one-layer view this selects layer zero. A shader can sample
and load from the same SRV. Keeping the real array lets the existing
shader apply each rule independently, including on cache hits.

## Admission and lifetime

* The exception covers a fixed, singleton, read-only color SRV in a
  root table with a load or a sample. Sampling also requires a sampleable
  format and the ordinary sampler checks. The **layer** may vary.
  A dynamic **descriptor selection**, comparison, write,
  atomic, depth plane or multisample access cannot request this view.
  Matching array descriptors continue through ordinary admission.
  A row with an [inactive read guard](NATIVE_INACTIVE_SRVS.md) still
  requires its existing exclusion proof for a dimension mismatch.
* Recording reserves a private root address. Submission resolves the
  final [volatile descriptors](https://learn.microsoft.com/en-us/windows/win32/direct3d12/root-signature-version-1-1).
  The exact managed write or copy must identify a live single-image 2D
  allocation and a default or explicit 2D view. The original mip range,
  numeric format, plane and component mapping must agree with the physical
  view. Vertex array projections require zero minimum LOD. Other stages
  can use nonzero minima only under the separate
  [resource minimum checks](NATIVE_VIEW_LOD.md).
* A [Metal texture view](https://developer.apple.com/documentation/metal/mtltexture/maketextureview%28pixelformat%3Atexturetype%3Alevels%3Aslices%3A%29)
  shares that allocation, format, mip interval and swizzle. The queue
  checks the sibling and pool visibility. Placement and read/write
  conflicts still refer to the original allocation and subresources.
  The queue retains the views, storage and private arguments through
  completion.
* Only affected root parameters get private tables. Copy only admitted
  entries and replace only the selected texture IDs. Separate parameters
  may refer to the same heap slot with different types. Incompatible
  ordinary uses of one private slot fail. Retries restore the templates
  even when a replacement disappears.
* Compute uses the same private root for a direct dispatch and as the
  template for [indirect or predicated dispatch](NATIVE_SINGLE_CUBE.md).
  The GPU still determines the work and patches the specified constants.
  A single cube can share the table. Each
  replacement needs its own proof. A guarded indexed compute range
  cannot share a copied table. The full projected image participates in
  the normal overlap checks.
* An [indexed draw](NATIVE_INDEXED_DRAW.md) keeps its directory tags,
  indirect constant patches and GPU reports. When a guarded range shares
  a projected table, require an actual sparse directory for that range.
  Its lookups still use the original live publications. Leave the range
  out of the ordinary copy so no unwritten slot needs to be read.

## Direct dispatch capture and replay

The recorder keeps the original D3D write, view, slot and image. A
projection requires a tracked source write. On load, validate the D3D and
physical descriptions against each other and reconstruct the fixed access
from the original DXIL. A cube and a one-layer SRV can both require private
views. A separate inactive read still needs its own predicate, checked
against the captured bytes.

`d3d12-replay --dispatch FILE --inspect` reports
`single_slice_projection=true` when the array read requires a one-layer
view. Use `--native` for comparison. Readback and repeated timing require
the exact checked native artifact in this case. Recorded, linear and
substitute kernels cannot consume the mismatch. A capture with only a
proven inactive read retains its existing replay choices. Bytes recorded
from a mismatched dispatch are observations. A matching reference view
provides an independent control for the chosen interpretation.

## Public checks

On a Metal 4 Mac with the offline tools, run these from the repository root.
The submission test creates private caches, builds the public fixtures,
and repeats the checks in loose and sealed cache-only processes.

```sh
export CARGO_BUILD_JOBS=2 MTL_DEBUG_LAYER=1 MTL_SHADER_VALIDATION=1
export MTL_SHADER_VALIDATION_ENABLE_ERROR_REPORTING=1
export MTL_SHADER_VALIDATION_REPORT_TO_STDERR=1 MTL_SHADER_VALIDATION_ABORT_ON_FAULT=1
cargo test --locked -p d3d12-metal --lib --target aarch64-apple-darwin \
  -- metal::native::slice:: --test-threads=1
cargo test --locked -p d3d12-metal --test gpu_native_bindings --target aarch64-apple-darwin \
  -- --exact native_descriptor_submission --test-threads=1 --nocapture
```

For the focused [draw](tests/gpu_native_bindings/slice.rs) and
[dispatch](tests/gpu_native_bindings/slice/compute.rs) tests, select
`PORT_SHADER_COMPILER=native`, `PORT_SHADER_BACKEND=inprocess` and
`--ignored --exact slice::physical` on the same test binary. With the
reference converter installed, select `PORT_SHADER_COMPILER=msc` in
a separate run to check the matching one-layer, two-layer and swizzled
array controls. The [fixture source](tests/fixtures/single_slice.hlsl)
includes a shader that samples and loads the same four-channel view.
Other draws read the original image through another parameter and a
neighboring slot across a hole. The test also checks late copies, invalid
publications, overlapping placements, retries, indexed faults and
release behind a fence.
The [compute fixture](tests/fixtures/single_slice_cs.hlsl) uses layers
−1, 0 and 1. It checks dimensions, samples, loads and the independent
2D binding on both direct and indirect dispatch. A rejected batch
retries with a real two-layer array.

With the reference converter available, run the [capture test](tests/gpu_native_bindings/slice/compute/replay.rs)
in a fresh process. It observes the mismatched recording and discards it
before submission. A legal one-layer dispatch supplies the expected bytes.
The test restores the original 2D description on the same image for native
replay and timing. It checks shared and conflicting slots, missing tracking
and disagreement between the two descriptions.

```sh
cargo test --locked -p d3d12-metal --test gpu_native_bindings --target aarch64-apple-darwin \
  -- --ignored --exact slice::compute::replay::projected_capture --test-threads=1 --nocapture
```
