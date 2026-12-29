# Packaging direct Vulkan for Apple silicon macOS

> **Blood `0.0.26` note:** MoltenVK build/patch scripts were relocated from `legacy-rust`
> (`crates/dxil-metal/tools/moltenvk/`) to `tools/moltenvk/`. The standalone Rust `vulkan-store` binary was retired to `legacy-rust`; historical `crates/` links and `cargo` commands below refer to `legacy-rust`.

Use this profile when you have a Windows x64 application, its captured Vulkan
requests and permission to make the local copy. It runs the original guest
against a specific MoltenVK build through the builtin Windows Vulkan bridge.
The default development package and live Vulkan passthrough remain available.

The portable payload contains offline Metal libraries for **recorded stage
groups** accepted by the live Vulkan bridge. Use a direct `vulkan-store`
inventory here. A checked package can still encounter a new shader, layout,
entry, specialization or render interface. Cache-only playback fails that
request. Exercise the intended paths, including settings and content
changes, and retain the private originals so you can rebuild.

## Choose and retain your driver

Supply an actual self-contained macOS dylib with an arm64 slice, install name
`@rpath/libMoltenVK.dylib`, compatible deployment and system dependencies.
The builder copies and signs this file. It does not download or install a
driver, copy a Vulkan SDK or search the host for a substitute.

* The bridge checks the reviewed MoltenVK version, vertex Y configuration,
  argument buffer mode and metadata ABI. They must agree across the whole
  store. Use the same configuration for capture. Direct descriptor sets in
  the examples use `MVK_CONFIG_USE_METAL_ARGUMENT_BUFFERS=0`.
