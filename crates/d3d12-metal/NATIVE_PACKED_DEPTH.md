# Sampling packed D32S8

A native DXIL compute, vertex or fragment shader can read the two planes
of one single-sample `R32G8X24_TYPELESS` texture. Each binding needs an
explicit 2D or 2D array SRV. The [Direct3D plane assignments](https://microsoft.github.io/DirectX-Specs/d3d/PlanarDepthStencilDDISpec.html)
and [default component values in section 19.1.3.3](https://microsoft.github.io/DirectX-Specs/d3d/archive/D3D11_3_FunctionalSpec.htm)
determine the result. Each operation must also be supported by the shader
translator and pass the usual sampler checks.

| Plane | D3D view | Default read | Supported use |
|---|---|---|---|
| 0 | `R32_FLOAT_X8X24_TYPELESS` | `(depth, 0, 0, 1)` | Float loads, ordinary filtering, gathers and comparison sampling with identity mapping |
| 1 | `X32_TYPELESS_G8X24_UINT` | `(0, stencil, 0, 1)` | Unsigned loads, including explicit component mappings |

The [Metal language specification](https://developer.apple.com/metal/Metal-Shading-Language-Specification.pdf)
leaves missing depth and stencil channels undefined. The renderer keeps
the combined Metal depth format and sets a [view swizzle](https://developer.apple.com/documentation/metal/mtltexture/swizzle)
of red, zero, zero, one. Ordinary reads see the D3D defaults. Comparison
instructions still operate on real depth. A sibling
[`X32_Stencil8` view](https://developer.apple.com/documentation/metal/mtlpixelformat/x32_stencil8)
supplies stencil from Metal red. Both views can stay bound together.
This uses the existing compiler, cache identity and descriptor layout.

## Checks at submission

The [plane check](src/metal/native/views/planes.rs) requires shader-readable
depth/stencil storage, sample count one, quality zero, a valid component map,
an exact mip and slice range, and zero resource LOD clamp. The parent must
allow depth/stencil and exclude UAV access. A typed DSV allocation or a D24
allocation with the same Metal format lacks this proof.

The [queue](src/metal/native/validate.rs) checks the final view against
the retained source copied into the Metal pool. A tracked descriptor copy
retains the original write, including an invalid plane that happens to
encode the same bytes as a valid one. Residency and lifetime checks still
apply. Guarded indexed texture directories retain their own restrictions.

Both planes share one owner for alias checks. An overlapping write to
either plane conflicts with a shader read. Distinct overlapping placed
allocations cannot participate together, even as readers. Switching owners
between operations still requires the appropriate aliasing barrier.

For a simultaneous [depth attachment](NATIVE_DEPTH_ATTACHMENT.md), the
pipeline and typed DSV must match. Both read-only flags suffice if the
installed state cannot write either plane. D3D12 can also use an unflagged
real attachment when depth writes, stencil and depth bounds are disabled.
The caller supplies the [resource transitions](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/ne-d3d12-d3d12_resource_states).
The renderer checks the effective accesses on each draw. It keeps both
[stores](https://developer.apple.com/documentation/metal/setting-load-and-store-actions)
and their dependencies for readable native packed storage. A volatile
descriptor can select either plane after the draw has been recorded.

## Recording and replay

Stock reference capture keeps the converter's Metal view. For older bare
depth views, [native replay](src/metal/dispatch_snapshot/execute/native.rs)
uses the explicit D3D origin to select the mapped depth view. Recreating
the descriptor must match the relocated slot exactly. Alternating runs
restore each kernel's view. Replay compares every retained byte.

An authored recording that observes bare Metal depth channels can differ
from the D3D result. Test each kernel against its own expected output and
keep the cross-kernel mismatch visible. Other shaders can also differ
after floating-point division and narrowing. [Direct3D sections 3.1.3 and
3.2.2](https://microsoft.github.io/DirectX-Specs/d3d/archive/D3D11_3_FunctionalSpec.htm)
describe the permitted arithmetic. Replay still counts every differing byte.

## Reproduce on a Metal 4 Mac

Run from the workspace root with the offline Metal tools available.
The capture tests also need Metal Shader Converter.

```sh
export CARGO_BUILD_JOBS=2 CARGO_TARGET_DIR="$PWD/target"
work=$(mktemp -d)
export TMPDIR="$work" PORT_SHADER_CACHE="$work/shaders" PORT_PSO_CACHE="$work/psos"
export PORT_SHADER_CACHE_FALLBACK=0 PORT_SHADER_MANIFEST=0 PORT_PSO_MANIFEST=0
export MTL_DEBUG_LAYER=1 MTL_SHADER_VALIDATION=1
export MTL_SHADER_VALIDATION_ENABLE_ERROR_REPORTING=1 MTL_SHADER_VALIDATION_REPORT_TO_STDERR=1
export MTL_SHADER_VALIDATION_ABORT_ON_FAULT=1
PORT_SHADER_COMPILER=native PORT_SHADER_BACKEND=inprocess PORT_ENC_STATS=1 PORT_RO_DSV_DONTCARE=1 \
  cargo test --locked -p d3d12-metal --target aarch64-apple-darwin --test gpu_native_bindings -- \
  --ignored --exact ordinary_depth::depth_reads resource_heap::placed_stencil::depth::placed_depth \
  --test-threads=1 --nocapture
cargo test --locked -p d3d12-metal --target aarch64-apple-darwin --lib -- \
  legacy_single_depth_relocation ro_dsv_dontcare --test-threads=1
cargo test --locked -p d3d12-metal --target aarch64-apple-darwin --test gpu_native_bindings -- \
  --ignored --exact ordinary_depth::replay::legacy_views --test-threads=1 --nocapture
cargo test --locked -p d3d12-replay --target aarch64-apple-darwin --test gpu_dispatch -- \
  --include-ignored --test-threads=1 --nocapture
cargo test --locked -p d3d12-metal --target aarch64-apple-darwin --test gpu_native_bindings -- \
  --exact native_descriptor_submission --test-threads=1 --nocapture
```

On an M3 Ultra running macOS 27.3, both validators passed these checks.
The [compute fixture](tests/gpu_native_bindings/ordinary_depth.rs) checks
all four lanes, border taps, a missing mip, comparison results and guards.
The [graphics fixture](tests/gpu_native_bindings/placed_stencil/planes.rs)
checks direct, indexed and indirect draws against exact color, depth and
stencil readbacks. It changes just the comparison layer, consumes a pending
clear in both stages, varies the stencil reference and rejects invalid
late replacements before any output changes. The [shader source](tests/fixtures/packed_depth.hlsl)
includes the DXC commands to rebuild both stages.

The descriptor test repeats these draws and dispatches in fresh loose and
sealed cache-only processes. Both used disk hits with zero shader conversions.
This verifies the fixtures on that device. It does not establish admission
for other live descriptors.
