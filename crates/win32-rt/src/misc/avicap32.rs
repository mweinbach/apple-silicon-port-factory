// Ported from Wine 11.23 dlls/avicap32/ (LGPL-2.1-or-later)
//! `avicap32.dll`: Video for Windows AVI Capture Window API
//! (`capCreateCaptureWindowA/W`, `capGetDriverDescriptionA/W`).

use crate::misc::quartz::abi::{write_ansi_z, write_wide_z};
use crate::strings::{from_ansi, from_wide};
use crate::types::*;
use crate::user32::class::{RegisterClassExW, WNDCLASSEX};
use crate::user32::defproc::DefWindowProcW;
use crate::user32::window::CreateWindowExW;
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex, Once};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

const WM_USER: u32 = 0x0400;
const WM_CAP_START: u32 = WM_USER;
const WM_CAP_UNICODE_START: u32 = WM_USER + 100;

const WM_CAP_GET_USER_DATA: u32 = WM_CAP_START + 8;
const WM_CAP_SET_USER_DATA: u32 = WM_CAP_START + 9;
const WM_CAP_DRIVER_CONNECT: u32 = WM_CAP_START + 10;
const WM_CAP_DRIVER_DISCONNECT: u32 = WM_CAP_START + 11;
const WM_CAP_DRIVER_GET_NAMEA: u32 = WM_CAP_START + 12;
const WM_CAP_DRIVER_GET_VERSIONA: u32 = WM_CAP_START + 13;
const WM_CAP_DRIVER_GET_CAPS: u32 = WM_CAP_START + 14;
const WM_CAP_FILE_SET_CAPTURE_FILEA: u32 = WM_CAP_START + 20;
const WM_CAP_FILE_GET_CAPTURE_FILEA: u32 = WM_CAP_START + 21;
const WM_CAP_GET_VIDEOFORMAT: u32 = WM_CAP_START + 44;
const WM_CAP_SET_VIDEOFORMAT: u32 = WM_CAP_START + 45;
const WM_CAP_SET_PREVIEW: u32 = WM_CAP_START + 50;
const WM_CAP_SET_PREVIEWRATE: u32 = WM_CAP_START + 52;
const WM_CAP_SET_SCALE: u32 = WM_CAP_START + 53;
const WM_CAP_GET_STATUS: u32 = WM_CAP_START + 54;
const WM_CAP_GRAB_FRAME: u32 = WM_CAP_START + 60;

const WM_CAP_DRIVER_GET_NAMEW: u32 = WM_CAP_UNICODE_START + 12;
const WM_CAP_DRIVER_GET_VERSIONW: u32 = WM_CAP_UNICODE_START + 13;
const WM_CAP_FILE_SET_CAPTURE_FILEW: u32 = WM_CAP_UNICODE_START + 20;
const WM_CAP_FILE_GET_CAPTURE_FILEW: u32 = WM_CAP_UNICODE_START + 21;

struct CapWindowState {
    connected_driver: Option<u16>,
    user_data: isize,
    capture_file: String,
    preview: bool,
    preview_rate_ms: u32,
    scale: bool,
    video_format: Vec<u8>,
}

impl Default for CapWindowState {
    fn default() -> Self {
        // Default 320x240 24-bpp BITMAPINFOHEADER (40 bytes)
        let mut bmi = vec![0u8; 40];
        bmi[0..4].copy_from_slice(&40u32.to_le_bytes());
        bmi[4..8].copy_from_slice(&320i32.to_le_bytes());
        bmi[8..12].copy_from_slice(&240i32.to_le_bytes());
        bmi[12..14].copy_from_slice(&1u16.to_le_bytes());
        bmi[14..16].copy_from_slice(&24u16.to_le_bytes());
        bmi[20..24].copy_from_slice(&(320u32 * 240 * 3).to_le_bytes());
        Self {
            connected_driver: None,
            user_data: 0,
            capture_file: String::from("C:\\CAPTURE.AVI"),
            preview: false,
            preview_rate_ms: 0,
            scale: false,
            video_format: bmi,
        }
    }
}

