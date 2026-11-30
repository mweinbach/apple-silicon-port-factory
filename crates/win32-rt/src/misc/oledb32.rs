// Ported from Wine 11.23 dlls/oledb32/ (LGPL-2.1-or-later)
//! `oledb32.dll`: OLE DB Core Services (`CLSID_MSDAINITIALIZE` /
//! `IDataInitialize`, `CLSID_DataLinks` / `IDataSourceLocator` /
//! `IDBPromptInitialize`, `CLSID_OLEDB_CONVERSIONLIBRARY` / `IDataConvert` /
//! `IDCInfo`, `CLSID_OLEDB_ROWPOSITIONLIBRARY` / `IRowPosition`, and
//! `CLSID_EXTENDEDERRORINFO` / `IErrorRecords` / `IErrorInfo`).

#![allow(non_camel_case_types, non_snake_case, non_upper_case_globals)]

use crate::com::{
    com_add_ref, com_call_add_ref, com_call_qi, com_call_release, com_release, guid, qi_helper,
    read_guid, register_vtable_once, write_guid, write_null_out, ComObj, Guid, IID_IClassFactory,
    IID_IDispatch, IID_IUnknown,
};
use crate::misc::ole32;
use crate::misc::oleaut32::SysAllocString;
use crate::strings::{read_ansi_len, read_ansi_z, read_wide_len, read_wide_z, read_wide_z_opt, to_wide_z, DEFAULT_MAX_STR_LEN};
use crate::types::*;
use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// CLSIDs & IIDs (Wine 11.23 include/msdasc.idl, msdadc.idl, msdaguid.h, oledb.idl)
// ---------------------------------------------------------------------------

pub const CLSID_MSDAINITIALIZE: Guid = guid("2206cdb0-19c1-11d1-89e0-00c04fd7a829");
pub const CLSID_DataLinks: Guid = guid("2206cdb2-19c1-11d1-89e0-00c04fd7a829");
pub const CLSID_OLEDB_CONVERSIONLIBRARY: Guid = guid("c8b522d1-5cf3-11ce-ade5-00aa0044773d");
pub const CLSID_EXTENDEDERRORINFO: Guid = guid("c8b522cf-5cf3-11ce-ade5-00aa0044773d");
pub const CLSID_OLEDB_ROWPOSITIONLIBRARY: Guid = guid("2048eee6-7fa2-11d0-9e6a-00a0c9138c29");
pub const CLSID_MSDASQL: Guid = guid("c8b522cb-5cf3-11ce-ade5-00aa0044773d");

pub const IID_IDataInitialize: Guid = guid("2206ccb1-19c1-11d1-89e0-00c04fd7a829");
pub const IID_IDBPromptInitialize: Guid = guid("2206ccb0-19c1-11d1-89e0-00c04fd7a829");
pub const IID_IDataSourceLocator: Guid = guid("2206ccb2-19c1-11d1-89e0-00c04fd7a829");
pub const IID_IDataConvert: Guid = guid("0c733a8d-2a1c-11ce-ade5-00aa0044773d");
pub const IID_IDCInfo: Guid = guid("0c733a9c-2a1c-11ce-ade5-00aa0044773d");
pub const IID_IRowPosition: Guid = guid("0c733a94-2a1c-11ce-ade5-00aa0044773d");
pub const IID_IErrorRecords: Guid = guid("0c733a67-2a1c-11ce-ade5-00aa0044773d");
pub const IID_IErrorInfo: Guid = guid("1cf2b120-547d-101b-8e65-08002b2bd119");

const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110u32 as i32;
const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;
const DB_E_BADRECORDNUM: HRESULT = 0x8004_0E63u32 as i32;
const DB_E_ALREADYINITIALIZED: HRESULT = 0x8004_0E52u32 as i32;
const DB_E_CANTCONVERTVALUE: HRESULT = 0x8004_0E07u32 as i32;
const DB_E_UNSUPPORTEDCONVERSION: HRESULT = 0x8004_0E1Du32 as i32;
const DB_E_ERRORSOCCURRED: HRESULT = 0x8004_0E21u32 as i32;
const DB_E_CANCELED: HRESULT = 0x8004_0E4Eu32 as i32;
const DB_S_ERRORSOCCURRED: HRESULT = 0x0004_0EDAu32 as i32;
const STG_E_FILENOTFOUND: HRESULT = 0x8003_0002u32 as i32;
const STG_E_FILEALREADYEXISTS: HRESULT = 0x8003_0050u32 as i32;

const DBSTATUS_S_OK: u32 = 0;
const DBSTATUS_S_ISNULL: u32 = 3;
const DBSTATUS_S_TRUNCATED: u32 = 4;

const DBTYPE_EMPTY: u16 = 0;
const DBTYPE_NULL: u16 = 1;
const DBTYPE_I2: u16 = 2;
const DBTYPE_I4: u16 = 3;
const DBTYPE_R4: u16 = 4;
const DBTYPE_R8: u16 = 5;
const DBTYPE_BOOL: u16 = 11;
const DBTYPE_I1: u16 = 16;
const DBTYPE_UI1: u16 = 17;
const DBTYPE_UI2: u16 = 18;
const DBTYPE_UI4: u16 = 19;
const DBTYPE_I8: u16 = 20;
const DBTYPE_UI8: u16 = 21;
const DBTYPE_GUID: u16 = 72;
const DBTYPE_BYTES: u16 = 128;
const DBTYPE_STR: u16 = 129;
const DBTYPE_WSTR: u16 = 130;

const DBDATACONVERT_LENGTHFROMNTS: u32 = 2;

const DBPOSITION_OK: u32 = 0;
const DBPOSITION_NOROW: u32 = 1;

const CREATE_NEW_DISP: u32 = 1;
const OPEN_EXISTING_DISP: u32 = 3;

static ACTIVE_OBJECTS: AtomicU32 = AtomicU32::new(0);
static SERVER_LOCKS: AtomicU32 = AtomicU32::new(0);

// Safe COM pointer holder that Releases on Drop outside Mutexes.
struct ComHolder(usize);

impl ComHolder {
    fn as_ptr(&self) -> *mut c_void {
        self.0 as *mut c_void
    }
}

impl Drop for ComHolder {
    fn drop(&mut self) {
        let p = self.as_ptr();
        if !p.is_null() {
            unsafe {
                com_call_release(p);
            }
        }
    }
}

unsafe fn alloc_cotask_wstr(s: &str) -> *mut u16 {
    let units: Vec<u16> = s.encode_utf16().chain(std::iter::once(0)).collect();
    let ptr = ole32::CoTaskMemAlloc(units.len() * 2) as *mut u16;
    if !ptr.is_null() {
        for (i, &u) in units.iter().enumerate() {
            std::ptr::write_unaligned(ptr.add(i), u);
        }
    }
    ptr
}

fn resolve_udl_path(win_path: &str) -> PathBuf {
    if let Some(p) = crate::path::to_host(win_path) {
        return p;
    }
    PathBuf::from(win_path)
}

fn parse_provider_from_init_str(init_str: &str) -> Option<String> {
    for part in init_str.split(';') {
        let part = part.trim();
        if let Some((k, v)) = part.split_once('=') {
            if k.trim().eq_ignore_ascii_case("Provider") {
                let val = v.trim().trim_matches('"').trim_matches('\'');
                if !val.is_empty() {
                    return Some(val.to_string());
                }
            }
        }
    }
    None
}

