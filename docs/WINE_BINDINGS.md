# Wine 12 binding coverage

The previous pass used [Wine 11.23](https://github.com/wine-mirror/wine/tree/wine-11.23).
This refresh uses [12.0-rc2](https://github.com/wine-mirror/wine/tree/wine-12.0-rc2)
as a source and ABI reference. The runtime implements the bindings in Rust and runs without
a Wine installation. The [fetch and audit commands](THIRD_PARTY.md#wine-reference-and-export-audit)
pin both revisions and keep the optional reference checkout outside version control.

## Local Wine 12 follow-up

This pass starts at `93e1fea99`, which exposed explicit exceptions for 4,554
Wine declarations. Counts below describe the default ARM64 runtime unless marked
otherwise. The older refresh at `c3fa2124e` supplies the 12,040-key comparison set.

### Classification of the 12,040 original gaps

The audit compares 594 x64 DLL specifications at Wine commit
`a2dbe4e6354dfa797077a08d9674ddd274530a98`. A key is a DLL and a name or an anonymous
ordinal. The priority row is a subset of the first two rows.

| Original gap set | Provider or forward (route) | Wine stub exception | Feature-gated (`wine-extensions`) | Still absent |
|---|---:|---:|---:|---:|
| 11,213 public names | 9,950 | 1,248 | 15 | 0 |
| 827 anonymous slots | 619 | 208 | 0 | 0 |
| 263 priority nonstub ordinals (subset of above) | 263 | 0 | 0 | 0 |

Across all 71,805 public names, 15 do not resolve by default. No slot is vacant among
1,475 anonymous declarations and all bound ordinals agree. The Wine spelling
`ODBSetTryWaitValue` now aliases the Windows spelling `ODBCSetTryWaitValue` at
[ODBC32 slot 86](../crates/win32-rt/src/misc/odbc32.rs).

**A route establishes linkage only.** A provider may accept a subset of requests or
report an absent service. Of the 7,935 Wine stub declarations in the original gap set,
6,479 route to providers or forwards. The remaining 1,456 invoke
[the exception handler](../crates/win32-rt/src/wine_unavailable.rs).
Each thunk records a failing hit and raises noncontinuable `EXCEPTION_WINE_STUB`
(`0x80000100`). An illegal continuation raises `STATUS_NONCONTINUABLE_EXCEPTION`
(`0xc0000025`). Repeated attempts terminate the process. Exposing these names may
change feature detection. None of the exception paths count as working implementations.

The [opt-in feature](../crates/win32-rt/src/wine_extensions.rs) exposes two Kernel32 and
13 NTDLL Wine markers. The last full feature check resolved all 71,805 public
names. The feature supplies neither a Wine server nor a host descriptor bridge.

### Replacing exception paths

Of the 4,554 previously exception-backed keys, 3,098 across 118 DLLs now reach a
provider. They include 2,738 public names and 360 anonymous ordinals.
Multiple DLL versions can share one implementation. Check the
[provider limits](../crates/win32-rt/src/provider_limits.tsv) for restrictions.

Some Wine declarations have no positive operation to implement on Windows.
For example, `RtlRevertMemoryStream` and `RtlWriteMemoryStream` return
`E_NOTIMPL` on the checked Windows releases. `windows.storage.dll` ordinal
897 does the same on Windows 11 build 26100.863, even though the corresponding
Shell32 ordinal has a different implementation. `NsiObjectSecurity` is not
the verified `NsiGetObjectSecurity` export. The manifest retains all four
exceptions rather than redirecting them to unrelated functions.

For a reproducible example, the x64 `ntdll.dll` build `10.0.26100.863`
with SHA-256 `00764ed639f847be59ec00d8a71a3abd844c85d31025ee7817645bbb1366dc69`
maps `RtlRevertMemoryStream` and `RtlWriteMemoryStream` to the same RVA,
`0x1357a0`. That function returns `0x80004001` without reading its arguments.
The separate `RtlSetPropertyClassId` declaration has no verified Win64 ABI.
The [NT property set implementation](../crates/win32-rt/src/ntdll/property_sets.rs)
explains why `RtlSetPropertySetClassId` cannot stand in for it.

| Area | Behavior exercised | Remaining boundary |
|---|---|---|
| NT and Kernel | Registry transactions, heap tags, file identity, memory streams and lock snapshots | The registry is process-local. Identity transfer requires the non-trackable option and two existing regular guest files. |
| Windows and GDI | Shared window state, same-frame pointer message removal, drawing, palette and font queries | Native driver surfaces and remote displays need separate providers. |
| Data and services | Guest ESENT backup and restore, transaction notifications, PDH and ODBC counters, service state | The local backup format cannot read Windows EDB files. Incremental log replay is unavailable. ODBC title indices come from guest registry configuration. |
| Graphics | CPU precomputed radiance transfer and compressed animation-set storage in D3DX9 SDKs 24–43 | Animation sets preserve buffers and callbacks. They do not decode proprietary tracks. |
| D3DX9 fragment metadata | SDKs 24–41 preprocess HLSL, resolve entry points and expose fragment names and targets through the linker. | `AddFragments` accepts only live, unmodified buffers from this provider. Copied data, native fragment binaries and shader linking are unsupported. |
| Shell and runtime libraries | Ordinal-only storage and stream helpers, OLE, MAPI, RPC and media operations | Support varies by data format and local provider. No new remote transport or protected media service is implied. |

The [runtime catalog check](../crates/win32-rt/tests/export_catalog.rs) compares
the exact set of exception addresses against the provider classification. The
[exception guest](../crates/port-loader/tests/wine_stub_exceptions.rs) checks
each outstanding declaration through a Win64 exception handler. It verifies
the exception code, noncontinuable flag, address and module and target arguments.
An ordinary provider must have an established Win64 signature and positive
behavior tests before it replaces an exception. Event Log archive metadata,
for example, still requires a compatible localized archive writer.

### Follow-up to `ad71abfe4`

`ad71abfe4` had 3,811 exceptions. The local follow-up replaces 2,355 of
those routes across 112 DLLs, including 315 anonymous ordinals. The catalog
classifies 2,318 replacements as `partial` and 37 as `real`.
The [Win64 guests](../crates/port-loader/tests/os_guests/wine/ordinal_pass/providers)
exercise the supported cases and check rejection paths. Examples:

| Guest | Behavior under test |
|---|---|
| `zero_nsi215` | Read and change guest table DACLs. Check active and persistent access, impersonation, notification registration and registry key replacement. |
| `zero_pf207` | Match offline IPv4 packets against guest filters, collect counters and validate event rights and log buffers. |
| `zero_links213`, `zero_assoc213` | Create links from shell data objects, roll back failed saves and enumerate guest protocol handlers. |
| `zero_date226` | Round-trip date grouping intervals through `IPersistStream` and reject forged interfaces. |
| `zero_asf207` | Resolve seekable ASF streams, cancel pending work and check callback and state lifetime. |
| `zero_protect215` | Use key protectors registered by a loaded guest CNG provider. |
| `zero_views226`, `zero_list244` | Load guest folder and view definitions, apply user overrides and update list settings when optional properties are absent. |
| `zero_parser256`, `zero_transfer256` | Parse XML with DOMDocument60 and remove guest structured storage elements while preserving sibling streams. |
| `zero_nsc234` | Decode local `audio/L16` byte streams and verify sample order, reader state and callback ownership. |
| `zero_behavior256` | Choose a D3D12 application registry entry and cache the signed decimal behavior values for this process. |
| `zero_cache238`, `zero_nls238` | Invalidate guest MSI feature states and read locale overrides with counted output buffers. |
| `zero_d3dxmore` | Check compressed animation sets and fragment metadata. Reject copied buffers and detect changes to live HLSL declarations. |
| `kernel_extra_local` | Vary the seventeenth argument to the KernelBase audit call. Distinguish null and inaccessible outputs from a valid output on a token without audit privilege. |

#### Local verification on 14 December 2026

All 1,401 guest groups and 25 compiler-generated ABI guests passed in live JIT,
prewarmed AOT and interpreter modes. The runner and corpus hashes stayed fixed
throughout the full guest sweep. A separate test checked the exception payloads
for all 1,456 outstanding declarations. Passing that test means the expected
exception was raised.

The serial Win32 suite passed 11,051 tests with one ignored. The factory suites
passed 2,237 with 315 ignored. The 10 catalog tests and two Wine reference tests
passed. Regeneration reproduced the Wine manifest byte for byte. The default and
`wine-extensions` builds agreed on the exception set. Intel macOS, iOS, the iOS
simulator and `aw2-game --no-default-features` received compile checks only.

#### Earlier 58-name checkpoint

The first seven fixtures covered 58 public names across nine DLLs:

| Guest | Names | What callers can do |
|---|---:|---|
| `next_netconfig` | 23 | Manage local DFS links and targets, server names and transport records through NetAPI32, SrvCli and WksCli. No SMB listener, domain changes or DFS referrals. |
| `next_webdav` | 14 | Parse WebDAV paths, inspect WNet mappings, assign another drive to an existing session and cancel by drive, resource or host. No remote authentication or WebClient service. |
| `next_gdi` | 10 | Associate guest surfaces, check virtual printer cancellation, register design vectors, inspect realized fonts and apply transforms. Design vectors do not generate variable outlines. |
| `database` | 5 | Resume a single-section guest ESE backup, count instance resources and set the temporary table limit before initialization. The backend uses its own file format. |
| `next_mime` | 3 | Store opaque values under ANSI keys, enumerate and reassemble MIME fragments, and unescape strings. Reassembly accepts up to 65,536 parts and 32 MiB of input. |
| `next_propnames` | 2 | Convert counted OLE property names and FMTIDs using the legacy `propapi.h` contract. Special image names and modern Windows parity remain open. |
| `next_ifnames` | 1 | Allocate IPv4 interface names on the caller's heap using the NSI snapshot. No device GUID or dial-up state. |

The two existing `NetWkstaTransportEnum` routes and three SrvSvc exports now
share the same transport records. They were already callable and are excluded
from the 58.

All seven fixtures raised `EXCEPTION_WINE_STUB` on the `ad71abfe4` runner.
At that checkpoint, all 1,033 default fixtures and 25 ABI guests passed in
live JIT, prewarmed AOT and interpreter modes. The separate exception sweep
verified the failure payloads for all 3,753 remaining entries in each mode.
The default and opt-in builds reported identical exception sets. Regenerating
the Wine declaration table produced a byte-for-byte match.

The serial Win32 suite passed 9,683 tests with one ignored. The factory suites
passed 2,236 with 315 ignored. All 12 catalog and reference tests passed, as
did synthetic PE readback, `doctor` and library checks for Intel macOS, iOS
and the iOS simulator.

### Newly routed operations

At `93e1fea99`, providers for 23 NTDLL and two WineD3D operations closed the last
non-feature lookup gaps. The catalog marks 24 partial. Only `RtlFreeUserStack` has no declared
limitation in this group. The [provider limits](../crates/win32-rt/src/provider_limits.tsv) record
which calls are partial. The following bounds matter when interpreting the guest tests.

| Area | Newly routed NTDLL exports | Tested scope and limits |
|---|---|---|
| Cancellation and notifications | `NtCancelIoFile`, `NtCancelIoFileEx`, `NtCancelSynchronousIoFile`, `NtNotifyChangeDirectoryFile` | Guest pending requests, selective cancellation, directory events and APC completion. Synchronous cancellation covers registered waits such as range locks, mailslots and message pipes. |
| Pipes and files | `NtCreateMailslotFile`, `NtCreateNamedPipeFile`, `NtDeleteFile`, `NtFsControlFile`, `NtLockFile`, `NtUnlockFile` | Shared guest file and pipe backends. FSCTL support is selective. Nonzero lock keys and lock or FSCTL APCs are unsupported. |
| File metadata | `NtQueryEaFile`, `NtSetEaFile`, `NtSetVolumeInformationFile` | File identity and handle cursors govern process-local extended attributes. Only the virtual volume label is mutable. |
| Processes | `NtCreateUserProcess`, `NtGetNextProcess`, `NtResumeProcess`, `NtSuspendProcess`, `RtlCreateUserProcess` | Enumeration covers the guest and its live children. Creation and suspension require runtime-owned macOS children. No self-freeze or iOS child creation. |
| Threads and stacks | `NtCreateThread`, `RtlCreateUserThread`, `RtlCreateUserStack`, `RtlFreeUserStack` | Local thread creation, suspension, stack reservation, commit and guard layout. The ARM64 supplied-stack entry accepts a guest PE control and integer context with room for callbacks. |
| Environment | `RtlSetCurrentEnvironment` | Swaps UTF-16 guest heap blocks, including previous-block ownership and process parameter updates. Host environment variables remain separate. |

[WineD3D compute](../crates/win32-rt/src/misc/wined3d/compute.rs) runs
`wined3d_device_context_dispatch` and `wined3d_device_context_dispatch_indirect`
on the CPU. The NO3D backend interprets a subset of SM4/5 DXBC. Tests read back buffer
and texture writes, shared group memory, uniform barriers and pipeline statistics.
Deferred replay reads indirect dimensions at execution time. The interpreter stages
writes and discards them on failure. It limits a dispatch to 1,048,576 invocations
and each lane to 1,000,000 steps. Unsupported cases include texture sampling, global
barriers and SM5.1 register spaces.

In that prior pass, another 76 keys moved off the Wine exception path. The catalog classifies 41
as `real`, 32 as `partial` and three as `failing`. These include 45 Win32u adapters,
nine NTDLL capture, string and heap helpers, twelve Kernel32 and KernelBase entries,
eight Event Log operations and two Propsys storage ordinals. Propsys slots 409 and
410 remain ordinal-only. Three KernelBase audit calls enforce privilege and service
failures. Event Log query support includes simple EventID and Level predicates and
per-query exclusions. Unsupported predicates fail, and the guest has no installed
provider manifest or localized message DLL service.

### Synthetic PE data addressability

The private x64 Kernel32 forwards `__C_specific_handler` and `_local_unwind` now appear
in the synthetic export directory at the same targets as NTDLL. The
[pinned Kernel32 spec](https://github.com/wine-mirror/wine/blob/a2dbe4e6354dfa797077a08d9674ddd274530a98/dlls/kernel32/kernel32.spec)
marks both private. They add two PE names without changing public Wine coverage.
Compatibility-only lookups such as Kernel32's `NtAllocateVirtualMemory` stay out of the image.

Builtin PE synthesis now reserves dedicated disjoint process-lifetime address space for
data-bearing synthetic modules via
[placement.rs](../crates/port-loader/src/builtin_image/placement.rs) and shared Apple linker
flags in [apple_link.rs](../crates/port-loader/src/builtin_image/apple_link.rs) (a 16 MiB
RW-only zero-fill arena at 64 KiB alignment, keeping host text and signed `__saot_code` RX and
read-only constants in NX `__PFRO`). Impossible external placements fail with
`ERROR_INVALID_ADDRESS` without publishing a module or file; legacy x86-64 builds retain a
lookup-only fallback for unrepresentable RVAs.

On the ARM64 build, the explicitly enabled
[wine_pe_data](../crates/port-loader/tests/wine_pe_data.rs) guest and raw readback check agreed
across live JIT, prewarmed AOT, and interpreter loops over 625 synthetic modules, 75,170 PE
names, 5,475 fixed slots, 1,020 anonymous keys, and 2,137 data exports backed by 994 distinct
host objects. All 15 fixed data slots matched the provider addresses. The check also
covered the original 1,881 data exports.

The NTDLL `_fltused` export now points to a read-only data object. A synthetic x64
guest verified that it contained the MSVC sentinel `0x9875` on the iOS simulator,
then checked UTF-16 list conversion and rejection of an odd byte length. The
same executable exited at the sentinel check on the previous host. These checks
cover one guest under the default iOS execution policy. Only the simulator was
launched.

### Partial implementations and real limits

Resolved providers remain bounded by host-OS isolation and unverified Windows parity:

- **Synthetic PE and execution boundaries:** Builtin data objects remain outside synthetic
  `SizeOfImage`. `ntdll.dll!__chkstk` uses the runtime's emulated stack-limit check and
  `STATUS_STACK_OVERFLOW` path without page-at-a-time guard-page growth. Static-layout and
  `wine_pe_data` checks validate linkage and data identity, not full function semantics or
  commercial game compatibility.
- **NT, Kernel, Services, Registry, and Security:** Guest-local object directories, LPC/ALPC
  ports, tokens, registry hives, KTM transactions, jobs, debug objects, and service/LSA/ETW
  state do not perform host IPC, cross-process handle/identity transfer, privileged hive
  persistence, AppContainer isolation, or external auditing. Impersonation and kernel-privileged
  operations fail explicitly.
- **Win32u, USER32, GDI/GDI+, Theme, and Shell:** D3DKMT, composition surfaces/clock,
  clipboard, drag/touch/IME/TSF, input delegation, window reparenting, visual styles, and
  printing are process-local and do not drive vendor GPU command streams, host scanout/gamma,
  or print drivers. Win32u delegates verified GDI and USER operations to their local providers.
  Unverified private signatures remain on the Wine exception path. Legacy `shell32.dll`
  FileMenu (23 ordinals), `shlwapi.dll`, and `shcore.dll` helpers still need Windows parity
  comparisons for edge-case lifetimes, mnemonics, and association semantics.
- **WineD3D, vkd3d, Vulkan, D3DX9/10, and Media:** `wined3d.dll` runs a CPU `NO3D` subset
  (single-target fixed-function draws, selected resource/swapchain formats, progressive H.264
  VLD and bounded DXBC compute). Programmable and textured draws, geometry stream-out,
  multisampling and shared handles remain unavailable. `vkd3d` native D3D12 interop cannot expose Vulkan
  device/queue handles or external `VkImage` imports. `vulkan-1.dll`/`winevulkan.dll` stay
  bounded by the active host driver (e.g., MoltenVK capabilities, no direct display or
  unsupported Vulkan 1.4/SC features). `opencl.dll` uses macOS `OpenCL.framework` when present
  with no OpenGL sharing.
- **CRT, C++ runtimes, CLR, COM, and RPC:** Legacy VC6–VC12 C++/CRT facets, Concurrency
  Runtime, and COM/WinRT/UIA/RPC marshaling operate in-process. Thirteen CRT symbols (i386-only
  `_NLG_*` labels and unidentified `__lc_collate`) remain on the exception path.
  The 42 VC6 copy and assignment providers are partial. File-buffer copies borrow the
  source `FILE`, so its owner must outlive them. CLR hosting and metadata helpers do
  not embed a full .NET JIT runtime.
- **Networking, Crypto, Trust, Data, Installer, Setup, and Aux:** `wldap32.dll` supports BER
  and explicit StartTLS/StopTLS over `rustls` without LDAPS, SSPI/Kerberos, or SASL wrapping.
  `tbs.dll` reports no guest TPM. `wintrust.dll` lacks a WHQL policy provider.
  `msi.dll`/`setupapi.dll`/`cfgmgr32.dll` do not install drivers or apply patches.
  `esent.dll`/`mapi32.dll`/`winsqlite3.dll`/`dbghelp.dll`/`imagehlp.dll` operate on local
  in-process or VFS-backed files only.
- **Opt-in `wine-extensions`:** When enabled, `wine_server_call`, `wine_server_fd_to_handle`,
  `wine_server_handle_to_fd`, and `__wine_unix_spawnvp` validate inputs and explicitly fail
  (`STATUS_PORT_DISCONNECTED`, `STATUS_NOT_SUPPORTED`, `STATUS_ACCESS_DENIED`) with no Wine
  server transport, host FD import/export, or Unix process launch.

### Catalog and runtime limits

The 75 diagnostic sites reviewed at `93e1fea99` spanned shared helpers, public entry
points and opt-in extensions. Their count is independent of the exception set and
the number of DLL names. The [provider limits](../crates/win32-rt/src/provider_limits.tsv)
record restrictions that the source scanner cannot infer from wrappers. `partial`
identifies supported subsets. `failing` identifies unavailable operations with an
explicit failure contract. The scanner rejects duplicate or unknown limit keys and
refuses to promote an existing stub. Wine forwards inherit their target's Rust item
and classification. The `real` label still needs independent behavioral evidence.

SDKs 24 through 42 share the D3DX9 version 43 implementations of
`D3DXCreatePMeshFromStream`, `D3DXCreateSPMesh` and `D3DXGeneratePMesh`.
The 57 stale exception rows were removed from the generated declarations. The source
catalog checks that all 57 lookups reach that provider. The zero-new-stub inventory
remains independent of these tables.

The Win64 bridge now reads the mix and fill flags for `NtGdiEngStrokeAndFillPath`
from separate eight-byte slots. The guest checks rejection without pixel changes and
then verifies distinct brush colors on the outline and interior. The native tests also
cover invalid transient away mode, explicit semaphore access and locale table mappings.

### Local verification on 13 December 2026

These results describe `ad71abfe4`, before the 58-name follow-up.

| Check | Result | Scope |
|---|---|---|
| Default guest corpus | 1,027 passed | Live JIT, prewarmed AOT and interpreter loops for every fixture |
| Explicit exception sweep | 3,811 of 3,811 | The Win64 handler checked every exception at that revision in all three modes |
| Compiler-generated C++ and exception guests | 25 passed | Same three execution modes |
| Feature-only LDAP guest | Passed | Separate runner and harness with `wine-extensions` |
| Serial Win32 unit tests | 9,667 passed, 1 ignored | Audible default-device tone excluded |
| Factory library suites | 2,219 passed, 298 ignored | Nine packages, one test thread |
| Additional CI integration tests | 33 passed | 24 OS guests, six worker lifecycle tests and three multi-module AOT checks |
| Export catalog and Wine reference | 10 catalog and 2 reference tests passed | Public and private name routing, versioned SDK forwards and ordinal identity |
| Raw PE and data | 625 modules and 75,110 names | All 2,134 data exports and all 14 fixed data slots matched |
| ARM64 iOS and simulator | Both linked, simulator guest passed | Swift host, 16 MiB RW reserve and read-only constants. No physical device launch |

MSI source lists, RPC registration, SetupAPI device keys and shell keys now inherit
the lifetime of the parent on implicit creation. Explicit requests for nonvolatile
children of a volatile key still fail. The installer and RPC rollback paths receive
the creation disposition from the same locked operation.

On x86-64 macOS, the Bink row converter starts scalar work at pixel zero.
ARM64 can consume eight-pixel groups with NEON and converts the remaining
pixels using the same scalar code. A rectangle test compares the two paths
on odd offsets, short rows and widths with a scalar tail. The x86-64 unit
test host links the Swift CoreMedia overlay using the system Swift path.
The USER32 formatter tests exercise the variadic thunks with typed Win64
arguments on both architectures.

The OS services fixture verifies that UxTheme ordinal 17 resolves to an exception
thunk and that neither `OpenThemeFileFromData` nor `#17` is exported by name.
The RPC transport fixture checks request and reply counts both before and after the
APC call. The C++ exception fixture checks the VC11 message and the VC12 and later
category suffix separately. These checks cover the tested paths only.

## What reached zero (earlier published refresh)

The original workspace comparison counted **4,179 added DLL/name pairs** and
**99 runtime slots missing from the catalog**. Both sets are covered now. The
numbers describe two different checks.

| Original set | Entries | Missing after the follow-up |
|---|---:|---:|
| Names that previously failed lookup | 4,115 | 0 |
| Names previously available only through an alias or fallback | 64 | 0 |
| MAPISTUB ordinals omitted by the scanner | 98 | 0 |
| USER32 ordinal 2582 | 1 | 0 |

The original TSV counted 1,687 slots in a workspace with other changes. The
clean baseline had 1,685. Commit `a86fef9a2` covered 4,170 of the original
pairs and the 98 MAPISTUB slots. This follow-up adds the other eight RPCRT4
entries and SHLWAPI's `DelayLoadFailureHook` independently. It also binds
USER32 #2582 to `NtUserScheduleDispatchNotification` in WIN32U. The USER32
entry has no public name. The spelling `#2582` is a catalog key only.

[Wine's input tests](https://github.com/wine-mirror/wine/blob/a2dbe4e6354dfa797077a08d9674ddd274530a98/dlls/user32/tests/input.c#L6852-L6873)
check return values 0 for a null handle and 2 for a live window. The
[Windows guest test](../crates/port-loader/tests/os_guests/wine/desktop/dispatch_notification.c)
also checks a destroyed window and confirms that pending messages and queue
flags survive dispatch notification. The local dispatcher wakes existing
waiters. Windows scheduling and notification coalescing still need comparison.

## Published follow-up from `a86fef9a2` through `c3fa2124e`

| Catalog measure | First pass | Follow-up |
|---|---:|---:|
| Rows including repeated names and ordinal-only entries | 23,944 | 48,702 |
| Distinct DLL/name keys excluding ordinal-only entries | 23,849 | 48,405 |
| DLLs with direct tables | 537 | 602 |
| Fixed DLL and ordinal pairs | 3,015 | 4,137 |
| Fixed runtime slots missing from the TSV | 0 | 0 |

There are 24,562 additional named keys. Of these, 20,164 previously failed
lookup and 4,398 used a fallback or an alias. Across versions they introduce
9,708 distinct new spellings. The 202 ordinal-only keys are separate. The
1,122 new fixed slots leave all previous direct assignments intact.

Six direct keys moved to their declaring DLLs. `D3DXCpuOptimizations` belongs
to D3DX9 versions 24 through 30. The file protection query belongs to SFC and
SFC_OS, and four TPM calls belong to TBS. None of these moves loses a declared
x64 name. Version-specific tables limit the exports seen by callers. Narrowing
64 routes removed 4,599 accidental name lookups and 107 inherited ordinal
lookups. For example, ODBCCU32 #6 formerly called ODBC32's `SQLColAttributes`.
Wine lists an untyped `ReleaseCLStmtResources` stub there. The slot stays vacant.

The runtime now shares selected implementations across versions, including
6,570 D3DX forwards and 5,627 versioned CRT forwards. The loader reserves the
declared ordinal ranges before assigning automatic exports, keeps ordinal-only
symbols out of PE name tables, and exposes the same selected forwards to import
resolution and callers that inspect the synthesized PE image.

## Historical gap counts before the local follow-up

The wider check uses the same 594 x64 DLL specs for both revisions. It omits
31 modules excluded by the x64 build and counts the API-set namespace separately.
Each public DLL/name declaration counts once even when several names share code.
The first-pass report below used a narrower set of literal DLL matches.

| Public Wine x64 declarations | First pass rescanned | Follow-up |
|---|---:|---:|
| Named declarations | 71,805 | 71,805 |
| Names resolved directly | 18,780 | 43,147 |
| Names resolved through other routes | 15,745 | 17,445 |
| Total resolved | 34,525 | 60,592 |
| Unresolved names | 37,280 | 11,213 |
| Exact named ordinal matches | 2,320 | 3,001 |
| Occupied anonymous slots | 446 | 648 |
| Vacant anonymous slots | 1,029 | 827 |

For 3,497 public named declarations with a fixed number, 2,987 match directly
and 14 more match through aliases. There are **zero missing or conflicting
ordinals for bound names**. Another 495 named declarations remain unbound.
The last entry is a spelling difference. [Wine's ODBC32 spec](https://github.com/wine-mirror/wine/blob/a2dbe4e6354dfa797077a08d9674ddd274530a98/dlls/odbc32/odbc32.spec)
lists `ODBSetTryWaitValue` at #86. The [Windows export list](https://www.jesusninoc.com/dll/odbc32/)
uses `ODBCSetTryWaitValue`. The earlier build resolved only the Windows spelling. Its audit
therefore included the Wine spelling among unresolved names.
The 495 vacant named slots are also part of the 11,213 unresolved names.

An occupied anonymous slot proves that an address exists. It cannot establish
the function signature or behavior. The same limit applies to a successful
name lookup. The [implementation notes](stub-backlog.d/wine12.md) describe
partial operations, backend requirements and the next checks by API family.

## First pass on main

The upstream x64 declaration comparison found 16 changes across GDI+, six VCOMP versions
and FWPUCLNT. The much larger project change fills existing gaps, adds forwards to shared
implementations and corrects DLL routing. Examples include COM automation and RPC marshalling,
CRT and NT helpers, shell registry views, common controls, GDI+ regions, image lists, input,
file operations and resource enumeration.

The baseline is the committed tree at `990730d3a`. It excludes unrelated local changes.

| Measure | Before | After |
|---|---:|---:|
| Catalog rows, including repeated names at different ordinals | 19,710 | 23,944 |
| Distinct DLL and name pairs | 19,615 | 23,849 |
| DLLs with direct tables | 527 | 537 |
| Fixed DLL and ordinal pairs in the runtime | 1,783 | 3,015 |
| Fixed runtime slots missing from the TSV | 98 | 0 |

Of the 4,234 additional DLL and name pairs, 4,116 did not resolve before this change.
The remaining 118 used an alias or fallback. **All 4,234 now have direct entries.**
The additions include 3,005 distinct new symbol spellings. Counts include forwards,
A/W variants and repeated names across versions. A successful lookup alone says
nothing about which operations the function supports.

The previous catalog recorded 1,685 ordinal slots. The scanner now detects all 98
existing MAPISTUB slots it missed, as well as inline USER32 ordinals. The runtime
gained 1,240 slots and dropped eight incorrect assignments. It retains all previously
bound names. USER32 #2521 resolves to `GetProcessUIContextInformation` and UXTHEME
#61 to `OpenThemeDataEx`. The MSI query and record APIs use #110 through #125.
MSI #126 and #127 no longer invoke record setters. The other six retired numbers
belong to common controls and remain available from COMCTL32. Ten WLDAP32 slots
now use Wine's undecorated spellings. The ANSI names remain available.

Across 453 catalog DLLs with a matching Wine spec, the audit found 2,275 bound
public names with explicit ordinals and **zero missing or conflicting slots**.
Another 84 DLLs have no corresponding literal spec. This check does not assign
numbers to automatic exports or prove alias behavior. For scale, 20,063 of the
36,523 public named x64 declarations in those specs have direct entries. A name
outside that count may still resolve through a forward or a fallback.

### First-pass compatibility boundaries

SHCore, SHLWAPI, WinINet, Userenv, Comctl32 and five XInput variants now have
their own tables. This removes 585 accidental name lookups and 19 ordinal lookups
inherited through broad aliases. None of those 585 names appears in the corresponding
Wine x64 export list. For example, an older XInput version no longer acquires all the
functions of XInput 1.4. Legacy CRTs route `wcstok` to the two-argument implementation
with thread-local continuation. UCRT keeps its explicit third context argument.
API-set contract presence and resolution of an individual export are separate checks.

An available export may reject an unsupported operation. Socket security requests cannot
install IPsec policy through the POSIX backend. The local installer and device queries do
not install drivers or execute MSI patches. Resource enumeration reads the mapped PE and
does not search satellite MUI packages. Buffered painting requires a readable GDI surface.
The file loader supports static ICO and CUR frames through the guest filesystem, including
DIB and PNG payloads. Animated RIFF cursors and forced monochrome conversion from files
return an error. Tests on a memory DC do not establish display driver or hardware behavior.

## How to check a change

1. Regenerate the TSV with `cargo opsdb -- win32-sync` and run `cargo opsdb -- doctor`.
   Review the provider limits when an operation gains or loses support.
2. Run the [reference audit](THIRD_PARTY.md#wine-reference-and-export-audit).
   The Python scanner checks literal DLL tables. The
   [registry test](../crates/win32-rt/tests/export_catalog.rs) checks the catalog
   in both directions. The optional [Wine test](../crates/win32-rt/tests/wine_reference.rs)
   follows aliases, compares name and ordinal targets and checks the set of PE exports.
3. To list the remaining public gaps, run the following pipeline from the root
   with the pinned reference checkout installed. The TSV includes each source
   declaration and any existing owner of its ordinal. Pass `--include-stubs` to
   `wine_gaps` to include explicit Wine stub exception targets in the TSV
   (stderr always prints the named and anonymous exception target counts).

   ```sh
   mkdir -p out
   python3 -B tools/wine_exports.py --all-dlls > out/wine-specs.tsv
   cargo run --quiet -p win32-rt --example wine_gaps -- --include-stubs \
     < out/wine-specs.tsv > out/wine-gaps.tsv
   python3 -B tools/wine_bindings.py < out/wine-gaps.tsv > out/wine12_exports.tsv
   cmp db/wine12_exports.tsv out/wine12_exports.tsv
   ```

4. Exercise the [Windows guests](../crates/port-loader/tests/wine_guest_corpus.rs)
   (including `--features wine-extensions` for the opt-in Wine extension probe),
   [compiler-generated ABI fixtures](../crates/port-loader/tests/wine_abi_guests.rs),
   the [complete exception sweep](../crates/port-loader/tests/wine_stub_exceptions.rs),
   and the [synthetic PE data check](../crates/port-loader/tests/wine_pe_data.rs).
   They check selected results, ownership, callbacks, error paths, PE data
   addressability, and calling conventions through the loader. Differential
   results on Windows, hardware behavior and game boots require separate evidence.
