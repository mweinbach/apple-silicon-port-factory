//! Synchronous COM cancellation. The public API and the ICancelMethodCalls
//! vtable follow combaseapi.h and objidlbase.idl. A custom marshaler supplies
//! the client-side stack, and separately installs a server call context.
//! See Microsoft Learn, CoSetCancelObject, CoGetCancelObject and CoTestCancel.

use super::{
    interface::method, lifecycle::observer, ole32, CALL_CANCEL_DEPTH, CALL_CONTEXT,
    CO_E_CANCEL_DISABLED, CO_E_NOTINITIALIZED,
};
use crate::com::{guid, ComPtr, Guid};
use crate::kernel32::memory::inaccessible;
use crate::types::*;
use std::cell::Cell;
use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::{Arc, Mutex};

const IID_CANCEL: Guid = guid("00000029-0000-0000-c000-000000000046");
const E_ACCESSDENIED: HRESULT = 0x8007_0005u32 as i32;

struct Pending {
    tid: u32,
    enabled: bool,
    // Cross-thread lookups pin a reference without calling into the guest
    // while the stack lock is held. The proxy owns thread-safe cancellation.
    target: Arc<ComPtr>,
}

static CALLS: Mutex<Vec<Pending>> = Mutex::new(Vec::new());

thread_local! {
    static BLOCKED: Cell<bool> = const { Cell::new(false) };
    static EPOCH: Cell<u64> = const { Cell::new(0) };
}

fn pop(tid: u32) -> Option<Pending> {
    let mut calls = CALLS.lock().unwrap();
    let at = calls.iter().rposition(|entry| entry.tid == tid)?;
    Some(calls.remove(at))
}

pub(in crate::misc) fn clear_thread() {
    let tid = crate::teb::thread_id();
    let blocked = BLOCKED.replace(true);
    EPOCH.set(EPOCH.get().wrapping_add(1));
    while let Some(entry) = pop(tid) {
        drop(entry);
    }
    CALL_CANCEL_DEPTH.set(0);
    CALL_CONTEXT.set(null_mut());
    super::ole_tls::refresh();
    BLOCKED.set(blocked);
}

pub unsafe extern "win64" fn CoSetCancelObject(object: *mut c_void) -> HRESULT {
    if ole32::thread_state_closing() {
        return CO_E_NOTINITIALIZED;
    }
    if BLOCKED.replace(true) {
        return E_ACCESSDENIED;
    }
    let tid = crate::teb::thread_id();
    let result = if object.is_null() {
        match pop(tid) {
            Some(_) => S_OK,
            None => E_FAIL,
        }
    } else {
        // Take the enabled state at the time of the call. Changes by a
        // nested call or by QueryInterface do not affect a pending call.
        let epoch = EPOCH.get();
        let enabled = CALL_CANCEL_DEPTH.get() != 0;
        match observer(object, &IID_CANCEL, 4) {
            Err(hr) => hr,
            Ok(_) if EPOCH.get() != epoch => CO_E_NOTINITIALIZED,
            Ok(object) => {
                let target = Arc::new(object);
                let mut calls = CALLS.lock().unwrap();
                if calls.try_reserve(1).is_err() {
                    E_OUTOFMEMORY
                } else {
                    calls.push(Pending {
                        tid,
                        enabled,
                        target,
                    });
                    S_OK
                }
            }
        }
    };
    BLOCKED.set(false);
    result
}

unsafe fn query(tid: u32, iid: &Guid) -> Result<ComPtr, HRESULT> {
    let tid = if tid == 0 {
        crate::teb::thread_id()
    } else {
        tid
    };
    let target = {
        let calls = CALLS.lock().unwrap();
        let entry = calls
            .iter()
            .rev()
            .find(|entry| entry.tid == tid)
            .ok_or(E_NOINTERFACE)?;
        if !entry.enabled {
            return Err(CO_E_CANCEL_DISABLED);
        }
        Arc::clone(&entry.target)
    };
    observer(target.as_ptr(), iid, if *iid == IID_CANCEL { 4 } else { 2 })
}

pub unsafe extern "win64" fn CoGetCancelObject(
    tid: u32,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() || inaccessible(out as usize, 8, true).is_some() {
        return E_POINTER;
    }
    out.write_unaligned(null_mut());
    if iid.is_null() || inaccessible(iid as usize, 16, false).is_some() {
        return E_INVALIDARG;
    }
    match query(tid, &iid.read_unaligned()) {
        Ok(result) => {
            out.write_unaligned(result.into_raw());
            S_OK
        }
        Err(hr) => hr,
    }
}

pub unsafe extern "win64" fn CoCancelCall(tid: u32, timeout_seconds: u32) -> HRESULT {
    let target = match query(tid, &IID_CANCEL) {
        Ok(t) => t,
        Err(hr) => return hr,
    };
    match method(target.as_ptr(), 3) {
        Ok(cancel) => crate::call_guest8(
            cancel,
            target.as_ptr() as u64,
            timeout_seconds as u64,
            0,
            0,
            0,
            0,
            0,
            0,
        ) as HRESULT,
        Err(hr) => hr,
    }
}

pub unsafe extern "win64" fn CoTestCancel() -> HRESULT {
    let mut object = null_mut();
    let hr = super::CoGetCallContext(&IID_CANCEL, &mut object);
    if hr < 0 {
        return hr;
    }
    if object.is_null() {
        return E_NOINTERFACE;
    }
    if let Err(hr) = method(object, 2) {
        return hr;
    }
    let _owned = ComPtr::from_raw(object);
    match method(object, 4) {
        Ok(test) => crate::call_guest8(test, object as u64, 0, 0, 0, 0, 0, 0, 0) as HRESULT,
        Err(hr) => hr,
    }
}

