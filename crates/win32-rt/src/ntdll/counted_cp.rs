//! Counted code-page conversions. Both names are stubs in Wine 12.0-rc2
//! dlls/ntdll/ntdll.spec. See WDK ntifs.h for the counted OEM contract
//! and System Informer phnt/include/ntrtl.h for the console prototype.
//! These wrappers share the codecs in codepage.rs, adapted from Wine
//! dlls/ntdll/{locale.c,locale_private.h,rtlstr.c}.
//! Copyright (C) 1996-1998 Marcus Meissner
//! Copyright (C) 2000, 2004, 2019, 2022 Alexandre Julliard
//! Copyright (C) 2003 Thomas Mertes
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::{
    RtlMultiByteToUnicodeN, RtlUnicodeToOemN, RtlUnicodeToUTF8N, ANSI_STRING,
    STATUS_ACCESS_VIOLATION, STATUS_BUFFER_OVERFLOW, STATUS_INVALID_PARAMETER, STATUS_NO_MEMORY,
    STATUS_SUCCESS, UNICODE_STRING,
};
use crate::{heap, kernel32::memory::inaccessible, types::NTSTATUS};
use std::mem::size_of;
use std::ptr::{addr_of, addr_of_mut, null_mut};

const STATUS_SOME_NOT_MAPPED: NTSTATUS = 0x107;
const STATUS_INVALID_PARAMETER_2: NTSTATUS = 0xc000_00f0u32 as i32;
const STATUS_UNMAPPABLE_CHARACTER: NTSTATUS = 0xc000_0162u32 as i32;

// Before an explicit RtlResetRtlTranslations, both guest code pages are UTF-8.
const _: () = assert!(crate::strings::ACP == 65001);

