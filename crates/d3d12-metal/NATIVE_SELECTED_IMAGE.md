# Reading a selected array slice through a 2D binding

A fixed `Texture2D` reader can receive a `Texture2DArray` shader resource
view (SRV) that exposes exactly one slice. Native DXIL execution can give
that reader a private Metal 2D view of the selected slice. This is the
reverse of the [one-layer array projection](NATIVE_SINGLE_SLICE.md).

This is a compatibility interpretation. Direct3D distinguishes the
[2D](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/ns-d3d12-d3d12_tex2d_srv)
and [array](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/ns-d3d12-d3d12_tex2d_array_srv)
descriptions. The debug layer lists an
[SRV dimension mismatch, message 940](https://learn.microsoft.com/en-us/windows/win32/api/d3d12sdklayers/ne-d3d12sdklayers-d3d12_message_id).
The renderer warns once. A captured result for the mismatch has no
portable Direct3D guarantee.

## What the reader sees

* A compute, vertex or fragment stage must use a fixed, single, read-only
  table binding with a load or sample. The renderer checks the shader
  component type, format support and ordinary sampler requirements.
  Comparison, depth, multisample, writable and dynamically indexed reads
  cannot request this interpretation. A separately guarded inactive read
  still needs its [exclusion proof](NATIVE_INACTIVE_SRVS.md).
* Recording reserves a private root address for eligible commands, even
  when the final descriptor already matches. At submission the last
  tracked write or copy must identify the live publication. An explicit
  color array view must select one in-bounds slice, plane zero, a valid
  mip interval and zero resource minimum LOD. Clipping a malformed
  descriptor cannot make it eligible.
* The queue checks the retained Metal view against its allocation, slice,
  first mip, level count, typed format, sample count, usage and component
  mapping. It creates a [sibling view](https://developer.apple.com/documentation/metal/mtltexture/maketextureview%28pixelformat%3Atexturetype%3Alevels%3Aslices%3Aswizzle%3A%29)
  from the allocation with the same selection and swizzle. It checks the
  result and descriptor pool visibility before publishing its ID.
  Image dimensions, mip numbering, loads and gathers follow that view.
  The original shader and its coordinates are unchanged.
* Only the affected parameters receive private tables. Different root
  parameters may consume the same heap entry in different shapes.
  Conflicting consumers of a single private slot fail. The guest heap
  stays intact. A retry restores the root template and resolves the
  descriptors again. Indirect commands retain their GPU argument patches.
* Alias checks cover the entire selected mip interval on the original
  slice. A disjoint attachment can share the allocation. Overlapping
  writes and conflicting placed allocations still fail. Submission keeps
  the allocation, views, pool entries and private arguments resident
  through completion.

## Direct dispatch observations

The stock recorder retains the original array descriptions, heap indices,
placement, mip chains and captured bytes. It requires tracked writes for
these slots. Loading reconstructs the fixed reads from DXIL and the root
signature, checks both descriptor descriptions and rejects conflicting
peers. Capture conservatively excludes any writable alias of the projected
resource, including a disjoint UAV on that resource.

`Snapshot::requires_image_projection()` identifies this direction.
`requires_slice_projection()` identifies the reverse. Both can apply to
one dispatch. The inspector reports `single_image_projection=true`.
One-shot and timed execution require the exact checked native artifact.
Recorded, linear and substitute replay cannot consume the mismatch.

```sh
d3d12-replay --dispatch "$snapshot" --inspect
d3d12-replay --dispatch "$snapshot" --native
```

The comparison still reports every differing retained byte. For a legal
control, copy each selected slice with its mip chain into an independent
2D allocation, preserve the typed format, mapping and visible mip range,
and rerun the same shader, root and grid. Compare projected and legal
native execution first. Compare the two producers on matching 2D views
separately. Agreement on slice selection alone cannot establish agreement
between compilers.

## Public checks on a Metal 4 Mac

The [gather fixture](tests/fixtures/selected_gather.hlsl) uses six
independent fixed reads in one table. The [test](tests/gpu_native_bindings/slice/gather.rs)
checks the [four-tap order](https://learn.microsoft.com/en-us/windows/win32/direct3dhlsl/gather4--sm5---asm-),
channel remapping, dimensions and second mip against known packed
`R11G11B10_FLOAT` texels. It checks late copies, rejected publications,
retry, retirement and completion behind a fence. The
[draw tests](tests/gpu_native_bindings/slice.rs) exercise both stages,
indirect constants, shared slots, indexed peers and attachment overlaps.

Run the submission test with the offline Metal tools. It repeats the
fixtures in fresh loose and sealed cache-only processes. The two capture
tests also require the reference converter.

```sh
export CARGO_BUILD_JOBS=2 CARGO_TARGET_DIR="$PWD/target"
export MTL_DEBUG_LAYER=1 MTL_SHADER_VALIDATION=1
export MTL_SHADER_VALIDATION_ENABLE_ERROR_REPORTING=1
export MTL_SHADER_VALIDATION_REPORT_TO_STDERR=1 MTL_SHADER_VALIDATION_ABORT_ON_FAULT=1
cargo test --locked -p d3d12-metal --test gpu_native_bindings --target aarch64-apple-darwin \
  -- --exact native_descriptor_submission --test-threads=1 --nocapture
cargo test --locked -p d3d12-metal --test gpu_native_bindings --target aarch64-apple-darwin \
  -- --ignored slice::compute::replay:: --test-threads=1 --nocapture
```

For just the draws and dispatches, run the same test binary with
`--ignored --exact slice::physical --test-threads=1 --nocapture`,
`PORT_SHADER_BACKEND=inprocess` and `PORT_SHADER_COMPILER=native`.
With `PORT_SHADER_COMPILER=msc` the test uses only the matching controls.
