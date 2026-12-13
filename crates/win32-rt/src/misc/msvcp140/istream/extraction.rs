// Adapted from Wine 12.0-rc2 dlls/msvcp60/ios.c,
// dlls/msvcp90/ios.c and dlls/msvcp{60,80,90,100,110,120}/*.spec.
// Copyright 2010-2011 Piotr Caban for CodeWeavers
// SPDX-License-Identifier: LGPL-2.1-or-later

//! Nonmember formatted input and std::getline. These never use gcount for
//! word or line length. The stream's width limits a formatted word only.

use super::{
    base_of, ctype, ios::legacy as ios, sb::legacy as buffers, sentry, single, Input, Kind, Output,
    BAD, END, EOF, FAIL, SPACE_OR_BLANK,
};
use crate::misc::msvcp140::basic_string;
use std::ptr;

const SPACE: u16 = 0x08;

// Underflow and classification can both call guest code. Retain the
// originating locale while a callback may change a stream's locale.
pub(super) unsafe fn with_space<R>(
    input: Input,
    mask: u16,
    op: impl FnOnce(&dyn Fn(i32) -> bool) -> R,
) -> Option<R> {
    use crate::misc::msvcp140::locale;
    if input.version >= 140 {
        // Microsoft STL stl/inc/istream, basic_istream::_Ipfx, uses
        // this->getloc(). The stream and its buffer need not agree.
        input
            .with_locale(|loc| classify(input.kind, loc, mask, op))
            .flatten()
    } else {
        // Earlier Wine implementations classify with the buffer locale.
        let mut loc = 0usize;
        buffers::getloc(input.version, input.buf, &mut loc);
        if let Some(old) = buffers::old(input.version) {
            let result = if input.kind == Kind::Char {
                let facet = ctype::legacy::use_char_facet(old, &loc);
                (!facet.is_null())
                    .then(|| op(&|ch| ctype::char_is_ch(facet.cast(), mask, ch as u8) != 0))
            } else {
                let facet = ctype::legacy::use_wide_facet(old, &loc, input.kind == Kind::Short);
                (!facet.is_null())
                    .then(|| op(&|ch| ctype::legacy::wide_is_ch(facet, mask, ch as u16) != 0))
            };
            old.locale_dtor(&mut loc);
            result
        } else {
            let converted = locale::legacy::as_140(&loc);
            let result = classify(input.kind, &converted, mask, op);
            locale::legacy::locale_dtor(&mut loc);
            result
        }
    }
}

unsafe fn classify<R>(
    kind: Kind,
    locale: *const [usize; 2],
    mask: u16,
    op: impl FnOnce(&dyn Fn(i32) -> bool) -> R,
) -> Option<R> {
    if kind == Kind::Char {
        let facet = ctype::use_char_facet(locale);
        (!facet.is_null()).then(|| op(&|ch| ctype::char_is_ch(facet, mask, ch as u8) != 0))
    } else {
        let facet = ctype::use_wide_facet(locale, kind == Kind::Short);
        (!facet.is_null()).then(|| op(&|ch| ctype::wide_is_ch(facet, mask, ch as u16) != 0))
    }
}

unsafe fn whitespace(version: u32, this: *mut u8, kind: Kind) -> *mut u8 {
    sentry(version, this, kind, true, (), |input| {
        let state = with_space(input, SPACE, |is_space| input.skip_while(is_space) & !FAIL)
            .unwrap_or(BAD | FAIL);
        ((), state)
    });
    this
}

unsafe fn put(dst: *mut u8, index: usize, wide: bool, ch: i32) {
    if wide {
        dst.cast::<u16>().add(index).write_unaligned(ch as u16);
    } else {
        dst.add(index).write_unaligned(ch as u8);
    }
}

unsafe fn character(version: u32, this: *mut u8, kind: Kind, dst: *mut u8) -> *mut u8 {
    sentry(version, this, kind, false, (), |input| {
        if dst.is_null() {
            return ((), BAD | FAIL);
        }
        let ch = input.take();
        if ch == END {
            return ((), EOF | FAIL);
        }
        put(dst, 0, kind != Kind::Char, ch);
        ((), 0)
    });
    this
}

unsafe fn clear_string<const V: u32>(dst: *mut u8, wide: bool) {
    if wide {
        basic_string::clear::<V, 2>(dst);
    } else {
        basic_string::clear::<V, 1>(dst);
    }
}