// ---------------------------------------------------------------------------
// IDataInitialize (10 slots: IUnknown + 7 IDataInitialize methods)
// ---------------------------------------------------------------------------

struct DataInitInner;

impl Drop for DataInitInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

type PDataInit = *mut ComObj<DataInitInner>;

unsafe extern "win64" fn di_qi(
    this: PDataInit,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IDataInitialize])
}

unsafe extern "win64" fn di_get_data_source(
    _this: PDataInit,
    punk_outer: *mut c_void,
    dw_cls_ctx: u32,
    pwsz_init_string: LPCWSTR,
    riid: *const Guid,
    pp_data_source: *mut *mut c_void,
) -> HRESULT {
    if pp_data_source.is_null() || riid.is_null() {
        return E_INVALIDARG;
    }
    let existing = std::ptr::read_unaligned(pp_data_source);
    if !existing.is_null() {
        return com_call_qi(existing, riid, pp_data_source);
    }
    write_null_out(pp_data_source);
    let init_str = read_wide_z_opt(pwsz_init_string, DEFAULT_MAX_STR_LEN).unwrap_or_default();
    let provider_clsid = if let Some(progid) = parse_provider_from_init_str(&init_str) {
        let w = to_wide_z(&progid);
        let mut g = [0u8; 16];
        if ole32::CLSIDFromProgID(w.as_ptr(), g.as_mut_ptr()) == S_OK {
            Guid::from_bytes(g)
        } else if ole32::CLSIDFromString(w.as_ptr(), g.as_mut_ptr()) == S_OK {
            Guid::from_bytes(g)
        } else {
            return CLASS_E_CLASSNOTAVAILABLE;
        }
    } else {
        CLSID_MSDASQL
    };
    let clsid_bytes = provider_clsid.to_bytes();
    ole32::CoCreateInstance(
        clsid_bytes.as_ptr(),
        punk_outer,
        dw_cls_ctx,
        riid as *const u8,
        pp_data_source,
    )
}

unsafe extern "win64" fn di_get_init_string(
    _this: PDataInit,
    p_data_source: *mut c_void,
    _f_include_password: u8,
    ppwsz_init_string: *mut *mut u16,
) -> HRESULT {
    if ppwsz_init_string.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(ppwsz_init_string, std::ptr::null_mut());
    if p_data_source.is_null() {
        return E_INVALIDARG;
    }
    let s = alloc_cotask_wstr("Provider=MSDASQL.1");
    if s.is_null() {
        return E_OUTOFMEMORY;
    }
    std::ptr::write_unaligned(ppwsz_init_string, s);
    S_OK
}

unsafe extern "win64" fn di_create_db_instance(
    _this: PDataInit,
    clsid_provider: *const Guid,
    punk_outer: *mut c_void,
    dw_cls_ctx: u32,
    pwsz_reserved: LPCWSTR,
    riid: *const Guid,
    pp_data_source: *mut *mut c_void,
) -> HRESULT {
    if pp_data_source.is_null() {
        return E_INVALIDARG;
    }
    write_null_out(pp_data_source);
    if !pwsz_reserved.is_null() || clsid_provider.is_null() || riid.is_null() {
        return E_INVALIDARG;
    }
    let clsid = std::ptr::read_unaligned(clsid_provider);
    let clsid_bytes = clsid.to_bytes();
    ole32::CoCreateInstance(
        clsid_bytes.as_ptr(),
        punk_outer,
        dw_cls_ctx,
        riid as *const u8,
        pp_data_source,
    )
}

unsafe extern "win64" fn di_create_db_instance_ex(
    _this: PDataInit,
    clsid_provider: *const Guid,
    punk_outer: *mut c_void,
    dw_cls_ctx: u32,
    pwsz_reserved: LPCWSTR,
    p_server_info: *mut c_void,
    cmq: u32,
    results: *mut c_void,
) -> HRESULT {
    if !pwsz_reserved.is_null() || clsid_provider.is_null() || (cmq > 0 && results.is_null()) {
        return E_INVALIDARG;
    }
    let clsid = std::ptr::read_unaligned(clsid_provider);
    let clsid_bytes = clsid.to_bytes();
    ole32::CoCreateInstanceEx(
        clsid_bytes.as_ptr(),
        punk_outer,
        dw_cls_ctx,
        p_server_info,
        cmq,
        results as *mut u8,
    )
}

unsafe extern "win64" fn di_load_string_from_storage(
    _this: PDataInit,
    pwsz_file_name: LPCWSTR,
    ppwsz_init_string: *mut *mut u16,
) -> HRESULT {
    if ppwsz_init_string.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(ppwsz_init_string, std::ptr::null_mut());
    let Some(win_path) = read_wide_z_opt(pwsz_file_name, DEFAULT_MAX_STR_LEN) else {
        return E_INVALIDARG;
    };
    let host = resolve_udl_path(&win_path);
    let Ok(bytes) = std::fs::read(&host) else {
        return STG_E_FILENOTFOUND;
    };
    let text = if bytes.len() >= 2 && bytes[0] == 0xFF && bytes[1] == 0xFE {
        let mut units = Vec::with_capacity((bytes.len() - 2) / 2);
        for chunk in bytes[2..].chunks_exact(2) {
            units.push(u16::from_le_bytes([chunk[0], chunk[1]]));
        }
        String::from_utf16_lossy(&units)
    } else {
        String::from_utf8_lossy(&bytes).into_owned()
    };
    // Parse standard .udl format: find line after `[oledb]` that isn't a `;` comment.
    let mut in_section = false;
    let mut result_line = String::new();
    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with(';') {
            continue;
        }
        if line.eq_ignore_ascii_case("[oledb]") {
            in_section = true;
            continue;
        }
        if in_section {
            result_line = line.to_string();
            break;
        }
    }
    let out = alloc_cotask_wstr(&result_line);
    if out.is_null() {
        return E_OUTOFMEMORY;
    }
    std::ptr::write_unaligned(ppwsz_init_string, out);
    S_OK
}

unsafe extern "win64" fn di_write_string_to_storage(
    _this: PDataInit,
    pwsz_file_name: LPCWSTR,
    pwsz_init_string: LPCWSTR,
    dw_creation_disposition: u32,
) -> HRESULT {
    let Some(win_path) = read_wide_z_opt(pwsz_file_name, DEFAULT_MAX_STR_LEN) else {
        return E_INVALIDARG;
    };
    let init = read_wide_z_opt(pwsz_init_string, DEFAULT_MAX_STR_LEN).unwrap_or_default();
    let host = resolve_udl_path(&win_path);
    if dw_creation_disposition == CREATE_NEW_DISP && host.exists() {
        return STG_E_FILEALREADYEXISTS;
    }
    if dw_creation_disposition == OPEN_EXISTING_DISP && !host.exists() {
        return STG_E_FILENOTFOUND;
    }
    let content = format!(
        "[oledb]\r\n; Everything after this line is an OLE DB initstring\r\n{init}\r\n"
    );
    let mut bytes = Vec::with_capacity(2 + content.len() * 2);
    bytes.extend_from_slice(&[0xFF, 0xFE]); // UTF-16LE BOM
    for u in content.encode_utf16() {
        bytes.extend_from_slice(&u.to_le_bytes());
    }
    match std::fs::write(&host, &bytes) {
        Ok(()) => S_OK,
        Err(_) => E_FAIL,
    }
}

