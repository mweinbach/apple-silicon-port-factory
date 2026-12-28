# Signed AOT across 100 x86-64 loops

> **Archived (`legacy-rust`):** Pre-cutover benchmark measurements recorded against the legacy Rust runtime archived on the deletion-protected `legacy-rust` branch (`archive/legacy-rust` tag).

See the [follow-up run](SIGNED_AOT_FOLLOWUP.md) for the same 100 operations
after the REP transfer, packed floating-point and memory exchange changes.
The results below describe the earlier build used for comparison.

On December 12, 2026, we compared four execution modes on an Apple M3 Ultra running
macOS 27.3 (26C5047e). The ARM64 and x86-64 runners came from
[`1148ad24ac`](https://github.com/mweinbach/apple-silicon-port-factory/commit/1148ad24ac6275f9a4d940145cb153d987692ca6).
The Mac precompiled the x86 programs and linked the ARM64 objects into ad hoc signed apps.
Warm JIT and the loop interpreter used the same ARM64 control runner. The x86-64 runner
confirmed execution through Rosetta 2.

Signed AOT met the 5% warm JIT target for all nine packed integer loops, BZHI and the indirect register call in both 40-round series.
The packed group, BZHI and the indirect register call took slightly more
time than warm JIT, with paired median differences under 1.3% in both runs.
Across all 100 loops the sum of the AOT times was lower in both runs.

## Warm JIT comparison

Each ratio divides signed AOT time by warm JIT time. Values below one favor AOT.
Parentheses give ranks 14 and 27 of the 40 paired rounds. That range has nominal
96.15% coverage for the median under independent continuous observations, per comparison.
We classify an upper bound at or below 1.05 as meeting the target and an upper bound
below 1 as faster. The main tables report individual intervals.

| Workload | First series | Independent repeat |
| --- | ---: | ---: |
| All 100 cases | 0.9966 (0.9943–1.0027) | 0.9964 (0.9939–0.9992) |
| Packed integers | 1.0012 (1.0005–1.0132) | 1.0005 (1.0000–1.0015) |
| BZHI | 1.0062 (1.0062–1.0125) | 1.0123 (1.0061–1.0124) |
| Indirect register call | 1.0018 (1.0012–1.0141) | 1.0012 (1.0006–1.0018) |
| Integer arithmetic | 0.9993 (0.9969–1.0065) | 0.9934 (0.9920–0.9962) |
| Branches and calls | 0.9748 (0.9672–0.9775) | 0.9686 (0.9651–0.9732) |
| Scalar floating point | 1.0023 (0.9982–1.0077) | 0.9998 (0.9956–1.0032) |
| Vector arithmetic | 1.0016 (0.9964–1.0073) | 1.0016 (0.9990–1.0039) |
| Atomics and fences | 0.9975 (0.9711–1.0057) | 1.0021 (0.9991–1.0156) |
| String operations | 1.0016 (0.9951–1.0085) | 0.9995 (0.9939–1.0057) |
| Bit manipulation | 0.9955 (0.9937–0.9978) | 0.9952 (0.9932–0.9960) |
| Vector math | 1.0018 (0.9941–1.0055) | 1.0013 (0.9993–1.0062) |
| Loop structure | 1.0020 (0.9971–1.0074) | 1.0035 (0.9974–1.0095) |

All ten families passed in both series. Individually, 98 of 100 cases passed
in the first series and 97 in the repeat. The intervals for `rep_movsq_64` and
`vaddps_four` crossed the 5% limit in both series. The interval for `xchg`
crossed it in the repeat. No case had a lower bound above that limit.

Against Rosetta 2, signed AOT had an upper bound below 1 on 52 of 100 cases
in each series. These included all 29 packed integer, bit manipulation and
scalar floating-point cases, plus the indirect register call.

For a group, take the geometric mean of the per-case time ratios in each round,
then the median of the 40 rounds. Each case has equal weight. As a separate measure,
the table below sums **one full loop call per case** within each round. The four times
are medians in milliseconds. Ratios are medians of paired sums.

| Series | Signed AOT | Warm JIT | Interpreter | Rosetta 2 | AOT / JIT | AOT / Rosetta |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| First | 26.1409 | 26.4773 | 73.0412 | 36.1119 | 0.9893 | 0.7235 |
| Repeat | 26.2201 | 26.5804 | 73.1973 | 36.2701 | 0.9862 | 0.7240 |

After the first series, we added a sensitivity check using ranks 9 and 32 for
224 AOT / JIT comparisons across both series. Each series contributes the 100 cases,
ten families, the suite and the indirect call in the original recording. Under
independent, identically distributed continuous rounds, the Bonferroni bound
gives at least 95.9% simultaneous coverage. The wider upper bounds met the 5%
limit for 22 of 22 requested case comparisons. The largest was 1.0220.

### Change from the previous build

A separate 40-round comparison used the same three programs for 28 cases on
[`48c58ff40d`](https://github.com/mweinbach/apple-silicon-port-factory/commit/48c58ff40d33109ae0e5e561baec85af121edd3b)
and `1148ad24ac`. The last two columns show the time of each final engine divided by
its own previous time. The shared ARM64 code generator can speed up both engines
without materially changing their relative performance.

With longer timing windows, packed integers and BZHI already met the margin on
the earlier build. From that baseline, AOT time fell
98.52% for the packed group and 99.24% for BZHI. Both engines benefited.
The indirect call was 12.52% behind warm JIT before the changes. It was
0.19% behind afterward, with 10.02% less AOT time than before.

| Workload | Earlier AOT / JIT | Final AOT / JIT | AOT after / before | JIT after / before |
| --- | ---: | ---: | ---: | ---: |
| Nine packed integer loops | 0.9865 | 1.0020 | 0.01485 | 0.01454 |
| BZHI | 0.9985 | 1.0125 | 0.00763 | 0.00754 |
| Indirect register call | 1.1252 | 1.0019 | 0.8998 | 1.0000 |

For eligible register loops, the translator can multiply a packed value by
the trip count, combine byte rotations or sum a range of BZHI masks without
executing each iteration separately.
The [reduction code](../crates/x86-runtime/src/emu/jit/translate/recurrence.rs)
limits the group to the remaining instruction budget and retains an ordinary
iteration for live register and flag updates. These whole-loop savings cannot
be interpreted as the latency of one instruction. For indirect calls with a
return stack, signed code can return to an adjacent block and check a second
cached target only when the first misses.

## Other inputs and call targets

The interpreter was fastest on the fixed-target `call_reg` loop. Its
[leaf-call path](../crates/x86-runtime/src/emu/fast/loops/region.rs) can
combine multiple iterations while checking the guest stack on each return.

We also tested seven other call patterns, separately from the 100 cases.
All seven met the 5% warm JIT target in both series. With two alternating
targets, AOT took 22.8% and 23.1% less time than warm JIT for a register call
and 17.9% and 18.9% less for a memory call. Rosetta led AOT for nested
calls and the four-target memory case in both series.

Another 29 loops update their inputs as they run. We tested each
at its original length and at 32 trips. Including the seven call patterns,
28 of 65 additional cases met the 5% margin on the first run. The other
37 were inconclusive. We kept all of those observations. A repeat with the
same apps in a different balanced order passed 65 of 65. A third check on
the 58 changing-input cases used 16 times as many calls between clock reads
and passed 58 of 58. These exploratory checks are separate from the main
results. The table gives AOT / warm JIT with the same 40-round intervals.

| Additional workload | First | Repeat | Longer timer |
| --- | ---: | ---: | ---: |
| Changing inputs · packed integers | 1.0130 (1.0024–1.0571) | 1.0085 (1.0011–1.0142) | 1.0010 (0.9992–1.0032) |
| Changing inputs · BZHI | 1.0131 (1.0043–1.0900) | 1.0108 (1.0000–1.0175) | 0.9996 (0.9952–1.0056) |
| 32 trips · packed integers | 1.0149 (1.0060–1.0903) | 0.9983 (0.9965–1.0080) | 0.9966 (0.9930–1.0007) |
| 32 trips · BZHI | 1.0076 (1.0038–1.0152) | 1.0040 (1.0038–1.0076) | 1.0087 (1.0038–1.0143) |

## How the timing works

Each series uses 40 rounds with balanced engine positions and ordered pairs.
The first seed is 125317 and the second is 412139. A fresh process runs one warm-up
and five timed observations of each case. We compare the medians within the same round.
Process startup, translation before entry and warm-up are outside the timed intervals.
The measurements cover synthetic loops in steady state. They do not predict game frame
rate, performance on a physical iPhone or cost on a miss in the signed code.

Both series were recorded with the original ten Windows programs, then repeated with
longer timing regions. The guest clock has 100 ns ticks. In each original
series, 12 cases had at least one timed sample below the clock resolution.
We left the original time and related ratios blank for any affected engine.
As a separate sensitivity check, we allowed one tick in either direction
per case, with zero as the minimum.
On the original binaries the resulting range for the median paired AOT / JIT
ratio of summed times was 0.9905–0.9919 in the first series and 0.9821–0.9835
in the repeat. These ranges cover clock quantization alone.

For the four-way table, we timed 23 kernels in batches of 4,096 calls each.
These were the nine packed integer kernels, all twelve bit manipulation
kernels, PADDD and SHUFPS. The guest checks every returned
value. Timing includes those checks. The other 77 kernels still run once per sample.
All 43 kernel bodies in the four relinked guests match their original disassembly.
The other six guest binaries are byte-identical.

The launch audits counted 201,125,124 and 170,884,025,986 logical guest instructions
for the original and extended designs respectively. All executed through signed code
in the AOT audits with zero runtime compilations. Changed guests had to miss the
signed image. A separate [register check](../tools/perf/verify_register_loops.py)
compared 1,474,560 output words per execution path with an x86-64 reference.
The [block verifier](DIAGNOSTICS.md) found zero differences in 10,192 trials on the
original programs and 11,728 on the extended versions. The iOS Simulator matched
600 results on the ten original programs. The device-target builds were signed
and verified without running them on hardware. A separate clean build
reproduced the signed ARM64 translation bytes for all 27 distinct guest
programs in the main and additional tests.

To repeat the register check independently on an Apple Silicon Mac with Rosetta,
Zig and the Xcode command-line tools, run the following from the repository root.

```sh
python3 -B tools/perf/verify_register_loops.py --out-root out/register-verification --seed 712545 --trials 512
```

## Recorded measurements

The separate evidence archive `Apple-Silicon-100-ops-1148ad24ac.zip` contains
the x86 assembly, clock readings, results and rebuild scripts. Its
SHA-256 digest is `6d9adae9abdb8b78cbbcf4a8b8f41ad3b74acd991ef0b982d53e6746cae4a32d`. To check a copy, run
`python3 -B verify.py` from the extracted directory. The check uses the
Python standard library and works offline.

## All 100 operations

Times are **nanoseconds per complete call** from the first extended series,
normalized by calls per sample. Each ratio compares signed AOT with warm JIT.
The interval is computed from the paired observations, so the reported ratio can differ
from the ratio of the individual time columns. Each table preserves guest order.

### Integer arithmetic

| Case | Trips | Signed AOT | Warm JIT | Interpreter | Rosetta 2 | First AOT / JIT | Repeat AOT / JIT |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `add32` | 131,071 | 36,500.0 | 36,500.0 | 288,900.0 | 36,300.0 | 1.0014 (0.9973–1.0055) | 0.9987 (0.9973–1.0000) |
| `add64` | 131,071 | 36,400.0 | 36,400.0 | 288,550.0 | 36,200.0 | 1.0027 (0.9973–1.0137) | 1.0000 (0.9973–1.0000) |
| `xor64` | 131,071 | 36,500.0 | 36,400.0 | 289,050.0 | 36,300.0 | 1.0027 (1.0000–1.0137) | 1.0000 (0.9973–1.0000) |
| `lea64` | 131,071 | 108,500.0 | 108,500.0 | 150,200.0 | 108,600.0 | 1.0027 (1.0000–1.0138) | 1.0000 (0.9991–1.0000) |
| `imul64` | 131,071 | 108,550.0 | 108,500.0 | 112,450.0 | 108,500.0 | 1.0009 (1.0000–1.0138) | 1.0000 (0.9991–1.0009) |
| `rol64` | 131,071 | 36,300.0 | 36,200.0 | 1,435,800.0 | 73,150.0 | 1.0028 (1.0000–1.0112) | 1.0000 (1.0000–1.0027) |
| `shl64` | 131,071 | 72,400.0 | 72,300.0 | 341,700.0 | 72,400.0 | 1.0007 (0.9986–1.0043) | 1.0000 (1.0000–1.0014) |
| `bswap64` | 131,071 | 36,200.0 | 36,200.0 | 1,262,400.0 | 36,300.0 | 1.0000 (0.9972–1.0055) | 1.0000 (0.9973–1.0027) |
| `popcnt64` | 131,071 | 46,400.0 | 46,400.0 | 3,403,500.0 | 36,200.0 | 1.0000 (1.0000–1.0044) | 1.0000 (0.9958–1.0021) |
| `bsr64` | 131,071 | 54,400.0 | 54,300.0 | 463,100.0 | 41,300.0 | 1.0018 (0.9982–1.0110) | 1.0000 (0.9982–1.0018) |
| `crc32c` | 131,071 | 108,600.0 | 108,500.0 | 1,647,100.0 | 108,500.0 | 1.0009 (0.9991–1.0129) | 0.9991 (0.9891–1.0000) |
| `div64` | 131,071 | 5,617,950.0 | 5,873,950.0 | 3,100,100.0 | 12,091,650.0 | 0.9613 (0.9474–0.9671) | 0.9425 (0.9331–0.9553) |
| `adc64` | 131,071 | 68,750.0 | 68,800.0 | 1,695,400.0 | 58,200.0 | 1.0022 (0.9986–1.0073) | 0.9986 (0.9956–1.0014) |

### Branches and calls

| Case | Trips | Signed AOT | Warm JIT | Interpreter | Rosetta 2 | First AOT / JIT | Repeat AOT / JIT |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `test_setnz` | 131,071 | 56,350.0 | 55,850.0 | 448,850.0 | 36,900.0 | 1.0018 (1.0000–1.0107) | 1.0000 (1.0000–1.0071) |
| `test_cmov` | 131,071 | 56,900.0 | 56,300.0 | 449,800.0 | 38,400.0 | 1.0018 (1.0000–1.0107) | 1.0000 (0.9982–1.0106) |
| `branch_half` | 131,071 | 91,600.0 | 108,600.0 | 60,250.0 | 90,700.0 | 0.8338 (0.8327–0.8435) | 0.8336 (0.8327–0.8341) |
| `branch_rare` | 131,071 | 82,550.0 | 83,200.0 | 61,000.0 | 81,950.0 | 0.9864 (0.9798–0.9940) | 0.9875 (0.9857–0.9928) |
| `branch_random` | 131,071 | 367,350.0 | 370,950.0 | 1,134,200.0 | 385,500.0 | 0.9840 (0.9563–0.9968) | 0.9659 (0.9521–0.9893) |
| `call_direct` | 131,071 | 146,600.0 | 145,150.0 | 47,850.0 | 108,650.0 | 1.0007 (1.0000–1.0110) | 1.0000 (0.9993–1.0007) |
| `call_reg` | 131,071 | 165,200.0 | 163,100.0 | 47,800.0 | 181,850.0 | 1.0018 (1.0012–1.0141) | 1.0012 (1.0006–1.0018) |

### Scalar floating point

| Case | Trips | Signed AOT | Warm JIT | Interpreter | Rosetta 2 | First AOT / JIT | Repeat AOT / JIT |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `addss` | 131,071 | 5,500.0 | 5,500.0 | 13,000.0 | 98,050.0 | 1.0000 (1.0000–1.0000) | 1.0000 (0.9821–1.0000) |
| `mulss` | 131,071 | 4,200.0 | 4,200.0 | 15,200.0 | 144,700.0 | 1.0000 (1.0000–1.0000) | 1.0000 (1.0000–1.0000) |
| `divss` | 131,071 | 6,100.0 | 6,100.0 | 25,400.0 | 291,550.0 | 1.0000 (1.0000–1.0000) | 1.0000 (1.0000–1.0164) |
| `sqrtss` | 131,071 | 9,750.0 | 9,700.0 | 1,800.0 | 545,700.0 | 1.0103 (1.0000–1.0103) | 1.0000 (1.0000–1.0000) |
| `addsd` | 131,071 | 5,500.0 | 5,500.0 | 11,100.0 | 98,150.0 | 1.0000 (1.0000–1.0000) | 1.0000 (0.9821–1.0000) |
| `mulsd` | 131,071 | 76,800.0 | 75,950.0 | 81,400.0 | 144,700.0 | 1.0026 (0.9987–1.0119) | 1.0000 (0.9987–1.0013) |
| `divsd` | 131,071 | 150,350.0 | 148,500.0 | 162,750.0 | 363,800.0 | 1.0007 (0.9993–1.0128) | 1.0000 (0.9993–1.0007) |
| `sqrtsd` | 131,071 | 11,900.0 | 11,900.0 | 1,900.0 | 652,200.0 | 1.0000 (1.0000–1.0085) | 1.0000 (1.0000–1.0000) |

### Vector arithmetic

| Case | Trips | Signed AOT | Warm JIT | Interpreter | Rosetta 2 | First AOT / JIT | Repeat AOT / JIT |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `paddd` | 131,071 | 5.6152 | 5.5664 | 2,589.7 | 72,457.0 | 1.0043 (1.0000–1.0132) | 1.0043 (1.0000–1.0044) |
| `pmulld` | 131,071 | 109,900.0 | 108,600.0 | 2,577,650.0 | 108,500.0 | 1.0009 (0.9991–1.0120) | 1.0000 (1.0000–1.0064) |
| `pshufb` | 131,071 | 113,550.0 | 112,500.0 | 2,521,050.0 | 72,400.0 | 1.0004 (0.9991–1.0133) | 1.0004 (1.0000–1.0026) |
| `addps` | 131,071 | 82,900.0 | 82,200.0 | 1,571,150.0 | 98,950.0 | 1.0006 (1.0000–1.0122) | 1.0000 (0.9988–1.0109) |
| `mulps` | 131,071 | 146,700.0 | 144,850.0 | 1,570,400.0 | 144,900.0 | 1.0007 (1.0000–1.0131) | 1.0000 (1.0000–1.0000) |
| `vpaddd` | 131,071 | 255,600.0 | 254,700.0 | 1,668,550.0 | 345,100.0 | 1.0004 (0.9996–1.0063) | 1.0000 (0.9996–1.0008) |
| `vpmulld` | 131,071 | 254,950.0 | 254,350.0 | 1,677,250.0 | 355,350.0 | 1.0002 (0.9895–1.0063) | 1.0000 (0.9957–1.0004) |
| `vpshufb` | 131,071 | 255,700.0 | 253,900.0 | 1,641,450.0 | 377,000.0 | 1.0000 (0.9957–1.0035) | 1.0000 (0.9992–1.0008) |
| `vaddps` | 131,071 | 255,650.0 | 254,350.0 | 1,928,750.0 | 354,350.0 | 1.0000 (0.9992–1.0047) | 1.0000 (0.9996–1.0008) |
| `vmulps` | 131,071 | 255,250.0 | 255,450.0 | 1,936,150.0 | 364,700.0 | 1.0000 (0.9949–1.0066) | 1.0002 (0.9945–1.0066) |

### Atomics and fences

| Case | Trips | Signed AOT | Warm JIT | Interpreter | Rosetta 2 | First AOT / JIT | Repeat AOT / JIT |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `lock_add` | 65,535 | 128,300.0 | 127,350.0 | 1,011,750.0 | 128,300.0 | 1.0000 (1.0000–1.0008) | 1.0000 (1.0000–1.0008) |
| `lock_xadd` | 65,535 | 128,250.0 | 127,150.0 | 1,377,250.0 | 128,300.0 | 1.0004 (0.9992–1.0079) | 1.0000 (1.0000–1.0008) |
| `xchg` | 65,535 | 56,850.0 | 69,050.0 | 1,231,750.0 | 45,300.0 | 0.9991 (0.9572–1.0236) | 1.0064 (1.0000–1.2055) |
| `lock_cmpxchg` | 65,535 | 85,000.0 | 84,100.0 | 1,468,350.0 | 81,900.0 | 1.0000 (0.9907–1.0012) | 1.0000 (1.0000–1.0012) |
| `lfence` | 65,535 | 27,100.0 | 27,150.0 | 915,250.0 | 27,150.0 | 1.0000 (0.9815–1.0110) | 1.0000 (0.9855–1.0037) |
| `sfence` | 65,535 | 27,000.0 | 27,100.0 | 911,950.0 | 27,200.0 | 0.9961 (0.9815–1.0000) | 1.0000 (0.9927–1.0000) |
| `mfence` | 65,535 | 27,100.0 | 27,200.0 | 912,650.0 | 27,200.0 | 0.9964 (0.9855–1.0074) | 1.0000 (1.0000–1.0036) |

### String operations

| Case | Trips | Signed AOT | Warm JIT | Interpreter | Rosetta 2 | First AOT / JIT | Repeat AOT / JIT |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `rep_movsb_64` | 8,191 | 156,450.0 | 158,850.0 | 214,700.0 | 156,250.0 | 0.9810 (0.9582–0.9874) | 0.9719 (0.9504–0.9956) |
| `rep_movsq_64` | 8,191 | 27,250.0 | 26,250.0 | 214,750.0 | 26,700.0 | 1.0334 (1.0110–1.0748) | 1.0037 (1.0000–1.0514) |
| `rep_stosq_64` | 8,191 | 27,300.0 | 26,700.0 | 207,300.0 | 26,600.0 | 1.0076 (0.9964–1.0225) | 1.0073 (1.0000–1.0183) |
| `rep_movsb_4096` | 8,191 | 10,043,600.0 | 10,052,900.0 | 539,050.0 | 9,401,050.0 | 0.9992 (0.9956–1.0030) | 1.0001 (0.9971–1.0021) |
| `rep_movsq_4096` | 8,191 | 1,315,350.0 | 1,316,400.0 | 540,750.0 | 1,227,000.0 | 0.9971 (0.9927–1.0022) | 0.9998 (0.9939–1.0026) |
| `rep_stosq_4096` | 8,191 | 1,228,300.0 | 1,233,500.0 | 425,150.0 | 1,238,700.0 | 0.9984 (0.9922–1.0019) | 0.9973 (0.9930–0.9984) |

### Bit manipulation

| Case | Trips | Signed AOT | Warm JIT | Interpreter | Rosetta 2 | First AOT / JIT | Repeat AOT / JIT |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `andn` | 65,533 | 458.0 | 468.2 | 1,754.1 | 18,158.2 | 0.9795 (0.9768–0.9828) | 0.9777 (0.9749–0.9793) |
| `tzcnt` | 65,533 | 358.9 | 360.7 | 1,090.5 | 18,164.1 | 0.9969 (0.9929–1.0052) | 0.9947 (0.9928–0.9990) |
| `blsr` | 65,533 | 400.7 | 406.3 | 1,488.8 | 18,173.8 | 0.9832 (0.9806–0.9878) | 0.9842 (0.9802–0.9883) |
| `blsi` | 65,533 | 365.4 | 370.2 | 1,493.8 | 18,147.4 | 0.9870 (0.9802–0.9923) | 0.9875 (0.9823–0.9938) |
| `bextr` | 65,533 | 604.7 | 600.5 | 1,464.2 | 29,327.6 | 1.0063 (1.0038–1.0093) | 1.0045 (1.0026–1.0094) |
| `bzhi` | 65,533 | 3.9795 | 3.9307 | 1,218.6 | 19,855.7 | 1.0062 (1.0062–1.0125) | 1.0123 (1.0061–1.0124) |
| `shlx` | 65,533 | 334.9 | 335.9 | 2,118.0 | 18,136.8 | 0.9955 (0.9916–1.0009) | 0.9964 (0.9950–0.9999) |
| `shrx` | 65,533 | 349.3 | 354.3 | 2,129.7 | 18,188.1 | 0.9833 (0.9780–0.9883) | 0.9829 (0.9799–0.9859) |
| `rorx` | 65,533 | 435.8 | 436.5 | 3,463.1 | 18,170.8 | 0.9962 (0.9916–1.0001) | 0.9993 (0.9969–1.0001) |
| `pdep` | 65,533 | 3,776.2 | 3,763.2 | 2,396.8 | 180,468.7 | 1.0031 (0.9995–1.0065) | 0.9981 (0.9966–1.0005) |
| `pext` | 65,533 | 4,120.2 | 4,113.7 | 2,239.8 | 122,810.7 | 0.9994 (0.9971–1.0047) | 1.0010 (0.9981–1.0035) |
| `mulx` | 65,533 | 9,453.7 | 9,459.0 | 12,054.4 | 18,177.6 | 0.9992 (0.9970–1.0018) | 1.0001 (0.9980–1.0012) |

### Vector math

| Case | Trips | Signed AOT | Warm JIT | Interpreter | Rosetta 2 | First AOT / JIT | Repeat AOT / JIT |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `dpps` | 65,533 | 74,000.0 | 74,000.0 | 1,882,600.0 | 51,200.0 | 1.0013 (0.9973–1.0081) | 1.0014 (1.0000–1.0041) |
| `haddps` | 65,533 | 58,150.0 | 58,100.0 | 1,891,350.0 | 51,150.0 | 1.0017 (0.9983–1.0103) | 1.0000 (0.9983–1.0034) |
| `minmaxps` | 65,533 | 235,100.0 | 235,500.0 | 1,513,500.0 | 126,600.0 | 1.0002 (0.9877–1.0059) | 1.0004 (0.9962–1.0064) |
| `shufps` | 65,533 | 5.5664 | 5.5420 | 2,081.8 | 36,180.3 | 1.0000 (0.9956–1.0088) | 1.0044 (1.0000–1.0044) |
| `fma128` | 65,533 | 64,750.0 | 64,800.0 | 789,300.0 | 120,600.0 | 1.0000 (0.9863–1.0123) | 1.0015 (1.0000–1.0077) |
| `fma256` | 65,533 | 126,900.0 | 127,500.0 | 839,550.0 | 246,850.0 | 1.0000 (0.9875–1.0047) | 1.0000 (0.9992–1.0023) |
| `vperm2f128` | 65,533 | 126,700.0 | 126,700.0 | 785,350.0 | 104,200.0 | 1.0000 (0.9992–1.0126) | 1.0000 (1.0000–1.0055) |
| `vpermps` | 65,533 | 128,150.0 | 126,650.0 | 844,250.0 | 196,600.0 | 1.0000 (0.9992–1.0126) | 1.0008 (1.0000–1.0055) |
| `vblendps` | 65,533 | 127,950.0 | 126,900.0 | 2,026,200.0 | 221,400.0 | 1.0000 (0.9930–1.0126) | 1.0000 (0.9984–1.0031) |
| `cvt_roundtrip` | 65,533 | 309,650.0 | 309,150.0 | 1,646,400.0 | 217,100.0 | 1.0021 (0.9977–1.0081) | 1.0003 (0.9997–1.0052) |
| `vcvt_roundtrip` | 65,533 | 365,750.0 | 364,000.0 | 2,348,000.0 | 638,950.0 | 1.0005 (0.9959–1.0121) | 1.0000 (0.9992–1.0011) |
| `scalar_convert` | 65,533 | 131,200.0 | 130,300.0 | 2,363,950.0 | 146,450.0 | 1.0123 (1.0000–1.0138) | 1.0004 (1.0000–1.0008) |

### Packed integers

| Case | Trips | Signed AOT | Warm JIT | Interpreter | Rosetta 2 | First AOT / JIT | Repeat AOT / JIT |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `pshufd` | 65,533 | 5.5908 | 5.5176 | 2,062.9 | 36,178.8 | 1.0022 (1.0000–1.0133) | 1.0000 (1.0000–1.0000) |
| `palignr` | 65,533 | 5.5908 | 5.5298 | 2,093.1 | 36,132.4 | 1.0000 (1.0000–1.0133) | 1.0000 (1.0000–1.0000) |
| `pmaddwd` | 65,533 | 5.6396 | 5.5664 | 4,165.0 | 36,197.4 | 1.0044 (1.0000–1.0132) | 1.0000 (1.0000–1.0043) |
| `pmaddubsw` | 65,533 | 5.6396 | 5.5664 | 4,155.3 | 58,970.4 | 1.0044 (1.0000–1.0132) | 1.0000 (1.0000–1.0000) |
| `psadbw` | 65,533 | 5.7129 | 5.6885 | 4,146.7 | 36,232.4 | 1.0000 (0.9958–1.0086) | 0.9979 (0.9957–1.0000) |
| `punpcklbw` | 65,533 | 5.6396 | 5.5664 | 4,078.0 | 36,167.7 | 1.0022 (1.0000–1.0132) | 1.0000 (1.0000–1.0000) |
| `packuswb` | 65,533 | 5.6396 | 5.5664 | 4,083.4 | 36,231.9 | 1.0043 (1.0000–1.0132) | 1.0000 (1.0000–1.0000) |
| `pblendw` | 65,533 | 5.6396 | 5.5664 | 4,015.2 | 36,230.7 | 1.0000 (1.0000–1.0132) | 1.0000 (1.0000–1.0000) |
| `pmovmskb` | 65,533 | 5.6641 | 5.5664 | 3,960.2 | 36,331.9 | 1.0087 (1.0043–1.0175) | 1.0087 (1.0043–1.0087) |

### Loop structure

| Case | Trips | Signed AOT | Warm JIT | Interpreter | Rosetta 2 | First AOT / JIT | Repeat AOT / JIT |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `add64_one` | 32,749 | 9,100.0 | 9,100.0 | 30,200.0 | 9,100.0 | 1.0000 (1.0000–1.0000) | 1.0000 (1.0000–1.0000) |
| `add64_four` | 32,749 | 36,200.0 | 36,200.0 | 138,650.0 | 36,200.0 | 1.0000 (0.9972–1.0056) | 1.0000 (1.0000–1.0083) |
| `add64_eight` | 32,749 | 72,300.0 | 73,200.0 | 287,000.0 | 72,300.0 | 1.0000 (0.9877–1.0014) | 1.0000 (1.0000–1.0014) |
| `add64_parallel` | 32,749 | 20,600.0 | 20,600.0 | 202,700.0 | 20,500.0 | 1.0000 (1.0000–1.0049) | 1.0000 (1.0000–1.0097) |
| `imul64_one` | 32,749 | 27,100.0 | 27,100.0 | 28,400.0 | 27,100.0 | 1.0000 (0.9928–1.0074) | 1.0000 (0.9964–1.0036) |
| `imul64_four` | 32,749 | 108,400.0 | 108,500.0 | 136,800.0 | 108,500.0 | 1.0000 (0.9900–1.0000) | 1.0000 (1.0000–1.0009) |
| `imul64_eight` | 32,749 | 217,000.0 | 218,700.0 | 284,050.0 | 216,900.0 | 1.0000 (0.9950–1.0005) | 1.0000 (1.0000–1.0050) |
| `imul64_parallel` | 32,749 | 57,700.0 | 57,800.0 | 393,850.0 | 54,300.0 | 1.0000 (0.9948–1.0052) | 1.0000 (0.9966–1.0034) |
| `addss_one` | 32,749 | 2,000.0 | 2,000.0 | 5,650.0 | 24,500.0 | 1.0000 (0.9524–1.0000) | 1.0000 (1.0000–1.0500) |
| `addss_four` | 32,749 | 101,500.0 | 101,300.0 | 802,550.0 | 98,200.0 | 0.9995 (0.9951–1.0088) | 1.0054 (0.9951–1.0138) |
| `addss_eight` | 32,749 | 211,650.0 | 210,750.0 | 1,607,100.0 | 196,950.0 | 1.0000 (0.9981–1.0042) | 1.0000 (0.9991–1.0038) |
| `addss_parallel` | 32,749 | 91,850.0 | 91,950.0 | 1,324,500.0 | 50,400.0 | 1.0000 (0.9978–1.0022) | 1.0000 (0.9978–1.0065) |
| `vaddps_one` | 32,749 | 63,500.0 | 63,300.0 | 486,700.0 | 87,900.0 | 1.0008 (1.0000–1.0094) | 1.0000 (0.9984–1.0016) |
| `vaddps_four` | 32,749 | 205,300.0 | 193,000.0 | 1,259,600.0 | 373,050.0 | 1.0319 (1.0037–1.0959) | 1.0283 (0.9953–1.0873) |
| `vaddps_eight` | 32,749 | 429,700.0 | 431,050.0 | 2,439,600.0 | 754,550.0 | 0.9994 (0.9895–1.0019) | 1.0009 (0.9993–1.0049) |
| `vaddps_parallel` | 32,749 | 176,700.0 | 177,500.0 | 2,442,000.0 | 58,300.0 | 1.0000 (0.9899–1.0028) | 1.0006 (0.9989–1.0017) |
