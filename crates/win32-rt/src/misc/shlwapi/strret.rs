//! STRRET and GUID conversions adapted from Wine 12.0-rc2
//! dlls/shlwapi/string.c (Copyright 1998 Juergen Schmied, 2002 Jon Griffiths)
//! and dlls/shlwapi/ordinal.c (Copyright 1997 Marcus Meissner,
//! 1998 Jürgen Schmied, 2001-2003 Jon Griffiths).
//! SPDX-License-Identifier: LGPL-2.1-or-later

use crate::kernel32::string::{mb_to_wide, wide_to_mb};
use crate::misc::ole32::{
    CLSIDFromProgID, CLSIDFromString, CoTaskMemAlloc, CoTaskMemFree, StringFromGUID2,
};
use crate::misc::oleaut32::SysAllocStringLen;
use crate::misc::shell32::{accessible, checked_units};
use crate::strings::{cstr_slice, DEFAULT_MAX_STR_LEN};
use crate::types::*;
use std::ptr::{copy_nonoverlapping, null_mut};

const E_NOT_SUFFICIENT_BUFFER: HRESULT = 0x8007_007a_u32 as i32;

// In the Win64 STRRET, the union has pointer alignment even for CSTR and
// OFFSET values. Keep inline ANSI strings as bytes so an A-to-A conversion
// preserves the original encoding, including noncanonical byte sequences.
enum ShellText {
    Ansi(Vec<u8>),
    Wide(Vec<u16>),
}

impl ShellText {
    unsafe fn take(src: *mut u8, pidl: *const u8) -> Option<Self> {
        if !accessible(src, 4, false) {
            return None;
        }
        let data = src.wrapping_add(8);
        let (p, limit) = match src.cast::<u32>().read_unaligned() {
            0 => {
                if !accessible(src, 16, false) || !accessible(data, 8, true) {
                    return None;
                }
                let field = data.cast::<LPWSTR>();
                let p = field.read_unaligned();
                let text = checked_units(p, DEFAULT_MAX_STR_LEN).ok()?;
                if text.len() == DEFAULT_MAX_STR_LEN {
                    return None;
                }
                // Clear the slot before freeing, as an IMallocSpy can reenter.
                field.write_unaligned(null_mut());
                CoTaskMemFree(p.cast());
                return Some(Self::Wide(text));
            }
            1 if accessible(src, 12, false) && accessible(pidl, 2, false) => {
                let offset = data.cast::<u32>().read_unaligned() as usize;
                let advertised = pidl.cast::<u16>().read_unaligned() as usize;
                let size = crate::heap::size(pidl.cast_mut().cast())
                    .map_or(advertised, |extent| advertised.min(extent));
                if offset >= size || !accessible(pidl, offset + 1, false) {
                    return None;
                }
                (pidl.add(offset), size - offset)
            }
            2 if accessible(src, 8 + 260, false) => (data.cast_const(), 260),
            _ => return None,
        };
        let text = checked_units(p, limit).ok()?;
        (text.len() < limit).then_some(Self::Ansi(text))
    }

    unsafe fn ansi(self) -> Option<Vec<u8>> {
        match self {
            Self::Ansi(s) => Some(s),
            Self::Wide(s) => wide_to_mb(0, 0, &s, None).ok().map(|(bytes, _)| bytes),
        }
    }

    unsafe fn wide(self) -> Option<Vec<u16>> {
        match self {
            Self::Wide(s) => Some(s),
            Self::Ansi(s) => mb_to_wide(0, 0, &s).ok(),
        }
    }
}

unsafe fn copy_text<T: Copy + Default>(dst: *mut T, text: &[T], capacity: usize) {
    let n = text.len().min(capacity - 1);
    copy_nonoverlapping(
        text.as_ptr().cast::<u8>(),
        dst.cast(),
        n * std::mem::size_of::<T>(),
    );
    dst.add(n).write_unaligned(T::default());
}

unsafe fn task_string<T: Copy + Default>(text: &[T], out: *mut *mut T) -> HRESULT {
    let Some(bytes) = text
        .len()
        .checked_add(1)
        .and_then(|n| n.checked_mul(std::mem::size_of::<T>()))
    else {
        return E_OUTOFMEMORY;
    };
    let dst = CoTaskMemAlloc(bytes).cast::<T>();
    if dst.is_null() {
        return E_OUTOFMEMORY;
    }
    copy_text(dst, text, text.len() + 1);
    out.write_unaligned(dst);
    S_OK
}

pub unsafe extern "win64" fn StrRetToBufA(
    src: *mut u8,
    pidl: *const u8,
    dst: LPSTR,
    cap: u32,
) -> HRESULT {
    if cap == 0 || !accessible(dst, 1, true) {
        return E_FAIL;
    }
    dst.write(0);
    let Some(text) = ShellText::take(src, pidl).and_then(|s| s.ansi()) else {
        return E_FAIL;
    };
    if !accessible(dst, (text.len() + 1).min(cap as usize), true) {
        return E_FAIL;
    }
    copy_text(dst, &text, cap as usize);
    S_OK
}

