# Replaying a direct compute dispatch

The existing `d3d12-replay <trace>` modes read the call trace. The separate
`--dispatch` mode runs one self-contained capture on macOS with Metal 4.
It compares every byte of every bound resource against the result of the
original runtime dispatch. Each run restores the captured inputs, including
previous UAV contents.

## Compare standalone libraries

Check both app signatures first. Use the same recorded request manifest
and target for both builds. Set `replay` to the kit's `bin/d3d12-replay`.

```sh
old="$old_app/Contents/Resources/ShaderCache"
new="$new_app/Contents/Resources/ShaderCache"
"$replay" --standalone-keys "$old" > before.json
"$replay" --standalone-keys "$new" > after.json
"$replay" --compare-standalone "$old" "$new" > changes.json
```

Both commands verify the complete sealed inventory. They do not activate
playback, create a GPU device or compile shaders. The default target is
macOS. Append `--target ios` or `--target ios-simulator` for a matching
mobile cache. An older inventory without a standalone manifest cannot
answer this question.

`requests` maps every recorded identifier to its input, expected stage and
library key. `libraries` also includes generated and linked-only entries.
The comparison follows the recorded identifiers, so a namespace change
alone increments `rekeyed_requests` without counting a changed library.
Two requests can resolve to the same library pair. A pair with changed
code marks both requests and counts once in `changed_library_pairs`.

The comparison identifies changes to the producer, stage, function name,
reflection, typed bindings, Metal library or entry format. The full entry
hash includes the key. At a fixed key an unexplained entry hash change is
reported as `entry_encoding`. Keys and hashes are 32-digit hexadecimal
strings. These diagnostic hashes do not authenticate packages.

The comparison writes a report and returns nonzero for a difference.
An invalid inventory, changed manifest or incompatible target fails
without a comparison. A match covers the referenced standalone
libraries only. Check linked stages, device pipelines and rendered
output separately.

## Explain device pipeline counts

The sealed cache records distinct portable recipes. One recipe can require
a primary pipeline and extra pipelines for indirect execution or indexed
vertex checks. Several recipes can also use the same typed key. Count
unique pairs of pipeline kind and key to estimate distinct archive entries.
Keep the number of recorded recipes separate from this estimate.

Set `replay` to the kit's `bin/d3d12-replay` and `app` to the signed
application. Check its signature first. The inventory verifier can detect
a damaged library but does not authenticate an application publisher.

```sh
cache="$app/Contents/Resources/ShaderCache"
"$replay" --pipeline-keys "$cache" > expected.json
"$replay" --pipeline-keys "$cache" --pso-cache "$device_root" > indexed.json
```

The second command takes the same root as `pso-prewarm --pso-cache`.
It selects the sealed inventory and this Mac's GPU and OS. Run after
preparation. It reports a missing key on every affected recipe and exits
with an error. A missing, malformed or busy index prevents a complete
report. Additional device keys can include utility kernels. Always run
the separate `pso-prewarm --verify-only` check to prove Metal can reopen
the required pipelines without compilation.

The JSON lists the first occurrence of each recipe in capture order.
`manifest_records` includes repeats. `pipeline_requests` counts all
entries in those ordered pipeline arrays, including shared keys.
`unique_pipelines` collapses duplicates by kind and key. With the cache
root, `indexed` marks membership per request and `device_index` counts
unique missing and extra keys separately from physical entries across
archives. Device archives bundled inside an app are outside this check.
Use a writable device cache from portable preparation for this comparison.

## Record one command

Run from the repository root. Choose a **new** output file. Captures contain
executable shader code and arbitrary application data, possibly including
proprietary or private material. Keep them local, outside version control.
Only load trusted files and candidate libraries.

```sh
export CARGO_BUILD_JOBS=4 CARGO_TARGET_DIR="$PWD/target"
unset PORT_D3D12_DISPATCH_RECIPE PORT_D3D12_DISPATCH_TRIGGER PORT_SHADER_COMPILER PORT_SHADER_BACKEND PORT_SHADER_FINGERPRINT
mkdir -p "$CARGO_TARGET_DIR/dispatch"
file="$CARGO_TARGET_DIR/dispatch/one.pfd"

MTL_DEBUG_LAYER=1 \
PORT_SHADER_COMPILER=msc \
PORT_D3D12_DISPATCH_CAPTURE="$file" \
PORT_D3D12_DISPATCH_INDEX=0 \
cargo runner --manifest "$manifest" --game-dir "$game_dir"
```

Set `manifest` and `game_dir` to the usual local launch inputs. The same
environment works with a built runner. Set these options **before startup**.

| Option | Meaning |
| --- | --- |
| `PORT_D3D12_DISPATCH_CAPTURE` | New output path. Unset or empty disables all recording. |
| `PORT_D3D12_DISPATCH_RECIPE` | Optional full 32-hex-digit portable compute recipe key from the PSO manifest or pass report. |
| `PORT_D3D12_DISPATCH_GROUPS` | Optional exact dispatch size, written as three positive decimal group counts `X,Y,Z`. These are the arguments to `Dispatch`. |
| `PORT_D3D12_DISPATCH_INDEX` | Zero-based occurrence **after** filtering by recipe and group counts, default 0. |
| `PORT_D3D12_DISPATCH_TRIGGER` | Optional path to a separate regular file. Counting starts when a matching dispatch first sees that file. |
| `PORT_D3D12_DISPATCH_TEXTURE_SUBSET` | Optional [explicit texture selection](TEXTURE_SUBSET.md) for one indexed Texture2D SRV declaration. Replay with omissions requires `--native` and a successful GPU guard report. |

