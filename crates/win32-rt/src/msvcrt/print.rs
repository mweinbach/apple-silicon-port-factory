//! Win64 printf entry points for crtdll, msvcrt and msvcr120.
//!
//! Calling conventions, truncation and stream routing adapted from Wine 12.0-rc2,
//! dlls/msvcrt/{wcs.c,printf.h,file.c,console.c,errno.c} and include/msvcrt/{stdio.h,corecrt_wstdio.h}.
//! Copyright 1999 Alexandre Julliard, 2000 Jon Griffiths, 2011 Piotr Caban for
//! CodeWeavers, 1996,1998 Marcus Meissner, 1996 Jukka Iivonen, 1997,2000 Uwe
//! Bonnes, 2004 Eric Pouech and 2004 Juan Lang.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use crate::ucrt::{conio, errno, locale, printf, stdio};
use crate::va::{win64_varargs_thunk, VaList};
use std::ffi::c_void;
use std::ptr::{null, null_mut};

type Locale = *mut c_void;
type Stream = *mut c_void;

// Both legacy generations use process-wide handlers. Only msvcr120 fails
// fatally when none is installed. Leave the UCRT thread-local policy alone.
#[derive(Clone, Copy)]
enum Crt {
    Pre80,
    Msvcr120,
}

enum Mode {
    Plain,
    Secure,
    Indexed,
}

trait Unit: Copy + From<u8> {
    fn format(fmt: *const Self) -> printf::Fmt;
    fn from_unit(unit: u32) -> Self;
    unsafe fn stream(file: Stream, data: &[Self], loc: Locale) -> Option<i32>;
    unsafe fn console(data: &[Self]) -> bool;
}

impl Unit for u8 {
    fn format(fmt: *const Self) -> printf::Fmt {
        printf::Fmt::Narrow(fmt)
    }

    fn from_unit(unit: u32) -> Self {
        unit as u8
    }

    unsafe fn stream(file: Stream, data: &[Self], _: Locale) -> Option<i32> {
        stdio::try_write_stream_bytes(file, data)
    }

    unsafe fn console(data: &[Self]) -> bool {
        conio::write_console_bytes(data)
    }
}

impl Unit for u16 {
    fn format(fmt: *const Self) -> printf::Fmt {
        printf::Fmt::Wide(fmt)
    }

    fn from_unit(unit: u32) -> Self {
        unit as u16
    }

    unsafe fn stream(file: Stream, data: &[Self], loc: Locale) -> Option<i32> {
        stdio::try_write_stream_wide_cp(file, data, locale::locale_obj_cp(loc))
    }

    unsafe fn console(data: &[Self]) -> bool {
        conio::write_console_wide(data)
    }
}

impl Crt {
    fn invalid(self, error: i32, what: &str) -> i32 {
        errno::set(error);
        match self {
            Self::Pre80 => unsafe {
                crate::msvcrt::_invalid_parameter(null(), null(), null(), 0, 0);
            },
            Self::Msvcr120 => super::compat::msvcr120_invalid_parameter(what),
        }
        -1
    }

    unsafe fn format<T: Unit>(
        self,
        fmt: *const T,
        loc: Locale,
        va: *const u8,
        mode: Mode,
        limit: usize,
    ) -> Option<(Vec<T>, usize)> {
        let opts = printf::LEGACY_WIDE_SPECIFIERS
            | printf::LEGACY_MSVCRT_COMPATIBILITY
            | super::exponent_flags();
        // The logical length includes all padding, even for a tiny
        // destination or a count-only call. Streams retain every unit.
        let (units, total) = match printf::format_legacy_bounded(
            T::format(fmt),
            opts,
            loc,
            va,
            matches!(mode, Mode::Indexed),
            matches!(mode, Mode::Secure),
            matches!(self, Crt::Pre80),
            limit,
        ) {
            Ok(pair) => pair,
            Err(printf::LegacyFormatError::InvalidParameter) => {
                self.invalid(errno::EINVAL, "printf: invalid format or arguments");
                return None;
            }
            Err(printf::LegacyFormatError::Conversion) => return None,
        };
        if total > i32::MAX as usize {
            errno::set(errno::ERANGE);
            return None;
        }
        Some((units.into_iter().map(T::from_unit).collect(), total))
    }

    // Filling the last slot exactly succeeds without a trailing NUL.
    // A null destination is Wine's counting sink, even with INT_MAX.
    unsafe fn bounded<T: Unit>(
        self,
        dst: *mut T,
        size: usize,
        fmt: *const T,
        loc: Locale,
        va: *const u8,
        mode: Mode,
    ) -> i32 {
        let retain = if dst.is_null() { 0 } else { size };
        let Some((units, total)) = self.format(fmt, loc, va, mode, retain) else {
            return -1;
        };
        if dst.is_null() {
            return total as i32;
        }
        printf::store_counted(
            &units,
            total,
            dst,
            size,
            printf::LEGACY_VSPRINTF_NULL_TERMINATION,
        )
    }

    // No count means sprintf_s, where the complete result including NUL
    // must fit. In contrast, _TRUNCATE and counts below size permit a
    // terminated prefix and report clipping without setting ERANGE.
    unsafe fn checked<T: Unit>(
        self,
        dst: *mut T,
        size: usize,
        count: Option<usize>,
        fmt: *const T,
        loc: Locale,
        va: *const u8,
    ) -> i32 {
        if fmt.is_null() {
            return self.invalid(errno::EINVAL, "printf: null format");
        }
        if dst.is_null() && size == 0 && count == Some(0) {
            return 0;
        }
        if dst.is_null() || size == 0 {
            return self.invalid(errno::EINVAL, "printf: invalid output buffer");
        }
        let (capacity, allow_clip) = match count {
            Some(usize::MAX) => (size, true),
            Some(n) if n < size => (n + 1, true),
            _ => (size, false),
        };
        let Some((units, total)) = self.format(fmt, loc, va, Mode::Secure, capacity) else {
            dst.write_unaligned(T::from(0));
            return -1;
        };
        if !allow_clip && total >= size {
            dst.write_unaligned(T::from(0));
            return self.invalid(errno::ERANGE, "printf: output buffer too small");
        }
        // Without the legacy termination bit, store reserves a NUL and
        // returns -2 for clipping. Legacy callers expect -1 in that case.
        printf::store_counted(&units, total, dst, capacity, 0).max(-1)
    }

