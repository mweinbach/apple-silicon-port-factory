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

- [Direct branches](../crates/x86-runtime/src/emu/fast/loops/scalar/dispatch/links.rs)
  use two adjacent 16-byte records, one for each outcome. A single masked
  address locates the pair. The handler keeps the table base and generation
  in registers while the chain runs. A hit supplies the first token, prefix
  length, signed byte offsets and any operand handoff proved on this edge.
  The same token offset advances the decoded operations at 16 times the
  stride. The caller checks the remaining budget before committing the link.
- Register and memory transfers resolve the live guest target on every visit.
  The [indirect path](../crates/x86-runtime/src/emu/fast/loops/scalar/dispatch/indirect.rs)
  compares the entire address before reusing a destination. Targets wider than
  48 bits take the full check. A kind bit keeps the two key spaces separate.
  Indirect entries carry absolute indices and the ordinary first token, so a
  return, jump and call can share a destination and keep their own stack effects.
- A call reads its target before pushing the real return IP. Its operand may
  alias the return slot. If the destination needs a fallback after a memory
  read, the interpreter passes on the value it already read. A return likewise
  loads the current stack value, including a return IP changed by the callee.

The [short conditional handlers](../crates/x86-runtime/src/emu/fast/loops/scalar/dispatch/predicates.rs)
test the loaded sign bit, compare a memory operand or test a mask and then
take the corresponding edge. They save the original operands for later flag
consumers and exact exits. In this sequence, taking the first sign branch
requires a second read even when the destination is already linked.

```asm
movsx r8, byte ptr [rcx]
test  r8, r8
js    second
jmp   low

second:
movsx rax, byte ptr [rcx + 1]
test  rax, rax
js    high
```

A validated taken edge can pass RCX directly to the second handler if the
first load left it intact. The handler still checks the new address and
issues its own one-byte acquire load. The same optimization works for a
zero-extending byte load tested at byte width. Testing its wider register
would observe a cleared sign bit. A following mask, shift and OR can use
the tested byte directly. Only the cached edge receives a different selector.
A cold entry or another predecessor uses the original stream. The first
handler still writes the architectural destination before transferring.
Forwarding saves a register-file read in the successor while preserving
the state needed at a side exit.

