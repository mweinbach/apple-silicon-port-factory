# Native DXIL compute experiments

Use a matching compiler, preparation tool and player. These Cargo features
are off by default. They change the default pass list **in that build**.
Create fresh private caches for each configuration. Keep the known-good
producer and its original cache available for rollback. Never relabel an
old library as the output of a new configuration.

For the lowering and binding contract see the
[native compiler guide](../../crates/dxil-metal/src/native_dxil/README.md).
The [measurement guide](../../crates/d3d12-replay/MEASUREMENT.md) covers
paired execution of original dispatches. Test a change in isolation
before measuring a combination. A feature can be enabled and still have
no eligible sites.

## Control flow

* `experimental-checked-wave-width` can specialize a compute width query
  when the original DXIL and the pipeline admission contract require 32
  lanes. Recover [the requirement](../../crates/dxil-metal/src/native_dxil/wave/admission.rs)
  from the original bytes and check the actual final Metal pipeline,
  including archive hits and re-specializations. A partial wave still has
  the same width. Its active mask may be smaller. Keep both control paths
  when the width is unknown.
* `experimental-carried-exits` uses branch regions. A loop may exit from
  its header with the current values or from its latch with the next
  iteration's values. The [exit proof](../../crates/dxil-metal/src/native_dxil/emit/flow/scoped/branches/carried.rs)
  matches each exit PHI to the corresponding back-edge input. It checks
  uses on incoming edges, including values that can escape in a descriptor
  index or mip query. An accepted loop takes one parallel snapshot at
  exit. An early exit executes no part of the body. A mismatched value,
  unsafe transfer or lane-sensitive operation keeps the original schedule.
* `experimental-loop-values` can retain a closed scalar expression from
  a texel defined outside every cycle. Its first evaluation stays inside
  the original loop. Measure the cost of keeping those values live.
* `experimental-rotated-exits` carries the already rounded scalar
  products used to form a ray across a verified loop. At an early exit
  the same projection can consume the current products. The
  [rotation proof](../../crates/dxil-metal/src/native_dxil/optimize/exit_tails/rotate.rs)
  checks the incoming values, the exit edges and the original rounding
  points. It declines a conflicting product contraction, a new side
  exit or an intervening collective. The compiler rechecks the rewritten
  graph and the saved proof before emitting code.
* `experimental-repeated-diamonds` recognizes a conditional calculation
  that runs on one path and then again on every path. The
  [matcher](../../crates/dxil-metal/src/native_dxil/optimize/repeated_diamonds.rs)
  compares the operands, operations, edges and incoming PHI values.
  It can reuse the mandatory calculation before the outer decision.
  A guarded divide stays inside its arm and optional reads stay under
  their original condition. Check both outcomes, including a zero
  denominator on the path that skips division.
* `experimental-octahedral-coordinates` recognizes a bounded pair of
  masked integers decoded with separate binary32 multiplies and adds.
  The [coordinate proof](../../crates/dxil-metal/src/native_dxil/optimize/octahedral.rs)
  derives the exact grid for the two signed coordinates. It can replace
  the conditional fold with two signed minima. A product outside the
  proven range, a different rounding sequence or a precise operation
  can invalidate that identity. Exercise the diagonal and both zero signs.

Specializing a guest shader requires device evidence. An x86 ordering
setting governs the host code that submits the work. It cannot justify
removing a shader barrier, changing wave participation or treating a
writable descriptor as immutable.

## Table reads and precision

`experimental-structured-words` caps a record index before multiplying
by the stride. `experimental-static-fields` checks the exclusive end of
one proven four-word field. For same-element groups, combine the word
proof with `experimental-structured-fields`. That feature can also
affect fragments. `experimental-record-limits` changes eligible
power-of-two bounds tests. `experimental-record-tails` can combine
ordered short fields into masked calls. Test null buffers, short byte
counts, gaps, repeated lanes and wrapped indices. The
[tail helper](../../crates/dxil-metal/src/native_dxil/emit/partial_record.metal)
checks each requested word separately.

`experimental-cbv-spans` extends that helper to constant buffer rows
when the shader already needs it. A singleton, read-only table entry
with a literal row and the first two, three or four lanes live can share
one pointer and byte limit check. The last required byte can be before
the end of the row. A shorter binding still returns every available
word. Sparse lanes, a possible atomic alias and a byte limit that would
overflow keep the original access plan. Run
[the prefix tests](../../crates/dxil-metal/src/native_dxil/tests/gpu/cbv_spans.rs)
with null bindings and every byte limit in the fixture.

