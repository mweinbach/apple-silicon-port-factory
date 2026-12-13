// SPDX-License-Identifier: LGPL-2.1-or-later
// Adapted from Wine 12.0-rc2 dlls/msvcp90/{locale.c,msvcp90.h}
// copyright 2010 Piotr Caban for CodeWeavers. Calendar bounds from
// dlls/msvcrt/time.c, copyright 1996, 1998 Marcus Meissner, 1996 Jukka
// Iivonen, 1997, 2000 Uwe Bonnes, 2000 Jon Griffiths, 2004 Hans Leidekker.

//! Pre-VC14 time_put facets. VC6 omits the fill argument, VC8 prefixes
//! its iterator with an extra word, and versions through VC10 include
//! a _Cvtvec and lack virtual reference-count entries.

use super::super::super::streambuf::legacy::write_unit;
use super::super::legacy::{
    as_140, cvtvec, facet100_ctor, facet100_dtor, info_tnames, old::abi, widen_byte,
};
use super::{
    deleting_dtor, errno, facet_ctor, facet_decref, facet_dtor, facet_incref, facet_slot,
    field_ptr, heap, locale_name, locinfo_tnames, read_field, timevec_dtor, valid_time_fields,
    walk_pattern, with_locinfo, write_field, Facet, Kind, OutputIterator, Piece, Table, Timevec,
    Tm, LC_TIME, NAMES,
};
use crate::msvcrt::lctime;
use crate::Ptr;
use std::ffi::{c_char, c_void};
use std::mem::size_of;
use std::ptr::{null, null_mut, read_unaligned, write_unaligned};

const CHAR: &[u8] = b".?AV?$time_put@DV?$ostreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@";
const WIDE: &[u8] =
    b".?AV?$time_put@_WV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@";
const SHORT: &[u8] = b".?AV?$time_put@GV?$ostreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@";
const FACET: &[u8] = b".?AVfacet@locale@std@@";

macro_rules! table {
    ($table:ident, $class:ident, $method:expr) => {
        pub(in crate::misc) static $table: Table<2, 2> = Table::new(
            &raw const $table,
            [$class, FACET],
            [Ptr(delete::<32> as *const ()), Ptr($method as *const ())],
        );
    };
    ($table:ident, $class:ident, $method:expr, virtual_refs) => {
        pub(in crate::misc) static $table: Table<4, 2> = Table::new(
            &raw const $table,
            [$class, FACET],
            [
                Ptr(delete::<24> as *const ()),
                Ptr(facet_incref as *const ()),
                Ptr(facet_decref as *const ()),
                Ptr($method as *const ()),
            ],
        );
    };
}

table!(CHAR60, CHAR, put60::<false, true>);
table!(SHORT60, SHORT, put60::<true, true>);
table!(CHAR80, CHAR, char_put::<80, true>);
table!(WIDE80, WIDE, wide_put::<80, true>);
table!(SHORT80, SHORT, wide_put::<80, true>);
table!(CHAR90, CHAR, char_put::<90, true>);
table!(WIDE90, WIDE, wide_put::<90, true>);
table!(SHORT90, SHORT, wide_put::<90, true>);
table!(CHAR100, CHAR, char_put::<100, true>);
table!(WIDE100, WIDE, wide_put::<100, true>);
table!(SHORT100, SHORT, wide_put::<100, true>);
table!(CHAR110, CHAR, char_put::<110, true>, virtual_refs);
table!(WIDE110, WIDE, wide_put::<110, true>, virtual_refs);
table!(SHORT110, SHORT, wide_put::<110, true>, virtual_refs);
table!(CHAR120, CHAR, char_put::<120, true>, virtual_refs);
table!(WIDE120, WIDE, wide_put::<120, true>, virtual_refs);
table!(SHORT120, SHORT, wide_put::<120, true>, virtual_refs);

