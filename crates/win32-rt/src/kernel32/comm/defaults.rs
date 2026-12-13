//! COMMCONFIG defaults follow Wine 12.0-rc2 dlls/kernel32/comm.c
//! (Erik Bos, Marcus Meissner 1996) and dlls/serialui/confdlg.c
//! (Mike McCormack 2000, 2004). LGPL-2.1-or-later.
//! Store a DCB in the same guest registry read by Advapi32. A default
//! configuration is not evidence that a serial port is present.

use crate::advapi32 as reg;
use crate::kernel32::{guest, module};
use crate::strings::to_wide_z;
use crate::types::{err, BOOL, HANDLE, HWND, TRUE};
use std::ptr::null_mut;

const HKLM: HANDLE = 0x8000_0002usize as HANDLE;
const ERROR_BADKEY: u32 = 1010;
const REG_BINARY: u32 = 3;

fn port(name: &str) -> Result<String, u32> {
    let s = name.to_ascii_uppercase();
    match s.as_bytes() {
        [b'C', b'O', b'M', b'1'..=b'9'] => Ok(s),
        _ => Err(ERROR_BADKEY),
    }
}

unsafe fn ansi(name: *const u8) -> Result<String, u32> {
    let bytes = guest::ansi(name, 260)?;
    let s = std::str::from_utf8(&bytes).map_err(|_| ERROR_BADKEY)?;
    port(s)
}

unsafe fn wide(name: *const u16) -> Result<String, u32> {
    port(&String::from_utf16_lossy(&guest::wide(name, 260)?))
}

fn registry_path(name: &str) -> Vec<u16> {
    to_wide_z(&format!(
        r"System\CurrentControlSet\Services\Class\Ports\{name}"
    ))
}

