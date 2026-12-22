# Vulkan EXT task and mesh programs on Metal

`dxil_metal::vulkan_shader::program::mesh` exports native Metal object,
mesh and optional fragment functions. It takes SPIR-V words and an entry
request. No source-language file is needed. The exported layout requires
the Metal host described here. Stock MoltenVK remains the Vulkan device
and cannot use this layout through the ordinary module bridge. This
backend adds no environment switch and changes no runtime default.

## Program boundaries

Call `mesh::translate(&stages)` in pipeline order. Supply one Vulkan-validated
entry per module, in host word order. Use `TaskEXT` (5364), `MeshEXT` (5365)
and `Fragment` (4). The compiler checks the requested name, model, interface,
execution modes, accepted instructions, types and rewritten dataflow. Run
Vulkan environment validation separately and check the specialized inputs
against the source device limits. The compiler does not implement a Vulkan
validation layer.

| Ordered inputs | Metal functions | What can link |
| --- | --- | --- |
| Task | Object | Partial export, needs mesh |
| Mesh | Mesh | Rasterization disabled if independent |
| Task, mesh | Object, mesh | Rasterization disabled |
| Mesh, fragment | Mesh, fragment | Color pipeline if independent |
| Task, mesh, fragment | Object, mesh, fragment | Color pipeline |

A mesh input that reads task payload needs its producer. An object and
mesh pair must agree on the complete payload type and layout, including
absence of a Vulkan payload. Supply dependent stages together to translate
the finished program. A partial export can be compiled into a library and
its symbol resolved. `link` returns `Failure::Unsupported` for that export.

