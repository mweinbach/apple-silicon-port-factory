//! Guest-local Win64 `win32u.dll` ink feedback cursor-hide syscall
//! (`win32u::ink323`, plus `user32.dll` `-noname` ordinal `#2608`).
//!
//! # Implemented export (1 `win32u.dll` syscall, forwarded by `user32!#2608`)
//! - `win32u!NtUserProcessInkFeedbackCommand(cmd: u32, buf: *const u8, size: u32) -> BOOL`
//!   (direct target of `user32.dll` `-noname` ordinal `#2608`, Wine
//!   `user32.spec` `2608 stub -noname ProcessInkFeedbackCommand`):
//!   - Rejects `size == 0` with `ERROR_INVALID_PARAMETER (87)` (`FALSE`) before
//!     probing `buf` or inspecting `cmd`.
//!   - Probes `[buf .. buf + size]` for read access (byte-aligned, unaligned
//!     reads permitted; rejects `NULL`, low pointers, unmapped memory, and
//!     16 KiB `PAGE_NOACCESS` guard-page straddles) with `ERROR_NOACCESS (998)`
//!     (`FALSE`).
//!   - Rejects `cmd >= 5`, `cmd == 0`, and `cmd == 1` (`IFC_SUPERWET_INK_START`,
//!     no physical HID `InkDevice` provider) returning `FALSE` preserving
//!     `LastError`.
//!   - `cmd == 3` (`IFC_HIDE_INK_CURSOR_START`): requires `size == 4` carrying
//!     an unaligned 32-bit `pointer_id` (`2..=0xFFFF`) belonging to a live
//!     active injected `PT_PEN` contact on the calling thread (`win.tid ==
//!     current_tid`, live non-destroying non-message-only target window, live
//!     pointer device). Rejects `size != 4`, non-pen (`PT_TOUCH`), absent,
//!     lifted/canceled, cross-thread, or already-active duplicate `pointer_id`
//!     returning `FALSE` preserving `LastError`. On success, activates
//!     refcounted `ForceHidePenCursor` (`0 -> 1`) and returns `TRUE` preserving
//!     `LastError`.
//!   - `cmd == 4` (`IFC_HIDE_INK_CURSOR_STOP`): if `size == 4` and the 32-bit
//!     `pointer_id` matches an active `cmd == 3` entry, removes it and
//!     decrements the refcount (`1 -> 0` clears `ForceHidePenCursor`). Matches
//!     retail `InkFeedbackServer::RunForAllProviders` (`0x2275e7`): returns
//!     `TRUE` preserving `LastError` even when idempotent / no active command
//!     matched, without mutating unrelated state.
//!   - `cmd == 2` (`IFC_SUPERWET_INK_STOP`): no-op returning `TRUE` preserving
//!     `LastError` per retail `InkFeedbackServer::RunForAllProviders` (`0x227604`).
//!
//! # Real observable guest effects (zero host cursor/policy mutation)
//! - `is_pen_cursor_force_hidden()` (wired into `suppress293::is_cursor_suppressed`):
//!   causes `user32!GetCursorInfo` and `win32u!NtUserGetCursorInfo` to report
//!   `CURSOR_SUPPRESSED (0x2)` (without `CURSOR_SHOWING = 0x1`) while at least
//!   one `cmd == 3` pen cursor-hide command is active — even AFTER actual guest
//!   mouse movement (`SendInput`, `mouse_event`, `NtUserInjectMouseInput`)
//!   unsuppresses normal pen suppression (`HiddenWaitingForMouse -> Visible`),
//!   while keeping `NtUserIsMouseInputEnabled()` == `TRUE` (distinct from
//!   `HiddenIgnoreMouse`).
//! - Automatic teardown hooks (`on_pointer_frame`, `on_device_removed`,
//!   `on_window_destroyed`, `on_display_changed`, `on_thread_exit`) clear the
//!   matching active commands and release `ForceHidePenCursor` immediately when
//!   the last active command ends.
//!
//! # Primary factual ABI & behavior evidence (static retail PE/PDB inspection)
//! Verified against Microsoft retail x64 images and matching public PDBs:
//! - Windows 11 `10.0.26100.863` `win32kfull.sys` + `win32kfull.pdb`
//!   (`AD4A432B6CF0B6268BFD5143A39F4EFA1`):
//!   - `NtUserProcessInkFeedbackCommand` (`0x227380`): `EnterSharedCrit`;
//!     `size == 0` -> `UserSetLastError(0x57)` (`0x227481`); `ProbeForRead(buf,
//!     size, 1)` + `memmove` under SEH (`0x334c77` -> `UserSetLastStatus` ->
//!     `ERROR_NOACCESS = 998`); `InkProcessorProcessInkFeedbackCommand`
//!     (`0x227494`, `cmd >= 5` -> `0xC000000D`); converts `NTSTATUS` via
//!     `(!status) >> 31` preserving `LastError` on `NTSTATUS < 0`.
//!   - `InkProcessor::InkProcessor` (`0x2dbbb8`): embeds and registers
//!     `HideInkCursorProvider` (`0x2dbc88..0x2dbc93`) unconditionally at session
//!     init.
//!   - `InkFeedbackServer::RunForAllProviders` (`0x2275a0`): two-pass dispatch
//!     (Pass 1 `PreProcessInkFeedbackCommand_NoLock` `0x2552c0`, Pass 2 under
//!     push lock `ProcessInkFeedbackCommand` `0x2363a0`); returns `STATUS_SUCCESS`
//!     when all providers fail iff `cmd == 4` (`0x2275e7`) or `cmd == 2`
//!     (`0x227604`), else `STATUS_UNSUCCESSFUL` (`0xC0000001`).
//!   - `HideInkCursorProvider::PreProcessInkFeedbackCommand_NoLock` (`0x2552c0`)
//!     + `ValidatePointer` (`0x277d6c`) + `GetPointerInfoByPointerId` (`0x277dc0`):
//!     cmd 3/4, `size == 4`, active non-departed `PT_PEN` pointer on calling
//!     thread (`gptiCurrent`).
//!   - `HideInkCursorProvider::ProcessInkFeedbackCommand` (`0x2363a0`),
//!     `FindActiveCommandByTargetPointerId` (`0x2814a0`),
//!     `DoHideInkCursorStart` (`0x236794`), `DoHideInkCursorStop` (`0x2de1f4`),
//!     `ForceHidePenCursor` (`0x2ab420`), `TerminateActiveCommand` (`0x2de390`):
//!     rejects duplicate cmd 3 per pointer ID; refcounts `ForceHidePenCursor(1)`
//!     on `0 -> 1` and `ForceHidePenCursor(0)` on `1 -> 0`.
//!   - `InkProcessorOnPointerMessagePosted` (`0x1ec5d0` -> `0x1ec6cc` ->
//!     `EndActiveCommandsByPointerId` `0x23c0e0`) terminates on `WM_POINTERUP`
//!     (`0x247`) and `WM_POINTERCAPTURECHANGED` (`0x252`);
//!     `InkProcessorOnThreadExit` (`0x1f0930` -> `EndActiveCommandsByOwnerThread`
//!     `0x1f54e0`) terminates commands owned by exiting thread.
//! - Windows 10 `10.0.19041` (`NtUserProcessInkFeedbackCommand` `0x1ff7d0`,
//!   `RunForAllProviders` `0x2539d0`) and Windows 11 `10.0.22000` (`0x1fc6a0`,
//!   `0x2525e4`): identical contract.
//! - Retail `win32u.dll` (`22000` ord `1189` SSN `0x14d3`, `22621` ord `1192`
//!   SSN `0x14d2`, `26100.863` ord `1211` SSN `0x14dc`) and `user32.dll`
//!   (`reference-s4sfy981`/`reference-ke1f8san` `#2608` RVA `0x73f40` ->
//!   `jmp [__imp_NtUserProcessInkFeedbackCommand]`, `reference-e2upfpup`
//!   `#2608` RVA `0x751f0`; `10240` absent; strictly `-noname`).
//!
//! # Lock ordering
//! Strictly `DEVICES -> window::table() -> INK_STATE`. `INK_STATE` is a strict
//! leaf lock: never held while calling into `user32::window`, `user32::input`,
//! TLS/`teb`, or any guest callback. `is_pen_cursor_force_hidden()` is
//! lock-free (`AtomicBool` `Acquire`).

