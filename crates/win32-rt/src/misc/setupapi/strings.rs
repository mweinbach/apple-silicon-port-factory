//! SetupAPI's process-heap string helpers and non-interactive mode.
//! Adapted from Wine 12.0-rc2 dlls/setupapi/misc.c and setupapi.spec.
//! Copyright 2005 Eric Kohl, 2007 Hans Leidekker.
//! SPDX-License-Identifier: LGPL-2.1-or-later
use super::{set_err, ERROR_INVALID_PARAMETER};
use crate::kernel32::string::{mb_to_wide, wide_to_mb};
use crate::strings::{cstr_slice, wcslen, wide_vec_unaligned};
use crate::types::*;
use crate::ucrt::heap;
use std::ptr::{copy_nonoverlapping, null_mut};
use std::sync::atomic::{AtomicI32, Ordering};

mod table;
pub use table::*;

pub use self::{MyFree as pSetupFree, MyMalloc as pSetupMalloc, MyRealloc as pSetupRealloc};

pub unsafe extern "win64" fn MyMalloc(size: u32) -> LPVOID {
    heap::malloc(size as usize)
}

pub unsafe extern "win64" fn MyFree(mem: LPVOID) {
    heap::free(mem)
}

pub unsafe extern "win64" fn MyRealloc(mem: LPVOID, size: u32) -> LPVOID {
    heap::realloc(mem, size as usize)
}

// ANSI and wide captures have the same ownership. Count the terminator in
// bytes before narrowing to MyMalloc's DWORD, and never copy a typed guest slice.
unsafe fn capture_units<T: Copy + Default>(src: *const T, count: usize) -> *mut T {
    let Some(size) = count
        .checked_add(1)
        .and_then(|n| n.checked_mul(std::mem::size_of::<T>()))
        .and_then(|n| u32::try_from(n).ok())
    else {
        set_err(err::ERROR_NOT_ENOUGH_MEMORY);
        return null_mut();
    };
    let out = MyMalloc(size).cast::<T>();
    if !out.is_null() {
        copy_nonoverlapping(
            src.cast::<u8>(),
            out.cast::<u8>(),
            count * std::mem::size_of::<T>(),
        );
        out.add(count).write_unaligned(T::default());
    }
    out
}

pub unsafe extern "win64" fn DuplicateString(src: LPCWSTR) -> LPWSTR {
    if src.is_null() {
        return null_mut();
    }
    capture_units(src, wcslen(src))
}

pub unsafe extern "win64" fn MultiByteToUnicode(src: LPCSTR, code_page: u32) -> LPWSTR {
    if src.is_null() {
        set_err(ERROR_INVALID_PARAMETER);
        return null_mut();
    }
    match mb_to_wide(code_page, 0, cstr_slice(src)) {
        Ok(units) => capture_units(units.as_ptr(), units.len()),
        Err(code) => {
            set_err(code);
            null_mut()
        }
    }
}

pub unsafe extern "win64" fn UnicodeToMultiByte(src: LPCWSTR, code_page: u32) -> LPSTR {
    if src.is_null() {
        set_err(ERROR_INVALID_PARAMETER);
        return null_mut();
    }
    match wide_to_mb(code_page, 0, &wide_vec_unaligned(src), None) {
        Ok((bytes, _)) => capture_units(bytes.as_ptr(), bytes.len()),
        Err(code) => {
            set_err(code);
            null_mut()
        }
    }
}

unsafe fn capture_arg<T>(
    src: *const T,
    out: *mut LPWSTR,
    convert: impl FnOnce(*const T) -> LPWSTR,
) -> u32 {
    if out.is_null() || src.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let copy = convert(src);
    out.write_unaligned(copy);
    if copy.is_null() {
        err::ERROR_NOT_ENOUGH_MEMORY
    } else {
        err::ERROR_SUCCESS
    }
}

pub unsafe extern "win64" fn CaptureStringArg(src: LPCWSTR, out: *mut LPWSTR) -> u32 {
    capture_arg(src, out, |s| DuplicateString(s))
}

