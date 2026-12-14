//! Guest window state, shell associations and Win10 20H1 SFI dispatch.
//! ABI and flag values: winsiderss/phnt ntuser.h, System Informer ntuser.h.
//! See also ReactOS simplecall.c and Dr. Memory table_windows_ntusercall.c.
use crate::types::*;
use crate::user32::{e, guest, window};
use std::collections::HashMap;
use std::ptr::null_mut;
use std::sync::{Mutex, OnceLock};

const STATUS_SUCCESS: NTSTATUS = 0;
const STATUS_ACCESS_VIOLATION: NTSTATUS = 0xc000_0005u32 as NTSTATUS;
const STATUS_INVALID_CID: NTSTATUS = 0xc000_000bu32 as NTSTATUS;
const STATUS_INVALID_PARAMETER: NTSTATUS = 0xc000_000du32 as NTSTATUS;

// System Informer phnt/include/ntuser.h: PLUID, not a by-value identifier.
// The session belongs to the primary token even under thread impersonation.
pub unsafe extern "win64" fn NtUserTestForInteractiveUser(id: *const u64) -> NTSTATUS {
    if !guest::valid(id as usize, 8, false) {
        return STATUS_ACCESS_VIOLATION;
    }
    let requested = id.read_unaligned();
    match crate::misc::secur32::guest_logon_session() {
        Some((auth, session)) if auth == requested
            && session == crate::kernel32::process::WTSGetActiveConsoleSessionId() => STATUS_SUCCESS,
        _ => crate::ntdll::STATUS_ACCESS_DENIED,
    }
}

// WINSTATIONINFO has two fixed WCHAR[10] buffers (phnt ntuser.h).
// The guest console has no redirected audio driver.
pub unsafe extern "win64" fn NtUserGetWinStationInfo(out: *mut u16) -> BOOL {
    if !guest::valid(out as usize, 40, true) {
        return fail_bool(err::ERROR_NOACCESS);
    }
    if !crate::user32::misc::station::on_interactive_station() {
        return fail_bool(err::ERROR_ACCESS_DENIED);
    }
    let mut info = [0u16; 20];
    for (slot, value) in info.iter_mut().zip("Console".encode_utf16()) {
        *slot = value;
    }
    out.cast::<[u16; 20]>().write_unaligned(info);
    TRUE
}

// All window objects in this registry are owned by the guest process.
pub unsafe extern "win64" fn NtUserDwmValidateWindow(hwnd: HWND, pid: i32) -> BOOL {
    (pid as u32 == crate::kernel32::process::GetCurrentProcessId()
        && crate::misc::dwmapi::live_window(hwnd).is_some()) as BOOL
}

// Verified user-mutable window state flags (`phnt/include/ntuser.h`).
// High byte selects the byte offset in `(state, state2, exstyle, style)`:
//   0x04..=0x07 -> state2 (no WinData consumer)
//   0x08..=0x0B -> exstyle (WinData.exstyle)
//   0x0C..=0x0F -> style (WinData.style)
// Low byte is the bitmask within that byte.
const WFWIN40COMPAT: u32 = 0x0502;
const WFNOANIMATE: u32 = 0x0710;

const WEFWINDOWEDGE: u32 = 0x0901;
const WEFCLIENTEDGE: u32 = 0x0902;
const WEFSTATICEDGE: u32 = 0x0A02;

const BFRIGHTBUTTON: u32 = 0x0C20; // also DFLOCALEDIT, CBFOWNERDRAWVAR, EFPASSWORD, SFWIDELINESPACING
const BFRIGHT: u32 = 0x0D02; // also CBFHASSTRINGS, EFCOMBOBOX, SFCENTERIMAGE
const BFBOTTOM: u32 = 0x0D08; // also CBFDISABLENOSCROLL, EFREADONLY, SFREALSIZEIMAGE
const WFMAXBOX: u32 = 0x0E01; // also WFTABSTOP
const WFSYSMENU: u32 = 0x0E08;
const WFHSCROLL: u32 = 0x0E10;
const WFVSCROLL: u32 = 0x0E20;
const WFBORDER: u32 = 0x0E80;
const WFCLIPCHILDREN: u32 = 0x0F02;

// Verified Win10 20H1+ `SFI_*` dispatch indices (`phnt/include/ntuser.h`).
const SFI_INITTHREADCOREMESSAGINGIOCP: u32 = 90;
const SFI_SCHEDULEDISPATCHNOTIFICATION: u32 = 91;
const SFI_SETPROGMANWINDOW: u32 = 92;
const SFI_SETTASKMANWINDOW: u32 = 93;

