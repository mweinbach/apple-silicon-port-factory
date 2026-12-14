// Adapted from Wine 12.0-rc2 dlls/msvcp60/ios.c, dlls/msvcp90/ios.c
// and dlls/msvcp{60,80,90}/*.spec.
// Copyright 2010-2011 Piotr Caban for CodeWeavers
// SPDX-License-Identifier: LGPL-2.1-or-later

//! Legacy basic_istringstream, basic_ostringstream and basic_stringstream.
//! The buffer belongs to the complete object. The basic_ios pointer may be
//! shared by a further derived class, so constructors respect the hidden
//! most-derived argument and any vbtable already supplied by that class.

use super::{
    ensure_vtables_registered,
    ios::{self as base_ios, legacy as ios_legacy},
    ios_rdbuf_get,
    istream::{
        self,
        legacy::{
            copy_gcount, derived_offset, destroy_derived, finish_derived, initialize_derived,
            DerivedTables,
        },
    },
    legacy::exceptions::throw_bad_alloc,
    locale::Kind,
    rtti, stream_ios, stringbuf, write_field, BasicIos,
};
use crate::Ptr;
use std::{mem::size_of, ptr};

// The class selector is independent of the caller's openmode bits.
const INPUT: u8 = 1;
const OUTPUT: u8 = 2;
const DUPLEX: u8 = 3;

const fn ios_offset(version: u32, class: u8) -> usize {
    derived_offset(class) + stringbuf::size(version)
}
const fn object_size(version: u32, class: u8) -> usize {
    ios_offset(version, class) + size_of::<BasicIos>()
}

macro_rules! tables {
    ($id:ident,$version:literal,$ty:literal,$names:ident) => {
        pub(in crate::misc) static $id: DerivedTables = DerivedTables::new(
            &raw const $id,
            stringbuf::size($version),
            [
                concat!(
                    ".?AV?$basic_istringstream@",
                    $ty,
                    "U?$char_traits@",
                    $ty,
                    "@std@@V?$allocator@",
                    $ty,
                    "@2@@std@@"
                )
                .as_bytes(),
                concat!(
                    ".?AV?$basic_ostringstream@",
                    $ty,
                    "U?$char_traits@",
                    $ty,
                    "@std@@V?$allocator@",
                    $ty,
                    "@2@@std@@"
                )
                .as_bytes(),
                concat!(
                    ".?AV?$basic_stringstream@",
                    $ty,
                    "U?$char_traits@",
                    $ty,
                    "@std@@V?$allocator@",
                    $ty,
                    "@2@@std@@"
                )
                .as_bytes(),
            ],
            istream::$names,
            [
                Ptr(delete::<$version, INPUT, { object_size($version, INPUT) }> as *const ()),
                Ptr(delete::<$version, OUTPUT, { object_size($version, OUTPUT) }> as *const ()),
                Ptr(delete::<$version, DUPLEX, { object_size($version, DUPLEX) }> as *const ()),
            ],
        );
    };
}
tables!(D60, 60, "D", CHAR_NAMES);
tables!(G60, 60, "G", SHORT_NAMES);
tables!(D80, 80, "D", CHAR_NAMES);
tables!(G80, 80, "G", SHORT_NAMES);
tables!(W80, 80, "_W", WIDE_NAMES);
tables!(D90, 90, "D", CHAR_NAMES);
tables!(G90, 90, "G", SHORT_NAMES);
tables!(W90, 90, "_W", WIDE_NAMES);

pub(super) fn register_static_vtables() {
    for tables in [&D60, &G60, &D80, &G80, &W80, &D90, &G90, &W90] {
        tables.register();
    }
}

fn tables(version: u32, kind: Kind) -> &'static DerivedTables {
    match (version, kind) {
        (60, Kind::Char) => &D60,
        (60, _) => &G60,
        (80, Kind::Char) => &D80,
        (80, Kind::Wide) => &W80,
        (80, Kind::Short) => &G80,
        (90, Kind::Char) => &D90,
        (90, Kind::Wide) => &W90,
        (90, Kind::Short) => &G90,
        _ => unreachable!("unexpected stringstream ABI"),
    }
}

