# Shader Caches, `win32-d3dcompiler` & Toolchain Reference

## 1. Two-Tier Cache + `PsoManifest` Directory Layout

| Layer | Env Var (Writable / Read-Only Seed) | Default Location | Portability & Contents |
|---|---|---|---|
| **Tier 1 (`.metallib` AIR)** | `PORT_SHADER_CACHE` / `PORT_SHADER_CACHE_FALLBACK` | `~/Translator/ShaderCache/<namespace>/` | Use the exact target and compiler namespace. Only legacy MSC uses `irX.Y.Z-uuid-<LC_UUID>`. iOS uses `BackendKind::CacheOnly`. |
| **Tier 2 (`MTL4Archive` AGX)** | `PORT_PSO_CACHE` (`AW2_PSO_CACHE`) | `<shader cache>/pso/<gpu>-<hash(MTLDevice.name \| macOS build)>/` | **Host-specific AGX machine code — NEVER bundle `*.mtl4a` into `.app`/`.ipa`!** Flushed periodically on D3D12/D3D11 `Present` and guaranteed on `ExitProcess`. Corrupt archives auto-recover. |
| **PSO Recipes (`records.p2m`)** | `PORT_PSO_MANIFEST` / `PORT_PSO_MANIFEST_FALLBACK` | `<pso cache>/pso_manifest/records.p2m` | **Portable GPU/OS-independent Compute/Graphics/Mesh PSO recipes** (`blood/packages/pso-manifest/`). Drives parallel cold-device prewarming (`PORT_PREWARM_SHADERS=auto\|force\|0` or `--prewarm-shaders`) with a native AppKit progress window on interactive cold launches. |

## 2. Runtime HLSL Compilation & Reflection (`blood/packages/win32-d3dcompiler`, `hlsl-dxbc`)

Games that compile or reflect shaders at runtime call `d3dcompiler_47.dll` (also aliased for `_43`
and `_46`), implemented natively in Blood (works on macOS & iOS):

- **`D3DReflect` (pure Blood, macOS & iOS):** Parses `RDEF` (SM 4.x, 5.0 `RD11`, 5.1 `0x25441313`
  with `Space`/`uID`), `ISGN`/`ISG1`, `OSGN`/`OSG5`/`OSG1`, `PCSG`/`PSG1`, FXC `STAT`, `SHEX`/`SHDR`,
  `SFI0`, and `DXIL`/`PSV0`/`RDAT`. Implements ABI-accurate `ID3D12ShaderReflection` &
  `ID3D11ShaderReflection` (including `d3dcompiler_43` vs `47` struct sizing) and Windows-compatible
  invalid sentinel objects (`GetDesc` → `E_FAIL`).
- **`D3DPreprocess` (pure Blood):** Line splicing, comments, `#define`/`#undef`, `#if`/`#elif`
  expressions, `#pragma once`, `#error`, guest `ID3DInclude::Open`/`Close` callbacks (via
  `call_guest8`), and `D3D_COMPILE_STANDARD_FILE_INCLUDE`.
- **`D3DCompile` / `D3DCompile2`:** Preprocesses HLSL, auto-upgrades SM 4/5 targets (`vs_5_0`, etc.)
  to SM 6.0 for DXC, and on macOS dynamically loads `libdxcompiler.dylib` (`DXC_DYLIB`,
  `~/.local/lib/libdxcompiler.dylib`, Homebrew) via `IDxcCompiler3` (with `dxc` CLI fallback), then
  re-signs DXBC+DXIL containers with retail MD5 and returns real diagnostic `ID3DBlob`s.
- **`D3DGetBlobPart` / `D3DSetBlobPart` / `D3DStripShader` / `D3DDisassemble`:** Full part
  extraction/replacement with retail MD5 re-signing and structured disassembly text.

## 3. Async Compilation Pool (`blood/packages/port-runner-cli`)

`port-runner` and `port-ios-host` stay strictly `.Process`-free for iOS sandbox safety. On macOS,
`port-runner-cli` wraps `port-runner` and runs a non-blocking async `xcrun metal`/`metallib`
worker pool with shutdown drain (disabled under `PORT_SHADER_BACKEND=cache-only`). The legacy Rust
out-of-process `dxil-metald` daemon was retired to `legacy-rust`.

## 4. Converter & Toolchain Setup

| Tool | Install / Build Command | Override Env Var |
|---|---|---|
| Optional reference Metal Shader Converter 4.0.1 (`libmetalirconverter.dylib`) | `./scripts/install_metal_shader_converter.sh` (`~/.local/opt/metal-shaderconverter`) | `METAL_IRCONVERTER_DYLIB` |
| Optional reference FXC SM 4/5 → DXIL (`libdxilconv.dylib`) | Archived helper on `legacy-rust:crates/dxil-metal/tools/dxilconv/` | `AW2_DXILCONV` |
| Optional DXC (`libdxcompiler.dylib`, runtime `D3DCompile` fallback outside native SM 4/5 + `rootsig_1_0`/`1_1` subset & `ID3D11Linker`) | Built alongside DirectXShaderCompiler or Homebrew (disabled by `PORT_HLSL_COMPILER=native`) | `DXC_DYLIB` |
| Xcode Metal Toolchain (offline SPIR-V/WGSL → `.metallib`) | `xcodebuild -downloadComponent MetalToolchain` | — |
