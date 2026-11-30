// Ported from Wine 11.23 dlls/ndfapi/ and include/ndfapi.h (LGPL-2.1-or-later)
//! `ndfapi.dll`: Network Diagnostics Framework (NDF) client API.
//!
//! Provides all 28 exports from Wine's `ndfapi.spec` with tracked `NDFHANDLE`
//! incident sessions, diagnosis completion (`RootCauseCount = 0` when healthy),
//! cancellation, and cleanup.

use crate::com::Guid;
use crate::types::{
    DWORD, E_INVALIDARG, E_NOTIMPL, E_POINTER, HANDLE, HRESULT, HWND, LPVOID, S_FALSE, S_OK, ULONG,
};
use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;
const E_HANDLE: HRESULT = 0x8007_0006u32 as i32;
const E_ABORT: HRESULT = 0x8000_4004u32 as i32;

#[derive(Clone, Debug)]
struct NdfIncident {
    #[allow(dead_code)]
    kind: &'static str,
    #[allow(dead_code)]
    target: String,
    cancelled: bool,
}

static NEXT_NDF_HANDLE: AtomicUsize = AtomicUsize::new(0x4E44_0001);

fn incidents() -> &'static Mutex<HashMap<usize, NdfIncident>> {
    static MAP: OnceLock<Mutex<HashMap<usize, NdfIncident>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

unsafe fn create_incident(kind: &'static str, target: String, out: *mut HANDLE) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let id = NEXT_NDF_HANDLE.fetch_add(1, Ordering::Relaxed);
    incidents().lock().unwrap().insert(
        id,
        NdfIncident {
            kind,
            target,
            cancelled: false,
        },
    );
    unsafe { std::ptr::write_unaligned(out, id as HANDLE) };
    S_OK
}

unsafe fn read_wide_opt(p: *const u16) -> String {
    if p.is_null() {
        String::new()
    } else {
        unsafe { crate::strings::from_wide(p) }
    }
}

// ---------------------------------------------------------------------------
// COM DLL entry points
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    if incidents().lock().unwrap().is_empty() {
        S_OK
    } else {
        S_FALSE
    }
}

pub unsafe extern "win64" fn DllGetClassObject(
    _rclsid: *const Guid,
    _riid: *const Guid,
    ppv: *mut LPVOID,
) -> HRESULT {
    if !ppv.is_null() {
        unsafe { std::ptr::write_unaligned(ppv, std::ptr::null_mut()) };
    }
    CLASS_E_CLASSNOTAVAILABLE
}

pub unsafe extern "win64" fn DllRegisterServer() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn DllUnregisterServer() -> HRESULT {
    S_OK
}

// ---------------------------------------------------------------------------
// Incident creation & lifecycle
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn NdfCreateConnectivityIncident(handle: *mut HANDLE) -> HRESULT {
    unsafe { create_incident("connectivity", String::new(), handle) }
}

pub unsafe extern "win64" fn NdfCreateWebIncident(
    url: *const u16,
    handle: *mut HANDLE,
) -> HRESULT {
    if url.is_null() {
        return E_INVALIDARG;
    }
    let target = unsafe { read_wide_opt(url) };
    unsafe { create_incident("web", target, handle) }
}

pub unsafe extern "win64" fn NdfCreateWebIncidentEx(
    url: *const u16,
    _use_winhttp: i32,
    _module_name: *const u16,
    handle: *mut HANDLE,
) -> HRESULT {
    if url.is_null() {
        return E_INVALIDARG;
    }
    let target = unsafe { read_wide_opt(url) };
    unsafe { create_incident("web_ex", target, handle) }
}

pub unsafe extern "win64" fn NdfCreateWinSockIncident(
    _sock: usize,
    host: *const u16,
    port: u16,
    _app_id: *const u16,
    _user_id: LPVOID,
    handle: *mut HANDLE,
) -> HRESULT {
    let target = format!("{}:{}", unsafe { read_wide_opt(host) }, port);
    unsafe { create_incident("winsock", target, handle) }
}

pub unsafe extern "win64" fn NdfCreateDNSIncident(
    hostname: *const u16,
    _query_type: u16,
    handle: *mut HANDLE,
) -> HRESULT {
    if hostname.is_null() {
        return E_INVALIDARG;
    }
    let target = unsafe { read_wide_opt(hostname) };
    unsafe { create_incident("dns", target, handle) }
}