`experimental-table-rows` applies the same short-buffer fallback to
compute and ordinary graphics shaders without requiring a structured
buffer. It takes precedence over `experimental-cbv-spans`. For a static
row with two or more live words, one check covers the last live word.
For example, Y and W need 16 bytes, even though the shader reads only
eight. Neither path reads X or Z. Dynamic rows, root descriptors and
possible atomic aliases keep their existing checks. The extra helper
can cost more than it saves on a small shader. Compare both builds on
the same dispatch or draw.

`experimental-half-carry` for compute and `experimental-draw-half-carry`
for ordinary graphics stages use the same binary16 widening helper.
The helper maps exponent 31 to 15 before widening, then restores the
high exponent bit in the binary32 result. This keeps signaling NaN bits
out of the numeric conversion and preserves the payload even when a
shader reinterprets the result as an integer. Neither option changes
the precision of subsequent arithmetic.

`experimental-draw-half-pairs` applies that repair to both halves of
one 32-bit word in a vertex or fragment shader. The second conversion
must use a logical shift by 16 in the same block. A bitcast of the low
result can still read its original payload. The scalar helper handles
unpaired conversions.

`experimental-quiet-draw-pairs` can skip payload repair when both halves
feed single-use arithmetic chains ending at `max(x, +0)` in the same
block. An extra use, a bitcast of either lane, a reversed maximum or
`DISABLE_NAN_INF_OPTIMIZATION` keeps the payload-preserving pair.

`experimental-observed-halves` allows native half widening only when
the [use analysis](../../crates/dxil-metal/src/native_dxil/optimize/observed_halves.rs)
proves the NaN payload unobservable. An escaping bit pattern keeps the
payload-preserving conversion. Check both zero signs, subnormals,
infinities and every NaN encoding. This option leaves accumulator
precision unchanged.

`experimental-half-narrow` packs legacy compute `f32tof16` results
with bounded integer shifts. It truncates finite overflow to the largest
finite half, preserves signed zero and retains nonzero NaN payloads.

### Output arithmetic

Test `experimental-fused-products`, `experimental-fused-mad` and
`experimental-reciprocal` separately and together. They change the
rounding points of fast multiply-add pairs, non-precise FMad calls
and eligible fast divisions respectively. The reciprocal helper
keeps direct division outside its denominator range. Even inside that
range a correctly rounded reciprocal can move a binary16 store from
`0x3c92` to `0x3c93`. Compare both paths against their own arithmetic
models before checking the final bytes against the reference.

`experimental-unit-ratio` specializes eligible `+1.0f / y` divisions
under signed flush-to-zero arithmetic. It clamps the fast reciprocal's
input to `[2^-126, 2^126]`, restores the sign and selects infinity for
zero or subnormal divisors, zero for larger magnitudes and a quiet NaN
for NaNs. Explicit denormal modes other than `any` are unsupported.
`DISABLE_NAN_INF_OPTIMIZATION` disables this specialization. Run
`unit_ratio_signed_endpoints` to compare against the original helper.

`experimental-quantized-divisions` corrects a reciprocal estimate with
two FMAs when both operands are differences of packed half words.
The pass follows unsigned casts and selects, then requires a single-use
scale, bias, numeric clamp and unsigned truncation. The bounds ensure
that replacing a zero denominator with one preserves the stored bin.
For example, an uncorrected reciprocal can send `8880 / 10637` to bin
13 instead of 12. `dispatch_quantized_differences` checks this boundary
and both signs with each half packer.

`experimental-numeric-extrema` uses Metal's numeric min and max in
loops whose results feed only further checked reductions, numeric
equality or addition of one. Those uses cannot distinguish zero signs.
When all inputs are NaNs the addition receives the original seed, not
an arbitrary payload. `dispatch_masked_extrema` tests the seed across
two loops and masked updates. Both arithmetic passes respect precise
operations and `DISABLE_NAN_INF_OPTIMIZATION`. Memory tags give no
permission to assume that runtime resources are disjoint.

`experimental-fused-dots` contracts non-precise `dot2`, `dot3` and
`dot4` calls in compute functions that permit refactoring. It rounds
the X product first, then accumulates Y, Z and W in order with `fma`.
For example, a Y product of `(1 + 2⁻²³)(1 − 2⁻²³)` added to −1 leaves
−2⁻⁴⁶. Swapping X and Y gives +0 instead. `dot_chain_residuals` checks
each lane on Metal against the same cases as the solver. Precise calls
and requests with `DISABLE_NAN_INF_OPTIMIZATION` keep separate rounding
for both dots and FMad.

