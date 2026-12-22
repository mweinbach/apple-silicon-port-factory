# Shader Pipeline (`crates/dxil-metal`) & Metal 4 PSO Cache

`crates/dxil-metal` translates Windows GPU shaders into Apple Metal `.metallib` libraries and
caches compiled Metal 4 pipeline archives (`MTL4Archive`) on disk. Its default build
(`features = ["metal"]`) is 100% game-agnostic and has no dependency on `aw2-data`; the optional
`tools` feature adds the Northlight `.binrfx` prewarm CLI for Alan Wake 2.

Start with the **[shader kit guide](SHADER_KIT.md)** for the native compilers,
per-API controls, capture replay, optimization and packaging. This page describes
the historical compatibility path and its measurements. The [initial proposal](design/NATIVE_SHADER_PIPELINE.md)
and [capture analysis](design/SHADER_PIPELINE_EVIDENCE.md) explain why the
project measures complete pipelines before changing producer selection.

For the current [native results and limits](design/SHADER_KIT_COVERAGE.md),
check both pipeline links and GPU readbacks. Vulkan has two consumers.
The [direct Metal host](VULKAN_PROGRAMS.md) supplies reflected program
state. The [guest bridge](VULKAN_SHADERS.md) supports a narrower set of
layouts through MoltenVK, with optional [offline playback](VULKAN_PACKAGING.md).

---

## 1. Native inputs and optional reference tools

`PORT_SHADER_COMPILER=native` is the default for macOS and iOS builds.
The in-process and `dxil-metald` backends use Xcode’s Metal tools without
Apple Metal Shader Converter (MSC) or DXILConv. Unsupported requests fail.
Use `ios-bundle --from-mac-capture DIR` to prepare target libraries for iOS.
No device-side compilation is required.

On macOS, `PORT_SHADER_COMPILER=msc` selects the reference compiler and
`prefer-native` permits reference fallback. These opt-ins require Apple MSC
for reference compilation and DXILConv for the legacy FXC reference path.
Existing sealed inventories identify their own compiler namespace.

| Input format | Path to Metal | Build dependency |
|---|---|---|
| Supported DXIL (SM 6.x) | NativeDxil → MSL | Xcode `metal` and `metallib` |
| Supported FXC DXBC (SM 4/5) | NativeDxbc → MSL | Xcode Metal tools |
| Supported SM 1–3 tokens | NativeSm13 → MSL | Xcode Metal tools |
| Runtime HLSL (`D3DCompile*`, supported VS/PS/GS/HS/DS/CS SM 4.0/4.1/5.0 + `rootsig_1_0`/`1_1`) | Pure-Rust HLSL compiler → signed SM 4/5 DXBC → NativeDxbc → MSL | Built in (macOS & iOS when unsealed); optional `libdxcompiler.dylib` / `dxc` on macOS only for profiles/constructs outside the native subset (SM 6.x DXIL, `lib_*` / `ID3D11Linker` / `D3DLoadModule`, SM 1–3, SM 5.1, `double`) unless `PORT_HLSL_COMPILER=native` |
| Desktop OpenGL GLSL | Naga with the project’s programmable GL linker | Xcode Metal tools for libraries |
| **Vulkan SPIR-V (`.spv`) & WebGPU WGSL (`.wgsl`)** | `naga` (`spv-in`/`wgsl-in` → IR → `msl-out`) → `.metal` → `xcrun -sdk macosx metal` + `metallib` → `.metallib` | `naga` is built in. Offline `.metallib` emission requires Xcode's Metal Toolchain; when absent, returns honest `Error::Load` (never fake `MTLB` bytes). Live Vulkan defaults to forwarding SPIR-V to MoltenVK. See [live Vulkan](VULKAN_SHADERS.md) for optional processing. |

---

## 2. How the Pipeline Works

1. **Container & bitcode inspection (`src/dxbc.rs`, `src/bitcode.rs`, `src/dxilconv.rs`)**
   - Parses DXBC chunks (`DXIL`, `RTS0`, `SFI0`, `PSV0`, `RDAT`, `HASH`, `ISG1`/`ISGN`,
     `OSG1`/`OSGN`, `SHEX`/`SHDR`).
   - Extracts entry points from `PSV0` (validator 1.8+) or LLVM bitcode function definitions, DXR
     library exports from `RDAT`, and wave-size hints (`MinimumExpectedWaveLaneCount` /
     `MaximumExpectedWaveLaneCount`) from `PSV0`.
   - NativeDxbc reads SM 4/5 directly. Only the reference route uses `libdxilconv.dylib`.

