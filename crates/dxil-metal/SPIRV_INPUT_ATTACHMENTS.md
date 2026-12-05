# Vulkan input attachments in native Metal fragments

Use `dxil_metal::spirv_metal` for offline production. A native encoder must
supply the pass described below. Upstream MoltenVK remains the Vulkan device
and runtime. This extension makes no change to default runtime selection.

## Select the pass before compiling

Validate the original module for its Vulkan environment. Resolve the
[fragment input attachment interface](https://docs.vulkan.org/spec/latest/chapters/interfaces.html)
against the actual subpass or dynamic rendering mappings **and** the bound
descriptor views. An input index, a descriptor binding and a Metal color
slot are three separate numbers. Vulkan ignores the SPIR-V image type's
`Depth` operand, as explained in the [Khronos depth guide](https://docs.vulkan.org/guide/latest/depth.html).
The same type can serve both color and depth views.

Set `ShaderOptions.input_attachments` before `prepare` or `translate`.
Its `sources` map is keyed by the original `(descriptor set, binding)`.
For example, the following pass uses a stored depth view, reads color
attachment 2 in place and reads any remaining inputs as stored colors.

```rust
use dxil_metal::spirv_metal::{extensions::attachments::Source, ShaderOptions};

let mut options = ShaderOptions::default();
options.input_attachments.sources.insert((0, 4), Source::StoredDepth);
options.input_attachments.sources.insert((1, 0), Source::FramebufferColor(2));
```

| Source | Metal operation | Host obligations |
| --- | --- | --- |
| `StoredColor` (default) | Integer texel read on a typed 2D texture | Preserve and expose the full producer result before the consumer pass. No overlapping writes. |
| `StoredDepth` | Read a depth texture and form `(D, 0, 0, 1)` | Supply the matching depth aspect. An unnumbered input requires the dynamic rendering depth mapping. |
| `FramebufferColor(c)` | Read `[[color(c)]]` in the current render pass | Use a single-sample, compatible four-channel target. Load or clear the right contents. Preserve write masks, blend state and ordering. |

For a stored input, finish the producer encoder, store its contents and
establish visibility before using the shader-readable view. Preserve
unresolved samples. A memoryless target cannot serve as a stored view.
Splitting a pass is valid only when the renderer can preserve all its state,
dependencies, other attachments and effects. A frozen copy cannot implement
feedback from earlier overlapping fragments in the same draw.

For framebuffer fetch, require hardware support for programmable blending.
For overlapping writes, establish that the Vulkan access is ordered and
supply that order. For example, the
[Khronos ordered attachment sample](https://docs.vulkan.org/samples/latest/samples/extensions/rasterization_order_attachment_access/README.html)
reads the current color while blending in the shader. Disable fixed-function
blending when the original pipeline does so. Do not blend the result twice.
For read-only color targets, disable color writes to those slots. See
[Apple's deferred shading example](https://developer.apple.com/documentation/metal/rendering-a-scene-with-deferred-lighting-in-swift)
and the fragment inputs and imageblocks in the
[Metal Shading Language specification](https://developer.apple.com/metal/Metal-Shading-Language-Specification.pdf).

## Coordinates and defined results

* The [Vulkan SPIR-V environment](https://docs.vulkan.org/spec/latest/appendices/spirvenv.html#VUID-StandaloneSpirv-SubpassData-04660)
  requires a constant `(0,0)` coordinate for `SubpassData`. The
  [render pass](https://docs.vulkan.org/spec/latest/chapters/renderpass.html)
  supplies the fragment's framebuffer coordinates and layer. For stored
  views the compiler uses `floor(position.xy)` with an upper-left origin.
  Keep the real framebuffer origin, including when the viewport, scissor
  or render area starts elsewhere. Do not subtract a viewport offset.
* Rebase the descriptor view to its base mip and array layer. Level zero in
  that view is the selected mip. A single layer uses a 2D view. With
  `input_attachments.layered = true`, supply 2D array views for stored
  inputs and route primitives to the correct `render_target_array_index`.
  A tile read uses the layer of its render target. The native helper expects
  tile targets rebased to level and slice zero as well.
* A multisampled stored read uses the original `Sample` operand at the
  original control-flow site. Keep the correct sample count and numbering.
  Supply defined, in-range samples and initialized texels. Use compatible
  formats, aspect, precision, identity swizzle and component conversion.
  Missing components follow the Vulkan [image read rules](https://docs.vulkan.org/spec/latest/chapters/images.html).
* No parity is inferred from uninitialized contents, unsynchronized
  feedback, invalid descriptor indices or other undefined accesses. Larger
  fragments can have implementation-dependent input selection. Decline
  such passes. Require ordinary one-pixel coordinates, matching sample
  locations and layers, and no render transform, amplification, multiview
  or rate/density mapping.

## Consume the emitted contract

Read **every** entry in `ShaderTranslation::requirements()`, also persisted
in reflection. Direct texture slots alone cannot establish pass compatibility.
`input-attachments-v1` holds a JSON string. An example decoded value follows.

```json
{
  "layered": false,
  "inputs": [
    {"set": 0, "binding": 4, "input_attachment_index": 1, "numeric": "float", "multisampled": false, "source": "stored_depth", "texture_slot": 6},
    {"set": 1, "binding": 0, "input_attachment_index": 3, "numeric": "float", "multisampled": false, "source": {"framebuffer_color": 2}, "texture_slot": null}
  ]
}
```

1. Use `spirv_metal::extensions::attachments::Requirements::from_reflection`
   on the produced or reopened library. Stored views keep the original
   descriptor identity in the active binding plan. A tile input consumes
   its specified color slot instead. A null input index denotes an
   unnumbered depth input. Only the final emitted contract describes the
   Metal interface. Temporary flat locations in the prepared IR carry
   non-native attributes through Naga and need no matching vertex varying.
2. Reconstruct `Pass` with the actual mappings and view properties.
   `check_pass` checks the supplied state. The renderer must establish
   descriptor equivalence, visibility, feature support, device limits,
   sample ordering, any heap aliasing and the rest of the Vulkan pipeline.
   Reject unmet obligations, including on cache hits. Recompile when the
   selected sources or layered mode change. Re-emitting with a different
   binding layout reports the new texture slots.
3. With the `metal` feature, call `Requirements::snapshot` with that state,
   `native::RenderTargets` and the descriptor textures. It checks actual
   dimensions, sample counts, layer shape, supported formats, color
   mappings and load actions. It declines stored views sharing a backing
   texture with a current target. Bind the returned snapshot to the
   fragment argument table, add residency, commit and use the residency
   set, and keep the snapshot and resources alive through completion.
   Bind all remaining resources, including any
   [descriptor arrays](SPIRV_DESCRIPTOR_ARRAYS.md), according to their
   own contracts. The [draw tests](src/spirv_metal/checks/gpu/attachments.rs)
   exercise this sequence.

The importer handles one upper-left fragment entry, direct ordinary
`UniformConstant` descriptors and four-component 32-bit floating, signed
or unsigned [SPIR-V image reads](https://registry.khronos.org/SPIR-V/specs/unified1/SPIRV.html#OpImageRead).
It checks zero integer coordinates and accepts only the explicit sample
operand for multisampled reads. It declines unsupported cases including
indirect attachment handles, arrays of input attachments, aliased input
indices, stencil, explicit layer/view builtins, depth feedback and
multisampled tile fetch. Other tile-image instructions have no implementation
here. A bare unused `InputAttachment` capability creates no pass obligation.

## Reproduce the checks

Use a physical Metal 4 Mac, offline Xcode Metal tools and `spirv-val` on
`PATH`. Point `PORT_TEST_VULKAN_SAMPLES` at the unmodified
[pinned shaders directory](https://github.com/KhronosGroup/Vulkan-Samples/tree/65d2ec562c5d34ab025e208b4588be102b9f86b7/shaders).
The ignored iOS compile test also requires both mobile SDKs.

```sh
CARGO_BUILD_JOBS=2 MTL_DEBUG_LAYER=1 MTL_SHADER_VALIDATION=1 \
MTL_SHADER_VALIDATION_ENABLE_ERROR_REPORTING=1 \
MTL_SHADER_VALIDATION_REPORT_TO_STDERR=1 \
cargo test --locked -p dxil-metal --lib --target aarch64-apple-darwin -- \
  attachments --include-ignored --nocapture --test-threads=1
```

SPIRV-Tools v2026.5 produced the same validity results for Vulkan 1.3
and 1.4 across all 592 tagged modules.

| Modules | Valid | Invalid |
| --- | ---: | ---: |
| Vertex | 223 | 3 |
| Fragment | 251 | 4 |
| Compute | 39 | 0 |
| Other stages | 68 | 1 |
| No entry point | 3 | 0 |

All 15 modules declaring `InputAttachment` are valid fragments. Thirteen
contain a total of 37 attachment reads. The
[external tests](src/spirv_metal/checks/gpu/attachments/external.rs)
pin their SHA-256 digests. SPIRV-Tools checks both the original bytes and
the private copy immediately after attachment lowering. The latter still
needs the checked Metal stage attributes before execution.

On M3 Ultra, 19 draws of original fragments and 16 authored cases ran
with independent vertices, bound inputs and full-image CPU comparisons.
Twelve original fragments have observable attachment
effects in these controls. The transparent GLSL fragment reads an attachment
without affecting its output. Its HLSL and Slang counterparts only declare
the capability. The draws also distinguish ordered overlapping color
feedback from a separate black input, exercise a nonzero point-light count
to make depth observable, and select different uniform buffers on adjacent
pixels in both array variants. Authored controls cover integer color,
depth components, per-pixel sample selection, layered rendering, offset
viewports, and views starting at a nonzero mip and slice.

Each tested fragment library is compiled offline. A new cache-only process
with an empty tool search path checks a hit, a neighboring miss and zero
compiles. The draw uses its returned library bytes after checking the
metadata. All 15 originals also built for iOS 26 device and simulator with
deployment header checks. These results establish native fragment tests
and offline libraries only. They leave mobile execution, complete sample
applications, MoltenVK integration and signed package verification open.
