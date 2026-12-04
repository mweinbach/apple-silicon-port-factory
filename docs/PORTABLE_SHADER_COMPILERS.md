# Packaging captured Direct3D shaders

A release is specific to a game manifest, compiler namespace, GPU family and
Apple platform. It covers the requests and pipeline recipes that passed
replay. An uncaptured request can still miss. Keep the original captures and
the previous signed app so a failed rollout can be rebuilt or rolled back.

## Build a macOS app

Use a build Mac with Xcode's Metal tools and Metal 4. Set `GAME` to the
source executable or a self-contained source app. Set `REQUESTS` to the
directory containing `records.aw2m` and `RECIPES` to the directory containing
`records.p2m`. Use a new destination for each build. A sealed source app has
the recipes under `Contents/Resources/ShaderCache/pso/pso_manifest`. It omits
the standalone request capture, which must come from the original recording.
Rebaking a source app preserves its `game.toml`. Check the request capture
against the original build records. A historical index contains a request
count and the persisted libraries. It cannot reconstruct all original
requests, and the current per-game capture can have changed since signing.

For a self-contained **recipe-only** native or mixed capture, pass
`--pso-manifest "$RECIPES"` without `--shader-manifest`. The builder records
zero standalone requests and replays the complete recipes. An explicitly
supplied empty, well-formed request capture also works. The builder ignores
unrelated host request manifests in this mode. Include `--shader-manifest`
when the game creates unattached stages. A sealed source with a nonzero
request count requires the original request capture when rebaking.

| `PORT_SHADER_COMPILER` | Build inputs | Signed inventory |
| --- | --- | --- |
| `msc` (default) | Metal Shader Converter, plus DXILConv for legacy reflection | v1, one `ir…` namespace |
| `native` | Supported original requests and Xcode tools. Unsupported stages fail the build | v2, one `pf2-native-<32 lowercase hex>` namespace |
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
Use recipe keys from the portable PSO manifest, including the full pipeline
options. A list without approvals keeps the reference routes. Omitting
the file enables exploratory routing. Build the selection and the app with
the same sources, SDK, target and converter binaries.

```sh
export CARGO_TARGET_DIR="$PWD/target" CARGO_BUILD_JOBS=4
export MTL_DEBUG_LAYER=1 PORT_PREWARM_SHADER_THREADS=1 PORT_SHADERD_WORKERS=1
cargo runner-build
cargo build --target aarch64-apple-darwin -p port-factory --bin port-factory
factory="$CARGO_TARGET_DIR/aarch64-apple-darwin/debug/port-factory"
export PORT_RUNNER="$CARGO_TARGET_DIR/aarch64-apple-darwin/debug/port-runner"

# For an explicit selection, export PORT_SHADER_SELECTION before this command.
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
"$factory" bundle-verify "$app" --full
sh scripts/check_precompiled_app.sh "$app"

# Exercise the workspace runner against the same signed input.
"$factory" pso-prewarm --game-dir "$app" --inspect --verify-blobs --json
device_cache=$(mktemp -d)
"$factory" pso-prewarm --game-dir "$app" --pso-cache "$device_cache" \
  --jobs 1 --verify-blobs --verify --json
"$factory" pso-prewarm --game-dir "$app" --pso-cache "$device_cache" \
  --jobs 1 --verify-only --json
```

The workspace path also validates and activates the inventory. Its optional
`--pso-cache` is a writable base outside the app. Each inventory gets a
separate subdirectory. To export just the recipes from a sealed app, use
`--inspect --export-bundle DIR`. To change compiler or selection, rebuild with
the original request capture. Existing v1 apps can replay with the workspace
runner even if their older launchers only report a namespace.

Inspection reports `sealed_namespace` and `shader_producers` after checking
the inventory. Use `bundle-verify --full` separately for code signing.
Check the actual `shader_namespace`, `shader_compiler`, `shader_backend`,
recipe counts, misses and compile counters. During signed replay the backend
must be `cache-only` and shader conversions must stay at zero. The strict
pass also requires zero device compiles. Repeated recipes can share a pipeline
and count as memory hits. The signed app normally reports zero standalone
requests during replay because those were checked separately before sealing.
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
by replay, independently of that histogram.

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

## iOS and Simulator

Build one native package per target. The host runner replays a private copy of
the standalone request capture, reopens those entries cache-only, and compiles
the runtime kernels for the selected SDK. This currently uses a Metal 4 build
Mac. Install the corresponding Rust targets and Xcode SDKs. Pass
`--deployment-target 26.0` or newer for Metal 4. The legacy CLI default of
17.0 cannot load these libraries. The packager
derives `PORT_SHADER_TARGET` from `--target` and `--deployment-target` and
rejects an incompatible explicit target.

```sh
for target in device sim; do
  PORT_SHADER_COMPILER=native "$factory" ios-bundle "$PE" \
    --target "$target" --deployment-target 26.0 --shader-manifest "$REQUESTS" \
    --out "$OUT/$target.app"
  "$factory" ios-verify "$OUT/$target.app" --json
done
```

Alternatively, pass `--bundle-shader-cache "$PREVIOUS_APP/ShaderCache"` to
import an already verified native inventory for the same platform and
deployment version. The packager binds the copied files to the destination
manifest. Use a fresh output outside the source. The flat app pins the
namespace in `Info.plist`. Activation checks the destination GPU family and
rounding mode. A device library, a Simulator library and a macOS library are
distinct. The historical loose MSC copy path remains available and reports
unverified targets and coverage.

An `.ipa` output is also supported. Use an `.app` output for the optional
`--xcode-project` so its generated project can reference the persistent
resources and pinned plist. Build a fresh project for each target.

The native iOS path ships standalone libraries and utility kernels. It does
not replay macOS PSO recipes, synthesize linked stage-in or ray groups, or
ship host archives. Destination pipeline creation, signing and provisioning
for installation, device execution and gameplay coverage require separate
validation. A successful host check is limited to the packaged inputs.

## Reproducible local gates

The opt-in package tests use an authored PE and compute capture. The mixed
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
with the normal release builder, run its capture phase into a fresh directory.
Use a disposable PE fixture as `GAME`. A successful package here exercises
the fixture pipelines only.

```sh
cargo test -p d3d12-metal --target aarch64-apple-darwin --test gpu_dispatch_rays -- \
  portable::roundtrip::portable_state_roundtrip --test-threads=1 --nocapture
r=$(mktemp -d)
PORT_TEST_DXR_PHASE=capture PORT_TEST_DXR_ROOT="$r" TRANSLATOR_HOME="$r/home" \
  PORT_SHADER_COMPILER=msc PORT_SHADER_BACKEND=inprocess PORT_SHADER_CACHE_FALLBACK=0 \
  PORT_SHADER_CACHE="$r/capture/cache" PORT_PSO_CACHE="$r/capture/pso" \
  PORT_SHADER_MANIFEST="$r/capture/requests" PORT_PSO_MANIFEST="$r/capture/recipes" \
  cargo test -p d3d12-metal --target aarch64-apple-darwin --test gpu_dispatch_rays -- \
  portable::roundtrip::portable_state_roundtrip --test-threads=1 --nocapture
PORT_SHADER_COMPILER=prefer-native "$factory" steam-convert "$GAME" \
  --precompiled-shaders --shader-manifest "$r/capture/requests" \
  --pso-manifest "$r/capture/recipes" --out "$OUT/Ray.app"
"$factory" bundle-verify "$OUT/Ray.app" --full
sh scripts/check_precompiled_app.sh "$OUT/Ray.app"
```
