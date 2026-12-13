//! Win64 CRT wide-character classification, including the per-DLL data
//! imports. Adapted from Wine 12.0-rc2 dlls/msvcrt/ctype.c and wcs.c,
//! Copyright 1999 Alexandre Julliard and 2000 Jon Griffiths.
//! LGPL-2.1-or-later. See THIRD_PARTY_NOTICES.md and LICENSE-LGPL-2.1.

#![allow(non_upper_case_globals)]

use crate::ucrt::string::{
    _ALPHA, _BLANK, _CONTROL, _DIGIT, _HEX, _LOWER, _PUNCT, _SPACE, _UPPER, CTYPE,
};
use std::ffi::c_void;
use std::sync::atomic::{AtomicPtr, AtomicU16, Ordering};

const ALPHA: u16 = _ALPHA | _LOWER | _UPPER;
const ALNUM: u16 = ALPHA | _DIGIT;
const GRAPH: u16 = ALNUM | _PUNCT;
const PRINT: u16 = GRAPH | _BLANK;

// The CRT exports 257 writable words beginning at WEOF. The associated
// pointer slot initially points to index one, so _pwctype[0] describes NUL.
const fn latin1(vc120: bool) -> [AtomicU16; 257] {
    let mut words = [const { AtomicU16::new(0) }; 257];
    let mut ch = 0;
    while ch < 256 {
        // VC12 drops the blank bit on tab and NBSP, and the digit bit
        // on superscript 1, 2 and 3. The UCRT later changes other flags.
        let bits = match ch {
            9 if !vc120 => _CONTROL | _SPACE | _BLANK,
            0..=127 => CTYPE[ch + 1],
            0x80..=0x9f => _CONTROL,
            0xa0 if !vc120 => _SPACE | _BLANK,
            0xa0 => _SPACE,
            0xb2 | 0xb3 | 0xb9 if !vc120 => _PUNCT | _DIGIT,
            0xd7 | 0xf7 => _PUNCT,
            0xc0..=0xde => _UPPER | _ALPHA,
            0xdf..=0xff => _LOWER | _ALPHA,
            _ => _PUNCT,
        };
        words[ch + 1] = AtomicU16::new(bits);
        ch += 1;
    }
    words
}

unsafe fn classify(slot: &AtomicPtr<u16>, wc: u16, mask: u16) -> i32 {
    let bits = match wc {
        u16::MAX => 0,
        // The guest can redirect _pwctype to an unaligned table.
        0..=255 => slot
            .load(Ordering::Acquire)
            .add(wc as usize)
            .read_unaligned(),
        _ => crate::kernel32::string::ctype1(wc),
    };
    i32::from(bits & mask)
}

// Keep literal function declarations for the Win64 ABI transform. Guest
// callers need not have cleared the upper register bits of a wint_t.
// Wide classification ignores LC_CTYPE even for the explicit-locale forms.
macro_rules! locale_forms {
    () => {
        pub(crate) const _wctype: *const () = WORDS.as_ptr().cast();
        pub(crate) const _pwctype: *const () = SLOT.as_ptr().cast();
        pub(crate) unsafe extern "win64" fn __pwctype_func() -> *const u16 {
            SLOT.load(Ordering::Acquire)
        }
        pub(crate) unsafe extern "win64" fn _iswctype_l(wc: u16, mask: u16, _: *mut c_void) -> i32 {
            iswctype(wc, mask)
        }
        pub(crate) unsafe extern "win64" fn _iswalnum_l(wc: u16, _: *mut c_void) -> i32 {
            iswalnum(wc)
        }
        pub(crate) unsafe extern "win64" fn _iswalpha_l(wc: u16, _: *mut c_void) -> i32 {
            iswalpha(wc)
        }
        pub(crate) unsafe extern "win64" fn _iswcntrl_l(wc: u16, _: *mut c_void) -> i32 {
            iswcntrl(wc)
        }
        pub(crate) unsafe extern "win64" fn _iswdigit_l(wc: u16, _: *mut c_void) -> i32 {
            iswdigit(wc)
        }
        pub(crate) unsafe extern "win64" fn _iswgraph_l(wc: u16, _: *mut c_void) -> i32 {
            iswgraph(wc)
        }
        pub(crate) unsafe extern "win64" fn _iswlower_l(wc: u16, _: *mut c_void) -> i32 {
            iswlower(wc)
        }
        pub(crate) unsafe extern "win64" fn _iswprint_l(wc: u16, _: *mut c_void) -> i32 {
            iswprint(wc)
        }
        pub(crate) unsafe extern "win64" fn _iswpunct_l(wc: u16, _: *mut c_void) -> i32 {
            iswpunct(wc)
        }
        pub(crate) unsafe extern "win64" fn _iswspace_l(wc: u16, _: *mut c_void) -> i32 {
            iswspace(wc)
        }
        pub(crate) unsafe extern "win64" fn _iswupper_l(wc: u16, _: *mut c_void) -> i32 {
            iswupper(wc)
        }
        pub(crate) unsafe extern "win64" fn _iswxdigit_l(wc: u16, _: *mut c_void) -> i32 {
            iswxdigit(wc)
        }
    };
}

