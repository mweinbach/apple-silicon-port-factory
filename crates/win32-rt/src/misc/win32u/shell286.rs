//! Guest-local foreground management, shell boost and input activity.
//!
//! # Fallback foreground
//! - `win32u!NtUserSetFallbackForeground(hwnd: HWND, f_set: BOOL) -> BOOL`:
//!   IAM-gated shell activation management syscall setting or clearing the
//!   guest desktop's fallback foreground window (`rpdesk->spwndFallbackForeground`).
//!   Enforces `IAMThreadAccessGranted` (`ERROR_ACCESS_DENIED`) before validating
//!   `hwnd`/`f_set` polarity (`hwnd != NULL` requires a live top-level
//!   non-desktop non-message-only window and `f_set != 0`; `hwnd == NULL`
//!   requires `f_set == 0`), mapping all argument/window validation errors to
//!   `ERROR_INVALID_PARAMETER (87)`. Hidden and disabled top-level windows are
//!   accepted at registration and rejected at activation time in `user32::input`.
//!
//! # Internal hooks
//! - `fallback_foreground() -> usize`: returns the currently registered fallback
//!   foreground `HWND` (`0` when unset) for `user32::input` activation fallback.
//! - `retire_fallback_window(hwnd: usize)`: clears `rpdesk->spwndFallbackForeground`
//!   when `hwnd` is destroyed (`user32::window::free_window`).
//!
//! # Excluded / deferred operations
//! - `NtUserSetActiveProcessForMonitor`, `NtUserSetCancelRotationDelayHintWindow`:
//!   omitted (inert desktop slot setters with no live guest consumer).
//! - `USER32` ordinal `#2511`: **NOT forwarded** due to verified Win64 ordinal
//!   reuse across retail `user32.dll` releases:
//!   - `10.0.10240.18394` (`0x34440`, PDB `C8B24324E0A0473D81F3C7C9ABA2064D`):
//!     `-noname` `NtUserSetFallbackForeground` / `ZwUserSetFallbackForeground`
//!     (syscall `0x1424`).
//!   - `10.0.26100.712` (`0x74400`, PDB `20E5AE406791F46E08CB670A76AD4B7B`):
//!     `-noname` `jmp [__imp_NtUserSetFallbackForeground]` (`win32u.dll`).
//!   - `10.0.28000.1516` (`0x97650`, PDB `A5B0C75DF61B7F59C22DF9AE5F2D1C85`):
//!     **reused** -> `-noname` `jmp [__imp_NtUserSetShellSpecialWindow]`
//!     (`win32u.dll`); `NtUserSetFallbackForeground` is absent from `user32.dll`.
//! - `NtUserClearForeground`: retail `10.0.19041.329` (`0x1f7530`) and
//!   `10.0.22000.194` (`0x1f4160`) explicitly reject callers on the active input
//!   desktop (`rpdesk == grpdeskRitInput -> ERROR_ACCESS_DENIED`).
//!
//! # Primary factual ABI & privilege evidence (static retail PE/PDB analysis)
//! Verified against Microsoft retail x64 images and matching public PDBs:
//! - Windows 10 `10.0.19041.329` `win32kfull.sys` + `win32kfull.pdb`:
//!   - `NtUserSetFallbackForeground` (`0x202120`) -> `_SetFallbackForeground`
//!     (`0x1d2b94`): `IAMThreadAccessGranted` (`5`), `ValidateHwnd`,
//!     `fnid != 0x29D`, `_IsTopLevelWindow` (`0x8f900`),
//!     `(hwnd != NULL) == (fSet != 0)` (`0x57`), locks/unlocks `rpdesk+0x128`,
//!     clears `gpqForegroundPrev` if `fSet != 1`.
//!   - `CleanupIAMAccess` (`0x32430`, `0x324ed`): unlocks `rpdesk+0x128`.
//! - Windows 11 `10.0.22000.194` `win32kfull.sys` + `win32kfull.pdb`:
//!   - `NtUserSetFallbackForeground` (`0x1ff6e0`) -> `_SetFallbackForeground`
//!     (`0x1d11ac`): identical gate/validation, locks/unlocks `rpdesk+0x120`.
//!   - `xxxFreeWindow` (`0x09f9b2..0x09f9ef`): unlocks `rpdesk+0x120` on
//!     window destruction.
//!
//! # Lock ordering
//! Strictly `window::table() -> IAM_STATE -> FALLBACK_STATE`.
//! Never call `user32::window` table functions inside `window::with_live_window`,
//! and never hold `FALLBACK_STATE` while calling into `user32::window` or
//! `win32u::iam284`.

