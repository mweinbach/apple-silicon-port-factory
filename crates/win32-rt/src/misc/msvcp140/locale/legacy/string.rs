// SPDX-License-Identifier: LGPL-2.1-or-later
// Adapted from Wine 12.0-rc2 dlls/msvcp90/{string.c,memory.c} and msvcp60/string.c,
// copyright 2010, 2012 Piotr Caban for CodeWeavers.

//! Older _Locinfo::name, locale::name and virtual facet accessors return
//! guest-owned basic_string<T> values. Keep their constructors, assignment
//! and destruction on the same heap and layout as locale and exception members.

use super::super::super::basic_string::{overwrite, overwrite_fill};
use super::super::super::legacy::exceptions::{throw_bad_alloc, throw_length_error};
use super::super::read_field;
use super::{old::abi, Old};
use std::mem::size_of;
use std::ptr::{self, null_mut, read_unaligned, write_unaligned};

unsafe fn construct<T>(
    old: Old,
    dst: *mut u8,
    assign: bool,
    len: usize,
    fill: impl FnOnce(*mut u8),
) -> *mut u8 {
    if dst.is_null() {
        return null_mut();
    }
    let width = size_of::<T>();
    // The pre-VC10 allocator caps allocations at UINT_MAX bytes on
    // both architectures. The terminator needs a further element.
    if old != Old::V100 && len > u32::MAX as usize / width - 1 {
        throw_length_error(old as u32, c"string too long".as_ptr());
    }
    if !assign {
        let value = old.build_units(dst, len, width, fill);
        if value.is_null() {
            throw_bad_alloc(old as u32);
        }
        return value;
    }
    // Keep source pointers into this string valid until all bytes have
    // been copied. A failed allocation leaves an assignment untouched.
    let mut temp = [0u8; 40];
    if old
        .build_units(temp.as_mut_ptr(), len, width, fill)
        .is_null()
    {
        return null_mut();
    }
    old.destroy_units(dst, width);
    ptr::copy_nonoverlapping(temp.as_ptr(), dst, old.string_size());
    dst
}

unsafe fn repeat_units<T: Copy + Into<u16>>(
    old: Old,
    dst: *mut u8,
    assign: bool,
    count: usize,
    ch: T,
) -> *mut u8 {
    if assign && old != Old::V100 {
        return overwrite_fill(old, dst, size_of::<T>(), ch.into(), count);
    }
    construct::<T>(old, dst, assign, count, |p| {
        for i in 0..count {
            write_unaligned(p.cast::<T>().add(i), ch);
        }
    })
}

