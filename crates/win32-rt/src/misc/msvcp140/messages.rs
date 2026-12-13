// SPDX-License-Identifier: LGPL-2.1-or-later
// The Win64 names come from Wine 12.0-rc2 dlls/msvcp{60,80,90,_win}
// specs, which list these functions as stubs. The behavior is based on
// Microsoft STL vs-2019-16.5 stl/inc/xlocmes (messages and messages_base)
// and stl/inc/xlocinfo.h (_X_MESSAGES). No external catalog is installed.

//! MSVC's base messages facet has no catalog state. Derived classes may
//! provide a catalog by overriding do_open, do_get and do_close. In the
//! base implementation open fails, and get copies the caller's complete
//! default basic_string, preserving embedded NULs and element width.

use super::{
    facet_ctor, facet_decref, facet_dtor, facet_incref,
    locale::{
        self,
        legacy::{facet100_ctor, facet100_dtor, Old},
        BasicString, Kind,
    },
    read_field,
    rtti::{deleting_dtor, register_slots, Table},
    write_field, Facet,
};
use crate::kernel32::memory::inaccessible;
use crate::ucrt::heap;
use crate::Ptr;
use std::ffi::c_char;
use std::mem::size_of;
use std::ptr::{self, null, null_mut};

const CATEGORY: usize = 6;
const BASE: &[u8] = b".?AUmessages_base@std@@";
const FACET: &[u8] = b".?AVfacet@locale@std@@";
const _: () = assert!(size_of::<Facet>() == 16);

static BASE_TABLE: Table<1, 2> = Table::new(
    &raw const BASE_TABLE,
    [BASE, FACET],
    [Ptr(delete::<true> as *const ())],
);

const fn slots<const V: u32, const N: usize, T: Copy + Default + Eq>() -> [Ptr; N] {
    let mut result = [Ptr(null()); N];
    if V <= 100 {
        result[0] = Ptr(delete::<true> as *const ());
    } else {
        result[0] = Ptr(delete::<false> as *const ());
        result[1] = Ptr(facet_incref as *const ());
        result[2] = Ptr(facet_decref as *const ());
    }
    result[N - 3] = Ptr(do_open as *const ());
    result[N - 2] = Ptr(do_get::<V, T> as *const ());
    result[N - 1] = Ptr(do_close as *const ());
    result
}

macro_rules! tables {
    ($v:literal,$n:literal,$char:ident,$wide:ident,$short:ident) => {
        static $char: Table<$n, 3> = Table::new(
            &raw const $char,
            [b".?AV?$messages@D@std@@", BASE, FACET],
            slots::<$v, $n, u8>(),
        );
        static $wide: Table<$n, 3> = Table::new(
            &raw const $wide,
            [b".?AV?$messages@_W@std@@", BASE, FACET],
            slots::<$v, $n, u16>(),
        );
        static $short: Table<$n, 3> = Table::new(
            &raw const $short,
            [b".?AV?$messages@G@std@@", BASE, FACET],
            slots::<$v, $n, u16>(),
        );
    };
}

tables!(60, 4, CHAR60, WIDE60, SHORT60);
tables!(80, 4, CHAR80, WIDE80, SHORT80);
tables!(90, 4, CHAR90, WIDE90, SHORT90);
tables!(100, 4, CHAR100, WIDE100, SHORT100);
tables!(110, 6, CHAR110, WIDE110, SHORT110);
tables!(140, 6, CHAR140, WIDE140, SHORT140);

fn table<const V: u32>(kind: Kind) -> &'static [Ptr] {
    let index = match kind {
        Kind::Char => 0,
        Kind::Wide => 1,
        Kind::Short => 2,
    };
    match V {
        60 => &[&CHAR60, &WIDE60, &SHORT60][index].slots,
        80 => &[&CHAR80, &WIDE80, &SHORT80][index].slots,
        90 => &[&CHAR90, &WIDE90, &SHORT90][index].slots,
        100 => &[&CHAR100, &WIDE100, &SHORT100][index].slots,
        110 | 120 => &[&CHAR110, &WIDE110, &SHORT110][index].slots,
        140 => &[&CHAR140, &WIDE140, &SHORT140][index].slots,
        _ => unreachable!("unknown messages ABI"),
    }
}

