# Reusing shader builds across mixed recipes

A build host can compile an identical stage once for several portable pipeline
recipes. Each recipe still needs its own exact artifact. This optimization runs
inside one `ShaderPipeline` under `prefer-native`. Both direct and worker
builds use it, including runner and factory prewarm. There are no extra
export files or changes to on-disk keys or record formats.

Rebuild the host and worker together. Mixed workers answer an additional
deployment query (opcode 6) after the existing v5 handshake. The normal
source fingerprint changes with the compiler, so generate approvals
against the new build. The default MSC policy and historical worker handshake
are unchanged. The isolated macOS package builder passes the selected policy,
target and approval file to prewarm. Verification reads the resulting exact
namespace in a fresh cache-only process. A v2 inventory counts every
persisted library by producer, including copies for different groups.

## What can share work

1. Check the original memory and disk keys, including historical MSC reads.
   A cache-only lookup stops here. It cannot promote a sibling or consult a
   build in progress. A missing member of a recorded group is still missing.
2. For a mixed miss, run the existing whole-recipe decision. An explicit
   approval requires native output. An unlisted recipe stays on MSC. Without
   a list, only an explicit capability decline permits MSC fallback. Layout,
   partner validity, link checks and approval still belong to each group.
3. Share identical host admission checks, including declines. A direct build
   can also use the checked translation. A worker independently imports the
   original input on a build. Its host retains only the admission result.
   The worker must match the host build, deployment target and requested
   approvals. Replacement workers must also match the negotiated fingerprint.
4. Share a backend build only under the same decision and effective stage
   request. This includes the original input, both roots, entry, lowering,
   compiler identity and complete options of the chosen route. MSC can share
   canonical spellings of a single export. Native import also validates an
   explicit name against module metadata. Native pixel output projections
   always distinguish the mixed group and native build. Once a group chooses
   MSC, the build can ignore that projection while retaining the integer
   target mask. Geometry and tessellation group keys cover both sets of
   options. Standalone Direct3D container requests with an approval list
   stay on MSC. Exploratory standalone requests first check
   deployment compatibility. Automatic compute decisions have their own
   work keys. Stage expectations are checked per caller.
5. Materialize each new exact key with the original library, function name,
   reflection, producer and typed bindings. Re-encode the key and checksum
   and use the usual atomic write. Standalone capture still records a reused
   request. Only the PSO recipe can replay a group-only request.

MSC stage-in synthesis shares work by the actual vertex reflection JSON,
stage, layout and options. Reference DXR dispatch synthesis uses the complete
ray configuration. Native DXR remains a whole-state build. Operations that
need local tools on a worker-backed host retain one verified matching compiler
per pipeline. A failed match can be retried.

## Limits and counters

Concurrent callers for the same work join one build. Other keys can progress
while it runs. Each pipeline retains at most 8,192 completed entries per
table, evicting oldest entries first. The admission table budgets 64 MiB of
estimated payload, including checked source and bindings for local builds.
The build index budgets 4 MiB and stores an exact source key and producer or
a deterministic failure. These budgets exclude map overhead and active work.
The existing metallib memory limit still applies. Even with zero resident
library bytes the index can refer back to a checksummed primary disk entry.

Only work performed by this pipeline seeds the index. A restart, eviction,
`clear_memory()`, or unavailable source can require another build on the
next exact miss. There is no scan of previous exports. Deterministic build
errors can serve the same work and are recorded under each requested exact
failure key. A transient error ends with the current attempt. Each exact key
keeps its existing retry and in-memory failure rules. Strict misses never
populate either failure table.

Initialize a process-wide builder before entering a temporary
`run_cache_only` scope. A first `ShaderPipeline::global()` inside that scope
returns an error if the process still needs to choose a builder. Explicit
cache-only and sealed players can initialize inside the scope. Neither
discovers local compilers nor starts a worker.

