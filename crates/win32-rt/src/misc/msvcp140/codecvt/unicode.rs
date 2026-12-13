// Adapted from Wine 12.0-rc2 dlls/msvcp90/{locale.c,msvcp90.h}
// and dlls/msvcp140/tests/msvcp140.c. Copyright 2010 Piotr Caban for
// CodeWeavers, 2016 Daniel Lehman. LGPL-2.1-or-later.
// See THIRD_PARTY_NOTICES.md and LICENSE-LGPL-2.1.

//! MSVC 14.x UTF conversion state. The Unicode facet layout, modes
//! and return conventions are checked against Microsoft STL stl/inc/xlocale.
//! These facets predate the four-byte limit of modern UTF-8. Their extended
//! encodings are local to these members and do not affect other decoders.

use super::*;
use std::ptr::{self, null};

pub(super) const GENERATE_HEADER: u32 = 2;
pub(super) const CONSUME_HEADER: u32 = 4;
const UTF8_BOM: [u8; 3] = [0xef, 0xbb, 0xbf];

unsafe fn utf_ctor(
    this: *mut CodecvtU32,
    maxcode: u32,
    mode: u32,
    refs: usize,
    table: &[Ptr],
) -> *mut CodecvtU32 {
    if !initialize(this, refs, table).is_null() {
        ptr::addr_of_mut!((*this).maxcode).write_unaligned(maxcode);
        ptr::addr_of_mut!((*this).mode).write_unaligned(mode);
    }
    this
}

pub(in crate::misc) unsafe extern "win64" fn utf16_mode(
    this: *mut CodecvtU32,
    _loc: *const Locinfo,
    maxcode: u32,
    mode: u32,
    refs: usize,
) -> *mut CodecvtU32 {
    utf_ctor(this, maxcode, mode, refs, &UTF16.slots)
}

pub(in crate::misc) unsafe extern "win64" fn utf16_loc(
    this: *mut CodecvtU32,
    loc: *const Locinfo,
    refs: usize,
) -> *mut CodecvtU32 {
    utf16_mode(this, loc, 0x10ffff, CONSUME_HEADER, refs)
}

pub(in crate::misc) unsafe extern "win64" fn utf16_refs(
    this: *mut CodecvtU32,
    refs: usize,
) -> *mut CodecvtU32 {
    utf16_loc(this, null(), refs)
}

pub(in crate::misc) unsafe extern "win64" fn utf16_default(
    this: *mut CodecvtU32,
) -> *mut CodecvtU32 {
    utf16_refs(this, 0)
}

pub(in crate::misc) unsafe extern "win64" fn codecvt_u32_ctor(
    this: *mut CodecvtU32,
    refs: usize,
) -> *mut CodecvtU32 {
    utf32_mode(this, null(), u32::MAX, CONSUME_HEADER, refs)
}

pub(in crate::misc) unsafe extern "win64" fn utf32_default(
    this: *mut CodecvtU32,
) -> *mut CodecvtU32 {
    codecvt_u32_ctor(this, 0)
}

pub(in crate::misc) unsafe extern "win64" fn utf32_loc(
    this: *mut CodecvtU32,
    _loc: *const Locinfo,
    refs: usize,
) -> *mut CodecvtU32 {
    codecvt_u32_ctor(this, refs)
}

// The decorated constructor includes the _Locinfo reference at argument 2.
// Unlike Wine's char32 stub, the MSVC signature and layout match char16.
pub(in crate::misc) unsafe extern "win64" fn utf32_mode(
    this: *mut CodecvtU32,
    _loc: *const Locinfo,
    maxcode: u32,
    mode: u32,
    refs: usize,
) -> *mut CodecvtU32 {
    utf_ctor(this, maxcode, mode, refs, &UTF32.slots)
}

// These UTF facets do not depend on _Locinfo. Their _Getcat can therefore
// build the facet without changing or temporarily locking the C locale.
pub(in crate::misc) unsafe extern "win64" fn utf16_getcat(
    slot: *mut *const Facet,
    _loc: *const c_void,
) -> usize {
    allocate(slot, |p| utf16_default(p))
}

pub(in crate::misc) unsafe extern "win64" fn utf32_getcat(
    slot: *mut *const Facet,
    _loc: *const c_void,
) -> usize {
    allocate(slot, |p| utf32_default(p))
}

unsafe fn flags(this: *const CodecvtU32) -> u32 {
    if this.is_null() {
        0
    } else {
        ptr::addr_of!((*this).mode).read_unaligned()
    }
}

