# Exact packed sum conversion on Metal

Run `bash tools/shader-promotion/packed-accumulator/run.sh /new/directory`
from the repository root with Xcode, the Metal toolchain, and a local
Metal device. The directory must be new. The script builds for macOS,
iOS and the iOS Simulator. Only macOS executes the kernel.

The kernel includes both forms of the compiler's `texture/rgb.metal`.
It supplies the two words of a nonnegative sum below 2^60 and the
largest active input bits. This isolates the last conversion after
exact accumulation for a packed plane or cube, a volume, and an
equal three-face corner. It does not check texture addressing, driver
filtering precision, or the generation of weights.

The host rounds the exact rational using integer quotient and
remainder. Inputs include zero, carries between words and into the
exponent, neighbors of halfway cases, deterministic random sums and
the special-value policy for infinity and NaN. Six results per lane
must match the expected binary32 bits. Two extra results per lane
discard bits below the leading 32 before converting. They must match
the independent prediction for that altered input and exhibit errors
against the full sums for both the plane and the corner.

The script checks requested validation modes, compares the two
readbacks, and hashes the sources, libraries and logs. A successful
run establishes device agreement for these cases only. It gives no
timing evidence or permission to enable the optimization by default.