`experimental-ratio-residuals` groups `(1 - x) - y` as `1 - (x + y)`
when two fast scalar divisions use the same dynamic divisor in a
compute block. Both subtractions must allow refactoring, be adjacent
and have matching fast flags. The first result must have one use.
`DISABLE_NAN_INF_OPTIMIZATION` vetoes the rewrite.

This changes rounding. For `x = y = 2⁻²⁵`, grouping gives the exact
answer. For `x = 0.5` and `y = 2⁻²⁵`, the original order is exact.
If the rounded ratios are nonnegative and sum to at most one, both
orders have absolute error at most 2⁻²⁴ under round-to-nearest.
A shared divisor alone does not imply that range. The bound does
not cover later arithmetic or guarantee identical stored bytes.
`dispatch_ratio_residuals` compares both orders with a CPU model.

`experimental-ordered-products` tests a different rounding schedule.
For a compute shader that permits refactoring, the
[use analysis](../../crates/dxil-metal/src/native_dxil/fused/weighted.rs)
can combine four to eight fast scalar products into a chain of FMAs.
It retains the last rounded product. Intermediate products must have
one consumer, and all paths from the selected sum must lead to output
data. A use in an address, predicate, mask or wave operation blocks the
rewrite. Only enabled store components count as output. A UAV read
can observe an earlier store through another binding, so the pass
skips shaders with UAV reads, atomics, coherent UAVs or dynamic UAV
indices. Rotation of loop exits requires the split schedule. A precise
shader retains its original evaluation. The NaN/Inf compatibility
flag disables both product contraction passes.

Compare fast-mode results with an independent model of **each** order.
The two orders can produce different low bits. Test precise and exactly
representable inputs against the converter as well. Keep strict output
differences in the record even if the alternate schedule was permitted.

## Packed texture reads

For a live, validated view the texture unit can often fetch the exact
texel. Interpolation has a separate precision requirement. Keep the
original descriptor, null, mip, sampler and view checks in front of the
optimized reader. Re-evaluate a mutable binding after a change. Neither
a cached library nor a recorded descriptor establishes the current
format.

| Feature | Eligible work | Boundary to test |
| --- | --- | --- |
| `experimental-cube-row-reads` | Two horizontal pairs on one packed face with all four taps live, using Metal 4.1 block reads | Compile the scalar path too. Test a nonzero base mip, the final row and column, and a footprint crossing a face. |
| `experimental-uniform-cube` | For inline compute `SampleLevel` on a tagged RGBA16Float cube, return one of four bit-identical finite taps. Their positive integer weights sum to 65536. | `dispatch_uniform_cube` checks all six faces, two mips, unequal taps, bias, MinLOD and null views. Seams, corners, collapsed axes, mixed zero signs and nonfinite taps use the original filter. Mip blending stays separate. |
| `experimental-cached-cube` | Keep the live taps in local variables for both the equality test and exact sum. This also covers seams, corners and collapsed axes. | No values persist across samples. At a corner three real taps share the diagonal weight and sum to 196608. Mixed zero signs, unequal colors and nonfinite taps still use the exact accumulator. |
| `experimental-cube-unit-solo` | Resolve the three positive taps on unit faces at a verified site | Keep the separate one-neighbor case and the exact corner division. |
| `experimental-cube-unit-run6` | Share unit-face reads among six active lanes with the same mip | Test holes in the live mask, different levels and runs shorter than six. |
| `experimental-cube-cell-reads` | Share taps at a common cell with the same face and mip | Parity narrows the search. Compare the entire key, choose a live producer and keep each lane's own weights. |
| `experimental-volume-interior` | Read an interior eight-tap region after proving the address mode, extent, finite grid and live neighbors | Test singleton dimensions, borders and zero weights. `experimental-volume-offsets` changes how admitted addresses are formed. |
| `experimental-volume-planes` | Accumulate packed plane products and combine their exact integer words | Exercise carries between words, mapped border colors, subnormals and exceptional channels. This takes precedence over `experimental-volume-terms`. |

The [cube read tests](../../tools/shader-promotion/cube-reads/README.md)
include swapped neighbors and incorrect mip selection. A guard that only
works on constant-color images cannot pass those controls. A whole
dispatch must also preserve its output and every resource side effect.

### Keeping exact packed interpolation

