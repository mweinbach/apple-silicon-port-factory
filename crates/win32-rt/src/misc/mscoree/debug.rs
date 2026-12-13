//! Legacy CLR 2.0 ICorDebug session and local process enumeration.
//! Interface order and handler ownership follow Wine 12.0-rc2
//! include/cordebug.idl, dlls/mscoree/mscoree_main.c (Paul Chitescu,
//! 2006), cordebug.c and tests/debugging.c (Alistair Leslie-Hughes,
//! 2011), LGPL-2.1-or-later. No operating system debugger is attached.

use crate::com::{
    com_add_ref, com_call_qi, com_release, guid, qi_helper, register_vtable_once, ComObj, ComPtr,
    Guid,
};
use crate::kernel32::memory::{inaccessible, read_terminated_bytes};
use crate::misc::combase::interface::method;
use crate::types::*;
use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::{Mutex, OnceLock};

pub(super) const CLSID_LEGACY: Guid = guid("df8395b5-a4ba-450b-a77c-a9a47762c520");
pub(super) const IID_DEBUG: Guid = guid("3d6f5f61-7538-11d3-8d5b-00104b35e7ef");
const IID_CALLBACK2: Guid = guid("250e5eea-db5c-4c76-b6f3-8c46f12e3203");
const IID_ENUM: Guid = guid("cc7bcb01-8a68-11d2-983c-0000f808342d");
const IID_PROCESS_ENUM: Guid = guid("cc7bcb05-8a68-11d2-983c-0000f808342d");
const CORDBG_E_OBJECT_NEUTERED: HRESULT = 0x8013_134fu32 as i32;
const CO_E_NOTINITIALIZED: HRESULT = 0x8004_01f0u32 as i32;

// Microsoft dotnet/runtime src/coreclr/debug/di/rsmain.cpp,
// Cordb::SetUnmanagedHandler, EnsureCanLaunchOrAttach and
// DebugActiveProcessCommon. The v2 CLR does not provide AMD64 interop
// debugging. This embedded runtime has no out-of-process debugging agent.
const CORDBG_E_INTEROP_NOT_SUPPORTED: HRESULT = 0x8013_134du32 as i32;
const CORDBG_E_DEBUG_COMPONENT_MISSING: HRESULT = 0x8013_1c3cu32 as i32;
const CORDBG_E_INPROC_NOT_IMPL: HRESULT = 0x8013_1318u32 as i32;

#[derive(Default)]
struct Handlers {
    managed: Option<(ComPtr, ComPtr)>,
    unmanaged: Option<ComPtr>,
}

enum State {
    Created,
    Active(Handlers),
    Terminated,
}

impl State {
    fn check(&self) -> Result<(), HRESULT> {
        match self {
            Self::Created => Err(CO_E_NOTINITIALIZED),
            Self::Active(_) => Ok(()),
            Self::Terminated => Err(CORDBG_E_OBJECT_NEUTERED),
        }
    }
}

type Debugger = ComObj<Mutex<State>>;
type Processes = ComObj<()>;

unsafe fn active(this: *mut Debugger) -> Result<(), HRESULT> {
    if this.is_null() {
        return Err(E_INVALIDARG);
    }
    ComObj::inner(this)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .check()
}

unsafe extern "win64" fn query(
    this: *mut Debugger,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, iid, out, &[IID_DEBUG])
}

unsafe extern "win64" fn initialize(this: *mut Debugger) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut state = ComObj::inner(this)
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    match &*state {
        State::Created => {
            *state = State::Active(Handlers::default());
            S_OK
        }
        State::Active(_) => S_FALSE,
        State::Terminated => CORDBG_E_OBJECT_NEUTERED,
    }
}

unsafe extern "win64" fn terminate(this: *mut Debugger) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let old = {
        let mut state = ComObj::inner(this)
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Err(hr) = state.check() {
            return hr;
        }
        std::mem::replace(&mut *state, State::Terminated)
    };
    // Release callbacks only after dropping the session lock.
    drop(old);
    S_OK
}

