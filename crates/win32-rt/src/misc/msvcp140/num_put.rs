// Adapted from Wine 12.0-rc2 dlls/msvcp90/{locale.c,msvcp90.h}.
// Copyright 2010 Piotr Caban for CodeWeavers.
// SPDX-License-Identifier: LGPL-2.1-or-later

//! MSVC num_put and the numeric insertion path of basic_ostream.
//!
//! Wine leaves _Fput incomplete. The Microsoft STL in stl/inc/xlocnum
//! documents the current one-count transition entry, the localization
//! of generated digits and prefix handling for internal alignment.

use super::locale::{
    self,
    numpunct::{punctuation, Punctuation},
    Kind, OutputIterator,
};
use super::numeric::{self, BASE, BOOLALPHA, HEX, OCT};
use super::{
    facet_decref, facet_deleting_dtor, facet_incref, read_field, rtti::Table, write_field,
    BasicIos, Facet,
};
use crate::ucrt::{locale as crt_locale, printf};
use crate::Ptr;
use std::ffi::c_void;
use std::mem::offset_of;
use std::ptr;

const UPPER: i32 = 0x0004;
const SHOW_BASE: i32 = 0x0008;
const SHOW_POINT: i32 = 0x0010;
const SHOW_POS: i32 = 0x0020;
const LEFT: i32 = 0x0040;
const INTERNAL: i32 = 0x0100;
const ADJUST: i32 = LEFT | 0x0080 | INTERNAL;
const SCIENTIFIC: i32 = 0x1000;
const FIXED: i32 = 0x2000;
const FLOAT_FIELD: i32 = SCIENTIFIC | FIXED;

const PTR: usize = 3;
const LONG_DOUBLE: usize = 4;
const DOUBLE: usize = 5;
const UNSIGNED_64: usize = 6;
const SIGNED_64: usize = 7;
const ULONG: usize = 8;
const LONG: usize = 9;
const BOOL: usize = 10;

#[derive(Clone, Copy)]
pub(super) enum Number {
    Long(i32),
    Ulong(u32),
    I64(i64),
    U64(u64),
    Double(f64),
    LongDouble(f64),
    Bool(bool),
    Pointer(*const c_void),
}

impl Number {
    fn bits(self) -> (usize, u64) {
        match self {
            Self::Long(x) => (LONG, x as u32 as u64),
            Self::Ulong(x) => (ULONG, x.into()),
            Self::I64(x) => (SIGNED_64, x as u64),
            Self::U64(x) => (UNSIGNED_64, x),
            Self::Double(x) => (DOUBLE, x.to_bits()),
            Self::LongDouble(x) => (LONG_DOUBLE, x.to_bits()),
            Self::Bool(x) => (BOOL, x.into()),
            Self::Pointer(x) => (PTR, x as u64),
        }
    }

    // In the member ABI the sixth argument always occupies the full
    // stack slot at [rsp+48]. Neither double nor long double uses an
    // XMM register there. The native bridge transfers the slot in x5.
    fn from_bits(slot: usize, word: u64) -> Self {
        match slot {
            LONG => Self::Long(word as i32),
            ULONG => Self::Ulong(word as u32),
            SIGNED_64 => Self::I64(word as i64),
            UNSIGNED_64 => Self::U64(word),
            DOUBLE => Self::Double(f64::from_bits(word)),
            LONG_DOUBLE => Self::LongDouble(f64::from_bits(word)),
            BOOL => Self::Bool(word as u8 != 0),
            PTR => Self::Pointer(word as *const c_void),
            _ => unreachable!(),
        }
    }
}

// Private MSVC format string helpers. The destination has eight bytes.
// Never pass a guest-supplied format or qualifier to the host formatter.
fn format_start(flags: i32, alternate: i32) -> Vec<u8> {
    let mut result = Vec::with_capacity(8);
    result.push(b'%');
    if flags & SHOW_POS != 0 {
        result.push(b'+');
    }
    if flags & alternate != 0 {
        result.push(b'#');
    }
    result
}

fn float_format(flags: i32, spec: u8, legacy: bool) -> Vec<u8> {
    let mut fmt = format_start(flags, SHOW_POINT);
    fmt.extend_from_slice(b".*");
    if spec != 0 {
        fmt.push(spec);
    }
    let conversion = match flags & FLOAT_FIELD {
        SCIENTIFIC => b'e',
        FIXED => b'f',
        FLOAT_FIELD => b'a',
        _ => b'g',
    };
    fmt.push(if flags & UPPER != 0 && !(legacy && conversion == b'f') {
        conversion.to_ascii_uppercase()
    } else {
        conversion
    });
    fmt.push(0);
    fmt
}

pub(in crate::misc) unsafe extern "win64" fn ffmt<const LEGACY: bool>(
    _this: *const Facet,
    dest: *mut u8,
    spec: u8,
    flags: i32,
) -> *mut u8 {
    if !dest.is_null() {
        let fmt = float_format(flags, spec, LEGACY);
        ptr::copy_nonoverlapping(fmt.as_ptr(), dest, fmt.len());
    }
    dest
}

