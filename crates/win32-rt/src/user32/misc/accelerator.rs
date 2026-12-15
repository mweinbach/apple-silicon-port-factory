//! Accelerator tables and command dispatch. Adapted from Wine 12.0-rc2
//! dlls/user32/resource.c, dlls/user32/menu.c and dlls/win32u/menu.c.
//! Copyright 1993 Robert J. Amstadt, 1995, 2009 Alexandre Julliard,
//! 1993 Martin Ayotte, 1994 Alexandre Julliard, 1997 Morten Welinder,
//! 2005 Maxime Bellengé, 2006 Phil Krylov. LGPL-2.1-or-later.

use crate::types::*;
use crate::user32::{e, input, message::send_message, set_error, window, wm, MSG};
use crate::user32::meter::UserMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock};

const FVIRTKEY: u8 = 1;
const FSHIFT: u8 = 4;
const FCONTROL: u8 = 8;
const FALT: u8 = 16;
const WM_INITMENU: u32 = 0x116;
const WM_INITMENUPOPUP: u32 = 0x117;

#[derive(Clone, Copy)]
struct Entry {
    flags: u8,
    key: u16,
    command: u16,
}

fn registry() -> &'static Mutex<UserMap<usize, Vec<Entry>>> {
    static TABLES: OnceLock<Mutex<UserMap<usize, Vec<Entry>>>> = OnceLock::new();
    TABLES.get_or_init(Default::default)
}

fn tables() -> MutexGuard<'static, UserMap<usize, Vec<Entry>>> {
    registry().lock().unwrap_or_else(|e| e.into_inner())
}

pub(crate) fn is_valid_accel(h: usize) -> bool {
    h != 0 && tables().contains_key(&h)
}

// Every table is process-owned with hTaskWow == 0. Refuse the whole
// operation if other USER families are present. Destruction of the old
// map retires its metered handles; the NEXT sequence is never reset.
pub(crate) fn retire_accelerators_only() -> Option<bool> {
    let mut tables = registry().try_lock().ok()?;
    if crate::user32::meter::live_user_handles() as usize != tables.len() {
        return Some(false);
    }
    *tables = UserMap::default();
    Some(true)
}

// The runtime uses UTF-8 as its ACP. Non-virtual ANSI ACCELs carry only a
// single byte, so a partial multibyte sequence decodes to U+FFFD.
fn ansi_char(key: u16) -> u16 {
    let ch = key as u8;
    if ch.is_ascii() {
        ch as u16
    } else {
        0xfffd
    }
}

unsafe fn create(src: *const u8, count: i32, ansi: bool, stride: usize) -> usize {
    static NEXT: AtomicUsize = AtomicUsize::new(0x5100_0010);
    if src.is_null() || count < 1 {
        set_error(e::INVALID_PARAMETER);
        return 0;
    }
    let mut entries = Vec::new();
    if entries.try_reserve_exact(count as usize).is_err() {
        set_error(err::ERROR_NOT_ENOUGH_MEMORY);
        return 0;
    }
    for i in 0..count as usize {
        let p = src.add(i * stride);
        let flags = p.read() & 0x7f; // The last resource entry may carry the end marker.
        let key = p.add(2).cast::<u16>().read_unaligned();
        entries.push(Entry {
            flags,
            key: if ansi && flags & FVIRTKEY == 0 {
                ansi_char(key)
            } else {
                key
            },
            command: p.add(4).cast::<u16>().read_unaligned(),
        });
    }
    let h = NEXT.fetch_add(4, Ordering::Relaxed);
    tables().insert(h, entries);
    h
}

pub unsafe extern "win64" fn CreateAcceleratorTableW(src: *const u8, count: i32) -> usize {
    create(src, count, false, 6)
}
pub unsafe extern "win64" fn CreateAcceleratorTableA(src: *const u8, count: i32) -> usize {
    create(src, count, true, 6)
}

unsafe fn load(instance: HINSTANCE, name: *const u8, wide: bool) -> usize {
    let Some((ptr, size)) = super::ui_resource(instance, name, wide, 9) else {
        return 0;
    };
    // PE_ACCEL is padded to eight bytes. In-memory ACCEL uses a six-byte stride.
    create(ptr, (size / 8) as i32, false, 8)
}

pub unsafe extern "win64" fn LoadAcceleratorsW(instance: HINSTANCE, name: LPCWSTR) -> usize {
    load(instance, name.cast(), true)
}
pub unsafe extern "win64" fn LoadAcceleratorsA(instance: HINSTANCE, name: LPCSTR) -> usize {
    load(instance, name, false)
}

