# ToDos

Live engineering backlog for the port factory. Check items off as commits land, and link the
relevant Blood package/test when you add new ones. *(Historical checked items below may cite
pre-cutover `crates/` paths archived on the deletion-protected `legacy-rust` branch /
`archive/legacy-rust` tag.)*

Related docs: [What's Next](WHATS_NEXT.md) · [What's Needed](WHATS_NEEDED.md) ·
[End Goal](END_GOAL.md) · [Status](STATUS.md) · [Roadmap](ROADMAP.md)

---

## P0 — Immediate Priorities

- [x] Take a second offline single-player game past menus on both `port-runner` and the packaged
      app. Keep game-specific settings in its manifest. *(Blood `1a57147a2` `19/19`: **Spider-Man
      2** reached live Brooklyn gameplay + active web-swinging on both `port-runner` [`.Sync`
      `412.25s` / `2,313` presents / `rc=0` `live_ctl_quit`, and default `.Async`
      `MTL_DEBUG_LAYER=1` **`0` errors**: `216.25s` / **`1,228` presents** / `rc=0`,
      `1stPres=9,591 ms`, `pso_ok=6,312/err=0`, `arc_hits=6,277 + 33` mem = `99.97%`, `t1_comp=0`,
      `[dstorage]` `req=123,018 ok=123,018 fail=0 gd=3,585 tex=3,585`, **`MessageBoxW=2`**] and
      packaged zero-`allow-jit` static-AOT `SpiderMan2.app` [`1.1G`, `11` `libaot_*.dylib`,
      `305.32s`, **`2,091` presents**, **`runtime_jit_compiles=0`**, **`0` `allow-jit`**,
      `pso_ok=6,320/err=0`, **`MessageBoxW=2`**, `0` `MTLDebug`], with zero `games/` edits in Wave
      28. Honest caveats: headless verification did not audition live audio; the Wave 28
      `128x128` dark rectangular foreground blocks and transition-only `8× [NxUpscaler] Failed to
      evalulate FSR, code = 3` / `0x80070057` were fixed in Wave 30 (`dd6b8eb62`, `fc7cf0c2a`;
      `0/18` black tiles, `0` FSR `code = 3`, `0` `0x80070057`, `0` `MTLDebug` under
      `MTL_DEBUG_LAYER=1`); `live-ctl` `moveto` hover quirk on `2` startup screens was fixed in
      Wave 35 (`06b20da16`); at
      `c62946d9c` (Wave 34c, `MTL_DEBUG_LAYER=1`), `PORT_DLSS=1 PORT_DLSS45=1` ran live Streamline
      UI `DLSS` -> `dlss45_metal` through Brooklyn gameplay and web-swinging (`DLSS` persisted
      after `ACCEPT`, `0x` `Failed to evaluate DLSS`, `[dlss45] summary evals=3361`, `0/9` black
      tiles, `0` `MTLDebug`/`AGX`/`BUSY`/`FSR, code = 3`/`0x80070057`), and at `389ea1bd2` (Wave
      35, `PORT_SHADER_PSO_OPT_V2=true`, `MTL_DEBUG_LAYER=1`), `moveto` hover passed on both
      startup screens (`SELECT PROFILE`, `CONTINUE GAME`) and the pause menu, `DLSS` persisted
      in-session (`[dlss45] summary evals=9369` cold / `3197` warm, `0/9` black tiles, `18/18`
      frames), and `QUIT TO MAIN MENU` passed on both `FSR` and `DLSS` (`0` `SIGABRT`, `rc=0`); at
      `aa3119c38` (Wave 36, `MTL_DEBUG_LAYER=1`), `live-ctl click` toggled `FSR 3.1.4 -> DLSS` on
      the `DISPLAY` `<` arrow (zero keys), `user.reg` (`5,777` B, `6` keys, `157` values) persisted
      `"UpscaleMethod"=dword:00000003 -> dword:00000002`, and Run 2 fresh restart booted directly
      into `DLAA` + `DLSS` (`1114x626`, before loading `prefs-autosave.save`, `0/9` black tiles,
      `0` `Failed to evaluate DLSS`/`MTLDebug`/`AGX`/`BUSY`/`FSR, code = 3`/`0x80070057`/
      `SIGABRT`, `[dlss45] summary evals=2278`)
      [remaining items tracked in Wave 28 and Wave 36 follow-ups below]. Overwatch at `14c35655a` [`60s`, read-only, `--trace-exceptions`] reaches
      **`6,221,821,442` steps** [`45,319/45,319` exc, `subpage_av=457`, `0` crashes/stubs/
      unresolved/`BUSY`/`UNIMPLEMENTED`], matching Rust parity [`8bffc67af` `-v` confirmed
      `WinVerifyTrust("steam_api64.dll") -> hr=0x0`, `SteamAPI_Init(2357570)`, honest
      Steam-not-running `MessageBoxW`, and clean `ExitProcess(1)`]; proceeding further requires a
      live Steam client.)*
- [x] Report hangs before the first frame. The launch watchdog records heartbeats, thread
      activity and guest stacks. `pre_present_hang_e2e` checks a blocked guest and a healthy
      message pump. Fatal crash files include structured JSON and guest `.pdata` frames.

- [x] **First non-AW2 shipping game to rendered frame on `port-runner`:** **Overwatch 2**
      (`games/overwatch/game.toml`, Steam AppID `2357570`) now runs end-to-end on `port-runner` and
      inside its self-contained bundle `out/apps/Overwatch.app` (`15/15` `bundle-verify` PASS),
      rendering **420+ real 1080p Metal 4 frames** through the Blizzard Entertainment splash screen
      to the interactive **Overwatch 2 Login Screen** (`2.25.1.0`) with live 48 kHz CoreAudio,
      Metal 4 Geometry Shader emulation, pooled 4096-slot `MTL4CounterHeap` timestamp queries,
      `PORT_AOT=2` live AOT build/install (0 faults), live Schannel TLS 1.2 HTTPS, real CCD display
      config (`1920x1080 @ 60/1`), `CryptQueryObject`/`CryptMsgGetParam`/`CertFindCertificateInStore`,
      `GetSystemTimes`, `WSADuplicateSocket*`, `IAudioSessionManager2`, and dynamic arm64
      `steamclient.dylib` IPC bridging. *(Note: Blizzard's `Overwatch_loader.dll` Byfron anti-tamper
      watchdog still raises its periodic `0xc00000e5` termination at ~30–35s, which we do not
      bypass; next target is a playable single-player / offline Steam title for full end-to-end
      interactive gameplay.)*
- [x] **Live Windows Vulkan executable through `port-runner` (`crates/win32-rt/src/misc/vulkan_1.rs`, `crates/port-loader/tests/vulkan_e2e.rs`):**
      Real Windows x86-64 Vulkan PE `.exe` compiled via `zig cc` runs end-to-end through
      `port-runner` against real `libMoltenVK.dylib` (`PORT_TEST_MOLTENVK=1`, Apple M3 Ultra,
      `Vulkan 1.3.323`), passing both headless and live `NSWindow` modes (2/2): static + dynamic
      `vkGetDeviceProcAddr` dispatch, Win64→AAPCS64 float-arg adapters, allocator sanitization,
      SPIR-V graphics pipeline draw + swapchain present, `SetWindowPos` `256x192` → `320x200` resize
      with `_dispatch_main_q` sync + `oldSwapchain` recreation, and exact GPU pixel readback.
- [x] **Live D3D11 game/sample rendering through `port-runner` (`crates/win32-rt/src/d3d11/`, `crates/port-loader/tests/d3d11_e2e.rs`):**
      Real Windows x86-64 D3D11 PE `.exe` compiled via `zig cc` runs end-to-end through
      `port-runner` on Metal 4 with `libdxilconv.dylib` + `libmetalirconverter.dylib` (2/2 passing
      headless + live `NSWindow` under `MTL_DEBUG_LAYER=1` with 0 validation errors):
      `D3D11CreateDeviceAndSwapChain`, `IDXGIDevice3`/`IDXGISurface2` QI chains, standalone
      `CreateDXGIFactory*` D3D11 swapchain routing, SM 5.0 VS/PS + depth-stencil (`Less`), compute
      dispatch, `RGBA8 → BGRA8` compute-swizzled `CAMetalLayer` presentation, `ResizeBuffers`
      (explicit + `0x0` auto-size), and exact staging pixel/buffer readbacks.
- [x] **Alan Wake 2 Cauldron Lake movement bug (`games/alan-wake-2/`):** Root-caused via live
      `AW2_CAMERA_TRACE=1` telemetry and binary disassembly to two bugs: (1) `unknown_14212c3e0` in
      `cauldron_hot_za13.rs` allocated a 0x30-byte `buf_1b0` instead of 0x58 bytes and passed a
      zero-initialized `buf_1e0` (`Transform`) to `CollisionCache::fillCache`, yielding 0 triangles
      (`t=0`); and (2) default `aw2-loader` routed PhysX to the no-op builtin stub instead of the
      shipping PhysX 3.4 DLLs. Fixed both (10/10 `--diff-test` pass with strengthened 0x58-byte
      transform check); live `Return 0: The Cult` test holding `W` across frames `20800..23000`
      extracts `28..677` triangles and walks Nightingale 44m uphill along the forest trail
      (`y: -7.571 -> -5.670`, `on_g=1`) with visually verified frames and zero cyan void.

---

## CPU & Runtime (`blood/packages/x86-*`, `port-runner`)

- [x] Build the first [optimizing AOT compiler](OPTIMIZING_AOT.md) with bounded multi-block
      regions, constant and liveness passes, layout scheduling and bounded parallel assembly.
      Verify original guest paths, interior entries, hooks, PC maps and both budget modes.
- [x] Add independently selectable ARM64 atomic, plain-call, SIMD and indirect-cache code
      generation plus a static interpreter kernel for eligible register operations.
- [x] [Specialize interpreter loops and straight-line code](INTERPRETER_LOOPS.md) with
      JIT and AOT disabled. Check full state against the generic interpreter, test budget
      cuts and cache invalidation, and compare with verified JIT and AOT execution.
