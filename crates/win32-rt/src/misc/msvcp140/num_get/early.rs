// Adapted from Wine 12.0-rc2 dlls/msvcp90/{locale.c,msvcp90.h}.
// Copyright 2010 Piotr Caban for CodeWeavers
// SPDX-License-Identifier: LGPL-2.1-or-later

//! VC6, VC8, VC9 and VC10 num_get. Overload ordering matches the later
//! libraries, with two fewer virtual functions preceding the overloads.

use super::*;

const fn table<const V: u32, const K: u8>(addr: *const Table<12, 2>) -> Table<12, 2> {
    let desc: &[u8] = match K {
        b'D' => b".?AV?$num_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@",
        b'G' => b".?AV?$num_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@",
        _ => b".?AV?$num_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@",
    };
    Table::new(
        addr,
        [desc, b".?AVfacet@locale@std@@"],
        [
            Ptr(numeric::delete_early as *const ()),
            Ptr(do_get::<V, K, PTR> as *const ()),
            Ptr(do_get::<V, K, LONG_DOUBLE> as *const ()),
            Ptr(do_get::<V, K, DOUBLE> as *const ()),
            Ptr(do_get::<V, K, FLOAT> as *const ()),
            Ptr(do_get::<V, K, UNSIGNED_64> as *const ()),
            Ptr(do_get::<V, K, SIGNED_64> as *const ()),
            Ptr(do_get::<V, K, ULONG> as *const ()),
            Ptr(do_get::<V, K, LONG> as *const ()),
            Ptr(do_get::<V, K, UINT> as *const ()),
            Ptr(do_get::<V, K, USHORT> as *const ()),
            Ptr(do_get::<V, K, BOOL> as *const ()),
        ],
    )
}

numeric::early_constructors!(12);

pub(in crate::misc) unsafe extern "win64" fn do_get<
    const V: u32,
    const K: u8,
    const SLOT: usize,
>(
    _this: *const Facet,
    result: *mut InputIterator,
    first: *const InputIterator,
    last: *const InputIterator,
    ios: *mut BasicIos,
    state: *mut i32,
    target: *mut c_void,
) -> *mut InputIterator {
    parse_early(
        numeric::early_kind(K),
        V,
        SLOT,
        result,
        first,
        last,
        ios,
        state,
        target,
    )
}

// Unlike the VC8 member functions these are static and take the locale
// directly. VC6 keeps 31 bytes of integer spelling, including the sign.
pub(in crate::misc) unsafe extern "win64" fn getifld60<const K: u8>(
    dest: *mut u8,
    first: *mut InputIterator,
    last: *const InputIterator,
    flags: i32,
    loc: *const usize,
) -> i32 {
    getifld::<60, K>(ptr::null(), dest, first, last, flags, loc)
}

// Old decimal fields have a separate power-of-ten adjustment. They
// preserve one leading zero, keep 36 mantissa digits and eight exponent
// digits, and reject an exponent with no digits. The scan stops before
// grouping separators and hexadecimal prefixes.
pub(in crate::misc) unsafe extern "win64" fn getffld60<const K: u8>(
    dest: *mut u8,
    first: *mut InputIterator,
    last: *const InputIterator,
    loc: *const usize,
) -> i32 {
    if dest.is_null() || first.is_null() {
        return 0;
    }
    let locale = numeric::EarlyLocale::new(60, loc);
    let Some(mut cursor) = Cursor::new_early(first, last, numeric::early_kind(K), locale) else {
        dest.write(0);
        return 0;
    };
    let mut text = Vec::with_capacity(52);
    text.extend(cursor.take_sign());
    let mut valid = false;
    while cursor.atom() == Some(b'0') {
        valid = true;
        cursor.advance();
    }
    if valid {
        text.push(b'0');
    }
    let mut digits = 0;
    let mut scale = 0i32;
    while let Some(digit) = cursor.digit(10) {
        valid = true;
        if digits < 36 {
            text.push(digit);
            digits += 1;
        } else {
            scale = scale.wrapping_add(1);
        }
        cursor.advance();
    }
    if cursor.peek() == Some(cursor.punctuation.decimal) {
        text.push((*crate::ucrt::locale::localeconv()).decimal_point.read());
        cursor.advance();
        if digits == 0 {
            while cursor.atom() == Some(b'0') {
                valid = true;
                scale = scale.wrapping_sub(1);
                cursor.advance();
            }
            if scale < 0 {
                text.push(b'0');
                scale += 1;
            }
        }
        while let Some(digit) = cursor.digit(10) {
            valid = true;
            if digits < 36 {
                text.push(digit);
                digits += 1;
            }
            cursor.advance();
        }
    }
    if valid && matches!(cursor.atom(), Some(b'e' | b'E')) {
        cursor.advance();
        text.push(b'e');
        text.extend(cursor.take_sign());
        valid = false;
        while cursor.atom() == Some(b'0') {
            valid = true;
            cursor.advance();
        }
        if valid {
            text.push(b'0');
        }
        let mut exponent = 0;
        while let Some(digit) = cursor.digit(10) {
            valid = true;
            if exponent < 8 {
                text.push(digit);
                exponent += 1;
            }
            cursor.advance();
        }
    }
    if !valid {
        text.clear();
    }
    text.push(0);
    ptr::copy_nonoverlapping(text.as_ptr(), dest, text.len());
    first.write_unaligned(cursor.current);
    scale
}

