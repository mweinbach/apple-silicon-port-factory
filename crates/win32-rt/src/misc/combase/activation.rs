//! Process-wide COM activation and channel registrations. ABI from Wine
//! 12.0-rc2 include/{objidlbase.idl,objidl.idl} and dlls/combase/combase.c.
//! Ordered channel registrations follow dlls/combase/rpc.c
//! (Copyright Ove Kåven, Marcus Meissner, Mike Hearn, Robert Shearman).
//! SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! See Microsoft Learn CoRegisterActivationFilter, ISurrogate::LoadDllServer,
//! DllDebugObjectRPCHook and ORPC_INIT_ARGS. Only the guest registry and
//! already loaded process-local servers participate in activation here.

use super::{interface, ole32};
use crate::com::{ComPtr, Guid};
use crate::misc::oleaut32::marshal::check;
use crate::types::*;
use std::cell::Cell;
use std::ffi::c_void;
use std::sync::{Arc, Mutex, OnceLock};

const CO_E_ALREADYINITIALIZED: HRESULT = 0x8004_01f1u32 as i32;
const RPC_E_CALL_REJECTED: HRESULT = 0x8001_0001u32 as i32;
const CLSCTX_LOCAL_SERVER: u32 = 4;

#[derive(Clone, Copy)]
#[repr(u32)]
pub(in crate::misc) enum Source {
    Unspecified = 0,
    Moniker = 1,
    Data = 2,
    Storage = 4,
    Stream = 8,
    File = 16,
}

// The process owns the filter and surrogate. There is no public revoke
// function. A losing concurrent registration releases its reference outside
// any registry lock. Always take a reference before publishing the pointer.
static FILTER: OnceLock<ComPtr> = OnceLock::new();
static SURROGATE: OnceLock<ComPtr> = OnceLock::new();
static CHANNELS: Mutex<Vec<(Guid, ComPtr)>> = Mutex::new(Vec::new());
static DEBUGGER: Mutex<Option<ComPtr>> = Mutex::new(None);

unsafe fn retain(object: *mut c_void, last: usize) -> Result<ComPtr, HRESULT> {
    if object.is_null() {
        return Err(E_INVALIDARG);
    }
    for i in 0..=last {
        interface::method(object, i)?;
    }
    ComPtr::retain(object).ok_or(E_INVALIDARG)
}

unsafe fn register(slot: &OnceLock<ComPtr>, object: *mut c_void, last: usize) -> HRESULT {
    let object = match retain(object, last) {
        Ok(value) => value,
        Err(hr) => return hr,
    };
    if slot.set(object).is_err() {
        return CO_E_ALREADYINITIALIZED;
    }
    S_OK
}

pub unsafe extern "win64" fn CoRegisterActivationFilter(filter: *mut c_void) -> HRESULT {
    register(&FILTER, filter, 3)
}

pub unsafe extern "win64" fn CoRegisterSurrogate(surrogate: *mut c_void) -> HRESULT {
    register(&SURROGATE, surrogate, 4)
}

// Win64 combase RVA 0x16be30 tests the process surrogate pointer.
pub extern "win64" fn InternalCoIsSurrogateProcess() -> BOOL {
    BOOL::from(SURROGATE.get().is_some())
}

pub unsafe extern "win64" fn CoRegisterSurrogateEx(
    appid: *const Guid,
    reserved: *mut c_void,
) -> HRESULT {
    if !reserved.is_null() || check(appid.cast(), 16, false).is_err() {
        return E_INVALIDARG;
    }
    // This private entry point receives a GUID, never an ISurrogate.
    // No SCM broker can associate the application ID with a guest process.
    log::warn!("CoRegisterSurrogateEx requires an application ID broker");
    E_NOTIMPL
}

thread_local! {
    static DEPTH: Cell<u32> = const { Cell::new(0) };
    static LOADING: Cell<bool> = const { Cell::new(false) };
}

// Use the validated slot address itself. A callback can re-enter the COM
// APIs, including registration or activation for another class.
unsafe fn apply(filter: &ComPtr, source: Source, original: Guid) -> Result<Guid, HRESULT> {
    let object = filter.as_ptr();
    let target = interface::method(object, 3)?;
    let depth = DEPTH.get();
    if depth >= 32 {
        return Err(RPC_E_CALL_REJECTED);
    }
    let mut replacement = original;
    DEPTH.set(depth + 1);
    let hr = crate::call_guest8(
        target,
        object as u64,
        source as u64,
        &original as *const _ as u64,
        &mut replacement as *mut _ as u64,
        0,
        0,
        0,
        0,
    ) as HRESULT;
    DEPTH.set(depth);
    if hr < 0 {
        return Err(hr);
    }
    Ok(if hr == S_OK && replacement != Guid::ZERO {
        replacement
    } else {
        original
    })
}

pub(in crate::misc) unsafe fn resolve(source: Source, original: Guid) -> Result<Guid, HRESULT> {
    match FILTER.get() {
        Some(filter) => apply(filter, source, original),
        None => Ok(original),
    }
}