pub(in crate::misc) unsafe extern "win64" fn utf_max(this: *const CodecvtU32) -> i32 {
    let mode = flags(this);
    if mode & CONSUME_HEADER != 0 {
        9 // BOM and up to six input bytes
    } else if mode & GENERATE_HEADER != 0 {
        7 // BOM and four bytes for one surrogate pair
    } else {
        6
    }
}

pub(in crate::misc) unsafe extern "win64" fn utf32_max(this: *const CodecvtU32) -> i32 {
    if flags(this) & (CONSUME_HEADER | GENERATE_HEADER) != 0 {
        9
    } else {
        6
    }
}

pub(in crate::misc) unsafe extern "win64" fn utf32_encoding(this: *const CodecvtU32) -> i32 {
    if flags(this) & (CONSUME_HEADER | GENERATE_HEADER) != 0 {
        -1
    } else {
        0
    }
}

pub(in crate::misc) unsafe extern "win64" fn utf16_unshift(
    _this: *const c_void,
    state: *mut u64,
    to: *mut u8,
    _end: *mut u8,
    next: *mut *mut u8,
) -> i32 {
    let pending = state.is_null() || state.cast::<u16>().read_unaligned() > 1;
    finish_shift(to, next, if pending { ERROR } else { OK })
}

struct Prefix {
    code: u32,
    used: usize,
    split: bool,
}

// The C++14 ABI accepts historical 5/6-byte forms and encoded surrogate
// units. A char16_t conversion may leave the last byte for the low word.
// On malformed input return the exact byte offset where conversion stops.
fn prefix(src: &[u8], allow_split: bool) -> Result<Option<Prefix>, usize> {
    let first = src[0];
    let (width, mask) = match first {
        0x00..=0x7f => (1, 0x7f),
        0x80..=0xbf => return Err(1),
        0xc0..=0xdf => (2, 0x1f),
        0xe0..=0xef => (3, 0x0f),
        0xf0..=0xf7 => (4, 0x07),
        0xf8..=0xfb => (5, 0x03),
        _ => (6, 0x03),
    };
    let split = allow_split && width >= 4;
    let used = width - usize::from(split);
    if src.len() < used {
        return Ok(None);
    }
    let mut code = (first & mask) as u32;
    for (index, &b) in src.iter().take(used).enumerate().skip(1) {
        if b & 0xc0 != 0x80 {
            return Err(index);
        }
        code = (code << 6) | (b & 0x3f) as u32;
    }
    if split {
        code <<= 6;
    }
    Ok(Some(Prefix { code, used, split }))
}

fn read_utf16(src: &[u8], prior: u16, max: u32) -> Result<Option<(u16, u16, usize)>, usize> {
    if prior > 1 {
        if src[0] & 0xc0 != 0x80 {
            return Err(0);
        }
        return Ok(Some((prior | (src[0] & 0x3f) as u16, 1, 1)));
    }
    let Some(Prefix {
        mut code,
        mut used,
        split,
    }) = prefix(src, true)?
    else {
        return Ok(None);
    };
    if code > max.min(0x10ffff) {
        return Err(used);
    }
    if code >= 0x10000 {
        let value = code - 0x10000;
        return Ok(Some((
            0xd800 | (value >> 10) as u16,
            0xdc00 | (value & 0x3ff) as u16,
            used,
        )));
    }
    if split {
        // An overlong representation of a single unit still needs its
        // final byte. Do not deliver a surrogate or consume an incomplete prefix.
        if used == src.len() {
            return Ok(None);
        }
        let byte = src[used];
        used += 1;
        if byte & 0xc0 != 0x80 {
            return Err(used);
        }
        code |= (byte & 0x3f) as u32;
    }
    Ok(Some((code as u16, 1, used)))
}

