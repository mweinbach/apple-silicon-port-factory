//! Anonymous OLE text helpers adapted from Wine 12.0-rc2
//! dlls/shell32/shellstring.c, Copyright 2000 Juergen Schmied.
//! SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! The type strings in shell32.spec describe both legacy ANSI and Unicode
//! systems. On Win64 the *AW dispatcher always selects the wide branch.
//! #78, #79 and #163 return the number of UTF-16 units copied, despite
//! their BOOL declarations. They must not transcode or repair surrogates.

use super::{accessible, checked_units};
use crate::misc::shlwapi::StrRetToBufW;
use crate::strings::DEFAULT_MAX_STR_LEN;
use crate::types::*;

unsafe fn write_text(dst: LPWSTR, src: LPCWSTR, limit: usize) -> BOOL {
    let units = if limit == 0 {
        Vec::new()
    } else {
        let Ok(units) = checked_units(src, limit.min(DEFAULT_MAX_STR_LEN)) else {
            return FALSE;
        };
        if units.len() == DEFAULT_MAX_STR_LEN && limit > units.len() {
            return FALSE;
        }
        units
    };
    if !accessible(dst, units.len() + 1, true) {
        return FALSE;
    }
    std::ptr::copy_nonoverlapping(units.as_ptr().cast::<u8>(), dst.cast(), units.len() * 2);
    dst.add(units.len()).write_unaligned(0);
    units.len() as BOOL
}

// #78 OleStrToStrN and #79 StrToOleStrN both use lstrcpynW followed
// by lstrlenW. The fourth parameter is only used by the Win9x branches.
pub(super) unsafe extern "win64" fn copy_n(
    dst: LPWSTR,
    capacity: i32,
    src: LPCWSTR,
    _input_count: i32,
) -> BOOL {
    if capacity == 0 {
        // lstrcpynW leaves the destination untouched for zero capacity.
        return checked_units(dst, DEFAULT_MAX_STR_LEN)
            .ok()
            .filter(|s| s.len() < DEFAULT_MAX_STR_LEN)
            .map_or(FALSE, |s| s.len() as BOOL);
    }
    write_text(dst, src, capacity as u32 as usize - 1)
}

// #163 StrToOleStr has no caller-supplied capacity.
pub(super) unsafe extern "win64" fn copy(dst: LPWSTR, src: LPCWSTR) -> BOOL {
    write_text(dst, src, usize::MAX)
}

