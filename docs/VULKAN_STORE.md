# Portable Vulkan pipeline groups

> **Archived (`legacy-rust`):** The Rust-only `vulkan-store` offline binary was retired and is archived on the deletion-protected `legacy-rust` branch (`archive/legacy-rust` tag). The active Blood `0.0.26` Vulkan stack lives under `blood/packages/vulkan-*` and `win32-vulkan*`.

The Windows bridge can record the inputs to its direct Metal compiler, build
libraries ahead of time and require those exact groups at playback. MoltenVK
still owns the Vulkan device, pipeline creation, command submission and
presentation. Leave `PORT_VULKAN_SHADER_MODE` unset for the normal policy.
[Other bridge modes and their limits](VULKAN_SHADERS.md) remain available.

A store covers the requests recorded for an application and a particular
driver interface. Exercise each path you intend to ship. A new specialization,
layout, entry point or shader can require another capture. An offline build
alone says nothing about whether an application created a working pipeline.

## Standalone workflow

Use a direct MoltenVK dylib supported by the bridge. The stock 1.4.0 driver
can run the fixed-buffer compute example. Direct vertex and additional
reflection data require the optional metadata v1 build described below.
Use the same driver contract and relevant MoltenVK settings throughout.
Keep the private capture and logs outside the portable output. Start with a
new capture directory. Run the following on an Apple Silicon Mac with Xcode's
Metal tools, setting `DRIVER` and `EXE` to the dylib and Windows executable.

```sh
export CARGO_BUILD_JOBS=2
cargo build --locked -p dxil-metal --bin vulkan-store --target aarch64-apple-darwin
cargo build --locked -p port-loader --bin port-runner --target aarch64-apple-darwin
bin="${CARGO_TARGET_DIR:-target}/aarch64-apple-darwin/debug"
vk="$bin/vulkan-store"
run="$bin/port-runner"
work="$PWD/out/vulkan-example"
mkdir -p "$work"

export PORT_VULKAN_DYLIB="$DRIVER" MVK_CONFIG_USE_METAL_ARGUMENT_BUFFERS=0
export RUST_LOG=vulkan=info
PORT_VULKAN_SHADER_MODE=capture PORT_VULKAN_SHADER_STORE="$work/capture" \
  "$run" --pe "$EXE"
"$vk" inspect "$work/capture"
"$vk" build "$work/capture" "$work/mac" --target macos-26.0
"$vk" verify "$work/mac" --target macos-26.0 --capture "$work/capture"
"$vk" reproduce "$work/mac" "$work/capture"
```

Capture needs live compilation enabled. You can run several workloads
into the same capture directory. Identical modules, groups and successful
ordered batches are stored once. Stop all writers before inspection or
rebuilding. `inspect` shows each key, request, successful source batch
and pending request. `vulkan-store request CAPTURE KEY` reconstructs the
typed request as JSON, including **private original SPIR-V words**. Keep
that output private. If any requested group never linked, investigate the
rejection and recapture. The builder refuses such a set. It also rejects
extra files, missing inputs and an existing output destination.

On the build Mac, `reproduce` independently translates the original
requests again, compiles with the recorded target and compares every
library byte and the complete inventory. This requires the same toolchain
identity and reproducible compiler output. Use it before signing if you
need to establish that a supplied store came from these inputs. Ordinary
`verify` and playback work without the SDK or the original capture.

Use a new process for playback. Set `PORT_VULKAN_SHADER_STORE` to the
directory containing `inventory.json`. The standalone player pins this
root and checks the current platform and minimum OS. An explicit
`PORT_SHADER_TARGET` further requires an exact deployment match. The
following command also disables independent shader compilation and cache
fallback elsewhere in the runtime. Use a fresh log from this run.