pub(in crate::misc) unsafe extern "win64" fn ifmt(
    _this: *const Facet,
    dest: *mut u8,
    spec: *const u8,
    flags: i32,
) -> *mut u8 {
    if dest.is_null() || spec.is_null() || spec.read() == 0 {
        return ptr::null_mut();
    }
    let mut fmt = format_start(flags, SHOW_BASE);
    let mut tail = spec.add(1);
    if spec.read() == b'L' {
        fmt.extend_from_slice(b"I64");
    } else {
        fmt.push(spec.read());
        if tail.read() == b'l' {
            fmt.push(b'l');
            tail = tail.add(1);
        }
    }
    fmt.push(match flags & BASE {
        OCT => b'o',
        HEX if flags & UPPER != 0 => b'X',
        HEX => b'x',
        _ => tail.read(),
    });
    fmt.push(0);
    ptr::copy_nonoverlapping(fmt.as_ptr(), dest, fmt.len());
    dest
}

// Decimal digits of a binary64 fraction terminate after 1074 places.
// Emit any additional zeroes directly to the iterator. A guest stream
// precision must never become the size of a host allocation.
struct Spelling {
    bytes: Vec<u8>,
    extra_zeroes: usize,
    float: bool,
    finite: bool,
}

impl Spelling {
    fn integer(value: Number, flags: i32) -> Self {
        let (unsigned, signed) = match value {
            Number::Long(x) => (u64::from(x as u32), Some(i64::from(x))),
            Number::I64(x) => (x as u64, Some(x)),
            Number::Ulong(x) => (x.into(), None),
            Number::U64(x) => (x, None),
            Number::Bool(x) => (x.into(), Some(x.into())),
            Number::Pointer(p) => (p as u64, None),
            _ => unreachable!(),
        };
        let mut result = String::new();
        if matches!(value, Number::Pointer(_)) {
            result = format!("{unsigned:016X}");
        } else {
            let alternate = unsigned != 0 && flags & SHOW_BASE != 0;
            match flags & BASE {
                OCT => {
                    if alternate {
                        result.push('0');
                    }
                    result.push_str(&format!("{unsigned:o}"));
                }
                HEX => {
                    let upper = flags & UPPER != 0;
                    if alternate {
                        result.push_str(if upper { "0X" } else { "0x" });
                    }
                    if upper {
                        result.push_str(&format!("{unsigned:X}"));
                    } else {
                        result.push_str(&format!("{unsigned:x}"));
                    }
                }
                _ => match signed {
                    Some(n) if flags & SHOW_POS != 0 => result = format!("{n:+}"),
                    Some(n) => result = n.to_string(),
                    None => result = unsigned.to_string(),
                },
            }
        }
        Self {
            bytes: result.into_bytes(),
            extra_zeroes: 0,
            float: false,
            finite: true,
        }
    }

    unsafe fn float(value: f64, flags: i32, precision: i64, legacy: bool) -> Option<Self> {
        let requested = if flags & FLOAT_FIELD == FLOAT_FIELD {
            // The hexfloat manipulator requests full round-trip precision.
            -1
        } else if precision < 0 {
            6
        } else {
            precision
        };
        let effective = requested.min(1100);
        let mut options = printf::STANDARD_SNPRINTF_BEHAVIOR;
        if legacy {
            options |= printf::LEGACY_MSVCRT_COMPATIBILITY | printf::LEGACY_THREE_DIGIT_EXPONENTS;
        } else {
            options |= printf::STANDARD_ROUNDING;
        }
        let fmt = float_format(
            if value.is_finite() {
                flags
            } else {
                flags & !SHOW_POINT
            },
            0,
            legacy,
        );
        let args = [effective as u64, value.to_bits()];
        let mut bytes = vec![0; 1100 + 320];
        // Use the C radix point while producing digits. The stream's
        // numpunct is independent of both the host and guest C locales.
        let c_locale = crt_locale::_create_locale(4, b"C\0".as_ptr());
        if c_locale.is_null() {
            return None;
        }
        let n = printf::__stdio_common_vsprintf(
            options,
            bytes.as_mut_ptr(),
            bytes.len(),
            fmt.as_ptr(),
            c_locale,
            args.as_ptr().cast(),
        );
        crt_locale::_free_locale(c_locale);
        let n = usize::try_from(n).ok()?;
        if n >= bytes.len() {
            return None;
        }
        bytes.truncate(n);
        Some(Self {
            bytes,
            extra_zeroes: if value.is_finite() && flags & (FLOAT_FIELD | SHOW_POINT) != 0 {
                (requested - effective) as usize
            } else {
                0
            },
            float: true,
            finite: value.is_finite(),
        })
    }
}

struct Field {
    units: Vec<u16>,
    prefix: usize,
    zero_at: usize,
    zero_count: usize,
    zero: u16,
}

