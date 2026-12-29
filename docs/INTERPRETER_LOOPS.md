# Running x86-64 loops without a JIT

> **Blood `0.0.26` note:** The active interpreter loop optimizer lives in `blood/packages/x86-interp/` and `x86-exec/` (including `AF` auxiliary-carry tracking at `OFF_AF = 0x29E`). Historical `crates/` links, `cargo` commands, and `tools/perf/bench_pe_loops.py` below refer to the archived `legacy-rust` branch.

On Apple Silicon, the interpreter can recognize a loop once and run several iterations
in code already linked into the application. This avoids dispatching every x86 instruction.
Rust checks the decoded operations and selects a fixed implementation. AArch64 assembly
handles a few high-frequency operations such as register dispatch, ordered loads and
packed stores. The interpreter creates no executable mappings for this work.

[Run the benchmarks](#measure-steady-state-execution) · [Hardware TSO](#hardware-tso-on-macos) · [Current SQLite timings](#sqlite-dispatch-measurements) · [Earlier timings](#sqlite-versus-warm-jit) · [Branch measurements](#branch-prediction) · [Signed AOT](#signed-aot-on-the-same-sqlite-guest) · [Correctness checks](#verification-beyond-timing) · [Remaining costs](#remaining-costs)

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
| `PORT_INTERP_HW_TSO=1` | Request hardware ordering for long transfers and packed transforms in the loop interpreter on an entitled Apple Silicon Mac. |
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

## Hardware TSO on macOS

Apple Silicon can enforce x86 Total Store Ordering (TSO) in hardware. For native
ARM64 processes, macOS 26.5 added the per-thread
[`thread_set_x86_64_compat` call](https://github.com/apple-oss-distributions/xnu/blob/xnu-12377.121.6/osfmk/mach/mach_traps.h#L377-L378).
The [kernel checks the entitlement](https://github.com/apple-oss-distributions/xnu/blob/xnu-12377.121.6/osfmk/arm64/x86_64_compat.h#L35-L45).
New threads [start with their own ordering state](https://list.winehq.org/hyperkitty/list/wine-devel%40list.winehq.org/message/CKG5CEN2BE5VRXZ7O7NX4YUSBH3247WH/).

For a local development build, use a dedicated macOS app ID with the
**Cross-architecture Compatibility** capability in Xcode. Sign the ARM64
`port-runner` as the executable of that app with a matching embedded development
profile and the `com.apple.developer.cross-architecture-support` entitlement.
Keep the profile and signing materials local. The executable in the bundle takes
the same CLI arguments as `port-runner`.

```sh
signed=/path/to/your-test.app/Contents/MacOS/your-executable
AW2_JIT=0 PORT_AOT=0 PORT_INTERP_LOOPS=1 PORT_INTERP_HW_TSO=1 \
  PORT_INTERP_LOOP_STATS=1 "$signed" --pe /path/to/owned.exe
```

The [thread guard](../crates/x86-runtime/src/emu/fast/loops/hw_tso.rs) defaults
off. Enable it only when guest threads enter in normal ARM mode and the runtime
alone controls the mode. The setter has no matching getter. The guard checks
system support when the query is available and requires a successful enable on
the executing thread. It fences at both boundaries and switches back before
dispatch or a host call. A missing API, denied request, nested entry or armed
verifier fault guard retains software ordering. A denied thread stops retrying.
Failure to restore normal mode after successful entry aborts the process.

Switching twice cost about 250 ns on an M3 Ultra. The interpreter requires at
least 1,024 candidate ordering barriers per burst before it tries hardware TSO.
Each unaligned endpoint counts once per 16-, 32- or 64-bit scalar element.
A contiguous vector copy counts twice per XMM or YMM pair, excluding its final
row, which commits the live registers in the ordinary interpreter. Grouped copies
keep the original sequence of two or four loads followed by their stores, even
when addresses overlap. A contiguous fill from one invariant register saves
one barrier per store. It needs 1,024 XMM or YMM stores. YMM fills also require
a 16-byte-aligned destination. Shorter or irregular fills retain the software
path.

The same guard covers packed single-precision scaling, clipping and two-input
multiply-add when the existing fast path proves the scale lanes are normal and
finite. Scaling and clipping require 512 output vectors. A two-input mix requires
1,024. The final row still publishes all live registers on the software path.
The arithmetic, rounding, NaN payload handling and order of aliased accesses
are identical in both modes. In software, long packed transforms issue cache
hints 64 vectors ahead, only for rows inside the validated spans. Short bursts,
aligned scalar copies and reductions keep their software paths. The switch
leaves guest atomics, explicit fences, JIT and AOT code generation, cache keys
and iOS ordering unchanged.

Look for `loop-hw-tso` in the exit log. Successful use has positive, equal
`entered` and `restored` counts, zero `denied_threads` and at least one positive
`scalar_elements`, `vector_elements` or `mapped_vectors` count. A capability query alone cannot
establish activation. A workload with no eligible burst can omit this line.

### Compare hardware and software ordering

Create fresh guest executables with Zig and the x86-64 Rosetta control. The
first two suites compile the [same C loops](../tools/perf/loop_copies.c) with
different vector targets. The third covers aligned and skewed assembly copies
and fills. An independent calculation checks the copy and fill digests. The
fourth measures three pointwise transforms and six reductions.

```sh
root=$(mktemp -d "${TMPDIR:-/tmp}/interp-tso.XXXXXXXX")
for suite in copy-sse copy-avx2 transfers float; do
  iterations=1048576
  if [ "$suite" = transfers ]; then iterations=524288; fi
  python3 -B tools/perf/bench_nojit.py --runner "$bin/port-runner" \
    --suite "$suite" --elements 4096 --iterations "$iterations" --samples 5 --runs 1 --oracle \
    --out-root "$root/$suite" || exit 1
done
python3 -B tools/perf/compare_nojit.py --mode hw-tso --runner "$signed" \
  --runs 20 --out-root "$root/paired" "$root"/*/run-*
```

The comparison alternates fresh processes of the same signed binary. Both arms
disable JIT and AOT and keep software ordering checks enabled. Only the hardware
request changes. Each timed hardware process must report a completed transfer
and restoration. Separate audits must agree on guest steps and loop coverage.
The comparison rejects denied, unavailable and unused hardware runs. Ratios are
hardware time divided by software time, with equal weight per case.

For the signed tests, build the runtime test executable with
`cargo test -p x86-runtime --lib --target aarch64-apple-darwin --no-run`.
Sign that executable in a separate copy of the development bundle and run
`PORT_INTERP_HW_TSO=1 "$signed_test" transfer_order_tests hw_tso::tests entitled_maps long_maps_keep hashed_extrema_preserve --include-ignored --test-threads=1`.
These tests cover overlapping buffers, interrupted budgets, register state,
worker threads, nonlocal fault recovery and concurrent message publication.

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
can run four or more operations through [256 fixed ARM64 entries](#wider-scalar-dispatch).
A prefix that ends at a branch, call or return can be as short as one operation.
Each two-byte token selects a row and operands. A final token describes the transfer.
The tokens contain no function pointers. A single jump, direct call or
return can be the next block in a chain. The link validator checks its
marker against the original instruction. Direct calls and short conditional
headers can qualify for both a region and a scalar chain. The region runner
keeps first choice at the outer dispatcher and on a backward JNE to such a
header. This keeps the existing counting loops eligible.

[Branch chaining](../crates/x86-runtime/src/emu/fast/loops/scalar/chain.rs)
checks the guest address, routing epoch, decode slot, stamp and remaining
budget before taking a new edge. Each hit reserves the next prefix and one
additional instruction. A block fill, reset, mode change or new plan
invalidates both kinds of cached link.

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

Eleven frequent memory comparisons have dedicated ARM64 branches. For example,
a load followed by a comparison against a second field at the same base can
use the loaded value directly. The destination must leave that base intact.

```asm
mov r8, qword ptr [rcx + 17]
cmp r8, qword ptr [rcx + 25]
jge at_least
```

The handler checks both addresses in guest order. If the second check fails,
R8 already holds the first load, the old flags survive and execution resumes
at CMP. On success the host branches on the comparison directly. The saved
operands remain available to later x86 flag consumers. Less common cases
can still use the shared condition table.

A call can supply its updated RSP to the callee’s guarded frame setup, and a
run of pops can supply the stack address for a return. A comparison can feed
a [relative jump table](../crates/x86-runtime/src/emu/fast/loops/scalar/dispatch/indexed.rs)
directly, through a zero-extending copy, or past a store. An advanced pointer
can stay live through a guarded byte read and a range check into a following
spill. A leading spill can change the table entry. A trailing spill can
overwrite it only after the signed displacement has been read. To pass the
pointer to that trailing store, the direct link must prove that the counter,
byte load, LEA, MOVSXD and ADD all leave it intact. A failed byte guard
preserves the counter and its flags. A failed trailing store preserves the
completed ADD and resumes at the store.

Once the slot address is ready, the dispatcher can fetch a candidate link
while it reads the displacement. The slot selects a record. Only the live
destination and generation can validate it. A collision or a rewritten
table still takes the ordinary destination check when the key differs.
The pointer proof belongs to one incoming edge. The interpreter never caches
an answer in place of reading guest memory.

Flag-neutral blocks can carry the original comparison operands to a later
Jcc or SETcc. Both check the saved producer before using an inherited
comparison. A partial flag write or variable shift prevents this shortcut.
A final immediate shift can supply a zero or sign test from its result.
For INC and DEC the dispatcher reconstructs the result from the saved input,
so a later move can overwrite the destination and the earlier carry survives.
Bit tests change carry alone. Bit scans and multiplication can override
individual flags. Division declines a zero divisor, an overflowing quotient
or an unsupported high half before writing either result.

[Adjacent operations](../crates/x86-runtime/src/emu/fast/loops/scalar/dispatch/pairs.rs)
can share a dispatch while keeping separate restart points. An IP-relative
address is constant, but each visit still reads current memory. The
[byte handlers](../crates/x86-runtime/src/emu/fast/loops/scalar/dispatch/bytes.rs)
can merge two adjacent bytes while preserving both ordered byte reads and the
intermediate shifted register.

Two sequences common at relative table destinations can also use a
single dispatch. MOVSXD followed by an immediate left shift of the same
64-bit register retains the sign-extended value and count for x86 flags.
For two or three bytes, the signed high byte stays in a host register
through the shifts and full-width ORs. The dispatcher checks the decoded
widths, displacements and register dependencies before choosing a handler.
It still performs each byte read separately, in order. The final read may
overwrite the base. If a guard fails, the interpreter resumes at that load
with every completed register update and the last completed flag producer
intact. The sequence works at any entry, including a cold table target.

Other [shared sequences](../crates/x86-runtime/src/emu/fast/loops/scalar/lookups.rs)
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
The separate `sqlite-order` suite scans three arrangements of the same
integers with one prepared statement. Each SQL `CASE` arm runs equally
often. The position-weighted sum distinguishes the arrangements. An
unexpected sort fails the check.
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

python3 -B tools/perf/bench_nojit.py --suite sqlite-order --oracle --elements 4096 \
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
event counts. With `--sites` it also exports sampled program counters as
offsets in the ARM64 runner. The top frame must match the event address and
the recorded image must match the runner UUID. Samples from other images
still count toward the process totals. Sample counts describe the distribution
of missed branches, with no denominator for a miss rate. Profile the builds
separately from steady-state timing.

```sh
python3 -B tools/perf/profile_nojit_branches.py --runs 4 --sites \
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

## Wider scalar dispatch

On Apple silicon, the opt-in interpreter now selects **256 fixed ARM64
entries in 16 KiB**. The earlier dispatcher used 128 entries in the same
space. Each entry starts on a 64-byte boundary. Only the low eight bits of
the 16-bit token select an entry. The high byte supplies operands. Longer
operations branch to signed code outside the table. All links and counters
remain in writable data.

The dispatcher reserves enough steps for the next prefix and one stopping
instruction when it follows a link. On exit it restores the unused reservation.
A failed guard leaves the first unfinished guest instruction for the outer
interpreter. Single transfers return their extra reservation at entry.

- Local CMP, SUB and TEST producers select width-specific condition handlers.
  Three common compare-and-move pairs use an ARM64 conditional select. Both
  arms of a 32-bit CMOV zero-extend. The original comparison operands stay
  live for later flag consumers, even when the move overwrites an input.
- A relative jump after a leading copy or store has a separate dispatch site.
  The interpreter still reads the current table entry and checks the entire
  guest target. A store that aliases the table completes before that read.
- MOVSXD followed by a 64-bit IMUL with a signed 32-bit factor uses a widening
  multiply. The product fits in 64 bits, so CF and OF clear. A larger factor
  keeps the checked handler.

### SQLite dispatch measurements

On the 4,096-row Windows SQLite guest, the signed interpreter at
`b7a693b16` took **6.18%
less time** than `dbb7692bd` on an M3 Ultra. The ratio to each build's own
warm JIT moved from **7.84× to 7.32×**. The 95% interval for the paired
interpreter time ratio was 0.924–0.946. This comparison used 24 balanced
rounds with the same guest and checked query outputs. Both interpreter
runs retired 488,998,269 guest steps in separate coverage checks.
Background work was present on the host. The scan took 6.21% less time,
the join 6.53% less and grouping 5.48% less.

For each round we took the geometric mean of the scan, join and group
time ratios. Each table entry shows the median across rounds. Each pair
held the machine-code layout fixed. The controls used different builds and the
changes cannot be added together.

| Change in interpreter time | Rounds | 4,096 rows | 8,192 rows `-O3` | 8,192 rows `-Os` |
| --- | ---: | ---: | ---: | ---: |
| Local conditions, relative jumps and immediate stores together | 24 | −1.44% | −1.32% | −1.50% |
| Conditional moves and signed products together | 12 | −2.01% | −1.38% | −1.36% |
| 512 destinations compared with 256 in the same larger image | 14 | +0.66% | +0.76% | +1.24% |

The 512-entry control changed only the width of the bit-field insert at
391 dispatch sites. It took longer on all three workloads. A separate
experiment doubled the entry size to 128 bytes and also took longer.
The standalone 4,096-row comparisons for local conditions and relative
jumps both had 95% intervals spanning zero. Immediate stores accounted
for most of the measurable gain in that group.

A separate instrumented replay of the 4,096-row guest counted 1,412,115
fewer dispatches with the conditional-move and multiply pairs enabled.
Both runs executed 488,998,269 guest steps. These counts measure the
interpreter. They do not measure hardware branch misses or iOS throughput.

## Performance checkpoint

The following results describe the earlier `dbb7692bd` checkpoint.
See [the wider dispatch comparison](#sqlite-dispatch-measurements) for
the change from that baseline.

On the 4,096-row SQLite workload, the opt-in ARM64 interpreter took
**5.44% less time** than the [previous PR head](https://github.com/mweinbach/apple-silicon-port-factory/blob/9a5dd5ca4ad15fc7656c4de927b366916cfaeb50/docs/INTERPRETER_LOOPS.md#performance-checkpoint).
It moved from **8.23× to 7.80× warm JIT time**.
Grouping gained the most at this size, using 7.2% less time.
The interpreter executed the Windows program with JIT and AOT disabled.

These measurements used an Apple M3 Ultra on macOS 27.3. The baseline is
`9a5dd5ca4`. Rebuilding it reproduced the saved `3a27e4440` runner byte for
byte. The final runtime revision is `cb673d913`. The intermediate release at
`6a24a41a2` had the first four changes and the measurement tools. The
last runtime change adds the signed-load sequences. All runners were signed.
The measurements exclude tracing, launch, compilation and cache preparation.

### SQLite versus warm JIT

Zig 0.16.0 compiled SQLite 3.53.2 for Windows x86-64. A sample processes
16,384 rows by repeating a prepared query over an in-memory database.
For each input, 20 balanced rounds rotated four fresh processes, one for
each interpreter and each warm JIT. Both revisions used the same Windows
program and the same saved x86 results.

Each round compares the medians of five samples per query. We give scan,
join and grouping equal weight in a geometric mean of ratios, then take
the median across rounds. Each interpreter has its own JIT denominator.
**1× means parity.** Time saved compares the two interpreters directly. The nominal 95%
intervals for the median use order statistics and assume independent rounds.

| SQLite rows and flag | Previous / JIT | Updated / JIT | Interpreter time saved (95% interval) | Updated JIT / previous JIT |
| --- | ---: | ---: | ---: | ---: |
| 1,024 · `-O2` | 8.57× | 8.06× | 6.0% (5.8% to 6.2%) | 0.999× |
| 4,096 · `-O2` | 8.23× | 7.80× | 5.4% (5.1% to 5.7%) | 0.997× |
| 16,384 · `-O2` | 7.78× | 7.34× | 5.3% (4.8% to 5.6%) | 1.001× |
| 8,192 · `-O3` | 7.90× | 7.50× | 5.0% (4.4% to 5.6%) | 1.001× |
| 8,192 · `-Os` | 8.81× | 8.06× | 8.6% (8.4% to 8.9%) | 1.000× |

The new interpreter used less time in 100 of 100 rounds and 296 of
300 individual query comparisons. It moved closer to its own JIT in 97 of
100 rounds. At 4,096 rows it closed 5.9% of the excess over parity, using
the two median interpreter / JIT ratios. The query breakdown follows.

Times below are medians of all samples in nanoseconds per input row.
The ratios use paired rounds so they can differ from a ratio of these
medians.

| Query at 4,096 rows | Previous | Updated | JIT before | JIT after | Time saved (95% interval) | Updated / JIT | Faster rounds |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Scan | 562.6 | 544.0 | 69.8 | 69.6 | 3.4% (2.8% to 4.3%) | 7.81× | 20 / 20 |
| Join | 2,173.2 | 2,056.1 | 266.4 | 266.0 | 5.5% (4.9% to 5.9%) | 7.73× | 20 / 20 |
| Group | 2,793.0 | 2,588.4 | 328.4 | 328.1 | 7.2% (7.0% to 7.7%) | 7.89× | 20 / 20 |

At 4,096 rows the paired interpreter / JIT ratio fell by 5.1% (95% interval
4.3% to 5.8%). Throughput rose 5.8%. Looking across all five guests,
89 of 100 rounds kept all four processes at the preferred guest address.
Using only those rounds changed time saved by less than 0.08 percentage
points. The main result includes every round.

A separate 20-pair comparison alternated the two interpreters without
interleaving JIT processes. The interpreter took 6.2%, 6.3% and 5.1%
less time at 1,024, 4,096 and 16,384 rows respectively. The 8,192-row
programs took 5.2% less time at `-O3` and 8.6% less at `-Os`.

### JIT controls and earlier checkpoints

The independent JIT comparisons use the same three programs. The second
set reverses the starting order. Each cell shows updated / previous JIT
time with a nominal 95% interval.

| Rows · `-O2` | 20 pairs | 40 pairs, reversed |
| --- | ---: | ---: |
| 1,024 | 0.9986× (0.9972× to 1.0008×) | 1.0017× (0.9975× to 1.0041×) |
| 4,096 | 1.0010× (0.9961× to 1.0027×) | 1.0008× (0.9993× to 1.0023×) |
| 16,384 | 1.0019× (0.9966× to 1.0065×) | 0.9993× (0.9953× to 1.0049×) |

We repeated the four-process comparison against three earlier PR builds.
Each row uses 20 new rounds on the identical 4,096-row program. Each
pair has its own warm JIT controls. Do not compound the savings.

| Earlier runner | Earlier / JIT | Updated / JIT | Interpreter time saved (95% interval) | Updated JIT / earlier JIT |
| --- | ---: | ---: | ---: | ---: |
| [`cf7f1a9d7`](https://github.com/mweinbach/apple-silicon-port-factory/commit/cf7f1a9d775462b88ac93092a4f3d1372fb8326f) | 13.13× | 7.77× | 40.6% (40.6% to 40.8%) | 1.001× |
| [`5680eee4b`](https://github.com/mweinbach/apple-silicon-port-factory/commit/5680eee4b8284e348df52e42beae950532c43e4b) | 11.31× | 7.76× | 31.3% (31.2% to 31.5%) | 1.003× |
| [`c0b52d326`](https://github.com/mweinbach/apple-silicon-port-factory/commit/c0b52d326006b186e0059e7d214ade424398608b) | 9.05× | 7.81× | 14.2% (13.8% to 14.3%) | 0.999× |

Across the five SQLite inputs, time saved against `cf7f1a9d7` ranged
from 39.8% to 52.8%.

### Branches and live registers

A second set of builds counted transitions and operands. The trace and
the register counters came from separate, untimed processes. At the same
load address, the diagnostic builds matched the uninstrumented runner’s
instruction and link totals. The counts cover the entire 4,096-row run.

| Event | Previous | Updated |
| --- | ---: | ---: |
| Guest instructions | 488,998,269 | 488,998,269 |
| Entries from Rust into the scalar ARM64 dispatcher | 1,017,438 | 262,950 |
| Transfers within the ARM64 dispatcher | 90,709,961 | 92,128,326 |
| Evaluations at the shared NZCV branch | 9,240,493 | 4,630,433 |
| Relative jumps reaching the lookup | 5,129,348 | 5,129,348 |
| Relative jumps followed by a cached indirect transfer | 4,929,652 | 4,916,355 |
| Entries selecting a handler with a live operand | 16,380,209 | 16,482,902 |
| Additional live pointers alongside a table index | 0 | 3,759,142 |
| Indirect branches into a scalar handler row | 286,906,616 | 282,923,676 |

The new dispatcher entered from Rust 74.2% less often and used the
shared condition branch 49.9% less often. The paired field load and
compare ran 1,141,661 times. An inherited comparison supplied a SETcc
result 171,838 times. The signed-load sequences removed another 3,746,324
indirect dispatches, taking the total reduction to 1.39%.

On 3,759,142 edges the updated handler kept **two values** live. The byte
that passed the bounds check supplied the table index. Its original base
pointer reached a store after the table read. Those edges already count
toward the 16,482,902 specialized entries. The `-Os` guest stored the
pointer first and used the existing leading-store path instead.

The earlier probe overlaps a candidate link read with the table access.
The proportion of relative jumps followed by a cached indirect transfer
fell slightly, from 96.1% to 95.8%. A slot hit still needs the current
signed displacement, guest destination, generation and budget. A hit never
authorizes reuse of guest memory.

### Signed loads at jump destinations

After 4,916,355 cached relative transfers in the 4,096-row trace, we
observed 759,754 arrivals at a signed dword load followed by a shift and
667,780 at a signed high byte followed by a shift. A shortcut from the
indirect jump to the first load had mixed results. Fusing the full
sequence let every path into the destination use the same optimization.

We counted each dispatch selector in a separate diagnostic build of both
revisions. Relative to `6a24a41a2`, two operations now need one dispatch
for a signed dword, four need one for two bytes, and seven need one for
three bytes. The counts below include all entries. The change in selector
counts accounts for every eliminated indirect dispatch.

| Rows and flag | Dword pairs | Two bytes | Three bytes | Dispatches saved | Time saved, fixed layout | Time saved, release (95% interval) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 1,024 · `-O2` | 732,423 | 325,594 | 318,403 | 3,619,623 | 0.80% | 0.95% (0.41% to 1.28%) |
| 4,096 · `-O2` | 760,391 | 341,183 | 327,064 | 3,746,324 | 0.89% | 0.85% (0.54% to 1.30%) |
| 16,384 · `-O2` | 758,963 | 361,420 | 312,542 | 3,718,475 | 1.03% | 0.54% (0.14% to 1.23%) |
| 8,192 · `-O3` | 769,598 | 351,899 | 325,976 | 3,781,151 | 0.89% | 0.59% (0.19% to 1.15%) |
| 8,192 · `-Os` | 769,205 | 351,895 | 326,026 | 3,781,046 | 0.45% | 0.48% (0.23% to 0.68%) |

In the fixed-layout test, four experimental builds contained the same
handlers. They differed at one instruction in a 37,979,468-byte code
section. Its immediate selected neither sequence, just dwords, just
bytes or both at block preparation. Across 24 balanced rounds per input,
enabling both beat disabling both in 110 of 120 rounds. That measures
the effect of selecting the handlers while holding their placement fixed.

The release uses no experimental switch. The last column compares it
with `6a24a41a2` in 20 alternating pairs. Code placement can differ here.
The signed-load handlers add 352 instruction bytes excluding NOPs and
three indirect branches. The final change beat the intermediate build in
89 of 100 SQLite pairs. All four accompanying compression intervals included
parity. The main comparison includes all changes.

### What changed the timing

Ten rounds rotated five builds through the first four runtime changes.
Each number compares that stage with the same starting build. The figures
include code layout effects. They are cumulative and cannot be added.

| Last change included | 4,096 · `-O2` | 8,192 · `-O3` | 8,192 · `-Os` |
| --- | ---: | ---: | ---: |
| Slot probe and second pointer · `2c1f38626` | 0.993× | 0.998× | 1.005× |
| Direct memory comparisons · `63eea65d5` | 0.975× | 0.981× | 0.980× |
| Saved conditions and result tests · `4226b9b4c` | 0.973× | 0.978× | 0.961× |
| Short calls, returns and region headers · `fe5413c05` | 0.954× | 0.960× | 0.913× |

To isolate the jump-table changes we held changes two through four
constant and ran 16 balanced rounds before adding the signed loads.
Ratios compare each build with one that omits both table changes.
Lower is better.

| SQLite rows and flag | Pointer only | Early lookup only | Both (95% interval) |
| --- | ---: | ---: | ---: |
| 4,096 · `-O2` | 1.013× | 0.998× | 0.9937× (0.9842× to 1.0023×) |
| 8,192 · `-O3` | 1.011× | 0.997× | 0.9928× (0.9859× to 0.9960×) |
| 8,192 · `-Os` | 1.005× | 0.997× | 0.9959× (0.9897× to 1.0000×) |

The combination took 0.63% less time at 4,096 rows, but the interval
includes parity. The pointer alone took 1.32% longer in that comparison.
The `-Os` guest never used the extra pointer, yet changing the handler
layout still moved its timings. These measurements do not establish an
independent speedup from the extra register.

### Branch prediction

The shared condition path compares the saved operands, reads the ARM64
NZCV flags (negative, zero, carry and overflow) and selects a bit from
a truth table. Many different guest
branches use that one host instruction. Frequent fixed comparisons can
instead use their own conditional branch, with separate indirect branches
to enter the next handler on each outcome. This exposes different histories
to the host. The interpreter always uses the actual guest condition.
See the [earlier controlled layout experiment](https://github.com/mweinbach/apple-silicon-port-factory/blob/9a5dd5ca4ad15fc7656c4de927b366916cfaeb50/docs/INTERPRETER_LOOPS.md#branch-prediction),
[Ertl and Gregg on interpreter dispatch](https://jilp.org/vol5/v5paper12.pdf)
and [Apple’s CPU Counters walkthrough](https://developer.apple.com/videos/play/wwdc2025/308/).

Instruments measured the entire user-space process, including startup
and teardown. Each configuration used four alternating pairs of signed
releases. The first counted all and conditional branch misses. The second
counted indirect misses. The categories overlap and the two configurations
ran in separate processes. The table gives medians per process.

| Measured event | Previous | Updated | Change |
| --- | ---: | ---: | ---: |
| Cycles, first configuration | 2,370,996,181.5 | 2,237,244,539 | −5.64% |
| All branch misses | 5,059,051.5 | 4,848,364.5 | −4.16% |
| Conditional branch misses | 3,181,862 | 3,206,096.5 | +0.76% |
| Cycles, second configuration | 2,357,573,478.5 | 2,232,800,098.5 | −5.29% |
| Indirect branch misses | 1,848,791 | 1,631,217.5 | −11.77% |

To attribute a sample to the dispatcher we matched the runner UUID, top
frame and program counter, then decoded the ARM64 instruction at that
offset. We divided the sample count at one site by the total for the same
event inside the scalar dispatcher. This shows where misses occurred.
The captures give no count of correct predictions at the same site.

| Site and event | Previous | Updated |
| --- | ---: | ---: |
| Shared condition, conditional misses | 343 / 751 (45.7%) | 50 / 769 (6.5%) |
| Relative jump, indirect misses | 245 / 597 (41.0%) | 225 / 502 (44.8%) |

The two-field signed comparison accounted for 227 of the 769
conditional-miss samples. The indirect branch after a base-relative byte
load accounted for 68 samples before and 1 after. Changes in these
sample counts and changes in total process events can differ.

Excluding NOPs, the dispatcher grew from 26,872 to 30,816 bytes. The number
of indirect BR instructions rose from 225 to 251. In four separate pairs, Instruments
marked 1 of 1,804 dispatcher samples on the old runner and 2 of 1,923 on the new
one for high latency from the instruction cache. The instruction TLB counts
were 0 and 1. These one-millisecond sample classifications give little precision
about the effect of code size on throughput.

We recorded the entry address within the test image, arrival type and
exit type for every scalar block visit. Before and after signed-load fusion,
the traces matched byte for byte over 295,961,833 visits across the 4,096-row
and both 8,192-row programs. This checks the recorded paths separately
from the register and memory tests.

On the 4,096-row program, eight block entry points changed their first
host handler. Six switched to a signed dword pair, two to a signed byte
sequence. The new rows received exactly the 759,754 and 667,780 cached
arrivals identified by the earlier trace. The predictor model below uses
the final handler assignments.

The 4,096-row program produced 4,630,433 outcomes at the final shared
condition site. A single two-bit saturating counter missed 57.5% of them.
Giving each guest block its own counter reduced that to 5.8%. Selecting
among 16 counters per block by its last four outcomes reduced it to 3.3%.
A 4,096-entry table indexed by the guest address XOR the preceding
12 outcomes missed 2.7%. Each counter started weakly biased toward
fall-through.

The histories helped different branches by very different amounts.
The following replay assigns misses to the block that produced each
shared condition on the 4,096-row release. Changes compare successive
directions at the same block and exclude the first outcome.

| Block ending | Visits | Direction changes | Misses, one counter per block | Misses, four outcomes per block |
| --- | ---: | ---: | ---: | ---: |
| CMP, LEA, JE | 188,912 | 188,889 | 126,774 | 24 |
| JLE alone | 566,449 | 195,993 | 98,957 | 119,955 |
| 64-bit register load, Jcc | 1,860,894 | 7,494 | 3,827 | 340 |
| Other cases | 2,014,178 | 61,233 | 40,235 | 30,606 |

The first row came from one block. The comparison and address calculation
alternated between the two exits on almost every visit. The second row
came from another block that needed a comparison from its predecessor.
Four local outcomes made its predictions worse. Both compiler variants
showed the same pattern, with JNE replacing JE on the size build.
These are modeled misses. Instruments cannot separate guest blocks at
the same host instruction.

Most checks after a 64-bit load followed a few recognizable patterns.
For the 4,096-row guest, 424,121 followed a self-test and load, and
196,555 followed a byte comparison and load. One block accounted for
476,349 more checks. It loaded two qwords from the same base and ran JA
on the incoming flags. Of 476,518 arrivals, 476,267 came from a cached
edge after a 64-bit register comparison and JAE. Only marked conditions
count as checks. For example, entering the block from Rust without a
pending comparison can leave the decision to the ordinary interpreter.

That JA fell through on all 1,437,315 shared checks across the three
programs. This input favored equality. A larger first operand still has
to take the other arm. The [experiment below](#carrying-a-comparison-through-one-or-two-loads)
held the comparison result across the reads. It preserved both original
operands so a failed guard could stop precisely at the second load.

The 4,916,355 cached relative jumps reached 26 different first handler
rows. The most common accounted for 19.2% of arrivals. Always predicting
the last row missed 88.0% of the time. Keeping a last row for each guest
jump site missed 71.7%. Using the preceding three handler rows as context
missed 12.9% across 472 histories. A new history counts as a miss.

The next experiment kept a single record with a full key at each hashed
index. We used the preceding three rows as the key. A missing key counts
as a miss for both predictions. Several guest blocks can share a first
handler.

| Slots | First ARM64 row missed | Exact x86 destination missed |
| --- | ---: | ---: |
| 64 | 19.1% | 25.0% |
| 256 | 13.6% | 20.1% |
| 1,024 | 13.2% | 19.7% |
| 4,096 | 12.9% | 19.4% |
| No evictions | 12.9% | 19.4% |

The intermediate build used 25 rows. Its 256-slot model missed 16.9%
of first rows and 21.7% of guest destinations. Changing handler numbers
changes how the histories collide. These models see only the recorded
events and assign no cost to lookups. They do not describe the M3 Ultra’s
actual predictor. The release interpreter uses no software prediction
table.

### Checking the prediction model against running code

We tried 14 further changes to the intermediate interpreter. Each of the
15 builds ran twice in each position in 30 rounds per program. Every
ordered pair of adjacent builds also occurred twice. The table shows
the change in interpreter time, with negative values indicating less
time. Each row compares with the intermediate release except the last,
which uses the same code layout on both sides. These are exploratory
comparisons with no correction for testing multiple alternatives.

| Experiment | 4,096 · `-O2` | 8,192 · `-O3` | 8,192 · `-Os` |
| --- | ---: | ---: | ---: |
| Select the link address with CSET | +0.86% | +0.67% | +0.81% |
| Read both links and choose with CSEL | +0.36% | +0.11% | +0.39% |
| Fuse a byte load, dword store, TEST and JS | −0.49% | −0.36% | +0.03% |
| Prepare the next row before loads and stores | +0.21% | −0.03% | −0.42% |
| Select the table exit using the preceding handler | +1.15% | +1.06% | +0.61% |
| Select it using three recent handlers | +0.11% | +0.06% | +0.17% |
| Split by current handler vs matched layout | +0.10% | −0.06% | +0.08% |

The last experiment gave the intermediate relative jump two indirect sites.
The steering branch tests bit 5 of the row number, which changes every
32 rows. The signed dispatchers matched byte for byte around one ARM64
instruction. The control used a NOP at the same address as the test-bit
branch. Both versions had the same two BR instructions.

On the 4,096-row replay, the per-site last-row model missed 70.4% of
targets, down from 88.0%. A separate two-bit counter indexed by the
last four steering outcomes missed 17.5% of directions. At least one
prediction missed on 83.7% of jumps. On the Mac, the 95% interval for
the change in time against the matched control was −0.41% to +0.54%.
This split showed no consistent improvement.

For these two experimental builds, Instruments collected
four alternating pairs per event configuration. The NOP and test-bit
versions recorded 2,082,277 and 2,075,951.5 indirect misses per process
respectively, a 0.30% drop. Median cycles rose 0.21% in the conditional
configuration and 0.43% in the indirect configuration. At the two
adjacent BRs the control had 283 and zero indirect-miss samples, while
the split had 248 and two. There was one conditional-miss sample at the
selector. Samples identify instructions. They do not count attempts.
We left the extra branch out.

A separate four-build comparison tested reserving the budget for each
destination on entry and refunding unused steps at a guard. Across eight
balanced rounds on each of the three inputs above, that change alone
added 0.59%, 0.55% and 1.00% to interpreter time respectively. A fused
byte load, store and sign test alone saved 0.21%, 0.72% and 0.19%.
Neither change is enabled.

#### Using the first branch to simplify the second

A common three-way comparison loads a qword, compares it with another
field and branches on signed greater than or equal. When the taken arm
lands directly on a single JLE, that branch can only succeed on equality.
The 4,096-row trace had 566,449 such transfers. Of these, 566,417 used
a warm direct link. A test version compared the two live ARM64 registers
after validating that link and charging the second block. Independent
entries still used the incoming flags. Inverting equality in a disposable
build caused the differential test to fail at a budget of six instructions.

The shared version reused the two JLE dispatch sites and added 24 bytes
to the dispatcher. A second version used separate exits and added 204
bytes. A layout control always skipped the shortcut. It differed from
the shared version at exactly one instruction in the full ARM64 text
section. Each input ran for 30 balanced rounds with all four versions
and a second build of the original dispatcher. Each cell shows the time
saved with a nominal 95% interval. Negative values mean more time.

| SQLite rows and flag | Warm JLE transfers | Shared vs layout control | Shared vs release | Separate vs release |
| --- | ---: | ---: | ---: | ---: |
| 4,096 · `-O2` | 566,417 | 0.06% (−0.09% to 0.18%) | −0.01% (−0.22% to 0.28%) | −0.29% (−0.37% to 0.08%) |
| 8,192 · `-O3` | 619,288 | 0.34% (0.04% to 0.81%) | 0.00% (−0.17% to 0.28%) | 0.26% (−0.17% to 0.47%) |
| 8,192 · `-Os` | 619,240 | 0.44% (0.16% to 0.63%) | 0.68% (0.36% to 1.19%) | 0.56% (0.26% to 0.85%) |

On the size-optimized guest the shared version saved 0.68% against
the release and 0.44% against the matched control. The second build of
the original dispatcher itself used 0.31% less time than the release on
that guest. On the speed-optimized guest, the shortcut saved 0.34%
against the control but tied the release. The 4,096-row workload showed
no clear benefit for either version. These exploratory comparisons
are unadjusted for multiple tests. Neither shortcut is enabled.

#### Choosing the signed byte count at decode time

The release width test accounted for 149 of 769 conditional-miss
samples in the dispatcher. On the 4,096-row run it chose between
341,183 two-byte sequences and 327,064 three-byte sequences. Of those,
a cached relative jump entered the first operation 667,780 times.
Both lengths start in the same ARM64 handler. A separate handler for
each length gives the jump another target to predict.

A two-bit counter replaying only the observed widths missed 47.5% of
decisions. Counters indexed by the previous 12 widths missed 5.1%.
Keeping the guest trace fixed, changing the three-byte handler moved
the 256-slot target model from 13.64% to 19.68% first-row misses.
Those numbers come from simulation. We also ran the split on the M3 Ultra.

For the matched comparison, the entire ARM64 instruction section
differed at one MOV in the decoder. Three-byte sequences used either
the shared handler or a separate handler with a fixed shift. The
two-byte sequence still reached the shift test. A third version used
fixed shifts for both lengths, removed the test and added 56 non-NOP
bytes to the release dispatcher. It changed the code layout.

Each entry shows the time saved and a nominal 95% interval across 30
balanced rounds. The rebuild is a separate build of the release with
an identical dispatcher. Negative savings mean more time.

| SQLite rows and flag | Matched split | Fixed vs release | Fixed vs rebuild |
| --- | ---: | ---: | ---: |
| 4,096 · `-O2` | 0.08% (−0.39% to 0.29%) | −0.31% (−0.61% to −0.12%) | −0.59% (−0.79% to −0.45%) |
| 8,192 · `-O3` | 0.18% (−0.31% to 0.38%) | −0.06% (−0.41% to 0.34%) | −0.20% (−0.38% to 0.02%) |
| 8,192 · `-Os` | −0.02% (−0.15% to 0.42%) | −0.05% (−0.53% to 0.26%) | −0.02% (−0.13% to 0.12%) |

For each configuration, four alternating pairs measured the matched
builds at 4,096 rows. These are whole-process counts.

| Median per process | Shared | Split | Change |
| --- | ---: | ---: | ---: |
| Conditional misses | 3,311,101.5 | 2,901,994 | −12.36% |
| Indirect misses | 1,674,828.5 | 2,007,209 | +19.85% |
| Cycles with conditional sampling | 2,237,602,420.5 | 2,230,344,043.5 | −0.32% |
| Cycles with indirect sampling | 2,226,056,668.5 | 2,223,228,900 | −0.13% |

Inside the dispatcher, conditional-miss samples at the width test went
from 156 of 800 to 0 of 639. Indirect-miss samples at the relative jump
went from 235 of 518 to 357 of 653. These counts show where samples
landed. Estimating a miss rate would also require execution counts.

Each timing interval for the matched split includes zero savings. With
both shifts fixed, the 4,096-row case ran 0.31% slower than the release.
The other two guests showed no clear improvement. The measurements
are consistent with trading fewer direction misses for more indirect
target misses. The counters come from separate launches, so the two
changes cannot be added to predict elapsed time. The release keeps
one handler for both lengths.

#### Carrying a comparison through one or two loads

A 64-bit MOV leaves the x86 flags unchanged, even when it replaces a
register that supplied the comparison. A test build evaluated the
condition early and held one bit in an ARM64 register. It kept the
original inputs for later flag readers. After a failed guard it left
the next read unexecuted. A pair of loads ending in JA could reuse
a verified producer from a preceding block.

On the 4,096-row guest, 620,676 decisions crossed one load and
476,349 crossed two. The 31 blocks accounted for 23.7% of the release build’s
4,630,433 shared checks. Across three guests, the diagnostic build
marked 3,358,474 such decisions. The order of all 295,961,833 block
visits, the entry paths and the recorded branch outcomes matched the
release. The two-load JA always fell through on these inputs. Independent
x86 controls exercised the shortcut in both directions, with 30,608
taken and 3,734 fall-through decisions across warm-up and replay.

The first three columns compare each choice with an otherwise identical
build with both shortcuts disabled. Only one decoder instruction differs
in the ARM64 text section. The last column compares both shortcuts,
compiled without that switch, with the release. This version added 372
non-NOP bytes to the dispatcher. Cells show time saved with nominal 95%
intervals over 42 balanced rounds per input. Negative values mean more time.

| SQLite rows and flag | One load | Two loads | Both | Both vs release |
| --- | ---: | ---: | ---: | ---: |
| 4,096 · `-O2` | 0.22% (0.07% to 0.41%) | 0.08% (−0.07% to 0.30%) | 0.25% (−0.20% to 0.50%) | 0.43% (0.32% to 0.56%) |
| 8,192 · `-O3` | 0.07% (−0.06% to 0.20%) | 0.27% (−0.003% to 0.38%) | 0.06% (−0.06% to 0.29%) | 0.60% (0.33% to 0.82%) |
| 8,192 · `-Os` | 0.03% (−0.19% to 0.25%) | 0.13% (−0.07% to 0.29%) | 0.22% (0.02% to 0.46%) | −0.43% (−0.70% to −0.17%) |

The control with both shortcuts off already saved 0.31% and 0.36% on
the first two inputs and cost 0.52% on the third. The matched comparison
for both shortcuts includes parity on the first two, and the plain
build slowed the size-optimized guest. The release keeps the existing
path. Removing a shared check alone left the dispatch count unchanged.

#### Passing a tested register into the next address calculation

In another experiment, a taken JNE after a 64-bit self-test passed the
tested register into a base-only LEA at the next block. A 32-bit load
could use the same base if LEA left it intact. A fault or guard failure
at the read had to preserve the computed address and TEST flags. The
ordinary entry remained available to all other callers.

At 4,096 rows, 835,681 of 986,526 cached taken exits from
this TEST and JNE handler used the register in LEA. Of these, 409,737
used it again for a load. This removed 1,245,418 indirect transfers,
0.44% of the dispatcher total. Separate marked traces checked the
source and destination of every handoff against the decoded operations.
The three guest paths matched the release, including branch outcomes.
Across the three guests, 2,689,354 LEAs and 1,314,464 reads used the
base. Independent controls took the branch 30,956 times after byte
tests without using the full-width handoff.

A control dispatched both instructions normally. A second version
skipped only the load shortcut. Each differed from the
full version at one ARM64 instruction. The full version added 204 bytes
excluding NOPs and alignment padding. The table shows the time saved
with nominal 95% intervals over 24 balanced rounds per guest.

| SQLite rows and flag | Address | Following load | Both vs control | Both vs release |
| --- | ---: | ---: | ---: | ---: |
| 4,096 · `-O2` | 835,681 | 409,737 | 0.07% (−0.44% to 0.60%) | −0.09% (−0.73% to 0.10%) |
| 8,192 · `-O3` | 926,813 | 452,351 | −0.06% (−0.29% to 0.12%) | −0.01% (−0.30% to 0.35%) |
| 8,192 · `-Os` | 926,860 | 452,376 | −0.12% (−0.40% to 0.54%) | 0.25% (0.03% to 0.50%) |

The full version beat the matched control in 31 of 72 rounds. All of
the matched intervals for the full version, the address alone and
the extra read include parity. The size-optimized guest saved 0.25%
against the release, but even the control saved 0.22%. This extra
handoff stays out. Its dispatch savings cover less than half a percent
of transfers, and it adds work to the other taken exits.

### Varying the order of SQL conditions

The separate `sqlite-order` guest uses one prepared SELECT over three
ranges in the same table. Each scan visits the same 4,096 values with
2,048 on each side of a CASE expression. The position-weighted checksum
distinguishes the three inputs. A separate x86 SQLite probe reported
67,608 VM steps and zero sorts for each scan. The same checks for equal
work passed at every supported size from 256 to 65,536 rows.

Each row below compares interpreter revisions over 20 balanced rounds.
The two JIT processes supply independent denominators.

| Order | Changes of CASE arm | Previous / JIT | Updated / JIT | Time saved (95% interval) | Updated JIT / previous JIT |
| --- | ---: | ---: | ---: | ---: | ---: |
| Ordered | 1 | 8.65× | 8.40× | 2.7% (2.4% to 3.0%) | 1.003× |
| Alternating | 4,095 | 8.63× | 8.39× | 2.9% (2.4% to 3.2%) | 1.001× |
| Permuted | 2,046 | 8.55× | 8.33× | 3.2% (2.0% to 3.5%) | 0.998× |

Both releases matched the saved x86 answers. The five-mode replay of
the updated release recorded 362,596,464 guest instructions per mode.
The three queries visit different pages and run in a fixed order inside a
process. A change of SQL arm does not measure a hardware prediction miss.

### Rebuilds and relocation

Two independent builds of the intermediate release checked code layout effects.
A longer build path changed 748 embedded path references and moved a
data page by 16 KiB. The dispatcher matched byte for byte. The 16 differing
page-address instructions in the surrounding chain function referenced
the same sections and offsets. In another fresh target directory of the
original path length, the entire machine-code sections of both the runner
and verifier matched. The full files had different hashes.

The two builds agreed on the results and instruction counts in 64
additional launches. Since relocating the guest can change cache indices,
we compared detailed dispatch counts at matching guest addresses.
The primary comparisons retain every measured round.

For the final release, another clean build matched the complete machine-code
sections of the measured runner (37,944,952 bytes) and verifier (34,723,188
bytes). The full binaries had different hashes. Embedded strings differed.

### Signed AOT on the same SQLite guest

On the same Mac, the signed static runner used **1.010× JIT time**
across ten alternating pairs. The per-round ratios ranged from 0.992×
to 1.018×. The object held 70,145 blocks and 116,555 direct links in
9,877,640 bytes. All 488,998,269 instructions ran in prelinked code with
zero runtime compilations. Changing the entry bytes invalidated the image
and the control ran 55 FastOps without entering AOT or JIT.

This tests a complete object on macOS. The 7.80× result above measures
the interpreter on its own. It remains the relevant comparison when
prelinked code is unavailable.

```sh
python3 -B tools/perf/bench_static_aot.py --rounds 10 /path/to/sqlite/run-*
```

### Five-mode replay and controls

Across 21 programs and 146 cases, FastOp, the ARM64 prefix, the optimizer,
warm JIT and prewarmed disk AOT all matched the saved x86 results. Each
mode accounted for 6,283,677,375 guest instructions. The disk AOT audits
reported zero runtime compilations. Each mode ran first once in five
rotations. The table includes two more SQLite guests built with different
compiler settings. These rotations are independent of the 20-round comparison.

| SQLite rows and flag | FastOp / interpreter | Interpreter / JIT | Disk AOT / JIT |
| --- | ---: | ---: | ---: |
| 1,024 · `-O2` | 3.50× | 8.03× | 0.968× |
| 4,096 · `-O2` | 3.54× | 7.78× | 0.969× |
| 16,384 · `-O2` | 3.62× | 7.60× | 1.024× |
| 8,192 · `-O3` | 3.58× | 7.47× | 0.976× |
| 8,192 · `-Os` | 3.37× | 7.97× | 0.957× |

Across 91 isolated kernels the interpreter ran 20.92× as fast as
FastOp and used 1.165× JIT time. Every isolated kernel ran within twice JIT time. For
the 4,096-row SQLite guest, specialized paths handled 99.69% of guest
instructions and execution still took 7.78× JIT time.
Entering the optimizer alone does not remove the cost of interpreting
a sequence of short blocks.

Each Zstd 1.6.0 sample decodes 1 MiB of periodic bytes or a stream of 32
symbols. The zlib tests cover Adler-32, CRC-32 and inflate. Ratios below
1× mean less interpreter time. The repeated comparison started with the
updated runner. Each run used independent processes.

| Guest and input | 20 pairs (95% interval) | 40 pairs, reversed (95% interval) | Interpreter / JIT | Disk AOT / JIT |
| --- | ---: | ---: | ---: | ---: |
| Zstd 1 KiB | 0.998× (0.993× to 1.006×) | 1.001× (0.997× to 1.003×) | 8.13× | 0.976× |
| Zstd 4 KiB | 1.000× (0.995× to 1.007×) | 1.001× (0.986× to 1.014×) | 5.77× | 0.962× |
| Zstd 8 KiB | 1.003× (0.993× to 1.009×) | 1.002× (0.997× to 1.012×) | 7.33× | 0.995× |
| Zstd 16 KiB | 1.013× (1.000× to 1.025×) | 0.999× (0.988× to 1.008×) | 6.50× | 1.036× |
| Zstd 64 KiB | 0.984× (0.948× to 1.000×) | 1.011× (0.997× to 1.033×) | 4.38× | 0.990× |
| Zstd 8 KiB · `-O3` | 0.997× (0.990× to 1.007×) | — | 7.39× | 0.991× |
| Zstd 8 KiB · `-Os` | 0.990× (0.975× to 1.007×) | — | 12.72× | 0.987× |
| zlib 4 KiB | 0.994× (0.989× to 0.997×) | 0.989× (0.985× to 0.992×) | 2.88× | 0.988× |
| zlib 16 KiB | 1.001× (0.997× to 1.010×) | 1.004× (0.996× to 1.011×) | 2.39× | 1.004× |

All seven Zstd intervals in the first comparison and all five repeats
included no change. Zstd at 16 KiB took 1.31% longer in the first test
and 0.11% less time on repeat. The 64 KiB result went the other way,
from 1.59% less time to 1.09% more. At 4 KiB, zlib used 0.61% less time
in the first test and 1.06% less on repeat. The two zlib intervals at
16 KiB included no change.

### Verification beyond timing

Fourteen library programs completed 62,644 loop trials with no mismatches.
The verifier skipped 780 trials for memory access. It also exercised
1,082,140 scalar prefixes, 1,500 vector prefixes and 746,938 linked
transfers within ARM64.
Of 50 other Windows modules, 48 contained eligible loops. They completed
2,015,248 loop trials with no mismatches and 688 memory skips. Additional
tests exercised 29,358,198 scalar prefixes, 9,276 vector prefixes and
17,368,845 ARM64 transfers.

The verifier checks instruction charges, resume points, registers and
memory on prepared states. It can exercise a transfer repeatedly. The
counts exclude paths that could not be tested and do not estimate how
often a path executes during gameplay.

In five modes, the previous head and updated release matched both an
independent x86 control and Python calculations. The tests covered the destination registers, the selected
branch and the carry, parity, zero, sign and overflow flags.

- Six byte sequences each used all 65,536 ordered input pairs.
- Twenty-one condition sequences each used 16,384 inputs. They included
  indexed fields, unaligned reads, INC, DEC, shifts, narrow logic
  and IP-relative reads.
- Sixty-four more cases exercised every condition at 8, 16, 32 and 64 bits.
  Each case used 4,096 inputs across four paths into the same block. CMP,
  TEST, SUB and CMP followed by INC supplied different flag states. After
  overwriting both source operands, the program ran two complementary
  SETcc operations and a branch. Parity conditions use the fallback.
- Flipping one expected bit per case exposed all 91 deliberately wrong
  records in both runners. Six table fixtures also checked 16,384 inputs
  each, including unaligned slots, overlapping stores and a changed target.

One driver combining all 64 incoming cases exceeded the default AOT
discovery depth. The audit rejected the previous head and intermediate release after
73 runtime compilations each. Each ran 82,329 of 20,139,505 instructions
in the JIT. At a test depth of 512
instead of 128, prewarming covered all 1,674 blocks. The four independent
width-specific drivers passed at the default depth. Only those drivers
count toward the five-mode result above. No performance measurement used
the combined driver.

The signed-load release also passed eight additional comparison and
store sequences and sixteen signed-load sequences with 16,384 inputs
each. The tests varied displacements and alignments and checked the
registers, branch and defined flags. For multi-bit shifts a subsequent
TEST or logical operation supplied defined flags. All 24 deliberately
wrong checks failed as expected. Seven more programs exercised mutable
relative tables with signed operations at the destinations, including a
shared target reached through different pointer stores. Changing the
last selected slot changed the checksum as required.

Nine further sequences exercised signed and unsigned three-way branches,
including two loads that exchange the compared registers before the
second branch. Both releases matched the x86 control for 16,384 pairs
per program. In both the aligned and unaligned versions, the unsigned
comparison had 7,793 smaller first operands, 934 ties and 7,657 larger
ones. This exercised the JA arm missing from the SQLite trace. Including
warm-up, a separate instrumented run over both JA sites recorded 30,606
taken and 3,730 fall-through outcomes on cached direct entries. Flipping
a destination bit at a different input in each sequence exposed all nine
errors.

Eight more programs tested a pointer across JNE, LEA and a dependent
load. Each used 16,384 inputs, with both null and nonzero outcomes.
The cases included odd addresses, a different base, a destination
that overwrote the base and taken branches after byte tests. Across
these suites, each of the five modes detected all 132 deliberately
incorrect records.

The [protected-page test](../crates/x86-runtime/src/emu/fast/loops/scalar_tests/bytes.rs)
checked 15 placements of the two byte sequences and the dword load.
In a disposable copy we deliberately widened the first byte read to
two bytes, then independently widened the dword read to eight. Both
still passed their ordinary value tests. Each faulted on the first
byte of the protected page. With the original code restored, all three
tests passed. Adding the test left both release executables byte-for-byte
identical.

### Auxiliary carry

A separate check **failed on both revisions** in all five runtime modes.
The runtime does not model the auxiliary carry bit (AF). The probe
subtracts two zero-extended bytes in 32-bit registers. For the first pair,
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

At 4,096 rows, the interpreter still makes 282,923,676 indirect
transfers to scalar handlers. The two-field signed comparison accounts
for 227 of 769 sampled conditional misses. The relative jump accounts
for 225 of 502 sampled indirect misses. Profile the sequences that
follow these two sites, including the cost of the successful checks.

The next optimization should remove several dispatches per entry. Use
the observed destination and a validated link to pick a longer sequence
of address calculations, reads and stores. Keep multiple guest values
live until their last use. Preserve the original entry for other callers,
the order of memory accesses, current table contents and the precise
resume point for each guard or budget exit. Measure whole queries against
both the release and a control with the same code layout. Count hits,
misses and instruction bytes separately.

For Zstd, profile register traffic in the table and refill loops.

Measure representative game scenes, hitches and memory on macOS and
physical iOS hardware before considering a change to defaults. The
interpreter optimizer and the optimizing AOT compiler remain opt-in.
