//! Owner-thread WNDPROC encoding conversion. Adapted from Wine 12.0-rc2
//! dlls/user32/winproc.c, copyright 1993, 1996 Alexandre Julliard and
//! 1995 Martin von Loewis. SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! The internal queue owns UTF-16 data. Convert only at the receiver,
//! keeping all temporary buffers alive across the callback and using the
//! same validated dispatch path as an unconverted procedure.

use super::*;

const MAX_UNITS: usize = 16 * 1024 * 1024;
const WM_SETTINGCHANGE: u32 = 0x001a;
const WM_DEVMODECHANGE: u32 = 0x001b;
const WM_ASKCBFORMATNAME: u32 = 0x030c;
const WM_IME_CHAR: u32 = 0x0286;
const WM_MDICREATE: u32 = 0x0220;

enum CreateName {
    Id(usize),
    Wide(Vec<u16>),
    Ansi(Vec<u8>),
}

impl CreateName {
    unsafe fn convert(address: usize, ansi: bool, resource: bool) -> Option<Self> {
        if address <= u16::MAX as usize {
            return Some(Self::Id(address));
        }
        if ansi {
            if resource && guest::valid(address, 1, false) && (address as *const u8).read() == 0xff
            {
                if !guest::valid(address, 3, false) {
                    set_error(e::NOACCESS);
                    return None;
                }
                let id = ((address + 1) as *const u16).read_unaligned();
                return Some(Self::Wide(vec![0xffff, id, 0]));
            }
            let mut units = read_window_text(address as *const u8, true)?;
            units.push(0);
            Some(Self::Wide(units))
        } else {
            if resource
                && guest::valid(address, 2, false)
                && (address as *const u16).read_unaligned() == 0xffff
            {
                if !guest::valid(address, 4, false) {
                    set_error(e::NOACCESS);
                    return None;
                }
                let [lo, hi] = ((address + 2) as *const u16).read_unaligned().to_le_bytes();
                return Some(Self::Ansi(vec![0xff, lo, hi, 0]));
            }
            let units = read_window_text(address as *const u8, false)?;
            let mut bytes = String::from_utf16_lossy(&units).into_bytes();
            bytes.push(0);
            Some(Self::Ansi(bytes))
        }
    }

    fn address(&mut self) -> usize {
        match self {
            Self::Id(id) => *id,
            Self::Wide(units) => units.as_mut_ptr() as usize,
            Self::Ansi(bytes) => bytes.as_mut_ptr() as usize,
        }
    }
}

unsafe fn create(
    hwnd: HWND,
    lp: LPARAM,
    ansi: bool,
    call: impl FnOnce(LPARAM) -> LRESULT,
) -> LRESULT {
    let cs = lp as *const CREATESTRUCT;
    if !guest_buffer(cs, 1, false) {
        return 0;
    }
    let mut copy = cs.read_unaligned();
    let Some(mut name) = CreateName::convert(copy.name, ansi, true) else {
        return 0;
    };
    let Some(mut class) = CreateName::convert(copy.class, ansi, false) else {
        return 0;
    };
    copy.name = name.address();
    copy.class = class.address();
    let mut mdi;
    if copy.create_params != 0
        && get(hwnd as usize).is_some_and(|w| w.data().exstyle & EX_MDICHILD != 0)
    {
        let source = copy.create_params as *const controls::MdiCreate;
        if !guest_buffer(source, 1, false) {
            return 0;
        }
        mdi = source.read_unaligned();
        mdi.class = copy.class;
        mdi.title = copy.name;
        copy.create_params = std::ptr::addr_of_mut!(mdi) as usize;
    }
    call(std::ptr::addr_of_mut!(copy) as LPARAM)
}

unsafe fn mdi_create(lp: LPARAM, ansi: bool, call: impl FnOnce(LPARAM) -> LRESULT) -> LRESULT {
    let source = lp as *const controls::MdiCreate;
    if !guest_buffer(source, 1, false) {
        return 0;
    }
    let mut copy = source.read_unaligned();
    let Some(mut class) = CreateName::convert(copy.class, ansi, false) else {
        return 0;
    };
    let Some(mut title) = CreateName::convert(copy.title, ansi, false) else {
        return 0;
    };
    copy.class = class.address();
    copy.title = title.address();
    call(std::ptr::addr_of_mut!(copy) as LPARAM)
}

