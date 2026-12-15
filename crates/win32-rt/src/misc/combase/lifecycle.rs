//! COM initialization observers, apartment shutdown and class suspension.
//! Adapted from Wine 12.0-rc2 dlls/combase/{combase,roapi}.c,
//! dlls/ole32/tests/{compobj,marshal}.c and include/{objbase.h,objidl.idl}.
//! Copyright 2004-2006 Robert Shearman for CodeWeavers, 2005 Juan Lang,
//! 2014 Martin Storsjo and 2016 Michael Müller.
//! SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! RoUnregisterForApartmentShutdown's opaque handle and Win64 signature
//! follow the MinGW-w64 roapi.h declaration. The Wine spec has only a stub.

use super::{current_apartment_id, interface, ole32, ApartmentId, CO_E_NOTINITIALIZED};
use crate::com::{com_call_qi, com_call_release, com_call_slot_raw, guid, ComPtr, Guid};
use crate::kernel32::memory::inaccessible;
use crate::kernel32::threads::GetCurrentThreadId;
use crate::types::*;
use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::ptr::null_mut;
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

const IID_SPY: Guid = guid("00000034-0000-0000-c000-000000000046");
const IID_SHUTDOWN: Guid = guid("a2f05a09-27a2-42b5-bc0e-ac163ef49d9b");

pub(super) unsafe fn observer(
    object: *mut c_void,
    iid: &Guid,
    last: usize,
) -> Result<ComPtr, HRESULT> {
    interface::method(object, 0)?;
    let mut result = null_mut();
    let hr = com_call_qi(object, iid, &mut result);
    if hr < 0 {
        return Err(hr);
    }
    if result.is_null() {
        return Err(E_NOINTERFACE);
    }
    // A malformed QI result must not be handed to an unchecked Release.
    interface::method(result, 2)?;
    let result = ComPtr::from_raw(result).ok_or(E_NOINTERFACE)?;
    for slot in 1..=last {
        interface::method(result.as_ptr(), slot)?;
    }
    Ok(result)
}

struct Spy {
    object: *mut c_void,
    id: u32,
    active: Cell<bool>,
}

impl Drop for Spy {
    fn drop(&mut self) {
        // The runtime explicitly unregisters on guest thread exit before
        // DLL_THREAD_DETACH. Never invoke a guest callback from a late
        // native TLS destructor if a host embedder skipped that hook.
        if !self.active.get() {
            unsafe {
                com_call_release(self.object);
            }
        }
    }
}

thread_local! {
    static SPIES: RefCell<Vec<Rc<Spy>>> = const { RefCell::new(Vec::new()) };
}

pub unsafe extern "win64" fn CoRegisterInitializeSpy(
    object: *mut c_void,
    cookie: *mut u64,
) -> HRESULT {
    if object.is_null() || cookie.is_null() || inaccessible(cookie as usize, 8, true).is_some() {
        return E_INVALIDARG;
    }
    if ole32::thread_state_closing() {
        return CO_E_NOTINITIALIZED;
    }
    let spy = match observer(object, &IID_SPY, 6) {
        Ok(spy) => spy,
        Err(hr) => return hr,
    };
    let id = SPIES.with(|list| {
        let mut list = list.borrow_mut();
        let mut id = 0;
        while list.iter().any(|e| e.id == id) {
            id += 1;
        }
        list.insert(
            0,
            Rc::new(Spy {
                object: spy.into_raw(),
                id,
                active: Cell::new(true),
            }),
        );
        id
    });
    cookie.write_unaligned((GetCurrentThreadId() as u64) << 32 | id as u64);
    S_OK
}

pub unsafe extern "win64" fn CoRevokeInitializeSpy(cookie: u64) -> HRESULT {
    if (cookie >> 32) as u32 != GetCurrentThreadId() {
        return E_INVALIDARG;
    }
    let removed = SPIES.with(|list| {
        let mut list = list.borrow_mut();
        let index = list.iter().position(|e| e.id == cookie as u32)?;
        Some(list.remove(index))
    });
    let Some(spy) = removed else {
        return E_INVALIDARG;
    };
    spy.active.set(false);
    drop(spy);
    S_OK
}

pub(in crate::misc) fn clear_thread() {
    let observers = SPIES.with(|spies| spies.take());
    for spy in &observers {
        spy.active.set(false);
    }
    drop(observers);
}

