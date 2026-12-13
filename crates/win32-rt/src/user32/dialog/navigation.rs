//! Dialog mnemonics, default push buttons and focus changes adapted from
//! Wine 12.0-rc2 dlls/user32/dialog.c and defdlg.c.
//! Copyright 1993, 1994, 1996 Alexandre Julliard. SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;

const DLGC_HASSETSEL: LRESULT = 8;

fn push_code(control: usize) -> LRESULT {
    if control == 0 {
        return 0;
    }
    send_message(control, wm::GETDLGCODE, 0, 0) & (DLGC_UNDEFPUSHBUTTON | DLGC_DEFPUSHBUTTON)
}

fn default_control(dialog: usize) -> Option<usize> {
    navigation_order(dialog)
        .into_iter()
        .find(|&h| push_code(h) & DLGC_DEFPUSHBUTTON != 0 && window::is_child_of(h, dialog))
}

fn configured(dialog: usize) -> Option<u16> {
    dialogs()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&dialog)
        .filter(|d| !d.ended)
        .map(|d| d.def_id)
}

pub(super) fn default_id(dialog: usize) -> LRESULT {
    let Some(mut id) = configured(dialog) else { return 0 };
    if id == 0 {
        let Some(button) = default_control(dialog).and_then(window::get) else {
            return 0;
        };
        id = button.data().id as u16;
    }
    make_long(id as i32, DC_HASDEFID as i32)
}

// Selecting a different push button for keyboard focus only changes its
// presentation. The stored command ID survives temporary focus changes.
fn set_default_style(dialog: usize, next: usize, code: LRESULT) {
    if let Some(old) = default_control(dialog).filter(|&old| old != next) {
        send_message(old, wm::BM_SETSTYLE, controls::BS_PUSHBUTTON as usize, 1);
    }
    if code & DLGC_UNDEFPUSHBUTTON != 0 && window::is_child_of(next, dialog) {
        send_message(next, wm::BM_SETSTYLE, BS_DEFPUSHBUTTON as usize, 1);
    }
}

pub(super) unsafe fn set_default_id(dialog: usize, id: u16) {
    {
        let mut map = dialogs().lock().unwrap_or_else(|e| e.into_inner());
        let Some(state) = map.get_mut(&dialog).filter(|d| !d.ended) else {
            return;
        };
        state.def_id = id;
        super::wow::update(state);
    }
    let next = GetDlgItem(dialog as HWND, i32::from(id)) as usize;
    let code = push_code(next);
    if next == 0 || code != 0 {
        set_default_style(dialog, next, code);
    }
}

pub(super) unsafe fn next_control(dialog: usize, wp: WPARAM, lp: LPARAM) {
    let target = if lp != 0 {
        wp
    } else {
        GetNextDlgTabItem(dialog as HWND, input::GetFocus(), (wp != 0) as BOOL) as usize
    };
    if target == 0 || !window::is_child_of(target, dialog) {
        return;
    }
    let code = send_message(target, wm::GETDLGCODE, 0, 0);
    if code & DLGC_HASSETSEL != 0 {
        send_message(target, wm::EM_SETSEL, 0, -1);
    }
    if !window::is_child_of(target, dialog) {
        return;
    }
    input::set_focus(target);
    if code & (DLGC_DEFPUSHBUTTON | DLGC_UNDEFPUSHBUTTON) != 0 {
        set_default_style(dialog, target, code);
    } else if let Some(id) = configured(dialog) {
        let button = GetDlgItem(dialog as HWND, i32::from(id)) as usize;
        set_default_style(dialog, button, push_code(button));
    }
}

fn mnemonic(text: &[u16]) -> Option<u16> {
    let mut chars = text.iter().copied();
    while let Some(ch) = chars.next() {
        if ch != b'&' as u16 {
            continue;
        }
        let key = chars.next()?;
        if key != b'&' as u16 {
            return Some(crate::strings::wlower(key));
        }
    }
    None
}

pub(super) unsafe fn accelerator(dialog: usize, msg: &MSG, raw: *mut MSG) -> bool {
    if msg.message == wm::CHAR {
        let code = send_message(msg.hwnd, wm::GETDLGCODE, msg.wparam, raw as LPARAM);
        if code & (controls::DLGC_WANTCHARS | DLGC_WANTMESSAGE) != 0
            || (msg.wparam == VK_TAB && code & DLGC_WANTTAB != 0)
        {
            return false;
        }
    }
    if msg.wparam > u16::MAX as usize {
        return false;
    }
    let key = crate::strings::wlower(msg.wparam as u16);
    // Mnemonics may be on nested child windows regardless of TABSTOP.
    // Snapshot the traversal before sending messages that may rebuild it.
    let mut order = Vec::new();
    let mut pending = window::children_of(dialog);
    pending.reverse();
    let mut seen = std::collections::HashSet::from([dialog]);
    while let Some(child) = pending.pop() {
        if seen.insert(child) && is_control_visible_enabled(child) {
            order.push(child);
            pending.extend(window::children_of(child).into_iter().rev());
        }
    }
    if let Some(start) = order.iter().position(|&control| control == msg.hwnd) {
        order.rotate_left(start);
    }
    for control in order {
        let code = send_message(control, wm::GETDLGCODE, 0, 0);
        if code & (controls::DLGC_BUTTON | controls::DLGC_STATIC) == 0 {
            continue;
        }
        let mut text = [0u16; 128];
        let n = window::GetWindowTextW(control as HWND, text.as_mut_ptr(), text.len() as i32);
        if n <= 0
            || mnemonic(&text[..(n as usize).min(text.len())]) != Some(key)
            || !window::is_child_of(control, dialog)
            || !is_control_visible_enabled(control)
        {
            continue;
        }
        if code & controls::DLGC_STATIC != 0
            || window::get(control).is_some_and(|w| w.data().style & BS_TYPEMASK == controls::BS_GROUPBOX)
        {
            send_message(dialog, wm::NEXTDLGCTL, control, 1);
            send_message(dialog, wm::NEXTDLGCTL, 0, 0);
        } else {
            send_message(control, wm::BM_CLICK, 0, 0);
        }
        return true;
    }
    false
}
