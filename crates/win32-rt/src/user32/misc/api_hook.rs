//! Wine 12 private USER32 and UXTHEME hook contract (include/winuser.h,
//! dlls/user32/hook.c, Copyright 2002 Alexandre Julliard and 2005 Dmitry
//! Timoshkov, LGPL-2.1-or-later). Replacement tables are snapshots. Never
//! keep the registration lock across calls to a hook or original procedure.

use super::*;
use std::sync::Mutex;

type Table = [usize; 4];

#[derive(Clone, Copy)]
enum Hooks {
    Original,
    Theme,
    Custom(Table),
}

static HOOKS: Mutex<Hooks> = Mutex::new(Hooks::Theme);

fn current() -> Hooks {
    *HOOKS.lock().unwrap_or_else(|p| p.into_inner())
}

pub(crate) fn install_theme_hooks() -> BOOL {
    *HOOKS.lock().unwrap_or_else(|p| p.into_inner()) = Hooks::Theme;
    TRUE
}

pub(crate) fn theme_hooks_active() -> bool {
    matches!(current(), Hooks::Theme)
}

unsafe extern "win64" fn original_dialog(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    unicode: BOOL,
) -> LRESULT {
    dialog::def_dlg_proc_impl(hwnd, msg, wp, lp, unicode == FALSE)
}

unsafe extern "win64" fn original_scroll(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    _unicode: BOOL,
) -> LRESULT {
    controls::scroll_wndproc(hwnd, msg, wp, lp)
}

// Win64 passes the 16-byte RECT by address, as a caller-owned copy.
unsafe extern "win64" fn original_button(
    _hwnd: HWND,
    dc: usize,
    glyph: u32,
    area: *const RECT,
    down: BOOL,
    disabled: BOOL,
) {
    if glyph > 4 || !guest::valid(area as usize, 16, false) {
        set_error(e::INVALID_PARAMETER);
        return;
    }
    let mut rect = area.read_unaligned();
    let state = glyph
        | if disabled != FALSE {
            0x100
        } else if down != FALSE {
            0x200
        } else {
            0
        };
    DrawFrameControl(dc, &mut rect, 1, state);
}

fn original() -> Table {
    [
        original_dialog as *const () as usize,
        original_button as *const () as usize,
        controls::original_scroll_draw(),
        original_scroll as *const () as usize,
    ]
}

fn eligible(address: usize) -> bool {
    crate::has_guest_dispatcher() && crate::user32::is_validated_guest_wndproc_target(address)
}

pub unsafe extern "win64" fn RegisterUserApiHook(new: *const usize, old: *mut usize) -> BOOL {
    if new.is_null() {
        return FALSE;
    }
    if !guest::valid(new as usize, 32, false)
        || (!old.is_null() && !guest::valid(old as usize, 32, true))
    {
        set_error(e::NOACCESS);
        return FALSE;
    }
    let mut slots = new.cast::<Table>().read_unaligned();
    let defaults = original();
    for (index, p) in slots.iter_mut().enumerate() {
        if *p == defaults[index] || *p == 0 {
            *p = 0;
        } else if !eligible(*p) {
            set_error(e::INVALID_PARAMETER);
            return FALSE;
        } else if index == 2 && !crate::has_guest13_dispatcher() {
            // Embedders can opt out of extended callbacks. Never pass a
            // truncated ScrollBarDraw frame in that configuration.
            set_error(e::NOT_SUPPORTED);
            return FALSE;
        }
    }
    if !old.is_null() {
        for ptr in defaults {
            crate::register_native_va(ptr as u64, ptr);
        }
        old.cast::<Table>().write_unaligned(defaults);
    }
    *HOOKS.lock().unwrap_or_else(|p| p.into_inner()) = Hooks::Custom(slots);
    TRUE
}

pub unsafe extern "win64" fn UnregisterUserApiHook() {
    *HOOKS.lock().unwrap_or_else(|p| p.into_inner()) = Hooks::Original;
}

fn resolve(index: usize) -> Option<usize> {
    if !can_invoke_guest_hooks_on_this_thread() {
        return None;
    }
    let Hooks::Custom(table) = current() else {
        return None;
    };
    let address = table[index];
    (address != 0 && eligible(address)).then_some(address)
}

pub(in crate::user32) fn scroll_draw_target() -> Option<usize> {
    resolve(2).filter(|_| crate::has_guest13_dispatcher())
}

pub(in crate::user32) unsafe fn call_proc(
    dialog: bool,
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    unicode: BOOL,
) -> Option<LRESULT> {
    let target = resolve(if dialog { 0 } else { 3 })?;
    Some(crate::call_guest8(
        target,
        hwnd as u64,
        msg as u64,
        wp as u64,
        lp as u64,
        unicode as u64,
        0,
        0,
        0,
    ) as LRESULT)
}

pub(super) unsafe fn call_button(
    hwnd: HWND,
    dc: usize,
    glyph: u32,
    rect: RECT,
    state: u32,
) -> bool {
    let Some(target) = resolve(1) else {
        return false;
    };
    #[repr(C, align(16))]
    struct Copy(RECT);
    let mut area = Copy(rect);
    crate::call_guest8(
        target,
        hwnd as u64,
        dc as u64,
        glyph as u64,
        &mut area.0 as *mut RECT as u64,
        ((state & 0x200) != 0) as u64,
        ((state & 0x100) != 0) as u64,
        0,
        0,
    );
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};

    #[test]
    fn register_is_atomic_and_unaligned_and_restores_originals() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let saved = current();
        unsafe {
            let mut raw = [0xa5u8; 34];
            let output = raw.as_mut_ptr().add(1).cast::<usize>();
            assert_eq!(RegisterUserApiHook(null(), output), FALSE);
            assert_eq!(RegisterUserApiHook([1, 0, 0, 0].as_ptr(), output), FALSE);
            assert_eq!(raw, [0xa5; 34]);
            assert_eq!(RegisterUserApiHook([0; 4].as_ptr(), output), TRUE);
            assert_eq!(output.cast::<Table>().read_unaligned(), original());
            assert_eq!((raw[0], raw[33]), (0xa5, 0xa5));
            assert!(!theme_hooks_active());
            assert_eq!(RegisterUserApiHook(output, null_mut()), TRUE);
            UnregisterUserApiHook();
            assert!(matches!(current(), Hooks::Original));
            assert_eq!(install_theme_hooks(), TRUE);
            assert!(theme_hooks_active());
        }
        *HOOKS.lock().unwrap_or_else(|e| e.into_inner()) = saved;
    }
}
