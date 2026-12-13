// SPDX-License-Identifier: LGPL-2.1-or-later
// Adapted from Wine 12.0-rc2 dlls/msvcp90/{msvcp90.h,locale.c},
// copyright 2010 Piotr Caban for CodeWeavers.

//! VS 2012 and 2013 store only a _Locimp pointer in std::locale. They
//! share the 14.x _Locimp layout and virtual refcount operations. Keep the
//! extra word of a 14.x locale in temporary host storage, never in an
//! older caller's eight-byte object.

pub(in crate::misc) mod info;
pub(in crate::misc) mod old;
pub(in crate::misc) mod string;
pub(in crate::misc) use super::runtime::locale_ctor_for;
pub(in crate::misc) use old::Old;

use super::{facet_incref, release_facet, Facet, Locale};
use std::ptr::{self, null, null_mut, read_unaligned, write_unaligned};

/// A borrowed view, valid only as long as the source object.
pub(in crate::misc) unsafe fn as_140(src: *const usize) -> Locale {
    [
        0,
        if src.is_null() {
            0
        } else {
            read_unaligned(src)
        },
    ]
}

pub(in crate::misc) unsafe fn locale_copy_ctor(dst: *mut usize, src: *const usize) -> *mut usize {
    if dst.is_null() || src.is_null() {
        return null_mut();
    }
    if !ptr::eq(dst, src) {
        let imp = read_unaligned(src);
        facet_incref(imp as *mut Facet);
        write_unaligned(dst, imp);
    }
    dst
}

pub(in crate::misc) unsafe fn locale_assign(dst: *mut usize, src: *const usize) -> *mut usize {
    if dst.is_null() || src.is_null() {
        return null_mut();
    }
    let old = read_unaligned(dst);
    if old != read_unaligned(src) {
        locale_copy_ctor(dst, src);
        release_facet(old as *mut Facet);
    }
    dst
}

pub(in crate::misc) unsafe fn locale_dtor(dst: *mut usize) {
    if !dst.is_null() {
        let old = read_unaligned(dst);
        write_unaligned(dst, 0);
        release_facet(old as *mut Facet);
    }
}

pub(in crate::misc) unsafe fn locale_getfacet(src: *const usize, id: usize) -> *mut Facet {
    super::locale_getfacet(&as_140(src), id)
}

// In VS 2010 _Locinfo contains the 4-byte _Lockit and four pointer-aligned
// _Yarn<char> objects. Its day and month offsets still match later versions.
use std::ffi::c_char;

const INFO100: super::InfoLayout = super::InfoLayout {
    size: 0x48,
    old: 0x28,
    new: 0x38,
};

pub(super) unsafe fn bad_name(version: u32) -> ! {
    crate::misc::msvcp140::legacy::exceptions::throw_runtime_error(
        version,
        c"bad locale name".as_ptr(),
    )
}

pub(in crate::misc) unsafe extern "win64" fn info_from<const V: u32>(
    dst: *mut u8,
    cat: i32,
    name: *const c_char,
) -> *mut u8 {
    if !dst.is_null() && name.is_null() {
        bad_name(V);
    }
    super::locinfo_from_category(dst, cat, name)
}

pub(in crate::misc) unsafe extern "win64" fn info_name<const V: u32>(
    dst: *mut u8,
    name: *const c_char,
) -> *mut u8 {
    info_from::<V>(dst, 1, name)
}

pub(in crate::misc) unsafe extern "win64" fn info_addcats<const V: u32>(
    dst: *mut u8,
    cat: i32,
    name: *const c_char,
) -> *mut u8 {
    if !dst.is_null() && name.is_null() {
        bad_name(V);
    }
    super::locinfo_addcats(dst, cat, name)
}

pub(in crate::misc) unsafe extern "win64" fn info100_default(dst: *mut u8) -> *mut u8 {
    INFO100.construct(dst, 1, c"C".as_ptr())
}

pub(in crate::misc) unsafe extern "win64" fn info100_name(
    dst: *mut u8,
    name: *const c_char,
) -> *mut u8 {
    info100_from(dst, 1, name)
}

pub(in crate::misc) unsafe extern "win64" fn info100_from(
    dst: *mut u8,
    cat: i32,
    name: *const c_char,
) -> *mut u8 {
    if !dst.is_null() && name.is_null() {
        bad_name(100);
    }
    INFO100.construct(dst, cat, name)
}

pub(in crate::misc) unsafe extern "win64" fn info100_addcats(
    dst: *mut u8,
    cat: i32,
    name: *const c_char,
) -> *mut u8 {
    if !dst.is_null() && name.is_null() {
        bad_name(100);
    }
    INFO100.addcats(dst, cat, name)
}

pub(in crate::misc) unsafe extern "win64" fn info100_getname(src: *const u8) -> *const c_char {
    if src.is_null() {
        null()
    } else {
        super::yarn_char_str(src.add(INFO100.new)).cast()
    }
}

pub(in crate::misc) unsafe extern "win64" fn info100_destroy(dst: *mut u8) {
    INFO100.destroy(dst)
}

// Before VS 2012 the CRT locale vectors carry an LCID instead of a
// UTF-16 name. _Getcoll and _Getcvt return a packed pair in RAX. Even
// for this eight-byte pair, nonstatic C++ member returns use (this, out).
#[repr(C)]
pub(in crate::misc) struct Ctype100 {
    pub(in crate::misc) handle: u32,
    pub(in crate::misc) page: u32,
    pub(in crate::misc) table: *mut i16,
    pub(in crate::misc) delfl: i32,
    pub(in crate::misc) padding: u32,
}

