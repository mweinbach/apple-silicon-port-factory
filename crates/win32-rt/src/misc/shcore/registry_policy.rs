//! Modern shell registry helpers. The SDK's SRRF mode bits overlap
//! ADVAPI32's WOW64 view flags. Check the boot mode before calling into
//! the shared registry and pass only the RRF-compatible subset through.

use crate::advapi32 as reg;
use crate::misc::shell32::{accessible, checked_units};
use crate::types::{err::*, BOOL, FALSE, HANDLE, LPCVOID, LPCWSTR, LPVOID};

const HKCU: HANDLE = 0x8000_0001usize as HANDLE;
const HKLM: HANDLE = 0x8000_0002usize as HANDLE;
const RT_ANY: u32 = 0xffff;
const RM_MASK: u32 = 0x0007_0000;
const NOEXPAND: u32 = 0x1000_0000;
const ZEROONFAILURE: u32 = 0x2000_0000;
const NOVIRT: u32 = 0x4000_0000;
const UNSUPPORTED_TYPE: u32 = 1630;
const DATATYPE_MISMATCH: u32 = 1629;

unsafe fn validate_string(s: LPCWSTR) -> Result<(), u32> {
    if !s.is_null() && checked_units(s, 32768)?.len() == 32768 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    Ok(())
}

fn check_flags(flags: u32, boot: i32) -> Result<(), u32> {
    if flags & RT_ANY == 0 || flags & !(RT_ANY | RM_MASK | NOEXPAND | ZEROONFAILURE | NOVIRT) != 0 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let allowed = flags & RM_MASK;
    let mode = match boot {
        0 => 0x10000,
        1 => 0x20000,
        2 => 0x40000,
        _ => 0,
    };
    if allowed != 0 && allowed & mode == 0 {
        return Err(ERROR_FILE_NOT_FOUND);
    }
    Ok(())
}

fn accepts(flags: u32, ty: u32, bytes: u32) -> Result<(), u32> {
    let mask = flags & RT_ANY;
    if mask == RT_ANY {
        return Ok(());
    }
    let bit = match ty {
        0..=4 => 1 << ty,
        7 => 0x20,  // REG_MULTI_SZ
        11 => 0x40, // REG_QWORD
        _ => 0,
    };
    if bit & mask == 0 {
        return Err(UNSUPPORTED_TYPE);
    }
    if ty == 3 && ((mask == 0x18 && bytes != 4) || (mask == 0x48 && bytes != 8)) {
        return Err(DATATYPE_MISMATCH);
    }
    Ok(())
}

unsafe fn policy(flags: u32, sub: LPCWSTR, name: LPCWSTR) -> Result<(), u32> {
    validate_string(sub)?;
    validate_string(name)?;
    check_flags(flags, crate::user32::misc::GetSystemMetrics(67)) // SM_CLEANBOOT
}

pub(super) unsafe extern "win64" fn SHRegSetValue(
    key: HANDLE,
    sub: LPCWSTR,
    name: LPCWSTR,
    flags: u32,
    ty: u32,
    data: LPCVOID,
    bytes: u32,
) -> u32 {
    if let Err(error) = policy(flags, sub, name).and_then(|_| accepts(flags, ty, bytes)) {
        return error;
    }
    if bytes != 0 && !accessible(data.cast::<u8>(), bytes as usize, false) {
        return ERROR_NOACCESS;
    }
    // Validate everything before RegSetKeyValueW can create a new key.
    reg::RegSetKeyValueW(key, sub, name, ty, data, bytes)
}

pub unsafe extern "win64" fn SHRegGetValueFromHKCUHKLM(
    sub: LPCWSTR,
    name: LPCWSTR,
    flags: u32,
    ty: *mut u32,
    data: LPVOID,
    bytes: *mut u32,
) -> u32 {
    if !data.is_null() && bytes.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    if (!bytes.is_null() && !accessible(bytes, 1, true))
        || (!ty.is_null() && !accessible(ty, 1, true))
    {
        return ERROR_NOACCESS;
    }
    let cap = if data.is_null() {
        0
    } else {
        bytes.read_unaligned() as usize
    };
    if cap != 0 && !accessible(data.cast::<u8>(), cap, true) {
        return ERROR_NOACCESS;
    }

    // Do not erase the buffer on an intermediate HKCU miss. A type
    // mismatch or a short buffer in HKCU must not expose an HKLM value.
    let status = match policy(flags, sub, name) {
        Err(error) => error,
        Ok(()) if sub.is_null() => ERROR_INVALID_PARAMETER,
        Ok(()) => {
            let query = |root| {
                reg::RegGetValueW(
                    root,
                    sub,
                    name,
                    flags & (RT_ANY | NOEXPAND),
                    ty,
                    data,
                    bytes,
                )
            };
            match query(HKCU) {
                ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND => query(HKLM),
                status => status,
            }
        }
    };
    if status != ERROR_SUCCESS && flags & ZEROONFAILURE != 0 && cap != 0 {
        data.cast::<u8>().write_bytes(0, cap);
    }
    status
}

