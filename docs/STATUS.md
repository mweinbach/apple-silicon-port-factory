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
- Win32 — 62835 exports across 625 DLLs (58130 real, 3646 partial, 926 stub, 133 failing).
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

### Experimental Blood `0.0.23` workspace (`blood/`)

An incremental Blood `0.0.23` rewrite workspace (`blood 0.0.23 (#d1b78d0b, store vintage #ce5d0f30)`)
lives alongside `crates/` under [`blood/`](../blood/README.md)
([`blood/workspace.blood`](../blood/workspace.blood)). It is tracked separately from the Rust
`crates/` catalog totals above (`games/`, `macos/ASPF`, and `ios/PortHost` remain outside Blood).

- **Workspace (`f59db321f`, `42` commits past `fe61a760d` / `43` past `c6536cc24`; `0` files
  touched in `crates/`, `games/`, `third_party/`, or `blood/workspace.blood`):** **`315` packages**
  (up from `313`, adding `win32-pspc` and `port-runner-cli`: `311` libraries + `4` standalone
  executables; `5,172` tracked files under `blood/packages/`: `5,109` `.blood` files / `3,461,488`
  LOC + `61` native `.c`/`.h`/`.m`/`.S` files / `50,100` LOC = **`3,511,588` LOC**; `232` `win32-*`
  packages = `2` shared base + `65` direct non-base leaf + `146` sharded W2–W5 leaf via `19` Stage
  3 `staticlib` domain shards `win32-shard-*`, plus `port-wave-abi`, `hlsl-dxbc`, `port-ios-host`,
  and `port-runner-cli`), **`619`** literal `BUILTIN_DLL_NAMES` (**`613`** canonical),
  `port-builtin-pe/ordinal_limits.blood` **`130`** entries, **`39`** inline ARM64 `APFT` fast
  thunks + pointer cookie, x86 auxiliary carry (`AF`, bit 4 at `OFF_AF = 0x29E`, `0x390` `Cpu`
  size unchanged, liveness-gated across interp/JIT/AOT; `242bae470`), `942/942`
  `db/isa_coverage.tsv` `Arm64` mnemonics (`907` inline, `35` trampoline; `port-factory doctor
  --repo .` **`11 ok, 0 failed/drifted, 0 skipped`** in `0.88s`), `647` EVEX + `467/467` decoded
  VEX + `34` `fast_loops` kernels + 256-entry 16 KiB ARM64 scalar interpreter
  (`PORT_INTERP_HW_TSO`), and **`87`** ported `port-factory` commands (**`0`** partial-mode,
  **`4`** Rust-crate-only unimplemented: `aot`, `aot-crate`, `scaffold-op`, `scaffold-dll`).
- **Live Win32 `DllRegistry` coverage & catalog (`f59db321f`, `wave_host_tests.blood` vs.
  `db/win32_apis.tsv`):** **`61,737 / 61,737` (`100.00%`)** `real`+`partial` (`0` missing, `0`
  dangling: `61,714` named + `23` ordinal-only `-noname`), **`4,402 / 4,402` (`100.00%`)** named
  fixed ordinals (`0` missing, **`2`** documented distinct-VA: `comctl32#414` `MirrorIcon` v5
  sentinel kept on `win32_shell_misc` to preserve live icon mirroring and `os:win32_services`, and
  `win32u#2521`; `e29d5a181` unified `xinput1_{3,4}#100`), **`0`** duplicate ordinals, and **`0`**
  `#`-prefixed names across **`625`** DLLs. `db/win32_apis.tsv` totals **`62,835`** rows (`58,130`
  `real`, `3,607` `partial`, `965` `stub`, `133` `failing` — verified in sync by both `doctor`
  checks).
