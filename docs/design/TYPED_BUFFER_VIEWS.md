# Typed buffer views on Metal

The two failures in the [shader pipeline evidence](SHADER_PIPELINE_EVIDENCE.md)
had different causes. The large view test expected truncation at the Metal
texture width. A software descriptor can preserve the full range. The sRGB
test correctly rejected DXGI 29. View creation had accepted it because the
internal shader helper knows how to decode sRGB.

## Direct3D contract

[Format queries](../../crates/d3d12-metal/src/format.rs) and
[buffer view creation](../../crates/d3d12-metal/src/metal/views.rs) use the
same support flags. A typed SRV needs `BUFFER` and `SHADER_LOAD`. A typed UAV
needs `BUFFER` and `TYPED_UNORDERED_ACCESS_VIEW`. Query typed loads and stores
separately. See Microsoft's [feature level 12.1 format tables](https://learn.microsoft.com/en-us/windows/win32/direct3ddxgi/hardware-support-for-direct3d-12-1-formats),
[typed UAV loads](https://learn.microsoft.com/en-us/windows/win32/direct3d12/typed-unordered-access-view-loads)
and [optional BGRA UAV support](https://microsoft.github.io/DirectX-Specs/d3d/RelaxedCasting.html).

| DXGI format | Buffer SRV | Buffer UAV | Detail |
| --- | --- | --- | --- |
| R8_UINT (62) | Yes | Yes | The fixture reads and writes both representations. |
| RGB32 float, uint, sint (6–8) | Yes | No | Native reads require Apple10 and the existing Metal 4.1 RGB32 option. Otherwise use software. |
| BGRA8_UNORM (87) | Yes | Yes | Metal texture buffers allow reads. Software implements the optional store. The shared format query leaves typed load unadvertised. |
| BGRX8_UNORM (88) | Yes | No | Supply alpha one before applying the component mapping. |
| RGBA8, BGRA8 and BGRX8 sRGB (29, 91, 93) | No | No | Valid texture SRVs decode RGB and keep alpha linear. Internal sRGB helper tests remain useful. |
| A8 (65), BC, depth, typeless, unknown | No | No | Raw and structured descriptors use separate rules. |
| RGB9E5 (67), B5G6R5 and B5G5R5A1 (85, 86) | Unsupported here | Unsupported here | The tested WARP version offers these. See also the [revised RGB9E5 support](https://microsoft.github.io/DirectX-Specs/d3d/D3D12R9G9B9E5Format.html). |

The [buffer SRV](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/ns-d3d12-d3d12_buffer_srv)
and [buffer UAV](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/ns-d3d12-d3d12_buffer_uav)
paths distinguish raw (`R32_TYPELESS`, RAW flag, zero stride) and structured
(`UNKNOWN`, nonzero stride). Only structured UAVs can carry a counter. The
[UAV creation rules](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/nf-d3d12-id3d12device-createunorderedaccessview)
require zero counter offset without a counter. Existing internal counter
views still allow four-byte alignment. The D3D12 placement requirement is
stricter. Resource creation has additional validation requirements.

## Descriptor and compiler integration

The public signatures and [24-byte entry](../../crates/dxil-metal/src/runtime.rs)
are unchanged. The [D3D11 creation path](../../crates/win32-rt/src/d3d11/resources.rs)
returns `E_INVALIDARG` on encoding failure. The [void D3D12 creation calls](../../crates/win32-rt/src/d3d12/descheap.rs)
log the error and write a null entry. Trace replay uses the same view encoder.

```text
// d3d12_metal::format
pub fn support(dxgi: u32) -> (u32, u32)
// d3d12_metal::metal::views
pub type Entry = [u8; 24]
pub fn srv_entry(r: Option<&Resource>, desc: Option<&[u8; 40]>) -> Result<Entry, String>
pub fn uav_entry(r: Option<&Resource>, desc: Option<&[u8; 40]>) -> Result<Entry, String>
pub fn uav_entry_with_counter(r: Option<&Resource>, counter: Option<(&Resource, u64)>,
                              desc: Option<&[u8; 40]>) -> Result<Entry, String>
```

For a supported format, the start is `FirstElement * bytes_per_element`.
Keep the existing compatibility behavior for overhang by counting only whole
elements inside the resource. Empty, overflowing-start and past-end ranges
encode null. These are local compatibility choices. The Windows comparison
uses in-resource descriptors and issues out-of-range **shader accesses**.

Both live typed representations start at the exact GPU byte address in word
zero. Word one holds the Metal texture ID. Word two holds metadata with bit
63 set, zero element bias in bits 32–39 and a byte count in bits 0–31.

* **Native** requires a supported access mode, an exactly aligned start and
  at most `2^28` visible elements. See Apple's [feature tables](https://developer.apple.com/metal/Metal-Feature-Set-Tables.pdf)
  and [per-format alignment](https://developer.apple.com/documentation/metal/mtldevice/minimumtexturebufferalignment%28for%3A%29).
  The ID is nonzero. Use the texture width for bounds and dimensions. The
  auxiliary byte count saturates at `u32::MAX` for a 4 GiB native view.
  A small aligned window can start above the width limit in a larger buffer.
  See the [metadata compatibility checks](TYPED_BUFFER_METADATA.md) for
  carrying the original format in bits 48–53 of a mapped native descriptor.
* **Software** has ID zero and a nonzero `SwTypedFormat` in bits 40–45.
  Divide the exact byte count by the format size. Reject lengths that cannot
  fit in 32 bits. Bits 48–59 encode the [component mapping](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/ne-d3d12-d3d12_shader_component_mapping).
  The runtime keeps zero as a legacy identity input. The D3D encoding
  `0x1000` selects R four times. Reserved selectors fail before Metal.
* **Null** has all three words zero. A zero texture ID alone cannot identify
  null. A structured counter can have a nonzero ID and an element bias with
  bit 63 clear.

An aligned-down texture exposed the prefix to Metal Shader Converter 4.0.1.
For `FirstElement=3` and 64 R8 elements the converted shader saw width 67,
read from the wrong start and missed the intended first store. A handwritten
Metal kernel that added the bias masked the error. An unaligned start now
uses the same software path as an oversized view.

A compiler consuming these descriptors must handle both representations
or decline that operation before dispatch. Software UAVs activate both
directions in `views::active_sw_typed_masks()`. Preserve the custom mapping
bit for SRVs. The [pipeline](../../crates/d3d12-metal/src/metal/pipeline.rs)
keeps all formats available for volatile ranges that can change after
recording. This change needs no new cache schema or runtime switch.

## Shared reference and remaining MSC difference

The [SM 6.0 kernel](../../crates/d3d12-metal/tests/fixtures/buffer_views.hlsl)
uses root signature 1.1 `DESCRIPTORS_VOLATILE` table ranges so the
[buffer bounds rules](https://microsoft.github.io/DirectX-Specs/d3d/ResourceBinding.html)
apply. The root UAV used for observations stays in bounds. Both runners
consume the same checked-in DXIL. The Windows runner queries support and
requires R8 reads and writes, BGRX reads and BGRA stores. Rejected formats
were checked through capability queries on Windows and through descriptor
creation on Metal. The Windows runner does not submit invalid descriptors.
Large ranges exercise this adapter beyond the portable D3D12 minimum of
`2^27` texels in the [Direct3D headers](https://github.com/microsoft/DirectX-Headers/blob/main/include/directx/d3d12.idl).

The [recorded WARP output](../../crates/d3d12-metal/tests/fixtures/buffer_views.warp.txt)
comes from Windows 11 ARM64 (Microsoft Basic Render Driver,
`d3d10warp.dll` 10.0.26100.9711). On an M3 Ultra (Apple9, macOS 27.3,
Metal validation enabled), each of six dispatches agreed with WARP on
29 of 30 words. This covers dimensions,
in-range mappings, both sides of the Metal width limit, high offsets, the
last valid store, unchanged neighbors, and dropped [out-of-range stores](https://learn.microsoft.com/en-us/windows/win32/direct3dhlsl/store-uav-typed--sm5---asm-)
including index `UINT_MAX`. The mapped BGRX input produced BGRA word
`0x6020ff90`. WARP is a software Direct3D implementation. Windows hardware,
Apple10 native RGB32 and iOS execution remain unverified. The Metal format
matrix test checks descriptor creation. Only the dispatched fixtures establish
shader behavior for the operations and formats they exercise.

For example, WARP reported `Support1/Support2` of `01fcd3f0/00000200` for
both sRGB formats 29 and 91, `03fcd3f3/000002c0` for linear BGRA (87) and
`00f4d3f3/00000200` for linear BGRX (88). WARP offers BGRA typed loads in
addition to the stores exercised here.

**Open MSC issue.** Word 15 is W of the first invalid R8 SRV load.
WARP returned `(0,0,0,1)` for all three mappings. The MSC 4.0.1 dispatches
returned `(0,0,0,0)` with both representations. Microsoft's [load rules](https://learn.microsoft.com/en-us/windows/win32/direct3dhlsl/ld--sm4---asm-)
distinguish stored channels from missing-channel defaults. The AIR
software helper returns a zero vector before mapping, and the native read
also loses W in this probe. A descriptor cannot supply a different value
only for invalid indices. Keep shaders that depend on that component out
of any parity claim until both lowering paths are checked. The ordinary
view test reports this specific difference with `--nocapture`. The strict
test compares the complete readbacks to the recorded Windows output and
fails on it with MSC. The [helper tests](../../crates/dxil-metal/tests/gpu_typed_buffer_fallback.rs)
exercise internal encodings independently.

## Reproduction

Run on a Metal 4 Mac with Metal Shader Converter and the Metal compiler.
Check the output for device or tool skips.

```sh
export CARGO_BUILD_JOBS=4 CARGO_TARGET_DIR="$PWD/target" MTL_DEBUG_LAYER=1
export PORT_SHADER_CACHE="$CARGO_TARGET_DIR/views/shaders" PORT_SHADER_CACHE_FALLBACK=0
export PORT_PSO_CACHE="$CARGO_TARGET_DIR/views/pso"
cargo test --locked -p dxil-metal --target aarch64-apple-darwin --test gpu_typed_buffer_fallback -- --test-threads=1 --nocapture
cargo test --locked -p d3d12-metal --target aarch64-apple-darwin --lib -- metal::views:: format::tests:: --test-threads=1 --nocapture
cargo test --locked -p d3d12-metal --target aarch64-apple-darwin --test gpu_buffer_views -- --test-threads=1 --nocapture
PORT_SHADER_BACKEND=cache-only cargo test --locked -p d3d12-metal --target aarch64-apple-darwin --test gpu_buffer_views -- dxil_typed_views --test-threads=1 --nocapture
# Full WARP comparison, exits nonzero on word 15 with MSC 4.0.1.
PORT_TEST_STRICT_WARP=1 cargo test --locked -p d3d12-metal --target aarch64-apple-darwin --test gpu_buffer_views -- dxil_typed_views --test-threads=1 --nocapture
```

The strict switch applies only to this test. Repeating the ordinary suite
with `PORT_TEXTURE_VIEW_POOL=0 PORT_AIR_TBUF_SPEC=0` exercises classic views
and unspecialized helpers. For cache-only verification, compare the Metal
readbacks in a new process with fallback disabled. A loader trace
(`DYLD_PRINT_LIBRARIES=1` on the test executable) can confirm that the
converter stays unloaded. Pointing `PORT_SHADER_CACHE` at an empty directory
must then fail with a precompiled shader miss.

The following additional checks cover the shared callers and target builds.
The D3D11 SM5 tests also require `libdxilconv`.

```sh
host=aarch64-apple-darwin
cargo test --locked -p d3d12-metal --target "$host" --lib --test gpu_clear_resolve -- --test-threads=1 --nocapture
cargo test --locked -p win32-rt --target "$host" --lib -- \
  create_unordered_access_view_wires_counter_and_rejects_invalid \
  initial_data_uav_clear_queries_state_getters_and_dxgi_surface \
  sm5_compute_shader_dispatch_end_to_end_on_metal \
  copy_structure_count_and_gpu_uav_counter_on_metal --test-threads=1 --nocapture
cargo check --locked -p d3d12-metal --lib --target aarch64-apple-ios
cargo check --locked -p d3d12-metal --lib --target x86_64-apple-darwin
cargo check --locked -p dxil-metal --lib --no-default-features --target "$host"
```

In a Windows SDK developer prompt, run the [independent probe](../../crates/d3d12-metal/tests/fixtures/buffer_views_warp.cpp)
from the fixture directory. Compare the six `first=… count=… mapping=… readback=…`
records with the Rust test. Each record has 30 hexadecimal words.

```bat
cd crates\d3d12-metal\tests\fixtures
cl /EHsc buffer_views_warp.cpp d3d12.lib dxgi.lib
buffer_views_warp.exe
```

The project-owned DXIL has SHA-256
`1a29e4b583bd3f73aac023b9d13b5fa93af07c71eb8a36cbab38c800e990c808`.
Regenerate with the DXC command in the HLSL. This copy used
`IDxcCompiler3` with that target and entry point. The local DXC lacked the
Microsoft signing library. `dxil_metal::dxbc::sign_container` supplied the
outer DXBC checksum. WARP accepted and dispatched those bytes. There is
no separate Microsoft DXIL validator result. Compiler versions can change
the bytes. Rerun both consumers after regenerating. Update the reference
only from a verified Windows run and record the adapter and driver version.