impl Field {
    fn plain(units: Vec<u16>) -> Self {
        Self {
            prefix: 0,
            zero_at: units.len(),
            zero_count: 0,
            zero: 0,
            units,
        }
    }

    fn localize(
        spelling: &Spelling,
        mut units: Vec<u16>,
        zero: u16,
        punctuation: &Punctuation,
    ) -> Self {
        let bytes = &spelling.bytes;
        let mut prefix = usize::from(matches!(bytes.first(), Some(b'+' | b'-')));
        let hex =
            bytes.get(prefix) == Some(&b'0') && matches!(bytes.get(prefix + 1), Some(b'x' | b'X'));
        if hex {
            prefix += 2;
        }
        let mut whole = bytes.len();
        let mut zero_at = whole;
        if spelling.float {
            let exp = if hex { b'p' } else { b'e' };
            if let Some(i) = bytes.iter().position(|b| b.to_ascii_lowercase() == exp) {
                zero_at = i;
                whole = i;
            }
            if let Some(i) = bytes.iter().position(|&b| b == b'.') {
                units[i] = punctuation.decimal;
                whole = i;
            }
        }
        if spelling.finite && whole > prefix {
            let mut group = 0;
            // Integral fields and the integer parts of binary64 values
            // are small, even when precision requires trailing zeroes.
            while let Some(n) = numeric::grouping_width(&punctuation.grouping, group) {
                if n >= whole - prefix {
                    break;
                }
                whole -= n;
                units.insert(whole, punctuation.thousands);
                zero_at += 1;
                group += 1;
            }
        }
        Self {
            units,
            prefix,
            zero_at,
            zero_count: spelling.extra_zeroes,
            zero,
        }
    }

    unsafe fn write(
        &self,
        dest: &mut OutputIterator,
        kind: Kind,
        fill: u16,
        width: i64,
        flags: i32,
    ) {
        for unit in self.render(fill, width, flags) {
            if dest.failed != 0 {
                break;
            }
            dest.put(kind, unit);
        }
    }

    fn render(&self, fill: u16, width: i64, flags: i32) -> impl Iterator<Item = u16> + '_ {
        use std::iter::repeat_n;
        let pad = (width.max(0) as usize)
            .saturating_sub(self.units.len())
            .saturating_sub(self.zero_count);
        let adjust = flags & ADJUST;
        let start = if adjust == INTERNAL { self.prefix } else { 0 };
        self.units[..start]
            .iter()
            .copied()
            .chain(repeat_n(fill, if adjust != LEFT { pad } else { 0 }))
            .chain(self.units[start..self.zero_at].iter().copied())
            .chain(repeat_n(self.zero, self.zero_count))
            .chain(self.units[self.zero_at..].iter().copied())
            .chain(repeat_n(fill, if adjust == LEFT { pad } else { 0 }))
    }
}

unsafe fn repeat(out: &mut OutputIterator, kind: Kind, unit: u16, count: usize) {
    for _ in 0..count {
        if out.failed != 0 {
            break;
        }
        out.put(kind, unit);
    }
}

unsafe fn format_field(
    loc: *const [usize; 2],
    kind: Kind,
    value: Number,
    flags: i32,
    precision: i64,
    legacy: bool,
) -> Option<Field> {
    if let Number::Bool(b) = value {
        if flags & BOOLALPHA != 0 {
            let p = punctuation(loc, kind)?;
            return Some(Field::plain(if b { p.truename } else { p.falsename }));
        }
    }
    let spelling = match value {
        Number::Double(x) | Number::LongDouble(x) => Spelling::float(x, flags, precision, legacy)?,
        _ => Spelling::integer(value, flags),
    };
    localized(loc, kind, &spelling)
}

unsafe fn localized(loc: *const [usize; 2], kind: Kind, spelling: &Spelling) -> Option<Field> {
    let units = numeric::widen(loc, kind, &spelling.bytes)?;
    let zero = if spelling.extra_zeroes != 0 {
        numeric::widen(loc, kind, b"0")?[0]
    } else {
        0
    };
    Some(Field::localize(
        spelling,
        units,
        zero,
        &punctuation(loc, kind)?,
    ))
}

// All output helpers receive a by-value iterator and a distinct sret
// parameter. The result retains the buffer pointer on output failure.
unsafe fn iterator_result(
    result: *mut OutputIterator,
    first: *const OutputIterator,
    f: impl FnOnce(&mut OutputIterator),
) -> *mut OutputIterator {
    if result.is_null() || first.is_null() {
        return ptr::null_mut();
    }
    let mut out = first.read_unaligned();
    if out.buffer.is_null() {
        out.failed = 1;
    }
    f(&mut out);
    result.write_unaligned(out);
    result
}

