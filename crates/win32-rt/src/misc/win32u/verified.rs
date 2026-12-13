//! Independently verified Win64 `NtUser*` and `NtGdi*` syscalls replacing
//! `win32u.dll` Wine 12 `-syscall` stubs.
//!
//! # Primary sources
//! - System Informer (`phnt/include/ntuser.h`, `phnt/include/ntgdi.h`) for
//!   Win10/Win11 `win32u.dll` direct syscall signatures, Win11 promotions from
//!   `NtUserCall*`, and live x64 validation notes (`NtUserIsTouchWindow`,
//!   `NtUserGetGestureConfig`, `NtUserSetGestureConfig`, `NtUserGetGestureInfo`,
//!   `NtUserSetWindowCompositionAttribute`, `NtUserSetWindowDisplayAffinity`,
//!   `NtUserChangeWindowMessageFilterEx`, `NtUserEnableNonClientDpiScaling`,
//!   pointer device / touch injection / auto-rotation entries).
//! - ReactOS (`win32ss/include/ntuser.h`, `sdk/include/psdk/ntgdi.h`,
//!   `win32ss/user/user32/user32.spec`, `win32ss/user/ntuser/{menu,painting,misc,
//!   kbdlayout,simplecall}.c`, `win32ss/user/user32/windows/{window,input,paint,
//!   nonclient}.c`) for Win32k syscall contracts and `user32` forwarders.
//! - DynamoRIO Dr. Memory (`drsyscall/table_windows_{ntuser,ntusercall,ntgdi}.c`)
//!   for empirical x64 syscall arity and return-type cross-checks.
//! - Microsoft Learn (`DestroyPhysicalMonitorInternal`, `IsTouchWindow`,
//!   `LogicalToPhysicalPoint`, `PhysicalToLogicalPoint`,
//!   `EnableNonClientDpiScaling`, `ShutdownBlockReasonQuery`,
//!   `UserHandleGrantAccess`, `SetWindowDisplayAffinity`, `LockWorkStation`,
//!   `GetTouchInputInfo`, `GetGestureConfig`, `SetGestureConfig`,
//!   `InjectTouchInput`).
//!
//! # Documented limits
//! - `NtGdiDestroyPhysicalMonitor` destroys handles owned by `dxva2`'s physical
//!   monitor table, preserves `LastError`, and returns `STATUS_SUCCESS` or
//!   `STATUS_INVALID_HANDLE` (`0xc000_0008`). `NtGdiGetPhysicalMonitors` /
//!   DDC-CI hardware control are not implemented.
//! - `NtUserCalcMenuBar` follows `user32::misc::CalcMenuBar`'s `(hwnd, left,
//!   right, top, out)` contract and requires a valid writable `out: *mut RECT`.
//! - `NtUserEnableNonClientDpiScaling` checks live window existence and
//!   `DPI_AWARENESS_PER_MONITOR_AWARE` (does not enforce `WM_NCCREATE`-only
//!   timing).
//! - `NtUserLogicalToPhysicalPoint` and `NtUserPhysicalToLogicalPoint` follow
//!   the Windows 8.1+ identity transform with HWND and writable `POINT`
//!   validation.
//! - `NtUserSetWindowCompositionAttribute` applies `WCA_NCRENDERING_POLICY` (2),
//!   `WCA_NONCLIENT_RTL_LAYOUT` (6), and `WCA_USEDARKMODECOLORS` (26) on virtual
//!   frames; unsupported attributes and native windows fail with
//!   `ERROR_NOT_SUPPORTED`.
//! - `NtUserSetWindowDisplayAffinity` supports `WDA_NONE` (0) and rejects
//!   capture-exclusion modes (`WDA_MONITOR`, `WDA_EXCLUDEFROMCAPTURE`) with
//!   `ERROR_NOT_SUPPORTED`.
//! - `NtUserGetGuiResources` reports process-local GDI/USER handle counters;
//!   `GR_GLOBAL` and cross-process handles fail with `ERROR_NOT_SUPPORTED`.
//! - `NtUserGetAutoRotationState`, `NtUserGetDisplayAutoRotationPreferences`,
//!   and `NtUserSetDisplayAutoRotationPreferences` report `AR_NOT_SUPPORTED`
//!   (plus `AR_MULTIMON` when multi-monitor) and track process-local preferences
//!   without altering host display orientation.
//! - `NtUserShutdownBlockReasonQuery`, `NtUserLockWorkStation`,
//!   `NtUserRegisterServicesProcess`, and `NtUserRegisterTasklist` act on
//!   process-local guest state and never affect the host session or power state.
//! - `NtUserChangeWindowMessageFilter` and `NtUserChangeWindowMessageFilterEx`
//!   track guest process/window UIPI allow/disallow sets and `ExtStatus`; all
//!   guest threads share a single integrity level.
//!
//! # Audited candidates intentionally kept as `wine_unavailable` stubs (17)
//! - `NtGdiCheckBitmapBits`: 8-arg `(HDC, HANDLE, ...)` GDI ICM ABI differs from
//!   9-arg `mscms!CheckBitmapBits`; `NtGdiCreateColorTransform` is unimplemented.
//! - `NtGdiColorCorrectPalette`: 6-arg `(HDC, HPALETTE, first, count,
//!   PALETTEENTRY*, Command)` ABI differs from 4-arg `gdi32!ColorCorrectPalette`.
//! - `NtGdiDeleteColorTransform`: 2-arg `(HDC, HANDLE)` GDI ICM ABI differs from
//!   1-arg `mscms!DeleteColorTransform`; distinct handle namespace.
//! - `NtGdiEnumObjects`: 4-arg buffer-filling query `(HDC, type, cjBuf, pvBuf)`
//!   differs from callback-based `gdi32!EnumObjects`.
//! - `NtUserAllowSetForegroundWindow`: `user32::misc::AllowSetForegroundWindow`
//!   is an unconditional `TRUE` stub without foreground-permission state.
//! - `NtUserDisableProcessWindowsGhosting`: Win11 returns `LOGICAL` vs `user32`
//!   `()`; `user32` tracks no ghosting state (returning `TRUE` would be a stub).
//! - `NtUserDisplayConfigSetDeviceInfo`: internal `NTSTATUS`/LUID contract not
//!   independently verified and `user32::monitor::DisplayConfigSetDeviceInfo`
//!   rejects all valid packets without LUID checks.
//! - `NtUserInitialize`: `win32k` subsystem init `(DWORD, HANDLE, HANDLE) ->
//!   NTSTATUS`, unrelated to `wminet_utils!Initialize`.
//! - `NtUserLoadKeyboardLayoutEx`: 7/8-arg `(HANDLE, offTable, ..., HKL,
//!   PCUNICODE_STRING, dwKLID, Flags)` ABI differs from 3-arg `user32` export.
//! - `NtUserRegisterLogonProcess`: Win10/11 `(ULONG ProcessId, PLUID)` differs
//!   from `user32::misc::session::RegisterLogonProcess(HANDLE, _ignored)`.
//! - `NtUserRegisterSystemThread`: Win11 1-arg `(ULONG Flags) -> LOGICAL` sets
//!   `RST_DONTATTACHQUEUE`, whereas `user32` takes 2 args, returns `()`, and
//!   ignores `flags`.
//! - `NtUserRegisterUserApiHook`: 4-`PCUNICODE_STRING` NT ABI differs from
//!   Wine's 2-arg function-table `user32::misc::api_hook::RegisterUserApiHook`.
//! - `NtUserSetDisplayConfig`: internal return/arity contract not independently
//!   verified (`phnt` contradicts itself on `NTSTATUS` vs Win32 error; `drsyscall`
//!   marks `UNKNOWN`).
//! - `NtUserSetWindowStationUser`: 4-arg `(HWINSTA, PLUID, PSID, ULONG)` ABI
//!   differs from Wine's 2-DWORD unsupported stub.
//! - `NtUserShutdownBlockReasonCreate`: NT syscall takes `(HWND, PWSTR, ULONG)`
//!   or `(HWND, PUNICODE_STRING)`, not 2-arg `(HWND, LPCWSTR)`.
//! - `NtUserSwitchToThisWindow`: Win11 returns `LOGICAL` and branches on
//!   `AltTab`; `user32::window::SwitchToThisWindow` returns `()`, skips HWND
//!   validation, and ignores `alt_tab`.
//! - `NtUserUnregisterUserApiHook`: returns `BOOL` (`FALSE` if no NT user API
//!   hook module is registered) and pairs with unimplemented
//!   `NtUserRegisterUserApiHook`, whereas `user32` returns `()`.