unsafe fn copy(h: usize, dst: *mut u8, count: i32, ansi: bool) -> i32 {
    let tables = tables();
    let Some(entries) = tables.get(&h) else {
        return 0;
    };
    if dst.is_null() {
        return entries.len() as i32;
    }
    let n = (count.max(0) as usize).min(entries.len());
    for (i, entry) in entries[..n].iter().enumerate() {
        let p = dst.add(i * 6);
        let mut key = entry.key;
        if ansi && entry.flags & FVIRTKEY == 0 && key >= 128 {
            key = b'?' as u16;
        }
        p.write(entry.flags);
        p.add(2).cast::<u16>().write_unaligned(key);
        p.add(4).cast::<u16>().write_unaligned(entry.command);
    }
    n as i32
}

pub unsafe extern "win64" fn CopyAcceleratorTableW(h: usize, dst: *mut u8, count: i32) -> i32 {
    copy(h, dst, count, false)
}
pub unsafe extern "win64" fn CopyAcceleratorTableA(h: usize, dst: *mut u8, count: i32) -> i32 {
    copy(h, dst, count, true)
}
pub unsafe extern "win64" fn DestroyAcceleratorTable(h: usize) -> BOOL {
    tables().remove(&h).is_some() as BOOL
}

fn is_match(entry: &Entry, message: u32, wp: usize, lp: isize, modifiers: u8) -> bool {
    if wp != entry.key as usize {
        return false;
    }
    let flags = entry.flags;
    if matches!(message, wm::CHAR | wm::SYSCHAR) {
        flags & FVIRTKEY == 0 && flags & FALT == modifiers & FALT
    } else if flags & FVIRTKEY != 0 {
        flags & (FSHIFT | FCONTROL | FALT) == modifiers
    } else {
        flags & FALT != 0 && lp & 0x2100_0000 == 0x2000_0000
    }
}

unsafe fn dispatch(hwnd: HWND, cmd: u16) {
    let h = hwnd as usize;
    for (menu, system) in [
        (super::GetSystemMenu(hwnd, FALSE), true),
        (super::GetMenu(hwnd), false),
    ] {
        if menu == 0 {
            continue;
        }
        let Some((owner, pos)) = super::menu::accelerator_target(menu, cmd as u32) else {
            continue;
        };
        if !input::GetCapture().is_null() || window::IsWindowEnabled(hwnd) == FALSE {
            return;
        }
        // The application can change or destroy menus from either callback.
        send_message(h, WM_INITMENU, menu, 0);
        if owner != menu || system {
            let lp = (pos & 0xffff) as isize | ((system as isize) << 16);
            send_message(h, WM_INITMENUPOPUP, owner, lp);
        }
        let state = super::GetMenuState(menu, cmd as u32, 0);
        if state != u32::MAX {
            if state & 3 != 0 {
                return;
            }
            if system {
                send_message(h, wm::SYSCOMMAND, cmd as usize, 0x10000);
                return;
            }
            if window::IsIconic(hwnd) != FALSE {
                return;
            }
        }
        break;
    }
    send_message(h, wm::COMMAND, 0x10000 | cmd as usize, 0);
}

unsafe fn translate(hwnd: HWND, h: usize, msg: *const MSG, ansi: bool) -> i32 {
    if hwnd.is_null() || msg.is_null() {
        return 0;
    }
    let message = std::ptr::addr_of!((*msg).message).read_unaligned();
    if !matches!(
        message,
        wm::KEYDOWN | wm::SYSKEYDOWN | wm::CHAR | wm::SYSCHAR
    ) {
        return 0;
    }
    let mut wp = std::ptr::addr_of!((*msg).wparam).read_unaligned();
    let lp = std::ptr::addr_of!((*msg).lparam).read_unaligned();
    if ansi && matches!(message, wm::CHAR | wm::SYSCHAR) {
        wp = (wp & 0xffff_0000) | ansi_char(wp as u16) as usize;
    }
    let mut modifiers = 0;
    for (key, flag) in [(0x10, FSHIFT), (0x11, FCONTROL), (0x12, FALT)] {
        if input::GetKeyState(key) < 0 {
            modifiers |= flag;
        }
    }
    let selected = {
        let tables = tables();
        let Some(entries) = tables.get(&h) else {
            return 0;
        };
        entries
            .iter()
            .find(|entry| is_match(entry, message, wp, lp, modifiers))
            .map(|entry| entry.command)
    };
    let Some(cmd) = selected else {
        return 0;
    };
    dispatch(hwnd, cmd);
    1
}

