// Adapted from Wine 12.0-rc2 dlls/msvcp90/{locale.c,msvcp90.h} and the
// Win64 names in dlls/{msvcp140,msvcp_win}/*.spec.
// Copyright 2010 Piotr Caban for CodeWeavers
// SPDX-License-Identifier: LGPL-2.1-or-later

//! MSVC character classification and conversion facets. The char specialization
//! classifies via its table. wchar_t and unsigned short have independent IDs and
//! RTTI, with the same Win64 representation and virtual methods.

pub(in crate::misc) mod legacy;

use super::{
    facet_ctor, facet_decref, facet_dtor, facet_incref, field_ptr, locale, read_field,
    rtti::{deleting_dtor, Table},
    write_field, CtypeChar, CtypeW, Cvtvec, Facet, LocaleId, Locinfo, ID_CTYPE_D, ID_CTYPE_W,
};
use crate::kernel32::string as nls;
use crate::misc::msvcp_win::{mpw_getcvt, Ctypevec};
use crate::ucrt::heap;
use crate::Ptr;
use std::ffi::c_void;
use std::mem::{offset_of, size_of, MaybeUninit};
use std::ptr::{self, null, null_mut};
use std::sync::atomic::{AtomicPtr, Ordering};

const CTYPE_OFFSET: usize = offset_of!(CtypeChar, page);
const _: () = {
    assert!(CTYPE_OFFSET == size_of::<Facet>() && CTYPE_OFFSET == offset_of!(CtypeW, page));
    assert!(CTYPE_OFFSET + size_of::<Ctypevec>() == size_of::<CtypeChar>());
    assert!(offset_of!(CtypeW, cvt) == size_of::<CtypeChar>());
    assert!(size_of::<Cvtvec>() == 44);
    assert!(offset_of!(Ctypevec, table) + CTYPE_OFFSET == offset_of!(CtypeChar, table));
    assert!(offset_of!(Ctypevec, delfl) + CTYPE_OFFSET == offset_of!(CtypeChar, delfl));
    assert!(offset_of!(Ctypevec, locale_name) + CTYPE_OFFSET == offset_of!(CtypeChar, locale_name));
};

pub(in crate::misc) static CHAR_TABLE_SIZE: usize = 256;
const BASE_NAME: &[u8] = b".?AUctype_base@std@@";
const FACET_NAME: &[u8] = b".?AVfacet@locale@std@@";

// _MSVCP_VER >= 110 stores the two locale::facet reference methods directly
// after the deleting destructor. Range overloads precede scalar overloads.
pub(in crate::misc) static BASE_VTABLE: Table<3, 2> = Table::new(
    &raw const BASE_VTABLE,
    [BASE_NAME, FACET_NAME],
    [
        Ptr(base_deleting_dtor as *const ()),
        Ptr(facet_incref as *const ()),
        Ptr(facet_decref as *const ()),
    ],
);

pub(in crate::misc) static CHAR_VTABLE: Table<11, 3> = Table::new(
    &raw const CHAR_VTABLE,
    [b".?AV?$ctype@D@std@@", BASE_NAME, FACET_NAME],
    [
        Ptr(char_deleting_dtor as *const ()),
        Ptr(facet_incref as *const ()),
        Ptr(facet_decref as *const ()),
        Ptr(char_do_tolower as *const ()),
        Ptr(char_do_tolower_ch as *const ()),
        Ptr(char_do_toupper as *const ()),
        Ptr(char_do_toupper_ch as *const ()),
        Ptr(char_do_widen as *const ()),
        Ptr(char_do_widen_ch as *const ()),
        Ptr(char_do_narrow as *const ()),
        Ptr(char_do_narrow_ch as *const ()),
    ],
);

const WIDE_SLOTS: [Ptr; 15] = [
    Ptr(wide_deleting_dtor as *const ()),
    Ptr(facet_incref as *const ()),
    Ptr(facet_decref as *const ()),
    Ptr(wide_do_is as *const ()),
    Ptr(wide_do_is_ch as *const ()),
    Ptr(wide_do_scan_is as *const ()),
    Ptr(wide_do_scan_not as *const ()),
    Ptr(wide_do_tolower as *const ()),
    Ptr(wide_do_tolower_ch as *const ()),
    Ptr(wide_do_toupper as *const ()),
    Ptr(wide_do_toupper_ch as *const ()),
    Ptr(wide_do_widen as *const ()),
    Ptr(wide_do_widen_ch as *const ()),
    Ptr(wide_do_narrow as *const ()),
    Ptr(wide_do_narrow_ch as *const ()),
];

pub(in crate::misc) static WIDE_VTABLE: Table<15, 3> = Table::new(
    &raw const WIDE_VTABLE,
    [b".?AV?$ctype@_W@std@@", BASE_NAME, FACET_NAME],
    WIDE_SLOTS,
);
pub(in crate::misc) static SHORT_VTABLE: Table<15, 3> = Table::new(
    &raw const SHORT_VTABLE,
    [b".?AV?$ctype@G@std@@", BASE_NAME, FACET_NAME],
    WIDE_SLOTS,
);

pub(in crate::misc) unsafe extern "win64" fn base_ctor_refs(
    this: *mut Facet,
    refs: usize,
) -> *mut Facet {
    if !facet_ctor(this, refs).is_null() {
        write_field(this, 0, BASE_VTABLE.slots.as_ptr());
    }
    this
}

pub(in crate::misc) unsafe extern "win64" fn base_ctor(this: *mut Facet) -> *mut Facet {
    base_ctor_refs(this, 0)
}

pub(in crate::misc) unsafe extern "win64" fn base_dtor(this: *mut Facet) {
    facet_dtor(this);
}

unsafe extern "win64" fn base_deleting_dtor(this: *mut Facet, flags: u32) -> *mut Facet {
    deleting_dtor(this, flags, |obj| base_dtor(obj))
}

unsafe fn init_ctype(this: *mut CtypeChar, info: *const u8) -> bool {
    if this.is_null() {
        return false;
    }
    let state = field_ptr::<_, Ctypevec>(this, CTYPE_OFFSET);
    if locale::locinfo_getctype(info, state).is_null() {
        // Leave an empty, destructible vector on allocation failure.
        state.write_unaligned(Ctypevec {
            page: 0,
            _pad0: 0,
            table: null(),
            delfl: 0,
            _pad1: 0,
            locale_name: null_mut(),
        });
        return false;
    }
    true
}

pub(in crate::misc) unsafe extern "win64" fn char_init(this: *mut CtypeChar, info: *const u8) {
    init_ctype(this, info);
}

