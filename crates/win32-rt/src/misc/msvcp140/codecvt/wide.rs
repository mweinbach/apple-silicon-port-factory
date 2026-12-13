// Adapted from Wine 12.0-rc2 dlls/msvcp90/{locale.c,msvcp90.h}
// and dlls/msvcp140/tests/msvcp140.c. Copyright 2010 Piotr Caban for
// CodeWeavers, 2016 Daniel Lehman. LGPL-2.1-or-later.
// See THIRD_PARTY_NOTICES.md and LICENSE-LGPL-2.1.

//! MSVC 14.x wide and unsigned-short conversions. The ABI and cursor
//! behavior are checked against Microsoft STL stl/inc/xlocale and
//! stl/src/{xmbtowc,xwctomb}.cpp, where these differ from older CRTs.

use super::*;
use crate::kernel32::string as nls;
use crate::ucrt::{errno, locale as crt, string as ctype};
use std::mem::MaybeUninit;
use std::ptr::{self, null};

pub(super) const MB_LEN_MAX: usize = 5;

// The free function and the member with an implicit this pointer have
// different hidden return-buffer positions. Both snapshot LC_CTYPE.
pub(in crate::misc) unsafe fn getcvt(out: *mut Cvtvec) -> *mut Cvtvec {
    if !out.is_null() {
        let page = crt::mb_cp();
        let mut cvt = Cvtvec {
            page,
            mb_cur_max: crt::___mb_cur_max_func() as u32,
            is_clocale: i32::from(crt::c_locale_active()),
            is_lead_byte: [0; 32],
        };
        if cvt.is_clocale == 0 {
            let kinds = ctype::__pctype_func();
            for b in 0..=255usize {
                if kinds.add(b).read_unaligned() & ctype::_LEADBYTE != 0 {
                    cvt.is_lead_byte[b / 8] |= 1 << (b % 8);
                }
            }
        }
        out.write_unaligned(cvt);
    }
    out
}

pub(in crate::misc) unsafe extern "win64" fn wide_init(this: *mut CodecvtW, _loc: *const Locinfo) {
    if !this.is_null() {
        getcvt(ptr::addr_of_mut!((*this).cvt));
    }
}

unsafe fn wide_ctor(
    this: *mut CodecvtW,
    ambient: bool,
    refs: usize,
    table: &[Ptr],
) -> *mut CodecvtW {
    if !initialize(this, refs, table).is_null() {
        if !ambient {
            // Default _Locinfo constructs the classic C locale. Do not
            // temporarily change the process locale for this known case.
            ptr::addr_of_mut!((*this).cvt).write_unaligned(Cvtvec {
                page: 0,
                mb_cur_max: 1,
                is_clocale: 1,
                is_lead_byte: [0; 32],
            });
        } else {
            wide_init(this, null());
        }
    }
    this
}

pub(in crate::misc) unsafe extern "win64" fn wide_loc(
    this: *mut CodecvtW,
    loc: *const Locinfo,
    refs: usize,
) -> *mut CodecvtW {
    wide_ctor(this, !loc.is_null(), refs, &WIDE.slots)
}

pub(in crate::misc) unsafe extern "win64" fn short_loc(
    this: *mut CodecvtW,
    loc: *const Locinfo,
    refs: usize,
) -> *mut CodecvtW {
    wide_ctor(this, !loc.is_null(), refs, &SHORT.slots)
}

pub(in crate::misc) unsafe extern "win64" fn codecvt_w_ctor(
    this: *mut CodecvtW,
    refs: usize,
) -> *mut CodecvtW {
    wide_loc(this, null(), refs)
}

pub(in crate::misc) unsafe extern "win64" fn short_refs(
    this: *mut CodecvtW,
    refs: usize,
) -> *mut CodecvtW {
    short_loc(this, null(), refs)
}

pub(in crate::misc) unsafe extern "win64" fn short_default(this: *mut CodecvtW) -> *mut CodecvtW {
    short_refs(this, 0)
}

pub(in crate::misc) unsafe extern "win64" fn wide_default(this: *mut CodecvtW) -> *mut CodecvtW {
    codecvt_w_ctor(this, 0)
}

pub(super) unsafe fn wide_getcat(
    slot: *mut *const Facet,
    loc: *const c_void,
    table: &[Ptr],
    ambient: bool,
) -> usize {
    allocate(slot, |p| {
        if loc.is_null() {
            return wide_ctor(p, ambient, 0, table);
        }
        let name = locale::locale_name(loc.cast());
        locale::with_locinfo(name, |_| wide_ctor(p, true, 0, table)).unwrap_or(null_mut())
    })
}

