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
| `PORT_INTERP_LOOP_STATS=1` | Log guest instruction counts, scalar transitions and cache replacements on process exit. Leave off for timing. |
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

When the scalar table runs, `loop-scalar table_entries` counts invocations
from Rust and `table_links` counts transfers handled within the table.
For example, a chain that runs four blocks in a single invocation records
one entry and three links. The links already contribute to `scalar_link`.
Keep these counters separate from the instruction total.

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
   [branch destinations](../crates/x86-runtime/src/emu/fast/loops/scalar/edges.rs).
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
can run four or more operations through 128 fixed ARM64 handlers. A prefix that
ends at a branch, call or return can be as short as one operation. Each two-byte
token selects a row and operands. A final token describes the transfer.
The tokens contain no function pointers. A jump on its own can be a successor
inside a chain, with a separate marker that the link validator checks against
the original opcode and condition.

[Branch chaining](../crates/x86-runtime/src/emu/fast/loops/scalar/chain.rs)
checks the guest address, routing epoch, decode slot, stamp and remaining
budget before taking a new edge. A hit still checks the live budget. A block
fill, reset, mode change or new plan invalidates both kinds of cached link.

- Direct branches keep separate records for each arm. The record holds signed
  distances to the next decoded operation and cache slot, the prefix length
  and the first selector. Only that edge can use a selector that depends on
  the predecessor. Other callers still see the original token.
- Register and memory transfers resolve the live guest target on every visit.
  The [indirect path](../crates/x86-runtime/src/emu/fast/loops/scalar/dispatch/indirect.rs)
  compares the entire address before reusing a destination. Targets wider than
  48 bits take the full check. An indirect hit keeps the caller's own stack
  behavior, even when a call, jump and return all reach the same block.
- A call reads its target before pushing the real return IP. Its operand may
  alias the return slot. If the destination needs a fallback after a memory
  read, the interpreter passes on the value it already read. A return likewise
  loads the current stack value, including a return IP changed by the callee.

The handler keeps selected guest values in ARM64 registers across a branch.
A call can supply its updated RSP to the callee's frame setup, and a run
of pops can supply the stack address for a return. A comparison can feed
a [relative jump table](../crates/x86-runtime/src/emu/fast/loops/scalar/dispatch/indexed.rs)
directly, through a zero-extending copy, or past a store. The store happens
before the table read, even if it changes the next target. An incremented
pointer can feed a guarded byte read and bounds check. If the read fails,
the counter and its flags remain visible and the interpreter resumes at the read.

Flag-neutral blocks can carry the original comparison operands to a later
condition. Variable shifts and unsupported partial flag producers end that
optimization. INC and DEC retain the earlier carry. Bit tests change carry
alone. Bit scans and multiplication can override individual flags. Division
declines a zero divisor, an overflowing quotient or an unsupported high half
before writing either result.

[Adjacent operations](../crates/x86-runtime/src/emu/fast/loops/scalar/dispatch/pairs.rs)
can share a dispatch while keeping separate restart points. An IP-relative
address is constant, but each visit still reads current memory. The
[byte handlers](../crates/x86-runtime/src/emu/fast/loops/scalar/dispatch/bytes.rs)
can merge two adjacent bytes while preserving both ordered byte reads and the
intermediate shifted register. Other [shared sequences](../crates/x86-runtime/src/emu/fast/loops/scalar/lookups.rs)
include bit-field extraction, shifted trailing-zero counts and a bit-buffer
refill that updates a cursor in guest memory. Mixed chains can also execute
ordered 16-byte moves that preserve the upper lanes. Moves that clear those
lanes keep their existing vector path.

A [vector prefix](../crates/x86-runtime/src/emu/fast/loops/packed/prefix.rs)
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
Each trial starts with the guest's flags and no preceding ARM64 comparison.
The [link verifier](../crates/x86-runtime/src/emu/verify/loops/links.rs)
checks which branch inputs were written locally using the original x86
instructions. A branch that still needs incoming flags must use Rust at
this entry. The second block can consist of a single jump. Its budget
admits the marker and forces an exit before a third block.

After each successful transfer inside the ARM64 table, the verifier removes the ordinary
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

The comparison and five-mode reports store the loaded and preferred guest
image addresses under `image_layouts.audit` and `image_layouts.runs`.
A null entry means the runner supplied no address record. The Windows
image may relocate between processes. This can change which guest blocks
collide in the decode cache and affect dispatch counts. When comparing
those counts, match the guest image address as well as the binary hash.
Retain all rounds in the primary timing comparison.

