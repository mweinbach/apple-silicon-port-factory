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
* D3D11 checks the program stage at creation. For native and mixed policies
  it also rejects known out-of-range registers before returning a shader
  object. Class-linked programs get this check after specialization.
  Input layouts accept a signature-only container, check register packing,
  match consumed semantic names and indices, and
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
  persisted accesses against the original ranges, spaces and resource kinds.
  A dynamic selection must fit in its entirety. A missing typed report,
  direct heap access or disagreement widens tracking. Linked graphics uses
  the precise DXBC slot plan only with checked reports for every installed
  stage. Other native graphics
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

## Recording and submission

D3D11 immediate and replayed deferred commands use the shared draw, indexed
draw, dispatch and indirect encoders. Those encoders call
`CommandList::record_native_bindings` once per participating stage group.
The D3D11 tables are ordinary shader-visible heaps. Each list keeps the
resource backing for its populated slots alive. The
[shared admission checks](NATIVE_DESCRIPTOR_ADMISSION.md) inspect the final
slot bytes and live views at submission. A failed view lookup cannot enter
the reusable table cache as a null binding.

`Queue::try_submit_immediate_list(&mut CommandList) -> Result<u64, String>`
uses `Queue::try_submit` on the ordinary path. With pass timing or lifecycle
tracing, it runs the same validation before consuming the pass log. Rejected
recordings publish no submitted queries or frame flushes.