fn data_init_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 10]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            di_qi as *const () as usize,
            com_add_ref::<DataInitInner> as *const () as usize,
            com_release::<DataInitInner> as *const () as usize,
            di_get_data_source as *const () as usize,
            di_get_init_string as *const () as usize,
            di_create_db_instance as *const () as usize,
            di_create_db_instance_ex as *const () as usize,
            di_load_string_from_storage as *const () as usize,
            di_write_string_to_storage as *const () as usize,
            0, // slot 9 unused (IDataInitialize has 9 methods total: 3 IUnknown + 6 methods)
        ]
    })
}

// ---------------------------------------------------------------------------
// DataLinks (IDataSourceLocator + IDBPromptInitialize + IDataInitialize)
// ---------------------------------------------------------------------------

struct DataLinksCore {
    hwnd: Mutex<usize>,
}

struct DataLinksFace {
    core: Arc<DataLinksCore>,
}

impl Drop for DataLinksFace {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

type PDataLinks = *mut ComObj<DataLinksFace>;

unsafe fn datalinks_qi_common(
    core: &Arc<DataLinksCore>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else {
        return E_INVALIDARG;
    };
    if iid == IID_IDataInitialize {
        ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
        let di = ComObj::new(data_init_vtbl(), DataInitInner);
        std::ptr::write_unaligned(ppv, di as *mut c_void);
        return S_OK;
    }
    let vtbl = if iid == IID_IUnknown || iid == IID_IDispatch || iid == IID_IDataSourceLocator {
        dslocator_vtbl()
    } else if iid == IID_IDBPromptInitialize {
        dbprompt_vtbl()
    } else {
        return E_NOINTERFACE;
    };
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let face = ComObj::new(vtbl, DataLinksFace { core: Arc::clone(core) });
    std::ptr::write_unaligned(ppv, face as *mut c_void);
    S_OK
}

unsafe extern "win64" fn dl_qi(
    this: PDataLinks,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    datalinks_qi_common(&ComObj::inner(this).core, riid, ppv)
}

unsafe extern "win64" fn dl_get_type_info_count(_this: PDataLinks, pctinfo: *mut u32) -> HRESULT {
    if !pctinfo.is_null() {
        std::ptr::write_unaligned(pctinfo, 0);
    }
    S_OK
}

unsafe extern "win64" fn dl_get_type_info(
    _this: PDataLinks,
    _it: u32,
    _lcid: LCID,
    pp: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp);
    E_NOTIMPL
}

unsafe extern "win64" fn dl_get_ids_of_names(
    _this: PDataLinks,
    _riid: *const Guid,
    _names: *const *const u16,
    _c: u32,
    _lcid: LCID,
    _ids: *mut i32,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn dl_invoke(
    _this: PDataLinks,
    _id: i32,
    _riid: *const Guid,
    _lcid: LCID,
    _flags: u16,
    _params: *mut c_void,
    _res: *mut c_void,
    _ex: *mut c_void,
    _err: *mut u32,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn dl_get_hwnd(this: PDataLinks, phwnd: *mut usize) -> HRESULT {
    if this.is_null() || phwnd.is_null() {
        return E_INVALIDARG;
    }
    let h = *ComObj::inner(this).core.hwnd.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(phwnd, h);
    S_OK
}

unsafe extern "win64" fn dl_put_hwnd(this: PDataLinks, hwnd: usize) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut h = ComObj::inner(this).core.hwnd.lock().unwrap_or_else(|e| e.into_inner());
    *h = hwnd;
    S_OK
}

unsafe extern "win64" fn dl_prompt_new(_this: PDataLinks, pp_conn: *mut *mut c_void) -> HRESULT {
    write_null_out(pp_conn);
    S_OK
}

unsafe extern "win64" fn dl_prompt_edit(
    _this: PDataLinks,
    _pp_conn: *mut *mut c_void,
    pb_success: *mut i16,
) -> HRESULT {
    if !pb_success.is_null() {
        std::ptr::write_unaligned(pb_success, 0);
    }
    S_OK
}

fn dslocator_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 11]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            dl_qi as *const () as usize,
            com_add_ref::<DataLinksFace> as *const () as usize,
            com_release::<DataLinksFace> as *const () as usize,
            dl_get_type_info_count as *const () as usize,
            dl_get_type_info as *const () as usize,
            dl_get_ids_of_names as *const () as usize,
            dl_invoke as *const () as usize,
            dl_get_hwnd as *const () as usize,
            dl_put_hwnd as *const () as usize,
            dl_prompt_new as *const () as usize,
            dl_prompt_edit as *const () as usize,
        ]
    })
}

unsafe extern "win64" fn dbp_prompt_data_source(
    _this: PDataLinks,
    _outer: *mut c_void,
    _hwnd: HWND,
    _opts: u32,
    _c_filter: u32,
    _rg_filter: *const u32,
    _prov_filter: LPCWSTR,
    _riid: *const Guid,
    pp_ds: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_ds);
    DB_E_CANCELED
}

unsafe extern "win64" fn dbp_prompt_file_name(
    _this: PDataLinks,
    _hwnd: HWND,
    _opts: u32,
    _init_dir: LPCWSTR,
    _init_file: LPCWSTR,
    pp_selected: *mut *mut u16,
) -> HRESULT {
    if !pp_selected.is_null() {
        std::ptr::write_unaligned(pp_selected, std::ptr::null_mut());
    }
    DB_E_CANCELED
}

fn dbprompt_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            dl_qi as *const () as usize,
            com_add_ref::<DataLinksFace> as *const () as usize,
            com_release::<DataLinksFace> as *const () as usize,
            dbp_prompt_data_source as *const () as usize,
            dbp_prompt_file_name as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// IDataConvert + IDCInfo (`CLSID_OLEDB_CONVERSIONLIBRARY`)
// ---------------------------------------------------------------------------

struct DataConvertCore {
    version: Mutex<u32>,
}

struct DataConvertFace {
    core: Arc<DataConvertCore>,
}