const _: () = assert!(std::mem::size_of::<Ctype100>() == 24);

unsafe fn lcid(category: usize) -> u32 {
    use std::sync::atomic::{AtomicU32, Ordering};
    // The builtin CRT publishes this process-owned array with atomic stores.
    let handles = crate::msvcrt::locale::___lc_handle_func().cast::<AtomicU32>();
    (&*handles.add(category)).load(Ordering::Acquire)
}

pub(in crate::misc) unsafe extern "win64" fn getcoll100() -> u64 {
    let page = crate::ucrt::locale::___lc_collate_cp_func();
    u64::from(lcid(1)) | (u64::from(page) << 32)
}

pub(in crate::misc) unsafe extern "win64" fn cvtvec() -> u64 {
    let page = crate::ucrt::locale::___lc_codepage_func();
    u64::from(lcid(2)) | (u64::from(page) << 32)
}

// VC10 and earlier widen exactly one byte, not an entire multibyte
// sequence. An incomplete lead byte maps to NUL (Wine mb_to_wc).
pub(super) unsafe fn widen_byte(byte: u8, cvt: *const u64) -> u16 {
    let mut unit = 0;
    let mut state = 0;
    if super::super::codecvt::legacy::mbrtowc_100(&mut unit, &byte, 1, &mut state, cvt) == 1 {
        unit
    } else {
        0
    }
}

pub(in crate::misc) unsafe extern "win64" fn getctype100(out: *mut Ctype100) -> *mut Ctype100 {
    if out.is_null() {
        return null_mut();
    }
    let table = crate::ucrt::heap::malloc(512).cast::<i16>();
    if table.is_null() {
        return null_mut();
    }
    ptr::copy_nonoverlapping(
        crate::ucrt::string::__pctype_func().cast::<u8>(),
        table.cast(),
        512,
    );
    write_unaligned(
        out,
        Ctype100 {
            // Wine's _Getctype uses LC_COLLATE for the handle and LC_CTYPE
            // for the code page and classification table.
            handle: lcid(1),
            page: crate::ucrt::locale::___lc_codepage_func(),
            table,
            delfl: 1,
            padding: 0,
        },
    );
    out
}

// The _Timevec is one pointer for all versions. Its owned __lc_time_data
// differs: VC8/9 place narrow text at +356, VC6 (MSVCRT) and VC10 keep
// wide pointers at +360, and only VC11+ accept UCRT's table at +352.
pub(in crate::misc) unsafe extern "win64" fn info_tnames<const V: u32>(
    _this: *const u8,
    out: *mut super::Timevec,
) -> *mut super::Timevec {
    if !out.is_null() {
        let active = crate::ucrt::locale::time_locale_names(null_mut());
        let crt = if V == 60 { 0 } else { V as u16 };
        let snapshot = crate::msvcrt::lctime::locale_snapshot(active, crt);
        super::timevec_from(out, snapshot);
    }
    out
}

pub(in crate::misc) unsafe extern "win64" fn info100_getcoll(
    _src: *const u8,
    out: *mut u64,
) -> *mut u64 {
    if !out.is_null() {
        write_unaligned(out, getcoll100());
    }
    out
}

pub(in crate::misc) unsafe extern "win64" fn info100_getcvt(
    _src: *const u8,
    out: *mut u64,
) -> *mut u64 {
    if !out.is_null() {
        write_unaligned(out, cvtvec());
    }
    out
}

pub(in crate::misc) unsafe extern "win64" fn info100_getctype(
    _src: *const u8,
    out: *mut Ctype100,
) -> *mut Ctype100 {
    getctype100(out)
}

// Up to and including VS 2010, _Incref and _Decref are nonvirtual,
// and the entire second machine word is the reference count.
use super::super::rtti::{deleting_dtor, Table};
use super::{read_field, write_field, LocaleLock};
use crate::Ptr;

pub(in crate::misc) static FACET100: Table<1, 1> = Table::new(
    &raw const FACET100,
    [b".?AVfacet@locale@std@@"],
    [Ptr(delete100 as *const ())],
);

pub(super) fn register_vtables() {
    old::register_vtables();
    super::register_slots(&FACET100.slots);
}

pub(in crate::misc) unsafe extern "win64" fn facet100_ctor(
    this: *mut Facet,
    refs: usize,
) -> *mut Facet {
    super::super::ensure_vtables_registered();
    if !this.is_null() {
        write_field(this, 0, FACET100.slots.as_ptr());
        write_field(this, 8, refs);
    }
    this
}

pub(in crate::misc) unsafe extern "win64" fn facet100_default(this: *mut Facet) -> *mut Facet {
    facet100_ctor(this, 0)
}

pub(in crate::misc) unsafe extern "win64" fn facet100_dtor(this: *mut Facet) {
    if !this.is_null() {
        write_field(this, 0, FACET100.slots.as_ptr());
    }
}

unsafe extern "win64" fn delete100(this: *mut Facet, flags: u32) -> *mut Facet {
    deleting_dtor(this, flags, |p| facet100_dtor(p))
}

pub(in crate::misc) unsafe extern "win64" fn facet100_incref(this: *mut Facet) {
    if !this.is_null() {
        let _guard = LocaleLock::enter();
        let refs: usize = read_field(this, 8);
        write_field(this, 8, refs.wrapping_add(1));
    }
}

