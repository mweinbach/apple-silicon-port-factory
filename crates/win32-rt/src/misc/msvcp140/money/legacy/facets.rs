// SPDX-License-Identifier: LGPL-2.1-or-later
// References: Microsoft VC9 xlocmon, current STL stl/inc/xlocmon, and
// Wine 12.0-rc2 dlls/msvcp{60,80,90}/*.spec. The iterator and locale
// layouts follow Wine msvcp90.h, Piotr Caban for CodeWeavers, 2010.

//! Monetary input and output facets in VC6, VC8 and VC9. These tables
//! contain a deleting destructor followed by the string and number
//! overloads. VC8 prepends an opaque iterator ownership word.

use super::super::{
    super::{
        input_iterator::InputIterator as In,
        locale::{
            self,
            legacy::{facet100_ctor, facet100_dtor, old::abi},
            OutputIterator as Out,
        },
        num_put::EarlyIterator,
        numeric, BasicIos,
    },
    deleting_dtor, get, heap, io, put, register_slots, write_field, Facet, Kind, Ptr, Table, FACET,
    MONETARY,
};
use std::{
    mem::MaybeUninit,
    ptr::{null, null_mut},
};

unsafe extern "win64" fn delete60(this: *mut Facet, flags: u32) -> *mut Facet {
    deleting_dtor(this, flags, |p| facet100_dtor(p))
}

const fn slots<const V: u32, const K: u8, const OUTPUT: bool>() -> [Ptr; 3] {
    let delete = if V == 60 {
        delete60 as *const ()
    } else {
        numeric::delete_early as *const ()
    };
    if OUTPUT {
        [
            Ptr(delete),
            Ptr(do_put::<V, K, true> as *const ()),
            Ptr(do_put::<V, K, false> as *const ()),
        ]
    } else {
        [
            Ptr(delete),
            Ptr(do_get::<V, K, true> as *const ()),
            Ptr(do_get::<V, K, false> as *const ()),
        ]
    }
}

macro_rules! tables {
    ($v:literal,$k:literal,$tag:literal,$get:ident,$put:ident) => {
        static $get: Table<3, 2> = Table::new(
            &raw const $get,
            [
                concat!(
                    ".?AV?$money_get@",
                    $tag,
                    "V?$istreambuf_iterator@",
                    $tag,
                    "U?$char_traits@",
                    $tag,
                    "@std@@@std@@@std@@"
                )
                .as_bytes(),
                FACET,
            ],
            slots::<$v, $k, false>(),
        );
        static $put: Table<3, 2> = Table::new(
            &raw const $put,
            [
                concat!(
                    ".?AV?$money_put@",
                    $tag,
                    "V?$ostreambuf_iterator@",
                    $tag,
                    "U?$char_traits@",
                    $tag,
                    "@std@@@std@@@std@@"
                )
                .as_bytes(),
                FACET,
            ],
            slots::<$v, $k, true>(),
        );
    };
}

tables!(60, b'D', "D", GET60_D, PUT60_D);
tables!(60, b'G', "G", GET60_G, PUT60_G);
tables!(80, b'D', "D", GET80_D, PUT80_D);
tables!(80, b'G', "G", GET80_G, PUT80_G);
tables!(80, b'W', "_W", GET80_W, PUT80_W);
tables!(90, b'D', "D", GET90_D, PUT90_D);
tables!(90, b'G', "G", GET90_G, PUT90_G);
tables!(90, b'W', "_W", GET90_W, PUT90_W);

fn table(version: u32, kind: Kind, output: bool) -> &'static Table<3, 2> {
    let pair = match (version, kind) {
        (60, Kind::Char) => [&GET60_D, &PUT60_D],
        (60, _) => [&GET60_G, &PUT60_G],
        (80, Kind::Char) => [&GET80_D, &PUT80_D],
        (80, Kind::Wide) => [&GET80_W, &PUT80_W],
        (80, Kind::Short) => [&GET80_G, &PUT80_G],
        (90, Kind::Char) => [&GET90_D, &PUT90_D],
        (90, Kind::Wide) => [&GET90_W, &PUT90_W],
        (90, Kind::Short) => [&GET90_G, &PUT90_G],
        _ => unreachable!(),
    };
    pair[usize::from(output)]
}

pub(super) fn register() {
    for version in [60, 80, 90] {
        for kind in [Kind::Char, Kind::Wide, Kind::Short] {
            for output in [false, true] {
                register_slots(&table(version, kind, output).slots);
            }
        }
    }
}

unsafe fn construct<const V: u32>(
    this: *mut Facet,
    info: *const u8,
    refs: usize,
    kind: Kind,
    output: bool,
) -> *mut Facet {
    let vt = table(V, kind, output).slots.as_ptr();
    if V == 60 {
        if !facet100_ctor(this, refs).is_null() {
            write_field(this, 0, vt);
        }
        this
    } else {
        numeric::construct_early(this, refs, vt, info.cast())
    }
}