- **Stage 3 domain sharding, `WaveHost` v2 & AoT pruning:** **`19`** domain-grouped `staticlib`
  shards (`blood/packages/win32-shard-*`, `146` W2–W5 leaves, `blood/data/win32_shards.json`,
  `tools/gen_win32_shards.py` max generated LOC `429`), keeping `8` W2–W5 packages direct (`0x15`,
  `0x70`, `0x6B..0x6C`, `0x9E`, `0xA1..0xA3`). All `19` release `.a` archives are **`4.16–7.94
  MiB`** (`121,384,968` B / `115.76 MiB` total, all `< 16 MiB`). In `BLOOD_DB` (`8.5 GiB` after
  the `19/19` release build, `24 GiB` peak after iOS bundling), all `1,726` `k2-objects/` files
  stay `< 128 MiB` (max `77.98 MiB` `scan-table.v19.release`), while `5` store blobs exceed
  `128 MiB` (including `2` `memo.pack` files: `5.10 GiB` spare and `673.25 MiB` main).
  `WaveHost` ABI v2 (`port-wave-abi`) now implements **`184 / 184`** live ops (`0`
  `NOT_SUPPORTED`) plus additive `0x1406` `WAVE_OP_FORMAT_DIAGNOSTIC` (`436b01177`). At `f278394d8`
  (prior to later `win32u`/`user32` fixes such as `3b1fc4030` and `3dde88333`), strict v4
  fixed-point shard bridging reached **`9,029 / 10,856` (`83.2%`)** (`+849` bridged vs. v4
  `8,180 / 10,853`, `1,827` unbridged, `0` `BR -> UNB` regressions; semantic-live **`9,044 /
  10,856`**, `83.3%`), with `0` collisions across `92` distinct shared-handle `kind` IDs (`13`
  intentional cross-shard). `port-factory prune-plan` now aligns `skipped_symlinks` with
  `tools/plan_game_shards.py` (`d42f70b17`).
- **Graphics, shaders & OS parity (`f59db321f`):** adds D3D10/11 stream-output GS, DXIL SM 6.x GS
  + HS/DS emulation, `validate_inactive_dsv` diagnostics (`a4f7a29e6`), DXR bad-SBT execution
  fault parity (`4c7ba3ca6`), `d3d11_frame.png` (`a00bfdb46`) and `vk_frame.png` (`e75d96041`)
  readback, MoltenVK bridge wiring with whole-program capture/direct-msl/cache-only store
  (`d9f22e9f3`, `d4d8b38d6`, `01d8257eb`), optional `W3b` (`0x3D..0x42`) behavioral parity
  (`9840dd974` D3DX9/10/11 + `4f1d8d022` DirectWrite/D2D1/WIC/GDI+), `win32-pspc` (`17` signed-out
  `PsPcSdk.dll` hooks) + `512 MiB` MSI cap (`d42f70b17`), `set_last_write_time_ft` via
  `std.sys.Fs.set_times` (`utimensat`, `a00bfdb46`), suspended thread context /
  `HandleKind.Process` wait / `PORT_SHADER_BUILD` (`f59db321f`), and the `.Process`-capable
  macOS CLI wrapper `port-runner-cli` (installing the non-blocking async Tier-1 `.metallib` worker
  pool [`632799e6d`] and native-command `RunnerProcessSpawner` `0x0908` while keeping `port-runner`
  and `port-ios-host` strictly `.Process`-free). Shader parity: **`native-dxbc` `Strict == Compat`
  `241/243`** (`+143` live-compiled Metal 4.0 shaders in `d9f22e9f3`), **`spirv-msl` `225/225`**
  AW2, and **`native-dxil` `374/392`** tracked & **`770/1,299`** AW2 (`1,236 / 1,767` AW2 total,
  `100%` Rust parity; all `7` AW2 DXIL Rust-parity declines cataloged in
  `amd_fidelityfx_framegeneration_dx12.dll:.rdata`).
