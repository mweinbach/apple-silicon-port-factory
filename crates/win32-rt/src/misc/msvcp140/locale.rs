// SPDX-License-Identifier: LGPL-2.1-or-later
// Adapted from Wine 12.0-rc2, dlls/msvcp90/{locale.c,string.c,msvcp90.h}
// (_MSVCP_VER=140), copyright 2010 Piotr Caban for CodeWeavers.
// ABI names checked against dlls/{msvcp140,msvcp_win}/*.spec.

//! MSVC locale support shared by the redistributable and inbox C++ runtimes.

pub(in crate::misc) mod collate;
pub(in crate::misc) mod facet_base;
pub(in crate::misc) mod legacy;
pub(in crate::misc) mod make;
pub(in crate::misc) mod numpunct;
pub(in crate::misc) mod runtime;
pub(in crate::misc) mod time_put;

use super::rtti::register_slots;
use super::{
    facet_ctor, facet_decref, facet_dtor, facet_incref, field_ptr, read_field, write_field,
};
use super::{Facet, LocaleId, Locimp, Locinfo, LOCALE_ID_CNT};
use crate::kernel32::memory::inaccessible;
use crate::misc::msvcp_win::{mpw_getctype, mpw_getdateorder, Ctypevec};
use crate::ucrt::{heap, locale::setlocale, time};
use crate::Ptr;
use std::cell::UnsafeCell;
use std::ffi::{c_char, c_void};
use std::mem::{offset_of, size_of};
use std::ptr::{self, null, null_mut, read_unaligned, write_unaligned};
use std::sync::atomic::{AtomicPtr, Ordering};

// MSVC gives wchar_t and unsigned short separate locale IDs and vtables.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::misc) enum Kind {
    Char,
    Wide,
    Short,
}

impl Kind {
    // Use the MSVC template argument spelling in versioned facet thunks.
    const fn code<const K: u8>() -> Self {
        match K {
            b'D' => Self::Char,
            b'W' => Self::Wide,
            b'G' => Self::Short,
            _ => panic!("invalid MSVC character type"),
        }
    }
}

// An ostreambuf_iterator<T> is passed indirectly by value on Win64. The
// caller passes a separate address for the returned 16-byte iterator.
#[derive(Clone, Copy)]
#[repr(C)]
pub(in crate::misc) struct OutputIterator {
    pub(in crate::misc) failed: u8,
    pub(in crate::misc) buffer: *mut c_void,
}

const _: () = assert!(size_of::<OutputIterator>() == 16 && offset_of!(OutputIterator, buffer) == 8);

impl OutputIterator {
    pub(in crate::misc) unsafe fn put(&mut self, kind: Kind, unit: u16) {
        if self.failed != 0 {
            return;
        }
        self.failed = match kind {
            Kind::Char => super::streambuf_sputc(self.buffer.cast(), unit as u8) == -1,
            Kind::Wide | Kind::Short => {
                super::streambuf_w_sputc(self.buffer.cast(), unit) == u16::MAX
            }
        } as u8;
    }
}

// In MSVC 11/12/14 a release-mode basic_string has 16 bytes of storage,
// length and capacity, both measured in elements. This is also the hidden
// return object for numpunct and collate virtual methods.
#[repr(C)]
#[derive(Default)]
pub(super) struct BasicString {
    buf: [u8; 16],
    len: usize,
    capacity: usize,
}

const _: () = assert!(size_of::<BasicString>() == 32);

struct StringView<T> {
    data: *const T,
    len: usize,
    capacity: usize,
    // None means guest-owned storage with unknown allocator. Inline
    // strings have no allocation to release and use Some(null).
    owner: Option<*mut c_void>,
}

impl BasicString {
    // MSVC's x64 release allocator (STL stl/inc/xmemory, xstring) rounds
    // large character buffers up to 32-byte alignment. The preceding word
    // is the original operator new pointer used by the guest's destructor.
    const LARGE: usize = 4096;
    const ALIGN: usize = 32;
    const EXTRA: usize = size_of::<usize>() + Self::ALIGN - 1;

    unsafe fn allocate(bytes: usize, align_large: bool) -> *mut u8 {
        if bytes < Self::LARGE || !align_large {
            return heap::malloc(bytes).cast();
        }
        let Some(total) = bytes.checked_add(Self::EXTRA) else {
            return null_mut();
        };
        let raw = heap::malloc(total).cast::<u8>();
        if raw.is_null() {
            return null_mut();
        }
        let offset = Self::EXTRA - ((raw as usize + Self::EXTRA) % Self::ALIGN);
        let aligned = raw.add(offset);
        write_unaligned(aligned.cast::<*mut u8>().sub(1), raw);
        aligned
    }

    pub(super) unsafe fn construct<T: Copy + Default>(
        out: *mut Self,
        src: *const T,
        len: usize,
        align_large: bool,
    ) -> *mut Self {
        Self::construct_growing(out, src, len, align_large, 0)
    }

    unsafe fn construct_growing<T: Copy + Default>(
        out: *mut Self,
        src: *const T,
        len: usize,
        align_large: bool,
        prior: usize,
    ) -> *mut Self {
        if out.is_null() || (src.is_null() && len != 0) || !matches!(size_of::<T>(), 1 | 2) {
            return null_mut();
        }
        let small = 16 / size_of::<T>() - 1;
        let mut result = Self {
            capacity: small,
            ..Self::default()
        };
        let dst = if len <= small {
            result.buf.as_mut_ptr()
        } else {
            // MSVC xstring::_Calculate_growth rounds new allocations and
            // grows an existing buffer by at least half of its capacity.
            let capacity = (len | small).max(prior.saturating_add(prior / 2));
            let Some(bytes) = capacity
                .checked_add(1)
                .and_then(|n| n.checked_mul(size_of::<T>()))
                .filter(|&n| n <= isize::MAX as usize - Self::EXTRA)
            else {
                write_unaligned(out, result);
                return null_mut();
            };
            let data = Self::allocate(bytes, align_large);
            if data.is_null() {
                write_unaligned(out, result);
                return null_mut();
            }
            result.capacity = capacity;
            write_unaligned(result.buf.as_mut_ptr().cast(), data);
            data
        };
        if len != 0 {
            ptr::copy_nonoverlapping(src.cast::<u8>(), dst, len * size_of::<T>());
        }
        write_unaligned(dst.cast::<T>().add(len), T::default());
        result.len = len;
        write_unaligned(out, result);
        out
    }

    unsafe fn owner(data: *mut u8, bytes: usize) -> Option<(*mut c_void, usize)> {
        if let Some(size) = crate::heap::size(data.cast()) {
            return Some((data.cast(), size));
        }
        if bytes < Self::LARGE || data.is_null() || data as usize % Self::ALIGN != 0 {
            return None;
        }
        let header = (data as usize).checked_sub(size_of::<usize>())?;
        if inaccessible(header, size_of::<usize>(), false).is_some() {
            return None;
        }
        let raw = read_unaligned(header as *const *mut c_void);
        let offset = (data as usize).checked_sub(raw as usize)?;
        if !(size_of::<usize>()..=Self::EXTRA).contains(&offset) {
            return None;
        }
        Some((raw, crate::heap::size(raw)?.checked_sub(offset)?))
    }

    // Access a live argument in its original storage. Copying the object
    // into a local first would return a dangling pointer for a small string.
    unsafe fn view<T: Copy + Default + Eq>(
        object: *const Self,
        write: bool,
    ) -> Option<StringView<T>> {
        // Directly borrowed buffers must be accessible to both the guest
        // and host. A protected guest subpage can share a readable Mach map.
        if object.is_null()
            || !matches!(size_of::<T>(), 1 | 2)
            || inaccessible(object as usize, size_of::<Self>(), write).is_some()
        {
            return None;
        }
        let len: usize = read_field(object, offset_of!(Self, len));
        let capacity: usize = read_field(object, offset_of!(Self, capacity));
        if len > capacity {
            return None;
        }
        let (data, owner): (*const T, _) = if capacity < 16 / size_of::<T>() {
            (object.cast(), Some(null_mut()))
        } else {
            let p: *const T = read_field(object, offset_of!(Self, buf));
            let bytes = capacity.checked_add(1)?.checked_mul(size_of::<T>())?;
            if p.is_null()
                || bytes > isize::MAX as usize
                || inaccessible(p as usize, bytes, write).is_some()
            {
                return None;
            }
            // Host mappings can span multiple adjacent objects. Never let
            // an overstated capacity in a CRT string access the next one.
            let allocation = Self::owner(p.cast_mut().cast(), bytes);
            if allocation.is_some_and(|(_, available)| available < bytes) {
                return None;
            }
            (p, allocation.map(|(raw, _)| raw))
        };
        (read_unaligned(data.add(len)) == T::default()).then_some(StringView {
            data,
            len,
            capacity,
            owner,
        })
    }

