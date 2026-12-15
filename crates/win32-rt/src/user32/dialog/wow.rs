//! Win64 DIALOGINFO layout used by Wine's UserRegisterWowHandlers.
//! See Wine 12.0-rc2 dlls/user32/controls.h, Copyright 2000 Alexandre
//! Julliard. SPDX-License-Identifier: LGPL-2.1-or-later.
//! A guest-visible mirror is bound to its owning dialog, never a pointer
//! into the Rust map or the native state used for teardown.

use super::*;
use std::cell::UnsafeCell;

#[derive(Debug, Clone, Copy, Default)]
#[repr(C)]
pub(in crate::user32) struct Info {
    focus: usize,
    font: usize,
    menu: usize,
    base_x: u32,
    base_y: u32,
    result: isize,
    flags: u32,
    reserved: u32,
}
const _: () = assert!(std::mem::size_of::<Info>() == 48);

pub(super) type Mirror = Box<UnsafeCell<Info>>;

pub(super) fn update(state: &mut DialogState) {
    if let Some(slot) = state.wow.as_ref() {
        let p = slot.get();
        unsafe {
            std::ptr::addr_of_mut!((*p).result).write_unaligned(if state.ended {
                state.result
            } else {
                state.def_id as isize
            });
            std::ptr::addr_of_mut!((*p).flags).write_unaligned(state.ended as u32);
        }
    }
}

pub(in crate::user32) unsafe extern "win64" fn get_info(hwnd: HWND, create: BOOL) -> *mut Info {
    let h = hwnd as usize;
    let Some(w) = window::get(h) else {
        set_error(e::INVALID_WINDOW_HANDLE);
        return std::ptr::null_mut();
    };
    if w.tid != crate::teb::thread_id() {
        set_error(e::WINDOW_OF_OTHER_THREAD);
        return std::ptr::null_mut();
    }
    let focus = input::GetFocus();
    let focus = if window::IsChild(hwnd, focus) != FALSE {
        focus as usize
    } else {
        0
    };
    let menu = misc::GetMenu(hwnd);
    let units = GetDialogBaseUnits();
    let mut map = dialogs().lock().unwrap_or_else(|e| e.into_inner());
    if create != FALSE && w.class.atom == class::ATOM_DIALOG {
        map.entry(h).or_insert_with(|| DialogState {
            proc_ansi: false,
            cleanup: None,
            private_post: None,
            unicode: Some(true),
            ended: false,
            result: 0,
            def_id: 0,
            base_units: ((units & 0xffff) as i32, (units >> 16) as i32),
            font: 0,
            wow: None,
        });
    }
    let Some(state) = map.get_mut(&h) else {
        return std::ptr::null_mut();
    };
    let info = Info {
        focus,
        font: state.font,
        menu,
        base_x: state.base_units.0 as u32,
        base_y: state.base_units.1 as u32,
        result: if state.ended {
            state.result
        } else {
            state.def_id as isize
        },
        flags: state.ended as u32,
        reserved: 0,
    };
    let p = state
        .wow
        .get_or_insert_with(|| Box::new(UnsafeCell::new(info)))
        .get();
    std::ptr::addr_of_mut!((*p).focus).write_unaligned(focus);
    std::ptr::addr_of_mut!((*p).menu).write_unaligned(menu);
    p
}

pub(in crate::user32) unsafe extern "win64" fn run(hwnd: HWND, owner: HWND) -> isize {
    let h = hwnd as usize;
    let Some(w) = window::get(h) else {
        set_error(e::INVALID_WINDOW_HANDLE);
        return -1;
    };
    if w.tid != crate::teb::thread_id() {
        set_error(e::WINDOW_OF_OTHER_THREAD);
        return -1;
    }
    if !owner.is_null() && (owner == hwnd || w.data().owner != owner as usize) {
        set_error(e::INVALID_PARAMETER);
        return -1;
    }
    {
        let mut map = dialogs().lock().unwrap_or_else(|e| e.into_inner());
        let Some(state) = map.get_mut(&h) else {
            set_error(e::INVALID_WINDOW_HANDLE);
            return -1;
        };
        if let Some(slot) = state.wow.as_ref() {
            let info = slot.get().read_unaligned();
            if info.flags & 1 != 0 && !state.ended {
                state.ended = true;
                state.result = info.result;
            } else if !state.ended {
                state.def_id = info.result as u16;
            }
        }
    }
    let disabled = !owner.is_null() && EnableWindow(owner, FALSE) == FALSE;
    modal_loop(hwnd, owner, disabled)
}
