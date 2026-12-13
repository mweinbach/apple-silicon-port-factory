// SPDX-License-Identifier: LGPL-2.1-or-later
// Adapted from Wine 12.0-rc2 dlls/msvcp90/{locale.c,msvcp90.h},
// copyright 2010 Piotr Caban for CodeWeavers. Calendar bounds from
// dlls/msvcrt/time.c, copyright 1996, 1998 Marcus Meissner, 1996 Jukka
// Iivonen, 1997, 2000 Uwe Bonnes, 2000 Jon Griffiths, 2004 Hans Leidekker.

//! MSVC 14.x time_put<CharT, ostreambuf_iterator<CharT>>. A facet owns
//! the time-name snapshot taken at construction, independent of later
//! changes to the CRT locale.

pub(in crate::misc) mod legacy;

use super::super::rtti::{deleting_dtor, Table};
use super::super::{ctype, ios, BasicIos};
use super::{
    facet_ctor, facet_decref, facet_dtor, facet_incref, facet_slot, field_ptr, locale_name,
    locinfo_tnames, read_field, timevec_dtor, with_locinfo, write_field, Facet, Kind,
    OutputIterator, Timevec,
};
use crate::ucrt::{
    errno, heap,
    time::{self, valid_time_fields, Tm},
};
use crate::Ptr;
use std::ffi::{c_char, c_void};
use std::mem::{offset_of, size_of};
use std::ptr::{null, null_mut, read_unaligned, write_unaligned};

#[repr(C)]
pub(in crate::misc) struct TimePut {
    facet: Facet,
    names: Timevec,
}

const NAMES: usize = offset_of!(TimePut, names);
const _: () = assert!(size_of::<TimePut>() == 24 && NAMES == 16);
const LC_TIME: usize = 5;

macro_rules! table {
    ($name:ident, $desc:literal, $put:ident) => {
        pub(in crate::misc) static $name: Table<4, 2> = Table::new(
            &raw const $name,
            [$desc, b".?AVfacet@locale@std@@"],
            [
                Ptr(destroy as *const ()),
                Ptr(facet_incref as *const ()),
                Ptr(facet_decref as *const ()),
                Ptr($put as *const ()),
            ],
        );
    };
}

table!(
    CHAR_TABLE,
    b".?AV?$time_put@DV?$ostreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@",
    char_do_put
);
table!(
    WIDE_TABLE,
    b".?AV?$time_put@_WV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@std@@@std@@",
    wide_do_put
);
table!(
    SHORT_TABLE,
    b".?AV?$time_put@GV?$ostreambuf_iterator@GU?$char_traits@G@std@@@std@@@std@@",
    wide_do_put
);

pub(super) fn register_vtables() {
    legacy::register_vtables();
    for table in [&CHAR_TABLE, &WIDE_TABLE, &SHORT_TABLE] {
        super::register_slots(&table.slots);
    }
}

pub(in crate::misc) unsafe extern "win64" fn init(this: *mut TimePut, info: *const u8) {
    if !this.is_null() {
        // _Init is also called on raw, uninitialized storage.
        locinfo_tnames(info, field_ptr(this, NAMES));
    }
}

unsafe fn construct(this: *mut TimePut, info: *const u8, refs: usize, kind: Kind) -> *mut TimePut {
    if this.is_null() {
        return null_mut();
    }
    let table = match kind {
        Kind::Char => &CHAR_TABLE,
        Kind::Wide => &WIDE_TABLE,
        Kind::Short => &SHORT_TABLE,
    };
    facet_ctor(this.cast(), refs);
    write_field(this, 0, table.slots.as_ptr());
    init(this, info);
    if read_field::<_, Timevec>(this, NAMES).is_null() {
        facet_dtor(this.cast());
        return null_mut();
    }
    this
}

unsafe fn named(this: *mut TimePut, name: *const c_char, refs: usize, kind: Kind) -> *mut TimePut {
    if this.is_null() {
        return null_mut();
    }
    with_locinfo(name, |info| construct(this, info, refs, kind)).unwrap_or(null_mut())
}

pub(in crate::misc) unsafe extern "win64" fn dtor(this: *mut TimePut) {
    if !this.is_null() {
        timevec_dtor(field_ptr(this, NAMES));
        facet_dtor(this.cast());
    }
}

unsafe extern "win64" fn destroy(this: *mut TimePut, flags: u32) -> *mut TimePut {
    deleting_dtor(this, flags, |p| dtor(p))
}

unsafe fn getcat(out: *mut *const Facet, loc: *const c_void, kind: Kind) -> usize {
    if !out.is_null() && read_unaligned(out).is_null() {
        let p = heap::malloc(size_of::<TimePut>()).cast::<TimePut>();
        if p.is_null() {
            return LC_TIME;
        }
        let facet = if loc.is_null() {
            // _Makeloc already holds the requested _Locinfo.
            construct(p, null(), 0, kind)
        } else {
            named(p, locale_name(loc.cast()), 0, kind)
        };
        if facet.is_null() {
            heap::free(p.cast());
        } else {
            write_unaligned(out, facet.cast());
        }
    }
    LC_TIME
}

