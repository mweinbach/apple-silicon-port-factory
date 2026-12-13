//! SID, LUID and generic mask data operations. No host accounts, tokens or
//! permissions are changed. Adapted from Wine 12.0-rc2 dlls/ntdll/sec.c.
//! Copyright 1996-1998 Marcus Meissner, 2003 CodeWeavers Inc. (Ulrich Czekalla).
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::{
    RtlAnsiStringToUnicodeString, ANSI_STRING, STATUS_BUFFER_TOO_SMALL, STATUS_INVALID_PARAMETER,
    STATUS_NO_MEMORY, STATUS_SUCCESS, UNICODE_STRING,
};
use crate::{
    heap,
    types::{BOOL, NTSTATUS},
};
use std::ffi::c_void;
use std::fmt::Write;
use std::ptr;

const STATUS_INVALID_SID: NTSTATUS = 0xc000_0078u32 as i32;
const MAX_SUBAUTHORITIES: u8 = 15;

pub unsafe extern "win64" fn RtlLengthRequiredSid(count: u32) -> u32 {
    8u32.wrapping_add(count.wrapping_mul(4))
}

pub unsafe extern "win64" fn RtlLengthSid(sid: *const u8) -> u32 {
    if sid.is_null() {
        return 0;
    }
    RtlLengthRequiredSid(sid.add(1).read().into())
}

pub unsafe extern "win64" fn RtlIdentifierAuthoritySid(sid: *mut u8) -> *mut u8 {
    sid.wrapping_add(2)
}

pub unsafe extern "win64" fn RtlSubAuthorityCountSid(sid: *mut u8) -> *mut u8 {
    sid.wrapping_add(1)
}

pub unsafe extern "win64" fn RtlSubAuthoritySid(sid: *mut u8, index: u32) -> *mut u32 {
    sid.wrapping_add(8 + index as usize * 4).cast()
}

// RtlValidSid is explicitly protected against inaccessible guest pointers
// in Wine. Only revision and count take part in structural validation.
fn sid_count(sid: *const u8) -> Option<u8> {
    let mut prefix = [0; 2];
    (crate::crash::safe_read(sid as u64, &mut prefix)
        && prefix[0] == 1
        && prefix[1] <= MAX_SUBAUTHORITIES)
        .then_some(prefix[1])
}

pub unsafe extern "win64" fn RtlValidSid(sid: *const u8) -> u8 {
    sid_count(sid).is_some() as u8
}

pub unsafe extern "win64" fn RtlInitializeSid(
    sid: *mut u8,
    authority: *const u8,
    count: u8,
) -> NTSTATUS {
    if count > MAX_SUBAUTHORITIES || sid.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    if !authority.is_null() {
        ptr::copy(authority, sid.add(2), 6);
    }
    sid.write(1);
    sid.add(1).write(count);
    sid.add(8).write_bytes(0, count as usize * 4);
    STATUS_SUCCESS
}

