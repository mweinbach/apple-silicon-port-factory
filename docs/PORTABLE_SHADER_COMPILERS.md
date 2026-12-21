# Packaging captured shaders for cache-only playback

A release is specific to a game manifest, compiler namespace, GPU family and
Apple platform. It covers the requests and pipeline recipes that passed
replay. An uncaptured request can still miss. Keep the original captures and
the previous signed app so a failed rollout can be rebuilt or rolled back.

## Build a macOS app

Use a build Mac with Xcode's Metal tools and Metal 4. Set `GAME` to the
source executable or a self-contained source app. Set `REQUESTS` to the
directory containing `records.aw2m` and `RECIPES` to the directory containing
`records.p2m`. Use a new destination for each build. A sealed source app has
the recipes under `Contents/Resources/ShaderCache/pso/pso_manifest`. A v2 app
also keeps its standalone requests in `ShaderCache/manifest` when present.
Rebaking a v2 app preserves its `game.toml` and reuses those captures unless
overridden. A historical v1 index contains a request count and the persisted
libraries. For a nonzero count supply the original recording explicitly.
Check it against the build records because the current per-game capture can
have changed since signing.

For a self-contained **recipe-only** native or mixed capture, pass
`--pso-manifest "$RECIPES"` without `--shader-manifest`. The builder records
zero standalone requests and replays the complete recipes. An explicitly
supplied empty, well-formed request capture also works. The builder ignores
unrelated host request manifests in this mode. Include `--shader-manifest`
when the game creates unattached stages. macOS requires at least one pipeline
recipe. MSC retains historical per-game request discovery. An explicitly
empty capture selects just the recipes there too.

| `PORT_SHADER_COMPILER` | Build inputs | Signed inventory |
| --- | --- | --- |
| `msc` (opt-in) | Metal Shader Converter, plus DXILConv for legacy reflection | v1, one `ir…` namespace |
| `native` (default) | Supported original requests and Xcode tools. Unsupported stages fail the build | v2, one `pf2-native-<32 lowercase hex>` namespace |
| `prefer-native` | Native tools and MSC, plus DXILConv for legacy reflection | v2, one `pf2-mixed-<32 lowercase hex>` namespace |

`PORT_SHADER_BACKEND` selects how to execute a compiler. The release builder
pins the build backend, then uses cache-only execution in a fresh process.
For mixed builds the optional `PORT_SHADER_SELECTION` goes to the build
compiler. Use the selection input for the matching capture and compiler
revision. The compiler owns recipe routing and namespace derivation. No
selection file, SDK or converter is needed to reopen the signed namespace.
The loose development app still bundles the MSC tools. Use
`--precompiled-shaders` for a strict or mixed release.

For explicit selection, use the build compiler's `port-shader-selection-v1`
file. Its second line is `compiler <unselected mixed namespace>`, followed
by one `native <32 lowercase hex recipe key>` line per approval. Get that
namespace from the matching build with selection unset
(`dxil_metal::native::compiler_fingerprint(CompilerPolicy::PreferNative)`).
The example's `--list` columns are the exact capture key, recipe kind and
renderer group key. Keep the first for auditing every recorded pipeline.
For approvals, pass either key to `--emit`. It writes the primary key from
`PsoRecipe::renderer_key()`. Graphics and mesh variants that share linked
stages also share one decision. Review every row with that group key,
including any indirect command buffer variants, and approve the group
once. A dash means that the recipe has no Direct3D selection.

A list without approvals keeps selectable Direct3D recipes on MSC.
Omitting the file enables exploratory routing. SM1–3 and OpenGL have their
own typed producers. Build the selection and the app with the same sources,
SDK, target and converter binaries.

