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
   table of two bytes per arena instruction for scalar handlers. A thread that
   uses scalar plans can also allocate 128 KiB on macOS or 32 KiB on iOS for
   [direct branch destinations](../crates/x86-runtime/src/emu/fast/loops/scalar/edges.rs).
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
   every load, including a reload after a store to the same address. A
   [continuation](../crates/x86-runtime/src/emu/fast/loops/region/streams/cycle.rs)
   can cross the branches that count zeros, adjust cursors and refill bit buffers.
   It checks the identity of each additional block. A shared cursor update requires
   both arms to converge. A one-sided plan exits at the original branch if the
   low word takes the other arm. When a cursor store succeeds and the next read
   fails its guard, execution resumes at that read without repeating the store.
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
The [paired scatter handler](../crates/x86-runtime/src/emu/fast/loops/scatter.rs)
loads two bytes or two 16-bit words per trip and writes two masked table entries.
The first store can change the second input. Every access retains its original
width and order, even with overlapping buffers. Variable-length table readers
reuse temporary storage for one invocation. Each pass takes a fresh register
snapshot and assigns a new value to each memory read. A call to an external
library still executes its guest code.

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
It can remember the validated destination for each arm of a direct branch.
A cache entry holds a decode offset, slot, prefix length and first selector.
It is valid only for that terminator and generation. A block fill, reset, mode
change or new plan invalidates the previous generation. A hit still checks the
live budget. Register jumps and calls resolve their target on every execution.

Common register comparisons and self-tests choose a branch directly while keeping
the original operands for a cut before the jump. A call through a register
reads its target before changing RSP. A call must validate the callee, budget
and stack slot before writing the return address, even on a cache hit.
Base-plus-displacement loads and stores skip index decoding. Mixed chains
can include ordered 16-byte moves that preserve the upper lanes. Moves that
clear those lanes continue to use the existing vector paths.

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
After each successful transfer inside the ARM64 table, it removes the ordinary
slot hints, restores the input state and runs the warmed path again. The
instruction count, exit, registers and memory must match the first execution.
The completed path also has to agree with the generic interpreter. This second
check of the same transfer does not increase the reported coverage count.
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
Keep these library calls separate from the loop suites. The library workloads
default to `-O2`. Use `--library-opt O3` or `--library-opt Os` on a fresh build
to change both the guest and its x86 control. The level is recorded with the
results. A replay takes its settings from the saved run.

