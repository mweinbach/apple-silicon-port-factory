// SPDX-License-Identifier: LGPL-2.1-or-later
// Adapted from Wine 12.0-rc2 dlls/msvcp90/{msvcp90.h,locale.c,string.c}
// and dlls/msvcp60/{msvcp.h,string.c}, copyright 2010, 2012 Piotr Caban
// for CodeWeavers.

//! Win64 C++ locale layouts for the CRTs before VS 2012. These have
//! one-word std::locale objects, nonvirtual size_t facet reference counts
//! and three different representations of embedded locale strings.

use super::super::{read_field, write_field, BasicString};
use crate::ucrt::heap;
use std::mem::size_of;
use std::ptr::{self, null, null_mut, read_unaligned, write_unaligned};

// VC6 exposes the two _Nullstr static objects by name. c_str() on an
// unallocated string returns the matching exported address.
pub(in crate::misc) static NULL_CHAR: u8 = 0;
pub(in crate::misc) static NULL_WIDE: u16 = 0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub(in crate::misc) enum Old {
    V60 = 60,
    V80 = 80,
    V90 = 90,
    V100 = 100,
}

impl Old {
    pub(in crate::misc) const fn string_size(self) -> usize {
        match self {
            Self::V60 => 32,
            Self::V80 | Self::V90 | Self::V100 => 40,
        }
    }

    // 80/90 store an allocator pointer before the 16-byte union, 100
    // leaves an allocator byte and padding after capacity instead.
    const fn storage(self) -> usize {
        match self {
            Self::V100 => 0,
            _ => 8,
        }
    }

    pub(in crate::misc) unsafe fn string_write(
        self,
        dst: *mut u8,
        src: *const u8,
        len: usize,
    ) -> *mut u8 {
        self.write_units(dst, src, len)
    }

    pub(in crate::misc) unsafe fn write_units<T: Copy>(
        self,
        dst: *mut u8,
        src: *const T,
        len: usize,
    ) -> *mut u8 {
        if src.is_null() && len != 0 {
            return null_mut();
        }
        self.build_units(dst, len, size_of::<T>(), |out| {
            if len != 0 {
                ptr::copy_nonoverlapping(src.cast::<u8>(), out, len * size_of::<T>());
            }
        })
    }

    pub(in crate::misc) unsafe fn build_units(
        self,
        dst: *mut u8,
        len: usize,
        width: usize,
        fill: impl FnOnce(*mut u8),
    ) -> *mut u8 {
        if dst.is_null() || !matches!(width, 1 | 2) || len > (isize::MAX as usize - 16) / width {
            return null_mut();
        }
        // Construct off to the side so an overlapping source remains live
        // until the final transfer into guest storage.
        let mut bytes = [0u8; 40];
        let obj = bytes.as_mut_ptr();
        if self == Self::V60 {
            if len != 0 {
                // VC6 basic_string is copy-on-write. A code unit just before
                // the payload counts additional references (0xff = frozen).
                let p = heap::malloc((len + 2) * width).cast::<u8>();
                if p.is_null() {
                    return null_mut();
                }
                ptr::write_bytes(p, 0, width);
                fill(p.add(width));
                ptr::write_bytes(p.add((len + 1) * width), 0, width);
                write_field(obj, 8, p.add(width));
                write_field(obj, 16, len);
                write_field(obj, 24, len);
            }
        } else {
            let data = obj.add(self.storage());
            let mut cap = 16 / width - 1;
            let buffer = if len <= cap {
                data
            } else {
                // VC8/9 round the heap capacity in 16-element blocks for
                // both CharT widths. Only the inline limit is byte-based.
                cap = len | 15;
                if cap > u32::MAX as usize / width - 1 {
                    cap = len;
                }
                let mut p = heap::malloc((cap + 1) * width).cast::<u8>();
                if p.is_null() && cap != len {
                    cap = len;
                    p = heap::malloc((cap + 1) * width).cast();
                }
                if p.is_null() {
                    return null_mut();
                }
                write_unaligned(data.cast(), p);
                p
            };
            fill(buffer);
            ptr::write_bytes(buffer.add(len * width), 0, width);
            write_field(data, 16, len);
            write_field(data, 24, cap);
        }
        ptr::copy_nonoverlapping(obj, dst, self.string_size());
        dst
    }

