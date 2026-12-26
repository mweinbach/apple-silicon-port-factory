# Sealed MoltenVK playback on Apple silicon

Use this optional driver with an offline Vulkan shader store. It loads the
application's compiled libraries and one embedded library of MoltenVK commands.
It has no Metal source compilation path. Metal still specializes functions and
creates pipelines on the destination device.

The usual driver selection and the metadata-only build stay unchanged. Use an
ordinary metadata driver for capture. Pass the sealed dylib to the existing
`PORT_VULKAN_DYLIB` selector for playback, with `PORT_VULKAN_SHADER_MODE=cache-only`,
`PORT_VULKAN_SHADER_STORE` pointing at the built store, `PORT_SHADER_BACKEND=cache-only`
and `PORT_SHADER_CACHE_FALLBACK=0`. Match the capture's argument-buffer and
orientation policies. The two cache-only settings cover different consumers.
The Vulkan bridge selects compiled stages and the general shader backend also
keeps the runner's startup probe from compiling MSL.

## Build

Run from the repository root on an arm64 Mac with Xcode, its Metal toolchain,
Git and Python 3.8 or newer. Choose fresh directories. The first build downloads
the pinned sources. Subsequent builds can reuse the checked archives offline.

```sh
tools=crates/dxil-metal/tools/moltenvk
work="$PWD/out/mvk-proof"
"$tools/build.sh" "$work/reference"
"$tools/build.sh" --sealed --archives "$work/reference/downloads" "$work/sealed"
python3 "$tools/sealed/check.py" "$work/sealed" --reference "$work/reference/libMoltenVK.dylib"
```

`--sealed` applies [the separate patch](../sealed-v1.patch) after
[`metadata-v1.patch`](../metadata-v1.patch) and
[`swapchain-race-v1.patch`](../swapchain-race-v1.patch) to the byte-pinned MoltenVK 1.4.0
tree. The build records source and dependency hashes, SDK, Metal and Xcode
versions, flags, entry names and the library hash in `utilities/manifest.json`.
Its digest gives this driver a distinct MoltenVK pipeline cache UUID. To check
reproducibility on the same toolchain, rebuild in another directory and compare
the manifest, `utilities/commands.metallib` and `libMoltenVK.dylib` with `cmp`.
The build also writes `SHA256SUMS` for the signed driver. From the same
checkout, run `python3 "$tools/notices.py" "$work/sealed"` to collect
`MoltenVK-notices.txt`. It records the driver digest before any app signing,
the changes, source archive hashes and attribution from the pinned inputs.
Review it when preparing a distribution.