// Each callback can register or revoke observers and can initialize COM
// again. Take a refcounted snapshot, then skip observers already revoked.
pub(in crate::misc) unsafe fn notify(
    slot: usize,
    flags: u32,
    refs: u32,
    mut hr: HRESULT,
) -> HRESULT {
    if slot == 4 && hr == S_FALSE && refs > 1 {
        super::tracing522::trace_coinitialize_reinit(flags, ole32::thread_snapshot().2, hr);
    }
    let current = SPIES.with(|list| list.borrow().clone());
    for entry in current {
        if !entry.active.get() {
            continue;
        }
        let args = match slot {
            3 => [flags as u64, refs as u64, 0],
            4 => [hr as u32 as u64, flags as u64, refs as u64],
            5 | 6 => [refs as u64, 0, 0],
            _ => return E_INVALIDARG,
        };
        let status = com_call_slot_raw(entry.object, slot, &args);
        if slot == 4 {
            if let Some(value) = status {
                hr = value as i32;
            }
        }
    }
    hr
}

struct Shutdown {
    owner: ApartmentId,
    cookie: usize,
    callback: ComPtr,
}

static SHUTDOWN: Mutex<Vec<Shutdown>> = Mutex::new(Vec::new());

pub unsafe extern "win64" fn RoRegisterForApartmentShutdown(
    object: *mut c_void,
    identifier: *mut u64,
    cookie: *mut *mut c_void,
) -> HRESULT {
    if object.is_null()
        || identifier.is_null()
        || cookie.is_null()
        || inaccessible(identifier as usize, 8, true).is_some()
        || inaccessible(cookie as usize, 8, true).is_some()
    {
        return E_INVALIDARG;
    }
    let Some(owner) = current_apartment_id() else {
        return CO_E_NOTINITIALIZED;
    };
    if ole32::thread_state_closing() {
        return CO_E_NOTINITIALIZED;
    }
    let callback = match observer(object, &IID_SHUTDOWN, 3) {
        Ok(callback) => callback,
        Err(hr) => return hr,
    };
    static NEXT: AtomicUsize = AtomicUsize::new(1);
    let key = NEXT.fetch_add(1, Ordering::Relaxed);
    let mut callbacks = SHUTDOWN.lock().unwrap_or_else(|e| e.into_inner());
    if current_apartment_id() != Some(owner) {
        return CO_E_NOTINITIALIZED;
    }
    callbacks.push(Shutdown {
        owner,
        cookie: key,
        callback,
    });
    identifier.write_unaligned(owner.number());
    cookie.write_unaligned(key as *mut c_void);
    S_OK
}

pub unsafe extern "win64" fn RoUnregisterForApartmentShutdown(cookie: *mut c_void) -> HRESULT {
    if cookie.is_null() {
        return E_INVALIDARG;
    }
    let Some(owner) = current_apartment_id() else {
        return CO_E_NOTINITIALIZED;
    };
    let registration = {
        let mut callbacks = SHUTDOWN.lock().unwrap_or_else(|e| e.into_inner());
        let Some(index) = callbacks
            .iter()
            .position(|r| r.owner == owner && r.cookie == cookie as usize)
        else {
            return E_INVALIDARG;
        };
        callbacks.remove(index)
    };
    drop(registration);
    S_OK
}

pub(super) fn uninitialize(owner: ApartmentId) {
    let registrations = {
        let mut callbacks = SHUTDOWN.lock().unwrap_or_else(|e| e.into_inner());
        let mut retired = Vec::new();
        for i in (0..callbacks.len()).rev() {
            if callbacks[i].owner == owner {
                retired.push(callbacks.remove(i));
            }
        }
        retired
    };
    for item in registrations {
        unsafe {
            com_call_slot_raw(item.callback.as_ptr(), 3, &[owner.number()]);
        }
    }
}

pub unsafe extern "win64" fn CoSuspendClassObjects() -> HRESULT {
    ole32::suspend_class_objects(true);
    S_OK
}

pub unsafe extern "win64" fn CoResumeClassObjects() -> HRESULT {
    ole32::suspend_class_objects(false);
    S_OK
}

#[cfg(test)]
mod tests {
    use super::super::{
        CoDecrementMTAUsage, CoIncrementMTAUsage, CoInitializeEx, CoUninitialize,
        RoGetApartmentIdentifier,
    };
    use super::*;
    use crate::com::{
        com_add_ref, com_release, qi_helper, register_vtable, ComObj, IID_IClassFactory,
    };
    use std::sync::atomic::AtomicU64;

    #[derive(Default)]
    struct Events {
        calls: RefCell<Vec<(u8, u32, u32, HRESULT)>>,
        revoke: Cell<Option<u64>>,
        revoked: Cell<HRESULT>,
        change_success: Cell<bool>,
    }

    unsafe extern "win64" fn query_spy(
        this: *mut ComObj<Events>,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        qi_helper(this, iid, out, &[IID_SPY])
    }