The [EXT instruction definitions](https://github.khronos.org/SPIRV-Registry/extensions/EXT/SPV_EXT_mesh_shader.html)
and [Vulkan runtime rules](https://docs.vulkan.org/refpages/latest/refpages/source/RuntimeSpirv.html)
govern count selection, control flow and output bounds. The importer freezes
scalar specialization by SPIR-V `SpecId`, including composite uses.
[WorkgroupSize](https://docs.vulkan.org/refpages/latest/refpages/source/WorkgroupSize.html)
wins over local-size execution modes. The resolved group dimensions must agree
with the common importer. Temporary compute-shaped invocation bodies let the
existing SPIR-V reader import control flow, pointers, barriers and effects.
The compiler attaches typed task, mesh or fragment interfaces and validates
the resulting Naga IR before emitting MSL. No compute entry is exported.

* A task emission saves the three grid dimensions at the original terminator
  and returns from the invocation. The outer object function synchronizes
  object data and dispatches once using local index zero. A task without a
  Vulkan payload broadcasts the actual grid in 16 bytes of object scratch.
  A source payload uses Metal object data directly.
* Mesh stores address shared vertex and primitive records at their original
  indices. Counts stay private through the original control flow. Local index
  zero publishes the final counts, with an empty mesh on a path that emits
  nothing. After all invocations return, the Metal wrapper synchronizes and
  exports the indexed records. There is no bulk initialization of shared
  payload, user storage or mesh records.
* [Subgroup ballot counts](https://registry.khronos.org/SPIR-V/specs/unified1/SPIRV.html#OpGroupNonUniformBallotBitCount)
  operate on the saved vote, including when a later branch has fewer active
  lanes. Reduction, inclusive and exclusive counts use word zero on a checked
  32-wide SIMD group. One-dimensional scans use the hardware lane input.
  For multidimensional groups, the pinned Naga validator restricts that input.
  Entry ballots of the unique local index bits identify the actual lane within
  the active mask. This permits arbitrary hardware lane order.
* The source's positive-height viewport convention requires negating clip Y.
  X, Z and W pass through. Vertex and primitive locations retain their rate,
  value type and interpolation. Point, line and triangle index lists map to
  Metal mesh topology. A written `CullPrimitiveEXT` maps to `primitive_culled`.

The target rules come from the [Metal language specification](https://developer.apple.com/metal/Metal-Shading-Language-Specification.pdf)
(sections 2.20, 4.7, 5.1.7–8 and 6.10), the
[Apple GPU feature tables](https://developer.apple.com/metal/Metal-Feature-Set-Tables.pdf)
and Apple's [mesh shader presentation](https://developer.apple.com/videos/play/wwdc2022/10162/).

## `vulkan-mesh/v1` contract

Keep `Translation.functions`, `Translation.interface` and the matching offline
library together. The interface is JSON. `mesh::Interface::read` decodes the
public Rust types and checks the canonical fields, ordered functions and stage
contracts. A stage symbol contains a digest of its schema and stage facts.
This catches stale metadata or a different specialization. The enclosing
package must authenticate the metadata and library bytes.

| Field | Host meaning |
| --- | --- |
| `schema`, `metal_api`, `min_apple_family`, `msl`, `fast_math`, `fp_contract` | Version 1 targets Metal 4 on Apple family 7 or later. Compile MSL 4.0 with fast math off and contraction off, as in `MetalToolchain`. Build for the actual deployment platform. |
| `functions`, `stages` | Parallel ordered lists. Resolve each exact namespace-qualified symbol with the matching `FunctionKind`. |
| `requires_object`, `requires_mesh` | A missing dependency makes an export partial. |
| `rasterization`, `color0`, `sample_count`, `blend`, `depth_stencil` | With a fragment, use one RGBA8Unorm target at slot 0, one sample, all channels, no blending or depth/stencil. Otherwise disable rasterization and use no attachments. |
| `positive_height_viewport_flip_y` | The shader already flips Y. Supply the corresponding positive viewport, scissor, winding and cull state. Use the ordinary zero-to-one depth clip interval. |
| `max_grid_groups`, `max_mesh_groups_per_draw` | Each direct or child grid permits 1,024 groups. The root count times the proven maximum child count must fit 65,536 mesh groups. This conservatively budgets geometry and payload under the Apple7/8 per-draw limit. A zero root dimension skips the draw. |
| `buffer_offset_alignment` | Every supplied slice starts on a 256-byte boundary. Length is the visible descriptor range in bytes. |
| `host_preconditions`, `warnings` | Caller obligations below and conservative diagnostics from all stages. An empty warning list does not prove dynamic uniformity. |

Each stage provides the following information.

| Stage fields | Meaning |
| --- | --- |
| `model`, `entry`, `source_sha256`, `specialization` | Source identity over little-endian SPIR-V bytes and sorted effective scalar ID/bit pairs including defaults. No Metal function constants remain. |
| `threads`, `required_simd_width`, `child_grid_upper_bound` | Exact local XYZ shape for object or mesh, required execution width when applicable and conservative per-axis child maxima for object. |
| `shared_bytes`, `object_threadgroup_lengths` | Padded shared allocation budget. Mesh arrays are static. For object, allocate the listed dynamic threadgroup lengths at consecutive indices from zero. |
| `payload`, `object_grid_scratch_bytes` | Optional Vulkan payload layout and Metal allocation rounded to 16 bytes. For object without a source payload, use the separate scratch size. Set the descriptor's payload length accordingly. |
| `buffers` | Stage-local mapping from Vulkan set and binding to a discrete Metal buffer slot. Includes uniform/storage class, access flags, minimum visible bytes, natural alignment, recursive layout and optional size word. |
| `sizes_buffer`, `sizes_words` | If present, bind this stage's u32 size table at the given slot. Use `StageInfo::size_words` with visible lengths in buffer order. The table uses reflected word indices and includes any holes. |
| `mesh_output`, `fragment_inputs` | Mesh topology, vertex and primitive maxima, size/cull flags and location interfaces. Match each fragment input by location, Metal attribute, type, rate and interpolation. Position is float4, point size is float and indices are unsigned scalars, pairs or triples in topology order. |
| `warnings` | Stage-specific control-flow diagnostics. |

`Layout` describes scalar/vector values, column-major matrices, arrays and
structs. Offsets, sizes and strides are bytes. A null array count denotes the
runtime tail. Its containing struct size includes one element. Supply a larger
range as required by the actual shader accesses.

With the `metal` feature, load the supplied bytes with `program::load_library`.
Use `mesh::link(device, library, functions, interface)` to probe the actual PSO
or `mesh::pipeline` with the same arguments to retain it. Both check function
kinds and build a Metal 4 mesh render PSO from the supplied library. They check
the device, local limits and required SIMD widths. Device PSO creation is
allowed during library-only replay. Archive-only mode refuses this step.

`Pipeline::bind` takes the direct XYZ grid and a map of Vulkan `(set, binding)`
to `BufferSlice`. It validates ranges and slots and fills one Metal 4 argument
table per stage, including its size words. `Bound::add_residency` lists every
allocation, since Metal 4 has no implicit residency. `Bound::draw` takes an
`MTL4RenderCommandEncoder`, sets object shared lengths, and calls
`drawMeshThreadgroups` with the reflected local shapes. Without an object function its unused object shape is (1,1,1).
Use `Interface::check_grid` to preflight a grid before opening an encoder.
For a pass without attachments, set explicit render target dimensions and one
default raster sample. The caller owns the pass, synchronization and resource
lifetime through completion.

### Accepted domain

The unsafe draw contract requires all of the following.

* Validate the original module, specialization, enabled source features and
  pipeline state. This includes [Vulkan mesh primitive order](https://docs.vulkan.org/spec/latest/chapters/VK_NV_mesh_shader/mesh.html).
  Use compatible raster rules, including first provoking vertex for flat
  vertex data. Where overlap matters, establish equivalent target ordering.
  The tests observe ordering on the listed device. They make no guarantee
  for an untested implementation or every rasterization edge rule.
* Meet the dynamic group rules. All task invocations must reach a uniform
  emission. Set mesh counts uniformly, at most once and before output writes.
  Keep counts inside declared maxima and every output access and primitive
  index inside the actual emitted ranges.
* Provide initialized data for every read, including the complete exported
  records below the selected counts. The cooperative Metal export reads all
  their fields, even for an unreferenced vertex. Do not use this host when a
  source relies on partially unwritten records. Never infer a portable value
  for an unspecified source result.
* Use bounded, race-free accesses and compatible, nonaliasing descriptors.
  The host checks byte ranges, slot collisions and size words. It cannot infer
  data-dependent buffer indices or validate contents inside a running shader.
  Do not require robust out-of-range behavior or a fixed subgroup mapping.

The source allowlist in `program/mesh/source.rs` covers structured arithmetic,
functions, ordinary loads/stores, selected group and barrier operations,
32-bit numeric values and booleans. It requires Logical GLSL450, a single
entry and one static EXT group instruction in each relevant entry. Scalar
specialization and composites are supported. Unsupported combinations fail
explicitly. Examples include NV's different instruction model, images,
atomics, push constants, descriptor arrays, arbitrary specialization
expressions, exceptional float literals, overlapping storage elements,
shared vector component writes and unproved child dispatch bounds.

Use full scalar/vector output stores, directly indexed arrays or a single
block member, explicit position and explicit size for points. The fragment
subset takes direct locations below 31 and writes one float4 color. Limits
include 256 local invocations, 256 vertices, 512 primitives, 32 KiB of
shared storage, a conservative 16 KiB output budget including indices and
16,368 bytes of object allocation. The last limit reserves 16 bytes for grid
dimensions. Metal debugger geometry inspection can consume additional
payload space. This backend does not claim general Vulkan mesh support.

## Reproduce the checks

Use the existing [Khronos Vulkan-Samples shaders at 65d2ec56](https://github.com/KhronosGroup/Vulkan-Samples/tree/65d2ec562c5d34ab025e208b4588be102b9f86b7/shaders).
Set the shell variable `samples` to that read-only `shaders` directory and
`val` to a SPIRV-Tools `spirv-val` executable. Work from the repository root.
Only the external-input tests need the symlink. The authored fixtures are
generated from test code. All generated files stay under ignored `out/vkmesh`.

```sh
set -eu
d="$PWD/out/vkmesh"
mkdir -p "$d"/{cache,tmp}
test -e "$d/inputs" || ln -s "$samples" "$d/inputs"
export CARGO_BUILD_JOBS=2 CARGO_TARGET_DIR="$PWD/target" TMPDIR="$d/tmp"
export PORT_SHADER_CACHE="$d/cache/shader" PORT_PSO_CACHE="$d/cache/pso"
export MTL_DEBUG_LAYER=1 MTL_SHADER_VALIDATION=1
mesh_test() {
  cargo test --locked -p dxil-metal --target aarch64-apple-darwin \
    --test gpu_vulkan_mesh "$@"
}
mesh_test -- --test-threads=1
mesh_test --no-default-features -- --test-threads=1
mesh_test -- --ignored export_fixtures --test-threads=1
for f in "$d"/authored/*.spv \
  "$d"/inputs/mesh_shading/{glsl,hlsl,slang}/{ms.mesh,ps.frag}.spv \
  "$d"/inputs/gshader_to_mshader/{glsl,slang}/gshader_to_mshader{.mesh,_mesh.frag}.spv \
  "$d"/inputs/mesh_shader_culling/mesh_shader_culling.{task,mesh,frag}.spv
do
  "$val" --target-env vulkan1.3 "$f"
done
mesh_test -- --ignored build_originals build_authored --test-threads=1 --nocapture
mesh_test -- --ignored ios_libraries --test-threads=1 --nocapture
```

The last command is optional and needs the iPhoneOS SDK. Both builds target
OS 26.0. The macOS artifacts under `programs/<label>/` contain source, a
library and JSON. Replay checks the library digest, loads those bytes and
uses only the declared interface. For a stricter run on a physical Metal 4
Mac, set `bin` to the absolute test executable shown by Cargo on its
default-feature `Running tests/gpu_vulkan_mesh.rs` line. Use a fresh process
and inspect both output streams. This example uses the process-local macOS
sandbox to deny shader input reads and tool execution. The two negative
commands must report permission errors before relying on the result.

```sh
iso=$(mktemp -d "$d/replay.XXXXXXXX")
mkdir "$iso"/{home,empty,cache,tmp}
cat >"$iso/replay.sb" <<'PROFILE'
(version 1)
(allow default)
(deny file-read* (regex #"\.(spv|metal|air)$"))
(deny process-exec (regex #"/(xcrun|metal|metallib|metal-ar|metal-objdump|dxc|spirv-val|spirv-cross|clang|clang\+\+)$"))
PROFILE
if sandbox-exec -f "$iso/replay.sb" /bin/cat "$d/programs/points/source.metal" >/dev/null
then exit 1
fi
if sandbox-exec -f "$iso/replay.sb" /usr/bin/xcrun --version
then exit 1
fi
HOME="$iso/home" TMPDIR="$iso/tmp" PATH="$iso/empty" \
  PORT_SHADER_BACKEND=cache-only PORT_SHADER_CACHE_FALLBACK=0 \
  PORT_SHADER_CACHE="$iso/cache/shader" PORT_PSO_CACHE="$iso/cache/pso" \
  /usr/bin/sandbox-exec -f "$iso/replay.sb" "$bin" --ignored \
  link_originals draw_ observe_culling refuse_mismatched_library \
  --test-threads=1 --nocapture >"$iso/replay.log" 2>&1
cat "$iso/replay.log"
```

### Physical and offline evidence

The focused checks used an Apple M3 Ultra, macOS 27.3, Xcode 27.3,
Apple Metal 32023.925 and SPIRV-Tools v2026.5. Both Metal API and GPU
validation were enabled. Static Vulkan 1.3 validation accepted the 13
original modules and ten authored modules. The translator rejects the
unbounded buffer-dependent child count. A separate malformed two-byte
stride for four-byte words also fails import.

| Input family | Original binaries and result |
| --- | --- |
| `mesh_shading/{glsl,hlsl,slang}` | Each `ms.mesh.spv` links alone and with its `ps.frag.spv`. A CPU coverage check compares the clockwise red triangle and background, excluding the 32 pixel centers exactly on the diagonal edge. Reversing culling rejects the entire triangle. |
| `gshader_to_mshader/{glsl,slang}` | Each `gshader_to_mshader.mesh.spv` links alone and with `gshader_to_mshader_mesh.frag.spv`. Noncommuting transforms, indexed storage data and three workgroups producing two, one and zero lines give 48 covered pixels. CPU checks include interpolated color. |
| `mesh_shader_culling` | The task alone and the payload-consuming mesh alone resolve their exports and refuse a complete link. The pair links with rasterization disabled. Adding the original fragment links and draws. See the qualification below. |

**The culling results are observations only.** In both original binaries the
group instruction is guarded by local index zero in a 2×2×1 group. This
violates EXT dynamic uniformity. The mesh also has paths to output writes
that skip setting counts. Static validation accepts the words. Both stages
carry warnings. For full, partial and empty cases, the measured counts were
4,096, 3,072 and zero covered pixels. Their colors agreed with a CPU
interpretation using invocation zero. Vulkan defines no unique expected
image for these programs.

The authored tests independently exercise uniform group operations. They
cover 36 masks across one- and two-dimensional voting, specialized local
size, primitive culling and float/Boolean fragment specialization. They read actual lane IDs to check subgroup
ranks, storage writes and guards. They also check typed scalar and array
payloads, first-invocation counts, reversed point indices, flat per-primitive
color, a saved ballot counted in a divergent branch, object shared memory
and a payload-free dispatch. The grid tests observe overlapping primitive
order across parent and child groups. The direct grid also runs with an
eight-byte stride for four-byte words. The check reads the array length,
all 16 written values, every untouched padding word and the final guard.
An attachment-free draw checks all 16
storage writes, including `OpArrayLength` of an offset descriptor slice, and
both surrounding guards. Color comparisons allow one RGBA8 code per channel.

In total, 14 original stage groupings and eight authored programs compiled
offline for each platform. These are repeated uses of source entries. The
originals contain six distinct mesh entries, one task entry and six fragment
companions. On macOS, 12 original groupings and all eight authored programs
linked. Two partial originals stopped at symbol resolution. All six full
original graphics groups drew, including the qualified culling observation.
The iOS check ends at offline compilation. No live Vulkan pipeline, signed
application, device archive replay or iOS device execution is established
by these tests.
