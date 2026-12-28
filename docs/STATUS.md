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

### Experimental Blood `0.0.25` workspace (`blood/`)

An incremental Blood `0.0.25` rewrite workspace (`blood 0.0.25 (store vintage #e480e909)`) lives
alongside `crates/` under [`blood/`](../blood/README.md)
([`blood/workspace.blood`](../blood/workspace.blood)). It is tracked separately from the Rust
`crates/` catalog totals above (`games/`, `macos/ASPF`, and `ios/PortHost` remain outside Blood).

- **Workspace (Wave 28: full quiet-machine verification at `1a57147a2` [`23` commits ahead of
  Wave 27 doc-sync `3a64e2db2`; `223` files, `+44,475 / -2,129`] + polish commits `73e43787b`,
  `d807746d7`, and `e445c1938` [`26` commits ahead of `3a64e2db2`; `234` files, `+46,022 / -2,252`
  across `29` `blood/packages/*` packages plus `3` non-package files: `blood/data/win32_shards.json`,
  `crates/port-factory/src/ios_bundle/device.rs` [`+117/-3`], and `scripts/audit_repo_hygiene.sh`
  [`+3/-0`]; `0` files touched in `games/`, `third_party/`, or `blood/workspace.blood`]):**
  **`317` packages** (`313` libraries + `4` standalone executables; `+1` adding `dlss45-metal`;
  `5,779` tracked files under `blood/packages/`: `5,686` `.blood` files / `3,874,325` LOC + `91`
  native `.c`/`.h`/`.m`/`.S` files / `78,881` LOC = **`3,953,206` LOC**, plus
  `blood/native/cryptokit/` `3` files / `2,101` LOC; `232` `win32-*` packages = `2` shared base +
  `65` direct non-base leaf + `146` sharded W2–W5 leaf via `19` Stage 3 `staticlib` domain shards
  `win32-shard-*`, plus `port-wave-abi`, `hlsl-dxbc`, `port-ios-host`, and `port-runner-cli`),
  **`619`** literal `BUILTIN_DLL_NAMES` (**`613`** canonical),
  `port-builtin-pe/ordinal_limits.blood` **`130`** entries, **`39`** inline ARM64 `APFT` fast
  thunks + pointer cookie, x86 auxiliary carry (`AF`, bit 4 at `OFF_AF = 0x29E`, `0x390` `Cpu` size
  unchanged, liveness-gated across interp/JIT/AOT; `242bae470`), `x86-jit-exec` 4 KiB
  `SubpageCodeFetch` fallback (`a0fc9aa48`/`3582b5acf`/`e445c1938`), `942/942`
  `db/isa_coverage.tsv` `Arm64` mnemonics (`907` inline, `35` trampoline; `port-factory doctor
  --repo .` **`11 ok, 0 failed/drifted, 0 skipped`** in `1.02s` at `e445c1938` / `0.80s` at
  `1a57147a2`), `647` EVEX + `467/467` decoded VEX + `34` `fast_loops` kernels + 256-entry 16 KiB
  ARM64 scalar interpreter (`PORT_INTERP_HW_TSO`), and **`91`** ported `port-factory` commands
  (**`0`** partial-mode, **`0`** unimplemented; `58` ops families, `12` game profiles, `523`
  knobs). Each item below labels whether it was verified at `1a57147a2` (`#2047`) or re-verified at
  `e445c1938` (`#2059`).
- **Live Win32 `DllRegistry` coverage & catalog (`1a57147a2`, `40 T3 overlap` vs.
  `db/win32_apis.tsv`):** **`61,776 / 61,776` (`100.00%`)** `real`+`partial` (`0` missing, `0`
  dangling: `58,130` `real` + `3,646` `partial`, incl. `23` strictly ordinal-only `-noname` rows),
  **`4,402 / 4,402` (`100.00%`)** named fixed ordinals (**`ord_distinct_va == 0u64`**), across
  **`625`** DLLs. `db/win32_apis.tsv` totals **`62,835`** rows (`58,130` `real`, `3,646` `partial`,
  `926` `stub`, `133` `failing`); `db/wine12_exports.tsv` holds **`4,558`** rows across `96`
  modules, verified in sync by both `doctor` checks at `e445c1938`.
