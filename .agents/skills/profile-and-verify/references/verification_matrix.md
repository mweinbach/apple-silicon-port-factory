# Complete Verification Matrix & Profiling Reference

## 1. Fast Targeted Verification Commands (By Subsystem)

Run all `blood` commands **from `blood/`** with **isolated `BLOOD_DB` directories** (never reuse a
`BLOOD_DB` across worktrees or run `blood test` in the same DB after `blood lint`; never mix
`--release` and `--release --opt s --lto off` in one DB; pass strictly **one `packages/<name>`**
per `blood test` execution call; workspace-wide `blood test --list` is plan-only in `0.0.26` and
finishes cleanly in `~1.6s` across `4,300` tests).

*Memory reference (measured on `blood 0.0.26`):* `port-factory` (`3.93 GiB` RSS) and `d3d12-replay` (`3.22 GiB`)
fit on hosted `xcode-27` (arm64, `7 GiB` RAM assumption; selects Xcode `27.3+` for Metal 4.1 SDK); `blood check` (`13.47 GiB`), `port-runner` (`46.76 GiB`),
`port-runner -k --release` tests (`20.2–75.1 GiB`, measured on `blood 0.0.25`), and `libport_ios_host_ios.a` (`46.80 GiB`)
require a high-RAM Apple Silicon runner (`>= 64 GiB`).

### Baseline Universal Gate (Run Before Every Commit / PR)
Use `scripts/blood_db.sh path <profile> [--slot <name>]` so parallel workers/worktrees never
collide on shared literal `/tmp/aspf-*` paths, and set `BLOOD_CACHE_MAX_GB=32` on hosts with
`>= 64 GiB` RAM/disk headroom (Blood's default `10 GiB` shared cache thrashes on 19-shard builds).
During iteration, run scoped `blood check packages/<name>`; save `--all-errors` for the finish gate.
```sh
export BLOOD_CACHE_MAX_GB=32
bash scripts/audit_repo_hygiene.sh --staged --doctor
for g in tools/gen_*.py; do python3 "$g" --check; done
(cd blood && blood --db "$(../scripts/blood_db.sh path check)" check --all-errors)
(cd blood && blood --db "$(../scripts/blood_db.sh path lint)" lint <changed.blood>)
```

### Subsystem Gates

| Subsystem Edited | Verification Commands |
|---|---|
| **`blood/packages/win32-*`** | `(cd blood && blood --db /tmp/aspf-test test packages/<pkg>)` + `for g in tools/gen_*.py; do python3 "$g" --check; done` + `bash scripts/audit_repo_hygiene.sh` + `tools/opsdb.sh doctor --repo .` |
| **`blood/packages/x86-*` / `factory-catalogs`** | Sequential `blood --db /tmp/aspf-test test packages/<pkg>` across touched `x86-*` / `a64-encode` / `factory-catalogs` + `python3 tools/gen_blood_codegen_hash.py --check` + `tools/opsdb.sh doctor --repo .` |
| **`blood/packages/d3d12-*` / `vulkan-*` / `cubin-metal` / `win32-d3d*`** | `MTL_DEBUG_LAYER=1` sequential `blood --db /tmp/aspf-test test packages/<pkg>` + `python3 tools/blood_guest_corpus.py --runner ./out/port-runner` |
| **`blood/packages/dxil-*` / `native-*` / `shader-*` / `win32-d3dcompiler`** | `DXIL_REQUIRE_METAL=1 blood --db /tmp/aspf-test test packages/native-dxil` (`588/590` in `tests/fixtures/`) + sequential `dxil-*` / `shader-hub` / `shader-tools` / `win32-d3dcompiler` |
| **`blood/packages/wwise-*` / `win32-audio`** | Sequential `blood --db /tmp/aspf-test test packages/<pkg>` for `wwise-{format,vorbis,dsp,engine}`, `win32-audio`, `win32-xaudio2`, `win32-fmod-openal-ext` |
| **`blood/packages/port-factory` / `factory-*` / `port-manifest`** | Sequential `blood --db /tmp/aspf-test test packages/{port-manifest,factory-catalogs,factory-doctor,factory-bundle,port-factory}` + `tools/opsdb.sh doctor --repo .` |
| **`blood/packages/port-runner` / `port-runner-cli`** | `scripts/build_port_runner.sh --release --db "$(scripts/blood_db.sh path runner)" -o out/port-runner` + single-test `-k` in separate DB: `blood --db "$(../scripts/blood_db.sh path rtest)" test packages/port-runner --release --timeout 300 -k '<pat>'` |
| **`blood/packages/port-ios-host` / `ios/PortHost` / `bink2-codec`** | `scripts/build_ios_staticlibs.sh --core --core-pkg port-ios-host --target ios-arm64 --opt s` + `blood --db /tmp/aspf-test test packages/bink2-codec` |
| **`macos/ASPF`** | `swift test --package-path macos/ASPF` |
| **`scripts/` / `tools/` Python** | `bash -n scripts/*.sh tools/*.sh` + `python3 -m unittest discover -s tools/port_acquire/tests -v` + `python3 -m unittest discover -s scripts -p 'test_*.py' -v` + `python3 -m unittest discover -s tools -p 'test_*.py' -v` |

## 2. Profiling Environment Variable Quick Card

- **Unified per-frame breakdown (`port-loader/src/frame_breakdown.rs`):**
  `PORT_FRAME_BREAKDOWN=<out.json>` (`--frame-breakdown <path>`), optional
  `PORT_FRAME_BREAKDOWN_RANGE=start..end` (`--frame-breakdown-range`). Emits JSON +
  `.summary.txt` covering per-thread CPU (main/render/submit/jobs), JIT/AOT stalls, bridge calls,
  GPU pass timing, Present pacing, and primary limiter diagnosis.
- **Always-on hitch/stall detector (`win32-rt/src/hitch.rs`):** `AW2_HITCH_OP_MS=20`, `AW2_HITCH_MS=50`,
  `AW2_STALL_MS=250`, `AW2_HITCH_LOG=<file>` (`AW2_HITCH_MS=0` disables).
- **Zero-perturbation ARM64 AOT + host PC sampler (`x86-runtime/src/pc_sample.rs`):**
  `AW2_PC_SAMPLE=500` (Hz), `AW2_PC_SAMPLE_REPORT_S=30`, `AW2_JIT_STATS=1`.
- **Interpreter / `GENERIC_INTERP` profiler (`x86-runtime/src/emu_prof.rs`):**
  `AW2_EMU_PROF=1` (entry funcs + IP + host calls), `=2` (+ generic mnemonics), `=3` (+ fast ops).
- **AOT block translation profile (`x86-runtime/src/emu/aot.rs`):** `PORT_JIT_PROFILE=1`.
- **Metal 4 GPU encoder/barrier counters & pass timing (`d3d12-metal/src/metal/{encstats,passtiming}.rs`):**
  `AW2_ENC_STATS=1`, `AW2_PASS_TIMING=1`.
- **ECS / scheduler job timeline (`x86-runtime/src/jobprof.rs`):** `AW2_JOB_PROF=<start_s>[,<dur_s>]`
  → `tools/jobprof{,_frame,_gpu,_passes,_sys}.py out/hitch/jobprof-<pid>.bin`.
- **macOS stack sampler:** Always call `/usr/bin/sample <pid> <secs> -file out/perf/sample.txt`
  explicitly (avoids Python `sample` shadowing) and analyze with `tools/perf/busy.py`.