pub unsafe extern "win64" fn StrRetToBufW(
    src: *mut u8,
    pidl: *const u8,
    dst: LPWSTR,
    cap: u32,
) -> HRESULT {
    if cap == 0 || !accessible(dst, 1, true) {
        return E_FAIL;
    }
    dst.write_unaligned(0);
    let Some(text) = ShellText::take(src, pidl) else {
        return E_FAIL;
    };
    // Native treats a short buffer differently for WSTR versus inline ANSI.
    let owned = matches!(text, ShellText::Wide(_));
    let Some(wide) = text.wide() else {
        return E_FAIL;
    };
    if !accessible(dst, (wide.len() + 1).min(cap as usize), true) {
        return E_FAIL;
    }
    copy_text(dst, &wide, cap as usize);
    if owned && wide.len() >= cap as usize {
        dst.write_unaligned(0);
        return E_NOT_SUFFICIENT_BUFFER;
    }
    S_OK
}

pub unsafe extern "win64" fn StrRetToStrA(
    src: *mut u8,
    pidl: *const u8,
    out: *mut LPSTR,
) -> HRESULT {
    if out.is_null() {
        return E_FAIL;
    }
    out.write_unaligned(null_mut());
    let Some(bytes) = ShellText::take(src, pidl).and_then(|s| s.ansi()) else {
        return E_FAIL;
    };
    task_string(&bytes, out)
}

pub unsafe extern "win64" fn StrRetToStrW(
    src: *mut u8,
    pidl: *const u8,
    out: *mut LPWSTR,
) -> HRESULT {
    if out.is_null() {
        return E_FAIL;
    }
    out.write_unaligned(null_mut());
    let Some(wide) = ShellText::take(src, pidl).and_then(|s| s.wide()) else {
        return E_FAIL;
    };
    task_string(&wide, out)
}

pub unsafe extern "win64" fn StrRetToBSTR(
    src: *mut u8,
    pidl: *const u8,
    out: *mut LPWSTR,
) -> HRESULT {
    if out.is_null() {
        return E_FAIL;
    }
    out.write_unaligned(null_mut());
    let Some(wide) = ShellText::take(src, pidl).and_then(|s| s.wide()) else {
        return E_FAIL;
    };
    let Ok(n) = u32::try_from(wide.len()) else {
        return E_OUTOFMEMORY;
    };
    let b = SysAllocStringLen(wide.as_ptr(), n);
    if b.is_null() {
        return E_OUTOFMEMORY;
    }
    out.write_unaligned(b);
    S_OK
}

pub unsafe extern "win64" fn SHStringFromGUIDW(guid: *const u8, dst: LPWSTR, cap: i32) -> i32 {
    let mut wide = [0_u16; 39];
    if dst.is_null() || cap < 39 || StringFromGUID2(guid, wide.as_mut_ptr(), 39) != 39 {
        return 0;
    }
    copy_nonoverlapping(wide.as_ptr().cast::<u8>(), dst.cast(), 78);
    39
}

pub unsafe extern "win64" fn SHStringFromGUIDA(guid: *const u8, dst: LPSTR, cap: i32) -> i32 {
    let mut wide = [0_u16; 39];
    if dst.is_null() || cap < 39 || StringFromGUID2(guid, wide.as_mut_ptr(), 39) != 39 {
        return 0;
    }
    for (i, unit) in wide.into_iter().enumerate() {
        dst.add(i).write(unit as u8);
    }
    39
}

pub unsafe extern "win64" fn GUIDFromStringA(src: LPCSTR, out: *mut u8) -> BOOL {
    if src.is_null() {
        return FALSE;
    }
    let Ok(mut wide) = mb_to_wide(0, 0, cstr_slice(src)) else {
        return FALSE;
    };
    if wide.len() >= 40 {
        return FALSE;
    }
    wide.push(0);
    GUIDFromStringW(wide.as_ptr(), out)
}

pub unsafe extern "win64" fn GUIDFromStringW(src: LPCWSTR, out: *mut u8) -> BOOL {
    (CLSIDFromString(src, out) >= 0) as BOOL
}

pub unsafe extern "win64" fn CLSIDFromStringWrap(src: LPCWSTR, out: *mut u8) -> HRESULT {
    CLSIDFromString(src, out)
}

