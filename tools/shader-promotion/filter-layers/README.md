# Exact plane filtering on expanded texture data

Run this test from the repository root on a Mac with a Metal device
supporting 32-bit floating-point filtering, shader validation and the
macOS 27 and iOS 26 SDKs with the Metal toolchain installed.

```sh
bash tools/shader-promotion/filter-layers/run.sh out/filter-layers-01
```

Choose a new output directory under an existing parent. The script
compiles for macOS, iOS and the simulator, then executes on the Mac in
two modes, ordinary and validated. It retains the source, tool versions,
libraries, raw per-query results and hashes. A second run needs a fresh
directory. The six raw result files occupy 72 MiB.

## What the probe checks

The [packed endpoint test](../filter-grid/README.md) shows why a
hardware-filtered packed result can lose information. Here we generate
finite R11G11B10 values, decode them into exact binary32 RGB, then
test two ways to sample the **expanded RGBA32Float** data. One uses
2D array slices. The other addresses the centers of 3D texture slices.
Both use normalized linear filtering at level zero with clamp-to-edge.
The cases include non-power-of-two dimensions, zero weights, clamped
edges, zeros, subnormals, wide exponent spreads and poisoned texels.

Each query has three 8-bit fractional numerators. The independent CPU
reference works in integer multiples of 2⁻²⁰, accumulates the entire
trilinear numerator, then rounds once to nearest even. It checks
individual XY results too, so cancellation in Z cannot hide an error.

1. For each component of a four-texel cell, OR together the unsigned
   integer values. The distance from the lowest to highest set bit,
   inclusive, is its significant width. All zero has width zero.
2. The XY weights add to 2¹⁶. If their products have at least `q`
   common trailing zeros, the exact sum needs at most
   `width + 16 - q` significant bits. A sufficient lower bound for
   `q` is the sum of the trailing-zero counts of `x | 256` and
   `y | 256`. Require at most 24 bits.
3. Each texel's alpha stores the largest requirement
   `max(width - 8, 0)` for any incident cell or component. A poisoned
   cell requires 31. Every contributing alpha bounds the current
   requirement from above. Their weighted average can reject extra
   cases. A plane is eligible only if its sampled alpha is below
   `q + 1`. Compare both returned alpha words and both decisions
   against integer arithmetic.
4. For the final FMA, require an exact difference between the two
   nonnegative plane values in every channel. The GPU checks
   `hi - (hi - lo) == lo` using strict arithmetic. If `lo >= hi/2`,
   the inner subtraction is exact. Otherwise the rounded difference
   lies between `hi/2` and `hi`, so the outer subtraction is exact.
   The CPU independently checks the significant width of the integer
   difference. A dedicated case with endpoints 32 and 2⁻²⁰ and weight
   255/256 must fail this guard and expose a wrong unguarded color.

The test fails on any bad approved plane, mismatched certificate or
decision, admitted poison, or incorrect admitted color. It also checks
that four deliberate corruptions of readback copies are detected. The
two modes must produce identical raw readbacks. A rejected sample would
need the exact fallback in a renderer. The probe measures rejection and
keeps the unguarded output for diagnosis.

## Physical result

On an M3 Ultra, each route ran the same 393,216 queries in each mode.
All 178,757 admitted colors per route matched. The two routes gave the
same totals. The last two columns count incorrect RGB results if only
the indicated guard were removed.

| Extent | Queries | Admitted | Admitted errors | Without alpha | Without exact difference |
| --- | ---: | ---: | ---: | ---: | ---: |
| 64 × 64 × 80 | 131,072 | 57,916 | 0 | 4,882 | 526 |
| 63 × 61 × 79 | 131,072 | 57,881 | 0 | 4,906 | 598 |
| 512 × 512 × 3 | 131,072 | 62,960 | 0 | 5,423 | 10 |

The integer bounds establish representability. Actual filtering precision,
coordinate handling and rounding still need device tests. The probe
uses authored data and makes no runtime or shader selection changes.
It does not measure preparation cost, dispatch speed or frame time.