// An owner-draw list or combo can carry an opaque ULONG_PTR instead of
// text. Preserve every bit of that value even if it resembles a pointer.
fn list_text(hwnd: HWND, msg: u32) -> bool {
    let has_strings = match msg {
        // CB_ADDSTRING, INSERTSTRING, FINDSTRING, SELECTSTRING, FINDSTRINGEXACT
        0x143 | 0x14a | 0x14c | 0x14d | 0x158 => 0x200,
        // LB_ADDSTRING, INSERTSTRING, SELECTSTRING, FINDSTRING, FINDSTRINGEXACT
        0x180 | 0x181 | 0x18c | 0x18f | 0x1a2 => 0x40,
        _ => return false,
    };
    let style = get(hwnd as usize).map_or(0, |w| w.data().style);
    style & 0x30 == 0 || style & has_strings != 0
}

// EM_GETLINE passes the destination capacity as an unaligned WORD at
// offset zero. The control can fill the complete buffer without a NUL.
unsafe fn edit_line(lp: LPARAM, ansi: bool, call: impl FnOnce(LPARAM) -> LRESULT) -> LRESULT {
    let ptr = lp as *mut u16;
    if !guest_buffer(ptr, 1, false) {
        return 0;
    }
    let cap = ptr.read_unaligned() as usize;
    if cap == 0 || !guest_buffer(ptr.cast::<u8>(), cap * if ansi { 1 } else { 2 }, true) {
        return 0;
    }
    if ansi {
        let mut buf = vec![0u16; cap];
        buf[0] = cap as u16;
        let n = call(buf.as_mut_ptr() as LPARAM);
        if n <= 0 {
            return n;
        }
        let line = String::from_utf16_lossy(&buf[..cap.min(n as usize)]);
        let mut bytes = cap.min(line.len());
        while !line.is_char_boundary(bytes) {
            bytes -= 1;
        }
        let out = ptr.cast::<u8>();
        if !guest_buffer(out, cap, true) {
            return 0;
        }
        std::ptr::copy_nonoverlapping(line.as_ptr(), out, bytes);
        if bytes < cap {
            out.add(bytes).write(0);
        }
        return bytes as LRESULT;
    }
    // The host ACP is UTF-8. One UTF-16 code unit needs at most three
    // bytes, subject to EM_GETLINE's WORD capacity.
    let capacity = (cap * 3).min(u16::MAX as usize);
    let mut buf = vec![0u8; capacity];
    buf.as_mut_ptr()
        .cast::<u16>()
        .write_unaligned(capacity as u16);
    let n = call(buf.as_mut_ptr() as LPARAM);
    if n <= 0 {
        return n;
    }
    if !guest_buffer(ptr, cap, true) {
        return 0;
    }
    let line = String::from_utf8_lossy(&buf[..capacity.min(n as usize)]);
    let mut units = 0;
    for c in line.chars() {
        if units + c.len_utf16() > cap {
            break;
        }
        for &u in c.encode_utf16(&mut [0; 2]).iter() {
            ptr.add(units).write_unaligned(u);
            units += 1;
        }
    }
    if units < cap {
        ptr.add(units).write_unaligned(0);
    }
    units as LRESULT
}

unsafe fn text_length(
    wp: WPARAM,
    lp: LPARAM,
    source_ansi: bool,
    mut call: impl FnMut(u32, WPARAM, LPARAM) -> LRESULT,
) -> LRESULT {
    let len = call(wm::GETTEXTLENGTH, wp, lp);
    if len <= 0 || len as usize >= MAX_UNITS {
        return len;
    }
    // The procedure reports units of its own encoding. Ask the same
    // procedure for the text, avoiding recursion through subclasses.
    let cap = len as usize + 1;
    if source_ansi {
        let mut wide = vec![0u16; cap];
        let count = call(wm::GETTEXT, cap, wide.as_mut_ptr() as LPARAM);
        if count <= 0 {
            return count;
        }
        let n = (count as usize).min(cap - 1);
        String::from_utf16_lossy(&wide[..n]).len() as LRESULT
    } else {
        let mut bytes = vec![0u8; cap];
        let count = call(wm::GETTEXT, cap, bytes.as_mut_ptr() as LPARAM);
        if count <= 0 {
            return count;
        }
        let n = (count as usize).min(cap - 1);
        String::from_utf8_lossy(&bytes[..n]).encode_utf16().count() as LRESULT
    }
}

