//! Base Extension Model (BEM) reference lifetime helpers (`BemCreateReference`,
//! `BemCopyReference`, `BemFreeReference`).
//!
//! Prototypes follow Windows SDK / MinGW-w64 `bemapiset.h`
//! (`api-ms-win-core-bem-l1-1-0`). SPDX-License-Identifier: LGPL-2.1-or-later

use crate::heap;
use crate::kernel32::{memory, threadpool};
use crate::types::{E_INVALIDARG, E_POINTER, HRESULT, S_OK};
use std::collections::HashMap;
use std::ffi::c_void;
use std::mem::{offset_of, size_of};
use std::ptr::null_mut;
use std::sync::{Mutex, OnceLock};

const E_OUTOFMEMORY: HRESULT = 0x8007_000Eu32 as i32;

#[repr(C)]
struct BemReferenceData {
    iid: [u8; 16],
    interface_instance: *mut c_void,
}

const _: () = {
    assert!(size_of::<BemReferenceData>() == 24);
    assert!(offset_of!(BemReferenceData, interface_instance) == 16);
};

struct BemEntry {
    ref_count: u32,
    interface_instance: *mut c_void,
    free_callback: usize,
}

// SAFETY: `interface_instance` is an opaque guest pointer owned by the caller
// and only handed back to `free_callback` when the reference count hits zero.
unsafe impl Send for BemEntry {}

fn refs() -> &'static Mutex<HashMap<usize, BemEntry>> {
    static MAP: OnceLock<Mutex<HashMap<usize, BemEntry>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

pub unsafe extern "win64" fn BemCreateReference(
    iid: *const u8,
    interface_instance: *mut c_void,
    free_callback: usize,
    reference_out: *mut *mut c_void,
) -> HRESULT {
    if reference_out.is_null() {
        return E_POINTER;
    }
    if memory::inaccessible(reference_out as usize, size_of::<*mut c_void>(), true).is_some() {
        return E_POINTER;
    }
    reference_out.write_unaligned(null_mut());
    if iid.is_null() || interface_instance.is_null() {
        return E_INVALIDARG;
    }
    if memory::inaccessible(iid as usize, 16, false).is_some() {
        return E_POINTER;
    }
    if free_callback != 0
        && crate::has_guest_dispatcher()
        && !threadpool::valid_callback(free_callback)
    {
        return E_INVALIDARG;
    }

    let mut iid_bytes = [0u8; 16];
    if memory::read_guest_io_bytes(iid, &mut iid_bytes).is_err() {
        return E_POINTER;
    }

    let raw = heap::alloc_in(heap::process_heap(), size_of::<BemReferenceData>(), true)
        .cast::<BemReferenceData>();
    if raw.is_null() {
        return E_OUTOFMEMORY;
    }
    raw.write_unaligned(BemReferenceData {
        iid: iid_bytes,
        interface_instance,
    });

    refs().lock().unwrap_or_else(|e| e.into_inner()).insert(
        raw as usize,
        BemEntry {
            ref_count: 1,
            interface_instance,
            free_callback,
        },
    );
    reference_out.write_unaligned(raw.cast());
    S_OK
}

pub unsafe extern "win64" fn BemCopyReference(
    reference: *mut c_void,
    copied_out: *mut *mut c_void,
) -> HRESULT {
    if copied_out.is_null() {
        return E_POINTER;
    }
    if memory::inaccessible(copied_out as usize, size_of::<*mut c_void>(), true).is_some() {
        return E_POINTER;
    }
    copied_out.write_unaligned(null_mut());
    if reference.is_null() {
        return E_INVALIDARG;
    }
    let mut map = refs().lock().unwrap_or_else(|e| e.into_inner());
    let Some(entry) = map.get_mut(&(reference as usize)) else {
        return E_INVALIDARG;
    };
    let Some(next) = entry.ref_count.checked_add(1) else {
        return E_OUTOFMEMORY;
    };
    entry.ref_count = next;
    drop(map);
    copied_out.write_unaligned(reference);
    S_OK
}