pub unsafe extern "win64" fn TranslateAcceleratorW(hwnd: HWND, h: usize, msg: *const MSG) -> i32 {
    translate(hwnd, h, msg, false)
}
pub unsafe extern "win64" fn TranslateAcceleratorA(hwnd: HWND, h: usize, msg: *const MSG) -> i32 {
    translate(hwnd, h, msg, true)
}
pub unsafe extern "win64" fn TranslateAccelerator(hwnd: HWND, h: usize, msg: *const MSG) -> i32 {
    TranslateAcceleratorA(hwnd, h, msg)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accelerator_resource_stride_limit_and_padding() {
        unsafe {
            let pe = [
                0xcc, 1, 0, 0x41, 0, 42, 0, 0xde, 0xad, 0x80, 0, 0x62, 0, 73, 0, 0xbe, 0xef,
            ];
            let h = create(pe.as_ptr().add(1), 2, false, 8);
            assert_ne!(h, 0);
            assert_eq!(CopyAcceleratorTableW(h, std::ptr::null_mut(), 0), 2);
            let mut scratch = [0xa5u8; 14];
            let dst = scratch.as_mut_ptr().add(1);
            assert_eq!(CopyAcceleratorTableW(h, dst, 1), 1);
            assert_eq!(&scratch[..8], &[0xa5, 1, 0xa5, 0x41, 0, 42, 0, 0xa5]);
            assert_eq!(CopyAcceleratorTableA(h, dst, 8), 2);
            assert_eq!(&scratch[7..], &[0, 0xa5, 0x62, 0, 73, 0, 0xa5]);
            assert_eq!(DestroyAcceleratorTable(h), TRUE);
            assert_eq!(CopyAcceleratorTableW(h, dst, 2), 0);
            assert_eq!(DestroyAcceleratorTable(h), FALSE);
            assert_eq!(CreateAcceleratorTableW(std::ptr::null(), 1), 0);
            assert_eq!(CreateAcceleratorTableW(dst, 0), 0);
        }
    }

    #[test]
    fn virtual_window_accelerators_consume_disabled_items_and_dispatch_commands() {
        static COMMAND: AtomicUsize = AtomicUsize::new(0);
        unsafe extern "win64" fn proc(_: HWND, message: u32, wp: usize, _: isize) -> isize {
            if message == wm::COMMAND {
                COMMAND.store(wp, Ordering::Relaxed);
            }
            0
        }
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let mut saved = [0u8; 256];
            input::GetKeyboardState(saved.as_mut_ptr());
            let mut state = [0u8; 256];
            input::SetKeyboardState(state.as_ptr());
            let proc = crate::user32::register_typed_host_wndproc(proc);
            let win = window::create_virtual_dialog_hwnd("AccelTestWindow", "", 0, proc) as HWND;
            let menu = super::super::CreateMenu();
            assert_eq!(super::super::SetMenu(win, menu), TRUE);
            assert_eq!(
                super::super::AppendMenuA(menu, 2, 42, b"Open\0".as_ptr()),
                TRUE
            );
            let entries = [FVIRTKEY | FCONTROL, 0, 65, 0, 42, 0, 0, 0, 98, 0, 43, 0];
            let h = CreateAcceleratorTableA(entries.as_ptr(), 2);
            let mut raw = [0u8; 49];
            let msg = raw.as_mut_ptr().add(1).cast::<MSG>();
            msg.write_unaligned(MSG {
                message: wm::KEYDOWN,
                wparam: 65,
                ..MSG::default()
            });
            COMMAND.store(0, Ordering::Relaxed);
            assert_eq!(TranslateAcceleratorW(win, h, msg), 0);
            state[0x11] = 0x80;
            input::SetKeyboardState(state.as_ptr());
            assert_eq!(TranslateAcceleratorW(win, h, msg), 1);
            assert_eq!(COMMAND.load(Ordering::Relaxed), 0);
            super::super::EnableMenuItem(menu, 42, 0);
            assert_eq!(TranslateAcceleratorA(win, h, msg), 1);
            assert_eq!(COMMAND.load(Ordering::Relaxed), 0x1002a);
            msg.write_unaligned(MSG {
                message: wm::CHAR,
                wparam: 98,
                ..MSG::default()
            });
            assert_eq!(TranslateAccelerator(win, h, msg), 1);
            assert_eq!(COMMAND.load(Ordering::Relaxed), 0x1002b);
            msg.write_unaligned(MSG {
                message: wm::KEYUP,
                wparam: 65,
                ..MSG::default()
            });
            assert_eq!(TranslateAcceleratorW(win, h, msg), 0);
            input::SetKeyboardState(saved.as_ptr());
            assert_eq!(DestroyAcceleratorTable(h), TRUE);
            assert_eq!(window::DestroyWindow(win), TRUE);
            assert_eq!(super::super::IsMenu(menu), FALSE);
        }
    }
}
