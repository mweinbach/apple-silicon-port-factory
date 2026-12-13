// SPDX-License-Identifier: LGPL-2.1-or-later
// Behavior reference: Microsoft STL vs-2019-16.5 stl/inc/xlocmon,
// money_get::do_get and _Getmfld. Win64 names come from Wine 12.0-rc2
// dlls/msvcp_win/msvcp_win.spec.

//! Monetary extraction works in minor units. The input pattern always
//! comes from neg_format, even when the amount is ultimately positive.

use super::{
    super::{ctype, input_iterator::InputIterator as Iter, numeric, BasicIos},
    io::{self, Punctuation, ATOMS, SHOW_BASE},
    BasicString, Facet, Kind,
};
use crate::{strings::DEFAULT_MAX_STR_LEN, ucrt::string::_SPACE};
use std::ptr::null_mut;

const EOF: i32 = 1;
const FAIL: i32 = 2;
const BAD: i32 = 4;

pub(in crate::misc::msvcp140) unsafe fn getcat<const V: u32>(
    kind: Kind,
    out: *mut *const Facet,
) -> usize {
    io::getcat::<V>(kind, false, out)
}

struct Cursor {
    current: Iter,
    kind: Kind,
    stop: bool,
}

struct Amount {
    digits: Vec<u8>,
    negative: bool,
}

impl Amount {
    fn number(&self) -> Option<f64> {
        let n = std::str::from_utf8(&self.digits)
            .ok()?
            .parse::<f64>()
            .ok()?;
        n.is_finite().then_some(if self.negative { -n } else { n })
    }

    unsafe fn text<T: Copy + Eq + Default>(
        &self,
        dst: *mut BasicString,
        atoms: &[u16],
        cast: impl Fn(u16) -> T,
    ) -> bool {
        let mut result = Vec::new();
        if result
            .try_reserve_exact(self.digits.len() + usize::from(self.negative))
            .is_err()
        {
            return false;
        }
        if self.negative {
            result.push(cast(atoms[10]));
        }
        for &digit in &self.digits {
            result.push(cast(atoms[usize::from(digit - b'0')]));
        }
        !BasicString::assign(dst, result.as_ptr(), result.len(), true).is_null()
    }
}

fn valid_groups(groups: &[usize], grouping: &[u8]) -> bool {
    if groups.len() <= 1 {
        return true;
    }
    if groups.last() == Some(&0) {
        return false;
    }
    for (n, &len) in groups.iter().rev().enumerate() {
        let Some(width) = numeric::grouping_width(grouping, n) else {
            break;
        };
        if len > width || (n + 1 < groups.len() && len != width) {
            return false;
        }
    }
    true
}

impl Cursor {
    unsafe fn peek(&mut self) -> Option<u16> {
        if self.stop {
            None
        } else {
            self.current.peek(self.kind)
        }
    }

    unsafe fn advance(&mut self) {
        self.current.advance(self.kind);
    }

    unsafe fn expect(&mut self, units: &[u16]) -> Option<()> {
        for &unit in units {
            if self.peek() != Some(unit) {
                return None;
            }
            self.advance();
        }
        Some(())
    }

    unsafe fn spaces(&mut self, loc: *const [usize; 2]) -> Option<bool> {
        let mut any = false;
        while let Some(unit) = self.peek() {
            let space = if self.kind == Kind::Char {
                let facet = ctype::use_char_facet(loc);
                if facet.is_null() {
                    return None;
                }
                ctype::char_is_ch(facet, _SPACE, unit as u8)
            } else {
                let facet = ctype::use_wide_facet(loc, self.kind == Kind::Short);
                if facet.is_null() {
                    return None;
                }
                ctype::wide_is_ch(facet, _SPACE, unit)
            };
            if space == 0 {
                break;
            }
            any = true;
            self.advance();
        }
        Some(any)
    }

    unsafe fn value(&mut self, punct: &Punctuation, atoms: &[u16]) -> Option<Vec<u8>> {
        let fraction = punct.digits()?.max(0) as usize;
        // A guest override supplies the precision. Reject a pathological
        // zero-padding request before attempting a multi-gigabyte allocation.
        if fraction > DEFAULT_MAX_STR_LEN {
            return None;
        }
        let grouping = punct.grouping()?;
        let separator = if numeric::grouping_width(&grouping, 0).is_some() {
            punct.thousands()?
        } else {
            0
        };
        let digit = |unit| {
            atoms[..10]
                .iter()
                .position(|&x| x == unit)
                .map(|d| b'0' + d as u8)
        };
        let mut value = Vec::new();
        let mut groups = Vec::new();
        let mut current = 0usize;
        while let Some(unit) = self.peek() {
            if let Some(byte) = digit(unit) {
                value.try_reserve(1).ok()?;
                value.push(byte);
                current += 1;
            } else if current > 0 && separator != 0 && unit == separator {
                groups.try_reserve(1).ok()?;
                groups.push(current);
                current = 0;
            } else {
                break;
            }
            self.advance();
        }
        if !groups.is_empty() {
            groups.try_reserve(1).ok()?;
            groups.push(current);
            if !valid_groups(&groups, &grouping) {
                return None;
            }
        }
        let decimal = punct.decimal()?;
        value.try_reserve(fraction).ok()?;
        if decimal != 0 && self.peek() == Some(decimal) {
            self.advance();
            for _ in 0..fraction {
                value.push(digit(self.peek()?)?);
                self.advance();
            }
        } else if !value.is_empty() {
            value.resize(value.len() + fraction, b'0');
        }
        (!value.is_empty()).then_some(value)
    }