pub(in crate::misc) unsafe extern "win64" fn wide_init(this: *mut CtypeW, info: *const u8) {
    if !this.is_null() {
        char_init(this.cast(), info);
        mpw_getcvt(field_ptr(this, offset_of!(CtypeW, cvt)));
    }
}

// Both specializations have the same _Ctypevec prefix. Names are always
// owned, while a caller-supplied classification table may be borrowed.
pub(in crate::misc) unsafe extern "win64" fn char_tidy(this: *mut CtypeChar) {
    if this.is_null() {
        return;
    }
    if read_field::<_, i32>(this, offset_of!(CtypeChar, delfl)) != 0 {
        let table = char_table(this);
        write_field(this, offset_of!(CtypeChar, delfl), 0i32);
        write_field(this, offset_of!(CtypeChar, table), null::<u16>());
        heap::free(table.cast_mut().cast());
    }
    let name: *mut u16 = read_field(this, offset_of!(CtypeChar, locale_name));
    write_field(this, offset_of!(CtypeChar, locale_name), null_mut::<u16>());
    heap::free(name.cast());
}

pub(in crate::misc) unsafe extern "win64" fn char_dtor(this: *mut CtypeChar) {
    char_tidy(this);
    base_dtor(this.cast());
}

pub(in crate::misc) unsafe extern "win64" fn wide_dtor(this: *mut CtypeW) {
    char_dtor(this.cast());
}

pub(super) unsafe extern "win64" fn char_deleting_dtor(
    this: *mut CtypeChar,
    flags: u32,
) -> *mut CtypeChar {
    deleting_dtor(this, flags, |obj| char_dtor(obj))
}

pub(super) unsafe extern "win64" fn wide_deleting_dtor(
    this: *mut CtypeW,
    flags: u32,
) -> *mut CtypeW {
    deleting_dtor(this, flags, |obj| wide_dtor(obj))
}

pub(in crate::misc) unsafe extern "win64" fn char_ctor_locinfo(
    this: *mut CtypeChar,
    info: *const u8,
    refs: usize,
) -> *mut CtypeChar {
    if !facet_ctor(this.cast(), refs).is_null() {
        write_field(this, 0, CHAR_VTABLE.slots.as_ptr());
        if !init_ctype(this, info) {
            facet_dtor(this.cast());
            return null_mut();
        }
    }
    this
}

unsafe fn wide_from_locinfo(
    this: *mut CtypeW,
    info: *const u8,
    refs: usize,
    slots: *const Ptr,
) -> *mut CtypeW {
    if !facet_ctor(this.cast(), refs).is_null() {
        write_field(this, 0, slots);
        wide_init(this, info);
        if char_table(this.cast()).is_null() {
            facet_dtor(this.cast());
            return null_mut();
        }
    }
    this
}

pub(in crate::misc) unsafe extern "win64" fn wide_ctor_locinfo(
    this: *mut CtypeW,
    info: *const u8,
    refs: usize,
) -> *mut CtypeW {
    wide_from_locinfo(this, info, refs, WIDE_VTABLE.slots.as_ptr())
}

pub(in crate::misc) unsafe extern "win64" fn short_ctor_locinfo(
    this: *mut CtypeW,
    info: *const u8,
    refs: usize,
) -> *mut CtypeW {
    wide_from_locinfo(this, info, refs, SHORT_VTABLE.slots.as_ptr())
}

// _Locinfo installs the requested CRT locale under the recursive locale
// lock. Its destructor restores the previous locale once we own a snapshot.
unsafe fn construct<T>(
    this: *mut T,
    loc: *const [usize; 2],
    refs: usize,
    ctor: unsafe extern "win64" fn(*mut T, *const u8, usize) -> *mut T,
) -> *mut T {
    if this.is_null() {
        return null_mut();
    }
    let mut storage = MaybeUninit::<Locinfo>::uninit();
    let info = locale::locinfo_from(storage.as_mut_ptr().cast(), locale::locale_name(loc));
    if info.is_null() {
        return null_mut();
    }
    let result = ctor(this, info, refs);
    locale::locinfo_destroy(info);
    result
}

pub(in crate::misc) unsafe extern "win64" fn char_ctor_table(
    this: *mut CtypeChar,
    table: *const u16,
    delete: u8,
    refs: usize,
) -> *mut CtypeChar {
    if table.is_null() {
        return construct(this, null(), refs, char_ctor_locinfo);
    }
    if !facet_ctor(this.cast(), refs).is_null() {
        write_field(this, 0, CHAR_VTABLE.slots.as_ptr());
        // This constructor always uses the C locale. The supplied table
        // replaces the entire default vector, including its ownership flag.
        field_ptr::<_, Ctypevec>(this, CTYPE_OFFSET).write_unaligned(Ctypevec {
            page: 0,
            _pad0: 0,
            table: table.cast(),
            delfl: i32::from(delete != 0),
            _pad1: 0,
            locale_name: null_mut(),
        });
    }
    this
}

pub(in crate::misc) unsafe extern "win64" fn char_ctor(this: *mut CtypeChar) -> *mut CtypeChar {
    char_ctor_table(this, null(), 0, 0)
}

pub(in crate::misc) unsafe extern "win64" fn wide_ctor_refs(
    this: *mut CtypeW,
    refs: usize,
) -> *mut CtypeW {
    construct(this, null(), refs, wide_ctor_locinfo)
}

pub(in crate::misc) unsafe extern "win64" fn short_ctor_refs(
    this: *mut CtypeW,
    refs: usize,
) -> *mut CtypeW {
    construct(this, null(), refs, short_ctor_locinfo)
}

pub(in crate::misc) unsafe extern "win64" fn wide_ctor(this: *mut CtypeW) -> *mut CtypeW {
    wide_ctor_refs(this, 0)
}

pub(in crate::misc) unsafe extern "win64" fn short_ctor(this: *mut CtypeW) -> *mut CtypeW {
    short_ctor_refs(this, 0)
}

unsafe fn getcat<T>(
    out: *mut *const Facet,
    loc: *const c_void,
    ctor: unsafe extern "win64" fn(*mut T, *const u8, usize) -> *mut T,
) -> usize {
    if !out.is_null() && out.read_unaligned().is_null() {
        let obj = heap::calloc(1, size_of::<T>()).cast::<T>();
        if !obj.is_null() {
            // _Locimp::_Makeloc supplies a null locale with its _Locinfo
            // already active. A guest-supplied locale selects its own name.
            let result = if loc.is_null() {
                ctor(obj, null(), 0)
            } else {
                construct(obj, loc.cast(), 0, ctor)
            };
            if result.is_null() {
                heap::free(obj.cast());
            } else {
                out.write_unaligned(obj.cast());
            }
        }
    }
    2 // LC_CTYPE
}