Each specialized predicate and outcome has its own ARM64 dispatch branch.
A return, a relative jump table and other computed transfers also use
distinct sites. The processor can learn different next handlers at those
sites. The interpreter still evaluates every guest condition. This follows
the interpreter techniques described by [Ertl and Gregg](https://publications.scss.tcd.ie/tech-reports/reports.06/TCD-CS-2006-51.pdf).
The hardware measurements below apply to this implementation and host.

A call can supply its updated RSP to the callee’s guarded frame setup, and a
run of pops can supply the stack address for a return. A comparison can feed
a [relative jump table](../crates/x86-runtime/src/emu/fast/loops/scalar/dispatch/indexed.rs)
directly, through a zero-extending copy, or past a store. An advanced pointer
can stay live through a guarded byte read and a range check into a following
spill. The store happens before the table read, even if it changes the next
target. If a byte read fails its guard, the counter and its flags remain
visible and execution resumes at the read.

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

The [branch counter tool](../tools/perf/profile_nojit_branches.py) requires
Xcode Instruments with the CPU Counters template and a saved x86 oracle.
It alternates builds within each of two counter configurations. The command
below launches 16 profiled processes, plus one unprofiled audit per build.
The tool checks every process against the saved guest results. Its JSON
records the common results and hashes, plus each run’s load address and
event counts. Profiling stays separate from the steady-state timings.

```sh
python3 -B tools/perf/profile_nojit_branches.py --runs 4 \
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

On the 4,096-row SQLite workload the opt-in ARM64 interpreter took
**9.2% less time** than the previous PR build. It went from **9.07× to
8.22× warm JIT time**. The interpreter ran the original x86-64 Windows
program with JIT and AOT both disabled. It allocated no executable pages.

These measurements came from an Apple M3 Ultra running macOS 27.3.
The [previous checkpoint](https://github.com/mweinbach/apple-silicon-port-factory/blob/880eae20d5e9db7c2029a4044ac24bbfeb780441/docs/INTERPRETER_LOOPS.md#performance-checkpoint)
used runtime `c0b52d326`. Its runtime sources match the previous PR head
`880eae20d`. A fresh build reproduced that runner byte for byte. The
updated runner is from `3a27e4440`. The macro compatibility change in
`0fae4dfc2` produced byte-identical release copies of the runner,
verifier and runtime test executable. The measurement tools are at
`a27c6e00a`.

### SQLite versus warm JIT

Zig 0.16.0 compiled SQLite 3.53.2 for Windows. Each sample of a prepared
query processes 16,384 input rows in total. For instance, the 4,096-row
guest repeats each query four times against its in-memory database.
The measured interval excludes loading, compilation, cache preparation,
checking results and profiling.

For each input, 20 balanced rounds rotate the previous interpreter,
updated interpreter and their two warm JITs. Each runs in a separate
process. A round compares the medians of five samples per query and
takes the geometric mean of the scan, join and grouping ratios.
The table shows the median across rounds. Each interpreter has its own
JIT denominator. **1× means parity.** The time savings compare
the two interpreters directly. The nominal 95% intervals for the median
use order statistics and assume independent rounds.

| Rows and guest flag | Previous / JIT | Updated / JIT | Interpreter time saved | 95% interval | Updated JIT / previous JIT |
| --- | ---: | ---: | ---: | ---: | ---: |
| 1,024 · `-O2` | 9.37× | 8.58× | 8.6% | 7.5 to 9.3% | 0.998× |
| 4,096 · `-O2` | 9.07× | 8.22× | 9.2% | 9.0 to 9.7% | 1.001× |
| 16,384 · `-O2` | 8.63× | 7.78× | 9.6% | 9.2 to 10.7% | 1.004× |
| 8,192 · `-O3` | 8.71× | 7.88× | 9.1% | 8.9 to 9.3% | 1.004× |
| 8,192 · `-Os` | 9.54× | 8.84× | 7.5% | 7.2 to 7.9% | 1.000× |

The new interpreter took less time in 100 of 100 rounds and 299
of the 300 individual query comparisons. It moved closer to its own JIT
in 98 of 100 rounds. In the two exceptions, both at 1,024 rows,
the JIT improved by a larger fraction than the interpreter. At 4,096 rows,
throughput rose by 10.2%. The interpreter-to-JIT ratio fell by 9.3% within matched rounds
(8.8 to 9.9%). Comparing the two median ratios above, this closes
10.5% of the excess time above JIT parity.

The following times are medians of all samples in nanoseconds per input
row at 4,096 rows. The ratios still use the matched rounds, so dividing
two displayed times can give a slightly different result.

| Query | Previous | Updated | Previous JIT | Updated JIT | Time saved | 95% interval | Updated / JIT |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Scan | 621.9 | 563.5 | 69.8 | 69.7 | 9.6% | 8.5 to 9.9% | 8.07× |
| Join | 2,379.2 | 2,174.1 | 266.4 | 266.7 | 8.8% | 7.8 to 9.1% | 8.17× |
| Group by | 3,083.5 | 2,787.0 | 328.3 | 328.3 | 9.8% | 9.4 to 10.1% | 8.46× |

Of 100 rounds, 85 mapped all four processes at the preferred guest
address. Restricting each comparison to those rounds changed the time
saved by at most 0.15 percentage points. The primary comparison keeps
every round. Separate tests using 20 alternating interpreter pairs
per input saved 8.4%, 9.0%, 9.8%, 9.1% and 8.1% in the order shown in the first table.

### JIT controls and earlier checkpoints

These are changes in warm JIT time between the two builds. Negative
values mean less time. The additional comparisons use fresh pairs of
JIT processes, reversing the starting order for the 40-pair runs.
Parentheses give nominal 95% intervals.

| SQLite rows | Balanced rounds | 20 independent pairs | 40 pairs, order reversed |
| --- | ---: | ---: | ---: |
| 1,024 · `-O2` | −0.21% (−1.45 to 0.35%) | −0.24% (−0.60 to 0.52%) | −0.24% (−0.78 to −0.02%) |
| 4,096 · `-O2` | 0.08% (−0.61 to 0.61%) | 0.29% (−1.36 to 3.03%) | 0.02% (−0.43 to 0.69%) |
| 16,384 · `-O2` | 0.35% (−0.84 to 1.67%) | 0.14% (−0.93 to 0.94%) | 0.16% (−0.23 to 1.17%) |

The balanced JIT comparisons and the independent 20-pair tests all had
intervals that included no change. In the 40-pair repeats, the only
interval excluding zero was at 1,024 rows, where the updated JIT
took 0.24% less time. The JIT changes were small relative to the
interpreter improvements.

Two more sets of 20 balanced rounds per input compare the updated
interpreter directly with earlier builds of this PR. The table shows
the 4,096-row guest. The `5680eee4b` runtime corresponds to PR head
`2fb6693a5`. These comparisons overlap in development history.
Their percentages cannot be added.

| Earlier runtime | Earlier / JIT | Updated / JIT | Time saved | 95% interval | Updated JIT / earlier JIT |
| --- | ---: | ---: | ---: | ---: | ---: |
| `cf7f1a9d7` | 13.22× | 8.29× | 37.3% | 36.7 to 37.7% | 1.004× |
| `5680eee4b` | 11.39× | 8.28× | 27.4% | 27.2 to 27.6% | 0.999× |

The updated interpreter beat both earlier builds on elapsed time and
moved closer to warm JIT in all 200 additional rounds across the five
inputs. The two rows have independent measurements of the same updated
runner, so its reported ratio varies slightly.

### Branches and live registers

A separate pair of instrumented builds counted indirect jumps through
the scalar handler table. The counters are absent from the timed release
builds. Both diagnostic runs used the same guest at its preferred address.
A live entry means the selected edge supplied an operand that its ordinary
entry would have read from the guest register file.

| Rows and guest flag | Previous table jumps | Updated table jumps | Fewer jumps | Previous live entries | Updated live entries |
| --- | ---: | ---: | ---: | ---: | ---: |
| 1,024 · `-O2` | 283,142,573 | 264,617,470 | 6.5% | 13,073,432 | 14,801,089 |
| 4,096 · `-O2` | 307,933,128 | 286,906,616 | 6.8% | 13,951,928 | 16,380,209 |
| 16,384 · `-O2` | 338,064,137 | 313,940,139 | 7.1% | 15,449,970 | 18,462,665 |
| 8,192 · `-O3` | 323,567,368 | 301,075,504 | 7.0% | 14,773,010 | 17,335,506 |
| 8,192 · `-Os` | 334,547,745 | 312,948,891 | 6.5% | 15,772,359 | 18,341,969 |

With 4,096 rows both builds executed 488,998,269 guest instructions.
They also entered the scalar table from Rust 1,017,438 times and took
90,709,961 transfers within ARM64. The gain came inside those chains.
The counts below explain all 21,026,512 fewer table jumps on this input.

| Change | Table jumps avoided |
| --- | ---: |
| Enter a known handler directly after validation | 10,705,471 |
| Load a byte and test its sign together | 3,046,480 |
| Compare two bytes in one handler | 3,037,186 |
| Combine a mask, shift and OR | 2,236,270 |
| Extend a load pair with a pointer update | 2,001,105 |

The direct transfers included 2,768,343 pointer updates feeding a byte
read, 3,759,142 range checks feeding a jump table and 4,177,986 calls
passing RSP to frame setup. These are a subset of the live entries.
Two of the new handoffs were specific to the sign test. The next block
reused the base address 1,117,611 times and the loaded value in a merge
1,117,731 times. No load was widened or skipped. Each of the 1,518,593
paired comparisons still issued its two reads in guest order.

The break between the two reads matters. If only the first address
passes its guard, the first destination is visible, the previous flags
survive and execution resumes at the second load. Both outcomes, all
256 byte values, width and alias exclusions, budget cuts and independent
entries have differential tests. The table above counts operations.
The rows cannot be used to apportion elapsed time.

### Branch prediction

A conditional branch chooses between two guest successors. The interpreter
then dispatches to the handler for the next operation, which can vary even
when the condition has the same outcome. Keeping a distinct indirect branch
instruction for each predicate and outcome gives the processor more context
for predicting that target. The condition still selects the correct successor
on every execution. See [Ertl and Gregg on interpreter dispatch](https://jilp.org/vol5/v5paper12.pdf)
and [Apple’s CPU Counters walkthrough](https://developer.apple.com/videos/play/wwdc2025/308/).

To test the effect of the dispatch address, four experimental builds added
one unconditional branch at each of 68 exits. The branch led to a fixed
pool of identical indirect jumps. In each build the scalar routine had the
same start address and occupied 45,076 bytes. Disassembly verified that
only the immediate destinations of the routing branches differed in that
routine. Each column reports the median elapsed time relative to 68 sites
over 12 balanced rounds. Lower is better.

| Indirect sites | 4,096 `-O2` | 8,192 `-O3` | 8,192 `-Os` |
| --- | ---: | ---: | ---: |
| 1 shared | 1.032× | 1.037× | 1.020× |
| 2 by outcome | 1.033× | 1.036× | 1.019× |
| 34 by predicate | 1.011× | 1.016× | 1.004× |
| 68 by predicate and outcome | 1.000× | 1.000× | 1.000× |

Sharing just two sites by outcome gave about the same result as one
shared site. Separating by predicate helped more, and keeping both
dimensions separate had the lowest median on all three guests. On the
4,096-row guest the single site took 3.2% longer (95% interval 2.7 to 4.2%)
and lost all 12 rounds. The release build uses its own indirect jump at
each of the 68 corresponding locations. It omits the experimental pool.
This comparison isolates the choice of dispatch address in the experimental
builds. Its timing difference cannot be added to the overall improvement.

Instruments CPU Counters recorded four alternating pairs per configuration
on the same 4,096-row program. These are median EL0 event counts for the
entire launched process, rounded to the nearest event and including
startup and shutdown. The indirect events use separate launches. The
rows overlap. They count misses and supply no denominator for a miss rate.

| Whole-process event | Previous | Updated | Change |
| --- | ---: | ---: | ---: |
| Total branch misses | 5,163,258 | 5,128,464 | −0.7% |
| Conditional misses | 3,001,284 | 3,230,135 | 7.6% |
| Indirect misses | 2,255,568 | 1,917,838 | −15.0% |

Indirect misses fell in all four pairs. Conditional misses rose in all
four. Total misses decreased in two pairs and increased in two.
Whole-process cycle
counts decreased in all eight pairs, with medians 7.6% and 8.1%
lower in the two configurations. The results support a drop in indirect
misses alongside less work per transfer. They do not separate the time
saved by those effects.

The same counters on the one-site and 68-site experimental builds gave
the following results.

| Whole-process event | One site | 68 sites | Change |
| --- | ---: | ---: | ---: |
| Total branch misses | 5,190,802 | 5,159,263 | −0.6% |
| Conditional misses | 3,289,639 | 3,293,002 | 0.1% |
| Indirect misses | 1,947,258 | 1,891,762 | −2.8% |

With 68 sites the process used fewer cycles in all eight pairs. The
median cycle counts fell 2.4% and 2.8% in the two configurations.
Indirect misses fell in three of four pairs. Total and conditional
misses each fell in two. Of the indirect-miss samples, 31 of 776 landed
on the single shared jump and 22 of 779 landed in the 68-site pool.
The timing was more consistent than the change in mispredictions.
The experiment cannot tell us how much of the speedup came from
prediction alone.

As a check on the counter setup, two native ARM64 loops made 67,108,864
decisions each. With one fixed outcome, the conditional test recorded
19,435 conditional misses and the indirect test 1,050 indirect misses.
With outcomes driven by the same pseudorandom sequence, the counts were
33,575,431 and 33,557,719 respectively. A C reference checked both
results. These controls test counter sensitivity. They do not reveal
the processor’s prediction algorithm.

The release dispatch routine has 225 indirect table jump sites, up from
180. Counting the instructions other than NOPs between its symbol and the
next text symbol gives 26,872 bytes, up from 20,952. The full symbol spans
44,764 and 29,304 bytes respectively, including variable alignment padding
for the 16 KiB table. The link cache still uses at most 128 KiB per active
thread on macOS and 32 KiB on iOS.

### Rebuilds and relocation

Two build directories produced different runner hashes. The linked ARM64
dispatch and scalar chain routines matched byte for byte. All 88 replays
across five SQLite programs and one Zstd program matched their expected
results and guest instruction counts. For 85 launches the image loaded at
the preferred address. The other three used a second address. Another
44 launches of the independent build reproduced both secondary placements
and their counters. On the 4,096-row guest relocation changed entries from
Rust by 55 and transfers inside ARM64 by 339. These replays check state
and placement. They do not contribute timing samples.


### Signed AOT on the same SQLite guest

The changes above affect the interpreter. For a separate macOS test we
precompiled the same 4,096-row guest and linked a signed image containing
70,145 blocks and 116,555 direct links. Its object occupied
9,877,640 bytes before linking. All 488,998,269 guest instructions
ran in the signed image with zero runtime compilations. The JIT control
compiled 7,823 blocks at runtime.

In ten alternating pairs, signed AOT took **1.001×** as long as
warm JIT (nominal 95% interval 0.974× to 1.018×). Changing the guest entry
point caused the runner to refuse the stale object. The interpreter
executed all 55 instructions with zero runtime compilations.
This measures a prepared macOS program available at link time.

```sh
python3 -B tools/perf/bench_static_aot.py --rounds 10 /path/to/sqlite/run-*
```

### Five-mode replay and controls

Across 21 programs and 146 cases, all five modes matched the saved
x86 results and accounted for 6,283,677,375 guest instructions per mode.
Each input ran five rotations with each mode first once. All disk AOT
audits reported zero runtime compilations. The table includes the two
additional SQLite programs compiled with different optimization flags.
The ratios use matched processes within rotations and are independent
of the balanced comparison above.

| SQLite rows and flag | FastOp / interpreter | Interpreter / JIT | Disk AOT / JIT |
| --- | ---: | ---: | ---: |
| 1,024 · `-O2` | 3.41× | 8.59× | 0.978× |
| 4,096 · `-O2` | 3.41× | 8.26× | 0.969× |
| 16,384 · `-O2` | 3.45× | 7.78× | 0.973× |
| 8,192 · `-O3` | 3.46× | 8.07× | 0.989× |
| 8,192 · `-Os` | 3.15× | 8.78× | 0.960× |

Across 91 isolated kernels the optimized interpreter ran 21.29×
as fast as FastOp and used 1.163× JIT time. 91 of the 91
ran within twice JIT time. These kernels omit much of the control flow
of a complete query.

For the compression controls, a negative change means less interpreter
time. Each Zstd 1.6.0 sample decodes 1 MiB of periodic data or a stream
of 32 symbols in frames of the indicated size. The zlib cases cover
Adler-32, CRC-32 and inflate. Each of the first two columns compares
the updated interpreter with the previous one in alternating pairs.
Parentheses give nominal 95% intervals. The final two columns use
the separate five-mode replay.

| Compression | 20 pairs | 40 pairs, order reversed | Interpreter / JIT | Disk AOT / JIT |
| --- | ---: | ---: | ---: | ---: |
| Zstd 1 KiB | −3.16% (−3.39 to −2.66%) | −2.87% (−3.12 to −2.06%) | 8.27× | 0.977× |
| Zstd 4 KiB | −0.96% (−3.88 to 0.82%) | −1.81% (−2.35 to −1.29%) | 5.78× | 0.970× |
| Zstd 8 KiB | −1.44% (−1.92 to −0.42%) | −0.79% (−2.45 to −0.06%) | 7.50× | 0.980× |
| Zstd 16 KiB | −0.39% (−2.67 to 0.86%) | −0.85% (−1.84 to 0.07%) | 6.31× | 0.994× |
| Zstd 64 KiB | −2.36% (−6.63 to −0.10%) | −1.47% (−4.06 to −0.57%) | 4.45× | 0.986× |
| Zstd 8 KiB `-O3` | −1.74% (−2.45 to −0.96%) | — | 7.41× | 0.993× |
| Zstd 8 KiB `-Os` | −0.10% (−0.88 to 0.31%) | — | 13.59× | 0.964× |
| zlib 4 KiB | −1.73% (−2.48 to −1.16%) | −2.09% (−2.61 to −1.44%) | 2.81× | 1.088× |
| zlib 16 KiB | −1.49% (−1.83 to −0.20%) | −1.40% (−1.97 to −0.64%) | 2.34× | 0.981× |

The 40-pair repeats began with the updated build. At 16 KiB, the
Zstd intervals in both runs included zero. The 4 KiB result excluded
zero only in the repeat. The size-optimized 8 KiB build also has an
interval spanning zero. The clearest change in zlib was inflate, which
took 4.45% less time at 4 KiB and 3.55% less at 16 KiB in the repeats.

The disk AOT ratios are descriptive. At 4,096 rows the SQLite ratio
ranged from 0.888× to 1.064× across the five rotations. The 4 KiB zlib
ratio ranged from 0.918× to 1.192×. Those runs do not establish an
advantage for either compiled mode.

### Verification beyond timing

Fourteen library programs completed 62,644 loop trials with zero
mismatches. The verifier skipped 780 trials for memory access. It
checked 1,073,839 scalar and vector prefixes and 726,498 transfers that
stayed in ARM64 after clearing the destination hints. Transfer counts
exclude 320,215 unsafe memory paths and 43,909 refusals.

Of 50 additional Windows modules, 48 had eligible loops. The verifier
executed 2,015,248 loop trials with zero mismatches, skipped 688 for
memory access and checked 29,295,552 scalar and vector prefixes. It
exercised 16,955,883 transfers in ARM64, excluding 4,995,914 unsafe
memory paths and 2,051,869 refusals.

These tests compare instruction charges, resume points, register state
and memory. Prepared states can exercise one transfer repeatedly.
Even with the same executable, four reruns on the 4,096-row program
gave different numbers of admissible memory paths. The counts describe
each verification run. They do not measure how often a path executes
in a game.

### Exhaustive byte checks

A separate synthetic guest used all 65,536 ordered byte pairs in each of
six sequences. Four combine signed and unsigned byte loads with two sign
branches and a conditional merge. The others use an indexed subtraction
and a low-byte XOR. For each input the program checked both destination
registers, the path taken and CF, PF, ZF, SF and OF against a reference
table computed in Python. A separate x86-64 build under Rosetta and all
five runtime modes agreed. Flipping the expected zero flag at a different
input in each sequence produced all six expected failure positions.
The Windows and macOS binaries were checked for the exact embedded table
before accepting each result.

### Auxiliary carry

A separate check **failed on both revisions** in all five runtime modes.
The runtime does not model the auxiliary carry bit (AF). For the first pair,
230 minus 152, the x86 control read `0x14` and both builds read `0x04`.
This is the essential flag check, shown with the values in registers.

```asm
mov    r8d, 230
mov    r9d, 152
sub    r8d, r9d
jne    different
mov    edx, 1
jmp    capture
different:
mov    edx, 2
jmp    capture
capture:
pushfq
pop    rax
and    eax, 0x8d5
```

The low nibble of 230 is 6 and the low nibble of 152 is 8. Subtracting
them borrows across bit 4. Python and the x86 control found 30,720 pairs
with AF set. Both runtimes reported zero. The separate five-flag check above
verified the result and branch. Reading the flags exposes the discrepancy.
See [the CPU flag image](../crates/x86-runtime/src/emu/cpu.rs)
and [the JIT flag materialization](../crates/x86-runtime/src/emu/jit/more.rs).

### Remaining costs

A second export of the same Instruments captures sampled the addresses
of missed branches. We matched the recorded image UUID and load address
to the release runner, then disassembled the sampled ARM64 instructions.
The updated dispatcher contained 748 of 1,298 conditional-miss samples
and 622 of 774 indirect-miss samples. The following counts are within
the dispatcher. The two events were sampled separately.

| Event | Instruction | Samples over four captures | Share |
| --- | --- | ---: | ---: |
| Conditional | Shared condition check using NZCV | 352 / 748 | 47.1% |
| Conditional | Link key comparison on the fall-through of CMP and JAE | 73 / 748 | 9.8% |
| Conditional | JNE after indexed byte subtraction | 57 / 748 | 7.6% |
| Indirect | Enter a relative jump-table destination | 242 / 622 | 38.9% |
| Indirect | Enter a return destination | 55 / 622 | 8.8% |
| Indirect | Dispatch after a base-plus-displacement byte load | 55 / 622 | 8.8% |

These are sample shares. They do not estimate time saved. The shared
condition test accounted for 84 to 93 samples in each capture. The
relative jump table accounted for 55 to 64.

Two experiments follow from those samples. First, separate the remaining
common comparisons that feed the shared condition test in
[`links::follow!`](../crates/x86-runtime/src/emu/fast/loops/scalar/dispatch/links.rs).
Second, try a direct entry for a frequent first operation after a relative
table jump. Read the guest table on every visit and validate the current
target, generation and budget before passing a live operand. Check both
against the same query timings, miss counts and code size.

For Zstd the next target is register traffic in the guarded table and
refill loops. Check representative gameplay, hitches and memory use on
macOS and physical iOS hardware before considering any change to defaults.
The interpreter and optimizing compiler settings remain opt-in.