macro_rules! vc_forms {
    () => {
        pub(crate) unsafe extern "win64" fn __p__pwctype() -> *mut *const u16 {
            SLOT.as_ptr().cast()
        }
        pub(crate) unsafe extern "win64" fn __iswcsym(wc: u16) -> i32 {
            i32::from(wc == b'_' as u16 || iswalnum(wc) != 0)
        }
        pub(crate) unsafe extern "win64" fn __iswcsymf(wc: u16) -> i32 {
            i32::from(wc == b'_' as u16 || iswalpha(wc) != 0)
        }
        pub(crate) unsafe extern "win64" fn _iswcsym_l(wc: u16, _: *mut c_void) -> i32 {
            __iswcsym(wc)
        }
        pub(crate) unsafe extern "win64" fn _iswcsymf_l(wc: u16, _: *mut c_void) -> i32 {
            __iswcsymf(wc)
        }
    };
}

macro_rules! vc120_forms {
    () => {
        pub(crate) unsafe extern "win64" fn iswblank(wc: u16) -> i32 {
            i32::from(wc == b'\t' as u16 || iswctype(wc, _BLANK) != 0)
        }
        pub(crate) unsafe extern "win64" fn _iswblank_l(wc: u16, _: *mut c_void) -> i32 {
            iswblank(wc)
        }
    };
}

// Each DLL owns its writable array and pointer slot. Redirecting one
// DLL's pointer must leave even the other DLLs of the same era unchanged.
macro_rules! wide_api {
    ($dll:ident, $vc120:literal $(, $more:ident)*) => {
        pub(crate) mod $dll {
            use super::*;
            static WORDS: [AtomicU16; 257] = latin1($vc120);
            static SLOT: AtomicPtr<u16> =
                AtomicPtr::new(unsafe { WORDS.as_ptr().cast_mut().cast::<u16>().add(1) });

            pub(crate) unsafe extern "win64" fn iswctype(wc: u16, mask: u16) -> i32 {
                classify(&SLOT, wc, mask)
            }
            pub(crate) use self::iswctype as is_wctype;
            pub(crate) unsafe extern "win64" fn iswalnum(wc: u16) -> i32 {
                iswctype(wc, ALNUM)
            }
            pub(crate) unsafe extern "win64" fn iswalpha(wc: u16) -> i32 {
                iswctype(wc, ALPHA)
            }
            pub(crate) unsafe extern "win64" fn iswcntrl(wc: u16) -> i32 {
                iswctype(wc, _CONTROL)
            }
            pub(crate) unsafe extern "win64" fn iswdigit(wc: u16) -> i32 {
                iswctype(wc, _DIGIT)
            }
            pub(crate) unsafe extern "win64" fn iswgraph(wc: u16) -> i32 {
                iswctype(wc, GRAPH)
            }
            pub(crate) unsafe extern "win64" fn iswlower(wc: u16) -> i32 {
                iswctype(wc, _LOWER)
            }
            pub(crate) unsafe extern "win64" fn iswprint(wc: u16) -> i32 {
                iswctype(wc, PRINT)
            }
            pub(crate) unsafe extern "win64" fn iswpunct(wc: u16) -> i32 {
                iswctype(wc, _PUNCT)
            }
            pub(crate) unsafe extern "win64" fn iswspace(wc: u16) -> i32 {
                iswctype(wc, _SPACE)
            }
            pub(crate) unsafe extern "win64" fn iswupper(wc: u16) -> i32 {
                iswctype(wc, _UPPER)
            }
            pub(crate) unsafe extern "win64" fn iswxdigit(wc: u16) -> i32 {
                iswctype(wc, _HEX)
            }
            $($more!();)*
        }
    };
}