To skip loading screens, set the trigger to an unused absolute path before launch.
Create the file with `touch` when the scene is ready. The recorder remembers resources
and descriptor copies from startup. It leaves the trigger in place and keeps counting
if you remove it. Use a fresh trigger for each run.

The index counts nonempty direct calls to the runtime's
`CommandList::dispatch` on either direct or compute lists. It follows encoding
order across threads. Submission order, indirect work and frame numbers do
not enter the count. Concurrent recording can change that order between runs.
Predicated work takes the indirect path. An unsupported selection consumes
the attempt, logs the reason and leaves the original command in place.
Choose a different index or recipe on the next run.

For discovery, set `RUST_LOG=info,dispatch_capture=debug` and select a large
index during a short run. The debug log lists matching indices, recipe keys,
entries and groups up to selection. Then record the desired occurrence.

For example, a renderer can dispatch the same pipeline at several
resolutions. To record the second call with an 8 by 8 by 32 grid, set
`PORT_D3D12_DISPATCH_GROUPS=8,8,32` and `PORT_D3D12_DISPATCH_INDEX=1`.
Use the recipe filter too if several pipelines have that grid. Calls that
fail either filter leave the trigger and count alone. An empty group
filter accepts every grid. A malformed one disables the recording and
logs an error. The snapshot still contains the actual three counts.

Wait for the new file or `[dispatch capture] wrote` in the runner log before
stopping the process. Some guests redirect stderr. Publication follows
successful Metal commit feedback and validation.
A missing match, an early exit, or a rejected capture yields no new file.
The writer publishes a complete owner-only file without overwriting a
previous capture. In a harness, submit and flush the queue, then call
`wait_for_capture(Duration)` to wait for the path or a diagnostic. Queue
timeline completion can precede feedback.

## Inspect and replay

```sh
cargo build -p d3d12-replay --target aarch64-apple-darwin
replay="$CARGO_TARGET_DIR/aarch64-apple-darwin/debug/d3d12-replay"
"$replay" --dispatch "$file" --inspect
MTL_DEBUG_LAYER=1 PORT_SHADER_BACKEND=cache-only "$replay" --dispatch "$file"
MTL_DEBUG_LAYER=1 PORT_SHADER_COMPILER=msc "$replay" --dispatch "$file" --root-msc --json
MTL_DEBUG_LAYER=1 "$replay" --dispatch "$file" --linear-msc
MTL_DEBUG_LAYER=1 PORT_SHADER_COMPILER=native "$replay" --dispatch "$file" --native
MTL_DEBUG_LAYER=1 "$replay" --dispatch "$file" --metallib "$library" --entry "$entry"
```

* Inspection validates the file and prints keys, dispatch dimensions,
  relocations, view metadata, resource descriptions and image hashes without
  dispatching.
* Reference replay loads the embedded metallib and creates a fresh Metal 4
  pipeline with the recorded entry, threadgroup, specialization and runtime
  pipeline settings. It needs neither the original application nor a
  converter. The device and OS must support that library and its views.
* When recorded replay is available the command requires reference agreement.
  If the recorded kernel completes with different bytes, `--native`,
  `--native-unoptimized` and `--root-msc` still compare their own outputs
  against the same capture. Either mismatch fails
  the command. A reference execution error still stops replay immediately.
  The linear and custom modes require an exact reference match before
  running.
* When inspection reports `guarded_native_required=true`, use `--native`.
  This includes [partial texture captures](TEXTURE_SUBSET.md), unwritten
  raw SRV slots and some fully populated tables. For example, the guest
  may have bound one array slice to a shader that expects a 2D image.
  The recorder keeps the original descriptors and GPU bytes. Native replay
  checks the exact shader and supplies a private compatible view where
  permitted. It compares all retained bytes directly with the recording.
  For a D3D dimension mismatch those bytes are an observation on that
  device. Even a successful comparison cannot establish portable behavior.
* `--root-msc` compiles the original DXIL with the captured root signature
  and runs it with the original descriptor layout and typed-buffer masks.
  Use an empty private `PORT_SHADER_CACHE` and `PORT_SHADER_CACHE_FALLBACK=0`
  for a fresh conversion. Repeat with `PORT_SHADER_BACKEND=cache-only` to
  check the persisted artifact. A miss fails. The `candidate_artifact`
  field identifies the result independently of the recorded library.
* `--linear-msc` uses MSC
  without the root signature and remaps bindings with its linear reflection.
  `--metallib` takes a caller-supplied compatible kernel with the same dispatch
  shape and no function constants. Only use it when you have verified the ABI.
* `--native` compiles the original DXIL and root signature under the strict
  native policy. It prints the actual producer, candidate key and library
  hash. It checks the final pipeline's wave width and records the native
  binding requirements before encoding. An unsupported translation, missing access
  metadata or incompatible view fails the run. The default offline backend
  is in-process. An explicit helper or cache-only backend still applies.
  Set `PORT_SHADER_CACHE` to a private directory before the first build.
  To test the persisted candidate, repeat with `PORT_SHADER_BACKEND=cache-only`.
  Select the exact `PORT_SHADER_FINGERPRINT` if the directory contains several
  native namespaces. A cache-only miss is an error.
