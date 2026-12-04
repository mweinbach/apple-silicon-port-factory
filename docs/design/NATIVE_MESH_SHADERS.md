# Native DXIL mesh pipelines

`ShaderPipeline::compile_mesh` selects the optional amplification shader, mesh
shader and optional pixel shader together. The renderer calls it from the same
path for live creation, portable prewarm and expected archive keys. The default
MSC route keeps the existing stage keys. Strict native rejects unsupported
operations. Exploratory `prefer-native` can choose MSC for the entire group on
a capability decline. Invalid input, failed builds and incompatible cached
producers remain errors. A selection list uses the base portable recipe key.
An indirect variant shares those libraries.

The public group call takes the recipe key, optional amplification request,
mesh request, optional pixel request and a closure returning `Result<(), Error>`.
It returns `MeshStages` with `amplification`, `mesh` and `pixel` library
handles. The renderer uses that closure to check fragment state. A cached
native group still has to pass the check. The indirect PSO has a separate
archive key. Prewarming it honors the original immutable-buffer setting.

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
* A single terminal `DispatchMesh` takes its child grid from the first
  invocation. After synchronization the object stage copies the whole
  groupshared payload cooperatively. For a private allocation the first
  invocation supplies every word. The mesh stage reads the words through
  immutable object data. The importer checks LLVM overloads and pointee
  sizes for nested structs and arrays of 32-bit integers and floats. The
  two stages may name and group those words differently. Clearing the
  transfer allocation before execution makes unused words safe to copy.
