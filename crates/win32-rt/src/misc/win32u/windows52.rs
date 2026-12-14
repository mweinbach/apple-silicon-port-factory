//! Verified guest-local Win64 `win32u.dll` desktop/per-user system parameters
//! syscall (`win32u::windows52`).
//!
//! # Implemented export (1)
//! - `NtUserUpdatePerUserSystemParameters(reserved: u32, enable: BOOL) -> BOOL`:
//!   delegates directly to `user32::named_more::UpdatePerUserSystemParameters`,
//!   reloading supported guest virtual registry values under
//!   `HKCU\Control Panel\{Desktop,Keyboard,Mouse,Sound,Colors}` into USER32
//!   `SystemParametersInfo` and system color tables and synchronously
//!   broadcasting `WM_SETTINGCHANGE` (`0x001A`) to live top-level guest windows
//!   when `enable != FALSE`, while preserving `LastError`.
//!
//! # Primary factual sources
//! - ReactOS (`win32ss/include/ntuser.h`, `win32ss/user/ntuser/sysparams.c`,
//!   `win32ss/user/user32/misc/logon.c`, `sdk/include/reactos/undocuser.h`,
//!   GPL/LGPL) for `BOOL NTAPI NtUserUpdatePerUserSystemParameters(DWORD
//!   dwReserved, BOOL bEnable)` backing `user32!UpdatePerUserSystemParameters`.
//! - DynamoRIO Dr. Memory (`drsyscall/table_windows_ntuser.c`, BSD) for the
//!   cross-version 2-argument `(DWORD, BOOL) -> BOOL` Win32k syscall contract.
//! - Wine 12 (`dlls/win32u/win32u.spec`, `dlls/user32/user32.spec`,
//!   LGPL-2.1-or-later) and `db/wine12_exports.tsv` for the `-syscall`
//!   exception row.
//! - Local static PE export inspection of `reference-0yn_yhlg/win32u.dll`
//!   confirmed that none of the remaining window/menu/desktop-property or
//!   window-placement exceptions appear in that 441-export subset image (the 26
//!   overlapping `NtUser*` entries are plain syscall stubs in other groups).
//!
//! # Documented limits
//! - Partial (matching `user32!UpdatePerUserSystemParameters` in
//!   `provider_limits.tsv`): reloads only supported guest `HKCU\Control Panel`
//!   settings into in-process USER32 state and broadcasts `WM_SETTINGCHANGE`
//!   only to guest windows; zero host macOS/iOS desktop, cursor, or registry
//!   side effects.
//! - Follows the corroborated 2-argument `(DWORD dwReserved, BOOL bEnable) ->
//!   BOOL` ABI shared with `user32!UpdatePerUserSystemParameters`; does not
//!   enforce Winlogon/CSRSS session-privilege gates or reload host user hives.
//!
//! # Audited `NtUser*` window/menu/desktop property & placement exceptions skipped
//! - **Shared Win32k desktop-heap pointer/offset syscalls (no guest desktop
//!   heap):** `NtUserGetWOWClass` (`PCLS`), `NtUserMapDesktopObject` (desktop
//!   heap object pointer), `NtUserGetSysMenuOffset`,
//!   `NtUserDWP_GetEnabledPopupOffset`.
//! - **Conflicting or uncorroborated Win64 ABI / struct layouts:**
//!   `NtUserFrostCrashedWindow` (conflicting `BOOL` vs `HWND` return type across
//!   informal sources and requires a CSRSS `"Ghost"` creation thread),
//!   `NtUserGetDesktopID` (Dr. Memory marks `UNKNOWN`/`DRSYS_TYPE_UNKNOWN`; 4- vs
//!   8-byte out-buffer width and `BOOL` vs `NTSTATUS` return unverified),
//!   `NtUserGetWindowCompositionInfo` (version-dependent `WINDOWCOMPOSITIONINFO`
//!   byte size and bitfield layout unverified; `NtUserGet/SetWindowCompositionAttribute`
//!   are already implemented), `NtUserMNDragOver` (`MNDRAGOVERINFO` Win64 struct
//!   layout and `MNGOF_*` contract unverified; ReactOS/Dr. Memory treat both
//!   args as opaque `DWORD`s), `NtUserResolveDesktopForWOW` (canonical in-out
//!   `UNICODE_STRING` rewrite format and status precedence uncorroborated in
//!   SDK/ReactOS/Dr. Memory), `NtUserSetWindowShowState` (conflicting 4-arg
//!   `phnt` vs 2-arg Dr. Memory), `NtUserSetCoveredWindowStates`,
//!   `NtUserRaiseLowerShellWindow`, `NtUserShellSetWindowPos`,
//!   `NtUserShellMigrateWindow`, `NtUserGetCurrentDpiInfoForWindow`,
//!   `NtUserUpdateWindowTrackingInfo`, `NtUserGetWindowTrackInfoAsync`,
//!   `NtUserEnableWindowResizeOptimization`, `NtUserSetWindowArrangement`,
//!   `NtUserRegisterWindowArrangementCallout`, `NtUserSuppressWindowActions`,
//!   `NtUserGetSuppressedWindowActions`, `NtUserRequestMoveSizeOperation`,
//!   `NtUserInternalStartMoveSize`, `NtUserCreateWindowGroup`,
//!   `NtUserDeleteWindowGroup`, `NtUserSetWindowGroup`,
//!   `NtUserGetWindowGroupId`, `NtUserEnableWindowGroupPolicy`,
//!   `NtUserCreateBaseWindow`, `NtUserGetMinuserIdForBaseWindow`,
//!   `NtUserGetSharedWindowData`, `NtUserSetSharedWindowData`,
//!   `NtUserHwndQueryRedirectionInfo`, `NtUserHwndSetRedirectionInfo`,
//!   `NtUserAddVisualIdentifier`, `NtUserRemoveVisualIdentifier`,
//!   `NtUserMapPointsByVisualIdentifier`, `NtUserSetWindowCompositionTransition`,
//!   `NtUserDwmWindowNotificationsEnabled`, `NtUserDeferredDesktopRotation`,
//!   `NtUserGetDesktopVisualTransform`, `NtUserSetDesktopColorTransform`,
//!   `NtUserSetDesktopVisualInputSink`, `NtUserSetWatermarkStrings`,
//!   `NtUserUpdateDefaultDesktopThumbnail`, `NtUserRegisterForCustomDockTargets`,
//!   `NtUserSetUserObjectCapability`, `NtUserSetWindowMessageCapability`,
//!   `NtUserNotifyOverlayWindow`, `NtUserSetCancelRotationDelayHintWindow`,
//!   `NtUserDisableImmersiveOwner`, `NtUserDisableProcessWindowFiltering`,
//!   `NtUserSetBridgeWindowChild`, `NtUserSetCoreWindow`,
//!   `NtUserSetCoreWindowPartner`.
//! - **Privilege-gated / failure-only without shell, IAM, UIAccess, DWM, or
//!   Winlogon context:** `NtUserSetWindowStationUser` (also explicitly asserted
//!   as a rejected wine stub in `win32u::tests::verified`),
//!   `NtUserEnableShellWindowManagementBehavior`,
//!   `NtUserEnableWindowShellWindowManagementBehavior`,
//!   `NtUserSetSystemContentRects`, `NtUserSetProcessUIAccessZorder`,
//!   `NtUserSignalRedirectionStartComplete`,
//!   `NtUserWaitForRedirectionStartComplete`.

