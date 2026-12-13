// Adapted from Wine 12.0-rc2 dlls/msvcp90/{locale.c,msvcp90.h}.
// Copyright 2010 Piotr Caban for CodeWeavers
// SPDX-License-Identifier: LGPL-2.1-or-later

//! MSVC time_get specializations. Both iterators are passed indirectly by
//! value. The returned iterator occupies a separate caller-owned buffer in
//! RDX, immediately after the this pointer. The last byte of get(char,char)
//! is the ninth Win64 argument, even for a zero format modifier.
//!
//! Microsoft STL vs-2019-16.5 stl/inc/xloctime defines the v14x layout
//! and _Getvals, _Getint, and unsigned-short overloads missing from Wine.
//! The additional _Ampm pointer moves dateorder and _Cvt by eight bytes.
//! VC11 and VC12 already have the third table and an 88-byte
//! time_get, but still use a one-pointer locale and the older parser.
//! VC10 and earlier use a 48-byte facet with no AM/PM table.
//! v14x formatted extraction follows Microsoft STL vs-2022-17.14 xloctime
//! (_Getint_v2 and get), including adjacent fixed-width numeric fields.
//! Wine's extra %F, %u, and %% conversions remain supported.

use super::{
    ctype, facet_ctor, facet_decref, facet_dtor, facet_incref, field_ptr,
    input_iterator::InputIterator as Iter,
    locale::{self, Kind},
    numeric::{HeldEarlyLocale, HeldLocale},
    read_field,
    rtti::{deleting_dtor, Table},
    write_field, BasicIos, Cvtvec, Facet, Locinfo,
};
use crate::misc::msvcp_win::mpw_getcvt;
use crate::strings::{read_ansi_bytes_z, read_wide_units_z, DEFAULT_MAX_STR_LEN};
use crate::ucrt::{
    heap,
    string::{_strdup, _wcsdup},
    time::{self, Tm},
};
use crate::Ptr;
use locale::legacy::Old;
use std::ffi::{c_char, c_void};
use std::mem::{offset_of, size_of, MaybeUninit};
use std::ptr::{null, null_mut};

#[repr(C)]
pub(in crate::misc) struct TimeGet {
    facet: Facet,
    days: *mut c_void,
    months: *mut c_void,
    ampm: *mut c_void,
    order: i32,
    cvt: Cvtvec,
}

const _: () = {
    assert!(offset_of!(TimeGet, days) == 0x10);
    assert!(offset_of!(TimeGet, months) == 0x18);
    assert!(offset_of!(TimeGet, ampm) == 0x20);
    assert!(offset_of!(TimeGet, order) == 0x28);
    assert!(offset_of!(TimeGet, cvt) == 0x2c);
    assert!(size_of::<TimeGet>() == 0x58);
};

const CHAR_NAME: &[u8] =
    b".?AV?$time_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@";
const WIDE_NAME: &[u8] =
    b".?AV?$time_get@_WV?$istreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@";

const SHORT_NAME: &[u8] =
    b".?AV?$time_get@GV?$istreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@";

const ORDER: usize = 3;
const TIME: usize = 4;
const DATE: usize = 5;
const WEEKDAY: usize = 6;
const MONTH: usize = 7;
const YEAR: usize = 8;
const FIELD: usize = 9;

const EOF: i32 = 1;
const FAIL: i32 = 2;
const BAD: i32 = 4;

#[derive(Clone, Copy)]
enum Abi {
    Modern,
    V110,
    Old(Old),
}

#[derive(Clone, Copy)]
struct Variant {
    kind: Kind,
    abi: Abi,
    slots: &'static [Ptr],
}

impl Variant {
    // In pre-VS2012 libraries _Incref and _Decref were nonvirtual.
    fn index(self, slot: usize) -> usize {
        if matches!(self.abi, Abi::Old(_)) {
            slot - 2
        } else {
            slot
        }
    }

    unsafe fn peek(self, current: &mut Iter, end: &mut Iter) -> Option<u16> {
        // All non-EOF istreambuf_iterators compare equal.
        let peek = |it: &mut Iter| match self.abi {
            Abi::Old(old) => it.peek_old(old, self.kind),
            _ => it.peek(self.kind),
        };
        if peek(end).is_some() {
            None
        } else {
            peek(current)
        }
    }

    unsafe fn advance(self, current: &mut Iter) {
        match self.abi {
            Abi::Old(old) => current.advance_old(old, self.kind),
            _ => current.advance(self.kind),
        }
    }

    // Older _Getint consumes the whole decimal token even on overflow.
    // Newer _Getint_v2 limits the number of input positions by the upper
    // bound. A space or leading zero takes a position, a sign does not.
    // Return the position count to distinguish get_year("68") from "0068".
    unsafe fn getint(
        self,
        first: &mut Iter,
        end: &mut Iter,
        lo: i32,
        hi: i32,
        facet: *const c_void,
    ) -> (Option<(i32, usize)>, i32) {
        let narrow = |ch: u16| match (self.abi, self.kind) {
            (Abi::Old(_), _) => ch,
            (_, Kind::Char) => u16::from(ctype::char_narrow_ch(facet.cast(), ch as u8, 0)),
            _ => u16::from(ctype::wide_narrow_ch(facet.cast(), ch, 0)),
        };
        let mut digits = 0usize;
        let limit = if matches!(self.abi, Abi::Modern) && (0..=9999).contains(&hi) {
            let max = match hi {
                0..=9 => 1,
                10..=99 => 2,
                100..=999 => 3,
                _ => 4,
            };
            while digits < max {
                let Some(ch) = self.peek(first, end) else {
                    break;
                };
                let space = match self.kind {
                    Kind::Char => ctype::char_is_ch(facet.cast(), 0x08, ch as u8),
                    _ => ctype::wide_is_ch(facet.cast(), 0x08, ch),
                };
                if space == 0 {
                    break;
                }
                self.advance(first);
                digits += 1;
            }
            max
        } else {
            usize::MAX
        };
        let sign = if digits < limit {
            self.peek(first, end).map(narrow)
        } else {
            None
        };
        if sign == Some(b'-' as u16) || sign == Some(b'+' as u16) {
            self.advance(first);
        }
        // Accumulate the magnitude in i64 so INT_MIN is representable.
        let mut value = 0i64;
        while digits < limit {
            let Some(ch) = self.peek(first, end).map(narrow) else {
                break;
            };
            let digit = ch.wrapping_sub(b'0' as u16);
            if digit > 9 {
                break;
            }
            value = value.saturating_mul(10).saturating_add(i64::from(digit));
            digits += 1;
            self.advance(first);
        }
        if sign == Some(b'-' as u16) {
            value = -value;
        }
        let state = if self.peek(first, end).is_none() {
            EOF
        } else {
            0
        };
        if digits != 0 && (i64::from(lo)..=i64::from(hi)).contains(&value) {
            (Some((value as i32, digits)), state)
        } else {
            (None, state | FAIL)
        }
    }

    // Before VS2012 _Getint lacks the ctype parameter. Both iterators
    // are references, and the result is written only on a successful parse.
    unsafe fn getint_ref(
        self,
        first: *mut Iter,
        last: *mut Iter,
        lo: i32,
        hi: i32,
        dst: *mut i32,
        facet: *const c_void,
    ) -> i32 {
        if first.is_null()
            || last.is_null()
            || dst.is_null()
            || (!matches!(self.abi, Abi::Old(_)) && facet.is_null())
        {
            return FAIL;
        }
        if first == last {
            return EOF | FAIL;
        }
        let mut current = Iter::load(first, self.kind);
        let mut end = Iter::load(last, self.kind);
        let end_is_stream = !end.buffer.is_null() && !matches!(self.abi, Abi::Old(_));
        let (value, state) = self.getint(&mut current, &mut end, lo, hi, facet);
        first.write_unaligned(current);
        if end_is_stream {
            last.write_unaligned(end);
        }
        if let Some((n, _)) = value {
            dst.write_unaligned(n);
        }
        state
    }

    unsafe fn init(self, this: *mut TimeGet, info: *const u8) -> bool {
        if this.is_null() {
            return false;
        }
        let order = match self.abi {
            Abi::Old(_) => return legacy::initialize(this, self.kind),
            Abi::V110 | Abi::Modern => offset_of!(TimeGet, order),
        };
        if !self.values(this, info, self.kind) {
            return false;
        }
        write_field(this, order, locale::locinfo_dateorder(info));
        true
    }

    // _Getvals does not initialize the order or the base class. Its type
    // tag selects the width of the source, even on a char specialization.
    unsafe fn values(self, this: *mut TimeGet, info: *const u8, kind: Kind) -> bool {
        if this.is_null() {
            return false;
        }
        let cvt = field_ptr::<_, Cvtvec>(this, offset_of!(TimeGet, cvt));
        mpw_getcvt(cvt);
        let page = read_field(cvt, offset_of!(Cvtvec, page));

        // _Locinfo owns the results of its accessors. Direct UCRT calls made
        // with an already-active _Makeloc locale transfer their allocations.
        let (days, months): (*mut c_void, *mut c_void) = match (kind, info.is_null()) {
            (Kind::Wide, true) => (time::_W_Getdays().cast(), time::_W_Getmonths().cast()),
            (Kind::Wide, false) => (
                _wcsdup(locale::locinfo_wdays(info)).cast(),
                _wcsdup(locale::locinfo_wmonths(info)).cast(),
            ),
            (_, true) => (
                legacy::names(kind, time::_Getdays(), page),
                legacy::names(kind, time::_Getmonths(), page),
            ),
            (_, false) => (
                legacy::names(kind, _strdup(locale::locinfo_days(info)), page),
                legacy::names(kind, _strdup(locale::locinfo_months(info)), page),
            ),
        };
        write_field(this, offset_of!(TimeGet, days), days);
        write_field(this, offset_of!(TimeGet, months), months);
        // MSVC supplies this table independently of the selected LC_TIME.
        let ampm: *mut c_void = if kind == Kind::Char {
            _strdup(c":AM:am:PM:pm".as_ptr().cast()).cast()
        } else {
            _wcsdup(crate::strings::to_wide_z(":AM:am:PM:pm").as_ptr()).cast()
        };
        write_field(this, offset_of!(TimeGet, ampm), ampm);
        let ok = !days.is_null() && !months.is_null() && !ampm.is_null();
        if !ok {
            tidy(this);
        }
        ok
    }

