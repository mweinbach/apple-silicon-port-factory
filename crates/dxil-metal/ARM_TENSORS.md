# ARM tensors on direct Metal

These are offline compiler and explicit host interfaces. MoltenVK still owns
the Vulkan device. Neither interface enables a Vulkan extension, interprets a
live tensor handle, imports optimal tiling or aliases a Vulkan image. A consumer
must implement the reflected contract and preserve visibility between uses.
Validate original modules for the Vulkan environment before translation.

## Shader buffers

[SPV_ARM_tensors](https://github.khronos.org/SPIRV-Registry/extensions/ARM/SPV_ARM_tensors.html)
defines the operations. Vulkan specifies
[per-element coordinate checks and replacement](https://docs.vulkan.org/spec/latest/chapters/VK_ARM_tensors/tensorops.html)
and [byte strides](https://docs.vulkan.org/refpages/latest/refpages/source/VkTensorDescriptionARM.html).
The importer rewrites direct tensor loads, size queries and scalar or array
accesses before ordinary normalization and combined sampler splitting. Naga
validates, specializes, binds and emits the resulting shader. The request
retains original bytes, capability declarations and additional requirements.

Read `requirements["arm_tensor"]` from the translation or saved reflection.
Use [Interface::parse](src/spirv_metal/extensions/tensor.rs) on that JSON
string. In `arm_tensor/v1`, each listed original descriptor uses one distinct
Metal buffer at its final reflected slot. Only non-null linear views in the
listed single-component format are admitted. Provide the raw little-endian
payload including any row padding. Use `TensorBinding::pack` with that format,
dimensions and optional Vulkan byte strides. It checks rank, layout, accessible
extent and the 32-bit size limit. Keep the header immutable for the dispatch or
draw and copy writable payloads back after completion.

| Buffer byte offset | Contents |
| --- | --- |
| 0 | Rank unsigned 32-bit dimensions, outermost first |
| 4 × rank | Rank unsigned 32-bit strides measured in elements |
| 8 × rank | First element of the linear payload |

Write the **whole packed byte length** to the indicated `size_index` of the
ordinary sizes buffer. Bind the other reflected resources and push constants
normally. Exclude aliases, overlapping host accesses and layouts requiring
format conversion. If an application needs staging, the host owns the copy
and synchronization. Never pass these libraries directly to the ordinary
Vulkan module bridge.

The current subset accepts a single vertex, fragment or compute entry, f32,
i32 or u32 elements, ranks 1 through 32, and at most 256 elements per access.
Rank, query axis, array lengths and optional replacement use ordinary constants.
Coordinates are 32-bit signed or unsigned arrays. The innermost coordinate
advances independently for each lane. Invalid reads return the specified
replacement or the Vulkan null value. Invalid writes leave memory untouched.
Nontemporal is a hint. Unsupported descriptor indirection, shape declarations
in shader stages, memory operands or barriers are declined. The ordinary
importer and stage limits also apply.

## Reproduce the shader checks

Use the external [Vulkan-Samples shaders at 65d2ec56](https://github.com/KhronosGroup/Vulkan-Samples/tree/65d2ec56/shaders/tensor_and_data_graph)
and a recent SPIRV-Tools with ARM grammar support. Set `TENSOR_TEST_SAMPLES`
to the absolute **shaders** directory and `TENSOR_TEST_VAL` to the validator
executable. These and `TENSOR_TEST_DIR` are test inputs only. Keep generated
modules and logs private. From the repository root run

```sh
export CARGO_BUILD_JOBS=2 CARGO_TARGET_DIR="$PWD/target"
export TENSOR_TEST_DIR="$PWD/out/tensor-proof"
export PORT_SHADER_CACHE_FALLBACK=0 MTL_DEBUG_LAYER=1 MTL_SHADER_VALIDATION=1
export MTL_SHADER_VALIDATION_REPORT_TO_STDERR=1
cargo test --locked -p dxil-metal --target aarch64-apple-darwin \
  --test vulkan_tensor -- --test-threads=1
cargo test --locked -p dxil-metal --target aarch64-apple-darwin \
  --test vulkan_tensor -- build_tensor_stages --ignored --nocapture --test-threads=1
cargo test --locked -p dxil-metal --target aarch64-apple-darwin \
  --lib -- validate_normalized_tensor_stages --ignored --test-threads=1
```

For a separate playback process use the executable reported by Cargo for
`--test vulkan_tensor`. Set `test_bin` to its absolute path. Copy only the JSON
and cache into a fresh directory. Leave the original modules, generated MSL
and tool search path out of playback.

```sh
play=$(mktemp -d)
mkdir "$play/home" "$play/empty"
cp -R "$TENSOR_TEST_DIR/cache" "$play/"
cp "$TENSOR_TEST_DIR"/*.json "$play/"
(
  cd "$play" || exit
  env -i HOME="$play/home" TMPDIR="$play/home/" PATH="$play/empty" \
    TENSOR_TEST_DIR="$play" PORT_SHADER_BACKEND=cache-only \
    PORT_SHADER_CACHE_FALLBACK=0 MTL_DEBUG_LAYER=1 MTL_SHADER_VALIDATION=1 \
    MTL_SHADER_VALIDATION_REPORT_TO_STDERR=1 \
    "$test_bin" replay_tensor_stages --ignored --nocapture --test-threads=1
)
```

The original four compute shaders and three authored stages passed Vulkan
1.3 and 1.4 validation before and after normalization. Apple Metal 4.0 offline
libraries targeted macOS 26. On an M3 Ultra the fresh process observed seven
disk hits, a rejected miss and no cache builds. The compute pattern and rotation
matched 741 float elements each. The two visualization shaders each matched
217,728 RGBA pixels including the untouched outer region. A separate point
draw and compute dispatch checked signed edge crossings, unsigned overflow,
row padding, default and explicit replacements and writes against sentinels.
The rotation inputs avoid GLSL rounding ties. Metal API and GPU validation
were enabled. This is direct Metal evidence on one device.