pub(in crate::misc) unsafe extern "win64" fn rdbuf<const CLASS: u8>(this: *const u8) -> *mut u8 {
    if this.is_null() {
        ptr::null_mut()
    } else {
        this.cast_mut().add(derived_offset(CLASS))
    }
}

unsafe fn construct<const V: u32, const CLASS: u8>(
    this: *mut u8,
    kind: Kind,
    src: *const u8,
    mode: i32,
    most: i32,
) -> *mut u8 {
    let tables = tables(V, kind);
    let (vb1, vb2) = tables.vbptrs(CLASS);
    let base = initialize_derived(V, this, kind, CLASS, most, vb1, vb2);
    if base.is_null() {
        return ptr::null_mut();
    }
    let flags = match CLASS {
        INPUT => mode | 1,
        OUTPUT => mode | 2,
        _ => mode,
    };
    let buf = stringbuf::construct::<V>(rdbuf::<CLASS>(this), kind, src, flags);
    if buf.is_null() {
        return ptr::null_mut();
    }
    finish_derived(V, this, base, kind, CLASS, buf.cast(), tables.vtable(CLASS));
    this
}

macro_rules! constructors {
    ($kind:ident,$mode:ident,$string:ident,$default:ident) => {
        pub(in crate::misc) unsafe extern "win64" fn $mode<const V: u32, const CLASS: u8>(
            this: *mut u8,
            mode: i32,
            most: i32,
        ) -> *mut u8 {
            construct::<V, CLASS>(this, Kind::$kind, ptr::null(), mode, most)
        }
        pub(in crate::misc) unsafe extern "win64" fn $string<const V: u32, const CLASS: u8>(
            this: *mut u8,
            src: *const u8,
            mode: i32,
            most: i32,
        ) -> *mut u8 {
            construct::<V, CLASS>(this, Kind::$kind, src, mode, most)
        }
        pub(in crate::misc) unsafe extern "win64" fn $default<const V: u32, const CLASS: u8>(
            this: *mut u8,
        ) -> *mut u8 {
            $mode::<V, CLASS>(this, if CLASS == DUPLEX { 3 } else { 0 }, 1)
        }
    };
}
constructors!(Char, char_ctor, char_ctor_str, char_default);
constructors!(Wide, wide_ctor, wide_ctor_str, wide_default);
constructors!(Short, short_ctor, short_ctor_str, short_default);

// VC6 basic_{i,o,}stringstream implicitly exports a copy constructor (taking
// the MSVC virtual-base hidden `most` parameter) and copy assignment operator.
// Both deep-copy the embedded basic_stringbuf and keep this's basic_ios
// bound to this's own embedded buffer when rhs pointed to its own buffer.
pub(in crate::misc) unsafe extern "win64" fn copy60<const CLASS: u8, const SHORT: bool>(
    this: *mut u8,
    rhs: *const u8,
    most: i32,
) -> *mut u8 {
    if this.is_null() || rhs.is_null() {
        return ptr::null_mut();
    }
    if ptr::eq(this, rhs) {
        return this;
    }
    ensure_vtables_registered();
    let kind = if SHORT { Kind::Short } else { Kind::Char };
    let tables = tables(60, kind);
    let src_ios = stream_ios(rhs.cast_mut());
    if most != 0 {
        if src_ios.is_null() {
            return ptr::null_mut();
        }
        let (vb1, vb2) = tables.vbptrs(CLASS);
        write_field(this, 0, vb1);
        if CLASS == DUPLEX {
            write_field(this, 16, vb2);
        }
        let dst_ios = stream_ios(this);
        if dst_ios.is_null() || ios_legacy::basic_copy60(dst_ios, src_ios, SHORT).is_null() {
            return ptr::null_mut();
        }
    }
    let dst_ios = stream_ios(this);
    if dst_ios.is_null() {
        return ptr::null_mut();
    }
    write_field(dst_ios, 0, tables.vtable(CLASS));
    if CLASS != OUTPUT {
        copy_gcount(this, rhs);
    }
    let dst_buf = rdbuf::<CLASS>(this);
    let src_buf = rdbuf::<CLASS>(rhs);
    if !stringbuf::copy60_inner::<SHORT>(dst_buf, src_buf) {
        if most != 0 {
            ios_legacy::base_dtor(60, dst_ios);
        }
        throw_bad_alloc(60);
    }
    if ios_rdbuf_get(dst_ios).cast::<u8>() == src_buf {
        base_ios::replace_buffer(dst_ios, dst_buf.cast());
    }
    this
}