```sh
export CARGO_TARGET_DIR="$PWD/target" CARGO_BUILD_JOBS=4
export MTL_DEBUG_LAYER=1 PORT_PREWARM_SHADER_THREADS=1 PORT_SHADERD_WORKERS=1
mkdir -p "$OUT"
cargo runner-build
cargo build --target aarch64-apple-darwin -p port-factory --bin port-factory
factory="$CARGO_TARGET_DIR/aarch64-apple-darwin/debug/port-factory"
export PORT_RUNNER="$CARGO_TARGET_DIR/aarch64-apple-darwin/debug/port-runner"

# Optional explicit selection. Set REVIEWED_ID to a reviewed Direct3D recipe
# from the list. Supply more IDs as separate arguments, or none for MSC routes.
unset PORT_SHADER_SELECTION
export PORT_SHADER_TARGET=macos-27.0
cargo build --target aarch64-apple-darwin -p port-factory --example portable_selection
select_tool="$CARGO_TARGET_DIR/aarch64-apple-darwin/debug/examples/portable_selection"
"$select_tool" "$RECIPES" --list
"$select_tool" "$RECIPES" --emit "$REVIEWED_ID" > "$OUT/selection" || exit 1
export PORT_SHADER_SELECTION="$OUT/selection"

# For a full capture, use both input directories and the original app or PE.
PORT_SHADER_COMPILER=prefer-native PORT_SHADER_TARGET=macos-27.0 \
  "$factory" steam-convert "$GAME" --format app --out "$OUT/Mixed.app" \
  --precompiled-shaders --shader-manifest "$REQUESTS" --pso-manifest "$RECIPES"

env -u PORT_SHADER_SELECTION PORT_SHADER_COMPILER=native PORT_SHADER_TARGET=macos-27.0 \
  "$factory" steam-convert "$GAME" --format app --out "$OUT/Native.app" \
  --precompiled-shaders --shader-manifest "$REQUESTS" --pso-manifest "$RECIPES"
```

A successful mixed build can contain any proportion of accepted producers.
Read the verified counts before claiming native coverage. A strict build can
fail on the same capture. Preserve the failing key and diagnostic, extend the
compiler or choose a supported policy, and rebuild from the original inputs.

The default macOS payload contains portable Metal libraries, runtime kernels
and replayable recipes. The destination prepares device pipelines in its own
writable GPU and OS cache. To additionally compile explicit archive slices,
append `--native-pipelines host` or `--native-pipelines family` and use another
output path. Those options select archive targets independently of shader
translation. The builder checks the signed app with an empty home and requires
archive hits without device builds for an archive package. Test every intended
destination separately. Never copy a build Mac's writable `*.mtl4a` files.

## Verify the result

Run without build overrides in the player environment. The signed launcher
pins its namespace and compiler. A conflicting explicit compiler is an error.
The standalone script starts from a temporary home unless `--prepare` is
requested. For a portable package it prewarms the device first and verifies
the prepared set in a fresh process. With bundled archives it starts directly
with strict verification. `--test-rebuild` also exercises preparation.

```sh
unset PORT_SHADER_COMPILER PORT_SHADER_TARGET PORT_SHADER_SELECTION
app="$OUT/Mixed.app"
PORT_BUNDLE_VERIFY_THREADS=2 "$factory" bundle-verify "$app" --full
sh scripts/check_precompiled_app.sh "$app"

# Prepare the destination account's cache and check it in a fresh process.
sh scripts/check_precompiled_app.sh "$app" --prepare

# Reopen the same cache without first building or repairing pipelines.
sh scripts/check_precompiled_app.sh "$app" --verify-only

# Exercise the workspace runner against the same signed input.
"$factory" pso-prewarm --game-dir "$app" --inspect --verify-blobs --json
device_cache=$(mktemp -d)
"$factory" pso-prewarm --game-dir "$app" --pso-cache "$device_cache" \
  --jobs 1 --verify-blobs --verify --json
"$factory" pso-prewarm --game-dir "$app" --pso-cache "$device_cache" \
  --jobs 1 --verify-only --json
```

The launcher check with `--verify-only` uses the current account’s
cache and skips preparation even if the cache is missing. A miss fails
the check. Run `--prepare` separately on the destination Mac to populate
the cache. A v2 launcher must report success with a null error, zero
build counts, no archive write and no MSL reuse statistics during the
separate verification process. The checker validates the JSON types
as well as the values. A successful nested lookup cannot excuse a
compile earlier in that process.

