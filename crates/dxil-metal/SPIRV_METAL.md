# Offline shaders and Apple targets

## Compiling native MSL

Use the public `dxil_metal::spirv_metal` module for any emitter that produces
self-contained Metal source, including a Direct3D frontend. Discover once on
the build Mac and reuse the same object to compute keys and compile a batch.

```rust
use dxil_metal::spirv_metal::{MetalTarget, MetalToolchain};

fn build(msl: &str) -> Result<(u128, Vec<u8>), dxil_metal::Error> {
    let tools = MetalToolchain::discover(MetalTarget::macos(26, 0))?;
    eprintln!("{}", tools.identity());
    Ok((tools.key(msl), tools.compile(msl)?))
}
```

- `MetalTarget::macos(major, minor)`, `::ios` and `::ios_simulator` select
  different SDKs and deployment targets. All use MSL 4.0, `-O2`,
  `-fno-fast-math` and `-ffp-contract=off`. Set `target.msl` for another
  standard. Discovery checks the AIR triple and rejects a silently raised
  minimum. Compilation also checks the linked MTLB platform and minimum
  version fields. An unknown deployment tag fails verification. Apple still
  controls device code generation and denormal handling.
- `tools.identity() -> &str` records the SDK version and build, effective
  triple, driver and linker versions and Mach-O UUIDs, and flags.
  `tools.fingerprint() -> u128` hashes this identity without machine paths.
  `tools.key(msl) -> u128` also hashes the source. Use SDK headers only.
  Explicit builds reject expansions of date and time macros.
  Include your own importer version, original bytecode, binding ABI and
  specialization in a higher-level key. Store that key with the artifact.
- `compile_msl_to_metallib_for_target(msl, target)` is the one-shot equivalent.
  The older macOS helpers retain their language fallback and compiler math
  defaults. Explicit targets fail on unsupported settings.
- The tools return library bytes and errors directly. They never load MSC.
  iOS and cache-only callers must consume prebuilt artifacts. A cross-compile
  checks the destination encoded in the library. Device execution requires a
  separate test.

On a build Mac with a physical Metal 4 GPU, the three 26.0 or newer SDKs,
the Metal tools, Python 3, Khronos `spirv-val` and a SPIR-V capable `dxc`
on `PATH`, run

```sh
PORT_TEST_VULKAN_SAMPLES="$samples/shaders" \
  CARGO_TARGET_DIR="$PWD/target" CARGO_BUILD_JOBS=2 \
  MTL_DEBUG_LAYER=1 MTL_SHADER_VALIDATION=1 \
  cargo test --locked -p dxil-metal --lib \
  --target aarch64-apple-darwin -- spirv_metal --include-ignored --test-threads=1
```