```sh
play="$(mktemp -d "$work/play.XXXXXX")"
PORT_VULKAN_SHADER_MODE=cache-only PORT_VULKAN_SHADER_STORE="$work/mac" \
  PORT_SHADER_TARGET=macos-26.0 PORT_SHADER_BACKEND=cache-only \
  PORT_SHADER_CACHE_FALLBACK=0 PORT_LOG_DIR="$play" \
  "$run" --pe "$EXE"
"$vk" verify "$work/mac" --target macos-26.0 --capture "$work/capture" \
  --links "$play/port-runner.log"
```

Check the runner's exit status and output separately. The CLI returns
nonzero on any requested check that fails. Its JSON separates groups,
stage occurrences, distinct libraries, recorded source batches and whether
the optional capture and compiled link checks ran. Only use logs from a
trusted run. A link report records a successful complete driver call and
the exact inventory identity. Verification requires every group at least
once and rejects reports for another inventory. Replay may form different
batches. A receipt does not establish dispatch, correct rendering, code
signing or coverage of unvisited paths.

If one run exercises only part of the inventory, collect a fresh log for
each workload on the intended device. Check each exit and readback. Join
those logs from the same build and pass the result to `--links`.

```sh
cat "$play1/port-runner.log" "$play2/port-runner.log" > "$work/links.log"
"$vk" verify "$work/mac" --target macos-26.0 --capture "$work/capture" \
  --links "$work/links.log"
```

To build for a different platform, use its own output directory and the
same original capture. Each command resolves and checks the SDK, AIR
target triple, Metal version, flags and deployment in the resulting MTLB.

```sh
"$vk" build "$work/capture" "$work/ios" --target ios-26.0
"$vk" verify "$work/ios" --target ios-26.0 --capture "$work/capture"
"$vk" build "$work/capture" "$work/sim" --target ios-simulator-26.0
"$vk" verify "$work/sim" --target ios-simulator-26.0 --capture "$work/capture"
```

These are offline checks. Each target still needs a compatible runtime,
driver ABI and actual device links and readbacks. The macOS and mobile
libraries are distinct.

## Inputs, outputs and checks

The [typed request](../crates/dxil-metal/src/vulkan_shader/request.rs) is a
compute stage or the supported graphics stages of **one Vulkan pipeline**.
The group key covers the ordered stage list, original little-endian SPIR-V
SHA-256 digests, entry names and exact specialization bits. It also covers
MoltenVK version and metadata ABI, Y convention, argument buffer policy,
all captured descriptor sets and push ranges, and the graphics interface
including vertex layout, topology, attachment formats and samples.
The original Vulkan call still carries the remaining fixed-function state
to MoltenVK. Requests outside the direct bridge contract fail in both
store modes. Neither mode substitutes optimized SPIR-V or passthrough on
an unsupported request.

The [Rust API](../crates/dxil-metal/src/vulkan_store.rs) separates four checks.

1. `record_request` writes the original modules and the typed request
   before translation. `record_linked` publishes an ordered batch only
   after success with every handle present. `Capture::open` checks the
   closed input directory. Use `requests()`, `batches()`, `unlinked()` and
   `request(key)` for inspection and recovery of original words. Only
   requests which reach the capture hook can appear. Also check bridge
   rejection diagnostics for earlier failures.
2. `rebuild(&capture, output, target)` uses the same whole-program
   translator as capture and the shared offline Metal toolchain. It builds
   every group in a fresh sibling directory, reopens and verifies the
   result against the capture, then publishes by rename. Rebuild when the
   project's shader compiler identity changes. This requires no new
   capture if the recorded interface still applies.
3. `Store::open` checks the versioned inventory, project compiler identity,
   exact compile profile, stage metadata against the driver layout, hashes,
   file set, deployment, export name and function kind. `require_target`
   pins a deployment. `verify_capture` compares all original request
   identities and source batch records. `verify_rebuild` implements the
   explicit reproduction check. The portable directory contains
   only the inventory and deduplicated `.metallib` files. It includes
   hashes for the generated MSL, the offline toolchain identity and the
   runtime metadata. Original modules, source text, driver cache blobs
   and device archives stay out. Hashes detect damage. Authenticate the
   whole directory with the application when distributing it.
