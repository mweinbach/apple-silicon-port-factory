//! SHDOCVW WinList. The only window collection available here is one
//! explicitly registered by the guest. No shell activation, DLL loading
//! or desktop lookup takes place.
//!
//! Ordinal numbers from Wine 12.0-rc2 dlls/shdocvw/shdocvw.spec. ABI
//! cross-checks (declarations only) for otherwise undocumented helpers:
//! https://doxygen.reactos.org/d3/dc3/winlist_8cpp.html
//! https://doxygen.reactos.org/dc/dfa/utility_8cpp.html
//!
//! Interface and PIDL argument handling follow Wine 12.0-rc2
//! include/exdisp.idl (John R. Sheets for CodeWeavers 2001, Alexandre
//! Julliard 2003 and Jacek Caban 2004), dlls/shell32/shlfolder.c (Marcus
//! Meissner 1997 and Juergen Schmied 1998, 1999, 2002), and
//! programs/explorer/desktop.c (Alexandre Julliard 2006, Hans Leidekker
//! for CodeWeavers 2013). LGPL-2.1-or-later. See THIRD_PARTY_NOTICES.md.

use super::*;
use crate::com::ComPtr;
use crate::misc::{ieframe, ole32, oleaut32, propsys};
use std::cell::RefCell;
use std::ptr::{addr_of_mut, null_mut};
use std::rc::Rc;

const SHELL_WINDOWS: Guid = guid("9ba05972-f6a8-11cf-a442-00a0c90a8f39");
const IID_SHELL_WINDOWS: Guid = guid("85cb6900-4d95-11cf-960c-0080c7f4ee85");
const CLSCTX_LOCAL_SERVER: u32 = 4;
const REGDB_E_CLASSNOTREG: HRESULT = 0x8004_0154u32 as HRESULT;
const CO_E_OBJNOTCONNECTED: HRESULT = 0x8004_01fdu32 as HRESULT;
const SWC_EXPLORER: u64 = 0;
const SWFO_NEEDDISPATCH: u64 = 1;

// Keep apartment-bound interfaces on their acquiring thread. In-flight
// calls retain the cached object even if a reentrant Terminate removes it.
// A pending CreateInstance must not repopulate a terminated collection.
#[derive(Default)]
struct Cache {
    current: Option<Rc<Windows>>,
    opening: bool,
    generation: u64,
}

struct Windows(ComPtr);

impl Drop for Windows {
    fn drop(&mut self) {
        unlock_module();
    }
}

thread_local! {
    static CACHE: RefCell<Cache> = RefCell::new(Cache::default());
}

unsafe fn create() -> Result<Rc<Windows>, HRESULT> {
    let registered =
        ole32::find_registered_class_object(&SHELL_WINDOWS.to_bytes(), CLSCTX_LOCAL_SERVER)
            .ok_or(REGDB_E_CLASSNOTREG)?;
    let factory = registered.query_interface(&IID_IClassFactory)?;
    let mut object = null_mut();
    let hr = com_call_slot_raw(
        factory.as_ptr(),
        3,
        &[
            0,
            &IID_SHELL_WINDOWS as *const Guid as u64,
            addr_of_mut!(object) as u64,
        ],
    )
    .ok_or(E_NOINTERFACE)? as HRESULT;
    if hr < 0 {
        return Err(hr);
    }
    let object = ComPtr::from_raw(object).ok_or(E_NOINTERFACE)?;
    lock_module();
    Ok(Rc::new(Windows(object)))
}

unsafe fn collection(allow_create: bool) -> Result<Rc<Windows>, HRESULT> {
    enum Lookup {
        Existing(Rc<Windows>),
        Open(u64),
    }
    let lookup = CACHE
        .try_with(|state| {
            let mut state = state.borrow_mut();
            if let Some(active) = &state.current {
                return Ok(Lookup::Existing(active.clone()));
            }
            if !allow_create || state.opening {
                return Err(CO_E_OBJNOTCONNECTED);
            }
            state.opening = true;
            Ok(Lookup::Open(state.generation))
        })
        .map_err(|_| CO_E_OBJNOTCONNECTED)??;
    let generation = match lookup {
        Lookup::Open(number) => number,
        Lookup::Existing(active) => return Ok(active),
    };
    let created = create();
    let current = CACHE.with(|state| {
        let mut state = state.borrow_mut();
        state.opening = false;
        if state.generation != generation {
            return false;
        }
        state.current = created.as_ref().ok().cloned();
        true
    });
    if current {
        created
    } else {
        Err(CO_E_OBJNOTCONNECTED)
    }
}

pub(super) unsafe fn initialize() -> u32 {
    u32::from(collection(true).is_ok())
}