fn slots(version: u32, kind: Kind) -> &'static [Ptr] {
    let index = match kind {
        Kind::Char => 0,
        Kind::Wide => 1,
        Kind::Short => 2,
    };
    match version {
        60 => &[&CHAR60, &SHORT60, &SHORT60][index].slots,
        80 => &[&CHAR80, &WIDE80, &SHORT80][index].slots,
        90 => &[&CHAR90, &WIDE90, &SHORT90][index].slots,
        100 => &[&CHAR100, &WIDE100, &SHORT100][index].slots,
        110 => &[&CHAR110, &WIDE110, &SHORT110][index].slots,
        120 => &[&CHAR120, &WIDE120, &SHORT120][index].slots,
        _ => unreachable!(),
    }
}

pub(super) fn register_vtables() {
    for version in [60, 80, 90, 100, 110, 120] {
        for kind in [Kind::Char, Kind::Wide, Kind::Short] {
            super::super::register_slots(slots(version, kind));
        }
    }
}

pub(in crate::misc) unsafe extern "win64" fn init<const V: u32>(this: *mut Facet, info: *const u8) {
    if !this.is_null() {
        if V <= 100 {
            info_tnames::<V>(info, field_ptr(this, NAMES));
            write_field(this, 24, cvtvec());
        } else {
            locinfo_tnames(info, field_ptr(this, NAMES));
        }
    }
}

pub(in crate::misc) unsafe extern "win64" fn dtor<const V: u32>(this: *mut Facet) {
    if !this.is_null() {
        timevec_dtor(field_ptr(this, NAMES));
        if V <= 100 {
            facet100_dtor(this);
        } else {
            facet_dtor(this);
        }
    }
}

unsafe extern "win64" fn delete<const SIZE: usize>(this: *mut Facet, flags: u32) -> *mut Facet {
    deleting_dtor(this.cast::<[u8; SIZE]>(), flags, |p| {
        if SIZE == 32 {
            dtor::<100>(p.cast());
        } else {
            dtor::<110>(p.cast());
        }
    })
    .cast()
}

unsafe fn construct<const V: u32>(
    this: *mut Facet,
    info: *const u8,
    refs: usize,
    kind: Kind,
) -> *mut Facet {
    if this.is_null() {
        return null_mut();
    }
    if V <= 100 {
        facet100_ctor(this, refs);
    } else {
        facet_ctor(this, refs);
    }
    write_field(this, 0, slots(V, kind).as_ptr());
    init::<V>(this, info);
    if read_field::<_, Timevec>(this, NAMES).is_null() {
        dtor::<V>(this);
        return null_mut();
    }
    this
}

pub(in crate::misc) unsafe extern "win64" fn from_info<const V: u32, const K: u8>(
    this: *mut Facet,
    info: *const u8,
    refs: usize,
) -> *mut Facet {
    construct::<V>(this, info, refs, Kind::code::<K>())
}

pub(in crate::misc) unsafe extern "win64" fn from_name<const V: u32, const K: u8>(
    this: *mut Facet,
    name: *const c_char,
    refs: usize,
) -> *mut Facet {
    if this.is_null() {
        return null_mut();
    }
    // The temporary _Locinfo throws in the calling runtime's ABI.
    if name.is_null() {
        super::super::legacy::bad_name(V);
    }
    with_locinfo(name, |info| from_info::<V, K>(this, info, refs)).unwrap_or_else(null_mut)
}

pub(in crate::misc) unsafe extern "win64" fn ctor_refs<const V: u32, const K: u8>(
    this: *mut Facet,
    refs: usize,
) -> *mut Facet {
    from_name::<V, K>(this, c"C".as_ptr(), refs)
}

pub(in crate::misc) unsafe extern "win64" fn ctor<const V: u32, const K: u8>(
    this: *mut Facet,
) -> *mut Facet {
    ctor_refs::<V, K>(this, 0)
}

