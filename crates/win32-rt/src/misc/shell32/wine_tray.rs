//! Guest notification-area transport adapted from Wine 12.0-rc2
//! dlls/shell32/systray.c (Copyright 1999 Kai Morich, 2004 Mike Hearn
//! for CodeWeavers, 2005 Robert Shearman), programs/explorer/systray.c
//! and include/shellapi.h. SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! A real Shell_TrayWnd must accept the WM_COPYDATA packet. No desktop,
//! host status item, icon rectangle or acceptance is synthesized.
use super::wine_paths::{readable, writable};
use crate::misc::gdi32;
use crate::strings::to_wide_z;
use crate::teb::set_last_error;
use crate::types::*;
use crate::user32::{cursor, message, window, RECT};
use std::collections::{BTreeMap, BTreeSet};
use std::ptr::null;
use std::sync::Mutex;

const NIM_ADD: u32 = 0;
const NIM_MODIFY: u32 = 1;
const NIM_DELETE: u32 = 2;
const NIM_SETVERSION: u32 = 4;
const NIF_MESSAGE: u32 = 1;
const NIF_ICON: u32 = 2;
const NIF_TIP: u32 = 4;
const NIF_STATE: u32 = 8;
const NIF_INFO: u32 = 16;
const NIF_GUID: u32 = 32;
const PACKET_SIZE: usize = 976;
const WM_COPYDATA: u32 = 0x004a;

#[derive(PartialOrd, Ord, PartialEq, Eq)]
enum Key {
    Guid([u8; 16]),
    Window(usize, u32),
}
impl Key {
    fn new(owner: usize, id: u32, guid: [u8; 16]) -> Self {
        if guid == [0; 16] {
            Self::Window(owner, id)
        } else {
            Self::Guid(guid)
        }
    }
}

#[derive(Clone, Copy)]
struct Adapter {
    tray: usize,
    owner: usize,
    child: usize,
}

static ADAPTERS: Mutex<BTreeMap<Key, Adapter>> = Mutex::new(BTreeMap::new());

pub(super) fn forget(hwnd: usize) {
    ADAPTERS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .retain(|_, i| i.tray != hwnd && i.owner != hwnd && i.child != hwnd);
}

struct Bitmaps(cursor::ICONINFO);

impl Drop for Bitmaps {
    fn drop(&mut self) {
        unsafe {
            for handle in [self.0.hbm_mask, self.0.hbm_color] {
                if handle != 0 {
                    gdi32::DeleteObject(handle);
                }
            }
        }
    }
}

unsafe fn bitmap(handle: usize, data: &mut Vec<u8>) -> Option<[u32; 4]> {
    let mut info = [0u8; 32];
    if gdi32::GetObjectW(handle, 32, info.as_mut_ptr()) != 32 {
        return None;
    }
    let width = u32::from_le_bytes(info[4..8].try_into().ok()?);
    let height = u32::from_le_bytes(info[8..12].try_into().ok()?);
    let planes = u16::from_le_bytes(info[16..18].try_into().ok()?) as u32;
    let depth = u16::from_le_bytes(info[18..20].try_into().ok()?) as u32;
    let count = width
        .checked_mul(height)?
        .checked_mul(planes)?
        .checked_mul(depth)?
        .div_ceil(16)
        * 2;
    if count == 0 || count > 16 * 1024 * 1024 {
        return None;
    }
    let old = data.len();
    data.try_reserve(count as usize).ok()?;
    data.resize(old + count as usize, 0);
    if gdi32::GetBitmapBits(handle, count as i32, data.as_mut_ptr().add(old)) != count as i32 {
        return None;
    }
    Some([width, height, planes, depth])
}