- [x] Recheck warmed scalar branches against generic execution and measure the
      [SQLite and Zstd workloads](INTERPRETER_LOOPS.md#performance-checkpoint) on identical
      guest binaries, including calls, ordered mixed-width moves and bit-buffer refills.
- [x] Preserve live stack and index operands across validated ARM64 links. Compare cold,
      warm and budget-limited paths with FastOp, including jump-only blocks, modified
      indirect targets and an aliased return slot. Measure the SQLite gap to warm JIT.
- [x] Fuse byte loads, sign tests and short conditional tails. Reuse live bases and
      operands only on validated edges. Test both outcomes, guard exits and register
      aliases. [Compare dispatch layouts and measure branch misses](INTERPRETER_LOOPS.md#branch-prediction).
- [x] Branch directly on frequent memory comparisons and reuse proven flag inputs
      across blocks. Probe relative jump slots early, preserve store order and
      verify changed targets. [Measure the change against warm JIT](INTERPRETER_LOOPS.md#performance-checkpoint).
- [x] Fuse signed loads with shifts and byte assembly. Check every memory guard
      and compare the same handlers with and without each fusion at a fixed
      machine-code layout. [Measure the dispatch savings](INTERPRETER_LOOPS.md#signed-loads-at-jump-destinations).
- [x] [Widen scalar dispatch within 16 KiB](INTERPRETER_LOOPS.md#wider-scalar-dispatch).
      Compare 256 and 512 destinations, specialize local flag consumers and
      relative jumps, and check exact exits at link and memory guards.
- [x] Track x86 auxiliary carry across the interpreter, JIT and AOT *(Blood `blood/packages/x86-*`,
      `242bae470`; Rust `crates/x86-runtime` remains untouched)*: bit 4 (`pub af: bool`) stored at
      `OFF_AF = 0x29E` inside existing padding (`0x390` `Cpu` size unchanged), liveness-gated
      across interpreter, JIT, and AOT, verified with `x86-verify` `99/99` and the exhaustive
      `65,536` [byte-pair subtraction check](INTERPRETER_LOOPS.md#auxiliary-carry) (`PUSHFQ`).
- [x] Add Mac capture inspection, native iOS Direct3D stage export, GPU-family targeting,
      optional iOS MoltenVK staging, storage estimates and mobile build profiles.
- [ ] Measure the optional paths on representative frame captures and a physical iOS device
      before considering changes to their defaults. *(At `8bffc67af`, `libport_ios_host_ios.a`
      [`142,290,904` B / `135.70 MiB`, `29` `T _port_ios_*`, `2` `T _port_static_aot_*`],
      `libaspf_cryptokit.a` [`209,792` B], and signed `ios-bundle` [`HelloProbe.app` `117M` /
      `HelloProbe` `122,480,080` B executable] pass `ios-verify` `9/9`, `codesign --verify --deep
      --strict`, `44/44` Apple-only incl. `CryptoKit`, `0` forbidden libraries, `0` `allow-jit`,
      and `0` `U _aspf_*` [`2` pre-existing `U _dlopen`/`_dlsym` from
      `libport_ios_host_ios.a:prelink.o`, `0` added in Wave 29]. Physical iPhone deploy was skipped
      at `8bffc67af` [locked]; at `1a57147a2`, `HelloProbe.app` installed via `port-factory
      ios-install` [`rc=0`, `7.62s`] & uninstalled via `xcrun devicectl` [`rc=0`] on physical
      iPhone [`iOS 27.4`], with launch blocked solely by the device lock screen
      [`FBSOpenApplicationErrorDomain 7`, `Locked`]. Re-checked at `1bbf145e2` [Blood `0.0.26`]:
      `libport_ios_host_ios.a` `116.74 MiB` [`46.96 GiB` RSS], `HelloProbe.app` `101M`, `0`
      `allow-jit`, `ios-verify` `9/9`, `codesign --verify` PASS, `port-factory ios-install` PASS
      [`9.04s`] on a paired physical iPhone [`iOS 27.4`]; launch still blocked by lock screen
      [`FBSOpenApplicationErrorDomain error 7 (Locked)`].)*

- [x] Check finished JIT instruction words against Arm's encoding diagrams and independently
      assembled operands. [Run the A64 emitter test](DIAGNOSTICS.md#check-the-a64-words-emitted-by-the-jit)
- [x] Check in the complete A64 encoding catalog and precompute the encoding form for each
      emitted test word. [A64 catalog](../db/a64_encodings.tsv) · [Emitter matches](../db/a64_emitter_matches.tsv)
- [x] Give `RDTSC` and `RDTSCP` a live 1 GHz guest clock across the interpreter, JIT, AOT,
      and lifted Rust. Freeze the clock for differential comparisons. JIT and AOT reads
      skip division on 1 GHz and 24 MHz hosts. JIT, AOT and generated Rust select the
      host's ordered-counter instruction at runtime.
      [Guest timestamp semantics](DIAGNOSTICS.md#guest-timestamp-counter)
- [x] **Parallel offline `.aot` prewarming (`crates/x86-runtime/src/emu/aot.rs`):** Parallelized
      block translation in `aot_prewarm_all_mapped` across `PORT_AOT_THREADS` workers with reused
      `WorkerCaches` and deterministic ascending-IP output (bit-for-bit identical across 1/2/4/8
      threads; 4.63x on 6,400-block benchmark; prewarms all 4 Overwatch PE modules — 339,480 ARM64
      blocks / 57.4 MiB — in 0.91s on 32 threads).
- [x] **Jump-table CFG discovery in `.aot` prewarm:** Added sound abstract 16-GPR jump-table
      analysis in `aot.rs` covering MSVC `rva32`, Clang/GCC PIC signed-32, direct 64-bit pointer
      tables, and compact 8/16-bit indirection tables with `cmp`/branch bounds propagation
      (discovers 48 tables / 517 targets across Overwatch DLLs and 8 tables / 100 targets in
      `CrashMailer_64.exe`).
- [x] **Hot interpreter fallback audit:** Audited real non-AW2 workloads (`Overwatch.exe`,
      `CrashMailer_64.exe`, `bink2w64.dll`, `vivoxsdk.dll`, `steamclient64.dll`, `SDL3.dll`, etc.);
      implemented all 7 Intel SHA-NI instructions lowered directly to Apple Silicon ARMv8
      `FEAT_SHA1`/`FEAT_SHA256` hardware ops (NIST FIPS 180-4 verified, CPUID leaf 7 bit 29
      re-enabled), promoted `0x67` 32-bit addr-size override (`lea` + mem), `movnti`, `cwd`,
      `wait`/`rdsspq`, and AVX2 256-bit reg/mem-count shifts (`vpsll*/vpsrl*/vpsra*`) to
      `JIT_ARM64` (`0` non-trap `GENERIC_INTERP` instructions in 577M-instr live Overwatch run),
      expanded x87 FPU (`fdivr`/`ffreep`/`fistp`/`fstp`/`fld m80`/`fxam`/`fnclex`), and synced
      the [ops catalog](STATUS.md#catalog-totals).
- [x] **`.aot` verification in CI/local checks:** Added standalone multi-module `.aot` prewarm +
      shifted-base reload verification integration test under `PORT_AOT_VERIFY=1`
      (`crates/x86-runtime/tests/aot_multi_module_verify.rs`, 0 verify mismatches).

---

## Graphics & Shaders (`blood/packages/d3d12-*`, `win32-d3d*`, `dxil-*`, `native-*`, `shader-*`)

### Direct3D 11 (`blood/packages/win32-d3d11/`)
- [x] Implement `ID3D11DeviceContext::GenerateMips` (backed by Metal 4 `generateMipmapsForTexture:`
      via safe `d3d12-metal` `CommandList::generate_mips`, supporting immediate + deferred contexts,
      2D / 2D-array / cubemap textures, and mip/slice subranges).
- [x] Implement indirect draw/dispatch (`DrawInstancedIndirect`, `DrawIndexedInstancedIndirect`,
      `DispatchIndirect`, `CopyStructureCount` with GPU-timeline UAV append/counter buffers and
      `pUAVInitialCounts` across immediate + deferred contexts).
- [x] Implement `IDXGISurface::Map`/`Unmap` & `OpenSharedResource*` (`IDXGIResource::GetSharedHandle`,
      `IDXGIResource1::CreateSharedHandle`, `ID3D11Device::OpenSharedResource`,
      `ID3D11Device1::OpenSharedResource1`, `OpenSharedResourceByName` with cross-device GPU
      coherence; verified under `MTL_DEBUG_LAYER=1`).
- [x] Add GPU tests for D3D11 cubemaps, 2D texture arrays, depth-stencil testing, and multi-target
      MRT rendering (22/22 `d3d11` GPU tests pass under `MTL_DEBUG_LAYER=1` with 0 validation
      errors).

### Direct3D 12 & MetalFX (`blood/packages/d3d12-*`, `metal-core`, `port-metal4`)
- [x] Verify `MTL4FXSpatialScaler` live inside Alan Wake 2 (`PORT_METALFX=1` vs `PORT_METALFX=0`)
      for visual quality, HDR tonemap output, multi-resolution (`1440x810→1920x1080` and
      `960x540→1280x720`), and frame time: dispatches 1.0×/frame directly in `ColorProcessingMode::Hdr`
      on `RG11B10Float` (0 scratch copies, `-1.0` compute encoder/frame), **3.83×–4.65×** center-3D
      Laplacian sharpness vs bilinear with clean HDR tonemap (`<0.12%` median luma diff, 0 artifacts),
      and `10.67–11.31 ms/f` (`88.4–93.7 FPS`, `0.12–0.40 ms/f` faster than bilinear; interactive
      mid-gameplay windowed drag-resize remains to be checked during the full playthrough).
- [x] Evaluate and prototype `MTL4FXTemporalScaler` (`crates/d3d12-metal/src/metal/metalfx.rs`,
      `cmdlist.rs`): dynamically probes and drives Metal 4 `MTL4FXTemporalScaler` with full color,
      depth, motion vector, jitter, reset, reactive mask, exposure, and DRS inputs, scratch-output
      fallback, and graceful `TemporalMetalFx -> SpatialMetalFx -> BilinearCompute` fallback chain
      (4/4 MetalFX GPU tests pass under `MTL_DEBUG_LAYER=1` on Apple M3 Ultra, 0 validation errors).
- [x] Validate Metal 4 barrier/residency behavior on a second D3D12 engine (non-Northlight) with
      `MTL_DEBUG_LAYER=1`. *(Verified on Blood `19/19` at `8680667ab` [`05f716c32`, `202e2841a`,
      `9c0804fc0`, `8680667ab`]: Spider-Man 2 ran 60s under `MTL_DEBUG_LAYER=1` with **`3,338`
      presents**, **`845` PSOs** [`321` gfx, `507(+17)` cs, `0` `pso_err`], **`26,741`
      `exec_lists`**, **`0` `MTL_DEBUG_LAYER` errors**, and **`0` `validate_inactive_dsv`**
      [`rc=124`]; plus Blood `metal-core` **`33/33` PASS** under `MTL_DEBUG_LAYER=1` after
      `89d7a8b73` fixed the `verify_published_archive` `SIGSEGV`. Re-verified at `8ca9d55ac`:
      `1,655` presents, `pso_ok=762` / `pso_err=0`, `0` `FSR code = 4`, `0` `BUSY`, `0` `MTLDebug`
      errors, `0` `validate_inactive_dsv`, and `metal-core` `33/33`; re-verified at `896aef2b7`
      [`120s`]: `4,311` presents, `pso_ok=1,233/err=0`, `0` `MTLDebug`, `0` `validate_inactive_dsv`,
      and `metal-core` `33/33`; re-verified at `55323d3fd` [`180s`]: `1,268` presents,
      `pso_ok=5,798/err=0`, `0` `MTLDebug`, `0` `validate_inactive_dsv`, and `metal-core` `35/35`;
      re-verified at `1a57147a2`: `1,228` presents, `pso_ok=6,312/err=0`, `0` `MTLDebug`, `0`
      `validate_inactive_dsv`, and `metal-core` `39/39`; and at `8bffc67af` [`90s`, cold cache]:
      `63` presents, `pso_ok=633/err=0`, `0` `MTLDebug`, `0` `validate_inactive_dsv`.)*

### Vulkan (`blood/packages/vulkan-*`, `win32-vulkan*`)
- [x] Support [offline guest playback](VULKAN_PACKAGING.md) for checked graphics and
      compute layouts. Verify both descriptor modes with the optional sealed driver.
- [ ] Extend guest admission one complete host contract at a time. Check bindings,
      specialization, residency and actual readbacks against the [program interface](VULKAN_PROGRAMS.md).
      *(At `1a57147a2`, `c6ec1e78d` MoltenVK 1.4.0 `1x1` swapchain `drawableSize` guard intact;
      Blood passes `win32-vulkan` `37/37` ordinary + `1/1` sealed [`MTL_DEBUG_LAYER=1`], and at
      `14c35655a` the full **`40/40`** GPU corpus in `--mode aot-only` [`MTL_DEBUG_LAYER=1`,
      `127,657 ms` harness, `0` `MTLDebug`].)*
- [x] Add an optional live-MoltenVK integration test (`PORT_TEST_MOLTENVK=1`) exercising instance,
      physical device, Metal surface (`CAMetalLayer`), logical device, dynamic proc forwarding, and
      SPIR-V shader module creation against real `libMoltenVK.dylib` (live-verified on Apple M3
      Ultra, Vulkan 1.3.323, 10/10 unit/driver tests + 2/2 live Windows x86-64 E2E tests).
- [x] Audit Vulkan 1.2/1.3 dynamic-rendering and synchronization2 extension forwarding (added core ↔
      KHR/EXT aliases, static exports for dynamic rendering / sync2 / timeline semaphores / buffer
      device address / copy_commands2 / maintenance4, and `VK_KHR_portability_subset` device
      injection).

### Shaders (`blood/packages/dxil-*`, `native-*`, `shader-*`)

- [x] Add the [shader kit](SHADER_KIT.md) with direct imports, checked binding metadata,
      pipeline selection, capture replay and offline libraries. Keep compatibility defaults.
- [x] Link all 7,750 original Direct3D recipes on M3 Ultra and check every independently
      valid Vulkan sample entry with scalar layout. Preserve the [input pins, declines
      and separate recovery results](design/SHADER_KIT_COVERAGE.md).
- [x] [Merge the additional Direct3D recordings](SHADER_KIT.md#combine-direct3d-captures-from-several-runs)
      and verify the combined inventory of 7,763 recipes and 25,471 standalone requests.
- [x] [Match the five missing fragment programs](design/SHADER_KIT_COVERAGE.md#five-more-fragment-programs)
      from a later signed run. Reproduce the misses with the old libraries and check
      all five links and nine stages with the recovered inputs.
- [ ] Establish which pipeline and view led to the later inactive depth/stencil
      refusal. Keep the draw check in place and distinguish that result from
      a successful shader lookup. *(At `1a57147a2`, `validate_inactive_dsv` [`a4f7a29e6`,
      `blood/packages/d3d12-cmdlist/dsv_check.blood`] recorded **`0`** triggers across Spider-Man 2
      gameplay runs reaching Brooklyn & web-swinging [`1,228` `.Async` / `2,313` `.Sync` on
      `port-runner`, `2,091` on `SpiderMan2.app`], plus `220` frames at `e445c1938` and `63`
      cold-cache frames at `8bffc67af`; frame `10,821` has not yet been reached.)*
- [x] Repeat device links for all 592 prepared Vulkan sample paths before and after
      optimization. Keep the five alternate inputs and the separately composed group
      identified in the recovery procedure (`legacy-rust:crates/dxil-metal/tools/spirv-reference/RECOVERY.md`).
- [ ] Qualify execution on more real inputs. Track submission, readback, rendering and
      timing separately. Keep mismatches and unsupported inputs visible. *(Blood `14c35655a`: GPU
      corpus **`40/40`** in `--mode aot-only` [`MTL_DEBUG_LAYER=1`, `127,657 ms`], `cubin-metal`
      `15/15` [`CUBIN_REQUIRE_METAL=1`], `cubin-audit` `9` listed **`1,120/1,120`** / `13` distinct
      **`1,566/1,566`** [`--nax both`: `2,240/2,240` & `3,132/3,132`; live OW `112/112`]. At
      `8bffc67af`: tracked DXIL **`390/392`** `crates/dxil-metal/` and **`588/590`** repo-wide
      [locked by `native-dxil` `26/26`; `2` intentional negative controls: `split_sync.dxil` &
      `include_helpers.dxil`]; `--translate-only` scans [`0` invalid/failed, `strict == compat`]:
      SM2 **`3,241/3,242`** [`99.97%`, `100.0%` executable; sole `1` = `C5c` empty metadata-only
      `lib_6_6` stub; `dstoragecore.dll` `30/30` live Metal 4.0 `.metallib`], OW **`736/892`**
      [`156` AMD AGS, `100.0%` non-AGS], AW2 **`1,437/1,767`** [`330` AMD AGS].)*
- [ ] Qualify individual optimizations with controlled output checks and repeated frame runs on
      each target. Rebuild the selection when compiler inputs change. *(Note: the legacy Rust
      `tools/shader-promotion/` harness is archived on `legacy-rust`; last verified `131/131` at
      `1a57147a2`.)*
- [x] Verify offline SPIR-V and WGSL conversion to Metal libraries. The legacy CLI tests
      (`legacy-rust:crates/port-factory/tests/shader_kit.rs`) dispatched exported functions
      on Metal using the reported names and slots. See the [offline guide](OFFLINE_SHADERS.md).
- [x] Keep `dxil-metald` worker cleanly managed on process exit (`crates/dxil-metal/src/{bin/dxil-metald.rs,helper.rs}`):
      added macOS `kqueue(EVFILT_PROC | NOTE_EXIT)` parent-death watchdog, async-signal-safe
      `SIGTERM`/`SIGINT` exit, clean stdin EOF / `BrokenPipe` handling, and global `atexit` +
      `Drop` worker reaping (6/6 `tests/worker_lifecycle.rs` pass including abrupt parent `SIGKILL`,
      0 stray `dxil-metald` processes).
- [x] **Cross-device shader/PSO caching, cold-device progress UI & SSD `.app` portability (`crates/dxil-metal`, `crates/d3d12-metal/src/metal/pso_manifest.rs`, `crates/win32-rt/src/macos/appkit.rs`, `crates/port-loader`, `crates/x86-runtime`, `crates/port-factory`, `scripts/package_app.sh`):**
      Replaced fragile `mtime`/length converter fingerprinting with immutable `codesign`-invariant
      Mach-O `LC_UUID` (`irX.Y.Z-uuid-<LC_UUID>`, with legacy `irX.Y.Z-*` fallback matching +
      `PORT_SHADER_CACHE_FALLBACK`), added GPU/OS-independent `PsoManifest` (`records.p2m`)
      recording + parallel cold-device `MTL4Archive` prewarming (`port-runner --prewarm-shaders`,
      `PORT_PREWARM_SHADERS`) with a native macOS AppKit progress window on interactive cold
      launches, wired guaranteed `ExitProcess` + D3D11/D3D12 `Present` PSO archive flushing, kept
      `.app/Contents/Resources/` read-only via `*_FALLBACK*` env vars, normalized staged framework
      Mach-O `minos` (`<= 15.x`) + `@rpath` install names, added curated `games/<id>/game.toml`
      adoption + `--max-fns 0` + `--bundle-shader-cache` in `steam-convert`, and added
      `cargo opsdb -- bundle-verify <PATH.app>` (15/15 PASS on packaged `out/apps/Overwatch.app`
      and signed `ColdTest.app` under `env_clear()` + read-only `Contents/Resources`).

---

## Win32, Input & Audio (`blood/packages/win32-*`, `wwise-*`)

- [x] **Close remaining branch parity gaps (D3D12 multi-slice clears, `ntdll` `RT_VERSION`, EMF clipboard, HID padding, `SHLD`/`SHRD` parity tests).**
      Fixed multi-slice `ClearDepthStencilView` (full and partial) and added
      per-slice deferral + tile-budgeted standalone RTV clear batching (`<= 8`
      attachments, `<= 32` B/px) plus placed 3D volume grow/return aliasing
      coverage in `d3d12-cmdlist`; added synthetic `ntdll.dll` `RT_VERSION` in
      `port-builtin-pe`; added `CF_ENHMETAFILE`/`CF_DSPENHMETAFILE` validation
      and `DeleteEnhMetaFile` retirement in
      `win32-user-gdi-advapi`/`port-runner`/`win32-user32-b`/`win32-shard-user32`;
      trimmed zero-padded shorter HID report IDs and accepted native wire lengths
      in `win32-input`; and expanded `SHLD`/`SHRD` (masked `CL`, flags, JIT vs
      interp parity) and odd-aligned wide-string tests. Run
      `ntdll_version_clipboard`. See
      [D3D12 multi-slice clears, synthetic `ntdll` version, EMF clipboard, and HID padding](STATUS.md#d3d12-multi-slice-clears-synthetic-ntdll-version-emf-clipboard-and-hid-padding).
- [x] **Support local NDR32 sequences and tighten Win64 SEH dispatch.**
      Run `ndr_sequences` (conformant/varying arrays, strings, 8-byte element
      alignment, array-syntax attributes, and cross-process secure `ncalrpc`),
      `ndr_sequences_ext` (async sequence parameters, nullable `FC_UP`/`FC_FP`
      and indirect `FC_RP(FC_POINTER_DEREF)` pointers, sized/fixed/indirect
      `[out]` strings, non-zero varying array offsets, and big-endian input
      conversion), `seh_frame_unwind` (isolated
      `DispatcherContext.ContextRecord`, opaque handler data, non-continuable
      rejection, and full-table `SCOPE_TABLE` validation), and `rpc_exceptions`
      (export call-site `RIP` parity and VEH continuation). See
      [RPC NDR32 sequences and SEH dispatch](STATUS.md#local-rpc-ndr32-sequences-and-win64-seh-dispatch).
- [x] **Hand an inherited byte pipe to a worker after the launcher exits.**
      The `inherited_pipe` guest checks the selected process and pipe handles,
      a full 32-bit exit code and a request/reply after launcher shutdown.
- [x] **Dispatch Win64 fetch and illegal-instruction faults to guest handlers.**
      Run `instruction_faults` and `instruction_fault_edges` for saved context,
      resume, execute permissions and cross-page fetches.
      See [instruction faults](STATUS.md#win64-instruction-faults).
- [x] **Resolve PE32+ delay imports by name or ordinal.** Run `delay_import`
      and `delay_import_edges` for unaligned IATs, failure records, nested
      callbacks and system API-set lookups. See [delay imports](STATUS.md#pe32-delay-imports).
- [x] **Activate manifest-declared WinRT classes in guest DLLs.** Run
      `activation` for class lookup, guest callbacks and reference counts.
      Run `activation_context` for section 12, nested lookup, apartment checks
      and instance creation. See [WinRT activation](STATUS.md#registration-free-winrt-activation).
- [x] **Share native and Win32 completion packets.** Run `completion` for
      batch removal, immediate events and delayed semaphore delivery, then
      `completion_packets` for failed I/O, cancellation, reuse and mixed readers.
      See [completion ports](STATUS.md#io-completion-ports-and-wait-packets).
- [x] **Share additive file permissions across guest processes.** Run
      `file_permissions` for parent/child grants on an existing directory and
      file, then `file_acl_rules` for inheritance, handle access, unsupported
      updates and replacement objects. See [the supported subset](STATUS.md#file-permissions-on-the-virtual-c-drive).
- [x] **Map a second executable image outside the loader list.** Run
      `section_image` for guest fault recovery and `section_views` for PE
      layout, protection, invalid inputs and independent view lifetime.
- [x] **Query local ALPC port metadata and resolve the remaining guest imports.**
      `alpc_query` checks both NT names, return lengths, buffer access, per-endpoint
      flags, duplicate handles and the accepted port context. `export_aliases`
      calls both Shell32 file specification helpers and the User32 notification
      by name and ordinal.
- [x] **Handle waitable local ALPC on two guest threads.** The `local_port`
      guest checks connection identity, refusal and acceptance, request/reply
      correlation, listener wakeups, caller context and the final close notice.
- [x] **Dispatch a synchronous local RPC from a child runner.** The `local_rpc`
      guest exercises direct NDR server calls and a guest manager over `ncalrpc`.
      `ipc_controls` checks handle access, management denial and endpoint reuse.
- [x] **[Refresh the Wine 11.23 binding reference to Wine 12.0-rc2](WINE_BINDINGS.md).**
      Track changes in x64 export declarations, separate versioned DLL tables, compare the
      runtime registry with the generated catalog and add guest ABI regression programs.
- [x] **Check the full Wine x64 DLL set against the compiled registry.** The
      [binding audit](WINE_BINDINGS.md) tracks direct and routed names, validates
      fixed ordinals and lists unresolved declarations with their source lines.
- [x] **Verify the [local Wine 12 follow-up](WINE_BINDINGS.md#local-verification-on-13-december-2026).**
      The default and opt-in surfaces, native and guest tests, catalog regeneration,
      PE readback, compatibility checks, iOS links, simulator smoke test and repository audit passed.
      Physical iOS execution and Windows behavioral parity remain separate work.
- [x] **Route the 25 remaining public nonstub names.** The 23 NTDLL providers and two
      CPU WineD3D compute entry points have [documented limits](WINE_BINDINGS.md#newly-routed-operations).
      The 15 Wine-only names stay behind `wine-extensions`.
- [x] **Review all 4,554 original Wine exceptions.** [The new providers](WINE_BINDINGS.md#replacing-exception-paths)
      cover 3,589 keys. Check the compiled exception set against the catalog and run the
      Win64 exception sweep when the declaration table changes.
- [ ] **Replace verified Wine exception paths by API family.** 826 named and 100 anonymous
      entries (**`926`** total: `654` `stub` + `272` `syscall` routes, down from `965` after
      `871084704` replaced `39` Track-1 named stubs: `11` `bluetoothapis.dll` + `28`
      `slc.dll`/`sppc.dll` [`12` `slc`, `16` `sppc`]) still raise noncontinuable
      `EXCEPTION_WINE_STUB`. Use `wine_gaps --include-stubs` and the
      [implementation notes](stub-backlog.d/wine12.md). Require corroborated ABI, backing behavior
      and guest tests before redirecting an entry. *(At `8bffc67af` / `14c35655a`, all `926` stay
      aligned with `db/win32_apis.tsv`: `654` `stub` + `272` `syscall`, `PASS wine_stub_exceptions
      926`.)*
- [ ] **Extend guest and behavioral coverage for the routed DLL tables.** Exercise cross-process
      sharing, hardware-backed input/GPU, service-dependent calls, and Windows-parity edge cases
      on appropriate host configurations. Keep “export routed” and “exception-backed” separate
      from partial or observed behavior. *(Blood `14c35655a`, `--mode aot-only`: **`1,651 / 1,651`**
      raw Wine PASS [`100.00%`, `246,773 ms`, `+5/-0` vs. `8bffc67af`, `+0/-0` vs. `e445c1938`, `0`
      fail/skip/cerr/timeout]; **`1,748/1,748`** exiting core+GPU+Wine runs verified `rt_jit=0`
      [+ `94/94` standalone]; standalone `93` **`93/93` `rc=0, busy=0`**; `zero_profile498` passes
      with `1` expected `BUSY` on `CPrivateProfileCache_Save` `0xffff400075000040`. At `8bffc67af`,
      `1,646/1,651` raw Wine [`4` `win32-shard-data` slab-handle `GuestIo.probe` + `zero_mapi132`
      timeout] was fixed by `14c35655a`, while `zero_scn389` passed `20/20` solo + `20/20` `-j 6`
      and `zero_sync538` passed `10/10` + `50/50` neighbors; **`ord_distinct_va == 0u64`**. At
      `49922d9d3` [Wave 34, Blood `0.0.26`, `--mode aot-only`]: **`1,748/1,748`** raw PASS [`57/57`
      core, `40/40` GPU `MTL_DEBUG_LAYER=1`, `1,651/1,651` Wine, `rt_jit=0`, `0` `MTLDebug`;
      `52/57` `aot-strict` core], `nt_io_cancel` passed first try after `325ca2457`, and
      `zero_profile498` passed with `busy=0` [`57 ms` direct, `rt_jit=0`, `0` hits in Wine corpus
      `BUSY` log] after `32230def2` [`27` `BUSY` lines remained across `24` other passing Wine
      tests]. At `c88eed003` [Wave 35, verified on source commit `90149205b`, `--mode aot-only`]:
      **`1,748/1,748`** PASS [`57/57` core, `40/40` GPU `MTL_DEBUG_LAYER=1` `0` `MTLDebug`,
      **`1,651/1,651` Wine with `0` `BUSY` lines / `0` tests** via per-PID stderr tee, down from
      `27`; `rt_jit=0`; `52/57` `aot-strict` core]. At `aa3119c38` [Wave 36, `--mode aot-only`]:
      **`1,748/1,748`** PASS [`57/57` core, `40/40` GPU `MTL_DEBUG_LAYER=1` `0` `MTLDebug`,
      **`1,651/1,651` Wine with `0` `BUSY` lines / `0` tests**; `rt_jit=0`; `52/57` `aot-strict`
      core; `0` stray `user.reg`]; see Blood backlog below.)*

- [x] **Generic native-module host primitive & honest platform guardrails (`crates/port-manifest`, `crates/win32-rt/src/native_module.rs`, `crates/port-loader`, `docs/ANTICHEAT.md`):**
      Documented local EOS/EAC inventory and external blockers in [ANTICHEAT.md](ANTICHEAT.md);
      added declarative `[native_modules."<guest.dll>"]` manifest routing, RAII `dlopen`/`dlsym`
      loader with Mach-O arch validation and honest Win32/stub error reporting, truthful
      `HostIdentity` (real macOS/aarch64/translator=true), W^X-safe static-slot Win64 ↔ AAPCS64
      forwarding thunks, unaligned-safe guest struct marshaling, `DllRegistry` integration, and
      a regression test asserting `ntdll.dll`/`kernel32.dll` export zero Wine markers.
- [x] **DirectInput gamepads (`crates/win32-rt/src/misc/dinput8.rs`):** Exposed `GameController`
      pads through `IDirectInput8W`/`A::EnumDevices` & `CreateDevice` with full 32-slot
      `IDirectInputDevice8W`/`A` (`DIJOYSTATE`/`DIJOYSTATE2`/custom formats, `DIPROP_*`, 8-way POV,
      deadzone/range, preserving Wwise rumble fallback; 3/3 tests).
- [x] **Keyboard & display edge cases (`crates/win32-rt/src/{user32,macos}/`):** Added macOS
      `HIToolbox` `'uchr'` / `UCKeyTranslate` non-US keyboard layout support in `ToUnicode`/`Ex`
      (`macos/keyboard.rs`), per-monitor DPI scaling on mixed-scale displays (`macos/display.rs`,
      `user32/{monitor,window}.rs`), and real `NSPasteboard` clipboard text transfer with
      test-isolated fallback (`macos/appkit.rs`, `user32/misc.rs`).
- [x] **WASAPI capture endpoint (`crates/win32-rt/src/audio/`):** Added honest `eCapture`/`eAll`
      endpoint enumeration (read-only CoreAudio input metadata query with zero TCC mic prompt),
      `IAudioClient` capture stream init/start/stop, and `IAudioCaptureClient` delivering paced
      silent PCM packets (`AUDCLNT_BUFFERFLAGS_SILENT` / `AUDCLNT_S_BUFFER_EMPTY`).
- [x] **DualSense USB audio-haptics pairing:** Wired deterministic `dualsense_usb_container_id`
      between `setupapi.rs` (`SPDRP_BASE_CONTAINERID` + `SetupDiGetDevicePropertyW(DEVPKEY_Device_ContainerId)`)
      and `audio/{mmdevapi,propsys}.rs` (`PKEY_Device_ContainerId` `VT_CLSID`, verified end-to-end
      through `StringFromGUID2`).
- [x] **`wwise-audio` A3 parity polish:** Implemented exact decompiled `CAkBus::IsMixingBus`
      (`sub_1415ca5a0`) pass-through folding in `params.rs` + `render.rs` (eliminating the static
      `1 / FastPow10(0)^2` offset on filtered bus `1134869537`), fixed sample-continuous fade-in →
      fade-out envelope handoff, and reverse-engineered Wwise's `00 04 02 00` / `00 04 00 00`
      preprocessed Convolution Reverb IR format (`uBlockLength=1024`, BFloat16 / Float32 packed
      real-FFT partitioned spectra) with a real overlap-add FFT `PartitionedConvolver`
      (`crates/wwise-audio/src/engine/convolver.rs`, **88/88** lib + **4/4** integration tests).
- [x] **Eliminate parallel audio test deadlock:** Fixed CoreAudio/HAL lock-order inversions in
      `audio/{audioclient,backend,akrec,devnotify}.rs`, avoided `NorthlightVfs` scan in unit-test
      `native_engine()`, and added RAII `audio_test_lock()` (verified 3 consecutive default-parallel
      runs without `--test-threads=1`: 28/28 default + 36/36 `--features wwise-bridge`).

---

## Factory CLI & Packaging (`blood/packages/port-factory/`, `factory-*`)

- [x] **Standalone ASPF engineering (Steps 2–4, 6–10)** — [DMG pipeline](RELEASE.md),
      SDK updates, licensing and release workflow.
- [ ] Verify owned canaries (Step 1), USB iPhone execution (Step 5), live storefronts,
      native builds without Apple MSC, GPU families and Developer ID notarization on a second Mac.
      *(At `8bffc67af`, signed `ios-bundle --require-static-aot --release` [`HelloProbe.app` `117M`
      / `HelloProbe` `122,480,080` B executable] passes `ios-verify` `9/9` + `codesign --verify
      --deep --strict` [`44/44` Apple-only incl. `CryptoKit`, `0` `allow-jit`, `0` `U _aspf_*`, `0`
      forbidden libraries]; deploy skipped as locked; prior `1a57147a2` `port-factory ios-install`
      [`rc=0`, `7.62s`] and `xcrun devicectl` uninstall [`rc=0`] succeeded on physical iPhone
      [`iOS 27.4`], while launch was blocked solely by the device lock screen
      [`FBSOpenApplicationErrorDomain 7`, `Locked`]; re-checked at `1bbf145e2` [Blood `0.0.26`]:
      `libport_ios_host_ios.a` `116.74 MiB` [`46.96 GiB` RSS], `HelloProbe.app` `101M`, `0`
      `allow-jit`, `ios-verify` `9/9`, `codesign --verify` PASS, `port-factory ios-install` PASS
      [`9.04s`] on a paired physical iPhone [`iOS 27.4`], launch still blocked by lock screen
      [`FBSOpenApplicationErrorDomain error 7 (Locked)`]; host has `1` `Apple Development` identity
      and `0` `Developer ID Application` identities.)*

- [x] **Interactive Steam Launcher & One-Command CLI (`crates/port-factory/src/{launcher,steam_library}.rs`):**
      Added `steam-setup` (auto-installs official native Apple Silicon `SteamRE/DepotDownloader`),
      enhanced `steam-download` (`--qr` Steam Mobile QR sign-in, `--validate` in-place repair,
      title/AppID resolution, `~/Games/PortFactory/Steam` discovery), added one-command
      `steam-port` (download → `.app` → `bundle-verify` → optional SSD export), `bundles` +
      `bundle-export`, and a development-only web launcher (`cargo opsdb -- launcher`).
- [x] **Native [ASPF.app](OPS_DB.md#aspf-for-macos)** — SwiftUI storefronts, library,
      builds, verification, device management, storage, persistent jobs and embedded Runtime SDK.
      Distribution signing, notarization and physical-device validation remain separate.
- [x] **Self-contained `.app` frameworks (`steam_library.rs`):** `steam-convert --format app`
      defaults to the built-in native shader compiler, as does iOS packaging.
      Only explicit `msc` or `prefer-native` development builds may stage Apple MSC. The native launcher resolves staged libraries with an empty
      environment (verified by compiling and executing the generated launcher under `env_clear()`;
      cold Finder launch of a full converted game remains tracked in [the cold-launch milestone](WHATS_NEXT.md#package-and-relaunch)).
- [x] **Verify `cargo opsdb -- doctor`:** Checks six generated TSVs (five cross-target plus `isa_coverage.tsv` on `aarch64` macOS), catalog source references, the zero-new-stub policy and the
      [published totals](STATUS.md#catalog-totals). Exits nonzero on drift (`crates/port-factory/src/doctor.rs`
      with unit tests).
- [x] **Overwatch 2 bring-up audit (`games/overwatch/game.toml`):** Ran `win32-audit`
      (1,155/1,155 = 100%), `anticheat-audit` (no kernel anti-cheat; runtime unpacker),
      `--prewarm-aot` (4/4 modules, 339,480 blocks in 0.91s), and live `port-runner` boot (now
      boots without `--trace`, unpacks all 681 imports, passes Authenticode/Steamworks/Winsock2/
      MMDevAPI/Prism GPU + Dx11/Dx12 device init, and reads `data/.build.config` + 106 MB
      `data.000.000` BLTE chunks via async IOCP when `.build.config` matches the installed
      `data/data.*` archives).

---

## Alan Wake 2 Target (`games/alan-wake-2/`)

- [x] Fix the Cauldron Lake camera/terrain issue in Return 0: The Cult (`cauldron_hot_za13.rs`
      `unknown_14212c3e0` `0x58`-byte AABB+Transform layout fix + default shipping PhysX DLLs in
      `games/alan-wake-2/game.toml` & `aw2_hooks.rs`; verified with `--diff-test` and live
      `AW2_CAMERA_TRACE=1` forest walk).
- [ ] Complete a clean native ARM64 playthrough of Return 0 and Chapter 1 (verifying MetalFX,
      audio, gamepad/mouse input, and `~/Translator` save/load).
- [ ] *(Archived on `legacy-rust`)* Legacy `aw2-game` / `aw2-loader` build checks and
      `tools/fndb.sh sync` (`db/progress.tsv`, `db/throws.tsv`) no longer apply on the Blood-only
      branch; Alan Wake 2 now runs on universal `port-runner` via `games/alan-wake-2/game.toml`.
      *(Last dual-tree check at `1a57147a2`: `aw2-game --no-default-features` `rc=0`, `aw2-loader`
      `rc=0`, `fndb` `244,796` funcs / `9,322` verified / `235,473` draft.)*

---

## Blood `0.0.26` Workspace (`blood/` — sole active runtime)

- [x] Embed `port-dll-tables` (`7,916` versioned forwards + `4,585` Wine 12 rows via
      `tools/gen_blood_dll_tables.py`), add clean-room `win32-wldap32` and `win32-steam` (`123`
      packages total), and enforce `blood/packages/` LGPL scope in `scripts/audit_repo_hygiene.sh`
      `[10/10]` (allowlisting only the 6 `port-manifest` files).
- [x] Land pinned GPR/XMM ABI (`new_pinned()`, 241-word `PinnedStubBank`, 64 KiB RAS/IC, inline
      `AOT_PROBE`), unified `x86-jit` (`450` lowered mnemonics), zero-copy `mmap` `.aot` v9 +
      deterministic parallel prewarm + lock-free `ProbeTab`, opt-in `--aot-opt` region/counted-loop
      translator, trapped pinned JIT recovery (`call_jit_trapped_with_state` + fault-PC tracing),
      32-byte `FastOp` block arena + opt-in `PORT_INTERP_LOOPS`, opt-in `PORT_JIT_LSE2=1` with
      lock-free `MAP_JIT` 16 B self-patching islands (default `false`), and the `RunnerAtomics`
      wait-slot convoy fix.
- [x] Wire zero-`MAP_JIT` static AOT v7 (`PortStaticExeBase` in `Info.plist`,
      `_port_static_aot_host_xfer` GOT veneer, and the 402-word PIC `APFT` fast-thunk table at bank
      0 `+1024..2632` for the `19` `kernel32` + `7` `ntdll` inline fast thunks) and standalone
      `tools/blood_guest_corpus.py` (`os` `24/24` across `interp`/`jit`/`aot`/`aot` +
      `PORT_AOT_OPT=1`; `stubs` `1/1` [`965/965` rows]).
- [x] Close the non-Wine Blood guest corpus suites (`tools/blood_guest_corpus.py`, release
      `port-runner`, default `8176` KiB stack): **`65/65`** unique non-Wine PASS (`os` `24/24`,
      `stubs` `1/1`, `abi` `25/25`, `gpu` `8/8`, `e2e` `7/7`), including clean-room MSVC FH3/RTTI,
      `__CxxFrameHandler{,2,3}`, `__RTtypeid`, `__RTDynamicCast`, and `msvcr80–120` / `msvcp`.
- [x] Reach `125` Blood packages (adding `win32-d3d10` and `win32-eos`; `156` `BUILTIN_DLL_NAMES`,
      `30` inline ARM64 `APFT` fast thunks incl. 7 FP CRT ops, `942/942` `db/isa_coverage.tsv`
      `Arm64` mnemonics verified by `port-factory doctor --repo .` `11/11`, `647` EVEX + `467/467`
      decoded VEX + `34` `fast_loops` kernels, `83` ported `port-factory` commands, `native-dxil`
      `371/392` live Metal 4, `x86-verify` `92/92`).
- [x] Implement `user32.dll!RegisterClassA` in `blood/packages/win32-user-gdi-advapi` (`user32.blood`,
      `ext_boot.blood`, unit-tested) and track/pass the `gpu` (`8/8`) and `e2e` (`7/7`) suites.
- [x] Eliminate warm-`MTL4Archive` `CompileLimiter` latency spikes (`arc=1 slow: 0` on clean disk
      `.app` and `Static.app` warm runs) and worker bailouts (`108.32M → 0`; `aot_only_w_30s`
      `1,583` presents / `52.77 FPS` at `cf393eff3`), box `RunnerJitSlot`, shard `record_call_count`,
      and cut 16T AW2 prewarm RSS from `63.87 GiB` to `2.71 GiB` (`6.14s`) with warm 45s headless
      AW2 reaching `4,608` presents (`102.40 FPS`, `inc 30→45s 117.20 FPS`) at `cc86cd425`.
- [x] Land Wave W0 fixed-ordinal tables (`tools/gen_blood_ordinals.py`, `12` target DLLs: `4`
      generated, `2` verified; `46` `wsock32 → ws2_32` forwards; `5` `shlwapi` `shcore` mirrors)
      and wire all `12` Wave W1 CRT/MSVCP/ConcRT/wrapper packages
      (`win32-{concrt,crtdll,msvcp-facets,msvcp-legacy,msvcp-locale,msvcp-streams,msvcp-tables,msvcrt-ext,ucrt-io,ucrt-sys,unicows,winevulkan}`),
      reaching **`137` Blood packages** (`58` `win32-*`, `56` wired), `162` `BUILTIN_DLL_NAMES`,
      `242` canonical DLLs / `36,756` live `DllRegistry` entries, **`32,246 / 61,737` (`52.23%`)**
      `db/win32_apis.tsv` `impl` coverage (dangling forwards `8,274 → 776` at `69be15b72`), and
      **`37 / 1,651`** `wine_guest_corpus` PASS with `0` `SIGSEGV`, `0` `SIGBUS`, `0` timeouts,
      `msvcp_strtransfer` PASS, and `65/65` (`114/114`) non-Wine PASS at `134cc2259`.
- [x] Complete the Wave W2–W5 100% Win32 `impl` coverage campaign, Stage 2 `staticlib` wave
      sharding, and crash-hardening (`342a0f3d9`, **`296`** Blood packages: `216` `win32-*` = `2`
      base + `118` direct leaf + `92` sharded leaf via `win32-wave{4,5a,5b,5c}`, plus
      `port-wave-abi`; `scripts/build_port_runner.sh`): **`61,737 / 61,737` (`100.00%`)** live
      entry-point coverage vs. `db/win32_apis.tsv` `impl` across **`625 / 625`** DLLs (`626`
      canonical DLLs / `69,237` entries; `61,714` named [`58,107 / 58,130` `real`, `3,607 / 3,607`
      `partial`] + `23` strictly ordinal-only `-noname` exports in `profapi.dll` `17`
      `@101..@117`, `wmp.dll` `4` `@3000,@3002..@3004`, `xpsprint.dll` `2` `@3,@5`),
      **`4,402 / 4,402` (`100.00%`)** fixed ordinals on named `impl` (`5,322 / 5,322` all `impl`
      with ordinal), **`965 / 965`** `WineStub` rows preserved (`693` `stub` + `272` `syscall`,
      `0` unresolved), **`0`** dangling forwards on `impl` and `versioned_forwards.tsv`
      (`7,916 / 7,916`), `HASH_NAMES` `eat=0, reg=0`, `619` literal (`613` canonical)
      `BUILTIN_DLL_NAMES`, `130` `port-builtin-pe/ordinal_limits.blood` entries, `ExtHandle`
      cold-state decoupling, `ASPF_EXTRA_PROBE_RANGES = 16`, `SetUnhandledExceptionFilter` +
      Rust-parity `posix_exit_code`, and `KUSER_SHARED_DATA` (`0x7FFE_0000..0x7FFE_1000`)
      shadow-page read emulation. Verified at `342a0f3d9`: `65/65` (`114/114` runs) non-Wine PASS,
      **`138 / 1,651`** `wine_guest_corpus` PASS with **`0` `SIGSEGV`, `0` `SIGBUS`, `0` `SIGABRT`,
      `0` `SIGILL`, `0` `SIGTRAP`, `0` `exit 125`, `0` `exit 126`, `0` timeouts** (`1,490` `exit 1`
      + `23` unhandled SEH `posix_exit_code`s), and 15s headless Alan Wake 2 smoke (`693` presents,
      `pso_ok=915 / pso_err=0`, `stubs=0`, `crashes=0`, `AlanWake2.exe` `1088/1088` imports,
      `unresolved_count=197` uncalled `mfc140u.dll` ordinals, max RSS `4.94 GiB`).
- [x] Complete the Blood `0.0.21` parity, domain-sharding, AoT pruning, and performance campaign
      (`80` commits, `fa7af2ea2..c6536cc24`, **`313`** Blood packages): replaced the 4 wave shards
      with **`19`** domain-grouped `staticlib` shards (`win32-shard-*`, `146` W2–W5 leaves,
      `3.94–8.10 MiB` `< 16 MiB`, `blood/data/win32_shards.json`, `tools/gen_win32_shards.py` incl.
      `"unleased_hook": true`, `8` direct W2–W5 packages), shipped synchronous `WaveHost` ABI v2
      (`170 / 184` live ops, `8,207 / 10,949` = `75.0%` bridged shard host methods + `7` direct
      W2–W5 `*Host`s, `depth_enter`/`depth_leave`), added per-app AoT pruning
      (`scripts/build_port_runner.sh`, `tools/plan_game_shards.py`, `port-factory prune-plan`,
      `bundle-app --prune-dlls[=domain|exact]`, `ios-bundle --plan`,
      `scripts/build_ios_staticlibs.sh`, `port-ios-host` `29` `T` `_port_ios_*` / `95.32 MiB`),
      added `hlsl-dxbc` (SM 4/5 HLSL compiler & linker, wired into `win32-d3dcompiler`
      `D3DCompile*`), D3D10/10.1 COM runtime, live Metal 4 SM 4/5 GS + HS/DS emulation, `PORT_DXR` +
      `VK_KHR_ray_query`, `PORT_D3D12_TRACE` (`AW2DTRC\0` v1) binary writer, CoreText DirectWrite
      `Factory1..7`, `nw_protocol_tls` TLS 1.0–1.3 / Schannel / Authenticode, live RT-safe
      CoreAudio capture, live `ISteam*` bridging, 256-entry 16 KiB ARM64 scalar interpreter
      (`PORT_INTERP_HW_TSO`), and `39` fast thunks + pointer cookie. Verified at `c6536cc24`:
      `port-runner` tests `65/65`, `factory-bundle` `23/23`, `x86-verify` `95/95` (`721a4519b`),
      `57/57` non-Wine, `9` pass / `15` fail / `16` skip GPU, **`372 / 1,651`** Wine (`+234` vs.
      `138` baseline, `0` regressions, `0` crashes/`125`/`126`/`101`/timeouts), and quiet-machine
      AW2 `warm45` **`4,637`** presents (`103.04 FPS`, `117.13 FPS` steady `30→45s`, universal
      `19/19`) / **`4,516`** (`100.36 FPS`, `119.07 FPS` steady, AW2-pruned `2/19`).
- [x] Add 4 KiB subpage-aware `VmTable` / `GuestIo` (`RunnerGuestIo` / `WaveGuestIo`) probe hooks
      for 16 KiB Apple Silicon pages (`d0c2dc27a`, `233558ebf`, `ee8f0c183`, `b70159408`,
      `d3d55ae52`).
- [x] Resolve the `ucrt_cpp_names` L243 follow-up (`ucrt_cpp_names` passes `exit 0` at
      `c6536cc24`).
- [x] Resolve the `4` unchanged `sspicli.dll -> secur32.dll` `failing` forwards in
      `wine12_exports.tsv` (`a74c67e7a` added `AddSecurityPackage{A,W}`, `ExportSecurityContext`,
      and `LsaLogonUser` in `win32-bcrypt-sspi-ext`).
- [x] Complete the Blood `0.0.23` migration, `WaveHost` v2 completion, GPU/MoltenVK, PSPC, iOS,
      and parity campaign (`42` commits, `fe61a760d..f59db321f`, **`315`** Blood packages adding
      `port-runner-cli` and `win32-pspc`; `0` files touched in `crates/`, `games/`, `third_party/`,
      or `blood/workspace.blood`): migrated toolchain to `blood 0.0.23 (#d1b78d0b, store vintage
      #ce5d0f30)` with `BLOOD_DB` isolation and `llvm-objcopy --globalize-symbol` + `ranlib` in
      `scripts/build_ios_staticlibs.sh` (`99dbec9cf`), implemented all `14` remaining
      `port-ios-host` hooks (`23/23` live, `port_ios_log_path`, v6 static AOT adapter, flat iOS
      bundle auto-discovery; `5905d6900`, `a00bfdb46`, `259f43999`), added `validate_inactive_dsv`
      (`a4f7a29e6`), `win32-pspc` (`17` hooks) + `512 MiB` MSI cap (`d42f70b17`), suspended thread
      context / `HandleKind.Process` wait / `PORT_SHADER_BUILD` (`f59db321f`), and verified
      `blood check --all-errors` `0`, `tools/gen_*.py --check` `5/5`, `port-factory doctor`
      `11/11`, `audit_repo_hygiene.sh --doctor` `10/10` (Rust `doctor` `9/9`), `x86-verify`
      `99/99`, `win32-vulkan` `33/33`, `57/57` non-Wine, `37/1/2` GPU, `514/1,651` Wine, and
      `ios-bundle` `rc=0` / `ios-verify` `9/9`.
- [x] Complete `WaveHost` v2 op coverage (`184 / 184` live ops + additive `0x1406`
      `WAVE_OP_FORMAT_DIAGNOSTIC` in `436b01177`), eliminate both `exit 0` `missing_marker` Wine
      tests (`2 -> 0`: `zero_display74`, `zero_trace403`; `39e4fc728`), cut `RC_SEH_RPC` from `20`
      to `5` (`767f17297`, `e2b421a33`), expand shard host bridging to **`9,029 / 10,856`**
      (`83.2%`, `+849` vs. v4 `8,180 / 10,853`, semantic-live `9,044`) at `f278394d8` plus
      subsequent `win32u` / `user32` fixes (`3b1fc4030`, `3dde88333`; `19/19` `.a < 16 MiB`), and
      raise `wine_guest_corpus` from `372` to **`514 / 1,651`** (`31.13%`, **`+142 / 0 lost`** vs.
      `v3` `c6536cc24`, `+11 / 0 lost` vs. `v4` `e75d96041`, `0` crashes/timeouts) at `f59db321f`.
- [x] Complete the Wave 25 AOT-only, DXIL, 19-shard bridging, and Wine parity campaign
      (**`8ca9d55ac`**, `96` commits ahead of `117990f7c`, `98` ahead of `8680667ab`, Blood
      `0.0.23`; `6` files in `crates/dxil-metal/tools/moltenvk/` from `c6ec1e78d`, `0` in `games/`,
      `third_party/`, or `blood/workspace.blood`): closed all live 19-shard host bridge gaps
      (**`10,877 / 10,949` = `99.34%`**, `+1,105` vs. `9,772 / 10,863`, `0` `B->U`, `6/19` shards
      strict `100%`: `gdi-d2d`, `gfx`, `net`, `ole`, `mf`, `diag`; `72` remaining = `35` artifacts
      + `37` honestly deferred + **`0` live gaps**; `89/146` `lease_service` + `4` `unleased_hook`;
      `0` `kind` collisions / bit-63 handles / `0x1704` SCCs; `ord_distinct_va == 0u64`), reached
      **`390/392`** `crates/dxil-metal/` and **`588/590`** repo-wide tracked DXIL (all `588` live
      Metal 4.0 compiled, `2` negative controls), cleared SM2 `FSR code = 4` (`3,340 -> 0`,
      `e229ff4ad`), and verified full-stack AOT-only execution: **`57/57`** non-Wine core (`52/57`
      `PORT_AOT_STRICT=fail` / `--mode aot-strict`), **`40/40`** GPU (`MTL_DEBUG_LAYER=1`),
      **`1,570/1,651` (`95.09%`)** Wine (`+830 / 0` lost vs. `v24` `740/1,651`, `20/37` clusters
      cleared, `0` crash/timeout/skip/`compile_err`/`UNIMPLEMENTED`/`host_caveat_*`/`BUSY`-in-fails),
      **`1,748/1,748`** exiting AOT-only tests `runtime_jit_compiles == 0` (incl. `81/81` failing
      Wine + nested `zero_natural410`), **`586/586`** Blood unit tests (`23/23` suites), `port-runner`
      `144,293,003` B (`137.61 MiB`, `19/19` `.a < 16 MiB` `4.57–8.97 MiB`, `28/28` Apple-only),
      `8/8` AW2 canary `rc=124` (`0` bailouts, static `aot-only` `rt_jit_compiles=0`), `ios-verify`
      `9/9` (`43/43` Apple-only), and `audit_repo_hygiene.sh --doctor` `10/10` (Rust `doctor` `9/9`).
- [x] Complete the Wave 26 parity, Apple CryptoKit, DirectStorage, and quiet-machine verification
      campaign (**`896aef2b7`**, `15` commits ahead of `6530cbfc3`, `16` ahead of `v25`
      `8ca9d55ac`, `194/194` consecutive zero-conflict cherry-picks, `0` diffs in `crates/`,
      `games/`, `third_party/`, or `blood/workspace.blood`): added public Apple `CryptoKit`
      `@_cdecl` staticlib (`blood/native/cryptokit/`, `libaspf_cryptokit.a` `209,184` B macOS /
      `209,792` B iOS, `15/15` strong external `_aspf_ck*`, `0` weak, `0` private Apple SPI,
      `52e9ca4e1`), migrated all `10 -> 0` non-comment `std.crypto` references to `CommonCrypto`
      (`03031b816`, `6573f01b7`), expanded 19-shard bridges to **`10,917 / 10,989` (`99.34%`)**
      (`+40` bridged, `0` `B->U`, `72` rem = `35` artifacts + `37` deferred + `0` live gaps;
      `90/146` `lease_service` [`+1` `win32-kernel32-e`] + `4` `unleased_hook`), narrowed
      `RunnerBaseLayers` `685 -> 523` (`-162`, `896aef2b7`) below Blood `0.0.23`'s `dispatch` cap,
      and verified **`1,135/1,135`** unit tests (`70/70` sequential calls; `589/589` on `v25`
      `23`-suite subset, `+3`), **`57/57`** core (`52/57` strict), **`40/40`** GPU
      (`MTL_DEBUG_LAYER=1`, `117.17s`), **`1,748/1,748`** exiting AOT-only `rt_jit=0`,
      `port-runner` `145,831,659` B (`139.08 MiB`, `37/37` Apple-only, `19/19` shards `4.59–8.99
      MiB`), `8/8` AW2 canary `rc=124` (`Static.app` `720M` / `StaticT1.app` `727M`, `rt_jit=0`,
      `0` `allow-jit`), iOS `HelloProbe.app` `105M` (`44/44` Apple-only, `ios-verify` `9/9`, `0`
      `U _aspf_*`), and `audit_repo_hygiene.sh --doctor` `10/10` (Rust `doctor` `9/9`).
- [x] Close all **`81 / 81`** Wave 25 failing Wine tests (`896aef2b7`, `03031b816..18ba3eba4`): raw
      Wine reached **`1,650 / 1,651` (`99.94%`)** (`-j 6`, `20s`, `1,651/1,651` cache hits,
      `234.94s`); all **`81 / 81`** Wave 25 failures pass (`+81 / -1` raw vs. `v25` `1,570/1,651`,
      `+910 / -0` vs. `v24` `740/1,651`, `36/37` `v24` clusters at `0` rem raw / `910/911`); sole
      raw failure `zero_sync538` passes **`10/10`** solo + **`1/1`** standalone (tracked below).
      *(The `37` honestly deferred 19-shard bridge methods remain tracked in the deferred item at
      the bottom of this section.)*
- [x] Wave 26 runtime, capture, and hygiene follow-ups (`896aef2b7`): eliminated `zero_dlg132`
      `BUSY` (`03031b816`; `zero_dlg132` and `zero_ink323` now `busy=0`), migrated all `10`
      `std.crypto` digest calls to `CommonCrypto` (`03031b816`, `6573f01b7`; `0` non-comment
      `std.crypto`/`pkg/tls`), fixed Spider-Man 2 disk AOT relocation + DirectStorage GPU copy
      uploader/Win32 event sync + non-black splash capture (`6b55ec7c4`, `d819290be`; `8/8` disk
      AOT, `183` rt JIT vs. `58,415`, PNGs `60..3000` `25,207` B `"Sony Interactive Entertainment
      presents"`), and wired Overwatch `--trace-exceptions` / `PORT_TRACE_EXCEPTIONS` + `0xc0000005`
      loader remap and fiber/subpage/SEH fixes (`6b55ec7c4`, `6573f01b7`, `292f6a348`, `f7b0732c3`).
- [x] Resolve remaining Wave 26 Wine flake & `GetCursor` `BUSY` caveats (`aa1122662`, verified at
      `55323d3fd` & `721630fef`): fixed `zero_sync538` lost wakeup via `conn_confirm_gen`
      sample-before-signal (`0x1903:0x28`; passes main sweep `454 ms` at `55323d3fd` and `10/10` +
      `50/50` neighbors at `721630fef`), and cleared all `5/5` `PrintWindow`/`GetCursor` `BUSY`
      tests (`user32_dc`, `user32_window_shell`, `zero_bitmap282`, `zero_eudc369`,
      `zero_desktop298`; standalone `93/93` `rc=0, busy=0` at `55323d3fd`).
- [x] Clean up remaining Wave 26 shard/handle static-audit caveats (`aa1122662`): eliminated the
      unleased 2-node `0x1704` SCC `0x5B` (`win32-netapi32-core`) `<->` `0xA6`
      (`win32-t3-net-ras-3`, now `lease_service: true`; `1 -> 0` unleased SCCs, `0` `srvcli` refs
      left in `win32-shard-net/`), replaced all `6` + `1` raw hex `0x260E_` call sites
      (`0x260E_0012..14`) with named constants `W26_SHK_{PTP_ACTIVE,TP_CAPABLE,HW_MON_DPI}` (`0`
      remaining, `0` collisions), and updated `factory-doctor` `905/37 -> 907/35` assertions
      (`24/24` PASS). *(Pre-existing leased `0x1D <-> 0x25` static cycle is tracked below.)*
- [x] Advance Overwatch and Spider-Man 2 beyond their Wave 26 stops (`bf77ea3f4`, `e345dec5b`,
      `0d427ef5f`, `e327c01da`, `55323d3fd`): Overwatch cleared `+0x1c87e25` (subpage SSE2/straddle
      decode, burst exec, `WriteProcessMemory` RX upgrade, `WinVerifyTrust` verify routing,
      `CertGetCertificateChain` `p_time`/issuer-path ordering), reaching `7,124,984,569` steps
      (`55,661/55,661` exc resumed), `WinVerifyTrust("steam_api64.dll") -> hr=0x0`,
      `SteamAPI_Init(2357570) -> 0`, honest Steam-not-running `MessageBoxW`, and clean
      `ExitProcess(1)` matching Rust parity. Spider-Man 2 cleared the logo card (Tier-1/2 AIR-digest
      cache reconciliation, scaled PSO concurrency, mtime-ordered archive probing & `256` macOS
      archive cap, `ShowWindow` activation, LSE2 patch race, MetalFX guard, CRT `vsprintf`, overlay
      DLL fallback, and `[[runtime.sync_hooks]]` `2/2` verified), reaching crisp 1080p `GAME DATA`
      UI (`1stPres=9,657 ms`, `1,268` presents, `pso_ok=5,798/err=0`, `arc_hits=5,767` [`+31` mem =
      `100%`], `t1_comp=0`, `[dstorage]` `req=70,115 ok=70,114 fail=0 gd=1,720 tex=1,720`, `0`
      errors/faults on `Spider-Man2.exe`).
- [x] Complete the Wave 27 Blood `0.0.25` verification campaign (**`55323d3fd`** + polish
      **`721630fef`**, `12` commits ahead of `e52698d2c`, `175` files `+22,259/-878`, **`316`**
      packages; `0` diffs in `crates/`, `third_party/`, or `blood/workspace.blood`; only
      `games/spider-man-2/game.toml` `+23/-0` under `games/`): verified **`1,279/1,279`** unit tests
      (`78/78` sequential calls; `597/597` on `v25` `23`-suite subset, `+8`), **`57/57`** core
      (`52/57` strict), **`40/40`** GPU (`MTL_DEBUG_LAYER=1`, `120.11s`), `port-runner`
      `141,112,043` B (`134.57 MiB`, `48.39 GiB` RSS, **`38/38`** Apple-only adding
      `/usr/lib/libpcap.A.dylib`, `19/19` shards `4.55–8.88 MiB`), `8/8` AW2 canary `rc=124`
      (`Static.app` `718M` / `StaticT1.app` `721M`, `rt_jit=0`, `0` `allow-jit`), and
      `audit_repo_hygiene.sh --doctor` `10/10` (Rust `doctor` `9/9`).
- [x] Migrate to `blood 0.0.25` (`#e480e909`, `0f9d9bf6d`, `35` files): cut release `port-runner`
      RSS `-60.3%` (`122.03 -> 48.39 GiB`), `libport_ios_host_ios.a` RSS `-58.7%`
      (`136.99 -> 56.60 GiB`), clean runner `BLOOD_DB` `-61%` (`12G -> 4.7G`), `memo.pack` `-70.5%`
      (`8.11 -> 2.39 GiB`), and combined test stores `-83.3%` (`51G -> 8.5G`); fixed the `0.0.23`
      `RunnerBaseLayers` `685` `dispatch` cap (kept narrowed at `520`/`523`).
- [x] Implement **`22`** actionable deferred 19-shard bridge methods (`f7d907226`, deferred
      **`37 -> 15`**; `4` CoreCLR/hostfxr/Mono, `9` pcap, `1` `sh_browse_for_folder`, `5`
      Cohtml/PhysX middleware observer hooks, `3` interactive OS dialogs), plus `write_process_memory`
      (`e327c01da`): `s25_calibrate.py` reached **`10,942 / 10,991` (`99.55%`)** (`U->B=23, B->U=0,
      add_B=2, add_U=0`, `7/19` shards `100%` [`+wshell`], `92/146` `lease_service`, `0` live gaps).
- [x] Add clean-room zero-FFI `cubin-metal`, wire `cubin-audit`, and wire
      `MTL4FXFrameInterpolator` (`1b2b05a69`, `f9123e34a`, `e345dec5b`): `cubin-metal` (`316`th
      package, `caps: []`) passes `11/11` with `25/25` live `xcrun metal` compiles; `cubin-audit`
      translates AW2 **`352/352`** default (`2.78s`) & **`704/704`** `--nax both` (`6.21s`, `125`
      NAX MMA), `0` failures; `MTL4FXFrameInterpolator` is wired (live `128x128` test PASS under
      `MTL_DEBUG_LAYER=1`).
- [x] Physical iOS `HelloProbe.app` install + CoreDevice `disconnected -> available` mapping
      (`9acd22ebd`, verified at `55323d3fd`): signed `HelloProbe.app` `113M` (`hello` `118,373,056`
      B) passes `ios-verify` `9/9`, `codesign` PASS, `44/44` Apple-only (`0`
      `pcap`/`AppKit`/`CoreWLAN`/`IOKit`/`OpenCL`/`CUPS`/`Carbon`), `0` `allow-jit`, `0` `U _aspf_*`;
      `ios-install` `rc=0` (`13.75s`) & `ios-uninstall` `rc=0` succeeded on physical iPhone (`iOS 27.4`).
      *(Physical launch tracked open below.)*
- [x] Wave 27 `win32-shard-win32u` polish (**`721630fef`**, cherry-pick of `b55f1fce3`, `4` files
      `+107/-4`): added `1000 ms` unsigned `wrapping_sub` RIT tick throttle in `wb_publish_rit_tick`
      (`zero_cit505` `L37`) and dispatched `wb5f_vblank_step` unlocked with `timeout_ns = 0` wait on
      `SLOT_WIN32U_B` (`zero_vblank675` `L563` AB-BA lock inversion). Verified `win32-shard-win32u`
      `9/9`, `0` lint findings, `18/19` shards byte-identical (`libwwin32u.a` `7,573,352` B),
      `zero_cit505` `30/30` `-j 6`, `zero_vblank675` `30/30` solo + `30/30` `-j 6`, `zero_sync538`
      `10/10` + `50/50` neighbors, `57/57` core, **`1,651/1,651` raw Wine PASS** (`37/37` clusters),
      and `1,708/1,708` `rt_jit=0`.
- [ ] Execute signed `HelloProbe.app` on a paired physical iPhone (`iOS 27.4`): blocked solely by
      the device lock screen (`FBSOpenApplicationErrorDomain error 7 (Locked)`). Re-checked at
      `1bbf145e2` (Blood `0.0.26`): `libport_ios_host_ios.a` `116.74 MiB` (`46.96 GiB` RSS),
      `HelloProbe.app` `101M`, `0` `allow-jit`, `ios-verify` `9/9`, `codesign --verify` PASS, and
      `port-factory ios-install` PASS (`9.04s`) — unlock device to execute. *(At `389ea1bd2`,
      read-only `devicectl` showed `0` connected/unlocked physical iOS devices, so the iOS build
      and launch were skipped.)*
- [ ] Verify Overwatch with a live running Steam client: requires a running macOS Steam client for
      `SteamAPI_Init(2357570)`; at `14c35655a` Blood exits `ExitProcess(1)` matching Rust parity
      (`32.56s`, `6,221,821,442` steps, `45,319/45,319` exc, `subpage_av=457`; `8bffc67af` `-v`
      confirmed `WinVerifyTrust("steam_api64.dll") -> hr=0x0` and honest Steam-not-running
      `MessageBoxW`).
- [x] Implement optional `W3b` (`0x3D..0x42`) behavioral parity (`9840dd974` D3DX9/10/11 +
      `4f1d8d022` DirectWrite `0x42` / D2D1 / WIC / GDI+).
- [x] Close all `37 / 37` runnable non-DXC GPU corpus cases (`9` pass / `15` fail / `16` skip ->
      **`37` pass / `1` fail / `2` skip** at `f59db321f`): offline Tier-1 `.metallib` cache/prewarm
      via `.Process`-capable `port-runner-cli` (`a00bfdb46`) + non-blocking async worker pool
      (`632799e6d`), `d3d11_frame.png` (`a00bfdb46`) and `vk_frame.png` (`e75d96041`) readback,
      stream-output GS and DXIL SM 6.x GS + HS/DS emulation (`a4f7a29e6`),
      `advanced_guest_{execution,archive}` DXR bad-SBT/AS-MS (`4c7ba3ca6`), and MoltenVK
      including all `6` whole-program shader-store tests (`d9f22e9f3`, `d4d8b38d6`, `01d8257eb`).
- [x] Close the `3` remaining external-tool-gated GPU corpus cases at `f59db321f`:
      `d3d10_compile_shader_readback` & `external_whole_programs` (`89d7a8b73`) and
      `signed_playback` (`64f592660`) all **PASS** with `DXC_DYLIB`, `naga-wgsl2spv`, and
      `PORT_TEST_VULKAN_STORE_OUT`; full 40-case GPU corpus **`40 pass / 0 fail / 0 skip`** on
      `31427b17b` (`111.28s`). *(See Vulkan guest admission above for the separate upstream
      MoltenVK 1.4.0 `MVKSwapchain.mm:492,510-513` intermittent `metadata_external` race: `39/1/0`
      on `8680667ab`, `5/7` initial / `23/25` harness / `121/200` standalone ObjC repro, `40/0/0`
      full pass on `31427b17b`.)*
- [x] Align `port-factory prune-plan` `skipped_symlinks` metadata with `tools/plan_game_shards.py`
      (`d42f70b17`).
- [x] Migrate to `blood 0.0.23` (`#d1b78d0b`, store vintage `#ce5d0f30`) and resolve targeted build
      limits (`99dbec9cf`): `port-runner` release build peaks at `89.50 GiB` RSS (historical
      `0.0.21` full `65/65` test close was `145.21 GiB`; single-test `-k` `port-runner` runs on
      `0.0.23` are `92.80–94.42 GiB`), `_port_static_aot_{register_desc,host_xfer}` in
      `libport_ios_host_ios.a` are globalized to `T` via `llvm-objcopy --globalize-symbol` +
      `ranlib`, and all `k2-objects/` files remain `< 128 MiB` (max `77.98 MiB`
      `scan-table.v19.release`).
- [ ] Track/resolve remaining upstream `blood 0.0.26` compiler limits (`anomalyco/blood` source not
      in workspace; `Ffi.ios` remains absent in `0.0.26`, build RSS & `test --list` measured on
      `0.0.26` at `9f83b6527`, other caveats kept from `0.0.25` unless noted): multi-package
      `blood test` cohort `memo.a` bloat (run one `packages/<name>` per execution), mixed-profile
      `BLOOD_DB` stall (never mix `--release` and `--release --opt s --lto off` in one DB),
      empty-DB or post-`blood lint` / post-workspace-check `blood test` catalog refusal (prime a
      separate test DB via single-package `blood check packages/<pkg>`), `Ffi.ios` missing /
      `--emit staticlib` rejects `-l`/`-framework` link flags (removing the APFS-CoW manifest-strip
      workaround and macOS `libaot_*.dylib` workaround), `ios-arm64 --lto thin`
      `AArch64ISD::PMULL` crash on `std.hash.crc32_from` (observed on `0.0.25`), native
      `_port_static_aot_*` export (removing the `llvm-objcopy` post-step), `4` non-`k2-objects`
      store blobs `>= 128 MiB` (observed on `0.0.25`: max `k2-cache/build/memo.pack`
      **`2.56 GiB`** at `8bffc67af`; on `0.0.26` at `9f83b6527`, all `380` clean-build
      `k2-objects/` remain `< 128 MiB`, max **`106.20 MiB`** / `111,355,697` B, `21.80 MiB`
      headroom, `scan-table.v22.release` [was `109.97 MiB` `scan-table.v20.release` at
      `14c35655a`]), and remaining `port-runner` RSS (on `0.0.26` at `9f83b6527`: release
      **`46.76 GiB`** [`-8.4%` vs. `51.06 GiB` on `0.0.25`], `libport_ios_host_ios.a`
      **`46.80 GiB`** [`-21.3%` vs. `59.43 GiB`], `blood check` **`13.47 GiB`** [`-25.9%` vs.
      `18.19 GiB`]; on `0.0.25`, single-test `-k --release` `20.22–48.54 GiB` at `1a57147a2`,
      5-test `subpage` **`75.06 GiB`** at `8bffc67af`). *(Workspace-wide `blood test --list` hang
      is **FIXED** in `0.0.26`: now plan-only (`4,401` tests at `aa3119c38`; finishing in `1.64s` /
      `4,300` tests / `537 MiB` RSS on `9f83b6527`). The `0.0.23` `RunnerBaseLayers` `685` `dispatch` cap is **FIXED** in `0.0.25`; kept
      narrowed at `545` non-test lines.)*
- [x] Re-verify `Static.app` at `f59db321f` (`35e52f55b`): `Verified: bundle=PASS codesign=PASS`,
      `18` `libaot_*.dylib` (`14` base + `4` extra, `642.50 MiB`), `15` attached at runtime
      (including `CChromaEditorLibrary64.dll` = `19,736` blocks -> `3,182,883` blocks /
      `631,229,856` B), `0` `allow-jit`, `"game_dir": "alan-wake-2"`. Root-caused slow cold `lib=`
      to macOS 27.3 `MTL4Compiler` per-bundle `libraries.data` isolation vs. the warm unbundled
      parent-dir cache; `--precompiled-shaders` (`314` `.metallib`s, `6,520,301` B, auto-loaded
      with zero env vars in `StaticT1.app`) dropped cold `lib=` from `139,037` to `77 ms`
      (`1,806×`) and raised warm 30s presents from `9` to `567` (`63×`). In controlled A/B
      (`35e52f55b`), seeding `653` `.metallib`s yielded `532` cold / `596` warm presents, and
      `CChroma` attach cut fresh-cold worker `interp_insns` by `-34.0%` (`29.76M -> 19.63M`).
- [x] Narrow the remaining `aot-only` base-14 `interp_insns` cold-start gap on `Static.app`
      (`b36e4c4b0`, verified at `8680667ab`): `StaticT1.app` main `interp_insns` cut **`-95.0%` /
      `-95.8%`** (`16.16M -> 810k` cold, `21.81M -> 916k` warm — down to the `ic_miss` baseline
      `758k` / `861k`), `static_t1_warm30` `1stPres` **`11,326 -> 7,107 ms`** traced /
      **`6,978 ms`** untraced (presents **`567 -> 2,351`** traced / **`2,570`** untraced),
      `static_cold30` **`4 -> 1,007`** presents (traced; `1,400` untraced, reusing default bundle
      ID `libraries.data`), `static_warm30` **`9 -> 1,890`** presents (traced; `2,590` untraced),
      and `static_t1_cold30` **`9 -> 853`** presents (traced; `833` untraced, `1stPres 11,779 ms` /
      `11,327 ms` on a fresh empty bundle ID compiling `85` newly reached stages beyond `323`
      bundled `.metallib`s).
- [x] Implement `set_last_write_time_ft` via `std.sys.Fs.set_times` (`utimensat`, `a00bfdb46`),
      achieve `native-dxbc` `Strict == Compat` `241/243` (`+143` live-compiled Metal 4.0 shaders
      in `d9f22e9f3`), and catalog all `7` AW2 DXIL Rust-parity offsets in
      `amd_fidelityfx_framegeneration_dx12.dll:.rdata` (`4` `nonuniform_group_sync`:
      `0x243a440`, `0x2444650`, `0x2446220`, `0x245c470`; `2` `undef_phi_private_storage`:
      `0xecaa40`, `0x1e2b210`; `1` `atomic_int64_typed_resource`: `0x23858f0`) — exact `100%`
      Rust parity on `1,236 / 1,767` AW2 and `374 / 392` tracked DXIL shaders.
- [ ] Track remaining upstream/external/hardware shader declines (`8bffc67af` / `14c35655a`):
      tracked DXIL is **`390 / 392`** `tests/fixtures/dxil-metal/` (formerly `crates/dxil-metal/`;
      standalone `380/392`, stage-aware routed `390/392`) and **`588 / 590`** repo-wide (`1a57147a2`, locked by `native-dxil` `26/26` at
      `8bffc67af`; all `588` live Metal 4.0 compiled, `0` invalid), leaving only **`2`**
      intentional `.dxil` negative controls (`split_sync.dxil`, `include_helpers.dxil` —
      intentionally rejected, not bugs). Game PE32+ `--translate-only` scans (`8bffc67af`, `0`
      invalid/failed, `strict == compat`): SM2 **`3,241 / 3,242`** (`99.97%`, `100.0%` executable,
      `+75` via `W29-S1..S5`: `1,732/1,733` `dxil-sm6`, `1,279/1,279` `dxbc-sm45`, `230/230`
      `spirv`; sole `1` = `C5c` empty metadata-only `lib_6_6` stub `"empty DXIL library (0
      functions, no RDAT function table)"`; `dstoragecore.dll` `30/30` live Metal 4.0 `.metallib`),
      OW **`736 / 892`** (`82.51%`, `+4`, `156` AMD AGS `0x7fff0ade`, `100.0%` non-AGS), and AW2
      **`1,437 / 1,767`** (`330` AMD AGS UAV shaders: `174` upscaler + `156` framegen). Note live
      DXR 1.0/1.1 `CreateStateObject`/`AddToStateObject`/`SetPipelineState1`/`DispatchRays` is wired
      via `d3d12-extras` -> `d3d12-cmdlist` -> `win32-d3d12-com` (gated behind `PORT_DXR=1` in
      `CheckFeatureSupport`; `shader-hub` precompile remains offline translation/compile only;
      `ExecuteIndirect(DispatchRays)` executes on GPU from `DEFAULT`-heap arg/count buffers via
      `pf_rt_prepare_indirect` + `dispatch_threads_indirect` [keeping CPU-expanded path for
      CPU-accessible buffers], live & replay both honor `EXISTING_COLLECTION` non-empty `pExports`
      filter/rename, and offline `d3d12-replay` DXR replays ops `115`/`116`, `DEFAULT`-heap
      indirect args/counts, and SBT local-root `.Descriptor`/`.DescriptorTable` relocation, with
      legacy ops `18`/`19`, `DEFAULT` arg + local-root `.Descriptor`/`.DescriptorTable`, and
      `dxil-bind/ray.blood:231,234,237` kept honestly `.Unsupported`). In
      `cubin-metal` (`v22`, `cbb7d5474` + `b6d2d3825`), the `3` legacy OW
      `3.7.10.0/sl/nvngx_dlssg.dll` `sured.p.{max,min}.2d.b64.zero` kernels are **closed in Wave 29
      (`1,120/1,120` & `1,566/1,566`; `--nax both`: `2,240/2,240` & `3,132/3,132`)**.
- [x] Complete deferred `port-factory` CLI & PSPC/process hooks (`d42f70b17`, `a00bfdb46`):
      `port-factory` is now `87` ported / `0` partial / `4` Rust-crate-only (down from `7`
      unimplemented; `ios-bundle`, `store`, `boot-triage`, `cubin-audit`, `launcher`, and
      `launcher-app` are all wired), `win32-pspc` (`17` hooks) & `512 MiB` MSI cap are done, and
      `port-runner-cli` wires `RunnerProcessSpawner` (`0x0908`) for native host commands (while
      keeping `port-runner` and `port-ios-host` `.Process`-free and intentionally rejecting Windows
      `.exe`/`.bat`/`.cmd` and drive/backslash paths pending async PE child re-exec + handle
      inheritance).
- [ ] Implement remaining honestly deferred runtime/tool items only where needed: raw SASS-only
      ELF `cubin` (`0` on disk across all `13` distinct DLLs), optional live `PORT_NR=1`
      post-upscale hook in `d3d12-extras`/`port-runner` (isolated `opendlss-nr-metal` is ported in
      `dd262af9a`/`a4fa67ef1` and linked by `d3d12-replay`; live hook intentionally unwired since
      no shipping game distributes OpenDLSS-NR weights), `--root-msc`/`--linear-msc` and guarded
      `PFCDSP` replay in `d3d12-replay` (all `5/5` specialist flags `--dispatch`,
      `--measure-dispatch`, `--nr-bench`, `--nr-parity`, `--nr-compare` are live in
      `982791ccd`/`aa3119c38`), GPU-indirect `ExecuteIndirect(DispatchRays)` caps
      (`max_command_count <= 4096`, `va_ranges <= 65_536`, non-DXIL-linked state object ->
      `E_NOTIMPL`, `RT_FAULT_INDIRECT_SBT_OVERFLOW` on pool overflow; `DEFAULT`-heap GPU execution
      landed in `feb3a9d34`), `dxil-bind/ray.blood:231,234,237` (shader-referenced local-root
      `TypedBuffer`/`AccelerationStructure`/textures/samplers), and remaining offline `d3d12-replay`
      DXR edge cases (legacy header-only ops `18`/`19`, `DEFAULT` arg + local-root
      `.Descriptor`/`.DescriptorTable`, optional shader-ID remap for non-ASPF traces, and
      cross-adapter undersized scratch substitution; live DXR 1.0/1.1 is wired behind `PORT_DXR=1`,
      and offline DXR replay covers ops `115`/`116`, AS builds, `EXISTING_COLLECTION` `pExports`
      filter/rename, SBT local-root `.Descriptor`/`.DescriptorTable` relocation, and direct/indirect
      `DispatchRays` incl. `DEFAULT`-heap args/counts in `53101f2d7`/`54b60f8ff`/`01e19b4f6`/
      `5b875cc36`). *(All **`15/15`** deferred `(B)` 19-shard bridge methods are now
      **closed** — `12/15` in Wave 28 + the final `3/15` in Wave 29 [`b79f3b864`, `8eb833c66`,
      `161ad5515`: `initiate_system_shutdown`, `wlan_enum_interfaces`, `winusb_open_device`],
      raising `s25_calibrate.py` from `10,954` to **`10,957 / 10,991` (`99.69%`)** [`0` deferred,
      `34` verified non-gap artifacts -> `10,991/10,991` real methods, `10/19` shards strict
      `100.0%`]. `needs_guest_io` is likewise **closed** across all sharded leaves in Wave 29:
      **`9/146 -> 146/146` (`100.0%`)** [`e6a3134ee`, `192e89893`, `a984c7ddd`, `8bffc67af`].
      Upstream `blood 0.0.26` limits, the `2` intentional `.dxil` negative controls, and physical
      iPhone launch are tracked above.)*
- [x] Minor / pre-existing Wave 27 follow-ups (all `5` closed in Wave 28; `live-ctl` input events
      also wired in `df6b68b4f`/`1a57147a2`): (1) `zero_scn389` `L509`/`L519` flake fixed in
      `d807746d7` (wait on `SLOT_UGA` in message dispatch; **`70/70` solo + `70/70` `-j 6`**
      combined across `#2054`+`#2059`, `busy=0, rt_jit=0`); (2) static direct-slot `0x1704` SCC
      `0x1D` (`win32-ntdll-b`) `<->` `0x25` (`win32-kernel32-f`) broken in `df6b68b4f` (**`0`**
      direct-slot SCCs; `2` pre-existing wrapper-hidden SCCs tracked below); (3) Rust
      `crates/port-factory/src/ios_bundle/device.rs` CoreDevice `disconnected -> available` aligned
      in `df6b68b4f` (`ios_bundle::device` `7/7`, `0` warn); (4) `needs_guest_io: true` wired on
      `win32-user32-{core,b,c,d}` + `WaveGuestIo` in `3b306ce05` (`9/146`; expanded to
      **`146/146` (`100.0%`)** in Wave 29 via `8bffc67af`); and (5)
      `x86-jit-exec` 4 KiB `SubpageCodeFetch` + `port-runner` wiring landed in
      `a0fc9aa48`/`3582b5acf`/`e445c1938` (`subpage` `5/5`).
- [ ] Open Wave 28 follow-ups (`e445c1938`, `26` commits ahead of `3a64e2db2`): (1) ~~Spider-Man 2
      soft-edged dark rectangular foreground blocks in Brooklyn gameplay + `8× [NxUpscaler] Failed
      to evalulate FSR, code = 3` / `0x80070057` (`CmdList#9` at `spider-man2.exe+0x2ccf4e1`) on
      menu→gameplay transition~~ **closed in Wave 30** (`dd6b8eb62` wired
      `PORT_CS_IMPLICIT_UAV_BARRIER` [default OFF, env > `game.toml` > `false`]; `fc7cf0c2a` keyed
      MetalFX scalers on full descriptors, cached/clamped fallback spatial scalers without
      poisoning guest command lists, and preserved `cmdlist_close` `last_error_msg`; `0/18` black
      tiles, `0/0 px` static hover flicker, `0` FSR `code = 3`, `0` `0x80070057`, `0` `MTLDebug`
      under `MTL_DEBUG_LAYER=1`); ~~`live-ctl` `moveto` hover quirk on `2` startup screens~~
      **closed in Wave 35** (`06b20da16`; confirmation modals still need keyboard `left`+`space`);
      ~~`PORT_VSYNC`~~ **wired in Wave 34** (`49922d9d3`); ~~`PORT_SHADER_PSO_OPT_V2` graphics-PSO
      `opt_noop_disable`~~ **wired in Wave 35** (`06b20da16`; MSC reflection retired);
      ~~`PORT_NATIVE_ADMISSION`~~ **removed from `games/spider-man-2/game.toml` in Wave 36**
      (`1e2efaad2`, marked `[legacy no-op]` in `knobs_data.blood`; `5 from game.toml`); (2)
      ~~Spider-Man 2 `PORT_DLSS=1 PORT_DLSS45=1` live DLSS frame evaluation~~ **closed in Wave
      34c** (`c1913e970`, `c62946d9c`; live Streamline UI `DLSS` -> `dlss45_metal` persisted after
      `ACCEPT`, `0x` `Failed to evaluate DLSS`, `[dlss45] summary evals=3361`, `0/9` black tiles,
      `0` `MTLDebug`/`AGX`/`BUSY`/`FSR, code = 3`/`0x80070057`; `DLSSG` frame generation was kept
      `OFF`, and `nvidia.blood`/`xess.blood` `0u32`-format follow-ups are closed in Wave 35
      `d1a91adad`); (3)
      ~~`zero_profile498` single expected `BUSY` on `CPrivateProfileCache_Save` `0xffff400075000040`
      (`win32-winstorage-d` `#127`)~~ **closed in Wave 34** (`32230def2`; passes with `busy=0`,
      `57 ms` direct, `rt_jit=0`, `0` hits in Wine corpus `BUSY` log; the remaining `27` `BUSY`
      lines across `24` other passing Wine tests are **closed in Wave 35** [`9eef7f80e`..`c88eed003`,
      `0` lines / `0` tests]); (4) `2`
      pre-existing inter-procedural wrapper-hidden `0x1704` SCCs
      (`0x1E -> 0x22 -> 0x1C -> 0x23 -> 0x1E` and `0x50 <-> 0x51`); (5) ~~`3` legacy OW
      `3.7.10.0/sl/nvngx_dlssg.dll` `sured.p.{max,min}.2d.b64.zero` kernels (`fb[50,95,97]`)~~
      **closed in Wave 29** (`cbb7d5474` + `b6d2d3825`: `1,120/1,120` & `1,566/1,566`); (6)
      ~~`AW2_GAME_DIR` not yet wired into `RunnerEnv` `legacy_game_dir` in
      `blood/packages/port-runner/env_log.blood`~~ **closed in Wave 30** (`18a153dad`); and (7)
      ~~AW2 `univ_cold30`/`univ_warm45` elevated `lib` compile time at `1a57147a2`
      (`366.5s`/`833.9s` vs. `aw2_cold30`/`aw2_warm45` `204 ms`/`169 ms`)~~ **resolved in Wave 34**
      (`c1913e970`, `49922d9d3`; confirmed cold `MTLCompilerService` XPC compile + `CompileLimiter`
      wait, not a Blood regression — see below).
- [ ] Open / minor Wave 29 follow-ups (`14c35655a`, `31` commits ahead of `a19b82050`):
  - `4` WinUSB Tier-2 transfer APIs (`ReadPipe`, `WritePipe`, `ControlTransfer`,
    `GetOverlappedResult` remain `ERROR_NOT_SUPPORTED`; Tier-1 covers `18/22`) + optional `SetupDi`
    USB device sync.
  - `host_bridge*.blood` (`6,085` raw calls across `245` files) and `59` non-sharded `win32-*`
    packages (orthogonal to the completed `146/146` sharded-leaf `needs_guest_io` migration).
  - `token_default_privileges()` LUID `19` (`SeShutdownPrivilege`) disabled seed if ever needed by
    a guest calling `ExitWindowsEx` (currently only LUID `23` `SeChangeNotifyPrivilege` is seeded,
    so default-token `AdjustTokenPrivileges(SeShutdownPrivilege)` returns `ERROR_NOT_ALL_ASSIGNED`
    unless LUID `19` is already present).
  - ~~`d3d12-pipeline/gs_tess_fetch.blood` dead `priv` copies (`GS_PAYLOAD_MSL`, `GS_OBJECT_MSL`,
    `gs_varying_user`, `gs_mask_lanes`, `gs_scalar_vec_type`, `gs_is_contiguous_lanes`) left
    untouched by `527ef2bc2`.~~ **Closed in Wave 34** (`b9acc9283`).
  - ~~`4` pre-existing `d3d12-extras` tests failing under `MTL_SHADER_VALIDATION=1` due to
    `indirect_icb.blood:811` (`inheritBuffers = true` required on `MTLIndirectCommandBuffer`;
    `cubin_rt` passes `5/5`).~~ **Closed in Wave 34** (`b9acc9283`; `4` tests updated,
    `indirect_icb.blood` runtime guards kept, `37/37` both on & off).
  - `2` pre-existing inline `test` blocks in `win32-shard-shell/host_bridge_w25_b.blood:1244,1341`.
  - Optional `-Wunused-const-variable` LUT deduplication in `dxil-emit/ray.blood:271` (`38`
    warnings compiling SM2 `C5b` `16` exports, `0` errors).
- [x] **Waves 32–34 runtime, CI, diagnostics & Streamline DLSS (`325ca2457..c62946d9c`, `10`
      commits, Blood `0.0.26`):**
  - `325ca2457` (Wave 32): `SLOT_NT` concurrent-lookup race fix (`41` converted, `16` kept) + `3`
    companion races; `nt_io_cancel` green (`100/100`).
  - `e77b1864b` (Wave 33): hosted CI (`xcode-27` + Xcode `27.3+` for Metal 4.1 SDK, explicit skip
    on `gen_blood_ordinals.py --check` when optional `third_party/wine-12` is absent) — run
    `52451997466` passed both jobs.
  - `1bbf145e2` (Wave 33): `SLOT_K32` concurrent-lookup audit (`7` converted, `3` kept).
  - `b9acc9283` (Wave 34): updated `4` `d3d12-extras` tests for `MTL_SHADER_VALIDATION=1`
    (`indirect_icb.blood` runtime guards kept; `37/37` both on & off) and removed `6` dead `priv`
    items in `d3d12-pipeline/gs_tess_fetch.blood`.
  - `406b92fbb` (Wave 34): retired obsolete `create_raytracing_pipeline()` stub (`0` hits
    repo-wide) and refreshed DXR docs.
  - `32230def2` (Wave 34): leased `CPrivateProfileCache_Save` (export `4`, `0xffff400075000040`,
    `win32-winstorage-d`); `zero_profile498` now passes with `busy=0` (`57 ms` direct, `rt_jit=0`,
    `0` hits in Wine corpus `BUSY` log).
  - `c1913e970` (Wave 34): added `[dlss45]` lifecycle logs +
    `PsoBuildStats.{lib_wait_ns,lib_compile_ns}` split.
  - `df4dc57d8` (Wave 34): `SLOT_REG`/`SLOT_CRT`/`SLOT_UGA` concurrent-lookup audit (`67`
    converted: `3` `SLOT_REG`, `1` `SLOT_CRT`, `63` `SLOT_UGA`; `115` total converted across Waves
    32–34; `with_{winmm,ws2,com}_slot` have `0` prod sites; `1` unsafe-to-wait prod site
    `runtime.blood:5952` `RunnerExternalHandleHook.try_close` kept & documented inline).
  - `49922d9d3` (Wave 34): wired `PORT_VSYNC` (`PORT_VSYNC > AW2_VSYNC > game.toml > true`) via
    `SharedMeta` -> `D3d12ComState` -> `D3d12Device` -> `Swapchain` +
    `port-runner-cli/async_proc.blood`; documented `PORT_NATIVE_ADMISSION` (unwired no-op; removed
    from `games/spider-man-2/game.toml` in Wave 36 `1e2efaad2`) and
    `PORT_SHADER_PSO_OPT_V2` (MSC reflection retired; graphics-PSO `opt_noop_disable` deferred) in
    `games/spider-man-2/game.toml`; appended `lib_w=`/`lib_c=` to `[gpu-pso]` and `[gpu-summary]`.
  - `c62946d9c` (Wave 34c): populated `color_format`/`depth_format`/`motion_format`/`output_format`
    in `win32-gpu-vendor/streamline.blood` (`SL_FEATURE_DLSS` & `SL_FEATURE_DLSS_RR`), added
    DRS/format-keyed scaler handle lifecycle + spatial fallback + honest
    `E_INVALIDARG -> SL_RESULT_ERROR_INVALID_PARAMETER`, and added exit-time
    `[dlss45] summary evals=$n` (`gpu_bridge.blood`/`ext_dispatch.blood`).
  - **Housekeeping & verification:** reclaimed `146 GiB` from legacy Cargo `target/` in the main
    local checkout (`re/ghidra/` preserved). At `49922d9d3`: `blood check --all-errors` `0` err /
    `0` warn (`14.31 GiB` RSS), `gen_*.py --check` `5/5`, `audit_repo_hygiene.sh --doctor` `10/10`
    (doctor `11 ok`), `31/31` distinct targeted release tests (`MTL_DEBUG_LAYER=1`), full guest
    corpus **`1,748/1,748`** raw PASS (`57/57` core, `40/40` GPU `MTL_DEBUG_LAYER=1`, `1,651/1,651`
    Wine, `rt_jit=0`, `0` `MTLDebug`; `52/57` `aot-strict` core), and AW2 canary resolved Wave 28's
    `lib=` spike (cold `1stPres=13,212 ms`, `pso=1,158/0`, `lib=1,173,076 ms` [`lib_w=327,007`
    (`27.9%`), `lib_c=788,785` (`67.2%`)] -> warm `1stPres=5,940 ms`, `arc=1,126/1,158`
    [`97.24%`], `lib=138 ms` [`lib_w=0`, `lib_c=119`]; confirmed cold `MTLCompilerService` XPC
    compile + `CompileLimiter` wait vs. Wave 28's `366.5s`/`833.9s` [`1,200.4s` sum], not a Blood
    regression). At `c62946d9c`: `win32-gpu-vendor` `31/31`, `w30_fix` `2/2`, `w34b` `2/2`, `w34c`
    `1/1`, GPU corpus `40/40` (`MTL_DEBUG_LAYER=1`, `rt_jit=0`, `0` `MTLDebug`), and live SM2
    Streamline UI `DLSS` + `dlss45_metal` (`MTL_DEBUG_LAYER=1`) persisted `UPSCALE METHOD -> DLSS`
    after `ACCEPT` (`0x` `Failed to evaluate DLSS`, down from `203x`),
    `ConvertScreenToRenderRes: 1114x626 (min 640x360, max 1920x1080)`,
    `[dlss45] summary evals=3361`, `0/9` black tiles, `0` `MTLDebug`/`AGX`/`BUSY`/`FSR, code = 3`/
    `0x80070057`. At `1bbf145e2`: iOS Step 5 re-check (`libport_ios_host_ios.a` `116.74 MiB`,
    `46.96 GiB` RSS, `HelloProbe.app` `101M`, `0` `allow-jit`, `ios-verify` `9/9`,
    `codesign --verify` PASS, `port-factory ios-install` PASS `9.04s` on a paired physical iPhone
    [`iOS 27.4`]; launch blocked by lock screen `FBSOpenApplicationErrorDomain error 7 (Locked)`).
- [x] **Wave 32–34 follow-ups (`c62946d9c` — all `4` code items closed in Wave 35; remaining items
      carried into Wave 35 follow-ups below):**
  - ~~`win32-gpu-vendor/nvidia.blood:454-487` (`SUPER_SAMPLING`/`RAY_RECONSTRUCTION`) and
    `xess.blood:502-570` (`xess_init_with_hook`) `0u32` formats at create/init time.~~ **Closed in
    Wave 35** (`d1a91adad`).
  - ~~Unrelated pre-existing `SIGABRT` under `MTL_DEBUG_LAYER=1` on Spider-Man 2 `QUIT TO MAIN MENU`
    (`MTL4DebugCommandEncoder barrierAfterEncoderStages:beforeEncoderStages:visibilityOptions:]:213`).~~
    **Closed in Wave 35** (`b3b477165`, `092efebe2`).
  - ~~`PORT_SHADER_PSO_OPT_V2` graphics-PSO `opt_noop_disable` wiring and `live-ctl` `moveto`
    hover quirk on `2` startup screens.~~ **Closed in Wave 35** (`06b20da16`; `PORT_NATIVE_ADMISSION`
    and modal keyboard note carried below).
  - ~~`27` remaining `BUSY` lines across `24` other passing Wine tests at `49922d9d3`.~~ **Closed
    in Wave 35** (`9eef7f80e`..`c88eed003`; `0` lines / `0` tests).
- [x] **Wave 35 GPU, DXR, runtime & Wine `BUSY` closure (`4070beb64..c88eed003`, `12` commits,
      Blood `0.0.26`):**
  - `d1a91adad`: deferred NGX (`nvidia.blood` SR/RR) and XeSS (`xess.blood`) scaler creation to
    first evaluate/execute with 4-format `resource_dxgi_format`, DRS/format-keyed lifecycle,
    spatial fallback, and honest `E_INVALIDARG` (`win32-gpu-vendor` `33/33`).
  - `2abe27b80`: implemented `ExecuteIndirect(DispatchRays)` in `d3d12-extras` (CPU-expanded
    104-byte `D3D12_DISPATCH_RAYS_DESC`, count clamp, root args, fault tracking; `DEFAULT`
    arg/count buffers fail honestly with `E_NOTIMPL` / `BRIDGE_DISPATCH_RAYS_INDIRECT` because
    `MacOSX27.3.sdk` Metal 4 lacks a native indirect `dispatchRays`/ICB selector; `39/39` with
    `MTL_DEBUG_LAYER=1` and `MTL_SHADER_VALIDATION=1`).
  - `b3b477165`: enforced valid Metal 4 render-encoder intra-pass barrier stages (fixed
    `MTL4DebugCommandEncoder barrierAfterEncoderStages` `:213` TBDR asymmetry —
    `afterEncoderStages` on `MTL4RenderCommandEncoder` only accepts
    `MTLStageVertex | MTLStageObject | MTLStageMesh` [`0x19`]; splits render pass with
    `STORE`/`LOAD` + `barrierAfterQueueStages` when `STAGE_FRAGMENT`/`STAGE_TILE` produces writes;
    fixed both `d3d12-cmdlist` [`40/40`] and `vulkan-pipeline` [`10/10`]).
  - `06b20da16`: wired `PORT_SHADER_PSO_OPT_V2` (`PORT_SHADER_PSO_OPT_V2 > AW2_SHADER_PSO_OPT_V2 >
    game.toml > false` to `win32-d3d12-com/{device,pso_mesh_async}.blood` `opt_noop_disable`,
    `is_effective_blend_noop` audited sound); fixed `live-ctl moveto` (raw mouse delta,
    `GetCapture`, `ClipCursor`, extent scaling); guarded `clang` LTO in
    `scripts/build_port_runner.sh` (`ensure_darwin_clang_lto`).
  - `092efebe2`: wired `ExecuteIndirect` `.DispatchRays` COM entry in
    `win32-d3d12-com/cmdlist.blood` (`36/36`) and fixed the render-encoder barrier split in
    `vulkan-ext/programs.blood:4111` (`13/13`).
  - `53101f2d7`: wired offline `d3d12-replay` DXR acceleration structure and `DispatchRays` replay
    (backward-compatible `trace-format` ops `115`/`116`
    `CreateStateObjectDesc`/`AddToStateObjectDesc`, live Metal 4 BLAS/TLAS incl. GPU
    `pf_replay_reloc_instances` kernel, `CopyAS`, `EmitPostbuildInfo`, `CreateSRV(RT_AS)`,
    `DispatchRays`; `trace-format` `18/18`, `d3d12-replay` `27/27`, `5` specialist flags still exit
    `2`).
  - `54b60f8ff`: emitted `CreateStateObjectDesc`/`AddToStateObjectDesc` ops `115`/`116` in
    `win32-d3d12-com/state_object.blood` (`0` missing `trace_format.Call` arms repo-wide; `37/37`)
    and wired `d3d12-replay` `handle_execute_indirect` `.DispatchRays` (`28/28`).
  - `9eef7f80e`, `368713d58`, `5fe8d9df6`, `389ea1bd2`: leased all `25` distinct Wine `BUSY` VAs
    (`27` lines across `24` tests, `18` leaves, `9` shards — Slice B `shell, shdocvw, comctl32,
    user32-c`, Slice C `rpcrt4, combase, ole32, crypt32`, Slice A `user32, imm32, mfplat,
    os-admin`, Slice D `mf-b, mf-c, winstorage-b, inetcomm`; enabled `lease_service: true` on
    `win32-imm32-ext`, `win32-mfplat-core`, and `win32-t3-os-admin-1` [`95/146`]; fixed
    `runner_hooks_gdi.blood:1291` `W25B_SHK_INTERNAL_PEEK` guard; `215/215` leaf/shard tests).
  - `c88eed003`: propagated caller `(teb_va, stack_limit, stack_base, active_rsp)` per `ExtCallReq`
    in `port-runner/ext_cold.blood` with unconditional `defer` restore (fixing the pre-existing
    main-stack return-address overwrite exposed by `wine:zero_nsc234`); leased the
    `win32-t3-mf-codecs-3` EVR presenter/mixer (eliminating the final `3` secondary `BUSY` lines in
    `zero_mf182`); switched `now_ms()` to `CLOCK_MONOTONIC` ns + `clang`-only `mktemp -d` shim in
    `scripts/build_port_runner.sh`.
  - **Verification:** Hosted `xcode-27` CI run `52473430775` on `4070beb64` passed. At `389ea1bd2`:
    live Spider-Man 2 (`PORT_DLSS=1 PORT_DLSS45=1`, `PORT_SHADER_PSO_OPT_V2=true`,
    `MTL_DEBUG_LAYER=1`) passed `live-ctl moveto` hover on both startup screens (`SELECT PROFILE`,
    `CONTINUE GAME`) and the pause menu, persisted `DLSS` `APPLY->ACCEPT` in-session (`0x` `Failed
    to evaluate DLSS`, `0/9` black tiles across both runs, `18/18` gameplay frames, `[dlss45]
    summary evals=9369` cold / `3197` warm), and passed `QUIT TO MAIN MENU` on **both** `FSR` and
    `DLSS` under `MTL_DEBUG_LAYER=1` (`0` `SIGABRT`, `0` `MTL4DebugCommandEncoder` assertion,
    `rc=0`); `port-runner` release tests `35/35` distinct PASS; `d3d12-replay` `6,789,449` B
    (`3.28 GiB` RSS, `10/10` Apple-only, `5` deferred flags exit `2`); read-only `devicectl` showed
    `0` connected/unlocked physical iOS devices (skipped iOS staticlib build & launch). At
    `c88eed003` (verified on source commit `90149205b`): `blood check --all-errors` `0/0`;
    `gen_*.py --check` `5/5`; `audit_repo_hygiene.sh --doctor` `10/10` (`11 ok`); `port-runner`
    `141,283,224` B (`0` warnings, `scan-table.v22.release` `111,802,676` B / `21.38 MiB` headroom
    under `128 MiB`, real elapsed timers printed); `w35c_ext_cold` `1/1`,
    `shared_handle_contention` `9/9`; `zero_nsc234` `5/5` (`busy=0`), `zero_mf182` `1/1`
    (`busy=0`); **full guest corpus `1,748/1,748` PASS** (`57/57` core, `40/40` GPU
    `MTL_DEBUG_LAYER=1` `0` `MTLDebug`, **`1,651/1,651` Wine with `0` `BUSY` lines / `0` tests**
    via per-PID stderr tee, down from `27`; `rt_jit=0`; `52/57` `aot-strict` core).
- [x] **Wave 35 follow-ups (`c88eed003` — closed or triaged in Wave 36; remaining items carried
      into Wave 36 follow-ups below):**
  - ~~`ExecuteIndirect(DispatchRays)` on non-CPU-accessible `DEFAULT` arg/count buffers returns
    `E_NOTIMPL` / `BRIDGE_DISPATCH_RAYS_INDIRECT`.~~ **Closed in Wave 36** (`feb3a9d34`,
    `5b875cc36`; bounded caps carried below).
  - ~~Offline `d3d12-replay` DXR SBT local-root `.Descriptor`/`.DescriptorTable` and
    `EXISTING_COLLECTION` non-empty `pExports` filter/rename.~~ **Closed in Wave 36**
    (`01e19b4f6`, `5b875cc36`; legacy ops `18`/`19` and `DEFAULT` arg + local-root
    `.Descriptor`/`.DescriptorTable` carried below).
  - ~~Spider-Man 2 `PORT_NATIVE_ADMISSION` and cross-restart `DLSS` persistence.~~ **Closed in Wave
    36** (`1e2efaad2`; `user.reg` persists `HKCU` across restarts, `PORT_NATIVE_ADMISSION` removed
    from `games/spider-man-2/game.toml` and marked `[legacy no-op]` in `knobs_data.blood`;
    `live-ctl click` works on `<` arrow, `APPLY CHANGES` modal carried below).
  - ~~`926` `EXCEPTION_WINE_STUB` triage, `OpenDLSS-NR`, and `5` specialist `d3d12-replay` exit-`2`
    flags (`--dispatch`, `--measure-dispatch`, `--nr-bench`, `--nr-parity`, `--nr-compare`).~~
    **Closed in Wave 36** (`dd262af9a`, `a4fa67ef1`, `982791ccd`, `aa3119c38`, triage `#2274`;
    optional live `PORT_NR=1` hook, `--root-msc`/`--linear-msc`, guarded `PFCDSP` replay, and
    demand-driven stubs carried below).
- [x] **Wave 36 DXR, OpenDLSS-NR, replay CLI & persistence (`2fc529e5f..aa3119c38`, `8` commits,
      Blood `0.0.26`):**
  - `feb3a9d34`: `d3d12: execute GPU-indirect DispatchRays from DEFAULT-heap buffers` —
    `pf_rt_prepare_indirect` + `dispatch_threads_indirect` (keeps CPU-expanded path for
    CPU-accessible buffers; bounded `max_command_count <= 4096`, `va_ranges <= 65_536`,
    non-DXIL-linked state object -> `E_NOTIMPL`, `RT_FAULT_INDIRECT_SBT_OVERFLOW` on pool overflow;
    `d3d12-extras` `41/41` under both `MTL_DEBUG_LAYER=1` and `MTL_SHADER_VALIDATION=1`,
    `d3d12-resources` `24/24`, `d3d12-cmdlist` `40/40`).
  - `01e19b4f6`: `d3d12-replay: support collection export rename and SBT local-root relocation` —
    `EXISTING_COLLECTION` non-empty `pExports` filter/rename and SBT local-root
    `.Descriptor`/`.DescriptorTable` relocation via `pf_replay_reloc_sbt` (`31/31`).
  - `dd262af9a` & `a4fa67ef1`: `opendlss-nr: add opendlss-nr-metal core, model loader, and MSL
    sources` & `opendlss-nr: port GPU graph, engine, session, and live Metal 4 tests` — isolated
    `blood/packages/opendlss-nr-metal/` (`caps: []`, MIT-attributed `maanHimself/OpenDLSS-NR`,
    `50/50` production PSOs across all `5` tiers `ops`/`exact`/`int8`/`fast`/`mxint8` compiled &
    passed live on Metal 4, `20/20`, `36/36` bit-exact 31-block `verify_fixture`; live `PORT_NR=1`
    post-upscale hook in `d3d12-extras`/`port-runner` intentionally not wired since no shipping
    game distributes OpenDLSS-NR weights, avoiding bloat on `port-runner`/`port-ios-host`).
  - `1e2efaad2`: `runtime: persist HKCU user.reg, fix live-ctl click, drop dead
    PORT_NATIVE_ADMISSION` — atomic no-follow `<drive_c>/user.reg` persistence (flushed on
    `RegFlushKey`/`NtFlushKey` and clean exit), `live-ctl click` hover-settle/raw-delta/focus
    fixes, and removal of `PORT_NATIVE_ADMISSION` from `games/spider-man-2/game.toml` (marked
    `[legacy no-op]` in `knobs_data.blood`; `port-manifest` `46/46`, `win32-registry` `13/13`,
    `port-loader-diag` `20/20`; `KNOB_COUNT` stays `525`, `5 from game.toml` on SM2).
  - `982791ccd`: `d3d12-replay: implement --dispatch and --measure-dispatch CLI modes` (`36/36`).
  - `5b875cc36`: `dxr: wire DEFAULT-heap indirect replay and live collection export rename`
    (`d3d12-extras` `42/42`, `win32-d3d12-com` `38/38`, `d3d12-replay` `32/32`).
  - `aa3119c38`: `d3d12-replay: wire --nr-bench, --nr-parity, and --nr-compare CLI modes`
    (`44/44`, all `5/5` deferred flags retired, dead `EXIT_DEFERRED` removed).
  - **`926` `EXCEPTION_WINE_STUB` triage (`#2274`):** exact `926` (`826` named + `100` anon) across
    `86` DLLs, `0` same-DLL duplicates, `0` hits across all `116` PEs / `21,572` imports of
    AW2/SM2/Overwatch, `0` functional calls in `tests/guest-corpus/`; `871` (`94.1%`) honestly
    remain stubs, `27` (`2.9%`) retail failure-only, `8` (`0.9%`) cross-DLL collisions, `20`
    (`2.2%`) narrow wrapper candidates kept demand-driven.
  - **Verification:** Hosted `xcode-27` CI run `52570988693` on `2fc529e5f` passed. At `aa3119c38`:
    `318` packages, `4,401` workspace tests, `blood check --all-errors` `0/0`, `gen_*.py --check`
    `5/5`, `audit_repo_hygiene.sh --doctor` `10/10` (`11 ok`), `d3d12-replay` `7.50 MiB`
    (`3.27 GiB` RSS, `10/10` Apple-only, `0` deferred flags), `port-runner` `141,415,592` B
    (`134.86 MiB`, `47.30 GiB` RSS, `0` compiler warnings, `scan-table.v22.release` `111,785,296` B
    / `21.39 MiB` headroom under `128 MiB`, real elapsed timers, `clang` shim cleaned up), `16/16`
    release tests PASS (`0` `MTLDebug`), **`1,748/1,748` guest corpus PASS** (`57/57` core,
    `40/40` GPU `0` `MTLDebug`, **`1,651/1,651` Wine with `0` `BUSY` lines / `0` tests**,
    `rt_jit=0`, `52/57` `aot-strict` core, `0` stray `user.reg`). SM2 live (`aa3119c38`,
    `MTL_DEBUG_LAYER=1`, `PORT_DLSS=1 PORT_DLSS45=1`): `live-ctl click` toggled `FSR 3.1.4 -> DLSS`
    on the `DISPLAY` `<` arrow (zero keys); `user.reg` (`5,777` B, `6` keys, `157` values) flushed
    `"UpscaleMethod"=dword:00000003 -> dword:00000002`, and Run 2 fresh restart booted **directly**
    into `DLAA` + `DLSS` (`1114x626`, before loading `prefs-autosave.save`), `0/9` black tiles, `0`
    `Failed to evaluate DLSS`/`MTLDebug`/`AGX`/`BUSY`/`FSR, code = 3`/`0x80070057`/`SIGABRT`,
    `[dlss45] summary evals=2278`.
- [ ] **Open Wave 36 follow-ups (`aa3119c38`):**
  - GPU-indirect `DispatchRays` caps (`max_command_count <= 4096`, `va_ranges <= 65_536`,
    non-DXIL-linked state object -> `E_NOTIMPL`, `RT_FAULT_INDIRECT_SBT_OVERFLOW` on pool
    overflow) and `dxil-bind/ray.blood:231,234,237` (shader-referenced local-root
    `TypedBuffer`/`AccelerationStructure`/textures/samplers).
  - Offline `d3d12-replay` DXR legacy header-only trace ops `18`/`19` and `DEFAULT` arg +
    local-root `.Descriptor`/`.DescriptorTable` (honestly `.Unsupported`; plus optional shader-ID
    remap for non-ASPF traces and cross-adapter undersized scratch substitution).
  - Spider-Man 2 `APPLY CHANGES` modal ignoring `live-ctl moveto`/`click` (`diff=0.00` across `3`
    attempts / `5` clicks; keyboard `left`+`space` works).
  - `d3d12-replay` `--root-msc`/`--linear-msc` and guarded `PFCDSP` replay; optional live
    `PORT_NR=1` post-upscale hook (not wired); demand-driven `926` `EXCEPTION_WINE_STUB` entries.
  - External / upstream blockers: unlocked physical iOS device launch
    (`FBSOpenApplicationErrorDomain error 7 (Locked)`), no local shipping D3D11/Vulkan Windows
    `.exe`, live Steam client for Overwatch, `0` self-hosted GitHub Actions runners (`gpu-e2e.yml`
    / `release.yml`), Developer ID signing/notarization, human audio auditioning, and upstream
    `Ffi.ios` in Blood.
