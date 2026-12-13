# Approving a measured shader selection

`promote.py` reviews **one complete trial selection on one target**. It reads
saved files offline. It never launches a game, tunes a shader, combines trials,
changes a default or installs a policy. A pass applies only to the tested group.
Keep the plan, raw captures, readbacks, logs and audit together locally.

This is the exact-output Direct3D 11/12 subset of the
[compiler proposal](../../docs/design/NATIVE_SHADER_PIPELINE.md#proof-required-to-promote-a-variant).
It needs a build that implements `PORT_SHADER_SELECTION` in `prefer-native`.
A build that ignores the selection fails the namespace check. Mesh, geometry,
tessellation, ray state, standalone stages, live Vulkan and other targets need
different evidence and policy support. Inventory membership alone says nothing
about translation, execution, correctness or speed.

## Identify the experiment

Use Python 3.9+ and the repository's Rust toolchain. The small standalone
[Rust reader](identity.rs) uses this checkout's `dxil-metal` manifest codec,
compiler and cache decoder. The Python driver runs it with Cargo locked and
offline. Populate dependencies once if necessary. Run from the repo root on the
build Mac with the same sources, SDK, converter libraries and deployment target
as the runner. Use an isolated working directory outside tracked sources.
When changing `dxil-metal` dependencies, refresh this tool's separate
`Cargo.lock` against the workspace versions and rerun the host tests.

```sh
export CARGO_TARGET_DIR="$PWD/target" CARGO_BUILD_JOBS=4
tool="$PWD/tools/shader-promotion/promote.py"
cargo fetch --locked --manifest-path tools/shader-promotion/Cargo.toml
cargo build --release --locked -p port-loader --bin port-runner
cargo build --locked -p port-factory --bin port-factory
runner="$CARGO_TARGET_DIR/release/port-runner"
factory="$CARGO_TARGET_DIR/debug/port-factory"

# Set STUDY to a private directory and PSOS to a frozen local copy of
# the recorded pso_manifest directory. Use the actual deployment version.
export PORT_SHADER_TARGET=macos-27.0 PORT_SHADER_BACKEND=inprocess
export PORT_SHADER_CACHE_FALLBACK=0
"$factory" pso-prewarm --pso-manifest "$PSOS" --inspect --verify-blobs --json
"$tool" inventory "$PSOS" > "$STUDY/inventory.json"
"$tool" compiler
```

`inventory` rejects a damaged record tail or missing/corrupt referenced blobs.
Its `manifest` is the portable content digest. `recipes` maps selectable policy
keys to kind, root signature hash and original stage input hashes. `aliases`
maps raw keys to policy keys. Compute uses the exact encoded recipe hash.
Graphics hashes the same recipe after setting `with_icb = !lazy_icb`. Both
ICB forms therefore share a decision. Use the full 32 lowercase hex digits.
Shader hashes, compiled stage keys, PSO device keys and shortened profiler
labels are different identifiers.

`excluded` maps the other raw recipe keys to their manifest kinds. A reader
with the DXR codec inventories kind 8 as `raytracing` and checks its referenced
roots and libraries along with the other input blobs. An older reader refuses
the incomplete decode. Upgrade it before studying a mixed manifest. A full ray
state cannot be selected or split into independent stages by this tool. Inline
queries still follow the enclosing compute or graphics recipe and must pass
the same checks as any other candidate.

Make a **private trial** for B by hand before collecting data. Use the
`compiler` value printed with the selection unset. This is the exact unfiltered
`dxil_metal::native::compiler_fingerprint(CompilerPolicy::PreferNative)`.
The trial must already be canonical UTF-8, one LF after each line, no comments,
blank lines or duplicates. Replace the placeholders and include one sorted
`native` line per normalized key.

```text
port-shader-selection-v1
compiler pf2-mixed-<32 lowerhex>
native <32 lowerhex>
```

```sh
"$tool" compiler --trial "$STUDY/trial" > "$STUDY/build.json"
```

That command opens the actual selected pipeline in a separate process. The
result includes `deployment`, `compiler`, MSC `reference`, the distinct selected
`candidate` cache namespace and `selection_sha256`. Keep A on MSC throughout.
Use the trial only in the isolated B process. Unfiltered `prefer-native` can
change more recipes and cannot serve as B. Rebuild and start a new study if
a producer, layout, target or decision changes.

## Compare compute filters

The [offline compute example](../../docs/COMPUTE_FILTERS.md) rebuilds a
compute recipe with pinned pass lists. It checks the original blob hashes
and the translation contract before writing MSL, a library and a report.
Use its AIR counts to identify changes to measure on the target device.

## Check fragment draws

The [physical draw verifier](FRAGMENT_DRAWS.md) checks the route, pixels
and validation logs for one generated fixture in two fresh processes.
Use it to test descriptor faults and recovery before replaying original
game draws. Fixture checks alone cannot qualify a performance change.

To count completed checks during a diagnostic launch, enable encoder
statistics and add the fragment filter target to the runner log filter.
For example, set `PORT_ENC_STATS=1` and
`RUST_LOG=warn,d3d::fragment_filters=debug`. Read the current process log
from the launch directory. The launcher may have redirected stderr.

```sh
python3 tools/shader-promotion/fragment_routes.py "$RUNNER_LOG"
```

The reader groups reports by **fragment shader key**. More than one
pipeline recipe can share that key. An empty grid counts separately
from a nonempty fallback. A fallback code identifies the first failed
preflight condition. A trace can contain identical records for consecutive
draws. Use one log and keep each occurrence. The reader exits with status
1 for no reports and 2 for a malformed diagnostic or unreadable file.

The renderer logs a check after GPU completion and validation of the
route record. An earlier error can prevent reporting. A selected grid
says nothing about fragment coverage, pixels written or elapsed time.
Compare against the original arguments and readbacks separately. Leave
these diagnostics off during timing.

## Check binary32 bounds

Use the [float bounds test](float-bounds/README.md) for bitwise comparisons
of the original clamp, its numeric forms and a deliberately reversed order
over all binary32 encodings on one GPU. Keep these results separate from
the linked-shader and launch comparisons.

## Diagnose a packed append buffer

Use [append_streams.py](append_streams.py) offline when independent shader
inspection establishes one contiguous reservation per nonempty wave, one
possible record per coordinate and increasing row-major lane order within
each disjoint wave tile. Establish the lane mapping on the target device.
The tool cannot infer that mapping or whether a later pass observes the order.

Supply three pairs of raw little-endian buffers. Each pair contains one
32-bit word count and the complete fixed-capacity array of 32-bit records.
Each record packs X into the low bits, then Y, then the payload. For example,
the following invocation uses 13 bits per coordinate and six payload bits.

```sh
python3 tools/shader-promotion/append_streams.py \
  --grid 1424 800 --extent 1418 798 --wave 8 4 --bits 13 13 \
  --before "$STUDY/in.count" "$STUDY/in.words" \
  --reference "$STUDY/ref.count" "$STUDY/ref.words" \
  --candidate "$STUDY/out.count" "$STUDY/out.words"
```

The grid includes padding. The extent identifies the logical rectangle at
the origin. The tool retains padded lanes and zero payloads, verifies the
seeded prefix and unused tail against the initial bytes, and checks every
appended record for invalid coordinates, split waves and lane order. It
compares the full buffers and separately reports missing coordinates and
changed payloads. The first coordinate in each category follows image order.

Exit 0 requires a valid byte match, 1 indicates a byte difference and 2
indicates invalid input. A permutation of intact intervals still exits 1.
Keep all original bytes and check every other resource independently. This
diagnostic cannot approve a trial or override a failed comparison.

## Inspect static branch counts

Use `branch_sites.py` to find repeated work before scheduling a timing run.
Save the single-module listings from the original DXIL and the two linked
libraries for one recipe. Use the entry name from each listing.

```sh
dxc -dumpbin "$PS_DXIL" > "$STUDY/guest.ll"
xcrun metal-objdump --metallib --disassemble "$CONTROL_LIB" > "$STUDY/control.ll"
xcrun metal-objdump --metallib --disassemble "$TRIAL_LIB" > "$STUDY/trial.ll"
python3 tools/shader-promotion/branch_sites.py \
  --stage guest "$GUEST_ENTRY" "$STUDY/guest.ll" \
  --stage control "$CONTROL_ENTRY" "$STUDY/control.ll" \
  --stage trial "$TRIAL_ENTRY" "$STUDY/trial.ll" > "$STUDY/sites.json"
```

The JSON separates conditional and unconditional LLVM `br` instructions
and counts `switch` separately. Use `branch_sites` for the sum of both
opcodes. Use `branch_successors` for their outgoing edges. Each switch
has one default and one edge per case, even when several cases share a
destination. Each conditional branch contributes two edges. Other transfer
instructions have their own counter. Replacing a branch chain with a
switch can change all three counts without reducing GPU work.

Compare `entry` with `module`, which
includes all helper bodies once, even when called more than once or only
on a rare path. A smaller entry can hide costly calls. The texture counts
separate single reads, block reads, gathers and samples by intrinsic name.
A two-texel Metal block read contributes one to `texture_block_reads` and
zero to `texture_reads`. A four-component gather contributes one to
`texture_gathers`. Include all four categories when checking for extra
texture work. Mutually exclusive paths can each contribute sites. The listing hash covers the decompressed text, including headers.
Keep the original bytecode, library hashes, compilation settings and
descriptor layout alongside it. This diagnostic cannot verify their
identity, count executed instructions or qualify a performance change.

## Measure device code for the same pipeline

To check whether a smaller AIR entry survived pipeline creation, capture
one pipeline per Metal 4 archive on the target device using
`MTL4PipelineDataSetSerializer` with `CaptureBinaries`. Record the recipe,
stage digests, descriptors, device, OS and compiler identity. Verify that
each archive reloads with that descriptor and that the resulting pipeline
is the one used for the readback. Keep these device archives local and
separate from portable libraries.

```sh
python3 tools/shader-promotion/metal_text.py \
  --stage mesh --stage fragment \
  --archive control "$CONTROL_ARCHIVE" \
  --archive trial "$TRIAL_ARCHIVE" > "$STUDY/device-text.json"
```

The diagnostic uses the installed `metal-lipo` and `metal-objdump` via
`xcrun`. It expects one Apple GPU architecture and one object per requested
stage. It rejects ambiguous sections, absent entry symbols, unsupported
tool output and archives over 64 MiB. Compare `text_bytes` and
`text_sha256` for each stage. Each symbol span runs to the next function
or the end of the text section and includes any padding. An unchanged
mesh text digest helps isolate a fragment experiment. Identical text
alone cannot establish identical descriptor state, specialization data
or runtime behavior. Use GPU timestamps and actual attachment comparisons
for performance and correctness. The sizes provide no register, spill
or dynamic instruction counts.

## Freeze a plan before timing

Every document is a UTF-8 JSON object. The following shapes describe the fields.
Angle brackets denote required substitutions. A file reference (`REF`) has
`{"path":"<file>","sha256":"<64 lowercase hex>"}`. Paths may be absolute or
relative to the JSON document containing the reference. `promote.py pin FILE`
prints a reference using the path supplied. Pin the original bytes. Preserve
them even when also keeping decoded data.

```text
plan.json
  schema     "port-shader-study-v1"
  target     TARGET
  build      <entire build.json object>
  manifest   <inventory.manifest>
  recipes    [<normalized key>, ...]
  scenes     {<scene name>: SCENE, ...}

TARGET
  api        "d3d11" or "d3d12"
  engine, exe, gpu, gpu_family, os_build, boot, toolchain,
  presentation_cap, power, thermal      <nonempty strings>
  game_sha256, runner_sha256, settings_sha256   <64 lowercase hex each>
  resolution  [<width>, <height>]
  sync        <integer Present sync interval>

SCENE
  role       "target", "held_out" or "guard"
  route      REF
  first      <first measured frame, at least 2>
  frames     <number of consecutive frames, at least 100>
  aa_pairs   <fixed number of control pairs, at least 10>
  ab_pairs   <fixed number of comparison pairs, at least 10>
  cases      {<case name>: CASE, ...}

CASE
  recipe     <one group policy key>
  input      REF
  outputs    {<readback name>: {"bytes": <positive length>, "sha256": <expected digest>}, ...}
```

Use the literal `target.exe` from the report. Record the precise installed
game build, runner and effective settings digests. Retain those files or their
reproducible inventories. Include OS build, physical GPU model and feature
profile, a boot identifier for the shared monotonic clock, Xcode/SDK, Metal
tool versions, caps, thermal band and power mode. Check resolution and dynamic
scaling on the device. Record observed TARGET values independently with every
run. Copying the plan over unobserved fields invalidates the experiment.

Choose **one primary target** and at least one genuinely different held-out
gameplay route in the same engine. Include all other planned scenes as guards.
Keep the held-out route out of tuning and candidate selection. Freeze route
files containing save, input/camera sequence, seeds, timing and settings.
Each scene needs a distinct route digest, separate replay inputs and at least
one case for **each** group member. Include temporal sequences and relevant
edge conditions such as aliasing, descriptor changes, nulls and odd extents.
Pin a complete relocatable input snapshot or a verified inventory of its
parts. Reject unknown pointers or missing state.

Predeclare **every** observable output by name, length and expected SHA-256.
Include written subresources, UAV counters, indirect arguments and untouched
guards. Use the initial sentinel bytes for guard expectations. Establish
expected values independently with authored fixtures, CPU answers, reference
captures and native Direct3D readback for ambiguous operations. Exercise a
known-wrong binding as a negative control. This version requires bitwise equality,
including signed zero and NaN payloads. Quarantine cases needing tolerances or
valid outcome sets until an operation-specific comparator exists. Do not replace
the original output with a rounded value or a screenshot.

Keep the plan digest independently, before examining results. Increasing the
sample count after looking, dropping runs or trying several groups on the
holdout calls for a fresh confirmation plan and untouched route.

```sh
"$tool" check-plan "$STUDY/plan.json" --pso-manifest "$PSOS" --trial "$STUDY/trial"
```

This preflight prints the plan SHA-256 and checks the selected namespace,
manifest, routes, snapshot files and planned coverage. It cannot establish
that the trial will compile, execute or pass. Save the digest as `PLAN_SHA256`
only after checking the intended destination against the printed target.

## Collect evidence

Use a private game installation, drive, save restore and warm AOT cache. Use
separate fresh shader and device caches for each arm. Pin all other knobs.
The following shell fragments show one arm at a time. Supply the actual
`GAME_MANIFEST`, `GAME_DIR`, manifest copy, arm and scene controls.

```sh
export TRANSLATOR_HOME="$STUDY/drive" PORT_AOT_DIR="$STUDY/aot"
export PORT_SHADER_CACHE="$STUDY/$arm/shaders" PORT_PSO_CACHE="$STUDY/$arm/pso"
export PORT_SHADER_MANIFEST=0 PORT_PSO_MANIFEST=0 PORT_PREWARM_SHADERS=0
case "$arm" in
  A) export PORT_SHADER_COMPILER=msc
     unset PORT_SHADER_SELECTION ;;
  B) export PORT_SHADER_COMPILER=prefer-native PORT_SHADER_SELECTION="$STUDY/trial" ;;
  *) exit 1 ;;
esac
"$runner" --manifest "$GAME_MANIFEST" --game-dir "$GAME_DIR" \
  --prewarm-shaders --pso-manifest "$PSOS" --prewarm-jobs 4 --json
"$runner" --manifest "$GAME_MANIFEST" --game-dir "$GAME_DIR" \
  --verify-pso-cache --pso-manifest "$PSOS" --json
```

1. Measure package bytes, cold preparation wall time and first-use stall time
   separately for each arm. Preserve timings, memory methodology, logs and
   cache hit/build counts. A strict miss means investigate and recapture.
2. In separate validation processes, restore **identical** inputs before each
   replay. Enable `MTL_DEBUG_LAYER=1`. Wait for completion, save separate raw
   output files on both sides and inspect validation logs. Require actual
   execution on the reported device variant. A whole-frame golden image from
   `d3d12-replay --golden` can supplement the subresource readbacks. The
   generic frame profiler cannot save or verify these replay inputs and outputs
   for you. Supply them from a capture/replay harness. Stop if any are missing.
3. For timing, turn off validation, overlays, screenshots, PC sampling, split
   encoders and verbose logging. Warm each side and restore the route before
   **every** fresh process. Record all windows on one boot, without overlap.
   Run the planned unchanged A/A pairs first in each scene. Then alternate
   AB, BA, AB, BA (either starting order). Store each pair in actual acquisition
   order. Keep a log of the resolved producer namespace, trial digest, commands,
   environment, skips, failures, translations, thermal state and peak memory.
4. Use the same bounded inclusive-start, exclusive-end window within each
   scene. Choose at least 100 frames so p99 represents a tail. Use more frames
   and pairs when planning for noisy scenes. Ensure the route driver actually
   reproduces the intended gameplay through the end of the window.

```sh
# Set run to a fresh directory, scene to the plan's exact scene name,
# and first and count to that scene's frame window.
unset MTL_DEBUG_LAYER MTL_SHADER_VALIDATION PORT_PASS_TIMING AW2_PASS_TIMING AW2_PC_SAMPLE
export PORT_FRAME_BREAKDOWN_PC_HZ=0
end=$((first + count))
PORT_FRAME_BREAKDOWN="$run/frames.json" PORT_FRAME_BREAKDOWN_RANGE="$first..$end" \
  "$runner" --manifest "$GAME_MANIFEST" --game-dir "$GAME_DIR" \
  --max-frames "$end" > "$run/run.log" 2>&1
"$factory" frame-report "$run/frames.json" --pso-manifest "$PSOS" \
  --scene "$scene" --json > "$run/report.json"
"$tool" inspect "$run/report.json" --pso-manifest "$PSOS"
```

`inspect` reads either the raw breakdown or the complete successful v1
`frame-report --json` envelope. It prints the report reference, window, metrics,
blockers, optional join identity and contributor rows. With `--pso-manifest`
each row gains a normalized `policy_key` (null for unmatched or excluded rows),
`excluded_kind` and `attribution_error`. Use this last field to identify partial
timings and other problems before collecting more runs. Null means this one
row cleared the single-report attribution checks. The window may still be
blocked. Only `evaluate` checks the plan, joint group and measured evidence.
Single-frame output from `--frame` and rounded text summaries cannot qualify.

The [factory recipe join](../../docs/FRAME_RECIPE_REPORT.md) can locate
dispatch examples and conflicting contributors. Keep its full JSON when
available. If `data.pso_join` is present, `evaluate` requires a window join,
the exact plan scene label and manifest digest, and agreement with the raw
target, window, selected rows, stage inputs, device identities, dispatch counts
and times.
An ambiguous or partial joined row for the group blocks approval. The join
is another view of the same capture and contributes no additional samples.
Newer reports include `stage_producers`. The join must agree with the
recorded contributors and each named producer must match the decoded
artifact. Older reports can omit that field. The artifact check still runs.
Plain envelopes and raw breakdowns remain supported. A scene label alone
cannot establish that the recorded route was followed.

### Evidence record

Have the collection harness append observed records to the following structure.
Use JSON booleans and numbers. Names in braces are maps. The notation
`includes` below means to put those fields directly in the same object.
Unknown study fields, duplicate JSON keys and nonfinite numbers fail.

```text
evidence.json
  schema      "port-shader-evidence-v1"
  source      "hardware"
  plan_sha256 <frozen plan digest>
  review      REVIEW
  entries     {<compiled stage cache key>: <SHA-256 of saved .aw2s bytes>, ...}
  preparation {"A": COLD, "B": COLD}
  scenes      {<same scene name>: {"pairs": [[TIMED, TIMED], ...],
                                  "replays": {<same case name>: {"A": REPLAY, "B": REPLAY}, ...}}}

COMMON
  target             <observed TARGET object>
  namespace          <actual reference or selected candidate namespace>
  selection_sha256   null for A, <actual trial file digest> for B
  log                REF

COLD includes COMMON
  package_bytes      <positive integer>
  cold_ms            <positive number>
  first_use_stall_ms <nonnegative number>

RUN includes COMMON
  route_sha256       <observed route digest>
  validation         <boolean>
  validation_errors, skipped, fallbacks   <observed integer counts, each must be zero>

TIMED includes RUN with validation false
  prewarmed          true
  verbose            false
  shader_compiles    <observed integer count, must be zero>
  peak_bytes         <measured positive integer>
  report             REF

REPLAY includes RUN with validation true
  input_sha256       <digest of restored snapshot>
  device_key         <full corresponding timed device key>
  outputs            {<same readback name>: REF, ...}

REVIEW
  by                 <reviewer>
  notes              REF
  held_out_untouched, only_group_changed, complete_readbacks,
  direct_queue_and_encode_cover_work, all_runs_reported    <each must be true>
```

For `entries`, take exactly the non-null `key.stages` of the selected
contributors across both arms. For each key `K` hash
`$PORT_SHADER_CACHE/<namespace>/<first two hex digits of K>/K.aw2s`. Archive
those trees. The tool verifies the digest, copies the bytes into a scratch
cache and asks the runtime's cache-only decoder to check key, checksum, stage
and producer. A must record MSC. B must record native DXIL or native DXBC for
every linked stage. Compute reflection must report the same threadgroup as
the timed variant. This also excludes generated ray dispatch kernels that
carry a compute stage tag without ordinary compute reflection. Fused hit
functions and intersection wrappers are outside the accepted stages. An
older unrecorded producer, missing entry, elided stage, fallback or mismatched
stage blocks approval.

### What the reviewer must establish

Hashes check consistency. They cannot authenticate measurements. The reviewer
must inspect the raw logs, provenance and replay state before signing the
review fields. Record how each check was established in `notes`.

- Verify the plan was fixed, the data came from the stated hardware, the
  measured builds match the recorded binaries, and all launches, failures and
  routes are accounted for. Check identical resources, shader options and
  settings. Verify each actual readback came from its own completed execution,
  including the guards. Check representative source cases and negative controls.
- Join **full** portable keys and device variants to the manifest, original
  stages and roots. Match compiled stage keys to the saved entries and logs.
  Confirm that B actually ran the whole selected group, that everything else
  stayed on the reference path, and that every relevant variant was observed.
  A changed cache namespace can change keys even for unchanged reference code.
- If a scene uses [full DXR](../../docs/design/DXR_SHADER_PIPELINE.md), verify
  the unchanged linked state separately on each side. Check visible exports,
  fused intersection/any-hit functions,
  generated dispatch and intersection helpers, function tables and the device
  link. Include every artifact when preparing and verifying the caches. The
  standalone shader manifest can omit fused and generated artifacts. This
  inventory verifies portable inputs only. It cannot certify the ray link or
  its output. Decline if a change there could explain the result.
- The [profiler](../../crates/port-loader/src/frame_breakdown.rs) can limit the
  contributor rollup and sample only slow frames in `correlated_frames`.
  Check independent traces for missing contributors, other variants, indirect
  work and unresolved IDs. The tool requires exactly one identified contributor
  per selected recipe in each window. A second ID in samples or build events
  can reveal omitted work even when both creations share a device key. Either
  that discrepancy or conflicting definitions for one ID block approval. IDs
  are local to a report. The tool compares device variants and work counts
  across runs. It cannot prove completeness from a ranked table. Decline if
  uncertain.
- Confirm that the Direct-queue meter covers the affected frame and that
  command-stream encode time covers the CPU work. Both are proxies. Check
  async queues, overlap, barriers, MetalFX, copies, host waits, JIT, conversion,
  PSO builds and presentation caps separately. Inspect a GPU capture or
  `PORT_PASS_TIMING=2` diagnostically, then confirm under normal scheduling.
  Isolate displacement into other work and any overlap change that would mimic
  a gain. Reject unexplained shifts. Use a different instrument if coverage is
  insufficient. Neither a busy-time win nor a CPU-limited scene proves higher FPS.

## Audit and publish locally

```sh
check_group() {
  "$tool" evaluate "$STUDY/plan.json" "$STUDY/evidence.json" \
    --pso-manifest "$PSOS" --trial "$STUDY/trial" \
    --cache-a "$STUDY/A/shaders" --cache-b "$STUDY/B/shaders" "$@"
}
check_group
# Compare the independently recorded PLAN_SHA256 and intended deployment.
check_group --expect-plan-sha256 "$PLAN_SHA256" --selection "$STUDY/approved" \
  > "$STUDY/audit.txt" 2>&1
```

The default is audit only. Exit 0 means the requested action succeeded.
Exit 1 means refusal or input/output failure. Exit 2 means bad arguments.
Invalid evidence stops at the offending record. For complete evidence the
audit reports all scene decisions. Only a successful explicit write publishes
the exact tested bytes via an atomic link to a **new** path. Check status and
the reported digest before consuming it. An older destination stays untouched
on failure. Never trim, union or split an approved group without retesting it.

For the approved build set `PORT_SHADER_COMPILER=prefer-native` and
`PORT_SHADER_SELECTION="$STUDY/approved"` for the matching build, prewarm and
package steps. Unlisted and standalone requests stay on the reference path.
Unsupported selected work must fail. The selection format carries the
unfiltered compiler and group keys. **The deployment owner must enforce the
rest of the target** using the pinned plan and audit. Recheck hardware, OS,
settings and producer identities before reuse. Rebuild on changes. Restore the
reference configuration and matching package for rollback. Removing only the
selection while retaining `prefer-native` enables exploration.

### Decision rules

- One paired observation comes from two independent runs of the same scene.
  Recompute pacing summaries from all contiguous frame samples within the
  writer's rounding precision. Check host timestamps, window, sync, capture
  flags and warm pipeline counters. Reject overlapping runs from the first
  recorded Present through the last measured frame, including across scenes.
  A null lifecycle is normal for a window with no events. Check the logs too.
- `gpu` uses `present_pacing.gpu_busy_ms` (merged Direct-queue feedback between
  Presents). `dt` measures inter-Present intervals. `encode` uses
  `cs_encode_ms`. The audit shows mean, p50, p95 and p99 for each. FPS, peak
  memory, package size, cold preparation and first-use stalls are descriptive.
- `group_ms` sums only the selected rows' already overlap-subtracted
  `exclusive_excl_ms` on the covered queue. Require one unambiguous device
  variant per recipe per arm and positive solo work in every window. The audit
  checks the group against total encoder busy time and shows solo duration
  and mixed encoder bounds separately. Mixed bounds can overlap or count the
  same encoder repeatedly. Never credit them as savings. Changes in overlap
  can lower `group_ms` with no change in solo duration. Check both in the audit.
- Positive savings are A minus B, or 100 times that difference divided by A.
  Reverse BA pairs before subtraction. For A/A use first minus second. Estimate
  the median paired saving and an exact central sign interval across pairs.
  For sorted observations, discard the largest possible `k` at each end with
  `2 * sum(comb(n,i) for i in 0..k) / 2**n <= .05`. The remaining extremes
  bound the population median with at least 95% coverage for independent pairs.
  At ten pairs these are observations 2 and 9. Intervals are per metric.
- In **every** scene and guarded metric require the A/A interval to contain
  zero and fit inside ±2%. The lower A/B bound and both order medians must
  rule out losses over 2%. The audit distinguishes a repeatable regression
  from insufficient precision. Both hold the group. This conservative first
  policy guards the group proxy and all the pacing metrics above.
- In the predeclared **target** require a median group saving of at least 10%
  and a median mean-GPU saving of at least 0.25 ms/frame **or** 2%. On the
  qualifying scale the paired lower bound and both order medians must exceed
  the largest absolute A/A interval endpoint. A pass-only improvement cannot
  promote. No result is attributed to an individual member of a joint trial.

A performance decision leaves the separate delivery checks in the proposal
open. Run validation suites, verify the signed bundle and check cold preparation,
strict warm replay, misses and rollback on each destination. Keep device archives
local and cache-only players independent of this build-host tool.

## Tests

```sh
python3 -m unittest discover -s tools/shader-promotion -v
cargo test --locked --manifest-path tools/shader-promotion/Cargo.toml -- --test-threads=1
# On a macOS 27 build host with MSC and Metal tools, also test both real producers.
unset PORT_SHADER_SELECTION PORT_SHADER_COMPILER PORT_SHADER_BACKEND PORT_SHADER_FINGERPRINT
PORT_SHADER_CACHE_FALLBACK=0 MTL_DEBUG_LAYER=1 cargo test --locked \
  --manifest-path tools/shader-promotion/Cargo.toml -- --include-ignored --test-threads=1
```

Python tests use temporary artificial vectors, mock the compiler bridge and
intercept policy publication. Rust tests check mixed manifests, including
blob verification and explicit exclusion of ray state. The opt-in tests pass
Python's canonical private trial for an authored sampler fixture through
the runtime parser. They check selected, unlisted and standalone routing,
stale identity rejection, cache decoding, threadgroup reflection and corruption
handling. They also compile a fused procedural hit function and all three
generated ray helpers and verify that none qualifies as a selectable stage.
These tests supply no gameplay measurements or approvals.