unsafe fn append_image(icon: usize, data: &mut Vec<u8>, at: usize) -> Option<()> {
    if icon == 0 {
        return Some(());
    }
    let mut info = Bitmaps(std::mem::zeroed());
    if cursor::GetIconInfo(icon, &mut info.0) == FALSE {
        return None;
    }
    let mask = bitmap(info.0.hbm_mask, data)?;
    let fields = if info.0.hbm_color == 0 {
        [mask[0], mask[1] / 2, 1, 1]
    } else {
        bitmap(info.0.hbm_color, data)?
    };
    for (word, chunk) in fields
        .into_iter()
        .zip(data[at..at + 16].chunks_exact_mut(4))
    {
        chunk.copy_from_slice(&word.to_le_bytes());
    }
    Some(())
}

unsafe fn text(input: *const u8, wide: bool, count: usize, out: &mut [u8]) -> Option<()> {
    // Fixed-size fields need not include a terminator. Never inspect an
    // unused byte beyond the first NUL, and reserve one WCHAR at the end.
    let units = if wide {
        let mut values = Vec::new();
        for i in 0..count {
            let v = input.cast::<u16>().add(i).read_unaligned();
            if v == 0 {
                break;
            }
            values.push(v);
        }
        values
    } else {
        let mut values = Vec::new();
        for i in 0..count {
            let b = input.add(i).read();
            if b == 0 {
                break;
            }
            values.push(b);
        }
        std::str::from_utf8(&values).ok()?.encode_utf16().collect()
    };
    let cap = out.len() / 2 - 1;
    for (u, bytes) in units.into_iter().take(cap).zip(out.chunks_exact_mut(2)) {
        bytes.copy_from_slice(&u.to_le_bytes());
    }
    Some(())
}

struct Packet {
    data: Vec<u8>,
    owner: usize,
    key: Key,
}

unsafe fn packet(msg: u32, ptr: *const u8, wide: bool) -> Option<Packet> {
    if !readable(ptr, 4) || msg > NIM_SETVERSION {
        return None;
    }
    let size = ptr.cast::<u32>().read_unaligned() as usize;
    let [v1, v2, v3, full] = if wide {
        [168, 952, 968, 976]
    } else {
        [104, 504, 520, 528]
    };
    if size < v1 {
        return None;
    }
    // Wine treats unrecognized larger sizes as v1.
    let size = if [v2, v3, full].contains(&size) {
        size
    } else {
        v1
    };
    if !readable(ptr, size) {
        return None;
    }
    let word = |at| ptr.add(at).cast::<u32>().read_unaligned();
    let handle = |at| ptr.add(at).cast::<usize>().read_unaligned();
    let owner = handle(8);
    let id = word(16);
    let flags = word(20);
    let mut data = vec![0; PACKET_SIZE];
    data[..4].copy_from_slice(&(owner as u32).to_le_bytes());
    data[4..8].copy_from_slice(&id.to_le_bytes());
    data[8..12].copy_from_slice(&flags.to_le_bytes());
    if flags & NIF_MESSAGE != 0 {
        data[12..16].copy_from_slice(&word(24).to_le_bytes());
    }
    if flags & NIF_TIP != 0 {
        text(
            ptr.add(40),
            wide,
            if size == v1 { 64 } else { 128 },
            &mut data[32..288],
        )?;
    }
    if flags & NIF_ICON != 0 {
        append_image(handle(32), &mut data, 16)?;
    }
    let mut guid = [0u8; 16];
    if size >= v2 {
        let width = if wide { 2 } else { 1 };
        let state = 40 + 128 * width;
        let version = state + 8 + 256 * width;
        if flags & NIF_STATE != 0 {
            data[288..292].copy_from_slice(&word(state).to_le_bytes());
            data[292..296].copy_from_slice(&word(state + 4).to_le_bytes());
        }
        if msg == NIM_SETVERSION || flags & NIF_INFO != 0 {
            data[808..812].copy_from_slice(&word(version).to_le_bytes());
        }
        if flags & NIF_INFO != 0 {
            text(ptr.add(state + 8), wide, 256, &mut data[296..808])?;
            text(ptr.add(version + 4), wide, 64, &mut data[812..940])?;
            let info = word(v2 - 4);
            data[940..944].copy_from_slice(&info.to_le_bytes());
            if size == full && info & 15 == 4 {
                append_image(handle(v3), &mut data, 960)?;
            }
        }
        if size >= v3 && flags & NIF_GUID != 0 {
            guid = ptr.add(v2).cast::<[u8; 16]>().read_unaligned();
            data[944..960].copy_from_slice(&guid);
        }
    }
    Some(Packet {
        data,
        owner,
        key: Key::new(owner, id, guid),
    })
}