    pub(in crate::misc) unsafe fn string_len(self, src: *const u8) -> usize {
        if src.is_null() {
            0
        } else {
            read_field(
                src,
                match self {
                    Self::V60 | Self::V100 => 16,
                    Self::V80 | Self::V90 => 24,
                },
            )
        }
    }

    pub(in crate::misc) unsafe fn string_cstr(self, src: *const u8) -> *const u8 {
        self.unit_ptr(src, 1)
    }

    pub(in crate::misc) unsafe fn unit_ptr(self, src: *const u8, width: usize) -> *const u8 {
        if src.is_null() {
            return null();
        }
        if self == Self::V60 {
            let p: *const u8 = read_field(src, 8);
            return if !p.is_null() {
                p
            } else if width == 1 {
                &raw const NULL_CHAR
            } else {
                (&raw const NULL_WIDE).cast()
            };
        }
        let data = src.add(self.storage());
        if read_field::<_, usize>(data, 24) < 16 / width {
            data
        } else {
            read_unaligned(data.cast())
        }
    }

    pub(in crate::misc) unsafe fn string_copy(self, dst: *mut u8, src: *const u8) -> *mut u8 {
        if dst.is_null() || src.is_null() {
            return null_mut();
        }
        if ptr::eq(dst, src) {
            return dst;
        }
        // Wine constructs a fresh backing store even for VC6. Honor
        // guest-created shared stores when releasing them.
        self.string_write(dst, self.string_cstr(src), self.string_len(src))
    }

    pub(in crate::misc) unsafe fn string_dtor(self, dst: *mut u8) {
        self.destroy_units(dst, 1)
    }

    pub(in crate::misc) unsafe fn destroy_units(self, dst: *mut u8, width: usize) {
        if dst.is_null() {
            return;
        }
        if self == Self::V60 {
            let data: *mut u8 = read_field(dst, 8);
            ptr::write_bytes(dst, 0, 32);
            if !data.is_null() {
                let owner = data.sub(width);
                let refs = if width == 1 {
                    u16::from(*owner)
                } else {
                    read_unaligned(owner.cast())
                };
                if matches!(refs, 0 | 0xff) {
                    heap::free(owner.cast());
                } else if width == 1 {
                    *owner = (refs - 1) as u8;
                } else {
                    write_unaligned(owner.cast(), refs - 1);
                }
            }
        } else {
            let data = dst.add(self.storage());
            let cap: usize = read_field(data, 24);
            if cap >= 16 / width {
                heap::free(read_unaligned(data.cast()));
            }
            write_unaligned(
                data.cast::<BasicString>(),
                BasicString {
                    capacity: 16 / width - 1,
                    ..BasicString::default()
                },
            );
        }
    }

    // Consume a virtual method's owning string return. A malformed callback
    // must not make us read beyond a valid CRT allocation or free a borrowed
    // pointer. VC6 stores the ownership counter one code unit before data.
    pub(in crate::misc::msvcp140) unsafe fn take_units<T: Copy + Default + Eq>(
        self,
        value: *mut u8,
    ) -> Option<Vec<T>> {
        let width = size_of::<T>();
        if value.is_null() || !matches!(width, 1 | 2) {
            return None;
        }
        if self != Self::V60 {
            return read_unaligned(value.add(self.storage()).cast::<BasicString>()).into_units();
        }
        let src: *const u8 = read_field(value, 8);
        let len = self.string_len(value);
        let cap: usize = read_field(value, 24);
        if src.is_null() {
            return (len == 0 && cap == 0).then(Vec::new);
        }
        let raw = (src as usize).checked_sub(width)? as *mut std::ffi::c_void;
        let allocated = crate::heap::size(raw)?;
        let bytes = cap.checked_add(2).and_then(|n| n.checked_mul(width));
        let result = (|| {
            if len > cap
                || bytes? > allocated
                || read_unaligned(src.cast::<T>().add(len)) != T::default()
            {
                return None;
            }
            let mut result = Vec::<T>::new();
            result.try_reserve_exact(len).ok()?;
            ptr::copy_nonoverlapping(src, result.as_mut_ptr().cast(), len * width);
            result.set_len(len);
            Some(result)
        })();
        if allocated >= width {
            self.destroy_units(value, width);
        }
        result
    }
}

