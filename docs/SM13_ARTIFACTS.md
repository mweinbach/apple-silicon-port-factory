# Offline Direct3D 8 and 9 shaders

> **Blood `0.0.25` note:** Active SM 1–3 artifact support lives in `blood/packages/native-sm13/`, `shader-cache/`, and `port-factory/`. Historical `cargo` test commands below refer to the archived `legacy-rust` branch; run sequential `blood --db <isolated> test packages/native-sm13` from `blood/`.

The native SM1–3 path can record shader creation and draw state, build target
Metal libraries on a Mac, then draw from those libraries on a player with the
compiler disabled. The same [language, resource and render-state limits](SM13.md)
apply to live and precompiled draws. Live translation remains opt-in.

## Capture

Use a fresh directory and exercise the programs and layouts the player needs.
Set `GUEST` to a supported Windows executable. These commands run from the
repository root on an Apple Silicon Mac.

```sh
export CARGO_BUILD_JOBS=2 CARGO_TARGET_DIR="$PWD/target"
cargo build --target aarch64-apple-darwin -p port-loader --bin port-runner \
  -p port-factory --bin port-factory
bin="$CARGO_TARGET_DIR/aarch64-apple-darwin/debug"
work=$(mktemp -d)
export PORT_SHADER_CACHE_FALLBACK=0
PORT_SHADER_COMPILER=native \
PORT_SHADER_CACHE="$work/live" PORT_PSO_CACHE="$work/live-device" \
PORT_SHADER_MANIFEST="$work/live/manifest" \
PORT_PSO_MANIFEST="$work/live/pso/pso_manifest" \
  "$bin/port-runner" --pe "$GUEST"
```

* Successful stage creation records the original tokens, stage and optimization
  choice. This includes handles the guest never binds. The standalone manifest
  stores typed v2 requests in `manifest/records.aw2m` and non-DXBC inputs in
  `manifest/inputs/`. Existing v1 records keep their layout. Use
  `Manifest::input` to read the bytes for either kind.
* A draw that obtains a pipeline records both original stages and the exact
  static layout in `pso/pso_manifest/records.p2m` and its `blobs/` directory.
  Recipe kind 9 carries no root signature. It includes each fetched register,
  stream, offset, format and stride, both optimization choices, target format,
  color mask and blend state. Draw arguments, buffer contents, uniforms,
  textures and scissor remain dynamic.

Stop recording before export. Check the capture log for write failures. A
successful run only covers the shader requests and layouts that were recorded.

## Build libraries without a destination GPU

Install Xcode's Metal tools and the requested SDK. Each target needs a separate
output directory. For example, build the macOS payload and save its namespace.

```sh
pack="$work/macos"
PORT_SHADER_TARGET=macos-27.0 "$bin/port-factory" pso-prewarm \
  --sm13-libraries-only \
  --pso-manifest "$work/live/pso/pso_manifest" \
  --shader-manifest "$work/live/manifest" \
  --export-bundle "$pack" --json > "$work/export.json"
ns=$(plutil -extract data.namespace raw "$work/export.json")
```

For iPhoneOS or the simulator, repeat with `PORT_SHADER_TARGET=ios-26.0` or
`ios-simulator-26.0` and fresh paths. The exporter selects the native compiler.
It rejects mixed input kinds, damaged captures and nonempty destinations. It
checks every saved library against the request, compiler profile and deployment
before publishing the directory. JSON reports unique recipes, standalone
requests and libraries. Both `sealed` and `device_verified` are false.

Supply either manifest or both. Repeat `--pso-manifest` to combine captures.
A pair contains both stage inputs and can rebuild without `records.aw2m`. A
guest that also creates unused shaders needs their standalone records. A stage
alone cannot authorize a new draw layout.

## Package the capture

Use the [package workflow](PORTABLE_SHADER_COMPILERS.md) to build an app.
Pass the original capture directories to `steam-convert --precompiled-shaders`
or `ios-bundle`. These builders add runtime utilities and a checked inventory.
For example, the iOS builder can take only the neutral draw recipes when they
cover every stage the guest creates. Put the guest and its runtime files in a
dedicated input directory and write the app outside it.

```sh
unset PORT_SHADER_TARGET
PORT_SHADER_COMPILER=native "$bin/port-factory" ios-bundle "$GUEST" \
  --target device --deployment-target 26.0 \
  --pso-manifest "$work/live/pso/pso_manifest" --out "$work/Draw.app"
"$bin/port-factory" ios-verify "$work/Draw.app" --json
```