4. `Store::load` matches the complete guest request and hashes the library
   bytes it actually returns. It never calls an importer, translator or
   source compiler. A missing group fails preparation for the whole call.
   `Store::verify_links` reads compiled link reports. A device can still
   reject a verified build at pipeline creation. Preserve that error and
   inspect the device log.

## MoltenVK's private input

MoltenVK 1.4.0 labels direct Metal input unsupported in its
[private API](https://github.com/KhronosGroup/MoltenVK/blob/v1.4.0/MoltenVK/MoltenVK/API/mvk_private_api.h#L408-L451).
Only the direct driver receives this envelope. The Windows guest supplies
the original Vulkan shaders. Capture uses the source magic `0x19960412`.
Playback uses `0x19981215` and the exact MTLB bytes. The driver's
[binary loader](https://github.com/KhronosGroup/MoltenVK/blob/v1.4.0/MoltenVK/MoltenVK/GPUObjects/MVKShaderModule.mm#L529-L541)
subtracts the header from `codeSize`. Some libraries have an odd byte
length. The final padding of the aligned Rust backing allocation must
stay outside that count.

The header carries no workgroup size. MoltenVK
[defaults each dimension to one](https://github.com/KhronosGroup/MoltenVK/blob/v1.4.0/MoltenVKShaderConverter/MoltenVKShaderConverter/SPIRVToMSLConverter.h#L215-L237)
and [uses their product in the Metal pipeline descriptor](https://github.com/KhronosGroup/MoltenVK/blob/v1.4.0/MoltenVK/MoltenVK/GPUObjects/MVKPipeline.mm#L2318-L2329).
The bridge restores all three specialized dimensions on each temporary
compute module using
[`vkSetWorkgroupSizeMVK`](https://github.com/KhronosGroup/MoltenVK/blob/v1.4.0/MoltenVK/MoltenVK/API/mvk_deprecated_api.h#L254-L271).
Stock 1.4.0 can load a compiled vertex library, but
[graphics pipeline creation still asks for the original SPIR-V vertex outputs](https://github.com/KhronosGroup/MoltenVK/blob/v1.4.0/MoltenVK/MoltenVK/GPUObjects/MVKPipeline.mm#L955-L965).
The [optional metadata v1 build](../crates/dxil-metal/tools/moltenvk/build.sh)
takes a new output directory and produces a separate dylib. It lets the
driver reflect the original guest vertex words while executing the
precompiled Metal function. It also restores the required resource
usage. Its ABI is part of the key. Never promote a stock module creation
result to a successful graphics link.

This inventory admits compute, vertex and vertex plus fragment groups
through the direct bridge. MoltenVK also advertises Vulkan tessellation
on the tested M3 Ultra. Its
[tessellation path reads original control and evaluation interfaces](https://github.com/KhronosGroup/MoltenVK/blob/v1.4.0/MoltenVK/MoltenVK/GPUObjects/MVKPipeline.mm#L984-L1206)
and requires additional linked stages. The private binary header alone
cannot supply those interfaces. Neither tested 1.4.0 build advertised
geometry shaders, mesh shaders or ray tracing pipelines on this device.
There is no store playback claim here for those stages or for separate
standalone Metal translations.

Stock 1.4.0 and the ordinary metadata build both compile an internal
[command shader library at device initialization](https://github.com/KhronosGroup/MoltenVK/blob/v1.4.0/MoltenVK/MoltenVK/Commands/MVKCommandResourceFactory.mm#L688-L703).
Other commands can require additional driver utilities. Count driver
work separately from guest stage conversions. To claim zero source
compiles for a whole device lifetime, check the full driver counters
including initialization.

## Reproduction

Run serially on a physical Apple GPU. Supply a stock 1.4.0 direct dylib
as `STOCK`, the optional build as `METADATA`, the Khronos validator as
`SPIRV_VAL` and the pinned
[Vulkan-Samples shader directory](https://github.com/KhronosGroup/Vulkan-Samples/tree/65d2ec562c5d34ab025e208b4588be102b9f86b7/shaders)
as `SAMPLES`. The Windows tests build their own x86-64 guests with Zig.
All external shaders and generated driver cache bytes stay local. Omit
`PORT_TEST_VULKAN_STORE_OUT` to discard test outputs.

```sh
export CARGO_BUILD_JOBS=2 MTL_DEBUG_LAYER=1 MTL_SHADER_VALIDATION=1
export MTL_SHADER_VALIDATION_REPORT_TO_STDERR=1 PORT_TEST_MOLTENVK=1
export PORT_TEST_VULKAN_STORE_OUT="$PWD/out/vulkan-proof"
export PORT_TEST_SPIRV_VAL="$SPIRV_VAL" PORT_TEST_VULKAN_SAMPLES="$SAMPLES"
export PORT_TEST_VULKAN_STOCK_DYLIB="$STOCK"
cargo test --locked -p dxil-metal --lib --target aarch64-apple-darwin -- \
  vulkan_store --include-ignored --test-threads=1
PORT_VULKAN_DYLIB="$STOCK" cargo test --locked -p port-loader --test vulkan_e2e \
  --target aarch64-apple-darwin -- store::stock_compute --ignored --test-threads=1 --nocapture
PORT_VULKAN_DYLIB="$METADATA" cargo test --locked -p port-loader --test vulkan_e2e \
  --target aarch64-apple-darwin -- store::metadata_ --ignored --test-threads=1 --nocapture
```

The [Windows checks](../crates/port-loader/tests/vulkan/store.rs) compare
passthrough, direct capture and strict replay in separate processes.
Replay uses an empty tool search path, a fresh home and disabled fallback.
A guest which only creates a device measures baseline driver work.
A second replay logs each driver performance event and fails on a
conversion or source compile after the guest begins submitting shaders.
Both Metal API and GPU validation must appear in the log. Set the optional
test-only `PORT_TEST_VULKAN_REPLAY_DYLIB` on the metadata command to use a
compatible driver with precompiled command utilities for replay. This
also requires **zero** source compiles including startup. Capture and
the reference still need the ordinary source-capable driver.

| Check | Independent observation |
| --- | --- |
| `stock_compute` | Four fixed-buffer groups, two layouts, default and overridden specialization, push constants and a CPU comparison of all 192 words after each dispatch |
| `metadata_volume` | A 2×2×2 workgroup, all three invocation coordinates and two different `OpArrayLength` results from descriptor ranges in one allocation |
| `metadata_graphics` | Two specialized vertex and fragment groups, pixel checks and full frame hashes across a resize, plus the four compute groups |
| `metadata_external` | Original Khronos [particle integration][particles] with specialized 4×1×1 workgroups and a CPU comparison of 768 bytes, plus the original [constant-color fragment][fragment] on the authored geometry |

[particles]: https://github.com/KhronosGroup/Vulkan-Samples/blob/65d2ec562c5d34ab025e208b4588be102b9f86b7/shaders/compute_nbody/glsl/particle_integrate.comp
[fragment]: https://github.com/KhronosGroup/Vulkan-Samples/blob/65d2ec562c5d34ab025e208b4588be102b9f86b7/shaders/extended_dynamic_state2/glsl/tess.frag

The external test checks both original SPIR-V digests. It exercises the
fragment with the test vertex shader. The sample application's
tessellation pipeline remains outside this check.

The stock graphics probe separately feeds the compiled libraries to the
unmodified driver. It checks the vertex reflection failure and draws with
the compiled fragments and original Vulkan vertex. This is a mixed probe.

Other controls cover changes to source, specialization, layout, driver
ABI, configuration and platform, missing and corrupted stores, and a
second-pipeline miss. If preparation rejects a batch, both guest handles
must be null. Once submitted, the driver can return
[partial results](https://docs.vulkan.org/spec/latest/chapters/pipelines.html#pipelines-multiple)
which the bridge preserves. Neither failure earns a link report.
One control exports a real populated Vulkan pipeline cache, demonstrates
that [importing it](https://github.com/KhronosGroup/MoltenVK/blob/v1.4.0/MoltenVK/MoltenVK/GPUObjects/MVKPipeline.mm#L2629-L2689)
alone compiles source in passthrough, then requires rejection in strict
mode. The strict guest also submits private source and compiled envelopes
through static, instance and device entry points and checks rejection
before ordinary playback.

## Measured scope

On an M3 Ultra with macOS and Xcode 27.3, stock 1.4.0 replayed the
four 4×2×1 compute groups. The libraries were 3,947 bytes each. A control
omitted the size setter for one of those same libraries. Module creation
succeeded, then Metal rejected the pipeline because the kernel declared
eight threads and the driver requested one. The compiled vertex probe
also reached pipeline creation and failed to obtain the vertex outputs.
The same compiled fragments rendered both expected frames when paired
with the original Vulkan vertex stage.

For a combined run, retain the test directories and use
`guest/vulkan_e2e.exe` from each of the three metadata tests as `EXE` in
the standalone workflow. Capture all three into one fresh directory with
argument buffers disabled. Build once per target, then play each executable
with the same macOS store and a separate log. Keep the metadata ABI the
same when selecting a driver with precompiled utilities for playback.

That capture yielded **12 distinct groups** across eight recorded batches.
Its 15 stage occurrences shared 13 libraries per target. Independent
rebuilds matched every byte for macOS, iOS and the iOS Simulator at the
26.0 deployment. Each individual macOS replay log failed the full coverage
check. The three logs together proved all 12 groups linked. The CPU
comparisons passed and the two frame pairs matched passthrough, including
the frames after resize. Mobile verification ended at the offline build.

MoltenVK's counters on stock and ordinary metadata builds showed one
source compile at device startup and none for guest stages on a hit.
With precompiled utilities, the combined macOS replay measured zero source
compiles, zero SPIR-V conversions and zero pipeline cache imports across
the three device lifetimes. MoltenVK still reported 17 pipeline
compilations. These counts describe the tested workloads and compiler
revision. Regenerate and verify your own store and exercise the commands
your application uses.

To exercise both descriptor configurations, repeat the three captures in
the same directory with `MVK_CONFIG_USE_METAL_ARGUMENT_BUFFERS=1` on the
metadata v1 driver that supports tier 2. Rebuild into a new directory.
Replay all three executables once with the setting at 0 and once at 1.
The resulting **24 groups** were the same 12 requests under two driver
configurations. They shared 22 libraries across 30 stage occurrences on
each target. All six macOS replay logs together passed verification.
Either configuration alone left 12 groups unproved. All readbacks matched
and the driver with precompiled utilities reported zero conversions,
source compiles and pipeline cache imports.

For a fallback control, we selected argument buffers while pointing the
same Windows compute guest at the discrete-only store. Both pipeline
handles were null and no group linked. We repeated the check with the
ordinary source-capable driver and build tools available. We set only
the Vulkan mode to `cache-only` and pointed `PORT_SHADER_CACHE_FALLBACK`
at the complete store. The missing group still failed. Selecting that
same directory as `PORT_VULKAN_SHADER_STORE` restored all four readbacks
from compiled libraries.

We also repeated the build after a compiler change. The new reader rejected
the old inventories on all three targets. Rebuilding the original capture
produced exactly the same library bytes for this workload. The producer
identity changed, so the old macOS link log failed verification. Fresh
captures and builds matched the rebuilt stores byte for byte. The new
macOS logs verified against the rebuild from the original capture.
