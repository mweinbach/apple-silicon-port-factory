# Array UAVs in native compute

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

## Additional read/write array formats

[Metal Tier 2](https://developer.apple.com/documentation/metal/mtlreadwritetexturetier/tier2)
does not guarantee `RG8Unorm` or `RG11B10Float` for `access::read_write`.
The [additional format check](src/metal/native/read_write.rs) admits
these combinations on arm64 macOS with Tier 2 and the exact execution
device identity `Apple M3 Ultra | Version 27.3 (Build 26C5047e)`.
It applies to fixed native DXIL selections in direct compute, including
matching arrays and the one-layer interpretation above. The queue checks
the device again on a cache hit. Format feature bits stay unchanged.

| Typed storage and view | DXGI | DXIL component |
| --- | ---: | --- |
| `R8G8_UNORM` | 49 | float (9) or unsigned normalized float (14) |
| `R11G11B10_FLOAT` | 26 | float (9) |

[Direct3D checks these typed loads per format](https://learn.microsoft.com/en-us/windows/win32/direct3d12/typed-unordered-access-view-loads).
DXC preserves both float (component 9) and unsigned normalized float
(14). Microsoft's September 2026 guidance describes float loads from a
supported UNORM view on current hardware. The older
[functional specification](https://microsoft.github.io/DirectX-Specs/d3d/archive/D3D11_3_FunctionalSpec.htm)
requires matching declaration types in §22.3.42 and assigns conversion
to the bound view in §§22.4.8–9. Here both declarations use the actual
normalized Metal view. This choice gives no general permission to
reinterpret integer formats or to change the shader's dimensionality.

For packed RGB, the view supplies three unsigned floating-point channels.
The [conversion rules](https://microsoft.github.io/DirectX-Specs/d3d/archive/D3D11_3_FunctionalSpec.htm)
in §§3.1.6 and 3.2.2 distinguish arithmetic from narrowing a store.
Negative values clamp to zero. Narrowing discards low fraction bits
toward zero, saturates finite overflow and preserves representable
subnormals, positive infinity and the NaN class. A reference calculation
must account separately for any permitted intermediate shader precision.
The native path uses the original Metal view for these conversions.

* Require the matching typed storage above with UAV usage and an
  exact view of plane zero, one mip and a nonempty in-bounds slice range.
  A default view covers mip zero and all slices. An explicit view must
  specify the storage format. Typeless storage and an explicit unknown
  format stay outside this qualification.
* Check the final managed write, generation, original Metal ID, parent,
  dimensions, mip and slice offsets, lengths, identity swizzle and shader
  read/write usage. This includes a view that is the whole parent. A
  projection must also pass the sibling checks. Reject failed creations,
  stale copies and overlapping placements before dispatch.
* Keep the original layer coordinates. For both tested views a load
  outside the selected interval reads `(0,0,0,1)`, including the absent
  alpha channel's default. A compatible explicit array null reads four
  zeros. Both discard stores. A managed slot with no successful write
  cannot supply this null. The additional null loads have the same
  device restriction.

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

For either additional format, overlapping accesses must either use one
argument with consistent type and coherence, or satisfy the shared table
rule above. The [live check](src/metal/native/array_uav.rs) intersects
these choices over all uses of the final ID. The
[capture check](src/metal/dispatch_snapshot/array_uav.rs) uses the same
rule on the original selections and exact slice ranges. Disjoint ranges
of one mip can coexist. Partly overlapping ranges fail. A positive
admission proves that the views can be bound. Racing writes and missing
publication barriers still preclude a unique source result.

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
original fixed selections and checks view origins, bounds and aliases.
Every selected use must accept its null. An unselected register can
also contain an explicit null if a fixed use in that declaration proves
the numeric type. The null must still have a valid 2D or array description
and a compatible typed store format. Preserve the original description,
including a mismatched dimension. No access is inferred from group
counts, input data or branch outcomes. A gap requires identical original
and compiled selections. An added, removed or dynamic selector fails.
Indexed omissions cannot be combined with this proof. Every retained
image still participates in the comparison.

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

For a reduction that writes several mips, retain the original comparison
even if all captured bytes were unchanged. In a separate control, bind
matching arrays including the explicit null and capture again. Keep the
same shader, root and dispatch. Separate competing writers onto equally
sized destinations with identical initial bytes. If the shader has a
level-count input, a shorter run can stop before a cross-group read.
Compare each stored level against the actual reduction order. Carry
unquantized intermediates across levels until the program reloads a
texture. The [native minimum-precision path](../dxil-metal/src/native_dxil/PRECISION.md)
uses full precision. Compare both permitted precisions independently
when rounding differs. A control with exact endpoint values can test the
entire binding and write path without this ambiguity. None of these
controls relaxes the byte comparison on the original.

To locate variation, compare independent runs of the unchanged input by
resource, slice, mip and texel. Within a shared mip, compute both writers'
coordinate sets and compare their intersection separately. Keep fixed
differences outside that intersection in the report. Seeing both writers
win on different runs is evidence of contention. Even if every observed
value equals one writer's result, that observation supplies no ordering
guarantee.

## Physical checks

The [authored shader](tests/fixtures/array_uav.hlsl) includes a rebuild
command. Its two group barriers order an ordinary store, a peer's coherent
read and an overwrite. The test checks independently computed pixels,
array dimensions, invalid layers, unused mips and buffer guards. Only
matching dimensions execute on MSC. The capture test also records and
discards a mismatched command, rejects invalid writes and forged
selectors, replays matching postimages through projected descriptors,
and repeats in a fresh cache-only process with the tools absent.

On the qualified device the [RG8 fixture](tests/fixtures/rg8_array.hlsl)
also runs with both DXIL component declarations. Its
[physical test](tests/gpu_native_bindings/array_uav/rg8.rs) compares
decoded channel bits, guards and every texel across whole arrays,
subranges, adjacent slices, distinct mips, a synchronized shared mip,
positive nulls and one-layer projections. It changes descriptors after
close, checks failed submissions, repairs them by tracked copies and
releases the owners while the queue waits on a fence. The capture test
compares complete MSC postimages for four matching configurations,
projects the single-layer case with those same expected bytes, rejects
invalid descriptions and checks an empty cache miss.

The [packed RGB fixture](tests/fixtures/packed_array.hlsl) uses the same
ordered handoff with four lanes. Its [test](tests/gpu_native_bindings/array_uav/r11.rs)
checks a placed 256 × 256 texture with six layers and six mips, whole
single-mip parents, a four-slice subrange starting at slice one, an
explicit null exchange and both one-layer shapes. It compares every
texel and report word, including guard values. Special vectors check
narrowing, overflow and subnormals. Only converted NaN payloads may vary
in that test. It still checks the NaN class and the other packed bits.
The capture test compares five finite packed configurations byte for
byte and repeats the single-layer case with projected descriptors.
Capture also checks a null in a proved gap, including replacement with
another null after recording, failed creation and missing provenance.

Run from the repository root on a physical Metal 4 Mac with the offline
Metal tools and reference converter available.

```sh
export CARGO_BUILD_JOBS=2 CARGO_TARGET_DIR="$PWD/target"
export MTL_DEBUG_LAYER=1 MTL_SHADER_VALIDATION=1
export MTL_SHADER_VALIDATION_ENABLE_ERROR_REPORTING=1
export MTL_SHADER_VALIDATION_REPORT_TO_STDERR=1 MTL_SHADER_VALIDATION_ABORT_ON_FAULT=1
cache=$(mktemp -d)
export PORT_SHADER_CACHE="$cache/shaders" PORT_PSO_CACHE="$cache/psos"
export PORT_SHADER_CACHE_FALLBACK=0 PORT_PSO_CACHE_FALLBACK=0
export PORT_SHADER_MANIFEST=0 PORT_PSO_MANIFEST=0
export PORT_SHADER_BACKEND=inprocess
unset PORT_SHADER_FINGERPRINT PORT_SHADER_COMPILER
for compiler in native msc; do
  PORT_SHADER_COMPILER="$compiler" cargo test --locked -p d3d12-metal --test gpu_native_bindings \
    --target aarch64-apple-darwin -- --ignored --exact array_uav::physical --test-threads=1 --nocapture
done
cargo test --locked -p d3d12-metal --test gpu_native_bindings --target aarch64-apple-darwin -- \
  --ignored --exact array_uav::replay::stock_capture --test-threads=1 --nocapture
cargo test --locked -p d3d12-metal --lib --target aarch64-apple-darwin -- \
  metal::native::array_uav metal::native::read_write metal::dispatch_snapshot:: --test-threads=1
```

Use `array_uav::rg8::physical` or `array_uav::r11::physical` for one
format. On the measured device the native checks covered 26 RG8 and
seven packed cases. Matching MSC checks covered 20 and six respectively.
The converter warned about possible reliance on forward
progress. Neither Metal validator reported a fault. To check reusable
pipeline archives separately, leave API validation on and disable GPU
instrumentation for both the archive build and consumption. With the
environment above, run the following in a subshell.

```sh
(
  set -e
  unset MTL_SHADER_VALIDATION MTL_SHADER_VALIDATION_ENABLE_ERROR_REPORTING
  unset MTL_SHADER_VALIDATION_REPORT_TO_STDERR MTL_SHADER_VALIDATION_ABORT_ON_FAULT
  export METAL_IRCONVERTER_DYLIB="$cache/absent.dylib"
  mkdir -p "$cache/home" "$cache/empty"
  for fmt in rg8 r11; do
    export PORT_SHADER_CACHE="$cache/$fmt" PORT_PSO_CACHE="$cache/$fmt-archive"
    test="array_uav::${fmt}::physical"
    PORT_SHADER_COMPILER=native cargo test --locked -p d3d12-metal --test gpu_native_bindings \
      --target aarch64-apple-darwin -- --ignored --exact "$test" --test-threads=1 --nocapture
    bin=$(find "$CARGO_TARGET_DIR/aarch64-apple-darwin/debug/deps" -type f -name 'gpu_native_bindings-*' -perm -111)
    fingerprint=$(basename "$PORT_SHADER_CACHE"/pf2-native-*)
    PORT_SHADER_BACKEND=cache-only PORT_SHADER_FINGERPRINT="$fingerprint" \
      HOME="$cache/home" PATH="$cache/empty" "$bin" --ignored --exact "$test" --test-threads=1 --nocapture
  done
)
```

Use a fresh target directory or select the executable printed by Cargo
if several test binaries are present. The second process requires shader
disk hits, archive hits, zero compiles and no loaded converter.
