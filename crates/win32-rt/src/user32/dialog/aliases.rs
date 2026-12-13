//! Opposite-encoding window and dialog procedure handles.
//! Based on Wine 12.0-rc2 dlls/user32/winproc.c and tests/dialog.c,
//! Copyright 1995 Martin von Loewis. SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! A caller requesting the other encoding gets an opaque CallWindowProc
//! token. The underlying typed host or validated guest callback is kept
//! separate from that token. No guest-writable pointer is ever cast to
//! a function pointer and no executable trampoline is allocated.

use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};

// The sign-extended range is disjoint from positive 0xffffxxxx host
// procedure handles and user-mode addresses. Never reuse a stale token.
const FIRST: usize = 0xffff_ffff_ffff_0100;
const LAST: usize = 0xffff_ffff_ffff_fffe;

#[derive(Clone, Copy, Eq, PartialEq, Hash)]
struct Target {
    proc: usize,
    ansi: bool,
    dialog: bool,
}

#[derive(Default)]
struct Aliases {
    by_target: HashMap<Target, usize>,
    by_token: HashMap<usize, Target>,
}

static TABLE: OnceLock<Mutex<HashMap<usize, Aliases>>> = OnceLock::new();

pub(in crate::user32) fn is_proc_alias(token: usize) -> bool {
    (FIRST..=LAST).contains(&token)
}

fn valid(target: Target) -> bool {
    if target.proc == 0 || is_proc_alias(target.proc) {
        return false;
    }
    if target.dialog {
        valid_dialog_proc(target.proc)
    } else {
        resolve_typed_wndproc(target.proc).is_some()
            || (crate::has_guest_dispatcher() && is_validated_guest_wndproc_target(target.proc))
    }
}

/// Caller already owns the window lock. Do not look up window state here.
pub(in crate::user32) fn proc_alias(hwnd: usize, target: usize, target_ansi: bool, dialog: bool) -> usize {
    static NEXT: AtomicUsize = AtomicUsize::new(FIRST);
    let target = Target {
        proc: target,
        ansi: target_ansi,
        dialog,
    };
    if !valid(target) {
        set_error(e::INVALID_PARAMETER);
        return 0;
    }
    let mut table = TABLE
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let entries = table.entry(hwnd).or_default();
    if let Some(token) = entries.by_target.get(&target) {
        return *token;
    }
    let Ok(token) = NEXT.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |value| value.checked_add(1)) else {
        set_error(8); // ERROR_NOT_ENOUGH_MEMORY
        return 0;
    };
    entries.by_target.insert(target, token);
    entries.by_token.insert(token, target);
    token
}

pub(in crate::user32) fn unwrap_proc_alias(hwnd: usize, token: usize) -> Option<(usize, bool, bool)> {
    if !is_proc_alias(token) {
        return None;
    }
    let target = {
        let table = TABLE.get()?.lock().unwrap_or_else(|e| e.into_inner());
        // Wine's AllocProc also allocates process-wide procedure handles.
        // Never fall back to another HWND's private aliases.
        *table.get(&hwnd).and_then(|a| a.by_token.get(&token))
            .or_else(|| table.get(&0)?.by_token.get(&token))?
    };
    // An executable VM region may have been released since registration.
    valid(target).then_some((target.proc, target.ansi, target.dialog))
}

pub(super) fn forget(hwnd: usize) {
    if let Some(table) = TABLE.get() {
        table.lock().unwrap_or_else(|e| e.into_inner()).remove(&hwnd);
    }
}

pub(in crate::user32) unsafe fn call_proc_alias(
    p: usize,
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    ansi: bool,
) -> Option<LRESULT> {
    if !is_proc_alias(p) {
        return None;
    }
    let Some((target, target_ansi, _)) = unwrap_proc_alias(hwnd as usize, p)
        .filter(|_| window::exists(hwnd as usize) && misc::can_invoke_guest_hooks_on_this_thread())
    else {
        set_error(e::INVALID_PARAMETER);
        return Some(0);
    };
    Some(window::dispatch_converted_proc(
        target,
        hwnd,
        msg,
        wp,
        lp,
        ansi,
        target_ansi,
    ))
}

/// Get/SetWindowLongPtr(A/W) enters here only for DWLP_DLGPROC. Preserve
/// the actual target bytes in the extra area so narrower accesses agree.
/// The window's class encoding never changes when its DLGPROC changes.
pub(in crate::user32) fn proc_slot(hwnd: usize, value: Option<isize>, ansi: bool) -> Option<isize> {
    let win = window::get(hwnd)?;
    if win.class.atom != class::ATOM_DIALOG {
        return None;
    }
    let mut data = win.data();
    let slot = data.extra.get_mut(DWLP_DLGPROC as usize..DWLP_DLGPROC as usize + 8)?;
    let mut map = dialogs().lock().unwrap_or_else(|e| e.into_inner());
    let state = map.get_mut(&hwnd)?;
    state.unicode?;
    let old = usize::from_le_bytes((&*slot).try_into().ok()?);
    let previous = if old == 0 || state.proc_ansi == ansi {
        old
    } else {
        let alias = proc_alias(hwnd, old, state.proc_ansi, true);
        if alias == 0 {
            return Some(0);
        }
        alias
    };
    if let Some(value) = value {
        let value = value as usize;
        let (next, target_ansi) = if is_proc_alias(value) {
            let Some((target, encoding, true)) = unwrap_proc_alias(hwnd, value) else {
                set_error(e::INVALID_PARAMETER);
                return Some(0);
            };
            (target, encoding)
        } else {
            (value, ansi)
        };
        slot.copy_from_slice(&next.to_le_bytes());
        state.proc_ansi = target_ansi;
        set_error(0);
    }
    Some(previous as isize)
}

/// Direct DefDlgProcA/W calls retain the caller's original message bytes,
/// regardless of the encoding last used to replace DWLP_DLGPROC.
pub(super) fn raw_proc(hwnd: usize) -> usize {
    let Some(win) = window::get(hwnd) else { return 0 };
    let data = win.data();
    data.extra
        .get(DWLP_DLGPROC as usize..DWLP_DLGPROC as usize + 8)
        .map_or(0, |v| usize::from_le_bytes(v.try_into().unwrap()))
}
