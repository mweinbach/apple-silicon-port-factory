# Checking hardware volume filtering against the compiler

Run this on a Mac with the Metal 4 toolchain and a physical GPU that supports
[32-bit float filtering](https://developer.apple.com/documentation/metal/mtldevice/supports32bitfloatfiltering).
Choose a new directory for the results.

```sh
bash tools/shader-promotion/volume-filter/run.sh out/volume-filter
```

The test compares four ways to filter the same 32 × 32 × 32 volume.

* The compiler's [spatial helper](../../../crates/dxil-metal/src/native_dxil/texture/volume_weights.metal)
  reads the packed texture at integer texel coordinates.
* The same helper samples at texel centers using normalized coordinates,
  nearest filtering and constant three-dimensional offsets. The CPU
  checks the bit pattern of all four channels and independently derives
  the expected neighbor mask and fetch count for each sample.
* The GPU samples that RG11B10Float texture with linear filtering.
* The GPU samples an RGBA32Float texture containing the exact same channel
  values after expansion. Alpha is one in both views.

The CPU decodes each finite packed component and accumulates all eight
weighted contributions in integer arithmetic. It rounds the complete sum
to nearest binary32, with ties to even. The weights total `2^24`.
Every requested coordinate is exactly representable, at least half a texel
inside the image and on a 1/256 texel grid. A single mip removes any
ambiguity about level selection.

The four distributions use one exponent, a narrow exponent range, the full
finite range and sparse extremes. For each distribution, `axes=0` tests
texel centers. Values 1 through 3 give the number of coordinates allowed
a fractional displacement. A displacement can still be zero. Each row
compares 16,384 positions and 49,152 RGB components. The program checks
alpha, point reads, input echoes, canaries and command completion separately.

## Reading the output

`packed` and `expanded` count components differing from the integer reference.
`between` counts differences between the hardware paths. `maxPacked` and
`maxWide` report the largest bit distance for the nonnegative results.
`narrowed` measures a deliberately rounded binary16 control. The first
examples include the deterministic case number and raw binary32 words.

Each `points` row counts visits to the fetch callback, mismatching
four-channel results and the cases where a one-texel shift changed
the first tap. The shifted sample must also match the CPU's adjacent
texel. Counts refer to shader behavior at the helper boundary. Actual
GPU instruction counts require separate measurement.

A successful run requires exact software results, exact centers and a
sensitive negative control. The script compares complete output with and
without Metal validation. It also builds the Metal source for iOS and the
simulator. Only the macOS binary runs here. The script records the
hardware differences even when software passes. Any difference rules
out an unconditional replacement under the compiler's bitwise comparison.

On an M3 Ultra, the single-exponent three-axis row differed on 49,135
packed components and 44,950 expanded components. The expanded image
matched every single-exponent one- and two-axis result in this run.
These are observations for the test inputs. They cannot establish a
general filtering guarantee or identify the cause of a game mismatch.

The probe also builds the compiler's guarded fused multiply-add path.
For each color it checks both the ordinary and fused implementations
against the integer reference. Two additional samples use the same
eight red values in units of `2^-20`. The x numerator changes from 6
to 7 on the 256-step grid. At 6, a common factor of two lets both planes
fit exactly in binary32. At 7, the guarded path must still match
`0x39605943` while the unchecked formula returns `0x39605942`. These
two boundary probes are reported separately from the 262,144 samples.

### Zero-weight volume terms

Both fixed-point variants also run with `PF_VOLUME_TERMS`. A zero
coefficient multiplies a copy of the first positive tap. It never causes
another texture read. For each of the eight possible active-axis sets,
the test labels each of the eight neighbors in turn. It checks which
neighbors the filter requested, how often, whether infinity or NaN wins
and the exact contribution of the labeled texel. These 64 combinations
repeat within the existing input count. A separate control intentionally
feeds a new NaN with zero weight. That changes the maximum used to resolve
special values and must produce the canonical NaN.

### Accumulating XY planes

The same inputs exercise `PF_VOLUME_PLANES` alone and after the guarded
FMA path, both with `PF_VOLUME_TERMS`. Each XY product splits into an
integer and a fraction on the 2⁻²⁸ grid. The filter weights the two
planes in Z and carries the low bits before rounding once. The CPU
reference computes the complete weighted sum independently. For each of
the 64 special-value cases the test also checks both variants' requested
neighbors and read counts, including planes with zero weight.