| `CacheStats` | Prewarm report and JSON | Meaning |
| --- | --- | --- |
| `compiles` | `tier1_new_compiles` | Backend build attempts including failed attempts |
| `stage_reuses` | `tier1_stage_reuses` | New exact stage results supplied by another successful build, including concurrent sharing |
| `native_probes` | `tier1_native_probes` | Host imports for linked admission, including declined or invalid inputs |
| `native_probe_hits` | `tier1_native_probe_hits` | Linked admission checks sharing a previous or concurrent host result |
| `memory_hits + disk_hits` | `tier1_cache_hits` | Exact artifact hits, excluding internal reads to materialize a new key |

The runner and factory report these counts across standalone and PSO work.
`tier1_total` and `tier1_compiled` count standalone manifest rows only.
Probe counts exclude imports performed by workers, automatic compute and
whole-state ray translation. Device pipeline creation has separate counters.
Older runner JSON defaults the three new counters to zero.

## Reproduce the measurements on a build Mac

Use a machine with the Metal 4 tools, MSC and the required DXIL converter.
Run from the workspace root. Set `recipes` to an absolute read-only PSO
manifest directory containing `records.p2m` and `blobs`. Set
`METAL_IRCONVERTER_DYLIB` and `AW2_DXILCONV` to the absolute library paths.
The following shell commands use a fresh output tree for each capture.

```sh
export CARGO_TARGET_DIR="$PWD/target" CARGO_BUILD_JOBS=2 MTL_DEBUG_LAYER=1
triple=aarch64-apple-darwin
cargo build --locked --target "$triple" -p port-loader --bin port-runner \
  -p port-factory --bin port-factory -p dxil-metal --bin dxil-metald
cargo build --locked --target "$triple" -p d3d12-metal --example native-coverage
bin="$CARGO_TARGET_DIR/$triple/debug"
export PORT_RUNNER="$bin/port-runner" PORT_SHADERD="$bin/dxil-metald"
export PORT_SHADERD_WORKERS=1 PORT_SHADER_COMPILER=prefer-native
export PORT_SHADER_BACKEND=helper PORT_SHADER_TARGET=macos-27.0
export PORT_SHADER_CACHE_FALLBACK=0 PORT_PSO_CACHE_FALLBACK=0
export PORT_SHADER_MANIFEST=0 PORT_PSO_MANIFEST=0
export PORT_SHADER_MANIFEST_FALLBACK=0 PORT_PSO_MANIFEST_FALLBACK=0
export METAL_IRCONVERTER_DYLIB AW2_DXILCONV
unset PORT_SHADER_SELECTION PORT_SHADER_FINGERPRINT AW2_SHADER_FINGERPRINT
study=$(mktemp -d "$CARGO_TARGET_DIR/reuse.XXXXXXXX")

measure() (
  set -eu
  run="$study/$1"
  mkdir "$run"
  export HOME="$run/home" TMPDIR="$run/tmp" TRANSLATOR_HOME="$run/drive"
  export PORT_SHADER_CACHE="$run/empty" PORT_PSO_CACHE="$run/device" PORT_LOG_DIR="$run/logs"
  mkdir "$HOME" "$TMPDIR" "$TRANSLATOR_HOME" "$PORT_SHADER_CACHE" "$PORT_PSO_CACHE" "$PORT_LOG_DIR"
  "$bin/port-factory" pso-prewarm --pso-manifest "$2" \
    --export-bundle "$run/portable" --jobs 1 --verify-blobs --verify --json > "$run/build.json"
  jq .data.prewarm "$run/build.json"
  unset PORT_SHADER_SELECTION
  export PORT_SHADER_CACHE="$run/portable" PORT_SHADER_BACKEND=cache-only
  export PORT_SHADER_FINGERPRINT="$(basename "$run"/portable/pf2-mixed-*)"
  export PORT_SHADERD="$run/absent" PORT_SHADER_TARGET=invalid
  export METAL_IRCONVERTER_DYLIB="$run/absent" AW2_DXILCONV="$run/absent"
  PATH="$run/absent" DYLD_PRINT_LIBRARIES=1 RUST_LOG=warn,shaders=debug \
    "$PORT_RUNNER" --pso-manifest "$run/portable/pso/pso_manifest" \
    --verify-pso-cache --prewarm-jobs 1 --json > "$run/replay.json" 2> "$run/replay.log"
  jq .data "$run/replay.json"
)
```

