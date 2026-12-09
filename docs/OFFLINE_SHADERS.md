# Offline shader tools

Use `port-factory shader-inspect` to identify inputs and `shader-convert` to work on one original shader at a time. A Metal library still needs an appropriate pipeline, resource bindings and a compatible device. These commands leave live graphics routing and package selection unchanged.

## Try the project fixtures

From the repository root on a build Mac, create a fresh scratch directory. The example writes project-owned shaders and matching test roots. The cache stays inside that directory.

```sh
export CARGO_BUILD_JOBS=4 CARGO_TARGET_DIR="$PWD/target"
cargo build --locked --target aarch64-apple-darwin -p port-factory \
  --bin port-factory --example shader_inputs
bin="$CARGO_TARGET_DIR/aarch64-apple-darwin/debug"
pf="$bin/port-factory"
d=$(mktemp -d)
"$bin/examples/shader_inputs" "$d/src"
export PORT_SHADER_BACKEND=inprocess PORT_SHADER_CACHE="$d/cache" PORT_SHADER_CACHE_FALLBACK=0

"$pf" shader-formats
"$pf" shader-inspect "$d/src" --json
"$pf" shader-convert --help
```

`cargo opsdb -- shader-convert …` accepts the same arguments. Use `--msl-only` to run a supported importer without Apple tools. It prints source unless you pass `--msl-out`. With `--json`, inline source goes in `data.msl`. Building a library from MSL requires Xcode's Metal tools. The MSC path requires Apple's Metal Shader Converter and also DXILConv for legacy DXBC.

## Scan an offline batch

Use `precompile-shaders` for an inventory of discovered shader entries and
a reusable local library cache. The command accepts explicit DXBC or DXIL
containers and SPIR-V modules, as well as embedded programs found in a PE
image. For a loose SPIR-V file it parses the entire file. A valid prefix
in a malformed module does not count.

```sh
PORT_SHADER_COMPILER=native "$bin/port-factory" precompile-shaders \
  "$inputs" --cache "$cache" --jobs 2 --strict --json > batch.json
```

`--jobs` sets the worker ceiling for the command. Without it, a positive
`PORT_PREWARM_SHADER_THREADS` caps workers. The scan never starts more
workers than selected entries or available CPUs. `--limit` selects a
prefix and reports the remaining eligible entries under `omitted_by_limit`.
It does not control concurrency.

Use `--native-target` to build one batch for a particular Apple platform.
It implies `--strict`, uses native Direct3D in process and passes the same
resolved Apple toolchain to the portable frontend. This option overrides
the ambient compiler and target for this invocation. A sealed player still
refuses compilation.

```sh
"$bin/port-factory" precompile-shaders "$inputs" --native-target ios-26.0 \
  --jobs 2 --cache "$cache" --json > ios-batch.json
```

Other examples are `macos-27.0` and `ios-simulator-26.0`. These builds keep
separate target-specific namespaces under one cache root. The scanner
checks each library's platform and minimum OS on compilation and on every
cache hit. JSON reports `target_sdk`, `minimum_os` and `deployment_checked`.
A failed check excludes that entry from the successful count. Verification
covers library headers. Device pipeline creation and rendering still need
a test on the destination.

With `--strict` and an explicit `PORT_SHADER_TARGET`, the checks apply to
both producers and Direct3D keeps its configured compiler policy. Without
either target setting the batch reports zero deployment checks. An ordinary
survey without strict mode retains the historical portable host settings.

For Direct3D 8 and 9, strict scans accept one original SM1–3 function per
file. Directory scans include `.vso`, `.pso` and `.cso`. A vertex or pixel
suffix must agree with the version token. The scanner walks instructions
through END and rejects a truncated stream, a second stream or trailing
bytes. The JSON field `sm1_3` counts these functions. They follow the
other shader families when selecting a limited prefix.

Use `--native-target` or a native-capable Direct3D policy for token streams.
The cache uses the runtime's optimized stage key and typed bindings. A
cache hit covers a single stage. Linking still requires compatible stages,
vertex fetch, sampler bindings and a device pipeline. Ordinary directory
surveys keep their old extension list. The scanner never searches arbitrary
PE data for unframed token streams.

