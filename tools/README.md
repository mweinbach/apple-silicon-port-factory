# Tools (`tools/`)

Helper scripts cover universal factory operations, code/table generators, the Windows guest corpus,
debugging/bisection, profiling, and game acquisition. Generated outputs and logs live in gitignored
directories (`out/`). Never commit game binaries or personal machine paths.

*(Legacy Alan Wake 2 reverse-engineering scripts — `tools/fndb/`, `tools/fndb.sh`,
`tools/decomp_scale/`, `tools/ghidra_*.sh`, `tools/audio_harness.sh`, `tools/audio_oracle.sh`,
`tools/debug/{export_symbols,lldb_aw2}.py` — along with Rust-only helpers `tools/rosetta_run.sh`,
`tools/naga-wgsl2spv/`, `tools/wine_nls_bestfit.py`, `tools/shader-promotion/`, and
`tools/perf/{bench_pe_loops.py,boot_time.sh,build_static_runner.py}` are archived on the
deletion-protected `legacy-rust` branch and `archive/legacy-rust` tag.)*

---

## 1. Universal Factory, Generators & Debugging Tools

| Tool | What it does |
|---|---|
| `tools/port-acquire` | Pluggable CLI game acquisition wrapper (`epic` via Heroic's `legendary`, `steam` via native `arm64` `DepotDownloader`, plus `tools/port_acquire/backend.py` interface for additional stores) with `--json` output, fuzzy search, DLC/redistributable listing, and `port-acquire-manifest.json` export. See [docs/ACQUISITION.md](../docs/ACQUISITION.md) and [docs/STEAM_ACQUIRE.md](../docs/STEAM_ACQUIRE.md). |
| `tools/opsdb.sh` | Shell wrapper around Blood `port-factory`. Invokes `$PORT_FACTORY` if executable, else `port-factory` on `PATH`, else builds `port_factory.main --release --opt s` from `blood/` using an isolated `BLOOD_DB` (`$PORT_FACTORY_DB`, defaulting under `${TMPDIR:-/tmp}`). See [docs/OPS_DB.md](../docs/OPS_DB.md). |
| `tools/blood_guest_corpus.py` | Compiles and runs the Windows guest corpus from `tests/guest-corpus/` (`manifest.json` + `.c`/`.cpp` sources + `inline/*.c`) and shader fixtures from `tests/fixtures/` against Blood `port-runner` (using Zig 0.16.0 and `tools/moltenvk/` for optional MoltenVK GPU tests). |
| `tools/gen_win32_forwards.py` | Validates and checks pure versioned DLL forwarder entries in [`blood/data/versioned_forwards.tsv`](../blood/data/versioned_forwards.tsv) against `db/wine12_exports.tsv` and `blood/packages/port-manifest/{crt_forwards,d3dx_forwards}.blood` (`--check`, `--stats`; run with `python3 -B`). |
| `tools/gen_blood_codegen_hash.py`, `gen_blood_dll_tables.py`, `gen_blood_ordinals.py`, `gen_win32_shards.py` | Code/table generators for Blood runtime codegen digests, builtin DLL tables, fixed ordinals, and the 19 Stage-3 `win32-shard-*` domain shards (`for g in tools/gen_*.py; do python3 "$g" --check; done`). |
| `tools/plan_game_shards.py` | Scans a Windows game install to compute the minimal subset of Win32 domain shards (`required_shards.json`) for `--for-game` builds in `scripts/build_port_runner.sh` and `scripts/build_ios_staticlibs.sh`. |
| `tools/wine_exports.py`, `tools/wine_bindings.py` | Offline Wine export audit and binding helpers (with `tools/test_wine_*.py` unit tests). See [docs/WINE_BINDINGS.md](../docs/WINE_BINDINGS.md). |
| `tools/moltenvk/` | Build scripts, patches (including the MoltenVK 1.4.0 `1x1` swapchain `drawableSize` guard), and notice generation for the optional MoltenVK runtime (relocated from `legacy-rust:crates/dxil-metal/tools/moltenvk/`). |
| `tools/debug/live_probe.py` | Universal frame-paced `PORT_CONTROL_DIR` automation, input scripting, PNG capture, and pass/fail reproducer (`tools/opsdb.sh live-probe`). Honors `PORT_RUNNER` / `--runner`. See [docs/DIAGNOSTICS.md](../docs/DIAGNOSTICS.md). |
| `tools/debug/bisect_runtime.py` | Execution-mode knob matrix (`PORT_AOT`, `FAST_NAN`, `LSE2_TRAP`, `STACK_TSO`, `XMM_PIN`, `AW2_JIT`, `AW2_EMU_FAST`) + `O(log N)` `PORT_AOT_SKIP`/`PORT_JIT_SKIP` bisector (`tools/opsdb.sh bisect-runtime`). |
| `tools/debug/x86_oracle.py` | Replays `PORT_NAN_TRACE` / `x86-verify` JSON snapshots (including exact GPR/XMM/YMM/`MXCSR`) on real Rosetta 2 x86-64 hardware (`tools/opsdb.sh oracle`). |
| `tools/debug/a64_catalog.py`, `arm_encoding_table.py` | ARM64 encoding table maintenance helpers for `db/a64_encodings.tsv`. |
| `tools/perf/verify_register_loops.py` | Checks x86 register loops against a separately compiled Rosetta 2 reference. Audits the interpreter with loop optimization off and on, JIT, and signed static AOT. |
| `tools/perf/busy.py` | Summarizes a macOS `/usr/bin/sample` file into per-thread busy percentages (filtering idle waits) and hottest leaf paths. |
| `tools/lldb.sh` | Safe LLDB wrapper that **attaches by PID** after `port-runner` (`$PORT_RUNNER`) maps guest images (`AW2_WAIT_DEBUGGER`), installs `-b <va\|rva\|name>` breakpoints, and resumes. Includes a timeout watchdog and exit cleanup trap. |
| `tools/audio_dc_bank.py`, `tools/audio_dc_analyze.py` | Wwise 2022 `.bnk` DC-PCM test-bank rewriter and float WAV onset/plateau/ramp analyzer (see [docs/AUDIO.md](../docs/AUDIO.md)). |
| `tools/jobprof.py`, `tools/jobprof_sys.py`, `tools/jobprof_frame.py`, `tools/jobprof_gpu.py`, `tools/jobprof_passes.py` | Offline analyzers for `jobprof-<pid>.bin` traces: overall summary (`jobprof.py`), per-system inside view (`jobprof_sys.py`), Present-to-Present frame critical path (`jobprof_frame.py`), CPU+GPU occupancy/latency (`jobprof_gpu.py`), and render-pass wait analysis (`jobprof_passes.py`). |

### Register loop verification

On an Apple Silicon Mac with Rosetta, Xcode, `blood 0.0.26`, and Zig, run the check from the
project root (pass `--runner` if your `port-runner` binary is at a custom path).

```sh
python3 tools/perf/verify_register_loops.py --trials 48 --seed 673918
```

The same x86 assembly runs on randomized inputs and boundary cases in a Mach-O reference and
a Windows guest. Each input records four XMM registers, seven integer registers, and the
arithmetic flags. The check compares every output bit, balances the guest instruction counts,
and requires the signed run to execute entirely from its linked code. Two negative controls
change a reference word and the guest entry point. The first must report the exact mismatch
and the second must reject the stale object. Inspect `results.json` and the per-mode logs
under the reported `out/register-verification/run-*` directory. Keep generated binaries local.

### Built-in crash reports (`blood/packages/port-signals`, `port-loader-diag`)
On an unhandled guest exception, host fault, `__fastfail`, unresolved-import trap, or CRT abort,
the runtime logs a structured crash report and writes both `out/crash/crash-<pid>-<time>.txt` and a
schema v1 `out/crash/crash-<pid>-<time>.json` sidecar (override with `PORT_CRASH_DIR` /
`AW2_CRASH_DIR`). Each report contains the exception code, watchdog/heartbeat state, annotated
registers, bytes + disassembly at `RIP`, and mixed guest/host backtraces for all threads (guest PE
and dynamic table frames unwind via `.pdata`, with stack scanning only as a fallback when unwinding
stops early; host frames walk frame pointers; peer threads are paused briefly via `SIGUSR2`).

### Critical LLDB + Rosetta warning
**Never `process launch` an x86-64 Rosetta binary under `lldb`** (especially with
`--stop-at-entry`). A stopped Rosetta process can leave an orphaned
`/Library/Apple/usr/libexec/oah/debugserver` that wedges `oahd` machine-wide until
`sudo killall -9 oahd`. Always use `tools/lldb.sh`, which only attaches by PID and cleans up on
exit. Use Xcode's `xcrun -f lldb`, and call `/usr/bin/sample` explicitly so a Python `sample`
package on `PATH` doesn't shadow it.

### Reading Rosetta profiles
- A busy `com.apple.rosetta.exceptionserver` thread means writes are hitting executable code pages
  (self-modifying code trap). Keep mutable data strictly off RX/RWX pages.
- Guest threads busy in `Rosetta Runtime Routines` should happen once per code page; sustained
  activity there indicates code invalidation or repeated translation.
