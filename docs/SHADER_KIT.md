# Port Factory shader kit

> **Archived (`legacy-rust`):** The standalone Rust shader-kit bundle, `scripts/build_shader_kit.sh`, and the `9` Rust-only offline shader-kit/launcher tools (`vulkan-program`, `vulkan-store`, `native-coverage`, `standalone-coverage`, `vulkan-coverage`, `portable_selection`, `shader_inputs`, `dxil-metald`, `port-game-launcher`) were retired and are archived on the deletion-protected `legacy-rust` branch (`archive/legacy-rust` tag). See [`docs/SHADERS.md`](SHADERS.md) and [`docs/OPS_DB.md`](OPS_DB.md) for the active Blood `0.0.25` shader pipeline and Runtime SDK.

Use this guide to build a shader from its original program, find an expensive pass,
measure a change and ship the chosen implementation. The compiler and cache live
in [dxil-metal](../crates/dxil-metal/src/lib.rs). The
[renderer](../crates/d3d12-metal/src/metal) binds actual resources and creates
device pipelines. The [offline tools](OFFLINE_SHADERS.md) use the same stage
interfaces. No game-specific shaders are built in.

**Start with the default path for a baseline.** The project can translate supported
Direct3D programs directly to Metal Shading Language (MSL). It can also process
Vulkan shaders and link a subset of desktop OpenGL programs. Coverage depends
on the program, pipeline state, resources and device. Keep the originals and
record failures. A successful compile alone says little about a frame.

The [readiness guide](SHADER_READINESS.md) lists execution evidence and
remaining dependencies for each API. Start with one worker on a shared
Mac. The capture checks accept `--jobs 1` and can share verified libraries
between standalone conversion and pipeline linking. Scheduling changes
must preserve every request and the order of the reported results.

