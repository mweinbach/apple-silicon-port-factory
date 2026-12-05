# Native geometry shaders on Metal 4

The D3D12 renderer and the D3D11 raster path can run an original vertex,
geometry and optional pixel shader as one Metal object, mesh and fragment
pipeline. The vertex and geometry programs may use the supported DXIL or
SM4/5 instruction sets. This path handles raster stream zero. D3D12 rejects
stream output pipelines. D3D11 has a separate stream output capture path.

## Selection and replay

Keep the ordinary reference compiler setting to use the converter. Set
`PORT_SHADER_COMPILER=native` for strict native translation or
`PORT_SHADER_COMPILER=prefer-native` to allow the complete group to use the
reference ABI on an unsupported case. Invalid programs and links fail.
`PORT_SHADER_BACKEND=cache-only` requires the selected artifacts to exist.
Changing the compiler policy or its fingerprint can change the lookup key.

The live and portable PSO paths share
[geometry stage loading](../../crates/d3d12-metal/src/metal/pipeline/graphics/geometry.rs).
The public entry points are in `d3d12_metal::metal::pipeline`.

* `GeometryRequests::new(&GraphicsDesc, &[u8], &RootSignature, &BlendState, bool)`
  takes the GS bytes, resolved blend state and a native flag. It owns the
  exact options. `vertex()` and `geometry()` return `CompileRequest`.
  `fragment()` returns `Option<CompileRequest>`. It starts with
  `prepare::emulated_pixel_options`, keeping the native target widths and
  masks on the native variant and the historical request on the reference
  variant. For mixed selection, use
  `reference.variants(&native).mixed_key(recipe, fingerprint)` with the
  normalized portable recipe key (`u128`) and compiler fingerprint. The reference
  options anchor lookup. Both option sets participate in the key. Mixed
  groups replay through their PSO recipe and need no standalone stage rows.
* `preflight_native_geometry(&GraphicsDesc, &[u8])` checks the original stages,
  links, vertex layout and portable fragment state. It returns
  `Result<NativeGeometry, NativeGraphicsError>`, distinguishing invalid input
  from unsupported state. The result exposes `vertex_fetch() -> &VertexFetch`
  and `validate(&CompiledShader, &CompiledShader, Option<&CompiledShader>) -> Result<(), String>`.
  Pass the VS, GS and optional PS. Check the actual libraries even on cache hits.
  Validation includes producer, function names, reflection, payload shape,
  input primitive class and fragment outputs.
* Native libraries expose `pf_geometry_object_v3` and `pf_geometry_mesh`
  with vertex and geometry reflection respectively. Their function names
  match the libraries, JSON is empty and no converter constants are required.
  The reference path retains its own entries, stage-in library and keys.

## Compilation and composition

The [DXIL adapter](../../crates/dxil-metal/src/native_dxil/geometry/mod.rs)
uses the shared decoder, typed SSA verifier, optimizer and MSL body emitter.
It checks geometry state against PSV, checks the vertex axis of input loads,
and handles emit, cut, combined emit and cut, primitive ID and GS instance
ID. A cut ends only the current strip. Every emit consumes a full set of
outputs. The verifier requires fresh writes on every incoming control path
before another emit. An early return can leave the stream empty.

The [legacy adapter](../../crates/dxil-metal/src/native_dxil/geometry/legacy.rs)
uses the checked SHDR/SHEX register body and the same object and mesh code.
`native_dxbc::registers::Program::geometry_instance_count()` returns
`Option<u32>`. A non-instanced GS returns `Some(1)` and other stages return
`None`. Callers of `Program::emit`
provide `uint primitiveID` and `uint gsInstanceID` when the body reads the
dedicated registers. Legacy primitive vertex indices must be static.

For composition, `dxil_metal::native_dxil::geometry` exposes the following
interfaces. The tessellation adapter supplies its own payload and mesh entry.

* `vertex_helper(&CompileRequest)` and `geometry_helper(&CompileRequest)`
  return `Result<Translation, native_dxil::Error>`. The vertex MSL defines
  `PFRegisters pf_run_vertex(root, ia, vertexID, instanceID, baseVertex, firstInstance)`.
  Supply draw-local IDs and the two bases separately.
* `geometry_helper(&CompileRequest)` returns MSL that can follow the vertex
  helper in the same translation unit. Call
  `pf_run_geometry(root, input, primitiveID, gsInstanceID, output)` once in a
  one-thread mesh group. Pass a thread or object-data pointer to the primitive's
  `PFRegisters` array and a `PFGeometryMesh`. The helper sets the primitive count.
* `REGISTER_MSL` defines 32 rows of four raw 32-bit lanes. Preserve physical
  register and column assignments across the link. `VERTEX_FETCH_MSL` defines
  the input view and fetch function. `VertexFetch::new(vs_bytes, layout)`
  resolves semantic names, offsets and instance rates. Its `slots` mask
  identifies the used buffers. Append `bytes()` to the view records below.