    unsafe fn stream<T: Unit>(
        self,
        file: Stream,
        fmt: *const T,
        loc: Locale,
        va: *const u8,
        mode: Mode,
    ) -> i32 {
        if file.is_null() {
            return self.invalid(errno::EINVAL, "printf: null stream");
        }
        let Some((units, _)) = self.format(fmt, loc, va, mode, usize::MAX) else {
            return -1;
        };
        T::stream(file, &units, loc)
            .unwrap_or_else(|| self.invalid(errno::EINVAL, "printf: invalid stream"))
    }

    unsafe fn console<T: Unit>(self, fmt: *const T, loc: Locale, va: *const u8, mode: Mode) -> i32 {
        let Some((units, _)) = self.format(fmt, loc, va, mode, usize::MAX) else {
            return -1;
        };
        if units.is_empty() || T::console(&units) {
            units.len() as i32
        } else {
            -1
        }
    }
}

// stdout is a CRT FILE, separate from the active Win32 console handle.
unsafe fn stdout() -> Stream {
    stdio::__acrt_iob_func(1).cast()
}

// Read one Win64 slot per pointer or integer, including a locale that may
// live beyond the four home slots. Casting also discards the high bits of
// a 32-bit count. Leave the remaining arguments, including FP bits, intact.
macro_rules! printf_pair {
    ($var:ident, $entry:ident => $list:ident($($arg:ident: $ty:ty),+; $va:ident) $body:block) => {
        pub unsafe extern "win64" fn $list($($arg: $ty,)+ $va: *const u8) -> i32 $body
        printf_pair!($var, $entry => $list($($arg: $ty),+));
    };
    ($var:ident, $entry:ident => $list:ident($($arg:ident: $ty:ty),+)) => {
        pub(crate) unsafe extern "win64" fn $entry(slots: *const u64) -> i32 {
            let mut args = VaList::new(slots.cast());
            $(let $arg = args.next_u64() as $ty;)+
            $list($($arg,)+ args.as_ptr())
        }

        win64_varargs_thunk!($var => $entry);
    };
}