const SFI_ARRANGEICONICWINDOWS: u32 = 105;
const SFI_DRAWMENUBAR: u32 = 106;
const SFI_CHECKIMESHOWSTATUSINTHREAD: u32 = 107;
const SFI_GETSYSMENUOFFSET: u32 = 108;
const SFI_REDRAWFRAME: u32 = 109;
const SFI_REDRAWFRAMEANDHOOK: u32 = 110;
const SFI_SETDIALOGSYSTEMMENU: u32 = 111;
const SFI_SETFOREGROUNDWINDOW: u32 = 112;
const SFI_SETSYSMENU: u32 = 113;
const SFI_UPDATECLIENTRECT: u32 = 114;
const SFI_UPDATEWINDOW: u32 = 115;
const SFI_SETCANCELROTATIONDELAYHINTWINDOW: u32 = 116;
const SFI_GETWINDOWTRACKINFOASYNC: u32 = 117;

const SFI_BROADCASTIMESHOWSTATUSCHANGE: u32 = 118;
const SFI_SETMODERNAPPWINDOW: u32 = 119;
const SFI_REDRAWTITLE: u32 = 120;
const SFI_SHOWOWNEDPOPUPS: u32 = 121;
const SFI_SWITCHTOTHISWINDOW: u32 = 122;
const SFI_UPDATEWINDOWS: u32 = 123;
const SFI_VALIDATERGN: u32 = 124;
const SFI_ENABLEWINDOW: u32 = 125;

fn fail_bool(code: u32) -> BOOL {
    crate::teb::set_last_error(code);
    FALSE
}

fn fail_usize(code: u32) -> usize {
    crate::teb::set_last_error(code);
    0
}

enum WindowStateTarget {
    ExStyle(u32),
    Style(u32),
}

fn decode_window_state_flag(flag: u32) -> Result<WindowStateTarget, u32> {
    match flag {
        WEFWINDOWEDGE | WEFCLIENTEDGE | WEFSTATICEDGE => {
            let byte_off = ((flag >> 8) & 0xFF) - 0x08;
            let bit = (flag & 0xFF) << (byte_off * 8);
            Ok(WindowStateTarget::ExStyle(bit))
        }
        BFRIGHTBUTTON | BFRIGHT | BFBOTTOM | WFMAXBOX | WFSYSMENU | WFHSCROLL | WFVSCROLL
        | WFBORDER | WFCLIPCHILDREN => {
            let byte_off = ((flag >> 8) & 0xFF) - 0x0C;
            let bit = (flag & 0xFF) << (byte_off * 8);
            Ok(WindowStateTarget::Style(bit))
        }
        WFWIN40COMPAT | WFNOANIMATE => Err(err::ERROR_NOT_SUPPORTED),
        _ => Err(err::ERROR_INVALID_PARAMETER),
    }
}

unsafe fn mutate_window_state(hwnd: HWND, flag: u32, set: bool) -> BOOL {
    let Some(w) = window::get(hwnd as usize) else {
        return fail_bool(e::INVALID_WINDOW_HANDLE);
    };
    let target = match decode_window_state_flag(flag) {
        Ok(t) => t,
        Err(code) => return fail_bool(code),
    };
    let mut data = w.data();
    if data.destroying {
        return fail_bool(e::INVALID_WINDOW_HANDLE);
    }
    match target {
        WindowStateTarget::ExStyle(bit) => {
            let old = data.exstyle;
            if set {
                data.exstyle |= bit;
            } else {
                data.exstyle &= !bit;
            }
            if data.exstyle != old {
                data.style_dirty = true;
            }
        }
        WindowStateTarget::Style(bit) => {
            let old = data.style;
            if set {
                data.style |= bit;
            } else {
                data.style &= !bit;
            }
            if data.style != old {
                data.style_dirty = true;
            }
        }
    }
    TRUE
}

// ===========================================================================
// Window State (NtUserSetWindowState / NtUserClearWindowState)
// ===========================================================================

/// Sets a verified user-mutable `WF*`/`WEF*`/`BF*`/`DF*`/`CBF*`/`EF*`/`SF*`
/// style or extended-style flag directly on `hwnd` without sending
/// `WM_STYLECHANGING` (`phnt/include/ntuser.h` `SFI_SETWINDOWSTATE`, ReactOS
/// `simplecall.c`, Dr. Memory).
pub unsafe extern "win64" fn NtUserSetWindowState(hwnd: HWND, flag: u32) -> BOOL {
    mutate_window_state(hwnd, flag, true)
}

/// Clears a verified user-mutable `WF*`/`WEF*`/`BF*`/`DF*`/`CBF*`/`EF*`/`SF*`
/// style or extended-style flag directly on `hwnd` without sending
/// `WM_STYLECHANGING` (`phnt/include/ntuser.h` `SFI_CLEARWINDOWSTATE`, ReactOS
/// `simplecall.c`, Dr. Memory).
pub unsafe extern "win64" fn NtUserClearWindowState(hwnd: HWND, flag: u32) -> BOOL {
    mutate_window_state(hwnd, flag, false)
}

// ===========================================================================
// Modern App Window Pairing (NtUserGetModernAppWindow / NtUserSetModernAppWindow)
// ===========================================================================