- **Tests, builds & gates (`f59db321f`, M3 Ultra 32-core, `512 GiB` RAM, macOS `27.3`, Xcode `27.3`,
  sequential on isolated `BLOOD_DB`):**
  - `blood check --all-errors` exit `0` (`34.49s`, `17.60 GiB` RSS), `tools/gen_*.py --check`
    **`5/5`** PASS, `port-factory doctor --repo .` **`11/11`** (`0.88s`), `0` `.Process` in
    `port-runner` / `port-ios-host`, and `bash scripts/audit_repo_hygiene.sh --doctor` **`10/10`
    PASS** (Rust `cargo opsdb -- doctor` **`9/9` `[OK]`**; `2,950` `LGPL-2.1-or-later` files in
    `win32-*/` + `6` allowlisted `port-manifest` files).
  - Release sizes (`macos-arm64`, 100% Apple-only `otool -L`, plus `ios-arm64` staticlib):
    `port-runner` (`port_runner_cli.main`) **`119.13 MiB`** universal (`19/19`, `124,916,955` B,
    `180.84s` / `84.96s` link, `89.50 GiB` max RSS, `25/25` Apple-only), **`61.93 MiB`** AW2
    domain `2/19` (`64,941,800` B, `37.76s` / `17.97s` link, `53.71 GiB` max RSS, `25/25`
    Apple-only); `port-factory` **`13.89 MiB`** (`14,562,519` B, `11.27s`);
    `libport_ios_host_ios.a` **`98.40 MiB`** (`103,183,712` B, `--opt s`, `102.22s`, `91.00 GiB`
    max RSS, `139`-pkg closure, `29` `T _port_ios_*`, `2` `T _port_static_aot_*`, `0` `U _aspf_*`).
    *(Unchanged `blood 0.0.21` reference builds not rebuilt at `f59db321f`: `d3d12-replay`
    `6.19 MiB` and AW2 exact `1/19` `53.98 MiB` at `721a4519b`; `--opt s --lto thin` `112.34 MiB`
    and minimal `0/19` `52.53 MiB` at `c6536cc24`.)*
  - Targeted sequential `blood test --timeout 180` (`8/8` runs): `6/6` single-test `-k`
    `packages/port-runner` filters (`1/1` each, `92.80–94.42 GiB` max RSS, incl. `40 T3 overlap`
    confirming `61,737/61,737`, `4,402/4,402`, `ord_distinct_va == 2`), `packages/x86-verify`
    **`99/99`** (`28.57s`, `4.78 GiB` RSS), and `packages/win32-vulkan` (with `PORT_VULKAN_DYLIB`)
    **`33/33`** (`8.10s`, `5.03 GiB` RSS).
  - **iOS (`f59db321f`):** `port-ios-host` implements **`23/23`** bridging hooks (`5905d6900`).
    End-to-end `ios-bundle` (`--allow-adhoc-offline --require-static-aot --release`, freestanding
    `hello.exe`) passed **`rc=0`** (`89.91s`), `HelloProbe.app` `86M` (`85.85 MiB` executable,
    `40/40` Apple-only, `0` `allow-jit`, `LC_BUILD_VERSION` `platform 2` / `minos 26.0` / `sdk
    27.3`), `ios-verify` **`9/9`**, `codesign --verify --deep --strict` **PASS**. Host has `0`
    connected physical iOS devices (`iPhone19,4` `unavailable`), `1` `Apple Development` identity,
    and `0` `Developer ID Application` identities.
