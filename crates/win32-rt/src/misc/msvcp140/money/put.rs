// SPDX-License-Identifier: LGPL-2.1-or-later
// Behavior reference: Microsoft STL vs-2019-16.5 stl/inc/xlocmon,
// money_put::do_put and _Putmfld. Win64 names come from Wine 12.0-rc2
// dlls/msvcp_win/msvcp_win.spec.

//! Render a value in minor units according to the stream's monetary
//! punctuation. Decimal zeroes and alignment padding are emitted directly
//! to the stream buffer, without allocating a guest-controlled field width.

use super::{
    super::{ctype, locale::OutputIterator as Iter, numeric, BasicIos},
    io::{self, Punctuation, ATOMS, SHOW_BASE},
    read_field, write_field, BasicString, Facet, Kind, Pattern,
};
use crate::ucrt::printf;
use std::{mem::offset_of, ptr::null_mut};

const LEFT: i32 = 0x0040;
const INTERNAL: i32 = 0x0100;
const ADJUST: i32 = LEFT | 0x0080 | INTERNAL;

pub(in crate::misc::msvcp140) unsafe fn getcat<const V: u32>(
    kind: Kind,
    out: *mut *const Facet,
) -> usize {
    io::getcat::<V>(kind, true, out)
}

struct Amount {
    negative: bool,
    zero: u16,
    digits: Vec<u16>,
}

impl Amount {
    unsafe fn text<T: Copy + Eq + Default + Into<u16>>(
        src: *const BasicString,
        atoms: &[u16],
    ) -> Option<Self> {
        let (data, len) = BasicString::borrow::<T>(src)?;
        let negative = len != 0 && data.read_unaligned().into() == atoms[10];
        let mut digits = Vec::new();
        for pos in usize::from(negative)..len {
            let unit = data.add(pos).read_unaligned().into();
            if !atoms[..10].contains(&unit) {
                break;
            }
            digits.try_reserve(1).ok()?;
            digits.push(unit);
        }
        if digits.is_empty() {
            digits.push(atoms[0]);
        }
        Some(Self {
            negative,
            zero: atoms[0],
            digits,
        })
    }

    unsafe fn number(loc: *const [usize; 2], kind: Kind, mut value: f64) -> Option<Self> {
        let negative = value < 0.0;
        if negative {
            value = -value;
        }
        // MSVC reduces large magnitudes in ten-digit steps before
        // formatting into its fixed buffer, then restores trailing zeroes.
        let mut extra = 0;
        while value >= 1e35 && extra < 5000 {
            value /= 1e10;
            extra += 10;
        }
        let mut buf = [0u8; 40];
        let count = printf::__stdio_common_vsprintf_s(
            printf::STANDARD_ROUNDING,
            buf.as_mut_ptr(),
            buf.len(),
            c"%.0Lf".as_ptr().cast(),
            null_mut(),
            (&raw const value).cast(),
        );
        let bytes = buf.get(..usize::try_from(count).ok()?)?;
        let zero = if kind == Kind::Char {
            let facet = ctype::use_char_facet(loc);
            if facet.is_null() {
                return None;
            }
            u16::from(ctype::char_widen_ch(facet, b'0'))
        } else {
            let facet = ctype::use_wide_facet(loc, kind == Kind::Short);
            if facet.is_null() {
                return None;
            }
            ctype::wide_widen_ch(facet, b'0')
        };
        let mut digits = numeric::widen(loc, kind, bytes)?;
        digits.resize(digits.len() + extra, zero);
        Some(Self {
            negative,
            zero,
            digits,
        })
    }
}

// Build the integral part from the least significant group outward, so
// that nonuniform group sizes do not require repeated string insertion.
fn grouped(integer: &[u16], grouping: &[u8], separator: u16) -> Option<Vec<u16>> {
    let mut out = Vec::new();
    out.try_reserve(integer.len()).ok()?;
    let mut end = integer.len();
    for index in 0..integer.len() {
        let Some(width) = numeric::grouping_width(grouping, index) else {
            break;
        };
        if width >= end {
            break;
        }
        out.try_reserve(width + 1).ok()?;
        out.extend(integer[end - width..end].iter().rev().copied());
        out.push(separator);
        end -= width;
    }
    out.try_reserve(end).ok()?;
    out.extend(integer[..end].iter().rev().copied());
    out.reverse();
    Some(out)
}

struct Field {
    pattern: Pattern,
    sign: Vec<u16>,
    symbol: Vec<u16>,
    integer: Vec<u16>,
    decimal: u16,
    fraction: usize,
    amount: Amount,
}

impl Field {
    unsafe fn build(punct: &Punctuation, amount: Amount, flags: i32) -> Option<Self> {
        let grouping = punct.grouping()?;
        let fraction = punct.digits()?.unsigned_abs() as usize;
        let integral = amount.digits.len().saturating_sub(fraction);
        let integer = if integral == 0 {
            vec![amount.zero]
        } else {
            let separator = if numeric::grouping_width(&grouping, 0).is_some() {
                punct.thousands()?
            } else {
                0
            };
            grouped(&amount.digits[..integral], &grouping, separator)?
        };
        Some(Self {
            pattern: punct.pattern(amount.negative)?,
            sign: punct.sign(amount.negative)?,
            symbol: if flags & SHOW_BASE != 0 {
                punct.symbol()?
            } else {
                Vec::new()
            },
            integer,
            decimal: if fraction == 0 { 0 } else { punct.decimal()? },
            fraction,
            amount,
        })
    }

