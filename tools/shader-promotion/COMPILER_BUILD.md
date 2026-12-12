# Check which compiler Cargo linked

Two source snapshots can share a target directory and file timestamps.
In that case Cargo can report a fresh test program from the earlier
snapshot. Before taking readbacks, capture the Cargo JSON output and keep
the exact executable. For example, run the following from the checkout
under test with a new evidence directory.

```sh
cargo test --locked --target aarch64-apple-darwin -p dxil-metal --lib \
  --no-run --message-format=json > "$STUDY/build.jsonl"
exe=$(jq -sr -e '[.[] | select(.reason == "compiler-artifact" and
  .target.name == "dxil_metal" and .executable != null) | .executable]
  | if length == 1 then .[0] else error("ambiguous program") end' "$STUDY/build.jsonl")
cp "$exe" "$STUDY/compiler-tests"
python3 tools/shader-promotion/compiler_build.py \
  "$STUDY/build.jsonl" "$STUDY/compiler-tests" > "$STUDY/compiler-build.json"
```

The checker compiles and runs the trusted checkout's `dxil-metal/build.rs`
in a private output directory with the recorded features. The identity
must agree with Cargo and occur in the program. Supply `--crate` only for
a trusted alternative checkout. On failure, rebuild in a fresh target
directory and archive the failed check. Keep the input, executable and
output hashes with the run. This check covers the native translation
identity. Verify the runtime, test harness, assets, target toolchain and
cache namespace separately. A program can contain that identity without
executing the native path.