Copy the first 128 graphics or indirect graphics frames in capture order,
including their original checksums. The factory validates the slice and
its referenced blobs. Measure exploratory routing on that slice. For a
repeatable **test policy only**, select the sample recipes whose translations
passed, then build the entire capture under that list. Translation alone
cannot approve a recipe for release. A selected group that fails its build
must surface that failure. An empty list with just the two header lines
is a useful all-reference control.

```sh
python3 - "$recipes" "$study/sample" <<'PY'
from pathlib import Path
import shutil, sys
src, dst = map(Path, sys.argv[1:])
shutil.copytree(src / "blobs", dst / "blobs")
b = (src / "records.p2m").read_bytes()
i = count = 0
with (dst / "records.p2m").open("wb") as out:
    while i < len(b) and count < 128:
        end = i + 12 + int.from_bytes(b[i:i+4], "little")
        if b[i+5] in (2, 4):
            out.write(b[i:end])
            count += 1
        i = end
assert count == 128
PY
measure explore "$study/sample"
PORT_SHADER_BACKEND=cache-only PORT_SHADER_CACHE=0 PORT_PSO_CACHE=0 \
  "$bin/examples/native-coverage" --json "$study/sample" > "$study/scan.json"
base=$("$PORT_SHADERD" --version | sed -E 's/.*\((pf2-mixed-[0-9a-f]+)\)/\1/')
printf 'port-shader-selection-v1\ncompiler %s\n' "$base" > "$study/list"
jq -r '.recipes[] | select(.translation == "passed") | "native " + .policy_key' \
  "$study/scan.json" | LC_ALL=C sort -u >> "$study/list"
PORT_SHADER_SELECTION="$study/list" measure selected "$recipes"
```

The strict process must load the requested recipes and archives with zero
shader and device compiles. This checks an exported cache on the build Mac.
Package inventory validation, destination specialization and game behavior
have separate gates.

## Capture checks

These checks used an M3 Ultra on macOS 27.3 (26C5047e), Metal validation,
one prewarm job and one worker targeting macOS 27.0. Both inputs contained
PSO recipes and no standalone manifest. The factory reported the following
manifest content digests with all referenced blobs present and intact.

* Alan Wake 2 had 1,464 recipes and 1,388 blobs (`f90dc5b742aad6eaf4912fe28716b01d`).
* Marvel's Spider-Man 2 had 6,286 recipes and 2,987 blobs (`cf4585e44ddabd32bbe67ab329c0a954`).

Every row starts empty. Builds plus successful reuse account for all exact
stage files, including copies for different recipes. The probe columns count
host admission checks. Their totals can differ from the number of files.
The last column counts files from MSC, native DXIL and native DXBC, in order.

| Capture and routing | Recipes | Exact files | Builds | Reused | Probes | Shared probes | Files by producer |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | --- |
| Alan Wake 2, exploratory | 128 | 256 | 154 | 102 | 153 | 103 | 4 / 252 / 0 |
| Spider-Man 2, exploratory | 128 | 245 | 115 | 130 | 115 | 130 | 0 / 215 / 30 |
| Alan Wake 2, selected | 1,464 | 2,347 | 1,472 | 875 | 151 | 101 | 2,095 / 252 / 0 |
| Spider-Man 2, selected | 6,286 | 12,327 | 3,171 | 9,156 | 115 | 130 | 12,082 / 215 / 30 |

The sample policy keys matched the 126 and 128 recipes that used native
stages in the exploratory runs. In each selected replay those were the
only native recipes. Fresh processes hit every requested device archive
entry without a shader or device compile. The linked keys and producers
in `replay.log` matched the file names, embedded keys and producer tags.
The full Spider-Man 2 export also contained 99 MSC stage-in files, included
in its totals above. Neither export contained failure entries or device
archives. Across the two full runs, 10,031 of 14,674 exact files shared
a build. Frame times and game rendering were outside the test.

To check strict misses, use scratch copies of the full export and device
cache. Find two differently keyed `.aw2s` files with identical payload
bytes (after the 24-byte header and before the 16-byte checksum). Leave
one in place. Run the strict command with the other file absent, then with
a copy of its sibling in that path, then with the original restored. On a
native pair in the first capture and an MSC pair in the second, both bad
cases returned exit 4 with one missing recipe, zero compiles and no new
failure file. Restoring the exact file recovered every hit.

