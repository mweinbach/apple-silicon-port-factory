//! Guest-local Win64 `win32u.dll` StartGlass AppStarting feedback cursor
//! syscall (`win32u::glass297`, forwarded by `user32!ShowStartGlass`).
//!
//! # Implemented export (1 `win32u.dll` syscall, forwarded by `user32!ShowStartGlass`)
//! - `win32u!NtUserShowStartGlass(dw_timeout: u32) -> BOOL`
//!   (direct target of named export `user32!ShowStartGlass`; Wine 12
//!   `user32.spec` line 1134 `@ stub ShowStartGlass`, no fixed ordinal):
//!   always returns `TRUE` (`1`) while preserving `LastError`, sets the
//!   current process's `W32PF_STARTGLASS` (`0x0400`) and `W32PF_APPSTARTING`
//!   (`0x0004`) feedback cursor state (`zzzShowStartGlass` ->
//!   `zzzCalcStartCursorHide`), and recomputes the guest effective cursor
//!   image (`zzzUpdateCursorImage`):
//!   - `1..=0x8000_0000`: activates StartGlass until `now + dw_timeout` ms
//!     (overwriting any prior deadline for this process, matching retail
//!     `ppi->dwTimeStartCursorHide = now + dwTimeout`).
//!   - `0` or `>= 0x8000_0001` (signed `(now - (now + dw_timeout)) > 0` or
//!     `gtimeStartCursorHide <= now`): immediately clears `W32PF_APPSTARTING`
//!     and cancels StartGlass.
//!
//! # Observable guest consumers (zero host cursor/policy interference)
//! - `user32!GetCursorInfo` / `win32u!NtUserGetCursorInfo` (via
//!   [`effective_cursor_for`]): while StartGlass is active and unexpired,
//!   `ShowCursor` display count `>= 0` (and not hidden via
//!   `NtUserHideCursorNoCapture`), and the queue cursor is `IDC_ARROW`
//!   (`32512`), `OCR_CD` (`32663`), or `IDC_APPSTARTING` (`32650`), reports
//!   materialized `IDC_APPSTARTING` (`0x0006_7F8A`) in `CURSORINFO.hCursor`
//!   (usable with `GetCursorFrameInfo` / `GetIconInfo`). Non-arrow cursors
//!   (e.g. `IDC_IBEAM`, custom cursors, `NULL`) and hidden cursors
//!   (`ShowCursor < 0` / `NtUserHideCursorNoCapture`) are never overridden.
//! - `user32!GetCursor` / `win32u!NtUserGetCursor`: continues returning the
//!   thread/queue's raw cursor (`pti->pq->spcurCurrent`, e.g. `IDC_ARROW`),
//!   matching retail `win32kfull!NtUserGetCursor` (`0x20b8e0`).
//! - Cursor suppression (`win32u::suppress293` + `NtUserIsMouseInputEnabled`):
//!   `NtUserShowStartGlass` never unsuppresses `gCursorSuppressionState`. Per
//!   retail `_GetCursorInfo` (`0x7615c..0x76198`), while suppressed,
//!   `CURSORINFO.flags` reports `CURSOR_SUPPRESSED (0x2)` (without
//!   `CURSOR_SHOWING`) while `CURSORINFO.hCursor` still reflects the effective
//!   logical cursor (`IDC_APPSTARTING` while active, reverting to `IDC_ARROW`
//!   on cancel/expiry).
//! - Message pump (`GetMessage*` / `PeekMessage*` /
//!   `NtUserRealInternalGetMessage` -> [`on_message_pump_entered`]): clears
//!   `W32PF_APPSTARTING` (`0x0004`) and updates the effective cursor image,
//!   matching retail `win32kfull!xxxRealInternalGetMessage` (`0x74f1f..0x74f36`).
//! - `SetWinEventHook` subscribers: effective cursor image transitions emit
//!   `EVENT_OBJECT_NAMECHANGE` (`0x800C`), `EVENT_OBJECT_SHOW` (`0x8002`), or
//!   `EVENT_OBJECT_HIDE` (`0x8003`) with `hwnd = NULL`,
//!   `idObject = OBJID_CURSOR (-9)`, `idChild = CHILDID_SELF (0)`, matching
//!   retail `win32kfull!zzzUpdateCursorImage` (`0x6fbf2..0x6fc3a`). All locks
//!   are released before invoking guest callbacks, recursion depth is bounded,
//!   and post-callback revalidation aligns cached cursor state against live
//!   generation and cursor state so re-entrant callback mutations are never
//!   clobbered.
//!
//! # Primary factual ABI & consumer evidence (static retail PE/PDB analysis)
//! Verified against Microsoft retail x64/x86 images and matching public PDBs:
//! - Windows 11 `10.0.26100.863` x64 `win32kfull.sys` + `win32kfull.pdb`
//!   (`AD4A432B6CF0B6268BFD5143A39F4EFA1`) and `win32kbase.sys`:
//!   - `NtUserShowStartGlass` (`0x2a8b40..0x2a8b76`): `EnterCrit` ->
//!     `zzzShowStartGlass(ecx)` -> `movsxd rbx, eax` -> `LeaveCrit` -> ret.
//!   - `zzzShowStartGlass` (`0x297aa8..0x297c50`): tests `W32PF_STARTGLASS`
//!     (bit `0xa` at `ppi+0xc`), sets `gdwPUDFlags |= 1<<0x1b` and bit `8` on
//!     repeat call, sets bit `0xa`, calls `zzzCalcStartCursorHide(ppi, timeout)`,
//!     returns `1` (`TRUE`) without setting `LastError`.
//!   - `zzzCalcStartCursorHide` (`0x1bb7e0..0x1bb98c`): sets `W32PF_APPSTARTING`
//!     (`0x4`), stores `now + timeout` at `ppi+0x18`, expires any entry with
//!     `(int32_t)(now - deadline) > 0`, clears `gtimeStartCursorHide` (`+0x8b58`)
//!     when `<= now` (so `dwTimeout == 0` cancels immediately), calls
//!     `zzzUpdateCursorImage`.
//!   - `zzzUpdateCursorImage` (`0x6f990..0x6fea7`): requires `iCursorLevel >= 0`,
//!     when `gtimeStartCursorHide != 0` checks `spcurCurrent` against
//!     `gasyscur[0]` (`OCR_NORMAL = 32512`), `gasyscur[16]` (`32663`), or
//!     `gasyscur[11]` (`OCR_APPSTARTING = 32650`), substitutes `gasyscur[11]`
//!     into `gpcurLogCurrent` (`+0x8ba0`) and `gpcurPhysCurrent` (`+0x8ba8`),
//!     and dispatches `xxxWindowEvent(0x800C / 0x8002 / 0x8003, NULL, -9, 0)`
//!     only when `gpcurPhysCurrent` actually changes.
//!   - `_GetCursorInfo` (`0x76114..0x7626c`): sets `CURSOR_SUPPRESSED (0x2)`
//!     when suppressed else `CURSOR_SHOWING (0x1)` if `gpcurPhysCurrent != NULL`,
//!     and always reads `ci.hCursor` from `gpcurLogCurrent` (`+0x8ba0`).
//!   - `NtUserGetCursor` (`0x20b8e0..0x20b933`): returns `pti->pq->spcurCurrent`
//!     directly (unaffected by StartGlass).
//!   - `xxxRealInternalGetMessage` (`0x74f1f..0x74f36`): clears `W32PF_APPSTARTING`
//!     (`0x4`) and calls `zzzCalcStartCursorHide(NULL, 0)`.
//!   - `OnHideAppStartCursor` (`0x287c20..0x287cb3`): checks `now >= gtimeStartCursorHide`
//!     and calls `zzzCalcStartCursorHide(NULL, 0)`.
//! - Windows 11 `10.0.22000` x64 `win32kfull.sys` (`0x201e80`) and Windows 10
//!   `10.0.19041` x86 `_zzzShowStartGlass@4` (`0x13285f`, 1 × 4-byte arg) &
//!   x64 `zzzShowStartGlass` (`0x1d35a0`), `zzzCalcStartCursorHide` (`0xaae00`),
//!   `zzzUpdateCursorImage` (`0xa8980..0xa8d25`): identical contract.
//! - Retail `user32.dll` + `user32.pdb` (`20E5AE40...` RVA `0x97a90`,
//!   `A5B0C75D...` RVA `0x9d9a0`; Win10 `C8B24324...` RVA `0x4d880` via
//!   `NtUserCallOneParam(dwTimeout, 0x4a)`) and `win32u.dll` (`D6780218...`
//!   ord `1437`, RVA `0xc3f0`): `user32!ShowStartGlass` is the sole USER32
//!   wrapper and tail-jumps directly to `win32u!NtUserShowStartGlass`.
//!
//! # Lock ordering
//! `GLASS_STATE` is a leaf lock; it is never held across `user32::cursor`,
//! `user32::misc::dispatch_win_event`, or any guest callback.

