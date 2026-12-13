// Adapted from Wine 12.0-rc2 dlls/msvcp90/{locale.c,msvcp90.h}.
// Copyright 2010 Piotr Caban for CodeWeavers.
// SPDX-License-Identifier: LGPL-2.1-or-later

//! num_get specialization for each MSVC stream character type. Both
//! iterator values are indirect on Win64. In a member call the hidden
//! iterator result goes in RDX, after the facet in RCX.
//!
//! Floating-point grammar and failure values also follow the current
//! Microsoft STL stl/inc/xlocnum, including hexadecimal input, zero on
//! an unparseable field, and the fail bit for invalid digit grouping.

use super::input_iterator::InputIterator;
use super::locale::{
    self,
    numpunct::{punctuation, Punctuation},
    Kind,
};
use super::numeric::{self, BASE, BOOLALPHA, HEX, OCT};
use super::{
    facet_decref, facet_deleting_dtor, facet_incref, read_field, rtti::Table, BasicIos, Facet,
};
use crate::Ptr;
use std::collections::VecDeque;
use std::ffi::c_void;
use std::mem::offset_of;
use std::ptr;

const EOF: i32 = 1;
const FAIL: i32 = 2;
const BAD: i32 = 4;

const PTR: usize = 3;
const LONG_DOUBLE: usize = 4;
const DOUBLE: usize = 5;
const FLOAT: usize = 6;
const UNSIGNED_64: usize = 7;
const SIGNED_64: usize = 8;
const ULONG: usize = 9;
const LONG: usize = 10;
const UINT: usize = 11;
const USHORT: usize = 12;
const BOOL: usize = 13;

#[derive(Clone, Copy)]
pub(super) enum Output {
    Long(*mut i32),
    Ushort(*mut u16),
    Uint(*mut u32),
    Ulong(*mut u32),
    Float(*mut f32),
    Double(*mut f64),
    LongDouble(*mut f64),
    Pointer(*mut *mut c_void),
    I64(*mut i64),
    U64(*mut u64),
    Bool(*mut u8),
}

impl Output {
    fn target(self) -> (usize, *mut c_void) {
        match self {
            Self::Pointer(p) => (PTR, p.cast()),
            Self::LongDouble(p) => (LONG_DOUBLE, p.cast()),
            Self::Double(p) => (DOUBLE, p.cast()),
            Self::Float(p) => (FLOAT, p.cast()),
            Self::U64(p) => (UNSIGNED_64, p.cast()),
            Self::I64(p) => (SIGNED_64, p.cast()),
            Self::Ulong(p) => (ULONG, p.cast()),
            Self::Long(p) => (LONG, p.cast()),
            Self::Uint(p) => (UINT, p.cast()),
            Self::Ushort(p) => (USHORT, p.cast()),
            Self::Bool(p) => (BOOL, p.cast()),
        }
    }
}

// The decorated _Src symbols expose the arrays themselves. The
// parsing alphabet excludes the NUL terminator in the exported storage.
pub(in crate::misc) static HEX_SOURCE: [u8; 29] = *b"0123456789ABCDEFabcdef-+XxPp\0";
pub(in crate::misc) static INT_SOURCE: [u8; 27] = *b"0123456789ABCDEFabcdef-+Xx\0";
pub(in crate::misc) static DEC_SOURCE: [u8; 15] = *b"0123456789-+Ee\0";
const ALPHABET: &[u8] = HEX_SOURCE.split_at(HEX_SOURCE.len() - 1).0;

struct Cursor {
    old: Option<locale::legacy::Old>,
    current: InputIterator,
    kind: Kind,
    stop: bool,
    punctuation: Punctuation,
    atoms: Vec<u16>,
}

impl Cursor {
    // The caller keeps the stream and its facets alive while the cursor is in use.
    unsafe fn new(
        first: *const InputIterator,
        last: *const InputIterator,
        kind: Kind,
        loc: *const [usize; 2],
    ) -> Option<Self> {
        let current = InputIterator::load(first, kind);
        let mut end = InputIterator::load(last, kind);
        // istreambuf_iterator equality compares end-of-stream status.
        let stop = end.peek(kind).is_some();
        Some(Self {
            old: None,
            current,
            kind,
            stop,
            punctuation: punctuation(loc, kind)?,
            atoms: numeric::widen(loc, kind, ALPHABET)?,
        })
    }

    unsafe fn new_early(
        first: *const InputIterator,
        last: *const InputIterator,
        kind: Kind,
        loc: numeric::EarlyLocale,
    ) -> Option<Self> {
        let mut end = InputIterator::load(last, kind);
        Some(Self {
            old: Some(loc.old),
            current: InputIterator::load(first, kind),
            kind,
            stop: end.peek_old(loc.old, kind).is_some(),
            punctuation: loc.punctuation(kind)?,
            atoms: loc.widen(kind, ALPHABET)?,
        })
    }

