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
  `FSR, code = 3`/`0x80070057`. Wave 35 (`389ea1bd2`, `MTL_DEBUG_LAYER=1`,
  `PORT_DLSS=1 PORT_DLSS45=1`, `PORT_SHADER_PSO_OPT_V2=true`) verified `live-ctl moveto` hover on
  both startup screens (`SELECT PROFILE`, `CONTINUE GAME`) and the pause menu (`06b20da16`),
  in-session `DLSS` `APPLY->ACCEPT` persistence (`0x` `Failed to evaluate DLSS`, `0/9` black tiles
  across both runs, `18/18` gameplay frames, `[dlss45] summary evals=9369` cold / `3197` warm),
  and clean `QUIT TO MAIN MENU` on **both** `FSR` and `DLSS` (`0` `SIGABRT`, `0`
  `MTL4DebugCommandEncoder` assertion, `rc=0`; `b3b477165`).
- **Windows guest corpus:** `1,748/1,748` PASS on Blood `0.0.26` (`c88eed003`, verified on source
  commit `90149205b`, `--mode aot-only`: `57/57` core, `40/40` GPU `MTL_DEBUG_LAYER=1` `0`
  `MTLDebug`, `1,651/1,651` Wine with **`0` `BUSY` lines / `0` tests** via per-PID stderr tee,
  down from `27`; `rt_jit=0`; `52/57` `aot-strict` core).
- **Wave 35 GPU, DXR, runtime & Wine `BUSY` closure (`4070beb64..c88eed003`, `12` commits):**
  deferred NGX SR/RR and XeSS scaler creation to first evaluate/execute with 4-format
  `resource_dxgi_format`, spatial fallback, and honest `E_INVALIDARG` (`d1a91adad`); implemented
  CPU-expanded `ExecuteIndirect(DispatchRays)` (`2abe27b80`, `092efebe2`); fixed Metal 4
  render-encoder intra-pass barrier TBDR stage validation by splitting passes on
  `STAGE_FRAGMENT`/`STAGE_TILE` writes across `d3d12-cmdlist`, `vulkan-pipeline`, and `vulkan-ext`
  (`b3b477165`, `092efebe2`); wired `PORT_SHADER_PSO_OPT_V2` (`opt_noop_disable`), fixed
  `live-ctl moveto`, and guarded `clang` LTO in `scripts/build_port_runner.sh` (`06b20da16`);
  wired offline `d3d12-replay` DXR + `trace-format` ops `115`/`116` emission (`53101f2d7`,
  `54b60f8ff`); leased all `25` distinct Wine `BUSY` VAs (`27` lines across `24` tests, `18`
  leaves, `9` shards; `9eef7f80e`, `368713d58`, `5fe8d9df6`, `389ea1bd2`); and propagated caller
  frames into `port-runner/ext_cold.blood` (fixing `wine:zero_nsc234`), leased the
  `win32-t3-mf-codecs-3` EVR presenter/mixer (clearing the final `3` secondary `BUSY` lines in
  `zero_mf182`), and switched `scripts/build_port_runner.sh` to `CLOCK_MONOTONIC` ns + a
  `clang`-only `mktemp -d` shim (`c88eed003`). Hosted `xcode-27` CI passed on `4070beb64` (run
  `52473430775`).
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

- Audition live gameplay audio end-to-end (requires human auditioning).
- Confirmation modals (`APPLY CHANGES` / `QUIT TO MAIN MENU?`) still need keyboard `left`+`space`
  (one mouse click on `APPLY CHANGES` did not dismiss it; `live-ctl moveto` hover itself now passes
  on both startup screens [`SELECT PROFILE`, `CONTINUE GAME`] and the pause menu via `06b20da16`).
- Check cross-restart `DLSS` persistence: in Wave 35 Run 2, a fresh restart logged `FSR` at startup
  before switching back to `DLSS`, even though `prefs-autosave.save` changed hash in-session
  (`DLSS` `APPLY->ACCEPT` persists in-session without reverting).