pub(in crate::misc) unsafe extern "win64" fn char_getcat(
    out: *mut *const Facet,
    loc: *const c_void,
) -> usize {
    getcat(out, loc, char_ctor_locinfo)
}

pub(in crate::misc) unsafe extern "win64" fn wide_getcat(
    out: *mut *const Facet,
    loc: *const c_void,
) -> usize {
    getcat(out, loc, wide_ctor_locinfo)
}

pub(in crate::misc) unsafe extern "win64" fn short_getcat(
    out: *mut *const Facet,
    loc: *const c_void,
) -> usize {
    getcat(out, loc, short_ctor_locinfo)
}

// use_facet gives precedence to user-installed facets. The built-in fallback
// has a single reference for the DLL lifetime. Never hold a guard while
// allocating, constructing or destroying a candidate.
unsafe fn use_facet<T>(
    loc: *const [usize; 2],
    id: &LocaleId,
    cache: &AtomicPtr<T>,
    ctor: unsafe extern "win64" fn(*mut T, *const u8, usize) -> *mut T,
    dtor: unsafe extern "win64" fn(*mut T, u32) -> *mut T,
) -> *const T {
    let index = locale::id_value(id.0.get().cast());
    let supplied = locale::locale_getfacet(loc, index);
    if !supplied.is_null() {
        return supplied.cast();
    }
    let cached = cache.load(Ordering::Acquire);
    if !cached.is_null() {
        return cached;
    }
    let obj = heap::calloc(1, size_of::<T>()).cast::<T>();
    if construct(obj, loc, 1, ctor).is_null() {
        heap::free(obj.cast());
        return null();
    }
    match cache.compare_exchange(null_mut(), obj, Ordering::AcqRel, Ordering::Acquire) {
        Ok(_) => obj,
        Err(winner) => {
            dtor(obj, 1);
            winner
        }
    }
}

pub(super) unsafe fn use_char_facet(loc: *const [usize; 2]) -> *const CtypeChar {
    static CACHE: AtomicPtr<CtypeChar> = AtomicPtr::new(null_mut());
    use_facet(
        loc,
        &ID_CTYPE_D,
        &CACHE,
        char_ctor_locinfo,
        char_deleting_dtor,
    )
}

pub(super) unsafe fn use_wide_facet(loc: *const [usize; 2], short: bool) -> *const CtypeW {
    static WIDE: AtomicPtr<CtypeW> = AtomicPtr::new(null_mut());
    static SHORT: AtomicPtr<CtypeW> = AtomicPtr::new(null_mut());
    if short {
        use_facet(
            loc,
            &locale::ID_CTYPE_G,
            &SHORT,
            short_ctor_locinfo,
            wide_deleting_dtor,
        )
    } else {
        use_facet(
            loc,
            &ID_CTYPE_W,
            &WIDE,
            wide_ctor_locinfo,
            wide_deleting_dtor,
        )
    }
}

// Wine's msvcp140 and msvcp_win specs mark this overload as a stub. Its
// ctype_char_classic_table in locale.c returns the classic locale's table.
// The CRT array starts with an EOF entry, so char(0) is at index one.
pub(in crate::misc) unsafe extern "win64" fn classic_table() -> *const u16 {
    crate::ucrt::string::CTYPE.as_ptr().add(1)
}

pub(in crate::misc) unsafe extern "win64" fn char_table(this: *const CtypeChar) -> *const u16 {
    if this.is_null() {
        null()
    } else {
        read_field(this, offset_of!(CtypeChar, table))
    }
}

// Validate guest byte counts before stepping over UTF-16 data. A range can
// start at an odd address. Its length must still contain whole code units.
fn count<T>(first: *const T, last: *const T) -> Option<usize> {
    if first == last {
        return Some(0);
    }
    let bytes = (last as usize).checked_sub(first as usize)?;
    if first.is_null() || bytes > isize::MAX as usize || bytes % size_of::<T>() != 0 {
        return None;
    }
    Some(bytes / size_of::<T>())
}

unsafe fn transform<I: Copy, O>(
    first: *const I,
    last: *const I,
    dest: *mut O,
    mut f: impl FnMut(I) -> O,
) -> *const I {
    let Some(n) = count(first, last) else {
        return null();
    };
    if n != 0
        && (dest.is_null()
            || n > isize::MAX as usize / size_of::<O>()
            || (dest as usize).checked_add(n * size_of::<O>()).is_none())
    {
        return null();
    }
    for i in 0..n {
        dest.add(i)
            .write_unaligned(f(first.add(i).read_unaligned()));
    }
    last
}

// MSVC scan_is returns the first match, scan_not the first non-match.
// Wine 12.0-rc2 locale.c has those loop break conditions inverted.
unsafe fn scan<T: Copy>(
    first: *const T,
    last: *const T,
    want: bool,
    mut matches: impl FnMut(T) -> bool,
) -> *const T {
    let Some(n) = count(first, last) else {
        return null();
    };
    for i in 0..n {
        let p = first.add(i);
        if matches(p.read_unaligned()) == want {
            return p;
        }
    }
    last
}

pub(in crate::misc) unsafe extern "win64" fn char_is_ch(
    this: *const CtypeChar,
    mask: u16,
    ch: u8,
) -> u8 {
    let table = char_table(this);
    (!table.is_null() && table.add(ch as usize).read_unaligned() & mask != 0) as u8
}

pub(in crate::misc) unsafe extern "win64" fn char_is(
    this: *const CtypeChar,
    first: *const u8,
    last: *const u8,
    dest: *mut u16,
) -> *const u8 {
    let table = char_table(this);
    if table.is_null() {
        return null();
    }
    transform(first, last, dest, |ch| {
        table.add(ch as usize).read_unaligned()
    })
}

unsafe fn char_scan(
    this: *const CtypeChar,
    mask: u16,
    first: *const u8,
    last: *const u8,
    want: bool,
) -> *const u8 {
    let table = char_table(this);
    if table.is_null() {
        return null();
    }
    scan(first, last, want, |ch| {
        table.add(ch as usize).read_unaligned() & mask != 0
    })
}

pub(in crate::misc) unsafe extern "win64" fn char_scan_is(
    this: *const CtypeChar,
    mask: u16,
    first: *const u8,
    last: *const u8,
) -> *const u8 {
    char_scan(this, mask, first, last, true)
}