    unsafe fn parse(
        &mut self,
        punct: &Punctuation,
        loc: *const [usize; 2],
        atoms: &[u16],
        flags: i32,
    ) -> Option<Amount> {
        let mut negative = false;
        let mut sign = Vec::new();
        let mut digits = None;
        for (i, part) in punct.pattern(true)?.into_iter().enumerate() {
            match part {
                b'$' => {
                    let symbol = punct.symbol()?;
                    let optional = (flags & SHOW_BASE == 0 && self.peek().is_some())
                        || (i == 3 && sign.len() <= 1);
                    if !optional || self.peek() == symbol.first().copied() {
                        self.expect(&symbol)?;
                    }
                }
                b'+' => {
                    if let Some(unit) = self.peek() {
                        let plus = punct.sign(false)?;
                        if plus.first() == Some(&unit) {
                            sign = plus;
                            self.advance();
                        } else {
                            let minus = punct.sign(true)?;
                            if minus.first() == Some(&unit) {
                                sign = minus;
                                negative = true;
                                self.advance();
                            } else if !plus.is_empty() && minus.is_empty() {
                                negative = true;
                            }
                        }
                    }
                }
                b'v' => digits = Some(self.value(punct, atoms)?),
                b'x' | b' ' if i != 3 => {
                    if !self.spaces(loc)? && part == b' ' {
                        return None;
                    }
                }
                _ => {}
            }
        }
        if sign.len() > 1 {
            self.expect(&sign[1..])?;
        }
        Some(Amount {
            digits: digits?,
            negative,
        })
    }
}

unsafe fn read(
    kind: Kind,
    out: *mut Iter,
    first: *const Iter,
    last: *const Iter,
    intl: bool,
    ios: *const BasicIos,
    state: *mut i32,
    store: impl FnOnce(Amount, &[u16]) -> bool,
) -> *mut Iter {
    if state.is_null() || out.is_null() || first.is_null() || ios.is_null() {
        if !state.is_null() {
            state.write_unaligned(state.read_unaligned() | FAIL);
        }
        return null_mut();
    }
    // A guest punctuation or streambuf callback can re-imbue the stream.
    let locale = numeric::HeldLocale::from_ios(ios, false);
    let loc = &locale.words;
    let mut cursor = Cursor {
        current: Iter::load(first, kind),
        kind,
        // istreambuf_iterators compare by end-of-stream status.
        stop: Iter::load(last, kind).peek(kind).is_some(),
    };
    let flags = numeric::flags(ios);
    let mut bits = match (
        Punctuation::acquire(loc, kind, intl),
        numeric::widen(loc, kind, ATOMS),
    ) {
        (Some(punct), Some(atoms)) => match cursor.parse(&punct, loc, &atoms, flags) {
            Some(amount) => {
                if store(amount, &atoms) {
                    0
                } else {
                    FAIL
                }
            }
            None => FAIL,
        },
        _ => BAD,
    };
    if cursor.peek().is_none() {
        bits |= EOF;
    }
    state.write_unaligned(state.read_unaligned() | bits);
    out.write_unaligned(cursor.current);
    out
}

pub(super) unsafe extern "win64" fn text<const K: u8>(
    _this: *const Facet,
    out: *mut Iter,
    first: *const Iter,
    last: *const Iter,
    intl: u8,
    ios: *const BasicIos,
    state: *mut i32,
    dst: *mut BasicString,
) -> *mut Iter {
    let kind = io::kind::<K>();
    read(
        kind,
        out,
        first,
        last,
        intl != 0,
        ios,
        state,
        |amount, atoms| {
            if kind == Kind::Char {
                amount.text(dst, atoms, |v| v as u8)
            } else {
                amount.text(dst, atoms, |v| v)
            }
        },
    )
}

pub(super) unsafe extern "win64" fn number<const K: u8>(
    _this: *const Facet,
    out: *mut Iter,
    first: *const Iter,
    last: *const Iter,
    intl: u8,
    ios: *const BasicIos,
    state: *mut i32,
    dst: *mut f64,
) -> *mut Iter {
    read(
        io::kind::<K>(),
        out,
        first,
        last,
        intl != 0,
        ios,
        state,
        |amount, _| {
            let Some(value) = amount.number() else {
                return false;
            };
            if dst.is_null() {
                return false;
            }
            dst.write_unaligned(value);
            true
        },
    )
}