- `PORT_NATIVE_ADMISSION` remains an unwired legacy no-op (kept in `games/spider-man-2/game.toml`
  for `manifest_tests` `len == 6`; `PORT_VSYNC` is wired in `49922d9d3` and
  `PORT_SHADER_PSO_OPT_V2` is wired in `06b20da16`). *(The `QUIT TO MAIN MENU`
  `MTL4DebugCommandEncoder` `SIGABRT` under `MTL_DEBUG_LAYER=1` is fixed in `b3b477165`.)*

## 4. Graphics & runtime gaps

- Remaining DXR gaps (inline ray query and live DXR 1.0/1.1 `CreateStateObject` /
  `AddToStateObject` / `SetPipelineState1` / `DispatchRays` are gated behind `PORT_DXR=1`;
  CPU-accessible `ExecuteIndirect(DispatchRays)` and offline `d3d12-replay` DXR landed in Wave 35):
  - `ExecuteIndirect(DispatchRays)` on non-CPU-accessible `DEFAULT` arg/count buffers returns
    `E_NOTIMPL` / `BRIDGE_DISPATCH_RAYS_INDIRECT` (`MacOSX27.3.sdk` Metal 4 lacks a native indirect
    `dispatchRays`/ICB selector).
  - Offline `d3d12-replay` DXR keeps legacy header-only ops `18`/`19`, SBT local-root
    `.Descriptor`/`.DescriptorTable`, and `EXISTING_COLLECTION` non-empty `pExports` filter/rename
    honestly `.Unsupported` (plus optional shader-ID remap for non-ASPF traces and cross-adapter
    undersized scratch substitution).
- Retire or triage the remaining `926` `EXCEPTION_WINE_STUB` entries (`826` named + `100`
  anonymous) as real workloads require them.
- Implement `OpenDLSS-NR` (currently deferred beyond `5` numeric helpers) and the `5` specialist
  `d3d12-replay` flags (`--dispatch`, `--measure-dispatch`, `--nr-bench`, `--nr-parity`,
  `--nr-compare`, currently exiting `2`) if needed.

## 5. iOS, Standalone ASPF release gates & CI

- Run signed `HelloProbe.app` on an unlocked physical USB iPhone (Step 5; re-checked at `1bbf145e2`
  on Blood `0.0.26`: `HelloProbe.app` `101M`, `0` `allow-jit`, `ios-verify` `9/9`,
  `codesign --verify` PASS, `port-factory ios-install` PASS `9.04s` on a paired physical iPhone
  [`iOS 27.4`]; launch remains blocked by `FBSOpenApplicationErrorDomain error 7 (Locked)`; at
  `389ea1bd2`, read-only `devicectl` showed `0` connected/unlocked physical iOS devices, so the
  iOS build and launch were skipped).
- Complete Step 1 with owned canaries, test live Overwatch with a running Steam client, and follow
  the [release checklist](RELEASE.md) for live storefronts, Developer ID signing, notarization,
  and Gatekeeper validation. Verify the default native build on a Mac with Xcode's Metal tools and
  no MSC; reserve `msc` and `prefer-native` for explicit [reference tests](SHADERS.md).
- Register a self-hosted high-RAM (`>= 64 GiB`) Apple Silicon runner for
  [`.github/workflows/gpu-e2e.yml`](../.github/workflows/gpu-e2e.yml) and
  [`.github/workflows/release.yml`](../.github/workflows/release.yml) (currently `0` registered;
  hosted `xcode-27` CI passed on `4070beb64` in run `52473430775` and earlier in run `52451997466`;
  see [GPU CI](GPU_CI.md)).
- Track upstream `Ffi.ios` support in Blood (still absent in `0.0.26`; `scripts/build_ios_staticlibs.sh`
  remains required).
- Repeat the [offline shader readbacks](OFFLINE_SHADERS.md) on another GPU family (SPIR-V and WGSL
  conversion and dispatch passed on Apple Silicon).

[Status](STATUS.md) · [Engineering backlog](TODOS.md) · [Prerequisites](WHATS_NEEDED.md) · [End goal](END_GOAL.md)