pub(in crate::misc) unsafe extern "win64" fn facet100_decref(this: *mut Facet) -> *mut Facet {
    if this.is_null() {
        return null_mut();
    }
    let _guard = LocaleLock::enter();
    let refs: usize = read_field(this, 8);
    write_field(this, 8, refs.saturating_sub(1));
    if refs <= 1 {
        this
    } else {
        null_mut()
    }
}

pub(super) unsafe fn release100(this: *mut Facet) {
    if !facet100_decref(this).is_null() {
        let delete = super::facet_slot(this, 0);
        if delete == delete100 as *const () as usize {
            delete100(this, 1);
        } else if delete != 0 {
            crate::call_guest8(delete, this as u64, 1, 0, 0, 0, 0, 0, 0);
        }
    }
}

// VC8 private facet ownership. Both public decorations transfer one
// existing reference. In particular, registering a facet must not bump
// _Refs. The first item schedules one callback on VC8's wrapup stack.
static REGISTERED80: std::sync::Mutex<Vec<usize>> = std::sync::Mutex::new(Vec::new());

unsafe extern "win64" fn release_registered80() {
    let pending = std::mem::take(&mut *crate::thread::defer_lock(&REGISTERED80));
    for facet in pending.into_iter().rev() {
        release100(facet as *mut Facet);
    }
}

pub(in crate::misc) unsafe extern "win64" fn register80(this: *mut Facet) {
    if this.is_null() {
        return;
    }
    let mut list = crate::thread::defer_lock(&REGISTERED80);
    if list.try_reserve(1).is_err() {
        drop(list);
        super::super::legacy::exceptions::throw_bad_alloc(80);
    }
    if list.is_empty() {
        let addr = release_registered80 as *const () as usize;
        crate::register_native_va(addr as u64, addr);
        if !super::super::legacy::startup::register::<80>(addr) {
            drop(list);
            crate::ucrt::runtime::abort_from(register80 as *const ());
        }
    }
    list.push(this as usize);
}

#[cfg(test)]
mod tests {
    use super::super::{tests::Storage, Facet, Locimp, COUNT, FACETS, LOCIMP_NAME};
    use super::*;
    use crate::ucrt::{heap, locale::setlocale};
    use std::{ffi::CStr, mem::transmute};

    fn lookup(version: u32, name: &str) -> *const () {
        crate::lookup(&format!("msvcp{version}.dll"), name)
            .unwrap_or_else(|| panic!("msvcp{version}!{name}"))
    }

    unsafe fn check_info<const SIZE: usize>(version: u32, old: Option<Old>) {
        let resolve = |n| lookup(version, n);
        let ctor: unsafe extern "win64" fn(*mut u8, *const c_char) -> *mut u8 =
            transmute(resolve("??0_Locinfo@std@@QEAA@PEBD@Z"));
        let dtor: unsafe extern "win64" fn(*mut u8) =
            transmute(resolve("??1_Locinfo@std@@QEAA@XZ"));
        let add: unsafe extern "win64" fn(*mut u8, i32, *const c_char) -> *mut u8 =
            transmute(resolve("?_Addcats@_Locinfo@std@@QEAAAEAV12@HPEBD@Z"));
        let days: unsafe extern "win64" fn(*const u8) -> *const c_char =
            transmute(resolve("?_Getdays@_Locinfo@std@@QEBAPEBDXZ"));
        let months: unsafe extern "win64" fn(*const u8) -> *const c_char =
            transmute(resolve("?_Getmonths@_Locinfo@std@@QEBAPEBDXZ"));
        let mut storage = Storage::<SIZE>::new();
        let p = storage.guest();
        let previous = CStr::from_ptr(setlocale(0, null()).cast()).to_owned();
        assert!(ctor(null_mut(), c"C".as_ptr()).is_null());
        assert_eq!(ctor(p, c"C".as_ptr()), p);
        assert!(CStr::from_ptr(days(p))
            .to_bytes()
            .starts_with(b":Sun:Sunday:"));
        assert!(CStr::from_ptr(months(p))
            .to_bytes()
            .ends_with(b":Dec:December"));
        assert_eq!(add(p, 1, c"not_a_real_locale_xyz".as_ptr()), p);
        if let Some(old) = old {
            let name: unsafe extern "win64" fn(*const u8, *mut u8) -> *mut u8 =
                transmute(resolve(concat!(
                    "?_Getname@_Locinfo@std@@QEBA?AV?$basic_string@DU?$char_traits@D@",
                    "std@@V?$allocator@D@2@@2@XZ"
                )));
            let mut name_store = Storage::<42>::new();
            let result = name_store.guest();
            assert_eq!(name(p, result), result);
            dtor(p);
            assert_eq!(CStr::from_ptr(old.string_cstr(result).cast()), c"*");
            old.string_dtor(result);
            name_store.check();
        } else {
            let name: unsafe extern "win64" fn(*const u8) -> *const c_char =
                transmute(resolve("?_Getname@_Locinfo@std@@QEBAPEBDXZ"));
            assert_eq!(CStr::from_ptr(name(p)), c"*");
            dtor(p);
        }
        assert_eq!(
            CStr::from_ptr(setlocale(0, null()).cast()),
            previous.as_c_str()
        );
        storage.check();
    }