pub unsafe extern "win64" fn NdfCreateSharingIncident(
    unc_path: *const u16,
    handle: *mut HANDLE,
) -> HRESULT {
    if unc_path.is_null() {
        return E_INVALIDARG;
    }
    let target = unsafe { read_wide_opt(unc_path) };
    unsafe { create_incident("sharing", target, handle) }
}

pub unsafe extern "win64" fn NdfCreateInboundIncident(
    app_id: *const u16,
    _service_id: *const u16,
    _user_id: LPVOID,
    _local_target: LPVOID,
    _protocol: i32,
    _flags: DWORD,
    handle: *mut HANDLE,
) -> HRESULT {
    let target = unsafe { read_wide_opt(app_id) };
    unsafe { create_incident("inbound", target, handle) }
}

pub unsafe extern "win64" fn NdfCreateIncident(
    helper_class_name: *const u16,
    _celt: ULONG,
    _attributes: LPVOID,
    handle: *mut HANDLE,
) -> HRESULT {
    if helper_class_name.is_null() {
        return E_INVALIDARG;
    }
    let target = unsafe { read_wide_opt(helper_class_name) };
    unsafe { create_incident("generic", target, handle) }
}

pub unsafe extern "win64" fn NdfCreateNetConnectionIncident(
    handle: *mut HANDLE,
    _id: *const Guid,
) -> HRESULT {
    unsafe { create_incident("net_connection", String::new(), handle) }
}

pub unsafe extern "win64" fn NdfCreateGroupingIncident(
    cloud_name: *const u16,
    _group_name: *const u16,
    _identity: *const u16,
    _invitation: *const u16,
    _addresses: LPVOID,
    _app_id: *const u16,
    handle: *mut HANDLE,
) -> HRESULT {
    let target = unsafe { read_wide_opt(cloud_name) };
    unsafe { create_incident("grouping", target, handle) }
}

pub unsafe extern "win64" fn NdfCreatePnrpIncident(
    cloud_name: *const u16,
    _peer_name: *const u16,
    _diagnose_publish: i32,
    _app_id: *const u16,
    handle: *mut HANDLE,
) -> HRESULT {
    let target = unsafe { read_wide_opt(cloud_name) };
    unsafe { create_incident("pnrp", target, handle) }
}

pub unsafe extern "win64" fn NdfDiagnoseIncident(
    handle: HANDLE,
    root_cause_count: *mut ULONG,
    root_causes: *mut *mut c_void,
    _dw_wait: DWORD,
    _dw_flags: DWORD,
) -> HRESULT {
    if root_cause_count.is_null() || root_causes.is_null() {
        return E_POINTER;
    }
    let map = incidents().lock().unwrap();
    let Some(inc) = map.get(&(handle as usize)) else {
        return E_HANDLE;
    };
    if inc.cancelled {
        return E_ABORT;
    }
    unsafe {
        std::ptr::write_unaligned(root_cause_count, 0);
        std::ptr::write_unaligned(root_causes, std::ptr::null_mut());
    }
    S_OK
}

pub unsafe extern "win64" fn NdfExecuteDiagnosis(handle: HANDLE, _hwnd: HWND) -> HRESULT {
    let map = incidents().lock().unwrap();
    let Some(inc) = map.get(&(handle as usize)) else {
        return E_HANDLE;
    };
    if inc.cancelled {
        return E_ABORT;
    }
    S_OK
}

pub unsafe extern "win64" fn NdfRepairIncident(
    handle: HANDLE,
    repair_ex: LPVOID,
    _dw_wait: DWORD,
) -> HRESULT {
    if repair_ex.is_null() {
        return E_INVALIDARG;
    }
    let map = incidents().lock().unwrap();
    if !map.contains_key(&(handle as usize)) {
        return E_HANDLE;
    }
    S_OK
}

pub unsafe extern "win64" fn NdfRepairIncidentEx(
    handle: HANDLE,
    repair_ex: LPVOID,
    _dw_wait: DWORD,
    _dw_flags: DWORD,
) -> HRESULT {
    unsafe { NdfRepairIncident(handle, repair_ex, _dw_wait) }
}

