//! Guest-local Win64 `win32u.dll` cursor-suppression mouse-input control
//! syscall (`win32u::suppress293`, plus `user32.dll` ordinal `#2519`).
//!
//! # Implemented export (1 `win32u.dll` syscall, forwarded by `user32` `#2519`)
//! - `win32u!NtUserEnableMouseInputForCursorSuppression(enable: BOOL) -> BOOL`
//!   (also exported by `user32.dll` as `-noname` ordinal `#2519`, Wine
//!   `user32.spec` `EnableMouseInputForCursorSuppression`):
//!   strictly validates `enable` as boolean `0` (`FALSE`) or `1` (`TRUE`)
//!   (`ERROR_INVALID_PARAMETER = 87` on any other value such as `2` or `-1`),
//!   and transitions the guest-local desktop `CURSOR_SUPPRESSION_STATE`
//!   between `Visible` (`8`), `HiddenWaitingForMouse` (`2`), and
//!   `HiddenIgnoreMouse` (`1`) while preserving `LastError` on success.
//!
//! # Observable guest consumers (zero host cursor/policy interference)
//! - `win32u!NtUserIsMouseInputEnabled` / `user32!#2520`: returns `FALSE` when
//!   `gCursorSuppressionState == HiddenIgnoreMouse (1)` and `TRUE` in
//!   `HiddenWaitingForMouse (2)` / `Visible (8)` (subject to
//!   `SM_MOUSEPRESENT != 0`).
//! - `user32!GetCursorInfo` / `win32u!NtUserGetCursorInfo`: reports
//!   `CURSOR_SUPPRESSED (0x2)` (without `CURSOR_SHOWING = 0x1`) while keeping
//!   `hCursor` and `ptScreenPos` populated whenever `gCursorSuppressionState`
//!   is suppressed (`HiddenIgnoreMouse` / `HiddenWaitingForMouse` /
//!   `HiddenPenHidden`). Never calls `macos::cursor_update` or changes host
//!   AppKit/CoreGraphics cursor visibility or mouse association.
//! - Guest touch/pen injection (`InjectTouchInput`, `NtUserInjectTouchInput`,
//!   `InjectSyntheticPointerInput`, `NtUserInjectPointerInput` ->
//!   `on_guest_pointer_input`): transitions `Visible (8)` to
//!   `HiddenWaitingForMouse (2)` without clobbering `HiddenIgnoreMouse (1)`.
//! - Guest mouse movement (`SendInput(INPUT_MOUSE, MOUSEEVENTF_MOVE)`,
//!   `mouse_event(MOUSEEVENTF_MOVE, ...)`, `NtUserInjectMouseInput` ->
//!   `on_guest_mouse_move`): transitions ONLY `HiddenWaitingForMouse (2)` back
//!   to `Visible (8)`; mouse movement is ignored for unsuppression while in
//!   `HiddenIgnoreMouse (1)`. Programmatic `SetCursorPos`, bare mouse button
//!   clicks without movement, and touch-promoted mouse messages do not
//!   unsuppress.
//!
//! # Primary factual ABI & consumer evidence (static retail PE/PDB analysis)
//! Verified against Microsoft retail x64/x86 images and matching public PDBs:
//! - Windows 10 `10.0.19041` x86 & x64 `win32kfull.sys` + `win32kfull.pdb`:
//!   - `_NtUserEnableMouseInputForCursorSuppression@4` (x86 `0x9f402`, 1 × 4-byte
//!     arg) and `_NtUserIsMouseInputEnabled@0` (x86 `0x155bba`, 0 args).
//!   - `NtUserEnableMouseInputForCursorSuppression` (x64 `0x4dac0..0x4db7e`,
//!     cold `0x17752c`): checks `((enable != 0) as u32) == enable`
//!     (`ERROR_INVALID_PARAMETER = 0x57`), switches on `gCursorSuppressionState`
//!     (`0x330ce8`): `1 | 5` with `enable == 1` clears `W32PROCESS+0x334` bit
//!     `0x13` and calls `TransitionCursorSuppressionState(2, 1)`; `2 | 4 | 6 | 8`
//!     with `enable == 0` sets bit `0x13` and calls
//!     `TransitionCursorSuppressionState(1, 1)`; other states/no-op directions
//!     return `TRUE` preserving `LastError`.
//!   - `NtUserIsMouseInputEnabled` (`0x1fe430`): returns `((state - 1) & !4) != 0`,
//!     i.e. `FALSE` iff `state == 1` (`HiddenIgnoreMouse`) or `5`
//!     (`VisibleTransitioningIgnoreMouse`).
//!   - `_GetCursorInfo` (`0x402f6`), `xxxMoveEventAbsolute` (`0x3c0f8`, `0x3c337`
//!     -> `TransitionCursorSuppressionState(8, 1)` iff `state == 2`), and
//!     `RenderCursor` (`0x1dab1f..0x1dab4b`, `0x1dac00..0x1dac14` -> skips
//!     `state == 1 | 5`, else `TransitionCursorSuppressionState(2, 0)`).
//! - Windows 11 `10.0.22000` x64 `win32kfull.sys` + `win32kfull.pdb`:
//!   - `NtUserEnableMouseInputForCursorSuppression` (`0xf09f0`),
//!     `TransitionCursorSuppressionState` (`0xf0ac0`),
//!     `NtUserIsMouseInputEnabled` (`0x1facf0`), `_GetCursorInfo` (`0xb69d8`):
//!     identical contract.
//! - Windows 11 `10.0.26100.863` x64 `win32kfull.sys` + `win32kfull.pdb`
//!   (`AD4A432B6CF0B6268BFD5143A39F4EFA`) and `win32kbase.sys` +
//!   `win32kbase.pdb` (`6D76500C9E5AA59812CC93815DB95EA2`):
//!   - `NtUserEnableMouseInputForCursorSuppression` (`0x236020..0x2362ea`):
//!     same strict `setne al; cmp eax, ebx` (`0x57`), session state
//!     `W32GetUserSessionState()+0x8bb4`, `W32PROCESS+0x328` bit `0x13`
//!     (cleared on process exit in `win32kbase!DestroyProcessInfo` `0xb4c74`).
//!   - `InputTraceLogging::CursorSuppressionToString` (`0x288cd4`): defines
//!     `0=Disabled`, `1=HiddenIgnoreMouse`, `2=HiddenWaitingForMouse`,
//!     `3=HiddenPenHidden`, `4=HiddenTransitioningVisible`,
//!     `5=VisibleTransitioningIgnoreMouse`,
//!     `6=VisibleTransitioningWaitingForMouse`,
//!     `7=VisibleTransitioningPenHidden`, `8=Visible`, `9=Uninitialized`,
//!     `10=Initialized`.
//!   - `NtUserIsMouseInputEnabled` (`0x2a23a0`): returns `FALSE` iff state is
//!     `1` or `5`, else `TRUE`.
//!   - `_GetCursorInfo` (`0x76114..0x7626c`): sets `CURSOR_SUPPRESSED (0x2)`
//!     (skipping `CURSOR_SHOWING = 0x1`) iff state is `1 | 2 | 3 | 5 | 6`,
//!     while still writing `hCursor` and `ptScreenPos`.
//!   - `xxxMoveEventAbsolute` (`0x2a59e`, `0x2ad52`, `0x2adf2`): calls
//!     `TransitionCursorSuppressionState(8, 1)` iff `state == 2`.
//!   - `win32kbase!CTouchProcessor::{GenerateEnterMessages, GenerateDepartureMessage}`
//!     (`0x15d980`, `0x15d682`) -> `ApiSetEditionSendCursorSuppressionUpdate`.
//! - Retail `user32.dll` + `user32.pdb` (`20E5AE406791F46E08CB670A76AD4B7B`
//!   RVA `0x73600`, `A5B0C75DF61B7F59C22DF9AE5F2D1C85` RVA `0x748b0`,
//!   `C8B24324E0A0473D81F3C7C9ABA2064D` RVA `0x33960`) and `win32u.dll`
//!   (`D6780218E958FD900CE953D6372E2FA3`, ord `915`, RVA `0x92d0`):
//!   - `user32.dll` ordinal `#2519` is strictly `-noname` and forwards
//!     directly (`jmp [__imp_NtUserEnableMouseInputForCursorSuppression]`) to
//!     `win32u!NtUserEnableMouseInputForCursorSuppression`, matching sibling
//!     ordinal `#2520` -> `win32u!NtUserIsMouseInputEnabled`.
//!
//! # Lock ordering
//! Lock-free (`AtomicU8` with `Acquire`/`AcqRel` CAS); safe to invoke from
//! any thread or lock context without participating in `window::table()` or
//! `input` mutex hierarchies.