    #[test]
    fn locinfo_uses_versioned_member_offsets_and_hidden_name_result() {
        unsafe {
            check_info::<130>(60, Some(Old::V60));
            check_info::<170>(80, Some(Old::V80));
            check_info::<170>(90, Some(Old::V90));
            check_info::<74>(100, None);
            check_info::<106>(110, None);
            check_info::<106>(120, None);
        }
    }

    #[test]
    fn vc6_locinfo_copies_all_four_strings_and_classic_table_can_reinitialize() {
        unsafe {
            let mut first = Storage::<130>::new();
            let mut second = Storage::<130>::new();
            let a = first.guest::<u8>();
            let b = second.guest::<u8>();
            assert_eq!(info::default_ctor::<60>(a), a);
            assert!(!info::days::<60>(a).is_null());
            assert!(!info::months::<60>(a).is_null());
            assert_eq!(info::copy60::<false>(b, a), b);
            assert_eq!(info::copy60::<true>(b, a), b);
            assert_eq!(info::copy60::<true>(b, b), b);
            info::destroy::<60>(a);
            for i in 0..4 {
                assert_ne!(Old::V60.string_len(b.add(i * 32)), 0);
            }
            info::destroy::<60>(b);
            first.check();
            second.check();
            let table = old::classic_table60();
            assert!(!table.is_null());
            assert_eq!(
                table,
                old::CLTAB60.load(std::sync::atomic::Ordering::Acquire)
            );
            assert_ne!(table.add(b'A' as usize).read_unaligned() & 1, 0);
            old::term60();
            old::term60();
            assert!(old::CLTAB60
                .load(std::sync::atomic::Ordering::Acquire)
                .is_null());
            assert!(!old::classic_table60().is_null());
        }
    }

    #[test]
    fn timevec_snapshot_is_consumable_by_its_own_crt() {
        use crate::msvcrt::lctime;
        use crate::ucrt::time::Tm;
        use std::ffi::c_void;
        type Get = unsafe extern "win64" fn(*const u8, *mut *mut c_void) -> *mut *mut c_void;
        type Ptr = unsafe extern "win64" fn(*const *mut c_void) -> *mut c_void;
        type Destroy = unsafe extern "win64" fn(*mut *mut c_void);
        type Format =
            unsafe extern "win64" fn(*mut u8, usize, *const u8, *const Tm, *mut c_void) -> usize;
        unsafe {
            let mut info = [0u8; 168];
            for (version, format) in [
                (60, lctime::_Strftime as Format),
                (80, lctime::vc80::_Strftime),
                (90, lctime::vc80::_Strftime),
                (100, lctime::vc100::_Strftime),
                (110, lctime::vc110::_Strftime),
                (120, lctime::vc110::_Strftime),
            ] {
                let resolve = |n| lookup(version, n);
                let ctor: unsafe extern "win64" fn(*mut u8, *const c_char) -> *mut u8 =
                    transmute(resolve("??0_Locinfo@std@@QEAA@PEBD@Z"));
                let dtor: unsafe extern "win64" fn(*mut u8) =
                    transmute(resolve("??1_Locinfo@std@@QEAA@XZ"));
                let snapshot: Get =
                    transmute(resolve("?_Gettnames@_Locinfo@std@@QEBA?AV_Timevec@2@XZ"));
                let get: Ptr = transmute(resolve("?_Getptr@_Timevec@std@@QEBAPEAXXZ"));
                let destroy: Destroy = transmute(resolve("??1_Timevec@std@@QEAA@XZ"));
                let mut storage = Storage::<10>::new();
                let out = storage.guest();
                let p = info.as_mut_ptr();
                assert_eq!(ctor(p, c"C".as_ptr()), p);
                assert!(snapshot(p, null_mut()).is_null());
                assert_eq!(snapshot(p, out), out);
                dtor(p);
                let table = get(out);
                assert!(!table.is_null());
                let sunday = read_unaligned(table.cast::<*const c_char>());
                assert_eq!(CStr::from_ptr(sunday), c"Sun");
                if matches!(version, 80 | 90) {
                    assert_eq!(sunday.cast::<u8>(), table.cast::<u8>().add(356));
                } else {
                    let offset = if version <= 100 { 360 } else { 352 };
                    let wide = read_unaligned(table.cast::<u8>().add(offset).cast::<*const u16>());
                    assert_eq!(crate::strings::from_wide(wide), "Sun");
                }
                let mut bytes = [0xcc; 5];
                let tm = Tm {
                    tm_mday: 1,
                    tm_wday: 0,
                    ..Tm::default()
                };
                assert_eq!(
                    format(bytes.as_mut_ptr(), 4, b"%a\0".as_ptr(), &tm, table),
                    3
                );
                assert_eq!(&bytes, b"Sun\0\xcc");
                destroy(out);
                assert!(get(out).is_null());
                if version >= 110 {
                    // The nontrivial one-word _Timevec is returned through
                    // RDX after this in RCX, even though it fits in RAX.
                    let wide: Get =
                        transmute(resolve("?_W_Gettnames@_Locinfo@std@@QEBA?AV_Timevec@2@XZ"));
                    assert_eq!(ctor(p, c"C".as_ptr()), p);
                    assert!(wide(p, null_mut()).is_null());
                    assert_eq!(wide(p, out), out);
                    dtor(p);
                    let table = get(out);
                    assert!(!table.is_null());
                    let first = read_unaligned(table.cast::<u8>().add(352).cast::<*const u16>());
                    assert_eq!(crate::strings::from_wide(first), "Sun");
                    let mut words = [0xcc; 5];
                    let spec = [b'%' as u16, b'a' as u16, 0];
                    assert_eq!(
                        lctime::vc110::_Wcsftime(words.as_mut_ptr(), 4, spec.as_ptr(), &tm, table),
                        3
                    );
                    assert_eq!(words, [83, 117, 110, 0, 0xcc]);
                    destroy(out);
                    assert!(get(out).is_null());
                }
                storage.check();
            }
        }
    }

