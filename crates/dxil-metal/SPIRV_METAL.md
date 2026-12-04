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
CARGO_TARGET_DIR="$PWD/target" CARGO_BUILD_JOBS=4 MTL_DEBUG_LAYER=1 \
  cargo test --locked -p dxil-metal --lib \
  --target aarch64-apple-darwin -- spirv_metal --include-ignored --test-threads=1
```

Omit `--include-ignored` for the ordinary unit tests. Add
`--skip independent_spirv` if external SPIR-V tools are unavailable, or
`--skip independent_spirv_dxc` to skip only DXC. The opt-in readbacks
load the emitted macOS libraries, create pipelines with `MTL4Compiler` and
submit Metal 4 command buffers. Compute checks specialization, direct slots,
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
- Use decimal SPIR-V SpecId or WGSL `@id` keys. An unnumbered WGSL override
  takes its source name. Supply finite numbers, whole integers and 0 or 1
  for booleans. The compiler resolves defaults and workgroup dimensions
  before emission. The resulting library needs no late specialization.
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

Use `t.bindings()` for the selected variant. The same direct-slot plan is
recorded under `binding_abi = "direct-metal-v1"` in `ShaderReflection.json`.
Legacy source register fields retain set and binding. The argument-buffer
offset is `u32::MAX` because these shaders use direct Metal slots. Never pass
this JSON to MSC for stage-in synthesis.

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
  entry. `effective_capabilities()` intersects the request with Naga's MSL
  backend. `limits` can lower slot counts and the workgroup product. Check
  platform features, pipeline-specific thread limits, vertex layouts, texture
  formats, aliasing and residency in the encoder. The offline stage compiler
  does not link arbitrary graphics pipelines or infer a Vulkan pipeline layout.

### Cache and coverage boundaries

`request_key()` includes the original source, resolved entry, frontend version,
options, specialization and reflected ABI. The artifact key additionally
includes the actual emitted MSL and Apple producer. Old ambiguous keys are
deliberately invalidated. Keep the artifact key and cache namespace in the
build inventory. `load_cached(cache, key)` works without discovery, source
translation or host tools and returns an error on a miss. This API does not
change the existing bundle or worker formats.

The source-based legacy cache helper needs a resolved producer in the current
process. Use `load_cached` for a fresh cache-only process. The opt-in replay
test starts a new process with an empty tool search path, reads back identical
bytes and checks that a missing key never compiles. It also checks reflection
with an independent JSON parser.

The [SPIR-V specification](https://registry.khronos.org/SPIR-V/specs/unified1/SPIRV.html)
defines more inputs than Naga represents. Import checks framing and rejects
known unsupported semantics such as non-Logical/GLSL450 memory models, stronger
atomic ordering, strong compare/exchange, unsupported barriers and unhandled
decorations. It rejects image operands the reader would discard, such as a
constant offset on `OpImageFetch`. Other diagnosed gaps include explicit 1D
mip selection and depth comparison levels that would be lost in translation.
`LocalSizeId` and three-component `WorkgroupSize` can use ordinary
integer constants or scalar specialization. The latter builtin takes priority
over execution modes under the [Vulkan interface rules](https://docs.vulkan.org/spec/latest/chapters/interfaces.html#interfaces-builtin-variables-workgroupsize).
General SPIR-V specialization expressions, descriptor arrays, external
multi-plane textures and stages beyond vertex, fragment and compute are outside
this path. Inventory via `summarize_spirv` remains more permissive.
Naga validates IR. Use `spirv-val` separately for Vulkan environment rules.

The existing Naga dependency enables `glsl-in` with pp-rs 0.2.1 (BSD-3-Clause)
and unicode-xid 0.2.6 (MIT or Apache-2.0). The SPIR-V writer is test-only.

### Optional SPIR-V binary cleanup

`optimize_spirv(&[u8]) -> Result<SpirvOptimization, Error>` returns `bytes`,
`removed_nops`, `removed_dead_instructions` and a `changed()` predicate. It
requires a valid input in the checked importer subset. It validates imported
IR on both sides of a change and copies the surviving original instructions,
including all entries, IDs, layout decorations and specialization operations,
in their original byte order. It removes `OpNop` and unused integer add,
subtract, multiply, negate and bitwise results. A possible reference anywhere
in the module, even a literal matching an ID, conservatively keeps the result.
No memory or control flow operation is eligible.

The standalone function has no live Vulkan hook. Validate against the intended
Vulkan environment separately. The independent test uses
`spirv-val --target-env vulkan1.3` before and after cleanup of the fixtures.
The compute readback also dispatches the cleaned input after translation.

## Verification scope

On 4 December 2026 the opt-in suite ran on an Apple M3 Ultra with macOS 27.3,
Xcode 27.3, Metal 32023.925, SPIRV-Tools v2025.5 and DXC 1.11. Metal API
validation was enabled. The readback tests checked 17 dispatches and eight
draws. The iOS 26 device and Simulator checks each linked compute, vertex and
fragment libraries from all three frontends. These checks cover authored
fixtures. Game coverage, iOS execution and performance remain unmeasured.

For the cache-only and platform checks, run these from the repository root.

```sh
export CARGO_BUILD_JOBS=4 CARGO_TARGET_DIR="$PWD/target"
PORT_SHADER_BACKEND=cache-only cargo test --locked -p dxil-metal --lib \
  --no-default-features --target aarch64-apple-darwin -- spirv_metal --test-threads=1
for target in aarch64-apple-ios aarch64-apple-ios-sim x86_64-apple-darwin; do
  cargo check --locked -p dxil-metal --lib --target "$target"
  cargo check --locked -p dxil-metal --lib --target "$target" --no-default-features
done
```