use crate::types::BOOL;
use crate::user32::named_more;

/// Reloads per-user guest registry settings (`HKCU\Control Panel\{Desktop,
/// Keyboard,Mouse,Sound,Colors}`) into USER32 `SystemParametersInfo` / system
/// colors when `enable != FALSE` and synchronously broadcasts
/// `WM_SETTINGCHANGE` (`0x001A`) to live top-level guest windows, preserving
/// `LastError` (ReactOS `win32ss/include/ntuser.h`, `sysparams.c`, `logon.c`;
/// Dr. Memory `drsyscall/table_windows_ntuser.c`).
pub unsafe extern "win64" fn NtUserUpdatePerUserSystemParameters(
    reserved: u32,
    enable: BOOL,
) -> BOOL {
    named_more::UpdatePerUserSystemParameters(reserved, enable)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advapi32::{
        RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegQueryValueExW, RegSetValueExW,
    };
    use crate::teb;
    use crate::types::{err, FALSE, HANDLE, HWND, LPCWSTR, TRUE};
    use crate::user32::{
        class, cursor, defproc, misc, register_typed_host_wndproc, window, ws, LPARAM, LRESULT,
        WPARAM,
    };
    use std::ptr::{null, null_mut};
    use std::sync::atomic::{AtomicU32, Ordering};

    const HKEY_CURRENT_USER: HANDLE = 0x8000_0001usize as HANDLE;
    const KEY_READ: u32 = 0x0002_0019;
    const KEY_WRITE: u32 = 0x0002_0006;
    const REG_SZ: u32 = 1;
    const WM_SETTINGCHANGE: u32 = 0x001A;
    const COLOR_WINDOW: i32 = 5;
    const IDC_ARROW: usize = 32512;
    const WS_OVERLAPPEDWINDOW: u32 =
        ws::CAPTION | ws::SYSMENU | ws::THICKFRAME | ws::MINIMIZEBOX | ws::MAXIMIZEBOX;

    const SPI_GETWHEELSCROLLLINES: u32 = 0x0068;
    const SPI_SETWHEELSCROLLLINES: u32 = 0x0069;
    const SPI_GETMOUSESPEED: u32 = 0x0070;
    const SPI_SETMOUSESPEED: u32 = 0x0071;

    static SETTING_CHANGE_COUNT: AtomicU32 = AtomicU32::new(0);

    unsafe extern "win64" fn setting_watch_wndproc(
        hwnd: HWND,
        msg: u32,
        wp: WPARAM,
        lp: LPARAM,
    ) -> LRESULT {
        if msg == WM_SETTINGCHANGE {
            SETTING_CHANGE_COUNT.fetch_add(1, Ordering::Relaxed);
            return 0;
        }
        defproc::DefWindowProcW(hwnd, msg, wp, lp)
    }

    fn wide_z(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    struct SavedRegValue {
        hkey: HANDLE,
        name: Vec<u16>,
        prev: Option<(u32, Vec<u8>)>,
    }

    impl SavedRegValue {
        unsafe fn open_and_set_sz(subkey: &str, value_name: &str, value: &str) -> Self {
            let sub = wide_z(subkey);
            let name = wide_z(value_name);
            let mut hkey: HANDLE = null_mut();
            assert_eq!(
                RegCreateKeyExW(
                    HKEY_CURRENT_USER,
                    sub.as_ptr(),
                    0,
                    null_mut(),
                    0,
                    KEY_READ | KEY_WRITE,
                    null_mut(),
                    &mut hkey,
                    null_mut(),
                ),
                err::ERROR_SUCCESS
            );
            assert!(!hkey.is_null());

            let mut ty = 0u32;
            let mut len = 0u32;
            let prev = if RegQueryValueExW(
                hkey,
                name.as_ptr(),
                null_mut(),
                &mut ty,
                null_mut(),
                &mut len,
            ) == err::ERROR_SUCCESS
            {
                let mut buf = vec![0u8; len as usize];
                let mut cap = len;
                if RegQueryValueExW(
                    hkey,
                    name.as_ptr(),
                    null_mut(),
                    &mut ty,
                    buf.as_mut_ptr(),
                    &mut cap,
                ) == err::ERROR_SUCCESS
                {
                    buf.truncate(cap as usize);
                    Some((ty, buf))
                } else {
                    None
                }
            } else {
                None
            };

            let saved = Self { hkey, name, prev };
            saved.set_sz(value);
            saved
        }

        unsafe fn set_sz(&self, value: &str) {
            let wide = wide_z(value);
            assert_eq!(
                RegSetValueExW(
                    self.hkey,
                    self.name.as_ptr(),
                    0,
                    REG_SZ,
                    wide.as_ptr().cast::<u8>(),
                    (wide.len() * 2) as u32,
                ),
                err::ERROR_SUCCESS
            );
        }
    }

    impl Drop for SavedRegValue {
        fn drop(&mut self) {
            unsafe {
                if let Some((ty, ref data)) = self.prev {
                    let _ = RegSetValueExW(
                        self.hkey,
                        self.name.as_ptr(),
                        0,
                        ty,
                        data.as_ptr(),
                        data.len() as u32,
                    );
                } else {
                    let _ = RegDeleteValueW(self.hkey, self.name.as_ptr());
                }
                let _ = RegCloseKey(self.hkey);
            }
        }
    }

    #[test]
    fn update_per_user_system_parameters_reloads_registry_broadcasts_and_honors_enable_flag() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let cls = wide_z("Win32uWindows52UpdatePerUserCls");
            let wndproc = register_typed_host_wndproc(setting_watch_wndproc);
            let wc = class::WNDCLASSEX {
                cb_size: std::mem::size_of::<class::WNDCLASSEX>() as u32,
                style: 0,
                wndproc,
                cls_extra: 0,
                wnd_extra: 0,
                instance: 0,
                icon: 0,
                cursor: cursor::LoadCursorW(null_mut(), IDC_ARROW as LPCWSTR),
                background: 0,
                menu_name: 0,
                class_name: cls.as_ptr() as usize,
                icon_sm: 0,
            };
            let _ = class::RegisterClassExW(&wc);
            let hwnd = window::CreateWindowExW(
                0,
                cls.as_ptr(),
                null(),
                WS_OVERLAPPEDWINDOW | ws::VISIBLE,
                16,
                24,
                200,
                120,
                null_mut(),
                0,
                null_mut(),
                null_mut(),
            );
            assert!(!hwnd.is_null());

            let mut prev_lines = 0u32;
            let mut prev_mouse = 0u32;
            assert_eq!(
                misc::SystemParametersInfoW(
                    SPI_GETWHEELSCROLLLINES,
                    0,
                    (&raw mut prev_lines).cast::<u8>(),
                    0,
                ),
                TRUE
            );
            assert_eq!(
                misc::SystemParametersInfoW(
                    SPI_GETMOUSESPEED,
                    0,
                    (&raw mut prev_mouse).cast::<u8>(),
                    0,
                ),
                TRUE
            );
            let prev_window_color = misc::GetSysColor(COLOR_WINDOW);

            {
                let wheel_reg =
                    SavedRegValue::open_and_set_sz("Control Panel\\Desktop", "WheelScrollLines", "9");
                let _mouse_reg =
                    SavedRegValue::open_and_set_sz("Control Panel\\Mouse", "MouseSensitivity", "14");
                let _color_reg =
                    SavedRegValue::open_and_set_sz("Control Panel\\Colors", "Window", "18 52 86");

                // 1. enable == TRUE reloads HKCU settings, broadcasts WM_SETTINGCHANGE,
                //    and preserves LastError.
                SETTING_CHANGE_COUNT.store(0, Ordering::Relaxed);
                teb::set_last_error(0x2468);
                assert_eq!(NtUserUpdatePerUserSystemParameters(0, TRUE), TRUE);
                assert_eq!(teb::last_error(), 0x2468);

                let mut got_lines = 0u32;
                let mut got_mouse = 0u32;
                assert_eq!(
                    misc::SystemParametersInfoW(
                        SPI_GETWHEELSCROLLLINES,
                        0,
                        (&raw mut got_lines).cast::<u8>(),
                        0,
                    ),
                    TRUE
                );
                assert_eq!(
                    misc::SystemParametersInfoW(
                        SPI_GETMOUSESPEED,
                        0,
                        (&raw mut got_mouse).cast::<u8>(),
                        0,
                    ),
                    TRUE
                );
                assert_eq!(got_lines, 9);
                assert_eq!(got_mouse, 14);
                assert_eq!(misc::GetSysColor(COLOR_WINDOW), 0x0056_3412);
                let after_first = SETTING_CHANGE_COUNT.load(Ordering::Relaxed);
                assert!(after_first >= 1);

                // 2. enable == FALSE leaves live settings untouched, skips broadcast,
                //    and preserves LastError.
                wheel_reg.set_sz("4");
                teb::set_last_error(0x1357);
                assert_eq!(NtUserUpdatePerUserSystemParameters(0, FALSE), TRUE);
                assert_eq!(teb::last_error(), 0x1357);

                let mut unchanged_lines = 0u32;
                assert_eq!(
                    misc::SystemParametersInfoW(
                        SPI_GETWHEELSCROLLLINES,
                        0,
                        (&raw mut unchanged_lines).cast::<u8>(),
                        0,
                    ),
                    TRUE
                );
                assert_eq!(unchanged_lines, 9);
                assert_eq!(SETTING_CHANGE_COUNT.load(Ordering::Relaxed), after_first);

                // 3. Non-zero reserved with enable == TRUE still reloads and broadcasts.
                teb::set_last_error(0x5A5A);
                assert_eq!(NtUserUpdatePerUserSystemParameters(1, TRUE), TRUE);
                assert_eq!(teb::last_error(), 0x5A5A);

                let mut updated_lines = 0u32;
                assert_eq!(
                    misc::SystemParametersInfoW(
                        SPI_GETWHEELSCROLLLINES,
                        0,
                        (&raw mut updated_lines).cast::<u8>(),
                        0,
                    ),
                    TRUE
                );
                assert_eq!(updated_lines, 4);
                assert!(SETTING_CHANGE_COUNT.load(Ordering::Relaxed) > after_first);
            }

            // Restore prior USER32 settings and tear down test window/class.
            let _ = misc::SystemParametersInfoW(SPI_SETWHEELSCROLLLINES, prev_lines, null_mut(), 0);
            let _ = misc::SystemParametersInfoW(
                SPI_SETMOUSESPEED,
                0,
                prev_mouse as usize as *mut u8,
                0,
            );
            let _ = misc::SetSysColors(1, &COLOR_WINDOW, &prev_window_color);
            assert_eq!(window::DestroyWindow(hwnd), TRUE);
            let _ = class::UnregisterClassW(cls.as_ptr(), null_mut());
        }
    }
}