- **Stage 3 domain sharding, `WaveHost` v2 & 19-shard bridges (`1a57147a2` / `e445c1938`):**
  **`19`** domain-grouped `staticlib` shards (`blood/packages/win32-shard-*`, `146` W2–W5 leaves,
  `blood/data/win32_shards.json`, `tools/gen_win32_shards.py` max generated LOC **`1,261`**),
  keeping `8` W2–W5 packages direct (`0x15`, `0x70`, `0x6B..0x6C`, `0x9E`, `0xA1..0xA3`). All
  **`19/19`** release `.a` archives stay **`< 16 MiB`** (**`4.54–8.88 MiB`**, **`133,571,168` B /
  `127.38 MiB`** total at both `1a57147a2` and `e445c1938`, `+1,992` B net vs. `721630fef`
  `133,569,176` B, `14/19` untouched shards byte-identical; min `libwkernel.a` `4,765,744` B, max
  `libwshell.a` `9,307,528` B). In clean `BLOOD_DB` (**`4.9G`** after the `19/19` release build at
  both `1a57147a2` and `e445c1938`; separate test stores `2.6G` dev + `5.4G` release = **`8.0G`**
  across `72` calls at `1a57147a2`, `k2-objects/` max `12.54` / `74.98 MiB`), all `462`
  `k2-objects/` files stay `< 128 MiB` (max **`109.81 MiB`** / `115,143,355` B
  `scan-table.v20.release` at `e445c1938`; `109.99 MiB` / `115,332,761` B at `1a57147a2`), while
  `4` non-`k2-objects` store blobs still exceed `128 MiB` (measured at `1a57147a2`: max
  **`2.55 GiB`** `k2-cache/build/memo.pack`, `0.32 GiB` `k2-cache/selected/memo.pack`, `0.24 GiB`
  `k2/objects`, `0.21 GiB` `k2-cache/build/cursor/objects`). `WaveHost` ABI v2 (`port-wave-abi`)
  implements **`184 / 184`** frozen live ops (`WAVE_OP_COUNT == 184`, incl. `0x1704`
  `WAVE_OP_SHARD_PEER_CALL`) plus `12` additive extensions. Calibrated shard bridging
  (`s25_calibrate.py`, `0/0/0` calibration diffs; re-verified unchanged at `e445c1938` with `0`
  changes vs. `1a57147a2`) reached **`10,954 / 10,991` (`99.66%`)** (`U->B=12, B->U=0` vs.
  `3a64e2db2` `10,942 / 10,991` — `5` IV50 + `4` WMA via opt-in macOS-only `ffmpeg_opt_bridge`
  [`fa26756c6`, `PORT_FFMPEG_LIB_DIR`, strict `"LGPL version 2.1 or later"`] and `3` native
  CoreCLR/Mono via opt-in macOS-only `dotnet_opt_bridge` [`c23a4bc2e`,
  `PORT_HOSTFXR_PATH`/`PORT_MONO_PATH`]; **`8/19`** shards strict **`100.0%`**: `gdi-d2d`, `gfx`,
  `net`, `ole`, `mf`, `diag`, `shell`, `codecs`). Exact `37`-remaining breakdown: **`34`
  artifacts** (`10,988 / 10,991` = `99.97%` counting these live) + **`3/15` deferred shard methods
  remaining intentionally refused** (`WaveUser32BHost.initiate_system_shutdown` permanent safety
  refusal, `WaveNetRas3Host.wlan_enum_interfaces` matching Rust policy forbidding host Wi-Fi
  queries, and `WaveDevStor2Host.winusb_open_device` matching Rust with no `IOKit` USB backend) +
  **`0` live gaps**. Lease/IO map: **`92 / 146`** `lease_service: true` across `18 / 19` shards
  (`wsysadmin` `0/5`), **`9 / 146`** `needs_guest_io: true` (`+4` in `3b306ce05`:
  `win32-user32-{core,b,c,d}` + `WaveGuestIo`), and **`4`** `unleased_hook: true`
  (`win32-icu-core`, `win32-mapi32-core`, `win32-rpcrt4-b`, `win32-t3-middleware-2`). Static audits
  (`1a57147a2`): **`0`** unintended `WaveSharedHandleTable` `kind` collisions (`615` defs / `452`
  unique), **`0`** bit-63 tagged `kind` IDs, **`0`** raw hex `0x260E_` call sites, and direct-slot
  `0x1704` **`multi_sccs = 0`** (`0x1D <-> 0x25` broken in `df6b68b4f`; `2` pre-existing
  inter-procedural wrapper-hidden SCCs `0x1E -> 0x22 -> 0x1C -> 0x23 -> 0x1E` and `0x50 <-> 0x51`
  remain).
