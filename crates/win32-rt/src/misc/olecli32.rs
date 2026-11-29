// Ported from Wine 11.23 dlls/olecli32/ (LGPL-2.1-or-later)
//! `olecli32.dll`: Legacy OLE 1.0 Client Library (client document registration,
//! clipboard format probes, DC metafile check, object lifecycle & metadata).

#![allow(non_camel_case_types, non_snake_case, non_upper_case_globals)]

use crate::com::write_null_out;
use crate::misc::gdi32::GetObjectType;
use crate::strings::{read_ansi_z_opt, DEFAULT_MAX_STR_LEN};
use crate::types::*;
use crate::user32::misc::{IsClipboardFormatAvailable, RegisterClipboardFormatA};
use std::collections::BTreeMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::{Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[
    (1, "WEP"),
    (2, "OleDelete"),
    (3, "OleSaveToStream"),
    (4, "OleLoadFromStream"),
    (6, "OleClone"),
    (7, "OleCopyFromLink"),
    (8, "OleEqual"),
    (9, "OleQueryLinkFromClip"),
    (10, "OleQueryCreateFromClip"),
    (11, "OleCreateLinkFromClip"),
    (12, "OleCreateFromClip"),
    (13, "OleCopyToClipboard"),
    (14, "OleQueryType"),
    (15, "OleSetHostNames"),
    (16, "OleSetTargetDevice"),
    (17, "OleSetBounds"),
    (18, "OleQueryBounds"),
    (19, "OleDraw"),
    (20, "OleQueryOpen"),
    (21, "OleActivate"),
    (22, "OleUpdate"),
    (23, "OleReconnect"),
    (24, "OleGetLinkUpdateOptions"),
    (25, "OleSetLinkUpdateOptions"),
    (26, "OleEnumFormats"),
    (27, "OleClose"),
    (28, "OleGetData"),
    (29, "OleSetData"),
    (30, "OleQueryProtocol"),
    (31, "OleQueryOutOfDate"),
    (32, "OleObjectConvert"),
    (33, "OleCreateFromTemplate"),
    (34, "OleCreate"),
    (35, "OleQueryReleaseStatus"),
    (36, "OleQueryReleaseError"),
    (37, "OleQueryReleaseMethod"),
    (38, "OleCreateFromFile"),
    (39, "OleCreateLinkFromFile"),
    (40, "OleRelease"),
    (41, "OleRegisterClientDoc"),
    (42, "OleRevokeClientDoc"),
    (43, "OleRenameClientDoc"),
    (44, "OleRevertClientDoc"),
    (45, "OleSavedClientDoc"),
    (46, "OleRename"),
    (47, "OleEnumObjects"),
    (48, "OleQueryName"),
    (49, "OleSetColorScheme"),
    (50, "OleRequestData"),
    (54, "OleLockServer"),
    (55, "OleUnlockServer"),
    (56, "OleQuerySize"),
    (57, "OleExecute"),
    (58, "OleCreateInvisible"),
    (59, "OleQueryClientVersion"),
    (60, "OleIsDcMeta"),
];

// OLESTATUS constants (Wine 11.23 dlls/olecli32/olecli.h)
pub const OLE_OK: i32 = 0;
pub const OLE_ERROR_MEMORY: i32 = 4;
pub const OLE_ERROR_STREAM: i32 = 5;
pub const OLE_ERROR_STATIC: i32 = 6;
pub const OLE_ERROR_BLANK: i32 = 7;
pub const OLE_ERROR_DRAW: i32 = 8;
pub const OLE_ERROR_CLIPBOARD: i32 = 11;
pub const OLE_ERROR_FORMAT: i32 = 12;
pub const OLE_ERROR_OBJECT: i32 = 13;
pub const OLE_ERROR_OPTION: i32 = 14;
pub const OLE_ERROR_PROTOCOL: i32 = 15;
pub const OLE_ERROR_ADDRESS: i32 = 16;
pub const OLE_ERROR_NOT_EQUAL: i32 = 17;
pub const OLE_ERROR_HANDLE: i32 = 18;
pub const OLE_ERROR_GENERIC: i32 = 19;
pub const OLE_ERROR_NAME: i32 = 29;
pub const OLE_ERROR_NOT_OPEN: i32 = 34;

const OT_STATIC: i32 = 3;
const OBJ_METADC: u32 = 4;

struct ClientDocEntry {
    doc_name: String,
    saved: bool,
}

static NEXT_CLIENT_DOC: AtomicI32 = AtomicI32::new(1);

fn client_docs() -> &'static Mutex<BTreeMap<i32, ClientDocEntry>> {
    static DOCS: OnceLock<Mutex<BTreeMap<i32, ClientDocEntry>>> = OnceLock::new();
    DOCS.get_or_init(|| Mutex::new(BTreeMap::new()))
}

