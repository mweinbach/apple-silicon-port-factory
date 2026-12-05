# Indirect stores on overlapping placed images

Strict native D3D12 can handle one missing legacy aliasing barrier per
qualifying dispatch. This is a warned compatibility decision. Applications
should order overlapping accesses and initialize the incoming renderable
subresource explicitly.

## Why a sparse store needs two proofs

The [legacy placed resource rules](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/nf-d3d12-id3d12device-createplacedresource#remarks)
require an aliasing barrier between actual conflicting uses within one
Execute. A bound SRV establishes only a possible read. Separately,
[writing a non-equivalent overlapping opaque texture](https://microsoft.github.io/DirectX-Specs/d3d/ResourceHeaps.html#metadata-initialization-and-resource-invalidation-for-placed-textures)
invalidates the other texture. Different sizes rule out inheritance here.

1. A confirmed write to the old image must already have invalidated the
   incoming image after its last possible use. An earlier recorded clear,
   a transition, or an inactive descriptor alone cannot prove this.
2. The new dispatch must actually reach at least one store inside that
   incoming image. Otherwise initializing it could destroy still-defined
   contents of the old image, including on a zero dispatch or a list that
   only hits the independent output.

When both hold, the backend orders the change of owner and initializes
only the invalidated image to transparent black. This is a choice for
unspecified discard contents. A partial writer can leave many holes.
Later reads can expose those values and change visible results. The
other output, if present, keeps its contents wherever the shader skips it.
There is no assumption about subsequent consumers.

## Checks at recording and submission

Both operations must be plain native indirect compute dispatches in the
same list, with one 12-byte command, no root changes, count or predicate.
The retained PSO, shader, root and threadgroup size must still agree.
The original dispatch uses its actual root template and original images.

[`TiledStores`](../dxil-metal/src/native_dxil/tiles.rs) checks both the
imported [DXIL](https://github.com/microsoft/DirectXShaderCompiler/blob/main/docs/DXIL.rst)
and the lowered graph. The caller compares the entire loaded binding plan,
including on cache hits. In the supported straight-line graph, a group
has 64 lanes and reads one four-byte structured element at group X. There
are one or two distinct write-only UAVs. Each lane unconditionally stores
once to each. For a word `w` and a lane `i`, every store uses

```text
x = 8 * (w & 65535) + (i & 7)
y = 8 * (w >> 16)   + (i >> 3)
```

The query checks the actual SSA edges, masks, shifts and store handles.
Other inputs can affect the values. A store may even write the value
already present. The witness establishes that the store occurs without
assuming a change in pixel values. No register number, resolution, list
content, unique-tile property or application identity selects this path.

At Execute the [placement walk](src/metal/native/registry/handoff/tiles.rs)
keeps ordinary simultaneous, extent, view, descriptor generation,
residency and alias checks. It consumes exactly one outstanding conflict.

- The last contact with the intact old allocation must be a possible
  whole, tracked, sole SRV read. An intervening overlapping use, split or
  matching grant ends this evidence. A later switch back needs its own
  permission. No synthetic D3D grant is inserted.
- This must be the incoming generation's first contact in this Execute.
  Both images are single-subresource private placed RT/UAV textures with
  the same supported typed format. The smaller image starts at the same
  heap offset, fits in the old span and grows in no dimension. The unused
  tail stays occupied. The consumer requires distinct whole images and
  tracked inputs. Private projected bindings cannot supply this proof.
- The [lifetime check](src/metal/native/registry/invalidation.rs) runs at
  publication under the placement lock. It requires successfully completed
  write evidence and ordered contacts on this queue. Both generations are
  reserved against unordered admission through diagnosis. A rejected
  recording can be repaired. Every retry resets the private GPU arguments.
  An accepted attempt counts as a contact even if its GPU check fails.

A dispatch can also read a different old image through an SRV. That read
can supply the predecessor for the next dispatch. The second transfer
requires its own placement, history and GPU checks, even when the two
dispatches use the same argument and list buffers. Failure at admission
rejects the entire Execute before either transfer runs.

## GPU order and failure

Final volatile descriptors may change after Close. A potential pair
therefore records the [checker](src/metal/image_handoff.metal) before
submission. Ordinary admission leaves the discard disabled and forwards
all three original group counts. A sealed utility library without the
optional checker retains the ordinary explicit path.

An exceptional transfer starts both indirect grids at zero. At the
actual execution point the checker reads the GPU
[dispatch arguments](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/ns-d3d12-d3d12_dispatch_arguments).
It requires `[X, 1, 1]` with `1 <= X <= 65535` and `X` within the exact
live list view. One group scans the executed prefix. Lane zero of each
guest group reaches its tile origin, the minimum in both coordinates.
Any in-range origin suffices, even at a clipped edge. Only a hit opens
the typed initialization and the original dispatch with unchanged counts.
[Metal queue barriers](https://developer.apple.com/documentation/metal/mtl4commandencoder/barrier%28afterstages%3Abeforequeuestages%3Avisibilityoptions%3A%29)
order the prior work, check, initialization and guest dispatch in separate
encoders, using all stages on both sides and both device and
[alias visibility](https://developer.apple.com/documentation/metal/mtl4visibilityoptions/resourcealias).

The [ordered report](src/metal/native/tiles.rs) warns only on a successful
witness. A failed check suppresses both launches and reports a hard
execution error before subsequent guest signals can pass. As with the
direct origin check, the rest of a submitted batch has no rollback. Code
must treat the failed submission as an error. No fallback shader runs.

## Focused checks

The public [fixture](../dxil-metal/tests/fixtures/image_tiles.hlsl) includes
DXC rebuild commands. The [Metal tests](tests/gpu_native_bindings/handoff/tiles.rs)
check every output texel, including clipped tiles and preserved holes.
They cover both choices of conflicting target, late GPU copies, negative
controls and ordered failure delivery. A paired writer followed by a
single-output writer exercises separate lists, a late admission refusal
and retry, an explicit second transfer and a suppressed second transfer.
The parent test launches fresh native, loose cache-only and sealed
cache-only children. Check stderr for both Metal validators and the
intended denial diagnostics on a physical device.

```sh
export CARGO_BUILD_JOBS=2 MTL_DEBUG_LAYER=1 MTL_SHADER_VALIDATION=1
export MTL_SHADER_VALIDATION_ENABLE_ERROR_REPORTING=1
export MTL_SHADER_VALIDATION_REPORT_TO_STDERR=1 MTL_SHADER_VALIDATION_ABORT_ON_FAULT=1
cargo test --locked -p dxil-metal --lib --target aarch64-apple-darwin -- native_dxil::tiles::tests --test-threads=1
cargo test --locked -p d3d12-metal --test gpu_native_bindings --target aarch64-apple-darwin -- handoff::tiles::tiled_image_submission --test-threads=1 --nocapture
```