    pub(super) unsafe fn borrow<T: Copy + Default + Eq>(
        src: *const Self,
    ) -> Option<(*const T, usize)> {
        let view = Self::view::<T>(src, false)?;
        Some((view.data, view.len))
    }

    // money_get writes into a live string. Preserve its capacity and allow
    // overlap when the input is a subrange of the destination. A failed
    // allocation or invalid ownership leaves the old string intact.
    pub(super) unsafe fn assign<T: Copy + Default + Eq>(
        dst: *mut Self,
        src: *const T,
        len: usize,
        align_large: bool,
    ) -> *mut Self {
        if src.is_null() && len != 0 {
            return null_mut();
        }
        let Some(StringView {
            data,
            capacity,
            owner,
            ..
        }) = Self::view::<T>(dst, true)
        else {
            return null_mut();
        };
        if len <= capacity {
            if len != 0 {
                ptr::copy(
                    src.cast::<u8>(),
                    data.cast_mut().cast::<u8>(),
                    len * size_of::<T>(),
                );
            }
            write_unaligned(data.cast_mut().add(len), T::default());
            write_field(dst, offset_of!(Self, len), len);
            return dst;
        }
        let Some(owner) = owner else {
            return null_mut();
        };
        let mut result = Self::default();
        if Self::construct_growing(&mut result, src, len, align_large, capacity).is_null() {
            return null_mut();
        }
        write_unaligned(dst, result);
        if !owner.is_null() {
            heap::free(owner);
        }
        dst
    }

    // Consume a guest-returned string. Validate the allocation and lengths
    // before following its data pointer, including for an overridden virtual.
    pub(super) unsafe fn into_units<T: Copy + Default + Eq>(self) -> Option<Vec<T>> {
        if !matches!(size_of::<T>(), 1 | 2) {
            return None;
        }
        let small = 16 / size_of::<T>() - 1;
        let bytes = self.capacity.checked_add(1)?.checked_mul(size_of::<T>())?;
        let (src, owner, capacity) = if self.capacity <= small {
            (self.buf.as_ptr(), null_mut(), 16)
        } else {
            let p = read_unaligned(self.buf.as_ptr().cast::<*mut u8>());
            let (owner, capacity) = Self::owner(p, bytes)?;
            (p.cast_const(), owner, capacity)
        };
        let value = if self.len <= self.capacity
            && bytes <= capacity
            && bytes <= isize::MAX as usize
            && read_unaligned(src.cast::<T>().add(self.len)) == T::default()
        {
            let mut data = Vec::<T>::new();
            if data.try_reserve_exact(self.len).is_ok() {
                ptr::copy_nonoverlapping(
                    src,
                    data.as_mut_ptr().cast::<u8>(),
                    self.len * size_of::<T>(),
                );
                data.set_len(self.len);
                Some(data)
            } else {
                None
            }
        } else {
            None
        };
        if !owner.is_null() {
            heap::free(owner);
        }
        value
    }
}

// _Yarn is a pointer and a single inline zero code unit. Even an allocated
// empty string has a non-null pointer and therefore reports !_Empty().
const INLINE: usize = size_of::<usize>();
const _: () = assert!(size_of::<Locinfo>() == 0x68 && size_of::<Locimp>() == 0x38);

unsafe fn yarn_init<T: Default>(dst: *mut u8) -> *mut u8 {
    if !dst.is_null() {
        write_unaligned(dst.cast::<*mut T>(), null_mut());
        write_unaligned(dst.add(INLINE).cast::<T>(), T::default());
    }
    dst
}

unsafe fn yarn_data<T>(src: *const u8) -> *mut T {
    if src.is_null() {
        null_mut()
    } else {
        read_unaligned(src.cast())
    }
}

unsafe fn yarn_str<T>(src: *const u8) -> *const T {
    let data = yarn_data::<T>(src);
    if !src.is_null() && data.is_null() {
        src.add(INLINE).cast()
    } else {
        data
    }
}

unsafe fn replace_buffer(dst: *mut u8, next: *mut u8) {
    let old = yarn_data::<u8>(dst);
    write_unaligned(dst.cast(), next);
    if old != next {
        heap::free(old.cast());
    }
}

pub(in crate::misc) unsafe extern "win64" fn yarn_tidy(dst: *mut u8) {
    if !dst.is_null() {
        replace_buffer(dst, null_mut());
    }
}

pub(in crate::misc) unsafe extern "win64" fn yarn_empty(src: *const u8) -> u8 {
    yarn_data::<u8>(src).is_null() as u8
}

unsafe fn yarn_assign<T: Copy + Default + PartialEq>(dst: *mut u8, src: *const T) -> *mut u8 {
    if dst.is_null() || ptr::eq(src, yarn_data(dst)) {
        return dst;
    }
    if src.is_null() {
        yarn_tidy(dst);
        return dst;
    }
    // Copy before releasing the old allocation. A caller may assign a suffix
    // of its own c_str(). Read and copy UTF-16 code units without alignment.
    let mut len = 0;
    loop {
        if len == isize::MAX as usize / size_of::<T>() {
            return null_mut();
        }
        let ch = read_unaligned(src.add(len));
        len += 1;
        if ch == T::default() {
            break;
        }
    }
    let bytes = len * size_of::<T>();
    let next = heap::malloc(bytes).cast::<u8>();
    if next.is_null() {
        return null_mut();
    }
    ptr::copy_nonoverlapping(src.cast::<u8>(), next, bytes);
    replace_buffer(dst, next);
    dst
}

// MSVC wchar_t and unsigned short use separate decorated names for the
// same Windows 16-bit representation. No transcoding takes place here.
macro_rules! yarn_methods {
    ($unit:ty, $ctor:ident, $from:ident, $copy:ident, $assign:ident, $set:ident, $str:ident) => {
        pub(in crate::misc) unsafe extern "win64" fn $ctor(dst: *mut u8) -> *mut u8 {
            yarn_init::<$unit>(dst)
        }

        pub(in crate::misc) unsafe extern "win64" fn $from(
            dst: *mut u8,
            src: *const $unit,
        ) -> *mut u8 {
            $ctor(dst);
            $set(dst, src)
        }

        pub(in crate::misc) unsafe extern "win64" fn $copy(
            dst: *mut u8,
            src: *const u8,
        ) -> *mut u8 {
            if src.is_null() {
                return null_mut();
            }
            if ptr::eq(dst, src) {
                return dst;
            }
            $from(dst, yarn_data::<$unit>(src))
        }

        pub(in crate::misc) unsafe extern "win64" fn $assign(
            dst: *mut u8,
            src: *const u8,
        ) -> *mut u8 {
            if src.is_null() {
                return null_mut();
            }
            $set(dst, yarn_data::<$unit>(src))
        }

        pub(in crate::misc) unsafe extern "win64" fn $set(
            dst: *mut u8,
            src: *const $unit,
        ) -> *mut u8 {
            yarn_assign(dst, src)
        }

        pub(in crate::misc) unsafe extern "win64" fn $str(src: *const u8) -> *const $unit {
            yarn_str(src)
        }
    };
}

yarn_methods!(
    u8,
    yarn_char_ctor,
    yarn_char_from,
    yarn_char_copy,
    yarn_char_assign,
    yarn_char_set,
    yarn_char_str
);
yarn_methods!(
    u16,
    yarn_wide_ctor,
    yarn_wide_from,
    yarn_wide_copy,
    yarn_wide_assign,
    yarn_wide_set,
    yarn_wide_str
);

// _Timevec is an owning pointer. Its nominal copy constructor and assignment
// actually transfer the time snapshot, even through a const C++ reference.
type Timevec = *mut c_void;

pub(in crate::misc) unsafe extern "win64" fn timevec_from(
    dst: *mut Timevec,
    value: Timevec,
) -> *mut Timevec {
    if !dst.is_null() {
        write_unaligned(dst, value);
    }
    dst
}

pub(in crate::misc) unsafe extern "win64" fn timevec_ctor(dst: *mut Timevec) -> *mut Timevec {
    timevec_from(dst, null_mut())
}

pub(in crate::misc) unsafe extern "win64" fn timevec_get(src: *const Timevec) -> Timevec {
    if src.is_null() {
        null_mut()
    } else {
        read_unaligned(src)
    }
}

pub(in crate::misc) unsafe extern "win64" fn timevec_copy(
    dst: *mut Timevec,
    src: *mut Timevec,
) -> *mut Timevec {
    if dst.is_null() || src.is_null() {
        return null_mut();
    }
    if dst != src {
        let value = read_unaligned(src);
        write_unaligned(src, null_mut());
        write_unaligned(dst, value);
    }
    dst
}

