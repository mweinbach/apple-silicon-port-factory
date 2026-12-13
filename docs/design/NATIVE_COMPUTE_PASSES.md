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

`experimental-observed-halves` allows native half widening only when
the [use analysis](../../crates/dxil-metal/src/native_dxil/optimize/observed_halves.rs)
proves the NaN payload unobservable. An escaping bit pattern keeps the
payload-preserving conversion. Check both zero signs, subnormals,
infinities and every NaN encoding. This option leaves accumulator
precision unchanged.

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
| `experimental-cube-unit-solo` | Resolve the three positive taps on unit faces at a verified site | Keep the separate one-neighbor case and the exact corner division. |
| `experimental-cube-unit-run6` | Share unit-face reads among six active lanes with the same mip | Test holes in the live mask, different levels and runs shorter than six. |
| `experimental-cube-cell-reads` | Share taps at a common cell with the same face and mip | Parity narrows the search. Compare the entire key, choose a live producer and keep each lane's own weights. |
| `experimental-volume-interior` | Read an interior eight-tap region after proving the address mode, extent, finite grid and live neighbors | Test singleton dimensions, borders and zero weights. `experimental-volume-offsets` changes how admitted addresses are formed. |
| `experimental-volume-planes` | Accumulate packed plane products and combine their exact integer words | Exercise carries between words, mapped border colors, subnormals and exceptional channels. This takes precedence over `experimental-volume-terms`. |

The [cube read tests](../../tools/shader-promotion/cube-reads/README.md)
include swapped neighbors and incorrect mip selection. A guard that only
works on constant-color images cannot pass those controls. A whole
dispatch must also preserve its output and every resource side effect.

### Sharing code for explicit levels

`experimental-compute-level-calls` lets fixed compute sites share a
[filter function](../../crates/dxil-metal/src/native_dxil/texture/lod/level_calls.rs).
`experimental-shared-zero-lod` handles repeated level-zero calls. Each
caller still performs its own sample under its original guard.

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

## Run focused checks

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
```

Run device cases first in a fresh process with both validation layers
off. Repeat with `MTL_DEBUG_LAYER=1` and `MTL_SHADER_VALIDATION=1`.
Check that each filter ran the intended tests. An offline library build
alone establishes neither execution nor speed. For an original capture,
also record the optimized library hash, actual pipeline, input digest,
changed outputs and independent reference. Keep all strict differences
visible even when native variants agree.