    #[test]
    fn legacy_locale_vectors_return_lcid_and_page_in_distinct_call_slots() {
        unsafe {
            let mut scope = Storage::<106>::new();
            let p = super::super::locinfo_from(scope.guest(), c"de-DE".as_ptr());
            assert!(!p.is_null());
            for version in [60, 80, 90, 100] {
                let resolve = |n| lookup(version, n);
                let coll: unsafe extern "win64" fn() -> u64 = transmute(resolve("_Getcoll"));
                let coll_member: unsafe extern "win64" fn(*const u8, *mut u64) -> *mut u64 =
                    transmute(resolve("?_Getcoll@_Locinfo@std@@QEBA?AU_Collvec@@XZ"));
                let cvt_member: unsafe extern "win64" fn(*const u8, *mut u64) -> *mut u64 =
                    transmute(resolve("?_Getcvt@_Locinfo@std@@QEBA?AU_Cvtvec@@XZ"));
                let ctype: unsafe extern "win64" fn(*mut Ctype100) -> *mut Ctype100 =
                    transmute(resolve("_Getctype"));
                let ctype_member: unsafe extern "win64" fn(
                    *const u8,
                    *mut Ctype100,
                ) -> *mut Ctype100 =
                    transmute(resolve("?_Getctype@_Locinfo@std@@QEBA?AU_Ctypevec@@XZ"));
                let mut pair = Storage::<10>::new();
                let out = pair.guest();
                assert_eq!(coll_member(p, out), out);
                assert_eq!(read_unaligned(out), coll());
                assert_eq!(coll() >> 32, 1252);
                assert_eq!(cvt_member(p, out), out);
                assert_eq!(read_unaligned(out), cvtvec());
                assert_eq!(read_unaligned(out) >> 32, 1252);
                assert!(cvt_member(p, null_mut()).is_null());
                pair.check();
                let mut vector = Storage::<26>::new();
                let data = vector.guest();
                assert!(ctype(null_mut()).is_null());
                assert_eq!(ctype(data), data);
                let value = read_unaligned(data);
                assert_eq!(value.handle, coll() as u32);
                assert_eq!(value.page, 1252);
                assert_eq!(value.delfl, 1);
                assert!(!value.table.is_null());
                assert_eq!(ctype_member(p, data), data);
                let other = read_unaligned(data);
                assert_ne!(value.table, other.table);
                for n in 0..256 {
                    assert_eq!(
                        read_unaligned(value.table.add(n)),
                        read_unaligned(other.table.add(n))
                    );
                }
                heap::free(value.table.cast());
                heap::free(other.table.cast());
                vector.check();
            }
            super::super::locinfo_destroy(p);
            scope.check();
        }
    }

    #[test]
    fn old_locale_value_detaches_before_add_and_preserves_shared_children() {
        unsafe {
            for old in [Old::V60, Old::V80, Old::V90] {
                let resolve = |n| lookup(old as u32, n);
                let ctor: unsafe extern "win64" fn(*mut usize) -> *mut usize =
                    transmute(resolve("??0locale@std@@QEAA@XZ"));
                let copy: unsafe extern "win64" fn(*mut usize, *const usize) -> *mut usize =
                    transmute(resolve("??0locale@std@@QEAA@AEBV01@@Z"));
                let assign: unsafe extern "win64" fn(*mut usize, *const usize) -> *mut usize =
                    transmute(resolve("??4locale@std@@QEAAAEAV01@AEBV01@@Z"));
                let dtor: unsafe extern "win64" fn(*mut usize) =
                    transmute(resolve("??1locale@std@@QEAA@XZ"));
                let add: unsafe extern "win64" fn(
                    *mut usize,
                    *mut Facet,
                    usize,
                    usize,
                ) -> *mut usize = transmute(resolve(
                    "?_Addfac@locale@std@@QEAAAEAV12@PEAVfacet@12@_K1@Z",
                ));
                let mut a = Storage::<10>::new();
                let mut b = Storage::<10>::new();
                let mut f = Storage::<18>::new();
                let x = a.guest();
                let y = b.guest();
                let facet = f.guest();
                facet100_ctor(facet, 1);
                assert_eq!(ctor(x), x);
                assert_eq!(copy(y, x), y);
                assert_eq!(read_unaligned(x), read_unaligned(y));
                assert!(add(y, facet, usize::MAX, 1).is_null());
                assert_eq!(read_unaligned(x), read_unaligned(y));
                assert_eq!(add(y, facet, 63, 1), y);
                assert_ne!(read_unaligned(x), read_unaligned(y));
                assert_eq!(CStr::from_ptr(old.locale_name(y)), c"*");
                assert!(old.locale_getfacet(x, 63).is_null());
                if old == Old::V60 {
                    let get: unsafe extern "win64" fn(*const usize, usize, u8) -> *mut Facet =
                        transmute(resolve("?_Getfacet@locale@std@@QEBAPEBVfacet@12@_K_N@Z"));
                    assert_eq!(get(y, 63, 0), facet);
                } else {
                    let get: unsafe extern "win64" fn(*const usize, usize) -> *mut Facet =
                        transmute(resolve("?_Getfacet@locale@std@@QEBAPEBVfacet@12@_K@Z"));
                    assert_eq!(get(y, 63), facet);
                }
                assert_eq!(read_field::<_, usize>(facet, 8), 2);
                assert_eq!(assign(x, y), x);
                assert_eq!(assign(y, y), y);
                assert_eq!(read_unaligned(x), read_unaligned(y));
                dtor(y);
                assert_eq!(old.locale_getfacet(x, 63), facet);
                dtor(x);
                assert_eq!(read_field::<_, usize>(facet, 8), 1);
                facet100_dtor(facet);
                a.check();
                b.check();
                f.check();
            }
        }
    }

