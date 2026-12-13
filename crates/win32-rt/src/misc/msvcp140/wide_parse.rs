//! Wide conversions retained by the MSVC 14.x STL for binary compatibility.
//! Microsoft STL, stl/src/xwstod.cpp and xwstof.cpp. Capture only the CRT
//! parse error in *perr, then apply the decimal scale in destination precision.
//! long double and double have identical Win64 representations.

use crate::ucrt::{convert, errno};

unsafe fn parse<T>(perr: *mut i32, convert: impl FnOnce() -> T) -> T {
    let saved = errno::get();
    errno::set(0);
    let value = convert();
    // The three-argument entry points omit the optional status.
    if !perr.is_null() {
        perr.write_unaligned(errno::get());
    }
    errno::set(saved);
    value
}

pub(in crate::misc) unsafe extern "win64" fn wstodx(
    text: *const u16,
    end: *mut *const u16,
    pten: i32,
    perr: *mut i32,
) -> f64 {
    let value = parse(perr, || convert::wcstod(text, end));
    if pten == 0 {
        return value;
    }
    let factor = 10.0f64.powf(f64::from(pten));
    if factor.is_infinite() || factor == 0.0 {
        errno::set(errno::ERANGE);
    }
    value * factor
}

pub(in crate::misc) unsafe extern "win64" fn wstofx(
    text: *const u16,
    end: *mut *const u16,
    pten: i32,
    perr: *mut i32,
) -> f32 {
    let value = parse(perr, || convert::wcstof(text, end));
    if pten == 0 {
        return value;
    }
    let factor = 10.0f32.powf(pten as f32);
    if factor.is_infinite() || factor == 0.0 {
        errno::set(errno::ERANGE);
    }
    value * factor
}

pub(in crate::misc) unsafe extern "win64" fn wstod(
    text: *const u16,
    end: *mut *const u16,
    pten: i32,
) -> f64 {
    wstodx(text, end, pten, std::ptr::null_mut())
}

pub(in crate::misc) unsafe extern "win64" fn wstof(
    text: *const u16,
    end: *mut *const u16,
    pten: i32,
) -> f32 {
    wstofx(text, end, pten, std::ptr::null_mut())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null_mut, write_unaligned};

    #[test]
    fn odd_utf16_with_optional_status_and_nonnumeric_tail() {
        let mut bytes = [0xa5u8; 38];
        let mut result = [0xacu8; 16];
        let saved = errno::get();
        unsafe {
            let start = bytes.as_mut_ptr().add(1).cast::<u16>();
            let end = result.as_mut_ptr().add(1).cast::<*const u16>();
            let error = result.as_mut_ptr().add(11).cast::<i32>();
            for (i, c) in " -125Ω\0".encode_utf16().enumerate() {
                write_unaligned(start.add(i), c);
            }
            errno::set(77);
            assert_eq!(wstodx(start, end, -1, error), -12.5);
            assert_eq!(error.read_unaligned(), 0);
            assert_eq!(end.read_unaligned(), start.add(5));
            assert_eq!(wstod(start.add(5), end, 0), 0.0);
            assert_eq!(end.read_unaligned(), start.add(5));
            assert_eq!(wstof(start, null_mut(), 1), -1250.0);
            assert_eq!(errno::get(), 77);
            assert_eq!([result[0], result[9], result[10], result[15]], [0xac; 4]);
            assert_eq!([bytes[0], bytes[15]], [0xa5; 2]);
        }
        errno::set(saved);
    }

    #[test]
    fn parse_error_and_decimal_power_error_are_separate() {
        let saved = errno::get();
        let text: Vec<u16> = "1e70\0".encode_utf16().collect();
        let overflow: Vec<u16> = "1e999\0".encode_utf16().collect();
        let mut status = -1;
        errno::set(41);
        unsafe {
            assert!(wstofx(text.as_ptr(), null_mut(), 0, &mut status).is_infinite());
            assert_eq!((status, errno::get()), (errno::ERANGE, 41));
            assert!(wstodx(overflow.as_ptr(), null_mut(), 0, &mut status).is_infinite());
            assert_eq!((status, errno::get()), (errno::ERANGE, 41));
            assert!(wstodx(text.as_ptr(), null_mut(), 0, &mut status).is_finite());
            assert_eq!((status, errno::get()), (0, 41));
            assert!(wstodx(text.as_ptr(), null_mut(), i32::MAX, &mut status).is_infinite());
            assert_eq!((status, errno::get()), (0, errno::ERANGE));
            errno::set(41);
            assert_eq!(
                wstodx(text.as_ptr(), null_mut(), i32::MIN, &mut status),
                0.0
            );
            assert_eq!((status, errno::get()), (0, errno::ERANGE));
        }
        errno::set(saved);
    }
}