    fn peek(&mut self) -> Option<u16> {
        if self.stop {
            None
        } else if let Some(old) = self.old {
            unsafe { self.current.peek_old(old, self.kind) }
        } else {
            unsafe { self.current.peek(self.kind) }
        }
    }

    fn advance(&mut self) {
        unsafe {
            if let Some(old) = self.old {
                self.current.advance_old(old, self.kind)
            } else {
                self.current.advance(self.kind)
            }
        }
    }

    fn atom(&mut self) -> Option<u8> {
        let unit = self.peek()?;
        let index = self.atoms.iter().position(|&c| c == unit)?;
        Some(ALPHABET[index])
    }

    fn take_sign(&mut self) -> Option<u8> {
        match self.atom() {
            Some(ch @ (b'+' | b'-')) => {
                self.advance();
                Some(ch)
            }
            _ => None,
        }
    }

    fn take_prefix(&mut self, allow_hex: bool) -> Prefix {
        if self.atom() != Some(b'0') {
            return Prefix::None;
        }
        self.advance();
        if allow_hex && matches!(self.atom(), Some(b'x' | b'X')) {
            self.advance();
            Prefix::Hex
        } else {
            Prefix::Zero
        }
    }

    fn digit(&mut self, radix: u32) -> Option<u8> {
        self.atom().filter(|&c| (c as char).is_digit(radix))
    }

    fn grouped_digits(
        &mut self,
        radix: u32,
        zero: bool,
        mut append: impl FnMut(u8),
    ) -> (bool, bool) {
        let mut any = zero;
        let mut groups = Groups::default();
        let sep = if self.punctuation.grouping.is_empty() {
            0
        } else {
            self.punctuation.thousands
        };
        if zero {
            groups.digit();
        }
        while let Some(unit) = self.peek() {
            if let Some(ch) = self.digit(radix) {
                any = true;
                append(ch);
                groups.digit();
            } else if unit == sep && sep != 0 {
                if groups.current == 0 {
                    groups.bad = true;
                    break;
                }
                groups.separator(&self.punctuation.grouping);
            } else {
                break;
            }
            self.advance();
        }
        (any, groups.valid(&self.punctuation.grouping))
    }

    // At most 22 significant octal digits fit in 64 bits. Keeping 23
    // suffices to detect overflow in every supported base. More digits are
    // still consumed so the returned iterator points at the first delimiter.
    fn integer(&mut self, flags: i32) -> Integer {
        self.integer_field(flags, 24)
    }

    fn integer_field(&mut self, flags: i32, limit: usize) -> Integer {
        let mut text = Vec::with_capacity(limit + 1);
        if let Some(sign) = self.take_sign() {
            text.push(sign);
        }
        let mut base = match flags & BASE {
            0 => 0,
            OCT => 8,
            HEX => 16,
            _ => 10,
        };
        let prefix = self.take_prefix(matches!(base, 0 | 16));
        match prefix {
            Prefix::Hex => base = 16,
            Prefix::Zero if base == 0 => base = 8,
            _ => {}
        }
        let start = text.len();
        let (valid, grouped) = self.grouped_digits(
            if base == 0 { 10 } else { base as u32 },
            prefix == Prefix::Zero,
            |digit| {
                if (digit != b'0' || text.len() != start) && text.len() < limit {
                    text.push(digit);
                }
            },
        );
        if !valid {
            text.clear();
        } else if text.len() == start {
            text.push(b'0');
        }
        text.push(0);
        Integer {
            base,
            text,
            grouped,
        }
    }

    fn boolean(&mut self) -> Option<bool> {
        let mut maybe = [true, true];
        let mut pos = 0;
        loop {
            let next = self.peek();
            let names = [&self.punctuation.falsename, &self.punctuation.truename];
            let finished = [
                maybe[0] && pos == names[0].len(),
                maybe[1] && pos == names[1].len(),
            ];
            for i in 0..2 {
                maybe[i] &= next.is_some() && next == names[i].get(pos).copied();
            }
            if !maybe[0] && !maybe[1] {
                return match finished {
                    [true, false] => Some(false),
                    [false, true] => Some(true),
                    _ => None,
                };
            }
            self.advance();
            pos += 1;
        }
    }