pub(super) unsafe extern "win64" fn SHRegGetBoolValueFromHKCUHKLM(
    sub: LPCWSTR,
    name: LPCWSTR,
    default: BOOL,
) -> BOOL {
    // Use the same HKCU-first conversion for REG_DWORD, one-byte binary
    // booleans and localized string buffers as the wide USKey helper.
    if sub.is_null() || validate_string(sub).is_err() || validate_string(name).is_err() {
        return default;
    }
    crate::misc::shlwapi::SHRegGetBoolUSValueW(sub, name, FALSE, default)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::to_wide_z;
    use std::ptr::{null, null_mut};

    struct Keys(Vec<u16>);
    impl Drop for Keys {
        fn drop(&mut self) {
            unsafe {
                for root in [HKCU, HKLM] {
                    reg::RegDeleteTreeW(root, self.0.as_ptr());
                }
            }
        }
    }

    #[test]
    fn user_policy_shadows_machine_even_on_short_or_mismatched_queries() {
        unsafe {
            let path = Keys(to_wide_z(&format!(
                r"Software\ShcorePolicyTest.{}",
                std::process::id()
            )));
            let key = path.0.as_ptr();
            let set = |root, flags, n: u32| {
                SHRegSetValue(root, key, null(), flags, 4, (&raw const n).cast(), 4)
            };
            let boolean = |fallback| SHRegGetBoolValueFromHKCUHKLM(key, null(), fallback);
            let mut storage = [0xcdu8; 18];
            let data = storage.as_mut_ptr().add(1);
            let ty = data.add(8).cast::<u32>();
            let len = ty.add(1);
            let query = |flags, cap| {
                len.write_unaligned(cap);
                SHRegGetValueFromHKCUHKLM(key, null(), flags, ty, data.cast(), len)
            };
            assert_eq!(set(HKLM, 0x10, 70), 0);
            assert_eq!(query(0x2001_0010, 8), 0);
            assert_eq!((ty.read_unaligned(), len.read_unaligned()), (4, 4));
            assert_eq!(data.cast::<u32>().read_unaligned(), 70);
            assert_eq!(&storage[5..9], &[0xcd; 4]);
            assert_eq!(boolean(0), 1);
            assert_eq!(set(HKCU, 0x02, 8), UNSUPPORTED_TYPE);
            assert_eq!(set(HKCU, 0x10, 0), 0);
            assert_eq!(boolean(1), 0);
            assert_eq!(query(0x10, 3), ERROR_MORE_DATA);
            assert_eq!(len.read_unaligned(), 4);
            assert_eq!(query(0x2000_0002, 6), UNSUPPORTED_TYPE);
            assert_eq!(&storage[1..7], &[0; 6]);
            assert_eq!(storage[0], 0xcd);
            assert_eq!(storage[7], 0xcd);
            assert_eq!(query(0, 4), ERROR_INVALID_PARAMETER);
            assert_eq!(set(HKCU, 0x10, 1234), 0);
            assert_eq!(query(0x10, 4), 0);
            assert_eq!(data.cast::<u32>().read_unaligned(), 1234);
            assert_eq!(storage[17], 0xcd);
            assert_eq!(
                SHRegGetValueFromHKCUHKLM(key, null(), RT_ANY, null_mut(), null_mut(), len),
                0
            );
            assert_eq!(len.read_unaligned(), 4);
        }
    }

    #[test]
    fn registry_mode_and_binary_size_constraints() {
        assert_eq!(check_flags(0x0002_0010, 0), Err(ERROR_FILE_NOT_FOUND));
        assert_eq!(check_flags(0x0006_0010, 2), Ok(()));
        assert_eq!(check_flags(0x0002_0010, 1), Ok(()));
        assert_eq!(check_flags(0x8000_0010, 0), Err(ERROR_INVALID_PARAMETER));
        assert_eq!(accepts(0x18, 3, 8), Err(DATATYPE_MISMATCH));
        assert_eq!(accepts(0x48, 3, 8), Ok(()));
        assert_eq!(accepts(0x20, 7, 2), Ok(()));
        assert_eq!(accepts(0x02, 4, 4), Err(UNSUPPORTED_TYPE));
        assert_eq!(accepts(RT_ANY, 99, 4), Ok(()));
    }
}