macro_rules! constructors {
    ($kind:ident, $default:ident, $refs:ident, $info:ident, $getcat:ident) => {
        pub(in crate::misc) unsafe extern "win64" fn $default(this: *mut TimePut) -> *mut TimePut {
            $refs(this, 0)
        }

        pub(in crate::misc) unsafe extern "win64" fn $refs(
            this: *mut TimePut,
            refs: usize,
        ) -> *mut TimePut {
            named(this, c"C".as_ptr(), refs, Kind::$kind)
        }

        pub(in crate::misc) unsafe extern "win64" fn $info(
            this: *mut TimePut,
            info: *const u8,
            refs: usize,
        ) -> *mut TimePut {
            construct(this, info, refs, Kind::$kind)
        }

        pub(in crate::misc) unsafe extern "win64" fn $getcat(
            out: *mut *const Facet,
            loc: *const c_void,
        ) -> usize {
            getcat(out, loc, Kind::$kind)
        }
    };
}

constructors!(Char, char_default, char_refs, char_locinfo, char_getcat);
constructors!(Wide, wide_default, wide_refs, wide_locinfo, wide_getcat);
constructors!(
    Short,
    short_default,
    short_refs,
    short_locinfo,
    short_getcat
);

pub(in crate::misc) unsafe extern "win64" fn wide_name(
    this: *mut TimePut,
    name: *const c_char,
    refs: usize,
) -> *mut TimePut {
    named(this, name, refs, Kind::Wide)
}

pub(in crate::misc) unsafe extern "win64" fn short_name(
    this: *mut TimePut,
    name: *const c_char,
    refs: usize,
) -> *mut TimePut {
    named(this, name, refs, Kind::Short)
}

// UCRT v14 accepts O but uses ordinary digits. Expand the compound
// alternate formats so that # suppresses padding on every numeric field.
fn pattern(spec: u8, modifier: u8, buf: &mut [u8; 4]) -> &[u8] {
    *buf = match modifier {
        0 | b'O' => [b'%', spec, 0, 0],
        b'#' => match spec {
            b'e' => return b"%#d\0",
            b'D' => return b"%#m/%#d/%#y\0",
            b'F' => return b"%#Y-%#m-%#d\0",
            b'r' => return b"%#I:%#M:%#S %p\0",
            b'R' => return b"%#H:%#M\0",
            b'T' => return b"%#H:%#M:%#S\0",
            _ => [b'%', modifier, spec, 0],
        },
        _ => [b'%', modifier, spec, 0],
    };
    buf
}

// The 14.x range overload in Microsoft STL xloctime validates a field
// before calling do_put. The single-field overload forwards it directly.
fn recognized(spec: u8) -> bool {
    b"aAbBcCdDeFgGhHIjmMnprRStTuUVwWxXyYzZ".contains(&spec)
}

fn valid_range_fields(tm: &Tm, spec: u8) -> bool {
    // xloctime does not prevalidate the ISO week number before a
    // user-supplied do_put. The native conversion still checks its inputs.
    if spec == b'V' {
        true
    } else {
        valid_time_fields(tm, spec) && (spec != b'c' || valid_time_fields(tm, b'a'))
    }
}

unsafe fn format_one(
    this: *const TimePut,
    dest: &mut OutputIterator,
    base: *mut c_void,
    tm: *const Tm,
    kind: Kind,
    spec: u8,
    modifier: u8,
) {
    if tm.is_null()
        || !valid_time_fields(&read_unaligned(tm), spec)
        || !(recognized(spec) || spec == b'%')
        || !matches!(modifier, 0 | b'O' | b'#')
    {
        errno::set(errno::EINVAL);
        if !base.is_null() {
            ios::setstate(base.cast(), 4);
        }
        return;
    }
    let names: Timevec = read_field(this, NAMES);
    let mut single = [0u8; 4];
    let fmt = pattern(spec, modifier, &mut single);
    let ok = if kind == Kind::Char {
        emit(names, tm, fmt, time::_Strftime, |ch| dest.put(kind, ch))
    } else {
        // Use the UTF-16 names directly. A multibyte name must never be
        // widened byte by byte.
        emit(names, tm, fmt, time::_Wcsftime, |ch| dest.put(kind, ch))
    };
    if !ok && !base.is_null() {
        ios::setstate(base.cast(), 4);
    }
}

type Formatter<T> = unsafe extern "win64" fn(*mut T, usize, *const T, *const Tm, Timevec) -> usize;