pub(super) fn register_static_vtables() {
    register_slots(&BASE_TABLE.slots);
    for kind in [Kind::Char, Kind::Wide, Kind::Short] {
        for slots in [
            table::<60>(kind),
            table::<80>(kind),
            table::<90>(kind),
            table::<100>(kind),
            table::<110>(kind),
            table::<140>(kind),
        ] {
            register_slots(slots);
        }
    }
}

pub(in crate::misc) unsafe extern "win64" fn base_refs(
    this: *mut Facet,
    refs: usize,
) -> *mut Facet {
    if !facet100_ctor(this, refs).is_null() {
        write_field(this, 0, BASE_TABLE.slots.as_ptr());
    }
    this
}

pub(in crate::misc) unsafe extern "win64" fn base_ctor(this: *mut Facet) {
    base_refs(this, 0);
}

unsafe extern "win64" fn delete<const OLD: bool>(this: *mut Facet, flags: u32) -> *mut Facet {
    deleting_dtor(this, flags, |p| {
        if OLD {
            facet100_dtor(p)
        } else {
            facet_dtor(p)
        }
    })
}

// xlocmes, messages::_Init. All state is in the locale::facet header,
// which the base constructor already set. In particular _Init on an
// existing derived object must preserve its vptr and reference count.
pub(in crate::misc) unsafe extern "win64" fn init(_this: *mut Facet, _info: *const u8) {}

unsafe fn construct<const V: u32>(this: *mut Facet, kind: Kind, refs: usize) -> *mut Facet {
    if this.is_null() {
        return null_mut();
    }
    if V <= 100 {
        facet100_ctor(this, refs);
    } else {
        facet_ctor(this, refs);
    }
    write_field(this, 0, table::<V>(kind).as_ptr());
    this
}

const fn kind<const K: u8>() -> Kind {
    match K {
        b'D' => Kind::Char,
        b'W' => Kind::Wide,
        b'G' => Kind::Short,
        _ => panic!("unknown messages type"),
    }
}

pub(in crate::misc) unsafe extern "win64" fn ctor_info<const V: u32, const K: u8>(
    this: *mut Facet,
    _info: *const u8,
    refs: usize,
) -> *mut Facet {
    construct::<V>(this, kind::<K>(), refs)
}

pub(in crate::misc) unsafe extern "win64" fn ctor_name<const V: u32, const K: u8>(
    this: *mut Facet,
    name: *const c_char,
    refs: usize,
) -> *mut Facet {
    if this.is_null() || name.is_null() {
        return null_mut();
    }
    locale::with_locinfo(name, |info| ctor_info::<V, K>(this, info, refs)).unwrap_or(null_mut())
}

pub(in crate::misc) unsafe extern "win64" fn ctor_refs<const V: u32, const K: u8>(
    this: *mut Facet,
    refs: usize,
) -> *mut Facet {
    ctor_name::<V, K>(this, c"C".as_ptr(), refs)
}

pub(in crate::misc) unsafe extern "win64" fn ctor<const V: u32, const K: u8>(this: *mut Facet) {
    ctor_refs::<V, K>(this, 0);
}

pub(super) unsafe fn getcat<const V: u32>(kind: Kind, out: *mut *const Facet) -> usize {
    if !out.is_null() && out.read_unaligned().is_null() {
        let this = heap::calloc(1, size_of::<Facet>()).cast::<Facet>();
        if !this.is_null() {
            out.write_unaligned(construct::<V>(this, kind, 0));
        }
    }
    CATEGORY
}

pub(in crate::misc) extern "win64" fn category60() -> usize {
    CATEGORY
}

pub(in crate::misc) unsafe extern "win64" fn category80<const K: u8>(
    out: *mut *const Facet,
) -> usize {
    getcat::<80>(kind::<K>(), out)
}