// Generate only the entry points shared by both generations. The DLL
// tables select their version without changing process or thread state.
macro_rules! shared_entries {
    ($crt:expr) => {
        printf_pair!(_snprintf, snprintf_args => _vsnprintf(
            dst: *mut u8, size: usize, fmt: *const u8; va
        ) {
            _vsnprintf_l(dst, size, fmt, null_mut(), va)
        });
        printf_pair!(_snwprintf, snwprintf_args => _vsnwprintf(
            dst: *mut u16, size: usize, fmt: *const u16; va
        ) {
            _vsnwprintf_l(dst, size, fmt, null_mut(), va)
        });
        printf_pair!(sprintf, sprintf_args => vsprintf(dst: *mut u8, fmt: *const u8; va) {
            _vsprintf_l(dst, fmt, null_mut(), va)
        });
        printf_pair!(swprintf, swprintf_args => vswprintf(dst: *mut u16, fmt: *const u16; va) {
            _vswprintf_l(dst, fmt, null_mut(), va)
        });
        printf_pair!(sprintf_s, sprintf_s_args => vsprintf_s(
            dst: *mut u8, size: usize, fmt: *const u8; va
        ) {
            _vsprintf_s_l(dst, size, fmt, null_mut(), va)
        });
        printf_pair!(swprintf_s, swprintf_s_args => vswprintf_s(
            dst: *mut u16, size: usize, fmt: *const u16; va
        ) {
            _vswprintf_s_l(dst, size, fmt, null_mut(), va)
        });
        printf_pair!(fprintf, fprintf_args => vfprintf(file: Stream, fmt: *const u8; va) {
            _vfprintf_l(file, fmt, null_mut(), va)
        });
        printf_pair!(fwprintf, fwprintf_args => vfwprintf(file: Stream, fmt: *const u16; va) {
            _vfwprintf_l(file, fmt, null_mut(), va)
        });
        printf_pair!(printf, printf_args => vprintf(fmt: *const u8; va) {
            vfprintf(stdout(), fmt, va)
        });
        printf_pair!(wprintf, wprintf_args => vwprintf(fmt: *const u16; va) {
            vfwprintf(stdout(), fmt, va)
        });

        printf_pair!(_snprintf_l, snprintf_l_args => _vsnprintf_l(
            dst: *mut u8, size: usize, fmt: *const u8, locale: Locale; va
        ) {
            $crt.bounded(dst, size, fmt, locale, va, Mode::Plain)
        });
        printf_pair!(_snwprintf_l, snwprintf_l_args => _vsnwprintf_l(
            dst: *mut u16, size: usize, fmt: *const u16, locale: Locale; va
        ) {
            $crt.bounded(dst, size, fmt, locale, va, Mode::Plain)
        });
        printf_pair!(_sprintf_l, sprintf_l_args => _vsprintf_l(
            dst: *mut u8, fmt: *const u8, locale: Locale; va
        ) {
            _vsnprintf_l(dst, i32::MAX as usize, fmt, locale, va)
        });

        // The pre-UCRT spelling takes no capacity.
        pub unsafe extern "win64" fn _vswprintf_l(dst: *mut u16, fmt: *const u16, locale: Locale, va: *const u8) -> i32 {
            _vsnwprintf_l(dst, i32::MAX as usize, fmt, locale, va)
        }
        printf_pair!(_scprintf_l, scprintf_l_args => _vscprintf_l(fmt: *const u8, locale: Locale; va) {
            _vsnprintf_l(null_mut(), 0, fmt, locale, va)
        });
        printf_pair!(_scwprintf_l, scwprintf_l_args => _vscwprintf_l(fmt: *const u16, locale: Locale; va) {
            _vsnwprintf_l(null_mut(), 0, fmt, locale, va)
        });
        printf_pair!(_scprintf, scprintf_args => _vscprintf(fmt: *const u8; va) {
            _vscprintf_l(fmt, null_mut(), va)
        });
        printf_pair!(_scwprintf, scwprintf_args => _vscwprintf(fmt: *const u16; va) {
            _vscwprintf_l(fmt, null_mut(), va)
        });
        printf_pair!(_snprintf_s_l, snprintf_s_l_args => _vsnprintf_s_l(
            dst: *mut u8, size: usize, count: usize, fmt: *const u8, locale: Locale; va
        ) {
            $crt.checked(dst, size, Some(count), fmt, locale, va)
        });
        printf_pair!(_snwprintf_s_l, snwprintf_s_l_args => _vsnwprintf_s_l(
            dst: *mut u16, size: usize, count: usize, fmt: *const u16, locale: Locale; va
        ) {
            $crt.checked(dst, size, Some(count), fmt, locale, va)
        });
        printf_pair!(_snprintf_s, snprintf_s_args => _vsnprintf_s(
            dst: *mut u8, size: usize, count: usize, fmt: *const u8; va
        ) {
            _vsnprintf_s_l(dst, size, count, fmt, null_mut(), va)
        });
        printf_pair!(_snwprintf_s, snwprintf_s_args => _vsnwprintf_s(
            dst: *mut u16, size: usize, count: usize, fmt: *const u16; va
        ) {
            _vsnwprintf_s_l(dst, size, count, fmt, null_mut(), va)
        });
        printf_pair!(_sprintf_s_l, sprintf_s_l_args => _vsprintf_s_l(
            dst: *mut u8, size: usize, fmt: *const u8, locale: Locale; va
        ) {
            $crt.checked(dst, size, None, fmt, locale, va)
        });
        printf_pair!(_swprintf_s_l, swprintf_s_l_args => _vswprintf_s_l(
            dst: *mut u16, size: usize, fmt: *const u16, locale: Locale; va
        ) {
            $crt.checked(dst, size, None, fmt, locale, va)
        });

        // Both _c families reserve a terminator. Wine declares _swprintf_c
        // with "str" but its implementation takes wchar_t* throughout.
        printf_pair!(_snprintf_c_l, snprintf_c_l_args => _vsnprintf_c_l(
            dst: *mut u8, size: usize, fmt: *const u8, locale: Locale; va
        ) {
            _vsnprintf_s_l(dst, size, usize::MAX, fmt, locale, va)
        });
        printf_pair!(_swprintf_c_l, swprintf_c_l_args => _vswprintf_c_l(
            dst: *mut u16, size: usize, fmt: *const u16, locale: Locale; va
        ) {
            _vsnwprintf_s_l(dst, size, usize::MAX, fmt, locale, va)
        });
        printf_pair!(_snprintf_c, snprintf_c_args => _vsnprintf_c(
            dst: *mut u8, size: usize, fmt: *const u8; va
        ) {
            _vsnprintf_c_l(dst, size, fmt, null_mut(), va)
        });
        printf_pair!(_swprintf_c, swprintf_c_args => _vswprintf_c(
            dst: *mut u16, size: usize, fmt: *const u16; va
        ) {
            _vswprintf_c_l(dst, size, fmt, null_mut(), va)
        });

        // Positional arguments and types are checked before the first read.
        printf_pair!(_sprintf_p_l, sprintf_p_l_args => _vsprintf_p_l(
            dst: *mut u8, size: usize, fmt: *const u8, locale: Locale; va
        ) {
            $crt.bounded(dst, size, fmt, locale, va, Mode::Indexed)
        });
        printf_pair!(_swprintf_p_l, swprintf_p_l_args => _vswprintf_p_l(
            dst: *mut u16, size: usize, fmt: *const u16, locale: Locale; va
        ) {
            $crt.bounded(dst, size, fmt, locale, va, Mode::Indexed)
        });
        pub unsafe extern "win64" fn _vsprintf_p(dst: *mut u8, size: usize, fmt: *const u8, va: *const u8) -> i32 {
            _vsprintf_p_l(dst, size, fmt, null_mut(), va)
        }
        printf_pair!(_scprintf_p_l, scprintf_p_l_args => _vscprintf_p_l(fmt: *const u8, locale: Locale; va) {
            _vsprintf_p_l(null_mut(), 0, fmt, locale, va)
        });
        printf_pair!(_scwprintf_p_l, scwprintf_p_l_args => _vscwprintf_p_l(fmt: *const u16, locale: Locale; va) {
            _vswprintf_p_l(null_mut(), 0, fmt, locale, va)
        });

        // FILE streams and the CRT stdout wrappers.
        printf_pair!(_fprintf_l, fprintf_l_args => _vfprintf_l(
            file: Stream, fmt: *const u8, locale: Locale; va
        ) {
            $crt.stream(file, fmt, locale, va, Mode::Plain)
        });
        printf_pair!(_fwprintf_l, fwprintf_l_args => _vfwprintf_l(
            file: Stream, fmt: *const u16, locale: Locale; va
        ) {
            $crt.stream(file, fmt, locale, va, Mode::Plain)
        });
        printf_pair!(_fprintf_s_l, fprintf_s_l_args => _vfprintf_s_l(
            file: Stream, fmt: *const u8, locale: Locale; va
        ) {
            $crt.stream(file, fmt, locale, va, Mode::Secure)
        });
        printf_pair!(_fwprintf_s_l, fwprintf_s_l_args => _vfwprintf_s_l(
            file: Stream, fmt: *const u16, locale: Locale; va
        ) {
            $crt.stream(file, fmt, locale, va, Mode::Secure)
        });
        printf_pair!(fprintf_s, fprintf_s_args => vfprintf_s(file: Stream, fmt: *const u8; va) {
            _vfprintf_s_l(file, fmt, null_mut(), va)
        });
        printf_pair!(fwprintf_s, fwprintf_s_args => vfwprintf_s(file: Stream, fmt: *const u16; va) {
            _vfwprintf_s_l(file, fmt, null_mut(), va)
        });
        printf_pair!(_fprintf_p_l, fprintf_p_l_args => _vfprintf_p_l(
            file: Stream, fmt: *const u8, locale: Locale; va
        ) {
            $crt.stream(file, fmt, locale, va, Mode::Indexed)
        });
        printf_pair!(_fwprintf_p_l, fwprintf_p_l_args => _vfwprintf_p_l(
            file: Stream, fmt: *const u16, locale: Locale; va
        ) {
            $crt.stream(file, fmt, locale, va, Mode::Indexed)
        });
        printf_pair!(_fprintf_p, fprintf_p_args => _vfprintf_p(file: Stream, fmt: *const u8; va) {
            _vfprintf_p_l(file, fmt, null_mut(), va)
        });
        printf_pair!(_fwprintf_p, fwprintf_p_args => _vfwprintf_p(file: Stream, fmt: *const u16; va) {
            _vfwprintf_p_l(file, fmt, null_mut(), va)
        });
        printf_pair!(_wprintf_l, wprintf_l_args => _vwprintf_l(fmt: *const u16, locale: Locale; va) {
            _vfwprintf_l(stdout(), fmt, locale, va)
        });
        printf_pair!(printf_s, printf_s_args => vprintf_s(fmt: *const u8; va) {
            vfprintf_s(stdout(), fmt, va)
        });
        printf_pair!(wprintf_s, wprintf_s_args => vwprintf_s(fmt: *const u16; va) {
            vfwprintf_s(stdout(), fmt, va)
        });

        // Direct console output goes through the active Win32 handle.
        printf_pair!(_cprintf_l, cprintf_l_args => _vcprintf_l(fmt: *const u8, locale: Locale; va) {
            $crt.console(fmt, locale, va, Mode::Plain)
        });
        printf_pair!(_cwprintf_l, cwprintf_l_args => _vcwprintf_l(fmt: *const u16, locale: Locale; va) {
            $crt.console(fmt, locale, va, Mode::Plain)
        });
        printf_pair!(_cprintf, cprintf_args => _vcprintf(fmt: *const u8; va) {
            _vcprintf_l(fmt, null_mut(), va)
        });
        printf_pair!(_cwprintf, cwprintf_args => _vcwprintf(fmt: *const u16; va) {
            _vcwprintf_l(fmt, null_mut(), va)
        });
    };
}