    unsafe fn construct(self, this: *mut TimeGet, info: *const u8, refs: usize) -> *mut TimeGet {
        let old = matches!(self.abi, Abi::Old(_));
        if this.is_null() {
            return null_mut();
        }
        if old {
            locale::legacy::facet100_ctor(this.cast(), refs);
        } else {
            facet_ctor(this.cast(), refs);
        }
        write_field(this, 0, self.slots.as_ptr());
        if !self.init(this, info) {
            if old {
                locale::legacy::facet100_dtor(this.cast());
            } else {
                facet_dtor(this.cast());
            }
            return null_mut();
        }
        this
    }

    unsafe fn named(self, this: *mut TimeGet, name: *const c_char, refs: usize) -> *mut TimeGet {
        if this.is_null() || name.is_null() {
            return null_mut();
        }
        let mut storage = MaybeUninit::<Locinfo>::uninit();
        let info = locale::locinfo_from(storage.as_mut_ptr().cast(), name);
        if info.is_null() {
            return null_mut();
        }
        let result = self.construct(this, info, refs);
        locale::locinfo_destroy(info);
        result
    }

    unsafe fn getcat(self, out: *mut *const Facet, loc: *const c_void) -> usize {
        if !out.is_null() && out.read_unaligned().is_null() {
            let bytes = match self.abi {
                Abi::Old(_) => size_of::<legacy::TimeGet100>(),
                Abi::V110 | Abi::Modern => size_of::<TimeGet>(),
            };
            let obj = heap::calloc(1, bytes).cast::<TimeGet>();
            if !obj.is_null() {
                let result = if loc.is_null() {
                    self.construct(obj, null(), 0)
                } else {
                    let name = match self.abi {
                        Abi::Modern => locale::locale_name(loc.cast()),
                        Abi::V110 => locale::locale_name(&locale::legacy::as_140(loc.cast())),
                        Abi::Old(old) => old.locale_name(loc.cast()),
                    };
                    self.named(obj, name, 0)
                };
                if result.is_null() {
                    heap::free(obj.cast());
                } else {
                    out.write_unaligned(obj.cast());
                }
            }
        }
        5 // LC_TIME
    }
}

// The explicit instantiation in all three VC11+ classes has a wchar_t tag.
pub(in crate::misc) unsafe extern "win64" fn getvals_wide(
    this: *mut TimeGet,
    _tag: u16,
    info: *const u8,
) {
    wide::VARIANT.values(this, info, Kind::Wide);
}

pub(in crate::misc) unsafe extern "win64" fn tidy(this: *mut TimeGet) {
    if !this.is_null() {
        for offset in [
            offset_of!(TimeGet, days),
            offset_of!(TimeGet, months),
            offset_of!(TimeGet, ampm),
        ] {
            let p = read_field(this, offset);
            write_field(this, offset, null_mut::<c_void>());
            heap::free(p);
        }
    }
}

pub(in crate::misc) unsafe extern "win64" fn dtor(this: *mut TimeGet) {
    tidy(this);
    facet_dtor(this.cast());
}

unsafe extern "win64" fn vector_dtor(this: *mut TimeGet, flags: u32) -> *mut TimeGet {
    deleting_dtor(this, flags, |p| dtor(p))
}

pub(in crate::misc) unsafe extern "win64" fn do_date_order(this: *const TimeGet) -> i32 {
    if this.is_null() {
        0
    } else {
        read_field(this, offset_of!(TimeGet, order))
    }
}

unsafe fn target(this: *const TimeGet, slot: usize) -> *const () {
    if !this.is_null() {
        let table: *const Ptr = read_field(this, 0);
        if !table.is_null() {
            return table.add(slot).read_unaligned().0;
        }
    }
    null()
}

pub(in crate::misc) unsafe extern "win64" fn date_order(this: *const TimeGet) -> i32 {
    invoke_order(this, ORDER, do_date_order)
}

unsafe fn invoke_order(
    this: *const TimeGet,
    slot: usize,
    base: unsafe extern "win64" fn(*const TimeGet) -> i32,
) -> i32 {
    let f = target(this, slot);
    if !f.is_null() && f != base as *const () {
        crate::call_guest8(f as usize, this as u64, 0, 0, 0, 0, 0, 0, 0) as i32
    } else {
        base(this)
    }
}

// A parser owns just its iterators. ios_base, iostate and tm always remain
// guest pointers. In particular, a virtual do_get override can update tm or
// iostate before a subsequent field is parsed.
// Guest streambuf, time_get and ctype virtuals can install a new locale.
// Keep the source locale alive as long as its cached facet can be called.
enum ParserLocale {
    Current(HeldLocale),
    Early(HeldEarlyLocale),
}

struct Parser {
    variant: Variant,
    this: *const TimeGet,
    current: Iter,
    end: Iter,
    ios: *const BasicIos,
    state: *mut i32,
    tm: *mut Tm,
    locale: ParserLocale,
    facet: *const c_void,
}

impl Parser {
    unsafe fn run(
        variant: Variant,
        this: *const TimeGet,
        out: *mut Iter,
        first: *const Iter,
        last: *const Iter,
        ios: *const BasicIos,
        state: *mut i32,
        tm: *mut Tm,
        op: impl FnOnce(&mut Self),
    ) -> *mut Iter {
        let current = Iter::load(first, variant.kind);
        if out.is_null()
            || this.is_null()
            || first.is_null()
            || last.is_null()
            || state.is_null()
            || tm.is_null()
        {
            if !state.is_null() {
                state.write_unaligned(state.read_unaligned() | FAIL);
            }
            if !out.is_null() {
                out.write_unaligned(current);
            }
            return out;
        }
        let mut p = Self {
            variant,
            this,
            current,
            end: Iter::load(last, variant.kind),
            ios,
            state,
            tm,
            locale: match variant.abi {
                Abi::Old(old) => ParserLocale::Early(HeldEarlyLocale::from_ios(old as u32, ios)),
                abi => ParserLocale::Current(HeldLocale::from_ios(ios, matches!(abi, Abi::V110))),
            },
            facet: null(),
        };
        op(&mut p);
        out.write_unaligned(p.current);
        out
    }

    unsafe fn mark(&self, mask: i32) {
        self.state
            .write_unaligned(self.state.read_unaligned() | mask);
    }

    unsafe fn failed(&self) -> bool {
        self.state.read_unaligned() & (FAIL | BAD) != 0
    }

    unsafe fn set(&self, offset: usize, value: i32) {
        write_field(self.tm, offset, value);
    }

    unsafe fn peek(&mut self) -> Option<u16> {
        self.variant.peek(&mut self.current, &mut self.end)
    }

    unsafe fn advance(&mut self) {
        self.variant.advance(&mut self.current);
    }

    unsafe fn eof(&mut self) {
        if self.peek().is_none() {
            self.mark(EOF);
        }
    }

    // Resolve lazily, so a guest override may use its own stream facets.
    unsafe fn ctype(&mut self) -> *const c_void {
        if self.facet.is_null() {
            self.facet = match &self.locale {
                ParserLocale::Early(held) => {
                    let loc = held.view();
                    if self.variant.kind == Kind::Char {
                        ctype::legacy::use_char_facet(loc.old, loc.raw).cast()
                    } else {
                        ctype::legacy::use_wide_facet(
                            loc.old,
                            loc.raw,
                            self.variant.kind == Kind::Short,
                        )
                        .cast()
                    }
                }
                ParserLocale::Current(held) => {
                    if self.variant.kind == Kind::Char {
                        ctype::use_char_facet(&held.words).cast()
                    } else {
                        ctype::use_wide_facet(&held.words, self.variant.kind == Kind::Short).cast()
                    }
                }
            };
            if self.facet.is_null() {
                self.mark(FAIL | BAD);
            }
        }
        self.facet
    }

    unsafe fn is(&mut self, mask: u16, ch: u16) -> bool {
        let f = self.ctype();
        match (self.variant.abi, self.variant.kind) {
            (_, Kind::Char) => ctype::char_is_ch(f.cast(), mask, ch as u8) != 0,
            (Abi::Old(_), _) => ctype::legacy::wide_is_ch(f.cast(), mask, ch) != 0,
            _ => ctype::wide_is_ch(f.cast(), mask, ch) != 0,
        }
    }

    unsafe fn lower(&mut self, ch: u16) -> u16 {
        let f = self.ctype();
        match (self.variant.abi, self.variant.kind) {
            (Abi::Old(_), Kind::Char) => ctype::legacy::char_tolower_ch(f.cast(), ch as u8) as u16,
            (Abi::Old(_), _) => ctype::legacy::wide_tolower_ch(f.cast(), ch),
            (_, Kind::Char) => ctype::char_tolower_ch(f.cast(), ch as u8) as u16,
            _ => ctype::wide_tolower_ch(f.cast(), ch),
        }
    }

    unsafe fn narrow(&mut self, ch: u16) -> u8 {
        let f = self.ctype();
        match (self.variant.abi, self.variant.kind) {
            (Abi::Old(old), Kind::Char) => {
                ctype::legacy::char_narrow_ch(old, f.cast(), ch as u8, 0)
            }
            (Abi::Old(old), _) => ctype::legacy::wide_narrow_ch(old, f.cast(), ch, 0),
            (_, Kind::Char) => ctype::char_narrow_ch(f.cast(), ch as u8, 0),
            _ => ctype::wide_narrow_ch(f.cast(), ch, 0),
        }
    }

    unsafe fn skip_ws(&mut self) {
        while let Some(ch) = self.peek() {
            if !self.is(0x08, ch) {
                break;
            }
            self.advance();
        }
    }

    unsafe fn literal(&mut self, expected: u16) {
        if self.peek() == Some(expected) {
            self.advance();
        } else {
            self.mark(FAIL);
        }
    }

