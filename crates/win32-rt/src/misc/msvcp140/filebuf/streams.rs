// Adapted from Wine 12.0-rc2 dlls/msvcp60/ios.c, dlls/msvcp90/ios.c
// and dlls/msvcp{60,80,90}/*.spec.
// Copyright 2010-2011 Piotr Caban for CodeWeavers.
// SPDX-License-Identifier: LGPL-2.1-or-later

//! Legacy basic_ifstream, basic_ofstream and basic_fstream have an
//! embedded filebuf and a shared virtual basic_ios base. The constructor's
//! trailing flag distinguishes complete objects from embedded base classes.

use super::{kind, rtti, size, Buf, Kind, View, FILE};
use crate::misc::msvcp140::{
    ios::{self as base_ios, legacy as ios},
    ios_rdbuf_get,
    istream::{
        self,
        legacy::{
            copy_gcount, derived_offset, destroy_derived, finish_derived, initialize_derived,
            DerivedTables,
        },
    },
    stream_ios, BasicIos,
};
use crate::Ptr;
use std::ffi::c_char;
use std::ptr::null_mut;

const INPUT: u8 = 1;
const OUTPUT: u8 = 2;
const DUPLEX: u8 = 3;
const FAIL: i32 = 2;
const DENY_NONE: i32 = 0x40;

const fn ios_offset(v: u32, class: u8) -> usize {
    derived_offset(class) + size(v)
}

const fn object_size(v: u32, class: u8) -> usize {
    ios_offset(v, class) + std::mem::size_of::<BasicIos>()
}

macro_rules! tables {
    ($(($id:ident, $v:literal, $k:literal, $ty:literal, $kind:ident, $names:ident)),+ $(,)?) => {
        $(
            pub(in crate::misc) static $id: DerivedTables = DerivedTables::new(
                &raw const $id,
                size($v),
                [
                    concat!(".?AV?$basic_ifstream@", $ty, "U?$char_traits@", $ty, "@std@@@std@@").as_bytes(),
                    concat!(".?AV?$basic_ofstream@", $ty, "U?$char_traits@", $ty, "@std@@@std@@").as_bytes(),
                    concat!(".?AV?$basic_fstream@", $ty, "U?$char_traits@", $ty, "@std@@@std@@").as_bytes(),
                ],
                istream::$names,
                [
                    Ptr(delete::<$v,$k,INPUT,{object_size($v,INPUT)}> as *const ()),
                    Ptr(delete::<$v,$k,OUTPUT,{object_size($v,OUTPUT)}> as *const ()),
                    Ptr(delete::<$v,$k,DUPLEX,{object_size($v,DUPLEX)}> as *const ()),
                ],
            );
        )+

        pub(super) fn register() {
            $($id.register();)+
        }

        fn tables(version: u32, kind: Kind) -> &'static DerivedTables {
            match (version, kind) {
                $(($v, Kind::$kind) => &$id,)+
                _ => unreachable!("unsupported file stream specialization"),
            }
        }
    }
}

tables!(
    (D60, 60, b'D', "D", Char, CHAR_NAMES),
    (G60, 60, b'G', "G", Short, SHORT_NAMES),
    (D80, 80, b'D', "D", Char, CHAR_NAMES),
    (G80, 80, b'G', "G", Short, SHORT_NAMES),
    (W80, 80, b'W', "_W", Wide, WIDE_NAMES),
    (D90, 90, b'D', "D", Char, CHAR_NAMES),
    (G90, 90, b'G', "G", Short, SHORT_NAMES),
    (W90, 90, b'W', "_W", Wide, WIDE_NAMES),
);

pub(in crate::misc) unsafe extern "win64" fn rdbuf<const CLASS: u8>(this: *const u8) -> *mut Buf {
    if this.is_null() {
        null_mut()
    } else {
        this.cast_mut().add(derived_offset(CLASS)).cast()
    }
}

