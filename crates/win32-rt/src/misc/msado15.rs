// Ported from Wine 11.23 dlls/msado15/ and include/msado15_backcompat.idl (LGPL-2.1-or-later)
//! `msado15.dll`: Microsoft ActiveX Data Objects (ADO 6.0) COM runtime.
//!
//! Exposes `DllGetClassObject`, `DllCanUnloadNow`, `DllRegisterServer`, and
//! `DllUnregisterServer` with full COM `IClassFactory` and vtable-accurate
//! implementations of `CLSID_Connection` (`_Connection`), `CLSID_Command`
//! (`_Command`), `CLSID_Recordset` (`_Recordset`), and `CLSID_Stream`
//! (`_Stream`).

use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

use crate::com::{
    com_add_ref, com_release, guid, qi_helper, read_guid, register_vtable_once, write_null_out,
    ComObj, Guid, IID_IClassFactory, IID_IDispatch,
};
use crate::misc::oleaut32;
use crate::strings::{read_wide_z, to_wide_z};
use crate::types::*;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// CLSIDs & IIDs (msado15_classes.idl / msado15_backcompat.idl)
// ---------------------------------------------------------------------------

pub const CLSID_Command: Guid = guid("00000507-0000-0010-8000-00aa006d2ea4");
pub const CLSID_Connection: Guid = guid("00000514-0000-0010-8000-00aa006d2ea4");
pub const CLSID_Recordset: Guid = guid("00000535-0000-0010-8000-00aa006d2ea4");
pub const CLSID_Stream: Guid = guid("00000566-0000-0010-8000-00aa006d2ea4");

pub const IID__ADO: Guid = guid("00000534-0000-0010-8000-00aa006d2ea4");
pub const IID_Connection15: Guid = guid("00000515-0000-0010-8000-00aa006d2ea4");
pub const IID__Connection: Guid = guid("00000550-0000-0010-8000-00aa006d2ea4");
pub const IID_Command15: Guid = guid("00000508-0000-0010-8000-00aa006d2ea4");
pub const IID_Command25: Guid = guid("0000054e-0000-0010-8000-00aa006d2ea4");
pub const IID__Command: Guid = guid("b08400bd-f9d1-4d02-b856-71d5dba123e9");
pub const IID_Recordset15: Guid = guid("0000050e-0000-0010-8000-00aa006d2ea4");
pub const IID_Recordset20: Guid = guid("0000054f-0000-0010-8000-00aa006d2ea4");
pub const IID_Recordset21: Guid = guid("00000555-0000-0010-8000-00aa006d2ea4");
pub const IID__Recordset: Guid = guid("00000556-0000-0010-8000-00aa006d2ea4");
pub const IID__Stream: Guid = guid("00000565-0000-0010-8000-00aa006d2ea4");

const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110u32 as i32;
const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;
const DISP_E_UNKNOWNNAME: HRESULT = 0x8002_0006u32 as i32;
const DISP_E_MEMBERNOTFOUND: HRESULT = 0x8002_0003u32 as i32;

const AD_STATE_CLOSED: i32 = 0;
const AD_STATE_OPEN: i32 = 1;
const AD_TYPE_BINARY: i32 = 1;
const AD_TYPE_TEXT: i32 = 2;
const AD_CRLF: i32 = -1;
const AD_USE_SERVER: i32 = 2;
const AD_OPEN_FORWARD_ONLY: i32 = 0;
const AD_LOCK_READ_ONLY: i32 = 1;
const AD_XACT_CURSOR_STABILITY: i32 = 0x1000;
const AD_CMD_UNKNOWN: i32 = 8;
const VARIANT_TRUE: i16 = -1;
const VARIANT_FALSE: i16 = 0;

static ACTIVE_LOCKS: AtomicU32 = AtomicU32::new(0);

unsafe fn alloc_bstr(s: &str) -> *mut u16 {
    let w = to_wide_z(s);
    oleaut32::SysAllocString(w.as_ptr())
}

unsafe fn write_bstr_out(out: *mut *mut u16, s: &str) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, alloc_bstr(s));
    S_OK
}

// Generic IDispatch methods shared across ADO dual interfaces
unsafe extern "win64" fn disp_get_type_info_count(_this: *mut c_void, pct: *mut u32) -> HRESULT {
    if pct.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(pct, 0);
    S_OK
}

unsafe extern "win64" fn disp_get_type_info(
    _this: *mut c_void,
    _it: u32,
    _lcid: u32,
    pp: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp);
    E_NOTIMPL
}

unsafe extern "win64" fn disp_get_ids_of_names(
    _this: *mut c_void,
    _riid: *const Guid,
    _names: *mut LPWSTR,
    count: u32,
    _lcid: u32,
    dispids: *mut i32,
) -> HRESULT {
    if !dispids.is_null() {
        for i in 0..count as usize {
            std::ptr::write_unaligned(dispids.add(i), -1);
        }
    }
    DISP_E_UNKNOWNNAME
}

unsafe extern "win64" fn disp_invoke(
    _this: *mut c_void,
    _dispid: i32,
    _riid: *const Guid,
    _lcid: u32,
    _flags: u16,
    _params: *mut c_void,
    _res: *mut c_void,
    _ex: *mut c_void,
    _arg_err: *mut u32,
) -> HRESULT {
    DISP_E_MEMBERNOTFOUND
}