pub(in crate::misc) unsafe extern "win64" fn from_info<
    const V: u32,
    const K: u8,
    const OUTPUT: bool,
>(
    this: *mut Facet,
    info: *const u8,
    refs: usize,
) -> *mut Facet {
    construct::<V>(this, info, refs, io::kind::<K>(), OUTPUT)
}

pub(in crate::misc) unsafe extern "win64" fn refs<const V: u32, const K: u8, const OUTPUT: bool>(
    this: *mut Facet,
    refs: usize,
) -> *mut Facet {
    if V == 60 {
        return from_info::<V, K, OUTPUT>(this, null(), refs);
    }
    locale::with_locinfo(c"C".as_ptr(), |info| {
        from_info::<V, K, OUTPUT>(this, info, refs)
    })
    .unwrap_or(null_mut())
}

pub(in crate::misc) unsafe extern "win64" fn default_ctor<
    const V: u32,
    const K: u8,
    const OUTPUT: bool,
>(
    this: *mut Facet,
) {
    refs::<V, K, OUTPUT>(this, 0);
}

pub(in super::super) unsafe fn make<const V: u32>(
    kind: Kind,
    output: bool,
    out: *mut *const Facet,
    loc: *const usize,
    active: bool,
) -> usize {
    if !out.is_null() && out.read_unaligned().is_null() {
        let size = if V == 60 { 16 } else { 24 };
        let p = heap::malloc(size).cast::<Facet>();
        if !p.is_null() {
            let init = |info| construct::<V>(p, info, 0, kind, output);
            let obj = if active {
                init(null())
            } else {
                locale::with_locinfo(abi::<V>().locale_name(loc), init).unwrap_or(null_mut())
            };
            if obj.is_null() {
                heap::free(p.cast());
            } else {
                out.write_unaligned(obj);
            }
        }
    }
    MONETARY
}

pub(in crate::misc) unsafe extern "win64" fn getcat80<const K: u8, const OUTPUT: bool>(
    out: *mut *const Facet,
) -> usize {
    make::<80>(io::kind::<K>(), OUTPUT, out, null(), false)
}

pub(in crate::misc) unsafe extern "win64" fn getcat90<const K: u8, const OUTPUT: bool>(
    out: *mut *const Facet,
    loc: *const usize,
) -> usize {
    make::<90>(io::kind::<K>(), OUTPUT, out, loc, false)
}

#[repr(C)]
struct Input {
    container: MaybeUninit<usize>,
    body: In,
}

impl Input {
    unsafe fn load(version: u32, kind: Kind, p: *const In) -> Self {
        if version == 80 && !p.is_null() {
            Self {
                container: p.cast::<MaybeUninit<usize>>().read_unaligned(),
                body: In::load(p.cast::<u8>().add(8).cast(), kind),
            }
        } else {
            Self {
                container: MaybeUninit::new(0),
                body: In::load(p, kind),
            }
        }
    }
    fn address(&mut self, version: u32) -> *mut In {
        if version == 80 {
            (self as *mut Self).cast()
        } else {
            &raw mut self.body
        }
    }
    unsafe fn store(self, version: u32, out: *mut In) {
        if version == 80 {
            out.cast::<Self>().write_unaligned(self);
        } else {
            out.write_unaligned(self.body);
        }
    }
}

// Public get/put take the iterators by value, even if the exported
// virtual is implemented by a guest subclass. Do not pass the caller's
// original iterator storage to that virtual.
pub(in crate::misc) unsafe extern "win64" fn get_public<
    const V: u32,
    const K: u8,
    const TEXT: bool,
>(
    this: *const Facet,
    out: *mut In,
    first: *const In,
    last: *const In,
    intl: u32,
    ios: *const BasicIos,
    state: *mut i32,
    value: *mut u8,
) -> *mut In {
    let p = numeric::slot(this, if TEXT { 1 } else { 2 });
    if p == 0
        || out.is_null()
        || first.is_null()
        || ios.is_null()
        || state.is_null()
        || value.is_null()
    {
        return null_mut();
    }
    let kind = io::kind::<K>();
    let mut a = Input::load(V, kind, first);
    let mut b = Input::load(V, kind, last);
    crate::call_guest8(
        p,
        this as u64,
        out as u64,
        a.address(V) as u64,
        b.address(V) as u64,
        intl as u8 as u64,
        ios as u64,
        state as u64,
        value as u64,
    );
    out
}