unsafe fn publish(
    first: *const OutputIterator,
    result: *mut OutputIterator,
    kind: Kind,
    ios: *mut BasicIos,
    fill: u16,
    field: Option<Field>,
) -> *mut OutputIterator {
    let width: i64 = read_field(ios, offset_of!(BasicIos, wide));
    let flags = numeric::flags(ios);
    let ret = iterator_result(result, first, |out| match field {
        Some(value) => value.write(out, kind, fill, width, flags),
        None => out.failed = 1,
    });
    write_field(ios, offset_of!(BasicIos, wide), 0i64);
    ret
}

unsafe fn dispatch(
    slot: usize,
    this: *const Facet,
    result: *mut OutputIterator,
    first: *const OutputIterator,
    ios: *mut BasicIos,
    fill: u16,
    word: u64,
) -> *mut OutputIterator {
    let address = numeric::slot(this, slot);
    if address == 0 || result.is_null() || first.is_null() || ios.is_null() {
        return ptr::null_mut();
    }
    let mut copy = first.read_unaligned();
    crate::call_guest8(
        address,
        this as u64,
        result as u64,
        &mut copy as *mut _ as u64,
        ios as u64,
        fill.into(),
        word,
        0,
        0,
    ) as *mut OutputIterator
}

pub(in crate::misc) unsafe extern "win64" fn put<const SLOT: usize>(
    this: *const Facet,
    result: *mut OutputIterator,
    first: *const OutputIterator,
    ios: *mut BasicIos,
    fill: u16,
    word: u64,
) -> *mut OutputIterator {
    dispatch(SLOT, this, result, first, ios, fill, word)
}

pub(in crate::misc) unsafe extern "win64" fn put_text<const WIDE: bool>(
    _this: *const Facet,
    result: *mut OutputIterator,
    first: *const OutputIterator,
    input: *const u8,
    count: usize,
) -> *mut OutputIterator {
    let kind = if WIDE { Kind::Wide } else { Kind::Char };
    iterator_result(result, first, |out| {
        if (input.is_null() && count != 0) || count > isize::MAX as usize >> usize::from(WIDE) {
            out.failed = 1;
            return;
        }
        for i in 0..count {
            if out.failed != 0 {
                break;
            }
            let unit = if WIDE {
                input.cast::<u16>().add(i).read_unaligned()
            } else {
                input.add(i).read().into()
            };
            out.put(kind, unit);
        }
    })
}

pub(in crate::misc) unsafe extern "win64" fn rep<const WIDE: bool>(
    _this: *const Facet,
    result: *mut OutputIterator,
    first: *const OutputIterator,
    unit: u16,
    count: usize,
) -> *mut OutputIterator {
    let kind = if WIDE { Kind::Wide } else { Kind::Char };
    iterator_result(result, first, |out| repeat(out, kind, unit, count))
}

unsafe fn put_bytes(
    result: *mut OutputIterator,
    first: *const OutputIterator,
    ios: *mut BasicIos,
    fill: u16,
    input: *const u8,
    count: usize,
    kind: Kind,
    legacy: bool,
    float: bool,
) -> *mut OutputIterator {
    if ios.is_null() || (input.is_null() && count != 0) || count > isize::MAX as usize / 2 {
        return ptr::null_mut();
    }
    let mut bytes = Vec::new();
    if bytes.try_reserve_exact(count).is_err() {
        return iterator_result(result, first, |out| out.failed = 1);
    }
    if count != 0 {
        ptr::copy_nonoverlapping(input, bytes.as_mut_ptr(), count);
        bytes.set_len(count);
    }
    let held = numeric::HeldLocale::from_ios(ios, legacy);
    let loc = held.words;
    let spelling = Spelling {
        bytes,
        float,
        finite: true,
        extra_zeroes: 0,
    };
    publish(
        first,
        result,
        kind,
        ios,
        fill,
        localized(&loc, kind, &spelling),
    )
}

