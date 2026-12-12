# Gradient math readback

Run `bash tools/shader-promotion/gradient-math/run.sh out/gradient-math-01`
on an idle Apple family 9 or newer Mac with macOS 26 and the Metal toolchain.
Give each run a new, private directory. It retains the emitter sources, AIR,
metallib, toolchain versions, hashes and logs. Compilation is offline with
fast math and implicit contraction off. Each of two fresh processes checks
its actual pipeline validation state. The second requires both Metal API and
shader validation. A command error, damaged guard, incomplete interval, change
in a checked word, missing negative control or different readback fails the run.

The driver submits one batch at a time and waits for completion before
reading or reusing the buffer. A 32-wide device uses at most 98,496 bytes
for this readback. Each SIMD group reports its first index, population,
index sum modulo 2^32, width, counts and a sample. A tiny number of indices
is copied back relative to the total. The counts compare each component by
bit pattern on the device, including zero signs and nonfinite words.

## Normalized ellipses

Use the compiler's original and bounded calculations at the point where
exponent scaling has put the largest absolute component in [0.5, 1].
Eight stripes of 2^23 inputs cover every significand of a leading component.
They exercise rank one, aligned and perpendicular cases, near-equal singular
values, the tiny-length rescaling threshold, cancellation, dense and mixed
magnitudes. Compare both coordinates, squared major length and absolute
determinant. Also check the input range, finite bounds, axis-aligned output
and a host word derived from the input. Taking a square root of the raw
squared gap without rescaling must fail on the entire tiny stripe.

## Line and mip interpolation

Compare the fixed midpoint and strictly interior weight to the compiler's
general weighted filter. The exact mip endpoint bypasses interpolation in
the caller. Three streams each use 2^32 scalar indices.

* Enumerate all ordered pairs of binary16 encodings, widened by Metal.
  For a sample of finite pairs, independently add and halve in host double
  precision and round once to binary32.
* Enumerate each binary32 encoding in the first argument. Choose one
  partner per index from deterministic hash, equality and opposite-sign
  cases.
* Concentrate both operands near the binary32 normal boundary. Encodings
  repeat. A simple sum of two rounded half products must disagree here.

One interior weight per four adjacent indices includes the smallest positive
normal and the predecessor of one. Mismatch counts are scalar. The negative
control, prior specialization, NaN, invalid weight and equality counters count
four-wide groups.

For close nonzero endpoints, reversing the subtraction and then negating
one factor of the fused product preserves its value. Subtracting two
negative zeros gives positive zero. Negating the midpoint weight or the
interior difference makes the product negative zero. Adding it to the
negative base preserves negative zero.
Opposite zero signs give positive zero in either order. Check all four
ordered zero pairs in the binary16 stream. Keeping a positive factor
with the original subtraction and removing the positive-bound check
must miss the double negative zero. Dropping the endpoint clamps must
change output near the normal boundary. Also compare both helpers directly
with their prior versions.

These are differential checks of the generated arithmetic with a sampled
independent reference. They neither enumerate every binary32 pair and weight
nor validate the surrounding sampler, rank a draw or authorize deployment.

## Square views

Compare the original two-tap footprint to both checked square-view helpers
on 2^26 gradient pairs across powers of two from 2 to 32768. Compare each
axis component, LOD bits and tap count, including zero, tiny components,
nonfinite differences and overflow after scaling. Independently check the
axis and tap count for a sample of single-component inputs on the host.
At the exact one-texel tie check the LOD too.

The negative control rescales the axis without first dividing by the view
width. It must disagree on tiny components and on two-tap cases, where
the span actually affects sampling. This test covers arithmetic. The GPU
route and indirect draw tests check real view sizes and fallback decisions.

The scale test separately checks the two possible sources of rounding
error. It visits all 8,388,608 significands for each of the 15 size shifts
and both signs on either side of the normal boundary. It also cycles
through five binades starting at one quarter and compares the quotient
with one. The four denominators are the previous float, the numerator
itself, the next float and the second previous float. The quotient and
the direct comparison must give the same strict decision. An inclusive
comparison must fail on every tie.

This relies on correctly rounded division with fast math disabled, as
specified in [MSL section 8.4](https://developer.apple.com/metal/Metal-Shading-Language-Specification.pdf).
For adjacent positive normal floats the exact ratio above one exceeds
the midpoint between one and its successor. The two scale operations
must still occur in order. A width division followed by rescaling can
flush a component that would survive if the powers were combined.

The third square build sends both zero and nonfinite gradients through
the isotropic fallback. It must preserve the complete footprint. Both
scaled builds also compare a forced one-tap plan against the dedicated
one-tap calculation on the same inputs. The comparison includes raw LOD
bits before sampler bias and clamping.

The quarter-span test covers all 2³² binary32 encodings in each of two
components, using opposite signs. It requires the two multiplications by
one half and the single multiplication by one quarter to agree bit for
bit. An integer exponent model independently checks all finite values
and both infinities under the device's float flush policy. The test
checks NaNs for class and for unchanged raw bits across implementations.
Using one half for the offset must disagree for both signs of every
finite encoding with biased exponent 2 through 254.

## Two-tap threshold

The checked scale pass needs the ceiling of the base-two logarithm of
the rounded root. It uses the squared major length directly. This
identity requires positive normal binary32 inputs and precise square
root with round-to-nearest. It is unsuitable for fast math.

At each power of four, divide the interval by that power to work near
one. Let `u = 2^-23`. The midpoint between 1 and its successor is
`1 + u/2`. Its square is `1 + u + u²/4`, strictly between the first
and second floats above one. Both the power and its first successor
therefore give the same rounded root. Every remaining word before the
next power has a rounded root above this threshold. A carry every two
binary32 exponent intervals implements that decision.

The probe reads the helper from the compiler and compares all
2,130,706,432 positive normal binary32 inputs to the original square
root, the original exponent calculation and a separate interval count.
The host checks a root and both results from every SIMD group. Using the mathematical root before binary32
rounding must disagree at exactly 127 words, one above
each representable normal power of four. The full footprint comparisons
also cover the zero and nonfinite paths, which bypass this helper.

## Nearly equal axes

For normalized gradients, one diagonal of the two-by-two matrix is
at least 1/4. Its nearest smaller neighbor is at least 2^-26 away.
When both components of the gap are below 2^-32 in magnitude, the
diagonal difference must therefore be zero. The candidate scales only
the off-diagonal component by 2^64 before squaring and undoes that
factor after the root. This covers the compiler's small-vector path. In the
additional range the original and scaled squares are both normal and
the power-of-two scaling preserves their rounding.

The probe extracts the calculation from the compiler and compares it
with the single-root experiment in `gaps.metal`. The compiler keeps
the existing two-path formula. The test visits both signs of every
binary32 magnitude below four, first at a diagonal tie and then at a
separation of 2^-26. Each sweep covers 2,164,260,864 pairs. Squaring
the unscaled gap directly must lose small nonzero lengths at ties.

In the second sweep the separation squared is exactly 2^-52. The observed
M3 Ultra dot product adds that term while rounding the other square,
even with implicit contraction disabled. Check the fused model on the
device and one sample per SIMD group against host `std::fma` followed
by square root. A separate host multiplication and addition must split
from this model at 151 samples for the specified 32-lane schedule.
This last test characterizes the observed device and toolchain. A
different dot-product reduction requires a new investigation.