// ---------------------------------------------------------------------------
// Exported OLE 1.0 Client APIs
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn WEP(_n_exit_type: i32) -> i32 {
    1
}

pub unsafe extern "win64" fn OleRegisterClientDoc(
    classname: LPCSTR,
    docname: LPCSTR,
    _reserved: i32,
    lplhclientdoc: *mut i32,
) -> i32 {
    if lplhclientdoc.is_null() {
        return OLE_ERROR_ADDRESS;
    }
    let Some(_cls) = read_ansi_z_opt(classname, DEFAULT_MAX_STR_LEN) else {
        return OLE_ERROR_NAME;
    };
    let Some(doc) = read_ansi_z_opt(docname, DEFAULT_MAX_STR_LEN) else {
        return OLE_ERROR_NAME;
    };
    let handle = NEXT_CLIENT_DOC.fetch_add(1, Ordering::Relaxed);
    let mut map = client_docs().lock().unwrap_or_else(|e| e.into_inner());
    map.insert(
        handle,
        ClientDocEntry {
            doc_name: doc,
            saved: false,
        },
    );
    std::ptr::write_unaligned(lplhclientdoc, handle);
    OLE_OK
}

pub unsafe extern "win64" fn OleRevokeClientDoc(lhclientdoc: i32) -> i32 {
    let mut map = client_docs().lock().unwrap_or_else(|e| e.into_inner());
    if map.remove(&lhclientdoc).is_some() {
        OLE_OK
    } else {
        OLE_ERROR_HANDLE
    }
}

pub unsafe extern "win64" fn OleRenameClientDoc(lhclientdoc: i32, new_name: LPCSTR) -> i32 {
    let Some(name) = read_ansi_z_opt(new_name, DEFAULT_MAX_STR_LEN) else {
        return OLE_ERROR_NAME;
    };
    let mut map = client_docs().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(entry) = map.get_mut(&lhclientdoc) {
        entry.doc_name = name;
        OLE_OK
    } else {
        OLE_ERROR_HANDLE
    }
}

pub unsafe extern "win64" fn OleRevertClientDoc(lhclientdoc: i32) -> i32 {
    let map = client_docs().lock().unwrap_or_else(|e| e.into_inner());
    if map.contains_key(&lhclientdoc) {
        OLE_OK
    } else {
        OLE_ERROR_HANDLE
    }
}

pub unsafe extern "win64" fn OleSavedClientDoc(lhclientdoc: i32) -> i32 {
    let mut map = client_docs().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(entry) = map.get_mut(&lhclientdoc) {
        entry.saved = true;
        OLE_OK
    } else {
        OLE_ERROR_HANDLE
    }
}

pub unsafe extern "win64" fn OleQueryLinkFromClip(
    protocol: LPCSTR,
    _renderopt: i32,
    clipformat: i32,
) -> i32 {
    if protocol.is_null() {
        return OLE_ERROR_PROTOCOL;
    }
    let cf_link = RegisterClipboardFormatA(b"ObjectLink\0".as_ptr());
    if cf_link != 0 && IsClipboardFormatAvailable(cf_link) != 0 {
        if clipformat == 0 || IsClipboardFormatAvailable(clipformat as u32) != 0 {
            return OLE_OK;
        }
    }
    OLE_ERROR_FORMAT
}