* Each comparison prints per-resource byte counts, bytes changed by the
  original dispatch, mismatches, the first differing offset and byte values,
  and a hash. Current JSON reports partition every resource into five
  `byte_outcomes` counts. `all_equal` and `reproduced_change` match the saved
  result. A mismatch either retains the input (`retained_input`), changes a
  byte the capture left identical (`changed_only_in_replay`), or differs
  from both values (`all_distinct`). A retained value cannot establish
  whether a store happened. The batch review reports when an older player
  lacks this diagnostic. All byte differences still count.
  A mismatch or error exits nonzero. A match means exact agreement
  on these inputs. If no byte changed, the report warns that a no-op could
  also match. Choose a dispatch with observable writes. Nondeterministic
  writes or floating-point differences can fail this strict check. Use a
  separate CPU or platform reference to establish source-level correctness.

### Inspect a capture without running it

```sh
"$replay" --dispatch "$file" --inspect --json > inventory.json
jq -e '.schema == "dispatch-inspection.v1" and .status == "inspected" and .executed == false' inventory.json
jq '.bindings[] | select(.class == "uav") | {space, register, psv_kind, binding}' inventory.json
```

The command validates the file, reconstructs the binding plan and reports
the same capture identity used by comparison. It requires no Metal device
or converter. Malformed files return a nonzero exit and `status: error`.
An inspection never counts as a readback.

When joining an inspection to a comparison, require identical `capture`
records and `snapshot_checksum` values. The latter is the verified 128-bit
checksum over all original capture data, including resource contents.
A shader key alone can identify multiple dispatches with different inputs.
The batch checker verifies the checksum against the file and across all
four phases when available. A relocated review retains a null checksum for
an older player. Its SHA-256 input and any raw evidence pins still apply.

Each binding keeps the DXIL declaration, root or table location, heap index
and resource ID where available. Omitted runs, untouched slots, typed nulls,
default views and unknown origins stay distinct. An explicit view retains
its ten D3D words. Metal texture types and formats have their own fields.
For a buffer with a texture view, check both resource IDs. The view can
refer to a different allocation.

Resources include the D3D description, capture-local placement, byte size,
preimage and postimage hashes, and the number of changed bytes. The report
omits raw resource contents and root argument bytes. Hashes are the replay
tool's 128-bit identifiers. Use a cryptographic file hash to pin evidence.
Repeated resource IDs show shared allocation identity. They do not prove
overlapping accesses, execution order or a race. A changed byte says
nothing about which invocation wrote it.

### Locate a difference

```sh
rc=0
python3 scripts/locate_dispatch.py inventory.json comparison.json > positions.json || rc=$?
test "$rc" -le 1 || exit "$rc"
jq '.sides.candidate.differing_resources[]? | {id, first, first_location, bindings}' positions.json
```

The locator preserves the comparison exit status. Zero means a match,
one means a mismatch and two means the reports cannot be joined. It
checks both snapshot identities, the saved output hashes, resource byte
counts and the packed layout. It does not execute or approve a shader.

For a buffer the location is a byte offset. For a texture, each plane
has an array-slice stride and one list of mip layouts. The reported
`x` and `y` are the origin of the texel or compressed block. At a partial
block on a mip edge, the reported width and height cover the remaining
logical texels. A compressed byte does not identify an individual pixel.
Use `z` for a volume and `array_slice` for an array or cube face. The
binding list identifies every retained reference to that allocation,
including views of other mips. It cannot identify which instruction
performed the access.

### Save an exact comparison

Add `--json` to a dispatch comparison to write one `dispatch-comparison.v1`
document to stdout. Save the document even on failure.

```sh
rc=0
"$replay" --dispatch "$file" --native --json > comparison.json || rc=$?
jq '{status, error, recorded_skipped, recorded: .recorded.matched,
     candidate: .candidate.matched, differing: [.candidate.resources[]?
       | select(.mismatches != 0) | {id, mismatches, first}]}' comparison.json
test "$rc" -eq 0
```

The exit status is zero only for `match`. A completed byte difference gives
`mismatch`. An execution or input failure gives `error` with a diagnostic.
Both fail the command. Argument errors such as conflicting replay modes
can fail before a document is written.

`capture` identifies the recorded request and its binding restrictions.
`candidate_artifact` identifies the replacement library once available.
`recorded` and `candidate` each compare an execution against the captured
postimages. A null comparison means that execution produced no result.
Guarded replay requires `--native` and sets `recorded_skipped` when it skips
the original library. On ordinary inputs a completed reference mismatch
still permits an independent native comparison. Both outcomes are retained.

### Repeat a restored dispatch

Use `--repeat 4 --json` to check whether repeated executions produce the
same bytes. The count includes the first execution and must be between 2
and 32. Select recorded replay, `--native` or `--native-unoptimized`.
Each execution recreates the resources from the captured preimages. The
candidate stage is selected once. The command keeps one extra set of
packed readback bytes for the active kernel. These checks include CPU
comparisons and should be kept separate from performance trials.

```sh
rc=0
"$replay" --dispatch "$file" --native --repeat 4 --json > repeat.json || rc=$?
jq '{status, error, repetitions}' repeat.json
test "$rc" -eq 0
```

The schema is `dispatch-repetitions.v1`. The ordinary `recorded` and
`candidate` fields describe the first executions. Each corresponding
`repetitions` series records the strict mismatch count on every execution
and compares later bytes directly with its first run. A stable kernel can
still disagree with the capture. Any strict mismatch fails the command.
An error leaves the series incomplete and retains the prior runs.