    unsafe fn check_imp<const SIZE: usize>(version: u32) {
        let resolve = |n| lookup(version, n);
        let ctor: unsafe extern "win64" fn(*mut Locimp, u8) -> *mut Locimp =
            transmute(resolve("??0_Locimp@locale@std@@AEAA@_N@Z"));
        let copy: unsafe extern "win64" fn(*mut Locimp, *const Locimp) -> *mut Locimp =
            transmute(resolve("??0_Locimp@locale@std@@AEAA@AEBV012@@Z"));
        let dtor: unsafe extern "win64" fn(*mut Locimp) =
            transmute(resolve("??1_Locimp@locale@std@@MEAA@XZ"));
        let add: unsafe extern "win64" fn(*mut Locimp, *mut Facet, usize) = transmute(resolve(
            "?_Addfac@_Locimp@locale@std@@AEAAXPEAVfacet@23@_K@Z",
        ));
        let face: unsafe extern "win64" fn(*mut Facet, usize) -> *mut Facet =
            transmute(resolve("??0facet@locale@std@@IEAA@_K@Z"));
        let mut a = Storage::<SIZE>::new();
        let mut b = Storage::<SIZE>::new();
        let mut f = Storage::<18>::new();
        let x = a.guest();
        let y = b.guest();
        let facet = f.guest();
        let refs = 0x100000001usize;
        assert_eq!(face(facet, refs), facet);
        assert_eq!(ctor(x, 1), x);
        assert_eq!(
            read_field::<_, *const ()>(x, 0),
            resolve("??_7_Locimp@locale@std@@6B@")
        );
        add(x, facet, 44);
        add(x, facet, 44);
        assert_eq!(read_field::<_, usize>(facet, 8), refs + 1);
        assert_eq!(copy(y, x), y);
        assert_eq!(read_field::<_, usize>(facet, 8), refs + 2);
        assert_eq!(read_field::<_, usize>(y, COUNT), 45);
        assert_ne!(
            read_field::<_, usize>(x, FACETS),
            read_field::<_, usize>(y, FACETS)
        );
        let old = if version == 100 {
            Old::V100
        } else if version == 90 {
            Old::V90
        } else {
            Old::V80
        };
        assert_eq!(CStr::from_ptr(old.locale_name(&(y as usize))), c"*");
        assert_eq!(LOCIMP_NAME, 40);
        dtor(x);
        dtor(y);
        assert_eq!(read_field::<_, usize>(facet, 8), refs);
        facet100_dtor(facet);
        a.check();
        b.check();
        f.check();
    }

    #[test]
    fn pre_2012_imp_and_facets_use_size_t_references_without_virtual_refcount_slots() {
        unsafe {
            check_imp::<82>(80);
            check_imp::<82>(90);
            check_imp::<58>(100);
        }
    }

    #[test]
    fn old_global_result_uses_one_word_and_transfers_one_reference() {
        unsafe {
            for version in [60, 80, 90, 100, 110, 120] {
                let resolve = |n| lookup(version, n);
                let classic: unsafe extern "win64" fn() -> *const usize =
                    transmute(resolve("?classic@locale@std@@SAAEBV12@XZ"));
                let empty: unsafe extern "win64" fn(*mut usize) -> *mut usize =
                    transmute(resolve("?empty@locale@std@@SA?AV12@XZ"));
                let global: unsafe extern "win64" fn(*mut usize, *const usize) -> *mut usize =
                    transmute(resolve("?global@locale@std@@SA?AV12@AEBV12@@Z"));
                let mut a = Storage::<10>::new();
                let mut b = Storage::<10>::new();
                let mut c = Storage::<10>::new();
                let x = a.guest();
                let y = b.guest();
                let z = c.guest();
                let classic = classic();
                assert!(!classic.is_null());
                assert_eq!(
                    read_unaligned(classic),
                    read_unaligned(
                        resolve("?_Clocptr@_Locimp@locale@std@@0PEAV123@EA").cast::<usize>()
                    )
                );
                assert!(empty(null_mut()).is_null());
                assert_eq!(empty(x), x);
                assert_ne!(read_unaligned(x), read_unaligned(classic));
                assert_eq!(global(y, x), y);
                if version == 60 {
                    let slot = resolve("?_Global@_Locimp@locale@std@@0PEAV123@EA").cast::<usize>();
                    assert_eq!(read_unaligned(slot), read_unaligned(x));
                }
                assert_eq!(global(z, y), z);
                if version == 60 {
                    let slot = resolve("?_Global@_Locimp@locale@std@@0PEAV123@EA").cast::<usize>();
                    assert_eq!(read_unaligned(slot), read_unaligned(y));
                }
                assert_eq!(read_unaligned(z), read_unaligned(x));
                for p in [x, y, z] {
                    match version {
                        60 => Old::V60.locale_dtor(p),
                        80 => Old::V80.locale_dtor(p),
                        90 => Old::V90.locale_dtor(p),
                        100 => Old::V100.locale_dtor(p),
                        _ => locale_dtor(p),
                    }
                }
                a.check();
                b.check();
                c.check();
            }
        }
    }