use super::visual297::VisualContact;
use crate::teb;
use crate::types::{err, BOOL, FALSE, TRUE};
use crate::user32::{input, set_error, window};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex, Weak};

const IFC_SUPERWET_INK_STOP: u32 = 2;
const IFC_HIDE_INK_CURSOR_START: u32 = 3;
const IFC_HIDE_INK_CURSOR_STOP: u32 = 4;
const IFC_COMMAND_MAX_EXCLUSIVE: u32 = 5;

const PT_PEN: u32 = 3;

const POINTER_FLAG_INRANGE: u32 = 0x0000_0002;
const POINTER_FLAG_CANCELED: u32 = 0x0000_8000;
const POINTER_FLAG_UP: u32 = 0x0004_0000;

#[derive(Clone)]
struct ActivePen {
    source: usize,
    target: usize,
    owner: Weak<window::Window>,
    owner_tid: u32,
}

impl ActivePen {
    fn upgrade_live_owner(&self) -> Option<Arc<window::Window>> {
        let win = self.owner.upgrade()?;
        if win.hwnd != self.target {
            return None;
        }
        let d = win.data();
        if d.destroying || d.message_only {
            return None;
        }
        drop(d);
        Some(win)
    }
}

#[derive(Default)]
struct InkState {
    active_pens: HashMap<u16, Arc<ActivePen>>,
    active_commands: HashMap<u16, Arc<ActivePen>>,
}

impl InkState {
    fn prune_dead(&mut self) {
        self.active_pens
            .retain(|_, pen| pen.owner.strong_count() != 0);
        self.active_commands
            .retain(|_, cmd| cmd.owner.strong_count() != 0);
    }

    fn sync_force_hide(&self) {
        FORCE_HIDE_PEN_CURSOR.store(!self.active_commands.is_empty(), Ordering::Release);
    }
}

static INK_STATE: LazyLock<Mutex<InkState>> = LazyLock::new(|| Mutex::new(InkState::default()));
static FORCE_HIDE_PEN_CURSOR: AtomicBool = AtomicBool::new(false);

/// Lock-free query for `suppress293::is_cursor_suppressed()`.
///
/// Returns `true` while at least one active `IFC_HIDE_INK_CURSOR_START (3)`
/// command holds `ForceHidePenCursor` (`FeedbackData+0x60`) asserted.
#[inline]
pub(crate) fn is_pen_cursor_force_hidden() -> bool {
    FORCE_HIDE_PEN_CURSOR.load(Ordering::Acquire)
}

/// Updates live injected `PT_PEN` contacts and terminates active cursor-hide
/// commands on pointer `UP`, `CANCELED`, out-of-range departure, non-pen ID
/// reuse, or dead target window.
///
/// Called at delivery for both retiring contacts and newly posted frames.
pub(crate) fn on_pointer_frame(contacts: &[VisualContact]) {
    if contacts.is_empty() {
        return;
    }

    enum Prepared {
        Retire(u16),
        Upsert(u16, ActivePen),
    }

    // Resolve window ownership outside INK_STATE so INK_STATE stays a leaf lock.
    let mut actions = Vec::with_capacity(contacts.len());
    for &c in contacts {
        if c.pointer_id.wrapping_sub(2) > 0xFFFD {
            continue;
        }
        let id = c.pointer_id as u16;
        let ended = (c.flags & (POINTER_FLAG_UP | POINTER_FLAG_CANCELED)) != 0
            || (c.flags & POINTER_FLAG_INRANGE) == 0;
        if c.kind != PT_PEN || ended {
            actions.push(Prepared::Retire(id));
            continue;
        }
        let live_owner = window::get(c.target).and_then(|w| {
            let d = w.data();
            (!d.destroying && !d.message_only).then(|| (Arc::downgrade(&w), w.tid))
        });
        if let Some((owner, owner_tid)) = live_owner {
            actions.push(Prepared::Upsert(
                id,
                ActivePen {
                    source: c.source,
                    target: c.target,
                    owner,
                    owner_tid,
                },
            ));
        } else {
            actions.push(Prepared::Retire(id));
        }
    }

    let mut state = INK_STATE.lock().unwrap_or_else(|e| e.into_inner());
    state.prune_dead();
    for action in actions {
        match action {
            Prepared::Retire(id) => {
                state.active_pens.remove(&id);
                state.active_commands.remove(&id);
            }
            Prepared::Upsert(id, pen) => {
                // Keep identity across moves, but never across UP and ID reuse.
                if state
                    .active_pens
                    .get(&id)
                    .is_some_and(|old| old.source == pen.source && old.owner.ptr_eq(&pen.owner))
                {
                    continue;
                }
                state.active_commands.remove(&id);
                state.active_pens.insert(id, Arc::new(pen));
            }
        }
    }
    state.sync_force_hide();
}

