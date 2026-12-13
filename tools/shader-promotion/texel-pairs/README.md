# Metal 4.1 paired texture reads

Run `bash tools/shader-promotion/texel-pairs/run.sh /new/directory` on
macOS with a Metal 4.1 device and the macOS, iOS and Simulator Metal
toolchains installed. The script compiles all three targets. Only the
macOS kernel runs. Every invocation needs a fresh directory.

[Metal Shading Language §6.13 and Table 6.22](https://developer.apple.com/metal/Metal-Shading-Language-Specification.pdf)
define 2D block reads of two adjacent texels. This probe checks both
orientations and scalar sampler offsets against four explicit integer
reads. The two neighborhoods have their origin at opposite corners.
Every origin is inside the selected mip, including the last row and
column. Negative offsets at zero and positive offsets at the last
texel must clamp **per texel**.

The nine configurations cover single-channel and four-channel float,
signed half values, R11G11B10, normalized and sRGB data, and three views
with reordered channels, missing alpha and swizzle constants. The test
varies the first visible mip and the length of the view. It also checks non-square and
odd dimensions and one-texel mips. The CPU independently predicts
the exact pixels for all four floating-point formats. For normalized
views the reference includes the device's own decoding.

The five other neighbors of a 3×3 stencil clamp negative coordinates
to zero. Positive offsets can go out of bounds. This probe uses
per-axis edge and transparent border modes, then checks each component
against the original integer reads. It covers scalar and paired reads
and checks both ways of addressing the two axial offsets. A negative
control incorrectly clamps the upper diagonal. The verifier must detect the discrepancy
with validation active.

The inclusive coordinate test also starts on the first column or row
beyond a mip. For each axis it moves back one texel, stays put, moves
forward up to the extent or moves forward up to the last valid texel.
The four origins and sixteen combinations include a return from the
border to a valid texel. Clamping the origin before applying the
offset is a separate negative test. The device must disagree with
that version. For floating-point formats, the host also computes the
reference coordinates independently.

The edge control reads the unclamped positive diagonal and verifies
that clamping changes it exactly when it is out of bounds. A compiler
must preserve these out-of-bounds reads, including defaults for absent
channels. Another negative control duplicates the first texel in a
row and must fail on the expected comparison. The normal build runs
with API and shader validation off and on. Both runs must pass every
comparison and agree on counts.

`verified.sha256` covers results, logs, and manifests of source and
compiled inputs. These checks establish addressing and values on this
device. They do not establish eligibility in a guest program, shader
speed, or whole-frame performance.
