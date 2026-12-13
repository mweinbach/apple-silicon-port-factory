//! DbgHelp symbol undecoration, adapted from Wine 12.0-rc2
//! dlls/dbghelp/symbol.c and dlls/msvcrt/undname.c. Copyright 1993 Eric
//! Youngdale, 2000 Jon Griffiths, 2004 Eric Pouech. LGPL-2.1-or-later.

use super::paths_local::read_limit;
use crate::kernel32::memory::inaccessible;
use crate::strings::{self, DEFAULT_MAX_STR_LEN};
use crate::types::*;
use crate::ucrt::undname::demangle_msvc;

fn undecorate(name: &str, flags: DWORD) -> String {
    // DbgHelp passes only a WORD of flags to __unDName. Use the same CRT
    // parser and fallback for unrecognized MSVC names in both entry points.
    demangle_msvc(name, flags & DWORD::from(WORD::MAX))
}

fn valid_buffers<T>(src: *const T, dst: *mut T, capacity: DWORD) -> bool {
    if dst.is_null() || capacity == 0 {
        return false;
    }
    // __unDName and MultiByteToWideChar take signed buffer lengths.
    if src.is_null() || capacity > i32::MAX as DWORD {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return false;
    }
    true
}

unsafe fn write_ansi_name(
    src: LPCSTR,
    limit: usize,
    dst: LPSTR,
    capacity: DWORD,
    flags: DWORD,
) -> DWORD {
    let readable = read_limit(src, limit);
    let input = strings::read_ansi_bytes_z(src, readable);
    if input.len() == readable {
        crate::teb::set_last_error(if readable < limit {
            err::ERROR_INVALID_PARAMETER
        } else {
            err::ERROR_INVALID_DATA
        });
        return 0;
    }
    // Snapshot before writing so in-place undecoration is safe. Unknown
    // byte strings must round-trip without lossy UTF-8 replacement.
    let bytes = match std::str::from_utf8(&input) {
        Ok(name) => undecorate(name, flags).into_bytes(),
        Err(_) => input,
    };
    let count = bytes.len().min(capacity as usize - 1);
    if inaccessible(dst as usize, count + 1, true).is_some() {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return 0;
    }
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), dst, count);
    dst.add(count).write_unaligned(0);
    count as DWORD
}

pub unsafe extern "win64" fn UnDecorateSymbolName(
    src: LPCSTR,
    dst: LPSTR,
    capacity: DWORD,
    flags: DWORD,
) -> DWORD {
    if !valid_buffers(src, dst, capacity) {
        return 0;
    }
    write_ansi_name(src, DEFAULT_MAX_STR_LEN, dst, capacity, flags)
}

pub unsafe extern "win64" fn UnDecorateSymbolNameW(
    src: LPCWSTR,
    dst: LPWSTR,
    capacity: DWORD,
    flags: DWORD,
) -> DWORD {
    if !valid_buffers(src, dst, capacity) {
        return 0;
    }
    // ACP is UTF-8. Convert the complete name before truncating in WCHARs.
    let limit = read_limit(src, DEFAULT_MAX_STR_LEN);
    let units = strings::read_wide_units_z(src, limit);
    if units.len() == limit || inaccessible(dst as usize, capacity as usize * 2, true).is_some() {
        crate::teb::set_last_error(if units.len() == DEFAULT_MAX_STR_LEN {
            err::ERROR_INVALID_DATA
        } else {
            err::ERROR_INVALID_PARAMETER
        });
        return 0;
    }
    let text = undecorate(&String::from_utf16_lossy(&units), flags);
    let (truncated, count) = strings::write_wide_trunc(&text, dst, capacity as usize);
    if truncated {
        // MultiByteToWideChar signals overflow even though DbgHelp returns
        // the length of the terminated prefix in the caller's buffer.
        crate::teb::set_last_error(err::ERROR_INSUFFICIENT_BUFFER);
    }
    // Wine also terminates the final slot on a successful short conversion.
    dst.add(capacity as usize - 1).write_unaligned(0);
    count as DWORD
}

