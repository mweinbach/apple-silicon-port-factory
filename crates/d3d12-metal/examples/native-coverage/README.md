# Native coverage of portable pipeline recipes

Run this macOS example against a read-only portable PSO manifest. Give it
`records.p2m` or the directory containing that file and `blobs/`. A packaged
cache normally keeps these under `ShaderCache/pso/pso_manifest`. Keep reports
local. They contain identifiers, entries and compiler diagnostics.

```sh
export CARGO_BUILD_JOBS=4 CARGO_TARGET_DIR="$PWD/target"
cargo build --locked -p d3d12-metal --target aarch64-apple-darwin --example native-coverage
tool="$CARGO_TARGET_DIR/aarch64-apple-darwin/debug/examples/native-coverage"
manifest="$SHADER_CACHE/pso/pso_manifest"

PORT_SHADER_BACKEND=cache-only "$tool" --json "$manifest" >scan.json
"$tool" --metallib --json "$manifest" >libraries.json
MTL_DEBUG_LAYER=1 "$tool" --pso --mixed-fingerprint --json "$manifest" >device.json
```

Set `SHADER_CACHE` to your capture root first. Save the checkout revision with
each run. The human summary goes to stderr. `--json` writes one schema v1
object to stdout, including on a partial scan. Exit 0 allows ordinary
unsupported cases. `--require-all` also fails those. Exit 4 means incomplete
inventory, invalid input, a build or setup error, or a failed requirement.
A later invalid stage or tool error still fails the run if a different blocker
appears first. Exit 1 covers usage and fatal I/O errors.

The scanner checks `PORT_SHADER_TARGET` even for translation alone. An
invalid target appears in `setup_errors` and fails the run. You can still
inspect the verified inputs and any target-independent translations.

### Run library builds in parallel

Use `--jobs N` with `--metallib` or `--pso`. The limit is 1 to 64, including
the calling thread. The default is 1. Start with 2 on a shared Mac. For a
large manifest on a machine with ample memory, try the following settings.

```sh
PORT_SHADER_CACHE_MEM_MB=4096 MTL_DEBUG_LAYER=1 MTL_SHADER_VALIDATION=1 \
  "$tool" --pso --jobs 4 --json "$manifest" >device.json
```

The scanner checks inputs and translates in recipe key order. It can build
independent DXBC and DXIL groups together, including mesh, geometry and
tessellation. It waits before reusing a stage that has yet to enter the
cache. This preserves the compiler's retry order on failures. Each group
still goes through the renderer's checks, even on a cache hit. All workers
finish before the scanner links that batch in order with shader compilation
forbidden. Ray states, SM1–3 pairs and OpenGL programs run serially.
Translation-only scans accept the option and stay serial.

The in-memory shader budget is shared across all jobs. It defaults to
512 MiB on macOS. Budget for the sum of distinct library sizes across the
scan, plus separate memory for the compiler processes, inventory and device
pipelines. The 4096 MiB example gives large scans extra room. If only some
new libraries fit in a parallel batch, completion order could change which
ones survive. The tool warns on stderr, discards the partial run and restarts
the entire command with `--jobs 1` in a fresh process. It keeps the same
memory limit, input, filters and failure rules. Keep the manifest read-only
throughout the scan. Missing libraries can still fail cache-only links.
The single JSON report and its build counts describe only the final process.
The default scan uses no prior build results. Automatic disk cache lookup
stays disabled in every mode.