pub(in crate::misc::msvcp140::locale) unsafe fn make_facet<const V: u32>(
    kind: Kind,
    out: *mut *const Facet,
    loc: *const usize,
) -> usize {
    if !out.is_null() && read_unaligned(out).is_null() {
        let dst = heap::malloc(if V <= 100 { 32 } else { 24 }).cast::<Facet>();
        if dst.is_null() {
            return usize::MAX;
        }
        let p = if loc.is_null() {
            construct::<V>(dst, null(), 0, kind)
        } else {
            let name = if V <= 100 {
                abi::<V>().locale_name(loc)
            } else {
                locale_name(&as_140(loc))
            };
            with_locinfo(name, |info| construct::<V>(dst, info, 0, kind)).unwrap_or_else(null_mut)
        };
        if p.is_null() {
            heap::free(dst.cast());
            return usize::MAX;
        }
        write_unaligned(out, p.cast_const());
    }
    LC_TIME
}

pub(in crate::misc) unsafe extern "win64" fn getcat<const V: u32, const K: u8>(
    out: *mut *const Facet,
    loc: *const usize,
) -> usize {
    make_facet::<V>(Kind::code::<K>(), out, loc)
}

pub(in crate::misc) unsafe extern "win64" fn getcat60() -> usize {
    make_facet::<60>(Kind::Char, null_mut(), null())
}

pub(in crate::misc) unsafe extern "win64" fn getcat80<const K: u8>(
    out: *mut *const Facet,
) -> usize {
    getcat::<80, K>(out, super::super::legacy::old::classic::<80>())
}

#[derive(Clone, Copy)]
struct Cursor {
    prefix: usize,
    state: OutputIterator,
}

impl Cursor {
    unsafe fn read(version: u32, src: *const u8) -> Self {
        if version == 80 {
            Self {
                prefix: read_unaligned(src.cast()),
                state: read_unaligned(src.add(8).cast()),
            }
        } else {
            Self {
                prefix: 0,
                state: read_unaligned(src.cast()),
            }
        }
    }

    unsafe fn write(self, version: u32, dst: *mut u8) {
        if version == 80 {
            write_unaligned(dst.cast(), self.prefix);
            write_unaligned(dst.add(8).cast(), self.state);
        } else {
            write_unaligned(dst.cast(), self.state);
        }
    }

    unsafe fn emit(&mut self, version: u32, kind: Kind, ch: u16) {
        if self.state.failed == 0
            && (self.state.buffer.is_null()
                || !write_unit(version, self.state.buffer, kind != Kind::Char, ch))
        {
            self.state.failed = 1;
        }
    }
}

// Win64 requires 16-byte alignment for an aggregate argument passed by
// invisible reference. VC8's iterator is 24 bytes, the others 16.
#[repr(align(16))]
struct Temporary([u8; 24]);

struct Format<const V: u32> {
    this: *const Facet,
    base: *mut c_void,
    fill: u16,
    tm: *const Tm,
    kind: Kind,
}

impl<const V: u32> Format<V> {
    unsafe fn format(&self, it: &mut Cursor, spec: u8, modifier: u8) {
        // MSVCRT before UCRT has a smaller conversion set, caps seconds at
        // 59, rejects %y before 1900 and treats %z as a zone name.
        if self.tm.is_null()
            || !matches!(modifier, 0 | b'#')
            || !b"aAbBcdHIjmMpSUwWxXyYzZ%".contains(&spec)
        {
            errno::set(errno::EINVAL);
            return;
        }
        let tm = read_unaligned(self.tm);
        if !valid_time_fields(&tm, spec)
            || (spec == b'y' && tm.tm_year < 0)
            || (matches!(spec, b'c' | b'X' | b'S') && tm.tm_sec > 59)
        {
            errno::set(errno::EINVAL);
            return;
        }
        let names: Timevec = read_field(self.this, NAMES);
        let mut single = [0u8; 4];
        let fmt = super::pattern(spec, modifier, &mut single);
        // VC11 introduced _Wcsftime and dropped the per-facet _Cvtvec.
        // Earlier versions format bytes with their own CRT and widen
        // one byte at a time using the captured conversion state.
        if V >= 110 && self.kind != Kind::Char {
            let mut pattern = [0u16; 4];
            for (dst, &byte) in pattern.iter_mut().zip(fmt) {
                *dst = byte.into();
            }
            let mut text = [0u16; 64];
            let n = lctime::vc110::_Wcsftime(
                text.as_mut_ptr(),
                text.len(),
                pattern.as_ptr(),
                self.tm,
                names,
            );
            for &unit in &text[..n] {
                it.emit(V, self.kind, unit);
            }
            return;
        }

        let mut text = [0u8; 64];
        let format = match V {
            60 => lctime::_Strftime,
            80 | 90 => lctime::vc80::_Strftime,
            100 => lctime::vc100::_Strftime,
            _ => lctime::vc110::_Strftime,
        };
        let n = format(text.as_mut_ptr(), text.len(), fmt.as_ptr(), self.tm, names);
        if self.kind == Kind::Char {
            for &byte in &text[..n] {
                it.emit(V, self.kind, byte.into());
            }
        } else {
            let cvt = self.this.cast::<u8>().add(24).cast::<u64>();
            for &byte in &text[..n] {
                it.emit(V, self.kind, widen_byte(byte, cvt));
            }
        }
    }