pub unsafe extern "win64" fn BemFreeReference(reference: *mut c_void) {
    if reference.is_null() {
        return;
    }
    let release = {
        let mut map = refs().lock().unwrap_or_else(|e| e.into_inner());
        let key = reference as usize;
        let Some(entry) = map.get_mut(&key) else {
            return;
        };
        if entry.ref_count > 1 {
            entry.ref_count -= 1;
            None
        } else {
            map.remove(&key)
        }
    };
    if let Some(entry) = release {
        let _ = heap::free_in(heap::process_heap(), 0, reference);
        if entry.free_callback != 0 {
            if crate::has_guest_dispatcher() {
                if threadpool::valid_callback(entry.free_callback) {
                    let _ = crate::call_guest8(
                        entry.free_callback,
                        entry.interface_instance as u64,
                        0,
                        0,
                        0,
                        0,
                        0,
                        0,
                        0,
                    );
                }
            } else if cfg!(test) {
                let cb: unsafe extern "win64" fn(*mut c_void) =
                    std::mem::transmute(entry.free_callback);
                cb(entry.interface_instance);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static FREED_ADDR: AtomicUsize = AtomicUsize::new(0);
    static FREE_COUNT: AtomicUsize = AtomicUsize::new(0);

    unsafe extern "win64" fn test_free(instance: *mut c_void) {
        FREED_ADDR.store(instance as usize, Ordering::SeqCst);
        FREE_COUNT.fetch_add(1, Ordering::SeqCst);
    }

    #[test]
    fn bem_reference_create_copy_and_final_free_invoke_callback_once() {
        unsafe {
            let _: unsafe extern "win64" fn(
                *const u8,
                *mut c_void,
                usize,
                *mut *mut c_void,
            ) -> HRESULT = BemCreateReference;
            let _: unsafe extern "win64" fn(*mut c_void, *mut *mut c_void) -> HRESULT =
                BemCopyReference;
            let _: unsafe extern "win64" fn(*mut c_void) = BemFreeReference;

            let iid = [0x11u8; 16];
            let instance = 0x1234_5678usize as *mut c_void;
            let mut raw = [0xEEu8; 10];
            let odd_out = raw.as_mut_ptr().add(1).cast::<*mut c_void>();

            assert_eq!(
                BemCreateReference(
                    iid.as_ptr(),
                    instance,
                    test_free as *const () as usize,
                    odd_out,
                ),
                S_OK
            );
            let r1 = odd_out.read_unaligned();
            assert!(!r1.is_null());
            assert_eq!(raw[0], 0xEE);
            assert_eq!(raw[9], 0xEE);

            let mut r2: *mut c_void = null_mut();
            assert_eq!(BemCopyReference(r1, &mut r2), S_OK);
            assert_eq!(r2, r1);

            let before = FREE_COUNT.load(Ordering::SeqCst);
            BemFreeReference(r2);
            assert_eq!(FREE_COUNT.load(Ordering::SeqCst), before);
            BemFreeReference(r1);
            assert_eq!(FREE_COUNT.load(Ordering::SeqCst), before + 1);
            assert_eq!(FREED_ADDR.load(Ordering::SeqCst), instance as usize);

            // Second free or copy of freed reference is rejected cleanly.
            BemFreeReference(r1);
            assert_eq!(FREE_COUNT.load(Ordering::SeqCst), before + 1);
            assert_eq!(BemCopyReference(r1, &mut r2), E_INVALIDARG);
            assert!(r2.is_null());
            assert_eq!(
                BemCreateReference(std::ptr::null(), instance, 0, &mut r2),
                E_INVALIDARG
            );
            assert_eq!(
                BemCreateReference(iid.as_ptr(), instance, 0, null_mut()),
                E_POINTER
            );
        }
    }
}