impl Drop for DataConvertFace {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

type PDataConv = *mut ComObj<DataConvertFace>;

unsafe fn dc_qi_common(
    core: &Arc<DataConvertCore>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else {
        return E_INVALIDARG;
    };
    let vtbl = if iid == IID_IUnknown || iid == IID_IDataConvert {
        data_convert_vtbl()
    } else if iid == IID_IDCInfo {
        dc_info_vtbl()
    } else {
        return E_NOINTERFACE;
    };
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let face = ComObj::new(vtbl, DataConvertFace { core: Arc::clone(core) });
    std::ptr::write_unaligned(ppv, face as *mut c_void);
    S_OK
}

unsafe extern "win64" fn dc_qi(
    this: PDataConv,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    dc_qi_common(&ComObj::inner(this).core, riid, ppv)
}

fn is_numeric_dbtype(t: u16) -> bool {
    matches!(
        t,
        DBTYPE_I1
            | DBTYPE_I2
            | DBTYPE_I4
            | DBTYPE_I8
            | DBTYPE_UI1
            | DBTYPE_UI2
            | DBTYPE_UI4
            | DBTYPE_UI8
            | DBTYPE_R4
            | DBTYPE_R8
            | DBTYPE_BOOL
    )
}

fn fixed_dbtype_size(t: u16) -> Option<usize> {
    match t {
        DBTYPE_I1 | DBTYPE_UI1 => Some(1),
        DBTYPE_I2 | DBTYPE_UI2 | DBTYPE_BOOL => Some(2),
        DBTYPE_I4 | DBTYPE_UI4 | DBTYPE_R4 => Some(4),
        DBTYPE_I8 | DBTYPE_UI8 | DBTYPE_R8 => Some(8),
        DBTYPE_GUID => Some(16),
        DBTYPE_EMPTY | DBTYPE_NULL => Some(0),
        _ => None,
    }
}

fn can_convert_pair(src: u16, dst: u16) -> bool {
    if src == dst {
        return true;
    }
    if matches!(src, DBTYPE_EMPTY | DBTYPE_NULL) || matches!(dst, DBTYPE_EMPTY | DBTYPE_NULL) {
        return true;
    }
    if (is_numeric_dbtype(src) || matches!(src, DBTYPE_STR | DBTYPE_WSTR))
        && (is_numeric_dbtype(dst) || matches!(dst, DBTYPE_STR | DBTYPE_WSTR))
    {
        return true;
    }
    if matches!(src, DBTYPE_BYTES | DBTYPE_GUID) && matches!(dst, DBTYPE_BYTES | DBTYPE_GUID | DBTYPE_STR | DBTYPE_WSTR) {
        return true;
    }
    false
}

unsafe fn read_db_as_string(src_ty: u16, src: *const u8, src_len: usize, flags: u32) -> Result<String, HRESULT> {
    match src_ty {
        DBTYPE_I1 => Ok((std::ptr::read_unaligned(src) as i8).to_string()),
        DBTYPE_UI1 => Ok(std::ptr::read_unaligned(src).to_string()),
        DBTYPE_I2 => Ok(std::ptr::read_unaligned(src as *const i16).to_string()),
        DBTYPE_UI2 => Ok(std::ptr::read_unaligned(src as *const u16).to_string()),
        DBTYPE_I4 => Ok(std::ptr::read_unaligned(src as *const i32).to_string()),
        DBTYPE_UI4 => Ok(std::ptr::read_unaligned(src as *const u32).to_string()),
        DBTYPE_I8 => Ok(std::ptr::read_unaligned(src as *const i64).to_string()),
        DBTYPE_UI8 => Ok(std::ptr::read_unaligned(src as *const u64).to_string()),
        DBTYPE_R4 => Ok(std::ptr::read_unaligned(src as *const f32).to_string()),
        DBTYPE_R8 => Ok(std::ptr::read_unaligned(src as *const f64).to_string()),
        DBTYPE_BOOL => {
            let b = std::ptr::read_unaligned(src as *const i16);
            Ok(if b != 0 { "-1".to_string() } else { "0".to_string() })
        }
        DBTYPE_STR => {
            if (flags & DBDATACONVERT_LENGTHFROMNTS) != 0 {
                Ok(read_ansi_z(src, DEFAULT_MAX_STR_LEN))
            } else {
                Ok(read_ansi_len(src, src_len))
            }
        }
        DBTYPE_WSTR => {
            if (flags & DBDATACONVERT_LENGTHFROMNTS) != 0 {
                Ok(read_wide_z(src as *const u16, DEFAULT_MAX_STR_LEN))
            } else {
                Ok(read_wide_len(src as *const u16, src_len / 2))
            }
        }
        DBTYPE_GUID => {
            let g = std::ptr::read_unaligned(src as *const Guid);
            Ok(format!(
                "{{{:08X}-{:04X}-{:04X}-{:02X}{:02X}-{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}}}",
                g.d1, g.d2, g.d3, g.d4[0], g.d4[1], g.d4[2], g.d4[3], g.d4[4], g.d4[5], g.d4[6], g.d4[7]
            ))
        }
        _ => Err(DB_E_UNSUPPORTEDCONVERSION),
    }
}

unsafe extern "win64" fn dc_data_convert(
    _this: PDataConv,
    w_src_type: u16,
    w_dst_type: u16,
    cb_src_length: usize,
    pcb_dst_length: *mut usize,
    p_src: *const u8,
    p_dst: *mut u8,
    cb_dst_max_length: usize,
    dbs_src_status: u32,
    pdbs_dst_status: *mut u32,
    _b_precision: u8,
    _b_scale: u8,
    dw_flags: u32,
) -> HRESULT {
    if dbs_src_status == DBSTATUS_S_ISNULL || w_src_type == DBTYPE_NULL || w_src_type == DBTYPE_EMPTY {
        if !pcb_dst_length.is_null() {
            std::ptr::write_unaligned(pcb_dst_length, 0);
        }
        if !pdbs_dst_status.is_null() {
            std::ptr::write_unaligned(pdbs_dst_status, DBSTATUS_S_ISNULL);
        }
        return S_OK;
    }
    if p_src.is_null() || p_dst.is_null() {
        return E_INVALIDARG;
    }
    if !can_convert_pair(w_src_type, w_dst_type) {
        return DB_E_UNSUPPORTEDCONVERSION;
    }
    let set_out = |len: usize, status: u32| {
        if !pcb_dst_length.is_null() {
            std::ptr::write_unaligned(pcb_dst_length, len);
        }
        if !pdbs_dst_status.is_null() {
            std::ptr::write_unaligned(pdbs_dst_status, status);
        }
    };

    // Direct copy for BYTES -> BYTES
    if w_src_type == DBTYPE_BYTES && w_dst_type == DBTYPE_BYTES {
        let n = cb_src_length.min(cb_dst_max_length);
        if n > 0 {
            std::ptr::copy_nonoverlapping(p_src, p_dst, n);
        }
        let st = if n < cb_src_length { DBSTATUS_S_TRUNCATED } else { DBSTATUS_S_OK };
        set_out(n, st);
        return S_OK;
    }
    if w_src_type == DBTYPE_GUID && w_dst_type == DBTYPE_GUID {
        if cb_dst_max_length < 16 {
            return DB_E_CANTCONVERTVALUE;
        }
        std::ptr::copy_nonoverlapping(p_src, p_dst, 16);
        set_out(16, DBSTATUS_S_OK);
        return S_OK;
    }

    let text = match read_db_as_string(w_src_type, p_src, cb_src_length, dw_flags) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    let trimmed = text.trim();

    match w_dst_type {
        DBTYPE_I1 => {
            let Ok(v) = trimmed.parse::<i8>() else { return DB_E_CANTCONVERTVALUE; };
            std::ptr::write_unaligned(p_dst, v as u8);
            set_out(1, DBSTATUS_S_OK);
            S_OK
        }
        DBTYPE_UI1 => {
            let Ok(v) = trimmed.parse::<u8>() else { return DB_E_CANTCONVERTVALUE; };
            std::ptr::write_unaligned(p_dst, v);
            set_out(1, DBSTATUS_S_OK);
            S_OK
        }
        DBTYPE_I2 => {
            let Ok(v) = trimmed.parse::<i16>() else { return DB_E_CANTCONVERTVALUE; };
            std::ptr::write_unaligned(p_dst as *mut i16, v);
            set_out(2, DBSTATUS_S_OK);
            S_OK
        }
        DBTYPE_UI2 => {
            let Ok(v) = trimmed.parse::<u16>() else { return DB_E_CANTCONVERTVALUE; };
            std::ptr::write_unaligned(p_dst as *mut u16, v);
            set_out(2, DBSTATUS_S_OK);
            S_OK
        }
        DBTYPE_I4 => {
            let Ok(v) = trimmed.parse::<i32>() else { return DB_E_CANTCONVERTVALUE; };
            std::ptr::write_unaligned(p_dst as *mut i32, v);
            set_out(4, DBSTATUS_S_OK);
            S_OK
        }
        DBTYPE_UI4 => {
            let Ok(v) = trimmed.parse::<u32>() else { return DB_E_CANTCONVERTVALUE; };
            std::ptr::write_unaligned(p_dst as *mut u32, v);
            set_out(4, DBSTATUS_S_OK);
            S_OK
        }
        DBTYPE_I8 => {
            let Ok(v) = trimmed.parse::<i64>() else { return DB_E_CANTCONVERTVALUE; };
            std::ptr::write_unaligned(p_dst as *mut i64, v);
            set_out(8, DBSTATUS_S_OK);
            S_OK
        }
        DBTYPE_UI8 => {
            let Ok(v) = trimmed.parse::<u64>() else { return DB_E_CANTCONVERTVALUE; };
            std::ptr::write_unaligned(p_dst as *mut u64, v);
            set_out(8, DBSTATUS_S_OK);
            S_OK
        }
        DBTYPE_R4 => {
            let Ok(v) = trimmed.parse::<f32>() else { return DB_E_CANTCONVERTVALUE; };
            std::ptr::write_unaligned(p_dst as *mut f32, v);
            set_out(4, DBSTATUS_S_OK);
            S_OK
        }
        DBTYPE_R8 => {
            let Ok(v) = trimmed.parse::<f64>() else { return DB_E_CANTCONVERTVALUE; };
            std::ptr::write_unaligned(p_dst as *mut f64, v);
            set_out(8, DBSTATUS_S_OK);
            S_OK
        }
        DBTYPE_BOOL => {
            let b: i16 = if trimmed.eq_ignore_ascii_case("true") {
                -1
            } else if trimmed.eq_ignore_ascii_case("false") {
                0
            } else if let Ok(v) = trimmed.parse::<i64>() {
                if v != 0 { -1 } else { 0 }
            } else {
                return DB_E_CANTCONVERTVALUE;
            };
            std::ptr::write_unaligned(p_dst as *mut i16, b);
            set_out(2, DBSTATUS_S_OK);
            S_OK
        }
        DBTYPE_STR => {
            let b = text.as_bytes();
            if cb_dst_max_length == 0 {
                set_out(0, DBSTATUS_S_TRUNCATED);
                return S_OK;
            }
            let n = b.len().min(cb_dst_max_length - 1);
            if n > 0 {
                std::ptr::copy_nonoverlapping(b.as_ptr(), p_dst, n);
            }
            std::ptr::write_unaligned(p_dst.add(n), 0u8);
            let st = if n < b.len() { DBSTATUS_S_TRUNCATED } else { DBSTATUS_S_OK };
            set_out(n, st);
            S_OK
        }
        DBTYPE_WSTR => {
            let units: Vec<u16> = text.encode_utf16().collect();
            let max_chars = cb_dst_max_length / 2;
            if max_chars == 0 {
                set_out(0, DBSTATUS_S_TRUNCATED);
                return S_OK;
            }
            let n = units.len().min(max_chars - 1);
            let wdst = p_dst as *mut u16;
            for (i, &u) in units[..n].iter().enumerate() {
                std::ptr::write_unaligned(wdst.add(i), u);
            }
            std::ptr::write_unaligned(wdst.add(n), 0u16);
            let st = if n < units.len() { DBSTATUS_S_TRUNCATED } else { DBSTATUS_S_OK };
            set_out(n * 2, st);
            S_OK
        }
        _ => DB_E_UNSUPPORTEDCONVERSION,
    }
}

unsafe extern "win64" fn dc_can_convert(
    _this: PDataConv,
    w_src_type: u16,
    w_dst_type: u16,
) -> HRESULT {
    if can_convert_pair(w_src_type, w_dst_type) { S_OK } else { S_FALSE }
}

unsafe extern "win64" fn dc_get_conversion_size(
    _this: PDataConv,
    w_src_type: u16,
    w_dst_type: u16,
    pcb_src_length: *const usize,
    pcb_dst_length: *mut usize,
    p_src: *const u8,
) -> HRESULT {
    if pcb_dst_length.is_null() {
        return E_INVALIDARG;
    }
    if !can_convert_pair(w_src_type, w_dst_type) {
        return DB_E_UNSUPPORTEDCONVERSION;
    }
    if let Some(sz) = fixed_dbtype_size(w_dst_type) {
        std::ptr::write_unaligned(pcb_dst_length, sz);
        return S_OK;
    }
    let src_len = if !pcb_src_length.is_null() {
        std::ptr::read_unaligned(pcb_src_length)
    } else {
        0
    };
    let out_len = if !p_src.is_null() {
        match read_db_as_string(w_src_type, p_src, src_len, 0) {
            Ok(s) => match w_dst_type {
                DBTYPE_STR => s.len() + 1,
                DBTYPE_WSTR => (s.encode_utf16().count() + 1) * 2,
                _ => src_len,
            },
            Err(_) => src_len,
        }
    } else {
        match w_dst_type {
            DBTYPE_STR => 64,
            DBTYPE_WSTR => 128,
            _ => src_len,
        }
    };
    std::ptr::write_unaligned(pcb_dst_length, out_len);
    S_OK
}

fn data_convert_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 6]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            dc_qi as *const () as usize,
            com_add_ref::<DataConvertFace> as *const () as usize,
            com_release::<DataConvertFace> as *const () as usize,
            dc_data_convert as *const () as usize,
            dc_can_convert as *const () as usize,
            dc_get_conversion_size as *const () as usize,
        ]
    })
}