use super::super::runtime::{publish_classic, Global};
use super::super::{
    field_ptr, lookup_facet, reserve_facets, vector_size, yarn_char_from, yarn_char_str, yarn_tidy,
    Facet, LocaleLock, Locimp, COUNT, FACETS, LOCIMP_NAME, MASK, TRANSPARENT,
};
use super::{deleting_dtor, facet100_ctor, facet100_dtor, facet100_incref, release100, Table};
use crate::Ptr;
use std::ffi::{c_char, CStr};
use std::sync::atomic::{AtomicBool, AtomicPtr, Ordering};

// _Locimp has a stable prefix through offset 39. Its final member is
// basic_string<char> until VC10 switches to _Yarn<char>.
pub(in crate::misc) struct State {
    pub(in crate::misc) classic: AtomicPtr<Locimp>,
    pub(in crate::misc) global: AtomicPtr<Locimp>,
    initialized: AtomicBool,
}

pub(in crate::misc) static STATES: [State; 4] = [const {
    State {
        classic: AtomicPtr::new(null_mut()),
        global: AtomicPtr::new(null_mut()),
        initialized: AtomicBool::new(false),
    }
}; 4];

// The VC6 _Cltab data export is the address of a pointer. The table
// itself is a separately allocated 256-element copy of the classic CRT
// table. Keep ownership separate from the guest-visible pointer.
pub(in crate::misc) static CLTAB60: AtomicPtr<u16> = AtomicPtr::new(null_mut());
static OWNED_TABLE60: AtomicPtr<u16> = AtomicPtr::new(null_mut());
static EXIT60: AtomicBool = AtomicBool::new(false);

pub(in crate::misc) unsafe extern "win64" fn term60() {
    let table = {
        let _guard = LocaleLock::enter();
        CLTAB60.store(null_mut(), Ordering::Release);
        OWNED_TABLE60.swap(null_mut(), Ordering::AcqRel)
    };
    heap::free(table.cast());
}

pub(in crate::misc) unsafe extern "win64" fn tidy60() {
    let imp = {
        let _guard = LocaleLock::enter();
        STATES[0].global.swap(null_mut(), Ordering::AcqRel)
    };
    if !imp.is_null() {
        release100(imp.cast());
    }
}

unsafe extern "win64" fn cleanup60() {
    EXIT60.store(false, Ordering::Release);
    tidy60();
    term60();
}

// Called under the recursive locale lock. Calling _Term or _Tidy before
// CRT exit may repopulate the global slots without adding exit handlers.
unsafe fn ensure60() -> bool {
    if !EXIT60.load(Ordering::Acquire) {
        let addr = cleanup60 as *const () as usize;
        crate::register_native_va(addr as u64, addr);
        if crate::ucrt::runtime::_crt_atexit(addr) != 0 {
            return false;
        }
        EXIT60.store(true, Ordering::Release);
    }
    if CLTAB60.load(Ordering::Acquire).is_null() {
        let mut table = OWNED_TABLE60.load(Ordering::Acquire);
        if table.is_null() {
            table = heap::malloc(256 * size_of::<u16>()).cast();
            if table.is_null() {
                return false;
            }
            let source = super::super::super::ctype::classic_table();
            ptr::copy_nonoverlapping(source, table, 256);
            OWNED_TABLE60.store(table, Ordering::Release);
        }
        CLTAB60.store(table, Ordering::Release);
    }
    true
}

pub(in crate::misc) unsafe extern "win64" fn classic_table60() -> *const u16 {
    let _guard = LocaleLock::enter();
    if CLTAB60.load(Ordering::Acquire).is_null() && init::<60>().is_null() {
        return null();
    }
    CLTAB60.load(Ordering::Acquire)
}

macro_rules! locimp_table {
    ($name:ident, $version:literal, $size:literal) => {
        pub(in crate::misc) static $name: Table<1, 2> = Table::new(
            &raw const $name,
            [b".?AV_Locimp@locale@std@@", b".?AVfacet@locale@std@@"],
            [Ptr(delete_imp::<$version, $size> as *const ())],
        );
    };
}

locimp_table!(IMP60, 60, 72);
locimp_table!(IMP80, 80, 80);
locimp_table!(IMP90, 90, 80);
locimp_table!(IMP100, 100, 56);

pub(super) fn register_vtables() {
    for table in [&IMP60, &IMP80, &IMP90, &IMP100] {
        super::super::register_slots(&table.slots);
    }
}