fn modern_app_table() -> &'static Mutex<HashMap<usize, usize>> {
    static TABLE: OnceLock<Mutex<HashMap<usize, usize>>> = OnceLock::new();
    TABLE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn prune_dead_modern_apps(map: &mut HashMap<usize, usize>) {
    map.retain(|&frame, app| window::exists(frame) && window::exists(*app));
}

/// Associates or clears (`app == NULL`) the modern app window hosted by
/// `shell_frame` (`phnt/include/ntuser.h` `SFI_SETMODERNAPPWINDOW`, Dr. Memory).
pub unsafe extern "win64" fn NtUserSetModernAppWindow(shell_frame: HWND, app: HWND) -> BOOL {
    let frame = shell_frame as usize;
    if !window::exists(frame) {
        return fail_bool(e::INVALID_WINDOW_HANDLE);
    }
    let target = app as usize;
    if target == 0 {
        let mut map = modern_app_table().lock().unwrap_or_else(|e| e.into_inner());
        prune_dead_modern_apps(&mut map);
        map.remove(&frame);
        return TRUE;
    }
    if !window::exists(target) {
        return fail_bool(e::INVALID_WINDOW_HANDLE);
    }
    if target == frame {
        return fail_bool(err::ERROR_INVALID_PARAMETER);
    }
    let mut map = modern_app_table().lock().unwrap_or_else(|e| e.into_inner());
    prune_dead_modern_apps(&mut map);
    map.insert(frame, target);
    TRUE
}

/// Retrieves the live modern app window associated with `shell_frame`, or null
/// if none (`phnt/include/ntuser.h` `SFI_GETMODERNAPPWINDOW`).
pub unsafe extern "win64" fn NtUserGetModernAppWindow(shell_frame: HWND) -> HWND {
    let frame = shell_frame as usize;
    if !window::exists(frame) {
        crate::teb::set_last_error(e::INVALID_WINDOW_HANDLE);
        return null_mut();
    }
    let mut map = modern_app_table().lock().unwrap_or_else(|e| e.into_inner());
    prune_dead_modern_apps(&mut map);
    map.get(&frame).copied().unwrap_or(0) as HWND
}

// ===========================================================================
// Sibling Frost Window Registration (NtUserRegisterSiblingFrostWindow)
// ===========================================================================

/// Pairs a sibling frost window `hwnd_frost` with `hwnd` in the shared guest
/// desktop ghost/hung window table, respecting
/// `NtUserDisableProcessWindowsGhosting` (`phnt/include/ntuser.h`
/// `SFI_REGISTERSIBLINGFROSTWINDOW`, ReactOS `ntuser.h`, Dr. Memory).
pub unsafe extern "win64" fn NtUserRegisterSiblingFrostWindow(
    hwnd_frost: HWND,
    hwnd: HWND,
) -> BOOL {
    window::register_ghost_window(hwnd_frost, hwnd)
}

// ===========================================================================
// UIPI Integrity Level Access Check (NtUserCheckAccessForIntegrityLevel)
// ===========================================================================

/// Checks UIPI window-message access between `pid_first` and `pid_second` and
/// writes the boolean verdict to `granted_access` (`phnt/include/ntuser.h`,
/// Dr. Memory).
///
/// Partial: single-process guest runtime where all guest threads share one
/// integrity level; zero or foreign PIDs fail with `STATUS_INVALID_CID`.
pub unsafe extern "win64" fn NtUserCheckAccessForIntegrityLevel(
    pid_first: u32,
    pid_second: u32,
    granted_access: *mut BOOLEAN,
) -> NTSTATUS {
    if granted_access.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    if !guest::valid(granted_access as usize, 1, true) {
        return STATUS_ACCESS_VIOLATION;
    }
    let cur_pid = crate::kernel32::process::GetCurrentProcessId();
    if pid_first == 0 || pid_second == 0 || pid_first != cur_pid || pid_second != cur_pid {
        return STATUS_INVALID_CID;
    }
    granted_access.write_unaligned(1);
    STATUS_SUCCESS
}

// ===========================================================================
// Win10 20H1+ `NtUserCallHwnd*` Dispatchers (6 syscalls)
// ===========================================================================

/// Dispatches optional-HWND Win10 `SFI_*` shell manager routines
/// (`SFI_SETPROGMANWINDOW`, `SFI_SETTASKMANWINDOW`) (`phnt/include/ntuser.h`,
/// ReactOS `simplecall.c`, Dr. Memory).
pub unsafe extern "win64" fn NtUserCallHwndOpt(hwnd: HWND, xpfn_proc: u32) -> usize {
    match xpfn_proc {
        SFI_SETPROGMANWINDOW => super::NtUserSetProgmanWindow(hwnd) as usize,
        SFI_SETTASKMANWINDOW => super::NtUserSetTaskmanWindow(hwnd) as usize,
        _ => fail_usize(err::ERROR_INVALID_PARAMETER),
    }
}

