//! CExecutionEngine::CheckThreadState (1032b4) allocates 0x98 bytes.
//! DeleteTLS (28ca78, 46e8d0) walks 18 values; the trailing word is private.
//! The runtime implements guest fibers on separate host threads, so the
//! private owner follows the fiber. The TEB slot is only a fast-path cache.

use super::valid_engine;
use crate::heap::ProcessView;
use crate::kernel32::memory::callback_generation;
use crate::kernel32::threads::{IsThreadAFiber, TlsGetValue, TlsSetValue};
use crate::kernel32::{guest, threadpool};
use crate::thread::{self, RuntimeTls};
use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::Mutex;

const SLOTS: usize = 18;
const STRESS_LOG: usize = 5;
const DEBUG_STATE: usize = 9;
static MASTER: RuntimeTls = RuntimeTls::new();
static FIBER_INDEX: Mutex<Option<u32>> = Mutex::new(None);

#[derive(Clone, Copy)]
struct Callback {
    address: usize,
    generation: Option<u64>,
}

static CALLBACKS: Mutex<[Option<Callback>; SLOTS]> = Mutex::new([None; SLOTS]);

thread_local! {
    static RECORD: RefCell<Option<ProcessView>> = const { RefCell::new(None) };
    static DRAINING: Cell<bool> = const { Cell::new(false) };
}

fn indices() -> Option<(u32, u32)> {
    let index = MASTER.index()?;
    let mut fiber = thread::defer_lock(&FIBER_INDEX);
    if fiber.is_none() {
        *fiber = thread::reserve_runtime_fls(retire_thread);
    }
    Some((index, (*fiber)?))
}

unsafe fn state(create: bool) -> Option<*mut usize> {
    let (index, fiber) = indices()?;
    // A thread converted to a fiber may still have its original record in
    // the shared TEB. Never treat that cache as another fiber's record.
    let is_fiber = IsThreadAFiber() != 0;
    let cached = if is_fiber {
        null_mut()
    } else {
        TlsGetValue(index)
    };
    RECORD.with_borrow_mut(|record| {
        let owned = record.as_ref().map_or(null_mut(), ProcessView::as_ptr);
        // During FLS teardown the OS already removed the value. The
        // callback can still access its own private record until it returns.
        if (!cached.is_null() && cached != owned)
            || (!DRAINING.get() && thread::fls_get(fiber) != owned as usize)
        {
            return None;
        }
        if create && record.is_none() {
            let block = ProcessView::new(0x98)?;
            thread::fls_set(fiber, block.as_ptr() as usize);
            *record = Some(block);
        }
        let ptr = record.as_ref()?.as_ptr().cast::<usize>();
        // 10333f..10340e: unmanaged pre-start calls keep data in FLS
        // unless slot 13's low nibble permits the TLS fast path.
        if cached.is_null()
            && !is_fiber
            && (crate::misc::mscoree::runtime_started() || ptr.add(13).read_unaligned() & 15 != 0)
        {
            TlsSetValue(index, ptr.cast());
        }
        Some(ptr)
    })
}

unsafe extern "win64" fn associate(this: *mut c_void, slot: u32, address: usize) {
    let slot = slot as usize;
    if !valid_engine(this) || slot >= SLOTS {
        return;
    }
    let _defer = thread::TerminateDeferGuard::enter();
    let callback = if address == 0 {
        None
    } else {
        let generation = callback_generation(address);
        if !threadpool::valid_callback(address)
            || (generation.is_none() && crate::has_guest_dispatcher())
        {
            return;
        }
        Some(Callback {
            address,
            generation,
        })
    };
    if state(true).is_some() && slot != STRESS_LOG && slot != DEBUG_STATE {
        thread::defer_lock(&CALLBACKS)[slot] = callback;
    }
}

unsafe extern "win64" fn master_index(this: *mut c_void) -> u32 {
    if !valid_engine(this) {
        return thread::TLS_OUT_OF_INDEXES;
    }
    let _ = state(false);
    indices().map_or(thread::TLS_OUT_OF_INDEXES, |(index, _)| index)
}