Both helpers have fixed root-based signatures and decline direct heaps.
The geometry helper also declines array layer and viewport outputs because
its caller cannot supply draw-time routing limits through this signature.
The ordinary geometry entries can forward read-only direct heaps. They use
the same access records as other native stages. Record all participating
stages before encoding and submit through a checked queue entry such as
`Queue::try_submit`. A changed descriptor must still meet the contract when
the command buffer is submitted.

## Draw ABI

| Metal buffer | Contents |
| --- | --- |
| 0 and 1 | Resource and sampler heaps when used |
| 2 | Root image, including table addresses and constants |
| 4 | D3D draw or indexed draw arguments |
| 5 | 40-byte native draw information with topology, index width, index view size and address, GS count, layer and viewport counts, restart scratch address, cut value and preparation flag |
| 6 | 31 sixteen-byte runtime vertex buffer records followed by the 512-byte layout map |

The [object entry](../../crates/dxil-metal/src/native_dxil/geometry/object.metal)
assembles points, line and triangle lists and strips, including adjacency.
Draw instances occupy separate grid rows. Each complete input primitive
passes up to six register images and its draw-local ID in a 3088-byte
payload (`PAYLOAD_BYTES`). Each GS instance gets a separate one-thread mesh
group. Draw and GS instance counts are independent.

Vertex fetching applies signed base vertex and first instance only to
addresses. The shader sees the raw index or sequential vertex ID and the
zero-based draw instance. Step zero holds an instance slot fixed. Dynamic
strides, appended offsets, integer sign extension, half conversion, normalized
formats and missing components are handled in the puller. The native layout
accepts slots 0 through 23 and the explicit format list in
[fetch.rs](../../crates/dxil-metal/src/native_dxil/geometry/fetch.rs).
Missing semantics, ambiguous layouts and unsupported conversions fail.
The layout check resolves required semantic names before deciding whether
a packed format needs the reference compiler. An unsupported format cannot
hide a missing input in a mixed group.

For width-matched R16 or R32 cuts, one 64-thread object group
(`ASSEMBLY_THREADS`) builds a 16-byte prefix and cut mask per 64 indices
plus a sentinel. A device barrier precedes raster work. The cut is tested
before the base offset. Restart
resets local assembly and parity while keeping primitive IDs dense. Extra
groups for incomplete primitives emit nothing. Direct and indirect draws
use this same assembly. GPU argument expansion handles count, predication,
root constants and incrementing constants. Indirect draws reset patched
constants. Per-command vertex or index views and root descriptor patches
are unsupported.

