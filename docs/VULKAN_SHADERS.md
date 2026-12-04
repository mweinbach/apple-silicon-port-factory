# Live Windows Vulkan shader processing

The Windows `vulkan-1.dll` bridge can process the guest's own SPIR-V at
compute and graphics pipeline creation. **Leave `PORT_VULKAN_SHADER_MODE`
unset for ordinary driver passthrough.** Choose the mode before launch.
The runner accepts the registered mode in `game.toml` under `[knobs]`.
An explicit environment value takes precedence. Use `port-runner --knobs`
to inspect the selection. The mode does not change translated CPU code.
MoltenVK still provides the Vulkan device, descriptor binding, pipeline and
queue implementation, synchronization, presentation and Apple compilation.

| Mode | Compute | Graphics | If preparation is unsupported |
| --- | --- | --- | --- |
| unset, `off`, `passthrough` | driver | driver | forward as usual |
| `spirv` | optimize SPIR-V | optimize vertex and fragment SPIR-V | log and forward that original pipeline |
| `spirv-required` | same | same | reject the batch |
| `mixed-msl` | direct MSL | optimized SPIR-V vertex and direct MSL fragment | log and forward that original pipeline |
| `mixed-msl-required` | same | same | reject the batch |

An unknown mode fails closed. Each pipeline call checks the shared compiler
policy. Explicit or automatically selected cache-only shader backends, sealed
bundles, thread-local cache-only and archive-only sections, and iOS disable
live processing. The same compatibility or required policy applies. Ordinary
driver passthrough may still compile shaders inside MoltenVK. No mode changes
the Direct3D cache format, runs an external tool or ships a new driver.

For example, with `PORT_VULKAN_DYLIB` pointing to the driver, launch a
Windows Vulkan executable with either policy below.

```sh
PORT_VULKAN_SHADER_MODE=spirv-required RUST_LOG=vulkan=info \
  cargo run -p port-loader --bin port-runner --target aarch64-apple-darwin -- --pe /path/to/application.exe
MVK_CONFIG_USE_METAL_ARGUMENT_BUFFERS=0 PORT_VULKAN_SHADER_MODE=mixed-msl \
  RUST_LOG=vulkan=info cargo run -p port-loader --bin port-runner --target aarch64-apple-darwin -- --pe /path/to/application.exe
```

Set `RUST_LOG=vulkan=info` for `PORT_VK_SHADER` records. A `submitted` record
identifies a stage, guest module, layout, entry, input and output digests,
rewrite count, returned pipeline handle and batch result. Check the handle
and result before counting a success. MSL also reports the emitted entry,
group dimensions and shared compiler passes. `passthrough` and `rejected`
include reasons. Incompatible preparation in required mode returns
`VK_ERROR_UNKNOWN` (-13) and clears **all** batch outputs. A driver failure
creating a temporary module propagates even in compatibility mode.

## What stays with the driver

Static PE imports, `vkGetInstanceProcAddr` and `vkGetDeviceProcAddr` reach the
same Win64 wrappers. Dynamic lookups still require a real driver proc.
The new DLL exports are `vkCreateComputePipelines`, `vkCreateGraphicsPipelines`,
`vkDestroyPipeline` and the create/destroy pairs for `DescriptorSetLayout`,
`PipelineLayout` and `RenderPass`. Both shader module exports already existed.
The guest always gets the original driver shader module. The opt-in bridge
copies module words while they are valid, tracks handles per device, declines
ambiguous handles and snapshots set layouts when building a pipeline layout.
The guest can free the source and destroy set layouts at the normal times.