use crate::kernel32::process;
use crate::teb;
use crate::types::{err, BOOL, FALSE, HWND, TRUE};
use crate::user32::{set_error, window, ws, RECT};
use std::sync::{Mutex, OnceLock};

struct FallbackState {
    fallback_foreground: usize,
}

impl FallbackState {
    fn new() -> Self {
        Self {
            fallback_foreground: 0,
        }
    }
}

fn state() -> &'static Mutex<FallbackState> {
    static STATE: OnceLock<Mutex<FallbackState>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(FallbackState::new()))
}

/// Returns the guest desktop's registered fallback foreground window handle
/// (`rpdesk->spwndFallbackForeground`), or `0` when unset.
///
/// Activation eligibility (visible, enabled, non-destroying top-level window)
/// is checked at activation time by `user32::input`.
pub(crate) fn fallback_foreground() -> usize {
    state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .fallback_foreground
}

pub(super) fn clear_fallback() {
    state().lock().unwrap_or_else(|e| e.into_inner()).fallback_foreground = 0;
}

/// Retires `hwnd` from `rpdesk->spwndFallbackForeground` when the window is
/// torn down (`user32::window::free_window`).
pub(crate) fn retire_fallback_window(hwnd: usize) {
    if hwnd == 0 {
        return;
    }
    let mut g = state().lock().unwrap_or_else(|e| e.into_inner());
    if g.fallback_foreground == hwnd {
        g.fallback_foreground = 0;
    }
}

/// Matches retail `win32kfull!_IsTopLevelWindow` (`19041` `0x8f900`,
/// `22000` `0x56914`) plus `fnid != 0x29D` desktop rejection.
///
/// Hidden and disabled top-level windows are allowed at registration and
/// rejected at activation time. Must not call `user32::window` table functions.
fn is_eligible_fallback_window(w: &window::Window) -> bool {
    let d = w.data();
    w.hwnd != window::DESKTOP_HWND
        && !d.destroying
        && !d.message_only
        && (d.style & ws::CHILD) == 0
        && (d.parent == 0 || d.parent == window::DESKTOP_HWND)
}