`drift_from_first` counts all changed bytes and resources, even when the
same number of bytes differed from the capture both times. The first 64
changed resources per execution include a half-open extent, run count,
first differing byte and current hash. `omitted_details` counts the rest.
Resource IDs and offsets use the same packed layout as `--inspect --json`.
Run `python3 scripts/locate_dispatch.py --repetitions inventory.json repeat.json`
to resolve the first change in each listed resource to a texel or buffer
byte and its bindings. The locator verifies the capture identity, completed
runs and byte counts and preserves the strict exit status.
Scheduling, overlapping writes and numeric sensitivity need independent
controls before assigning a cause to a changing output.

To recheck a whole [pinned batch](../../scripts/check_dispatches.py) without
building any shaders, keep the original replay executable, batch directory
and libraries. Pass the same set of trusted snapshots in any order. They
may have moved. Use a new private output directory outside the batch.

```sh
python3 scripts/repeat_dispatches.py "$bin" "$batch" "$repeats" \
  "$captures"/*.pfd --runs 4 --validated-runs 3
```

The tool checks the executable and snapshot hashes, original raw reports,
validation logs and empty-cache control. It processes one capture at a time.
Each series gets a fresh process and private pipeline cache. Conversion tools
and writes to the source library store are denied. Each kernel runs 2 to 32
times per series. The output records the original verdict, any first-read
changes since the corresponding batch phase, and drift within each series.
Use the saved inventory and phase reports with the locator for byte details.
The command succeeds only if every original and repeated comparison is a
productive match. An error has no stability verdict. Treat these reports
as local diagnostic data and keep them separate from timing trials.

For an ordinary input, run `--dispatch <file> --native-unoptimized --json`
in a separate in-process build to isolate optional DXIL passes. This uses
the measurement tool's private key and never publishes the control to the
production cache. It checks every byte even after a recorded mismatch.
Guarded recordings still require the exact `--native` artifact. Cache-only
players and helper backends refuse to compile the control. A matching
control cannot turn a production mismatch into a passing comparison.

To compare multiple trusted captures, use
[`check_dispatches.py`](../../scripts/check_dispatches.py) on macOS with
Python 3 and the Metal tools. Each distinct SHA-256 gets its own native
build, two cache-only players denied the compiler tools, and an empty-cache
control. Both players must reopen the same artifact. The empty store must
refuse its exact key. All four processes use API validation. The build and
first player preserve the captured shader validation settings with the
Metal GPU validation layer off. The second player enables that layer and
checks the effective validation state of each compute pipeline before use.
The batch returns success only if all three comparisons pass for every input, every
cache check succeeds and every input has a changed byte in the recording.
The summary separates `matches_with_changed_bytes` from
`matches_without_changed_bytes`. Both count as raw byte matches. The
second group cannot distinguish correct execution from a no-op.

```sh
python3 scripts/check_dispatches.py "$bin" out/dispatch-check first.pfd second.pfd
```

Use a new output directory. Its `summary.json` lists the original paths
for each digest. Under that digest, `build`, `replay`, `validated` and
`missing` keep the raw JSON, exit status and stderr. An input that fails
before producing a shader cannot exercise its cache. It counts as an error.
Compare the first two results for run-to-run variation and check the
instrumented result separately. Instrumentation can change arithmetic.
Treat this directory as private because it contains paths and compiled libraries.

To compare two result directories, run

```sh
python3 scripts/compare_dispatches.py out/before out/after --require-pins >review.json
```

The review rejoins by capture SHA-256 and checks the original reports,
exit codes and validation logs. It does not need the game files or a GPU.
Each new summary pins these files by SHA-256. Keep the summary in a trusted
location. Omit `--require-pins` to inspect historical runs whose summaries
predate those hashes. The review marks those inputs with `pinned: false`.

Inspect `readback_changes` per capture and phase. Each changed resource
includes its readback hash and byte accounting, even when mismatch counts
agree. The `changes_from_build` field separates ordinary replay drift from
changes seen with validation enabled. A missing comparison is explicit.
Matching resources must agree on their hash within a run, including the
recorded reference if it ran. Readback hashes help find drift and
cannot establish correctness by themselves. The live checker still compares
every retained byte. Exit 0 requires two fully productive matching batches
with no readback changes. Exit 1 preserves a failed strict result or changed
readback, and exit 2 reports incomplete or incomparable evidence.

For standalone diagnostic replay, set `MTL_SHADER_VALIDATION=1`. Immutable
PSOs normally disable instrumentation. Replay overrides that option only for
diagnostics and refuses a pipeline if Metal does not confirm instrumentation.
A startup banner alone cannot establish that the kernel was validated. Keep
both Metal validation layers off for timing.

Each completed comparison gives `matched`, `retained_bytes`,
`changed_in_capture`, `total_mismatches` and per-resource counts and hashes.
`changed_in_capture` counts bytes that changed between the two recorded
images. A difference in replay is counted separately under `mismatches`.
`first` is null on equality, otherwise it holds the zero-based byte offset
within that resource and the expected and actual byte values. No tolerance,
sorting or special treatment of untouched bytes applies.

Each resource also reports `capture_extent` and `mismatch_extent`. A null
extent means the corresponding count is zero. Otherwise `[start, end)`
spans the first through last affected byte and `runs` counts disjoint
contiguous ranges. This keeps the report bounded for large, interleaved
images. `mismatches_at_unchanged_bytes` counts failing offsets where the
recorded bytes agreed before and after dispatch. Those bytes may still
have been written.

## Use the runner from another compiler