macro_rules! specialization {
    ($name:ident, $kind:ident, $old:literal, $desc:literal) => {
        pub(in crate::misc) mod $name {
            use super::*;

            pub(in crate::misc) static TABLE: Table<11, 2> = Table::new(
                &raw const TABLE,
                [$desc, b".?AVfacet@locale@std@@"],
                [
                    Ptr(facet_deleting_dtor as *const ()),
                    Ptr(facet_incref as *const ()),
                    Ptr(facet_decref as *const ()),
                    Ptr(do_put::<PTR> as *const ()),
                    Ptr(do_put::<LONG_DOUBLE> as *const ()),
                    Ptr(do_put::<DOUBLE> as *const ()),
                    Ptr(do_put::<UNSIGNED_64> as *const ()),
                    Ptr(do_put::<SIGNED_64> as *const ()),
                    Ptr(do_put::<ULONG> as *const ()),
                    Ptr(do_put::<LONG> as *const ()),
                    Ptr(do_put::<BOOL> as *const ()),
                ],
            );

            numeric::facet_constructors!();

            pub(in crate::misc) unsafe extern "win64" fn do_put<const SLOT: usize>(
                this: *const Facet,
                result: *mut OutputIterator,
                first: *const OutputIterator,
                ios: *mut BasicIos,
                fill: u16,
                word: u64,
            ) -> *mut OutputIterator {
                if ios.is_null() || first.is_null() || result.is_null() {
                    return ptr::null_mut();
                }
                let flags = numeric::flags(ios);
                if SLOT == BOOL && flags & BOOLALPHA == 0 {
                    return dispatch(
                        LONG,
                        this,
                        result,
                        first,
                        ios,
                        fill,
                        u64::from(word as u8 != 0),
                    );
                }
                let held = numeric::HeldLocale::from_ios(ios, $old);
                let loc = held.words;
                let precision = read_field(ios, offset_of!(BasicIos, prec));
                let number = Number::from_bits(SLOT, word);
                let field = format_field(&loc, Kind::$kind, number, flags, precision, $old);
                publish(first, result, Kind::$kind, ios, fill, field)
            }

            pub(in crate::misc) unsafe extern "win64" fn iput(
                _this: *const Facet,
                result: *mut OutputIterator,
                first: *const OutputIterator,
                ios: *mut BasicIos,
                fill: u16,
                input: *const u8,
                count: usize,
            ) -> *mut OutputIterator {
                put_bytes(
                    result,
                    first,
                    ios,
                    fill,
                    input,
                    count,
                    Kind::$kind,
                    $old,
                    false,
                )
            }
        }
    };
}

pub(in crate::misc) unsafe extern "win64" fn fput<const KIND: u8>(
    _this: *const Facet,
    result: *mut OutputIterator,
    first: *const OutputIterator,
    ios: *mut BasicIos,
    fill: u16,
    input: *const u8,
    count: usize,
) -> *mut OutputIterator {
    let kind = match KIND {
        0 => Kind::Char,
        1 => Kind::Wide,
        _ => Kind::Short,
    };
    put_bytes(result, first, ios, fill, input, count, kind, false, true)
}

specialization!(
    narrow,
    Char,
    false,
    b".?AV?$num_put@DV?$ostreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@"
);
specialization!(
    wide,
    Wide,
    false,
    b".?AV?$num_put@_WV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@"
);
specialization!(
    short,
    Short,
    false,
    b".?AV?$num_put@GV?$ostreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@"
);
specialization!(
    old_narrow,
    Char,
    true,
    b".?AV?$num_put@DV?$ostreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@"
);
specialization!(
    old_wide,
    Wide,
    true,
    b".?AV?$num_put@_WV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@"
);
specialization!(
    old_short,
    Short,
    true,
    b".?AV?$num_put@GV?$ostreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@"
);

pub(in crate::misc) use narrow::getcat as char_getcat;
pub(in crate::misc) use short::getcat as short_getcat;
pub(in crate::misc) use wide::getcat as wide_getcat;

pub(in crate::misc) mod early;
pub(in crate::misc) mod vc6;
pub(in crate::misc) mod legacy_float;
numeric::numeric_factory!(ID_NUM_PUT_D, ID_NUM_PUT_W, ID_NUM_PUT_G);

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

// The ostream sentry is already active. A supplied facet takes precedence
// over default formatting, including a guest subclass with virtual put.
pub(super) unsafe fn insert(ios: *mut BasicIos, kind: Kind, value: Number) -> bool {
    insert_version(ios, kind, value, false)
}

pub(super) unsafe fn insert_version(
    ios: *mut BasicIos,
    kind: Kind,
    value: Number,
    legacy: bool,
) -> bool {
    if ios.is_null() {
        return false;
    }
    let fill = if kind == Kind::Char {
        u16::from(read_field::<_, u8>(ios, offset_of!(BasicIos, fillch)))
    } else {
        read_field(ios, offset_of!(BasicIos, fillch))
    };
    let first = OutputIterator {
        failed: 0,
        buffer: read_field(ios, offset_of!(BasicIos, mystrbuf)),
    };
    if first.buffer.is_null() {
        return false;
    }
    let mut result = OutputIterator {
        failed: 1,
        buffer: first.buffer,
    };
    let held = numeric::HeldLocale::from_ios(ios, legacy);
    let loc = held.words;
    let id = match kind {
        Kind::Char => &locale::ID_NUM_PUT_D,
        Kind::Wide => &locale::ID_NUM_PUT_W,
        Kind::Short => &locale::ID_NUM_PUT_G,
    };
    let facet = locale::locale_getfacet(&loc, locale::id_value(id.0.get().cast()));
    let ret = if !facet.is_null() {
        let (slot, word) = value.bits();
        dispatch(slot, facet, &mut result, &first, ios, fill, word)
    } else {
        let flags = numeric::flags(ios);
        let precision = read_field(ios, offset_of!(BasicIos, prec));
        let field = format_field(&loc, kind, value, flags, precision, legacy);
        publish(&first, &mut result, kind, ios, fill, field)
    };
    !ret.is_null() && result.failed == 0
}