#[repr(C)]
struct CopyData {
    message: usize,
    count: u32,
    padding: u32,
    bytes: *mut u8,
}

fn children(tray: usize) -> BTreeSet<usize> {
    window::children_of(tray)
        .into_iter()
        .filter(|&child| {
            window::get(child)
                .is_some_and(|w| w.class.name.eq_ignore_ascii_case("__wine_tray_icon"))
        })
        .collect()
}

pub(super) unsafe fn notify(msg: u32, ptr: *const u8, wide: bool) -> BOOL {
    let Some(mut packet) = packet(msg, ptr, wide) else {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    let tray = window::FindWindowW(to_wide_z("Shell_TrayWnd").as_ptr(), null());
    let Some(tray) = window::get(tray as usize) else {
        set_last_error(E_FAIL as u32);
        return FALSE;
    };
    // A foreign thread could reply early and continue reading the packet.
    // Keep guest payload pointers scoped to synchronous same-thread dispatch.
    if tray.tid != crate::teb::thread_id() {
        set_last_error(err::ERROR_NOT_SUPPORTED);
        return FALSE;
    }
    let before = children(tray.hwnd);
    let mut copy = CopyData {
        message: msg as usize,
        count: packet.data.len() as u32,
        padding: 0,
        bytes: packet.data.as_mut_ptr(),
    };
    let accepted = message::SendMessageW(
        tray.hwnd as HWND,
        WM_COPYDATA,
        packet.owner,
        &mut copy as *mut _ as isize,
    ) as BOOL;
    if accepted != FALSE {
        match msg {
            NIM_DELETE => {
                ADAPTERS
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&packet.key);
            }
            NIM_ADD | NIM_MODIFY => {
                // Match only an unambiguous, newly created Wine adapter
                // child. Never trust GWLP_USERDATA or estimate icon bounds.
                let after = children(tray.hwnd);
                let mut new = after.difference(&before);
                let mut entries = ADAPTERS.lock().unwrap_or_else(|e| e.into_inner());
                if msg == NIM_ADD {
                    entries.remove(&packet.key);
                }
                if let (Some(&child), None) = (new.next(), new.next()) {
                    if !entries.values().any(|old| old.child == child) {
                        entries.insert(
                            packet.key,
                            Adapter {
                                tray: tray.hwnd,
                                owner: packet.owner,
                                child,
                            },
                        );
                    }
                }
            }
            _ => {}
        }
    }
    set_last_error(if accepted == FALSE { E_FAIL as u32 } else { 0 });
    accepted
}

