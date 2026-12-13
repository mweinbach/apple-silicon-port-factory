// SPDX-License-Identifier: LGPL-2.1-or-later
// ABI references: Microsoft STL vs-2019-16.5 stl/inc/xlocmon and
// Wine 12.0-rc2 dlls/msvcp_win/msvcp_win.spec.

//! Shared Win64 money_get and money_put facets. These two classes have
//! no data following locale::facet. The overload for a basic_string is
//! first in the MSVC vtable, followed by the long double overload.

use super::{
    super::{facet_deleting_dtor, numeric},
    facet_decref, facet_incref, get, locale, put, register_slots, BasicString, Facet, Kind,
    Pattern, Ptr, Table, FACET, MONETARY,
};
use crate::ucrt::heap;
use std::mem::size_of;

pub(super) const SHOW_BASE: i32 = 0x0008;
pub(super) const ATOMS: &[u8] = b"0123456789-\0";

pub(super) const fn kind<const K: u8>() -> Kind {
    match K {
        b'D' => Kind::Char,
        b'W' => Kind::Wide,
        b'G' => Kind::Short,
        _ => panic!("invalid MSVC character type"),
    }
}

macro_rules! iterator_table {
    ($name:ident, $dir:ident, $iterator:literal, $tag:literal, $code:literal) => {
        static $name: Table<5, 2> = Table::new(
            &raw const $name,
            [
                concat!(
                    ".?AV?$money_",
                    stringify!($dir),
                    "@",
                    $tag,
                    "V?$",
                    $iterator,
                    "streambuf_iterator@",
                    $tag,
                    "U?$char_traits@",
                    $tag,
                    "@std@@@std@@@std@@"
                )
                .as_bytes(),
                FACET,
            ],
            [
                Ptr(facet_deleting_dtor as *const ()),
                Ptr(facet_incref as *const ()),
                Ptr(facet_decref as *const ()),
                Ptr($dir::text::<$code> as *const ()),
                Ptr($dir::number::<$code> as *const ()),
            ],
        );
    };
}

iterator_table!(GET_D, get, "i", "D", b'D');
iterator_table!(GET_W, get, "i", "_W", b'W');
iterator_table!(GET_G, get, "i", "G", b'G');
iterator_table!(PUT_D, put, "o", "D", b'D');
iterator_table!(PUT_W, put, "o", "_W", b'W');
iterator_table!(PUT_G, put, "o", "G", b'G');

pub(super) fn register() {
    for table in [&GET_D, &GET_W, &GET_G, &PUT_D, &PUT_W, &PUT_G] {
        register_slots(&table.slots);
    }
}

pub(super) unsafe fn getcat<const V: u32>(
    kind: Kind,
    output: bool,
    out: *mut *const Facet,
) -> usize {
    if V <= 90 {
        return super::legacy::facets::make::<V>(kind, output, out, std::ptr::null(), true);
    }
    if V < 140 {
        return usize::MAX;
    }
    if !out.is_null() && out.read_unaligned().is_null() {
        let table = match (kind, output) {
            (Kind::Char, false) => &GET_D,
            (Kind::Wide, false) => &GET_W,
            (Kind::Short, false) => &GET_G,
            (Kind::Char, true) => &PUT_D,
            (Kind::Wide, true) => &PUT_W,
            (Kind::Short, true) => &PUT_G,
        };
        let obj = heap::malloc(size_of::<Facet>()).cast::<Facet>();
        out.write_unaligned(numeric::construct(obj, 0, table.slots.as_ptr()));
    }
    MONETARY
}

// A guest subclass can override any punctuation method independently.
// Call through the facet's vptr, preserving the separate hidden return
// buffers for both basic_string<T> and money_base::pattern.
pub(super) struct Punctuation {
    kind: Kind,
    facet: *const Facet,
    owned: bool,
    old: Option<locale::legacy::Old>,
}

impl Punctuation {
    unsafe fn key(kind: Kind, intl: bool) -> usize {
        let key = match (kind, intl) {
            (Kind::Char, false) => &locale::ID_MONEYPUNCT_D,
            (Kind::Wide, false) => &locale::ID_MONEYPUNCT_W,
            (Kind::Short, false) => &locale::ID_MONEYPUNCT_G,
            (Kind::Char, true) => &locale::ID_MONEYPUNCT_INTL_D,
            (Kind::Wide, true) => &locale::ID_MONEYPUNCT_INTL_W,
            (Kind::Short, true) => &locale::ID_MONEYPUNCT_INTL_G,
        };
        locale::id_value(key.0.get().cast())
    }