`experimental-zero-offset-axis` is a coordinate optimization. At zero
offset the helper reduces periodic coordinates first. For extents through
16,384 the magnitude times the extent on an 8-bit fractional grid can be
rounded by one biased FMA. The signed result still needs the correct
half-texel shift and address mode. Larger extents keep the original
rounding. Test negative ties, wrap seams, infinities and NaNs. A nonzero
texel offset keeps the general calculation.

`experimental-projected-planes` tests the computed XY planes before
the Z blend. In each active component of an authenticated packed view,
let `e` be the minimum binary32 exponent field with a floor of 113.
For snapped fractions `x` and `y`, let `q` be the sum of the trailing
zero counts of `x | 256` and `y | 256`. The plane grid spacing is
`2^(e + 1 + q - 150)`. A plane strictly below 2²⁴ times this spacing
also bounds every contributing intermediate at its own spacing.
[The proof and the implementation](../../crates/dxil-metal/src/native_dxil/texture/volume_weights.metal)
require both planes to pass, with a finite upper bound. Equality at the
cutoff takes the full path. The two exact integers then fit in 24 bits
each. The final weights sum to 256, so one unsigned 32-bit sum suffices.

`experimental-unscaled-planes` changes the full path. Each exact XY
product has at most 23 significant bits. Its fractional part lies on a
2⁻²⁰ grid. The sum of four such fractions stays below four, and the
whole terms sum to at most 65,024 × 65,536. The helper combines the
parts before rounding once and retains the special-value handling.
This option works with or without the projected test.

Use the [filter grid](../../tools/shader-promotion/filter-grid/README.md)
to distinguish exact point reads from linear sampling. On an M3 Ultra,
for each of the eight choices of hidden corner, all 255 constructed
triples produced at least one collision in hardware-filtered packed RGB.
The exact RGB results in each triple were distinct. Given those seven
other texels and that sample, the missing result cannot always be
recovered. This counterexample concerns the constructed inputs. It
does not estimate a mismatch rate in a game.

The [expanded plane test](../../tools/shader-promotion/filter-layers/README.md)
checks a different path. A full-precision texture carries RGB and a
bound on the significant bits needed for each XY plane. The GPU samples
two planes and checks the exactness of their difference before a final
FMA. The test includes a case where both hardware samples are exact
but rounding the difference changes the color. A live implementation
also needs fresh data, a matching view and sampler, an exact fallback,
and a measurement that includes preparation and synchronization.

### Sharing code for explicit levels

`experimental-compute-level-calls` lets fixed compute sites share a
[filter function](../../crates/dxil-metal/src/native_dxil/texture/lod/level_calls.rs).
`experimental-shared-zero-lod` handles repeated level-zero calls. Each
caller still performs its own sample under its original guard.

* `experimental-inline-zero-view` inlines the direct mip-zero checks for
  repeated 2D calls whose views can set a minimum LOD. They still share
  one out-of-line fallback for other bindings. This does not enable
  hardware interpolation on tagged formats. `hardware_zero_endpoint`
  exercises both layouts with live bindings on a Metal device.
* `experimental-view-runs` checks one fixed 2D view and sampler for
  two to four mip-zero reads in the same block. It keeps dependent
  coordinates in order. A null texture or failed check takes the
  original path. Tagged views still require `experimental-hardware-zero-lod`.
  `view_run_endpoint` compares both paths across descriptor changes.
* `experimental-gather-switch` combines equivalent fixed 2D gather
  runs behind a workgroup-uniform switch. The table slots must be
  consecutive and the coordinates, sampler and per-lane projections
  must match. The range check precedes descriptor selection and the
  default edge keeps its own values. `dispatch_gather_switch` rotates
  two textures and a null descriptor across the three arms.
* `experimental-packed-zero-lod` skips mip selection for tagged 2D
  views with a zero view floor, +0 bias, zero sampler minimum, linear
  min/mag and clamp-to-edge on both axes. It checks those fields at
  each call. The original snapped coordinates, active texel reads and
  exact planar accumulator still determine the color. Extended limits
  and other address modes use the general filter. Run `packed_zero_endpoint`
  on a Metal device to exercise rebinding and the fallback in one PSO.
* `experimental-hardware-zero-lod` opts into Metal's interpolation
  precision for explicit +0 compute samples on tagged 2D planes. The
  live guard requires zero view floor, +0 bias, zero minimum, ordinary
  nearest or linear mip selection, linear min/mag and XY clamp. It runs
  after null and projection checks and preserves the literal offset.
  Precise functions and `DISABLE_NAN_INF_OPTIMIZATION` veto the pass.
  The mip is provably zero, but hardware can round a channel differently
  from the integer filter. `hardware_zero_endpoint` checks those samples
  against direct Metal reads and the fallback against the CPU model.
