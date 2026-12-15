//! ANSI conversion, timeout dispatch and desktop broadcasts. Adapted from
//! Wine 12.0-rc2 dlls/user32/message.c and dlls/win32u/message.c,
//! Copyright 2001 Alexandre Julliard and 2008 Maarten Lankhorst. The
//! text-length conversion follows Wine dlls/user32/winproc.c, Copyright
//! 1995 Martin von Loewis and 1996 Alexandre Julliard.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;
use crate::user32::{controls, guest};
use std::ptr::null_mut;

pub(super) const ERROR_MESSAGE_SYNC_ONLY: u32 = 1159;
const WM_ASKCBFORMATNAME: u32 = 0x030c;
const WM_DEVICECHANGE: u32 = 0x0219;
const WM_SETTINGCHANGE: u32 = 0x001a;
const WM_DEVMODECHANGE: u32 = 0x001b;
const MAX_CONVERSION_UNITS: usize = 16 * 1024 * 1024;

/// Messages below WM_USER with system-defined pointer arguments cannot
/// outlive the caller, including when a current-thread notify is requested.
pub(super) fn pointer_message(msg: u32, wp: WPARAM) -> bool {
    match msg {
        WM_DEVICECHANGE => wp & 0x8000 != 0,
        wm::CREATE | wm::SETTEXT | wm::GETTEXT | WM_SETTINGCHANGE | WM_DEVMODECHANGE
        | wm::GETMINMAXINFO | 0x002b..=0x002d | wm::COMPAREITEM
        | wm::WINDOWPOSCHANGING | wm::WINDOWPOSCHANGED | 0x004a | 0x0053
        | 0x007c..=0x007d | wm::NCCREATE | wm::NCCALCSIZE | wm::GETDLGCODE
        // Edit and scroll bar messages
        | wm::EM_GETSEL | 0x00b2..=0x00b4 | wm::EM_REPLACESEL | wm::EM_GETLINE | 0x00cb
        | 0x00e3 | 0x00e9..=0x00eb
        // Combo and list box messages
        | 0x0140 | 0x0143 | 0x0145 | 0x0148 | 0x014a | 0x014c..=0x014d
        | 0x0152 | 0x0158 | 0x0164 | 0x0180..=0x0181 | 0x0189 | 0x018c..=0x018d
        | 0x018f | 0x0191..=0x0192 | 0x0196 | 0x0198 | 0x01a2
        // WM_NEXTMENU, sizing, moving, MDI, legacy drag and clipboard messages
        | 0x0213..=0x0214 | 0x0216 | 0x0220 | 0x0229..=0x022b | 0x022d..=0x022f
        | WM_ASKCBFORMATNAME | 0x033f /* WM_GETTITLEBARINFOEX */ => true,
        _ => false,
    }
}

pub(super) fn broadcast_handle(hwnd: usize) -> bool {
    matches!(hwnd, 0xffff | usize::MAX)
}

/// HWND_BROADCAST excludes private class/application messages. The BSM
/// functions use their own recipient selection and message policy.
pub(super) fn broadcast_windows(msg: u32) -> Vec<usize> {
    if (wm::USER..0xc000).contains(&msg) {
        return Vec::new();
    }
    window::top_level_windows()
        .into_iter()
        .filter(|&h| {
            window::get(h).is_some_and(|w| {
                let d = w.data();
                !d.message_only && d.style & (ws::CHILD | ws::POPUP) != ws::CHILD
            })
        })
        .collect()
}

// The runtime's ANSI strings are UTF-8. Preserve high-word item/menu
// metadata, and account for the reversed byte pair in WM_IME_CHAR.
pub(super) fn ansi_wparam(msg: u32, wp: WPARAM) -> WPARAM {
    if !matches!(
        msg,
        wm::CHAR
            | wm::CHARTOITEM
            | wm::EM_SETPASSWORDCHAR
            | wm::DEADCHAR
            | wm::SYSCHAR
            | 0x0107
            | 0x0120
            | 0x0286
    ) {
        return wp;
    }
    let mut pair = (wp as u16).to_le_bytes();
    let n = if pair[1] == 0 { 1 } else { 2 };
    if msg == 0x0286 && n == 2 {
        pair.swap(0, 1);
    }
    let decoded = String::from_utf8_lossy(&pair[..n]);
    let mut chars = decoded.encode_utf16();
    let first = chars.next().unwrap_or(0) as usize;
    let high = if msg == wm::CHAR && n == 2 {
        (chars.next().unwrap_or(0) as usize) << 16
    } else {
        wp & !0xffff
    };
    high | first
}

