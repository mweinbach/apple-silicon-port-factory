# Stub Backlog & Zero-Stub Tracker

This index is generated from the checked-in static inventory [`db/stub_inventory.tsv`](../db/stub_inventory.tsv)
and indexes every per-thread backlog file placed in [`docs/stub-backlog.d/`](stub-backlog.d/).

> **Zero-stub policy:** Do not add new `stub!()`, `failing!()`, or `win64_stubs!()` sites in legacy `crates/` (archived on `legacy-rust`).
> Both `port-factory doctor` and `scripts/audit_repo_hygiene.sh` validate this policy.
> Regenerate this index with `port-factory stub-backlog --write` (or `port-factory stub-sync` while `crates/` is present).

## Summary

| Metric | Count |
|---|---:|
| Total remaining stub sites | **5** |
| `stub` (partial Win32/OS/D3D/UCRT branches) | 5 |
| `failing` (honest-failing macro exports) | 0 |
| `middleware_stub` (third-party/engine middleware fallbacks) | 0 |
| DLLs with remaining stubs | 1 |

## Per-Thread Backlog Notes (`docs/stub-backlog.d/`)

| File | Summary |
|---|---|
| [`com-audio-net.md`](stub-backlog.d/com-audio-net.md) | Stubs 7: COM/OLE, Audio, Winsock, libcurl and DbgHelp (`stubs/com-audio-net`) |
| [`crypto-certs.md`](stub-backlog.d/crypto-certs.md) | Stubs 4: crypt32, Schannel and WinVerifyTrust |
| [`crypto-cng-capi.md`](stub-backlog.d/crypto-cng-capi.md) | Stub & API Gap Backlog — `stubs/crypto-cng-capi` |
| [`d3d10.md`](stub-backlog.d/d3d10.md) | Direct3D 10 and 10.1 driver limits |
| [`graphics.md`](stub-backlog.d/graphics.md) | Stub Backlog — D3D11, D3D12 and DXGI (`stubs/graphics`) |
| [`guest-corpus-bench.md`](stub-backlog.d/guest-corpus-bench.md) | Stub & API Gap Backlog — `toolkit/guest-corpus-bench` |
| [`kernel-core.md`](stub-backlog.d/kernel-core.md) | Stub Backlog — `stubs/kernel-core` |
| [`kernel-files-nls.md`](stub-backlog.d/kernel-files-nls.md) | Stub Backlog — `stubs/kernel-files-nls` |
| [`middleware.md`](stub-backlog.d/middleware.md) | Stub & API Gap Backlog — `stubs/middleware` (Vendor Middleware & Vulkan Extensions) |
| [`window-input-ui.md`](stub-backlog.d/window-input-ui.md) | Stub Backlog — Window, Input, UI & Text DLLs (`stubs/window-input-ui`) |
| [`wine12.md`](stub-backlog.d/wine12.md) | Wine 12 binding limits and follow-up tests |

## Proprietary & Vendor Middleware (Legal / Architectural Limits)

These modules wrap proprietary third-party SDKs or GPU-vendor-specific extensions. Where a game ships its own Windows x86-64 PE DLL (e.g., Oodle `oo2core_*_win64.dll`, PhysX 4/5 `PhysX_64.dll`, `zstd.dll`), `port-runner` executes the real shipping PE through the ARM64 JIT rather than overriding it.

| DLL | Remaining Sites | Reason | Next Step |
|---|---:|---|---|

## Remaining Stubs by DLL

| DLL | Count | Reason | Next Step |
|---|---:|---|---|
| `steam_api64.dll` | 5 | Partial or unimplemented Windows/middleware sub-feature | Replace with real macOS/Metal/CoreAudio implementation plus unit or zig-cc guest test. |

### `steam_api64.dll` (5)

- **Reason:** Partial or unimplemented Windows/middleware sub-feature
- **Next step:** Replace with real macOS/Metal/CoreAudio implementation plus unit or zig-cc guest test.

| API | Kind | Location | Detail |
|---|---|---|---|
| `SteamAPI_ManualDispatch_Init` | `stub` | `crates/win32-rt/src/misc/steam_api64.rs:1435` | `"native SteamAPI_ManualDispatch_Init unavailable"` |
| `SteamAPI_ManualDispatch_RunFrame` | `stub` | `crates/win32-rt/src/misc/steam_api64.rs:1446` | `"native SteamAPI_ManualDispatch_RunFrame unavailable"` |
| `bridge_object` | `stub` | `crates/win32-rt/src/misc/steam_api64.rs:350` | `"invalid or disconnected Steamworks interface"` |
| `bridge_slot` | `stub` | `crates/win32-rt/src/misc/steam_api64.rs:393` | `"Steamworks {:?} slot {K} unsupported or exceeds 7 arguments", obj.kind` |
| `unsupported_slot` | `stub` | `crates/win32-rt/src/misc/steam_api64.rs:870` | `"unsupported Steamworks interface, slot or argument signature"` |