pub unsafe extern "win64" fn OleQueryCreateFromClip(
    protocol: LPCSTR,
    _renderopt: i32,
    clipformat: i32,
) -> i32 {
    if protocol.is_null() {
        return OLE_ERROR_PROTOCOL;
    }
    let cf_owner = RegisterClipboardFormatA(b"OwnerLink\0".as_ptr());
    if cf_owner != 0 && IsClipboardFormatAvailable(cf_owner) != 0 {
        if clipformat == 0 || IsClipboardFormatAvailable(clipformat as u32) != 0 {
            return OLE_OK;
        }
    }
    OLE_ERROR_FORMAT
}

pub unsafe extern "win64" fn OleCreateLinkFromClip(
    _protocol: LPCSTR,
    _client: *mut c_void,
    _lhclientdoc: i32,
    _objname: LPCSTR,
    pp_obj: *mut *mut c_void,
    _renderopt: i32,
    _clipformat: i32,
) -> i32 {
    write_null_out(pp_obj);
    OLE_ERROR_CLIPBOARD
}

pub unsafe extern "win64" fn OleCreateFromClip(
    _protocol: LPCSTR,
    _client: *mut c_void,
    _lhclientdoc: i32,
    _objname: LPCSTR,
    pp_obj: *mut *mut c_void,
    _renderopt: i32,
    _clipformat: i32,
) -> i32 {
    write_null_out(pp_obj);
    OLE_ERROR_CLIPBOARD
}

pub unsafe extern "win64" fn OleDelete(oleob: *mut c_void) -> i32 {
    if oleob.is_null() {
        OLE_ERROR_OBJECT
    } else {
        OLE_OK
    }
}

pub unsafe extern "win64" fn OleRelease(oleob: *mut c_void) -> i32 {
    if oleob.is_null() {
        OLE_ERROR_OBJECT
    } else {
        OLE_OK
    }
}

pub unsafe extern "win64" fn OleSetHostNames(
    oleob: *mut c_void,
    _client_name: LPCSTR,
    _doc_name: LPCSTR,
) -> i32 {
    if oleob.is_null() {
        OLE_ERROR_OBJECT
    } else {
        OLE_OK
    }
}

pub unsafe extern "win64" fn OleQueryType(oleob: *mut c_void, ptype: *mut i32) -> i32 {
    if oleob.is_null() {
        return OLE_ERROR_OBJECT;
    }
    if ptype.is_null() {
        return OLE_ERROR_ADDRESS;
    }
    std::ptr::write_unaligned(ptype, OT_STATIC);
    OLE_OK
}

pub unsafe extern "win64" fn OleQueryBounds(oleob: *mut c_void, prect: *mut [i32; 4]) -> i32 {
    if oleob.is_null() {
        return OLE_ERROR_OBJECT;
    }
    if prect.is_null() {
        return OLE_ERROR_ADDRESS;
    }
    std::ptr::write_unaligned(prect, [0, 0, 0, 0]);
    OLE_OK
}

pub unsafe extern "win64" fn OleDraw(
    oleob: *mut c_void,
    hdc: usize,
    _bounds: *const [i32; 4],
    _wbounds: *const [i32; 4],
    _hdc_format: usize,
) -> i32 {
    if oleob.is_null() {
        return OLE_ERROR_OBJECT;
    }
    if hdc == 0 {
        return OLE_ERROR_DRAW;
    }
    OLE_OK
}

pub unsafe extern "win64" fn OleIsDcMeta(hdc: usize) -> BOOL {
    if GetObjectType(hdc) == OBJ_METADC { TRUE } else { FALSE }
}

pub unsafe extern "win64" fn OleQueryClientVersion() -> u32 {
    0x0100 // OLE 1.0
}

pub unsafe extern "win64" fn OleSaveToStream(_p_pstm: *mut c_void, _p_stm: *mut c_void) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn OleLoadFromStream(
    _p_stm: *mut c_void,
    _riid: *const crate::com::Guid,
    ppv_obj: *mut *mut c_void,
) -> HRESULT {
    write_null_out(ppv_obj);
    E_NOTIMPL
}

