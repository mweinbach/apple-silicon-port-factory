# Select compute dispatches for replay

Give `frame-report` a frame breakdown and the portable PSO manifest from the same
capture. The command reads local files. It does not load a converter, run the game,
write a cache or require a GPU.

```sh
# CACHE is the packaged Contents/Resources/ShaderCache or an equivalent capture root.
recipes="$CACHE/pso/pso_manifest"
cargo opsdb -- frame-report "$REPORT" --pso-manifest "$recipes" --scene route-a --top 5
cargo opsdb -- frame-report "$REPORT" --pso-manifest "$recipes" --scene route-a --json > joined.json

# If the pilot list is nonempty, inspect its first candidate and the corresponding frame.
jq '.data.pso_join | .rows[.pilot_row_ids[0] // empty]' joined.json
frame=$(jq -r '.data.pso_join | .rows[.pilot_row_ids[0] // empty].example.frame' joined.json)
if [ -n "$frame" ]; then
    cargo opsdb -- frame-report "$REPORT" --pso-manifest "$recipes" --frame "$frame"
fi

# Optional. Narrow the pilot list using the results of a separate instruction review.
cargo opsdb -- frame-report "$REPORT" --pso-manifest "$recipes" --cs-shortlist selected.txt
```

The manifest argument accepts a directory or its `records.p2m` file. The scene
label defaults to the report path. Use a distinct label per recording when comparing
scenes. `--top` limits the human lists. JSON keeps all retained evidence. Omitting
`--pso-manifest` preserves the original human and JSON formats, including the
`breakdown-report` alias and the existing single-frame JSON shape.

## What to capture

The join adds `data.pso_join` (schema 1) to the ordinary envelope. IDs index the
`rows` or `groups` array in that result only. Use the full keys to compare runs.

| Ordered list | How to use it |
| --- | --- |
| `pilot_row_ids` | Inspect these first. Each passes the declaration screen, has a known device key and has a timed, isolated single-dispatch example with a location. Check its instructions before capture. |
| `capture_row_ids` | Investigate expensive compute work even when it needs more compiler features. Requires a matched recipe, a positive solo time and observed solo dispatches. |
| `isolate_group_ids` | Reprofile these shared or incomplete groups containing matched compute work. Each group lists possible contributors and carries its duration once. |
| `example_row_ids` | Inspect isolated compute examples among the retained frames. This list works even when the window tables omitted a shader. |

The first two lists use solo encoder time. The third uses whole group time and the
fourth uses the selected example's encoder time. Each ranks positive `excl` values
first, then positive raw durations where `excl` is unavailable. A row's `example`
prefers a timed, isolated single dispatch with a complete location. Otherwise it
prefers isolation, positive time, a single dispatch and then cost, in that order.
Check `isolated` and `encoder_dispatches`. A location identifies a frame, submit,
queue, list and encoder. A batched encoder gives no dispatch order. Threadgroup size in `variant`
does not give the grid size.

Read the window limiter, waits, pipeline builds and GPU breakdown before choosing a
target. Capture the original dispatch shape, indirect arguments if any, bindings,
resource contents and expected outputs for replay. For ambiguous timings, record
a short `PORT_FRAME_BREAKDOWN` window with `PORT_PASS_TIMING=2` and full contributor
IDs. Splitting can change overlap. Confirm with normal scheduling.

When `gpu_passes.overflow` is nonzero, retry a diagnostic window with
`PORT_PASS_TIMING_MAX_SLICES=3`. A list normally has 256 timestamp pairs.
The setting accepts 1 through 8 and limits how many slices one list can
borrow from the existing pool. Extra slices are reserved on demand and
stay live until the submitted list finishes. The pool still has eight
heaps with 4,096 entries each. Large lists can leave fewer slots for
concurrent recordings. Inspect `no_slice`, `overflow` and `bad` on every
run. Increasing capacity cannot repair missing timestamps on empty work.
Use the same instrumentation for both arms of a measurement and retain
the original incomplete run. Unset the variable to restore the one-slice
limit.

