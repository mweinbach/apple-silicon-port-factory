---
name: profile-and-verify
description: Profile boot latency, CPU/AOT/interpreter hotspots, hitches/stalls, and Metal 4 GPU pass/encoder timing, and run the targeted pre-commit and pre-PR verification matrix (architectural boundaries, tools/opsdb.sh doctor catalog drift check, and sequential Blood test suites). Use when optimizing performance, diagnosing stutters/hitches, or validating changes before committing or opening a PR.
---

# Profile Performance & Run Pre-PR Verification

See [verification_matrix.md](./references/verification_matrix.md) for the complete per-subsystem Blood
`0.0.26` test commands (with isolated `BLOOD_DB` rules and CI RAM limits) and full profiler env-var
reference.

## 1. Profiling Toolkit (Pick the Right Profiler)

| Bottleneck | Built-in Tool / Env Var | Output & Analysis |
|---|---|---|
| **Unified per-frame CPU/JIT/bridge/GPU-pass/Present breakdown** | `PORT_FRAME_BREAKDOWN=<out.json>` (`--frame-breakdown`), optional `PORT_FRAME_BREAKDOWN_RANGE=start..end` (`port-loader/src/frame_breakdown.rs`) | Emits structured JSON + `.summary.txt` + limiter diagnosis: per-thread CPU by role (`main`/`render`/`submit`/`jobs`), JIT/AOT compile stalls, bridge call counts, Metal 4 GPU pass times, and Present pacing. |
| **Hitches, frame spikes, multi-thread freezes** | Always on (`win32-rt/src/hitch.rs`): `AW2_HITCH_OP_MS=20`, `AW2_HITCH_MS=50`, `AW2_STALL_MS=250` (`=0` disables) | Emits `[HITCH:FRAME]` breakdowns & live `SIGUSR2` mixed PE+host backtraces to `out/hitch/hitch-<pid>.log`. |
| **Native ARM64 AOT vs host CPU hotspots** | `AW2_PC_SAMPLE=500` (`x86-runtime/src/pc_sample.rs`, zero codegen change so `.aot` caches stay valid!) | Mach `ARM_THREAD_STATE64` sampler writing per-module AOT block RVAs & `dladdr` host symbols every 30 s (`pc-sample-<pid>.txt`). |
| **Interpreter / `GENERIC_INTERP` hotspots** | `AW2_EMU_PROF=1` (funcs + IP + host calls), `=2` (+ generic mnemonics), `=3` (+ fast ops) (`emu_prof.rs`) | Writes `out/hitch/emu-prof-<pid>.log` and annotates `[HITCH:FRAME]` reports. |
| **GPU encoder & barrier overhead** | `AW2_ENC_STATS=1` (`d3d12-metal/src/metal/encstats.rs`) | Per-frame draw/clear/util/compute encoders, queue/app barriers, ICB expands, folded/deferred clears. |
| **GPU pass duration & idle bubbles** | `AW2_PASS_TIMING=1` (`d3d12-metal/src/metal/passtiming.rs`) | Relaxed encoder boundary timestamps via 8 pooled 4096-entry `MTL4CounterHeap`s; reports GPU busy time, bubbles, and costliest encoders. |
| **MetalFX quality / perf A/B** | Compare `PORT_METALFX=1` (`PORT_METALFX_TEMPORAL=1\|0`) vs `PORT_METALFX=0` | Paired frame-time & `live-probe` PNG sharpness comparison. |
| **ECS / job scheduler timeline** | `AW2_JOB_PROF=<start_s>[,<dur_s>]` (`x86-runtime/src/jobprof.rs`) | Writes `out/hitch/jobprof-<pid>.bin`; analyze with `tools/jobprof{,_frame,_gpu,_passes,_sys}.py`. |
| **macOS thread sampling** | Invoke `/usr/bin/sample <pid> <secs> -file out/perf/sample.txt` explicitly (a Python `sample` package can shadow it!). *(Legacy `tools/perf/boot_time.sh` is archived on `legacy-rust`.)* | Summarize any macOS `sample` dump with `tools/perf/busy.py out/perf/sample.txt [--top 8] [--paths 6]`. |

### Reading Sample Profiles
- Busy `com.apple.rosetta.exceptionserver` → writes hitting executable pages (W^X / SMC trap). Keep
  mutable counters, tables, and vtables strictly off RX pages.
- High `jit_host_xfer` or `QueryPerformanceCounter` CPU → check whether hot leaf Win32/CRT calls
  belong in `plain_builtin_fns()` / `pure_float_math_fns()` (`win32-rt/src/lib.rs`) for tagged
  `JEnt::fast` / inline QPC dispatch.
- High `d3d12-metal-cs` `realloc` / lock time → check `TrackedSet<T>` reuse, `with_resource_registry`
  coalescing, and `win32-rt/src/d3d12/cmdlist.rs` inline stack captures.
- Sustained JIT codegen → repeated `va_gen` / `VirtualProtect` churn or missing offline
  `--prewarm-aot` coverage (`PORT_JIT_PROFILE=1`).

## 2. Pre-Commit & Pre-PR Fast Verification Gate

Always run `blood` commands **from `blood/`** with **isolated `BLOOD_DB` directories** (never reuse
a `BLOOD_DB` across worktrees or run `blood test` in the same DB after `blood lint`; pass strictly
one `packages/<name>` per `blood test` invocation when executing tests; workspace-wide
`blood test --list` is plan-only in `0.0.26` and finishes in `~1.6s` across `4,300` tests):

```sh
# 1. Repo hygiene, boundaries, generators & canonical db/*.tsv drift gate
bash scripts/audit_repo_hygiene.sh --staged --doctor
for g in tools/gen_*.py; do python3 "$g" --check; done

# 2. Targeted package tests & lint (separate isolated DBs!)
(cd blood && blood --db /tmp/aspf-test-db test packages/<name>)
(cd blood && blood --db /tmp/aspf-lint-db lint packages/<name>/<file>.blood)

# 3. Full check (13.47 GiB RSS) and universal runner build (46.76 GiB RSS, cross-cutting edits) on Blood 0.0.26
(cd blood && blood --db /tmp/aspf-check-db check --all-errors)
scripts/build_port_runner.sh --release --db /tmp/aspf-runner-db -o out/port-runner
```

Then run the subsystem-specific tests from [verification_matrix.md](./references/verification_matrix.md)
(e.g., `MTL_DEBUG_LAYER=1` for GPU edits, `DXIL_REQUIRE_METAL=1` for `native-dxil`, `swift test
--package-path macos/ASPF` for launcher/CLI contract edits).

Commit format: `<area>: <imperative summary>` (`factory`, `x86`, `win32`, `loader`, `d3d12`,
`d3d11`, `vulkan`, `shaders`, `audio`, `pe`, `ios`, `games`, `tools`, `docs`, `build`).
Update `docs/TODOS.md` / `docs/STATUS.md` when closing tracked items (preserving `<!-- opsdb:catalog -->`
markers in `docs/STATUS.md`).