pub unsafe extern "win64" fn OleCreate(
    _rclsid: *const crate::com::Guid,
    _riid: *const crate::com::Guid,
    _renderopt: u32,
    _p_format_etc: *mut c_void,
    _p_client_site: *mut c_void,
    _p_stg: *mut c_void,
    ppv_obj: *mut *mut c_void,
) -> HRESULT {
    write_null_out(ppv_obj);
    E_NOTIMPL
}

pub unsafe extern "win64" fn OleCreateFromFile(
    _rclsid: *const crate::com::Guid,
    _lpsz_file_name: LPCWSTR,
    _riid: *const crate::com::Guid,
    _renderopt: u32,
    _lp_format_etc: *mut c_void,
    _p_client_site: *mut c_void,
    _p_stg: *mut c_void,
    ppv_obj: *mut *mut c_void,
) -> HRESULT {
    write_null_out(ppv_obj);
    E_NOTIMPL
}

pub unsafe extern "win64" fn OleClone(
    _obj: *mut c_void,
    _client: *mut c_void,
    _lhdoc: i32,
    _name: LPCSTR,
    pp_obj: *mut *mut c_void,
) -> i32 {
    write_null_out(pp_obj);
    OLE_ERROR_OBJECT
}

pub unsafe extern "win64" fn OleCopyFromLink(
    _obj: *mut c_void,
    _proto: LPCSTR,
    _client: *mut c_void,
    _lhdoc: i32,
    _name: LPCSTR,
    pp_obj: *mut *mut c_void,
) -> i32 {
    write_null_out(pp_obj);
    OLE_ERROR_OBJECT
}

pub unsafe extern "win64" fn OleEqual(obj1: *mut c_void, obj2: *mut c_void) -> i32 {
    if obj1.is_null() || obj2.is_null() {
        return OLE_ERROR_OBJECT;
    }
    if obj1 == obj2 { OLE_OK } else { OLE_ERROR_NOT_EQUAL }
}

pub unsafe extern "win64" fn OleCopyToClipboard(obj: *mut c_void) -> i32 {
    if obj.is_null() { OLE_ERROR_OBJECT } else { OLE_ERROR_CLIPBOARD }
}

pub unsafe extern "win64" fn OleSetTargetDevice(obj: *mut c_void, _hdev: HANDLE) -> i32 {
    if obj.is_null() { OLE_ERROR_OBJECT } else { OLE_OK }
}

pub unsafe extern "win64" fn OleSetBounds(obj: *mut c_void, prect: *const [i32; 4]) -> i32 {
    if obj.is_null() {
        return OLE_ERROR_OBJECT;
    }
    if prect.is_null() {
        return OLE_ERROR_ADDRESS;
    }
    OLE_OK
}

pub unsafe extern "win64" fn OleQueryOpen(obj: *mut c_void) -> i32 {
    if obj.is_null() { OLE_ERROR_OBJECT } else { OLE_ERROR_NOT_OPEN }
}

pub unsafe extern "win64" fn OleActivate(
    obj: *mut c_void,
    _verb: u32,
    _show: BOOL,
    _take_focus: BOOL,
    _hwnd: HWND,
    _bounds: *const [i32; 4],
) -> i32 {
    if obj.is_null() { OLE_ERROR_OBJECT } else { OLE_ERROR_GENERIC }
}

pub unsafe extern "win64" fn OleUpdate(obj: *mut c_void) -> i32 {
    if obj.is_null() { OLE_ERROR_OBJECT } else { OLE_OK }
}

pub unsafe extern "win64" fn OleReconnect(obj: *mut c_void) -> i32 {
    if obj.is_null() { OLE_ERROR_OBJECT } else { OLE_OK }
}

pub unsafe extern "win64" fn OleGetLinkUpdateOptions(obj: *mut c_void, popt: *mut i32) -> i32 {
    if obj.is_null() {
        return OLE_ERROR_OBJECT;
    }
    if !popt.is_null() {
        std::ptr::write_unaligned(popt, 0);
    }
    OLE_OK
}

pub unsafe extern "win64" fn OleSetLinkUpdateOptions(obj: *mut c_void, _opt: i32) -> i32 {
    if obj.is_null() { OLE_ERROR_OBJECT } else { OLE_OK }
}