The build reads the exact [Cargo feature list](https://doc.rust-lang.org/cargo/reference/environment-variables.html#environment-variables-cargo-sets-for-build-scripts)
from `CARGO_CFG_FEATURE` and hashes each distinct name in sorted order.
Only `default`, `metal` and `tools` are excluded. Transitive features
still count. The checker supplies this list and the corresponding
`--cfg` arguments so it can also check older builds. Build fresh caches
when changing the compiler or its translation features. An earlier
directory-owner experiment could share an identity with its control.
Keep its two caches separate and repeat any reuse tests before release.

## Reproduce one fragment experiment

Use [fragment_profiles.py](fragment_profiles.py) with Python 3.11 or newer
to choose a complete feature set. The options below are experimental. They
never enable the visibility shortcut or change Cargo defaults.

| Profile | Experimental features | First entry | Second entry |
|---|---:|---:|---:|
| `shared-guards` | 22 | 152 | 163 |
| `shared-builder` | 44 | 82 | 92 |
| `paired-mips` | 45 | 80 | 90 |
| `short-lines` | 53 | 82 | 92 |
| `short-blends` | 54 | 82 | 92 |
| `checked-lines` | 54 | 82 | 92 |
| `checked-blends` | 55 | 82 | 92 |
| `checked-latch` | 57 | 82 | 92 |
| `checked-views` | 61 | 82 | 92 |
| `checked-squares` | 61 | 82 | 92 |
| `checked-square-blends` | 63 | 82 | 92 |
| `checked-bounds` | 64 | 96 | 106 |

The two columns on the right count AIR branches in the
[original linked fragments](../../docs/FRAGMENT_PERFORMANCE.md).
They identify the measured configurations. Check the actual output again
on a new compiler, toolchain or recipe. The counts above describe
the ordinary entry only. The checked profiles add a separate compute
kernel and an alternate entry for the first fragment. That alternate
has the same entry branch count as the corresponding ordinary entry
in these runs. The second fragment has no alternate in this set.

The following profiles extend the square-view experiment. They leave
the ordinary fragment in the same library. With the late discard
checks enabled, the second fragment can have a separate checked entry.
Inspect the ordinary entry, checked entry and dispatch kernel individually.

| Profile | Translator features | Added work or proof relative to the previous row |
|---|---:|---|
| `checked-single-lines` | 62 | Start with `checked-squares` and verify the sampler for independent gradients |
| `checked-cutouts` | 63 | Preserve a single late discard before the final outputs |
| `checked-loops` | 64 | Validate bounded read-only loops before postponing fault votes |
| `checked-loop-blends` | 66 | Add `loop-defaults` and `line-blends` |
| `checked-loop-bounds` | 67 | Add `normal-bounds` |

The binding tests use the first three profiles. The last two describe
the explicit pass selections for the original draw study. A build of
`checked-loops` does not establish the cache identity or timings of
`checked-loop-blends`. A comparison build that instruments lane choices
must also remain separate from a timing build.

The next set of binding fixtures starts at `checked-loops`. Each row
adds exactly one compiler feature to the preceding row, with the same
single mesh runtime feature. These builds still omit `loop-defaults`,
`line-blends` and `normal-bounds`.

| Fixture | Compiler features | Added feature |
|---|---:|---|
| `checked-regions` | 65 | `prepared-regions` |
| `checked-casts` | 66 | `compact-ftou` |
| `checked-extrema` | 67 | `line-extrema` |
| `checked-ranges` | 68 | `prepared-ranges` |
| `checked-scales` | 69 | `prepared-scales` |
| `checked-endpoints` | 70 | `prepared-endpoints` |
| `checked-outputs` | 71 | `output-vectors` |
| `checked-spans` | 72 | `prepared-spans` |
| `checked-span-blends` | 74 | `loop-defaults` and `line-blends` |
| `checked-span-bounds` | 75 | `normal-bounds` |
| `checked-channels` | 73 | `checked-spans` with `prepared-channels` |
| `checked-channel-blends` | 75 | Add `loop-defaults` and `line-blends` |
| `checked-channel-bounds` | 76 | Add `normal-bounds` |
| `checked-floats` | 75 | `checked-channels` with `observed-extrema` and `positive-roots` |
| `checked-float-blends` | 77 | Add `loop-defaults` and `line-blends` |
| `checked-float-bounds` | 78 | Add `normal-bounds` |
| `checked-span-floats` | 76 | `checked-span-blends` with `observed-extrema` and `positive-roots` |
| `checked-span-float-bounds` | 77 | Add `normal-bounds` |
| `checked-handles` | 77 | `checked-floats` with `prepared-inert` and `prepared-handles` |
| `checked-handle-blends` | 79 | Add `loop-defaults` and `line-blends` |
| `checked-handle-bounds` | 80 | Add `normal-bounds` |
| `checked-span-handle-bounds` | 79 | As above, retain all channels |
| `checked-planes` | 80 | `checked-handles` with `prepared-planes`, `prepared-zeros` and `prepared-quarters` |
| `checked-plane-blends` | 82 | Add `loop-defaults` and `line-blends` |
| `checked-plane-bounds` | 83 | Add `normal-bounds` |
| `checked-ranks` | 83 | `checked-planes` with `prepared-prefixes`, `prepared-priority` and `prepared-offsets` |
| `checked-rank-blends` | 85 | Add `loop-defaults` and `line-blends` |
| `checked-rank-bounds` | 86 | Add `normal-bounds` |
| `checked-span-plane-bounds` | 82 | As above, retain all channels |

The two 61-feature profiles test different assumptions. `checked-views`
accepts rectangular views and enables `loop-defaults`. `checked-squares`
specializes two-tap gradients for square power-of-two views and omits
`loop-defaults`. The 63-feature profile combines both passes and uses
the shorter line blends. `checked-bounds` adds numeric extrema when a
literal guarantees a finite normal bound. On the measured fragments the
compiler then keeps branches around seven floating-point divisions.
It would be misleading to rank these builds by entry branches alone.

For an indexed-draw test build, use a new evidence directory and set
`STUDY` to its absolute path. Stop if any step fails. Use the same
`--features` argument on every compiler and preparation tool in the
comparison. A serialized build limits load while another job is active.

```sh
set -eu
profile=paired-mips
checker=tools/shader-promotion/fragment_profiles.py
flags=$(python3 "$checker" "$profile")
cargo test --locked --jobs 1 --target aarch64-apple-darwin \
  -p d3d12-metal --test gpu_native_bindings --features "$flags" \
  --no-run --message-format=json > "$STUDY/build.jsonl"
exe=$(jq -sr -e '[.[] | select(.reason == "compiler-artifact" and
  .target.name == "gpu_native_bindings" and .executable != null)
  | .executable] | if length == 1 then .[0] else error("ambiguous program") end' \
  "$STUDY/build.jsonl")
cp "$exe" "$STUDY/bindings"
python3 "$checker" "$profile" --verify "$STUDY/build.jsonl" "$STUDY/bindings" \
  > "$STUDY/profile.json"
```

The checker includes the compiler identity test above. It also checks
that Cargo enabled the Metal backend and exactly the expected translation
features, including implied dependencies. For example, an otherwise
identical build with `experimental-fragment-visibility` fails this check.
A broad test binary can explicitly select individual passes in a study.
Its default pass set can still differ from the one being measured.

To route an indirect mesh draw, choose a checked profile and include
`--mesh` in **both** checker commands. The table counts compiler
features. The extra runtime feature belongs to `d3d12-metal`.
Only the compiler flags apply when building a standalone translator.
A shader library can contain all three functions while a runtime
built without the extra feature still launches only the ordinary one.

```sh
profile=checked-lines
flags=$(python3 "$checker" "$profile" --mesh)
# Use the indexed-draw cargo test and executable selection above.
# Keep build.jsonl and the exact executable together in a new directory.
python3 "$checker" "$profile" --mesh --verify "$STUDY/build.jsonl" "$STUDY/bindings" \
  > "$STUDY/profile.json"
```

The mesh check requires a single runtime library from the same
checkout in the same Cargo transcript. It rejects an absent or
unexpected runtime feature, a second runtime library, or a changed
transcript. Use the physical `indexed_draw::prepared::physical` test
to observe which grid actually ran. The device archive tests
`indexed_draw::prepared::prepare_archive` and
`indexed_draw::prepared::replay_archive` use fresh processes with
the same private caches. Repeat the second run with an empty
device archive to check that a forbidden rebuild fails.

The command only builds and identifies a test program. Keep the GPU
readbacks, negative tests, cache checks and measurements for each build
separate. Revert to the previous program **and its own cache** to roll back.
