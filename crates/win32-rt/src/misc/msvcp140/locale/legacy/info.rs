// SPDX-License-Identifier: LGPL-2.1-or-later
// Adapted from Wine 12.0-rc2 dlls/msvcp90/locale.c, copyright 2010
// Piotr Caban for CodeWeavers.

//! VC6, VC8 and VC9 use four basic_string<char> members in _Locinfo.
//! VC8 and VC9 keep the LC_ALL lock in the object. VC6 takes a local
//! lock and its first string starts at the beginning of the object.

use super::super::super::{lockit_ctor, lockit_dtor};
use super::super::{cached_text, DEFAULT_DAYS, DEFAULT_MONTHS, LC_ALL, LOCK_LOCALE};
use super::{old::abi, Old};
use crate::ucrt::{heap, locale::setlocale, time};
use std::ffi::{c_char, CStr};
use std::ptr::{self, null, null_mut};

const DAYS: usize = 0;
const MONTHS: usize = 1;
const OLD: usize = 2;
const NEW: usize = 3;

impl Old {
    const fn info_member(self, index: usize) -> usize {
        (if matches!(self, Self::V60) { 0 } else { 8 }) + index * self.string_size()
    }

    unsafe fn string_from_cstr(self, dst: *mut u8, src: *const u8) -> *mut u8 {
        if src.is_null() {
            return null_mut();
        }
        self.string_write(dst, src, CStr::from_ptr(src.cast()).to_bytes().len())
    }

    unsafe fn string_reset(self, dst: *mut u8, src: *const u8) -> bool {
        let mut next = [0u8; 40];
        if self.string_from_cstr(next.as_mut_ptr(), src).is_null() {
            return false;
        }
        self.string_dtor(dst);
        ptr::copy_nonoverlapping(next.as_ptr(), dst, self.string_size());
        true
    }

    pub(in crate::misc::msvcp140::locale) unsafe fn active_name(
        self,
        src: *const u8,
    ) -> *const c_char {
        if src.is_null() {
            return null();
        }
        if self == Self::V100 {
            return super::info100_getname(src);
        }
        self.string_cstr(src.add(self.info_member(NEW))).cast()
    }
}

pub(in crate::misc) unsafe extern "win64" fn addcats<const V: u32>(
    dst: *mut u8,
    cat: i32,
    name: *const c_char,
) -> *mut u8 {
    if dst.is_null() {
        return null_mut();
    }
    if name.is_null() {
        super::bad_name(V);
    }
    let old = abi::<V>();
    let result = setlocale(LC_ALL, if cat != 0 { name.cast() } else { null() });
    let result = if result.is_null() {
        c"*".as_ptr().cast()
    } else {
        result.cast_const()
    };
    if !old.string_reset(dst.add(old.info_member(NEW)), result) {
        return null_mut();
    }
    dst
}

pub(in crate::misc) unsafe extern "win64" fn from_category<const V: u32>(
    dst: *mut u8,
    cat: i32,
    name: *const c_char,
) -> *mut u8 {
    if dst.is_null() {
        return null_mut();
    }
    if name.is_null() {
        super::bad_name(V);
    }
    let old = abi::<V>();
    ptr::write_bytes(dst, 0, old.info_member(4));
    let _guard = if V == 60 {
        Some(super::super::LocaleLock::enter())
    } else {
        lockit_ctor(dst.cast(), LOCK_LOCALE);
        None
    };
    for index in [DAYS, MONTHS, NEW] {
        old.string_write(dst.add(old.info_member(index)), null(), 0);
    }
    let previous = setlocale(LC_ALL, null());
    if old
        .string_from_cstr(dst.add(old.info_member(OLD)), previous)
        .is_null()
    {
        if V != 60 {
            lockit_dtor(dst.cast());
        }
        return null_mut();
    }
    if addcats::<V>(dst, cat, name).is_null() {
        destroy::<V>(dst);
        return null_mut();
    }
    dst
}

pub(in crate::misc) unsafe extern "win64" fn from_name<const V: u32>(
    dst: *mut u8,
    name: *const c_char,
) -> *mut u8 {
    from_category::<V>(dst, 1, name)
}

pub(in crate::misc) unsafe extern "win64" fn from_string90(
    dst: *mut u8,
    string: *const u8,
) -> *mut u8 {
    from_name::<90>(dst, Old::V90.string_cstr(string).cast())
}

pub(in crate::misc) unsafe extern "win64" fn default_ctor<const V: u32>(dst: *mut u8) -> *mut u8 {
    from_name::<V>(dst, c"C".as_ptr())
}

pub(in crate::misc) unsafe extern "win64" fn destroy<const V: u32>(dst: *mut u8) {
    if dst.is_null() {
        return;
    }
    let old = abi::<V>();
    let previous = dst.add(old.info_member(OLD));
    let _guard = (V == 60).then(|| super::super::LocaleLock::enter());
    if old.string_len(previous) != 0 {
        setlocale(LC_ALL, old.string_cstr(previous));
    } else if V != 60 {
        return;
    }
    for i in 0..4 {
        old.string_dtor(dst.add(old.info_member(i)));
    }
    if V != 60 {
        lockit_dtor(dst.cast());
    }
}

// VC6 exports compiler-generated copy operations on the four strings.
// Assignment releases the displaced strings without resetting LC_ALL.
pub(in crate::misc) unsafe extern "win64" fn copy60<const ASSIGN: bool>(
    dst: *mut u8,
    src: *const u8,
) -> *mut u8 {
    if dst.is_null() || src.is_null() {
        return null_mut();
    }
    if ptr::eq(dst, src) {
        return dst;
    }
    const ABI: Old = Old::V60;
    let mut next = [0u8; ABI.info_member(4)];
    for i in 0..4 {
        let offset = ABI.info_member(i);
        if ABI
            .string_copy(next.as_mut_ptr().add(offset), src.add(offset))
            .is_null()
        {
            for j in 0..i {
                ABI.string_dtor(next.as_mut_ptr().add(ABI.info_member(j)));
            }
            super::super::super::legacy::exceptions::throw_bad_alloc(60);
        }
    }
    if ASSIGN {
        for i in 0..4 {
            ABI.string_dtor(dst.add(ABI.info_member(i)));
        }
    }
    ptr::copy_nonoverlapping(next.as_ptr(), dst, next.len());
    dst
}

pub(in crate::misc) unsafe extern "win64" fn name<const V: u32>(
    src: *const u8,
    out: *mut u8,
) -> *mut u8 {
    if src.is_null() || out.is_null() {
        return null_mut();
    }
    let old = abi::<V>();
    old.string_copy(out, src.add(old.info_member(NEW)))
}

unsafe fn time_names(old: Old, src: *const u8, index: usize) -> *const u8 {
    if src.is_null() {
        return null();
    }
    let target = src.cast_mut().add(old.info_member(index));
    let text = if index == DAYS {
        time::_Getdays()
    } else {
        time::_Getmonths()
    };
    if !text.is_null() {
        old.string_reset(target, text);
        heap::free(text.cast());
    }
    cached_text(
        old.string_cstr(target),
        if index == DAYS {
            DEFAULT_DAYS
        } else {
            DEFAULT_MONTHS
        },
    )
}

pub(in crate::misc) unsafe extern "win64" fn days<const V: u32>(src: *const u8) -> *const u8 {
    time_names(abi::<V>(), src, DAYS)
}

pub(in crate::misc) unsafe extern "win64" fn months<const V: u32>(src: *const u8) -> *const u8 {
    time_names(abi::<V>(), src, MONTHS)
}