Add `--msl-cache-mib 16` to a library or device build to reuse identical
generated DXBC/DXIL source within that process. This extra 1–1024 MiB
budget is shared by the workers. It defaults to off. See
[`summary.msl_reuse`](../../../../docs/SHADER_KIT.md#reuse-identical-metal-source-during-conversion)
for offline invocation counts. Each stage still needs its own verified
artifact and each selected pipeline still has to link.

### Import a verified standalone stage

Use the [capture check](../../../../docs/SHADER_KIT.md#share-standalone-libraries-with-the-pipeline-check)
to run both phases. Its lower-level invocation adds `--stage-index FILE SHA256`
and `--msl-cache-mib N` to `native-coverage`. The first line of the UTF-8
index is `PFSTAGE1` and the exact native namespace separated by a tab.
Each subsequent line has five tab-separated lowercase hexadecimal fields.
The artifact key comes first, followed by the SHA-256 digests of the original
bytecode, MSL, complete `.aw2s` record and `.metallib` payload. Keys are
unique and sorted. Every line, including the last, ends in LF.

Only use an independently trusted digest. The index is limited to 8 MiB
and each imported file to 64 MiB. Paths are derived from the key in the
sibling `libraries/` directory. A failed import is an error even if a worker
has the same source in memory. The report separates the import count and
failures in `summary.standalone_reuse` from the MSL memo and regular
artifact counts. Omit the index to repeat the entire library build.

### Inspect source decisions

Strict native coverage counts the requested compiler or device operation.
Two implementations can both accept a program whose source leaves a value
unspecified. Use `--deny-source-notes` with `--require-all` to also fail when
a translated stage has any of the reported decisions. The command keeps the
same results and checks the whole input even with `--validate-recipe`.

Each affected stage has a `source_notes` array in JSON. For `undef_phi` the
record identifies the original incoming edge, the chosen typed bits and a
possible observation. This does not establish that a draw takes the edge.
Copies proved unobservable need no such choice. Within each summary,
`recipes_with_notes` counts affected records once, including partial groups.
`translated_with_notes` restricts the count to complete translations.
`source_notes_by_kind` counts a recipe once per category, so categories can
overlap. An empty list gives no general guarantee of defined behavior or
agreement with a different compiler. Record actual draw or dispatch checks
separately.

Two linked fragment notes contain a `targets` bitset, with bit zero for
`SV_Target0`. In `unspecified_blend_alpha`, blending reads a source alpha the
shader leaves unspecified and the entry supplies positive zero. In
`float_bits_to_uint`, an R32_UINT attachment receives the raw float32 red
bits. This records the interpretation chosen for that format combination.

### Retest specific failures

Use `--validate-recipe` with `--metallib` or `--pso` to restrict expensive
builds. Repeat the flag for more records. Supply exact `portable_recipe_key`
values, including the desired ICB variant. This does not change compiler policy.

```sh
key=$(jq -er 'first(.summary.first_blockers[] | select(.phase == "link") | .example_recipe)' device.json)
MTL_DEBUG_LAYER=1 "$tool" --pso --validate-recipe "$key" --json "$manifest" >retest.json
```

The report lists the requested keys in `build_recipes`. It still verifies
and attempts translation across the full inventory. Other records keep
`not_run` for library and device checks, even when they share a stage or
base pipeline with a named record. Every named record must pass or the
command fails. An absent key is a usage error. `coverage_complete` and
`--require-all` still refer to the entire manifest.

## What a pass establishes

| Field | Required evidence |
| --- | --- |
| `translation` | All original requests translate to native MSL with the expected producer and stage. Graphics must also pass the renderer's signature, input layout and state preflight. |
| `metallib` | `--metallib` or `--pso` built the complete group under strict native policy. Each library has the expected request key, entry, producer and stage. |
| `linked_pso` | `--pso` created the recorded variants on the local Metal device through the renderer. The returned stages match the strict libraries. Every device key has evidence of a build during this invocation. |
| `dispatch` | Always `not_run`. Recipes do not supply draw or dispatch inputs, expected pixels, execution counts or timing. |

Translation uses the compiler's dispatch admission checks. A stage that can
emit MSL only with extra live view guarantees can still be unsupported here.
Translation needs no external converter, Apple compiler or GPU. Like the
renderer, the tool queries the default Metal device when available to choose
a minimum GPU family. Check `gpu_family` when comparing hosts. For library
validation install the Xcode Metal tools. `PORT_SHADER_TARGET` selects the
offline target, for example `ios-26.0` for a cross-build. Device linking requires
the macOS target and a Metal 4 device. Validation re-executes with strict native
policy, no selection, in-process compilation, memory-only caches and manifest
writes disabled. Link runs with further shader compilation forbidden. Missing
libraries, elided stages and reference producers cannot pass. No captured bytes
are re-signed, rewritten or implicitly converted. A cache-only caller can scan
but cannot request compilation or compiler discovery.

Compute, ordinary graphics, mesh, geometry and tessellation use the live
renderer's group contracts. Ordinary graphics retains the fragment contract
from the vertex and pixel preflight, including the primitive order check for
rasterizer-ordered views. A standalone fragment check lacks that evidence.
Mesh checks both amplification linkage and fragment state. Geometry and tessellation use the renderer's exact native
stage options and validate the complete reflection contract, including an
optional geometry stage after tessellation. The recorded PSO options are preserved at link. A
portable recipe omits encoder-only state, so this cannot check that state.
Unknown kinds stay in the denominator and make the inventory incomplete.

Ray tracing (kind 8) uses the full portable state as its group key. The
reader verifies every global and local root and original library, checks the
resolved graph with the renderer's replay reader, and lists aliases, original
entries and library profiles. `ray_state` records root associations, hit
imports, the pairs requiring fusion and the names of the generated reference
helpers for comparison. A native link has **one** request and library for
the entire state. See `ray_state.native` for the record-to-alias mapping,
identifier layout key, dispatch entry and artifact hashes. There is no
standalone request key for an alias. A skipped export, reference library or
missing dispatch kernel cannot pass. An unknown nested ray version leaves
the inventory incomplete.

SM1–3 pairs (kind 9) need only the recipe and original token blobs. The
reader uses the recorded per-stage `optimize` switches, verifies the token
profiles and checks linkage, the vertex declaration and fixed state. No
root signature, DXBC wrapper or separate shader manifest is required. Each
`request_key` is the shared portable shader manifest identity. The
`native_stage_key` identifies the translation. With `--mixed-fingerprint`,
`mixed_stage_key` predicts the corresponding native library lookup.
The scanner inventories PSO recipes only. Standalone shader records in
`records.aw2m` do not enter this denominator.

OpenGL (kind 10) uses the original GLSL sources, including the recorded
optimization switch on each stage. The report shows either `vs` and `fs`
or a single `cs`. The `glsl_...` profile describes the original version
directive. The shared translator decides support. The tool checks the
complete program interface and fixed draw contract before crediting
translation. These requests use the portable manifest key, the OpenGL
stage key with an empty namespace in `native_stage_key`, and optionally
the unfiltered mixed lookup in `mixed_stage_key`.

The direct OpenGL compiler reports `naga` as its producer. Only this
adapter accepts it. It requires the typed OpenGL binding metadata, original
source identity, exact optimization flags and verified library provenance
in the strict namespace. A generic Naga library cannot pass. OpenGL and
SM1–3 records have no measured selection key.

For DXBC and DXIL raster and compute, `device_variants[].evidence` identifies renderer
lifecycle events. A memory hit needs a matching earlier build in this run.
Three other paths bypass those events. Each requires exactly one new device
pipeline build and zero cache hits or failures during the isolated call.

* `state_object_and_device_build_counter` checks the returned native ray
  state object, all identifiers, the single library and its key.
* `sm13_pair_and_device_build_counter` links the two prepared libraries
  through `metal::sm13::link_prepared` and the renderer's draw descriptor.
  This proves a local device link. Sealed replay separately requires every
  persisted dependency. The scanner never activates or verifies a package.
* `opengl_program_and_device_build_counter` uses `Program::link_prepared`
  and the renderer's device key. It compares the returned layout and every
  linked stage's metadata with the supplied libraries.

## Joining and comparing reports

All keys are 32 lowercase hex digits. Use full keys across tools. Counts are
unique recorded recipes, independent of invocation frequency.

* `records_hash` hashes the entire file. `manifest_digest` hashes the sorted
  unique verified frame keys. It describes only the inventoried set on a partial
  scan. Each frame must pass length and XXH64 checks. Opaque or malformed
  checksummed frames retain their raw payload hash, version, kind, first offset,
  framed size and occurrence count in the original file. Scanning continues
  after them. An untrustworthy frame stops the scan and reports the remaining
  byte count. All decodable blob references must match their content addresses.
  Known stage adapters also check the original container checksum, profile and
  canonical root image. `inventory_complete` and `coverage_complete` separately
  describe input accounting and success at the requested level.
* `recipes[].portable_recipe_key` identifies the exact recorded payload.
  The scanner uses the shared `PsoRecipe::renderer_key()` for the renderer
  identity, even if that primary variant has no record of its own. Only the
  exact recorded key selects a row for `--validate-recipe`.
  `policy_key` is its compute recipe hash or its graphics recipe hash with
  `with_icb = !lazy_icb`. Other kinds have no selection key. Join a renderer
  frame's `portable_recipe_key` against **renderer_recipe_key**. For compute
  and ordinary graphics this equals `policy_key`. For mesh it identifies
  the base recipe with `with_icb = false`. Other supported groups retain
  their exact key. Group duplicate renderer keys before summing frame
  weights and check the requested device variant. A lazy ICB request
  may have a separate recorded row. `required_icb_states` lists each needed
  variant. Successful `device_keys` follow that order. `device_variants` records
  the evidence for each variant, including in-run reuse. Device and artifact keys can change
  with the compiler namespace, device, OS or runtime specialization.
* For DXBC and DXIL stage groups, `stages[].request_key` is the converter-independent `CompileRequest::cache_key("")`
  for the original bytes, root, implicit entry and native renderer options.
  `reference_request_key` retains the historical lookup request where the
  two sets of options differ. In particular it omits the native fragment
  target projection. Changes to color width or live output lanes can split
  native requests that share one reference key.
  For ordinary stage groups, `group_key` hashes ordered stage names and request keys using
  `native-coverage/stage-requests/v1`. Equal groups can still differ in fixed
  state, layout, policy or link outcome. Compare `profile`, `source_entry`,
  `msl_hash`, `producer`, `metal_entry`, `artifact_key` and `metallib_hash` where
  available. `summary.compile_attempts` counts actual library builds before reuse.
* `blocker` records the first failing phase and typed category
  (`unsupported`, `invalid` or `error`). Stage diagnostics remain separately
  available even for rejected groups. `summary.first_blockers` groups by
  category, phase, stage and short reason, retaining affected recipe, request
  and shader counts and an example key. A group failure includes all stages in
  those distinct counts. Read `blocker.detail` for the original diagnostic.
* With `--mixed-fingerprint`, the raster and compute rows also give the
  compiler's `mixed_group_key` and each stage's exact `mixed_stage_key`
  for the **unfiltered** mixed namespace. Ordinary graphics and mesh keep
  the specialized pixel request in both keys. Geometry and tessellation include
  both request variants in the group identity and use the reference request
  for the stage lookup. For whole ray states, `ray_state.mixed_dispatch_key`
  identifies the single dispatch library. These are predicted lookup keys. Computing them
  runs neither reference translation nor policy selection.

```sh
jq '.summary.first_blockers[:10]' scan.json
jq -r '.recipes[] | [.portable_recipe_key, .renderer_recipe_key, .policy_key, .group_key,
  .translation, .metallib, .linked_pso, .dispatch, .blocker.category] | @tsv' device.json
```

To find lost device coverage on the same input, compare exact recorded keys.
Check the compiler identities separately. They normally change across builds.

```sh
jq -s '
  def linked: [.recipes[] | select(.linked_pso == "passed") | .portable_recipe_key];
  if any(.[]; .requested != "link" or (.inventory_complete | not) or (.setup_errors | length) > 0)
    or ([.[] | [.records_hash, .target, .gpu_family, .device, .build_recipes]] | unique | length) != 1
  then error("need two comparable device reports")
  else (.[0] | linked) - (.[1] | linked) end
' previous.json device.json
```

To annotate the rows from [frame-report](../../../../docs/FRAME_RECIPE_REPORT.md),
use the same verified recipe set for both commands. Keep each frame row once
and attach all matching coverage records. An empty array means the join has
no verified match. Inspect the variant and device keys before interpreting
link evidence. A frame's original device key can differ from a strict build.

```sh
cargo opsdb -- frame-report "$REPORT" --pso-manifest "$manifest" --json >joined.json
jq --slurpfile scan device.json '
  .data.pso_join as $frame | $scan[0] as $s |
  if ($scan | length) != 1 or $s.schema_version != 1 or $frame.schema_version != 1
     or ($s.inventory_complete | not) or $s.setup_errors != []
     or $s.manifest_digest != $frame.manifest.content_digest
  then error("need matching complete inventories") else . end |
  (reduce ($s.recipes[] | select(.renderer_recipe_key != null)) as $r
    ({}; .[$r.renderer_recipe_key] += [$r | {portable_recipe_key, policy_key,
      required_icb_states, device_keys, translation, metallib, linked_pso, dispatch, blocker}])
  ) as $by_key |
  $frame.rows[] | .coverage = (if .match_status == "matched"
    then $by_key[.portable_recipe_key | ascii_downcase] // [] else [] end)
' joined.json
```

Optional `--mixed-fingerprint` calls
`dxil_metal::native::compiler_fingerprint(CompilerPolicy::PreferNative)` with
`PORT_SHADER_SELECTION` removed in a separate process. It requires reference
tools and the macOS target. The resulting `mixed_compiler` identifies the
unfiltered mixed build for an independent measurement gate. `native_compiler`
identifies the strict build used for validation. This tool writes no selection.
Use only independently proven policy keys for promotion. Linking supplies no
correctness or performance measurement.

For a separately approved `PORT_SHADER_SELECTION`, the first two lines are
`port-shader-selection-v1` and `compiler <mixed_compiler>`. Follow them with
one `native <policy_key>` line per approved key, sorted and deduplicated.
Use UTF-8 with LF after every line and no comments. Recompute the unfiltered
identity for the exact build and target before consuming measured approvals.

## Renderer interfaces

The example uses the following public functions under
`d3d12_metal::metal`. They are also available to other offline readers.
There is no new runtime switch, manifest format or dependency on the example.

* [pso_manifest](../../src/metal/pso_manifest.rs) provides
  `blend_from_portable(PortableBlendDesc) -> BlendDesc`.
  `restore_ray_state_inputs(&RayStateRecipe, read_blob) -> Result<StateObjectDesc, String>`
  checks hashes and restores deferred roots and the complete state graph.
  `validate_ray_state_inputs` takes the same arguments and returns
  `Result<(), String>`. Both accept `read_blob: impl Fn(u128) -> Result<Vec<u8>, String>`.
* [pipeline](../../src/metal/pipeline.rs) provides
  `portable_blend_state(&BlendDesc, &[u32], u32) -> Result<BlendState, String>`
  for render target formats and sample count.
  `portable_pixel_options` takes the same arguments plus the `u32` sample
  mask and returns `Result<CompileOptions, String>`. Both work without a device.
* [GraphicsPipeline](../../src/metal/pipeline/graphics.rs) exposes
  `new_geometry_in_cache` and `new_tessellation_in_cache`. Both accept
  `&PipelineCache`, `Arc<RootSignature>`, `&GraphicsDesc`, the extra stages,
  `label: &str`, `immut_opt: bool` and `pso_opt_v2: bool`, in that order.
  Geometry takes one GS slice. Tessellation takes HS and DS slices followed
  by an optional GS slice. Each slice is `&[u8]`. Both return
  `Result<GraphicsPipeline, String>`.
* [sm13](../../src/metal/sm13/portable.rs) provides
  `link_prepared(&PipelineCache, &Sm13Recipe, &CompiledShader, &CompiledShader) -> Result<u128, String>`.
  Supply vertex then pixel. The result is the device pipeline key.

## Tests

```sh
cargo test --locked -p d3d12-metal --example native-coverage --target aarch64-apple-darwin -- --test-threads=1
MTL_DEBUG_LAYER=1 cargo test --locked -p d3d12-metal --example native-coverage --target aarch64-apple-darwin -- --ignored --test-threads=1
cargo check --locked -p d3d12-metal --lib --example native-coverage --target aarch64-apple-ios
```

The ignored tests require Xcode Metal tools. The cross-build test builds
iOS libraries from original legacy, raster, compute and OpenGL inputs and
checks that no device work received credit. The device tests need a
physical Metal 4 GPU. They link
project-owned DXBC and DXIL compute fixtures, a vertex and pixel pair, a
depth-only pipeline, direct and amplified mesh pipelines, geometry,
tessellation with and without geometry (including array and viewport
indices read by the pixel shader), a procedural ray state, an original
SM2 token pair and OpenGL draw and compute programs. They check both variants of lazy graphics and mesh
ICB recipes, including reuse of an earlier build in the same process and
restricted validation of one exact record.

The parallel test compares entire JSON reports and exit codes from fresh
serial and two-job processes. It checks shared requests, ordered links,
source notes outside a selected subset, an unknown frame, cache-only misses
with a zero memory budget and retries after real scratch directory failures.
Another test measures two actual libraries, limits the cache to the larger
of their sizes and checks that either completion order triggers detection
of a partially filled batch.
