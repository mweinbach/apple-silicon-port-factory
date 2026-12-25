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

- **Workspace (W2–W5 100% Win32 `impl` coverage, `342a0f3d9`; prior W0/W1 baseline `134cc2259`
  had `137` packages):** **`296` packages** (`293` libraries + `3` executables; `4,581` `.blood`
  files / `3,125,068` LOC + `32` native `.c`/`.h`/`.m`/`.S` files / `34,421` LOC = **`3,159,489`
  LOC**, plus `blood/packages/win32-icu-b/NOTICE.txt` and
  `blood/packages/wwise-vorbis/gen_codebooks.py`; `216` `win32-*` packages = `2` base + `118`
  direct leaf + `92` sharded leaf via `4` Stage 2 `staticlib` wave shards `win32-wave{4,5a,5b,5c}`,
  plus pure-Blood `MIT OR Apache-2.0` `port-wave-abi`), **`619`** literal `BUILTIN_DLL_NAMES`
  (**`613`** canonical; `+449` across W3–W5 over W2's `170`),
  `port-builtin-pe/ordinal_limits.blood` **`130`** entries (`+28` additions,
  `ws2_32.dll: 500 -> 1142`, preserving `d3d12.dll = 116`), `30` inline ARM64 `APFT` fast thunks,
  `942/942` `db/isa_coverage.tsv` `Arm64` mnemonics verified by `port-factory doctor --repo .`
  **`11 ok, 0 failed/drifted, 0 skipped`** (`342a0f3d9`), `647` EVEX + `467/467` decoded VEX +
  `34` `fast_loops` kernels, `83` ported `port-factory` commands, and `native-dxil` **`371/392`**
  live Metal 4 (`21` unsupported, `0` invalid).
- **Live `DllRegistry` coverage (`342a0f3d9`, `--ops-report --no-run -v` vs. `db/win32_apis.tsv`):**
  **`625 / 625` DB DLLs** (**`626`** canonical DLLs / **`69,237`** registry entries);
  **`61,737 / 61,737` (`100.00%`)** live entry-point coverage on `impl` (`real + partial`):
  **`61,714`** named (`58,107 / 58,130` `real`, `3,607 / 3,607` `partial`) + **`23`** strictly
  ordinal-only `-noname` exports resolved by ordinal (`profapi.dll` `17` `@101..@117`, `wmp.dll`
  `4` `@3000,@3002..@3004`, `xpsprint.dll` `2` `@3,@5` — not fabricated by synthetic Rust wrapper
  names). Fixed ordinals on named `impl`: **`4,402 / 4,402` (`100.00%`)** (`5,322 / 5,322` all
  `impl` with ordinal). **`965 / 965`** `WineStub` rows preserved (`693` `stub` + `272` `syscall`,
  `0` unresolved); **`0`** `.WineStub`s on `impl`; `failing`: `14 / 133` (`119` unresolved).
  Dangling forwards: **`0`** on `impl` and `versioned_forwards.tsv` (`7,916 / 7,916`);
  `3,616 / 3,620` `wine12_exports.tsv` (`4` unchanged `sspicli.dll -> secur32.dll` `failing` rows).
  `HASH_NAMES`: `eat=0, reg=0` (`0 / 5,477` literal `#<ord>` lookups).
- **Stage 2 `staticlib` wave sharding (`scripts/build_port_runner.sh`):** splits `92`
  `staticlib`-safe W4/W5 packages across `win32-wave4` (`27`, `0x50..0x6A`), `win32-wave5a` (`22`,
  `0x72..0x87`), `win32-wave5b` (`21`, `0x88..0x9C`), and `win32-wave5c` (`22`, `0x9D..0xB6` excl.
  bcrypt/zlib) built with `--emit staticlib --rt-prefix wave{4,5a,5b,5c}` into gitignored
  `blood/packages/port-runner/prebuilt/libwave*.a` (keeping `6` `libs`/`frameworks`-bearing W4/W5
  packages direct: `win32-ncrypt-ext`, `win32-bcrypt-sspi-ext`, `win32-t3-middleware-1`,
  `win32-t3-crypto-sec-{1,2,3}`). Stays under Blood `0.0.21`'s `128 MiB` `MAX_OBJECT` companion-frame
  and `16 MiB` `b2.core.blob.v1` caps (`port-runner` link plan `74.59 MB` / `71.13 MiB`, companion
  `close` `97.80 MiB` / `128 MiB`, largest blob `14.53 MiB` / `16 MiB`; each shard `10.9–13.6 MB`,
  `~10s`), paired with `port-wave-abi`, `ExtHandle` cold-state decoupling,
  `ASPF_EXTRA_PROBE_RANGES = 16`, `SetUnhandledExceptionFilter` + Rust-parity `posix_exit_code`,
  and `KUSER_SHARED_DATA` (`0x7FFE_0000..0x7FFE_1000`) shadow-page read emulation.
- **Tests, builds & gates (`342a0f3d9`):**
  - `blood check` PASS and `blood lint` **`0`** findings on checked/built targets (`0`
    workspace-wide at `cc86cd425`), `bash scripts/audit_repo_hygiene.sh --staged` PASS
    (`[1/10]`–`[6/10]`, `[8/10]`–`[10/10]` `[OK]`, `[7/10]` skipped without `--doctor`; `2,940`
    `LGPL-2.1-or-later` files in `win32-*/` + `6` allowlisted `port-manifest` files), and all `4`
    generator `--check`s PASS (`gen_blood_ordinals.py`, `gen_blood_codegen_hash.py`,
    `gen_blood_dll_tables.py`, `gen_win32_forwards.py`).
  - Release binaries (`--release --opt 3 --lto thin`, 100% Apple-only `otool -L`): `port-runner`
    **`101.09 MiB`** (`106,002,924` B, `21` deps, `130.32s` total release incl. 4 shards),
    `port-factory` **`11.95 MiB`** (`12,526,173` B, `13` deps), and `d3d12-replay` **`5.64 MiB`**
    (`5,908,893` B, `10` deps).
  - `x86-verify` (**`92/92`** PASS under `X86_VERIFY_REQUIRE_JIT=1 X86_JIT_EXT_REQUIRE_JIT=1`,
    prior baseline).
  - Targeted `blood test` at `342a0f3d9`: `port-runner` **`58/58`**, `win32-setupapi-core`
    **`7/7`**, `win32-dbghelp-imm` **`11/11`**, `win32-wininet-ext` **`7/7`**, `win32-wave4`
    **`3/3`** (`0` fail/skip/refused; Stage 2 infra **`110/110`**). Prior workspace baseline:
    **`2,077/2,079`** at `cf393eff3` + `249/249` touched/fixed + `147/147` reverse-dep packages at
    `cc86cd425`.
- **Release guest corpora (`ulimit -s 8176`, `tools/blood_guest_corpus.py`, `342a0f3d9`):**
  **`65/65`** unique non-Wine PASS (**`114/114`** runs, `0` fail: `os` jit/aot `24/24`, `abi`
  jit/aot `25/25`, `stubs` jit `1/1`, `gpu` jit `8/8`, `e2e` jit `7/7`). Full `1,651`-test
  `wine_guest_corpus` (`--suite wine --mode jit -j 32 --timeout 15`): **`138` pass / `1,513` fail /
  `0` skip / `0` compile_err / `0` timeout**, with **`0` `SIGSEGV`, `0` `SIGBUS`, `0` `SIGABRT`,
  `0` `SIGILL`, `0` `SIGTRAP`, `0` `exit 125`, `0` `exit 126`** (`1,490` `exit 1` + `23`
  Rust-parity unhandled SEH `posix_exit_code`s under unbridged `*Host.Unavailable`: `17` `247`,
  `2` `166`, `2` `228`, `1` `13`, `1` `99`; up from `37/1,651` at `134cc2259`). Remaining `1,513`
  failures are overwhelmingly unbridged `*Host.Unavailable` leaf host hooks and optional behavioral
  parity (kept open in [TODOS.md](TODOS.md)).
- **Headless Alan Wake 2 (M3 Ultra 32-core, macOS `27.3`, `PORT_HEADLESS=1`):** Rust reference rows
  below are the pre-wave headless baseline (`865203d57`); Blood columns distinguish `cf393eff3` and
  `cc86cd425` explicitly.

| Run / Metric | Rust (pre-wave) | Blood (pre-wave) | Blood `cf393eff3` | Blood `cc86cd425` |
|---|---|---|---|---|
| **16T prewarm (default `lse2`)** | `8.79s`, `6.18 GiB` *(31 mods)* | `12.65s`, `63.87 GiB` *(23 mods)* | `6.42s`, `2.70 GiB` *(20 mods, `--aot-pcmap`)* | **`6.14s`, `2.71 GiB`** *(20 mods)* |
| **Warm 45s (`lse2`, `PORT_TRACE_GPU=1`)** | `1,212` (`26.93 FPS`, `46.27` inc) | `625` (`13.89 FPS`) | `4,230` (`94.00 FPS`, `108.00` inc) | **`4,608` (`102.40 FPS`, `inc 30→45s 117.20 [115.27..117.20] FPS`, `sys 22.39s` = `4.86 ms/fr`)** |
| **Warm 45s (`lse2`, `PORT_TRACE_GPU=0`)** | — | — | `4,216` (`93.69 FPS`, `sys 22.27s`) | **`4,618` (`102.62 FPS`, `sys 22.46s`)** |
| **`cold-30s` (`lse2`)** | `518` (`17.27 FPS`) | `413` (`13.77 FPS`) | **`2,125` (`70.83 FPS`; `2,408` / `80.27` with `PORT_MAX_PSO_COMPILES=0`)** | — |
| **`std_w_45s`** | — | `625` (`13.89 FPS`) | **`4,043` (`89.84 FPS`)** | — |
| **`aot_only_w_30s`** | — | `5` (`25s`) | **`1,583` (`52.77 FPS`)** | — |
| **`jit_w_30s` / `jit_w_45s`** | `664` / — | — / `364` (`19.69 GiB`) | **`1,172` / `1,809` (`3.31–3.34 GiB` RSS)** | — |

  - Warm 45s (`lse2`) at `cc86cd425` recorded `arc_hits=1,083`, `0` worker bailouts, and `0`
    `pso_err`.
  - **W2–W5 15s headless smoke (`342a0f3d9`, universal `port-runner`, isolated
    `TRANSLATOR_HOME`/`PORT_AOT_DIR`/`PORT_PSO_CACHE`, `PORT_HEADLESS=1 PORT_TRACE_GPU=1`):** full
    AOT prewarm (`--aot-max-blocks 0 --aot-threads 16`, `5.93s`) `14` mods / `0` failed /
    **`3,163,147`** blocks (`554,120,969` B); 15s smoke exited cleanly (`124`), **`693`** presents,
    `first_present_ms=6908`, `pso_ok=915 / pso_err=0`, `stubs=0`, `unimplemented=0`,
    `worker_nonzero_bail=0`, `crashes=0`, `AlanWake2.exe` `1088/1088` imports resolved,
    `unresolved_count=197` (all uncalled `mfc140u.dll` ordinals from
    `CChromaEditorLibrary64.dll`, matching Rust), max RSS **`4.94 GiB`**.
  - **`alanwake2.exe` v9 `.aot` density (`lse2`, `cf393eff3`):** `95.61 B/blk` (`53.67` hot /
    `41.93` cold), `strb [x15]` `52,659`, `cset` `48,627`, `sub x8` `537,087` (`0.30/blk`),
    `aot-coverage` `99.99%` (`142,409/142,429`).
  - **Verification & `.app` bundles (`cf393eff3`):** `PORT_AOT_VERIFY=1` **`20/20`** PASS; disk
    `.app` (`--aot-dir`, 30s) **`908`** cold / **`1,918`** warm (`63.93 FPS`); `Static.app` (zero
    `allow-jit`, `20` `libaot_*.dylib`, `428M`, 30s) **`5`** cold / **`688`** warm (`22.93 FPS`).
    Both `.app` bundles pass pre- and post-launch `codesign --verify --deep --strict` and
    `bundle-verify` (`10/10` and `11/11`).
- **Honest hard limits:**
  1. `blood/packages/win32-*` permits `LGPL-2.1-or-later` Wine-derived ports (with per-file SPDX
     and upstream copyright/origin headers) alongside clean-room `MIT OR Apache-2.0` code. Live
     entry-point coverage reaches **`61,737 / 61,737` (`100.00%`)** of `db/win32_apis.tsv` `impl`
     across `625 / 625` DLLs, while behavioral parity still trails Rust because most W2–W5 leaf
     packages currently run against unbridged `*Host.Unavailable` (`138 / 1,651`
     `wine_guest_corpus` PASS).
  2. `blood 0.0.21` `--emit staticlib` / `Ffi.ios` / `ld_flags` limitation: `0.0.21` still lacks
     `Ffi.ios`, rejects `--emit staticlib` when active `Link` blocks declare `frameworks`/`libs`,
     and restricts `ld_flags`. Stage 2 `win32-wave{4,5a,5b,5c}` shards stay `staticlib`-safe (with
     the 6 `libs`/`frameworks`-bearing W4/W5 packages kept direct in `port-runner`), while macOS
     static AOT uses signed `Contents/Frameworks/libaot_*.dylib` and `ios/PortHost` staticlib
     linking awaits a toolchain fix.
  3. `games/alan-wake-2/crates/aw2-game` bespoke AW2 decompilation target remains separate from
     universal `port-runner`.
  4. `d3dcompiler_47` `D3DCompile*`, opt-in `PORT_DXR` (`RS_LOCAL_ROOT_SIGNATURE` / full
     `DispatchRays`), binary `PORT_D3D12_TRACE` writer, `cubin`/PTX/framegen ML runtimes, and
     `CreateProcess{A,W}` (`port-runner` intentionally omits `.Process`) remain
     unimplemented/deferred.
  5. Metal 4 exposes no runtime `MTLLibrary` export API; Tier-1 `.metallib` caches are read-only at
     runtime (`bundle-app --precompiled-shaders` for offline pre-bundling).
  6. `port-factory` leaves `7` Rust-crate-only commands unimplemented (`aot`, `aot-crate`,
     `cubin-audit`, `launcher`, `launcher-app`, `scaffold-op`, `scaffold-dll`);
     `SDK_REQUIRED_FILES` matches Rust `33/33`.

See [`blood/README.md`](../blood/README.md) for the full 296-package index, Stage 2 staticlib wave
sharding guide, build commands, slot/VA-band/handle-tag invariants, and FFI rules.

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
