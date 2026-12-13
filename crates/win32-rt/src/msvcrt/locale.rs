//! Data imports for the CRT versions that expose LCIDs and classification
//! tables alongside the accessor functions. Layout and update rules adapted
//! from Wine 12.0-rc2, dlls/msvcrt/{locale,data,ctype}.c, copyright 2000
//! Jon Griffiths, LGPL-2.1-or-later.

use crate::ucrt::string;
use std::cell::Cell;
use std::sync::atomic::{AtomicI32, AtomicPtr, AtomicU32, Ordering};

static CP: AtomicU32 = AtomicU32::new(0);
static COLLATE_CP: AtomicU32 = AtomicU32::new(0);
static MB_MAX: AtomicI32 = AtomicI32::new(1);
static LCIDS: [AtomicU32; 6] = [const { AtomicU32::new(0) }; 6];
static SETLC_ACTIVE: AtomicU32 = AtomicU32::new(0);
static UNGUARDED_READLC_ACTIVE: AtomicU32 = AtomicU32::new(0);

// _ctype includes a leading EOF entry. The pointer slots, as opposed to
// the array imports, supply a table indexed by a zero-based character.
const ASCII_TABLE: *const u16 = unsafe { string::CTYPE.as_ptr().add(1) };
static PCTYPE: AtomicPtr<u16> = AtomicPtr::new(ASCII_TABLE.cast_mut());

pub(crate) const __lc_codepage: *const () = CP.as_ptr().cast();
pub(crate) const __lc_collate_cp: *const () = COLLATE_CP.as_ptr().cast();
pub(crate) const __lc_handle: *const () = LCIDS.as_ptr().cast();
pub(crate) const __mb_cur_max: *const () = MB_MAX.as_ptr().cast();
pub(crate) const __setlc_active: *const () = SETLC_ACTIVE.as_ptr().cast();
pub(crate) const __unguarded_readlc_active: *const () = UNGUARDED_READLC_ACTIVE.as_ptr().cast();
pub(crate) const _ctype: *const () = string::CTYPE.as_ptr().cast();

pub(crate) const _pctype: *const () = PCTYPE.as_ptr().cast();

/// Called with the CRT locale lock held. Tables are immutable for process
/// lifetime. The reserved LC_ALL slot stays zero, as on Windows.
pub(crate) fn publish_locale(
    cp: u32,
    collate: u32,
    max_char_size: i32,
    table: *const u16,
    handles: [u32; 5],
) {
    for (slot, lcid) in LCIDS[1..].iter().zip(handles) {
        slot.store(lcid, Ordering::Release);
    }
    PCTYPE.store(
        if cp == 0 { ASCII_TABLE } else { table }.cast_mut(),
        Ordering::Release,
    );
    MB_MAX.store(max_char_size, Ordering::Release);
    COLLATE_CP.store(collate, Ordering::Release);
    CP.store(cp, Ordering::Release);
}

// The data imports remain process-global under _configthreadlocale. The
// accessor forms return the calling thread's writable variables. Publish
// these separately so switching one thread never mutates the global slots.
thread_local! {
    static LOCAL_HANDLES: Cell<[u32; 6]> = const { Cell::new([0; 6]) };
    static LOCAL_MAX: Cell<i32> = const { Cell::new(1) };
    static LOCAL_PCTYPE: Cell<*const u16> = const { Cell::new(ASCII_TABLE) };
}

pub(crate) fn publish_local_locale(max_char_size: i32, table: *const u16, handles: [u32; 5]) {
    let mut lcids = [0u32; 6];
    lcids[1..].copy_from_slice(&handles);
    LOCAL_HANDLES.set(lcids);
    LOCAL_MAX.set(max_char_size);
    LOCAL_PCTYPE.set(table);
}

pub(crate) unsafe extern "win64" fn ___lc_handle_func() -> *mut u32 {
    if crate::ucrt::locale::per_thread_locale() {
        LOCAL_HANDLES.with(|slot| slot.as_ptr().cast())
    } else {
        LCIDS[0].as_ptr()
    }
}

pub(crate) unsafe extern "win64" fn ___setlc_active_func() -> u32 {
    SETLC_ACTIVE.load(Ordering::Acquire)
}

pub(crate) unsafe extern "win64" fn ___unguarded_readlc_active_add_func() -> *mut u32 {
    UNGUARDED_READLC_ACTIVE.as_ptr()
}

pub(crate) unsafe extern "win64" fn __p__pctype() -> *mut *const u16 {
    if crate::ucrt::locale::per_thread_locale() {
        LOCAL_PCTYPE.with(Cell::as_ptr)
    } else {
        PCTYPE.as_ptr().cast()
    }
}

