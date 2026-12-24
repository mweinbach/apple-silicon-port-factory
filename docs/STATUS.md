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

### Experimental Blood `0.0.20` workspace (`blood/`)

An incremental Blood `0.0.20` rewrite workspace lives alongside `crates/` under
[`blood/`](../blood/README.md) ([`blood/workspace.blood`](../blood/workspace.blood)). It is tracked
separately from the Rust `crates/` catalog totals above (`games/`, `macos/ASPF`, and `ios/PortHost`
remain outside Blood):

- **Scale & checks:** **`123` packages** (`120` libraries + `3` executables; `1,101` `.blood` files /
  `826,746` LOC + `25` native `.c`/`.h`/`.m`/`.S` files / `26,134` LOC = **`852,880` LOC** total,
  plus `blood/packages/wwise-vorbis/gen_codebooks.py`), including embedded `port-dll-tables`
  (`7,916` versioned forward rows across `59` DLLs + `4,585` Wine 12 rows across `96` DLLs),
  `win32-wldap32`, and `win32-steam`. Verified on `t3/swarm-blood-port-cleanup` (`7d362b4be`):
  `blood check --all-errors` `ok: check`, `blood lint` `ok: 0 lint findings`, **`1,799` total Blood
  tests** (`1,787 / 1,787` full run passed on `bdb5927a5` + `245 / 245` across all 7 subsequently
  modified packages incl. `+12` new tests; `0` failed/skipped/refused; **`76 / 76`**
  `packages/x86-verify` under `X86_VERIFY_REQUIRE_JIT=1 X86_JIT_EXT_REQUIRE_JIT=1`),
  `gen_blood_dll_tables.py --check` and `gen_blood_codegen_hash.py --check` (`rc=0`),
  `port-factory doctor --repo .` **`10 ok, 0 failed/drifted, 1 skipped`**,
  `scripts/audit_repo_hygiene.sh` **`[10/10]`** pass (`[7/10]` skipped without `--doctor`; `[10/10]`
  enforces `blood/packages/` LGPL scope allowlisting only the 6 `port-manifest` files, keeping all
  `win32-*` strictly clean-room MIT/Apache-2.0), and `otool -L` Apple-only on all three release
  binaries.
- **CPU / ISA, JIT & AOT:** Pure-Blood `x86-decode-ext` covers baseline x86-64, x87, SSE–SSE4.2,
  AVX/AVX2/FMA3/F16C/BMI1/2 (all 351 VEX ops wired), EVEX/AVX-512, VEX opmask (`k0..k7`), and
  AMD XOP `vprot{b,w,d,q}` with a zero-allocation packed fast-scan decoder (zero Zydis).
  `x86-jit` / `x86-jit-ext` / `x86-jit-exec` provide permanent GPR/XMM pinning
  (`JitOptions.new_pinned()`), a 241-word `PinnedStubBank` + 64 KiB 2-way IC / 64 KiB shadow RAS +
  inline `AOT_PROBE`, a unified `x86-jit` emitter covering **`450`** JIT-lowered `x86_ir` mnemonics
  (`+273`; `x86-jit-ext` layers over the same emitter), `hw_fpcr` `MXCSR` support (`FTZ == DAZ`;
  mixed `FTZ != DAZ` bails cleanly to `x86_interp`), `GS:` TEB addressing, **`19` `kernel32` + `7`
  `ntdll`** zero-spill inline fast thunks (`PORT_FAST_THUNKS`, default on when not verbose; plus a
  402-word / `1,608` B zero-`MAP_JIT` PIC `APFT` table embedded in static AOT v7 bank 0 at
  `+1024..2632`), opt-in Phase 3 optimizing region/counted-loop translation (`--aot-opt` /
  `PORT_AOT_OPT=1`), zero-copy `mmap` `.aot` v9 (reads v5–v9; `AOT_CODEGEN_VERSION = 6`) +
  deterministic parallel prewarm (`--aot-threads`) + lock-free flat `ProbeTab` + v7 static AOT
  (`StaticAotModuleDesc`, 136 B, `PortStaticExeBase` in `Info.plist`, `_port_static_aot_host_xfer`
  GOT veneer), opt-in `PORT_JIT_LSE2=1` with lock-free `MAP_JIT` 16 B self-patching exact-TSO
  islands (default `false`), trapped pinned JIT recovery (`call_jit_trapped_with_state` +
  `opt_region`/`opt_loops` fault-PC tracing), a 32-byte `FastOp` block arena + opt-in
  `PORT_INTERP_LOOPS` loop kernels in `x86-exec`, and a 32-core `RunnerAtomics` wait-slot convoy fix
  in `port-runner`. `x86-verify` Tier-2 curated corpus is **`201 / 207`** passed / `6` skipped / `0`
  diverged (up from `194 / 207`). `port-mapper` probes a deterministic FNV-1a-seeded high-VA window
  (`[0x90_0000_0000, 0xF0_0000_0000)`) when a module's preferred base is occupied so offline AOT
  keys match across runs.