// Only VC8's ostreambuf_iterator includes a leading iterator container
// pointer. It remains opaque even if an override does not initialize it.
#[repr(C)]
pub(super) struct EarlyIterator {
    container: std::mem::MaybeUninit<usize>,
    pub(super) body: OutputIterator,
}

impl EarlyIterator {
    fn new(buffer: *mut c_void) -> Self {
        Self {
            container: std::mem::MaybeUninit::new(0),
            body: OutputIterator { failed: 0, buffer },
        }
    }

    pub(super) fn address(&mut self, version: u32) -> *mut OutputIterator {
        if version == 80 {
            (self as *mut Self).cast()
        } else {
            &raw mut self.body
        }
    }

    pub(super) unsafe fn load(src: *const OutputIterator, version: u32) -> Self {
        if version == 80 {
            src.cast::<Self>().read_unaligned()
        } else {
            Self {
                container: std::mem::MaybeUninit::new(0),
                body: src.read_unaligned(),
            }
        }
    }

    pub(super) unsafe fn store(self, result: *mut OutputIterator, version: u32) {
        if version == 80 {
            result.cast::<Self>().write_unaligned(self);
        } else {
            result.write_unaligned(self.body);
        }
    }

    unsafe fn emit(&mut self, version: u32, kind: Kind, units: impl Iterator<Item = u16>) {
        for unit in units {
            if self.body.failed != 0 {
                break;
            }
            let buffer = self.body.buffer;
            if buffer.is_null()
                || !super::streambuf::legacy::write_unit(version, buffer, kind != Kind::Char, unit)
            {
                self.body.failed = 1;
                break;
            }
        }
    }
}

unsafe fn dispatch_early(
    version: u32,
    slot: usize,
    this: *const Facet,
    result: *mut OutputIterator,
    first: *const OutputIterator,
    ios: *mut BasicIos,
    fill: u16,
    word: u64,
) -> *mut OutputIterator {
    let target = numeric::slot(this, slot - 2);
    if target == 0 || result.is_null() || first.is_null() || ios.is_null() {
        return ptr::null_mut();
    }
    let mut copy = EarlyIterator::load(first, version);
    crate::call_guest8(
        target,
        this as u64,
        result as u64,
        copy.address(version) as u64,
        ios as u64,
        fill.into(),
        word,
        0,
        0,
    ) as *mut OutputIterator
}

unsafe fn localize_early(
    loc: numeric::EarlyLocale,
    kind: Kind,
    spelling: &Spelling,
) -> Option<Field> {
    let units = loc.widen(kind, &spelling.bytes)?;
    let zero = if spelling.extra_zeroes != 0 {
        loc.widen(kind, b"0")?[0]
    } else {
        0
    };
    Some(Field::localize(
        spelling,
        units,
        zero,
        &loc.punctuation(kind)?,
    ))
}

unsafe fn format_early(
    version: u32,
    ios: *const BasicIos,
    kind: Kind,
    value: Number,
) -> Option<Field> {
    let held = numeric::HeldEarlyLocale::from_ios(version, ios);
    let loc = held.view();
    let flags = super::ios::legacy::flags(version, ios);
    if let Number::Bool(b) = value {
        if flags & BOOLALPHA != 0 {
            let p = loc.punctuation(kind)?;
            return Some(Field::plain(if b { p.truename } else { p.falsename }));
        }
    }
    let spelling = match value {
        Number::Double(x) | Number::LongDouble(x) => {
            let precision = super::ios::legacy::precision(version, ios);
            Spelling::float(x, flags, precision, true)?
        }
        _ => Spelling::integer(value, flags),
    };
    localize_early(loc, kind, &spelling)
}

unsafe fn publish_early(
    version: u32,
    result: *mut OutputIterator,
    first: *const OutputIterator,
    kind: Kind,
    ios: *mut BasicIos,
    fill: u16,
    field: Option<Field>,
) -> *mut OutputIterator {
    use super::ios::legacy;
    if result.is_null() || first.is_null() || ios.is_null() {
        return ptr::null_mut();
    }
    let mut out = EarlyIterator::load(first, version);
    if let Some(field) = field {
        out.emit(
            version,
            kind,
            field.render(
                fill,
                legacy::width(version, ios),
                legacy::flags(version, ios),
            ),
        );
    } else {
        out.body.failed = 1;
    }
    legacy::set_width(version, ios, 0);
    out.store(result, version);
    result
}

