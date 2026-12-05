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

## Data graphs

Use [`vulkan_shader::program::tensor`](src/vulkan_shader/program/tensor.rs)
for one validated [SPV_ARM_graph](https://github.khronos.org/SPIRV-Registry/extensions/ARM/SPV_ARM_graph.html)
entry per module. Pass the actual entry name, `model: None` and no specialization
to `tensor::translate`. It reads the graph signature, interface variables, input
and output indices, typed constants and extended instructions. It checks the
[TOSA.001000.1 operand mapping](https://github.khronos.org/SPIRV-Registry/extended/TOSA.001000.1.html)
and [TOSA 1.0.1](https://www.mlplatform.org/tosa/tosa_spec_1_0_1.html)
shape equations, types and attributes before emitting one kernel per operation.
No other stage or Metal function constants are needed.

| Operator | Implemented arithmetic |
| --- | --- |
| AVG_POOL2D | FP32 NHWC. Each window weights only the in-bounds elements by their reciprocal count. This also avoids overflowing an unnormalized sum for large finite averages. |
| CONV2D | NHWC input and OHWI weights with independent stride, dilation and padding. FP32 fused products or signed byte products after both zero point subtractions with checked i32 accumulation. Add a scalar broadcast or per-channel bias after the dot product. Skip padded products. |
| CAST | Integer widths 8, 16 and 32, with sign extension or low-bit truncation. |
| RESCALE | Per-tensor or final-axis multipliers, integer zero points, single rounding with 16- or 32-bit multipliers, optional double rounding with 32-bit multipliers, and saturation. Unsigned endpoints follow the operator flags. |

The floating point `local_bound` attribute selects an accuracy criterion.
The interface preserves it. Both settings use the same direct dot product.
Compile with the reflected safe math flags. Keep the original
source digest, exact library, exports and `arm_graph/v1` JSON together.
The ordered export names include a digest of the plan. Check library bytes
against the stored artifact digest before loading. The names alone do not
authenticate the artifact.

### Optimize a graph before export

The [program tool](../../docs/VULKAN_PROGRAMS.md#export-optimized-spir-v)
can share repeated scalar and composite constants in a supported
[ARM graph](https://github.khronos.org/SPIRV-Registry/extensions/ARM/SPV_ARM_graph.html).
It compares the type and all operand bits. It rewrites only known ID
positions, including the inputs of the supported
[TOSA instructions](https://raw.githubusercontent.com/KhronosGroup/SPIRV-Headers/main/include/spirv/unified1/extinst.tosa.001000.1.grammar.json).
Literal words, external graph constants and host tensor identities keep
their meanings. Import must produce the same checked execution description
apart from the input digest. The device tests below build and replay both
forms of the three sample graphs with the same model inputs and CPU checks.
The same integer domain restrictions apply after optimization.

### Supplying a graph to Metal

1. Read `Interface::parse(&interface, &functions)`. The `tensors` keys are
   SPIR-V value IDs. Every tensor specifies its storage, element, static
   dimensions and byte count. Only distinct, dense row-major little-endian
   storage is supported. Each rank is 1 through 32, each dimension is
   positive and the byte length must fit u32 and the device buffer limit.
2. For every input provide an `Input` with `Resource::Descriptor { set, binding }`
   and for each external model operand use `Resource::GraphConstant(id)`.
   These namespaces are independent. Use the source pipeline's fixed constant
   data for its model. A different set describes another model, which can
   reuse the generic kernels. No weights are inferred. Inline tensor data lives
   in the plan. `Interface::bind` requires an exact match for identity, shape,
   element and byte length, including every external operand exactly once.
3. A Vulkan adapter must check array element zero and the original resource
   descriptions, stage the logical bytes and copy outputs back as needed.
   `Shape::from_vulkan` accepts the reflected single-channel formats under the
   [Vulkan compatibility rules](https://docs.vulkan.org/spec/latest/appendices/spirvenv.html#spirvenv-tensor-formats).
   Integer bits retain their original width. Only the operator interprets
   signedness. Reject unsupported views, aliasing or synchronization needs.
4. With the Metal feature enabled, load the stored library with
   `program::load_library`. Call `tensor::link(device, library, functions, interface)`
   for a pipeline check, or retain `tensor::Pipeline::new` with the same
   arguments. Both validate the plan, check the exports and build every
   compute pipeline from that library. Linking does not supply a model.
5. Call `pipeline.execute(&inputs)`. This synchronous host allocates buffers,
   runs the dispatches and returns outputs by original graph index, with
   their set, binding and shape. For a separate implementation follow
   `execution` and `dispatches` in order, making writes visible between
   dispatches. Bind tensor IDs in `buffers` at consecutive slots from zero,
   destination last. Launch `threads_x` elements along X. Kernels guard excess
   threads in the final group.

When present, `unpredictable_flag_buffer` names one additional slot. Bind a
separate initially zero u32 there for each checked dispatch. Integer kernels
flag input-dependent TOSA `REQUIRE` violations, including accumulation
overflow and invalid scaling ranges. Read these words after completion.
If any is set, `Execution::unpredictable_dispatches` lists the indices and
the graph output is diagnostic only. A clear flag is specific to these integer
checks. It does not certify floating point conformance or host-side Vulkan use.

The importer declines other instruction sets, operators, type combinations,
dynamic shapes, tensor arrays, external operator attributes, specialization,
forwarded inputs or constants as outputs, and aliased outputs.
Graph payloads have **no shader header**. A host connecting these two interfaces
must stage each representation explicitly and preserve dependencies.

## Reproduce the checks

Use the external [Vulkan-Samples shaders at 65d2ec56](https://github.com/KhronosGroup/Vulkan-Samples/tree/65d2ec56/shaders/tensor_and_data_graph)
and a recent SPIRV-Tools with ARM grammar support. Set `PORT_TEST_VULKAN_SAMPLES`
to the absolute **shaders** directory and `PORT_TEST_SPIRV_VAL` to the validator
executable. These and `PORT_TEST_TENSOR_DIR` are test inputs only. Keep generated
modules and logs private. From the repository root run

```sh
export CARGO_BUILD_JOBS=2 CARGO_TARGET_DIR="$PWD/target"
export PORT_TEST_TENSOR_DIR="$PWD/out/tensor-proof"
export PORT_SHADER_CACHE_FALLBACK=0 MTL_DEBUG_LAYER=1 MTL_SHADER_VALIDATION=1
export MTL_SHADER_VALIDATION_REPORT_TO_STDERR=1
cargo test --locked -p dxil-metal --target aarch64-apple-darwin \
  --test vulkan_tensor -- --test-threads=1
cargo test --locked -p dxil-metal --target aarch64-apple-darwin \
  --test vulkan_tensor -- build_ --ignored --nocapture --test-threads=1
cargo test --locked -p dxil-metal --target aarch64-apple-darwin \
  --lib -- validate_normalized_tensor_stages --ignored --test-threads=1
```

For a separate playback process use the executable reported by Cargo for
`--test vulkan_tensor`. Set `test_bin` to its absolute path. Copy the shader
cache, graph libraries and JSON records into a fresh directory. Leave the
original modules, generated MSL and tool search path out of playback.

```sh
play=$(mktemp -d)
mkdir "$play/home" "$play/empty"
cp -R "$PORT_TEST_TENSOR_DIR/cache" "$play/"
cp "$PORT_TEST_TENSOR_DIR"/*.json "$PORT_TEST_TENSOR_DIR"/*.metallib "$play/"
(
  cd "$play" || exit
  env -i HOME="$play/home" TMPDIR="$play/home/" PATH="$play/empty" \
    PORT_TEST_TENSOR_DIR="$play" PORT_SHADER_CACHE="$play/cache" PORT_PSO_CACHE="$play/home/pso" \
    METAL_IRCONVERTER_DYLIB="$play/empty/missing" PORT_SHADER_BACKEND=cache-only \
    PORT_SHADER_CACHE_FALLBACK=0 MTL_DEBUG_LAYER=1 MTL_SHADER_VALIDATION=1 \
    MTL_SHADER_VALIDATION_REPORT_TO_STDERR=1 \
    "$test_bin" replay_ --ignored --nocapture --test-threads=1
)
```

## Scope and readbacks

At that revision, SPIRV-Tools v2026.5 gave the same per-file results for
Vulkan 1.3 and 1.4. Of 592 modules, 513 of 520 vertex, fragment or compute
modules passed, as did 71 of the other 72 modules. Three vertex, four fragment
and one closest-hit module failed validation. Only four compute shaders and
three graphs used these ARM features. Those seven valid originals define the
scope here.

The original four compute shaders and three authored stages passed Vulkan
1.3 and 1.4 validation before and after normalization. Apple Metal 4.0 offline
libraries targeted macOS 26. On an M3 Ultra the fresh process observed seven
disk hits, a rejected miss and no cache builds. The compute pattern and rotation
matched 741 float elements each. The two visualization shaders each matched
217,728 RGBA pixels including the untouched outer region. A separate point
draw and compute dispatch checked signed edge crossings, unsigned overflow,
row padding, default and explicit replacements and writes against sentinels.
The rotation inputs avoid GLSL rounding ties. Metal API and GPU validation
were enabled.

The graph producer validates each original and each authored control under
both Vulkan targets. Graph replay uses saved library bytes and JSON with a
checked library digest. These are separate from the shader cache hit count.
On the M3 Ultra the three original graphs linked six kernels. All original
descriptors were in set zero, input at binding zero and output at binding one.

| Original graph | External model constants | Device comparison |
| --- | --- | --- |
| Pooling | None | All 75 FP32 outputs compared with an f64 reference including clipped borders. A second case averages large finite inputs. |
| FP32 convolution | ID 0 weights [3,3,3,3], ID 1 bias [3] | All 1,200 outputs compared with f64 for each of two distinct supplied models. A separate NaN affected exactly the expected footprint. |
| Quantized convolution | ID 0 byte weights [4,3,3,4]. Bias is inline. | RESCALE, CONV2D, CAST and RESCALE ran in order. All 3,686,400 defined output bytes matched an independent sparse convolution, including 1,119,274 nonzero bytes. |

Both original 32-bit rescales use shift two. TOSA section 4.5.5 requires the
value after zero point subtraction to lie in `[-2, 2)`. The exact comparison
uses binary input and signed spatial taps chosen to stay within that interval.
Changing one input and changing one weight separately tripped the first and
last dispatch flags. Neither run counts as an equality check.

Three authored graphs linked five further kernels. They checked two batches,
asymmetric padding, dilation, non-default model IDs, integer overflow, signed
truncation, double rounding, saturation and two outputs assigned in reverse
order. The latter compared sign extension and 16-bit scaling on every byte.
Wrong libraries and incomplete model bindings failed.

A separate replay passed the original preprocessing shader's result to the
original FP32 graph, then passed its output to the original rotation shader.
It waited for completion and repacked the actual bytes between stages. All
1,200 values matched at each boundary. This reused two shader cache entries
with two further disk hits and no builds. See the
[device comparisons](tests/vulkan_tensor/graph_device.rs) for inputs and
floating point tolerances. These are focused direct Metal tests on one device.
Live Vulkan execution, image aliasing, application linkage, signed distribution
and full TOSA conformance remain outside this evidence.
