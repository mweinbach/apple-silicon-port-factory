//! Wine's private USER32 UserRegisterWowHandlers tables. Wine 12.0-rc2
//! dlls/user32/controls.h (Copyright 2000 Alexandre Julliard), winproc.c
//! (Copyright 1995 Martin von Loewis, 1996 Alexandre Julliard) and win.c.
//! SPDX-License-Identifier: LGPL-2.1-or-later.
//!
//! Never interpret a guest-supplied address as a host fn pointer. The
//! registered defaults use the same VA dispatch as RegisterUserApiHook.

use super::*;
use std::sync::atomic::{AtomicBool, Ordering};
type New = [usize; 10];
type Old = [usize; 12];
static ACTIVE: AtomicBool = AtomicBool::new(false);
static HOOKS: Mutex<New> = Mutex::new([0; 10]);

macro_rules! original {
    ($name:ident, $f:path) => {
        unsafe extern "win64" fn $name(
            hwnd: HWND,
            msg: u32,
            wp: WPARAM,
            lp: LPARAM,
            _unicode: BOOL,
        ) -> LRESULT {
            if !window::exists(hwnd as usize) {
                set_error(e::INVALID_WINDOW_HANDLE);
                return 0;
            }
            $f(hwnd, msg, wp, lp)
        }
    };
}
original!(button, button_wndproc);
original!(combo_proc, combo::wndproc);
original!(edit_proc, edit_wndproc);
original!(list_proc, list::wndproc);
original!(mdi_proc, mdi::wndproc);
original!(scroll_proc, scroll::wndproc);
original!(label_proc, static_wndproc);

unsafe extern "win64" fn create(
    raw: *const window::CREATESTRUCT,
    class: LPCWSTR,
    _module: HINSTANCE,
    unicode: BOOL,
) -> HWND {
    if !guest::valid(raw as usize, 80, false) {
        set_error(e::NOACCESS);
        return std::ptr::null_mut();
    }
    let cs = raw.read_unaligned();
    let mut converted;
    let name = if unicode == FALSE && cs.name > u16::MAX as usize {
        let Some(mut text) = window::read_window_text(cs.name as *const u8, true) else {
            return std::ptr::null_mut();
        };
        text.push(0);
        converted = text;
        converted.as_mut_ptr() as LPCWSTR
    } else {
        cs.name as LPCWSTR
    };
    window::create_window_w(
        cs.exstyle,
        class,
        name,
        cs.style as u32,
        cs.x,
        cs.y,
        cs.cx,
        cs.cy,
        cs.parent as HWND,
        cs.menu,
        cs.instance as HINSTANCE,
        cs.create_params as LPVOID,
    )
}

unsafe extern "win64" fn full_handle(hwnd: HWND) -> HWND {
    window::full_window_handle(hwnd as usize) as HWND
}

unsafe extern "win64" fn alloc_proc(target: usize, unicode: BOOL) -> usize {
    if target == 0 {
        return 0;
    }
    // Key 0 owns process-wide aliases. Per-window aliases remain local.
    dialog::proc_alias(0, target, unicode == FALSE, false)
}

fn original_table() -> Old {
    [
        button as *const () as usize,
        combo_proc as *const () as usize,
        edit_proc as *const () as usize,
        list_proc as *const () as usize,
        mdi_proc as *const () as usize,
        scroll_proc as *const () as usize,
        label_proc as *const () as usize,
        create as *const () as usize,
        full_handle as *const () as usize,
        alloc_proc as *const () as usize,
        dialog::wow::get_info as *const () as usize,
        dialog::wow::run as *const () as usize,
    ]
}

fn allowed(addr: usize) -> bool {
    crate::has_guest_dispatcher() && is_validated_guest_wndproc_target(addr)
}

