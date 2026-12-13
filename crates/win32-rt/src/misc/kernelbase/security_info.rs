//! Caller-owned descriptor metadata only. These APIs neither open a
//! securable object nor change a token. Wine 12.0-rc2 kernelbase.spec
//! lists the names as stubs. The prototypes and control bits come from
//! securitybaseapi.h, winnt.h and the Windows SDK SECURITY_INFORMATION
//! access-right table. Cross-checks for the two newer Windows 10 flags
//! use the published QuerySecurityAccessMask conformance cases in Wine
//! MR 12648 (Nithishvelan M, LGPL-2.1-or-later).

use crate::kernel32::memory::{guest_io_accessible, read_guest_io_bytes, write_guest_io_bytes};
use crate::types::err;

const SE_RM_CONTROL_VALID: u16 = 0x4000;
const ERROR_UNKNOWN_REVISION: u32 = 1305;

unsafe fn capture<const N: usize>(ptr: *const u8) -> Result<[u8; N], u32> {
    if ptr.is_null() {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let mut bytes = [0u8; N];
    if !guest_io_accessible(ptr as usize, N, false) || read_guest_io_bytes(ptr, &mut bytes).is_err()
    {
        return Err(err::ERROR_NOACCESS);
    }
    Ok(bytes)
}

unsafe fn publish(ptr: *mut u8, bytes: &[u8]) -> u32 {
    if ptr.is_null() {
        err::ERROR_INVALID_PARAMETER
    } else if !guest_io_accessible(ptr as usize, bytes.len(), true)
        || write_guest_io_bytes(ptr, bytes).is_err()
    {
        err::ERROR_NOACCESS
    } else {
        err::ERROR_SUCCESS
    }
}

// SECURITY_DESCRIPTOR and SECURITY_DESCRIPTOR_RELATIVE share the same
// four-byte header. The resource manager never needs the trailing offsets
// or pointers to SIDs and ACLs.
unsafe fn header(sd: *const u8) -> Result<(u8, u16), u32> {
    let [revision, byte, lo, hi] = capture(sd)?;
    if revision != 1 {
        return Err(ERROR_UNKNOWN_REVISION);
    }
    Ok((byte, u16::from_le_bytes([lo, hi])))
}

pub unsafe extern "win64" fn GetSecurityDescriptorRMControl(sd: *const u8, value: *mut u8) -> u32 {
    match header(sd) {
        Err(error) => error,
        Ok((_, control)) if control & SE_RM_CONTROL_VALID == 0 => err::ERROR_INVALID_DATA,
        Ok((byte, _)) => publish(value, &[byte]),
    }
}

pub unsafe extern "win64" fn SetSecurityDescriptorRMControl(sd: *mut u8, value: *const u8) -> u32 {
    let control = match header(sd) {
        Err(error) => return error,
        Ok((_, control)) => control,
    };
    // A pointer to zero sets a valid zero. Only a null pointer clears it.
    let (byte, control) = if value.is_null() {
        (0, control & !SE_RM_CONTROL_VALID)
    } else {
        match capture(value) {
            Err(error) => return error,
            Ok([byte]) => (byte, control | SE_RM_CONTROL_VALID),
        }
    };
    let [lo, hi] = control.to_le_bytes();
    publish(sd.wrapping_add(1), &[byte, lo, hi])
}

const READ_CONTROL: u32 = 0x0002_0000;
const WRITE_DAC: u32 = 0x0004_0000;
const WRITE_OWNER: u32 = 0x0008_0000;
const ACCESS_SYSTEM_SECURITY: u32 = 0x0100_0000;

// A projection of SECURITY_INFORMATION to required rights. An ACL
// inheritance modifier has no independent query right.
const ACCESS: &[(u32, u32, u32)] = &[
    (0x0000_0001, READ_CONTROL, WRITE_OWNER), // owner
    (0x0000_0002, READ_CONTROL, WRITE_OWNER), // group
    (0x0000_0004, READ_CONTROL, WRITE_DAC),   // DACL
    (0x0000_0008, ACCESS_SYSTEM_SECURITY, ACCESS_SYSTEM_SECURITY), // SACL
    (0x0000_0010, READ_CONTROL, WRITE_OWNER), // mandatory label
    (0x0000_0020, READ_CONTROL, WRITE_DAC),   // resource attributes
    (0x0000_0040, READ_CONTROL, ACCESS_SYSTEM_SECURITY), // policy scope
    (0x0000_0080, READ_CONTROL, WRITE_DAC),   // process trust label
    (0x0000_0100, READ_CONTROL, WRITE_DAC),   // access filter
    (
        0x0001_0000,
        READ_CONTROL | ACCESS_SYSTEM_SECURITY,
        WRITE_OWNER | WRITE_DAC | ACCESS_SYSTEM_SECURITY,
    ), // backup
    (0xa000_0000, 0, WRITE_DAC),              // protected or unprotected DACL
    (0x5000_0000, 0, ACCESS_SYSTEM_SECURITY), // protected or unprotected SACL
];

unsafe fn access_mask(information: u32, out: *mut u32, set: bool) {
    let mut rights = 0;
    for &(flags, query, assign) in ACCESS {
        if information & flags != 0 {
            rights |= if set { assign } else { query };
        }
    }
    let status = publish(out.cast(), &rights.to_le_bytes());
    if status != err::ERROR_SUCCESS {
        crate::teb::set_last_error(status);
    }
}

pub unsafe extern "win64" fn QuerySecurityAccessMask(information: u32, out: *mut u32) {
    access_mask(information, out, false);
}

pub unsafe extern "win64" fn SetSecurityAccessMask(information: u32, out: *mut u32) {
    access_mask(information, out, true);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{lookup, teb};
    use std::ptr::{null, null_mut};

    #[test]
    fn rm_control_round_trip_distinguishes_zero_and_absence() {
        let get: unsafe extern "win64" fn(*const u8, *mut u8) -> u32 =
            GetSecurityDescriptorRMControl;
        let set: unsafe extern "win64" fn(*mut u8, *const u8) -> u32 =
            SetSecurityDescriptorRMControl;
        assert!(lookup("kernelbase.dll", "GetSecurityDescriptorRMControl").is_some());
        assert!(lookup("kernelbase.dll", "SetSecurityDescriptorRMControl").is_some());
        unsafe {
            for flags in [0x1004u16, 0x9004] {
                let mut raw = [0xadu8; 42];
                let sd = raw.as_mut_ptr().add(1);
                sd.write(1);
                sd.add(2).cast::<u16>().write_unaligned(flags);
                let before = raw;
                let mut byte = 0xab;
                teb::set_last_error(0x7856);
                assert_eq!(get(sd, &mut byte), err::ERROR_INVALID_DATA);
                assert_eq!(byte, 0xab);
                assert_eq!(set(sd, usize::MAX as *const u8), err::ERROR_NOACCESS);
                assert_eq!(raw, before);
                for value in [0u8, 0x55, 0xff] {
                    assert_eq!(set(sd, &value), 0);
                    assert_eq!(sd.add(1).read(), value);
                    assert_eq!(sd.add(2).cast::<u16>().read_unaligned(), flags | 0x4000);
                    assert_eq!(get(sd, &mut byte), 0);
                    assert_eq!(byte, value);
                }
                assert_eq!(set(sd, null()), 0);
                assert_eq!(sd.add(1).read(), 0);
                assert_eq!(sd.add(2).cast::<u16>().read_unaligned(), flags);
                assert_eq!(get(sd, &mut byte), err::ERROR_INVALID_DATA);
                assert_eq!(teb::last_error(), 0x7856);
                assert_eq!(&raw[5..], &before[5..]);
                assert_eq!(raw[0], 0xad);
                sd.write(2);
                assert_eq!(get(sd, &mut byte), ERROR_UNKNOWN_REVISION);
                assert_eq!(set(sd, &byte), ERROR_UNKNOWN_REVISION);
            }
        }
    }

    #[test]
    fn access_masks_combine_rights_and_leave_padding_alone() {
        let query: unsafe extern "win64" fn(u32, *mut u32) = QuerySecurityAccessMask;
        let assign: unsafe extern "win64" fn(u32, *mut u32) = SetSecurityAccessMask;
        assert!(lookup("kernelbase.dll", "QuerySecurityAccessMask").is_some());
        assert!(lookup("kernelbase.dll", "SetSecurityAccessMask").is_some());
        let mut bytes = [0x31u8; 6];
        unsafe {
            let result = bytes.as_mut_ptr().add(1).cast::<u32>();
            teb::set_last_error(0x6543);
            for (flags, read, write) in [
                (0, 0, 0),
                (0x13, READ_CONTROL, WRITE_OWNER),
                (0x1a4, READ_CONTROL, WRITE_DAC),
                (0x40, READ_CONTROL, ACCESS_SYSTEM_SECURITY),
                (0x08, ACCESS_SYSTEM_SECURITY, ACCESS_SYSTEM_SECURITY),
                (0x0001_0000, 0x1020000, 0x10c0000),
                (0x0000_000f, 0x1020000, 0x10c0000),
                (0x8000_0000, 0, WRITE_DAC),
                (0x1000_0000, 0, ACCESS_SYSTEM_SECURITY),
                (0x0000_8000, 0, 0),
            ] {
                query(flags, result);
                assert_eq!(result.read_unaligned(), read);
                assign(flags, result);
                assert_eq!(result.read_unaligned(), write);
                assert_eq!((bytes[0], bytes[5]), (0x31, 0x31));
                assert_eq!(teb::last_error(), 0x6543);
            }
            query(0, null_mut());
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assign(0, usize::MAX as *mut u32);
            assert_eq!(teb::last_error(), err::ERROR_NOACCESS);
        }
    }
}