use crate::types::{err, BOOL, FALSE, TRUE};
use crate::user32::set_error;
use std::sync::atomic::{AtomicU8, Ordering};

/// Retail `CURSOR_SUPPRESSION_STATE` values (`InputTraceLogging::CursorSuppressionToString`).
///
/// The guest-local runtime settles transitions synchronously rather than
/// deferring via a separate kernel RIT worker thread, so `Visible (8) ->
/// HiddenIgnoreMouse (1)` and `HiddenIgnoreMouse (1) -> HiddenWaitingForMouse (2)`
/// immediately reach their settled state with identical observable results on
/// `NtUserIsMouseInputEnabled`, `GetCursorInfo`, touch injection, and mouse move.
const STATE_DISABLED: u8 = 0;
const STATE_HIDDEN_IGNORE_MOUSE: u8 = 1;
const STATE_HIDDEN_WAITING_FOR_MOUSE: u8 = 2;
const STATE_HIDDEN_PEN_HIDDEN: u8 = 3;
const STATE_VISIBLE: u8 = 8;

const PT_TOUCH: u32 = 2;
const PT_PEN: u32 = 3;

static CURSOR_SUPPRESSION_STATE: AtomicU8 = AtomicU8::new(STATE_VISIBLE);

/// Enables (`TRUE`) or disables (`FALSE`) mouse-movement unsuppression of the
/// guest desktop cursor (`win32kfull!NtUserEnableMouseInputForCursorSuppression`,
/// `10.0.19041` RVA `0x4dac0`, `10.0.22000` RVA `0xf09f0`, `10.0.26100.863`
/// RVA `0x236020`; forwarded by `user32.dll` ordinal `#2519`).
pub unsafe extern "win64" fn NtUserEnableMouseInputForCursorSuppression(enable: BOOL) -> BOOL {
    // Retail `setne al; cmp eax, ebx` strictly requires 0 (FALSE) or 1 (TRUE).
    if enable != FALSE && enable != TRUE {
        set_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }

    if enable == FALSE {
        // From HiddenWaitingForMouse (2) or Visible (8) -> HiddenIgnoreMouse (1).
        // Disabled (0), HiddenIgnoreMouse (1), and HiddenPenHidden (3) are no-ops.
        let _ = CURSOR_SUPPRESSION_STATE.fetch_update(Ordering::AcqRel, Ordering::Acquire, |cur| {
            match cur {
                STATE_HIDDEN_WAITING_FOR_MOUSE | STATE_VISIBLE => Some(STATE_HIDDEN_IGNORE_MOUSE),
                _ => None,
            }
        });
    } else {
        // From HiddenIgnoreMouse (1) -> HiddenWaitingForMouse (2).
        // Disabled (0), HiddenWaitingForMouse (2), HiddenPenHidden (3), and Visible (8) are no-ops.
        let _ = CURSOR_SUPPRESSION_STATE.fetch_update(Ordering::AcqRel, Ordering::Acquire, |cur| {
            match cur {
                STATE_HIDDEN_IGNORE_MOUSE => Some(STATE_HIDDEN_WAITING_FOR_MOUSE),
                _ => None,
            }
        });
    }

    TRUE
}

