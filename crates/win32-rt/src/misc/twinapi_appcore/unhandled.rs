//! CoreApplication.UnhandledErrorDetected. ABI from Wine 12.0-rc2
//! include/windows.applicationmodel.core.idl, copyright 2023 Rémi Bernon
//! for CodeWeavers. SPDX-License-Identifier: LGPL-2.1-or-later

use super::{
    ca_fac_ar, ca_fac_rel, ca_iids, ca_name, eas_trust, write_hstring, write_iids,
    CoreAppFactoryObj,
};
use crate::com::{
    com_add_ref, com_call_add_ref, com_release, guid, qi_helper, register_vtable_once, ComObj,
    ComPtr, Guid, IID_IAgileObject, IID_IInspectable,
};
use crate::misc::combase::{interface::method, SetRestrictedErrorInfo};
use crate::misc::oleaut32::marshal::check;
use crate::types::*;
use std::cell::Cell;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

const E_UNEXPECTED: HRESULT = 0x8000_ffffu32 as i32;
pub(super) const IID_EVENTS: Guid = guid("f0e24ab0-dd09-42e1-b0bc-e0e131f78d7e");
const IID_ARGS: Guid = guid("679ab78b-b336-4822-ac40-0d750f0b7a2b");
const IID_ERROR: Guid = guid("9459b726-53b5-4686-9eaf-fa8162dc3980");

// A callback can unregister itself or another handler. Keep references to
// the full registration snapshot and hold no locks across guest calls.
static HANDLERS: Mutex<Vec<(i64, Arc<ComPtr>)>> = Mutex::new(Vec::new());
static NEXT: AtomicI64 = AtomicI64::new(1);
thread_local! {
    static DISPATCH:Cell<bool>=const{ Cell::new(false) };
}

unsafe extern "win64" fn qi(this: *mut c_void, iid: *const Guid, out: *mut *mut c_void) -> HRESULT {
    CoreAppFactoryObj::qi_impl(CoreAppFactoryObj::from_slot(this, 2), iid, out)
}
unsafe extern "win64" fn inc(this: *mut c_void) -> u32 {
    ca_fac_ar(CoreAppFactoryObj::from_slot(this, 2).cast())
}
unsafe extern "win64" fn dec(this: *mut c_void) -> u32 {
    ca_fac_rel(CoreAppFactoryObj::from_slot(this, 2).cast())
}

unsafe extern "win64" fn add(_this: *mut c_void, handler: *mut c_void, out: *mut i64) -> HRESULT {
    if check(out.cast(), 8, true).is_err() {
        return E_POINTER;
    }
    if handler.is_null() {
        return E_INVALIDARG;
    }
    for slot in 0..=3 {
        if let Err(hr) = method(handler, slot) {
            return hr;
        }
    }
    let Some(held) = ComPtr::retain(handler) else {
        return E_POINTER;
    };
    let held = Arc::new(held);
    let mut handlers = HANDLERS.lock().unwrap();
    if handlers.try_reserve(1).is_err() {
        return E_OUTOFMEMORY;
    }
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    handlers.push((id, held));
    out.write_unaligned(id);
    S_OK
}
unsafe extern "win64" fn remove(_this: *mut c_void, id: i64) -> HRESULT {
    let removed = {
        let mut handlers = HANDLERS.lock().unwrap();
        handlers
            .iter()
            .position(|(token, _)| *token == id)
            .map(|index| handlers.remove(index))
    };
    drop(removed);
    S_OK
}

pub(super) fn vtable() -> *const usize {
    static TABLE: OnceLock<[usize; 8]> = OnceLock::new();
    register_vtable_once(&TABLE, || {
        [
            qi as *const () as usize,
            inc as *const () as usize,
            dec as *const () as usize,
            ca_iids as *const () as usize,
            ca_name as *const () as usize,
            eas_trust as *const () as usize,
            add as *const () as usize,
            remove as *const () as usize,
        ]
    })
}

struct Error {
    info: ComPtr,
    code: HRESULT,
    handled: AtomicBool,
}