pub(super) unsafe fn insert_legacy(
    ios: *mut BasicIos,
    kind: Kind,
    value: Number,
    version: u32,
) -> bool {
    if ios.is_null() {
        return false;
    }
    let buffer = super::ios::legacy::buffer(version, ios);
    if buffer.is_null() {
        return false;
    }
    let fill = super::ios::legacy::fillch(version, ios, kind);
    let mut first = EarlyIterator::new(buffer);
    let mut result = EarlyIterator::new(buffer);
    result.body.failed = 1;
    let held = numeric::HeldEarlyLocale::from_ios(version, ios);
    let loc = held.view();
    let id = match kind {
        Kind::Char => &locale::ID_NUM_PUT_D,
        Kind::Wide if version != 60 => &locale::ID_NUM_PUT_W,
        _ => &locale::ID_NUM_PUT_G,
    };
    let facet = loc
        .old
        .locale_getfacet(loc.raw, locale::id_value(id.0.get().cast()));
    let ret = if facet.is_null() {
        let field = format_early(version, ios, kind, value);
        publish_early(
            version,
            result.address(version),
            first.address(version),
            kind,
            ios,
            fill,
            field,
        )
    } else {
        let (slot, word) = value.bits();
        dispatch_early(
            version,
            slot,
            facet,
            result.address(version),
            first.address(version),
            ios,
            fill,
            word,
        )
    };
    !ret.is_null() && result.body.failed == 0
}

#[cfg(test)]
mod tests {
    use super::super::BasicStreambuf;
    use super::*;

    fn output<T>(kind: Kind, cap: usize, f: impl FnOnce(OutputIterator) -> T) -> (T, Vec<u16>) {
        let mut area = [0u64; 14];
        let unit = if kind == Kind::Char { 1 } else { 2 };
        let mut bytes = vec![0xa5u8; 2 + cap * unit];
        unsafe {
            let sb = area
                .as_mut_ptr()
                .cast::<u8>()
                .add(1)
                .cast::<BasicStreambuf>();
            let mut left = cap as i32;
            let mut next = bytes.as_mut_ptr().add(1);
            let start = next;
            write_field(sb, offset_of!(BasicStreambuf, ipnext), &raw mut next);
            write_field(sb, offset_of!(BasicStreambuf, ipcount), &raw mut left);
            let result = f(OutputIterator {
                failed: 0,
                buffer: sb.cast(),
            });
            let n = cap - left as usize;
            assert_eq!(start.add(n * unit), next);
            let got = (0..n)
                .map(|i| {
                    if unit == 1 {
                        u16::from(start.add(i).read())
                    } else {
                        start.cast::<u16>().add(i).read_unaligned()
                    }
                })
                .collect();
            assert_eq!((bytes[0], bytes[1 + cap * unit]), (0xa5, 0xa5));
            (result, got)
        }
    }

    #[test]
    fn integer_fields_include_only_the_selected_prefix_and_group_digits_from_the_right() {
        for (number, flags, expected) in [
            (Number::Long(-1), HEX | UPPER | SHOW_BASE, "0XFFFFFFFF"),
            (Number::Long(i32::MIN), 0, "-2147483648"),
            (Number::I64(i64::MIN), 0, "-9223372036854775808"),
            (Number::U64(u64::MAX), SHOW_POS, "18446744073709551615"),
            (Number::Ulong(0), OCT | SHOW_BASE, "0"),
            (Number::Long(8), OCT | SHOW_BASE, "010"),
            (Number::Bool(true), SHOW_POS, "+1"),
            (
                Number::Pointer(0x1234abcdusize as *const _),
                0,
                "000000001234ABCD",
            ),
        ] {
            assert_eq!(Spelling::integer(number, flags).bytes, expected.as_bytes());
        }
        let p = Punctuation {
            decimal: b','.into(),
            thousands: 0x202f,
            grouping: vec![3, 2],
            ..Punctuation::default()
        };
        let s = Spelling {
            bytes: b"-12345678.50".to_vec(),
            float: true,
            finite: true,
            extra_zeroes: 0,
        };
        let field = Field::localize(&s, s.bytes.iter().copied().map(u16::from).collect(), 0, &p);
        let (_, text) = output(Kind::Wide, 19, |mut out| unsafe {
            field.write(&mut out, Kind::Wide, '*' as u16, 18, INTERNAL);
            assert_eq!(out.failed, 0);
        });
        assert_eq!(
            String::from_utf16(&text).unwrap(),
            "-***1\u{202f}23\u{202f}45\u{202f}678,50"
        );
    }

    #[test]
    fn float_conversions_use_crt_precision_and_bounded_intermediate_storage() {
        unsafe {
            for (value, flags, precision, old, expected) in [
                (0.0, SHOW_POS | SHOW_POINT, 3, false, "+0.00"),
                (-0.0, FIXED, 1, false, "-0.0"),
                (1.25, SCIENTIFIC | UPPER, 3, false, "1.250E+00"),
                (1.25, SCIENTIFIC | UPPER, 3, true, "1.250E+000"),
                (-2.5, 0, 6, false, "-2.5"),
                (f64::INFINITY, UPPER, 0, false, "INF"),
            ] {
                let s = Spelling::float(value, flags, precision, old).unwrap();
                assert_eq!(s.bytes, expected.as_bytes());
                assert_eq!(s.extra_zeroes, 0);
            }
            let long = Spelling::float(0.5, FIXED, 4_000_000_000, false).unwrap();
            assert_eq!((long.bytes.len(), long.extra_zeroes), (1102, 3_999_998_900));
            let hex = Spelling::float(1.5, FLOAT_FIELD, 0, false).unwrap();
            assert!(hex.bytes.starts_with(b"0x1.8"));
            assert!(hex.bytes.ends_with(b"p+0"));
        }
    }