pub(in crate::misc) unsafe extern "win64" fn char_scan_not(
    this: *const CtypeChar,
    mask: u16,
    first: *const u8,
    last: *const u8,
) -> *const u8 {
    char_scan(this, mask, first, last, false)
}

// _Getwctype(s) uses GetStringTypeW(CT_CTYPE1), not the narrow CRT table.
pub(in crate::misc) unsafe extern "win64" fn wide_do_is_ch(
    _this: *const CtypeW,
    mask: u16,
    ch: u16,
) -> u8 {
    (nls::ctype1(ch) & mask != 0) as u8
}

pub(in crate::misc) unsafe extern "win64" fn wide_do_is(
    _this: *const CtypeW,
    first: *const u16,
    last: *const u16,
    dest: *mut u16,
) -> *const u16 {
    transform(first, last, dest, nls::ctype1)
}

pub(in crate::misc) unsafe extern "win64" fn wide_do_scan_is(
    this: *const CtypeW,
    mask: u16,
    first: *const u16,
    last: *const u16,
) -> *const u16 {
    scan(first, last, true, |ch| wide_is_ch(this, mask, ch) != 0)
}

pub(in crate::misc) unsafe extern "win64" fn wide_do_scan_not(
    this: *const CtypeW,
    mask: u16,
    first: *const u16,
    last: *const u16,
) -> *const u16 {
    scan(first, last, false, |ch| wide_is_ch(this, mask, ch) != 0)
}

// One MSVC char holds one byte. Conversions yielding a lead byte, more
// than one destination byte, or a substitution cannot be narrowed.
fn decode_byte(page: u32, ch: u8) -> Option<u16> {
    if page == 0 || (ch.is_ascii() && page == 65001) {
        return Some(ch as u16);
    }
    if !nls::valid_cp(page) {
        return None;
    }
    let units = nls::decode_cp_to_utf16(page, &[ch]).ok()?;
    match units.as_slice() {
        [unit] => Some(*unit),
        _ => None,
    }
}

fn encode_byte(page: u32, ch: u16) -> Result<Option<u8>, ()> {
    if page == 0 {
        return u8::try_from(ch).map(Some).map_err(|_| ());
    }
    if page == 65001 && ch < 0x80 {
        return Ok(Some(ch as u8));
    }
    if !nls::valid_cp(page) || (0xd800..=0xdfff).contains(&ch) {
        return Err(());
    }
    let (bytes, substituted) = nls::encode_utf16_to_cp(page, &[ch], None).map_err(|_| ())?;
    if substituted || bytes.is_empty() {
        Err(())
    } else if bytes.len() == 1 {
        Ok(Some(bytes[0]))
    } else {
        Ok(None)
    }
}

// Case conversion uses the locale captured by the facet. The C locale
// changes only ASCII letters, including for wide code units.
struct CaseMap {
    page: u32,
    locale: String,
    upper: bool,
}

impl CaseMap {
    unsafe fn new<T>(this: *const T, upper: bool) -> Self {
        let page = if this.is_null() {
            0
        } else {
            read_field(this, CTYPE_OFFSET)
        };
        let locale = if page == 0 {
            String::new()
        } else {
            let name: *const u16 = read_field(this, offset_of!(CtypeChar, locale_name));
            crate::strings::read_wide_z(name, 85)
        };
        Self {
            page,
            locale,
            upper,
        }
    }

    fn wide(&self, ch: u16) -> u16 {
        if self.page != 0 {
            return nls::case_map_unit_icu(&self.locale, ch, self.upper);
        }
        if ch >= 0x80 {
            return ch;
        }
        if self.upper {
            (ch as u8).to_ascii_uppercase() as u16
        } else {
            (ch as u8).to_ascii_lowercase() as u16
        }
    }

    fn byte(&self, ch: u8) -> u8 {
        let Some(unit) = decode_byte(self.page, ch) else {
            return ch;
        };
        let mapped = self.wide(unit);
        if mapped == unit {
            ch
        } else {
            encode_byte(self.page, mapped).ok().flatten().unwrap_or(ch)
        }
    }
}

pub(in crate::misc) unsafe extern "win64" fn char_do_tolower_ch(
    this: *const CtypeChar,
    ch: u8,
) -> u8 {
    CaseMap::new(this, false).byte(ch)
}

pub(in crate::misc) unsafe extern "win64" fn char_do_tolower(
    this: *const CtypeChar,
    first: *mut u8,
    last: *const u8,
) -> *const u8 {
    let map = CaseMap::new(this, false);
    transform(first, last, first, |ch| map.byte(ch))
}

pub(in crate::misc) unsafe extern "win64" fn char_do_toupper_ch(
    this: *const CtypeChar,
    ch: u8,
) -> u8 {
    CaseMap::new(this, true).byte(ch)
}

pub(in crate::misc) unsafe extern "win64" fn char_do_toupper(
    this: *const CtypeChar,
    first: *mut u8,
    last: *const u8,
) -> *const u8 {
    let map = CaseMap::new(this, true);
    transform(first, last, first, |ch| map.byte(ch))
}

pub(in crate::misc) unsafe extern "win64" fn wide_do_tolower_ch(
    this: *const CtypeW,
    ch: u16,
) -> u16 {
    CaseMap::new(this, false).wide(ch)
}

pub(in crate::misc) unsafe extern "win64" fn wide_do_tolower(
    this: *const CtypeW,
    first: *mut u16,
    last: *const u16,
) -> *const u16 {
    let map = CaseMap::new(this, false);
    transform(first, last, first, |ch| map.wide(ch))
}

pub(in crate::misc) unsafe extern "win64" fn wide_do_toupper_ch(
    this: *const CtypeW,
    ch: u16,
) -> u16 {
    CaseMap::new(this, true).wide(ch)
}

pub(in crate::misc) unsafe extern "win64" fn wide_do_toupper(
    this: *const CtypeW,
    first: *mut u16,
    last: *const u16,
) -> *const u16 {
    let map = CaseMap::new(this, true);
    transform(first, last, first, |ch| map.wide(ch))
}

pub(in crate::misc) unsafe extern "win64" fn char_do_widen_ch(
    _this: *const CtypeChar,
    ch: u8,
) -> u8 {
    ch
}

pub(in crate::misc) unsafe extern "win64" fn char_do_widen(
    _this: *const CtypeChar,
    first: *const u8,
    last: *const u8,
    dest: *mut u8,
) -> *const u8 {
    let Some(n) = count(first, last) else {
        return null();
    };
    if n != 0 {
        if dest.is_null() || (dest as usize).checked_add(n).is_none() {
            return null();
        }
        ptr::copy(first, dest, n);
    }
    last
}

