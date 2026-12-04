# Native DXIL waves

The native compute importer accepts scalar, checked DXIL wave calls. Use
`native_dxil::translate` or the normal native compiler policy on the original
container. The default producer and the cache format are unchanged.

## Device and control flow

D3D advertises a 32-lane wave. The importer checks exact SM 6.6 and 6.7
`WaveSize` properties, SM 6.8 ranges and preferences, and agreement with
`PSV0` when present. A well-formed range excluding 32 is unsupported. Invalid
metadata is an input error. The preferred width is a hint inside the range.

A standalone compute consumer must call
`native_dxil::ComputeWaveRequirement::from_dxil(original)?.check(width)`
before dispatch. Supply the final pipeline's `threadExecutionWidth`. The
D3D12 path checks new pipelines, archive hits and re-specializations. Missing
container evidence conservatively requires 32. This check needs no converter.

Metal supplies the lane and width. Collectives stay at their SSA instruction,
including inside structured branches and loops. The generic block selector can
split a group across iterations and is rejected. Optimizers must preserve these
calls across mask changes. Entry wrappers append `wave::parameters(ir)` to an
existing parameter list and use the shared checked body.

The implementation supports lane queries, first and indexed reads, votes,
integer and Boolean equality, ballots, bit counts, integer reductions and
exclusive prefixes. A ballot has four words. The checked execution width makes
only the low word meaningful, and the other three are cleared explicitly.
Signed extrema compare signed values. Integer sums and products wrap. Reads of
inactive lanes have no defined DXIL result and use the caller as a safe Metal
source. Unimplemented operations and stages return diagnostics.

## Reproduction

The authored HLSL next to each DXIL fixture records the DXC command. Run the
following from the repository root on a physical Metal 4 Mac. The separately
named reference comparison also needs Metal Shader Converter.

```sh
export CARGO_TARGET_DIR="$PWD/target" CARGO_BUILD_JOBS=4 MTL_DEBUG_LAYER=1
export PORT_SHADER_CACHE="$PWD/target/wave-cache" PORT_SHADER_CACHE_FALLBACK=0
export PORT_PSO_CACHE="$PWD/target/wave-pso"
cargo test -p dxil-metal --lib --target aarch64-apple-darwin -- native_dxil --test-threads=1
cargo test -p dxil-metal --lib --target aarch64-apple-darwin -- native_dxil::tests::gpu::waves --ignored --test-threads=1 --nocapture
```

The 45-thread fixture checks two dispatch groups against a CPU model. It
recovers wave membership before comparing results so that the test does not
require a particular assignment of group indices to waves. It checks sparse
participation, reconvergence, wrapping arithmetic, all four ballot words,
untouched stores and guard words.

See the [DXIL specification](https://github.com/microsoft/DirectXShaderCompiler/blob/main/docs/DXIL.rst),
[wave size ranges](https://microsoft.github.io/hlsl-specs/proposals/0013-wave-size-range/)
and the [Metal Shading Language specification](https://developer.apple.com/metal/Metal-Shading-Language-Specification.pdf).
