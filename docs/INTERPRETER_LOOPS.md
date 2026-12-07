# Running x86-64 loops without a JIT

On Apple Silicon, the interpreter can recognize a loop once and run several iterations
in code already linked into the application. This avoids dispatching every x86 instruction.
Rust checks the decoded operations and selects a fixed implementation. AArch64 assembly
handles a few high-frequency operations such as register dispatch, ordered loads and
packed stores. The interpreter creates no executable mappings for this work.

## Try it

Build the production runner and verifier from the repository root. Use a fresh process
for each configuration. These settings are off by default.

```sh
cargo build --locked --release --target aarch64-apple-darwin \
  -p port-loader --bin port-runner -p x86-runtime --bin x86-verify
bin="${CARGO_TARGET_DIR:-target}/aarch64-apple-darwin/release"
AW2_JIT=0 PORT_AOT=0 PORT_INTERP_LOOPS=1 PORT_INTERP_LOOP_STATS=1 \
  "$bin/port-runner" --pe /path/to/owned.exe
```

| Variable | Effect |
| --- | --- |
| `PORT_INTERP_LOOPS=1` | Enable loop, multi-block, scalar and vector handlers on the ARM64 interpreter. |
| `PORT_INTERP_LOOP_STATS=1` | Log guest instruction counts and cache replacements on process exit. Leave off for timing. |
| `PORT_INTERP_ARM64=1` | Enable the older 24 register-only handlers for prefixes the new optimizer does not claim. |

The switches are independent of the [JIT and AOT code generator](OPTIMIZING_AOT.md).
Leave translation enabled for ordinary JIT or cached operation. Only blocks that stay
in the interpreter qualify. Disable both translation tiers to isolate the experiment.
For the interpreter control, also set both interpreter optimization switches to zero.

In the log, `loop-profile region_guest_ops` counts instructions executed by the
interpreter. JIT and AOT instructions have separate counters. Each `loop-kernel`
entry counts only work done by that handler.
For example, the dispatcher still charges the last branch of a single-block loop.
Instructions in the counters include work saved by algebraic simplification. They are
guest counts, so they cannot measure the fraction of wall time saved.

## How a block qualifies

1. [The dispatcher](../crates/x86-runtime/src/emu/interp.rs) checks that this is a
   stable decoded block with no hook, host call or special route at its entry. The
   normal observer and budget rules still apply. Precise faults, per-instruction
   verification, strict AOT reporting, software FP flushing and single stepping can
   prevent a burst.
2. [The plan table](../crates/x86-runtime/src/emu/fast/loops.rs) records a recipe
   for the decoded operations. Each recipe specifies the supported widths, register
   dependencies, memory access order, loop exit and live state. Its identity includes
   the owning decode offset. Changing modes or invalidating a block prevents reuse
   through the previous stamp. Each thread has a 256 KiB slot budget and a separate
   256 KiB variable-data budget. A clock eviction pass gives recently executed plans
   a second chance. These bounds exclude the existing decode arena and a lazy shared
   table of two bytes per arena instruction for scalar handlers.
3. [Multi-block execution](../crates/x86-runtime/src/emu/fast/loops/region.rs)
   requires a current stamp for every participating block. Supported shapes include
   a conditional update with a common successor, predicated field access, row scans,
   conditional byte expansion and a small guest leaf called directly or through a
   register. The leaf path writes
   and reads the actual guest return slot. A changed return address returns control
   to the dispatcher. [Split loops](../crates/x86-runtime/src/emu/fast/loops/region/split.rs)
   can cross the 32-instruction decoder limit. Only families with checked bounds for
   the longer body can span two or three blocks, up to 96 instructions. A separate
   [bit-stream pass](../crates/x86-runtime/src/emu/fast/loops/region/streams.rs)
   handles up to six blocks and 192 instructions. Its four sites share the slot budget.
   The pass folds constant shifts into their consumers and assigns a new value to
   every load, including a reload after a store to the same address.
4. Each plan checks its dynamic assumptions and remaining instruction budget. The
   dispatcher caps a burst at 8,192 guest instructions. A short budget can execute
   complete trips and then resume at any remaining instruction. Even when FastOp
   fuses a compare and branch, a cut between them records the compare's flags and
   resumes at the branch. Zero completed trips
   must leave the whole machine unchanged. A scan stops at its first match. A
   conditional load runs only on the selected path. The final registers, flags, ABI
   widths, instruction pointer and vector upper halves must match ordinary execution.