pub(in crate::misc) unsafe extern "win64" fn char_do_narrow_ch(
    _this: *const CtypeChar,
    ch: u8,
    _default: u8,
) -> u8 {
    ch
}

pub(in crate::misc) unsafe extern "win64" fn char_do_narrow(
    this: *const CtypeChar,
    first: *const u8,
    last: *const u8,
    _default: u8,
    dest: *mut u8,
) -> *const u8 {
    char_do_widen(this, first, last, dest)
}

// Wine locale.c calls _Mbrtowc / _Wcrtomb with the facet's captured _Cvtvec.
// For every input unit start with a fresh state, even for range conversions.
// An incomplete lead byte yields WEOF without the EILSEQ of an invalid byte.
#[derive(Clone, Copy)]
enum Conversion {
    Current(*const Cvtvec),
    Legacy(*const u64),
}

impl Conversion {
    unsafe fn widen(self, ch: u8) -> u16 {
        let mut value = 0;
        let width = match self {
            Self::Current(cvt) => super::codecvt::mbrtowc(&mut value, &ch, 1, &mut 0, cvt),
            Self::Legacy(cvt) => {
                super::codecvt::legacy::mbrtowc_100(&mut value, &ch, 1, &mut 0, cvt)
            }
        };
        if width < 0 {
            u16::MAX
        } else {
            value
        }
    }

    unsafe fn narrow(self, ch: u16, default: u8) -> u8 {
        let mut bytes = [0; 5]; // MSVCRT MB_LEN_MAX
        let width = match self {
            Self::Current(cvt) => super::codecvt::wcrtomb(bytes.as_mut_ptr(), ch, null_mut(), cvt),
            Self::Legacy(cvt) => {
                super::codecvt::legacy::wcrtomb_100(bytes.as_mut_ptr(), ch, null_mut(), cvt)
            }
        };
        if width == 1 {
            bytes[0]
        } else {
            default
        }
    }
}

unsafe fn conversion(this: *const CtypeW) -> Conversion {
    Conversion::Current(if this.is_null() {
        null()
    } else {
        ptr::addr_of!((*this).cvt)
    })
}

// _Dowiden and _Donarrow are nonvirtual helpers and share the corresponding
// do_* bodies. A public widen or narrow must still dispatch to overrides.
pub(in crate::misc) unsafe extern "win64" fn wide_do_widen_ch(this: *const CtypeW, ch: u8) -> u16 {
    conversion(this).widen(ch)
}

pub(in crate::misc) unsafe extern "win64" fn wide_do_widen(
    this: *const CtypeW,
    first: *const u8,
    last: *const u8,
    dest: *mut u16,
) -> *const u8 {
    let cvt = conversion(this);
    transform(first, last, dest, |ch| cvt.widen(ch))
}

pub(in crate::misc) unsafe extern "win64" fn wide_do_narrow_ch(
    this: *const CtypeW,
    ch: u16,
    default: u8,
) -> u8 {
    conversion(this).narrow(ch, default)
}

pub(in crate::misc) unsafe extern "win64" fn wide_do_narrow(
    this: *const CtypeW,
    first: *const u16,
    last: *const u16,
    default: u8,
    dest: *mut u8,
) -> *const u16 {
    let cvt = conversion(this);
    transform(first, last, dest, |ch| cvt.narrow(ch, default))
}

// Derived facets may override any one method. Compare the actual slot,
// including on a copied guest vtable, before taking the native fast path.
unsafe fn override_at<T>(this: *const T, slot: usize, native: *const ()) -> Option<usize> {
    if this.is_null() {
        return None;
    }
    let table: *const Ptr = read_field(this, 0);
    if table.is_null() {
        return None;
    }
    let target = table.add(slot).read_unaligned().0;
    (!target.is_null() && target != native).then_some(target as usize)
}

// Keep all external signatures explicit for the Win64 narrow-argument bridge.
// narrow(first, last, default, dest) puts dest in Win64 stack slot five.
macro_rules! dispatch {
    ($this:ident, $slot:literal, $default:ident($($arg:ident),*)) => {
        if let Some(addr) = override_at($this, $slot, $default as *const ()) {
            let [a, b, c, d, ..] = [$($arg as u64,)* 0, 0, 0, 0];
            crate::call_guest8(addr, $this as u64, a, b, c, d, 0, 0, 0) as _
        } else {
            $default($this, $($arg),*)
        }
    };
}

pub(in crate::misc) unsafe extern "win64" fn char_tolower(
    this: *const CtypeChar,
    first: *mut u8,
    last: *const u8,
) -> *const u8 {
    dispatch!(this, 3, char_do_tolower(first, last))
}

pub(in crate::misc) unsafe extern "win64" fn char_tolower_ch(this: *const CtypeChar, ch: u8) -> u8 {
    dispatch!(this, 4, char_do_tolower_ch(ch))
}

pub(in crate::misc) unsafe extern "win64" fn char_toupper(
    this: *const CtypeChar,
    first: *mut u8,
    last: *const u8,
) -> *const u8 {
    dispatch!(this, 5, char_do_toupper(first, last))
}

pub(in crate::misc) unsafe extern "win64" fn char_toupper_ch(this: *const CtypeChar, ch: u8) -> u8 {
    dispatch!(this, 6, char_do_toupper_ch(ch))
}

pub(in crate::misc) unsafe extern "win64" fn char_widen(
    this: *const CtypeChar,
    first: *const u8,
    last: *const u8,
    dest: *mut u8,
) -> *const u8 {
    dispatch!(this, 7, char_do_widen(first, last, dest))
}

pub(in crate::misc) unsafe extern "win64" fn char_widen_ch(this: *const CtypeChar, ch: u8) -> u8 {
    dispatch!(this, 8, char_do_widen_ch(ch))
}

pub(in crate::misc) unsafe extern "win64" fn char_narrow(
    this: *const CtypeChar,
    first: *const u8,
    last: *const u8,
    default: u8,
    dest: *mut u8,
) -> *const u8 {
    dispatch!(this, 9, char_do_narrow(first, last, default, dest))
}

pub(in crate::misc) unsafe extern "win64" fn char_narrow_ch(
    this: *const CtypeChar,
    ch: u8,
    default: u8,
) -> u8 {
    dispatch!(this, 10, char_do_narrow_ch(ch, default))
}

pub(in crate::misc) unsafe extern "win64" fn wide_is(
    this: *const CtypeW,
    first: *const u16,
    last: *const u16,
    dest: *mut u16,
) -> *const u16 {
    dispatch!(this, 3, wide_do_is(first, last, dest))
}