2. **Root signatures (`src/root_signature.rs`)**
   - Parses and serializes D3D12 Root Signatures (`1.0` and `1.1`) and lowers them to
     `IRVersionedRootSignatureDescriptor` for top-level argument buffers.
   - Can synthesize covering root signatures (`RootSignatureDesc::covering_dxil` /
     `covering_bindings`) from `PSV0`/`RDAT` metadata for offline prewarming and standalone tests.

3. **Compilation, out-of-process worker & portable Tier-1 disk cache (`src/compiler.rs`, `src/cache.rs`, `src/ffi.rs`, `src/bin/dxil-metald.rs`)**
   - Native builds emit MSL. The MSC reference path calls `IRCompilerAllocCompileAndLink` (or `IRCompilerAllocCombineCompileAndLink` for fused DXR
     hit groups).
   - For crash isolation or x86-64 Rosetta runs (where `libmetalirconverter.dylib` is arm64-only),
     `dxil-metal` spawns the native arm64 worker binary `dxil-metald`
     (`cargo build --release -p dxil-metal --bin dxil-metald`, override `PORT_SHADERD` /
     `AW2_SHADERD`).
   - Native and mixed caches use `pf2-native-…` and `pf2-mixed-…` respectively.
     The MSC reference path fingerprints `libmetalirconverter.dylib` by its immutable Mach-O `LC_UUID` (with automatic
     prefix fallback to legacy `mtime`-suffixed directories), so prewarmed `.aw2s` `.metallib`
     entries stay valid when copied into `.app/Contents/Frameworks/` or moved to a new Mac.
   - Reads optional read-only bundled seed caches (`PORT_SHADER_CACHE_FALLBACK` /
     `Contents/Resources/ShaderCache`) while writing new entries to the writable user cache
     (`PORT_SHADER_CACHE` / `AW2_SHADER_CACHE`, default `~/Translator/ShaderCache`).

4. **Metal 4 PSO Archive Cache, Cold-Device Prewarming & Warm Hydration (`src/pso_cache.rs`, `src/pso_manifest.rs`, `crates/d3d12-metal/src/metal/pso_manifest.rs`)**
   - Wraps `MTL4Compiler` and `MTL4Archive` (`PORT_PSO_CACHE` / `AW2_PSO_CACHE`, default
     `<shader cache>/pso/<gpu>-<hash(MTLDevice.name | macOS build)>/`) so compiled
     `MTLComputePipelineState` and `MTLRenderPipelineState` binaries persist per GPU + macOS build
     with automatic compaction, corrupt-archive recovery, periodic `Present` flushes (D3D12 &
     D3D11), and guaranteed flush on `ExitProcess`.
   - Records GPU- and OS-independent Compute, Graphics (including lazy-ICB variants), Mesh, Geometry,
     and Tessellation PSO recipes into portable `records.p2m` + content-addressed `blobs/`. When a
     `game.toml` provides `[app] id`, `port-runner` scopes default writable manifests per game
     (`<pso cache>/pso_manifests/<id>` and `<shader cache>/manifests/<id>`) so bundles never mix
     recipes across games, while deduplicating against any read-only bundled fallback
     (`PORT_PSO_MANIFEST_FALLBACK`, `PORT_SHADER_MANIFEST_FALLBACK`) to avoid redundant Frame 0
     disk writes.
   - Prewarmed manifest content digests are tracked per GPU+OS build in
     `<device_dir>/prewarmed_manifests.txt`. When launched on a **new Mac, after a macOS update**,
     or with an **unseen bundled `.app` `PsoManifest`**, `port-runner` automatically precompiles
     recorded Tier-1 shaders and Metal 4 PSOs in parallel into the local device's `MTL4Archive`
     before entering the game (`PORT_PREWARM_SHADERS=auto|force|0`).
   - On warm launches, `PORT_PSO_HYDRATE` (default `1` on macOS, `0` on iOS) hydrates archived
     recipes in the background under strict `run_cache_only` + `run_archive_only` mode (0 GPU
     compiles) while `port-runner` loads guest PEs so `Create*PipelineState` hits in-memory
     pipelines immediately.
   - Offline prewarm, portable bundle export (portable Tier-1 `.aw2s` + `PsoManifest` inside `.app`,
     zero host-specific `*.mtl4a`), and strict archive-only cache-hit validation are exposed via
     `cargo opsdb -- pso-prewarm` (and `port-runner --prewarm-shaders --verify-pso-cache`).

