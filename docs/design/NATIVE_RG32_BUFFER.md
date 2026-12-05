# Read and write an RG32Uint buffer in a native compute dispatch

The native DXIL renderer accepts a checked `R32G32_UINT` UAV load and store
through one fixed table argument on Apple M3 Ultra, macOS 27.3 build 26C5047e,
arm64, read/write tier 2. The check runs on the execution device for both
direct dispatch and `ExecuteIndirect`, including cache-only playback.

## Why the scope is narrow

Direct3D makes [typed UAV loads](https://learn.microsoft.com/windows/win32/direct3d12/typed-unordered-access-view-loads)
optional for this format. Apple's [Metal feature tables](https://developer.apple.com/metal/Metal-Feature-Set-Tables.pdf)
list separate read and write access for RG32Uint texture buffers. A tier
number alone gives no portable guarantee for the combined access. On the
device above, offline Metal compilation, pipeline creation and GPU readback
all succeeded with `texture_buffer<uint, access::read_write>`. The renderer
keeps the general format query unchanged. Qualifying another device or OS
build requires checking the buffer case as well as the image cases that
share the device check.

The existing shader reads and stores through the original view. A texture
fence orders a thread's own reload. A shader that communicates between
threads still needs the appropriate synchronization. See the
[Metal Shading Language specification](https://developer.apple.com/metal/Metal-Shading-Language-Specification.pdf),
sections 2.9.1 and 6.13.16–17, and the
[Direct3D functional specification](https://microsoft.github.io/DirectX-Specs/d3d/archive/D3D11_3_FunctionalSpec.htm),
sections 22.4.8–9. The checks give no ordering guarantee to racing writes.

## Submission checks

* The shader must load and store through the same singleton unsigned typed
  UAV. An indexed selection, atomic, counter, globally coherent or raster
  ordered access cannot use this permission.
* Creation checks the [buffer description](https://learn.microsoft.com/windows/win32/api/d3d12/ns-d3d12-d3d12_resource_desc),
  the original element interval and the retained Metal source. Its parent,
  address, byte offset, width, row size, usage, format and identity swizzle
  must describe that exact interval. A truncated or biased view fails.
* The final tracked descriptor or tracked copy must still select the live
  owner and that source, including through the Metal view pool. Normal
  visibility, residency, placement, permission and lifetime checks apply.
  Raw slot bytes and software views cannot acquire this permission.
* Overlap checks use the whole byte range and distinguish shader arguments
  even when two descriptor slots contain identical bytes. Indirect argument
  and count reads also participate. Adjacent ranges can share one buffer.

An ordinary dispatch snapshot already carries the original D3D view and
the backing bytes. Native replay recreates the tracked descriptor and
passes through the same submission checks. There is no new cache layout,
shader variant, replay exemption or runtime switch.

## Reproduction

The authored [shader](../../crates/d3d12-metal/tests/fixtures/typed_rg_rw.hlsl)
includes its DXC command. The [test](../../crates/d3d12-metal/tests/native_typed/read_write.rs)
checks both lanes, missing channels, unsigned wrap, dimensions, guard bytes,
a same-thread reload and a neighbor read after a group barrier. It also
exercises late replacement, failed writes, retirement before submission,
release before the GPU wait, incompatible formats and overlapping placements.
Run from the repository root with
Xcode's Metal tools. The reference step also needs Metal Shader Converter.

```sh
export CARGO_BUILD_JOBS=2 MTL_DEBUG_LAYER=1
export MTL_SHADER_VALIDATION=1 MTL_SHADER_VALIDATION_REPORT_TO_STDERR=1
export MTL_SHADER_VALIDATION_ENABLE_ERROR_REPORTING=1 MTL_SHADER_VALIDATION_ABORT_ON_FAULT=1
dir=$(mktemp -d)
export PORT_SHADER_CACHE_FALLBACK=0 PORT_PSO_MANIFEST=0 PORT_SHADER_MANIFEST=0
export PORT_PSO_CACHE="$dir/pso"
check_rg() {
  cargo test --locked -p d3d12-metal --test gpu_native_typed_buffers \
    --target aarch64-apple-darwin -- --ignored --exact "read_write::$1" \
    --nocapture --test-threads=1
}
export PORT_SHADER_COMPILER=native PORT_SHADER_CACHE="$dir/native"
PORT_SHADER_BACKEND=inprocess check_rg native
PORT_SHADER_BACKEND=cache-only check_rg native
PORT_SHADER_COMPILER=msc PORT_SHADER_CACHE="$dir/msc" PORT_SHADER_BACKEND=inprocess check_rg reference
check_rg archive_only
```

On a different device the native test expects rejection. The archive test
requires the qualified device. It builds the utility library offline, seals
the shader and recipe, prepares a local archive and reopens it in a fresh
process. Both playback processes use an empty home and tool path. The last
run checks zero conversions and zero pipeline compilations, including the
indirect helper. The archive test keeps API validation on and disables GPU
instrumentation in its children because instrumented pipelines cannot
supply reusable archives.