unsafe fn ansi_to_wide(
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    mut call: impl FnMut(u32, WPARAM, LPARAM) -> LRESULT,
) -> LRESULT {
    match msg {
        wm::SETTEXT
        | wm::EM_REPLACESEL
        | WM_SETTINGCHANGE
        | WM_DEVMODECHANGE
        | 0x145
        | 0x18d
        | 0x196
            if lp != 0 =>
        {
            let Some(mut text) = read_window_text(lp as *const u8, true) else {
                return 0;
            };
            text.push(0);
            call(msg, wp, text.as_mut_ptr() as LPARAM)
        }
        wm::GETTEXT | WM_ASKCBFORMATNAME if wp != 0 && lp != 0 => {
            if wp > MAX_UNITS || !guest::valid(lp as usize, wp, true) {
                set_error(e::NOACCESS);
                return 0;
            }
            let mut wide = vec![0u16; wp];
            let result = call(msg, wp, wide.as_mut_ptr() as LPARAM);
            if result < 0 {
                return result;
            }
            let limit = if msg == wm::GETTEXT {
                wp.min(result as usize)
            } else {
                wp
            };
            let n = wide[..limit].iter().position(|&v| v == 0).unwrap_or(limit);
            let text = String::from_utf16_lossy(&wide[..n]);
            let mut bytes = text.len().min(wp - 1);
            while !text.is_char_boundary(bytes) {
                bytes -= 1;
            }
            if !guest::valid(lp as usize, bytes + 1, true) {
                set_error(e::NOACCESS);
                return 0;
            }
            std::ptr::copy_nonoverlapping(text.as_ptr(), lp as *mut u8, bytes);
            (lp as *mut u8).add(bytes).write(0);
            if msg == wm::GETTEXT {
                bytes as LRESULT
            } else {
                result
            }
        }
        _ => call(msg, wp, lp),
    }
}

fn packed_character(msg: u32, wp: WPARAM, ansi: bool) -> WPARAM {
    if ansi {
        let mut bytes = (wp as u16).to_le_bytes();
        let len = if bytes[1] == 0 { 1 } else { 2 };
        if msg == WM_IME_CHAR && len == 2 {
            bytes.swap(0, 1);
        }
        let decoded = String::from_utf8_lossy(&bytes[..len]);
        let low = decoded.encode_utf16().next().unwrap_or(0);
        return (wp & !0xffff) | low as WPARAM;
    }
    let mut bytes = [0; 4];
    let scalar = char::from_u32(wp as u16 as u32).unwrap_or(char::REPLACEMENT_CHARACTER);
    let encoded = scalar.encode_utf8(&mut bytes).as_bytes();
    let low = match encoded {
        [byte] => *byte as WPARAM,
        [a, b] if msg == WM_IME_CHAR => u16::from_be_bytes([*a, *b]) as WPARAM,
        [a, b] => u16::from_le_bytes([*a, *b]) as WPARAM,
        _ => b'?' as WPARAM,
    };
    (wp & !0xffff) | low
}

