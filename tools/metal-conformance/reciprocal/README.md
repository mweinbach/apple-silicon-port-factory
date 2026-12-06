# Checked scalar reciprocal on Apple GPUs

Run the probe on a physical Mac with the Metal 4.1 compiler and macOS 27.
Give it a fresh output directory outside the source tree.

```sh
tools/metal-conformance/reciprocal/run.sh /tmp/reciprocal-check
```

The control compiles a strict reciprocal and separate multiply. The candidate
includes the compiler's [MSL helper](../../../crates/dxil-metal/src/native_dxil/reciprocal.metal).
Both use the same library flags as native translation. Only the candidate's
positive unit reciprocal requests fast math. The bound comes from §1.6.3
and table 8.2 of the [Metal Shading Language specification](https://developer.apple.com/metal/Metal-Shading-Language-Specification.pdf#page=370).
The two-operation option in [Direct3D §3.1.3](https://microsoft.github.io/DirectX-Specs/d3d/archive/D3D11_3_FunctionalSpec.htm#FloatingPointRules)
requires a reciprocal within one ULP and a multiply within half an ULP.

For each of the 8,388,608 binary32 significands in [1, 2), the CPU reads
the reciprocal and a nontrivial product. Except at the exact endpoint
1, the spacing around the mathematical reciprocal is 2⁻²⁴. Multiplying
by the input converts the error test into an exact binary64 product and
a comparison with the scaled input. The CPU also checks the rounded
product independently. The count of differences from round-to-nearest
is descriptive in the candidate. Any different strict result fails.

The GPU then checks both signs of every normal denominator in the
inclusive interval [2⁻¹²⁶, 2¹²⁶]. Each result must be the corresponding
CPU-checked word with only its exponent and sign adjusted. This covers
2,113,929,217 bit patterns per sign. Another 560 input pairs exercise the
fallback against direct division, including zero, subnormal, infinity
and NaN cases. NaN payload comparisons describe this device and compiler.

A guard overwrite, failed command, validation error or inconsistent
readback fails the probe. A numerical failure exits with status 3.
The output includes logs, input and readback hashes and binary words
for both shader-validation settings. This arithmetic check alone cannot
establish equivalence of a translated game dispatch.
