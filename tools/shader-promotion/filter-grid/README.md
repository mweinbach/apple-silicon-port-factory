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
