# Project Status

This is an honest snapshot of what works today, what is tested on real Apple Silicon hardware, and
what still has gaps.

> **Blood cutover:** The sole active runtime is the **Blood `0.0.26`** workspace under
> `blood/` (**`318`** packages, kept in place). The legacy Rust workspace (`crates/`,
> `games/alan-wake-2/crates/`, Rust-only tools, and the large Alan Wake 2 Git LFS analysis tables)
> is archived on the deletion-protected `legacy-rust` branch (`archive/legacy-rust` tag).
>
> **CI runner memory (Blood `0.0.26`):** Standard GitHub-hosted `xcode-27` (arm64, `7 GiB` RAM
> assumption, no physical GPU; selects Xcode `27.3+` for Metal 4.1 SDK) runs hygiene, Swift tests
> (`macos/ASPF`), and `port-factory` (`3.93 GiB` peak RSS, fitting under `7 GiB`). Full `blood check`
> (`13.47 GiB`), `port-runner` (`46.76 GiB`), and iOS staticlibs (`46.80 GiB`) run on high-RAM
> self-hosted Apple Silicon runners (`>= 64 GiB`; see [docs/GPU_CI.md](GPU_CI.md)).
>
> **Intentionally archived / deferred items:**
> - Bespoke `aw2-game` decompilation & `aw2-data` archive repacker are archived on `legacy-rust`
>   (Alan Wake 2 runs on universal `port-runner` via `games/alan-wake-2/game.toml`).
> - `OpenDLSS-NR` is ported as the isolated `blood/packages/opendlss-nr-metal/` package
>   (`caps: []`, MIT-attributed `maanHimself/OpenDLSS-NR`), linked only by `d3d12-replay` (the
>   optional live `PORT_NR=1` post-upscale hook in `d3d12-extras`/`port-runner` is intentionally not
>   wired since no shipping game distributes OpenDLSS-NR weights). All `5/5` specialist
>   `d3d12-replay` flags (`--dispatch`, `--measure-dispatch`, `--nr-bench`, `--nr-parity`,
>   `--nr-compare`) are live (`--root-msc`/`--linear-msc` and guarded `PFCDSP` replay remain
>   honestly unsupported).
> - Live DXR 1.0/1.1 `CreateStateObject`/`AddToStateObject`/`SetPipelineState1`/`DispatchRays` is
>   wired via `d3d12-extras` -> `d3d12-cmdlist` -> `win32-d3d12-com` (gated behind `PORT_DXR=1` in
>   `CheckFeatureSupport`); `ExecuteIndirect(DispatchRays)` executes on GPU from `DEFAULT`-heap
>   arg/count buffers via `pf_rt_prepare_indirect` + `dispatch_threads_indirect` (keeping the
>   CPU-expanded path for CPU-accessible buffers; bounded `max_command_count <= 4096`,
>   `va_ranges <= 65_536`, non-DXIL-linked state object -> `E_NOTIMPL`,
>   `RT_FAULT_INDIRECT_SBT_OVERFLOW` on pool overflow). Both live D3D12 (`win32-d3d12-com` +
>   `d3d12-extras`) and offline `d3d12-replay` honor `EXISTING_COLLECTION` non-empty `pExports`
>   filter/rename. Offline `d3d12-replay` DXR replays `trace-format` ops `115`/`116`, AS builds,
>   direct/indirect `DispatchRays` (including `DEFAULT`-heap arg/count buffers), and SBT local-root
>   `.Descriptor`/`.DescriptorTable` relocation (via `pf_replay_reloc_sbt`), keeping legacy
>   header-only ops `18`/`19` and `DEFAULT` arg + local-root `.Descriptor`/`.DescriptorTable`
>   honestly `.Unsupported`.
> - `dxil-metald` daemon, `port-game-launcher`, and `9` Rust-only offline shader-kit tools
>   (`vulkan-program`, `vulkan-store`, `native-coverage`, `standalone-coverage`, `vulkan-coverage`,
>   `portable_selection`, `shader_inputs`, plus `dxil-metald` and `port-game-launcher` in the SDK)
>   are retired to `legacy-rust`.
> - `db/isa_coverage.tsv` exhaustive `iced_x86` regeneration is frozen from `legacy-rust`
>   (`tools/opsdb.sh doctor` validates schema, `ops_db`, and live `x86-jit` `942/942` mnemonics).

**[Standalone ASPF](RELEASE.md)** has local tooling for Steps 2–4 and 6–10,
including inside-out signing, release manifests and verified SDK installation.
Remaining gates include Step 1 owned canaries, Step 5 physical iPhone execution
and live Developer ID signing, notarization and Gatekeeper validation.

