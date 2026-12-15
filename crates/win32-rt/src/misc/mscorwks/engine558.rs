//! Workstation CLR 2.0, AMD64 mscorwks.dll SHA-256
//! 06e118566b34819468ddb6a22fc6d3a18f00c4869f327f70dae3e199217340c8.
//! IEE (2aadf8) returns a process singleton, not a managed runtime host.
//! Its primary and secondary vtables (5ca70, 5cb70) have 31 and 14 slots.
//! Do not use the later clr.dll layout for this export.

mod memory;
mod sync;
mod tls;
pub(crate) use sync::abandon_mutexes;

use crate::com::{self, guid, Guid, IID_IUnknown};
use crate::kernel32::guest;
use crate::types::{E_NOINTERFACE, E_POINTER, HRESULT, S_OK};
use crate::Ptr;
use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::Once;

const ENGINE: Guid = guid("7af02dac-2a33-494b-a09f-25e00a93c6f8");
const MEMORY: Guid = guid("17713b61-b59f-4e13-baaf-91623dc8adc0");
const UNKNOWN: [Ptr; 3] = [
    Ptr(query as *const ()),
    Ptr(singleton_ref as *const ()),
    Ptr(singleton_ref as *const ()),
];

// Keep the shell and both vtables in read-only storage. This singleton
// has no mutable reference count and never needs a writable guest header.
#[repr(C)]
struct EngineTable {
    unknown: [Ptr; 3],
    tls: [Ptr; 6],
    sync: [Ptr; 20],
    allocation: Ptr,
    exception: Ptr,
}

#[repr(C)]
struct MemoryTable {
    unknown: [Ptr; 3],
    memory: [Ptr; 11],
}

const _: () = assert!(size_of::<EngineTable>() == 31 * 8 && size_of::<MemoryTable>() == 14 * 8);
static PRIMARY: EngineTable = EngineTable {
    unknown: UNKNOWN,
    tls: tls::METHODS,
    sync: sync::METHODS,
    allocation: Ptr(allocation_disallowed as *const ()),
    exception: Ptr(last_exception as *const ()),
};
static SECONDARY: MemoryTable = MemoryTable {
    unknown: UNKNOWN,
    memory: memory::METHODS,
};
static OBJECT: [Ptr; 2] = [
    Ptr(std::ptr::addr_of!(PRIMARY).cast()),
    Ptr(std::ptr::addr_of!(SECONDARY).cast()),
];

// Never trust a vtable pointer as proof that this is our singleton.
fn valid_engine(this: *mut c_void) -> bool {
    OBJECT.as_ptr().cast_mut().cast::<c_void>() == this
}

fn valid_memory(this: *mut c_void) -> bool {
    OBJECT.as_ptr().wrapping_add(1).cast_mut().cast::<c_void>() == this
}

// QueryInterface 221e70 / 457760; the memory adjustor (444ee8) subtracts 8.
unsafe extern "win64" fn query(
    this: *mut c_void,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if !valid_engine(this) && !valid_memory(this) {
        return E_POINTER;
    }
    let id = guest::read::<16>(iid.cast()).map(Guid::from_bytes);
    let (result, hr) = match id {
        Ok(ENGINE | IID_IUnknown) => (OBJECT.as_ptr() as usize, S_OK),
        Ok(MEMORY) => (OBJECT.as_ptr().add(1) as usize, S_OK),
        Ok(_) => (0, E_NOINTERFACE),
        Err(_) => (0, E_POINTER),
    };
    if guest::write(out, &result.to_ne_bytes()).is_err() {
        E_POINTER
    } else {
        hr
    }
}

// Both methods fold to RVA 503b90. Releasing either interface cannot
// destroy the singleton or invalidate the other interface.
unsafe extern "win64" fn singleton_ref(this: *mut c_void) -> u32 {
    (valid_engine(this) || valid_memory(this)) as u32
}

unsafe extern "win64" fn allocation_disallowed(this: *mut c_void) -> i32 {
    // 4ff510: no GC allocation prohibition for an unmanaged caller.
    (!valid_engine(this)) as i32
}

unsafe extern "win64" fn last_exception(this: *mut c_void, out: *mut *mut c_void) {
    // 57dc20 -> 57b330: GetThread() == NULL outside the managed EE.
    if valid_engine(this) {
        let _ = guest::write(out, &0usize.to_ne_bytes());
    }
}

pub unsafe extern "win64" fn IEE() -> *mut c_void {
    if crate::shadow::heap_on() {
        return null_mut();
    }
    static REGISTER: Once = Once::new();
    let _defer = crate::thread::TerminateDeferGuard::enter();
    REGISTER.call_once(|| {
        com::register_static_ptr_slice(&UNKNOWN);
        com::register_static_ptr_slice(&PRIMARY.tls);
        com::register_static_ptr_slice(&PRIMARY.sync);
        com::register_static_ptr_slice(&[PRIMARY.allocation, PRIMARY.exception]);
        com::register_static_ptr_slice(&SECONDARY.memory);
    });
    OBJECT.as_ptr().cast_mut().cast()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_interfaces_share_identity_and_reject_a_copied_shell() {
        unsafe {
            let engine = IEE();
            assert!(valid_engine(engine));
            let mut memory = null_mut();
            assert_eq!(query(engine, &MEMORY, &mut memory), S_OK);
            assert!(valid_memory(memory));
            let mut out = null_mut();
            assert_eq!(query(memory, &IID_IUnknown, &mut out), S_OK);
            assert_eq!(out, engine);
            assert_eq!(query(memory, &Guid::ZERO, &mut out), E_NOINTERFACE);
            assert!(out.is_null());
            assert_eq!(query(engine, &ENGINE, null_mut()), E_POINTER);
            let mut copy = OBJECT;
            assert_eq!(
                query(copy.as_mut_ptr().cast(), &ENGINE, &mut out),
                E_POINTER
            );
            assert_eq!(singleton_ref(memory), 1);
            assert_eq!(engine, IEE());
        }
    }
}
