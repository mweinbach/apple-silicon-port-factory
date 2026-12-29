# What's next

## Current milestone (completed)

- **Blood `0.0.26` cutover complete:** The `317`-package `blood/` workspace is the sole active
  runtime; the legacy Rust workspace, bespoke `aw2-game`/`aw2-data`, Rust-only tooling, and large
  Alan Wake 2 Git LFS tables are archived on the immutable `legacy-rust` branch
  (`archive/legacy-rust` tag).
- **Second offline game past menus (Marvel's Spider-Man 2):** Playable in live Brooklyn gameplay
  and active web-swinging on both universal `port-runner` and the packaged zero-`allow-jit`
  static-AOT `SpiderMan2.app` via `games/spider-man-2/game.toml`. Wave 30 fixed the `128x128` dark
  tiles and `FSR code = 3` / `0x80070057` failures (`dd6b8eb62`, `fc7cf0c2a`). Wave 34c
  (`c62946d9c`, `MTL_DEBUG_LAYER=1`) verified live Streamline UI `DLSS` + `dlss45_metal`:
  `UPSCALE METHOD -> DLSS` persisted after `ACCEPT` without reverting (`0x` `Failed to evaluate
  DLSS`, down from `203x`), `ConvertScreenToRenderRes: 1114x626 (min 640x360, max 1920x1080)`,
  `[dlss45] summary evals=3361`, `0/9` black tiles, and `0` `MTLDebug`/`AGX`/`BUSY`/
  `FSR, code = 3`/`0x80070057`.
- **Windows guest corpus:** `1,748/1,748` raw PASS on Blood `0.0.26` (`49922d9d3`, `--mode
  aot-only`: `57/57` core, `40/40` GPU `MTL_DEBUG_LAYER=1`, `1,651/1,651` Wine, `rt_jit=0`, `0`
  `MTLDebug`; `52/57` `aot-strict` core), with `nt_io_cancel` fixed (`325ca2457`, `100/100`) and
  `zero_profile498` passing with `busy=0` (`32230def2`).
- **Waves 32–34 runtime, CI & diagnostic hardening (`325ca2457..c62946d9c`):** `115` concurrent
  slot lookups converted (`SLOT_NT` `41`/`16` kept + `3` companion races, `SLOT_K32` `7`/`3` kept,
  `SLOT_REG`/`SLOT_CRT`/`SLOT_UGA` `67` [`3`/`1`/`63`]); hosted `xcode-27` CI green (`e77b1864b`,
  run `52451997466`); `4` `d3d12-extras` tests passing under `MTL_SHADER_VALIDATION=1`
  (`b9acc9283`, `37/37` on & off); obsolete `create_raytracing_pipeline()` stub retired
  (`406b92fbb`); `PORT_VSYNC` wired (`PORT_VSYNC > AW2_VSYNC > game.toml > true`) and
  `PsoBuildStats.{lib_wait_ns,lib_compile_ns}` split (`c1913e970`, `49922d9d3`); AW2 elevated
  `lib=` root cause resolved (`49922d9d3`: cold `1,173,076 ms` [`lib_w=327,007`, `lib_c=788,785`]
  → warm `138 ms` [`lib_w=0`, `lib_c=119`], `arc=1,126/1,158` [`97.24%`], confirming cold
  `MTLCompilerService` XPC compile + `CompileLimiter` wait, not a Blood regression); and `146 GiB`
  reclaimed from legacy Cargo `target/` (`re/ghidra/` preserved).

## 1. Real multi-API titles (D3D11 & Vulkan)

Direct3D 12 is now proven across two distinct engines (Alan Wake 2 and Spider-Man 2). The next
bring-up milestone is taking a shipping **D3D11** game and a shipping **Vulkan** game past menus
into interactive gameplay using only declarative `games/<id>/game.toml` manifests (keeping
`blood/packages/` game-agnostic; currently blocked on supplying local shipping D3D11 and Vulkan
Windows `.exe` installs):

1. Audit each legally owned offline install with `tools/opsdb.sh audit-game /path/to/game --json`
   to review unresolved imports, stubbed APIs, and instruction coverage.
2. Prewarm the manifest and boot with `--timeout-secs`, `--max-frames`, and `--report-json`,
   reproducing each real blocker as a redistributable fixture under `tests/guest-corpus/` and
   verifying on both live JIT and prewarmed AOT (`tools/opsdb.sh report-diff`).
3. Verify gameplay, input, audio, and save/quit/resume, then package with `steam-port` /
   `steam-convert`, run `bundle-verify`, relaunch cold from Finder, and record results in
   [Status](STATUS.md).

## 2. Alan Wake 2 playthrough

- Complete a full Return 0 and Chapter 1 playthrough on universal `port-runner`, exercising audio,
  input, window resize, and save/load. *(The Wave 28 elevated `lib=` compile time is resolved; see
  [Status](STATUS.md).)*

## 3. Spider-Man 2 polish

- Fix the unrelated pre-existing `SIGABRT` under `MTL_DEBUG_LAYER=1` on `QUIT TO MAIN MENU`
  (observed on Wave 34c Run 2 while still on `FSR 3.1.4`, `0` DLSS evals): `-[MTL4DebugCommandEncoder
  barrierAfterEncoderStages:beforeEncoderStages:visibilityOptions:]:213` (`afterEncoderStages`
  invalid combination for current encoder type).
- Audition live gameplay audio end-to-end (requires human auditioning).
- Remaining `games/spider-man-2/game.toml` knobs (`PORT_VSYNC` is wired in `49922d9d3`): wire
  `PORT_SHADER_PSO_OPT_V2` graphics-PSO `opt_noop_disable`
  (`win32-d3d12-com/{device.blood:582,pso_mesh_async.blood:505}`, deferred; MSC reflection retired)
  if needed; `PORT_NATIVE_ADMISSION` remains an unwired legacy no-op.
- Fix the `live-ctl` `moveto` hover quirk on `2` startup screens.

## 4. Graphics & runtime gaps

- Defer backend scaler creation to first evaluate/execute in
  `win32-gpu-vendor/nvidia.blood:454-487` (`SUPER_SAMPLING`/`RAY_RECONSTRUCTION`) and
  `xess.blood:502-570` (`xess_init_with_hook`), which still pass `0u32` formats at create/init time
  (matching `nvidia.blood:857-887` FG).
- Implement the remaining DXR gaps: `ExecuteIndirect(DispatchRays)` and offline `d3d12-replay` DXR
  (inline ray query and live DXR 1.0/1.1 `CreateStateObject` / `AddToStateObject` /
  `SetPipelineState1` / `DispatchRays` are wired via `d3d12-extras` → `d3d12-cmdlist` →
  `win32-d3d12-com`, gated behind `PORT_DXR=1` in `CheckFeatureSupport`).
- Triage the `27` remaining `BUSY` lines across `24` other passing Wine tests (`0` for
  `zero_profile498` / slot `0x75` after `32230def2`; see [Engineering backlog](TODOS.md)).
- Retire or triage the remaining `926` `EXCEPTION_WINE_STUB` entries (`826` named + `100`
  anonymous) as real workloads require them.
- Implement `OpenDLSS-NR` if needed (currently deferred beyond `5` numeric helpers).

## 5. iOS, Standalone ASPF release gates & CI

- Run signed `HelloProbe.app` on an unlocked physical USB iPhone (Step 5; re-checked at `1bbf145e2`
  on Blood `0.0.26`: `HelloProbe.app` `101M`, `0` `allow-jit`, `ios-verify` `9/9`,
  `codesign --verify` PASS, `port-factory ios-install` PASS `9.04s` on a paired physical iPhone
  [`iOS 27.4`]; launch remains blocked by `FBSOpenApplicationErrorDomain error 7 (Locked)`).
- Complete Step 1 with owned canaries, test live Overwatch with a running Steam client, and follow
  the [release checklist](RELEASE.md) for live storefronts, Developer ID signing, notarization,
  and Gatekeeper validation. Verify the default native build on a Mac with Xcode's Metal tools and
  no MSC; reserve `msc` and `prefer-native` for explicit [reference tests](SHADERS.md).
- Register a self-hosted high-RAM (`>= 64 GiB`) Apple Silicon runner for
  [`.github/workflows/gpu-e2e.yml`](../.github/workflows/gpu-e2e.yml) and
  [`.github/workflows/release.yml`](../.github/workflows/release.yml) (currently `0` registered;
  hosted `xcode-27` CI passed both jobs in run `52451997466`; see [GPU CI](GPU_CI.md)).
- Track upstream `Ffi.ios` support in Blood (still absent in `0.0.26`; `scripts/build_ios_staticlibs.sh`
  remains required).
- Repeat the [offline shader readbacks](OFFLINE_SHADERS.md) on another GPU family (SPIR-V and WGSL
  conversion and dispatch passed on Apple Silicon).

[Status](STATUS.md) · [Engineering backlog](TODOS.md) · [Prerequisites](WHATS_NEEDED.md) · [End goal](END_GOAL.md)