pub unsafe extern "win64" fn CaptureAndConvertAnsiArg(src: LPCSTR, out: *mut LPWSTR) -> u32 {
    capture_arg(src, out, |s| MultiByteToUnicode(s, 0))
}

static NON_INTERACTIVE: AtomicI32 = AtomicI32::new(FALSE);

pub unsafe extern "win64" fn SetupGetNonInteractiveMode() -> BOOL {
    NON_INTERACTIVE.load(Ordering::SeqCst)
}

pub unsafe extern "win64" fn SetupSetNonInteractiveMode(enabled: BOOL) -> BOOL {
    NON_INTERACTIVE.swap(enabled, Ordering::SeqCst)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::{from_ansi, from_wide, to_wide_z};

    #[test]
    fn captures_are_owned_and_heap_aliases_interoperate() {
        unsafe {
            let p = pSetupRealloc(null_mut(), 5);
            assert!(!p.is_null());
            p.cast::<u8>().add(4).write_unaligned(0x7e);
            let grown = MyRealloc(p, 64);
            assert!(!grown.is_null());
            assert_eq!(grown.cast::<u8>().add(4).read_unaligned(), 0x7e);
            pSetupFree(grown);

            let mut src = [0u8; 12];
            let odd = src.as_mut_ptr().add(1).cast::<u16>();
            odd.write_unaligned(0xd800);
            odd.add(1).write_unaligned(0x3bb);
            let mut dst = [0xa5u8; 10];
            let out = dst.as_mut_ptr().add(1).cast::<LPWSTR>();
            assert_eq!(CaptureStringArg(odd, out), 0);
            odd.write_unaligned(0);
            let owned = out.read_unaligned();
            assert_eq!(wide_vec_unaligned(owned), [0xd800, 0x3bb]);
            assert_eq!((dst[0], dst[9]), (0xa5, 0xa5));
            MyFree(owned.cast());
            assert_eq!(CaptureStringArg(odd, null_mut()), ERROR_INVALID_PARAMETER);
            assert_eq!(
                CaptureAndConvertAnsiArg(std::ptr::null(), out),
                ERROR_INVALID_PARAMETER
            );
        }
    }

    #[test]
    fn captures_convert_utf8_and_reject_unknown_code_pages() {
        unsafe {
            let input = "aé🐚\0";
            let mut captured = null_mut();
            assert_eq!(CaptureAndConvertAnsiArg(input.as_ptr(), &mut captured), 0);
            assert_eq!(from_wide(captured), "aé🐚");
            let bytes = UnicodeToMultiByte(captured, 65001);
            assert_eq!(from_ansi(bytes), "aé🐚");
            MyFree(bytes.cast());
            MyFree(captured.cast());
            let empty = UnicodeToMultiByte(to_wide_z("").as_ptr(), 65001);
            assert!(!empty.is_null());
            assert_eq!(empty.read_unaligned(), 0);
            MyFree(empty.cast());
            assert!(MultiByteToUnicode(input.as_ptr(), u32::MAX).is_null());
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_PARAMETER);
        }
    }

    #[test]
    fn setup_mode_returns_previous_setting_and_aliases_resolve() {
        unsafe {
            let before = SetupGetNonInteractiveMode();
            let previous = SetupSetNonInteractiveMode(TRUE);
            let current = SetupGetNonInteractiveMode();
            let restored = SetupSetNonInteractiveMode(before);
            assert_eq!((previous, current, restored), (before, TRUE, TRUE));
            assert_eq!(SetupGetNonInteractiveMode(), before);
        }
        let _: unsafe extern "win64" fn(u32) -> LPVOID = pSetupMalloc;
        let _: unsafe extern "win64" fn(LPVOID, u32) -> LPVOID = pSetupRealloc;
        for (name, target) in [
            ("pSetupMalloc", MyMalloc as *const ()),
            ("pSetupRealloc", MyRealloc as *const ()),
            ("pSetupFree", MyFree as *const ()),
            (
                "CaptureAndConvertAnsiArg",
                CaptureAndConvertAnsiArg as *const (),
            ),
        ] {
            assert_eq!(crate::lookup("setupapi.dll", name), Some(target), "{name}");
        }
    }
}
