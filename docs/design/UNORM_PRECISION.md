# Diagnosing RGB10A2 compute differences

A one-code difference still fails exact replay. The `unorm_precision` example
locates the affected channels and tests whether the floats presented to a
Metal texture write account for every packed word. It uses the live recorder,
strict native compiler and ordinary replay comparison. It adds no runtime
policy, cache key, tolerance or promotion path.

## Run on a Metal 4 Mac

Use trusted local snapshots. They contain executable Metal libraries and can
contain private resource contents. Start with a fresh directory. Recording
and the optional linear control need Metal Shader Converter (MSC) on a cold
cache. Compiling a new native candidate needs the Xcode Metal tools.

```sh
export CARGO_TARGET_DIR="$PWD/target" CARGO_BUILD_JOBS=2 MTL_DEBUG_LAYER=1
mkdir -p "$CARGO_TARGET_DIR/local"
lab=$(mktemp -d "$CARGO_TARGET_DIR/local/unorm.XXXXXXXX")
export PORT_SHADER_CACHE="$lab/shaders" PORT_PSO_CACHE="$lab/pso"
export PORT_SHADER_CACHE_FALLBACK=0 PORT_SHADER_MANIFEST=0 PORT_PSO_MANIFEST=0
export PORT_SHADER_COMPILER=msc
mac=aarch64-apple-darwin
cargo build --target "$mac" -p d3d12-replay --bin d3d12-replay --example unorm_precision
bin="$CARGO_TARGET_DIR/$mac/debug"
"$bin/examples/unorm_precision" --record-fixture "$lab/example.pfd"
capture="$lab/example.pfd"  # Or use an existing original capture.
"$bin/d3d12-replay" --dispatch "$capture" --inspect
"$bin/d3d12-replay" --dispatch "$capture" --linear-msc
"$bin/d3d12-replay" --dispatch "$capture" --native
"$bin/examples/unorm_precision" "$capture" --linear-msc
```

Run the last two commands independently if the shell stops on errors. Both
exit nonzero on a native mismatch, including the authored example on the
tested host. The diagnostic also fails on unsupported or inconclusive probes.
Omit `--linear-msc` on the example to skip the optional control.
`PORT_SHADER_BACKEND=cache-only` still requires the corresponding entries
to be present. The recorded kernel comes directly from the snapshot.

## What the measurement establishes

1. Replay the original library and require byte equality over all captured
   resources. If requested, compile the original DXIL with linear MSC bindings
   and require the same equality. Compile the strict native candidate, run its
   full binding checks on the original views, and keep the ordinary packed
   comparison as the result.
2. For a second, **Metal-only** measurement, keep each binary, entry point,
   group geometry and constant inputs. In memory, widen the single output to
   RGBA32Float, remove its D3D view provenance and placement, and initialize
   all lanes to NaN. Use the raw Metal kernel interface for this experiment.
   A UNorm D3D declaration cannot authorize that float view. The widened
   snapshot is never saved or compared as a D3D candidate.
3. Require finite results, unchanged inputs and an exact reconstruction of
   **every** original packed word from its own library's floats. Clamp, scale
   by 1023 or 3 in binary64, then round to nearest. A binary32 input times
   either scale fits exactly in binary64. The only representable exact tie is
   0.5 and its upper code is even for both scales. Scaling in binary32 first
   can manufacture a tie. This models the observed device store. A failed
   reconstruction makes the probe inconclusive.
4. Count bit differences and code differences separately. Print the first
   32 code differences with coordinates, float bits, distance in adjacent
   binary32 values and scaled values. Exact replay counts differing **bytes**.
   A single channel can straddle a byte boundary.

Use this on deterministic full writes with one writer per texel. The probe
accepts constant inputs and one write-only, single-mip, single-image
RGB10A2Unorm 2D or 3D UAV, with no native specialization. It rejects extra
bindings, reads from the output, missing writes and inconsistent repacking.
It cannot prove race freedom or observe intermediate instructions in the
original dispatch. A format change can affect device compilation. Repacking
is a consistency check, and a matching pack alone cannot identify a unique
pre-store float.

## Authored regression

[The HLSL and its DXC command](../../crates/dxil-metal/tests/fixtures/unorm_precision.hlsl)
produce the adjacent checked-in DXIL. The fixture signs a copy for MSC and
records four texels through a real command list. Red uses a precise product
and sum. Green uses non-precise `mad`. For inputs `1 + 2^-13`, `1 - 2^-13`
and `-1`, separate binary32 operations give zero and fusion gives `-2^-26`.
Scaling by 1024 and adding `0.5 + 2^-17` puts the two results on opposite
sides of the 511/512 boundary. Blue exercises a branch, log/exp, dot and a
value just below a cut that binary32 scaling rounds to 1.5. Alpha is an
exact tie.