The workspace path also validates and activates the inventory. Its optional
`--pso-cache` is a writable base outside the app. Each inventory gets a
separate subdirectory. To export the recorded recipes and any retained
standalone capture, use `--inspect --export-bundle DIR`. Rebuild to change
compiler or selection. Existing v1 apps can replay with the workspace runner
even if their older launchers only report a namespace.

Inspection reports `sealed_namespace` and `shader_producers` after checking
the inventory. Use `bundle-verify --full` separately for code signing.
`PORT_BUNDLE_VERIFY_THREADS` limits how many files, nested signatures or
AppleDouble sidecars the factory checks in parallel. Choose `1` on a busy
Mac. With `0` or no setting the factory uses available CPU parallelism.
The limit leaves all signature and digest checks in place. It does not
configure shader preparation or Apple’s own tools.

Check the actual `shader_namespace`, `shader_compiler`, `shader_backend`,
recipe counts, misses and compile counters. During signed replay the backend
must be `cache-only` and shader conversions must stay at zero. The strict
pass also requires zero device compiles. Repeated recipes can share a pipeline
and count as memory hits. A v2 replay must hit the declared standalone count.
A v1 replay reports zero standalone requests because v1 checked them before
sealing and omitted the capture.
For delivery, repeat with converter and offline tool access blocked and a
read-only source. Exercise uncaptured content and compare rendering on the
actual destination before making gameplay or performance claims.

## What the inventory verifies

`ShaderCache/precompiled.tsv` is covered by the app signature. v1 keeps the
original header and file rows. Old entries without a producer report
`unrecorded` and are eligible only for the historical MSC profile. v2 uses a
tab-separated header in this order.

```text
port-precompiled-v2  namespace  minimum_os  gpu_family  moltenvk  request_count  recipe_count  game_toml_hash  compiler  platform
```

Rows bind the content hash, byte count and relative path. Every `.aw2s` row
also binds its decoded producer. Verification walks the entire payload again,
checks keys, entry checksums, compatible producers, target library headers,
recipe references and archive framing, and compares the regenerated index
byte for byte. The producer histogram counts persisted libraries. Generated
helpers and recipe-specific keys need no standalone capture row. Several
requests may share one library. Release preparation proves request coverage
by replay, independently of that histogram. New builds reject unrecorded
producers even when writing v1.

Keep the signed player with its payload. For grouped raster pipelines the
renderer constructs requests from the exact pipeline options. A newer player
can derive different keys even when all the old files still match their
inventory. Rebuilding the index alone cannot migrate those files. Rebuild
from the capture and run strict replay with the intended player.

For each v2 standalone request the reader checks the original bytes, any
canonical roots and the exact artifact key using the compiler's request APIs.
It applies the runtime Direct3D provenance check to ordinary hits. SM1–3 and
OpenGL require typed metadata, the recorded namespace, deployment and library
digest. Only the checked OpenGL variant can report `naga` here. Arbitrary
SPIR-V, WGSL and MSL libraries cannot satisfy those requests. The reader
also checks both stages and the fetch layout for SM1–3 pairs, and links the
recorded interfaces for OpenGL graphics and compute programs.

For each v2 ray state the reader resolves the exact dispatch entry. Its
producer determines which dependencies to check. The native kernel carries
the complete link. An MSC link also needs its recorded wrappers, visible
functions and any fused groups. A recipe count alone cannot establish
coverage of those generated libraries.

Recipe implementations own their input format, stage keys and lowering.
Expose all referenced blobs through the portable recipe visitor. A recipe
with no root signature needs no synthetic root or DXIL. Persist generated
stages under the active namespace, include them in strict replay and report
the resulting pipeline hits. For standalone stages, extend the shared
request reader, exporter and replay path together, preserving older frames.
The packager deduplicates the shared entry keys. It never derives a second
stage key from an API-specific input.

