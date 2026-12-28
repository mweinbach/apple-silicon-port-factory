# Fragment branch costs on Apple Silicon

> **Archived (`legacy-rust`):** Pre-cutover shader investigation referencing the retired Rust `tools/shader-promotion/` harness and `crates/` archived on the deletion-protected `legacy-rust` branch (`archive/legacy-rust` tag).

On the M3 Ultra, the first G-buffer fragment entry in this investigation
had 1,804 static AIR branches. Its source DXIL had 89. Metal Shader
Converter 4.0.1 produced 82. The original native path recreated descriptor
selection, failure handling and lane synchronization around individual
accesses. In particular, **79 guarded texture sites** produced 79 null
queries, 58 quad-any operations and 54 ballots. Those guards protect
real cases, including a helper lane selecting a hole in a sparse table.

Of the 1,722 excess entry branches, 930 were conditional and 792 were
unconditional. The latter include jumps to rejoin code after a check.
In the native entry, 236 branches tested a pointer against null, 79
branched on a texture null query and 49 branched directly on the result
of a page lookup. These are comparisons against the immediate condition
in AIR. Inlined checks can also appear as scalar, bit or range tests.

## What the counts mean

The first guest entry had 44 conditional branches, 45 unconditional
branches and 225 phi nodes. The corresponding Apple entry had 44, 38
and 225. The initial native entry had 974, 830 and 2,397. Both compiled
entries contained 52 texture reads and 15 texture sample instructions.
The first native **module** contained 127 reads and 64 samples. Packed
format handling, LOD correction, and the hardware path can all contribute
sites to the same operation. At runtime a lane chooses one path.

Use the [static counter](../tools/shader-promotion/README.md) on the
original DXIL disassembly and on each exact compiled library. Check the
guest, root signature, pipeline recipe, reflected access, target and
library digests before comparing. Count entries and complete modules
separately. A helper call can lower the entry count without reducing
executed work. AIR can still change during device pipeline compilation.

| Cumulative change | First entry | Conditional | First module | Second entry | Second module |
|---|---:|---:|---:|---:|---:|
| Apple reference | 82 | 44 | 82 | 87 | 89 |
| Native starting point | 1,804 | 974 | 2,460 | 1,873 | 2,556 |
| Original local slot reuse | 1,080 | 564 | 1,736 | 1,149 | 1,832 |
| Shared gradient filter | 993 | 532 | 1,237 | 1,038 | 1,282 |
| Shared packed fallback | 989 | 532 | 1,140 | 1,034 | 1,185 |
| Native control flow after the last derivative | 911 | 487 | 1,062 | 952 | 1,103 |
| Slot reuse through agreeing incoming edges | 832 | 439 | 978 | 873 | 1,019 |
| Group independent texture reads | 744 | 395 | 890 | 785 | 931 |
| Vote once per read-only loop iteration | 701 | 382 | 830 | 729 | 875 |
| Check adjacent fields of a structured SRV | 643 | 353 | 772 | 661 | 807 |
| Specialize one- and two-tap gradient lines | 643 | 353 | 775 | 661 | 810 |
| Prove coordinate conversion bounds | 583 | 313 | 715 | 601 | 750 |
| Load immutable root CBVs in constant memory | 507 | 275 | 639 | 519 | 668 |
| Share the texture record base | 431 | 219 | 563 | 438 | 587 |
| Derive mip dimensions from a checked base | 407 | 203 | 539 | 414 | 563 |
| Predicate exceptional scalar inputs safely | 335 | 175 | 467 | 342 | 491 |
| Select a safe page address before a lookup | 293 | 154 | 425 | 298 | 447 |
| Share explicit-level filtering | 261 | 138 | 402 | 278 | 419 |
| Keep field groups through scalar unpacking | 250 | 132 | 391 | 267 | 408 |
| Reuse aligned directory pages | 250 | 132 | 391 | 267 | 408 |
| Use checked constant-memory reads for fixed SRV tables | 201 | 108 | 342 | 214 | 355 |
| Check a group of page suffixes once | 186 | 99 | 327 | 199 | 340 |
| Keep local channels in vector values | 186 | 99 | 327 | 199 | 340 |
| Reuse explicit levels while the quotient is fixed | 187 | 100 | 328 | 200 | 341 |
| Keep agreeing checked slots through a join | 185 | 99 | 326 | 198 | 339 |
| Reuse a checked mip-zero query | 181 | 95 | 322 | 194 | 335 |
| Combine iteration voting | 179 | 91 | 320 | 192 | 333 |
| Share the first mip fetch | 179 | 91 | 314 | 192 | 327 |
| Add explicit endpoint fetches | 179 | 91 | 319 | 192 | 332 |
| Share null checks, omit endpoint fetches | 150 | 76 | 287 | 161 | 298 |
| Also keep the original iteration vote | 152 | 80 | 289 | 163 | 300 |
| Enable both endpoint fetches and combined voting | 157 | 80 | 298 | 168 | 309 |
| Prove that distinct clamped mips require a real texture | 144 | 76 | 281 | 155 | 292 |
| Recognize required joins after the masked loops | 139 | 73 | 276 | 150 | 287 |
| Merge matching terminal color expressions | 135 | 71 | 272 | 146 | 283 |
| Reuse the finite range of texture coordinates | 135 | 71 | 272 | 146 | 283 |
| Compute page rank alongside the availability check | 131 | 69 | 268 | 142 | 279 |
| Read invariant directory fields under the same tag | 127 | 67 | 264 | 138 | 275 |
| Skip closed zero-result regions for null views | 115 | 63 | 252 | 126 | 263 |
| Apply scalar identities and ordered saturation | 115 | 63 | 252 | 126 | 263 |
| Share the packed 2D tap calculation | 115 | 63 | 221 | 126 | 232 |
| Complement ordered comparisons for unordered predicates | 115 | 63 | 221 | 126 | 232 |
| Guard the input to a square root | 111 | 61 | 217 | 122 | 228 |
| Move matching arithmetic to a join | 90 | 54 | 196 | 101 | 207 |
| Reuse tap positions across linear mips | 90 | 54 | 206 | 101 | 217 |
| Dispatch proven explicit mip endpoints | 90 | 54 | 211 | 101 | 222 |
| Combine adjacent scalar tests | 88 | 52 | 209 | 98 | 219 |
| Bypass empty jumps and repair phi edges | 86 | 51 | 207 | 96 | 217 |
| Select a safe owner for the directory | 84 | 50 | 205 | 94 | 215 |
| Retain words from the first constant row | 82 | 49 | 203 | 92 | 213 |
| Reuse gradient axes within each block | 90 | 55 | 242 | 100 | 252 |
| Carry the same axes across single-predecessor edges | 90 | 55 | 242 | 100 | 252 |
| Share the builder between distinct gradient groups | 82 | 49 | 238 | 92 | 248 |
| Select the first required mip neighborhood | 80 | 47 | 236 | 90 | 246 |

The table counts `br` as in the initial report. Count `switch` separately.
The 150-branch entry has four switches with two cases and a default each.
It has 154 control-flow sites and 238 outgoing edges. The 152-branch entry
has no switches and 232 outgoing edges. The respective modules have eight
and four switches. The unmodified native module has three. Both entry
counts and module counts can matter when choosing a build. All counts
were checked against an independent parse of the saved AIR.

The group beginning with distinct clamped mips continues from the 152-branch control, with
the original iteration vote and no extra endpoint fetches. The
115-branch entry has 52 unconditional jumps, 178 outgoing edges,
361 phis and no switches. The complete module has four switches.
It still performs four texture null queries and contains four
quad-any calls, two ballots and eight calls that report denied
access. All 52 texture reads are still present in the entry.
These are static instruction counts. The total number of reads
on an individual invocation depends on the input and loop counts.