// #96 converts all three STRRET layouts. Its legacy success rules differ
// from StrRetToBufW for a short WSTR and for unknown tags (Wine's
// dlls/shell32/tests/string.c covers unknown tags with and without space).
pub(super) unsafe extern "win64" fn strret(
    dst: LPWSTR,
    capacity: DWORD,
    src: *mut u8,
    pidl: *const u8,
) -> BOOL {
    if !accessible(src, 4, false) || (capacity != 0 && !accessible(dst, 1, true)) {
        return FALSE;
    }
    let kind = src.cast::<u32>().read_unaligned();
    let hr = StrRetToBufW(src, pidl, dst, capacity);
    (hr == S_OK || hr == super::hresult_from_win32(err::ERROR_INSUFFICIENT_BUFFER) || kind > 2)
        as BOOL
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::ole32::{CoFreeUnusedLibraries, CoTaskMemAlloc, CoTaskMemFree};
    use std::ptr::{null, null_mut};

    fn ordinal(n: u16, old_name: &str, address: *const ()) {
        assert_eq!(crate::lookup_ordinal("shell32", n), Some(address));
        assert!(crate::lookup("shell32", old_name).is_none());
        assert!(crate::lookup("shell32", &format!("#{n}")).is_none());
    }

    #[test]
    fn unicode_ole_ordinals_count_utf16_units_without_the_terminator() {
        let bounded: unsafe extern "win64" fn(LPWSTR, i32, LPCWSTR, i32) -> BOOL = copy_n;
        let whole: unsafe extern "win64" fn(LPWSTR, LPCWSTR) -> BOOL = copy;
        ordinal(78, "OleStrToStrN", bounded as *const ());
        ordinal(79, "StrToOleStrN", bounded as *const ());
        ordinal(163, "StrToOleStr", whole as *const ());
        unsafe {
            let units = [0x73cbu16, 0xd834, 0xdd1e, 0x41, 0];
            let mut source = [0xabu8; 12];
            let p = source.as_mut_ptr().add(1).cast::<u16>();
            p.cast::<[u16; 5]>().write_unaligned(units);
            let mut out = [0xcdu8; 12];
            let q = out.as_mut_ptr().add(1).cast::<u16>();
            assert_eq!(bounded(q, 3, p, 1), 2);
            assert_eq!(q.cast::<[u16; 3]>().read_unaligned(), [0x73cb, 0xd834, 0]);
            assert_eq!(out[7], 0xcd);
            assert_eq!(bounded(q, 0, null(), -1), 2);
            assert_eq!(bounded(q, 1, null(), -1), 0);
            assert_eq!(q.read_unaligned(), 0);
            assert_eq!(whole(q, p), 4);
            assert_eq!(q.cast::<[u16; 5]>().read_unaligned(), units);
            assert_eq!((out[0], out[11]), (0xcd, 0xcd));
            assert_eq!(bounded(null_mut(), 3, p, -1), 0);
            assert_eq!(whole(q, 1usize as LPCWSTR), 0);
            let small = CoTaskMemAlloc(4).cast::<u16>();
            small.cast::<u32>().write_unaligned(0xaaaa_aaaa);
            assert_eq!(whole(small, p), 0);
            assert_eq!(small.cast::<u32>().read_unaligned(), 0xaaaa_aaaa);
            CoTaskMemFree(small.cast());
        }
    }

    #[test]
    fn strret_ordinal_preserves_offset_and_transfers_task_string_ownership() {
        let convert: unsafe extern "win64" fn(LPWSTR, DWORD, *mut u8, *const u8) -> BOOL = strret;
        ordinal(96, "StrRetToStrN", convert as *const ());
        unsafe {
            let mut raw = [0xa5u8; 274];
            let rec = raw.as_mut_ptr().add(1);
            let data = rec.add(8);
            let mut result = [0xbbu8; 12];
            let dst = result.as_mut_ptr().add(1).cast::<u16>();
            let text = [65u16, 66, 67, 68, 0];
            let owned = CoTaskMemAlloc(10).cast::<u16>();
            owned.cast::<[u16; 5]>().write_unaligned(text);
            rec.cast::<u32>().write_unaligned(0);
            data.cast::<LPWSTR>().write_unaligned(owned);
            assert_eq!(convert(dst, 0, rec, null()), FALSE);
            assert_eq!(data.cast::<LPWSTR>().read_unaligned(), owned);
            assert_eq!(convert(dst, 3, rec, null()), TRUE);
            assert!(data.cast::<LPWSTR>().read_unaligned().is_null());
            assert_eq!(dst.read_unaligned(), 0);
            assert_eq!(crate::heap::size(owned.cast()), None);
            rec.cast::<u32>().write_unaligned(1);
            data.cast::<u32>().write_unaligned(3);
            let item = [8, 0, 9, 65, 66, 67, 68, 0];
            assert_eq!(convert(dst, 5, rec, item.as_ptr()), TRUE);
            assert_eq!(dst.cast::<[u16; 5]>().read_unaligned(), text);
            assert_eq!(convert(dst, 5, rec, 1usize as *const u8), FALSE);
            rec.cast::<u32>().write_unaligned(2);
            std::ptr::copy_nonoverlapping(b"ABCD\0".as_ptr(), data, 5);
            assert_eq!(convert(dst, 5, rec, null()), TRUE);
            assert_eq!(dst.cast::<[u16; 5]>().read_unaligned(), text);
            rec.cast::<u32>().write_unaligned(3);
            assert_eq!(convert(dst, 0, rec, null()), TRUE);
            assert_eq!(dst.read_unaligned(), 65);
            assert_eq!(convert(dst, 5, rec, null()), TRUE);
            assert_eq!(dst.read_unaligned(), 0);
            assert_eq!((raw[0], raw[273]), (0xa5, 0xa5));
            assert_eq!((result[0], result[11]), (0xbb, 0xbb));
        }
    }

    #[test]
    fn library_sweep_uses_the_real_ole_apartment_unloader() {
        let sweep: unsafe extern "win64" fn() = CoFreeUnusedLibraries;
        ordinal(123, "SHFreeUnusedLibraries", sweep as *const ());
        assert_eq!(
            crate::lookup("ole32", "CoFreeUnusedLibraries"),
            Some(sweep as *const ())
        );
    }
}