unsafe extern "win64" fn dci_get_info(
    this: PDataConv,
    c_info: u32,
    _rg_info_type: *const u32,
    prg_info: *mut *mut c_void,
) -> HRESULT {
    if prg_info.is_null() {
        return E_INVALIDARG;
    }
    write_null_out(prg_info);
    if this.is_null() || c_info == 0 {
        return E_INVALIDARG;
    }
    let ver = *ComObj::inner(this).core.version.lock().unwrap_or_else(|e| e.into_inner());
    // DCINFO = { u32 eInfoType; [pad 4]; VARIANT (24 bytes) } = 32 bytes
    let buf = ole32::CoTaskMemAlloc((c_info as usize) * 32) as *mut u8;
    if buf.is_null() {
        return E_OUTOFMEMORY;
    }
    std::ptr::write_bytes(buf, 0, (c_info as usize) * 32);
    for i in 0..c_info as usize {
        let entry = buf.add(i * 32);
        std::ptr::write_unaligned(entry as *mut u32, 1); // DCINFOTYPE_VERSION
        std::ptr::write_unaligned(entry.add(8) as *mut u16, 19); // VT_UI4
        std::ptr::write_unaligned(entry.add(16) as *mut u32, ver);
    }
    std::ptr::write_unaligned(prg_info, buf as *mut c_void);
    S_OK
}