pub unsafe extern "win64" fn Shell_NotifyIconGetRect(
    identifier: *const u8,
    out: *mut RECT,
) -> HRESULT {
    if !readable(identifier, 40)
        || identifier.cast::<u32>().read_unaligned() != 40
        || !writable(out, 1)
    {
        return E_INVALIDARG;
    }
    let key = Key::new(
        identifier.add(8).cast::<usize>().read_unaligned(),
        identifier.add(16).cast::<u32>().read_unaligned(),
        identifier.add(20).cast::<[u8; 16]>().read_unaligned(),
    );
    let Some(adapter) = ADAPTERS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&key)
        .copied()
    else {
        return E_FAIL;
    };
    let child = adapter.child as HWND;
    let mut rect = RECT::default();
    if window::GetParent(child) as usize != adapter.tray
        || window::IsWindowVisible(child) == FALSE
        || window::GetWindowRect(child, &mut rect) == FALSE
        || rect.left >= rect.right
        || rect.top >= rect.bottom
    {
        return E_FAIL;
    }
    out.write_unaligned(rect);
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::user32::{self, class, defproc, LPARAM, WPARAM};
    use std::sync::atomic::{AtomicUsize, Ordering};
    static RECEIVED: AtomicUsize = AtomicUsize::new(0);

    unsafe extern "win64" fn receiver(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> isize {
        if msg != WM_COPYDATA {
            return defproc::DefWindowProcW(hwnd, msg, wp, lp);
        }
        let copy = (lp as *const CopyData).read_unaligned();
        if wp != hwnd as usize || copy.count != 976 || copy.message != NIM_ADD as usize {
            return 0;
        }
        let body = std::slice::from_raw_parts(copy.bytes, 976);
        if body[4..8] != 32u32.to_le_bytes() || &body[32..38] != b"a\0b\0\0\0" {
            return 0;
        }
        RECEIVED.fetch_add(1, Ordering::Relaxed);
        1
    }

    #[test]
    fn tray_receives_wine_wire_format_only_for_a_real_window() {
        let _lock = user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let mut raw = [0u8; 105];
            let p = raw.as_mut_ptr().add(1);
            p.cast::<u32>().write_unaligned(104);
            p.add(16).cast::<u32>().write_unaligned(32);
            p.add(20).cast::<u32>().write_unaligned(NIF_TIP);
            raw[41..43].copy_from_slice(b"ab");
            let name = to_wide_z("Shell_TrayWnd");
            let mut cls: class::WNDCLASS = std::mem::zeroed();
            cls.class_name = name.as_ptr() as usize;
            cls.wndproc = user32::register_typed_host_wndproc(receiver);
            assert_ne!(class::RegisterClassW(&cls), 0);
            let hwnd = window::CreateWindowExW(
                0,
                name.as_ptr(),
                null(),
                0,
                0,
                0,
                64,
                24,
                NULL,
                0,
                NULL,
                NULL,
            );
            assert!(!hwnd.is_null());
            p.add(8).cast::<HWND>().write_unaligned(hwnd);
            RECEIVED.store(0, Ordering::Relaxed);
            assert_eq!(notify(NIM_ADD, p, false), TRUE);
            assert_eq!(RECEIVED.load(Ordering::Relaxed), 1);
            let mut identifier = [0u8; 40];
            identifier[0] = 40;
            let sentinel = RECT::new(1, 2, 3, 4);
            let mut rect = sentinel;
            assert_eq!(
                Shell_NotifyIconGetRect(identifier.as_ptr(), &mut rect),
                E_FAIL
            );
            assert_eq!(rect, sentinel);
            assert_eq!(window::DestroyWindow(hwnd), TRUE);
            assert_eq!(class::UnregisterClassW(name.as_ptr(), NULL), TRUE);
            assert_eq!(notify(NIM_ADD, p, false), FALSE);
            assert_eq!(crate::teb::last_error(), E_FAIL as u32);
        }
    }

    #[test]
    fn versioned_packet_keeps_wide_text_guid_and_caller_icon_alive() {
        let _lock = user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let mut input = [0u8; 976];
            input[..4].copy_from_slice(&976u32.to_le_bytes());
            input[20..24].copy_from_slice(&(NIF_ICON | NIF_GUID | NIF_INFO).to_le_bytes());
            let icon = cursor::LoadIconW(NULL, 32512usize as LPCWSTR);
            assert_ne!(icon, 0);
            input[32..40].copy_from_slice(&icon.to_le_bytes());
            input[304..306].copy_from_slice(&0x4e2du16.to_le_bytes());
            input[952..968].fill(0x84);
            let before = input;
            let p = packet(NIM_MODIFY, input.as_ptr(), true).unwrap();
            assert_eq!(input, before);
            assert_eq!(&p.data[296..298], &0x4e2du16.to_le_bytes());
            assert_eq!(&p.data[944..960], &[0x84; 16]);
            assert!(p.data.len() > 976);
            assert!(cursor::icon_payload(icon).is_some());
            input[0..4].copy_from_slice(&167u32.to_le_bytes());
            assert!(packet(NIM_ADD, input.as_ptr(), true).is_none());
        }
    }
}