// MSVC prepends a marker so a valid empty field (e.g. %p) can be
// distinguished from insufficient capacity. Retry only on ERANGE and
// restore errno once the conversion succeeds, before writing to the stream.
unsafe fn emit<T: Copy + Default + From<u8> + Into<u16>>(
    names: Timevec,
    tm: *const Tm,
    fmt: &[u8],
    format: Formatter<T>,
    mut put: impl FnMut(u16),
) -> bool {
    let mut pattern = [T::default(); 20];
    pattern[0] = T::from(b'!');
    for (dst, &ch) in pattern[1..].iter_mut().zip(fmt) {
        *dst = T::from(ch);
    }
    let mut local = [T::default(); 64];
    let mut grown = Vec::new();
    let saved = errno::get();
    loop {
        let buf: &mut [T] = if grown.is_empty() {
            &mut local
        } else {
            grown.as_mut_slice()
        };
        errno::set(0);
        let count = format(buf.as_mut_ptr(), buf.len(), pattern.as_ptr(), tm, names);
        if count != 0 {
            errno::set(saved);
            for &ch in &buf[1..count] {
                put(ch.into());
            }
            return true;
        }
        if errno::get() != errno::ERANGE {
            return false;
        }
        let Some(next) = buf.len().checked_mul(2) else {
            errno::set(errno::ENOMEM);
            return false;
        };
        if grown.try_reserve_exact(next - grown.len()).is_err() {
            errno::set(errno::ENOMEM);
            return false;
        }
        grown.resize(next, T::default());
    }
}

#[repr(align(16))]
struct Argument(OutputIterator);

struct Format {
    this: *const TimePut,
    base: *mut c_void,
    fill: u16,
    tm: *const Tm,
    kind: Kind,
}

impl Format {
    unsafe fn put(
        &self,
        out: *mut OutputIterator,
        mut dest: OutputIterator,
        spec: u8,
        modifier: u8,
    ) {
        let address = facet_slot(self.this.cast_mut().cast(), 3);
        let native = match self.kind {
            Kind::Char => CHAR_TABLE.slots[3].0 as usize,
            Kind::Wide => WIDE_TABLE.slots[3].0 as usize,
            Kind::Short => SHORT_TABLE.slots[3].0 as usize,
        };
        if address == native {
            format_one(
                self.this, &mut dest, self.base, self.tm, self.kind, spec, modifier,
            );
        } else if address != 0 {
            // Win64 passes this first, then hidden result storage and a
            // pointer to a *copy* of the 16-byte iterator. A derived facet
            // may freely modify its argument without touching the caller.
            let mut arg = Argument(dest);
            let result = crate::call_guest8(
                address,
                self.this as u64,
                out as u64,
                (&raw mut arg.0) as u64,
                self.base as u64,
                self.fill as u64,
                self.tm as u64,
                spec as u64,
                modifier as u64,
            );
            if result == out as u64 {
                return;
            }
            dest.failed = 1;
        } else {
            dest.failed = 1;
        }
        write_unaligned(out, dest);
    }

    unsafe fn range<T: Copy + Into<u16>>(
        &self,
        dest: &mut OutputIterator,
        first: *const T,
        last: *const T,
    ) {
        let loc: *const [usize; 2] = if self.base.is_null() {
            null()
        } else {
            read_field(self.base, offset_of!(BasicIos, ploc))
        };
        let facet: *const c_void = if loc.is_null() {
            null()
        } else if self.kind == Kind::Char {
            ctype::use_char_facet(loc).cast()
        } else {
            ctype::use_wide_facet(loc, self.kind == Kind::Short).cast()
        };
        let narrow = |ch: u16| {
            if facet.is_null() {
                u8::try_from(ch).unwrap_or(0)
            } else if self.kind == Kind::Char {
                ctype::char_narrow_ch(facet.cast(), ch as u8, 0)
            } else {
                ctype::wide_narrow_ch(facet.cast(), ch, 0)
            }
        };
        let ok = walk_pattern(first, last, Some(&narrow), |part| match part {
            Piece::Literal(ch) => dest.put(self.kind, ch),
            Piece::Conversion(spec, modifier) => {
                if self.tm.is_null() || !valid_range_fields(&read_unaligned(self.tm), spec) {
                    dest.put(self.kind, u16::from(b'?'));
                } else {
                    self.put(dest, *dest, spec, modifier);
                }
            }
        });
        if !ok {
            dest.failed = 1;
        }
    }
}

enum Piece {
    Literal(u16),
    Conversion(u8, u8),
}