shared_entries!(Crt::Msvcr120);

pub(crate) mod pre80 {
    use super::{null_mut, stdout, win64_varargs_thunk, Crt, Locale, Mode, Stream, VaList};

    shared_entries!(Crt::Pre80);
}

// Wine 12.0-rc2 dlls/msvcr120/msvcr120.spec also exports two ?swprintf
// spellings and one ?vswprintf with the older MSVC decoration. The I in
// each decoration denotes unsigned int. Only the count narrows, while
// the buffer, format and va_list are native Win64 pointers.
printf_pair!(m120_swprintf_u32, m120_swprintf_args => m120_vswprintf_u32(
    dst: *mut u16, size: u32, fmt: *const u16; va
) {
    _vsnwprintf_l(dst, size as usize, fmt, null_mut(), va)
});

// The double-underscore v form aliases the unbounded entry point.
printf_pair!(__swprintf_l, swprintf_l_args => _vswprintf_l(
    dst: *mut u16, fmt: *const u16, locale: Locale
));
pub use self::_vswprintf_l as __vswprintf_l;

printf_pair!(_sprintf_p, sprintf_p_args => _vsprintf_p(
    dst: *mut u8, size: usize, fmt: *const u8
));
printf_pair!(_swprintf_p, swprintf_p_args => _vswprintf_p(
    dst: *mut u16, size: usize, fmt: *const u16; va
) {
    _vswprintf_p_l(dst, size, fmt, null_mut(), va)
});
printf_pair!(_scprintf_p, scprintf_p_args => _vscprintf_p(fmt: *const u8; va) {
    _vscprintf_p_l(fmt, null_mut(), va)
});
printf_pair!(_scwprintf_p, scwprintf_p_args => _vscwprintf_p(fmt: *const u16; va) {
    _vscwprintf_p_l(fmt, null_mut(), va)
});

// Win64 signatures for the stdout stubs in msvcr120.spec also appear in
// MinGW-w64 sec_api/stdio_s.h and wchar.h.
printf_pair!(_printf_l, printf_l_args => _vprintf_l(fmt: *const u8, locale: Locale; va) {
    _vfprintf_l(stdout(), fmt, locale, va)
});
printf_pair!(_printf_s_l, printf_s_l_args => _vprintf_s_l(fmt: *const u8, locale: Locale; va) {
    _vfprintf_s_l(stdout(), fmt, locale, va)
});
printf_pair!(_wprintf_s_l, wprintf_s_l_args => _vwprintf_s_l(fmt: *const u16, locale: Locale; va) {
    _vfwprintf_s_l(stdout(), fmt, locale, va)
});
printf_pair!(_printf_p_l, printf_p_l_args => _vprintf_p_l(fmt: *const u8, locale: Locale; va) {
    _vfprintf_p_l(stdout(), fmt, locale, va)
});
printf_pair!(_wprintf_p_l, wprintf_p_l_args => _vwprintf_p_l(fmt: *const u16, locale: Locale; va) {
    _vfwprintf_p_l(stdout(), fmt, locale, va)
});
printf_pair!(_printf_p, printf_p_args => _vprintf_p(fmt: *const u8; va) {
    _vfprintf_p(stdout(), fmt, va)
});
printf_pair!(_wprintf_p, wprintf_p_args => _vwprintf_p(fmt: *const u16; va) {
    _vfwprintf_p(stdout(), fmt, va)
});