pub(in crate::misc) unsafe extern "win64" fn do_get<const V: u32, const K: u8, const TEXT: bool>(
    _this: *const Facet,
    out: *mut In,
    first: *const In,
    last: *const In,
    intl: u32,
    ios: *const BasicIos,
    state: *mut i32,
    value: *mut u8,
) -> *mut In {
    if out.is_null() || first.is_null() || ios.is_null() || state.is_null() || value.is_null() {
        return null_mut();
    }
    let kind = io::kind::<K>();
    let mut a = Input::load(V, kind, first);
    let mut b = Input::load(V, kind, last);
    get::read_early::<V>(
        kind,
        &mut a.body,
        &mut b.body,
        intl as u8 != 0,
        ios,
        state,
        value,
        Some(TEXT),
    );
    a.store(V, out);
    out
}

pub(in crate::misc) unsafe extern "win64" fn get_field<const V: u32, const K: u8>(
    _this: *const Facet,
    out: *mut u8,
    first: *mut In,
    last: *mut In,
    intl: u32,
    ios: *const BasicIos,
) -> *mut u8 {
    if out.is_null() || first.is_null() || ios.is_null() {
        return null_mut();
    }
    let kind = io::kind::<K>();
    let mut a = Input::load(V, kind, first);
    let mut b = Input::load(V, kind, last);
    let result = get::read_early::<V>(
        kind,
        &mut a.body,
        &mut b.body,
        intl as u8 != 0,
        ios,
        null_mut(),
        out,
        None,
    );
    a.store(V, first);
    if !last.is_null() && last != first {
        b.store(V, last);
    }
    if result {
        out
    } else {
        null_mut()
    }
}

// A long double is a binary64 Win64 stack argument in position seven.
// Keep it as bits so that a native call never reads a floating register.
pub(in crate::misc) unsafe extern "win64" fn put_public<
    const V: u32,
    const K: u8,
    const TEXT: bool,
>(
    this: *const Facet,
    out: *mut Out,
    first: *const Out,
    intl: u32,
    ios: *mut BasicIos,
    fill: u32,
    word: u64,
) -> *mut Out {
    let p = numeric::slot(this, if TEXT { 1 } else { 2 });
    if p == 0 || out.is_null() || first.is_null() || ios.is_null() || (TEXT && word == 0) {
        return null_mut();
    }
    let mut a = EarlyIterator::load(first, V);
    let fill = if K == b'D' {
        fill as u8 as u64
    } else {
        fill as u16 as u64
    };
    crate::call_guest8(
        p,
        this as u64,
        out as u64,
        a.address(V) as u64,
        intl as u8 as u64,
        ios as u64,
        fill,
        word,
        0,
    );
    out
}

pub(in crate::misc) unsafe extern "win64" fn do_put<const V: u32, const K: u8, const TEXT: bool>(
    _this: *const Facet,
    out: *mut Out,
    first: *const Out,
    intl: u32,
    ios: *mut BasicIos,
    fill: u32,
    word: u64,
) -> *mut Out {
    let value = if TEXT {
        put::Source::Text(word as *const u8)
    } else {
        put::Source::Number(f64::from_bits(word))
    };
    put::write_early::<V>(
        io::kind::<K>(),
        out,
        first,
        intl as u8 != 0,
        ios,
        fill as u16,
        value,
    )
}