#[inline(never)]
pub(super) unsafe extern "win64" fn terminate() {
    let old = CACHE.try_with(|state| {
        let mut state = state.borrow_mut();
        state.generation = state.generation.wrapping_add(1);
        state.current.take()
    });
    drop(old);
}

#[inline(never)]
pub(super) unsafe extern "win64" fn get_shell_windows(create: BOOL) -> *mut c_void {
    match collection(create != FALSE) {
        Ok(windows) => windows.0.clone().into_raw(),
        Err(_) => null_mut(),
    }
}

// The byte SAFEARRAY includes the PIDL terminator. Use a separate VARIANT
// for the root, initialized to VT_EMPTY, as in Wine's shell folder client.
unsafe fn with_location(
    pidl: *const u8,
    action: impl FnOnce(u64, u64) -> Result<HRESULT, HRESULT>,
) -> HRESULT {
    let bytes = shell32::ILGetSize(pidl);
    if bytes < 2 {
        return E_INVALIDARG;
    }
    let mut location = [0u64; 3];
    let mut root = [0u64; 3];
    let hr = propsys::InitVariantFromBuffer(pidl.cast(), bytes, location.as_mut_ptr().cast());
    if hr < 0 {
        return hr;
    }
    let outcome = action(location.as_mut_ptr() as u64, root.as_mut_ptr() as u64);
    oleaut32::VariantClear(location.as_mut_ptr().cast());
    outcome.unwrap_or_else(|error| error)
}

#[inline(never)]
pub(super) unsafe extern "win64" fn notify_location(
    windows: *mut c_void,
    cookie: i32,
    pidl: *const u8,
) -> HRESULT {
    if windows.is_null() {
        return E_POINTER;
    }
    with_location(pidl, |loc, _| {
        let value =
            com_call_slot_raw(windows, 13, &[cookie as u32 as u64, loc]).ok_or(E_NOINTERFACE)?;
        Ok(value as HRESULT)
    })
}

#[inline(never)]
pub(super) unsafe extern "win64" fn find_folder(
    pidl: *const u8,
    _unused: u32,
    hwnd: *mut i32,
    browser: *mut *mut c_void,
) -> HRESULT {
    if !browser.is_null() {
        browser.write_unaligned(null_mut());
    }
    if !hwnd.is_null() {
        hwnd.write_unaligned(0);
    }
    with_location(pidl, |loc, root| {
        let windows = collection(true)?;
        let mut handle = 0i32;
        let mut dispatch = null_mut();
        let options = if browser.is_null() {
            0
        } else {
            SWFO_NEEDDISPATCH
        };
        let hr = com_call_slot_raw(
            windows.0.as_ptr(),
            15,
            &[
                loc,
                root,
                SWC_EXPLORER,
                addr_of_mut!(handle) as u64,
                options,
                addr_of_mut!(dispatch) as u64,
            ],
        )
        .ok_or(E_NOINTERFACE)? as HRESULT;
        let returned = ComPtr::from_raw(dispatch);
        if hr != S_OK {
            return Ok(hr);
        }
        if !browser.is_null() {
            let app = returned
                .ok_or(E_NOINTERFACE)?
                .query_interface(&ieframe::IID_IWebBrowserApp)?;
            browser.write_unaligned(app.into_raw());
        }
        if !hwnd.is_null() {
            hwnd.write_unaligned(handle);
        }
        Ok(S_OK)
    })
}

#[inline(never)]
pub(super) unsafe extern "win64" fn register_pending(
    thread: u32,
    pidl: *const u8,
    _unused: u32,
    cookie: *mut i32,
) -> HRESULT {
    if cookie.is_null() {
        return E_POINTER;
    }
    with_location(pidl, |loc, root| {
        let windows = collection(true)?;
        let mut value = 0i32;
        let hr = com_call_slot_raw(
            windows.0.as_ptr(),
            11,
            &[
                u64::from(thread),
                loc,
                root,
                SWC_EXPLORER,
                addr_of_mut!(value) as u64,
            ],
        )
        .ok_or(E_NOINTERFACE)? as HRESULT;
        if hr == S_OK {
            cookie.write_unaligned(value);
        }
        Ok(hr)
    })
}

#[inline(never)]
pub(super) unsafe extern "win64" fn revoke(cookie: i32) -> HRESULT {
    match collection(true) {
        Ok(windows) => com_call_slot_raw(windows.0.as_ptr(), 12, &[cookie as u32 as u64])
            .map_or(E_NOINTERFACE, |value| value as HRESULT),
        Err(error) => error,
    }
}

#[inline(never)]
pub(super) unsafe extern "win64" fn equal(
    first: *const u8,
    second: *const u8,
    _unknown: BOOL,
) -> BOOL {
    shell32::ILIsEqual(first, second)
}

#[cfg(test)]
mod tests;