unsafe extern "win64" fn delete_imp<const V: u32, const N: usize>(
    this: *mut Locimp,
    flags: u32,
) -> *mut Locimp {
    deleting_dtor(this.cast::<[u8; N]>(), flags, |p| {
        abi::<V>().destroy_imp(p.cast())
    })
    .cast()
}

pub(in crate::misc::msvcp140) const fn abi<const V: u32>() -> Old {
    match V {
        60 => Old::V60,
        80 => Old::V80,
        90 => Old::V90,
        100 => Old::V100,
        _ => panic!("invalid legacy C++ locale version"),
    }
}

pub(in crate::misc::msvcp140::locale) unsafe fn get_imp(src: *const usize) -> *mut Locimp {
    if src.is_null() {
        null_mut()
    } else {
        read_unaligned(src) as *mut Locimp
    }
}

impl Old {
    fn state(self) -> &'static State {
        &STATES[match self {
            Self::V60 => 0,
            Self::V80 => 1,
            Self::V90 => 2,
            Self::V100 => 3,
        }]
    }

    pub(in crate::misc::msvcp140::locale) const fn imp_size(self) -> usize {
        LOCIMP_NAME
            + match self {
                Self::V100 => 16,
                _ => self.string_size(),
            }
    }

    unsafe fn imp_name(self, imp: *const Locimp) -> *const c_char {
        if imp.is_null() {
            return c"C".as_ptr();
        }
        let p = imp.cast::<u8>().add(LOCIMP_NAME);
        if self == Self::V100 {
            yarn_char_str(p).cast()
        } else {
            self.string_cstr(p).cast()
        }
    }

    pub(in crate::misc::msvcp140::locale) unsafe fn write_name(
        self,
        p: *mut u8,
        name: *const c_char,
    ) -> bool {
        if name.is_null() {
            return false;
        }
        if self == Self::V100 {
            !yarn_char_from(p, name.cast()).is_null()
        } else {
            !self
                .string_write(p, name.cast(), CStr::from_ptr(name).to_bytes().len())
                .is_null()
        }
    }

    pub(in crate::misc::msvcp140::locale) unsafe fn free_name(self, p: *mut u8) {
        if self == Self::V100 {
            yarn_tidy(p);
        } else {
            self.string_dtor(p);
        }
    }

    unsafe fn init_imp(
        self,
        imp: *mut Locimp,
        transparent: u8,
        name: *const c_char,
    ) -> *mut Locimp {
        if imp.is_null() {
            return null_mut();
        }
        ptr::write_bytes(imp.cast::<u8>(), 0, self.imp_size());
        facet100_ctor(imp.cast(), 1);
        let table = match self {
            Self::V60 => &IMP60,
            Self::V80 => &IMP80,
            Self::V90 => &IMP90,
            Self::V100 => &IMP100,
        };
        write_field(imp, 0, table.slots.as_ptr());
        write_field(imp, TRANSPARENT, transparent);
        if self.write_name(field_ptr(imp, LOCIMP_NAME), name) {
            imp
        } else {
            null_mut()
        }
    }

    pub(in crate::misc::msvcp140::locale) unsafe fn new_imp(
        self,
        transparent: u8,
        name: *const c_char,
    ) -> *mut Locimp {
        let imp = heap::malloc(self.imp_size()).cast();
        if self.init_imp(imp, transparent, name).is_null() {
            heap::free(imp.cast());
            return null_mut();
        }
        imp
    }

    unsafe fn destroy_imp(self, imp: *mut Locimp) {
        if imp.is_null() {
            return;
        }
        let facets: *mut *mut Facet = read_field(imp, FACETS);
        let count: usize = read_field(imp, COUNT);
        write_field(imp, FACETS, null_mut::<*mut Facet>());
        write_field(imp, COUNT, 0usize);
        facet100_dtor(imp.cast());
        if !facets.is_null() {
            for i in 0..count {
                release100(read_unaligned(facets.add(i)));
            }
            heap::free(facets.cast());
        }
        self.free_name(field_ptr(imp, LOCIMP_NAME));
    }

    pub(in crate::misc::msvcp140::locale) unsafe fn copy_imp(
        self,
        dst: *mut Locimp,
        src: *const Locimp,
    ) -> *mut Locimp {
        if dst.is_null() || src.is_null() {
            return null_mut();
        }
        if ptr::eq(dst, src) {
            return dst;
        }
        let count: usize = read_field(src, COUNT);
        let Some(bytes) = vector_size(count) else {
            return null_mut();
        };
        let source: *const *mut Facet = read_field(src, FACETS);
        if count != 0 && source.is_null() {
            return null_mut();
        }
        if self
            .init_imp(dst, read_field(src, TRANSPARENT), self.imp_name(src))
            .is_null()
        {
            return null_mut();
        }
        write_field(dst, MASK, read_field::<_, i32>(src, MASK));
        if count != 0 {
            let vector = heap::malloc(bytes).cast::<*mut Facet>();
            if vector.is_null() {
                self.destroy_imp(dst);
                return null_mut();
            }
            ptr::copy_nonoverlapping(source.cast::<u8>(), vector.cast::<u8>(), bytes);
            for i in 0..count {
                facet100_incref(read_unaligned(vector.add(i)));
            }
            write_field(dst, FACETS, vector);
            write_field(dst, COUNT, count);
        }
        dst
    }

    fn globals(self) -> Global<'static> {
        let state = self.state();
        Global {
            pointer: &state.global,
            initialized: &state.initialized,
            incref: facet100_incref,
        }
    }

    unsafe fn classic_imp(self) -> *mut Locimp {
        publish_classic(
            &self.state().classic,
            || self.new_imp(0, c"C".as_ptr()),
            |imp| {
                self.destroy_imp(imp);
                heap::free(imp.cast());
            },
        )
    }

    unsafe fn init(self, retain: bool) -> *mut Locimp {
        let classic = self.classic_imp();
        if self == Self::V60 {
            let _guard = LocaleLock::enter();
            if !ensure60() {
                return null_mut();
            }
            return self.globals().init(classic, retain);
        }
        self.globals().init(classic, retain)
    }

    pub(in crate::misc) unsafe fn locale_ctor(self, dst: *mut usize) -> *mut usize {
        if dst.is_null() {
            return null_mut();
        }
        let imp = self.init(true);
        write_unaligned(dst, imp as usize);
        if imp.is_null() {
            return null_mut();
        }
        dst
    }

    pub(in crate::misc) unsafe fn locale_copy_ctor(
        self,
        dst: *mut usize,
        src: *const usize,
    ) -> *mut usize {
        if dst.is_null() || src.is_null() {
            return null_mut();
        }
        if !ptr::eq(dst, src) {
            let imp = get_imp(src);
            facet100_incref(imp.cast());
            write_unaligned(dst, imp as usize);
        }
        dst
    }

    pub(in crate::misc) unsafe fn locale_assign(
        self,
        dst: *mut usize,
        src: *const usize,
    ) -> *mut usize {
        if dst.is_null() || src.is_null() {
            return null_mut();
        }
        let old = get_imp(dst);
        if old != get_imp(src) {
            self.locale_copy_ctor(dst, src);
            release100(old.cast());
        }
        dst
    }

    pub(in crate::misc) unsafe fn locale_dtor(self, dst: *mut usize) {
        if !dst.is_null() {
            let imp = get_imp(dst);
            write_unaligned(dst, 0);
            release100(imp.cast());
        }
    }

    pub(in crate::misc) unsafe fn locale_name(self, src: *const usize) -> *const c_char {
        self.imp_name(get_imp(src))
    }

    pub(in crate::misc) unsafe fn locale_getfacet(
        self,
        src: *const usize,
        id: usize,
    ) -> *mut Facet {
        let imp = get_imp(src);
        if imp.is_null() {
            return null_mut();
        }
        let _guard = LocaleLock::enter();
        let own = lookup_facet(imp, id);
        if own.is_null() && read_field::<_, u8>(imp, TRANSPARENT) != 0 {
            return lookup_facet(self.state().global.load(Ordering::Acquire), id);
        }
        own
    }
}