pub unsafe extern "win64" fn OleEnumFormats(_obj: *mut c_void, _fmt: u32) -> u32 {
    0
}

pub unsafe extern "win64" fn OleClose(obj: *mut c_void) -> i32 {
    if obj.is_null() { OLE_ERROR_OBJECT } else { OLE_OK }
}

pub unsafe extern "win64" fn OleGetData(obj: *mut c_void, _fmt: u32, phdata: *mut HANDLE) -> i32 {
    if !phdata.is_null() {
        std::ptr::write_unaligned(phdata, std::ptr::null_mut());
    }
    if obj.is_null() { OLE_ERROR_OBJECT } else { OLE_ERROR_FORMAT }
}

pub unsafe extern "win64" fn OleSetData(obj: *mut c_void, _fmt: u32, _hdata: HANDLE) -> i32 {
    if obj.is_null() { OLE_ERROR_OBJECT } else { OLE_ERROR_FORMAT }
}

pub unsafe extern "win64" fn OleQueryProtocol(_obj: *mut c_void, _proto: LPCSTR) -> *mut c_void {
    std::ptr::null_mut()
}

pub unsafe extern "win64" fn OleQueryOutOfDate(obj: *mut c_void) -> i32 {
    if obj.is_null() { OLE_ERROR_OBJECT } else { OLE_OK }
}

pub unsafe extern "win64" fn OleObjectConvert(
    _obj: *mut c_void,
    _proto: LPCSTR,
    _client: *mut c_void,
    _lhdoc: i32,
    _name: LPCSTR,
    pp_obj: *mut *mut c_void,
) -> i32 {
    write_null_out(pp_obj);
    OLE_ERROR_PROTOCOL
}

pub unsafe extern "win64" fn OleCreateFromTemplate(
    _proto: LPCSTR,
    _client: *mut c_void,
    _template: LPCSTR,
    _lhdoc: i32,
    _name: LPCSTR,
    pp_obj: *mut *mut c_void,
    _renderopt: i32,
    _cf: i32,
) -> i32 {
    write_null_out(pp_obj);
    OLE_ERROR_GENERIC
}

pub unsafe extern "win64" fn OleQueryReleaseStatus(obj: *mut c_void) -> i32 {
    if obj.is_null() { OLE_ERROR_OBJECT } else { OLE_OK }
}

pub unsafe extern "win64" fn OleQueryReleaseError(obj: *mut c_void) -> i32 {
    if obj.is_null() { OLE_ERROR_OBJECT } else { OLE_OK }
}

pub unsafe extern "win64" fn OleQueryReleaseMethod(_obj: *mut c_void) -> i32 {
    0 // OLE_NONE
}

pub unsafe extern "win64" fn OleCreateLinkFromFile(
    _proto: LPCSTR,
    _client: *mut c_void,
    _cls: LPCSTR,
    _file: LPCSTR,
    _item: LPCSTR,
    _lhdoc: i32,
    _name: LPCSTR,
    pp_obj: *mut *mut c_void,
    _renderopt: i32,
    _cf: i32,
) -> i32 {
    write_null_out(pp_obj);
    OLE_ERROR_GENERIC
}

pub unsafe extern "win64" fn OleRename(obj: *mut c_void, _new_name: LPCSTR) -> i32 {
    if obj.is_null() { OLE_ERROR_OBJECT } else { OLE_OK }
}

pub unsafe extern "win64" fn OleEnumObjects(
    lhclientdoc: i32,
    pp_obj: *mut *mut c_void,
) -> i32 {
    if pp_obj.is_null() {
        return OLE_ERROR_ADDRESS;
    }
    let map = client_docs().lock().unwrap_or_else(|e| e.into_inner());
    if !map.contains_key(&lhclientdoc) {
        return OLE_ERROR_HANDLE;
    }
    write_null_out(pp_obj);
    OLE_OK
}

pub unsafe extern "win64" fn OleQueryName(
    obj: *mut c_void,
    buf: LPSTR,
    pcbuf: *mut u32,
) -> i32 {
    if obj.is_null() {
        return OLE_ERROR_OBJECT;
    }
    if !pcbuf.is_null() {
        std::ptr::write_unaligned(pcbuf, 0);
    }
    if !buf.is_null() {
        std::ptr::write_unaligned(buf, 0);
    }
    OLE_OK
}