unsafe extern "win64" fn dci_set_info(
    this: PDataConv,
    c_info: u32,
    rg_info: *const u8,
) -> HRESULT {
    if this.is_null() || (c_info > 0 && rg_info.is_null()) {
        return E_INVALIDARG;
    }
    if c_info > 0 {
        let ver = std::ptr::read_unaligned(rg_info.add(16) as *const u32);
        let mut g = ComObj::inner(this).core.version.lock().unwrap_or_else(|e| e.into_inner());
        *g = ver;
    }
    S_OK
}

fn dc_info_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            dc_qi as *const () as usize,
            com_add_ref::<DataConvertFace> as *const () as usize,
            com_release::<DataConvertFace> as *const () as usize,
            dci_get_info as *const () as usize,
            dci_set_info as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// IRowPosition (`CLSID_OLEDB_ROWPOSITIONLIBRARY`)
// ---------------------------------------------------------------------------

struct RowPosState {
    rowset: Option<Arc<ComHolder>>,
    chapter: usize,
    hrow: usize,
    pos_flags: u32,
}

struct RowPosInner {
    state: Mutex<RowPosState>,
}

impl Drop for RowPosInner {
    fn drop(&mut self) {
        let rs = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.rowset.take()
        };
        drop(rs);
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

type PRowPos = *mut ComObj<RowPosInner>;

unsafe extern "win64" fn rp_qi(
    this: PRowPos,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IRowPosition])
}

unsafe extern "win64" fn rp_clear(this: PRowPos) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if st.rowset.is_none() {
        return E_UNEXPECTED_HR;
    }
    st.chapter = 0;
    st.hrow = 0;
    st.pos_flags = DBPOSITION_NOROW;
    S_OK
}

unsafe extern "win64" fn rp_get_row_position(
    this: PRowPos,
    pchapter: *mut usize,
    phrow: *mut usize,
    pflags: *mut u32,
) -> HRESULT {
    if this.is_null() || pchapter.is_null() || phrow.is_null() || pflags.is_null() {
        return E_INVALIDARG;
    }
    let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if st.rowset.is_none() {
        return E_UNEXPECTED_HR;
    }
    std::ptr::write_unaligned(pchapter, st.chapter);
    std::ptr::write_unaligned(phrow, st.hrow);
    std::ptr::write_unaligned(pflags, st.pos_flags);
    S_OK
}

unsafe extern "win64" fn rp_get_rowset(
    this: PRowPos,
    riid: *const Guid,
    pp_rowset: *mut *mut c_void,
) -> HRESULT {
    if pp_rowset.is_null() {
        return E_INVALIDARG;
    }
    write_null_out(pp_rowset);
    if this.is_null() || riid.is_null() {
        return E_INVALIDARG;
    }
    let rs = {
        let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        st.rowset.as_ref().map(Arc::clone)
    };
    match rs {
        Some(holder) => com_call_qi(holder.as_ptr(), riid, pp_rowset),
        None => E_UNEXPECTED_HR,
    }
}

unsafe extern "win64" fn rp_initialize(this: PRowPos, p_rowset: *mut c_void) -> HRESULT {
    if this.is_null() || p_rowset.is_null() {
        return E_INVALIDARG;
    }
    {
        let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        if st.rowset.is_some() {
            return DB_E_ALREADYINITIALIZED;
        }
    }
    com_call_add_ref(p_rowset);
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if st.rowset.is_some() {
        drop(st);
        com_call_release(p_rowset);
        return DB_E_ALREADYINITIALIZED;
    }
    st.rowset = Some(Arc::new(ComHolder(p_rowset as usize)));
    st.pos_flags = DBPOSITION_NOROW;
    S_OK
}

unsafe extern "win64" fn rp_set_row_position(
    this: PRowPos,
    chapter: usize,
    hrow: usize,
    flags: u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if st.rowset.is_none() {
        return E_UNEXPECTED_HR;
    }
    st.chapter = chapter;
    st.hrow = hrow;
    st.pos_flags = if hrow == 0 && flags == DBPOSITION_OK { DBPOSITION_NOROW } else { flags };
    S_OK
}

const E_UNEXPECTED_HR: HRESULT = 0x8000_FFFFu32 as i32;

fn row_pos_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 8]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            rp_qi as *const () as usize,
            com_add_ref::<RowPosInner> as *const () as usize,
            com_release::<RowPosInner> as *const () as usize,
            rp_clear as *const () as usize,
            rp_get_row_position as *const () as usize,
            rp_get_rowset as *const () as usize,
            rp_initialize as *const () as usize,
            rp_set_row_position as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// IErrorRecords + IErrorInfo (`CLSID_EXTENDEDERRORINFO`)
// ---------------------------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct ERRORINFO {
    pub hr_error: HRESULT,
    pub dw_minor: u32,
    pub clsid: Guid,
    pub iid: Guid,
    pub dispid: i32,
}
const _: () = assert!(std::mem::size_of::<ERRORINFO>() == 44);

struct StoredErrorRecord {
    info: ERRORINFO,
    custom_error: Option<Arc<ComHolder>>,
}

struct ErrorRecordsCore {
    records: Mutex<Vec<StoredErrorRecord>>,
}

impl Drop for ErrorRecordsCore {
    fn drop(&mut self) {
        let recs = std::mem::take(&mut *self.records.lock().unwrap_or_else(|e| e.into_inner()));
        drop(recs);
    }
}

struct ErrorRecordsFace {
    core: Arc<ErrorRecordsCore>,
}