Only temporary copies of pipeline create infos refer to translated modules.
The bridge submits the original batch order once, keeping the Vulkan pipeline
cache, derivative indices, specialization info, feedback pointers, allocator
sanitization and output positions. Driver errors and partial pipeline handles
pass through. There is no retry after submission. Temporary modules are
destroyed on return, including failure paths. All public handles, bindings,
commands, barriers, fences and queue execution remain Vulkan objects and
operations. See the [Vulkan pipeline creation rules](https://docs.vulkan.org/spec/latest/chapters/pipelines.html).

Processing is synchronous. A changed shader can give the driver a different
cache key. Direct MSL bypasses MoltenVK's SPIRV-Cross shader-library cache.
There is no new persistent cache or measured speedup here. Other consumers
such as ray tracing pipelines and shader objects keep their existing route.
The required policy applies to the two intercepted pipeline creation APIs.

## Independent SPIR-V pass

[`dxil_metal::vulkan_shader::optimize_spirv(words, stage, entry)`](../crates/dxil-metal/src/vulkan_shader.rs)
checks framing and entry identity and assumes Vulkan-valid input. It keeps the
module's entries, IDs, interfaces, decorations, specialization, externally
visible memory operations and synchronization. It folds exact undecorated
scalar unsigned 32-bit arithmetic, replaces eligible power-of-two multiply,
divide and remainder, and reuses repeated simple function-local loads in one
block. Possible pointer escape, memory operands or even ambiguous literal
references exclude the local. See the [SPIR-V instruction rules](https://registry.khronos.org/SPIR-V/specs/unified1/SPIRV.html).

`OptimizedSpirv.rewrites == 0` is an inspected, byte-identical module. The
bridge then keeps the original module. It handles ordinary compute, vertex
and vertex/fragment stages, including a sole maintenance5 inline module on
the SPIR-V route. Unknown chains, non-SPIR-V input, modules over 64 MiB,
pipeline libraries, binaries, identifiers, disable-optimization and
fail-on-compile-required flags are examples that trigger the selected policy.
Feedback and dynamic rendering chains are retained. The pass can leave
instructions outside Naga's subset intact.

## Experimental direct MSL

Use the **direct dylib** for MoltenVK 1.4.0, 1.4.1 or 1.4.2. The bridge checks
version and symbol ownership. The list is exact. For a new release, check
the [configuration prefix](https://github.com/KhronosGroup/MoltenVK/blob/v1.4.1/MoltenVK/MoltenVK/API/mvk_private_api.h#L205-L243),
the [per-stage slot allocation](https://github.com/KhronosGroup/MoltenVK/blob/v1.4.1/MoltenVK/MoltenVK/GPUObjects/MVKPipeline.mm#L346-L396)
and the direct module path, then run the Windows tests with that dylib.
Upstream documents the [source envelope](https://github.com/KhronosGroup/MoltenVK/blob/v1.4.0/MoltenVK/MoltenVK/API/mvk_private_api.h#L408-L451)
in its private API and explicitly labels direct MSL loading **unsupported**.
The [direct library path](https://github.com/KhronosGroup/MoltenVK/blob/v1.4.0/MoltenVK/MoltenVK/GPUObjects/MVKShaderModule.mm#L398-L418)
lacks normal conversion metadata. No driver patch is used.

[`compile_moltenvk_msl(words, stage, entry, &MoltenVkLayout, specialization)`](../crates/dxil-metal/src/vulkan_shader/msl.rs)
takes the complete stage-visible discrete buffer layout, push byte count and
pairs of Vulkan constant ID and 32-bit payload. The layout is
`MoltenVkLayout { buffers: Vec<Buffer>, push_bytes: u32 }`. Each
`Buffer { set, binding, kind }` has a `BufferKind::Storage` or
`BufferKind::Uniform` kind. Both public compiler functions accept `&[u32]`,
`ShaderStage` and `&str` for the first three arguments. The MSL function
also takes `&MoltenVkLayout` and `&[(u32, u32)]`. Both return a `Result`
with `Failure::Invalid`, `Failure::Unsupported` or `Failure::Compiler` errors.

The MSL route freezes scalar values in a private copy, runs the shared
[`spirv_metal` checked cleanup and optimizing translator](../crates/dxil-metal/SPIRV_METAL.md)
and checks the byte layout, stage interface and emitted binding plan.
`MoltenVkMsl` contains word-padded
NUL-terminated MSL source with the driver header, actual Metal entry,
optional workgroup shape and pass counts. It targets MSL 3.1 source.
MoltenVK controls the actual Metal compiler settings.

- Compute needs a literal nonzero local size. The bridge sets it on each
  temporary module via [`vkSetWorkgroupSizeMVK`](https://github.com/KhronosGroup/MoltenVK/blob/v1.4.0/MoltenVK/MoltenVK/API/mvk_deprecated_api.h#L254-L271).
- A direct fragment has no inputs and one float4 color at location zero.
  It requires an ordinary single-sample color pass or equivalent dynamic
  rendering, with RGBA8 or BGRA8 linear/sRGB or RGBA16F. The reviewed drivers
  accept a direct vertex module and then fail pipeline creation with -3
  during [vertex SPIR-V output reflection](https://github.com/KhronosGroup/MoltenVK/blob/v1.4.2/MoltenVK/MoltenVK/GPUObjects/MVKPipeline.mm#L1176-L1188).
  Mixed mode explicitly retains SPIR-V for the vertex.
- For layouts with descriptor sets, set
  `MVK_CONFIG_USE_METAL_ARGUMENT_BUFFERS=0` **before process startup**.
  This changes the driver's binding strategy process-wide. The bridge never
  changes it automatically. It requires confirmed discrete bindings at
  instance creation and use, declines possible layer overrides and refuses
  robust buffer access or unrecognized device feature chains. Empty layouts
  need no switch. Following [MoltenVK's layout order](https://github.com/KhronosGroup/MoltenVK/blob/v1.4.0/MoltenVK/MoltenVK/GPUObjects/MVKPipeline.mm#L149-L208),
  stage-visible push constants start at byte zero in slot zero. All visible
  buffers follow in set and [binding order](https://github.com/KhronosGroup/MoltenVK/blob/v1.4.0/MoltenVK/MoltenVK/GPUObjects/MVKDescriptorSet.mm#L385-L412),
  including unused layout entries. Without push constants buffers start at zero.
- The allow-list covers one entry, basic integer operations, simple control
  flow and selected compute built-ins. Blocks must contain tightly packed
  32-bit scalars or fixed arrays of them. Single uniform buffers are eligible
  in either stage and single storage buffers in compute. Use ordinary in-bounds
  accesses. Textures, runtime arrays, descriptor arrays, dynamic descriptors,
  auxiliary size buffers, inter-stage varyings, atomics, barriers, volatile
  memory, specialized workgroup sizes and unknown semantics are outside this
  direct path. The bridge rejects workgroup storage and any nonempty
  `BindingPlan.threadgroup_memory`. Each entry would require
  `setThreadgroupMemoryLength` on an encoder that MoltenVK owns.
  Scalar specialization accepts 32-bit integers and ordinary f32
  values. It declines non-normal f32 payloads other than positive zero, and
  bitcasts in modules declaring float types. Use SPIR-V mode for broader
  Vulkan workloads.

## Reproduce

On an Apple Silicon Mac use Zig, one reviewed direct dylib and optionally
`spirv-val`. The environment gate on the Windows tests skips when Zig or
MoltenVK is missing. Check the printed guest markers. Run GPU tests serially.

```sh
export CARGO_BUILD_JOBS=4 CARGO_TARGET_DIR="$PWD/target" MTL_DEBUG_LAYER=1
export PORT_TEST_MOLTENVK=1 PORT_VULKAN_DYLIB=/path/to/libMoltenVK.dylib
export PORT_TEST_SPIRV_VAL=spirv-val  # omit if unavailable
export PORT_AOT_DIR="$CARGO_TARGET_DIR/vulkan-test/aot" TRANSLATOR_HOME="$CARGO_TARGET_DIR/vulkan-test/drive"
export PORT_SHADER_CACHE="$CARGO_TARGET_DIR/vulkan-test/cache" PORT_SHADER_CACHE_FALLBACK=0
mkdir -p "$PORT_AOT_DIR" "$TRANSLATOR_HOME" "$PORT_SHADER_CACHE"
cargo test -p dxil-metal --lib --target aarch64-apple-darwin -- vulkan_shader --test-threads=1 --nocapture
cargo test -p win32-rt --lib --target aarch64-apple-darwin -- misc::vulkan_1 --test-threads=1
cargo test -p port-loader --test vulkan_e2e --target aarch64-apple-darwin -- --test-threads=1 --nocapture
```

The [Windows x86-64 guest](../crates/port-loader/tests/vulkan_e2e.rs) uses
static imports and both proc lookups. It selects required SPIR-V through a
temporary manifest and exercises the other modes through the environment.
It checks complete pre/post-resize frame
hashes against passthrough and compares all 192 words after each of four
[compute dispatches](../crates/port-loader/tests/vulkan/compute.h) with a CPU
reference. The test reads the driver's actual SPIR-V dumps, exercises two
layouts and specialization variants, and checks argument-buffer, disabled
optimization, cache-only and direct vertex failure cases. The final vertex
probe intentionally elicits a MoltenVK error and then draws normally. On an
unreviewed version the test checks rejection and passthrough, explicitly
reports the absence of direct MSL execution and omits that probe.

### External inputs

For reproducible third-party inputs, point `PORT_TEST_VULKAN_SAMPLES` at the
`shaders` directory from [Khronos Vulkan-Samples at 65d2ec56](https://github.com/KhronosGroup/Vulkan-Samples/tree/65d2ec562c5d34ab025e208b4588be102b9f86b7/shaders).
Use the checked-in binaries from that revision. They stay outside this
repository. Run the following with [SPIRV-Tools v2026.5](https://github.com/KhronosGroup/SPIRV-Tools/releases/tag/v2026.5).

```sh
export PORT_TEST_VULKAN_SAMPLES=/path/to/Vulkan-Samples/shaders
cargo test -p dxil-metal --lib --target aarch64-apple-darwin -- validate_external_vulkan_samples --test-threads=1 --nocapture
cargo test -p port-loader --test vulkan_e2e --target aarch64-apple-darwin -- external_samples --test-threads=1 --nocapture
```

Under the validator's Vulkan 1.3 defaults, 513 of 520 vertex, fragment and
compute files validated before processing. Seven were excluded. All 92 changed
outputs validated after 263 rewrites. The other 421 were byte-identical.
This corpus check covers binary validity only.

The second command runs **two** of those external modules on the GPU through
the same Windows executable. It checks their identities before dispatch.

- The [particle integration kernel](https://github.com/KhronosGroup/Vulkan-Samples/blob/65d2ec562c5d34ab025e208b4588be102b9f86b7/shaders/compute_nbody/glsl/particle_integrate.comp)
  uses a runtime storage array, uniform buffer and specialized local X size.
  The guest requests four lanes and four groups via the instance proc lookup.
  It checks all 768 mapped bytes against a CPU update of 16 particles. The
  harness also requires the two local-load rewrites in the driver's SPIR-V
  input. Mixed compatibility must log passthrough and execute the original.
  Mixed required must reject that pipeline and clear its output.
- The [constant-color fragment](https://github.com/KhronosGroup/Vulkan-Samples/blob/65d2ec562c5d34ab025e208b4588be102b9f86b7/shaders/extended_dynamic_state2/glsl/tess.frag)
  is paired with the fixture's vertex stage. The harness compares both full
  frame hashes with ordinary passthrough and checks the fragment submission
  digest and driver dumps in direct mode. This exercises the fragment alone,
  without the sample application's tessellation pipeline.

### Hardware evidence

The following runs used an Apple M3 Ultra, macOS 27.3 (26C5047e), Zig 0.16
and Metal API validation. Each run loaded the dylib directly. The hash
prefixes identify the tested builds. Runtime checks use the reported version,
symbol ownership and configuration.

| MoltenVK | Dylib SHA-256 prefix | Windows guest result |
| --- | --- | --- |
| 1.4.0 | `404f73f075b9` | All four tests, including direct compute and fragment |
| [1.4.1](https://github.com/KhronosGroup/MoltenVK/releases/tag/v1.4.1) | `d3ee87b2d98c` | Same |
| [1.4.2](https://github.com/KhronosGroup/MoltenVK/releases/tag/v1.4.2) | `aef00b13bcc8` | Same |
| [1.3.0](https://github.com/KhronosGroup/MoltenVK/releases/tag/v1.3.0) | `aa6c1c237782` | Shader and sample tests only. Optimized SPIR-V ran. Mixed mode logged passthrough or rejected the batch according to policy. No direct MSL was submitted. |

On the three reviewed builds, required mixed mode produced only the vertex
SPIR-V dump for the authored workload. The fragment submission reported one
removed Nop and one removed dead instruction. All four compute readbacks
matched. Pre/post-resize hashes matched ordinary passthrough
(`0cb7f4c2e8f2b575`, `f7aaa5dccccc0b25`). The external fragment produced
`f37dfd599de8dab1` and `b0aa15ea41f91f25`. Hashes are observations on this
host. Tests compare against a local passthrough run.

These checks cover the named inputs, drivers and GPU. They give no game
coverage or performance estimate. iOS and Intel macOS checks cover compilation
only.
