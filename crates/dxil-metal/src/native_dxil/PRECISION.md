# Scalar precision in native DXIL compute

The compute importer checks the entry properties, any SFI0 record and the
types used by the body. The two metadata records assign different bit
positions to the same requirement. See the [DXIL shader flags](https://github.com/microsoft/DirectXShaderCompiler/blob/main/docs/DXIL.rst)
and [DXC feature mapping](https://github.com/microsoft/DirectXShaderCompiler/blob/main/lib/DXIL/DxilShaderFlags.cpp).
Every operation needs verifier support before optional optimization. This
path changes neither the default compiler policy nor device feature reports.

## Binary64

The supported operations are scalar constants, selects, phis, multiply,
conversion in both directions with binary32, and the DXIL make and split
intrinsics. Other double arithmetic, double storage and 11.1 extended
double operations remain outside this subset.

[The Metal helpers](binary64.metal) keep each value in a 64-bit integer.
Multiplication normalizes each nonzero finite operand, multiplies the two
significands and rounds the product to binary64. The high word plus a bit
recording whether the low word was nonzero suffice for rounding. Narrowing
then rounds that result again. Converting either operand to float first
can change observable bits. Both steps round to nearest with ties to even
and preserve subnormals. Explicit classes cover signed zero, infinities
and NaNs. See the [Direct3D floating point and conversion rules, sections
3.1.4 and 22.17](https://microsoft.github.io/DirectX-Specs/d3d/archive/D3D11_3_FunctionalSpec.htm).

## Compute multiply-add experiments

The normal path preserves a multiply followed by a separate addition.
Two independent Cargo features select opt-in experiments and enter the
native producer fingerprint. Rebuild the library cache and PSOs for each
configuration.

- `experimental-fused-mad` emits MSL `fma` for verified scalar binary32
  [DXIL FMad](https://github.com/microsoft/DirectXShaderCompiler/blob/main/docs/DXIL.rst#fmad)
  calls (opcode 46) when the function permits contraction.
- `experimental-fused-products` contracts a fast multiply into its sole
  fast addition or subtraction in the same block. Multi-use products and
  dependencies crossing a branch keep their intermediate values.

[Import](refactor.rs) checks the module restrictions and instruction
metadata before enabling either transformation. A
[precise attachment](https://github.com/microsoft/DirectXShaderCompiler/blob/main/docs/DXIL.rst#precise-qualifier),
an unknown attachment, or a malformed or ambiguous mapping vetoes the
entire function. Recognized branch hints and canonical scalar float TBAA
tags on ordinary loads can coexist. The compiler does not use the alias
tag to move the load or assume a memory range is independent.

The [table fixture](fixtures/mad_table.hlsl) has two FMad calls, an
ordinary product and sum, and an indexed constant load. Its `-Gis`
companion checks the precision veto. With inputs `1 + 2^-23`,
`1 - 2^-23` and `-1`, two roundings give zero while one fused rounding
gives `-2^-46`. The [GPU test](tests/gpu/fused.rs) checks all four pass
combinations on both binaries. A different final rounding can cross a
quantization boundary, so these experiments still require independent
output and performance qualification.

```sh
cargo test --target aarch64-apple-darwin -p dxil-metal --lib \
  -- mad_table_residuals_and_precise_veto --ignored --test-threads=1
```

## Legacy minimum precision

[Direct3D permits full float precision for minimum-precision values](https://learn.microsoft.com/en-us/windows/win32/direct3dhlsl/using-hlsl-minimum-precision).
The compute path makes that choice consistently for scalar half values,
including conversions to and from float, add, subtract, multiply, compare,
select and phi. Binary16 literals already have fixed bits. The importer
expands them exactly, including in immutable arrays. A different conforming
implementation can produce different low bits.

[DXC defines separate legacy and native data layouts](https://github.com/microsoft/DirectXShaderCompiler/blob/main/lib/DXIL/DxilModule.cpp).
Only the legacy layout gives these scalars four-byte allocation strides.
Private, immutable and group-shared storage use one word per element.
The layout check disallows mixing expanded and ordinary words in a single
allocation or reinterpreting one through a pointer to the other. Lifetime
markers may still take byte pointers. The original initialization, bounds,
threadgroup memory limit and synchronization checks all apply. This path
does not implement native 16-bit operations or direct half resource access.

## Reproduction

Run these tests serially on a physical Metal 4 Mac with the macOS and iOS
Metal tools installed. Commands at the top of the authored HLSL fixtures
rebuild their DXIL. The readbacks use both native translation modes and a
production offline library. A fresh process reopens that library with
converter search paths absent, host fallback disabled and no tools on PATH.
It checks the stored binding contract directly against the authored root
layout and dispatches without translating again. A deliberate cache miss
must fail.
The iOS check builds libraries only.

```sh
export CARGO_BUILD_JOBS=2 CARGO_TARGET_DIR="$PWD/target"
export MTL_DEBUG_LAYER=1 MTL_SHADER_VALIDATION=1 PORT_SHADER_CACHE_FALLBACK=0
export PORT_SHADER_BACKEND=inprocess PORT_SHADER_COMPILER=native
cargo test --locked -p dxil-metal --lib --target aarch64-apple-darwin -- \
  native_dxil::tests::precision native_dxil::tests::gpu::precision \
  --include-ignored --test-threads=1 --nocapture
```

The [binary64 fixture](fixtures/binary64.hlsl) covers dynamic word pairs
and a product of two runtime selects. The CPU checks 32,768 lanes including
midpoints, gradual underflow, overflow and deterministic random inputs.
It compares NaNs by class and all other outputs and guards bitwise.

The [minimum-precision fixture](fixtures/min_float.hlsl) exchanges values
across SIMD groups and uses private arrays and immutable constants. The CPU
checks all words from 320 lanes against the selected full-precision behavior.
The same source compiled with native 16-bit types must be declined. Host
tests also check all 65,536 binary16 encodings, mismatched flags and layouts,
pointer aliases and the threadgroup memory limit.