pub(in crate::misc::msvcp140::locale) unsafe fn insert(
    imp: *mut Locimp,
    facet: *mut Facet,
    id: usize,
) -> bool {
    let previous = {
        let _guard = LocaleLock::enter();
        if !reserve_facets(imp, id) {
            return false;
        }
        facet100_incref(facet);
        let vector: *mut *mut Facet = read_field(imp, FACETS);
        let old = read_unaligned(vector.add(id));
        write_unaligned(vector.add(id), facet);
        old
    };
    release100(previous);
    true
}

// Version-specific extern thunks keep the guest object size out of the
// call signature. All exported versions are concrete monomorphizations.
pub(in crate::misc) unsafe extern "win64" fn imp_ctor<const V: u32>(
    this: *mut Locimp,
    transparent: u8,
) -> *mut Locimp {
    abi::<V>().init_imp(this, transparent, c"*".as_ptr())
}

pub(in crate::misc) unsafe extern "win64" fn imp_default<const V: u32>(
    this: *mut Locimp,
) -> *mut Locimp {
    imp_ctor::<V>(this, 0)
}

pub(in crate::misc) unsafe extern "win64" fn imp_copy<const V: u32>(
    this: *mut Locimp,
    src: *const Locimp,
) -> *mut Locimp {
    abi::<V>().copy_imp(this, src)
}

