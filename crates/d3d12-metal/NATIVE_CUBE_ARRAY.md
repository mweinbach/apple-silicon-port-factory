# Sampling a cube SRV through a one-cube array

A native DXIL shader can declare a fixed `TextureCubeArray` sample and
receive a tracked `TextureCube` SRV. In this case the renderer can expose
the same six faces as element zero of a private Metal cube array. The
first use emits a warning. The [opposite direction](NATIVE_SINGLE_CUBE.md)
has a separate check.

This interpretation is a compatibility choice. D3D defines different
[cube](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/ns-d3d12-d3d12_texcube_srv)
and [cube array](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/ns-d3d12-d3d12_texcube_array_srv)
views. Its [GPU validation](https://learn.microsoft.com/en-us/windows/win32/direct3d12/using-d3d12-debug-layer-gpu-based-validation)
checks for incompatible descriptors. We know of no portable result for
the mismatched access, even if a particular dispatch selects element zero.

## What the shader sees

For a matching one-cube array, the fourth coordinate chooses a whole
cube. The direction selects a face in the usual +X, −X, +Y, −Y, +Z, −Z
order. See the [Direct3D functional specification, §5.3.8](https://microsoft.github.io/DirectX-Specs/d3d/archive/D3D11_3_FunctionalSpec.htm).
The [sampling rule](https://learn.microsoft.com/en-us/windows/win32/direct3dhlsl/dx-graphics-hlsl-to-sample)
rounds a finite floating array coordinate to nearest even and clamps
it to the visible array. Thus every such coordinate selects zero in a
one-element view. In a two-element view, 0.5 still selects zero, while
0.75 and 1.5 select one. This rule concerns sampling. It gives no permission
to clamp an out-of-range descriptor table index.

The original shader computes its own direction, array coordinate and
[sample level](https://learn.microsoft.com/en-us/windows/win32/direct3dhlsl/dx-graphics-hlsl-to-samplelevel).
Existing [array lowering](../dxil-metal/src/native_dxil/texture.rs) uses
the actual view length. The sampler and its filtering stay intact.
[GetDimensions](https://learn.microsoft.com/en-us/windows/win32/direct3dhlsl/dx-graphics-hlsl-to-getdimensions)
on the projected view sees one element and the selected mip count, even
if the allocation holds additional cubes.

## Admission and lifetime

* [The access check](src/metal/native/cube.rs) requires a singleton,
  fixed table SRV sampled as float by native DXIL compute, vertex or
  fragment code. Comparison, texel loads, writable access, dynamically
  selected descriptors and conditional admission cannot use this path.
* Submission resolves the final tracked write and its allocation. A
  cube selects faces 0 through 5 of square, single-sample 2D storage.
  Require a supported color cast, sample access, valid mapping, exact
  visible mips and zero resource LOD floor. The cube stores the floor
  in word 6 of the SRV. In the array layout that word means first face.
  Reconstruct the view from the original fields before accepting any
  normalized range. A 2D array of six slices does not qualify.
* [Metal texture views](https://developer.apple.com/documentation/metal/mtltexture/maketextureview%28pixelformat%3Atexturetype%3Alevels%3Aslices%3Aswizzle%3A%29)
  share storage. The [view registry](src/metal/native/registry/projections.rs)
  checks parent, range, type, sample count, format, swizzle and usage.
  The slice range counts faces and the array length counts cubes.
  Keep the view resident and the allocation pinned through execution.
* The [private table](src/metal/native/tables.rs) replaces only the
  approved texture ID. The guest heap remains unchanged. Independent
  parameters may read one heap entry with different types. All readers
  at one offset within a parameter must agree, including across draw
  stages. Normal placement and alias checks still use the original
  allocation, faces and levels. A write to a disjoint mip can pass live
  admission. A write overlapping even one sampled face and mip fails.

## Recording and comparison

The direct dispatch recorder requires the tracked write for this
mismatch. It saves the canonical cube description and original physical
relocation. [Snapshot validation](src/metal/dispatch_snapshot/cube.rs)
rechecks both against the original DXIL and root table. The snapshot
rules remain stricter about aliases. A UAV naming the projected
resource, overlapping placed allocations or an incompatible peer
prevents independent replay.

`Snapshot::requires_cube_array_projection()` and the
`capture.single_cube_array_projection` JSON field identify this direction.
The existing `single_cube_projection` identifies the reverse. Both can
be true on separate parameters. For either, replay requires the exact
checked native artifact, including timed replay. Recorded, linear and
substitute execution remain closed. Inspect and compare with

```sh
d3d12-replay --dispatch "$capture" --inspect
d3d12-replay --dispatch "$capture" --native --json
```

Keep the original capture intact. The comparison still checks every
retained byte against the observation, skips recorded execution and
fails on any difference. For a separate control, use a matching cube
array SRV with first face zero and one cube, preserving the format,
mapping, mip interval, shader and other inputs. Compare the projected
and matching native outputs first. Compare producers only with matching
descriptors. Report any differences independently. Agreement with a
mismatched observation alone cannot establish D3D correctness.

## Reproduce the public controls

On a Metal 4 Mac with the offline Metal tools and reference converter,
run from the repository root.

```sh
work=$(mktemp -d)
export CARGO_BUILD_JOBS=2 PORT_SHADER_BACKEND=inprocess
export PORT_SHADER_CACHE="$work/shaders" PORT_PSO_CACHE="$work/psos"
export PORT_SHADER_CACHE_FALLBACK=0 PORT_SHADER_MANIFEST=0 PORT_PSO_MANIFEST=0
export MTL_DEBUG_LAYER=1 MTL_SHADER_VALIDATION=1
export MTL_SHADER_VALIDATION_REPORT_TO_STDERR=1
export MTL_SHADER_VALIDATION_ENABLE_ERROR_REPORTING=1 MTL_SHADER_VALIDATION_ABORT_ON_FAULT=1
export PORT_SHADER_COMPILER=native
cargo test --locked -p d3d12-metal --lib --target aarch64-apple-darwin \
  -- native::cube:: dispatch_snapshot:: --test-threads=1
cargo test --locked -p d3d12-metal --test gpu_native_bindings --target aarch64-apple-darwin \
  -- --ignored cube::physical cube::replay:: --test-threads=1 --nocapture
PORT_SHADER_COMPILER=msc cargo test --locked -p d3d12-metal --test gpu_native_bindings \
  --target aarch64-apple-darwin -- --ignored --exact cube::physical --test-threads=1
cargo test --locked -p d3d12-metal --test gpu_native_bindings --target aarch64-apple-darwin \
  -- --exact native_descriptor_submission --test-threads=1 --nocapture
```

The [packed RGB test](tests/gpu_native_bindings/cube/array.rs) checks
all six directions, finite negative and large coordinates, halfway
rounding, mip endpoints, trilinear interpolation, swizzle, dimensions,
disjoint writes, untouched bytes and retries against independent values.
The [BC6H tests](tests/gpu_native_bindings/cube.rs) include indirect work
and [cross-stage readers](tests/gpu_native_bindings/cube/draw.rs).
The [recorder test](tests/gpu_native_bindings/cube/replay.rs) discards
the mismatched recording before submission, obtains its reference from
a separate matching recording and checks malformed relocations, shared
slots, aliases, artifact identity and restored repeats. The last command
also exercises cache-only and sealed playback.