use crate::types::{BOOL, LPCWSTR, TRUE};
use crate::user32::{cursor, misc as u32_misc};
use std::cell::Cell;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

const SYSTEM_BASE: usize = 0x0006_0000;
const IDC_ARROW: u16 = 32512;
const IDC_APPSTARTING: u16 = 32650;
const OCR_CD: u16 = 32663;

const IDC_ARROW_HANDLE: usize = SYSTEM_BASE + IDC_ARROW as usize;
const IDC_APPSTARTING_HANDLE: usize = SYSTEM_BASE + IDC_APPSTARTING as usize;
const OCR_CD_HANDLE: usize = SYSTEM_BASE + OCR_CD as usize;

/// Largest `dwTimeout` whose signed 32-bit tick delta
/// `(now - (now + dwTimeout)) as i32` is non-positive (`-0x8000_0000 < 0`) in
/// retail `win32kfull!zzzCalcStartCursorHide`. Values `0` and `>= 0x8000_0001`
/// clear `gtimeStartCursorHide` immediately.
const MAX_ACTIVE_TIMEOUT_MS: u32 = 0x8000_0000;

const EVENT_OBJECT_SHOW: u32 = 0x8002;
const EVENT_OBJECT_HIDE: u32 = 0x8003;
const EVENT_OBJECT_NAMECHANGE: u32 = 0x800C;
const OBJID_CURSOR: i32 = -9;
const CHILDID_SELF: i32 = 0;

const MAX_CALLBACK_DEPTH: u32 = 4;

const W32PF_APPSTARTING: u32 = 0x0004;
const W32PF_FORCEOFFFEEDBACK: u32 = 0x0100;
const W32PF_STARTGLASS: u32 = 0x0400;

#[derive(Default)]
struct StartGlassState {
    /// Retail `W32PROCESS::W32PF_Flags` subset (`W32PF_APPSTARTING = 0x0004`,
    /// `W32PF_FORCEOFFFEEDBACK = 0x0100`, `W32PF_STARTGLASS = 0x0400`).
    flags: u32,
    /// Monotonic expiry corresponding to `gtimeStartCursorHide != 0`.
    deadline: Option<Instant>,
    /// Last effective cursor tracked for `zzzUpdateCursorImage` WinEvent
    /// transition detection (`0` when hidden/NULL).
    last_effective: Option<usize>,
    /// Monotonic state-change generation for post-callback revalidation.
    generation: u64,
}

static START_GLASS_USED: AtomicBool = AtomicBool::new(false);
static APP_STARTING_FAST: AtomicBool = AtomicBool::new(false);

thread_local! {
    static DISPATCH_DEPTH: Cell<u32> = const { Cell::new(0) };
}

fn state() -> &'static Mutex<StartGlassState> {
    static STATE: OnceLock<Mutex<StartGlassState>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(StartGlassState::default()))
}

#[inline]
fn is_start_glass_eligible(raw_cursor: usize) -> bool {
    matches!(
        raw_cursor,
        IDC_ARROW_HANDLE | IDC_APPSTARTING_HANDLE | OCR_CD_HANDLE
    )
}