pub unsafe extern "win64" fn SymUnDName64(symbol: *mut u8, dst: LPSTR, capacity: DWORD) -> BOOL {
    if !valid_buffers(symbol, dst, capacity) {
        return FALSE;
    }
    if inaccessible(symbol as usize, 28, false).is_some() {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    // IMAGEHLP_SYMBOL64 has a DWORD MaxNameLength at +24 followed by
    // the inline ANSI Name at +28. Allow callers supplying only the name
    // (Wine ignores the other fields), but honor a nonzero buffer bound.
    let max_name = symbol.add(24).cast::<DWORD>().read_unaligned() as usize;
    let limit = if max_name == 0 {
        DEFAULT_MAX_STR_LEN
    } else {
        max_name.min(DEFAULT_MAX_STR_LEN)
    };
    (write_ansi_name(symbol.add(28), limit, dst, capacity, 0) != 0) as BOOL
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};

    const UNDNAME_NAME_ONLY: DWORD = 0x1000;

    #[test]
    fn undecoration_exports_and_win64_alias_have_the_expected_abi() {
        let ansi: unsafe extern "win64" fn(LPCSTR, LPSTR, DWORD, DWORD) -> DWORD =
            UnDecorateSymbolName;
        let wide: unsafe extern "win64" fn(LPCWSTR, LPWSTR, DWORD, DWORD) -> DWORD =
            UnDecorateSymbolNameW;
        let symbol: unsafe extern "win64" fn(*mut u8, LPSTR, DWORD) -> BOOL = SymUnDName64;
        for (name, entry) in [
            ("UnDecorateSymbolName", ansi as *const ()),
            ("UnDecorateSymbolNameW", wide as *const ()),
            ("SymUnDName64", symbol as *const ()),
            ("SymUnDName", symbol as *const ()),
        ] {
            assert_eq!(crate::lookup("dbghelp.dll", name), Some(entry), "{name}");
        }
    }

    #[test]
    fn ansi_decodes_flags_truncates_in_place_and_preserves_unknown_bytes() {
        for (src, flags, expected) in [
            ("?add@math@@YAHHH@Z", 0, "int __cdecl math::add(int,int)"),
            ("?add@math@@YAHHH@Z", 0x0006, "math::add(int,int)"),
            ("?add@math@@YAHHH@Z", 0x1234_1000, "math::add"),
            // __unDNameEx's NO_PTR64 bit is outside DbgHelp's WORD of flags.
            ("PEAX", 0x0002_2000, "void * __ptr64"),
            (
                "??$convert@VWidget@ui@@@util@@YAXXZ",
                UNDNAME_NAME_ONLY,
                "util::convert<ui::Widget>",
            ),
            (
                "?read@Buf@@QEBAHXZ",
                0x0060,
                "public: int __cdecl Buf::read(void)",
            ),
            ("plain_c", 0, "plain_c"),
            ("?incomplete", 0, "?incomplete"),
        ] {
            let src = format!("{src}\0");
            let mut out = [0xcc; 80];
            unsafe {
                let count = UnDecorateSymbolName(src.as_ptr(), out.as_mut_ptr(), 80, flags);
                assert_eq!(count as usize, expected.len(), "{src:?}");
                assert_eq!(&out[..expected.len()], expected.as_bytes());
                assert_eq!(&out[expected.len()..][..2], &[0, 0xcc]);
            }
        }
        unsafe {
            let mut in_place = *b"?add@math@@YAHHH@Z\0";
            let p = in_place.as_mut_ptr();
            assert_eq!(UnDecorateSymbolName(p, p, 5, 0), 4);
            assert_eq!(&in_place[..6], b"int \0m");
            let mut raw = *b"bytes\xff\0";
            let p = raw.as_mut_ptr();
            assert_eq!(UnDecorateSymbolName(p, p, 7, 0), 6);
            assert_eq!(&raw, b"bytes\xff\0");
        }
    }

    #[test]
    fn wide_uses_unaligned_utf16_units_and_terminates_short_buffers() {
        unsafe {
            let mut source = [0u16; 40];
            let src = source.as_mut_ptr().cast::<u8>().add(1).cast::<u16>();
            strings::write_wide_z(src, 39, "?mix@ns@@YAXXZ");
            let mut storage = [0xccccu16; 16];
            let out = storage.as_mut_ptr().cast::<u8>().add(1).cast::<u16>();
            assert_eq!(UnDecorateSymbolNameW(src, out, 12, UNDNAME_NAME_ONLY), 7);
            assert_eq!(strings::read_wide_z(out, 12), "ns::mix");
            assert_eq!(out.add(8).read_unaligned(), 0xcccc);
            assert_eq!(out.add(11).read_unaligned(), 0);
            assert_eq!(out.add(12).read_unaligned(), 0xcccc);

            strings::write_wide_z(src, 39, "PEAX");
            assert_eq!(UnDecorateSymbolNameW(src, out, 15, 0x0002_2000), 14);
            assert_eq!(strings::read_wide_z(out, 15), "void * __ptr64");

            strings::write_wide_z(src, 39, "α🚀y");
            assert_eq!(UnDecorateSymbolNameW(src, out, 5, 0), 4);
            assert_eq!(strings::read_wide_z(out, 5), "α🚀y");
            crate::teb::set_last_error(0);
            assert_eq!(UnDecorateSymbolNameW(src, out, 4, 0), 3);
            assert_eq!(crate::teb::last_error(), err::ERROR_INSUFFICIENT_BUFFER);
            assert_eq!(strings::read_wide_z(out, 4), "α🚀");
        }
    }

    #[test]
    fn symbol_uses_inline_win64_name_and_returns_boolean() {
        unsafe {
            let mut storage = [0u64; 16];
            let sym = storage.as_mut_ptr().cast::<u8>().add(1);
            let raw = b"?x@C@@2HA\0";
            sym.cast::<DWORD>().write_unaligned(32);
            let max = sym.add(24).cast::<DWORD>();
            max.write_unaligned(raw.len() as DWORD);
            std::ptr::copy_nonoverlapping(raw.as_ptr(), sym.add(28), raw.len());
            let mut out = [0xcc; 40];
            assert_eq!(SymUnDName64(sym, out.as_mut_ptr(), 40), TRUE);
            assert_eq!(
                strings::read_ansi_z(out.as_ptr(), 40),
                "public: static int C::x"
            );
            assert_eq!(SymUnDName64(sym, out.as_mut_ptr(), 1), FALSE);
            assert_eq!(&out[..2], b"\0u");
            max.write_unaligned(raw.len() as DWORD - 1);
            out.fill(0xcc);
            crate::teb::set_last_error(0);
            assert_eq!(SymUnDName64(sym, out.as_mut_ptr(), 40), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_DATA);
            assert_eq!(out, [0xcc; 40]);

            max.write_unaligned(0);
            assert_eq!(SymUnDName64(sym, out.as_mut_ptr(), 4), TRUE);
            assert_eq!(&out[..5], b"pub\0\xcc");
            sym.add(28).write_unaligned(0);
            assert_eq!(SymUnDName64(sym, out.as_mut_ptr(), 4), FALSE);
            assert_eq!(out[0], 0);
        }
    }

    #[test]
    fn invalid_buffers_do_not_write_or_probe_a_missing_output() {
        unsafe {
            let mut out = [0xcc; 8];
            let mut wide = [0xcccc; 8];
            let text = strings::to_wide_z("test");
            crate::teb::set_last_error(0x55aa);
            assert_eq!(
                UnDecorateSymbolName(b"x\0".as_ptr(), out.as_mut_ptr(), 0, 0),
                0
            );
            assert_eq!(UnDecorateSymbolNameW(text.as_ptr(), null_mut(), 8, 0), 0);
            assert_eq!(crate::teb::last_error(), 0x55aa);
            assert_eq!(UnDecorateSymbolName(null(), out.as_mut_ptr(), 8, 0), 0);
            assert_eq!(UnDecorateSymbolNameW(null(), wide.as_mut_ptr(), 8, 0), 0);
            assert_eq!(SymUnDName64(null_mut(), out.as_mut_ptr(), 8), FALSE);
            assert_eq!(
                UnDecorateSymbolNameW(text.as_ptr(), wide.as_mut_ptr(), DWORD::MAX, 0),
                0
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(out, [0xcc; 8]);
            assert_eq!(wide, [0xcccc; 8]);
        }
    }
}