pub(in crate::misc) unsafe extern "win64" fn imp_dtor<const V: u32>(this: *mut Locimp) {
    abi::<V>().destroy_imp(this)
}

pub(in crate::misc) unsafe extern "win64" fn imp_add(
    imp: *mut Locimp,
    facet: *mut Facet,
    id: usize,
) {
    insert(imp, facet, id);
}

pub(in crate::misc) unsafe extern "win64" fn classic_pointer<const V: u32>() -> *mut *mut Locimp {
    abi::<V>().state().classic.as_ptr()
}

pub(in crate::misc) unsafe extern "win64" fn id_counter() -> *mut u32 {
    super::super::LOCALE_ID_CNT.as_ptr()
}

pub(in crate::misc) unsafe extern "win64" fn assign_id60(
    dst: *mut usize,
    src: *const usize,
) -> *mut usize {
    if dst.is_null() || src.is_null() {
        return null_mut();
    }
    // Copy the stored key. Assigning an unnumbered id does not allocate
    // one until the destination's operator size_t is called.
    let _guard = LocaleLock::enter();
    write_unaligned(dst, read_unaligned(src));
    dst
}

pub(in crate::misc) unsafe extern "win64" fn getcat60() -> usize {
    getcat80(null_mut())
}

pub(in crate::misc) unsafe extern "win64" fn getcat80(_out: *mut *const Facet) -> usize {
    usize::MAX
}

pub(in crate::misc) unsafe extern "win64" fn init<const V: u32>() -> *mut Locimp {
    abi::<V>().init(false)
}

pub(in crate::misc) unsafe extern "win64" fn classic<const V: u32>() -> *const usize {
    if init::<V>().is_null() {
        return null();
    }
    classic_pointer::<V>().cast()
}

pub(in crate::misc) unsafe extern "win64" fn is_classic(src: *const usize) -> u8 {
    let imp = get_imp(src);
    (!imp.is_null() && imp == Old::V60.state().classic.load(Ordering::Acquire)) as u8
}

pub(in crate::misc) unsafe extern "win64" fn get_global<const V: u32>() -> *mut Locimp {
    let old = abi::<V>();
    old.globals().current(|| old.classic_imp())
}

pub(in crate::misc) unsafe extern "win64" fn set_global<const V: u32>(imp: *mut Locimp) {
    abi::<V>().globals().set(imp);
}

pub(in crate::misc) unsafe extern "win64" fn global<const V: u32>(
    dst: *mut usize,
    src: *const usize,
) -> *mut usize {
    let imp = get_imp(src);
    if dst.is_null() || imp.is_null() {
        return null_mut();
    }
    let old = abi::<V>();
    let previous = old
        .globals()
        .replace(old.classic_imp(), imp, ptr::eq(dst, src), |p| {
            old.imp_name(p).cast()
        });
    if previous.is_null() {
        return null_mut();
    }
    write_unaligned(dst, previous as usize);
    dst
}

pub(in crate::misc) unsafe extern "win64" fn empty<const V: u32>(dst: *mut usize) -> *mut usize {
    if dst.is_null() || init::<V>().is_null() {
        return null_mut();
    }
    let imp = abi::<V>().new_imp(1, c"*".as_ptr());
    if imp.is_null() {
        return null_mut();
    }
    from_imp(dst, imp)
}

pub(in crate::misc) unsafe extern "win64" fn from_imp(
    dst: *mut usize,
    imp: *mut Locimp,
) -> *mut usize {
    if !dst.is_null() {
        write_unaligned(dst, imp as usize);
    }
    dst
}