pub(in crate::misc) unsafe extern "win64" fn getifld<const V: u32, const K: u8>(
    _this: *const Facet,
    dest: *mut u8,
    first: *mut InputIterator,
    last: *const InputIterator,
    flags: i32,
    loc: *const usize,
) -> i32 {
    if dest.is_null() || first.is_null() {
        return 0;
    }
    let locale = numeric::EarlyLocale::new(V, loc);
    let Some(mut cursor) = Cursor::new_early(first, last, numeric::early_kind(K), locale) else {
        dest.write(0);
        return 0;
    };
    let value = cursor.integer_field(flags, if V == 60 { 31 } else { 24 });
    if value.grouped {
        ptr::copy_nonoverlapping(value.text.as_ptr(), dest, value.text.len());
    } else {
        dest.write(0);
    }
    first.write_unaligned(cursor.current);
    value.base
}

unsafe fn get_float(
    kind: Kind,
    dest: *mut u8,
    first: *mut InputIterator,
    last: *const InputIterator,
    loc: numeric::EarlyLocale,
    hex_exp: *mut i32,
) -> i32 {
    if dest.is_null() || first.is_null() {
        return 0;
    }
    let Some(mut cursor) = Cursor::new_early(first, last, kind, loc) else {
        dest.write(0);
        return 0;
    };
    let value = cursor.float();
    first.write_unaligned(cursor.current);
    store_float_field(value, dest, hex_exp)
}

// VC8/9 pass locale directly. VC9 also introduces _Getffldx, which
// accepts ios_base and a pointer to the hexadecimal exponent.
pub(in crate::misc) unsafe extern "win64" fn getffld<const V: u32, const K: u8>(
    _this: *const Facet,
    dest: *mut u8,
    first: *mut InputIterator,
    last: *const InputIterator,
    loc: *const usize,
) -> i32 {
    get_float(
        numeric::early_kind(K),
        dest,
        first,
        last,
        numeric::EarlyLocale::new(V, loc),
        ptr::null_mut(),
    )
}

pub(in crate::misc) unsafe extern "win64" fn getffldx<const V: u32, const K: u8>(
    _this: *const Facet,
    dest: *mut u8,
    first: *mut InputIterator,
    last: *const InputIterator,
    ios: *const BasicIos,
    exp: *mut i32,
) -> i32 {
    if ios.is_null() {
        return 0;
    }
    let held = numeric::HeldEarlyLocale::from_ios(V, ios);
    get_float(numeric::early_kind(K), dest, first, last, held.view(), exp)
}

// The last three arguments are the caller's widened '0', 'a' and 'A'.
// VC9 x64 num_get::_Hexdig promotes signed char and unsigned wchar_t or
// ushort to int *before* computing the upper bounds. Check in that order
// even when the caller supplies overlapping ranges.
// Win64 callers initialize only the low byte or word. Read a register
// word explicitly because Darwin assumes promoted register arguments
// for narrow C types and can optimize away the required truncation.
pub(in crate::misc) extern "win64" fn hex_digit<const WIDE: bool>(
    _this: *const Facet,
    input: u32,
    zero: u32,
    lower: u32,
    upper: u32,
) -> i32 {
    let promote = |unit: u32| {
        if WIDE {
            i32::from(unit as u16)
        } else {
            i32::from(unit as i8)
        }
    };
    let digit = promote(input);
    for (base, start, len) in [
        (promote(zero), 0, 10),
        (promote(lower), 10, 6),
        (promote(upper), 10, 6),
    ] {
        let offset = digit - base;
        if (0..len).contains(&offset) {
            return start + offset;
        }
    }
    -1
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::transmute;

    #[test]
    fn hex_digit_ignores_unspecified_high_register_bits() {
        assert_eq!(
            hex_digit::<false>(ptr::null(), 0xaaaaff66, 0x12340030, 0x23450161, 0x0011ff41),
            15
        );
        assert_eq!(
            hex_digit::<true>(
                ptr::null(),
                0x1234ff26,
                0xaaaa_ff10,
                0xbbbb_ff41,
                0xcccc_ff21
            ),
            15
        );
        assert_eq!(
            hex_digit::<false>(ptr::null(), 0xabc0, 0xffbe, 0x00, 0x80),
            2
        );
    }

    #[test]
    fn hex_digit_accepts_widened_ranges_in_order_without_wrapping() {
        for version in [90, 100] {
            let dll = format!("msvcp{version}.dll");
            for (tag, args) in [("D", "DDDD"), ("G", "GGGG"), ("_W", "_W000")] {
                let name = format!("?_Hexdig@?$num_get@{tag}V?$istreambuf_iterator@{tag}U?$char_traits@{tag}@std@@@std@@@std@@AEBAH{args}@Z");
                let address = crate::lookup(&dll, &name).unwrap();
                if tag == "D" {
                    let narrow: extern "win64" fn(*const Facet, u32, u32, u32, u32) -> i32 =
                        unsafe { transmute(address) };
                    for digit in i8::MIN..=i8::MAX {
                        let expected = (digit as u8 as char).to_digit(16).map_or(-1, |n| n as i32);
                        assert_eq!(narrow(ptr::null(), digit as u32, 48, 97, 65), expected);
                    }
                    assert_eq!(narrow(ptr::null(), 0, (-4i32) as u32, 0, 0), 4);
                    assert_eq!(narrow(ptr::null(), 128, 126, 97, 65), -1);
                } else {
                    let wide: extern "win64" fn(*const Facet, u32, u32, u32, u32) -> i32 =
                        unsafe { transmute(address) };
                    for (input, expected) in [
                        (0xff10, 0),
                        (0xff19, 9),
                        (0xff46, 15),
                        (0xff21, 10),
                        (0xff27, -1),
                    ] {
                        assert_eq!(wide(ptr::null(), input, 0xff10, 0xff41, 0xff21), expected);
                    }
                    assert_eq!(wide(ptr::null(), 0, 65531, 97, 65), -1);
                }
            }
        }
    }
}