/// Sets or clears the guest desktop's fallback foreground window
/// (`win32kfull!NtUserSetFallbackForeground`, `10.0.19041.329` RVA `0x202120`,
/// `10.0.22000.194` RVA `0x1ff6e0`).
pub unsafe extern "win64" fn NtUserSetFallbackForeground(hwnd: HWND, f_set: BOOL) -> BOOL {
    let tid = teb::thread_id();
    let h = hwnd as usize;
    if h == 0 {
        let Some(_access) = super::iam284::iam_access(tid) else {
            set_error(err::ERROR_ACCESS_DENIED);
            return FALSE;
        };
        if f_set != FALSE {
            drop(_access);
            set_error(err::ERROR_INVALID_PARAMETER);
            return FALSE;
        }
        let mut g = state().lock().unwrap_or_else(|e| e.into_inner());
        let prev = g.fallback_foreground;
        g.fallback_foreground = 0;
        log::trace!("NtUserSetFallbackForeground: {prev:#x}->0x0, f_set={f_set}");
        return TRUE;
    }

    // Evaluate job UI restriction before taking the window table guard.
    let job_ok = process::job_allows_session_handle(h);
    let res = window::with_live_window(h, |w| {
        // Lock order strictly: window::table() -> IAM -> fallback.
        // Do not call window::table() helpers inside with_live_window.
        let eligible = job_ok && is_eligible_fallback_window(w);
        let Some(_access) = super::iam284::iam_access(tid) else {
            return Err(err::ERROR_ACCESS_DENIED);
        };
        if !eligible || f_set == FALSE {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        let mut g = state().lock().unwrap_or_else(|e| e.into_inner());
        let prev = g.fallback_foreground;
        g.fallback_foreground = h;
        log::trace!("NtUserSetFallbackForeground: {prev:#x}->{h:#x}, f_set={f_set}");
        Ok(())
    });

    match res {
        Some(Ok(())) => TRUE,
        Some(Err(code)) => {
            set_error(code);
            FALSE
        }
        None => {
            if super::iam284::iam_access(tid).is_none() {
                set_error(err::ERROR_ACCESS_DENIED);
            } else {
                set_error(err::ERROR_INVALID_PARAMETER);
            }
            FALSE
        }
    }
}

/// win32kfull 26100.863 0x15f810 -> ShellForegroundBoost::Apply (0x15fa48).
/// EditionProcessForegroundPriorityChanged (0xb9fc0) publishes the PID on
/// transition into foreground in the active console session. This implements
/// the guest-visible session state, not kernel quantum or VidMm changes.
pub unsafe extern "win64" fn NtUserShellForegroundBoostProcess(
    handle: crate::types::HANDLE,
    boost: BOOL,
) -> BOOL {
    match crate::ntdll::user_process::can_set_current_process_info(handle) {
        Err(status) => {
            set_error(crate::ntdll::RtlNtStatusToDosError(status));
            return FALSE;
        }
        Ok(false) => {
            set_error(err::ERROR_INVALID_PARAMETER);
            return FALSE;
        }
        Ok(true) => {}
    }
    let session: u32 = teb::field(teb::peb(), teb::peb_off::SESSION_ID);
    if !crate::user32::misc::station::on_input_desktop()
        || !window::set_shell_boost(boost != FALSE, session == process::WTSGetActiveConsoleSessionId())
    {
        set_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    TRUE
}

/// win32kbase 26100.863: NtSetShellCursorState (195830), CheckCapability
/// (195b30), IsShellProcess (16b2c4), CCursorClip::SetShellClip (195a98).
/// Only the live guest shell and on-screen regions are supported.
pub unsafe extern "win64" fn NtSetShellCursorState(
    rotation: u32, rects: *const RECT, count: u32,
) -> BOOL {
    use crate::kernel32::memory;
    use crate::misc::combase::interface::InputWatch;
    use crate::user32::misc::station;
    let fail = |error| {
        set_error(error);
        FALSE
    };
    let saved = teb::last_error();
    let mut granted = 0;
    let name = crate::strings::to_wide_z("shellExperienceComposer");
    let status = crate::misc::sechost::CapabilityCheck(std::ptr::null_mut(), name.as_ptr(), &mut granted);
    if status < 0 {
        return fail(crate::ntdll::RtlNtStatusToDosError(status));
    }
    let Some(shell) = window::get(window::GetShellWindow() as usize) else {
        return fail(err::ERROR_ACCESS_DENIED);
    };
    if !station::on_input_desktop() || !station::same_desktop(teb::thread_id(), shell.tid)
        || !super::iam284::is_eligible_shell_window(&shell) || granted == 0
    {
        return fail(err::ERROR_ACCESS_DENIED);
    }
    if !(1..=4).contains(&rotation) || (count == 0 && !rects.is_null()) || count > u32::MAX / 16 {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    if count > 4096 {
        return fail(err::ERROR_NOT_ENOUGH_MEMORY);
    }
    let mut regions = vec![RECT::default(); count as usize];
    if count != 0 {
        let len = std::mem::size_of_val(regions.as_slice());
        let Ok(watch) = InputWatch::capture(rects as usize, len) else {
            return fail(err::ERROR_NOACCESS);
        };
        let bytes = std::slice::from_raw_parts_mut(regions.as_mut_ptr().cast::<u8>(), len);
        if rects as usize & 3 != 0 || !memory::guest_io_accessible(rects as usize, len, false)
            || memory::read_guest_io_bytes(rects.cast(), bytes).is_err() || !watch.live()
        {
            return fail(err::ERROR_NOACCESS);
        }
        let displays = crate::user32::monitor::guest_monitors(false);
        if regions.iter().any(|r| !displays.iter().any(|m| r.intersect(&m.rect) == Some(*r))) {
            return fail(err::ERROR_INVALID_PARAMETER);
        }
    }
    if !window::publish_shell_clip(&shell, rotation, regions) {
        return fail(err::ERROR_ACCESS_DENIED);
    }
    teb::set_last_error(saved);
    TRUE
}

/// win32kbase 26100.863 NtUserCitSetInfo (13bc0) passes two by-value
/// unions to CitSetInfo (13c60), returning a sign-extended status. Class 1
/// dispatches to CitpSetOtherInputInfo (a8364) except for speech (0x40).
/// Support only the interactive guest's own foreground input. No cross-
/// process delegation, audio, power accounting or interaction summaries.
pub unsafe extern "win64" fn NtUserCitSetInfo(flags: u64, info: u64) -> i64 {
    cit_set_info(flags, info, teb::kuser_shadow_page().cast_mut())
}

unsafe fn cit_set_info(flags: u64, info: u64, page: *mut u8) -> i64 {
    use crate::user32::{input, misc::station};
    const NOT_SUPPORTED: i64 = 0xc000_00bbu32 as i32 as i64;
    const NOT_ENABLED: i64 = 0xc000_00b7u32 as i32 as i64;
    const NOT_FOUND: i64 = 0xc000_0225u32 as i32 as i64;
    const INVALID_CLASS: i64 = 0xc000_0003u32 as i32 as i64;
    if !station::on_input_desktop() || page.is_null() {
        return NOT_ENABLED;
    }
    if !matches!(flags as u16, 1..=5) {
        return INVALID_CLASS;
    }
    // CitLastInputUpdate (a763c..a76b7) produces these ordinary input masks.
    // 0x20 skips the shared tick entirely. Bit 16 selects the foreground
    // process implicitly, which is still required to be a local guest.
    if flags as u16 != 1 || !matches!(info & !0x10000, 1 | 2 | 4 | 8 | 0x10) {
        return NOT_SUPPORTED;
    }
    let missing = if info & 0x10000 != 0 { NOT_FOUND } else { NOT_SUPPORTED };
    let hwnd = input::GetForegroundWindow() as usize;
    let Some(target) = window::get(hwnd) else { return missing };
    if !station::same_desktop(teb::thread_id(), target.tid) {
        return missing;
    }
    window::with_live_window(hwnd, |w| {
        if !std::ptr::eq(w, &*target) || !is_eligible_fallback_window(w)
            || input::GetForegroundWindow() as usize != hwnd
        {
            missing
        } else {
            teb::publish_rit_tick(page);
            0
        }
    }).unwrap_or(missing)
}

#[cfg(test)]
mod tests {
    use super::super::iam284::{NtUserAcquireIAMKey, NtUserEnableIAMAccess};
    use super::*;
    use crate::types::LPCWSTR;
    use crate::user32::{class, cursor, input, WNDPROC_HANDLE_DEF_WINDOW_W};
    use std::ptr::{null, null_mut};

    fn wide_z(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    unsafe fn register_class(class_name: &str) -> Vec<u16> {
        let cls = wide_z(class_name);
        let wc = class::WNDCLASSEX {
            cb_size: std::mem::size_of::<class::WNDCLASSEX>() as u32,
            style: 0,
            wndproc: WNDPROC_HANDLE_DEF_WINDOW_W,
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
        cls
    }

    unsafe fn create_win(cls: &[u16], style: u32, parent: HWND) -> HWND {
        window::CreateWindowExW(
            0,
            cls.as_ptr(),
            null(),
            style,
            0,
            0,
            32,
            32,
            parent,
            0,
            null_mut(),
            null_mut(),
        )
    }

    unsafe fn order_top_to_bottom(top: HWND, mid: HWND, bot: HWND) {
        let flags = window::SWP_NOMOVE | window::SWP_NOSIZE | window::SWP_NOACTIVATE;
        let hwnd_top = window::HWND_TOP as HWND;
        assert_eq!(window::SetWindowPos(bot, hwnd_top, 0, 0, 0, 0, flags), TRUE);
        assert_eq!(window::SetWindowPos(mid, hwnd_top, 0, 0, 0, 0, flags), TRUE);
        assert_eq!(window::SetWindowPos(top, hwnd_top, 0, 0, 0, 0, flags), TRUE);
    }

    #[test]
    fn cit_follows_live_foreground_and_low_word_input_class() {
        let _guard = crate::user32::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            // Don't install process-global KUSER state or a permanent updater
            // thread in the shared test binary. The guest exercises the live page.
            let mut page = [0u64; teb::KUSER_SHARED_DATA_SIZE / 8];
            let base = page.as_mut_ptr().cast::<u8>();
            base.add(4).cast::<u32>().write_unaligned(1 << 24);
            base.add(0x320).cast::<u64>().write_unaligned(1234);
            let report = |flags, info| cit_set_info(flags, info, base);
            let cls = register_class("shell286_cit_cls");
            let w = create_win(&cls, ws::POPUP | ws::VISIBLE, null_mut());
            assert!(!w.is_null());
            assert_eq!(input::SetForegroundWindow(w), TRUE);
            set_error(0x505);
            assert_eq!(report(0x10000, 1), 0xc0000003u32 as i32 as i64);
            assert_eq!(report(0x10001, 0x10004), 0);
            assert_eq!(base.add(0x2e4).cast::<u32>().read_unaligned(), 1234);
            assert_eq!(report(1, 0x40), 0xc00000bbu32 as i32 as i64);
            assert_eq!(teb::last_error(), 0x505);
            assert_eq!(window::DestroyWindow(w), TRUE);
            assert_eq!(report(1, 0x10001), 0xc0000225u32 as i32 as i64);
            class::UnregisterClassW(cls.as_ptr(), null_mut());
        }
    }

    #[test]
    fn shell_clip_tracks_owner_and_bounds_virtual_motion() {
        use crate::user32::POINT;
        let _guard = crate::user32::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let set = NtSetShellCursorState;
            let old = cursor::cursor_pos();
            let app = cursor::clip_rect();
            let cls = register_class("shell_clip_regions");
            let shell = create_win(&cls, ws::POPUP, null_mut());
            let owner = window::get(shell as usize).unwrap();
            let mut regions = [RECT::new(10, 10, 21, 21), RECT::new(30, 10, 41, 21)];
            assert_eq!(set(1, regions.as_ptr(), 2), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);
            assert_eq!(window::SetShellWindow(shell), TRUE);
            cursor::set_cached_pos(POINT { x: 25, y: 14 });
            assert_eq!(set(1, regions.as_ptr(), 2), TRUE);
            assert_eq!(cursor::cursor_pos(), POINT { x: 20, y: 14 });
            regions[1] = RECT::default();
            assert_eq!(set(1, regions.as_ptr(), 2), FALSE);
            assert_eq!(set(1, null(), 1), FALSE);
            assert_eq!(set(1, regions.as_ptr(), 0), FALSE);
            assert_eq!(cursor::advance_virtual_pos(6, 20, None), POINT { x: 30, y: 20 });
            assert_eq!(cursor::clip_rect(), app);
            assert_eq!(set(2, null(), 0), TRUE);
            assert_eq!(cursor::advance_virtual_pos(4, 7, None), POINT { x: 23, y: 24 });
            assert_eq!(window::DestroyWindow(shell), TRUE);
            assert!(!window::publish_shell_clip(&owner, 2, vec![regions[0]]));
            assert_eq!(cursor::advance_virtual_pos(4, 7, None), POINT { x: 27, y: 31 });
            cursor::set_cached_pos(POINT { x: 25, y: 14 });
            assert_eq!(cursor::cursor_pos(), POINT { x: 25, y: 14 });
            cursor::set_cached_pos(old);
            class::UnregisterClassW(cls.as_ptr(), null_mut());
        }
    }

    #[test]
    fn shell_boost_requires_process_rights_and_live_registration() {
        let _guard = crate::user32::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let boost = NtUserShellForegroundBoostProcess;
            let current = crate::handles::CURRENT_PROCESS;
            assert_eq!(boost(current, TRUE), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            let cls = register_class("shell286_boost_cls");
            let shell = create_win(&cls, ws::POPUP, null_mut());
            assert_eq!(window::SetShellWindow(shell), TRUE);
            let query = process::OpenProcess(0x1000, FALSE, process::GetCurrentProcessId());
            let set = process::OpenProcess(0x200, FALSE, process::GetCurrentProcessId());
            assert_eq!(boost(query, TRUE), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);
            assert_eq!(boost(set, TRUE), TRUE);
            assert_eq!(boost(current, FALSE), TRUE);
            assert_eq!(crate::ntdll::NtClose(query), 0);
            assert_eq!(crate::ntdll::NtClose(set), 0);
            assert_eq!(boost(set, TRUE), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(window::DestroyWindow(shell), TRUE);
            assert_eq!(boost(current, TRUE), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            class::UnregisterClassW(cls.as_ptr(), null_mut());
        }
    }

    #[test]
    fn fallback_foreground_iam_gates_registration_and_activation_effect() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        std::thread::spawn(|| unsafe {
            let cls = register_class("shell286_fallback_cls");
            let shell = create_win(&cls, ws::POPUP, null_mut());
            let fb = create_win(&cls, ws::POPUP | ws::VISIBLE, null_mut());
            let decoy = create_win(&cls, ws::POPUP | ws::VISIBLE, null_mut());
            let fg_hide = create_win(&cls, ws::POPUP | ws::VISIBLE, null_mut());
            let owned = create_win(&cls, ws::POPUP, fb);
            let child = create_win(&cls, ws::CHILD, fb);
            let msg_only = create_win(&cls, 0, window::HWND_MESSAGE as HWND);
            assert!(
                !shell.is_null()
                    && !fb.is_null()
                    && !decoy.is_null()
                    && !fg_hide.is_null()
                    && !owned.is_null()
                    && !child.is_null()
                    && !msg_only.is_null()
            );

            // 1. Pre-IAM gate: fails ERROR_ACCESS_DENIED even on invalid args/HWND.
            set_error(0);
            assert_eq!(NtUserSetFallbackForeground(null_mut(), TRUE), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);

            set_error(0);
            assert_eq!(NtUserSetFallbackForeground(fb, TRUE), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);

            set_error(0);
            assert_eq!(
                NtUserSetFallbackForeground(0x1234_5678usize as HWND, TRUE),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);

            // 2. Register shell window, acquire IAM key, and enable IAM on this thread.
            assert_eq!(window::SetShellWindowEx(shell, shell), TRUE);
            let mut iam_key = 0u64;
            assert_eq!(NtUserAcquireIAMKey(&mut iam_key), TRUE);
            assert_ne!(iam_key, 0);
            assert_eq!(NtUserEnableIAMAccess(&iam_key, TRUE), TRUE);

            // 3. Polarity & window eligibility validation under IAM.
            set_error(0);
            assert_eq!(NtUserSetFallbackForeground(null_mut(), TRUE), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            set_error(0);
            assert_eq!(NtUserSetFallbackForeground(fb, FALSE), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            set_error(0);
            assert_eq!(
                NtUserSetFallbackForeground(0x1234_5678usize as HWND, TRUE),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            set_error(0);
            assert_eq!(
                NtUserSetFallbackForeground(window::DESKTOP_HWND as HWND, TRUE),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            set_error(0);
            assert_eq!(NtUserSetFallbackForeground(child, TRUE), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            set_error(0);
            assert_eq!(NtUserSetFallbackForeground(msg_only, TRUE), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            // 4. Positive registration, replacement, clear, and destruction retirement.
            set_error(0x2020_0001);
            assert_eq!(NtUserSetFallbackForeground(fb, TRUE), TRUE);
            assert_eq!(teb::last_error(), 0x2020_0001);
            assert_eq!(fallback_foreground(), fb as usize);

            // Owned (and hidden) top-level window and nonzero f_set != 1 are accepted.
            set_error(0x2020_0002);
            assert_eq!(NtUserSetFallbackForeground(owned, 2), TRUE);
            assert_eq!(teb::last_error(), 0x2020_0002);
            assert_eq!(fallback_foreground(), owned as usize);

            // Non-matching / zero retire calls leave current fallback intact.
            retire_fallback_window(0);
            retire_fallback_window(fb as usize);
            assert_eq!(fallback_foreground(), owned as usize);

            // Clear with (NULL, FALSE) preserves LastError.
            set_error(0x2020_0003);
            assert_eq!(NtUserSetFallbackForeground(null_mut(), FALSE), TRUE);
            assert_eq!(teb::last_error(), 0x2020_0003);
            assert_eq!(fallback_foreground(), 0);

            // Destroyed fallback auto-retires via free_window -> retire_fallback_window.
            assert_eq!(NtUserSetFallbackForeground(owned, TRUE), TRUE);
            assert_eq!(fallback_foreground(), owned as usize);
            assert_eq!(window::DestroyWindow(owned), TRUE);
            assert_eq!(fallback_foreground(), 0);

            set_error(0);
            assert_eq!(NtUserSetFallbackForeground(owned, TRUE), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            // 5. Baseline without fallback: decoy is above fb in Z-order and wins.
            order_top_to_bottom(fg_hide, decoy, fb);
            assert_eq!(input::SetForegroundWindow(fg_hide), TRUE);
            assert_eq!(input::GetForegroundWindow(), fg_hide);
            assert_eq!(window::ShowWindow(fg_hide, window::SW_HIDE), TRUE);
            assert_eq!(input::GetForegroundWindow(), decoy);

            // 6. Hide foreground with visible enabled fallback set: selects fb ahead of decoy.
            assert_eq!(NtUserSetFallbackForeground(fb, TRUE), TRUE);
            assert_eq!(fallback_foreground(), fb as usize);
            let _ = window::ShowWindow(fg_hide, window::SW_SHOW);
            assert_eq!(window::IsWindowVisible(fg_hide), TRUE);
            order_top_to_bottom(fg_hide, decoy, fb);
            assert_eq!(input::SetForegroundWindow(fg_hide), TRUE);
            assert_eq!(input::GetForegroundWindow(), fg_hide);
            assert_eq!(window::ShowWindow(fg_hide, window::SW_HIDE), TRUE);
            assert_eq!(input::GetForegroundWindow(), fb);

            // 7. Destroy foreground with visible enabled fallback set: selects fb ahead of decoy.
            let fg_destroy = create_win(&cls, ws::POPUP | ws::VISIBLE, null_mut());
            assert!(!fg_destroy.is_null());
            order_top_to_bottom(fg_destroy, decoy, fb);
            assert_eq!(input::SetForegroundWindow(fg_destroy), TRUE);
            assert_eq!(input::GetForegroundWindow(), fg_destroy);
            assert_eq!(window::DestroyWindow(fg_destroy), TRUE);
            assert_eq!(input::GetForegroundWindow(), fb);

            // 8. Hidden fallback target: allowed at registration, rejected at activation.
            assert_eq!(window::ShowWindow(fb, window::SW_HIDE), TRUE);
            assert_eq!(window::IsWindowVisible(fb), FALSE);
            set_error(0x2020_0004);
            assert_eq!(NtUserSetFallbackForeground(fb, TRUE), TRUE);
            assert_eq!(teb::last_error(), 0x2020_0004);
            assert_eq!(fallback_foreground(), fb as usize);

            let _ = window::ShowWindow(fg_hide, window::SW_SHOW);
            order_top_to_bottom(fg_hide, decoy, fb);
            assert_eq!(input::SetForegroundWindow(fg_hide), TRUE);
            assert_eq!(input::GetForegroundWindow(), fg_hide);
            assert_eq!(window::ShowWindow(fg_hide, window::SW_HIDE), TRUE);
            let after_hidden = input::GetForegroundWindow();
            assert_ne!(after_hidden, fb);
            assert_ne!(after_hidden, fg_hide);
            assert_eq!(after_hidden, decoy);

            // 9. Disabled visible fallback target: allowed at registration, rejected at activation.
            let _ = window::ShowWindow(fb, window::SW_SHOWNOACTIVATE);
            assert_eq!(window::IsWindowVisible(fb), TRUE);
            assert_eq!(window::EnableWindow(fb, FALSE), FALSE);
            set_error(0x2020_0005);
            assert_eq!(NtUserSetFallbackForeground(fb, TRUE), TRUE);
            assert_eq!(teb::last_error(), 0x2020_0005);
            assert_eq!(fallback_foreground(), fb as usize);

            let _ = window::ShowWindow(fg_hide, window::SW_SHOW);
            order_top_to_bottom(fg_hide, decoy, fb);
            assert_eq!(input::SetForegroundWindow(fg_hide), TRUE);
            assert_eq!(input::GetForegroundWindow(), fg_hide);
            assert_eq!(window::ShowWindow(fg_hide, window::SW_HIDE), TRUE);
            let after_disabled = input::GetForegroundWindow();
            assert_ne!(after_disabled, fb);
            assert_ne!(after_disabled, fg_hide);
            assert_eq!(after_disabled, decoy);
            assert_eq!(window::EnableWindow(fb, TRUE), TRUE);

            // 10. Cross-thread IAM enforcement.
            let fb_raw = fb as usize;
            let worker_ok = std::thread::spawn(move || {
                let w = fb_raw as HWND;
                set_error(0);
                assert_eq!(NtUserSetFallbackForeground(w, TRUE), FALSE);
                assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);

                assert_eq!(NtUserEnableIAMAccess(&iam_key, TRUE), TRUE);
                set_error(0x2020_0006);
                assert_eq!(NtUserSetFallbackForeground(w, TRUE), TRUE);
                assert_eq!(teb::last_error(), 0x2020_0006);
                assert_eq!(NtUserEnableIAMAccess(&iam_key, FALSE), TRUE);

                set_error(0);
                assert_eq!(NtUserSetFallbackForeground(w, TRUE), FALSE);
                assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);
                true
            })
            .join()
            .unwrap();
            assert!(worker_ok);

            // 11. Clear fallback, revoke IAM, destroy windows.
            assert_eq!(NtUserSetFallbackForeground(null_mut(), FALSE), TRUE);
            assert_eq!(fallback_foreground(), 0);
            assert_eq!(NtUserEnableIAMAccess(&iam_key, FALSE), TRUE);

            set_error(0);
            assert_eq!(NtUserSetFallbackForeground(fb, TRUE), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);

            assert_eq!(window::DestroyWindow(shell), TRUE);
            set_error(0);
            assert_eq!(NtUserSetFallbackForeground(fb, TRUE), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);

            assert_eq!(window::DestroyWindow(fg_hide), TRUE);
            assert_eq!(window::DestroyWindow(decoy), TRUE);
            assert_eq!(window::DestroyWindow(fb), TRUE);
            assert_eq!(window::DestroyWindow(msg_only), TRUE);
            let _ = class::UnregisterClassW(cls.as_ptr(), null_mut());
            assert_eq!(fallback_foreground(), 0);
        })
        .join()
        .unwrap();
    }
}