The D3D11 immediate API has no HRESULT on draw, dispatch or flush. Once a
required pipeline fails to build at use, a native encoder rejects work, or
submission fails, the runtime logs the diagnostic and treats that device
as unusable. This is a runtime choice for a recording the guest cannot retry.
[`GetDeviceRemovedReason`](https://learn.microsoft.com/en-us/windows/win32/api/d3d11/nf-d3d11-id3d11device-getdeviceremovedreason)
reports `DXGI_ERROR_INVALID_CALL` for rejected submission bindings. It reports
`DXGI_ERROR_DRIVER_INTERNAL_ERROR` when the renderer cannot build a required
pipeline or encode the work. Synchronization through
[`Map`](https://learn.microsoft.com/en-us/windows/win32/api/d3d11/nf-d3d11-id3d11devicecontext-map),
`GetData` and
[`Present`](https://learn.microsoft.com/en-us/windows/win32/api/dxgi/nf-dxgi-idxgiswapchain-present)
reports `DXGI_ERROR_DEVICE_REMOVED`. The caller must recreate the device.
A rejected shader creation or validation call can report its own HRESULT
and leaves the device usable.

## Reproduce on Apple Silicon

Use a Metal 4 device, Xcode with the Metal compiler and Zig with Windows headers.
Run the GPU tests serially. From the repository root, run

```sh
export CARGO_BUILD_JOBS=4 CARGO_TARGET_DIR="$PWD/target" MTL_DEBUG_LAYER=1
export PORT_SHADER_CACHE="$CARGO_TARGET_DIR/d3d11-check/shaders"
export PORT_PSO_CACHE="$CARGO_TARGET_DIR/d3d11-check/pso"
export PORT_AOT_DIR="$CARGO_TARGET_DIR/d3d11-check/aot"
export TRANSLATOR_HOME="$CARGO_TARGET_DIR/d3d11-check/drive"
export ZIG_GLOBAL_CACHE_DIR="$CARGO_TARGET_DIR/d3d11-check/zig"
export PORT_SHADER_CACHE_FALLBACK=0 PORT_SHADER_MANIFEST=off PORT_PSO_MANIFEST=off
target=aarch64-apple-darwin
cargo test -p dxil-metal --test dxbc_declarations --target "$target" -- --test-threads=1
cargo test -p d3d12-metal --lib --target "$target" -- reflection::native_tests --test-threads=1
cargo test -p d3d12-metal --test gpu_native_bindings --target "$target" -- --test-threads=1
cargo test -p win32-rt --lib --target "$target" -- d3d11 misc::d3dcompiler_47 --test-threads=1
PORT_SHADER_COMPILER=native PORT_SHADER_BACKEND=inprocess \
  cargo test -p port-loader --test d3d11_e2e --target "$target" -- --test-threads=1 --nocapture
```

For just the headless compute guest, add `d3d11_e2e_sparse_compute --exact`
after the final `--`. The test harness also accepts `PORT_REQUIRE_NATIVE_TESTS=1`
when the compiler is unset or explicitly native. For comparison, repeat the
guest command with `PORT_SHADER_COMPILER=msc` or `prefer-native` and both
converters installed. The optional reference lane can skip when prerequisites
are missing. An explicit native run fails on an unsupported host, missing
tools, unsupported compilation or missing proof. To exercise the helper, run

```sh
cargo build -p dxil-metal --bin dxil-metald --target "$target"
PORT_REQUIRE_NATIVE_TESTS=1 PORT_SHADER_BACKEND=helper \
  PORT_SHADERD="$CARGO_TARGET_DIR/$target/debug/dxil-metald" \
  cargo test -p port-loader --test d3d11_e2e --target "$target" -- --test-threads=1 --nocapture
```

The harness compiles authored x86-64 Windows guests and starts a fresh
`port-runner` process twice per guest. The first pass starts with an empty
private cache. The second inherits policy from its exact namespace with
cache-only playback and no compiler override.
Both native passes and every replay use a macOS sandbox that denies reads of
the converter dylibs and execution of their command line tools. The test
checks that the sandbox is effective. It compares `d3d11_shader` debug
records from real pipeline creation with independently decoded disk entries,
including stage, producer and key. It checks the requested backend on each
pass. Strict runs require `native-dxbc` throughout.
The shader and PSO directories are private to that guest.

* The sparse compute guest reflects the group size, checks creation HRESULTs,
  alternates raw t3 and u1 buffers with different b2 values, and verifies
  direct and indirect dispatch results and untouched guards through staging
  maps. The native lane requires validation and creation to reject both an
  out-of-range b14 shader and a separate program with an invalid instruction.
  After the successful reads it supplies a structured
  t3. The guest and host check the failed submission, readback and query.
* The offscreen and windowed guests verify pixels across draws and resizes,
  including an SM4 vertex stage and SM5 pixel stage with independent b0 values.
  They also check compute readback. The windowed guest needs a desktop session.
* The stress guest checks 4,096 draws per measured frame, mapping with discard,
  sampler reuse, submission counts and the final cyan pixel. In strict mode it
  then submits an indirect draw with an incompatible array texture at t0 and
  requires both the pixel-stage diagnostic and a failed presentation.

To exercise the traced submission path as well, set `PORT_PASS_TIMING=1`
and `PORT_PIPELINE_TRACE=1` for the sparse native guest.

To inspect the installed D3D11 slot plan directly, run the focused runtime
test below. It checks that the pixel shader's b0 is tracked at parameter 2
and that the vertex shader has no descriptor reads. In strict mode it also
checks two failures. An out-of-range pixel register fails at creation and
leaves the device usable. A missing vertex output fails when the draw links
the otherwise valid shaders.

```sh
PORT_SHADER_COMPILER=native PORT_SHADER_BACKEND=inprocess \
  cargo test -p win32-rt --lib --target aarch64-apple-darwin -- \
    d3d11::tests::hot_path_pso_reuse_dynamic_pool_and_frame_stats_on_metal \
    --exact --test-threads=1
```

### Coverage limits and mixed replay

Historically (at revision `191d5029`), the three `d3d11` counter and
hull/domain tessellation tests failed under `PORT_SHADER_COMPILER=native`.
Native DXBC now supports compute, vertex and fragment structured UAV counters
(`dcl_uav_structured_opc`, `imm_atomic_alloc`, `imm_atomic_consume`, excluding
linked GS/HS/DS counters, root descriptors and 256-byte NVAPI-ambiguous strides),
device-scope/returning raw and structured UAV atomics, full compute `sync`
scopes, comparison sampling/gather, fine derivatives, indexable `x#` temp arrays,
and SM 5.0 hull/domain tessellation (plus legacy VS/GS tessellation stages
across both full and compact/multi-patch compact layouts, with non-counter HS/DS
UAVs). All three D3D11 tests now run and pass natively.

With the reference tools installed, use the following commands to reproduce
optional mixed execution cases (for shaders outside the native subset). The first pass can put native compute and reference
counter and tessellation entries in one namespace. The second pass inherits
that exact policy. Passing these three tests proves readback. Use the guest
harness above for per-stage producer verification.

```sh
(
  private=$(mktemp -d "$CARGO_TARGET_DIR/mixed.XXXXXXXX") || exit 1
  export PORT_SHADER_CACHE="$private/shaders" PORT_PSO_CACHE="$private/pso"
  unset PORT_SHADER_FINGERPRINT PORT_SHADER_COMPILER
  check_mixed() {
    cargo test -p win32-rt --lib --target aarch64-apple-darwin -- \
      d3d11::tests::sm5_compute_shader_dispatch_end_to_end_on_metal \
      d3d11::tests::copy_structure_count_and_gpu_uav_counter_on_metal \
      d3d11::tests::sm5_hull_domain_tessellation_draw_and_pipeline_stats_on_metal \
      --test-threads=1
  }
  PORT_SHADER_COMPILER=prefer-native PORT_SHADER_BACKEND=inprocess check_mixed || exit 1
  set -- "$PORT_SHADER_CACHE"/pf2-mixed-*
  [ "$#" -eq 1 ] && [ -d "$1" ] || exit 1
  PORT_SHADER_FINGERPRINT="${1##*/}" PORT_SHADER_BACKEND=cache-only check_mixed
)
```

### Captured inputs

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
shaders, run the optional renderer check using the exports above.
The test installs real PSOs with the captured roots
and options, then checks the declared group size and every tracked binding.
It reports explicit translator declines and fails if it cannot check any
bindings. Captured resource contents are unavailable for dispatch readback.

```sh
(
  private=$(mktemp -d "$CARGO_TARGET_DIR/capture.XXXXXXXX") || exit 1
  export PORT_SHADER_CACHE="$private/shaders" PORT_PSO_CACHE="$private/pso"
  unset PORT_SHADER_FINGERPRINT
  export PORT_SHADER_COMPILER=native
  check_capture() {
    cargo test -p d3d12-metal --lib --target aarch64-apple-darwin -- \
      --ignored captured_native_compute_bindings_reach_the_installed_slot_plan \
      --test-threads=1 --nocapture
  }
  PORT_SHADER_BACKEND=inprocess check_capture || exit 1
  set -- "$PORT_SHADER_CACHE"/pf2-native-*
  [ "$#" -eq 1 ] && [ -d "$1" ] || exit 1
  PORT_SHADER_FINGERPRINT="${1##*/}" PORT_SHADER_BACKEND=cache-only check_capture
)
```

For the corresponding graphics check, use the
[captured graphics archive test](../../crates/d3d12-metal/NATIVE_GRAPHICS.md).
Select every `PsoRecipe::Graphics` whose vertex shader and any present pixel
shader satisfy `Container::is_sm4_bytecode()`. Supply their hexadecimal
recipe keys in `PORT_TEST_GRAPHICS_KEYS` and the manifest directory in
`PORT_TEST_GRAPHICS_MANIFEST`. Run first with native compilation, then with
the resulting exact namespace and cache-only backend as above. The test
links the selected PSOs and checks the predicted keys against a reopened
device archive. It does not replay scene draws.