fn zeros(count: usize) -> Option<Vec<u16>> {
    let mut buf = Vec::new();
    if count > MAX_CONVERSION_UNITS || buf.try_reserve_exact(count).is_err() {
        set_error(8); // ERROR_NOT_ENOUGH_MEMORY
        return None;
    }
    buf.resize(count, 0);
    Some(buf)
}

fn prefix_bytes(text: &str, cap: usize) -> usize {
    let mut n = text.len().min(cap);
    while !text.is_char_boundary(n) {
        n -= 1;
    }
    n
}

/// Always move the UTF-16 conversion into the recipient's queue for a
/// cross-thread send. An early reply may not have any text to copy back.
pub(super) unsafe fn send_ansi(
    hwnd: usize,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    flags: u32,
    timeout: u32,
) -> Option<LRESULT> {
    if msg == touch::WM_TOUCH {
        return send_timeout_impl(hwnd, msg, wp, lp, flags, timeout, None);
    }
    if broadcast_handle(hwnd) {
        for h in broadcast_windows(msg) {
            send_ansi(h, msg, wp, lp, flags, timeout);
        }
        return Some(1);
    }
    if let Some(result) = controls::send_list_message_a(hwnd as HWND, msg, wp, lp) {
        return Some(result);
    }
    if let Some(input) = controls::control_message_input_a(hwnd as HWND, msg, lp) {
        let mut input = input.ok()?;
        return send_timeout_impl(hwnd, msg, wp, 0, flags, timeout, Some(&mut input));
    }
    match msg {
        wm::SETTEXT | wm::EM_REPLACESEL | WM_SETTINGCHANGE | WM_DEVMODECHANGE if lp != 0 => {
            let Some(text) = guest::text(lp as *const u8, true, MAX_CONVERSION_UNITS) else {
                set_error(e::NOACCESS);
                return None;
            };
            let mut input = crate::strings::to_wide_z(&text);
            send_timeout_impl(hwnd, msg, wp, 0, flags, timeout, Some(&mut input))
        }
        wm::GETTEXTLENGTH => {
            let start = now_ms();
            let n = send_timeout_impl(hwnd, msg, wp, lp, flags, timeout, None)?;
            if n <= 0 || n as usize >= MAX_CONVERSION_UNITS {
                return Some(n);
            }
            let mut buf = zeros(n as usize + 1)?;
            let remaining = if timeout == INFINITE {
                INFINITE
            } else {
                (timeout as u64).saturating_sub(now_ms().saturating_sub(start)) as u32
            };
            let got = send_timeout_impl(
                hwnd,
                wm::GETTEXT,
                buf.len(),
                0,
                flags,
                remaining,
                Some(&mut buf),
            )?;
            if buf.is_empty() {
                return Some(n);
            }
            Some(
                String::from_utf16_lossy(&buf[..(got.max(0) as usize).min(buf.len())]).len()
                    as LRESULT,
            )
        }
        wm::GETTEXT | WM_ASKCBFORMATNAME | wm::EM_GETLINE if lp != 0 => {
            let line = msg == wm::EM_GETLINE;
            let cap = if line {
                if !guest::valid(lp as usize, 2, false) {
                    set_error(e::NOACCESS);
                    return None;
                }
                (lp as *const u16).read_unaligned() as usize
            } else {
                wp
            };
            if cap == 0 {
                return Some(0);
            }
            if !guest::valid(lp as usize, cap, true) {
                set_error(e::NOACCESS);
                return None;
            }
            let mut buf = zeros(cap)?;
            if line {
                buf[0] = cap as u16;
            }
            let result = send_timeout_impl(hwnd, msg, wp, 0, flags, timeout, Some(&mut buf))?;
            if buf.is_empty() || result < 0 {
                return Some(result);
            }
            let n = if msg == WM_ASKCBFORMATNAME {
                buf.iter().position(|&c| c == 0).unwrap_or(buf.len())
            } else {
                (result as usize).min(buf.len())
            };
            let text = String::from_utf16_lossy(&buf[..n]);
            let bytes = prefix_bytes(&text, cap - usize::from(!line));
            let dst = lp as *mut u8;
            if !guest::valid(lp as usize, bytes + usize::from(!line), true) {
                set_error(e::NOACCESS);
                return None;
            }
            std::ptr::copy_nonoverlapping(text.as_ptr(), dst, bytes);
            if !line {
                dst.add(bytes).write(0);
            }
            Some(if msg == WM_ASKCBFORMATNAME {
                result
            } else {
                bytes as LRESULT
            })
        }
        _ => send_timeout_impl(hwnd, msg, ansi_wparam(msg, wp), lp, flags, timeout, None),
    }
}