pub unsafe extern "win64" fn UserRegisterWowHandlers(new: *const usize, old: *mut usize) {
    if !guest::valid(new as usize, std::mem::size_of::<New>(), false)
        || !guest::valid(old as usize, std::mem::size_of::<Old>(), true)
    {
        set_error(e::NOACCESS);
        return;
    }
    let mut input = new.cast::<New>().read_unaligned();
    let defaults = original_table();
    for (i, item) in input.iter_mut().enumerate() {
        // Entries 8 and 9 are for calling a Win16 window or dialog proc.
        // They have no native equivalent in the opposite table.
        if i < 8 && *item == defaults[i] {
            *item = 0;
        }
        if *item != 0 && !allowed(*item) {
            set_error(e::INVALID_PARAMETER);
            return;
        }
    }
    for ptr in defaults {
        crate::register_native_va(ptr as u64, ptr);
    }
    old.cast::<Old>().write_unaligned(defaults);
    *HOOKS.lock().unwrap_or_else(|e| e.into_inner()) = input;
    ACTIVE.store(input[..8].iter().any(|&p| p != 0), Ordering::Release);
}

fn target(index: usize) -> Option<usize> {
    let p = HOOKS.lock().unwrap_or_else(|e| e.into_inner())[index];
    (p != 0 && allowed(p) && misc::can_invoke_guest_hooks_on_this_thread()).then_some(p)
}

pub(in crate::user32) unsafe fn control(
    proc: usize,
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
) -> Option<LRESULT> {
    if !ACTIVE.load(Ordering::Acquire) {
        return None;
    }
    let i = match proc {
        WNDPROC_HANDLE_BUTTON => 0,
        WNDPROC_HANDLE_EDIT => 2,
        WNDPROC_HANDLE_STATIC => 6,
        WNDPROC_HANDLE_DEFAULT_CTRL => {
            let w = window::get(hwnd as usize)?;
            match w.class.name.as_str() {
                "ComboBox" => 1,
                "ListBox" => 3,
                "MDIClient" => 4,
                "ScrollBar" => 5,
                _ => return None,
            }
        }
        _ => return None,
    };
    let p = target(i)?;
    let unicode = window::IsWindowUnicode(hwnd);
    Some(crate::call_guest8(
        p,
        hwnd as u64,
        msg as u64,
        wp as u64,
        lp as u64,
        unicode as u64,
        0,
        0,
        0,
    ) as isize)
}

pub(in crate::user32) unsafe fn create_hook(
    cs: &mut window::CREATESTRUCT,
    cls: LPCWSTR,
    unicode: BOOL,
) -> Option<HWND> {
    if !ACTIVE.load(Ordering::Acquire) {
        return None;
    }
    let p = target(7)?;
    let module = cs.instance;
    Some(crate::call_guest8(
        p,
        cs as *mut _ as u64,
        cls as u64,
        module as u64,
        unicode as u64,
        0,
        0,
        0,
        0,
    ) as HWND)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn invalid_handlers_hold_original_output_and_dialog_info_tracks_lifetime() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let mut new = [0usize; 10];
            new[2] = 1;
            let mut old = [42usize; 12];
            UserRegisterWowHandlers(new.as_ptr(), old.as_mut_ptr());
            assert_eq!(old, [42; 12]);
            assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);
            let h = window::create_virtual_dialog_hwnd("#32770", "", 0, WNDPROC_HANDLE_DEF_DLG_W)
                as HWND;
            assert!(dialog::wow::get_info(h, FALSE).is_null());
            let info = dialog::wow::get_info(h, TRUE).cast::<u8>();
            assert!(!info.is_null());
            assert_eq!(info, dialog::wow::get_info(h, FALSE).cast());
            assert_eq!(full_handle(h), h);
            assert_eq!(full_handle((h as usize & 0xffff) as HWND), h);
            assert_eq!(dialog::EndDialog(h, 0x112233445566), TRUE);
            assert_eq!(
                info.add(32).cast::<isize>().read_unaligned(),
                0x112233445566
            );
            assert_eq!(info.add(40).cast::<u32>().read_unaligned(), 1);
            assert_eq!(dialog::wow::run(h, std::ptr::null_mut()), 0x112233445566);
            assert!(!window::exists(h as usize));
            assert!(dialog::wow::get_info(h, FALSE).is_null());
        }
    }
}
