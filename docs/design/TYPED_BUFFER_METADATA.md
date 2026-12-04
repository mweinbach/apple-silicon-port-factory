# Original format in a typed buffer descriptor

An out-of-range SRV load needs the underlying storage format. For example,
BGRA8 and BGRX8 can share a Metal pixel format. Direct3D supplies zero for
stored alpha and one for missing alpha. A mapping can also replace alpha
with red or a constant. Undoing the mapping after a Metal load loses
information. See the [Direct3D load rules](https://learn.microsoft.com/en-us/windows/win32/direct3dhlsl/ld--sm4---asm-)
and the [view selection and bounds tests](TYPED_BUFFER_VIEWS.md).

## Reading the 24-byte entry

First establish that the binding is a live typed buffer. The three words
hold the GPU byte address, Metal texture ID and metadata. A null entry is
all zero. The typed flag is bit 63 of metadata. The low 32 bits contain
the byte count, which can saturate on a native view. Bits 32–39 carry the
legacy texture offset. The exact views here use zero offset.
The two tagged native rows are extensions. A producer that only calls
`buffer_metadata` still emits the legacy native layout.

| Texture ID | Metadata bits 40–45 | Metadata bits 48–59 | Interpretation |
| --- | --- | --- | --- |
| Nonzero | Zero | Zero | Legacy native encoding. The entry alone cannot distinguish identity from an older mapped view. |
| Nonzero | Zero | Known format in 48–53, upper six zero | Mapped native SRV. The Metal view already applies the mapping. |
| Nonzero | Zero | R32_UINT or R32_SINT code in 48–53, bit 54 set, upper five zero | Native word UAV. The exact same range can be addressed through the buffer. |
| Zero | Known nonzero format | Full 12-bit mapping | Software view. Apply the mapping to a successful decoded load. |

Both format fields use the [SwTypedFormat](../../crates/dxil-metal/src/runtime.rs)
discriminant. For example, R8_UINT is DXGI 62 and format code 37. Adding
`37u64 << 48` to an exact native descriptor leaves the software selector
zero. A native word UAV uses code 23 or 27 and also sets bit 54.
On software views the **same bits belong to the mapping**, including
the valid all-red mapping of zero. Test the representation before decoding
the high field. Leave raw buffers, structured counters, textures and
samplers on their own layouts.

A consumer that needs exact defaults must know whether an untagged view
uses identity mapping. Check provenance or decline ambiguous bindings.
Require a recognized format compatible with the operation, canonical
metadata, valid range and a live backing resource. For aliased device-word
atomics also prove exact R32 signedness, alignment, zero bias, bounds and
access compatibility. The tag alone cannot prove those properties.

[D3D12 copies](../../crates/win32-rt/src/d3d12/descheap.rs) preserve all
three words. [D3D11](../../crates/win32-rt/src/d3d11/resources.rs) and
[trace replay](../../crates/d3d12-replay/src/metal_backend.rs) build
entries through the same view functions. The [resource tracking plans](../../crates/d3d12-metal/src/metal/pipeline/slot_plan.rs)
and [exact binding cache](../../crates/d3d12-metal/src/metal/cmdlist/exact_binds.rs)
can drop bits 32–62 when matching ranges and residency. Those keys leave
the shader-visible entry intact. Validate format against the full live
entry whenever mutable bindings can change.

## Windows reference for missing components

The optional [Windows probe](../../crates/d3d12-metal/tests/fixtures/buffer_views_warp.cpp)
checks every advertised SRV format against five mappings. Each case first
compares the last valid load to a permutation of the identity readback.
This checks mapping and forced constants. It leaves absolute in-range
format conversion to the other fixtures. Then it checks every lane at
the first invalid index and at `UINT_MAX`. All descriptors stay within
their resources and use volatile table ranges.

In a Windows SDK developer prompt with DXC, run the following from the
fixture directory. The optional [shader](../../crates/d3d12-metal/tests/fixtures/buffer_view_defaults.hlsl)
is built locally. The original no-argument probe still uses its checked-in
DXIL and prints the original six readbacks.

```bat
cl /EHsc buffer_views_warp.cpp d3d12.lib dxgi.lib
dxc -T cs_6_0 -E main -Fo buffer_view_defaults.cs.dxil buffer_view_defaults.hlsl
buffer_views_warp.exe --defaults
```

On Windows 11 ARM64, Microsoft Basic Render Driver
(`d3d10warp.dll` 10.0.26100.9711), all **44 formats × 5 mappings**
passed. Both misses returned XYZ zero in every case, including forced
ones. W was zero for all 15 formats with stored alpha. It was integer
one for 14 integer formats and float one for 15 floating-point or
normalized formats, including BGRX. The local DXC and outer checksum
procedure matched the [range probe](TYPED_BUFFER_VIEWS.md#reproduction).
The tested optional DXIL had SHA-256
`f1d6990843644b5110c4077e0c2f2fd8462fad4e0c030d1233888f64bbbfc8ef`.
This is a WARP observation. Windows GPU execution remains unverified.

## Compatibility with existing Metal libraries

The [Metal Shader Converter](https://developer.apple.com/metal/shader-converter/)
4.0.1 runtime header, `IRDescriptorTableGetBufferMetadata`, packs size
in 0–31, offset in 32–39 and the typed flag in 63. The
[AIR wrappers](../../crates/dxil-metal/src/air_tbuf.rs) select the native
path using `((metadata >> 40) & 63) == 0`, or take it directly when
specialized. Only the software branch interprets the mapping.

The [GPU regression](../../crates/dxil-metal/tests/gpu_typed_buffer_fallback.rs)
constructs legacy entries, mapped SRV tags and R32 UAV tags independently
of the production encoder. It holds the Metal texture fixed to isolate the
metadata change. On an M3 Ultra with Metal validation, tagged and untagged
native views agreed on loads, stores with end guards, dimensions and the
tested signed and unsigned R32 atomic sequences. The shader also issued
a fence. These checks cover add, min, max, exchange and unsigned bitwise
operations. Compare-exchange needs separate coverage.

A separate experiment dispatched the original range DXIL with paired
entries, injecting the high code only on mapped native SRVs. Eleven
pairs covered R8_UINT, BGRX, constants, exact width, a high start,
oversize and unaligned software controls. All 30 words per pair matched
between encodings with fresh MSC, pre-change cache-only replay and
unspecialized replay using classic views. This establishes preservation
of MSC behavior, including the [known out-of-range difference](TYPED_BUFFER_VIEWS.md#shared-reference-and-remaining-msc-difference).
Correcting that result requires shader support for the original format.

The [read-only AIR check](../../crates/d3d12-metal/tests/fixtures/buffer_view_air.py)
examines the known wrapper shape in trusted legacy `AW2SHC02` caches.
With LLVM 19 it counted the following across two portable MSC 4.0.1
captures (converter UUID `b54f002437dc3024a096fe826575a332`).

| Records | AIR modules | Typed modules | Native branches | Software helpers |
| ---: | ---: | ---: | ---: | ---: |
| 1,440 | 1,440 | 8 | 10 | 10 |
| 3,056 | 3,167 | 970 | 1,632 | 1,349 |

Every observed native branch loaded the texture ID, issued the original
intrinsic and returned without using the high code. Outside the wrappers
and software helpers, the one other scalar 64-bit constant load in these
typed modules truncated to 32 bits. No direct texture-buffer intrinsic
outside a wrapper was found. The inspection checks the specific IR
shape. It does not run the packaged games, validate cache integrity,
track arbitrary pointer aliases or establish an Apple ABI guarantee.
Review other converter versions, unfamiliar producers and changed IR
before relying on the high bits there.

```sh
export CARGO_BUILD_JOBS=4 CARGO_TARGET_DIR="$PWD/target" MTL_DEBUG_LAYER=1
cargo test --locked -p dxil-metal --target aarch64-apple-darwin --test gpu_typed_buffer_fallback -- --test-threads=1 --nocapture
python3 crates/d3d12-metal/tests/fixtures/buffer_view_air.py --llvm-dis llvm-dis "$CACHE_ONE" "$CACHE_TWO"
```

Set the two cache variables to portable `ShaderCache` directories. The
script exits unsuccessfully on unknown wrapper layouts or an empty
sample. Check the GPU log for any tool or device skips.
