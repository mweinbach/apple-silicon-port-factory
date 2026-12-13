//! Guest-owned SID data and Win32 error translation. Adapted from Wine
//! 12.0-rc2 dlls/{advapi32,kernelbase,sechost}/security.c and include/winnt.h.
//! Copyright 1999, 2000 Juergen Schmied, 2003 CodeWeavers Inc. (Ulrich Czekalla),
//! 2006 Robert Reif. SPDX-License-Identifier: LGPL-2.1-or-later

use super::{
    build_sid, err, parse_string_sid, read_sid_bytes, ERROR_INSUFFICIENT_BUFFER,
    ERROR_INVALID_PARAMETER, ERROR_INVALID_SID, ERROR_SUCCESS,
};
use crate::ntdll as nt;
use crate::types::{BOOL, FALSE, LPCSTR, LPCWSTR, LPSTR, LPWSTR, NTSTATUS, TRUE};
use crate::{heap, strings, teb};
use std::ffi::c_void;
use std::ptr::{self, null_mut};

const ERROR_NON_DOMAIN_SID: u32 = 1258;
const ERROR_NOT_ENOUGH_MEMORY: u32 = 8;

fn win32(status: NTSTATUS) -> BOOL {
    if status == nt::STATUS_SUCCESS {
        TRUE
    } else {
        err(nt::ntstatus_to_win32(status as u32), FALSE)
    }
}

#[allow(clippy::too_many_arguments)]
// Darwin packs adjacent DWORDs after argument 8. Preserve the guest's
// 8-byte stack slots for subauthorities 6 and 7 so the output pointer
// remains in slot 11. Only the low byte of the count register is defined.
pub unsafe extern "win64" fn AllocateAndInitializeSid(
    auth: *const u8,
    sub_count: u32,
    a: u32,
    b: u32,
    c: u32,
    d: u32,
    e: u32,
    f: u32,
    g: u64,
    h: u64,
    out: *mut *mut c_void,
) -> BOOL {
    if auth.is_null() || out.is_null() {
        return err(ERROR_INVALID_PARAMETER, FALSE);
    }
    win32(nt::RtlAllocateAndInitializeSid(
        auth, sub_count, a, b, c, d, e, f, g, h, out,
    ))
}

pub unsafe extern "win64" fn FreeSid(sid: *mut c_void) -> *mut c_void {
    nt::RtlFreeSid(sid);
    null_mut()
}

pub unsafe extern "win64" fn GetLengthSid(sid: *const u8) -> u32 {
    nt::RtlLengthSid(sid)
}

pub unsafe extern "win64" fn GetSidLengthRequired(count: u8) -> u32 {
    nt::RtlLengthRequiredSid(count.into())
}

pub unsafe extern "win64" fn GetSidIdentifierAuthority(sid: *mut u8) -> *mut u8 {
    nt::RtlIdentifierAuthoritySid(sid)
}

pub unsafe extern "win64" fn GetSidSubAuthorityCount(sid: *mut u8) -> *mut u8 {
    nt::RtlSubAuthorityCountSid(sid)
}

pub unsafe extern "win64" fn GetSidSubAuthority(sid: *mut u8, index: u32) -> *mut u32 {
    nt::RtlSubAuthoritySid(sid, index)
}

pub unsafe extern "win64" fn IsValidSid(sid: *const u8) -> BOOL {
    nt::RtlValidSid(sid).into()
}

pub unsafe extern "win64" fn InitializeSid(sid: *mut u8, authority: *const u8, count: u8) -> BOOL {
    win32(nt::RtlInitializeSid(sid, authority, count))
}

pub unsafe extern "win64" fn EqualSid(a: *const u8, b: *const u8) -> BOOL {
    let equal = nt::RtlEqualSid(a, b);
    teb::set_last_error(ERROR_SUCCESS);
    equal
}

