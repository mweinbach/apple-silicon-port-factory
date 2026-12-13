// SPDX-License-Identifier: LGPL-2.1-or-later
// Adapted from Wine 12.0-rc2 dlls/msvcp90/{msvcp90.h,locale.c} and
// dlls/msvcp60/tests/string.c, copyright 2010 Piotr Caban for CodeWeavers.
// Checked against dlls/msvcp120/tests/msvcp120.c, copyright 2014 Yifu
// Wang for ESRI, and dlls/msvcm{80,90}/msvcm*.spec.
// See THIRD_PARTY_NOTICES.md and LICENSE-LGPL-2.1.

//! Conversions for the CRTs with an integer mbstate_t. In these DLLs
//! _Mbrtowc remembers a DBCS lead byte between calls. _Cvtvec changed
//! from a pair of DWORDs to a 44-byte snapshot in Visual Studio 2012.

use super::{invoke, wide, Cvtvec};
use crate::kernel32::string as nls;
use crate::ucrt::{convert, locale as crt};
use std::cell::Cell;
use std::ffi::c_void;
use std::ptr::null_mut;

// Vtables before VS 2012 do not contain the _Incref and _Decref slots.
pub(in crate::misc) unsafe extern "win64" fn always_100(this: *const c_void) -> u8 {
    invoke(this, 1, [0; 7]).unwrap_or(0) as u8
}

// The 44-byte return buffer is argument 1 for _Getcvt, argument 2
// for _Locinfo::_Getcvt. The older eight-byte free return is in RAX
// and is implemented by locale::legacy::cvtvec.
pub(in crate::misc) unsafe extern "win64" fn getcvt_110(out: *mut Cvtvec) -> *mut Cvtvec {
    if !out.is_null() {
        let mut cvt = Cvtvec {
            page: crt::mb_cp(),
            mb_cur_max: crt::___mb_cur_max_func() as u32,
            is_clocale: i32::from(crt::c_locale_active()),
            is_lead_byte: [0; 32],
        };
        // msvcp120/tests/msvcp120.c checks this against _ismbblead
        // before and after _setmbcp, independently of LC_CTYPE.
        if cvt.mb_cur_max > 1 {
            for b in 0..=255usize {
                if crt::_ismbblead(b as u32) != 0 {
                    cvt.is_lead_byte[b / 8] |= 1 << (b % 8);
                }
            }
        }
        out.write_unaligned(cvt);
    }
    out
}

pub(in crate::misc) unsafe extern "win64" fn getcvt_member_110(
    _this: *const u8,
    out: *mut Cvtvec,
) -> *mut Cvtvec {
    getcvt_110(out)
}

pub(super) unsafe fn page100(cvt: *const u64) -> u32 {
    if cvt.is_null() {
        crt::mb_cp()
    } else {
        // A caller may initialize only the _Page member. Avoid reading
        // the preceding _Handle field as part of a packed scalar.
        cvt.cast::<u32>().add(1).read_unaligned()
    }
}

unsafe fn page110(cvt: *const Cvtvec) -> u32 {
    if cvt.is_null() {
        crt::mb_cp()
    } else {
        std::ptr::addr_of!((*cvt).page).read_unaligned()
    }
}

// Legacy _Mbrtowc reports the full character width (2) even when the
// caller supplied its lead byte earlier. Facet code must separately
// account for the one byte consumed from the new buffer in that case.
pub(super) unsafe fn decode(
    page: u32,
    out: *mut u16,
    input: *const u8,
    size: usize,
    state: *mut u32,
) -> i32 {
    if size == 0 || input.is_null() {
        return 0;
    }
    let byte = input.read();
    let mut local = 0;
    let state = if state.is_null() { &mut local } else { state };
    if page == 0 {
        state.write_unaligned(0);
        if !out.is_null() {
            out.write_unaligned(byte as u16);
        }
        return i32::from(byte != 0);
    }

    let saved = state.read_unaligned();
    let pair;
    let bytes = if saved != 0 {
        state.write_unaligned(0);
        pair = [saved as u8, byte];
        &pair[..]
    } else if nls::IsDBCSLeadByteEx(page, byte) != 0 {
        if size == 1 {
            state.write_unaligned(byte as u32);
            return -2;
        }
        std::slice::from_raw_parts(input, 2)
    } else {
        std::slice::from_ref(&byte)
    };

    if !nls::valid_cp(page) {
        return wide::invalid_sequence();
    }
    match nls::decode_cp_to_utf16_strict(page, bytes, true) {
        Ok(units) if units.len() == 1 => {
            if !out.is_null() {
                out.write_unaligned(units[0]);
            }
            bytes.len() as i32
        }
        _ => wide::invalid_sequence(),
    }
}