    #[test]
    fn vc6_id_assignment_and_no_argument_categories() {
        unsafe {
            let assign: unsafe extern "win64" fn(*mut usize, *const usize) -> *mut usize =
                transmute(lookup(60, "??4id@locale@std@@QEAAAEAV012@AEBV012@@Z"));
            let mut a = Storage::<10>::new();
            let mut b = Storage::<10>::new();
            let dst = a.guest();
            let src = b.guest();
            write_unaligned(dst, 7);
            assert!(assign(dst, null()).is_null());
            assert_eq!(read_unaligned(dst), 7);
            for value in [0, 0x1_0000_0002] {
                write_unaligned(src, value);
                assert_eq!(assign(dst, src), dst);
                assert_eq!(read_unaligned(dst), value);
            }
            a.check();
            b.check();
            let category = |name: &str| {
                let getcat: unsafe extern "win64" fn() -> usize = transmute(lookup(60, name));
                getcat()
            };
            assert_eq!(category("?_Getcat@facet@locale@std@@SA_KXZ"), usize::MAX);
            for ch in ["D", "G"] {
                assert_eq!(category(&format!("?_Getcat@?$collate@{ch}@std@@SA_KXZ")), 1);
                assert_eq!(
                    category(&format!("?_Getcat@?$numpunct@{ch}@std@@SA_KXZ")),
                    4
                );
                assert_eq!(
                    category(&format!(
                        concat!(
                            "?_Getcat@?$time_put@{ch}V?$ostreambuf_iterator@",
                            "{ch}U?$char_traits@{ch}@std@@@std@@@std@@SA_KXZ"
                        ),
                        ch = ch
                    )),
                    5
                );
            }
        }
    }

    #[test]
    fn vc6_locale_comparison_observes_embedded_nuls_and_the_installed_facet() {
        use super::super::super::ID_COLLATE_D;
        use super::super::id_value;
        unsafe extern "win64" fn reverse(
            _this: *mut Facet,
            a: *const u8,
            a_end: *const u8,
            b: *const u8,
            b_end: *const u8,
        ) -> i32 {
            if a_end.offset_from(a) != 3 || b_end.offset_from(b) != 3 {
                return 0;
            }
            i32::from(*b.add(2)) - i32::from(*a.add(2))
        }
        unsafe {
            let less: unsafe extern "win64" fn(*const usize, *const u8, *const u8) -> u8 =
                transmute(lookup(
                    60,
                    concat!(
                        "??Rlocale@std@@QEBA_NAEBV?$basic_string@DU?$char_traits@D@std@@",
                        "V?$allocator@D@2@@1@0@Z"
                    ),
                ));
            let classic: unsafe extern "win64" fn() -> *const usize =
                transmute(lookup(60, "?classic@locale@std@@SAAEBV12@XZ"));
            let mut a = Storage::<34>::new();
            let mut b = Storage::<34>::new();
            let mut f = Storage::<18>::new();
            let x = a.guest();
            let y = b.guest();
            let facet = f.guest::<Facet>();
            let v = Old::V60;
            assert_eq!(v.string_write(x, b"a\0b".as_ptr(), 3), x);
            assert_eq!(v.string_write(y, b"a\0c".as_ptr(), 3), y);
            let c = classic();
            assert_eq!(less(null(), x, y), 0);
            assert_eq!(less(c, x, y), 1);
            assert_eq!(less(c, x, x), 0);
            assert_eq!(less(c, y, x), 0);
            let mut local = 0usize;
            assert!(!old::empty::<60>(&mut local).is_null());
            let compare = reverse as *const () as usize;
            crate::register_native_va(compare as u64, compare);
            let table = [0usize, compare];
            facet100_ctor(facet, 1);
            write_unaligned(facet.cast::<*const usize>(), table.as_ptr());
            let id = id_value(ID_COLLATE_D.0.get().cast());
            assert!(old::insert(local as *mut Locimp, facet, id));
            assert_eq!(less(&local, x, y), 0);
            assert_eq!(less(&local, y, x), 1);
            v.locale_dtor(&mut local);
            facet100_dtor(facet);
            v.string_dtor(x);
            v.string_dtor(y);
            f.check();
            a.check();
            b.check();
        }
    }