pub(in crate::misc) unsafe extern "win64" fn assign60<const CLASS: u8, const SHORT: bool>(
    this: *mut u8,
    rhs: *const u8,
) -> *mut u8 {
    if this.is_null() {
        return ptr::null_mut();
    }
    if rhs.is_null() || ptr::eq(this, rhs) {
        return this;
    }
    let dst_ios = stream_ios(this);
    let src_ios = stream_ios(rhs.cast_mut());
    let dst_buf = rdbuf::<CLASS>(this);
    let src_buf = rdbuf::<CLASS>(rhs);
    if !dst_ios.is_null() && !src_ios.is_null() {
        let src_owned_buf = ios_rdbuf_get(src_ios).cast::<u8>() == src_buf;
        if ios_legacy::basic_assign_inner60(dst_ios, src_ios, SHORT).is_null() {
            return ptr::null_mut();
        }
        if src_owned_buf {
            base_ios::replace_buffer(dst_ios, dst_buf.cast());
        }
    }
    if CLASS != OUTPUT {
        copy_gcount(this, rhs);
    }
    stringbuf::assign60::<SHORT>(dst_buf, src_buf);
    this
}

pub(in crate::misc) unsafe extern "win64" fn str_set<
    const V: u32,
    const CLASS: u8,
    const WIDE: bool,
>(
    this: *mut u8,
    src: *const u8,
) {
    stringbuf::str_set::<V, WIDE>(rdbuf::<CLASS>(this), src);
}

pub(in crate::misc) unsafe extern "win64" fn str_get<
    const V: u32,
    const CLASS: u8,
    const WIDE: bool,
>(
    this: *const u8,
    out: *mut u8,
) -> *mut u8 {
    let buf = rdbuf::<CLASS>(this);
    if WIDE {
        stringbuf::wide_str_get::<V>(buf, out)
    } else {
        stringbuf::char_str_get::<V>(buf, out)
    }
}

unsafe fn destroy<const V: u32, const CLASS: u8>(this: *mut u8, owns_virtual_base: bool) {
    if this.is_null() {
        return;
    }
    let base = this.add(ios_offset(V, CLASS)).cast::<BasicIos>();
    stringbuf::char_dtor::<V>(rdbuf::<CLASS>(this));
    destroy_derived(V, base, CLASS, owns_virtual_base);
}

// The ordinary destructor receives the adjusted this pointer at basic_ios.
// The complete-object destructor receives the start of the stream.
pub(in crate::misc) unsafe extern "win64" fn dtor<const V: u32, const CLASS: u8>(base: *mut u8) {
    if !base.is_null() {
        destroy::<V, CLASS>(base.wrapping_sub(ios_offset(V, CLASS)), false);
    }
}
pub(in crate::misc) unsafe extern "win64" fn vbase_dtor<const V: u32, const CLASS: u8>(
    this: *mut u8,
) {
    destroy::<V, CLASS>(this, true);
}