5. **Function-constant specialization (`crates/d3d12-metal/src/metal/pipeline.rs`)**
   - When the converter emits Metal function constants (`reflection.needs_function_constants`, e.g.
     from `dual_source_blending = DecideAtRuntime` or `depth_feedback = DecideAtRuntime`),
     `d3d12-metal` automatically wraps `MTL4LibraryFunctionDescriptor` in
     `MTL4SpecializedFunctionDescriptor` across compute, graphics, and mesh pipelines.

6. **Opt-in Metal 4.1 / MSL 4.1 compiler controls (`crates/dxil-metal/src/{pso_cache,spirv_metal}.rs`)**
   - `PORT_METAL41_RTZ_FP` (follows `PORT_METAL41`): enables MSL 4.1
     `MTLFloatingPointConversionRoundingModeTowardZero` / `-fmetal-rtz-fp-conversion` on runtime
     MSL source compiles and `spirv_metal` compilations so FP32→FP16 narrowing saturates to
     `±65504` instead of overflowing to `±Inf`.
   - `PORT_METAL41_SPIRV`: explicit offline targets (`PORT_SHADER_TARGET`, default
     `macos-27.0`) use `-std=metal4.1` from OS 27 and `-std=metal4.0` below it, because Apple's
     driver silently raises an older 4.1 deployment to 27. `0` (or `PORT_METAL41=0`) pins 4.0.
     The flags are part of the cache namespace, so both variants can coexist. The legacy
     SPIR-V/WGSL CLI helpers still default to `metal3.1` and use 4.1 only when set to `1`.

---

## 3. CLI & Prewarming

- **Universal shader & Metal 4 PSO prewarming (`port-factory` / `port-runner`):**
  ```sh
  cargo opsdb -- shader-inspect path/to/shader.dxil
  cargo opsdb -- shader-convert path/to/shader.spv --msl-out out.metal --out out.metallib
  cargo opsdb -- precompile-shaders /path/to/game/

  # Inspect, offline-prewarm into MTL4Archive, and verify 100% archive-only cache hits
  cargo opsdb -- pso-prewarm --manifest games/<id>/game.toml --verify
  cargo opsdb -- pso-prewarm --pso-manifest /path/to/pso_manifest --export-bundle out/apps/Game.app --verify
  cargo opsdb -- pso-prewarm --pso-manifest /path/to/pso_manifest --verify-only --json
  cargo opsdb -- aot-prewarm --manifest games/<id>/game.toml --game-dir /path/to/game --with-pso-prewarm --verify
  cargo runner -- --prewarm-shaders --pso-manifest /path/to/pso_manifest --verify-pso-cache --json
  ```
- **Alan Wake 2 `.binrfx` corpus prewarming (`dxil-metal --features tools`):**
  ```sh
  cargo run --release -p dxil-metal --features tools --bin dxil-metal -- prewarm [--manifest]
  ```
- **Build `libdxilconv.dylib` & test fixtures:** see [crates/dxil-metal/tools/README.md](../crates/dxil-metal/tools/README.md).

---

### Limit background work

`PORT_PREWARM_SHADER_THREADS=2` limits stage and pipeline prewarming and
caps the warm archive loader at two workers. The background loader also
keeps its existing hardware limit of at most four. Setting the variable
above that limit cannot make background hydration more aggressive.
Zero or an unset variable keeps automatic sizing. An explicit foreground
`--jobs` setting takes precedence for that command.

### Test grouped threadgroup transfers

The DXIL compute pass `experimental-shared-vectors` is off by default.
It can emit a single Metal `uint4` access for four ordered, aligned words
of threadgroup memory. The pass preserves wrapping byte offsets and the
original bounds check. It drops address calculations only after checking
all remaining uses. A partial record, a possible scalar alias, an atomic
access or an intervening synchronization prevents grouping that array.
The pass does not require fast math.