// Secure and positional declarations are in MinGW-w64 conio.h and
// sec_api/conio_s.h.
printf_pair!(_cprintf_s_l, cprintf_s_l_args => _vcprintf_s_l(fmt: *const u8, locale: Locale; va) {
    Crt::Msvcr120.console(fmt, locale, va, Mode::Secure)
});
printf_pair!(_cwprintf_s_l, cwprintf_s_l_args => _vcwprintf_s_l(fmt: *const u16, locale: Locale; va) {
    Crt::Msvcr120.console(fmt, locale, va, Mode::Secure)
});
printf_pair!(_cprintf_s, cprintf_s_args => _vcprintf_s(fmt: *const u8; va) {
    _vcprintf_s_l(fmt, null_mut(), va)
});
printf_pair!(_cwprintf_s, cwprintf_s_args => _vcwprintf_s(fmt: *const u16; va) {
    _vcwprintf_s_l(fmt, null_mut(), va)
});
printf_pair!(_cprintf_p_l, cprintf_p_l_args => _vcprintf_p_l(fmt: *const u8, locale: Locale; va) {
    Crt::Msvcr120.console(fmt, locale, va, Mode::Indexed)
});
printf_pair!(_cwprintf_p_l, cwprintf_p_l_args => _vcwprintf_p_l(fmt: *const u16, locale: Locale; va) {
    Crt::Msvcr120.console(fmt, locale, va, Mode::Indexed)
});
printf_pair!(_cprintf_p, cprintf_p_args => _vcprintf_p(fmt: *const u8; va) {
    _vcprintf_p_l(fmt, null_mut(), va)
});
printf_pair!(_cwprintf_p, cwprintf_p_args => _vcwprintf_p(fmt: *const u16; va) {
    _vcwprintf_p_l(fmt, null_mut(), va)
});

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ucrt::runtime;
    use std::ptr::null;

    fn odd_slots(values: &[u64]) -> Vec<u8> {
        let mut bytes = vec![0xcc];
        for value in values {
            bytes.extend_from_slice(&value.to_le_bytes());
        }
        bytes
    }

    fn odd_wide(text: &str) -> Vec<u8> {
        let mut bytes = vec![0xcc];
        for unit in text.encode_utf16().chain([0]) {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
        bytes
    }

    #[test]
    fn dll_registrations_accept_win64_va_lists() {
        type Write = unsafe extern "win64" fn(*mut u8, usize, usize, *const u8, *const u8) -> i32;
        type Count = unsafe extern "win64" fn(*const u8, *const u8) -> i32;
        unsafe {
            for dll in ["msvcrt.dll", "msvcr120.dll"] {
                let write: Write = std::mem::transmute(crate::lookup(dll, "_vsnprintf_s").unwrap());
                let count: Count = std::mem::transmute(crate::lookup(dll, "_vscprintf").unwrap());
                let fmt = b"%ld/%I64u\0".as_ptr();
                let slots = odd_slots(&[0x0123_4567_ffff_fffe, 0x1_0000_0001]);
                let va = slots.as_ptr().add(1);
                let mut out = [0xcc; 16];
                assert_eq!(count(fmt, va), 13);
                assert_eq!(write(out.as_mut_ptr().add(1), 14, usize::MAX, fmt, va), 13);
                assert_eq!(&out, b"\xcc-2/4294967297\0\xcc");
                assert_eq!(
                    crate::lookup(dll, "_snwprintf_s_l"),
                    Some(if dll == "msvcrt.dll" {
                        pre80::_snwprintf_s_l as *const ()
                    } else {
                        _snwprintf_s_l as *const ()
                    })
                );
                assert_eq!(
                    crate::lookup(dll, "_fwprintf_p"),
                    Some(if dll == "msvcrt.dll" {
                        pre80::_fwprintf_p as *const ()
                    } else {
                        _fwprintf_p as *const ()
                    })
                );
            }
            assert_eq!(
                crate::lookup("msvcr120.dll", "__vswprintf_l"),
                Some(_vswprintf_l as *const ())
            );
            assert_eq!(
                crate::lookup("msvcr120.dll", "_vprintf_p_l"),
                Some(_vprintf_p_l as *const ())
            );
            assert_eq!(
                crate::lookup("msvcrt.dll", "vfprintf_s"),
                Some(pre80::vfprintf_s as *const ())
            );
        }
    }

    #[test]
    fn decorated_wide_exports_narrow_only_the_count() {
        type List = unsafe extern "win64" fn(*mut u16, u32, *const u16, *const u8) -> i32;
        unsafe {
            let dll = "msvcr120.dll";
            for name in ["?swprintf@@YAHPAGIPBGZZ", "?swprintf@@YAHPA_WIPB_WZZ"] {
                assert_eq!(
                    crate::lookup(dll, name),
                    Some(m120_swprintf_u32 as *const ())
                );
            }
            let list: List =
                std::mem::transmute(crate::lookup(dll, "?vswprintf@@YAHPA_WIPB_WPAD@Z").unwrap());
            let fmt = odd_wide("AB%uC");
            let mut out = [0xccu8; 16];
            let dst = out.as_mut_ptr().add(1).cast::<u16>();
            let f = fmt.as_ptr().add(1).cast::<u16>();
            let args = odd_slots(&[dst as u64, 0xfeed_beef_0000_0003, f as u64, 123]);
            assert_eq!(m120_swprintf_args(args.as_ptr().add(1).cast()), -1);
            assert_eq!(&out[..9], &[0xcc, b'A', 0, b'B', 0, b'1', 0, 0xcc, 0xcc]);
            assert_eq!(list(dst, 6, f, args.as_ptr().add(25)), 6);
            assert_eq!(&out[..13], &odd_wide("AB123C")[..13]);
            assert_eq!(&out[13..], &[0xcc; 3]);
            assert!(crate::lookup(dll, "m120_swprintf_u32").is_none());
            assert!(crate::lookup(dll, "m120_vswprintf_u32").is_none());
        }
    }

    // Modifier and counted-string behavior follows Wine 12.0-rc2
    // dlls/msvcrt/tests/printf.c (Uwe Bonnes, Aneurin Price and Mike
    // McCormack, 2002-2005, LGPL-2.1-or-later).
    #[test]
    fn ordinary_legacy_formats_consume_only_supported_slots() {
        type Render = unsafe extern "win64" fn(*mut u8, *const u8, *const u8) -> i32;
        unsafe {
            for (dll, expected) in [
                ("msvcrt.dll", "4294967306/10000000b/10000000c/17"),
                ("crtdll.dll", "4294967306/10000000b/10000000c/17"),
                ("msvcr120.dll", "jd/zx/tx/10"),
            ] {
                let print: Render = std::mem::transmute(crate::lookup(dll, "vsprintf").unwrap());
                let args = odd_slots(&[0x1_0000_000a, 0x1_0000_000b, 0x1_0000_000c, 17]);
                let mut dst = [0xccu8; 64];
                let n = print(
                    dst.as_mut_ptr(),
                    b"%jd/%zx/%tx/%u\0".as_ptr(),
                    args.as_ptr().add(1),
                );
                assert_eq!(n, expected.len() as i32, "{dll}");
                assert_eq!(&dst[..n as usize], expected.as_bytes(), "{dll}");
                assert_eq!(dst[n as usize], 0);
                let args = odd_slots(&[0x12345, 1, 3]);
                let n = print(
                    dst.as_mut_ptr(),
                    b"%k%q%r/%hhx/%*1d%%!%\0".as_ptr(),
                    args.as_ptr().add(1),
                );
                assert_eq!(n, 22, "{dll}");
                assert_eq!(&dst[..23], b"kqr/2345/          3%!\0", "{dll}");
            }
        }
    }

    #[test]
    fn counted_strings_use_byte_lengths_and_accept_unaligned_descriptors() {
        unsafe {
            let ansi = odd_slots(&[3 | (6 << 16), b"A\0BXYZ".as_ptr() as u64]);
            let wide = odd_wide("DEFG");
            let utf16 = odd_slots(&[4 | (8 << 16), wide.as_ptr().add(1) as u64]);
            let args = odd_slots(&[ansi.as_ptr().add(1) as u64, utf16.as_ptr().add(1) as u64]);
            let va = args.as_ptr().add(1);
            let mut out = [0xccu8; 20];
            let dst = out.as_mut_ptr().add(1);
            assert_eq!(pre80::_vsnprintf(dst, 9, b"<%Z:%wZ>\0".as_ptr(), va), 8);
            assert_eq!(&out[..11], b"\xcc<A\0B:DE>\0\xcc");
            let wfmt = odd_wide("<%Z:%wZ>");
            assert_eq!(
                _vsnwprintf(dst.cast(), 9, wfmt.as_ptr().add(1).cast(), va),
                8
            );
            assert_eq!(&out[..19], odd_wide("<A\0B:DE>"));
            assert_eq!(out[19], 0xcc);
        }
    }

    #[test]
    fn enormous_fields_count_without_materializing_the_discarded_suffix() {
        unsafe {
            let previous = errno::get();
            let args = odd_slots(&[i32::MAX as u64, 42]);
            let va = args.as_ptr().add(1);
            assert_eq!(_vscprintf(b"%*u\0".as_ptr(), va), i32::MAX);
            assert_eq!(pre80::_vscprintf(b"%.*u\0".as_ptr(), va), i32::MAX);
            assert_eq!(_vscprintf_p(b"%2$*1$u\0".as_ptr(), va), i32::MAX);
            let mut out = [0xcc; 10];
            let dst = out.as_mut_ptr().add(1);
            assert_eq!(_vsnprintf(dst, 4, b"%.*u\0".as_ptr(), va), -1);
            assert_eq!(&out[..6], b"\xcc0000\xcc");
            errno::set(123);
            assert_eq!(pre80::_vsnprintf_s(dst, 8, 3, b"%-*u\0".as_ptr(), va), -1);
            assert_eq!(&out[..6], b"\xcc42 \0\xcc");
            assert_eq!(errno::get(), 123);
            let wide = odd_wide("%*u");
            assert_eq!(
                _vsnwprintf_s(dst.cast(), 4, usize::MAX, wide.as_ptr().add(1).cast(), va),
                -1
            );
            assert_eq!(&out, &[0xcc, 32, 0, 32, 0, 32, 0, 0, 0, 0xcc]);
            assert_eq!(errno::get(), 123);
            for (value, prefix) in [(1.5f64, b"1.5000"), (f64::INFINITY, b"1.#INF")] {
                let args = odd_slots(&[(i32::MAX - 2) as u64, value.to_bits()]);
                let va = args.as_ptr().add(1);
                let fmt = b"%.*f\0".as_ptr();
                assert_eq!(_vscprintf(fmt, va), i32::MAX);
                out.fill(0xcc);
                let dst = out.as_mut_ptr().add(1);
                assert_eq!(_vsnprintf_s(dst, 7, usize::MAX, fmt, va), -1);
                assert_eq!(&out[1..7], prefix);
                assert_eq!((out[0], out[7], out[8]), (0xcc, 0, 0xcc));
                assert_eq!(errno::get(), 123);
            }
            let oversized = odd_slots(&[i32::MAX as u64, 1.5f64.to_bits()]);
            assert_eq!(
                pre80::_vscprintf(b"%.*f\0".as_ptr(), oversized.as_ptr().add(1)),
                -1
            );
            assert_eq!(errno::get(), errno::ERANGE);
            errno::set(0);
            assert_eq!(pre80::_vscprintf(b"%*u!\0".as_ptr(), va), -1);
            assert_eq!(errno::get(), errno::ERANGE);
            errno::set(previous);
        }
    }

    #[test]
    fn exact_fill_and_truncation_are_distinct() {
        unsafe {
            let fmt = b"AB%uC\0".as_ptr();
            let arg = 123u64;
            let va = std::ptr::addr_of!(arg).cast();
            let mut out = [0xcc; 8];
            let dst = out.as_mut_ptr().add(1);
            assert_eq!(_vsnprintf_l(dst, 6, fmt, null_mut(), va), 6);
            assert_eq!(&out, b"\xccAB123C\xcc");
            out.fill(0xcc);
            let dst = out.as_mut_ptr().add(1);
            assert_eq!(_vsnprintf_l(dst, 4, fmt, null_mut(), va), -1);
            assert_eq!(&out, b"\xccAB12\xcc\xcc\xcc");
            assert_eq!(_vsnprintf_c(dst, 4, fmt, va), -1);
            assert_eq!(&out, b"\xccAB1\0\xcc\xcc\xcc");

            let old = errno::get();
            errno::set(99);
            out.fill(0xcc);
            let dst = out.as_mut_ptr().add(1);
            assert_eq!(_vsnprintf_s(dst, 6, usize::MAX, fmt, va), -1);
            assert_eq!(&out, b"\xccAB123\0\xcc");
            assert_eq!(_vsnprintf_s(dst, 6, 3, fmt, va), -1);
            assert_eq!(&out[1..5], b"AB1\0");
            assert_eq!(_vsnprintf_s(dst, 6, 0, fmt, va), -1);
            assert_eq!(out[1], 0);
            assert_eq!(_vsnprintf_s(null_mut(), 0, 0, fmt, null()), 0);
            assert_eq!(errno::get(), 99);
            errno::set(old);
        }
    }

    #[test]
    fn embedded_nul_is_output_and_size_t_limits_do_not_wrap() {
        unsafe {
            let fmt = b"A%cB\0".as_ptr();
            let slots = [0u64];
            let va = slots.as_ptr().cast();
            assert_eq!(_vscprintf(fmt, va), 3);
            for count in [3, 4, usize::MAX - 1, usize::MAX] {
                let mut out = [0xccu8; 5];
                assert_eq!(_vsnprintf_s(out.as_mut_ptr(), 4, count, fmt, va), 3);
                assert_eq!(&out, b"A\0B\0\xcc");
            }
        }
    }

    #[test]
    fn unaligned_wide_specifiers_count_utf16_units_and_terminate() {
        unsafe {
            let fmt = odd_wide("%s/%S");
            let word = odd_wide("a\u{1f680}");
            let args = odd_slots(&[word.as_ptr().add(1) as u64, b"OK\0".as_ptr() as u64]);
            let va = args.as_ptr().add(1);
            let f = fmt.as_ptr().add(1).cast();
            let mut out = [0xcc; 16];
            let dst = out.as_mut_ptr().add(1).cast();
            assert_eq!(_vscwprintf(f, va), 6);
            assert_eq!(_vsnwprintf_s(dst, 7, usize::MAX, f, va), 6);
            assert_eq!(&out[..15], odd_wide("a\u{1f680}/OK"));
            assert_eq!(out[15], 0xcc);
            out.fill(0xcc);
            let dst = out.as_mut_ptr().add(1).cast();
            assert_eq!(_vswprintf_c(dst, 6, f, va), -1);
            assert_eq!(&out[..13], odd_wide("a\u{1f680}/O"));
            assert_eq!(&out[13..], &[0xcc; 3]);
            assert_eq!(_vsnwprintf_s(dst, 1, usize::MAX, f, va), -1);
            assert_eq!(&out[..3], &[0xcc, 0, 0]);
            assert_eq!(__vswprintf_l(dst, f, null_mut(), va), 6);
            assert_eq!(&out[..15], odd_wide("a\u{1f680}/OK"));
        }
    }

    #[test]
    fn locale_after_four_fixed_slots_and_double_after_locale() {
        unsafe {
            let locale = crate::ucrt::locale::_create_locale(4, b"de-DE\0".as_ptr());
            assert!(!locale.is_null());
            let mut out = [0xcc; 12];
            let slots = odd_slots(&[
                out.as_mut_ptr() as u64,
                out.len() as u64,
                usize::MAX as u64,
                b"%.*f/%d\0".as_ptr() as u64,
                locale as u64,
                2,
                1.25f64.to_bits(),
                17,
            ]);
            let n = snprintf_s_l_args(slots.as_ptr().add(1).cast());
            crate::ucrt::locale::_free_locale(locale);
            assert_eq!(n, 7);
            assert_eq!(&out[..9], b"1,25/17\0\xcc");
        }
    }

    #[test]
    fn encoding_failure_clears_the_buffer_and_preserves_eilseq() {
        unsafe {
            let old = errno::get();
            let locale = crate::ucrt::locale::_create_locale(2, b"C\0".as_ptr());
            assert!(!locale.is_null());
            let euro = odd_wide("\u{20ac}");
            let args = [euro.as_ptr().add(1) as u64];
            let mut out = [0xccu8; 4];
            let n = _vsnprintf_s_l(
                out.as_mut_ptr(),
                out.len(),
                usize::MAX,
                b"%ls\0".as_ptr(),
                locale,
                args.as_ptr().cast(),
            );
            let error = errno::get();
            let mut skipped = [0xccu8; 4];
            let code = [0x3042u64];
            errno::set(0);
            let len = _vsprintf_s_l(
                skipped.as_mut_ptr(),
                skipped.len(),
                b"a%Cb\0".as_ptr(),
                locale,
                code.as_ptr().cast(),
            );
            let char_error = errno::get();
            crate::ucrt::locale::_free_locale(locale);
            errno::set(old);
            assert_eq!((n, error), (-1, errno::EILSEQ));
            assert_eq!(out, [0, 0xcc, 0xcc, 0xcc]);
            assert_eq!((len, char_error), (2, errno::EILSEQ));
            assert_eq!(&skipped, b"ab\0\xcc");
        }
    }

    #[test]
    fn positional_counts_match_buffers_and_streams() {
        unsafe {
            let args = odd_slots(&[7, b"xyz\0".as_ptr() as u64, 5, 2]);
            let fmt = b"%2$*3$s-%1$02d-%2$.*4$s\0".as_ptr();
            let va = args.as_ptr().add(1);
            let mut buf = [0xcc; 13];
            assert_eq!(_vscprintf_p(fmt, va), 11);
            assert_eq!(_vsprintf_p(buf.as_mut_ptr(), buf.len(), fmt, va), 11);
            assert_eq!(&buf, b"  xyz-07-xy\0\xcc");

            let wfmt = odd_wide("/%2$s:%1$d");
            let word = odd_wide("A");
            let wargs = odd_slots(&[9, word.as_ptr().add(1) as u64]);
            let wf = wfmt.as_ptr().add(1).cast();
            let wva = wargs.as_ptr().add(1);
            assert_eq!(_vscwprintf_p_l(wf, null_mut(), wva), 4);
            let mut wide = [0xcc; 12];
            assert_eq!(_vswprintf_p(wide.as_mut_ptr().add(1).cast(), 5, wf, wva), 4);
            assert_eq!(&wide[..11], odd_wide("/A:9"));
            assert_eq!(wide[11], 0xcc);

            let file = stdio::tmpfile();
            assert!(!file.is_null());
            assert_ne!(stdio::_setmode(stdio::_fileno(file), stdio::O_TEXT), -1);
            assert_eq!(_vfprintf_p(file.cast(), fmt, va), 11);
            assert_eq!(_vfwprintf_p_l(file.cast(), wf, null_mut(), wva), 4);
            assert_eq!(vfprintf_s(file.cast(), b"!\0".as_ptr(), null()), 1);
            stdio::rewind(file);
            let mut read = [0; 16];
            assert_eq!(
                stdio::fread(read.as_mut_ptr().cast(), 1, read.len(), file),
                read.len()
            );
            assert_eq!(stdio::fclose(file), 0);
            assert_eq!(&read, b"  xyz-07-xy/A:9!");
        }
    }

    #[test]
    fn console_calls_route_to_the_win32_handle_and_count_wide_units() {
        use crate::kernel32::file::{SetStdHandle, SetStdHandleEx};
        use crate::types::HANDLE;
        const STDOUT: u32 = -11i32 as u32;
        struct Restore(HANDLE, *mut stdio::FILE, i32);
        impl Drop for Restore {
            fn drop(&mut self) {
                unsafe {
                    SetStdHandle(STDOUT, self.0);
                    stdio::fclose(self.1);
                    errno::set(self.2);
                }
            }
        }
        type Narrow = unsafe extern "win64" fn(*const u8, Locale, *const u8) -> i32;
        type Wide = unsafe extern "win64" fn(*const u16, *const u8) -> i32;
        unsafe {
            let old_error = errno::get();
            let file = stdio::tmpfile();
            assert!(!file.is_null());
            let handle = stdio::_get_osfhandle(stdio::_fileno(file));
            assert_ne!(handle, -1);
            let mut old = null_mut();
            assert_ne!(SetStdHandleEx(STDOUT, handle as HANDLE, &mut old), 0);
            let _restore = Restore(old, file, old_error);
            assert_eq!(
                crate::lookup("crtdll.dll", "_cprintf"),
                Some(pre80::_cprintf as *const ())
            );
            let narrow: Narrow =
                std::mem::transmute(crate::lookup("msvcrt.dll", "_vcprintf_l").unwrap());
            let wide: Wide =
                std::mem::transmute(crate::lookup("msvcr120.dll", "_vcwprintf_p").unwrap());
            let loc = crate::ucrt::locale::_create_locale(4, b"de-DE\0".as_ptr());
            assert!(!loc.is_null());
            let value = [1.25f64.to_bits()];
            let printed = narrow(b"%.2f\0".as_ptr(), loc, value.as_ptr().cast());
            crate::ucrt::locale::_free_locale(loc);
            assert_eq!(printed, 4);
            let word = odd_wide("a\u{1f680}");
            let fmt = odd_wide(":%2$s%1$d");
            let slots = odd_slots(&[42, word.as_ptr().add(1) as u64]);
            assert_eq!(wide(fmt.as_ptr().add(1).cast(), slots.as_ptr().add(1)), 6);
            assert_eq!(_vcprintf_s(b"/%%\0".as_ptr(), null()), 2);
            stdio::rewind(file);
            let mut bytes = [0u8; 32];
            let n = stdio::fread(bytes.as_mut_ptr().cast(), 1, bytes.len(), file);
            assert_eq!(&bytes[..n], "1,25:a\u{1f680}42/%".as_bytes());
            assert_ne!(SetStdHandle(STDOUT, null_mut()), 0);
            assert_eq!(_vcprintf(b"!\0".as_ptr(), null()), -1);
            assert_eq!(errno::get(), errno::EBADF);
        }
    }

    #[test]
    fn invalid_calls_use_process_handler_and_set_errno() {
        thread_local! {
            static CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
        }
        unsafe extern "win64" fn handler(
            _: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
        ) -> u64 {
            CALLS.with(|n| n.set(n.get() + 1));
            0
        }
        unsafe extern "win64" fn unexpected_thread_handler(
            _: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
            _: u64,
        ) -> u64 {
            CALLS.with(|n| n.set(n.get() + 100));
            0
        }
        struct Restore(usize, usize, i32);
        impl Drop for Restore {
            fn drop(&mut self) {
                unsafe {
                    runtime::_set_invalid_parameter_handler(self.0);
                    runtime::_set_thread_local_invalid_parameter_handler(self.1);
                }
                errno::set(self.2);
            }
        }
        unsafe {
            CALLS.with(|n| n.set(0));
            let old = runtime::_set_invalid_parameter_handler(handler as *const () as usize);
            let tls = runtime::_set_thread_local_invalid_parameter_handler(
                unexpected_thread_handler as *const () as usize,
            );
            let _restore = Restore(old, tls, errno::get());
            let mut dst = [0xcc; 5];
            let fmt = b"ABCD\0".as_ptr();
            assert_eq!(_vsnprintf_s(dst.as_mut_ptr(), 4, 5, fmt, null()), -1);
            assert_eq!((dst[0], dst[4], errno::get()), (0, 0xcc, errno::ERANGE));
            assert_eq!(_vsnprintf_s(null_mut(), 4, 1, fmt, null()), -1);
            assert_eq!(errno::get(), errno::EINVAL);
            assert_eq!(
                _vsprintf_s_l(dst.as_mut_ptr(), 4, null(), null_mut(), null()),
                -1
            );
            assert_eq!(errno::get(), errno::EINVAL);
            assert_eq!(_vfwprintf_s_l(null_mut(), null(), null_mut(), null()), -1);
            assert_eq!(errno::get(), errno::EINVAL);
            assert_eq!(_vscprintf(null(), null()), -1);
            assert_eq!(errno::get(), errno::EINVAL);
            // A gap or a type conflict is invalid even with ample slots.
            let slots = [11u64, 12];
            let va = slots.as_ptr().cast();
            assert_eq!(_vscprintf_p(b"%2$d\0".as_ptr(), va), -1);
            assert_eq!(errno::get(), errno::EINVAL);
            assert_eq!(_vscprintf_p(b"%1$d/%1$I64x\0".as_ptr(), va), -1);
            assert_eq!(errno::get(), errno::EINVAL);
            assert_eq!(_vcprintf_s(b"%1$d\0".as_ptr(), va), -1);
            assert_eq!(errno::get(), errno::EINVAL);
            assert_eq!(CALLS.with(|n| n.get()), 8);

            // An odd counted UTF-16 byte length also sets EINVAL, but is
            // a conversion failure and does not invoke either handler.
            let word = odd_wide("word");
            let descriptor = odd_slots(&[5 | (8 << 16), word.as_ptr().add(1) as u64]);
            let value = odd_slots(&[descriptor.as_ptr().add(1) as u64]);
            errno::set(0);
            assert_eq!(_vscprintf(b"%wZ\0".as_ptr(), value.as_ptr().add(1)), -1);
            assert_eq!(errno::get(), errno::EINVAL);
            assert_eq!(pre80::_vscprintf(b"%2147483648u\0".as_ptr(), va), -1);
            assert_eq!(errno::get(), errno::ERANGE);
            assert_eq!(CALLS.with(|n| n.get()), 8);

            // Active process handlers are honored even by the older DLLs.
            assert_eq!(pre80::vsprintf_s(dst.as_mut_ptr(), 4, fmt, null()), -1);
            assert_eq!((errno::get(), dst[0], dst[4]), (errno::ERANGE, 0, 0xcc));
            assert_eq!(
                pre80::_vscprintf_p_l(b"%2$d\0".as_ptr(), null_mut(), va),
                -1
            );
            assert_eq!(errno::get(), errno::EINVAL);
            assert_eq!(pre80::_vcprintf(null(), null()), -1);
            assert_eq!(errno::get(), errno::EINVAL);
            assert_eq!(pre80::vfwprintf(null_mut(), null(), null()), -1);
            assert_eq!(errno::get(), errno::EINVAL);
            assert_eq!(CALLS.with(|n| n.get()), 12);

            // Invalid FILE pointers fail under the originating CRT policy.
            let foreign = std::ptr::dangling_mut::<u8>().cast();
            assert_eq!(pre80::vfprintf(foreign, b"test\0".as_ptr(), null()), -1);
            assert_eq!(errno::get(), errno::EINVAL);
            let wide_fmt = odd_wide("test");
            assert_eq!(
                vfwprintf(foreign, wide_fmt.as_ptr().add(1).cast(), null()),
                -1
            );
            assert_eq!(errno::get(), errno::EINVAL);
            assert_eq!(CALLS.with(|n| n.get()), 14);

            // Neither a thread handler nor the fatal UCRT default applies
            // when a pre-80 caller has no process handler.
            runtime::_set_invalid_parameter_handler(0);
            assert_eq!(pre80::_vscprintf(null(), null()), -1);
            assert_eq!(errno::get(), errno::EINVAL);
            assert_eq!(pre80::_vsnprintf_s(dst.as_mut_ptr(), 4, 4, fmt, null()), -1);
            assert_eq!((errno::get(), dst[0]), (errno::ERANGE, 0));
            assert_eq!(CALLS.with(|n| n.get()), 14);
        }
    }
}