- **Release guest corpora (`tools/blood_guest_corpus.py`, universal `19/19`, `--mode jit`,
  `f59db321f`):**
  - **Non-Wine (`-j 16 --timeout 15`):** **`57 / 57` PASS** (`0` fail/skip/cerr/timeout: `abi`
    `25/25`, `os` `24/24`, `e2e` `7/7`, `stubs` `1/1`).
  - **GPU (`-j 1 --timeout 60`, `40` cases, all `6` external env vars):** **`37` pass / `1` fail /
    `2` skip** (`0` compile_err/timeout, `70.72s`, **`+6 / 0 lost`** vs. `v6` `31/7/2`;
    `d3d11_frame.png` and `vk_frame.png` readbacks pass).
  - **Wine (`-j 16 --timeout 15`, `1,651` cases, `125.73s`):** **`514 / 1,651` PASS** (`31.13%`,
    **`+142 / 0 lost`** vs. `v3` `372` [`c6536cc24`], **`+11 / 0 lost`** vs. `v4` `503`
    [`e75d96041`]; **`0` crashes, `0` `exit 101/125/126`, `0` skips/timeouts, `0`
    `missing_marker`**; `1,137` fail = `1,131` `exit 1` + `6` non-`0`/`1` exits [`5` `RC_SEH_RPC`
    + `1` C++ EH `0xe06d7363`]; `75` hit `BUSY re-entrant` with `0` passing).
- **Other shipping titles (`19/19`, headless, `f59db321f`):**
  - **Marvel's Spider-Man 2** (APFS CoW clone, `MTL_DEBUG_LAYER=1`): `8/8` AOT prewarmed
    (`5,554,683` blocks; `spider-man2.exe` `4,300,708` blocks in `12.65s`); reaches
    **`113,955,999` (`~114.0M`)** main JIT insns (`+26,755` across `44` workers, `87,027` host
    calls, `86/86` `Get/SetThreadContext`, `0` `MTL_DEBUG_LAYER=1` errors, clearing
    `crs-client.dll`, `CreateDXGIFactory`, and `EOS` init) before stopping at `[NxApp] Destroying`
    after `2× WinVerifyTrust` on `sl.interposer.dll` and hitting a teardown `VirtualFree` vs.
    `SleepConditionVariableSRW` `SIGSEGV` (`rc=139`) in `aspf_mem_atomic_load_u64`.
  - **Overwatch** (read-only bundle): **`111,548,654` (`~111.5M`)** steps, `44,537` host calls
    (`1,348 ms`, `0` unresolved/`BUSY`/stubs), stopping at `TerminateProcess(0x80000003)` (`rc=3`)
    after `18,463` `[oom]` `VirtualAlloc` probes and a fiber switch (`wntdll!0xffff40001c0002c0`).
- **Headless Alan Wake 2 timed runs (M3 Ultra 32-core, macOS `27.3`, `PORT_HEADLESS=1`):** Rust
  reference rows are the pre-wave baseline (`865203d57`); Blood columns distinguish `cf393eff3`,
  `cc86cd425`, `c6536cc24` (historical `0.0.21`), and **`f59db321f`** (`0.0.23`, strictly
  sequential with `0` sibling `blood`/`port-runner` processes, baseline 1-min load average
  `6.94–11.37` across `32` logical CPUs). For `f59db321f`, FPS is `presents / (elapsed_ms / 1000)`
  with post-first-present FPS in parentheses.