    unsafe fn number_with_width(&mut self, lo: i32, hi: i32) -> Option<(i32, usize)> {
        let facet = if matches!(self.variant.abi, Abi::Old(_)) {
            null()
        } else {
            let facet = self.ctype();
            if facet.is_null() {
                return None;
            }
            facet
        };
        let (n, state) = self
            .variant
            .getint(&mut self.current, &mut self.end, lo, hi, facet);
        self.mark(state);
        n
    }

    unsafe fn number(&mut self, lo: i32, hi: i32) -> Option<i32> {
        self.number_with_width(lo, hi).map(|(n, _)| n)
    }

    unsafe fn numeric(&mut self, offset: usize, lo: i32, hi: i32, adjustment: i32) {
        if let Some(n) = self.number(lo, hi) {
            self.set(offset, n + adjustment);
        }
    }

    unsafe fn year(&mut self) {
        if matches!(self.variant.abi, Abi::Modern) {
            if let Some((n, digits)) = self.number_with_width(0, 9999) {
                let year = if digits > 2 {
                    n - 1900
                } else if n < 69 {
                    n + 100
                } else {
                    n
                };
                self.set(offset_of!(Tm, tm_year), year);
            }
            return;
        }
        // Older libraries accept tm_year directly or calendar years
        // from 1900 to 2035. The separate %y format has a 69 pivot.
        if let Some(n) = self.number(0, 2035) {
            match n {
                0..=135 => self.set(offset_of!(Tm, tm_year), n),
                1900..=2035 => self.set(offset_of!(Tm, tm_year), n - 1900),
                _ => self.mark(FAIL),
            }
        }
    }

    unsafe fn time(&mut self) {
        self.numeric(offset_of!(Tm, tm_hour), 0, 23, 0);
        for field in [offset_of!(Tm, tm_min), offset_of!(Tm, tm_sec)] {
            if self.failed() {
                break;
            }
            if self.peek().map(|ch| self.narrow(ch)) != Some(b':') {
                self.mark(FAIL);
                break;
            }
            self.advance();
            let leap_second =
                field == offset_of!(Tm, tm_sec) && matches!(self.variant.abi, Abi::Modern);
            self.numeric(field, 0, if leap_second { 60 } else { 59 }, 0);
        }
    }

    unsafe fn date(&mut self) {
        let order = match self.variant.abi {
            Abi::V110 | Abi::Modern => date_order(self.this),
            Abi::Old(_) => legacy::old_date_order(self.this),
        };
        let modern = matches!(self.variant.abi, Abi::Modern);
        let mut fields = match order {
            0 | 2 => b"mdy",
            1 => b"dmy",
            3 => b"ymd",
            4 => b"ydm",
            _ => {
                self.mark(FAIL);
                return;
            }
        };
        for i in 0..fields.len() {
            if i != 0 {
                self.skip_ws();
                let separator = self.peek().map(|ch| self.narrow(ch));
                if matches!(separator, Some(b'/' | b':')) || (separator == Some(b',') && modern) {
                    self.advance();
                }
                self.skip_ws();
            }
            let Some(ch) = self.peek() else {
                self.mark(FAIL);
                break;
            };
            let numeric = (!modern && fields[i] != b'm') || self.is(0x04, ch);
            if modern && !numeric {
                // xloctime::do_get_date lets the position of a month
                // name disambiguate dates, even under a numeric locale
                // order that would place the month elsewhere.
                if i == 0 {
                    fields = b"mdy";
                } else if i == 1 && fields == b"ydm" {
                    fields = b"ymd";
                } else if fields[i] != b'm' {
                    self.mark(FAIL);
                    break;
                }
            }
            match fields[i] {
                b'd' => self.numeric(offset_of!(Tm, tm_mday), 1, 31, 0),
                b'm' if numeric => self.numeric(offset_of!(Tm, tm_mon), 1, 12, -1),
                b'm' => self.dispatch(MONTH, 0, 0),
                _ => self.dispatch(YEAR, 0, 0),
            }
            if self.failed() {
                break;
            }
        }
    }

    // _Getdays and _Getmonths contain colon-separated short/long pairs.
    // Keep possible continuations until a complete name is unambiguous.
    // With single-pass iterators a partial continuation cannot be rewound.
    unsafe fn name(&mut self, month: bool) {
        let (src, dst, count) = if month {
            (offset_of!(TimeGet, months), offset_of!(Tm, tm_mon), 24)
        } else {
            (offset_of!(TimeGet, days), offset_of!(Tm, tm_wday), 14)
        };
        if let Some(index) = self.match_name(src, count) {
            self.set(dst, index as i32);
        } else {
            self.mark(FAIL);
        }
    }

    unsafe fn match_name(&mut self, src: usize, count: usize) -> Option<usize> {
        let table: *const c_void = read_field(self.this, src);
        if table.is_null() {
            return None;
        }
        let units: Vec<u16> = if self.variant.kind == Kind::Char {
            read_ansi_bytes_z(table.cast(), DEFAULT_MAX_STR_LEN)
                .into_iter()
                .map(u16::from)
                .collect()
        } else {
            read_wide_units_z(table.cast(), DEFAULT_MAX_STR_LEN)
        };
        let mut candidates: Vec<_> = units
            .split(|&c| c == b':' as u16)
            .skip(1)
            .take(count)
            .enumerate()
            .filter(|(_, s)| !s.is_empty())
            .collect();
        let mut matched = None;
        let mut pos = 0;
        while let Some(ch) = self.peek() {
            let folded = self.lower(ch);
            candidates.retain(|(_, s)| s.get(pos).is_some_and(|&c| self.lower(c) == folded));
            if candidates.is_empty() {
                break;
            }
            self.advance();
            pos += 1;
            matched = candidates
                .iter()
                .find(|(_, s)| s.len() == pos)
                .map(|(i, _)| *i / 2);
            if candidates.iter().all(|(_, s)| s.len() == pos) {
                break;
            }
        }
        matched
    }

    unsafe fn meridiem(&mut self) {
        if !matches!(self.variant.abi, Abi::Old(_)) {
            match self.match_name(offset_of!(TimeGet, ampm), 4) {
                Some(0) => (),
                Some(1) => {
                    let hour: i32 = read_field(self.tm, offset_of!(Tm, tm_hour));
                    self.set(offset_of!(Tm, tm_hour), hour.wrapping_add(12));
                }
                _ => self.mark(FAIL),
            }
            return;
        }
        let pm = match self.peek().map(|c| self.lower(c)) {
            Some(c) if c == b'p' as u16 => true,
            Some(c) if c == b'a' as u16 => false,
            _ => {
                self.mark(FAIL);
                return;
            }
        };
        self.advance();
        if self.peek().map(|c| self.lower(c)) != Some(b'm' as u16) {
            self.mark(FAIL);
            return;
        }
        self.advance();
        let hour: i32 = read_field(self.tm, offset_of!(Tm, tm_hour));
        self.set(
            offset_of!(Tm, tm_hour),
            hour.rem_euclid(12) + if pm { 12 } else { 0 },
        );
    }

    unsafe fn field(&mut self, fmt: u8) {
        let modern = matches!(self.variant.abi, Abi::Modern);
        if modern {
            self.state.write_unaligned(0);
        }
        match fmt {
            b'a' | b'A' => self.dispatch(WEEKDAY, 0, 0),
            b'b' | b'B' | b'h' => self.dispatch(MONTH, 0, 0),
            b'c' => self.template(b"%b %d %H : %M : %S %Y"),
            b'C' => {
                if let Some(n) = self.number(0, 99) {
                    self.set(offset_of!(Tm, tm_year), n * 100 - 1900);
                }
            }
            b'd' | b'e' => {
                if !modern && fmt == b'e' {
                    self.skip_ws();
                }
                self.numeric(offset_of!(Tm, tm_mday), 1, 31, 0);
            }
            b'D' => self.template(b"%m / %d / %y"),
            b'F' => self.template(b"%Y-%m-%d"),
            b'H' => self.numeric(offset_of!(Tm, tm_hour), 0, 23, 0),
            // MSVC stores 12 as midnight and a one-based %j in tm_yday.
            b'I' => {
                if let Some(n) = self.number(1, 12) {
                    self.set(offset_of!(Tm, tm_hour), n % 12);
                }
            }
            b'j' => self.numeric(offset_of!(Tm, tm_yday), 1, 366, 0),
            b'm' => self.numeric(offset_of!(Tm, tm_mon), 1, 12, -1),
            b'M' => self.numeric(offset_of!(Tm, tm_min), 0, 59, 0),
            b'n' | b't' if modern => self.template(b" "),
            b'n' | b't' => self.skip_ws(),
            b'p' => self.meridiem(),
            b'r' => self.template(b"%I : %M : %S %p"),
            b'R' => self.template(b"%H : %M"),
            b'S' => self.numeric(offset_of!(Tm, tm_sec), 0, if modern { 60 } else { 59 }, 0),
            b'T' | b'X' => self.template(b"%H : %M : %S"),
            b'u' => {
                if let Some(n) = self.number(1, 7) {
                    self.set(offset_of!(Tm, tm_wday), n % 7);
                }
            }
            b'U' | b'W' if modern => self.numeric(offset_of!(Tm, tm_yday), 0, 53, 0),
            b'w' => self.numeric(offset_of!(Tm, tm_wday), 0, 6, 0),
            b'x' if modern => self.template(b"%d / %m / %y"),
            b'x' => self.dispatch(DATE, 0, 0),
            b'y' => {
                if let Some(n) = self.number(0, 99) {
                    self.set(offset_of!(Tm, tm_year), if n < 69 { n + 100 } else { n });
                }
            }
            b'Y' if modern => self.numeric(offset_of!(Tm, tm_year), 0, 9999, -1900),
            b'Y' => self.dispatch(YEAR, 0, 0),
            b'%' => self.literal(b'%' as u16),
            _ => self.mark(FAIL),
        }
    }

