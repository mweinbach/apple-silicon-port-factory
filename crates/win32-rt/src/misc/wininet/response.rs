//! Thread-local WinINet error information. Only Wine paths using
//! INTERNET_SetLastError update this slot. Ordinary Win32 SetLastError
//! and unrelated WinINet validation failures leave the slot intact.
//!
//! Adapted from Wine 12.0-rc2 dlls/wininet/{internet.c,wininet.spec}
//! (INTERNET_AllocThreadError, INTERNET_SetLastError and
//! InternetGetLastResponseInfoA/W). Copyright 1999 Corel Corporation,
//! 2002 CodeWeavers Inc., Jaco Greeff and TransGaming Technologies Inc.,
//! 2004 Mike McCormack for CodeWeavers. LGPL-2.1-or-later.

use super::fail;
use crate::types::{err, BOOL, LPSTR, LPWSTR, TRUE};
use std::cell::{Cell, RefCell};

thread_local! {
    // Wine distinguishes a thread with no slot from a slot with code zero.
    // URL, cache and read paths supply an error code only. FTP may also
    // publish the actual server reply for InternetGetLastResponseInfo.
    static RESPONSE_ERROR: Cell<Option<u32>> = const { Cell::new(None) };
    static SERVER_RESPONSE: RefCell<Option<String>> = const { RefCell::new(None) };
}

pub(in crate::misc) fn set_response_error(code: u32) {
    SERVER_RESPONSE.with(|value| value.replace(None));
    RESPONSE_ERROR.set(Some(code));
    crate::teb::set_last_error(code);
}

pub(in crate::misc) fn set_server_response(code: u32, text: String) {
    RESPONSE_ERROR.set(Some(code));
    SERVER_RESPONSE.with(|value| value.replace(Some(text)));
    crate::teb::set_last_error(code);
}

unsafe fn response(error: *mut u32, buffer: *mut u8, size: *mut u32, wide: bool) -> BOOL {
    if error.is_null() || size.is_null() {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    let Some(code) = RESPONSE_ERROR.get() else {
        error.write_unaligned(0);
        size.write_unaligned(0);
        return TRUE;
    };
    if let Some(text) = SERVER_RESPONSE.with(|slot| slot.borrow().clone()) {
        let chars = if wide {
            text.encode_utf16().count()
        } else {
            text.len()
        };
        let cap = size.read_unaligned() as usize;
        if buffer.is_null() || cap <= chars {
            size.write_unaligned(chars as u32 + 1);
            return fail(err::ERROR_INSUFFICIENT_BUFFER);
        }
        if wide {
            crate::strings::write_wide_z(buffer.cast(), cap, &text);
        } else {
            crate::strings::write_ansi_z(buffer, cap, &text);
        }
        error.write_unaligned(code);
        size.write_unaligned(chars as u32);
        return TRUE;
    }
    if buffer.is_null() {
        size.write_unaligned(0);
        return fail(err::ERROR_INSUFFICIENT_BUFFER);
    }
    let capacity = size.read_unaligned();
    error.write_unaligned(code);
    if capacity != 0 {
        if wide {
            // Wine returns the count from MultiByteToWideChar(..., -1, ...),
            // which includes the terminator even for an empty response.
            buffer.cast::<u16>().write_unaligned(0);
            size.write_unaligned(1);
        } else {
            buffer.write(0);
            size.write_unaligned(0);
        }
    }
    TRUE
}

pub unsafe extern "win64" fn InternetGetLastResponseInfoA(
    error: *mut u32,
    buffer: LPSTR,
    size: *mut u32,
) -> BOOL {
    response(error, buffer, size, false)
}

pub unsafe extern "win64" fn InternetGetLastResponseInfoW(
    error: *mut u32,
    buffer: LPWSTR,
    size: *mut u32,
) -> BOOL {
    response(error, buffer.cast(), size, true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::wininet::{GetUrlCacheConfigInfoA, InternetCreateUrlW, URL_COMPONENTSW};
    use crate::types::FALSE;
    use std::ptr::null_mut;

    #[test]
    fn wininet_response_slot_has_thread_lifetime_and_independent_error_codes() {
        unsafe {
            assert_eq!(GetUrlCacheConfigInfoA(null_mut(), null_mut(), 0), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            // A new thread must not see the previous thread's cache error.
            std::thread::spawn(|| {
                let mut error = 99;
                let mut size = 99;
                assert_eq!(
                    InternetGetLastResponseInfoA(&mut error, null_mut(), &mut size),
                    TRUE
                );
                assert_eq!((error, size), (0, 0));
                let mut url: URL_COMPONENTSW = std::mem::zeroed();
                url.dw_struct_size = std::mem::size_of::<URL_COMPONENTSW>() as u32;
                url.n_scheme = 3;
                assert_eq!(InternetCreateUrlW(&url, 0, null_mut(), &mut size), FALSE);
                assert_eq!(crate::teb::last_error(), err::ERROR_INSUFFICIENT_BUFFER);
                let mut text = [0x77; 2];
                size = 2;
                assert_eq!(
                    InternetGetLastResponseInfoA(&mut error, text.as_mut_ptr(), &mut size),
                    TRUE
                );
                assert_eq!((error, size), (err::ERROR_INSUFFICIENT_BUFFER, 0));
                assert_eq!(text, [0, 0x77]);
            })
            .join()
            .unwrap();

            crate::teb::set_last_error(999);
            let mut slots = [0x45u8; 11];
            let code = slots.as_mut_ptr().add(1).cast::<u32>();
            let size = slots.as_mut_ptr().add(6).cast::<u32>();
            assert_eq!(InternetGetLastResponseInfoW(code, null_mut(), size), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INSUFFICIENT_BUFFER);
            assert_eq!(size.read_unaligned(), 0);
            assert_eq!(code.read_unaligned(), 0x4545_4545);
            let mut text = [0x6au8; 4];
            let out = text.as_mut_ptr().add(1).cast::<u16>();
            assert_eq!(InternetGetLastResponseInfoW(code, out, size), TRUE);
            assert_eq!(code.read_unaligned(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(text, [0x6a; 4]);
            size.write_unaligned(1);
            assert_eq!(InternetGetLastResponseInfoW(code, out, size), TRUE);
            assert_eq!(code.read_unaligned(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(size.read_unaligned(), 1);
            assert_eq!(text, [0x6a, 0, 0, 0x6a]);
            assert_eq!((slots[0], slots[5], slots[10]), (0x45, 0x45, 0x45));

            assert_eq!(
                InternetGetLastResponseInfoA(null_mut(), null_mut(), size),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(InternetGetLastResponseInfoW(code, out, null_mut()), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
        }
    }
}