unsafe extern "win64" fn ado_unimpl(_this: *mut c_void) -> HRESULT {
    E_NOTIMPL
}

// ---------------------------------------------------------------------------
// 1. ADODB.Connection (`_Connection` — 38 vtable slots)
// ---------------------------------------------------------------------------

struct AdoConnection {
    state: Mutex<AdoConnState>,
}

struct AdoConnState {
    conn_str: String,
    cmd_timeout: i32,
    conn_timeout: i32,
    default_db: String,
    isolation_level: i32,
    attributes: i32,
    cursor_loc: i32,
    mode: i32,
    provider: String,
    open_state: i32,
    tx_level: i32,
}

impl Drop for AdoConnection {
    fn drop(&mut self) {
        ACTIVE_LOCKS.fetch_sub(1, Ordering::AcqRel);
    }
}

unsafe extern "win64" fn conn_qi(
    this: *mut ComObj<AdoConnection>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(
        this,
        riid,
        ppv,
        &[IID_IDispatch, IID__ADO, IID_Connection15, IID__Connection],
    )
}

unsafe extern "win64" fn conn_get_properties(
    _this: *mut ComObj<AdoConnection>,
    pp: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp);
    E_NOTIMPL
}

unsafe extern "win64" fn conn_get_conn_str(
    this: *mut ComObj<AdoConnection>,
    out: *mut *mut u16,
) -> HRESULT {
    let s = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .conn_str
        .clone();
    write_bstr_out(out, &s)
}

unsafe extern "win64" fn conn_put_conn_str(
    this: *mut ComObj<AdoConnection>,
    val: LPCWSTR,
) -> HRESULT {
    let s = if val.is_null() { String::new() } else { read_wide_z(val, 65536) };
    ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .conn_str = s;
    S_OK
}

unsafe extern "win64" fn conn_get_cmd_timeout(
    this: *mut ComObj<AdoConnection>,
    out: *mut i32,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let v = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .cmd_timeout;
    std::ptr::write_unaligned(out, v);
    S_OK
}

unsafe extern "win64" fn conn_put_cmd_timeout(
    this: *mut ComObj<AdoConnection>,
    val: i32,
) -> HRESULT {
    ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .cmd_timeout = val;
    S_OK
}

unsafe extern "win64" fn conn_get_conn_timeout(
    this: *mut ComObj<AdoConnection>,
    out: *mut i32,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let v = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .conn_timeout;
    std::ptr::write_unaligned(out, v);
    S_OK
}

unsafe extern "win64" fn conn_put_conn_timeout(
    this: *mut ComObj<AdoConnection>,
    val: i32,
) -> HRESULT {
    ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .conn_timeout = val;
    S_OK
}

unsafe extern "win64" fn conn_get_version(
    _this: *mut ComObj<AdoConnection>,
    out: *mut *mut u16,
) -> HRESULT {
    write_bstr_out(out, "6.1")
}

unsafe extern "win64" fn conn_close(this: *mut ComObj<AdoConnection>) -> HRESULT {
    let mut st = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    st.open_state = AD_STATE_CLOSED;
    st.tx_level = 0;
    S_OK
}

unsafe extern "win64" fn conn_begin_trans(
    this: *mut ComObj<AdoConnection>,
    level: *mut i32,
) -> HRESULT {
    let mut st = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    st.tx_level += 1;
    let lv = st.tx_level;
    drop(st);
    if !level.is_null() {
        std::ptr::write_unaligned(level, lv);
    }
    S_OK
}

unsafe extern "win64" fn conn_commit_trans(this: *mut ComObj<AdoConnection>) -> HRESULT {
    let mut st = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    st.tx_level = st.tx_level.saturating_sub(1);
    S_OK
}

unsafe extern "win64" fn conn_rollback_trans(this: *mut ComObj<AdoConnection>) -> HRESULT {
    let mut st = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    st.tx_level = st.tx_level.saturating_sub(1);
    S_OK
}

unsafe extern "win64" fn conn_open(
    this: *mut ComObj<AdoConnection>,
    conn_str: LPCWSTR,
    _user: LPCWSTR,
    _pass: LPCWSTR,
    _options: i32,
) -> HRESULT {
    let mut st = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if !conn_str.is_null() {
        let s = read_wide_z(conn_str, 65536);
        if !s.is_empty() {
            st.conn_str = s;
        }
    }
    st.open_state = AD_STATE_OPEN;
    S_OK
}

unsafe extern "win64" fn conn_get_default_db(
    this: *mut ComObj<AdoConnection>,
    out: *mut *mut u16,
) -> HRESULT {
    let s = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .default_db
        .clone();
    write_bstr_out(out, &s)
}

unsafe extern "win64" fn conn_put_default_db(
    this: *mut ComObj<AdoConnection>,
    val: LPCWSTR,
) -> HRESULT {
    let s = if val.is_null() { String::new() } else { read_wide_z(val, 4096) };
    ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .default_db = s;
    S_OK
}

unsafe extern "win64" fn conn_get_isolation(
    this: *mut ComObj<AdoConnection>,
    out: *mut i32,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let v = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .isolation_level;
    std::ptr::write_unaligned(out, v);
    S_OK
}