#[inline]
fn effective_for_event(raw_cursor: usize, visible: bool, active: bool) -> usize {
    if !visible || raw_cursor == 0 {
        return 0;
    }
    if active && is_start_glass_eligible(raw_cursor) {
        IDC_APPSTARTING_HANDLE
    } else {
        raw_cursor
    }
}

#[inline]
fn transition_event(prev_eff: usize, next_eff: usize) -> Option<u32> {
    if prev_eff == next_eff {
        return None;
    }
    Some(if next_eff == 0 {
        EVENT_OBJECT_HIDE
    } else if prev_eff == 0 {
        EVENT_OBJECT_SHOW
    } else {
        EVENT_OBJECT_NAMECHANGE
    })
}

#[inline]
fn ensure_app_starting_handle() -> usize {
    // Materializes shared stock IDC_APPSTARTING (32650) without modifying LastError.
    let h = unsafe { cursor::LoadCursorW(null_mut(), IDC_APPSTARTING as LPCWSTR) };
    if h != 0 { h } else { IDC_APPSTARTING_HANDLE }
}

fn prune_expired(st: &mut StartGlassState, now: Instant) -> bool {
    if (st.flags & W32PF_APPSTARTING) == 0 {
        return false;
    }
    match st.deadline {
        Some(deadline) if now < deadline => true,
        _ => {
            st.flags &= !W32PF_APPSTARTING;
            st.deadline = None;
            st.generation = st.generation.wrapping_add(1);
            APP_STARTING_FAST.store(false, Ordering::Release);
            false
        }
    }
}

fn dispatch_cursor_transition(event: u32, expected_eff: usize, gen_before: u64) {
    let entered = DISPATCH_DEPTH.with(|d| {
        let cur = d.get();
        if cur >= MAX_CALLBACK_DEPTH {
            false
        } else {
            d.set(cur + 1);
            true
        }
    });
    if !entered {
        return;
    }

    struct DepthGuard;
    impl Drop for DepthGuard {
        fn drop(&mut self) {
            DISPATCH_DEPTH.with(|d| d.set(d.get().saturating_sub(1)));
        }
    }
    let _depth = DepthGuard;

    u32_misc::dispatch_win_event(event, 0, OBJID_CURSOR, CHILDID_SELF);

    // Callback revalidation: re-sample live cursor state and generation after
    // guest WinEvent callbacks return so re-entrant ShowStartGlass / SetCursor /
    // ShowCursor / PeekMessage mutations or timeout expiry are never clobbered
    // by stale pre-callback state.
    let (live_raw, live_visible) = cursor::raw_cursor_state();
    let live_now = Instant::now();
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    let live_active = prune_expired(&mut st, live_now);
    let live_eff = effective_for_event(live_raw, live_visible, live_active);
    if st.generation != gen_before || live_eff != expected_eff {
        st.last_effective = Some(live_eff);
    }
}

/// Starts or cancels the guest application-starting (`IDC_APPSTARTING`)
/// feedback cursor for `dw_timeout` milliseconds
/// (`win32kfull!NtUserShowStartGlass`, `10.0.26100.863` RVA `0x2a8b40`,
/// `10.0.22000` RVA `0x201e80`; direct target of `user32!ShowStartGlass`).
///
/// Always returns `TRUE` (`1`) and preserves `LastError`.
pub unsafe extern "win64" fn NtUserShowStartGlass(dw_timeout: u32) -> BOOL {
    START_GLASS_USED.store(true, Ordering::Release);
    let (raw_cursor, visible) = cursor::raw_cursor_state();
    let now = Instant::now();
    let activate = dw_timeout != 0 && dw_timeout <= MAX_ACTIVE_TIMEOUT_MS;

    let (prev_eff, next_eff, gen_snap) = {
        let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
        let prev_active = prune_expired(&mut st, now);
        let prev_eff = st
            .last_effective
            .unwrap_or_else(|| effective_for_event(raw_cursor, visible, prev_active));

        if (st.flags & W32PF_STARTGLASS) != 0 {
            st.flags |= W32PF_FORCEOFFFEEDBACK;
        }
        st.flags |= W32PF_STARTGLASS;

        if activate {
            st.deadline = now.checked_add(Duration::from_millis(dw_timeout as u64));
            if st.deadline.is_some() {
                st.flags |= W32PF_APPSTARTING;
                APP_STARTING_FAST.store(true, Ordering::Release);
            } else {
                st.flags &= !W32PF_APPSTARTING;
                APP_STARTING_FAST.store(false, Ordering::Release);
            }
        } else {
            st.flags &= !W32PF_APPSTARTING;
            st.deadline = None;
            APP_STARTING_FAST.store(false, Ordering::Release);
        }

        let next_active = (st.flags & W32PF_APPSTARTING) != 0;
        st.generation = st.generation.wrapping_add(1);
        let next_eff = effective_for_event(raw_cursor, visible, next_active);
        st.last_effective = Some(next_eff);
        (prev_eff, next_eff, st.generation)
    };

    if next_eff == IDC_APPSTARTING_HANDLE {
        let _ = ensure_app_starting_handle();
    }

    if let Some(event) = transition_event(prev_eff, next_eff) {
        dispatch_cursor_transition(event, next_eff, gen_snap);
    }

    TRUE
}

/// Guest `GetCursorInfo` reports the effective cursor, matching `win32kfull!zzzUpdateCursorImage`
/// (`0x6f990..0x6fea7`) and `win32kfull!_GetCursorInfo` (`0x76114..0x7626c`).
///
/// Substitutes `IDC_APPSTARTING` (`32650`) only when StartGlass is active and
/// unexpired, `visible` is `true` (`ShowCursor >= 0 && !NO_CAPTURE_HIDDEN`),
/// and `raw_cursor` is `IDC_ARROW` (`32512`), `OCR_CD` (`32663`), or
/// `IDC_APPSTARTING` (`32650`).
pub(crate) fn effective_cursor_for(raw_cursor: usize, visible: bool) -> usize {
    if !APP_STARTING_FAST.load(Ordering::Acquire) {
        return raw_cursor;
    }
    if !visible || !is_start_glass_eligible(raw_cursor) {
        let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
        let _ = prune_expired(&mut st, Instant::now());
        return raw_cursor;
    }
    let active = {
        let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
        let was_active = (st.flags & W32PF_APPSTARTING) != 0;
        let now_active = prune_expired(&mut st, Instant::now());
        if was_active && !now_active && st.last_effective == Some(IDC_APPSTARTING_HANDLE) {
            st.last_effective = Some(raw_cursor);
        }
        now_active
    };
    if active {
        ensure_app_starting_handle()
    } else {
        raw_cursor
    }
}