Set `samples` to a local copy of
[Khronos Vulkan-Samples at 65d2ec56](https://github.com/KhronosGroup/Vulkan-Samples/tree/65d2ec562c5d34ab025e208b4588be102b9f86b7).
The common `external_vulkan_` readbacks check each original's SHA-256 and
validate it for Vulkan 1.3. Skip those with `--skip external_vulkan` when
the sample tree is unavailable. Other extension tests can have additional
inputs listed in their ignore reasons. Omit `--include-ignored` for ordinary
unit tests. The opt-in readbacks load the emitted macOS libraries, create
pipelines with `MTL4Compiler` and submit Metal 4 command buffers. Compute checks specialization, direct slots,
push constants and guarded runtime arrays. A draw samples four distinct
texels through interpolated coordinates and compares all 16 RGBA pixels.
Both run the three authored input formats with the optional passes enabled
and disabled. An independent test uses DXC to generate SPIR-V from authored
HLSL, validates it and runs the same compute and graphics checks. DXC is
only a fixture generator here. Other dispatches check native multiply/add
rounding and NaN handling, plus threadgroup communication, an atomic sum
and storage texture writes. Separate tests compile all three stages for iOS
and Simulator and inspect library headers without running on either.

## Translating SPIR-V, WGSL and GLSL

```rust
use dxil_metal::{ShaderStage, ShaderCache};
use dxil_metal::spirv_metal::*;

fn build(source: &[u8], cache: &ShaderCache) -> Result<(), dxil_metal::Error> {
    let tools = MetalToolchain::discover(MetalTarget::ios(26, 0))?;
    let input = ShaderSource::Spirv(source);
    let mut options = ShaderOptions {
        entry_point: Some("main".into()),
        stage: Some(ShaderStage::Compute),
        ..Default::default()
    };
    options.constants.insert("7".into(), 8.0);
    options.bindings.slots.insert((2, 7), MetalSlot::Buffer(5));
    let t = translate(input, &options, tools.msl_options())?;
    let key = t.key(&tools)?;
    let lib = t.compile_cached(cache, &tools)?;
    assert_eq!(key, lib.key);
    println!("{} {:?} {:?}", lib.function_name, t.bindings(), t.optimization());
    Ok(())
}
```

- `ShaderSource::Wgsl(&str)` and `ShaderSource::Glsl { source: &str, stage }`
  use the same path. GLSL means Naga's Vulkan-style subset with an explicit
  vertex, fragment or compute stage and a `main` entry. It adds no OpenGL
  runtime support. SPIR-V translation here is offline and leaves live Vulkan
  with its existing implementation.
- `entry_points(input)` lists validated names and stages. `translate` requires
  one match. It needs no Apple tools. Supply an `MslCompileOptions` directly
  to inspect `t.translation().msl_source` on another host. The returned
  `metal_function_name` is the actual emitted symbol, which may differ from
  the source entry. `compile(input, &options, &tools)` returns both
  `CompiledShader` and `ShaderTranslation` without a cache.
- For separate inspection and slot assignment, call `prepare(input, &options)`.
  Entry zero of `PreparedShader::module()` is the selected, specialized stage.
  Use `info().get_entry_point(0)` for transitive usage and
  `original_binding(rb)` for the source set and binding. Call
  `emit(&layout, msl_options)` on that same object. For an adapter that needs
  Vulkan's uninitialized workgroup storage, `emit_vulkan` disables implicit
  initialization and declines explicit workgroup initializers. The chosen
  mode is recorded in SPIR-V reflection. The ordinary entry point retains its
  previous initialization policy. Vulkan leaves ordinary uninitialized
  shared values unspecified. Do not use their contents as an oracle.
- `has_extensions()` flags additional emission steps. The IR can include
  private intrinsic signatures that describe resource effects, including the
  read and write of a single texture exchange. Only the final emission
  implements the atomic operation. Consume the emitted symbol, plan and
  `ShaderTranslation::requirements()` together. Unknown contracts must
  prevent execution. A successful preparation or library build alone
  establishes no live Vulkan compatibility.
- Use decimal SPIR-V SpecId or WGSL `@id` keys. An unnumbered WGSL override
  takes its source name. Supply finite numbers, whole integers and 0 or 1
  for booleans. The compiler resolves defaults and workgroup dimensions
  before emission. SPIR-V booleans and 32-bit signed, unsigned and floating
  values are frozen before array layout. Supported dependent expressions
  include composites, integer add, subtract, multiply, equality and inequality.
  `spirv_specialization` records original result ID, SpecId, scalar type,
  effective bits and whether the caller supplied the value. The resulting
  library needs no late specialization.
- The original helpers still select the first entry when unnamed, preserve
  clip coordinates and use unchecked indexing. For the modules these helpers
  previously handled (no unresolved overrides), slots and length words retain
  module declaration order, including gaps from other entries. Reflection
  lists active bindings. For their compiler settings use
  `MetalToolchain::discover_legacy(MslCompileOptions::from_env())`.
  The explicit API defaults to Naga's read-zero/skip-write bounds policy.
  Set `flip_spirv_y` if the Vulkan viewport convention requires a Y flip.
  Supply GLSL with the intended clip coordinates. Set `point_size` for a
  vertex entry used with point primitives. Non-point pipelines omit the
  Metal point-size output, including when the source declares one.
- Import uses full Naga validation. The compiler isolates one entry, applies
  its allowed capabilities, evaluates overrides, and validates resolved IR.
  Optional passes fold known boolean branches, prune unreachable switch
  cases while retaining fallthrough and break targets, compact dead functions,
  globals and values, and narrow eligible storage images using transitive access.
  They preserve calls, stores and barriers in the selected paths. Each changed
  module is revalidated before emission. Set `optimize = false` for a reference
  using the same specialization and Apple compiler flags. Pass counts describe
  IR changes and say nothing about frame time.

### Binding the result

Use `t.bindings()` for the selected variant. Ordinary direct slots use
`binding_abi = "direct-metal-v1"` in `ShaderReflection.json`. Check the
actual ABI before binding extensions. Source register fields retain set
and binding. Direct slots use `u32::MAX` for the argument-buffer offset.
Never pass this JSON to MSC for stage-in synthesis.

- Each resource carries its source binding, Metal buffer, texture or sampler
  slot, transitive access flags and minimum buffer layout. Set explicit slots
  for a shared layout or reserve space for vertex fetch. Unmapped resources
  take the first free slot in their namespace. Re-read the plan after
  specialization. An inactive binding can disappear and other slots can move.
  Access is conservative. A buffer containing atomic fields carries the
  atomic flag even if the selected code only touches non-atomic fields.
  `MetalBinding.ty` describes the emitted resource. For textures this
  includes dimensions, array status and Naga image class (sample type,
  multisampling, depth or storage format and access as applicable). Samplers
  indicate whether the entry uses comparison sampling.
- A combined image sampler may appear twice with the same source set and
  binding. The importer splits both sampled-image variables and separately
  declared image and sampler aliases. `MetalBinding.combined` identifies
  the active halves. Set the texture in `BindingOptions.slots` and its
  sampler in `combined_samplers`, both keyed by the original pair.
  `PreparedShader::is_combined(rb)` also works before emission. A fetch can
  leave the sampler inactive.
- Keep original block bytes. The importer can add physical padding fields
  and represent row-major matrices as arrays of stored vectors. It reconstructs
  logical values at the actual load and scatters stores, including dynamic
  columns. It also decodes supported narrow push fields from their original
  word offsets. The binding planner checks active array strides and member
  placement against the pinned Metal writer. Unsupported layouts decline.
  Supply the reflected minimum size even if the last field needs fewer bytes.
- If present, bind the push-constant bytes at `push_constants.buffer` (default
  30). At `sizes_buffer` (default 29), bind `sizes_word_count` packed `u32`
  byte lengths. Each runtime array's `size_index` selects its word independently
  of the Metal buffer slot. Include the whole visible binding range starting
  at its bound offset. Supply the declared minimum, including at least one
  element. Respect device alignment and buffer lifetime through completion.
- For each `threadgroup_memory` entry call the compute encoder's
  [setThreadgroupMemoryLength](https://developer.apple.com/documentation/metal/mtl4computecommandencoder/setthreadgroupmemorylength(_:index:))
  before dispatch. The plan supplies the Metal index and byte length rounded
  to 16. The compiler checks the [Apple GPU limits](https://developer.apple.com/metal/Metal-Feature-Set-Tables.pdf)
  of 31 arguments and 32 KiB in total. Check the device budget including
  static pipeline memory too. Use the reflected threadgroup dimensions.
- `ShaderOptions.capabilities` limits the Naga features available to this
  entry. `effective_capabilities()` intersects the request with the backend,
  including the project's forced early-test emission. `limits` can lower
  slot counts and the workgroup product. Check platform features,
  pipeline-specific thread limits, vertex layouts, texture formats, aliasing
  and residency in the encoder. The offline stage compiler
  does not link arbitrary graphics pipelines or infer a Vulkan pipeline layout.

### Vulkan interfaces and extra requirements

`ir_interface` describes the validated entry **before** extension emission.
It records inputs, outputs, scalar widths, locations, interpolation, builtins
and the early depth mode. Matrix columns and array elements occupy consecutive
locations. Two variables of the same block type can start at different
locations. The emitted stage uses Metal base vertex and base instance for the
corresponding [Vulkan draw inputs](https://docs.vulkan.org/spec/latest/chapters/interfaces.html).
An ordinary stage cannot infer `DrawIndex`. Input or output `Offset` requiring
transform feedback or per-task data also falls outside ordinary locations.
Forced [early fragment tests](https://docs.vulkan.org/spec/latest/chapters/fragops.html)
emit `[[early_fragment_tests]]`. The [Metal language specification](https://developer.apple.com/metal/Metal-Shading-Language-Specification.pdf)
forbids depth or stencil outputs with that attribute. Such combinations
decline. A conservative depth promise alone does not force early tests.

The `requirements` object, when present, contains one entry per additional
contract. It is available even for a stage with no ordinary descriptors.
Values below are JSON strings. Several contracts can apply simultaneously.
Other extensions can supply further keys.

| Key | What the encoder must provide |
|---|---|
| `image_exchange.v1` | Bind the listed direct, single-sample 2D R32 signed or unsigned texture with shader read, write and atomic usage. Require Metal texture atomics and MSL 3.1 or later. Only device-scope relaxed exchange is implemented here. The native operation returns the old texel. |
| `formatless_storage.v1` | Choose a storage view compatible with the shader's scalar class, Vulkan format features and Metal access. For `MetalBinding.formatless`, the IR format carries a scalar type. The reflected format is null. |
| `compute_derivatives.v1` | Dispatch complete reflected threadgroups. The shader derives Vulkan linear or spatial invocation coordinates from Metal quad group and lane IDs. Ordinary derivatives use fine differences. Do not assign a defined result to a derivative that needs an inactive lane. See [SPV_KHR_compute_shader_derivatives](https://github.khronos.org/SPIRV-Registry/extensions/KHR/SPV_KHR_compute_shader_derivatives.html). |
| `triangle_table.v1` | Draw a triangle list with one pre-raster record for every draw-local Metal primitive ID. Supply the permutation from Vulkan vertex order to Metal lanes, the original clip W when requested, and the required raw per-vertex attribute words. |

For the last contract, obtain `t.triangle_table()`, construct one `Triangle`
per primitive and call `pack`. Bind those words at the returned buffer slot.
Call `set_size` on the ordinary sizes table and bind that table at the indicated
slot. Account for provoking order, degenerate primitives and any instance that
would reuse an ID with different values. Rebind or split the draw when needed.
The shader discards an incomplete record. The caller must ensure primitive
identity and that the Metal affine weights describe the supplied triangle.
The compiler does not produce the pre-raster table automatically.

Perspective weights divide the affine coordinates in Vulkan order by each
vertex's finite nonzero clip W, then normalize by their sum. The table supplies
per-vertex attributes directly. Exclude `PerVertex` inputs and the optional
`PreparedShader::barycentric_location()` from ordinary varying matching.
Those inputs exist only in the IR. The second location carries the affine
builtin when both weight forms are present. This path avoids relying on
`vertex_value` outside its [Apple GPU family support](https://developer.apple.com/metal/Metal-Feature-Set-Tables.pdf).
On Apple9 the direct perspective input also failed an unequal-W readback.

### Cache and coverage boundaries

`request_key()` includes the original source, resolved entry, frontend version,
options, specialization and reflected ABI. SPIR-V requests also hash the
final MSL. The artifact key includes the emitted source and Apple producer.
The requirements and original specialization evidence survive disk replay. Old ambiguous keys are
deliberately invalidated. Keep the artifact key and cache namespace in the
build inventory. `load_cached(cache, key)` works without discovery, source
translation or host tools and returns an error on a miss. This API does not
change the existing bundle or worker formats.

The source-based legacy cache helper needs a resolved producer in the current
process. Use `load_cached` for a fresh cache-only process. The opt-in replay
test starts a new process with an empty tool search path, reads back identical
bytes and checks that a missing key never compiles. It also checks reflection
with an independent JSON parser.

Validate input separately against the intended
[Vulkan environment](https://docs.vulkan.org/spec/latest/appendices/spirvenv.html).
Naga validates its IR. Inventory via `summarize_spirv` is more permissive.
After any registered extension lowering, ordinary import requires Logical
GLSL450 memory, supported scopes, ordering, barriers and decorations.
Strong compare/exchange and image operands the reader would lose decline.
Explicit depth comparison mip zero stays explicit after projection. Unsupported
levels and gradients decline. The `WorkgroupSize` builtin takes priority over
`LocalSize` and `LocalSizeId` under the
[Vulkan interface rules](https://docs.vulkan.org/spec/latest/chapters/interfaces.html#interfaces-builtin-variables-workgroupsize).
General specialization expressions, external multi-plane textures and other
execution models need separate support. Check the emitted contract for any
descriptor tables and other extensions.

`import_notes` records omitted
[non-semantic instruction sets](https://github.khronos.org/SPIRV-Registry/extensions/KHR/SPV_KHR_non_semantic_info.html),
including debug printing. No message is printed for a removed DebugPrintf.
The full-helper-quad mode is accepted by the ordinary importer only when the
checked fragment operations cannot observe helper activity. Logical aggregate
copies reconstruct corresponding members across different type IDs.
Signed modulus uses integer remainder and a sign correction. Vulkan's rules
for negative operands depend on `maintenance8`. The
[GLSL.std.450](https://registry.khronos.org/SPIR-V/specs/unified1/GLSL.std.450.html)
inverse for square f32 matrices of orders two through four scales by the largest
magnitude before evaluating cofactors. Singular and poorly conditioned inputs
have no promised inverse. Floating-point rounding and denormal behavior still
depend on the target.

The existing Naga dependency enables `glsl-in` with pp-rs 0.2.1 (BSD-3-Clause)
and unicode-xid 0.2.6 (MIT or Apache-2.0). The SPIR-V writer is test-only.

### Optional SPIR-V binary cleanup

`optimize_spirv(&[u8]) -> Result<SpirvOptimization, Error>` returns `bytes`,
`removed_nops`, `removed_dead_instructions` and a `changed()` predicate. It
requires valid input in the checked importer subset and validates imported
IR before and after a change. It preserves the original entry points, header,
specialization, layout, byte order and retained IDs. It removes `OpNop` and
unused integer, aggregate and address operations. It also redirects known
pointer uses of identical same-block
[access chains](https://registry.khronos.org/SPIR-V/specs/unified1/SPIRV.html#OpAccessChain)
to the first address. Opcode, result type, base and index IDs must agree.
Names, decorations, escapes, unknown operands and even ambiguous literal
references prevent sharing. The resulting redundant calculations count as
removed dead instructions. The pass retains the memory instructions and
their order.

This explicit byte-to-byte cleanup is separate from the Vulkan runtime
optimizer and from `ShaderOptions.optimize` on the selected Metal stage.
Always check `changed()` before counting a rewrite. Validate returned bytes
for the target Vulkan environment. The tests check both byte orders, stronger
in-bounds promises, separate blocks, named pointers and a load after a store.

## Verification scope

The common tests include offline libraries and Metal 4 readbacks on an
Apple M3 Ultra under API and GPU validation. Authored cases cover negative
indexed base vertex, nonzero first instance, failed early versus late depth,
nonsymmetric matrices, dynamic row/column transfers, stride gaps, explicit
comparison mip zero and signed texture exchange. Pinned inputs exercise
combined sampling, particle specialization before and after binary cleanup,
narrow push fields, a row-major grid, both compute derivative modes and
triangle tables with nonuniform clip W. The fragment exchange test checks all
reachable nodes, unique ownership and capacity guards. The order of competing
fragments, winning subset under saturation and native vector padding may vary.

The iOS 26 device and Simulator checks build libraries offline. Source
translation, library production, Metal pipeline creation, GPU readback,
live Vulkan admission and signed application replay each require their own
evidence. These tests do not certify arbitrary applications or speedups.

For the cache-only and platform checks, run these from the repository root.

```sh
export CARGO_BUILD_JOBS=2 CARGO_TARGET_DIR="$PWD/target"
PORT_SHADER_BACKEND=cache-only cargo test --locked -p dxil-metal --lib \
  --no-default-features --target aarch64-apple-darwin -- spirv_metal --test-threads=1
for target in aarch64-apple-ios aarch64-apple-ios-sim x86_64-apple-darwin; do
  cargo check --locked -p dxil-metal --lib --target "$target"
  cargo check --locked -p dxil-metal --lib --target "$target" --no-default-features
done
```