The device test checks complete expected images. The current native path
must produce the split image. MSC can produce either image for this
non-precise operation. The test requires the diagnostic to return the
original comparison in full, reject a bad reference and match a separate
live recording with both factors exactly 1. On the M3 Ultra, red was 512 on
both paths for the first recording. Green was 511 on MSC and 512 on native.
All four green codes differed, changing eight bytes.

```sh
cargo test --target "$mac" -p dxil-metal --no-default-features --test native_dxil_precision -- --test-threads=1
cargo test --target "$mac" -p d3d12-replay --example unorm_precision -- --test-threads=1
cargo test --target "$mac" -p d3d12-replay --example unorm_precision -- --ignored --test-threads=1 --nocapture
```

The arithmetic and packing tests also run with just a Rust compiler on
other hosts, without an Apple SDK.

```sh
lab=$(mktemp -d)
rustc --edition=2021 --test crates/d3d12-replay/examples/unorm_precision/quantize.rs -o "$lab/quantize"
"$lab/quantize"
```

## Observations from a private 32³ compute dispatch

On an Apple M3 Ultra with macOS 27.3, Metal compiler 32023.925, MSC 4.0.1
and Metal validation enabled, both the recorded and linear MSC paths matched
the captured bytes. Their widened images also matched bit for bit. Native
differed in **five bytes**. Each was a one-code increase across a half-step
(one red, two green, two blue). The corresponding positive floats differed
by 2 to 24 adjacent binary32 values. Across the volume 48,989 components
differed in float bits, including many hidden by packing. Alpha agreed
throughout. The original constant allocation stayed unchanged.

The following controls were run separately on that private input. The
example reproduces the exact and widened comparisons. It contains no
capture, source-specific evaluator or derived shader.

* **No sampler participates.** The original compute DXIL reads constants,
  computes per-channel exponentials, matrix transforms, piecewise indexed
  curves and a display transfer, then writes all four lanes at the dispatch
  ID. It has no SRV, texture load or previous-output dependency. All five
  affected channels took the nonlinear transfer in the source trace.
* **The compilers evaluate the arithmetic differently.** The DXIL marks
  556 scalar operations and comparisons
  `fast`, permitting refactoring under the
  [DXIL precision rules](https://github.com/microsoft/DirectXShaderCompiler/blob/main/docs/DXIL.rst#precise-qualifier).
  There was no `dx.precise` call metadata. Six unflagged scalar operations
  were in a disabled branch. Both MSC AIR libraries contain 106 fused
  multiply-add intrinsics, 16 dot intrinsics and fast arithmetic. Native
  keeps separate products and sums, expands dot and uses precise scalar
  functions with contraction disabled. All end in a float4 texture write.
  Disabling the optional native passes reproduced every native float and
  packed word. Only eight constant-read narrowings had fired.
* **An independent evaluator reproduced native output.** A CPU model built
  from DXC disassembly followed branches and phi inputs with checked table
  indices. Host math alone differed from the reference in nine codes.
  We measured isolated Metal atan, exp2, log2 and sqrt calls, indexed only
  by function and input bits. With those scalar results the model reproduced
  all 131,072 native floats bit for bit. All traced scalars were finite in
  the five affected invocations. Eleven other invocations reached log2 of
  zero and returned to a finite value through exp2. A separate Metal store
  kernel reproduced both full packed images and matched the CPU packing
  model for the nearest float and its neighbors at every channel cut.
* **Isolated exp2 and log2 agreed across modes.** The Metal precise and
  fast versions returned identical bits on the traced inputs. Compared
  with binary64 on finite results, exp2 relative error stayed below 1.04e-7.
  For log2 the
  maximum absolute error on [0.5, 2] was below 7.03e-8 and relative error
  elsewhere stayed below 1.24e-7. These spot checks fall within the
  [Direct3D exp and log instruction bounds](https://microsoft.github.io/DirectX-Specs/d3d/archive/D3D11_3_FunctionalSpec.htm).
  They give no basis for attributing the five codes to either function alone.
* **Fusion alone did not recover parity.** The CPU models made the same
  1,236,460 conditional branch decisions. Fusing only DXIL FMad moved one
  discrepancy elsewhere and still missed five codes. Combining that
  change with a left-accumulated fused dot and fast scalar intrinsics
  missed seven. Fusing only the last affine expression left all five
  disputed native codes unchanged.

The evidence supports a legal arithmetic difference before quantization.
These controls do not identify a unique first divergent device instruction
or establish Windows or cross-device results. There is no evidence here for
changing the compiler's precision policy. **The capture remains a hard
parity failure.**