The 115-branch result closes 1,689 of the 1,722 excess branches
relative to the converter. Of the remaining 33, 19 are conditional
and 14 are jumps. A one-to-one mapping between the remaining
conditions and redundant work would be misleading. For example,
a hole and an explicit null have different consequences, and
a denied lookup by a helper lane can affect a covered neighbor.

The recipes start with `1f564782` and `104c4b3d`. All rows use the original
inputs for each recipe. The first four optional passes already existed.
Across their 24 possible orders, slot reuse accounts for 720 fewer entry
branches on average in the first recipe. Its contribution depends on the
other passes. The revised reuse pass alone produced 1,164 branches, more
than the old version alone. It improved the combination with the tail
pass. Test the exact combination intended for playback.

### How the paired mip loops reach 80

In each of two places, a non-null view had two branches for two
possible mip neighborhoods. The compiler now proves that the fraction
is finite, that at least one arm runs and that both arms perform the
same read-only operations on the same view apart from the level.
It selects the first required mip and visits the other only if both
are needed. When both run, the upper level still comes first. It
keeps the original blend even at an integral level. This removes two
conditional branches from both entries and both complete modules.
The second recipe has 53 conditions and 37 jumps, against 48 and 39
for the converter. The paired schedule remains opt-in.

A [control-flow walk](../tools/shader-promotion/AIR_LIVENESS.md#find-what-triggers-a-branch)
of the first recipe separates rejoining a path from rechecking a
condition. All 830 initial jumps entered blocks with multiple incoming
edges, including 790 that began with a phi. All 33 remaining jumps
enter phi joins. The counts below overlap. A branch on a loop can
also be a repeated condition.

| First entry | Initial native | Paired mips | Converter |
|---|---:|---:|---:|
| Branches in blocks on a cycle | 1,715 | 64 | 66 |
| Further branches on an identical nonconstant SSA value | 287 | 0 | 1 |
| Pointer-null conditions | 236 | 0 | 0 |
| Quad-any calls | 58 | 4 | 0 |
| Quad ballots | 54 | 2 | 0 |
| Loads | 791 | 143 | 154 |
| Floating-point divisions | 17 | 14 | 14 |
| Phi nodes | 2,397 | 342 | 225 |

The paired module still has 236 branches and four switches in the
reachable functions. Of the 156 branches outside the entry, 49
compute or plan gradient footprints, 55 handle packed taps and texel
addressing, 49 select and apply filters, and three report a descriptor
fault. The complete module has 200 loads and 28 floating-point
divisions, against 154 and 14 for the converter. The module contains
57 texture reads and 19 sample sites, against 52 and 15. Paths through
those helpers depend on the view, sampler and incoming values.
Counting the code once does not measure hardware instructions per
pixel, execution time or output accuracy.

### Which operations replaced the branches

The [predicate report](../tools/shader-promotion/AIR_LIVENESS.md#find-what-triggers-a-branch)
also counts `select` instructions. A select chooses between values.
One condition can drive several selections. Treating each selection
as a new comparison would overcount the work.

| First recipe | Entry selects | Driven by pointer-null tests | Distinct nonconstant predicates | Most selects on one predicate | Selects on cycles | Selects with helpers |
|---|---:|---:|---:|---:|---:|---:|
| Initial native | 705 | 1 | 365 | 29 | 675 | 1,443 |
| Shared builder | 226 | 50 | 140 | 18 | 179 | 353 |
| Paired mips | 228 | 50 | 140 | 18 | 181 | 355 |
| Converter | 33 | 0 | 20 | 2 | 27 | 33 |

The initial native entry tested pointers directly in 236 branches.
Both shorter entries have zero such branches, but still select on
pointer validity. One predicate selects 18 word addresses between
a constant buffer and a safe zero word. A second selects 11. The
bounded constant-row pass brings the number of direct pointer-null
selections from 50 to 21 and from 51 to 22 in the two recipes. The
total select counts fall from 226 to 197 and from 233 to 204. Neither
branch count changes. Keep the bounds, null and alias checks in place.

Compared to the shared builder, paired mips remove two branches, four
floating-point comparisons, four calls to `air.fmin.f32` and two calls
to `air.get_read_sampler` from the first entry. They add two selects
and two logical ANDs. Both entries have 25 direct calls to local
helpers. This accounting explains how the code changed. It does not
identify which hardware resource limited the slower draws.

### Matching the first entry count

The join rewrite removed 21 branches in this configuration. Each
of seven pairs of paths ended with the same scalar operation on
different inputs. The compiler now selects the operands at the join
and emits that operation once. AIR contains seven fewer subtractions.
The GPU compiler can still speculate independent arithmetic. Both
versions have 14 divisions in the entry.

The first entry reaches 82 without moving any further work into
helpers in the last two steps. Selecting a valid directory owner
also removes two branches from the complete module. Keeping words
from the first constant row removes another two. The two shaders
requested components of the same row nine and twelve times.
Each now reads three words from that row. The first read already
dominates every reuse. The independent bounds and null checks for
those words remain in the generated code.

In the version that stops at constant-row reuse, the first entry has 49
conditional branches, 33 jumps, no switches and 342 phi nodes.
The converter has 44 conditional branches, 38 jumps and 225 phis.
Native has 131 outgoing edges and the converter has 126. The complete native
module has 203 branches and four switches. The converter has 82 branches in the complete
module. The second native entry still has five more branches than
the converter. Profiling needs to include helpers, memory traffic,
filtering and the point at which hidden fragments stop running.

In the first shader, 11 explicit gradient samples use 21 of their 44
color components. Five use only red, two use two components, and four
use three. That does not make the other reads optional. A texture
access can still select a hole, a null, a different mip or a packed
format. Each original descriptor selection and sample must retain
its own effect.

### Comparing two entries with 82 branches

A second version reuses gradient calculations. Two distinct gradient
pairs serve ten explicit samples in the first recipe. Carrying the
calculation along single-predecessor edges adds two consumers without
executing a new operation on a skipped path. Each sample still checks
its own view and sampler. A rectangular texture, a non-power-of-two
dimension, a different filter or an unproved input range keeps the
general path. Outlining just the repeated calculation removes eight
entry branches and four module branches from this version.

The two 82-branch entries have the same conditional count. The
version with shared gradients has 238 branches in the complete module,
35 more than the first version. It was faster on these captures.

| Route | Signed starting build | 152 branches | 82 without gradient reuse | 90 with reuse across edges | 82 with the shared builder |
|---|---:|---:|---:|---:|---:|
| Forest | 48.637 ms | 11.232 ms | 9.854 ms | 8.262 ms | 8.276 ms |
| Shore | 45.569 ms | 12.787 ms | 11.455 ms | 9.430 ms | 9.184 ms |

These are single-draw GPU timings on private copies of five color
attachments and depth. Each cell is the median across four draws,
taking the median of the two signed repeats within each draw. Every
listed result matched all six original native attachments byte for
byte. The two versions with gradient reuse are close enough that
these timings alone cannot establish a win for outlining.

The device archives give a second view of the code size. The following
lengths are bytes in the fragment object's `__TEXT,__text` section for
`applegpu_g15d`. The entry span runs from its symbol to the next symbol
or the section end. It may include padding. These counts do not
measure executed instructions, spills or occupancy.

| Version | Complete section | Fragment entry |
|---|---:|---:|
| Converter | 16,192 | 15,488 |
| Native 152 | 95,972 | 45,284 |
| Native 82 without gradient reuse | 77,672 | 41,768 |
| Native 90 with reuse across edges | 87,130 | 48,794 |
| Native 82 with the shared builder | 84,190 | 42,526 |

Both routes yielded the same sizes for each version. The converter
sizes come from separate converter replays. Its output stability and
the comparison with native are discussed below.

### Where the 238 branches and 226 selects came from

The two counts used different scopes. On the first original fragment,
**82** branches were in the entry and **156** in reachable helpers.
The entry had **226** selects, with **353** across the fragment.
The converter entry had 82 branches and 33 selects with no local helper
calls. These are instructions in optimized AIR. Both conditional branches
and unconditional transfers count as branches. A Metal texture intrinsic
does not expose the work done inside the hardware sampler.

| Function group in the shared builder | Branches |
|---|---:|
| Entry, including the original control flow and guarded selections | 82 |
| Gradient footprints, axes and planning | 49 |
| Packed texture taps, addressed coordinates and texel selection | 55 |
| Sampler dispatch, mip levels and the remaining filter code | 49 |
| Fault publication | 3 |
| **Total across reachable functions** | **238** |

The entry's 226 selects used 140 distinct conditions. The condition
producers were 50 pointer-null comparisons, 31 other integer comparisons,
63 floating-point comparisons, 60 ANDs, ten ORs and twelve vector
shuffles. Of the 226 selects, 179 were on cycles. The high counts came
from several sources. A guarded pointer can require multiple downstream
values. A precise filter has to handle bias, view bounds, mip ties and
nulls. Lowering two original control-flow arms into a select can also
execute arithmetic from both arms.

The [checked filter path](CHECKED_GRADIENTS.md) separates facts that
hold for a single draw from per-lane choices. The following rows use
the first original linked fragment. The columns with a slash give
**entry / all reachable** counts, and the conditional column includes
helpers. Peak live words cover the entry only. Load, divide, read and
sample counts include helpers. They count static instructions, so a
single sampling instruction reached from multiple places can perform
many texture operations at runtime.

| Profile or reference | Branches | Conditional | Selects | Peak words | Loads | Divides | Texture reads | Sample sites | AIR operations |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| Converter | 82 / 82 | 44 | 33 / 33 | 157 | 154 | 14 | 52 | 15 | 2,910 |
| Shared builder | 82 / 238 | 130 | 226 / 353 | 218 | 200 | 28 | 57 | 19 | 5,212 |
| Short blends, ordinary | 82 / 203 | 108 | 162 / 256 | 218 | 200 | 27 | 57 | 15 | 4,816 |
| Checked views | 82 / 120 | 70 | 63 / 87 | 178 | 147 | 21 | 52 | 5 | 3,484 |
| Checked square blends | 82 / 111 | 64 | 63 / 77 | 179 | 147 | 18 | 52 | 5 | 3,364 |
| Checked bounds | 96 / 125 | 71 | 39 / 53 | 179 | 147 | 18 | 52 | 5 | 3,364 |
| Checked handle bounds | 93 / 120 | 66 | 23 / 33 | 174 | 146 | 16 | 52 | 5 | 3,142 |
| Checked plane bounds | 93 / 117 | 64 | 23 / 33 | 174 | 143 | 16 | 52 | 5 | 3,111 |
| Checked rank blends | 79 / 103 | 57 | 46 / 56 | 173 | 143 | 16 | 52 | 5 | 3,097 |
| Checked rank bounds | 93 / 117 | 64 | 22 / 32 | 173 | 143 | 16 | 52 | 5 | 3,097 |

Both the square and rank pairs show the same trade. With numeric bounds,
Metal kept seven more conditional branches and seven additional transfers,
preserving the conditional evaluation of seven original divisions.
Without that pass, the compiler replaced the arms with selects. There
were 24 more selects and 14 fewer branches. The total count of AIR
operations was identical. On these inputs Apple's version also branches
around the divisions.

The checked fragments have a separate compute entry. For checked views
it has 84 / 92 branches, 27 / 29 selects and 631 operations. For checked
square blends and checked bounds the corresponding counts are 84 / 94,
27 / 29 and 641. A single thread can visit hundreds of descriptors.
Measure the complete sequence, including both indirect grids, barriers
and the cost of falling back. The shader chosen for a failed check is
the ordinary entry in the same library.

### Where the remaining branches run

For `checked-rank-bounds` on the first recipe, the entry accounts for
2,810 of the 3,097 AIR operations. Its 52 conditions include eight more
than the converter's 44. The remaining 12 conditions are in the helpers.
The table counts a shared function once, irrespective of call count.

| Reachable code | Conditional | Unconditional | Selects | Operations |
|---|---:|---:|---:|---:|
| Fragment entry | 52 | 41 | 22 | 2,810 |
| Gradient plan and texture check | 2 | 3 | 1 | 51 |
| Short one- or two-tap filter | 3 | 3 | 6 | 88 |
| Square plan | 1 | 1 | 1 | 49 |
| Ellipse axes | 3 | 3 | 2 | 72 |
| Explicit mip level | 1 | 1 | 0 | 14 |
| Fault report | 2 | 1 | 0 | 13 |
| **Total** | **64** | **53** | **32** | **3,097** |

The entry branches directly on four texture-null results, two quad
votes, 18 float comparisons, 12 integer comparisons, 13 combined
conditions and three values merged from earlier paths. This is a count
of the final producers of the branch conditions. Some comparisons also
contribute to combined conditions. The source repeats an outer read
guard around four dimension queries and their loads, but AIR already
reuses each successful test. Removing repeated source text would give
no credit for reducing these four checks.

Eleven gradient sites call the same plan helper. A texture can be a
written null. The sampler can need a second tap, another mip or both.
Inlining the frequently called wrapper in a separate experiment raised
the reachable count from 120 to 165 branches and the load count from
146 to 173. Retain the measured control. The second original fragment
has its own cutout and costs. Its checked rank bounds entry has 103
branches and 24 selects, with 132 and 35 across reachable code.
The converter has 87 / 89 branches and 34 / 34 selects on that recipe.

The first rank profile has a separate GPU check with 84 / 97 branches,
27 / 29 selects and 644 operations. The second has 93 / 106 branches,
31 / 33 selects and 707 operations. Their ordinary fallbacks have
96 / 217 and 106 / 227 branches respectively with bounds enabled.
The check executes once per eligible draw. Adding all three static
programs together would describe neither accepted nor rejected work.

Seven of the conditional divisions illustrate why the two rank
profiles have identical instruction totals. An instrumented replay
counted the visits at the join ahead of those comparisons. The
original inputs produced the following counts over four draws per
route. Entries exclude helper invocations. Visits can repeat inside a
loop. The SIMD-group columns count groups with an active lane at a
site. This diagnostic gets no timing credit.

| Route | Entries | Join visits | Lane divisions / possible | Group divisions / possible |
|---|---:|---:|---:|---:|
| Forest | 6,775,228 | 43 | 166 / 301 | 65 / 98 |
| Shore | 7,011,806 | 27,450 | 144,570 / 192,150 | 27,857 / 31,570 |

All six attachments matched on each observed draw. A branch may
avoid work for a whole SIMD group, but a single lane requesting a
division can still require that instruction. A site visited 43 times
cannot explain a cost paid by millions of invocations.

### Removing a square root and two redundant range tests

A second pass over the two original recipes reduced the AIR in the
checked fragments. The table above preserves the earlier builds. These
figures include both changes below. Each pair of counts gives the entry
first, followed by all reachable functions including that entry.

| Recipe | Checked profile | Branches | Conditional | Selects | Divides | AIR operations before | After |
|---|---|---:|---:|---:|---:|---:|---:|
| First | Rank blends | 79 / 103 | 57 | 46 / 56 | 16 | 3,097 | 3,090 |
| First | Rank bounds | 93 / 117 | 64 | 22 / 32 | 16 | 3,097 | 3,090 |
| Cutout | Rank blends | 89 / 118 | 65 | 48 / 59 | 16 | 3,279 | 3,272 |
| Cutout | Rank bounds | 103 / 132 | 72 | 24 / 35 | 16 | 3,279 | 3,272 |

* The square plan decides whether the footprint crosses a one-texel
  threshold. The [rounded-root test](../tools/shader-promotion/gradient-math/README.md#two-tap-threshold)
  lets the compiler decide directly from the positive normal square.
  It removes one square root from the shared helper. The first float
  above each power of four still rounds to the same root. Ignoring
  this rounding changed the result just above all 127 tested powers.
* The [fraction test](../tools/shader-promotion/float-bounds/README.md)
  checks the finite result against an integer model. Once the compiler
  proves that the input is finite, a direct comparison with exactly
  one has a known result. Two such sites eliminated two floating-point
  comparisons, two integer comparisons and two conjunctions per entry.
  The same six operations disappeared in each ordinary fallback.
  Inputs that can produce NaN retain their original comparisons.

The number of branches and selects stayed the same. The device checks
still contained 644 and 707 AIR operations respectively. Their work is
separate from the fragment. The rank bounds build passed all nine
[draw groups](../tools/shader-promotion/fragment_draws.py) on the
M3 Ultra with validation off and on, with 101 draw reports per mode.
The cold process converted 69 stages. The warm process hit all 69
without conversion. A separate archive test reused three stages and
six pipelines. Both the deliberate missing mesh and the missing
pipeline failed under their cache-only policies. These checks establish
the emitted code and fallback behavior. Comparing frame times requires
the separate gameplay protocol.

### Preserving zero signs without a separate range test

The [line filter](../crates/dxil-metal/src/native_dxil/texture/line_blends.metal)
at `4f38ea978` computes the difference as `a - b`. The midpoint uses
`fma(-0.5, a - b, a)` for close endpoints. When both endpoints are
negative zero the subtraction gives positive zero, the product has
negative sign, and the result remains negative zero. Opposite zero
signs give positive zero. For an interior mip weight the filter negates
the difference instead. It retains both endpoint clamps.

The [interpolation test](../tools/shader-promotion/gradient-math/README.md#line-and-mip-interpolation)
covered three streams of 2^32 scalar inputs each on the M3 Ultra.
Both helpers agreed with the prior versions. All 4,063,232 sampled
finite binary16 midpoints also matched an independent host calculation.
A control with the old subtraction direction and no positive-bound
test lost a negative zero. Removing the interior clamps changed
380,274 four-component groups in the binary32 stream and 34,317,975
near the normal boundary.

The two rank profiles now each use **3,085** reachable AIR operations
on the first fragment and **3,267** on the cutout, five fewer per
fragment. Branches and selects stayed unchanged. The first rank bounds
entry still has 93 branches and 22 selects, or 117 and 32 including its
helpers. The cutout has 103 and 24, or 132 and 35 including helpers.
The M3 Ultra repeated all 101 draw reports in each validation mode and
the cache-only checks. These measurements establish no timing gain.

### Testing faults once and sharing the square footprint

The prepared loop has a point where the participating lanes meet
again. A lane with no fault has an unsigned all-ones key. Every fault
sorts below it, first by iteration and then by instruction. One quad
minimum can supply both the fault test and the winning key. The [MSL specification](https://developer.apple.com/metal/Metal-Shading-Language-Specification.pdf)
defines these operations over the active lanes. A ballot
still breaks ties by active lane. The host test enumerates 36,015
combinations of lane states and nonempty active masks. A smaller key
in an inactive lane must have no effect.

The checked line filter only needs to know whether to take one tap
or two. Passing that predicate through the call avoids selecting a tap
count and comparing it again. When both callers use square footprints,
the common filter can also perform the width scaling once in its own
body. This saves a second copy of the calculation in the cutout program.
A sampler that still needs an isotropic plan keeps a separate path.
Texture size queries remain after the null check.

These are static counts from the same two input recipes. The entry column
counts branches in the selected fragment itself. The next three
columns include all helpers reachable from it.

| Original fragment and change | Entry | Reachable | Selects | Operations |
|---|---:|---:|---:|---:|
| First, rank bounds after line blending | 93 | 117 | 32 | 3,085 |
| First, one minimum | 93 | 117 | 32 | 3,083 |
| First, pass the tap predicate | 93 | 117 | 31 | 3,081 |
| Cutout, rank bounds after line blending | 103 | 132 | 35 | 3,267 |
| Cutout, one minimum | 103 | 132 | 35 | 3,265 |
| Cutout, share the square calculation | 103 | 129 | 33 | 3,225 |

With rank blends the same changes yield 103 branches and 55 selects
on the first fragment, 115 and 57 on the cutout. The converter counts
are 82 and 33, then 89 and 34. Both native profiles have a separate
per-draw check and an ordinary fallback. The remaining texture, loop
and fault checks still cost work.

Each change passed the nine M3 Ultra test groups in both validation
modes, including 101 draw reports per mode. Each separate warm
cache-only run reopened 69 shaders with zero conversions. A missing
shader and a missing device pipeline each caused a refusal. These
checks alone cannot establish a performance gain.

### Why the next three branches stayed

When the gradient axes have nearly equal lengths, the filter guards a
small squared distance against underflow. An experiment scaled just the
off-diagonal term and shared one square root across both paths. It saved
three reachable branches and two operations in total, while adding two
selects. The first checked entry went from 117 branches and 32 selects
to 114 and 34. The cutout entry went from 132 and 35 to 129 and 37.

The [near-tie test](../tools/shader-promotion/gradient-math/README.md#nearly-equal-axes)
matched the original calculation on 4,328,521,728 pairs per validation
mode. Squaring without the small-distance guard lost 1,056,964,608
lengths at ties. Rounding a product before the addition changed 151
host samples at the adjacent separation. The fused reference matched
the device in all of those cases.

Each scene had one new M3 Ultra launch with four productive draws of
the first recipe. For each draw we restored the same inputs for 14
renders and checked five color targets and depth against the signed
native control. Every attachment matched. The table reports medians
from the original GPU timestamps. Each checked interval includes the
device check and both indirect commands.

| GPU interval per draw | Forest, ms | Shore, ms |
|---|---:|---:|
| Earlier rank bounds | 5.040 | 5.833 |
| Rank bounds with the two changes above | 4.865 | 5.858 |
| Also sharing the small-distance root | 5.001 | 5.957 |

Sharing that root was slower on three of four draws in each scene.
The median paired increases were 1.35% and 2.35%. A repeated,
unchanged fragment in the same sequences moved by a median absolute
2.54% and 2.31% respectively. These single observations per arm and
draw give no reliable speedup. The compiler keeps the original guard
and the regression suite keeps the experiment. The intervals exclude
other frame work and provide no comparison with the Apple converter.

### Live values after gradient reuse

The [AIR liveness tool](../tools/shader-promotion/AIR_LIVENESS.md)
counts live arguments and instruction results at each point in an entry.
It treats a phi input as a use on the incoming edge. The numbers below
are **peak live 32-bit words**. They count whole vector values and
exclude register allocation, spills and the contents of callees.

| Entry | Initial native | Grouped checks (152 on first entry) | Shared gradient builder | Builder plus loop defaults | Converter |
|---|---:|---:|---:|---:|---:|
| First | 937 | 207 | 218 | 194 | 157 |
| Second | 967 | 209 | 220 | 196 | 159 |

The two rows use the same sequence of compiler configurations. The
second shader has different branch counts. The first shader gained
eleven live words with the shared builder even
as its branch count fell from 152 to 82. Seeding the zero-trip join
with its original literals removed 48 phi nodes from the latter
entry, leaving 294. It still had 82 branches. In a separate test,
sharing the checked base of complete constant rows reduced the first
entry's select count from 226 to 197 without changing that peak.

Four productive draws on each route matched all five original native
color attachments and depth byte for byte. These are median GPU times
for the shared builder with and without the loop change in the same
replay.

| Route | Shared builder | With loop defaults |
|---|---:|---:|
| Forest | 7.915 ms | 8.326 ms |
| Shore | 9.456 ms | 9.428 ms |

The lower peak did not predict a consistent speedup. Keep both
experiments separate from the shared-builder comparison. The second
entry has a static result only.

### Removing repeated bounds work

The shared gradient builder is the control for each row. The first
entry starts at 3,404 lines of disassembled AIR and the second at
3,546. The table measures each change in isolation. All four retain
82 branches in the first entry and 92 in the second.

| Additional pass | Sites or plans, first / second | AIR line change, first / second | Cold builds / warm hits |
|---|---:|---:|---:|
| Coordinate clamps | 40 / 40 | −40 / −40 | 60 / 60 |
| Capped mip dimensions | 8 / 8 | −22 / −22 | 60 / 60 |
| Read-only buffer bounds | 16 / 17 | +13 / +12 | 63 / 63 |
| Compact footprint record | 1 / 1 | −2 / −2 | 63 / 63 |

The line count includes labels and formatting. Buffer bounds trade wide
address calculations for size tests and, on some structured buffers,
unsigned division. The compact plan stores the scale and the one-tap
threshold in a single word, reducing the Metal struct from 24 to 16
bytes. Neither change implies fewer device instructions.

The cache columns come from separate physical indexed-draw test builds.
Each build includes the preceding options in this table and has its own
cache namespace. A fresh process consumed the populated cache with zero
conversions. The deliberate empty-cache run had to fail. These counts
cover the fixtures in that build and must not be added to game coverage.

### Checking neighboring texels

An experiment used a pixel-coordinate gather for a complete 2-by-2
red-channel neighborhood at the base mip. The shader retained the
original reads on the other paths. Each cell is the median GPU interval
across four productive draws. All five color targets and depth matched
the signed native control in every case.

| Route | Shared builder | Builder plus capped mips | Builder plus base gather |
|---|---:|---:|---:|
| Forest | 8.402 ms | 8.730 ms | 7.608 ms |
| Shore | 9.270 ms | 9.818 ms | 10.054 ms |

The gather saved 0.794 ms in the forest and cost 0.784 ms on the
shore in this replay. Keep it experimental. These comparisons do not
establish a whole-frame improvement or a speedup over the converter.

### Moving a neighbor offset into the sampler

`experimental-offset-loads` on `dxil-metal` admits a Metal 4.1 sampler
offset only when the [coordinate proof](../crates/dxil-metal/src/native_dxil/optimize/coordinates/clamps/offsets.rs)
identifies the same view, mip and axis as the load. A neighbor clamped
to the last texel and one allowed to reach the first position outside
the mip require different address modes. Each axis keeps its own rule.
The read and its guard stay in place. Older Metal language targets use
the existing explicit coordinates.

Run `indexed_draw::offsets` in the compiler tests and the
[paired texture probe](../tools/shader-promotion/texel-pairs/README.md)
on the device. On M3 Ultra the probe checked 261 views and 14,914,962
rim cases in each validation mode. All four rim comparisons had zero
differences. These are address and readback checks. A performance claim
also needs the original draws and the whole-frame comparison.

### Reusing host descriptor work

Two opt-in Cargo features on `d3d12-metal` affect CPU submission.
They leave shader bytecode and resource validation in place.

* `experimental-indexed-suffixes` can project a validated table onto
  a suffix in the same registry read scope. The heap, physical end,
  view policy and visible ranges must agree. It rebases proof slots,
  nulls and residency, then repeats the consuming placement checks.
* `experimental-indexed-payloads` includes that option. A complete,
  unblocked table can retain the dense allocation if the removed prefix
  contains no accepted texture record or owner. The child constructs
  new relative pages and null masks. It still performs the alias,
  barrier and render-cut checks at its actual command position.

The instrumented forest run projected 1,024 of 3,705 tables. Each
projection was checked against a fresh resolution. In a 160-frame
window, the 480 projected tables averaged 0.157 ms per frame for the
projection and 16.017 ms per frame to resolve again. This measures
two operations in a diagnostic build that ran both. It cannot predict
an end-to-end frame delta. A retained allocation also needs a separate
measurement. Neither option authorizes reuse across submissions.

A separate pair of signed builds used the same 82-branch fragment
libraries and shader cache with one preparation worker. The second
build enabled both descriptor features. In frames 3,136 through 3,295
on each route, both arms had identical shader counters, no compilation
and no shader or pipeline failures. The forest ran the control first
and the shore ran it second.

| Route and host | Mean frame | p95 frame | Mean command stream flush wait | Mean GPU busy |
|---|---:|---:|---:|---:|
| Forest, control | 103.75 ms | 115.89 ms | 85.29 ms | 68.89 ms |
| Forest, reuse | 74.03 ms | 85.60 ms | 55.71 ms | 68.44 ms |
| Shore, control | 97.67 ms | 111.08 ms | 79.84 ms | 71.53 ms |
| Shore, reuse | 75.75 ms | 97.11 ms | 56.19 ms | 71.36 ms |

The large change was in waiting on the CPU. GPU busy time changed
by less than 0.5 ms on both routes. The timings overlap and cannot
be added. With only one pair per route, launch order is confounded
with route. These runs supplied no independent frame readback and
cannot establish an approved host or compiler change.

### Sharing guarded read helpers

The first entry can reach **112 branches and 29 selects** across all
its functions. The cutout reaches **124 and 31**. The table counts
each reachable AIR function once. The part before the slash counts
only the entry. A conditional branch is a subset of the branches.
The two native pilots use the same original shader inputs and
`metalfe-32023.928.1`. These are offline experiments.

| Fragment and library | Branches | Conditional | Selects | Reachable operations |
|---|---:|---:|---:|---:|
| First, converter | 82 / 82 | 44 / 44 | 33 / 33 | 2,910 |
| First, checked read helpers | 82 / 112 | 46 / 61 | 20 / 29 | 2,713 |
| First, also simplify mip and neighbor bounds | 82 / 112 | 46 / 61 | 20 / 29 | 2,700 |
| Cutout, converter | 87 / 89 | 48 / 49 | 34 / 34 | 3,016 |
| Cutout, checked read helpers | 92 / 124 | 52 / 68 | 22 / 31 | 2,857 |
| Cutout, also simplify mip and neighbor bounds | 92 / 124 | 52 / 68 | 22 / 31 | 2,844 |

Moving the repeated eight-read and eighteen-read sequences into helpers
took the first fragment from 117 to 114 branches. Removing one redundant
test from each helper brought it to 112. Every call still tests the
physical texture immediately before passing the same immutable descriptor
to the helper. Four such checks remain in the entry. The call cannot
cross an update to that descriptor.

The difference of 17 conditional branches on the first fragment has
several causes. The counts below group each predicate by the immediate
decision in the disassembly. They describe this particular lowering.
The converter can implement some of the same decisions inside a
hardware gradient sample.

| Decision | Converter | Checked helpers |
|---|---:|---:|
| Directory admission, physical nulls, quad votes and fault handling | 0 | 18 |
| Footprint, ellipse, overflow and small inputs | 0 | 5 |
| Tap count and reuse of a sample sequence | 0 | 3 |
| Loops, feature masks and guarded division | 17 | 17 |
| Mip and coordinate tests | 10 | 6 |
| Other arithmetic and coverage | 17 | 12 |
| **All reachable conditional branches** | **44** | **61** |

Two changes saved arithmetic in both programs. Cap the lower mip at
the last level before forming its neighbor, preserving the fractional
weight wherever two levels contribute. For the eighteen-read helper,
the caller has already rejected coordinates outside the unit interval.
The existing maximum maps NaNs to zero. With a nonempty power-of-two
extent up to 32,768, the floored coordinate is between zero and the
last texel. Unsigned saturating subtraction handles the lower neighbor.
The upper neighbor can equal the extent. Preserve that out-of-range
read, including the format's defaults for absent components. Clamping it
to the last texel changes the filter.

The following alternatives exposed extra work or a correctness risk.

* Grouping read pairs increased the first program to 117 branches and
  six sample sites. Changing the order of the tap tests also produced
  six or seven sites, up from five.
* Separating required and optional texture calls kept every branch and
  added eight operations to each program.
* A selector test covered 7,680 record states. A stale nonzero record
  can contain a null texture and a bad zero record can contain a live
  texture. A record number cannot establish physical presence by itself.

The static comparison and CPU boundary tests leave GPU output, time per
draw and frame pacing open for these particular variants. The gameplay
measurements below use the variants identified in each section.

## What actually ran

One separate diagnostic counted 26,146 live fragment invocations on a
fixed 1-in-64 pixel grid. The two marked loops ran 128,501 and zero
iterations. None of the recorded accesses failed. All 589,717 observed
samples used explicit mip selection with hardware spatial sampling.
A second instrumented comparison failed the stability check and cannot
support that conclusion for other draws. These counts describe the
sampled invocations only. Instrumented times are excluded.

In the uninstrumented scratch renders, the original draw ran first. For
each repeat, restore the five color attachments and depth from their
pre-draw bytes and replay the same indirect draw with the same resources.
Compare all six resulting attachments against the original and repeat the
control. Check command completion and timestamp ordering independently.
These measurements include mesh work and render pass overhead. They do
not isolate fragment cycles.

| Route and draw set | Signed native control | Through adjacent fields | With short gradient lines |
|---|---:|---:|---:|
| Forest, four draws | 44.73 ms | 13.87 ms | 11.94 ms |
| Shore, four draws | 46.88 ms | 15.79 ms | 13.63 ms |

These are medians across draws after taking each arm's median within
each draw. Every attachment matched in both sets. Short gradient lines
improved all eight comparisons with the adjacent-fields arm even though
the module grew by three branches. Conversely, in a separate four-draw
shore comparison the 407-branch entry took 18.80 ms versus 14.36 ms for
the 643-branch short-line control. The 335-branch entry measured 13.76 ms.
The second pipeline had a replay with no changed pixels and invalid
counter intervals. It gets no execution or timing credit from that run.

That second pipeline was selected again on a 31-draw survey. Each
three-word indirect dispatch count was zero before and after its draw.
The argument guard bytes stayed intact. The first pipeline had 2,731
to 2,809 groups in X and one each in Y and Z on the four comparison
draws. Selecting the pipeline and actually invoking it are separate
coverage checks.

The following checks illustrate why branch counts and GPU times are
reported separately.

* A page-reuse experiment removed eleven additional directory loads
  from the source of each fragment entry. The two branch counts stayed
  flat. A repeated filter can do less work even if AIR keeps the same
  control flow.
* In another forest set with four productive draws, the signed starting
  point took 46.41 ms. Grouped read-only record selection took 11.64 ms
  with 231 entry branches. A version with 192 took 12.40 ms, and
  another 192-branch version with different page and filter handling took
  11.65 ms. All outputs matched the signed control. These are exploratory
  alternatives, with variation across draws and positions in the run.

### Why early depth stays gated

On two forest draws using the native pre-pass data, both Apple stages
together took 0.216–0.278 ms on scratch attachments. Using the same
native mesh stage with Apple's fragment stage took 0.304–0.317 ms.
The two repeated Apple renders disagreed on 6,744 and 7,362 pixels of
color target zero. Using the native mesh stage did not make the Apple
fragment results repeatable. Native explicit-level sharing took
11.19 and 11.27 ms and matched the original native outputs. None of
these timings qualifies an Apple-relative speedup.

The same comparison needs the same geometry and visibility.

* Fusing fourteen original mesh multiply-adds matched the Apple mesh
  stage on both draws when the native late fragment stage was held
  fixed. It changed 127,203 and 123,706 pixels of target three against
  the signed native pair. Four other texture-coordinate multiply-adds
  alone did not reproduce that change. Preserve the arithmetic policy
  until the depth pre-pass and consuming passes have independent checks.
* The read-only D32 attachment used equality testing. On a sampled
  pixel grid, a CPU reconstruction of the comparison from the late
  fragment inputs and pre-draw depth explained all 5,167 and 5,226
  changed pixels of target three. Explicit early tests changed 167
  and 149 additional pixels. Their recorded fragment depths were one
  float step above the stored values. Repeated early color outputs
  disagreed. Do not enable early tests from this evidence.
* A separate trace matched 5,443 and 5,288 unique invocations between
  schedules by position and interpolated UV bits. Coarse gradients
  differed for 1,816 and 1,750 pairs. In each case the live-lane mask
  had also changed. Reconstructing the gradient independently from the
  four recorded neighboring values matched each shader. Replacing the
  derivative formula would not address the observed input changes.

### Testing visibility without changing the late depth test

A second set of controls used the converter's own pre-pass. Repeating
the archived converter pair on two forest and two shore draws
still changed at least one color target at 40,451 locations in aggregate. Of
those changes, 38,920 were inside fully covered 2-by-2 neighborhoods.
The two repeated draws agreed on depth and color targets three and
four. Fresh converter output also varied against itself. An edge-only
comparison would have missed most of this instability.

The next experiment first checked which indexed textures the shader
could select. The physical directory contained 263,168 slots. On one
draw it contained 48,841 usable records, 47,472 explicit nulls and
166,855 holes. A single GPU thread enumerated a conservative set of
selectors from the original root constants, read-only tables and
bounded induction variables. It included both sides of lane-dependent
branches. An independent CPU walk over the captured inputs reproduced
all 460 visits, 213 distinct occupied slots and 18 distinct nulls.
Those counts apply to this input. A missing selection, unrecognized
loop or exhausted budget must leave the full checked shader in charge.

Two attempts failed.

* Redirecting work between two indirect records in the same encoder
  lost the fallback draw on forced rejection. Reading the argument bytes
  back gave the expected counts. Splitting encoders restored the images.
  Separate minimal tests with shader validation on and off could not
  reproduce the failure, including 64 threads and a 2,854-group grid.
  The cause remains open.
* Removing the in-fragment checks after a successful GPU preflight
  produced a 120-branch entry. It changed coverage by roughly ten
  thousand pixels per draw and failed the repeat control. Exclude it.

The single-draw experiment kept the original indirect argument, checked
lookups, fault reports and late depth test. It used an immutable copy of
the single-sample, read-only D32 attachment. It considered only a depth
equality test with no depth bias, depth writes or stencil operations.
The conservative variant kept a quad if any covered lane could pass.
It retained non-normal or boundary depths, differences up to 64 float
steps, and differences up to 2⁻¹⁸ in absolute depth. Failed preflight
also retained every quad. This margin is an experimental guard. The
observed one-step differences do not establish a general error bound.

| Four scratch draws per route | Signed native | 150-branch control | With preflight and conservative quad exit |
|---|---:|---:|---:|
| Forest | 46.840 ms | 12.061 ms | 3.730 ms |
| Shore | 55.090 ms | 15.029 ms | 2.605 ms |

These runs disabled validation during timing. The interval includes
the depth copy and preflight. All six raw attachments matched on each
draw. A zero visit budget and a forced stop after 83 visits exercised
the full checked path on each draw. The prototype added nine branches
to the entry and a separate compute kernel. That increased static
count while reducing work on these particular inputs. This was a
private replay experiment, separate from the 152-branch package.

For that package, four independent sets of four draws compared the
152-branch entry with an earlier 181-branch candidate. It lowered the
time on 15 of 16 draws with a median paired reduction of 6.0%. The
150-branch variant improved 13 of 16. Both matched every attachment.
The selection favors repeatability across the two routes. It does
not imply that the 152-branch variant wins every comparison.

### Replaying the narrower checks

Each route included four productive indirect draws. The signed
control ran first and last. Each other arm ran once per draw.
Use the median within each draw, then the median of the four
draws. Both controls and all candidates reproduced the original
native bytes on all five color attachments and depth. The intervals
include the scratch pass. The visibility arm also pays for the depth
copy and preflight.

| Route | Signed starting build | 152 branches | 115 branches | 115 plus visibility |
|---|---:|---:|---:|---:|
| Forest | 48.451 ms | 11.240 ms | 10.540 ms | 3.518 ms |
| Shore | 52.890 ms | 13.728 ms | 12.542 ms | 2.442 ms |

The visibility arm has 117 entry branches and a separate validation
kernel. A rejected version and the ordinary table layout exercise the
checked path without a visibility shortcut. The large decrease on
these draws does not prove the depth margin safe. Keep this option
isolated from the ordinary compiler comparison.

### Choosing between 82 and 80 entry branches

The [feature checker](../tools/shader-promotion/COMPILER_BUILD.md)
distinguishes the 44-option shared builder from the 45-option
paired-mip build. Running the latter's isolated binding test produced
65 conversions in the first process and 65 disk hits with zero
conversions in a new process. Withholding a required mesh library
caused the expected cache miss. This checks the binding path separately
from the two game replays.

Each route supplied four productive indirect draws. Each draw used the
same mesh stage and a control at both ends. The other twelve arms ran
once each, in reversed and rotated order across the draws. The medians
below include the render pass. Every color and depth byte matched the
signed native draw. Neither route produced a nonempty dispatch for the
second recipe.

| Route | Signed start | Shared builder, 82 | Paired mips, 80 | Median paired change | Faster draws for 80 |
|---|---:|---:|---:|---:|---:|
| Forest | 53.755 ms | 8.720 ms | 10.607 ms | +8.6% | 0/4 |
| Shore | 41.732 ms | 9.086 ms | 9.546 ms | +6.5% | 1/4 |

Compute the percentage within each draw against its 82-branch time,
then take the median of those percentages. A positive change means
the candidate took longer. Removing two branches increased the
measured time in seven comparisons. Keep the shared builder as the
ordinary experimental reference. Preserve the paired-mip result as a
regression case.

### Checking texture requirements before selecting the fragment

A separate replay made one conservative walk over possible texture
selections for each draw. It used current read-only roots and tables.
An independent CPU walk checked the events in order. On all eight
draws the walk covered 460 selections, including 213 distinct occupied
slots and 18 distinct explicit nulls. These counts describe the
captured inputs. The proof is valid only for the draw it checked.

Two shorter entries preserve the late depth test. Both require full
view limits, eligible sampler modes, ordinary texture formats, valid
indices and a real texture at the sites where the predicates were
combined. Elsewhere explicit nulls retain their zero result. One
version retains the general sampler bias calculation. The second
requires the bias to preserve both explicit endpoints, further
restricts the two sampler modes and reuses the resolved record numbers
from the walk. The fallback draws with the full shader.

| Route | Ordinary, 82 | General bias, 78 | Paired change | Precomputed slots, 78 | Paired change |
|---|---:|---:|---:|---:|---:|
| Forest | 9.963 ms | 7.365 ms | −26.1% | 6.603 ms | −33.7% |
| Shore | 10.514 ms | 8.753 ms | −15.4% | 9.084 ms | −13.4% |

The ordinary arm is the same shared builder without the walk. The
other times include the preflight and the chosen draw. Across fragment
functions the branch counts are 238, 157 and 147 respectively. The
separate compute kernel adds work. General bias was faster on all
eight draws. Precomputed slots were faster on seven.

The [library reader](../tools/shader-promotion/AIR_LIVENESS.md#keep-a-preflight-kernel-separate-from-the-fragment)
keeps the preflight and fragment modules separate. The first numeric
column covers the entry. The others include reachable functions.
The GPU launches one check thread per draw. Fragment invocations
depend on coverage and depth. Adding the static counts across the
two modules cannot predict GPU time.

| Stage | Entry branches | Total branches | Switches | Selects | Loads | Floating-point divides |
|---|---:|---:|---:|---:|---:|---:|
| Ordinary fragment | 82 | 238 | 4 | 353 | 200 | 28 |
| General bias fragment | 78 | 157 | 0 | 284 | 161 | 23 |
| General bias preflight | 75 | 87 | 2 | 21 | 79 | 0 |
| Precomputed slots fragment | 78 | 147 | 0 | 252 | 147 | 22 |
| Precomputed slots preflight | 76 | 88 | 2 | 24 | 79 | 0 |

The zero-budget control and the interruption after 83 selections
both took the full path on every draw. All six attachments matched
even on fallback. In a separate Metal validation test, 28 of 100
cases were accepted and 72 rejected. A deliberately incorrect
check produced 2,886 and 933 wrong results for two register ranges.
The checked versions had zero differences with validation on and off.

The two rejection controls used the audit kernel. On rejection, it
gave zero groups to the specialized draw and sent the original
indirect dimensions to the signed pipeline. On success it did the
opposite. Re-signing a temporary copy of the saved observer reproduced
the packaged library byte for byte. Its first timestamp preceded
the check. The final timestamp followed both draws. There was no
separate timestamp isolating the check.

| Route | Signed start | Ordinary 82 | Audit then 82 | Zero budget | Stop at 83 |
|---|---:|---:|---:|---:|---:|
| Forest | 50.529 ms | 9.963 ms | 11.290 ms | 53.934 ms | 46.300 ms |
| Shore | 55.678 ms | 10.514 ms | 10.061 ms | 55.639 ms | 59.785 ms |

Each forced rejection cost more than the ordinary 82-branch arm on
every draw. These medians characterize the cost of returning to the
signed pipeline on the captured inputs. They cannot predict how
often a different scene would require fallback.

These are scratch replay experiments. Four draws from one launch are
correlated. Neither selection strategy has passed a balanced
whole-frame study or a held-out route. Keep the fallback and leave
both experiments out of default deployment.

### Replaying the compiler-generated filter entries

The pilot used four productive indirect draws on each of two routes.
Both routes sampled presents 3,138, 3,145, 3,162 and 3,180 during
64-frame windows. The native mesh, render state, viewport, pre-draw
attachments and original guest inputs were fixed within each draw.
Metal API validation was on and shader validation was off. These are
scratch renderings in a game process. Their intervals start before
the check, where applicable, and include both indirect grids. They
exclude readback and unrelated frame work.

The signed native build and short-blends control ran at both ends
of each sequence. The other ten arms ran once, with their order
rotated and reversed across the four draws. First take the median
within each draw and then across draws. Percent changes compare each
draw with its own short-blends control before taking the median.

| Arm | Forest, ms | Paired change | Shore, ms | Paired change |
|---|---:|---:|---:|---:|
| Signed native starting build | 54.881 | +472.91% | 54.674 | +471.27% |
| Short blends, ordinary | 9.166 | 0% | 9.431 | 0% |
| Checked latch | 5.491 | −41.40% | 6.737 | −31.56% |
| Checked squares | 6.006 | −35.49% | 6.797 | −31.10% |
| Checked views | 5.334 | −42.21% | 6.218 | −35.03% |
| Checked square blends | 5.476 | −40.58% | 6.234 | −34.81% |
| Checked bounds | 5.392 | −41.31% | 6.323 | −35.51% |
| Forced fallback | 9.539 | −1.66% | 9.356 | −3.38% |

These rows show the named [build profiles](../tools/shader-promotion/COMPILER_BUILD.md)
and controls. The remaining arms isolated ordinary execution, the mip
expression, base dimensions and zero-trip copies. The forced fallback
used the same ordinary function as the zero-trip copy experiment.
Each draw recorded eight accepted checks and one deliberate decline.
All fourteen renderings matched every byte of the five original native
color targets and depth on all eight draws. Checked views beat short
blends in all eight comparisons, even though the checked square blends
fragment contains fewer static operations.

The checks establish parity with the native draw on these inputs.
They do not resolve the converter's repeat differences or rank the
candidates above measurement noise. Both routes were used to develop
the passes. Promotion still needs an untouched route, repeated A/A
and balanced A/B comparisons, and whole-frame measurements.

### Replaying sparse page ranks

Two fresh M3 Ultra launches compared the same eight original draws.
Each draw restored five color targets and depth, with the signed
control repeated at both ends of the sequence. The ordinary and
checked entries below share the same library. The checked interval
includes the device preflight and both indirect grid commands. The
preflight sends zero groups to one of those commands. The forced
fallback deliberately supplied an untagged root to the check alone.

| Median GPU interval per draw | Forest, ms | Shore, ms |
|---|---:|---:|
| Signed native control | 46.054 | 49.617 |
| Ordinary member | 7.719 | 8.919 |
| Checked rank blends | 4.958 | 5.814 |
| Checked rank bounds | 4.933 | 5.627 |
| Forced fallback | 8.300 | 8.891 |

With rank bounds the median paired reduction from the ordinary member
was 37.34% in the forest and 35.07% on the shore. It was faster on
each of the four draws per route. All six resulting attachments matched
the signed native comparison on every arm, including the forced fallback.
A separate [streaming check](../tools/shader-promotion/FRAGMENT_SAMPLES.md)
verified the attachment bytes against the saved receipts. Each route
had 52 recorded renders referring to 21 distinct images, including
the preimages. Those renders share four draws and a single launch.

The difference between rank profiles is much smaller than the difference
from the ordinary member. One launch per scene cannot establish an
ordering between the rank profiles. See the
[converter repeat failures](#why-early-depth-stays-gated) before making
a comparison against Apple. These measurements give no whole-frame
or deployment approval.

### Separating depth rejection from fragment cost

In a separate diagnostic, the same native mesh ran with each
fragment stage on scratch targets. Two draws per route used the
original equality test. Two more forced every covered fragment
through the color blend by using an always-pass depth test and
blending. Both changes apply to both arms. This setup changes the
requested rendering and serves only to identify costs. The table
uses the median of two repeats for each draw, then the median of
the two draws for each setup.

| Route | Equal, native | Equal, converter | Always and blend, native | Always and blend, converter |
|---|---:|---:|---:|---:|
| Forest | 10.842 ms | 0.297 ms | 11.345 ms | 0.843 ms |
| Shore | 12.785 ms | 0.218 ms | 12.855 ms | 0.998 ms |

This used the 127-branch native arm. With equality, repeated native
draws were exact and the converter fragment varied on both routes.
With forced coverage and blending, both implementations varied on
repetition. The gap persisted when rejection was disabled. Neither
changing depth state nor adopting the faster shader on the basis of
these times would satisfy the output requirement.

### Testing a retry after late depth rejection

A separate experiment kept the original late D32 equality test. It
first checked the reachable descriptors and copied the depth image.
If every covered lane of a quad predicted rejection, the fragment
returned a marker in the five existing scratch colors. A reduction
looked for the marker in the first color after the hardware depth
test. A surviving marker or incomplete scan triggered another
indirect draw with the complete shader. The original draw arguments
were never changed.

The following intervals include validation, the depth copy, the scan
and the retry where applicable. They exclude setting up the scratch
attachments and copying the final images to the CPU. Each column is
the median across four productive draws per route. Only the signed
control has two repeats per draw. The shared builder is the 82-branch
entry without prediction.

| Route | Signed control | Shared builder | Guarded prediction | Unequal depth bits | Forced error and retry | Missing tile and retry |
|---|---:|---:|---:|---:|---:|---:|
| Forest | 55.031 ms | 8.784 ms | 3.153 ms | 2.643 ms | 11.230 ms | 10.571 ms |
| Shore | 58.364 ms | 10.688 ms | 1.839 ms | 2.186 ms | 11.185 ms | 11.115 ms |

The guarded prediction required a difference greater than both 64
representable steps and `2^-18` in the interior of the depth range.
Neither prediction needed a retry on these draws. All listed results
matched the original native bytes on all five colors and depth.
A deliberately wrong prediction **without recovery** changed all
five colors at 175,258 pixel locations across the forest draws and
86,433 across the shore draws. Depth stayed exact. The same fault
with recovery caused all eight draws to repeat and restored every
attachment. Omitting a tile also forced all eight repeats. The
negative arm remains a failed comparison in each capture.

Adding a sixth color for the marker had already changed the original
color outputs, even with the guarded prediction. That design was
rejected. A marker in an existing target can collide with an ordinary
color, which must conservatively trigger a retry. The
[standalone mesh test](../tools/shader-promotion/mesh-retry/README.md)
also shows why this requires complete, opaque, repeatable writes.
A retry cannot undo a speculative write if the original shader
discards that pixel. The observed margin, marker scheme and retry
remain diagnostic. They have no default deployment approval.

## Correctness and deployment

A faster result needs an independent check. In a signed-bias mip test
with known colors, the two native paths matched the reference. The
converter's ordinary and bias-compatibility runs each differed on 192 of
448 payload words. The [D3D filtering rules](https://microsoft.github.io/DirectX-Specs/d3d/archive/D3D11_3_FunctionalSpec.htm)
include sampler bias in the requested level. A correct lowering must
preserve that bias and the original gradient footprint. The
[Metal shading language specification](https://developer.apple.com/metal/Metal-Shading-Language-Specification.pdf)
also rules out calling texture member functions on a null texture.

Keep the [experimental passes](../crates/dxil-metal/src/native_dxil/README.md)
off by default. Each feature combination has a separate cache identity.
Rebuild portable libraries and local device archives for the chosen
configuration. Roll back by selecting the original build with its matching
cache. The [promotion procedure](../tools/shader-promotion/README.md)
requires strict readbacks, productive matched work, unchanged controls,
balanced launch orders, stable frame pacing and a held-out route.
A static count or a time for one draw cannot approve a default change.
