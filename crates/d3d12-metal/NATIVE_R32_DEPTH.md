# Single-channel reads from 2D depth textures

For depth-only storage the native descriptor path accepts two explicit,
identity-mapped, plane-zero Texture2D SRVs on single-sample 2D storage.

| D3D SRV | Metal storage |
|---|---|
| `R16_UNORM` | [Depth16Unorm](https://developer.apple.com/documentation/metal/mtlpixelformat/depth16unorm) |
| `R32_FLOAT` | `Depth32Float` |

The shader must request a float SRV. The live descriptor still has to pass the
usual mip, resource flags, sampler, alias and lifetime checks. This path excludes
arrays, 1D, remapped components, resource LOD clamps and writes. Comparison
accesses retain their separate compiler and sampler checks. See
[packed D32S8](NATIVE_PACKED_DEPTH.md) for combined 2D and array views.

## Why the physical view matters

The [D3D texture rules](https://microsoft.github.io/DirectX-Specs/d3d/archive/D3D11_3_FunctionalSpec.htm)
give these views the missing channels `(0,0,1)`, including on an out-of-range
load. A null descriptor returns four zeros. The
[Metal language specification](https://developer.apple.com/metal/Metal-Shading-Language-Specification.pdf)
leaves unspecified depth channels undefined. On an M3 Ultra, a bare D32
returned `(D,D,D,1)`, and Metal API validation rejected a cast to R32Float.

For native-enabled resources, create the exact mip view with the original
depth format and a [Metal swizzle](https://developer.apple.com/documentation/metal/mtltexture/swizzle)
of `(red,zero,zero,one)`. Check the retained source's swizzle before copying
it into the reserved view pool. Normal publication and residency keep that
view and its backing live. Ordinary vector fetches get single-channel defaults,
including gathers and border taps. Metal still filters red and performs
comparison filtering on the depth plane. There is no shadow copy, shader
specialization, descriptor layout change or compiler policy change.

## Capture and replay

Default converter captures keep their original physical view. When native
replays a legacy identity D16 or D32 view, the original D3D description must identify
the corresponding explicit SRV. Only the physical channel map changes. The usual D3D
recreation must match the resulting relocated descriptor byte for byte, then
the queue admits the final slots. An already mapped recording needs no
conversion. Compatible timing retains the same heap, root and allocations.
Between completed submissions it restores the exact view for each kernel.
Readback comparison remains strict, including missing channels observable in
the output.

## Reproduction on a Metal 4 Mac

Run from the workspace root with a private target directory. The first GPU
test runs fresh and cache-only children. The second also needs Metal Shader
Converter to record the original dispatch.

```sh
export CARGO_BUILD_JOBS=2 CARGO_TARGET_DIR="$PWD/target"
export MTL_DEBUG_LAYER=1 MTL_SHADER_VALIDATION=1 MTL_SHADER_VALIDATION_REPORT_TO_STDERR=1
cargo test --locked -p d3d12-metal --target aarch64-apple-darwin --lib \
  -- legacy_single_depth_relocation --test-threads=1
cargo test --locked -p d3d12-metal --target aarch64-apple-darwin --test gpu_native_bindings \
  -- --exact native_descriptor_submission --test-threads=1 --nocapture
cargo test --locked -p d3d12-metal --target aarch64-apple-darwin --test gpu_native_bindings \
  -- --ignored --exact ordinary_depth::replay::legacy_views --test-threads=1 --nocapture
```

The [authored shader](../dxil-metal/src/native_dxil/fixtures/ordinary_depth.hlsl)
includes its DXC rebuild command. It exposes all four channels of loads,
filtered samples and gathers, checks mip subviews and uses the same view
for a comparison where two of four taps pass. The test checks independent
expected values on R32 color, D16, D32, packed D32S8 and null inputs. D16 loads and
gathers use the uploaded integer codes divided by 65535. Filtering can round
to a stored depth step. The other channels, comparison and guards stay exact. Invalid late replacements
must fail before any output changes.

On an Apple M3 Ultra running macOS 27.3, the authored legacy recording with
Metal Shader Converter 4.0.1 differed from the native result in 40 bytes
of missing channels on D32 and 67 bytes on D16. Each replay reproduced its own expected bytes through
alternating submissions. A strict comparison against that recording reports
a mismatch. A separate private dispatch that consumed red matched all four
captured resources, including 35,584 changed bytes, with both validators
enabled. These results cover those inputs and that device.

To compare a trusted local recording, set `CAPTURE` to its path and keep
validation enabled. The single trial exercises both native optimization
settings for correctness.

```sh
work=$(mktemp -d "$CARGO_TARGET_DIR/depth.XXXXXXXX")
export PORT_SHADER_CACHE="$work/shaders" PORT_PSO_CACHE="$work/pso" PORT_SHADER_CACHE_FALLBACK=0
export PORT_SHADER_COMPILER=native PORT_SHADER_BACKEND=inprocess
cargo build --locked -p d3d12-replay --target aarch64-apple-darwin
replay="$CARGO_TARGET_DIR/aarch64-apple-darwin/debug/d3d12-replay"
"$replay" --dispatch "$CAPTURE" --native
"$replay" --measure-dispatch "$CAPTURE" --warmup 1 --trials 1 --label validation > "$work/check.json"
```
