# Anti-Cheat Compatibility & Native Host Modules

This document records the factual inventory, architectural guardrails, knowns/unknowns,
and external blockers for running user-mode anti-cheat (specifically Epic's Easy Anti-Cheat
via Epic Online Services) honestly on Apple Silicon Port Factory.

Related docs: [End Goal](END_GOAL.md) · [Diagnostics](DIAGNOSTICS.md) · [ToDos](TODOS.md) ·
[Status](STATUS.md)

---

## Guardrails (Non-Negotiable)

1. **No platform spoofing.** Port Factory never presents as Wine, Linux, or native Windows
   to anti-cheat to trigger an alternate code path. Builtin `ntdll.dll` and `kernel32.dll`
   export tables are regression-tested to ensure zero Wine markers (`wine_get_version`,
   `wine_get_host_version`, `wine_nt_to_unix_file_name`, etc.) are exported.
2. **No faking attestation or integrity.** Any check that cannot be performed honestly
   returns the documented Windows/EOS failure code and logs through the runtime's
   stub/failing telemetry. Hardware attestation (e.g., TPM) remains real hooks or nothing.
3. **No tampering or reverse-engineering of anti-cheat binaries.** We never patch,
   hook-out, unpack, emulate, or tamper with Easy Anti-Cheat binaries, and we never
   reverse-engineer EAC's private handoff protocol or client/server traffic.
4. **No unauthorized live service testing.** Never test against live matchmaking or any
   live game service for a title whose developer has not enabled this platform. Offline
   test harnesses and an authorized EOS Developer Portal sandbox/test app only.
5. **No proprietary binaries or personal paths in the repo.** Epic's EOS SDK and EAC
   binaries are not redistributable; users supply their own legitimate game installs and
   any vendor-distributed native host libraries.

---

## Local Inventory (Checked Without Account Sign-In)

### 1. EOS SDK & EAC Tools Packages

- **Standalone EOS SDK download:** None present.
- **Standalone Easy Anti-Cheat tools / bootstrapper / macOS EAC client module**
  (`EasyAntiCheat/`, `anticheat_integritytool`, `start_protected_game*`,
  `easyanticheat_*.dylib`): **None present.**