    fn float(&mut self) -> Float {
        let sign = self.take_sign();
        let prefix = self.take_prefix(true);
        let hex = prefix == Prefix::Hex;
        let mut number = Float::new(sign, hex);
        let radix = if hex { 16 } else { 10 };
        let (mut any, grouped) = self.grouped_digits(radix, prefix == Prefix::Zero, |ch| {
            number.append(ch, false);
        });
        if self.peek() == Some(self.punctuation.decimal) {
            self.advance();
            while let Some(ch) = self.digit(radix) {
                number.append(ch, true);
                any = true;
                self.advance();
            }
        }
        if any
            && self.atom().map(|ch| ch.to_ascii_lowercase()) == Some(if hex { b'p' } else { b'e' })
        {
            self.advance();
            let negative = self.take_sign() == Some(b'-');
            let mut exp = 0i64;
            any = false;
            while let Some(ch) = self.digit(10) {
                exp = exp.saturating_mul(10).saturating_add(i64::from(ch - b'0'));
                any = true;
                self.advance();
            }
            number.exponent = number
                .exponent
                .saturating_add(if negative { -exp } else { exp });
        }
        number.valid = any;
        number.grouped = grouped;
        number
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Prefix {
    None,
    Zero,
    Hex,
}

// Validate groups from right to left, retaining only the irregular tail.
// All older groups use the repeated last rule. Space use is bounded by the
// grouping pattern, even for a very long sequence of separators.
#[derive(Default)]
struct Groups {
    first: Option<u8>,
    tail: VecDeque<u8>,
    current: u8,
    bad: bool,
}

impl Groups {
    fn digit(&mut self) {
        self.current = self.current.saturating_add(1);
    }

    fn separator(&mut self, pattern: &[u8]) {
        let size = std::mem::take(&mut self.current);
        if self.first.is_none() {
            self.first = Some(size);
            return;
        }
        self.tail.push_back(size);
        if self.tail.len() > pattern.len() {
            let oldest = self.tail.pop_front().unwrap();
            self.bad |=
                Some(usize::from(oldest)) != numeric::grouping_width(pattern, pattern.len());
        }
    }

    fn valid(&self, pattern: &[u8]) -> bool {
        if self.bad {
            return false;
        }
        let Some(first) = self.first else { return true };
        let mut index = 0;
        for size in std::iter::once(&self.current).chain(self.tail.iter().rev()) {
            if numeric::grouping_width(pattern, index) != Some(usize::from(*size)) {
                return false;
            }
            index += 1;
        }
        numeric::grouping_width(pattern, index).is_none_or(|n| usize::from(first) <= n)
    }
}

struct Integer {
    base: i32,
    text: Vec<u8>,
    grouped: bool,
}

impl Integer {
    unsafe fn store(&self, slot: usize, target: *mut c_void) -> bool {
        use crate::misc::msvcp_win::{mpw_stollx, mpw_stolx, mpw_stoullx, mpw_stoulx};
        let mut err = 0;
        let first = self.text.as_ptr();
        let mut end = ptr::null_mut();
        let mut ok = self.grouped && self.text[0] != 0;
        match slot {
            PTR | UNSIGNED_64 => {
                let n = mpw_stoullx(first, &mut end, self.base, &mut err);
                if slot == PTR {
                    let value = if err == 0 {
                        n as *mut c_void
                    } else {
                        ptr::null_mut()
                    };
                    target.cast::<*mut c_void>().write_unaligned(value);
                } else {
                    target.cast::<u64>().write_unaligned(n);
                }
            }
            SIGNED_64 => {
                let n = mpw_stollx(first, &mut end, self.base, &mut err);
                target.cast::<i64>().write_unaligned(n);
            }
            BOOL | LONG => {
                let n = mpw_stolx(first, &mut end, self.base, &mut err);
                if slot == BOOL {
                    target.cast::<u8>().write(u8::from(n != 0));
                    ok &= matches!(n, 0 | 1);
                } else {
                    target.cast::<i32>().write_unaligned(n);
                }
            }
            ULONG | UINT => {
                let n = mpw_stoulx(first, &mut end, self.base, &mut err);
                target.cast::<u32>().write_unaligned(n);
            }
            USHORT => {
                let minus = self.text[0] == b'-';
                let digits = first.add(usize::from(minus));
                let n = mpw_stoulx(digits, &mut end, self.base, &mut err);
                let value = if err != 0 || n > u32::from(u16::MAX) {
                    ok = false;
                    u16::MAX
                } else if minus {
                    (n as u16).wrapping_neg()
                } else {
                    n as u16
                };
                target.cast::<u16>().write_unaligned(value);
            }
            _ => return false,
        }
        ok && err == 0 && end.cast_const() == first.add(self.text.len() - 1)
    }
}

// A decimal binary64 rounding boundary has at most 768 significant
// decimal digits. Keep additional guard space plus a sticky digit and fold
// discarded positions into the exponent. Hexadecimal uses units of 4 bits.
struct Float {
    sign: Option<u8>,
    hex: bool,
    digits: Vec<u8>,
    exponent: i64,
    sticky: bool,
    valid: bool,
    grouped: bool,
}

impl Float {
    fn new(sign: Option<u8>, hex: bool) -> Self {
        Self {
            sign,
            hex,
            digits: Vec::new(),
            exponent: 0,
            sticky: false,
            valid: false,
            grouped: false,
        }
    }

    fn append(&mut self, ch: u8, fraction: bool) {
        let unit = if self.hex { 4 } else { 1 };
        if fraction {
            self.exponent = self.exponent.saturating_sub(unit);
        }
        if ch == b'0' && self.digits.is_empty() {
            return;
        }
        if self.digits.len() < 800 {
            self.digits.push(ch);
        } else {
            self.exponent = self.exponent.saturating_add(unit);
            self.sticky |= ch != b'0';
        }
    }

    // Normalize into the ASCII spelling consumed by the CRT, independent
    // of the process-wide decimal separator.
    fn text(&self, max_digits: usize) -> Vec<u8> {
        let mut text = Vec::new();
        if !self.valid {
            return text;
        }
        if let Some(sign) = self.sign {
            text.push(sign);
        }
        if self.hex {
            text.extend_from_slice(b"0x");
        }
        let unit = if self.hex { 4 } else { 1 };
        let count = self.digits.len().min(max_digits);
        let mut exp = self
            .exponent
            .saturating_add(unit * (self.digits.len() - count) as i64);
        text.extend_from_slice(&self.digits[..count]);
        if count == 0 {
            text.push(b'0');
            exp = 0;
        } else if self.sticky && count == self.digits.len() && count < max_digits {
            text.push(b'1');
            exp = exp.saturating_sub(unit);
        }
        if exp != 0 {
            text.push(if self.hex { b'p' } else { b'e' });
            text.extend_from_slice(exp.clamp(-100_000, 100_000).to_string().as_bytes());
        }
        text
    }

    unsafe fn store(&self, slot: usize, target: *mut c_void) -> bool {
        use crate::ucrt::{convert, errno};
        let text = self.text(801);
        let (value, end, range) =
            convert::scan_float(&|i| text.get(i).copied().map(u32::from).unwrap_or_default());
        let mut ok = self.valid && self.grouped && end == text.len() && !range;
        if slot == FLOAT {
            let narrowed = value as f32;
            if value.is_finite() && value != 0.0 && (narrowed.is_infinite() || narrowed == 0.0) {
                ok = false;
                errno::set(errno::ERANGE);
            }
            target.cast::<f32>().write_unaligned(narrowed);
        } else {
            target.cast::<f64>().write_unaligned(value);
        }
        if range {
            errno::set(errno::ERANGE);
        }
        ok
    }
}

unsafe fn consume(cursor: &mut Cursor, flags: i32, slot: usize, target: *mut c_void) -> i32 {
    let ok = match slot {
        LONG_DOUBLE | DOUBLE | FLOAT => cursor.float().store(slot, target),
        BOOL if flags & BOOLALPHA != 0 => {
            let result = cursor.boolean();
            target.cast::<u8>().write(u8::from(result.unwrap_or(false)));
            result.is_some()
        }
        PTR => cursor.integer(HEX).store(slot, target),
        _ => cursor.integer(flags).store(slot, target),
    };
    let mut state = if ok { 0 } else { FAIL };
    if cursor.peek().is_none() {
        state |= EOF;
    }
    state
}

unsafe fn add_state(state: *mut i32, bits: i32) {
    if !state.is_null() && bits != 0 {
        state.write_unaligned(state.read_unaligned() | bits);
    }
}

unsafe fn parse(
    kind: Kind,
    legacy: bool,
    slot: usize,
    result: *mut InputIterator,
    first: *const InputIterator,
    last: *const InputIterator,
    ios: *mut BasicIos,
    state: *mut i32,
    target: *mut c_void,
) -> *mut InputIterator {
    if result.is_null() || ios.is_null() || first.is_null() || state.is_null() || target.is_null() {
        add_state(state, FAIL);
        return ptr::null_mut();
    }
    let held = numeric::HeldLocale::from_ios(ios, legacy);
    let Some(mut cursor) = Cursor::new(first, last, kind, &held.words) else {
        add_state(state, BAD);
        result.write_unaligned(InputIterator::load(first, kind));
        return result;
    };
    let bits = consume(&mut cursor, numeric::flags(ios), slot, target);
    add_state(state, bits);
    result.write_unaligned(cursor.current);
    result
}

unsafe fn dispatch(
    slot: usize,
    this: *const Facet,
    result: *mut InputIterator,
    first: *const InputIterator,
    last: *const InputIterator,
    ios: *mut BasicIos,
    state: *mut i32,
    target: *mut c_void,
) -> *mut InputIterator {
    let address = numeric::slot(this, slot);
    if address == 0 || result.is_null() || first.is_null() || last.is_null() {
        add_state(state, BAD);
        return ptr::null_mut();
    }
    // The two arguments are passed by value. An override can mutate its
    // temporaries, but must not change the copies in the public get frame.
    // Copy their bytes without reading any uninitialized padding as an int.
    let mut a = std::mem::MaybeUninit::<InputIterator>::uninit();
    let mut b = std::mem::MaybeUninit::<InputIterator>::uninit();
    let n = std::mem::size_of::<InputIterator>();
    ptr::copy_nonoverlapping(first.cast::<u8>(), a.as_mut_ptr().cast::<u8>(), n);
    ptr::copy_nonoverlapping(last.cast::<u8>(), b.as_mut_ptr().cast::<u8>(), n);
    crate::call_guest8(
        address,
        this as u64,
        result as u64,
        a.as_mut_ptr() as u64,
        b.as_mut_ptr() as u64,
        ios as u64,
        state as u64,
        target as u64,
        0,
    ) as *mut InputIterator
}

// These non-virtual methods differ only in the target slot. The value
// parameter is always a reference. The virtual implementation supplies
// the exact write width, even for the two 32-bit unsigned overloads.
pub(in crate::misc) unsafe extern "win64" fn get<const SLOT: usize>(
    this: *const Facet,
    result: *mut InputIterator,
    first: *const InputIterator,
    last: *const InputIterator,
    ios: *mut BasicIos,
    state: *mut i32,
    target: *mut c_void,
) -> *mut InputIterator {
    dispatch(SLOT, this, result, first, last, ios, state, target)
}

unsafe fn integer_field(
    kind: Kind,
    legacy: bool,
    dest: *mut u8,
    first: *mut InputIterator,
    last: *const InputIterator,
    flags: i32,
    loc: *const [usize; 2],
) -> i32 {
    if dest.is_null() || first.is_null() {
        return 0;
    }
    let loc = numeric::borrowed_locale(loc, legacy);
    let Some(mut cursor) = Cursor::new(first, last, kind, &loc) else {
        dest.write(0);
        return 0;
    };
    let value = cursor.integer(flags);
    if value.grouped {
        ptr::copy_nonoverlapping(value.text.as_ptr(), dest, value.text.len());
    } else {
        dest.write(0);
    }
    first.write_unaligned(cursor.current);
    value.base
}

unsafe fn float_field(
    kind: Kind,
    legacy: bool,
    dest: *mut u8,
    first: *mut InputIterator,
    last: *const InputIterator,
    ios: *const BasicIos,
    hex_exp: *mut i32,
) -> i32 {
    if dest.is_null() || first.is_null() || ios.is_null() {
        return 0;
    }
    let held = numeric::HeldLocale::from_ios(ios, legacy);
    let Some(mut cursor) = Cursor::new(first, last, kind, &held.words) else {
        dest.write(0);
        return 0;
    };
    let value = cursor.float();
    first.write_unaligned(cursor.current);
    store_float_field(value, dest, hex_exp)
}

unsafe fn store_float_field(value: Float, dest: *mut u8, hex_exp: *mut i32) -> i32 {
    if value.hex && !hex_exp.is_null() {
        hex_exp.write_unaligned(0);
    }
    if !value.grouped {
        dest.write(0);
        return 0;
    }
    // The older Dinkumware destination holds 32 bytes, including the NUL.
    // Encode the entire scale in the spelling, as in the MSVC xlocnum
    // transition helper. A sign, "0x", and an exponent need at most 11.
    let text = value.text(20);
    ptr::copy_nonoverlapping(text.as_ptr(), dest, text.len());
    dest.add(text.len()).write(0);
    0
}

macro_rules! specialization {
    ($name:ident, $kind:ident, $old:literal, $desc:literal) => {
        pub(in crate::misc) mod $name {
            use super::*;

            pub(in crate::misc) static TABLE: Table<14, 2> = Table::new(
                &raw const TABLE,
                [$desc, b".?AVfacet@locale@std@@"],
                [
                    Ptr(facet_deleting_dtor as *const ()),
                    Ptr(facet_incref as *const ()),
                    Ptr(facet_decref as *const ()),
                    Ptr(do_get::<PTR> as *const ()),
                    Ptr(do_get::<LONG_DOUBLE> as *const ()),
                    Ptr(do_get::<DOUBLE> as *const ()),
                    Ptr(do_get::<FLOAT> as *const ()),
                    Ptr(do_get::<UNSIGNED_64> as *const ()),
                    Ptr(do_get::<SIGNED_64> as *const ()),
                    Ptr(do_get::<ULONG> as *const ()),
                    Ptr(do_get::<LONG> as *const ()),
                    Ptr(do_get::<UINT> as *const ()),
                    Ptr(do_get::<USHORT> as *const ()),
                    Ptr(do_get::<BOOL> as *const ()),
                ],
            );

            numeric::facet_constructors!();

            pub(in crate::misc) unsafe extern "win64" fn do_get<const SLOT: usize>(
                _this: *const Facet,
                result: *mut InputIterator,
                first: *const InputIterator,
                last: *const InputIterator,
                ios: *mut BasicIos,
                state: *mut i32,
                target: *mut c_void,
            ) -> *mut InputIterator {
                parse(
                    Kind::$kind,
                    $old,
                    SLOT,
                    result,
                    first,
                    last,
                    ios,
                    state,
                    target,
                )
            }

            pub(in crate::misc) unsafe extern "win64" fn getifld(
                _this: *const Facet,
                dest: *mut u8,
                first: *mut InputIterator,
                last: *const InputIterator,
                flags: i32,
                loc: *const [usize; 2],
            ) -> i32 {
                integer_field(Kind::$kind, $old, dest, first, last, flags, loc)
            }

            pub(in crate::misc) unsafe extern "win64" fn getffldx(
                _this: *const Facet,
                dest: *mut u8,
                first: *mut InputIterator,
                last: *const InputIterator,
                ios: *const BasicIos,
                hex_exp: *mut i32,
            ) -> i32 {
                float_field(Kind::$kind, $old, dest, first, last, ios, hex_exp)
            }
        }
    };
}

specialization!(
    narrow,
    Char,
    false,
    b".?AV?$num_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@"
);
specialization!(
    wide,
    Wide,
    false,
    b".?AV?$num_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@"
);
specialization!(
    short,
    Short,
    false,
    b".?AV?$num_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@"
);
specialization!(
    old_narrow,
    Char,
    true,
    b".?AV?$num_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@"
);
specialization!(
    old_wide,
    Wide,
    true,
    b".?AV?$num_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@"
);
specialization!(
    old_short,
    Short,
    true,
    b".?AV?$num_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@"
);

pub(in crate::misc) use narrow::getcat as char_getcat;
pub(in crate::misc) use short::getcat as short_getcat;
pub(in crate::misc) use wide::getcat as wide_getcat;

pub(in crate::misc) mod early;
numeric::numeric_factory!(ID_NUM_GET_D, ID_NUM_GET_W, ID_NUM_GET_G);

pub(super) fn register_static_vtables() {
    early::register_static_vtables();
    for vtable in [
        &narrow::TABLE,
        &wide::TABLE,
        &short::TABLE,
        &old_narrow::TABLE,
        &old_wide::TABLE,
        &old_short::TABLE,
    ] {
        super::rtti::register_slots(&vtable.slots);
    }
}

// Basic_istream has already constructed its sentry. Prefer any num_get
// supplied by the stream's locale, including guest virtual overrides.
pub(super) unsafe fn extract(ios: *mut BasicIos, kind: Kind, output: Output) -> i32 {
    extract_version(ios, kind, output, false)
}

pub(super) unsafe fn extract_version(
    ios: *mut BasicIos,
    kind: Kind,
    output: Output,
    legacy: bool,
) -> i32 {
    if ios.is_null() {
        return BAD;
    }
    let first = InputIterator {
        buffer: read_field(ios, offset_of!(BasicIos, mystrbuf)),
        ..InputIterator::default()
    };
    let mut result = InputIterator::default();
    let last = InputIterator::default();
    let loc = numeric::ios_locale(ios, legacy);
    let id = match kind {
        Kind::Char => &locale::ID_NUM_GET_D,
        Kind::Wide => &locale::ID_NUM_GET_W,
        Kind::Short => &locale::ID_NUM_GET_G,
    };
    let facet = locale::locale_getfacet(&loc, locale::id_value(id.0.get().cast()));
    let mut state = 0;
    let (slot, target) = output.target();
    if facet.is_null() {
        parse(
            kind,
            legacy,
            slot,
            &mut result,
            &first,
            &last,
            ios,
            &mut state,
            target,
        );
    } else {
        let returned = dispatch(
            slot,
            facet,
            &mut result,
            &first,
            &last,
            ios,
            &mut state,
            target,
        );
        if returned.is_null() {
            state |= BAD;
        }
    }
    state
}

unsafe fn parse_early(
    kind: Kind,
    version: u32,
    slot: usize,
    result: *mut InputIterator,
    first: *const InputIterator,
    last: *const InputIterator,
    ios: *mut BasicIos,
    state: *mut i32,
    target: *mut c_void,
) -> *mut InputIterator {
    if result.is_null() || ios.is_null() || first.is_null() || state.is_null() || target.is_null() {
        add_state(state, FAIL);
        return ptr::null_mut();
    }
    let held = numeric::HeldEarlyLocale::from_ios(version, ios);
    let Some(mut cursor) = Cursor::new_early(first, last, kind, held.view()) else {
        add_state(state, BAD);
        result.write_unaligned(InputIterator::load(first, kind));
        return result;
    };
    let bits = consume(
        &mut cursor,
        super::ios::legacy::flags(version, ios),
        slot,
        target,
    );
    add_state(state, bits);
    result.write_unaligned(cursor.current);
    result
}

// Before VC11 the two reference-count methods were nonvirtual. The
// overload ordering and the indirect by-value iterator ABI were unchanged.
pub(super) unsafe fn extract_legacy(
    version: u32,
    ios: *mut BasicIos,
    kind: Kind,
    output: Output,
) -> i32 {
    if ios.is_null() {
        return BAD;
    }
    let first = InputIterator {
        buffer: super::ios::legacy::buffer(version, ios),
        ..InputIterator::default()
    };
    let mut result = InputIterator::default();
    let last = InputIterator::default();
    let loc = numeric::EarlyLocale::from_ios(version, ios);
    let id = match kind {
        Kind::Char => &locale::ID_NUM_GET_D,
        Kind::Wide if version != 60 => &locale::ID_NUM_GET_W,
        _ => &locale::ID_NUM_GET_G,
    };
    let facet = loc
        .old
        .locale_getfacet(loc.raw, locale::id_value(id.0.get().cast()));
    let mut state = 0;
    let (slot, target) = output.target();
    let ret = if facet.is_null() {
        parse_early(
            kind,
            version,
            slot,
            &mut result,
            &first,
            &last,
            ios,
            &mut state,
            target,
        )
    } else {
        dispatch(
            slot - 2,
            facet,
            &mut result,
            &first,
            &last,
            ios,
            &mut state,
            target,
        )
    };
    if ret.is_null() {
        state | BAD
    } else {
        state
    }
}

#[cfg(test)]
mod tests {
    use super::super::{numeric::DEC, write_field, BasicStreambuf};
    use super::*;

    fn input<T>(text: &str, kind: Kind, use_it: impl FnOnce(InputIterator) -> T) -> (T, i32) {
        let mut bytes = vec![0x5a];
        if kind == Kind::Char {
            bytes.extend_from_slice(text.as_bytes());
        } else {
            for unit in text.encode_utf16() {
                bytes.extend_from_slice(&unit.to_le_bytes());
            }
        }
        let mut buf = [0u64; 14];
        let mut count = ((bytes.len() - 1) / if kind == Kind::Char { 1 } else { 2 }) as i32;
        unsafe {
            let stream = buf
                .as_mut_ptr()
                .cast::<u8>()
                .add(1)
                .cast::<BasicStreambuf>();
            let mut next = bytes.as_mut_ptr().add(1);
            write_field(stream, offset_of!(BasicStreambuf, ignext), &raw mut next);
            write_field(stream, offset_of!(BasicStreambuf, igcount), &raw mut count);
            let result = use_it(InputIterator {
                buffer: stream.cast(),
                ..InputIterator::default()
            });
            (result, count)
        }
    }

    fn number(
        text: &str,
        kind: Kind,
        slot: usize,
        flags: i32,
        punctuation: Punctuation,
    ) -> (i32, u64, i32) {
        let ((state, bits), remaining) = input(text, kind, |current| unsafe {
            let mut cursor = Cursor {
                old: None,
                current,
                kind,
                stop: false,
                punctuation,
                atoms: ALPHABET.iter().copied().map(u16::from).collect(),
            };
            let mut bytes = [0u8; 10];
            let out = bytes.as_mut_ptr().add(1);
            let state = consume(&mut cursor, flags, slot, out.cast());
            assert_eq!((bytes[0], bytes[9]), (0, 0));
            (state, out.cast::<u64>().read_unaligned())
        });
        (state, bits, remaining)
    }

    #[test]
    fn integer_radices_grouping_limits_and_delimiters() {
        let old = crate::ucrt::errno::get();
        for kind in [Kind::Char, Kind::Wide, Kind::Short] {
            let check = |text, slot, flags| number(text, kind, slot, flags, Punctuation::default());
            assert_eq!(
                check("0x123456789abcdef0!", PTR, 0),
                (0, 0x1234_5678_9abc_def0, 1)
            );
            assert_eq!(
                check("-9223372036854775808", SIGNED_64, DEC),
                (EOF, i64::MIN as u64, 0)
            );
            assert_eq!(
                check("18446744073709551616", UNSIGNED_64, DEC),
                (FAIL | EOF, u64::MAX, 0)
            );
            assert_eq!(check("0779", LONG, 0), (0, 63, 1));
            assert_eq!(check("0x!", LONG, HEX), (FAIL, 0, 1));
            assert_eq!(check("-2", USHORT, DEC), (EOF, 65534, 0));
            assert_eq!(check("2", BOOL, DEC), (FAIL | EOF, 1, 0));
            assert_eq!(check("true?", BOOL, BOOLALPHA), (0, 1, 1));
            assert_eq!(check("faX", BOOL, BOOLALPHA), (FAIL, 0, 1));
            let grouped = || Punctuation {
                grouping: vec![3, 2],
                ..Default::default()
            };
            assert_eq!(
                number("1,23,45,678", kind, ULONG, DEC, grouped()),
                (EOF, 12_345_678, 0)
            );
            assert_eq!(
                number("123,45,678", kind, ULONG, DEC, grouped()),
                (EOF | FAIL, 12_345_678, 0)
            );
            assert_eq!(
                number("3,", kind, ULONG, DEC, grouped()),
                (EOF | FAIL, 3, 0)
            );
        }
        crate::ucrt::errno::set(old);
    }

    #[test]
    fn decimal_and_hexadecimal_input_preserves_the_first_unused_unit() {
        for kind in [Kind::Char, Kind::Wide, Kind::Short] {
            let punctuation = Punctuation {
                decimal: b',' as u16,
                thousands: b'.' as u16,
                grouping: vec![3],
                ..Default::default()
            };
            let (state, bits, n) = number("-1.234,5e-1x", kind, DOUBLE, DEC, punctuation);
            assert_eq!((state, f64::from_bits(bits), n), (0, -123.45, 1));
            let (state, bits, n) = number("+0x1.8p+2", kind, FLOAT, DEC, Punctuation::default());
            assert_eq!((state, f32::from_bits(bits as u32), n), (EOF, 6.0, 0));
            let (state, bits, n) = number("9E+!", kind, LONG_DOUBLE, DEC, Punctuation::default());
            assert_eq!((state, f64::from_bits(bits), n), (FAIL, 0.0, 1));
            let text = format!("0.{}5e1000!", "0".repeat(1000));
            let (state, bits, n) = number(&text, kind, DOUBLE, DEC, Punctuation::default());
            assert_eq!((state, f64::from_bits(bits), n), (0, 0.5, 1));
        }
    }

    #[test]
    fn by_value_iterators_and_virtual_slots_respect_indirection() {
        const LONG_GET:&str="?get@?$num_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@QEBA?AV?$istreambuf_iterator@DU?$char_traits@D@std@@@2@V32@0AEAVios_base@2@AEAHAEAJ@Z";
        const CTOR: &str =
            "??0?$num_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@QEAA@_K@Z";
        type Get = unsafe extern "win64" fn(
            *const Facet,
            *mut InputIterator,
            *const InputIterator,
            *const InputIterator,
            *mut BasicIos,
            *mut i32,
            *mut c_void,
        ) -> *mut InputIterator;
        for (table, legacy) in [
            (super::super::EXTRA_EXPORTS, false),
            (crate::misc::msvcp_win::EXTRA_EXPORTS, false),
            (crate::misc::msvcp110::EXTRA_EXPORTS, true),
            (crate::misc::msvcp120::EXTRA_EXPORTS, true),
        ] {
            let resolve = |name| table.iter().find(|row| row.name == name).unwrap().ptr.0;
            unsafe {
                let get: Get = std::mem::transmute(resolve(LONG_GET));
                let ctor: unsafe extern "win64" fn(*mut Facet, usize) -> *mut Facet =
                    std::mem::transmute(resolve(CTOR));
                let mut storage = [0xacu8; 18];
                let facet = storage.as_mut_ptr().add(1).cast::<Facet>();
                assert_eq!(ctor(facet, 3), facet);
                let table = if legacy {
                    &old_narrow::TABLE
                } else {
                    &narrow::TABLE
                };
                assert_eq!(numeric::slot(facet, LONG), table.slots[LONG].0 as usize);
                let mut iso = [0u64; 13];
                let ios = iso.as_mut_ptr().cast::<u8>().add(1).cast::<BasicIos>();
                write_field(ios, offset_of!(BasicIos, fmtfl), HEX);
                let loc = [0usize; 2];
                write_field(ios, offset_of!(BasicIos, ploc), &raw const loc);
                let mut output = [0xa5u8; 27];
                let state = output.as_mut_ptr().add(1).cast::<i32>();
                let value = output.as_mut_ptr().add(5).cast::<i32>();
                let result = output.as_mut_ptr().add(9).cast::<InputIterator>();
                state.write_unaligned(0);
                let (_, remaining) = input("FF!", Kind::Char, |first| {
                    let last = InputIterator::default();
                    assert_eq!(
                        get(facet, result, &first, &last, ios, state, value.cast()),
                        result
                    );
                    assert_eq!(first.got, 0);
                    assert_eq!(result.read_unaligned().val, b'!');
                });
                assert_eq!(
                    (value.read_unaligned(), state.read_unaligned(), remaining),
                    (255, 0, 1)
                );
                assert_eq!((output[0], output[25]), (0xa5, 0xa5));
                super::super::facet_dtor(facet);
                assert_eq!((storage[0], storage[17]), (0xac, 0xac));
            }
        }
    }
}