pub(in crate::misc) unsafe extern "win64" fn ctor_file<
    const V: u32,
    const K: u8,
    const CLASS: u8,
>(
    this: *mut u8,
    fp: *mut FILE,
    most: i32,
) -> *mut u8 {
    let ty = kind::<K>();
    let tables = tables(V, ty);
    let (first, second) = tables.vbptrs(CLASS);
    let base = initialize_derived(V, this, ty, CLASS, most, first, second);
    if base.is_null() {
        return null_mut();
    }
    let buf = super::ctor_file::<V, K>(rdbuf::<CLASS>(this), fp);
    if buf.is_null() {
        if most != 0 {
            ios::base_dtor(V, base);
        }
        return null_mut();
    }
    finish_derived(V, this, base, ty, CLASS, buf, tables.vtable(CLASS));
    this
}

pub(in crate::misc) unsafe extern "win64" fn ctor<const V: u32, const K: u8, const CLASS: u8>(
    this: *mut u8,
    most: i32,
) -> *mut u8 {
    ctor_file::<V, K, CLASS>(this, null_mut(), most)
}

// VC6's stream copy constructor creates another non-owning filebuf for
// the same FILE. Locale, formatting state and the owning bit are fresh.
pub(in crate::misc) unsafe extern "win64" fn copy60<const K: u8, const CLASS: u8>(
    this: *mut u8,
    source: *const u8,
    most: i32,
) -> *mut u8 {
    if source.is_null() {
        return null_mut();
    }
    let fp = View::new::<60, K>(rdbuf::<CLASS>(source)).file();
    ctor_file::<60, K, CLASS>(this, fp, most)
}

// VC6 basic_{i,o,}fstream implicitly exports copy assignment. It assigns
// the shared virtual basic_ios base once (keeping rdbuf bound to this's own
// embedded filebuf when source pointed to its own), copies gcount for input
// and duplex streams, and assigns the embedded filebuf (closing any prior
// owned FILE* if different and borrowing source's FILE* with close = 0).
pub(in crate::misc) unsafe extern "win64" fn assign60<const K: u8, const CLASS: u8>(
    this: *mut u8,
    source: *const u8,
) -> *mut u8 {
    if this.is_null() {
        return null_mut();
    }
    if source.is_null() || std::ptr::eq(this, source) {
        return this;
    }
    let dst_ios = stream_ios(this);
    let src_ios = stream_ios(source.cast_mut());
    let dst_buf = rdbuf::<CLASS>(this);
    let src_buf = rdbuf::<CLASS>(source);
    if !dst_ios.is_null() && !src_ios.is_null() {
        let src_owned_buf = ios_rdbuf_get(src_ios) == src_buf;
        if ios::basic_assign_inner60(dst_ios, src_ios, K != b'D').is_null() {
            return null_mut();
        }
        if src_owned_buf {
            base_ios::replace_buffer(dst_ios, dst_buf.cast());
        }
    }
    if CLASS != OUTPUT {
        copy_gcount(this, source);
    }
    super::assign60::<K>(dst_buf, src_buf);
    this
}

const fn mode(class: u8, value: i32) -> i32 {
    match class {
        INPUT => value | 1,
        OUTPUT => value | 2,
        DUPLEX => value,
        _ => unreachable!(),
    }
}

unsafe fn check(version: u32, this: *mut u8, result: *mut Buf) {
    if !this.is_null() && result.is_null() {
        let base = stream_ios(this);
        if !base.is_null() {
            ios::basic_setstate_reraise(version, base, FAIL, 0);
        }
    }
}

pub(in crate::misc) unsafe extern "win64" fn is_open<const V: u32, const CLASS: u8>(
    this: *const u8,
) -> u8 {
    super::is_open::<V>(rdbuf::<CLASS>(this))
}

pub(in crate::misc) unsafe extern "win64" fn close<const V: u32, const K: u8, const CLASS: u8>(
    this: *mut u8,
) {
    check(V, this, super::close::<V, K>(rdbuf::<CLASS>(this)));
}