    unsafe fn convert(&self, it: &mut Cursor, out: *mut u8, spec: u8, modifier: u8, direct: bool) {
        let index = if V <= 100 { 1 } else { 3 };
        let method = if direct {
            0
        } else {
            facet_slot(self.this.cast_mut(), index)
        };
        if direct || method == slots(V, self.kind)[index].0 as usize {
            self.format(it, spec, modifier);
        } else if method == 0 {
            it.state.failed = 1;
        } else {
            let mut copy = Temporary([0; 24]);
            it.write(V, copy.0.as_mut_ptr());
            let args = if V == 60 {
                [self.tm as u64, spec as u64, modifier as u64, 0]
            } else {
                [
                    self.fill as u64,
                    self.tm as u64,
                    spec as u64,
                    modifier as u64,
                ]
            };
            let result = crate::call_guest8(
                method,
                self.this as u64,
                out as u64,
                copy.0.as_mut_ptr() as u64,
                self.base as u64,
                args[0],
                args[1],
                args[2],
                args[3],
            );
            if result == out as u64 {
                *it = Cursor::read(V, out);
            } else {
                it.state.failed = 1;
            }
        }
    }

    unsafe fn one(
        &self,
        out: *mut u8,
        dest: *const u8,
        spec: u8,
        modifier: u8,
        direct: bool,
    ) -> *mut u8 {
        if self.this.is_null() || out.is_null() || dest.is_null() {
            return null_mut();
        }
        let mut it = Cursor::read(V, dest);
        self.convert(&mut it, out, spec, modifier, direct);
        it.write(V, out);
        out
    }

    unsafe fn range<T: Copy + Into<u16>>(
        &self,
        out: *mut u8,
        dest: *const u8,
        first: *const T,
        last: *const T,
    ) -> *mut u8 {
        if self.this.is_null() || out.is_null() || dest.is_null() {
            return null_mut();
        }
        let mut it = Cursor::read(V, dest);
        let mut scratch = Temporary([0; 24]);
        if !walk_pattern(first, last, None, |piece| match piece {
            Piece::Literal(ch) => it.emit(V, self.kind, ch),
            Piece::Conversion(spec, modifier) => {
                self.convert(&mut it, scratch.0.as_mut_ptr(), spec, modifier, false)
            }
        }) {
            it.state.failed = 1;
        }
        it.write(V, out);
        out
    }
}

pub(in crate::misc) unsafe extern "win64" fn put60<const WIDE: bool, const DIRECT: bool>(
    this: *const Facet,
    out: *mut u8,
    dest: *const u8,
    base: *mut c_void,
    tm: *const Tm,
    spec: u8,
    modifier: u8,
) -> *mut u8 {
    Format::<60> {
        this,
        base,
        fill: 0,
        tm,
        kind: if WIDE { Kind::Short } else { Kind::Char },
    }
    .one(out, dest, spec, modifier, DIRECT)
}