pub(in crate::misc) unsafe extern "win64" fn timevec_assign(
    dst: *mut Timevec,
    src: *mut Timevec,
) -> *mut Timevec {
    if dst.is_null() || src.is_null() {
        return null_mut();
    }
    let old = read_unaligned(dst);
    timevec_copy(dst, src);
    if old != read_unaligned(dst) {
        heap::free(old);
    }
    dst
}

pub(in crate::misc) unsafe extern "win64" fn timevec_dtor(dst: *mut Timevec) {
    let old = timevec_get(dst);
    timevec_ctor(dst);
    heap::free(old);
}

// _Locinfo owns a recursive _Lockit(_LOCK_LOCALE) and six _Yarns. It scopes
// the process CRT locale change so all _Get* methods see the selected locale.
const LC_ALL: i32 = 0;
const LOCK_LOCALE: i32 = 0;
const OLD_NAME: usize = offset_of!(Locinfo, old_locname);
const NEW_NAME: usize = offset_of!(Locinfo, new_locname);
const WDAYS: usize = 0x28;
const WMONTHS: usize = 0x38;

// VS 2010 omits the two wide name buffers. The remaining members
// are the same contiguous 16-byte _Yarn objects in both layouts.
#[derive(Clone, Copy)]
struct InfoLayout {
    size: usize,
    old: usize,
    new: usize,
}

const CURRENT_INFO: InfoLayout = InfoLayout {
    size: size_of::<Locinfo>(),
    old: OLD_NAME,
    new: NEW_NAME,
};

impl InfoLayout {
    unsafe fn addcats(self, this: *mut u8, category: i32, name: *const c_char) -> *mut u8 {
        if this.is_null() {
            return null_mut();
        }
        if name.is_null() {
            super::xruntime_error(c"bad locale name".as_ptr());
            return null_mut();
        }
        let query = category == 0;
        let result = setlocale(LC_ALL, if query { null() } else { name.cast() });
        let display = if result.is_null() {
            c"*".as_ptr().cast()
        } else if query || *name == 0 {
            result.cast_const()
        } else {
            // Preserve names such as en-US that the runtime accepts but prints
            // in a different (legacy language_country.codepage) form.
            name.cast()
        };
        if yarn_char_set(this.add(self.new), display).is_null() {
            return null_mut();
        }
        this
    }

    unsafe fn construct(self, this: *mut u8, category: i32, name: *const c_char) -> *mut u8 {
        if this.is_null() {
            return null_mut();
        }
        if name.is_null() {
            super::xruntime_error(c"bad locale name".as_ptr());
            return null_mut();
        }
        ptr::write_bytes(this, 0, self.size);
        super::lockit_ctor(this.cast(), LOCK_LOCALE);
        let previous = setlocale(LC_ALL, null());
        if previous.is_null() || yarn_char_set(this.add(self.old), previous).is_null() {
            super::lockit_dtor(this.cast());
            return null_mut();
        }
        if self.addcats(this, category, name).is_null() {
            self.destroy(this);
            return null_mut();
        }
        this
    }

    unsafe fn destroy(self, this: *mut u8) {
        if this.is_null() {
            return;
        }
        let previous = yarn_data::<u8>(this.add(self.old));
        if !previous.is_null() {
            setlocale(LC_ALL, previous);
        }
        for off in (offset_of!(Locinfo, days)..self.size).step_by(16) {
            yarn_tidy(this.add(off));
        }
        if !previous.is_null() {
            super::lockit_dtor(this.cast());
        }
    }
}

pub(in crate::misc) unsafe extern "win64" fn locinfo_addcats(
    this: *mut u8,
    category: i32,
    name: *const c_char,
) -> *mut u8 {
    CURRENT_INFO.addcats(this, category, name)
}

pub(in crate::misc) unsafe extern "win64" fn locinfo_from_category(
    this: *mut u8,
    category: i32,
    name: *const c_char,
) -> *mut u8 {
    CURRENT_INFO.construct(this, category, name)
}

pub(in crate::misc) unsafe extern "win64" fn locinfo_from(
    this: *mut u8,
    name: *const c_char,
) -> *mut u8 {
    locinfo_from_category(this, 1, name)
}

pub(in crate::misc) unsafe extern "win64" fn locinfo_default(this: *mut u8) -> *mut u8 {
    locinfo_from(this, c"C".as_ptr())
}

pub(in crate::misc) unsafe extern "win64" fn locinfo_destroy(this: *mut u8) {
    CURRENT_INFO.destroy(this)
}

// Apply a named _Locinfo for exactly the duration of a facet snapshot.
// Restrict this to native constructors which cannot call guest virtuals.
pub(super) unsafe fn with_locinfo<R>(
    name: *const c_char,
    take: impl FnOnce(*const u8) -> R,
) -> Option<R> {
    let mut storage = std::mem::MaybeUninit::<Locinfo>::uninit();
    let info = locinfo_from(storage.as_mut_ptr().cast(), name);
    if info.is_null() {
        return None;
    }
    let result = take(info);
    locinfo_destroy(info);
    Some(result)
}

pub(in crate::misc) unsafe extern "win64" fn locinfo_getctype(
    _this: *const u8,
    out: *mut Ctypevec,
) -> *mut Ctypevec {
    mpw_getctype(out)
}

pub(in crate::misc) unsafe extern "win64" fn locinfo_dateorder(_this: *const u8) -> i32 {
    mpw_getdateorder()
}

// Wine locale.c returns the previous nonempty cache, or the C names
// when the first CRT allocation fails. These buffers are borrowed and
// must never become the owning pointer inside a _Yarn or basic_string.
const DEFAULT_DAYS: &[u8] =
    b":Sun:Sunday:Mon:Monday:Tue:Tuesday:Wed:Wednesday:Thu:Thursday:Fri:Friday:Sat:Saturday\0";
const DEFAULT_MONTHS: &[u8] =
    b":Jan:January:Feb:February:Mar:March:Apr:April:May:May:Jun:June:Jul:July\
                               :Aug:August:Sep:September:Oct:October:Nov:November:Dec:December\0";

const fn ascii_wide<const N: usize>(text: &[u8]) -> [u16; N] {
    let mut wide = [0; N];
    let mut i = 0;
    while i < N {
        wide[i] = text[i] as u16;
        i += 1;
    }
    wide
}

static DEFAULT_WDAYS: [u16; DEFAULT_DAYS.len()] = ascii_wide(DEFAULT_DAYS);
static DEFAULT_WMONTHS: [u16; DEFAULT_MONTHS.len()] = ascii_wide(DEFAULT_MONTHS);

unsafe fn cached_text<T: Copy + Default + Eq>(p: *const T, fallback: &'static [T]) -> *const T {
    if p.is_null() || read_unaligned(p) == T::default() {
        fallback.as_ptr()
    } else {
        p
    }
}

// The CRT returns individually allocated strings. Transfer those allocations
// directly to the _Yarn fields, which use the same Windows process heap.
unsafe fn time_text<T: Copy + Default + Eq + 'static>(
    this: *const u8,
    offset: usize,
    get: unsafe extern "win64" fn() -> *mut T,
    fallback: &'static [T],
) -> *const T {
    if this.is_null() {
        return null();
    }
    let dst = this.cast_mut().add(offset);
    let value = get();
    if !value.is_null() {
        replace_buffer(dst, value.cast());
    }
    cached_text(yarn_str(dst), fallback)
}

pub(in crate::misc) unsafe extern "win64" fn locinfo_days(this: *const u8) -> *const u8 {
    time_text(
        this,
        offset_of!(Locinfo, days),
        time::_Getdays,
        DEFAULT_DAYS,
    )
}

pub(in crate::misc) unsafe extern "win64" fn locinfo_months(this: *const u8) -> *const u8 {
    time_text(
        this,
        offset_of!(Locinfo, months),
        time::_Getmonths,
        DEFAULT_MONTHS,
    )
}

pub(super) unsafe fn locinfo_wdays(this: *const u8) -> *const u16 {
    time_text(this, WDAYS, time::_W_Getdays, &DEFAULT_WDAYS)
}

pub(super) unsafe fn locinfo_wmonths(this: *const u8) -> *const u16 {
    time_text(this, WMONTHS, time::_W_Getmonths, &DEFAULT_WMONTHS)
}

pub(in crate::misc) unsafe extern "win64" fn locinfo_tnames(
    _this: *const u8,
    out: *mut Timevec,
) -> *mut Timevec {
    if !out.is_null() {
        timevec_from(out, time::_Gettnames());
    }
    out
}