| Run / Metric | Rust (pre-wave) | Blood `cf393eff3` | Blood `c6536cc24` (`0.0.21`) | **Blood `f59db321f` (`0.0.23`)** |
|---|---|---|---|---|
| **16T prewarm (default `lse2`)** | `8.79s`, `6.18 GiB` *(31 mods)* | `6.42s`, `2.70 GiB` *(20 mods)* | `6.93s`, `2.58 GiB` *(14 mods)* | **`6.98s`, `2.41 GiB`** *(14 mods, `3,163,147` blks, `553,255,965` B)* |
| **`cold30` (universal `19/19`)** | `518` (`17.27 FPS`) | `2,125` (`70.83 FPS`) | `2,452` (`81.73 FPS`, `7,008 ms`) | **`2,191`** (`73.01` / `94.27` post-1st FPS, `6,768 ms`, `4.89 GiB` RSS) |
| **`warm45` (universal `19/19`)** | `1,212` (`26.93 FPS`) | `4,230` (`94.00 FPS`) | `4,637` (`103.04 FPS`, `117.13` steady) | **`4,203`** (`93.38` / `110.10` post-1st FPS, `6,833 ms`, `5.13 GiB` RSS) |
| **`cold30` (AW2-pruned `2/19`)** | — | — | — | **`2,147`** (`71.56` / `91.56` post-1st FPS, `6,555 ms`, `4.55 GiB` RSS) |
| **`warm45` (AW2-pruned `2/19`)** | — | — | `4,516` (`100.36 FPS`, `119.07` steady) | **`4,146`** (`92.11` / `108.29` post-1st FPS, `6,724 ms`, `5.01 GiB` RSS) |

  - All `8/8` `f59db321f` AW2 runs exited cleanly (`rc=124`) with **`0`** faults, **`0`**
    `BUSY re-entrant`, **`0`** `UNIMPLEMENTED`, **`0`** stub hits, **`0`** `pso_err`, and `197`
    uncalled `mfc140u.dll` static trap thunks (`31/0` bailouts on disk runners; `33/0` on
    `Static.app`). *(Historical `cc86cd425` `warm45`: `4,608` presents / `102.40 FPS`.)*
  - **Zero-`allow-jit` `Static.app` & `StaticT1.app` (`f59db321f`, `aot-only`, `18`
    `libaot_*.dylib` `14+4`, **`15`** attached incl. `CChromaEditorLibrary64.dll` = `3,182,883`
    blocks / `631,229,856` B, `bundle=PASS codesign=PASS`, `"game_dir": "alan-wake-2"`):**
    - `Static.app` (no bundled Tier-1): `cold30` `4` presents (`1stPres 24,763 ms`, `lib=139,037
      ms`), `warm30` `9` presents (`1stPres 13,192 ms`, `lib=210,659 ms`).
    - `StaticT1.app` (`--precompiled-shaders` `314` `.metallib`s / `6,520,301` B, fresh bundle ID,
      zero `PORT_SHADER_CACHE`/`PORT_PSO_CACHE` env vars): `cold30` `9` presents (`1stPres 16,784
      ms`, `t1d=196/t1c=0`, **`lib=77 ms`** — **`1,806×`** drop, `pso_ok=194` just below AW2's
      `~215`-PSO menu burst threshold), `warm30` **`567`** presents (`18.74` / `29.96` post-1st
      FPS, `1stPres 11,326 ms`, `arc=194/194`, `t1d=318/t1c=45`, `pso_ok=350`, **`63×`** vs.
      `Static.app` `warm30`).
    - In controlled A/B (`35e52f55b`), seeding `653` `.metallib`s on a fresh bundle ID yielded
      **`532`** cold (`lib=138 ms`) / **`596`** warm (`lib=227 ms`) presents, and `CChroma` attach
      cut fresh-cold worker `interp_insns` by **`-34.0%`** (`29.76M -> 19.63M`).
