# Native DXIL vertex and pixel stages

`dxil_metal::native_dxil::translate(&CompileRequest)` accepts original single-entry
DXIL vertex, pixel and compute programs. A graphics result contains the MSL,
source entry, logical resource accesses and `ShaderReflection`. Use
`RootSignature::new_deferred` when inspecting stages. For execution, select
`PORT_SHADER_COMPILER=native` and use the pipeline's root signature and linked
graphics request. Normal backend selection and the reference compiler remain
available. The translator never constructs an MSC root or substitutes bytecode.

## Link and binding contract

* The exported Metal name is `reflection.function_name`. Defaults are
  `port_vertex` and `port_fragment`. Native reflection has empty converter JSON
  and no function constants.
* DXIL signature IDs, row indices and relative columns address the entry
  metadata. The reader expands static arrays, checks register packing against the
  container signatures and preserves the signedness of each field. The linker
  still has to validate the actual VS/PS pair, layout, attachments and state.
  See the [DXC metadata definitions](https://github.com/microsoft/DirectXShaderCompiler/blob/main/include/dxc/DXIL/DxilMetadataHelper.h).
* Only IA fields appear in `StageInfo::Vertex.inputs`. Each name appends the
  decimal semantic index. Attribute `n` uses Metal `attribute(11 + n)` for
  `0 <= n < 20`. Resolve each name case-insensitively against the input layout,
  including its format, offset and step function. Bind the dynamic-stride
  vertex buffer at `6 + input_slot` for slots 0 through 23. Missing inputs fail.
* Vertex and instance IDs subtract the corresponding Metal base in unsigned
  arithmetic. Extended draw intrinsics read the bases themselves. No legacy
  draw uniform is required. Position uses `[[position]]`. User varyings use
  `[[user(pf_<lowercase semantic>_<index>)]]` with matching component type and
  width. The pixel input carries the interpolation mode. Integer varyings are
  flat. See the [D3D functional specification](https://microsoft.github.io/DirectX-Specs/d3d/archive/D3D11_3_FunctionalSpec.htm)
  and [Metal language specification](https://developer.apple.com/metal/Metal-Shading-Language-Specification.pdf).
* `SV_TargetN` uses color attachment N. Fragment reflection counts declared
  targets, sets bits for signed and unsigned integer attachments, and reports
  discard instructions. The emitter checks that each returning path defines
  every declared output component. Some system outputs expressible in MSL
  may still fail renderer preflight.
* Keep the existing descriptor and sampler heap slots 0 and 1 reserved.
  Table addresses, constants and root descriptors come from the same root
  image at buffer 2 in both stages. Visibility and deny bits apply per stage.
  Static sampler indices retain their original order, including invisible
  entries. See [D3D root flags](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/ne-d3d12-d3d12_root_signature_flags).
* Pixel `Sample` and `SampleBias` use the sampler's stored bias, constant
  offsets, and the optional view-relative instruction LOD clamp. DXC may set
  the tiled-resources flag solely for that clamp. Use resident, compatible
  views. Residency status reads stay unsupported. Check the final slots with
  `ResourceAccess::check_descriptor`, including its rejection of a nonzero
  resource-relative clamp. The descriptor alone cannot prove view type,
  aliasing, residency, lifetime or synchronization.

The stages reuse the common verifier and control-flow emitter. Coarse
derivatives broadcast one active lane's derivative across the quad. Fine
derivatives use the Metal derivative directly. Derivatives and implicit-LOD
samples decline a fallback block selector that could change lane convergence.
Unsupported cases include dynamic signature rows, unhandled system semantics,
partial output definitions, unsupported interpolation and unsupported
resource operations. The importer checks the subset it executes and assumes
valid DXIL for the remaining source-language rules.

## Reproduce

Run tests serially in a private target directory.

```sh
export CARGO_TARGET_DIR="$PWD/target" CARGO_BUILD_JOBS=2 MTL_DEBUG_LAYER=1
export PORT_SHADER_CACHE="$PWD/target/test-shaders" PORT_SHADER_CACHE_FALLBACK=0
export PORT_REQUIRE_NATIVE_TESTS=1
cargo test -p dxil-metal --target aarch64-apple-darwin --lib -- native_dxil --test-threads=1
cargo test -p dxil-metal --target aarch64-apple-darwin --test native_dxil_graphics -- --test-threads=1 --nocapture
cargo test -p dxil-metal --target aarch64-apple-darwin --test native_dxil_graphics -- --ignored --exact offline_graphics_targets --test-threads=1 --nocapture
```

The linked test builds two real metallibs, looks up the reflected exports,
links a Metal 4 PSO and compares every pixel of three 8×8 targets with a CPU
calculation. It covers direct and indexed draws with nonzero bases, including
a negative base vertex, two visible meanings of b0, a nonzero descriptor
offset, two static sampler entries, normal and null SRVs, interpolation with
unequal clip w, front face, discard and quad derivatives. A fresh cache-only
child repeats the draws with no command-line tools, two disk hits and zero
shader compiles. These draws passed Metal API validation on an M3 Ultra. The
offline test compiled all five entries against the macOS, iOS and iOS
Simulator 26 targets. Mobile execution remains untested.

To survey an existing portable PSO manifest, point
`PORT_TEST_GRAPHICS_MANIFEST` at its directory containing `records.p2m` and
`blobs/`. The test reads the original stages and roots, counts unique
combinations with default compile options, and fails on malformed inputs.
Set `PORT_TEST_GRAPHICS_LIBRARIES=1` to build every accepted stage with the
native policy. Translation counts alone cannot establish link or draw support.

```sh
PORT_SHADER_COMPILER=native cargo test -p dxil-metal --target aarch64-apple-darwin --test native_dxil_graphics -- --ignored --exact capture::original_graphics --test-threads=1 --nocapture
```

### Regenerate the authored fixtures

Set `DXCOMPILER` to a compatible DXC shared library. The checked-in fixtures
were built with DXC 1.8 without a signing library. The native reader accepts
these unsigned test containers. The commands below use the repository driver.

```sh
mkdir -p target
clang++ -std=c++17 crates/dxil-metal/tools/dxc_compile.cpp -o target/dxc_compile
f=crates/dxil-metal/tests/fixtures/native_graphics
target/dxc_compile "$f.hlsl" "$f.vs.dxil" vs_6_6 VS -Qstrip_reflect
target/dxc_compile "$f.hlsl" "$f.ps.dxil" ps_6_6 PS -Qstrip_reflect
f=${f}_system
target/dxc_compile "$f.hlsl" "$f.vs.dxil" vs_6_8 VS -Qstrip_reflect
target/dxc_compile "$f.hlsl" "$f.ps.dxil" ps_6_6 PS -Qstrip_reflect
target/dxc_compile "$f.hlsl" "$f.empty.dxil" ps_6_6 NoColor -Qstrip_reflect
```