pub(in crate::misc) unsafe extern "win64" fn codecvt_w_getcat(
    slot: *mut *const Facet,
    loc: *const c_void,
) -> usize {
    wide_getcat(slot, loc, &WIDE.slots, false)
}

pub(in crate::misc) unsafe extern "win64" fn short_getcat(
    slot: *mut *const Facet,
    loc: *const c_void,
) -> usize {
    wide_getcat(slot, loc, &SHORT.slots, false)
}

pub(in crate::misc) unsafe extern "win64" fn wide_max(this: *const CodecvtW) -> i32 {
    if this.is_null() {
        return 0;
    }
    ptr::addr_of!((*this).cvt.mb_cur_max).read_unaligned() as i32
}

pub(in crate::misc) unsafe extern "win64" fn wide_encoding(this: *const CodecvtW) -> i32 {
    i32::from(wide_max(this) == 1)
}

pub(super) fn invalid_sequence() -> i32 {
    errno::set(errno::EILSEQ);
    -1
}

// _Cvtvec is frozen when the facet is constructed. Never replace its
// lead-byte bitmap or C locale flag with the current process settings.
unsafe fn snapshot(cvt: *const Cvtvec) -> Cvtvec {
    if !cvt.is_null() {
        return cvt.read_unaligned();
    }
    let mut local = MaybeUninit::<Cvtvec>::uninit();
    getcvt(local.as_mut_ptr());
    local.assume_init()
}

pub(super) unsafe fn encode(dst: *mut u8, wc: u16, cvt: &Cvtvec) -> i32 {
    if dst.is_null() {
        errno::set(errno::EINVAL);
        return -1;
    }
    if cvt.is_clocale != 0 {
        if wc > 255 {
            return invalid_sequence();
        }
        dst.write(wc as u8);
        return 1;
    }

    // Both WideCharToMultiByte failure and default-character substitution
    // are EILSEQ. Stage the bytes so a failed conversion leaves dst alone.
    let room = (cvt.mb_cur_max as usize).min(MB_LEN_MAX);
    if room == 0 || !nls::valid_cp(cvt.page) {
        return invalid_sequence();
    }
    if cvt.page == 65001 {
        let Some(ch) = char::from_u32(wc as u32) else {
            return invalid_sequence();
        };
        let mut scratch = [0; 4];
        let s = ch.encode_utf8(&mut scratch);
        if s.len() > room {
            return invalid_sequence();
        }
        ptr::copy_nonoverlapping(s.as_ptr(), dst, s.len());
        return s.len() as i32;
    }
    match nls::encode_utf16_to_cp(cvt.page, &[wc], None) {
        Ok((bytes, false)) if (1..=room).contains(&bytes.len()) => {
            ptr::copy_nonoverlapping(bytes.as_ptr(), dst, bytes.len());
            bytes.len() as i32
        }
        _ => invalid_sequence(),
    }
}

pub(in crate::misc) unsafe extern "win64" fn wcrtomb(
    dst: *mut u8,
    wc: u16,
    _state: *mut u64,
    cvt: *const Cvtvec,
) -> i32 {
    encode(dst, wc, &snapshot(cvt))
}

// _Mbrtowc emits exactly one wchar_t. A partial character is left entirely
// in the input buffer for retry, and the caller's mbstate is untouched.
unsafe fn decode(out: *mut u16, src: *const u8, len: usize, cvt: &Cvtvec) -> i32 {
    if len == 0 || src.is_null() {
        return 0;
    }
    let lead = src.read();
    let (wc, width) = if lead == 0 || cvt.is_clocale != 0 {
        (lead as u16, usize::from(lead != 0))
    } else if cvt.mb_cur_max == 4 && cvt.page == 65001 {
        let width = match lead {
            0..=0x7f => 1,
            0xc0..=0xdf => 2,
            0xe0..=0xef => 3,
            _ => return invalid_sequence(),
        };
        let prefix = std::slice::from_raw_parts(src, width.min(len));
        if prefix[1..].iter().any(|b| b & 0xc0 != 0x80) {
            return invalid_sequence();
        }
        if len < width {
            return -2;
        }
        let Some(ch) = std::str::from_utf8(prefix)
            .ok()
            .and_then(|s| s.chars().next())
        else {
            return invalid_sequence();
        };
        (ch as u16, width)
    } else {
        let dbcs =
            cvt.mb_cur_max == 2 && cvt.is_lead_byte[lead as usize / 8] & (1 << (lead % 8)) != 0;
        let width = if dbcs { 2 } else { 1 };
        if len < width {
            return -2;
        }
        if !nls::valid_cp(cvt.page) {
            return invalid_sequence();
        }
        let bytes = std::slice::from_raw_parts(src, width);
        match nls::decode_cp_to_utf16_strict(cvt.page, bytes, true) {
            Ok(wide) if wide.len() == 1 => (wide[0], width),
            _ => return invalid_sequence(),
        }
    };
    if !out.is_null() {
        out.write_unaligned(wc);
    }
    width as i32
}