unsafe fn value(this: *mut c_void, slot: u32) -> Option<usize> {
    if !valid_engine(this) || slot as usize >= SLOTS {
        return None;
    }
    Some(state(false)?.add(slot as usize).read_unaligned())
}

unsafe extern "win64" fn get(this: *mut c_void, slot: u32) -> *mut c_void {
    value(this, slot).unwrap_or_default() as _
}

unsafe extern "win64" fn check(this: *mut c_void, slot: u32, out: *mut *mut c_void) -> i32 {
    // d457c / 46b470: a present record with a NULL value still returns TRUE.
    let Some(v) = value(this, slot) else { return 0 };
    guest::write(out, &v.to_ne_bytes()).is_ok() as i32
}

unsafe extern "win64" fn set(this: *mut c_void, slot: u32, value: *mut c_void) {
    if !valid_engine(this) || slot as usize >= SLOTS {
        return;
    }
    let _defer = thread::TerminateDeferGuard::enter();
    if let Some(ptr) = state(true) {
        ptr.add(slot as usize).write_unaligned(value as usize);
    }
}

unsafe extern "win64" fn detaching(_this: *mut c_void) {
    // 571ae0 passes NULL to ThreadDetaching (273dc4). Only the real
    // FlsCallback (5718f0) passes the record to DeleteTLS.
}

pub(super) const METHODS: [crate::Ptr; 6] = [
    crate::Ptr(associate as *const ()),
    crate::Ptr(master_index as *const ()),
    crate::Ptr(get as *const ()),
    crate::Ptr(check as *const ()),
    crate::Ptr(set as *const ()),
    crate::Ptr(detaching as *const ()),
];

unsafe extern "win64" fn retire_thread(value: *mut c_void) {
    let Some(ptr) = RECORD.with_borrow(|r| r.as_ref().map(ProcessView::as_ptr)) else {
        return;
    };
    if ptr != value || DRAINING.replace(true) {
        return;
    }
    // Clear each value before the call. A callback can populate earlier
    // slots, unregister itself, or reenter FLS teardown. Bound replenishment.
    for pass in 0..32 {
        let mut called = false;
        for i in 0..SLOTS {
            let Some(cb) = thread::defer_lock(&CALLBACKS)[i] else {
                continue;
            };
            unsafe {
                let slot = ptr.cast::<usize>().add(i);
                let arg = slot.read_unaligned();
                if arg == 0 {
                    continue;
                }
                slot.write_unaligned(0);
                if threadpool::valid_callback(cb.address)
                    && callback_generation(cb.address) == cb.generation
                {
                    crate::call_guest8(cb.address, arg as u64, 0, 0, 0, 0, 0, 0, 0);
                    called = true;
                }
            }
        }
        if !called {
            break;
        }
        if pass == 31 {
            log::warn!("CLR TLS callback drain reached its 32-pass limit");
        }
    }
    if let Some(index) = MASTER.index() {
        unsafe {
            if TlsGetValue(index) == ptr {
                TlsSetValue(index, null_mut());
            }
        }
    }
    RECORD.take();
    DRAINING.set(false);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn present_null_value_differs_from_missing_record_and_forged_cache() {
        unsafe {
            let ee = super::super::IEE();
            let mut out = ee;
            assert_eq!(check(ee, 0, &mut out), 0);
            assert_eq!(out, ee);
            set(ee, 1, ee);
            assert_eq!(check(ee, 0, &mut out), 1);
            assert!(out.is_null());
            let index = master_index(ee);
            assert!(!thread::tls_free(index));
            assert_ne!(TlsSetValue(index, ee), 0);
            set(ee, 1, null_mut());
            assert!(get(ee, 1).is_null());
            assert_ne!(TlsSetValue(index, null_mut()), 0);
            detaching(ee);
            assert_eq!(get(ee, 1), ee);
            assert_eq!(check(ee, SLOTS as u32, &mut out), 0);
            let (_, fiber) = indices().unwrap();
            assert!(!thread::fls_free(fiber));
            assert_ne!(thread::fls_get(fiber), 0);
            thread::run_fls_callbacks();
            assert_eq!(check(ee, 1, &mut out), 0);
        }
    }
}