* `experimental-array-zero-runs` shares a live descriptor check across
  four to eight explicit +0 compute samples on one fixed 2D array and
  sampler pair. The direct path needs a non-null, untagged view with no
  floor and a zero sampler bias and minimum. It computes each array layer
  and offset at the original sample site. A later coordinate can depend on
  an earlier result. Other bindings use the original per-sample checks.
* `experimental-active-array-zero` extends those runs to conditional SRVs
  with one shared layer and zero offsets. It requires the separate
  `experimental-hardware-zero-lod` permission. It keeps the exclusion
  report and null projection, then rounds and clamps the layer once on
  the active path. Tagged views require linear XY clamp and ordinary mip
  selection. A bias, minimum or view floor uses a shared filter function.
  Each fallback call checks for a null texture before accessing its sampler
  or computing the layer. The filter uses the same mip and address rules
  as an individual sample.
* `experimental-paired-zero` shares checks across straight-line runs with
  at least four calls each to two fixed texture and sampler pairs. It needs
  `experimental-hardware-zero-lod` permission. A live point-clamp first
  pair uses an integer texel read after snapping to the 1/256 grid. A live
  linear-clamp second pair uses hardware sampling. Both need tagged views,
  ordinary mip limits, zero floor, bias and minimum. Any miss, including a
  swap of filter roles, executes the original sequence. Neither path moves
  a sample across dependent arithmetic.
* `experimental-sample-loop` folds repeated instructions in a paired
  region into a loop with two iterations per step. Both branches keep
  their own sample operations. The matcher checks every operand, including
  exact literal progressions, and rejects escaping intermediates. It can
  move a later sum into the loop when its seed is available at entry and
  its terms follow iteration order. `sample_loop_endpoint` compares the
  loop and straight-line code while rebinding descriptors.
* `experimental-paired-floor` checks a common lower bound once before
  the direct path. A positive normal bound at most 2^126 lets the shader
  use a numeric maximum and a protected reciprocal at each site. Other
  bounds take the original path. `paired_weights_endpoint` checks both
  paths with mixed bounds and descriptor changes.
* `experimental-hardware-volume-zero` independently allows that rounding
  for explicit +0 compute samples on tagged 3D textures. All three axes
  must clamp. Volume runs and shared level helpers keep their own filters.
  `hardware_volume_endpoint` exercises the same PSO with different depths,
  untagged views, null descriptors and a wrapped depth axis.
* `experimental-level-zero-route` reuses the hardware fetch in an
  outlined, non-cube compute group whose explicit levels are all +0.
  The extra route checks the live view metadata, sampler bias and
  minimum after the null check. Even a literal −0 level prevents that
  specialization. At a fractional sampler minimum, compare the tagged
  packed path with the exact CPU result and the converter with a direct
  Metal sample. Record any hardware rounding differences separately.
* `experimental-sample-components` limits the return value of either
  shared function to the shortest leading vector that covers **all**
  uses at **all** its call sites. Red plus blue requires RGB. Any use of
  alpha keeps RGBA. The filter still computes the full value internally
  for range checks and fallback decisions. An unproved use or an
  incompatible call keeps the ordinary signature.
* `experimental-ordered-levels` uses ordered comparisons for packed
  cube and volume `SampleLevel` calls that have a verified constant
  selection, no instruction clamp and a zero view floor. The
  [level selector](../../crates/dxil-metal/src/native_dxil/texture/ordinary_levels.metal)
  receives the biased LOD. A NaN request selects the upper bound. The
  lower bound wins a tie at that endpoint. The emitter preserves the
  distinction between nearest and linear mip filtering.
* `experimental-cube-width` derives the selected side from the bound
  cube view in the packed path. The compiler checks every member of a
  [shared group](../../crates/dxil-metal/src/native_dxil/texture/lod/level_calls/ordinary.rs).
  Rebind the texture and sampler after recording to test the runtime
  contract. A changed base level, a null descriptor or a nonfinite
  limit must never inherit another binding's proof.

Check `exit_tails::rotate::tests`, `level_calls::ordinary` and
`level_calls::components` with and without the corresponding features.
The component tests include a cube sampled only for red and a group
of 2D sites with different component masks. Run the device comparisons with the same
original inputs and fresh caches for each compiler. Compare against
both the unoptimized native output and the independent reference.