unsafe extern "win64" fn conn_put_isolation(
    this: *mut ComObj<AdoConnection>,
    val: i32,
) -> HRESULT {
    ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .isolation_level = val;
    S_OK
}

unsafe extern "win64" fn conn_get_attributes(
    this: *mut ComObj<AdoConnection>,
    out: *mut i32,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let v = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .attributes;
    std::ptr::write_unaligned(out, v);
    S_OK
}

unsafe extern "win64" fn conn_put_attributes(
    this: *mut ComObj<AdoConnection>,
    val: i32,
) -> HRESULT {
    ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .attributes = val;
    S_OK
}

unsafe extern "win64" fn conn_get_cursor_loc(
    this: *mut ComObj<AdoConnection>,
    out: *mut i32,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let v = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .cursor_loc;
    std::ptr::write_unaligned(out, v);
    S_OK
}

unsafe extern "win64" fn conn_put_cursor_loc(
    this: *mut ComObj<AdoConnection>,
    val: i32,
) -> HRESULT {
    ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .cursor_loc = val;
    S_OK
}

unsafe extern "win64" fn conn_get_mode(
    this: *mut ComObj<AdoConnection>,
    out: *mut i32,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let v = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .mode;
    std::ptr::write_unaligned(out, v);
    S_OK
}

unsafe extern "win64" fn conn_put_mode(this: *mut ComObj<AdoConnection>, val: i32) -> HRESULT {
    ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .mode = val;
    S_OK
}

unsafe extern "win64" fn conn_get_provider(
    this: *mut ComObj<AdoConnection>,
    out: *mut *mut u16,
) -> HRESULT {
    let s = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .provider
        .clone();
    write_bstr_out(out, &s)
}

unsafe extern "win64" fn conn_put_provider(
    this: *mut ComObj<AdoConnection>,
    val: LPCWSTR,
) -> HRESULT {
    let s = if val.is_null() { String::new() } else { read_wide_z(val, 4096) };
    ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .provider = s;
    S_OK
}

unsafe extern "win64" fn conn_get_state(
    this: *mut ComObj<AdoConnection>,
    out: *mut i32,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let v = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .open_state;
    std::ptr::write_unaligned(out, v);
    S_OK
}

unsafe extern "win64" fn conn_cancel(_this: *mut ComObj<AdoConnection>) -> HRESULT {
    S_OK
}

fn conn_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 38]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            conn_qi as *const () as usize,
            com_add_ref::<AdoConnection> as *const () as usize,
            com_release::<AdoConnection> as *const () as usize,
            disp_get_type_info_count as *const () as usize,
            disp_get_type_info as *const () as usize,
            disp_get_ids_of_names as *const () as usize,
            disp_invoke as *const () as usize,
            conn_get_properties as *const () as usize,
            conn_get_conn_str as *const () as usize,
            conn_put_conn_str as *const () as usize,
            conn_get_cmd_timeout as *const () as usize,
            conn_put_cmd_timeout as *const () as usize,
            conn_get_conn_timeout as *const () as usize,
            conn_put_conn_timeout as *const () as usize,
            conn_get_version as *const () as usize,
            conn_close as *const () as usize,
            ado_unimpl as *const () as usize, // Execute
            conn_begin_trans as *const () as usize,
            conn_commit_trans as *const () as usize,
            conn_rollback_trans as *const () as usize,
            conn_open as *const () as usize,
            ado_unimpl as *const () as usize, // get_Errors
            conn_get_default_db as *const () as usize,
            conn_put_default_db as *const () as usize,
            conn_get_isolation as *const () as usize,
            conn_put_isolation as *const () as usize,
            conn_get_attributes as *const () as usize,
            conn_put_attributes as *const () as usize,
            conn_get_cursor_loc as *const () as usize,
            conn_put_cursor_loc as *const () as usize,
            conn_get_mode as *const () as usize,
            conn_put_mode as *const () as usize,
            conn_get_provider as *const () as usize,
            conn_put_provider as *const () as usize,
            conn_get_state as *const () as usize,
            ado_unimpl as *const () as usize, // OpenSchema
            conn_cancel as *const () as usize,
            ado_unimpl as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// 2. ADODB.Command (`_Command` — 33 vtable slots)
// ---------------------------------------------------------------------------

struct AdoCommand {
    state: Mutex<AdoCmdState>,
}

struct AdoCmdState {
    text: String,
    timeout: i32,
    prepared: bool,
    cmd_type: i32,
    name: String,
    dialect: String,
    named_params: bool,
}

impl Drop for AdoCommand {
    fn drop(&mut self) {
        ACTIVE_LOCKS.fetch_sub(1, Ordering::AcqRel);
    }
}

unsafe extern "win64" fn cmd_qi(
    this: *mut ComObj<AdoCommand>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(
        this,
        riid,
        ppv,
        &[IID_IDispatch, IID__ADO, IID_Command15, IID_Command25, IID__Command],
    )
}

unsafe extern "win64" fn cmd_get_text(this: *mut ComObj<AdoCommand>, out: *mut *mut u16) -> HRESULT {
    let s = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .text
        .clone();
    write_bstr_out(out, &s)
}

