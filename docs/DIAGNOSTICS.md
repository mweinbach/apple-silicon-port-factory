# Port Factory Diagnostic & Verification Toolkit

Every diagnostic tool we use to hunt down CPU translation divergences, floating-point `NaN` / `MXCSR`
issues, AOT linking bugs, and reproducible gameplay regressions lives in the universal **Port
Factory** toolkit (`blood/packages/port-factory`, `x86-verify`, `port-loader-diag`, and
`tools/debug/`). All commands work on **any** Windows x86-64 `.exe`, `.dll`, or game install with
zero game-specific code.

Run every tool through the unified factory CLI (`./tools/opsdb.sh <cmd>` or `port-factory <cmd>`):

---

## 1. The 5-Stage Bug-Hunting Workflow

When a game exhibits corrupted geometry, `NaN` physics/animation glitches, wrong math, hangs, or
execution-tier mismatches, run these stages in order:

### Stage 1 — Static Runtime-Hazard Audit (`runtime-audit`)
Scan the game's `.exe` and `.dll` files offline in seconds to spot known Apple Silicon porting
hazards (`ldmxcsr`/`stmxcsr` FTZ/DAZ/RC assumptions, x87 FPU ops, AVX 256→128 narrowing ops,
approximate `rcp`/`rsqrt`, `loopcc` branches, `LOCK` atomics, `WaitOnAddress` imports, and RWX
sections):

```sh
tools/opsdb.sh runtime-audit /path/to/GameDir
tools/opsdb.sh runtime-audit /path/to/GameDir --only PhysX
```

### Stage 2 — Whole-Binary 4-Tier Differential Verification + Hardware Oracle (`verify-x86`)
Map every `.exe`/`.dll` offline (no `WinMain`/`DllMain`, no window/GPU), discover all reachable
basic blocks, and execute adversarial trials (normal, subnormal, `±0`, `±Inf`, `NaN`, boundary ints,
unaligned pointers) across all four execution tiers (`Generic` vs `FastOp` vs `Live JIT` vs `AOT`
and linked multi-block CFG traces, including `MXCSR` parity).

With [optimizing AOT](OPTIMIZING_AOT.md) enabled, the generic reference follows the
original x86 jumps across each joined region. The JSON field `aot_region_trials` counts
the unlinked comparisons that actually covered those jumps. In a conditional
region, `aot_conditional_taken` counts exits at the first branch, while
`aot_conditional_fallthrough` counts executions of the second comparison.
Only the latter contribute to `aot_region_trials`. `linked_traces_tested`
counts a separate pass after link patching. Neither count measures live game coverage.

A register-only countdown can execute several trips in one native block.
The verifier gives it one trip, then a larger budget. It replays each charged
x86 instruction and checks every branch before comparing state, including a
JIT side exit that stops before the final branch. The JSON fields
`jit_loop_batches` and `aot_loop_batches` count native checks that completed
more than one trip. These counts can differ even when both engines produce
the same architectural state. A zero count means the check did not exercise
a multi-trip batch in that tier.

Pass `--oracle` to also export passing FP/SIMD snapshots and validate them bit-for-bit on real
x86-64 hardware semantics via Rosetta 2:

```sh
# Scan an entire game install (defaults to exact-NaN mode PORT_JIT_FAST_NAN=0)
tools/opsdb.sh verify-x86 /path/to/GameDir

# Scan one DLL + cross-check samples on real Rosetta 2 x86-64 hardware in one command
tools/opsdb.sh verify-x86 /path/to/PhysX3_x64.dll --trials 4 --oracle --oracle-sample 64

# Focused RVA / FP-only sweep (legacy standalone x86-verify bin is on legacy-rust)
tools/opsdb.sh verify-x86 /path/to/Game.exe --fp-only --rva 0x1000..0x200000
```

#### Guest timestamp counter

On Apple Silicon, `RDTSC` reads the Arm virtual counter and scales it to **1 GHz**, so
one guest tick represents one nanosecond. Consecutive reads can return the same value when
the host counter has coarser resolution. `RDTSCP` waits for earlier instructions and loads
before reading the same clock. Both write the low and high 32 bits to EAX and EDX and
preserve RFLAGS. `RDTSC` preserves RCX. `RDTSCP` writes zero to ECX because the runtime
exposes one `TSC_AUX` value across guest threads.

