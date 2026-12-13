//! Caller-supplied NLS tables and conversions. Adapted from Wine 12.0-rc2
//! dlls/ntdll/{locale.c,locale_private.h}, include/winternl.h and the NLS
//! case mapping rules in tools/make_unicode (Unicode 18, nls/l_intl.nls).
//! Copyright (C) 2000, 2004, 2019, 2022 Alexandre Julliard and the Wine project.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::{upcase_unit, STATUS_INVALID_PARAMETER, STATUS_SUCCESS};
use crate::kernel32::memory::inaccessible;
use crate::strings::wlower;
use crate::types::NTSTATUS;
use std::mem::{offset_of, size_of};
use std::ptr::{addr_of, null};
use std::sync::atomic::{AtomicU32, AtomicU8};

pub(super) static NLS_ANSI: AtomicU32 = AtomicU32::new(crate::strings::ACP);
pub(super) static NLS_ANSI_DBCS: AtomicU8 = AtomicU8::new(0);
pub(super) static NLS_OEM_DBCS: AtomicU8 = AtomicU8::new(0);

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct CpTableInfo {
    pub(super) code_page: u16,
    pub(super) max_char_size: u16,
    default_char: u16,
    uni_default_char: u16,
    trans_default_char: u16,
    trans_uni_default_char: u16,
    pub(super) dbcs: u16,
    lead_byte: [u8; 12],
    // Keep the six Win64 alignment bytes deterministic in caller memory.
    _padding: [u8; 6],
    pub(super) multi_byte: *const u16,
    pub(super) wide_char: *const u8,
    dbcs_ranges: *const u16,
    pub(super) dbcs_offsets: *const u16,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct NlsTableInfo {
    pub(super) oem: CpTableInfo,
    pub(super) ansi: CpTableInfo,
    pub(super) upper: *const u16,
    pub(super) lower: *const u16,
}

const _: () = {
    assert!(size_of::<CpTableInfo>() == 64);
    assert!(offset_of!(CpTableInfo, dbcs) == 12);
    assert!(offset_of!(CpTableInfo, lead_byte) == 14);
    assert!(offset_of!(CpTableInfo, multi_byte) == 32);
    assert!(offset_of!(CpTableInfo, wide_char) == 40);
    assert!(offset_of!(CpTableInfo, dbcs_ranges) == 48);
    assert!(offset_of!(CpTableInfo, dbcs_offsets) == 56);
    assert!(size_of::<NlsTableInfo>() == 144);
    assert!(offset_of!(NlsTableInfo, ansi) == 64);
    assert!(offset_of!(NlsTableInfo, upper) == 128);
    assert!(offset_of!(NlsTableInfo, lower) == 136);
};

// The API takes no file length. The caller supplies a complete mapping and
// keeps it alive while using the resulting pointers. File offsets count WORDs.
unsafe fn code_page(file: *const u16) -> Option<CpTableInfo> {
    if file.is_null() || inaccessible(file as usize, 4, false).is_some() {
        return None;
    }
    let code_page = file.add(1).read_unaligned();
    if code_page == 65001 {
        // UTF-8 has a two-word pseudo-header and no custom lookup tables.
        return Some(CpTableInfo {
            code_page,
            max_char_size: 4,
            default_char: b'?' as u16,
            uni_default_char: 0xfffd,
            trans_default_char: b'?' as u16,
            trans_uni_default_char: b'?' as u16,
            ..CpTableInfo::default()
        });
    }

    let header_words = file.read_unaligned() as usize;
    // The first block contains its relative offset, 256 mappings, the
    // glyph count and at least one more WORD. Probe this span before
    // following the variable header size from guest data.
    if header_words < 13 || inaccessible(file as usize, (header_words + 259) * 2, false).is_some() {
        return None;
    }
    let block = file.wrapping_add(header_words);
    let wide_offset = block.read_unaligned() as usize;
    let multi_byte = block.add(1);
    // The optional glyph table follows the 256 single-byte mappings.
    let glyphs = multi_byte.add(256).read_unaligned() != 0;
    let dbcs_ranges = multi_byte.wrapping_add(if glyphs { 513 } else { 257 });
    if glyphs && inaccessible(dbcs_ranges as usize, 2, false).is_some() {
        return None;
    }
    let dbcs = dbcs_ranges.read_unaligned() != 0;
    Some(CpTableInfo {
        code_page,
        max_char_size: file.add(2).read_unaligned(),
        default_char: file.add(3).read_unaligned(),
        uni_default_char: file.add(4).read_unaligned(),
        trans_default_char: file.add(5).read_unaligned(),
        trans_uni_default_char: file.add(6).read_unaligned(),
        dbcs: dbcs as u16,
        lead_byte: file.add(7).cast::<[u8; 12]>().read_unaligned(),
        _padding: [0; 6],
        multi_byte,
        wide_char: multi_byte.wrapping_add(wide_offset).cast(),
        dbcs_ranges,
        dbcs_offsets: if dbcs { dbcs_ranges.add(1) } else { null() },
    })
}

pub unsafe extern "win64" fn RtlInitCodePageTable(file: *const u16, out: *mut CpTableInfo) {
    if !out.is_null() && inaccessible(out as usize, size_of::<CpTableInfo>(), true).is_none() {
        if let Some(table) = code_page(file) {
            out.write_unaligned(table);
        }
    }
}

pub unsafe extern "win64" fn RtlInitNlsTables(
    ansi: *const u16,
    oem: *const u16,
    case: *const u16,
    out: *mut NlsTableInfo,
) {
    if out.is_null()
        || case.is_null()
        || inaccessible(out as usize, size_of::<NlsTableInfo>(), true).is_some()
        || inaccessible(case as usize, 4, false).is_some()
    {
        return;
    }
    if let (Some(ansi), Some(oem)) = (code_page(ansi), code_page(oem)) {
        let upper = case.add(2);
        out.write_unaligned(NlsTableInfo {
            oem,
            ansi,
            upper,
            lower: upper.wrapping_add(case.add(1).read_unaligned() as usize),
        });
    }
}

// All lengths are bytes. A short destination yields a successful prefix,
// with no terminating NUL added. Only read fields used by this direction.
pub unsafe extern "win64" fn RtlCustomCPToUnicodeN(
    info: *const CpTableInfo,
    dst: *mut u16,
    capacity: u32,
    written: *mut u32,
    src: *const u8,
    bytes: u32,
) -> NTSTATUS {
    if info.is_null() || (dst.is_null() && capacity != 0) || (src.is_null() && bytes != 0) {
        return STATUS_INVALID_PARAMETER;
    }
    let mut read = 0;
    let mut units = 0;
    let limit = capacity as usize / 2;
    if limit != 0 && bytes != 0 {
        let single = addr_of!((*info).multi_byte).read_unaligned();
        let offsets = addr_of!((*info).dbcs_offsets).read_unaligned();
        if single.is_null() {
            return STATUS_INVALID_PARAMETER;
        }
        while read < bytes as usize && units < limit {
            let first = src.add(read).read() as usize;
            read += 1;
            // A final unpaired lead byte uses its single-byte mapping.
            let offset = if !offsets.is_null() && read < bytes as usize {
                offsets.add(first).read_unaligned() as usize
            } else {
                0
            };
            let unit = if offset != 0 {
                let second = src.add(read).read() as usize;
                read += 1;
                offsets.add(offset + second).read_unaligned()
            } else {
                single.add(first).read_unaligned()
            };
            dst.add(units).write_unaligned(unit);
            units += 1;
        }
    }
    if !written.is_null() {
        written.write_unaligned((units * 2) as u32);
    }
    STATUS_SUCCESS
}

// The default NLS case map keeps only reversible, one-WCHAR mappings.
// Rust's full uppercase expands Greek letters with iota subscript, and its
// Unicode 17 tables predate four of the Unicode 18 case pairs.
fn nls_upper(unit: u16) -> u16 {
    match unit {
        0x1f80..=0x1f87 | 0x1f90..=0x1f97 | 0x1fa0..=0x1fa7 => unit + 8,
        0x1fb3 | 0x1fc3 | 0x1ff3 => unit + 9,
        0x0277 => 0xa7dd,
        0x027c => 0xa7e2,
        0xab4b | 0xab4c => unit + 0x21,
        _ => {
            let upper = upcase_unit(unit);
            if unit < 0x80 || upper == unit || wlower(upper) == unit {
                upper
            } else {
                unit
            }
        }
    }
}

unsafe fn encode(
    info: *const CpTableInfo,
    dst: *mut u8,
    capacity: u32,
    written: *mut u32,
    src: *const u16,
    bytes: u32,
    upper: bool,
) -> NTSTATUS {
    if info.is_null() || (dst.is_null() && capacity != 0) || (src.is_null() && bytes != 0) {
        return STATUS_INVALID_PARAMETER;
    }
    let mut used = 0;
    let units = bytes as usize / 2;
    if capacity != 0 && units != 0 {
        let table = addr_of!((*info).wide_char).read_unaligned();
        let dbcs = addr_of!((*info).dbcs).read_unaligned() != 0;
        if table.is_null() {
            return STATUS_INVALID_PARAMETER;
        }
        for i in 0..units {
            if used == capacity as usize {
                break;
            }
            let unit = src.add(i).read_unaligned();
            let idx = if upper { nls_upper(unit) } else { unit } as usize;
            let mapping = if dbcs {
                table.cast::<u16>().add(idx).read_unaligned()
            } else {
                table.add(idx).read() as u16
            };
            if mapping > 0xff {
                if capacity as usize - used < 2 {
                    break;
                }
                dst.add(used).write((mapping >> 8) as u8);
                used += 1;
            }
            dst.add(used).write(mapping as u8);
            used += 1;
        }
    }
    if !written.is_null() {
        written.write_unaligned(used as u32);
    }
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn RtlUnicodeToCustomCPN(
    info: *const CpTableInfo,
    dst: *mut u8,
    capacity: u32,
    written: *mut u32,
    src: *const u16,
    bytes: u32,
) -> NTSTATUS {
    encode(info, dst, capacity, written, src, bytes, false)
}

pub unsafe extern "win64" fn RtlUpcaseUnicodeToCustomCPN(
    info: *const CpTableInfo,
    dst: *mut u8,
    capacity: u32,
    written: *mut u32,
    src: *const u16,
    bytes: u32,
) -> NTSTATUS {
    encode(info, dst, capacity, written, src, bytes, true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null_mut;

    // The extra header WORD, odd base and optional glyph block make direct
    // struct casts and fixed-offset readers fail on this synthetic mapping.
    const MULTI: usize = 15;
    fn mapping(double: bool) -> Vec<u8> {
        let ranges = MULTI + 257 + if double { 0 } else { 256 };
        let wide = ranges + 2 + if double { 512 } else { 0 };
        let mut file = vec![0; 1 + wide * 2 + if double { 131072 } else { 65536 }];
        let mut put = |idx: usize, value: u16| {
            file[1 + 2 * idx..3 + 2 * idx].copy_from_slice(&value.to_le_bytes());
        };
        put(0, 14);
        put(1, if double { 932 } else { 437 });
        put(2, if double { 2 } else { 1 });
        put(3, 0x3f);
        put(4, 0x3001);
        put(5, 0x25a1);
        put(6, 0x8141);
        put(14, (wide - MULTI) as u16);
        put(MULTI + 0x61, 0x61);
        put(MULTI + 0x80, 0xe9);
        if double {
            put(7, 0x8181);
            put(ranges, 1);
            put(ranges + 1 + 0x81, 256);
            put(ranges + 1 + 256, 0x3f);
            put(ranges + 1 + 256 + 0x40, 0x4e00);
            put(wide - 1, 4);
            put(wide + 0x4e00, 0x8140);
            put(wide + 0xc9, 0x8141);
            put(wide + 0x61, 0x61);
        } else {
            put(MULTI + 256, 256);
            put(MULTI + 257, 0xffff);
            file[1 + wide * 2 + 0xe9] = 0x80;
            file[1 + wide * 2 + 0xc9] = 0x90;
            file[1 + wide * 2 + 0x61] = 0x61;
            file[1 + wide * 2 + 0x41] = 0x41;
        }
        file
    }

    #[test]
    fn native_amd64_loader_block_and_nls_data_are_direct_pe_exports() {
        for (name, expected) in [
            (
                "NlsAnsiCodePage",
                NLS_ANSI.as_ptr().cast::<()>() as *const (),
            ),
            (
                "NlsMbCodePageTag",
                NLS_ANSI_DBCS.as_ptr().cast::<()>() as *const (),
            ),
            (
                "NlsMbOemCodePageTag",
                NLS_OEM_DBCS.as_ptr().cast::<()>() as *const (),
            ),
            (
                "LdrSystemDllInitBlock",
                super::super::SYSTEM_DLL_BLOCK.as_ptr().cast(),
            ),
        ] {
            assert_eq!(crate::lookup("ntdll.dll", name), Some(expected), "{name}");
        }
        assert_eq!(super::super::SYSTEM_DLL_BLOCK[0], 0xf0);
        assert_eq!(
            NLS_ANSI.load(std::sync::atomic::Ordering::Acquire),
            crate::strings::ACP
        );
        assert_ne!(NLS_OEM_DBCS.as_ptr(), NLS_ANSI_DBCS.as_ptr());
    }

    #[test]
    fn nls_views_borrow_the_original_tables_in_win64_order() {
        unsafe {
            let a = mapping(true);
            let o = mapping(false);
            let ansi = a.as_ptr().add(1).cast::<u16>();
            let oem = o.as_ptr().add(1).cast::<u16>();
            let case = [0u8, 1, 0, 2, 0, 0, 0, 0, 0, 0, 0];
            let case = case.as_ptr().add(1).cast::<u16>();
            let mut raw = [0xccu8; 146];
            let out = raw.as_mut_ptr().add(1).cast::<NlsTableInfo>();
            RtlInitNlsTables(ansi, oem, case, out);
            let nls = out.read_unaligned();
            assert_eq!((nls.oem.code_page, nls.ansi.code_page), (437, 932));
            assert_eq!(nls.ansi.max_char_size, 2);
            assert_eq!(nls.ansi.default_char, 0x3f);
            assert_eq!(nls.ansi.uni_default_char, 0x3001);
            assert_eq!(nls.ansi.trans_default_char, 0x25a1);
            assert_eq!(nls.ansi.trans_uni_default_char, 0x8141);
            assert_eq!(nls.ansi.dbcs, 1);
            assert_eq!(&nls.ansi.lead_byte[..3], &[0x81, 0x81, 0]);
            assert_eq!(nls.ansi.multi_byte, ansi.add(MULTI));
            assert_eq!(nls.ansi.dbcs_offsets, ansi.add(MULTI + 258));
            assert_eq!(nls.oem.dbcs_ranges, oem.add(MULTI + 513));
            assert!(nls.oem.dbcs_offsets.is_null());
            assert_eq!(nls.upper, case.add(2));
            assert_eq!(nls.lower, case.add(4));
            assert_eq!((raw[0], raw[145]), (0xcc, 0xcc));
        }
    }

    #[test]
    fn single_byte_counted_conversions_use_the_supplied_maps_and_odd_buffers() {
        unsafe {
            let file = mapping(false);
            let mut raw = [0xccu8; 66];
            let info = raw.as_mut_ptr().add(1).cast();
            RtlInitCodePageTable(file.as_ptr().add(1).cast(), info);
            let mut wide = [0xccu8; 10];
            let dst = wide.as_mut_ptr().add(1).cast();
            let mut len = [0xffu8; 6];
            let written = len.as_mut_ptr().add(1).cast();
            let input = [0x80, 0, 0x61, 0x61];
            assert_eq!(
                RtlCustomCPToUnicodeN(info, dst, 7, written, input.as_ptr(), 4),
                STATUS_SUCCESS
            );
            assert_eq!(wide, [0xcc, 0xe9, 0, 0, 0, 0x61, 0, 0xcc, 0xcc, 0xcc]);
            assert_eq!(len, [0xff, 6, 0, 0, 0, 0xff]);
            let mut bytes = [0xcc; 4];
            assert_eq!(
                RtlUnicodeToCustomCPN(info, bytes.as_mut_ptr(), 4, written, dst, 7),
                STATUS_SUCCESS
            );
            assert_eq!(bytes, [0x80, 0, 0x61, 0xcc]);
            assert_eq!(written.read_unaligned(), 3);
            assert_eq!(
                RtlUpcaseUnicodeToCustomCPN(info, bytes.as_mut_ptr(), 4, null_mut(), dst, 6),
                STATUS_SUCCESS
            );
            assert_eq!(bytes, [0x90, 0, 0x41, 0xcc]);
            assert_eq!((raw[0], raw[65]), (0xcc, 0xcc));
        }
    }

    #[test]
    fn double_byte_leads_consume_zero_trails_and_never_write_a_partial_pair() {
        unsafe {
            let file = mapping(true);
            let mut info = CpTableInfo::default();
            RtlInitCodePageTable(file.as_ptr().add(1).cast(), &mut info);
            let input = [0x81, 0x40, 0x81, 0, b'a', 0x81];
            let mut out = [0xcccc; 5];
            let mut len = 0;
            assert_eq!(
                RtlCustomCPToUnicodeN(&info, out.as_mut_ptr(), 10, &mut len, input.as_ptr(), 6),
                STATUS_SUCCESS
            );
            assert_eq!(out, [0x4e00, 0x3f, 0x61, 0, 0xcccc]);
            assert_eq!(len, 8);
            let src = [0x61, 0x4e00];
            for (capacity, expected) in [(1, 1), (2, 1), (3, 3)] {
                let mut bytes = [0xcc; 4];
                assert_eq!(
                    RtlUnicodeToCustomCPN(
                        &info,
                        bytes.as_mut_ptr(),
                        capacity,
                        &mut len,
                        src.as_ptr(),
                        4
                    ),
                    STATUS_SUCCESS
                );
                assert_eq!(len, expected);
                assert_eq!(&bytes[..len as usize], &[0x61, 0x81, 0x40][..len as usize]);
                assert_eq!(bytes[len as usize], 0xcc);
            }
            let mut bytes = [0xcc; 3];
            assert_eq!(
                RtlUpcaseUnicodeToCustomCPN(
                    &info,
                    bytes.as_mut_ptr(),
                    3,
                    &mut len,
                    [0xe9].as_ptr(),
                    2
                ),
                STATUS_SUCCESS
            );
            assert_eq!(len, 2);
            assert_eq!(bytes, [0x81, 0x41, 0xcc]);
        }
    }

    #[test]
    fn upcasing_uses_reversible_bmp_mappings_without_expansion() {
        let src = [
            0x00b5, 0x0131, 0x03c2, 0x1f83, 0x1fb3, 0x0277, 0xab4c, 0xd800,
        ];
        let upper = [
            0x00b5, 0x0131, 0x03c2, 0x1f8b, 0x1fbc, 0xa7dd, 0xab6d, 0xd800,
        ];
        let mut map = vec![0; 65536];
        for (i, code) in upper.into_iter().enumerate() {
            map[code] = i as u8 + 1;
        }
        let info = CpTableInfo {
            wide_char: map.as_ptr(),
            ..CpTableInfo::default()
        };
        let mut out = [0; 8];
        unsafe {
            assert_eq!(
                RtlUpcaseUnicodeToCustomCPN(
                    &info,
                    out.as_mut_ptr(),
                    8,
                    null_mut(),
                    src.as_ptr(),
                    16
                ),
                STATUS_SUCCESS
            );
        }
        assert_eq!(out, [1, 2, 3, 4, 5, 6, 7, 8]);
    }

    #[test]
    fn utf8_header_has_no_custom_maps_and_missing_arguments_cannot_write() {
        unsafe {
            let mut info = CpTableInfo::default();
            RtlInitCodePageTable([0, 65001].as_ptr(), &mut info);
            assert_eq!((info.code_page, info.max_char_size), (65001, 4));
            assert_eq!((info.default_char, info.uni_default_char), (63, 0xfffd));
            assert_eq!(
                (info.trans_default_char, info.trans_uni_default_char),
                (63, 63)
            );
            assert_eq!(info.dbcs, 0);
            assert!(info.multi_byte.is_null() && info.wide_char.is_null());
            assert!(info.dbcs_ranges.is_null() && info.dbcs_offsets.is_null());
            RtlInitCodePageTable(null(), &mut info);
            RtlInitCodePageTable([0, 437].as_ptr(), &mut info);
            assert_eq!(info.code_page, 65001);
            let mut len = 99;
            let mut unit = 0xcccc;
            let mut byte = 0xcc;
            assert_eq!(
                RtlCustomCPToUnicodeN(&info, &mut unit, 2, &mut len, &byte, 1),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                RtlUnicodeToCustomCPN(&info, &mut byte, 1, &mut len, &unit, 2),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                RtlUpcaseUnicodeToCustomCPN(null(), &mut byte, 1, &mut len, &unit, 2),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                RtlCustomCPToUnicodeN(&info, &mut unit, 2, &mut len, null(), 1),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!((len, unit, byte), (99, 0xcccc, 0xcc));
            assert_eq!(
                RtlUnicodeToCustomCPN(&info, null_mut(), 0, &mut len, &unit, 2),
                STATUS_SUCCESS
            );
            assert_eq!(len, 0);
            assert_eq!(
                RtlCustomCPToUnicodeN(&info, null_mut(), 0, null_mut(), null(), 0),
                STATUS_SUCCESS
            );
        }
    }

    #[test]
    fn inaccessible_or_invalid_table_headers_leave_outputs_untouched() {
        unsafe {
            let mut raw = [0xccu8; 146];
            let out = raw.as_mut_ptr().add(1);
            let utf8 = [0u16, 65001];
            let bad = usize::MAX as *const u16;
            RtlInitCodePageTable(bad, out.cast());
            RtlInitCodePageTable(utf8.as_ptr(), usize::MAX as *mut CpTableInfo);
            RtlInitNlsTables(utf8.as_ptr(), utf8.as_ptr(), bad, out.cast());
            RtlInitNlsTables(
                utf8.as_ptr(),
                [1u16, 437].as_ptr(),
                utf8.as_ptr(),
                out.cast(),
            );
            assert_eq!(raw, [0xcc; 146]);

            RtlInitCodePageTable(utf8.as_ptr(), out.cast());
            assert_eq!(raw[1..5], [0xe9, 0xfd, 4, 0]);
            assert_eq!(raw[27..33], [0; 6]);
            assert_eq!((raw[0], raw[65]), (0xcc, 0xcc));
        }
    }

    #[test]
    fn custom_code_page_exports_match_their_win64_signatures() {
        type Init = unsafe extern "win64" fn(*const u16, *mut CpTableInfo);
        type InitNls =
            unsafe extern "win64" fn(*const u16, *const u16, *const u16, *mut NlsTableInfo);
        type Decode = unsafe extern "win64" fn(
            *const CpTableInfo,
            *mut u16,
            u32,
            *mut u32,
            *const u8,
            u32,
        ) -> NTSTATUS;
        type Encode = unsafe extern "win64" fn(
            *const CpTableInfo,
            *mut u8,
            u32,
            *mut u32,
            *const u16,
            u32,
        ) -> NTSTATUS;

        macro_rules! handler {
            ($name:ident, $ty:ty) => {{
                let _: $ty = $name;
                let name = stringify!($name);
                let entry = super::super::EXPORTS
                    .iter()
                    .find(|e| e.name == name)
                    .unwrap();
                assert!(!entry.ptr.0.is_null());
                assert_eq!(
                    crate::lookup("ntdll.dll", name),
                    Some(entry.ptr.0),
                    "{name}"
                );
                std::mem::transmute::<*const (), $ty>(entry.ptr.0)
            }};
        }
        unsafe {
            let init = handler!(RtlInitCodePageTable, Init);
            let nls = handler!(RtlInitNlsTables, InitNls);
            let decode = handler!(RtlCustomCPToUnicodeN, Decode);
            let encode = handler!(RtlUnicodeToCustomCPN, Encode);
            let upper = handler!(RtlUpcaseUnicodeToCustomCPN, Encode);

            let file = mapping(false);
            let page = file.as_ptr().add(1).cast();
            let mut cp = CpTableInfo::default();
            init(page, &mut cp);
            assert_eq!(cp.code_page, 437);
            let case = [1u16, 2, 0, 0, 0];
            let mut raw = [0u8; size_of::<NlsTableInfo>()];
            let tables = raw.as_mut_ptr().cast::<NlsTableInfo>();
            nls(page, [0, 65001].as_ptr(), case.as_ptr(), tables);
            let tables = tables.read_unaligned();
            assert_eq!((tables.ansi.code_page, tables.oem.code_page), (437, 65001));
            assert_eq!(tables.lower, case.as_ptr().add(4));

            let bytes = [0x80u8, 0x61];
            let mut wide = [0u16; 2];
            let mut output = [0u8; 2];
            let mut used = 0;
            assert_eq!(
                decode(&cp, wide.as_mut_ptr(), 4, &mut used, bytes.as_ptr(), 2),
                STATUS_SUCCESS
            );
            assert_eq!((used, wide), (4, [0xe9, 0x61]));
            assert_eq!(
                encode(&cp, output.as_mut_ptr(), 2, &mut used, wide.as_ptr(), 4),
                STATUS_SUCCESS
            );
            assert_eq!((used, output), (2, bytes));
            assert_eq!(
                upper(&cp, output.as_mut_ptr(), 2, &mut used, wide.as_ptr(), 4),
                STATUS_SUCCESS
            );
            assert_eq!((used, output), (2, [0x90, 0x41]));
        }
    }
}