```sh
python3 -B tools/perf/compare_nojit.py --runs 20 \
  --baseline-runner /path/to/previous/port-runner --runner "$bin/port-runner" \
  /path/to/sqlite/run-* /path/to/zstd/run-*
python3 -B tools/perf/compare_nojit.py --mode gap --runs 20 \
  --baseline-runner /path/to/previous/port-runner --runner "$bin/port-runner" \
  /path/to/sqlite/run-*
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

The opt-in ARM64 interpreter took **20.2% less time** than the preceding
PR build on the 4,096-row SQLite guest. It went from **11.36× to 8.99×
warm JIT time**. The largest change was on the 8,192-row guest compiled
for size, where the interpreter went from **16.26× to 9.64× JIT time**.
The interpreter ran the original Windows x86-64 code. It never generated
executable pages or called a native SQLite replacement.

These are steady-state results from an Apple M3 Ultra running macOS 27.3.
The [previous checkpoint](https://github.com/mweinbach/apple-silicon-port-factory/blob/2fb6693a5cffd26d91a7c5e2a9a2d2b5d97625ac/docs/INTERPRETER_LOOPS.md#performance-checkpoint)
compared `5680eee4b` with `cf7f1a9d7`. This comparison reuses the pinned
`5680eee4b` runner, whose runtime sources match the previous PR head
`2fb6693a5`. The updated runtime is `c0b52d326` and the timing tools are
at `0b2a24d4e`. Both runners used identical guest bytes and matching
instruction counts. Timing excludes loading, translation, prewarming,
result verification and profiling.

### SQLite versus warm JIT

Zig 0.16.0 built SQLite 3.53.2 for Windows. The guest uses an in-memory
database. Each sample runs a prepared query over 16,384 input rows in
total. The 4,096-row input repeats four times and the 8,192-row inputs
repeat twice. Each of 20 balanced rounds runs both interpreters and both
warm JITs in fresh processes. We divide the median of five samples by
the matching process median in the same round. We give all three query
ratios equal weight in a geometric mean, then take the median across rounds.

The first two numeric columns compare each interpreter with its own JIT. Lower
is better, and 1× means parity. The last column compares the two JITs
directly. The nominal 95% intervals apply to interpreter time saved and
assume independent rounds.

| Rows and guest flags | Previous / JIT | Updated / JIT | Time saved | 95% interval | Updated JIT / previous JIT |
| --- | ---: | ---: | ---: | ---: | ---: |
| 1,024 · `-O2` | 11.66× | 9.43× | 19.4% | 19.0 to 19.9% | 0.996× |
| 4,096 · `-O2` | 11.36× | 8.99× | 20.2% | 19.9 to 20.7% | 1.006× |
| 16,384 · `-O2` | 10.92× | 8.64× | 20.7% | 20.2 to 20.8% | 1.009× |
| 8,192 · `-O3` | 10.94× | 8.70× | 20.3% | 20.2 to 20.6% | 1.003× |
| 8,192 · `-Os` | 16.26× | 9.64× | 40.4% | 40.3 to 40.7% | 1.002× |

The interpreter took less time and moved closer to its own JIT in **all
100 rounds**. It also ran faster in all 300 individual query comparisons.
At 4,096 rows, throughput increased by 25.3%. The gap above parity shrank
from 10.36 to 7.99 times the cost of a JIT run. That closes 22.8% of the
previous gap.

The next table shows the same 4,096-row comparison in nanoseconds per
input row. The absolute times are medians of all samples. The ratios
come from pairs within rounds, so dividing two displayed times can give
a slightly different result.

| Query | Previous | Updated | Previous JIT | Updated JIT | Time saved | 95% interval | Updated / JIT |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Scan | 766.9 | 622.4 | 70.1 | 70.0 | 18.6% | 18.1 to 19.8% | 8.84× |
| Join | 3047.1 | 2365.7 | 268.2 | 268.4 | 22.5% | 22.0 to 22.9% | 8.83× |
| Group by | 3831.6 | 3085.3 | 327.6 | 330.6 | 19.5% | 19.0 to 20.1% | 9.36× |

Of 100 rounds, 90 mapped all four guests at the preferred address.
Restricting the comparison to those rounds changed the savings by
less than 0.2 percentage points. In a separate two-process
test using 20 alternating pairs per input, the interpreter saved 19.6%,
20.1% and 20.3% at 1,024, 4,096 and 16,384 rows, and 20.5% and 40.6%
on the two alternate builds.

Warm JIT timing varied slightly. In the balanced 4,096-row comparison,
the updated JIT took 0.6% longer (0.04% to 1.6%). In separate 20-pair
JIT comparisons, time changed by +0.3%, +0.1% and +0.8% at the three
standard sizes. Only the interval at 16,384 rows excluded zero. Reversing
the starting order and repeating 40 pairs per size gave changes below
0.05% in magnitude, with all intervals including zero. There was no
consistent JIT timing change across these measurements.

### What changed at branch boundaries

The two builds ran the same 488,998,269 guest instructions on the 4,096-row
SQLite input. The share executed by optimized interpreter handlers rose from
97.69% to 99.26%. Most of the improvement in dispatch counts came from
keeping a chain in the ARM64 table for longer.

| How the scalar table entered a block | Previous | Updated |
| --- | ---: | ---: |
| Entered from Rust | 11,543,855 | 1,017,438 |
| Reused a direct link | 71,348,642 | 77,209,437 |
| Reused an indirect destination | 0 | 12,965,100 |
| Validated the destination in the table | 5,601,879 | 535,424 |
| **Total scalar block entries** | **88,494,376** | **91,727,399** |
| **Block entries per invocation from Rust** | **7.67** | **90.16** |

That is **91.2% fewer entries from Rust** while handling more blocks.
The old interpreter could resolve indirect targets through the full check.
The new cache also lets repeated destinations take the shorter path.

On this input, **13,951,928** of the 90,709,961 transfers inside ARM64
selected a first instruction that reused an operand from the preceding
block. Of these, 5,584,087 used the caller's stack pointer, 5,125,007 used
a tested switch index and 3,242,834 used a byte pointer. The proportion
ranged from 15.4% to 15.6% across the five SQLite guests. An operand can
be live for just one edge. A memory guard can still stop the handler.

These counts come from separate diagnostic builds. One recorded how
each block entered the table. Another compared the actual first selector
on each link with the ordinary selector in the decoded stream. At the same image address, both builds recorded the same
number of ARM64 transitions as the release runner's untimed counters. They measure dispatch frequency. Only the paired
timings measure changes in elapsed time.

### Rebuilds and relocation

Two release builds in separate Cargo target directories had different
executable hashes. The 29,304 bytes of the ARM64 scalar dispatch function
and the 3,224 bytes of its Rust chain driver matched byte for byte.
Across five SQLite inputs and one Zstd control, 68 cross-build runs
returned the same results and instruction counts for each input.

At the preferred image base, both runners reported 1,017,438 table
entries from Rust on the 4,096-row query set. When the loader moved the
image, both reported 1,017,383. Internal links rose by 339 in those runs.
A further 33 replays of the 1,024-row guest reproduced both the preferred
and the relocated counts with the independent build. The dispatch counts matched
at each address. The timing comparison uses the pinned release and keeps
all rounds, including any that moved.

### Signed AOT on the same SQLite guest

The interpreter improvements apply when JIT and AOT are both off.
A separate test precompiled the 4,096-row guest on macOS, linked one
signed image with 70,145 blocks and 116,555 direct links, and compared
it with its own JIT control. The object occupied 9,877,640 bytes before
linking. All 488,998,269 guest instructions ran in signed AOT with zero
runtime compilations. The JIT audit compiled 7,823 blocks at runtime.

Over ten alternating pairs, the signed build took **1.011×** as long as
warm JIT (nominal 95% interval 0.993–1.015×). The interval includes
parity. After changing the guest entry point, the runner rejected the
stale object. All 55 guest instructions went through the interpreter
with no runtime compilation. This measures a prepared macOS program
whose input was available before linking. It leaves dynamic code and
physical iOS performance open.

```sh
python3 -B tools/perf/bench_static_aot.py --rounds 10 /path/to/sqlite/run-*
```

### Five-mode replay and controls

Across 21 programs and 146 cases, all five modes agreed with the saved
x86 results and accounted for 6,283,677,375 guest instructions per mode.
Each input ran five rotations with each mode first once. All disk AOT
audits reported zero runtime compilations. The table uses within-rotation
ratios, independently of the four-way comparison above.

| SQLite rows and flags | FastOp / interpreter | Interpreter / JIT | Disk AOT / JIT |
| --- | ---: | ---: | ---: |
| 1,024 · `-O2` | 3.081× | 9.354× | 0.957× |
| 4,096 · `-O2` | 3.125× | 9.064× | 0.975× |
| 16,384 · `-O2` | 3.123× | 8.643× | 0.971× |
| 8,192 · `-O3` | 3.125× | 8.622× | 0.973× |
| 8,192 · `-Os` | 2.897× | 9.572× | 0.966× |

Across the 91 isolated kernels, the optimized interpreter was 20.79×
as fast as FastOp and took 1.162× JIT time. All 91 ran within twice
JIT time. These kernels exclude most of the branch, call and dispatch
costs of a complete database query.

For Zstd 1.6.0 and zlib we measured 20 alternating pairs. A negative
change means less interpreter time. Zstd cases are periodic data and
a 32-symbol stream. Each sample decodes 1 MiB in frames of the indicated
size. The zlib cases are Adler-32, CRC-32 and inflate, in that order.
The final two columns use the separate five-mode replay.

| Input and flags | Time change | 95% interval | Change by case | Interpreter / JIT | Disk AOT / JIT |
| --- | ---: | ---: | ---: | ---: | ---: |
| Zstd 1 KiB · `-O2` | -3.7% | -4.1% to -3.5% | -5.0% / -2.4% | 8.374× | 0.977× |
| Zstd 4 KiB · `-O2` | -3.7% | -4.7% to -2.7% | -5.4% / -2.1% | 5.933× | 0.976× |
| Zstd 8 KiB · `-O2` | -3.9% | -4.5% to -3.0% | -5.4% / -2.0% | 7.436× | 0.997× |
| Zstd 16 KiB · `-O2` | -3.6% | -4.8% to -2.4% | -4.8% / -1.8% | 6.306× | 0.992× |
| Zstd 64 KiB · `-O2` | -2.4% | -3.6% to +1.2% | -3.5% / -1.3% | 4.463× | 1.001× |
| Zstd 8 KiB · `-O3` | -4.1% | -4.8% to -3.1% | -5.0% / -2.9% | 7.447× | 0.984× |
| Zstd 8 KiB · `-Os` | -23.0% | -23.7% to -22.6% | -31.7% / -13.5% | 12.991× | 0.988× |
| zlib 4 KiB · `-O2` | -0.5% | -0.8% to +0.2% | -0.4% / +0.7% / -0.8% | 2.931× | 1.002× |
| zlib 16 KiB · `-O2` | +0.3% | -0.5% to +0.9% | +0.1% / +0.7% / -0.7% | 2.377× | 1.004× |

Overall zlib results at both sizes had intervals that included zero. In 40
additional pairs per input with the starting order reversed, elapsed
time changed by -0.1% at 4 KiB and -0.2% at 16 KiB. Both intervals again
included zero. CRC-32 took 0.7% and 0.3% longer in those repeats, also
with intervals including zero. At 4 KiB, inflate improved by 1.3%
(0.3% to 1.6%). For 64 KiB Zstd, the 40-pair repeat measured 1.9%
less time (1.1% to 2.6%).

### Verification beyond timing

Fourteen library programs, including the alternate builds, completed
62,644 loop trials with zero mismatches. The verifier skipped 780 trials
for memory access. It checked 1,074,981 scalar and vector prefixes and
725,512 transfers that stayed in ARM64 after both destination hints were
cleared. Transfer counts exclude 321,226 unsafe memory paths and 43,903
refusals.

A separate collection of 50 Windows modules contained eligible loops in
48. The verifier executed 2,015,248 loop trials with zero mismatches,
skipped 688 for memory access and checked 29,295,633 scalar and vector
prefixes. It exercised 16,961,070 transfers in ARM64, excluding 4,990,758
unsafe memory paths and 2,051,719 refusals. Both sets use prepared
states and can exercise one transfer many times. These checks compare
instruction charges, resume points, register state and memory. They
measure correctness on eligible paths and say nothing about their
frequency during gameplay.

### Remaining costs

Across 39,424 samples of host instruction pointers from 12 diagnostic
replays of the same 4,096-row SQLite guest, 28.8% landed in the shared
branch and link handler. Another 14.4% landed in the eight instructions
that advance and dispatch a normal row. The latter count covers 114
rows with that exact sequence. Conditional comparison rows and other
specialized handlers are separate. These samples include required work
such as checking the stack and resolving a call. They do not predict
the gain from any proposed change.

Conditional branches accounted for 56,213,377 of the 77,209,437 reused
direct links. The 50 busiest of 2,535 distinct source and destination
pairs accounted for 33,564,070 direct hits (43.5%). One repeated pattern
loaded and sign-extended a byte, tested it and branched on the sign
2,258,556 times. In 1,117,611 of those transfers the next block began
with another such check. These are observed paths through this input.
Other inputs can take different branches.

The next experiment is to combine a byte load with its sign test and
branch, then try forwarding the address into the next check. Preserve
general entry points, a separate instruction budget check for each
transfer and exact state at every guard. Test both arms independently.

Initial trials took longer when the chain reserved a host register for
RBP or RSP throughout, or used a conditional select for the final branch.
This version forwards specific operands only when the following block
can use them.

For Zstd, the next target is temporary register traffic in the guarded
table and refill loops. Frame time and memory use on representative games
and physical iOS hardware remain unmeasured. The experimental interpreter
and optimizing compiler settings remain opt-in.