pub(in crate::misc) unsafe extern "win64" fn put_field<const V: u32, const K: u8>(
    _this: *const Facet,
    out: *mut Out,
    first: *const Out,
    intl: u32,
    ios: *mut BasicIos,
    fill: u32,
    negative: u32,
    text: *mut u8,
) -> *mut Out {
    if text.is_null() {
        return null_mut();
    }
    let value = put::Source::Digits(text, negative as u8 != 0);
    let result = put::write_early::<V>(
        io::kind::<K>(),
        out,
        first,
        intl as u8 != 0,
        ios,
        fill as u16,
        value,
    );
    // _Putmfld takes its final string by value. MSVC transfers the
    // lifetime of this indirect argument to the callee.
    abi::<V>().destroy_units(text, if K == b'D' { 1 } else { 2 });
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::msvcp140::{
        ios::legacy as ios, locale::legacy::old::classic, read_field, streambuf::legacy as sb,
    };

    unsafe fn round_trip<const V: u32, const K: u8>() {
        let wide = K != b'D';
        let unit = if wide { 2 } else { 1 };
        let prefix = if V == 80 { 8 } else { 0 };
        let mut facet_storage = [0x44u8; 26];
        let facet = facet_storage.as_mut_ptr().add(1).cast::<Facet>();
        let mut stream = [0u8; 114];
        let buffer = stream.as_mut_ptr().add(1).cast();
        sb::init_empty::<V>(buffer);
        let mut io = [0u8; 74];
        let base = io.as_mut_ptr().add(1).cast::<BasicIos>();
        let c = classic::<V>();
        if V == 60 {
            write_field(base, 56, c.read_unaligned());
        } else {
            write_field(base, 64, c);
        }
        ios::set_width(V, base, 8);
        let mut data = [0x7bu8; 22];
        let begin = data.as_mut_ptr().add(1);
        if wide {
            sb::wide_setp::<V>(buffer.cast(), begin.cast(), begin.add(16).cast());
        } else {
            sb::char_setp::<V>(buffer, begin, begin.add(8));
        }

        assert_eq!(refs::<V, K, true>(facet, 0x100000001), facet);
        assert_eq!(read_field::<_, usize>(facet, 8), 0x100000001);
        assert_eq!(facet_storage[if V == 60 { 17 } else { 25 }], 0x44);
        let mut arg = [0u8; 26];
        let first = arg.as_mut_ptr().add(1);
        if prefix > 0 {
            first.write(0x88);
        }
        write_field(first, prefix + 8, buffer);
        let mut result = [0xbcu8; 26];
        let out = result.as_mut_ptr().add(1);
        let v = put_public::<V, K, false>(
            facet,
            out.cast(),
            first.cast(),
            0,
            base,
            0xcafe005f,
            (-123f64).to_bits(),
        );
        assert_eq!(v.cast::<u8>(), out);
        assert_eq!(ios::width(V, base), 0);
        assert_eq!(out.add(prefix).read(), 0);
        if prefix != 0 {
            assert_eq!(out.read(), 0x88);
        }
        assert_eq!(result[prefix + 17], 0xbc);
        for (i, b) in b"____-123".iter().enumerate() {
            assert_eq!(begin.add(i * unit).read(), *b);
            if wide {
                assert_eq!(begin.add(i * unit + 1).read(), 0);
            }
        }
        assert_eq!([data[0], data[1 + 8 * unit]], [0x7b; 2]);

        // Output iterator failure must be local to the returned value.
        assert_eq!(
            put_public::<V, K, false>(facet, v, first.cast(), 0, base, 32, 0),
            v
        );
        assert_eq!(out.add(prefix).read(), 1);
        assert_eq!(first.add(prefix).read(), 0);
        facet100_dtor(facet);

        assert_eq!(refs::<V, K, false>(facet, 0), facet);
        let reset = |at: usize| {
            let start = begin.add(at * unit);
            let end = begin.add(8 * unit);
            if wide {
                sb::wide_setg::<V>(buffer.cast(), start.cast(), start.cast(), end.cast());
            } else {
                sb::char_setg::<V>(buffer, start, start, end);
            }
        };
        reset(4);
        write_field(first, prefix, buffer);
        write_field(first, prefix + 8, 0usize);
        let end = [0u8; 24];
        let mut state = 0x10;
        let mut val = 1.0f64;
        let read = |state: &mut i32, val: &mut f64| {
            get_public::<V, K, false>(
                facet,
                out.cast(),
                first.cast(),
                end.as_ptr().cast(),
                0,
                base,
                state,
                (val as *mut f64).cast(),
            )
        };
        assert_eq!(read(&mut state, &mut val), out.cast());
        assert_eq!(val, -123.0);
        assert_eq!(state, 0x11);
        assert_eq!(read_field::<_, usize>(out, prefix), 0);
        assert_eq!(read_field::<_, usize>(first, prefix), buffer as usize);
        if prefix > 0 {
            assert_eq!(out.read(), 0x88);
        }

        reset(4);
        let mut dst = [0u8; 42];
        let text = dst.as_mut_ptr().add(1);
        assert_eq!(
            get_field::<V, K>(facet, text, first.cast(), null_mut(), 0, base),
            text
        );
        assert_eq!(abi::<V>().take_units::<u8>(text).unwrap(), b"-123");
        assert_eq!(read_field::<_, usize>(first, prefix), 0);

        reset(0);
        write_field(first, prefix, buffer);
        write_field(first, prefix + 8, 0usize);
        state = 0x10;
        val = 45.0;
        assert_eq!(read(&mut state, &mut val), out.cast());
        assert_eq!(val, 45.0);
        assert_eq!(state, 0x12);
        assert_eq!([result[0], result[prefix + 17]], [0xbc; 2]);
        facet100_dtor(facet);
    }

    #[test]
    fn money_minor_units_round_trip_through_legacy_buffers_and_odd_iterators() {
        unsafe {
            round_trip::<60, b'D'>();
            round_trip::<60, b'G'>();
            round_trip::<80, b'D'>();
            round_trip::<80, b'G'>();
            round_trip::<80, b'W'>();
            round_trip::<90, b'D'>();
            round_trip::<90, b'G'>();
            round_trip::<90, b'W'>();
        }
    }
}