pub(in crate::misc) unsafe extern "win64" fn locinfo_wtnames(
    _this: *const u8,
    out: *mut Timevec,
) -> *mut Timevec {
    if !out.is_null() {
        timevec_from(out, time::_W_Gettnames());
    }
    out
}

// Keep the guest-visible ID counter and the guest-visible key in sync.
// The exported keys start at zero and are lazily numbered on first use.
macro_rules! locale_ids {
    ($($name:ident),* $(,)?) => {$(
        pub(in crate::misc) static $name: LocaleId = LocaleId(UnsafeCell::new([0, 0]));
    )*};
}

locale_ids!(
    ID_COLLATE_G,
    ID_COLLATE_W,
    ID_CTYPE_G,
    ID_MESSAGES_D,
    ID_MESSAGES_G,
    ID_MESSAGES_W,
    ID_MONEY_GET_D,
    ID_MONEY_GET_G,
    ID_MONEY_GET_W,
    ID_MONEY_PUT_D,
    ID_MONEY_PUT_G,
    ID_MONEY_PUT_W,
    ID_MONEYPUNCT_D,
    ID_MONEYPUNCT_G,
    ID_MONEYPUNCT_W,
    ID_MONEYPUNCT_INTL_D,
    ID_MONEYPUNCT_INTL_G,
    ID_MONEYPUNCT_INTL_W,
    ID_NUM_GET_D,
    ID_NUM_GET_G,
    ID_NUM_GET_W,
    ID_NUM_PUT_D,
    ID_NUM_PUT_G,
    ID_NUM_PUT_W,
    ID_NUMPUNCT_G,
    ID_TIME_GET_D,
    ID_TIME_GET_G,
    ID_TIME_GET_W,
    ID_TIME_PUT_G,
    ID_TIME_PUT_W,
);

struct LocaleLock;

impl LocaleLock {
    unsafe fn enter() -> Self {
        super::locks::lock(LOCK_LOCALE);
        Self
    }
}

impl Drop for LocaleLock {
    fn drop(&mut self) {
        unsafe { super::locks::unlock(LOCK_LOCALE) }
    }
}

pub(in crate::misc) unsafe extern "win64" fn id_from(dst: *mut usize, id: usize) -> *mut usize {
    if !dst.is_null() {
        write_unaligned(dst, id);
    }
    dst
}

pub(in crate::misc) unsafe extern "win64" fn id_default(dst: *mut usize) -> *mut usize {
    id_from(dst, 0)
}

pub(super) unsafe fn id_value(id: *mut usize) -> usize {
    if id.is_null() {
        return 0;
    }
    let _lock = LocaleLock::enter();
    let current = read_unaligned(id);
    if current != 0 {
        return current;
    }
    let next = LOCALE_ID_CNT
        .fetch_add(1, Ordering::Relaxed)
        .wrapping_add(1) as usize;
    write_unaligned(id, next);
    next
}

// Wine's _MSVCP_VER >= 110 order is deleting destructor, _Incref, _Decref.
pub(in crate::misc) static FACET_TABLE: super::rtti::Table<3, 1> = super::rtti::Table::new(
    &raw const FACET_TABLE,
    [b".?AVfacet@locale@std@@"],
    [
        Ptr(super::facet_deleting_dtor as *const ()),
        Ptr(facet_incref as *const ()),
        Ptr(facet_decref as *const ()),
    ],
);

macro_rules! locimp_table {
    ($name:ident) => {
        pub(in crate::misc) static $name: super::rtti::Table<3, 2> = super::rtti::Table::new(
            &raw const $name,
            [b".?AV_Locimp@locale@std@@", b".?AVfacet@locale@std@@"],
            [
                Ptr(locimp_deleting_dtor as *const ()),
                Ptr(facet_incref as *const ()),
                Ptr(facet_decref as *const ()),
            ],
        );
    };
}

locimp_table!(LOCIMP110);
locimp_table!(LOCIMP120);
locimp_table!(LOCIMP_TABLE);

pub(super) fn register_vtables() {
    collate::register_vtables();
    facet_base::register_vtables();
    numpunct::register_vtables();
    time_put::register_vtables();
    legacy::register_vtables();
    for table in [&LOCIMP110, &LOCIMP120, &LOCIMP_TABLE] {
        register_slots(&table.slots);
    }
    // The parent registers FACET_TABLE.
}

pub(in crate::misc) unsafe extern "win64" fn facet_default(this: *mut Facet) -> *mut Facet {
    facet_ctor(this, 0)
}

pub(in crate::misc) unsafe extern "win64" fn facet_getcat(
    _out: *mut *const Facet,
    _loc: *const [usize; 2],
) -> usize {
    // The base facet has no standard category and never creates a facet.
    usize::MAX
}

unsafe fn facet_slot(facet: *mut Facet, slot: usize) -> usize {
    let vptr: *const Ptr = read_field(facet, offset_of!(Facet, vtable));
    if vptr.is_null() {
        0
    } else {
        read_unaligned(vptr.add(slot)).0 as usize
    }
}

// Custom facets can override these virtuals. Do not retain a Rust lock
// across a guest call. The native fast paths also work before JIT setup.
unsafe fn retain_facet(facet: *mut Facet) {
    if facet.is_null() {
        return;
    }
    let retain = facet_slot(facet, 1);
    if retain == 0 || retain == facet_incref as *const () as usize {
        facet_incref(facet);
    } else {
        crate::call_guest8(retain, facet as u64, 0, 0, 0, 0, 0, 0, 0);
    }
}

unsafe fn release_facet(facet: *mut Facet) {
    if facet.is_null() {
        return;
    }
    let release = facet_slot(facet, 2);
    let delete = if release == 0 || release == facet_decref as *const () as usize {
        facet_decref(facet)
    } else {
        crate::call_guest8(release, facet as u64, 0, 0, 0, 0, 0, 0, 0) as *mut Facet
    };
    if !delete.is_null() {
        let dtor = facet_slot(delete, 0);
        if dtor == locimp_deleting_dtor as *const () as usize {
            locimp_deleting_dtor(delete.cast(), 1);
        } else if dtor == super::facet_deleting_dtor as *const () as usize {
            super::facet_deleting_dtor(delete, 1);
        } else if dtor != 0 {
            crate::call_guest8(dtor, delete as u64, 1, 0, 0, 0, 0, 0, 0);
        }
    }
}

const LOCIMP_NAME: usize = offset_of!(Locimp, name);
const FACETS: usize = offset_of!(Locimp, facetvec);
const COUNT: usize = offset_of!(Locimp, facetcount);
const MASK: usize = offset_of!(Locimp, catmask);
const TRANSPARENT: usize = offset_of!(Locimp, transparent);

unsafe fn init_locimp(this: *mut Locimp, transparent: u8, table: *const Ptr) {
    ptr::write_bytes(this.cast::<u8>(), 0, size_of::<Locimp>());
    facet_ctor(this.cast(), 1);
    write_field(this, offset_of!(Locimp, vtable), table);
    write_field(this, TRANSPARENT, transparent);
}

pub(in crate::misc) unsafe extern "win64" fn locimp_ctor(
    this: *mut Locimp,
    transparent: u8,
) -> *mut Locimp {
    runtime::ctor::<140>(this, transparent)
}

fn vector_size(count: usize) -> Option<usize> {
    count
        .checked_mul(size_of::<*mut Facet>())
        .filter(|&bytes| bytes <= isize::MAX as usize)
}

pub(in crate::misc) unsafe extern "win64" fn locimp_copy(
    this: *mut Locimp,
    src: *const Locimp,
) -> *mut Locimp {
    runtime::copy::<140>(this, src)
}

unsafe fn locimp_copy_with_table(
    this: *mut Locimp,
    src: *const Locimp,
    table: *const Ptr,
) -> *mut Locimp {
    if this.is_null() || src.is_null() {
        return null_mut();
    }
    if ptr::eq(this, src) {
        return this;
    }
    init_locimp(this, read_field(src, TRANSPARENT), table);
    write_field(this, MASK, read_field::<_, i32>(src, MASK));
    let count: usize = read_field(src, COUNT);
    let Some(bytes) = vector_size(count) else {
        return null_mut();
    };
    let source: *mut *mut Facet = read_field(src, FACETS);
    if count != 0 && source.is_null() {
        return null_mut();
    }
    let name = field_ptr::<_, u8>(this, LOCIMP_NAME);
    if yarn_char_copy(name, src.cast::<u8>().add(LOCIMP_NAME)).is_null() {
        return null_mut();
    }
    if count != 0 {
        let target = heap::malloc(bytes).cast::<*mut Facet>();
        if target.is_null() {
            yarn_tidy(name);
            return null_mut();
        }
        // Published locales are immutable. Copy the container separately
        // from its shared, reference-counted facet elements.
        ptr::copy_nonoverlapping(source.cast::<u8>(), target.cast::<u8>(), bytes);
        for i in 0..count {
            retain_facet(read_unaligned(target.add(i)));
        }
        write_field(this, FACETS, target);
        write_field(this, COUNT, count);
    }
    this
}