pub(in crate::misc) unsafe extern "win64" fn wide_is_ch(
    this: *const CtypeW,
    mask: u16,
    ch: u16,
) -> u8 {
    dispatch!(this, 4, wide_do_is_ch(mask, ch))
}

pub(in crate::misc) unsafe extern "win64" fn wide_scan_is(
    this: *const CtypeW,
    mask: u16,
    first: *const u16,
    last: *const u16,
) -> *const u16 {
    dispatch!(this, 5, wide_do_scan_is(mask, first, last))
}

pub(in crate::misc) unsafe extern "win64" fn wide_scan_not(
    this: *const CtypeW,
    mask: u16,
    first: *const u16,
    last: *const u16,
) -> *const u16 {
    dispatch!(this, 6, wide_do_scan_not(mask, first, last))
}

pub(in crate::misc) unsafe extern "win64" fn wide_tolower(
    this: *const CtypeW,
    first: *mut u16,
    last: *const u16,
) -> *const u16 {
    dispatch!(this, 7, wide_do_tolower(first, last))
}

pub(in crate::misc) unsafe extern "win64" fn wide_tolower_ch(this: *const CtypeW, ch: u16) -> u16 {
    dispatch!(this, 8, wide_do_tolower_ch(ch))
}

pub(in crate::misc) unsafe extern "win64" fn wide_toupper(
    this: *const CtypeW,
    first: *mut u16,
    last: *const u16,
) -> *const u16 {
    dispatch!(this, 9, wide_do_toupper(first, last))
}

pub(in crate::misc) unsafe extern "win64" fn wide_toupper_ch(this: *const CtypeW, ch: u16) -> u16 {
    dispatch!(this, 10, wide_do_toupper_ch(ch))
}

pub(in crate::misc) unsafe extern "win64" fn wide_widen(
    this: *const CtypeW,
    first: *const u8,
    last: *const u8,
    dest: *mut u16,
) -> *const u8 {
    dispatch!(this, 11, wide_do_widen(first, last, dest))
}

pub(in crate::misc) unsafe extern "win64" fn wide_widen_ch(this: *const CtypeW, ch: u8) -> u16 {
    dispatch!(this, 12, wide_do_widen_ch(ch))
}

pub(in crate::misc) unsafe extern "win64" fn wide_narrow(
    this: *const CtypeW,
    first: *const u16,
    last: *const u16,
    default: u8,
    dest: *mut u8,
) -> *const u16 {
    dispatch!(this, 13, wide_do_narrow(first, last, default, dest))
}

