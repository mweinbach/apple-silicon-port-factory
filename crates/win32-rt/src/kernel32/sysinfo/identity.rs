//! Pending computer names follow Wine 12.0-rc2 dlls/kernelbase/registry.c
//! (Marcus Meissner, Matthew Becker, Sylvain St-Germain, Alexandre
//! Julliard, Dmitry Timoshkov, Nikolay Sivov). Firmware probes follow
//! dlls/kernel32/process.c (Alexandre Julliard). LGPL-2.1-or-later.
//! All settings are confined to the guest. GetComputerName continues
//! to expose the configured active name for this boot.

use crate::advapi32 as reg;
use crate::kernel32::guest;
use crate::strings::to_wide_z;
use crate::types::{err, BOOL, HANDLE, TRUE};
use std::ptr::null_mut;

const TCPIP: &str = r"System\CurrentControlSet\Services\Tcpip\Parameters";
const COMPUTER: &str = r"System\CurrentControlSet\Control\ComputerName\ComputerName";

unsafe fn save(path: &str, field: &str, value: &[u16]) -> Result<(), u32> {
    let mut key = null_mut();
    let code = reg::RegCreateKeyExW(
        0x8000_0002usize as HANDLE,
        to_wide_z(path).as_ptr(),
        0,
        null_mut(),
        0,
        2,
        null_mut(),
        &mut key,
        null_mut(),
    );
    if code != 0 {
        return Err(code);
    }
    let bytes: Vec<_> = value
        .iter()
        .copied()
        .chain([0])
        .flat_map(u16::to_le_bytes)
        .collect();
    let result = reg::RegSetValueExW(
        key,
        to_wide_z(field).as_ptr(),
        0,
        1,
        bytes.as_ptr(),
        bytes.len() as u32,
    );
    reg::RegCloseKey(key);
    if result != 0 {
        return Err(result);
    }
    Ok(())
}

fn valid_label(label: &[u16]) -> bool {
    !label.is_empty()
        && label.len() <= 63
        && label[0] != 45
        && label.last() != Some(&45)
        && label.iter().all(|&u| {
            u8::try_from(u).is_ok_and(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        })
}

unsafe fn update(format: u32, name: *const u8, wide: bool) -> Result<(), u32> {
    if !matches!(format,0..=2|4..=6) {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let text = guest::text(name, wide, 32768)?;
    match format {
        2 | 6 => {
            if text.len() > 253 || (!text.is_empty() && !text.split(|u| *u == 46).all(valid_label))
            {
                return Err(err::ERROR_INVALID_NAME);
            }
            return save(TCPIP, "Domain", &text);
        }
        1 | 5 if !valid_label(&text) => return Err(err::ERROR_INVALID_NAME),
        0 | 4
            if text.is_empty()
                || text.len() > 15
                || text.first() == Some(&32)
                || text.last() == Some(&32)
                || text.iter().any(|&u| {
                    u < 32 || u8::try_from(u).is_ok_and(|b| b"\"/\\[]:;|=,+*?<>.".contains(&b))
                }) =>
        {
            return Err(err::ERROR_INVALID_NAME)
        }
        _ => {}
    }
    let netbios: Vec<u16> = text
        .iter()
        .take(super::MAX_COMPUTERNAME_LENGTH)
        .map(|&u| u16::from(super::netbios_char(u)))
        .collect();
    if matches!(format, 1 | 5) {
        save(TCPIP, "Hostname", &text)?;
    }
    save(COMPUTER, "ComputerName", &netbios)
}

pub unsafe extern "win64" fn SetComputerNameExW(format: u32, name: *const u16) -> BOOL {
    match update(format, name.cast(), true) {
        Ok(()) => TRUE,
        Err(e) => guest::fail(e),
    }
}

pub unsafe extern "win64" fn SetComputerNameExA(format: u32, name: *const u8) -> BOOL {
    match update(format, name, false) {
        Ok(()) => TRUE,
        Err(e) => guest::fail(e),
    }
}

pub unsafe extern "win64" fn SetComputerNameA(name: *const u8) -> BOOL {
    SetComputerNameExA(4, name)
}

pub unsafe extern "win64" fn SetComputerNameW(name: *const u16) -> BOOL {
    SetComputerNameExW(4, name)
}

// Windows callers probe firmware mode using an empty name and the null
// GUID. The guest reports FirmwareTypeUnknown and has no UEFI variable
// store. No operation may read or modify the host's firmware settings.
unsafe fn firmware(name: *const u8, guid: *const u8, wide: bool, data: *const u8, n: u32) -> BOOL {
    if name.is_null() || guid.is_null() || (n != 0 && data.is_null()) {
        return guest::fail(err::ERROR_INVALID_PARAMETER);
    }
    if let Err(e) = guest::text(name, wide, 32768).and_then(|_| guest::text(guid, wide, 32768)) {
        return guest::fail(e);
    }
    let mut ty = 0;
    if super::GetFirmwareType(&mut ty) == 0 {
        return 0;
    }
    guest::fail(if ty == 2 {
        err::ERROR_NOT_SUPPORTED
    } else {
        err::ERROR_INVALID_FUNCTION
    })
}

pub unsafe extern "win64" fn GetFirmwareEnvironmentVariableA(
    name: *const u8,
    guid: *const u8,
    data: *mut u8,
    n: u32,
) -> u32 {
    firmware(name, guid, false, data, n) as u32
}
pub unsafe extern "win64" fn GetFirmwareEnvironmentVariableW(
    name: *const u16,
    guid: *const u16,
    data: *mut u8,
    n: u32,
) -> u32 {
    firmware(name.cast(), guid.cast(), true, data, n) as u32
}
pub unsafe extern "win64" fn SetFirmwareEnvironmentVariableA(
    name: *const u8,
    guid: *const u8,
    data: *const u8,
    n: u32,
) -> BOOL {
    firmware(name, guid, false, data, n)
}
pub unsafe extern "win64" fn SetFirmwareEnvironmentVariableW(
    name: *const u16,
    guid: *const u16,
    data: *const u8,
    n: u32,
) -> BOOL {
    firmware(name.cast(), guid.cast(), true, data, n)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_and_no_firmware_probe() {
        assert!(valid_label(&[65; 63]));
        assert!(!valid_label(&[65; 64]));
        assert!(!valid_label(&[45, 65]));
        unsafe {
            assert_eq!(SetComputerNameA(b"1234567890123456\0".as_ptr()), 0);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_NAME);
            assert_eq!(SetComputerNameExW(7, to_wide_z("app.example").as_ptr()), 0);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(SetComputerNameExA(6, b"test..example\0".as_ptr()), 0);
            let mut b = [0xcc; 4];
            let null_id = to_wide_z("{00000000-0000-0000-0000-000000000000}");
            assert_eq!(
                GetFirmwareEnvironmentVariableW([0].as_ptr(), null_id.as_ptr(), b.as_mut_ptr(), 4),
                0
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_FUNCTION);
            assert_eq!(b, [0xcc; 4]);
        }
    }
}