pub(in crate::misc) unsafe extern "win64" fn locimp_destroy(this: *mut Locimp) {
    if this.is_null() {
        return;
    }
    let facets: *mut *mut Facet = read_field(this, FACETS);
    let count: usize = read_field(this, COUNT);
    write_field(this, FACETS, null_mut::<*mut Facet>());
    write_field(this, COUNT, 0usize);
    facet_dtor(this.cast());
    if !facets.is_null() {
        for i in 0..count {
            release_facet(read_unaligned(facets.add(i)));
        }
        heap::free(facets.cast());
    }
    yarn_tidy(field_ptr(this, LOCIMP_NAME));
}

unsafe extern "win64" fn locimp_deleting_dtor(this: *mut Locimp, flags: u32) -> *mut Locimp {
    super::rtti::deleting_dtor(this, flags, |p| locimp_destroy(p))
}

pub(super) unsafe fn new_locimp(transparent: u8) -> *mut Locimp {
    runtime::fresh::<140>(transparent)
}

pub(super) unsafe fn clone_locimp(src: *const Locimp) -> *mut Locimp {
    runtime::clone_imp::<140>(src)
}

unsafe fn reserve_facets(this: *mut Locimp, id: usize) -> bool {
    if this.is_null() {
        return false;
    }
    let Some(capacity) = id.checked_add(1).map(|n| n.max(40)) else {
        return false;
    };
    let Some(bytes) = vector_size(capacity) else {
        return false;
    };
    {
        let _lock = LocaleLock::enter();
        let count: usize = read_field(this, COUNT);
        let vector: *mut *mut Facet = read_field(this, FACETS);
        if count != 0 && vector.is_null() {
            return false;
        }
        if id >= count {
            // Use the underlying CRT heap directly here. This cannot invoke
            // a guest new-handler while the locale lock is held.
            let next = crate::heap::realloc(vector.cast(), bytes, true, false).cast::<*mut Facet>();
            if next.is_null() {
                return false;
            }
            write_field(this, FACETS, next);
            write_field(this, COUNT, capacity);
        }
    }
    true
}

pub(super) unsafe fn add_facet(this: *mut Locimp, facet: *mut Facet, id: usize) -> bool {
    if !reserve_facets(this, id) {
        return false;
    }
    retain_facet(facet);
    let old = {
        let _lock = LocaleLock::enter();
        // A reentrant call may have grown the vector during _Incref.
        let vector: *mut *mut Facet = read_field(this, FACETS);
        if vector.is_null() || id >= read_field::<_, usize>(this, COUNT) {
            drop(_lock);
            release_facet(facet);
            return false;
        }
        let entry = vector.add(id);
        let old = read_unaligned(entry);
        write_unaligned(entry, facet);
        old
    };
    release_facet(old);
    true
}

// MSVC 14.x has an unused leading word, followed by a _Locimp pointer.
// _Clocptr names that pointer in the stable, process-lifetime classic locale.
type Locale = [usize; 2];

#[repr(C)]
pub(in crate::misc) struct ClassicLocale {
    unused: usize,
    pub(in crate::misc) imp: AtomicPtr<Locimp>,
}

impl ClassicLocale {
    const fn new() -> Self {
        Self {
            unused: 0,
            imp: AtomicPtr::new(null_mut()),
        }
    }
}

pub(in crate::misc) static CLASSIC: ClassicLocale = ClassicLocale::new();
const _: () = assert!(size_of::<ClassicLocale>() == size_of::<Locale>());

pub(super) unsafe fn current_global() -> *mut Locimp {
    runtime::get_global::<140>()
}

pub(in crate::misc) unsafe extern "win64" fn set_global(imp: *mut Locimp) {
    runtime::set_global::<140>(imp)
}

pub(super) unsafe fn init_global(retain: bool) -> *mut Locimp {
    runtime::init::<140>(u8::from(retain))
}

unsafe fn locale_imp(src: *const Locale) -> *mut Locimp {
    if src.is_null() {
        null_mut()
    } else {
        read_unaligned(src.cast::<*mut Locimp>().add(1))
    }
}

unsafe fn put_locale(dst: *mut Locale, imp: *mut Locimp) -> *mut Locale {
    write_unaligned(dst, [0, imp as usize]);
    dst
}

pub(super) unsafe fn locale_name(src: *const Locale) -> *const c_char {
    let imp = locale_imp(src);
    if imp.is_null() {
        c"C".as_ptr()
    } else {
        yarn_char_str(imp.cast::<u8>().add(LOCIMP_NAME)).cast()
    }
}

pub(in crate::misc) unsafe fn locale_ctor(dst: *mut Locale) -> *mut Locale {
    if dst.is_null() {
        return null_mut();
    }
    let imp = init_global(true);
    put_locale(dst, imp);
    if imp.is_null() {
        return null_mut();
    }
    dst
}

pub(in crate::misc) unsafe fn locale_copy_ctor(
    dst: *mut Locale,
    src: *const Locale,
) -> *mut Locale {
    if dst.is_null() || src.is_null() {
        return null_mut();
    }
    if ptr::eq(dst, src) {
        return dst;
    }
    let imp = locale_imp(src);
    facet_incref(imp.cast());
    put_locale(dst, imp)
}

pub(in crate::misc) unsafe fn locale_assign(dst: *mut Locale, src: *const Locale) -> *mut Locale {
    if dst.is_null() || src.is_null() {
        return null_mut();
    }
    let previous = locale_imp(dst);
    if previous != locale_imp(src) {
        locale_copy_ctor(dst, src);
        release_facet(previous.cast());
    }
    dst
}

pub(in crate::misc) unsafe fn locale_dtor(dst: *mut Locale) {
    if !dst.is_null() {
        let previous = locale_imp(dst);
        put_locale(dst, null_mut());
        release_facet(previous.cast());
    }
}

unsafe fn lookup_facet(imp: *const Locimp, id: usize) -> *mut Facet {
    if imp.is_null() || id >= read_field::<_, usize>(imp, COUNT) {
        return null_mut();
    }
    let vector: *mut *mut Facet = read_field(imp, FACETS);
    if vector.is_null() {
        null_mut()
    } else {
        read_unaligned(vector.add(id))
    }
}

pub(in crate::misc) unsafe fn locale_getfacet(src: *const Locale, id: usize) -> *mut Facet {
    let imp = locale_imp(src);
    if imp.is_null() {
        return null_mut();
    }
    let _lock = LocaleLock::enter();
    let own = lookup_facet(imp, id);
    if own.is_null() && read_field::<_, u8>(imp, TRANSPARENT) != 0 {
        return lookup_facet(runtime::fallback(imp), id);
    }
    own
}

pub(in crate::misc) unsafe extern "win64" fn locale_classic() -> *const Locale {
    if init_global(false).is_null() {
        return null();
    }
    ptr::addr_of!(CLASSIC).cast()
}

pub(in crate::misc) unsafe extern "win64" fn locale_empty(out: *mut Locale) -> *mut Locale {
    if out.is_null() || init_global(false).is_null() {
        return null_mut();
    }
    let imp = new_locimp(1);
    if imp.is_null() {
        return null_mut();
    }
    put_locale(out, imp)
}