/// Safe-allowlist Win10 RS5+ `NtUserCallHwnd` dispatcher (`phnt/include/ntuser.h`).
pub unsafe extern "win64" fn NtUserCallHwndSafe(hwnd: HWND, xpfn_proc: u32) -> usize {
    if !window::exists(hwnd as usize) {
        return fail_usize(e::INVALID_WINDOW_HANDLE);
    }
    match xpfn_proc {
        SFI_SCHEDULEDISPATCHNOTIFICATION => super::NtUserScheduleDispatchNotification(hwnd) as usize,
        SFI_INITTHREADCOREMESSAGINGIOCP => super::NtUserInitThreadCoreMessagingIocp(hwnd) as usize,
        _ => fail_usize(err::ERROR_INVALID_PARAMETER),
    }
}

/// Locked-HWND Win10 20H1+ `SFI_*` dispatcher (`phnt/include/ntuser.h`,
/// ReactOS `simplecall.c`, Dr. Memory).
pub unsafe extern "win64" fn NtUserCallHwndLock(hwnd: HWND, xpfn_proc: u32) -> usize {
    let h = hwnd as usize;
    if !window::exists(h) && !(xpfn_proc == SFI_ARRANGEICONICWINDOWS && h == window::DESKTOP_HWND) {
        return fail_usize(e::INVALID_WINDOW_HANDLE);
    }
    match xpfn_proc {
        SFI_ARRANGEICONICWINDOWS => super::NtUserArrangeIconicWindows(hwnd) as usize,
        SFI_DRAWMENUBAR => super::NtUserDrawMenuBar(hwnd) as usize,
        SFI_CHECKIMESHOWSTATUSINTHREAD => super::NtUserCheckImeShowStatusInThread(hwnd) as usize,
        SFI_REDRAWFRAME => super::NtUserRedrawFrame(hwnd) as usize,
        SFI_REDRAWFRAMEANDHOOK => super::NtUserRedrawFrameAndHook(hwnd) as usize,
        SFI_SETDIALOGSYSTEMMENU => super::NtUserSetDialogSystemMenu(hwnd) as usize,
        SFI_SETFOREGROUNDWINDOW => super::NtUserSetForegroundWindow(hwnd) as usize,
        SFI_SETSYSMENU => super::NtUserSetSysMenu(hwnd) as usize,
        SFI_UPDATECLIENTRECT => super::NtUserUpdateClientRect(hwnd) as usize,
        SFI_UPDATEWINDOW => super::NtUserUpdateWindow(hwnd) as usize,
        SFI_GETSYSMENUOFFSET
        | SFI_SETCANCELROTATIONDELAYHINTWINDOW
        | SFI_GETWINDOWTRACKINFOASYNC => fail_usize(err::ERROR_NOT_SUPPORTED),
        _ => fail_usize(err::ERROR_INVALID_PARAMETER),
    }
}

/// Safe-allowlist Win10 RS5+ `NtUserCallHwndLock` dispatcher
/// (`phnt/include/ntuser.h`).
pub unsafe extern "win64" fn NtUserCallHwndLockSafe(hwnd: HWND, xpfn_proc: u32) -> usize {
    if !window::exists(hwnd as usize) {
        return fail_usize(e::INVALID_WINDOW_HANDLE);
    }
    match xpfn_proc {
        SFI_CHECKIMESHOWSTATUSINTHREAD => super::NtUserCheckImeShowStatusInThread(hwnd) as usize,
        _ => fail_usize(err::ERROR_INVALID_PARAMETER),
    }
}

/// Locked-HWND-with-param Win10 20H1+ `SFI_*` dispatcher
/// (`phnt/include/ntuser.h`, ReactOS `simplecall.c`, Dr. Memory).
pub unsafe extern "win64" fn NtUserCallHwndParamLock(
    hwnd: HWND,
    param: usize,
    xpfn_proc: u32,
) -> usize {
    let h = hwnd as usize;
    if !window::exists(h) && !(xpfn_proc == SFI_UPDATEWINDOWS && h == window::DESKTOP_HWND) {
        return fail_usize(e::INVALID_WINDOW_HANDLE);
    }
    match xpfn_proc {
        SFI_BROADCASTIMESHOWSTATUSCHANGE => {
            super::NtUserBroadcastImeShowStatusChange(hwnd, param as BOOL) as usize
        }
        SFI_SETMODERNAPPWINDOW => NtUserSetModernAppWindow(hwnd, param as HWND) as usize,
        SFI_REDRAWTITLE => super::NtUserRedrawTitle(hwnd, param as u32) as usize,
        SFI_SHOWOWNEDPOPUPS => super::NtUserShowOwnedPopups(hwnd, param as BOOL) as usize,
        SFI_SWITCHTOTHISWINDOW => super::NtUserSwitchToThisWindow(hwnd, param as BOOL) as usize,
        SFI_UPDATEWINDOWS => super::NtUserUpdateWindows(hwnd, param) as usize,
        SFI_VALIDATERGN => super::NtUserValidateRgn(hwnd, param) as usize,
        SFI_ENABLEWINDOW => super::NtUserEnableWindow(hwnd, param as BOOL) as usize,
        _ => fail_usize(err::ERROR_INVALID_PARAMETER),
    }
}

