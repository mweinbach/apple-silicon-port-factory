# Port Factory shader kit for Apple Silicon

Use the [conversion guide](docs/SHADER_KIT.md) to select a compiler, target
and cache policy. The [coverage notes](docs/design/SHADER_KIT_COVERAGE.md)
describe the difference between compiling a stage, creating a device pipeline
and checking its output.

## Check this copy

Use a trusted source for the archive and its checksum. On the build Mac,
install Xcode with the Metal toolchain and Python 3. Run the following in the
extracted directory.

```sh
shasum -a 256 -c SHA256SUMS
python3 scripts/check_shader_kit.py bin --include-ios
```

Omit `--include-ios` for a Mac-only check. Add `--spirv-val /path/to/spirv-val`
to exercise independent SPIR-V validation and program packaging. The fixture
check exercises compilation and library replay. Test device execution
separately on each target.

When packaging a macOS app with `steam-convert --shader-kit bin`, keep
`bin/libport_loader.a` alongside `bin/port-runner`. The Mac precompiles the
Windows modules and links their ARM64 code into the signed runner by default.
The installed app does not need the archive. Use `--no-static-aot` for a
disk cache and JIT instead. The separate Rust source translator stays off.

## Convert a Direct3D capture

Supply your own shader and pipeline manifests. Use new output directories.
The checker builds the libraries, loads the functions and links the device
pipelines. It then has separate processes verify disk hits and deliberate
cache misses. These checks can be expensive on large captures.

```sh
python3 scripts/check_d3d_capture.py bin "$requests" "$recipes" "$work/control" --jobs 2
python3 scripts/check_d3d_capture.py bin "$requests" "$recipes" "$work/reuse" \
  --jobs 2 --msl-cache-mib 16 --against "$work/control/summary.json"
```

Add `--libraries-only` to both commands for an offline comparison without
device loads or links. Keep captures and reports private. A successful comparison
checks all ordered report rows. Use `scripts/check_dispatches.py` for GPU
readbacks from matching dispatch captures. Keep every mismatch in the record.
Review two complete result directories with
`python3 scripts/compare_dispatches.py before after --require-pins`. A changed
resource appears even if the two runs have equal mismatch counts. Keep the
summaries in a trusted location alongside their private reports and logs.

To locate a differing byte in the original texture or buffer, save
`bin/d3d12-replay --dispatch "$file" --inspect --json > inventory.json`.
Run `python3 scripts/locate_dispatch.py inventory.json comparison.json`
with a completed comparison for the identical capture. It returns 1 on a
mismatch and 2 for incompatible evidence. The inventory needs no GPU.
For a guarded texture refusal, add `--omitted-texture` to locate a rejected
register in an explicit capture gap. The error remains a failure with exit 1.
A retained slot or unrelated error returns 2. Use `--plan-texture-recapture`
to propose retaining the previous selection plus the rejected register.
For a known range of possible shader registers, also pass
`--retain-texture-range START COUNT STRIDE`. The planner checks every
candidate against the rejected array and the recording limits. Only the
original refusal establishes a failed access. Review
`recapture.texture_subset` for the next recording. The plan keeps exit 1
and cannot repair the original capture.

To check for differences between repeated executions, use a new output
directory and the same kit, libraries and original captures as the batch.
This runs each kernel four times, then three times under validation. The
command processes one capture at a time and keeps strict failures visible.

```sh
python3 scripts/repeat_dispatches.py bin "$batch" "$repeats" "$captures"/*.pfd
```

### Compare standalone libraries

Check both app signatures first. Use the same recorded request manifest
and target for both builds. Run from the extracted kit directory.

```sh
old="$old_app/Contents/Resources/ShaderCache"
new="$new_app/Contents/Resources/ShaderCache"
bin/d3d12-replay --standalone-keys "$old" > before.json
bin/d3d12-replay --standalone-keys "$new" > after.json
bin/d3d12-replay --compare-standalone "$old" "$new" > changes.json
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

The comparison writes a report and returns nonzero for a difference.
An invalid inventory, changed manifest or incompatible target fails
without a comparison. A match covers the referenced standalone
libraries only. Check linked stages, device pipelines and rendered
output separately.

### Explain device pipeline counts

The sealed cache records distinct portable recipes. One recipe can require
a primary pipeline and extra pipelines for indirect execution or indexed
vertex checks. Several recipes can also use the same typed key. Count
unique pairs of pipeline kind and key to estimate distinct archive entries.
Keep the number of recorded recipes separate from this estimate.

```sh
cache="$app/Contents/Resources/ShaderCache"
bin/d3d12-replay --pipeline-keys "$cache" > expected.json
bin/d3d12-replay --pipeline-keys "$cache" --pso-cache "$device_root" > indexed.json
```

The second command takes the same root as `pso-prewarm --pso-cache`.
It selects the sealed inventory and this Mac's GPU and OS. Run after
preparation. It reports a missing key on every affected recipe and exits
with an error. A missing, malformed or busy index prevents a complete
report. Additional device keys can include utility kernels. Always run
the separate `pso-prewarm --verify-only` check to prove Metal can reopen
the required pipelines without compilation.

### Verify a native command

Use the signed app and the successful `expected.json` from its exact
inventory. Choose one or more full portable recipe keys. For an untimed
diagnostic run, pass both settings to the player before launch.

```sh
export PORT_D3D12_TRACE_RECIPES="$keys"   # comma-separated 32-digit hex keys
export PORT_D3D12_DSV_TRACE=1
```

Keep each private process log separate. Use the file containing the actual
draws. A startup file may contain only prewarming. Check the previous step's
exit code before using the key report.

```sh
python3 scripts/check_recipe_trace.py "$log" --keys "$keys" --stage ps \
  --require-attachments --pipeline-keys expected.json > commands.json
```

The checker follows each recording ticket through admission, the ordered
Metal commit attempts and successful feedback. Each requested recipe needs
a completion. Every completed ticket must have native producers for all
named stages and include the requested stage. `ps` checks for a fragment
program. Use `cs` for compute. Omit `--require-attachments` if depth tracing
was off. The optional pipeline report compares each completed device key
with the **primary** for that exact recipe. Specializations and companion
keys can differ. Investigate each difference separately.

Exit 1 preserves a missing or inconsistent chain, a nonmatching pipeline,
an unconfirmed admission or an inactive depth/stencil refusal. A recording
discarded before admission earns no credit. Exit 2 indicates an invalid
argument, unreadable input or unusable pipeline report. Confirm the log
and report hashes against trusted originals. A completed command can still
draw no pixels. Check readbacks and validation independently.

## Other kit contents

When included, `bin/moltenvk/capture` and `bin/moltenvk/sealed` contain the
Vulkan command and presentation drivers and their notices. Preserve the
distinction between preparing guest shaders and creating pipelines on a
particular device. The kit omits proprietary converters, game files, Apple SDKs
and game-specific caches. Keep the source checkout for Rust builds, custom
hosts, additional design notes and source links in the documentation.
