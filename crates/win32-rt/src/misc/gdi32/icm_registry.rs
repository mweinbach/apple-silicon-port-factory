//! Legacy UpdateICMRegKey dispatch from wingdi.h. The two matcher commands
//! use a DWORD pointer as their string parameter. QUERYMATCH passes a
//! DEVMODE structure instead of a filename.

use super::*;
use crate::kernel32::string::{decode_cp_to_utf16_strict, resolve_cp};
use crate::misc::mscms;
use crate::teb::set_last_error;
use crate::user32::guest;
use std::ptr::null;

unsafe fn device_name(input: *const u8, ansi: bool) -> Option<String> {
    let offset = if ansi { 36 } else { 68 };
    if !guest::valid(input as usize, offset + 2, false)
        || (input.add(offset).cast::<u16>().read_unaligned() as usize) < offset + 2
    {
        return None;
    }
    let units: Vec<u16> = if ansi {
        let bytes = input.cast::<[u8; 32]>().read_unaligned();
        let len = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
        decode_cp_to_utf16_strict(resolve_cp(0), &bytes[..len], false).ok()?
    } else {
        let bytes = input.cast::<[u16; 32]>().read_unaligned();
        let len = bytes.iter().position(|&w| w == 0).unwrap_or(bytes.len());
        bytes[..len].to_vec()
    };
    String::from_utf16(&units).ok().filter(|s| !s.is_empty())
}

fn bad_input() -> BOOL {
    set_last_error(err::ERROR_INVALID_PARAMETER);
    FALSE
}

unsafe fn update(reserved: u32, id: *const u8, file: *const u8, command: u32, ansi: bool) -> BOOL {
    if reserved != 0 || !(1..=7).contains(&command) {
        return bad_input();
    }
    if command == 7 {
        let Some(device) = device_name(file, ansi) else {
            return bad_input();
        };
        return mscms::device_has_profile(&device) as BOOL;
    }
    let cmm = if matches!(command, 5 | 6) {
        if !guest::valid(id as usize, 4, false) {
            return bad_input();
        }
        let value = id.cast::<u32>().read_unaligned();
        if command == 6 {
            return mscms::UnregisterCMMW(null(), value);
        }
        value
    } else {
        0
    };
    let Some(wide) = wmf::terminated_wide(file, ansi, 1).filter(|v| v.len() > 1) else {
        return bad_input();
    };
    if command == 5 {
        return mscms::RegisterCMMW(null(), cmm, wide.as_ptr());
    }
    let Ok(profile) = String::from_utf16(&wide[..wide.len() - 1]) else {
        return bad_input();
    };
    mscms::update_legacy(&profile, command)
}

pub unsafe extern "win64" fn UpdateICMRegKeyA(
    reserved: u32,
    id: LPCSTR,
    name: LPCSTR,
    command: u32,
) -> BOOL {
    update(reserved, id, name, command, true)
}

pub unsafe extern "win64" fn UpdateICMRegKeyW(
    reserved: u32,
    id: LPCWSTR,
    name: LPCWSTR,
    command: u32,
) -> BOOL {
    update(reserved, id.cast(), name.cast(), command, false)
}

pub use self::UpdateICMRegKeyA as UpdateICMRegKey;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_profile_registration_is_visible_to_icm_and_preserves_file() {
        unsafe {
            let alias = b"sRGB2014.icc\0".as_ptr();
            let wide = crate::strings::to_wide_z("sRGB2014.icc");
            let was_present = UpdateICMRegKey(0, null(), alias, 3);
            assert_eq!(UpdateICMRegKeyA(1, null(), alias, 1), FALSE);
            assert_eq!(UpdateICMRegKeyW(0, null(), null(), 7), FALSE);
            assert_eq!(UpdateICMRegKey(0, null(), alias, 1), TRUE);
            assert_eq!(UpdateICMRegKeyW(0, null(), wide.as_ptr(), 3), TRUE);
            assert_eq!(UpdateICMRegKey(0, null(), alias, 4), TRUE);
            assert_eq!(UpdateICMRegKeyW(0, null(), wide.as_ptr(), 2), TRUE);
            assert_eq!(UpdateICMRegKey(0, null(), alias, 3), FALSE);
            assert!(mscms::load_profile_bytes_from_path("sRGB2014.icc").is_some());
            if was_present != FALSE {
                assert_eq!(UpdateICMRegKey(0, null(), alias, 1), TRUE);
            }
            let mut dm = [0u8; 220];
            dm[..7].copy_from_slice(b"DISPLAY");
            dm[36..38].copy_from_slice(&156u16.to_le_bytes());
            assert_eq!(UpdateICMRegKey(0, null(), dm.as_ptr(), 7), TRUE);
            dm[0] = b'?';
            assert_eq!(UpdateICMRegKey(0, null(), dm.as_ptr(), 7), FALSE);
            let odd = b".CM08".as_ptr().add(1);
            assert_eq!(
                UpdateICMRegKeyA(0, odd, b"C:\\Windows\\System32\\test.icm\0".as_ptr(), 5),
                TRUE
            );
            assert_eq!(UpdateICMRegKeyW(0, odd.cast(), null(), 6), TRUE);
            assert_eq!(UpdateICMRegKeyA(0, odd, null(), 6), FALSE);
        }
    }
}