* The object grid must provably fit 1,024 child groups. The bound considers
  constants, selected integer expressions, control-flow joins and all
  possible stores for a single shared word. An unknown bound declines native
  conversion. Other limits include a 16 KiB payload, 32 KiB of threadgroup
  storage including output staging, and the native compiler's supported
  instructions, types and descriptor contracts. See the
  [Metal language specification](https://developer.apple.com/metal/Metal-Shading-Language-Specification.pdf)
  and [feature tables](https://developer.apple.com/metal/Metal-Feature-Set-Tables.pdf).
* Both group stages use the common wave and quad lowering, including local ID
  remapping. Every native PSO acquisition checks the actual object and mesh
  execution widths independently against the original shaders. This includes
  archive hits, indirect pipelines and buffer specializations.
* Heaps occupy Metal buffers 0 and 1. The root image occupies buffer 2.
  Command lists record the binding requirements of every participating
  stage. Submission checks the live descriptors, resources and indirect
  argument, count and predicate extents. A rejected submission can be
  retried after repairing a descriptor. An already submitted recording
  cannot be committed again. A linked pipeline alone proves nothing about
  which concrete descriptors are safe to submit.

## Shared DXIL operations

The scalar importer, verifier, optimizer and Metal emitter also handle
unsigned 64-bit arithmetic in other supported stages. They check the
`Int64Ops` declaration and corresponding feature bit when SFI0 exists.
Supported operations include zero extension, truncation, integer
comparisons, add, subtract, multiply, unsigned division and remainder,
logical shifts, bitwise operations, select and phi. Constant folding keeps
all 64 bits and skips flagged arithmetic, zero divisors and oversized
shifts. This support alone does not enable signed division, wide memory
operations or 64-bit atomics.

DXC can leave a phi input undefined on the path that skips a record. The
verifier can follow that edge through an acyclic suffix, using only proven
zero and nonzero facts. For example, if a skipped record makes the vertex
count zero, no lane can pass an unsigned index-below-count test. A reachable
use of the undefined input or a live back edge prevents this proof.

## Reproduction

Use an Apple Silicon Mac with Metal 4, the Metal toolchain and separate cache
directories. The reference and mixed-policy tests need MSC. The original
four-quadrant fixture also runs on the default
converter. It checks all pixels for all 16 culling masks, direct and indirect
dispatch, and an empty child grid.

```sh
export CARGO_BUILD_JOBS=2 CARGO_TARGET_DIR="$PWD/target" MTL_DEBUG_LAYER=1
export PORT_REQUIRE_NATIVE_TESTS=1 PORT_SHADER_BACKEND=inprocess
export PORT_SHADER_CACHE="$PWD/target/mesh-shaders" PORT_PSO_CACHE="$PWD/target/mesh-pso"
export PORT_SHADER_CACHE_FALLBACK=0 PORT_SHADER_MANIFEST=0 PORT_PSO_MANIFEST=0
target=aarch64-apple-darwin
cargo test -p dxil-metal --lib --target "$target" -- native_dxil:: --test-threads=1
cargo test -p dxil-metal --lib --target "$target" -- --ignored unsigned64 --test-threads=1
cargo test -p dxil-metal --test mesh_selection --target "$target" -- --test-threads=1
PORT_SHADER_COMPILER=msc cargo test -p d3d12-metal --test gpu_mesh --target "$target" -- --test-threads=1 --nocapture
PORT_SHADER_COMPILER=msc cargo test -p d3d12-metal --lib --target "$target" -- mesh_icb --test-threads=1
export PORT_SHADER_COMPILER=native
cargo test -p d3d12-metal --test gpu_mesh --target "$target" -- --test-threads=1
cargo test -p d3d12-metal --test gpu_mesh --target "$target" -- --ignored cache::native_mesh_cache_round_trip --test-threads=1
cargo test -p d3d12-metal --lib --target "$target" -- mesh_icb --test-threads=1
cargo test -p d3d12-metal --test gpu_mesh --target "$target" -- --ignored cache::ios_mesh_cache_round_trip --test-threads=1
```

For the out-of-process route, build the client and helper from the same
compiler sources. The handshake checks the build fingerprint.

```sh
cargo build -p dxil-metal --bin dxil-metald --target "$target"
for producer in native prefer-native; do
    PORT_SHADER_COMPILER="$producer" PORT_SHADER_BACKEND=helper \
        PORT_SHADERD="$CARGO_TARGET_DIR/$target/debug/dxil-metald" \
        PORT_SHADER_CACHE="$CARGO_TARGET_DIR/helper-$producer" \
        cargo test -p d3d12-metal --test gpu_mesh --target "$target" -- --test-threads=1
done
cargo check -p dxil-metal --no-default-features --lib --target "$target"
cargo check -p d3d12-metal --lib --target aarch64-apple-ios
cargo check -p dxil-metal -p d3d12-metal --all-targets --target "$target"
```

The additional grid and line tests use CPU pixel oracles. The reference
converter crashed in its linker on those inputs during development. The grid
test checks two object groups, two child groups each, a 20-byte payload,
split component writes, reordered signatures, flat signed primitive data,
primitive culling and both perspective and screen-linear interpolation.
The line test checks dynamic output rows and a uniform early return. The
unbounded entry is a negative control. Other fixtures exercise private
payloads, high-bit primitive IDs, layer and viewport routing, spatial quads
and guarded outputs. The heap test changes each stage's descriptor after
recording, checks rejection, restores it and verifies the resulting pixels.
The cache test starts fresh processes with empty PSO directories and checks
both native policies with build tools removed from the reader's search path.
The iOS test cross-compiles the same groups and reopens them in a cache-only
process on the build host. The separate 64-bit test checks 256 invocations and untouched guard words
against a Rust oracle, with optimization enabled and disabled and with MSC.

Regenerate the additional unsigned fixtures with DXC from the repository root.
The grid file was compiled with DXC 1.8. The remaining commands used a 1.11
build. Different versions can change the bytecode. The test signs the
containers when a runtime path requires a checksum.

```sh
d=crates/d3d12-metal/tests/fixtures
fixture() {
    # Source stem, profile, HLSL entry, optional output stem
    dxc -T "$2" -E "$3" -Fo "$d/mesh_${4:-$1}.${2%%_*}.dxil" "$d/mesh_$1.hlsl"
}
fixture grid as_6_5 scatter scatter
fixture grid as_6_5 unbounded unbounded
fixture grid ms_6_5 gather gather
fixture grid ps_6_5 shade shade
fixture grid ms_6_5 lines lines
fixture grid ps_6_5 lineColor linecolor
fixture wave as_6_6 objectWave
fixture wave ms_6_6 meshWave
fixture private as_6_6 privateObject
fixture heap as_6_6 objectMain
fixture heap ms_6_6 meshMain
fixture heap ps_6_6 pixelMain
fixture guard ms_6_5 guarded
fixture id ms_6_5 exportID
fixture id ps_6_5 consumeID
fixture layers ms_6_5 route
fixture layers ps_6_5 identify
f=crates/dxil-metal/src/native_dxil/fixtures/unsigned64
dxc -T cs_6_5 -E wide -Fo "$f.dxil" "$f.hlsl"
```

## Original portable recipes

`dxil_metal::preflight_native_mesh(amplification, mesh, pixel)` takes optional
amplification and pixel byte slices and a required mesh byte slice. It checks
original stage linkage without a device. A link can pass while translation of
a stage, fragment state, device compilation or live resource admission fails.

The ignored test below reads the portable recipes and verifies the blob store.
It counts distinct original stage and root signature pairs. The native run
loads each translatable library and resolves the reflected export and Metal
function type, even if another stage declines. For each translated object
or mesh input it compares the entry and reflection with optional passes
disabled and reports edits by pass. It checks each full recipe
and builds admitted native Metal pipelines. It reports capability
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
| `b0_0.raw`, `t1_0.raw`, `u2_3.raw`, etc. | Original-layout bytes for the first register and space of each accessed range. The entire range initially refers to this allocation |
| `t1_0+5.raw`, etc. | Optional separate allocation for zero-based element 5 in the range starting at t1, space 0 |
| `depth.f32` | Independent expected 64 by 64 D32 plane, tightly packed little-endian floats in readback order |
| `color0.raw`, `color1.raw`, etc. | Independent expected 64 by 64 planes in the recipe's render target formats, with no row padding |

Each probe dispatches one group with depth writes enabled, compare always,
no raster culling, zeroed color targets and a clear depth of 0.375. It
requires a single-sample D32 recipe. The reader supports root CBVs and
tables of raw or structured buffers. Ranges must have finite counts.
Multiple accesses to the same range share the supplied images. Partially
overlapping ranges are rejected. Supply in-range data for every access.
The test uses the production command list, descriptor checks, queue and
texture readback. On native it invalidates the last descriptor of each
array after recording, checks submission rejection and restores the view
before execution. It compares all depth and color bits. With
`PORT_SHADER_COMPILER=msc`, the same test builds just the selected reference
recipes using the same inputs. It still inspects native translation to locate
the probe buffers. No game assets or probe data are distributed here.

To check only the supplied dispatches, independently of other recipes in
the capture, run both producers in separate processes.

```sh
export PORT_TEST_MESH_PROBES="$probes"
for producer in native msc; do
    PORT_SHADER_COMPILER="$producer" cargo test -p d3d12-metal --lib --target "$target" -- \
        --ignored original_mesh_dispatches --test-threads=1 --nocapture
done
```

## Evidence and limits

At `a872a2ff` on the shared base `970ea503`, one portable capture contained 103
mesh recipes. The other had none. All 103 passed signature linkage. Metal
resolved the original exports for 40 of 41 mesh programs and 26 of 59
pixel programs. The remaining mesh shader could store eight undefined
components on a reachable path. Optional passes preserved reflection for
all 40 translated mesh inputs and changed generated MSL for 38. The audit
recorded 476 narrowed reads and 296 simplifications.

The full audit built 42 pipelines on that revision. Three more reached
Metal and failed because the fragment shader wrote too few components for
the target format. The audit treats such failures as errors. Other
recipes encountered explicit capability declines, including nonuniform
implicit-derivative sampling. These counts depend on the compiler revision.

On an M3 Ultra with Metal validation, ten controlled dispatches across six
original recipes matched the independent planes with both compilers. The
inputs covered five distinct mesh stages and three pixel stages. Two depth
passes produced a rectangle and separate strips at exact depths, with
matching empty cases. Another original program emitted no primitives.
Five further cases exercised integer color, including an empty draw, byte
and four-byte vertex indices, and per-primitive IDs in two-channel targets.
The descriptor arrays had 65,536 valid slots with distinct overrides,
including the last slot. In total each producer was checked against 40,960
depth values and 20,480 color pixels.

These are original shaders with controlled resources. Scene buffers and
timings were outside this test. Neither portable capture contained an
amplification shader. The authored fixtures cover that stage, including
actual child dispatch. The 20 supported fixture stages also compiled and
linked into metallibs with the iPhoneOS Metal 4 toolchain targeting iOS 26.
The iOS cache-only process reopened all 20 without compiling. On macOS the
fresh native reader reported 20 disk hits and the mixed reader reported 25
because some partner stages have multiple recipe keys. Both ran the draws
without compiling shader libraries. Physical execution was verified on
macOS only.
