// Ported from Wine 11.23 dlls/olesvr32/ (LGPL-2.1-or-later)
//! `olesvr32.dll`: Legacy OLE 1.0 Server Library (server & server-document
//! registration, blocking/unblocking, rename/revert/save notifications).

#![allow(non_camel_case_types, non_snake_case, non_upper_case_globals)]

use crate::strings::{read_ansi_z_opt, DEFAULT_MAX_STR_LEN};
use crate::types::*;
use std::collections::BTreeMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::{Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[
    (1, "WEP"),
    (2, "OleRegisterServer"),
    (3, "OleRevokeServer"),
    (4, "OleBlockServer"),
    (5, "OleUnblockServer"),
    (6, "OleRegisterServerDoc"),
    (7, "OleRevokeServerDoc"),
    (8, "OleRenameServerDoc"),
    (9, "OleRevertServerDoc"),
    (10, "OleSavedServerDoc"),
    (11, "OleRevokeObject"),
    (12, "OleQueryServerVersion"),
];

pub const OLE_OK: i32 = 0;
pub const OLE_ERROR_OBJECT: i32 = 13;
pub const OLE_ERROR_ADDRESS: i32 = 16;
pub const OLE_ERROR_HANDLE: i32 = 18;
pub const OLE_ERROR_NAME: i32 = 29;

/// OLE 1.0 server handle types (`LONG_PTR` on Win64).
pub type LHSERVER = isize;
pub type LHSERVERDOC = isize;

struct ServerEntry {
    blocked: bool,
}

struct ServerDocEntry {
    server_handle: LHSERVER,
    doc_name: String,
    saved: bool,
}

static NEXT_HANDLE: AtomicIsize = AtomicIsize::new(1);

fn servers() -> &'static Mutex<BTreeMap<LHSERVER, ServerEntry>> {
    static MAP: OnceLock<Mutex<BTreeMap<LHSERVER, ServerEntry>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(BTreeMap::new()))
}

fn server_docs() -> &'static Mutex<BTreeMap<LHSERVERDOC, ServerDocEntry>> {
    static MAP: OnceLock<Mutex<BTreeMap<LHSERVERDOC, ServerDocEntry>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(BTreeMap::new()))
}

// ---------------------------------------------------------------------------
// Exported OLE 1.0 Server APIs
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn WEP(_n_exit_type: i32) -> i32 {
    1
}

pub unsafe extern "win64" fn OleRegisterServer(
    svrname: LPCSTR,
    _olesvr: *mut c_void,
    lhserver: *mut LHSERVER,
    _hinst: HINSTANCE,
    _osu: i32,
) -> i32 {
    if lhserver.is_null() {
        return OLE_ERROR_ADDRESS;
    }
    let Some(_name) = read_ansi_z_opt(svrname, DEFAULT_MAX_STR_LEN) else {
        return OLE_ERROR_NAME;
    };
    let h = NEXT_HANDLE.fetch_add(1, Ordering::Relaxed);
    let mut map = servers().lock().unwrap_or_else(|e| e.into_inner());
    map.insert(h, ServerEntry { blocked: false });
    std::ptr::write_unaligned(lhserver, h);
    OLE_OK
}

pub unsafe extern "win64" fn OleRevokeServer(h_server: LHSERVER) -> i32 {
    let mut map = servers().lock().unwrap_or_else(|e| e.into_inner());
    if map.remove(&h_server).is_none() {
        return OLE_ERROR_HANDLE;
    }
    drop(map);
    let mut docs = server_docs().lock().unwrap_or_else(|e| e.into_inner());
    docs.retain(|_, d| d.server_handle != h_server);
    OLE_OK
}

pub unsafe extern "win64" fn OleBlockServer(h_server: LHSERVER) -> i32 {
    let mut map = servers().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(entry) = map.get_mut(&h_server) {
        entry.blocked = true;
        OLE_OK
    } else {
        OLE_ERROR_HANDLE
    }
}

pub unsafe extern "win64" fn OleUnblockServer(h_server: LHSERVER, block: *mut BOOL) -> i32 {
    let mut map = servers().lock().unwrap_or_else(|e| e.into_inner());
    let Some(entry) = map.get_mut(&h_server) else {
        return OLE_ERROR_HANDLE;
    };
    entry.blocked = false;
    if !block.is_null() {
        std::ptr::write_unaligned(block, FALSE);
    }
    OLE_OK
}