    pub(super) unsafe fn acquire_early<const V: u32>(
        loc: numeric::EarlyLocale,
        kind: Kind,
        intl: bool,
    ) -> Option<Self> {
        let id = Self::key(kind, intl);
        let mut facet = loc.old.locale_getfacet(loc.raw, id).cast_const();
        let owned = facet.is_null();
        if owned {
            facet = super::legacy::punct::create::<V>(kind, intl, loc.raw);
            if facet.is_null() {
                return None;
            }
        }
        Some(Self {
            kind,
            facet,
            owned,
            old: Some(loc.old),
        })
    }

    pub(super) unsafe fn acquire(loc: *const [usize; 2], kind: Kind, intl: bool) -> Option<Self> {
        let id = Self::key(kind, intl);
        let mut facet = locale::locale_getfacet(loc, id).cast_const();
        let owned = facet.is_null();
        if owned {
            super::getcat::<140>(kind, intl, &mut facet, loc.cast());
            if facet.is_null() {
                return None;
            }
        }
        Some(Self {
            kind,
            facet,
            owned,
            old: None,
        })
    }

    unsafe fn call(&self, slot: usize, result: u64) -> Option<u64> {
        // VC6/8/9 do not have the two virtual reference-count methods.
        let index = if self.old.is_some() { slot - 2 } else { slot };
        let method = numeric::slot(self.facet, index);
        if method == 0 {
            return None;
        }
        Some(crate::call_guest8(
            method,
            self.facet as u64,
            result,
            0,
            0,
            0,
            0,
            0,
            0,
        ))
    }

    unsafe fn scalar(&self, slot: usize) -> Option<u16> {
        let word = self.call(slot, 0)?;
        Some(if self.kind == Kind::Char {
            (word as u8).into()
        } else {
            word as u16
        })
    }

    unsafe fn string<T: Copy + Default + Eq>(&self, slot: usize) -> Option<Vec<T>> {
        if let Some(old) = self.old {
            let mut raw = [0u8; 40];
            let out = raw.as_mut_ptr();
            if self.call(slot, out as u64)? != out as u64 {
                return None;
            }
            return old.take_units(out);
        }
        let mut value = BasicString::default();
        let out = (&raw mut value) as u64;
        if self.call(slot, out)? != out {
            return None;
        }
        value.into_units()
    }

    unsafe fn units(&self, slot: usize) -> Option<Vec<u16>> {
        if self.kind == Kind::Char {
            Some(
                self.string::<u8>(slot)?
                    .into_iter()
                    .map(u16::from)
                    .collect(),
            )
        } else {
            self.string::<u16>(slot)
        }
    }

    pub(super) unsafe fn decimal(&self) -> Option<u16> {
        self.scalar(3)
    }

    pub(super) unsafe fn thousands(&self) -> Option<u16> {
        self.scalar(4)
    }

    pub(super) unsafe fn grouping(&self) -> Option<Vec<u8>> {
        self.string(5)
    }

    pub(super) unsafe fn symbol(&self) -> Option<Vec<u16>> {
        self.units(6)
    }

    pub(super) unsafe fn sign(&self, negative: bool) -> Option<Vec<u16>> {
        self.units(if negative { 8 } else { 7 })
    }

    pub(super) unsafe fn digits(&self) -> Option<i32> {
        self.call(9, 0).map(|v| v as i32)
    }

    pub(super) unsafe fn pattern(&self, negative: bool) -> Option<Pattern> {
        let mut value = [0u8; 4];
        let out = (&raw mut value) as u64;
        (self.call(if negative { 11 } else { 10 }, out)? == out).then_some(value)
    }
}

