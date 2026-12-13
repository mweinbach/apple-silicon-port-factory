# Check binary32 clamp instructions on an Apple GPU

Run this test on the target Mac from a checkout with the offline Metal
compiler. Give it a new output directory. It needs no game data, converter,
or network connection.

```sh
bash tools/shader-promotion/float-bounds/run.sh out/float-bounds-01
```

The script copies the two original DXIL minimum and maximum helpers from
the checkout along with the predicated fractional part and all three
unsigned conversion helpers. It
builds a Metal 4 kernel with fast math and contraction
off. Keep the AIR disassembly, input hashes, separate validation logs and
readbacks together. A source change, unexpected pipeline validation mode,
bad command, invalid readback or differing result fails the run.

## What the test establishes

Each run visits all 2³² binary32 encodings. Every invocation handles
128 consecutive inputs. Each SIMD group returns its first word, count
and checksum, eight raw results for its first input and thirteen vectors of
counters. The CPU verifies these checks, both guard rows and complete
interval coverage. The kernel compares every word, using integer operations
for the reference. On a 32-lane GPU the shared buffer is 262,656 bytes.
Only one command is in flight. Run once with Metal validation disabled
and once with it enabled. The script requires agreement between runs.

* The original clamp must match flushing positive subnormals to zero. The
  test also counts the 8,388,607 differences from retaining them. This is
  an explicit target condition. It may exclude other devices.
* The ordered form and the numeric form must match the original bits.
  The lower-only form is compared on the false edge of the ordered
  greater-than-one test, including unordered inputs.
* The unsigned upper cap must match every result. The inline expression
  `saturate(1 - saturate((x - 0.5) * 2))` must also agree with an
  independent reference. Its interior is exactly 8,388,607 representable
  inputs. Outside that interval the expected result is zero or one.
  NaNs yield one after the subtraction. A standalone clamp result alone
  cannot certify the expression after the compiler combines its operations.
* The [DXIL fractional part](https://github.com/microsoft/DirectXShaderCompiler/blob/main/docs/DXIL.rst#frc)
  of a finite value must lie in [0, 1). Compare its bits against an
  integer reference and check the upper comparison in both operand
  orders. Infinite and NaN inputs must take the unordered path. The
  negative control subtracts the floor directly. On 847,249,409
  negative normal inputs that subtraction rounds to exactly one.
  Check two ways of replacing that endpoint with the greatest binary32
  value below one, using a select or decrementing its encoding. A third
  expression clamps to the integral endpoints ±2²³ before calling
  `fract` and adds `x - x` to propagate nonfinite inputs. The fourth
  expression uses the compiler's predicated helper. Each must satisfy
  the same reference and reproduce every bit of the original guarded
  result, including the sign of zero and the NaN bits on this device.
  These checks assume the kernel's floating-point mode. They do not
  establish performance or justify a change to the compiler defaults.
* The mip test varies the upper bound across zero, positive integer
  levels and the largest supported 2D extent. Its lower operation has
  the variable on the **left**. The unsigned result and the exact bits
  of its fractional part must agree. The numeric value must match the
  integer reference. On the M3 Ultra the original raw value differs on
  16,252,928 inputs. With a nonzero upper bound (31 of 32 choices), the
  comparison can forward either sign of a tiny input or negative zero.
  The two observed consumers remove those differences. Keep the original
  comparison if the raw result can escape.
* A second test feeds two squared lengths through maximum, precise square
  root, multiplication by one half, precise logarithm and the same mip
  bounds. It checks both consumers. The deterministic input pairs
  exercise both one-NaN and two-NaN cases. Each word occurs on the
  first input. The test does not cover all pairs of binary32 words.
* Four constant bounds test both operand orders, both signs and the
  smallest positive and negative normal magnitudes. A normal positive
  floor or negative ceiling excludes a denormal result and a tie
  between opposite zeros. The one-NaN case must return the other input.
* An integer decoder reconstructs the truncated magnitude from the
  exponent and significand. Checked, predicated and capped unsigned
  conversions must agree on every word. The host independently checks
  all four results on the first input of every SIMD group. Omitting
  saturation above the last float below 2³² must produce precisely
  805,306,369 errors, including positive infinity. See the
  [Direct3D conversion rules](https://learn.microsoft.com/en-us/windows/win32/direct3dhlsl/ftou--sm4---asm-).
* The short line takes the upper mip minimum first. A NaN selects the
  last level. Check the floor, exact-level decision and active fraction
  against an integer cap with the M3's float input flush. Each input
  sees upper levels zero and fifteen plus one varying level from one to
  fifteen. Taking the lower maximum first must change the result for
  exactly the 16,777,214 NaNs when the upper level is positive.
* Test the positive-only square root with every input encoding. Compare
  both outputs bit for bit to a root of the independently decoded floor,
  including positive zero. Replacing the floor with an absolute value
  must fail on all negative normals, negative infinity and all NaNs.
* For pairs of rounded arithmetic results, compare the two extrema
  against ordered integer keys, then check the actual bits at comparison,
  saturate and normal-bound consumers. The key ignores only the sign of a
  zero and the payload and sign of a NaN. A separate raw comparison must
  detect differences. Pairing covers opposite zeros, distinct NaNs and
  a permutation of the remaining inputs. It samples pairs and does not
  exhaust the 64-bit product.
* For saturate, a negative control takes the upper minimum first and passes its
  separately observable result into the lower maximum. It must disagree
  for exactly the 16,777,214 NaN encodings. Removing the function boundary
  can change what the Metal compiler folds.

See the [Direct3D floating-point rules](https://learn.microsoft.com/en-us/windows/win32/direct3d11/floating-point-rules)
and the [Metal Shading Language specification](https://developer.apple.com/metal/Metal-Shading-Language-Specification.pdf),
sections 6 and 8, for numeric extrema and denormal handling.

These checks cover the expressions, compiler flags and device used by the
probe. They do not qualify other arithmetic transformations, inlined shader
contexts or a performance policy. Run the DXIL fixtures and compare the
actual linked shaders and frames separately.