The families cover integer reductions, hashes, indexed tables, linked structures,
copies, fills, field operations, register recurrences, packed arithmetic and selected
floating-point reductions and maps. For example, the
[byte expansion pass](../crates/x86-runtime/src/emu/fast/loops/region/expand.rs)
proves that the selected arm only widens, shifts, permutes and sets bits in the
loaded data. Each output byte must be a constant or a single input byte ORed with a
constant. A NEON table lookup implements the permutation. Each row executes its
original scalar loads and vector stores in order, so a store may affect the next row.
The pass reconstructs live registers from the last row's actual reads.
Other handlers recognize a bounded counter table, a scan of packed fields,
and multiply-add loops with a final clamp or a horizontal reduction. Floating-point
handlers check the runtime mode and retain the original order of operations.
A call to an external library still executes its guest code.

The [ordered table pass](../crates/x86-runtime/src/emu/fast/loops/bit_tables.rs)
assigns a new value to each load, even a reload of a word just written. With
four or five interleaved streams, it can schedule a complete round of
[four byte-indexed lookups](../crates/x86-runtime/src/emu/fast/loops/bit_tables/slices.rs)
per word. It checks the area each masked index can reach before entry. It still
checks a pointer fetched during a trip immediately before use. If that check
fails, saved values reconstruct the completed prefix so no read or store has to
run twice. Different memory patterns use the general ordered pass.

If a whole loop does not qualify, a [scalar prefix](../crates/x86-runtime/src/emu/fast/loops/scalar.rs)
can run four or more operations through 128 fixed dispatch rows. A prefix that reaches
a branch, call or return may be as short as one operation. Each two-byte token chooses
a row and operands. It contains no function pointer. Each prefix also owns
a final token. A row can load it while advancing the instruction pointer.
[Branch chaining](../crates/x86-runtime/src/emu/fast/loops/scalar/chain.rs)
checks the target, its routing epoch, decode slot and remaining budget before continuing.
The handler carries pending flag operands across branches and materializes the flags
when needed. Bit tests update carry alone. Bit scans and multiplication can override
individual flags while retaining earlier values for the others. Unsigned division
declines a zero divisor, an overflowing quotient or an unsupported high half before
writing either result. The handler rereads an IP-relative operand on each visit.
Some [sequences share a dispatch](../crates/x86-runtime/src/emu/fast/loops/scalar/lookups.rs),
including relative jump-table lookups, bit-field extraction, shifted trailing-zero
counts and a bit-buffer refill that updates a cursor in guest memory. Adjacent
byte reads check both addresses before the first read and still execute as two
ordered byte loads. A refill can save the previous cursor in another register.
A failed guard reports the completed operations so the interpreter can
resume at the first unexecuted instruction. A return uses the actual stack value,
even when the callee changed it. A
[vector prefix](../crates/x86-runtime/src/emu/fast/loops/packed/prefix.rs)
can run three or more eligible register operations. This includes horizontal reductions
and upper-lane extraction. Two adjacent reduction trees can share one dispatch
while retaining intermediate register writes in guest order. A [frame handler](../crates/x86-runtime/src/emu/fast/loops/frame.rs)
also handles mixed stack, scalar and SIMD instructions around a warm loop.
It can prepare a broadcast and enter an independently cached loop head directly.
The setup still observes the current stack, guards the actual read and checks
the destination, routing epoch and remaining budget before taking that path.