impl Drop for Punctuation {
    fn drop(&mut self) {
        if self.owned {
            unsafe {
                if self.old.is_some() {
                    super::legacy::punct::destroy(self.facet.cast_mut());
                    heap::free(self.facet.cast_mut().cast());
                } else if self.kind == Kind::Char {
                    super::delete::<u8>(self.facet.cast_mut().cast(), 1);
                } else {
                    super::delete::<u16>(self.facet.cast_mut().cast(), 1);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super as money;
    use super::super::super::{
        input_iterator::InputIterator as Input, locale::OutputIterator as Output, BasicIos,
        BasicStreambuf, Locimp,
    };
    use super::super::{facet_ctor, read_field, write_field, Punct};
    use super::*;
    use crate::misc::msvcp_win;
    use std::{
        mem::{offset_of, transmute},
        ptr::{self, null, null_mut},
    };

    const KINDS: [Kind; 3] = [Kind::Char, Kind::Wide, Kind::Short];

    #[test]
    fn registered_iterator_ids_select_six_distinct_tables() {
        unsafe {
            let mut ids = Vec::new();
            let mut tables = Vec::new();
            for (kind, tag, input, output) in [
                (
                    Kind::Char,
                    "D",
                    &locale::ID_MONEY_GET_D,
                    &locale::ID_MONEY_PUT_D,
                ),
                (
                    Kind::Wide,
                    "_W",
                    &locale::ID_MONEY_GET_W,
                    &locale::ID_MONEY_PUT_W,
                ),
                (
                    Kind::Short,
                    "G",
                    &locale::ID_MONEY_GET_G,
                    &locale::ID_MONEY_PUT_G,
                ),
            ] {
                for (direction, prefix, key) in [("get", "i", input), ("put", "o", output)] {
                    let name = format!("?id@?$money_{direction}@{tag}V?${prefix}streambuf_iterator@{tag}U?$char_traits@{tag}@std@@@std@@@std@@2V0locale@2@A");
                    let mut found = msvcp_win::EXTRA_EXPORTS
                        .iter()
                        .filter(|entry| entry.name == name);
                    let address = found.next().unwrap().ptr.0;
                    assert!(found.next().is_none());
                    assert_eq!(address, ptr::from_ref(key).cast());
                    let id = locale::id_value(address.cast_mut().cast());
                    assert!(id != 0 && !ids.contains(&id));
                    ids.push(id);
                    let mut storage = [0u8; 10];
                    let destination = storage.as_mut_ptr().add(1).cast::<*const Facet>();
                    let factory = if direction == "get" {
                        get::getcat::<140>
                    } else {
                        put::getcat::<140>
                    };
                    assert_eq!(factory(kind, destination), MONETARY);
                    let p = destination.read_unaligned();
                    assert!(!p.is_null());
                    assert_eq!(factory(kind, destination), MONETARY);
                    assert_eq!(destination.read_unaligned(), p);
                    assert_eq!(read_field::<_, usize>(p, 8), 0);
                    let table = read_field::<_, *const Ptr>(p, 0);
                    assert!(!tables.contains(&table));
                    tables.push(table);
                    for i in 0..5 {
                        assert!(!table.add(i).read_unaligned().0.is_null());
                    }
                    facet_deleting_dtor(p.cast_mut(), 1);
                    assert_eq!([storage[0], storage[9]], [0, 0]);
                }
            }
        }
    }

    unsafe extern "win64" fn decimal_override(
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
    ) -> u64 {
        0xdead_beef_0000_002c
    }

    // Install a real punctuation snapshot with a single guest override.
    // Use distinct keys and number of digits for international mode.
    unsafe fn with_stream(kind: Kind, intl: bool, f: impl FnOnce(*mut BasicIos)) {
        let mut values = money::localeconv().read_unaligned();
        let grouping = [3u8, 2, 0];
        let currency = [85u16, 83, 68, 0];
        let empty = [0u16];
        let sign = [40u16, 41, 0];
        let sep = [46u16, 0];
        values.mon_grouping = grouping.as_ptr();
        values.currency_symbol = c"USD".as_ptr().cast();
        values.int_curr_symbol = c"USD".as_ptr().cast();
        values.positive_sign = c"".as_ptr().cast();
        values.negative_sign = c"()".as_ptr().cast();
        values.mon_thousands_sep = c".".as_ptr().cast();
        values.w_currency_symbol = currency.as_ptr();
        values.w_int_curr_symbol = currency.as_ptr();
        values.w_positive_sign = empty.as_ptr();
        values.w_negative_sign = sign.as_ptr();
        values.w_mon_thousands_sep = sep.as_ptr();
        values.p_sign_posn = 1;
        values.n_sign_posn = 0;
        values.p_cs_precedes = 1;
        values.n_cs_precedes = 1;
        values.p_sep_by_space = 1;
        values.n_sep_by_space = 1;
        values.frac_digits = 2;
        values.int_frac_digits = 3;
        let mut raw = [0u8; 122];
        let p = raw.as_mut_ptr().add(1).cast::<Facet>();
        facet_ctor(p, 1);
        let mut slots = money::table(kind, intl).slots;
        slots[3] = Ptr(decimal_override as *const ());
        register_slots(&slots);
        write_field(p, 0, slots.as_ptr());
        if kind == Kind::Char {
            assert!(money::snapshot(
                p.cast::<Punct<u8>>(),
                kind,
                intl,
                false,
                &values
            ));
        } else {
            assert!(money::snapshot(
                p.cast::<Punct<u16>>(),
                kind,
                intl,
                false,
                &values
            ));
        }
        let key = match (kind, intl) {
            (Kind::Char, false) => &locale::ID_MONEYPUNCT_D,
            (Kind::Wide, false) => &locale::ID_MONEYPUNCT_W,
            (Kind::Short, false) => &locale::ID_MONEYPUNCT_G,
            (Kind::Char, true) => &locale::ID_MONEYPUNCT_INTL_D,
            (Kind::Wide, true) => &locale::ID_MONEYPUNCT_INTL_W,
            (Kind::Short, true) => &locale::ID_MONEYPUNCT_INTL_G,
        };
        let index = locale::id_value(key.0.get().cast());
        let mut vector = vec![null_mut(); index + 1];
        vector[index] = p;
        let mut imp = [0u8; size_of::<Locimp>() + 1];
        let obj = imp.as_mut_ptr().add(1).cast::<Locimp>();
        // The fixture owns one reference even if guest callbacks replace
        // ios_base's locale while a monetary operation is in progress.
        facet_ctor(obj.cast(), 1);
        write_field(obj, offset_of!(Locimp, facetvec), vector.as_mut_ptr());
        write_field(obj, offset_of!(Locimp, facetcount), vector.len());
        write_field(obj, offset_of!(Locimp, name), c"C".as_ptr());
        let mut loc = [0usize, obj as usize];
        let mut storage = [0u8; size_of::<BasicIos>() + 1];
        let ios = storage.as_mut_ptr().add(1).cast::<BasicIos>();
        write_field(ios, offset_of!(BasicIos, ploc), &raw mut loc);
        f(ios);
        assert_eq!(read_field::<_, u32>(obj, 8), 1);
        assert_eq!(read_field::<_, u32>(p, 8), 1);
        if kind == Kind::Char {
            money::delete::<u8>(p.cast(), 0);
        } else {
            money::delete::<u16>(p.cast(), 0);
        }
    }

    unsafe fn guest_string(kind: Kind, dst: *mut BasicString, text: &str) {
        let data = text.encode_utf16().collect::<Vec<_>>();
        let p = if kind == Kind::Char {
            BasicString::construct(dst, text.as_ptr(), text.len(), true)
        } else {
            BasicString::construct(dst, data.as_ptr(), data.len(), true)
        };
        assert_eq!(p, dst);
    }

    unsafe fn take_string(kind: Kind, src: *const BasicString) -> String {
        let value = src.read_unaligned();
        if kind == Kind::Char {
            String::from_utf8(value.into_units().unwrap()).unwrap()
        } else {
            String::from_utf16(&value.into_units().unwrap()).unwrap()
        }
    }

    type Read<T> = unsafe extern "win64" fn(
        *const Facet,
        *mut Input,
        *const Input,
        *const Input,
        u8,
        *const BasicIos,
        *mut i32,
        *mut T,
    ) -> *mut Input;

    unsafe fn parse(
        kind: Kind,
        ios: *mut BasicIos,
        intl: bool,
        source: &str,
        as_text: bool,
        flags: i32,
    ) -> (String, i32, Option<u16>) {
        let mut bytes = vec![0u8; 2 + source.len() * 2];
        let mut next = bytes.as_mut_ptr().add(1);
        for (i, ch) in source.bytes().enumerate() {
            if kind == Kind::Char {
                next.add(i).write(ch)
            } else {
                next.cast::<u16>().add(i).write_unaligned(u16::from(ch))
            }
        }
        let mut left = source.len() as i32;
        let mut storage = [0u8; size_of::<BasicStreambuf>() + 1];
        let buf = storage.as_mut_ptr().add(1).cast::<BasicStreambuf>();
        write_field(buf, offset_of!(BasicStreambuf, ignext), &raw mut next);
        write_field(buf, offset_of!(BasicStreambuf, igcount), &raw mut left);
        write_field(ios, offset_of!(BasicIos, fmtfl), flags);
        let mut args = [0u8; 50];
        let first = args.as_mut_ptr().add(1).cast::<Input>();
        let last = first.add(1);
        let out = first.add(2);
        first.write_unaligned(Input {
            buffer: buf.cast(),
            ..Input::default()
        });
        let mut raw = [0xa5u8; 34];
        let dest = raw.as_mut_ptr().add(1);
        let mut bits = [0u8; 6];
        let state = bits.as_mut_ptr().add(1).cast::<i32>();
        state.write_unaligned(0x40);
        let mut facet = null();
        assert_eq!(get::getcat::<140>(kind, &mut facet), MONETARY);
        let vt: *const Ptr = read_field(facet, 0);
        let value = if as_text {
            let call: Read<BasicString> = transmute(vt.add(3).read_unaligned().0);
            guest_string(kind, dest.cast(), "preserve");
            assert_eq!(
                call(
                    facet,
                    out,
                    first,
                    last,
                    intl.into(),
                    ios,
                    state,
                    dest.cast()
                ),
                out
            );
            take_string(kind, dest.cast())
        } else {
            let call: Read<f64> = transmute(vt.add(4).read_unaligned().0);
            dest.cast::<f64>().write_unaligned(321.0);
            assert_eq!(
                call(
                    facet,
                    out,
                    first,
                    last,
                    intl.into(),
                    ios,
                    state,
                    dest.cast()
                ),
                out
            );
            dest.cast::<f64>().read_unaligned().to_string()
        };
        assert_eq!(
            (first.read_unaligned().got, last.read_unaligned().got),
            (0, 0)
        );
        assert_eq!([raw[0], raw[33]], [0xa5; 2]);
        assert_eq!([args[0], args[49], bits[0], bits[5]], [0; 4]);
        let lookahead = out.read_unaligned().peek(kind);
        assert_eq!(left == 0, lookahead.is_none());
        facet_deleting_dtor(facet.cast_mut(), 1);
        (value, state.read_unaligned(), lookahead)
    }

    #[test]
    fn input_uses_virtual_decimal_sign_suffix_and_grouping_with_lookahead() {
        unsafe {
            for kind in KINDS {
                with_stream(kind, false, |ios| {
                    let read = |s, text, flags| parse(kind, ios, false, s, text, flags);
                    assert_eq!(
                        read("(USD 12.34.567,89)!", true, SHOW_BASE),
                        ("-123456789".into(), 0x40, Some(33))
                    );
                    assert_eq!(
                        read("USD 15", false, SHOW_BASE),
                        ("1500".into(), 0x41, None)
                    );
                    assert_eq!(read("( 45)", false, 0), ("-4500".into(), 0x41, None));
                    assert_eq!(read("USD ,35", false, SHOW_BASE), ("35".into(), 0x41, None));
                    assert_eq!(
                        read("USD 123456789012345678,901", true, 0),
                        ("12345678901234567890".into(), 0x40, Some(49))
                    );
                });
                with_stream(kind, true, |ios| {
                    assert_eq!(
                        parse(kind, ios, true, "USD(51,002)", false, SHOW_BASE),
                        ("-51002".into(), 0x41, None)
                    );
                });
            }
        }
    }

    #[test]
    fn invalid_input_preserves_existing_destination_and_prior_state() {
        unsafe {
            with_stream(Kind::Wide, false, |ios| {
                let read = |s, text| parse(Kind::Wide, ios, false, s, text, SHOW_BASE);
                assert_eq!(read("USD 123.45,67", false), ("321".into(), 0x42, Some(44)));
                assert_eq!(read("USD 111.", true), ("preserve".into(), 0x43, None));
                assert_eq!(read("USD 1,2", false), ("321".into(), 0x43, None));
                assert_eq!(read("USD15", true), ("preserve".into(), 0x42, Some(49)));
                assert_eq!(read("(USD 15!", false), ("321".into(), 0x42, Some(33)));
                assert_eq!(read(" 15", false), ("321".into(), 0x42, Some(32)));
                let overflow = format!("USD {}", "9".repeat(350));
                assert_eq!(read(&overflow, false), ("321".into(), 0x43, None));
            });
        }
    }
    type Write<T> = unsafe extern "win64" fn(
        *const Facet,
        *mut Output,
        *const Output,
        u8,
        *mut BasicIos,
        u16,
        T,
    ) -> *mut Output;

    unsafe fn render(
        kind: Kind,
        ios: *mut BasicIos,
        intl: bool,
        input: Result<f64, &str>,
        flags: i32,
        width: i64,
        cap: usize,
    ) -> (String, u8) {
        let unit = if kind == Kind::Char { 1 } else { 2 };
        let mut bytes = vec![0x5au8; 2 + unit * cap];
        let start = bytes.as_mut_ptr().add(1);
        let mut next = start;
        let mut left = cap as i32;
        let mut storage = [0u8; size_of::<BasicStreambuf>() + 1];
        let buf = storage.as_mut_ptr().add(1).cast::<BasicStreambuf>();
        write_field(buf, offset_of!(BasicStreambuf, ipnext), &raw mut next);
        write_field(buf, offset_of!(BasicStreambuf, ipcount), &raw mut left);
        write_field(ios, offset_of!(BasicIos, fmtfl), flags);
        write_field(ios, offset_of!(BasicIos, wide), width);
        let mut args = [0xa5u8; 34];
        let first = args.as_mut_ptr().add(1).cast::<Output>();
        let out = first.add(1);
        first.write_unaligned(Output {
            buffer: buf.cast(),
            failed: 0,
        });
        let mut facet = null();
        assert_eq!(put::getcat::<140>(kind, &mut facet), MONETARY);
        let vt: *const Ptr = read_field(facet, 0);
        let fill = if kind == Kind::Char { 0x015f } else { 95 };
        match input {
            Ok(value) => {
                let call: Write<u64> = transmute(vt.add(4).read_unaligned().0);
                assert_eq!(
                    call(facet, out, first, intl.into(), ios, fill, value.to_bits()),
                    out
                );
            }
            Err(src) => {
                let mut storage = [0u8; 33];
                let text = storage.as_mut_ptr().add(1).cast::<BasicString>();
                guest_string(kind, text, src);
                let call: Write<*const BasicString> = transmute(vt.add(3).read_unaligned().0);
                assert_eq!(call(facet, out, first, intl.into(), ios, fill, text), out);
                assert_eq!(take_string(kind, text), src);
            }
        }
        assert_eq!(read_field::<_, i64>(ios, offset_of!(BasicIos, wide)), 0);
        assert_eq!(first.read_unaligned().failed, 0);
        let result = out.read_unaligned();
        assert_eq!(result.buffer, buf.cast());
        assert_eq!([args[0], args[33]], [0xa5; 2]);
        assert_eq!([bytes[0], bytes[cap * unit + 1]], [0x5a; 2]);
        let n = cap - left as usize;
        assert_eq!(next, start.add(n * unit));
        let value = if kind == Kind::Char {
            String::from_utf8(bytes[1..n + 1].to_vec()).unwrap()
        } else {
            let units = (0..n)
                .map(|i| start.cast::<u16>().add(i).read_unaligned())
                .collect::<Vec<_>>();
            String::from_utf16(&units).unwrap()
        };
        facet_deleting_dtor(facet.cast_mut(), 1);
        (value, result.failed)
    }

    #[test]
    fn output_groups_minor_units_and_applies_internal_or_trailing_fill() {
        unsafe {
            for kind in KINDS {
                with_stream(kind, false, |ios| {
                    let put =
                        |input, flags, width| render(kind, ios, false, input, flags, width, 72);
                    assert_eq!(
                        put(Ok(-123456789.5), SHOW_BASE | 0x100, 20),
                        ("(USD___12.34.567,90)".into(), 0)
                    );
                    assert_eq!(put(Ok(7.0), SHOW_BASE, 10), ("__USD_0,07".into(), 0));
                    assert_eq!(put(Err("-0500abc"), 0x40, 9), ("(_05,00)_".into(), 0));
                    assert_eq!(
                        put(Err("0001230x"), SHOW_BASE, 0),
                        ("USD_00.012,30".into(), 0)
                    );
                    assert_eq!(put(Err("nondigits"), 0, 0), ("_0,00".into(), 0));
                    assert_eq!(
                        put(Err("-1234567890123456"), 0, 0),
                        ("(_1.23.45.67.89.01.234,56)".into(), 0)
                    );
                });
                with_stream(kind, true, |ios| {
                    assert_eq!(
                        render(kind, ios, true, Ok(-42.0), SHOW_BASE, 0, 24),
                        ("USD(0,042)".into(), 0)
                    );
                });
            }
        }
    }

    #[test]
    fn output_failure_is_sticky_and_consumes_width_without_overrun() {
        unsafe {
            for kind in KINDS {
                with_stream(kind, false, |ios| {
                    assert_eq!(
                        render(kind, ios, false, Ok(12.0), SHOW_BASE, 0, 3),
                        ("USD".into(), 1)
                    );
                    assert_eq!(
                        render(kind, ios, false, Err("-1"), SHOW_BASE, i64::MAX, 4),
                        ("____".into(), 1)
                    );
                });
            }
        }
    }
}