Strict SPIR-V conversion selects both the execution model and the entry
name. Two stages called `main` in the same module each get their own
artifact. Strict mode uses the checked frontend and its own artifact keys.
The regular SPIR-V survey keeps the legacy layout and rejects ambiguous
entry names.

For portable text files, give WGSL a `.wgsl` suffix. The scanner enumerates
every entry and supplies its exact stage and name to the checked frontend.
Vulkan-style GLSL requires `.vert`, `.frag` or `.comp`. A bare `.glsl`
file is ambiguous. This scan uses the module's default specializations.
Use `shader-convert` for custom overrides, a binding plan or the desktop
OpenGL convention. The JSON field `text_modules` counts the source files.
Each selected entry contributes its own conversion result.

A portable-only batch opens the Naga cache without starting a Direct3D
compiler or probing DXILConv. A mixed batch divides the same 512 MiB
library budget between producers. Both use the original inputs. Repeated
entries count separately from unique containers and actual compilations.

`--strict` returns exit code 4 for an empty selection, an unreadable or
unsupported individual input, skipped Wave64 exports, a truncated selection
or any failed entry. If the shader declares a root signature, strict mode
requires it to work. The ordinary scan can retry with a covering signature.
Without `--strict`, successful execution of the survey can still report
`complete: false`. Inspect `data` in the JSON envelope.

For an auditable batch, pass `--artifacts --json`. This selects strict
processing and adds one row to `data.artifacts` for each selected export,
in input selection order. The report identifies the file label, byte offset,
format and exact input length and SHA-256. An embedded digest covers the
container at that offset. A text digest covers the complete source bytes.
The entry name, requested stage and profile are present where the input
format provides them. A legacy function has no source entry name.

Each success includes the actual producer, zero-padded hexadecimal cache key,
Metal function, stage, library size and SHA-256. Inspect the corresponding
Direct3D or portable namespace in the same report. A rejection keeps its
error and a null library. Entries omitted by the limit or skipped as
Wave64 remain in the summary counters. Files without a discoverable
entry can have input issues without any artifact row.

```sh
"$pf" precompile-shaders "$inputs" --cache "$cache" --native-target macos-27.0 \
  --jobs 1 --artifacts --json > cold.json
"$pf" precompile-shaders "$inputs" --cache "$cache" --native-target macos-27.0 \
  --jobs 1 --artifacts --json > warm.json
```

Check both exit codes and compare the ordered rows and namespaces.
Inspect `disk_hits` and `new_compiles` separately. An identical hash
cannot tell you whether the compiler had to rebuild a missing library.
The report contains no original shader bytes. File labels and entry
names can still identify a private workload.