For a separate diagnostic run, set `PORT_PASS_TIMING_COMPUTE_BOUNDARIES=1`
alongside pass timing. Empty compute encoders and zero-grid indirect
dispatches may leave both in-encoder timestamps at zero. This mode writes
one timestamp before opening a regular compute encoder and another after
closing it. It covers blit work in those encoders too. Render timestamps
keep their original stages. An opaque MetalFX pass following compute
starts at the command-buffer boundary and keeps its post-wait endpoint.

The report labels this mode `compute_command_buffer_boundary` or
`per_operation_split_compute_command_buffer_boundary`. These intervals
include synchronization and can serialize unrelated work. An empty grid
can take measurable time here even when no shader invocations ran. Never
use the values as shader durations or as evidence for promotion. Inspect
the raw validity counters, keep the original run, then unset the variable
and measure normal frames for performance decisions.

## Identity and verification

The loader checks record framing, version and checksums and hash-verifies **every**
referenced root and stage blob. An unreadable or damaged manifest fails the command
with exit 4. This checks portable recipe contents only. It does not check an app
signature, compiled library inventory or device archive. Repeated identical records
collapse. The manifest summary gives its content digest, counts and unmatched keys.
The latter can include work absent from the retained part of a profile.

Each row identifies the scene, full portable key, active and base device keys,
compiled stage keys, variant inputs, report-local contributor IDs (`contributor_ids`)
and PSO object IDs. Recreated objects with the same identity share a row. Each group
lists the contributing rows and the specific IDs present in that group. Unknown
device keys stay separated by contributor ID when available. The device key names
a pipeline cache variant. The join preserves the report's target metadata and never
infers the recording GPU, OS or compiler from the analysis machine.

For a mixed run inspect `stage_producers` beside `compiled_stages` on the
joined row. Each name comes from the bound artifact, including a cache hit.
For example, one graphics pipeline can have a `native-dxbc` vertex stage
and a `native-dxil` pixel stage. `unrecorded` means the artifact predates
producer metadata. Missing values cover older reports, absent stages and
synthetic work without a source artifact. A stage key describes the linked
input even if a variant elides a null pixel stage. Check the variant flags.
The promotion tool also decodes the saved libraries and checks the reported
producers when available.

- `matched` requires the full 32-hex-digit portable recipe key. `original.stage_hashes`
  and `original.root_signature_hash` identify the input blobs. For a hash `h`, read
  `blobs/<first two hex digits>/<h>.bin` under the manifest. The compact shader tag
  and `compiled_stages` describe runtime work and cannot identify these original bytes.
- `missing` covers absent, malformed and unrecorded keys. Synthetic utilities and
  legacy reports remain visible. An ID-only reference can resolve through a consistent
  contributor definition in the same report, including a pipeline lifecycle event.
  A build without a GPU observation never creates a row.
- `ambiguous` covers conflicting contributor definitions, incompatible pipeline kinds
  and distinct recipes under one portable key. Inspect `reason` and `conflicting_keys`.
  No candidate wins by order. A verified recipe may still have unknown shader semantics.

`original.eligibility` applies only to the initial DXIL compute experiment. The existing
DXBC and root readers expose the profile, entry, SFI0 bits, PSV0 bindings, wave range
and direct-heap permissions. `excluded` names known restrictions in
`unsupported_features`, including non-compute work, legacy streams, extra feature
bits, counters, arrays and resource kinds outside the single-register buffer and
plain 2D subset. `unknown` records missing evidence. `metadata_candidate` means the
available declarations passed. Root permission alone never establishes heap use.
The screen allows 64 UAVs and additional typed UAV load formats, which still need view
checks. It does not inspect reachable operations, stores, precision, aliasing, actual
bindings or device support. Expect more candidates than the disassembly filter in
[the study](design/SHADER_PIPELINE_EVIDENCE.md). No row proves native compilation,
replay correctness or a speedup.

## Timing and coverage