/// Retires active pens and cursor-hide commands belonging to a removed pointer
/// injection device (`user32::input::touch::injection::DestroySyntheticPointerDevice`).
pub(crate) fn on_device_removed(source: usize) {
    let mut state = INK_STATE.lock().unwrap_or_else(|e| e.into_inner());
    state.prune_dead();
    state.active_pens.retain(|_, pen| pen.source != source);
    state.active_commands.retain(|_, cmd| cmd.source != source);
    state.sync_force_hide();
}

/// Retires active pens and cursor-hide commands targeting a destroyed `HWND`
/// (`user32::input::touch::injection::forget`).
pub(crate) fn on_window_destroyed(hwnd: usize) {
    let mut state = INK_STATE.lock().unwrap_or_else(|e| e.into_inner());
    state.prune_dead();
    state.active_pens.retain(|_, pen| pen.target != hwnd);
    state.active_commands.retain(|_, cmd| cmd.target != hwnd);
    state.sync_force_hide();
}

/// Clears all active pens and cursor-hide commands on guest display mode change
/// (`user32::input::touch::injection::display_changed`).
pub(crate) fn on_display_changed() {
    let mut state = INK_STATE.lock().unwrap_or_else(|e| e.into_inner());
    state.active_pens.clear();
    state.active_commands.clear();
    state.sync_force_hide();
}

/// Retires active pens and cursor-hide commands owned by an exiting thread
/// (`user32::message::detach_queue`, matching retail `InkProcessorOnThreadExit`
/// `0x1f0930` -> `EndActiveCommandsByOwnerThread` `0x1f54e0`).
///
/// Safe during TLS destruction: touches only leaf `INK_STATE` and
/// `FORCE_HIDE_PEN_CURSOR`, never touching TLS, `teb`, `window::table()`, or
/// guest callbacks.
pub(crate) fn on_thread_exit(tid: u32) {
    if tid == 0 {
        return;
    }
    let mut state = INK_STATE.lock().unwrap_or_else(|e| e.into_inner());
    state.prune_dead();
    state.active_pens.retain(|_, pen| pen.owner_tid != tid);
    state.active_commands.retain(|_, cmd| cmd.owner_tid != tid);
    state.sync_force_hide();
}

/// Retail `win32u!NtUserProcessInkFeedbackCommand` / `user32!#2608`
/// (`-noname ProcessInkFeedbackCommand`).
///
/// Processes guest-local ink feedback commands (`3 = HideInkCursorStart`,
/// `4 = HideInkCursorStop`, `2 = SuperWetInkStop` no-op).
pub unsafe extern "win64" fn NtUserProcessInkFeedbackCommand(
    cmd: u32,
    buf: *const u8,
    size: u32,
) -> BOOL {
    // Retail win32kfull!NtUserProcessInkFeedbackCommand (0x2273b4 -> 0x227481):
    // size == 0 immediately fails with ERROR_INVALID_PARAMETER (87).
    if size == 0 {
        set_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }

    // Retail ProbeForRead(buf, size, 1) + memmove under SEH (0x2273c5..0x227408,
    // filter 0x334c77 -> UserSetLastStatus(STATUS_ACCESS_VIOLATION) -> ERROR_NOACCESS).
    use crate::kernel32::memory;
    if !memory::guest_io_accessible(buf as usize, size as usize, false) {
        set_error(err::ERROR_NOACCESS);
        return FALSE;
    }

    let payload_id = if size == 4 {
        let mut bytes = [0; 4];
        if memory::read_guest_io_bytes(buf, &mut bytes).is_err() {
            set_error(err::ERROR_NOACCESS);
            return FALSE;
        }
        Some(u32::from_le_bytes(bytes))
    } else {
        None
    };

    // Retail InkProcessorProcessInkFeedbackCommand (0x2274ab): cmd >= 5 fails
    // with STATUS_INVALID_PARAMETER, converted to FALSE preserving LastError.
    if cmd >= IFC_COMMAND_MAX_EXCLUSIVE {
        return FALSE;
    }

    match cmd {
        IFC_HIDE_INK_CURSOR_START => {
            let Some(pointer_id) = payload_id else {
                return FALSE;
            };
            if pointer_id.wrapping_sub(2) > 0xFFFD {
                return FALSE;
            }
            let id = pointer_id as u16;
            let caller_tid = teb::thread_id();

            let candidate = {
                let mut state = INK_STATE.lock().unwrap_or_else(|e| e.into_inner());
                state.prune_dead();
                state.sync_force_hide();
                state.active_pens.get(&id).cloned()
            };
            let Some(pen) = candidate else {
                return FALSE;
            };

            // Revalidate live target window and injection device outside INK_STATE.
            let live_win = pen.upgrade_live_owner();
            let device_live = input::is_touch_or_pen_source(pen.source);
            let Some(win) = live_win.filter(|_| device_live) else {
                let mut state = INK_STATE.lock().unwrap_or_else(|e| e.into_inner());
                if state
                    .active_pens
                    .get(&id)
                    .is_some_and(|cur| Arc::ptr_eq(cur, &pen))
                {
                    state.active_pens.remove(&id);
                    state.active_commands.remove(&id);
                }
                state.sync_force_hide();
                return FALSE;
            };

            // Retail ValidatePointer (0x277d6c -> 0x277dc0): active pen must
            // belong to the calling thread. Do not disturb another thread's pen.
            if win.tid != caller_tid {
                return FALSE;
            }

            // Re-verify under leaf lock that the same live pen is still active
            // and has no duplicate cmd-3 hide command (0x236407 -> 0x2814a0).
            let mut state = INK_STATE.lock().unwrap_or_else(|e| e.into_inner());
            state.prune_dead();
            let still_same = state
                .active_pens
                .get(&id)
                .is_some_and(|cur| Arc::ptr_eq(cur, &pen));
            if !still_same || state.active_commands.contains_key(&id) {
                state.sync_force_hide();
                return FALSE;
            }
            state.active_commands.insert(id, pen);
            state.sync_force_hide();
            TRUE
        }
        IFC_HIDE_INK_CURSOR_STOP => {
            if let Some(pointer_id) = payload_id {
                if pointer_id.wrapping_sub(2) <= 0xFFFD {
                    let id = pointer_id as u16;
                    let mut state = INK_STATE.lock().unwrap_or_else(|e| e.into_inner());
                    state.prune_dead();
                    state.active_commands.remove(&id);
                    state.sync_force_hide();
                }
            }
            // Retail InkFeedbackServer::RunForAllProviders (0x2275e7):
            // Stop (cmd 4) returns STATUS_SUCCESS -> TRUE preserving LastError
            // even when no provider had an active matching command.
            TRUE
        }
        IFC_SUPERWET_INK_STOP => {
            // Retail InkFeedbackServer::RunForAllProviders (0x227604):
            // SuperWetInkStop (cmd 2) returns STATUS_SUCCESS -> TRUE preserving
            // LastError when no InkDevice provider handles it.
            TRUE
        }
        _ => FALSE,
    }
}