- **DLSS 4.5, CUDA/PTX, ML, crypto & shaders (`1a57147a2` / `e445c1938`):** Wave 28 added native
  Metal 4 **`dlss45-metal`** (`190efa8f2`, `317`th package, rrlite M/L, `caps: []` w/ `CommonCrypto`
  `CC_SHA256`, zero embedded weights; OpenDLSS-NR excluded except `5` numeric helpers — `--nr-*`
  stay exit-`2` in `d3d12-replay`), **`port-metal4` v5** `MTLTensor`/`MTL4MachineLearning*`
  (`ab2130afd`), **`metal-core`** `ml_tensor.blood` + **`d3d12-cmdlist`** `ml_ext.blood`
  (`124a2e446`), **`d3d12-extras`** `cubin_rt.blood` (`d5f6cf3c0`) & `dlss45_rt.blood`
  (`83fdab7ce`), real-DLL NGX host + builtin-bypass loader + MFG present pacing (`b7b231e39`),
  **`d3d12-replay`** `--dlss45-{inspect,bench,compare}`, `--ngx-audit`, and `--dlssg-audit`
  (`1771cb3f6`; verified at `1a57147a2`: bench `4.301 ms` med, compare `56.34`/`56.97 dB`,
  `ngx-audit` `94/94`, `dlssg-audit` `104/104` live Metal 4 compile), pure-Blood
  `std.compress.zstd` fatbin decoding in **`cubin-metal`** (`91ed685d1`), legacy PTX `3.7.x`
  lowering + `win32-crypt32` `CryptDecodeObjectEx(0x48)` `CNG_RSA_PUBLIC_KEY_BLOB` (`73e43787b`),
  and DXIL user `I1` signatures / switch-case `undef` PHI edge proofs (`a72a780c3`).
  `cubin-audit` at **`e445c1938`** (`sass_only = 0` on all `13` distinct on-disk DLLs): `9` listed
  **`1,117 / 1,120`** (`3` fail, down from `28` at `1a57147a2`), `7/7` listed `310.x`
  **`914 / 914`** (`0` fail, incl. `310.9.16.0/nvngx_dlssd.dll` `24/24` Zstd `94/94`, `--nax both`
  `188/188`), OW `3.7.20.0/nvngx_dlss.dll` **`94 / 94`** (`188/188` `--nax both`, **`94/94`** live
  Metal 4 compiled), OW `3.7.10.0/sl/nvngx_dlssg.dll` **`109 / 112`** (`218/224` `--nax both`,
  **`109/109`** live Metal 4 compiled; `3` kernels `fb[50,95,97]` hitting
  `sured.p.{max,min}.2d.b64.zero` honestly rejected, matching Rust `ptx.rs` & Metal 4.0 limits),
  and all `13` distinct DLLs **`1,563 / 1,566`** (`3` fail). AW2 dir (`1a57147a2`): **`352/352`**
  default (`2.82s`) & **`704/704`** `--nax both` (`6.29s`, `125` NAX MMA). Raw SASS-only ELF
  payloads remain declined (`0` on disk across all `13` distinct DLLs). Tracked DXIL (`1a57147a2`,
  `native-dxil` `26/26` with `DXIL_REQUIRE_METAL=1`): **`390 / 392`** `crates/dxil-metal/` and
  **`588 / 590`** repo-wide (all `588` live Metal 4.0 compiled, `0` invalid; `2` intentional `.dxil`
  negative controls: `split_sync.dxil`, `include_helpers.dxil`). Read-only PE32+ shader scans
  (`1a57147a2`, `--translate-only --max-results 5000`, `0` invalid/failed, `strict == compat`):
  AW2 **`1,437 / 1,767`** (`81.32%`, `330` AMD AGS: `969` `dxil-sm6`, `243` `dxbc-sm45`, `225`
  `spirv`), SM2 **`3,166 / 3,242`** (`97.66%`, `+1`, `76` unsup: `1,698` `dxil-sm6`, `1,238`
  `dxbc-sm45`, `230` `spirv`; all `30/30` `dstoragecore.dll` `undef phi` entries now report
  nonuniform group sync, `0` `undef phi` remain), and OW **`732 / 892`** (`82.06%`, `160` unsup:
  `526` `dxil-sm6`, `199` `dxbc-sm45`, `7` `spirv`).
