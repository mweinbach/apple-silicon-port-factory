# Roadmap

This project moved through two eras: first proving we could run Alan Wake 2 natively on Apple
Silicon without Wine or D3DMetal, and then pulling the reusable machinery out into a universal
Windows-to-macOS port factory.

Every active milestone below has a concrete exit check.

Related docs: [End Goal](END_GOAL.md) · [What's Needed](WHATS_NEEDED.md) ·
[What's Next](WHATS_NEXT.md) · [ToDos](TODOS.md) · [Status](STATUS.md)

---

## Completed Foundation

### Phase 1 — Alan Wake 2 Bootstrap (M0–M3) ✅
- **M0 (Tooling):** Cargo workspace, `fndb` function database (`.pdata`, RTTI vftables,
  `__FUNCSIG__`), Ghidra headless scripts, pinned `third_party/` references.
- **M1 (PE Loader):** PE32+ mapping, relocations, imports & delay-loads, static TLS, TEB/PEB,
  reaching `WinMain` with all CRT constructors and worker threads alive.
- **M2 (Windowing & Input):** Cocoa main-thread `NSWindow` + `CAMetalLayer`, Win32 message pump,
  raw mouse/keyboard, XInput via GameController + CoreHaptics, DualSense via `IOHIDManager` +
  SetupDi.
- **M3 (Metal 4 First Frame):** Real fake-PE export directories for builtin DLLs, Metal 4 D3D12
  device/queues/fences/command lists/PSOs, DXIL → Metal Shader Converter + `MTL4Archive` cache,
  booting Alan Wake 2 through setup and rendering the 3D Main Menu.
- **DXR, Mesh & Audio:** DXR 1.1 BLAS/TLAS/RayQuery/`DispatchRays` and mesh shaders verified on
  GPU; WASAPI → CoreAudio shim verified sample-exact; `wwise-audio` native Wwise 2022.1 runtime
  implemented across 21 DSP plugins.

### Phase 2 — Universal Port Factory Extraction ✅ *(archived on `legacy-rust`)*
- Extracted the game-agnostic Rust core under `crates/`, the standalone `port-runner` binary,
  Metal-free `win32-rt`, D3D11/Vulkan support, and `games/<id>/game.toml` manifests.

### Phase 3 — Blood `0.0.25` Rewrite & Cutover ✅
- **Sole active runtime ([Blood workspace](ARCHITECTURE.md) packages):** Rewrote the universal runtime, `port-runner`,
  `port-runner-cli`, `port-ios-host`, `port-factory`, `d3d12-replay`, `x86-*`, `win32-*` (`19`
  Stage-3 `staticlib` domain shards), `d3d12-*`, `vulkan-*`, `dxil-*` / `native-*`, `cubin-metal`,
  `dlss45-metal`, and `wwise-*` in Blood `0.0.25` (now targeting Blood `0.0.26`).
- **Legacy Rust archive:** Preserved the final intact Rust workspace, `aw2-game`/`aw2-data`,
  Rust-only shader-kit tools, and large Alan Wake 2 Git LFS tables on the deletion-protected
  `legacy-rust` branch and `archive/legacy-rust` tag. Relocated shader fixtures to
  `tests/fixtures/`, the Windows guest corpus to `tests/guest-corpus/`, and MoltenVK build/patch
  scripts to `tools/moltenvk/`.

---

## Active Tracks

### Track A — Real Multi-Game Bring-Up (Universal `port-runner`)
Proving the universal runtime on real Windows games beyond Alan Wake 2 using only `game.toml`,
offline `.aot` prewarming, and general Win32/graphics fixes.

- Bring up at least one non-Northlight D3D12 title *(satisfied: Marvel's Spider-Man 2 reaches live
  Brooklyn gameplay and web-swinging on both `port-runner` and packaged static-AOT
  `SpiderMan2.app` via `games/spider-man-2/game.toml`)*, plus one shipping D3D11 title and one
  shipping Vulkan title *(both still remaining)* through `port-runner --manifest games/<id>/game.toml`.
- Close real Win32 / UCRT / COM / DirectInput / Steam API gaps discovered during bring-up, adding
  unit tests and updating `db/win32_apis.tsv` / generated tables as we go.
- Harden `blood/packages/x86-*`'s ARM64 block JIT and `.aot` cache for common Windows idioms
  (AVX2/FMA patterns, indirect jump tables, TLS/SEH edge cases, dynamic codegen hooks).
- **Exit:** Three distinct APIs/engines (D3D12 — satisfied by Alan Wake 2 and Spider-Man 2 — plus
  D3D11 and Vulkan remaining) boot to rendered gameplay frames on `port-runner` with zero
  game-specific code in `blood/packages/`.

### Track B — Graphics & Upscaling Hardening (`d3d12-*`, `win32-d3d11`, `vulkan-*`, `dxil-*` / `native-*`)
- **D3D11:** Exercise deferred contexts, dynamic constant buffers, mip generation, cubemaps,
  depth/stencil edge cases, and SM 4/5 shader variants on real D3D11 games; add GPU tests for each
  bug fixed.
- **Vulkan:** Test `win32-vulkan` and the default native `vulkan-*` Metal 4 backend (plus optional
  MoltenVK via `PORT_VULKAN_BACKEND=moltenvk` / `libMoltenVK.dylib`) end-to-end with a shipping
  Vulkan app (swapchain resize, validation-clean surface creation, dynamic proc lookup).
- **D3D12 & MetalFX:** Verify `MTL4FXSpatialScaler` on live upscaling workloads (including FSR /
  DLSS / XeSS input/output resource patterns), expand temporal upscaling evaluation if MetalFX
  temporal inputs (depth + motion vectors + jitter) are available cleanly, and keep barrier
  coalescing sound across all engines.
- **Shaders:** Expand native DXIL/DXBC/SM 1–3/SPIR-V coverage, wire the remaining DXR gaps
  (`ExecuteIndirect(DispatchRays)` and `d3d12-replay` DXR; live DXR 1.0/1.1 `CreateStateObject` /
  `AddToStateObject` / `SetPipelineState1` / `DispatchRays` is wired via `d3d12-extras` →
  `d3d12-cmdlist` → `win32-d3d12-com`, gated behind `PORT_DXR=1` in `CheckFeatureSupport`), and
  smooth out `port-runner-cli`'s async `xcrun metal`/`metallib` worker pool.
- **Exit:** Zero Metal validation layer errors across all D3D12, D3D11, and MetalFX GPU tests,
  plus verified live Vulkan rendering.

### Track C — Packaging & Developer Experience (`port-factory`)
- Make `tools/opsdb.sh steam-convert <game> --format app` produce a reliable self-contained macOS
  `.app` bundle (with `port-runner`, `game.toml`, and prewarmed `AotCache` / `ShaderCache`; the
  legacy `dxil-metald` daemon and `port-game-launcher` are retired).
- Keep `tools/opsdb.sh doctor --repo .` catching stale `db/*.tsv` files or broken assumptions early.
- **Exit:** One command converts an installed Windows game directory into a double-clickable `.app`
  that boots straight into prewarmed ARM64 code.

### Track D — Alan Wake 2 Playable Slice (`games/alan-wake-2/`)
- Recheck the Cauldron Lake terrain fix during the full Return 0 playthrough.
- Play through Return 0 and Chapter 1 start-to-finish on native ARM64 with MetalFX upscaling and
  either CoreAudio WASAPI or `AW2_AUDIO=native`, with save/load working cleanly under `~/Translator`.
- Retire remaining A3/A4 audio parity rough edges documented in [docs/AUDIO.md](AUDIO.md) as needed
  for clean gameplay audio.
- **Exit:** First chapter playable start-to-finish on native ARM64 with audio, input, and saves
  intact.