- **3 standalone ARM64 binaries** (`--release --opt 3 --lto thin`, Apple-only `otool -L`):
  `port-runner 0.2.0 (blood)` (`16.1 MiB` / `16,857,049` B; all **42** non-base `win32-*` packages
  wired incl. `win32-wldap32` and `win32-steam`, embedded `port-dll-tables`, `226` builtin DLLs /
  `18,256` entries, `D3D12` `Device1–9`, `CreateQueryHeap`, DXGI swapchain back-buffer sharing, live
  CoreAudio WASAPI `IAudioClient{,2,3}` / `IAudioSessionManager{,2}` / `IAudioSessionControl{,2}`,
  `win32-window` AppKit/`CAMetalLayer` host, shared `MTLLibrary` `StageCache` + Tier-2 `MTL4Archive`
  disk cache, MSVC SEH/FH4 unwind dispatch, offline `--prewarm-aot` / `--aot-opt` / `--aot-lse2` /
  `--emit-static-o` / `--aot-only`, signed `Contents/Frameworks/libaot_*.dylib` v7 static
  descriptors, and `.app` bundle auto-discovery via `_NSGetExecutablePath` with read-only bundle
  containment and per-app container isolation), `port-factory 0.1.0 (blood)` (`9.6 MiB` /
  `10,110,986` B; **`52`** live / **`38`** honest `rc=2` commands; `bundle-app` and
  `steam-convert <src> --format app` for APFS CoW macOS `.app` bundling, offline AOT or
  `--static-aot` dylib linking with `PortStaticExeBase` in `Info.plist`, zero-`*.mtl4a` check,
  inside-out `codesign`, and `bundle-verify`; `doctor --repo .` `10 ok, 0 failed/drifted, 1 skipped`),
  and `d3d12-replay 0.2.0` (`4.2 MiB` / `4,455,052` B; Tier-2 Metal 4 replay `60/82` trace calls,
  `--shaders`, `--golden` via Apple `CommonCrypto` `CC_SHA256`). Note: `blood 0.0.20`
  `--emit staticlib` rejects packages with `-l`/`-framework` flags, so macOS static AOT keeps signed
  `Contents/Frameworks/libaot_*.dylib` rather than a single static-linked `libport_runner.a` (iOS
  single-binary static linkage remains gated on `staticlib` framework passthrough).
- **Guest corpora (`tools/blood_guest_corpus.py`, clean env) & D3D12:**
  - `os`: **`24 / 24`** passing across `interp`, `jit`, `aot`, and `aot` + `PORT_AOT_OPT=1`
    (forwarded directly via `PASSTHROUGH_ENV_KEYS`).
  - `stubs`: **`1 / 1`** (`965 / 965` rows: `693` stub + `272` syscall) in `interp` and `jit`.
  - D3D12 (`MTL_DEBUG_LAYER=1`, `0` validation errors): tracked
    `crates/port-loader/tests/d3d12/triangle_compute.c` passes in `--jit --no-aot` and
    `--prewarm-aot` + `--aot`, plus a synthetic `RegisterClassExW` `IDXGISwapChain3` 64×64 swapchain
    clear (`rgba=(64,128,192,255)`). *(Note: `d3d12_sc.exe` is not tracked in the repo, and
    `user32.dll!RegisterClassA` remains unimplemented.)*
  - Honest remaining tail: `abi` **`0 / 25`** (`interp`; missing `ucrtbase.dll!__CxxFrameHandler3`,
    `msvcrt.dll!__RTtypeid`, `vcruntime140.dll!__RTDynamicCast`, `msvcp90`, unhandled SEH/C++
    `exit 125`, and remaining assertion/exit buckets) and `wine` **`0 / 100`** sample (`interp`;
    `91` `ERROR_PROC_NOT_FOUND` on deep Rust-only Win32 exports, `3` `LoadLibrary` `126`, `4` error
    `182`, `2` error `0`).