unsafe fn send_timeout(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    flags: u32,
    timeout: u32,
    result: *mut usize,
    ansi: bool,
) -> LRESULT {
    if flags & !(SMTO_BLOCK | SMTO_ABORTIFHUNG | SMTO_NOTIMEOUTIFNOTHUNG | SMTO_ERRORONEXIT) != 0 {
        set_error(e::INVALID_PARAMETER);
        return 0;
    }
    if !result.is_null() && !guest::valid(result as usize, 8, true) {
        set_error(e::NOACCESS);
        return 0;
    }
    let reply = if ansi {
        send_ansi(hwnd as usize, msg, wp, lp, flags, timeout)
    } else {
        send_timeout_impl(hwnd as usize, msg, wp, lp, flags, timeout, None)
    };
    if !result.is_null() {
        if !guest::valid(result as usize, 8, true) {
            set_error(e::NOACCESS);
            return 0;
        }
        result.write_unaligned(reply.unwrap_or(0) as usize);
    }
    reply.is_some() as LRESULT
}

pub unsafe extern "win64" fn SendMessageTimeoutA(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    flags: u32,
    timeout: u32,
    result: *mut usize,
) -> LRESULT {
    send_timeout(hwnd, msg, wp, lp, flags, timeout, result, true)
}

pub unsafe extern "win64" fn SendMessageTimeoutW(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    flags: u32,
    timeout: u32,
    result: *mut usize,
) -> LRESULT {
    send_timeout(hwnd, msg, wp, lp, flags, timeout, result, false)
}

pub unsafe extern "win64" fn SendNotifyMessageA(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
) -> BOOL {
    send_notify(hwnd as usize, msg, ansi_wparam(msg, wp), lp)
}

pub use self::BroadcastSystemMessageA as BroadcastSystemMessage;

pub unsafe extern "win64" fn BroadcastSystemMessageA(
    flags: u32,
    recipients: *mut u32,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
) -> i32 {
    BroadcastSystemMessageExA(flags, recipients, msg, wp, lp, null_mut())
}

pub unsafe extern "win64" fn BroadcastSystemMessageW(
    flags: u32,
    recipients: *mut u32,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
) -> i32 {
    BroadcastSystemMessageExW(flags, recipients, msg, wp, lp, null_mut())
}

pub unsafe extern "win64" fn BroadcastSystemMessageExA(
    flags: u32,
    recipients: *mut u32,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    info: *mut u8,
) -> i32 {
    broadcast(
        flags,
        recipients,
        msg,
        wp,
        lp,
        info,
        true,
        window::top_level_windows,
    )
}

pub unsafe extern "win64" fn BroadcastSystemMessageExW(
    flags: u32,
    recipients: *mut u32,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    info: *mut u8,
) -> i32 {
    broadcast(
        flags,
        recipients,
        msg,
        wp,
        lp,
        info,
        false,
        window::top_level_windows,
    )
}

const BSF_QUERY: u32 = 1;
const BSF_IGNORECURRENTTASK: u32 = 2;
const BSF_NOHANG: u32 = 8;
const BSF_POSTMESSAGE: u32 = 0x10;
const BSF_FORCEIFHUNG: u32 = 0x20;
const BSF_NOTIMEOUTIFNOTHUNG: u32 = 0x40;
const BSF_RETURNHDESK: u32 = 0x200;
const BSF_LUID: u32 = 0x400;
const DRIVE_FLAGS: u32 = BSF_LUID | BSF_NOHANG | BSF_FORCEIFHUNG | BSF_NOTIMEOUTIFNOTHUNG;
const BROADCAST_QUERY_DENY: isize = 0x424d5144;

