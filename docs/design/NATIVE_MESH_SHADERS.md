# Native DXIL mesh pipelines

`ShaderPipeline::compile_mesh` selects the optional amplification shader, mesh
shader and optional pixel shader together. The renderer calls it from the same
path for live creation, portable prewarm and expected archive keys. The default
MSC route keeps the existing stage keys. Strict native rejects unsupported
operations. Exploratory `prefer-native` can choose MSC for the entire group on
a capability decline. Invalid input, failed builds and incompatible cached
producers remain errors. A selection list uses the base portable recipe key.
An indirect variant shares those libraries.

## What is checked

* The importer reads original DXIL entry properties, types, signatures and
  intrinsics. It checks dimensions, topology, output maxima and byte counts
  against PSV0. Cache lookup checks original stage contracts against persisted
  reflection. The default Metal entry names are `port_object` and `port_mesh`.
  Their `StageInfo` records carry the original threadgroup dimensions and
  unpadded payload length. The mesh record also carries both maxima and the
  D3D topology. The renderer pads the Metal payload allocation.
* The [D3D mesh specification](https://microsoft.github.io/DirectX-Specs/d3d/MeshShader.html)
  links ordinary varyings by semantic and index. Vertex and primitive register
  packing can differ from the pixel signature. Fields use the shared
  `pf_<lowercase-semantic>_<index>` names, matching type and width. The pixel
  stage applies interpolation, including flat integer fields.
* Each scalar output write retains its original row, column, vertex or
  primitive index, invocation and control flow. Separate threadgroup words
  allow different lanes to write one record. After the source returns, all
  lanes synchronize and export the requested records. Triangle and line
  indices come directly from `emitIndices`. A uniform return before
  `SetMeshOutputCounts` exports nothing. As in DXIL, the shader must respect
  its dynamic counts and avoid conflicting writes.
* A single terminal `DispatchMesh` transfers the complete groupshared payload
  after synchronization. The mesh stage reads the same words through
  immutable object data. The importer supports nested struct and array
  layouts composed of 32-bit integers and floats. It checks each LLVM
  overload and pointee size before erasing nominal types. Copying the payload
  cannot read indeterminate unused words because the transfer allocation is
  cleared before source execution.
* The object grid must provably fit 1,024 child groups. The bound considers
  constants, selected integer expressions, control-flow joins and all
  possible stores for a single shared word. An unknown bound declines native
  conversion. Other limits include a 16 KiB payload, 32 KiB of threadgroup
  storage including output staging, and the native compiler's supported
  instructions, types and descriptor contracts. See the
  [Metal language specification](https://developer.apple.com/metal/Metal-Shading-Language-Specification.pdf)
  and [feature tables](https://developer.apple.com/metal/Metal-Feature-Set-Tables.pdf).

## Reproduction

Use an Apple Silicon Mac with Metal 4, the Metal toolchain and separate cache
directories. The original four-quadrant fixture also runs on the default
converter. It checks all pixels for all 16 culling masks, direct and indirect
dispatch, and an empty child grid.

```sh
export CARGO_BUILD_JOBS=2 CARGO_TARGET_DIR="$PWD/target" MTL_DEBUG_LAYER=1
export PORT_REQUIRE_NATIVE_TESTS=1 PORT_SHADER_BACKEND=inprocess
export PORT_SHADER_CACHE="$PWD/target/mesh-shaders" PORT_PSO_CACHE="$PWD/target/mesh-pso"
export PORT_SHADER_CACHE_FALLBACK=0 PORT_SHADER_MANIFEST=0 PORT_PSO_MANIFEST=0
target=aarch64-apple-darwin
cargo test -p dxil-metal --lib --target "$target" -- native_dxil::mesh --test-threads=1
cargo test -p dxil-metal --test mesh_selection --target "$target" -- --test-threads=1
PORT_SHADER_COMPILER=msc cargo test -p d3d12-metal --test gpu_mesh --target "$target" -- --test-threads=1 --nocapture
export PORT_SHADER_COMPILER=native
cargo test -p d3d12-metal --test gpu_mesh --target "$target" -- --test-threads=1
cargo test -p d3d12-metal --test gpu_mesh --target "$target" -- --ignored cache::native_mesh_cache_round_trip --test-threads=1
cargo test -p d3d12-metal --lib --target "$target" -- mesh_icb --test-threads=1
```

The additional grid and line tests use CPU pixel oracles. The reference
converter crashed in its linker on those inputs during development. The grid
test checks two object groups, two child groups each, a 20-byte payload,
split component writes, reordered signatures, flat signed primitive data,
primitive culling and both perspective and screen-linear interpolation.
The line test checks dynamic output rows and a uniform early return. The
unbounded entry is a negative control.

Regenerate the additional unsigned fixtures with DXC from the repository root.
The test signs the containers when a runtime path requires a checksum.

```sh
d=crates/d3d12-metal/tests/fixtures
for item in as:scatter as:unbounded ms:gather ps:shade ms:lines ps:lineColor; do
    stage=${item%:*}
    entry=${item#*:}
    name=$(printf '%s' "$entry" | tr '[:upper:]' '[:lower:]')
    dxc -T "${stage}_6_5" -E "$entry" -Fo "$d/mesh_$name.$stage.dxil" "$d/mesh_grid.hlsl"
done
```

## Original portable recipes

`dxil_metal::preflight_native_mesh(amplification, mesh, pixel)` takes optional
amplification and pixel byte slices and a required mesh byte slice. It checks
original stage linkage without a device. A link can pass while translation of
a stage, fragment state, device compilation or live resource admission fails.

The ignored test below reads the portable recipes and verifies the blob store.
It counts distinct original stage and root signature pairs, checks each full
recipe, and builds admitted native Metal pipelines. It reports capability
declines and fails on malformed inputs or unexpected build failures. Supply
one or more ShaderCache directories in the platform search-path format. Keep
the writable test caches separate from those directories.

```sh
export PORT_TEST_MESH_CACHE="$capture"
PORT_SHADER_COMPILER=native cargo test -p d3d12-metal --lib --target "$target" -- \
  --ignored original_mesh_recipes --test-threads=1 --nocapture
```

The recipes contain no live scene buffers. For a controlled dispatch, set
`PORT_TEST_MESH_PROBES` to a search path of private directories and repeat the
command. Each directory selects one recipe and supplies the following files.

| File | Contents |
| --- | --- |
| `recipe.txt` | Hexadecimal portable recipe key |
| `b0_0.raw`, `t1_0.raw`, `u2_3.raw`, etc. | Original-layout bytes for each accessed register and space |
| `depth.f32` | Independent expected 64 by 64 D32 plane, tightly packed little-endian floats in readback order |

Each probe dispatches one group with depth writes enabled, compare always,
no raster culling and a clear depth of 0.375. It requires a single-sample
depth-only recipe with distinct root CBVs and at most one table of distinct
singleton raw or structured buffer views. Supply in-range data for every
access. The test uses the production command list, descriptor checks, queue
and texture readback. It compares every depth bit. With
`PORT_SHADER_COMPILER=msc`, the same test builds just the selected reference
recipes using the same inputs. It still inspects native translation to locate
the probe buffers. No game assets or probe data are distributed here.
