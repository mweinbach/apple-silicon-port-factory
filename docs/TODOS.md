# ToDos

Live engineering backlog for the port factory. Check items off as commits land, and link the
relevant crate/test when you add new ones.

Related docs: [What's Next](WHATS_NEXT.md) · [What's Needed](WHATS_NEEDED.md) ·
[End Goal](END_GOAL.md) · [Status](STATUS.md) · [Roadmap](ROADMAP.md)

---

## P0 — Immediate Priorities

- [ ] Take a second offline single-player game past menus on both `port-runner` and the packaged
      app. Keep game-specific settings in its manifest.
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

## CPU & Runtime (`crates/x86-runtime`, `crates/port-loader`)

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
- [ ] Track x86 auxiliary carry across the interpreter, JIT and AOT. The
      [byte-pair subtraction check](INTERPRETER_LOOPS.md#auxiliary-carry)
      exposes a pre-existing discrepancy when guest code reads flags with `PUSHFQ`.
- [x] Add Mac capture inspection, native iOS Direct3D stage export, GPU-family targeting,
      optional iOS MoltenVK staging, storage estimates and mobile build profiles.
- [ ] Measure the optional paths on representative frame captures and a physical iOS device
      before considering changes to their defaults.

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

## Graphics & Shaders (`crates/d3d12-metal`, `crates/win32-rt`, `crates/dxil-metal`)

### Direct3D 11 (`crates/win32-rt/src/d3d11/`)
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

### Direct3D 12 & MetalFX (`crates/d3d12-metal/`)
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
- [ ] Validate Metal 4 barrier/residency behavior on a second D3D12 engine (non-Northlight) with
      `MTL_DEBUG_LAYER=1`.

### Vulkan (`crates/win32-rt/src/misc/vulkan_1.rs`)
- [x] Support [offline guest playback](VULKAN_PACKAGING.md) for checked graphics and
      compute layouts. Verify both descriptor modes with the optional sealed driver.
- [ ] Extend guest admission one complete host contract at a time. Check bindings,
      specialization, residency and actual readbacks against the [program interface](VULKAN_PROGRAMS.md).
- [x] Add an optional live-MoltenVK integration test (`PORT_TEST_MOLTENVK=1`) exercising instance,
      physical device, Metal surface (`CAMetalLayer`), logical device, dynamic proc forwarding, and
      SPIR-V shader module creation against real `libMoltenVK.dylib` (live-verified on Apple M3
      Ultra, Vulkan 1.3.323, 10/10 unit/driver tests + 2/2 live Windows x86-64 E2E tests).
- [x] Audit Vulkan 1.2/1.3 dynamic-rendering and synchronization2 extension forwarding (added core ↔
      KHR/EXT aliases, static exports for dynamic rendering / sync2 / timeline semaphores / buffer
      device address / copy_commands2 / maintenance4, and `VK_KHR_portability_subset` device
      injection).

### Shaders (`crates/dxil-metal/`)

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
      a successful shader lookup.
- [x] Repeat device links for all 592 prepared Vulkan sample paths before and after
      optimization. Keep the five alternate inputs and the separately composed group
      identified in the [recovery procedure](../crates/dxil-metal/tools/spirv-reference/RECOVERY.md).
- [ ] Qualify execution on more real inputs. Track submission, readback, rendering and
      timing separately. Keep mismatches and unsupported inputs visible.
- [ ] Qualify individual optimizations with controlled output checks and repeated frame runs on
      each target. Rebuild the selection when compiler inputs change. See the
      [promotion procedure](../tools/shader-promotion/README.md).
- [x] Verify offline SPIR-V and WGSL conversion to Metal libraries. The
      [CLI tests](../crates/port-factory/tests/shader_kit.rs) dispatch exported functions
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

## Win32, Input & Audio (`crates/win32-rt`, `crates/wwise-audio`)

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
- [ ] **Replace verified Wine exception paths by API family.** 865 named and 100 anonymous
      entries still raise noncontinuable `EXCEPTION_WINE_STUB`. Use `wine_gaps --include-stubs`
      and the [implementation notes](stub-backlog.d/wine12.md). Require corroborated ABI,
      backing behavior and guest tests before redirecting an entry.
- [ ] **Extend guest and behavioral coverage for the routed DLL tables.** Exercise cross-process
      sharing, hardware-backed input/GPU, service-dependent calls, and Windows-parity edge cases
      on appropriate host configurations. Keep “export routed” and “exception-backed” separate
      from partial or observed behavior.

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

## Factory CLI & Packaging (`crates/port-factory/`)

- [x] **Standalone ASPF engineering (Steps 2–4, 6–10)** — [DMG pipeline](RELEASE.md),
      SDK updates, licensing and release workflow.
- [ ] Verify owned canaries (Step 1), USB iPhone execution (Step 5), live storefronts,
      native builds without Apple MSC, GPU families and Developer ID notarization on a second Mac.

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
- [ ] Keep `cargo check -p aw2-game --no-default-features` and `cargo check -p port-loader
      --features aw2 --bin aw2-loader` green whenever shared signatures in `x86-runtime` or
      `win32-rt` change.
- [ ] Update `db/progress.tsv` and `db/throws.tsv` via `tools/fndb.sh sync` whenever hand-decompiled
      functions in `aw2-game` change.

---

## Blood `0.0.21` Workspace (`blood/`)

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
- [ ] Bridge the remaining `2,742 / 10,949` (`25.0%`) shard host methods, implement the remaining
      `14 / 184` `WaveHost` v2 `NOT_SUPPORTED` ops, resolve systemic `BUSY re-entrant` same-slot
      callback/cross-shard re-entrancy (`65` Wine tests awaiting slot release across `call_guest`),
      and fix the `2` `exit 0` `missing_marker` Wine tests (`zero_display74`, `zero_trace403`) to
      raise `wine_guest_corpus` beyond `372 / 1,651` at `c6536cc24`.
- [ ] Implement optional `W3b` (`0x3D..0x42`) behavioral parity.
- [ ] Close the remaining `blood 0.0.21` GPU corpus failures (`9` pass / `15` fail / `16` skip at
      `c6536cc24`): offline Tier-1 `.metallib` pre-population for the `7` cache tests
      (`port-runner` intentionally omits `.Process`), `capture_path` PNG readback
      (`d3d11_frame.png`) for the `2` D3D11 E2E tests (both print `PASS ALL`), stream-output
      geometry shaders (`3` tests, `E_NOTIMPL`), DXIL SM 6.x GS (`2` tests, `E_NOTIMPL`), and
      `d3d10_compile_shader_readback` (`0x10040` vs. DXC-promoted `0x10060`).
- [ ] Align `port-factory prune-plan` `skipped_symlinks` metadata with `tools/plan_game_shards.py`
      (`[]` vs. stray symlinks; neither scans them as PEs).
- [ ] Track/resolve remaining `blood 0.0.21` toolchain limits: workspace-wide `blood test --list`
      hang, `blood test packages/port-runner` `close`-stage `~145 GiB` peak RSS, `Ffi.ios` and
      `--emit staticlib` `-l`/`-framework` passthrough (removing the APFS-CoW manifest-strip
      workaround and macOS `Contents/Frameworks/libaot_*.dylib` workaround), `ios-arm64`
      `--lto thin` `prelink` crash (`AArch64ISD::PMULL` in `std.hash.crc32`), and linker-keep /
      archive globalize for localized `t` `_port_static_aot_register_desc` and
      `_port_static_aot_host_xfer` in `libport_ios_host_ios.a`.
- [ ] Re-verify `Static.app` (not present on the `c6536cc24` test host) and close the remaining 30s
      present-count gap vs. disk `.app` (`5` cold / `688` warm `Static.app` vs. `908` cold /
      `1,918` warm disk `.app` at `cf393eff3`).
- [ ] Track remaining shader & stdlib gaps: the `7` Rust-parity AW2 DXIL shaders (alongside
      external/hardware limits: `330` AMD AGS, `192` Wave64, and `4` AW2 `NRD.dll` SPIR-V shaders
      exceeding `8` `read_write` textures), the `2` remaining `native-dxbc` cases (`241/243`), and
      `set_last_write_time_ft` `E_NOTIMPL` (no `utimensat` in std).
- [ ] Implement remaining deferred runtime/tool items when needed: `cubin`/PTX/framegen ML
      runtimes, `CreateProcess{A,W}` (`port-runner` intentionally omits `.Process`), and (only if
      replacing Rust `crates/`) the `7` Rust-crate-only `port-factory` commands (`aot`,
      `aot-crate`, `cubin-audit`, `launcher`, `launcher-app`, `scaffold-op`, `scaffold-dll`).