unsafe fn collect<const V: u32>(
    input: Input,
    dst: *mut u8,
    limit: usize,
    owned: bool,
    delim: Option<i32>,
    space: &dyn Fn(i32) -> bool,
) -> i32 {
    let wide = input.kind != Kind::Char;
    if owned {
        clear_string::<V>(dst, wide);
    }
    let mut n = 0;
    let mut ch = input.peek();
    while n < limit && ch != END && Some(ch) != delim && !space(ch) {
        if owned {
            if !basic_string::push_input::<V>(dst, wide, ch as u16) {
                return BAD | FAIL;
            }
        } else {
            put(dst, n, wide, ch);
        }
        n += 1;
        ch = input.next();
    }
    let matched = Some(ch) == delim;
    if matched {
        input.take();
    }
    if !owned {
        put(dst, n, wide, 0);
    }
    let mut state = if ch == END { EOF } else { 0 };
    if n == 0 && !matched {
        state |= FAIL;
    }
    state
}

unsafe fn word<const V: u32>(this: *mut u8, kind: Kind, dst: *mut u8, owned: bool) -> *mut u8 {
    let base = base_of(this);
    if base.is_null() {
        return this;
    }
    let wide = kind != Kind::Char;
    let (handled, pending) = super::sentry_state(V, base, kind, false, false, |input| {
        if dst.is_null() {
            return (false, BAD | FAIL);
        }
        // A tied flush or underflow in the prefix may change the width.
        // The sentry releases the buffer before the field is reset.
        let width = ios::width(V, base);
        let max = isize::MAX as usize / if wide { 2 } else { 1 };
        let limit = if width > 0 {
            (width as usize).min(max)
        } else {
            max
        };
        let limit = if owned { limit } else { limit - 1 };
        let state = with_space(input, SPACE_OR_BLANK, |space| {
            collect::<V>(input, dst, limit, owned, None, space)
        });
        (state.is_some(), state.unwrap_or(BAD | FAIL))
    });
    if !handled && !owned && !dst.is_null() {
        put(dst, 0, wide, 0);
    }
    ios::set_width(V, base, 0);
    super::finish_pending(V, base, pending);
    this
}

unsafe fn line<const V: u32>(this: *mut u8, kind: Kind, dst: *mut u8, delim: i32) -> *mut u8 {
    if V == 60 && !dst.is_null() {
        // VC6 clears its string before trying the sentry.
        clear_string::<V>(dst, kind != Kind::Char);
    }
    sentry(V, this, kind, true, (), |input| {
        if dst.is_null() {
            return ((), BAD | FAIL);
        }
        (
            (),
            collect::<V>(input, dst, usize::MAX, true, Some(delim), &|_| false),
        )
    });
    this
}

macro_rules! text {
    ($kind:ident,$space:ident,$char:ident,$array:ident,$string:ident,$line:ident) => {
        pub(in crate::misc) unsafe extern "win64" fn $space<const V: u32>(
            this: *mut u8,
        ) -> *mut u8 {
            whitespace(V, this, Kind::$kind)
        }
        pub(in crate::misc) unsafe extern "win64" fn $char<const V: u32>(
            this: *mut u8,
            dst: *mut u8,
        ) -> *mut u8 {
            character(V, this, Kind::$kind, dst)
        }
        pub(in crate::misc) unsafe extern "win64" fn $array<const V: u32>(
            this: *mut u8,
            dst: *mut u8,
        ) -> *mut u8 {
            word::<V>(this, Kind::$kind, dst, false)
        }
        pub(in crate::misc) unsafe extern "win64" fn $string<const V: u32>(
            this: *mut u8,
            dst: *mut u8,
        ) -> *mut u8 {
            word::<V>(this, Kind::$kind, dst, true)
        }
        pub(in crate::misc) unsafe extern "win64" fn $line<const V: u32>(
            this: *mut u8,
            dst: *mut u8,
        ) -> *mut u8 {
            line::<V>(this, Kind::$kind, dst, b'\n' as i32)
        }
    };
}
text!(
    Char,
    char_ws,
    char_character,
    char_array,
    char_word,
    char_line
);
text!(
    Wide,
    wide_ws,
    wide_character,
    wide_array,
    wide_word,
    wide_line
);
text!(
    Short,
    short_ws,
    short_character,
    short_array,
    short_word,
    short_line
);

