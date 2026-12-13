//! C++/CX apartment helpers use IContextCallback::ContextCallback to
//! marshal or release an interface in its owning context (VC14 27da0..27fd3).
use super::*;
use crate::kernel32::memory::inaccessible;
use crate::misc::combase::{
    interface, CoGetInterfaceAndReleaseStream, CoGetObjectContext,
    CoMarshalInterThreadInterfaceInStream, CoReleaseMarshalData,
};
use std::collections::HashMap;
use std::ptr::{addr_of_mut, null_mut};
use std::sync::{Arc, LazyLock, Mutex, OnceLock};

const CALLBACK: Guid = guid("000001da-0000-0000-c000-000000000046");

pub(super) unsafe extern "win64" fn context() -> *mut c_void {
    let mut obj = null_mut();
    let hr = CoGetObjectContext(&CALLBACK, &mut obj);
    if hr < 0 {
        winrt_raise_com_exception(hr);
    }
    obj
}

#[repr(C)]
struct CallData {
    dispid: u32,
    reserved: u32,
    user: *mut c_void,
}

struct Request {
    iid: Option<Guid>,
    object: usize,
    stream: AtomicUsize,
}

// Only accept a call while its synchronous ContextCallback is active.
// Never use a guest-supplied pvUserDefined as a native pointer.
static ACTIVE: LazyLock<Mutex<HashMap<usize, Arc<Request>>>> = LazyLock::new(Default::default);

unsafe extern "win64" fn run(arg: *mut CallData) -> HRESULT {
    let Some(req) = ACTIVE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&(arg as usize))
    else {
        return E_INVALIDARG;
    };
    let obj = req.object as *mut c_void;
    if let Some(iid) = req.iid {
        let mut stream = null_mut();
        let hr = CoMarshalInterThreadInterfaceInStream(&iid, obj, &mut stream);
        if hr >= 0 {
            req.stream.store(stream as usize, Ordering::Release);
        }
        hr
    } else {
        if let Err(hr) = interface::method(obj, 2) {
            return hr;
        }
        com_call_release(obj);
        S_OK
    }
}

unsafe fn dispatch(
    object: *mut c_void,
    context: *mut c_void,
    iid: Option<Guid>,
    out: *mut *mut c_void,
) -> Result<HRESULT, HRESULT> {
    if object.is_null() || context.is_null() {
        return Err(E_INVALIDARG);
    }
    let callback = interface::query(context, &CALLBACK)?;
    interface::method(callback.as_ptr(), 3)?;
    let req = Arc::new(Request {
        iid,
        object: object as usize,
        stream: AtomicUsize::new(0),
    });
    let mut args = CallData {
        dispid: 0,
        reserved: 0,
        user: null_mut(),
    };
    let addr = addr_of_mut!(args) as usize;
    static METHODS: OnceLock<[usize; 1]> = OnceLock::new();
    let entry =
        crate::com::register_vtable_once(&METHODS, || [run as *const () as usize]).read_unaligned();
    ACTIVE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(addr, Arc::clone(&req));

    let hr = com_call_slot_raw(
        callback.as_ptr(),
        3,
        &[
            entry as u64,
            addr as u64,
            (&CALLBACK as *const Guid) as u64,
            5,
            0,
        ],
    )
    .unwrap_or(E_POINTER as u32 as u64) as HRESULT;
    let skipped = ACTIVE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&addr)
        .is_some();
    let stream = req.stream.load(Ordering::Acquire) as *mut c_void;
    if hr < 0 || skipped {
        if !stream.is_null() {
            CoReleaseMarshalData(stream);
            com_call_release(stream);
        }
        return Err(if hr < 0 { hr } else { E_FAIL });
    }
    if let Some(iid) = iid {
        return Ok(CoGetInterfaceAndReleaseStream(stream, &iid, out));
    }
    Ok(hr)
}

pub(super) unsafe extern "win64" fn get_proxy(
    obj: *mut c_void,
    iid: *const Guid,
    context: *mut c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    if iid.is_null()
        || out.is_null()
        || inaccessible(iid as usize, 16, false).is_some()
        || inaccessible(out as usize, 8, true).is_some()
    {
        return E_POINTER;
    }
    dispatch(obj, context, Some(iid.read_unaligned()), out).unwrap_or_else(|hr| hr)
}

pub(super) unsafe extern "win64" fn release(obj: *mut c_void, ctx: *mut c_void) -> HRESULT {
    dispatch(obj, ctx, None, null_mut()).unwrap_or_else(|hr| hr)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn apartment_marshals_and_releases_in_the_captured_context() {
        unsafe {
            assert!(RoInitialize(RO_INIT_MULTITHREADED) >= 0);
            let ctx = context();
            let ty = values::get_type::<0>(std::ptr::null());
            let mut out = std::ptr::dangling_mut::<u8>().cast();
            assert_eq!(get_proxy(ty, &IID_IUnknown, ty, &mut out), E_NOINTERFACE);
            assert_eq!(out as usize, 1);
            assert_eq!(get_proxy(ty, &IID_IUnknown, ctx, &mut out), S_OK);
            assert_eq!(out, ty);
            assert_eq!(release(out, ctx), S_OK);
            assert_eq!(com_call_release(ty), 0);
            assert_eq!(run(null_mut()), E_INVALIDARG);
            com_call_release(ctx);
            RoUninitialize();
        }
    }
}
