//! AMD64 sechost!CredParseUserNameWithType, 16299.15 RVA 151e0/21f60
//! and 26100.863 RVA 5e430. Only ordinary UTF-16 names are supported.
//! The two UNICODE_STRINGs borrow slices of the caller's original buffer.

use crate::kernel32::guest;
use crate::ntdll::{STATUS_ACCESS_VIOLATION, STATUS_NOT_SUPPORTED, STATUS_SUCCESS, UNICODE_STRING};
use crate::types::{err, LPWSTR, NTSTATUS};

const INVALID_ACCOUNT_NAME: NTSTATUS = 0xc0000062u32 as i32;

// RtlInitUnicodeString (26100.863 caa80) also clears the padding DWORD.
fn descriptor(buffer: LPWSTR, units: usize) -> [u8; 16] {
    let mut bytes = [0; 16];
    if !buffer.is_null() {
        let len = (2 * units) as u16;
        bytes[..2].copy_from_slice(&len.to_le_bytes());
        bytes[2..4].copy_from_slice(&(len + 2).to_le_bytes());
        bytes[8..].copy_from_slice(&(buffer as usize).to_le_bytes());
    }
    bytes
}

pub unsafe extern "win64" fn CredParseUserNameWithType(
    input: LPWSTR,
    user: *mut UNICODE_STRING,
    domain: *mut UNICODE_STRING,
    kind: *mut u32,
) -> NTSTATUS {
    let name = match guest::wide(input, 514) {
        Ok(name) => name,
        Err(err::ERROR_NOACCESS) => return STATUS_ACCESS_VIOLATION,
        Err(_) => return INVALID_ACCOUNT_NAME,
    };
    // The last backslash wins even if there is an '@' in the user.
    // A normal UPN stays whole and has a NULL domain descriptor.
    let split = name.iter().rposition(|&unit| unit == b'\\' as u16);
    let (start, ty) = match split {
        Some(i) => (i + 1, 2u32),
        None if name.contains(&(b'@' as u16)) => (0, 1),
        None if (1..=256).contains(&name.len()) => (0, 4),
        None => return INVALID_ACCOUNT_NAME,
    };
    if name[start..].starts_with(&[0x40, 0x40]) {
        // Serialized names require the separate CredUnmarshalCredentialW
        // path. Do not split or label them as ordinary names.
        return STATUS_NOT_SUPPORTED;
    }
    let separator = split.map(|i| input.wrapping_add(i));
    if !guest::writable(kind, 4)
        || (!user.is_null() && !guest::writable(user, 16))
        || (!domain.is_null() && !guest::writable(domain, 16))
        || separator.is_some_and(|p| !guest::writable(p, 2))
    {
        return STATUS_ACCESS_VIOLATION;
    }
    let u = descriptor(input.wrapping_add(start), name.len() - start);
    let d = split.map_or([0; 16], |i| descriptor(input, i));
    if separator.is_some_and(|p| guest::write(p, &[0; 2]).is_err())
        || (!user.is_null() && guest::write(user, &u).is_err())
        || (!domain.is_null() && guest::write(domain, &d).is_err())
        || guest::write(kind, &ty.to_le_bytes()).is_err()
    {
        return STATUS_ACCESS_VIOLATION;
    }
    // On ordinary text the internal format probe at 5e545 fails at
    // 23549..23553. The parser returns success but leaves that error set.
    crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
    STATUS_SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null_mut;

    #[test]
    fn split_is_in_place_and_preserves_utf16_units() {
        unsafe {
            let mut text = [0x41u16, 0x5c, 0xd800, 0];
            let mut user = [0xffu8; 16];
            let mut kind = 0;
            let input = text.as_mut_ptr();
            assert_eq!(
                CredParseUserNameWithType(input, user.as_mut_ptr().cast(), null_mut(), null_mut()),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(text[1], 0x5c);
            assert_eq!(user, [0xff; 16]);
            assert_eq!(
                CredParseUserNameWithType(input, user.as_mut_ptr().cast(), null_mut(), &mut kind),
                STATUS_SUCCESS
            );
            assert_eq!(kind, 2);
            assert_eq!(text, [0x41, 0, 0xd800, 0]);
            assert_eq!(&user[..8], &[2, 0, 4, 0, 0, 0, 0, 0]);
            assert_eq!(&user[8..], &(input.add(2) as usize).to_le_bytes());
        }
    }
}