    unsafe fn check_string<const SIZE: usize>(old: Old) {
        let resolve = |n| lookup(old as u32, n);
        let repeat: unsafe extern "win64" fn(*mut u8, usize, u8, *const u8) -> *mut u8 =
            transmute(resolve(concat!(
                "??0?$basic_string@DU?$char_traits@D@std@@V?$allocator@D@2@@std@@",
                "QEAA@_KDAEBV?$allocator@D@1@@Z"
            )));
        let copy: unsafe extern "win64" fn(*mut u8, *const u8) -> *mut u8 = transmute(resolve(
            "??0?$basic_string@DU?$char_traits@D@std@@V?$allocator@D@2@@std@@QEAA@AEBV01@@Z",
        ));
        let assign: unsafe extern "win64" fn(*mut u8, *const u8, usize) -> *mut u8 =
            transmute(resolve(concat!(
                "?assign@?$basic_string@DU?$char_traits@D@std@@V?$allocator@D@2@@",
                "std@@QEAAAEAV12@PEBD_K@Z"
            )));
        let data: unsafe extern "win64" fn(*const u8) -> *const u8 = transmute(resolve(
            "?c_str@?$basic_string@DU?$char_traits@D@std@@V?$allocator@D@2@@std@@QEBAPEBDXZ",
        ));
        let size: unsafe extern "win64" fn(*const u8) -> usize = transmute(resolve(
            "?size@?$basic_string@DU?$char_traits@D@std@@V?$allocator@D@2@@std@@QEBA_KXZ",
        ));
        let dtor: unsafe extern "win64" fn(*mut u8) = transmute(resolve(
            "??1?$basic_string@DU?$char_traits@D@std@@V?$allocator@D@2@@std@@QEAA@XZ",
        ));
        let mut left = Storage::<SIZE>::new();
        let mut right = Storage::<SIZE>::new();
        let a = left.guest();
        let b = right.guest();
        assert!(repeat(null_mut(), 3, b'q', null()).is_null());
        assert_eq!(repeat(a, 25, b'q', null()), a);
        assert_eq!(size(a), 25);
        assert_eq!(copy(b, a), b);
        assert_ne!(data(a), data(b));
        let original = data(a);
        assert_eq!(assign(a, original.add(15), 10), a);
        assert_eq!(size(a), 10);
        assert_eq!(CStr::from_ptr(data(a).cast()), c"qqqqqqqqqq");
        // Shrinking within the current capacity preserves storage.
        assert_eq!(data(a), original);
        assert!(assign(a, null(), 5).is_null());
        assert_eq!(size(a), 10);
        assert_eq!(assign(a, b"ab\0cd".as_ptr(), 5), a);
        assert_eq!(std::slice::from_raw_parts(data(a), 6), b"ab\0cd\0");
        assert_eq!(size(b), 25);
        dtor(a);
        dtor(b);
        left.check();
        right.check();
    }

    unsafe fn check_wide<const V: u32, const N: usize>(tag: &str) {
        type Construct = unsafe extern "win64" fn(*mut u8, *const u16, usize, *const u8) -> *mut u8;
        type CStr = unsafe extern "win64" fn(*const u8) -> *const u16;
        type Capacity = unsafe extern "win64" fn(*const u8) -> usize;
        type Destroy = unsafe extern "win64" fn(*mut u8);
        let class =
            format!("?$basic_string@{tag}U?$char_traits@{tag}@std@@V?$allocator@{tag}@2@@std@@");
        // Win64 VC10 returns the trailing-allocator layout from internal
        // facets, but does not export these basic_string methods.
        let (construct, data, capacity, destroy): (Construct, CStr, Capacity, Destroy) = if V == 100
        {
            (
                string::wide::from_bytes_alloc::<V>,
                string::wide::c_str::<V>,
                string::capacity::<V>,
                string::wide::dtor::<V>,
            )
        } else {
            (
                transmute(lookup(
                    V,
                    &format!("??0{class}QEAA@PEB{tag}_KAEBV?$allocator@{tag}@1@@Z"),
                )),
                transmute(lookup(V, &format!("?c_str@{class}QEBAPEB{tag}XZ"))),
                transmute(lookup(V, &format!("?capacity@{class}QEBA_KXZ"))),
                transmute(lookup(V, &format!("??1{class}QEAA@XZ"))),
            )
        };
        let mut source = Storage::<66>::new();
        let mut object = Storage::<N>::new();
        let src = source.guest::<u16>();
        let dst = object.guest::<u8>();
        let input: [u16; 32] = std::array::from_fn(|i| if i == 3 { 0 } else { 0x0400 + i as u16 });
        write_unaligned(src.cast(), input);
        for n in [0usize, 7, 8, 15, 16, 24, 32] {
            assert_eq!(construct(dst, src, n, null()), dst);
            let content = data(dst);
            let cap = if V == 60 {
                n
            } else if n < 8 {
                7
            } else {
                n | 15
            };
            assert_eq!(capacity(dst), cap);
            assert_eq!(string::length::<V>(dst), n);
            if V == 60 && n == 0 {
                assert_eq!(content, &raw const old::NULL_WIDE);
            } else if V != 60 && n < 8 {
                let offset = if V == 100 { 0 } else { 8 };
                assert_eq!(content.cast::<u8>(), dst.add(offset).cast_const());
            }
            for (i, &value) in input.iter().enumerate().take(n) {
                assert_eq!(read_unaligned(content.add(i)), value);
            }
            assert_eq!(read_unaligned(content.add(n)), 0);
            destroy(dst);
            object.check();
        }
        source.check();
    }

    #[test]
    fn old_wide_strings_select_the_right_storage_and_round_by_elements() {
        unsafe {
            check_wide::<60, 34>("G");
            for tag in ["G", "_W"] {
                check_wide::<80, 42>(tag);
                check_wide::<90, 42>(tag);
            }
            check_wide::<100, 42>("_W");
        }
    }

    #[test]
    fn basic_string_guest_copies_support_aliasing_embedded_nuls_and_odd_storage() {
        unsafe {
            check_string::<34>(Old::V60);
            check_string::<42>(Old::V80);
            check_string::<42>(Old::V90);
        }
    }
}