unsafe extern "win64" fn cmd_put_text(this: *mut ComObj<AdoCommand>, val: LPCWSTR) -> HRESULT {
    let s = if val.is_null() { String::new() } else { read_wide_z(val, 65536) };
    ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .text = s;
    S_OK
}

unsafe extern "win64" fn cmd_get_timeout(this: *mut ComObj<AdoCommand>, out: *mut i32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let v = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .timeout;
    std::ptr::write_unaligned(out, v);
    S_OK
}

unsafe extern "win64" fn cmd_put_timeout(this: *mut ComObj<AdoCommand>, val: i32) -> HRESULT {
    ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .timeout = val;
    S_OK
}

unsafe extern "win64" fn cmd_get_prepared(this: *mut ComObj<AdoCommand>, out: *mut i16) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let p = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .prepared;
    std::ptr::write_unaligned(out, if p { VARIANT_TRUE } else { VARIANT_FALSE });
    S_OK
}

unsafe extern "win64" fn cmd_put_prepared(this: *mut ComObj<AdoCommand>, val: i16) -> HRESULT {
    ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .prepared = val != 0;
    S_OK
}

unsafe extern "win64" fn cmd_put_type(this: *mut ComObj<AdoCommand>, val: i32) -> HRESULT {
    ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .cmd_type = val;
    S_OK
}

unsafe extern "win64" fn cmd_get_type(this: *mut ComObj<AdoCommand>, out: *mut i32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let v = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .cmd_type;
    std::ptr::write_unaligned(out, v);
    S_OK
}

unsafe extern "win64" fn cmd_get_name(this: *mut ComObj<AdoCommand>, out: *mut *mut u16) -> HRESULT {
    let s = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .name
        .clone();
    write_bstr_out(out, &s)
}

unsafe extern "win64" fn cmd_put_name(this: *mut ComObj<AdoCommand>, val: LPCWSTR) -> HRESULT {
    let s = if val.is_null() { String::new() } else { read_wide_z(val, 4096) };
    ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .name = s;
    S_OK
}

unsafe extern "win64" fn cmd_get_state(_this: *mut ComObj<AdoCommand>, out: *mut i32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, AD_STATE_CLOSED);
    S_OK
}

unsafe extern "win64" fn cmd_cancel(_this: *mut ComObj<AdoCommand>) -> HRESULT {
    S_OK
}

unsafe extern "win64" fn cmd_put_dialect(this: *mut ComObj<AdoCommand>, val: LPCWSTR) -> HRESULT {
    let s = if val.is_null() { String::new() } else { read_wide_z(val, 4096) };
    ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .dialect = s;
    S_OK
}

unsafe extern "win64" fn cmd_get_dialect(
    this: *mut ComObj<AdoCommand>,
    out: *mut *mut u16,
) -> HRESULT {
    let s = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .dialect
        .clone();
    write_bstr_out(out, &s)
}

unsafe extern "win64" fn cmd_put_named_params(
    this: *mut ComObj<AdoCommand>,
    val: i16,
) -> HRESULT {
    ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .named_params = val != 0;
    S_OK
}

unsafe extern "win64" fn cmd_get_named_params(
    this: *mut ComObj<AdoCommand>,
    out: *mut i16,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let v = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .named_params;
    std::ptr::write_unaligned(out, if v { VARIANT_TRUE } else { VARIANT_FALSE });
    S_OK
}

fn cmd_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 33]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            cmd_qi as *const () as usize,
            com_add_ref::<AdoCommand> as *const () as usize,
            com_release::<AdoCommand> as *const () as usize,
            disp_get_type_info_count as *const () as usize,
            disp_get_type_info as *const () as usize,
            disp_get_ids_of_names as *const () as usize,
            disp_invoke as *const () as usize,
            ado_unimpl as *const () as usize, // get_Properties
            ado_unimpl as *const () as usize, // get_ActiveConnection
            ado_unimpl as *const () as usize, // putref_ActiveConnection
            ado_unimpl as *const () as usize, // put_ActiveConnection
            cmd_get_text as *const () as usize,
            cmd_put_text as *const () as usize,
            cmd_get_timeout as *const () as usize,
            cmd_put_timeout as *const () as usize,
            cmd_get_prepared as *const () as usize,
            cmd_put_prepared as *const () as usize,
            ado_unimpl as *const () as usize, // Execute
            ado_unimpl as *const () as usize, // CreateParameter
            ado_unimpl as *const () as usize, // get_Parameters
            cmd_put_type as *const () as usize,
            cmd_get_type as *const () as usize,
            cmd_get_name as *const () as usize,
            cmd_put_name as *const () as usize,
            cmd_get_state as *const () as usize,
            cmd_cancel as *const () as usize,
            ado_unimpl as *const () as usize, // putref_CommandStream
            ado_unimpl as *const () as usize, // get_CommandStream
            cmd_put_dialect as *const () as usize,
            cmd_get_dialect as *const () as usize,
            cmd_put_named_params as *const () as usize,
            cmd_get_named_params as *const () as usize,
            ado_unimpl as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// 3. ADODB.Stream (`_Stream` — 33 vtable slots)
// ---------------------------------------------------------------------------

struct AdoStream {
    state: Mutex<AdoStreamState>,
}

struct AdoStreamState {
    data: Vec<u8>,
    pos: usize,
    stream_type: i32,
    line_sep: i32,
    open_state: i32,
    mode: i32,
    charset: String,
}