#[cfg(test)]
mod tests {
    use super::super::{
        CoDisableCallCancellation, CoEnableCallCancellation, CoSwitchCallContext,
        RPC_E_CALL_COMPLETE,
    };
    use super::*;
    use crate::com::{
        com_add_ref, com_call_release, com_release, qi_helper, register_vtable_once, ComObj,
        IID_IUnknown,
    };
    use std::sync::{
        atomic::{AtomicU32, Ordering::SeqCst},
        OnceLock,
    };

    const CANCELED: HRESULT = 0x8001_0002u32 as i32;
    const PENDING: HRESULT = 0x8001_0115u32 as i32;

    #[derive(Default)]
    struct State {
        seconds: AtomicU32,
        calls: AtomicU32,
    }

    unsafe extern "win64" fn qi(
        this: *mut ComObj<State>,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        qi_helper(this, iid, out, &[IID_CANCEL])
    }
    unsafe extern "win64" fn cancel(this: *mut ComObj<State>, seconds: u32) -> HRESULT {
        let s = ComObj::inner(this);
        s.seconds.store(seconds, SeqCst);
        if s.calls.fetch_add(1, SeqCst) == 0 {
            S_OK
        } else {
            CANCELED
        }
    }
    unsafe extern "win64" fn test(this: *mut ComObj<State>) -> HRESULT {
        if ComObj::inner(this).calls.load(SeqCst) == 0 {
            PENDING
        } else {
            CANCELED
        }
    }

    unsafe fn new_object() -> *mut ComObj<State> {
        static TABLE: OnceLock<[usize; 5]> = OnceLock::new();
        let table = register_vtable_once(&TABLE, || {
            [
                qi as *const () as usize,
                com_add_ref::<State> as *const () as usize,
                com_release::<State> as *const () as usize,
                cancel as *const () as usize,
                test as *const () as usize,
            ]
        });
        ComObj::new(table, State::default())
    }

    #[test]
    fn cancellation_uses_innermost_call_and_preserves_enable_state() {
        std::thread::spawn(|| unsafe {
            let outer = new_object();
            let inner = new_object();
            assert_eq!(ole32::CoInitializeEx(null_mut(), 0), S_OK);
            assert_eq!(CoCancelCall(0, 0), E_NOINTERFACE);
            assert_eq!(CoEnableCallCancellation(inner.cast()), E_INVALIDARG);
            assert_eq!(CoSetCancelObject(outer.cast()), S_OK);
            assert_eq!(CoEnableCallCancellation(null_mut()), S_OK);
            assert_eq!(CoCancelCall(0, 0), CO_E_CANCEL_DISABLED);
            assert_eq!(CoSetCancelObject(inner.cast()), S_OK);
            assert_eq!(CoDisableCallCancellation(null_mut()), S_OK);
            assert_eq!(ComObj::ref_count(inner), 2);
            let mut bytes = [0xa5u8; 10];
            let out = bytes.as_mut_ptr().add(1).cast::<*mut c_void>();
            assert_eq!(CoGetCancelObject(0, &Guid::default(), out), E_NOINTERFACE);
            assert!(out.read_unaligned().is_null());
            assert_eq!(CoGetCancelObject(0, &IID_IUnknown, out), S_OK);
            assert_eq!(out.read_unaligned(), inner.cast());
            assert_eq!(com_call_release(out.read_unaligned()), 2);
            assert_eq!((bytes[0], bytes[9]), (0xa5, 0xa5));
            assert_eq!(CoTestCancel(), RPC_E_CALL_COMPLETE);
            let mut old = null_mut();
            assert_eq!(CoSwitchCallContext(inner.cast(), &mut old), S_OK);
            assert_eq!(CoTestCancel(), PENDING);
            let tid = crate::teb::thread_id();
            std::thread::spawn(move || {
                assert_eq!(CoCancelCall(0, 99), E_NOINTERFACE);
                assert_eq!(CoCancelCall(tid, u32::MAX), S_OK);
            })
            .join()
            .unwrap();
            assert_eq!(ComObj::inner(inner).seconds.load(SeqCst), u32::MAX);
            assert_eq!(CoTestCancel(), CANCELED);
            assert_eq!(CoCancelCall(0, 21), CANCELED);
            assert_eq!(CoSwitchCallContext(old, &mut old), S_OK);
            assert_eq!(old, inner.cast());
            assert_eq!(CoSetCancelObject(null_mut()), S_OK);
            assert_eq!(ComObj::ref_count(inner), 1);
            assert_eq!(CoCancelCall(tid, 1), CO_E_CANCEL_DISABLED);
            assert_eq!(CoEnableCallCancellation(null_mut()), S_OK);
            ole32::CoUninitialize();
            assert_eq!(CoCancelCall(0, 1), E_NOINTERFACE);
            assert_eq!(CoDisableCallCancellation(null_mut()), CO_E_CANCEL_DISABLED);
            assert_eq!(ComObj::inner(outer).calls.load(SeqCst), 0);
            assert_eq!(com_release(inner), 0);
            assert_eq!(com_release(outer), 0);
        })
        .join()
        .unwrap();
    }
}