The macOS API is [`d3d12_replay::dispatch`](src/dispatch.rs). This example
takes an already compiled candidate with the runtime root ABI.

```rust
use d3d12_replay::dispatch::{Kernel, Layout, Runner, Snapshot};

fn check(file: &std::path::Path, library: Vec<u8>, entry: &str) -> Result<(), String> {
    let s = Snapshot::load(file)?;
    let runner = Runner::new(&s)?;
    let reference = runner.reference()?;
    if !reference.passed() { return Err(reference.to_string()); }

    let kernel = Kernel::new(library, entry, s.kernel.threads);
    let result = runner.run(&kernel, Layout::Compatible)?;
    if !result.passed() { return Err(result.to_string()); }
    Ok(())
}
```

* `Snapshot::{load,decode,encode,write_new,validate,slots}` expose the contract.
  Use `s.dxil` and the bare canonical `s.root_signature` as compiler inputs.
  Join `s.identity.recipe` to the portable manifest. Keep the full shader and
  device pipeline keys, device string, specialization generation, function
  constants and typed-buffer masks when reporting which variant ran.
* `binding_plan(dxil, rts0)` and `s.slots()` return register class, space,
  register, PSV type, kind, array extent and source. Zip slots with
  `s.bindings`. A source identifies the root parameter, table offset or
  static sampler declaration. Resource IDs index `s.resources`.
* `Layout::Compatible` rebuilds the original 24-byte descriptor entries and
  root pointers. Resource heap, sampler heap and root image use Metal buffer
  indices 0, 1 and 2. A candidate must implement this ABI for the recorded
  registers. The CLI cannot infer that contract from arbitrary machine code.
* `Layout::Linear(&[ResourceLocation])` builds a flat 24-byte
  descriptor array at buffer 2. Give a unique, aligned byte offset for every
  class/space/register. Set `size_bytes` to 24 per entry, including each
  array element. Bounded arrays must stay contiguous. A single reflected
  array extent can cover multiple entries. The dispatch module re-exports
  `ResourceLocation`, `ResourceType`, register `Class`, `ResourceDesc` and
  `FunctionConstant` for callers building their own layouts. Root addresses
  expand to buffer entries covering the remaining allocation. Inline constants
  become resident CBVs. Static samplers follow register lookup and declaration
  order.
* For native DXIL, use `let shader = runner.compile_native()?` followed by
  `runner.run_native(&shader)?` or `runner.readback_native(&shader)?`.
  A caller can also supply a `CompiledShader` for this same original DXIL
  and root signature. Preserve `NativeBindings::Dxil` through this call.
  The check covers every possible slot of bounded selections, including
  nonuniform indices. `s.requires_guarded_replay()` means that admission
  also requires the exact native artifact resolved for this request and
  independent proofs for the original and compiled selections.
  Integer typed buffer atomics require an exact R32_UINT or R32_SINT UAV
  and compatible access through every alias. It rejects direct heaps,
  unknown extents, texture atomics, reduction samplers and unsupported
  numeric classes. Root buffers still
  depend on the original shader respecting its allocation bounds.
* For a compatible converted stage, `Kernel::from_compiled(&shader, s.kernel.tbuf_masks)`
  carries reflection and the runtime's zero defaults for ordinary constants.
  `Runner::linear_msc()` runs the automatic control. Use
  `Runner::compile_linear_msc()` and `Runner::run_linear(&shader)` separately
  to inspect the producer, key and reflection. The CLI prints producer, key,
  entry and library hash for both compiled candidates. `Runner::readback`
  returns all packed postimages for custom analysis. `compare(&s, &images)`
  checks outputs from another executor. A completed unequal run returns a
  `Comparison` with `passed() == false`. Invalid input or GPU failure returns
  an error. No candidate silently falls back to the reference.
* The recorder accepts compatible MSC references and legacy cache entries
  without a producer tag. It embeds the exact library and specialization.
  A native reference would also need its binding requirements persisted in
  the file. Keep recording on the reference path. New runtime layouts need
  their own relocations.

Native replay creates private shader-visible heaps, rebuilds the D3D views
and checks their exact relocated Metal entries. It passes the uploaded root
image through `CommandList::record_native_bindings` and submits the closed
recording through `Queue::try_submit`. This uses the same
[descriptor checks](../../docs/design/NATIVE_DESCRIPTOR_ADMISSION.md) as a
live dispatch. Registration is scoped to the replay thread, so an MSC host
can run a native candidate without changing its global policy. Every mode
waits for Metal commit feedback before comparing bytes.

## What the file preserves

[PFCDSP v1](../d3d12-metal/src/metal/dispatch_snapshot/codec.rs) is little
endian, versioned and checksummed for accidental corruption. It carries the
original DXIL, root signature, Metal library, pipeline identity, groups and
threads, inline root bytes, and symbolic relocations. GPU pointers in the
root image are cleared. Each retained table register records its absolute
heap index and the fields needed to reconstruct the actual entry. Explicit
omissions retain their own range records. When available, the buffer and
texture records also carry the original D3D view description, with unused
union fields cleared. This preserves facts such as structured stride
that Metal entry bytes can lose.
Native execution requires an unambiguous description for each SRV and UAV.
Older records without these fields still support exact reference replay.