Compatibility builds preserve signed DXIL reflection sidecars for captured
legacy containers. Strict builds exclude these conversions and depend on
native handling of the original inputs. An unimplemented legacy consumer must
report a miss or unsupported input. The inventory cannot prove shader
semantics, completeness of a playthrough, or support for unrelated graphics
APIs.

Activation fixes the read-only library root and exact namespace, disables
manifest and shader writes, clears tool and selection overrides, and separates
device caches by the complete inventory hash. Loose pf2 development caches
also distinguish compiler namespaces in the warm ledger. A different build
cannot inherit a successful recipe marker solely because the recipes match.
With a sealed profile active, discovery returns only the retained manifests
even with recording disabled. Explicit private reads stay local to their
supplied directory. Missing entries fail closed.

## Capture on Mac and package for iOS

Use a development app or a game manifest. Play the scenes you want to
cover, then quit normally so the recorder can flush. A sealed player disables
recording. Keep captures outside the app and use a separate directory per game.

```sh
cargo opsdb -- capture-shaders "$MAC_APP" --out "$CAPTURE"
cargo opsdb -- shader-capture-inspect "$CAPTURE" --json
cargo opsdb -- estimate-storage "$GAME_DIR" --out "$OUT/game.app" --profile balanced --json
cargo opsdb -- ios-bundle "$PE" --from-mac-capture "$CAPTURE" --gpu-family apple7 \
  --profile balanced --out "$OUT/game.app" --plan --json
cargo opsdb -- ios-bundle "$PE" --from-mac-capture "$CAPTURE" --gpu-family apple7 \
  --profile balanced --out "$OUT/game.app" --team "$TEAM" --device "$DEVICE"
cargo opsdb -- ios-verify "$OUT/game.app" --json
```

For an app, discovery combines its per-app container and Resources seed.
Pass a container, ShaderCache, or individual manifest directories to inspect
other captures. The inspector counts source rows before merge, checks blobs
and reports structural support with at most three examples per reason.
Empty family and target lists mean unknown. Neutral recipes alone omit both.
Only a successful native compile and cache-only replay prove offline coverage.
The commands with `--json` use schema v1. A successful inspection can still
report unsupported rows. Packaging rejects those rows.

`--from-mac-capture` selects native compilation for this build. An explicit
conflicting policy is an error. For manual inputs set
`PORT_SHADER_COMPILER=native` and supply `--shader-manifest` for standalone
stages, `--pso-manifest` for Compute, Graphics, Mesh, Geometry, Tessellation, Raytracing,
SM1–3 pairs and OpenGL programs, or both. The app retains neutral recipes, standalone rows and
deduplicated Direct3D stage requests. The last two contribute to the signed
request count. The builder reuses renderer layout and root-signature rules
and compiles the runtime kernels with the selected Xcode SDK. The minimum
deployment target defaults to 26.0. The packager
derives `PORT_SHADER_TARGET` from `--target` and `--deployment-target` and
rejects an incompatible explicit target. Both isolated offline passes set
the target and `PORT_PRECOMPILED_IOS_STAGE_REPLAY=1` so the build Mac can
check mobile artifacts without loading them on its GPU. The packager sets
this internal flag. On device, sealed activation checks the inventory for
the running platform and clears the target override.

```sh
unset PORT_SHADER_SELECTION PORT_SHADER_TARGET
for target in device sim; do
  PORT_SHADER_COMPILER=native "$factory" ios-bundle "$PE" \
    --target "$target" --deployment-target 26.0 --shader-manifest "$REQUESTS" \
    --pso-manifest "$MOBILE_RECIPES" \
    --allow-adhoc --out "$OUT/$target.app"
  "$factory" ios-verify "$OUT/$target.app" --allow-adhoc --json
done
```

Alternatively, pass `--bundle-shader-cache "$PREVIOUS_APP/ShaderCache"` to
import an already verified native inventory for the same platform and
deployment version. The packager binds the copied files to the destination
manifest. Use a fresh output outside the source. The flat app pins the
namespace in `Info.plist`. Loose MSC outputs target macOS. The builder skips
the legacy embedded scan with a warning and rejects loose cache imports.
A shaderless build makes no shader coverage claim.