/// Consumer hook for `user32::cursor::{set_cursor, ShowCursor, hide_cursor_no_capture}`,
/// keeping StartGlass `zzzUpdateCursorImage` WinEvent notifications synchronized
/// with queue cursor and display-counter changes.
pub(crate) fn on_cursor_state_changed() {
    if !START_GLASS_USED.load(Ordering::Acquire) {
        return;
    }
    let (raw_cursor, visible) = cursor::raw_cursor_state();
    let now = Instant::now();
    let (prev_eff, next_eff, gen_snap) = {
        let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
        let active = prune_expired(&mut st, now);
        let next_eff = effective_for_event(raw_cursor, visible, active);
        let prev_eff = st.last_effective.unwrap_or(next_eff);
        if prev_eff == next_eff {
            st.last_effective = Some(next_eff);
            return;
        }
        st.generation = st.generation.wrapping_add(1);
        st.last_effective = Some(next_eff);
        (prev_eff, next_eff, st.generation)
    };

    if next_eff == IDC_APPSTARTING_HANDLE {
        let _ = ensure_app_starting_handle();
    }

    if let Some(event) = transition_event(prev_eff, next_eff) {
        dispatch_cursor_transition(event, next_eff, gen_snap);
    }
}

/// Consumer hook for `user32::message::{get_message, peek_message}`, matching
/// `win32kfull!xxxRealInternalGetMessage` (`10.0.19041` `0xb6519..0xb6528`,
/// `10.0.26100.863` `0x74f1f..0x74f36`): clears `W32PF_APPSTARTING` (`0x4`)
/// and recomputes the effective cursor image when the process pumps messages.
pub(crate) fn on_message_pump_entered() {
    if !APP_STARTING_FAST.load(Ordering::Acquire) {
        return;
    }
    let (raw_cursor, visible) = cursor::raw_cursor_state();
    let now = Instant::now();
    let (prev_eff, next_eff, gen_snap) = {
        let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
        let prev_active = prune_expired(&mut st, now);
        let prev_eff = st
            .last_effective
            .unwrap_or_else(|| effective_for_event(raw_cursor, visible, prev_active));

        st.flags &= !W32PF_APPSTARTING;
        st.deadline = None;
        APP_STARTING_FAST.store(false, Ordering::Release);
        st.generation = st.generation.wrapping_add(1);

        let next_eff = effective_for_event(raw_cursor, visible, false);
        st.last_effective = Some(next_eff);
        (prev_eff, next_eff, st.generation)
    };

    if let Some(event) = transition_event(prev_eff, next_eff) {
        dispatch_cursor_transition(event, next_eff, gen_snap);
    }
}