pub(in crate::misc) unsafe extern "win64" fn utf16_in(
    this: *const CodecvtU32,
    state: *mut u64,
    from: *const u8,
    from_end: *const u8,
    from_next: *mut *const u8,
    to: *mut u16,
    to_end: *mut u16,
    to_next: *mut *mut u16,
) -> i32 {
    convert(from, from_end, from_next, to, to_end, to_next, |buf| {
        if this.is_null() || state.is_null() {
            return ERROR;
        }
        let max = ptr::addr_of!((*this).maxcode).read_unaligned();
        let consume = flags(this) & CONSUME_HEADER != 0;
        let state = state.cast::<u16>();
        let mut skipped = false;
        let mut incomplete = false;
        while buf.remaining > 0 && buf.available > 0 {
            let src = std::slice::from_raw_parts(buf.src, buf.remaining.min(6));
            let prior = state.read_unaligned();
            let (value, pending, n) = match read_utf16(src, prior, max) {
                Err(n) => {
                    buf.advance(n, 0);
                    return ERROR;
                }
                Ok(None) => {
                    incomplete = true;
                    break;
                }
                Ok(Some(unit)) => unit,
            };
            state.write_unaligned(pending);
            if prior == 0 && consume && value == 0xfeff {
                skipped = true;
                buf.advance(n, 0);
            } else {
                buf.dst.write_unaligned(value);
                buf.advance(n, 1);
            }
        }
        // char16_t records a new rollback position at each lead byte.
        // A truncated suffix gives partial even after preceding units.
        if buf.dst != to && !incomplete {
            return OK;
        }
        if skipped {
            // The initial call retries after a BOM, rolling its input
            // back to the header if that retry returned partial.
            buf.src = from;
            state.write_unaligned(0);
        }
        PARTIAL
    })
}

pub(in crate::misc) unsafe extern "win64" fn utf32_in(
    this: *const CodecvtU32,
    state: *mut u64,
    from: *const u8,
    from_end: *const u8,
    from_next: *mut *const u8,
    to: *mut u32,
    to_end: *mut u32,
    to_next: *mut *mut u32,
) -> i32 {
    convert(from, from_end, from_next, to, to_end, to_next, |buf| {
        if this.is_null() || state.is_null() {
            return ERROR;
        }
        let max = ptr::addr_of!((*this).maxcode).read_unaligned();
        let consume = flags(this) & CONSUME_HEADER != 0;
        let state = state.cast::<u8>();
        let mut skipped = false;
        while buf.remaining != 0 && buf.available != 0 {
            let src = std::slice::from_raw_parts(buf.src, buf.remaining.min(6));
            let prefix = match prefix(src, false) {
                Err(n) => {
                    buf.advance(n, 0);
                    return ERROR;
                }
                Ok(None) => break,
                Ok(Some(p)) => p,
            };
            if state.read() == 0 {
                state.write(1);
                if consume && prefix.code == 0xfeff {
                    buf.advance(prefix.used, 0);
                    skipped = true;
                    continue;
                }
            }
            if prefix.code > max {
                buf.advance(prefix.used, 0);
                return ERROR;
            }
            buf.dst.write_unaligned(prefix.code);
            buf.advance(prefix.used, 1);
        }
        if buf.dst != to {
            return OK;
        }
        if skipped {
            buf.src = from;
            state.write(0);
        }
        PARTIAL
    })
}

// Encode up to 32 payload bits. The usual Rust scalar APIs intentionally
// reject the extended input handled by these two MSVC specializations.
fn encode_word(mut code: u32) -> ([u8; 6], usize) {
    let width = match code {
        0..=0x7f => 1,
        0x80..=0x7ff => 2,
        0x800..=0xffff => 3,
        0x10000..=0x1fffff => 4,
        0x200000..=0x3ffffff => 5,
        _ => 6,
    };
    let mut bytes = [0; 6];
    for byte in bytes[1..width].iter_mut().rev() {
        *byte = 0x80 | (code & 0x3f) as u8;
        code >>= 6;
    }
    bytes[0] = [0, 0, 0xc0, 0xe0, 0xf0, 0xf8, 0xfc][width] | code as u8;
    (bytes, width)
}

unsafe fn write_unit<T>(buf: &mut Buffer<T, u8>, bom: bool, bytes: &[u8]) -> bool {
    let head = if bom { UTF8_BOM.len() } else { 0 };
    if head + bytes.len() > buf.available {
        return false;
    }
    if bom {
        ptr::copy_nonoverlapping(UTF8_BOM.as_ptr(), buf.dst, head);
    }
    ptr::copy_nonoverlapping(bytes.as_ptr(), buf.dst.add(head), bytes.len());
    buf.advance(1, head + bytes.len());
    true
}