JIT blocks, disk AOT, signed static AOT and generated Rust use the executing host's timer
capabilities. A 1 GHz counter supplies guest ticks directly. A 24 MHz counter uses an
exact multiply by 125/3. Other rates use integer division. Translated blocks keep the native
sample on the main path and place the compatibility paths outside it. Each code bank
shares the uncommon conversion and verifier routines.

`RDTSCP` completes prior loads with `DSB ISHLD`. On Darwin hosts advertising FEAT_ECV,
live reads then use the self-synchronizing `CNTVCTSS_EL0` at every counter rate. Older
hosts issue `ISB` before sampling `CNTVCT_EL0`. Standalone Rust AOT caches the
frequency on its first live sample. Generated modules containing `RDTSCP` check ECV during
image setup when they use their own clock.

`verify-x86`, `--diff-test`, shadow comparisons, and `AW2_EMU_VERIFY=1` use a repeatable
timestamp of `0x1000` so the same instruction can run twice and produce comparable register
snapshots. `PORT_AOT_VERIFY=1` checks cached machine code and leaves the guest clock live.
The runtime invalidates disk caches built with the old clock. Rebuild previously linked
static `.aot.o` objects from the original PE with `port-runner --pe FILE --emit-static-o DIR`.

To measure a timestamp followed by a dependent load, build the Windows x64 probe and run
its `load_tscp` export from a verified cache. The returned tick count divided by four times
the iteration count gives nanoseconds per read-and-load pair.

```sh
scripts/build_port_runner.sh --release --db /tmp/aspf-runner-db -o out/port-runner
bench_dir=$(mktemp -d)
xcrun clang -target x86_64-pc-windows-msvc -c tools/perf/guest_tsc.s -o "$bench_dir/probe.obj"
lld-link /dll /noentry /nodefaultlib "/out:$bench_dir/probe.dll" "$bench_dir/probe.obj"
(
    export PORT_AOT=1 PORT_AOT_VERIFY=1 PORT_HEADLESS=1 PORT_AOT_DIR="$bench_dir/cache"
    export TRANSLATOR_HOME="$bench_dir/vfs" AW2_EMU_VERIFY=0
    runner=./out/port-runner
    "$runner" --pe "$bench_dir/probe.dll" --prewarm-aot
    "$runner" --pe "$bench_dir/probe.dll" --call-export load_tscp -- 250000
)
```

`use_tsc` and `use_tscp` consume four full timestamps per iteration. `load_tsc` closes
each indexed load with an additional ordered read. `bench_rdtsc`, `bench_rdtscp` and
`bench_empty` measure eight back-to-back instructions per iteration. The same PE can
be compiled with `tools/opsdb.sh aot-crate` for standalone Rust measurements.
Regenerate Rust AOT crates and dylibs with `tools/opsdb.sh aot-crate FILE --out DIR` to
pick up the live clock and the loader's differential-verification mode.

#### Check the A64 words emitted by the JIT

[The A64 catalog](../db/a64_encodings.tsv) contains all 4,429 instruction encodings and
314 alias forms in Arm's September 2026 open-source A-profile release. [The emitter
matches](../db/a64_emitter_matches.tsv) record each emitted test word, its assembly, its
intended Arm operation page and the IDs matching both the bits and the assembly mnemonic.
Each row keeps its case number and word position so repeated instructions in a patched
sequence are traceable.
For example, the following commands show both register widths of `LSLV` and the cases that
emit them.

```sh
awk -F '\t' '$1 == "lslv"' db/a64_encodings.tsv
awk -F '\t' '$5 == "lslv"' db/a64_emitter_matches.tsv
(cd blood && blood --db /tmp/aspf-test test packages/a64-encode)
```

The test re-emits the corpus and checks the committed matches offline. Clang independently
assembled every reference word when the matches were generated, including its register,
immediate and displacement operands. To refresh the matches after editing the emitters or cases,
run from the repository root on Apple Silicon with the Xcode command-line tools installed.