    unsafe extern "win64" fn pre(this: *mut ComObj<Events>, flags: u32, refs: u32) -> HRESULT {
        ComObj::inner(this)
            .calls
            .borrow_mut()
            .push((3, flags, refs, S_OK));
        E_FAIL // PreInitialize's return value does not override the actual result.
    }

    unsafe extern "win64" fn post(
        this: *mut ComObj<Events>,
        hr: HRESULT,
        flags: u32,
        refs: u32,
    ) -> HRESULT {
        let events = ComObj::inner(this);
        events.calls.borrow_mut().push((4, flags, refs, hr));
        if hr == S_OK && events.change_success.get() {
            S_FALSE
        } else {
            hr
        }
    }

    unsafe extern "win64" fn pre_exit(this: *mut ComObj<Events>, refs: u32) -> HRESULT {
        let events = ComObj::inner(this);
        events.calls.borrow_mut().push((5, 0, refs, S_OK));
        if let Some(cookie) = events.revoke.take() {
            events.revoked.set(CoRevokeInitializeSpy(cookie));
        }
        S_OK
    }

    unsafe extern "win64" fn post_exit(this: *mut ComObj<Events>, refs: u32) -> HRESULT {
        ComObj::inner(this)
            .calls
            .borrow_mut()
            .push((6, 0, refs, S_OK));
        S_OK
    }

    #[test]
    fn spies_follow_ole_and_com_depth_and_may_revoke_other_spies() {
        unsafe {
            let vtable = register_vtable([
                query_spy as *const () as usize,
                com_add_ref::<Events> as *const () as usize,
                com_release::<Events> as *const () as usize,
                pre as *const () as usize,
                post as *const () as usize,
                pre_exit as *const () as usize,
                post_exit as *const () as usize,
            ]);
            let a = ComObj::new(vtable.as_ptr(), Events::default());
            let b = ComObj::new(vtable.as_ptr(), Events::default());
            let mut bytes = [0xa5u8; 10];
            let unaligned = bytes.as_mut_ptr().add(1).cast::<u64>();
            let mut other = 0;
            let register: unsafe extern "win64" fn(*mut c_void, *mut u64) -> HRESULT =
                CoRegisterInitializeSpy;
            let revoke: unsafe extern "win64" fn(u64) -> HRESULT = CoRevokeInitializeSpy;
            assert_eq!(register(null_mut(), unaligned), E_INVALIDARG);
            assert_eq!(register(a.cast(), unaligned), S_OK);
            assert_eq!((bytes[0], bytes[9]), (0xa5, 0xa5));
            let cookie = unaligned.read_unaligned();
            assert_eq!(cookie >> 32, u64::from(GetCurrentThreadId()));
            assert_eq!(register(b.cast(), &mut other), S_OK);
            assert_ne!(cookie, other);
            assert_eq!(revoke(cookie ^ (1u64 << 32)), E_INVALIDARG);
            assert_eq!(ComObj::ref_count(a), 2);
            let ea = ComObj::inner(a);
            let eb = ComObj::inner(b);
            eb.change_success.set(true);
            assert_eq!(ole32::OleInitialize(null_mut()), S_OK);
            let mut id = 0;
            assert_eq!(RoGetApartmentIdentifier(&mut id), S_OK);
            assert_ne!(id, 0);
            assert_eq!(CoInitializeEx(null_mut(), 2), S_FALSE);
            let changed = 0x8001_0106u32 as i32;
            assert_eq!(CoInitializeEx(null_mut(), 0), changed);
            assert_eq!(
                &*ea.calls.borrow(),
                &[
                    (3, 2, 0, S_OK),
                    (4, 2, 1, S_FALSE),
                    (3, 2, 1, S_OK),
                    (4, 2, 2, S_FALSE),
                    (3, 0, 2, S_OK),
                    (4, 0, 2, changed)
                ]
            );
            assert_eq!(eb.calls.borrow()[1], (4, 2, 1, S_OK));
            eb.revoke.set(Some(cookie));
            eb.revoked.set(E_FAIL);
            CoUninitialize();
            assert_eq!(eb.revoked.get(), S_OK);
            assert_eq!(ea.calls.borrow().len(), 6);
            assert_eq!(ComObj::ref_count(a), 1);
            assert_eq!(revoke(cookie), E_INVALIDARG);
            ole32::OleUninitialize();
            CoUninitialize();
            assert_eq!(
                &eb.calls.borrow()[6..],
                &[
                    (5, 0, 2, S_OK),
                    (6, 0, 1, S_OK),
                    (5, 0, 1, S_OK),
                    (6, 0, 0, S_OK),
                    (5, 0, 0, S_OK),
                    (6, 0, 0, S_OK)
                ]
            );
            assert_eq!(revoke(other), S_OK);
            assert_eq!(ComObj::release(a), 0);
            assert_eq!(ComObj::release(b), 0);
        }
    }

