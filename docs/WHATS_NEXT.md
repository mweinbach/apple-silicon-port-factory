# What's next

## Current milestone (completed)

- **Blood `0.0.26` cutover complete:** The `317`-package `blood/` workspace is the sole active
  runtime; the legacy Rust workspace, bespoke `aw2-game`/`aw2-data`, Rust-only tooling, and large
  Alan Wake 2 Git LFS tables are archived on the immutable `legacy-rust` branch
  (`archive/legacy-rust` tag).
- **Second offline game past menus (Marvel's Spider-Man 2):** Playable in live Brooklyn gameplay
  and active web-swinging on both universal `port-runner` and the packaged zero-`allow-jit`
  static-AOT `SpiderMan2.app` via `games/spider-man-2/game.toml`. Wave 30 fixed the `128x128` dark
  tiles and `FSR code = 3` / `0x80070057` failures (`dd6b8eb62`, `fc7cf0c2a`), verified on Blood
  `0.0.26` (`325ca2457`, `0/15` black tiles, `0` `MTLDebug` under `MTL_DEBUG_LAYER=1`).
- **Windows guest corpus:** `1,748/1,748` passing on Blood `0.0.26`.

## 1. Real multi-API titles (D3D11 & Vulkan)

Direct3D 12 is now proven across two distinct engines (Alan Wake 2 and Spider-Man 2). The next
bring-up milestone is taking a shipping **D3D11** game and a shipping **Vulkan** game past menus
into interactive gameplay using only declarative `games/<id>/game.toml` manifests (keeping
`blood/packages/` game-agnostic):

1. Audit each legally owned offline install with `tools/opsdb.sh audit-game /path/to/game --json`
   to review unresolved imports, stubbed APIs, and instruction coverage.
2. Prewarm the manifest and boot with `--timeout-secs`, `--max-frames`, and `--report-json`,
   reproducing each real blocker as a redistributable fixture under `tests/guest-corpus/` and
   verifying on both live JIT and prewarmed AOT (`tools/opsdb.sh report-diff`).
3. Verify gameplay, input, audio, and save/quit/resume, then package with `steam-port` /
   `steam-convert`, run `bundle-verify`, relaunch cold from Finder, and record results in
   [Status](STATUS.md).

## 2. Alan Wake 2 playthrough & compile-time diagnosis

- Complete a full Return 0 and Chapter 1 playthrough on universal `port-runner`, exercising audio,
  input, window resize, and save/load.
- Diagnose the elevated `lib` compile time observed on universal `19/19` Alan Wake 2 runs
  (`366.5s` / `833.9s` vs. `204 ms` / `169 ms` on AW2-pruned `2/19`; see [Status](STATUS.md)).

## 3. Spider-Man 2 polish

- Run a live `PORT_DLSS=1 PORT_DLSS45=1` evaluation with real `nvngx_dlss*.dll` and in-game DLSS
  enabled (saved settings previously stayed on `FSR`/`None` with `sl.interposer.dll` builtin in
  `games/spider-man-2/game.toml`).
- Audition live gameplay audio end-to-end.
- Resolve the 3 remaining unwired `games/spider-man-2/game.toml` knobs (`PORT_VSYNC`,
  `PORT_NATIVE_ADMISSION`, `PORT_SHADER_PSO_OPT_V2`).
- Fix the `live-ctl` `moveto` hover quirk on startup screens.

## 4. Graphics & runtime gaps

- Implement the remaining DXR gaps: `ExecuteIndirect(DispatchRays)` and offline `d3d12-replay` DXR
  (inline ray query and live DXR 1.0/1.1 `CreateStateObject` / `AddToStateObject` /
  `SetPipelineState1` / `DispatchRays` are wired via `d3d12-extras` → `d3d12-cmdlist` →
  `win32-d3d12-com`, gated behind `PORT_DXR=1` in `CheckFeatureSupport`).
- Retire or triage the remaining `926` `EXCEPTION_WINE_STUB` entries (`826` named + `100`
  anonymous) as real workloads require them.
- Implement `OpenDLSS-NR` if needed (currently deferred beyond `5` numeric helpers).
- Address the `4` `d3d12-extras` tests hitting the `indirect_icb.blood:811` guard under
  `MTL_SHADER_VALIDATION=1` (`inheritBuffers = true` requirement on `MTLIndirectCommandBuffer`).

## 5. iOS, Standalone ASPF release gates & CI

- Run signed `HelloProbe.app` on an unlocked physical USB iPhone (Step 5; previous deploy
  installed cleanly, with launch blocked by the lock screen).
- Complete Step 1 with owned canaries, test live Overwatch with a running Steam client, and follow
  the [release checklist](RELEASE.md) for live storefronts, Developer ID signing, notarization,
  and Gatekeeper validation. Verify the default native build on a Mac with Xcode's Metal tools and
  no MSC; reserve `msc` and `prefer-native` for explicit [reference tests](SHADERS.md).
- Register a self-hosted high-RAM (`>= 64 GiB`) Apple Silicon runner for
  [`.github/workflows/gpu-e2e.yml`](../.github/workflows/gpu-e2e.yml) and
  [`.github/workflows/release.yml`](../.github/workflows/release.yml) (see [GPU CI](GPU_CI.md)).
- Repeat the [offline shader readbacks](OFFLINE_SHADERS.md) on another GPU family (SPIR-V and WGSL
  conversion and dispatch passed on Apple Silicon).

[Status](STATUS.md) · [Engineering backlog](TODOS.md) · [Prerequisites](WHATS_NEEDED.md) · [End goal](END_GOAL.md)