macro_rules! path_methods {
    ($ty:ty, $new:ident, $open:ident, $default:ident) => {
        pub(in crate::misc) unsafe extern "win64" fn $open<
            const V: u32,
            const K: u8,
            const CLASS: u8,
        >(
            this: *mut u8,
            name: *const $ty,
            flags: i32,
            share: i32,
        ) {
            let buf = super::$open::<V, K>(rdbuf::<CLASS>(this), name, mode(CLASS, flags), share);
            check(V, this, buf);
        }

        pub(in crate::misc) unsafe extern "win64" fn $default<
            const V: u32,
            const K: u8,
            const CLASS: u8,
        >(
            this: *mut u8,
            name: *const $ty,
            flags: u32,
        ) {
            $open::<V, K, CLASS>(this, name, flags as i32, DENY_NONE);
        }

        pub(in crate::misc) unsafe extern "win64" fn $new<
            const V: u32,
            const K: u8,
            const CLASS: u8,
        >(
            this: *mut u8,
            name: *const $ty,
            flags: i32,
            share: i32,
            most: i32,
        ) -> *mut u8 {
            let object = ctor::<V, K, CLASS>(this, most);
            if !object.is_null() {
                $open::<V, K, CLASS>(object, name, flags, share);
            }
            object
        }
    };
}

path_methods!(c_char, ctor_name, open, open_mode);
path_methods!(u16, ctor_wide, open_wide, open_wide_mode);

pub(in crate::misc) unsafe extern "win64" fn ctor_name60<const K: u8, const CLASS: u8>(
    this: *mut u8,
    name: *const c_char,
    flags: i32,
    most: i32,
) -> *mut u8 {
    ctor_name::<60, K, CLASS>(this, name, flags, DENY_NONE, most)
}

pub(in crate::misc) unsafe extern "win64" fn open60<const K: u8, const CLASS: u8>(
    this: *mut u8,
    name: *const c_char,
    flags: i32,
) {
    open::<60, K, CLASS>(this, name, flags, DENY_NONE);
}

pub(in crate::misc) unsafe extern "win64" fn open_short60<const K: u8, const CLASS: u8>(
    this: *mut u8,
    name: *const c_char,
    flags: i16,
) {
    open60::<K, CLASS>(this, name, flags as i32);
}

unsafe fn destroy<const V: u32, const K: u8, const CLASS: u8>(
    this: *mut u8,
    owns_virtual_base: bool,
) {
    if !this.is_null() {
        let base = this.add(ios_offset(V, CLASS)).cast::<BasicIos>();
        super::dtor::<V, K>(rdbuf::<CLASS>(this));
        destroy_derived(V, base, CLASS, owns_virtual_base);
    }
}

// The ordinary destructor takes the adjusted basic_ios pointer. The
// virtual-base destructor takes the complete object's starting address.
pub(in crate::misc) unsafe extern "win64" fn dtor<const V: u32, const K: u8, const CLASS: u8>(
    base: *mut u8,
) {
    if !base.is_null() {
        destroy::<V, K, CLASS>(base.wrapping_sub(ios_offset(V, CLASS)), false);
    }
}

pub(in crate::misc) unsafe extern "win64" fn vbase_dtor<
    const V: u32,
    const K: u8,
    const CLASS: u8,
>(
    this: *mut u8,
) {
    destroy::<V, K, CLASS>(this, true);
}

unsafe extern "win64" fn delete<const V: u32, const K: u8, const CLASS: u8, const SIZE: usize>(
    base: *mut u8,
    flags: u32,
) -> *mut u8 {
    if base.is_null() {
        return base;
    }
    let this = base.wrapping_sub(ios_offset(V, CLASS)).cast::<[u8; SIZE]>();
    rtti::deleting_dtor(this, flags, |object| {
        destroy::<V, K, CLASS>(object.cast(), true)
    })
    .cast()
}