pub(in crate::misc) unsafe extern "win64" fn char_line_delim<const V: u32>(
    this: *mut u8,
    dst: *mut u8,
    delim: u8,
) -> *mut u8 {
    line::<V>(this, Kind::Char, dst, delim.into())
}
pub(in crate::misc) unsafe extern "win64" fn wide_line_delim<const V: u32>(
    this: *mut u8,
    dst: *mut u8,
    delim: u16,
) -> *mut u8 {
    line::<V>(this, Kind::Wide, dst, delim.into())
}

// Extract a complex value into temporaries. A failed scalar parse or
// delimiter leaves the caller's original pair intact.
unsafe fn complex<T: Copy + Default>(
    version: u32,
    this: *mut u8,
    kind: Kind,
    dst: *mut T,
    target: fn(*mut T) -> Output,
) -> *mut u8 {
    let base = base_of(this);
    if base.is_null() {
        return this;
    }
    if dst.is_null() {
        ios::basic_setstate_reraise(version, base, BAD | FAIL, 0);
        return this;
    }
    let scalar = |p: *mut T| {
        sentry(version, this, kind, false, (), |input| {
            ((), input.number(target(p)))
        });
        ios::fail(version, base) == 0
    };
    let peek = || {
        whitespace(version, this, kind);
        single(version, this, kind, false)
    };
    let eat = || {
        single(version, this, kind, true);
    };
    let mut values = [T::default(); 2];
    let parentheses = peek() == b'(' as i32;
    if parentheses {
        eat();
    }
    if !scalar(&mut values[0]) {
        return this;
    }
    if parentheses {
        let mut ch = peek();
        if ch == b',' as i32 {
            eat();
            if !scalar(&mut values[1]) {
                return this;
            }
            ch = peek();
        }
        if ch != b')' as i32 {
            ios::basic_setstate_reraise(version, base, FAIL, 0);
            return this;
        }
        eat();
    }
    ptr::write_unaligned(dst.cast::<[T; 2]>(), values);
    this
}

macro_rules! pair {
    ($kind:ident,$float:ident,$double:ident,$long:ident) => {
        pub(in crate::misc) unsafe extern "win64" fn $float<const V: u32>(
            this: *mut u8,
            dst: *mut f32,
        ) -> *mut u8 {
            complex(V, this, Kind::$kind, dst, Output::Float)
        }
        pub(in crate::misc) unsafe extern "win64" fn $double<const V: u32>(
            this: *mut u8,
            dst: *mut f64,
        ) -> *mut u8 {
            complex(V, this, Kind::$kind, dst, Output::Double)
        }
        pub(in crate::misc) unsafe extern "win64" fn $long<const V: u32>(
            this: *mut u8,
            dst: *mut f64,
        ) -> *mut u8 {
            complex(V, this, Kind::$kind, dst, Output::LongDouble)
        }
    };
}
pair!(Char, char_float, char_double, char_long_double);
pair!(Wide, wide_float, wide_double, wide_long_double);
pair!(Short, short_float, short_double, short_long_double);

#[cfg(test)]
mod tests {
    use super::super::{count, gcount, legacy::tests::with_streams};
    use super::*;
    use std::mem::transmute;

    type Two = unsafe extern "win64" fn(*mut u8, *mut u8) -> *mut u8;

    fn entry(v: u32, name: &str) -> *const () {
        crate::lookup(&format!("msvcp{v}.dll"), name).unwrap_or_else(|| panic!("msvcp{v}!{name}"))
    }

    #[test]
    fn whitespace_preserves_gcount_and_eof_alone_does_not_fail() {
        unsafe {
            with_streams(b" \t\n   ", 120, |v, ty, this| {
                count(this, 17);
                let ws: unsafe extern "win64" fn(*mut u8) -> *mut u8 = transmute(entry(
                    v,
                    &format!(
                        "?ws@std@@YAAEAV?$basic_istream@{ty}U?$char_traits@{ty}@std@@@1@AEAV21@@Z"
                    ),
                ));
                assert_eq!(ws(this), this);
                assert_eq!(ios::rdstate(v, base_of(this)), EOF);
                assert_eq!(gcount(this), 17);
            });
        }
    }