```sh
cargo test --locked -p dxil-metal --lib --features experimental-shared-vectors \
  --target aarch64-apple-darwin -- shared_vectors --test-threads=1
cargo test --locked -p dxil-metal --lib --features experimental-shared-vectors \
  --target aarch64-apple-darwin -- shared_vectors --ignored --test-threads=1
```

The second command needs a physical GPU and the reference converter.
Both the native and reference kernels exchange words between lanes and
check the output and guard region against a CPU calculation. Repeat with
the feature disabled. For a workload comparison, build each variant into
a fresh destination and confirm that their compiler namespaces differ.
Use the original dispatch inputs for correctness, then run the
[measurement procedure](../crates/d3d12-replay/MEASUREMENT.md). Compiling
additional entry points does not establish output parity.

### Verify standalone requests that share an input

A sealed package can contain many requests that use one original shader
with different root signatures. During the request pass the verifier
keeps one input at a time. It uses the checked content hash, conversion
flags and parsed Direct3D header for that input. Every alias still has to
match its own request, stage and typed binding contract. The inventory
walk rechecks the raw hashes of the records, inputs and serialized root
signatures, including files whose canonical request hashes differ from
their stored representation. It refuses files that change between reads.

The [offline comparison](../crates/d3d12-replay/README.md#compare-standalone-libraries)
uses the same verification pass to explain differences between compiler
versions. It builds request and library maps only when requested. Keep
standalone coverage, linked recipes and physical pipeline hits separate.

### Retire an archive only when its replacement is complete

The `M4IX` v2 sidecar covers the archive length, typed pipeline keys and
a flag indicating whether any pipeline lacked a key. The checksum covers
the flag too. A nonempty list can omit unkeyed pipelines. Only a fully
keyed, nonempty index is eligible for compaction. Under the publication
lock the cache rereads that index and checks every key against verified
replacement archives before retiring the old file.

Existing v1 indexes still accelerate lookup. Their writers did not record
the flag, so compaction retains those archives. A missing or unreadable
sidecar also protects an archive from compaction. Inspect cache membership
with [the recipe key report](../crates/d3d12-replay/README.md#explain-device-pipeline-counts)
and use archive-only replay to verify execution on the destination.

## 4. Benchmark Validation (Alan Wake 2 Corpus)

The [lighting compute study](COMPUTE_FILTERS.md) reproduces control-flow
counts for original compute recipes. It distinguishes exact hardware texel
reads from linear filtering and compares native and recorded readbacks.

The [fragment performance study](FRAGMENT_PERFORMANCE.md) traces two
original mesh pipelines from DXIL through AIR and M3 Ultra readbacks.
It separates entry and module branch counts, paired draw timings,
visibility experiments and the conditions for changing defaults.

Alan Wake 2's shader corpus is the main stress test for `dxil-metal` and `d3d12-metal`:

- **Historical MSC conversion:** **5,052 / 5,052 (100%)** shaders across all 153 `.binrfx` bundles and PE
  binaries convert cleanly (including SM 6.8/6.9 raygen lowering and SM 5.0 BinkGPU shaders via
  `libdxilconv`).
- **Active Apple Silicon GPU PSO compilation (`crates/d3d12-metal/tests/gpu_rfx_psos.rs`):**
  **3,311 / 3,311 (100%)** active shader exports (**3,216** unique compiled keys; Wave64-only
  permutations and SM 6.9 SER raygens are intentionally skipped because `caps.rs` caps
  `HighestShaderModel` at `0x66`) compile on the Metal 4 GPU compiler with **0 failures**:
  - 1,895 Compute PSOs
  - 152 Vertex PSOs
  - 41 Mesh PSOs
  - 576 Fragment PSOs (with `ISG1`/`ISGN`-matched vertex stubs and function-constant specialization)
  - 552 DXR Library exports
- **DXR StateObjects (`crates/d3d12-metal/tests/gpu_dispatch_rays.rs`):** 19 DXR `StateObject`
  pipelines (61 shader identifiers) and 28 `RayQuery` compute PSOs across all 24 `rt_*.binrfx`
  bundles compile and run on Metal 4.