- **Tests, builds & gates (`1a57147a2` full quiet-machine run `#2047` vs. `e445c1938` targeted
  polish re-verification `#2059`; Apple Silicon `arm64`, `32` logical CPUs, `512 GiB` RAM, macOS
  `27.3`, Xcode `27.3`, sequential on separate profile-isolated `BLOOD_DB`s):**
  - **Checks & hygiene:** `blood check --all-errors` exit `0` (`52.24s`, `17.77 GiB` RSS at
    `1a57147a2`; **`54.05s`, `18.81 GiB` RSS at `e445c1938`**); `blood lint` `0` err / `0` warn /
    `34` advice (`211` touched `.blood` files, excl. `dispatch.blood`, at `1a57147a2`) and `0` err /
    `0` warn / `4` pre-existing advice (`20/20` polish diff files at `e445c1938`);
    `tools/gen_*.py --check` **`5/5`** OK at both (`codegen_digest`
    `lo=0x3857688b9ac934ac, hi=0x73cbf0d96d8fd912, files=71`); `port-factory doctor --repo .`
    **`11/11`** (`0.80s` at `1a57147a2`; `1.02s` at `e445c1938`); **`0`** `.Process` in
    `port-runner` (`140` pkgs) & `port-ios-host` (`141` pkgs), **`0`** Metal/`objc2` in
    `win32-*/package.blood`, **`0`** `std.crypto`/`pkg/tls`, **`0`** private Apple SPI (`5`
    macOS-only POSIX `dlopen`/`dlsym` hits in `ffmpeg_opt_bridge.c` / `dotnet_opt_bridge.c`;
    `1a57147a2`); and `bash scripts/audit_repo_hygiene.sh --doctor` **`10/10` PASS** (`256.01s` at
    `1a57147a2`; **`247.73s` at `e445c1938`**, Rust `opsdb doctor` **`9/9` `[OK]`**; `3,184`
    `LGPL-2.1-or-later` files in `win32-*/` + `6` allowlisted `port-manifest` files + exact
    `"LGPL version 2.1 or later"` literal in `ffmpeg_opt_bridge.c`).
  - **Rust checks (`1a57147a2` — `crates/` & `games/` untouched between `1a57147a2` and
    `e445c1938`):** `port-factory ios_bundle::device` **`7/7`** (`0` warn), `port-manifest`
    **`35/35`** (`0` warn), `port-loader manifest` **`4/4`** (`0` warn), `tools/shader-promotion`
    **`131/131`** (`11.214s`), `aw2-game --no-default-features` **`rc=0`** (`0` warnings,
    `118.53s`), `aw2-loader --features aw2` **`rc=0`** (`0` errors, `921.42s`, `1` expected
    `wwise-audio` missing untracked Vorbis codebook warning), `tools/fndb.sh report` (CoW copy)
    `244,796` funcs (`235,473` draft, `9,322` verified).
  - **Release sizes (`macos-arm64`, 100% Apple-only `otool -L`, plus `ios-arm64` staticlib):**
    `port-runner` (`port_runner_cli.main`) **`137.04 MiB`** universal at **`e445c1938`** (`19/19`,
    **`143,694,875` B**, `187.91s` real / `96.91s` link, **`58.91 GiB`** max RSS; `+33,024` B vs.
    `1a57147a2` `143,661,851` B / `137.01 MiB`, `173.62s` / `83.27s`, `51.03 GiB` RSS; **`38/38`**
    Apple-only, `0` forbidden, `15/15` strong `_aspf_ck*`, `0` weak), **`75.11 MiB`** AW2 domain
    `2/19` at `1a57147a2` (`78,755,096` B, `65.34s` / `12.19s` link, `26.42 GiB` RSS, **`38/38`**
    Apple-only); `libaspf_cryptokit.a` `209,184` B macOS / `209,792` B iOS; `port-factory`
    **`13.19 MiB`** at **`e445c1938`** (`13,834,855` B, `10.69s`, `5.46 GiB` RSS; `+33,056` B vs.
    `1a57147a2` `13,801,799` B / `13.16 MiB`; **`14/14`** Apple-only); `d3d12-replay` **`6.33 MiB`**
    at `1a57147a2` (`6,639,083` B, `10.20s`, `5.06 GiB` RSS, **`10/10`** Apple-only);
    `libport_ios_host_ios.a` **`135.48 MiB`** at `1a57147a2` (`142,063,064` B, `--opt s`, `133.38s`,
    **`59.78 GiB`** max RSS, `141`-pkg closure, `29` `T _port_ios_*`, `2` `T _port_static_aot_*`,
    `1,269` defined `_aspf_*`, `1` raw `U _aspf_ck_link_anchor` resolved by sibling
    `libaspf_cryptokit.a`).
  - **Sequential Blood unit tests:** at `1a57147a2`, **`1,105 / 1,105` PASS** (`1,102` distinct
    `(test, env)`, `1,079` distinct decls) across **`72/72`** calls, `0` fail/skip/refused/
    `MTLDebug` (**`616 / 616`** on the `v25` `23`-suite subset, **`+19`** vs. `v27` `597/597`:
    `x86-jit-exec` `+2`, `metal-core` `+4`, `d3d12-resources` `+2`, `d3d12-cmdlist` `+3`,
    `d3d12-extras` `+8`): `29/29` `packages/port-runner --release -k` (`51/51` tests; `20`
    single-test **`20.22–48.54 GiB`** RSS, `subpage` `5/5` `74.26 GiB` RSS), `port-runner-cli
    --release` **`16/16`**, and `42/42` dev suites (`1,038/1,038`, incl. `cubin-metal` `13/13`,
    `dlss45-metal` `14/14` + `14/14` live, `port-metal4` `33/33`, `d3d12-replay` `24/24`,
    `win32-gpu-vendor` `29/29`, `native-dxil` `26/26`, `dxil-parse` `25/25`, `dxil-opt` `27/27`,
    `port-factory` `68/68`). At **`e445c1938`**, targeted re-verification passed (`0` `MTLDebug`):
    release `port-runner -k` `subpage` **`5/5`** (`75.29 GiB` RSS), `shared_handle_contention`
    **`4/4`** (`48.81 GiB`), `w27_show_window` **`1/1`** (`48.18 GiB`), `dlss_host` **`4/4`**
    (live `310.9.16.0/nvngx_dlssg.dll`: `load=ok`, `7/7` exports, `ensure=ok max_mfg=5`,
    `unresolved_count=0`), `dlss_cubin_bridge` **`3/3`** unset + **`3/3`** live
    `310.9.16.0/nvngx_dlss.dll`; dev `cubin-metal` **`14/14`** (`CUBIN_REQUIRE_METAL=1`),
    `win32-crypt32` **`20/20`**, `d3d12-extras` **`36/36`**.
  - **iOS (`1a57147a2` — `port-ios-host` untouched in polish except `cubin-metal`/`win32-crypt32`/
    `port-runner` fixes):** signed `ios-bundle` (`--require-static-aot --release`, `hello.exe`)
    passed **`rc=0`** (`6.00s`), `HelloProbe.app` **`117M`** (`HelloProbe.app/HelloProbe`
    `122,241,664` B / `116.58 MiB`, **`44/44`** Apple-only, **`0`** forbidden, **`0` `allow-jit`**,
    **`0` `U _aspf_*`**, `minos 26.0` / `sdk 27.3`), `ios-verify` **`9/9`**, `codesign --verify
    --deep --strict` **PASS**. Rust `crates/port-factory/src/ios_bundle/device.rs` was aligned with
    Blood's `disconnected -> available` mapping in `df6b68b4f`. On physical `iPhone19,4` (`27.4`),
    `port-factory ios-install` succeeded (`rc=0`, `7.62s`), `xcrun devicectl` launch returned
    `rc=1` (`FBSOpenApplicationErrorDomain 7`, `Locked`), and `xcrun devicectl` uninstall succeeded
    (`rc=0`, `POST_UNINSTALL_INSTALLED=False`). Host has `1` `Apple Development` identity and `0`
    `Developer ID Application` identities.