// VC14 narrows via the imbued ctype, then preserves the original units
// for literal and malformed sequences. Earlier CRTs recognize '#' only.
unsafe fn walk_pattern<T: Copy + Into<u16>>(
    first: *const T,
    last: *const T,
    narrow: Option<&dyn Fn(u16) -> u8>,
    mut emit: impl FnMut(Piece),
) -> bool {
    if first == last {
        return true;
    }
    let Some(bytes) = (last as usize).checked_sub(first as usize) else {
        return false;
    };
    if first.is_null() || bytes > isize::MAX as usize || bytes % size_of::<T>() != 0 {
        return false;
    }
    let code = |unit: u16| match narrow {
        Some(convert) => u16::from(convert(unit)),
        None => unit,
    };
    let mut chars = (0..bytes / size_of::<T>()).map(|i| read_unaligned(first.add(i)).into());
    while let Some(ch) = chars.next() {
        if code(ch) != u16::from(b'%') {
            emit(Piece::Literal(ch));
            continue;
        }
        let Some(mut raw) = chars.next() else {
            emit(Piece::Literal(ch));
            break;
        };
        let mut spec = code(raw);
        let mut modifier = None;
        if spec == u16::from(b'#') || (narrow.is_some() && matches!(spec as u8, b'E' | b'O' | b'Q'))
        {
            let Some(next) = chars.next() else {
                emit(Piece::Literal(ch));
                emit(Piece::Literal(raw));
                break;
            };
            modifier = Some((raw, spec as u8));
            raw = next;
            spec = code(raw);
        }
        if narrow.is_some() && spec == u16::from(b'%') && modifier.is_none() {
            emit(Piece::Literal(ch));
        } else if spec > u16::from(u8::MAX) || (narrow.is_some() && !recognized(spec as u8)) {
            emit(Piece::Literal(ch));
            if let Some((unit, _)) = modifier {
                emit(Piece::Literal(unit));
            }
            emit(Piece::Literal(raw));
        } else {
            emit(Piece::Conversion(
                spec as u8,
                modifier.map_or(0, |(_, ch)| ch),
            ));
        }
    }
    true
}

// Spell out the narrow Win64 argument types so that win64-abi can
// restore their low 8/16 bits before Darwin uses the register values.
pub(in crate::misc) unsafe extern "win64" fn char_do_put(
    this: *const TimePut,
    out: *mut OutputIterator,
    dest: *const OutputIterator,
    base: *mut c_void,
    _fill: u8,
    tm: *const Tm,
    spec: u8,
    modifier: u8,
) -> *mut OutputIterator {
    if this.is_null() || out.is_null() || dest.is_null() {
        return null_mut();
    }
    let mut it = read_unaligned(dest);
    format_one(this, &mut it, base, tm, Kind::Char, spec, modifier);
    write_unaligned(out, it);
    out
}

pub(in crate::misc) unsafe extern "win64" fn char_put(
    this: *const TimePut,
    out: *mut OutputIterator,
    dest: *const OutputIterator,
    base: *mut c_void,
    fill: u8,
    tm: *const Tm,
    spec: u8,
    modifier: u8,
) -> *mut OutputIterator {
    if this.is_null() || out.is_null() || dest.is_null() {
        return null_mut();
    }
    let fmt = Format {
        this,
        base,
        fill: u16::from(fill),
        tm,
        kind: Kind::Char,
    };
    fmt.put(out, read_unaligned(dest), spec, modifier);
    out
}

pub(in crate::misc) unsafe extern "win64" fn char_range(
    this: *const TimePut,
    out: *mut OutputIterator,
    dest: *const OutputIterator,
    base: *mut c_void,
    fill: u8,
    tm: *const Tm,
    first: *const u8,
    last: *const u8,
) -> *mut OutputIterator {
    if this.is_null() || out.is_null() || dest.is_null() {
        return null_mut();
    }
    let mut it = read_unaligned(dest);
    let fmt = Format {
        this,
        base,
        fill: u16::from(fill),
        tm,
        kind: Kind::Char,
    };
    fmt.range(&mut it, first, last);
    write_unaligned(out, it);
    out
}

pub(in crate::misc) unsafe extern "win64" fn wide_do_put(
    this: *const TimePut,
    out: *mut OutputIterator,
    dest: *const OutputIterator,
    base: *mut c_void,
    _fill: u16,
    tm: *const Tm,
    spec: u8,
    modifier: u8,
) -> *mut OutputIterator {
    if this.is_null() || out.is_null() || dest.is_null() {
        return null_mut();
    }
    let mut it = read_unaligned(dest);
    format_one(this, &mut it, base, tm, Kind::Wide, spec, modifier);
    write_unaligned(out, it);
    out
}

pub(in crate::misc) unsafe extern "win64" fn wide_put(
    this: *const TimePut,
    out: *mut OutputIterator,
    dest: *const OutputIterator,
    base: *mut c_void,
    fill: u16,
    tm: *const Tm,
    spec: u8,
    modifier: u8,
) -> *mut OutputIterator {
    if this.is_null() || out.is_null() || dest.is_null() {
        return null_mut();
    }
    let fmt = Format {
        this,
        base,
        fill: u16::from(fill),
        tm,
        kind: Kind::Wide,
    };
    fmt.put(out, read_unaligned(dest), spec, modifier);
    out
}

// Keep the narrow Win64 fill arguments visible to the ABI guard scanner.
pub(in crate::misc) unsafe extern "win64" fn wide_range(
    this: *const TimePut,
    out: *mut OutputIterator,
    dest: *const OutputIterator,
    base: *mut c_void,
    fill: u16,
    tm: *const Tm,
    first: *const u16,
    last: *const u16,
) -> *mut OutputIterator {
    range16(this, out, dest, base, fill, tm, first, last, Kind::Wide)
}