unsafe extern "win64" fn error_qi(
    this: *mut ComObj<Error>,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    qi_helper(
        this,
        iid,
        out,
        &[IID_IInspectable, IID_IAgileObject, IID_ERROR],
    )
}
unsafe extern "win64" fn error_iids(
    _this: *mut c_void,
    n: *mut u32,
    ids: *mut *mut Guid,
) -> HRESULT {
    write_iids(n, ids, &[IID_ERROR])
}
unsafe extern "win64" fn error_class(_this: *mut c_void, out: *mut usize) -> HRESULT {
    write_hstring(out, "Windows.ApplicationModel.Core.UnhandledError")
}

unsafe extern "win64" fn handled(this: *mut ComObj<Error>, out: *mut u8) -> HRESULT {
    if check(out, 1, true).is_err() {
        return E_POINTER;
    }
    out.write_unaligned(ComObj::inner(this).handled.load(Ordering::Acquire) as u8);
    S_OK
}

unsafe extern "win64" fn propagate(this: *mut ComObj<Error>) -> HRESULT {
    let error = ComObj::inner(this);
    // The language projection converts this HRESULT and the restored
    // restricted error information into its language-specific exception.
    let status = SetRestrictedErrorInfo(error.info.as_ptr());
    if status < 0 {
        return status;
    }
    error.handled.store(true, Ordering::Release);
    error.code
}

unsafe extern "win64" fn args_qi(
    this: *mut ComObj<ComPtr>,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    qi_helper(
        this,
        iid,
        out,
        &[IID_IInspectable, IID_IAgileObject, IID_ARGS],
    )
}
unsafe extern "win64" fn args_iids(
    _this: *mut c_void,
    n: *mut u32,
    ids: *mut *mut Guid,
) -> HRESULT {
    write_iids(n, ids, &[IID_ARGS])
}
unsafe extern "win64" fn args_class(_this: *mut c_void, out: *mut usize) -> HRESULT {
    write_hstring(
        out,
        "Windows.ApplicationModel.Core.UnhandledErrorDetectedEventArgs",
    )
}
unsafe extern "win64" fn args_error(this: *mut ComObj<ComPtr>, out: *mut *mut c_void) -> HRESULT {
    if check(out.cast(), 8, true).is_err() {
        return E_POINTER;
    }
    let error = ComObj::inner(this).as_ptr();
    com_call_add_ref(error);
    out.write_unaligned(error);
    S_OK
}

unsafe fn dispatch(info: ComPtr, code: HRESULT) -> HRESULT {
    let handlers = HANDLERS.lock().unwrap().clone();
    if handlers.is_empty() {
        log::warn!(target:"com","WinRT error {code:#x} has no CoreApplication handler");
        return code;
    }
    static ERROR_TABLE: OnceLock<[usize; 8]> = OnceLock::new();
    static ARGS_TABLE: OnceLock<[usize; 7]> = OnceLock::new();

    let error_table = register_vtable_once(&ERROR_TABLE, || {
        [
            error_qi as *const () as usize,
            com_add_ref::<Error> as *const () as usize,
            com_release::<Error> as *const () as usize,
            error_iids as *const () as usize,
            error_class as *const () as usize,
            eas_trust as *const () as usize,
            handled as *const () as usize,
            propagate as *const () as usize,
        ]
    });
    let args_table = register_vtable_once(&ARGS_TABLE, || {
        [
            args_qi as *const () as usize,
            com_add_ref::<ComPtr> as *const () as usize,
            com_release::<ComPtr> as *const () as usize,
            args_iids as *const () as usize,
            args_class as *const () as usize,
            eas_trust as *const () as usize,
            args_error as *const () as usize,
        ]
    });

    let ptr = ComObj::new(
        error_table,
        Error {
            info,
            code,
            handled: AtomicBool::new(false),
        },
    );
    let error = ComPtr::from_raw(ptr.cast()).unwrap();
    let args = ComPtr::from_raw(ComObj::new(args_table, error).cast()).unwrap();
    for (_, handler) in handlers {
        let object = handler.as_ptr();
        let target = match method(object, 3) {
            Ok(target) => target,
            Err(hr) => return hr,
        };
        let hr = crate::call_guest8(
            target,
            object as u64,
            0,
            args.as_ptr() as u64,
            0,
            0,
            0,
            0,
            0,
        ) as HRESULT;
        if hr < 0 {
            return hr;
        }
    }
    if ComObj::inner(ptr).handled.load(Ordering::Acquire) {
        S_OK
    } else {
        // This layer reports the unhandled HRESULT to the caller. It does
        // not implement a packaged application's lifecycle or WER policy.
        log::warn!(target:"com","WinRT error {code:#x} remained unhandled");
        code
    }
}

