# Optimizing x86-64 translation on Apple Silicon

Rust decodes the guest program and emits native AArch64. This compiler works on groups of
decoded x86 instructions before emission, then arranges the generated blocks for direct
execution. A small ARM64 kernel can also execute register-only sequences when the runtime falls
back to the interpreter.

## Try it

The three experimental settings default to zero. Use the same compiler settings to prewarm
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
export PORT_AOT=1 PORT_AOT_OPT=1 PORT_JIT_OPT=13 PORT_INTERP_ARM64=0
export PORT_AOT_DIR="$PWD/out/experimental-aot"
runner="${CARGO_TARGET_DIR:-target}/aarch64-apple-darwin/release/port-runner"
"$runner" --pe /path/to/Game.exe --prewarm-aot
PORT_AOT_VERIFY=1 PORT_AOT_STRICT=report "$runner" --pe /path/to/Game.exe
```

Full verification and reporting add overhead. Collect performance measurements in separate
runs with the same code-generation settings. Use a different cache directory for the control
and set all three experimental settings to zero. Measure `PORT_INTERP_ARM64=1` separately
on workloads with substantial interpreter use.

## Implementation plan and current scope

1. **Optimize across blocks.** [Region construction](../crates/x86-runtime/src/emu/jit/region.rs)
   follows direct forward jumps within one readable, executable, non-writable,
   non-discardable PE section. Overlapping sections, unsafe reads, runtime-modified code,
   host targets and per-block budget checks disqualify a join. A region has at most four
   blocks, 32 instruction slots and 12 cloned successor slots. The cost check keeps most
   backedges shared. A short conditional tail may close a simplified loop at its header.

   The pass tracks 32- and 64-bit register constants, removes overwritten definitions when
   the flags are dead and resolves proven forward conditions. Memory accesses, calls,
   partial writes, carry consumers and stack-pointer writes fence simplification. Interior
   jumps keep their guest IP and instruction count. Every original eligible entry is still
   compiled separately. Hook changes invalidate dependent regions and revalidation can
   restore them. Full and light budget modes preserve the charge and resume point of the
   original blocks.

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
   accounting bypass the burst path.

## Verification and promotion

[The verifier](../crates/x86-runtime/src/emu/verify.rs) follows original x86 jumps to compare
a joined AOT entry with the generic interpreter. The JSON field `aot_region_trials` counts
those comparisons. A separate linked pass exercises patched branches and fallthrough.
The verifier skips cases it cannot execute safely. The different mappings in separate processes
can change trial inputs and eligibility, so counts may vary slightly between runs.

[The generated programs](../tools/perf/translator_fixtures.py) check a joined loop, a layout-only
memory loop, both outcomes of a locked compare-and-exchange, unaligned AVX2 memory and a million
indirect guest calls. [The replay check](../tools/perf/verify_translator.py) prewarms these guests
with PC maps and runs fresh strict-fail and report processes. It requires the expected result,
full block verification, exact AOT instruction counts and zero runtime compilations. Switching
off region optimization or flipping any one backend bit must miss the cache and exit 87.
Changing only the interpreter setting must keep the same cache usable. A separate guest
checks 32-bit wrap and zero extension under both interpreter settings with JIT and AOT disabled.

Before changing defaults, compare matching game scenes on the same machine with the same
cache state and settings. Record frame times, CPU profiles, hitches, growth in native code,
fallback counts and any correctness differences. A physical iOS run is still needed to
quantify the interpreter kernel on device.

## Measurements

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
The A64 emitter check covered 556 cases and 1,186 emitted words with Clang and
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