Guest data can be unaligned. The handlers retain x86 ordering and use the existing
memory helpers or ordered AArch64 loads and stores. The optional unaligned acquire
load requires a supporting CPU and an access contained in one aligned 16-byte
granule. Other unaligned reads use a width-matched load and acquire ordering.
Misaligned scalar MOV stores issue a release fence and store exactly the guest width.
See [Arm's alignment rules](https://support.arm.com/documentation/ddi0487/md/-Part-B-The-AArch64-Application-Level-Architecture/-Chapter-B2-The-AArch64-Application-Level-Memory-Model/-B2-8-Alignment-support/-B2-8-2-Alignment-of-data-accesses).

## Verify the result

The first commands use generated programs. The Windows OS corpus compiles its own
self-checking PE guests with Zig and optionally adds a third interpreter process to
the usual live JIT and warmed AOT runs. The replay test checks all four combinations
of the interpreter switches and verifies that changing either one preserves AOT hits.

```sh
cargo test --locked --release -p x86-runtime --lib --target aarch64-apple-darwin \
  -- fast::loops interp::loop_tests --test-threads=1
python3 -B tools/perf/test_loop_benchmarks.py
python3 -B tools/perf/verify_translator.py --oracle
PORT_TEST_INTERP_LOOPS=1 PORT_AOT_OPT=1 PORT_JIT_OPT=13 \
  cargo test --locked --release -p port-loader --target aarch64-apple-darwin \
  --test os_guest_corpus -- --test-threads=1 --nocapture
```

Use your own local PE file for the following checks. The first runs self-loop
plans directly against the generic interpreter. The second checks prefixes and
partial execution followed by fallback. The verifier prepares bounded data,
checks every reference access and compares guest registers, flags, vector state,
instruction pointer and sandbox memory. Four trials give loop limits of 1, 7, 17
and 33 trips. Check the executed count and the skipped counts separately. A module
with no runnable plan cannot establish parity.

```sh
pe=/path/to/owned.dll
"$bin/x86-verify" "$pe" --interp-loops-only --trials 4 --threads 4 --json
PORT_INTERP_BENCH_PE="$pe" PORT_INTERP_LOOPS=1 PORT_AOT=0 AW2_JIT=0 \
  cargo test --locked --release -p x86-runtime --lib --target aarch64-apple-darwin \
  -- --ignored --exact emu::verify::loops::prefixes::verify_pe_prefixes --nocapture --test-threads=1
```

[The batch verifier](../tools/perf/verify_pe_loops.py) runs both checks on each distinct
input. With `--links` it also follows direct edges through two real decoded blocks.
It checks the guest and verifier hashes, requires the configured trial counts to
balance and separates modules with no executable loops. Prefix and link checks use
four trials per candidate. To reuse the same build across input groups, pass
`--test-binary` and `--verifier` with their respective `--test-sha256` and
`--verifier-sha256` values. Link reports separate transfers inside the ARM64 table,
transfers via Rust, partial prefixes, refused successors and unsafe inputs. More loop
trials vary the data and initial registers while cycling through the same four trip limits.

```sh
python3 -B tools/perf/verify_pe_loops.py --trials 32 --jobs 4 --links \
  /path/to/owned.exe /path/to/another.dll
```

## Measure steady-state execution

[The production benchmark](../tools/perf/bench_nojit.py) builds Windows x86-64 guests
with Zig. With `--oracle`, a separate x86-64 build under Rosetta checks every result.
Guest timing uses QueryPerformanceCounter. It includes outer loop overhead and excludes
startup, compilation, warm-up and output formatting. Use a fresh directory for each
comparison so the glob below selects one run per suite.

```sh
root=$(mktemp -d "${TMPDIR:-/tmp}/nojit.XXXXXXXX")
for suite in assembly compiled scalar compact avx2 mixed general float; do
  python3 -B tools/perf/bench_nojit.py --suite "$suite" --oracle \
    --out-root "$root/$suite" || exit 1
done
python3 -B tools/perf/summarize_nojit.py "$root"/*/run-*
```

The generated suites include 16 assembly cases, 12 C functions in four compiler
configurations, 10 mixed cases, 8 general integer cases and 9 floating-point cases.
These are 91 case and configuration pairs. They were used during development.
Each sample covers 1,048,576 inner iterations with 1,024 elements per call, except
the fixed 16-byte short scan. Use `--elements` to check setup costs and larger inputs.

Each rotation launches five fresh processes in a different order. The modes are
FastOp, the older ARM64 prefix alone, the new optimizer alone, hot JIT, and prewarmed
AOT. The compiled modes use `PORT_AOT_OPT=1 PORT_JIT_OPT=13`, full budgets, TSO and
strict NaN handling. A separate audit requires equal guest steps across all five,
exclusive JIT or AOT instruction counts for the two compiled modes, verified cache
blocks and zero runtime compilations for AOT. Timing runs check the guest results
and cache registration again. Each case gets equal weight. For each rotation, the
summary uses the geometric mean of ratios of within-process medians. The final ratio
is the median across rotations. Counts use the per-case median across all samples.

To measure unmodified library sources, provide a local zlib source tree, a
Zstandard `lib` directory or a SQLite amalgamation containing `sqlite3.c` and
`sqlite3.h`. Zstandard also requires the `zstd` CLI. The SQLite test uses an
in-memory database with the MEMSYS5 allocator. It times scans, joins and grouping.
The generated fixtures check results against independent controls and the x86-64 builds.
Keep these library calls separate from the loop suites.

```sh
for bytes in 4096 16384; do
  python3 -B tools/perf/bench_nojit.py --suite zlib --oracle --elements "$bytes" \
    --zlib-source /path/to/zlib
  python3 -B tools/perf/bench_nojit.py --suite zstd --oracle --elements "$bytes" \
    --zstd-lib /path/to/zstd/lib
done
python3 -B tools/perf/bench_nojit.py --suite sqlite --oracle --elements 4096 \
  --sqlite-source /path/to/sqlite-amalgamation
```

To repeat all five modes on the same Windows program, use a completed run.
The new run checks and copies the guest and its saved controls, then prewarms
a separate cache and repeats the execution audits. It must match the original
guest instruction count. The report identifies the previous runner. Generating
a fresh x86 control still requires a new build with `--oracle`.

```sh
python3 -B tools/perf/bench_nojit.py --replay /path/to/previous/run-xyz \
  --runner /path/to/new/port-runner --runs 5
```

To compare interpreter changes, keep both release runners and use the same
completed `bench_nojit` directory for each pair. The [comparison tool](../tools/perf/compare_nojit.py)
checks the guest hash, the expected results and both builds’ guest instruction counts.
It alternates which runner goes first and records both runner hashes. Each case uses
the candidate process median divided by the baseline process median. Each round
weights the cases equally using a geometric mean. A ratio of 0.80 means 20% less
elapsed time. The report gives the median across rounds and, with at least six
pairs, an order-statistic interval for that median. The nominal 95% coverage
assumes independent rounds. Check the raw pairs for drift.

```sh
python3 -B tools/perf/compare_nojit.py --runs 20 \
  --baseline-runner /path/to/previous/port-runner --runner "$bin/port-runner" \
  /path/to/sqlite/run-* /path/to/zstd/run-*
```

[The PE timing tool](../tools/perf/bench_pe_loops.py) measures selected position-independent
self-loops in an optimized test process. It excludes polling, simple counter-only loops,
RIP-relative operands, segment overrides and loops longer than a single decoder block.
The tool tries up to 256 candidates and retains up to 24 runnable loops per family per
module. Each must run for 256 trips on prepared inputs, exit and match the reference
state in all four modes. Timings rotate modes and use the median of seven groups of
nine measurements. An empty or incomplete module prevents an aggregate.
For separate groups use `--test-binary` with the same release test executable
and pass its SHA-256 via `--test-sha256`. Each result records the executable hash.
Combine groups only when they use the same binary and distinct PE content.

```sh
python3 -B tools/perf/bench_pe_loops.py /path/to/owned.exe /path/to/another.dll
```

These fragment timings describe eligible loops with synthetic state. They cannot
establish how often a game executes them. Use representative live scenes and a
physical iOS device before considering changes to defaults.

## Performance checkpoint

At commit `8f7661e8b` on an M3 Ultra running macOS 27.3, the optimized interpreter
beat the FastOp interpreter on all 91 kernels. Of those, 89 finished within twice
the JIT time. The library calls below spend much more time moving between short
blocks. Each row gives a geometric mean with equal weight per case. The last two
columns divide elapsed time by warm JIT time, so lower is better.

| Workload | Cases | Speedup over FastOp | Optimized interpreter / JIT | Disk AOT / JIT |
| --- | ---: | ---: | ---: | ---: |
| Isolated kernels | 91 | 20.93× | 1.171× | 0.997× |
| zlib, 4 KiB | 3 | 9.09× | 3.403× | 1.069× |
| zlib, 16 KiB | 3 | 10.94× | 2.846× | 0.964× |
| Zstd, 4 KiB | 2 | 4.37× | 9.646× | 0.972× |
| Zstd, 16 KiB | 2 | 4.90× | 9.811× | 0.984× |
| SQLite, 4,096 rows | 3 | 2.07× | 13.730× | 0.979× |

Separately, 2,864 of 3,132 candidate loops across 37 PE modules qualified for
timing. The median interpreter time was 0.976× JIT time and the 90th percentile
was 1.454×. The selection criteria above exclude many kinds of control flow.

A later 12-round comparison of `d8665d563` with `49a06c574` rotated the same
guest workloads between builds. Interpreter time fell by 24–28% for zlib CRC,
8–9% for inflate, 1–5% for the Zstd cases and 3–4% for the SQLite queries.
These are incremental changes against the earlier interpreter. Rerun all four
modes together before updating the JIT ratios.

The next priority is reducing the cost of calls, returns and indirect branches.
An instrumented SQLite run accelerated 97% of guest instructions, yet entered
the scalar handlers almost 16 million times. Measure those transitions on fresh
workloads. Any new chain must preserve the order and number of guest memory
accesses, observable stack state, invalidation checks and exact budget exits.