pub(in crate::misc) unsafe extern "win64" fn wide_narrow_ch(
    this: *const CtypeW,
    ch: u16,
    default: u8,
) -> u8 {
    dispatch!(this, 14, wide_do_narrow_ch(ch, default))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::vcruntime140::{__RTDynamicCast, __RTtypeid};
    use crate::ucrt::errno;
    use std::mem::transmute;

    // Rust can emit separate addresses for the same function in different
    // codegen units. Exercise the typed export in each DLL independently.
    const MODERN_EXPORTS: [&[crate::Export]; 2] = [
        super::super::EXTRA_EXPORTS,
        crate::misc::msvcp_win::EXTRA_EXPORTS,
    ];

    fn export(exports: &[crate::Export], name: &str) -> *const () {
        let mut matches = exports.iter().filter(|entry| entry.name == name);
        let p = matches
            .next()
            .unwrap_or_else(|| panic!("missing {name}"))
            .ptr
            .0;
        assert!(!p.is_null() && matches.next().is_none(), "{name}");
        p
    }

    #[test]
    fn char_table_uses_unsigned_bytes_and_unaligned_borrowed_masks() {
        for exports in MODERN_EXPORTS {
            unsafe {
                let ctor: unsafe extern "win64" fn(
                    *mut CtypeChar,
                    *const u16,
                    u8,
                    usize,
                ) -> *mut CtypeChar =
                    transmute(export(exports, "??0?$ctype@D@std@@QEAA@PEBF_N_K@Z"));
                let classify: unsafe extern "win64" fn(
                    *const CtypeChar,
                    *const u8,
                    *const u8,
                    *mut u16,
                ) -> *const u8 =
                    transmute(export(exports, "?is@?$ctype@D@std@@QEBAPEBDPEBD0PEAF@Z"));
                let table: unsafe extern "win64" fn(*const CtypeChar) -> *const u16 =
                    transmute(export(exports, "?table@?$ctype@D@std@@QEBAPEBFXZ"));
                let classic: unsafe extern "win64" fn() -> *const u16 =
                    transmute(export(exports, "?classic_table@?$ctype@D@std@@SAPEBFXZ"));
                assert_eq!(
                    export(exports, "?table_size@?$ctype@D@std@@2_KB")
                        .cast::<usize>()
                        .read_unaligned(),
                    256
                );
                assert_eq!(classic().add(b'7' as usize).read_unaligned() & 4, 4);
                assert_eq!(classic().add(255).read_unaligned(), 0);
                let mut storage = [0u64; 7];
                let obj = storage.as_mut_ptr().cast::<u8>().add(1).cast::<CtypeChar>();
                let mut masks = [0u64; 65];
                let custom = masks.as_mut_ptr().cast::<u8>().add(1).cast::<u16>();
                custom.add(255).write_unaligned(0x8123);
                custom.add(0).write_unaligned(0x20);
                assert_eq!(ctor(obj, custom, 0, 0x1_0000_0003), obj);
                assert_eq!(read_field::<_, u32>(obj, 8), 3);
                assert_eq!(table(obj), custom.cast_const());
                assert_eq!(
                    read_field::<_, *const ()>(obj, 0),
                    export(exports, "??_7?$ctype@D@std@@6B@")
                );
                let bytes = [0u8, 255, 1];
                let first = bytes.as_ptr();
                let last = first.add(3);
                let mut result = [0xa5u8; 8];
                let dst = result.as_mut_ptr().add(1).cast::<u16>();
                assert_eq!(classify(obj, first, last, dst), last);
                assert_eq!(result, [0xa5, 0x20, 0, 0x23, 0x81, 0, 0, 0xa5]);
                assert_eq!(char_is_ch(obj, 0x8000, 255), 1);
                assert_eq!(char_scan_is(obj, 0x8000, first, last), first.add(1));
                assert_eq!(char_scan_not(obj, 0x8000, first.add(1), last), first.add(2));
                assert_eq!(char_scan_is(obj, 4, first, last), last);
                assert_eq!(classify(obj, last, last, null_mut()), last);
                assert!(classify(obj, first, last, null_mut()).is_null());
                assert!(classify(obj, last, first, dst).is_null());
                assert_eq!(result, [0xa5, 0x20, 0, 0x23, 0x81, 0, 0, 0xa5]);
                char_dtor(obj);
                assert_eq!(custom.add(255).read_unaligned(), 0x8123);
                assert!(ctor(null_mut(), null(), 0, 0).is_null());
                assert!(table(null()).is_null());
            }
        }
    }

    #[test]
    fn wide_and_short_have_distinct_rtti_and_preserve_range_boundaries() {
        for exports in MODERN_EXPORTS {
            unsafe {
                let ctor: unsafe extern "win64" fn(*mut CtypeW, usize) -> *mut CtypeW =
                    transmute(export(exports, "??0?$ctype@_W@std@@QEAA@_K@Z"));
                let classify: unsafe extern "win64" fn(
                    *const CtypeW,
                    *const u16,
                    *const u16,
                    *mut u16,
                ) -> *const u16 =
                    transmute(export(exports, "?is@?$ctype@_W@std@@QEBAPEB_WPEB_W0PEAF@Z"));
                let lower: unsafe extern "win64" fn(
                    *const CtypeW,
                    *mut u16,
                    *const u16,
                ) -> *const u16 = transmute(export(
                    exports,
                    "?tolower@?$ctype@_W@std@@QEBAPEB_WPEA_WPEB_W@Z",
                ));
                let short_cat: unsafe extern "win64" fn(*mut *const Facet, *const c_void) -> usize =
                    transmute(export(
                        exports,
                        "?_Getcat@?$ctype@G@std@@SA_KPEAPEBVfacet@locale@2@PEBV42@@Z",
                    ));
                let mut storage = [0u64; 13];
                let obj = storage.as_mut_ptr().cast::<u8>().add(1).cast::<CtypeW>();
                assert_eq!(ctor(obj, 12), obj);
                assert_eq!(read_field::<_, u32>(obj, 8), 12);
                assert_eq!(
                    read_field::<_, *const ()>(obj, 0),
                    export(exports, "??_7?$ctype@_W@std@@6B@")
                );
                let td = __RTtypeid(obj.cast());
                assert_eq!(td, WIDE_VTABLE.descriptor(0));
                assert_eq!(
                    __RTDynamicCast(obj.cast(), 0, td, BASE_VTABLE.descriptor(0), 0),
                    obj.cast()
                );
                assert!(
                    __RTDynamicCast(obj.cast(), 0, td, SHORT_VTABLE.descriptor(0), 0).is_null()
                );
                let mut bytes = [0x55, b'7', 0, b'A', 0, 0xa9, 3, b' ', 0, 0x66];
                let first = bytes.as_mut_ptr().add(1).cast::<u16>();
                let last = first.add(4).cast_const();
                let mut masks = [0xa5u8; 10];
                let dst = masks.as_mut_ptr().add(1).cast::<u16>();
                assert_eq!(classify(obj, first, last, dst), last);
                assert_eq!(dst.read_unaligned() & 4, 4);
                assert_eq!(dst.add(2).read_unaligned() & 0x101, 0x101);
                assert_eq!((masks[0], masks[9]), (0xa5, 0xa5));
                assert_eq!(
                    wide_scan_is(obj, 0x100, first, last),
                    first.add(1).cast_const()
                );
                assert_eq!(
                    wide_scan_not(obj, 0x100, first.add(1), last),
                    first.add(3).cast_const()
                );
                assert_eq!(lower(obj, first, last), last);
                assert_eq!(bytes, [0x55, b'7', 0, b'a', 0, 0xa9, 3, b' ', 0, 0x66]);
                let bad_end = last.cast::<u8>().sub(1).cast();
                assert!(wide_toupper(obj, first, bad_end).is_null());
                assert_eq!(bytes[3], b'a');
                assert_eq!(wide_toupper(obj, first, last), last);
                assert_eq!(bytes[3], b'A');
                wide_dtor(obj);

                let mut slot = [0u64; 2];
                let out = slot.as_mut_ptr().cast::<u8>().add(1).cast::<*const Facet>();
                assert_eq!(short_cat(null_mut(), null()), 2);
                assert_eq!(short_cat(out, null()), 2);
                let short = out.read_unaligned().cast_mut().cast::<CtypeW>();
                assert!(!short.is_null());
                assert_eq!(read_field::<_, u32>(short, 8), 0);
                assert_eq!(
                    read_field::<_, *const ()>(short, 0),
                    export(exports, "??_7?$ctype@G@std@@6B@")
                );
                assert_eq!(__RTtypeid(short.cast()), SHORT_VTABLE.descriptor(0));
                assert_eq!(short_cat(out, null()), 2);
                assert_eq!(out.read_unaligned(), short.cast());
                assert_eq!(wide_deleting_dtor(short, 1), short);
            }
        }
    }

    #[test]
    fn case_mapping_uses_the_facet_lcid_or_name_and_encodes_back_to_one_byte() {
        use crate::misc::{msvcp100, msvcp110, msvcp120, msvcp60, msvcp80, msvcp90};
        type Byte = unsafe extern "win64" fn(*const u8, u8) -> u8;
        type Wide = unsafe extern "win64" fn(*const u8, u16) -> u16;

        for (old, exports) in [
            (true, msvcp60::EXTRA_EXPORTS),
            (true, msvcp80::EXTRA_EXPORTS),
            (true, msvcp90::EXTRA_EXPORTS),
            (true, msvcp100::EXTRA_EXPORTS),
            (false, msvcp110::EXTRA_EXPORTS),
            (false, msvcp120::EXTRA_EXPORTS),
            (false, MODERN_EXPORTS[0]),
            (false, MODERN_EXPORTS[1]),
        ] {
            unsafe {
                let lower: Byte = transmute(export(exports, "?do_tolower@?$ctype@D@std@@MEBADD@Z"));
                let upper: Byte = transmute(export(exports, "?do_toupper@?$ctype@D@std@@MEBADD@Z"));
                let wlower: Wide =
                    transmute(export(exports, "?do_tolower@?$ctype@G@std@@MEBAGG@Z"));
                let wupper: Wide =
                    transmute(export(exports, "?do_toupper@?$ctype@G@std@@MEBAGG@Z"));
                let mut storage = [0u8; 97];
                let obj = storage.as_mut_ptr().add(1);
                assert_eq!(upper(obj, b'i'), b'I');
                assert_eq!(wlower(obj, 0x130), 0x130);
                let name = crate::strings::to_wide_z("tr-TR");
                if old {
                    write_field(obj, CTYPE_OFFSET, 0x041fu32);
                    write_field(obj, CTYPE_OFFSET + 4, 1254u32);
                } else {
                    write_field(obj, CTYPE_OFFSET, 1254u32);
                    write_field(obj, offset_of!(CtypeChar, locale_name), name.as_ptr());
                }
                assert_eq!(wupper(obj, b'i' as u16), 0x130);
                assert_eq!(wlower(obj, b'I' as u16), 0x131);
                assert_eq!(upper(obj, b'i'), 0xdd);
                assert_eq!(lower(obj, b'I'), 0xfd);
                // A single char cannot hold the UTF-8 spelling of dotted I.
                write_field(obj, CTYPE_OFFSET + if old { 4 } else { 0 }, 65001u32);
                assert_eq!(upper(obj, b'i'), b'i');
            }
        }
    }

    #[test]
    fn conversion_observes_single_byte_codepage_and_errno() {
        for exports in MODERN_EXPORTS {
            unsafe {
                let widen: unsafe extern "win64" fn(*const CtypeW, u8) -> u16 =
                    transmute(export(exports, "?_Dowiden@?$ctype@G@std@@IEBAGD@Z"));
                let narrow: unsafe extern "win64" fn(*const CtypeW, u16, u8) -> u8 =
                    transmute(export(exports, "?_Donarrow@?$ctype@_W@std@@IEBAD_WD@Z"));
                let mut storage = [0u64; 13];
                let obj = storage.as_mut_ptr().cast::<u8>().add(1).cast::<CtypeW>();
                assert_eq!(short_ctor(obj), obj);
                let previous = errno::get();
                errno::set(0);
                assert_eq!(widen(obj, 0xff), 0xff);
                assert_eq!(narrow(obj, 0xff, b'?'), 0xff);
                assert_eq!(narrow(obj, 0x100, b'?'), b'?');
                assert_eq!(errno::get(), errno::EILSEQ);
                let cvt = |page, mb_cur_max| Cvtvec {
                    page,
                    mb_cur_max,
                    is_clocale: 0,
                    is_lead_byte: [0; 32],
                };
                write_field(obj, offset_of!(CtypeW, cvt), cvt(1252, 1));
                assert_eq!(widen(obj, 0x80), 0x20ac);
                assert_eq!(narrow(obj, 0x20ac, b'?'), 0x80);
                // Even with an ANSI code page, the captured C locale uses raw bytes.
                write_field(
                    obj,
                    offset_of!(CtypeW, cvt),
                    Cvtvec {
                        is_clocale: 1,
                        ..cvt(1252, 1)
                    },
                );
                assert_eq!(widen(obj, 0x80), 0x80);
                errno::set(0);
                let mut sjis = cvt(932, 2);
                sjis.is_lead_byte[0x81 / 8] = 1 << (0x81 % 8);
                write_field(obj, offset_of!(CtypeW, cvt), sjis);
                assert_eq!(widen(obj, 0x81), 0xffff);
                assert_eq!(errno::get(), 0);
                write_field(obj, offset_of!(CtypeW, cvt), cvt(65001, 4));
                errno::set(0);
                assert_eq!(narrow(obj, 0xe9, b'!'), b'!');
                assert_eq!(widen(obj, 0xc3), 0xffff);
                assert_eq!(errno::get(), 0);
                assert_eq!(widen(obj, 0xff), 0xffff);
                assert_eq!(errno::get(), errno::EILSEQ);
                errno::set(previous);
                wide_dtor(obj);
            }
        }
    }

    unsafe extern "win64" fn custom_is(
        _obj: u64,
        mask: u64,
        ch: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
    ) -> u64 {
        u64::from(mask == 4 && ch == b'Z' as u64)
    }

    unsafe extern "win64" fn custom_narrow(
        _obj: u64,
        first: u64,
        last: u64,
        default: u64,
        dest: u64,
        _: u64,
        _: u64,
        _: u64,
    ) -> u64 {
        if last == first + 4 && default == 0xfe && dest != 0 {
            (dest as *mut u8).write(default as u8);
            return first + 2;
        }
        0
    }

    #[test]
    fn guest_overrides_and_qualified_methods_use_different_paths() {
        for exports in MODERN_EXPORTS {
            unsafe {
                let narrow: unsafe extern "win64" fn(
                    *const CtypeW,
                    *const u16,
                    *const u16,
                    u8,
                    *mut u8,
                ) -> *const u16 = transmute(export(
                    exports,
                    "?narrow@?$ctype@G@std@@QEBAPEBGPEBG0DPEAD@Z",
                ));
                let base: unsafe extern "win64" fn(
                    *const CtypeW,
                    *const u16,
                    *const u16,
                    u8,
                    *mut u8,
                ) -> *const u16 = transmute(export(
                    exports,
                    "?do_narrow@?$ctype@G@std@@MEBAPEBGPEBG0DPEAD@Z",
                ));
                let mut slots = [0u64; 16];
                let vt = slots.as_mut_ptr().cast::<u8>().add(1).cast::<Ptr>();
                for (i, slot) in WIDE_SLOTS.iter().enumerate() {
                    vt.add(i).write_unaligned(*slot);
                }
                vt.add(4).write_unaligned(Ptr(custom_is as *const ()));
                vt.add(13).write_unaligned(Ptr(custom_narrow as *const ()));
                let mut storage = [0u64; 13];
                let obj = storage.as_mut_ptr().cast::<u8>().add(1).cast::<CtypeW>();
                assert_eq!(short_ctor(obj), obj);
                write_field(obj, 0, vt.cast_const());
                let chars = [0u8, b'1', 0, b'Z', 0];
                let first = chars.as_ptr().add(1).cast::<u16>();
                let last = first.add(2);
                assert_eq!(wide_do_is_ch(obj, 4, b'1' as u16), 1);
                assert_eq!(wide_is_ch(obj, 4, b'1' as u16), 0);
                assert_eq!(wide_scan_is(obj, 4, first, last), first.add(1));
                let mut out = [0x55; 3];
                assert_eq!(
                    narrow(obj, first, last, 0xfe, out.as_mut_ptr()),
                    first.add(1)
                );
                assert_eq!(out, [0xfe, 0x55, 0x55]);
                assert_eq!(base(obj, first, last, 0xfe, out.as_mut_ptr()), last);
                assert_eq!(out, [b'1', b'Z', 0x55]);
                wide_dtor(obj);
            }
        }
    }
}