    // _Getfmt receives a narrow, NUL-terminated template even for wchar_t.
    // Literal characters are compared against the narrowed input. Only ASCII
    // space skips whitespace, and a percent consumes exactly one specifier.
    unsafe fn template(&mut self, fmt: &[u8]) {
        let mut fmt = fmt.iter().copied();
        let modern = matches!(self.variant.abi, Abi::Modern);
        while let Some(code) = fmt.next() {
            if self.failed() {
                break;
            }
            if !modern && code == b' ' {
                self.skip_ws();
                continue;
            }
            let Some(input) = self.peek() else {
                self.mark(FAIL);
                break;
            };
            match code {
                b'%' => {
                    let Some(field) = fmt.next() else {
                        self.mark(FAIL);
                        break;
                    };
                    self.dispatch(FIELD, field, 0);
                }
                b' ' => self.skip_ws(),
                _ if modern => {
                    if self.narrow(input) == code {
                        self.advance();
                    } else {
                        self.mark(FAIL);
                    }
                }
                _ => self.literal(u16::from(code)),
            }
        }
        self.eof();
    }

    // Unlike _Getfmt, the public format range consists of native characters.
    // The current STL narrows even the initial '%' through the stream locale,
    // rejects incomplete conversions, and leaves the final state to do_get.
    unsafe fn sequence(&mut self, mut fmt: impl Iterator<Item = u16>) {
        let modern = matches!(self.variant.abi, Abi::Modern);
        while let Some(ch) = fmt.next() {
            if self.failed() || (modern && self.state.read_unaligned() != 0) {
                break;
            }
            if !modern && self.is(0x08, ch) {
                self.skip_ws();
                continue;
            }
            let Some(input) = self.peek() else {
                self.mark(FAIL | EOF);
                break;
            };
            let percent = if modern {
                self.narrow(ch) == b'%'
            } else {
                ch == b'%' as u16
            };
            if !percent {
                if !modern {
                    self.literal(ch);
                } else if self.is(0x08, ch) {
                    self.skip_ws();
                } else if self.lower(input) == self.lower(ch) {
                    self.advance();
                } else {
                    self.mark(FAIL);
                }
                continue;
            }
            let Some(code) = fmt.next() else {
                if modern {
                    self.mark(FAIL);
                } else {
                    self.literal(ch);
                }
                break;
            };
            if !modern && code == b'%' as u16 {
                self.literal(code);
                continue;
            }
            let mut field = self.narrow(code);
            let mut modifier = 0;
            if matches!(field, b'E' | b'O') || (modern && matches!(field, b'Q' | b'#')) {
                modifier = field;
                let Some(code) = fmt.next() else {
                    self.mark(FAIL);
                    break;
                };
                field = self.narrow(code);
            }
            self.dispatch(FIELD, field, modifier);
        }
        if !modern {
            self.eof();
        }
    }

    unsafe fn format_range<T: Copy + Into<u16>>(&mut self, start: *const T, end: *const T) {
        if matches!(self.variant.abi, Abi::Modern) {
            self.state.write_unaligned(0);
        }
        let bytes = (end as usize).checked_sub(start as usize);
        let Some(bytes) = bytes.filter(|n| *n <= isize::MAX as usize && *n % size_of::<T>() == 0)
        else {
            self.mark(FAIL);
            return;
        };
        if start.is_null() && bytes != 0 {
            self.mark(FAIL);
            return;
        }
        self.sequence((0..bytes / size_of::<T>()).map(|i| start.add(i).read_unaligned().into()));
    }

    unsafe fn native(&mut self, slot: usize, fmt: u8) {
        match slot {
            TIME => self.time(),
            DATE => self.date(),
            // Name-only methods signal a mismatch but leave eofbit to
            // the enclosing formatted extraction, if any.
            WEEKDAY | MONTH => return self.name(slot == MONTH),
            YEAR => self.year(),
            FIELD => self.field(fmt),
            _ => self.mark(FAIL),
        }
        self.eof();
    }

    unsafe fn dispatch(&mut self, slot: usize, fmt: u8, modifier: u8) {
        let index = self.variant.index(slot);
        let Some(expected) = self.variant.slots.get(index) else {
            self.mark(FAIL | BAD);
            return;
        };
        let f = target(self.this, index);
        if f == expected.0 {
            self.native(slot, fmt);
            return;
        }
        if f.is_null() {
            self.mark(FAIL | BAD);
            return;
        }
        // The guest owns its by-value argument copies and can change the
        // returned iterator independently of them. Pass the ninth argument
        // explicitly instead of inheriting the caller's stack slot.
        let mut result = self.current;
        let mut first = self.current;
        let mut last = self.end;
        let args = [
            self.this as u64,
            &raw mut result as u64,
            &raw mut first as u64,
            &raw mut last as u64,
            self.ios as u64,
            self.state as u64,
            self.tm as u64,
            fmt as u64,
            modifier as u64,
        ];
        let returned = if slot == FIELD {
            crate::call_guest9(f as usize, args)
        } else {
            Some(crate::call_guest8(
                f as usize, args[0], args[1], args[2], args[3], args[4], args[5], args[6], args[7],
            ))
        };
        if returned == Some(args[1]) {
            self.current = result;
        } else {
            self.mark(FAIL | BAD);
        }
    }
}

// The five stream operations have exactly the same seven argument ABI.
// Public wrappers dispatch through the object's vtable. A direct do_* call
// is the nonvirtual base implementation, including for derived objects.
macro_rules! stream_method {
    ($public:ident, $virtual:ident, $slot:ident) => {
        pub(in crate::misc) unsafe extern "win64" fn $public(
            this: *const TimeGet,
            out: *mut Iter,
            first: *const Iter,
            last: *const Iter,
            ios: *const BasicIos,
            state: *mut i32,
            tm: *mut Tm,
        ) -> *mut Iter {
            Parser::run(VARIANT, this, out, first, last, ios, state, tm, |p| {
                p.dispatch($slot, 0, 0)
            })
        }

        pub(in crate::misc) unsafe extern "win64" fn $virtual(
            this: *const TimeGet,
            out: *mut Iter,
            first: *const Iter,
            last: *const Iter,
            ios: *const BasicIos,
            state: *mut i32,
            tm: *mut Tm,
        ) -> *mut Iter {
            Parser::run(VARIANT, this, out, first, last, ios, state, tm, |p| {
                p.native($slot, 0)
            })
        }
    };
}

macro_rules! common_methods {
    () => {
        pub(in crate::misc) unsafe extern "win64" fn init(this: *mut TimeGet, info: *const u8) {
            VARIANT.init(this, info);
        }
        pub(in crate::misc) unsafe extern "win64" fn ctor_locinfo(
            this: *mut TimeGet,
            info: *const u8,
            refs: usize,
        ) -> *mut TimeGet {
            VARIANT.construct(this, info, refs)
        }
        pub(in crate::misc) unsafe extern "win64" fn ctor_name(
            this: *mut TimeGet,
            name: *const c_char,
            refs: usize,
        ) -> *mut TimeGet {
            VARIANT.named(this, name, refs)
        }
        pub(in crate::misc) unsafe extern "win64" fn ctor_refs(
            this: *mut TimeGet,
            refs: usize,
        ) -> *mut TimeGet {
            ctor_name(this, c"C".as_ptr(), refs)
        }
        pub(in crate::misc) unsafe extern "win64" fn ctor(this: *mut TimeGet) -> *mut TimeGet {
            ctor_refs(this, 0)
        }

        stream_method!(get_time, do_get_time, TIME);
        stream_method!(get_date, do_get_date, DATE);
        stream_method!(get_monthname, do_get_monthname, MONTH);
        stream_method!(get_weekday, do_get_weekday, WEEKDAY);
        stream_method!(get_year, do_get_year, YEAR);
    };
}

macro_rules! format_methods {
    ($unit:ty) => {
        pub(in crate::misc) unsafe extern "win64" fn get(
            this: *const TimeGet,
            out: *mut Iter,
            first: *const Iter,
            last: *const Iter,
            ios: *const BasicIos,
            state: *mut i32,
            tm: *mut Tm,
            fmt: u8,
            modifier: u8,
        ) -> *mut Iter {
            Parser::run(VARIANT, this, out, first, last, ios, state, tm, |p| {
                p.dispatch(FIELD, fmt, modifier)
            })
        }

        pub(in crate::misc) unsafe extern "win64" fn do_get(
            this: *const TimeGet,
            out: *mut Iter,
            first: *const Iter,
            last: *const Iter,
            ios: *const BasicIos,
            state: *mut i32,
            tm: *mut Tm,
            fmt: u8,
            _modifier: u8,
        ) -> *mut Iter {
            Parser::run(VARIANT, this, out, first, last, ios, state, tm, |p| {
                p.native(FIELD, fmt)
            })
        }

        // _Getfmt takes a narrow template even for wchar_t.
        pub(in crate::misc) unsafe extern "win64" fn getfmt(
            this: *const TimeGet,
            out: *mut Iter,
            first: *const Iter,
            last: *const Iter,
            ios: *const BasicIos,
            state: *mut i32,
            tm: *mut Tm,
            fmt: *const u8,
        ) -> *mut Iter {
            Parser::run(VARIANT, this, out, first, last, ios, state, tm, |p| {
                if fmt.is_null() {
                    p.mark(FAIL);
                } else {
                    p.template(&read_ansi_bytes_z(fmt, DEFAULT_MAX_STR_LEN));
                }
            })
        }

        pub(in crate::misc) unsafe extern "win64" fn get_fmt(
            this: *const TimeGet,
            out: *mut Iter,
            first: *const Iter,
            last: *const Iter,
            ios: *const BasicIos,
            state: *mut i32,
            tm: *mut Tm,
            start: *const $unit,
            end: *const $unit,
        ) -> *mut Iter {
            Parser::run(VARIANT, this, out, first, last, ios, state, tm, |p| {
                p.format_range(start, end)
            })
        }
    };
}

