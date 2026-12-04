# Original DXBC in the Direct3D runtime

D3D11 sends the original shader and its deferred root signature to the shared
D3D12 pipeline. `ShaderPipeline` selects the producer. The same renderer paths
handle cold compilation, helper results and cache-only hits. Use
`PORT_SHADER_COMPILER=native` to require native compilation. The default is
`msc`. An explicit `prefer-native` run may use the reference compiler.

## Where the runtime gets its facts

* `dxil_metal::dxbc::Container::legacy_declarations()` returns
  `Result<LegacyDeclarations, Error>`. It walks the original SHDR or SHEX
  [token declarations](https://github.com/microsoft/DirectXShaderCompiler/blob/main/include/dxc/Support/d3d12TokenizedProgramFormat.hpp)
  for register ranges, spaces, resource kinds and compute group size. Stripped
  shaders do not need RDEF. The reader is a declaration scanner. Translation
  and instruction validation still belong to the selected compiler.
* `Container::declared_resources()` returns `Option<Vec<PsvResource>>` from
  those declarations or the original DXIL
  [PSV binding table](https://github.com/microsoft/DirectXShaderCompiler/blob/main/include/dxc/DxilContainer/DxilPipelineStateValidation.h).
  Only a complete readable table can prove that the set is empty.
  `RootSignatureDesc::covering_dxil` can build a covering root directly from
  either format. An unknown set cannot supply a covering root.
* D3D11 checks the program stage at creation. Input layouts accept a
  signature-only container, match consumed semantic names and indices, and
  exclude the system vertex and instance IDs. Input layouts, stream output,
  guest signature reflection and D3D12 vertex format inference share the
  checked DXBC signature reader. Guest reflection preserves the original
  masks, stream and precision. It cannot recover source names for stripped
  resources. Compute uses the declared thread group and checks native
  compiled dimensions before creating or looking up the PSO.
* The renderer keeps all declared native resources live, even if optimization
  removed an instruction. It ignores MSC-specific JSON and metallib heuristics
  for native access pruning.
  `d3d12_metal::metal::pipeline::declarations_cover_native_bindings` compares
  persisted per-register accesses against the original ranges, spaces and
  resource kinds. A disagreement widens tracking. A missing typed report
  never proves an empty set. Linked graphics uses the precise DXBC slot plan
  only with checked reports for every installed stage. Other native graphics
  keeps conservative ordering. Execution-time view validation is separate.
  D3D11 rejects declared ranges outside its tables. The reference producer
  retains its existing reflection refinements.

## D3D11 layout

Both roots use space zero and 24-byte descriptor entries. A graphics stage has
its own resource and sampler table pointers. The parameter pairs are VS 0/1,
PS 2/3, GS 4/5, HS 6/7 and DS 8/9. Compute has its own root with parameters
0/1. Visibility matters when several stages use the same register.

| Registers | Table | Entries |
| --- | --- | --- |
| b0–b13 | Resources | 0–13 |
| t0–t127 | Resources | 14–141 |
| u0–u7 (pixel and compute only) | Resources | 142–149 |
| s0–s15 | Samplers | 0–15 |

Graphics compilation can require a linked pipeline and an input layout.
Class-linked shaders need the actual instance selection before specialization.
Admission of a shader object alone cannot prove that a later draw will compile.
Declaration coverage for a stage or SM5.1 range does not imply native code
generation support for that program.

## Reproduce on Apple Silicon

Use a Metal 4 device, Xcode with the Metal compiler and Zig with Windows headers.
Run the GPU tests serially. From the repository root, run

```sh
export CARGO_BUILD_JOBS=4 CARGO_TARGET_DIR="$PWD/target" MTL_DEBUG_LAYER=1
export PORT_SHADER_CACHE="$CARGO_TARGET_DIR/d3d11-check/shaders"
export PORT_PSO_CACHE="$CARGO_TARGET_DIR/d3d11-check/pso"
export PORT_AOT_DIR="$CARGO_TARGET_DIR/d3d11-check/aot"
export ZIG_GLOBAL_CACHE_DIR="$CARGO_TARGET_DIR/d3d11-check/zig"
export PORT_SHADER_CACHE_FALLBACK=0 PORT_SHADER_MANIFEST=off PORT_PSO_MANIFEST=off
target=aarch64-apple-darwin
cargo test -p dxil-metal --test dxbc_declarations --target "$target" -- --test-threads=1
cargo test -p d3d12-metal --lib --target "$target" -- reflection::native_tests --test-threads=1
cargo test -p win32-rt --lib --target "$target" -- d3d11 misc::d3dcompiler_47 --test-threads=1
PORT_SHADER_COMPILER=native PORT_SHADER_BACKEND=inprocess \
  cargo test -p port-loader --test d3d11_e2e --target "$target" -- --test-threads=1 --nocapture
```

For just the headless compute guest, add `d3d11_e2e_sparse_compute --exact`
after the final `--`. The test harness also accepts `PORT_REQUIRE_NATIVE_TESTS=1`
when the compiler is unset or explicitly native. To exercise the worker,
build `dxil-metald` from the same checkout, set `PORT_SHADERD` to the binary
and select `PORT_SHADER_BACKEND=helper` for the first pass. For the reference comparison use
`PORT_SHADER_COMPILER=msc` with both converters installed. The optional reference
lane can skip when its prerequisites are missing. The native lane requires its
tools and fails on unsupported compilation or missing proof.

The harness compiles authored x86-64 Windows guests and starts a fresh
`port-runner` process twice per guest. The first pass starts with an empty
private cache. The second inherits policy from its exact namespace with
cache-only playback and no compiler override.
Both native passes and every replay use a macOS sandbox that denies reads of
the converter dylibs and execution of their command line tools. The test
checks that the sandbox is effective. It compares `d3d11_shader` debug
records from real pipeline creation with independently decoded disk entries,
including stage, producer and key. Strict runs require `native-dxbc` throughout.
The shader and PSO directories are private to that guest.

* The sparse compute guest reflects the group size, checks creation HRESULTs,
  alternates raw t3 and u1 buffers with different b2 values, and verifies both
  dispatches and untouched guards through staging maps. The native lane also
  requires validation and creation to reject an otherwise identical b14 shader.
* The offscreen and windowed guests verify pixels across draws and resizes,
  including an SM4 vertex stage and SM5 pixel stage with independent b0 values.
  They also check compute readback. The windowed guest needs a desktop session.
* The stress guest checks 4,096 draws per measured frame, mapping with discard,
  sampler reuse, submission counts and the final cyan pixel.

To inspect the installed D3D11 slot plan directly, run the focused runtime
test below. It checks that the pixel shader's b0 is tracked at parameter 2
and that the vertex shader has no descriptor reads.

```sh
PORT_SHADER_COMPILER=native PORT_SHADER_BACKEND=inprocess \
  cargo test -p win32-rt --lib --target aarch64-apple-darwin -- \
    d3d11::tests::hot_path_pso_reuse_dynamic_pool_and_frame_stats_on_metal \
    --exact --test-threads=1
```

For an optional read-only comparison against a local portable PSO manifest,
set `PORT_TEST_DXBC_MANIFEST` to its directory and run

```sh
PORT_SHADER_COMPILER=msc cargo test -p dxil-metal --test dxbc_declarations \
  --target aarch64-apple-darwin -- --ignored --test-threads=1 --nocapture
```

This comparison deliberately invokes DXILConv as a metadata oracle.
It checks original register ranges and covering roots and counts preserved
DXIL binding lists.

With the same variable pointing at a capture containing bounded legacy compute
shaders, run the optional renderer check in a fresh private cache directory
using the exports above. The test installs real PSOs with the captured roots
and options, then checks the declared group size and every tracked binding.
It reports explicit translator declines and fails if it cannot check any
bindings. Captured resource contents are unavailable for dispatch readback.

```sh
for backend in inprocess cache-only; do
  PORT_SHADER_COMPILER=native PORT_SHADER_BACKEND="$backend" \
    cargo test -p d3d12-metal --lib --target aarch64-apple-darwin -- \
      --ignored captured_native_compute_bindings_reach_the_installed_slot_plan \
      --test-threads=1 --nocapture || exit 1
done
```
