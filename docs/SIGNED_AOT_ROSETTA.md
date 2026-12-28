# Signed AOT against Rosetta 2 on 100 x86-64 loops

> **Archived (`legacy-rust`):** Pre-cutover benchmark measurements recorded against the legacy Rust runtime archived on the deletion-protected `legacy-rust` branch (`archive/legacy-rust` tag). See [`docs/STATUS.md`](STATUS.md) and [`blood/README.md`](../blood/README.md) for active Blood `0.0.25` results.

**Signed AOT beat Rosetta 2 on 100/100 cases in both 40-round series** on
an Apple M3 Ultra running macOS 27.3. The [previous comparison](https://github.com/mweinbach/apple-silicon-port-factory/blob/90aed0f60005bf2915588d30f0103a352618a4f4/docs/SIGNED_AOT_FOLLOWUP.md)
had 54/100 wins. The measured revision was [`e91624d8cf`](https://github.com/mweinbach/apple-silicon-port-factory/commit/e91624d8cfe587ff5e8a1f1e61770b524820e133). The baseline was [`990730d3a4`](https://github.com/mweinbach/apple-silicon-port-factory/commit/990730d3a47f2fc2f09ebd2e5fad44e5acffe0df).

All 46 cases that previously missed the threshold also ran faster than
on the earlier AOT build in a [direct comparison](#direct-comparison-with-the-previous-build).
For those cases together, signed AOT used 76.1% less time than the earlier build.
Across all 100, it used 73.0% less time.

For each operation, divide the signed AOT time by the Rosetta time within
each round. The interval runs from the 14th to the 27th smallest of the 40
ratios. Both upper endpoints must be **strictly below 1.00**. A tie or a
single passing series does not count. Decisions use unrounded observations.

Signed AOT was faster in 7,932 of 8,000 paired rounds and slower in 68.
There were no ties. On 88 operations, all 80 pairs favored AOT.

The largest upper endpoint was **0.97110** on `rep_movsq_4096`.
With the wider simultaneous intervals, 100/100 still cleared the threshold.
Against warm JIT, 91/100 had both upper limits at or below 1.05.

These are synthetic loops on one Mac. A compiler can replace many iterations
with a calculation of the same final values. That makes the time per guest trip
an amortized cost. It cannot establish individual instruction latency, game
performance, startup time or physical iPhone performance.

## Time across the four modes

The table gives milliseconds for one complete call to each of the 100 loops.
Divide by the repeat count for the cases timed in groups, add all 100
per-call times in each round and then take the median over rounds.

| Series | Signed AOT | Warm JIT | Interpreter | Rosetta 2 |
| --- | ---: | ---: | ---: | ---: |
| First | 7.0702 | 17.0349 | 74.2233 | 37.9863 |
| Repeat | 6.8200 | 16.5074 | 71.7398 | 35.1461 |

The ratios below use paired measurements. The first two compare total time.
The last column gives each case equal weight by taking the geometric mean
of all 100 ratios within each round. A large speedup on a very short case
can affect the geometric mean much more than the total.

| Series | Total AOT / Rosetta | Total AOT / warm JIT | Equal-weight AOT / Rosetta |
| --- | ---: | ---: | ---: |
| First | 0.19198 (0.18915–0.19523) | 0.41268 (0.41027–0.41844) | 0.02508 (0.02428–0.02554) |
| Repeat | 0.19515 (0.19386–0.19677) | 0.41428 (0.40969–0.41840) | 0.02589 (0.02574–0.02613) |

### Each mode against Rosetta 2

The counts below require both intervals to lie entirely below 1
for a faster result or entirely above 1 for a slower result. All other
cases are inconclusive. The last two columns compare the total times.

| Mode | Faster | Inconclusive | Slower | First total / Rosetta | Repeat total / Rosetta |
| --- | ---: | ---: | ---: | ---: | ---: |
| Signed AOT | 100 | 0 | 0 | 0.19198 (0.18915–0.19523) | 0.19515 (0.19386–0.19677) |
| Warm JIT | 86 | 7 | 7 | 0.46344 (0.45486–0.46846) | 0.46987 (0.46800–0.47147) |
| Interpreter | 40 | 0 | 60 | 1.96538 (1.93882–1.99535) | 2.04317 (2.03324–2.05592) |

For the separate AOT comparison with warm JIT, 100/100 cases met
the 5% limit on both point estimates. The largest median was
1.02035 on `rorx`. Requiring both upper
endpoints to pass gives 91/100.

## Closest results and sensitivity

These are the eight largest primary upper endpoints. Parentheses give
the pointwise interval. The earlier and longer columns each use the
higher of two upper endpoints for the same operation.

| Operation | Earlier upper | First AOT / Rosetta | Repeat AOT / Rosetta | Longer upper |
| --- | ---: | ---: | ---: | ---: |
| `rep_movsq_4096` | 1.07422 | 0.95429 (0.95306–0.95911) | 0.95868 (0.94995–0.97110) | 0.97599 |
| `rep_stosq_4096` | 1.00272 | 0.95369 (0.95237–0.96007) | 0.95813 (0.94960–0.96431) | 0.97619 |
| `scalar_convert` | 0.91419 | 0.89016 (0.88956–0.89076) | 0.90226 (0.90164–0.94016) | 0.97239 |
| `call_reg` | 0.91321 | 0.90125 (0.90076–0.90889) | 0.91296 (0.90097–0.92095) | 0.96437 |
| `lock_cmpxchg` | 1.02941 | 0.90338 (0.90120–0.91554) | 0.90559 (0.90229–0.91554) | 0.95455 |
| `xchg` | 1.00000 | 0.85621 (0.85621–0.85808) | 0.86630 (0.85749–0.87168) | 0.93494 |
| `vpaddd` | 0.74774 | 0.60797 (0.58318–0.71386) | 0.77169 (0.74651–0.79748) | 0.77306 |
| `rep_movsq_64` | 0.76639 | 0.75382 (0.72101–0.78656) | 0.73896 (0.72325–0.77108) | 0.78400 |

Each family count below uses the same strict test. The last column shows
the highest upper ratio of any primary operation in that family.

| Family | Ops | Earlier wins | Primary wins | Longer wins | Largest upper ratio |
| --- | ---: | ---: | ---: | ---: | ---: |
| Integer arithmetic | 13 | 2 | 13 | 13 | 0.12995 |
| Branches and calls | 7 | 2 | 7 | 7 | 0.92095 |
| Scalar floating point | 8 | 8 | 8 | 8 | 0.56620 |
| Vector arithmetic | 10 | 6 | 10 | 10 | 0.79748 |
| Atomics and fences | 7 | 1 | 7 | 7 | 0.91554 |
| String operations | 6 | 2 | 6 | 6 | 0.97110 |
| Bit manipulation | 12 | 12 | 12 | 12 | 0.52556 |
| Vector math | 12 | 7 | 12 | 12 | 0.94016 |
| Packed integers | 9 | 9 | 9 | 9 | 0.0001624 |
| Loop structure | 16 | 5 | 16 | 16 | 0.48014 |

### Clock precision and repeated testing

The primary design preserves all 100 x86 loop bodies, alignment, trip counts,
control programs and expected values. The same 12 cases in both original
single-call recordings had at least one span shorter than one timer tick.
Their affected estimates are unavailable. As in the earlier study,
the primary timing uses 77 single calls and the same 23 cases at 4,096
checked calls each. No primary result was replaced based on its outcome.

A separate schedule keeps the 23 repeated cases and repeats 46 more at
128 calls per sample. Selection used the median duration in any mode
falling below 128 guest ticks in an independent launcher audit before
the final build. Each additional call checks the return word. Times include
the loop and comparison overhead. The longer check has its own two full
40-round series.

| Rule | Earlier | Primary | Longer |
| --- | ---: | ---: | ---: |
| Original pointwise rule | 54 | 100 | 100 |
| Simultaneous intervals | 52 | 100 | 98 |
| One tick against AOT on each side | 54 | 100 | 100 |
| Both sensitivity checks | 52 | 100 | 98 |
| AOT / warm JIT upper ≤ 1.05 | 100 | 91 | 71 |

All counts require a pass in both series. The original ranks give about
96.15% two-sided coverage of a single population median under independent
rounds. The simultaneous test uses ranks 9 and 32. Its Bonferroni lower bound
for coverage across 200 Rosetta comparisons within one design is about
96.36% under the same assumptions. Shared host conditions can correlate
repeated measurements.

For the clock check, add one 100 ns tick to every signed AOT span and subtract
one from each corresponding Rosetta span before recomputing the endpoint.
The combined test applies the same shift to the wider intervals.
The separate warm JIT row uses the original ranks and 5% limit.

In the longer series, the wider intervals did not confirm a win over Rosetta for `rep_movsq_4096` (1.01025) and `rep_stosq_4096` (1.00812). Each number is the larger upper endpoint across the two series.

### Warm JIT intervals

The following cases missed the separate 5% limit in at least one
primary series. The four rightmost columns are upper AOT / warm JIT
ratios. Repeat counts apply to all modes within each schedule.

| Operation | Calls | Longer calls | First | Repeat | Longer first | Longer repeat |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| `dpps` | 1 | 128 | 1.00000 | 1.06667 | 1.02140 | 1.02000 |
| `haddps` | 1 | 128 | 1.00000 | 1.06000 | 1.05672 | 1.02647 |
| `minmaxps` | 1 | 128 | 1.00000 | 1.05263 | 1.07121 | 1.02853 |
| `shufps` | 4096 | 4096 | 1.00000 | 1.08654 | 1.08654 | 1.02252 |
| `vpermps` | 1 | 1 | 1.00000 | 1.06730 | 1.09232 | 1.02342 |
| `vblendps` | 1 | 1 | 1.00000 | 1.06816 | 1.09318 | 1.01967 |
| `vcvt_roundtrip` | 1 | 1 | 1.00027 | 1.05730 | 1.02564 | 1.02887 |
| `scalar_convert` | 1 | 1 | 1.00000 | 1.08036 | 1.06616 | 1.06438 |
| `add64_parallel` | 1 | 128 | 1.50000 | 1.00000 | 1.01942 | 1.01623 |

In the first primary series, a typical `add64_parallel` call took
3 timer ticks in signed AOT. At 128 calls per sample, its upper ratio
fell below 1.02 in both longer runs.
Eight of the nine primary misses came from the same program in the
second series. These operations ran together and can share timing noise.

The original runner also checks the geometric mean over all 100 cases
and within each family. Each upper limit must stay at or below 1.05.
It flags an individual case if either its 14th or 15th ordered ratio
exceeds 1.10. This is a different comparison from the 5% limit for
each operation above. Each row gives a separate decision for one series.

| Schedule | Series | Overall upper | Highest family | Its upper | Flagged cases | Check |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| Primary | First | 0.77203 | Scalar floating point | 1.00413 | 0 | Pass |
| Primary | Repeat | 0.76717 | Scalar floating point | 1.01567 | 0 | Pass |
| Longer | First | 0.76588 | Scalar floating point | 1.05092 | 0 | Miss |
| Longer | Repeat | 0.75970 | Scalar floating point | 1.03581 | 0 | Pass |
| Rebuilt | First | 0.77391 | Scalar floating point | 1.02485 | 0 | Pass |
| Rebuilt | Repeat | 0.77387 | Scalar floating point | 1.09885 | 0 | Miss |

## What changed in the translator

- The [integer reductions](https://github.com/mweinbach/apple-silicon-port-factory/blob/e91624d8cfe587ff5e8a1f1e61770b524820e133/crates/x86-runtime/src/emu/jit/translate/integer.rs) combine independent affine updates, power-of-two periods,
  selected bit counts, shifts and carry chains. Register-only arithmetic
  separated by memory fences is bracketed by full barriers. Loops with
  intervening memory accesses keep the original fences.
- The [conditional updates](https://github.com/mweinbach/apple-silicon-port-factory/blob/e91624d8cfe587ff5e8a1f1e61770b524820e133/crates/x86-runtime/src/emu/jit/region/cycles.rs) cover complete mask periods and bounded sign tests. They
  charge the instruction budget only for work the guest executed. Eligible
  [leaf calls](https://github.com/mweinbach/apple-silicon-port-factory/blob/e91624d8cfe587ff5e8a1f1e61770b524820e133/crates/x86-runtime/src/emu/jit/region/leaf.rs) keep guest stack and return checks.
- For [packed arithmetic](https://github.com/mweinbach/apple-silicon-port-factory/blob/e91624d8cfe587ff5e8a1f1e61770b524820e133/crates/x86-runtime/src/emu/jit/translate/packed_fp.rs), the translator checks every active lane before committing a combined
  floating-point update. Unproved progressions keep the original rounding
  path. Packed shuffles and multiplies use repeated composition. Integer
  division can use two radix-2³² quotient digits for suitable divisors.
- Eligible [string operations](https://github.com/mweinbach/apple-silicon-port-factory/blob/e91624d8cfe587ff5e8a1f1e61770b524820e133/crates/x86-runtime/src/emu/jit/more.rs) use aligned LSE2 pairs for forward, disjoint
  transfers. Each completed pair advances guest state. Overlap, backward
  direction and misalignment retain the element path.
- Repeated [atomic operations](https://github.com/mweinbach/apple-silicon-port-factory/blob/e91624d8cfe587ff5e8a1f1e61770b524820e133/crates/x86-runtime/src/emu/jit/translate/atomics.rs) retain full ordering around both successful and failed comparisons.
  A failed prediction for a locked addition retries with a hardware atomic
  add. An interior exchange can use an ordered atomic store only where its
  prior value is overwritten before any use or exit. The first and last
  exchanges retain returning hardware swaps. The new private-data range
  is bound to the AOT image identity. The [offline inspector](https://github.com/mweinbach/apple-silicon-port-factory/blob/e91624d8cfe587ff5e8a1f1e61770b524820e133/crates/x86-runtime/src/emu/aot/pc_map.rs)
  rechecks the section permissions and uses the original guest address
  when matching a saved block against a new mapping.
- A separate correctness change preserves the x86 indefinite result on
  invalid masked dot-product reductions. The regression was found with
  an x86 oracle during the register tests.

Across the ten primary signed runners, the combined `__saot_code` size
changed from 174,688 to 186,800 bytes (+6.93%).
This includes stubs and padding within each section. The linked instructions
were inspected at all 100 counted-loop heads. The runtime settings, guest
clock and Rosetta execution policy stayed fixed.

## Separate test after a clean rebuild

After the primary measurements, we rebuilt the programs from source
in a fresh directory. Before timing them we chose the first two
32-bit words of the measured Git commit as new seeds, 3910542552 and
3487926271. We repeated the entire primary schedule twice, with 40
rounds per series. These are additional checks on the same Mac.
They do not replace any of the original results.

Signed AOT beat Rosetta on **100/100** operations in both rebuilt
series under the original rule. All 100 operations passed in all six series
across the primary, longer and rebuilt schedules. The largest rebuilt
upper ratio was 0.98430 on `call_reg`. The wider intervals
confirmed 99/100, the one-tick check 100/100 and
both sensitivity checks together 99/100. Separately,
74/100 met the warm JIT 5% upper limit in both rebuilt series.

The wider intervals left `rep_movsq_4096` (1.01012) inconclusive on the rebuilt apps.

Times are per-round totals in milliseconds, with one call per loop.
CPU use is the median across host samples for that series. The two
series checked 196,800 results, including warm-ups and audits.

| Series | Wins | Signed AOT | Warm JIT | Interpreter | Rosetta 2 | Total AOT / Rosetta | CPU busy |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| First | 100 | 6.8752 | 16.4248 | 71.2874 | 34.9011 | 0.19610 (0.19444–0.19757) | 24.4% |
| Repeat | 100 | 6.7837 | 16.3298 | 70.9792 | 34.7271 | 0.19561 (0.19342–0.19722) | 25.1% |

### Three earlier warm JIT targets

The three [earlier targets](https://github.com/mweinbach/apple-silicon-port-factory/blob/90aed0f60005bf2915588d30f0103a352618a4f4/docs/SIGNED_AOT_FOLLOWUP.md) stayed within the 5% limit
in all six series. Each cell gives the higher AOT / warm JIT upper
endpoint across the two runs in that row.

| Schedule | `rep_movsq_64` | `vaddps_four` | `xchg` |
| --- | ---: | ---: | ---: |
| Primary | 0.78486 | 1.01575 | 0.86947 |
| Longer | 0.78884 | 1.03433 | 0.90762 |
| Rebuilt | 0.78313 | 1.01581 | 0.93253 |

Every rebuilt AOT median was within 5% of warm JIT or faster.
The first longer run had one median outside the limit, `vpermps` at
1.06001. No individual lower endpoint exceeded 1.05 across
the six series. Several upper endpoints did, especially for scalar
floating point. The table of [warm JIT checks](#warm-jit-intervals)
reports both family misses.

## Direct comparison with the previous build

A separate 40-round run interleaved earlier and current signed AOT and
warm JIT on byte-identical primary inputs. It used seed 2612117.
A ratio below 1 means less time on the final build. These comparisons
describe the net change across the revisions, including code placement
and other merged changes. They do not isolate individual patches.

For an additional breakdown we grouped the cases by the **earlier**
Rosetta result. The first group contains all 100, the second the 54
earlier wins and the last the other 46. Faster and slower count the
per-case intervals that exclude 1. The last three columns summarize
the group total for each build, using the same per-call normalization
as above. Ratios compare those totals within each round.

| Group | Ops | Mode | Faster | Overlaps 1 | Slower | Prior ms | Final ms | Final / prior |
| --- | --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| All cases | 100 | Signed AOT | 59 | 41 | 0 | 25.3869 | 6.8750 | 0.26996 (0.26864–0.27169) |
| All cases | 100 | Warm JIT | 46 | 53 | 1 | 25.3509 | 16.6022 | 0.65568 (0.65237–0.65881) |
| Earlier wins | 54 | Signed AOT | 13 | 41 | 0 | 9.1166 | 3.0061 | 0.32901 (0.32215–0.33167) |
| Earlier wins | 54 | Warm JIT | 10 | 43 | 1 | 9.0769 | 3.2910 | 0.36222 (0.35839–0.36607) |
| Other cases | 46 | Signed AOT | 46 | 0 | 0 | 16.2848 | 3.8878 | 0.23910 (0.23641–0.24031) |
| Other cases | 46 | Warm JIT | 36 | 10 | 0 | 16.2355 | 13.3299 | 0.81931 (0.81331–0.82472) |

The largest reductions in median AOT time came from string operations
(12.71 to 3.56 ms) and integer arithmetic (6.61 to 1.02 ms).
Each family median uses its own round totals, so the changes need not
sum exactly to the overall reduction.

No operation had a clear AOT slowdown. One warm JIT result, `pext`,
was 0.4% slower. No lower endpoint exceeded 1.05 for either mode.
The following table includes that result, the earlier focus cases
and the two 4 KiB transfers closest to Rosetta in development.

| Operation | Final / prior AOT | Final / prior warm JIT |
| --- | ---: | ---: |
| `rep_movsq_64` | 1.00000 (0.98964–1.01020) | 0.99817 (0.96183–1.03968) |
| `rep_movsq_4096` | 0.88896 (0.88491–0.89310) | 1.00030 (0.99338–1.00212) |
| `rep_stosq_4096` | 0.95140 (0.93834–0.96189) | 0.99723 (0.99030–1.01621) |
| `xchg` | 0.85808 (0.85435–0.85808) | 0.99890 (0.97585–1.00218) |
| `lock_cmpxchg` | 0.87683 (0.87573–0.87793) | 0.98709 (0.96366–1.00000) |
| `lock_add` | 0.60249 (0.60171–0.60639) | 0.98752 (0.97584–1.00627) |
| `lock_xadd` | 0.60273 (0.60171–0.60717) | 0.98823 (0.97668–1.00000) |
| `vaddps_four` | 0.26656 (0.26495–0.27370) | 0.26630 (0.26446–0.27168) |
| `div64` | 0.16960 (0.16698–0.17118) | 0.17017 (0.16698–0.17236) |
| `call_reg` | 1.00000 (0.99939–1.01226) | 0.99938 (0.97667–1.00061) |
| `bzhi` | 1.00000 (0.98758–1.01227) | 0.99373 (0.98137–1.00633) |
| `minmaxps` | 0.0084926 (0.0084388–0.0088050) | 0.0084836 (0.0083928–0.0088613) |
| `pext` | 0.99906 (0.99379–1.00354) | 1.00400 (1.00031–1.00672) |

## Measurement and verification

- The host used macOS 27.3 and Xcode 27.3. Release ARM64 and x86-64
  runners came from the same source snapshot. The Mac apps were ad hoc
  signed. The translated x86 process reported Rosetta and AVX2. A separate
  audit verified all signed steps and zero runtime JIT compilations.
- Each launch warmed up once and timed five passes. The four execution
  orders were balanced in groups of four rounds, including immediate
  predecessors. The original seeds were 125317 and 412139. Each series paired
  observations within the round by operation. No trimming or best-of
  selection was used.
- The two single-call, two primary and two longer series checked
  590,400 result words, including warm-ups and audits, with 480,000
  timed samples. The rebuilt results are counted separately. Each signed
  audit covered 201,125,124 original, 170,884,025,986 primary or
  183,993,603,336 longer guest instructions. Disassembly gave the same
  counts independently of runtime telemetry.
- Every stale-code control rejected the changed object. Changing either
  the shared or the uncached attribute on the atomic test's PE data
  section also disabled static binding and used the interpreter. A
  mutable padding-byte change retained the binding.
- The [register verifier](https://github.com/mweinbach/apple-silicon-port-factory/blob/e91624d8cfe587ff5e8a1f1e61770b524820e133/tools/perf/verify_register_loops.py)
  checked 2,252,800 words from 275 programs and 512 inputs each.
  The previous 210 programs retained byte-identical inputs and expected
  words. Two additional sets of 419 and 161 programs, including controls,
  ran with two seeds and 1,024 inputs per seed. Together the five checks
  verified 21,258,240 words per execution path against x86.
- The [memory-order tests](https://github.com/mweinbach/apple-silicon-port-factory/blob/e91624d8cfe587ff5e8a1f1e61770b524820e133/crates/x86-runtime/tests/litmus/README.md)
  excluded all seven forbidden observations in the AArch64 model. Another
  175 model tests included weaker controls and reachability checks.
  The final build repeated seven atomic tests 256 times, including
  competing native writers.
- The runtime suite passed 912 tests with 17 ignored. The factory suite
  passed 2,067 with 239 ignored, including overlapping runtime tests.
  Runner, multi-module AOT, signed cold launch, iOS library, game library,
  doctor and repository checks passed. ARM64 release builds had no
  warnings. The Intel control retained the same 50 diagnostic messages
  by source and text as the prior release.
- An independent rebuild matched all 30 signed `__saot_code` sections byte for byte across 21 distinct Windows PE images. This compares the translated code sections only. The second build also passed the register, block, Simulator and device build checks with the same test inputs.
- The iOS Simulator ran the original 100 cases through signed ARM64.
  The device-target builds passed signature and architecture checks.
  No physical-device performance was measured.

The separate block verifier ran 16 trials per tested block and checked
NaN payloads. Each schedule had 73 translatable blocks outside that test.
All 100 timed loops were checked end to end in each schedule. The x86 oracle
column counts eligible block comparisons. The schedules share some guest
programs, so these counts overlap.

| Schedule | Translatable blocks | Blocks tested | Block trials | x86 oracle comparisons |
| --- | ---: | ---: | ---: | ---: |
| Original | 710 | 637 | 10,192 | 46 |
| Primary | 806 | 733 | 11,728 | 46 |
| Longer | 995 | 922 | 14,752 | 46 |

### Host conditions

Host counters were sampled roughly every two seconds. No round was dropped
or reweighted based on host activity.

| Run | Host samples | Median busy | Highest thermal state |
| --- | ---: | ---: | ---: |
| Original 1 | 413 | 92.5% | Nominal |
| Primary 1 | 1084 | 100.0% | Nominal |
| Original 2 | 350 | 25.5% | Nominal |
| Primary 2 | 882 | 25.9% | Nominal |
| Supplementary 1 | 1523 | 24.3% | Nominal |
| Supplementary 2 | 1519 | 24.6% | Nominal |
| Previous to final | 273 | 30.7% | Nominal |

### CPU activity during each mode

The Mac also ran other workloads during the experiment. As a post hoc
check, we matched each of the five timed samples to the host CPU
measurement spanning its midpoint on the Mac uptime clock. For each
mode, the table averages the median CPU use of those five readings
across complete round and operation pairs. It describes the whole
machine. It cannot tell us which core a thread used.

Each run has 4,000 pairs. A pair is complete here when host readings
bracket every timed midpoint in all four modes. The final two columns
count the pairs where AOT and Rosetta CPU activity differed by at most
five percentage points, and how often AOT took less time among them.
This comparison has no effect on the score.

| Run | Complete pairs | Signed AOT | Warm JIT | Interpreter | Rosetta 2 | AOT minus Rosetta (pp) | Within 5 pp | AOT faster within 5 pp |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Primary 1 | 4000 | 79.70% | 79.32% | 79.36% | 79.38% | +0.32 | 3510 | 3459 |
| Primary 2 | 4000 | 27.57% | 27.13% | 27.06% | 26.64% | +0.93 | 3366 | 3350 |
| Longer 1 | 4000 | 26.06% | 25.40% | 24.95% | 25.33% | +0.73 | 3183 | 3158 |
| Longer 2 | 4000 | 25.96% | 25.70% | 24.99% | 25.40% | +0.56 | 3434 | 3413 |

## All 100 primary timings

Times are **nanoseconds per complete call**. Trips are iterations per
call. Calls are repetitions per timing sample. Each ratio shows the
median and the two pointwise endpoints, in that order.

### First series

| Case | Trips | Calls | Signed AOT | Warm JIT | Interpreter | Rosetta 2 | AOT / Rosetta | AOT / JIT |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `add32` | 131071 | 1 | 700.0000 | 700.0000 | 291700.0000 | 36700.0000 | 0.01918 (0.01907–0.02108) | 1.00000 (1.00000–1.00000) |
| `add64` | 131071 | 1 | 700.0000 | 700.0000 | 291300.0000 | 36700.0000 | 0.01907 (0.01907–0.01928) | 1.00000 (1.00000–1.00000) |
| `xor64` | 131071 | 1 | 400.0000 | 500.0000 | 291250.0000 | 36700.0000 | 0.01090 (0.01090–0.01105) | 0.80000 (0.80000–1.00000) |
| `lea64` | 131071 | 1 | 600.0000 | 1000.0000 | 150250.0000 | 110000.0000 | 0.0054545 (0.0054545–0.0054545) | 0.60000 (0.60000–0.60000) |
| `imul64` | 131071 | 1 | 500.0000 | 800.0000 | 113500.0000 | 110000.0000 | 0.0045455 (0.0045455–0.0046041) | 0.62500 (0.62500–0.62500) |
| `rol64` | 131071 | 1 | 300.0000 | 300.0000 | 1418000.0000 | 74100.0000 | 0.0040486 (0.0040323–0.0040928) | 0.87500 (0.66667–1.00000) |
| `shl64` | 131071 | 1 | 3400.0000 | 6500.0000 | 520400.0000 | 73300.0000 | 0.04638 (0.04632–0.04703) | 0.52308 (0.51515–0.52308) |
| `bswap64` | 131071 | 1 | 300.0000 | 300.0000 | 1251100.0000 | 36700.0000 | 0.0081744 (0.0081522–0.0081744) | 0.92857 (0.75000–1.00000) |
| `popcnt64` | 131071 | 1 | 400.0000 | 600.0000 | 3266900.0000 | 36700.0000 | 0.01155 (0.01090–0.01359) | 0.66667 (0.66667–0.83333) |
| `bsr64` | 131071 | 1 | 500.0000 | 700.0000 | 468100.0000 | 41600.0000 | 0.01186 (0.01174–0.01225) | 0.71429 (0.71429–0.71429) |
| `crc32c` | 131071 | 1 | 14100.0000 | 14100.0000 | 1618100.0000 | 110000.0000 | 0.12818 (0.12818–0.12830) | 1.00000 (1.00000–1.00000) |
| `div64` | 131071 | 1 | 1004600.0000 | 1004700.0000 | 3115950.0000 | 12188550.0000 | 0.08245 (0.08237–0.08378) | 1.00000 (0.99990–1.00388) |
| `adc64` | 131071 | 1 | 500.0000 | 700.0000 | 1689650.0000 | 58900.0000 | 0.0084818 (0.0084746–0.0084890) | 0.71429 (0.71429–0.71429) |
| `test_setnz` | 131071 | 1 | 500.0000 | 600.0000 | 453500.0000 | 37550.0000 | 0.01342 (0.01309–0.01362) | 0.83333 (0.83333–0.83333) |
| `test_cmov` | 131071 | 1 | 500.0000 | 800.0000 | 458800.0000 | 38800.0000 | 0.01289 (0.01202–0.01292) | 0.62500 (0.62500–0.62500) |
| `branch_half` | 131071 | 1 | 600.0000 | 110000.0000 | 60600.0000 | 91700.0000 | 0.0065431 (0.0065288–0.0065431) | 0.0054545 (0.0054545–0.0054545) |
| `branch_rare` | 131071 | 1 | 600.0000 | 84200.0000 | 61650.0000 | 82350.0000 | 0.0073126 (0.0072202–0.0073171) | 0.0071685 (0.0071259–0.0071770) |
| `branch_random` | 131071 | 1 | 113150.0000 | 375650.0000 | 1265050.0000 | 387750.0000 | 0.29493 (0.29058–0.30479) | 0.30262 (0.29796–0.30682) |
| `call_direct` | 131071 | 1 | 78850.0000 | 146600.0000 | 49300.0000 | 110000.0000 | 0.71468 (0.66667–0.71818) | 0.53752 (0.50035–0.53888) |
| `call_reg` | 131071 | 1 | 165200.0000 | 165000.0000 | 48700.0000 | 183300.0000 | 0.90125 (0.90076–0.90889) | 1.00121 (1.00121–1.00123) |
| `addss` | 131071 | 1 | 5600.0000 | 5500.0000 | 13200.0000 | 100400.0000 | 0.05536 (0.05473–0.05629) | 1.00000 (1.00000–1.00000) |
| `mulss` | 131071 | 1 | 4200.0000 | 4200.0000 | 15400.0000 | 146600.0000 | 0.02865 (0.02863–0.02879) | 1.00000 (1.00000–1.00000) |
| `divss` | 131071 | 1 | 6200.0000 | 6200.0000 | 25700.0000 | 293200.0000 | 0.02114 (0.02108–0.02115) | 1.00000 (1.00000–1.00000) |
| `sqrtss` | 131071 | 1 | 9800.0000 | 9800.0000 | 1800.0000 | 549800.0000 | 0.01782 (0.01782–0.01783) | 1.00000 (1.00000–1.00000) |
| `addsd` | 131071 | 1 | 5500.0000 | 5500.0000 | 11200.0000 | 101150.0000 | 0.05490 (0.05429–0.05583) | 1.00000 (1.00000–1.00000) |
| `mulsd` | 131071 | 1 | 76900.0000 | 76900.0000 | 82300.0000 | 146600.0000 | 0.52523 (0.52420–0.52729) | 1.00000 (1.00000–1.00523) |
| `divsd` | 131071 | 1 | 150400.0000 | 150400.0000 | 163200.0000 | 366500.0000 | 0.41037 (0.41037–0.41053) | 1.00000 (0.99934–1.00000) |
| `sqrtsd` | 131071 | 1 | 12000.0000 | 12000.0000 | 2000.0000 | 659700.0000 | 0.01819 (0.01819–0.01819) | 1.00000 (1.00000–1.00000) |
| `paddd` | 131071 | 4096 | 5.6396 | 5.6152 | 2636.8164 | 76438.7207 | 0.0000747 (0.0000726–0.0000768) | 1.00435 (1.00435–1.00435) |
| `pmulld` | 131071 | 1 | 500.0000 | 800.0000 | 2599300.0000 | 110100.0000 | 0.0045413 (0.0045413–0.0045998) | 0.62500 (0.62500–0.62500) |
| `pshufb` | 131071 | 1 | 700.0000 | 1200.0000 | 2582800.0000 | 73400.0000 | 0.0096618 (0.0095368–0.01057) | 0.59167 (0.58333–0.63636) |
| `addps` | 131071 | 1 | 8400.0000 | 8400.0000 | 1577200.0000 | 100450.0000 | 0.08384 (0.08276–0.08528) | 1.00000 (1.00000–1.01205) |
| `mulps` | 131071 | 1 | 5500.0000 | 5500.0000 | 1610200.0000 | 146700.0000 | 0.03808 (0.03752–0.03820) | 1.00000 (1.00000–1.01818) |
| `vpaddd` | 131071 | 1 | 256600.0000 | 256500.0000 | 1685250.0000 | 440000.0000 | 0.60797 (0.58318–0.71386) | 1.00039 (1.00000–1.00078) |
| `vpmulld` | 131071 | 1 | 700.0000 | 1000.0000 | 1686000.0000 | 439900.0000 | 0.0016367 (0.0015905–0.0018198) | 0.60000 (0.60000–0.70000) |
| `vpshufb` | 131071 | 1 | 1400.0000 | 2300.0000 | 1651300.0000 | 440000.0000 | 0.0034083 (0.0031818–0.0036910) | 0.60870 (0.60870–0.60870) |
| `vaddps` | 131071 | 1 | 15000.0000 | 15000.0000 | 1969500.0000 | 439900.0000 | 0.03466 (0.03410–0.04146) | 1.00671 (0.99338–1.01333) |
| `vmulps` | 131071 | 1 | 24400.0000 | 24400.0000 | 1968100.0000 | 440000.0000 | 0.05589 (0.05567–0.06645) | 1.00204 (1.00000–1.00820) |
| `lock_add` | 65535 | 1 | 77600.0000 | 128300.0000 | 1039250.0000 | 128300.0000 | 0.60249 (0.60171–0.60670) | 0.60568 (0.60249–0.60717) |
| `lock_xadd` | 65535 | 1 | 77800.0000 | 128300.0000 | 1120200.0000 | 128400.0000 | 0.60249 (0.56623–0.60592) | 0.60616 (0.60249–0.60656) |
| `xchg` | 65535 | 1 | 39300.0000 | 45850.0000 | 1582450.0000 | 45900.0000 | 0.85621 (0.85621–0.85808) | 0.85778 (0.85621–0.85808) |
| `lock_cmpxchg` | 65535 | 1 | 74800.0000 | 85200.0000 | 1735200.0000 | 82800.0000 | 0.90338 (0.90120–0.91554) | 0.87742 (0.87573–0.87793) |
| `lfence` | 65535 | 1 | 7800.0000 | 7800.0000 | 917850.0000 | 27500.0000 | 0.28364 (0.28364–0.28889) | 1.00000 (1.00000–1.00000) |
| `sfence` | 65535 | 1 | 7800.0000 | 7800.0000 | 917500.0000 | 27500.0000 | 0.28364 (0.28261–0.28413) | 1.00000 (1.00000–1.00000) |
| `mfence` | 65535 | 1 | 7800.0000 | 7800.0000 | 917550.0000 | 27500.0000 | 0.28364 (0.28261–0.28364) | 1.00000 (1.00000–1.00000) |
| `rep_movsb_64` | 8191 | 1 | 25250.0000 | 158500.0000 | 197900.0000 | 158100.0000 | 0.15997 (0.15929–0.16066) | 0.15799 (0.15245–0.15939) |
| `rep_movsq_64` | 8191 | 1 | 19900.0000 | 25500.0000 | 197450.0000 | 25600.0000 | 0.75382 (0.72101–0.78656) | 0.77996 (0.72727–0.78486) |
| `rep_stosq_64` | 8191 | 1 | 18400.0000 | 27100.0000 | 206100.0000 | 27500.0000 | 0.67273 (0.66667–0.72400) | 0.68209 (0.67273–0.72112) |
| `rep_movsb_4096` | 8191 | 1 | 1180700.0000 | 10124500.0000 | 538200.0000 | 9453700.0000 | 0.12485 (0.12468–0.12574) | 0.11677 (0.11651–0.11786) |
| `rep_movsq_4096` | 8191 | 1 | 1179850.0000 | 1324900.0000 | 536550.0000 | 1237600.0000 | 0.95429 (0.95306–0.95911) | 0.89146 (0.88935–0.89258) |
| `rep_stosq_4096` | 8191 | 1 | 1179900.0000 | 1237400.0000 | 428250.0000 | 1237350.0000 | 0.95369 (0.95237–0.96007) | 0.95372 (0.95314–0.95971) |
| `andn` | 65533 | 4096 | 457.2510 | 472.0337 | 1775.0732 | 18796.1548 | 0.02433 (0.02201–0.02485) | 0.96823 (0.96692–0.96899) |
| `tzcnt` | 65533 | 4096 | 365.7959 | 363.0615 | 1107.4951 | 18457.7148 | 0.01982 (0.01618–0.01991) | 1.00742 (1.00578–1.00853) |
| `blsr` | 65533 | 4096 | 407.6294 | 409.7656 | 1499.2065 | 18648.7183 | 0.02187 (0.02005–0.02221) | 0.99503 (0.99398–0.99672) |
| `blsi` | 65533 | 4096 | 366.0522 | 372.0703 | 1496.0449 | 18448.0469 | 0.01971 (0.01735–0.01993) | 0.98419 (0.98064–0.98885) |
| `bextr` | 65533 | 4096 | 602.5879 | 604.2480 | 1479.8096 | 30469.7754 | 0.01954 (0.01554–0.02033) | 0.99747 (0.99661–0.99846) |
| `bzhi` | 65533 | 4096 | 4.0283 | 3.9795 | 1240.1855 | 20951.0132 | 0.0001930 (0.0001683–0.0001952) | 1.01829 (1.01220–1.01863) |
| `shlx` | 65533 | 4096 | 337.1704 | 337.9761 | 2134.9487 | 18392.2119 | 0.01833 (0.01674–0.01836) | 0.99820 (0.99711–0.99949) |
| `shrx` | 65533 | 4096 | 351.2817 | 357.2144 | 2129.9805 | 18543.2495 | 0.01891 (0.01737–0.01912) | 0.98334 (0.98291–0.98460) |
| `rorx` | 65533 | 4096 | 443.9453 | 439.3188 | 3450.5005 | 18674.7559 | 0.02351 (0.01857–0.02414) | 1.01062 (1.00893–1.01151) |
| `pdep` | 65533 | 4096 | 3809.0942 | 3808.6426 | 2491.3330 | 196967.9565 | 0.02005 (0.01493–0.02082) | 1.0000032 (0.99861–1.00219) |
| `pext` | 65533 | 4096 | 4151.6357 | 4152.8564 | 2348.0103 | 133747.2290 | 0.03108 (0.02399–0.03342) | 0.9999941 (0.99927–1.00165) |
| `mulx` | 65533 | 4096 | 9540.4053 | 9540.3931 | 12186.9629 | 18522.3022 | 0.51709 (0.50101–0.52024) | 1.00061 (0.99849–1.00508) |
| `dpps` | 65533 | 1 | 3300.0000 | 3300.0000 | 1897150.0000 | 52000.0000 | 0.06340 (0.06322–0.06346) | 1.00000 (0.96970–1.00000) |
| `haddps` | 65533 | 1 | 5600.0000 | 5600.0000 | 1880550.0000 | 52900.0000 | 0.10586 (0.10448–0.11066) | 1.00000 (0.98214–1.00000) |
| `minmaxps` | 65533 | 1 | 2000.0000 | 2000.0000 | 1540450.0000 | 128300.0000 | 0.01579 (0.01559–0.01637) | 1.00000 (1.00000–1.00000) |
| `shufps` | 65533 | 4096 | 5.5908 | 5.5908 | 2089.0991 | 37977.6123 | 0.0001489 (0.0001310–0.0001530) | 1.00000 (0.99565–1.00000) |
| `fma128` | 65533 | 1 | 65500.0000 | 65500.0000 | 831000.0000 | 122200.0000 | 0.53601 (0.53557–0.53682) | 1.00000 (1.00000–1.00000) |
| `fma256` | 65533 | 1 | 128300.0000 | 128300.0000 | 864550.0000 | 297500.0000 | 0.43160 (0.43126–0.46790) | 1.00000 (0.99922–1.00000) |
| `vperm2f128` | 65533 | 1 | 400.0000 | 1000.0000 | 777550.0000 | 128300.0000 | 0.0034630 (0.0031177–0.0038388) | 0.40000 (0.40000–0.40000) |
| `vpermps` | 65533 | 1 | 128300.0000 | 128300.0000 | 953450.0000 | 245700.0000 | 0.52344 (0.52218–0.64343) | 1.00000 (0.99922–1.00000) |
| `vblendps` | 65533 | 1 | 128400.0000 | 128500.0000 | 2041750.0000 | 224000.0000 | 0.57376 (0.57321–0.57545) | 0.99922 (0.99767–1.00000) |
| `cvt_roundtrip` | 65533 | 1 | 2600.0000 | 2600.0000 | 1706100.0000 | 219900.0000 | 0.01198 (0.01182–0.01228) | 1.00000 (1.00000–1.00000) |
| `vcvt_roundtrip` | 65533 | 1 | 368200.0000 | 368200.0000 | 2407450.0000 | 714800.0000 | 0.51794 (0.51518–0.55350) | 0.99973 (0.99891–1.00027) |
| `scalar_convert` | 65533 | 1 | 132100.0000 | 132100.0000 | 1786650.0000 | 148350.0000 | 0.89016 (0.88956–0.89076) | 1.00000 (0.99924–1.00000) |
| `pshufd` | 65533 | 4096 | 5.5908 | 5.5908 | 2100.9521 | 37609.4360 | 0.0001504 (0.0001439–0.0001530) | 1.00000 (1.00000–1.00000) |
| `palignr` | 65533 | 4096 | 5.5908 | 5.5908 | 2112.9761 | 38094.0063 | 0.0001504 (0.0001441–0.0001533) | 1.00000 (1.00000–1.00000) |
| `pmaddwd` | 65533 | 4096 | 5.6396 | 5.6396 | 4288.3545 | 37635.3027 | 0.0001519 (0.0001478–0.0001542) | 1.00000 (1.00000–1.00433) |
| `pmaddubsw` | 65533 | 4096 | 5.6396 | 5.6396 | 4283.5449 | 62132.8125 | 0.0000933 (0.0000853–0.0000950) | 1.00000 (1.00000–1.00000) |
| `psadbw` | 65533 | 4096 | 5.7373 | 5.7373 | 4239.9414 | 38320.2393 | 0.0001554 (0.0001431–0.0001561) | 0.99576 (0.99574–1.00000) |
| `punpcklbw` | 65533 | 4096 | 5.6396 | 5.6396 | 4204.6875 | 37543.4448 | 0.0001528 (0.0001446–0.0001545) | 1.00000 (1.00000–1.00000) |
| `packuswb` | 65533 | 4096 | 5.6396 | 5.6396 | 4242.2974 | 37914.2944 | 0.0001534 (0.0001467–0.0001543) | 1.00000 (1.00000–1.00000) |
| `pblendw` | 65533 | 4096 | 5.6396 | 5.6396 | 4123.8770 | 39062.5610 | 0.0001533 (0.0001414–0.0001541) | 1.00000 (1.00000–1.00000) |
| `pmovmskb` | 65533 | 4096 | 5.6641 | 5.6152 | 4035.5225 | 38039.4043 | 0.0001538 (0.0001459–0.0001549) | 1.00870 (1.00866–1.00870) |
| `add64_one` | 32749 | 1 | 200.0000 | 200.0000 | 30400.0000 | 9300.0000 | 0.02174 (0.02151–0.02174) | 1.00000 (1.00000–1.00000) |
| `add64_four` | 32749 | 1 | 300.0000 | 300.0000 | 138850.0000 | 36700.0000 | 0.0081967 (0.0081744–0.0082873) | 1.00000 (1.00000–1.00000) |
| `add64_eight` | 32749 | 1 | 600.0000 | 600.0000 | 287950.0000 | 73300.0000 | 0.0081855 (0.0081855–0.0081855) | 1.00000 (1.00000–1.00000) |
| `add64_parallel` | 32749 | 1 | 300.0000 | 300.0000 | 206500.0000 | 20700.0000 | 0.01449 (0.01442–0.01463) | 1.00000 (1.00000–1.50000) |
| `imul64_one` | 32749 | 1 | 200.0000 | 300.0000 | 28600.0000 | 27500.0000 | 0.0072596 (0.0036364–0.0072727) | 0.66667 (0.33333–0.66667) |
| `imul64_four` | 32749 | 1 | 400.0000 | 900.0000 | 138500.0000 | 109900.0000 | 0.0036397 (0.0036364–0.0036397) | 0.44444 (0.44444–0.50000) |
| `imul64_eight` | 32749 | 1 | 800.0000 | 1700.0000 | 287400.0000 | 219800.0000 | 0.0036397 (0.0036364–0.0036397) | 0.47059 (0.47059–0.50000) |
| `imul64_parallel` | 32749 | 1 | 300.0000 | 500.0000 | 389850.0000 | 55000.0000 | 0.0054545 (0.0054545–0.0054645) | 0.60000 (0.50000–0.60000) |
| `addss_one` | 32749 | 1 | 2000.0000 | 2000.0000 | 5650.0000 | 24800.0000 | 0.08300 (0.08065–0.08468) | 1.00000 (1.00000–1.05000) |
| `addss_four` | 32749 | 1 | 6200.0000 | 6200.0000 | 810200.0000 | 100050.0000 | 0.06231 (0.06145–0.06372) | 1.00000 (1.00000–1.00000) |
| `addss_eight` | 32749 | 1 | 13500.0000 | 13500.0000 | 1617700.0000 | 197050.0000 | 0.06842 (0.06768–0.06923) | 1.00000 (1.00000–1.00741) |
| `addss_parallel` | 32749 | 1 | 6100.0000 | 6100.0000 | 1321300.0000 | 51100.0000 | 0.11937 (0.11937–0.12103) | 1.00000 (1.00000–1.01667) |
| `vaddps_one` | 32749 | 1 | 8700.0000 | 8750.0000 | 490050.0000 | 109900.0000 | 0.08140 (0.08007–0.09663) | 1.00000 (1.00000–1.01149) |
| `vaddps_four` | 32749 | 1 | 25850.0000 | 25700.0000 | 1264400.0000 | 439600.0000 | 0.05902 (0.05878–0.06701) | 1.00390 (1.00000–1.01167) |
| `vaddps_eight` | 32749 | 1 | 41500.0000 | 41400.0000 | 2446500.0000 | 879250.0000 | 0.04730 (0.04711–0.05340) | 1.00121 (0.99284–1.00733) |
| `vaddps_parallel` | 32749 | 1 | 27800.0000 | 27800.0000 | 2451650.0000 | 219900.0000 | 0.12665 (0.12642–0.19882) | 1.00000 (1.00000–1.00361) |

### Repeat

| Case | Trips | Calls | Signed AOT | Warm JIT | Interpreter | Rosetta 2 | AOT / Rosetta | AOT / JIT |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `add32` | 131071 | 1 | 700.0000 | 700.0000 | 287500.0000 | 36200.0000 | 0.01934 (0.01928–0.01934) | 1.00000 (1.00000–1.00000) |
| `add64` | 131071 | 1 | 700.0000 | 700.0000 | 287550.0000 | 36200.0000 | 0.01934 (0.01928–0.01934) | 1.00000 (1.00000–1.00000) |
| `xor64` | 131071 | 1 | 400.0000 | 400.0000 | 287800.0000 | 36200.0000 | 0.01102 (0.0082873–0.01105) | 0.80000 (0.75000–1.00000) |
| `lea64` | 131071 | 1 | 500.0000 | 1000.0000 | 149200.0000 | 108500.0000 | 0.0050352 (0.0046125–0.0055300) | 0.57778 (0.55556–0.60000) |
| `imul64` | 131071 | 1 | 500.0000 | 800.0000 | 111850.0000 | 108500.0000 | 0.0046083 (0.0046083–0.0046083) | 0.62500 (0.62500–0.62500) |
| `rol64` | 131071 | 1 | 300.0000 | 300.0000 | 1407950.0000 | 73100.0000 | 0.0040735 (0.0029851–0.0041040) | 0.87500 (0.66667–1.00000) |
| `shl64` | 131071 | 1 | 3300.0000 | 6400.0000 | 331800.0000 | 72400.0000 | 0.04564 (0.04558–0.04696) | 0.51562 (0.50769–0.52308) |
| `bswap64` | 131071 | 1 | 300.0000 | 300.0000 | 1242700.0000 | 36200.0000 | 0.0082645 (0.0060241–0.0082873) | 1.00000 (0.66667–1.00000) |
| `popcnt64` | 131071 | 1 | 400.0000 | 600.0000 | 3149650.0000 | 36200.0000 | 0.01105 (0.01105–0.01201) | 0.66667 (0.66667–0.66667) |
| `bsr64` | 131071 | 1 | 400.0000 | 700.0000 | 459000.0000 | 40200.0000 | 0.01028 (0.0099502–0.01087) | 0.57143 (0.57143–0.66667) |
| `crc32c` | 131071 | 1 | 13900.0000 | 13900.0000 | 1599250.0000 | 108500.0000 | 0.12891 (0.12807–0.12995) | 1.00000 (0.99281–1.00714) |
| `div64` | 131071 | 1 | 994450.0000 | 991400.0000 | 2992050.0000 | 11763100.0000 | 0.08404 (0.08267–0.08467) | 1.00287 (0.98580–1.00853) |
| `adc64` | 131071 | 1 | 500.0000 | 600.0000 | 1670950.0000 | 58100.0000 | 0.0083665 (0.0075047–0.0085911) | 0.71429 (0.66667–0.71429) |
| `test_setnz` | 131071 | 1 | 500.0000 | 600.0000 | 444950.0000 | 36400.0000 | 0.01377 (0.01359–0.01381) | 0.83333 (0.83333–1.00000) |
| `test_cmov` | 131071 | 1 | 500.0000 | 800.0000 | 449050.0000 | 38200.0000 | 0.01305 (0.01140–0.01309) | 0.62500 (0.57143–0.62500) |
| `branch_half` | 131071 | 1 | 600.0000 | 108500.0000 | 59600.0000 | 90500.0000 | 0.0066298 (0.0060386–0.0066298) | 0.0055249 (0.0050302–0.0055300) |
| `branch_rare` | 131071 | 1 | 600.0000 | 83050.0000 | 60700.0000 | 82000.0000 | 0.0073171 (0.0073082–0.0073171) | 0.0072202 (0.0070012–0.0072727) |
| `branch_random` | 131071 | 1 | 112800.0000 | 361650.0000 | 1144500.0000 | 378300.0000 | 0.29623 (0.29372–0.29966) | 0.31055 (0.30502–0.31394) |
| `call_direct` | 131071 | 1 | 73050.0000 | 144700.0000 | 53300.0000 | 108500.0000 | 0.67587 (0.66727–0.70509) | 0.50726 (0.50035–0.50726) |
| `call_reg` | 131071 | 1 | 163150.0000 | 162900.0000 | 53650.0000 | 180800.0000 | 0.91296 (0.90097–0.92095) | 1.01258 (1.00000–1.01474) |
| `addss` | 131071 | 1 | 5500.0000 | 5500.0000 | 12900.0000 | 94350.0000 | 0.05772 (0.05653–0.05895) | 1.00000 (1.00000–1.01818) |
| `mulss` | 131071 | 1 | 4200.0000 | 4100.0000 | 15100.0000 | 144600.0000 | 0.02903 (0.02903–0.02972) | 1.00000 (1.00000–1.02439) |
| `divss` | 131071 | 1 | 6100.0000 | 6100.0000 | 25300.0000 | 285650.0000 | 0.02135 (0.02109–0.02225) | 1.00000 (1.00000–1.01639) |
| `sqrtss` | 131071 | 1 | 9700.0000 | 9700.0000 | 1700.0000 | 518850.0000 | 0.01811 (0.01788–0.01912) | 1.00000 (1.00000–1.01031) |
| `addsd` | 131071 | 1 | 5500.0000 | 5500.0000 | 11000.0000 | 94250.0000 | 0.05766 (0.05670–0.05938) | 1.00000 (1.00000–1.01852) |
| `mulsd` | 131071 | 1 | 76250.0000 | 75900.0000 | 81000.0000 | 144600.0000 | 0.53181 (0.52974–0.56620) | 1.00852 (1.00000–1.01319) |
| `divsd` | 131071 | 1 | 148500.0000 | 148500.0000 | 161000.0000 | 356150.0000 | 0.41593 (0.41067–0.42727) | 1.00501 (0.99933–1.01347) |
| `sqrtsd` | 131071 | 1 | 11900.0000 | 11800.0000 | 1900.0000 | 641600.0000 | 0.01843 (0.01825–0.01932) | 1.00840 (1.00000–1.01695) |
| `paddd` | 131071 | 4096 | 5.5664 | 5.5420 | 2574.9268 | 70074.4629 | 0.0000797 (0.0000793–0.0000801) | 1.01100 (1.00441–1.01762) |
| `pmulld` | 131071 | 1 | 500.0000 | 800.0000 | 2554250.0000 | 105000.0000 | 0.0046406 (0.0046083–0.0050302) | 0.62500 (0.62500–0.62500) |
| `pshufb` | 131071 | 1 | 700.0000 | 1100.0000 | 2509000.0000 | 67750.0000 | 0.01056 (0.0096819–0.01057) | 0.63636 (0.63636–0.63636) |
| `addps` | 131071 | 1 | 8300.0000 | 8200.0000 | 1554600.0000 | 96200.0000 | 0.08614 (0.08461–0.08802) | 1.01205 (1.00000–1.02469) |
| `mulps` | 131071 | 1 | 5500.0000 | 5500.0000 | 1559900.0000 | 134500.0000 | 0.03951 (0.03804–0.04148) | 1.00909 (1.00000–1.03774) |
| `vpaddd` | 131071 | 1 | 253500.0000 | 253100.0000 | 1661300.0000 | 325750.0000 | 0.77169 (0.74651–0.79748) | 1.01145 (1.00039–1.02304) |
| `vpmulld` | 131071 | 1 | 600.0000 | 1000.0000 | 1656050.0000 | 345450.0000 | 0.0018459 (0.0017831–0.0018727) | 0.65152 (0.60000–0.66667) |
| `vpshufb` | 131071 | 1 | 1400.0000 | 2300.0000 | 1628700.0000 | 362800.0000 | 0.0038589 (0.0037413–0.0040498) | 0.60870 (0.60870–0.63636) |
| `vaddps` | 131071 | 1 | 14800.0000 | 14700.0000 | 1922200.0000 | 330400.0000 | 0.04400 (0.04235–0.04593) | 1.00678 (1.00000–1.01379) |
| `vmulps` | 131071 | 1 | 24100.0000 | 24100.0000 | 1923950.0000 | 354650.0000 | 0.06787 (0.06702–0.07145) | 1.00826 (1.00000–1.02119) |
| `lock_add` | 65535 | 1 | 76800.0000 | 126600.0000 | 966550.0000 | 126600.0000 | 0.60730 (0.60537–0.61532) | 0.60753 (0.60269–0.61453) |
| `lock_xadd` | 65535 | 1 | 76800.0000 | 126600.0000 | 1095350.0000 | 126600.0000 | 0.60664 (0.58847–0.61453) | 0.60921 (0.60664–0.61532) |
| `xchg` | 65535 | 1 | 38800.0000 | 45200.0000 | 1217250.0000 | 45200.0000 | 0.86630 (0.85749–0.87168) | 0.85841 (0.85839–0.86947) |
| `lock_cmpxchg` | 65535 | 1 | 73800.0000 | 84100.0000 | 1738000.0000 | 81600.0000 | 0.90559 (0.90229–0.91554) | 0.87987 (0.87753–0.89894) |
| `lfence` | 65535 | 1 | 7700.0000 | 7700.0000 | 906600.0000 | 25100.0000 | 0.28729 (0.28309–0.30522) | 1.00649 (1.00000–1.02667) |
| `sfence` | 65535 | 1 | 7700.0000 | 7700.0000 | 905100.0000 | 25200.0000 | 0.28919 (0.28413–0.30769) | 1.01299 (1.00000–1.02632) |
| `mfence` | 65535 | 1 | 7700.0000 | 7700.0000 | 906050.0000 | 25700.0000 | 0.28782 (0.28571–0.30645) | 1.01299 (1.00000–1.02667) |
| `rep_movsb_64` | 8191 | 1 | 24250.0000 | 156650.0000 | 196650.0000 | 156000.0000 | 0.15746 (0.15007–0.15951) | 0.15241 (0.14179–0.15867) |
| `rep_movsq_64` | 8191 | 1 | 19500.0000 | 25050.0000 | 197400.0000 | 25850.0000 | 0.73896 (0.72325–0.77108) | 0.76096 (0.72527–0.78000) |
| `rep_stosq_64` | 8191 | 1 | 18100.0000 | 25100.0000 | 200550.0000 | 26400.0000 | 0.67279 (0.66544–0.69600) | 0.69661 (0.66544–0.72289) |
| `rep_movsb_4096` | 8191 | 1 | 1165100.0000 | 9867450.0000 | 531500.0000 | 9203250.0000 | 0.12614 (0.12511–0.12779) | 0.11768 (0.11701–0.11855) |
| `rep_movsq_4096` | 8191 | 1 | 1164150.0000 | 1308350.0000 | 530700.0000 | 1221400.0000 | 0.95868 (0.94995–0.97110) | 0.89172 (0.88593–0.89775) |
| `rep_stosq_4096` | 8191 | 1 | 1166200.0000 | 1217500.0000 | 421900.0000 | 1220650.0000 | 0.95813 (0.94960–0.96431) | 0.96015 (0.95114–0.97024) |
| `andn` | 65533 | 4096 | 452.1851 | 465.4053 | 1736.5723 | 17582.5806 | 0.02575 (0.02560–0.02598) | 0.97341 (0.97057–0.97650) |
| `tzcnt` | 65533 | 4096 | 361.3281 | 358.2031 | 1084.9121 | 17593.5425 | 0.02053 (0.02047–0.02068) | 1.01154 (1.00747–1.01516) |
| `blsr` | 65533 | 4096 | 402.6978 | 403.6011 | 1469.7876 | 17562.1826 | 0.02295 (0.02277–0.02300) | 0.99864 (0.99367–1.00438) |
| `blsi` | 65533 | 4096 | 361.8530 | 367.0898 | 1473.9014 | 17486.1084 | 0.02069 (0.02051–0.02095) | 0.98683 (0.98172–0.99132) |
| `bextr` | 65533 | 4096 | 596.0205 | 595.4468 | 1443.5547 | 29284.6069 | 0.02011 (0.01995–0.02047) | 0.99980 (0.99469–1.00638) |
| `bzhi` | 65533 | 4096 | 3.9429 | 3.9062 | 1211.6211 | 19551.0132 | 0.0002018 (0.0002002–0.0002032) | 1.01242 (1.00637–1.02548) |
| `shlx` | 65533 | 4096 | 333.7402 | 333.0322 | 2091.6260 | 17533.3374 | 0.01892 (0.01880–0.01899) | 1.00445 (0.99890–1.01460) |
| `shrx` | 65533 | 4096 | 347.0215 | 351.0986 | 2089.6606 | 17506.1035 | 0.01973 (0.01964–0.01996) | 0.98925 (0.98554–1.00028) |
| `rorx` | 65533 | 4096 | 438.2324 | 427.7832 | 3385.2173 | 17509.6436 | 0.02496 (0.02487–0.02518) | 1.02035 (1.01572–1.03157) |
| `pdep` | 65533 | 4096 | 3726.8555 | 3705.8960 | 2369.3604 | 177483.0811 | 0.02099 (0.02094–0.02109) | 1.00465 (1.00015–1.01042) |
| `pext` | 65533 | 4096 | 4071.9482 | 4063.5742 | 2215.7349 | 120773.9502 | 0.03359 (0.03351–0.03379) | 1.00173 (0.99713–1.00533) |
| `mulx` | 65533 | 4096 | 9323.7183 | 9316.9434 | 11920.8252 | 17779.9194 | 0.52446 (0.52176–0.52556) | 0.99930 (0.99588–1.00185) |
| `dpps` | 65533 | 1 | 3200.0000 | 3200.0000 | 1848950.0000 | 51100.0000 | 0.06262 (0.06250–0.06596) | 1.00000 (1.00000–1.06667) |
| `haddps` | 65533 | 1 | 5500.0000 | 5400.0000 | 1842900.0000 | 48500.0000 | 0.11236 (0.10989–0.11715) | 1.01852 (1.00000–1.06000) |
| `minmaxps` | 65533 | 1 | 2000.0000 | 2000.0000 | 1505800.0000 | 126600.0000 | 0.01580 (0.01580–0.01587) | 1.00000 (1.00000–1.05263) |
| `shufps` | 65533 | 4096 | 5.5420 | 5.5176 | 2039.6606 | 35076.0132 | 0.0001574 (0.0001562–0.0001587) | 1.01327 (1.00442–1.08654) |
| `fma128` | 65533 | 1 | 64700.0000 | 64600.0000 | 808700.0000 | 120600.0000 | 0.54137 (0.53648–0.54312) | 1.01081 (1.00153–1.02422) |
| `fma256` | 65533 | 1 | 126600.0000 | 126550.0000 | 851800.0000 | 232650.0000 | 0.54713 (0.54358–0.55135) | 1.01185 (1.00000–1.02387) |
| `vperm2f128` | 65533 | 1 | 400.0000 | 1000.0000 | 768550.0000 | 103900.0000 | 0.0038480 (0.0038462–0.0040858) | 0.40000 (0.40000–0.40000) |
| `vpermps` | 65533 | 1 | 126650.0000 | 126600.0000 | 940350.0000 | 196200.0000 | 0.65293 (0.64526–0.65392) | 1.01343 (1.00079–1.06730) |
| `vblendps` | 65533 | 1 | 126700.0000 | 126600.0000 | 1977700.0000 | 202700.0000 | 0.62497 (0.58595–0.62568) | 1.01302 (1.00000–1.06816) |
| `cvt_roundtrip` | 65533 | 1 | 2600.0000 | 2500.0000 | 1632500.0000 | 216950.0000 | 0.01198 (0.01198–0.01248) | 1.02000 (1.00000–1.04348) |
| `vcvt_roundtrip` | 65533 | 1 | 364800.0000 | 363200.0000 | 2295300.0000 | 632500.0000 | 0.58130 (0.57409–0.59209) | 1.00753 (1.00000–1.05730) |
| `scalar_convert` | 65533 | 1 | 131950.0000 | 130200.0000 | 2141850.0000 | 146300.0000 | 0.90226 (0.90164–0.94016) | 1.01381 (1.00457–1.08036) |
| `pshufd` | 65533 | 4096 | 5.5176 | 5.5176 | 2049.5850 | 35072.9736 | 0.0001577 (0.0001573–0.0001583) | 1.00000 (1.00000–1.00442) |
| `palignr` | 65533 | 4096 | 5.5176 | 5.5176 | 2060.7788 | 35051.4038 | 0.0001576 (0.0001570–0.0001583) | 1.00000 (1.00000–1.00439) |
| `pmaddwd` | 65533 | 4096 | 5.5664 | 5.5664 | 4152.2949 | 35058.2275 | 0.0001586 (0.0001582–0.0001599) | 1.00000 (1.00000–1.00881) |
| `pmaddubsw` | 65533 | 4096 | 5.5664 | 5.5664 | 4163.9893 | 57407.5806 | 0.0000971 (0.0000967–0.0000976) | 1.00000 (1.00000–1.00439) |
| `psadbw` | 65533 | 4096 | 5.6641 | 5.6641 | 4128.0640 | 35089.1479 | 0.0001616 (0.0001607–0.0001624) | 1.00000 (0.99569–1.00433) |
| `punpcklbw` | 65533 | 4096 | 5.5664 | 5.5664 | 4113.3179 | 35025.3418 | 0.0001589 (0.0001582–0.0001604) | 1.00000 (1.00000–1.00441) |
| `packuswb` | 65533 | 4096 | 5.5664 | 5.5664 | 4129.4189 | 35141.5771 | 0.0001585 (0.0001580–0.0001595) | 1.00000 (1.00000–1.01316) |
| `pblendw` | 65533 | 4096 | 5.5664 | 5.5664 | 4043.2495 | 35165.6616 | 0.0001585 (0.0001578–0.0001595) | 1.00000 (1.00000–1.01316) |
| `pmovmskb` | 65533 | 4096 | 5.5908 | 5.5420 | 3962.3413 | 35922.9858 | 0.0001559 (0.0001553–0.0001564) | 1.00881 (1.00439–1.01754) |
| `add64_one` | 32749 | 1 | 200.0000 | 200.0000 | 29250.0000 | 9050.0000 | 0.02198 (0.02198–0.02381) | 1.00000 (1.00000–1.00000) |
| `add64_four` | 32749 | 1 | 300.0000 | 300.0000 | 136300.0000 | 36200.0000 | 0.0082873 (0.0082873–0.0090361) | 1.00000 (1.00000–1.00000) |
| `add64_eight` | 32749 | 1 | 600.0000 | 600.0000 | 284100.0000 | 72300.0000 | 0.0082988 (0.0082988–0.0090498) | 1.00000 (1.00000–1.00000) |
| `add64_parallel` | 32749 | 1 | 300.0000 | 300.0000 | 201600.0000 | 20400.0000 | 0.01471 (0.01463–0.01478) | 1.00000 (1.00000–1.00000) |
| `imul64_one` | 32749 | 1 | 100.0000 | 300.0000 | 27900.0000 | 27100.0000 | 0.0040656 (0.0036900–0.0073801) | 0.41667 (0.33333–0.66667) |
| `imul64_four` | 32749 | 1 | 400.0000 | 800.0000 | 136600.0000 | 108400.0000 | 0.0036900 (0.0036900–0.0038132) | 0.50000 (0.44444–0.50000) |
| `imul64_eight` | 32749 | 1 | 800.0000 | 1600.0000 | 283400.0000 | 216900.0000 | 0.0036563 (0.0035264–0.0036883) | 0.47059 (0.43750–0.47059) |
| `imul64_parallel` | 32749 | 1 | 300.0000 | 500.0000 | 383350.0000 | 54200.0000 | 0.0055351 (0.0055249–0.0059761) | 0.60000 (0.50000–0.60000) |
| `addss_one` | 32749 | 1 | 2000.0000 | 2000.0000 | 5300.0000 | 24350.0000 | 0.08234 (0.08097–0.08475) | 1.00000 (1.00000–1.00000) |
| `addss_four` | 32749 | 1 | 6100.0000 | 6100.0000 | 799150.0000 | 98250.0000 | 0.06259 (0.06157–0.06476) | 1.00000 (1.00000–1.01639) |
| `addss_eight` | 32749 | 1 | 13300.0000 | 13300.0000 | 1591250.0000 | 193300.0000 | 0.06975 (0.06768–0.07162) | 1.00376 (1.00000–1.01504) |
| `addss_parallel` | 32749 | 1 | 6000.0000 | 6000.0000 | 1293400.0000 | 50300.0000 | 0.12103 (0.12103–0.12987) | 1.00833 (1.00000–1.01667) |
| `vaddps_one` | 32749 | 1 | 8650.0000 | 8600.0000 | 482300.0000 | 87800.0000 | 0.09909 (0.09784–0.10444) | 1.01156 (1.00000–1.02326) |
| `vaddps_four` | 32749 | 1 | 25600.0000 | 25400.0000 | 1246650.0000 | 371200.0000 | 0.06950 (0.06871–0.07070) | 1.00787 (1.00391–1.01575) |
| `vaddps_eight` | 32749 | 1 | 41200.0000 | 41000.0000 | 2408150.0000 | 747200.0000 | 0.05524 (0.05497–0.05622) | 1.00608 (1.00242–1.01463) |
| `vaddps_parallel` | 32749 | 1 | 27500.0000 | 27400.0000 | 2410450.0000 | 57900.0000 | 0.47468 (0.45799–0.48014) | 1.00366 (1.00000–1.01460) |
