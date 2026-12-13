//! Control helpers from Wine 12.0-rc2 dlls/comctl32/commctrl.c.
//! Copyright 1997 Dimitrie O. Paun, 1998 Juergen Schmied, 1998 and 2000 Eric Kohl,
//! 2014-2015 Michael Müller. LGPL-2.1-or-later.

use super::super::comctl32_v6::{self, NmHdr};
use crate::types::*;
use crate::user32::{
    class, dialog, message::SendMessageW, misc, window, wm, ws, LPARAM, LRESULT, RECT, WPARAM,
};
use std::ptr::null_mut;

// The v5 DLL owns these classes. In particular, the built-in edit and button
// classes are user32's responsibility in the absence of a v6 activation context.
const CLASSES: &[&str] = &[
    "ComboBoxEx32",
    "msctls_hotkey32",
    "msctls_progress32",
    "msctls_statusbar32",
    "msctls_trackbar32",
    "msctls_updown32",
    "NativeFontCtl",
    "ReBarWindow32",
    "SysAnimate32",
    "SysDateTimePick32",
    "SysHeader32",
    "SysIPAddress32",
    "SysListView32",
    "SysMonthCal32",
    "SysPager",
    "SysTabControl32",
    "SysTreeView32",
    "ToolbarWindow32",
    "tooltips_class32",
];

unsafe fn register_class(name: &str) -> bool {
    let key = class::ClassName::Name(name.to_owned());
    if class::find(&key).is_none() {
        comctl32_v6::RegisterClassNameW(crate::strings::to_wide_z(name).as_ptr());
    }
    class::find(&key).is_some()
}

pub unsafe extern "win64" fn RegisterClassNameW(class_name: LPCWSTR) -> BOOLEAN {
    if (class_name as usize) <= u16::MAX as usize {
        return 0;
    }
    let requested = crate::strings::from_wide(class_name);
    CLASSES
        .iter()
        .find(|name| name.eq_ignore_ascii_case(&requested))
        .is_some_and(|name| register_class(name)) as BOOLEAN
}

pub unsafe extern "win64" fn InitCommonControls() {
    // Built-ins have no native DllMain. Register lazily at initialization.
    for name in CLASSES {
        register_class(name);
    }
}

pub unsafe extern "win64" fn InitCommonControlsEx(config: *const u8) -> BOOL {
    if config.is_null() || config.cast::<u32>().read_unaligned() != 8 {
        return FALSE;
    }
    // Wine accepts any ICC mask with a correctly sized INITCOMMONCONTROLSEX.
    InitCommonControls();
    TRUE
}

pub unsafe extern "win64" fn MenuHelp(
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    _menu: usize,
    module: HINSTANCE,
    status: HWND,
    ids: *const u32,
) {
    const WM_MENUSELECT: u32 = 0x011f;
    const MF_POPUP: u16 = 0x10;
    const SB_SIMPLE: u32 = wm::USER + 9;
    const SB_SETTEXTW: u32 = wm::USER + 11;
    const SBT_NOBORDERS: usize = 0x100;

    if msg != WM_MENUSELECT || window::IsWindow(status) == FALSE {
        return;
    }
    let flags = (wp >> 16) as u16;
    if flags == u16::MAX && lp == 0 {
        SendMessageW(status, SB_SIMPLE, 0, 0);
        return;
    }
    let id = if flags & MF_POPUP != 0 {
        if ids.is_null() {
            return;
        }
        ids.add(1).read_unaligned()
    } else {
        wp as u16 as u32
    };
    if id != 0 {
        let mut help = [0u16; 256];
        if misc::LoadStringW(module, id, help.as_mut_ptr(), help.len() as i32) == 0 {
            help[0] = 0;
        }
        SendMessageW(
            status,
            SB_SETTEXTW,
            255 | SBT_NOBORDERS,
            help.as_ptr() as LPARAM,
        );
        SendMessageW(status, SB_SIMPLE, 1, 0);
    }
}

