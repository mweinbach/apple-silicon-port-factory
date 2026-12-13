// Adapted from Wine 12.0-rc2 dlls/msvcp90/{misc.c,msvcp_main.c,msvcp90.h}.
// Copyright 2010 Piotr Caban for CodeWeavers. LGPL-2.1-or-later.
//
// The Windows runtime acquires its first _Init_locks reference at DLL attach.
// The built-in DLL lives for the process lifetime. Additional references from
// guest static objects must never destroy the process's four recursive locks.
use crate::sync::{
    CriticalSection, DeleteCriticalSection, EnterCriticalSection, InitializeCriticalSection,
    LeaveCriticalSection,
};
use std::ffi::c_void;
use std::sync::atomic::{AtomicI32, AtomicUsize, Ordering};

static LOCKS: [CriticalSection; 4] = [const {
    CriticalSection {
        debug_info: usize::MAX,
        lock_count: AtomicI32::new(-1),
        recursion_count: AtomicI32::new(0),
        owning_thread: AtomicUsize::new(0),
        lock_semaphore: 0,
        spin_count: 0,
    }
}; 4];
static REFERENCES: AtomicUsize = AtomicUsize::new(1);

pub(in crate::misc) unsafe extern "win64" fn init_acquire(_this: *mut c_void) {
    REFERENCES.fetch_add(1, Ordering::Relaxed);
}

pub(in crate::misc) unsafe extern "win64" fn init_ctor(this: *mut c_void) -> *mut c_void {
    init_acquire(this);
    this
}

pub(in crate::misc) unsafe extern "win64" fn init_release(_this: *mut c_void) {
    let _ = REFERENCES.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
        (n > 1).then_some(n - 1)
    });
}

pub(in crate::misc) unsafe extern "win64" fn lock(kind: i32) {
    if let Some(cs) = LOCKS.get(kind as usize) {
        EnterCriticalSection(std::ptr::from_ref(cs).cast_mut());
    }
}

pub(in crate::misc) unsafe extern "win64" fn unlock(kind: i32) {
    if let Some(cs) = LOCKS.get(kind as usize) {
        LeaveCriticalSection(std::ptr::from_ref(cs).cast_mut());
    }
}

pub(in crate::misc) unsafe extern "win64" fn init_kind(this: *mut i32, kind: i32) {
    if !this.is_null() {
        this.write_unaligned(kind);
        lock(kind);
    }
}

pub(in crate::misc) unsafe extern "win64" fn init_default(this: *mut i32) {
    init_kind(this, 0);
}

pub(in crate::misc) unsafe extern "win64" fn default_ctor(this: *mut i32) -> *mut i32 {
    init_default(this);
    this
}

pub(in crate::misc) unsafe extern "win64" fn ctor(this: *mut i32, kind: i32) -> *mut i32 {
    init_kind(this, kind);
    this
}

pub(in crate::misc) unsafe extern "win64" fn dtor(this: *mut i32) {
    if !this.is_null() {
        unlock(this.read_unaligned());
    }
}

// stdext::threads::_Mtx_new produces a recursive CRITICAL_SECTION. It is a
// different ABI from C++11's _Mtx_init and its 0x50-byte _Mtx_internal_imp_t.
pub(in crate::misc) unsafe extern "win64" fn threads_new(out: *mut *mut CriticalSection) {
    if !out.is_null() {
        let cs = crate::msvcrt::alloc::operator_new(std::mem::size_of::<CriticalSection>())
            .cast::<CriticalSection>();
        if !cs.is_null() {
            InitializeCriticalSection(cs);
        }
        out.write_unaligned(cs);
    }
}

pub(in crate::misc) unsafe extern "win64" fn threads_delete(cs: *mut CriticalSection) {
    if !cs.is_null() {
        DeleteCriticalSection(cs);
        crate::ucrt::heap::free(cs.cast());
    }
}

pub(in crate::misc) unsafe extern "win64" fn threads_lock(cs: *mut CriticalSection) {
    if !cs.is_null() {
        EnterCriticalSection(cs);
    }
}

pub(in crate::misc) unsafe extern "win64" fn threads_unlock(cs: *mut CriticalSection) {
    if !cs.is_null() && crate::sync::is_cs_locked_by_thread(cs, crate::teb::thread_id() as usize) {
        LeaveCriticalSection(cs);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lockit_constructors_and_static_methods_share_one_recursive_lock() {
        unsafe {
            let mut storage = [0x55u8; 6];
            let p = storage.as_mut_ptr().add(1).cast::<i32>();
            let before = REFERENCES.load(Ordering::Relaxed);
            assert_eq!(init_ctor(p.cast()), p.cast());
            assert_eq!(REFERENCES.load(Ordering::Relaxed), before + 1);
            assert_eq!(default_ctor(p), p);
            lock(0);
            let observed = LOCKS[0].recursion_count.load(Ordering::Relaxed);
            let blocked = std::thread::spawn(|| {
                let cs = std::ptr::from_ref(&LOCKS[0]).cast_mut();
                let acquired = crate::sync::TryEnterCriticalSection(cs) != 0;
                if acquired {
                    LeaveCriticalSection(cs);
                }
                !acquired
            })
            .join()
            .unwrap();
            dtor(p);
            unlock(0);
            init_release(p.cast());
            assert!(blocked);
            assert_eq!(observed, 2);
            assert_eq!(storage, [0x55, 0, 0, 0, 0, 0x55]);
            assert_eq!(REFERENCES.load(Ordering::Relaxed), before);
            assert_eq!(LOCKS[0].recursion_count.load(Ordering::Relaxed), 0);
            assert_eq!(ctor(p, 3), p);
            dtor(p);
            assert_eq!(p.read_unaligned(), 3);
        }
    }

    #[test]
    fn stdext_mutex_exports_allocate_recursive_lock_and_accept_unaligned_out() {
        for table in [
            super::super::EXTRA_EXPORTS,
            crate::misc::msvcp_win::EXTRA_EXPORTS,
        ] {
            let resolve = |name| table.iter().find(|e| e.name == name).unwrap().ptr.0;
            unsafe {
                let new: unsafe extern "win64" fn(*mut *mut CriticalSection) =
                    std::mem::transmute(resolve("?_Mtx_new@threads@stdext@@YAXAEAPEAX@Z"));
                let lock: unsafe extern "win64" fn(*mut CriticalSection) =
                    std::mem::transmute(resolve("?_Mtx_lock@threads@stdext@@YAXPEAX@Z"));
                let unlock: unsafe extern "win64" fn(*mut CriticalSection) =
                    std::mem::transmute(resolve("?_Mtx_unlock@threads@stdext@@YAXPEAX@Z"));
                let delete: unsafe extern "win64" fn(*mut CriticalSection) =
                    std::mem::transmute(resolve("?_Mtx_delete@threads@stdext@@YAXPEAX@Z"));
                let mut bytes = [0xA5u8; 10];
                let out = bytes.as_mut_ptr().add(1).cast::<*mut CriticalSection>();
                new(out);
                let cs = out.read_unaligned();
                assert!(!cs.is_null());
                lock(cs);
                lock(cs);
                assert_eq!((*cs).recursion_count.load(Ordering::Relaxed), 2);
                unlock(cs);
                unlock(cs);
                unlock(cs); // Wine msvcp120 tests also exercise a redundant release.
                assert_eq!((*cs).recursion_count.load(Ordering::Relaxed), 0);
                delete(cs);
                assert_eq!((bytes[0], bytes[9]), (0xA5, 0xA5));
                new(std::ptr::null_mut());
                delete(std::ptr::null_mut());
            }
        }
    }
}