pub(in crate::misc) unsafe extern "win64" fn short_range(
    this: *const TimePut,
    out: *mut OutputIterator,
    dest: *const OutputIterator,
    base: *mut c_void,
    fill: u16,
    tm: *const Tm,
    first: *const u16,
    last: *const u16,
) -> *mut OutputIterator {
    range16(this, out, dest, base, fill, tm, first, last, Kind::Short)
}

unsafe fn range16(
    this: *const TimePut,
    out: *mut OutputIterator,
    dest: *const OutputIterator,
    base: *mut c_void,
    fill: u16,
    tm: *const Tm,
    first: *const u16,
    last: *const u16,
    kind: Kind,
) -> *mut OutputIterator {
    if this.is_null() || out.is_null() || dest.is_null() {
        return null_mut();
    }
    let mut it = read_unaligned(dest);
    let fmt = Format {
        this,
        base,
        fill,
        tm,
        kind,
    };
    fmt.range(&mut it, first, last);
    write_unaligned(out, it);
    out
}

#[cfg(test)]
mod tests {
    use super::super::tests::{resolve, Storage, RUNTIMES};
    use super::*;
    use crate::misc::msvcp140::{BasicStreambuf, BasicStreambufW};
    use std::mem::{transmute, zeroed};

    // Calendar and specifier cases adapted from Wine 12.0-rc2
    // dlls/msvcp140/tests/msvcp140.c, copyright 2016 Daniel Lehman.
    const FEB: Tm = Tm {
        tm_sec: 56,
        tm_min: 34,
        tm_hour: 23,
        tm_mday: 1,
        tm_mon: 1,
        tm_year: 100,
        tm_wday: 2,
        tm_yday: 31,
        tm_isdst: 0,
    };

    #[test]
    fn time_put_char_iterator_sret_odd_pointers_and_sticky_eof() {
        for dll in RUNTIMES {
            let resolve = |name: &str| resolve(dll, name);
            unsafe {
                let ctor: unsafe extern "win64" fn(*mut TimePut) -> *mut TimePut = transmute(resolve(
                "??_F?$time_put@DV?$ostreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@QEAAXXZ",
            ));
                let range: unsafe extern "win64" fn(
                    *const TimePut,
                    *mut OutputIterator,
                    *const OutputIterator,
                    *mut c_void,
                    u8,
                    *const Tm,
                    *const u8,
                    *const u8,
                ) -> *mut OutputIterator = transmute(resolve(concat!(
                    "?put@?$time_put@DV?$ostreambuf_iterator@DU?$char_traits@D@std@@@",
                    "std@@@std@@QEBA?AV?$ostreambuf_iterator@DU?$char_traits@D@std@@@",
                    "2@V32@AEAVios_base@2@DPEBUtm@@PEBD3@Z"
                )));
                let put: unsafe extern "win64" fn(
                    *const TimePut,
                    *mut OutputIterator,
                    *const OutputIterator,
                    *mut c_void,
                    u8,
                    *const Tm,
                    u8,
                    u8,
                ) -> *mut OutputIterator = transmute(resolve(concat!(
                    "?put@?$time_put@DV?$ostreambuf_iterator@DU?$char_traits@D@std@@@",
                    "std@@@std@@QEBA?AV?$ostreambuf_iterator@DU?$char_traits@D@std@@@",
                    "2@V32@AEAVios_base@2@DPEBUtm@@DD@Z"
                )));
                let delete: unsafe extern "win64" fn(*mut TimePut) = transmute(resolve(
                "??1?$time_put@DV?$ostreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@MEAA@XZ",
            ));
                let mut storage = Storage::<26>::new();
                let this = storage.guest::<TimePut>();
                assert_eq!(ctor(this), this);
                assert_eq!(
                    read_field::<_, *const Ptr>(this, 0),
                    CHAR_TABLE.slots.as_ptr()
                );
                let mut calendar = Storage::<38>::new();
                let tm = calendar.guest::<Tm>();
                write_unaligned(tm, FEB);
                let mut cursor = Storage::<18>::new();
                let it = cursor.guest::<OutputIterator>();
                let mut sb: BasicStreambuf = zeroed();
                let expected = b" 1/23:11/02-34-56/2 05 05 2 05 00/1 % %#";
                let mut output = [0xa5u8; 64];
                let mut next = output.as_mut_ptr().add(1);
                let mut count = expected.len() as i32;
                sb.ipnext = &mut next;
                sb.ipcount = &mut count;
                write_unaligned(
                    it,
                    OutputIterator {
                        failed: 0,
                        buffer: (&raw mut sb).cast(),
                    },
                );
                let text = b"%Oe/%OH:%OI/%Om-%OM-%OS/%Ou %OU %OV %Ow %OW %Oy/%#d %% %#";
                assert_eq!(
                    range(
                        this,
                        it,
                        it,
                        null_mut(),
                        b' ',
                        tm,
                        text.as_ptr(),
                        text.as_ptr().add(text.len())
                    ),
                    it
                );
                assert_eq!(read_unaligned(it).failed, 0);
                assert_eq!(count, 0);
                assert_eq!(&output[1..1 + expected.len()], expected);
                assert_eq!(put(this, it, it, null_mut(), b' ', tm, b'Y', 0), it);
                assert_eq!(read_unaligned(it).failed, 1);
                count = 8;
                put(this, it, it, null_mut(), b' ', tm, b'm', 0);
                assert_eq!(count, 8);
                assert_eq!((output[0], output[expected.len() + 1]), (0xa5, 0xa5));
                delete(this);
                assert!(read_field::<_, Timevec>(this, NAMES).is_null());
                storage.check();
                calendar.check();
                cursor.check();
            }
        }
    }