`experimental-terminal-tiles` extends the final texture store check to
four writes through one fixed 2D UAV handle. Each base coordinate must
be a left shift by one. Setting the low bit selects the next texel, even
if the shift wrapped. The four stores must cover the tile in row order,
with only pure instructions between them and no later effect on any
successor path. This removes three per-thread fences. It keeps all four
writes, null checks and any earlier fence protecting a read. The proof
concerns one thread and makes no claim about other threads' coordinates.
Run `dispatch_terminal_tiles` and `reference_terminal_tiles` on Metal.

## Run focused checks

With Python 3.9+ and `z3-solver` installed, run the
[offline math checks](../../tools/shader-promotion/prove_compute_math.py):

```sh
python3 tools/shader-promotion/prove_compute_math.py
```

The solver checks table byte limits and word indices for every multiword
mask and arbitrary 32-bit row and size inputs. It also compares the
half-carry result with IEEE widening and explicit exponent-31 bits for
every packed operand, including unrelated upper bits. Run
`dispatch_cbv_spans` and `half_widen_preserves_every_encoding` on hardware
to test the generated Metal as well.

The solver checks every nonnegative binary32 product up to 2 for the
split decode, then checks both folded output words on the resulting
grid. The mip check verifies that the extra hardware route excludes
packed views and selects +0 with or without a view floor. A separate
check proves that the tagged route selects mip zero with linear clamp
on both axes. The plane test enumerates all 65,536 XY fraction pairs
and uses directed rounding
to check the subtraction guard. `unsat` means no counterexample exists
under the stated assumptions. Sixteen witnesses must return `sat`,
including a four-product sum that gives +0 with split operations and
−2⁻⁴⁶ with FMAs. For each of 10, 6 and 5 fraction bits, two examples
show a one-step change in a nearest-even store. One contracts a multiply
and add. The other reverses two FMAs with the same starting value.
Counting FMAs alone cannot establish parity. A solver timeout fails the check.
These checks assume
IEEE arithmetic. Run the device tests to check actual shader lowering
and texture hardware.

From the repository root on a Metal development Mac, use one build job
and one test thread. Run the same cases first with the default features
by omitting the `--features` argument. Give each invocation a private,
empty target directory if the workspace is in concurrent use.

```sh
cargo test --locked -j 1 -p dxil-metal --lib --target aarch64-apple-darwin \
  --features experimental-carried-exits,experimental-checked-wave-width \
  -- direct_exits::carried native_dxil::tests::waves --test-threads=1
cargo test --locked -j 1 -p dxil-metal --lib --target aarch64-apple-darwin \
  --features experimental-cube-row-reads,experimental-volume-planes \
  -- sampler_lod::centers sample_run::planes --test-threads=1
cargo test --locked -j 1 -p dxil-metal --lib --target aarch64-apple-darwin \
  --features experimental-static-fields,experimental-observed-halves \
  -- static_fields_preserve_every_trailing_word_and_wrapped_index \
  observed_halves_preserve_all_visible_words --ignored --test-threads=1
cargo test --locked -j 1 -p dxil-metal --lib --target aarch64-apple-darwin \
  --features experimental-cbv-spans,experimental-zero-offset-axis,experimental-projected-planes,experimental-unscaled-planes \
  -- dispatch_cbv_spans fixed_axis_matches_independent_addressing \
  exact_unscaled_fractions_with_and_without_projection --ignored --test-threads=1
cargo test --locked -j 1 -p dxil-metal --lib --target aarch64-apple-darwin \
  --features experimental-repeated-diamonds,experimental-octahedral-coordinates,experimental-level-zero-route,experimental-ordered-products \
  -- compare_product_orders repeated_guarded_divisions checked_coordinate_folds \
  reciprocal_bounds_and_fallback exact_fused_residuals mad_table_residuals_and_precise_veto \
  dot_chain_residuals \
  live_zero_route packed_zero_endpoint hardware_zero_endpoint shared_zero::repeated_planes shared_zero::rgb_planes \
  --ignored --test-threads=1
```

Run device cases first in a fresh process with both validation layers
off. Repeat with `MTL_DEBUG_LAYER=1` and `MTL_SHADER_VALIDATION=1`.
Check that each filter ran the intended tests. An offline library build
alone establishes neither execution nor speed. For an original capture,
also record the optimized library hash, actual pipeline, input digest,
changed outputs and independent reference. Keep all strict differences
visible even when native variants agree.