/// Consumer hook for `win32u!NtUserIsMouseInputEnabled` / `user32!#2520`
/// (`win32kfull!NtUserIsMouseInputEnabled`, `10.0.19041` RVA `0x1fe430`,
/// `10.0.26100.863` RVA `0x2a23a0`).
///
/// Returns `false` iff the cursor-suppression state is `HiddenIgnoreMouse`.
#[inline]
pub(crate) fn is_mouse_input_enabled() -> bool {
    CURSOR_SUPPRESSION_STATE.load(Ordering::Acquire) != STATE_HIDDEN_IGNORE_MOUSE
}

/// Consumer hook for `user32!GetCursorInfo` / `win32u!NtUserGetCursorInfo`
/// (`win32kfull!_GetCursorInfo`, `10.0.19041` RVA `0x402f6`, `10.0.26100.863`
/// RVA `0x76114`).
///
/// When `true`, `CURSORINFO.flags` must report `CURSOR_SUPPRESSED (0x2)`
/// without `CURSOR_SHOWING (0x1)`, while preserving `hCursor` and `ptScreenPos`.
#[inline]
pub(crate) fn is_cursor_suppressed() -> bool {
    super::ink323::is_pen_cursor_force_hidden()
        || matches!(
            CURSOR_SUPPRESSION_STATE.load(Ordering::Acquire),
            STATE_HIDDEN_IGNORE_MOUSE | STATE_HIDDEN_WAITING_FOR_MOUSE | STATE_HIDDEN_PEN_HIDDEN
        )
}