    #[test]
    fn wide_named_snapshot_odd_utf16_and_invalid_tm() {
        for dll in RUNTIMES {
            let resolve = |name: &str| resolve(dll, name);
            unsafe {
                let ctor: unsafe extern "win64" fn(
                    *mut TimePut,
                    *const c_char,
                    usize,
                ) -> *mut TimePut = transmute(resolve(concat!(
                    "??0?$time_put@_WV?$ostreambuf_iterator@_WU?$char_traits@_W@std@@@",
                    "std@@@std@@IEAA@PEBD_K@Z"
                )));
                let range: unsafe extern "win64" fn(
                    *const TimePut,
                    *mut OutputIterator,
                    *const OutputIterator,
                    *mut c_void,
                    u16,
                    *const Tm,
                    *const u16,
                    *const u16,
                ) -> *mut OutputIterator = transmute(resolve(concat!(
                    "?put@?$time_put@_WV?$ostreambuf_iterator@_WU?$char_traits@_W@std@",
                    "@@std@@@std@@QEBA?AV?$ostreambuf_iterator@_WU?$char_traits@_W@",
                    "std@@@2@V32@AEAVios_base@2@_WPEBUtm@@PEB_W4@Z"
                )));
                let mut storage = Storage::<26>::new();
                let this = storage.guest::<TimePut>();
                assert_eq!(ctor(this, c"de-DE".as_ptr(), 4), this);
                assert_eq!(read_field::<_, u32>(this, 8), 4);
                assert_eq!(
                    read_field::<_, *const Ptr>(this, 0),
                    WIDE_TABLE.slots.as_ptr()
                );
                let mut sb: BasicStreambufW = zeroed();
                let mut output = Storage::<98>::new();
                let start = output.guest::<u16>();
                let mut next = start;
                let mut count = 48;
                sb.ipnext = &mut next;
                sb.ipcount = &mut count;
                let dest = OutputIterator {
                    failed: 0,
                    buffer: (&raw mut sb).cast(),
                };
                let mut result = dest;
                let tm = Tm { tm_mon: 2, ..FEB };
                let mut text = Storage::<46>::new();
                let begin = text.guest::<u16>();
                let mut end = begin;
                for unit in "→ %B %Y/%#月 %O".encode_utf16() {
                    write_unaligned(end, unit);
                    end = end.add(1);
                }
                with_locinfo(c"C".as_ptr(), |_| {
                    range(
                        this,
                        &mut result,
                        &dest,
                        null_mut(),
                        0x2134,
                        &tm,
                        begin,
                        end,
                    )
                })
                .unwrap();
                assert_eq!(result.failed, 0);
                let got: Vec<u16> = (0..(48 - count) as usize)
                    .map(|i| read_unaligned(start.add(i)))
                    .collect();
                assert_eq!(String::from_utf16(&got).unwrap(), "→ März 2000/%#月 %O");
                // A time-only picture must not even compute the unrelated year.
                // The saved German picture and its UTF-16 names still apply.
                let clock = Tm {
                    tm_year: i32::MAX,
                    tm_mon: i32::MAX,
                    tm_wday: -1,
                    ..FEB
                };
                let january = Tm {
                    tm_year: -1893,
                    tm_mon: 0,
                    tm_mday: 2,
                    tm_yday: 1,
                    ..FEB
                };
                for (input, spec) in [(&clock, b'X'), (&january, b'Y'), (&january, b'G')] {
                    wide_put(this, &mut result, &dest, null_mut(), 0, input, spec, 0);
                    assert_eq!(result.failed, 0);
                }
                let tail: Vec<u16> = (got.len()..(48 - count) as usize)
                    .map(|i| read_unaligned(start.add(i)))
                    .collect();
                assert_eq!(String::from_utf16(&tail).unwrap(), "23:34:5600070007");
                let old_count = count;
                let bad = Tm {
                    tm_mon: i32::MAX,
                    ..tm
                };
                let saved = errno::get();
                errno::set(0);
                wide_put(this, &mut result, &dest, null_mut(), 0, &bad, b'm', 0);
                assert_eq!(errno::get(), errno::EINVAL);
                errno::set(saved);
                assert_eq!(count, old_count);
                assert_eq!(result.failed, 0);
                range(this, &mut result, &dest, null_mut(), 0, &tm, end, begin);
                assert_eq!(result.failed, 1);
                assert_eq!(count, old_count);
                assert_eq!(dest.failed, 0);
                dtor(this);
                text.check();
                output.check();
                storage.check();
            }
        }
    }