    #[test]
    fn extracted_words_reset_width_and_getline_consumes_delimiter_including_empty_lines() {
        unsafe {
            with_streams(b" \talpha beta:tail\n\n", 90, |v, ty, this| {
                let old = buffers::old(v).unwrap();
                let width = if ty == "D" { 1 } else { 2 };
                let mut result = [0xccu8; 42];
                let s = result.as_mut_ptr().add(1);
                assert_eq!(old.build_units(s, 0, width, |_| {}), s);
                let check = |data: *const u8, bytes: &[u8]| {
                    for (i, value) in bytes.iter().chain(std::iter::once(&0)).enumerate() {
                        assert_eq!(data.add(i * width).read(), *value);
                        if width == 2 {
                            assert_eq!(data.add(i * width + 1).read(), 0);
                        }
                    }
                };
                let check_string = |bytes: &[u8]| {
                    assert_eq!(old.string_len(s), bytes.len());
                    check(old.unit_ptr(s, width), bytes);
                };
                let base = base_of(this);
                let traits = format!("{ty}U?$char_traits@{ty}@std@@");
                let input = format!("YAAEAV?$basic_istream@{traits}@0@AEAV10@");
                let string = format!("AEAV?$basic_string@{traits}V?$allocator@{ty}@2@@0@");
                let word: Two = transmute(entry(
                    v,
                    &format!("??$?5{traits}V?$allocator@{ty}@1@@std@@{input}{string}@Z"),
                ));
                let array: Two =
                    transmute(entry(v, &format!("??$?5{traits}@std@@{input}PEA{ty}@Z")));
                let getline =
                    format!("??$getline@{traits}V?$allocator@{ty}@2@@std@@{input}{string}");
                let default_line: Two = transmute(entry(v, &format!("{getline}@Z")));
                count(this, 42);
                ios::set_width(v, base, 3);
                assert_eq!(word(this, s), this);
                check_string(b"alp");
                assert_eq!(ios::set_width(v, base, 3), 0);
                let mut out = [0xccu8; 8];
                let dst = out.as_mut_ptr().add(1);
                assert_eq!(array(this, dst), this);
                check(dst, b"ha");
                assert_eq!(out[1 + width * 3], 0xcc);
                assert_eq!(ios::set_width(v, base, 0), 0);
                let delimited = entry(v, &format!("{getline}{ty}@Z"));
                if width == 1 {
                    let line: unsafe extern "win64" fn(*mut u8, *mut u8, u8) -> *mut u8 =
                        transmute(delimited);
                    assert_eq!(line(this, s, b':'), this);
                } else {
                    let line: unsafe extern "win64" fn(*mut u8, *mut u8, u16) -> *mut u8 =
                        transmute(delimited);
                    assert_eq!(line(this, s, b':' as u16), this);
                }
                check_string(b" beta");
                assert_eq!(default_line(this, s), this);
                check_string(b"tail");
                assert_eq!(default_line(this, s), this);
                check_string(b"");
                assert_eq!(ios::rdstate(v, base), 0);
                assert_eq!(default_line(this, s), this);
                assert_eq!(ios::rdstate(v, base), EOF | FAIL);
                assert_eq!(gcount(this), 42);
                old.destroy_units(s, width);
                assert_eq!(result[0], 0xcc);
                assert_eq!(result[41], 0xcc);
            });
        }
    }