pub(in crate::misc) unsafe extern "win64" fn category90<const K: u8>(
    out: *mut *const Facet,
    loc: *const usize,
) -> usize {
    if !out.is_null() && out.read_unaligned().is_null() && !loc.is_null() {
        let name = Old::V90.locale_name(loc);
        return locale::with_locinfo(name, |_| getcat::<90>(kind::<K>(), out)).unwrap_or(CATEGORY);
    }
    getcat::<90>(kind::<K>(), out)
}

// Only versions with the pre-VS2012 vtable export these public methods.
// Newer DLLs reach their qualified methods through the locale facet slots.
unsafe fn target(this: *const Facet, slot: usize) -> *const () {
    if this.is_null() {
        return null();
    }
    let vtable: *const Ptr = read_field(this, 0);
    if vtable.is_null() {
        null()
    } else {
        vtable.add(slot).read_unaligned().0
    }
}

// xlocmes, messages::do_open. Windows STL does not provide catalog handles.
pub(in crate::misc) unsafe extern "win64" fn do_open(
    _this: *const Facet,
    _name: *const u8,
    _locale: *const usize,
) -> i32 {
    -1
}

pub(in crate::misc) unsafe extern "win64" fn open(
    this: *const Facet,
    name: *const u8,
    loc: *const usize,
) -> i32 {
    let method = target(this, 1);
    if method.is_null() || method == do_open as *const () {
        return do_open(this, name, loc);
    }
    crate::call_guest8(
        method as usize,
        this as u64,
        name as u64,
        loc as u64,
        0,
        0,
        0,
        0,
        0,
    ) as i32
}

// xlocmes, messages::do_close. There is no native catalog resource.
// A derived implementation can still receive every close through slot 3.
pub(in crate::misc) unsafe extern "win64" fn do_close(_this: *const Facet, _catalog: i32) {}

pub(in crate::misc) unsafe extern "win64" fn close(this: *const Facet, catalog: i32) {
    let method = target(this, 3);
    if !method.is_null() && method != do_close as *const () {
        crate::call_guest8(
            method as usize,
            this as u64,
            catalog as u32 as u64,
            0,
            0,
            0,
            0,
            0,
            0,
        );
    }
}

// VC6 has a counted pointer and a copy-on-write reference byte or
// code unit before its payload. The empty string can have a null pointer.
// Validate the complete payload before constructing a return object.
unsafe fn borrow60<T: Copy + Default + Eq>(src: *const u8) -> Option<(*const T, usize)> {
    let len = Old::V60.string_len(src);
    let capacity = read_field::<_, usize>(src, 24);
    if len > capacity {
        return None;
    }
    let data = read_field::<_, *const T>(src, 8);
    if data.is_null() {
        return (capacity == 0).then_some((data, 0));
    }
    let width = size_of::<T>();
    let bytes = capacity.checked_add(1)?.checked_mul(width)?;
    let owner = (data as usize).checked_sub(width)?;
    if bytes > isize::MAX as usize
        || inaccessible(data as usize, bytes, false).is_some()
        || crate::heap::size(owner as *mut _).is_some_and(|n| n.saturating_sub(width) < bytes)
    {
        return None;
    }
    (data.add(len).read_unaligned() == T::default()).then_some((data, len))
}

// Win64 returns basic_string through a caller-owned buffer following this.
// Width determines the inline capacity. Legacy strings also carry a leading
// or trailing allocator field. Use the same copy paths as the CRT exports.
pub(in crate::misc) unsafe extern "win64" fn do_get<const V: u32, T: Copy + Default + Eq>(
    _this: *const Facet,
    out: *mut u8,
    _catalog: i32,
    _set: i32,
    _message: i32,
    fallback: *const u8,
) -> *mut u8 {
    let bytes = if matches!(V, 80 | 90 | 100) {
        40
    } else {
        size_of::<BasicString>()
    };
    if out.is_null()
        || fallback.is_null()
        || inaccessible(out as usize, bytes, true).is_some()
        || inaccessible(fallback as usize, bytes, false).is_some()
    {
        return null_mut();
    }
    if ptr::eq(out, fallback) {
        return out;
    }
    if V <= 100 {
        let old = match V {
            60 => Old::V60,
            80 => Old::V80,
            90 => Old::V90,
            100 => Old::V100,
            _ => unreachable!("unknown message string layout"),
        };
        // VC8/9 and VC10 use the same union/length/capacity triplet as
        // newer strings, with an allocator word before or after it.
        let view = if V == 60 {
            borrow60::<T>(fallback)
        } else {
            let start = if V == 100 { fallback } else { fallback.add(8) };
            BasicString::borrow::<T>(start.cast())
        };
        let Some((data, len)) = view else {
            return null_mut();
        };
        return old.write_units(out, data, len);
    }
    let Some((data, len)) = BasicString::borrow::<T>(fallback.cast()) else {
        return null_mut();
    };
    BasicString::construct(out.cast(), data, len, V >= 140).cast()
}