    fn padding(&self, width: i64) -> usize {
        let mut left = width.max(0) as usize;
        for part in self.pattern {
            let size = match part {
                b'$' => self.symbol.len(),
                b'+' => self.sign.len(),
                b'v' => self.integer.len() + self.fraction + usize::from(self.fraction != 0),
                b' ' => 1,
                _ => 0,
            };
            left = left.saturating_sub(size);
        }
        left
    }

    unsafe fn render(&self, dest: &mut Sink, ios: *mut BasicIos, flags: i32, fill: u16) {
        let width = read_field(ios, offset_of!(BasicIos, wide));
        let mut padding = self.padding(width);
        let adjust = flags & ADJUST;
        let internal =
            adjust == INTERNAL && self.pattern[..3].iter().any(|&p| matches!(p, b'x' | b' '));
        if adjust != LEFT && !internal {
            dest.repeat(fill, padding);
            padding = 0;
        }
        for part in self.pattern {
            match part {
                b'$' => dest.write(&self.symbol),
                b'+' => {
                    if let Some(&first) = self.sign.first() {
                        dest.repeat(first, 1);
                    }
                }
                b'v' => {
                    dest.write(&self.integer);
                    if self.fraction != 0 {
                        let digits = &self.amount.digits;
                        dest.repeat(self.decimal, 1);
                        dest.repeat(self.amount.zero, self.fraction.saturating_sub(digits.len()));
                        dest.write(&digits[digits.len().saturating_sub(self.fraction)..]);
                    }
                }
                b'x' | b' ' => {
                    if part == b' ' {
                        dest.repeat(fill, 1);
                    }
                    if internal {
                        dest.repeat(fill, padding);
                        padding = 0;
                    }
                }
                _ => {}
            }
        }
        if self.sign.len() > 1 {
            dest.write(&self.sign[1..]);
        }
        write_field(ios, offset_of!(BasicIos, wide), 0i64);
        dest.repeat(fill, padding);
    }
}

struct Sink {
    kind: Kind,
    current: Iter,
}

impl Sink {
    unsafe fn repeat(&mut self, unit: u16, count: usize) {
        for _ in 0..count {
            if self.current.failed != 0 {
                break;
            }
            self.current.put(self.kind, unit);
        }
    }

    unsafe fn write(&mut self, units: &[u16]) {
        for &unit in units {
            if self.current.failed != 0 {
                break;
            }
            self.current.put(self.kind, unit);
        }
    }
}

unsafe fn write(
    kind: Kind,
    out: *mut Iter,
    first: *const Iter,
    intl: bool,
    ios: *mut BasicIos,
    fill: u16,
    input: impl FnOnce(*const [usize; 2]) -> Option<Amount>,
) -> *mut Iter {
    if out.is_null() || first.is_null() || ios.is_null() {
        return null_mut();
    }
    let mut dest = Sink {
        kind,
        current: first.read_unaligned(),
    };
    // A guest punctuation or streambuf callback can re-imbue the stream.
    let locale = numeric::HeldLocale::from_ios(ios, false);
    let loc = &locale.words;
    let flags = numeric::flags(ios);
    let field = input(loc).and_then(|amount| {
        let punct = Punctuation::acquire(loc, kind, intl)?;
        Field::build(&punct, amount, flags)
    });
    if let Some(field) = field {
        let fill = if kind == Kind::Char {
            u16::from(fill as u8)
        } else {
            fill
        };
        field.render(&mut dest, ios, flags, fill);
    } else {
        dest.current.failed = 1;
        write_field(ios, offset_of!(BasicIos, wide), 0i64);
    }
    out.write_unaligned(dest.current);
    out
}

pub(super) unsafe extern "win64" fn text<const K: u8>(
    _this: *const Facet,
    out: *mut Iter,
    first: *const Iter,
    intl: u8,
    ios: *mut BasicIos,
    fill: u16,
    value: *const BasicString,
) -> *mut Iter {
    let kind = io::kind::<K>();
    write(kind, out, first, intl != 0, ios, fill, |loc| {
        let atoms = numeric::widen(loc, kind, ATOMS)?;
        if kind == Kind::Char {
            Amount::text::<u8>(value, &atoms)
        } else {
            Amount::text::<u16>(value, &atoms)
        }
    })
}

// Argument seven is a Win64 stack slot. MSVC long double is binary64,
// passed as a raw word here so the ARM64 bridge does not look in d0.
pub(super) unsafe extern "win64" fn number<const K: u8>(
    _this: *const Facet,
    out: *mut Iter,
    first: *const Iter,
    intl: u8,
    ios: *mut BasicIos,
    fill: u16,
    word: u64,
) -> *mut Iter {
    let kind = io::kind::<K>();
    write(kind, out, first, intl != 0, ios, fill, |loc| {
        Amount::number(loc, kind, f64::from_bits(word))
    })
}