macro_rules! specialization {
    ($module:ident, $unit:ty, $kind:ident, $name:ident, $abi:expr, $getcat:ident, $delete:ident, $order:ident) => {
        pub(in crate::misc) mod $module {
            use super::*;

            pub(in crate::misc) static VTABLE: Table<10, 3> = Table::new(
                &raw const VTABLE,
                [$name, b".?AUtime_base@std@@", b".?AVfacet@locale@std@@"],
                [
                    Ptr($delete as *const ()),
                    Ptr(facet_incref as *const ()),
                    Ptr(facet_decref as *const ()),
                    Ptr($order as *const ()),
                    Ptr(do_get_time as *const ()),
                    Ptr(do_get_date as *const ()),
                    Ptr(do_get_weekday as *const ()),
                    Ptr(do_get_monthname as *const ()),
                    Ptr(do_get_year as *const ()),
                    Ptr(do_get as *const ()),
                ],
            );
            pub(super) const VARIANT: Variant = Variant {
                kind: Kind::$kind,
                abi: $abi,
                slots: &VTABLE.slots,
            };

            common_methods!();
            format_methods!($unit);

            pub(in crate::misc) unsafe extern "win64" fn getint(
                _this: *const TimeGet,
                first: *mut Iter,
                end: *mut Iter,
                lo: i32,
                hi: i32,
                dst: *mut i32,
                facet: *const c_void,
            ) -> i32 {
                VARIANT.getint_ref(first, end, lo, hi, dst, facet)
            }
        }

        pub(in crate::misc) unsafe extern "win64" fn $getcat(
            out: *mut *const Facet,
            loc: *const c_void,
        ) -> usize {
            $module::VARIANT.getcat(out, loc)
        }
    };
}

specialization!(
    narrow,
    u8,
    Char,
    CHAR_NAME,
    Abi::Modern,
    char_getcat,
    vector_dtor,
    do_date_order
);
specialization!(
    wide,
    u16,
    Wide,
    WIDE_NAME,
    Abi::Modern,
    wide_getcat,
    vector_dtor,
    do_date_order
);

specialization!(
    short,
    u16,
    Short,
    SHORT_NAME,
    Abi::Modern,
    short_getcat,
    vector_dtor,
    do_date_order
);

pub(in crate::misc) mod base;
pub(in crate::misc) mod legacy;

pub(super) fn register_static_vtables() {
    base::register();
    legacy::register_static_vtables();
    for table in [&narrow::VTABLE, &wide::VTABLE, &short::VTABLE] {
        super::rtti::register_slots(&table.slots);
    }
}

#[cfg(test)]
mod tests {
    use super::super::BasicStreambuf;
    use super::*;
    use std::mem::transmute;

    type GetPart = unsafe extern "win64" fn(
        *const TimeGet,
        *mut Iter,
        *const Iter,
        *const Iter,
        *const BasicIos,
        *mut i32,
        *mut Tm,
    ) -> *mut Iter;
    type GetField = unsafe extern "win64" fn(
        *const TimeGet,
        *mut Iter,
        *const Iter,
        *const Iter,
        *const BasicIos,
        *mut i32,
        *mut Tm,
        u8,
        u8,
    ) -> *mut Iter;
    type GetRange<T> = unsafe extern "win64" fn(
        *const TimeGet,
        *mut Iter,
        *const Iter,
        *const Iter,
        *const BasicIos,
        *mut i32,
        *mut Tm,
        *const T,
        *const T,
    ) -> *mut Iter;

    // Rust can emit separate addresses for the same function in different
    // codegen units. Exercise the typed export in each DLL independently.
    const MODERN_EXPORTS: [&[crate::Export]; 2] = [
        super::super::EXTRA_EXPORTS,
        crate::misc::msvcp_win::EXTRA_EXPORTS,
    ];

    struct Call {
        out: *mut Iter,
        first: *const Iter,
        last: *const Iter,
        ios: *const BasicIos,
        state: *mut i32,
        tm: *mut Tm,
    }

    impl Call {
        unsafe fn part(self, f: GetPart, obj: *const TimeGet) -> *mut Iter {
            f(
                obj, self.out, self.first, self.last, self.ios, self.state, self.tm,
            )
        }
        unsafe fn field(
            self,
            f: GetField,
            obj: *const TimeGet,
            fmt: u8,
            modifier: u8,
        ) -> *mut Iter {
            f(
                obj, self.out, self.first, self.last, self.ios, self.state, self.tm, fmt, modifier,
            )
        }
        unsafe fn range<T>(
            self,
            f: GetRange<T>,
            obj: *const TimeGet,
            fmt: *const T,
            end: *const T,
        ) -> *mut Iter {
            f(
                obj, self.out, self.first, self.last, self.ios, self.state, self.tm, fmt, end,
            )
        }
    }

    // Real streambuf pointer-to-pointer get area, linearly addressed using
    // deliberately odd storage for the input, stream, iterators, state and tm.
    unsafe fn sample(
        kind: Kind,
        text: &str,
        run: impl FnOnce(Call) -> *mut Iter,
    ) -> (Tm, i32, i32, Option<u16>) {
        sample_version(kind, None, text, run)
    }

    unsafe fn sample_version(
        kind: Kind,
        old: Option<Old>,
        text: &str,
        run: impl FnOnce(Call) -> *mut Iter,
    ) -> (Tm, i32, i32, Option<u16>) {
        let mut bytes = vec![0xffu8];
        if kind == Kind::Char {
            bytes.extend_from_slice(text.as_bytes());
        } else {
            bytes.extend(text.encode_utf16().flat_map(u16::to_le_bytes));
        }
        let mut count = ((bytes.len() - 1) / if kind == Kind::Char { 1 } else { 2 }) as i32;
        let mut next = bytes.as_mut_ptr().add(1);
        let mut storage = [0u64; 15];
        let stream = storage
            .as_mut_ptr()
            .cast::<u8>()
            .add(1)
            .cast::<BasicStreambuf>();
        let shift = if matches!(old, Some(Old::V80 | Old::V90 | Old::V100)) {
            8
        } else {
            0
        };
        write_field(
            stream,
            shift + offset_of!(BasicStreambuf, ignext),
            &raw mut next,
        );
        write_field(
            stream,
            shift + offset_of!(BasicStreambuf, igcount),
            &raw mut count,
        );
        let mut base = [0u64; 13];
        let ios = base.as_mut_ptr().cast::<u8>().add(1).cast::<BasicIos>();
        let mut iters = [0x5au8; 50];
        let first = iters.as_mut_ptr().add(1).cast::<Iter>();
        let last = first.add(1);
        let out = first.add(2);
        first.write_unaligned(Iter {
            buffer: stream.cast(),
            ..Default::default()
        });
        last.write_unaligned(Iter::default());
        let mut data = [0x5au8; 43];
        let state = data.as_mut_ptr().add(1).cast::<i32>();
        state.write_unaligned(0);
        let tm = data.as_mut_ptr().add(6).cast::<Tm>();
        tm.write_unaligned(Tm {
            tm_mon: -1,
            tm_min: -1,
            tm_year: -1,
            tm_isdst: -1,
            ..Default::default()
        });
        let returned = run(Call {
            out,
            first,
            last,
            ios,
            state,
            tm,
        });
        assert_eq!(returned, out);
        assert_eq!(first.read_unaligned().got, 0);
        assert_eq!(last.read_unaligned().got, 0);
        assert_eq!([iters[0], iters[49], data[0], data[5], data[42]], [0x5a; 5]);
        let mut result = out.read_unaligned();
        (
            tm.read_unaligned(),
            state.read_unaligned(),
            count,
            match old {
                Some(v) => result.peek_old(v, kind),
                None => result.peek(kind),
            },
        )
    }

    #[test]
    fn narrow_time_and_failed_fields_preserve_lookahead_and_unwritten_tm() {
        let (class, it) = fixture_names("D");
        for exports in MODERN_EXPORTS {
            unsafe {
                let ctor: unsafe extern "win64" fn(*mut TimeGet, usize) -> *mut TimeGet =
                    transmute(export(exports, &format!("??0{class}QEAA@_K@Z")));
                let time: GetPart = transmute(export(
                    exports,
                    &format!("?get_time@{class}QEBA?AV{it}V32@0AEAVios_base@2@AEAHPEAUtm@@@Z"),
                ));
                let mut storage = [0xa5u8; 90];
                let obj = storage.as_mut_ptr().add(1).cast::<TimeGet>();
                assert_eq!(ctor(obj, 7), obj);
                assert_eq!(read_field::<_, u32>(obj, 8), 7);
                assert_eq!(
                    read_field::<_, *const ()>(obj, 0),
                    export(exports, &format!("??_7{class}6B@"))
                );
                let read = |input| sample(Kind::Char, input, |a| a.part(time, obj));
                let (tm, state, left, next) = read("+07:12:59!");
                assert_eq!((state, left, next), (0, 1, Some(33)));
                assert_eq!(
                    (tm.tm_hour, tm.tm_min, tm.tm_sec, tm.tm_isdst),
                    (7, 12, 59, -1)
                );
                let (tm, state, left, next) = read("23:60:42");
                assert_eq!((state, left, next), (FAIL, 3, Some(58)));
                assert_eq!((tm.tm_hour, tm.tm_min), (23, -1));
                let (tm, state, left, next) = read("01:02");
                assert_eq!((state, left, next, tm.tm_min), (FAIL | EOF, 0, None, 2));
                assert_eq!(read("").1, FAIL | EOF);
                let (tm, state, left, next) = read("+0007:12:59!");
                assert_eq!(
                    (tm.tm_hour, state, left, next),
                    (0, FAIL, 9, Some(b'0' as u16))
                );
                let oversized = "9999999999999999999999999:01:02";
                let (tm, state, left, _) = read(oversized);
                assert_eq!(
                    (tm.tm_hour, state, left),
                    (0, FAIL, oversized.len() as i32 - 2)
                );
                dtor(obj);
                assert_eq!((storage[0], storage[89]), (0xa5, 0xa5));
            }
        }
    }