    #[test]
    fn exported_put_reads_sixth_stack_slot_and_preserves_iterator_lifetime_and_width() {
        const PUT: &str = "?put@?$num_put@DV?$ostreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@QEBA?AV?$ostreambuf_iterator@DU?$char_traits@D@std@@@2@V32@AEAVios_base@2@DN@Z";
        const CTOR: &str =
            "??0?$num_put@DV?$ostreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@QEAA@_K@Z";
        type Put = unsafe extern "win64" fn(
            *const Facet,
            *mut OutputIterator,
            *const OutputIterator,
            *mut BasicIos,
            u16,
            u64,
        ) -> *mut OutputIterator;
        for exports in [
            super::super::EXTRA_EXPORTS,
            crate::misc::msvcp_win::EXTRA_EXPORTS,
            crate::misc::msvcp110::EXTRA_EXPORTS,
            crate::misc::msvcp120::EXTRA_EXPORTS,
        ] {
            unsafe {
                let entry = |name| exports.iter().find(|e| e.name == name).unwrap().ptr.0;
                let put: Put = std::mem::transmute(entry(PUT));
                let ctor: unsafe extern "win64" fn(*mut Facet, usize) -> *mut Facet =
                    std::mem::transmute(entry(CTOR));
                let mut storage = [0xccu8; 18];
                let facet = storage.as_mut_ptr().add(1).cast::<Facet>();
                assert_eq!(ctor(facet, 1), facet);
                let mut memory = [0u64; 13];
                let ios = memory.as_mut_ptr().cast::<u8>().add(1).cast::<BasicIos>();
                let loc = [0usize; 2];
                write_field(ios, offset_of!(BasicIos, ploc), &raw const loc);
                write_field(
                    ios,
                    offset_of!(BasicIos, fmtfl),
                    FIXED | SHOW_POS | INTERNAL,
                );
                write_field(ios, offset_of!(BasicIos, prec), 2i64);
                for cap in [8, 3] {
                    write_field(ios, offset_of!(BasicIos, wide), 8i64);
                    let (failed, text) = output(Kind::Char, cap, |first| {
                        let mut raw = [0xacu8; 18];
                        let result = raw.as_mut_ptr().add(1).cast::<OutputIterator>();
                        assert_eq!(
                            put(facet, result, &first, ios, b'_' as u16, 1.25f64.to_bits()),
                            result
                        );
                        let ret = result.read_unaligned();
                        assert_eq!((raw[0], raw[17]), (0xac, 0xac));
                        assert_eq!((ret.buffer, first.failed), (first.buffer, 0));
                        ret.failed
                    });
                    assert_eq!(failed, u8::from(cap < 8));
                    assert_eq!(String::from_utf16(&text).unwrap(), &"+___1.25"[..cap]);
                    assert_eq!(read_field::<_, i64>(ios, offset_of!(BasicIos, wide)), 0);
                }
                super::super::facet_dtor(facet);
                assert_eq!((storage[0], storage[17]), (0xcc, 0xcc));
            }
        }
    }

    #[test]
    fn private_output_helpers_use_indirect_by_value_iterators_and_do_not_retry_failure() {
        unsafe {
            let mut fmt = [0xccu8; 10];
            let p = fmt.as_mut_ptr().add(1);
            assert_eq!(
                ifmt(
                    ptr::null(),
                    p,
                    b"Ld\0".as_ptr(),
                    HEX | SHOW_POS | SHOW_BASE | UPPER
                ),
                p
            );
            assert_eq!(&fmt[1..9], b"%+#I64X\0");
            assert_eq!(
                ffmt::<false>(ptr::null(), p, b'L', SHOW_POS | SHOW_POINT | FIXED | UPPER),
                p
            );
            assert_eq!(&fmt[1..9], b"%+#.*LF\0");
            assert_eq!((fmt[0], fmt[9]), (0xcc, 0xcc));
            let (failed, units) = output(Kind::Short, 2, |first| {
                let mut result = first;
                let input = [0u8, 0xff, 0x80, 0, 0];
                assert_eq!(
                    put_text::<true>(ptr::null(), &mut result, &first, input.as_ptr().add(1), 1),
                    &raw mut result
                );
                rep::<true>(ptr::null(), &mut result, &first, 0x0100, 4);
                assert_eq!(first.failed, 0);
                assert_eq!(result.failed, 1);
                rep::<true>(
                    ptr::null(),
                    &mut result,
                    &raw const result,
                    0x1111,
                    usize::MAX,
                );
                result.failed
            });
            assert_eq!(failed, 1);
            assert_eq!(units, [0x80ff, 0x100]);
        }
    }
}
