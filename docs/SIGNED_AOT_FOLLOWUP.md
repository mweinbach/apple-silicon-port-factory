# Signed AOT follow-up for REP MOVSQ, VADDPS and XCHG

> **Archived (`legacy-rust`):** Pre-cutover benchmark measurements recorded against the legacy Rust runtime archived on the deletion-protected `legacy-rust` branch (`archive/legacy-rust` tag).

For the subsequent measurements on a newer translator, see
[Signed AOT against Rosetta 2 on 100 x86-64 loops](SIGNED_AOT_ROSETTA.md).

Signed AOT used 26.8% and 27.1% less time than warm JIT on `rep_movsq_64` in the two full-resolution series. `vaddps_four` and `xchg` matched warm JIT. All three passed the 5% limit in both series and both original single-call recordings.

We built all four modes from [`990730d3a4`](https://github.com/mweinbach/apple-silicon-port-factory/commit/990730d3a47f2fc2f09ebd2e5fad44e5acffe0df) and measured them on an Apple M3 Ultra
running macOS 27.3 (26C5047e) on December 12, 2026. The x86-64 programs,
controls and expected results match the [earlier comparison](SIGNED_AOT_RESULTS.md)
at [`1148ad24ac`](https://github.com/mweinbach/apple-silicon-port-factory/commit/1148ad24ac6275f9a4d940145cb153d987692ca6). The Mac precompiled the x86-64 programs, linked the ARM64
objects into ad hoc signed apps and ran them without runtime code generation.
The loop interpreter and warm JIT used the same ARM64 control binary.
The x86-64 control runner confirmed translation under Rosetta 2.

## Three requested operations

Times below are **nanoseconds per loop trip**, including loop overhead. One trip of
`rep_movsq_64` sets both pointers and the count, then copies eight 64-bit elements.
`vaddps_four` executes four dependent YMM additions. `xchg` moves the value into
a register and exchanges it with memory.

| Operation | Series | Signed AOT | Warm JIT | Interpreter | Rosetta 2 | AOT / warm JIT |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| `rep_movsq_64` | First | 2.4051 | 3.2658 | 24.5452 | 3.2841 | 0.7321 (0.7226–0.7490) |
| `rep_movsq_64` | Repeat | 2.4051 | 3.2658 | 24.2766 | 3.2292 | 0.7288 (0.7200–0.7413) |
| `vaddps_four` | First | 2.9589 | 2.9619 | 38.9218 | 11.4691 | 1.0000 (0.9979–1.0031) |
| `vaddps_four` | Repeat | 2.9589 | 2.9436 | 38.5752 | 11.4645 | 1.0010 (0.9979–1.0104) |
| `xchg` | First | 0.6989 | 0.6989 | 19.4324 | 0.7004 | 1.0011 (0.9978–1.0132) |
| `xchg` | Repeat | 0.6989 | 0.6950 | 19.5438 | 0.7004 | 1.0022 (1.0000–1.0022) |

Ratios below 1 favor signed AOT. Parentheses give sorted ranks 14 and 27 of
40 paired time ratios. We call AOT a match when the upper endpoint is at most
1.05 and faster when it is strictly below 1.00. This continues the earlier
study's criterion. Decisions use unrounded values.

## What changed

- [`699b9c67cf`](https://github.com/mweinbach/apple-silicon-port-factory/commit/699b9c67cf41a1177d71401c6d6c382a876eeba5) expands short constant REP moves and fills in optimized AOT.
  It preserves ordered access and updates pointers and the count after each
  successful store. Dynamic counts and skewed pointers keep their checked loops.
- [`59d4ed3e4f`](https://github.com/mweinbach/apple-silicon-port-factory/commit/59d4ed3e4ff32569ef70e359c72f3817b6aea68a) removes a redundant fence from the optimized memory exchange
  that uses a returning `SWPAL`. The split-access path retains its explicit fence
  after releasing the lock. The [ordering tests](../crates/x86-runtime/tests/litmus/README.md)
  cover a swap with a private location between unrelated stores and loads.
- [`a734ff0fb5`](https://github.com/mweinbach/apple-silicon-port-factory/commit/a734ff0fb5c49ac07602e15f77be878a56077110) batches bounded loops of destructive packed arithmetic in strict
  mode for AOT and JIT. It keeps the guest order and rounding, checks all lanes
  before committing a batch and replays the exact path if a NaN appears.
  At least one ordinary trip remains to publish flags and upper-lane state.

The signed entry for the 64-byte copy contains eight ordered load/store pairs.
The vector inner loop executes sixteen four-lane ARM additions for two guest
trips. The exchange entry retains the returned value and branches to a fenced
slow path for a split access. These checks used the linked `__saot_code` sections.
Across the ten full-resolution apps those sections grew from 172,464 to 174,688
bytes (+1.29%). The section sizes include stubs and internal padding. Space the linker adds
before a section is outside those counts.

### Effect on each execution mode

We separately interleaved the earlier and current builds for 40 balanced rounds
with seed 2612117. Both AOT runners and both warm JIT runners used byte-identical
guest programs for all 29 cases in the three affected families. Each time below
is in ns per loop trip. Negative changes mean less time. The percent changes
use the within-round ratios, which can differ from a ratio of displayed medians.
These comparisons measure complete builds. Other changes on `main`, including
shader code, can affect the host binary layout. The separate placement
experiment below holds both instruction sections fixed.

| Operation | Earlier AOT | New AOT | AOT change | Earlier JIT | New JIT | JIT change |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| `rep_movsq_64` | 3.3451 | 2.4295 | -27.45% | 3.3207 | 3.3573 | +0.18% |
| `vaddps_four` | 6.3529 | 2.9650 | -53.37% | 6.2139 | 2.9619 | -52.29% |
| `xchg` | 1.1177 | 0.7004 | -37.02% | 0.8431 | 0.6989 | -17.71% |

| Operation | New / earlier AOT | New / earlier warm JIT | New AOT / new warm JIT |
| --- | ---: | ---: | ---: |
| `rep_movsq_64` | 0.7255 (0.7168–0.7372) | 1.0018 (0.9928–1.0748) | 0.7231 (0.7200–0.7363) |
| `vaddps_four` | 0.4663 (0.4653–0.5115) | 0.4771 (0.4657–0.5174) | 1.0000 (0.9990–1.0010) |
| `xchg` | 0.6298 (0.6262–0.8285) | 0.8229 (0.6262–0.8312) | 1.0000 (1.0000–1.0022) |

## All four modes across 100 operations

All 100 cases met the 5% criterion in both full-resolution series. The entire interval favored signed AOT over warm JIT on 9 cases in the first series and 9 in the repeat. Signed AOT beat warm JIT in both series on 8 cases and Rosetta 2 in both series on 54 cases. The suite and all ten families passed the rollout check in both series, with no individual regression over its 10% limit.

For each round the following totals sum one **complete call** per operation
at its original trip count, then take the median across rounds. Times are
milliseconds. The two ratios use paired round totals. These synthetic loops
do not measure game performance or compilation and launch costs.

| Series | Signed AOT | Warm JIT | Interpreter | Rosetta 2 | AOT / JIT | AOT / Rosetta |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| First | 25.8164 | 26.0195 | 73.4235 | 36.5570 | 0.9937 (0.9854–0.9966) | 0.7074 (0.7037–0.7096) |
| Repeat | 25.7167 | 25.7626 | 73.0313 | 36.3287 | 0.9965 (0.9938–1.0018) | 0.7086 (0.7044–0.7129) |

For the family table we give every case equal weight. We take the geometric
mean of operation ratios in a round, then report the median across rounds.
Short loops can have much more influence here than in the timed sums above.
The [register loop reductions](../crates/x86-runtime/src/emu/jit/translate/recurrence.rs)
can compute many guest iterations at once. The very small ratios for some
packed operations reflect that whole-loop optimization. Dividing by the
guest trip count gives an average over the original work, so it cannot
estimate the latency of an individual instruction.

| Family | Cases | AOT / JIT first | AOT / JIT repeat | AOT / Rosetta first | AOT / Rosetta repeat |
| --- | ---: | ---: | ---: | ---: | ---: |
| Integer arithmetic | 13 | 1.0008 (0.9994–1.0082) | 1.0058 (0.9925–1.0156) | 0.9479 | 0.9475 |
| Branches and calls | 7 | 0.9763 (0.9699–0.9884) | 0.9736 (0.9685–0.9870) | 1.1414 | 1.1360 |
| Scalar floating point | 8 | 1.0023 (0.9999–1.0075) | 1.0029 (0.9994–1.0191) | 0.0582 | 0.0583 |
| Vector arithmetic | 10 | 0.9581 (0.9546–0.9673) | 0.9801 (0.9547–0.9861) | 0.2794 | 0.2785 |
| Atomics and fences | 7 | 0.9994 (0.9899–1.0044) | 1.0001 (0.9865–1.0092) | 0.9899 | 0.9947 |
| String operations | 6 | 0.8772 (0.8647–0.8868) | 0.8794 (0.8720–0.8909) | 0.9127 | 0.9125 |
| Bit manipulation | 12 | 0.9962 (0.9930–1.0008) | 0.9960 (0.9916–1.0008) | 0.0193 | 0.0193 |
| Vector math | 12 | 0.9995 (0.9943–1.0019) | 1.0025 (0.9941–1.0177) | 0.4317 | 0.4340 |
| Packed integers | 9 | 1.0007 (1.000004–1.0015) | 1.0122 (1.0005–1.0237) | 0.0001 | 0.0001 |
| Loop structure | 16 | 0.9977 (0.9925–1.0081) | 1.0052 (0.9976–1.0145) | 0.6911 | 0.6950 |
| All operations | 100 | 0.9859 (0.9797–0.9907) | 0.9934 (0.9889–0.9976) | 0.1665 | 0.1678 |

### Why we changed code placement

The three requested operations met the target on [`a734ff0fb5`](https://github.com/mweinbach/apple-silicon-port-factory/commit/a734ff0fb5c49ac07602e15f77be878a56077110), but `call_reg`
tripped the individual 10% regression check in both series. We held the host
instructions and the 11,472 bytes of translated code fixed and relinked that
control program 18 times. Repeating the original placement gave an AOT / JIT
ratio of 1.1109. The two 128-byte-aligned placements gave 1.0018 and
1.0012. Several other placements were also fast. The test identified a
placement effect on this Mac without isolating a particular CPU mechanism.

In [`990730d3a4`](https://github.com/mweinbach/apple-silicon-port-factory/commit/990730d3a47f2fc2f09ebd2e5fad44e5acffe0df), the [Mach-O writer](../crates/x86-runtime/src/emu/static_macho.rs)
aligns each module to 128 bytes without adding instructions to the loop.
The test that linked ten modules left 432 bytes between them in total,
or 416 bytes in reverse order. In a separate 40-round comparison to the intermediate build,
signed AOT time for `call_reg` changed by -9.84%
and JIT time by +0.00%. The ratios below come
from the two full-resolution series on each build.

| Build | AOT / JIT first | AOT / JIT repeat |
| --- | ---: | ---: |
| Before alignment | 1.1107 (1.1025–1.1116) | 1.1102 (1.1096–1.1112) |
| Final | 1.0021 (1.0018–1.0141) | 1.0098 (1.0012–1.0320) |

The production builds placed the host-call stub on different pages. Our first
whole-section hash check failed. The linker changed one byte in the stub's
PC-relative `ADRP` instruction to reach the same host function. All 92 bytes
of the `call_reg` entry matched. Before timing, we verified that the two builds
emitted identical unlinked ARM64 code and relocation records for all 14
distinct programs. Relinking the final objects against the earlier host
reproduced all 14 earlier translated sections byte for byte.

All seven additional indirect-call patterns met the 5% limit in both series. These additional cases, the placement
experiments and all direct comparisons are outside the 100-operation totals.

## Original recordings and uncertainty

| Operation | Original first | Original repeat | Widest upper bound¹ |
| --- | ---: | ---: | ---: |
| `rep_movsq_64` | 0.7355 (0.7230–0.7835) | 0.7425 (0.7316–0.7717) | 0.7874 |
| `vaddps_four` | 1.0000 (0.9979–1.0010) | 0.9990 (0.9918–1.0042) | 1.0177 |
| `xchg` | 1.0000 (0.9978–1.0000) | 1.0022 (0.9978–1.0110) | 1.0155 |

¹ The last column takes the largest rank-32 endpoint over all four recordings
of each operation. All 12 target comparisons met the 5% limit
with this wider check. Ranks 9 and 32 give a nominal joint lower coverage
bound of 95.85% for 228 comparisons under independent, identically distributed
rounds. Each series contributes 100 cases, ten families, the entire suite and
these three original single-call cases. The ordinary intervals have about
96.15% nominal coverage per comparison. Host scheduling, clock quantization
and correlation between rounds limit the interpretation of both.

Using the wider intervals across the full study, 86 of 100 cases stayed within the 5% limit in both series. The wider upper endpoints exceeded 1.05 in at least one series for `add64_eight`, `addps`, `addss_eight`, `addss_four`, `addss_parallel`, `bzhi`, `imul64_eight`, `mulps`, `pmovmskb`, `pmulld`, `sqrtsd`, `vpaddd`, `vpmulld`, `vpshufb`. That indicates more uncertainty at this confidence level.

The two series used seeds 125317 and 412139. Each program ran 40 rounds in
balanced launch order across all four modes. A process first warmed up, then
recorded five observations per operation. We took their median, then paired
the two engines within the round. Separate launches checked execution counts.
All ten original programs used the original 100 ns timer. In each single-call run, 12 cases recorded at least one zero-tick interval. We left those readings unresolved. In each full-resolution run the same 23 prespecified short cases
used 4,096 checked calls per observation. We divided by that count. The
remaining 77, including all three requested cases, kept a single call.

### Load on the Mac

Other work ran on the Mac during the tests. About every two seconds we
recorded the system thermal state and CPU counters for the entire machine.
The table gives the median share of non-idle ticks across sample intervals.
These readings include our own work. We retained all rounds and made no
load adjustments.

| Recording | Samples | Median CPU busy | Highest thermal state |
| --- | ---: | ---: | ---: |
| Original 1 | 412 | 71.6% | Nominal |
| Full resolution 1 | 941 | 48.8% | Nominal |
| Original 2 | 413 | 44.4% | Nominal |
| Full resolution 2 | 923 | 41.6% | Nominal |

## Verification

- All 393,600 guest return values matched across the four recordings,
  including warm-ups and audits. The paired build comparison checked another
  28,536. The signed audits recorded zero JIT compilations.
- Strict differential tests covered 637 blocks and 10,192 trials
  on the original programs and 733 blocks and 11,728 trials with
  the longer timers. FastOps, JIT, relocated AOT and linked AOT had no mismatches
  or NaN-payload differences. The supported x86 oracle subset checked 46
  and 46 results with no divergences.
- The [register verifier](../tools/perf/verify_register_loops.py) checked
  1,720,320 output words from 210 programs with 512
  inputs each. The original 180 programs retained their inputs and expected
  words. The additional 30 check packed single and double precision with
  legacy SSE, VEX.128 and VEX.256 instructions. Flipping an expected word
  and changing a signed guest image both triggered their expected controls.
- The measured commit passed 878 runtime tests (17 ignored) and
  2,027 factory tests (239 ignored, including the runtime suite).
  The separately enabled signed cold-launch test, multi-module AOT verification,
  53 harness tests, runner build, iOS library check and repository checks passed.
  ARM64 release builds had no warnings. The Intel build retained the same 50
  diagnostics by file and message as the earlier build.
- All ten original apps passed signed iOS Simulator execution and device-target
  build checks. The stale-image and interpreter controls also passed. No
  physical iPhone or iPad was timed.
- A second build from the measured commit regenerated the guest programs and
  reproduced all 20 signed ARM64 code sections byte for byte. The two timing
  designs together use 14 distinct guest executables.
- The macOS and iOS checks verified the linked section alignment in all
  20 Mac apps and all 20 Simulator and device builds. Two additional macOS
  links loaded the same ten modules in opposite orders. Both runs checked
  the actual alignment, sizes and non-overlap of all ten registered ranges.

## All operation timings

The following tables give **nanoseconds per complete call** for both
full-resolution series. The trip column is the number of loop iterations
per call. The interval is for signed AOT divided by warm JIT.

### First series

| Operation | Trips | Signed AOT | Warm JIT | Interpreter | Rosetta 2 | AOT / JIT | AOT / Rosetta |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `add32` | 131,071 | 36,900.00 | 36,850.00 | 291,800.00 | 36,400.00 | 1.0000 (0.9973–1.0137) | 1.0082 |
| `add64` | 131,071 | 36,900.00 | 36,500.00 | 292,350.00 | 36,400.00 | 1.0027 (1.0000–1.0110) | 1.0082 |
| `xor64` | 131,071 | 36,900.00 | 36,500.00 | 292,750.00 | 36,300.00 | 1.0055 (0.9973–1.0137) | 1.0068 |
| `lea64` | 131,071 | 109,900.00 | 108,650.00 | 152,500.00 | 110,000.00 | 1.0005 (0.9991–1.0129) | 1.0000 |
| `imul64` | 131,071 | 109,900.00 | 108,900.00 | 114,050.00 | 109,900.00 | 1.0005 (0.9991–1.0129) | 1.0000 |
| `rol64` | 131,071 | 36,700.00 | 36,300.00 | 1,451,400.00 | 74,050.00 | 1.0054 (1.0000–1.0138) | 0.4963 |
| `shl64` | 131,071 | 73,300.00 | 73,200.00 | 337,050.00 | 72,550.00 | 1.0014 (0.9945–1.0027) | 1.0014 |
| `bswap64` | 131,071 | 36,700.00 | 36,350.00 | 1,259,400.00 | 36,500.00 | 1.0000 (0.9973–1.0082) | 1.0000 |
| `popcnt64` | 131,071 | 46,750.00 | 46,500.00 | 3,236,800.00 | 36,650.00 | 1.0000 (0.9978–1.0000) | 1.2807 |
| `bsr64` | 131,071 | 55,000.00 | 54,450.00 | 465,800.00 | 40,650.00 | 1.0027 (1.0000–1.0129) | 1.3501 |
| `crc32c` | 131,071 | 109,950.00 | 109,950.00 | 1,617,600.00 | 110,000.00 | 1.0000 (0.9982–1.0084) | 1.0000 |
| `div64` | 131,071 | 5,998,700.00 | 5,947,600.00 | 3,126,300.00 | 12,291,200.00 | 0.9975 (0.9834–1.0116) | 0.4865 |
| `adc64` | 131,071 | 69,450.00 | 69,100.00 | 1,712,950.00 | 58,700.00 | 1.0029 (0.9957–1.0101) | 1.1817 |
| `test_setnz` | 131,071 | 56,400.00 | 56,400.00 | 449,650.00 | 37,050.00 | 1.0018 (1.0000–1.0126) | 1.5223 |
| `test_cmov` | 131,071 | 57,000.00 | 56,500.00 | 450,750.00 | 41,100.00 | 1.0035 (1.0018–1.0142) | 1.3832 |
| `branch_half` | 131,071 | 91,700.00 | 110,000.00 | 60,100.00 | 91,700.00 | 0.8336 (0.8336–0.8444) | 1.0000 |
| `branch_rare` | 131,071 | 82,500.00 | 83,650.00 | 61,000.00 | 83,100.00 | 0.9875 (0.9833–1.0024) | 0.9946 |
| `branch_random` | 131,071 | 369,750.00 | 369,350.00 | 1,134,750.00 | 383,650.00 | 0.9831 (0.9703–1.0305) | 0.9649 |
| `call_direct` | 131,071 | 146,700.00 | 146,600.00 | 47,600.00 | 110,000.00 | 1.0007 (1.0000–1.0117) | 1.3336 |
| `call_reg` | 131,071 | 165,300.00 | 164,900.00 | 47,750.00 | 183,300.00 | 1.0021 (1.0018–1.0141) | 0.9016 |
| `addss` | 131,071 | 5,550.00 | 5,500.00 | 13,100.00 | 100,250.00 | 1.0000 (1.0000–1.0182) | 0.0557 |
| `mulss` | 131,071 | 4,200.00 | 4,200.00 | 15,300.00 | 146,600.00 | 1.0000 (1.0000–1.0000) | 0.0286 |
| `divss` | 131,071 | 6,200.00 | 6,100.00 | 25,600.00 | 293,200.00 | 1.0000 (1.0000–1.0164) | 0.0211 |
| `sqrtss` | 131,071 | 9,800.00 | 9,800.00 | 1,800.00 | 549,300.00 | 1.0000 (1.0000–1.0000) | 0.0178 |
| `addsd` | 131,071 | 5,500.00 | 5,500.00 | 11,100.00 | 99,400.00 | 1.0000 (1.0000–1.0000) | 0.0553 |
| `mulsd` | 131,071 | 76,900.00 | 76,900.00 | 82,200.00 | 146,550.00 | 1.0000 (0.9987–1.0026) | 0.5291 |
| `divsd` | 131,071 | 150,500.00 | 150,400.00 | 163,200.00 | 365,400.00 | 1.0010 (1.0000–1.0013) | 0.4128 |
| `sqrtsd` | 131,071 | 12,000.00 | 12,000.00 | 1,900.00 | 659,200.00 | 1.0000 (1.0000–1.0083) | 0.0182 |
| `paddd` | 131,071 | 5.6519 | 5.6274 | 2,762.22 | 73,869.89 | 1.0043 (1.0000–1.0087) | 0.0001 |
| `pmulld` | 131,071 | 109,900.00 | 109,900.00 | 2,594,850.00 | 109,950.00 | 1.0000 (0.9991–1.0009) | 0.9991 |
| `pshufb` | 131,071 | 73,300.00 | 114,000.00 | 2,550,600.00 | 73,300.00 | 0.6431 (0.6424–0.6477) | 1.0000 |
| `addps` | 131,071 | 97,700.00 | 97,950.00 | 1,573,600.00 | 99,500.00 | 1.000020 (0.9900–1.0174) | 0.9811 |
| `mulps` | 131,071 | 146,500.00 | 146,500.00 | 1,592,450.00 | 146,600.00 | 1.0000 (0.9980–1.0095) | 1.0007 |
| `vpaddd` | 131,071 | 256,650.00 | 256,650.00 | 1,689,050.00 | 346,400.00 | 1.0002 (1.0000–1.0094) | 0.7388 |
| `vpmulld` | 131,071 | 256,600.00 | 256,450.00 | 1,685,550.00 | 358,150.00 | 1.0004 (1.0000–1.0134) | 0.7144 |
| `vpshufb` | 131,071 | 256,600.00 | 256,600.00 | 1,655,250.00 | 378,750.00 | 1.0002 (0.9996–1.0097) | 0.6767 |
| `vaddps` | 131,071 | 97,600.00 | 97,550.00 | 1,945,350.00 | 356,550.00 | 1.0000 (0.9990–1.0021) | 0.2740 |
| `vmulps` | 131,071 | 146,900.00 | 146,900.00 | 1,948,000.00 | 366,100.00 | 1.0000 (0.9986–1.0027) | 0.4006 |
| `lock_add` | 65,535 | 128,300.00 | 128,300.00 | 995,350.00 | 128,400.00 | 1.0000 (1.0000–1.0008) | 0.9992 |
| `lock_xadd` | 65,535 | 128,300.00 | 128,300.00 | 1,121,550.00 | 131,550.00 | 1.0000 (1.0000–1.0000) | 0.9555 |
| `xchg` | 65,535 | 45,800.00 | 45,800.00 | 1,273,500.00 | 45,900.00 | 1.0011 (0.9978–1.0132) | 0.9978 |
| `lock_cmpxchg` | 65,535 | 85,200.00 | 85,200.00 | 1,587,800.00 | 82,900.00 | 1.0000 (1.0000–1.0131) | 1.0241 |
| `lfence` | 65,535 | 27,200.00 | 27,200.00 | 918,850.00 | 27,350.00 | 1.0000 (0.9926–1.0074) | 1.0000 |
| `sfence` | 65,535 | 27,200.00 | 27,200.00 | 918,600.00 | 27,200.00 | 1.0000 (0.9891–1.0110) | 0.9964 |
| `mfence` | 65,535 | 27,200.00 | 27,200.00 | 919,050.00 | 27,500.00 | 1.0000 (0.9891–1.0000) | 0.9964 |
| `rep_movsb_64` | 8,191 | 157,100.00 | 165,050.00 | 200,900.00 | 158,200.00 | 0.9447 (0.8986–0.9851) | 0.9994 |
| `rep_movsq_64` | 8,191 | 19,700.00 | 26,750.00 | 201,050.00 | 26,900.00 | 0.7321 (0.7226–0.7490) | 0.7298 |
| `rep_stosq_64` | 8,191 | 18,200.00 | 27,050.00 | 207,350.00 | 26,850.00 | 0.6697 (0.6619–0.6824) | 0.6728 |
| `rep_movsb_4096` | 8,191 | 10,125,900.00 | 10,191,350.00 | 542,600.00 | 9,512,750.00 | 0.9939 (0.9867–0.9958) | 1.0638 |
| `rep_movsq_4096` | 8,191 | 1,323,500.00 | 1,323,200.00 | 544,800.00 | 1,237,700.00 | 0.9948 (0.9922–1.0006) | 1.0690 |
| `rep_stosq_4096` | 8,191 | 1,237,500.00 | 1,238,200.00 | 429,050.00 | 1,241,250.00 | 0.9947 (0.9880–1.0006) | 0.9950 |
| `andn` | 65,533 | 457.08 | 472.35 | 1,770.68 | 18,518.32 | 0.9679 (0.9534–0.9750) | 0.0247 |
| `tzcnt` | 65,533 | 366.43 | 363.01 | 1,104.53 | 18,496.75 | 1.0074 (0.9965–1.0119) | 0.0198 |
| `blsr` | 65,533 | 407.73 | 409.51 | 1,500.95 | 18,501.43 | 0.9951 (0.9904–1.0015) | 0.0220 |
| `blsi` | 65,533 | 369.91 | 371.85 | 1,507.76 | 18,473.74 | 0.9904 (0.9838–0.9961) | 0.0200 |
| `bextr` | 65,533 | 603.44 | 604.32 | 1,479.70 | 29,813.60 | 0.9975 (0.9943–1.0016) | 0.0202 |
| `bzhi` | 65,533 | 4.0039 | 3.9307 | 1,230.70 | 20,208.39 | 1.0155 (1.0063–1.0186) | 0.0002 |
| `shlx` | 65,533 | 337.74 | 337.70 | 2,159.08 | 18,477.28 | 0.9983 (0.9885–1.0014) | 0.0182 |
| `shrx` | 65,533 | 351.81 | 357.10 | 2,157.82 | 18,533.85 | 0.9868 (0.9833–0.9922) | 0.0190 |
| `rorx` | 65,533 | 444.75 | 439.37 | 3,503.10 | 18,487.55 | 1.0113 (1.0062–1.0174) | 0.0240 |
| `pdep` | 65,533 | 3,822.20 | 3,822.74 | 2,428.21 | 183,961.63 | 1.0023 (0.9947–1.0104) | 0.0208 |
| `pext` | 65,533 | 4,173.06 | 4,193.30 | 2,271.25 | 124,419.09 | 0.9955 (0.9918–1.0012) | 0.0336 |
| `mulx` | 65,533 | 9,613.42 | 9,590.65 | 12,279.82 | 18,559.83 | 1.0010 (0.9987–1.0044) | 0.5180 |
| `dpps` | 65,533 | 74,800.00 | 74,700.00 | 1,910,900.00 | 51,800.00 | 1.0000 (0.9947–1.0027) | 1.4427 |
| `haddps` | 65,533 | 58,700.00 | 58,800.00 | 1,929,600.00 | 52,150.00 | 0.9966 (0.9864–1.0000) | 1.1264 |
| `minmaxps` | 65,533 | 236,150.00 | 236,600.00 | 1,539,500.00 | 128,300.00 | 0.9975 (0.9890–1.0059) | 1.8442 |
| `shufps` | 65,533 | 5.5908 | 5.5908 | 2,074.30 | 36,909.61 | 0.9957 (0.9913–1.0044) | 0.0002 |
| `fma128` | 65,533 | 65,500.00 | 65,500.00 | 802,750.00 | 122,200.00 | 0.9992 (0.9879–1.0015) | 0.5358 |
| `fma256` | 65,533 | 128,300.00 | 128,300.00 | 846,900.00 | 236,150.00 | 0.9996 (0.9868–1.0008) | 0.5430 |
| `vperm2f128` | 65,533 | 128,300.00 | 128,300.00 | 779,250.00 | 105,400.00 | 1.0000 (0.9875–1.0031) | 1.2161 |
| `vpermps` | 65,533 | 128,300.00 | 128,300.00 | 933,250.00 | 199,300.00 | 1.0000 (0.9915–1.0000) | 0.6394 |
| `vblendps` | 65,533 | 128,400.00 | 128,400.00 | 2,044,000.00 | 222,200.00 | 0.9992 (0.9961–1.0062) | 0.5729 |
| `cvt_roundtrip` | 65,533 | 311,100.00 | 311,100.00 | 1,662,250.00 | 219,900.00 | 0.9994 (0.9880–1.0003) | 1.4145 |
| `vcvt_roundtrip` | 65,533 | 368,100.00 | 368,050.00 | 2,389,950.00 | 641,550.00 | 1.0000 (0.9973–1.0049) | 0.5723 |
| `scalar_convert` | 65,533 | 132,100.00 | 132,050.00 | 2,330,650.00 | 148,200.00 | 1.0000 (0.9985–1.0053) | 0.8904 |
| `pshufd` | 65,533 | 5.5908 | 5.5908 | 2,082.03 | 36,906.26 | 1.0000 (0.9957–1.0044) | 0.0002 |
| `palignr` | 65,533 | 5.5908 | 5.5908 | 2,098.03 | 36,923.85 | 1.0000 (1.0000–1.0044) | 0.0002 |
| `pmaddwd` | 65,533 | 5.6396 | 5.6396 | 4,238.56 | 36,995.86 | 1.0000 (1.0000–1.0044) | 0.0002 |
| `pmaddubsw` | 65,533 | 5.6396 | 5.6396 | 4,232.73 | 60,172.13 | 1.0000 (0.9957–1.0000) | 0.0001 |
| `psadbw` | 65,533 | 5.7129 | 5.7373 | 4,173.97 | 37,032.90 | 1.0000 (0.9957–1.0000) | 0.0002 |
| `punpcklbw` | 65,533 | 5.6396 | 5.6396 | 4,315.36 | 36,891.96 | 1.0000 (1.0000–1.0087) | 0.0002 |
| `packuswb` | 65,533 | 5.6396 | 5.6396 | 4,361.39 | 36,960.91 | 1.0000 (1.0000–1.0043) | 0.0002 |
| `pblendw` | 65,533 | 5.6396 | 5.6396 | 4,300.13 | 36,990.42 | 1.0000 (1.0000–1.0043) | 0.0002 |
| `pmovmskb` | 65,533 | 5.6641 | 5.6152 | 4,117.21 | 37,055.21 | 1.0087 (1.0043–1.0087) | 0.0002 |
| `add64_one` | 32,749 | 9,100.00 | 9,100.00 | 31,200.00 | 9,200.00 | 1.0000 (1.0000–1.0110) | 1.0000 |
| `add64_four` | 32,749 | 36,600.00 | 36,600.00 | 140,300.00 | 36,600.00 | 1.0000 (1.0000–1.0110) | 1.0000 |
| `add64_eight` | 32,749 | 73,200.00 | 72,800.00 | 289,300.00 | 73,200.00 | 1.0000 (1.0000–1.0124) | 1.0000 |
| `add64_parallel` | 32,749 | 20,900.00 | 20,750.00 | 206,500.00 | 20,700.00 | 1.0048 (1.0000–1.0146) | 1.0097 |
| `imul64_one` | 32,749 | 27,400.00 | 27,400.00 | 28,800.00 | 27,450.00 | 1.0000 (0.9926–1.0036) | 1.0000 |
| `imul64_four` | 32,749 | 109,800.00 | 109,700.00 | 138,350.00 | 109,900.00 | 1.0000 (0.9991–1.0129) | 1.0000 |
| `imul64_eight` | 32,749 | 219,800.00 | 219,650.00 | 287,450.00 | 219,800.00 | 1.0005 (0.9950–1.0115) | 1.0000 |
| `imul64_parallel` | 32,749 | 58,200.00 | 58,200.00 | 401,000.00 | 54,900.00 | 0.9983 (0.9948–1.0052) | 1.0617 |
| `addss_one` | 32,749 | 2,000.00 | 2,000.00 | 6,200.00 | 25,000.00 | 1.0000 (0.9545–1.0000) | 0.0816 |
| `addss_four` | 32,749 | 101,450.00 | 101,800.00 | 811,050.00 | 99,700.00 | 0.9951 (0.9883–1.0069) | 1.0149 |
| `addss_eight` | 32,749 | 212,850.00 | 212,900.00 | 1,618,900.00 | 196,200.00 | 0.9993 (0.9963–1.0005) | 1.0795 |
| `addss_parallel` | 32,749 | 92,500.00 | 92,500.00 | 1,325,050.00 | 51,000.00 | 0.9989 (0.9968–1.0011) | 1.8137 |
| `vaddps_one` | 32,749 | 24,400.00 | 24,400.00 | 492,950.00 | 89,000.00 | 1.0000 (0.9918–1.0041) | 0.2729 |
| `vaddps_four` | 32,749 | 96,900.00 | 97,000.00 | 1,274,650.00 | 375,600.00 | 1.0000 (0.9979–1.0031) | 0.2578 |
| `vaddps_eight` | 32,749 | 194,350.00 | 194,500.00 | 2,468,000.00 | 759,900.00 | 0.9995 (0.9913–1.0067) | 0.2547 |
| `vaddps_parallel` | 32,749 | 55,200.00 | 55,200.00 | 2,457,550.00 | 58,800.00 | 0.9991 (0.9891–1.0109) | 0.9368 |

### Repeat

| Operation | Trips | Signed AOT | Warm JIT | Interpreter | Rosetta 2 | AOT / JIT | AOT / Rosetta |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `add32` | 131,071 | 36,500.00 | 36,400.00 | 289,750.00 | 36,200.00 | 1.0028 (0.9945–1.0171) | 1.0084 |
| `add64` | 131,071 | 36,400.00 | 36,200.00 | 289,350.00 | 36,300.00 | 1.0055 (1.0000–1.0168) | 1.0069 |
| `xor64` | 131,071 | 36,450.00 | 36,400.00 | 288,900.00 | 36,200.00 | 1.0124 (0.9973–1.0196) | 1.0058 |
| `lea64` | 131,071 | 108,500.00 | 108,500.00 | 150,150.00 | 109,900.00 | 1.0014 (0.9991–1.0192) | 0.9959 |
| `imul64` | 131,071 | 108,500.00 | 108,400.00 | 112,550.00 | 108,500.00 | 1.0014 (0.9981–1.0188) | 1.0005 |
| `rol64` | 131,071 | 36,200.00 | 36,200.00 | 1,441,700.00 | 73,100.00 | 1.0027 (0.9972–1.0201) | 0.4965 |
| `shl64` | 131,071 | 72,350.00 | 72,300.00 | 335,150.00 | 72,450.00 | 1.0117 (1.0000–1.0202) | 1.0014 |
| `bswap64` | 131,071 | 36,250.00 | 36,200.00 | 1,241,750.00 | 36,300.00 | 1.0098 (0.9945–1.0193) | 1.0028 |
| `popcnt64` | 131,071 | 46,400.00 | 46,300.00 | 3,198,450.00 | 36,200.00 | 1.0022 (0.9936–1.0180) | 1.2826 |
| `bsr64` | 131,071 | 54,300.00 | 54,300.00 | 462,350.00 | 40,300.00 | 1.0000 (0.9962–1.0192) | 1.3502 |
| `crc32c` | 131,071 | 108,500.00 | 108,550.00 | 1,589,300.00 | 108,600.00 | 1.0045 (0.9891–1.0202) | 0.9995 |
| `div64` | 131,071 | 5,921,600.00 | 5,916,700.00 | 3,111,700.00 | 12,198,800.00 | 0.9993 (0.9827–1.0164) | 0.4865 |
| `adc64` | 131,071 | 68,700.00 | 68,950.00 | 1,705,000.00 | 58,150.00 | 0.9978 (0.9842–1.0136) | 1.1991 |
| `test_setnz` | 131,071 | 56,300.00 | 55,700.00 | 449,600.00 | 36,850.00 | 1.0027 (1.0000–1.0162) | 1.5136 |
| `test_cmov` | 131,071 | 56,900.00 | 56,300.00 | 449,800.00 | 38,600.00 | 1.0115 (1.0000–1.0197) | 1.4691 |
| `branch_half` | 131,071 | 91,600.00 | 109,650.00 | 60,150.00 | 91,050.00 | 0.8386 (0.8327–0.8520) | 1.0000 |
| `branch_rare` | 131,071 | 82,500.00 | 83,100.00 | 61,250.00 | 82,000.00 | 0.9863 (0.9798–1.0072) | 0.9927 |
| `branch_random` | 131,071 | 367,600.00 | 371,300.00 | 1,135,050.00 | 388,950.00 | 1.0027 (0.9741–1.0088) | 0.9493 |
| `call_direct` | 131,071 | 146,600.00 | 144,700.00 | 47,500.00 | 109,350.00 | 1.0072 (1.0000–1.0233) | 1.3336 |
| `call_reg` | 131,071 | 165,200.00 | 162,800.00 | 47,700.00 | 182,600.00 | 1.0098 (1.0012–1.0320) | 0.9017 |
| `addss` | 131,071 | 5,500.00 | 5,500.00 | 12,900.00 | 98,100.00 | 1.0000 (1.0000–1.0185) | 0.0555 |
| `mulss` | 131,071 | 4,200.00 | 4,150.00 | 15,200.00 | 146,150.00 | 1.0000 (1.0000–1.0244) | 0.0286 |
| `divss` | 131,071 | 6,100.00 | 6,100.00 | 25,400.00 | 293,200.00 | 1.0000 (1.0000–1.0164) | 0.0209 |
| `sqrtss` | 131,071 | 9,700.00 | 9,700.00 | 1,800.00 | 549,800.00 | 1.0103 (1.0000–1.0206) | 0.0178 |
| `addsd` | 131,071 | 5,500.00 | 5,500.00 | 11,000.00 | 97,550.00 | 1.0000 (1.0000–1.0185) | 0.0559 |
| `mulsd` | 131,071 | 76,800.00 | 76,200.00 | 82,000.00 | 146,600.00 | 1.0046 (1.0000–1.0251) | 0.5247 |
| `divsd` | 131,071 | 150,400.00 | 148,500.00 | 163,100.00 | 365,350.00 | 1.0013 (0.9993–1.0303) | 0.4113 |
| `sqrtsd` | 131,071 | 11,900.00 | 11,850.00 | 1,900.00 | 656,300.00 | 1.0084 (1.0000–1.0259) | 0.0182 |
| `paddd` | 131,071 | 5.6396 | 5.4565 | 2,792.68 | 72,420.20 | 1.0176 (1.0043–1.0404) | 0.0001 |
| `pmulld` | 131,071 | 109,900.00 | 108,250.00 | 2,590,400.00 | 108,550.00 | 1.0138 (1.0000–1.0368) | 1.0009 |
| `pshufb` | 131,071 | 73,300.00 | 110,900.00 | 2,491,200.00 | 72,450.00 | 0.6532 (0.6430–0.6670) | 1.0000 |
| `addps` | 131,071 | 97,000.00 | 95,700.00 | 1,570,750.00 | 98,200.00 | 1.0120 (0.9910–1.0347) | 0.9830 |
| `mulps` | 131,071 | 146,500.00 | 142,700.00 | 1,587,250.00 | 144,750.00 | 1.0199 (1.0000–1.0466) | 0.9997 |
| `vpaddd` | 131,071 | 256,500.00 | 252,000.00 | 1,688,200.00 | 344,250.00 | 1.0141 (1.0004–1.0372) | 0.7369 |
| `vpmulld` | 131,071 | 256,350.00 | 253,200.00 | 1,685,150.00 | 355,150.00 | 1.0023 (1.0000–1.0138) | 0.7174 |
| `vpshufb` | 131,071 | 256,050.00 | 251,950.00 | 1,651,400.00 | 379,100.00 | 1.0139 (1.0000–1.0239) | 0.6750 |
| `vaddps` | 131,071 | 96,600.00 | 96,250.00 | 1,942,300.00 | 356,400.00 | 1.0072 (0.9990–1.0309) | 0.2730 |
| `vmulps` | 131,071 | 146,900.00 | 145,000.00 | 1,958,350.00 | 365,650.00 | 1.0131 (1.0000–1.0233) | 0.4005 |
| `lock_add` | 65,535 | 128,300.00 | 128,300.00 | 1,000,950.00 | 128,300.00 | 1.0000 (0.9969–1.0086) | 0.9953 |
| `lock_xadd` | 65,535 | 128,300.00 | 128,300.00 | 1,111,850.00 | 129,950.00 | 1.0000 (0.9969–1.0008) | 0.9784 |
| `xchg` | 65,535 | 45,800.00 | 45,550.00 | 1,280,800.00 | 45,900.00 | 1.0022 (1.0000–1.0022) | 0.9978 |
| `lock_cmpxchg` | 65,535 | 85,200.00 | 84,700.00 | 1,617,950.00 | 82,900.00 | 1.0000 (0.9988–1.0012) | 1.0259 |
| `lfence` | 65,535 | 27,200.00 | 27,200.00 | 917,000.00 | 26,950.00 | 1.0000 (0.9892–1.0110) | 0.9964 |
| `sfence` | 65,535 | 27,100.00 | 27,150.00 | 915,500.00 | 27,200.00 | 1.0000 (0.9855–1.0073) | 1.0000 |
| `mfence` | 65,535 | 27,150.00 | 27,200.00 | 918,450.00 | 27,500.00 | 1.0018 (0.9927–1.0110) | 1.0000 |
| `rep_movsb_64` | 8,191 | 157,050.00 | 162,800.00 | 200,850.00 | 156,400.00 | 0.9704 (0.9392–0.9861) | 1.0073 |
| `rep_movsq_64` | 8,191 | 19,700.00 | 26,750.00 | 198,850.00 | 26,450.00 | 0.7288 (0.7200–0.7413) | 0.7444 |
| `rep_stosq_64` | 8,191 | 18,200.00 | 26,650.00 | 203,850.00 | 26,600.00 | 0.6810 (0.6641–0.6935) | 0.6761 |
| `rep_movsb_4096` | 8,191 | 10,092,750.00 | 10,105,950.00 | 539,650.00 | 9,444,900.00 | 0.9991 (0.9936–1.0063) | 1.0673 |
| `rep_movsq_4096` | 8,191 | 1,315,950.00 | 1,323,400.00 | 540,600.00 | 1,229,350.00 | 0.9927 (0.9840–0.9999) | 1.0672 |
| `rep_stosq_4096` | 8,191 | 1,229,250.00 | 1,235,850.00 | 428,550.00 | 1,235,500.00 | 0.9961 (0.9842–1.0045) | 0.9957 |
| `andn` | 65,533 | 456.23 | 471.72 | 1,772.83 | 18,258.39 | 0.9691 (0.9569–0.9845) | 0.0249 |
| `tzcnt` | 65,533 | 364.23 | 361.63 | 1,093.32 | 18,353.56 | 1.0066 (1.0026–1.0189) | 0.0199 |
| `blsr` | 65,533 | 405.03 | 406.60 | 1,491.54 | 18,346.77 | 0.9970 (0.9857–1.0129) | 0.0222 |
| `blsi` | 65,533 | 363.87 | 369.71 | 1,492.08 | 18,297.63 | 0.9897 (0.9802–0.9959) | 0.0199 |
| `bextr` | 65,533 | 600.74 | 603.16 | 1,471.06 | 29,643.68 | 1.0025 (0.9911–1.0154) | 0.0203 |
| `bzhi` | 65,533 | 3.9551 | 3.9062 | 1,223.28 | 20,114.36 | 1.0217 (1.0061–1.0385) | 0.0002 |
| `shlx` | 65,533 | 334.27 | 336.28 | 2,144.78 | 18,311.22 | 0.9980 (0.9884–1.0094) | 0.0183 |
| `shrx` | 65,533 | 348.29 | 356.95 | 2,138.75 | 18,245.52 | 0.9759 (0.9657–0.9908) | 0.0190 |
| `rorx` | 65,533 | 439.99 | 436.61 | 3,476.12 | 18,323.14 | 1.0100 (1.0031–1.0153) | 0.0242 |
| `pdep` | 65,533 | 3,796.47 | 3,774.91 | 2,412.45 | 183,225.81 | 1.0015 (0.9972–1.0087) | 0.0208 |
| `pext` | 65,533 | 4,151.29 | 4,148.67 | 2,247.39 | 123,725.35 | 0.9993 (0.9961–1.0089) | 0.0336 |
| `mulx` | 65,533 | 9,513.55 | 9,520.19 | 12,179.25 | 18,446.77 | 1.0021 (0.9965–1.0045) | 0.5169 |
| `dpps` | 65,533 | 74,000.00 | 73,800.00 | 1,892,450.00 | 51,050.00 | 1.0013 (0.9973–1.0207) | 1.4490 |
| `haddps` | 65,533 | 58,250.00 | 58,000.00 | 1,901,750.00 | 51,100.00 | 1.0095 (0.9983–1.0193) | 1.1297 |
| `minmaxps` | 65,533 | 235,550.00 | 234,750.00 | 1,537,650.00 | 127,400.00 | 1.0034 (0.9956–1.0128) | 1.8532 |
| `shufps` | 65,533 | 5.5420 | 5.5176 | 2,046.56 | 36,338.40 | 1.0000 (1.0000–1.0132) | 0.0002 |
| `fma128` | 65,533 | 64,700.00 | 64,700.00 | 799,050.00 | 120,550.00 | 1.0000 (0.9908–1.0124) | 0.5367 |
| `fma256` | 65,533 | 127,250.00 | 126,600.00 | 844,350.00 | 234,600.00 | 1.0020 (0.9984–1.0142) | 0.5432 |
| `vperm2f128` | 65,533 | 126,700.00 | 126,600.00 | 770,600.00 | 104,000.00 | 1.0000 (0.9961–1.0174) | 1.2276 |
| `vpermps` | 65,533 | 128,250.00 | 126,600.00 | 924,450.00 | 196,450.00 | 1.0028 (1.0000–1.0191) | 0.6528 |
| `vblendps` | 65,533 | 128,350.00 | 127,000.00 | 2,032,200.00 | 219,900.00 | 1.0004 (0.9969–1.0126) | 0.5807 |
| `cvt_roundtrip` | 65,533 | 310,350.00 | 309,400.00 | 1,652,200.00 | 217,000.00 | 1.0000 (0.9901–1.0098) | 1.4164 |
| `vcvt_roundtrip` | 65,533 | 366,800.00 | 365,150.00 | 2,357,700.00 | 641,600.00 | 1.0027 (0.9932–1.0151) | 0.5702 |
| `scalar_convert` | 65,533 | 130,800.00 | 130,400.00 | 2,359,800.00 | 146,500.00 | 1.0004 (0.9894–1.0123) | 0.8898 |
| `pshufd` | 65,533 | 5.5908 | 5.5176 | 2,042.21 | 36,463.15 | 1.0066 (1.0000–1.0178) | 0.0002 |
| `palignr` | 65,533 | 5.5908 | 5.5176 | 2,064.87 | 36,323.19 | 1.0088 (1.0000–1.0315) | 0.0002 |
| `pmaddwd` | 65,533 | 5.6396 | 5.5664 | 4,188.50 | 36,468.15 | 1.0044 (1.0000–1.0176) | 0.0002 |
| `pmaddubsw` | 65,533 | 5.6396 | 5.5664 | 4,216.69 | 59,866.93 | 1.0088 (1.0000–1.0175) | 0.0001 |
| `psadbw` | 65,533 | 5.7129 | 5.6641 | 4,152.42 | 36,603.87 | 1.0065 (0.9957–1.0130) | 0.0002 |
| `punpcklbw` | 65,533 | 5.6396 | 5.5664 | 4,321.09 | 36,495.54 | 1.0132 (1.0000–1.0176) | 0.0002 |
| `packuswb` | 65,533 | 5.6396 | 5.5664 | 4,322.20 | 36,559.23 | 1.0088 (1.0000–1.0176) | 0.0002 |
| `pblendw` | 65,533 | 5.6396 | 5.5664 | 4,231.82 | 36,659.27 | 1.0109 (1.0000–1.0176) | 0.0002 |
| `pmovmskb` | 65,533 | 5.6641 | 5.5664 | 4,074.66 | 36,871.56 | 1.0134 (1.0043–1.0220) | 0.0002 |
| `add64_one` | 32,749 | 9,100.00 | 9,100.00 | 30,150.00 | 9,200.00 | 1.0000 (1.0000–1.0111) | 1.0000 |
| `add64_four` | 32,749 | 36,400.00 | 36,200.00 | 138,850.00 | 36,200.00 | 1.0000 (0.9973–1.0139) | 1.0097 |
| `add64_eight` | 32,749 | 73,200.00 | 72,900.00 | 288,050.00 | 72,400.00 | 1.0014 (0.9986–1.0139) | 1.0124 |
| `add64_parallel` | 32,749 | 20,700.00 | 20,600.00 | 204,300.00 | 20,450.00 | 1.0048 (0.9952–1.0146) | 1.0171 |
| `imul64_one` | 32,749 | 27,100.00 | 27,100.00 | 28,450.00 | 27,200.00 | 1.0000 (1.0000–1.0148) | 1.0000 |
| `imul64_four` | 32,749 | 109,850.00 | 108,400.00 | 137,400.00 | 108,500.00 | 1.0009 (1.0000–1.0148) | 1.0069 |
| `imul64_eight` | 32,749 | 218,950.00 | 216,900.00 | 285,000.00 | 216,900.00 | 1.0027 (0.9995–1.0306) | 1.0018 |
| `imul64_parallel` | 32,749 | 57,950.00 | 57,650.00 | 401,050.00 | 54,300.00 | 1.0043 (0.9983–1.0194) | 1.0654 |
| `addss_one` | 32,749 | 2,000.00 | 2,000.00 | 5,700.00 | 24,750.00 | 1.0000 (1.0000–1.0500) | 0.0813 |
| `addss_four` | 32,749 | 101,350.00 | 101,200.00 | 811,050.00 | 98,750.00 | 1.0051 (0.9961–1.0148) | 1.0253 |
| `addss_eight` | 32,749 | 211,000.00 | 211,200.00 | 1,615,650.00 | 195,300.00 | 1.0009 (0.9995–1.0143) | 1.0743 |
| `addss_parallel` | 32,749 | 91,400.00 | 91,300.00 | 1,310,100.00 | 50,400.00 | 1.0043 (1.0000–1.0171) | 1.8188 |
| `vaddps_one` | 32,749 | 24,100.00 | 24,100.00 | 488,500.00 | 88,000.00 | 1.0000 (1.0000–1.0124) | 0.2740 |
| `vaddps_four` | 32,749 | 96,900.00 | 96,400.00 | 1,263,300.00 | 375,450.00 | 1.0010 (0.9979–1.0104) | 0.2584 |
| `vaddps_eight` | 32,749 | 194,400.00 | 194,050.00 | 2,449,650.00 | 753,950.00 | 1.0077 (1.0000–1.0151) | 0.2565 |
| `vaddps_parallel` | 32,749 | 55,200.00 | 54,700.00 | 2,459,250.00 | 58,850.00 | 1.0045 (0.9982–1.0128) | 0.9245 |