    #[test]
    fn wide_dates_names_and_unaligned_format_ranges() {
        let (class, it) = fixture_names("_W");
        for exports in MODERN_EXPORTS {
            unsafe {
                let ctor: unsafe extern "win64" fn(
                    *mut TimeGet,
                    *const c_char,
                    usize,
                ) -> *mut TimeGet = transmute(export(exports, &format!("??0{class}IEAA@PEBD_K@Z")));
                let date: GetPart = transmute(export(
                    exports,
                    &format!("?get_date@{class}QEBA?AV{it}V32@0AEAVios_base@2@AEAHPEAUtm@@@Z"),
                ));
                let range: GetRange<u16> = transmute(export(
                    exports,
                    &format!("?get@{class}QEBA?AV{it}V32@0AEAVios_base@2@AEAHPEAUtm@@PEB_W4@Z"),
                ));
                let mut storage = [0u64; 12];
                let obj = storage.as_mut_ptr().cast::<u8>().add(1).cast::<TimeGet>();
                assert_eq!(ctor(obj, c"C".as_ptr(), 0), obj);
                for (order, input) in [
                    (1, "29 / fEbRuArY / 2024"),
                    (2, "Feb 29 2024"),
                    (3, "2024:2:29"),
                    (4, "2024 / 29 / February"),
                    (1, "February 29, 2024"),
                    (3, "Feb, 29 : 2024"),
                    (4, "2024, February 29"),
                ] {
                    write_field(obj, offset_of!(TimeGet, order), order);
                    let (tm, state, left, _) = sample(Kind::Wide, input, |a| a.part(date, obj));
                    assert_eq!((state, left), (EOF, 0), "{input}");
                    assert_eq!((tm.tm_year, tm.tm_mon, tm.tm_mday), (124, 1, 29));
                }
                write_field(obj, offset_of!(TimeGet, order), 2i32);
                let (tm, state, left, next) =
                    sample(Kind::Wide, "Feb Feb 2024", |a| a.part(date, obj));
                assert_eq!((tm.tm_mon, tm.tm_mday), (1, 0));
                assert_eq!((state, left, next), (FAIL, 8, Some(b'F' as u16)));
                let mut format = vec![0u8];
                format.extend("%a %F %r %%".encode_utf16().flat_map(u16::to_le_bytes));
                let first = format.as_ptr().add(1).cast::<u16>();
                let end = format.as_ptr().add(format.len()).cast::<u16>();
                let (tm, state, left, next) =
                    sample(Kind::Wide, "Thu 2024-02-29 12:08:00 am %λ", |a| {
                        a.range(range, obj, first, end)
                    });
                assert_eq!((state, left, next), (0, 1, Some('λ' as u16)));
                assert_eq!(
                    (tm.tm_wday, tm.tm_year, tm.tm_mon, tm.tm_mday),
                    (4, 124, 1, 29)
                );
                assert_eq!((tm.tm_hour, tm.tm_min), (0, 8));
                let (tm, state, left, _) = sample(Kind::Wide, "Thu", |a| {
                    a.range(range, obj, first, first.cast::<u8>().add(1).cast())
                });
                assert_eq!((tm.tm_year, state, left), (-1, FAIL, 3));
                dtor(obj);
            }
        }
    }

    unsafe extern "win64" fn guest_field(
        _: u64,
        out: u64,
        first: u64,
        _: u64,
        _: u64,
        _: u64,
        value: u64,
        fmt: u64,
        modifier: u64,
    ) -> u64 {
        let mut it = (first as *const Iter).read_unaligned();
        it.advance(Kind::Char);
        (out as *mut Iter).write_unaligned(it);
        write_field(
            value as *mut Tm,
            offset_of!(Tm, tm_year),
            (modifier * 256 + fmt) as i32,
        );
        out
    }

    #[test]
    fn field_dispatch_forwards_ninth_modifier_and_qualified_method_bypasses_it() {
        let (class, it) = fixture_names("D");
        for exports in MODERN_EXPORTS {
            unsafe {
                let get: GetField = transmute(export(
                    exports,
                    &format!("?get@{class}QEBA?AV{it}V32@0AEAVios_base@2@AEAHPEAUtm@@DD@Z"),
                ));
                let range: GetRange<u8> = transmute(export(
                    exports,
                    &format!("?get@{class}QEBA?AV{it}V32@0AEAVios_base@2@AEAHPEAUtm@@PEBD4@Z"),
                ));
                let mut slots = narrow::VTABLE.slots;
                slots[FIELD] = Ptr(guest_field as *const ());
                let mut obj = MaybeUninit::<TimeGet>::uninit();
                let obj = narrow::ctor(obj.as_mut_ptr());
                write_field(obj, 0, slots.as_ptr());
                let (tm, state, left, next) =
                    sample(Kind::Char, "xy", |a| a.field(get, obj, b'Y', b'E'));
                assert_eq!((state, left, next, tm.tm_year), (0, 1, Some(121), 0x4559));
                let fmt = b"%Od";
                let (tm, state, left, _) = sample(Kind::Char, "12", |a| {
                    a.range(range, obj, fmt.as_ptr(), fmt.as_ptr().add(3))
                });
                assert_eq!((state, left, tm.tm_year), (0, 1, 0x4f64));
                for (input, expected, bits, remaining) in [
                    ("68", 168, EOF, 0),
                    ("69", 69, EOF, 0),
                    ("100", 110, 0, 1),
                    ("+", -1, EOF | FAIL, 0),
                ] {
                    let (tm, state, left, _) =
                        sample(Kind::Char, input, |a| a.field(narrow::do_get, obj, b'y', 0));
                    assert_eq!((state, tm.tm_year, left), (bits, expected, remaining));
                }
                dtor(obj);
            }
        }
    }

    unsafe extern "win64" fn release_stream_locale(
        _: u64,
        out: u64,
        first: u64,
        _: u64,
        ios: u64,
        _: u64,
        value: u64,
        _: u64,
        _: u64,
    ) -> u64 {
        let locale: *mut [usize; 2] =
            read_field(ios as *const BasicIos, offset_of!(BasicIos, ploc));
        let imp: *const Facet = read_field(locale, 8);
        let before: i32 = read_field(imp, 8);
        locale::locale_dtor(locale);
        let after: i32 = read_field(imp, 8);
        write_field(value as *mut Tm, offset_of!(Tm, tm_year), before);
        write_field(value as *mut Tm, offset_of!(Tm, tm_isdst), after);
        (out as *mut Iter).write_unaligned((first as *const Iter).read_unaligned());
        out
    }

    #[test]
    fn parse_holds_the_original_locale_until_guest_field_returns() {
        unsafe {
            let mut slots = narrow::VTABLE.slots;
            slots[FIELD] = Ptr(release_stream_locale as *const ());
            let mut obj = MaybeUninit::<TimeGet>::uninit();
            let obj = narrow::ctor(obj.as_mut_ptr());
            write_field(obj, 0, slots.as_ptr());

            // Two original owners, the fixture and the stream. The callback
            // drops the stream's reference and the parser drops its own later.
            let mut storage = [0u8; size_of::<super::super::Locimp>() + 1];
            let imp = storage.as_mut_ptr().add(1).cast::<Facet>();
            facet_ctor(imp, 2);
            let mut loc = [0usize, imp as usize];
            let (tm, state, left, _) = sample(Kind::Char, "!", |a| {
                write_field(a.ios.cast_mut(), offset_of!(BasicIos, ploc), &raw mut loc);
                a.field(narrow::get, obj, b'Y', 0)
            });
            assert_eq!((state, left, tm.tm_year, tm.tm_isdst), (0, 1, 3, 2));
            assert_eq!(loc, [0, 0]);
            assert_eq!(read_field::<_, u32>(imp, 8), 1);
            dtor(obj);
        }
    }

    #[test]
    fn modern_range_resets_iostate_and_handles_adjacent_fields_and_incomplete_formats() {
        let (class, it) = fixture_names("D");
        for exports in MODERN_EXPORTS {
            unsafe {
                let range: GetRange<u8> = transmute(export(
                    exports,
                    &format!("?get@{class}QEBA?AV{it}V32@0AEAVios_base@2@AEAHPEAUtm@@PEBD4@Z"),
                ));
                let mut storage = MaybeUninit::<TimeGet>::uninit();
                let obj = narrow::ctor(storage.as_mut_ptr());
                let parse = |text, fmt: &[u8]| {
                    sample(Kind::Char, text, |a| {
                        a.state.write_unaligned(FAIL | BAD);
                        a.range(range, obj, fmt.as_ptr(), fmt.as_ptr().add(fmt.len()))
                    })
                };
                let (tm, state, left, next) = parse("20240229112260!", b"%Y%m%d%H%M%S");
                assert_eq!((state, left, next), (0, 1, Some(33)));
                assert_eq!((tm.tm_year, tm.tm_mon, tm.tm_mday), (124, 1, 29));
                assert_eq!((tm.tm_hour, tm.tm_min, tm.tm_sec), (11, 22, 60));
                let (tm, state, left, _) = parse(" 912", b"%d%m");
                assert_eq!((state, left, tm.tm_mday, tm.tm_mon), (EOF, 0, 9, 11));
                for incomplete in ["%", "%E", "%O", "%Q", "%#"] {
                    let (tm, state, left, next) = parse(incomplete, incomplete.as_bytes());
                    assert_eq!(
                        (state, left, next),
                        (FAIL, incomplete.len() as i32, Some(b'%' as u16))
                    );
                    assert_eq!(tm.tm_year, -1);
                }
                assert_eq!(parse("", b"").1, 0);
                assert_eq!(parse("", b" ").1, FAIL | EOF);
                assert_eq!(parse("a", b"A").1, 0);
                assert_eq!(parse("a", b"AB").1, FAIL | EOF);
                // do_get already returned eofbit. Stop before the remaining fields.
                let (tm, state, left, _) = parse("2024", b"%Y%m");
                assert_eq!((state, left, tm.tm_year, tm.tm_mon), (EOF, 0, 124, -1));
                dtor(obj);
            }
        }
    }