pub(in crate::misc) unsafe extern "win64" fn get<const V: u32, T: Copy + Default + Eq>(
    this: *const Facet,
    out: *mut u8,
    catalog: i32,
    set: i32,
    message: i32,
    fallback: *const u8,
) -> *mut u8 {
    let method = target(this, 2);
    if method.is_null() || out.is_null() {
        return null_mut();
    }
    if method == do_get::<V, T> as *const () {
        return do_get::<V, T>(this, out, catalog, set, message, fallback);
    }
    crate::call_guest8(
        method as usize,
        this as u64,
        out as u64,
        catalog as u32 as u64,
        set as u32 as u64,
        message as u32 as u64,
        fallback as u64,
        0,
        0,
    ) as *mut u8
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        misc::{msvcp60, msvcp80, msvcp90, msvcp_win},
        Export,
    };
    use std::mem::transmute;

    const DLLS: [(Old, &[Export]); 3] = [
        (Old::V60, msvcp60::EXTRA_EXPORTS),
        (Old::V80, msvcp80::EXTRA_EXPORTS),
        (Old::V90, msvcp90::EXTRA_EXPORTS),
    ];

    fn find(exports: &[Export], name: &str) -> *const () {
        let mut found = exports.iter().filter(|e| e.name == name);
        let p = found
            .next()
            .unwrap_or_else(|| panic!("missing {name}"))
            .ptr
            .0;
        assert!(!p.is_null() && found.next().is_none(), "{name}");
        p
    }

    type Open = unsafe extern "win64" fn(*const Facet, *const u8, *const usize) -> i32;
    type Get = unsafe extern "win64" fn(*const Facet, *mut u8, i32, i32, i32, *const u8) -> *mut u8;
    type Close = unsafe extern "win64" fn(*const Facet, i32);

    unsafe fn check_old<T: Copy + Default + Eq + std::fmt::Debug>(
        old: Old,
        exports: &[Export],
        tag: &str,
        value: &[T],
    ) {
        let width = size_of::<T>();
        let class = format!("?$messages@{tag}@std@@");
        let string =
            format!("?$basic_string@{tag}U?$char_traits@{tag}@std@@V?$allocator@{tag}@2@@2@");
        let name = "?$basic_string@DU?$char_traits@D@std@@V?$allocator@D@2@@2@";
        let symbol = |s: &str| find(exports, s);
        let new: unsafe extern "win64" fn(*mut Facet, usize) -> *mut Facet =
            transmute(symbol(&format!("??0{class}QEAA@_K@Z")));
        let init: unsafe extern "win64" fn(*mut Facet, *const u8) =
            transmute(symbol(&format!("?_Init@{class}IEAAXAEBV_Locinfo@2@@Z")));
        let access: Open = transmute(symbol(&format!(
            "?open@{class}QEBAHAEBV{name}AEBVlocale@2@@Z"
        )));
        let lookup: Get = transmute(symbol(&format!("?get@{class}QEBA?AV{string}HHHAEBV32@@Z")));
        let finish: Close = transmute(symbol(&format!("?close@{class}QEBAXH@Z")));
        let visibility = if old == Old::V60 { "U" } else { "M" };
        let destroy: unsafe extern "win64" fn(*mut Facet) =
            transmute(symbol(&format!("??1{class}{visibility}EAA@XZ")));
        let mut storage = [0xa5u8; 18];
        let obj = storage.as_mut_ptr().add(1).cast::<Facet>();
        let refs = 0x1_0000_0004;
        assert_eq!(new(obj, refs), obj);
        let slots: *const Ptr = read_field(obj, 0);
        init(obj, null());
        assert_eq!(read_field::<_, usize>(obj, 8), refs);
        assert_eq!(read_field::<_, *const Ptr>(obj, 0), slots);
        // Rust may emit distinct function addresses across codegen
        // units. Verify the ABI and behavior at each entry point.
        let qualified: (Open, Get, Close) = (
            transmute(symbol(&format!(
                "?do_open@{class}MEBAHAEBV{name}AEBVlocale@2@@Z"
            ))),
            transmute(symbol(&format!(
                "?do_get@{class}MEBA?AV{string}HHHAEBV32@@Z"
            ))),
            transmute(symbol(&format!("?do_close@{class}MEBAXH@Z"))),
        );
        let table: (Open, Get, Close) = (
            transmute(slots.add(1).read_unaligned().0),
            transmute(slots.add(2).read_unaligned().0),
            transmute(slots.add(3).read_unaligned().0),
        );
        for (access, lookup, finish) in [(access, lookup, finish), qualified, table] {
            let mut input = [0x5au8; 42];
            let mut output = [0x5au8; 42];
            let src = input.as_mut_ptr().add(1);
            let dst = output.as_mut_ptr().add(1);
            let mut filename = [0u8; 40];
            old.string_write(filename.as_mut_ptr(), b"missing".as_ptr(), 7);
            let cat = access(obj, filename.as_ptr(), &0);
            assert_eq!(cat, -1);
            assert_eq!(old.write_units(src, value.as_ptr(), value.len()), src);
            assert!(lookup(obj, dst, cat, 17, 2, null()).is_null());
            let cap_offset = if old == Old::V60 { 24 } else { 32 };
            let saved = read_field::<_, usize>(src, cap_offset);
            write_field(src, cap_offset, usize::MAX);
            assert!(lookup(obj, dst, cat, 17, 2, src).is_null());
            write_field(src, cap_offset, saved);
            assert_eq!(output, [0x5a; 42]);
            assert_eq!(lookup(obj, dst, cat, 17, 2, src), dst);
            assert_eq!(old.string_len(dst), value.len());
            if !value.is_empty() {
                assert_ne!(old.unit_ptr(src, width), old.unit_ptr(dst, width));
            }
            old.destroy_units(src, width);
            let data = old.unit_ptr(dst, width).cast::<T>();
            for (i, x) in value.iter().copied().chain([T::default()]).enumerate() {
                assert_eq!(data.add(i).read_unaligned(), x);
            }
            old.destroy_units(dst, width);
            old.string_dtor(filename.as_mut_ptr());
            finish(obj, cat);
            let guard = old.string_size() + 1;
            assert_eq!(
                [input[0], input[guard], output[0], output[guard]],
                [0x5a; 4]
            );
        }
        destroy(obj);
        assert_eq!([storage[0], storage[17]], [0xa5; 2]);
    }

    #[test]
    fn missing_catalog_returns_independent_strings_in_each_guest_layout() {
        unsafe {
            for (old, exports) in DLLS {
                for bytes in [&b""[..], b"a\0b", b"before\0and beyond the inline capacity"] {
                    check_old(old, exports, "D", bytes);
                }
                for tag in ["G", "_W"] {
                    if old == Old::V60 && tag == "_W" {
                        continue;
                    }
                    check_old(old, exports, tag, &[0x03bbu16, 0, 0x2603]);
                    check_old(
                        old,
                        exports,
                        tag,
                        &[0x03bbu16, 0, 0x2603, 1, 2, 3, 4, 5, 6, 7, 8, 9],
                    );
                }
            }
        }
    }

    unsafe extern "win64" fn custom_open(
        this: u64,
        name: u64,
        loc: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
    ) -> u64 {
        write_field(this as *mut Facet, 16, [name, loc]);
        19
    }
    unsafe extern "win64" fn custom_get(
        this: u64,
        out: u64,
        catalog: u64,
        set: u64,
        msg: u64,
        default: u64,
        _: u64,
        _: u64,
    ) -> u64 {
        write_field(this as *mut Facet, 32, [catalog, set, msg, default]);
        Old::V90.string_write(out as *mut u8, b"catalog".as_ptr(), 7) as u64
    }
    unsafe extern "win64" fn custom_close(
        this: u64,
        cat: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
    ) -> u64 {
        write_field(this as *mut Facet, 64, cat);
        0
    }

    #[test]
    fn virtual_catalog_receives_sret_and_stack_arguments() {
        unsafe {
            let find = |n| find(msvcp90::EXTRA_EXPORTS, n);
            let access:Open=transmute(find("?open@?$messages@D@std@@QEBAHAEBV?$basic_string@DU?$char_traits@D@std@@V?$allocator@D@2@@2@AEBVlocale@2@@Z"));
            let read:Get=transmute(find("?get@?$messages@D@std@@QEBA?AV?$basic_string@DU?$char_traits@D@std@@V?$allocator@D@2@@2@HHHAEBV32@@Z"));
            let base:Get=transmute(find("?do_get@?$messages@D@std@@MEBA?AV?$basic_string@DU?$char_traits@D@std@@V?$allocator@D@2@@2@HHHAEBV32@@Z"));
            let finish: Close = transmute(find("?close@?$messages@D@std@@QEBAXH@Z"));
            let mut raw = [0u8; 74];
            let obj = raw.as_mut_ptr().add(1).cast::<Facet>();
            let mut vt = CHAR90.slots;
            vt[1] = Ptr(custom_open as *const ());
            vt[2] = Ptr(custom_get as *const ());
            vt[3] = Ptr(custom_close as *const ());
            write_field(obj, 0, vt.as_ptr());
            let mut src = [0u8; 40];
            let mut dst = [0u8; 40];
            let name = Old::V90.string_write(src.as_mut_ptr(), b"default".as_ptr(), 7);
            let out = dst.as_mut_ptr();
            let loc = 0usize;
            let cat = access(obj, name, &loc);
            assert_eq!(cat, 19);
            assert_eq!(
                read_field::<_, [u64; 2]>(obj, 16),
                [name as u64, &raw const loc as u64]
            );
            assert_eq!(read(obj, out, cat, 23, 31, name), out);
            assert_eq!(
                read_field::<_, [u64; 4]>(obj, 32),
                [19, 23, 31, name as u64]
            );
            assert_eq!(&dst[8..16], b"catalog\0");
            Old::V90.string_dtor(out);
            assert_eq!(base(obj, out, cat, 1, 2, name), out);
            assert_eq!(&dst[8..16], b"default\0");
            finish(obj, cat);
            assert_eq!(read_field::<_, u64>(obj, 64), 19);
            Old::V90.string_dtor(out);
            Old::V90.string_dtor(name);
        }
    }

    #[test]
    fn legacy_factories_preserve_existing_objects_and_base_reference_width() {
        unsafe {
            for (old, exports) in DLLS {
                let base: unsafe extern "win64" fn(*mut Facet, usize) -> *mut Facet =
                    transmute(find(exports, "??0messages_base@std@@QEAA@_K@Z"));
                let destroy: unsafe extern "win64" fn(*mut Facet) =
                    transmute(find(exports, "??1messages_base@std@@UEAA@XZ"));
                let mut buf = [0xa5u8; 18];
                let obj = buf.as_mut_ptr().add(1).cast::<Facet>();
                assert_eq!(base(obj, usize::MAX), obj);
                assert_eq!(read_field::<_, usize>(obj, 8), usize::MAX);
                assert_eq!(
                    read_field::<_, *const Ptr>(obj, 0),
                    BASE_TABLE.slots.as_ptr()
                );
                destroy(obj);
                let mut result = [0u8; 9];
                let out = result.as_mut_ptr().add(1).cast::<*const Facet>();
                match old {
                    Old::V60 => {
                        let factory: extern "win64" fn() -> usize =
                            transmute(find(exports, "?_Getcat@?$messages@D@std@@SA_KXZ"));
                        assert_eq!(factory(), 6);
                        continue;
                    }
                    Old::V80 => {
                        let factory: unsafe extern "win64" fn(*mut *const Facet) -> usize =
                            transmute(find(
                                exports,
                                "?_Getcat@?$messages@D@std@@SA_KPEAPEBVfacet@locale@2@@Z",
                            ));
                        assert_eq!(factory(out), 6);
                    }
                    Old::V90 => {
                        let factory: unsafe extern "win64" fn(
                            *mut *const Facet,
                            *const usize,
                        ) -> usize = transmute(find(
                            exports,
                            "?_Getcat@?$messages@D@std@@SA_KPEAPEBVfacet@locale@2@PEBV42@@Z",
                        ));
                        assert_eq!(factory(out, &0), 6);
                        let before = out.read_unaligned();
                        assert_eq!(factory(out, &0), 6);
                        assert_eq!(out.read_unaligned(), before);
                    }
                    _ => unreachable!(),
                }
                let p = out.read_unaligned().cast_mut();
                assert!(!p.is_null());
                assert_eq!(read_field::<_, usize>(p, 8), 0);
                delete::<true>(p, 1);
            }
        }
    }

    #[test]
    fn inbox_ids_and_modern_private_facets_return_large_aligned_strings() {
        unsafe {
            for (tag, id, kind) in [
                ("D", &locale::ID_MESSAGES_D, Kind::Char),
                ("G", &locale::ID_MESSAGES_G, Kind::Short),
                ("_W", &locale::ID_MESSAGES_W, Kind::Wide),
            ] {
                assert_eq!(
                    find(
                        msvcp_win::EXTRA_EXPORTS,
                        &format!("?id@?$messages@{tag}@std@@2V0locale@2@A")
                    ),
                    ptr::from_ref(id).cast::<()>()
                );
                let mut facet = null();
                assert_eq!(getcat::<140>(kind, &mut facet), 6);
                assert_eq!(
                    read_field::<_, *const Ptr>(facet, 0),
                    table::<140>(kind).as_ptr()
                );
                delete::<false>(facet.cast_mut(), 1);
            }
            let mut src = [0u8; 33];
            let mut dst = [0u8; 33];
            let data = vec![0x2603u16; 2111];
            let fallback = BasicString::construct(
                src.as_mut_ptr().add(1).cast(),
                data.as_ptr(),
                data.len(),
                true,
            );
            assert!(!fallback.is_null());
            let mut facet = null();
            getcat::<140>(Kind::Wide, &mut facet);
            let vt: *const Ptr = read_field(facet, 0);
            let get: Get = transmute(vt.add(4).read_unaligned().0);
            let out = dst.as_mut_ptr().add(1);
            assert_eq!(get(facet, out, -1, 0, 0, fallback.cast()), out);
            assert_eq!(read_field::<_, usize>(out, 0) % 32, 0);
            assert_eq!(
                fallback.read_unaligned().into_units::<u16>(),
                Some(data.clone())
            );
            assert_eq!(
                out.cast::<BasicString>()
                    .read_unaligned()
                    .into_units::<u16>(),
                Some(data)
            );
            // The caller owns fallback. Invalid length/capacity or a
            // missing inline terminator must leave the output untouched.
            let mut malformed = [0x55u8; 32];
            write_field(malformed.as_mut_ptr(), 16, 2usize);
            write_field(malformed.as_mut_ptr(), 24, 7usize);
            dst.fill(0x77);
            assert!(get(facet, out, -1, 0, 0, malformed.as_ptr()).is_null());
            assert_eq!(dst, [0x77; 33]);
            write_field(malformed.as_mut_ptr(), 16, 8usize);
            assert!(get(facet, out, -1, 0, 0, malformed.as_ptr()).is_null());
            assert_eq!(dst, [0x77; 33]);
            delete::<false>(facet.cast_mut(), 1);
        }
    }
}