use super::*;

const STATUS_INVALID_HANDLE: NTSTATUS = 0xc000_0008u32 as NTSTATUS;

/// Close a physical monitor handle owned by `dxva2`.
/// Matches Microsoft Learn `DestroyPhysicalMonitorInternal` / `phnt`
/// `NtGdiDestroyPhysicalMonitor(HANDLE) -> NTSTATUS` without clobbering
/// `LastError`.
pub unsafe extern "win64" fn NtGdiDestroyPhysicalMonitor(hmonitor: HANDLE) -> NTSTATUS {
    let saved = crate::teb::last_error();
    let ok = crate::misc::dxva2::DestroyPhysicalMonitor(hmonitor);
    crate::teb::set_last_error(saved);
    if ok != FALSE {
        STATUS_SUCCESS
    } else {
        STATUS_INVALID_HANDLE
    }
}

/// 6-argument `NtUserGetAltTabInfo` syscall (`bAnsi` selects ANSI vs UTF-16
/// item text), matching ReactOS `win32ss/include/ntuser.h`,
/// `user32/windows/window.c`, and Dr. Memory `table_windows_ntuser.c`.
pub unsafe extern "win64" fn NtUserGetAltTabInfo(
    hwnd: HWND,
    item: i32,
    info: *mut u8,
    text: *mut u8,
    capacity: u32,
    ansi: BOOL,
) -> BOOL {
    if ansi != FALSE {
        crate::user32::defproc::GetAltTabInfoA(hwnd, item, info.cast(), text.cast(), capacity)
    } else {
        crate::user32::defproc::GetAltTabInfoW(hwnd, item, info.cast(), text.cast(), capacity)
    }
}