/// Consumer hook for guest touch/pen pointer injection
/// (`user32::input::touch::injection::inject`), matching
/// `win32kfull!RenderCursor` (`10.0.19041` `0x1dab1f..0x1dab4b`, `10.0.26100`
/// `0x1941a8..0x194246`) and
/// `win32kbase!CTouchProcessor::{GenerateEnterMessages, GenerateDepartureMessage}`.
///
/// Transitions `Visible` (or `HiddenPenHidden`) into `HiddenWaitingForMouse`
/// without overriding `HiddenIgnoreMouse` or `Disabled`.
pub(crate) fn on_guest_pointer_input(pointer_type: u32) {
    if pointer_type != PT_TOUCH && pointer_type != PT_PEN {
        return;
    }
    let _ =
        CURSOR_SUPPRESSION_STATE.fetch_update(
            Ordering::AcqRel,
            Ordering::Acquire,
            |cur| match cur {
                STATE_VISIBLE | STATE_HIDDEN_PEN_HIDDEN => Some(STATE_HIDDEN_WAITING_FOR_MOUSE),
                STATE_DISABLED | STATE_HIDDEN_IGNORE_MOUSE | STATE_HIDDEN_WAITING_FOR_MOUSE => None,
                _ => None,
            },
        );
}

/// Consumer hook for accepted guest mouse movement
/// (`user32::input::inject::mouse` when `code == wm::MOUSEMOVE`), matching
/// `win32kfull!xxxMoveEventAbsolute` (`10.0.19041` `0x3c0f8`/`0x3c347`,
/// `10.0.26100.863` `0x2a59e`/`0x2adf9`).
///
/// Transitions ONLY `HiddenWaitingForMouse (2)` -> `Visible (8)`. Does not
/// unsuppress while `HiddenIgnoreMouse (1)` is active.
#[inline]
pub(crate) fn on_guest_mouse_move() {
    let _ = CURSOR_SUPPRESSION_STATE.compare_exchange(
        STATE_HIDDEN_WAITING_FOR_MOUSE,
        STATE_VISIBLE,
        Ordering::AcqRel,
        Ordering::Acquire,
    );
}