    #[test]
    fn modern_format_narrows_the_percent_marker_and_specifier_through_ctype() {
        unsafe {
            let mut slots = ctype::CHAR_VTABLE.slots;
            slots[10] = Ptr(narrow_digit as *const ());
            let mut raw = [0u8; 49];
            let facet = raw.as_mut_ptr().add(1);
            write_field(facet, 0, slots.as_ptr());
            let mut storage = MaybeUninit::<TimeGet>::uninit();
            let obj = narrow::ctor(storage.as_mut_ptr());
            let fmt = b"@D";
            let (tm, state, left, next) = sample(Kind::Char, "xy!", |a| {
                Parser::run(
                    narrow::VARIANT,
                    obj,
                    a.out,
                    a.first,
                    a.last,
                    a.ios,
                    a.state,
                    a.tm,
                    |p| {
                        p.facet = facet.cast();
                        p.format_range(fmt.as_ptr(), fmt.as_ptr().add(fmt.len()));
                    },
                )
            });
            assert_eq!((tm.tm_min, state, left, next), (42, 0, 1, Some(33)));
            dtor(obj);
        }
    }

    #[test]
    fn category_owns_its_snapshot_and_does_not_replace_an_existing_facet() {
        let (class, _) = fixture_names("_W");
        for exports in MODERN_EXPORTS {
            unsafe {
                let cat: unsafe extern "win64" fn(*mut *const Facet, *const c_void) -> usize =
                    transmute(export(
                        exports,
                        &format!("?_Getcat@{class}SA_KPEAPEBVfacet@locale@2@PEBV42@@Z"),
                    ));
                let mut storage = [0u64; 2];
                let out = storage
                    .as_mut_ptr()
                    .cast::<u8>()
                    .add(1)
                    .cast::<*const Facet>();
                assert_eq!(cat(null_mut(), null()), 5);
                assert_eq!(cat(out, null()), 5);
                let obj = out.read_unaligned().cast_mut().cast::<TimeGet>();
                assert!(!obj.is_null());
                assert_eq!(read_field::<_, u32>(obj, 8), 0);
                assert_eq!(
                    read_field::<_, *const ()>(obj, 0),
                    export(exports, &format!("??_7{class}6B@"))
                );
                let days = read_field::<_, *mut c_void>(obj, offset_of!(TimeGet, days));
                let months = read_field::<_, *mut c_void>(obj, offset_of!(TimeGet, months));
                assert!(!days.is_null() && !months.is_null() && days != months);
                assert_eq!(cat(out, null()), 5);
                assert_eq!(obj.cast_const(), out.read_unaligned().cast());
                assert_eq!(vector_dtor(obj, 1), obj);
            }
        }
    }

    const LEGACY: [(Option<Old>, &[crate::Export]); 6] = [
        (Some(Old::V60), crate::misc::msvcp60::EXTRA_EXPORTS),
        (Some(Old::V80), crate::misc::msvcp80::EXTRA_EXPORTS),
        (Some(Old::V90), crate::misc::msvcp90::EXTRA_EXPORTS),
        (Some(Old::V100), crate::misc::msvcp100::EXTRA_EXPORTS),
        (None, crate::misc::msvcp110::EXTRA_EXPORTS),
        (None, crate::misc::msvcp120::EXTRA_EXPORTS),
    ];

    fn fixture_names(tag: &str) -> (String, String) {
        let iter = format!("?$istreambuf_iterator@{tag}U?$char_traits@{tag}@std@@");
        (
            format!("?$time_get@{tag}V{iter}@std@@@std@@"),
            format!("{iter}@2@"),
        )
    }