/// Check touch registration for a window, preserving `*flags` when returning
/// `FALSE` as verified on Windows 11 (`phnt/include/ntuser.h`
/// `NtUserIsTouchWindow` remarks).
pub unsafe extern "win64" fn NtUserIsTouchWindow(hwnd: HWND, flags: *mut u32) -> BOOL {
    let mut out = 0u32;
    let registered = input::IsTouchWindow(hwnd, &mut out);
    if registered == FALSE {
        return FALSE;
    }
    if !flags.is_null() {
        if !crate::user32::guest::valid(flags as usize, std::mem::size_of::<u32>(), true) {
            crate::teb::set_last_error(err::ERROR_NOACCESS);
            return FALSE;
        }
        flags.write_unaligned(out);
    }
    TRUE
}

/// Register the shell tasklist window using a full 64-bit `HWND` parameter
/// (`phnt/include/ntuser.h`, ReactOS `user32.spec`, Dr. Memory
/// `table_windows_ntuser.c`), rejecting handles outside the 32-bit HWND space
/// instead of silently truncating them.
pub unsafe extern "win64" fn NtUserRegisterTasklist(hwnd: HWND) -> BOOL {
    let Ok(h32) = u32::try_from(hwnd as usize) else {
        crate::teb::set_last_error(err::ERROR_INVALID_WINDOW_HANDLE);
        return FALSE;
    };
    u32_misc::RegisterTasklist(h32) as BOOL
}

pub use crate::user32::controls::{
    GetComboBoxInfo as NtUserGetComboBoxInfo,
    GetListBoxInfo as NtUserGetListBoxInfo,
};
pub use crate::user32::dde::ImpersonateDdeClientWindow as NtUserImpersonateDdeClientWindow;
pub use crate::user32::input::{
    GetGestureConfig as NtUserGetGestureConfig,
    GetGestureInfo as NtUserGetGestureInfo,
    GetKeyboardType as NtUserGetKeyboardType,
    GetPointerDeviceProperties as NtUserGetPointerDeviceProperties,
    GetPointerDevices as NtUserGetPointerDevices,
    GetRawPointerDeviceData as NtUserGetRawPointerDeviceData,
    GetTouchInputInfo as NtUserGetTouchInputInfo,
    InjectTouchInput as NtUserInjectTouchInput,
    LockSetForegroundWindow as NtUserLockSetForegroundWindow,
    RegisterPointerDeviceNotifications as NtUserRegisterPointerDeviceNotifications,
    RegisterTouchHitTestingWindow as NtUserRegisterTouchHitTestingWindow,
    SetGestureConfig as NtUserSetGestureConfig,
    UnloadKeyboardLayout as NtUserUnloadKeyboardLayout,
};
pub use crate::user32::meter::GetGuiResources as NtUserGetGuiResources;
pub use crate::user32::misc::{
    CalcMenuBar as NtUserCalcMenuBar,
    ChangeWindowMessageFilter as NtUserChangeWindowMessageFilter,
    ChangeWindowMessageFilterEx as NtUserChangeWindowMessageFilterEx,
    DrawCaption as NtUserDrawCaption,
    EnableNonClientDpiScaling as NtUserEnableNonClientDpiScaling,
    GetAutoRotationState as NtUserGetAutoRotationState,
    GetDisplayAutoRotationPreferences as NtUserGetDisplayAutoRotationPreferences,
    LockWorkStation as NtUserLockWorkStation,
    RegisterServicesProcess as NtUserRegisterServicesProcess,
    SetDisplayAutoRotationPreferences as NtUserSetDisplayAutoRotationPreferences,
    SetDoubleClickTime as NtUserSetDoubleClickTime,
    ShutdownBlockReasonQuery as NtUserShutdownBlockReasonQuery,
    SwapMouseButton as NtUserSwapMouseButton,
    UserHandleGrantAccess as NtUserUserHandleGrantAccess,
};
pub use crate::user32::window::{
    DeregisterShellHookWindow as NtUserDeregisterShellHookWindow,
    DrawAnimatedRects as NtUserDrawAnimatedRects,
    LogicalToPhysicalPoint as NtUserLogicalToPhysicalPoint,
    PaintDesktop as NtUserPaintDesktop,
    PhysicalToLogicalPoint as NtUserPhysicalToLogicalPoint,
    RegisterShellHookWindow as NtUserRegisterShellHookWindow,
    SetWindowCompositionAttribute as NtUserSetWindowCompositionAttribute,
    SetWindowDisplayAffinity as NtUserSetWindowDisplayAffinity,
    UpdateWindow as NtUserUpdateWindow,
    WindowFromPhysicalPoint as NtUserWindowFromPhysicalPoint,
};