    unsafe extern "win64" fn query_shutdown(
        this: *mut ComObj<AtomicU64>,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        qi_helper(this, iid, out, &[IID_SHUTDOWN])
    }

    unsafe extern "win64" fn on_shutdown(this: *mut ComObj<AtomicU64>, id: u64) {
        ComObj::inner(this).store(id, Ordering::Release);
    }

    #[test]
    fn shutdown_cookie_and_callback_follow_the_shared_mta_lifetime() {
        unsafe {
            let vtable = register_vtable([
                query_shutdown as *const () as usize,
                com_add_ref::<AtomicU64> as *const () as usize,
                com_release::<AtomicU64> as *const () as usize,
                on_shutdown as *const () as usize,
            ]);
            let object = ComObj::new(vtable.as_ptr(), AtomicU64::new(0));
            let mut id = 0;
            let mut cookie = null_mut();
            assert_eq!(
                RoRegisterForApartmentShutdown(object.cast(), &mut id, &mut cookie),
                CO_E_NOTINITIALIZED
            );
            assert_eq!(ole32::CoInitializeEx(null_mut(), 0), S_OK);
            let mut usage = null_mut();
            assert_eq!(CoIncrementMTAUsage(&mut usage), S_OK);
            assert_eq!(
                RoRegisterForApartmentShutdown(object.cast(), &mut id, &mut cookie),
                S_OK
            );
            assert_eq!(ComObj::ref_count(object), 2);
            assert_eq!(RoUnregisterForApartmentShutdown(cookie), S_OK);
            assert_eq!(ComObj::ref_count(object), 1);
            assert_eq!(RoUnregisterForApartmentShutdown(cookie), E_INVALIDARG);
            assert_eq!(
                RoRegisterForApartmentShutdown(object.cast(), &mut id, &mut cookie),
                S_OK
            );
            let mut shared_id = 0;
            CoUninitialize();
            assert_eq!(RoGetApartmentIdentifier(&mut shared_id), S_OK);
            assert_eq!(shared_id, id);
            assert_ne!(id, 0);
            assert_eq!(ComObj::inner(object).load(Ordering::Acquire), 0);
            assert_eq!(CoDecrementMTAUsage(usage), S_OK);
            assert_eq!(ComObj::inner(object).load(Ordering::Acquire), id);
            assert_eq!(ComObj::ref_count(object), 1);
            assert_eq!(CoInitializeEx(null_mut(), 0), S_OK);
            assert_eq!(RoGetApartmentIdentifier(&mut shared_id), S_OK);
            assert_ne!(shared_id, id);
            assert_eq!(RoUnregisterForApartmentShutdown(cookie), E_INVALIDARG);
            CoUninitialize();
            assert_eq!(ComObj::release(object), 0);
        }
    }

    #[test]
    fn suspended_multipleuse_local_server_becomes_available_in_process() {
        unsafe {
            assert_eq!(ole32::CoInitialize(null_mut()), S_OK);
            let class = guid("00000304-0000-0000-c000-000000000046").to_bytes();
            let iid = IID_IClassFactory.to_bytes();
            let mut factory = null_mut();
            assert_eq!(
                ole32::CoGetClassObject(class.as_ptr(), 1, null_mut(), iid.as_ptr(), &mut factory),
                S_OK
            );
            let private_class = crate::misc::new_guid();
            let mut cookie = 0;
            assert_eq!(
                ole32::CoRegisterClassObject(
                    private_class.as_ptr(),
                    factory,
                    4,
                    1 | 4,
                    &mut cookie
                ),
                S_OK
            );
            let mut out = null_mut();
            let get = |out: *mut *mut c_void| {
                ole32::CoGetClassObject(private_class.as_ptr(), 1, null_mut(), iid.as_ptr(), out)
            };
            assert_eq!(get(&mut out), 0x8004_0154u32 as i32);
            assert!(out.is_null());
            assert_eq!(CoResumeClassObjects(), S_OK);
            assert_eq!(get(&mut out), S_OK);
            assert_eq!(out, factory);
            com_call_release(out);
            assert_eq!(CoSuspendClassObjects(), S_OK);
            assert_eq!(get(&mut out), 0x8004_0154u32 as i32);
            assert!(out.is_null());
            assert_eq!(ole32::CoRevokeClassObject(cookie), S_OK);
            assert_eq!(CoResumeClassObjects(), S_OK);
            com_call_release(factory);
            ole32::CoUninitialize();
        }
    }
}