pub(in crate::misc) unsafe extern "win64" fn uninitialized(
    dst: *mut usize,
    _tag: i32,
) -> *mut usize {
    from_imp(dst, null_mut())
}

pub(in crate::misc) unsafe extern "win64" fn ctor<const V: u32>(dst: *mut usize) -> *mut usize {
    abi::<V>().locale_ctor(dst)
}

pub(in crate::misc) unsafe extern "win64" fn copy_ctor<const V: u32>(
    dst: *mut usize,
    src: *const usize,
) -> *mut usize {
    abi::<V>().locale_copy_ctor(dst, src)
}

pub(in crate::misc) unsafe extern "win64" fn assign<const V: u32>(
    dst: *mut usize,
    src: *const usize,
) -> *mut usize {
    abi::<V>().locale_assign(dst, src)
}

pub(in crate::misc) unsafe extern "win64" fn dtor<const V: u32>(dst: *mut usize) {
    abi::<V>().locale_dtor(dst)
}

pub(in crate::misc) unsafe extern "win64" fn equal<const V: u32>(
    left: *const usize,
    right: *const usize,
) -> u8 {
    let a = get_imp(left);
    let b = get_imp(right);
    if a.is_null() || b.is_null() || a == b {
        return (a == b) as u8;
    }
    // Distinct unnamed locales compare unequal even when both spell "*".
    let old = abi::<V>();
    let a = CStr::from_ptr(old.imp_name(a));
    let b = CStr::from_ptr(old.imp_name(b));
    (a != c"*" && a == b) as u8
}

pub(in crate::misc) unsafe extern "win64" fn not_equal<const V: u32>(
    left: *const usize,
    right: *const usize,
) -> u8 {
    equal::<V>(left, right) ^ 1
}

pub(in crate::misc) unsafe extern "win64" fn name<const V: u32>(
    src: *const usize,
    out: *mut u8,
) -> *mut u8 {
    let imp = get_imp(src);
    if imp.is_null() || out.is_null() {
        return null_mut();
    }
    abi::<V>().string_copy(out, imp.cast::<u8>().add(LOCIMP_NAME))
}

pub(in crate::misc) unsafe extern "win64" fn get_facet<const V: u32>(
    src: *const usize,
    id: usize,
) -> *mut Facet {
    abi::<V>().locale_getfacet(src, id)
}

pub(in crate::misc) unsafe extern "win64" fn get_facet60(
    src: *const usize,
    id: usize,
    allow_transparent: u8,
) -> *mut Facet {
    if allow_transparent != 0 {
        return Old::V60.locale_getfacet(src, id);
    }
    let _guard = LocaleLock::enter();
    lookup_facet(get_imp(src), id)
}

pub(in crate::misc) unsafe extern "win64" fn add_facet<const V: u32>(
    dst: *mut usize,
    facet: *mut Facet,
    id: usize,
    mask: usize,
) -> *mut usize {
    let imp = get_imp(dst);
    if imp.is_null() || id.checked_add(1).and_then(vector_size).is_none() {
        return null_mut();
    }
    let old = abi::<V>();
    let mut unnamed = [0u8; 40];
    if mask != 0 && !old.write_name(unnamed.as_mut_ptr(), c"*".as_ptr()) {
        return null_mut();
    }
    let shared = {
        let _guard = LocaleLock::enter();
        read_field::<_, usize>(imp, 8) > 1
    };
    // A public locale may share its implementation with the process,
    // classic locale, streambufs or other locale values. Detach first.
    let next = if shared {
        let copy = heap::malloc(old.imp_size()).cast::<Locimp>();
        if old.copy_imp(copy, imp).is_null() {
            old.free_name(unnamed.as_mut_ptr());
            heap::free(copy.cast());
            return null_mut();
        }
        copy
    } else {
        imp
    };
    if !insert(next, facet, id) {
        if shared {
            release100(next.cast());
        }
        old.free_name(unnamed.as_mut_ptr());
        return null_mut();
    }
    if mask != 0 {
        let name = field_ptr(next, LOCIMP_NAME);
        old.free_name(name);
        ptr::copy_nonoverlapping(unnamed.as_ptr(), name, old.imp_size() - LOCIMP_NAME);
    }
    if shared {
        write_unaligned(dst, next as usize);
        release100(imp.cast());
    }
    dst
}