### GPU families and storage

On both `steam-convert --precompiled-shaders` and `ios-bundle`, select
`--gpu-family apple7|apple8|apple9` to rebuild family-dependent keys and AIR.
Apple7 covers M1 and A14, Apple8 covers M2 and A15–A16, and Apple9 covers
M3 and A17 Pro. See Apple's [Metal feature tables](https://developer.apple.com/metal/Metal-Feature-Set-Tables.pdf).
Newer devices use the sealed minimum for lookups. Binary pipeline archives
require an exact family and signed replay on a compatible host. Omit
`--native-pipelines` for portable macOS builds. Family zero is reserved for
unkeyed mobile stages. Device and Simulator libraries remain distinct.

The iOS `full` default preserves the payload. `balanced` and `compact`
prune recognized installers and unused DLLs, keep English localization
files by default (override with `--keep-lang CODE`), cap loose DDS files
at 2048 or 1024 pixels and attempt HEVC conversion of loose Bink 2 video
at 1080p or 720p respectively. Named profiles leave opaque archives alone.
The estimator lists them by size. It counts PE virtual sizes and loose DDS
bytes separately. Neither predicts peak device memory. APFS clone estimates
exclude metadata and subsequent writes. Budget for a full copy when clones
are unavailable, and allow extra space for the runtime, AOT and shaders.

### Vulkan runtime and optional MoltenVK driver

Executables importing `vulkan-1.dll` default to the built-in `vulkan-metal`
runtime (Metal 4, zero MoltenVK). Captured Vulkan shaders and pipelines flow
through the same `ManifestKind::Vulkan` / `PsoRecipe::Vulkan` unified pipeline
as Direct3D, SM 1–3, and OpenGL (`ShaderCache/` + `precompiled.tsv` +
`pso/pso_manifest/records.p2m`), cross-compiled for `ios-26.0` or
`ios-simulator-26.0` with no external driver dylib required. Linked Vulkan
`Geometry`, `Tessellation`, `TessellationGeometry`, and `RayTracing` recipes (`VulkanProgram`
artifacts) are exported into the `ios-bundle` ray-PSO manifest alongside D3D12
`Raytracing` and cross-compiled through the same offline `ShaderCache/` pass.

Set `PORT_VULKAN_BACKEND=moltenvk` and supply `--moltenvk PATH` only if you
explicitly want to bundle an external MoltenVK driver instead. When passed, use
an arm64 dynamic library built for the selected SDK or a dynamic xcframework
with an `ios-arm64`, `ios-arm64-simulator` or universal
`ios-arm64_x86_64-simulator` slice. Each slice must contain
`libMoltenVK.dylib` or `MoltenVK.framework/MoltenVK`, export
`vkGetInstanceProcAddr`, depend only on system libraries and support the
chosen minimum OS. Static archives cannot be loaded by this runtime.

An `.ipa` output is also supported. Use an `.app` output for the optional
`--xcode-project` so its generated project can reference the persistent
resources and pinned plist. Keep the staged app in place and give each
target its own output directory. The generated project links the static
runtime into the executable even in Debug because it uses
`__mh_execute_header`.

To check a generated device project locally, run the following from its
output directory with XcodeGen installed. Set `NAME` to the basename of
`NAME.project.yml`. For Simulator use `iphonesimulator` and
`generic/platform=iOS Simulator`. This builds an unsigned product without
installing it. Sign the product before running `ios-verify` on it.

```sh
xcodegen generate --spec "$NAME.project.yml"
xcodebuild -project "$NAME.xcodeproj" -scheme "$NAME" -configuration Debug \
  -sdk iphoneos -destination 'generic/platform=iOS' -derivedDataPath "$PWD/derived" \
  ARCHS=arm64 CODE_SIGNING_ALLOWED=NO build
```