#[cfg(test)]
pub(crate) fn reset_for_test() {
    let mut state = INK_STATE.lock().unwrap_or_else(|e| e.into_inner());
    state.active_pens.clear();
    state.active_commands.clear();
    state.sync_force_hide();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::memory;
    use crate::misc::win32u::{
        suppress293, NtUserGetCursorInfo, NtUserInjectMouseInput, NtUserInjectPointerInput,
        NtUserIsMouseInputEnabled, NtUserRemoveInjectionDevice,
    };
    use crate::types::{HANDLE, HWND, LPCWSTR};
    use crate::user32::{
        class, cursor, message, misc, monitor, ws, MSG, POINT, TEST_SERIAL,
        WNDPROC_HANDLE_DEF_WINDOW_W,
    };
    use std::mem::size_of;
    use std::ptr::{null, null_mut};
    use std::sync::mpsc;
    use std::time::Duration;

    const CURSOR_SHOWING: u32 = 0x0000_0001;
    const CURSOR_SUPPRESSED: u32 = 0x0000_0002;
    const IDC_ARROW: usize = 32512;
    const PM_REMOVE: u32 = 0x0001;
    const WM_POINTERDOWN: u32 = 0x0246;
    const PT_TOUCH: u32 = 2;
    const POINTER_FEEDBACK_NONE: u32 = 3;
    const MOUSEEVENTF_MOVE: u32 = 0x0001;

    const PAGE_STRIDE: usize = 0x4000; // 16 KiB ARM64 host page
    const MEM_COMMIT_RESERVE: u32 = 0x3000;
    const MEM_RELEASE: u32 = 0x8000;
    const PAGE_NOACCESS: u32 = 0x01;
    const PAGE_READONLY: u32 = 0x02;
    const PAGE_READWRITE: u32 = 0x04;

    struct InkResetGuard;

    impl InkResetGuard {
        fn new() -> Self {
            reset_for_test();
            suppress293::reset_cursor_suppression_for_test();
            Self
        }
    }

    impl Drop for InkResetGuard {
        fn drop(&mut self) {
            reset_for_test();
            suppress293::reset_cursor_suppression_for_test();
        }
    }

    struct VmGuard(*mut std::ffi::c_void);

    impl Drop for VmGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    let _ = memory::VirtualFree(self.0, 0, MEM_RELEASE);
                }
            }
        }
    }

    fn wide_z(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn wr_u32(buf: &mut [u8], off: usize, v: u32) {
        buf[off..off + 4].copy_from_slice(&v.to_le_bytes());
    }

    fn wr_i32(buf: &mut [u8], off: usize, v: i32) {
        buf[off..off + 4].copy_from_slice(&v.to_le_bytes());
    }

    fn build_pen_pti(x: i32, y: i32, flags: u32, pressure: u32) -> [u8; 152] {
        let mut out = [0u8; 152];
        wr_u32(&mut out, 0, PT_PEN);
        wr_u32(&mut out, 8, PT_PEN);
        wr_u32(&mut out, 20, flags);
        wr_i32(&mut out, 40, x);
        wr_i32(&mut out, 44, y);
        wr_u32(&mut out, 108, 1);
        wr_u32(&mut out, 112, pressure);
        out
    }

    fn build_touch_info(id: u32, x: i32, y: i32, flags: u32) -> [u8; 144] {
        let mut out = [0u8; 144];
        wr_u32(&mut out, 0, PT_TOUCH);
        wr_u32(&mut out, 4, id);
        wr_u32(&mut out, 12, flags);
        wr_i32(&mut out, 32, x);
        wr_i32(&mut out, 36, y);
        wr_u32(&mut out, 100, 7);
        wr_i32(&mut out, 104, x - 2);
        wr_i32(&mut out, 108, y - 2);
        wr_i32(&mut out, 112, x + 2);
        wr_i32(&mut out, 116, y + 2);
        wr_u32(&mut out, 136, 90);
        wr_u32(&mut out, 140, 512);
        out
    }

    unsafe fn send_mouse_move(dx: i32, dy: i32) {
        let mut rec = [0u8; 40];
        wr_u32(&mut rec, 0, 0); // INPUT_MOUSE
        wr_i32(&mut rec, 8, dx);
        wr_i32(&mut rec, 12, dy);
        wr_u32(&mut rec, 20, MOUSEEVENTF_MOVE);
        assert_eq!(misc::SendInput(1, rec.as_ptr(), rec.len() as i32), 1);
    }

    unsafe fn inject_nt_mouse_move(dx: i32, dy: i32) {
        let mut mi = [0u8; 32];
        wr_i32(&mut mi, 0, dx);
        wr_i32(&mut mi, 4, dy);
        wr_u32(&mut mi, 12, MOUSEEVENTF_MOVE);
        assert_eq!(NtUserInjectMouseInput(mi.as_ptr(), 1), TRUE);
    }

    unsafe fn ensure_visible_cursor() -> usize {
        let arrow = cursor::LoadCursorW(null_mut(), IDC_ARROW as LPCWSTR);
        assert_ne!(arrow, 0);
        let _ = cursor::SetCursor(arrow);
        while cursor::ShowCursor(TRUE) < 0 {}
        if cursor::ShowCursor(FALSE) < 0 {
            let _ = cursor::ShowCursor(TRUE);
        }
        arrow
    }

    unsafe fn cursor_flags() -> u32 {
        let mut ci = cursor::CURSORINFO {
            cb_size: size_of::<cursor::CURSORINFO>() as u32,
            flags: 0xFFFF_FFFF,
            cursor: 0,
            pos: POINT { x: 0, y: 0 },
        };
        assert_eq!(cursor::GetCursorInfo(&mut ci), TRUE);
        let mut nt_ci = cursor::CURSORINFO {
            cb_size: size_of::<cursor::CURSORINFO>() as u32,
            flags: 0xFFFF_FFFF,
            cursor: 0,
            pos: POINT { x: 0, y: 0 },
        };
        assert_eq!(NtUserGetCursorInfo(&mut nt_ci), TRUE);
        assert_eq!(ci.flags, nt_ci.flags);
        ci.flags
    }

    unsafe fn make_window(name: &str, x: i32, y: i32, w: i32, h: i32) -> (HWND, Vec<u16>) {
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
        assert_ne!(class::RegisterClassExW(&wc), 0);
        let hwnd = window::CreateWindowExW(
            0,
            cls.as_ptr(),
            cls.as_ptr(),
            ws::POPUP | ws::VISIBLE,
            x,
            y,
            w,
            h,
            null_mut(),
            0,
            null_mut(),
            null_mut(),
        );
        assert!(!hwnd.is_null());
        (hwnd, cls)
    }

    unsafe fn pump_pointer_down_id(hwnd: HWND) -> u32 {
        let mut msg: MSG = std::mem::zeroed();
        let mut found = 0u32;
        while message::PeekMessageW(&mut msg, hwnd, 0x0245, 0x024A, PM_REMOVE) != FALSE {
            if msg.message == WM_POINTERDOWN {
                found = (msg.wparam & 0xFFFF) as u32;
            }
        }
        assert!(found >= 2, "expected WM_POINTERDOWN pointer_id >= 2");
        found
    }

    fn active_command_count() -> usize {
        INK_STATE
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .active_commands
            .len()
    }

    #[test]
    fn abi_validation_and_16kib_guard_pages() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let _guard = InkResetGuard::new();

        unsafe {
            let valid_id: u32 = 2;
            let valid_ptr = (&valid_id as *const u32).cast::<u8>();

            // 1. size == 0 -> FALSE + ERROR_INVALID_PARAMETER (87) for all cmds and buf values.
            for cmd in [0u32, 1, 2, 3, 4, 5, 99] {
                teb::set_last_error(0);
                assert_eq!(NtUserProcessInkFeedbackCommand(cmd, null(), 0), FALSE);
                assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

                teb::set_last_error(0);
                assert_eq!(NtUserProcessInkFeedbackCommand(cmd, valid_ptr, 0), FALSE);
                assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            }

            // 2. NULL / low address with size > 0 -> FALSE + ERROR_NOACCESS (998).
            for cmd in [2u32, 3, 4, 99] {
                teb::set_last_error(0);
                assert_eq!(NtUserProcessInkFeedbackCommand(cmd, null(), 4), FALSE);
                assert_eq!(teb::last_error(), err::ERROR_NOACCESS);

                teb::set_last_error(0);
                assert_eq!(
                    NtUserProcessInkFeedbackCommand(cmd, 0x1000usize as *const u8, 4),
                    FALSE
                );
                assert_eq!(teb::last_error(), err::ERROR_NOACCESS);
            }

            // 3. 16 KiB (0x4000) RW + NOACCESS guard page & READONLY page probes.
            let region = memory::VirtualAlloc(
                null_mut(),
                PAGE_STRIDE * 2,
                MEM_COMMIT_RESERVE,
                PAGE_READWRITE,
            );
            assert!(!region.is_null());
            let _vm = VmGuard(region);
            let base = region.cast::<u8>();
            let second = base.add(PAGE_STRIDE);
            let mut old_prot = 0u32;
            assert_eq!(
                memory::VirtualProtect(second.cast(), PAGE_STRIDE, PAGE_NOACCESS, &mut old_prot),
                TRUE
            );

            // Entirely inside NOACCESS second 16 KiB page.
            for cmd in [2u32, 3, 4] {
                teb::set_last_error(0);
                assert_eq!(NtUserProcessInkFeedbackCommand(cmd, second, 4), FALSE);
                assert_eq!(teb::last_error(), err::ERROR_NOACCESS);
            }

            // Straddling the 16 KiB boundary: 2 readable bytes + 2 NOACCESS bytes.
            teb::set_last_error(0);
            assert_eq!(NtUserProcessInkFeedbackCommand(3, second.sub(2), 4), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_NOACCESS);

            // Straddling with 8-byte size (4 readable + 4 NOACCESS).
            teb::set_last_error(0);
            assert_eq!(NtUserProcessInkFeedbackCommand(4, second.sub(4), 8), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_NOACCESS);

            // Flush against 16 KiB boundary (4 bytes RW) + unaligned (odd offset): passes probe.
            let flush_ptr = second.sub(4);
            std::ptr::write_unaligned(flush_ptr.cast::<u32>(), 777u32);
            teb::set_last_error(0x3230_0001);
            assert_eq!(NtUserProcessInkFeedbackCommand(3, flush_ptr, 4), FALSE);
            assert_eq!(teb::last_error(), 0x3230_0001);

            let unaligned_ptr = second.sub(5);
            std::ptr::write_unaligned(unaligned_ptr.cast::<u32>(), 777u32);
            teb::set_last_error(0x3230_0002);
            assert_eq!(NtUserProcessInkFeedbackCommand(3, unaligned_ptr, 4), FALSE);
            assert_eq!(teb::last_error(), 0x3230_0002);

            // PAGE_READONLY input page is valid for ProbeForRead.
            assert_eq!(
                memory::VirtualProtect(base.cast(), PAGE_STRIDE, PAGE_READONLY, &mut old_prot),
                TRUE
            );
            teb::set_last_error(0x3230_0003);
            assert_eq!(NtUserProcessInkFeedbackCommand(3, flush_ptr, 4), FALSE);
            assert_eq!(teb::last_error(), 0x3230_0003);

            // 4. Unsupported/invalid cmds, wrong cmd-3 sizes, bad IDs, idempotent cmd 4/2.
            for cmd in [0u32, 1, 5, 6, u32::MAX] {
                teb::set_last_error(0x3230_0010 + (cmd & 0xFF));
                assert_eq!(NtUserProcessInkFeedbackCommand(cmd, flush_ptr, 4), FALSE);
                assert_eq!(teb::last_error(), 0x3230_0010 + (cmd & 0xFF));
            }
            for bad_sz in [1u32, 2, 3, 5, 8] {
                let buf = [0u8; 8];
                teb::set_last_error(0x3230_0020 + bad_sz);
                assert_eq!(
                    NtUserProcessInkFeedbackCommand(3, buf.as_ptr(), bad_sz),
                    FALSE
                );
                assert_eq!(teb::last_error(), 0x3230_0020 + bad_sz);
            }
            for bad_id in [0u32, 1, 0x0001_0002, 4242] {
                let bytes = bad_id.to_le_bytes();
                teb::set_last_error(0x3230_0030);
                assert_eq!(NtUserProcessInkFeedbackCommand(3, bytes.as_ptr(), 4), FALSE);
                assert_eq!(teb::last_error(), 0x3230_0030);
            }

            // Idempotent cmd 4 (absent ID / non-4 size) & cmd 2 no-op return TRUE preserving LastError.
            let absent_bytes = 9999u32.to_le_bytes();
            teb::set_last_error(0x3230_0040);
            assert_eq!(
                NtUserProcessInkFeedbackCommand(4, absent_bytes.as_ptr(), 4),
                TRUE
            );
            assert_eq!(teb::last_error(), 0x3230_0040);

            let eight = [0u8; 8];
            teb::set_last_error(0x3230_0041);
            assert_eq!(NtUserProcessInkFeedbackCommand(4, eight.as_ptr(), 8), TRUE);
            assert_eq!(teb::last_error(), 0x3230_0041);

            teb::set_last_error(0x3230_0042);
            assert_eq!(
                NtUserProcessInkFeedbackCommand(2, absent_bytes.as_ptr(), 4),
                TRUE
            );
            assert_eq!(teb::last_error(), 0x3230_0042);
            assert!(!is_pen_cursor_force_hidden());
            assert_eq!(active_command_count(), 0);
        }
    }

    #[test]
    fn pen_start_stop_mouse_distinction_touch_rejection_and_nested_refcount() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let _guard = InkResetGuard::new();

        unsafe {
            let _arrow = ensure_visible_cursor();
            assert_eq!(cursor_flags(), CURSOR_SHOWING);
            assert_eq!(NtUserIsMouseInputEnabled(), TRUE);

            let (hwnd, cls) = make_window("ink323_main_wnd", 20, 20, 260, 200);

            // 1. PT_TOUCH contact must be rejected by cmd 3.
            assert_eq!(
                input::InitializeTouchInjection(4, POINTER_FEEDBACK_NONE),
                TRUE
            );
            let t_down = build_touch_info(1, 80, 80, 0x10006);
            let t_up = build_touch_info(1, 80, 80, 0x40000);
            assert_eq!(input::InjectTouchInput(1, t_down.as_ptr()), TRUE);
            let touch_id = pump_pointer_down_id(hwnd);
            teb::set_last_error(0x3230_0100);
            assert_eq!(
                NtUserProcessInkFeedbackCommand(3, touch_id.to_le_bytes().as_ptr(), 4),
                FALSE
            );
            assert_eq!(teb::last_error(), 0x3230_0100);
            assert!(!is_pen_cursor_force_hidden());
            assert_eq!(input::InjectTouchInput(1, t_up.as_ptr()), TRUE);
            send_mouse_move(5, 5);
            assert_eq!(cursor_flags(), CURSOR_SHOWING);

            // 2. Real PT_PEN Start/Stop + actual mouse-move distinction from normal pen suppression.
            let pen_dev1 = input::CreateSyntheticPointerDevice(PT_PEN, 1, POINTER_FEEDBACK_NONE);
            assert_ne!(pen_dev1, 0);
            let pen_down1 = build_pen_pti(100, 100, 0x10006, 512);
            let pen_upd1 = build_pen_pti(104, 102, 0x20006, 512);
            assert_eq!(
                NtUserInjectPointerInput(pen_dev1 as HANDLE, pen_down1.as_ptr(), 1),
                TRUE
            );
            let pen_id1 = pump_pointer_down_id(hwnd);

            // Baseline normal pen suppression clears on actual mouse move.
            assert_eq!(cursor_flags(), CURSOR_SUPPRESSED);
            send_mouse_move(6, 4);
            assert_eq!(cursor_flags(), CURSOR_SHOWING);

            // Start ForceHidePenCursor via unaligned buffer inside PAGE_READONLY 16 KiB page.
            let ro_region =
                memory::VirtualAlloc(null_mut(), PAGE_STRIDE, MEM_COMMIT_RESERVE, PAGE_READWRITE);
            assert!(!ro_region.is_null());
            let _ro_vm = VmGuard(ro_region);
            let unaligned_ro = ro_region.cast::<u8>().add(3);
            std::ptr::write_unaligned(unaligned_ro.cast::<u32>(), pen_id1);
            let mut old_prot = 0u32;
            assert_eq!(
                memory::VirtualProtect(ro_region, PAGE_STRIDE, PAGE_READONLY, &mut old_prot),
                TRUE
            );

            assert_eq!(
                NtUserInjectPointerInput(pen_dev1 as HANDLE, pen_upd1.as_ptr(), 1),
                TRUE
            );
            teb::set_last_error(0x3230_0101);
            assert_eq!(NtUserProcessInkFeedbackCommand(3, unaligned_ro, 4), TRUE);
            assert_eq!(teb::last_error(), 0x3230_0101);
            assert!(is_pen_cursor_force_hidden());
            assert_eq!(active_command_count(), 1);

            // Duplicate cmd 3 on same active pen fails without double-counting.
            teb::set_last_error(0x3230_0102);
            assert_eq!(NtUserProcessInkFeedbackCommand(3, unaligned_ro, 4), FALSE);
            assert_eq!(teb::last_error(), 0x3230_0102);
            assert_eq!(active_command_count(), 1);

            // Actual mouse move unsuppresses suppress293, yet ForceHidePenCursor keeps CURSOR_SUPPRESSED
            // while NtUserIsMouseInputEnabled stays TRUE.
            send_mouse_move(7, 3);
            inject_nt_mouse_move(2, 2);
            assert_eq!(cursor_flags(), CURSOR_SUPPRESSED);
            assert_eq!(NtUserIsMouseInputEnabled(), TRUE);

            // 3. Cross-thread cmd 3 on main thread's pen must fail without mutating state.
            let cross = std::thread::spawn(move || {
                let bytes = pen_id1.to_le_bytes();
                teb::set_last_error(0x3230_0103);
                let ok = NtUserProcessInkFeedbackCommand(3, bytes.as_ptr(), 4);
                (ok, teb::last_error())
            })
            .join()
            .unwrap();
            assert_eq!(cross, (FALSE, 0x3230_0103));
            assert!(is_pen_cursor_force_hidden());
            assert_eq!(active_command_count(), 1);

            // 4. Nested 2-pen refcount (0 -> 1 -> 2 -> 1 -> 0).
            let pen_dev2 = input::CreateSyntheticPointerDevice(PT_PEN, 1, POINTER_FEEDBACK_NONE);
            assert_ne!(pen_dev2, 0);
            let pen_down2 = build_pen_pti(140, 120, 0x10006, 600);
            assert_eq!(
                NtUserInjectPointerInput(pen_dev2 as HANDLE, pen_down2.as_ptr(), 1),
                TRUE
            );
            let pen_id2 = pump_pointer_down_id(hwnd);
            assert_ne!(pen_id1, pen_id2);

            teb::set_last_error(0x3230_0104);
            assert_eq!(
                NtUserProcessInkFeedbackCommand(3, pen_id2.to_le_bytes().as_ptr(), 4),
                TRUE
            );
            assert_eq!(teb::last_error(), 0x3230_0104);
            assert_eq!(active_command_count(), 2);
            send_mouse_move(4, 4);
            assert_eq!(cursor_flags(), CURSOR_SUPPRESSED);

            // Stop pen 1 -> refcount 2 -> 1, cursor remains suppressed.
            teb::set_last_error(0x3230_0105);
            assert_eq!(
                NtUserProcessInkFeedbackCommand(4, pen_id1.to_le_bytes().as_ptr(), 4),
                TRUE
            );
            assert_eq!(teb::last_error(), 0x3230_0105);
            assert_eq!(active_command_count(), 1);
            assert!(is_pen_cursor_force_hidden());
            assert_eq!(cursor_flags(), CURSOR_SUPPRESSED);

            // Duplicate stop on pen 1 -> idempotent TRUE, refcount still 1.
            assert_eq!(
                NtUserProcessInkFeedbackCommand(4, pen_id1.to_le_bytes().as_ptr(), 4),
                TRUE
            );
            assert_eq!(active_command_count(), 1);
            assert_eq!(cursor_flags(), CURSOR_SUPPRESSED);

            // Stop pen 2 -> refcount 1 -> 0, cursor immediately returns to CURSOR_SHOWING.
            teb::set_last_error(0x3230_0106);
            assert_eq!(
                NtUserProcessInkFeedbackCommand(4, pen_id2.to_le_bytes().as_ptr(), 4),
                TRUE
            );
            assert_eq!(teb::last_error(), 0x3230_0106);
            assert_eq!(active_command_count(), 0);
            assert!(!is_pen_cursor_force_hidden());
            assert_eq!(cursor_flags(), CURSOR_SHOWING);

            assert_eq!(NtUserRemoveInjectionDevice(pen_dev1 as HANDLE), TRUE);
            assert_eq!(NtUserRemoveInjectionDevice(pen_dev2 as HANDLE), TRUE);
            assert_eq!(window::DestroyWindow(hwnd), TRUE);
            assert_eq!(class::UnregisterClassW(cls.as_ptr(), null_mut()), TRUE);
        }
    }

    #[test]
    fn teardown_on_up_cancel_device_window_display_and_thread_exit() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let _guard = InkResetGuard::new();

        unsafe {
            let _arrow = ensure_visible_cursor();
            let (hwnd, cls) = make_window("ink323_td_wnd", 20, 20, 260, 200);
            let pen_dev = input::CreateSyntheticPointerDevice(PT_PEN, 1, POINTER_FEEDBACK_NONE);
            assert_ne!(pen_dev, 0);

            let pen_down = build_pen_pti(90, 90, 0x10006, 512);
            let pen_up = build_pen_pti(90, 90, 0x40000, 0);
            let pen_cancel = build_pen_pti(90, 90, 0x28000, 0);

            // 1. UP teardown.
            assert_eq!(
                NtUserInjectPointerInput(pen_dev as HANDLE, pen_down.as_ptr(), 1),
                TRUE
            );
            let id_up = pump_pointer_down_id(hwnd);
            assert_eq!(
                NtUserProcessInkFeedbackCommand(3, id_up.to_le_bytes().as_ptr(), 4),
                TRUE
            );
            send_mouse_move(5, 5);
            assert_eq!(cursor_flags(), CURSOR_SUPPRESSED);
            assert_eq!(
                NtUserInjectPointerInput(pen_dev as HANDLE, pen_up.as_ptr(), 1),
                TRUE
            );
            assert!(!is_pen_cursor_force_hidden());
            // Start on lifted pointer fails; mouse move clears normal pen suppression -> SHOWING.
            assert_eq!(
                NtUserProcessInkFeedbackCommand(3, id_up.to_le_bytes().as_ptr(), 4),
                FALSE
            );
            send_mouse_move(5, 5);
            assert_eq!(cursor_flags(), CURSOR_SHOWING);

            // 2. CANCEL teardown (non-canceled flag absent -> immediately CURSOR_SHOWING).
            assert_eq!(
                NtUserInjectPointerInput(pen_dev as HANDLE, pen_down.as_ptr(), 1),
                TRUE
            );
            let id_cancel = pump_pointer_down_id(hwnd);
            assert_eq!(
                NtUserProcessInkFeedbackCommand(3, id_cancel.to_le_bytes().as_ptr(), 4),
                TRUE
            );
            send_mouse_move(4, 4);
            assert_eq!(cursor_flags(), CURSOR_SUPPRESSED);
            assert_eq!(
                NtUserInjectPointerInput(pen_dev as HANDLE, pen_cancel.as_ptr(), 1),
                TRUE
            );
            assert!(!is_pen_cursor_force_hidden());
            assert_eq!(cursor_flags(), CURSOR_SHOWING);
            assert_eq!(
                NtUserProcessInkFeedbackCommand(3, id_cancel.to_le_bytes().as_ptr(), 4),
                FALSE
            );

            // 3. Display change teardown.
            assert_eq!(
                NtUserInjectPointerInput(pen_dev as HANDLE, pen_down.as_ptr(), 1),
                TRUE
            );
            let id_disp = pump_pointer_down_id(hwnd);
            assert_eq!(
                NtUserProcessInkFeedbackCommand(3, id_disp.to_le_bytes().as_ptr(), 4),
                TRUE
            );
            send_mouse_move(4, 4);
            assert_eq!(cursor_flags(), CURSOR_SUPPRESSED);
            assert_eq!(
                monitor::ChangeDisplaySettingsExW(null(), null(), null_mut(), 0, null_mut()),
                0
            );
            assert!(!is_pen_cursor_force_hidden());
            assert_eq!(cursor_flags(), CURSOR_SHOWING);
            assert_eq!(
                NtUserProcessInkFeedbackCommand(3, id_disp.to_le_bytes().as_ptr(), 4),
                FALSE
            );

            // 4. Device removal teardown.
            assert_eq!(
                NtUserInjectPointerInput(pen_dev as HANDLE, pen_down.as_ptr(), 1),
                TRUE
            );
            let id_dev = pump_pointer_down_id(hwnd);
            assert_eq!(
                NtUserProcessInkFeedbackCommand(3, id_dev.to_le_bytes().as_ptr(), 4),
                TRUE
            );
            send_mouse_move(4, 4);
            assert_eq!(cursor_flags(), CURSOR_SUPPRESSED);
            assert_eq!(NtUserRemoveInjectionDevice(pen_dev as HANDLE), TRUE);
            assert!(!is_pen_cursor_force_hidden());
            assert_eq!(cursor_flags(), CURSOR_SHOWING);
            assert_eq!(
                NtUserProcessInkFeedbackCommand(3, id_dev.to_le_bytes().as_ptr(), 4),
                FALSE
            );

            // 5. Window destroy teardown.
            let pen_dev2 = input::CreateSyntheticPointerDevice(PT_PEN, 1, POINTER_FEEDBACK_NONE);
            assert_ne!(pen_dev2, 0);
            assert_eq!(
                NtUserInjectPointerInput(pen_dev2 as HANDLE, pen_down.as_ptr(), 1),
                TRUE
            );
            let id_wnd = pump_pointer_down_id(hwnd);
            assert_eq!(
                NtUserProcessInkFeedbackCommand(3, id_wnd.to_le_bytes().as_ptr(), 4),
                TRUE
            );
            send_mouse_move(4, 4);
            assert_eq!(cursor_flags(), CURSOR_SUPPRESSED);
            assert_eq!(window::DestroyWindow(hwnd), TRUE);
            assert!(!is_pen_cursor_force_hidden());
            assert_eq!(cursor_flags(), CURSOR_SHOWING);
            assert_eq!(
                NtUserProcessInkFeedbackCommand(3, id_wnd.to_le_bytes().as_ptr(), 4),
                FALSE
            );
            assert_eq!(NtUserRemoveInjectionDevice(pen_dev2 as HANDLE), TRUE);
            assert_eq!(class::UnregisterClassW(cls.as_ptr(), null_mut()), TRUE);

            // 6. Thread exit teardown (worker exits without Stop or DestroyWindow).
            let (ready_tx, ready_rx) = mpsc::channel::<usize>();
            let (go_tx, go_rx) = mpsc::channel::<()>();
            let worker = std::thread::spawn(move || {
                let (w_hwnd, _w_cls) = make_window("ink323_worker_wnd", 320, 20, 180, 140);
                let w_dev = input::CreateSyntheticPointerDevice(PT_PEN, 1, POINTER_FEEDBACK_NONE);
                assert_ne!(w_dev, 0);
                let w_down = build_pen_pti(360, 60, 0x10006, 512);
                assert_eq!(
                    NtUserInjectPointerInput(w_dev as HANDLE, w_down.as_ptr(), 1),
                    TRUE
                );
                let w_id = pump_pointer_down_id(w_hwnd);
                assert_eq!(
                    NtUserProcessInkFeedbackCommand(3, w_id.to_le_bytes().as_ptr(), 4),
                    TRUE
                );
                ready_tx.send(w_dev).unwrap();
                go_rx.recv_timeout(Duration::from_secs(5)).unwrap();
                // Intentionally exit without Stop (cmd 4) or DestroyWindow so
                // queue/TEB teardown (`on_thread_exit`) clears the active hide.
            });

            let w_dev = ready_rx.recv_timeout(Duration::from_secs(5)).unwrap();
            send_mouse_move(5, 5);
            assert!(is_pen_cursor_force_hidden());
            assert_eq!(cursor_flags(), CURSOR_SUPPRESSED);

            go_tx.send(()).unwrap();
            worker.join().unwrap();

            assert!(!is_pen_cursor_force_hidden());
            assert_eq!(cursor_flags(), CURSOR_SHOWING);
            assert_eq!(NtUserRemoveInjectionDevice(w_dev as HANDLE), TRUE);
        }
    }
}