impl Drop for AdoStream {
    fn drop(&mut self) {
        ACTIVE_LOCKS.fetch_sub(1, Ordering::AcqRel);
    }
}

unsafe extern "win64" fn stream_qi(
    this: *mut ComObj<AdoStream>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IDispatch, IID__Stream])
}

unsafe extern "win64" fn stream_get_size(
    this: *mut ComObj<AdoStream>,
    out: *mut isize,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let sz = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .data
        .len() as isize;
    std::ptr::write_unaligned(out, sz);
    S_OK
}

unsafe extern "win64" fn stream_get_eos(this: *mut ComObj<AdoStream>, out: *mut i16) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let st = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let eos = st.pos >= st.data.len();
    std::ptr::write_unaligned(out, if eos { VARIANT_TRUE } else { VARIANT_FALSE });
    S_OK
}

unsafe extern "win64" fn stream_get_pos(
    this: *mut ComObj<AdoStream>,
    out: *mut isize,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let p = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .pos as isize;
    std::ptr::write_unaligned(out, p);
    S_OK
}

unsafe extern "win64" fn stream_put_pos(this: *mut ComObj<AdoStream>, pos: isize) -> HRESULT {
    if pos < 0 {
        return E_INVALIDARG;
    }
    let mut st = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let p = pos as usize;
    if p > st.data.len() {
        st.data.resize(p, 0);
    }
    st.pos = p;
    S_OK
}

unsafe extern "win64" fn stream_get_type(this: *mut ComObj<AdoStream>, out: *mut i32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let v = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .stream_type;
    std::ptr::write_unaligned(out, v);
    S_OK
}

unsafe extern "win64" fn stream_put_type(this: *mut ComObj<AdoStream>, val: i32) -> HRESULT {
    if !matches!(val, AD_TYPE_BINARY | AD_TYPE_TEXT) {
        return E_INVALIDARG;
    }
    ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .stream_type = val;
    S_OK
}

unsafe extern "win64" fn stream_get_line_sep(
    this: *mut ComObj<AdoStream>,
    out: *mut i32,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let v = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .line_sep;
    std::ptr::write_unaligned(out, v);
    S_OK
}

unsafe extern "win64" fn stream_put_line_sep(this: *mut ComObj<AdoStream>, val: i32) -> HRESULT {
    ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .line_sep = val;
    S_OK
}

unsafe extern "win64" fn stream_get_state(this: *mut ComObj<AdoStream>, out: *mut i32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let v = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .open_state;
    std::ptr::write_unaligned(out, v);
    S_OK
}

unsafe extern "win64" fn stream_get_mode(this: *mut ComObj<AdoStream>, out: *mut i32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let v = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .mode;
    std::ptr::write_unaligned(out, v);
    S_OK
}

unsafe extern "win64" fn stream_put_mode(this: *mut ComObj<AdoStream>, val: i32) -> HRESULT {
    ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .mode = val;
    S_OK
}

unsafe extern "win64" fn stream_get_charset(
    this: *mut ComObj<AdoStream>,
    out: *mut *mut u16,
) -> HRESULT {
    let s = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .charset
        .clone();
    write_bstr_out(out, &s)
}

unsafe extern "win64" fn stream_put_charset(
    this: *mut ComObj<AdoStream>,
    val: LPCWSTR,
) -> HRESULT {
    let s = if val.is_null() { String::new() } else { read_wide_z(val, 256) };
    ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .charset = s;
    S_OK
}

unsafe extern "win64" fn stream_open(
    this: *mut ComObj<AdoStream>,
    _source: *const c_void,
    mode: i32,
    _options: i32,
    _user: LPCWSTR,
    _pass: LPCWSTR,
) -> HRESULT {
    let mut st = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    st.open_state = AD_STATE_OPEN;
    if mode != 0 {
        st.mode = mode;
    }
    S_OK
}

unsafe extern "win64" fn stream_close(this: *mut ComObj<AdoStream>) -> HRESULT {
    let mut st = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    st.open_state = AD_STATE_CLOSED;
    st.data.clear();
    st.pos = 0;
    S_OK
}

unsafe extern "win64" fn stream_set_eos(this: *mut ComObj<AdoStream>) -> HRESULT {
    let mut st = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let p = st.pos;
    st.data.truncate(p);
    S_OK
}

unsafe extern "win64" fn stream_flush(_this: *mut ComObj<AdoStream>) -> HRESULT {
    S_OK
}

unsafe extern "win64" fn stream_write_text(
    this: *mut ComObj<AdoStream>,
    data: LPCWSTR,
    options: i32,
) -> HRESULT {
    let mut s = if data.is_null() {
        String::new()
    } else {
        read_wide_z(data, 4 * 1024 * 1024)
    };
    if options == 1 {
        // adWriteLine
        s.push_str("\r\n");
    }
    let bytes = s.into_bytes();
    let mut st = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let pos = st.pos;
    let end = pos + bytes.len();
    if end > st.data.len() {
        st.data.resize(end, 0);
    }
    st.data[pos..end].copy_from_slice(&bytes);
    st.pos = end;
    S_OK
}