Joined timing totals are milliseconds per frame. Each example gives the elapsed
and overlap-adjusted milliseconds of that one encoder. `dur` is elapsed duration and
can overlap. `excl` is the profiler's submission-order overlap adjustment. An isolated
copy queue can have its own accounting. Neither field proves critical-path cost.
A null measurement means unknown. Zero in a subset applies only to that subset.

- `groups` follows the window's capped `top_shaders` table. With `--frame`, it uses
  only that frame's retained encoders and converts microseconds to milliseconds.
  Missing frames have no measurements. The window and limiter stay as context.
- A verified solo contributor receives `exclusive_dur_ms` and `exclusive_excl_ms`.
  Mixed or incomplete groups give each possible contributor an upper bound
  (`mixed_encoder_dur_ms`, `mixed_encoder_excl_ms`). Never sum these bounds or divide
  group time by dispatch share. A complete group with multiple variants of one recipe
  has `sole_recipe_key` but keeps its variant bounds. Unresolved solo work and empty
  encoders retain `unattributed_*` time. When a legacy group has only a last-shader
  label, its dispatch count stays on the group. No row receives those dispatches.
  The join checks contributor counts and reconciles operation counts within the
  profiler's rounding precision before treating a listed group as exclusive.
- `listed_group_totals` counts each listed group once. `reported_mixed_encoder_dur_ms`
  is the independent whole-window mixed duration when recorded. `unlisted_group_dur_ms`
  estimates the omitted raw duration from rounded kind totals. These views overlap.
- A row's `timing_source` identifies its coverage. A `by_contributor` window rollup
  supersedes the same ID's listed groups. For `partial_window`, only uncovered IDs
  contribute additional visible operations. Shared group time enters once. Several
  positive mixed rollups for one variant have unknown overlap and yield a null bound.
  `top_shaders_subset` covers only listed groups. A contradictory rollup has a
  `rollup_problem`. Position buckets (`top_passes`) can combine different contributor
  sets. They supply identities only. Pipeline lifecycle durations never enter GPU time.
- Window `dispatches_per_frame` uses the recorded rate where possible, otherwise the
  rounded operations per encoder times encoders per frame. A selected frame reports
  actual counts. The profiler retains selected slow frames and caps submissions.
  Timeline examples supply locations only for window reports. A row seen only there
  or in position buckets has `no_window_timing`. Use `--frame` to examine a retained
  example without extrapolating it across the scene.

## Applying an instruction review

Declarations alone can miss an operation such as `textureGather`. If a separate
review has selected original compute shaders, pass `--cs-shortlist FILE` alongside
the manifest. Use one full 32-digit hex `original.stage_hashes.cs` per line. The
command ignores blank lines and duplicate hashes. An empty file selects nothing.
This is also the hash list format written by the study's static filter.

The report records the supplied set in `cs_shortlist` and membership in each
compute row's `cs_shortlisted`. Both are null without a list. Membership only
narrows `pilot_row_ids`. It leaves the other rankings, timings, verified matches
and declaration evidence intact. The command cannot verify how the caller chose
the hashes. A review can narrow the search across variants sharing shader bytes,
but each root layout, specialization and dispatch still needs its own checks.

## Integration

In `port_factory::frame_report`, pass the parsed breakdown to
`join_frame_recipes(doc, manifest_path, scene, frame, shortlist)`. The last argument
is an optional `&BTreeSet<u128>` of original compute hashes. The function returns
the join object as `anyhow::Result<JsonValue>`. For human output, pass that object to
`format_frame_report_with_join(doc, options, Some(&join))` using the same frame.
Existing callers can keep using `format_frame_report(doc, options)`. No runtime
flags, cache format changes or additional libraries are needed to read a capture.

Run the authored fixture and CLI checks with

```sh
cargo test -p port-factory --lib --target aarch64-apple-darwin -- frame_report --test-threads=1
cargo test -p port-factory --test frame_report --target aarch64-apple-darwin -- --test-threads=1
```