impl Drop for ErrorRecordsFace {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

type PErrRec = *mut ComObj<ErrorRecordsFace>;

unsafe fn err_qi_common(
    core: &Arc<ErrorRecordsCore>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else {
        return E_INVALIDARG;
    };
    let vtbl = if iid == IID_IUnknown || iid == IID_IErrorRecords {
        error_records_vtbl()
    } else if iid == IID_IErrorInfo {
        error_info_vtbl()
    } else {
        return E_NOINTERFACE;
    };
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let face = ComObj::new(vtbl, ErrorRecordsFace { core: Arc::clone(core) });
    std::ptr::write_unaligned(ppv, face as *mut c_void);
    S_OK
}

unsafe extern "win64" fn er_qi(
    this: PErrRec,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    err_qi_common(&ComObj::inner(this).core, riid, ppv)
}

unsafe extern "win64" fn er_add_error_record(
    this: PErrRec,
    p_error_info: *const ERRORINFO,
    _dw_lookup_id: u32,
    _p_dispparams: *const c_void,
    punk_custom_error: *mut c_void,
    _dw_dynamic_error_id: u32,
) -> HRESULT {
    if this.is_null() || p_error_info.is_null() {
        return E_INVALIDARG;
    }
    let info = std::ptr::read_unaligned(p_error_info);
    let custom = if !punk_custom_error.is_null() {
        com_call_add_ref(punk_custom_error);
        Some(Arc::new(ComHolder(punk_custom_error as usize)))
    } else {
        None
    };
    let mut recs = ComObj::inner(this).core.records.lock().unwrap_or_else(|e| e.into_inner());
    recs.insert(0, StoredErrorRecord { info, custom_error: custom });
    S_OK
}

unsafe extern "win64" fn er_get_basic_error_info(
    this: PErrRec,
    ul_record_num: u32,
    p_error_info: *mut ERRORINFO,
) -> HRESULT {
    if this.is_null() || p_error_info.is_null() {
        return E_INVALIDARG;
    }
    let recs = ComObj::inner(this).core.records.lock().unwrap_or_else(|e| e.into_inner());
    let Some(rec) = recs.get(ul_record_num as usize) else {
        return DB_E_BADRECORDNUM;
    };
    std::ptr::write_unaligned(p_error_info, rec.info);
    S_OK
}

unsafe extern "win64" fn er_get_custom_error_object(
    this: PErrRec,
    ul_record_num: u32,
    riid: *const Guid,
    pp_object: *mut *mut c_void,
) -> HRESULT {
    if pp_object.is_null() {
        return E_INVALIDARG;
    }
    write_null_out(pp_object);
    if this.is_null() || riid.is_null() {
        return E_INVALIDARG;
    }
    let custom_opt = {
        let recs = ComObj::inner(this).core.records.lock().unwrap_or_else(|e| e.into_inner());
        let Some(rec) = recs.get(ul_record_num as usize) else {
            return DB_E_BADRECORDNUM;
        };
        rec.custom_error.as_ref().map(Arc::clone)
    };
    match custom_opt {
        Some(holder) => com_call_qi(holder.as_ptr(), riid, pp_object),
        None => S_OK,
    }
}

unsafe extern "win64" fn er_get_error_info(
    this: PErrRec,
    ul_record_num: u32,
    _lcid: LCID,
    pp_error_info: *mut *mut c_void,
) -> HRESULT {
    if pp_error_info.is_null() {
        return E_INVALIDARG;
    }
    write_null_out(pp_error_info);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let len = ComObj::inner(this).core.records.lock().unwrap_or_else(|e| e.into_inner()).len();
    if (ul_record_num as usize) >= len {
        return DB_E_BADRECORDNUM;
    }
    err_qi_common(&ComObj::inner(this).core, &IID_IErrorInfo, pp_error_info)
}

unsafe extern "win64" fn er_get_error_parameters(
    this: PErrRec,
    ul_record_num: u32,
    p_dispparams: *mut u8,
) -> HRESULT {
    if this.is_null() || p_dispparams.is_null() {
        return E_INVALIDARG;
    }
    let len = ComObj::inner(this).core.records.lock().unwrap_or_else(|e| e.into_inner()).len();
    if (ul_record_num as usize) >= len {
        return DB_E_BADRECORDNUM;
    }
    std::ptr::write_bytes(p_dispparams, 0, 24);
    S_OK
}

unsafe extern "win64" fn er_get_record_count(this: PErrRec, pc_records: *mut u32) -> HRESULT {
    if this.is_null() || pc_records.is_null() {
        return E_INVALIDARG;
    }
    let len = ComObj::inner(this).core.records.lock().unwrap_or_else(|e| e.into_inner()).len() as u32;
    std::ptr::write_unaligned(pc_records, len);
    S_OK
}

fn error_records_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 9]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            er_qi as *const () as usize,
            com_add_ref::<ErrorRecordsFace> as *const () as usize,
            com_release::<ErrorRecordsFace> as *const () as usize,
            er_add_error_record as *const () as usize,
            er_get_basic_error_info as *const () as usize,
            er_get_custom_error_object as *const () as usize,
            er_get_error_info as *const () as usize,
            er_get_error_parameters as *const () as usize,
            er_get_record_count as *const () as usize,
        ]
    })
}

unsafe extern "win64" fn ei_get_guid(this: PErrRec, pguid: *mut Guid) -> HRESULT {
    if this.is_null() || pguid.is_null() {
        return E_INVALIDARG;
    }
    let g = {
        let recs = ComObj::inner(this).core.records.lock().unwrap_or_else(|e| e.into_inner());
        recs.first().map(|r| r.info.iid).unwrap_or(Guid::ZERO)
    };
    write_guid(pguid, g);
    S_OK
}

unsafe extern "win64" fn ei_get_source(_this: PErrRec, pbstr: *mut *mut u16) -> HRESULT {
    if pbstr.is_null() {
        return E_INVALIDARG;
    }
    let w = to_wide_z("OLE DB");
    std::ptr::write_unaligned(pbstr, SysAllocString(w.as_ptr()));
    S_OK
}

unsafe extern "win64" fn ei_get_description(this: PErrRec, pbstr: *mut *mut u16) -> HRESULT {
    if pbstr.is_null() {
        return E_INVALIDARG;
    }
    let hr = {
        let recs = ComObj::inner(this).core.records.lock().unwrap_or_else(|e| e.into_inner());
        recs.first().map(|r| r.info.hr_error).unwrap_or(S_OK)
    };
    let msg = format!("OLE DB Error 0x{:08X}", hr as u32);
    let w = to_wide_z(&msg);
    std::ptr::write_unaligned(pbstr, SysAllocString(w.as_ptr()));
    S_OK
}

unsafe extern "win64" fn ei_get_help_file(_this: PErrRec, pbstr: *mut *mut u16) -> HRESULT {
    if pbstr.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(pbstr, std::ptr::null_mut());
    S_OK
}

unsafe extern "win64" fn ei_get_help_context(_this: PErrRec, pctx: *mut u32) -> HRESULT {
    if pctx.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(pctx, 0);
    S_OK
}

fn error_info_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 8]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            er_qi as *const () as usize,
            com_add_ref::<ErrorRecordsFace> as *const () as usize,
            com_release::<ErrorRecordsFace> as *const () as usize,
            ei_get_guid as *const () as usize,
            ei_get_source as *const () as usize,
            ei_get_description as *const () as usize,
            ei_get_help_file as *const () as usize,
            ei_get_help_context as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// IClassFactory & DLL Exports
// ---------------------------------------------------------------------------

struct OleDbClassFactory {
    clsid: Guid,
}

impl Drop for OleDbClassFactory {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

type POleDbCf = *mut ComObj<OleDbClassFactory>;

unsafe extern "win64" fn cf_qi(
    this: POleDbCf,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IClassFactory])
}