- **Honest known limitations (`f59db321f`):**
  1. **Upstream `blood 0.0.23` compiler & `ios-arm64` limits:** `0.0.23` still lacks `Ffi.ios`,
     rejects `--emit staticlib` on packages with active `-l`/`-framework` flags (use
     `scripts/build_ios_staticlibs.sh --core --core-pkg port-ios-host`), crashes `prelink` on
     `ios-arm64 --lto thin` (`AArch64ISD::PMULL` in `std.hash.crc32`), and localizes
     `_port_static_aot_{register_desc,host_xfer}` (worked around in `99dbec9cf` via
     `llvm-objcopy --globalize-symbol` + `ranlib`). Workspace-wide `blood test --list` still hangs;
     multi-package `blood test` cohorts inflate `memo.a`; batching `2+` `make_test_runner_handle`
     tests in `packages/port-runner` hits `143–204 GiB` RSS (use single-test `-k` filters,
     `92.80–94.42 GiB`); and `5` store blobs exceed `128 MiB` (incl. `5.10 GiB` spare `memo.pack`),
     though all `k2-objects/` stay `< 128 MiB` (max `77.98 MiB`). macOS static AOT continues to use
     signed `Contents/Frameworks/libaot_*.dylib`.
  2. **`.Process` split & `3` external-tool-gated GPU cases:** `port-runner` and `port-ios-host`
     remain strictly `.Process`-free; the macOS CLI wrapper `port-runner-cli` holds `.Process` for
     the async Tier-1 `.metallib` pool and native-command `0x0908` spawning (intentionally
     rejecting Windows `.exe`/`.bat`/`.cmd` and drive/backslash paths pending async PE child
     re-exec + handle inheritance). All `37/37` runnable non-DXC GPU cases pass; remaining are
     `d3d10_compile_shader_readback` (fail, line 180 expects DXC-promoted `0x10060u` vs. `hlsl-dxbc`
     `0x10040u`, needs `libdxcompiler.dylib`/`dxc`), `external_whole_programs` (skip, needs `naga`
     CLI), and `signed_playback` (skip, needs `PORT_TEST_VULKAN_STORE_OUT`/`PORT_TEST_VULKAN_KIT`).
  3. **Shard bridges & Wine parity:** `~1,827 / 10,856` shard host methods remain unbridged
     (strict v4 audit at `f278394d8`), `75` Wine tests still hit `BUSY re-entrant` (held `mut st`
     across guest callbacks; `0` pass), and `1,137` Wine tests still fail (`1,131` `exit 1`, `5`
     `RC_SEH_RPC`, `1` C++ EH; incl. `ucrt_child` line 28).
  4. **Bundle, debug-layer & hardware limits:** `Static.app` still has an `aot-only` base-14
     `interp_insns` cold-start gap (`~11–13s` first present vs. `~6.6–6.8s` JIT+AOT). `metal-core`
     `verify_published_archive` hits an Apple `MTLDebugDevice` `SIGSEGV` under `MTL_DEBUG_LAYER=1`.
     No physical iOS device was connected (`iPhone19,4` `unavailable`), and `0` `Developer ID
     Application` signing identities are installed on the host.
  5. **External/hardware shader limits & deferred items:** `4` AW2 `NRD.dll` SPIR-V shaders exceed
     Metal's `8` `read_write` textures; `2` SM 5.1 register-space DXBC shaders (`d3d12SDKLayers.dll`),
     `18` tracked DXIL fixtures, and `529` AW2 DXIL shaders (`330` AMD AGS + `192` Wave64 + `7`
     cataloged Rust-parity declines in `amd_fidelityfx_framegeneration_dx12.dll:.rdata`) remain
     unsupported at exact Rust parity. `cubin`/PTX/framegen ML runtimes,
     `games/alan-wake-2/crates/aw2-game`, async Windows PE `CreateProcess{A,W}`, and `4`
     Rust-crate-only `port-factory` commands (`aot`, `aot-crate`, `scaffold-op`, `scaffold-dll`)
     remain outside/unimplemented.

See [`blood/README.md`](../blood/README.md) for the full 315-package index, Stage 3 domain-grouped
staticlib sharding and AoT pruning guide, `WaveHost` v2 overview, `BLOOD_DB` and build commands,
slot/VA-band/handle-tag invariants, and FFI rules.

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

The Rust `crates/x86-runtime` interpreter, JIT and AOT omit the x86 auxiliary carry flag; a separate
[byte-pair check](INTERPRETER_LOOPS.md#auxiliary-carry) reproduced this limitation on both revisions
when reading flags after subtraction. *(In the Blood workspace `blood/packages/x86-*`, `242bae470`
now tracks `AF` bit 4 at `OFF_AF = 0x29E` across interpreter, JIT, and AOT, verified with
`x86-verify` `99/99` and the exhaustive `65,536` byte-pair check.)*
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