static CAP_WINDOWS: LazyLock<Mutex<HashMap<usize, CapWindowState>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

unsafe extern "win64" fn avicap_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: usize,
    lparam: isize,
) -> isize {
    let key = hwnd as usize;
    match msg {
        WM_CAP_GET_USER_DATA => CAP_WINDOWS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&key)
            .map(|s| s.user_data)
            .unwrap_or(0),
        WM_CAP_SET_USER_DATA => {
            CAP_WINDOWS
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .entry(key)
                .or_default()
                .user_data = lparam;
            TRUE as isize
        }
        WM_CAP_DRIVER_CONNECT => {
            // No hardware VFW capture device installed -> honestly return FALSE.
            let _ = wparam;
            FALSE as isize
        }
        WM_CAP_DRIVER_DISCONNECT => {
            if let Some(st) = CAP_WINDOWS
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get_mut(&key)
            {
                st.connected_driver = None;
            }
            TRUE as isize
        }
        WM_CAP_DRIVER_GET_NAMEA | WM_CAP_DRIVER_GET_VERSIONA => {
            if lparam != 0 && wparam > 0 {
                write_ansi_z(lparam as *mut u8, wparam, "");
            }
            FALSE as isize
        }
        WM_CAP_DRIVER_GET_NAMEW | WM_CAP_DRIVER_GET_VERSIONW => {
            if lparam != 0 && wparam > 0 {
                write_wide_z(lparam as *mut u16, wparam, "");
            }
            FALSE as isize
        }
        WM_CAP_DRIVER_GET_CAPS | WM_CAP_GET_STATUS => {
            if lparam != 0 && wparam > 0 {
                std::ptr::write_bytes(lparam as *mut u8, 0, wparam);
            }
            let connected = CAP_WINDOWS
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&key)
                .is_some_and(|s| s.connected_driver.is_some());
            if connected { TRUE as isize } else { FALSE as isize }
        }
        WM_CAP_FILE_SET_CAPTURE_FILEA => {
            if lparam == 0 {
                return FALSE as isize;
            }
            let s = from_ansi(lparam as LPCSTR);
            CAP_WINDOWS
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .entry(key)
                .or_default()
                .capture_file = s;
            TRUE as isize
        }
        WM_CAP_FILE_SET_CAPTURE_FILEW => {
            if lparam == 0 {
                return FALSE as isize;
            }
            let s = from_wide(lparam as LPCWSTR);
            CAP_WINDOWS
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .entry(key)
                .or_default()
                .capture_file = s;
            TRUE as isize
        }
        WM_CAP_FILE_GET_CAPTURE_FILEA => {
            if lparam == 0 || wparam == 0 {
                return FALSE as isize;
            }
            let s = CAP_WINDOWS
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .entry(key)
                .or_default()
                .capture_file
                .clone();
            write_ansi_z(lparam as *mut u8, wparam, &s);
            TRUE as isize
        }
        WM_CAP_FILE_GET_CAPTURE_FILEW => {
            if lparam == 0 || wparam == 0 {
                return FALSE as isize;
            }
            let s = CAP_WINDOWS
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .entry(key)
                .or_default()
                .capture_file
                .clone();
            write_wide_z(lparam as *mut u16, wparam, &s);
            TRUE as isize
        }
        WM_CAP_GET_VIDEOFORMAT => {
            let fmt = CAP_WINDOWS
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .entry(key)
                .or_default()
                .video_format
                .clone();
            if lparam == 0 {
                return fmt.len() as isize;
            }
            let copy_len = fmt.len().min(wparam);
            if copy_len > 0 {
                std::ptr::copy_nonoverlapping(fmt.as_ptr(), lparam as *mut u8, copy_len);
            }
            copy_len as isize
        }
        WM_CAP_SET_VIDEOFORMAT => {
            if lparam == 0 || wparam < 40 {
                return FALSE as isize;
            }
            let mut buf = vec![0u8; wparam.min(4096)];
            std::ptr::copy_nonoverlapping(lparam as *const u8, buf.as_mut_ptr(), buf.len());
            CAP_WINDOWS
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .entry(key)
                .or_default()
                .video_format = buf;
            TRUE as isize
        }
        WM_CAP_SET_PREVIEW => {
            CAP_WINDOWS
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .entry(key)
                .or_default()
                .preview = wparam != 0;
            TRUE as isize
        }
        WM_CAP_SET_PREVIEWRATE => {
            CAP_WINDOWS
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .entry(key)
                .or_default()
                .preview_rate_ms = wparam as u32;
            TRUE as isize
        }
        WM_CAP_SET_SCALE => {
            CAP_WINDOWS
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .entry(key)
                .or_default()
                .scale = wparam != 0;
            TRUE as isize
        }
        WM_CAP_GRAB_FRAME => FALSE as isize,
        0x0082 /* WM_NCDESTROY */ => {
            CAP_WINDOWS
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&key);
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