macro_rules! string_ops {
    ($unit:ty) => {
        pub(in crate::misc) unsafe extern "win64" fn ctor<const V: u32>(dst: *mut u8) -> *mut u8 {
            abi::<V>().build_units(dst, 0, size_of::<$unit>(), |_| {})
        }

        pub(in crate::misc) unsafe extern "win64" fn ctor_alloc<const V: u32>(
            dst: *mut u8,
            _alloc: *const u8,
        ) -> *mut u8 {
            ctor::<V>(dst)
        }

        pub(in crate::misc) unsafe extern "win64" fn copy<const V: u32, const ASSIGN: bool>(
            dst: *mut u8,
            src: *const u8,
        ) -> *mut u8 {
            if src.is_null() || dst.is_null() {
                return null_mut();
            }
            if ptr::eq(dst, src) {
                return dst;
            }
            let old = abi::<V>();
            from_bytes::<V, ASSIGN>(
                dst,
                old.unit_ptr(src, size_of::<$unit>()).cast(),
                old.string_len(src),
            )
        }

        pub(in crate::misc) unsafe extern "win64" fn from_bytes<
            const V: u32,
            const ASSIGN: bool,
        >(
            dst: *mut u8,
            src: *const $unit,
            len: usize,
        ) -> *mut u8 {
            if src.is_null() && len != 0 {
                return null_mut();
            }
            if ASSIGN && V < 100 {
                return overwrite(abi::<V>(), dst, size_of::<$unit>(), src.cast(), len);
            }
            construct::<$unit>(abi::<V>(), dst, ASSIGN, len, |p| {
                if len != 0 {
                    ptr::copy_nonoverlapping(src.cast::<u8>(), p, len * size_of::<$unit>());
                }
            })
        }

        pub(in crate::misc) unsafe extern "win64" fn from_bytes_alloc<const V: u32>(
            dst: *mut u8,
            src: *const $unit,
            len: usize,
            _alloc: *const u8,
        ) -> *mut u8 {
            from_bytes::<V, false>(dst, src, len)
        }

        pub(in crate::misc) unsafe extern "win64" fn from_cstr<const V: u32, const ASSIGN: bool>(
            dst: *mut u8,
            src: *const $unit,
        ) -> *mut u8 {
            if src.is_null() {
                return null_mut();
            }
            let mut len = 0;
            while read_unaligned(src.add(len)) != 0 {
                len += 1;
            }
            from_bytes::<V, ASSIGN>(dst, src, len)
        }

        pub(in crate::misc) unsafe extern "win64" fn from_cstr_alloc<const V: u32>(
            dst: *mut u8,
            src: *const $unit,
            _alloc: *const u8,
        ) -> *mut u8 {
            from_cstr::<V, false>(dst, src)
        }

        pub(in crate::misc) unsafe extern "win64" fn from_range<
            const V: u32,
            const ASSIGN: bool,
        >(
            dst: *mut u8,
            first: *const $unit,
            last: *const $unit,
        ) -> *mut u8 {
            let Some(bytes) = (last as usize).checked_sub(first as usize) else {
                return null_mut();
            };
            if bytes % size_of::<$unit>() != 0 {
                return null_mut();
            }
            from_bytes::<V, ASSIGN>(dst, first, bytes / size_of::<$unit>())
        }

        pub(in crate::misc) unsafe extern "win64" fn from_range_alloc60(
            dst: *mut u8,
            first: *const $unit,
            last: *const $unit,
            _alloc: *const u8,
        ) -> *mut u8 {
            from_range::<60, false>(dst, first, last)
        }

        pub(in crate::misc) unsafe extern "win64" fn from_iter<const V: u32, const ASSIGN: bool>(
            dst: *mut u8,
            begin: *const u8,
            end: *const u8,
        ) -> *mut u8 {
            if begin.is_null() || end.is_null() {
                return null_mut();
            }
            // _String_const_iterator is a two-word aggregate passed indirectly.
            from_range::<V, ASSIGN>(dst, read_field(begin, 8), read_field(end, 8))
        }

        pub(in crate::misc) unsafe extern "win64" fn dtor<const V: u32>(dst: *mut u8) {
            abi::<V>().destroy_units(dst, size_of::<$unit>());
        }

        pub(in crate::misc) unsafe extern "win64" fn c_str<const V: u32>(
            src: *const u8,
        ) -> *const $unit {
            abi::<V>().unit_ptr(src, size_of::<$unit>()).cast()
        }
    };
}

string_ops!(u8);

// Keep these declarations explicit so the ABI rewriter narrows the
// incoming x86 register to the requested character width.
pub(in crate::misc) unsafe extern "win64" fn repeat<const V: u32, const ASSIGN: bool>(
    dst: *mut u8,
    count: usize,
    ch: u8,
) -> *mut u8 {
    repeat_units(abi::<V>(), dst, ASSIGN, count, ch)
}

pub(in crate::misc) unsafe extern "win64" fn repeat_alloc<const V: u32>(
    dst: *mut u8,
    count: usize,
    ch: u8,
    _alloc: *const u8,
) -> *mut u8 {
    repeat::<V, false>(dst, count, ch)
}

pub(in crate::misc) unsafe extern "win64" fn assign_char<const V: u32>(
    dst: *mut u8,
    ch: u8,
) -> *mut u8 {
    repeat::<V, true>(dst, 1, ch)
}

pub(in crate::misc) mod wide {
    use super::*;

    string_ops!(u16);

    pub(in crate::misc) unsafe extern "win64" fn repeat<const V: u32, const ASSIGN: bool>(
        dst: *mut u8,
        count: usize,
        ch: u16,
    ) -> *mut u8 {
        repeat_units(abi::<V>(), dst, ASSIGN, count, ch)
    }

    pub(in crate::misc) unsafe extern "win64" fn repeat_alloc<const V: u32>(
        dst: *mut u8,
        count: usize,
        ch: u16,
        _alloc: *const u8,
    ) -> *mut u8 {
        repeat::<V, false>(dst, count, ch)
    }

    pub(in crate::misc) unsafe extern "win64" fn assign_char<const V: u32>(
        dst: *mut u8,
        ch: u16,
    ) -> *mut u8 {
        repeat::<V, true>(dst, 1, ch)
    }
}

pub(in crate::misc) unsafe extern "win64" fn length<const V: u32>(src: *const u8) -> usize {
    abi::<V>().string_len(src)
}

pub(in crate::misc) unsafe extern "win64" fn empty<const V: u32>(src: *const u8) -> u8 {
    (length::<V>(src) == 0) as u8
}

pub(in crate::misc) unsafe extern "win64" fn capacity<const V: u32>(src: *const u8) -> usize {
    if src.is_null() {
        return 0;
    }
    read_field(src, if matches!(V, 60 | 100) { 24 } else { 32 })
}