pub(super) unsafe fn encode(page: u32, dst: *mut u8, wc: u16) -> i32 {
    // The old _Wcrtomb uses MB_LEN_MAX, not the captured _Mbcurmax.
    let cvt = Cvtvec {
        page,
        mb_cur_max: 5,
        is_clocale: i32::from(page == 0),
        is_lead_byte: [0; 32],
    };
    wide::encode(dst, wc, &cvt)
}

pub(in crate::misc) unsafe extern "win64" fn mbrtowc_100(
    out: *mut u16,
    input: *const u8,
    size: usize,
    state: *mut u32,
    cvt: *const u64,
) -> i32 {
    if size == 0 {
        return 0;
    }
    decode(page100(cvt), out, input, size, state)
}

pub(in crate::misc) unsafe extern "win64" fn mbrtowc_110(
    out: *mut u16,
    input: *const u8,
    size: usize,
    state: *mut u32,
    cvt: *const Cvtvec,
) -> i32 {
    if size == 0 {
        return 0;
    }
    decode(page110(cvt), out, input, size, state)
}

// Wine 12.0-rc2 msvcm80.spec and msvcm90.spec expose matching Win64
// decorations for _Wcrtomb and __Wcrtomb_lk. Both take char*, wchar_t,
// int*, const _Cvtvec*. Conversion uses the supplied page without changing
// global locale state or taking a second locale lock.
pub(in crate::misc) unsafe extern "win64" fn wcrtomb_100(
    dst: *mut u8,
    wc: u16,
    _state: *mut u32,
    cvt: *const u64,
) -> i32 {
    encode(page100(cvt), dst, wc)
}

pub(in crate::misc) unsafe extern "win64" fn wcrtomb_110(
    dst: *mut u8,
    wc: u16,
    _state: *mut u32,
    cvt: *const Cvtvec,
) -> i32 {
    encode(page110(cvt), dst, wc)
}

// Each DLL has separate implicit states for mbrlen and mbrtowc. The
// reentrant CRT also keeps these states private to the calling thread.
thread_local! {
    static LENGTH_STATE: [Cell<u32>; 3] = const { [const { Cell::new(0) }; 3] };
    static INPUT_STATE: [Cell<u32>; 3] = const { [const { Cell::new(0) }; 3] };
}

const fn state_index(version: u32) -> usize {
    match version {
        60 => 0,
        70 => 1,
        71 => 2,
        _ => unreachable!(),
    }
}

pub(in crate::misc) unsafe extern "win64" fn mbrlen_for<const V: u32>(
    input: *const u8,
    n: usize,
    state: *mut u32,
) -> usize {
    if state.is_null() {
        LENGTH_STATE.with(|st| convert::mbrlen(input, n, st[state_index(V)].as_ptr()))
    } else {
        convert::mbrlen(input, n, state)
    }
}

pub(in crate::misc) unsafe extern "win64" fn mbrtowc_for<const V: u32>(
    out: *mut u16,
    input: *const u8,
    n: usize,
    state: *mut u32,
) -> usize {
    if state.is_null() {
        INPUT_STATE.with(|st| convert::mbrtowc(out, input, n, st[state_index(V)].as_ptr()))
    } else {
        convert::mbrtowc(out, input, n, state)
    }
}

pub(in crate::misc) unsafe extern "win64" fn mbrlen(
    input: *const u8,
    n: usize,
    state: *mut u32,
) -> usize {
    mbrlen_for::<60>(input, n, state)
}

pub(in crate::misc) unsafe extern "win64" fn mbrtowc(
    out: *mut u16,
    input: *const u8,
    n: usize,
    state: *mut u32,
) -> usize {
    mbrtowc_for::<60>(out, input, n, state)
}

pub(in crate::misc) unsafe extern "win64" fn wcsrtombs(
    dst: *mut u8,
    src: *mut *const u16,
    n: usize,
    state: *mut u32,
) -> usize {
    // VS6 resets its four-byte state even for a sizing query.
    if !state.is_null() {
        state.write_unaligned(0);
    }
    convert::wcsrtombs(dst, src, n, null_mut())
}