pub(in crate::misc) unsafe extern "win64" fn utf16_out(
    this: *const CodecvtU32,
    state: *mut u64,
    from: *const u16,
    from_end: *const u16,
    from_next: *mut *const u16,
    to: *mut u8,
    to_end: *mut u8,
    to_next: *mut *mut u8,
) -> i32 {
    convert(from, from_end, from_next, to, to_end, to_next, |buf| {
        if this.is_null() || state.is_null() {
            return ERROR;
        }
        let generate = flags(this) & GENERATE_HEADER != 0;
        let state = state.cast::<u16>();
        while buf.remaining != 0 && buf.available != 0 {
            let prior = state.read_unaligned();
            let ch = buf.src.read_unaligned();
            // Output the first byte with a high surrogate. The remaining
            // three bytes become available when the low surrogate arrives.
            let (value, pending) = if prior > 1 {
                if !(0xdc00..=0xdfff).contains(&ch) {
                    return ERROR;
                }
                ((u32::from(prior) << 10) | u32::from(ch & 0x3ff), 1)
            } else if (0xd800..=0xdbff).contains(&ch) {
                let saved = (ch & 0x3ff) + 0x40;
                (u32::from(saved) << 10, saved)
            } else {
                (u32::from(ch), 1)
            };
            let (bytes, n) = encode_word(value);
            let fragment = if pending > 1 {
                &bytes[..1]
            } else if prior > 1 && n >= 4 {
                &bytes[n - 3..n]
            } else {
                &bytes[..n]
            };
            if !write_unit(buf, prior == 0 && generate, fragment) {
                break;
            }
            state.write_unaligned(pending);
        }
        if buf.src == from {
            PARTIAL
        } else {
            OK
        }
    })
}

pub(in crate::misc) unsafe extern "win64" fn utf32_out(
    this: *const CodecvtU32,
    state: *mut u64,
    from: *const u32,
    from_end: *const u32,
    from_next: *mut *const u32,
    to: *mut u8,
    to_end: *mut u8,
    to_next: *mut *mut u8,
) -> i32 {
    convert(from, from_end, from_next, to, to_end, to_next, |buf| {
        if this.is_null() || state.is_null() {
            return ERROR;
        }
        let max = ptr::addr_of!((*this).maxcode).read_unaligned();
        let generate = flags(this) & GENERATE_HEADER != 0;
        let state = state.cast::<u8>();
        while buf.remaining != 0 && buf.available != 0 {
            let value = buf.src.read_unaligned();
            if value > max {
                return ERROR;
            }
            let (bytes, n) = encode_word(value);
            let first = state.read() == 0;
            // Unlike char16_t, char32_t records the header decision even
            // if the complete first sequence cannot fit in this buffer.
            if first {
                state.write(1);
            }
            if !write_unit(buf, first && generate, &bytes[..n]) {
                break;
            }
        }
        if buf.src == from {
            PARTIAL
        } else {
            OK
        }
    })
}

// length performs the same stateful conversions, with room for one
// unit at a time, counting bytes only after successful conversions.
type Decoder<T> = unsafe extern "win64" fn(
    *const CodecvtU32,
    *mut u64,
    *const u8,
    *const u8,
    *mut *const u8,
    *mut T,
    *mut T,
    *mut *mut T,
) -> i32;

unsafe fn utf_length<T>(
    this: *const CodecvtU32,
    state: *mut u64,
    from: *const u8,
    end: *const u8,
    mut max: usize,
    decoder: Decoder<T>,
) -> i32 {
    if count(from, end).is_none() {
        return 0;
    }
    let mut pos = from;
    let mut unit = std::mem::MaybeUninit::<T>::uninit();
    let dest = unit.as_mut_ptr();
    while max > 0 && pos != end {
        let mut read = pos;
        let mut wrote = dest;
        if decoder(
            this,
            state,
            pos,
            end,
            &mut read,
            dest,
            dest.add(1),
            &mut wrote,
        ) != OK
            || read == pos
        {
            break;
        }
        if wrote != dest {
            max -= 1;
        }
        pos = read;
    }
    (pos as usize - from as usize).min(i32::MAX as usize) as i32
}

pub(in crate::misc) unsafe extern "win64" fn utf16_length(
    this: *const CodecvtU32,
    state: *mut u64,
    from: *const u8,
    end: *const u8,
    max: usize,
) -> i32 {
    utf_length(this, state, from, end, max, utf16_in)
}

pub(in crate::misc) unsafe extern "win64" fn utf32_length(
    this: *const CodecvtU32,
    state: *mut u64,
    from: *const u8,
    end: *const u8,
    max: usize,
) -> i32 {
    utf_length(this, state, from, end, max, utf32_in)
}