The only driver payload is `libMoltenVK.dylib`. It is ad hoc signed for local
use. Sign it with the containing application's identity when distributing.
Keep the application store and applicable notices alongside it. Identify this
as a modified build. The extracted source tree contains the
[upstream license](https://github.com/KhronosGroup/MoltenVK/blob/v1.4.0/LICENSE),
the command and watermark attribution headers, and dependency licenses under
`src/External`, including SPIRV-Headers under SPIRV-Tools. The build directory,
compiler, test observer and separate command library are unnecessary at playback.
No system driver is installed.

## Contract

* The dylib targets arm64 macOS 26.0. Its command AIR targets
  `air64-apple-macos26.0` with `-std=metal4.0 -O2 -fmetal-math-mode=fast
  -fmetal-math-fp32-functions=fast`. These are **command** options. Each guest
  stage has its own offline compilation contract.
* At device creation the driver checks for an Apple GPU, native texture
  swizzling, MoltenVK's default 1D-as-2D representation, and matching
  [effective command options](https://github.com/KhronosGroup/MoltenVK/blob/v1.4.0/MoltenVK/MoltenVK/GPUObjects/MVKDevice.mm)
  including MSL 4.0, both fast math settings, default optimization, no
  invariance request and no macros. A mismatch, a failed library load or a
  missing entry returns `VK_ERROR_INITIALIZATION_FAILED`. Native 1D, other
  language or math profiles, Intel and mobile targets are outside this build.
* The host symbol `uint32_t portSealedUtilitiesMVK1(void)` returns 1. The
  existing `portSetShaderMetadataMVK1` ABI is unchanged. Original SPIR-V handles
  and reflection remain available. A pipeline must supply direct compiled
  modules. The driver preserves binary byte lengths, including non-word lengths,
  and the existing workgroup-size and metadata paths. It rejects direct source
  modules and requests for live SPIR-V translation. The pinned pipeline cache
  serializes compressed source, so this build starts that cache empty even if
  supplied initial data. It never falls back to compiling a missing stage.

## Command coverage

The [offline emitter](emit.mm) runs the pinned
[command factory's source builders](https://github.com/KhronosGroup/MoltenVK/blob/v1.4.0/MoltenVK/MoltenVK/Commands/MVKCommandResourceFactory.mm)
in a build-only executable. This preserves the actual expanded static command
source, including the shared DXT code. The upstream watermark normally uses
the OS compiler defaults. This build compiles that same source with the
explicit 4.0 command options so the library targets macOS 26 even on a newer
build host. The build uses
[Apple's offline library tools](https://developer.apple.com/documentation/metal/building-a-shader-library-by-precompiling-source-files)
and embeds one library in the signed image. Device startup loads it through
`newLibraryWithData:error:` and checks the names through `MTLLibrary.functionNames`.

| Entries | Construction |
| ---: | --- |
| 28 | The original static 26 kernels and two blit vertices |
| 2 | The optional watermark vertex and fragment |
| 32 | Color blits for 2D, 2D array with either layer policy, and 3D. Each shape has six nearest types and two filterable floating-point linear types |
| 9 | Nearest depth, stencil and combined blits, each for 2D and both 2D array policies |
| 2 | The original single and layered clear vertices |
| 1 | A clear fragment with eight independent format constants |

The blit key uses the upstream texture view, aspect, filter, layer use and
format classification. MoltenVK maps cubes to 2D array views. A stencil-only
entry ignores the unused color type. Each blit has its own MSL namespace.
Clear specialization uses [Metal function constants](https://developer.apple.com/documentation/metal/using-function-specialization-to-build-pipeline-variants).
For each attachment the constant enables exactly the original typed conversion
from its clear uniform, or disables both the read and the output. This represents
all eight-slot combinations without enumerating millions of libraries or
writing inactive attachments. A failed generated lookup, specialization or
blit/clear pipeline creation marks the command buffer and device lost.
Synchronous submission reports the failure at submit. With asynchronous
encoding it can surface at a subsequent wait.

## Hardware verification

Use Zig, a physical Apple GPU, an unhardened local test runner and the macOS
test sandbox utility. The checks require the API and GPU validators. They fail
if the observers, positive controls or expected diagnostics are absent. Use a
fresh ignored output directory for each run.

```sh
export CARGO_BUILD_JOBS=2 CARGO_TARGET_DIR="$PWD/target"
export MTL_DEBUG_LAYER=1 MTL_SHADER_VALIDATION=1 MTL_SHADER_VALIDATION_REPORT_TO_STDERR=1
target=aarch64-apple-darwin
bin="$CARGO_TARGET_DIR/$target/debug"
cargo build --locked -p port-loader --bin port-runner --target "$target"
python3 "$tools/sealed/verify.py" "$work/reference" "$work/sealed" "$bin/port-runner" "$work/commands"
```

For full application playback, use the portable store and Windows tests from
the integrated tree. Supply an unmodified 1.4.0 dylib for their independent
stock control. The following uses the authored test PE retained by that suite.
For tier-2 descriptors the bridge must pass the actual argument-buffer mode
even for an empty pipeline layout. Earlier bridges cleared that field and
the driver correctly rejects the mismatch during capture.
Run these commands in the same shell with `stock` set to the absolute path
of the unmodified dylib.

```sh
cargo build --locked -p dxil-metal --bin vulkan-store --target "$target"
export PORT_TEST_MOLTENVK=1 PORT_TEST_VULKAN_STOCK_DYLIB="$stock"
export PORT_VULKAN_DYLIB="$work/reference/libMoltenVK.dylib"
export PORT_TEST_VULKAN_REPLAY_DYLIB="$work/sealed/libMoltenVK.dylib"
export PORT_TEST_VULKAN_STORE_OUT="$work/guests"
cargo test --locked -p port-loader --test vulkan_e2e --target "$target" -- \
  store::metadata_graphics store::metadata_volume --ignored --test-threads=1 --nocapture
python3 "$tools/sealed/verify.py" "$work/reference" "$work/sealed" "$bin/port-runner" "$work/full" \
  --graphics "$work"/guests/vk-store-graphics-*/guest/vulkan_e2e.exe --faults
python3 "$tools/sealed/verify.py" "$work/reference" "$work/sealed" "$bin/port-runner" "$work/arguments" \
  --graphics "$work"/guests/vk-store-graphics-*/guest/vulkan_e2e.exe --argument-buffers
```

* `check.py` verifies the signature, embedded bytes, source constructors and
  linked arm64 Objective-C sends. Metal protocol descriptions alone include
  unused selectors. The ordinary driver supplies positive controls for both
  source sends. A toolchain that no longer exposes these sends needs review.
* `verify.py` also observes both public source methods and binary library loads
  on the test process's default Metal device class, forwarding calls unchanged.
  It compares the ordinary driver's synchronous source digests with the
  emitted static and watermark text and with all four clear vertex and 18
  blit requests in the command fixture after removing the namespace wrapper.
  It checks MoltenVK's lifetime counters independently. Each sealed test uses
  a fresh home, empty search path and isolated caches. A per-process sandbox
  permits execution only of the launcher and the test executable, and denies
  reads of compiler tools and converter libraries by name. It tests the
  execution and read denials separately. For normal playback it copies only
  the signed dylib, hides both build trees and denies writes to the store.
  OS Metal services remain available.
* The link test creates pipelines for all 74 entries. Sixteen clear cases
  exercise every type in every slot, holes and no color outputs with both
  vertices. This is representative specialization coverage. The separate
  native and Windows Vulkan tests check actual bytes for mixed sparse clears,
  depth-only clears, mirrored color and depth blits, linear half filtering,
  and nonuniform buffer fills with guards. The mirrored nearest samples avoid
  [implementation-dependent rounding at texel boundaries](https://docs.vulkan.org/refpages/latest/refpages/source/vkCmdBlitImage.html).
  The linear check uses dyadic weights and exactly representable results on
  the tested GPU. These checks make no claim about unspecified values or
  untested filters, formats and devices. The 3D and stencil blits get pipeline
  link checks only. The pinned format table classifies the fixture's
  `R16_SFLOAT` as a float shader input. Its half storage readback therefore
  exercises the float entry. The separate half entry gets a link check.
* `--graphics` captures, builds, reproduces and verifies every application
  group against the replay log. It checks compute buffers and both frame
  hashes across resize, replays with and without the watermark, and rejects
  an empty store and raw SPIR-V pipeline submission. The ordinary capture
  enables the watermark as a positive control. Guest readbacks precede the
  presentation overlay. By default the test uses discrete bindings.
  `--argument-buffers` repeats the application checks with tier-2 descriptors
  and a separate capture and store.
* `--faults` builds two additional disposable drivers from source. One omits
  the watermark object at offline link while keeping the required inventory.
  Device creation must fail. The other requests a nonexistent blit entry.
  Submit and wait controls must report `VK_ERROR_DEVICE_LOST`. Both still
  prohibit Metal source compilation.

## Measured scope

On an M3 Ultra with macOS 27.3, Xcode 27.3 (27C5035i) and Apple Metal
32023.925, two fresh builds in different directories produced identical
manifests, command libraries and ad hoc signed drivers with the same inputs.
The 350,520-byte command library had SHA-256
`a19b958ef7c16721ec5f4d7a1517ccbcd671f1531b319c5c27efa36423643a87`.
Use the manifest to distinguish builds with different metadata patches or
toolchains.

The counts below are per fresh process with both validators enabled. The
startup and command tests use discrete bindings. Graphics and compute replay
gave the same counts with discrete bindings and tier-2 argument buffers,
each using its own capture. The two additional synchronous watermark
pipelines, one per swapchain, are outside MoltenVK's pipeline timer.

| Workload | Driver MSL compiles | Library loads | Function specializations | Timed pipeline builds | Additional watermark builds |
| --- | ---: | ---: | ---: | ---: | ---: |
| Ordinary device startup | 1 | 0 | 0 | 0 | 0 |
| Sealed device startup | 0 | 1 | 0 | 0 | 0 |
| Ordinary command readback | 27 | 0 | 0 | 24 | 0 |
| Sealed command readback | 0 | 1 | 4 | 24 | 0 |
| Sealed graphics and compute replay | 0 | 11 | 0 | 6 | 0 |
| Same replay with watermark | 0 | 11 | 0 | 6 | 2 |

Each command run checked 2,352 texels, two 1,027-word fills and both guard
words around each fill. Each graphics replay verified six groups and four
192-word compute results. Both frame hashes matched the live capture before
resize (`0cb7f4c2e8f2b575`) and after (`f7aaa5dccccc0b25`).
The 11 loads break down into one
startup library, two guest libraries in a deliberately rejected batch, and
eight linked stage occurrences. The guest loads include odd-length libraries.
Every sealed run observed zero public Metal source calls. The live capture
control saw 14 calls. MoltenVK timed 11 of them. The runner probe and both
watermarks accounted for the other three.

This measures driver source compilation and API work. Metal can still lower
IR, validate, specialize, link and cache device code. The results cover these
fixtures on Apple silicon. They do not establish game coverage, exhaustive
clear combinations, hardware cache misses or cross-device performance.