pub unsafe extern "win64" fn ShowHideMenuCtl(hwnd: HWND, command: usize, info: *const i32) -> BOOL {
    const MF_CHECKED: u32 = 8;
    if info.is_null() || command == 0 || command > u32::MAX as usize {
        return FALSE;
    }
    let menu = info.read_unaligned() as u32 as usize;
    let state_menu = info.add(1).read_unaligned() as u32 as usize;
    if menu == 0 || state_menu == 0 {
        return FALSE;
    }
    let command = command as u32;
    let state = misc::GetMenuState(state_menu, command, 0);
    if state == u32::MAX {
        return FALSE;
    }
    let mut pair = info.add(2);
    let control = loop {
        let id = pair.read_unaligned() as u32;
        if id == 0 {
            return FALSE;
        }
        if id == command {
            break dialog::GetDlgItem(hwnd, pair.add(1).read_unaligned());
        }
        pair = pair.add(2);
    };
    if control.is_null() {
        return FALSE;
    }
    let show = state & MF_CHECKED == 0;
    if misc::CheckMenuItem(menu, command, if show { MF_CHECKED } else { 0 }) == u32::MAX {
        return FALSE;
    }
    let flags = window::SWP_NOMOVE
        | window::SWP_NOSIZE
        | window::SWP_NOZORDER
        | window::SWP_NOACTIVATE
        | if show {
            window::SWP_SHOWWINDOW
        } else {
            window::SWP_HIDEWINDOW
        };
    window::SetWindowPos(control, null_mut(), 0, 0, 0, 0, flags)
}

pub unsafe extern "win64" fn GetEffectiveClientRect(hwnd: HWND, out: *mut RECT, info: *const i32) {
    if window::GetClientRect(hwnd, out) == FALSE || info.is_null() {
        return;
    }
    let mut pair = info.add(2);
    while pair.read_unaligned() != 0 {
        let child = dialog::GetDlgItem(hwnd, pair.add(1).read_unaligned());
        let mut rect = RECT::default();
        if !child.is_null()
            && window::GetWindowLongW(child, window::GWL_STYLE) as u32 & ws::VISIBLE != 0
            && window::GetWindowRect(child, &mut rect) != FALSE
        {
            window::MapWindowPoints(null_mut(), hwnd, std::ptr::addr_of_mut!(rect).cast(), 2);
            misc::SubtractRect(out, out, &rect);
        }
        pair = pair.add(2);
    }
}

pub unsafe extern "win64" fn SendNotify(
    to: HWND,
    from: HWND,
    code: u32,
    header: *mut NmHdr,
) -> LRESULT {
    const WM_NOTIFY: u32 = 0x004e;
    if to.is_null() {
        return 0;
    }
    let mut local = NmHdr::default();
    let (header, id) = if from as usize == usize::MAX {
        if header.is_null() {
            return 0;
        }
        // The caller supplied a complete message, including the notification code.
        (
            header,
            std::ptr::addr_of!((*header).id_from).read_unaligned() as u32,
        )
    } else {
        let id = if from.is_null() {
            0
        } else {
            dialog::GetDlgCtrlID(from) as u32
        };
        let header = if header.is_null() {
            std::ptr::addr_of_mut!(local)
        } else {
            header
        };
        // Write individual fields to preserve NMHDR padding and any trailing payload.
        std::ptr::addr_of_mut!((*header).hwnd_from).write_unaligned(from);
        std::ptr::addr_of_mut!((*header).id_from).write_unaligned(id as usize);
        std::ptr::addr_of_mut!((*header).code).write_unaligned(code);
        (header, id)
    };
    SendMessageW(to, WM_NOTIFY, id as WPARAM, header as LPARAM)
}

pub unsafe extern "win64" fn SendNotifyEx(
    to: HWND,
    from: HWND,
    code: u32,
    header: *mut NmHdr,
    _reserved: u32,
) -> LRESULT {
    let target = if to.is_null() && window::IsWindow(from) != FALSE {
        window::GetParent(from)
    } else {
        to
    };
    SendNotify(target, from, code, header)
}

unsafe extern "win64" fn path_word_break(
    text: LPCWSTR,
    mut current: i32,
    len: i32,
    op: i32,
) -> i32 {
    const WB_LEFT: i32 = 0;
    const WB_ISDELIMITER: i32 = 2;
    let delimiter = |pos: i32| {
        !text.is_null()
            && (0..len).contains(&pos)
            && matches!(
                text.add(pos as usize).read_unaligned(),
                0x2f | 0x5c | 0x2e | 0x20
            )
    };
    if op == WB_ISDELIMITER {
        return delimiter(current) as i32;
    }
    while (0..len).contains(&current) && !delimiter(current) {
        current += if op == WB_LEFT { -1 } else { 1 };
    }
    current
}

pub unsafe extern "win64" fn SetPathWordBreakProc(hwnd: HWND, set: BOOL) -> LRESULT {
    const EM_SETWORDBREAKPROC: u32 = 0x00d0;
    let proc = if set != FALSE {
        let ptr = path_word_break as *const () as usize;
        crate::register_native_va(ptr as u64, ptr);
        ptr
    } else {
        0
    };
    SendMessageW(hwnd, EM_SETWORDBREAKPROC, 0, proc as LPARAM)
}