/// Safe-allowlist Win10 RS5+ `NtUserCallHwndParamLock` dispatcher
/// (`phnt/include/ntuser.h`).
pub unsafe extern "win64" fn NtUserCallHwndParamLockSafe(
    hwnd: HWND,
    param: usize,
    xpfn_proc: u32,
) -> usize {
    if !window::exists(hwnd as usize) {
        return fail_usize(e::INVALID_WINDOW_HANDLE);
    }
    match xpfn_proc {
        SFI_ENABLEWINDOW => super::NtUserEnableWindow(hwnd, param as BOOL) as usize,
        _ => fail_usize(err::ERROR_INVALID_PARAMETER),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::user32::{
        class, cursor, misc as u32_misc, register_typed_host_wndproc, ws, LPARAM, LRESULT,
        WNDPROC_HANDLE_DEF_WINDOW_W, WPARAM,
    };
    use std::ptr::null;
    use std::sync::atomic::{AtomicU32, Ordering};

    const WS_OVERLAPPEDWINDOW: u32 =
        ws::CAPTION | ws::SYSMENU | ws::THICKFRAME | ws::MINIMIZEBOX | ws::MAXIMIZEBOX;
    const WS_CLIPCHILDREN: u32 = 0x0200_0000;
    const WS_EX_WINDOWEDGE: u32 = 0x0000_0100;
    const WS_EX_CLIENTEDGE: u32 = 0x0000_0200;
    const WS_EX_STATICEDGE: u32 = 0x0002_0000;
    const WM_IME_NOTIFY: u32 = 0x0282;
    static IME_NOTIFIES: AtomicU32 = AtomicU32::new(0);

    unsafe extern "win64" fn test_wndproc(
        hwnd: HWND,
        msg: u32,
        wp: WPARAM,
        lp: LPARAM,
    ) -> LRESULT {
        if msg == WM_IME_NOTIFY {
            IME_NOTIFIES.fetch_add(1, Ordering::Relaxed);
            return 0;
        }
        crate::user32::defproc::DefWindowProcW(hwnd, msg, wp, lp)
    }

    fn wide_z(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    unsafe fn make_window(name: &str, style: u32, parent: HWND, wndproc: usize) -> HWND {
        let cls = wide_z(name);
        let wc = class::WNDCLASSEX {
            cb_size: std::mem::size_of::<class::WNDCLASSEX>() as u32,
            style: 0,
            wndproc,
            cls_extra: 0,
            wnd_extra: 0,
            instance: 0,
            icon: 0,
            cursor: cursor::LoadCursorW(null_mut(), 32512 as LPCWSTR),
            background: 0,
            menu_name: 0,
            class_name: cls.as_ptr() as usize,
            icon_sm: 0,
        };
        let _ = class::RegisterClassExW(&wc);
        window::CreateWindowExW(
            0,
            cls.as_ptr(),
            null(),
            style,
            10,
            10,
            160,
            120,
            parent,
            0,
            null_mut(),
            null_mut(),
        )
    }

    #[test]
    fn window_state_mutates_style_exstyle_and_rejects_invalid_flags() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let hwnd = make_window(
                "wm_state_cls",
                WS_OVERLAPPEDWINDOW,
                null_mut(),
                WNDPROC_HANDLE_DEF_WINDOW_W,
            );
            assert!(!hwnd.is_null());

            // Negative: invalid HWND, disallowed flags, unsupported state2 flags.
            assert_eq!(NtUserSetWindowState(null_mut(), WFVSCROLL), FALSE);
            assert_eq!(crate::teb::last_error(), e::INVALID_WINDOW_HANDLE);
            assert_eq!(NtUserClearWindowState(0xDEADusize as HWND, WFVSCROLL), FALSE);
            assert_eq!(crate::teb::last_error(), e::INVALID_WINDOW_HANDLE);

            assert_eq!(NtUserSetWindowState(hwnd, 0), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(NtUserClearWindowState(hwnd, 0x0001), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(NtUserSetWindowState(hwnd, 0x1_0E20), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);

            assert_eq!(NtUserSetWindowState(hwnd, WFWIN40COMPAT), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_NOT_SUPPORTED);
            assert_eq!(NtUserClearWindowState(hwnd, WFNOANIMATE), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_NOT_SUPPORTED);

            // Positive: exstyle bits visible via GetWindowLongW(GWL_EXSTYLE).
            assert_eq!(NtUserSetWindowState(hwnd, WEFCLIENTEDGE), TRUE);
            assert_eq!(NtUserSetWindowState(hwnd, WEFSTATICEDGE), TRUE);
            assert_eq!(NtUserSetWindowState(hwnd, WEFWINDOWEDGE), TRUE);
            let ex = window::GetWindowLongW(hwnd, window::GWL_EXSTYLE) as u32;
            assert_ne!(ex & WS_EX_CLIENTEDGE, 0);
            assert_ne!(ex & WS_EX_STATICEDGE, 0);
            assert_ne!(ex & WS_EX_WINDOWEDGE, 0);

            assert_eq!(NtUserClearWindowState(hwnd, WEFCLIENTEDGE), TRUE);
            assert_eq!(NtUserClearWindowState(hwnd, WEFSTATICEDGE), TRUE);
            let ex2 = window::GetWindowLongW(hwnd, window::GWL_EXSTYLE) as u32;
            assert_eq!(ex2 & WS_EX_CLIENTEDGE, 0);
            assert_eq!(ex2 & WS_EX_STATICEDGE, 0);
            assert_ne!(ex2 & WS_EX_WINDOWEDGE, 0);

            // Positive: style bits visible via GetWindowLongW(GWL_STYLE).
            assert_eq!(NtUserSetWindowState(hwnd, WFVSCROLL), TRUE);
            assert_eq!(NtUserSetWindowState(hwnd, WFHSCROLL), TRUE);
            assert_eq!(NtUserSetWindowState(hwnd, WFCLIPCHILDREN), TRUE);
            let st = window::GetWindowLongW(hwnd, window::GWL_STYLE) as u32;
            assert_ne!(st & ws::VSCROLL, 0);
            assert_ne!(st & ws::HSCROLL, 0);
            assert_ne!(st & WS_CLIPCHILDREN, 0);

            assert_eq!(NtUserClearWindowState(hwnd, WFVSCROLL), TRUE);
            assert_eq!(NtUserClearWindowState(hwnd, WFSYSMENU), TRUE);
            let st2 = window::GetWindowLongW(hwnd, window::GWL_STYLE) as u32;
            assert_eq!(st2 & ws::VSCROLL, 0);
            assert_eq!(st2 & ws::SYSMENU, 0);
            assert_ne!(st2 & ws::HSCROLL, 0);

            assert_eq!(window::DestroyWindow(hwnd), TRUE);
        }
    }

    #[test]
    fn modern_app_window_and_sibling_frost_lifecycle() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let frame = make_window(
                "wm_modern_frame",
                WS_OVERLAPPEDWINDOW,
                null_mut(),
                WNDPROC_HANDLE_DEF_WINDOW_W,
            );
            let app = make_window(
                "wm_modern_app",
                WS_OVERLAPPEDWINDOW,
                null_mut(),
                WNDPROC_HANDLE_DEF_WINDOW_W,
            );
            assert!(!frame.is_null() && !app.is_null());
            let pid = crate::kernel32::process::GetCurrentProcessId() as i32;
            assert_eq!(NtUserDwmValidateWindow(frame, pid), TRUE);
            assert_eq!(NtUserDwmValidateWindow(frame, pid.wrapping_add(1)), FALSE);
            assert_eq!(NtUserDwmValidateWindow(null_mut(), pid), FALSE);

            // Negative checks on ModernAppWindow.
            assert!(NtUserGetModernAppWindow(null_mut()).is_null());
            assert_eq!(crate::teb::last_error(), e::INVALID_WINDOW_HANDLE);
            assert_eq!(NtUserSetModernAppWindow(null_mut(), app), FALSE);
            assert_eq!(crate::teb::last_error(), e::INVALID_WINDOW_HANDLE);
            assert_eq!(NtUserSetModernAppWindow(frame, 0xDEADusize as HWND), FALSE);
            assert_eq!(crate::teb::last_error(), e::INVALID_WINDOW_HANDLE);
            assert_eq!(NtUserSetModernAppWindow(frame, frame), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);

            // Positive set / get / clear / prune-on-destroy.
            assert!(NtUserGetModernAppWindow(frame).is_null());
            assert_eq!(NtUserSetModernAppWindow(frame, app), TRUE);
            assert_eq!(NtUserGetModernAppWindow(frame), app);
            assert_eq!(NtUserSetModernAppWindow(frame, null_mut()), TRUE);
            assert!(NtUserGetModernAppWindow(frame).is_null());
            assert_eq!(NtUserSetModernAppWindow(frame, app), TRUE);

            // RegisterSiblingFrostWindow integrates with ghost/hung table & ghosting policy.
            let prev_ghost = u32_misc::is_process_windows_ghosting_disabled();
            u32_misc::tests::set_process_windows_ghosting_disabled_for_test(false);
            assert_eq!(NtUserRegisterSiblingFrostWindow(null_mut(), app), FALSE);
            assert_eq!(crate::teb::last_error(), e::INVALID_WINDOW_HANDLE);
            assert_eq!(NtUserRegisterSiblingFrostWindow(frame, frame), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);

            assert_eq!(NtUserRegisterSiblingFrostWindow(frame, app), TRUE);
            assert_eq!(super::super::NtUserHungWindowFromGhostWindow(frame), app);
            assert_eq!(super::super::NtUserGhostWindowFromHungWindow(app), frame);

            assert_eq!(super::super::NtUserDisableProcessWindowsGhosting(), TRUE);
            assert_eq!(NtUserRegisterSiblingFrostWindow(frame, app), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_ACCESS_DENIED);
            u32_misc::tests::set_process_windows_ghosting_disabled_for_test(prev_ghost);

            // Destroying `app` prunes both ModernAppWindow and ghost/frost tables.
            assert_eq!(window::DestroyWindow(app), TRUE);
            assert!(NtUserGetModernAppWindow(frame).is_null());
            assert!(super::super::NtUserHungWindowFromGhostWindow(frame).is_null());
            assert_eq!(window::DestroyWindow(frame), TRUE);
        }
    }

    #[test]
    fn integrity_level_for_guest_process() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let pid = crate::kernel32::process::GetCurrentProcessId();
            let mut granted: BOOLEAN = 0xAA;
            let (auth, _) = crate::misc::secur32::guest_logon_session().unwrap();
            assert_eq!(NtUserTestForInteractiveUser(&auth), STATUS_SUCCESS);
            assert_eq!(NtUserTestForInteractiveUser(&(auth ^ 1)), crate::ntdll::STATUS_ACCESS_DENIED);
            assert_eq!(NtUserTestForInteractiveUser(std::ptr::null()), STATUS_ACCESS_VIOLATION);
            let mut station = [0xa5u8; 42];
            let ptr = station.as_mut_ptr().add(1).cast::<u16>();
            assert_eq!(NtUserGetWinStationInfo(ptr), TRUE);
            let info = ptr.cast::<[u16; 20]>().read_unaligned();
            assert_eq!(String::from_utf16_lossy(&info[..7]), "Console");
            assert_eq!(info[7..], [0; 13]);
            assert_eq!((station[0], station[41]), (0xa5, 0xa5));
            assert_eq!(NtUserGetWinStationInfo(null_mut()), FALSE);

            // Negative UIPI checks.
            assert_eq!(
                NtUserCheckAccessForIntegrityLevel(pid, pid, null_mut()),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtUserCheckAccessForIntegrityLevel(pid, pid, 0x10usize as *mut BOOLEAN),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(
                NtUserCheckAccessForIntegrityLevel(0, pid, &mut granted),
                STATUS_INVALID_CID
            );
            assert_eq!(
                NtUserCheckAccessForIntegrityLevel(pid, pid.wrapping_add(1), &mut granted),
                STATUS_INVALID_CID
            );
            assert_eq!(granted, 0xAA);

            // Positive UIPI check for same guest process.
            assert_eq!(
                NtUserCheckAccessForIntegrityLevel(pid, pid, &mut granted),
                STATUS_SUCCESS
            );
            assert_eq!(granted, 1);
        }
    }

    #[test]
    fn call_hwnd_dispatchers_positive_and_negative() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let wp = register_typed_host_wndproc(test_wndproc);
            let w1 = make_window("wm_call_w1", WS_OVERLAPPEDWINDOW | ws::VISIBLE, null_mut(), wp);
            let w2 = make_window("wm_call_w2", WS_OVERLAPPEDWINDOW | ws::VISIBLE, null_mut(), wp);
            assert!(!w1.is_null() && !w2.is_null());

            // NtUserCallHwndOpt: Progman & Taskman + invalid routine.
            let prev_prog = window::GetProgmanWindow();
            let prev_task = window::GetTaskmanWindow();
            let _ = window::SetProgmanWindow(null_mut());
            let _ = window::SetTaskmanWindow(null_mut());

            assert_eq!(NtUserCallHwndOpt(w1, SFI_SETPROGMANWINDOW), w1 as usize);
            assert_eq!(window::GetProgmanWindow(), w1);
            assert_eq!(NtUserCallHwndOpt(null_mut(), SFI_SETPROGMANWINDOW), 0);
            assert!(window::GetProgmanWindow().is_null());

            assert_eq!(NtUserCallHwndOpt(w2, SFI_SETTASKMANWINDOW), w2 as usize);
            assert_eq!(window::GetTaskmanWindow(), w2);
            assert_eq!(NtUserCallHwndOpt(null_mut(), SFI_SETTASKMANWINDOW), 0);
            assert!(window::GetTaskmanWindow().is_null());

            assert_eq!(NtUserCallHwndOpt(w1, 999), 0);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);

            if !prev_prog.is_null() {
                let _ = window::SetProgmanWindow(prev_prog);
            }
            if !prev_task.is_null() {
                let _ = window::SetTaskmanWindow(prev_task);
            }

            // NtUserCallHwndSafe: SFI_SCHEDULEDISPATCHNOTIFICATION + negative paths.
            assert_eq!(NtUserCallHwndSafe(null_mut(), SFI_SCHEDULEDISPATCHNOTIFICATION), 0);
            assert_eq!(crate::teb::last_error(), e::INVALID_WINDOW_HANDLE);
            assert_eq!(NtUserCallHwndSafe(w1, SFI_SCHEDULEDISPATCHNOTIFICATION), 2);
            let port = NtUserCallHwndSafe(w1, SFI_INITTHREADCOREMESSAGINGIOCP) as HANDLE;
            assert!(!port.is_null());
            assert!(crate::handles::close(port));
            assert_eq!(NtUserCallHwndSafe(w1, SFI_SETPROGMANWINDOW), 0);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);

            // NtUserCallHwndLock & NtUserCallHwndLockSafe.
            assert_eq!(NtUserCallHwndLock(null_mut(), SFI_REDRAWFRAME), 0);
            assert_eq!(crate::teb::last_error(), e::INVALID_WINDOW_HANDLE);
            assert_eq!(NtUserCallHwndLock(w1, SFI_REDRAWFRAME), TRUE as usize);
            assert_eq!(NtUserCallHwndLock(w1, SFI_REDRAWFRAMEANDHOOK), TRUE as usize);
            assert_eq!(NtUserCallHwndLock(w1, SFI_SETSYSMENU), TRUE as usize);
            assert_eq!(NtUserCallHwndLock(w1, SFI_SETDIALOGSYSTEMMENU), TRUE as usize);
            assert_eq!(NtUserCallHwndLock(w1, SFI_UPDATECLIENTRECT), TRUE as usize);
            assert_eq!(NtUserCallHwndLock(w1, SFI_UPDATEWINDOW), TRUE as usize);
            assert_eq!(NtUserCallHwndLock(w1, SFI_DRAWMENUBAR), TRUE as usize);
            assert_eq!(NtUserCallHwndLock(w1, SFI_GETSYSMENUOFFSET), 0);
            assert_eq!(crate::teb::last_error(), err::ERROR_NOT_SUPPORTED);
            assert_eq!(NtUserCallHwndLock(w1, 999), 0);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);

            assert_eq!(NtUserCallHwndLockSafe(null_mut(), SFI_CHECKIMESHOWSTATUSINTHREAD), 0);
            assert_eq!(crate::teb::last_error(), e::INVALID_WINDOW_HANDLE);
            assert_eq!(NtUserCallHwndLockSafe(w1, SFI_CHECKIMESHOWSTATUSINTHREAD), TRUE as usize);
            assert_eq!(NtUserCallHwndLockSafe(w1, SFI_REDRAWFRAME), 0);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);

            // NtUserCallHwndParamLock & NtUserCallHwndParamLockSafe.
            assert_eq!(NtUserCallHwndParamLock(null_mut(), 0, SFI_ENABLEWINDOW), 0);
            assert_eq!(crate::teb::last_error(), e::INVALID_WINDOW_HANDLE);

            assert_eq!(NtUserCallHwndParamLock(w1, w2 as usize, SFI_SETMODERNAPPWINDOW), TRUE as usize);
            assert_eq!(NtUserGetModernAppWindow(w1), w2);
            assert_eq!(NtUserCallHwndParamLock(w1, 0, SFI_SETMODERNAPPWINDOW), TRUE as usize);
            assert!(NtUserGetModernAppWindow(w1).is_null());

            let ime_before = IME_NOTIFIES.load(Ordering::Relaxed);
            assert_eq!(
                NtUserCallHwndParamLock(w1, TRUE as usize, SFI_BROADCASTIMESHOWSTATUSCHANGE),
                TRUE as usize
            );
            assert!(IME_NOTIFIES.load(Ordering::Relaxed) > ime_before);

            assert_eq!(NtUserCallHwndParamLock(w1, 0, SFI_REDRAWTITLE), TRUE as usize);
            assert_eq!(NtUserCallHwndParamLock(w1, TRUE as usize, SFI_SHOWOWNEDPOPUPS), TRUE as usize);
            assert_eq!(NtUserCallHwndParamLock(w1, 0, SFI_VALIDATERGN), TRUE as usize);
            assert_eq!(NtUserCallHwndParamLock(w1, 0, SFI_UPDATEWINDOWS), TRUE as usize);
            assert_eq!(NtUserCallHwndParamLock(w1, 0, 999), 0);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);

            // Enable/disable via NtUserCallHwndParamLockSafe.
            assert_eq!(window::IsWindowEnabled(w1), TRUE);
            assert_eq!(NtUserCallHwndParamLockSafe(w1, FALSE as usize, SFI_ENABLEWINDOW), FALSE as usize);
            assert_eq!(window::IsWindowEnabled(w1), FALSE);
            assert_eq!(NtUserCallHwndParamLockSafe(w1, TRUE as usize, SFI_ENABLEWINDOW), TRUE as usize);
            assert_eq!(window::IsWindowEnabled(w1), TRUE);
            assert_eq!(NtUserCallHwndParamLockSafe(null_mut(), TRUE as usize, SFI_ENABLEWINDOW), 0);
            assert_eq!(crate::teb::last_error(), e::INVALID_WINDOW_HANDLE);
            assert_eq!(NtUserCallHwndParamLockSafe(w1, 0, SFI_REDRAWTITLE), 0);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);

            assert_eq!(window::DestroyWindow(w2), TRUE);
            assert_eq!(window::DestroyWindow(w1), TRUE);
        }
    }
}