pub unsafe extern "win64" fn CLSIDFromProgIDWrap(src: LPCWSTR, out: *mut u8) -> HRESULT {
    CLSIDFromProgID(src, out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::oleaut32::{SysFreeString, SysStringLen};
    use crate::strings::{from_wide, to_wide};
    use std::ptr::null;

    #[test]
    fn packed_inline_and_offset_strings_have_distinct_ownership() {
        unsafe {
            let mut storage = [0_u8; 273];
            let src = storage.as_mut_ptr().add(1);
            src.cast::<u32>().write_unaligned(2);
            copy_nonoverlapping(b"hello\0".as_ptr(), src.add(8), 6);
            let mut packed = [0xccu8; 10];
            let p = packed.as_mut_ptr().add(1).cast::<u16>();
            assert_eq!(StrRetToBufW(src, null(), p, 4), S_OK);
            assert_eq!(from_wide(p), "hel");
            assert_eq!((packed[0], packed[9]), (0xcc, 0xcc));
            let mut ret = null_mut();
            assert_eq!(StrRetToStrA(src, null(), &mut ret), S_OK);
            assert_eq!(cstr_slice(ret), b"hello");
            CoTaskMemFree(ret.cast());
            src.cast::<u32>().write_unaligned(1);
            src.add(8).cast::<u32>().write_unaligned(3);
            let item = [8, 0, 1, b'c', b'a', b't', b's', 0, 0, 0];
            let mut b = null_mut();
            assert_eq!(StrRetToBSTR(src, item.as_ptr(), &mut b), S_OK);
            assert_eq!(SysStringLen(b), 4);
            assert_eq!(from_wide(b), "cats");
            SysFreeString(b);
            src.add(8).cast::<u32>().write_unaligned(8);
            assert_eq!(StrRetToStrW(src, item.as_ptr(), &mut b), E_FAIL);
            assert!(b.is_null());
            assert_eq!(StrRetToStrW(src, null(), &mut b), E_FAIL);
        }
    }

    #[test]
    fn wide_string_is_consumed_once_even_on_short_output() {
        unsafe {
            let mut storage = [0_u8; 272];
            let p = storage.as_mut_ptr();
            let slot = p.add(8).cast::<LPWSTR>();
            assert_eq!(task_string(&to_wide("hello"), slot), S_OK);
            let mut buf = [0xccu16; 4];
            assert_eq!(StrRetToBufW(p, null(), buf.as_mut_ptr(), 0), E_FAIL);
            assert!(!slot.read_unaligned().is_null());
            assert_eq!(
                StrRetToBufW(p, null(), buf.as_mut_ptr(), 3),
                E_NOT_SUFFICIENT_BUFFER
            );
            assert_eq!((buf[0], buf[3]), (0, 0xcc));
            assert!(slot.read_unaligned().is_null());
            assert_eq!(StrRetToBufW(p, null(), buf.as_mut_ptr(), 3), E_FAIL);
            assert_eq!(task_string(&to_wide("café"), slot), S_OK);
            let mut bytes = [0xcc; 10];
            let out = bytes.as_mut_ptr().add(1).cast::<LPSTR>();
            assert_eq!(StrRetToStrA(p, null(), out), S_OK);
            assert_eq!(cstr_slice(out.read_unaligned()), "café".as_bytes());
            CoTaskMemFree(out.read_unaligned().cast());
            assert_eq!((bytes[0], bytes[9]), (0xcc, 0xcc));
        }
    }

    #[test]
    fn guid_round_trip_preserves_endianness_and_includes_terminator() {
        unsafe {
            let guid = [
                0x78, 0x56, 0x34, 0x12, 0xcd, 0xab, 0x10, 0xfe, 1, 2, 3, 4, 5, 6, 7, 8,
            ];
            let mut bytes = [0xccu8; 40];
            assert_eq!(SHStringFromGUIDA(guid.as_ptr(), bytes.as_mut_ptr(), 38), 0);
            assert_eq!(bytes[0], 0xcc);
            assert_eq!(SHStringFromGUIDA(guid.as_ptr(), bytes.as_mut_ptr(), 39), 39);
            assert_eq!(&bytes[..39], b"{12345678-ABCD-FE10-0102-030405060708}\0");
            assert_eq!(bytes[39], 0xcc);
            let mut parsed = [0; 16];
            assert_eq!(GUIDFromStringA(bytes.as_ptr(), parsed.as_mut_ptr()), TRUE);
            assert_eq!(parsed, guid);
            let mut wide = [0xccu8; 80];
            let p = wide.as_mut_ptr().add(1).cast::<u16>();
            assert_eq!(SHStringFromGUIDW(guid.as_ptr(), p, 39), 39);
            assert_eq!(GUIDFromStringW(p, parsed.as_mut_ptr()), TRUE);
            assert_eq!(parsed, guid);
            assert_eq!((wide[0], wide[79]), (0xcc, 0xcc));
            assert_eq!(
                GUIDFromStringA(b"{invalid}\0".as_ptr(), parsed.as_mut_ptr()),
                FALSE
            );
        }
    }
}