    #[test]
    fn getcat_owns_a_snapshot_once_per_output_and_selects_distinct_vtables() {
        for dll in RUNTIMES {
            let resolve = |name: &str| resolve(dll, name);
            unsafe {
                for (code, table) in [("D", &CHAR_TABLE), ("G", &SHORT_TABLE), ("_W", &WIDE_TABLE)]
                {
                    let ty = format!(
                        "?$time_put@{code}V?$ostreambuf_iterator@{code}U?$char_traits@{code}@std@@@std@@@std@@"
                    );
                    let get: unsafe extern "win64" fn(*mut *const Facet, *const c_void) -> usize =
                        transmute(resolve(&format!(
                            "?_Getcat@{ty}SA_KPEAPEBVfacet@locale@2@PEBV42@@Z"
                        )));
                    assert_eq!(
                        resolve(&format!("??_7{ty}6B@")),
                        table.slots.as_ptr().cast()
                    );
                    let mut place = Storage::<10>::new();
                    let out = place.guest::<*const Facet>();
                    write_unaligned(out, null());
                    assert_eq!(get(null_mut(), null()), 5);
                    assert_eq!(get(out, null()), 5);
                    let p = read_unaligned(out);
                    assert!(!p.is_null());
                    assert_eq!(read_field::<_, *const Ptr>(p, 0), table.slots.as_ptr());
                    assert_eq!(read_field::<_, u32>(p, 8), 0);
                    assert!(!read_field::<_, Timevec>(p, NAMES).is_null());
                    assert_eq!(get(out, null()), 5);
                    assert_eq!(read_unaligned(out), p);
                    destroy(p.cast_mut().cast(), 1);
                    place.check();
                }
            }
        }
    }

    #[test]
    fn long_snapshot_fields_grow_for_both_widths_and_restore_errno() {
        unsafe {
            let saved = errno::get();
            let mut storage = Storage::<26>::new();
            let this = storage.guest();
            assert_eq!(wide_default(this), this);
            let names: Timevec = read_field(this, NAMES);
            // The VC11+ LC_TIME layout stores the seven w_wday_abbr
            // pointers at byte 352. Override one field for this invocation.
            let day = names
                .cast::<u8>()
                .add(352)
                .cast::<*const u16>()
                .add(FEB.tm_wday as usize);
            let previous = read_unaligned(day);
            let mut label = [b'X' as u16; 188];
            label[187] = 0;
            write_unaligned(day, label.as_ptr());
            let mut bytes = Vec::new();
            let mut wide = Vec::new();
            errno::set(errno::EINVAL);
            assert!(emit(names, &FEB, b"%a\0", time::_Strftime, |ch| bytes.push(ch)));
            assert_eq!(errno::get(), errno::EINVAL);
            assert!(emit(names, &FEB, b"%a\0", time::_Wcsftime, |ch| wide.push(ch)));
            assert_eq!(errno::get(), errno::EINVAL);
            assert_eq!(bytes, &label[..187]);
            assert_eq!(wide, bytes);
            write_unaligned(day, label.as_ptr().add(187));
            let mut empty = Vec::new();
            assert!(emit(names, &FEB, b"%a\0", time::_Wcsftime, |ch| empty.push(ch)));
            assert!(empty.is_empty());
            assert_eq!(errno::get(), errno::EINVAL);
            write_unaligned(day, previous);
            errno::set(saved);
            dtor(this);
            storage.check();
        }
    }

    unsafe extern "win64" fn narrow_percent(_this: *const c_void, ch: u16, default: u8) -> u8 {
        match ch {
            0x2603 => b'%',
            0x2604 => b'Y',
            _ => u8::try_from(ch).unwrap_or(default),
        }
    }