pub(in crate::user32) unsafe fn dispatch_converted_proc(
    p: usize,
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    source_ansi: bool,
    target_ansi: bool,
) -> LRESULT {
    let call = |m, w, l| crate::user32::dispatch_wndproc(p, hwnd, m, w, l);
    if source_ansi == target_ansi {
        return call(msg, wp, lp);
    }
    match msg {
        wm::NCCREATE | wm::CREATE if lp != 0 => {
            create(hwnd, lp, source_ansi, |arg| call(msg, wp, arg))
        }
        WM_MDICREATE if lp != 0 => mdi_create(lp, source_ansi, |arg| call(msg, wp, arg)),
        wm::EM_GETLINE if lp != 0 => edit_line(lp, source_ansi, |arg| call(msg, wp, arg)),
        wm::GETDLGCODE if lp != 0 => {
            let nested = lp as *const MSG;
            if !guest_buffer(nested, 1, false) {
                return 0;
            }
            let mut copy = nested.read_unaligned();
            if matches!(
                copy.message,
                wm::CHAR | wm::DEADCHAR | wm::SYSCHAR | 0x107 | WM_IME_CHAR
            ) {
                copy.wparam = packed_character(copy.message, copy.wparam, source_ansi);
            }
            call(msg, wp, std::ptr::addr_of_mut!(copy) as LPARAM)
        }
        _ if lp != 0 && list_text(hwnd, msg) => {
            let Some(text) = read_window_text(lp as *const u8, source_ansi) else {
                return -1;
            };
            if source_ansi {
                let mut wide = text;
                wide.push(0);
                call(msg, wp, wide.as_mut_ptr() as LPARAM)
            } else {
                let mut bytes = String::from_utf16_lossy(&text).into_bytes();
                bytes.push(0);
                call(msg, wp, bytes.as_mut_ptr() as LPARAM)
            }
        }
        wm::GETTEXTLENGTH => text_length(wp, lp, source_ansi, call),
        wm::CHAR if !source_ansi => {
            let mut buf = [0; 4];
            let scalar = char::from_u32(wp as u16 as u32).unwrap_or(char::REPLACEMENT_CHARACTER);
            let mut result = 0;
            for &byte in scalar.encode_utf8(&mut buf).as_bytes() {
                result = call(msg, byte as WPARAM, lp);
            }
            result
        }
        wm::CHAR
        | wm::CHARTOITEM
        | wm::DEADCHAR
        | wm::SYSCHAR
        | wm::EM_SETPASSWORDCHAR
        | 0x0107
        | 0x0120
        | WM_IME_CHAR => call(msg, packed_character(msg, wp, source_ansi), lp),
        _ if source_ansi => ansi_to_wide(msg, wp, lp, call),
        _ => dialog::dispatch_wide_to_ansi(hwnd, msg, wp, lp, call),
    }
}

pub(super) fn proc_is_ansi(w: &Window, d: &WinData) -> bool {
    match d.wndproc {
        WNDPROC_HANDLE_DEF_WINDOW_A | WNDPROC_HANDLE_DEF_DLG_A => true,
        WNDPROC_HANDLE_DEF_WINDOW_W | WNDPROC_HANDLE_DEF_DLG_W => false,
        _ => d.proc_ansi.unwrap_or(!w.class.unicode),
    }
}

/// Preserve the actual validated target and its encoding separately from
/// the opaque token returned by the opposite Get/SetWindowLongPtr variant.
pub(super) fn long_pointer(
    hwnd: HWND,
    index: i32,
    replacement: Option<isize>,
    ansi: bool,
) -> isize {
    let hwnd = hwnd as usize;
    if index == dialog::DWLP_DLGPROC {
        if let Some(result) = dialog::proc_slot(hwnd, replacement, ansi) {
            return result;
        }
    }
    if index != GWLP_WNDPROC {
        return match replacement {
            None => get_long(hwnd, index, 8),
            Some(value) => set_long(hwnd, index, value, 8),
        };
    }
    let Some(w) = require(hwnd) else { return 0 };
    let mut d = w.data();
    let previous_ansi = proc_is_ansi(&w, &d);
    let old = d.wndproc;
    // The built-in dialog handles already have their own A/W entry
    // points and a dedicated CallWindowProcW conversion path.
    let direct = matches!(old, WNDPROC_HANDLE_DEF_DLG_A | WNDPROC_HANDLE_DEF_DLG_W);
    let result = if old == 0 || previous_ansi == ansi || direct {
        old
    } else {
        let alias = dialog::proc_alias(hwnd, old, previous_ansi, false);
        if alias == 0 {
            return 0;
        }
        alias
    };
    if let Some(value) = replacement {
        let value = value as usize;
        let (proc, target_ansi) = if dialog::is_proc_alias(value) {
            let Some((target, encoding, false)) = dialog::unwrap_proc_alias(hwnd, value) else {
                set_error(e::INVALID_PARAMETER);
                return 0;
            };
            (target, encoding)
        } else {
            (value, ansi)
        };
        d.wndproc = proc;
        d.proc_ansi = Some(target_ansi);
        set_error(0);
    }
    result as isize
}