#[cfg(test)]
pub(crate) fn reset_start_glass_for_test() {
    APP_STARTING_FAST.store(false, Ordering::Release);
    START_GLASS_USED.store(false, Ordering::Release);
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    *st = StartGlassState::default();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::memory::{VirtualAlloc, VirtualFree, VirtualProtect};
    use crate::misc::win32u::suppress293::{
        self, NtUserEnableMouseInputForCursorSuppression,
    };
    use crate::misc::win32u::{
        NtUserGetCursor, NtUserGetCursorFrameInfo, NtUserGetCursorInfo,
        NtUserHideCursorNoCapture, NtUserInjectTouchInput, NtUserIsMouseInputEnabled,
        NtUserRealInternalGetMessage, NtUserSetCursor, NtUserShowCursor,
    };
    use crate::teb;
    use crate::types::{err, FALSE, HWND};
    use crate::user32::{
        class, input, message, window, ws, MSG, POINT, TEST_SERIAL,
        WNDPROC_HANDLE_DEF_WINDOW_W,
    };
    use std::mem::size_of;
    use std::sync::atomic::{AtomicI32, AtomicU32, AtomicUsize};

    const CURSOR_SHOWING: u32 = 0x0000_0001;
    const CURSOR_SUPPRESSED: u32 = 0x0000_0002;
    const IDC_IBEAM: u16 = 32513;
    const MOUSEEVENTF_MOVE: u32 = 0x0001;
    const POINTER_FEEDBACK_NONE: u32 = 3;
    const MEM_COMMIT_RESERVE: u32 = 0x0000_3000;
    const MEM_RELEASE: u32 = 0x0000_8000;
    const PAGE_READONLY: u32 = 0x02;
    const PAGE_READWRITE: u32 = 0x04;

    struct GlassResetGuard {
        saved_cursor: usize,
    }

    impl GlassResetGuard {
        unsafe fn new() -> Self {
            reset_start_glass_for_test();
            suppress293::reset_cursor_suppression_for_test();
            let saved_cursor = cursor::GetCursor();
            let arrow = cursor::LoadCursorW(null_mut(), IDC_ARROW as LPCWSTR);
            assert_ne!(arrow, 0);
            let _ = cursor::SetCursor(arrow);
            while cursor::ShowCursor(TRUE) < 0 {}
            if cursor::ShowCursor(FALSE) < 0 {
                let _ = cursor::ShowCursor(TRUE);
            }
            reset_start_glass_for_test();
            Self { saved_cursor }
        }
    }

    impl Drop for GlassResetGuard {
        fn drop(&mut self) {
            unsafe {
                reset_start_glass_for_test();
                suppress293::reset_cursor_suppression_for_test();
                let _ = cursor::SetCursor(self.saved_cursor);
                while cursor::ShowCursor(TRUE) < 0 {}
                if cursor::ShowCursor(FALSE) < 0 {
                    let _ = cursor::ShowCursor(TRUE);
                }
                reset_start_glass_for_test();
            }
        }
    }

    unsafe fn query_ci_user32() -> cursor::CURSORINFO {
        let mut ci = cursor::CURSORINFO {
            cb_size: size_of::<cursor::CURSORINFO>() as u32,
            flags: 0xFFFF_FFFF,
            cursor: 0,
            pos: POINT { x: 0, y: 0 },
        };
        assert_eq!(cursor::GetCursorInfo(&mut ci), TRUE);
        ci
    }

    unsafe fn query_ci_win32u() -> cursor::CURSORINFO {
        let mut ci = cursor::CURSORINFO {
            cb_size: size_of::<cursor::CURSORINFO>() as u32,
            flags: 0xFFFF_FFFF,
            cursor: 0,
            pos: POINT { x: 0, y: 0 },
        };
        assert_eq!(NtUserGetCursorInfo(&mut ci), TRUE);
        ci
    }

    unsafe fn send_mouse_move(dx: i32, dy: i32) {
        let mut rec = [0u8; 40];
        rec[0..4].copy_from_slice(&0u32.to_le_bytes()); // INPUT_MOUSE
        rec[8..12].copy_from_slice(&dx.to_le_bytes());
        rec[12..16].copy_from_slice(&dy.to_le_bytes());
        rec[20..24].copy_from_slice(&MOUSEEVENTF_MOVE.to_le_bytes());
        assert_eq!(u32_misc::SendInput(1, rec.as_ptr(), rec.len() as i32), 1);
    }

    fn build_touch_info(id: u32, x: i32, y: i32, flags: u32) -> [u8; 144] {
        let mut out = [0u8; 144];
        out[0..4].copy_from_slice(&2u32.to_le_bytes()); // PT_TOUCH
        out[4..8].copy_from_slice(&id.to_le_bytes());
        out[12..16].copy_from_slice(&flags.to_le_bytes());
        out[32..36].copy_from_slice(&x.to_le_bytes());
        out[36..40].copy_from_slice(&y.to_le_bytes());
        out[100..104].copy_from_slice(&7u32.to_le_bytes());
        out[104..108].copy_from_slice(&(x - 2).to_le_bytes());
        out[108..112].copy_from_slice(&(y - 2).to_le_bytes());
        out[112..116].copy_from_slice(&(x + 2).to_le_bytes());
        out[116..120].copy_from_slice(&(y + 2).to_le_bytes());
        out[136..140].copy_from_slice(&90u32.to_le_bytes());
        out[140..144].copy_from_slice(&512u32.to_le_bytes());
        out
    }

    fn wide_z(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    unsafe fn make_popup_window(class_name: &str) -> (HWND, Vec<u16>) {
        let cls = wide_z(class_name);
        let wc = class::WNDCLASSEX {
            cb_size: size_of::<class::WNDCLASSEX>() as u32,
            style: 0,
            wndproc: WNDPROC_HANDLE_DEF_WINDOW_W,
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
        assert_ne!(class::RegisterClassExW(&wc), 0);
        let hwnd = window::CreateWindowExW(
            0,
            cls.as_ptr(),
            cls.as_ptr(),
            ws::POPUP | ws::VISIBLE,
            20,
            20,
            260,
            200,
            null_mut(),
            0,
            null_mut(),
            null_mut(),
        );
        assert!(!hwnd.is_null());
        (hwnd, cls)
    }

    #[test]
    fn start_glass_drives_cursor_info_bounds_expiry_unaligned_and_pump() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let _reset = GlassResetGuard::new();
            let arrow = cursor::LoadCursorW(null_mut(), IDC_ARROW as LPCWSTR);
            let appstart = cursor::LoadCursorW(null_mut(), IDC_APPSTARTING as LPCWSTR);
            let ibeam = cursor::LoadCursorW(null_mut(), IDC_IBEAM as LPCWSTR);
            assert_ne!(arrow, 0);
            assert_ne!(appstart, 0);
            assert_ne!(ibeam, 0);
            assert_ne!(arrow, appstart);

            // Baseline: arrow visible in both GetCursor and GetCursorInfo.
            assert_eq!(cursor::GetCursor(), arrow);
            assert_eq!(NtUserGetCursor(), arrow);
            let ci0 = query_ci_user32();
            assert_eq!(ci0.flags, CURSOR_SHOWING);
            assert_eq!(ci0.cursor, arrow);

            // Activate StartGlass: preserves LastError, overrides GetCursorInfo
            // to IDC_APPSTARTING while GetCursor keeps raw IDC_ARROW.
            teb::set_last_error(0x2970_0001);
            assert_eq!(NtUserShowStartGlass(5000), TRUE);
            assert_eq!(teb::last_error(), 0x2970_0001);
            assert_eq!(cursor::GetCursor(), arrow);
            assert_eq!(NtUserGetCursor(), arrow);

            let ci1 = query_ci_user32();
            assert_eq!(ci1.flags, CURSOR_SHOWING);
            assert_eq!(ci1.cursor, appstart);
            let ci2 = query_ci_win32u();
            assert_eq!(ci2.flags, CURSOR_SHOWING);
            assert_eq!(ci2.cursor, appstart);

            // Unaligned CURSORINFO (+1 byte offset) + guard bytes + NtUserGetCursorFrameInfo.
            let mut raw_buf = [0xA5u8; 32];
            let unaligned_ci = raw_buf.as_mut_ptr().add(1).cast::<cursor::CURSORINFO>();
            unaligned_ci
                .cast::<u32>()
                .write_unaligned(size_of::<cursor::CURSORINFO>() as u32);
            assert_eq!(NtUserGetCursorInfo(unaligned_ci), TRUE);
            let read_ci = unaligned_ci.read_unaligned();
            assert_eq!(read_ci.flags, CURSOR_SHOWING);
            assert_eq!(read_ci.cursor, appstart);
            assert_eq!(raw_buf[0], 0xA5);
            assert_eq!(raw_buf[1 + size_of::<cursor::CURSORINFO>()], 0xA5);

            let mut frame_buf = [0x5Au8; 12];
            let rate_ptr = frame_buf.as_mut_ptr().add(1).cast::<u32>();
            let steps_ptr = frame_buf.as_mut_ptr().add(5).cast::<u32>();
            assert_eq!(
                NtUserGetCursorFrameInfo(read_ci.cursor, 0, rate_ptr, steps_ptr),
                appstart
            );
            assert_eq!(rate_ptr.read_unaligned(), 0);
            assert_eq!(steps_ptr.read_unaligned(), 1);
            assert_eq!((frame_buf[0], frame_buf[9]), (0x5A, 0x5A));

            // Checked invalid/unmapped/read-only memory fails cleanly without clearing StartGlass.
            teb::set_last_error(0);
            assert_eq!(NtUserGetCursorInfo(null_mut()), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            teb::set_last_error(0);
            assert_eq!(
                NtUserGetCursorInfo(usize::MAX as *mut cursor::CURSORINFO),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            let ro = VirtualAlloc(null_mut(), 4096, MEM_COMMIT_RESERVE, PAGE_READWRITE);
            assert!(!ro.is_null());
            ro.cast::<u32>()
                .write_unaligned(size_of::<cursor::CURSORINFO>() as u32);
            let mut old_prot = 0u32;
            assert_eq!(VirtualProtect(ro, 4096, PAGE_READONLY, &mut old_prot), TRUE);
            teb::set_last_error(0);
            assert_eq!(
                NtUserGetCursorInfo(ro.cast::<cursor::CURSORINFO>()),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(VirtualFree(ro, 0, MEM_RELEASE), TRUE);
            assert_eq!(query_ci_user32().cursor, appstart);

            // Non-arrow cursor (IDC_IBEAM) and NULL cursor are not overridden.
            assert_eq!(NtUserSetCursor(ibeam), arrow);
            assert_eq!(query_ci_user32().cursor, ibeam);
            assert_eq!(NtUserSetCursor(0), ibeam);
            let ci_null = query_ci_user32();
            assert_eq!(ci_null.cursor, 0);
            assert_eq!(ci_null.flags, 0);
            assert_eq!(NtUserSetCursor(arrow), 0);
            assert_eq!(query_ci_user32().cursor, appstart);

            // Hidden cursor (ShowCursor < 0 and NtUserHideCursorNoCapture) skips override.
            assert_eq!(NtUserShowCursor(FALSE), -1);
            let ci_hidden = query_ci_user32();
            assert_eq!(ci_hidden.flags, 0);
            assert_eq!(ci_hidden.cursor, arrow);
            assert_eq!(NtUserShowCursor(TRUE), 0);
            assert_eq!(query_ci_user32().cursor, appstart);

            assert_eq!(NtUserHideCursorNoCapture(), 1);
            let ci_nocap = query_ci_user32();
            assert_eq!(ci_nocap.flags, 0);
            assert_eq!(ci_nocap.cursor, arrow);
            let _ = NtUserShowCursor(TRUE);
            let _ = NtUserShowCursor(FALSE);
            assert_eq!(query_ci_user32().cursor, appstart);

            // Retail timeout boundaries: 0, 0xFFFF_FFFF, 0x8000_0001 cancel immediately;
            // 0x8000_0000 activates.
            teb::set_last_error(0x2970_0002);
            assert_eq!(NtUserShowStartGlass(0), TRUE);
            assert_eq!(teb::last_error(), 0x2970_0002);
            assert_eq!(query_ci_user32().cursor, arrow);

            assert_eq!(NtUserShowStartGlass(0x8000_0000), TRUE);
            assert_eq!(query_ci_user32().cursor, appstart);
            assert_eq!(NtUserShowStartGlass(0xFFFF_FFFF), TRUE);
            assert_eq!(query_ci_user32().cursor, arrow);

            assert_eq!(NtUserShowStartGlass(5000), TRUE);
            assert_eq!(query_ci_user32().cursor, appstart);
            assert_eq!(NtUserShowStartGlass(0x8000_0001), TRUE);
            assert_eq!(query_ci_user32().cursor, arrow);

            // Same-process overwrite shortens deadline + natural timeout expiry.
            assert_eq!(NtUserShowStartGlass(5000), TRUE);
            assert_eq!(NtUserShowStartGlass(30), TRUE);
            assert_eq!(query_ci_user32().cursor, appstart);
            std::thread::sleep(Duration::from_millis(65));
            assert_eq!(query_ci_user32().cursor, arrow);

            // Message pump entry clears W32PF_APPSTARTING (PeekMessageW & NtUserRealInternalGetMessage).
            assert_eq!(NtUserShowStartGlass(5000), TRUE);
            assert_eq!(query_ci_user32().cursor, appstart);
            let mut msg = MSG::default();
            let _ = message::PeekMessageW(&mut msg, null_mut(), 0, 0, message::PM_NOREMOVE);
            assert_eq!(query_ci_user32().cursor, arrow);

            assert_eq!(NtUserShowStartGlass(5000), TRUE);
            assert_eq!(query_ci_user32().cursor, appstart);
            let _ = NtUserRealInternalGetMessage(
                &mut msg,
                null_mut(),
                0,
                0,
                message::PM_NOREMOVE,
                FALSE,
            );
            assert_eq!(query_ci_user32().cursor, arrow);
        }
    }

    #[test]
    fn start_glass_preserves_cursor_suppression_and_touch_interaction() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let _reset = GlassResetGuard::new();
            let arrow = cursor::LoadCursorW(null_mut(), IDC_ARROW as LPCWSTR);
            let appstart = cursor::LoadCursorW(null_mut(), IDC_APPSTARTING as LPCWSTR);

            // Suppress cursor into HiddenIgnoreMouse.
            assert_eq!(NtUserEnableMouseInputForCursorSuppression(FALSE), TRUE);
            assert_eq!(NtUserIsMouseInputEnabled(), FALSE);
            let ci0 = query_ci_user32();
            assert_eq!(ci0.flags, CURSOR_SUPPRESSED);
            assert_eq!(ci0.cursor, arrow);

            // ShowStartGlass must NOT unsuppress, while ci.hCursor reflects IDC_APPSTARTING.
            assert_eq!(NtUserShowStartGlass(5000), TRUE);
            assert_eq!(NtUserIsMouseInputEnabled(), FALSE);
            let ci1 = query_ci_user32();
            assert_eq!(ci1.flags, CURSOR_SUPPRESSED);
            assert_eq!(ci1.cursor, appstart);

            // HiddenIgnoreMouse -> HiddenWaitingForMouse -> mouse move -> Visible.
            assert_eq!(NtUserEnableMouseInputForCursorSuppression(TRUE), TRUE);
            assert_eq!(NtUserIsMouseInputEnabled(), TRUE);
            let ci2 = query_ci_win32u();
            assert_eq!(ci2.flags, CURSOR_SUPPRESSED);
            assert_eq!(ci2.cursor, appstart);

            send_mouse_move(5, 3);
            let ci3 = query_ci_user32();
            assert_eq!(ci3.flags, CURSOR_SHOWING);
            assert_eq!(ci3.cursor, appstart);

            // Guest touch injection suppresses back to HiddenWaitingForMouse while
            // StartGlass remains active; cancelling StartGlass keeps CURSOR_SUPPRESSED.
            let (hwnd, cls) = make_popup_window("glass297_touch_wnd");
            assert_eq!(
                input::InitializeTouchInjection(4, POINTER_FEEDBACK_NONE),
                TRUE
            );
            let down = build_touch_info(1, 80, 80, 0x10006);
            let up = build_touch_info(1, 80, 80, 0x40000);
            assert_eq!(NtUserInjectTouchInput(1, down.as_ptr()), TRUE);
            assert_eq!(NtUserInjectTouchInput(1, up.as_ptr()), TRUE);
            let ci4 = query_ci_user32();
            assert_eq!(ci4.flags, CURSOR_SUPPRESSED);
            assert_eq!(ci4.cursor, appstart);

            assert_eq!(NtUserShowStartGlass(0), TRUE);
            let ci5 = query_ci_user32();
            assert_eq!(ci5.flags, CURSOR_SUPPRESSED);
            assert_eq!(ci5.cursor, arrow);

            send_mouse_move(4, 2);
            let ci6 = query_ci_user32();
            assert_eq!(ci6.flags, CURSOR_SHOWING);
            assert_eq!(ci6.cursor, arrow);

            assert_eq!(window::DestroyWindow(hwnd), TRUE);
            assert_eq!(class::UnregisterClassW(cls.as_ptr(), null_mut()), TRUE);
        }
    }

    static WEVT_COUNT: AtomicU32 = AtomicU32::new(0);
    static WEVT_LAST_EVENT: AtomicU32 = AtomicU32::new(0);
    static WEVT_LAST_HWND: AtomicUsize = AtomicUsize::new(0);
    static WEVT_LAST_OBJ: AtomicI32 = AtomicI32::new(0);
    static WEVT_LAST_CHILD: AtomicI32 = AtomicI32::new(0);
    static WEVT_OBSERVED_CURSOR: AtomicUsize = AtomicUsize::new(0);
    // 0 = record only, 1 = re-entrant cancel, 2 = re-entrant SetCursor(IBEAM),
    // 3 = self-unhook, 4 = oscillate (depth bound test).
    static WEVT_MODE: AtomicU32 = AtomicU32::new(0);
    static WEVT_IBEAM: AtomicUsize = AtomicUsize::new(0);

    unsafe extern "win64" fn glass_win_event_cb(
        hook: usize,
        event: u32,
        hwnd: usize,
        id_object: i32,
        id_child: i32,
        _tid: u32,
        _time: u32,
    ) {
        if id_object != OBJID_CURSOR {
            return;
        }
        WEVT_COUNT.fetch_add(1, Ordering::SeqCst);
        WEVT_LAST_EVENT.store(event, Ordering::SeqCst);
        WEVT_LAST_HWND.store(hwnd, Ordering::SeqCst);
        WEVT_LAST_OBJ.store(id_object, Ordering::SeqCst);
        WEVT_LAST_CHILD.store(id_child, Ordering::SeqCst);

        let ci = query_ci_user32();
        WEVT_OBSERVED_CURSOR.store(ci.cursor, Ordering::SeqCst);

        match WEVT_MODE.load(Ordering::Acquire) {
            1 => {
                WEVT_MODE.store(0, Ordering::Release);
                assert_eq!(NtUserShowStartGlass(0), TRUE);
            }
            2 => {
                WEVT_MODE.store(0, Ordering::Release);
                let ibeam = WEVT_IBEAM.load(Ordering::Acquire);
                let _ = NtUserSetCursor(ibeam);
            }
            3 => {
                WEVT_MODE.store(0, Ordering::Release);
                assert_eq!(u32_misc::UnhookWinEvent(hook), TRUE);
            }
            4 => {
                if ci.cursor == IDC_APPSTARTING_HANDLE {
                    let _ = NtUserShowStartGlass(0);
                } else {
                    let _ = NtUserShowStartGlass(5000);
                }
            }
            _ => {}
        }
    }

    #[test]
    fn start_glass_winevent_notifications_callback_revalidation_and_cross_thread() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let _reset = GlassResetGuard::new();
            let arrow = cursor::LoadCursorW(null_mut(), IDC_ARROW as LPCWSTR);
            let appstart = cursor::LoadCursorW(null_mut(), IDC_APPSTARTING as LPCWSTR);
            let ibeam = cursor::LoadCursorW(null_mut(), IDC_IBEAM as LPCWSTR);

            WEVT_COUNT.store(0, Ordering::SeqCst);
            WEVT_LAST_EVENT.store(0, Ordering::SeqCst);
            WEVT_LAST_HWND.store(0xDEAD, Ordering::SeqCst);
            WEVT_LAST_OBJ.store(0, Ordering::SeqCst);
            WEVT_LAST_CHILD.store(-1, Ordering::SeqCst);
            WEVT_OBSERVED_CURSOR.store(0, Ordering::SeqCst);
            WEVT_MODE.store(0, Ordering::SeqCst);
            WEVT_IBEAM.store(ibeam, Ordering::SeqCst);

            let tid = teb::thread_id();
            let hook = u32_misc::SetWinEventHook(
                EVENT_OBJECT_SHOW,
                EVENT_OBJECT_NAMECHANGE,
                null_mut(),
                glass_win_event_cb as *const () as usize,
                0,
                tid,
                0,
            );
            assert_ne!(hook, 0);

            // Activation emits EVENT_OBJECT_NAMECHANGE on OBJID_CURSOR; repeat emits none.
            assert_eq!(NtUserShowStartGlass(5000), TRUE);
            assert_eq!(WEVT_COUNT.load(Ordering::SeqCst), 1);
            assert_eq!(WEVT_LAST_EVENT.load(Ordering::SeqCst), EVENT_OBJECT_NAMECHANGE);
            assert_eq!(WEVT_LAST_HWND.load(Ordering::SeqCst), 0);
            assert_eq!(WEVT_LAST_OBJ.load(Ordering::SeqCst), OBJID_CURSOR);
            assert_eq!(WEVT_LAST_CHILD.load(Ordering::SeqCst), CHILDID_SELF);
            assert_eq!(WEVT_OBSERVED_CURSOR.load(Ordering::SeqCst), appstart);

            assert_eq!(NtUserShowStartGlass(5000), TRUE);
            assert_eq!(WEVT_COUNT.load(Ordering::SeqCst), 1);

            // ShowCursor hide/show emits EVENT_OBJECT_HIDE / EVENT_OBJECT_SHOW.
            assert_eq!(NtUserShowCursor(FALSE), -1);
            assert_eq!(WEVT_COUNT.load(Ordering::SeqCst), 2);
            assert_eq!(WEVT_LAST_EVENT.load(Ordering::SeqCst), EVENT_OBJECT_HIDE);
            assert_eq!(NtUserShowCursor(TRUE), 0);
            assert_eq!(WEVT_COUNT.load(Ordering::SeqCst), 3);
            assert_eq!(WEVT_LAST_EVENT.load(Ordering::SeqCst), EVENT_OBJECT_SHOW);
            assert_eq!(WEVT_OBSERVED_CURSOR.load(Ordering::SeqCst), appstart);

            // Cancel emits EVENT_OBJECT_NAMECHANGE back to IDC_ARROW.
            assert_eq!(NtUserShowStartGlass(0), TRUE);
            assert_eq!(WEVT_COUNT.load(Ordering::SeqCst), 4);
            assert_eq!(WEVT_LAST_EVENT.load(Ordering::SeqCst), EVENT_OBJECT_NAMECHANGE);
            assert_eq!(WEVT_OBSERVED_CURSOR.load(Ordering::SeqCst), arrow);

            // Callback revalidation 1: re-entrant cancel inside activation callback must stick.
            WEVT_COUNT.store(0, Ordering::SeqCst);
            WEVT_MODE.store(1, Ordering::Release);
            assert_eq!(NtUserShowStartGlass(5000), TRUE);
            assert_eq!(WEVT_COUNT.load(Ordering::SeqCst), 2);
            assert_eq!(query_ci_user32().cursor, arrow);

            // Callback revalidation 2: re-entrant SetCursor(IBEAM) inside callback sticks
            // while StartGlass stays active for subsequent SetCursor(ARROW).
            WEVT_COUNT.store(0, Ordering::SeqCst);
            WEVT_MODE.store(2, Ordering::Release);
            assert_eq!(NtUserShowStartGlass(5000), TRUE);
            assert_eq!(query_ci_user32().cursor, ibeam);
            assert_eq!(NtUserSetCursor(arrow), ibeam);
            assert_eq!(query_ci_user32().cursor, appstart);
            assert_eq!(NtUserShowStartGlass(0), TRUE);
            assert_eq!(query_ci_user32().cursor, arrow);

            // Callback revalidation 3: bounded oscillation never overflows stack and
            // reconciles live state cleanly.
            WEVT_COUNT.store(0, Ordering::SeqCst);
            WEVT_MODE.store(4, Ordering::Release);
            assert_eq!(NtUserShowStartGlass(5000), TRUE);
            WEVT_MODE.store(0, Ordering::Release);
            assert_eq!(WEVT_COUNT.load(Ordering::SeqCst), MAX_CALLBACK_DEPTH);
            assert_eq!(NtUserShowStartGlass(0), TRUE);
            assert_eq!(query_ci_user32().cursor, arrow);

            // Callback revalidation 4: self-unhook inside callback suppresses later events.
            WEVT_COUNT.store(0, Ordering::SeqCst);
            WEVT_MODE.store(3, Ordering::Release);
            assert_eq!(NtUserShowStartGlass(5000), TRUE);
            assert_eq!(WEVT_COUNT.load(Ordering::SeqCst), 1);
            assert_eq!(NtUserShowStartGlass(0), TRUE);
            assert_eq!(WEVT_COUNT.load(Ordering::SeqCst), 1);

            // Cross-thread visibility: worker thread updates process StartGlass state.
            let t1 = std::thread::spawn(|| {
                teb::set_last_error(0x2970_000A);
                let ok = NtUserShowStartGlass(5000);
                let err_after = teb::last_error();
                (ok, err_after)
            });
            assert_eq!(t1.join().unwrap(), (TRUE, 0x2970_000A));
            assert_eq!(query_ci_user32().cursor, appstart);

            let t2 = std::thread::spawn(|| {
                teb::set_last_error(0x2970_000B);
                let ok = NtUserShowStartGlass(0);
                let err_after = teb::last_error();
                (ok, err_after)
            });
            assert_eq!(t2.join().unwrap(), (TRUE, 0x2970_000B));
            assert_eq!(query_ci_user32().cursor, arrow);
        }
    }
}
