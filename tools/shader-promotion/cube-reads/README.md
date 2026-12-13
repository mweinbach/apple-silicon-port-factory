# Cube reads at explicit mip levels

Run `bash tools/shader-promotion/cube-reads/run.sh NEW_OUTPUT_DIRECTORY`
with Xcode and the Metal 4.1 toolchain installed. The script builds for
macOS 27, iOS 27 and the iOS simulator. It runs on the Mac's default
GPU, once with both Metal validators enabled and once without. Use a
fresh directory for every run. The compiler identity, libraries, AIR,
source hashes, device logs and both results stay in that directory.

The three pair-read comparisons fetch two neighboring texels with a single
`block_read<2, 1>` or `block_read<1, 2>` call. These are the cube
dimensions in Table 6.22 of the
[Metal Shading Language Specification](https://developer.apple.com/metal/Metal-Shading-Language-Specification.pdf).
Both pair reads explicitly select nearest mip filtering. All comparisons
use the four binary32 words returned by the device.

Each texel in the 64 × 64 RG11B10Float cube encodes its coordinate,
face and physical mip. The host checks the original cube and three
views with nonzero base levels. Each test includes the last row, last
column and one-texel mip. When the next texel
would cross the end of a row or column the guarded kernel keeps the
last texel on the same face. This models an integer clamp. Seamless
linear cube filtering has different rules.

* `errors` counts positions where either pair differs from the CPU.
  The ordinary scalar read must independently match.
* `swapped` counts the neighbors that would fail if pair order were
  reversed. It excludes the final position on each axis. `wrong_mip` counts the
  positions where forcing level zero would fail.
* `implicit_errors` compares an extra scalar read using only
  clamp-to-edge addressing with the requested level. `implicit_base`
  compares the same read with the base level of the view. These
  diagnose the sampler default independently of the explicitly
  configured sampler.

Run each of the following strict comparisons with its own output
directory. A failed comparison exits with status 3 after both readbacks.
Only a successful comparison writes `verified.sha256`.

* The default `--guarded` mode requires exact guarded pairs.
* `--hardware-clamp` requires exact pairs when allowing the last
  position to request a pair that extends beyond the face.
* `--implicit-mip` also requires that omitting the mip filter from
  the scalar read preserve the requested level.

## Sharing filtered cube cells

Run `bash tools/shader-promotion/cube-reads/run.sh NEW_OUTPUT_DIRECTORY --cells`
on a physical Mac with 32-lane SIMD groups. This separate comparison uses
the compiler's actual cube filter with cell sharing, paired row reads and
optional six-lane sharing at the unit mip. It checks all four result words
against a CPU projection of the signed bilinear footprint. Missing corner
weights split equally across the three incident faces.

Each group includes 32 requests. The inputs exercise sparse participation,
different weights in the same cell, different faces and mips with matching
cell parity, zero fractions, seams, corners and nonzero view bases. Inactive
lanes must echo their requests. A separate copy of the helper halves only
a follower's primary red tap. The host predicts the exact altered result
using lane order and compares every component. The `followers` and `faults`
counts must agree and be nonzero for views that contain a non-unit level.
The unit-only view must report zero for both.

These checks cover physical texture reads and the selected filter cases.
Compiler admission, application output and timing need separate tests.
