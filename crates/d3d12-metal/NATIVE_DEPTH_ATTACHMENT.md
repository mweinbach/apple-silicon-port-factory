# Sampling a depth attachment during a draw

The [D3D12 resource state rules](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/ne-d3d12-d3d12_resource_states)
allow `DEPTH_READ` together with shader read states when the view is read-only
or the pipeline disables depth writes. A draw can still test depth. The caller
must supply the appropriate resource transitions. A clear or depth write
requires exclusive write access. Discarded contents have no expected value.

Native admission recognizes an unflagged, exact, single-sample D32 or D16
view of matching typeless storage when the bound pipeline disables writes,
stencil and depth bounds. The ordinary shader view still has to pass the
[depth SRV checks](NATIVE_R32_DEPTH.md). Combined depth/stencil graphics
reads get no new permission. A placed DSV replaced by a temporary attachment
for an inactive test retains its original binding restrictions.

The command list records access for each draw. Two pipelines sharing a
Metal render archive can install different depth/stencil states. Open passes
and queued indirect batches compare that access when deciding whether to
reuse an encoder. The existing descriptor dependency orders earlier writes
and pending clears before a potentially overlapping load. Submission still
checks the final descriptor, subresources, resource lifetime and heap owner.
A color attachment or enabled writer still conflicts with a shader read.
The renderer preserves the physical tile store and its dependencies where
a later read can observe the contents. Apple's
[load and store rules](https://developer.apple.com/documentation/metal/setting-load-and-store-actions)
leave the contents undefined after a `DontCare` store.

[D3D11.3 section 17.13](https://microsoft.github.io/DirectX-Specs/d3d/archive/D3D11_3_FunctionalSpec.htm)
requires an explicit read-only flag for simultaneous binding. The D3D11
shim marks the view's origin and applies the flags to Metal's
[depth write enable](https://developer.apple.com/documentation/metal/mtldepthstencildescriptor/isdepthwriteenabled)
and both [stencil write masks](https://developer.apple.com/documentation/metal/mtlstencildescriptor/writemask).
If a conflicting unflagged SRV reaches native admission, submission
still fails. Automatic D3D11 unbinding is outside this change. Native
recording also rejects a pipeline that would still write a flagged plane.

## Focused checks on a Metal 4 Mac

Run from the repository root with the offline Metal toolchain available.

```sh
work=$(mktemp -d)
export CARGO_TARGET_DIR="$PWD/target"
export CARGO_BUILD_JOBS=2 PORT_SHADER_COMPILER=native PORT_SHADER_BACKEND=inprocess
export PORT_SHADER_CACHE="$work/shaders" PORT_PSO_CACHE="$work/pso"
export PORT_SHADER_CACHE_FALLBACK=0 PORT_SHADER_MANIFEST=0 PORT_PSO_MANIFEST=0
export MTL_DEBUG_LAYER=1 MTL_SHADER_VALIDATION=1 MTL_SHADER_VALIDATION_REPORT_TO_STDERR=1
cargo test --locked -p d3d12-metal --target aarch64-apple-darwin --test gpu_native_bindings \
  -- --ignored resource_heap::placed_stencil::depth:: --test-threads=1 --nocapture
cargo test --locked -p win32-rt --target aarch64-apple-darwin --lib \
  -- d3d11::tests::read_only_dsv_flags d3d11::tests::depth_stencil_less --test-threads=1
```

The mesh fixture switches the write mask and checks equality, rejection,
late descriptor replacement and indirect root constants against color and
depth readbacks. The placed graphics fixture switches from testing to writing
and back with unchanged targets. The D3D11 test switches the read-only
plane while keeping the same depth/stencil state object. To exercise GPU
indirect command buffers separately, unset `MTL_SHADER_VALIDATION` and repeat
the renderer test with `PORT_EI_ICB=1 PORT_ICB_PREPASS_COMPUTE=1`.