* Ordinary compatible builds can run supported compute requests. The
  illustrated graphics path needs the optional metadata v1 interface. Build
  it privately with [the driver helper](../tools/moltenvk/build.sh)
  or supply a compatible build. Direct compiled modules use
  [MoltenVK's private interface](https://github.com/KhronosGroup/MoltenVK/blob/v1.4.0/MoltenVK/MoltenVK/API/mvk_private_api.h).
  A generic Vulkan loader cannot substitute for the checked driver.
* Ordinary drivers can compile their own internal Metal command shaders at
  runtime. For a driver with offline utilities, capture with the matching
  source-capable metadata driver first. To build the offline variant, run
  `tools/moltenvk/build.sh --sealed NEW_DIRECTORY` explicitly.
  The helper fetches pinned upstream sources unless supplied local archives.
  Supply the resulting dylib when packaging. Preflight reports its
  `portSealedUtilitiesMVK1` declaration. Measure actual compilation and
  readbacks independently.
* The [paired kit build](SHADER_KIT.md#include-the-vulkan-drivers) collects a
  separate `MoltenVK-notices.txt` for each signed driver. For a fresh
  standalone build, run `python3 tools/moltenvk/notices.py BUILD_DIRECTORY`
  with the same checkout. Review the collected materials and include any
  additional notices for your build.
* Pass one UTF-8 `--moltenvk-notices` file for **that exact binary**. Combine
  applicable licenses, attribution, notices, modification statements and
  other required materials for MoltenVK and all included dependencies.
  For offline utilities include the original command and watermark credits.
  Consult the [upstream license](https://github.com/KhronosGroup/MoltenVK/blob/v1.4.0/LICENSE)
  and the distribution you used. The packager preserves this file byte for
  byte. It checks presence and identity and cannot determine permission or
  completeness. Meet any additional source or distribution obligations
  separately. Re-signing grants no redistribution rights.

Keep capture, build, notices and evidence directories outside the game tree.
The application copies that tree, including its original PE files, game data
and shipped shaders. Review inputs for private material. Never commit those
files or the output app. Only use trusted binaries and stores. Packaging and
verification execute native code, including the supplied driver. Keep the
app unchanged while running it.

## Capture and build privately

Use one build for the runner, factory and store tools. The store binds the
shader compiler build. Regenerate it when that identity changes. The examples
assume a configured Xcode and Metal toolchain on the build Mac. Set `game` to
the primary PE, `capture` and `store` to separate new directories, `driver` and
`notices` to the files above, and `app` to a new absolute `.app` path.

With a [copied shader kit](SHADER_KIT.md#package-from-a-copied-kit), set
`bin` to its absolute tool directory, set `PORT_SHADER_TARGET=macos-27.0`
and skip the Cargo build. Add `--shader-kit "$bin"` to the packaging
command. Supply the driver, notices and capture or store explicitly.
The builder checks the kit and uses its player. Keep `rustc` installed
to build the per-app launcher. The following commands use a checkout.

```sh
target=aarch64-apple-darwin
export CARGO_BUILD_JOBS=2 PORT_SHADER_TARGET=macos-27.0
cargo build --locked --target "$target" -p port-loader --bin port-runner
cargo build --locked --target "$target" -p port-factory --bin port-factory
cargo build --locked --target "$target" -p dxil-metal --bin vulkan-store
bin=$(cd "${CARGO_TARGET_DIR:-target}/$target/debug" && pwd)

PORT_VULKAN_SHADER_MODE=capture PORT_VULKAN_SHADER_STORE="$capture" \
  PORT_VULKAN_DYLIB="$driver" MVK_CONFIG_USE_METAL_ARGUMENT_BUFFERS=0 \
  RUST_LOG=vulkan=info "$bin/port-runner" --pe "$game"
"$bin/vulkan-store" inspect "$capture"
```

Stop capture before building. Inspect the application's outputs. A capture
retains original SPIR-V privately and records which batches linked. The
builder rejects unlinked groups. Keep track of the exact application build
you captured. Its requests alone cannot attest which executable made them.
Signing binds the selected executable. A capture establishes coverage only
for the paths exercised. Do not count unspecified results as expected values.

Choose one build path. To compile all captured groups offline while packaging
a Vulkan-only application, run

```sh
"$bin/port-factory" steam-convert "$game" --out "$app" \
  --vulkan-capture "$capture" --moltenvk "$driver" --moltenvk-notices "$notices"
```

To prepare a portable store separately, reproduce it on the same toolchain,
then import it, run

```sh
"$bin/vulkan-store" build "$capture" "$store" --target "$PORT_SHADER_TARGET"
"$bin/vulkan-store" reproduce "$store" "$capture"
"$bin/port-factory" steam-convert "$game" --out "$app" \
  --vulkan-store "$store" --vulkan-capture "$capture" \
  --moltenvk "$driver" --moltenvk-notices "$notices"
```

With both inputs, import checks exact requests and recorded batches. You can
omit `--vulkan-capture` when importing an already trusted store. Import always
verifies the complete inventory, referenced libraries, deployment and build.
Only the explicit `reproduce` operation above rebuilds an existing store for
a byte comparison. Import never tries to repair a failed check by compiling.
Packaging from the checkout builds the native runner and launcher.

For an application that also needs Direct3D, add `--precompiled-shaders` and
the corresponding manifests to the same command. For example, with native
Direct3D requests and recipes supported by that compiler, use

```sh
PORT_SHADER_COMPILER=native "$bin/port-factory" steam-convert "$game" --out "$app" \
  --vulkan-store "$store" --moltenvk "$driver" --moltenvk-notices "$notices" \
  --precompiled-shaders --shader-manifest "$requests" --pso-manifest "$recipes"
```

The [portable compiler guide](PORTABLE_SHADER_COMPILERS.md) describes the
Direct3D policy and optional device archive choices. Use its required macOS
target for combined packaging. The previous `--with-moltenvk` switch selects
a discovered passthrough runtime for the older profile. It cannot be combined
with direct Vulkan packaging. A Vulkan-only app needs no Direct3D manifests.
It rejects Direct3D prewarm requests and cannot open a Direct3D
`ShaderPipeline`. Package both inventories if the application uses both APIs.

## Verify the app and an actual run

The factory stages a sibling directory and verifies the signed result before
publishing it. Run `bundle-verify` on a Mac with the developer Mach-O
inspection tools. The signed launcher can run its own preflight without them.
Local ad hoc signing is the default. Use the usual signing
identity options if appropriate. Preserve
[nested signatures](https://developer.apple.com/library/archive/technotes/tn2206/_index.html)
because changing the driver or runner bytes requires a new package. Verify
the origin of any app you receive independently. Ad hoc validity alone
establishes no publisher. Use the intact signed app. Copying its general
runner out of the app loses the package policy.

```sh
"$bin/port-factory" bundle-verify "$app" --full --json
codesign --verify --deep --strict "$app"
launcher=$(/usr/libexec/PlistBuddy -c 'Print :CFBundleExecutable' "$app/Contents/Info.plist")
run="$app/Contents/MacOS/$launcher"
"$run" --verify-vulkan-package --json
```

The app declares macOS 27.0.0. An individual Vulkan library target may be
older if selected explicitly with `PORT_SHADER_TARGET` on the builder. A
deployment override on the player must match exactly. Leave it unset normally.

* The launcher pin and a separate plist declaration bind the store, signed
  renderer, signed driver, primary PE, game manifest, notices and optional
  Direct3D index. The runner checks them at startup, including when invoked
  directly. It uses the app-local driver and immutable cache-only mode even
  with different inherited Vulkan paths. It checks the loaded image and ABI.
  Unsupported DLL routing, damaged files and mismatched profiles fail.
  Prefer the app launcher. A direct runner invoked through an external link
  may need explicit paths to its bundled manifest and game directory.
* The closed inventory is in `Contents/Resources/VulkanShaders/Store`, with
  `MoltenVK-notices.txt` beside it. There are no loose capture modules there.
  Ordinary startup validates the inventory. The explicit preflight also opens
  every exported Metal function on the default device and checks its kind.
* The app reuses the general runner. Development code can remain linked.
  The package pins execution to cache-only mode. It omits separate converter
  tools. A stock driver can still contain its own shader conversion code.
* The destination still needs a compatible Metal device, macOS graphics
  services and writable user storage. MoltenVK creates real Vulkan pipelines
  on that machine. An offline command library can remove the driver's own
  source compilation. Neither stage loading nor offline utility availability
  eliminates device pipeline creation. Direct3D archive preparation and
  verification are independent.

To verify links, launch with a fresh log directory and actually exercise the
guest. If the runner writes diagnostics to your terminal, retain those too.
Use one complete log for the specific inventory.

```sh
logs=$(mktemp -d)
PORT_CHILD_STDIO=1 PORT_CHILD_LOG_STDERR=1 PORT_LOG_DIR="$logs" \
  RUST_LOG=vulkan=info "$run" >"$logs/combined" 2>&1
"$bin/vulkan-store" verify "$app/Contents/Resources/VulkanShaders/Store" \
  --capture "$capture" --links "$logs/combined"
```

A successful link report covers submitted groups. Check compute buffers and
rendered pixels separately. For [driver performance counters](https://github.com/KhronosGroup/MoltenVK/blob/v1.4.0/Docs/MoltenVK_Configuration_Parameters.md),
enable `MVK_CONFIG_PERFORMANCE_TRACKING=1`, `MVK_CONFIG_LOG_LEVEL=3` and
`MVK_CONFIG_ACTIVITY_PERFORMANCE_LOGGING_STYLE=2` for totals on device
destruction. Style 1 logs individual events. Separate SPIR-V conversion, MSL
source compilation, compiled library loads and device pipeline compilation.
The [upstream command resource factory](https://github.com/KhronosGroup/MoltenVK/blob/v1.4.0/MoltenVK/MoltenVK/Commands/MVKCommandResourceFactory.mm)
also records its own library compilation. A missing statistic is inconclusive.

## Reproduce the signed Win64 checks

Use a checkout containing the authored Windows guests in
`crates/port-loader/tests/vulkan/store.rs`. Building them needs Zig. The
examples below use absolute paths. Set `stock` to a compatible stock 1.4.0
driver, `metadata` to the matching source-capable metadata driver and
`offline` to the optional build with offline command utilities. Supply the
corresponding combined notice files. Keep the private work directory.

```sh
work=$(mktemp -d)
export PORT_TEST_MOLTENVK=1 PORT_TEST_VULKAN_STORE_OUT="$work"
export PORT_TEST_VULKAN_STOCK_DYLIB="$stock"
export MTL_DEBUG_LAYER=1 MTL_SHADER_VALIDATION=1
export MTL_SHADER_VALIDATION_REPORT_TO_STDERR=1
unset PORT_TEST_VULKAN_REPLAY_DYLIB
guest() {
  PORT_VULKAN_DYLIB="$1" cargo test --locked -p port-loader --test vulkan_e2e \
    --target "$target" -- "store::$2" --ignored --exact --test-threads=1 --nocapture
}
guest "$stock" stock_compute
guest "$metadata" metadata_graphics

compute_fixture="$work/compute"
graphics_fixture="$work/graphics"
mkdir -p "$compute_fixture/incompatible" "$graphics_fixture/incompatible"
cp "$work"/vk-store-stock-*/guest/vulkan_e2e.exe "$compute_fixture/guest.exe"
cp "$work"/vk-store-graphics-*/guest/vulkan_e2e.exe "$graphics_fixture/guest.exe"
install_inputs() {
  mkdir -p "$1"
  cp "$2" "$1/driver.dylib"
  cp "$3" "$1/notices.txt"
}
install_inputs "$compute_fixture" "$stock" "$stock_notices"
install_inputs "$graphics_fixture/incompatible" "$stock" "$stock_notices"
install_inputs "$graphics_fixture" "$metadata" "$metadata_notices"
install_inputs "$compute_fixture/incompatible" "$metadata" "$metadata_notices"
install_inputs "$graphics_fixture/sealed" "$offline" "$offline_notices"
```

The ignored tests in [bundle_cold_launch/vulkan.rs](../crates/port-factory/tests/bundle_cold_launch/vulkan.rs)
are the only readers of `PORT_TEST_VULKAN_PACKAGE`. They need macOS
`sandbox-exec`, signing and build tools, and a physical Metal device. The
`incompatible` directories supply the alternate driver for the ABI rejection
check. If you lack the offline utility driver, omit its install step and the
last two tests. The last test also needs tier-2 Metal argument buffers.

```sh
export PORT_RUNNER="$bin/port-runner"
gate() {
  PORT_TEST_VULKAN_PACKAGE="$1" cargo test --locked -p port-factory \
    --test bundle_cold_launch --target "$target" -- "vulkan::$2" --ignored --exact --test-threads=1
}
gate "$compute_fixture" signed_stock_compute
gate "$graphics_fixture" signed_metadata_graphics
gate "$graphics_fixture" signed_offline_graphics
gate "$graphics_fixture" signed_offline_argument_graphics
```

Each test prints and retains a private evidence directory. For an independent
check, set `result` to that directory and use the same build tools to reproduce
the libraries. This last comparison deliberately runs the offline compiler
outside the playback process.

```sh
inventory="$result/Portable Vulkan.app/Contents/Resources/VulkanShaders/Store"
"$bin/vulkan-store" verify "$inventory" --capture "$result/private/capture" \
  --links "$result/vulkan/play.log"
"$bin/vulkan-store" reproduce "$inventory" "$result/private/capture"
```

Each case moves the signed app and keeps hashes, statuses and diagnostics.
The tests use fresh homes, block network, app writes,
private capture reads and shader tools during playback, and inject conflicting
paths and modes. Passthrough first confirms that the counters detect
conversion. A second playback records both streams in order. The guest flushes
`STORE_BEFORE_SHADERS` after device creation and before submitting any shader.
The test checks every group link and requires zero SPIR-V conversion and zero
MSL source compilation after that marker. It checks each of the four compute
dispatches against 192 expected words. Graphics adds corner and center pixel
checks before and after resize plus whole-frame hash comparisons to the
passthrough and direct capture on the same hardware. These comparisons are
local observations. They do not impose cross-device equality on results that
the source or graphics API leaves unspecified.

The first offline graphics case imports a standalone macOS 26.0 store into
the macOS 27 app. The second builds a macOS 27.0 store with argument buffers
and plays it with the opposite inherited setting. The stock case also imports
a store alongside Direct3D, verifies strict archive replay and exercises a real
cache miss with an incomplete set of otherwise valid recorded batches. The
guest deliberately handles the missing batch. Check the rejected request and
both null pipeline handles even if the process exits successfully.

## Run original Vulkan sample shaders in a signed guest

The [Windows test host](../crates/port-loader/tests/vulkan/direct.rs)
embeds eight unmodified Khronos binaries and five project shaders. It
exercises the triangle, ImGui, separate image and sampler, and particle
programs with controlled resources. The host supplies its own Windows
code and test data. Keep the upstream license and notices with local
copies.

Use a Mac with tier-2 argument buffers, Zig, `spirv-val`, a matching
checkout and [both kit drivers](SHADER_KIT.md#include-the-vulkan-drivers).
Set `bin` to the absolute kit directory containing `port-factory` and
`samples` to the
[pinned shader directory](https://github.com/KhronosGroup/Vulkan-Samples/tree/65d2ec562c5d34ab025e208b4588be102b9f86b7/shaders).
Run in Bash from the checkout. The test can skip on a missing prerequisite,
so check that it produced the guest and linked store.

```bash
set -euo pipefail
root=$(mktemp -d)
capture="$bin/moltenvk/capture"
sealed="$bin/moltenvk/sealed"
export PORT_TEST_MOLTENVK=1 PORT_TEST_VULKAN_SAMPLES="$samples"
export PORT_TEST_SPIRV_VAL
PORT_TEST_SPIRV_VAL=$(command -v spirv-val)
export PORT_TEST_VULKAN_STORE_OUT="$root/runs"
export PORT_FACTORY_WORKSPACE="$PWD" PORT_RUNNER="$bin/port-runner"
PORT_VULKAN_DYLIB="$capture/libMoltenVK.dylib" \
  PORT_TEST_VULKAN_REPLAY_DYLIB="$sealed/libMoltenVK.dylib" \
  cargo test --release --locked -p port-loader --test vulkan_e2e --target aarch64-apple-darwin -- \
    direct::external_whole_programs --exact --test-threads=1 --nocapture
dirs=("$root"/runs/port-vulkan-direct-*)
test "${#dirs[@]}" = 1
run=${dirs[0]}
app="$root/Sample.app"
mkdir "$root/Game"
cp "$run/vulkan_e2e.exe" "$root/Game/guest.exe"
PORT_SHADER_TARGET=macos-26.0 "$bin/port-factory" steam-convert \
  "$root/Game/guest.exe" --out "$app" --sign-identity - \
  --vulkan-capture "$run/captured-true" --vulkan-store "$run/compiled-true" \
  --moltenvk "$sealed/libMoltenVK.dylib" \
  --moltenvk-notices "$sealed/MoltenVK-notices.txt"
"$bin/port-factory" bundle-verify "$app" --full
exe=$(plutil -extract CFBundleExecutable raw -o - "$app/Contents/Info.plist")
launcher="$app/Contents/MacOS/$exe"
"$launcher" --verify-vulkan-package --json
```

Use a fresh home, match the reference Y convention and compare every
row of the five images. The guest also checks its compute results.
Inspect driver statistics in `play.log` to distinguish library loads,
source builds and pipeline creation.

```bash
mkdir -p "$root/home"/{drive,empty,logs}
env -i HOME="$root/home" CFFIXED_USER_HOME="$root/home" TMPDIR="$root/home/" \
  PATH="$root/home/empty" TRANSLATOR_HOME="$root/home/drive" \
  PORT_HEADLESS=1 PORT_CHILD_STDIO=1 PORT_CHILD_LOG_STDERR=1 \
  PORT_LOG_DIR="$root/home/logs" RUST_LOG=warn,vulkan=info \
  MTL_DEBUG_LAYER=1 MTL_SHADER_VALIDATION=1 MTL_SHADER_VALIDATION_REPORT_TO_STDERR=1 \
  MVK_CONFIG_SHADER_CONVERSION_FLIP_VERTEX_Y=1 MVK_CONFIG_LOG_LEVEL=3 \
  MVK_CONFIG_PERFORMANCE_TRACKING=1 MVK_CONFIG_ACTIVITY_PERFORMANCE_LOGGING_STYLE=2 \
  "$launcher" >"$root/play.log" 2>&1
grep DIRECT_PROGRAMS_PASS "$root/play.log"
grep '^PIXELS ' "$run/off-true-true/combined.log" >"$root/expected"
grep '^PIXELS ' "$root/play.log" >"$root/actual"
test "$(wc -l <"$root/expected")" -eq 160
cmp "$root/expected" "$root/actual"
codesign --verify --deep --strict "$app"
printf 'Retained results in %s\n' "$root"
```

## Check compute, presentation and resize in one Win64 guest

The [timeline test](../crates/port-loader/tests/vulkan/timeline.rs) embeds ten
unmodified [Khronos sample modules](https://github.com/KhronosGroup/Vulkan-Samples/tree/65d2ec562c5d34ab025e208b4588be102b9f86b7/shaders/timeline_semaphore)
in a project-owned x86-64 Windows executable. It checks their SHA-256 values
and runs `spirv-val` for Vulkan 1.3 on the originals and the driver's SPIR-V
dumps. Keep the inputs, guest and app archives private with the upstream
license and notices.

The [guest](../tests/guest-corpus/vulkan/timeline.h) runs both the GLSL
and Slang versions of three compute stages and one vertex/fragment pair.
It initializes a board, computes one generation with wraparound, then alternates
two storage images through four mutations. A decreasing push constant checks
that live cells keep their previous alpha. Every mutation feeds a draw into a
real headless swapchain. The Win32 resize replaces the 256 × 192 swapchain
with a 384 × 256 one and the board grows from 32 × 16 to 64 × 32. The same
pipelines run on both sizes.

Compute and draw use [separate submissions](https://docs.vulkan.org/refpages/latest/refpages/source/vkQueueSubmit2.html)
on one queue. The guest checks timeouts and completed timeline values across
2³², uses the upper bits of the [synchronization2 stage and access masks](https://docs.vulkan.org/refpages/latest/refpages/source/VkImageMemoryBarrier2.html)
and follows the [per-image presentation semaphore rule](https://docs.vulkan.org/guide/latest/swapchain_semaphore_reuse.html).
A fence protects host reuse. The [integer reference](../crates/port-loader/tests/vulkan/timeline/oracle.rs)
checks every channel of 30,720 intermediate texels and 1,179,648 swapchain
pixels per run. It also checks all 16 present records in order. Readback
precedes presentation, so this covers the rendered bytes up to that point.

Use the same absolute `bin` and `samples` paths as above, both matching
MoltenVK 1.4.0 drivers, an Apple GPU with tier-2 argument buffers, the
macOS 27 Metal tools, Zig and `spirv-val`. Run serially from the checkout.
The hardware tests fail on missing prerequisites when selected explicitly.

```bash
set -euo pipefail
root=$(mktemp -d)
export PORT_TEST_MOLTENVK=1 PORT_TEST_VULKAN_SAMPLES="$samples"
export PORT_TEST_SPIRV_VAL
PORT_TEST_SPIRV_VAL=$(command -v spirv-val)
export PORT_TEST_VULKAN_KIT="$bin" PORT_FACTORY_WORKSPACE="$PWD"
export PORT_VULKAN_DYLIB="$bin/moltenvk/capture/libMoltenVK.dylib"
export PORT_TEST_VULKAN_REPLAY_DYLIB="$bin/moltenvk/sealed/libMoltenVK.dylib"
export PORT_TEST_VULKAN_STORE_OUT="$root"
export MTL_DEBUG_LAYER=1 MTL_SHADER_VALIDATION=1
export MTL_SHADER_VALIDATION_REPORT_TO_STDERR=1
testcmd=(cargo test --locked -p port-loader --test vulkan_e2e --target aarch64-apple-darwin --)
"${testcmd[@]}" timeline::oracle --test-threads=1
"${testcmd[@]}" --exact timeline::compute_to_present_discrete --ignored --test-threads=1 --nocapture
"${testcmd[@]}" --exact timeline::compute_to_present_arguments --ignored --test-threads=1 --nocapture
"${testcmd[@]}" --exact timeline::package::signed_playback --ignored --test-threads=1 --nocapture
printf 'Retained captures, stores, logs and archived apps in %s\n' "$root"
```

Each descriptor configuration must reproduce the same bytes across all
successful modes, including a fresh rollback with the mode unset. The
sealed driver must reject a changed layout, changed Y convention, damaged
library and missing library before submitting any stage. The [signed test](../crates/port-loader/tests/vulkan/timeline/package.rs)
rebuilds each store, signs the app ad hoc, archives it with `ditto`, extracts
and renames it, verifies the bundle and runs it with conflicting driver and
store settings. The [per-process sandbox](../crates/port-loader/tests/vulkan/timeline/sandbox.rs)
denies network access, external compiler execution and writes to the store
or app. Signed playback also loses access to the kit, capture and builder
directory. macOS Metal services remain available.

The test checks these MoltenVK totals per process for both descriptor layouts.
Every row creates eight device pipelines. Device-only controls isolate
the command library included in the counts.

| Guest path | SPIR-V conversions | MSL source compiles | Binary library loads |
| --- | ---: | ---: | ---: |
| Passthrough, optimized SPIR-V or rollback | 10 | 11 | 0 |
| Required direct MSL or capture | 0 | 11 | 0 |
| Guest store with the ordinary metadata driver | 0 | 1 | 10 |
| Guest store with sealed command utilities, loose or signed | 0 | 0 | 11 |

On an M3 Ultra running macOS 27.3, both layouts produced the same 4,841,920
bytes with RGBA8 boards and a BGRA8 swapchain. The stream, including frame
headers, had SHA-256
`e47bef161b3fbc8657d46d3de213655686891acf3a0554169b9372af43117f80`.
The optimized driver inputs differed in just two modules. GLSL initialization
and update each replaced one repeated function-local `OpLoad` with an
`OpCopyObject` of the earlier value. The other eight modules arrived unchanged.

The [Win32 bridge](../crates/win32-rt/src/misc/vulkan_1.rs) supplies the guest
entry points and maps the window surface. MoltenVK handles Vulkan commands,
resources, synchronization and presentation in every row. Passthrough and
optimized SPIR-V use its SPIRV-Cross translation.
The [direct compiler](../crates/dxil-metal/src/vulkan_shader/direct.rs)
uses the project optimizer, Naga and the project's Metal interface code.
[Offline preparation](../crates/dxil-metal/src/vulkan_store/build.rs) compiles
the emitted MSL with Apple's `metal` and `metallib` tools. Sealed playback
retains the original guest SPIR-V and loads ten guest libraries plus one
command library. The [sealed driver](../tools/moltenvk/sealed/README.md)
still contains SPIRV-Cross code and supports reflection.

For loose playback set `PORT_VULKAN_SHADER_MODE=cache-only` and
`PORT_VULKAN_SHADER_STORE` as well as `PORT_SHADER_BACKEND=cache-only`.
The shared backend setting disables a separate Direct3D half-precision
startup probe, whose source compile sits outside the driver totals. Used
alone, that setting leaves Vulkan passthrough active. A packaged launch
selects its own store and driver. The tests check that both loose and signed
playback report the disabled probe.

In separate loose runs the [Metal test observer](../tools/moltenvk/sealed/tests/observe.mm)
counted 12 public source calls during capture, including the startup probe.
It counted one with the ordinary store driver and zero with the sealed driver.
All eleven sealed binary loads matched the expected library sizes. The signed
test uses the packaged binaries, driver counts and verified store links. It
keeps the observer outside the app.

Zig 0.16.0 also links a `KERNEL32.dll!__C_specific_handler` import into this
guest. The static `--no-run` audit reported this unresolved symbol. The live
runs completed without calling its trap thunk. These checks cover the
specified guest and layouts on macOS. They establish no game or speed result.

## What the signed tests measured

On an M3 Ultra running macOS 27.3, the relocated ad hoc signed apps reported
the following MoltenVK totals per device. Each row used the original Win64
test executable. All rows had zero SPIR-V conversions and zero MSL reads
from a pipeline cache. Every successful group matched the verified store.

| Driver and guest | Store target | Linked groups | MSL source compiles | Library loads | Device pipeline builds |
| --- | --- | ---: | ---: | ---: | ---: |
| Stock 1.4.0, compute | macOS 27 | 4 | 1 | 4 | 4 |
| Metadata v1, compute and graphics | macOS 27 | 6 | 1 | 10 | 6 |
| Offline utilities, compute and graphics | macOS 26 | 6 | 0 | 11 | 6 |
| Offline utilities with tier-2 argument buffers, compute and graphics | macOS 27 | 6 | 0 | 11 | 6 |

The one ordinary source compile occurred during device startup. Separate
device-only measurements and ordered guest logs located it before any guest
shader. The offline driver instead loaded one command library at startup.
Graphics prepared two extra stages in the intentional rejected batch. Neither
pipeline in that batch linked. Live direct capture measured five source
compiles for compute and eleven with graphics. Ordinary passthrough also
reported two and four SPIR-V conversions respectively. These controls show
that the counters observed conversion when it occurred.

All four dispatches matched the expected words. The two frame hashes on this
machine were `0cb7f4c2e8f2b575` and `f7aaa5dccccc0b25`. The guest also
checked individual pixel values. User caches began empty for cold launches.
System graphics services and their internal caches remained available.
These measurements establish the authored paths on this device. Exercise
your own content and deployment separately.

The Vulkan-only tests and all Vulkan preflights use both Metal API and GPU
validation. Direct3D archive preparation has a separate instrumentation
constraint on this OS. With GPU validation enabled, the same signed combined
app produced a thin device image during preparation. The archive reader
rejected it. Instrumented strict replay also reported an archive miss against
a previously usable archive. Explicit prewarm now returns an error if it
cannot write a usable archive file. Still run strict verification to check
that Metal can reopen every requested pipeline. The combined test keeps API validation
on for cold launch, archive preparation and strict verification, then runs
the Vulkan guest with both layers using that prepared cache. This test choice
does not change application policy. Strict verification found the one
Direct3D pipeline in the archive and all three shader requests in the cache,
with zero new compiles. The subsequent Vulkan launch completed all four
dispatches again.