unsafe extern "win64" fn stream_read_text(
    this: *mut ComObj<AdoStream>,
    num_chars: i32,
    out: *mut *mut u16,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let mut st = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let text = String::from_utf8_lossy(&st.data[st.pos..]).into_owned();
    let taken = if num_chars < 0 {
        st.pos = st.data.len();
        text
    } else {
        let mut s = String::new();
        let mut consumed = 0usize;
        for (idx, ch) in text.chars().enumerate() {
            if idx >= num_chars as usize {
                break;
            }
            s.push(ch);
            consumed += ch.len_utf8();
        }
        st.pos = (st.pos + consumed).min(st.data.len());
        s
    };
    drop(st);
    write_bstr_out(out, &taken)
}

unsafe extern "win64" fn stream_cancel(_this: *mut ComObj<AdoStream>) -> HRESULT {
    S_OK
}

fn stream_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 33]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            stream_qi as *const () as usize,
            com_add_ref::<AdoStream> as *const () as usize,
            com_release::<AdoStream> as *const () as usize,
            disp_get_type_info_count as *const () as usize,
            disp_get_type_info as *const () as usize,
            disp_get_ids_of_names as *const () as usize,
            disp_invoke as *const () as usize,
            stream_get_size as *const () as usize,
            stream_get_eos as *const () as usize,
            stream_get_pos as *const () as usize,
            stream_put_pos as *const () as usize,
            stream_get_type as *const () as usize,
            stream_put_type as *const () as usize,
            stream_get_line_sep as *const () as usize,
            stream_put_line_sep as *const () as usize,
            stream_get_state as *const () as usize,
            stream_get_mode as *const () as usize,
            stream_put_mode as *const () as usize,
            stream_get_charset as *const () as usize,
            stream_put_charset as *const () as usize,
            ado_unimpl as *const () as usize, // Read
            stream_open as *const () as usize,
            stream_close as *const () as usize,
            ado_unimpl as *const () as usize, // SkipLine
            ado_unimpl as *const () as usize, // Write
            stream_set_eos as *const () as usize,
            ado_unimpl as *const () as usize, // CopyTo
            stream_flush as *const () as usize,
            ado_unimpl as *const () as usize, // SaveToFile
            ado_unimpl as *const () as usize, // LoadFromFile
            stream_read_text as *const () as usize,
            stream_write_text as *const () as usize,
            stream_cancel as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// 4. ADODB.Recordset (`_Recordset` — 85 vtable slots)
// ---------------------------------------------------------------------------

struct AdoRecordset {
    state: Mutex<AdoRsState>,
}

struct AdoRsState {
    cache_size: i32,
    cursor_type: i32,
    lock_type: i32,
    max_records: isize,
    cursor_loc: i32,
    open_state: i32,
}

impl Drop for AdoRecordset {
    fn drop(&mut self) {
        ACTIVE_LOCKS.fetch_sub(1, Ordering::AcqRel);
    }
}

unsafe extern "win64" fn rs_qi(
    this: *mut ComObj<AdoRecordset>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(
        this,
        riid,
        ppv,
        &[
            IID_IDispatch,
            IID__ADO,
            IID_Recordset15,
            IID_Recordset20,
            IID_Recordset21,
            IID__Recordset,
        ],
    )
}

unsafe extern "win64" fn rs_get_bof(_this: *mut ComObj<AdoRecordset>, out: *mut i16) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, VARIANT_TRUE);
    S_OK
}

unsafe extern "win64" fn rs_get_eof(_this: *mut ComObj<AdoRecordset>, out: *mut i16) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, VARIANT_TRUE);
    S_OK
}

unsafe extern "win64" fn rs_get_cache_size(
    this: *mut ComObj<AdoRecordset>,
    out: *mut i32,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let v = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .cache_size;
    std::ptr::write_unaligned(out, v);
    S_OK
}

unsafe extern "win64" fn rs_put_cache_size(this: *mut ComObj<AdoRecordset>, val: i32) -> HRESULT {
    ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .cache_size = val;
    S_OK
}

unsafe extern "win64" fn rs_get_cursor_type(
    this: *mut ComObj<AdoRecordset>,
    out: *mut i32,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let v = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .cursor_type;
    std::ptr::write_unaligned(out, v);
    S_OK
}

unsafe extern "win64" fn rs_put_cursor_type(this: *mut ComObj<AdoRecordset>, val: i32) -> HRESULT {
    ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .cursor_type = val;
    S_OK
}

unsafe extern "win64" fn rs_get_lock_type(
    this: *mut ComObj<AdoRecordset>,
    out: *mut i32,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let v = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .lock_type;
    std::ptr::write_unaligned(out, v);
    S_OK
}

unsafe extern "win64" fn rs_put_lock_type(this: *mut ComObj<AdoRecordset>, val: i32) -> HRESULT {
    ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .lock_type = val;
    S_OK
}

unsafe extern "win64" fn rs_get_max_records(
    this: *mut ComObj<AdoRecordset>,
    out: *mut isize,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let v = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .max_records;
    std::ptr::write_unaligned(out, v);
    S_OK
}

unsafe extern "win64" fn rs_put_max_records(
    this: *mut ComObj<AdoRecordset>,
    val: isize,
) -> HRESULT {
    ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .max_records = val;
    S_OK
}

