# Optimizing x86-64 translation on Apple Silicon

> **Blood `0.0.26` note:** The active optimizing AOT translator lives in `blood/packages/x86-*` (build `port-runner` with `scripts/build_port_runner.sh`). Historical `crates/` links and `cargo` commands below refer to the archived `legacy-rust` branch; use `tools/opsdb.sh` for `steam-convert`, `bundle-verify`, `ios-bundle`, and `ios-verify`.

Rust decodes the guest program and emits native AArch64. This compiler works on groups of
decoded x86 instructions before emission, then arranges the generated blocks for direct
execution. The [interpreter optimizer](INTERPRETER_LOOPS.md) can also execute whole loops
and sequences of integer or vector operations using code already present in the application.
See the [performance checkpoint](INTERPRETER_LOOPS.md#performance-checkpoint) for
comparisons with the JIT across isolated loops and library workloads.

## Signed apps

On an Apple Silicon Mac, `steam-convert --format app`, `steam-port` and `ios-bundle` precompile
the mapped Windows modules by default. The builder links the resulting ARM64 Mach-O objects
into the macOS runner or iOS host, checks the linked module count, then signs the app.
It fails if the primary executable produces no object or the link loses a module.
Repackage after updating the guest or the translator.

```sh
tools/opsdb.sh steam-convert /path/to/Game.exe --out out/Game.app --sign-identity -
tools/opsdb.sh bundle-verify out/Game.app --full
tools/opsdb.sh ios-bundle /path/to/Game.exe --target sim --release --out out/GameSim.app --sign -
tools/opsdb.sh ios-verify out/GameSim.app
```

These examples use local ad hoc signing. Use the appropriate identity and provisioning
profile for device builds. A signed module can cover only some entry points. The default
host interprets misses, including changed images, without generating executable memory.
Set `PORT_AOT_STRICT=report` to inspect executed instructions per tier and runtime compile
counts. Verify coverage on the workload you ship. A successful link alone cannot establish it.

On macOS, `--no-static-aot` packages the disk-cache and JIT runner. With the signed host,
`PORT_EXEC_MODE=jit` allows dynamic compilation on misses and `PORT_EXEC_MODE=interp` forces
interpretation. On iOS, `--no-static-aot` packages an interpreter build. The macOS
`--max-fns` option controls the independent Rust source translator and defaults to zero
for signed static apps. The standalone `port-runner --pe` keeps its existing execution policy.

For `--emit-static-o`, the default code generation settings match production JIT/AOT:
`PORT_JIT_OPT=15`, `PORT_AOT_OPT=1`, `PORT_JIT_FAST_NAN=1`, `PORT_JIT_BUDGET_LIGHT=1`,
and `PORT_JIT_STATIC_GOT=1` (routing inline plain-call pointers through a writable
`(__DATA, __saot_got)` table populated at module bind time while keeping `__TEXT` strictly
read-only). Explicit settings take precedence (audit harnesses pass `PORT_JIT_FAST_NAN=0`
and `PORT_JIT_BUDGET_LIGHT=0`). Static emission disables alignment fault patching. Ordered REP copies and fills check natural alignment once per run, skipping even
that check for proven addresses. Skewed addresses keep the checked path.

On December 11, 2026, the signed macOS apps took 0.26% less time than warm JIT across
100 equally weighted x86-64 loops on an M3 Ultra. The 96.15% interval over 40 paired
rounds ranged from 0.54% faster to 0.08% slower. The upper bound stayed below the 5%
slowdown limit overall and in all ten families. No individual loop had a lower bound
above 10% slower. All audited instructions hit signed code. These numbers cover steady-state
execution of those loops. Games with interpreter misses and physical iOS devices need
separate measurements.

The [December 12 comparison across the same 100 operations](SIGNED_AOT_RESULTS.md)
covers signed AOT, warm JIT, the loop interpreter and Rosetta 2. Across the two
40-round series, the equal-weight AOT / warm JIT time ratios were
0.9966 and 0.9964. The new register reductions can complete a whole loop within
one tick of the guest clock. The comparison keeps those original readings separate
from measurements with repeated calls.

The [follow-up on REP MOVSQ, VADDPS and XCHG](SIGNED_AOT_FOLLOWUP.md)
repeats all 100 operations on the M3 Ultra. Every operation met the 5% warm JIT
limit in both 40-round series. The 64-byte copy was faster than warm JIT.
Both engines improved on packed addition and memory exchange. Each signed ARM64
module now starts on a 128-byte boundary to keep the position of guest loops
within a cache line stable when host code changes.

The [signed AOT comparison with Rosetta 2](SIGNED_AOT_ROSETTA.md)
repeats all four modes on the same M3 Ultra. Signed AOT beat Rosetta 2
on 100/100 loops, up from 54/100. Both 40-round series had to place the
entire interval below 1.00. A separate check with longer timings on short
cases gave 100/100. Across the original design, 91/100 met the 5% warm JIT
limit. These results cover the timed loops on this Mac.

## Strict AOT and Windows exceptions

Test a fresh prewarm with `python3 -B tools/blood_guest_corpus.py --runner
out/port-runner --suite os --mode aot-strict`. The harness uses `--aot-only`,
disables the runtime JIT and sets `PORT_AOT_STRICT=fail`. Exit 87 means a
recorded fallback. The application can print its PASS marker before the
coverage check fails. Keep the exit status and boot report with the marker.

Complete offline PE prewarm (`--aot-max-blocks 0`) adds native restart entries
at memory instructions and their successors when `PORT_AOT_STRICT=fail` or
`PORT_AOT_EXCEPTION_ENTRIES=1` is set (default off otherwise to avoid 3–4×
code bloat on large binaries; `PORT_AOT_EXCEPTION_ENTRIES=0` disables them).
A bounded block budget retains the original discovery order.
Handler roots include validated MinGW landing pads and explicit continuations
after illegal instructions. Rewarm old images after changing the compiler digest.

Read the `aot_fallbacks` object in the JSON report alongside the process status.

- `aot_traps` counts native hardware faults. `resumed_aot_traps` counts the
  subset resolved by the guest VM or a guest handler. The exception dispatcher
  and 4 KiB protection service can still do work on a 16 KiB host.
  Unresolved AOT traps and a missing block at a retry RIP still fail strict mode.
- A fetch violation or architectural illegal instruction stops before a guest
  instruction can be interpreted. Valid uncovered guest code still incurs a
  miss. A lazy host-export lookup must still resolve through the owning provider.
- A second `SEC_IMAGE` mapping can enter an existing compiled return block
  only if both executable ranges are read-only, the image identity and bytes match,
  and every instruction is position independent. The runner checks each entry.
  Absolute code, RIP-relative loads and unsupported blocks use ordinary lookup.
- `interp_fallback_insns`, guest service steps, runtime compilation, misses,
  bailouts and site counts remain separately inspectable. An exit code alone
  cannot establish an absence of all interpreter or VM work.

For a negative control, use a fresh cache directory and a program with at least
two basic blocks. Prewarm with `--aot-max-blocks 1`, then run the same image
with `--aot-only` and `PORT_AOT_STRICT=fail`. An uncovered executable target
should give exit 87 and an `aot_miss` in the report. A missing cache should
still report `module_missed`.

The offline cache excludes read-only folding for images with a nonempty import
directory and no usable IAT directory. Resolved thunk addresses in otherwise
read-only sections can vary between processes. The code and key always use
the same candidate policy for prewarm and load.

## Try it

For standalone JIT and disk AOT, the experimental settings below default to zero.
Use the same compiler settings to prewarm
and run. Start a fresh process when changing a setting. A new compiler or a change to either
code-generation setting requires a matching AOT cache.

| Setting | What it enables |
| --- | --- |
| `PORT_AOT_OPT=1` | Local simplification, bounded multi-block regions and native block layout during AOT compilation |
| `PORT_JIT_OPT=1` | Shorter locked integer operations |
| `PORT_JIT_OPT=2` | Compact direct and indirect plain host calls |
| `PORT_JIT_OPT=4` | NEON permutations and indexed vector memory operands |
| `PORT_JIT_OPT=8` | Compact addressing for the indirect branch cache |
| `PORT_INTERP_ARM64=1` | Static assembly for eligible FastOp prefixes, independent of the compiled cache |
| `PORT_INTERP_LOOPS=1` | [Specialize interpreter loops and straight-line prefixes](INTERPRETER_LOOPS.md) without emitting code |

Add the backend bits to combine them. Both live JIT and AOT use the selected backend.
For the first game comparison, use `13` to include atomics, SIMD and the indirect cache.
The host-call experiment showed no reliable time saving. Use `15` to exercise all four bits.
The builder always reuses emission buffers and limits queued work. The correction for
VEX lane stores also applies with all experiments off.

From the repository root on an Apple Silicon Mac with Zig and Rosetta installed, run the
following checks without game assets. The test script creates a separate directory under
`out/translator-check/` each time. Omit `--oracle` to skip the Rosetta comparison.

```sh
cargo build --locked --release --target aarch64-apple-darwin \
  -p port-loader --bin port-runner -p x86-runtime --bin x86-verify
python3 -B tools/perf/verify_translator.py --oracle
```

For your own game, choose a private cache directory and a legally owned executable.
Use the normal manifest and game directory instead of `--pe` when the game requires them.

```sh
export PORT_AOT=1 PORT_AOT_OPT=1 PORT_JIT_OPT=13 PORT_INTERP_ARM64=0 PORT_INTERP_LOOPS=0
export PORT_AOT_DIR="$PWD/out/experimental-aot"
runner="${CARGO_TARGET_DIR:-target}/aarch64-apple-darwin/release/port-runner"
"$runner" --pe /path/to/Game.exe --prewarm-aot
PORT_AOT_VERIFY=1 PORT_AOT_STRICT=report "$runner" --pe /path/to/Game.exe
```

Full verification and reporting add overhead. Collect performance measurements in separate
runs with the same code-generation settings. Use a different cache directory for the control
and set `PORT_AOT_OPT`, `PORT_JIT_OPT` and both interpreter settings to zero. Measure the two interpreter settings
independently on workloads with substantial interpreter use.

## Train the Blood disk cache on missed entry points

On macOS, use a writable, private disk cache with the same runner, guest images and
code-generation options for every step. Replace `--pe "$exe"` with your usual manifest,
game directory and virtual drive arguments when needed. Prewarm DLLs that are loaded
dynamically as separate inputs when they are absent from the initial module list.

```sh
runner=out/port-runner
export PORT_AOT_DIR="$PWD/out/aot-training"
"$runner" --pe "$exe" --prewarm-aot
PORT_AOT=2 PORT_AOT_STRICT=report "$runner" --pe "$exe" --aot-only --report-json training.json
# Exit normally to flush pending hits. Repeat the prewarm with the new entry points.
"$runner" --pe "$exe" --prewarm-aot
PORT_AOT=1 PORT_AOT_STRICT=report "$runner" --pe "$exe" --aot-only --report-json replay.json
```

The background tracker collects block lookup misses from loaded disk modules by
image hash and module-relative RVA. The per-thread site collector and pending
profile are bounded. Background ticks and clean shutdown merge the counts into
`profile/*.tsv`. The next prewarm reads these entry points, including sites beyond
the boot report’s top 16. A bailout or trap needs a different fix because that
block already had native code. Read-only sessions and ordinary cache loads do
not write these training samples.

Check the execution mode, loaded blocks, AOT misses, runtime compilation count,
runtime JIT instructions and interpreter fallback instructions in each report.
Use `--aot-only` to exclude runtime JIT. Interpreter fallback is still possible.
Use strict failure mode for a zero-fallback gate. A rounded coverage percentage
alone cannot prove that every guest instruction ran from the cache.

## Build a signed macOS runner and train it on missed entries

The [private runner builder](../tools/perf/build_static_runner.py) emits ARM64 object
files and links their code into the macOS executable. The resulting runner contains
translated code from the supplied images. Keep it, the objects, caches and logs
private. Choose a build directory outside the guest install.

```sh
python3 -B tools/perf/build_static_runner.py /path/to/Game.exe --threads 8
```

The builder prints the exact launch command, including a private `PORT_AOT_DIR`.
Use it for an ordinary run that exercises the code you care about. Static misses
can execute in the interpreter and produce module-relative entry points in
`training-cache/callbacks`. Strict reporting can single-step through misses,
so collect the training run separately from the audit. To build again, pass
the training cache from the printed command. Repeat `--replay-from` to combine
multiple runs of the same images.

```sh
python3 -B tools/perf/build_static_runner.py /path/to/Game.exe --threads 8 \
  --replay-from /path/to/training-cache
python3 -B tools/perf/verify_static_replay.py --rounds 6
python3 -B tools/perf/verify_static_routes.py
```

The builder checks the typed callback manifests, enables `PORT_AOT_REPLAY_REPORT=1`
and compares each requested entry with the entries actually emitted. A malformed
or stale manifest, a missing module or a missing entry stops the build before linking.
This checks coverage of the supplied roots. A different run can still reach new code.
Check the runtime instruction counters for that run. The
[replay test](../tools/perf/verify_static_replay.py) exercises a computed jump and
rejects a changed executable. The [route test](../tools/perf/verify_static_routes.py)
changes a guest call target and separately installs an unrelated hook.

For large linked images, `--exe-base 0x8140000000` requests a specific guest address
and packs eligible dependencies above it. The underlying loader option is
`--static-exe-base` with `--emit-static-o` and `--static-platform macos`.
The address must be 64 KiB aligned, at least 4 GiB and below 128 TiB. Moving an
image requires dynamic-base and large-address-aware flags and a nonempty set of
supported DIR64 fixups. The loader reserves the recorded ranges before mapping.
An unavailable address cannot silently substitute a different base for linked code.
The macOS tests exercise signed code placement and replay. Physical iOS execution
needs its own verification.

## Implementation plan and current scope

1. **Optimize across blocks.** [Region construction](../crates/x86-runtime/src/emu/jit/region.rs)
   follows direct forward jumps within one readable, executable, non-writable,
   non-discardable PE section. Overlapping sections, unsafe reads, runtime-modified code,
   host targets and per-block budget checks disqualify a join. A region has at most four
   blocks, 32 instruction slots and 12 cloned successor slots. The cost check keeps most
   backedges shared. A short conditional tail may close a simplified loop at its header.

   The pass tracks [known bits and register copies](../crates/x86-runtime/src/emu/jit/region/facts.rs)
   through 32- and 64-bit operations, including extension, address arithmetic, constant
   shifts and byte swaps. Low-byte and word comparisons can use those facts. For
   addition, lower and upper bounds on the operands bound each carry. A forward
   conditional can become a direct jump when every permitted value selects the same
   edge. The pass checks CMP, TEST, arithmetic, logical operations and immediate
   shifts. For example, incrementing a zero-extended byte in a 32-bit register
   cannot yield zero. INC and DEC preserve carry, so a carry-only condition may
   use an earlier comparison. A condition that also reads the new zero flag
   needs a single producer that supplies both. The optimizer declines to infer
   overflow after a shift of more than one bit. An arithmetic result can still
   be live when its flags are dead. Each join repeats the analysis in the new
   entry context. Short dynamic comparison tails, including a load or copy that
   feeds the comparison, can share register state and keep both exits.

   Either block can contain guarded MOV loads and stores or integer arithmetic with
   a memory source. A memory comparison may join as the only operation before its
   dynamic branch. Each access stays at its guest instruction. A successful read
   gets a fresh value even after a store to the same address. Known register bits
   can survive the access. No earlier definition visible to a guard can disappear.
   Range checks and stack aliases restart at original block boundaries. The emitter
   retains flags and ABI argument widths published at those boundaries, including
   when the successful path later overwrites them. A side exit resumes at the failed
   operation and refunds only the unexecuted part of the original instruction charge.
   The optimizer accounts for stores made before a conditional transfer, including
   parity stored by a comparison and the carry saved before INC or DEC. It postpones
   eliminating these stores until the last possible guard is known. Calls, partial
   writes, carry consumers and stack-pointer writes fence simplification. A fixed
   64-bit stack adjustment can stay inside a region at its original instruction.
   Interior jumps keep their guest IP and instruction count. Every original eligible
   entry is compiled separately.
   Hook changes invalidate dependent regions and revalidation can restore them. Full
   and light budget modes preserve the charge and resume point of the original blocks.

   In light-budget mode, two forward conditional branches can share one
   decision. The first comparison sets ARM flags. A conditional compare
   (`CCMP`) runs the second comparison on fallthrough, or selects the flags
   that send the final branch to the first exit. The exit must already be
   one of the second branch's two destinations. The second comparison
   must be register-only, both flag results must be dead after their
   branches, and pending register widths must agree. Parity tests and
   full-budget execution keep the original blocks. Direct entry into
   the second comparison still uses its own code.

   [Layout](../crates/x86-runtime/src/emu/aot/layout.rs) also helps blocks with memory
   operands. It keeps natural fallthroughs and orders eligible hot paths into chains in
   chunks of up to 12 KiB. Cold paths stay in guest order. The linker decides whether a
   live, adjacent direct branch can become a NOP. The original fallback remains available
   for invalidation. PC maps and reverse lookup follow the physical placement.

2. **Shorten locked operations.** [Atomic lowering](../crates/x86-runtime/src/emu/jit/more.rs)
   can use a pinned LSE operand directly and select the accumulator after `CMPXCHG` without
   a branch when the width and live state permit it. The runtime retains the memory-ordering
   barriers, alignment and range guards, and the cross-granule fallback. See the
   [Intel instruction reference](https://www.intel.com/content/www/us/en/developer/articles/technical/intel-sdm.html)
   and [Arm memory ordering rules](https://developer.arm.com/community/arm-community-blogs/b/architectures-and-processors-blog/posts/memory-access-ordering-part-3---memory-access-ordering-in-the-arm-architecture).

3. **Reduce host-call traffic.** [Direct calls](../crates/x86-runtime/src/emu/jit/translate.rs)
   and [shared indirect stubs](../crates/x86-runtime/src/emu/jit/stubs.rs) use paired stack
   operations. Eligible integer leaves can borrow the callee-saved register holding guest
   RAX, which the return value replaces. Guarded calls retain the original value for bailout.
   The first pinned-vector spill can run out of line. The static packager reproduces the stub
   layout recorded in the AOT key. See [AAPCS64](https://github.com/ARM-software/abi-aa/blob/main/aapcs64/aapcs64.rst).

4. **Improve SIMD lowering.** [NEON code generation](../crates/x86-runtime/src/emu/jit/xmm.rs)
   selects lane moves, permutations and table lookups, handles source and destination aliases
   and processes each 128-bit half of AVX2 independently. The indexed memory path preserves
   ordering and range checks. A separate regression fix uses the correct operand discriminator
   for VEX lane operations. A memory extract must preserve the full source register. A register
   extract clears the upper destination bits.

5. **Shorten indirect branches.** [The per-thread cache](../crates/x86-runtime/src/emu/jit/cache.rs)
   uses a 64 KiB-aligned allocation so an entry offset can be inserted in one instruction.
   The two ways, invalid tags, split accounting, generation checks and miss handlers remain.

6. **Reduce build cost.** [Each worker](../crates/x86-runtime/src/emu/aot/builder.rs) reuses its
   256 KiB emission buffer. A worker can have two batches queued and one under construction.
   The assembler consumes them in input order. Tests compare one, two, four and eight workers,
   including empty batches, unsupported blocks, PC maps and early termination at the code limit.

7. **Accelerate the fallback interpreter.** [The static ARM64 kernel](../crates/x86-runtime/src/emu/fast/arm64.rs)
   has 24 fixed handlers for 32- and 64-bit register and immediate forms of `MOV`, `ADD`,
   `SUB`, `AND`, `OR` and `XOR`. It requires at least three eligible operations and leaves a
   real operation for Rust. Flag writes must be overwritten before observation. Memory operations,
   RSP writes, carry dependencies, a tight budget or a stale cache stamp prevent unsafe execution.
   No executable allocation is required. Diagnostic modes that require individual instruction
   accounting bypass the burst path. The newer `PORT_INTERP_LOOPS` path can specialize
   complete loops and short control-flow regions. If both options are enabled, it gets
   the first chance to handle a block. The original 24 handlers remain a fallback.

### Counted loops in translated code

A trip means one execution of the x86 loop body. A single native sequence can
implement many trips. For example, a loop that adds the same packed integer
each time can multiply the addend by the trip count, with wraparound in each
lane. Dividing the elapsed time by that count gives **amortized time per trip**.
Use a different measurement for the latency of an isolated instruction.

- [Register reductions](../crates/x86-runtime/src/emu/jit/translate/recurrence.rs)
  check the remaining trips and instruction budget. For selected integer
  and packed operations, optimized AOT can emit a 512-trip update and a
  shorter alternative. The shared dynamic path uses a compact 256-trip
  update for these patterns. A final ordinary iteration publishes live
  state. A 64-bit read of a 32-bit countdown may need an ordinary first
  iteration too, since high bits can survive until the first decrement.
- [Packed floating-point chains](../crates/x86-runtime/src/emu/jit/translate/packed_fp.rs)
  require an invariant input for each independent destination. The fast
  path checks that successive rounded results stay evenly spaced, with
  the same sign and exponent. It verifies both halves of every YMM
  destination before updating any of them. A failed check preserves
  the inputs for ordered arithmetic.
- [Repeated atomic operations](../crates/x86-runtime/src/emu/jit/translate/atomics.rs)
  keep an ordered memory update for each successful operation. The
  optimizations for additions and exchanges require a checked address in
  a private read/write data section. Its range participates in the image
  identity. The [ordering tests](../crates/x86-runtime/tests/litmus/README.md)
  cover failed comparisons, interference and the visibility of stores.

To check register results separately from timing on an Apple Silicon Mac
with Rosetta, run the [differential verifier](../tools/perf/verify_register_loops.py).

```sh
python3 -B tools/perf/verify_register_loops.py --out-root out/register-verification --seed 712545 --trials 512
```

## Verification and promotion

[The verifier](../crates/x86-runtime/src/emu/verify.rs) follows the original x86 branches
with the generic interpreter, carrying the predecessor's memory into each successor.
Native execution starts from the same initial snapshot. The JSON field `aot_region_trials`
counts unlinked comparisons that crossed an interior edge. For a shared exit,
`aot_conditional_taken` counts early exits and `aot_conditional_fallthrough`
counts executions of the second comparison. The latter also count as region trials.
The verifier supplies its private mapping's validated text ranges to its own decode
caches so that successor analysis can see the same code as the loader.
A separate linked pass exercises
patched branches and fallthrough. A reference access outside the sandbox skips that
input and increments `aot_region_skipped_mem` or `linked_region_skipped_mem`.
A divergent edge, malformed region or empty verification still fails. Address mappings
can change inputs and eligibility slightly between processes.

[The generated programs](../tools/perf/translator_fixtures.py) check a joined loop, a layout-only
memory loop, both outcomes of a locked compare-and-exchange, unaligned AVX2 memory and a million
indirect guest calls. A fourth guest combines a carry proof, an unaligned store and reload,
and a memory test with equally frequent taken and untaken exits. A range-check
loop takes both early and late exits and verifies the sum of accepted values.
[The replay check](../tools/perf/verify_translator.py) prewarms these guests
with PC maps and runs fresh strict-fail and report processes. It requires the expected result,
full block verification and zero runtime compilations. Full accounting checks exact
guest instruction counts. The range check also runs with light accounting,
which charges only its backedge blocks. Switching
off region optimization or flipping any one backend bit must miss the cache and exit 87.
Changing only interpreter settings must keep the same cache usable. A separate guest
checks 32-bit wrap and zero extension under all four interpreter combinations with JIT
and AOT disabled.

Before changing defaults, compare matching game scenes on the same machine with the same
cache state and settings. Record frame times, CPU profiles, hitches, growth in native code,
fallback counts and any correctness differences. A physical iOS run is still needed to
quantify the interpreter kernel on device.

## Earlier measurements

### Execution on an M3 Ultra

Run [the paired benchmarks](../tools/perf/bench_translator.py) on an Apple Silicon Mac.
The script builds the release tests, starts three test processes and saves each pair
and the summary in a fresh directory under `out/translator-bench/`.

```sh
python3 -B tools/perf/bench_translator.py
```

These measurements used an Apple M3 Ultra on macOS 27.3. Each row compares the
medians of 30 alternating pairs. One measurement covers a **whole loop iteration**
including loop control. AOT loops ran ten million iterations per sample. Backend
and interpreter loops ran two million. The backend tests ran under the live JIT
with TSO enabled. The interpreter tests disabled translation. The timings exclude
compilation and warm-up. The two AOT loops measure different workloads and their
savings cannot be added.

| Workload | Control ns | Optimized ns | Time saved | Faster pairs |
| --- | ---: | ---: | ---: | ---: |
| Joined three-block loop | 0.8315 | 0.5540 | +33.37% | 30/30 |
| Layout only, with a memory read | 0.8320 | 0.5550 | +33.29% | 30/30 |
| Locked 64-bit compare-and-exchange | 9.8218 | 7.6419 | +22.19% | 30/30 |
| Locked 32-bit compare-and-exchange | 9.6978 | 7.6292 | +21.33% | 30/30 |
| Locked 32-bit exchange-and-add | 1.9432 | 1.9430 | +0.01% | 15/30 |
| Direct plain host call | 2.2172 | 2.2231 | -0.27% | 14/30 |
| Indirect plain host call | 2.7716 | 2.7748 | -0.11% | 16/30 |
| Register SIMD shuffles | 2.8086 | 1.9582 | +30.28% | 30/30 |
| Unaligned indexed SIMD loop | 1.8129 | 1.8088 | +0.22% | 13/30 |
| Indirect guest call | 1.3993 | 1.2607 | +9.90% | 30/30 |
| Interpreter register loop | 38.8750 | 23.4474 | +39.69% | 30/30 |
| Interpreter memory control | 15.3821 | 15.3845 | -0.02% | 14/30 |

The host-call, exchange-and-add and indexed-memory measurements show no consistent
time improvement. The register loop ran 17,975,844 guest operations per timed run in
the ARM64 interpreter kernel. The memory control ran zero there. These measurements
do not predict frame rates or performance on an iPhone.

### AOT build time and code size

Reusing the worker buffer reduced the median cost of compiling the same four-instruction
block from 3,114 to 1,863 ns across 18 alternating pairs. Each sample translated it
20,000 times with the same decoder, stubs and allocator.

The generated 48,005-block program stresses code duplication with 12,000 nearly
identical functions. Across three fresh caches per configuration, the median
single-worker build stage took 0.18 s at `fa4c399d4`, 0.11 s with the new defaults,
and 0.13 s with all compiler options enabled. Runner startup dominated the roughly
six-second wall time in every configuration. Enabling all options increased native
code from 3,024,832 to 3,983,456 bytes (**31.7%**). Every independently callable
entry still needs a translation. Keep this workload as a code-growth regression check.

For each game directory, six prewarms used all six orderings of the original runner,
new defaults and all compiler options (`PORT_AOT_OPT=1 PORT_JIT_OPT=15`). Each run
used eight workers and a fresh private cache. The table shows medians. Wall time
includes startup. CPU seconds sum user and system time over all threads. Code size
counts generated ARM64 bytes. Peak memory is the process footprint reported by
`/usr/bin/time -lp`. Other work ran concurrently and wall times varied substantially.

| Input and settings | Wall seconds (range) | CPU seconds | Peak GB | Code MB |
| --- | ---: | ---: | ---: | ---: |
| Alan Wake 2, original | 15.59 (15.03–39.90) | 31.71 | 5.80 | 365.36 |
| Alan Wake 2, new defaults | 14.89 (14.53–24.14) | 31.16 | 5.40 | 365.36 |
| Alan Wake 2, all | 19.59 (14.89–45.89) | 32.19 | 5.47 | 362.39 |
| Spider-Man 2, original | 21.30 (20.90–28.85) | 47.54 | 8.92 | 604.45 |
| Spider-Man 2, new defaults | 19.52 (18.74–54.56) | 42.60 | 8.26 | 604.45 |
| Spider-Man 2, all | 19.84 (18.95–29.59) | 43.56 | 8.44 | 597.87 |

Every variant produced 3,619,781 blocks in 31 Alan Wake 2 modules and 6,087,107
blocks in 19 Spider-Man 2 modules. All options reduced total native code by 0.81%
and 1.09% respectively versus the new defaults. The extra passes cost some CPU time
versus the new defaults on both inputs. The spread in wall time warrants a quiet
machine before making startup claims.

The table below covers **only the main executables** with all compiler options.
The last column counts added opportunities for adjacent fallthrough. The runtime
still has to validate and patch each live link.

| Executable | Regions | Joined edges | Folded constants | Removed operations | Resolved branches | Added adjacent targets |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Alan Wake 2 | 960 | 960 | 25,727 | 1,402 | 1,384 | 92,413 |
| Spider-Man 2 | 3,658 | 3,663 | 95,344 | 13,223 | 6,858 | 136,448 |

A saved 400-frame Spider-Man 2 profile supplied 64 sampled sites in 39 distinct
guest blocks. The control image hash, base and size matched that profile. The same
input with all options shortened 19 blocks, left 20 the same length and lengthened
none. Their hot sections contained 1,070 ARM64 instructions in total, down from
1,111. Mask 13 gave 1,078. All three versions contained the same guest counts at
these entries. These are static sizes at previously sampled locations. The profile
predates this compiler.

### Correctness checks

The offline verifier used three trials per eligible block, no block cap,
`PORT_JIT_FAST_NAN=0`, and the generic interpreter as the reference. The table
uses `PORT_AOT_OPT=1 PORT_JIT_OPT=15` and the normal Rust fallback. Region trials
are included in the trial count. Linked traces are measured separately.

To check one locally owned executable or DLL after the release build, run

```sh
verifier="${CARGO_TARGET_DIR:-target}/aarch64-apple-darwin/release/x86-verify"
PORT_AOT_OPT=1 PORT_JIT_OPT=15 PORT_INTERP_ARM64=0 PORT_JIT_FAST_NAN=0 \
  "$verifier" /path/to/Game.exe --max-blocks 0 --trials 3 --threads 8 --json
```

| Input | Eligible blocks tested | Trials | Region trials | Linked traces |
| --- | ---: | ---: | ---: | ---: |
| Alan Wake 2 executable | 1,455,238 | 4,359,977 | 2,889 | 351,712 |
| Spider-Man 2 executable | 3,647,067 | 10,937,768 | 10,977 | 989,350 |
| 48 distinct DLLs | 2,926,580 | 8,762,368 | 4,650 | 792,198 |
| **Total** | **8,028,885** | **24,060,113** | **18,516** | **2,133,260** |

All four comparisons reported zero mismatches and zero NaN payload differences.
The two executables with the optional compiler paths disabled also passed 15,296,056
trials and 1,340,652 linked traces. This is offline coverage of eligible blocks.
Unsupported or unsafe trial inputs do not count as passes.

The generated replay test used four compiler settings, written as
`(PORT_AOT_OPT, PORT_JIT_OPT)` — `(0, 0)`, `(1, 0)`, `(1, 13)` and `(1, 15)`.
The layout, region and backend programs executed 40,000,009, 90,000,006 and
5,000,046 guest instructions respectively using AOT only. All ten deliberately
mismatched cache checks exited 87. Rosetta independently checked 5,376 SIMD trials
covering all 256 selectors for seven instruction forms and three input states.
The A64 emitter check covered 557 cases and 1,190 emitted words with Clang and
the Arm encoding catalog.

The release runtime suite passed with each backend mask from 0 through 15 while
region optimization and the ARM64 interpreter were enabled. Each run had 459
passing tests and seven ignored diagnostics. Tests that explicitly set their
own options retain those settings. The 22 Windows OS guest tests passed in both
live-JIT and prewarmed execution with all options enabled. They cover host calls,
callbacks, exceptions, threads, memory protection and other runtime interfaces.

```sh
PORT_AOT_OPT=1 PORT_JIT_OPT=15 PORT_INTERP_ARM64=1 PORT_AOT_VERIFY=1 PORT_AOT_PCMAP=1 \
  cargo test --release --locked -p port-loader --target aarch64-apple-darwin \
  --test os_guest_corpus -- --test-threads=1
```

The iOS library cross-build checks that the static kernel assembles for that
target. Runtime measurements here come from macOS. Matching gameplay captures,
device execution and memory-pressure tests remain open before promotion.
