# What comes next

This is the short list of outcomes. [Open tasks](TODOS.md) owns individual work, [Status](STATUS.md) owns current evidence, and [the milestone record](history/WHATS_NEXT.md) preserves past gates.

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
- `APPLY CHANGES` confirmation modal still ignores `live-ctl moveto`/`click` (`diff=0.00` across
  `3` attempts / `5` clicks; keyboard `left`+`space` works). `live-ctl click` now toggles
  `FSR 3.1.4 -> DLSS` on the `DISPLAY` `<` arrow (`1e2efaad2`, zero keys), and `live-ctl moveto`
  hover passes on both startup screens (`SELECT PROFILE`, `CONTINUE GAME`) and the pause menu.
- *(Closed in Wave 36 `1e2efaad2`: cross-restart `DLSS` persistence via `<drive_c>/user.reg` now
  boots Run 2 directly into `DLAA` + `DLSS`, and `PORT_NATIVE_ADMISSION` was removed from
  `games/spider-man-2/game.toml` [marked `[legacy no-op]` in `knobs_data.blood`; `5 from
  game.toml`].)*

## 4. Graphics & runtime gaps

- Remaining DXR gaps (inline ray query, live DXR 1.0/1.1, GPU-indirect
  `ExecuteIndirect(DispatchRays)` from `DEFAULT`-heap buffers, live & replay `EXISTING_COLLECTION`
  `pExports` filter/rename, and `d3d12-replay` SBT local-root `.Descriptor`/`.DescriptorTable`
  relocation + `DEFAULT`-heap indirect replay are all wired; `PORT_DXR=1`):
  - GPU-indirect `DispatchRays` caps: `max_command_count <= 4096`, `va_ranges <= 65_536`,
    non-DXIL-linked state object → `E_NOTIMPL`, and `RT_FAULT_INDIRECT_SBT_OVERFLOW` on pool
    overflow.
  - Offline `d3d12-replay` DXR keeps legacy header-only trace ops `18`/`19` and `DEFAULT` arg +
    local-root `.Descriptor`/`.DescriptorTable` honestly `.Unsupported` (plus optional shader-ID
    remap for non-ASPF traces and cross-adapter undersized scratch substitution).
  - `dxil-bind/ray.blood:231,234,237` still rejects shader-referenced local-root
    `TypedBuffer`/`AccelerationStructure`/textures/samplers.
- `d3d12-replay` specialist CLI limits: all `5/5` modes (`--dispatch`, `--measure-dispatch`,
  `--nr-bench`, `--nr-parity`, `--nr-compare`) are now live; `--root-msc`/`--linear-msc` and
  guarded `PFCDSP` replay remain honestly unsupported, and the optional live `PORT_NR=1`
  post-upscale hook in `d3d12-extras`/`port-runner` is intentionally not wired (no shipping game
  distributes OpenDLSS-NR weights).
- Keep the triaged `926` `EXCEPTION_WINE_STUB` entries (`826` named + `100` anonymous across `86`
  DLLs; `0` hits across `116` PEs / `21,572` imports of AW2/SM2/Overwatch, `0` functional calls in
  `tests/guest-corpus/`; `871` honestly stubs, `27` retail failure-only, `8` cross-DLL collisions,
  `20` narrow wrapper candidates) demand-driven.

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
  hosted `xcode-27` CI passed on `2fc529e5f` in run `52570988693`, on `4070beb64` in run
  `52473430775`, and earlier in run `52451997466`;
  see [GPU CI](GPU_CI.md)).
- Track upstream `Ffi.ios` support in Blood (still absent in `0.0.26`; `scripts/build_ios_staticlibs.sh`
  remains required).
- Repeat the [offline shader readbacks](OFFLINE_SHADERS.md) on another GPU family (SPIR-V and WGSL
  conversion and dispatch passed on Apple Silicon).

[Status](STATUS.md) · [Engineering backlog](TODOS.md) · [Prerequisites](WHATS_NEEDED.md) · [End goal](END_GOAL.md)