- **Embedded EOS SDK libraries already installed on disk:**
  - **Unreal Engine 5.7** bundles EOS SDK **1.17.1.3** (`Engine/Source/ThirdParty/EOSSDK/`
    headers and `Engine/Binaries/ThirdParty/EOSSDK/Mac/libEOSSDK-Mac-Shipping.dylib`):
    - **Platform libraries present:** Mac only (`libEOSSDK-Mac-Shipping.dylib`). No
      Windows, Linux, iOS, or Android binaries and no `Tools/AntiCheat` or EAC client
      bootstrapper are included.
    - **`lipo -info`:** universal fat Mach-O containing `x86_64` and `arm64`.
    - **Exported symbols:** 626 symbols per architecture slice (`arm64` and `x86_64`),
      including the EOS SDK C API entry points `EOS_Platform_GetAntiCheatClientInterface`,
      `EOS_Platform_GetAntiCheatServerInterface`, 22 `EOS_AntiCheatClient_*` functions, and
      28 `EOS_AntiCheatServer_*` functions.
  - **Cyberpunk 2077 (macOS native `.app`)** also bundles a universal (`x86_64` + `arm64`)
    `Contents/Frameworks/libEOSSDK-Mac-Shipping.dylib` with no EAC files.
  - **Windows game installs** (Alan Wake 2, Marvel's Spider-Man 2) ship Windows x86-64
    `EOSSDK-Win64-Shipping.dll` for Epic Online Services only.

> [!NOTE]
> `libEOSSDK-Mac-Shipping.dylib` is the general **EOS SDK** shared library, **not** a
> standalone Easy Anti-Cheat protection module or bootstrapper (comparable to Linux's
> `easyanticheat_x64.so` or Windows' `start_protected_game.exe` / `EasyAntiCheat_EOS`).
> Presence of `EOS_AntiCheatClient_*` API wrappers in the EOS SDK library does not by
> itself prove a standalone macOS `arm64` EAC client protection module is publicly
> distributed or usable from a translated Windows game.

### 2. Local Game Install Audit (`cargo opsdb -- scan` & `anticheat-audit`)

| Title | Platform | EasyAntiCheat Files (`EasyAntiCheat/`, `start_protected_game.exe`, `EasyAntiCheat_EOS*`, `Settings.json`) | EAC Variant | `cargo opsdb -- scan` (Primary Binary) | `cargo opsdb -- anticheat-audit` Summary |
|---|---|---|---|---|---|
| **Alan Wake 2** | Windows x86-64 | None (ships `EOSSDK-Win64-Shipping.dll` only) | None | 48 PEs; `AlanWake2.exe` 8,417,416 / 8,417,429 active (99.9998%, 13 unmapped) | 48/48 `COMPATIBLE (User-Mode Anti-Cheat / Integrity / Syscall / VEH)`; 0 direct syscalls, 0 kernel driver APIs |
| **Marvel's Spider-Man 2** | Windows x86-64 | None (ships `EOSSDK-Win64-Shipping.dll` only) | None | 35 PEs; `Spider-Man2.exe` 17,308,638 / 17,308,676 active (99.9998%, 38 unmapped) | 35/35 `COMPATIBLE (User-Mode Anti-Cheat / Integrity / Syscall / VEH)`; 30 direct `syscall`/`sysenter` sites in `Spider-Man2.exe`, VEH/SEH imports, 0 kernel driver APIs |
| **Overwatch 2** | Windows x86-64 | None (uses Blizzard's own `Overwatch_loader.dll` / Byfron user-mode anti-tamper) | None | 32 PEs; `Overwatch.exe` 12,670,423 / 12,670,756 (99.9974%, 333 unmapped); `Overwatch_loader.dll` 7,428,223 / 7,428,224 (100.0000%, 1 unmapped) | 30 `COMPATIBLE (User-Mode...)`, 1 `COMPATIBLE VIA RUNTIME JIT UNPACK` (`Overwatch.exe`, `.text` entropy 8.00, 584 direct syscalls), 1 `REQUIRES USER-MODE FALLBACK` (`libcef.dll` importing `ADVAPI32.dll!OpenSCManagerW` for Chromium, not a kernel anti-cheat driver) |
| **Cyberpunk 2077, Besiege, No Man's Sky** | Native macOS `.app` | None (Cyberpunk 2077 bundles `libEOSSDK-Mac-Shipping.dylib` only) | None | N/A (Mach-O, not Windows PE) | N/A |

**Result:** Zero locally installed games ship Easy Anti-Cheat (neither EOS-EAC nor the
legacy non-EOS variant).

---

## What We Know vs. What We Don't Know

### What We Know

- Epic announced Linux and native Mac support for EOS Easy Anti-Cheat in September 2021,
  with Wine/Proton compatibility explicitly documented for **Linux** (where a developer
  opts in and ships a native Linux `easyanticheat_x64.so` beside `EasyAntiCheat_x64.dll`).
- Valve documents that Windows kernel-mode anti-cheat drivers are unsupported under
  Proton; only user-mode client modules enabled by the game developer work.
- Port Factory already preserves unpatched guest `.text` bytes for self-CRC, implements
  Windows 10 22H2 direct `syscall` dispatch (`crates/win32-rt/src/ntsyscall.rs`) and VEH/SEH
  exception handling, flags kernel-driver dependencies honestly via
  `cargo opsdb -- anticheat-audit`, and exports zero Wine markers.
- `libEOSSDK-Mac-Shipping.dylib` exists as a universal (`x86_64` + `arm64`) macOS library
  in Unreal Engine 5.7 and native macOS titles, exporting the EOS SDK C API including
  `EOS_AntiCheatClient_*` entry points.

### What We Don't Know

- Whether Epic currently distributes a standalone macOS `arm64` Easy Anti-Cheat user-mode
  client module (or bootstrapper) inside the authenticated EOS Developer Portal SDK Tools
  package, and what its exact filenames, architectures, and public exports are.
- Whether `libEOSSDK-Mac-Shipping.dylib` implements native macOS EAC client functionality
  directly or requires an external signed EAC bootstrapper/client module.
- How Epic's Windows EAC client hands off to a native host module under Wine/Proton on
  Linux — we intentionally have not reverse-engineered that private protocol and will not
  do so.
- Whether Epic's EAC backend or game servers accept user-mode sessions originating from a
  macOS `arm64` translator host running a Windows game build.

---

## What Is Blocked on Epic or Game Developers

1. **Epic Games — macOS `arm64` EAC module availability & documented handoff:**
   Confirming whether a signed native macOS `arm64` EAC user-mode client module exists in
   the EOS Developer Portal and whether Epic documents or supports a cross-OS handoff from
   a translated Windows game on macOS (analogous to Linux Proton's `easyanticheat_x64.so`).
2. **Epic Games — backend & platform policy:**
   Epic's anti-cheat service must recognize and accept honest macOS `arm64` translator
   host telemetry rather than requiring platform spoofing.
3. **Game Developers / Publishers — opt-in and shipping:**
   Even if Epic supports macOS user-mode EAC, each game developer must enable the
   platform in the EOS Developer Portal, ship the signed native module and integrity
   catalog with their game, and permit macOS/translator clients on their servers.
4. **Authorized EOS Developer Portal Sandbox:**
   Any future integration testing requires an authorized EOS Developer Portal test app /
   sandbox rather than live matchmaking servers.

---

## Generic Native-Module Host Primitive

Without implementing any EAC-specific protocol or handoff, Port Factory provides a small,
game-agnostic host primitive for loading user-supplied native macOS `.dylib` modules from
declarative `game.toml` manifests:

- **Manifest (`crates/port-manifest`):** `[native_modules."<guest.dll>"]` specifies a
  user-supplied host `.dylib` `path` and explicit `exports` mapping (`"GuestExport"` or
  `"GuestExport -> host_c_symbol"`).
- **Host loader & thunks (`crates/win32-rt/src/native_module.rs`):**
  - `NativeModule` wraps `dlopen(RTLD_NOW | RTLD_LOCAL)` / `dlsym` / `dlclose` with
    Mach-O architecture inspection and honest errors (`MissingModule`, `WrongArchitecture`,
    `SymbolMissing`, `LoadFailed`) that set documented Win32 last-error codes and record
    through the stub/failing telemetry pipeline.
  - `HostIdentity` exposes the real host (`os = "macos"`, `arch = "aarch64"`, runtime
    version, `translator = true`) and never reports Wine, Linux, or Windows.
  - W^X-safe static-slot Win64 ↔ AAPCS64 forwarding thunks (lowered via `crates/win64-abi`)
    plus unaligned-safe guest memory marshaling helpers (`guest_rd`, `guest_wr`,
    `with_guest_in`, `with_guest_out`, `with_guest_inout`).
  - `DllRegistry` (`crates/win32-rt/src/lib.rs`) registers manifest-configured native
    modules and their forwarded exports cleanly without editing `win32-rt` call sites.