unsafe extern "win64" fn cf_create_instance(
    this: POleDbCf,
    outer: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    if !outer.is_null() {
        return CLASS_E_NOAGGREGATION;
    }
    let clsid = ComObj::inner(this).clsid;
    if clsid == CLSID_MSDAINITIALIZE {
        ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
        let obj = ComObj::new(data_init_vtbl(), DataInitInner);
        let hr = di_qi(obj, riid, ppv);
        ComObj::release(obj);
        hr
    } else if clsid == CLSID_DataLinks {
        let core = Arc::new(DataLinksCore { hwnd: Mutex::new(0) });
        datalinks_qi_common(&core, riid, ppv)
    } else if clsid == CLSID_OLEDB_CONVERSIONLIBRARY {
        let core = Arc::new(DataConvertCore { version: Mutex::new(0x0200) });
        dc_qi_common(&core, riid, ppv)
    } else if clsid == CLSID_OLEDB_ROWPOSITIONLIBRARY {
        ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
        let obj = ComObj::new(
            row_pos_vtbl(),
            RowPosInner {
                state: Mutex::new(RowPosState {
                    rowset: None,
                    chapter: 0,
                    hrow: 0,
                    pos_flags: DBPOSITION_NOROW,
                }),
            },
        );
        let hr = rp_qi(obj, riid, ppv);
        ComObj::release(obj);
        hr
    } else if clsid == CLSID_EXTENDEDERRORINFO {
        let core = Arc::new(ErrorRecordsCore { records: Mutex::new(Vec::new()) });
        err_qi_common(&core, riid, ppv)
    } else {
        CLASS_E_CLASSNOTAVAILABLE
    }
}

unsafe extern "win64" fn cf_lock_server(_this: POleDbCf, flock: BOOL) -> HRESULT {
    if flock != 0 {
        SERVER_LOCKS.fetch_add(1, Ordering::AcqRel);
    } else {
        let _ = SERVER_LOCKS.fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| {
            Some(n.saturating_sub(1))
        });
    }
    S_OK
}

fn oledb_cf_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            cf_qi as *const () as usize,
            com_add_ref::<OleDbClassFactory> as *const () as usize,
            com_release::<OleDbClassFactory> as *const () as usize,
            cf_create_instance as *const () as usize,
            cf_lock_server as *const () as usize,
        ]
    })
}

pub unsafe extern "win64" fn DllGetClassObject(
    rclsid: *const Guid,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(clsid) = read_guid(rclsid) else {
        return E_INVALIDARG;
    };
    if clsid != CLSID_MSDAINITIALIZE
        && clsid != CLSID_DataLinks
        && clsid != CLSID_OLEDB_CONVERSIONLIBRARY
        && clsid != CLSID_OLEDB_ROWPOSITIONLIBRARY
        && clsid != CLSID_EXTENDEDERRORINFO
    {
        return CLASS_E_CLASSNOTAVAILABLE;
    }
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let cf = ComObj::new(oledb_cf_vtbl(), OleDbClassFactory { clsid });
    let hr = cf_qi(cf, riid, ppv);
    ComObj::release(cf);
    hr
}

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    if ACTIVE_OBJECTS.load(Ordering::Acquire) == 0 && SERVER_LOCKS.load(Ordering::Acquire) == 0 {
        S_OK
    } else {
        S_FALSE
    }
}

pub unsafe extern "win64" fn DllRegisterServer() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn DllUnregisterServer() -> HRESULT {
    S_OK
}

#[allow(dead_code)]
const _OLEDB_EXTRA_REFS: (HRESULT, HRESULT) = (DB_E_ERRORSOCCURRED, DB_S_ERRORSOCCURRED);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_slot, com_call_slot_raw};

    #[test]
    fn oledb32_data_init_udl_and_convert_and_errors() {
        unsafe {
            // 1. IDataInitialize UDL write & load roundtrip
            let mut cf: *mut c_void = std::ptr::null_mut();
            assert_eq!(DllGetClassObject(&CLSID_MSDAINITIALIZE, &IID_IClassFactory, &mut cf), S_OK);
            let mut di: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(cf, 3, 0, &IID_IDataInitialize as *const Guid as u64, &mut di as *mut _ as u64),
                S_OK
            );

            let tmp = std::env::temp_dir().join(format!("oledb32_test_{}.udl", std::process::id()));
            let _ = std::fs::remove_file(&tmp);
            let wpath = to_wide_z(tmp.to_str().unwrap());
            let init_s = to_wide_z("Provider=MSDASQL.1;Data Source=TestDB");
            assert_eq!(
                com_call_slot(di, 8, wpath.as_ptr() as u64, init_s.as_ptr() as u64, 2), // CREATE_ALWAYS
                S_OK
            );
            let mut loaded: *mut u16 = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(di, 7, wpath.as_ptr() as u64, &mut loaded as *mut _ as u64, 0),
                S_OK
            );
            assert_eq!(read_wide_z(loaded, 256), "Provider=MSDASQL.1;Data Source=TestDB");
            ole32::CoTaskMemFree(loaded as *mut c_void);
            let _ = std::fs::remove_file(&tmp);
            com_call_release(di);
            com_call_release(cf);

            // 2. IDataConvert: I4 -> WSTR -> I4
            let mut conv_cf: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                DllGetClassObject(&CLSID_OLEDB_CONVERSIONLIBRARY, &IID_IClassFactory, &mut conv_cf),
                S_OK
            );
            let mut conv: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(
                    conv_cf,
                    3,
                    0,
                    &IID_IDataConvert as *const Guid as u64,
                    &mut conv as *mut _ as u64
                ),
                S_OK
            );
            assert_eq!(com_call_slot(conv, 4, DBTYPE_I4 as u64, DBTYPE_WSTR as u64, 0), S_OK);
            let src_val: i32 = -12345;
            let mut wbuf = [0u16; 32];
            let mut dst_len: usize = 0;
            let mut dst_status: u32 = 99;
            assert_eq!(
                dc_data_convert(
                    conv as PDataConv,
                    DBTYPE_I4,
                    DBTYPE_WSTR,
                    4,
                    &mut dst_len,
                    &src_val as *const i32 as *const u8,
                    wbuf.as_mut_ptr() as *mut u8,
                    64,
                    DBSTATUS_S_OK,
                    &mut dst_status,
                    0,
                    0,
                    0,
                ),
                S_OK
            );
            assert_eq!(dst_status, DBSTATUS_S_OK);
            assert_eq!(read_wide_z(wbuf.as_ptr(), 32), "-12345");
            com_call_release(conv);
            com_call_release(conv_cf);

            // 3. IErrorRecords
            let mut er_cf: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                DllGetClassObject(&CLSID_EXTENDEDERRORINFO, &IID_IClassFactory, &mut er_cf),
                S_OK
            );
            let mut er: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(er_cf, 3, 0, &IID_IErrorRecords as *const Guid as u64, &mut er as *mut _ as u64),
                S_OK
            );
            let ei = ERRORINFO {
                hr_error: E_FAIL,
                dw_minor: 42,
                clsid: CLSID_MSDAINITIALIZE,
                iid: IID_IDataInitialize,
                dispid: 0,
            };
            assert_eq!(
                com_call_slot_raw(er, 3, &[&ei as *const _ as u64, 0, 0, 0, 0]),
                Some(S_OK as u64)
            );
            let mut cnt = 0u32;
            assert_eq!(com_call_slot(er, 8, &mut cnt as *mut _ as u64, 0, 0), S_OK);
            assert_eq!(cnt, 1);
            let mut out_ei = ERRORINFO::default();
            assert_eq!(com_call_slot(er, 4, 0, &mut out_ei as *mut _ as u64, 0), S_OK);
            assert_eq!(out_ei.dw_minor, 42);
            com_call_release(er);
            com_call_release(er_cf);

            assert_eq!(DllRegisterServer(), S_OK);
            assert_eq!(DllUnregisterServer(), S_OK);
        }
    }
}
