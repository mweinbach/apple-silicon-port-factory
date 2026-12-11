# Check the rounding boundaries in two-tap filtering

An anisotropic texture filter can use the length of a gradient axis
and the ratio of two lengths to choose between one and two taps.
This small Metal experiment tests two ways to make those decisions
without computing a square root and a quotient just for the comparisons.
It leaves the filter, its coordinates, mip levels and compiler defaults
unchanged.

On macOS 26 or later with Xcode's Metal toolchain and an Apple family 9
or newer GPU, run the following command with a new output directory.

```sh
mkdir -p out
bash tools/shader-promotion/filter-decisions/run.sh out/filter-decisions
```

The script builds a library offline with fast math and implicit
contraction disabled. It checks that the original operations and the
explicit fused multiply-add survived in AIR. Two processes run with
validation on and off. They check the pipeline's validation state,
overwrite the same 2 MiB payload in batches, verify the surrounding
sentinels and compare every result against a host integer calculation.
The directory retains sources, tool versions, logs and SHA-256 manifests.

## What the comparisons test

The oracle expects round-to-nearest, ties-to-even for binary32. The
[Metal specification, sections 8.2 and 8.4](https://developer.apple.com/metal/Metal-Shading-Language-Specification.pdf#page=368)
also allows rounding toward zero. A failure on a different device needs
investigation. Keep the original operations outside the proven domain.

For a positive squared length `x`, the filter admits roots from 0.5 through
2 and uses the ceiling of the base-two logarithm of the rounded root.
The tests use every binary32 input in `[1/8, 8)`, including both neighbors
of each boundary. That gives 50,331,648 inputs.

* At an upper boundary `T` equal to 0.5, 1 or 2, the midpoint above
  `T` is `T * (1 + 2^-24)`. Its square is just **above** the first
  float after `T²`. The rounded root of that first successor still
  equals `T`. The second successor rounds above `T`.
* In the candidate, `fma(x, 3 / (8 * T²), 5 / 8)` is a single rounded
  operation. At the first and second successors its exact value is
  3/8 and 6/8 of an ulp above 1, respectively. The comparison with 1
  has the same transition. Each of the three factors is exactly
  representable. The lower admission test uses `x >= 0.25` because
  the previous float lies below the square of the lower midpoint.
* Comparing `x` directly against all three squared upper bounds is
  the negative control. The verifier requires exactly the three
  predicted wrong inputs at their exact bit patterns.

For each positive denominator `y` in the same range, the test uses the
previous float, `y` itself and both immediate successors as numerators.
It checks 201,326,592 pairs. The first successor divided by `y` exceeds
the rounding midpoint above 1 because the significand of `y` is less
than 2. The candidate multiplies the difference by
`1.5 * 2^(-ceil(log2(y)))` and adds 1 in a single fused operation.
The first positive step then contributes 1.5 ulps at a power of two
and 0.75 ulp otherwise. Both round above 1. Equal and smaller inputs
must fail the strict comparison.

These are tests of the two decisions at their boundaries. They do not
establish the cost of a full fragment, validate every possible pair
of floating-point inputs or authorize replacing general division.