// 26100 win32kfull!xxxSendBSMtoDesktop filters by the recipient's LUID.
// SfnINDEVICECHANGE marshals a separate volume record for each dispatch.
// Keep each copy in the sent-message buffer through an early ReplyMessage.
unsafe fn broadcast_drive(
    wp: WPARAM,
    lp: LPARAM,
    info: *mut u8,
    targets: impl FnOnce() -> Vec<usize>,
) -> i32 {
    use crate::kernel32::guest::read;
    let Ok(bsm) = read::<32>(info) else {
        set_error(e::INVALID_PARAMETER);
        return -1;
    };
    if bsm[..4] != 32u32.to_le_bytes() {
        set_error(e::INVALID_PARAMETER);
        return -1;
    }
    let luid = u64::from_le_bytes(bsm[24..].try_into().unwrap());
    let Ok(volume) = read::<20>(lp as *const u8) else {
        set_error(e::NOACCESS);
        return -1;
    };
    let mask = u32::from_le_bytes(volume[12..16].try_into().unwrap());
    if volume[..4] != 20u32.to_le_bytes()
        || volume[4..8] != 2u32.to_le_bytes()
        || volume[16..18] != 2u16.to_le_bytes()
        || mask >= (1 << 26)
        || !mask.is_power_of_two()
    {
        set_error(e::NOT_SUPPORTED);
        return -1;
    }
    let tid = crate::teb::thread_id();
    let windows: Vec<_> = targets().into_iter().filter_map(window::get).collect();
    for w in windows {
        let h = w.hwnd;
        if !window::get(h).is_some_and(|live| Arc::ptr_eq(&w, &live))
            || !misc::same_desktop(tid, w.tid)
            || crate::advapi32::window_logon_id(w.tid) != luid
            || (w.class.system && w.class.name.eq_ignore_ascii_case("IME"))
        {
            continue;
        }
        {
            let d = w.data();
            if d.destroying || d.message_only || d.style & (ws::CHILD | ws::POPUP) == ws::CHILD {
                continue;
            }
        }
        let mut copy = volume
            .chunks_exact(2)
            .map(|b| u16::from_le_bytes([b[0], b[1]]))
            .collect();
        if send_timeout_impl(
            h,
            WM_DEVICECHANGE,
            wp,
            0,
            SMTO_ABORTIFHUNG | SMTO_NOTIMEOUTIFNOTHUNG,
            5000,
            Some(&mut copy),
        )
        .is_none()
            && !matches!(
                crate::teb::last_error(),
                e::TIMEOUT | e::INVALID_WINDOW_HANDLE
            )
        {
            return -1;
        }
    }
    1
}