pub unsafe extern "win64" fn RtlConsoleMultiByteToUnicodeN(
    dst: *mut u16,
    capacity: u32,
    written: *mut u32,
    src: *const u8,
    bytes: u32,
    special: *mut u32,
) -> NTSTATUS {
    if special.is_null() || (dst.is_null() && capacity != 0) || (src.is_null() && bytes != 0) {
        return STATUS_INVALID_PARAMETER;
    }
    // At most one UTF-16 unit per input byte. Only complete WCHAR slots
    // can be used, and a short destination yields the converted prefix.
    let bound = (capacity as usize / 2).min(bytes as usize) * 2;
    if inaccessible(special as usize, 4, true).is_some()
        || (!written.is_null() && inaccessible(written as usize, 4, true).is_some())
        || (bound != 0 && inaccessible(src as usize, bytes as usize, false).is_some())
        || inaccessible(dst as usize, bound, true).is_some()
        || inaccessible(dst as usize, bound, false).is_some()
    {
        return STATUS_ACCESS_VIOLATION;
    }
    let mut used = 0;
    let status = RtlMultiByteToUnicodeN(dst, capacity, &mut used, src, bytes);
    if status != STATUS_SUCCESS {
        return status;
    }
    // Legacy console processing distinguishes C0 controls (including NUL)
    // from ordinary text. Report only controls present in the output.
    let has_control = (0..used as usize / 2).any(|i| dst.add(i).read_unaligned() < 0x20);
    if !written.is_null() {
        written.write_unaligned(used);
    }
    special.write_unaligned(u32::from(has_control));
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn RtlUnicodeStringToCountedOemString(
    dst: *mut ANSI_STRING,
    src: *const UNICODE_STRING,
    allocate: u8,
) -> NTSTATUS {
    if dst.is_null() || src.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    if inaccessible(src as usize, size_of::<UNICODE_STRING>(), false).is_some()
        || inaccessible(dst as usize, size_of::<ANSI_STRING>(), true).is_some()
        || (allocate == 0 && inaccessible(dst as usize, size_of::<ANSI_STRING>(), false).is_some())
    {
        return STATUS_ACCESS_VIOLATION;
    }
    let s = src.read_unaligned();
    if s.len > s.max || s.len & 1 != 0 || (s.len != 0 && s.buf.is_null()) {
        return STATUS_INVALID_PARAMETER_2;
    }
    if inaccessible(s.buf as usize, s.len as usize, false).is_some() {
        return STATUS_ACCESS_VIOLATION;
    }

    // RtlUnicodeToOemN alone allows replacement characters. The counted
    // API must reject unmappable input before allocating or writing.
    let codec = super::language::Codec::new(true);
    let mut need = 0;
    if let Some(codec) = &codec {
        let Some(size) = codec.strict_size(s.buf, s.len.into()) else {
            return STATUS_UNMAPPABLE_CHARACTER;
        };
        need = size;
    } else if s.len != 0 {
        match RtlUnicodeToUTF8N(null_mut(), 0, &mut need, s.buf, s.len.into()) {
            STATUS_SUCCESS => {}
            STATUS_SOME_NOT_MAPPED => return STATUS_UNMAPPABLE_CHARACTER,
            status => return status,
        }
    }
    let Ok(len) = u16::try_from(need) else {
        return STATUS_INVALID_PARAMETER_2;
    };
    let output = if allocate != 0 {
        let p = heap::alloc(need as usize, false).cast::<u8>();
        if p.is_null() {
            return STATUS_NO_MEMORY;
        }
        p
    } else {
        if addr_of!((*dst).max).read_unaligned() < len {
            return STATUS_BUFFER_OVERFLOW;
        }
        let p = addr_of!((*dst).buf).read_unaligned();
        if p.is_null() && len != 0 {
            return STATUS_INVALID_PARAMETER;
        }
        if inaccessible(p as usize, need as usize, true).is_some() {
            return STATUS_ACCESS_VIOLATION;
        }
        p
    };
    let mut used = 0;
    let status = if let Some(codec) = &codec {
        used = codec.encode(output, need, s.buf, s.len.into(), false);
        STATUS_SUCCESS
    } else {
        RtlUnicodeToOemN(output, need, &mut used, s.buf, s.len.into())
    };
    if status != STATUS_SUCCESS || used != need {
        if allocate != 0 {
            heap::free(output.cast());
        }
        return if status == STATUS_SUCCESS {
            STATUS_BUFFER_OVERFLOW
        } else {
            status
        };
    }

    // There is no extra terminator, even if the caller has spare capacity.
    if allocate != 0 {
        addr_of_mut!((*dst).buf).write_unaligned(output);
        addr_of_mut!((*dst).max).write_unaligned(len);
    }
    addr_of_mut!((*dst).len).write_unaligned(len);
    STATUS_SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ntdll::RtlFreeOemString;
    use std::ptr::null;

    #[test]
    fn console_detects_only_emitted_controls_and_accepts_unaligned_results() {
        unsafe {
            let src = "é\0x".as_bytes();
            let mut wide = [0xccu8; 10];
            let mut count = [0xccu8; 6];
            let mut flag = [0xccu8; 6];
            let dst = wide.as_mut_ptr().add(1).cast();
            let written = count.as_mut_ptr().add(1).cast();
            let special = flag.as_mut_ptr().add(1).cast();
            assert_eq!(
                RtlConsoleMultiByteToUnicodeN(dst, 3, written, src.as_ptr(), 4, special),
                STATUS_SUCCESS
            );
            assert_eq!(count, [0xcc, 2, 0, 0, 0, 0xcc]);
            assert_eq!(flag, [0xcc, 0, 0, 0, 0, 0xcc]);
            assert_eq!(&wide[..4], &[0xcc, 0xe9, 0, 0xcc]);

            assert_eq!(
                RtlConsoleMultiByteToUnicodeN(dst, 8, null_mut(), src.as_ptr(), 4, special),
                STATUS_SUCCESS
            );
            assert_eq!(wide, [0xcc, 0xe9, 0, 0, 0, b'x', 0, 0xcc, 0xcc, 0xcc]);
            assert_eq!(flag, [0xcc, 1, 0, 0, 0, 0xcc]);
            for c in 0..=0x7fu8 {
                assert_eq!(
                    RtlConsoleMultiByteToUnicodeN(dst, 2, written, &c, 1, special),
                    STATUS_SUCCESS
                );
                assert_eq!(special.read_unaligned(), u32::from(c < 0x20));
                assert_eq!(dst.read_unaligned(), u16::from(c));
            }
        }
    }

    #[test]
    fn console_shares_utf8_decoding_and_error_bounds_with_multibyte_conversion() {
        unsafe {
            let src = [0xf0, 0x9f, 0x98, 0x80, 0xff, b'\t'];
            let mut out = [0xccccu16; 5];
            let mut count = 99;
            let mut flag = 77;
            for cap in 0..=10 {
                let mut reference = [0xccccu16; 5];
                let mut bytes = 0;
                out.fill(0xcccc);
                assert_eq!(
                    RtlMultiByteToUnicodeN(
                        reference.as_mut_ptr(),
                        cap,
                        &mut bytes,
                        src.as_ptr(),
                        6
                    ),
                    STATUS_SUCCESS
                );
                assert_eq!(
                    RtlConsoleMultiByteToUnicodeN(
                        out.as_mut_ptr(),
                        cap,
                        &mut count,
                        src.as_ptr(),
                        6,
                        &mut flag
                    ),
                    STATUS_SUCCESS
                );
                assert_eq!((count, out), (bytes, reference));
                assert_eq!(flag, u32::from(cap >= 8));
            }
            assert_eq!(out, [0xd83d, 0xde00, 0xfffd, 9, 0xcccc]);
            assert_eq!(
                RtlConsoleMultiByteToUnicodeN(null_mut(), 0, &mut count, null(), 0, &mut flag),
                STATUS_SUCCESS
            );
            assert_eq!((count, flag), (0, 0));
            assert_eq!(
                RtlConsoleMultiByteToUnicodeN(
                    out.as_mut_ptr(),
                    8,
                    &mut count,
                    src.as_ptr(),
                    6,
                    null_mut()
                ),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                RtlConsoleMultiByteToUnicodeN(
                    out.as_mut_ptr(),
                    8,
                    &mut count,
                    null(),
                    6,
                    &mut flag
                ),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                RtlConsoleMultiByteToUnicodeN(
                    out.as_mut_ptr(),
                    8,
                    &mut count,
                    src.as_ptr(),
                    6,
                    usize::MAX as *mut u32
                ),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!((count, flag), (0, 0));
            assert_eq!(out, [0xd83d, 0xde00, 0xfffd, 9, 0xcccc]);
        }
    }

    #[test]
    fn counted_oem_preserves_case_embedded_nulls_and_spare_bytes() {
        unsafe {
            let mut wide = [0xccu8; 14];
            let units = wide.as_mut_ptr().add(1).cast::<u16>();
            let text = "aé\0𝄞z";
            for (i, unit) in text.encode_utf16().enumerate() {
                units.add(i).write_unaligned(unit);
            }
            let original = wide;
            let mut input = [0xccu8; 18];
            let src = input.as_mut_ptr().add(1).cast::<UNICODE_STRING>();
            src.write_unaligned(UNICODE_STRING {
                len: 12,
                max: 12,
                buf: units,
            });
            let mut data = [0xddu8; 14];
            let mut output = [0xccu8; 18];
            let dst = output.as_mut_ptr().add(1).cast::<ANSI_STRING>();
            let start = data.as_mut_ptr().add(1);
            addr_of_mut!((*dst).max).write_unaligned(12);
            addr_of_mut!((*dst).buf).write_unaligned(start);
            assert_eq!(
                RtlUnicodeStringToCountedOemString(dst, src, 0),
                STATUS_SUCCESS
            );
            let d = dst.read_unaligned();
            assert_eq!((d.len, d.max, d.buf), (9, 12, start));
            assert_eq!(&data[1..10], text.as_bytes());
            assert_eq!(&data[10..], &[0xdd; 4]);
            assert_eq!((data[0], output[0], output[17]), (0xdd, 0xcc, 0xcc));
            assert_eq!(&output[5..9], &[0xcc; 4]);
            assert_eq!(wide, original);
        }
    }

    #[test]
    fn counted_oem_returns_exact_heap_storage_and_accepts_empty_strings() {
        unsafe {
            let mut data = [0xe9u16, 0x003f, 0xfffd, 0];
            let src = UNICODE_STRING {
                len: 8,
                max: 8,
                buf: data.as_mut_ptr(),
            };
            let mut dst = ANSI_STRING {
                len: 0,
                max: 0,
                buf: null_mut(),
            };
            assert_eq!(
                RtlUnicodeStringToCountedOemString(&mut dst, &src, 1),
                STATUS_SUCCESS
            );
            assert_eq!((dst.len, dst.max), (7, 7));
            assert_eq!(heap::size(dst.buf.cast()), Some(7));
            assert_eq!(
                std::slice::from_raw_parts(dst.buf, 7),
                "é?\u{fffd}\0".as_bytes()
            );
            RtlFreeOemString(&mut dst);
            assert!(dst.buf.is_null());

            let empty = UNICODE_STRING {
                len: 0,
                max: 0,
                buf: null_mut(),
            };
            assert_eq!(
                RtlUnicodeStringToCountedOemString(&mut dst, &empty, 0),
                STATUS_SUCCESS
            );
            assert_eq!((dst.len, dst.max), (0, 0));
            assert!(dst.buf.is_null());
            assert_eq!(
                RtlUnicodeStringToCountedOemString(&mut dst, &empty, 1),
                STATUS_SUCCESS
            );
            assert_eq!((dst.len, dst.max), (0, 0));
            RtlFreeOemString(&mut dst);
        }
    }

    #[test]
    fn counted_oem_rejects_invalid_or_short_buffers_without_replacement_or_partial_writes() {
        unsafe {
            let mut data = [0x61u16, 0xd800, 0x62];
            let mut src = UNICODE_STRING {
                len: 6,
                max: 6,
                buf: data.as_mut_ptr(),
            };
            let mut raw = [0xccu8; 8];
            let p = raw.as_mut_ptr();
            let mut dst = ANSI_STRING {
                len: 1,
                max: 3,
                buf: p,
            };
            for allocate in [0, 1] {
                assert_eq!(
                    RtlUnicodeStringToCountedOemString(&mut dst, &src, allocate),
                    STATUS_UNMAPPABLE_CHARACTER
                );
                assert_eq!((dst.len, dst.max, dst.buf), (1, 3, p));
            }
            data[1] = 0xe9;
            assert_eq!(
                RtlUnicodeStringToCountedOemString(&mut dst, &src, 0),
                STATUS_BUFFER_OVERFLOW
            );
            src.len = 5;
            assert_eq!(
                RtlUnicodeStringToCountedOemString(&mut dst, &src, 1),
                STATUS_INVALID_PARAMETER_2
            );
            src.len = 8;
            assert_eq!(
                RtlUnicodeStringToCountedOemString(&mut dst, &src, 0),
                STATUS_INVALID_PARAMETER_2
            );
            src.len = 6;
            src.buf = usize::MAX as *mut u16;
            assert_eq!(
                RtlUnicodeStringToCountedOemString(&mut dst, &src, 0),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(
                RtlUnicodeStringToCountedOemString(&mut dst, null(), 0),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!((dst.len, dst.max, dst.buf), (1, 3, p));
            assert_eq!(raw, [0xcc; 8]);
            assert_eq!(data, [0x61, 0xe9, 0x62]);
        }
    }

    #[test]
    fn counted_oem_can_fill_all_ushort_bytes_without_a_terminator() {
        unsafe {
            let mut data = vec![0x4e00u16; 21846];
            let mut src = UNICODE_STRING {
                len: 43690,
                max: 43692,
                buf: data.as_mut_ptr(),
            };
            let mut dst = ANSI_STRING {
                len: 0,
                max: 0,
                buf: null_mut(),
            };
            assert_eq!(
                RtlUnicodeStringToCountedOemString(&mut dst, &src, 1),
                STATUS_SUCCESS
            );
            assert_eq!((dst.len, dst.max), (u16::MAX, u16::MAX));
            assert_eq!(heap::size(dst.buf.cast()), Some(65535));
            assert_eq!(
                std::slice::from_raw_parts(dst.buf.add(65532), 3),
                "一".as_bytes()
            );
            RtlFreeOemString(&mut dst);
            src.len += 2;
            assert_eq!(
                RtlUnicodeStringToCountedOemString(&mut dst, &src, 1),
                STATUS_INVALID_PARAMETER_2
            );
            assert!(dst.buf.is_null());
        }
    }

    #[test]
    fn counted_cp_exports_match_their_win64_signatures() {
        type Console =
            unsafe extern "win64" fn(*mut u16, u32, *mut u32, *const u8, u32, *mut u32) -> NTSTATUS;
        type Counted =
            unsafe extern "win64" fn(*mut ANSI_STRING, *const UNICODE_STRING, u8) -> NTSTATUS;
        let _: Console = RtlConsoleMultiByteToUnicodeN;
        let _: Counted = RtlUnicodeStringToCountedOemString;
        let registered = |name: &str| {
            let entry = super::super::EXPORTS
                .iter()
                .find(|e| e.name == name)
                .unwrap();
            assert!(!entry.ptr.0.is_null());
            assert_eq!(crate::lookup("ntdll.dll", name), Some(entry.ptr.0));
            entry.ptr.0
        };
        unsafe {
            let decode = std::mem::transmute::<*const (), Console>(registered(
                "RtlConsoleMultiByteToUnicodeN",
            ));
            let encode = std::mem::transmute::<*const (), Counted>(registered(
                "RtlUnicodeStringToCountedOemString",
            ));
            let text = b"a\t";
            let mut data = [0u16; 2];
            let mut special = 0;
            assert_eq!(
                decode(
                    data.as_mut_ptr(),
                    4,
                    null_mut(),
                    text.as_ptr(),
                    2,
                    &mut special
                ),
                STATUS_SUCCESS
            );
            assert_eq!((data, special), ([0x61, 9], 1));
            let src = UNICODE_STRING {
                len: 4,
                max: 4,
                buf: data.as_mut_ptr(),
            };
            let mut raw = [0xccu8; 3];
            let mut dst = ANSI_STRING {
                len: 0,
                max: 3,
                buf: raw.as_mut_ptr(),
            };
            assert_eq!(encode(&mut dst, &src, 0), STATUS_SUCCESS);
            assert_eq!((dst.len, raw), (2, [b'a', 9, 0xcc]));
        }
    }
}