pub(in crate::misc) unsafe extern "win64" fn locale_global(
    out: *mut Locale,
    src: *const Locale,
) -> *mut Locale {
    if out.is_null() {
        return null_mut();
    }
    let previous = runtime::replace14(locale_imp(src), ptr::eq(out, src));
    if previous.is_null() {
        return null_mut();
    }
    put_locale(out, previous)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::CStr;
    use std::mem::transmute;

    pub(super) const RUNTIMES: [&str; 2] = ["msvcp140.dll", "msvcp_win.dll"];

    pub(super) fn resolve(dll: &str, name: &str) -> *const () {
        let result = crate::lookup(dll, name).unwrap_or_else(|| panic!("{dll}!{name}"));
        // Data must have one shared address. Separate code generation
        // units can emit different valid copies of a function body.
        if name.starts_with("??_7") || name.starts_with("?id@") || name.starts_with("?_Clocptr@") {
            assert_eq!(crate::lookup(RUNTIMES[0], name), Some(result), "{name}");
        }
        result
    }

    #[repr(align(8))]
    pub(super) struct Storage<const N: usize>([u8; N]);

    impl<const N: usize> Storage<N> {
        pub(super) fn new() -> Self {
            Self([0xa5; N])
        }

        pub(super) fn guest<T>(&mut self) -> *mut T {
            assert!(N >= size_of::<T>() + 2);
            self.0.as_mut_ptr().wrapping_add(1).cast()
        }

        pub(super) fn check(&self) {
            assert_eq!((self.0[0], self.0[N - 1]), (0xa5, 0xa5));
        }
    }

    #[test]
    fn modern_basic_string_borrows_inline_and_assigns_overlapping_unaligned_ranges() {
        unsafe {
            let mut storage = Storage::<34>::new();
            let dst = storage.guest::<BasicString>();
            let small = [0x03b1u16, 0, 0x03b2, 0x03b3];
            assert_eq!(
                BasicString::construct(dst, small.as_ptr(), small.len(), true),
                dst
            );
            let (inline, len) = BasicString::borrow::<u16>(dst).unwrap();
            assert_eq!(inline, dst.cast::<u16>());
            assert_eq!(len, 4);
            assert_eq!(BasicString::assign(dst, inline.add(1), 3, true), dst);
            assert_eq!(
                read_unaligned(inline.cast::<[u16; 4]>()),
                [0, 0x03b2, 0x03b3, 0]
            );
            let units: Vec<u16> = (0..4096).collect();
            assert_eq!(BasicString::assign(dst, units.as_ptr(), 40, true), dst);
            let (buffer, len) = BasicString::borrow::<u16>(dst).unwrap();
            assert_eq!(len, 40);
            assert_eq!(BasicString::assign(dst, buffer.add(1), 35, true), dst);
            assert_eq!(BasicString::borrow::<u16>(dst), Some((buffer, 35)));
            assert_eq!(read_unaligned(buffer.add(34)), 35);
            assert!(BasicString::assign(dst, units.as_ptr(), usize::MAX, true).is_null());
            assert_eq!(BasicString::borrow::<u16>(dst), Some((buffer, 35)));
            assert_eq!(BasicString::assign(dst, units.as_ptr(), 48, true), dst);
            assert_eq!(read_field::<_, usize>(dst, 24), 70);
            assert_eq!(
                BasicString::assign(dst, units.as_ptr(), units.len(), true),
                dst
            );
            let (large, len) = BasicString::borrow::<u16>(dst).unwrap();
            assert_eq!(large as usize % 32, 0);
            assert_eq!(len, units.len());
            assert_eq!(read_unaligned(dst).into_units::<u16>(), Some(units));
            assert_eq!(BasicString::construct(dst, b"qq".as_ptr(), 2, true), dst);
            assert!(BasicString::assign::<u8>(dst, null(), 1, true).is_null());
            write_field(dst, offset_of!(BasicString, len), 16usize);
            assert!(BasicString::borrow::<u8>(dst).is_none());
            assert!(BasicString::assign::<u8>(dst, null(), 0, true).is_null());
            storage.check();
        }
    }

    #[test]
    fn live_string_rejects_unreadable_object_and_external_buffer() {
        unsafe {
            let invalid = std::ptr::dangling_mut::<BasicString>();
            assert!(BasicString::borrow::<u8>(invalid).is_none());
            assert!(BasicString::assign(invalid, b"x".as_ptr(), 1, true).is_null());
            let mut storage = Storage::<34>::new();
            let object = storage.guest::<BasicString>();
            write_unaligned(object, BasicString::default());
            write_field(object, offset_of!(BasicString, capacity), 31usize);
            write_field(
                object,
                offset_of!(BasicString, buf),
                std::ptr::dangling::<u8>(),
            );
            assert!(BasicString::borrow::<u8>(object).is_none());
            assert!(BasicString::assign(object, b"x".as_ptr(), 1, true).is_null());
            assert_eq!(
                read_field::<_, usize>(object, offset_of!(BasicString, len)),
                0
            );
            storage.check();
        }
    }

    #[test]
    fn live_string_rejects_overstated_heap_capacity_before_reading_or_assigning() {
        unsafe {
            let mut storage = Storage::<34>::new();
            let object = storage.guest::<BasicString>();
            for (length, aligned) in [(32usize, true), (4096, false), (4096, true)] {
                let source = vec![b'x'; length];
                assert_eq!(
                    BasicString::construct(object, source.as_ptr(), source.len(), aligned),
                    object
                );
                let (data, len) = BasicString::borrow::<u8>(object).unwrap();
                assert_eq!(len, length);
                let original: usize = read_field(object, offset_of!(BasicString, capacity));
                write_field(object, offset_of!(BasicString, capacity), original + 64);
                assert!(BasicString::borrow::<u8>(object).is_none());
                assert!(BasicString::assign(object, b"a".as_ptr(), 1, aligned).is_null());
                assert_eq!(read_unaligned(data), b'x');
                assert_eq!(
                    read_field::<_, usize>(object, offset_of!(BasicString, len)),
                    length
                );
                write_field(object, offset_of!(BasicString, capacity), original);
                assert_eq!(read_unaligned(object).into_units::<u8>(), Some(source));
                storage.check();
            }
        }
    }

    #[test]
    fn yarn_distinguishes_unset_and_allocated_empty_and_owns_copies() {
        for dll in RUNTIMES {
            let resolve = |name: &str| resolve(dll, name);
            unsafe {
                let ctor: unsafe extern "win64" fn(*mut u8) -> *mut u8 =
                    transmute(resolve("??0?$_Yarn@D@std@@QEAA@XZ"));
                let copy: unsafe extern "win64" fn(*mut u8, *const u8) -> *mut u8 =
                    transmute(resolve("??0?$_Yarn@D@std@@QEAA@AEBV01@@Z"));
                let text: unsafe extern "win64" fn(*const u8) -> *const u8 =
                    transmute(resolve("?_C_str@?$_Yarn@D@std@@QEBAPEBDXZ"));
                let empty: unsafe extern "win64" fn(*const u8) -> u8 =
                    transmute(resolve("?empty@?$_Yarn@D@std@@QEBA_NXZ"));
                let tidy: unsafe extern "win64" fn(*mut u8) =
                    transmute(resolve("?_Tidy@?$_Yarn@D@std@@AEAAXXZ"));
                let mut a = Storage::<18>::new();
                let mut b = Storage::<18>::new();
                let p = a.guest();
                let q = b.guest();
                assert_eq!(ctor(p), p);
                assert_eq!(empty(p), 1);
                assert_eq!(text(p), p.add(8));
                assert_eq!(*text(p), 0);
                assert_eq!(yarn_char_set(p, c"".as_ptr().cast()), p);
                assert_eq!(empty(p), 0);
                assert_ne!(text(p), p.add(8));
                yarn_char_set(p, c"prefix".as_ptr().cast());
                assert_eq!(copy(q, p), q);
                assert_ne!(text(p), text(q));
                assert_eq!(yarn_char_set(q, text(q).add(3)), q);
                assert_eq!(CStr::from_ptr(text(q).cast()), c"fix");
                assert_eq!(CStr::from_ptr(text(p).cast()), c"prefix");
                assert_eq!(yarn_char_assign(p, p), p);
                assert!(yarn_char_assign(p, null()).is_null());
                assert_eq!(yarn_char_assign(p, q), p);
                tidy(q);
                assert_eq!(empty(q), 1);
                assert_eq!(CStr::from_ptr(text(p).cast()), c"fix");
                tidy(p);
                assert!(ctor(null_mut()).is_null());
                a.check();
                b.check();
            }
        }
    }

    #[test]
    fn yarn_wchar_and_unsigned_short_copy_unaligned_code_units() {
        for dll in RUNTIMES {
            let resolve = |name: &str| resolve(dll, name);
            unsafe {
                let from: unsafe extern "win64" fn(*mut u8, *const u16) -> *mut u8 =
                    transmute(resolve("??0?$_Yarn@_W@std@@QEAA@PEB_W@Z"));
                let copy: unsafe extern "win64" fn(*mut u8, *const u8) -> *mut u8 =
                    transmute(resolve("??0?$_Yarn@G@std@@QEAA@AEBV01@@Z"));
                let text: unsafe extern "win64" fn(*const u8) -> *const u16 =
                    transmute(resolve("?c_str@?$_Yarn@G@std@@QEBAPEBGXZ"));
                let set: unsafe extern "win64" fn(*mut u8, *const u16) -> *mut u8 =
                    transmute(resolve("??4?$_Yarn@_W@std@@QEAAAEAV01@PEB_W@Z"));
                let mut raw = Storage::<10>::new();
                let mut one = Storage::<18>::new();
                let mut two = Storage::<18>::new();
                let units = raw.guest::<u16>();
                let input = [0x03c0, 0xd834, 0xdd1e, 0];
                for (i, unit) in input.into_iter().enumerate() {
                    write_unaligned(units.add(i), unit);
                }
                let a = one.guest();
                let b = two.guest();
                assert_eq!(from(a, units), a);
                assert_eq!(copy(b, a), b);
                assert_ne!(text(a), text(b));
                assert_eq!(set(a, null()), a);
                assert_eq!(text(a), a.add(INLINE).cast());
                assert_eq!(read_unaligned(text(a)), 0);
                assert_eq!(read_unaligned(text(b).cast::<[u16; 4]>()), input);
                yarn_tidy(a);
                yarn_tidy(b);
                raw.check();
                one.check();
                two.check();
            }
        }
    }

    #[test]
    fn timevec_copy_and_assignment_transfer_single_ownership() {
        for dll in RUNTIMES {
            let resolve = |name: &str| resolve(dll, name);
            unsafe {
                let from: unsafe extern "win64" fn(*mut Timevec, Timevec) -> *mut Timevec =
                    transmute(resolve("??0_Timevec@std@@QEAA@PEAX@Z"));
                let copy: unsafe extern "win64" fn(*mut Timevec, *mut Timevec) -> *mut Timevec =
                    transmute(resolve("??0_Timevec@std@@QEAA@AEBV01@@Z"));
                let assign: unsafe extern "win64" fn(*mut Timevec, *mut Timevec) -> *mut Timevec =
                    transmute(resolve("??4_Timevec@std@@QEAAAEAV01@AEBV01@@Z"));
                let get: unsafe extern "win64" fn(*const Timevec) -> Timevec =
                    transmute(resolve("?_Getptr@_Timevec@std@@QEBAPEAXXZ"));
                let destroy: unsafe extern "win64" fn(*mut Timevec) =
                    transmute(resolve("??1_Timevec@std@@QEAA@XZ"));
                let mut one = Storage::<10>::new();
                let mut two = Storage::<10>::new();
                let a = one.guest();
                let b = two.guest();
                let allocation = heap::malloc(8);
                assert!(!allocation.is_null());
                assert_eq!(from(a, allocation), a);
                assert!(copy(null_mut(), a).is_null());
                assert_eq!(get(a), allocation);
                assert_eq!(copy(b, a), b);
                assert!(get(a).is_null());
                assert_eq!(get(b), allocation);
                from(a, heap::malloc(16));
                assert_eq!(assign(a, b), a);
                assert_eq!(assign(a, a), a);
                assert_eq!(get(a), allocation);
                assert!(get(b).is_null());
                destroy(b);
                destroy(a);
                assert!(get(a).is_null());
                one.check();
                two.check();
            }
        }
    }

    #[test]
    fn failed_time_name_allocation_preserves_owned_cache_or_borrows_c_names() {
        unsafe extern "win64" fn failed<T>() -> *mut T {
            null_mut()
        }
        unsafe {
            let mut storage = Storage::<106>::new();
            let info = storage.guest::<u8>();
            assert_eq!(locinfo_default(info), info);
            let days = offset_of!(Locinfo, days);
            let months = offset_of!(Locinfo, months);
            for (off, fallback) in [(days, DEFAULT_DAYS), (months, DEFAULT_MONTHS)] {
                let first = time_text(info, off, failed, fallback);
                assert!(yarn_data::<u8>(info.add(off)).is_null());
                assert_eq!(CStr::from_ptr(first.cast()).to_bytes_with_nul(), fallback);
                let stored = time_text(
                    info,
                    off,
                    if off == days {
                        time::_Getdays
                    } else {
                        time::_Getmonths
                    },
                    fallback,
                );
                assert_ne!(stored, first);
                assert_eq!(CStr::from_ptr(stored.cast()).to_bytes_with_nul(), fallback);
                assert_eq!(time_text(info, off, failed, fallback), stored);
            }
            for (off, fallback) in [
                (WDAYS, DEFAULT_WDAYS.as_slice()),
                (WMONTHS, DEFAULT_WMONTHS.as_slice()),
            ] {
                let first = time_text(info, off, failed, fallback);
                assert!(yarn_data::<u16>(info.add(off)).is_null());
                assert_eq!(first, fallback.as_ptr());
                let stored = time_text(
                    info,
                    off,
                    if off == WDAYS {
                        time::_W_Getdays
                    } else {
                        time::_W_Getmonths
                    },
                    fallback,
                );
                assert_ne!(stored, first);
                for (i, &unit) in fallback.iter().enumerate() {
                    assert_eq!(read_unaligned(stored.add(i)), unit);
                }
                assert_eq!(time_text(info, off, failed, fallback), stored);
            }
            locinfo_destroy(info);
            storage.check();
        }
    }

    #[test]
    fn locinfo_scopes_crt_categories_and_returns_owning_time_snapshots() {
        for dll in RUNTIMES {
            let resolve = |name: &str| resolve(dll, name);
            unsafe {
                let make: unsafe extern "win64" fn(*mut u8) -> *mut u8 =
                    transmute(resolve("??_F_Locinfo@std@@QEAAXXZ"));
                let change: unsafe extern "win64" fn(*mut u8, i32, *const c_char) -> *mut u8 =
                    transmute(resolve("?_Addcats@_Locinfo@std@@QEAAAEAV12@HPEBD@Z"));
                let destroy: unsafe extern "win64" fn(*mut u8) =
                    transmute(resolve("?_Locinfo_dtor@_Locinfo@std@@SAXPEAV12@@Z"));
                let days: unsafe extern "win64" fn(*const u8) -> *const u8 =
                    transmute(resolve("?_Getdays@_Locinfo@std@@QEBAPEBDXZ"));
                let months: unsafe extern "win64" fn(*const u8) -> *const u8 =
                    transmute(resolve("?_Getmonths@_Locinfo@std@@QEBAPEBDXZ"));
                let snap: unsafe extern "win64" fn(*const u8, *mut Timevec) -> *mut Timevec =
                    transmute(resolve("?_Gettnames@_Locinfo@std@@QEBA?AV_Timevec@2@XZ"));
                let mut outer = Storage::<106>::new();
                let mut inner = Storage::<106>::new();
                let mut raw = Storage::<10>::new();
                let previous = CStr::from_ptr(setlocale(LC_ALL, null()).cast()).to_owned();
                let a = outer.guest();
                let b = inner.guest();
                let out = raw.guest();
                assert_eq!(make(a), a);
                let day_text = CStr::from_ptr(days(a).cast()).to_bytes();
                let month_text = CStr::from_ptr(months(a).cast()).to_bytes();
                assert_eq!(day_text,b":Sun:Sunday:Mon:Monday:Tue:Tuesday:Wed:Wednesday:Thu:Thursday:Fri:Friday:Sat:Saturday");
                assert_eq!(month_text.iter().filter(|&&c| c == b':').count(), 24);
                assert!(month_text.ends_with(b":Dec:December"));
                assert_eq!(
                    read_unaligned(locinfo_wdays(a).add(day_text.len() - 1)),
                    b'y' as u16
                );
                assert_eq!(
                    read_unaligned(locinfo_wmonths(a).add(month_text.len() - 1)),
                    b'r' as u16
                );
                assert_eq!(snap(a, out), out);
                assert!(!timevec_get(out).is_null());
                assert!(snap(a, null_mut()).is_null());
                assert_eq!(locinfo_from(b, c"de-DE".as_ptr()), b);
                assert_eq!(crate::ucrt::locale::___lc_codepage_func(), 1252);
                assert_eq!(change(b, 1, c"not_a_real_locale_xyz".as_ptr()), b);
                assert_eq!(CStr::from_ptr(super::super::locinfo_getname(b)), c"*");
                assert_eq!(crate::ucrt::locale::___lc_codepage_func(), 1252);
                destroy(b);
                assert_eq!(crate::ucrt::locale::___lc_codepage_func(), 0);
                destroy(a);
                assert_eq!(
                    CStr::from_ptr(setlocale(LC_ALL, null()).cast()),
                    previous.as_c_str()
                );
                let sunday = read_unaligned(timevec_get(out).cast::<*const c_char>());
                assert_eq!(CStr::from_ptr(sunday), c"Sun");
                timevec_dtor(out);
                outer.check();
                inner.check();
                raw.check();
            }
        }
    }

    #[test]
    fn locale_ids_preserve_size_t_and_share_one_counter_across_both_dlls() {
        for dll in RUNTIMES {
            let resolve = |name: &str| resolve(dll, name);
            unsafe {
                let from: unsafe extern "win64" fn(*mut usize, usize) -> *mut usize =
                    transmute(resolve("??0id@locale@std@@QEAA@_K@Z"));
                let reset: unsafe extern "win64" fn(*mut usize) -> *mut usize =
                    transmute(resolve("??_Fid@locale@std@@QEAAXXZ"));
                let mut local = Storage::<10>::new();
                let id = local.guest();
                assert_eq!(from(id, 0x1_0000_0002), id);
                assert_eq!(id_value(id), 0x1_0000_0002);
                assert_eq!(reset(id), id);
                assert_eq!(read_unaligned(id), 0);
                let generated = id_value(id);
                assert_ne!(generated, 0);
                assert_eq!(generated, id_value(id));
                assert!(from(null_mut(), 12).is_null());
                let wide = resolve("?id@?$collate@_W@std@@2V0locale@2@A");
                let short = resolve("?id@?$collate@G@std@@2V0locale@2@A");
                let numeric = resolve("?id@?$numpunct@G@std@@2V0locale@2@A");
                assert_ne!(wide, short);
                assert_ne!(short, numeric);
                assert_ne!(wide, numeric);
                local.check();
            }
        }
    }

    #[test]
    fn base_facet_category_and_zero_refcount_match_msvc() {
        for dll in RUNTIMES {
            let resolve = |name: &str| resolve(dll, name);
            unsafe {
                let make: unsafe extern "win64" fn(*mut Facet) -> *mut Facet =
                    transmute(resolve("??_Ffacet@locale@std@@QEAAXXZ"));
                let cat: unsafe extern "win64" fn(*mut *const Facet, *const Locale) -> usize =
                    transmute(resolve(
                        "?_Getcat@facet@locale@std@@SA_KPEAPEBV123@PEBV23@@Z",
                    ));
                let mut raw = Storage::<18>::new();
                let mut out = Storage::<10>::new();
                let facet = raw.guest();
                let slot = out.guest();
                assert_eq!(make(facet), facet);
                let vtable: *const Ptr = read_field(facet, 0);
                assert_eq!(vtable.cast::<()>(), resolve("??_7facet@locale@std@@6B@"));
                write_unaligned(slot, facet.cast_const());
                assert_eq!(cat(slot, null()), usize::MAX);
                assert_eq!(read_unaligned(slot), facet);
                assert_eq!(facet_decref(facet), facet);
                assert_eq!(read_field::<_, u32>(facet, 8), 0);
                facet_incref(facet);
                assert_eq!(read_field::<_, u32>(facet, 8), 1);
                assert_eq!(facet_decref(facet), facet);
                facet_dtor(facet);
                raw.check();
                out.check();
            }
        }
    }

    #[test]
    fn locimp_copies_name_and_vector_but_retains_individual_facets() {
        for dll in RUNTIMES {
            let resolve = |name: &str| resolve(dll, name);
            unsafe {
                let make: unsafe extern "win64" fn(*mut Locimp, u8) -> *mut Locimp =
                    transmute(resolve("??0_Locimp@locale@std@@AEAA@_N@Z"));
                let copy: unsafe extern "win64" fn(*mut Locimp, *const Locimp) -> *mut Locimp =
                    transmute(resolve("??0_Locimp@locale@std@@AEAA@AEBV012@@Z"));
                let destroy: unsafe extern "win64" fn(*mut Locimp) =
                    transmute(resolve("?_Locimp_dtor@_Locimp@locale@std@@CAXPEAV123@@Z"));
                let mut source = Storage::<58>::new();
                let mut target = Storage::<58>::new();
                let mut facet_raw = Storage::<18>::new();
                let a = source.guest();
                let b = target.guest();
                let f = facet_raw.guest();
                assert_eq!(make(a, 1), a);
                let vtable: *const Ptr = read_field(a, 0);
                assert_eq!(vtable.cast::<()>(), resolve("??_7_Locimp@locale@std@@6B@"));
                let first_name: *mut c_char = read_field(a, LOCIMP_NAME);
                assert_eq!(CStr::from_ptr(first_name), c"*");
                assert_eq!(read_field::<_, i32>(a, MASK), 0);
                write_field(a, MASK, 0x19i32);
                facet_ctor(f, 1);
                assert!(add_facet(a, f, 9));
                assert_eq!(read_field::<_, usize>(a, COUNT), 40);
                assert_eq!(read_field::<_, u32>(f, 8), 2);
                assert!(!add_facet(a, f, usize::MAX));
                assert_eq!(read_field::<_, u32>(f, 8), 2);
                assert!(add_facet(a, null_mut(), 41));
                assert_eq!(read_field::<_, usize>(a, COUNT), 42);
                assert_eq!(copy(b, a), b);
                assert_ne!(read_field::<_, *mut c_char>(b, LOCIMP_NAME), first_name);
                assert_ne!(
                    read_field::<_, usize>(a, FACETS),
                    read_field::<_, usize>(b, FACETS)
                );
                assert_eq!(read_field::<_, u32>(f, 8), 3);
                assert_eq!(read_field::<_, i32>(b, MASK), 0x19);
                assert_eq!(read_field::<_, u8>(b, TRANSPARENT), 1);
                assert!(add_facet(a, null_mut(), 9));
                assert!(lookup_facet(a, 9).is_null());
                assert_eq!(read_field::<_, u32>(f, 8), 2);
                destroy(a);
                assert_eq!(lookup_facet(b, 9), f);
                assert_eq!(CStr::from_ptr(read_field(b, LOCIMP_NAME)), c"*");
                destroy(b);
                assert_eq!(read_field::<_, u32>(f, 8), 1);
                assert!(copy(b, null()).is_null());
                assert!(make(null_mut(), 0).is_null());
                facet_dtor(f);
                source.check();
                target.check();
                facet_raw.check();
            }
        }
    }

    #[test]
    fn global_swap_transfers_old_reference_and_empty_inherits_supplied_facet() {
        for dll in RUNTIMES {
            let resolve = |name: &str| resolve(dll, name);
            unsafe {
                let classic: unsafe extern "win64" fn() -> *const Locale =
                    transmute(resolve("?classic@locale@std@@SAAEBV12@XZ"));
                let empty: unsafe extern "win64" fn(*mut Locale) -> *mut Locale =
                    transmute(resolve("?empty@locale@std@@SA?AV12@XZ"));
                let global: unsafe extern "win64" fn(*mut Locale, *const Locale) -> *mut Locale =
                    transmute(resolve("?global@locale@std@@SA?AV12@AEBV12@@Z"));
                let set: unsafe extern "win64" fn(*mut Locimp) =
                    transmute(resolve("?_Setgloballocale@locale@std@@CAXPEAX@Z"));
                let initial = current_global();
                assert!(!initial.is_null());
                let classic_locale = classic();
                assert_eq!(CStr::from_ptr(locale_name(classic_locale)), c"C");
                let classic_pointer =
                    resolve("?_Clocptr@_Locimp@locale@std@@0PEAV123@EA").cast::<*mut Locimp>();
                assert_eq!(read_unaligned(classic_pointer), locale_imp(classic_locale));
                let mut raw = Storage::<18>::new();
                let mut saved_raw = Storage::<18>::new();
                let mut transparent_raw = Storage::<18>::new();
                let mut object = Storage::<18>::new();
                let replacement = raw.guest();
                let saved = saved_raw.guest();
                let transparent = transparent_raw.guest();
                let facet = object.guest();
                let imp = new_locimp(0);
                assert!(!imp.is_null());
                put_locale(replacement, imp);
                facet_ctor(facet, 1);
                assert!(add_facet(imp, facet, 3));
                assert_eq!(empty(transparent), transparent);
                assert!(global(null_mut(), replacement).is_null());
                assert_eq!(global(saved, replacement), saved);
                assert_eq!(current_global(), imp);
                assert_eq!(locale_imp(saved), initial);
                assert_eq!(classic(), classic_locale);
                assert_eq!(locale_getfacet(transparent, 3), facet);
                let mut owned = [0; 2];
                let mut copied = [0; 2];
                locale_ctor(&mut owned);
                locale_copy_ctor(&mut copied, &owned);
                assert_eq!(read_field::<_, u32>(imp, 8), 4);
                locale_assign(&mut copied, saved);
                assert_eq!(read_field::<_, u32>(imp, 8), 3);
                locale_dtor(&mut copied);
                locale_dtor(&mut owned);
                assert_eq!(read_field::<_, u32>(imp, 8), 2);
                let mut result = [0; 2];
                global(&mut result, saved);
                assert_eq!(current_global(), initial);
                assert_eq!(locale_imp(&result), imp);
                locale_dtor(&mut result);
                locale_dtor(saved);
                locale_dtor(transparent);
                locale_dtor(replacement);
                assert_eq!(read_field::<_, u32>(facet, 8), 1);
                facet_dtor(facet);
                set(null_mut());
                let cleared = current_global();
                set(initial);
                assert!(cleared.is_null());
                assert_eq!(current_global(), initial);
                raw.check();
                saved_raw.check();
                transparent_raw.check();
                object.check();
            }
        }
    }
}