pub unsafe extern "win64" fn EqualPrefixSid(a: *const u8, b: *const u8) -> BOOL {
    nt::RtlEqualPrefixSid(a, b)
}

pub unsafe extern "win64" fn CopySid(size: u32, dst: *mut u8, src: *const u8) -> BOOL {
    win32(nt::RtlCopySid(size, dst, src))
}

pub unsafe extern "win64" fn MapGenericMask(mask: *mut u32, mapping: *const u32) {
    nt::RtlMapGenericMask(mask, mapping)
}

pub unsafe extern "win64" fn AreAllAccessesGranted(granted: u32, desired: u32) -> BOOL {
    nt::RtlAreAllAccessesGranted(granted, desired).into()
}

pub unsafe extern "win64" fn AreAnyAccessesGranted(granted: u32, desired: u32) -> BOOL {
    nt::RtlAreAnyAccessesGranted(granted, desired).into()
}

// WELL_KNOWN_SID_TYPE values with a fixed SID in Wine's WellKnownSids
// table. These values describe data and confer no rights on the caller.
fn fixed_sid(kind: u32) -> Option<Vec<u8>> {
    Some(match kind {
        0..=2 => build_sid(kind as u8, &[0]),
        3..=6 => build_sid(3, &[kind - 3]),
        7 => build_sid(5, &[]),
        8..=11 => build_sid(5, &[kind - 7]),
        12..=20 => build_sid(5, &[kind - 6]),
        21 => build_sid(5, &[5, 0, 0]),
        22..=24 => build_sid(5, &[kind - 4]),
        25 => build_sid(5, &[32]),
        26..=34 => build_sid(5, &[32, 544 + (kind - 26)]),
        35..=37 => build_sid(5, &[32, 554 + (kind - 35)]),
        51 => build_sid(5, &[64, 10]),
        52 => build_sid(5, &[64, 21]),
        53 => build_sid(5, &[64, 14]),
        54 => build_sid(5, &[15]),
        55 => build_sid(5, &[1000]),
        56..=61 => build_sid(5, &[32, 557 + (kind - 56)]),
        66..=69 => build_sid(16, &[(kind - 65) * 0x1000]),
        71 => build_sid(3, &[4]),
        84 => build_sid(15, &[2, 1]),
        _ => return None,
    })
}

// The remaining supported kinds append a RID to a supplied domain.
fn relative_id(kind: u32) -> Option<u32> {
    match kind {
        38..=40 => Some(500 + (kind - 38)),
        41..=49 => Some(512 + (kind - 41)),
        50 => Some(553),
        _ => None,
    }
}

pub unsafe extern "win64" fn CreateWellKnownSid(
    kind: u32,
    domain: *const u8,
    out: *mut u8,
    size: *mut u32,
) -> BOOL {
    if size.is_null() || (!domain.is_null() && IsValidSid(domain) == FALSE) {
        return err(ERROR_INVALID_PARAMETER, FALSE);
    }
    let data = if let Some(sid) = fixed_sid(kind) {
        sid
    } else {
        let Some(rid) = relative_id(kind) else {
            return err(ERROR_INVALID_PARAMETER, FALSE);
        };
        let Ok(mut sid) = read_sid_bytes(domain) else {
            return err(ERROR_INVALID_PARAMETER, FALSE);
        };
        if sid[1] >= 15 {
            return err(ERROR_INVALID_PARAMETER, FALSE);
        }
        sid[1] += 1;
        sid.extend_from_slice(&rid.to_le_bytes());
        sid
    };
    if size.read_unaligned() < data.len() as u32 {
        size.write_unaligned(data.len() as u32);
        return err(ERROR_INSUFFICIENT_BUFFER, FALSE);
    }
    if out.is_null() {
        return err(ERROR_INVALID_PARAMETER, FALSE);
    }
    ptr::copy_nonoverlapping(data.as_ptr(), out, data.len());
    size.write_unaligned(data.len() as u32);
    TRUE
}