- **Verified Alan Wake 2 metrics** (Apple Silicon, `Metal.xctoolchain` `metal` present, `rc=124`
  timeout exits, `audio_init=true`, `0` PSO errors):
  - **Mapped `--no-run` & `--ops-report` (`7d362b4be`):** mapped `--no-run` loads `56` modules with
    `0` unresolved imports (`0.08s`); builtin-only `--ops-report --no-run --report-json` resolves
    `613 / 1088` imports (`475` unresolved across 14 unmapped on-disk DLLs, matching JSON
    `475 == 475`).
  - **CLI `--jit --no-aot` `PORT_JIT_LSE2` A/B (`bdb5927a5`):** 15s warm `LSE2=0` `2,977.2M steps/s`
    (`0` signals) vs `LSE2=1` `3,020.9M steps/s` (`2,752` signals — a **647.7×** drop from the prior
    `1,782,541` `SIGBUS` storm; `5,675` in 60s); 60s warm `LSE2=0` `1,497.1M steps/s` / `444`
    presents (`526` part-cold, `IPC 2.60`, `0` signals) vs `LSE2=1` `1,400.2M steps/s` / `523`
    presents (`IPC 2.36`, `5,675` signals). `PORT_JIT_LSE2` stays opt-in (`false` default).
  - **Disk `.aot` + JIT bundle (`bdb5927a5` vs prior baseline):** `23` modules (`4,315,402` blocks),
    `912M` (`955.8 MB`, down from `1.5G` prior baseline), `alanwake2.exe` `386.0 MiB` (`404.7 MB`,
    down from `693 MB`). 45s cold-PSO headless: **`1,895.6M steps/s`**, **`374`** presents
    (`8.31 FPS`, `391/0/0` PSO ok/err/arc, `0` signals); 20s warm-PSO `--window`:
    **`3,309.9M steps/s`**, **`379`** presents (`18.95 FPS`, `IPC 3.25`, `504/0/390` PSO, `0`
    signals). *(Prior baseline: `612` presents in 60s warm-PSO headless and `184` in 30s warm-PSO
    `--window`.)*
  - **`--aot-opt` disk `.aot` (`7d362b4be`):** `14.64s` parallel prewarm (`16` threads, `23`
    modules, `4,315,402` blocks, `1.29 GiB` / `1.387 GB`); 30s cold-PSO headless (auto-loaded with
    `PORT_AOT_OPT` unset): **`3,098.1M steps/s`**, **`370`** presents (`12.33 FPS`, `1,089` PSOs
    compiled, `0` signals).
  - **Zero-`MAP_JIT` `--static-aot` bundle (`7d362b4be` vs baselines):** no `allow-jit` entitlement,
    `23` `Contents/Frameworks/libaot_*.dylib`, `616.8 MiB` (`alanwake2.exe` `263.3 MiB`),
    auto-attaching `23 / 23` via `PortStaticExeBase` in `Info.plist` (`bundle-verify` `10/10` and
    `codesign --verify --deep --strict` `rc=0` before/after launch after stripping 14 pre-existing
    dangling/escaping source symlinks from the `.app` copy and re-signing). 45s warm-PSO headless:
    **`2,746.1M steps/s`** (`123.57B` steps), **`174`** presents (`6a2`; **`8`** on `6a` at
    `2,880.1M steps/s`), `5.82M` `host_calls`, `1.87M` `ic_miss`, `0` signals (vs pre-PIC-thunk
    `bdb5927a5` `--static-exe-base` baseline: `21.97B` steps, `11` presents, `81.0M` `host_calls`,
    `35.2M` `ic_miss`; prior baseline: `5` presents in 45s). 20s warm-PSO `--window`:
    **`3,903.7–3,916.9M steps/s`** (`IPC 3.84–3.86`, **`5`** presents, `0` signals).
  - **Open perf caveats:** headless warm-`MTL4Archive` PSO hits in `Static.app` (`6a`/`6a2`)
    exhibited a `lib` latency spike (`126`–`163` PSOs `> 1,000 ms`, `max 4,372–4,528 ms`, vs `0`
    slow PSOs in `--window` and `lib_max=3 ms` in cold-PSO `--aot-opt`), and `Static.app` present
    counts varied vs disk `.aot` (`8` / `174` in 45s headless vs `374` cold-PSO disk `.aot`; `5` in
    20s `--window` vs `379`).

See [`blood/README.md`](../blood/README.md) for the full 123-package index, build commands,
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