Add `--shader-manifest "$work/live/manifest"` for unattached stages. Use
`--target sim` and a different output directory for Simulator. The isolated
iOS build and readback passes check the requested destination against the
persisted library on the Mac. Only those passes can inspect foreign standalone
stages during prewarm. A draw or device recipe always requires a library that
can run on the current platform. An iOS inventory check gives no evidence of
frame output on a phone.

## Prepare and verify a raw macOS directory

Keep device archives under a separate writable path. Use the namespace from
the export and start new player processes. Set `PORT_SHADER_MANIFEST=0` for a
capture with only pairs. Leave `PORT_SHADER_TARGET` unset on the player unless
pinning the exact deployment used at export.

```sh
export PORT_SHADER_BACKEND=cache-only PORT_SHADER_FINGERPRINT="$ns"
export PORT_SHADER_CACHE="$pack" PORT_SHADER_CACHE_FALLBACK=0
export PORT_SHADER_MANIFEST="$pack/manifest"
export PORT_PSO_MANIFEST="$pack/pso/pso_manifest"
export PORT_PSO_CACHE="$work/player-device"
export MTL_DEBUG_LAYER=1 MTL_SHADER_VALIDATION=0
"$bin/port-runner" --prewarm-shaders --verify-pso-cache --prewarm-jobs 1 --json
"$bin/port-runner" --verify-pso-cache --prewarm-jobs 1 --json
"$bin/port-runner" --pe "$GUEST"
```

On first use Metal can specialize a PSO from the saved libraries for this
device and OS. Only the destination keeps `.mtl4a` files. Strict archive
verification requires actual archive hits and zero compiles. A prior live
pipeline for the same logical recipe cannot satisfy that check. An activated
package fixes its own namespace, stage root and recipe set. A raw directory
run exercises cache-only lookup separately from package activation and signing.

Use Metal API validation for archive checks. On the M3 Ultra with macOS 27.3,
enabling GPU shader validation produced a thin Mach-O image. The archive reader
requires a universal Metal container and correctly reported misses in that
run. The focused GPU test enables shader validation for the separate cold draw.

## Interfaces and failure boundaries

* `ManifestWriter::record_sm13(bytes, stage, optimize)` appends a typed request.
  Use `ShaderStage::Vertex` for a vertex shader and `ShaderStage::Fragment`
  for a pixel shader. `Manifest::load_strict` checks capture framing.
  `ManifestEntry::compile_portable` dispatches from the stored kind and
  original bytes, so these requests never enter DXBC reflection.
* `native_sm13::compile_offline(bytes, optimize, tools)`,
  `ShaderPipeline::compile_sm13(bytes, expected, optimize)` and the compiler
  helper (opcode 4) share the key returned by `native_sm13::artifact_key`.
  The value from
  `native::native_namespace(tools)` identifies the compiler and Metal tools.
  The request adds the exact original token hash, stage and optimization
  choice. `native_sm13::read_artifact` verifies one
  installed entry directly. `ShaderPipeline::load_sm13` forces a checked load.
* The existing `.aw2s` envelope stores the metallib, reflection and
  `NativeBindings::Sm13` (tag 13). The metadata contains the binding layout,
  linkage, original identity, optimization results and build evidence. It
  contains no generated MSL. Loading checks the envelope, stage identity,
  metadata, library digest and deployment. The renderer also checks the
  running platform and minimum OS before opening the library.
* `port_factory::pso_prewarm::sm13::export(pso, standalone, dst)` implements
  `--sm13-libraries-only`. It opens an isolated `ShaderPipeline::for_native_export`
  and returns the exact namespace and counts. It leaves signing, runtime
  utilities and inventory publication to the package builder.
* `PsoRecipe::Sm13 { state }` uses `Sm13Recipe::prepare` for generation or
  replay, `read` for checking an export in isolation and `load` for read-only
  coverage checks. Both stages must agree on the compiler profile and link
  against the recorded fetch layout. The device key also identifies the exact
  libraries. The synchronous D3D8/9 encoder binds the same CPU snapshots on
  live and precompiled paths. `sm13_metal::link_prepared`
  validates caller-supplied stages and builds the matching device descriptor
  for offline coverage checks.