pub unsafe extern "win64" fn IsWellKnownSid(sid: *const u8, kind: u32) -> BOOL {
    fixed_sid(kind).map_or(FALSE, |data| EqualSid(sid, data.as_ptr()))
}

pub unsafe extern "win64" fn GetWindowsAccountDomainSid(
    sid: *const u8,
    domain: *mut u8,
    size: *mut u32,
) -> BOOL {
    if IsValidSid(sid) == FALSE {
        return err(ERROR_INVALID_SID, FALSE);
    }
    if size.is_null() {
        return err(ERROR_INVALID_PARAMETER, FALSE);
    }
    let Ok(data) = read_sid_bytes(sid) else {
        return err(ERROR_INVALID_SID, FALSE);
    };
    if data[1] < 4 {
        return err(ERROR_INVALID_SID, FALSE);
    }
    let required = GetSidLengthRequired(4);
    let cap = size.read_unaligned();
    size.write_unaligned(required);
    if domain.is_null() {
        return err(ERROR_INVALID_PARAMETER, FALSE);
    }
    if cap < required {
        return err(ERROR_INSUFFICIENT_BUFFER, FALSE);
    }
    nt::RtlInitializeSid(domain, [0, 0, 0, 0, 0, 5].as_ptr(), 4);
    ptr::copy_nonoverlapping(data.as_ptr().add(8), domain.add(8), 16);
    TRUE
}

pub unsafe extern "win64" fn EqualDomainSid(a: *const u8, b: *const u8, out: *mut BOOL) -> BOOL {
    if IsValidSid(a) == FALSE || IsValidSid(b) == FALSE {
        return err(ERROR_INVALID_SID, FALSE);
    }
    if out.is_null() {
        return err(ERROR_INVALID_PARAMETER, FALSE);
    }
    let mut first = [0u8; 24];
    let mut second = [0u8; 24];
    let mut size = 24;
    let equal = if GetWindowsAccountDomainSid(a, first.as_mut_ptr(), &mut size) != FALSE
        && GetWindowsAccountDomainSid(b, second.as_mut_ptr(), &mut size) != FALSE
    {
        first == second
    } else {
        let is_nt = |s: *const u8| {
            s.add(1).read() != 0
                && s.add(2).cast::<[u8; 6]>().read_unaligned() == [0, 0, 0, 0, 0, 5]
        };
        if !is_nt(a)
            || !is_nt(b)
            || (a.add(8).cast::<u32>().read_unaligned() != 32
                && b.add(8).cast::<u32>().read_unaligned() != 32)
        {
            return err(ERROR_NON_DOMAIN_SID, FALSE);
        }
        nt::RtlEqualSid(a, b) != FALSE
    };
    out.write_unaligned(equal as BOOL);
    teb::set_last_error(ERROR_SUCCESS);
    TRUE
}

fn string_sid(text: &str) -> Option<Vec<u8>> {
    let text = text.trim_start_matches(' ');
    if text.len() == 2 {
        // SDDL aliases for fixed SIDs. Domain-relative aliases require
        // a local machine SID and cannot be guessed from the user SID.
        const ALIASES: &[(&str, u32)] = &[
            ("WD", 1),
            ("CO", 3),
            ("CG", 4),
            ("OW", 71),
            ("NU", 9),
            ("IU", 11),
            ("SU", 12),
            ("AN", 13),
            ("ED", 15),
            ("PS", 16),
            ("AU", 17),
            ("RC", 18),
            ("SY", 22),
            ("LS", 23),
            ("NS", 24),
            ("BA", 26),
            ("BU", 27),
            ("BG", 28),
            ("PU", 29),
            ("AO", 30),
            ("SO", 31),
            ("PO", 32),
            ("BO", 33),
            ("RE", 34),
            ("RU", 35),
            ("RD", 36),
            ("NO", 37),
            ("LW", 66),
            ("ME", 67),
            ("HI", 68),
            ("SI", 69),
            ("AC", 84),
        ];
        return ALIASES
            .iter()
            .find(|(name, _)| text.eq_ignore_ascii_case(name))
            .and_then(|&(_, kind)| fixed_sid(kind));
    }
    let sid = parse_string_sid(text)?;
    (sid[1] != 0 && sid[2..4] == [0, 0]).then_some(sid)
}

