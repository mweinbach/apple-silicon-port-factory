# Project Status

This is an honest snapshot of what works today, what is tested on real Apple Silicon hardware, and
what still has gaps.

**[Standalone ASPF](RELEASE.md)** has local tooling for Steps 2–4 and 6–10,
including inside-out signing, release manifests and verified SDK installation.
Remaining gates include Step 1 owned canaries, Step 5 physical iPhone execution
and live Developer ID signing, notarization and Gatekeeper validation.

Related docs: [End Goal](END_GOAL.md) · [What's Needed](WHATS_NEEDED.md) ·
[What's Next](WHATS_NEXT.md) · [ToDos](TODOS.md) · [Roadmap](ROADMAP.md)

---

## 1. Universal Port Factory (`crates/`)

The [Mac capture and iOS packaging workflow](PORTABLE_SHADER_COMPILERS.md#capture-on-mac-and-package-for-ios)
supports offline native Compute, Graphics and Mesh stage export, family-targeted
AIR, storage planning and optional dynamic MoltenVK staging. Device PSO creation,
memory pressure and actual game coverage still require an on-device run.

### Catalog totals

<!-- opsdb:catalog -->

- x86-64 operations — 58 families (57 JIT_ARM64, 1 TRAP_BOUNDARY), 1049 distinct mnemonics, 5995 cataloged vectors.
- Win32 — 62835 exports across 625 DLLs (58130 real, 3607 partial, 965 stub, 133 failing).
- Stub inventory — 5 sites across 1 DLLs.
- A64 emitter — 1196 test words checked against 4743 encoding forms.

<!-- /opsdb:catalog -->

`cargo opsdb -- doctor` verifies these counts. The tiers and vector counts are catalog
metadata. A Win32 `real` label means the scanner found no stub marker or declared
provider limitation. Individual API behavior still needs a guest test.

### Windows API bindings

The [Wine 12.0-rc2 audit](WINE_BINDINGS.md#local-wine-12-follow-up) covers 594 x64 DLL
specifications. Of the original 12,040 gaps, 10,333 named and 727 anonymous keys now
reach providers or forwards. This includes all 263 priority ordinals. Another 865
names and 100 anonymous slots raise the noncontinuable Wine stub exception. These
entries may affect feature detection and cannot be counted as working implementations.

The [exception review](WINE_BINDINGS.md#replacing-exception-paths) moved 3,589 of
4,554 keys to providers. The [local follow-up](WINE_BINDINGS.md#follow-up-to-56df7b0b5)
includes delegated pointer input, shared composition resources, shell desktop
ownership, local MAPI delivery, DDE error monitoring and synchronous media processing.

The default scan leaves only the 15 opt-in `wine-extensions` names unresolved.
The feature build resolves all 71,805 public names. The new NTDLL routes cover guest
I/O, process, thread, stack and environment operations. WineD3D executes bounded
direct and indirect DXBC compute on the CPU. All 1,475 anonymous slots are occupied and no bound
ordinal conflicts were found. See [provider limits](../crates/win32-rt/src/provider_limits.tsv)
and [behavioral follow-ups](stub-backlog.d/wine12.md) before interpreting coverage.

At `56df7b0b5` the ARM64 synthetic PE check covered 625 modules, 75,170 names and 5,475 fixed slots.
Its 2,137 data exports refer to 994 objects, including 15 fixed data slots. The
[placement code](../crates/port-loader/src/builtin_image/placement.rs) uses a bounded
16 MiB writable, non-executable reserve. Legacy x86-64 retains a lookup-only fallback
for unrepresentable RVAs. The [local follow-up](WINE_BINDINGS.md#local-verification-on-14-december-2026)
passed 1,401 guest groups, 25 compiler-generated fixtures and the full exception
sweep. The [earlier verification](WINE_BINDINGS.md#local-verification-on-13-december-2026)
also covered the feature-only LDAP probe, Swift host links and simulator smoke test.

### Store compatibility

The [compatibility command](STOREFRONTS.md#compatibility-and-runtime-access)
reports macOS and iOS independently. The initial [catalog](../db/compatibility.tsv)
records historical macOS results only. Automatic boot reports include the count
and up to 64 examples of x86 instructions skipped as no-ops. The Steam bridge
records five previously silent fallback paths in the stub inventory. A missing
AppID or unavailable IPC session now fails initialization.

### Diagnostics delivered in #11 and #12

- The manifest knob registry feeds `[knobs]`, `--knobs` and the AOT cache key. Presentation
  hooks across graphics APIs drive frame limits and heartbeats. The watchdog can capture a
  blocked thread before its first present.
- `audit-game` combines import, shader, managed-runtime and instruction audits. Bounded
  guest runs, schema-v1 JSON, boot reports and `report-diff` make bring-up runs comparable.
  The Zig guest corpus exercises the JIT and prewarmed AOT paths. `bench` records chip-specific
  baselines. The runtime also handles unaligned LOCK operations, reports unsupported instructions
  and syscalls, identifies unknown COM calls and records stub usage. Doctor checks new stub
  sites against the inventory.
- Fatal reports write both `crash-<pid>-<time>.txt` and `.json` under `out/crash`
  (`PORT_CRASH_DIR` overrides it). Guest crash and stall backtraces unwind PE `.pdata`.
  An incomplete walk is labeled and can fall back to a stack scan. The Zig fixtures in
  `pre_present_hang_e2e` cover a blocked guest, a pumping message loop and crash reporting.

### Subsystems

The universal runner builds independently of the optional Alan Wake 2 target. The game and
hardware observations below describe earlier runs. The current local verification is recorded
under [Baseline test health](#3-baseline-test-health).

| Area | Status | What works today | Known gaps / caveats |
|---|---|---|---|
| **Universal runner (`port-loader` / `port-runner`)** | Working | Loads any PE32+ `.exe`/`.dll`, reads declarative `game.toml` manifests (`games/overwatch/game.toml`, `games/alan-wake-2/game.toml`), supports `--prewarm-aot`, `--ops-report`, `--list-exports`, and `--call-export`. Emulates `KUSER_SHARED_DATA` reads, handles isolated guest page-fault/C-SEH traps (guarded against non-guest threads with null TEB), emits canonical `ntdll.dll` syscall stubs, materializes builtin PEs in `C:\Windows\System32\`, and fails dynamic `LoadLibrary` cleanly with `ERROR_MOD_NOT_FOUND` on missing dependency DLLs. Live-verified on `zlib1.dll`, `CrashMailer_64.exe` (`rc=0`), real Windows x86-64 D3D11 and Vulkan `.exe` rendering/resize tests (`d3d11_e2e`, `vulkan_e2e`), and a shipping Steam **Overwatch 2** bundle (`out/apps/Overwatch.app`, 15/15 `bundle-verify` PASS) rendering **420+ real 1080p Metal 4 frames** through the Blizzard Entertainment intro splash all the way to the interactive **Overwatch 2 Login Screen** (`2.25.1.0`) with live 48 kHz CoreAudio, Geometry Shader emulation, `PORT_AOT=2` live AOT build/install (221k blocks, 0 faults), and live Schannel TLS 1.2 HTTPS (`telemetry-in.battle.net`, `overwatch.ingest.gdp.blizzard.com`). | Overwatch 2's `Overwatch_loader.dll` (Byfron anti-tamper watchdog thread) still raises its periodic `RaiseException(0xc00000e5, [0xe1d04f02, 0x602])` integrity termination at ~34s; online Battle.net login also requires an authenticated Steam/Battle.net session ticket. |
| **x86-64 → ARM64 execution (`x86-runtime`)** | Working | `iced-x86` interpreter + ARM64/NEON block JIT + relocatable `.aot` disk cache (safely skips runtime-modified / `VirtualProtect`-reprotected PE images during background builds and loads) + **parallel multi-threaded offline prewarming** (`--prewarm-aot`, `PORT_AOT_THREADS`, deterministic bit-for-bit output across 1–8 threads, 4.63x on 6,400-block benchmark; prewarms all 4 Overwatch PE modules — 339,480 blocks / 57.4 MiB — in 0.91s) + **RIP-relative switch/jump-table CFG discovery** + multi-module `PORT_AOT_VERIFY=1` shifted-base integration test + **hardware ARMv8 `FEAT_SHA1`/`FEAT_SHA256` JIT for all 7 Intel SHA-NI ops** (NIST FIPS 180-4 verified, CPUID leaf 7 bit 29 enabled) + `0x67` 32-bit addr-size override, `movnti`, `cwd`, ring-3 `sidt`/`sgdt`/`sldt`/`str`/`smsw`, AVX2 256-bit reg/mem shifts, expanded x87 FPU (`fdivr`/`ffreep`/`fistp`/`fstp`/`fld m80`), and MSVC FH4/SEH unwinding (`eh_rt`). `0` unimplemented opcodes in live 420-frame Overwatch 2 runs. | Selected x87 instructions run in the interpreter. Unsupported legacy and vector instructions can reach the unimplemented-instruction handler. Some games use anti-cheat/DRM or self-modifying JIT code that needs case-by-case handling. |
| **Win32 OS & middleware (`win32-rt`)** | Working | See the [export counts](#catalog-totals). Zero `objc2-metal` and zero `aw2-data` in default builds. Dynamic `AppConfig`, `DllRegistry`, `ComRegistry`, `~/Translator` virtual `C:\` filesystem with NT device-path round-tripping (`NtQueryVirtualMemory(MemoryMappedFilenameInformation)`, `QueryDosDevice*`, `GetLogicalDriveStrings*`, `K32GetMappedFileName*`), Toolhelp32 (`Thread32First`/`Next`, `Module32First`/`Next`), `K32EnumProcessModules`, DbgHelp (`EnumerateLoadedModules64`/`W64`), real Mach `HOST_CPU_LOAD_INFO` `GetSystemTimes`, seeded `HKLM` Windows 10 22H2 OS/BIOS/CPU/MachineGuid registry keys, `GetThreadContext`/`SetThreadContext`, real CCD display configuration (`GetDisplayConfigBufferSizes`/`QueryDisplayConfig`/`DisplayConfigGetDeviceInfo`), real POSIX-backed Winsock2 (`ws2_32`, including `WSAEventSelect`/`WSAEnumNetworkEvents`, `WSADuplicateSocket*` + `WSASocket*` dup-token roundtrip, and `WSAIoctl(SIO_IDEAL_SEND_BACKLOG_QUERY)`), real hardware-accelerated CNG AES (ECB/CBC/CFB/CTR/GCM via CommonCrypto) + `BCryptDeriveKeyPBKDF2` (`bcrypt.dll`), real client-side **Schannel TLS 1.2 / 1.3** (`secur32.dll` / `sspicli.dll` / `security.dll` backed by statically linked `rustls` + embedded `webpki-roots`, live-verified against `telemetry-in.battle.net`), CryptoAPI peer certificate chains / memory stores / chain engines / SSL policy verification / `CryptEncodeObjectEx(X509_PUBLIC_KEY_INFO)` / `CryptQueryObject` + `CryptMsgGetParam` + `CertFindCertificateInStore` (`crypt32.dll`), cryptographic PE Authenticode verification (`WinVerifyTrust` / `bcrypt`), cooperative Win32 fibers, async IOCP `ReadFile`/`WriteFile`, C-SEH + `Wow64PrepareForException` trap dispatch, serialized 16 KiB / 4 KiB deferred `VirtualProtect` + cross-core unlock race recovery, DirectInput 8 gamepads, and **dynamic native Apple Silicon Steamworks IPC** (`steam_api64.dll` dynamically `dlopen`s Valve's arm64 `steamclient.dylib` when macOS Steam is running for live `ISteamUser`/`ISteamApps`/`ISteamFriends`/`ISteamUtils` + Win64↔ARM64 `CSteamID` & callback/CallResult bridging, with no reported user or ownership offline). The Oodle and PhysX binaries are supplied by the game. The zstd builtin uses a native decoder. See the stub inventory for the remaining conditional and failing APIs. | New games will inevitably import Win32/COM/CRT APIs we haven't hit yet; check with `cargo opsdb -- win32-audit`. |
| **PlayStation PC SDK on macOS** | Signed-out play | The [Spider-Man 2 profile](../games/spider-man-2/README.md) loads the verified 3.50.00.11 SDK and controller DLLs from the local install. Tested an existing save in gameplay with keyboard and simulated XInput. | PSN sign-in, overlay, trophies and event submission are unavailable. Physical DualSense features remain unverified. |
| **Direct3D 12 + MetalFX (`d3d12-metal`, `d3d12-replay`)** | Working | Pure Metal 4 backend: `ID3D12Device`..`Device10`, `GraphicsCommandList`..`List7`, DXR 1.1 (BLAS/TLAS build/refit/compact, inline `RayQuery`, `StateObject`/`DispatchRays`), Mesh Shaders, **Metal 4 Geometry Shader emulation** (`MTL4MeshRenderPipelineDescriptor` object+mesh+fragment pipeline + `draw_geometry_emulated`), GPU ICB `ExecuteIndirect`, UAV clear/counter tracking, `generate_mips` / `write_buffer_u32` primitives, compute-swizzled `RGBA8 → BGRA8` swapchain presentation, safe swapchain teardown, binary trace & offline replay. Native **`MTL4FXSpatialScaler`** (live-verified inside Alan Wake 2: `1440x810→1920x1080` & `960x540→1280x720`, HDR `RG11B10Float`, 3.83×–4.65× sharper center-3D than bilinear, `10.67–11.31 ms/f` / `88.4–93.7 FPS`) AND **`MTL4FXTemporalScaler`** (multi-frame jitter + depth + motion vectors + reactive mask + exposure + DRS, `PORT_METALFX=0` fallback), verified with `MTL_DEBUG_LAYER=1` (0 validation errors). | Barrier/clear heuristics remain conservative by default so they stay sound across engines. |
| **Direct3D 11 (`win32-rt/src/d3d11`)** | Working | Real D3D11.0 / 11.1 COM runtime (`ID3D11Device1`, `ID3D11DeviceContext1`, immediate + deferred contexts, `IDXGIDevice3`, `IDXGISurface2` including `Map`/`Unmap`, `IDXGIResource1` + `OpenSharedResource*` with cross-device coherence, `IDXGISwapChain4`, standalone `CreateDXGIFactory*` D3D11 swapchain routing, buffers/textures/views, `Map`/`Unmap`/`UpdateSubresource`/`CopyResource`, `GenerateMips`, **real `ID3D11GeometryShader` on Metal 4**, **pooled 4096-slot `MTL4CounterHeap` timestamp queries**, `DrawInstancedIndirect`, `DrawIndexedInstancedIndirect`, `DispatchIndirect`, `CopyStructureCount` with GPU UAV counters), backed by `d3d12-metal` + `dxil-metal`. Live-verified rendering **Overwatch 2** at 1080p through splash to the Login screen (172+ compiled Metal 4 PSOs, 0 shader errors, 0 `MTLCounterHeap` errors), plus unit/GPU coverage and two live Windows x86-64 PE `.exe` E2E tests (`d3d11_e2e`: headless + live `NSWindow`, SM 5.0 VS/PS + depth + compute + `ResizeBuffers` + staging readback) passing under `MTL_DEBUG_LAYER=1` (0 validation errors). Opt out with `PORT_D3D11=0`. | Hull/domain tessellation and stream-out geometry shaders return `E_NOTIMPL` honestly. |
| **Vulkan (`vulkan-metal`, `win32-rt/src/misc/vulkan_1.rs`)** | Working | Defaults to the native Vulkan-on-Metal 4 runtime in `crates/vulkan-metal/` (zero MoltenVK; backed by `metal-core` and `dxil-metal`) on macOS/iOS when `PORT_VULKAN_BACKEND` is `auto` (default) or `native` and no explicit Vulkan/MoltenVK dylib or MoltenVK bundle is active. Optional `PORT_VULKAN_BACKEND=moltenvk` or explicit `PORT_VULKAN_DYLIB` / `MOLTENVK_DYLIB` / `PORT_MOLTENVK_DYLIB` selects the dynamic `libMoltenVK.dylib` / `libvulkan.1.dylib` bridge (checks bundled `Contents/Frameworks/`, Homebrew, and `$VULKAN_SDK`); `PORT_VULKAN_BACKEND=none` / `off` disables loading. Rewrites `VK_KHR_win32_surface` → `VK_EXT_metal_surface` (`CAMetalLayer`, including headless fallback and `_dispatch_main_q` resize sync) + `VK_KHR_portability_enumeration`, injects `VK_KHR_portability_subset` on `vkCreateDevice`, forwards Vulkan 1.0–1.3 core & KHR/EXT entry points (including dynamic rendering, synchronization2, timeline semaphores, buffer device address, copy_commands2, maintenance4), adapts Win64→AAPCS64 by-value float args, and sanitizes `VkAllocationCallbacks` across dynamic procs. **Live-verified** on Apple M3 Ultra (`Vulkan 1.3.323`): unit/driver coverage and two real Windows x86-64 PE `.exe` E2E tests (`vulkan_e2e`: headless + live `NSWindow`, SPIR-V draw/present, `256x192`→`320x200` resize + `oldSwapchain` recreation, exact pixel readback). Returns honest `VK_ERROR_INCOMPATIBLE_DRIVER` when no Vulkan backend or driver is available. | Needs stress testing on a large shipping Windows Vulkan game title. |
| **Shaders (`dxil-metal`, `d3d12-metal`)** | Complete links for the pinned Direct3D captures and valid scalar-layout Vulkan entries on M3 Ultra | The [shader kit](SHADER_KIT.md) linked all 7,750 original Direct3D recipes, 7,763 with later recordings and 7,768 including [five more recovered by key](design/SHADER_KIT_COVERAGE.md#five-more-fragment-programs). All 587 valid Vulkan sample paths participated in Metal links. The [coverage report](design/SHADER_KIT_COVERAGE.md) separates five invalid originals from the 592 prepared inputs. The [portable builder](PORTABLE_SHADER_COMPILERS.md) records target libraries and recipes. Supported Windows Vulkan guests can use [packaged stores](VULKAN_PACKAGING.md). | The default is now `PORT_SHADER_COMPILER=native` on macOS and for iOS packaging. Only explicit `msc` and `prefer-native` comparisons use Apple MSC. Of 50 selected dispatches, 21 matched, 27 differed and two hit expected faults. Live bindings and advanced Vulkan host contracts require separate checks. Xcode builds libraries offline, MoltenVK handles Vulkan commands and each destination creates its own device pipelines. |
| **Windowing & input (`win32-rt/{user32,macos}`)** | Working | Cocoa main-thread architecture (`NSWindow` + `CAMetalLayer`), Win32 message queues, keyboard/mouse/raw input (`GCMouse` + `NSEvent` fallback), non-US macOS `'uchr'`/`UCKeyTranslate` `ToUnicode`, per-monitor mixed-DPI scaling (`GetDpiForMonitor`/`Window`, `WM_DPICHANGED`), `NSPasteboard` clipboard text transfer, relative cursor mode, `GameController` XInput + CoreHaptics rumble + DirectInput 8 gamepads, `IOHIDManager` DualSense/DS4 + SetupDi overlapped HID with `SPDRP_BASE_CONTAINERID` pairing. Headless mode via `PORT_HEADLESS=1` / `AW2_HEADLESS=1`. | Live interactive mixed-DPI drag testing across physical external displays stays worth validating as hardware setups vary. |
| **Audio (`win32-rt/src/audio`, `wwise-audio`)** | Working | Shared-mode WASAPI render + capture (`eCapture`/`eAll` + `IAudioCaptureClient`) on CoreAudio (48 kHz float32, device hotplug/invalidation, Mach RT scheduling, `mmdevapi` `ActivateAudioInterfaceAsync` + `IAudioSessionManager`/`IAudioSessionManager2`/`IAudioSessionControl2`/`ISimpleAudioVolume` + `avrt`, DualSense `PKEY_Device_ContainerId` pairing, deadlock-free parallel tests). `wwise-audio` is decoupled via `AudioDataSource` (`northlight` feature optional), implements Wwise 2022.1 `.bnk`/`.wem` parsing, Vorbis decoding, 3D spatialization, music engine, 21 source/effect DSP plugins, exact `CAkBus::IsMixingBus` pass-through bus folding (resolving bus `1134869537`), continuous fade-in→fade-out handoff, and a real partitioned overlap-add FFT convolver decoding Wwise `00 04 02 00` BFloat16 & `00 04 00 00` Float32 Convolution Reverb IRs (**88/88** lib + **4/4** integration tests). | Real-world virtual-voice threshold edge cases and live multi-game Wwise bank coverage remain ongoing validation targets. |
| **Factory CLI (`port-factory`)** | Working | `cargo opsdb --` provides ops DB sync/query, Win32 DB sync/audit, `doctor` checks six generated TSVs (five cross-target plus `isa_coverage.tsv` on `aarch64` macOS), validates `compatibility.tsv`, and checks source references and the published catalog counts, PE scanner, `aot-prewarm`, anti-cheat/.NET/shader/app audits, `scaffold-op`, `scaffold-dll`, prototype Rust `aot`/`aot-crate`, VFS resolver, native ARM64 `DepotDownloader` management (`steam-setup`, `steam-scan`, `steam-download` with `--qr`/`--validate`, one-command `steam-port`), [native SwiftUI ASPF.app](OPS_DB.md#aspf-for-macos) via `launcher-app` and a development-only loopback UI via `launcher`, macOS 27+ `.app` bundler (`steam-convert`: release `port-runner` + `dxil-metald` + curated `games/<id>/game.toml` + prewarmed `AotCache` + dependency-checked `Contents/Frameworks/` dylibs + portable Tier-1 `ShaderCache` excluding host `*.mtl4a`; keeps `Contents/Resources/` strictly read-only via `*_FALLBACK*` while routing mutable caches and saves to per-app containers), and `bundles` / `bundle-verify` / `bundle-export` with local signing and deployment checks. | Prototype Rust source transpiler (`aot`/`aot-crate`) targets small C-leaf DLLs (like `zlib1.dll`); large games use `x86-runtime`'s ARM64 block JIT + `.aot` cache (`--max-fns 0`). |

### Experimental Blood `0.0.21` workspace (`blood/`)

An incremental Blood `0.0.21` rewrite workspace lives alongside `crates/` under
[`blood/`](../blood/README.md) ([`blood/workspace.blood`](../blood/workspace.blood)). It is tracked
separately from the Rust `crates/` catalog totals above (`games/`, `macos/ASPF`, and `ios/PortHost`
remain outside Blood).

- **Workspace (`c6536cc24`, `80` commits past `fa7af2ea2`; `0` files touched in `crates/`,
  `games/`, `third_party/`, or `blood/workspace.blood`):** **`313` packages** (`310` libraries +
  `3` executables; `4,984` `.blood` files / `3,366,821` LOC + `54` native `.c`/`.h`/`.m`/`.S` files
  / `45,754` LOC = **`3,412,575` LOC**; `231` `win32-*` packages = `2` shared base + `64` direct
  non-base leaf + `146` sharded W2–W5 leaf via `19` Stage 3 `staticlib` domain shards
  `win32-shard-*`, plus `port-wave-abi`, `hlsl-dxbc`, and `port-ios-host`), **`619`** literal
  `BUILTIN_DLL_NAMES` (**`613`** canonical), `port-builtin-pe/ordinal_limits.blood` **`130`**
  entries, **`39`** inline ARM64 `APFT` fast thunks + pointer cookie, `942/942`
  `db/isa_coverage.tsv` `Arm64` mnemonics (`907` inline, `35` trampoline; `port-factory doctor
  --repo .` **`11 ok, 0 failed/drifted, 0 skipped`** in `1.00s`), `647` EVEX + `467/467` decoded
  VEX + `34` `fast_loops` kernels + 256-entry 16 KiB ARM64 scalar interpreter
  (`PORT_INTERP_HW_TSO`), and **`84`** ported `port-factory` commands (`3` partial-mode, `7`
  Rust-crate-only unimplemented).
- **Live Win32 `DllRegistry` coverage & catalog (`c6536cc24`, `wave_host_tests.blood` vs.
  `db/win32_apis.tsv`):** **`61,737 / 61,737` (`100.00%`)** `real`+`partial` (`0` missing, `0`
  dangling: `61,714` named + `23` ordinal-only `-noname`), **`4,402 / 4,402` (`100.00%`)** named
  fixed ordinals (`0` missing, `4` documented distinct-VA: `comctl32#414`, `win32u#2521`,
  `xinput1_{3,4}#100`), **`0`** duplicate ordinals, and **`0`** `#`-prefixed names across **`625`**
  DLLs. `db/win32_apis.tsv` totals **`62,835`** rows (`58,130` `real`, `3,607` `partial`, `965`
  `stub`, `133` `failing`); honestly, `wave_host_tests.blood` asserts the `61,737` `real`+`partial`
  and `4,402` ordinals (skipping non-`real`/`partial` rows), while the `965` `stub` and `133`
  `failing` rows are verified in sync by both `doctor` checks (`a74c67e7a` also added the `4`
  `secur32.dll` `failing` targets backing `sspicli.dll` forwards).
- **Stage 3 domain sharding, `WaveHost` v2 & AoT pruning:** replaces the former 4-shard wave layout
  with **`19`** domain-grouped `staticlib` shards (`blood/packages/win32-shard-*`, `146` W2–W5
  leaves, `blood/data/win32_shards.json`, `tools/gen_win32_shards.py` with optional
  `"unleased_hook": true`), keeping `8` W2–W5 packages direct (`0x15`, `0x70`, `0x6B..0x6C`,
  `0x9E`, `0xA1..0xA3`). All `19` release `.a` archives are **`3.94–8.10 MiB`** (`115.57 MiB`
  total, all `< 16 MiB`), and all individual `blood/.blood` blobs stay `< 128 MiB` `MAX_OBJECT`
  (max `k2-objects` `74.26 MiB`, max `.o` `20.52 MiB`, max `close-cache` `29.97 MiB`).
  `WaveHost` ABI v2 (`port-wave-abi`) provides synchronous dispatch, `depth_enter`/`depth_leave`
  nesting guards, `GuestIo` 4 KiB subpage-safe I/O, **`170 / 184`** live ops (`14` honest
  `NOT_SUPPORTED`), and **`8,207 / 10,949` (`75.0%`)** bridged shard host methods plus `7` direct
  W2–W5 `*Host`s (`ASPF_EXTRA_PROBE_RANGES = 64`). Per-app AoT pruning is wired through
  `scripts/build_port_runner.sh` (`--dll-profile`, `--for-game`, `--shards-spec`),
  `tools/plan_game_shards.py`, `port-factory prune-plan`, `port-factory bundle-app
  --prune-dlls[=domain|exact]`, `port-factory ios-bundle --plan`,
  `scripts/build_ios_staticlibs.sh`, and `port-ios-host` (`29` exported `T` `_port_ios_*` symbols).
- **Graphics, shaders & OS parity (`c6536cc24`):** pure-Blood `hlsl-dxbc` SM 4/5 HLSL compiler and
  linker (wired into `win32-d3dcompiler` `D3DCompile*`/linker), D3D10/10.1 COM runtime
  (`win32-d3d10`), live Metal 4 SM 4/5 GS + HS/DS emulation, `PORT_DXR` + `VK_KHR_ray_query`,
  `PORT_D3D12_TRACE` (`AW2DTRC\0` v1) binary writer, CoreText DirectWrite `Factory1..7`,
  `nw_protocol_tls` TLS 1.0–1.3 / Schannel / Authenticode, live RT-safe CoreAudio capture, and live
  `ISteam*` bridging. Shader parity: **`native-dxbc` `241/243`**, **`spirv-msl` `225/225`**, and
  **`native-dxil` `374/392`** tracked & **`770/1,299`** AW2.
- **Tests, builds & gates (`c6536cc24`; unchanged `721a4519b` checks noted):**
  - `blood check --all-errors` exit `0` (`17.24s`, `5.52 GiB` RSS), `tools/gen_*.py --check`
    **`5/5`** PASS, `port-factory doctor --repo .` **`11/11`** (`1.00s`), and
    `bash scripts/audit_repo_hygiene.sh --doctor` **`10/10` PASS** (`251.11s`, Rust `cargo opsdb --
    doctor` **`9/9` `[OK]`**; `2,944` `LGPL-2.1-or-later` files in `win32-*/` + `6` allowlisted
    `port-manifest` files at `721a4519b`).
  - Release sizes (`macos-arm64`, 100% Apple-only `otool -L`, plus `ios-arm64` staticlib):
    `port-runner` **`117.92 MiB`** universal (`19/19`, `123,653,275` B, `25/25` Apple-only),
    **`112.34 MiB`** `--opt s --lto thin` (`117,801,754` B), **`59.67 MiB`** AW2 domain `2/19`
    (`62,565,050` B), **`53.98 MiB`** AW2 exact `1/19` at `721a4519b` (`56,601,712` B), and
    **`52.53 MiB`** minimal `0/19` (`55,077,354` B); `port-factory` **`13.78 MiB`**
    (`14,444,658` B); `d3d12-replay` **`6.19 MiB`** at `721a4519b` (`6,489,574` B);
    `libport_ios_host_ios.a` **`95.32 MiB`** at `721a4519b` (`99,946,408` B, `--opt s`, no
    `--lto`).
  - `blood test`: `port-runner` **`65/65`** (`19/19` real shards, `449.51s`, `145.21 GiB` peak RSS),
    `factory-bundle` **`23/23`** (`8.11s`), and `x86-verify` **`95/95`** (`10.91s`, at `721a4519b`).
    `port-factory bench` (M3 Ultra, `721a4519b`): `aot` `compression_loop` `0.448 ms` /
    `simd_kernel` `0.094 ms`; `jit` `0.498 ms` / `0.101 ms` (all pass).
- **Release guest corpora (`tools/blood_guest_corpus.py`, universal `19/19`, `--mode jit`,
  `c6536cc24`):**
  - **Non-Wine:** **`57 / 57` PASS** (`0` fail/skip/timeout: `os` `24/24`, `abi` `25/25`, `stubs`
    `1/1`, `e2e` `7/7`).
  - **GPU (`40` cases):** **`9` pass / `15` fail / `16` skip** (`0` compile_err/timeout, `0`
    regressions).
  - **Wine (`1,651` cases):** **`372 / 1,651` PASS** (`22.53%`, **`+234`** vs. `138` baseline,
    **`0` regressions** vs. baseline/v1/v2; **`0` crashes, `0` `exit 125`, `0` `exit 126`, `0`
    `exit 101`, `0` timeouts**; `1,256` `exit 1` + `21` unhandled SEH + `2` `exit 0`
    `missing_marker`).
- **Quiet-machine headless Alan Wake 2 (M3 Ultra 32-core, macOS `27.3`, `PORT_HEADLESS=1`):** Rust
  reference rows are the pre-wave baseline (`865203d57`); Blood columns distinguish `cf393eff3`,
  `cc86cd425`, and `c6536cc24` explicitly.

| Run / Metric | Rust (pre-wave) | Blood `cf393eff3` | Blood `cc86cd425` | **Blood `c6536cc24`** |
|---|---|---|---|---|
| **16T prewarm (default `lse2`)** | `8.79s`, `6.18 GiB` *(31 mods)* | `6.42s`, `2.70 GiB` *(20 mods)* | `6.14s`, `2.71 GiB` *(20 mods)* | **`6.93s`, `2.58 GiB`** *(14 mods, `3,163,147` blks, `553,051,833` B)* |
| **`cold30` (`lse2`, universal `19/19`)** | `518` (`17.27 FPS`) | `2,125` (`70.83 FPS`) | — | **`2,452` (`81.73 FPS`, `first_present 7,008 ms`, `5.07 GiB` RSS)** |
| **`warm45` (`lse2`, universal `19/19`, `PORT_TRACE_GPU=1`)** | `1,212` (`26.93 FPS`, `46.27` inc) | `4,230` (`94.00 FPS`, `108.00` inc) | `4,608` (`102.40 FPS`, `117.20` inc) | **`4,637` (`103.04 FPS`, `117.13 FPS` steady `30→45s`, `4.74 GiB` RSS)** |
| **`warm45` (`lse2`, AW2-pruned `2/19`, `PORT_TRACE_GPU=1`)** | — | — | — | **`4,516` (`100.36 FPS`, `119.07 FPS` steady `30→45s`, `5.20 GiB` RSS)** |

  - All three `c6536cc24` live runs exited cleanly (`rc=124`) with **`31/0`** main/worker bailouts,
    **`0`** faults, **`0`** `BUSY re-entrant`, **`0`** `unimplemented_imports`, `stubs.total_hits=0`,
    and `pso_ok=1,158 / err=0` (`arc=0` cold, `1,154` warm; `aot-coverage` `99.99%`
    `142,409/142,429` at `721a4519b`). Static unresolved trap thunks (never invoked): `197`
    (`mfc140u.dll`) on universal, `207` (`+10` `avifil32.dll`) on `2/19`.
  - Earlier `cf393eff3` `.app` bundles (30s): disk `.app` `908` cold / `1,918` warm (`63.93 FPS`);
    `Static.app` `5` cold / `688` warm (`22.93 FPS`). `Static.app` was not present on the `c6536cc24`
    test host (`bundle-app --prune-dlls=domain --help` and `bundle-plan` both passed).
- **Honest known limitations:**
  1. **`ios-arm64` on `blood 0.0.21`:** `--emit staticlib` directly fails (must use
     `scripts/build_ios_staticlibs.sh --core --core-pkg port-ios-host`); `--lto thin` crashes
     `prelink` (`LLVM ERROR: Cannot select: v16i8 = AArch64ISD::PMULL` in `std.hash.crc32`);
     `_port_static_aot_register_desc` and `_port_static_aot_host_xfer` remain localized `t` (not
     `T`) in `prelink.o` (pending `blood 0.0.22+` linker-keep / archive globalize for `.aot.o`).
     macOS static AOT continues to use signed `Contents/Frameworks/libaot_*.dylib`.
  2. **No `.Process` & GPU corpus breakdown (`9` pass / `15` fail / `16` skip):** `port-runner`
     intentionally omits `.Process` (matching `port-ios-host` for iOS sandbox safety), so it cannot
     spawn `xcrun metal`/`metallib` to emit Tier-1 `.metallib` at runtime (reads pre-populated
     Tier-1 `.metallib` from `PORT_SHADER_CACHE` and reads/writes live Tier-2 `MTL4Archive`). That
     accounts for `7` of `15` GPU corpus failures (`tier1_compiles` / `tier1_disk_hits`), plus `2`
     awaiting `capture_path` PNG readback (`d3d11_frame.png` — both guests print `PASS ALL`), `3`
     stream-output `E_NOTIMPL`, `2` DXIL SM 6.x GS `E_NOTIMPL` (after DXR/RayQuery/AS+MS+PS/counted
     AS+MS+PS/MS+PS all pass), `1` honest SM 4.0 DXBC `shader.Version` `0x10040` vs. DXC-promoted
     `0x10060` test assertion, and `16` env-gated external skips (SDL2/ANGLE/Vulkan).
  3. **`WaveHost` v2 & Wine parity:** `14 / 184` `WaveHost` v2 ops remain honest `NOT_SUPPORTED`;
     `65` Wine tests still hit `BUSY re-entrant` (genuine same-slot callback/cross-shard
     re-entrancy awaiting systemic slot release across `call_guest`); `2` exit `0` with
     `missing_marker` (`zero_display74`, `zero_trace403`).
  4. **Planner & bundle metadata:** `prune-plan` vs. `plan_game_shards.py` differs only on
     `skipped_symlinks` (`[]` vs. stray symlinks; neither scans them as PEs). `Static.app` was not
     present on the test host (`bundle-app --prune-dlls=domain --help` and `bundle-plan` verified).
  5. **External/hardware shader & stdlib limits:** `4` AW2 `NRD.dll` SPIR-V shaders exceed `8`
     `read_write` textures; `529` AW2 DXIL shaders remain unsupported (`330` AMD AGS + `192` Wave64
     + `7` Rust-parity); `set_last_write_time_ft` returns `E_NOTIMPL` (no `utimensat` in std).
     `cubin`/PTX/framegen ML runtimes, `games/alan-wake-2/crates/aw2-game`, `CreateProcess{A,W}`,
     and `7` Rust-crate-only `port-factory` commands (`aot`, `aot-crate`, `cubin-audit`,
     `launcher`, `launcher-app`, `scaffold-op`, `scaffold-dll`) remain outside/unimplemented.

See [`blood/README.md`](../blood/README.md) for the full 313-package index, Stage 3 domain-grouped
staticlib sharding and AoT pruning guide, `WaveHost` v2 overview, build commands, slot/VA-band/handle-tag
invariants, and FFI rules.

---

## 2. Alan Wake 2 Target (`games/alan-wake-2/`)

Alan Wake 2 is still the most thoroughly tested real-world game on this stack and is our main
regression benchmark for the universal crates.

- **Build**: `cargo loader-build` (`port-loader --features aw2 --bin aw2-loader`), linking
  `aw2-game`, `aw2-data`, `win32-rt/wwise-bridge`, and AW2-only hooks (`aw2_hooks.rs`).
- **Shaders**: 5,052 / 5,052 shaders across all 153 `.binrfx` bundles and PE binaries convert with
  0 failures; 3,311 / 3,311 active Apple Silicon shader exports compile to Metal 4 PSOs with 0
  failures (including all 24 `rt_*.binrfx` DXR bundles).
- **Lifted coverage**: 244,796 / 244,796 `.pdata` functions in `AlanWake2.exe` plus 8 guest DLLs
  registered in `aw2-game`, with 39,155 differential tests passing on ARM64.
- **Rendering & upscaling**: Main Menu and in-game `cauldronlake` 3D rendering run on Metal 4
  with `ExecuteIndirect` embedded index buffers and FSR/upscaler dispatch routed into native
  MetalFX (`MTL4FXSpatialScaler`) with bilinear compute fallback.
- **Audio**: Both original Wwise over CoreAudio WASAPI (verified sample-exact against Wwise
  `StartOutputCapture`) and `AW2_AUDIO=native` (155 hooked `AK::` exports driving `wwise-audio`
  directly into CoreAudio) are implemented.
- **Cauldron Lake movement & physics**: Fixed `unknown_14212c3e0` (`cauldron_hot_za13.rs`, `0x58`-byte AABB+Transform layout passed to `CollisionCache::fillCache`, verified 10/10 with `--diff-test`) and defaulted AW2 to real shipping PhysX 3.4 DLLs (`games/alan-wake-2/game.toml` & `aw2_hooks.rs`); verified live in Return 0: The Cult holding `W` across frames `20800..23000` (extracts `28..677` terrain triangles, walks Nightingale 44m uphill along the trail with `on_g=1` and zero cyan void).
- **Open gameplay work**: Full end-to-end campaign verification of Return 0: The Cult and Chapter 1 progression, plus long-run stability under native audio + MetalFX (`PORT_METALFX=1`).

---

## 3. Baseline Test Health

`RDTSC` and `RDTSCP` expose a shared 1 GHz guest clock on Apple Silicon. Translated blocks
read 1 GHz counters directly and convert 24 MHz counters without division. JIT, cached and
static AOT, and generated Rust use the self-synchronizing counter for ordered reads on
ECV-capable hosts. Differential verification can replay a fixed timestamp in all tiers.
[Guest timestamp semantics](DIAGNOSTICS.md#guest-timestamp-counter)

The [optimizing translator](OPTIMIZING_AOT.md) can join bounded register-only regions,
fold constant branches and reorder native blocks for fallthrough. Its optional ARM64
backend and interpreter paths have separate controls. The default AOT builder reuses
emission buffers and streams parallel results in guest order. VEX lane stores preserve
the full source register across both compiled execution paths.

In light-budget mode, optimizing AOT can convert consecutive comparisons
with a shared exit to ARM64 CCMP. The verifier reports early exits and
fallthroughs separately and checks both independently callable entries.

On ARM64, the opt-in [interpreter optimizer](INTERPRETER_LOOPS.md) runs loops,
short control-flow regions and integer or vector sequences in fixed handlers.
It allocates no executable memory. The [16 KiB dispatch table](INTERPRETER_LOOPS.md#wider-scalar-dispatch)
has 256 entries. The interpreter fuses local conditional moves, signed
load-and-multiply pairs and short conditional blocks,
including byte loads followed by sign tests and comparisons of two loaded bytes.
Frequent memory comparisons branch directly. Validated links can pass a stack
pointer, byte address, comparison operands or jump-table index to the next block.
A SETcc that inherits a comparison checks the flag producer on each visit.
Relative table jumps can pass both an index and a spill pointer. The dispatcher
looks up a candidate link while reading the signed offset. It checks the live
target, generation and instruction budget before using that link.
Short sequences keep a signed load live through an immediate shift or
ordered byte reads and ORs. Bit-stream plans can follow guarded cursor refills across blocks.

The [SQLite and Zstd benchmarks](INTERPRETER_LOOPS.md#performance-checkpoint)
replay each Windows program in five execution modes. The SQLite comparison runs
both interpreter builds and their warm JITs in a balanced order on the same input.
The [latest comparison](INTERPRETER_LOOPS.md#sqlite-dispatch-measurements)
on an M3 Ultra measured 6.18% less interpreter time than `dbb7692bd` on
4,096 rows. The interpreter moved from 7.84× to 7.32× warm JIT time. Separate Instruments runs attribute branch samples to
the two signed dispatchers. The guide reports complete queries, decompression
and isolated loops separately.

The interpreter, JIT and AOT omit the x86 auxiliary carry flag. A separate
[byte-pair check](INTERPRETER_LOOPS.md#auxiliary-carry) reproduced this
limitation on both revisions when reading flags after subtraction.
Frame timing and physical iOS measurements remain open.

The A64 emitter-match test re-emits the registered cases and checks each word against the
committed matches and Arm form. The optional assembler check also compares operands with
Clang. [Catalog and reproduction commands](DIAGNOSTICS.md#check-the-a64-words-emitted-by-the-jit)

Local baseline on 2026-11-24, Apple M5 Ultra, macOS 27.3. This run includes the middleware changes from #14. Cargo commands below used
`--target aarch64-apple-darwin` and `-- --test-threads=1` for tests. The factory alias
already selects that target. Counts are harness results. Some fixtures return early when
local inputs are missing.

| Suite | Result on this host |
|---|---|
| `cargo factory-test` with `PORT_A64_ENCODINGS` set to the checked-in catalog | 523 passed, 3 ignored. dxil-metal 20, pe-image 5, port-factory 64, port-loader 41, port-manifest 17, wwise-audio 88, x86-runtime 288. Both A64 emitter checks ran. |
| `cargo test -p x86-runtime --test aot_multi_module_verify` | 1 passed, including the shifted-base reload. |
| `cargo test -p port-loader --test pre_present_hang_e2e` | 4 passed on repeat with Zig, including crash JSON and a multi-frame guest stack. The first run had 3 passes and one false stall during builtin loading in the message-pump test. |
| `cargo test -p port-factory --test bundle_cold_launch` | 2 passed with the local runner built. |
| `cargo test -p dxil-metal` | 58 harness passes on repeat. Game/converter-dependent cases self-skipped. The first run failed the daemon SIGTERM/SIGINT test. |
| `MTL_DEBUG_LAYER=1 cargo test -p d3d12-metal --lib` | 194 passed, 6 failed loading the native Metal Shader Converter. |
| `cargo test -p win32-rt --lib` filtered to `d3d11 misc::dinput8 user32 macos misc::vulkan_1` | 93 harness passes with Metal validation and live MoltenVK enabled. |
| Same library, `misc::secur32 misc::crypt32 misc::wintrust` | 17 passed. |
| Same library, `audio misc::setupapi` | Default 59 passed, 1 ignored. With `--features wwise-bridge`, 67 passed, 1 ignored. The physical hotplug test self-skipped in each run. |
| `cargo test -p port-loader --test vulkan_e2e` with `PORT_TEST_MOLTENVK=1` | 2 passed with Zig and an arm64 MoltenVK. Both headless and windowed guests presented, resized and returned the expected pixels. |
| `cargo test -p port-loader --test d3d11_e2e` | Both guests self-skipped at the libdxilconv prerequisite. This host also lacks the native Metal Shader Converter. |
| `cargo test -p wwise-audio` | 88 library and 4 integration harness passes, 1 ignored. The optional Vorbis codebook header was absent. |
| `cargo test -p wwise-audio --features northlight --test real_data` | All 8 selected cases self-skipped because the game install was unavailable. The full-bank scan remains ignored. |

`cargo runner-build`, `cargo check -p aw2-game --no-default-features --target aarch64-apple-darwin`,
`cargo opsdb -- doctor` and the repository hygiene audit passed. No commercial game was booted for
this baseline.