#[allow(clippy::too_many_arguments)]
// Darwin packs adjacent DWORDs after argument 8. Preserve the guest's
// 8-byte stack slots for subauthorities 6 and 7 so the output pointer
// remains in slot 11. Only the low byte of the count register is defined.
pub unsafe extern "win64" fn RtlAllocateAndInitializeSid(
    authority: *const u8,
    raw_count: u32,
    a: u32,
    b: u32,
    c: u32,
    d: u32,
    e: u32,
    f: u32,
    g: u64,
    h: u64,
    result: *mut *mut c_void,
) -> NTSTATUS {
    let count = raw_count as u8;
    if count > 8 {
        return STATUS_INVALID_SID;
    }
    if result.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let sid = heap::alloc(RtlLengthRequiredSid(count.into()) as usize, true).cast::<u8>();
    if sid.is_null() {
        return STATUS_NO_MEMORY;
    }
    RtlInitializeSid(sid, authority, count);
    for (i, value) in [a, b, c, d, e, f, g as u32, h as u32]
        .into_iter()
        .take(count as usize)
        .enumerate()
    {
        RtlSubAuthoritySid(sid, i as u32).write_unaligned(value);
    }
    result.write_unaligned(sid.cast());
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn RtlFreeSid(sid: *mut c_void) -> u32 {
    if !sid.is_null() {
        heap::free(sid);
    }
    0
}

pub unsafe extern "win64" fn RtlCopySid(len: u32, dst: *mut u8, src: *const u8) -> NTSTATUS {
    let Some(count) = sid_count(src) else {
        return STATUS_INVALID_SID;
    };
    let bytes = RtlLengthRequiredSid(count.into());
    if len < bytes {
        return STATUS_BUFFER_TOO_SMALL;
    }
    if dst.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    ptr::copy(src, dst, bytes as usize);
    STATUS_SUCCESS
}

unsafe fn compare_sid(a: *const u8, b: *const u8, prefix: bool) -> BOOL {
    let Some(count) = sid_count(a) else {
        return 0;
    };
    if sid_count(b) != Some(count) {
        return 0;
    }
    // A prefix comparison omits the last RID, but still requires equal counts.
    let size =
        RtlLengthRequiredSid(count.into()) as usize - if prefix && count != 0 { 4 } else { 0 };
    let mut left = [0u8; 68];
    let mut right = [0u8; 68];
    (crate::crash::safe_read(a as u64, &mut left[..size])
        && crate::crash::safe_read(b as u64, &mut right[..size])
        && left[..size] == right[..size]) as BOOL
}

pub unsafe extern "win64" fn RtlEqualSid(a: *const u8, b: *const u8) -> BOOL {
    compare_sid(a, b, false)
}

pub unsafe extern "win64" fn RtlEqualPrefixSid(a: *const u8, b: *const u8) -> BOOL {
    compare_sid(a, b, true)
}

pub unsafe extern "win64" fn RtlConvertSidToUnicodeString(
    string: *mut UNICODE_STRING,
    sid: *const u8,
    allocate: u8,
) -> NTSTATUS {
    if string.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let Some(count) = sid_count(sid) else {
        return STATUS_INVALID_SID;
    };
    let mut data = [0; 68];
    let bytes = RtlLengthRequiredSid(count.into()) as usize;
    if !crate::crash::safe_read(sid as u64, &mut data[..bytes]) {
        return STATUS_INVALID_SID;
    }
    // IdentifierAuthority is big-endian. SubAuthority entries are DWORDs.
    let authority = u32::from_be_bytes(data[4..8].try_into().unwrap());
    let mut text = format!("S-1-{authority}");
    for word in data[8..bytes].chunks_exact(4) {
        let _ = write!(text, "-{}", u32::from_le_bytes(word.try_into().unwrap()));
    }
    let ansi = ANSI_STRING {
        len: text.len() as u16,
        max: text.len() as u16,
        buf: text.as_mut_ptr(),
    };
    RtlAnsiStringToUnicodeString(string, &ansi, allocate)
}

pub unsafe extern "win64" fn RtlCopyLuid(dst: *mut u64, src: *const u64) {
    if !src.is_null() && !dst.is_null() {
        dst.write_unaligned(src.read_unaligned());
    }
}

pub unsafe extern "win64" fn RtlEqualLuid(a: *const u64, b: *const u64) -> u8 {
    (!a.is_null() && !b.is_null() && a.read_unaligned() == b.read_unaligned()) as u8
}

pub unsafe extern "win64" fn RtlCopyLuidAndAttributesArray(
    count: u32,
    src: *const u8,
    dst: *mut u8,
) {
    // LUID_AND_ATTRIBUTES contains three 32-bit words, including on Win64.
    if count != 0 && !dst.is_null() && !src.is_null() {
        ptr::copy(src, dst, count as usize * 12);
    }
}

pub unsafe extern "win64" fn RtlAreAllAccessesGranted(granted: u32, desired: u32) -> u8 {
    (granted & desired == desired) as u8
}

pub unsafe extern "win64" fn RtlAreAnyAccessesGranted(granted: u32, desired: u32) -> u8 {
    (granted & desired != 0) as u8
}

pub unsafe extern "win64" fn RtlMapGenericMask(mask: *mut u32, mapping: *const u32) {
    if mask.is_null() || mapping.is_null() {
        return;
    }
    let mut bits = mask.read_unaligned();
    for i in 0..4 {
        if bits & (0x8000_0000 >> i) != 0 {
            bits |= mapping.add(i).read_unaligned();
        }
    }
    mask.write_unaligned(bits & 0x0fff_ffff);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null_mut;

    #[test]
    fn sid_initialization_and_copying_use_exact_sizes_and_live_field_pointers() {
        unsafe {
            let authority = [0, 0, 0, 0, 0, 5];
            let mut raw = [0xcdu8; 18];
            let sid = raw.as_mut_ptr().add(1);
            assert_eq!(
                RtlInitializeSid(sid, authority.as_ptr(), 16),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(raw, [0xcd; 18]);
            assert_eq!(RtlInitializeSid(sid, authority.as_ptr(), 2), STATUS_SUCCESS);
            assert_eq!(RtlLengthSid(sid), 16);
            assert_eq!(RtlValidSid(sid), 1);
            assert_eq!(RtlValidSid(1usize as *const u8), 0);
            assert_eq!(RtlIdentifierAuthoritySid(sid), sid.add(2));
            assert_eq!(RtlSubAuthorityCountSid(sid).read(), 2);
            assert_eq!(RtlSubAuthoritySid(sid, 1).read_unaligned(), 0);
            RtlSubAuthoritySid(sid, 0).write_unaligned(32);
            RtlSubAuthoritySid(sid, 1).write_unaligned(545);
            let mut copy = [0xaau8; 16];
            assert_eq!(
                RtlCopySid(15, copy.as_mut_ptr(), sid),
                STATUS_BUFFER_TOO_SMALL
            );
            assert_eq!(copy, [0xaa; 16]);
            assert_eq!(RtlCopySid(16, copy.as_mut_ptr(), sid), STATUS_SUCCESS);
            assert_eq!(RtlEqualSid(sid, copy.as_ptr()), 1);
            RtlSubAuthoritySid(sid, 1).write_unaligned(546);
            assert_eq!(RtlEqualSid(sid, copy.as_ptr()), 0);
            assert_eq!(RtlEqualPrefixSid(sid, copy.as_ptr()), 1);
            assert_eq!((raw[0], raw[17]), (0xcd, 0xcd));
        }
    }

    #[test]
    fn native_sid_string_allocation_and_short_output() {
        unsafe {
            let auth = [0, 0, 0, 0, 0, 5];
            let mut p = null_mut();
            assert_eq!(
                RtlAllocateAndInitializeSid(auth.as_ptr(), 9, 32, 545, 0, 0, 0, 0, 0, 0, &mut p),
                STATUS_INVALID_SID
            );
            assert!(p.is_null());
            assert_eq!(
                RtlAllocateAndInitializeSid(auth.as_ptr(), 2, 32, 545, 0, 0, 0, 0, 0, 0, &mut p),
                STATUS_SUCCESS
            );
            let mut s = UNICODE_STRING {
                len: 0,
                max: 2,
                buf: null_mut(),
            };
            assert_eq!(
                RtlConvertSidToUnicodeString(&mut s, p.cast(), 0),
                super::super::STATUS_BUFFER_OVERFLOW
            );
            assert_eq!(s.len, 24);
            assert_eq!(
                RtlConvertSidToUnicodeString(&mut s, p.cast(), 1),
                STATUS_SUCCESS
            );
            assert_eq!(crate::strings::from_wide(s.buf), "S-1-5-32-545");
            super::super::RtlFreeUnicodeString(&mut s);
            assert_eq!(RtlFreeSid(p), 0);
        }
    }

    #[test]
    fn generic_bits_are_replaced_and_luid_arrays_have_twelve_byte_stride() {
        unsafe {
            let mut bytes = [0xcdu8; 26];
            let dst = bytes.as_mut_ptr().add(1);
            let mask = dst.cast::<u32>();
            mask.write_unaligned(0xa000_0080);
            RtlMapGenericMask(mask, [1, 2, 4, 7].as_ptr());
            assert_eq!(mask.read_unaligned(), 0x85);
            assert_eq!(RtlAreAnyAccessesGranted(0x85, 3), 1);
            assert_eq!(RtlAreAllAccessesGranted(0x85, 3), 0);
            assert_eq!(RtlAreAllAccessesGranted(0, 0), 1);
            assert_eq!(RtlAreAnyAccessesGranted(0, 0), 0);
            let values = [1u32, 2, 4, 8, 16, 32];
            RtlCopyLuidAndAttributesArray(2, values.as_ptr().cast(), dst);
            assert_eq!(dst.cast::<[u32; 6]>().read_unaligned(), values);
            assert_eq!(RtlEqualLuid(dst.cast(), dst.add(12).cast()), 0);
            RtlCopyLuid(dst.cast(), dst.add(12).cast());
            assert_eq!(RtlEqualLuid(dst.cast(), dst.add(12).cast()), 1);
            assert_eq!((bytes[0], bytes[25]), (0xcd, 0xcd));
        }
    }
}