pub(in crate::misc) unsafe extern "win64" fn range60<T: Copy + Into<u16>>(
    this: *const Facet,
    out: *mut u8,
    dest: *const u8,
    base: *mut c_void,
    tm: *const Tm,
    first: *const T,
    last: *const T,
) -> *mut u8 {
    Format::<60> {
        this,
        base,
        fill: 0,
        tm,
        kind: if size_of::<T>() == 2 {
            Kind::Short
        } else {
            Kind::Char
        },
    }
    .range(out, dest, first, last)
}

pub(in crate::misc) unsafe extern "win64" fn char_put<const V: u32, const DIRECT: bool>(
    this: *const Facet,
    out: *mut u8,
    dest: *const u8,
    base: *mut c_void,
    fill: u8,
    tm: *const Tm,
    spec: u8,
    modifier: u8,
) -> *mut u8 {
    Format::<V> {
        this,
        base,
        fill: u16::from(fill),
        tm,
        kind: Kind::Char,
    }
    .one(out, dest, spec, modifier, DIRECT)
}

pub(in crate::misc) unsafe extern "win64" fn wide_put<const V: u32, const DIRECT: bool>(
    this: *const Facet,
    out: *mut u8,
    dest: *const u8,
    base: *mut c_void,
    fill: u16,
    tm: *const Tm,
    spec: u8,
    modifier: u8,
) -> *mut u8 {
    Format::<V> {
        this,
        base,
        fill,
        tm,
        kind: Kind::Wide,
    }
    .one(out, dest, spec, modifier, DIRECT)
}

pub(in crate::misc) unsafe extern "win64" fn char_range<const V: u32>(
    this: *const Facet,
    out: *mut u8,
    dest: *const u8,
    base: *mut c_void,
    fill: u8,
    tm: *const Tm,
    first: *const u8,
    last: *const u8,
) -> *mut u8 {
    Format::<V> {
        this,
        base,
        fill: u16::from(fill),
        tm,
        kind: Kind::Char,
    }
    .range(out, dest, first, last)
}

pub(in crate::misc) unsafe extern "win64" fn wide_range<const V: u32>(
    this: *const Facet,
    out: *mut u8,
    dest: *const u8,
    base: *mut c_void,
    fill: u16,
    tm: *const Tm,
    first: *const u16,
    last: *const u16,
) -> *mut u8 {
    Format::<V> {
        this,
        base,
        fill,
        tm,
        kind: Kind::Wide,
    }
    .range(out, dest, first, last)
}

#[cfg(test)]
mod tests {
    use super::super::super::tests::Storage;
    use super::*;
    use crate::misc::msvcp140::BasicStreambuf;
    use std::mem::{offset_of, transmute};

    const FEB: Tm = Tm {
        tm_year: 101,
        tm_mon: 1,
        tm_mday: 3,
        tm_wday: 6,
        tm_yday: 33,
        tm_hour: 16,
        tm_min: 5,
        tm_sec: 9,
        tm_isdst: 0,
    };
    const CHAR_TY: &str = "?$time_put@DV?$ostreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@";

    fn resolve(v: u32, name: &str) -> *const () {
        crate::lookup(&format!("msvcp{v}.dll"), name).unwrap_or_else(|| panic!("{v}: {name}"))
    }