The iOS exporter rejects other recipe kinds, including DXR, and standalone
requests that require linked Direct3D functions. It excludes host archives.
Standalone SM1–3 stages alone cannot authorize a draw that needs an exact
pair and layout. Include its recipe. Host checks validate portable inputs and
linkage without loading mobile AIR into the Mac GPU. Destination pipeline
creation, signing and provisioning
for installation, device execution and gameplay coverage require separate
validation. A successful host check is limited to the packaged inputs.

## Reproducible local gates

The opt-in package tests use an authored PE, compute requests, an SM1–3 pair
and OpenGL graphics and compute programs. The mixed
fixture adds a DXIL request using DXILConv and approves one DXBC recipe.
It deletes the selection before replay. The iOS test builds and verifies
both apps and imported archives without installing them. Unset build policy
and selection overrides before running the tests. Run the hardware gates
serially with the environment above.

```sh
cargo test -p dxil-metal --lib --target aarch64-apple-darwin -- precompiled --test-threads=1
cargo test -p port-factory --lib --target aarch64-apple-darwin -- \
  precompiled pso_prewarm ios_bundle launcher --test-threads=1
cargo test -p d3d12-metal --lib --target aarch64-apple-darwin -- pso_manifest --test-threads=1
cargo test -p port-factory --test bundle_cold_launch --target aarch64-apple-darwin -- \
  precompiled::package_ --ignored --test-threads=1
PORT_TEST_PRECOMPILED_V1="$HISTORICAL_APP" cargo test -p port-factory \
  --test bundle_cold_launch --target aarch64-apple-darwin -- \
  precompiled::replay_historical_v1 --ignored --test-threads=1
```

For a ray-capable build Mac with MSC, the following test exercises actual
dispatch, capture and cache-only replay. To package the authored capture
with the release builder, run its capture phase from a fresh directory.
Use a disposable PE fixture as `GAME`. A successful package here exercises
the fixture pipelines only. The native path rebuilds the complete links from
the recipes. The mixed example additionally carries the reference capture's
independent requests. Inspect the actual producers after each build.

```sh
unset PORT_SHADER_SELECTION PORT_SHADER_TARGET PORT_SHADER_COMPILER
ray_test=$(cargo test -p d3d12-metal --target aarch64-apple-darwin \
  --test gpu_dispatch_rays --no-run --message-format=json | python3 -c '
import json, sys
print(next(m["executable"] for m in map(json.loads, sys.stdin)
           if m.get("executable") and m["target"]["name"] == "gpu_dispatch_rays"))')
case_name=portable::roundtrip::portable_state_roundtrip
"$ray_test" --exact "$case_name" --test-threads=1 --nocapture
PORT_SHADER_COMPILER=native "$ray_test" --exact "$case_name" --test-threads=1 --nocapture
r=$(mktemp -d)
(cd "$r" && PORT_DXR_CHILD=capture TRANSLATOR_HOME="$r/home" \
  PORT_SHADER_COMPILER=msc PORT_SHADER_BACKEND=inprocess PORT_SHADER_CACHE_FALLBACK=0 \
  PORT_SHADER_CACHE="$r/capture/cache" PORT_PSO_CACHE="$r/capture/pso" \
  PORT_SHADER_MANIFEST="$r/capture/requests" PORT_PSO_MANIFEST="$r/capture/recipes" \
  "$ray_test" --exact "$case_name" --test-threads=1 --nocapture)
PORT_SHADER_COMPILER=native "$factory" steam-convert "$GAME" \
  --precompiled-shaders --pso-manifest "$r/capture/recipes" --out "$OUT/RayNative.app"
PORT_SHADER_COMPILER=prefer-native "$factory" steam-convert "$GAME" \
  --precompiled-shaders --shader-manifest "$r/capture/requests" \
  --pso-manifest "$r/capture/recipes" --out "$OUT/Ray.app"
for app in "$OUT/RayNative.app" "$OUT/Ray.app"; do
  "$factory" bundle-verify "$app" --full
  sh scripts/check_precompiled_app.sh "$app"
done
```