Successive indirect commands reuse one restart table sized from the index
view. The next assembly must wait until the previous object groups finish
reading it. An [encoder barrier](https://developer.apple.com/documentation/metal/mtl4commandencoder/barrierafterencoderstages%3Abeforeencoderstages%3Avisibilityoptions%3A)
orders those accesses within a render pass. The existing
[queue dependency](https://developer.apple.com/documentation/metal/synchronizing-passes-with-consumer-barriers)
covers a split between passes. The `indirect_restart_reuse` test first
draws 256 instances of a strip with only two usable indices. It then draws
a valid strip. If the second draw overwrites the table too early, the first
draw can emit a triangle in a region that should stay clear.

The [mesh emitter](../../crates/dxil-metal/src/native_dxil/geometry/stream.rs)
converts point, line and triangle output to explicit indices. Odd triangles
keep the leading vertex while reversing the other two lanes. Primitive ID,
array layer and viewport outputs use the leading vertex. A consuming pixel
shader needs an explicit GS primitive ID output. Ordinary varyings use the
shared semantic and index naming convention.

The native mesh reads two unsigned 16-bit counts at byte offsets 12 and 14
in buffer 5. A layer outside the bound view selects slice zero. A viewport
index of 16 or more selects slot zero. An [unbound viewport slot](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/nf-d3d12-id3d12graphicscommandlist-rssetviewports)
below 16 drops that primitive while strip assembly continues. A DXIL pixel
shader reading either index receives the original leading value through a
flat varying. For that link only, `GeometryRequests` applies the ordinary
pixel options first, sets `geometry_tessellation_emulation` and selects
`ROUTED_FRAGMENT_ENTRY` (`pf_geometry_fragment_indices`). Legacy pixel
shaders reading either index are unsupported. Legacy geometry outputs can
still select a layer or viewport.

The adapter limits a mesh to 256 vertices, enforces 1024 output scalars per
invocation, and accepts up to 32 GS instances with at most 1024 declared
vertices across them. It declines other output streams, unsupported system
semantics and layouts, group storage, execution barriers, wave and quad
operations, atomics, inline ray queries and pre-raster UAVs. Vertex pulling
can evaluate shared vertices more than once. See the
[Direct3D functional specification](https://microsoft.github.io/DirectX-Specs/d3d/archive/D3D11_3_FunctionalSpec.htm)
sections 8, 13, 15 and 22.3.7 for the addressing, adjacency, raster routing
and instancing rules.

## Reproduce

Run on a Metal 4 Mac with the Xcode Metal tools. The mixed and reference
cases need the reference converters. Strict native and cache-only children
assert that both converter APIs are disabled. Each geometry replay test uses
isolated caches, rebuilds a fresh device archive in a second process,
requires exact hits without verification compiles, and repeats the pixel
checks in cache-only mode.

```sh
export CARGO_BUILD_JOBS=2 CARGO_TARGET_DIR="$PWD/target" MTL_DEBUG_LAYER=1
export PORT_SHADER_CACHE_FALLBACK=0 PORT_PSO_MANIFEST_FALLBACK=0
dir=$(mktemp -d)
export PORT_SHADER_CACHE="$dir/shaders" PORT_PSO_CACHE="$dir/pso"
export PORT_SHADER_MANIFEST="$dir/stages" PORT_PSO_MANIFEST="$dir/recipes"
t=aarch64-apple-darwin
cargo test -p dxil-metal --target "$t" --lib -- native_dxil::geometry --include-ignored --test-threads=1
cargo test -p dxil-metal --target "$t" --test native_dxbc -- geometry --test-threads=1
cargo test -p d3d12-metal --target "$t" --test gpu_native_geometry -- --include-ignored --test-threads=1 --nocapture
PORT_SHADER_BACKEND=inprocess PORT_SHADER_COMPILER=native \
  cargo test -p d3d12-metal --target "$t" --test gpu_tessellation -- geometry --include-ignored --test-threads=1
PORT_SHADER_BACKEND=inprocess PORT_SHADER_COMPILER=native METAL_IRCONVERTER_DYLIB=/nonexistent \
  cargo test -p win32-rt --target "$t" --lib -- sm5_geometry_shader_emulation_draw_on_metal --test-threads=1
PORT_SHADER_BACKEND=inprocess PORT_SHADER_COMPILER=msc \
  cargo test -p win32-rt --target "$t" --lib -- sm5_geometry_shader_emulation_draw_on_metal --test-threads=1
```

The [authored HLSL](../../crates/dxil-metal/tests/fixtures/geometry/geometry.hlsl)
lists the DXC regeneration flags. The unsigned DXIL fixtures also include
[an assembly input](../../crates/dxil-metal/tests/fixtures/geometry/Combined.ll)
for opcode 99. Assemble it with DXC's `IDxcAssembler::AssembleToContainer`.
Its third vertex finishes a triangle and starts a new strip before the
fourth vertex. This tests both effects of the single instruction. The test
links that GS to a DXIL VS and an SM5 PS. The legacy fixtures build
original token streams in Rust.

The [draw tests](../../crates/d3d12-metal/tests/gpu_native_geometry.rs)
compare full images, including integer pixels carrying raw vertex registers
and out-of-range indices across two slices and two viewports. The same
routed PS runs against RGBA8 and R8 targets with distinct reflected widths.
The tests also cover rejection and repair of changed views after recording.
The D3D11 COM test checks the full render target and exercises native
indirect calls. The ignored helper
composition test also compiles the helper pair and direct heap entries for
macOS, iOS and iOS Simulator 26 using the offline Metal tools.

Optionally point `PORT_GEOMETRY_MANIFEST` at a portable `pso_manifest`
directory containing geometry recipes. The test copies only the matching
records and hash-checked blobs into its private directory. This checks
original PSO creation and cache replay. A manifest alone cannot reproduce a
captured draw's bound resources.

On M3 Ultra, the SM5 instancing fixture matched the CPU image on both paths
with separate emit and cut instructions. Native also matched with the combined
instruction. Converter 4.0.1 produced an empty image for that encoding.
Set `PORT_GEOMETRY_TEST_MSC_COMBINED=1` when running `reference_geometry`
to reproduce that discrepancy or check another converter version.

## Scope of the capture check

Of two local portable manifests, one contained no geometry pipelines. The
other contained two recipes sharing the same original SM5 vertex, geometry,
pixel and root blobs. Both recipes built and replayed on M3 Ultra under all
three policies. A separate local draw check used that shader group with
synthetic constants and textures. Two draws checked the selected slice and
solid value against a CPU expectation. Two more varied the depth input and
produced 212 distinct byte values per active slice. All 8192 bytes across
both slices and all four draws matched the reference compiler. The captures
and their resource setup stay local. This check covers one shader group
and supplies no scene, performance or iOS hardware evidence.