    #[test]
    fn complex_rejects_a_bad_delimiter_without_touching_the_result() {
        unsafe {
            with_streams(b" 5 (2, -3) (7,4!", 90, |v, ty, this| {
                let ty_name = format!("{ty}U?$char_traits@{ty}@std@@");
                let parameters = if v == 60 {
                    format!("{ty_name}N")
                } else {
                    format!("N{ty_name}")
                };
                let operator: unsafe extern "win64" fn(*mut u8,*mut f64)->*mut u8 = transmute(entry(v,
                    &format!("??$?5{parameters}@std@@YAAEAV?$basic_istream@{ty_name}@0@AEAV10@AEAV?$complex@N@0@@Z")));
                let mut data = [0xccu8; 18];
                let dst = data.as_mut_ptr().add(1).cast::<f64>();
                for (expected, state) in [([5., 0.], 0), ([2., -3.], 0), ([2., -3.], FAIL)] {
                    assert_eq!(operator(this, dst), this);
                    assert_eq!(ios::rdstate(v, base_of(this)), state);
                    assert_eq!(dst.cast::<[f64; 2]>().read_unaligned(), expected);
                    assert_eq!(data[0], 0xcc);
                    assert_eq!(data[17], 0xcc);
                }
            });
        }
    }
    #[test]
    fn extracted_strings_keep_incremental_capacity_and_reuse_storage() {
        unsafe {
            with_streams(&[b'x'; 48], 90, |v, ty, this| {
                let old = buffers::old(v).unwrap();
                let width = if ty == "D" { 1 } else { 2 };
                let mut raw = [0xeeu8; 42];
                let dst = raw.as_mut_ptr().add(1);
                assert_eq!(old.build_units(dst, 0, width, |_| {}), dst);
                let traits = format!("{ty}U?$char_traits@{ty}@std@@");
                let parameters = format!("{traits}V?$allocator@{ty}@2@@");
                let op: Two = transmute(entry(
                    v,
                    &format!("??$getline@{parameters}std@@YAAEAV?$basic_istream@{traits}@0@AEAV10@AEAV?$basic_string@{parameters}0@@Z"),
                ));
                let capacity: unsafe extern "win64" fn(*const u8) -> usize = transmute(entry(
                    v,
                    &format!("?capacity@?$basic_string@{parameters}std@@QEBA_KXZ"),
                ));
                assert_eq!(op(this, dst), this);
                assert_eq!(old.string_len(dst), 48);
                assert_eq!(capacity(dst), 70);
                let data = old.unit_ptr(dst, width);
                assert_eq!(data.add(47 * width).read(), b'x');
                assert_eq!(data.add(48 * width).read(), 0);
                assert_eq!(ios::rdstate(v, base_of(this)), EOF);
                ios::basic_clear_reraise(v, base_of(this), 0, 0);
                assert_eq!(op(this, dst), this);
                assert_eq!(old.string_len(dst), 0);
                assert_eq!(old.unit_ptr(dst, width), data);
                assert_eq!(capacity(dst), 70);
                assert_eq!(ios::rdstate(v, base_of(this)), EOF | FAIL);
                old.destroy_units(dst, width);
                assert_eq!((raw[0], raw[old.string_size() + 1]), (0xee, 0xee));
            });
        }
    }

    #[test]
    fn prefix_underflow_can_change_the_active_word_width() {
        use crate::misc::msvcp140::{ios_rdbuf_get, BasicIos, BasicStreambuf};
        use crate::Ptr;
        #[repr(C)]
        struct Table {
            slots: [Ptr; 14],
            base: *mut BasicIos,
            start: *mut u8,
            previous: i64,
        }
        unsafe extern "win64" fn refill(buf: *mut BasicStreambuf) -> i32 {
            let table = buf.cast::<*mut Table>().read_unaligned();
            let start = ptr::addr_of!((*table).start).read_unaligned();
            let base = ptr::addr_of!((*table).base).read_unaligned();
            ptr::addr_of_mut!((*table).previous).write_unaligned(ios::set_width(90, base, 3));
            buffers::char_setg::<90>(buf, start, start, start.add(4));
            i32::from(start.read())
        }
        unsafe {
            with_streams(b"", 90, |v, ty, this| {
                if v != 90 || ty != "D" {
                    return;
                }
                let array: Two = transmute(entry(v,"??$?5DU?$char_traits@D@std@@@std@@YAAEAV?$basic_istream@DU?$char_traits@D@std@@@0@AEAV10@PEAD@Z"));
                let base = base_of(this);
                let buf = ios_rdbuf_get(base);
                let raw = buf.cast::<*mut [Ptr; 14]>();
                let original = raw.read_unaligned();
                let mut source = *b"abc ";
                let mut table = Table {
                    slots: original.read_unaligned(),
                    base,
                    start: source.as_mut_ptr(),
                    previous: -1,
                };
                let addr = refill as *const ();
                crate::register_native_va(addr as u64, addr as usize);
                table.slots[4] = Ptr(addr);
                raw.write_unaligned(ptr::addr_of_mut!(table).cast());
                ios::set_width(v, base, 1);
                let mut bytes = [0xeeu8; 6];
                let dst = bytes.as_mut_ptr().add(1);
                assert_eq!(array(this, dst), this);
                raw.write_unaligned(original);
                assert_eq!(table.previous, 1);
                assert_eq!(bytes, [0xee, b'a', b'b', 0, 0xee, 0xee]);
                assert_eq!(ios::width(v, base), 0);
                assert_eq!(buffers::input(v, buf, false, false), i32::from(b'c'));
                assert_eq!(ios::rdstate(v, base), 0);
            });
        }
    }
}