### Sealed replay

For all four exports, a local harness staged copies with their matching
`game.toml`, prepared legacy reflection inputs and the utility library
using the factory's `export_legacy_inputs` and `compile_utility_library`,
then called `precompiled::Bundle::seal_for` and `verify_for` for macOS.
It supplied the exported namespace, default GPU family, zero standalone
rows and the actual recipe count. Each v2 inventory covered every exact
file. The packaged and loose replays agreed on every logged recipe key,
stage key and producer. The two full v2 profiles built 1,464 and 6,286
device pipelines from empty device caches, with zero shader builds or probes.

Copies of the original v1 profiles also replayed all 7,750 recipes. Their
fresh strict reads reported 7,527 archive hits and 223 memory hits across
both captures. Every sealed profile passed another strict read with
executable sentinels for the worker and Metal tools. None ran and the
dynamic loader trace showed neither converter. These checks used packaged
resources with the workspace runner. They did not sign or launch a game.

To repeat with an existing sealed resource tree, point `app` at a scratch
copy containing `Contents/Resources/{game.toml,ShaderCache}`. Start with
the normal environment and an absolute `bin` directory as above. Use a
different empty device directory for each profile.

```sh
run=$(mktemp -d "$PWD/target/sealed.XXXXXXXX")
mkdir "$run/home" "$run/empty"
unset PORT_SHADER_BACKEND PORT_SHADER_COMPILER PORT_SHADER_FINGERPRINT
unset PORT_SHADER_MANIFEST PORT_PSO_MANIFEST
HOME="$run/home" PATH="$run/empty" PORT_RUNNER="$bin/port-runner" \
  PORT_SHADERD="$run/missing" PORT_SHADER_TARGET=invalid \
  PORT_SHADER_SELECTION="$run/missing" METAL_IRCONVERTER_DYLIB="$run/missing" \
  AW2_DXILCONV="$run/missing" MTL_DEBUG_LAYER=1 \
  "$bin/port-factory" pso-prewarm --game-dir "$app" --pso-cache "$run/device" \
  --verify-blobs --verify --jobs 1 --json
```

## Focused regression tests

Start in a fresh shell with no selection or explicit backend. The
`stage_reuse` test creates its own selection, changes worker targets,
checks capture and reads the resulting files in a fresh process with
tools unavailable. It uses repository fixtures. The existing `helper`
tests also need locally installed game inputs and MSC and can skip when
either is absent. Run Metal and worker tests serially.

```sh
export CARGO_BUILD_JOBS=2 CARGO_TARGET_DIR="$PWD/target" MTL_DEBUG_LAYER=1
export PORT_REQUIRE_NATIVE_TESTS=1 PORT_SHADER_CACHE_FALLBACK=0
triple=aarch64-apple-darwin
cargo test --locked -p dxil-metal --target "$triple" --lib -- \
  cache:: precompiled:: selection:: wire:: native:: helper:: --test-threads=1
cargo test --locked -p dxil-metal --target "$triple" --test stage_reuse \
  --test linked_selection --test mesh_selection --test recipe_selection \
  --test cache --test helper --test native_pipeline -- --include-ignored --test-threads=1
cargo test --locked -p d3d12-metal --target "$triple" --test gpu_native_graphics \
  -- --test-threads=1
for policy in prefer-native msc; do
  PORT_SHADER_COMPILER="$policy" cargo test --locked -p d3d12-metal --target "$triple" \
    --test gpu_dispatch_rays -- portable::roundtrip::portable_state_roundtrip \
    --exact --test-threads=1
done
cargo test --locked -p port-factory --lib --target "$triple" -- \
  pso_prewarm:: steam_library::precompiled:: --include-ignored --test-threads=1
cargo check --locked -p dxil-metal --lib --no-default-features --target "$triple"
cargo check --locked -p dxil-metal --lib --target x86_64-apple-darwin
cargo check --locked -p port-loader --lib --no-default-features --target aarch64-apple-ios
```