/// Resets guest cursor-suppression state to `Visible (8)` between unit tests
/// sharing a single host process.
#[cfg(test)]
pub(crate) fn reset_cursor_suppression_for_test() {
    CURSOR_SUPPRESSION_STATE.store(STATE_VISIBLE, Ordering::Release);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::win32u::{
        NtUserGetCursorInfo, NtUserInjectMouseInput, NtUserInjectPointerInput,
        NtUserInjectTouchInput, NtUserIsMouseInputEnabled, NtUserRemoveInjectionDevice,
    };
    use crate::teb;
    use crate::types::{HANDLE, HWND, LPCWSTR};
    use crate::user32::{
        class, cursor, input, misc, window, ws, POINT, WNDPROC_HANDLE_DEF_WINDOW_W,
    };
    use std::mem::size_of;
    use std::ptr::{null, null_mut};

    const CURSOR_SHOWING: u32 = 0x0000_0001;
    const CURSOR_SUPPRESSED: u32 = 0x0000_0002;
    const POINTER_FEEDBACK_NONE: u32 = 3;
    const MOUSEEVENTF_MOVE: u32 = 0x0001;
    const MOUSEEVENTF_LEFTDOWN: u32 = 0x0002;
    const MOUSEEVENTF_LEFTUP: u32 = 0x0004;
    const IDC_ARROW: usize = 32512;

    struct SuppressionResetGuard;

    impl SuppressionResetGuard {
        fn new() -> Self {
            reset_cursor_suppression_for_test();
            Self
        }
    }

    impl Drop for SuppressionResetGuard {
        fn drop(&mut self) {
            reset_cursor_suppression_for_test();
        }
    }

    fn wide_z(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    unsafe fn query_cursor_info_user32() -> cursor::CURSORINFO {
        let mut ci = cursor::CURSORINFO {
            cb_size: size_of::<cursor::CURSORINFO>() as u32,
            flags: 0xFFFF_FFFF,
            cursor: 0,
            pos: POINT { x: 0, y: 0 },
        };
        assert_eq!(cursor::GetCursorInfo(&mut ci), TRUE);
        ci
    }

    unsafe fn query_cursor_info_win32u() -> cursor::CURSORINFO {
        let mut ci = cursor::CURSORINFO {
            cb_size: size_of::<cursor::CURSORINFO>() as u32,
            flags: 0xFFFF_FFFF,
            cursor: 0,
            pos: POINT { x: 0, y: 0 },
        };
        assert_eq!(NtUserGetCursorInfo(&mut ci), TRUE);
        ci
    }

    unsafe fn ensure_visible_cursor() -> usize {
        let arrow = cursor::LoadCursorW(null_mut(), IDC_ARROW as LPCWSTR);
        assert_ne!(arrow, 0);
        let _ = cursor::SetCursor(arrow);
        while cursor::ShowCursor(TRUE) < 0 {}
        // Undo the extra increment above 0 while keeping count >= 0.
        let count = cursor::ShowCursor(FALSE);
        if count < 0 {
            let _ = cursor::ShowCursor(TRUE);
        }
        arrow
    }

    unsafe fn send_mouse_input(dx: i32, dy: i32, flags: u32) {
        let mut input_rec = [0u8; 40];
        input_rec[0..4].copy_from_slice(&0u32.to_le_bytes()); // INPUT_MOUSE
        input_rec[8..12].copy_from_slice(&dx.to_le_bytes());
        input_rec[12..16].copy_from_slice(&dy.to_le_bytes());
        input_rec[20..24].copy_from_slice(&flags.to_le_bytes());
        assert_eq!(misc::SendInput(1, input_rec.as_ptr(), 40), 1);
    }

    unsafe fn inject_nt_mouse_move(dx: i32, dy: i32) {
        let mut mi = [0u8; 32];
        mi[0..4].copy_from_slice(&dx.to_le_bytes());
        mi[4..8].copy_from_slice(&dy.to_le_bytes());
        mi[12..16].copy_from_slice(&MOUSEEVENTF_MOVE.to_le_bytes());
        assert_eq!(NtUserInjectMouseInput(mi.as_ptr(), 1), TRUE);
    }

    fn build_touch_info(id: u32, x: i32, y: i32, flags: u32) -> [u8; 144] {
        let mut buf = [0u8; 144];
        buf[0..4].copy_from_slice(&PT_TOUCH.to_le_bytes());
        buf[4..8].copy_from_slice(&id.to_le_bytes());
        buf[12..16].copy_from_slice(&flags.to_le_bytes());
        buf[32..36].copy_from_slice(&x.to_le_bytes());
        buf[36..40].copy_from_slice(&y.to_le_bytes());
        buf[100..104].copy_from_slice(&7u32.to_le_bytes());
        buf[104..108].copy_from_slice(&(x - 2).to_le_bytes());
        buf[108..112].copy_from_slice(&(y - 2).to_le_bytes());
        buf[112..116].copy_from_slice(&(x + 2).to_le_bytes());
        buf[116..120].copy_from_slice(&(y + 2).to_le_bytes());
        buf[136..140].copy_from_slice(&90u32.to_le_bytes());
        buf[140..144].copy_from_slice(&512u32.to_le_bytes());
        buf
    }

    fn build_touch_pti(id: u32, x: i32, y: i32, flags: u32) -> [u8; 152] {
        let mut buf = [0u8; 152];
        buf[0..4].copy_from_slice(&PT_TOUCH.to_le_bytes());
        let touch = build_touch_info(id, x, y, flags);
        buf[8..152].copy_from_slice(&touch);
        buf
    }

    fn build_pen_pti(x: i32, y: i32, flags: u32, pressure: u32) -> [u8; 152] {
        let mut buf = [0u8; 152];
        buf[0..4].copy_from_slice(&PT_PEN.to_le_bytes());
        buf[8..12].copy_from_slice(&PT_PEN.to_le_bytes());
        buf[20..24].copy_from_slice(&flags.to_le_bytes());
        buf[40..44].copy_from_slice(&x.to_le_bytes());
        buf[44..48].copy_from_slice(&y.to_le_bytes());
        buf[108..112].copy_from_slice(&1u32.to_le_bytes());
        buf[112..116].copy_from_slice(&pressure.to_le_bytes());
        buf
    }

    unsafe fn make_window(name: &str) -> (HWND, Vec<u16>) {
        let cls = wide_z(name);
        let wc = class::WNDCLASSEX {
            cb_size: size_of::<class::WNDCLASSEX>() as u32,
            style: 0,
            wndproc: WNDPROC_HANDLE_DEF_WINDOW_W,
            cls_extra: 0,
            wnd_extra: 0,
            instance: 0,
            icon: 0,
            cursor: 0,
            background: 0,
            menu_name: 0,
            class_name: cls.as_ptr() as usize,
            icon_sm: 0,
        };
        let _ = class::RegisterClassExW(&wc);
        let h = window::CreateWindowExW(
            0,
            cls.as_ptr(),
            null(),
            ws::POPUP | ws::VISIBLE,
            24,
            24,
            260,
            200,
            null_mut(),
            0,
            null_mut(),
            null_mut(),
        );
        assert!(!h.is_null());
        (h, cls)
    }

    #[test]
    fn strict_bool_validation_and_last_error_preservation() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let _reset = SuppressionResetGuard::new();

        unsafe {
            let _arrow = ensure_visible_cursor();

            // Non-boolean values (anything other than 0 or 1) must fail with
            // ERROR_INVALID_PARAMETER without mutating state.
            for bad in [2, 3, 0x100, i32::MAX, -1] {
                teb::set_last_error(0);
                assert_eq!(NtUserEnableMouseInputForCursorSuppression(bad), FALSE);
                assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
                assert_eq!(NtUserIsMouseInputEnabled(), TRUE);
                assert_eq!(query_cursor_info_user32().flags, CURSOR_SHOWING);
            }

            // Valid TRUE from Visible is a no-op returning TRUE and preserving LastError.
            teb::set_last_error(0x2930_0001);
            assert_eq!(NtUserEnableMouseInputForCursorSuppression(TRUE), TRUE);
            assert_eq!(teb::last_error(), 0x2930_0001);
            assert_eq!(NtUserIsMouseInputEnabled(), TRUE);
            assert_eq!(query_cursor_info_user32().flags, CURSOR_SHOWING);

            // Valid FALSE transitions Visible -> HiddenIgnoreMouse preserving LastError.
            teb::set_last_error(0x2930_0002);
            assert_eq!(NtUserEnableMouseInputForCursorSuppression(FALSE), TRUE);
            assert_eq!(teb::last_error(), 0x2930_0002);
            assert_eq!(NtUserIsMouseInputEnabled(), FALSE);
            assert_eq!(query_cursor_info_user32().flags, CURSOR_SUPPRESSED);

            // Invalid values while suppressed must fail without re-enabling mouse input.
            for bad in [2, -1] {
                teb::set_last_error(0);
                assert_eq!(NtUserEnableMouseInputForCursorSuppression(bad), FALSE);
                assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
                assert_eq!(NtUserIsMouseInputEnabled(), FALSE);
                assert_eq!(query_cursor_info_user32().flags, CURSOR_SUPPRESSED);
            }

            // Idempotent FALSE stays HiddenIgnoreMouse and preserves LastError.
            teb::set_last_error(0x2930_0003);
            assert_eq!(NtUserEnableMouseInputForCursorSuppression(FALSE), TRUE);
            assert_eq!(teb::last_error(), 0x2930_0003);
            assert_eq!(NtUserIsMouseInputEnabled(), FALSE);

            // Valid TRUE transitions HiddenIgnoreMouse -> HiddenWaitingForMouse preserving LastError.
            teb::set_last_error(0x2930_0004);
            assert_eq!(NtUserEnableMouseInputForCursorSuppression(TRUE), TRUE);
            assert_eq!(teb::last_error(), 0x2930_0004);
            assert_eq!(NtUserIsMouseInputEnabled(), TRUE);
            assert_eq!(query_cursor_info_user32().flags, CURSOR_SUPPRESSED);

            // Idempotent TRUE in HiddenWaitingForMouse stays suppressed until mouse move.
            teb::set_last_error(0x2930_0005);
            assert_eq!(NtUserEnableMouseInputForCursorSuppression(TRUE), TRUE);
            assert_eq!(teb::last_error(), 0x2930_0005);
            assert_eq!(query_cursor_info_user32().flags, CURSOR_SUPPRESSED);
        }
    }

    #[test]
    fn mouse_move_and_cursor_info_consumers_respect_suppression_state() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let _reset = SuppressionResetGuard::new();

        unsafe {
            let arrow = ensure_visible_cursor();

            let ci0 = query_cursor_info_win32u();
            assert_eq!(ci0.flags, CURSOR_SHOWING);
            assert_eq!(ci0.cursor, arrow);
            assert_eq!(NtUserIsMouseInputEnabled(), TRUE);

            // Disable mouse input for cursor suppression: Visible -> HiddenIgnoreMouse.
            assert_eq!(NtUserEnableMouseInputForCursorSuppression(FALSE), TRUE);
            assert_eq!(NtUserIsMouseInputEnabled(), FALSE);

            let ci1 = query_cursor_info_win32u();
            assert_eq!(ci1.flags, CURSOR_SUPPRESSED);
            assert_eq!(ci1.cursor, arrow);

            // All guest mouse-move paths and SetCursorPos must NOT unsuppress
            // while in HiddenIgnoreMouse.
            send_mouse_input(5, 3, MOUSEEVENTF_MOVE);
            misc::mouse_event(MOUSEEVENTF_MOVE, 4, 2, 0, 0);
            inject_nt_mouse_move(3, 1);
            assert_eq!(cursor::SetCursorPos(120, 130), TRUE);
            assert_eq!(NtUserIsMouseInputEnabled(), FALSE);
            assert_eq!(query_cursor_info_user32().flags, CURSOR_SUPPRESSED);
            assert_eq!(query_cursor_info_win32u().flags, CURSOR_SUPPRESSED);

            // Re-enable mouse input: HiddenIgnoreMouse -> HiddenWaitingForMouse.
            // Cursor remains CURSOR_SUPPRESSED until actual mouse movement arrives.
            assert_eq!(NtUserEnableMouseInputForCursorSuppression(TRUE), TRUE);
            assert_eq!(NtUserIsMouseInputEnabled(), TRUE);
            assert_eq!(query_cursor_info_user32().flags, CURSOR_SUPPRESSED);

            // Programmatic SetCursorPos and bare button clicks without movement
            // do not unsuppress.
            assert_eq!(cursor::SetCursorPos(140, 150), TRUE);
            send_mouse_input(0, 0, MOUSEEVENTF_LEFTDOWN);
            send_mouse_input(0, 0, MOUSEEVENTF_LEFTUP);
            assert_eq!(query_cursor_info_user32().flags, CURSOR_SUPPRESSED);

            // Real guest mouse movement unsuppresses HiddenWaitingForMouse -> Visible.
            send_mouse_input(6, 4, MOUSEEVENTF_MOVE);
            let ci2 = query_cursor_info_win32u();
            assert_eq!(ci2.flags, CURSOR_SHOWING);
            assert_eq!(ci2.cursor, arrow);
            assert_eq!(NtUserIsMouseInputEnabled(), TRUE);
        }
    }

    #[test]
    fn guest_touch_and_synthetic_pointer_injection_integrate_with_cursor_suppression() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let _reset = SuppressionResetGuard::new();

        unsafe {
            let _arrow = ensure_visible_cursor();
            let (hwnd, cls) = make_window("suppress293_touch_wnd");
            assert_eq!(
                input::InitializeTouchInjection(4, POINTER_FEEDBACK_NONE),
                TRUE
            );

            // 1. Touch injection from Visible -> HiddenWaitingForMouse.
            let down = build_touch_info(1, 90, 90, 0x10006);
            let up = build_touch_info(1, 90, 90, 0x40000);
            assert_eq!(NtUserInjectTouchInput(1, down.as_ptr()), TRUE);
            assert_eq!(NtUserInjectTouchInput(1, up.as_ptr()), TRUE);
            assert_eq!(NtUserIsMouseInputEnabled(), TRUE);
            assert_eq!(query_cursor_info_user32().flags, CURSOR_SUPPRESSED);

            // 2. Disabling mouse input from HiddenWaitingForMouse -> HiddenIgnoreMouse.
            assert_eq!(NtUserEnableMouseInputForCursorSuppression(FALSE), TRUE);
            assert_eq!(NtUserIsMouseInputEnabled(), FALSE);
            assert_eq!(query_cursor_info_user32().flags, CURSOR_SUPPRESSED);

            // Subsequent touch injection must NOT overwrite HiddenIgnoreMouse back to
            // HiddenWaitingForMouse (matching win32kfull!RenderCursor 0x1dab3d).
            assert_eq!(input::InjectTouchInput(1, down.as_ptr()), TRUE);
            assert_eq!(input::InjectTouchInput(1, up.as_ptr()), TRUE);
            assert_eq!(NtUserIsMouseInputEnabled(), FALSE);
            send_mouse_input(8, 2, MOUSEEVENTF_MOVE);
            assert_eq!(query_cursor_info_user32().flags, CURSOR_SUPPRESSED);
            assert_eq!(NtUserIsMouseInputEnabled(), FALSE);

            // 3. Re-enabling mouse input -> HiddenWaitingForMouse, then
            //    NtUserInjectMouseInput unsuppresses to Visible.
            assert_eq!(NtUserEnableMouseInputForCursorSuppression(TRUE), TRUE);
            assert_eq!(NtUserIsMouseInputEnabled(), TRUE);
            assert_eq!(query_cursor_info_user32().flags, CURSOR_SUPPRESSED);
            inject_nt_mouse_move(4, 4);
            assert_eq!(query_cursor_info_user32().flags, CURSOR_SHOWING);

            // 4. Synthetic PT_TOUCH device suppresses Visible -> HiddenWaitingForMouse.
            let touch_dev = input::CreateSyntheticPointerDevice(PT_TOUCH, 2, POINTER_FEEDBACK_NONE);
            assert_ne!(touch_dev, 0);
            let t_down = build_touch_pti(2, 110, 100, 0x10006);
            let t_up = build_touch_pti(2, 110, 100, 0x40000);
            assert_eq!(
                NtUserInjectPointerInput(touch_dev as HANDLE, t_down.as_ptr(), 1),
                TRUE
            );
            assert_eq!(
                NtUserInjectPointerInput(touch_dev as HANDLE, t_up.as_ptr(), 1),
                TRUE
            );
            assert_eq!(query_cursor_info_user32().flags, CURSOR_SUPPRESSED);
            assert_eq!(NtUserIsMouseInputEnabled(), TRUE);
            misc::mouse_event(MOUSEEVENTF_MOVE, 3, 3, 0, 0);
            assert_eq!(query_cursor_info_user32().flags, CURSOR_SHOWING);
            assert_eq!(NtUserRemoveInjectionDevice(touch_dev as HANDLE), TRUE);

            // 5. Synthetic PT_PEN device suppresses Visible -> HiddenWaitingForMouse,
            //    and never clobbers HiddenIgnoreMouse.
            let pen_dev = input::CreateSyntheticPointerDevice(PT_PEN, 1, POINTER_FEEDBACK_NONE);
            assert_ne!(pen_dev, 0);
            let p_down = build_pen_pti(120, 110, 0x10006, 512);
            let p_up = build_pen_pti(120, 110, 0x40000, 0);
            assert_eq!(
                NtUserInjectPointerInput(pen_dev as HANDLE, p_down.as_ptr(), 1),
                TRUE
            );
            assert_eq!(
                NtUserInjectPointerInput(pen_dev as HANDLE, p_up.as_ptr(), 1),
                TRUE
            );
            assert_eq!(query_cursor_info_user32().flags, CURSOR_SUPPRESSED);
            assert_eq!(NtUserEnableMouseInputForCursorSuppression(FALSE), TRUE);
            assert_eq!(
                NtUserInjectPointerInput(pen_dev as HANDLE, p_down.as_ptr(), 1),
                TRUE
            );
            assert_eq!(
                NtUserInjectPointerInput(pen_dev as HANDLE, p_up.as_ptr(), 1),
                TRUE
            );
            assert_eq!(NtUserIsMouseInputEnabled(), FALSE);
            assert_eq!(NtUserEnableMouseInputForCursorSuppression(TRUE), TRUE);
            send_mouse_input(2, 2, MOUSEEVENTF_MOVE);
            assert_eq!(query_cursor_info_user32().flags, CURSOR_SHOWING);
            assert_eq!(NtUserRemoveInjectionDevice(pen_dev as HANDLE), TRUE);

            assert_eq!(window::DestroyWindow(hwnd), TRUE);
            assert_eq!(class::UnregisterClassW(cls.as_ptr(), null_mut()), TRUE);
        }
    }

    #[test]
    fn cross_thread_cursor_suppression_state_is_session_shared() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let _reset = SuppressionResetGuard::new();

        unsafe {
            let _arrow = ensure_visible_cursor();
            assert_eq!(NtUserIsMouseInputEnabled(), TRUE);
            assert_eq!(query_cursor_info_user32().flags, CURSOR_SHOWING);

            std::thread::spawn(|| {
                assert_eq!(NtUserEnableMouseInputForCursorSuppression(FALSE), TRUE);
            })
            .join()
            .unwrap();

            assert_eq!(NtUserIsMouseInputEnabled(), FALSE);
            assert_eq!(query_cursor_info_user32().flags, CURSOR_SUPPRESSED);

            std::thread::spawn(|| {
                assert_eq!(NtUserEnableMouseInputForCursorSuppression(TRUE), TRUE);
            })
            .join()
            .unwrap();

            assert_eq!(NtUserIsMouseInputEnabled(), TRUE);
            assert_eq!(query_cursor_info_user32().flags, CURSOR_SUPPRESSED);

            send_mouse_input(5, 0, MOUSEEVENTF_MOVE);
            assert_eq!(query_cursor_info_user32().flags, CURSOR_SHOWING);
        }
    }
}