pub(crate) unsafe extern "win64" fn __p___mb_cur_max() -> *mut i32 {
    if crate::ucrt::locale::per_thread_locale() {
        LOCAL_MAX.with(Cell::as_ptr)
    } else {
        MB_MAX.as_ptr()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::msvcrt::legacy_wctype::{msvcr120 as vc_wide, msvcrt as old_wide};
    use crate::ucrt::locale::setlocale;
    use std::ffi::CStr;

    fn address(dll: &str, name: &str) -> *const () {
        crate::lookup(dll, name).unwrap_or_else(|| panic!("missing {dll}!{name}"))
    }

    #[test]
    fn locale_data_and_legacy_table_pointers_follow_setlocale() {
        unsafe {
            let old = CStr::from_ptr(setlocale(2, std::ptr::null()).cast()).to_owned();
            let handles = address("msvcrt.dll", "__lc_handle").cast::<u32>();
            let cp = address("msvcrt.dll", "__lc_codepage").cast::<u32>();
            let max = address("msvcrt.dll", "__mb_cur_max").cast::<i32>();
            let narrow = address("msvcrt.dll", "_pctype").cast::<*const u16>();
            let wide = address("msvcrt.dll", "_pwctype").cast::<*const u16>();
            assert_eq!(handles, ___lc_handle_func().cast_const());
            assert_eq!(narrow, __p__pctype().cast_const());
            assert_eq!(wide.cast::<()>(), old_wide::_pwctype);
            assert_eq!(max, __p___mb_cur_max().cast_const());
            assert_eq!(address("msvcr120.dll", "_pctype"), narrow.cast());
            let vc_slot = address("msvcr120.dll", "_pwctype");
            assert_ne!(vc_slot, wide.cast());
            assert_eq!(vc_slot, vc_wide::__p__pwctype().cast_const().cast());
            assert_eq!(address("crtdll.dll", "_pctype_dll"), narrow.cast());
            assert!(!setlocale(2, b"C\0".as_ptr()).is_null());
            assert_eq!(handles.read_unaligned(), 0);
            assert_eq!(handles.add(2).read_unaligned(), 0);
            assert_eq!(cp.read_unaligned(), 0);
            assert_eq!(max.read_unaligned(), 1);
            assert_eq!(narrow.read_unaligned(), _ctype.cast::<u16>().add(1));
            assert_eq!(
                wide.read_unaligned(),
                old_wide::_wctype.cast::<u16>().add(1)
            );
            assert!(!setlocale(2, b"ja-JP\0".as_ptr()).is_null());
            assert_eq!(handles.add(2).read_unaligned(), 0x411);
            assert_eq!(cp.read_unaligned(), 932);
            assert_eq!(max.read_unaligned(), 2);
            assert_eq!(narrow.read_unaligned(), string::__pctype_func());
            assert_eq!(wide.read_unaligned(), old_wide::__pwctype_func());
            assert!(setlocale(-1, b"C\0".as_ptr()).is_null());
            assert_eq!(cp.read_unaligned(), 932);
            assert!(!setlocale(2, old.as_ptr().cast()).is_null());
        }
    }

    #[test]
    fn per_thread_locale_preserves_global_data_imports() {
        let ok = std::thread::spawn(|| unsafe {
            use crate::ucrt::locale::_configthreadlocale;
            assert_eq!(_configthreadlocale(0), 2);
            let handles = ___lc_handle_func();
            let max = __p___mb_cur_max();
            let narrow = __p__pctype();
            let global = (
                handles.add(2).read_unaligned(),
                max.read_unaligned(),
                narrow.read_unaligned(),
            );
            assert_eq!(_configthreadlocale(1), 2);
            assert_ne!(___lc_handle_func(), handles);
            assert_ne!(__p___mb_cur_max(), max);
            assert_ne!(__p__pctype(), narrow);
            assert!(!setlocale(2, b"ja-JP\0".as_ptr()).is_null());
            assert_eq!(___lc_handle_func().add(2).read_unaligned(), 0x411);
            assert_eq!(__p___mb_cur_max().read_unaligned(), 2);
            assert_eq!(__p__pctype().read_unaligned(), string::__pctype_func());
            assert_eq!(
                global,
                (
                    handles.add(2).read_unaligned(),
                    max.read_unaligned(),
                    narrow.read_unaligned()
                )
            );
            assert_eq!(_configthreadlocale(2), 1);
            assert_eq!(___lc_handle_func(), handles);
            assert_eq!(__p___mb_cur_max(), max);
            assert_eq!(__p__pctype(), narrow);
        });
        ok.join().unwrap();
    }

    #[test]
    fn locale_counters_and_iob_share_the_real_data_slots() {
        unsafe {
            let active = address("msvcrt.dll", "__setlc_active").cast::<u32>();
            assert_eq!(active.read_unaligned(), ___setlc_active_func());
            let unguarded = ___unguarded_readlc_active_add_func();
            assert_eq!(
                unguarded.cast_const().cast::<()>(),
                address("msvcr120.dll", "__unguarded_readlc_active")
            );
            for dll in ["msvcrt.dll", "msvcr120.dll", "crtdll.dll"] {
                let files = address(dll, "_iob").cast::<u8>();
                assert_eq!(files, crate::msvcrt::__iob_func().cast_const().cast());
                assert_eq!(files.add(48 + 28).cast::<i32>().read_unaligned(), 1);
            }
        }
    }
}
