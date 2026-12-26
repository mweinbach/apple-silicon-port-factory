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
4,554 keys to providers. *(Subsequently, `871084704` replaced 39 Track-1 named entries — 11
`bluetoothapis.dll`, 12 `slc.dll`, 16 `sppc.dll` — leaving 826 named and 100 anonymous slots =
**926** `EXCEPTION_WINE_STUB` entries, matching the catalog above.)* The [local follow-up](WINE_BINDINGS.md#follow-up-to-56df7b0b5)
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

- **Workspace (`31427b17b`, `38` commits past `1e4724238` / `81` past `fe61a760d` / `82` past
  `c6536cc24`; `7` files touched in `crates/win32-rt/src/` for `871084704` Track-1 stub
  replacements, `0` in `games/`, `third_party/`, or `blood/workspace.blood`):** **`315` packages**
  (`311` libraries + `4` standalone executables; `5,398` tracked files under `blood/packages/`:
  `5,325` `.blood` files / `3,577,690` LOC + `71` native `.c`/`.h`/`.m`/`.S` files / `58,255` LOC =
  **`3,635,945` LOC**; `232` `win32-*` packages = `2` shared base + `65` direct non-base leaf +
  `146` sharded W2–W5 leaf via `19` Stage 3 `staticlib` domain shards `win32-shard-*`, plus
  `port-wave-abi`, `hlsl-dxbc`, `port-ios-host`, and `port-runner-cli`), **`619`** literal
  `BUILTIN_DLL_NAMES` (**`613`** canonical), `port-builtin-pe/ordinal_limits.blood` **`130`**
  entries, **`39`** inline ARM64 `APFT` fast thunks + pointer cookie, x86 auxiliary carry (`AF`,
  bit 4 at `OFF_AF = 0x29E`, `0x390` `Cpu` size unchanged, liveness-gated across interp/JIT/AOT;
  `242bae470`), `942/942` `db/isa_coverage.tsv` `Arm64` mnemonics (`907` inline, `35` trampoline;
  `port-factory doctor --repo .` **`11 ok, 0 failed/drifted, 0 skipped`** in `0.77s`), `647` EVEX +
  `467/467` decoded VEX + `34` `fast_loops` kernels + 256-entry 16 KiB ARM64 scalar interpreter
  (`PORT_INTERP_HW_TSO`), and **`91`** ported `port-factory` commands (**`0`** partial-mode,
  **`0`** unimplemented after `737ff5398` ported `aot`, `aot-crate`, `scaffold-op`, and
  `scaffold-dll`).
- **Live Win32 `DllRegistry` coverage & catalog (`8680667ab` / `31427b17b`, `wave_host_tests.blood`
  vs. `db/win32_apis.tsv`):** **`61,776 / 61,776` (`100.00%`)** `real`+`partial` (`0` missing, `0`
  dangling: `58,130` `real` + `3,646` `partial`, incl. `23` strictly ordinal-only `-noname` rows),
  **`4,402 / 4,402` (`100.00%`)** named fixed ordinals (`0` missing, **`1`** documented
  distinct-VA: `win32u#2521` only, after `602901f36` unified `comctl32#414` `MirrorIcon` via
  `win32-comctl32-ext` without breaking `os:win32_services`), **`0`** duplicate ordinals, and
  **`0`** `#`-prefixed names across **`625`** DLLs. `db/win32_apis.tsv` totals **`62,835`** rows
  (`58,130` `real`, `3,646` `partial`, `926` `stub`, `133` `failing` — `-39` `stub` / `+39`
  `partial` in `871084704`; `db/wine12_exports.tsv` holds **`4,558`** rows across `96` modules,
  verified in sync by both `doctor` checks).
- **Stage 3 domain sharding, `WaveHost` v2 & AoT pruning:** **`19`** domain-grouped `staticlib`
  shards (`blood/packages/win32-shard-*`, `146` W2–W5 leaves, `blood/data/win32_shards.json`,
  `tools/gen_win32_shards.py` max generated LOC `1,072`), keeping `8` W2–W5 packages direct
  (`0x15`, `0x70`, `0x6B..0x6C`, `0x9E`, `0xA1..0xA3`). All `19` release `.a` archives are
  **`4.25–8.20 MiB`** (`125,922,712` B / `120.09 MiB` total at `8680667ab`; on `31427b17b`, touched
  `libwwin32u.a` `6,408,352` B / `6.11 MiB`, max `libwshell.a` `8,598,944` B / `8.20 MiB`, all
  `< 16 MiB`). In `BLOOD_DB` (`9.4 GiB` after the `19/19` release build, `30 GiB` peak after iOS
  bundling), all `1,755` `k2-objects/` files stay `< 128 MiB` (max **`82.90 MiB`**
  `scan-table.v19.release`), while `5` store blobs exceed `128 MiB` (max **`5.82 GiB`** spare
  `memo.pack` and `698.34 MiB` `memo.pack`). `WaveHost` ABI v2 (`port-wave-abi`) implements
  **`184 / 184`** frozen live ops (`0` `NOT_SUPPORTED`) plus `6` additive extensions (`0x1406`
  `WAVE_OP_FORMAT_DIAGNOSTIC`, `0x0006` `WAVE_OP_RUNTIME_GEN`, `0x0D09` `WAVE_OP_CORETEXT_FONT_OP`,
  `0x1606` `WAVE_OP_GDIPLUS_DWRITE_OP`, `0x1801` `WAVE_OP_ICU_OP` via `libicucore`, `0x1802`
  `WAVE_OP_SQLITE_OP` via `libsqlite3`). At `8680667ab`, strict shard bridging reached
  **`9,772 / 10,863` (`90.0%`)** (**`+633`** net vs. `1e4724238` `9,139 / 10,857`, **`+743`** vs.
  `v5` `9,029 / 10,856`, `1,091` unbridged, `5` intentional `wdata` MSI `B->U` from `c51ab5588`;
  semantic-live **`9,787 / 10,863`**, `90.1%`), with **`56 / 146`** `lease_service: true` leaves
  across `18 / 19` shards (`577392802` onward) and `4` `unleased_hook: true` leaves.
- **Graphics, shaders & OS parity (`8680667ab` / `31427b17b`):** adds `7` previously declined AW2
  DXIL shaders (`71c9c5434`), Wave64-on-SIMD32 lowering (`65f5def9f`, `ed9adbef3`), SM 5.1 DXBC
  register spaces & `NRD.dll` SPIR-V (`8fc46cdfb`), DXC-promoted `d3d10_compile_shader_readback` &
  `external_whole_programs` + `metal-core` `verify_published_archive` `SIGSEGV` fix (`89d7a8b73`),
  sealed Vulkan shader-kit packaging & `signed_playback` (`64f592660`), static AOT block discovery
  improvements (`b36e4c4b0`), D3D12 `int_rt_mask`/query-ring/SM2 draw fixes (`8680667ab`), async
  Windows PE `CreateProcess{A,W}` with 32-bit exit codes via `port-runner-cli` (`e21d4d7bc`,
  keeping `port-runner` and `port-ios-host` strictly `.Process`-free), BCrypt AES-GCM +
  `WinVerifyTrust` (`05f716c32`), `comctl32#414` unification (`602901f36`), `39` Track-1
  `bluetoothapis`/`slc`/`sppc` stub replacements (`871084704`), `libicucore` / `libsqlite3` /
  CoreText `WaveHost` bridges (`a950b0a4b`, `c51ab5588`, `79bbeab0f`), and `win32u`
  `NtUserCreateWindowEx` `class_ptr` preservation (`31427b17b`). Shader parity (`8680667ab`, AW2
  `precompile-shaders --translate-only`): **`1,437 / 1,767`** (**`100%` of non-ML AW2 shaders**,
  `Strict == Compat`, `0` diffs, `0` invalid/failed: **`dxil-sm6` `969 / 1,299`**, **`dxbc-sm45`
  `243 / 243`**, **`spirv` `225 / 225`**) and **`native-dxil` `378 / 392`** tracked DXIL (`14`
  intentional unsupported, `0` invalid).
- **Tests, builds & gates (`8680667ab` full quiet-machine report + `31427b17b` follow-up, M3 Ultra
  32-core, `512 GiB` RAM, macOS `27.3`, Xcode `27.3`, sequential on isolated `BLOOD_DB`):**
  - `blood check --all-errors` exit `0` (`36.19s`, `17.90 GiB` RSS), `tools/gen_*.py --check`
    **`5/5`** OK (`31427b17b` too), `port-factory doctor --repo .` **`11/11`** (`0.77s`), `0`
    `.Process` in `port-runner` / `port-ios-host`, and `bash scripts/audit_repo_hygiene.sh
    --doctor` **`10/10` PASS** (Rust `cargo opsdb -- doctor` **`9/9` `[OK]`**; `3,064`
    `LGPL-2.1-or-later` files in `win32-*/` + `6` allowlisted `port-manifest` files).
  - Release sizes (`macos-arm64`, 100% Apple-only `otool -L`, plus `ios-arm64` staticlib):
    `port-runner` (`port_runner_cli.main`) **`120.63 MiB`** universal (`19/19`, **`126,490,107` B**
    on `31427b17b` with `libwwin32u.a` `6,408,352` B; `126,490,683` B / `211.88s` / `107.49s` link
    / `102.38 GiB` max RSS on `8680667ab`; **`27/27`** Apple-only), **`60.99 MiB`** AW2 domain
    `2/19` (`63,948,728` B, `39.58s` / `17.82s` link, `61.75 GiB` max RSS, **`27/27`** Apple-only);
    `port-factory` **`12.51 MiB`** (`13,122,055` B, `--opt s --lto off`, `14.82s` on `8680667ab`;
    `13,138,135` B / `12.53 MiB` on `31427b17b`); `libport_ios_host_ios.a` **`107.02 MiB`**
    (`112,220,528` B, `--opt s`, `118.44s`, `102.56 GiB` max RSS, `139`-pkg closure, `29` `T
    _port_ios_*`, `2` `T _port_static_aot_*`, `0` `U _aspf_*`). *(Unchanged `blood 0.0.21`
    reference builds not rebuilt: `d3d12-replay` `6.19 MiB` and AW2 exact `1/19` `53.98 MiB` at
    `721a4519b`; `--opt s --lto thin` `112.34 MiB` and minimal `0/19` `52.53 MiB` at `c6536cc24`.)*
  - Targeted sequential `blood test --timeout 180` (`12/12` runs on `8680667ab`, plus
    `win32-shard-win32u` `1/1` & `0` lint findings on `31427b17b`): `3/3` single-test `-k`
    `packages/port-runner` filters (`1/1` each, `104.2–128.3 GiB` max RSS, incl. `40 T3 overlap`
    confirming `61,776`, `4,402`, **`ord_distinct_va == 1`**), `x86-verify` **`99/99`**,
    `metal-core` (`MTL_DEBUG_LAYER=1`) **`33/33`**, `win32-vulkan` **`36/36`** ordinary + **`1/1`**
    sealed, `port-factory` **`63/63`**, `win32-msvcp-tables` **`4/4`**, `dxil-opt` **`25/25`**,
    `native-dxil` (`DXIL_REQUIRE_METAL=1`) **`18/18`**, and `dxil-wave` (`DXIL_WAVE_REQUIRE_METAL=1`)
    **`14/14`**.
  - **iOS (`8680667ab`):** `port-ios-host` implements **`23/23`** bridging hooks. End-to-end
    `ios-bundle` (`--allow-adhoc-offline --require-static-aot --release`, freestanding `hello.exe`,
    reusing prebuilt `out/ios-staticlibs`) passed **`rc=0`** (`5.40s`), `HelloProbe.app` `86M`
    (`89,678,224` B / `85.52 MiB` executable, **`42/42`** Apple-only, `0` `allow-jit`,
    `LC_BUILD_VERSION` `platform 2` / `minos 26.0` / `sdk 27.3`), `ios-verify` **`9/9`**, `codesign
    --verify --deep --strict` **PASS**. Host has `0` connected physical iOS devices (`iPhone19,4`
    `27.4` `disconnected`/`localNetwork`), `1` `Apple Development` identity, and `0` `Developer ID
    Application` identities.
- **Release guest corpora (`tools/blood_guest_corpus.py`, universal `19/19`, `--mode jit`,
  `8680667ab` / `31427b17b`):**
  - **Non-Wine (`-j 16 --timeout 15`):** **`57 / 57` PASS** (`0` fail/skip/cerr/timeout: `abi`
    `25/25`, `os` `24/24`, `e2e` `7/7`, `stubs` `1/1` = `PASS wine_stub_exceptions 926`).
  - **GPU (`-j 1 --timeout 60`, `40` cases, all `6` external env vars + `naga-wgsl2spv` +
    `DXC_DYLIB` + `PORT_TEST_VULKAN_STORE_OUT`):** **`40` pass / `0` fail / `0` skip** on
    `31427b17b` (`111.28s` harness; `metadata_external` `844 ms`, `signed_playback` `27,893 ms`).
    *(Initial `8680667ab` run was `39/1/0` due to an intermittent upstream MoltenVK 1.4.0
    `MVKSwapchain.mm:492,510-513` swapchain-recreate `drawableSize=(1,1)` race in
    `metadata_external`; see limitation #2 below.)*
  - **Wine (`-j 16 --timeout 15`, `1,651` cases, `125.87s` at `8680667ab` + `31427b17b` fix):**
    **`740 / 1,651` PASS** (`44.82%`, **`+226 / 0` lost** vs. `v23` `514` [`f59db321f`],
    **`+368 / 0` lost** vs. `v3` `372` [`c6536cc24`]; **`0` skips/timeouts/compile errors, `0`
    `missing_marker`, `0` `RC_SEH_RPC`, `0` exit `99`**; `ucrt_child` **PASS**; `75/75` baseline
    `BUSY re-entrant` cleared [`47` pass], `12` newly exposed `BUSY` [`0` pass]). On `8680667ab`,
    `1` test crashed (`bindings::desktop::win32u_create`, `rc=139` `SIGSEGV`); `31427b17b` fixed it
    to `rc=1` L66 (`3/3`, `0` crashes; `74`-test subset `14` pass / `60` fail, `0` gained / `0`
    lost), leaving **`0` host crashes across all `1,651`**.
- **Other shipping titles (`19/19`, headless, `8680667ab`):**
  - **Marvel's Spider-Man 2** (APFS CoW clone, 60s, `MTL_DEBUG_LAYER=1`): `8/8` AOT prewarmed
    (`5,595,783` blocks, `13.39s`; `spider-man2.exe` `4,335,632` blocks); **`rc=124`** (`60.56s`),
    **`3,338` presents** (**`55.40` FPS** / **`79.02` post-1st**, `1stPres 18,010 ms`),
    `exec_lists=26,741`, `pso_ok=845` / `pso_err=0` (`gfx_pso=321`, `cs_pso=507(+17)`), **`0`
    `MTL_DEBUG_LAYER` errors**, **`0` `validate_inactive_dsv`**, `5` expected `0x887a0002`, and `2`
    early `BUSY` (`user/gdi/advapi #36/#38`).
  - **Overwatch** (read-only bundle, 30s): **`409,630,236` (`~409.6M`)** main JIT insns
    (`410,865,135` steps, `112,138` host calls, `2,115 ms`), **`1,007` `SwitchToFiber`**, `18,445`
    `[oom]` probes, stopping at `EXCEPTION_BREAKPOINT at overwatch_loader.dll+0x8720a7` (`rc=125`).
- **Headless Alan Wake 2 timed runs (M3 Ultra 32-core, macOS `27.3`, `PORT_HEADLESS=1`):** Rust
  reference rows are the pre-wave baseline (`865203d57`); Blood columns compare `f59db321f` (`v23`)
  with **`8680667ab`** (`v24`, strictly sequential with `0` sibling `blood`/`port-runner`
  processes; `PORT_TRACE_GPU=1` traced matches `v23`, alongside default untraced runs). FPS is
  `presents / (elapsed_ms / 1000)` with post-first-present FPS after the slash.

| Run / Metric | Rust (pre-wave) | Blood `f59db321f` (`v23`) | **Blood `8680667ab` (`v24`, traced)** | **Blood `8680667ab` (untraced)** |
|---|---|---|---|---|
| **16T prewarm (default `lse2`)** | `8.79s`, `6.18 GiB` *(31 mods)* | `6.98s`, `2.41 GiB` *(14 mods, `3,163,147` blks)* | **`7.32s`, `2.68 GiB`** *(14 mods, `3,179,012` blks, `555,397,453` B)* | — |
| **`cold30` (universal `19/19`)** | `518` (`17.27 FPS`) | `2,191` (`73.01` / `94.27` FPS, `6,768 ms`) | **`2,366`** (`78.81` / `101.04` FPS, `6,603 ms`, `4.96 GiB`) | **`2,718`** (`90.56` / `116.51` FPS, `6,683 ms`) |
| **`warm45` (universal `19/19`)** | `1,212` (`26.93 FPS`) | `4,203` (`93.38` / `110.10` FPS, `6,833 ms`) | **`4,066`** (`90.33` / `106.77` FPS, `6,930 ms`, `5.01 GiB`) | **`4,651`** (`103.33` / `122.26` FPS, `6,966 ms`) |
| **`cold30` (AW2-pruned `2/19`)** | — | `2,147` (`71.56` / `91.56` FPS, `6,555 ms`) | **`2,060`** (`68.64` / `99.40` FPS, `9,288 ms`, `4.82 GiB`) | **`2,728`** (`90.90` / `115.38` FPS, `6,368 ms`) |
| **`warm45` (AW2-pruned `2/19`)** | — | `4,146` (`92.11` / `108.29` FPS, `6,724 ms`) | **`4,123`** (`91.60` / `108.56` FPS, `7,033 ms`, `4.96 GiB`) | **`4,743`** (`105.37` / `124.41` FPS, `6,888 ms`) |

  - All `16/16` `8680667ab` AW2 runs (`8` traced + `8` untraced) exited cleanly (`rc=124`) with
    **`0`** faults, **`0`** `BUSY re-entrant`, **`0`** `UNIMPLEMENTED`, **`0`** stub hits, **`0`**
    `pso_err`, and `197` uncalled `mfc140u.dll` static trap thunks (`31/0` bailouts on disk
    runners; `33/0` on `Static.app`).
  - **Zero-`allow-jit` `Static.app` & `StaticT1.app` (`8680667ab`, `aot-only`, `18`
    `libaot_*.dylib` `14+4` / `644.74 MiB`, **`15`** attached = **`3,198,753`** blocks /
    `633,360,560` B, `bundle=PASS codesign=PASS`, `"game_dir": "alan-wake-2"`):**
    - `Static.app` (no bundled Tier-1; reused pre-existing default bundle ID `libraries.data`
      cache): `cold30` **`1,007`** traced / **`1,400`** untraced (up from `4`; `1stPres 14,245` /
      `11,003 ms`, main `interp_insns` `7.48M -> 823k`, `-89.0%`); `warm30` **`1,890`** traced /
      **`2,590`** untraced (up from `9`; `1stPres 10,903` / `8,043 ms`, main `interp_insns` `17.82M
      -> 888k`, `-95.0%`).
    - `StaticT1.app` (`--precompiled-shaders` `323` `.metallib`s / `6,708,959` B, fresh empty probe
      bundle ID, zero `PORT_SHADER_CACHE`/`PORT_PSO_CACHE` env vars): `cold30` **`853`** traced /
      **`833`** untraced (up from `9`; `1stPres 11,779` / `11,327 ms`, `t1d=327/t1c=85`,
      `pso_ok=392`, main `interp_insns` `16.16M -> 810,210` [`-95.0%`, `ic_miss 757,633`]);
      `warm30` **`2,351`** traced / **`2,570`** untraced (up from `567`; `1stPres` **`7,107 ms`**
      traced / **`6,978 ms`** untraced, `77.72` / `101.58` post-1st FPS traced, `arc=353`,
      `t1d=366/t1c=300`, `pso_ok=620`, main `interp_insns` `21.81M -> 916,130` [`-95.8%`,
      `ic_miss 861,227`]).
- **Honest known limitations (`8680667ab` / `31427b17b`):**
  1. **Upstream `blood 0.0.23` compiler & `ios-arm64` limits:** `0.0.23` (`anomalyco/blood`, source
     not in workspace) still lacks `Ffi.ios`, rejects `--emit staticlib` on packages with active
     `-l`/`-framework` flags (use `scripts/build_ios_staticlibs.sh --core --core-pkg
     port-ios-host`), crashes `prelink` on `ios-arm64 --lto thin` (`AArch64ISD::PMULL` in
     `std.hash.crc32`), and localizes `_port_static_aot_{register_desc,host_xfer}` (worked around
     via `llvm-objcopy --globalize-symbol` + `ranlib`). Workspace-wide `blood test --list` still
     hangs; multi-package `blood test` cohorts inflate `memo.a`; release `port-runner` peaks at
     `102.38 GiB` RSS and single-test `-k` `packages/port-runner` runs peak at
     **`104.2–128.3 GiB`** RSS (batching `2+` hits `143–204 GiB`); and `5` store blobs exceed
     `128 MiB` (max **`5.82 GiB`** spare `memo.pack`), though all `1,755` `k2-objects/` stay
     `< 128 MiB` (max **`82.90 MiB`**). macOS static AOT continues to use signed
     `Contents/Frameworks/libaot_*.dylib`.
  2. **Upstream MoltenVK 1.4.0 swapchain race:** the full GPU corpus passed **`40/0/0`** on
     `31427b17b`, but `vulkan_e2e::store::metadata_external` can intermittently abort (`rc=-6`)
     under `MTL_DEBUG_LAYER=1` (`39/1/0` on `8680667ab`, `5/7` initial / `23/25` harness /
     **`121/200`** standalone native arm64 ObjC repro on both `ordinary` and `sealed`
     `libMoltenVK.dylib`). `MVKSwapchain.mm:492` sets `drawableSize` (`320x200`) before L510–513
     tautologically checks `_surface->getExtent()` and calls `forceUnpresentedImageCompletion()`,
     overwriting `drawableSize` to `(1, 1)` without restoring it when `oldSwapchain` still has
     unpresented drawables.
  3. **Shard bridges, Wine tail & `EXCEPTION_WINE_STUB`:** **`1,091 / 10,863`** shard host methods
     remain unbridged (`8680667ab`), **`12`** newly exposed Wine tests hit `BUSY re-entrant` (`0`
     pass; `0/75` baseline remaining), **`911`** Wine tests still fail (`740 / 1,651` pass; `0`
     crashes after `31427b17b`), and **`926`** `EXCEPTION_WINE_STUB` entries remain (`14`
     ABI-unverified + `2` `S4` + `37` `T1V` + `29` `T2` policy-gated + `844` `T3`).
  4. **Bundle, interactive & hardware limits:** `StaticT1.app` cold first present is `11.3–11.8s`
     on a brand-new empty bundle ID when compiling `85` newly reached stages beyond `323` bundled
     `.metallib`s (warm drops to `6.98–7.11s`). `PORT_PRESENT_CAPTURE` is not yet wired for D3D12
     pixel capture on Spider-Man 2, and SM2's packaged app has not been interactively played past
     menus (frame `10,821` not yet reached headlessly). No physical iOS device was connected
     (`iPhone19,4` `27.4` `disconnected`/`localNetwork`), and `0` `Developer ID Application`
     signing identities are installed (`1` `Apple Development`).
  5. **Hardware shader limits & out-of-scope targets:** all `1,437 / 1,437` non-ML AW2 shaders
     translate (`Strict == Compat`); only **`330`** unpublished RDNA4 WMMA AMD AGS UAV shaders
     (`174` upscaler + `156` framegen) and **`14`** intentional tracked DXIL rejections (`378/392`)
     remain. `cubin`/PTX/framegen ML runtimes and `games/alan-wake-2/crates/aw2-game` remain
     outside `port-runner`.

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
