# A write-only UNORM declaration on an RGBA16Float UAV

Native DXIL compute accepts one numeric mismatch for a fixed 2D UAV.
When a `UNormF32` declaration such as `RWTexture2D<unorm float4>` uses
an exact `R16G16B16A16_FLOAT` view, the renderer writes the shader's
floats using the bound view's conversion.
It adds no saturation, substitutes no view and leaves explicit shader math
intact. The first admitted group using this interpretation logs a warning
on the `d3d` target.

**This is a compatibility choice.** The
[typed UAV declaration](https://learn.microsoft.com/en-us/windows/win32/direct3dhlsl/dcl-uav-typed--sm5---asm-)
requires matching types. The
[D3D11.3 functional specification](https://microsoft.github.io/DirectX-Specs/d3d/archive/D3D11_3_FunctionalSpec.htm)
distinguishes that requirement (§22.3.42) from conversion by the actual
typed UAV on store (§22.4.9). The
[D3D12 modifier guidance](https://learn.microsoft.com/en-us/windows/win32/direct3d12/typed-unordered-access-view-loads)
addresses typed loads. None of these gives a portable result for this
mismatched store. A converter readback of that pairing is an observation.
Keep exact replay failures, including small floating-point differences.

## What the view does

[DXC component 14](https://github.com/microsoft/DirectXShaderCompiler/blob/main/include/dxc/DXIL/DxilConstants.h)
is `UNormF32`. The [native verifier and emitter](../dxil-metal/src/native_dxil/texture.rs)
require all four float operands and a full write mask for this
[DXIL texture store](https://github.com/microsoft/DirectXShaderCompiler/blob/main/docs/DXIL.rst#texturestore).
The emitted `texture2d<float, access::write>` supports both normalized and
floating-point color storage. A write outside the view is discarded.
See the [Metal Shading Language specification](https://developer.apple.com/metal/Metal-Shading-Language-Specification.pdf)
§§2.9, 6.13 and 8.7, and the
[Metal pixel format capabilities](https://developer.apple.com/metal/Metal-Feature-Set-Tables.pdf).

For matching D3D declarations, §§3.2.2 and 3.2.3.6 give different
conversions. These are also the controls for the chosen interpretation.

| Actual view | Conversion | Stored words for `(-2, 0.25, 1.5, 0.5)` on M3 Ultra |
| --- | --- | --- |
| `R16G16B16A16_UNORM` | Clamp to [0, 1], scale by 65535 and round. NaN maps to zero. D3D specifies a conversion tolerance. | `0000 4000 ffff 8000` |
| `R16G16B16A16_FLOAT` | Narrow to binary16 toward zero. Finite overflow reaches signed maximum finite magnitude. Infinities retain their sign. Only the NaN class is checked. | `c000 3400 3e00 3800` |

Metal §8.7 describes nearest-even rounding for half and allows variation
for NaNs. §1.6.7 also specifies a texture write rounding option whose
default is hardware native. The measured M3 Ultra stores truncated the
halfway case, preserved signed zero, half subnormals and infinities, and
produced a half NaN. Repeat the word checks on other devices and toolchains.

In particular, 1 and its immediate float32 predecessor yield different
half words (`3c00` and `3bff`) and the same UNORM16 word (`ffff`).
Small differences in the shader's input to a store can survive one
conversion and disappear under the other.

## Admission and caches

* [Admission](src/metal/native/validate.rs) requires a single fixed table
  slot and a native DXIL compute store. It excludes loads, dimension
  queries, atomics, counters, coherent and ordered access, dynamic selectors
  and promotion to Metal `read_write` by any other UAV. The general numeric
  check and advertised format support stay unchanged.
* [View qualification](src/metal/native/read_write.rs) needs the same typed
  format on the allocation and the view, one sample, one layer, plane zero
  and one valid mip. A default UAV selects mip zero. The actual Metal
  texture and retained view must agree on type, format, usage, subresource
  geometry, identity mapping and parentage. A typeless backing, a projected
  view or matching format width alone is insufficient.
* At submission the final 24 bytes must agree with a successful tracked
  write or copy, its live generation and the published Metal source ID.
  Normal placement checks and lifetime pins still apply. The mip must
  be disjoint from every other shader argument, even a second UAV with the
  same ID. Untracked bytes cannot grant the exception.
* There is no new setting, compiler selection, cache key or wire field.
  A compatible existing native library can run with its recorded binding
  contract if the player implements this rule and the live checks pass.
  Older players retain their rejection. Missing or inconsistent binding
  metadata cannot establish eligibility. Replay also needs the original
  D3D view descriptions. A Metal-only recording cannot supply that proof.

## Reproduce on a Metal 4 Mac

From the workspace root, use the offline Xcode Metal tools. Check validation
stderr as well as the test result.

```sh
export CARGO_BUILD_JOBS=2 CARGO_TARGET_DIR="$PWD/target"
export MTL_DEBUG_LAYER=1 MTL_SHADER_VALIDATION=1
export MTL_SHADER_VALIDATION_ENABLE_ERROR_REPORTING=1
export MTL_SHADER_VALIDATION_REPORT_TO_STDERR=1 MTL_SHADER_VALIDATION_ABORT_ON_FAULT=1
export PORT_SHADER_CACHE_FALLBACK=0 PORT_SHADER_MANIFEST_FALLBACK=0 PORT_PSO_MANIFEST_FALLBACK=0
export PORT_SHADER_MANIFEST=0 PORT_PSO_MANIFEST=0
work=$(mktemp -d)
export PORT_SHADER_CACHE="$work/shaders" PORT_PSO_CACHE="$work/pso"
cargo test --locked -p d3d12-metal --target aarch64-apple-darwin --lib -- \
  metal::native::read_write --test-threads=1
PORT_SHADER_COMPILER=native PORT_SHADER_BACKEND=inprocess METAL_IRCONVERTER_DYLIB="$work/absent" \
  cargo test --locked -p d3d12-metal --target aarch64-apple-darwin --test gpu_native_bindings -- \
  unorm_store::physical --exact --ignored --test-threads=1 --nocapture
cargo test --locked -p d3d12-metal --target aarch64-apple-darwin --test gpu_native_bindings -- \
  native_descriptor_submission --exact --test-threads=1 --nocapture
```

The [physical test](tests/gpu_native_bindings/unorm_store.rs) uses the
[same authored stores](tests/fixtures/unorm_store.hlsl) for matching FLOAT,
matching UNORM and mismatched FLOAT. It checks raw words, protected texels,
a separate mip and submission after late replacement. Invalid cases must
fail before even the first copy executes. The descriptor test repeats the
native checks in fresh loose and sealed cache-only processes.

With Metal Shader Converter installed, repeat the focused physical command
using `PORT_SHADER_COMPILER=msc` and a working converter. This runs only the
two matching controls. The separate ignored `unorm_store::msc_observation`
test records whether that converter also chooses FLOAT for the mismatch.