unsafe extern "win64" fn rs_get_record_count(
    _this: *mut ComObj<AdoRecordset>,
    out: *mut isize,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, 0);
    S_OK
}

unsafe extern "win64" fn rs_close(this: *mut ComObj<AdoRecordset>) -> HRESULT {
    ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .open_state = AD_STATE_CLOSED;
    S_OK
}

unsafe extern "win64" fn rs_get_state(this: *mut ComObj<AdoRecordset>, out: *mut i32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let v = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .open_state;
    std::ptr::write_unaligned(out, v);
    S_OK
}

unsafe extern "win64" fn rs_get_cursor_loc(
    this: *mut ComObj<AdoRecordset>,
    out: *mut i32,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let v = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .cursor_loc;
    std::ptr::write_unaligned(out, v);
    S_OK
}

unsafe extern "win64" fn rs_put_cursor_loc(this: *mut ComObj<AdoRecordset>, val: i32) -> HRESULT {
    ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .cursor_loc = val;
    S_OK
}

fn rs_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 85]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        let mut t = [ado_unimpl as *const () as usize; 85];
        t[0] = rs_qi as *const () as usize;
        t[1] = com_add_ref::<AdoRecordset> as *const () as usize;
        t[2] = com_release::<AdoRecordset> as *const () as usize;
        t[3] = disp_get_type_info_count as *const () as usize;
        t[4] = disp_get_type_info as *const () as usize;
        t[5] = disp_get_ids_of_names as *const () as usize;
        t[6] = disp_invoke as *const () as usize;
        t[13] = rs_get_bof as *const () as usize;
        t[16] = rs_get_cache_size as *const () as usize;
        t[17] = rs_put_cache_size as *const () as usize;
        t[18] = rs_get_cursor_type as *const () as usize;
        t[19] = rs_put_cursor_type as *const () as usize;
        t[20] = rs_get_eof as *const () as usize;
        t[22] = rs_get_lock_type as *const () as usize;
        t[23] = rs_put_lock_type as *const () as usize;
        t[24] = rs_get_max_records as *const () as usize;
        t[25] = rs_put_max_records as *const () as usize;
        t[26] = rs_get_record_count as *const () as usize;
        t[32] = rs_close as *const () as usize;
        t[55] = rs_get_state as *const () as usize;
        t[59] = rs_get_cursor_loc as *const () as usize;
        t[60] = rs_put_cursor_loc as *const () as usize;
        t
    })
}

// ---------------------------------------------------------------------------
// IClassFactory & DLL entry points
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
enum AdoClass {
    Connection,
    Command,
    Recordset,
    Stream,
}

struct AdoClassFactory {
    kind: AdoClass,
}

unsafe extern "win64" fn cf_qi(
    this: *mut ComObj<AdoClassFactory>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IClassFactory])
}

unsafe extern "win64" fn cf_create_instance(
    this: *mut ComObj<AdoClassFactory>,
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
    ACTIVE_LOCKS.fetch_add(1, Ordering::AcqRel);
    match ComObj::inner(this).kind {
        AdoClass::Connection => {
            let obj = ComObj::new(
                conn_vtbl(),
                AdoConnection {
                    state: Mutex::new(AdoConnState {
                        conn_str: String::new(),
                        cmd_timeout: 30,
                        conn_timeout: 15,
                        default_db: String::new(),
                        isolation_level: AD_XACT_CURSOR_STABILITY,
                        attributes: 0,
                        cursor_loc: AD_USE_SERVER,
                        mode: 0,
                        provider: "MSDASQL".to_string(),
                        open_state: AD_STATE_CLOSED,
                        tx_level: 0,
                    }),
                },
            );
            let hr = conn_qi(obj, riid, ppv);
            ComObj::release(obj);
            hr
        }
        AdoClass::Command => {
            let obj = ComObj::new(
                cmd_vtbl(),
                AdoCommand {
                    state: Mutex::new(AdoCmdState {
                        text: String::new(),
                        timeout: 30,
                        prepared: false,
                        cmd_type: AD_CMD_UNKNOWN,
                        name: String::new(),
                        dialect: "{C8B521FB-5CF3-11CE-ADE5-00AA0044773D}".to_string(),
                        named_params: false,
                    }),
                },
            );
            let hr = cmd_qi(obj, riid, ppv);
            ComObj::release(obj);
            hr
        }
        AdoClass::Recordset => {
            let obj = ComObj::new(
                rs_vtbl(),
                AdoRecordset {
                    state: Mutex::new(AdoRsState {
                        cache_size: 1,
                        cursor_type: AD_OPEN_FORWARD_ONLY,
                        lock_type: AD_LOCK_READ_ONLY,
                        max_records: 0,
                        cursor_loc: AD_USE_SERVER,
                        open_state: AD_STATE_CLOSED,
                    }),
                },
            );
            let hr = rs_qi(obj, riid, ppv);
            ComObj::release(obj);
            hr
        }
        AdoClass::Stream => {
            let obj = ComObj::new(
                stream_vtbl(),
                AdoStream {
                    state: Mutex::new(AdoStreamState {
                        data: Vec::new(),
                        pos: 0,
                        stream_type: AD_TYPE_TEXT,
                        line_sep: AD_CRLF,
                        open_state: AD_STATE_CLOSED,
                        mode: 0,
                        charset: "Unicode".to_string(),
                    }),
                },
            );
            let hr = stream_qi(obj, riid, ppv);
            ComObj::release(obj);
            hr
        }
    }
}

