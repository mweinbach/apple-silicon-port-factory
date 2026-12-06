# Scalar saturation conformance on Apple GPUs

Run this check on a physical Mac with macOS 27 and the Metal 4.1 compiler.
It creates a new output directory and runs with shader validation off and on.

```sh
tools/metal-conformance/saturate/run.sh /tmp/saturate-check
```

The probe returns all 2³² binary32 input words in chunks, including both
zeros, subnormals, infinities and every NaN payload. Each readback includes
the input, the comparison-based clamp using the compiler's current
`pf_min` and `pf_max`, Metal's precise saturation and a second clamp of
the precise result. The host checks guard words and verifies each input
index before comparing the outputs. It also verifies that clearing the
sign bit of the candidate leaves every word unchanged.

The independent integer reference maps negative words and NaNs to positive
zero and clamps positive values above one. This follows the
[Direct3D saturation rules](https://learn.microsoft.com/en-us/windows/win32/direct3dhlsl/saturate).
The probe reports two CPU counts. The first preserves positive subnormals.
The second expects them to flush to zero, as observed on the Apple M3 Ultra
with these Metal compilation flags. A device that preserves subnormals
will fail the latter check and needs its own qualification.

The candidate must match the control exactly, including the sign of zero.
The repeated clamp must also match. The probe exits with status 3 on a
numerical failure and fails on any command or guard error. The result logs
and input hashes remain in the output directory. The raw 64 MiB readback
buffer is reused for each chunk.

[MSL §6.3](https://developer.apple.com/metal/Metal-Shading-Language-Specification.pdf#page=201)
distinguishes precise and fast saturation for NaN inputs. The fast variant
has undefined NaN behavior and is excluded. The separate DXIL fixture
tests in `native_dxil::tests::gpu::identities` exercise translation and
the reference converter.