unsafe fn retain_callbacks(callback: *mut c_void) -> Result<(ComPtr, ComPtr), HRESULT> {
    for slot in 0..3 {
        method(callback, slot)?;
    }
    let mut second = null_mut();
    let hr = com_call_qi(callback, &IID_CALLBACK2, &mut second);
    if hr < 0 {
        return Err(hr);
    }
    if second.is_null() {
        return Err(E_NOINTERFACE);
    }
    method(second, 2)?;
    let second = ComPtr::from_raw(second).ok_or(E_NOINTERFACE)?;
    method(callback, 1)?;
    method(callback, 2)?;
    let primary = ComPtr::retain(callback).ok_or(E_NOINTERFACE)?;
    Ok((primary, second))
}

unsafe extern "win64" fn set_managed(this: *mut Debugger, callback: *mut c_void) -> HRESULT {
    if callback.is_null() {
        return E_INVALIDARG;
    }
    if let Err(hr) = active(this) {
        return hr;
    }
    // QueryInterface and AddRef may re-enter this object or terminate the
    // session. Preserve our own reference and recheck state under the lock.
    com_add_ref(this);
    let result = retain_callbacks(callback).and_then(|handlers| {
        let mut state = ComObj::inner(this)
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        state.check()?;
        let State::Active(current) = &mut *state else {
            return Err(E_FAIL);
        };
        Ok(current.managed.replace(handlers))
    });
    let hr = result.map_or_else(
        |hr| hr,
        |previous| {
            drop(previous);
            S_OK
        },
    );
    com_release(this);
    hr
}

unsafe extern "win64" fn set_unmanaged(this: *mut Debugger, callback: *mut c_void) -> HRESULT {
    if let Err(hr) = active(this) {
        return hr;
    }
    if !callback.is_null() {
        for slot in 0..3 {
            if let Err(hr) = method(callback, slot) {
                return hr;
            }
        }
    }
    // A null handler unregisters the current callback. Hold a session
    // reference across AddRef and Release since both can re-enter.
    com_add_ref(this);
    let mut replacement = ComPtr::retain(callback);
    let hr = {
        let mut state = ComObj::inner(this)
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let State::Active(h) = &mut *state {
            std::mem::swap(&mut h.unmanaged, &mut replacement);
            S_OK
        } else {
            CORDBG_E_OBJECT_NEUTERED
        }
    };
    drop(replacement);
    com_release(this);
    hr
}

unsafe fn launch_preconditions(this: *mut Debugger) -> Result<(), HRESULT> {
    active(this)?;
    let state = ComObj::inner(this)
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    state.check()?;
    if matches!(
        &*state,
        State::Active(Handlers {
            managed: Some(_),
            ..
        })
    ) {
        Ok(())
    } else {
        Err(E_FAIL)
    }
}

unsafe extern "win64" fn create_process(
    this: *mut Debugger,
    app: LPCWSTR,
    command: LPWSTR,
    _process_attributes: *const c_void,
    _thread_attributes: *const c_void,
    _inherit: BOOL,
    flags: u32,
    _environment: *const c_void,
    _directory: LPCWSTR,
    startup: *const c_void,
    info: *mut c_void,
    options: u32,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() || startup.is_null() || info.is_null() || (app.is_null() && command.is_null())
    {
        return E_INVALIDARG;
    }
    if options != 0
        || inaccessible(out as usize, 8, true).is_some()
        || inaccessible(startup as usize, 4, false).is_some()
        || inaccessible(info as usize, 24, true).is_some()
    {
        return E_INVALIDARG;
    }
    out.write_unaligned(null_mut());
    if let Err(hr) = launch_preconditions(this) {
        return hr;
    }
    // DEBUG_PROCESS and DEBUG_ONLY_THIS_PROCESS select mixed-mode
    // debugging. No process is created when the preflight fails.
    can_launch(this, 0, BOOL::from(flags & 3 != 0))
}

unsafe extern "win64" fn attach(
    this: *mut Debugger,
    id: u32,
    interop: BOOL,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() || id == 0 || inaccessible(out as usize, 8, true).is_some() {
        return E_INVALIDARG;
    }
    out.write_unaligned(null_mut());
    if let Err(hr) = launch_preconditions(this) {
        return hr;
    }
    can_launch(this, id, interop)
}

unsafe extern "win64" fn get_process(
    this: *mut Debugger,
    _id: u32,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    out.write_unaligned(null_mut());
    if let Err(hr) = active(this) {
        return hr;
    }
    // No process can belong to a session without a successful launch or attach.
    E_INVALIDARG
}