Directory discovery retains its three-level depth bound and exclusions.
When filenames repeat, each file label starts with its one-based position
in the sorted input list. Identical bytes can share a library cache entry
while keeping separate input rows.
Only discovered exports are in scope. A successful scan does not demonstrate
a complete PE inventory, runtime binding compatibility, pipeline linkage
or a draw. Use the [manifest and package checks](SHADER_KIT.md#check-a-direct3d-capture)
to verify recorded requests with their original roots and state.

## Direct3D

D3D12 DXIL uses the shared runtime pipeline. Supply the serialized global root used by the actual pipeline. This example checks the source stage and entry, exports the original bytes and generated MSL and saves the report and a cache record.

```sh
"$pf" shader-convert "$d/src/sample.dxil" --compiler native \
  --stage compute --entry main --root-signature "$d/src/sample.root" \
  --target macos-26.0 --source-out "$d/original.dxil" --msl-out "$d/sample.metal" \
  --out "$d/sample.metallib" --aw2s-out "$d/sample.aw2s" \
  --reflection-out "$d/sample.json" --json

"$pf" shader-convert "$d/src/guard.dxil" --compiler native --entry Guard \
  --root "$d/src/guard.root" --out "$d/guard.metallib" --json

"$pf" shader-convert "$d/src/sample.dxil" --compiler msc \
  --root-signature "$d/src/sample.root" --out "$d/reference.metallib"
```

* `msc` is the default for DXIL and SM4/5 unless the pipeline configuration selects another policy. MSC emits a library and reflection. Asking it for MSL fails.
* `native` is strict. A rejected stage, operation, option or binding produces a nonzero exit. `--msl-only` selects native for these inputs when no policy is set.
* `prefer-native` uses the runtime's mixed policy. The single-stage path can choose MSC for linked stages, an active recipe selection or an unsupported native operation. Inspect `producer` and `direct3d.fallback`. A current translation diagnostic cannot reconstruct the historical reason for a cache hit.
* A stage flag checks the input. It cannot supply companion shaders, stream layout, tessellation state or a ray state object. Use the pipeline recipe for linked or generated stages. Its key and chosen compiler can differ from the standalone result, even with the same input bytes.
* An exact root can be a DXBC with one RTS0 part, a library with one unambiguous global root in RDAT, or a bare RTS0 payload. Without an override an embedded root wins. Without either, MSC retains the legacy inferred covering layout where available. Native uses no global root and rejects shaders that require one. `--covering-root` requests a diagnostic layout. Deriving it for SM4/5 requires the MSC path and DXILConv. `--linear` explicitly omits the root. The report identifies overrides. The command never retries with a different root.
* `--root-out` serializes the selected layout in canonical DXBC form. `root_input_hash` identifies the supplied file, and `direct3d.root.canonical_hash` identifies the layout. Keep the actual pipeline root for replay. Each fixture root describes its own test pipeline. For example, `guard.root` places the input and output GPU addresses at byte offsets 0 and 8 in the reported Metal buffer.
* A bare DXIL **program** can be wrapped when it includes its program header. Headerless LLVM bitcode, HLSL source and standalone AIR objects require other tools. Use `shader-inspect` to list DXR library exports. An MSC library request such as `shader-convert rays.dxil --compiler msc --entry RayGenMain --out rays.metallib` needs an unambiguous RDAT name and a compatible global signature. The reader also checks RDAT for the embedded global root. Conflicting roots and unsupported associations fail. Use the ray pipeline for state objects, local roots and linked exports.

D3D10/11 and legacy D3D12 inputs use the original SHDR or SHEX bytes. The fixture is an empty SM5 compute dispatch. D3D8/9 uses the original little-endian vertex or pixel DWORD stream, including the version and END tokens. Its registers and stage-local constant image are independent of a D3D12 root.

```sh
"$pf" shader-convert "$d/src/group.dxbc" --compiler native --stage cs --linear \
  --msl-out "$d/group.metal" --out "$d/group.metallib" --json
"$pf" shader-convert "$d/src/pixel.pso" --compiler native --stage ps \
  --msl-out "$d/pixel.metal" --reflection-out "$d/pixel.json" \
  --out "$d/pixel.metallib" --aw2s-out "$d/pixel.aw2s"
pixel_ns=$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["data"]["direct3d"]["namespace"])' "$d/pixel.json")
PORT_SHADER_BACKEND=cache-only PORT_SHADER_FINGERPRINT="$pixel_ns" \
  "$pf" shader-convert "$d/src/pixel.pso" --out "$d/pixel-cached.metallib"
cmp "$d/pixel.metallib" "$d/pixel-cached.metallib"
```

SM1–3 uses the shared `ShaderPipeline::compile_sm13` key. It defaults to native. In a `prefer-native` namespace the producer is still native. Repeat the original optimization setting on a cache-only lookup. Tokens have no source entry name. Use `--stage` to check the version token or `--entry` to check the generated Metal name. The register image, sampler requirements and I/O are in `reflection.producer_metadata`. The SM1–3 `native_bindings` object identifies the original bytes and stage. Its `build` field records the exact compiler, tools, target and library hash when available.

For a PE image, inspect the entry list for byte offsets. `shader-inspect IMAGE --offset 0x1234 --source-out original.dxbc` can extract an unsupported original without compiling. `shader-convert IMAGE --offset 0x1234 …` selects the same bytes. Omitting the offset keeps historical selection of the first non-Wave64 Direct3D shader, then the first Direct3D shader if necessary, then SPIR-V if there is no Direct3D shader.

## SPIR-V, WGSL, GLSL and Metal

Use `--compiler naga` for unambiguous selection, checked indexing and the direct Metal binding plan. The original SPIR-V and WGSL forms keep their module-wide slot map, first-entry default and unchecked indexing. Supplying a compiler, stage, target or frontend options selects the explicit interface. GLSL accepts the supported Vulkan-style subset. Use `.vert`, `.frag`, `.comp` or give the stage explicitly. The offline SPIR-V path does not redirect live Vulkan.

```sh
"$pf" shader-convert "$d/src/store.spv" --compiler naga --entry main \
  --constant 11=13 --bind 0:3=buffer:2 --bind 0:7=buffer:6 --push-buffer 15 \
  --sdk iphonesimulator --deployment 26.0 --out "$d/sim.metallib"
"$pf" shader-convert "$d/src/store.wgsl" --compiler naga --entry store \
  --constant value=12 --bind 1:2=buffer:5 --msl-out "$d/store.metal" \
  --out "$d/store.metallib" --reflection-out "$d/store.json"
"$pf" shader-convert "$d/src/store.comp" --compiler naga --bind 0:1=buffer:3 \
  --target ios-26.0 --out "$d/device.metallib" --json
"$pf" shader-convert "$d/src/functions.metal" --compiler metal --entry increment \
  --out "$d/functions.metallib" --json
"$pf" shader-convert "$d/src/empty.spv" --spirv-out "$d/clean.spv" --json
```

* Repeat `--constant` with a decimal specialization ID or unnumbered WGSL override name. Repeat `--bind` with `SET:BINDING=buffer:N`, `texture:N` or `sampler:N`. Read the reported slots, runtime array sizes and push constant requirements before dispatch. `--no-optimize` disables optional passes for Naga and SM1–3.
* For each record in `reflection.producer_metadata.threadgroup_memory`, call Metal's `setThreadgroupMemoryLength:atIndex:` with its byte `length` and `index` before dispatch. Use the reported lengths after specialization. See the [Naga binding contract](../crates/dxil-metal/SPIRV_METAL.md) for sizes and access rules.
* `--spirv-out` is a separate binary operation. It uses the shared conservative SPIR-V pass and reports the removed instructions. The empty fixture should report `unchanged`.
* Self-contained Metal source compiles as a whole library. Entry and stage select a real public export after compilation. Other functions remain in the file. Raw Metal inputs provide public names and function types only. Resource and constant reflection are unknown.
* Choose `macos-X.Y`, `ios-X.Y` or `ios-simulator-X.Y`, or pair the corresponding SDK with `--deployment X.Y`. For DXIL and SM4/5, MSC and mixed mode require macOS. Without an explicit target, native uses the runtime default and the original Naga and Metal paths keep their macOS defaults. `PORT_SHADER_TARGET` also selects a destination. Source-only translation cannot check SDK availability. Explicit library builds verify the deployment tag in the emitted MTLB. Cross-compilation alone gives no evidence of execution on iOS.

## Desktop OpenGL

Select `--compiler opengl` for original guest GLSL. Naga emits the Metal code for both GLSL paths. The OpenGL frontend handles the guest declarations, splits combined samplers and adjusts vertex clip coordinates for the renderer. The command never retries a failure in the other dialect.

```sh
"$pf" shader-convert "$d/src/desktop-vs.glsl" --compiler opengl --stage vertex \
  --entry main --aw2s-out "$d/vs.aw2s" --out "$d/vs.metallib"
"$pf" shader-convert "$d/src/desktop-fs.glsl" --compiler opengl --stage fragment \
  --aw2s-out "$d/fs.aw2s" --out "$d/fs.metallib"
"$pf" shader-convert "$d/src/desktop-cs.glsl" --compiler opengl --stage compute \
  --msl-only --json
"$pf" shader-convert "$d/src/desktop-cs.glsl" --compiler opengl --stage compute \
  --target macos-26.0 --out "$d/gl.metallib" --reflection-out "$d/gl.json"
gl_ns=$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["data"]["native_bindings"]["build"]["namespace"])' "$d/gl.json")
PORT_SHADER_BACKEND=cache-only PORT_SHADER_FINGERPRINT="$gl_ns" \
  "$pf" shader-convert "$d/src/desktop-cs.glsl" --compiler opengl --stage compute \
  --target macos-26.0 --out "$d/gl-cached.metallib"
cmp "$d/gl.metallib" "$d/gl-cached.metallib"
```

* Use one `main` per source. The checked subset covers vertex, single-color fragment and compute stages. The frontend accepts desktop version declarations 330, 430, 440, 450 and 460, with compute starting at 430. Unsupported declarations and builtins can still fail. Use `--msl-only --json` to inspect the guest interface. Plain `shader-inspect` parses stage-suffixed GLSL with Vulkan conventions.
* Read `native_bindings` for guest names, uniform locations, initial texture units, blocks and actual Metal slots. A null uniform location is assigned at program link. For a runtime array, write the bound byte length at the block's `size_index` in the `sizes_words` table and bind it at `sizes_buffer`. Apply every reported threadgroup allocation. The fixture dispatches four lanes and bounds the output with that table.
* `reflection.producer_metadata` describes the lowered Naga interface. `producer` is `naga` and `native_bindings.kind` is `opengl`. The compiled record includes the namespace, tools hash and deployment. Original bytes, stage and optimization setting must match for playback. The pipeline defaults to native for this route. Leave `PORT_SHADER_COMPILER` unset or choose a native or mixed namespace.
* Slot remapping and specialization flags belong to the ordinary Naga path. `--no-optimize` is available on either GLSL path. A stage export does not link a program. For the pair above, decode both records with `formats::decode_aw2s` and call `spirv_metal::opengl::link(&[&vs, &fs])` to validate the interface and allocate program uniform locations.

## Reports, existing libraries and cache-only use

`--reflection-out FILE` writes the same v1 JSON envelope as `--json`. Check the exit status and `ok` first. Import errors include the compiler diagnostic. `data.action` distinguishes translation, compilation, cache hits, extraction, copies and standalone SPIR-V cleanup. Only translation and compilation have `converted=true`. A caller-supplied shared pipeline can serve concurrent requests. Its `pipeline` action leaves `converted` null when the command cannot attribute a compilation. Hashes are the repository's 128-bit content identifiers.

Read `source_entry` and `reflection.metal_entry` separately. A compiled input can lack the original name. Direct3D uses `direct3d.namespace` for compiler identity. Direct invocations of the Apple tools include `toolchain`. Absent metadata stays null.

* Inspection keeps the v1 resource count and adds `resource_count_known`. Direct3D `declared_ranges` lists source declarations when available. The last register is inclusive and null means unbounded. `library_exports` includes the complete RDAT symbol and payload information.
* DXIL and SM4/5 `native_bindings` lists actual or conditional accesses. For DXIL, `count` is the number of candidate descriptors from the first reported slot. Null extends to the heap end. A heap binding names its Metal buffer. Its register and space are null. Validate every possible view and combine overlapping accesses at submission. The diagnostic SSA `index_value` cannot narrow that range.
* For DXIL, `comparison` requires the actual comparison sampler predicate or an identity-mapped Depth32Float shader resource view, depending on the binding class. A sampler marked `zero_bias` requires zero LOD bias. Validate those facts against the bound views and samplers at submission.
* `reflection.producer_metadata` contains Naga's slots and optimization report, the SM1–3 register layout or the converter's recorded metadata.

```sh
"$pf" shader-inspect "$d/sample.aw2s" "$d/functions.metallib" --json
PORT_SHADER_BACKEND=cache-only "$pf" shader-convert "$d/sample.aw2s" \
  --out "$d/extracted.metallib" --aw2s-out "$d/copy.aw2s" --json
cmp "$d/sample.aw2s" "$d/copy.aw2s"
cmp "$d/sample.metallib" "$d/extracted.metallib"
ns=$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["data"]["direct3d"]["namespace"])' "$d/sample.json")
PORT_SHADER_BACKEND=cache-only PORT_SHADER_FINGERPRINT="$ns" "$pf" shader-convert "$d/src/sample.dxil" \
  --compiler native --target macos-26.0 --root-signature "$d/src/sample.root" \
  --out "$d/cached.metallib" --json
cmp "$d/sample.metallib" "$d/cached.metallib"
"$pf" shader-convert "$d/functions.metallib" --entry increment --out "$d/copy.metallib" --json
```

* Existing compiled inputs require an explicit copy or extraction destination. They cannot be retargeted or decompiled. A raw library has no stored producer or cache identity. Its `metallib` label describes the input. The command refuses to invent an `.aw2s` for it.
* For a library or record, `shader-inspect` lists every public Metal function in `entry_points`. A record selects a single function in `cache.reflection.metal_entry`. Its recorded Direct3D stage can differ from the Metal function type. Extraction honors that selection and preserves the whole library.
* The reader checks the runtime checksum, recorded entry and MTLB structure. Device compatibility still requires loading the library. AW2SHC02 has no producer tag and reports `unrecorded`. AW2SHC03 adds the producer. AW2SHC04 adds typed native bindings. Copying preserves the original wire bytes, including legacy records.
* In cache-only mode a Direct3D source lookup needs the same root and options. Repeat an explicit deployment with `--target`. Cache reads ignore the host's `PORT_SHADER_TARGET`. Set `PORT_SHADER_FINGERPRINT` when several namespaces are present. Use the exported root for a legacy covering layout that would otherwise need DXILConv. OpenGL also supports exact source lookups as shown above. A miss fails without compilation. For ordinary Naga inputs and Metal source use the existing artifact. No cache-only request can generate MSL. A standalone library or record is only one ingredient of a runnable pipeline package.

## Rust entry points and verification

`dxil_metal::formats::process_shader(path, bytes, &options, pipeline)` returns an `OfflineShader` with a source or library product. `OfflineOptions` takes `spirv_metal::ShaderOptions`, `RootSelection`, a target and source-only and compatibility switches. Set `options.glsl = GlslProfile::OpenGl` for the guest ABI. Pass a `ShaderPipeline` for an explicit Direct3D or OpenGL policy or backend. For native pipeline builds, set `PORT_SHADER_TARGET` before opening the pipeline and match it in the options. The original `convert_raw_shader_to_metal` and `port_factory::gpu_shaders::convert_shader_file` entry points remain available. `decode_aw2s` and `encode_aw2s` share the runtime codec. Retain the original bytes to preserve an old wire version.

Run the ordinary CLI tests without invoking Apple shader tools. On a build Mac with both Apple compilers, all three SDKs, Swift and a physical GPU, include the opt-in tests. These also load exported libraries in a separate process and check compute output words for DXIL, SPIR-V, WGSL, GLSL and Metal. The DXIL check runs `Guard` using the two GPU addresses in its root. The SPIR-V check uses remapped storage buffers, push constants and a specialized integer. The WGSL check sets the reflected threadgroup allocation. The OpenGL check binds the reported uniform, storage buffer, byte lengths and shared memory and verifies the bounded stores.

```sh
cargo test --locked --target aarch64-apple-darwin -p port-factory --test shader_kit -- --test-threads=1
MTL_DEBUG_LAYER=1 cargo test --locked --target aarch64-apple-darwin -p port-factory \
  --test shader_kit -- --include-ignored --test-threads=1 --nocapture
```

### Check a local capture

Set `capture` to a read-only `ShaderCache` directory and keep `PORT_SHADER_CACHE` pointed at scratch space. The first command checks the old or new records without a compiler. The second exercises captured SM4/5 pipelines on Metal when the capture contains suitable recipes. The test accepts a colon-separated list of manifest directories.

```bash
PORT_SHADER_BACKEND=cache-only find "$capture" -type f -name '*.aw2s' \
  -exec "$pf" shader-inspect {} +
PORT_DXBC_PSO_MANIFEST="$capture/pso/pso_manifest" MTL_DEBUG_LAYER=1 \
  cargo test --locked --target aarch64-apple-darwin -p dxil-metal --test native_dxbc \
  -- captured_shader_pipelines --ignored --test-threads=1 --nocapture
```

For an original DXIL or DXBC stage, use `dxil_metal::pso_manifest::PortablePsoManifest::load` on the manifest directory. Select a compute or graphics recipe. Its stage hash and `rs_hash` must come from the same recipe. `read_blob(hash)` checks the bytes of each nonzero hash. Pass the stage file as the command input and the root file to `--root-signature`. Use `--linear` for an absent root. Compare the chosen producer, root hash and Metal entry before using the exported library. A successful single-stage build cannot establish compatibility with all the other stages in that recipe.