pub unsafe extern "win64" fn NdfGetTraceFile(
    handle: HANDLE,
    trace_file_location: *mut *mut u16,
) -> HRESULT {
    if trace_file_location.is_null() {
        return E_POINTER;
    }
    unsafe { std::ptr::write_unaligned(trace_file_location, std::ptr::null_mut()) };
    let map = incidents().lock().unwrap();
    if !map.contains_key(&(handle as usize)) {
        return E_HANDLE;
    }
    E_NOTIMPL
}

pub unsafe extern "win64" fn NdfCancelIncident(handle: HANDLE) -> HRESULT {
    let mut map = incidents().lock().unwrap();
    let Some(inc) = map.get_mut(&(handle as usize)) else {
        return E_HANDLE;
    };
    inc.cancelled = true;
    S_OK
}

pub unsafe extern "win64" fn NdfCloseIncident(handle: HANDLE) -> HRESULT {
    let mut map = incidents().lock().unwrap();
    if map.remove(&(handle as usize)).is_some() {
        S_OK
    } else {
        E_HANDLE
    }
}

// ---------------------------------------------------------------------------
// Rundll32 UI entry points
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn NdfRunDllDiagnoseIncident(
    _hwnd: HWND,
    _hinst: HANDLE,
    _cmd_line: *const u8,
    _cmd_show: i32,
) {
}

pub unsafe extern "win64" fn NdfRunDllDiagnoseNetConnectionIncident(
    _hwnd: HWND,
    _hinst: HANDLE,
    _cmd_line: *const u8,
    _cmd_show: i32,
) {
}

pub unsafe extern "win64" fn NdfRunDllDiagnoseWithAnswerFile(
    _hwnd: HWND,
    _hinst: HANDLE,
    _cmd_line: *const u8,
    _cmd_show: i32,
) {
}

pub unsafe extern "win64" fn NdfRunDllDuplicateIPDefendingSystem(
    _hwnd: HWND,
    _hinst: HANDLE,
    _cmd_line: *const u8,
    _cmd_show: i32,
) {
}

pub unsafe extern "win64" fn NdfRunDllDuplicateIPOffendingSystem(
    _hwnd: HWND,
    _hinst: HANDLE,
    _cmd_line: *const u8,
    _cmd_show: i32,
) {
}

pub unsafe extern "win64" fn NdfRunDllHelpTopic(
    _hwnd: HWND,
    _hinst: HANDLE,
    _cmd_line: *const u8,
    _cmd_show: i32,
) {
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ndf_incident_create_diagnose_cancel_close() {
        let mut h: HANDLE = std::ptr::null_mut();
        let url: Vec<u16> = "https://example.com\0".encode_utf16().collect();
        assert_eq!(unsafe { NdfCreateWebIncident(url.as_ptr(), &mut h) }, S_OK);
        assert!(!h.is_null());

        let mut count: ULONG = 99;
        let mut causes: *mut c_void = 0x1 as *mut c_void;
        assert_eq!(
            unsafe { NdfDiagnoseIncident(h, &mut count, &mut causes, 1000, 0) },
            S_OK
        );
        assert_eq!(count, 0);
        assert!(causes.is_null());

        assert_eq!(unsafe { NdfCancelIncident(h) }, S_OK);
        assert_eq!(
            unsafe { NdfDiagnoseIncident(h, &mut count, &mut causes, 1000, 0) },
            E_ABORT
        );
        assert_eq!(unsafe { NdfCloseIncident(h) }, S_OK);
        assert_eq!(unsafe { NdfCloseIncident(h) }, E_HANDLE);
    }

    #[test]
    fn ndf_connectivity_and_winsock_incidents() {
        let mut h1: HANDLE = std::ptr::null_mut();
        assert_eq!(unsafe { NdfCreateConnectivityIncident(&mut h1) }, S_OK);
        assert_eq!(unsafe { NdfExecuteDiagnosis(h1, std::ptr::null_mut()) }, S_OK);
        assert_eq!(unsafe { NdfCloseIncident(h1) }, S_OK);

        let host: Vec<u16> = "localhost\0".encode_utf16().collect();
        let mut h2: HANDLE = std::ptr::null_mut();
        assert_eq!(
            unsafe {
                NdfCreateWinSockIncident(
                    0,
                    host.as_ptr(),
                    443,
                    std::ptr::null(),
                    std::ptr::null_mut(),
                    &mut h2,
                )
            },
            S_OK
        );
        assert_eq!(unsafe { NdfCloseIncident(h2) }, S_OK);
    }
}