    unsafe fn check<const V: u32, const OBJECT: usize, const ITER: usize>() {
        let lookup = |name: &str| resolve(V, name);
        let ctor: unsafe extern "win64" fn(*mut Facet) -> *mut Facet =
            transmute(lookup(&format!("??_F{CHAR_TY}QEAAXXZ")));
        let dtor: unsafe extern "win64" fn(*mut Facet) = transmute(lookup(&format!(
            "??1{CHAR_TY}{}EAA@XZ",
            if V == 60 { "U" } else { "M" }
        )));
        let range = lookup(&format!(
            concat!(
                "?put@{}QEBA?AV?$ostreambuf_iterator@DU?$char_traits@D@std@",
                "@@2@V32@AEAVios_base@2@{}PEBUtm@@PEBD3@Z"
            ),
            CHAR_TY,
            if V == 60 { "" } else { "D" }
        ));
        let mut object = Storage::<OBJECT>::new();
        let this = object.guest();
        assert_eq!(ctor(this), this);
        assert_eq!(
            read_field::<_, *const ()>(this, 0),
            lookup(&format!("??_7{CHAR_TY}6B@"))
        );
        assert!(!read_field::<_, Timevec>(this, NAMES).is_null());
        if V <= 100 {
            assert_eq!(read_field::<_, u64>(this, 24) >> 32, 0);
        }

        let mut buffer = Storage::<114>::new();
        let raw = buffer.guest::<u8>();
        std::ptr::write_bytes(raw, 0, 112);
        let cells = raw.add(if matches!(V, 80 | 90 | 100) { 8 } else { 0 });
        let mut data = [0xa5u8; 64];
        let mut cursor = data.as_mut_ptr().add(1);
        let mut left = 62i32;
        write_field(cells, offset_of!(BasicStreambuf, ipnext), &raw mut cursor);
        write_field(cells, offset_of!(BasicStreambuf, ipcount), &raw mut left);

        let mut src = Storage::<ITER>::new();
        let mut dst = Storage::<ITER>::new();
        let arg = src.guest::<u8>();
        let result = dst.guest::<u8>();
        let input = Cursor {
            prefix: 0x1234,
            state: OutputIterator {
                failed: 0,
                buffer: raw.cast(),
            },
        };
        input.write(V, arg);
        let mut calendar = Storage::<38>::new();
        let tm = calendar.guest::<Tm>();
        write_unaligned(tm, FEB);
        let run = |first: *const u8, last: *const u8| {
            if V == 60 {
                let put: unsafe extern "win64" fn(
                    *const Facet,
                    *mut u8,
                    *const u8,
                    *mut c_void,
                    *const Tm,
                    *const u8,
                    *const u8,
                ) -> *mut u8 = transmute(range);
                put(this, result, arg, null_mut(), tm, first, last)
            } else {
                let put: unsafe extern "win64" fn(
                    *const Facet,
                    *mut u8,
                    *const u8,
                    *mut c_void,
                    u8,
                    *const Tm,
                    *const u8,
                    *const u8,
                ) -> *mut u8 = transmute(range);
                put(this, result, arg, null_mut(), b' ', tm, first, last)
            }
        };
        let pattern = b"%Y-%#m-%d/%H:%M:%S%%/%#";
        let first = pattern.as_ptr();
        let last = first.add(pattern.len());
        assert_eq!(run(first, last), result);
        let expected = b"2001-2-03/16:05:09%/%#";
        assert_eq!(&data[1..1 + expected.len()], expected);
        assert_eq!(data[0], 0xa5);
        assert_eq!(data[expected.len() + 1], 0xa5);
        // The time table stored inside a facet is visible to guest
        // overrides. Edit only Saturday's field in the version's layout.
        let names: Timevec = read_field(this, NAMES);
        let sat = [b'!' as u16, 0];
        if V < 100 {
            write_field(names, 6 * 8, c"!".as_ptr());
        } else {
            write_field(
                names,
                if V == 100 { 360 } else { 352 } + 6 * 8,
                sat.as_ptr(),
            );
        }
        let marker = b"%a".as_ptr();
        let before = cursor;
        assert_eq!(run(marker, marker.add(2)), result);
        assert_eq!(cursor, before.add(1));
        assert_eq!(before.read(), b'!');
        let saved = cursor;
        let out = Cursor::read(V, result);
        assert_eq!(out.state.failed, 0);
        assert_eq!(out.state.buffer, raw.cast());
        if V == 80 {
            assert_eq!(out.prefix, 0x1234);
        }
        assert_eq!(run(last, first), result);
        assert_eq!(Cursor::read(V, result).state.failed, 1);
        assert_eq!(Cursor::read(V, arg).state.failed, 0);
        let invalid = b"%F".as_ptr();
        let old_errno = errno::get();
        errno::set(0);
        assert_eq!(run(invalid, invalid.add(2)), result);
        assert_eq!(cursor, saved);
        assert_eq!(errno::get(), errno::EINVAL);
        errno::set(old_errno);
        dtor(this);
        object.check();
        src.check();
        dst.check();
        calendar.check();
        buffer.check();
    }

