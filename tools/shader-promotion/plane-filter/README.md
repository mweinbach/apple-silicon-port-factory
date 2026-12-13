# Exact planar interpolation on Apple GPUs

Run `bash tools/shader-promotion/plane-filter/run.sh NEW_DIRECTORY` from a
checkout with the macOS, iPhoneOS and iPhoneSimulator Metal toolchains.
The destination must be new. The test builds both accumulator forms for all
three targets and runs the macOS libraries on the default Metal device with
API and shader validation disabled, then enabled. The second run must
reproduce the first, including the two deliberately incorrect results.

The probe invokes the compiler's planar interpolation helper directly.
Each request supplies four decoded texels and two snapped 8-bit fractions.
An independent C++ reference expands format codes, multiplies finite
components and weights as signed integers in units of 2⁻⁴⁰, and rounds
once to binary32, ties to even. It checks every output bit, including
negative zero, single-tap NaN payloads, and the specified accumulator result
for conflicting infinities. A tap mask and call count detect reads from
zero-weight neighbors. The deterministic inputs cover both signs of
binary16, unsigned 11/10-bit float, shared exponents, and the boundaries of
the guarded FMA path. The eligible count is computed by the host reference.

The two negative controls exceed the respective signed and unsigned bounds
by one exponent step. Bypassing the bound moves the signed example by two
binary32 steps and the unsigned example by one. A missing separation
fails the run. Keep the hashes, validation logs and per-library results
together. This test does not exercise descriptor binding, address modes,
device texture decoding or performance. Those require separate readbacks.