pub(in crate::misc) unsafe fn report(info: ComPtr, code: HRESULT) -> HRESULT {
    if DISPATCH.replace(true) {
        return E_UNEXPECTED;
    }
    let hr = dispatch(info, code);
    DISPATCH.set(false);
    hr
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_release, com_call_slot};
    use crate::misc::combase::{GetRestrictedErrorInfo, RoOriginateError, RoReportFailedDelegate};
    use crate::misc::twinapi_appcore::{try_get_activation_factory, RC_CORE_APPLICATION};
    use std::ptr::null_mut;

    #[derive(Default)]
    struct Handler {
        calls: Cell<u32>,
        token: Cell<i64>,
        status: Cell<HRESULT>,
        before: Cell<u8>,
        after: Cell<u8>,
    }

    unsafe extern "win64" fn query(
        this: *mut ComObj<Handler>,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        qi_helper(this, iid, out, &[])
    }

    unsafe extern "win64" fn invoke(
        this: *mut ComObj<Handler>,
        _sender: *mut c_void,
        args: *mut c_void,
    ) -> HRESULT {
        let state = ComObj::inner(this);
        state.calls.set(state.calls.get() + 1);
        remove(null_mut(), state.token.get());
        let mut raw = null_mut();
        let status = com_call_slot(args, 6, std::ptr::addr_of_mut!(raw) as u64, 0, 0);
        if status < 0 {
            return status;
        }
        let Some(error) = ComPtr::from_raw(raw) else {
            return E_POINTER;
        };
        let mut before = 0x55u8;
        let mut after = 0x55u8;
        com_call_slot(
            error.as_ptr(),
            6,
            std::ptr::addr_of_mut!(before) as u64,
            0,
            0,
        );
        state.status.set(com_call_slot(error.as_ptr(), 7, 0, 0, 0));
        com_call_slot(
            error.as_ptr(),
            6,
            std::ptr::addr_of_mut!(after) as u64,
            0,
            0,
        );
        state.before.set(before);
        state.after.set(after);
        S_OK
    }

    #[test]
    fn delegate_can_unregister_during_dispatch_and_restore_original_info() {
        std::thread::spawn(|| unsafe {
            static TABLE: OnceLock<[usize; 4]> = OnceLock::new();
            let table = register_vtable_once(&TABLE, || {
                [
                    query as *const () as usize,
                    com_add_ref::<Handler> as *const () as usize,
                    com_release::<Handler> as *const () as usize,
                    invoke as *const () as usize,
                ]
            });

            let handler = ComObj::new(table, Handler::default());
            let mut app = null_mut();
            assert_eq!(
                try_get_activation_factory(RC_CORE_APPLICATION, &IID_EVENTS, &mut app),
                Some(S_OK)
            );
            let state = ComObj::inner(handler);
            assert_eq!(
                com_call_slot(app, 6, handler as u64, state.token.as_ptr() as u64, 0),
                S_OK
            );
            assert_ne!(state.token.get(), 0);
            assert_eq!(ComObj::ref_count(handler), 2);
            assert_eq!(RoOriginateError(E_INVALIDARG, 0), TRUE);
            let mut info = null_mut();
            assert_eq!(GetRestrictedErrorInfo(&mut info), S_OK);
            assert_eq!(RoReportFailedDelegate(null_mut(), info), E_INVALIDARG);
            assert_eq!(RoReportFailedDelegate(handler.cast(), info), S_OK);
            assert_eq!(ComObj::ref_count(handler), 1);
            assert_eq!((state.before.get(), state.after.get()), (0, 1));
            assert_eq!(state.status.get(), E_INVALIDARG);
            let mut result = null_mut();
            assert_eq!(GetRestrictedErrorInfo(&mut result), S_OK);
            assert_eq!(result, info);
            assert_eq!(com_call_release(result), 1);
            assert_eq!(RoReportFailedDelegate(handler.cast(), info), E_INVALIDARG);
            assert_eq!(state.calls.get(), 1);
            assert_eq!(com_call_release(info), 0);
            assert_eq!(com_release(handler), 0);
            com_call_release(app);
        })
        .join()
        .unwrap();
    }
}
