// Ported from Wine 11.23 dlls/amsi/ and include/amsi.idl (LGPL-2.1-or-later)

//! `amsi.dll`: Windows Antimalware Scan Interface (AMSI).
//!
//! Exports `AmsiInitialize`, `AmsiUninitialize`, `AmsiOpenSession`,
//! `AmsiCloseSession`, `AmsiScanBuffer`, `AmsiScanString`,
//! `AmsiUacInitialize`, `AmsiUacScan`, `AmsiUacUninitialize`,
//! `DllCanUnloadNow`, `DllGetClassObject`, `DllRegisterServer`,
//! and `DllUnregisterServer`.

use crate::types::{E_INVALIDARG, HRESULT, LPCWSTR, S_FALSE, S_OK};
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as HRESULT;

pub const AMSI_RESULT_CLEAN: u32 = 0x0000;
pub const AMSI_RESULT_NOT_DETECTED: u32 = 0x0001;

struct AmsiContext {
    _app_name: String,
    sessions: HashSet<usize>,
}

static NEXT_AMSI_HANDLE: AtomicUsize = AtomicUsize::new(0x0A35_0001);

fn contexts() -> &'static Mutex<HashMap<usize, AmsiContext>> {
    static MAP: OnceLock<Mutex<HashMap<usize, AmsiContext>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

fn uac_contexts() -> &'static Mutex<HashSet<usize>> {
    static SET: OnceLock<Mutex<HashSet<usize>>> = OnceLock::new();
    SET.get_or_init(|| Mutex::new(HashSet::new()))
}

// ============================================================================
// Exported Win64 APIs (amsi.spec)
// ============================================================================

pub unsafe extern "win64" fn AmsiInitialize(
    app_name: LPCWSTR,
    amsi_context: *mut *mut c_void,
) -> HRESULT {
    if app_name.is_null() || amsi_context.is_null() {
        return E_INVALIDARG;
    }
    let name = crate::strings::from_wide(app_name);
    let h = NEXT_AMSI_HANDLE.fetch_add(1, Ordering::Relaxed);
    contexts()
        .lock()
        .unwrap()
        .insert(h, AmsiContext { _app_name: name, sessions: HashSet::new() });
    std::ptr::write_unaligned(amsi_context, h as *mut c_void);
    S_OK
}

pub unsafe extern "win64" fn AmsiUninitialize(amsi_context: *mut c_void) {
    if amsi_context.is_null() {
        return;
    }
    contexts().lock().unwrap().remove(&(amsi_context as usize));
}

pub unsafe extern "win64" fn AmsiOpenSession(
    amsi_context: *mut c_void,
    amsi_session: *mut *mut c_void,
) -> HRESULT {
    if amsi_context.is_null() || amsi_session.is_null() {
        return E_INVALIDARG;
    }
    let mut map = contexts().lock().unwrap();
    let Some(ctx) = map.get_mut(&(amsi_context as usize)) else {
        return E_INVALIDARG;
    };
    let s = NEXT_AMSI_HANDLE.fetch_add(1, Ordering::Relaxed);
    ctx.sessions.insert(s);
    std::ptr::write_unaligned(amsi_session, s as *mut c_void);
    S_OK
}

pub unsafe extern "win64" fn AmsiCloseSession(
    amsi_context: *mut c_void,
    amsi_session: *mut c_void,
) {
    if amsi_context.is_null() || amsi_session.is_null() {
        return;
    }
    if let Some(ctx) = contexts().lock().unwrap().get_mut(&(amsi_context as usize)) {
        ctx.sessions.remove(&(amsi_session as usize));
    }
}