* A missing or invalid stage fails creation. An unrecorded combination or
  layout fails the draw before readback. Cache-only failures never launch a
  converter, compile source or repair a damaged stage. A strict archive miss
  also forbids local PSO creation. Regenerate missing content from a complete
  capture on the build host.

## Focused checks

Run in a clean development shell with Xcode and its Metal tools. The GPU test
requires a Metal 4 Mac compatible with the macOS 27.0 payload.

```sh
export CARGO_BUILD_JOBS=2 CARGO_TARGET_DIR="$PWD/target" MTL_DEBUG_LAYER=1
host=aarch64-apple-darwin
cargo test -p dxil-metal --lib --target "$host" -- native_sm13 manifest:: --test-threads=1
cargo test -p dxil-metal --test sm13_artifacts --target "$host" -- --ignored --test-threads=1
cargo test -p port-factory --lib --target "$host" -- pso_prewarm::sm13 --include-ignored --test-threads=1
cargo test -p d3d12-metal --test gpu_sm13_pack --target "$host" -- --ignored --nocapture --test-threads=1
PORT_SHADER_COMPILER=native PORT_SHADER_TARGET=macos-27.0 \
  cargo test -p port-loader --test sm13_precompiled --target "$host" -- --ignored --nocapture --test-threads=1
for target in aarch64-apple-ios aarch64-apple-ios-sim
do
  IPHONEOS_DEPLOYMENT_TARGET=26.0 cargo check -p port-loader --lib --no-default-features --target "$target"
done
```

The GPU test compares every pixel against a CPU expectation and the live
readback in fresh processes. It covers cold draws, device preparation, archive
hits, unused stages and failures for damaged, missing, incompatible or
unrecorded inputs. Cross-compilation checks the selected SDK and payload.
Device execution requires a separate hardware run.

The signed test needs Zig and macOS code signing tools. It builds the
self-checking D3D8 and D3D9 guests, records their draws and signs a temporary
app containing the runner, runtime utilities and a pair-only inventory. It
draws with an empty home, then prepares and verifies the archive in another
home. It checks guest pixels again, verifies the signature and tests rejection
of a damaged stage and a missing index. A timeout or signal fails the test,
including the negative controls. This exercises executable-relative activation.
The general package tests cover the generated launcher.

To include external FXC inputs, set `PORT_SM13_SDL_SOURCE` and
`PORT_SM13_ANGLE_DIR` as described in the [guest instructions](SM13.md#independent-fxc-inputs).
Run the following command twice. First use the capture environment above
in place of the `port-runner --pe` command. Export the resulting capture.
Then use the raw player environment above with the exported namespace.

```sh
PORT_SHADER_COMPILER=native MTL_SHADER_VALIDATION=1 \
  cargo test -p port-loader --test sm13_e2e --target aarch64-apple-darwin -- \
  native_d3d8 native_d3d9 external_angle_blits external_sdl2_yuv \
  --ignored --nocapture --test-threads=1
```

The external test harness compiles separate reference libraries on the host.
The cache-only setting applies to the guests. The signed test separately
blocks compiler tools on the player path.

### Guest results

On an M3 Ultra with macOS 27.3, the D3D8 and D3D9 test guests, ANGLE blits
and SDL YUV conversions recorded 19 pairs and 26 distinct stages. All four
guests passed their pixel checks live, from raw cache directories and from
ad hoc signed runner fixtures. Each run reported zero stub hits. The player
left the portable files unchanged and never invoked the blocked tools.

| Inputs, tested both raw and signed | Archive hits | Standalone hits | Compiles during verification |
| --- | ---: | ---: | ---: |
| Pairs and standalone stages | 19/19 | 26/26 | 0 |
| Pairs alone | 19/19 | No requests | 0 |

Each fresh verification loaded one device archive after preparation.
The exported macOS, iPhoneOS and Simulator libraries all had the requested
deployment headers. The 11 external FXC stages and the authored YUV vertex
stage also round-tripped through the artifact reader with optimization both
enabled and disabled on all three targets.

For each mobile target, `ios-bundle` built an arm64 app with both manifests
and another with only the recipes. All four apps passed `ios-verify` and
`codesign --verify --deep --strict`. Each contained one static guest module,
19 recipes, 26 libraries matching the CLI export byte for byte, and zero host
archives. Import rejected the wrong platform, a different deployment minimum,
a damaged stage and a missing stage.

These checks cover this capture on the Mac and cross-built app contents.
They do not establish iOS or Simulator execution, commercial game coverage
or a performance improvement.