pub(in crate::misc) unsafe fn mbrtowc(
    out: *mut u16,
    src: *const u8,
    len: usize,
    _state: *mut u64,
    cvt: *const Cvtvec,
) -> i32 {
    if len == 0 || src.is_null() {
        return 0;
    }
    decode(out, src, len, &snapshot(cvt))
}

pub(in crate::misc) unsafe extern "win64" fn wide_in(
    this: *const CodecvtW,
    _state: *mut u64,
    from: *const u8,
    from_end: *const u8,
    from_next: *mut *const u8,
    to: *mut u16,
    to_end: *mut u16,
    to_next: *mut *mut u16,
) -> i32 {
    convert(from, from_end, from_next, to, to_end, to_next, |buf| {
        if this.is_null() {
            return ERROR;
        }
        let cvt = ptr::addr_of!((*this).cvt).read_unaligned();
        while buf.remaining != 0 {
            if buf.available == 0 {
                return PARTIAL;
            }
            match decode(buf.dst, buf.src, buf.remaining, &cvt) {
                -1 => return ERROR,
                -2 => return PARTIAL,
                n => buf.advance(n.max(1) as usize, 1),
            }
        }
        OK
    })
}

pub(in crate::misc) unsafe extern "win64" fn wide_out(
    this: *const CodecvtW,
    _state: *mut u64,
    from: *const u16,
    from_end: *const u16,
    from_next: *mut *const u16,
    to: *mut u8,
    to_end: *mut u8,
    to_next: *mut *mut u8,
) -> i32 {
    convert(from, from_end, from_next, to, to_end, to_next, |buf| {
        if this.is_null() {
            return ERROR;
        }
        let cvt = ptr::addr_of!((*this).cvt).read_unaligned();
        while buf.remaining != 0 {
            if buf.available == 0 {
                return PARTIAL;
            }
            let mut out = [0; MB_LEN_MAX];
            let len = encode(out.as_mut_ptr(), buf.src.read_unaligned(), &cvt);
            if len < 0 {
                return ERROR;
            }
            if len as usize > buf.available {
                return PARTIAL;
            }
            ptr::copy_nonoverlapping(out.as_ptr(), buf.dst, len as usize);
            buf.advance(1, len as usize);
        }
        OK
    })
}

pub(in crate::misc) unsafe extern "win64" fn wide_unshift(
    this: *const CodecvtW,
    _state: *mut u64,
    to: *mut u8,
    end: *mut u8,
    next: *mut *mut u8,
) -> i32 {
    if this.is_null() || next.is_null() {
        return ERROR;
    }
    next.write_unaligned(to);
    let Some(available) = count(to, end) else {
        return ERROR;
    };
    let cvt = ptr::addr_of!((*this).cvt).read_unaligned();
    let mut out = [0; MB_LEN_MAX];
    let len = encode(out.as_mut_ptr(), 0, &cvt);
    if len <= 0 {
        return ERROR;
    }
    // Emit any shift bytes preceding the encoded NUL.
    let shift = len as usize - 1;
    if shift > available {
        return PARTIAL;
    }
    if shift != 0 {
        ptr::copy_nonoverlapping(out.as_ptr(), to, shift);
        next.write_unaligned(to.add(shift));
    }
    OK
}

pub(in crate::misc) unsafe extern "win64" fn wide_length(
    this: *const CodecvtW,
    _state: *mut u64,
    from: *const u8,
    from_end: *const u8,
    mut max: usize,
) -> i32 {
    if this.is_null() {
        return 0;
    }
    let cvt = ptr::addr_of!((*this).cvt).read_unaligned();
    let Some(remaining) = count(from, from_end) else {
        return 0;
    };
    let mut advanced = 0;
    while advanced < remaining && max != 0 {
        let n = decode(null_mut(), from.add(advanced), remaining - advanced, &cvt);
        if n < 0 {
            break;
        }
        advanced += n.max(1) as usize;
        if advanced >= i32::MAX as usize {
            return i32::MAX;
        }
        max -= 1;
    }
    advanced as i32
}
