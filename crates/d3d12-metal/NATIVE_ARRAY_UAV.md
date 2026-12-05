# One-layer array UAVs in native compute

Direct3D distinguishes a [2D UAV](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/ns-d3d12-d3d12_tex2d_uav)
from a [2D array UAV](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/ns-d3d12-d3d12_tex2d_array_uav).
Its GPU validation layer diagnoses a UAV dimension mismatch with
[message 941](https://learn.microsoft.com/en-us/windows/win32/api/d3d12sdklayers/ne-d3d12sdklayers-d3d12_message_id).
There is no portable expected output for that mismatch. The native DXIL
renderer can interpret a single image as an array of length one. Use an
actual array UAV over the same mip as the matching control.

## What reaches the GPU

A direct compute dispatch can select a fixed texture UAV in a root table,
including a constant register within an array of descriptors. At submission,
the final tracked 2D view must select one in-range mip, plane zero, on a
single-layer, single-sample color texture with UAV usage. A default view
selects mip zero. The source format, component type, Metal access mode and
device support must agree. This interpretation excludes dynamic selection,
indirect execution, texture atomics, counters on the view and ordered access.

[Metal permits a 2D array view of 2D storage](https://developer.apple.com/documentation/metal/mtltexture/maketextureview%28pixelformat%3Atexturetype%3Alevels%3Aslices%3A%29).
The queue checks the parent, selected mip, dimensions, slice, format, swizzle
and usage, then puts the retained view ID in a private table. It logs the
first projection. The guest heap stays intact. A retry starts with the
original root and resolves the final writes again. The backing, view,
residency and private arguments survive submission through completion.
Ordinary placement and subresource overlap checks still apply.

The shader uses the real layer coordinate. Layer zero addresses the
selected image. Larger indices follow the out-of-range rules for
[typed loads](https://learn.microsoft.com/en-us/windows/win32/direct3dhlsl/ld-uav-typed--sm5---asm-)
and [stores](https://learn.microsoft.com/en-us/windows/win32/direct3dhlsl/store-uav-typed--sm5---asm-).
Clamping the layer to zero would corrupt the image. A tracked
[explicit null UAV](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/nf-d3d12-id3d12device-createunorderedaccessview)
keeps the null descriptor. For a mismatched 2D null, every qualifying
access must be an ordinary store with a compatible numeric type. The
existing null check discards it. No dimensions or dispatch counts are
used to predict which branches execute.

## Shared writable views

Apple [requires a single shader argument for a writable texture](https://developer.apple.com/documentation/apple-silicon/porting-your-metal-code-to-apple-silicon).
The native compute entry takes one root buffer. It loads opaque handles
through a table. The interpretation here is that repeated loads of the
same ID in that table use the single bound resource. The public test
checks a synchronized handoff on hardware. This reasoning is specific
to that argument layout. It does not justify aliasing separately bound
texture arguments.

To share across ordinary and globally coherent accesses, **every** use
must agree on the tracked view, final ID, root table and texel type. Each
must already use Metal `access::read_write`. The ordinary side can only
store. A third incompatible use invalidates the whole combination.
Overlapping but different IDs still conflict. Distinct mips can coexist.
For source controls, compile with `-res-may-alias` and check the
[DXIL no-alias flag](https://github.com/microsoft/DirectXShaderCompiler/blob/main/include/dxc/DXIL/DxilShaderFlags.h).
Sharing storage cannot restore a dependency lost to a source no-alias
promise.

The [Metal language specification](https://developer.apple.com/metal/Metal-Shading-Language-Specification.pdf)
describes argument buffers in §2.13, coherence in §4.8, arguments in §5.2
and texture access in §6.13. Coherence scopes apply to individual loads
and stores. The ordinary access keeps threadgroup scope. A globally
coherent access keeps device scope. Both require appropriate ordering.
[Direct3D synchronization](https://learn.microsoft.com/en-us/windows/win32/direct3dhlsl/sync--sm5---asm-)
also limits visibility for ordinary UAVs. An
[interlocked increment](https://learn.microsoft.com/en-us/windows/win32/direct3dhlsl/interlockedadd)
alone cannot publish a texture payload to a different group. A stronger
target fence may affect an observation. It cannot give conflicting
source writes a unique result. For a control with a unique answer, order
the handoff within one group or use disjoint destinations and stop before
the cross-group read.

## Capture and replay

Use the [ordinary direct dispatch recorder](../d3d12-replay/README.md)
with MSC. It observes the original descriptors and postimages. It does
not install projections in the reference dispatch. Keep every declared
array member, including registers with no DXIL handle. Capture needs the
tracked writes for all members when a projection or explicit UAV null
is present. A missing write, failed creation, stale origin or changed
description fails capture even if the Metal bytes happen to agree.

The additive wire tag **11** carries `NullTextureUav` and the ten
canonical little-endian D3D words. It has no resource image. Older
readers reject the unknown tag. No shader key, descriptor ABI or
compiler setting changes. For these files the loader reconstructs the
original fixed selections, checks view origins, bounds and aliases, and
requires a compatible use for each explicit null. Indexed omissions
cannot be combined with this proof. A gap in native coverage of a full
UAV array needs matching original and compiled selections. Every
retained image still participates in the comparison.

```sh
cargo run --locked -p d3d12-replay --target aarch64-apple-darwin -- --dispatch "$file" --inspect
cargo run --locked -p d3d12-replay --target aarch64-apple-darwin -- --dispatch "$file" --native
```

`explicit_null_texture_uavs` counts positive null writes.
`array_uav_projection=true` flags a dimension mismatch. Either case
requires the exact native artifact for the original DXIL and root,
including in cache-only and timed execution. Recorded, linear and
substitute kernels are unavailable. Replay restores the original
descriptions, repeats live admission and compares all retained bytes.
A difference still fails. Treat a mismatched capture as an observation.
For numerical comparisons, also account for the source's permitted
[minimum precision](https://learn.microsoft.com/en-us/windows/win32/direct3dhlsl/using-hlsl-minimum-precision).
Use exactly representable inputs to isolate binding behavior.

## Physical checks

The [authored shader](tests/fixtures/array_uav.hlsl) includes a rebuild
command. Its two group barriers order an ordinary store, a peer's coherent
read and an overwrite. The test checks independently computed pixels,
array dimensions, invalid layers, unused mips and buffer guards. Only
matching dimensions execute on MSC. The capture test also records and
discards a mismatched command, rejects invalid writes and forged
selectors, replays matching postimages through projected descriptors,
and repeats in a fresh cache-only process with the tools absent.

Run from the repository root on a physical Metal 4 Mac with the offline
Metal tools and reference converter available.

```sh
export CARGO_BUILD_JOBS=2 CARGO_TARGET_DIR="$PWD/target"
export MTL_DEBUG_LAYER=1 MTL_SHADER_VALIDATION=1
export MTL_SHADER_VALIDATION_ENABLE_ERROR_REPORTING=1
export MTL_SHADER_VALIDATION_REPORT_TO_STDERR=1 MTL_SHADER_VALIDATION_ABORT_ON_FAULT=1
cache=$(mktemp -d)
export PORT_SHADER_CACHE="$cache/shaders" PORT_PSO_CACHE="$cache/psos"
export PORT_SHADER_CACHE_FALLBACK=0 PORT_SHADER_MANIFEST=0 PORT_PSO_MANIFEST=0
export PORT_SHADER_BACKEND=inprocess
for compiler in native msc; do
  PORT_SHADER_COMPILER="$compiler" cargo test --locked -p d3d12-metal --test gpu_native_bindings \
    --target aarch64-apple-darwin -- --ignored --exact array_uav::physical --test-threads=1 --nocapture
done
cargo test --locked -p d3d12-metal --test gpu_native_bindings --target aarch64-apple-darwin -- \
  --ignored --exact array_uav::replay::stock_capture --test-threads=1 --nocapture
```