pub unsafe extern "win64" fn AmsiScanBuffer(
    amsi_context: *mut c_void,
    buffer: *const c_void,
    length: u32,
    _content_name: LPCWSTR,
    amsi_session: *mut c_void,
    result: *mut u32,
) -> HRESULT {
    if amsi_context.is_null() || result.is_null() || (length > 0 && buffer.is_null()) {
        return E_INVALIDARG;
    }
    let map = contexts().lock().unwrap();
    let Some(ctx) = map.get(&(amsi_context as usize)) else {
        return E_INVALIDARG;
    };
    if !amsi_session.is_null() && !ctx.sessions.contains(&(amsi_session as usize)) {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(
        result,
        if length == 0 { AMSI_RESULT_CLEAN } else { AMSI_RESULT_NOT_DETECTED },
    );
    S_OK
}

pub unsafe extern "win64" fn AmsiScanString(
    amsi_context: *mut c_void,
    string: LPCWSTR,
    _content_name: LPCWSTR,
    amsi_session: *mut c_void,
    result: *mut u32,
) -> HRESULT {
    if amsi_context.is_null() || string.is_null() || result.is_null() {
        return E_INVALIDARG;
    }
    let map = contexts().lock().unwrap();
    let Some(ctx) = map.get(&(amsi_context as usize)) else {
        return E_INVALIDARG;
    };
    if !amsi_session.is_null() && !ctx.sessions.contains(&(amsi_session as usize)) {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(result, AMSI_RESULT_NOT_DETECTED);
    S_OK
}

pub unsafe extern "win64" fn AmsiUacInitialize(amsi_context: *mut *mut c_void) -> HRESULT {
    if amsi_context.is_null() {
        return E_INVALIDARG;
    }
    let h = NEXT_AMSI_HANDLE.fetch_add(1, Ordering::Relaxed);
    uac_contexts().lock().unwrap().insert(h);
    std::ptr::write_unaligned(amsi_context, h as *mut c_void);
    S_OK
}

pub unsafe extern "win64" fn AmsiUacScan(
    amsi_context: *mut c_void,
    uac_request_info: *const c_void,
    result: *mut u32,
) -> HRESULT {
    if amsi_context.is_null() || uac_request_info.is_null() || result.is_null() {
        return E_INVALIDARG;
    }
    if !uac_contexts().lock().unwrap().contains(&(amsi_context as usize)) {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(result, AMSI_RESULT_NOT_DETECTED);
    S_OK
}

pub unsafe extern "win64" fn AmsiUacUninitialize(amsi_context: *mut c_void) {
    if !amsi_context.is_null() {
        uac_contexts().lock().unwrap().remove(&(amsi_context as usize));
    }
}

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    S_FALSE
}

pub unsafe extern "win64" fn DllGetClassObject(
    _rclsid: *const c_void,
    _riid: *const c_void,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if !ppv.is_null() {
        std::ptr::write_unaligned(ppv, std::ptr::null_mut());
    }
    CLASS_E_CLASSNOTAVAILABLE
}

pub unsafe extern "win64" fn DllRegisterServer() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn DllUnregisterServer() -> HRESULT {
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn amsi_session_scan_buffer_string_and_uac() {
        unsafe {
            let app = crate::strings::to_wide_z("TestHost");
            let mut ctx: *mut c_void = std::ptr::null_mut();
            assert_eq!(AmsiInitialize(std::ptr::null(), &mut ctx), E_INVALIDARG);
            assert_eq!(AmsiInitialize(app.as_ptr(), &mut ctx), S_OK);
            assert!(!ctx.is_null());

            let mut sess: *mut c_void = std::ptr::null_mut();
            assert_eq!(AmsiOpenSession(ctx, &mut sess), S_OK);
            assert!(!sess.is_null());

            let sample = b"benign script payload";
            let mut res = 0xDEADu32;
            assert_eq!(
                AmsiScanBuffer(ctx, sample.as_ptr() as *const c_void, sample.len() as u32, std::ptr::null(), sess, &mut res),
                S_OK
            );
            assert_eq!(res, AMSI_RESULT_NOT_DETECTED);

            // Empty buffer returns AMSI_RESULT_CLEAN
            assert_eq!(
                AmsiScanBuffer(ctx, std::ptr::null(), 0, std::ptr::null(), sess, &mut res),
                S_OK
            );
            assert_eq!(res, AMSI_RESULT_CLEAN);

            let script = crate::strings::to_wide_z("Write-Host 'hi'");
            res = 0xDEAD;
            assert_eq!(AmsiScanString(ctx, script.as_ptr(), std::ptr::null(), sess, &mut res), S_OK);
            assert_eq!(res, AMSI_RESULT_NOT_DETECTED);

            AmsiCloseSession(ctx, sess);
            // Closed session rejected
            assert_eq!(AmsiScanString(ctx, script.as_ptr(), std::ptr::null(), sess, &mut res), E_INVALIDARG);
            AmsiUninitialize(ctx);

            // UAC flow
            let mut uac: *mut c_void = std::ptr::null_mut();
            assert_eq!(AmsiUacInitialize(&mut uac), S_OK);
            let dummy = 0u64;
            res = 0xDEAD;
            assert_eq!(AmsiUacScan(uac, &dummy as *const u64 as *const c_void, &mut res), S_OK);
            assert_eq!(res, AMSI_RESULT_NOT_DETECTED);
            AmsiUacUninitialize(uac);
        }
    }
}