Related docs: [End Goal](END_GOAL.md) · [What's Needed](WHATS_NEEDED.md) ·
[What's Next](WHATS_NEXT.md) · [ToDos](TODOS.md) · [Roadmap](ROADMAP.md)

---

## 1. Universal Port Factory (`blood/packages/`)

The [Mac capture and iOS packaging workflow](PORTABLE_SHADER_COMPILERS.md#capture-on-mac-and-package-for-ios)
supports offline native Compute, Graphics and Mesh stage export, family-targeted
AIR, storage planning and optional dynamic MoltenVK staging. Device PSO creation,
memory pressure and actual game coverage still require an on-device run.

### Catalog totals

<!-- opsdb:catalog -->

- x86-64 operations — 58 families (57 JIT_ARM64, 1 TRAP_BOUNDARY), 1049 distinct mnemonics, 5995 cataloged vectors.
- Win32 — 62843 exports across 625 DLLs (58138 real, 3646 partial, 926 stub, 133 failing).
- Stub inventory — 0 sites across 0 DLLs.
- A64 emitter — 1196 test words checked against 4743 encoding forms.

<!-- /opsdb:catalog -->

`tools/opsdb.sh doctor --repo .` (`port-factory`) verifies these counts. The tiers and vector counts
are catalog metadata (`db/win32_apis.tsv` is the canonical catalog; `db/isa_coverage.tsv`
exhaustive `iced_x86` regeneration is frozen from `legacy-rust`). Individual API behavior still
needs a guest test.

### D3D12 multi-slice clears, synthetic `ntdll` version, EMF clipboard, and HID padding

In `d3d12-cmdlist`, `ClearDepthStencilView` now clears every slice of a multi-slice
DSV (both full-target and partial-rect paths, clamped to available slices at the
target mip, merging depth-only and stencil-only clears per slice). Full-target
`ClearRenderTargetView` and `ClearDepthStencilView` calls up to `64` slices defer
as per-slice entries (flushing on conflicting format/plane/flags) so bound slices
fold into `LoadAction.Clear`, and standalone RTV flushes batch compatible
single-sample slices in FIFO order (matching mip extent, up to `8` attachments and
`32` bytes/pixel tile budget, keeping distinct resources placed on the same heap
separated). `d3d12-cmdlist` tests verify multi-slice DSV full/partial readbacks,
measured render-pass reduction (`16 -> 4` standalone passes for `8× RGBA8` +
`4× 3D RGBA8` + `4× RGBA32F`; `+11 -> +3` with MRT draw folding), and placed 3D
volume grow/return/suffix `ResourceBarrier.Aliasing` round-trips under
`MTL_DEBUG_LAYER=1`.

In `port-builtin-pe`, synthetic `ntdll.dll` now emits a `180`-byte neutral-language
`RT_VERSION` (`16` / `1` / `0`) `VS_VERSION_INFO` resource directory in `.rdata`
outside `DataDirectory[0]` (pointed to by `DataDirectory[2]`), advertising the
same `win32_abi_core` `10.0.19045.0` version as `RtlGetVersion` and the PEB with
no vendor identity. In `win32-user-gdi-advapi`, `port-runner`, `win32-user32-b`, and
`win32-shard-user32`, `CF_ENHMETAFILE` (`14`) and `CF_DSPENHMETAFILE` (`0x8E`)
validate `GetObjectType(h) == 13` (`OBJ_ENHMETAFILE`), keep handles aliased
across both formats alive until the last reference is removed, and release
retired handles via `DeleteEnhMetaFile` instead of `GlobalFree`. In
`win32-input`, `HidD_SetOutputReport` and `HidD_SetFeature` accept native
per-report-ID wire lengths on multi-ID collections and trim trailing zero padding
from collection-sized buffers while preserving non-zero extensions (and returning
zero-padded buffers from `HidD_GetFeature`). Run the `ntdll_version_clipboard` OS
guest alongside `port-builtin-pe`, `win32-user32-b`, `win32-input`, and
`x86-{interp,exec,jit-exec}` unit tests.

### Local RPC NDR32 sequences and Win64 SEH dispatch

The local NDR32 `/Oif` interpreter (`win32-rpcrt4-core`, with `NdrConvert2` in
`win32-rpcrt4-b`) supports both synchronous and asynchronous top-level
`FC_CARRAY`, `FC_CVARRAY` (including non-zero element offsets within
`offset + actual <= max`), conformant strings (`FC_C_CSTRING` / `FC_C_WSTRING`,
including `FC_STRING_SIZED` for `[in]`/`[out]`/`[in, out]`), and fixed strings
(`FC_CSTRING` / `FC_WSTRING`) for pointer-syntax (`IsSimpleRef`), array-syntax,
nullable `FC_UP` / `FC_FP` (with per-direction aliasing and `Oi_FULL_PTR_USED`),
and indirect `FC_RP(FC_POINTER_DEREF)` -> `FC_UP` / `FC_FP` parameters (with
`pfnAllocate` / `pfnFree` and `FC_DONT_FREE`), using constant (24-bit) or
top-level scalar/dereferenced correlation descriptors (4-byte and 6-byte
extended). Element storage aligns after the conformance/variance header by
buffer offset (including zero-length arrays); servers receive isolated
zero-initialized copies before advancing the stub phase to `STUB_CALL_SERVER`;
synchronous clients validate descriptors and lengths before publishing any
`[out]` parameter; asynchronous calls pack converted output sequence bytes into
the deferred reply so caller storage stays untouched until
`RpcAsyncCompleteCall`; and big-endian ASCII/IEEE payloads
(`DataRepresentation & 0xFFFF == 0x00`) are converted on a scratch copy before
unmarshalling (leaving caller input buffers untouched and returning `0x10`
local representation). Unsized direct `[out]` conformant strings, direct
`[out]`-only `FC_UP` / `FC_FP` pointers, non-zero string offsets, and
unsupported data representations (such as EBCDIC or non-IEEE floats) return
explicit RPC errors.

In `port-runner`, search-pass Win64 SEH dispatch passes a separate virtually
unwound `CONTEXT` via `DispatcherContext.ContextRecord` instead of aliasing
the resumable fault `CONTEXT`, `runner_c_specific_handler` validates every
`SCOPE_TABLE` row against its `RUNTIME_FUNCTION` before running any filter or
`__finally` routine, and shard-raised synchronous export exceptions write the
guest return address into `[RSP - 8]` (when writable and within stack bounds)
so handlers observe `ExceptionAddress == ContextRecord.Rip == entry` while
continuing unchanged returns cleanly to the caller.

Run the `ndr_sequences`, `ndr_sequences_ext`, `seh_frame_unwind`, and
`rpc_exceptions` OS guests.

### Win64 instruction faults

The runner checks guest execute permission at the faulting RIP before reporting
an illegal instruction. A denied fetch raises an execute access violation with
parameters 8 and the inaccessible address. When a prefix ends an executable
page and decoding needs the next page, the exception stays at the first byte
and the access violation identifies the next page.

Run the `instruction_faults` and `instruction_fault_edges` OS guests to check
vectored handler resumption, including changes to RIP and RAX. The decoder
recognizes invalid LOCK and ModRM encodings and a subset of legacy opcodes
invalid in long mode. Unsupported extensions still report a decoder diagnostic.
This check applies to decode failures and explicit undefined instructions.
It does not check execute permission on every translated instruction.

### PE32+ delay imports

`ResolveDelayLoadedAPI` and `LdrResolveDelayLoadedAPI` resolve one x64 import
at a time. The resolver validates the relative descriptor and the selected
thunk against the image extent. It reads the name or ordinal at the same
offset in the name table and publishes the module handle and resolved address
through the guest memory layer. Both tables can contain unaligned slots.

On a lookup failure the DLL hook receives a 72-byte Win64 `DELAYLOAD_INFO`.
If no DLL hook was supplied, the system hook receives the DLL and the name
or ordinal. A hook can resolve another import before it returns. A replacement
is returned directly, leaving the failed entry available for a later retry.
Kernel32 and KernelBase use the existing API-set mappings for the system hook.
The SHLWAPI export keeps its separate exception behavior.

Run the `delay_import` and `delay_import_edges` OS guests for name and ordinal
lookup, malformed images, one-time module lookup and nested callbacks. These checks cover
the explicit PE32+ helper calls. Bound-import optimization and bulk unloading
of delay imports are outside this work.

### Registration-free WinRT activation

An explicit `CreateActCtxA/W` file manifest can bind WinRT runtime classes to
guest DLLs. The ntdll activation stack owns the section 12 records and their
file strings. `FindActCtxSectionStringW` can retain a context while a caller
reads its records. COM looks up the current context on every request, including
after a DLL is loaded. A nested null frame hides the outer binding.

`RoGetActivationFactory` and `RoActivateInstance` resolve the declared file
relative to the manifest and call its `DllGetActivationFactory` with the guest
HSTRING. A guest server can call back into COM while the factory, interface
query and release run. The loader keeps a reference per resolved server path
until guest process teardown. STA and MTA declarations require a compatible
apartment. A mismatched apartment gets `RPC_E_WRONG_THREAD`. This path covers
explicit activation contexts and in-process servers. It does not supply
cross-apartment proxies or infer a DLL name for an unregistered class.

The `activation` OS guest checks factory identity, reference counts and an
unaligned context stack. `activation_context` checks the keyed data, nested
declarations, loader failures, apartment restrictions and instance creation.

### I/O completion ports and wait packets

Unnamed NT ports and Win32 completion ports share the same queue in the runner.
A post retains the status, completion key, context and 64-bit information until
a consumer removes it. Win32 byte counts expose the low 32 bits. Waiting on a
port observes readiness without removing a record. Dequeue releases the port
state before sleeping so another guest thread can post a completion.

The `Nt*` and `Zw*` wait completion packet calls support one-shot associations
with local events and semaphores. Tests cover signaling before and after
association, an event set followed by an immediate reset, disarming a pending
wait, unlinking a queued packet and reusing a reservation. Named NT ports use
the existing local queue. Other wait targets, named wait packets and general
IOCP scheduling by concurrency level are outside this subset.

Run the `completion` and `completion_packets` OS guests to exercise both APIs.

### File permissions on the virtual C drive

The file security APIs report an explicit full-access grant for the guest
owner. The macOS runner stores explicit allow entries for the guest user and
enabled groups in a private extended attribute on the file or directory.
Named and handle-based calls share the same data across processes. Reads
derive inherited entries from the directory chain, including for files that
predate a grant. Handle queries require `READ_CONTROL` and changes require
`WRITE_DAC`. A stale writer must read the current list again.

This supports additive grants on owned files and directories below the
virtual drive root on a filesystem with extended attributes. Null lists,
denials, removing grants, changing ownership and protected lists are outside
this subset. The guest metadata neither changes macOS permissions nor
implements Windows access checks for opening files. The `file_permissions`
guest checks a child's directory grant from the parent. `file_acl_rules`
checks inheritance, handle rights, rejected changes, rename and recreation.

### File-backed image views

For a PE32+ file, `CreateFileMappingW` with `SEC_IMAGE` validates the headers.
`MapViewOfFile` creates a private `MEM_IMAGE` view with headers, sections at their
virtual addresses, zero-filled tails and per-section Windows page protections.
The VM table owns the view until unmap or teardown. Both `ntdll` and `kernel32`
resolve `RtlPcToFileHeader` for these views, including ones outside the loader list.

These views do not join the loader list, bind imports, perform loader relocations,
initialize TLS or invoke an entry point. They use the existing guest code translator.
The `section_image` guest resumes a fault in the second view's text through a guest
handler. `section_views` covers isolated writes, rejected files, conflicting bases,
plain data views, handle lifetime and unmap.

### Win32 process inheritance and local RPC

macOS runner processes in one launch tree can exchange data over an inherited,
synchronous byte-mode named pipe. The child keeps the selected handle values,
the access masks on self-process handles and a waitable 32-bit parent exit code.
This covers a launcher handing a listening server to a worker. Connected, message-mode
and overlapped pipe transfer across processes remain unsupported.

Explicit local `ncalrpc` endpoints use private Unix sockets within that same launch
tree. A server worker checks the registered interface, operation, input size and
authorization callback before invoking the manager. Synchronous NDR32 calls and
listening inquiries are covered. The transport verifies the local peer's effective
user ID. It does not implement Windows SSPI negotiation or network RPC.

The NT port APIs also support process-local, waitable ALPC listeners. Two threads
in one runner can accept or refuse a connection, exchange synchronous requests
and replies, preserve message context and drain the disconnect notification.
The supported security mode supplies a query-only guest identity for an outstanding
connection with static, effective-only `SecurityIdentification` QoS. Other levels,
dynamic tracking, handle transfer and cross-process ALPC remain unsupported.

`NtAlpcQueryInformation` and `ZwAlpcQueryInformation` support the 16-byte
Win64 `AlpcBasicInformation` record (class 0) for local ALPC ports. The record
contains the endpoint flags, a process-local sequence number shared by duplicate
handles, and the server context from `NtAlpcAcceptConnectPort`. Listener and
client contexts are zero. A short buffer returns `STATUS_INFO_LENGTH_MISMATCH`
and reports 16 bytes when given a return length. Other classes return
`STATUS_NOT_SUPPORTED` on a valid ALPC endpoint.

The `export_aliases` guest checks the Shell32 compatibility names
`PathIsFileSpecA/W` against SHLWAPI and the User32 name
`ScheduleDispatchNotification` against ordinal 2582. Both User32 lookups
use the same Win32u handler.

Run the six synthetic guests with a freshly built runner. Use `--mode aot-only`
to exercise the prewarmed path.

```sh
python3 tools/blood_guest_corpus.py --runner out/port-runner --suite os --mode jit \
    -k '^(inherited_pipe|local_rpc|local_port|alpc_query|ipc_controls|export_aliases)$'
```

### Windows API bindings

The [Wine 12.0-rc2 audit](WINE_BINDINGS.md#local-wine-12-follow-up) covers 594 x64 DLL
specifications. Of the original 12,040 gaps, 10,372 named and 727 anonymous keys now
reach providers or forwards (including 39 Track-1 named entries replaced in `871084704`). This
includes all 263 priority ordinals. Another 826 names and 100 anonymous slots (**926** total,
matching the catalog above) raise the noncontinuable Wine stub exception. These
entries may affect feature detection and cannot be counted as working implementations.

The [exception review](WINE_BINDINGS.md#replacing-exception-paths) moved 3,589 of
4,554 keys to providers, and subsequently `871084704` replaced 39 Track-1 named entries (11
`bluetoothapis.dll`, 12 `slc.dll`, 16 `sppc.dll`), leaving 826 named and 100 anonymous slots =
**926** `EXCEPTION_WINE_STUB` entries across 86 DLLs. The [local follow-up](WINE_BINDINGS.md#follow-up-to-56df7b0b5)
includes delegated pointer input, shared composition resources, shell desktop
ownership, local MAPI delivery, DDE error monitoring and synchronous media processing.

The default scan leaves only the 15 opt-in `wine-extensions` names unresolved.
The feature build resolves all 71,805 public names. The new NTDLL routes cover guest
I/O, process, thread, stack and environment operations. WineD3D executes bounded
direct and indirect DXBC compute on the CPU. All 1,475 anonymous slots are occupied and no bound
ordinal conflicts were found. See archived `legacy-rust:crates/win32-rt/src/provider_limits.tsv`
and [behavioral follow-ups](stub-backlog.d/wine12.md) before interpreting coverage.

At `56df7b0b5` the ARM64 synthetic PE check covered 625 modules, 75,170 names and 5,475 fixed slots.
Its 2,137 data exports refer to 994 objects, including 15 fixed data slots. The
[placement code](../blood/packages/port-builtin-pe/placement.blood) uses a bounded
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

### Subsystems (historical overview; see Blood `0.0.26` workspace snapshot below)

The universal runner builds independently of the optional Alan Wake 2 target. The game and
hardware observations below describe earlier runs. The current local verification is recorded
under [Baseline test health](#3-baseline-test-health).

| Area | Status | What works today | Known gaps / caveats |
|---|---|---|---|
| **Universal runner (`port-loader` / `port-runner`)** | Working | Loads any PE32+ `.exe`/`.dll`, reads declarative `game.toml` manifests (`games/overwatch/game.toml`, `games/alan-wake-2/game.toml`), supports `--prewarm-aot`, `--ops-report`, `--list-exports`, and `--call-export`. Emulates `KUSER_SHARED_DATA` reads, handles isolated guest page-fault/C-SEH traps (guarded against non-guest threads with null TEB), emits canonical `ntdll.dll` syscall stubs, materializes builtin PEs in `C:\Windows\System32\`, and fails dynamic `LoadLibrary` cleanly with `ERROR_MOD_NOT_FOUND` on missing dependency DLLs. Live-verified on `zlib1.dll`, `CrashMailer_64.exe` (`rc=0`), real Windows x86-64 D3D11 and Vulkan `.exe` rendering/resize tests (`d3d11_e2e`, `vulkan_e2e`), and a shipping Steam **Overwatch 2** bundle (`out/apps/Overwatch.app`, 15/15 `bundle-verify` PASS) rendering **420+ real 1080p Metal 4 frames** through the Blizzard Entertainment intro splash all the way to the interactive **Overwatch 2 Login Screen** (`2.25.1.0`) with live 48 kHz CoreAudio, Geometry Shader emulation, `PORT_AOT=2` live AOT build/install (221k blocks, 0 faults), and live Schannel TLS 1.2 HTTPS (`telemetry-in.battle.net`, `overwatch.ingest.gdp.blizzard.com`). | Overwatch 2's `Overwatch_loader.dll` (Byfron anti-tamper watchdog thread) still raises its periodic `RaiseException(0xc00000e5, [0xe1d04f02, 0x602])` integrity termination at ~34s; online Battle.net login also requires an authenticated Steam/Battle.net session ticket. |
| **x86-64 → ARM64 execution (`x86-runtime`)** | Working | `iced-x86` interpreter + ARM64/NEON block JIT + relocatable `.aot` disk cache (safely skips runtime-modified / `VirtualProtect`-reprotected PE images during background builds and loads) + **parallel multi-threaded offline prewarming** (`--prewarm-aot`, `PORT_AOT_THREADS`, deterministic bit-for-bit output across 1–8 threads, 4.63x on 6,400-block benchmark; prewarms all 4 Overwatch PE modules — 339,480 blocks / 57.4 MiB — in 0.91s) + **RIP-relative switch/jump-table CFG discovery** + multi-module `PORT_AOT_VERIFY=1` shifted-base integration test + **hardware ARMv8 `FEAT_SHA1`/`FEAT_SHA256` JIT for all 7 Intel SHA-NI ops** (NIST FIPS 180-4 verified, CPUID leaf 7 bit 29 enabled) + `0x67` 32-bit addr-size override, `movnti`, `cwd`, ring-3 `sidt`/`sgdt`/`sldt`/`str`/`smsw`, AVX2 256-bit reg/mem shifts, expanded x87 FPU (`fdivr`/`ffreep`/`fistp`/`fstp`/`fld m80`), and MSVC FH4/SEH unwinding (`eh_rt`). `0` unimplemented opcodes in live 420-frame Overwatch 2 runs. | Selected x87 instructions run in the interpreter. Unsupported legacy and vector instructions can reach the unimplemented-instruction handler. Some games use anti-cheat/DRM or self-modifying JIT code that needs case-by-case handling. |
| **Win32 OS & middleware (`win32-rt`)** | Working | See the [export counts](#catalog-totals). Zero `objc2-metal` and zero `aw2-data` in default builds. Dynamic `AppConfig`, `DllRegistry`, `ComRegistry`, `~/Translator` virtual `C:\` filesystem with NT device-path round-tripping (`NtQueryVirtualMemory(MemoryMappedFilenameInformation)`, `QueryDosDevice*`, `GetLogicalDriveStrings*`, `K32GetMappedFileName*`), Toolhelp32 (`Thread32First`/`Next`, `Module32First`/`Next`), `K32EnumProcessModules`, DbgHelp (`EnumerateLoadedModules64`/`W64`), real Mach `HOST_CPU_LOAD_INFO` `GetSystemTimes`, seeded `HKLM` Windows 10 22H2 OS/BIOS/CPU/MachineGuid registry keys, `GetThreadContext`/`SetThreadContext`, real CCD display configuration (`GetDisplayConfigBufferSizes`/`QueryDisplayConfig`/`DisplayConfigGetDeviceInfo`), real POSIX-backed Winsock2 (`ws2_32`, including `WSAEventSelect`/`WSAEnumNetworkEvents`, `WSADuplicateSocket*` + `WSASocket*` dup-token roundtrip, and `WSAIoctl(SIO_IDEAL_SEND_BACKLOG_QUERY)`), real hardware-accelerated CNG AES (ECB/CBC/CFB/CTR/GCM via CommonCrypto) + `BCryptDeriveKeyPBKDF2` (`bcrypt.dll`), real client-side **Schannel TLS 1.2 / 1.3** (`secur32.dll` / `sspicli.dll` / `security.dll` backed by statically linked `rustls` + embedded `webpki-roots`, live-verified against `telemetry-in.battle.net`), CryptoAPI peer certificate chains / memory stores / chain engines / SSL policy verification / `CryptEncodeObjectEx(X509_PUBLIC_KEY_INFO)` / `CryptQueryObject` + `CryptMsgGetParam` + `CertFindCertificateInStore` (`crypt32.dll`), cryptographic PE Authenticode verification (`WinVerifyTrust` / `bcrypt`), cooperative Win32 fibers, async IOCP `ReadFile`/`WriteFile`, C-SEH + `Wow64PrepareForException` trap dispatch, serialized 16 KiB / 4 KiB deferred `VirtualProtect` + cross-core unlock race recovery, DirectInput 8 gamepads, and **dynamic native Apple Silicon Steamworks IPC** (`steam_api64.dll` dynamically `dlopen`s Valve's arm64 `steamclient.dylib` when macOS Steam is running for live `ISteamUser`/`ISteamApps`/`ISteamFriends`/`ISteamUtils` + Win64↔ARM64 `CSteamID` & callback/CallResult bridging, with no reported user or ownership offline). The Oodle and PhysX binaries are supplied by the game. The zstd builtin uses a native decoder. See the stub inventory for the remaining conditional and failing APIs. | New games will inevitably import Win32/COM/CRT APIs we haven't hit yet; check with `tools/opsdb.sh win32-audit`. |
| **PlayStation PC SDK on macOS** | Signed-out play | The [Spider-Man 2 profile](../games/spider-man-2/README.md) loads the verified 3.50.00.11 SDK and controller DLLs from the local install. Tested an existing save in gameplay with keyboard and simulated XInput. | PSN sign-in, overlay, trophies and event submission are unavailable. Physical DualSense features remain unverified. |
| **Direct3D 12 + MetalFX (`d3d12-metal`, `d3d12-replay`)** | Working | Pure Metal 4 backend: `ID3D12Device`..`Device10`, `GraphicsCommandList`..`List7`, DXR 1.1 (BLAS/TLAS build/refit/compact, inline `RayQuery`, `StateObject`/`DispatchRays`), Mesh Shaders, **Metal 4 Geometry Shader emulation** (`MTL4MeshRenderPipelineDescriptor` object+mesh+fragment pipeline + `draw_geometry_emulated`), GPU ICB `ExecuteIndirect`, UAV clear/counter tracking, `generate_mips` / `write_buffer_u32` primitives, compute-swizzled `RGBA8 → BGRA8` swapchain presentation, safe swapchain teardown, binary trace & offline replay. Native **`MTL4FXSpatialScaler`** (live-verified inside Alan Wake 2: `1440x810→1920x1080` & `960x540→1280x720`, HDR `RG11B10Float`, 3.83×–4.65× sharper center-3D than bilinear, `10.67–11.31 ms/f` / `88.4–93.7 FPS`) AND **`MTL4FXTemporalScaler`** (multi-frame jitter + depth + motion vectors + reactive mask + exposure + DRS, `PORT_METALFX=0` fallback), verified with `MTL_DEBUG_LAYER=1` (0 validation errors). | Barrier/clear heuristics remain conservative by default so they stay sound across engines. |
| **Direct3D 11 (`win32-rt/src/d3d11`)** | Working | Real D3D11.0 / 11.1 COM runtime (`ID3D11Device1`, `ID3D11DeviceContext1`, immediate + deferred contexts, `IDXGIDevice3`, `IDXGISurface2` including `Map`/`Unmap`, `IDXGIResource1` + `OpenSharedResource*` with cross-device coherence, `IDXGISwapChain4`, standalone `CreateDXGIFactory*` D3D11 swapchain routing, buffers/textures/views, `Map`/`Unmap`/`UpdateSubresource`/`CopyResource`, `GenerateMips`, **real `ID3D11GeometryShader` on Metal 4**, **pooled 4096-slot `MTL4CounterHeap` timestamp queries**, `DrawInstancedIndirect`, `DrawIndexedInstancedIndirect`, `DispatchIndirect`, `CopyStructureCount` with GPU UAV counters), backed by `d3d12-metal` + `dxil-metal`. Live-verified rendering **Overwatch 2** at 1080p through splash to the Login screen (172+ compiled Metal 4 PSOs, 0 shader errors, 0 `MTLCounterHeap` errors), plus unit/GPU coverage and two live Windows x86-64 PE `.exe` E2E tests (`d3d11_e2e`: headless + live `NSWindow`, SM 5.0 VS/PS + depth + compute + `ResizeBuffers` + staging readback) passing under `MTL_DEBUG_LAYER=1` (0 validation errors). Opt out with `PORT_D3D11=0`. | Hull/domain tessellation and stream-out geometry shaders return `E_NOTIMPL` honestly. |
| **Vulkan (`vulkan-metal`, `win32-rt/src/misc/vulkan_1.rs`)** | Working | Defaults to the native Vulkan-on-Metal 4 runtime in `crates/vulkan-metal/` (zero MoltenVK; backed by `metal-core` and `dxil-metal`) on macOS/iOS when `PORT_VULKAN_BACKEND` is `auto` (default) or `native` and no explicit Vulkan/MoltenVK dylib or MoltenVK bundle is active. Optional `PORT_VULKAN_BACKEND=moltenvk` or explicit `PORT_VULKAN_DYLIB` / `MOLTENVK_DYLIB` / `PORT_MOLTENVK_DYLIB` selects the dynamic `libMoltenVK.dylib` / `libvulkan.1.dylib` bridge (checks bundled `Contents/Frameworks/`, Homebrew, and `$VULKAN_SDK`); `PORT_VULKAN_BACKEND=none` / `off` disables loading. Rewrites `VK_KHR_win32_surface` → `VK_EXT_metal_surface` (`CAMetalLayer`, including headless fallback and `_dispatch_main_q` resize sync) + `VK_KHR_portability_enumeration`, injects `VK_KHR_portability_subset` on `vkCreateDevice`, forwards Vulkan 1.0–1.3 core & KHR/EXT entry points (including dynamic rendering, synchronization2, timeline semaphores, buffer device address, copy_commands2, maintenance4), adapts Win64→AAPCS64 by-value float args, and sanitizes `VkAllocationCallbacks` across dynamic procs. **Live-verified** on Apple M3 Ultra (`Vulkan 1.3.323`): unit/driver coverage and two real Windows x86-64 PE `.exe` E2E tests (`vulkan_e2e`: headless + live `NSWindow`, SPIR-V draw/present, `256x192`→`320x200` resize + `oldSwapchain` recreation, exact pixel readback). Returns honest `VK_ERROR_INCOMPATIBLE_DRIVER` when no Vulkan backend or driver is available. | Needs stress testing on a large shipping Windows Vulkan game title. |
| **Shaders (`dxil-metal`, `d3d12-metal`)** | Complete links for the pinned Direct3D captures and valid scalar-layout Vulkan entries on M3 Ultra | The [shader kit](SHADER_KIT.md) linked all 7,750 original Direct3D recipes, 7,763 with later recordings and 7,768 including [five more recovered by key](design/SHADER_KIT_COVERAGE.md#five-more-fragment-programs). All 587 valid Vulkan sample paths participated in Metal links. The [coverage report](design/SHADER_KIT_COVERAGE.md) separates five invalid originals from the 592 prepared inputs. The [portable builder](PORTABLE_SHADER_COMPILERS.md) records target libraries and recipes. Supported Windows Vulkan guests can use [packaged stores](VULKAN_PACKAGING.md). | The default is now `PORT_SHADER_COMPILER=native` on macOS and for iOS packaging. Only explicit `msc` and `prefer-native` comparisons use Apple MSC. Of 50 selected dispatches, 21 matched, 27 differed and two hit expected faults. Live bindings and advanced Vulkan host contracts require separate checks. Xcode builds libraries offline, MoltenVK handles Vulkan commands and each destination creates its own device pipelines. |
| **Windowing & input (`win32-rt/{user32,macos}`)** | Working | Cocoa main-thread architecture (`NSWindow` + `CAMetalLayer`), Win32 message queues, keyboard/mouse/raw input (`GCMouse` + `NSEvent` fallback), non-US macOS `'uchr'`/`UCKeyTranslate` `ToUnicode`, per-monitor mixed-DPI scaling (`GetDpiForMonitor`/`Window`, `WM_DPICHANGED`), `NSPasteboard` clipboard text transfer, relative cursor mode, `GameController` XInput + CoreHaptics rumble + DirectInput 8 gamepads, `IOHIDManager` DualSense/DS4 + SetupDi overlapped HID with `SPDRP_BASE_CONTAINERID` pairing. Headless mode via `PORT_HEADLESS=1` / `AW2_HEADLESS=1`. | Live interactive mixed-DPI drag testing across physical external displays stays worth validating as hardware setups vary. |
| **Audio (`win32-rt/src/audio`, `wwise-audio`)** | Working | Shared-mode WASAPI render + capture (`eCapture`/`eAll` + `IAudioCaptureClient`) on CoreAudio (48 kHz float32, device hotplug/invalidation, Mach RT scheduling, `mmdevapi` `ActivateAudioInterfaceAsync` + `IAudioSessionManager`/`IAudioSessionManager2`/`IAudioSessionControl2`/`ISimpleAudioVolume` + `avrt`, DualSense `PKEY_Device_ContainerId` pairing, deadlock-free parallel tests). `wwise-audio` is decoupled via `AudioDataSource` (`northlight` feature optional), implements Wwise 2022.1 `.bnk`/`.wem` parsing, Vorbis decoding, 3D spatialization, music engine, 21 source/effect DSP plugins, exact `CAkBus::IsMixingBus` pass-through bus folding (resolving bus `1134869537`), continuous fade-in→fade-out handoff, and a real partitioned overlap-add FFT convolver decoding Wwise `00 04 02 00` BFloat16 & `00 04 00 00` Float32 Convolution Reverb IRs (**88/88** lib + **4/4** integration tests). | Real-world virtual-voice threshold edge cases and live multi-game Wwise bank coverage remain ongoing validation targets. |
| **Factory CLI (`port-factory`)** | Working | `tools/opsdb.sh` (`port-factory`, `91` canonical commands) provides ops DB query/sync, Win32 DB audit, `doctor` (works cleanly with or without `crates/`), `compatibility.tsv`, PE scanner, `aot-prewarm`, anti-cheat/.NET/shader/app audits, VFS resolver, native ARM64 `DepotDownloader` management (`steam-setup`, `steam-scan`, `steam-download` with `--qr`/`--validate`, one-command `steam-port`), [native SwiftUI ASPF.app](OPS_DB.md#aspf-for-macos) via `launcher-app` and a development-only loopback UI via `launcher`, macOS 27+ `.app` bundler (`steam-convert`: release `port-runner` + curated `games/<id>/game.toml` + prewarmed `AotCache` + dependency-checked `Contents/Frameworks/` dylibs + portable Tier-1 `ShaderCache` excluding host `*.mtl4a`; keeps `Contents/Resources/` strictly read-only via `*_FALLBACK*` while routing mutable caches and saves to per-app containers), and `bundles` / `bundle-verify` / `bundle-export` with local signing and deployment checks. | `dxil-metald` and `port-game-launcher` are retired. `win32-sync`, `stub-sync`, `scaffold-op`, and `scaffold-dll` return honest errors when archived `crates/` is absent. `db/isa_coverage.tsv` exhaustive `iced_x86` regeneration is frozen from `legacy-rust`. |

### Blood `0.0.26` workspace (`blood/` — sole active runtime)

The Blood `0.0.26` workspace (`blood 0.0.26 (#26b18274, store vintage #33f2e756)`) is the **sole active
runtime** under [`blood/`](../blood/README.md)
([`blood/workspace.blood`](../blood/workspace.blood); `games/`, `tests/`, `tools/moltenvk/`,
`macos/ASPF`, and `ios/PortHost` remain outside Blood; `crates/` is archived on `legacy-rust`).

- **Blood `0.0.26` build & RSS baseline (Wave 31, `9f83b6527`, `blood 0.0.26 (#26b18274, store vintage #33f2e756)`):**
  `blood check --all-errors` **`13.47 GiB`** peak RSS (`57.13s`, `0` err, `0` warn; `-25.9%` vs.
  `18.19 GiB` on `0.0.25`), `port-factory` (`--release --opt s`) **`3.93 GiB`** (`16.15s`,
  `13.02 MiB`; `-28.8%` vs. `5.52 GiB`), `d3d12-replay` (`--release --opt s`) **`3.22 GiB`**
  (`10.48s`, `6.13 MiB`; `-36.4%` vs. `5.06 GiB`), `port-runner` (`--release --shard-jobs 6`,
  `19/19` shards) **`46.76 GiB`** (`219.79s`, `134.09 MiB`, `scan-table.v22.release` `106.20 MiB`
  / `21.80 MiB` headroom under `128 MiB`; `-8.4%` RSS / `-8.1%` size vs. `51.06 GiB` /
  `145.97 MiB`), and `libport_ios_host_ios.a` (`--target ios-arm64 --opt s`) **`46.80 GiB`**
  (`120.22s`, `116.72 MiB`; `-21.3%` RSS / `-14.0%` size vs. `59.43 GiB` / `135.76 MiB`).
  Workspace-wide `blood test --list` is now plan-only in `0.0.26` and finishes cleanly in
  **`1.64s`** (`4,300` tests, `537 MiB` RSS; `318` packages / `4,401` tests at Wave 36
  `aa3119c38`; no longer hangs).
- **Waves 32–34 updates (`325ca2457..c62946d9c`, `10` commits, Blood `0.0.26`; see
  [ToDos](TODOS.md) for the per-commit breakdown):** Hosted `xcode-27` CI (`e77b1864b`, Xcode
  `27.3+` for Metal 4.1 SDK; skips `gen_blood_ordinals.py --check` when optional
  `third_party/wine-12` is absent) passed both jobs (run `52451997466`); `146 GiB` was reclaimed
  from legacy Cargo `target/` (`re/ghidra/` preserved). Concurrent-lookup audits converted `115`
  slot sites (`325ca2457` `SLOT_NT` `41`/`16` kept + `3` companion races, `nt_io_cancel` `100/100`;
  `1bbf145e2` `SLOT_K32` `7`/`3` kept; `df4dc57d8` `SLOT_REG`/`SLOT_CRT`/`SLOT_UGA` `67`
  [`3`/`1`/`63`], `1` unsafe-to-wait site `runtime.blood:5952` `RunnerExternalHandleHook.try_close`
  kept inline). `b9acc9283` updated `4` `d3d12-extras` tests for `MTL_SHADER_VALIDATION=1`
  (`37/37` on & off, guards kept) and dropped `6` dead `priv` items in `gs_tess_fetch.blood`;
  `406b92fbb` retired obsolete `create_raytracing_pipeline()` (`0` hits repo-wide). `32230def2`
  leased `CPrivateProfileCache_Save` (`0xffff400075000040`, `win32-winstorage-d`), giving
  `zero_profile498` `busy=0` (`57 ms` direct, `rt_jit=0`); full `49922d9d3` guest corpus (`--mode
  aot-only`) passed **`1,748/1,748`** (`57/57` core, `40/40` GPU `MTL_DEBUG_LAYER=1`, `1,651/1,651`
  Wine, `rt_jit=0`, `0` `MTLDebug`; `52/57` `aot-strict` core; `27` `BUSY` lines remain across `24`
  other passing Wine tests). `c1913e970` + `49922d9d3` wired `PORT_VSYNC`
  (`PORT_VSYNC > AW2_VSYNC > game.toml > true`), added `[dlss45]` lifecycle logs, and split
  `PsoBuildStats.{lib_wait_ns,lib_compile_ns}` (`lib_w=`/`lib_c=`): on AW2 (`49922d9d3`), cold
  `1stPres=13,212 ms`, `pso=1,158/0`, `lib=1,173,076 ms` (`lib_w=327,007` [`27.9%`], `lib_c=788,785`
  [`67.2%`]) dropped on warm to `1stPres=5,940 ms`, `arc=1,126/1,158` (`97.24%`), `lib=138 ms`
  (`lib_w=0`, `lib_c=119`), confirming Wave 28's `366.5s`/`833.9s` (`1,200.4s` sum) was cold
  `MTLCompilerService` XPC compile + `CompileLimiter` wait, not a Blood regression. `c62946d9c`
  (Wave 34c) populated DXGI formats + DRS/format-keyed lifecycle + spatial fallback + honest
  `E_INVALIDARG -> SL_RESULT_ERROR_INVALID_PARAMETER` in `streamline.blood` (`SL_FEATURE_DLSS` /
  `SL_FEATURE_DLSS_RR`) and added exit-time `[dlss45] summary evals=$n`: live Spider-Man 2
  (`MTL_DEBUG_LAYER=1`) persisted `UPSCALE METHOD -> DLSS` after `ACCEPT` (`0x` `Failed to evaluate
  DLSS`, down from `203x`), `ConvertScreenToRenderRes: 1114x626 (min 640x360, max 1920x1080)`,
  `[dlss45] summary evals=3361`, `0/9` black tiles, `0` `MTLDebug`/`AGX`/`BUSY`/`FSR, code = 3`/
  `0x80070057`. At `1bbf145e2`, iOS Step 5 re-checked `libport_ios_host_ios.a` `116.74 MiB`
  (`46.96 GiB` RSS), `HelloProbe.app` `101M`, `0` `allow-jit`, `ios-verify` `9/9`,
  `codesign --verify` PASS, and `port-factory ios-install` PASS (`9.04s`) on a paired physical
  iPhone (`iOS 27.4`), with launch blocked by `FBSOpenApplicationErrorDomain error 7 (Locked)`.
- **Wave 35 updates (`4070beb64..c88eed003`, `12` commits, Blood `0.0.26`; see [ToDos](TODOS.md) for
  the per-commit breakdown):** Hosted `xcode-27` CI run `52473430775` on `4070beb64` passed.
  `d1a91adad` deferred NGX SR/RR (`nvidia.blood`) and XeSS (`xess.blood`) scaler creation to first
  eval/exec with 4-format `resource_dxgi_format`, DRS/format-keyed lifecycle, spatial fallback, and
  honest `E_INVALIDARG` (`win32-gpu-vendor` `33/33`). `2abe27b80` + `092efebe2` implemented
  CPU-expanded `ExecuteIndirect(DispatchRays)` (104-byte descriptors; `DEFAULT` arg/count buffers
  return `E_NOTIMPL` / `BRIDGE_DISPATCH_RAYS_INDIRECT`; `d3d12-extras` `39/39` with
  `MTL_DEBUG_LAYER=1` and `MTL_SHADER_VALIDATION=1`, `win32-d3d12-com` `36/36`). `b3b477165` +
  `092efebe2` enforced valid Metal 4 render-encoder intra-pass barrier stages (`0x19`
  `Vertex|Object|Mesh`, splitting passes with `STORE`/`LOAD` + `barrierAfterQueueStages` on
  `STAGE_FRAGMENT`/`STAGE_TILE` writes; `d3d12-cmdlist` `40/40`, `vulkan-pipeline` `10/10`,
  `vulkan-ext` `13/13`). `06b20da16` wired `PORT_SHADER_PSO_OPT_V2`
  (`PORT_SHADER_PSO_OPT_V2 > AW2_SHADER_PSO_OPT_V2 > game.toml > false` -> `opt_noop_disable`),
  fixed `live-ctl moveto`, and added `ensure_darwin_clang_lto` in `scripts/build_port_runner.sh`.
  `53101f2d7` + `54b60f8ff` wired offline `d3d12-replay` DXR (ops `115`/`116` emitted by
  `win32-d3d12-com/state_object.blood`, BLAS/TLAS incl. `pf_replay_reloc_instances`, `CopyAS`,
  `EmitPostbuildInfo`, `CreateSRV(RT_AS)`, direct/indirect `DispatchRays`; `trace-format` `18/18`,
  `win32-d3d12-com` `37/37`, `d3d12-replay` `28/28`). `9eef7f80e`..`389ea1bd2` leased all `25`
  distinct Wine `BUSY` VAs (`27` lines across `24` tests, `18` leaves, `9` shards;
  `lease_service: true` now `95/146`, adding `win32-imm32-ext`, `win32-mfplat-core`,
  `win32-t3-os-admin-1`; `215/215` leaf/shard tests). `c88eed003` propagated caller
  `(teb_va, stack_limit, stack_base, active_rsp)` per `ExtCallReq` in `port-runner/ext_cold.blood`
  with unconditional `defer` restore (fixing `wine:zero_nsc234`), leased the
  `win32-t3-mf-codecs-3` EVR presenter/mixer (eliminating the final `3` secondary `BUSY` lines in
  `zero_mf182`), and switched `now_ms()` to `CLOCK_MONOTONIC` ns + a `clang`-only `mktemp -d` shim
  in `scripts/build_port_runner.sh`. At `389ea1bd2`: live SM2 (`PORT_DLSS=1 PORT_DLSS45=1`,
  `PORT_SHADER_PSO_OPT_V2=true`, `MTL_DEBUG_LAYER=1`) passed `live-ctl moveto` hover on both
  startup screens (`SELECT PROFILE`, `CONTINUE GAME`) & pause menu, persisted `DLSS`
  `APPLY->ACCEPT` in-session (`0x` `Failed to evaluate DLSS`, `0/9` black tiles across both runs,
  `18/18` gameplay frames, `[dlss45] summary evals=9369` cold / `3197` warm), and passed `QUIT TO
  MAIN MENU` on **both** `FSR` and `DLSS` (`0` `SIGABRT`, `0` `MTL4DebugCommandEncoder` assertion,
  `rc=0`); `port-runner` release tests `35/35` distinct PASS; `d3d12-replay` `6,789,449` B
  (`3.28 GiB` RSS, `10/10` Apple-only, `5` deferred flags exit `2`). At `c88eed003` (verified on
  source commit `90149205b`): `blood check --all-errors` `0/0`, `gen_*.py --check` `5/5`,
  `audit_repo_hygiene.sh --doctor` `10/10` (`11 ok`), `port-runner` `141,283,224` B (`0` warnings,
  `scan-table.v22.release` `111,802,676` B / `21.38 MiB` headroom under `128 MiB`, real elapsed
  timers printed), `w35c_ext_cold` `1/1`, `shared_handle_contention` `9/9`, `zero_nsc234` `5/5`
  (`busy=0`), `zero_mf182` `1/1` (`busy=0`), and **full guest corpus `1,748/1,748` PASS** (`57/57`
  core, `40/40` GPU `MTL_DEBUG_LAYER=1` `0` `MTLDebug`, **`1,651/1,651` Wine with `0` `BUSY` lines
  / `0` tests** via per-PID stderr tee, down from `27`; `rt_jit=0`; `52/57` `aot-strict` core).
- **Wave 36 updates (`2fc529e5f..aa3119c38`, `8` commits, Blood `0.0.26`; see [ToDos](TODOS.md) for
  the per-commit breakdown):** Hosted `xcode-27` CI run `52570988693` on `2fc529e5f` passed.
  `feb3a9d34` implemented GPU-indirect `ExecuteIndirect(DispatchRays)` from `DEFAULT`-heap
  arg/count buffers via `pf_rt_prepare_indirect` + `dispatch_threads_indirect` (keeping the
  CPU-expanded path for CPU-accessible buffers; bounded `max_command_count <= 4096`,
  `va_ranges <= 65_536`, non-DXIL-linked state object -> `E_NOTIMPL`,
  `RT_FAULT_INDIRECT_SBT_OVERFLOW` on pool overflow; `d3d12-extras` `41/41` under both
  `MTL_DEBUG_LAYER=1` and `MTL_SHADER_VALIDATION=1`, `d3d12-resources` `24/24`, `d3d12-cmdlist`
  `40/40`). `01e19b4f6` added `d3d12-replay` `EXISTING_COLLECTION` `pExports` filter/rename and
  SBT local-root `.Descriptor`/`.DescriptorTable` relocation via `pf_replay_reloc_sbt` (`31/31`).
  `dd262af9a` and `a4fa67ef1` added the isolated `blood/packages/opendlss-nr-metal/` package
  (`caps: []`, MIT-attributed `maanHimself/OpenDLSS-NR`, `50/50` production PSOs across all `5`
  tiers `ops`/`exact`/`int8`/`fast`/`mxint8` compiled & passed live on Metal 4, `20/20`, `36/36`
  bit-exact 31-block `verify_fixture`; live `PORT_NR=1` post-upscale hook in
  `d3d12-extras`/`port-runner` intentionally not wired since no shipping game distributes
  OpenDLSS-NR weights, avoiding bloat on `port-runner`/`port-ios-host`). `1e2efaad2` persisted
  non-volatile `HKCU` keys to `<drive_c>/user.reg` (atomic, no-follow, flushed on
  `RegFlushKey`/`NtFlushKey` and clean exit), fixed `live-ctl click`, and dropped dead
  `PORT_NATIVE_ADMISSION` from `games/spider-man-2/game.toml` (marked `[legacy no-op]` in
  `knobs_data.blood`; `port-manifest` `46/46`, `win32-registry` `13/13`, `port-loader-diag`
  `20/20`; `KNOB_COUNT` stays `525`, `5 from game.toml` on SM2). `982791ccd` implemented
  `--dispatch` and `--measure-dispatch` CLI modes in `d3d12-replay` (`36/36`). `5b875cc36` wired
  `DEFAULT`-heap indirect `DispatchRays` replay (`pf_replay_reloc_indirect_rays`) and live
  `EXISTING_COLLECTION` `pExports` filter/rename (`d3d12-extras` `42/42`, `win32-d3d12-com`
  `38/38`, `d3d12-replay` `32/32`). `aa3119c38` wired `--nr-bench`, `--nr-parity`, and
  `--nr-compare` in `d3d12-replay` (`44/44`, retiring all `5/5` deferred flags and removing dead
  `EXIT_DEFERRED`). **Verification (`aa3119c38`):** `318` packages, `4,401` workspace tests,
  `blood check --all-errors` `0/0`, `gen_*.py --check` `5/5`, `audit_repo_hygiene.sh --doctor`
  `10/10` (`11 ok`), `d3d12-replay` `7.50 MiB` (`3.27 GiB` RSS, `10/10` Apple-only, `0` deferred
  flags), `port-runner` `141,415,592` B (`134.86 MiB`, `47.30 GiB` RSS, `0` compiler warnings,
  `scan-table.v22.release` `111,785,296` B / `21.39 MiB` headroom under `128 MiB`, real elapsed
  timers, `clang` shim cleaned up), `16/16` release tests PASS (`0` `MTLDebug`), and **`1,748/1,748`
  guest corpus PASS** (`57/57` core, `40/40` GPU `0` `MTLDebug`, **`1,651/1,651` Wine with `0`
  `BUSY` lines / `0` tests**, `rt_jit=0`, `52/57` `aot-strict` core, `0` stray `user.reg`).
  **SM2 live (`aa3119c38`, `MTL_DEBUG_LAYER=1`, `PORT_DLSS=1 PORT_DLSS45=1`):** `live-ctl click`
  toggled `FSR 3.1.4 -> DLSS` on the `DISPLAY` `<` arrow (zero keys; `APPLY CHANGES` modal still
  ignored `moveto`/`click`, `diff=0.00` across `3` attempts / `5` clicks, keyboard `left`+`space`
  used); `user.reg` (`5,777` B, `6` keys, `157` values) flushed `"UpscaleMethod"=dword:00000003 ->
  dword:00000002`, and Run 2 fresh restart booted **directly** into `DLAA` + `DLSS` (`1114x626`,
  before loading `prefs-autosave.save`), `0/9` black tiles, `0` `Failed to evaluate DLSS`/
  `MTLDebug`/`AGX`/`BUSY`/`FSR, code = 3`/`0x80070057`/`SIGABRT`, `[dlss45] summary evals=2278`.
  **`926` `EXCEPTION_WINE_STUB` triage (`#2274`):** exact `926` (`826` named + `100` anon) across
  `86` DLLs, `0` same-DLL duplicates, `0` hits across all `116` PEs / `21,572` imports of
  AW2/SM2/Overwatch, `0` functional calls in `tests/guest-corpus/`; `871` (`94.1%`) honestly remain
  stubs, `27` (`2.9%`) retail failure-only, `8` (`0.9%`) cross-DLL collisions, `20` (`2.2%`) narrow
  wrapper candidates kept demand-driven.
  *(The detailed Wave 29 snapshot below preserves the full `blood 0.0.25` verification campaign for
  historical reference.)*
- **Workspace (Wave 29, `blood 0.0.25`: full quiet-machine verification at `8bffc67af` [`#2137`, `29` commits ahead
  of Wave 28 closeout `a19b82050`; `2,793` files, `+89,143 / -48,353`] + polish commits `b6d2d3825`
  and `14c35655a` [`#2143`, `11` files `+195 / -161`; `31` commits ahead of `a19b82050`; `2,793`
  files, `+89,200 / -48,376` (`2,643` modified, `150` added) across `173` `blood/packages/*`
  packages plus `2` non-package files: `blood/data/win32_shards.json` and
  `tools/gen_win32_shards.py`; `0` files touched in `crates/`, `games/`, `third_party/`, or
  `blood/workspace.blood`]):**
  **`317` packages** (`313` libraries + `4` standalone executables; unchanged in Wave 29; `5,929`
  tracked files under `blood/packages/`: `5,834` `.blood` files / `3,913,129` LOC + `93` native
  `.c`/`.h`/`.m`/`.S` files / `80,762` LOC = **`3,993,891` LOC**, plus `blood/native/cryptokit/`
  `3` files / `2,101` LOC; `232` `win32-*` packages = `2` shared base + `65` direct non-base leaf +
  `146` sharded W2–W5 leaf via `19` Stage 3 `staticlib` domain shards `win32-shard-*`, plus
  `port-wave-abi`, `hlsl-dxbc`, `port-ios-host`, and `port-runner-cli`), **`619`** literal
  `BUILTIN_DLL_NAMES` (**`613`** canonical), `port-builtin-pe/ordinal_limits.blood` **`130`**
  entries, **`39`** inline ARM64 `APFT` fast thunks + pointer cookie, x86 auxiliary carry (`AF`,
  bit 4 at `OFF_AF = 0x29E`, `0x390` `Cpu` size unchanged; `242bae470`), `x86-jit-exec` 4 KiB
  `SubpageCodeFetch` fallback (`a0fc9aa48`/`3582b5acf`/`e445c1938`), `942/942`
  `db/isa_coverage.tsv` `Arm64` mnemonics (`907` inline, `35` trampoline; `port-factory doctor
  --repo .` **`11 ok, 0 failed/drifted, 0 skipped`** in `0.95s` at `8bffc67af`), `647` EVEX +
  `467/467` decoded VEX + `34` `fast_loops` kernels + 256-entry 16 KiB ARM64 scalar interpreter
  (`PORT_INTERP_HW_TSO`), and **`91`** ported `port-factory` commands (**`0`** partial-mode,
  **`0`** unimplemented; `58` ops families, `12` game profiles, **`525` knobs** [`+2`:
  `PORT_WINUSB`, `PORT_WLAN_ENUM`]). Each item below explicitly labels whether it was verified at
  `1a57147a2` (`#2047`, unchanged `crates/`/`games/` & earlier full suites), `8bffc67af` (`#2137`),
  or `14c35655a` (`#2143`).
- **Live Win32 `DllRegistry` coverage & catalog (`1a57147a2` `#2047`, `40 T3 overlap` vs.
  `db/win32_apis.tsv`):** **`61,784 / 61,784` (`100.00%`)** `real`+`partial` (`0` missing, `0`
  dangling: `58,138` `real` + `3,646` `partial`, incl. `23` strictly ordinal-only `-noname` rows),
  **`4,403 / 4,403` (`100.00%`)** named fixed ordinals (**`ord_distinct_va == 0u64`**), across
  **`625`** DLLs. `db/win32_apis.tsv` totals **`62,843`** rows (`58,138` `real`, `3,646` `partial`,
  `926` `stub`, `133` `failing`); `db/wine12_exports.tsv` holds **`4,558`** rows across `96`
  modules, verified in sync by `port-factory doctor` at `8bffc67af` and Rust `opsdb doctor` at
  `14c35655a`.
- **Stage 3 domain sharding, `WaveHost` v2 & 19-shard bridges (`8bffc67af` / `14c35655a`):**
  **`19`** domain-grouped `staticlib` shards (`blood/packages/win32-shard-*`, `146` W2–W5 leaves,
  `blood/data/win32_shards.json`, `tools/gen_win32_shards.py` max generated LOC **`1,270`**
  [`<= 1,500`, `win32-shard-netras`]), keeping `8` W2–W5 packages direct (`0x15`, `0x70`,
  `0x6B..0x6C`, `0x9E`, `0xA1..0xA3`). All **`19/19`** release `.a` archives stay **`< 16 MiB`**
  (**`4.55–8.90 MiB`**, **`134,118,288` B / `127.91 MiB`** total at `14c35655a`, `+547,120` B vs.
  `e445c1938` `133,571,168` B; `134,116,920` B at `8bffc67af`, updated in `14c35655a` only on
  `libwdata.a` `6,785,152` B and `libwnetras.a` `8,759,312` B; min `libwkernel.a` `4,766,256` B,
  max `libwshell.a` `9,334,160` B). In clean `BLOOD_DB` (**`4.5G`** after the `19/19` release build
  at both `8bffc67af` and `14c35655a`; `466` `k2-objects/` files all `< 128 MiB`), max
  `k2-objects/` file is **`109.97 MiB`** (`115,316,893` B, **`18.03 MiB` headroom**,
  `scan-table.v20.release`) at `14c35655a` (`110.06 MiB` / `115,406,006` B at `8bffc67af`), while
  `4` non-`k2-objects` store blobs still exceed `128 MiB` (measured at `8bffc67af`: max
  **`2.56 GiB`** `k2-cache/build/memo.pack`, `0.31 GiB` `k2-cache/selected/memo.pack`, `0.24 GiB`
  `k2/objects`, `0.21 GiB` `k2-cache/build/cursor/objects`). `WaveHost` ABI v2 (`port-wave-abi`)
  implements **`184 / 184`** frozen live ops (`WAVE_OP_COUNT == 184`, incl. `0x1704`
  `WAVE_OP_SHARD_PEER_CALL`) plus `12` additive extensions. Calibrated shard bridging
  (`s25_calibrate.py`, `0/0/0/0` calibration diffs; verified at `8bffc67af` and `14c35655a`) reached
  **`10,957 / 10,991` (`99.69%`)** (`U->B=3, B->U=0` vs. `a19b82050` `10,954 / 10,991` — completing
  **`15/15` deferred shard bridges**, **`0` deferred**, **`34` verified non-gap artifacts** ->
  **`10,991 / 10,991` real methods**, **`10/19`** shards strict **`100.0%`**: `gdi-d2d`, `gfx`,
  `net`, `ole`, `mf`, `diag`, `shell`, `codecs`, `sysadmin`, `user32`):
  `WaveUser32BHost.initiate_system_shutdown` (`0x0C0C:34`, macOS `NSAlert` `Cancel`-default ->
  `com.apple.loginwindow` `kAEShowRestartDialog`/`kAEShowShutdownDialog`, never silent reboot; iOS
  informative `UIAlertController`; headless fail-closed), `WaveNetRas3Host.wlan_enum_interfaces`
  (`0x1109:43`, macOS `SIOCGIFMEDIA` `IFM_IEEE80211` privacy-safe enum with `PORT_WLAN_ENUM=0`
  kill-switch, iOS honest empty list, zero SSID/BSSID/MAC, `9`-sibling `wlanapi.blood`
  `ERROR_NOT_SUPPORTED` consistency fix), and `WaveDevStor2Host.winusb_open_device`
  (`0x1503:40..=43,49`, opt-in `PORT_WINUSB=1` `winusb_iokit.{h,c}` non-seizing Tier-1 descriptor
  snapshot [`18/22` `WinUsb_*`], iOS fail-closed `ERROR_NOT_SUPPORTED`,
  `W29_PFX_USB = 0x0026_0004_0000_0000`). Lease/IO map: **`92 / 146`** `lease_service: true` across
  `18 / 19` shards (`wsysadmin` `0/5`), **`146 / 146` (`100.0%`)** `needs_guest_io: true` (up from
  `9/146` via `e6a3134ee`/`192e89893`/`a984c7ddd`/`8bffc67af`; shared `win32_rt_base.*_io` helpers,
  `64 MiB` `WaveGuestIo` chunking, `validate_spec` bool check, `win32-d3dx-d3dkmt-ext`
  `win32_rt_base` dep, `0` remaining non-`_io` cross-leaf shard calls, `0` non-`_io` caller-buffer
  string calls in sharded leaves [strictly `6` `.Unavailable` `direct_*` calls];
  `host_bridge*.blood` [`6,085` raw calls] and `59` non-sharded `win32-*` packages are orthogonal),
  and **`4`** `unleased_hook: true` (`win32-icu-core`, `win32-mapi32-core`, `win32-rpcrt4-b`,
  `win32-t3-middleware-2`). Static audits (`1a57147a2`): **`0`** unintended `WaveSharedHandleTable`
  `kind` collisions, **`0`** bit-63 tagged `kind` IDs, **`0`** raw hex `0x260E_` call sites, and
  direct-slot `0x1704` **`multi_sccs = 0`** (`2` pre-existing inter-procedural wrapper-hidden SCCs
  `0x1E -> 0x22 -> 0x1C -> 0x23 -> 0x1E` and `0x50 <-> 0x51` remain).
- **DLSS 4.5, CUDA/PTX, ML, crypto & shaders (`8bffc67af` / `14c35655a`):** Wave 29 upgraded
  **`cubin-metal`** to `TRANSLATOR_VERSION = "v22"` (`cbb7d5474`, `32` B `CudaSurfSlot` +
  `sured_faults`), lowering `sured.p.{min,max}.2d.b64.zero` via native Metal 4
  `texture2d<ulong, access::read_write>::atomic_{min,max}` (with `mem_texture` fence + `lower_bar`
  `mem_texture`, `R32G32_TYPELESS` UAV promotion to `RG32Uint` in `d3d12-resources`,
  `resolve_texture_view_info`, and fail-closed non-`RG32Uint` `sured_fault_mask()`), and marked
  `ptx_suld_bytes_2d` `noinline` (`b6d2d3825`, eliminating the AGX backend stall surfaced at
  `8bffc67af`). `cubin-audit` at **`14c35655a`** (`sass_only = 0`, `0` fail on all `13` distinct
  on-disk DLLs): `9` listed **`1,120 / 1,120`** (`--nax both` **`2,240 / 2,240`**, `zstd=24/48`,
  `nax=395`), all `13` distinct **`1,566 / 1,566`** (`--nax both` **`3,132 / 3,132`**, `nax=552`),
  and live `cubin-audit` OW `3.7.10.0/sl/nvngx_dlssg.dll` **`112 / 112`** (`33.95s`). Live
  `d3d12-replay --dlssg-audit` passed **`112 / 112`** on OW `3.7.10.0/sl/nvngx_dlssg.dll` (`0.41s`
  warm cache at `14c35655a`; `34.43s` cold on `b6d2d3825` `#2140`) and **`104 / 104`** on
  `310.9.16.0/nvngx_dlssg.dll` (`0.24s` warm; `35.64s` cold `#2140`). Wave 29 shaders (`W29-S1..S5`:
  `a49240b34` FXC `hs_5_0` decoder fixes, `527ef2bc2` legacy DXBC GS/HS/DS/VS emitters lifted to
  `dxil-stages/legacy_dxbc.blood`, `3bdb8ac2f` SM 6.6 `lib_6_6` unblocks [empty `llvm.global_ctors`,
  `hostlayout.*` extern cbuffer, `1<<25`/`1<<30`/`1<<31`, covering RS `0x400`/`0x800`, global
  `TypedBuffer`], `ded5f9b04` `allow_linked_or_library` routing in `shader-hub` + `port-factory
  precompile-shaders`, and `6a044898e` sound single-wave convergence [`dx.op.117`,
  `OptHints.broadcast_loads` + `simd_broadcast(..., 0u)`, barrier-bracketed TGSM broadcast]).
  Tracked DXIL (`1a57147a2`, locked by `native-dxil` `26/26` with `DXIL_REQUIRE_METAL=1` at
  `8bffc67af`): **`390 / 392`** `crates/dxil-metal/` and **`588 / 590`** repo-wide (`2` intentional
  negative controls: `split_sync.dxil`, `include_helpers.dxil`, both confirmed rejected at
  `8bffc67af`). Read-only PE32+ shader scans (`8bffc67af`, `--translate-only --max-results 5000`,
  `0` invalid/failed, `strict == compat`, `truncated=false`): SM2 **`3,241 / 3,242`** (`99.97%`,
  `100.0%` executable, `+75`: `1,732` `dxil-sm6`, `1,279` `dxbc-sm45`, `230` `spirv`; sole `1` =
  `C5c` empty metadata-only `lib_6_6` stub `"empty DXIL library (0 functions, no RDAT function
  table)"`; `dstoragecore.dll` **`30 / 30`** strict & compat live Metal 4.0 `.metallib`), OW
  **`736 / 892`** (`82.51%`, `+4`, `156` AMD AGS, `100.0%` non-AGS: `526` `dxil-sm6`, `203`
  `dxbc-sm45`, `7` `spirv`), and AW2 **`1,437 / 1,767`** (`81.32%`, `330` AMD AGS: `969` `dxil-sm6`,
  `243` `dxbc-sm45`, `225` `spirv`). *(Prior Wave 28 `dlss45-metal` / `port-metal4` v5 /
  `d3d12-replay` `--dlss45-*` and `--nr-*` exit-`2` invariants remain unchanged.)*
- **Tests, builds & gates (`14c35655a` polish re-verification `#2143` vs. `8bffc67af` Wave 29 full
  quiet-machine run `#2137` vs. `1a57147a2` prior unchanged-`crates/`/`games/` baseline `#2047`;
  Apple Silicon `arm64`, macOS `27.3`, Xcode `27.3`, sequential on separate profile-isolated
  `BLOOD_DB`s):**
  - **Checks & hygiene:** `blood check --all-errors` exit `0` (`51.81s`, `19.42 GiB` RSS at
    `8bffc67af`; **`53.10s`, `18.58 GiB` RSS at `14c35655a`**); `blood lint` `0` err / `3` warn
    (`runner_hooks_winusb.blood:{146,193,228}` `unwired_export`, fixed in `14c35655a`) / `239`
    advice (`2,767` non-generated `.blood` files at `8bffc67af`) and **`0` err / `0` warn / `0`
    advice** (`11/11` polish diff files at `14c35655a`, `67.94s`); `tools/gen_*.py --check`
    **`5/5`** OK at both (`codegen_digest` `lo=0x3857688b9ac934ac, hi=0x73cbf0d96d8fd912,
    files=71`); `port-factory doctor --repo .` **`11/11`** (`0.95s` at `8bffc67af`); **`0`**
    `.Process` in `port-runner` (`140` pkgs) & `port-ios-host` (`141` pkgs), **`0`** Metal/`objc2`
    in `win32-*/package.blood` & sources, **`0`** `std.crypto`/`pkg/tls`, **`0`** private Apple SPI
    / forbidden frameworks (`0` `dlopen`/`dlsym` added in Wave 29; `8bffc67af`); and
    `bash scripts/audit_repo_hygiene.sh --doctor` **`10/10` PASS** (`244.31s` at `8bffc67af`;
    **`243.82s` at `14c35655a`**, Rust `opsdb doctor` **`9/9` `[OK]`**; `3,184` `LGPL-2.1-or-later`
    files in `win32-*/` + `6` allowlisted `port-manifest` files).
  - **Rust checks (`1a57147a2` `#2047` — `crates/` & `games/` untouched in Wave 29
    `a19b82050..14c35655a`):** `port-factory ios_bundle::device` **`7/7`** (`0` warn),
    `port-manifest` **`35/35`** (`0` warn), `port-loader manifest` **`4/4`** (`0` warn),
    `tools/shader-promotion` **`131/131`** (`11.214s`), `aw2-game --no-default-features` **`rc=0`**
    (`0` warnings, `118.53s`), `aw2-loader --features aw2` **`rc=0`** (`0` errors, `921.42s`, `1`
    expected `wwise-audio` missing untracked Vorbis codebook warning), `tools/fndb.sh report` (CoW
    copy) `244,796` funcs (`235,473` draft, `9,322` verified).
  - **Release sizes (`macos-arm64`, 100% Apple-only `otool -L`, plus `ios-arm64` staticlib):**
    `port-runner` (`port_runner_cli.main`) **`137.62 MiB`** universal at **`14c35655a`** (`19/19`,
    **`144,302,683` B**, `165.06s` real / `83.02s` link, **`50.71 GiB`** max RSS; `+4` B vs.
    `8bffc67af` `144,302,679` B / `137.62 MiB`, `193.50s` / `90.78s`, `61.14 GiB` RSS; **`38/38`**
    Apple-only, `0` forbidden, `15/15` strong `_aspf_ck*`, `0` weak), **`75.11 MiB`** AW2 domain
    `2/19` at `1a57147a2` (`78,755,096` B, not rebuilt in Wave 29, **`38/38`** Apple-only);
    `libaspf_cryptokit.a` `209,184` B macOS / `209,792` B iOS; `port-factory` **`13.42 MiB`** at
    **`14c35655a`** (`14,066,695` B, `11.08s`, `5.47 GiB` RSS; `+4` B vs. `8bffc67af` `14,066,691`
    B; **`14/14`** Apple-only); `d3d12-replay` **`6.44 MiB`** at **`14c35655a`** (`6,754,955` B,
    `8.94s`, `5.09 GiB` RSS; `+7` B vs. `8bffc67af` `6,754,948` B; **`10/10`** Apple-only);
    `libport_ios_host_ios.a` **`135.70 MiB`** at `8bffc67af` (`142,290,904` B, `--opt s`,
    `118.88s`, **`60.40 GiB`** max RSS, `141`-pkg closure, `29` `T _port_ios_*`, `2`
    `T _port_static_aot_*`, `1` raw `U _aspf_ck_link_anchor` resolved by sibling
    `libaspf_cryptokit.a`).
  - **Sequential Blood unit tests:** at `1a57147a2` (`#2047`), **`1,105 / 1,105` PASS** (`1,102`
    distinct `(test, env)`, `1,079` distinct decls) across **`72/72`** calls (`616/616` on the
    `v25` `23`-suite subset). At `8bffc67af` (`#2137`), **`549 / 549` PASS** (`543` distinct decls)
    across **`36/36`** targeted calls, `0` fail/skip/refused/`MTLDebug`: `8/8` release `port-runner
    -k` (`26/26`: `subpage` `5/5`, `shared_handle_contention` `4/4`, `w27_show_window` `1/1`,
    `w28_` `7/7`, `wave_host_w29` `1/1` default + `1/1` `PORT_WLAN_ENUM=0 PORT_WINUSB=1`,
    `dlss_host` `4/4`, `dlss_cubin_bridge` `3/3`) and `28/28` dev (`523/523`, incl. `cubin-metal`
    `15/15`, `d3d12-resources` `22/22`, `d3d12-extras` `37/37` + `5/5` `cubin_rt` shader-val,
    `native-dxbc` `38/38`, `native-dxil` `26/26`, `dxil-parse` `29/29`, `dxil-bind` `16/16`,
    `dxil-opt` `32/32`, `dxil-emit` `18/18`, `dxil-stages` `12/12`, `d3d12-pipeline` `32/32`,
    `shader-hub` `17/17`, `port-factory` `69/69`, `win32-d3d11` `24/24`). At **`14c35655a`**
    (`#2143`), **`111 / 111` PASS** across **`10/10`** polish calls (`0` fail/skip/refused/
    `MTLDebug`): `5/5` release `port-runner -k` (`14/14`: `wave_host_w29` `1/1` + `1/1`, `subpage`
    `5/5`, `dlss_host` `4/4`, `dlss_cubin_bridge` `3/3`) and `5/5` dev (`97/97`: `cubin-metal`
    `15/15`, `d3d12-extras` `37/37`, `win32-winsqlite3-ext` `8/8`, `win32-mapi32-ext` `13/13`,
    `d3d12-replay` `24/24`).
  - **iOS (`8bffc67af` `#2137` — `port-ios-host` untouched in polish except `cubin-metal`/
    `port-runner`/`win32-winsqlite3-ext`/`win32-mapi32-ext` fixes):** signed `ios-bundle`
    (`--require-static-aot --release`, `hello.exe`) passed **`rc=0`** (`5.50s`), `HelloProbe.app`
    **`117M`** (`HelloProbe.app/HelloProbe` `122,480,080` B / `116.81 MiB`, **`44/44`** Apple-only,
    **`0`** forbidden, **`0` `allow-jit`**, **`0` `U _aspf_*`**, `2` pre-existing
    `U _dlopen`/`_dlsym` from `libport_ios_host_ios.a:prelink.o`, `0` added in Wave 29,
    `minos 26.0` / `sdk 27.3`), `ios-verify` **`9/9`**, `codesign --verify --deep --strict`
    **PASS**. Physical iPhone deploy was skipped at `8bffc67af` (device locked); at `1a57147a2`
    (`#2047`), `port-factory ios-install` succeeded (`rc=0`, `7.62s`), `xcrun devicectl` launch
    returned `rc=1` (`FBSOpenApplicationErrorDomain 7`, `Locked`), and `xcrun devicectl` uninstall
    succeeded (`rc=0`) on physical iPhone (`iOS 27.4`). Host has `1` `Apple Development` identity
    and `0` `Developer ID Application` identities.
- **Release guest corpora (`tools/blood_guest_corpus.py`, universal `19/19`, `--mode aot-only`):**
  - **Non-Wine core (`14c35655a` & `8bffc67af`):** **`57 / 57` (`100.0%`)** (`abi` `25/25`, `os`
    `24/24`, `e2e` `7/7`, `stubs` `1/1`, `7,655 ms` harness at `14c35655a` / `7,300 ms` at
    `8bffc67af`; direct `PASS wine_stub_exceptions 926` at `8bffc67af`). CoW prewarm:
    `1,779/1,779` PEs (`1,753` `.aot`s) in `29.45s` (`14c35655a`) / `16.52s` (`8bffc67af`).
  - **Non-Wine strict (`PORT_AOT_STRICT=fail` / `--mode aot-strict`, identical, `14c35655a` &
    `8bffc67af`):** **`52 / 57`** (`abi` `25/25`, `stubs` `1/1`, `os` `22/24`, `e2e` `4/7`; exact
    `5` exit-`87` parity).
  - **GPU (`40` cases, `MTL_DEBUG_LAYER=1`, `-j 1 --timeout 120`, `14c35655a` & `8bffc67af`):**
    **`40 / 40` (`100.0%`)** (`127,657 ms` harness / `127.92s` real, `0` `MTLDebug` at `14c35655a`;
    `111,498 ms` harness / `111.95s` real at `8bffc67af`).
  - **Wine (`1,651` cases, `-j 6 --timeout 20`, `1,651/1,651` cache hits):**
    - **`14c35655a` (`246,773 ms` harness / `247.08s` real):** **`1,651 / 1,651` raw PASS
      (`100.00%`)** (`+5 / -0` vs. `8bffc67af`, `+0 / -0` vs. `e445c1938`, `0` fail/skip/cerr/
      timeout). **`1,748 / 1,748`** exiting core+GPU+Wine AOT-only tests verified `rt_jit=0` (+
      `94/94` standalone). Standalone `93` audit: **`93/93` `rc=0`, `busy=0`, `unimpl=0`,
      `nz_rt_jit=0`** (`12.12s`). `zero_profile498`: PASS (`236.0 ms`) with `1` expected `BUSY
      re-entrant wwinstor` on `CPrivateProfileCache_Save` `0xffff400075000040` (`win32-winstorage-d`
      `#127`).
    - **`8bffc67af` (`237,418 ms` harness):** `1,646 / 1,651` raw (`99.70%`; `4` `win32-shard-data`
      slab-handle `GuestIo.probe` failures + `zero_mapi132` per-`u16` `20,148 ms` timeout, all `5`
      fixed in `14c35655a`); `zero_scn389` passed **`20/20` solo + `20/20` `-j 6`**, and
      `zero_sync538` passed **`10/10`** + **`50/50`** neighbors; `1,747/1,747` exiting `rt_jit=0`.
- **Other shipping titles (`19/19`, headless):**
  - **Marvel's Spider-Man 2 (`1a57147a2` gameplay + `8bffc67af` DLSS 4.5 diag):**
    - Gameplay confirmation (`1a57147a2` `#2047`, `.Async`, `MTL_DEBUG_LAYER=1`, CoW game + warm
      PSO cache + CoW saves; not re-run in Wave 29): `8/8` AOT (`5,595,787` blks prewarmed,
      `13.69s`), **`rc=0` (`live_ctl_quit`)**, `216.25s`, `1stPres=9,591 ms`, **`1,228` presents**,
      `exec_lists=16,298`, **`pso_ok=6,312 / pso_err=0`**, **`arc_hits=6,277 + mem=33`
      (`99.97%`)**, **`t1_comp=0`**, `[dstorage]` `req=123,018 ok=123,018 fail=0 gd=3,585
      tex=3,585`, **`MessageBoxW=2`**, **`0`** `MTLDebug` / `validate_inactive_dsv` / `BUSY` /
      stubs / unresolved; reaches **`CONTINUE GAME` -> live Brooklyn gameplay + active
      web-swinging** (matching `.Sync` `412.25s` / `2,313` presents and packaged zero-`allow-jit`
      static-AOT `SpiderMan2.app` `1.1G`, `11` `libaot_*.dylib`, `305.32s`, `2,091` presents,
      `runtime_jit_compiles=0`, `0` `allow-jit`, `MessageBoxW=2`). Honest defects: soft-edged dark
      rectangular foreground blocks in Brooklyn gameplay, `8× [NxUpscaler] Failed to evalulate FSR,
      code = 3` + `0x80070057` (`CmdList#9` at `spider-man2.exe+0x2ccf4e1`) on menu→gameplay
      transition, and `live-ctl` `moveto` hover quirk on `2` startup screens.
    - DLSS 4.5 diagnostic (`8bffc67af` `#2137`, `90s`, `-v`, `MTL_DEBUG_LAYER=1`, cold
      `PORT_SHADER_CACHE`, `PORT_DLSS=1 PORT_DLSS45=1`, CoW saves): prewarm `13.77s` (`8` mods,
      `5,595,787` blks); **`rc=124`** (`90.58s`, `12.04 GiB` RSS), cold-cache
      `first_present_ms=30,710`, **`63` presents** *(lower than `e445c1938`'s warm-cache `220`
      presents because the cache started empty)*, `pso_ok=633 / pso_err=0`, `MessageBoxW=2`,
      `<drive_c>/users/` empty, `0` `MTLDebug` / `validate_inactive_dsv` / crashes / `BUSY` /
      `[gpu-err]`. Streamline initialized with `SL DLSS` / `SL DLSS RR` / `DLSSG` (max `3` gen
      frames) / `Reflex` `Result::eOk`. **Caveat:** `nvngx_dlss*.dll` was not loaded yet because
      active settings remained `FSR` / `None` and `sl.interposer.dll` is `builtin=true` in
      `games/spider-man-2/game.toml`.
  - **Overwatch (`14c35655a` main + `8bffc67af` main/`-v`, `60s`, read-only, `--trace-exceptions`,
    `0` host Steam procs):** At **`14c35655a`** (`#2143`): **`rc=1` (`ExitProcess(1)`)**,
    **`32.56s`** real (`elapsed_ms=32,360`), **`6,221,821,442` steps**, `399,057` host calls,
    `19,126` JIT blks, `32` mods, **`45,319/45,319` exc** (`subpage_av=457`,
    `unwind_resumed=45,319`), **`0`** crashes / `SIGBUS` / `subpage_unhandled` / stubs / unresolved
    / `BUSY` / `UNIMPLEMENTED`. At `8bffc67af` (`#2137`): main `rc=1` (`33.90s`, `6,199,416,997`
    steps, `45,069/45,069` exc); verbose (`-v`) `rc=1` (`34.00s`, `5,362,457,349` steps,
    `35,313/35,313` exc, `subpage_av=457`) confirmed `WinVerifyTrust("steam_api64.dll") -> hr=0x0`
    (`cs_certs=3`, `last_trusted_root=1`), `SteamAPI_RestartAppIfNecessary(0x23f942)`,
    `SteamAPI_Init(0x23f942)`, honest Steam-not-running `MessageBoxW`, and `ExitProcess(1)`
    matching Rust parity.
- **Headless Alan Wake 2 canary (`PORT_HEADLESS=1 PORT_TRACE_GPU=1`, `1a57147a2` `#2047` — not
  re-run in Wave 29 at `8bffc67af` / `14c35655a`):** Rust reference rows are the pre-wave baseline
  (`865203d57`); Blood columns compare traced runs across `v26` (`896aef2b7`), `v27` (`55323d3fd`),
  and **`v28` (`1a57147a2`)**. FPS is `presents / (elapsed_ms / 1000)` with post-first-present FPS
  after the slash.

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
    `169 ms` (`aw2_warm45` `arc_hits=1,140/1,158`). *(Resolved in Wave 34 `49922d9d3`: confirmed
    cold `MTLCompilerService` XPC compile + `CompileLimiter` wait; see Waves 32–34 updates
    above.)*
  - **Zero-`allow-jit` `Static.app` (`721M`) & `StaticT1.app` (`723M`) (`1a57147a2`, `aot-only`,
    `18` `libaot_*.dylib` / `676,061,472` B, **`15`** attached = **`3,198,783`** blocks /
    `633,363,476` B, `bundle=PASS codesign=PASS`, `0` `allow-jit`, `rt_jit=0`, fresh empty probe
    bundle IDs):** `Static.app` `cold30` **`726`** (`18,446 ms` `1stPres`) / `warm30` **`1,948`**
    (`8,157 ms` `1stPres`); `StaticT1.app` (`125` `.metallib`s / `2,643,058` B with `pso/` stripped
    before `--precompiled-shaders`) `cold30` **`1,125`** (`11,771 ms` `1stPres`) / `warm30`
    **`1,939`** (`5,998 ms` `1stPres`, `64.10` / `79.95` post-1st FPS).
- **Honest known limitations (`8bffc67af` / `14c35655a`, updated for `blood 0.0.26` through `aa3119c38`):**
  1. **Upstream `blood 0.0.26` compiler & `ios-arm64` limits:** `0.0.26` (`anomalyco/blood`, source
     not in workspace) still lacks `Ffi.ios` (`scripts/build_ios_staticlibs.sh` remains required),
     rejects `--emit staticlib` on packages with active `-l`/`-framework` flags, and keeps the
     `BLOOD_DB` isolation precautions observed on `0.0.25` (multi-package `blood test` cohorts
     inflate `memo.a` — run one `packages/<name>` per invocation; stalls if `--release` and
     `--release --opt s --lto off` are mixed in one `BLOOD_DB`; refuses `blood test` on an empty
     DB or after `blood lint` / workspace-wide `blood check --all-errors`, so prime a separate test
     DB via single-package `blood check packages/<pkg>`). Also observed on `0.0.25` (workarounds
     retained): `prelink` crashes on `ios-arm64 --lto thin` (`AArch64ISD::PMULL` on
     `std.hash.crc32_from`), and `--emit staticlib` localizes
     `_port_static_aot_{register_desc,host_xfer}` (globalized via
     `llvm-objcopy --globalize-symbol` + `ranlib`). Workspace-wide `blood test --list` **no longer
     hangs** in `0.0.26` (plan-only; `4,401` tests at `aa3119c38`; finishes in `1.64s`, `537 MiB`
     RSS measured on `9f83b6527`). On
     `0.0.26` (`9f83b6527`), all `380` clean-build `k2-objects/` stay `< 128 MiB` (max
     **`106.20 MiB`** / `111,355,697` B, `21.80 MiB` headroom, `scan-table.v22.release`); on
     `0.0.25` (`8bffc67af`), `4` non-`k2-objects` store blobs remained `>= 128 MiB` (max
     **`2.56 GiB`** `k2-cache/build/memo.pack`, with `scan-table.v20.release` at `109.97 MiB` /
     `115,316,893` B at `14c35655a`).
  2. **Physical iOS launch, Overwatch Steam client & SM2 visual/DLSS:** signed `HelloProbe.app`
     (`8bffc67af`) carries `2` pre-existing `libport_ios_host_ios.a:prelink.o` `_dlopen`/`_dlsym`
     imports (`0` added in Wave 29); re-checked at `1bbf145e2` on Blood `0.0.26` (`HelloProbe.app`
     `101M`, `ios-verify` `9/9`, `codesign --verify` PASS, `port-factory ios-install` PASS `9.04s`
     on a paired physical iPhone [`iOS 27.4`]), with launch still blocked solely by the lock screen
     (`FBSOpenApplicationErrorDomain error 7 (Locked)`; at `389ea1bd2`, read-only `devicectl`
     showed `0` connected/unlocked physical iOS devices, so the iOS build and launch were skipped). Overwatch requires a live running Steam
     client for `SteamAPI_Init(2357570)` (honest `MessageBoxW` + `ExitProcess(1)` matches Rust
     parity). Spider-Man 2 reaches live Brooklyn gameplay + active web-swinging on both
     `port-runner` and packaged `SpiderMan2.app`; Wave 30 (`dd6b8eb62`, `fc7cf0c2a`) cleared the
     dark foreground blocks and `FSR code = 3` / `0x80070057`, and Wave 34c (`c62946d9c`) verified
     live Streamline UI `DLSS` -> `dlss45_metal` (`[dlss45] summary evals=3361`, `0/9` black tiles,
     `0x` `Failed to evaluate DLSS`). Wave 35 (`06b20da16`, `b3b477165`, `d1a91adad`) closed the
     `live-ctl moveto` hover quirk on both startup screens + pause menu, `PORT_SHADER_PSO_OPT_V2`
     `opt_noop_disable` wiring, the `QUIT TO MAIN MENU` `MTL4DebugCommandEncoder` `SIGABRT` (passes
     on both `FSR` and `DLSS` under `MTL_DEBUG_LAYER=1`, `rc=0`), and NGX/XeSS deferred scaler
     creation with DXGI formats. Wave 36 (`1e2efaad2`, verified on `aa3119c38`) persisted `HKCU`
     `user.reg` (`5,777` B, `6` keys, `157` values; Run 2 fresh restart now boots directly into
     `DLAA` + `DLSS` before loading `prefs-autosave.save`), removed dead `PORT_NATIVE_ADMISSION`
     from `games/spider-man-2/game.toml` (marked `[legacy no-op]` in `knobs_data.blood`; `5 from
     game.toml`), and confirmed `live-ctl click` on the `DISPLAY` `<` arrow (`FSR 3.1.4 -> DLSS`,
     zero keys). Remaining caveats: human audio auditioning, and the `APPLY CHANGES` modal still
     ignoring `live-ctl moveto`/`click` (`diff=0.00` across `3` attempts / `5` clicks; keyboard
     `left`+`space` works).
  3. **Win32 bridge caveats, stubs & minor follow-ups:** `926` `EXCEPTION_WINE_STUB` entries remain
     (`826` named + `100` anon across `86` DLLs, `0` same-DLL duplicates, `0` hits across `116`
     PEs / `21,572` imports of AW2/SM2/Overwatch, `0` functional calls in `tests/guest-corpus/`;
     `871` [`94.1%`] honestly stubs, `27` [`2.9%`] retail failure-only, `8` [`0.9%`] cross-DLL
     collisions, `20` [`2.2%`] narrow wrapper candidates kept demand-driven).
     All **`15/15`** deferred shard bridges are wired (`0` deferred; `34` verified non-gap
     artifacts), with honest behavioral boundaries: `token_default_privileges()` only seeds LUID
     `23` (not `19` `SeShutdownPrivilege`), so default-token
     `AdjustTokenPrivileges(SeShutdownPrivilege)` returns `ERROR_NOT_ALL_ASSIGNED` unless LUID `19`
     is already present; `WinUSB` Tier-1 (`PORT_WINUSB=1`) covers `18/22` exports (`4` transfer
     APIs `ReadPipe`/`WritePipe`/`ControlTransfer`/`GetOverlappedResult` remain
     `ERROR_NOT_SUPPORTED`); `WLAN` uses `SIOCGIFMEDIA` privacy-safe enum (also reports virtual
     `ap1`/`awdl0`/`llw0`/`nan0` `IFM_IEEE80211` interfaces alongside `en1`; iOS empty list; zero
     SSID/BSSID/MAC); and `host_bridge*.blood` (`6,085` raw calls) and `59` non-sharded `win32-*`
     packages are orthogonal to `needs_guest_io`. Wave 28's `zero_profile498` `BUSY` (`32230def2`),
     `AW2_GAME_DIR` wiring (`18a153dad`), and AW2 `lib=` compile-time diagnosis (`49922d9d3`,
     confirmed cold `MTLCompilerService` XPC compile + `CompileLimiter` wait) are now closed;
     remaining follow-ups are the `2` pre-existing inter-procedural wrapper-hidden `0x1704` SCCs
     (`0x1E -> 0x22 -> 0x1C -> 0x23 -> 0x1E` and `0x50 <-> 0x51`); all `27` Wine `BUSY` lines
     across `24` passing tests were closed in Wave 35 (`9eef7f80e`..`c88eed003`, `0` lines / `0`
     tests at `c88eed003`).
  4. **Shader, compute & signing limits:** `0` `Developer ID Application` signing identities (`1`
     `Apple Development`), `0` self-hosted GitHub Actions runners (`gpu-e2e.yml` / `release.yml`),
     no local shipping D3D11/Vulkan Windows `.exe`, and AW2 `Static.app` `required_shards.json`
     auto-selected `3` shards
     (`wnetras,wntdll,wsysadmin`) vs. the supplied `2/19` runner. Tracked DXIL leaves only **`2`**
     intentional `.dxil` negative controls (`split_sync.dxil`, `include_helpers.dxil`). Game scans
     leave **`486` AMD AGS `0x7fff0ade` shaders** (`330` AW2 + `156` OW) declined and **`1`** SM2
     unsupported entry (`C5c` empty metadata-only `lib_6_6` stub `"empty DXIL library (0 functions,
     no RDAT function table)"`). Live DXR 1.0/1.1
     `CreateStateObject`/`AddToStateObject`/`SetPipelineState1`/`DispatchRays` is wired via
     `d3d12-extras` -> `d3d12-cmdlist` -> `win32-d3d12-com` (gated behind `PORT_DXR=1` in
     `CheckFeatureSupport`; `shader-hub` precompile stays offline translation/compile only;
     `ExecuteIndirect(DispatchRays)` executes on GPU from `DEFAULT`-heap arg/count buffers via
     `pf_rt_prepare_indirect` + `dispatch_threads_indirect`, keeping the CPU-expanded path for
     CPU-accessible buffers, bounded to `max_command_count <= 4096` and `va_ranges <= 65_536`, with
     non-DXIL-linked state objects returning `E_NOTIMPL` and pool overflow latching
     `RT_FAULT_INDIRECT_SBT_OVERFLOW`; both live D3D12 and `d3d12-replay` honor
     `EXISTING_COLLECTION` non-empty `pExports` filter/rename; offline `d3d12-replay` DXR replays
     ops `115`/`116`, `DEFAULT`-heap indirect arg/count buffers, and SBT local-root
     `.Descriptor`/`.DescriptorTable` relocation via `pf_replay_reloc_sbt`, keeping legacy
     header-only ops `18`/`19` and `DEFAULT` arg + local-root `.Descriptor`/`.DescriptorTable`
     honestly `.Unsupported`, plus optional shader-ID remap for non-ASPF traces and cross-adapter
     undersized scratch substitution; `dxil-bind/ray.blood:231,234,237` still rejects
     shader-referenced local-root `TypedBuffer`/`AccelerationStructure`/textures/samplers). In
     `cubin-metal` (`v22`), all `3` legacy OW `sured` kernels are now closed (`1,120/1,120` &
     `1,566/1,566`), while raw SASS-only ELF remains declined (`0` on disk across all `13` distinct
     DLLs). OpenDLSS-NR is ported as isolated `opendlss-nr-metal` (linked only by `d3d12-replay`;
     optional live `PORT_NR=1` hook intentionally not wired), and all `5/5` specialist
     `d3d12-replay` flags (`--dispatch`, `--measure-dispatch`, `--nr-bench`, `--nr-parity`,
     `--nr-compare`) are live (`--root-msc`/`--linear-msc` and guarded `PFCDSP` replay remain
     honestly unsupported).
     `games/alan-wake-2/crates/aw2-game` is archived on `legacy-rust`.

See [`blood/README.md`](../blood/README.md) for the full 318-package index, Stage 3 domain-grouped
staticlib sharding and AoT pruning guide, `WaveHost` v2 overview, `BLOOD_DB` and build commands,
slot/VA-band/handle-tag invariants, and FFI rules.

---

## 2. Alan Wake 2 Target (`games/alan-wake-2/`)

Alan Wake 2 runs on the **universal Blood `port-runner`** via `games/alan-wake-2/game.toml` (see
the headless canary table above). The legacy bespoke `aw2-game` decompilation (`244,796` lifted
functions), `aw2-data` archive repacker, `aw2-loader` binary, and `fndb`/Ghidra tables are archived
on `legacy-rust` (`archive/legacy-rust` tag). Historical bespoke-target notes below are preserved
for reference:

- **Archived build (`legacy-rust`):** previously `aw2-loader` (`port-loader --features aw2`),
  linking `aw2-game`, `aw2-data`, `win32-rt/wwise-bridge`, and `aw2_hooks.rs`.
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

### Historical pre-cutover Rust baseline (`legacy-rust`, 2026-11-24)

*(Preserved for reference; current Blood `0.0.26` baseline and Wave 29 verification live in §1 above.)*

Local baseline on 2026-11-24, Apple Silicon, macOS 27.3. This run included the middleware changes from #14. Cargo commands below used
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