unsafe fn read(name: &str) -> Result<[u8; 28], u32> {
    let mut dcb = [0; 28];
    let mut key = null_mut();
    let code = reg::RegOpenKeyExW(HKLM, registry_path(name).as_ptr(), 0, 1, &mut key);
    if code == err::ERROR_FILE_NOT_FOUND || code == err::ERROR_PATH_NOT_FOUND {
        // SerialUI's default for an unconfigured port is binary, 9600 8N1.
        dcb[0] = 28;
        dcb[4..8].copy_from_slice(&9600u32.to_le_bytes());
        dcb[8] = 1;
        dcb[18] = 8;
        return Ok(dcb);
    }
    if code != 0 {
        return Err(code);
    }
    let mut n = 28;
    let mut ty = 0;
    let code = reg::RegQueryValueExW(
        key,
        to_wide_z("DCB").as_ptr(),
        null_mut(),
        &mut ty,
        dcb.as_mut_ptr(),
        &mut n,
    );
    reg::RegCloseKey(key);
    if code != 0 || n != 28 || ty != REG_BINARY {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    Ok(dcb)
}

unsafe fn save(name: Result<String, u32>, config: *const u8, size: u32) -> BOOL {
    if config.is_null() || size < 52 {
        return guest::fail(err::ERROR_INVALID_PARAMETER);
    }
    let name = match name {
        Ok(n) => n,
        Err(e) => return guest::fail(e),
    };
    let dcb = match guest::read::<28>(config.wrapping_add(8)) {
        Ok(data) => data,
        Err(e) => return guest::fail(e),
    };
    let mut key = null_mut();
    let code = reg::RegCreateKeyExW(
        HKLM,
        registry_path(&name).as_ptr(),
        0,
        null_mut(),
        0,
        2,
        null_mut(),
        &mut key,
        null_mut(),
    );
    if code != 0 {
        return guest::fail(code);
    }
    let code = reg::RegSetValueExW(
        key,
        to_wide_z("DCB").as_ptr(),
        0,
        REG_BINARY,
        dcb.as_ptr(),
        28,
    );
    reg::RegCloseKey(key);
    if code != 0 {
        guest::fail(code)
    } else {
        TRUE
    }
}

pub unsafe extern "win64" fn GetDefaultCommConfigW(
    name: *const u16,
    config: *mut u8,
    size: *mut u32,
) -> BOOL {
    if name.is_null() {
        return guest::fail(err::ERROR_INVALID_PARAMETER);
    }
    super::serial::publish_config(config, size, || read(&wide(name)?))
}

pub unsafe extern "win64" fn GetDefaultCommConfigA(
    name: *const u8,
    config: *mut u8,
    size: *mut u32,
) -> BOOL {
    if name.is_null() {
        return guest::fail(err::ERROR_INVALID_PARAMETER);
    }
    super::serial::publish_config(config, size, || read(&ansi(name)?))
}

pub unsafe extern "win64" fn SetDefaultCommConfigW(
    name: *const u16,
    config: *const u8,
    size: u32,
) -> BOOL {
    save(wide(name), config, size)
}

pub unsafe extern "win64" fn SetDefaultCommConfigA(
    name: *const u8,
    config: *const u8,
    size: u32,
) -> BOOL {
    save(ansi(name), config, size)
}

// The optional property sheet is provided only by a guest SerialUI
// already loaded in this process. Do not load an arbitrary host library.
unsafe fn dialog(name: Result<String, u32>, window: HWND, config: *mut u8) -> BOOL {
    let name = match name {
        Ok(n) => to_wide_z(&n),
        Err(e) => return guest::fail(e),
    };
    if !window.is_null() && crate::user32::window::IsWindow(window) == 0 {
        return guest::fail(err::ERROR_INVALID_WINDOW_HANDLE);
    }
    if config.is_null() {
        return guest::fail(err::ERROR_INVALID_PARAMETER);
    }
    if !guest::writable(config, 52) {
        return guest::fail(err::ERROR_NOACCESS);
    }
    let ui = module::GetModuleHandleW(to_wide_z("serialui.dll").as_ptr());
    if ui.is_null() {
        return guest::fail(err::ERROR_MOD_NOT_FOUND);
    }
    let proc = module::GetProcAddress(ui, b"drvCommConfigDialogW\0".as_ptr()) as usize;
    if !crate::kernel32::threadpool::valid_callback(proc) {
        return guest::fail(err::ERROR_PROC_NOT_FOUND);
    }
    let result = crate::call_guest8(
        proc,
        name.as_ptr() as u64,
        window as u64,
        config as u64,
        0,
        0,
        0,
        0,
        0,
    ) as u32;
    if result != 0 {
        guest::fail(result)
    } else {
        TRUE
    }
}

pub unsafe extern "win64" fn CommConfigDialogW(
    name: *const u16,
    window: HWND,
    config: *mut u8,
) -> BOOL {
    dialog(wide(name), window, config)
}

pub unsafe extern "win64" fn CommConfigDialogA(
    name: *const u8,
    window: HWND,
    config: *mut u8,
) -> BOOL {
    dialog(ansi(name), window, config)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_registry_backed_and_unaligned() {
        unsafe {
            let mut buf = [0xcc; 54];
            let mut n = 51;
            let p = buf.as_mut_ptr().add(1);
            let name = b"com9\0".as_ptr();
            assert_eq!(GetDefaultCommConfigA(name, p, &mut n), 0);
            assert_eq!(n, 52);
            assert_eq!(buf, [0xcc; 54]);
            assert_eq!(GetDefaultCommConfigA(b"COM0\0".as_ptr(), p, &mut n), 0);
            assert_eq!(crate::teb::last_error(), ERROR_BADKEY);
            let mut h = null_mut();
            let path = registry_path("COM9");
            let existed = reg::RegOpenKeyExW(HKLM, path.as_ptr(), 0, 1, &mut h) == 0;
            if existed {
                reg::RegCloseKey(h);
            }
            assert_eq!(GetDefaultCommConfigA(name, p, &mut n), TRUE);
            let orig = buf;
            let expected = 57600u32.to_le_bytes();
            buf[13..17].copy_from_slice(&expected);
            assert_eq!(SetDefaultCommConfigA(name, p, 52), TRUE);
            let mut copy = [0xcc; 52];
            assert_eq!(
                GetDefaultCommConfigW(to_wide_z("COM9").as_ptr(), copy.as_mut_ptr(), &mut n),
                TRUE
            );
            if existed {
                assert_eq!(SetDefaultCommConfigA(name, orig.as_ptr().add(1), 52), TRUE);
            } else {
                assert_eq!(reg::RegDeleteKeyW(HKLM, path.as_ptr()), 0);
            }
            assert_eq!(&copy[12..16], &expected);
            assert_eq!((buf[0], buf[53], copy[36]), (0xcc, 0xcc, 1));
            assert_eq!(SetDefaultCommConfigA(name, p, 51), 0);
        }
    }
}