unsafe extern "win64" fn can_launch(this: *mut Debugger, id: u32, interop: BOOL) -> HRESULT {
    if let Err(hr) = active(this) {
        return hr;
    }
    if interop != FALSE {
        return CORDBG_E_INTEROP_NOT_SUPPORTED;
    }
    if id != 0 && id == crate::kernel32::process::GetCurrentProcessId() {
        return CORDBG_E_INPROC_NOT_IMPL;
    }
    // A CLR 2 launch or attach needs the matching debugger transport,
    // which the embedded CLR cannot supply. Never launch an unmonitored
    // child or return a synthetic process interface.
    CORDBG_E_DEBUG_COMPONENT_MISSING
}

unsafe extern "win64" fn enum_query(
    this: *mut Processes,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, iid, out, &[IID_ENUM, IID_PROCESS_ENUM])
}

unsafe extern "win64" fn skip(_this: *mut Processes, n: u32) -> HRESULT {
    if n == 0 {
        S_OK
    } else {
        S_FALSE
    }
}

unsafe extern "win64" fn reset(_this: *mut Processes) -> HRESULT {
    // An empty snapshot is always at its initial position.
    S_OK
}

unsafe extern "win64" fn count(_this: *mut Processes, result: *mut u32) -> HRESULT {
    if result.is_null() {
        return E_INVALIDARG;
    }
    result.write_unaligned(0);
    S_OK
}

unsafe extern "win64" fn next(
    this: *mut Processes,
    n: u32,
    items: *mut *mut c_void,
    got: *mut u32,
) -> HRESULT {
    if (items.is_null() && n != 0) || (got.is_null() && n != 1) {
        return E_INVALIDARG;
    }
    if !got.is_null() {
        got.write_unaligned(0);
    }
    skip(this, n)
}

unsafe extern "win64" fn clone_snapshot(_this: *mut Processes, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    out.write_unaligned(snapshot().cast());
    S_OK
}

fn snapshot() -> *mut Processes {
    static V: OnceLock<[usize; 8]> = OnceLock::new();
    let table = register_vtable_once(&V, || {
        [
            enum_query as *const () as usize,
            com_add_ref::<()> as *const () as usize,
            com_release::<()> as *const () as usize,
            skip as *const () as usize,
            reset as *const () as usize,
            clone_snapshot as *const () as usize,
            count as *const () as usize,
            next as *const () as usize,
        ]
    });
    ComObj::new(table, ())
}

unsafe extern "win64" fn enumerate(this: *mut Debugger, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    out.write_unaligned(null_mut());
    if let Err(hr) = active(this) {
        return hr;
    }
    out.write_unaligned(snapshot().cast());
    S_OK
}

pub(super) unsafe fn create(iid: *const Guid, out: *mut *mut c_void) -> HRESULT {
    static V: OnceLock<[usize; 12]> = OnceLock::new();
    let table = register_vtable_once(&V, || {
        [
            query as *const () as usize,
            com_add_ref::<Mutex<State>> as *const () as usize,
            com_release::<Mutex<State>> as *const () as usize,
            initialize as *const () as usize,
            terminate as *const () as usize,
            set_managed as *const () as usize,
            set_unmanaged as *const () as usize,
            create_process as *const () as usize,
            attach as *const () as usize,
            enumerate as *const () as usize,
            get_process as *const () as usize,
            can_launch as *const () as usize,
        ]
    });
    let session = ComObj::new(table, Mutex::new(State::Created));
    let hr = query(session, iid, out);
    com_release(session);
    hr
}