fn ensure_avicap_class() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| unsafe {
        let wp = avicap_wndproc as *const () as usize;
        crate::register_native_va(wp as u64, wp);
        let cname: Vec<u16> = "avicap_capture_class\0".encode_utf16().collect();
        let wc = WNDCLASSEX {
            cb_size: std::mem::size_of::<WNDCLASSEX>() as u32,
            style: 0,
            wndproc: wp,
            cls_extra: 0,
            wnd_extra: 0,
            instance: 0,
            icon: 0,
            cursor: 0,
            background: 16,
            menu_name: 0,
            class_name: cname.as_ptr() as usize,
            icon_sm: 0,
        };
        let _ = RegisterClassExW(&wc);
    });
}

pub unsafe extern "win64" fn capCreateCaptureWindowW(
    lpsz_window_name: LPCWSTR,
    dw_style: u32,
    x: i32,
    y: i32,
    n_width: i32,
    n_height: i32,
    hwnd_parent: HWND,
    n_id: i32,
) -> HWND {
    ensure_avicap_class();
    let cname: Vec<u16> = "avicap_capture_class\0".encode_utf16().collect();
    let hwnd = CreateWindowExW(
        0,
        cname.as_ptr(),
        lpsz_window_name,
        dw_style,
        x,
        y,
        n_width,
        n_height,
        hwnd_parent,
        n_id as isize as usize,
        std::ptr::null_mut(),
        std::ptr::null_mut(),
    );
    if !hwnd.is_null() {
        CAP_WINDOWS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(hwnd as usize, CapWindowState::default());
    }
    hwnd
}

pub unsafe extern "win64" fn capCreateCaptureWindowA(
    lpsz_window_name: LPCSTR,
    dw_style: u32,
    x: i32,
    y: i32,
    n_width: i32,
    n_height: i32,
    hwnd_parent: HWND,
    n_id: i32,
) -> HWND {
    if lpsz_window_name.is_null() {
        capCreateCaptureWindowW(
            std::ptr::null(),
            dw_style,
            x,
            y,
            n_width,
            n_height,
            hwnd_parent,
            n_id,
        )
    } else {
        let s = from_ansi(lpsz_window_name);
        let w: Vec<u16> = s.encode_utf16().chain(std::iter::once(0)).collect();
        capCreateCaptureWindowW(
            w.as_ptr(),
            dw_style,
            x,
            y,
            n_width,
            n_height,
            hwnd_parent,
            n_id,
        )
    }
}

