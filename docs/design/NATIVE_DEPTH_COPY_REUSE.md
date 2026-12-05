# Overlapping depth clears after a whole copy

The strict native D3D12 path can preserve late reads of a placed depth
texture when the application requests a full clear of a differently sized
texture at the same heap offset. It records the copy and the reads on the
original storage, then issues the requested clear on the replacement. A
`d3d` warning identifies the missing aliasing barrier and the two intervals
only when the queue accepts the entire batch.

This is a compatibility interpretation. Portable code should finish the old
reads, issue the aliasing barrier, then initialize the new attachment.
Microsoft describes the same-submission requirement, separate
`ExecuteCommandLists` boundaries and attachment initialization in
[CreatePlacedResource](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/nf-d3d12-id3d12device-createplacedresource).
The application remains responsible for states, cross-queue synchronization
and subsequent reinitialization.

## What makes the move possible

1. A direct list encodes an unconditional
   [CopyResource](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/nf-d3d12-id3d12graphicscommandlist-copyresource)
   as a real whole-texture blit. Both endpoints have identical typeless
   D32S8 descriptions and distinct private default placement heaps. Each
   texture has one mip, one slice, one sample, an opaque layout and only
   depth-stencil usage in its D3D flags. The runtime checks the actual
   Metal allocations, offsets, shape and format.
2. The next recorded placement operation requests a whole, writable
   D32S8 depth clear. The target has the same restrictions, allows typeless
   or typed storage, starts at the source offset and differs in width or
   height. The clear needs an exact view, no rectangles or predication and
   a finite, non-subnormal depth in range. An explicit alias barrier here
   takes the ordinary path.
3. The clear stays separate from ordinary pending clears. A draw can bind
   the new DSV only if the effective pipeline and actual memoryless pass
   avoid its storage. The usual simultaneous binding checks still apply.
   Supported native shader reads can use the old texture, including its real
   stencil. Submission resolves volatile descriptors again. A descriptor
   reaching the replacement while pending conflicts with the active source.
   Intervening fixed uses of either placement, alias barriers and operations
   with incomplete placement evidence prevent the move.
4. Before a temporal upscale or list close, a Metal producer barrier orders
   all earlier stages before the dedicated clear. Both planes use a clear
   load and a store. A subsequent encoder publishes both stores. The two
   barriers each cover all stages with device and aliased-resource visibility.
   See Apple's [producer barriers](https://developer.apple.com/documentation/metal/synchronizing-passes-with-producer-barriers)
   and [resource alias visibility](https://developer.apple.com/documentation/metal/mtl4visibilityoptions/resourcealias).
5. Admission checks the original live registrations. The source must own
   its exact interval and be the only active owner intersecting the clear.
   Growth cannot absorb another active tail. On shrink, the normal interval
   transfer leaves the suffix occupied. The ordinary alias and access
   operations consume the transfer and invalidate indexed reuse. A later
   return to the source needs its own valid ordering. Existing submission
   leases keep accepted work resident through completion.

## Observable stencil

The copy actually reads the overlapping owner. Under Microsoft's
[invalidation and inheritance rules](https://learn.microsoft.com/en-us/windows/win32/direct3d12/memory-aliasing-and-data-inheritance),
that access invalidates the **whole** differently shaped opaque replacement,
even if the intersection covers only its prefix. Prior stencil on that
replacement cannot be inherited. No assumption about the old stencil's
bits, the shader output or the target's first lifetime use is needed.

If the caller requests stencil, the pass stores the supplied byte. Otherwise
it initializes this invalidated plane to zero. **Later reads of the replacement
can observe that zero.** The warning reports this choice. The old stencil
remains intact through its final admitted read before the transfer.
An ordinary [depth-only clear](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/nf-d3d12-id3d12graphicscommandlist-cleardepthstencilview)
on initialized storage continues to preserve defined stencil.

## Focused check

On a physical Metal 4 device with the offline shader tools installed, run

```sh
CARGO_BUILD_JOBS=2 MTL_DEBUG_LAYER=1 MTL_SHADER_VALIDATION=1 \
  cargo test --locked -p d3d12-metal --test gpu_native_bindings \
  --target aarch64-apple-darwin -- --exact \
  resource_heap::placed_stencil::reuse::depth_copy_order --test-threads=1 --nocapture
```

Check that the native producer, loose cache reader and sealed player all
ran. A host without Metal can skip the fixture. The
[readback test](../../crates/d3d12-metal/tests/gpu_native_bindings/placed_stencil/reuse.rs)
checks both planes, padding, nonuniform late shader results, previously used
targets, growth, shrink and explicit ordering. It exercises descriptor
replacement, rejected batches, acceptance warnings and retirement while
the GPU waits. The
[implementation](../../crates/d3d12-metal/src/metal/native/registry/depth_reuse.rs)
uses the [ordinary placement checks](NATIVE_PLACED_RESOURCES.md) throughout.