unsafe fn parse_into_heap(text: Option<String>, out: *mut *mut c_void) -> BOOL {
    let Some(text) = text else {
        return err(ERROR_INVALID_PARAMETER, FALSE);
    };
    if out.is_null() {
        return err(ERROR_INVALID_PARAMETER, FALSE);
    }
    let Some(data) = string_sid(&text) else {
        return err(ERROR_INVALID_SID, FALSE);
    };
    let p = heap::alloc(data.len(), false);
    if p.is_null() {
        return err(ERROR_NOT_ENOUGH_MEMORY, FALSE);
    }
    ptr::copy_nonoverlapping(data.as_ptr(), p.cast(), data.len());
    out.write_unaligned(p);
    TRUE
}

pub unsafe extern "win64" fn ConvertStringSidToSidA(text: LPCSTR, out: *mut *mut c_void) -> BOOL {
    parse_into_heap(strings::from_ansi_opt(text), out)
}

pub unsafe extern "win64" fn ConvertStringSidToSidW(text: LPCWSTR, out: *mut *mut c_void) -> BOOL {
    parse_into_heap(strings::from_wide_opt(text), out)
}

pub unsafe extern "win64" fn ConvertSidToStringSidW(sid: *const u8, out: *mut LPWSTR) -> BOOL {
    if out.is_null() {
        return err(ERROR_INVALID_PARAMETER, FALSE);
    }
    if IsValidSid(sid) == FALSE || sid.add(2).cast::<u16>().read_unaligned() != 0 {
        return err(ERROR_INVALID_SID, FALSE);
    }
    let mut wide = nt::UNICODE_STRING {
        len: 0,
        max: 0,
        buf: null_mut(),
    };
    let status = nt::RtlConvertSidToUnicodeString(&mut wide, sid, 1);
    if status != nt::STATUS_SUCCESS {
        return win32(status);
    }
    out.write_unaligned(wide.buf);
    TRUE
}