pub unsafe extern "win64" fn OleRegisterServerDoc(
    h_server: LHSERVER,
    docname: LPCSTR,
    _document: *mut c_void,
    h_ret: *mut LHSERVERDOC,
) -> i32 {
    if h_ret.is_null() {
        return OLE_ERROR_ADDRESS;
    }
    let Some(name) = read_ansi_z_opt(docname, DEFAULT_MAX_STR_LEN) else {
        return OLE_ERROR_NAME;
    };
    let exists = servers().lock().unwrap_or_else(|e| e.into_inner()).contains_key(&h_server);
    if !exists {
        return OLE_ERROR_HANDLE;
    }
    let h = NEXT_HANDLE.fetch_add(1, Ordering::Relaxed);
    let mut docs = server_docs().lock().unwrap_or_else(|e| e.into_inner());
    docs.insert(
        h,
        ServerDocEntry {
            server_handle: h_server,
            doc_name: name,
            saved: false,
        },
    );
    std::ptr::write_unaligned(h_ret, h);
    OLE_OK
}

pub unsafe extern "win64" fn OleRevokeServerDoc(h_server_doc: LHSERVERDOC) -> i32 {
    let mut docs = server_docs().lock().unwrap_or_else(|e| e.into_inner());
    if docs.remove(&h_server_doc).is_some() {
        OLE_OK
    } else {
        OLE_ERROR_HANDLE
    }
}

pub unsafe extern "win64" fn OleRenameServerDoc(h_doc: LHSERVERDOC, new_name: LPCSTR) -> i32 {
    let Some(name) = read_ansi_z_opt(new_name, DEFAULT_MAX_STR_LEN) else {
        return OLE_ERROR_NAME;
    };
    let mut docs = server_docs().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(entry) = docs.get_mut(&h_doc) {
        entry.doc_name = name;
        OLE_OK
    } else {
        OLE_ERROR_HANDLE
    }
}

pub unsafe extern "win64" fn OleRevertServerDoc(h_doc: LHSERVERDOC) -> i32 {
    let docs = server_docs().lock().unwrap_or_else(|e| e.into_inner());
    if docs.contains_key(&h_doc) {
        OLE_OK
    } else {
        OLE_ERROR_HANDLE
    }
}

pub unsafe extern "win64" fn OleSavedServerDoc(h_doc: LHSERVERDOC) -> i32 {
    let mut docs = server_docs().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(entry) = docs.get_mut(&h_doc) {
        entry.saved = true;
        OLE_OK
    } else {
        OLE_ERROR_HANDLE
    }
}

pub unsafe extern "win64" fn OleRevokeObject(ole_client: *mut c_void) -> i32 {
    if ole_client.is_null() {
        OLE_ERROR_OBJECT
    } else {
        OLE_OK
    }
}

pub unsafe extern "win64" fn OleQueryServerVersion() -> u32 {
    0x0100 // OLE 1.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn server_and_doc_lifecycle() {
        unsafe {
            // Initialize to -1 to confirm full 64-bit LHSERVER / LHSERVERDOC write
            let mut hsrv: LHSERVER = -1;
            assert_eq!(
                OleRegisterServer(
                    b"Paintbrush\0".as_ptr(),
                    std::ptr::null_mut(),
                    &mut hsrv,
                    std::ptr::null_mut(),
                    0,
                ),
                OLE_OK
            );
            assert!(hsrv > 0 && (hsrv as u64 >> 32) == 0);
            assert_eq!(OleBlockServer(hsrv), OLE_OK);
            let mut still_blocked: BOOL = TRUE;
            assert_eq!(OleUnblockServer(hsrv, &mut still_blocked), OLE_OK);
            assert_eq!(still_blocked, FALSE);

            let mut hdoc: LHSERVERDOC = -1;
            assert_eq!(
                OleRegisterServerDoc(hsrv, b"Canvas1\0".as_ptr(), std::ptr::null_mut(), &mut hdoc),
                OLE_OK
            );
            assert!(hdoc > 0 && (hdoc as u64 >> 32) == 0);
            assert_eq!(OleRenameServerDoc(hdoc, b"Canvas2\0".as_ptr()), OLE_OK);
            assert_eq!(OleSavedServerDoc(hdoc), OLE_OK);
            assert_eq!(OleRevertServerDoc(hdoc), OLE_OK);
            assert_eq!(OleRevokeServerDoc(hdoc), OLE_OK);
            assert_eq!(OleRevokeServerDoc(hdoc), OLE_ERROR_HANDLE);

            assert_eq!(OleRevokeServer(hsrv), OLE_OK);
            assert_eq!(OleRevokeServer(hsrv), OLE_ERROR_HANDLE);
            assert_eq!(OleQueryServerVersion(), 0x0100);
            assert_eq!(WEP(0), 1);
        }
    }
}