The [coverage report](design/SHADER_KIT_COVERAGE.md) records native links
for all 7,750 original Direct3D recipes and all 587 valid Vulkan sample
paths with scalar layout enabled. Combining captures from later gameplay
raised the Direct3D total to 7,763 linked recipes. A repeat exposed
[five further graphics recipes](design/SHADER_KIT_COVERAGE.md#five-more-fragment-programs).
We verified those separately against the input, pipeline and cache keys
from the failed run. The report also explains the five rejected Vulkan
inputs, the host requirements and the readbacks that differ.
Check the [latest paired measurements](design/SHADER_KIT_COVERAGE.md#timings-on-matching-outputs)
and the [earlier study](design/SHADER_KIT_RESULTS.md) before selecting a
compiler. Repeat the measurements on your target hardware and inputs.

## Build the tools together

On Apple Silicon, run [the build script](../scripts/build_shader_kit.sh) from
the checkout. Give each build a new directory. The command builds the release
tools with the workspace lockfile and writes checksums beside them.
The script checks the [compiler identity](../tools/shader-promotion/COMPILER_BUILD.md)
against the current sources and Cargo features, checks the ten tools and
static host library that carry that identity and verifies all twelve copied files. The fixture writer
only exports inputs. Both host artifacts must come from this checkout's
`port-loader` with matching universal CLI features. A stale compiler or an
unexpected executable path fails the build. Use a fresh `CARGO_TARGET_DIR`
and a new output directory to retry.

A shader identity alone cannot establish that an older archive will link.
The build and full distribution checks read every object in
`libport_loader.a`. Each must target arm64 macOS at or below the static
runner's 27.0 link target. The kit build sets `MACOSX_DEPLOYMENT_TARGET`
to 11.0 by default to keep native dependencies aligned with Rust even on
newer SDKs. Both development and sealed apps require macOS 27 for Metal 4 and the default AIR target.

The archive must define `_port_static_runner_main` exactly once in native
text. The checker reads the Mach-O symbols directly and rejects standalone
bitcode members. Optional embedded LLVM bitcode can use a newer format
than the installed Xcode understands. The compiler-only distribution omits
this link input. Verify a signed app separately to exercise the actual
link and launch.

```sh
scripts/build_shader_kit.sh out/shader-kit
bin="$PWD/out/shader-kit"
(cd "$bin" && shasum -a 256 -c SHA256SUMS)
"$bin/port-factory" shader-convert --help
python3 scripts/check_shader_kit.py "$bin"
```

The [check](../scripts/check_shader_kit.py) builds 11 project fixtures and
compares the extracted libraries byte for byte. It also repeats seven Direct3D
and OpenGL requests in fresh cache-only processes with an empty tool search
path. Add `--include-ios` to repeat for iOS 26 and Simulator with both SDKs
installed. Add `--spirv-val /path/to/spirv-val` to validate an original Vulkan
module, rebuild its program and verify the package with no tools on the search
path. These checks exercise target metadata and library bytes without a GPU draw.

For the larger [Khronos sample check](../crates/dxil-metal/examples/vulkan-coverage/README.md#reproduce-the-public-inventory),
use `scripts/check_vulkan_samples.py` with the pinned original binaries. It
validates each input, builds Metal libraries, checks device links and repeats
those links from a verified package in a separate process. It preserves
invalid inputs and incomplete groups in the reports.
Add `--recovery` with the pinned alternate directory to repeat the full
process on prepared and optimized inputs under separate names.

The sample check performs real links, so run it with a Mac deployment
target on a Mac. To cross-compile the same requests, reuse one profile's
`requests.json` with [vulkan-program](VULKAN_PROGRAMS.md). For example,
set `survey` to the output directory of the check with `--recovery`.

```sh
(
set -e
target=ios-26.0
profile="$survey/prepared"
work=$(mktemp -d)
export PORT_SHADER_TARGET="$target" PORT_SHADER_BACKEND=inprocess
"$bin/vulkan-program" build "$profile/shaders" --programs "$profile/requests.json" \
  --target "$target" --target-env vulkan1.3 --scalar-block-layout \
  --spirv-val "$(command -v spirv-val)" --out "$work/package" >"$work/build.json"
id=$(jq -er .inventory_sha256 "$work/build.json")
"$bin/vulkan-program" verify "$work/package" --id "$id" --target "$target"
"$bin/vulkan-program" reproduce "$work/package" "$profile/shaders" \
  --spirv-val "$(command -v spirv-val)"
printf 'Checked package in %s\n' "$work/package"
)
```

For Simulator, repeat with `target=ios-simulator-26.0`. For the unchanged
valid originals use `scalar/requests.json` and the original shaders
directory in both commands that take source input. These checks verify
the package and rebuild its libraries byte for byte. Device links and
draws require a compatible host.

### Combine Direct3D captures from several runs

Different scenes can record different stages and pipeline variants. Stop the
recorders and keep the original directories. To make a new inventory from two
runs, give the merger a fresh output directory and include any earlier capture
that supplied shared blobs.

```sh
"$bin/port-factory" shader-merge \
  --shader-manifest "$first/shaders" --shader-manifest "$second/shaders" \
  --pso-manifest "$first/pso" --pso-manifest "$second/pso" \
  --out out/combined --json > out/combined-report.json
```

You can supply either kind of capture independently. Each output stream keeps
the first occurrence of each key in input order. The command verifies referenced
blobs across the supplied directories and refuses conflicting records, incomplete
streams and missing data. It reports counts and SHA-256 digests for the record
files. Use `out/combined/shaders` and `out/combined/pso` for the check below.
Keep the original and expanded results separate so changes in what a scene
exercises remain visible. Merging alone does no compilation or device checks.

### Check a Direct3D capture

Keep the original stage requests and pipeline recipes in two private
directories. Supply the SHA-256 of each record stream from the time of capture
when comparing revisions. On a Metal 4 Mac, give the
[capture check](../scripts/check_d3d_capture.py) a new output directory.

```sh
python3 scripts/check_d3d_capture.py "$bin" "$requests" "$recipes" out/d3d-check \
  --requests-sha256 "$requests_sha" --recipes-sha256 "$recipes_sha" \
  --target macos-27.0 --jobs 2
```

The request directory contains `records.aw2m` and its blobs. The recipe
directory contains `records.p2m` and its blobs. The two digest flags are
optional for a first run. Save the resulting `summary.json` with the kit
checksums. Keep the detailed reports and caches private.

* [Standalone coverage](../crates/dxil-metal/examples/standalone-coverage/README.md)
  exports and opens each requested function. A fresh process opens every
  function again from a read-only cache with the converter and build tools
  blocked. It checks the artifact and function class for each occurrence,
  including duplicates and older recorded keys. An empty cache must miss every
  request.
* [Pipeline coverage](../crates/d3d12-metal/examples/native-coverage/README.md)
  rebuilds and links the recorded pipeline variants under the same native
  compiler identity. Check source notes, required partners and binding
  conditions in the detailed reports before running a pass.

These counts measure function loading and device linking. Test dispatch or
draw results with actual resources separately. To verify device archive reuse,
run the packaged player checks below.

For cross-compilation, repeat the check in a fresh output directory with
`--libraries-only --target ios-26.0` or
`--libraries-only --target ios-simulator-26.0`. This builds the standalone
and pipeline libraries, repeats each standalone disk lookup with the tools
blocked and checks that an empty cache misses. The summary has no device,
no reopened functions and zero linked pipelines. Without `--libraries-only`
the script still requires real function loads and pipeline links.

### Reuse identical Metal source during conversion

On a shared Mac, start with `--jobs 2` and add `--msl-cache-mib 16` to the
capture check. This allows each build process to keep up to 16 MiB of
generated source and library storage. The limit is separate from the regular
shader cache. Active jobs, driver allocations and index overhead also use
memory. Omit the option to disable reuse.

The native DXBC and DXIL frontends still import distinct requests and derive
their own reflection, resource bindings and artifact keys. A build can share
the library bytes only when the complete generated Metal source is identical
in one resolved compiler, SDK, target and flag set. This in-memory index stays within one build
process. It drops the oldest completed entries first and
does not retain failed Metal compilations. The ordinary per-request failure
policy still applies.

In `summary.json`, compare `standalone.msl_reuse` and `pipeline_msl_reuse`.
Each reports offline library build attempts, successful reuses, failures and
retained bytes. The shader cache continues to count exact artifact builds.
Device links, strict replay and the empty-cache control still run independently.
For a controlled comparison, run the same kit twice with fresh output
directories, identical pins, worker count and target. On the second run, add
`--against out/d3d-check/summary.json` with the first run's summary. The check
requires the same device, compiler namespace, target, mode and captures. It
compares a SHA-256 digest of every ordered row in each of the four reports,
including artifact keys, source notes, load results, expected misses and
device links. Build counters may differ. On a mismatch it leaves the raw
reports for diagnosis and exits without writing a successful summary.
Use a trusted reference generated with this version of the checker.

### Share standalone libraries with the pipeline check

To avoid compiling a stage twice, add `--reuse-standalone` alongside
`--msl-cache-mib 16`. The capture check first builds the standalone
libraries, reopens the exact saved requests in another process and runs
the empty-cache control. It then writes `stage-index.tsv` next to the
private `libraries/` directory and passes its SHA-256 to the pipeline
check. The feature is off by default. It never runs during playback.

The pipeline check still translates each original stage. For a listed
key it verifies the strict native compiler namespace, input bytecode,
generated MSL, on-disk record, Metal library, deployment target, producer,
function, stage, reflection and binding contract. It imports only the
library bytes. A missing or changed listed artifact fails the check.
An unlisted request follows the normal native build path. All required
device links still run when checking a Mac target.

Read `standalone_reuse.imports` separately from `pipeline_msl_reuse.reuses`.
The first counts imports across the two steps. The second counts in-memory
reuse during the pipeline step. Neither counts as a playback hit.
Use `--against` with a fresh, independent run without `--reuse-standalone`
to compare every result. Treat the index and build directory as trusted
local compiler inputs. A digest alone cannot authenticate their origin.

### Check a missing fragment shader

A signed player can pass every startup check and still encounter an
unrecorded draw. For an ordinary graphics pipeline, keep the whole
`CreateGraphicsPipelineState` failure line. It identifies the compiler
namespace, the graphics recipe, the missing shader cache key and the
hash of its input bytes. Repeated attempts can report the same miss.

Use a development player with recording enabled to exercise the missing
route. Keep the failed build intact. Merge the new captures into a fresh
directory and repeat the Direct3D check above. With the same compiler
build, target and settings, use the values from the log to check the new
report. This example requires `jq`.

```sh
jq -e --arg ns "$namespace" --arg recipe "$recipe" \
   --arg input "$input_hash" --arg key "$cache_key" '
  select(.native_compiler == $ns)
  | .recipes[]
  | select(.renderer_recipe_key == $recipe and .inputs_verified
           and .linked_pso == "passed")
  | .stages[]
  | select(.stage == "ps" and .shader_hash == $input and .artifact_key == $key)
  | {source_entry, artifact_key, source_notes}
' out/d3d-check/pipelines.json
```

If the compiler or settings changed, use the original build to identify
the missing input first. A new build can assign a different cache key.
Rebuild the package from the expanded inventory, verify it in a fresh
process and keep the next playback result separate. A linked pipeline
can still fail resource checks at the draw.

### Include the Vulkan drivers

The normal kit already contains the Vulkan compiler and package tools.
For Windows guest playback, you can also build both modified MoltenVK 1.4.0
drivers. Use separate new directories for the Xcode work and the kit.

```sh
scripts/build_shader_kit.sh --moltenvk out/driver-builds out/kit-with-vulkan
bin="$PWD/out/kit-with-vulkan"
(cd "$bin" && shasum -a 256 -c SHA256SUMS)
python3 scripts/check_shader_kit.py "$bin" --spirv-val "$(command -v spirv-val)"
```

The first build downloads pinned archives. To reuse verified inputs, put
`--archives /path/to/previous/capture/downloads` before the kit path.
The script never installs or selects a system driver. Each directory below
contains `libMoltenVK.dylib` and its own `MoltenVK-notices.txt`. The check
compares signatures, exported host entry points and the driver digest in
each notice file. Review the attribution for the actual distribution.

* Use `$bin/moltenvk/capture` for [Windows pipeline capture](VULKAN_STORE.md).
  It can compile MSL. Build and reproduce the store offline.
* Use `$bin/moltenvk/sealed` for [signed playback](VULKAN_PACKAGING.md)
  on compatible Macs. This build also embeds the driver's command libraries.
  Missing guest programs or unsupported helpers fail. The destination still
  creates Metal pipelines. Use the matching notices when packaging.

The [direct Metal program format](VULKAN_PROGRAMS.md) also supports custom
hosts for advanced stages. A Windows store needs the original Vulkan
pipeline request and the bridge's binding layout. Keep the two packages
separate.

### Kit contents

| Tool | Use |
| --- | --- |
| `port-factory` | Inspect and compile an original program, inspect a saved library, join frame measurements to recipes, prewarm or package. |
| `port-runner` and `dxil-metald` | Execute guest programs and optionally run compilation in a separate process. |
| `libport_loader.a` | Link the macOS runner with guest ARM64 code before signing the app. |
| `d3d12-replay` | Check captured dispatches and measure paired runs. |
| `native-coverage` | Count translations, libraries and device links separately. |
| `standalone-coverage` | Check every captured Direct3D stage request, including historical keys, and compare a fresh cache-only run to its build. |
| `vulkan-coverage` | [Validate and count SPIR-V originals](../crates/dxil-metal/examples/vulkan-coverage/README.md), stage exports, ordered groups and device links. |
| `vulkan-program` | [Build, reproduce or open Metal programs](VULKAN_PROGRAMS.md) for a host implementing the exported interface. |
| `vulkan-store` | [Prepare exact guest pipelines](VULKAN_STORE.md) from a private Vulkan capture for playback through the Windows bridge. |
| `portable_selection` | List recipe IDs and write an explicit selection for a build. |
| `shader_inputs` | Write project fixtures for the example below. |

The tool directory contains no game data, external converter libraries or
Apple SDKs. Install the [build dependencies](WHATS_NEEDED.md) for the paths
you use.

### Make a portable archive

Build the kit and package it from the same trusted checkout. The
[packager](../scripts/package_shader_kit.py) checks the inventory, SHA-256
digests, arm64 slices, code signatures and converter linkage. It includes
the command-line tools, both MoltenVK drivers and their notices if present,
the fixture checks and selected guides. It reads every archive member back
and verifies the content and mode before publishing to a new directory.

```sh
python3 scripts/package_shader_kit.py "$bin" out/portable-kit
(cd out/portable-kit && shasum -a 256 -c *.tar.gz.sha256)
```

Keep the archive digest in a trusted location. Identical input bytes produce
the same member order, metadata and content identifier. The identifier covers
the tools and support files. It does not certify who built them. After copying
and extracting the archive, run `shasum -a 256 -c SHA256SUMS` and
`python3 scripts/check_shader_kit.py bin --include-ios` from its root.

### Distribute the offline compiler

For a build Mac that only needs library conversion, package the six offline
tools from the same verified kit. The packager checks the full input before
selecting tools, writes a new binary inventory and includes the batch and
coverage checks. Use a fresh output directory.

```sh
python3 scripts/package_shader_kit.py --compiler-only "$bin" out/portable-compiler
(cd out/portable-compiler && shasum -a 256 -c *.tar.gz.sha256)
```

Verify the archive digest through a trusted channel. From the extracted
root, check both `SHA256SUMS` and `bin/SHA256SUMS`. Follow the included
README to exercise all three Apple library targets. For an
[offline batch](OFFLINE_SHADERS.md#scan-an-offline-batch), add
`--artifacts --json` to keep a digest for each selected input and library.
Start with `--jobs 1` when sharing the build machine.

This distribution omits the Vulkan command drivers, game runner, helper
and device replayer. Use the full kit for packaged games or new dispatch
readbacks. Each distribution has a separate inventory and digest.

### Package from a copied kit

For a sealed macOS app, pass `--shader-kit "$bin"` to `steam-convert`
alongside the explicit Direct3D manifests, Vulkan inputs or both. Use
the directory that contains `port-factory` and `SHA256SUMS`. The builder
checks the running factory and the tools it takes from that inventory.
Start with a trusted kit. These checks detect inconsistent files and do
not authenticate the publisher.

The kit includes `port-game-launcher`. App packaging needs Xcode's macOS SDK,
linker, Metal and signing tools. It works outside the checkout without Rust.
For iOS or unsealed builds, use the [Runtime SDK](OPS_DB.md#runtime-sdk).
The full kit supplies a matching `port-runner` and `libport_loader.a`. The builder checks
both hashes, compiles the Windows modules and links their ARM64 code into the runner
before signing. Use `--no-static-aot` for disk-cache prewarming and JIT with an older kit.
The separate Rust source translator stays disabled (`--max-fns 0`). For a raw executable, supply
`--manifest FILE` if the generated defaults are insufficient. Use a
game directory with that option when the manifest names a nested
executable. An existing app supplies its own manifest.

Without `--shader-kit`, the sealed builder uses Cargo to rebuild the
player and library. Keep the matching checkout for that path and the
measurement review scripts. For workspace commands outside the repo,
set `PORT_FACTORY_WORKSPACE` to its absolute path. If several builds are
available, set `PORT_RUNNER` and `PORT_SHADERD` to the matching binaries
for commands that search for them.

## Choose an entry point

| Input | How to use it | Current boundary |
| --- | --- | --- |
| D3D8/9 shader model 1–3 tokens | [Capture and reopen a pair](SM13_ARTIFACTS.md) with native compilation enabled | Checked token programs, layouts and draw states. A sealed draw needs the pair record as well as both libraries. |
| D3D10 and 10.1 | [Use ordinary D3D10 entry points](D3D10.md). The shim owns a private D3D11 device and forwards the original program. | Supported draws link on demand. The D3D10 feature level and guest interfaces remain separate. |
| D3D11 FXC shader model 4/5 | [Use the original DXBC](design/D3D11_NATIVE_DXBC.md) with the generated root signature | The native importer reads tokens directly. The compatibility path uses DXILConv and Metal Shader Converter (MSC). |
| D3D12 DXIL and FXC | [Compute](../crates/dxil-metal/src/native_dxil/README.md) and [graphics](../crates/d3d12-metal/NATIVE_GRAPHICS.md) through the ordinary device and command lists | Preserve roots, layouts, topology, render targets, masks and specialization. Advanced stages have separate checks below. |
| Windows Vulkan | [Process guest SPIR-V](VULKAN_SHADERS.md) with `PORT_VULKAN_SHADER_MODE=direct-msl-required` or use `capture` and `cache-only` with an explicit store. | Default passthrough. Full direct graphics needs the compatible MoltenVK metadata interface. MoltenVK implements the device, resource binding, synchronization and presentation. |
| Desktop GLSL through WGL | [Opt in](OPENGL_PROGRAMMABLE.md) with `PORT_GL_PROGRAMMABLE=1`. Use `--compiler opengl` for the same stage contract offline. | Checked vertex/fragment pairs and compute. The default software path and the advertised context version stay unchanged. |
| SPIR-V, WGSL, Vulkan GLSL and Metal files | [Inspect or convert offline](OFFLINE_SHADERS.md) using the [Metal tools and Naga adapter](../crates/dxil-metal/SPIRV_METAL.md) | Respect the returned entry name, binding layout, buffer sizes and function constants. GLSL defaults to the Vulkan convention. WGSL here is an offline input. |

Native Direct3D lowering reads the original bytecode, checks types and control
flow, records resource accesses and emits MSL. The build Mac uses Xcode's Metal
tools for libraries. Metal still generates the final code for the destination GPU.
For independent comparisons retain an explicit MSC build. The optional
[DXIL to SPIR-V reference](design/DXIL_SPIRV_REFERENCE.md) has its own limits.

## Try a shader without a game

Use the release directory from the build step. This example writes project
fixtures and starts with an empty cache so earlier builds cannot mask a missing
input. Change `bin` if you chose a different destination.

```sh
bin="$PWD/out/shader-kit"
work=$(mktemp -d)
"$bin/shader_inputs" "$work/src"
export PORT_SHADER_CACHE="$work/cache" PORT_SHADER_CACHE_FALLBACK=0
export PORT_SHADER_BACKEND=inprocess
"$bin/port-factory" shader-inspect "$work/src/sample.dxil" --json
"$bin/port-factory" shader-convert "$work/src/sample.dxil" --compiler native \
  --root-signature "$work/src/sample.root" --stage compute --entry main \
  --msl-out "$work/sample.metal" --out "$work/sample.metallib" \
  --aw2s-out "$work/sample.aw2s" --reflection-out "$work/sample.json" --json
```

For a development build, use the following Cargo command. The two binaries
then live under `debug/port-factory` and `debug/examples/shader_inputs` in the
target directory for `aarch64-apple-darwin`. Adjust both paths in the example.

```sh
cargo build --locked --target aarch64-apple-darwin -p port-factory \
  --bin port-factory --example shader_inputs
```

Use `--msl-only` to inspect supported source lowering without compiling a
library. Keep reflection and the root with the library. A dump of instructions
cannot tell you which views a later descriptor write will select.

## Run a Windows example without a game

For Direct3D 12, install Zig and the [packaging tools](#package-from-a-copied-kit)
on the build Mac. Run the [example builder](../scripts/build_d3d12_example.sh)
from the extracted distribution or the matching checkout. Set `bin` to
the absolute tool directory and choose a fresh output directory.

```sh
sh scripts/build_d3d12_example.sh "$bin" out/triangle
```

The [Windows x64 guest](../crates/port-loader/tests/d3d12/triangle_compute.c)
embeds three Shader Model 5 DXBC programs. It draws a green triangle on
a blue background and dispatches a compute shader. The build runs this
guest headlessly with the native compiler and captures the original stage
requests and both pipeline recipes. It packages them with the executable,
signs the app locally and checks playback. No installed game or external
shader converter is needed.

To repeat the check on a compatible Metal 4 Mac, copy `Direct3D.app`
and the [verification script](../scripts/check_d3d12_example.py). Keep
the app intact. Run in their new directory with Python 3.

```sh
python3 check_d3d12_example.py Direct3D.app
```

The verifier uses a temporary home and blocks shader tools, reference
libraries, external network connections and app writes. It first checks
that strict verification rejects the empty device cache. After local
pipeline preparation, a fresh process must find the three libraries
and both guest pipelines with compilation disabled. Finally the Windows
guest checks the fence, three pixels and all 64 output vectors. The script
checks the playback counters and prints the log directory. This check
uses Metal API validation. On the development Mac, shader instrumentation
can prevent later use of an exported device archive.

For Vulkan, use the [signed guest examples](VULKAN_PACKAGING.md#reproduce-the-signed-win64-checks).
They cover stock and metadata drivers, including a separate
[Windows host for original Khronos programs](VULKAN_PACKAGING.md#run-original-vulkan-sample-shaders-in-a-signed-guest).

## Select a Direct3D implementation

Set policy before creating the device. Use a separate writable cache per
experiment. Choose a producer, where to run it and the target platform independently.

| Setting | Effect |
| --- | --- |
| `PORT_SHADER_COMPILER=msc` | Explicit compatibility path for modern Direct3D. Useful for recording reference outputs and reading historical caches. |
| `PORT_SHADER_COMPILER=native` | Default. Require project lowering. An unsupported request fails, even with a reference library available. |
| `PORT_SHADER_COMPILER=prefer-native` | Without a selection file, try the native group and allow compatibility on an explicit capability decline. Use this for exploration. A compiler error, a failed link or an invalid live binding still matters. |
| `PORT_SHADER_SELECTION=FILE` with `prefer-native` | Pin the exact mixed compiler and explicitly chosen Direct3D groups. Listed groups require native support. Other selectable groups and standalone Direct3D requests use the reference path. An empty approval list is meaningful. |
| `PORT_SHADER_BACKEND` | Use `inprocess` or `helper` for compilation. Choose `cache-only` to forbid conversion. |
| `PORT_SHADER_TARGET` | Choose the Apple platform and deployment version on the build host, for example `macos-27.0`, `ios-26.0` or `ios-simulator-26.0`. Those library targets are distinct. |

Build a selection using the [portable selection example](PORTABLE_SHADER_COMPILERS.md).
Use the exact source revision, compiler inputs, toolchain and target for that
build. Regenerate the file whenever its fingerprint changes. Keep the complete
pipeline together. For example, geometry and tessellation can change the
interface seen by a pixel shader. Reusing a standalone pixel stage solely by
bytecode hash can give the wrong interface. A lazy indirect pipeline can share
its producer decision with the base draw and still need a separate device key.

### Prepare a local Direct3D utility library on macOS

The runner has its own Metal functions for clears, fills, presentation,
indirect commands and other device work. For development outside a bundle,
select a fresh utility directory alongside the guest libraries and the
device cache. Use a pipeline manifest with the original shader inputs.
Set the same compiler, deployment target and rounding mode in each process.

```sh
export PORT_SHADER_COMPILER=native PORT_SHADER_TARGET=macos-27.0
export PORT_SHADER_CACHE="$work/shaders" PORT_PSO_CACHE="$work/device"
export PORT_SHADER_CACHE_FALLBACK=0 PORT_METAL_UTILITY_DIR="$work/utilities"
PORT_SHADER_BACKEND=inprocess "$bin/port-runner" --prewarm-shaders \
  --pso-manifest "$recipes" --json
export PORT_SHADER_BACKEND=cache-only
"$bin/port-runner" --verify-pso-cache --pso-manifest "$recipes" --json
"$bin/port-runner" --pe "$guest"
```

For a strict native in-process prewarm, set
`PORT_PREWARM_MSL_CACHE_MIB=16` on the build command to share identical
generated DXBC and DXIL libraries. The optional budget is 1–1024 MiB per
process. Omit it or use `0` to disable it. The setting also reaches the
isolated strict native build in `steam-convert`. It does not enable
compilation during verify-only checks or sealed playback. Use
`PORT_PREWARM_SHADER_THREADS=2` to limit offline shader workers. The runner
reports tool calls and reuse under `msl_reuse` in JSON when enabled.
Per-request artifact builds still count toward `tier1_new_compiles`.

The first command needs the Apple Metal toolchain. It compiles the runtime
library for macOS and stores a receipt covering the utility source, target,
rounding, binary length and content hash. It also publishes utility pipelines
when every guest recipe was already warm. Verification checks archive hits
in a fresh process. Keep shader validation off for this archive check and run
instrumented execution separately. Check the live guest's build counters as
well. Cache-only shader playback still allows the driver to create a device
pipeline for a previously unseen descriptor.

A missing entry during playback, a stale receipt or a damaged library stops
startup. Preserve a damaged directory for diagnosis and prepare into a fresh
one. This local checksum protects against accidental corruption. Use a
signed package for distribution. A sealed app always uses its own inventory.
Unset `PORT_METAL_UTILITY_DIR` to return to the ordinary development path or
before exporting a package. Keep device archives local to the GPU and OS.

## Check what a program actually needs

* The [descriptor contract](design/NATIVE_DESCRIPTOR_ADMISSION.md) survives a
  library cache hit. Recording captures root arguments and candidate accesses.
  Submission checks the final descriptors, allocations, formats, bounds,
  usage, aliasing and lifetimes. A valid replacement can fix a rejected list.
  Missing evidence can prevent execution even after a successful link.
  See [guest errors and fences](design/D3D12_GUEST_SHADER_ERRORS.md) for how
  the application observes rejected work.
* [Indexed resources](../crates/dxil-metal/src/native_dxil/arrays/README.md)
  can narrow to a slot when a checked expression uses initialized inline root
  constants. An indirect patch to those words disables that proof. Arbitrary
  GPU values cannot be justified by scanning a small heap.
* [Gather offsets](../crates/dxil-metal/src/native_dxil/texture/GATHER.md) and
  [typed buffers](design/NATIVE_DXIL_TYPED_BUFFERS.md),
  [counters and coherent UAVs](../crates/dxil-metal/src/native_dxil/memory/UAV.md),
  [memory ordering](../crates/dxil-metal/NATIVE_DXIL_MEMORY.md),
  [waves](design/NATIVE_DXIL_WAVES.md) and
  [control flow](design/NATIVE_DXIL_CONVERGENCE.md) have independent checks.
  An operation involving a group, wave or derivative needs the right active
  lanes. Moving it across an exit can change its result. Read the reports
  for [missing inputs at joins](design/NATIVE_DXIL_PHI_REFINEMENT.md),
  [group synchronization](design/NATIVE_DXIL_COMPUTE_SYNCHRONIZATION.md)
  and [fragment gradients](../crates/dxil-metal/src/native_dxil/FRAGMENT_GRADIENTS.md).
  Both coverage commands for Direct3D report choices made where the source
  leaves a result unspecified. For pipeline review, add `--deny-source-notes`
  to reject any recipe with those diagnostics.
* [Depth reads](../crates/d3d12-metal/NATIVE_R32_DEPTH.md) depend on the
  physical view, component mapping and sampling operation. The recorder keeps
  enough information to check supported depth and stencil views on replay.
* [Rasterizer-ordered views](design/NATIVE_RASTER_ORDER.md) require a checked
  fragment ordering group, a supported draw shape and compatible live views.
* [Fragment exports](../crates/d3d12-metal/NATIVE_FRAGMENT_EXPORTS.md) account
  for physical attachment width and the lanes consumed by writes and blending.
  Check the masks for source alpha used only by blending, conditional stores
  and bit-preserving integer exports. The first two can supply an explicit
  zero where the shader leaves a value unspecified.
* [Placed resources](design/NATIVE_PLACED_RESOURCES.md) require compatible
  uses and ordering across aliases. [Mip selection](../crates/d3d12-metal/NATIVE_MIP_PROJECTION.md)
  can depend on a volatile constant. Some direct compute requests check it
  on the GPU before using a restricted view. A successful CPU submission can
  therefore still lead to a device error.
* [Geometry](design/NATIVE_GEOMETRY.md), [mesh](design/NATIVE_MESH_SHADERS.md)
  and [tessellation](../crates/dxil-metal/src/native_dxil/tessellation/README.md) use linked interfaces. Check the complete recipe and device
  limits, including the indirect variant if the guest needs it.
* [Inline queries](design/NATIVE_DXIL_RAY_QUERY.md) use ordinary stage bindings.
  A [native ray state](design/NATIVE_DXR.md) needs a complete export graph,
  shader tables, traversal and submission checks. The [reference linker](design/DXR_SHADER_PIPELINE.md)
  uses MSC and its own generated functions.

## Measure native DXIL conversion

Build the [throughput example](../crates/dxil-metal/examples/dxil-throughput.rs)
in both checkouts. Run each executable against the same manifest directories
in the same order. Save stdout separately for each build and compare it with
`cmp` before interpreting timings.

```sh
cargo build --locked --release -p dxil-metal --example dxil-throughput
target/release/examples/dxil-throughput 0 128 3 "$MANIFEST_DIR" > "$REPORT"
```

The arguments are offset, count **per directory**, measured rounds and one or
more manifest directories. The tool takes the first request per distinct
Direct3D program across all directories, sorts each directory's new programs
by input hash, slices that list and skips legacy bytecode. Use a disjoint
range for a second comparison. Use `standalone-coverage` to check all request
variants.

An untimed pass checks the original request keys and prints hashes of complete
translations, including MSL, bindings and diagnostics. Compare these hashes
only across builds with the same debug format. Each round on stderr measures
single-threaded translation of the resident inputs through MSL emission,
without a shader cache, Metal library compilation or GPU execution. Alternate
the build order across pairs and repeat with the same binary to estimate noise.

## Optimize a pass

For native DXIL compute, start with the [pass-specific checks](design/NATIVE_COMPUTE_PASSES.md).
They cover the width contract, exit snapshots, structured reads and
packed filters. Keep the chosen features and compiler identity with each
result.

If the validated converter control fails before dispatch with
`XPC_ERROR_CONNECTION_INTERRUPTED`, check the `MTLCompilerService` crash
report. On an M3 Ultra the coordinate-fold control reproduced a crash in
`patchReflection` on both compiler builds. Keeping both validation layers
on and adding `MTL_SHADER_VALIDATION_COMPILER_INLINING=full` let the test
run. Record that setting with the result and keep the failed log. An
interrupted pipeline build provides no output comparison.

1. **Record a baseline.** Exercise a representative scene on the compatibility
   path. Save the standalone request manifest, the portable pipeline manifest
   and the frame breakdown together. Use [frame-report](FRAME_RECIPE_REPORT.md)
   to associate a costly pass with an exact recipe. Check unknown and ambiguous
   matches. Check each compiled stage and its recorded producer in mixed runs.
   Startup work can touch very different resources from gameplay.
2. **Count pipeline outcomes.** Use the [coverage example](../crates/d3d12-metal/examples/native-coverage/README.md).
   Its default scan checks original inputs and native translation. Add
   `--metallib` for library compilation or `--pso` for real Metal linking.
   Inspect each reason for refusal. Neither step submits a draw.
3. **Capture the data.** For a supported direct compute dispatch, follow
   [the recorder guide](../crates/d3d12-replay/README.md). Use a new private
   `PORT_D3D12_DISPATCH_CAPTURE` file and the full `PORT_D3D12_DISPATCH_RECIPE`.
   If the same pipeline runs at several sizes, set
   `PORT_D3D12_DISPATCH_GROUPS` to the desired `X,Y,Z` group counts.
   Use the zero-based `PORT_D3D12_DISPATCH_INDEX` to select among matches. An optional
   `PORT_D3D12_DISPATCH_TRIGGER` file starts counting inside the desired scene.
   Wait for completion. Keep snapshots out of the repository.
4. **Establish correctness first.** Replay the recorded pipeline repeatedly.
   Check that inputs exercise a write. Compare native, native with optional
   passes disabled, and the linear MSC experiment where supported. Examine
   changed bytes, guards, exact producer identity and independent expected
   outputs. Reject a nondeterministic reference or explain a mismatch with
   independent evidence. A failed comparison cannot authorize promotion.
5. **Measure without recording or validation.** Use a release build, restore
   inputs between trials and check the [measurement report](../crates/d3d12-replay/MEASUREMENT.md).
   Compare paired observations and uncertainty with the repeated reference
   and submission controls. Two equal libraries cannot establish a benefit
   from an optimization pass, even if the MSL differs.
6. **Repeat in the player.** Check actual scene output, frame times, stutters,
   cold preparation and warm replay on the target. Use the
   [promotion reviewer](../tools/shader-promotion/README.md) within its
   supported scope. Keep diagnostic selections separate from release approvals.

For a complete recording that admits linear MSC, run the following from
a fresh shell. Set
`CAPTURE` to its path. The timing command exits unsuccessfully if a requested
comparison is incomplete. Preserve its JSON and inspect the reason.

```sh
export CARGO_TARGET_DIR="$PWD/target"
cargo build --locked --release -p d3d12-replay --target aarch64-apple-darwin
replay="$CARGO_TARGET_DIR/aarch64-apple-darwin/release/d3d12-replay"
work=$(mktemp -d)
export PORT_SHADER_CACHE="$work/cache" PORT_SHADER_CACHE_FALLBACK=0
"$replay" --dispatch "$CAPTURE" --inspect
MTL_DEBUG_LAYER=1 "$replay" --measure-dispatch "$CAPTURE" --linear-msc \
  --warmup 1 --trials 2 > "$work/validation.json"
unset MTL_DEBUG_LAYER MTL_SHADER_VALIDATION
"$replay" --measure-dispatch "$CAPTURE" --linear-msc \
  --warmup 5 --trials 40 --seed 42 > "$work/timing.json"
```

For [partial texture captures](../crates/d3d12-replay/TEXTURE_SUBSET.md),
inspect first, then use `"$replay" --dispatch "$CAPTURE" --native`.
The GPU checks which entries this execution uses. An omitted entry can
fault when the input changes. Keep the checked replay and exact comparison
results with any timing data.

Use `"$replay" --dispatch "$CAPTURE" --native --json > comparison.json`
to retain the [exact comparison](../crates/d3d12-replay/README.md#save-an-exact-comparison)
for each recording. Preserve the exit status. The report distinguishes
completed mismatches, unavailable reference execution and execution errors.
Successful compilation or a cache hit alone cannot establish output equality.

For a complete capture, use `PORT_SHADER_COMPILER=msc "$replay" --dispatch
"$CAPTURE" --root-msc --json` with an empty cache to check a fresh converter
build under the recorded descriptor layout. Compare the recorded and rebuilt
resource reports against the saved bytes in each validation mode. Agreement
between the two reports can still mean both missed the original output.

For several trusted dispatch files, run the [batch check](../scripts/check_dispatches.py)
with the directory containing `d3d12-replay` and a new private output
directory. Each distinct file gets an empty shader cache, a fresh
cache-only player, a second player that verifies Metal shader validation
on each compute pipeline and a separate test that the same key fails
to load from an empty store.

```sh
python3 scripts/check_dispatches.py "$bin" out/dispatch-check captures/*.pfd
```

Keep `out/dispatch-check/summary.json` even when the command fails.
It counts duplicate files once and separates completed mismatches from
errors. The per-file reports keep the build, playback and instrumented
results separate, including the first differing byte of each resource.
The batch requires all three comparisons to match. Only inputs
with a changed byte contribute to `matches_with_changed_bytes`. An unchanged
match increments `matches_without_changed_bytes` and fails qualification.
The check runs captured GPU programs, so use only files you trust.

## Prepare another machine

Follow [portable builds and verification](PORTABLE_SHADER_COMPILERS.md).
The standalone capture records requests the guest may create without linking.
The pipeline capture owns complete groups, including helpers and specializations.
Include both when both are used. The signed inventory checks the selected
namespace and artifacts. [Stage reuse](design/SHADER_STAGE_REUSE.md) can share
a build between recipes while retaining their exact artifact keys. Replay the full recipe set to catch missing links,
including hardware-specific variants.

Ship target libraries, metadata and the inputs required for checked playback.
On each compatible destination, prepare its own Metal archives, then verify
them from a new process with conversion disabled. Test a clean home and disabled
fallback. A cache-only shader hit can still require a local pipeline build.
Archive-only verification checks the stricter case. Keep shader instrumentation
off when verifying saved archives and run instrumented draws separately.

See the [design rationale](design/NATIVE_SHADER_PIPELINE.md) and
[initial evidence](design/SHADER_PIPELINE_EVIDENCE.md) for the original goals.