```sh
for bytes in 4096 16384; do
  python3 -B tools/perf/bench_nojit.py --suite zlib --oracle --elements "$bytes" \
    --zlib-source /path/to/zlib
  python3 -B tools/perf/bench_nojit.py --suite zstd --oracle --elements "$bytes" \
    --zstd-lib /path/to/zstd/lib
done
python3 -B tools/perf/bench_nojit.py --suite sqlite --oracle --elements 4096 \
  --sqlite-source /path/to/sqlite-amalgamation

# Repeat the two alternate builds from the checkpoint below.
for opt in O3 Os; do
  python3 -B tools/perf/bench_nojit.py --suite sqlite --oracle --elements 8192 \
    --library-opt "$opt" --sqlite-source /path/to/sqlite-amalgamation
  python3 -B tools/perf/bench_nojit.py --suite zstd --oracle --elements 8192 \
    --library-opt "$opt" --zstd-lib /path/to/zstd/lib
done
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
assumes independent rounds. Check the raw pairs for drift. Repeat the command
with `--mode jit` to compare warm JIT time across the same builds. This mode
requires JIT execution of every guest instruction in both audits.

To measure the remaining gap, run `--mode gap --runs 20`. It launches the
two interpreters and their respective JITs on the same saved guest. In
each group of four rounds, every configuration occupies each position once
and each ordered pair occurs once in consecutive positions within a round.
The `comparisons` object reports candidate over baseline for both modes,
plus `baseline_over_jit` and `candidate_over_jit`. Each ratio uses the two
processes in the same round. A faster interpreter can still lose ground
relative to JIT if the JIT also speeds up. All four audits must agree with
the saved instruction count.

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

The optimized interpreter at `5680eee4b` took **13.7% less time on SQLite**
at 4,096 rows and **35.2% and 31.5% less time on Zstd** at 4 and 16 KiB
than `cf7f1a9d7`. Both release builds ran the same Windows x86-64 guests on an
Apple M3 Ultra with macOS 27.3. Zig 0.16.0 compiled SQLite 3.53.2 and Zstd 1.6.0
at `-O2`. Each input used 20 alternating pairs with five timed samples per case
in each process. The intervals assume independent rounds.

| Workload | Interpreter time saved | Nominal 95% interval | Time saved by case |
| --- | ---: | ---: | --- |
| SQLite, 1,024 rows | 13.4% | 13.1–13.9% | Scan 17.8%, join 12.1%, grouping 10.5% |
| SQLite, 4,096 rows | 13.7% | 13.4–14.0% | Scan 17.1%, join 12.6%, grouping 10.9% |
| SQLite, 16,384 rows | 13.2% | 12.6–13.5% | Scan 17.1%, join 12.0%, grouping 10.6% |
| Zstd, 1 KiB | 25.7% | 25.1–26.3% | Periodic 30.0%, 32 symbols 21.0% |
| Zstd, 4 KiB | 35.2% | 34.3–36.0% | Periodic 29.0%, 32 symbols 40.6% |
| Zstd, 8 KiB | 28.2% | 27.1–28.7% | Periodic 28.6%, 32 symbols 27.3% |
| Zstd, 16 KiB | 31.5% | 30.7–31.9% | Periodic 28.0%, 32 symbols 34.7% |
| Zstd, 64 KiB | 31.4% | 30.5–32.8% | Periodic 21.5%, 32 symbols 40.4% |

The new build took less time in all 160 paired rounds across the eight inputs.
All nine query cases and all ten decompression cases improved. Each SQLite
sample ran the prepared query 16 times at 1,024 rows, four times at 4,096
rows and once at 16,384 rows. Each Zstd sample decoded 1 MiB in frames of
the indicated size.

In the separate execution audits, specialized handlers already covered 97.0%
of SQLite instructions at 4,096 rows. The new build covered 97.7%. Zstd shifted
more work into bit-stream handlers. Their share of all guest instructions rose
from 31.6% to 49.0% at 4 KiB and from 37.5% to 60.2% at 16 KiB. These counts
describe where the guest instructions ran. The timing pairs measure the gains.

### How much slower is the interpreter than warm JIT?

The next table uses separate five-mode measurements. We ran five rotations
per build and input, with each mode first once. Each ratio is the median of
the five within-rotation geometric means. We measured the original build on
the three primary inputs. The last three columns divide elapsed time by warm
JIT time.
**1× means parity and lower is faster.**

| Workload | Cases | FastOp / new interpreter | Original interpreter / JIT | New interpreter / JIT | Disk AOT / JIT |
| --- | ---: | ---: | ---: | ---: | ---: |
| SQLite, 4,096 rows | 3 | 2.47× | 13.188× | 11.516× | 0.975× |
| Zstd, 4 KiB | 2 | 6.67× | 9.420× | 6.221× | 0.965× |
| Zstd, 16 KiB | 2 | 7.23× | 9.492× | 6.515× | 0.999× |
| zlib, 4 KiB | 3 | 10.29× | — | 2.922× | 0.997× |
| zlib, 16 KiB | 3 | 12.52× | — | 2.473× | 0.991× |
| Isolated kernels | 91 | 20.98× | — | 1.168× | 0.997× |

All five modes matched the saved x86 results and the guest instruction counts
across 21 programs and 146 cases. In total, each mode executed 6,283,677,375
guest instructions during the audits. Every disk AOT audit verified
its blocks and reported zero runtime compilations.

All 91 isolated kernels beat FastOp and finished within twice the JIT time.
The 30 additional mixed cases used three other input sizes. At 256 elements,
6 of 10 cases ran within twice JIT time. All 10 met that threshold at both
4,096 and 16,384 elements. These cases are excluded from the kernel aggregate.

As a control, a separate 20-pair comparison ran both release builds in JIT
mode. New JIT time divided by original JIT time was 0.998×, 0.994× and 0.999×
for SQLite at 4,096 rows and Zstd at 4 and 16 KiB, respectively. All three
nominal 95% intervals included 1×.

### Sensitivity to guest compiler settings

To check different code generation, we also compiled the same sources at
`-O3` and `-Os` with 8,192 rows for SQLite and 8 KiB for Zstd. Each new guest
had its own x86 control and independent expected values. We used the same
20-pair comparison and five rotations per build. These four additional guests
are separate from the primary matrix.

We built the alternate guests by changing the optimization flag in a private
copy of the fixture generator. To verify the new CLI, we rebuilt both libraries
at all three levels. Every byte outside the PE timestamp and build ID matched
the corresponding timed guest. For timing, each pair used the same saved
binary, including its metadata.

| Guest | Flags | Interpreter time saved | Nominal 95% interval | Original / JIT | New / JIT | Disk AOT / JIT |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| SQLite | `-O3` | 13.5% | 13.2–13.7% | 12.59× | 10.97× | 0.979× |
| SQLite | `-Os` | 5.3% | 5.0–5.4% | 16.96× | 16.14× | 0.959× |
| Zstd | `-O3` | 28.0% | 27.3–29.1% | 10.70× | 7.82× | 0.991× |
| Zstd | `-Os` | 50.0% | 49.5–50.1% | 33.81× | 16.93× | 0.987× |

Both size-optimized guests still took more than 16 times as long as warm
JIT. On the SQLite input, specialized handler coverage was 97.7% at `-O3`
and 84.3% at `-Os`. For Zstd the corresponding shares were 98.1% and 86.0%.
The size-optimized Zstd symbol stream used 66.3% less interpreter time than
the original build, while the periodic stream used 25.6% less.

### zlib control

These entries show the **change in elapsed time**. Positive means slower.
The first number comes from 20 pairs. The second comes from 40 additional
pairs with the other build going first in the initial round.

| Workload | Adler-32 | CRC-32 | Inflate |
| --- | ---: | ---: | ---: |
| zlib, 4 KiB | +1.4% / +2.4% | +0.04% / +0.9% | -7.8% / -8.2% |
| zlib, 16 KiB | +1.5% / +1.1% | +0.6% / +0.8% | -6.6% / -6.6% |

The Adler-32 slowdown and inflate improvement repeated at both sizes.
For CRC-32, the 4 KiB repeat was slower, with a nominal 95% interval of
0.2% to 1.8% more time. The other three CRC-32 intervals included zero. Both builds
reported identical aggregate handler counts for each zlib guest.

### Remaining costs

In a separate instrumented build at `4dfe9c9cf`, the ARM64 scalar chain accounted
for 89% of sampled host instruction pointers for SQLite at 4,096 rows and
76% and 71% for periodic Zstd at 4 and 16 KiB. For the 16 KiB symbol stream,
35% landed in projected table reads and 21% in the guarded refill. These
samples include useful work inside the handlers. The sampling binary was
excluded from timing.

Of 33,792 SQLite samples, 24.5% fell in the branch handler and 17.6% in
the common instruction sequence that advances and selects the next row.
These are shares of all samples, including the work required to validate a
transfer. Focus on common instruction pairs and redundant checks. For symbol
streams, look for temporary reads and writes that can be eliminated inside a
validated cycle. Keep the exact instruction budget, stack state, flags,
memory order and resume position on every exit.

### Verification beyond timing

A separate verifier run covered all ten library programs and the four
additional compiler builds above. With 64 trials per candidate, it executed
62,644 loop trials with no mismatches and excluded 780 for memory access.
It checked 1,042,887 scalar and vector prefixes. It also replayed 698,092
ARM64 transfers with both slot hints cleared. Warm and cold runs agreed
on the instruction charge, exit, registers and memory. Completed paths
matched generic execution. Transfer counts exclude 310,570 unsafe memory
trials and 62,784 refused paths. A branch can occur in multiple trials.

An earlier, separate timing study measured 2,864 eligible self-loops
out of 3,132 candidates from 37 PE modules. Its median interpreter time was
0.976× JIT time and its 90th percentile was 1.454×. Those prepared inputs
do not predict the frequency or cost of short blocks in a real application.
