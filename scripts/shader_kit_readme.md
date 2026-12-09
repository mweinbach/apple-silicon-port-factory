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
A retained slot or unrelated error returns 2.

To check for differences between repeated executions, use a new output
directory and the same kit, libraries and original captures as the batch.
This runs each kernel four times, then three times under validation. The
command processes one capture at a time and keeps strict failures visible.

```sh
python3 scripts/repeat_dispatches.py bin "$batch" "$repeats" "$captures"/*.pfd
```

When included, `bin/moltenvk/capture` and `bin/moltenvk/sealed` contain the
Vulkan command and presentation drivers and their notices. Preserve the
distinction between preparing guest shaders and creating pipelines on a
particular device. The kit omits proprietary converters, game files, Apple SDKs
and game-specific caches. Keep the source checkout for Rust builds, custom
hosts, additional design notes and source links in the documentation.
