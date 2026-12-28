---
name: shader-pipeline
description: Inspect, convert, debug, or extend the Blood shader compiler pipeline (blood/packages/dxil-*, native-dxil, native-dxbc, native-sm13, spirv-decode, spirv-msl, shader-*, pso-manifest), runtime D3DCompile/D3DReflect in win32-d3dcompiler, port-runner-cli async xcrun metal/metallib pool, Tier-1 compiler-specific .metallib disk cache, and Tier-2 MTL4Archive + PsoManifest cold-device prewarming. Use when fixing shader conversion errors, PSO cache misses/stutters, or shader format support.
---

# Shader Pipeline & 2-Tier PSO Caching (`blood/packages/dxil-*`, `native-*`, `shader-*`)

Hard rules: **never substitute game shaders**, **never emit fake `MTLB` bytes** when a toolchain is
missing, and **never rename `KeyHasher` cache domain tags** (`"dxil-metal/compile/v1"`,
`"dxil-metal/pso-manifest-digest/v1"`, `"port-factory/vulkan-program/v1"`) in `shader-types` or
`pso-manifest` (would invalidate on-disk `.metallib`/PSO caches). Keep `port-runner` and
`port-ios-host` `.Process`-free (`port-runner-cli` holds the macOS async `xcrun metal`/`metallib`
pool).

See [cache_and_formats.md](./references/cache_and_formats.md) for the complete 2-tier cache
directory layout, `win32-d3dcompiler` runtime HLSL compiler/reflector details, and host toolchain
paths.

## Architecture Overview

The native compiler is the default for macOS and iOS builds. Only explicit
`PORT_SHADER_COMPILER=msc` or `prefer-native` reference builds use MSC and,
for legacy FXC inputs, DXILConv. Never fall back to them in native mode.

| Input | Pipeline | Host Dependency |
|---|---|---|
| **Supported DXIL (SM 6.x)** | `llvm-bitcode` + `dxil-*` + `native-dxil` → MSL → `.metallib` | Xcode Metal tools |
| **Supported FXC DXBC (SM 4/5)** | `dxbc-core` + `native-dxbc` → MSL → `.metallib` | Xcode Metal tools |
| **Supported SM 1–3** | `native-sm13` → MSL → `.metallib` | Xcode Metal tools |
| **Runtime HLSL (`win32-d3dcompiler`, `hlsl-dxbc`)** | Pure-Blood `D3DPreprocess`, `D3DReflect`, and native SM 4.0/4.1/5.0 DXBC `D3DCompile[2]` / `D3DCompileFromFile` for supported VS/PS/GS/HS/DS/CS plus `rootsig_1_0`/`1_1` and embedded `[RootSignature]` (macOS & iOS when unsealed); optional DXC fallback on macOS for profiles/constructs outside the native subset | None for native subset; optional `libdxcompiler.dylib` (`DXC_DYLIB`, `~/.local/lib`, Homebrew) or `dxc` CLI (disabled by `PORT_HLSL_COMPILER=native`) |
| **SPIR-V (`.spv`)** | `spirv-decode` + `spirv-msl` → MSL → `xcrun -sdk macosx metal` + `metallib` | Offline `.metallib` needs Xcode Metal Toolchain. Live Vulkan uses `vulkan-*` by default (optional MoltenVK via `PORT_VULKAN_BACKEND=moltenvk`). |

### Key Cache & Pipeline Invariants
- **Tier 1 (`.aw2s` `.metallib` AIR)** uses target-specific compiler namespaces
  (`pf2-native-…`, `pf2-mixed-…` or legacy MSC `ir…`). Read-only bundled
  seeds use `PORT_SHADER_CACHE_FALLBACK`; writes go to `PORT_SHADER_CACHE` (`BackendKind::CacheOnly`
  on iOS).
- **Tier 2 (`MTL4Archive` `.mtl4a`):** Isolated per `(MTLDevice.name, macOS build)` under
  `PORT_PSO_CACHE`, flushed on `Present` and `ExitProcess`. **Never copy host `*.mtl4a` files into
  distributable `.app`/`.ipa` bundles.**
- **`PsoManifest` (`records.p2m`):** Portable GPU/OS-independent Compute/Graphics/Mesh PSO recipes
  (`blood/packages/pso-manifest/`) driving parallel cold-device prewarming on new Macs or
  macOS updates (`PORT_PREWARM_SHADERS=auto|force|0`, `--prewarm-shaders`).
- **Async compilation (`port-runner-cli`):** On macOS, `port-runner-cli` runs a non-blocking async
  `xcrun metal`/`metallib` worker pool with shutdown drain (disabled under
  `PORT_SHADER_BACKEND=cache-only`). The legacy Rust `dxil-metald` out-of-process daemon and `9`
  Rust-only offline shader-kit tools were retired to `legacy-rust`.
- **Function constants (`d3d12-pipeline`):** Wrap in `MTL4SpecializedFunctionDescriptor` whenever
  `reflection.needs_function_constants` is set.

## Everyday Commands

```sh
# Inspect, convert, or offline-precompile shaders from any file or game dir
tools/opsdb.sh shader-formats
tools/opsdb.sh shader-inspect path/to/shader.dxil
tools/opsdb.sh shader-convert path/to/shader.spv --msl-out out.metal --out out.metallib
tools/opsdb.sh precompile-shaders /path/to/Game/

# Cold-device parallel Tier-1 + Tier-2 Metal 4 PSO prewarm
./out/port-runner --manifest games/<id>/game.toml --game-dir /path/to/Game --prewarm-shaders

# Validate every shader & PSO inside a recorded D3D12 trace
./out/d3d12-replay out/d3d12.trace --shaders
```

## Debugging Shader Failures

1. **Inspect the container:** Run `tools/opsdb.sh shader-inspect <file>` (verifies `DXIL`, `RTS0`,
   `SFI0`, `PSV0`, `RDAT`, `ISG1`/`ISGN`, `OSG1`/`OSGN`, `SHEX`/`SHDR`, and MD5 checksum).
2. **Check the fixture corpus:** Tracked DXIL fixtures live under `tests/fixtures/` (`590` `.dxil`
   files total: `588` pass live Metal 4.0 compile + `2` intentional negative controls
   `split_sync.dxil` and `include_helpers.dxil`).
3. **Check root signatures, stage-in layouts & caps:** Check `dxil-bind`, `dxil-stages`,
   `d3d12-pipeline`, and `llvm-bitcode` / `dxil-parse`.

## Verification Checklist

Run sequentially from `blood/` with an isolated `BLOOD_DB` (one `packages/<name>` per call,
separate DB from `blood lint`):

```sh
(cd blood && for p in llvm-bitcode dxil-parse dxil-bind dxil-opt dxil-emit dxil-stages dxbc-core native-dxbc native-sm13 spirv-decode spirv-msl shader-hub shader-tools pso-manifest win32-d3dcompiler; do
  blood --db /tmp/aspf-shader-test test "packages/$p" || exit 1
done)
(cd blood && DXIL_REQUIRE_METAL=1 blood --db /tmp/aspf-shader-test test packages/native-dxil)
tools/opsdb.sh shader-formats --sync && tools/opsdb.sh doctor --repo .
```

See `docs/SHADERS.md` for background.