```sh
out_dir="$(mktemp -d)"
PORT_A64_MATCHES_OUT="$out_dir/matches.tsv" \
  (cd blood && blood --db /tmp/aspf-test test packages/a64-encode) &&
  mv "$out_dir/matches.tsv" db/a64_emitter_matches.tsv
```

For a catalog lookup, read `pattern` from bit 31 to bit 0. A word must match every `0`
and `1` and may take either value at an `x`. Reject a word matching any comma-separated
pattern in `exclude`. The `mnemonics` column lists the spellings in Arm's assembly grammar,
including suffixed forms such as `sxtl2`. The `fields` column gives the diagram's variable
fields as `name[high:low]`. An ID such as `CSINC_64_condsel/CSET` identifies an alias and its base
encoding. `condition` retains Arm's feature and operand requirements. The word patterns
assume all architectural features are available. `preferred` records Arm's disassembly
preference for an alias. A matched row establishes an encoding for the supplied assembly.
Use the feature condition when selecting an instruction for a particular CPU.

To reproduce the full catalog, download the pinned BSD-licensed archive and pass it to the
generator. It checks the archive SHA-256 and can compare the result byte for byte with the
tracked TSV. Omit `--check` to write the catalog to stdout.
[Arm archive and license](../THIRD_PARTY_NOTICES.md#arm-a64-encoding-data)

```sh
python3 tools/debug/a64_catalog.py /path/to/AARCHMRS_OPENSOURCE_A_profile_FAT-2026-09.tar.gz --check
```

For an additional independent check, set `PORT_A64_ENCODINGS` to an external TSV of Arm
instruction patterns. This test also assembles the operands with Clang. To build the
external TSV, extract an Arm A64 ISA XML release outside the checkout and
pass the directory containing its instruction XML files to the converter.
Its TSV has a `page` column for the instruction's XML filename stem and a `pattern`
column with 32 bits in most-significant-first order. A variable bit is written as
`x`. [Arm A64 ISA XML, September 2026](https://developer.arm.com/-/cdn-downloads/permalink/Exploration-Tools-A64-ISA/ISA_A64/ISA_A64_xml_A_profile-2026-09.tar.gz)

```sh
ref_dir="$HOME/Library/Caches/port-factory/arm-a64/2026-09"
mkdir -p "$ref_dir"
python3 tools/debug/arm_encoding_table.py /path/to/ISA_A64_xml_A_profile-2026-09 > "$ref_dir/encodings.tsv.tmp" &&
  mv "$ref_dir/encodings.tsv.tmp" "$ref_dir/encodings.tsv"
PORT_A64_ENCODINGS="$ref_dir/encodings.tsv" \
  (cd blood && blood --db /tmp/aspf-test test packages/a64-encode)
```

### Stage 3 — Automated Reproducer & Frame Capture (`live-probe`)
Turn any manual bug into a repeatable, frame-paced reproducer using `PORT_CONTROL_DIR`.
`live-probe` launches `port-runner`, waits for a log readiness marker, pulses optional boot/menu
commands, executes a declarative step script (keyboard, mouse, XInput gamepad, PNG back-buffer
captures, `nantrace on/off`, frame waits), and returns a clean exit code (`0 = CLEAN`, `1 = BUG`,
`2 = ERROR/TIMEOUT`):

```sh
tools/opsdb.sh live-probe \
  --manifest games/<id>/game.toml \
  --game-dir /path/to/Game \
  --ready-regex "Present #10" \
  --settle-frames 120 \
  --step "shot out/probe_f0.png" \
  --step "pad 0 32000 18000 0 0 0 lthumb 120" \
  --step "shot out/probe_f1.png" \
  --fail-regex '\[diag-boundary\]|UNIMPLEMENTED' \
  --repeat 5
```

Or put the steps in a text file (`--script repro.txt`, one command per line, `#` comments allowed).

### Stage 4 — Execution-Mode Knob Matrix & `O(log N)` VA Bisection (`bisect-runtime`)
Plug any exit-code `0/1/2` reproducer (including `live-probe`) into `bisect-runtime`. It sweeps the
`x86-runtime` execution-mode matrix (`PORT_AOT=0`, `PORT_AOT_NO_LINK=1`, `PORT_AOT_NO_COND_PATCH=1`,
`PORT_JIT_FAST_NAN=0`, `PORT_JIT_LSE2_TRAP=0`, `PORT_JIT_STACK_TSO=1`, `PORT_JIT_XMM_PIN=0`,
`AW2_JIT_XMMREG=0`, `AW2_JIT_FLAGLAZY=0`, `PORT_JIT_TSO=0`, `AW2_JIT=0`, `AW2_EMU_FAST=0`) to
classify whether the bug is AOT-only, a JIT optimization, FastOp, or Generic/Win32 — and if a JIT/AOT
knob flips it clean, binary-searches `--bisect-range` via `PORT_AOT_SKIP` / `PORT_JIT_SKIP` down to
the exact guilty basic block:

```sh
tools/opsdb.sh bisect-runtime \
  --cmd "python3 tools/debug/live_probe.py --manifest games/<id>/game.toml --game-dir /path/to/Game --script repro.txt" \
  --bisect-range "Game.exe:0x1000..0x2000000" \
  --confirm-clean 3 \
  --out out/bisect_report.json
```

### Stage 5 — Live `NaN`-Birth Tracing + Rosetta 2 Hardware Oracle (`nan-trace` + `oracle`)
When a bug reproduces even in the Generic interpreter (e.g., an `MXCSR` / FP-environment mismatch,
middleware boundary NaN, or an x86 instruction semantic difference), record exact `NaN` births,
guest backtraces, and full pre/post CPU + `MXCSR` snapshots, then replay them on Rosetta 2:

```sh
# Launch under PORT_NAN_TRACE + PORT_NAN_BOUNDARY (arm mid-run via PORT_CONTROL_DIR `nantrace on`, or pass --armed)
tools/opsdb.sh nan-trace games/<id>/game.toml \
  --game-dir /path/to/Game \
  --module Game.exe \
  --dump-dir out/nan_snaps \
  --log out/nan_trace.jsonl \
  --control-dir out/ctl \
  --run-oracle

# Or replay existing snapshots under their captured MXCSR (or override --mxcsr to compare FTZ|DAZ vs IEEE-754)
tools/opsdb.sh oracle out/nan_snaps/ --quiet-matches
tools/opsdb.sh oracle out/nan_snaps/ --mxcsr 0x9fc0
tools/opsdb.sh oracle out/nan_snaps/ --mxcsr 0x1f80
```

---

### CPU feature and state probes

Run the CPU fixtures on Apple Silicon.

```sh
(cd blood && blood --db /tmp/aspf-test test packages/x86-verify)
```

The fixtures run the same guest code with generic interpretation, FastOp, live JIT, and a
serialized and reloaded AOT image. They check that the AOT run installs translated blocks.
The Rosetta option also executes the guest bytes as x86-64 Mach-O text for FXSAVE, standard
XSAVE, packed integer operations, and denormal arithmetic. Rosetta does not enumerate
XSAVEOPT or XSAVEC on the validation host. Those formats have architectural byte-layout,
mask, and restore tests.

The denormal probes exercise positive and negative inputs in all four masked FTZ/DAZ modes.
On cores without FEAT_AFP the two mixed modes use instruction-level software handling.
The test masks AFP on the current host to exercise this fallback. Host callbacks run with
the embedding thread's saved FPCR.


## 2. Runtime Environment Variable Reference

| Env Var | Component | Purpose |
|---|---|---|
| `PORT_NAN_TRACE` | `x86-runtime::diag` | Semicolon-separated spec: `module=a.exe,b.dll;range=mod:lo..hi;watch=lo..hi;host=sym;dump_dir=DIR;log=FILE;stores=1;max=N;armed=0\|1`. Zero overhead when unset. |
| `PORT_NAN_BOUNDARY=1` | `win32-rt` | Logs `[diag-boundary]` whenever non-finite floats cross middleware boundaries (e.g., `NvCloth::setSpheres`). |
| `PORT_FAIL_ON_UNIMPL_OP=1\|0` | `x86-runtime` / `port-loader` | Aborts with documented exit code `86` (`EXIT_UNIMPL_OP`) and a crash report when the generic interpreter hits an unimplemented x86-64 instruction (CLI `--fail-on-unimpl-op` / `--no-fail-on-unimpl-op`; default **on** for CLI bring-up runs and `live-probe`). |
| `PORT_JIT_SKIP` / `PORT_JIT_ALLOW` | `x86-runtime::diag` | Comma-separated `module:rva_lo..rva_hi` or absolute VA spans forced onto the interpreter. |
| `PORT_AOT_SKIP` | `x86-runtime::diag` | Comma-separated `module:rva_lo..rva_hi` spans excluded from AOT lookup (falls back to Live JIT). |
| `PORT_CONTROL_DIR=DIR` | `port-loader::live_ctl` | Enables frame-paced `<DIR>/cmd.txt` & `<DIR>/status.json` controller (`shot`, `key`, `mouse`, `moveto`, `click`, `wheel`, `pad`, `release`, `nantrace on\|off`, `quit`). |
| `PORT_AOT=0` | `x86-runtime` | Disables `.aot` cache loading (forces 100% Live JIT). |
| `PORT_AOT_NO_LINK=1` / `PORT_AOT_NO_COND_PATCH=1` | `x86-runtime` | Disables AOT direct branch patching / conditional branch patching. |
| `PORT_JIT_FAST_NAN=0` | `x86-runtime` | Enforces exact x86-64 NaN propagation & sign-bit parity in JIT/AOT. |
| `PORT_JIT_LSE2_TRAP=0` / `PORT_JIT_STACK_TSO=1` | `x86-runtime` | Controls LSE2 alignment-fault patching and stack-slot TSO ordering. |
| `AW2_JIT=0` / `AW2_EMU_FAST=0` | `x86-runtime` | Disables ARM64 JIT (`AW2_JIT=0`) or FastOp interpreter (`AW2_EMU_FAST=0`, pure Generic `iced-x86` interpreter). |

---

## 3. Structured JSON Output (`--json`, Schema v1)

Every audit, verification, inspection, stats, and runner command supports `--json` so scripts and
agents can consume results deterministically without parsing human-formatted tables.

When `--json` is passed:
- **stdout** contains **only** a single RFC 8259 JSON object conforming to the top-level envelope
  below (even on usage, runtime, or guest crash errors).
- Diagnostics, progress logs, warnings, and (in `port-runner --json`) guest stdout
  (`STD_OUTPUT_HANDLE` / fd `1`) are routed to **stderr** while the original stdout fd is reserved
  exclusively (`FD_CLOEXEC`) for the JSON envelope so chatty guests can never interleave with JSON.
- Shared types and payload builders live in `blood/packages/factory-json/`.

### Top-Level Envelope (`schema_version = 1`)

```json
{
  "schema_version": 1,
  "command": "win32-audit",
  "ok": true,
  "exit_code": 0,
  "data": { "...command-specific payload..." },
  "error": null
}
```

| Field | Type | Stability Guarantee |
|---|---|---|
| `schema_version` | `integer` (`1`) | Incremented only on breaking field renames or removals. Additive fields do not bump the version. |
| `command` | `string` | Canonical subcommand name (e.g. `"scan"`, `"win32-audit"`, `"anticheat-audit"`, `"runtime-audit"`, `"doctor"`, `"bundle-verify"`, `"ios-verify"`, `"verify-x86"`, `"oracle"`, `"app-audit"`, `"dotnet-audit"`, `"shader-inspect"`, `"game-profiles"`, `"stats"`, `"win32-stats"`, `"shader-formats"`, `"vfs-resolve"`, `"bundles"`, `"steam-scan"`, `"live-probe"`, `"bisect-runtime"`, `"port-runner"`). |
| `ok` | `boolean` | `true` iff `exit_code == 0`. |
| `exit_code` | `integer` | Exact process exit code from the [Exit-Code Table](#4-exit-code-table). |
| `data` | `object \| null` | Structured command payload (`null` on CLI usage/startup errors). |
| `error` | `string \| null` | Human-readable failure summary when `ok == false`, otherwise `null`. |

### Command `data` Payloads

| Command | Key `data` fields |
|---|---|
| `readiness` | `assessment`, `ranked_findings[]`, `binaries[]` (instruction forms, CPUID gaps and every regular/delay import), `unscanned[]`. [Usage and exit codes](OPS_DB.md#readiness-for-one-game) |
| `scan` | `binaries_scanned`, `total_instructions`, `jit_arm64_instructions`, `unmapped_instructions`, `aggregate_jit_coverage_pct`, `recorded_tsv`, `binaries[]` (`binary_name`, `is_dll`, `image_base`, `size_of_image`, `functions_count`, `exports_count`, `jit_coverage_pct`, `imported_dlls[]`, `by_category`, `top_mnemonics[]`, `unmapped_mnemonics[]`), `skipped[]` |
| `win32-audit` | `binaries_audited`, `total_imports`, `resolved_imports`, `unresolved_imports`, `aggregate_readiness_pct`, `binaries[]` (`binary_name`, `total_imports`, `resolved_imports`, `unresolved_count`, `readiness_pct`, `resolved_by_category`, `detected_middleware[]`, `unresolved[]`, `unresolved_by_dll`) |
| `anticheat-audit` | `binaries_audited`, `kernel_driver_blockers`, `binaries[]` (`binary_name`, `verdict_code`, `verdict`, `compatible`, `direct_syscalls`, `decoded_ssns[]`, `ud2_count`, `int3_count`, `cpuid_count`, `rdtsc_count`, `xgetbv_count`, `gs_teb_peb_reads`, `kuser_shared_reads`, `sections[]`, `anti_debug_imports[]`, `veh_seh_imports[]`, `memory_unpack_imports[]`, `kernel_driver_imports[]`) |
| `runtime-audit` | `binaries_audited`, `total_ldmxcsr`, `total_x87_ops`, `total_avx_narrow`, `total_approx_fp`, `total_lock_rmw`, `rwx_binaries`, `binaries[]`, `skipped[]` |
| `app-audit` | `binaries_audited`, `embedded_shaders_total`, `binaries[]` (`console_pipe_ipc_apis[]`, `desktop_ui_clipboard_dpi_apis[]`, `fs_watcher_mmap_apis[]`, `net_tls_crypto_apis[]`, `gpu_apis_by_backend`, `embedded_shaders_*`, `shader_profiles`) |
| `dotnet-audit` | `total_binaries`, `pure_il_count`, `r2r_count`, `mixed_mode_count`, `apphost_count`, `unity_mono_count`, `unity_il2cpp_count`, `native_non_dotnet_count`, `runtime_configs[]`, `global_metadata_dat[]`, `host_*_dylib`, `binaries[]` |
| `doctor` | `mode` (`"check" \| "fix"`), `db_clean`, `drifted_count`, `databases[]` (`file_name`, `path`, `label`, `status`, `drifted`, ...), `vfs` (`root`, `mounts`), `shaders` (`cache_dir`, `dx12_available`, `dx11_available`, `vulkan_spirv_available`), `pe_audits` (optional combined object when PE paths are passed) |
| `bundle-verify` | `bundles_verified`, `passed_bundles`, `failed_bundles`, `bundles[]` (`app_path`, `passed`, `pass_count`, `warn_count`, `fail_count`, `checks[]`) |
| `ios-verify` | `bundle_path`, `passed`, `is_ipa`, `bundle_id`, `executable_name`, `macho_arch`, `macho_platform_id`, `macho_platform_name`, `static_aot_modules`, `has_game_toml`, `has_game_dir`, `bundled_exe_present`, `portable_shader_files`, `host_mtl4a_files`, `macos_framework_leaks[]`, `codesign_ok`, `issues[]` |
| `verify-x86` | `binaries_verified`, `blocks_tested`, `trials_executed`, `linked_traces_tested`, `critical_mismatches`, `config`, `binaries[]` (`module`, `passed`, `fast_mismatches`, `jit_mismatches`, `aot_mismatches`, `linked_aot_mismatches`, `critical_mismatches`, `mismatches[]`), `skipped[]`, optional `oracle` (when `--oracle` is passed) |
| `oracle` | `unique_snapshots`, `tested`, `skipped_mem`, `divergences`, `cases[]` |
| `shader-inspect` | `shaders_inspected`, `shaders[]` (`name`, `byte_len`, `format_code`, `format_family`, `shader_model_or_version`, `container_parts[]`, `entry_points[]`, `resource_count`, `embedded_dxbc_count`, `embedded_spirv_count`) |
| `game-profiles` | `profiles_count`, `synced_tsv`, `profiles[]`, `detected_binaries[]` |
| `stats` / `win32-stats` / `shader-formats` / `vfs-resolve` / `bundles` / `steam-scan` | Structured inventory/catalog payloads matching the human-readable summaries |
| `live-probe` / `bisect-runtime` | Structured probe/bisection payloads |
| `boot-triage` | `target`, `run` (`mode`, `exit_code`, `signal`, `timed_out`, `elapsed_ms`, `frames_presented`, `graphics_api`, `log_lines`, `boot_report_found`, `crash_report_found`), `blocker` (`class`, `subkind`, `summary`, `log_line`, `evidence`, `dll`, `symbol`, `exception_code`, `hresult`, `location`, `faulting_instruction`, `backtrace[]`, `last_activity[]`), `owner` (`crate`, `paths[]`, `area`, `reason`, `next_step`), `secondary_signals[]`, `missing_probes[]`, `human_summary` |
| `port-runner --no-run` | `target`, `exe_base`, `preferred_base`, `total_modules`, `pe_modules`, `builtin_modules`, `load_elapsed_ms`, `unresolved_count`, `unresolved_by_dll`, `ops_report` (populated when `--ops-report` is also set) |
| `port-runner` (live run) | `target`, `stop_reason` (`"guest_exit" \| "crash" \| "max_frames" \| "timeout"`), `frames_presented`, `elapsed_ms`, `max_frames`, `timeout_secs`, `guest_exit_code` |

---

## 4. Exit-Code Table

Every command in `port-factory` (`tools/opsdb.sh`), `tools/debug/x86_oracle.py`, and
`port-runner` follows this exit-code contract:

| Exit Code | Constant | Meaning | Commands |
|---:|---|---|---|
| `0` | `OK` | Success: clean audit, verification passed, `--no-run` had `0` unresolved imports, guest exited `0`, or `--max-frames` reached cleanly. | All commands |
| `1` | `RUNTIME_ERROR` | General runtime, I/O, PE parse, or internal startup error (also `port-runner` non-zero guest exits pass through their guest exit code). | All commands |
| `2` | `USAGE_ERROR` | Invalid CLI flags, unknown subcommand, missing required arguments, invalid numeric limit (`<= 0`), or no matching PE inputs. | All commands |
| `3` | `UNRESOLVED_IMPORTS` | Unresolved static or Win32 imports detected (`unresolved_count > 0`). | `port-runner --no-run`, `win32-audit` |
| `4` | `VERIFICATION_FAILED` | Verification failure, `db/*.tsv` drift, bundle check failure, or differential mismatch. | `doctor`, `bundle-verify`, `ios-verify`, `verify-x86` / `x86-verify`, `oracle`, `port-runner --diff-test` |
| `5` | `INCOMPATIBLE` | Hard compatibility blocker detected (e.g. Ring-0 kernel driver imports). | `anticheat-audit` |
| `124` | `TIMEOUT` | Wall-clock run limit (`--timeout-secs`) exceeded before completion or `--max-frames`. | `port-runner --timeout-secs`, `bisect-runtime` |

---

## 5. Bounded Runs (`--timeout-secs`, `--max-frames`)

`port-runner` supports bounded execution for automated smoke testing and agent loops:

```sh
# Stop cleanly (exit 0) after 60 presented frames, or abort (exit 124) after 45 seconds
./out/port-runner --manifest games/<id>/game.toml --game-dir /path/to/Game \
  --max-frames 60 --timeout-secs 45 --json

# Fast offline import check (exits 0 if all resolved, 3 if any unresolved)
./out/port-runner --pe /path/to/Game.exe --no-run --ops-report --json
```

- `--timeout-secs SECS` (positive finite float/integer): starts a wall-clock watchdog thread that
  flushes the optional JSON summary and terminates via `_exit(124)` even if the guest is deadlocked.
- `--max-frames N` (integer `>= 1`): counts presented frames through the single API-neutral hook
  seam `port_loader::run_limits::on_frame_presented(hwnd, frame)` and calls `exit_process(0)` as
  soon as frame `N` completes.

---

## 5b. Graphics, Shader, PSO, Cubin & Frame Hazard Auditing

Alongside the CPU toolkit above, `port-factory`, `d3d12-metal`, and `d3d12-replay` expose
game-agnostic scanners for D3D12-to-Metal 4 hazards (concurrent compute-encoder races,
special-float raster outputs, PSO/static-linking mismatches, and PTX/cubin regressions):

```sh
# Unified auto-detecting scan (game dirs, shaders, manifests, DLLs/cubins, PNGs, boot reports)
tools/opsdb.sh graphics-audit /path/to/GameDir /path/to/ShaderCache/manifests/<id> --deep --json

# Individual offline scanners (all support --json and --fail-on error|warn)
tools/opsdb.sh shader-audit /path/to/ShaderCache/manifests/<id> --deep [--profile strict|compat|both] [--compile-msl] [--embedded]
tools/opsdb.sh pso-audit /path/to/pso_manifest --verify-blobs [--check-native]
tools/opsdb.sh cubin-audit /path/to/GameDir [--no-compile] [--nax auto|0|1|both]
tools/opsdb.sh frame-audit /path/to/captures/ [--ref /path/to/baseline/] [--tile 64]

# Single-frame live compute barrier/resource hazard audit (zero overhead when off)
PORT_DIAG_HAZARD_AUDIT=120 PORT_DIAG_HAZARD_AUDIT_LOG=out/hazard.log \
  ./out/port-runner --manifest games/<id>/game.toml --game-dir /path/to/Game --report-json out/report.json

# Offline D3D12 binary call-trace barrier/view/resource/PSO audit
./out/d3d12-replay out/d3d12.trace --audit-barriers [--json]
```

- `port-runner --report-json` also records deduplicated `shaders.pso_failure_samples`
  (plus `pso_create_failures`) whenever D3D12 PSO or DXR state-object creation fails,
  and embeds `hazard_audit` when a `PORT_DIAG_HAZARD_AUDIT` frame completes.

---

## 6. Source Packages

| Tool | Source |
|---|---|
| Shared JSON output schema & exit-code table | `blood/packages/factory-json/` |
| Bounded run limits & present hook seam | `blood/packages/port-runner/`, `port-loader-diag/` |
| Static hazard auditor & CLI integration | `blood/packages/port-factory/`, `factory-report/` |
| Graphics/shader/PSO/cubin/frame hazard scanners | `blood/packages/port-factory/` |
| Live single-frame barrier auditor & PSO failure telemetry | `blood/packages/d3d12-cmdlist/` |
| Offline trace barrier/resource auditor | `blood/packages/d3d12-replay/` |
| Headless boot-triage runner & blocker classifier | `blood/packages/port-factory/` |
| Offline PE/DLL verifier (`verify-x86`) | `blood/packages/x86-verify/`, `x86-audit/` |
| Live `NaN`-birth / watchpoint / host tracer | `blood/packages/x86-exec/`, `port-runner/` |
| Live frame-paced controller (`PORT_CONTROL_DIR`) | `blood/packages/port-loader-diag/live_ctl.blood` |
| Offline D3D12 trace replay, Metal 4 `--bench` & `--golden` | `blood/packages/d3d12-replay/` ([D3D12.md](D3D12.md)) |
| Self-hosted Apple Silicon GPU, audio & E2E CI lane | `.github/workflows/gpu-e2e.yml` ([GPU_CI.md](GPU_CI.md)) |
| Universal game-agnostic probe harness | `tools/debug/live_probe.py` |
| Execution-mode matrix & VA bisector | `tools/debug/bisect_runtime.py` |
| Rosetta 2 x86-64 hardware snapshot oracle | `tools/debug/x86_oracle.py` |