wide_api!(crtdll, false);
wide_api!(msvcrt, false, locale_forms);
wide_api!(msvcr80, false, locale_forms, vc_forms);
wide_api!(msvcr90, false, locale_forms, vc_forms);
wide_api!(msvcr100, false, locale_forms, vc_forms);
wide_api!(msvcr110, false, locale_forms, vc_forms);
wide_api!(msvcr120, true, locale_forms, vc_forms, vc120_forms);

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr;

    #[test]
    fn registered_classifiers_match_their_dll_and_call_shape() {
        macro_rules! verify {
            ($dll:ident, $sig:ty; $($name:ident),+ $(,)?) => {$(
                let dll = concat!(stringify!($dll), ".dll");
                let f: $sig = $dll::$name;
                assert_eq!(crate::lookup(dll, stringify!($name)), Some(f as *const ()),
                    "{dll}!{}", stringify!($name));
            )+};
        }
        macro_rules! plain {
            ($dll:ident) => {
                verify!($dll, unsafe extern "win64" fn(u16) -> i32;
                    iswalnum, iswalpha, iswcntrl, iswdigit, iswgraph, iswlower,
                    iswprint, iswpunct, iswspace, iswupper, iswxdigit);
                verify!($dll, unsafe extern "win64" fn(u16, u16) -> i32; iswctype, is_wctype);
            };
        }
        macro_rules! localized {
            ($dll:ident) => {
                plain!($dll);
                verify!($dll, unsafe extern "win64" fn() -> *const u16; __pwctype_func);
                verify!($dll, unsafe extern "win64" fn(u16, u16, *mut c_void) -> i32; _iswctype_l);
                verify!($dll, unsafe extern "win64" fn(u16, *mut c_void) -> i32;
                    _iswalnum_l, _iswalpha_l, _iswcntrl_l, _iswdigit_l, _iswgraph_l,
                    _iswlower_l, _iswprint_l, _iswpunct_l, _iswspace_l, _iswupper_l,
                    _iswxdigit_l);
                let dll = concat!(stringify!($dll), ".dll");
                assert_eq!(crate::lookup(dll, "_wctype"), Some($dll::_wctype));
                assert_eq!(crate::lookup(dll, "_pwctype"), Some($dll::_pwctype));
            };
        }
        macro_rules! vc {
            ($dll:ident) => {
                localized!($dll);
                verify!($dll, unsafe extern "win64" fn() -> *mut *const u16; __p__pwctype);
                verify!($dll, unsafe extern "win64" fn(u16) -> i32; __iswcsym, __iswcsymf);
                verify!($dll, unsafe extern "win64" fn(u16, *mut c_void) -> i32;
                    _iswcsym_l, _iswcsymf_l);
            };
        }
        plain!(crtdll);
        localized!(msvcrt);
        vc!(msvcr80);
        vc!(msvcr90);
        vc!(msvcr100);
        vc!(msvcr110);
        vc!(msvcr120);
        verify!(msvcr120, unsafe extern "win64" fn(u16) -> i32; iswblank);
        verify!(msvcr120, unsafe extern "win64" fn(u16, *mut c_void) -> i32; _iswblank_l);
    }

    #[test]
    fn latin1_bits_distinguish_the_legacy_crts_from_vc12_and_ucrt() {
        let l = ptr::null_mut();
        unsafe {
            for (wc, old, vc12) in [
                (9, 0x68, 0x28),
                (32, 0x48, 0x48),
                (b'A' as u16, 0x181, 0x181),
                (b'z' as u16, 0x102, 0x102),
                (0x85, 0x20, 0x20),
                (0xa0, 0x48, 0x08),
                (0xaa, 0x10, 0x10),
                (0xad, 0x10, 0x10),
                (0xb2, 0x14, 0x10),
                (0xb3, 0x14, 0x10),
                (0xb5, 0x10, 0x10),
                (0xb9, 0x14, 0x10),
                (0xba, 0x10, 0x10),
                (0xd7, 0x10, 0x10),
                (0xdf, 0x102, 0x102),
                (0xff, 0x102, 0x102),
                (u16::MAX, 0, 0),
            ] {
                assert_eq!(crtdll::is_wctype(wc, 0xffff), old);
                assert_eq!(msvcrt::_iswctype_l(wc, 0xffff, l), old);
                assert_eq!(msvcr80::iswctype(wc, 0xffff), old);
                assert_eq!(msvcr110::iswctype(wc, 0xffff), old);
                assert_eq!(msvcr120::_iswctype_l(wc, 0xffff, l), vc12);
            }
            assert_eq!(msvcr110::iswprint(9), i32::from(_BLANK));
            assert_eq!(msvcr120::iswprint(9), 0);
            assert_eq!(msvcr120::_iswblank_l(9, l), 1);
            assert_eq!(msvcr120::iswblank(0xa0), 0);
            assert_eq!(msvcr120::iswblank(0x3000), 1);
            assert_eq!(msvcr90::_iswcsym_l(0xb2, l), 1);
            assert_eq!(msvcr100::__iswcsymf(0xb2), 0);
            assert_eq!(msvcr120::_iswcsym_l(0xb2, l), 0);
            assert_eq!(msvcr120::__iswcsymf(b'_' as u16), 1);
            assert_eq!(msvcr110::iswlower(0xb5), 0);
            assert_ne!(crate::ucrt::string::iswlower(0xb5), 0);
        }
    }

    #[test]
    fn writable_pointer_slot_redirects_classification_for_one_dll_only() {
        unsafe {
            let words = msvcr80::_wctype.cast::<u16>();
            let slot = msvcr80::__p__pwctype();
            assert_eq!(words.read_unaligned(), 0);
            assert_eq!(slot.cast_const().cast::<()>(), msvcr80::_pwctype);
            assert_eq!(slot.read_unaligned(), words.add(1));
            assert_eq!(msvcr80::__pwctype_func(), words.add(1));
            assert_ne!(msvcr80::_pwctype, msvcr90::_pwctype);
            assert_ne!(msvcr80::_wctype, msvcr90::_wctype);

            // Deliberately odd address, with a guest table marking '#' as a digit.
            let mut raw = [0u16; 257];
            let table = raw.as_mut_ptr().cast::<u8>().add(1).cast::<u16>();
            let ch = b'#' as u16;
            table.add(ch as usize).write_unaligned(_DIGIT);
            slot.write_unaligned(table);
            let redirected = msvcr80::__pwctype_func();
            let digit = msvcr80::_iswdigit_l(ch, ptr::null_mut());
            let other = msvcr90::iswdigit(ch);
            slot.write_unaligned(words.add(1));
            assert_eq!(redirected, table.cast_const());
            assert_eq!(digit, i32::from(_DIGIT));
            assert_eq!(other, 0);
            assert_eq!(msvcr80::iswdigit(ch), 0);
        }
    }
}