- **Release guest corpora (`tools/blood_guest_corpus.py`, universal `19/19`, `--mode aot-only`):**
  - **Non-Wine core (`e445c1938` & `1a57147a2`):** **`57 / 57` (`100.0%`)** (`abi` `25/25`, `os`
    `24/24`, `e2e` `7/7`, `stubs` `1/1` = `PASS wine_stub_exceptions 926`, `6,543 ms` harness at
    `e445c1938` / `18,895 ms` at `1a57147a2`). CoW prewarm: `1,779/1,779` PEs (`1,753` `.aot`s) in
    `30.31s` (`e445c1938`) / `30.88s` (`1a57147a2`).
  - **Non-Wine strict (`PORT_AOT_STRICT=fail` / `--mode aot-strict`, identical, `e445c1938` &
    `1a57147a2`):** **`52 / 57`** (`abi` `25/25`, `stubs` `1/1`, `os` `22/24`, `e2e` `4/7`; all
    `5/5` exit-`87` reports verified `rt_jit=0`, `jit_blk=0`).
  - **GPU (`40` cases, `MTL_DEBUG_LAYER=1`, `-j 1 --timeout 120`, `e445c1938` & `1a57147a2`):**
    **`40 / 40` (`100.0%`)** (`111,882 ms` harness / `112.14s` real, `0` `MTLDebug` at `e445c1938`;
    `123.06s` harness at `1a57147a2`).
  - **Wine (`1,651` cases, `-j 6 --timeout 20`, `1,651/1,651` cache hits):**
    - **`e445c1938` (`247,197 ms` harness / `247.57s` real):** **`1,651 / 1,651` raw PASS
      (`100.00%`)** (`37/37` `v24` clusters, `+911 / -0` vs. `v24`, `0` fail/skip/cerr/timeout;
      `zero_links213` `581 ms`, `zero_sassoc469` `641 ms`, `zero_profile498` `455 ms`).
      **`1,748 / 1,748`** exiting core+GPU+Wine AOT-only tests verified `rt_jit=0` (+ `195/195`
      standalone/stress). Standalone `93` audit: **`93/93` `rc=0`, `busy=0`, `unimpl=0`,
      `nz_rt_jit=0`** (`31.29s`). `zero_scn389`: **`20/20` solo + `20/20` `-j 6`** (`70/70` +
      `70/70` combined across `#2054`+`#2059` after `d807746d7`). `zero_sync538`: **`10/10`** +
      **`50/50`** neighbors. Extra standalone: `zero_links213` PASS (`busy=0`); `zero_profile498`
      PASS with `1` expected `BUSY re-entrant wwinstor` on `CPrivateProfileCache_Save`
      `0xffff400075000040` (`win32-winstorage-d` `#127`).
    - **`1a57147a2` (`235.07s` harness):** `1,648 / 1,651` raw (`99.82%`; `zero_links213`,
      `zero_sassoc469`, `zero_profile498` regressed due to missing `users` dir in
      `STANDARD_TRANSLATOR_DIRS`, fixed by `e445c1938`; `zero_scn389` `46/50` solo & `46/50` `-j 6`,
      fixed by `d807746d7`); `1,748/1,748` `rt_jit=0`.