The D3D12 bridge records each CPU descriptor write and follows simple,
inline and scatter/gather copies, including copies from CPU-only heaps.
For example, a raw view and a four-byte structured view can produce the
same 24 bytes. The recorder keeps the description that actually reached
the slot. It verifies the allocation identity, checks the description
again at submission and compares the original descriptor and root bytes
with GPU copies on both sides of the dispatch. A changed slot, released
resource, unknown address or ambiguous ownership invalidates the capture.

Other Rust bridges writing heaps directly can mirror writes with
[`d3d12_metal::metal::dispatch_snapshot::slots`](../d3d12-metal/src/metal/dispatch_snapshot/capture/slots.rs).
Use `cbv`, `view` and `sampler` with CPU handles, and `copy(dst, src, count)`
with a count in entries. These calls only record metadata. Without these
hooks, direct writers must keep the original descriptions stable. The
recorder can recover a view from its allocation and bytes only when its
description is unique. An ambiguous SRV or UAV can still replay the actual
Metal entry in reference mode, but checked native replay declines it.

Buffers contain their full logical byte range. Multiple views and interior
pointers into the same allocation share one ID. Separate UAV counter
allocations are included. Placed resources record a local heap ID and a
half-open byte interval. Disjoint placements are restored independently.
Overlapping distinct placements are rejected. Single-plane 2D color textures
include every mip of every slice, in D3D subresource order with mip varying
fastest. Cube and cube-array views address faces of the same 2D array.
A captured RGB9E5 line occupies one logical row. Uncompressed 3D textures
and BC6H volumes contain successive Z planes within each mip.
Rows contain logical texels or compressed blocks without staging padding.
Single-sample 2D D16, D32 and D32S8 resources retain every slice and mip.
For D32S8, all four-byte depth values come first in subresource order,
followed by the one-byte stencil values in the same order. The unused X24
bits and transfer padding have no logical value. Both planes are restored
and compared even if only one is read. Depth views must be identity SRVs.
Reference, linear and checked native replay support stencil SRVs of
D32S8. See the [plane and mapping checks](#d32s8-in-native-compute).
The contract preserves the actual Metal view format, ranges, swizzle,
descriptor metadata, and dynamic or static sampler state. If Metal interns
samplers and no CPU write was recorded, all matching descriptions must
agree on bias and active fields. A volume UAV uses
the runtime's whole-mip Metal view. Replay cannot recover a narrower guest
W range from that view. The native submission checks reject partial W ranges.

The recorder inserts ordered blits before and after the selected dispatch
on its actual encoder. It keeps staging resident through submission, including
deferred commits. Discarded recordings and resubmission racing the first
readback cannot publish a successful capture. With recording disabled the
hooks do no catalog updates, copies, extra barriers or feedback installation.
Enabled capture retains metadata and adds synchronization. Do timing runs
with capture off.

## Limits

* Direct DXIL compute with complete typed PSV bindings, feature flags, a
  compatible root signature and at least one output UAV. Every declared
  register must resolve, including all elements of bounded arrays. For an
  open shader array with a finite root range, preserve the entire matching
  extent. If both are open, the original DXIL must prove a finite prefix
  for every selector. Heap capacity and observed CPU values give no such
  proof. Normal [D3D descriptor indexing rules](https://learn.microsoft.com/en-us/windows/win32/direct3d12/advanced-use-of-descriptor-tables)
  apply on the reference path.
* [Explicit texture selection](TEXTURE_SUBSET.md) keeps a bounded set of
  entries plus all independent ordinary users. The GPU must check every
  executed use before reading through the private replay heap. Omitted
  runs, untouched slots and explicit nulls have distinct records.
* A single Texture2D SRV can hold a [typed null](https://microsoft.github.io/DirectX-Specs/d3d/ResourceBinding.html#null-descriptors).
  The recorder requires a successful null write or copy and preserves
  the description in PFCDSP v1 descriptor tag 10. Capture and load check
  the table location, shape and numeric type against every original DXIL
  reader. The supported view is a single-plane color format with identity
  mapping and zero minimum LOD clamp. This complete slot permits reference
  and native replay when the remaining bindings qualify. Inspection reports
  `fixed_null_texture_slots`. The ignored `anisotropic_sampler_round_trip`
  test exercises explicit levels and gradients after the staging heap retires.
  Run the serial test once with API validation alone for alternating recorded
  and native samples, then with both validators. On an M3 Ultra the
  recorded converter library can issue an unguarded Metal sample on the
  typed null. The second run isolates that reference fault in a child
  process and still requires native zeroes and unchanged padding in both
  fresh and cache-only processes. The batch checker treats a validator
  fault as an error even when ordinary playback returned zeroes.
* A raw buffer SRV slot can retain an explicitly written raw or stride-four
  null. The recorder requires the successful D3D write or an exact copy,
  its description at submission, and matching GPU bytes on both sides.
  Replay recreates the typed write. Missing provenance, failed writes and
  changed descriptions fail even when the bytes are all zero. Admission
  still checks actual use, including the guarded direct native path.
  Run the ignored `indexed::finite_table_round_trip` test in `gpu_dispatch`
  for a 65,536-element table, last-slot read, corruption and replay checks.
* A raw SRV array can also include unwritten slots. Capture keeps the full
  table extent. It records a hole only when it tracked the visible heap from
  allocation, the slot has never been written and both GPU copies are zero.
  A failed write, a copy without a known source or a partial overwrite loses
  that proof. Replay leaves the corresponding slot unwritten. Only
  `--native` can execute this capture. It requires a checked GPU guard
  covering those exact bindings and rejects any use of a hole, including
  failures reported at queue completion. A successful comparison checks the
  captured output bytes for this execution. It gives no permission to rerun
  the embedded reference library, a linear or custom kernel, or unchecked
  timing passes. An explicit null retains its separate descriptor and can
  return zero when selected through a supported load.
* No indirect arguments, predication, actual direct heap indexing, other
  null or missing entries, opaque pointer graphs, ray tracing,
  sampler feedback, or legacy bytecode. Resource contents and inline numbers
  are opaque data. Only declared binding addresses can be relocated.
* No MSAA, D24, video planes, compressed volumes other than BC6H, or hardware min-LOD views.
  Native typed views require replay-device format and alignment support.
  The current limits are 131,072 relocation records, 65,536 resources, 256 MiB per
  image, 2 GiB of combined resource staging including both pitched images,
  and a 2,176 MiB file. Use trusted local captures and allow additional
  memory for decoding, relocation and device allocations.
* Use normal application synchronization. Keep descriptors stable while
  recording and synchronize the entire captured allocations against CPU and
  other-queue writes. Capture cannot make a racing workload deterministic.
  Metal recompiles locally. A match on one device or OS says nothing about
  another until tested.

## Reproduce the controls without game assets

The [example](examples/capture_dispatch.rs) uses the production pipeline,
command lists and queues. Recording these project-owned fixtures and the
automatic linear control needs MSC. The integration test also needs the
Xcode Metal tools. Use fresh output paths on each invocation.

```sh
export MTL_DEBUG_LAYER=1
unset PORT_D3D12_DISPATCH_CAPTURE PORT_D3D12_DISPATCH_RECIPE PORT_D3D12_DISPATCH_GROUPS
unset PORT_D3D12_DISPATCH_INDEX PORT_D3D12_DISPATCH_TRIGGER
unset PORT_SHADER_COMPILER PORT_SHADER_BACKEND PORT_SHADER_FINGERPRINT
export PORT_SHADER_CACHE="$CARGO_TARGET_DIR/dispatch/shaders"
export PORT_PSO_CACHE="$CARGO_TARGET_DIR/dispatch/pso"
export PORT_SHADER_CACHE_FALLBACK=0 PORT_SHADER_MANIFEST=0 PORT_PSO_MANIFEST=0
for case in table static views views-offset arrays volume words planes compare stencil; do
  f="$CARGO_TARGET_DIR/dispatch/$case.pfd"
  cargo run -p d3d12-replay --example capture_dispatch --target aarch64-apple-darwin -- "$f" "$case" || exit 1
  "$replay" --dispatch "$f" --linear-msc || exit 1
done
cargo test -p d3d12-replay --test gpu_dispatch --target aarch64-apple-darwin -- \
  --include-ignored --test-threads=1 --nocapture
PORT_SHADER_COMPILER=native "$replay" --dispatch "$CARGO_TARGET_DIR/dispatch/table.pfd" --native
PORT_SHADER_BACKEND=cache-only "$replay" --dispatch "$CARGO_TARGET_DIR/dispatch/table.pfd" --native
```

The sampler cases use mirror and clamp in a dynamic table or reversed static
declaration order. The test checks both against CPU results, runs native DXIL
and a separate handwritten library, reverses the bindings and expects a mismatch. To try that
negative control manually, the last command below **must fail**.

```sh
out="$CARGO_TARGET_DIR/dispatch"
xcrun -sdk macosx metal -std=metal4.0 -fno-fast-math -c \
  crates/d3d12-replay/tests/fixtures/samplers.metal -o "$out/samplers.air"
xcrun -sdk macosx metallib "$out/samplers.air" -o "$out/samplers.metallib"
"$replay" --dispatch "$out/table.pfd" --metallib "$out/samplers.metallib" --entry table_order
"$replay" --dispatch "$out/table.pfd" --metallib "$out/samplers.metallib" --entry static_order
```

`views` distinguishes a raw SRV from a byte-identical structured SRV.
It covers an interior typed SRV, root constants, a private mip
UAV, placed output and counter buffers, and bytes outside the write region.
`views-offset` starts the typed SRV at element 1 and checks the actual byte
offset and seven-element extent. The test also runs the same CPU check with
capture disabled. See the [typed view comparison](../../docs/design/TYPED_BUFFER_VIEWS.md)
for the separate out-of-range R8 W-channel difference against Windows WARP.
Reproducing a Metal result preserves any such differences.

To see that distinction, record the first dispatch of the typed buffer
probe. Use the same private cache environment as above and a new path.

```sh
f="$CARGO_TARGET_DIR/dispatch/bounds.pfd"
PORT_D3D12_DISPATCH_CAPTURE="$f" PORT_D3D12_DISPATCH_INDEX=0 \
  PORT_SHADER_COMPILER=msc PORT_SHADER_BACKEND=inprocess \
  cargo test -p d3d12-metal --test gpu_buffer_views --target aarch64-apple-darwin -- \
    dxil_typed_views --test-threads=1 --nocapture
PORT_TEST_STRICT_WARP=1 PORT_SHADER_COMPILER=native PORT_SHADER_BACKEND=inprocess \
  cargo test -p d3d12-metal --test gpu_buffer_views --target aarch64-apple-darwin -- \
    dxil_typed_views --test-threads=1 --nocapture
"$replay" --dispatch "$f" --linear-msc
"$replay" --dispatch "$f" --native
```

On the tested M3 Ultra, native matched all 30 words in each of the six
checked-in WARP cases. MSC 4.0.1 wrote zero to word 15 where WARP wrote
one. The last command therefore **failed** the comparison against the
recorded MSC result at byte 60, while the linear control matched. The
[Windows reference](../d3d12-metal/tests/fixtures/buffer_views.warp.txt)
is a software renderer readback. No Windows GPU result is implied.

`arrays` exercises two views of one texture array, an indexed register range,
root and table CBVs, and RGB32 typed reads on a compute queue. A separate
negative case changes just the final element of the volatile array before
submission. The runtime must see the update and the recorder must reject
the stale mapping. Another case replaces an explicit one-mip SRV with an
all-remaining-mips SRV between recording and submission. Even though their
Metal bytes and output agree, capture rejects the changed description.
`volume` reads a swizzled BC1 mip smaller than a block,
samples cube and cube-array views of twelve faces, and updates the middle
mip of a 3D UAV. The checks include untouched mips and every Z plane.
The native tests cover both sampler cases, indexed arrays and the volume.
Changing only the D3D plane of the last indexed SRV leaves its Metal entry
unchanged. The checked queue must reject that submission. The view fixtures
with UAV counters work as reference and linear controls. Native replay
also checks both view cases with separately placed data and counter
buffers. Only the offset case has overlapping raw and typed reads.
See [structured counter replay](../dxil-metal/src/native_dxil/memory/UAV.md#single-dispatch-replay)
for the required view facts and a standalone capture and cache-only test.

To check compatibility, keep the shader cache from a build that emitted
atomic data loads for counter-only updates. Compile `views.pfd` there with
`--native`. In the updated player set `PORT_SHADER_BACKEND=cache-only` and
`PORT_SHADER_FINGERPRINT` to the old native namespace. With that exact
entry, `--native` should match `views.pfd` and reject `views-offset.pfd`
because its typed reads overlap the old atomic raw loads. A fresh native
build uses ordinary loads for both SRVs and should match both captures.

`words` performs a signed minimum and unsigned addition through two
interior typed UAVs. Every lane owns its element. The test checks the
complete buffers after both passes against CPU values, including untouched
prefixes and suffixes. Changing just the unsigned view to a consistent
signed view must fail native submission.

`planes` reads both depth and stencil through separate views of the second
mip of one array slice. The test checks every texel of both planes against
CPU values, including the unused mip and slice. `compare` uses D32 and a
dynamic comparison sampler. Native replay must reproduce the same result.

The small HLSL sources next to the DXIL fixtures include DXC rebuild commands.
The harness signs those containers in memory before creating pipelines.

## D32S8 in native compute

The checked queue accepts single-sample `R32G8X24_TYPELESS` depth/stencil
storage with explicit 2D or 2D array SRVs and zero minimum LOD. It verifies
the parent allocation, format, slice and mip range, component mapping and
the Metal view actually copied into the final descriptor slot. Both planes
share one resource for alias checks. The [Direct3D plane assignments](https://microsoft.github.io/DirectX-Specs/d3d/PlanarDepthStencilDDISpec.html)
determine which view is legal.

| Plane | D3D SRV | Checked native DXIL use |
| --- | --- | --- |
| 0 | `R32_FLOAT_X8X24_TYPELESS` | Identity mapping. Ordinary float reads see `(depth, 0, 0, 1)`. Comparison sampling uses the original depth. |
| 1 | `X32_TYPELESS_G8X24_UINT` | Unsigned integer loads from a Metal `X32_Stencil8` view. |

Metal exposes stencil in red. D3D supplies it in green. With the default
mapping, the four integer components are `(0, stencil, 0, 1)`. Explicit
mappings can reorder them and select constants. The missing alpha follows
[Direct3D section 19.1.3.3](https://microsoft.github.io/DirectX-Specs/d3d/archive/D3D11_3_FunctionalSpec.htm).
This correction applies to DXGI 22. D24 emulation remains outside this check.

For depth, a recording can contain an older bare Metal depth view. When
the exact D3D origin is available, native replay reconstructs the mapped
view. Alternating runs restore the appropriate view for each kernel.
See [packed depth and stencil reads](../d3d12-metal/NATIVE_PACKED_DEPTH.md)
for the renderer checks and graphics cases.

Older stencil recordings can have an identity D3D mapping and a Metal view that
returns zero alpha. Reference and linear runs always use the recorded
view. For that exact historical pattern, native replay checks the original
compute DXIL with `dxil_metal::native_dxil::compute_texture_load_components`.
If W can be observed, or the check cannot establish which channels are
used, recapture. Otherwise replay reports the verified mask and requests
an explicit zero W in its private heap. The resulting Metal descriptor
must agree with the recorded view byte for byte after relocation. This
analysis also runs on cache hits and requires no external compiler.

The `stencil` fixture checks depth loads, comparison sampling, identity
and remapped stencil, missing channels and an out-of-range load. The test
changes eight stencil bytes, verifies that the old answer fails and checks
all images against new CPU values. It also runs the live native command,
tests historical views with and without a W read, and rejects mismatched
plane, swizzle and signedness. To enable GPU shader diagnostics as well
as API validation, run the serial test with the following environment.

```sh
MTL_DEBUG_LAYER=1 MTL_SHADER_VALIDATION=1 \
MTL_SHADER_VALIDATION_ENABLE_ERROR_REPORTING=1 MTL_SHADER_VALIDATION_REPORT_TO_STDERR=1 \
cargo test -p d3d12-replay --test gpu_dispatch --target aarch64-apple-darwin -- \
  --include-ignored --test-threads=1 --nocapture
```