pub unsafe extern "win64" fn ConvertSidToStringSidA(sid: *const u8, out: *mut LPSTR) -> BOOL {
    if out.is_null() {
        return err(ERROR_INVALID_PARAMETER, FALSE);
    }
    let mut wide = null_mut();
    if ConvertSidToStringSidW(sid, &mut wide) == FALSE {
        return FALSE;
    }
    let text = strings::from_wide(wide);
    heap::free(wide.cast());
    let p = heap::alloc(text.len() + 1, false).cast::<u8>();
    if p.is_null() {
        return err(ERROR_NOT_ENOUGH_MEMORY, FALSE);
    }
    ptr::copy_nonoverlapping(text.as_ptr(), p, text.len());
    p.add(text.len()).write(0);
    out.write_unaligned(p);
    TRUE
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null;

    #[test]
    fn sid_stack_slots_ignore_undefined_high_bits_in_guest_arguments() {
        unsafe {
            let mut result = [0xcdu8; 10];
            let slot = result.as_mut_ptr().add(1).cast::<*mut c_void>();
            assert_eq!(
                AllocateAndInitializeSid(
                    [0, 0, 0, 0, 0, 5].as_ptr(),
                    0xdead_be08,
                    1,
                    2,
                    3,
                    4,
                    5,
                    6,
                    0xaaaa_bbbb_1122_3344,
                    0xcccc_dddd_5566_7788,
                    slot
                ),
                TRUE
            );
            let sid = slot.read_unaligned().cast::<u8>();
            assert_eq!(GetLengthSid(sid), 40);
            assert_eq!(GetSidSubAuthority(sid, 6).read_unaligned(), 0x1122_3344);
            assert_eq!(GetSidSubAuthority(sid, 7).read_unaligned(), 0x5566_7788);
            assert_eq!((result[0], result[9]), (0xcd, 0xcd));
            assert!(FreeSid(sid.cast()).is_null());
        }
    }

    #[test]
    fn sid_string_roundtrip_reflects_authority_and_all_subauthorities() {
        unsafe {
            for (input, numeric) in [
                ("wd", "S-1-1-0"),
                ("BU", "S-1-5-32-545"),
                ("ME", "S-1-16-8192"),
                ("S-1-0x1234-1-4294967295", "S-1-4660-1-4294967295"),
            ] {
                let mut sid = null_mut();
                let mut out = null_mut();
                assert_eq!(
                    ConvertStringSidToSidW(strings::to_wide_z(input).as_ptr(), &mut sid),
                    TRUE
                );
                assert_eq!(ConvertSidToStringSidA(sid.cast(), &mut out), TRUE);
                assert_eq!(strings::from_ansi(out), numeric);
                let mut copy = null_mut();
                assert_eq!(ConvertStringSidToSidA(out, &mut copy), TRUE);
                assert_eq!(EqualSid(sid.cast(), copy.cast()), TRUE);
                assert!(heap::free(out.cast()));
                assert!(heap::free(sid));
                assert!(heap::free(copy));
            }
            let mut out = null_mut();
            for bad in ["S-1-5", "S-2-5-32", "S-1-5-32-", "S-1-5-4294967296", "ZZ"] {
                assert_eq!(
                    ConvertStringSidToSidW(strings::to_wide_z(bad).as_ptr(), &mut out),
                    FALSE
                );
                assert_eq!(teb::last_error(), ERROR_INVALID_SID);
                assert!(out.is_null());
            }
        }
    }

    #[test]
    fn well_known_domains_and_builtin_sid_probes_are_bounded() {
        unsafe {
            let mut size = 0;
            assert_eq!(CreateWellKnownSid(26, null(), null_mut(), &mut size), FALSE);
            assert_eq!(teb::last_error(), ERROR_INSUFFICIENT_BUFFER);
            assert_eq!(size, 16);
            let mut raw = [0xcdu8; 30];
            let p = raw.as_mut_ptr().add(1);
            assert_eq!(CreateWellKnownSid(26, null(), p, &mut size), TRUE);
            assert_eq!(IsWellKnownSid(p, 26), TRUE);
            assert_eq!(IsWellKnownSid(p, 27), FALSE);
            assert_eq!(GetSidSubAuthority(p, 1).read_unaligned(), 544);
            assert_eq!(raw[17], 0xcd);
            let domain = build_sid(5, &[21, 1234, 5678, 9012]);
            size = 28;
            assert_eq!(CreateWellKnownSid(42, domain.as_ptr(), p, &mut size), TRUE);
            assert_eq!(GetSidSubAuthority(p, 4).read_unaligned(), 513);
            assert_eq!((raw[0], raw[29]), (0xcd, 0xcd));
            let mut extracted = [0u8; 24];
            size = 23;
            assert_eq!(
                GetWindowsAccountDomainSid(p, extracted.as_mut_ptr(), &mut size),
                FALSE
            );
            assert_eq!(teb::last_error(), ERROR_INSUFFICIENT_BUFFER);
            assert_eq!(size, 24);
            assert_eq!(
                GetWindowsAccountDomainSid(p, extracted.as_mut_ptr(), &mut size),
                TRUE
            );
            assert_eq!(&extracted[..], &domain);
            let mut same = -1;
            assert_eq!(EqualDomainSid(p, domain.as_ptr(), &mut same), TRUE);
            assert_eq!(same, TRUE);
            assert_eq!(CopySid(16, extracted.as_mut_ptr(), p), FALSE);
            assert_eq!(teb::last_error(), ERROR_INSUFFICIENT_BUFFER);
        }
    }
}
