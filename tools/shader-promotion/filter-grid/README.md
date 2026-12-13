# Isolating point reads from volume filtering

Run `bash tools/shader-promotion/filter-grid/run.sh NEW_DIRECTORY` on an
Apple Silicon Mac with the Metal 4 toolchains for macOS, iOS and the
simulator. The [32-bit filtering capability](https://developer.apple.com/documentation/metal/mtldevice/supports32bitfloatfiltering)
is required for the paired run. Budget 120 MiB for readbacks and logs.

Each 64³ texture contains 32³ disjoint cells. The source words use the
finite range of the RG11B10 unsigned float format. The second texture
holds the same values expanded exactly to RGBA32Float. Both use the
same sampler, coordinates, kernel, device and comparison code. The
sweep includes a 1 versus 2⁻²⁰ red midpoint, values near 1, packed
subnormals and a deterministic mix of finite exponent fields.

Every texel must agree with an independent decode on both an integer read
and a nearest sample. Reading a different endpoint must recover that
endpoint exactly and must disagree with the original address. The program
records linear samples at texel centers and along one, two and three
axes separately. A coordinate uses an exactly representable multiple
of 1/256 of a texel on each interpolated axis. Each class exercises every
nonzero fraction on each such axis. The sweep covers selected tuples
within the Cartesian product.

For linear interpolation the reference uses integer weights and a 64-bit
sum in units of 2⁻⁴⁴, rounded once to nearest binary32 with ties to even.
The reported maximum distance is the absolute difference of the two
positive float bit patterns interpreted as unsigned integers. A nonzero
difference rules out that sample as a bit-exact implementation of this
reference. A zero count only covers the inputs tested. The script requires
byte-identical results with Metal validation off and on. It records all
linear discrepancies even when point transport succeeds.

This experiment measures precision. It does not change game resource
formats, time a pipeline, certify a D3D tolerance or validate cube seams.

## Can a linear sample replace one of the reads?

The extra `witness.raw` grid keeps the same pipeline and sample state.
For each axis, try all 255 nonzero 8-bit fractions with eight choices
of the other two coordinates. Put 1 on the heavier side and 2⁻¹⁴ on the
lighter side. With k = min(f, 256 − f), the exact result is
1 − k/256 + k/2²². It is exactly representable in binary32 and lies
strictly between adjacent binary16 numbers. `line-wrong` counts only
the 255 single-axis cases. `wrong-rgb` counts samples with a wrong
component and `binary16-rgb` counts samples where all three results
are representable in binary16. These observations alone cannot identify
which arithmetic the sampler uses.

Then vary one of the eight texels while keeping the other seven at 1.
For the selected texel's weight w choose a packed power of two s such
that 2⁻²⁰ ≤ w s < 2⁻¹⁹. Use 0, s and 2s. The integer oracle must produce
three distinct binary32 results. `indistinguishable-rgb` counts triples
in which two hardware samples agree in every component. In such a pair
the sample and the other seven texels do not determine the exact result.
The 255 triples per texel are selected weight tuples. The probe counts
a triple once, even though eight invocations read all eight endpoints.
It checks point transport for each and records the raw words in both
validation modes. Hardware differences are reported even if there are
none on another device.