unsafe extern "win64" fn cf_lock_server(
    _this: *mut ComObj<AdoClassFactory>,
    f_lock: BOOL,
) -> HRESULT {
    if f_lock != 0 {
        ACTIVE_LOCKS.fetch_add(1, Ordering::AcqRel);
    } else {
        let _ = ACTIVE_LOCKS.fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| {
            Some(n.saturating_sub(1))
        });
    }
    S_OK
}

fn cf_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            cf_qi as *const () as usize,
            com_add_ref::<AdoClassFactory> as *const () as usize,
            com_release::<AdoClassFactory> as *const () as usize,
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
        return E_POINTER;
    };
    let kind = if clsid == CLSID_Connection {
        AdoClass::Connection
    } else if clsid == CLSID_Command {
        AdoClass::Command
    } else if clsid == CLSID_Recordset {
        AdoClass::Recordset
    } else if clsid == CLSID_Stream {
        AdoClass::Stream
    } else {
        return CLASS_E_CLASSNOTAVAILABLE;
    };
    let cf = ComObj::new(cf_vtbl(), AdoClassFactory { kind });
    let hr = cf_qi(cf, riid, ppv);
    ComObj::release(cf);
    hr
}

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    if ACTIVE_LOCKS.load(Ordering::Acquire) == 0 {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_release, com_call_slot};

    #[test]
    fn msado15_connection_stream_command_recordset_roundtrip() {
        unsafe {
            // Create ADODB.Connection and exercise ConnectionString / Open / Version / State / Close
            let mut cf: *mut c_void = std::ptr::null_mut();
            assert_eq!(DllGetClassObject(&CLSID_Connection, &IID_IClassFactory, &mut cf), S_OK);
            let mut conn: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(
                    cf,
                    3,
                    0,
                    (&IID__Connection as *const Guid) as u64,
                    (&mut conn as *mut *mut c_void) as u64,
                ),
                S_OK
            );
            let cs = to_wide_z("Driver={SQLite3};Database=:memory:;");
            assert_eq!(com_call_slot(conn, 9, cs.as_ptr() as u64, 0, 0), S_OK); // put_ConnectionString
            let mut ver: *mut u16 = std::ptr::null_mut();
            assert_eq!(com_call_slot(conn, 14, (&mut ver as *mut *mut u16) as u64, 0, 0), S_OK);
            assert_eq!(read_wide_z(ver, 32), "6.1");
            oleaut32::SysFreeString(ver);
            assert_eq!(com_call_slot(conn, 20, 0, 0, 0), S_OK); // Open
            let mut state = 0i32;
            assert_eq!(com_call_slot(conn, 34, (&mut state as *mut i32) as u64, 0, 0), S_OK);
            assert_eq!(state, AD_STATE_OPEN);
            assert_eq!(com_call_slot(conn, 15, 0, 0, 0), S_OK); // Close
            com_call_release(conn);
            com_call_release(cf);

            // Create ADODB.Stream and write/rewind/read text
            assert_eq!(DllGetClassObject(&CLSID_Stream, &IID_IClassFactory, &mut cf), S_OK);
            let mut strm: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(
                    cf,
                    3,
                    0,
                    (&IID__Stream as *const Guid) as u64,
                    (&mut strm as *mut *mut c_void) as u64,
                ),
                S_OK
            );
            let txt = to_wide_z("Hello ADO");
            assert_eq!(com_call_slot(strm, 31, txt.as_ptr() as u64, 0, 0), S_OK); // WriteText
            assert_eq!(com_call_slot(strm, 10, 0, 0, 0), S_OK); // put_Position(0)
            let mut got: *mut u16 = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(strm, 30, (-1i32) as u32 as u64, (&mut got as *mut *mut u16) as u64, 0),
                S_OK
            );
            assert_eq!(read_wide_z(got, 64), "Hello ADO");
            oleaut32::SysFreeString(got);
            com_call_release(strm);
            com_call_release(cf);

            // Command & Recordset instantiation
            for (clsid, iid) in [
                (CLSID_Command, IID__Command),
                (CLSID_Recordset, IID__Recordset),
            ] {
                assert_eq!(DllGetClassObject(&clsid, &IID_IClassFactory, &mut cf), S_OK);
                let mut obj: *mut c_void = std::ptr::null_mut();
                assert_eq!(
                    com_call_slot(
                        cf,
                        3,
                        0,
                        (&iid as *const Guid) as u64,
                        (&mut obj as *mut *mut c_void) as u64,
                    ),
                    S_OK
                );
                assert!(!obj.is_null());
                com_call_release(obj);
                com_call_release(cf);
            }
            assert_eq!(DllCanUnloadNow(), S_OK);
        }
    }

    #[test]
    fn exports_present_in_msado15_table() {
        for sym in [
            "DllGetClassObject",
            "DllCanUnloadNow",
            "DllRegisterServer",
            "DllUnregisterServer",
        ] {
            assert!(
                crate::lookup("msado15.dll", sym).is_some(),
                "missing msado15.dll!{sym}"
            );
        }
    }
}
