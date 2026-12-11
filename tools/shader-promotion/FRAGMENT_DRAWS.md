# Check a fragment draw on a physical Mac

`fragment_draws.py` runs one ignored Metal regression in two clean processes.
The first enables API and shader validation. The second uses neither layer.
Both need the physical GPU, matching system frameworks and the Metal
toolchain. Use Python 3.11 or newer, Cargo and jq. Keep the generated
bytecode, private paths and logs outside source control.

## Build and run

Run from the checkout under test. The example uses one build job and a
new evidence directory. Keep the exact test binary at the path reported
by Cargo until both processes finish. Do not rebuild into the same target
directory while the check runs.

```sh
set -eu
study=$(mktemp -d)
profile=checked-channels
tools=tools/shader-promotion
flags=$(python3 "$tools/fragment_profiles.py" "$profile" --mesh)
cargo test --locked --jobs 1 --target aarch64-apple-darwin \
  -p d3d12-metal --test gpu_native_bindings --features "$flags" \
  --no-run --message-format=json > "$study/build.jsonl"
exe=$(jq -esr '[.[] | select(.reason == "compiler-artifact" and
  .target.name == "gpu_native_bindings" and .target.kind == ["test"]) |
  .executable] | if length == 1 then .[0] else error("ambiguous test") end' \
  "$study/build.jsonl")
python3 "$tools/fragment_draws.py" "$profile" triple \
  "$study/build.jsonl" "$exe" "$study/triple"
```

Only run an executable you built from trusted sources. The script checks
the [compiler identity](COMPILER_BUILD.md), feature set, Cargo test
target, source path and executable digest. The command line supplies
the executable. A transcript alone cannot start a program or prove the
provenance of a build.

## Pick a case

Each test includes a deliberately missing descriptor followed by a recovery
draw, except `sizes`, which ends on the expected fault. Draw counts below
are per process. The fixtures use their own HLSL and DXIL.

| Case | Draws | First profile | What to check |
|---|---:|---|---|
| `filters` | 18 | `checked-loops` | Sampler modes, grid sizes and fallback |
| `sizes` | 8 | `checked-loops` | Dimensions and explicit nulls |
| `mixed` | 10 | `checked-loops` | Independent gradient pairs |
| `cutout` | 15 | `checked-loops` | Late discard and neighboring lanes |
| `loops` | 12 | `checked-loops` | Zero trips, divergence and fault order |
| `neighbors` | 8 | `checked-regions` | Adjacent views with different null policies |
| `runs` | 16 | `checked-ranges` | Nonsequential accesses to consecutive descriptors |
| `pair` | 7 | `checked-channels` | Preserve red and green and a literal blue |
| `triple` | 7 | `checked-channels` | Preserve three distinct color components |

The Rust tests check pixel values and guard words. The verifier checks
the exact sequence of direct, selected and ordinary draws, the position
and slot of the deliberate fault and the validation state. Only the
faulting draw can omit its final completion count. The two processes
must create identical native shader stages in separate cache directories.
A cache replay or a device archive hit needs its own test.

The output directory must be new. The verifier writes `plan.json` before
starting the first process. It writes `report.json` only after both
processes pass and their inputs still agree. Keep failures and rerun in
a new directory. If the validation compiler interrupts a connection
during pipeline creation, keep the original diagnostics. A separate
run with `--inlining full` changes [shader validation inlining](https://developer.apple.com/documentation/xcode/validating-your-apps-metal-shader-usage)
only in the validated process. The normal process always starts without
inherited validation controls.

These fixtures establish pixel and routing behavior in one build.
Keep original game readbacks, replay, held-out timings and promotion
decisions separate.