    #[test]
    fn short_range_uses_the_imbued_ctype_and_distinguishes_invalid_fields_from_badbit() {
        use super::super::{
            add_facet, id_value, new_locimp, register_slots, release_facet, FACET_TABLE, ID_CTYPE_G,
        };
        type Range = unsafe extern "win64" fn(
            *const TimePut,
            *mut OutputIterator,
            *const OutputIterator,
            *mut c_void,
            u16,
            *const Tm,
            *const u16,
            *const u16,
        ) -> *mut OutputIterator;
        for dll in RUNTIMES {
            unsafe {
                let range: Range = transmute(resolve(
                    dll,
                    concat!(
                        "?put@?$time_put@GV?$ostreambuf_iterator@GU?$char_traits@G@std@@@",
                        "std@@@std@@QEBA?AV?$ostreambuf_iterator@GU?$char_traits@G@std@@@",
                        "2@V32@AEAVios_base@2@GPEBUtm@@PEBG3@Z"
                    ),
                ));
                let saved = errno::get();
                let mut storage = Storage::<26>::new();
                let this = storage.guest();
                assert_eq!(short_default(this), this);
                let mut facet = Storage::<18>::new();
                let f = facet.guest();
                facet_ctor(f, 1);
                let mut slots = [Ptr(null()); 15];
                slots[..3].copy_from_slice(&FACET_TABLE.slots);
                slots[14] = Ptr(narrow_percent as *const ());
                register_slots(&slots);
                write_field(f, 0, slots.as_ptr());
                let imp = new_locimp(0);
                assert!(add_facet(imp, f, id_value(ID_CTYPE_G.0.get().cast())));
                let mut loc = [0, imp as usize];
                let mut ios_storage = Storage::<98>::new();
                let base = ios_storage.guest::<BasicIos>();
                write_unaligned(base, zeroed());
                write_field(base, offset_of!(BasicIos, ploc), &raw mut loc);
                let mut sb: BasicStreambufW = zeroed();
                let mut output = Storage::<82>::new();
                let begin = output.guest::<u16>();
                let mut next = begin;
                let mut count = 40;
                sb.ipnext = &mut next;
                sb.ipcount = &mut count;
                let dest = OutputIterator {
                    failed: 0,
                    buffer: (&raw mut sb).cast(),
                };
                let mut result = dest;
                let pattern: Vec<u16> = "☃☄ %J %% %m %E".encode_utf16().collect();
                let tm = Tm { tm_mon: 12, ..FEB };
                errno::set(0);
                assert_eq!(
                    range(
                        this,
                        &mut result,
                        &dest,
                        base.cast(),
                        0,
                        &tm,
                        pattern.as_ptr(),
                        pattern.as_ptr().add(pattern.len())
                    ),
                    &raw mut result
                );
                let units: Vec<u16> = (0..40 - count)
                    .map(|i| read_unaligned(begin.add(i as usize)))
                    .collect();
                assert_eq!(String::from_utf16(&units).unwrap(), "2000 %J % ? %E");
                assert_eq!(result.failed, 0);
                assert_eq!(read_field::<_, i32>(base, offset_of!(BasicIos, mystate)), 0);
                assert_eq!(errno::get(), 0);
                // A direct put forwards the invalid field to do_put.
                wide_do_put(this, &mut result, &dest, base.cast(), 0, &tm, b'm', 0);
                assert_eq!(read_field::<_, i32>(base, offset_of!(BasicIos, mystate)), 4);
                assert_eq!(errno::get(), errno::EINVAL);
                errno::set(saved);
                release_facet(imp.cast());
                facet_dtor(f);
                dtor(this);
                facet.check();
                storage.check();
                ios_storage.check();
                output.check();
            }
        }
    }

    unsafe extern "win64" fn custom_put(
        this: u64,
        out: u64,
        arg: u64,
        base: u64,
        fill: u64,
        tm: u64,
        spec: u64,
        modifier: u64,
    ) -> u64 {
        let dest = arg as *mut OutputIterator;
        let mut result = read_unaligned(dest);
        write_unaligned(
            base as *mut [u64; 7],
            [this, out, arg, fill, tm, spec, modifier],
        );
        write_unaligned(
            dest,
            OutputIterator {
                failed: 1,
                buffer: null_mut(),
            },
        );
        result.failed = 1;
        write_unaligned(out as *mut OutputIterator, result);
        out
    }

    #[test]
    fn derived_do_put_receives_all_eight_slots_and_an_isolated_argument() {
        unsafe {
            let mut storage = Storage::<26>::new();
            let this = storage.guest::<TimePut>();
            short_default(this);
            let mut slots = SHORT_TABLE.slots;
            slots[3] = Ptr(custom_put as *const ());
            crate::register_native_va(slots[3].0 as u64, slots[3].0 as usize);
            write_field(this, 0, slots.as_ptr());
            let mut observed = [0u64; 12];
            let dest = OutputIterator {
                failed: 0,
                buffer: (&raw mut observed).cast(),
            };
            let mut result = dest;
            let inconsistent_date = Tm {
                tm_wday: 8,
                tm_year: i32::MAX,
                ..FEB
            };
            for (spec, modifier, tm) in [
                (b'Y', b'O', &FEB),
                (b'Y', b'E', &FEB),
                (b'Y', b'Q', &FEB),
                (b'Y', b'#', &FEB),
                (b'V', b'O', &inconsistent_date),
            ] {
                observed.fill(0);
                let begin = [b'%' as u16, modifier as u16, spec as u16];
                short_range(
                    this,
                    &mut result,
                    &dest,
                    dest.buffer,
                    0xabcd,
                    tm,
                    begin.as_ptr(),
                    begin.as_ptr().add(begin.len()),
                );
                assert_eq!(result.failed, 1);
                assert_eq!(result.buffer, dest.buffer);
                assert_eq!(dest.failed, 0);
                assert_eq!(observed[0], this as u64);
                assert_ne!(observed[1], observed[2]);
                assert_ne!(observed[2], (&raw const dest) as u64);
                assert_eq!(observed[2] % 16, 0);
                assert_eq!(
                    &observed[3..7],
                    &[0xabcd, tm as *const Tm as u64, spec as u64, modifier as u64]
                );
            }
            dtor(this);
            storage.check();
        }
    }
}