- **Other shipping titles (`19/19`, headless):**
  - **Marvel's Spider-Man 2 (`1a57147a2` gameplay + `e445c1938` DLSS 4.5 diag):**
    - Gameplay confirmation (`1a57147a2`, `.Async`, `MTL_DEBUG_LAYER=1`, CoW game + CoW `w28` PSO
      cache via `PORT_SHADER_CACHE` + CoW saves): `8/8` AOT (`5,595,787` blks prewarmed, `13.69s`),
      **`rc=0` (`live_ctl_quit`)**, `216.25s`, `1stPres=9,591 ms`, **`1,228` presents**,
      `exec_lists=16,298`, **`pso_ok=6,312 / pso_err=0`**, **`arc_hits=6,277 + mem=33`
      (`99.97%`)**, **`t1_comp=0`**, `[dstorage]` `req=123,018 ok=123,018 fail=0 gd=3,585
      tex=3,585`, **`MessageBoxW=2`** (Wave 27 #3 save-dir dialog eliminated), **`0`** `MTLDebug` /
      `validate_inactive_dsv` / `BUSY` / stubs / unresolved; reaches **`CONTINUE GAME` -> live
      Brooklyn gameplay + active web-swinging** (matching `#2039` `.Sync` `412.25s` / `2,313`
      presents and packaged zero-`allow-jit` static-AOT `SpiderMan2.app` `1.1G`, `11`
      `libaot_*.dylib`, `305.32s`, `2,091` presents, `runtime_jit_compiles=0`, `0` `allow-jit`,
      `MessageBoxW=2`). Honest defects: soft-edged dark rectangular foreground blocks in Brooklyn
      gameplay, `8× [NxUpscaler] Failed to evalulate FSR, code = 3` + `0x80070057` (`CmdList#9` at
      `spider-man2.exe+0x2ccf4e1`) on menu→gameplay transition, and `live-ctl` `moveto` hover quirk
      on `2` startup screens.
    - DLSS 4.5 diagnostic (`e445c1938`, `90s`, `-v`, `MTL_DEBUG_LAYER=1`, `PORT_DLSS=1 PORT_DLSS45=1
      PORT_DLSS45_DLL=<DLSS_DIR>/310.9.16.0/nvngx_dlss.dll`): **`rc=124`** (`90.37s`), `1stPres=
      14,985 ms`, `220` presents, `pso_ok=4,031 / pso_err=0`, `arc_hits=4,002 + mem=29`
      (`100.00%`), `t1_comp=0`, `MessageBoxW=2`, `<drive_c>/users/` empty (no shadow `users/user/`),
      `0` `MTLDebug` / `validate_inactive_dsv` / crashes / `BUSY`. `CryptDecodeObjectEx(0x10001,
      0x48)` (`73e43787b`) ran `2×` and **unlocked Streamline** (`Streamline was successfully
      initialized.`, `SL DLSS` / `SL DLSS RR` / `DLSSG` support `Result::eOk`, max `3` gen frames;
      replacing `1a57147a2`'s `DLSS init, code = 0xbad00001`). **Caveat:** `nvngx_dlss*.dll` was not
      loaded yet because active settings remained `FSR` / `None` and `sl.interposer.dll` is
      `builtin=true` in `games/spider-man-2/game.toml`.
  - **Overwatch (`e445c1938`, `60s`, read-only, `--trace-exceptions`, `0` host Steam procs):**
    *(Resolved `1a57147a2` `SIGBUS` `rc=138` regression in `e445c1938`.)* Main: **`rc=1`
    (`ExitProcess(1)`)**, **`32.84s`** real (`elapsed_ms=32,637`), **`6,157,917,837` steps**,
    `395,071` host calls, `19,959` JIT blks, `32` mods, **`44,641/44,641` exc** (`subpage_av=457`,
    `unwind_resumed=44,640`, `thread_exit=1`), **`0`** crashes / `SIGBUS` / `subpage_unhandled` /
    stubs / unresolved / `BUSY` / `UNIMPLEMENTED`. Verbose (`-v`): **`rc=1`**, `34.27s`,
    `5,336,719,841` steps, `35,062/35,062` exc (`subpage_av=457`); confirmed
    `WinVerifyTrust("steam_api64.dll") -> hr=0x0` (`cs_certs=3`, `last_trusted_root=1`),
    `SteamAPI_RestartAppIfNecessary(0x23f942)`, `SteamAPI_Init(0x23f942)`, honest Steam-not-running
    `MessageBoxW`, and `ExitProcess(1)` matching Rust parity.
- **Headless Alan Wake 2 canary (`PORT_HEADLESS=1 PORT_TRACE_GPU=1`, `1a57147a2` — not re-run at
  `e445c1938`):** Rust reference rows are the pre-wave baseline (`865203d57`); Blood columns
  compare traced runs across `v26` (`896aef2b7`), `v27` (`55323d3fd`), and **`v28` (`1a57147a2`)**.
  FPS is `presents / (elapsed_ms / 1000)` with post-first-present FPS after the slash.

| Run / Metric | Rust (pre-wave) | Blood `896aef2b7` (`v26`, traced) | Blood `55323d3fd` (`v27`, traced) | **Blood `1a57147a2` (`v28`, traced)** |
|---|---|---|---|---|
| **16T prewarm (default `lse2`)** | `8.79s`, `6.18 GiB` *(31 mods)* | `7.64s`, `2.80 GiB` *(14 mods, `3,179,032` blks, `555,399,797` B)* | `7.88s`, `2.63 GiB` *(14 mods, `3,179,032` blks, `555,399,797` B)* | **`7.96s`, `2.72 GiB`** *(14 mods, `3,179,032` blks, `555,399,797` B)* |
| **`cold30` (universal `19/19`)** | `518` (`17.27 FPS`) | `2,170` (`72.30` / `94.50` FPS, `7,052 ms`, `4.84 GiB`) | `2,388` (`79.47` / `97.51` FPS, `5,558 ms`, `4.88 GiB`) | **`999`** (`33.02` / `57.34` FPS, `12,831 ms`, `4.68 GiB`) |
| **`warm45` (universal `19/19`)** | `1,212` (`26.93 FPS`) | `3,980` (`88.42` / `105.31` FPS, `7,218 ms`, `5.13 GiB`) | `4,385` (`97.42` / `110.58` FPS, `5,359 ms`, `5.09 GiB`) | **`4,213`** (`93.61` / `107.57` FPS, `5,842 ms`, `5.19 GiB`) |
| **`cold30` (AW2-pruned `2/19`)** | — | `2,324` (`77.43` / `102.58` FPS, `7,359 ms`, `4.80 GiB`) | `2,356` (`78.52` / `101.15` FPS, `6,713 ms`, `4.75 GiB`) | **`2,301`** (`76.68` / `103.68` FPS, `7,813 ms`, `4.85 GiB`) |
| **`warm45` (AW2-pruned `2/19`)** | — | `3,981` (`88.45` / `106.39` FPS, `7,592 ms`, `4.90 GiB`) | `4,356` (`96.79` / `111.55` FPS, `5,954 ms`, `4.62 GiB`) | **`4,248`** (`94.27` / `110.77` FPS, `6,714 ms`, `4.69 GiB`) |

  - All **`8/8`** `1a57147a2` AW2 runs exited cleanly (**`rc=124`**) with **`0`** faults, **`0`**
    `BUSY`, **`0`** `UNIMPLEMENTED`, **`0`** stubs, **`0`** `pso_err`, and **`0/0` bailouts
    (M/W)**. `univ_cold30` / `univ_warm45` saw elevated `lib` compile time (`366.5s` / `833.9s`,
    `univ_warm45` `arc_hits=210/1,158`), whereas `aw2_cold30` / `aw2_warm45` stayed at `204 ms` /
    `169 ms` (`aw2_warm45` `arc_hits=1,140/1,158`).
  - **Zero-`allow-jit` `Static.app` (`721M`) & `StaticT1.app` (`723M`) (`1a57147a2`, `aot-only`,
    `18` `libaot_*.dylib` / `676,061,472` B, **`15`** attached = **`3,198,783`** blocks /
    `633,363,476` B, `bundle=PASS codesign=PASS`, `0` `allow-jit`, `rt_jit=0`, fresh empty probe
    bundle IDs):** `Static.app` `cold30` **`726`** (`18,446 ms` `1stPres`) / `warm30` **`1,948`**
    (`8,157 ms` `1stPres`); `StaticT1.app` (`125` `.metallib`s / `2,643,058` B with `pso/` stripped
    before `--precompiled-shaders`) `cold30` **`1,125`** (`11,771 ms` `1stPres`) / `warm30`
    **`1,939`** (`5,998 ms` `1stPres`, `64.10` / `79.95` post-1st FPS).
- **Honest known limitations (`1a57147a2` / `e445c1938`):**
  1. **Upstream `blood 0.0.25` compiler & `ios-arm64` limits:** `0.0.25` (`anomalyco/blood`, source
     not in workspace) still lacks `Ffi.ios`, rejects `--emit staticlib` on packages with active
     `-l`/`-framework` flags, crashes `prelink` on `ios-arm64 --lto thin` (`AArch64ISD::PMULL` on
     `std.hash.crc32_from`), localizes `_port_static_aot_{register_desc,host_xfer}` (globalized via
     `llvm-objcopy --globalize-symbol` + `ranlib`), hangs on workspace-wide `blood test --list`,
     inflates `memo.a` on multi-package `blood test` cohorts, and stalls if `--release` and
     `--release --opt s --lto off` are mixed in one `BLOOD_DB`. `4` non-`k2-objects` store blobs
     remain `>= 128 MiB` (max **`2.55 GiB`** `k2-cache/build/memo.pack` at `1a57147a2`), while all
     `462` clean-build `k2-objects/` stay `< 128 MiB` (max **`109.81 MiB`** / `115,143,355` B at
     `e445c1938`).
  2. **Physical iOS launch, Overwatch Steam client & SM2 visual/DLSS:** signed `HelloProbe.app`
     installed (`rc=0`) & uninstalled (`devicectl` `rc=0`) on `iPhone19,4` (`27.4`), with launch
     blocked solely by the lock screen (`FBSOpenApplicationErrorDomain 7`, `Locked`). Overwatch
     requires a live running Steam client for `SteamAPI_Init(2357570)` (honest `MessageBoxW` +
     `ExitProcess(1)` matches Rust parity). Spider-Man 2 reaches live Brooklyn gameplay + active
     web-swinging on both `port-runner` and packaged `SpiderMan2.app`, with soft-edged dark
     rectangular foreground blocks, `8× FSR code = 3` / `0x80070057` on menu→gameplay transition,
     a `live-ctl` `moveto` hover quirk on `2` startup screens, and `nvngx_dlss*.dll` not yet loaded
     during the `PORT_DLSS=1 PORT_DLSS45=1` run (saved settings stayed `FSR`/`None`;
     `sl.interposer.dll` is `builtin=true` in `game.toml`).
  3. **Intentionally refused deferred methods & minor follow-ups:** `926` `EXCEPTION_WINE_STUB`
     entries and **`3/15`** deferred shard methods remain intentionally refused
     (`initiate_system_shutdown` permanent safety refusal, `wlan_enum_interfaces` matching Rust
     policy forbidding host Wi-Fi queries, `winusb_open_device` matching Rust with no `IOKit` USB
     backend; `0` live gaps). Open Wave 28 follow-ups: `zero_profile498` single expected `BUSY` on
     `CPrivateProfileCache_Save` `0xffff400075000040` (`win32-winstorage-d` `#127`), `2`
     pre-existing inter-procedural wrapper-hidden `0x1704` SCCs (`0x1E -> 0x22 -> 0x1C -> 0x23 ->
     0x1E` and `0x50 <-> 0x51`), `AW2_GAME_DIR` not yet wired into `RunnerEnv` `legacy_game_dir` in
     `env_log.blood`, and AW2 `univ_cold30`/`univ_warm45` elevated `lib` compile time (`366.5s` /
     `833.9s` vs. `aw2_cold30`/`aw2_warm45` `204 ms` / `169 ms`).
  4. **Shader, compute & signing limits:** `0` `Developer ID Application` signing identities (`1`
     `Apple Development`), and AW2 `Static.app` `required_shards.json` auto-selected `3` shards
     (`wnetras,wntdll,wsysadmin`) vs. the supplied `2/19` runner. Tracked DXIL leaves only **`2`**
     intentional `.dxil` negative controls (`split_sync.dxil`, `include_helpers.dxil`). Game scans
     leave `330` AW2 AGS UAVs, `76` SM2 unsupported (`30/30` `dstoragecore.dll` `undef phi`
     cleared), and `160` OW unsupported. In `cubin-metal`, **`3`** legacy OW
     `3.7.10.0/sl/nvngx_dlssg.dll` `sured.p.{max,min}.2d.b64.zero` kernels remain honestly rejected
     (matching Rust `ptx.rs` & Metal 4.0 limits), and raw SASS-only ELF remains declined (`0` on
     disk across all `13` distinct DLLs). OpenDLSS-NR is excluded except `5` numeric helpers
     (`--nr-*` stay exit-`2` in `d3d12-replay`). `games/alan-wake-2/crates/aw2-game` remains outside
     `port-runner`.

See [`blood/README.md`](../blood/README.md) for the full 317-package index, Stage 3 domain-grouped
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
