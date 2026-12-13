//! The MDI Window menu's overflow dialog.
//! Adapted from Wine 12.0-rc2 dlls/user32/{mdi.c,user32.rc}.
//! Copyright 1993-1994, 2001 Alexandre Julliard, 1994 Bob Amstadt,
//! 1995-1996 Alex Korobka. SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;
use crate::misc::gdi32;

pub(super) const LIMIT: usize = 9;
pub(super) const TITLE_CAP: usize = 160;
const LIST: u16 = 100;
const OK: u16 = 1;
const CANCEL: u16 = 2;

/// Serialize the built-in resource for the same bounded DLGTEMPLATE reader
/// and dialog manager used by guest templates. All fields are little endian.
fn template() -> Vec<u16> {
    let style = ws::POPUP | ws::CAPTION | ws::SYSMENU | 0x80 /* DS_MODALFRAME */ | 0x40 /* DS_SETFONT */;
    let mut data = vec![style as u16, (style >> 16) as u16, 0, 0, 3, 20, 20, 232, 122, 0, 0];
    data.extend("Select Window".encode_utf16());
    data.extend([0, 8]);
    data.extend("MS Shell Dlg".encode_utf16());
    data.push(0);
    let common = ws::CHILD | ws::VISIBLE | ws::TABSTOP;
    let items = [
        (
            LIST,
            0x83,
            common | ws::VSCROLL | ws::HSCROLL | ws::BORDER | list::NOTIFY,
            [5, 7, 222, 90],
            "",
        ),
        (
            OK,
            0x80,
            common | 1, /* BS_DEFPUSHBUTTON */
            [75, 100, 35, 14],
            "OK",
        ),
        (CANCEL, 0x80, common, [120, 100, 35, 14], "Cancel"),
    ];
    for (id, class, style, rect, title) in items {
        if data.len() & 1 != 0 {
            data.push(0);
        }
        data.extend([style as u16, (style >> 16) as u16, 0, 0]);
        data.extend(rect);
        data.extend([id, 0xffff, class]);
        data.extend(title.encode_utf16());
        data.extend([0, 0]);
    }
    data
}

unsafe fn populate(hwnd: HWND, client: usize) -> bool {
    let Some(c) = state(client) else { return false };
    let list = dialog::GetDlgItem(hwnd, LIST as i32) as usize;
    if list == 0 {
        return false;
    }
    let mut widest = 0;
    let dc = gdi32::CreateCompatibleDC(0);
    let font = send_message(list, wm::GETFONT, 0, 0) as usize;
    let old = if dc != 0 && font != 0 {
        gdi32::SelectObject(dc, font)
    } else {
        0
    };
    for child in c.children {
        // Row positions can change as children are renamed or destroyed.
        // Associate the handle with the actual insertion index.
        let Some(mut title) = window::internal_text(child).filter(|s| !s.is_empty()) else {
            continue;
        };
        title.truncate(TITLE_CAP);
        let mut extent = gdi32::SIZE { cx: 0, cy: 0 };
        if dc != 0 && gdi32::GetTextExtentPoint32W(dc, title.as_ptr(), title.len() as i32, &mut extent) != FALSE {
            widest = widest.max(extent.cx);
        }
        title.push(0);
        let row = send_message(list, list::LB_ADDSTRING, 0, title.as_ptr() as LPARAM);
        if row >= 0 {
            send_message(list, list::LB_SETITEMDATA, row as WPARAM, child as LPARAM);
        }
    }
    if dc != 0 {
        if old != 0 {
            gdi32::SelectObject(dc, old);
        }
        gdi32::DeleteDC(dc);
    }
    send_message(list, list::LB_SETHORIZONTALEXTENT, widest as WPARAM, 0);
    let count = send_message(list, list::LB_GETCOUNT, 0, 0);
    if count <= 0 {
        return false;
    }
    send_message(list, list::LB_SETCURSEL, LIMIT.min(count as usize - 1), 0);
    true
}

unsafe extern "win64" fn procedure(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        wm::INITDIALOG => {
            if !populate(hwnd, lp as usize) {
                dialog::EndDialog(hwnd, 0);
            }
            1
        }
        wm::COMMAND if wp as u16 == CANCEL => {
            dialog::EndDialog(hwnd, 0);
            1
        }
        wm::COMMAND if wp as u16 == OK || (wp as u16 == LIST && (wp >> 16) as u16 == 2/* LBN_DBLCLK */) => {
            let list = dialog::GetDlgItem(hwnd, LIST as i32) as usize;
            let row = send_message(list, list::LB_GETCURSEL, 0, 0);
            if row >= 0 {
                let child = send_message(list, list::LB_GETITEMDATA, row as WPARAM, 0);
                if child != -1 {
                    dialog::EndDialog(hwnd, child);
                }
            }
            1
        }
        _ => 0,
    }
}

pub(super) unsafe fn select(client: usize, owner: HWND) -> Option<usize> {
    let data = template();
    let result = dialog::run_modal_dialog(
        null_mut(),
        data.as_ptr().cast(),
        Some(std::mem::size_of_val(data.as_slice())),
        owner,
        register_typed_host_wndproc(procedure),
        client as LPARAM,
        false,
    );
    if result == 0 || result == -1 {
        return None;
    }
    // The nested message loop can remove the original child or client.
    let child = result as usize;
    state(client)?.children.contains(&child).then_some(child)
}
