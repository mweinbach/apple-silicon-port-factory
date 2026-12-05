# Vulkan physical storage buffers on Metal

The `spirv_metal::extensions::address` extension lowers typed
`PhysicalStorageBuffer64 GLSL450` accesses in the existing Rust compiler.
Use `prepare`, select the layout, and call `emit_vulkan`. Inspect **every**
requirement before submitting the result. A physical address is a 64-bit
value in the original interface. The extension consumes no extra Metal
binding, changes no stage location, and requires no special attachment.

## Host contract

The key `physical_storage_buffer.v1` is in `ShaderTranslation::requirements()`
and in the cached reflection JSON under `requirements`. Its value is a JSON
string. Pass that string to `AddressRequirements::parse`. Reject unknown keys
or versions unless the consumer implements them too.

| Field | Host obligation |
| --- | --- |
| `representation = metal_buffer_gpu_address_le64` | Supply the live [MTLBuffer.gpuAddress](https://developer.apple.com/documentation/metal/mtlbuffer/gpuaddress) plus the byte offset on the executing device, little endian. Rebuild address-bearing data after relocation. |
| `residency = all_reachable_buffers_until_completion` | Make every reachable allocation resident, including indirect write destinations and buffers reachable through other pointers. Keep resources alive and synchronize producers and consumers. |
| `bounds = caller_ensures_valid_aligned_access` | For each executed dereference ensure the entire footprint belongs to a valid buffer range and meets the declared alignment. Address arithmetic alone does not access memory. |
| `direct_overlap = no_conflicting_writes` | Physical addresses can alias each other under the source rules. This contract excludes conflicting writes across direct arguments and physical accesses. Respect the [Metal shader argument rules](https://developer.apple.com/metal/Metal-Shading-Language-Specification.pdf#page=134). |
| `accesses` | Static reads and writes with surviving intrinsic declarations, in source instruction order. Each describes the base alignment and ordered byte offsets and widths of the scalar lanes in one transfer. `address64` identifies a stored physical pointer. An integer can also carry address bits. |

Use the source interface and reflected `BindingPlan` for ordinary descriptors,
push data and runtime size words. An access record can execute zero or many
times. It describes a footprint relative to the **computed** pointer. It does
not enumerate allocations, control-flow conditions or all dynamic offsets.

With the `metal` feature, `ResidentBuffers::new(device, buffers)` retains
the supplied buffers and commits a [residency set](https://developer.apple.com/documentation/metal/simplifying-gpu-resource-management-with-residency-sets).
Call `use_on` on each recording Metal 4 command buffer before encoding the
affected work. Keep the set through completion. For a known transfer,
`ResidentBuffers::address` also checks membership and the concrete allocation
range. `Access::checked_address` accepts an explicit base, byte length and
offset, useful for a bound suballocation. Neither helper can discover the
closure of GPU-produced addresses. The host must provision and validate that
closure or decline this path. Ordinary Naga bounds policies cannot supply
lengths for raw physical addresses.

### MoltenVK boundary

Keep upstream MoltenVK as the Vulkan device and runtime. This extension does
not change default routing. In 1.4.0, [MVKBuffer returns the underlying GPU
address plus its offset](https://github.com/KhronosGroup/MoltenVK/blob/v1.4.0/MoltenVK/MoltenVK/GPUObjects/MVKBuffer.mm#L227).
The [direct library path](https://github.com/KhronosGroup/MoltenVK/blob/v1.4.0/MoltenVK/MoltenVK/GPUObjects/MVKShaderModule.mm#L513-L540)
bypasses SPIR-V conversion. [Stage capability state controls indirect buffer
encoding](https://github.com/KhronosGroup/MoltenVK/blob/v1.4.0/MoltenVK/MoltenVK/Commands/MVKCommandEncoderState.mm#L1363-L1384).
Matching the numeric address alone therefore leaves residency unproved.
A bridge must prove the complete stage ABI and residency before admitting it.
The tests below use direct Metal and explicitly supply those resources.

## Lowering and limits

Validate the original binary against its intended Vulkan environment and
enabled features before using it. The importer checks its own operations and
the completed Naga IR. It does not replace Vulkan environment validation.

* The [physical storage extension](https://github.khronos.org/SPIRV-Registry/extensions/KHR/SPV_KHR_physical_storage_buffer.html)
  and [SPIR-V instructions](https://registry.khronos.org/SPIR-V/specs/unified1/SPIRV.html)
  define the pointer types, indexing and conversions. The pass uses a
  canonical unsigned 64-bit value, including inside recursive blocks and
  function signatures. It sign-extends indices at their source width before
  scaling. Pointer casts support 64-bit integers and pairs of 32-bit integers.
  The Vulkan integer conversion instructions require an unsigned 64-bit scalar.
* Read physical member offsets, array and pointer strides, matrix stride and
  major order **before** ordinary import. Preserve distinct logical columns
  even when stored by row. For whole-array transfers, resolve lengths on a
  private copy using the common specialization evaluator. The real pass still
  records original specialization values and runs aggregate logical copies.
  Keep original layouts on types shared with ordinary host bindings.
* The [Vulkan SPIR-V environment](https://docs.vulkan.org/spec/latest/appendices/spirvenv.html)
  and [alignment guide](https://docs.vulkan.org/guide/latest/buffer_device_address_alignment.html)
  govern each physical load or store. Copy the exact representations of
  supported 16/32/64-bit scalar lanes. A weakly aligned vector therefore
  needs no native vector-pointer alignment. The implementation leaves
  inter-member and stride padding untouched. This adds no source guarantee
  about padding, races, floating-point payloads or invalid addresses.
* Naga lacks an integer-to-device-pointer expression. The private import
  form carries transfers as typed calls with unreachable declarations. This
  retains ordering and control flow while the shared passes select, specialize
  and compact the entry. Only the finished Metal stage implements the calls.
  Never execute or export the private form. Import reserves their names and
  records unique instruction spans. Emission checks those identities, the IR
  signatures and bodies, then matches each complete Metal definition exactly
  once. Each definition copies one scalar between thread storage and the
  actual device address. Any mismatch fails emission.
* The pass accepts `Aligned` with an optional `Nontemporal` hint. It declines
  physical atomics, byte or object memory copies, volatile/coherent operations,
  other addressing or memory models and unsupported types or layouts. Runtime
  arrays can be indexed, but a raw address carries no length. Whole transfers
  are bounded to 4,096 lanes and nesting depth 64. The common block layout
  pass preserves padding in ordinary address tables after pointer lowering.
  The shared binding planner checks the resulting host layouts before Metal
  emission.
* Integration runs this pass on framed native-endian words before ordinary
  specialization, logical copies and interface lowering. Other extensions
  must preserve the identity and shape of surviving intrinsic declarations.
  No combined descriptor-array or ray-query execution is inferred here.

## Reproducing the checks

Use the checked-in binaries under [Khronos Vulkan-Samples at
65d2ec56](https://github.com/KhronosGroup/Vulkan-Samples/tree/65d2ec562c5d34ab025e208b4588be102b9f86b7/shaders).
Keep that checkout external. The tests check the exact input digests. The
ordinary tests need no shader tools. The ignored tests require
[SPIRV-Tools v2026.5](https://github.com/KhronosGroup/SPIRV-Tools/releases/tag/v2026.5)
on PATH, the macOS and iOS offline Metal tools and a physical Metal 4 GPU.

```sh
export CARGO_BUILD_JOBS=2 CARGO_TARGET_DIR="$PWD/target"
export PORT_TEST_VULKAN_SAMPLES=/path/to/Vulkan-Samples/shaders
export MTL_DEBUG_LAYER=1 MTL_SHADER_VALIDATION=1
cargo test --locked -p dxil-metal --lib --target aarch64-apple-darwin -- \
  spirv_metal::extensions::address --include-ignored --nocapture --test-threads=1
```

Omit `--include-ignored` for the ordinary tests. Start the full run in producer
mode with `PORT_SHADER_BACKEND` unset. Each GPU test builds offline macOS 26
libraries, then launches a fresh cache-only process with an empty home and
tool search path, fallback disabled and no sample directory. The replay checks
a cache miss, library and reflection digests, pipeline creation, actual GPU
results, stderr and zero compiler calls in the stage cache. The device still
links Metal pipelines.

### Evidence and exclusions

* Of all 592 files, 584 passed default Vulkan 1.3 and 1.4 validation. The
  vertex/fragment/compute subset contains 513 valid and seven invalid files.
  The remaining 72 include one invalid closest-hit file. Exactly eight files
  declare physical addressing. Seven pass both default profiles, across four
  compute and three vertex paths (six distinct binaries). The eighth,
  `ray_tracing_reflection/closesthit.rchit.spv`, passes with scalar block
  layout enabled. Ray execution is separate.
* All seven valid physical paths passed original and private import-form
  validation, direct MSL emission and offline Metal 4.0 builds targeting
  macOS 26, iOS 26 and iOS 26 Simulator. Deployment headers were checked
  using the 27.3 SDKs. Mobile evidence ends at library production.
* On an M3 Ultra with Metal API and GPU validation, the original compute
  stages updated 768 two-component positions across three runs. The oracle
  uses the source wave constants and an absolute tolerance of 1e-5. The
  original indexed vertex stages and their matching original fragments
  rendered two instances per draw with nonzero base vertex and instance.
  All 48 pixels were checked, including clear pixels. The culling kernel used
  remapped descriptor slots and updated the expected command fields at a
  20-byte stride. Other fields and guard words were checked. The conditional
  fault store remains in the output. Its trigger stayed off because the
  fixed index lies outside the supplied buffers and multiple invocations
  would write that same location. No defined fault result is claimed.
* Authored controls exercise fragment reads, negative and positive indexing,
  address conversions, aliasing, pointer stores and reloads, runtime choices,
  function arguments and returns, recursive mixed-width nodes, padding,
  row-major matrices and specialized packed aggregate copies. Packed input
  validation enables scalar block layout. Both optimization settings ran
  with both specialization choices. The recursive node test indexes the
  second address in push tables with 8-byte and 16-byte strides. The tight
  stage first uses an exact 16-byte allocation. Both stages then read the
  same 32-byte table. The tight stage reads a live address in the padded
  stage's first gap. Each selects a distinct payload for the same destination.
  Swapping the addresses repeats the check in reverse. Rejection cases include
  validator-accepted volatile, atomic and copy operations, corrupt contracts,
  type mismatches, incorrect Metal definitions and missing residency.
* These checks establish a direct Metal stage path under the stated contract.
  They cover neither a complete sample application nor live MoltenVK execution,
  signed packaging or mobile GPU execution.