// Only the local guest process and its interactive desktop can be enumerated.
// Do not claim access to another desktop, a driver's queue or a logon LUID.
unsafe fn broadcast(
    flags: u32,
    recipients: *mut u32,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    info: *mut u8,
    ansi: bool,
    targets: impl FnOnce() -> Vec<usize>,
) -> i32 {
    if flags & !0x07ff != 0 {
        set_error(e::INVALID_PARAMETER);
        return 0;
    }
    let mask = if recipients.is_null() {
        0
    } else {
        let Ok(bytes) = crate::kernel32::guest::read::<4>(recipients.cast()) else {
            set_error(e::NOACCESS);
            return 0;
        };
        u32::from_le_bytes(bytes)
    };
    if flags == DRIVE_FLAGS
        && mask == 8
        && msg == WM_DEVICECHANGE
        && matches!(wp, misc::DBT_DEVICEARRIVAL | misc::DBT_DEVICEREMOVECOMPLETE)
    {
        return broadcast_drive(wp, lp, info, targets);
    }
    if !matches!(mask, 0 | 8) || flags & (0x04 | 0x80 | BSF_LUID) != 0 {
        log::warn!("BroadcastSystemMessage: unsupported recipients {mask:#x} or flags {flags:#x}");
        set_error(e::NOT_SUPPORTED);
        return -1;
    }
    let query = flags & BSF_QUERY != 0;
    if query
        && !info.is_null()
        && (!guest::valid(info as usize, 32, true) || info.cast::<u32>().read_unaligned() != 32)
    {
        set_error(e::INVALID_PARAMETER);
        return -1;
    }
    if msg == touch::WM_TOUCH || (!query && pointer_message(msg, wp)) {
        set_error(ERROR_MESSAGE_SYNC_ONLY);
        return -1;
    }
    if flags & BSF_IGNORECURRENTTASK != 0 {
        return 1;
    }
    let smto = if flags & (BSF_NOHANG | BSF_FORCEIFHUNG) != 0 {
        SMTO_ABORTIFHUNG
    } else if flags & BSF_NOTIMEOUTIFNOTHUNG != 0 {
        SMTO_NOTIMEOUTIFNOTHUNG
    } else {
        0
    };
    let mapped_wp = if ansi { ansi_wparam(msg, wp) } else { wp };
    for hwnd in targets() {
        let Some(win) = window::get(hwnd) else {
            continue;
        };
        if win.data().message_only {
            continue;
        }
        if query {
            let reply = if ansi {
                send_ansi(hwnd, msg, wp, lp, smto, 2000)
            } else {
                send_timeout_impl(hwnd, msg, wp, lp, smto, 2000, None)
            };
            if reply.is_none() {
                if crate::teb::last_error() == e::TIMEOUT && flags & BSF_FORCEIFHUNG != 0 {
                    continue;
                }
                return -1;
            }
            if reply == Some(BROADCAST_QUERY_DENY) {
                if !info.is_null() && guest::valid(info as usize, 32, true) {
                    if flags & BSF_RETURNHDESK != 0 {
                        info.add(8)
                            .cast::<usize>()
                            .write_unaligned(misc::GetThreadDesktop(win.tid));
                    }
                    info.add(16).cast::<usize>().write_unaligned(hwnd);
                }
                return 0;
            }
        } else if flags & BSF_POSTMESSAGE != 0 {
            if post_message(hwnd, msg, mapped_wp, lp) == FALSE {
                return -1;
            }
        } else if send_notify(hwnd, msg, mapped_wp, lp) == FALSE {
            return -1;
        }
    }
    1
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{atomic::AtomicBool, mpsc};
    use std::time::{Duration, Instant};

    #[test]
    fn delivery_exports_and_unaligned_ansi_conversions() {
        assert!(pointer_message(0x033f, 0));
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        let timeout: unsafe extern "win64" fn(
            HWND,
            u32,
            WPARAM,
            LPARAM,
            u32,
            u32,
            *mut usize,
        ) -> LRESULT = SendMessageTimeoutA;
        for (name, address) in [
            ("SendMessageTimeoutA", timeout as *const ()),
            ("SendMessageTimeoutW", SendMessageTimeoutW as *const ()),
            ("SendNotifyMessageA", SendNotifyMessageA as *const ()),
            (
                "BroadcastSystemMessage",
                BroadcastSystemMessageA as *const (),
            ),
            (
                "BroadcastSystemMessageA",
                BroadcastSystemMessageA as *const (),
            ),
            (
                "BroadcastSystemMessageW",
                BroadcastSystemMessageW as *const (),
            ),
            (
                "BroadcastSystemMessageExA",
                BroadcastSystemMessageExA as *const (),
            ),
            (
                "BroadcastSystemMessageExW",
                BroadcastSystemMessageExW as *const (),
            ),
        ] {
            assert_eq!(crate::lookup("user32.dll", name), Some(address), "{name}");
        }
        unsafe {
            let hwnd = window::create_virtual_dialog_hwnd(
                "AnsiDispatchTest",
                "before",
                0,
                WNDPROC_HANDLE_DEF_WINDOW_W,
            ) as HWND;
            let mut result = [0x9au8; 10];
            let out = result.as_mut_ptr().add(1).cast::<usize>();
            let text = "hé\0";
            assert_eq!(
                timeout(
                    hwnd,
                    wm::SETTEXT,
                    0,
                    text.as_ptr() as LPARAM,
                    SMTO_BLOCK,
                    0,
                    out
                ),
                1
            );
            assert_eq!(out.read_unaligned(), 1);
            assert_eq!(SendMessageA(hwnd, wm::GETTEXTLENGTH, 0, 0), 3);
            assert_eq!(SendMessageW(hwnd, wm::GETTEXTLENGTH, 0, 0), 2);
            let mut bytes = [0xddu8; 6];
            let dst = bytes.as_mut_ptr().add(1) as LPARAM;
            assert_eq!(timeout(hwnd, wm::GETTEXT, 3, dst, 0, 1, out), 1);
            assert_eq!(out.read_unaligned(), 1);
            assert_eq!(&bytes, &[0xdd, b'h', 0, 0xdd, 0xdd, 0xdd]);
            assert_eq!(timeout(hwnd, wm::GETTEXT, 4, dst, 0, 1, out), 1);
            assert_eq!(out.read_unaligned(), 3);
            assert_eq!(&bytes[1..5], text.as_bytes());
            assert_eq!((result[0], result[9]), (0x9a, 0x9a));
            assert_eq!(
                SendNotifyMessageA(hwnd, wm::SETTEXT, 0, text.as_ptr() as LPARAM),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), ERROR_MESSAGE_SYNC_ONLY);
            assert_eq!(SendNotifyMessageW(hwnd, WM_DEVICECHANGE, 0x8000, 0), FALSE);
            assert_eq!(SendNotifyMessageA(hwnd, WM_DEVICECHANGE, 0x0007, 0), TRUE);
            assert_eq!(timeout(hwnd, wm::GETTEXT, 4, dst, 0x80, 1, out), 0);
            assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);
            assert_eq!(window::DestroyWindow(hwnd), TRUE);
            assert_eq!(timeout(hwnd, wm::GETTEXT, 4, dst, 0, 1, out), 0);
            assert_eq!(out.read_unaligned(), 0);
            assert_eq!(crate::teb::last_error(), e::INVALID_WINDOW_HANDLE);
        }
    }

    #[test]
    fn timeout_cancels_pending_send_and_early_reply_keeps_owned_text() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        static RETURNED: AtomicBool = AtomicBool::new(false);
        static READ_OK: AtomicBool = AtomicBool::new(false);
        unsafe extern "win64" fn owner_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
            if msg == wm::SETTEXT {
                if ReplyMessage(0x44) == FALSE {
                    return 0;
                }
                let end = Instant::now() + Duration::from_secs(2);
                while !RETURNED.load(Ordering::Acquire) && Instant::now() < end {
                    std::thread::yield_now();
                }
                let text = crate::strings::from_wide(lp as *const u16);
                READ_OK.store(
                    RETURNED.load(Ordering::Acquire) && text == "after",
                    Ordering::Release,
                );
                return 1;
            }
            defproc::DefWindowProcW(h, msg, wp, lp)
        }
        RETURNED.store(false, Ordering::Release);
        READ_OK.store(false, Ordering::Release);
        let (tx, rx) = mpsc::channel();
        let (start, ready) = mpsc::channel();
        let owner = std::thread::spawn(move || unsafe {
            let h = window::create_virtual_dialog_hwnd(
                "AnsiTimeoutTest",
                "seed",
                0,
                register_typed_host_wndproc(owner_proc),
            );
            tx.send(h).unwrap();
            ready.recv_timeout(Duration::from_secs(3)).unwrap();
            let q = current_queue();
            let end = Instant::now() + Duration::from_secs(4);
            while !READ_OK.load(Ordering::Acquire) && Instant::now() < end {
                if !process_sent(&q) {
                    std::thread::sleep(Duration::from_millis(1));
                }
            }
            window::DestroyWindow(h as HWND);
        });
        let h = rx.recv_timeout(Duration::from_secs(3)).unwrap();
        unsafe {
            let mut out = usize::MAX;
            let mut bytes = [0x76u8; 8];
            assert_eq!(
                SendMessageTimeoutA(
                    h as HWND,
                    wm::SETTEXT,
                    0,
                    b"before\0".as_ptr() as LPARAM,
                    SMTO_BLOCK,
                    5,
                    &mut out
                ),
                0
            );
            assert_eq!((crate::teb::last_error(), out), (e::TIMEOUT, 0));
            let target = queue_of(window::get(h).unwrap().tid).unwrap();
            {
                let g = handles::wait_lock();
                assert!(target.st.get(&g).sent.is_empty());
            }
            start.send(()).unwrap();
            assert_eq!(
                SendMessageTimeoutA(
                    h as HWND,
                    wm::GETTEXT,
                    bytes.len(),
                    bytes.as_mut_ptr() as LPARAM,
                    SMTO_BLOCK,
                    2000,
                    &mut out
                ),
                1
            );
            assert_eq!((out, &bytes[..5]), (4, &b"seed\0"[..]));
            assert_eq!(
                SendMessageTimeoutA(
                    h as HWND,
                    wm::SETTEXT,
                    0,
                    b"after\0".as_ptr() as LPARAM,
                    SMTO_BLOCK,
                    2000,
                    &mut out
                ),
                1
            );
            RETURNED.store(true, Ordering::Release);
            assert_eq!(out, 0x44);
        }
        owner.join().unwrap();
        assert!(READ_OK.load(Ordering::Acquire));
    }

    #[test]
    fn adopted_thread_detach_retires_current_and_inflight_sends() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        let q = std::thread::spawn(current_queue).join().unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        while q.owner_attached.load(Ordering::Acquire) && Instant::now() < deadline {
            std::thread::yield_now();
        }
        assert!(queue_of(q.tid).is_none());
        assert!(!thread_alive(q.tid));
        assert_eq!(post_thread(q.tid, wm::APP, 0, 0), FALSE);
        assert_eq!(crate::teb::last_error(), e::INVALID_THREAD_ID);
        detach_queue(0);
        detach_queue(q.tid);

        let (tx, rx) = mpsc::channel();
        let (done, release) = mpsc::channel();
        let owner = std::thread::spawn(move || unsafe {
            let h = window::create_virtual_dialog_hwnd(
                "AdoptedExitTest",
                "no dispatch",
                0,
                WNDPROC_HANDLE_DEF_WINDOW_W,
            );
            let q = current_queue();
            tx.send((h, q.tid)).unwrap();
            let deadline = Instant::now() + Duration::from_secs(3);
            let pending = loop {
                if !q.st.get(&handles::wait_lock()).sent.is_empty() {
                    break true;
                }
                if Instant::now() >= deadline {
                    break false;
                }
                std::thread::yield_now();
            };
            // Leave the HWND in place long enough to exercise a send to a
            // stale owner. The fixture still destroys it on its own thread.
            detach_queue(q.tid);
            let _ = release.recv_timeout(Duration::from_secs(4));
            window::DestroyWindow(h as HWND);
            pending
        });
        let (h, tid) = rx.recv_timeout(Duration::from_secs(3)).unwrap();
        let result = send_timeout_impl(h, wm::APP, 0, 0, SMTO_ERRORONEXIT, 3000, None);
        let error = crate::teb::last_error();
        let stale = send_message_timeout(h, wm::APP, 0, 0, 500);
        let empty = queue_of(tid).is_none();
        let _ = done.send(());
        assert!(owner.join().unwrap());
        assert_eq!((result, error), (None, e::INVALID_WINDOW_HANDLE));
        assert_eq!(stale, None);
        assert!(empty);
    }

    #[test]
    fn volume_copy_survives_early_reply_and_follows_recipient_identity() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        static RETURNED: AtomicBool = AtomicBool::new(false);
        static OK: AtomicBool = AtomicBool::new(false);
        unsafe extern "win64" fn receiver(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
            if msg != WM_DEVICECHANGE {
                return defproc::DefWindowProcW(h, msg, wp, lp);
            }
            if ReplyMessage(1) == FALSE {
                return 0;
            }
            let deadline = Instant::now() + Duration::from_secs(3);
            while !RETURNED.load(Ordering::Acquire) && Instant::now() < deadline {
                std::thread::yield_now();
            }
            let data = (lp as *const [u32; 5]).read_unaligned();
            OK.store(
                RETURNED.load(Ordering::Acquire)
                    && wp == misc::DBT_DEVICEARRIVAL
                    && data == [20, 2, 0, 4, 2],
                Ordering::Release,
            );
            1
        }
        RETURNED.store(false, Ordering::Release);
        OK.store(false, Ordering::Release);
        let (tx, rx) = mpsc::channel();
        let owner = std::thread::spawn(move || unsafe {
            let h = window::create_virtual_dialog_hwnd(
                "DriveRecipient",
                "",
                0,
                register_typed_host_wndproc(receiver),
            );
            assert_eq!(
                crate::advapi32::ImpersonateAnonymousToken(-2isize as HANDLE),
                TRUE
            );
            let id = crate::advapi32::window_logon_id(crate::teb::thread_id());
            tx.send((h, id)).unwrap();
            let q = current_queue();
            let until = Instant::now() + Duration::from_secs(4);
            while Instant::now() < until && !process_sent(&q) {
                std::thread::yield_now();
            }
            crate::advapi32::RevertToSelf();
            window::DestroyWindow(h as HWND);
        });
        let (h, recipient) = rx.recv_timeout(Duration::from_secs(3)).unwrap();
        let sender = crate::advapi32::window_logon_id(crate::teb::thread_id());
        assert_ne!(sender, recipient);
        let mut volume = [20u32, 2, 0, 4, 2];
        for (id, event) in [(sender, 0x8004), (recipient, 0x8000)] {
            let mut info = [32u64, 0, 0, id];
            let rc = unsafe {
                broadcast(
                    DRIVE_FLAGS,
                    &mut 8,
                    WM_DEVICECHANGE,
                    event,
                    volume.as_ptr() as LPARAM,
                    info.as_mut_ptr().cast(),
                    false,
                    || vec![h],
                )
            };
            assert_eq!(rc, 1);
        }
        volume.fill(0);
        RETURNED.store(true, Ordering::Release);
        owner.join().unwrap();
        assert!(OK.load(Ordering::Acquire));
    }

    #[test]
    fn broadcast_query_denial_and_post_delivery_on_guest_desktop() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        unsafe extern "win64" fn deny(_: HWND, msg: u32, _: WPARAM, _: LPARAM) -> LRESULT {
            if msg == wm::APP {
                BROADCAST_QUERY_DENY
            } else {
                0
            }
        }
        unsafe {
            let hwnd = window::create_virtual_dialog_hwnd(
                "BsmTest",
                "",
                0,
                register_typed_host_wndproc(deny),
            );
            let mut info = [0x55u8; 34];
            let buf = info.as_mut_ptr().add(1);
            buf.cast::<u32>().write_unaligned(32);
            let mut recipients = 8;
            assert_eq!(
                broadcast(
                    BSF_QUERY | BSF_RETURNHDESK,
                    &mut recipients,
                    wm::APP,
                    9,
                    0,
                    buf,
                    true,
                    || vec![hwnd]
                ),
                0
            );
            assert_eq!(
                buf.add(8).cast::<usize>().read_unaligned(),
                misc::GetThreadDesktop(crate::teb::thread_id())
            );
            assert_eq!(buf.add(16).cast::<usize>().read_unaligned(), hwnd);
            assert_eq!((info[0], info[33]), (0x55, 0x55));
            assert_eq!(
                broadcast(
                    BSF_POSTMESSAGE | 0x100,
                    &mut recipients,
                    wm::APP,
                    11,
                    12,
                    null_mut(),
                    false,
                    || vec![hwnd]
                ),
                1
            );
            let mut m = MSG::default();
            assert_eq!(
                PeekMessageW(&mut m, hwnd as HWND, wm::APP, wm::APP, PM_REMOVE),
                TRUE
            );
            assert_eq!((m.wparam, m.lparam), (11, 12));
            assert_eq!(
                BroadcastSystemMessageW(0x8000_0000, &mut recipients, wm::APP, 0, 0),
                0
            );
            assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);
            assert_eq!(
                BroadcastSystemMessage(BSF_IGNORECURRENTTASK, &mut recipients, wm::APP, 0, 0),
                1
            );
            assert_eq!(
                BroadcastSystemMessageExA(BSF_QUERY, &mut recipients, 0, 0, 0, 1 as *mut u8),
                -1
            );
            assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);
            assert_eq!(window::DestroyWindow(hwnd as HWND), TRUE);
        }
    }
}