unsafe extern "win64" fn delete<const V: u32, const CLASS: u8, const SIZE: usize>(
    base: *mut u8,
    flags: u32,
) -> *mut u8 {
    if base.is_null() {
        return base;
    }
    let this = base.wrapping_sub(ios_offset(V, CLASS)).cast::<[u8; SIZE]>();
    rtti::deleting_dtor(this, flags, |object| {
        destroy::<V, CLASS>(object.cast(), true)
    })
    .cast()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::{
        msvcp140::{self as mp, ios::legacy as ios, streambuf::legacy as sb},
        vcruntime140::{__RTDynamicCast, __RTtypeid},
    };
    use std::mem::transmute;

    #[derive(Clone, Copy)]
    struct Class(u32, &'static str, u8);
    impl Class {
        fn suffix(self, kind: &str) -> String {
            let ty = self.1;
            format!("?$basic_{kind}@{ty}U?$char_traits@{ty}@std@@V?$allocator@{ty}@2@@")
        }
        fn resolve(self, method: &str, tail: &str) -> *const () {
            let kind = match self.2 {
                INPUT => "istringstream",
                OUTPUT => "ostringstream",
                _ => "stringstream",
            };
            let dll = format!("msvcp{}.dll", self.0);
            let symbol = format!("{method}{}std@@{tail}", self.suffix(kind));
            crate::lookup(&dll, &symbol).unwrap_or_else(|| panic!("missing {dll}!{symbol}"))
        }
    }

    fn classes() -> impl Iterator<Item = Class> {
        [60, 80, 90].into_iter().flat_map(|v| {
            ["D", "G", "_W"]
                .into_iter()
                .filter(move |ty| v != 60 || *ty != "_W")
                .flat_map(move |ty| {
                    [INPUT, OUTPUT, DUPLEX]
                        .into_iter()
                        .map(move |class| Class(v, ty, class))
                })
        })
    }

    #[test]
    fn all_stream_kinds_own_their_buffers_and_share_one_virtual_ios() {
        unsafe {
            for spec @ Class(v, ty, class) in classes() {
                let default: unsafe extern "win64" fn(*mut u8) -> *mut u8 =
                    transmute(spec.resolve("??_F", "QEAAXXZ"));
                let buffer: unsafe extern "win64" fn(*const u8) -> *mut u8 =
                    transmute(spec.resolve(
                        "?rdbuf@",
                        &format!("QEBAPEAV{}2@XZ", spec.suffix("stringbuf")),
                    ));
                let set: unsafe extern "win64" fn(*mut u8, *const u8) = transmute(
                    spec.resolve("?str@", &format!("QEAAXAEBV{}2@@Z", spec.suffix("string"))),
                );
                let get: unsafe extern "win64" fn(*const u8, *mut u8) -> *mut u8 = transmute(
                    spec.resolve("?str@", &format!("QEBA?AV{}2@XZ", spec.suffix("string"))),
                );
                let mut memory = [0xcdu8; 258];
                let this = memory.as_mut_ptr().add(1);
                assert_eq!(default(this), this);
                let base = mp::stream_ios(this);
                let expected = match class {
                    INPUT => 16,
                    OUTPUT => 8,
                    _ => 24,
                };
                let size = if v == 60 { 136 } else { 128 };
                assert_eq!(base.cast::<u8>(), this.add(expected + size));
                let table: *const Ptr = mp::read_field(base, 0);
                assert_eq!(table.cast::<()>(), spec.resolve("??_7", "6B@"));
                if class == DUPLEX {
                    assert_eq!(base, mp::stream_ios(this.add(16)));
                    for (offset, parent) in [(0, "istream"), (16, "ostream")] {
                        let tail = format!("7B?$basic_{parent}@{ty}U?$char_traits@{ty}@std@@@1@@");
                        assert_eq!(
                            mp::read_field::<_, *const ()>(this, offset),
                            spec.resolve("??_8", &tail)
                        );
                    }
                } else {
                    assert_eq!(
                        mp::read_field::<_, *const ()>(this, 0),
                        spec.resolve("??_8", "7B@")
                    );
                }
                let buf = buffer(this);
                assert_eq!(buf, this.add(expected));
                assert_eq!(mp::ios_rdbuf_get(base), buf.cast());
                assert_eq!(ios::rdstate(v, base), 0);
                let wide = ty != "D";
                let width = if wide { 2 } else { 1 };
                let old = sb::old(v).unwrap();
                let mut storage = [0xa5u8; 42];
                let s = storage.as_mut_ptr().add(1);
                if wide {
                    old.write_units(s, [65u16, 0, 66].as_ptr(), 3);
                } else {
                    old.string_write(s, b"A\0B".as_ptr(), 3);
                }
                set(this, s);
                old.destroy_units(s, width);
                let can_write = class != INPUT;
                assert_eq!(sb::write_unit(v, buf.cast(), wide, b'!' as u16), can_write);
                let first = if can_write { b'!' } else { b'A' };
                assert_eq!(
                    sb::input(v, buf.cast(), wide, true),
                    if class == OUTPUT { -1 } else { first as i32 }
                );
                assert_eq!(get(this, s), s);
                assert_eq!(old.string_len(s), 3);
                let data = old.unit_ptr(s, width);
                assert_eq!(data.read_unaligned(), first);
                assert_eq!(data.add(2 * width).read_unaligned(), b'B');
                old.destroy_units(s, width);
                let delete: unsafe extern "win64" fn(*mut u8, u32) -> *mut u8 =
                    transmute(table.read_unaligned().0);
                assert_eq!(delete(base.cast(), 0), this);
                assert_eq!(memory[expected + size + 97], 0xcd);
            }
        }
    }

    #[test]
    fn duplex_rtti_includes_iostream_and_both_nonvirtual_branches() {
        unsafe {
            let spec = Class(90, "D", DUPLEX);
            let ctor: unsafe extern "win64" fn(*mut u8, i32, i32) -> *mut u8 =
                transmute(spec.resolve("??0", "QEAA@H@Z"));
            let dtor: unsafe extern "win64" fn(*mut u8) =
                transmute(spec.resolve("??_D", "QEAAXXZ"));
            let mut memory = [0u64; 32];
            let this = memory.as_mut_ptr().cast::<u8>().add(3);
            assert_eq!(ctor(this, 3, 1), this);
            let ios = mp::stream_ios(this).cast::<u8>();
            let td = __RTtypeid(ios);
            assert_eq!(td, D90.duplex.descriptor(0));
            let vfdelta = (ios as usize - this as usize) as i32;
            let source = D90.duplex.descriptor(4); // basic_ios at the vfptr
            assert_eq!(__RTDynamicCast(ios, 0, source, td, 0), this);
            for (index, expected) in [
                (0, this),
                (1, this),
                (2, this),
                (3, this.add(16)),
                (4, ios),
                (5, ios),
                (6, ios),
            ] {
                assert_eq!(
                    __RTDynamicCast(ios, vfdelta, td, D90.duplex.descriptor(index), 0),
                    expected
                );
            }
            assert!(__RTDynamicCast(ios, 0, source, D90.output.descriptor(0), 0).is_null());
            dtor(this);
        }
    }

    #[test]
    fn inherited_ctor_and_adjusted_dtor_leave_the_shared_ios_to_the_owner() {
        unsafe {
            let spec = Class(60, "D", INPUT);
            let ctor: unsafe extern "win64" fn(*mut u8, *const u8, i32, i32) -> *mut u8 =
                transmute(spec.resolve("??0", &format!("QEAA@AEBV{}1@H@Z", spec.suffix("string"))));
            let dtor: unsafe extern "win64" fn(*mut u8) = transmute(spec.resolve("??1", "UEAA@XZ"));
            let mut memory = [0xa5u8; 300];
            let this = memory.as_mut_ptr().add(1);
            let vb = [0i32, 192];
            mp::write_field(this, 0, vb.as_ptr());
            let base = this.add(192).cast::<BasicIos>();
            ios::basic_ctor(60, base, Kind::Char);
            let mut storage = [0u8; 32];
            let old = sb::old(60).unwrap();
            old.string_write(storage.as_mut_ptr(), b"abc".as_ptr(), 3);
            assert_eq!(ctor(this, storage.as_ptr(), 0, 0), this);
            old.string_dtor(storage.as_mut_ptr());
            assert_eq!(mp::stream_ios(this), base);
            let buf = mp::ios_rdbuf_get(base);
            assert_eq!(sb::input(60, buf, false, true), b'a' as i32);
            let loc = ios::raw_locale(60, base);
            let imp = loc.read_unaligned();
            assert_ne!(imp, 0);
            // The base destructor receives the fixed adjustment for its
            // declared class even when the final vbtable places ios later.
            dtor(this.add(152));
            assert_eq!(loc.read_unaligned(), imp);
            ios::base_dtor(60, base);
            assert_eq!(memory[153..193], [0xa5; 40]);
        }
    }

    #[test]
    fn vc6_stringstreams_copy_and_assign_rebind_own_buffer_without_aliasing() {
        unsafe {
            type DefaultCtor = unsafe extern "win64" fn(*mut u8) -> *mut u8;
            type CopyCtor = unsafe extern "win64" fn(*mut u8, *const u8, i32) -> *mut u8;
            type Assign = unsafe extern "win64" fn(*mut u8, *const u8) -> *mut u8;
            type Dtor = unsafe extern "win64" fn(*mut u8);
            for (ty, wide) in [("D", false), ("G", true)] {
                let width = if wide { 2 } else { 1 };
                let old = sb::old(60).unwrap();
                for class in [INPUT, OUTPUT, DUPLEX] {
                    let spec = Class(60, ty, class);
                    let default: DefaultCtor = transmute(spec.resolve("??_F", "QEAAXXZ"));
                    let copy_ctor: CopyCtor = transmute(spec.resolve("??0", "QEAA@AEBV01@@Z"));
                    let copy_assign: Assign =
                        transmute(spec.resolve("??4", "QEAAAEAV01@AEBV01@@Z"));
                    let set: unsafe extern "win64" fn(*mut u8, *const u8) = transmute(
                        spec.resolve("?str@", &format!("QEAAXAEBV{}2@@Z", spec.suffix("string"))),
                    );
                    let get: unsafe extern "win64" fn(*const u8, *mut u8) -> *mut u8 = transmute(
                        spec.resolve("?str@", &format!("QEBA?AV{}2@XZ", spec.suffix("string"))),
                    );
                    let vbase_dtor: Dtor = transmute(spec.resolve("??_D", "QEAAXXZ"));
                    assert!(copy_ctor(ptr::null_mut(), ptr::null(), 1).is_null());
                    assert!(copy_assign(ptr::null_mut(), ptr::null()).is_null());

                    let mut raw_a = [0xa1u8; 260];
                    let mut raw_b = [0xb2u8; 260];
                    let mut raw_c = [0xc3u8; 260];
                    let a = raw_a.as_mut_ptr().add(1);
                    let b = raw_b.as_mut_ptr().add(1);
                    let c = raw_c.as_mut_ptr().add(1);
                    assert_eq!(default(a), a);

                    let mut s_mem = [0u8; 42];
                    let s = s_mem.as_mut_ptr().add(1);
                    if wide {
                        old.write_units(s, [b'A' as u16, b'B' as u16, b'C' as u16].as_ptr(), 3);
                    } else {
                        old.string_write(s, b"ABC".as_ptr(), 3);
                    }
                    set(a, s);
                    old.destroy_units(s, width);
                    ios::set_width(60, mp::stream_ios(a), 12);
                    ios::basic_setstate_reraise(60, mp::stream_ios(a), 1, 0);

                    assert_eq!(copy_ctor(b, a, 1), b);
                    assert_eq!(
                        mp::ios_rdbuf_get(mp::stream_ios(b)).cast::<u8>(),
                        b.add(derived_offset(class))
                    );
                    assert_eq!(ios::width(60, mp::stream_ios(b)), 12);
                    assert_eq!(ios::rdstate(60, mp::stream_ios(b)), 1);

                    assert_eq!(default(c), c);
                    assert_eq!(copy_assign(c, ptr::null()), c);
                    assert_eq!(copy_assign(c, c), c);
                    assert_eq!(copy_assign(c, b), c);
                    assert_eq!(
                        mp::ios_rdbuf_get(mp::stream_ios(c)).cast::<u8>(),
                        c.add(derived_offset(class))
                    );
                    assert_eq!(ios::width(60, mp::stream_ios(c)), 12);
                    assert_eq!(ios::rdstate(60, mp::stream_ios(c)), 1);

                    // Destroy a and b before inspecting c to ensure independent buffers.
                    vbase_dtor(a);
                    vbase_dtor(b);
                    assert_eq!(get(c, s), s);
                    assert_eq!(old.string_len(s), 3);
                    assert_eq!(old.unit_ptr(s, width).read_unaligned(), b'A');
                    old.destroy_units(s, width);
                    vbase_dtor(c);
                    let end = 1 + object_size(60, class);
                    assert_eq!((raw_a[0], raw_a[end]), (0xa1, 0xa1));
                    assert_eq!((raw_b[0], raw_b[end]), (0xb2, 0xb2));
                    assert_eq!((raw_c[0], raw_c[end]), (0xc3, 0xc3));
                }
            }
        }
    }
}