pub unsafe extern "win64" fn OleSetColorScheme(obj: *mut c_void, _pal: *const c_void) -> i32 {
    if obj.is_null() { OLE_ERROR_OBJECT } else { OLE_OK }
}

pub unsafe extern "win64" fn OleRequestData(obj: *mut c_void, _fmt: u32) -> i32 {
    if obj.is_null() { OLE_ERROR_OBJECT } else { OLE_ERROR_FORMAT }
}

pub unsafe extern "win64" fn OleLockServer(_obj: *mut c_void, phsrv: *mut i32) -> i32 {
    if !phsrv.is_null() {
        std::ptr::write_unaligned(phsrv, 0);
    }
    OLE_ERROR_OBJECT
}

pub unsafe extern "win64" fn OleUnlockServer(_hsrv: i32) -> i32 {
    OLE_ERROR_HANDLE
}

pub unsafe extern "win64" fn OleQuerySize(obj: *mut c_void, psize: *mut u32) -> i32 {
    if obj.is_null() {
        return OLE_ERROR_OBJECT;
    }
    if !psize.is_null() {
        std::ptr::write_unaligned(psize, 0);
    }
    OLE_OK
}

pub unsafe extern "win64" fn OleExecute(obj: *mut c_void, _hcmds: HANDLE, _res: u32) -> i32 {
    if obj.is_null() { OLE_ERROR_OBJECT } else { OLE_ERROR_GENERIC }
}

pub unsafe extern "win64" fn OleCreateInvisible(
    _proto: LPCSTR,
    _client: *mut c_void,
    _cls: LPCSTR,
    _lhdoc: i32,
    _name: LPCSTR,
    pp_obj: *mut *mut c_void,
    _renderopt: i32,
    _cf: i32,
    _activate: BOOL,
) -> i32 {
    write_null_out(pp_obj);
    OLE_ERROR_GENERIC
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn client_doc_lifecycle_and_object_queries() {
        unsafe {
            let mut hdoc: i32 = 0;
            assert_eq!(
                OleRegisterClientDoc(b"TestApp\0".as_ptr(), b"Doc1\0".as_ptr(), 0, &mut hdoc),
                OLE_OK
            );
            assert!(hdoc > 0);
            assert_eq!(OleRenameClientDoc(hdoc, b"Doc2\0".as_ptr()), OLE_OK);
            assert_eq!(OleSavedClientDoc(hdoc), OLE_OK);
            assert_eq!(OleRevertClientDoc(hdoc), OLE_OK);

            let mut next_obj: *mut c_void = 1usize as *mut c_void;
            assert_eq!(OleEnumObjects(hdoc, &mut next_obj), OLE_OK);
            assert!(next_obj.is_null());

            assert_eq!(OleRevokeClientDoc(hdoc), OLE_OK);
            assert_eq!(OleRevokeClientDoc(hdoc), OLE_ERROR_HANDLE);

            // Object metadata & null safety
            let mut dummy: usize = 0;
            let obj = &mut dummy as *mut usize as *mut c_void;
            let mut ty = 0i32;
            assert_eq!(OleQueryType(obj, &mut ty), OLE_OK);
            assert_eq!(ty, OT_STATIC);
            assert_eq!(OleSetHostNames(obj, b"Host\0".as_ptr(), b"Doc\0".as_ptr()), OLE_OK);
            let mut rect = [1i32; 4];
            assert_eq!(OleQueryBounds(obj, &mut rect), OLE_OK);
            assert_eq!(rect, [0, 0, 0, 0]);
            assert_eq!(OleDelete(obj), OLE_OK);
            assert_eq!(OleRelease(obj), OLE_OK);
            assert_eq!(OleDelete(std::ptr::null_mut()), OLE_ERROR_OBJECT);
            assert_eq!(OleQueryClientVersion(), 0x0100);
            assert_eq!(OleIsDcMeta(0), FALSE);
        }
    }
}
