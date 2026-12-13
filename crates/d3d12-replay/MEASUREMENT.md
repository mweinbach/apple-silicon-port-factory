# Measuring a captured compute dispatch

Use `d3d12-replay --measure-dispatch` on macOS with Metal 4 and a trusted
[PFCDSP v1 recording](README.md). It measures one direct dispatch at its
recorded size. It never edits the snapshot, selects a shader for the player,
or writes a promotion decision. Keep recordings and local results private.

## Reproduce

From the repository root, use a private directory for writable caches and
outputs. For paired native builds, use the in-process compiler and the macOS
Xcode Metal tools. The optional linear control also needs MSC or its exact
cached result. The embedded reference needs no converter.

```sh
export CARGO_TARGET_DIR="$PWD/target" CARGO_BUILD_JOBS=2
work="$CARGO_TARGET_DIR/local/measure"
mkdir -p "$work"
export PORT_SHADER_CACHE="$work/shaders" PORT_PSO_CACHE="$work/pso"
export PORT_SHADER_CACHE_FALLBACK=0 PORT_SHADER_MANIFEST=0 PORT_PSO_MANIFEST=0
export PORT_SHADER_BACKEND=inprocess PORT_SHADER_COMPILER=msc
unset PORT_SHADER_FINGERPRINT PORT_SHADER_SELECTION PORT_SHADER_TARGET
unset PORT_D3D12_DISPATCH_CAPTURE PORT_D3D12_DISPATCH_RECIPE PORT_D3D12_DISPATCH_INDEX

MTL_DEBUG_LAYER=1 cargo test -p d3d12-replay --test gpu_measure \
  --target aarch64-apple-darwin -- --ignored --test-threads=1 --nocapture
cargo build --release -p d3d12-replay --target aarch64-apple-darwin
replay="$CARGO_TARGET_DIR/aarch64-apple-darwin/release/d3d12-replay"

# Optional authored input. Choose a new path. The volume shader reads its
# previous UAV contents, so repeats also exercise input restoration.
file="$work/volume.pfd"
MTL_DEBUG_LAYER=1 cargo run -p d3d12-replay --example capture_dispatch \
  --target aarch64-apple-darwin -- "$file" volume

# Or set file to a real captured dispatch. Check validation stderr first.
MTL_DEBUG_LAYER=1 "$replay" --measure-dispatch "$file" --linear-msc \
  --warmup 1 --trials 2 --label validation > "$work/check.json"

# For actual measurements, quiet the machine and repeat on separate runs.
unset MTL_DEBUG_LAYER MTL_SHADER_VALIDATION
"$replay" --measure-dispatch "$file" --linear-msc --warmup 5 --trials 40 \
  --seed 42 --label "$(git rev-parse HEAD)" > "$work/run-42.json"
```

Omit `--linear-msc` to measure only the compatible paths. Defaults are three
warm-up blocks, 30 trial blocks and decimal seed 1. Both counts must be
positive. Use a fresh output filename per run. The optional label is supplied
by the operator and can include build and machine-load notes. The library API
is [`d3d12_replay::measure::measure(&Snapshot, &Options)`](src/measure/mod.rs).
Serialize the returned `Report` with Serde and check `complete` even on `Ok`.
Lower-level callers of `dispatch_snapshot::TimedReplay` must prepare every
variant before the first sample and check the returned bytes themselves.

## Admission and measurement

* `recorded` loads the exact embedded library, entry and specialization.
  PFCDSP v1 does not attest a converter version. The report identifies the
  bytes, original recipe and device variant without guessing that version.
* `native_default` uses the same strict production request as
  `--dispatch FILE --native`. `native_unoptimized` translates the same DXIL
  and root with optional Port Factory passes disabled. It still uses the
  regular Apple offline compiler settings, including optimization. Its key
  is private to replay and its library never enters the production cache.
  An explicit helper or cache-only backend cannot produce this control.
  A cache-only run may still exercise an existing strict default artifact.
  In-process runs also try a fresh default translation outside the timed
  region. Only attribute its MSL hash and rewrite counts to the production
  library when `variants.native_default.build.rebuild.matches_production` is
  true. This checks the library bytes, entry, reflection and binding contract.
  Replay always times the production artifact, including on a cache hit.