pub unsafe extern "win64" fn CreateDebuggingInterfaceFromVersion(
    revision: i32,
    version: LPCWSTR,
    out: *mut *mut c_void,
) -> HRESULT {
    if !(1..=4).contains(&revision)
        || out.is_null()
        || inaccessible(out as usize, 8, true).is_some()
    {
        return E_INVALIDARG;
    }
    out.write_unaligned(null_mut());
    if revision != 3 || version.is_null() {
        return E_INVALIDARG;
    }
    let Ok(bytes) = read_terminated_bytes::<2>(version as usize, 64) else {
        return E_INVALIDARG;
    };
    if !bytes
        .chunks_exact(2)
        .map(|w| u16::from_le_bytes([w[0], w[1]]))
        .eq("v2.0.50727".encode_utf16())
    {
        return E_INVALIDARG;
    }
    create(&IID_DEBUG, out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::to_wide_z;

    unsafe extern "win64" fn callback_query(
        this: *mut ComObj<()>,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        qi_helper(this, iid, out, &[IID_CALLBACK2])
    }

    fn callback() -> *mut ComObj<()> {
        static V: OnceLock<[usize; 3]> = OnceLock::new();
        let table = register_vtable_once(&V, || {
            [
                callback_query as *const () as usize,
                com_add_ref::<()> as *const () as usize,
                com_release::<()> as *const () as usize,
            ]
        });
        ComObj::new(table, ())
    }

    #[test]
    fn clr2_session_owns_callback_interfaces_until_replaced_or_terminated() {
        let version = to_wide_z("v2.0.50727");
        unsafe {
            let mut object = null_mut();
            for revision in [0, 1, 2, 4, 5] {
                assert_eq!(
                    CreateDebuggingInterfaceFromVersion(revision, version.as_ptr(), &mut object),
                    E_INVALIDARG
                );
            }
            assert_eq!(
                CreateDebuggingInterfaceFromVersion(
                    3,
                    to_wide_z("v4.0.30319").as_ptr(),
                    &mut object
                ),
                E_INVALIDARG
            );
            assert_eq!(
                CreateDebuggingInterfaceFromVersion(3, version.as_ptr(), &mut object),
                S_OK
            );
            let d = object.cast::<Debugger>();
            assert_eq!(enumerate(d, &mut object), CO_E_NOTINITIALIZED);
            assert!(object.is_null());
            assert_eq!(initialize(d), S_OK);
            assert_eq!(set_managed(d, null_mut()), E_INVALIDARG);
            let first = callback();
            let second = callback();
            let id = crate::kernel32::process::GetCurrentProcessId();
            let mut process = 17usize as *mut c_void;
            assert_eq!(attach(d, id, FALSE, &mut process), E_FAIL);
            assert!(process.is_null());
            assert_eq!(set_unmanaged(d, first.cast()), S_OK);
            assert_eq!(ComObj::ref_count(first), 2);
            assert_eq!(set_unmanaged(d, second.cast()), S_OK);
            assert_eq!(ComObj::ref_count(first), 1);
            assert_eq!(ComObj::ref_count(second), 2);
            assert_eq!(set_unmanaged(d, null_mut()), S_OK);
            assert_eq!(ComObj::ref_count(second), 1);
            assert_eq!(set_managed(d, first.cast()), S_OK);
            assert_eq!(
                attach(d, id, TRUE, &mut process),
                CORDBG_E_INTEROP_NOT_SUPPORTED
            );
            assert_eq!(attach(d, id, FALSE, &mut process), CORDBG_E_INPROC_NOT_IMPL);
            assert_eq!(can_launch(d, 0, FALSE), CORDBG_E_DEBUG_COMPONENT_MISSING);
            assert!(process.is_null());
            assert_eq!(ComObj::ref_count(first), 3);
            assert_eq!(set_managed(d, second.cast()), S_OK);
            assert_eq!(ComObj::ref_count(first), 1);
            assert_eq!(ComObj::ref_count(second), 3);
            assert_eq!(enumerate(d, &mut object), S_OK);
            let e = object.cast::<Processes>();
            let mut n = 1;
            assert_eq!(count(e, &mut n), S_OK);
            assert_eq!(n, 0);
            let mut slot = 0xcafeusize as *mut c_void;
            assert_eq!(next(e, 1, &mut slot, &mut n), S_FALSE);
            assert_eq!(slot as usize, 0xcafe);
            assert_eq!(clone_snapshot(e, &mut object), S_OK);
            assert_ne!(object, e.cast());
            assert_eq!(com_release(object.cast::<Processes>()), 0);
            assert_eq!(com_release(e), 0);
            assert_eq!(set_unmanaged(d, second.cast()), S_OK);
            assert_eq!(ComObj::ref_count(second), 4);
            assert_eq!(terminate(d), S_OK);
            assert_eq!(ComObj::ref_count(second), 1);
            assert_eq!(set_unmanaged(d, null_mut()), CORDBG_E_OBJECT_NEUTERED);
            assert_eq!(initialize(d), CORDBG_E_OBJECT_NEUTERED);
            assert_eq!(com_release(first), 0);
            assert_eq!(com_release(second), 0);
            assert_eq!(com_release(d), 0);
        }
    }
}