    fn type_tag(kind: Kind) -> &'static str {
        match kind {
            Kind::Char => "D",
            Kind::Wide => "_W",
            Kind::Short => "G",
        }
    }

    fn export(table: &[crate::Export], name: &str) -> *const () {
        let mut matches = table.iter().filter(|e| e.name == name);
        let p = matches
            .next()
            .unwrap_or_else(|| panic!("missing {name}"))
            .ptr
            .0;
        assert!(!p.is_null() && matches.next().is_none(), "{name}");
        p
    }

    #[test]
    fn legacy_time_and_date_use_each_versions_stream_and_facet_layout() {
        unsafe {
            for (old, table) in LEGACY {
                for kind in [Kind::Char, Kind::Wide, Kind::Short] {
                    if old == Some(Old::V60) && kind == Kind::Wide {
                        continue;
                    }
                    let ch = type_tag(kind);
                    let (class, it) = fixture_names(ch);
                    let ctor: unsafe extern "win64" fn(*mut TimeGet, usize) -> *mut TimeGet =
                        transmute(export(table, &format!("??0{class}QEAA@_K@Z")));
                    let date: GetPart = transmute(export(
                        table,
                        &format!("?get_date@{class}QEBA?AV{it}V32@0AEAVios_base@2@AEAHPEAUtm@@@Z"),
                    ));
                    let time: GetPart = transmute(export(
                        table,
                        &format!("?get_time@{class}QEBA?AV{it}V32@0AEAVios_base@2@AEAHPEAUtm@@@Z"),
                    ));
                    let mut bytes = [0xa5u8; 90];
                    let obj = bytes.as_mut_ptr().add(1).cast::<TimeGet>();
                    let refs = 0x1_0000_0003usize;
                    assert_eq!(ctor(obj, refs), obj);
                    assert_eq!(
                        read_field::<_, usize>(obj, 8),
                        if old.is_some() { refs } else { 3 }
                    );
                    let vptr: *const () = read_field(obj, 0);
                    assert!(!vptr.is_null());
                    if kind != Kind::Short {
                        assert_eq!(vptr, export(table, &format!("??_7{class}6B@")));
                    }
                    let n = match old {
                        None => 10,
                        Some(Old::V100) => 8,
                        _ => 7,
                    };
                    for i in 0..n {
                        assert!(!vptr.cast::<Ptr>().add(i).read_unaligned().0.is_null());
                    }
                    let order = if old.is_some() {
                        legacy::ORDER_OFFSET
                    } else {
                        offset_of!(TimeGet, order)
                    };
                    write_field(obj, order, 1i32);
                    let (tm, state, left, look) =
                        sample_version(kind, old, "29/February/2024!", |a| a.part(date, obj));
                    assert_eq!((state, left, look), (0, 1, Some(33)), "{old:?} {kind:?}");
                    assert_eq!((tm.tm_mday, tm.tm_mon, tm.tm_year), (29, 1, 124));
                    let (tm, state, left, _) =
                        sample_version(kind, old, "1:02:03", |a| a.part(time, obj));
                    assert_eq!(
                        (state, left, tm.tm_hour, tm.tm_min, tm.tm_sec),
                        (EOF, 0, 1, 2, 3)
                    );
                    let (tm, state, left, _) =
                        sample_version(kind, old, "+0007:12:59!", |a| a.part(time, obj));
                    assert_eq!(
                        (state, left, tm.tm_hour, tm.tm_min, tm.tm_sec),
                        (0, 1, 7, 12, 59)
                    );
                    let (tm, state, left, _) =
                        sample_version(kind, old, "1:99:03", |a| a.part(time, obj));
                    assert_eq!((state, left, tm.tm_min), (FAIL, 3, -1));
                    if old.is_some() {
                        legacy::old_dtor(obj);
                    } else {
                        dtor(obj);
                    }
                    let size = if old.is_some() { 48 } else { 88 };
                    assert_eq!((bytes[0], bytes[size + 1]), (0xa5, 0xa5));
                }
            }
        }
    }

    #[test]
    fn legacy_getint_updates_the_iterator_by_reference_and_consumes_overflow() {
        type GetInt = unsafe extern "win64" fn(
            *const TimeGet,
            *mut Iter,
            *mut Iter,
            i32,
            i32,
            *mut i32,
        ) -> i32;
        // Wine dlls/msvcp90/tests/ios.c test_time_get__Getint, plus signed
        // endpoints, overflow, a missing digit and a sentinel lookahead.
        let cases = [
            ("0", 0, 0, EOF, 0, 0),
            ("0000", 0, 0, EOF, 0, 0),
            ("1234", 0, 2000, EOF, 1234, 0),
            ("+016", 0, 20, EOF, 16, 0),
            ("0x12", 0, 20, 0, 0, 3),
            (" 0", 0, 0, FAIL, -1, 2),
            ("0 ", 0, 0, 0, 0, 1),
            ("-13", -50, -12, EOF, -13, 0),
            ("-2147483648", i32::MIN, i32::MAX, EOF, i32::MIN, 0),
            ("2147483648?", i32::MIN, i32::MAX, FAIL, -1, 1),
            ("+", 0, 10, FAIL | EOF, -1, 0),
            ("56!", 0, 55, FAIL, -1, 1),
        ];
        unsafe {
            for (old, table) in LEGACY.into_iter().skip(1).take(3) {
                for kind in [Kind::Char, Kind::Wide, Kind::Short] {
                    let ch = type_tag(kind);
                    let (class, it) = fixture_names(ch);
                    let getint: GetInt = transmute(export(
                        table,
                        &format!("?_Getint@{class}AEBAHAEAV{it}0HHAEAH@Z"),
                    ));
                    let ctor: unsafe extern "win64" fn(*mut TimeGet, usize) -> *mut TimeGet =
                        transmute(export(table, &format!("??0{class}QEAA@_K@Z")));
                    let mut obj = MaybeUninit::<legacy::TimeGet100>::uninit();
                    let obj = ctor(obj.as_mut_ptr().cast(), 0);
                    for (text, lo, hi, bits, value, remaining) in cases {
                        let (tm, state, left, _) = sample_version(kind, old, text, |a| {
                            a.out.write_unaligned(a.first.read_unaligned());
                            let dst = field_ptr(a.tm, offset_of!(Tm, tm_year));
                            a.state.write_unaligned(getint(
                                obj,
                                a.out,
                                a.last.cast_mut(),
                                lo,
                                hi,
                                dst,
                            ));
                            a.out
                        });
                        assert_eq!(
                            (state, tm.tm_year, left),
                            (bits, value, remaining),
                            "{old:?} {kind:?} {text}"
                        );
                    }
                    legacy::old_dtor(obj);
                }
            }
        }
    }

    #[test]
    fn explicit_wchar_getvals_owns_three_wide_tables_and_preserves_dateorder() {
        for exports in MODERN_EXPORTS.into_iter().chain([
            crate::misc::msvcp110::EXTRA_EXPORTS,
            crate::misc::msvcp120::EXTRA_EXPORTS,
        ]) {
            unsafe {
                for tag in ["D", "G", "_W"] {
                    let (class, _) = fixture_names(tag);
                    let vals: unsafe extern "win64" fn(*mut TimeGet, u16, *const u8) =
                        transmute(export(
                            exports,
                            &format!("??$_Getvals@_W@{class}IEAAX_WAEBV_Locinfo@1@@Z"),
                        ));
                    let release: unsafe extern "win64" fn(*mut TimeGet) =
                        transmute(export(exports, &format!("?_Tidy@{class}AEAAXXZ")));
                    let mut raw = [0xa5u8; 90];
                    let obj = raw.as_mut_ptr().add(1).cast::<TimeGet>();
                    let mut storage = MaybeUninit::<Locinfo>::uninit();
                    let info = locale::locinfo_from(storage.as_mut_ptr().cast(), c"C".as_ptr());
                    assert!(!info.is_null());
                    vals(obj, 0, info);
                    locale::locinfo_destroy(info);
                    let table = |offset| read_field::<_, *const u16>(obj, offset);
                    assert_eq!(&raw[..17], &[0xa5u8; 17]);
                    assert_eq!(raw[89], 0xa5);
                    assert_eq!(read_field::<_, u32>(obj, 0x28), 0xa5a5a5a5);
                    assert_eq!(read_field::<_, u32>(obj, 0x30), 1);
                    assert_eq!(read_field::<_, i32>(obj, 0x34), 1);
                    for (offset, prefix) in [
                        (0x10, ":Sun:Sunday:"),
                        (0x18, ":Jan:January:"),
                        (0x20, ":AM:am:PM:pm"),
                    ] {
                        let text = table(offset);
                        assert!(!text.is_null());
                        let units = read_wide_units_z(text, DEFAULT_MAX_STR_LEN);
                        assert!(String::from_utf16(&units).unwrap().starts_with(prefix));
                    }
                    release(obj);
                    assert!([0x10, 0x18, 0x20]
                        .into_iter()
                        .all(|offset| table(offset).is_null()));
                }
            }
        }
    }

    #[test]
    fn short_format_uses_its_own_vtable_and_v14x_fields() {
        for exports in MODERN_EXPORTS {
            unsafe {
                let (class, it) = fixture_names("G");
                let ctor: unsafe extern "win64" fn(*mut TimeGet) -> *mut TimeGet =
                    transmute(export(exports, &format!("??_F{class}QEAAXXZ")));
                let get: GetField = transmute(export(
                    exports,
                    &format!("?get@{class}QEBA?AV{it}V32@0AEAVios_base@2@AEAHPEAUtm@@DD@Z"),
                ));
                let range: GetRange<u16> = transmute(export(
                    exports,
                    &format!("?get@{class}QEBA?AV{it}V32@0AEAVios_base@2@AEAHPEAUtm@@PEBG4@Z"),
                ));
                let mut raw = [0xafu8; 90];
                let obj = raw.as_mut_ptr().add(1).cast::<TimeGet>();
                assert_eq!(ctor(obj), obj);
                let inbox = crate::misc::msvcp_win::EXTRA_EXPORTS;
                let vptr = export(inbox, &format!("??_7{class}6B@"));
                assert_eq!(read_field::<_, *const ()>(obj, 0), vptr);
                assert_ne!(vptr, wide::VTABLE.slots.as_ptr().cast());
                assert_eq!(
                    export(inbox, &format!("?id@{class}2V0locale@2@A")),
                    (&raw const locale::ID_TIME_GET_G).cast()
                );
                // get_year interprets one/two positions using the century pivot.
                // A %Y conversion instead reads a literal calendar year.
                for (text, year, full, bits, remaining) in [
                    ("00", 100, -1900, EOF, 0),
                    ("68", 168, -1832, EOF, 0),
                    ("69", 69, -1831, EOF, 0),
                    ("0068", -1832, -1832, EOF, 0),
                    ("1500", -400, -400, EOF, 0),
                    ("2080", 180, 180, EOF, 0),
                    ("10000", -900, -900, 0, 1),
                ] {
                    let (tm, state, left, _) =
                        sample(Kind::Short, text, |a| a.part(short::get_year, obj));
                    assert_eq!((tm.tm_year, state, left), (year, bits, remaining), "{text}");
                    let (tm, state, left, _) =
                        sample(Kind::Short, text, |a| a.field(get, obj, b'Y', 0));
                    assert_eq!((tm.tm_year, state, left), (full, bits, remaining), "{text}");
                }
                let fmt: Vec<u16> = "at %r %j".encode_utf16().collect();
                let (tm, state, left, next) = sample(Kind::Short, "AT 12 : 59 : 60 PM 366!", |a| {
                    a.range(range, obj, fmt.as_ptr(), fmt.as_ptr().add(fmt.len()))
                });
                assert_eq!((state, left, next), (0, 1, Some(33)));
                assert_eq!(
                    (tm.tm_hour, tm.tm_min, tm.tm_sec, tm.tm_yday),
                    (12, 59, 60, 366)
                );
                let (tm, state, left, _) =
                    sample(Kind::Short, "00:01:60", |a| a.part(short::get_time, obj));
                assert_eq!((tm.tm_sec, state, left), (60, EOF, 0));
                let (tm, state, left, _) =
                    sample(Kind::Short, "00:01:61", |a| a.part(short::get_time, obj));
                assert_eq!((tm.tm_sec, state, left), (0, EOF | FAIL, 0));
                let (tm, state, left, _) =
                    sample(Kind::Short, "Jan", |a| a.part(short::get_monthname, obj));
                assert_eq!((tm.tm_mon, state, left), (0, 0, 0));
                let (tm, state, left, _) =
                    sample(Kind::Short, "Jan", |a| a.field(get, obj, b'b', 0));
                assert_eq!((tm.tm_mon, state, left), (0, EOF, 0));
                dtor(obj);
                assert_eq!([raw[0], raw[89]], [0xaf; 2]);
            }
        }
    }

    unsafe extern "win64" fn narrow_digit(
        _: u64,
        ch: u64,
        default: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
    ) -> u64 {
        match ch as u8 {
            b'x' => b'4' as u64,
            b'y' => b'2' as u64,
            b'm' => b'-' as u64,
            b'@' => b'%' as u64,
            b'D' => b'M' as u64,
            _ => default,
        }
    }

    #[test]
    fn getint_uses_the_passed_ctype_and_vc6_has_no_this_argument() {
        type GetInt = unsafe extern "win64" fn(
            *const TimeGet,
            *mut Iter,
            *mut Iter,
            i32,
            i32,
            *mut i32,
            *const c_void,
        ) -> i32;
        type Static = unsafe extern "win64" fn(*mut Iter, *mut Iter, i32, i32, *mut i32) -> i32;
        unsafe {
            for kind in [Kind::Char, Kind::Wide, Kind::Short] {
                let tag = type_tag(kind);
                let (class, it) = fixture_names(tag);
                let sym = format!("?_Getint@{class}AEBAHAEAV{it}0HHAEAHAEBV?$ctype@{tag}@2@@Z");
                let mut slots = ctype::WIDE_VTABLE.slots;
                if kind == Kind::Char {
                    slots[..11].copy_from_slice(&ctype::CHAR_VTABLE.slots);
                }
                slots[if kind == Kind::Char { 10 } else { 14 }] = Ptr(narrow_digit as *const ());
                let mut facet = [0u8; 97];
                let f = facet.as_mut_ptr().add(1).cast::<c_void>();
                write_field(f, 0, slots.as_ptr());
                for entry in [
                    export(MODERN_EXPORTS[0], &sym),
                    export(MODERN_EXPORTS[1], &sym),
                    export(LEGACY[4].1, &sym),
                    export(LEGACY[5].1, &sym),
                ] {
                    let get: GetInt = transmute(entry);
                    for (text, lo, hi, expected, bits) in [
                        ("mxy?", -42, 42, -42, 0),
                        ("xy?", 1, 41, -1, FAIL),
                        ("m?", -9, 9, -1, FAIL),
                    ] {
                        let (tm, state, left, next) = sample(kind, text, |a| {
                            a.out.write_unaligned(a.first.read_unaligned());
                            let dst = field_ptr(a.tm, offset_of!(Tm, tm_year));
                            a.state.write_unaligned(get(
                                null(),
                                a.out,
                                a.last.cast_mut(),
                                lo,
                                hi,
                                dst,
                                f,
                            ));
                            a.out
                        });
                        assert_eq!(
                            (tm.tm_year, state, left, next),
                            (expected, bits, 1, Some(63))
                        );
                    }
                }
                if kind != Kind::Wide {
                    let cat: extern "win64" fn() -> usize =
                        transmute(export(LEGACY[0].1, &format!("?_Getcat@{class}SA_KXZ")));
                    assert_eq!(cat(), 5);
                    let get: Static = transmute(export(
                        LEGACY[0].1,
                        &format!("?_Getint@{class}CAHAEAV{it}0HHAEAH@Z"),
                    ));
                    let (tm, state, left, next) =
                        sample_version(kind, Some(Old::V60), "+23!", |a| {
                            a.out.write_unaligned(a.first.read_unaligned());
                            let dst = field_ptr(a.tm, offset_of!(Tm, tm_year));
                            a.state
                                .write_unaligned(get(a.out, a.last.cast_mut(), 1, 23, dst));
                            a.out
                        });
                    assert_eq!((tm.tm_year, state, left, next), (23, 0, 1, Some(33)));
                }
                let cat: unsafe extern "win64" fn(*mut *const Facet) -> usize = transmute(export(
                    LEGACY[1].1,
                    &format!("?_Getcat@{class}SA_KPEAPEBVfacet@locale@2@@Z"),
                ));
                let mut out = null();
                assert_eq!(cat(&mut out), 5);
                assert!(!out.is_null());
                let saved = out;
                assert_eq!(cat(&mut out), 5);
                assert_eq!(saved, out);
                legacy::old_dtor(out.cast_mut().cast());
                heap::free(out.cast_mut().cast());
            }
        }
    }
}