    #[test]
    fn time_put_range_uses_the_versioned_iterator_and_correct_streambuf_cells() {
        unsafe {
            check::<60, 34, 18>();
            check::<80, 34, 26>();
            check::<90, 34, 18>();
            check::<100, 34, 18>();
            check::<110, 26, 18>();
            check::<120, 26, 18>();
        }
    }

    #[test]
    fn old_time_getcat_owns_a_snapshot_and_obeys_one_and_two_argument_forms() {
        unsafe {
            for v in [80, 90, 100, 110, 120] {
                let suffix = if v == 80 { "" } else { "PEBV42@" };
                let method = resolve(
                    v,
                    &format!("?_Getcat@{CHAR_TY}SA_KPEAPEBVfacet@locale@2@{suffix}@Z"),
                );
                let mut out = Storage::<10>::new();
                let slot = out.guest::<*const Facet>();
                write_unaligned(slot, null());
                let get = || {
                    if v == 80 {
                        let get: unsafe extern "win64" fn(*mut *const Facet) -> usize =
                            transmute(method);
                        get(slot)
                    } else {
                        let get: unsafe extern "win64" fn(
                            *mut *const Facet,
                            *const usize,
                        ) -> usize = transmute(method);
                        get(slot, null())
                    }
                };
                assert_eq!(get(), 5);
                let p = read_unaligned(slot).cast_mut();
                assert!(!p.is_null());
                assert_eq!(get(), 5);
                assert_eq!(read_unaligned(slot), p.cast_const());
                assert_eq!(
                    read_field::<_, *const Ptr>(p, 0),
                    slots(v, Kind::Char).as_ptr()
                );
                if v <= 100 {
                    delete::<32>(p, 1);
                } else {
                    delete::<24>(p, 1);
                }
                out.check();
            }
        }
    }

    unsafe extern "win64" fn override80(
        _this: *const Facet,
        out: *mut u8,
        dest: *mut u8,
        _base: *mut c_void,
        fill: u8,
        tm: *const Tm,
        spec: u8,
        modifier: u8,
    ) -> *mut u8 {
        let mut it = Cursor::read(80, dest);
        it.prefix =
            if fill == b'?' && read_unaligned(tm).tm_hour == 16 && spec == b'd' && modifier == b'#'
            {
                42
            } else {
                0
            };
        it.write(80, out);
        std::ptr::write_bytes(dest, 0, 24);
        out
    }

    #[test]
    fn vc8_override_gets_an_indirect_copy_and_all_eight_windows_arguments() {
        unsafe {
            let table = [Ptr(null()), Ptr(override80 as *const ())];
            let mut raw = Storage::<34>::new();
            let p = raw.guest::<Facet>();
            write_field(p, 0, table.as_ptr());
            let mut input = Storage::<26>::new();
            let mut output = Storage::<26>::new();
            let src = input.guest();
            let dst = output.guest();
            Cursor {
                prefix: 123,
                state: OutputIterator {
                    failed: 0,
                    buffer: null_mut(),
                },
            }
            .write(80, src);
            assert_eq!(
                char_put::<80, false>(p, dst, src, null_mut(), b'?', &FEB, b'd', b'#'),
                dst
            );
            assert_eq!(Cursor::read(80, src).prefix, 123);
            assert_eq!(Cursor::read(80, dst).prefix, 42);
            input.check();
            output.check();
            raw.check();
        }
    }
}