pub unsafe extern "win64" fn capGetDriverDescriptionW(
    _w_driver_index: u16,
    lpsz_name: LPWSTR,
    cb_name: i32,
    lpsz_ver: LPWSTR,
    cb_ver: i32,
) -> BOOL {
    if !lpsz_name.is_null() && cb_name > 0 {
        std::ptr::write_unaligned(lpsz_name, 0);
    }
    if !lpsz_ver.is_null() && cb_ver > 0 {
        std::ptr::write_unaligned(lpsz_ver, 0);
    }
    // No hardware VFW capture driver is installed; return FALSE honestly.
    FALSE
}

pub unsafe extern "win64" fn capGetDriverDescriptionA(
    _w_driver_index: u16,
    lpsz_name: LPSTR,
    cb_name: i32,
    lpsz_ver: LPSTR,
    cb_ver: i32,
) -> BOOL {
    if !lpsz_name.is_null() && cb_name > 0 {
        std::ptr::write_unaligned(lpsz_name, 0);
    }
    if !lpsz_ver.is_null() && cb_ver > 0 {
        std::ptr::write_unaligned(lpsz_ver, 0);
    }
    FALSE
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capture_driver_description_honestly_empty() {
        unsafe {
            let mut name_a = [b'X'; 32];
            let mut ver_a = [b'Y'; 32];
            assert_eq!(
                capGetDriverDescriptionA(0, name_a.as_mut_ptr(), 32, ver_a.as_mut_ptr(), 32),
                FALSE
            );
            assert_eq!(name_a[0], 0);
            assert_eq!(ver_a[0], 0);

            let mut name_w = [0x0041u16; 32];
            let mut ver_w = [0x0042u16; 32];
            assert_eq!(
                capGetDriverDescriptionW(0, name_w.as_mut_ptr(), 32, ver_w.as_mut_ptr(), 32),
                FALSE
            );
            assert_eq!(name_w[0], 0);
            assert_eq!(ver_w[0], 0);
        }
    }

    #[test]
    fn capture_window_messages_work() {
        unsafe {
            // Exercise capture window message handling directly via avicap_wndproc.
            let fake_hwnd = 0xCAFE_1234usize as HWND;
            assert_eq!(avicap_wndproc(fake_hwnd, WM_CAP_SET_USER_DATA, 0, 0x1337), TRUE as isize);
            assert_eq!(avicap_wndproc(fake_hwnd, WM_CAP_GET_USER_DATA, 0, 0), 0x1337);
            assert_eq!(avicap_wndproc(fake_hwnd, WM_CAP_DRIVER_CONNECT, 0, 0), FALSE as isize);

            let file_a = b"C:\\test_cap.avi\0";
            assert_eq!(
                avicap_wndproc(fake_hwnd, WM_CAP_FILE_SET_CAPTURE_FILEA, 0, file_a.as_ptr() as isize),
                TRUE as isize
            );
            let mut out_a = [0u8; 64];
            assert_eq!(
                avicap_wndproc(fake_hwnd, WM_CAP_FILE_GET_CAPTURE_FILEA, 64, out_a.as_mut_ptr() as isize),
                TRUE as isize
            );
            assert_eq!(from_ansi(out_a.as_ptr()), "C:\\test_cap.avi");

            let fmt_sz = avicap_wndproc(fake_hwnd, WM_CAP_GET_VIDEOFORMAT, 0, 0);
            assert_eq!(fmt_sz, 40);

            // Cleanup state
            CAP_WINDOWS
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&(fake_hwnd as usize));
        }
    }

    #[test]
    fn exports_present_in_avicap32_table() {
        let dlls = crate::misc::dlls();
        let dll = dlls.iter().find(|d| d.name == "avicap32.dll").expect("avicap32.dll missing");
        for name in [
            "capCreateCaptureWindowA",
            "capCreateCaptureWindowW",
            "capGetDriverDescriptionA",
            "capGetDriverDescriptionW",
        ] {
            assert!(dll.exports.iter().any(|e| e.name == name), "missing avicap32 export {name}");
        }
    }
}
