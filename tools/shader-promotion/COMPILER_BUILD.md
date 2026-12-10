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