// A surrogate must register the class factory during LoadDllServer. Success
// without a matching live registration cannot create a COM object.
pub(in crate::misc) unsafe fn registered_factory(
    class: &[u8; 16],
    context: u32,
    local: bool,
) -> Result<Option<Arc<ComPtr>>, HRESULT> {
    let found = ole32::find_registered_class_object(class, context);
    if found.is_some() || !local || context & CLSCTX_LOCAL_SERVER == 0 {
        return Ok(found);
    }
    let Some(surrogate) = SURROGATE.get() else {
        return Ok(None);
    };
    let id = Guid::from_bytes(*class);
    if LOADING.get() || !ole32::registry::has_dll_surrogate(&id) {
        return Ok(None);
    }
    let object = surrogate.as_ptr();
    let target = interface::method(object, 3)?;
    LOADING.set(true);
    let hr = crate::call_guest8(
        target,
        object as u64,
        &id as *const _ as u64,
        0,
        0,
        0,
        0,
        0,
        0,
    ) as HRESULT;
    LOADING.set(false);
    if hr < 0 {
        return Err(hr);
    }
    ole32::find_registered_class_object(class, context)
        .map(Some)
        .ok_or(super::REGDB_E_CLASSNOTREG)
}

// IChannelHook notifications apply to ORPC extents only. Direct in-process
// dispatch and marshaling a local OBJREF generate no such packets.
pub unsafe extern "win64" fn CoRegisterChannelHook(
    extension: *const Guid,
    hook: *mut c_void,
) -> HRESULT {
    if check(extension.cast(), 16, false).is_err() {
        return E_INVALIDARG;
    }
    let id = extension.read_unaligned();
    let hook = match retain(hook, 8) {
        Ok(value) => value,
        Err(hr) => return hr,
    };
    let mut channels = CHANNELS.lock().unwrap_or_else(|e| e.into_inner());
    if channels.try_reserve(1).is_err() {
        return E_OUTOFMEMORY;
    }
    channels.push((id, hook));
    S_OK
}

pub unsafe extern "win64" fn DllDebugObjectRPCHook(enable: BOOL, init: *const c_void) -> BOOL {
    let debugger = if enable != FALSE {
        if check(init.cast(), 32, false).is_err() {
            return FALSE;
        }
        let [object, psn, reserved1, reserved2] = init.cast::<[usize; 4]>().read_unaligned();
        // The guest is Win64. No Macintosh PSN or out-of-process
        // soft-exception debugger transport is available.
        if psn != 0 || reserved1 != 0 || reserved2 != 0 || object == 0 {
            return FALSE;
        }
        match retain(object as *mut c_void, 8) {
            Ok(value) => Some(value),
            Err(_) => return FALSE,
        }
    } else {
        None
    };
    let old = {
        let mut registration = DEBUGGER.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::replace(&mut *registration, debugger)
    };
    drop(old);
    TRUE
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_add_ref, com_release, guid, qi_helper, register_vtable, ComObj};
    use std::ptr::{null, null_mut};

    const FIRST: Guid = guid("12345678-1234-1234-abcd-123456789000");
    const SECOND: Guid = guid("12345678-1234-1234-abcd-123456789001");

    unsafe extern "win64" fn qi(
        this: *mut ComObj<Cell<u32>>,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        qi_helper(this, iid, out, &[])
    }

    unsafe extern "win64" fn handle(
        this: *mut ComObj<Cell<u32>>,
        source: u32,
        class: *const Guid,
        out: *mut Guid,
    ) -> HRESULT {
        ComObj::inner(this).set(source);
        if class.read_unaligned() == SECOND {
            return E_FAIL;
        }
        out.write_unaligned(SECOND);
        S_OK
    }

    #[test]
    fn first_registration_is_retained_and_rejections_propagate() {
        unsafe {
            let table = register_vtable([
                qi as *const () as usize,
                com_add_ref::<Cell<u32>> as *const () as usize,
                com_release::<Cell<u32>> as *const () as usize,
                handle as *const () as usize,
            ]);
            let filter = ComObj::new(table.as_ptr(), Cell::new(0));
            let registry = OnceLock::new();
            assert_eq!(register(&registry, filter.cast(), 3), S_OK);
            assert_eq!(
                register(&registry, filter.cast(), 3),
                CO_E_ALREADYINITIALIZED
            );
            assert_eq!(com_release(filter), 1);
            let object = registry.get().unwrap();
            assert_eq!(apply(object, Source::Stream, FIRST), Ok(SECOND));
            assert_eq!(ComObj::inner(filter).get(), 8);
            assert_eq!(apply(object, Source::File, SECOND), Err(E_FAIL));
            assert_eq!(ComObj::inner(filter).get(), 16);
            drop(registry);
        }
    }

    #[test]
    fn invalid_registrations_and_reserved_debug_arguments_are_rejected() {
        unsafe {
            assert_eq!(CoRegisterActivationFilter(null_mut()), E_INVALIDARG);
            assert_eq!(CoRegisterSurrogate(null_mut()), E_INVALIDARG);
            assert_eq!(CoRegisterSurrogateEx(null(), null_mut()), E_INVALIDARG);
            assert_eq!(CoRegisterSurrogateEx(&FIRST, null_mut()), E_NOTIMPL);
            assert_eq!(CoRegisterChannelHook(null(), null_mut()), E_INVALIDARG);
            assert_eq!(CoRegisterChannelHook(&FIRST, null_mut()), E_INVALIDARG);
            let args = [1usize, 0, 1, 0];
            assert_eq!(DllDebugObjectRPCHook(TRUE, args.as_ptr().cast()), FALSE);
            assert_eq!(DllDebugObjectRPCHook(TRUE, null()), FALSE);
        }
    }
}