* Compatible variants share the relocated heaps, root and backing allocations.
  Both native variants undergo coverage, wave-width, original-view and
  per-submission descriptor checks. Optional `linear_msc` uses the checked
  register-to-offset adapter on those same resources. Incomplete mappings,
  missing metadata or unavailable compilers produce explicit diagnostics.
* Before timing trials, replay requires observable writes and verifies the
  reference first, then each candidate. Every run restores **all** preimages
  and compares **every** logical byte with the captured postimages, including
  previous UAV data, read-only inputs, untouched mips and any captured guards.
  No tolerance, hash-only equality or invented padding enters this comparison.
  For timed repeats, `TimedReplay::sample_checked` compares completed staging
  rows directly with packed references. This avoids packing a second copy for
  each successful sample. Both GPU transfers still run. On any difference it
  returns all logical images from the same dispatch for the full preflight
  diagnostics and discards that interval. Preflight retains its independent
  packed readback.
  A match covers these inputs only. Independent source oracles are still
  needed to establish shader semantics.
* Each sample waits for a restore commit, submits exactly one dispatch on
  a private queue, waits for successful feedback, then submits the readback.
  The interval uses Metal's [GPU start](https://developer.apple.com/documentation/metal/mtl4commitfeedback/gpustarttime)
  and [GPU end](https://developer.apple.com/documentation/metal/mtl4commitfeedback/gpuendtime)
  of the middle commit. It includes GPU submission and encoder overhead and
  can include interference. Compilation, CPU encoding, restore, readback and
  host comparison are outside the interval. This measures isolated latency
  with prebuilt bindings. It cannot quantify CPU rebinding or queue overlap.
* `copy_4_bytes` measures a separately verified minimal nonempty submission
  on the same queue. Treat this distribution as context for the timing floor.
  It uses the blit stage and cannot calibrate pure dispatch overhead. Nothing
  is subtracted. `recorded_repeat` runs the identical reference PSO again in
  another randomized slot, providing a paired A/A noise check.

## Reading the JSON

The command writes one `pfcdsp-measure/v1` object to stdout. Success means
every requested path completed and matched. A nonzero exit can still yield
useful data. Check `error`, `declines`, `complete` and `cautions` first.
An argument or setup failure can return just `schema`, `complete` and `error`.

- A failed reference or a failure during warm-up or trials invalidates all
  summaries. A candidate declined before the blocks has no timing summary.
  Other verified candidates can proceed. Missing results stay missing.
- `capture` records canonical snapshot and resource identities. Hash fields
  use the repository's two-lane XXH64 `hash128`, for correlation.
  `variants` records actual library identities, specialization and available
  compiler metadata. `preflight` records each available GPU readback hash,
  mismatch count and first differing byte in capture resource order.
  `unchanged_byte_mismatches` counts differences where the captured preimage
  and postimage agreed, including any untouched guard regions.
  `host` includes device and OS, executable hash, validation environment,
  and start/end thermal state (0 nominal, 1 fair, 2 serious, 3 critical).
  Environment values cannot prove that external instrumentation was absent.
- `samples` is in execution order. Each verified sample has a phase, zero-based
  block, variant, raw uptime seconds and duration in ns. Preflight and warm-up
  never enter summaries. Every trial block includes each admitted path, A/A
  and the copy control once. SplitMix64 shuffles the first of each two blocks
  using Fisher–Yates. The second reverses it to balance order. An odd final
  block uses a fresh shuffle.
- `distributions_ns` reports interpolated p05, median, p95 and unscaled median
  absolute deviation. `pairs` first subtracts candidate from baseline **within
  each trial block**. Positive savings mean less GPU time. Percent uses that
  block's baseline as denominator. No outliers are dropped. Check
  `same_metallib` before attributing a difference to generated code.
  Each variant's `library_id` names the first variant with byte-identical
  library contents. Entry points, bindings and specialization can still differ.
- `median_ci95` is a two-sided binomial sign interval between order statistics.
  It is null below six observations. Its conservative 95% coverage assumes
  independent observations with a common median. Thermal drift and correlated
  neighboring blocks can break that assumption. Inspect A/A, the copy control
  and raw order. Repeat independently under fixed load, power and settings.

Keep validation runs and short smoke tests separate from performance runs.
A dispatch result cannot establish frame savings. Promotion still requires
representative whole-frame comparisons, held-out scenes, tail latency, CPU
and delivery checks under normal scheduling. See the
[compiler design](../../docs/design/NATIVE_SHADER_PIPELINE.md#proof-required-to-promote-a-variant).
