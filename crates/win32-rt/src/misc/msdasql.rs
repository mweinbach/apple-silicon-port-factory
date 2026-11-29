// Ported from Wine 11.23 dlls/msdasql/ (LGPL-2.1-or-later)
//! `msdasql.dll`: Microsoft OLE DB Provider for ODBC Drivers (`MSDASQL`).
//!
//! Exposes `DllGetClassObject`, `DllCanUnloadNow`, `DllRegisterServer`, and
//! `DllUnregisterServer` with COM class factories for `CLSID_MSDASQL`
//! (`IDBInitialize`, `IDBProperties`, `IDBCreateSession`, `IPersist` ->
//! `IOpenRowset`/`IDBCreateCommand`/`ISessionProperties`/`IGetDataSource` ->
//! `ICommand`/`ICommandText` -> `IRowset`/`IColumnsInfo`/`IAccessor`) and
//! `CLSID_MSDASQL_ENUMERATOR` (`ISourcesRowset`), backed live by `odbc32` and
//! `odbccp32`.

use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

use crate::com::{
    com_add_ref, com_release, guid, qi_from_table, qi_helper, read_guid, register_vtable_once,
    write_null_out, ComObj, Guid, IID_IClassFactory, IID_IPersist,
};
use crate::misc::{odbc32, odbccp32, ole32};
use crate::strings::{read_wide_z, to_wide_z};
use crate::types::*;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// CLSIDs & OLE DB IIDs (dlls/msdasql/msdasql_classes.idl & include/oledb.idl)
// ---------------------------------------------------------------------------

pub const CLSID_MSDASQL: Guid = guid("c8b522cb-5cf3-11ce-ade5-00aa0044773d");
pub const CLSID_MSDASQL_ENUMERATOR: Guid = guid("c8b522cd-5cf3-11ce-ade5-00aa0044773d");

pub const IID_IDBInitialize: Guid = guid("0c733a8b-2a1c-11ce-ade5-00aa0044773d");
pub const IID_IDBProperties: Guid = guid("0c733a8a-2a1c-11ce-ade5-00aa0044773d");
pub const IID_IDBCreateSession: Guid = guid("0c733a5d-2a1c-11ce-ade5-00aa0044773d");
pub const IID_IOpenRowset: Guid = guid("0c733a69-2a1c-11ce-ade5-00aa0044773d");
pub const IID_IDBCreateCommand: Guid = guid("0c733a1d-2a1c-11ce-ade5-00aa0044773d");
pub const IID_ISessionProperties: Guid = guid("0c733a85-2a1c-11ce-ade5-00aa0044773d");
pub const IID_IGetDataSource: Guid = guid("0c733a75-2a1c-11ce-ade5-00aa0044773d");
pub const IID_ICommand: Guid = guid("0c733a63-2a1c-11ce-ade5-00aa0044773d");
pub const IID_ICommandText: Guid = guid("0c733a27-2a1c-11ce-ade5-00aa0044773d");
pub const IID_IRowset: Guid = guid("0c733a7c-2a1c-11ce-ade5-00aa0044773d");
pub const IID_IColumnsInfo: Guid = guid("0c733a11-2a1c-11ce-ade5-00aa0044773d");
pub const IID_IAccessor: Guid = guid("0c733a8c-2a1c-11ce-ade5-00aa0044773d");
pub const IID_ISourcesRowset: Guid = guid("0c733a1e-2a1c-11ce-ade5-00aa0044773d");

pub const DBGUID_DEFAULT: Guid = guid("c8b521fb-5cf3-11ce-ade5-00aa0044773d");
pub const DBPROPSET_DBINIT: Guid = guid("c8b522bc-5cf3-11ce-ade5-00aa0044773d");

const E_UNEXPECTED: HRESULT = 0x8000_FFFFu32 as i32;
const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110u32 as i32;
const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;
const DB_E_ALREADYINITIALIZED: HRESULT = 0x8004_0E52u32 as i32;
const DB_E_BADACCESSORHANDLE: HRESULT = 0x8004_0E00u32 as i32;
const DB_E_BADROWHANDLE: HRESULT = 0x8004_0E04u32 as i32;
const DB_E_NOCOMMAND: HRESULT = 0x8004_0E0Cu32 as i32;
const DB_S_ENDOFROWSET: HRESULT = 0x0004_0EC6;

// DBPROP_INIT_* property IDs
const DBPROP_AUTH_PASSWORD: u32 = 3;
const DBPROP_AUTH_USERID: u32 = 5;
const DBPROP_INIT_DATASOURCE: u32 = 59;
const DBPROP_INIT_PROVIDERSTRING: u32 = 160;
const DBPROP_INIT_CATALOG: u32 = 233;

// ODBC constants matching odbc32.rs
const SQL_HANDLE_ENV: i16 = 1;
const SQL_HANDLE_DBC: i16 = 2;
const SQL_HANDLE_STMT: i16 = 3;
const SQL_ATTR_ODBC_VERSION: i32 = 200;
const SQL_OV_ODBC3: usize = 3;
const SQL_NTS: i16 = -3;
const SQL_DRIVER_NOPROMPT: u16 = 0;
const SQL_C_CHAR: i16 = 1;
const SQL_SUCCESS: i16 = 0;
const SQL_SUCCESS_WITH_INFO: i16 = 1;
const SQL_NO_DATA: i16 = 100;

const VT_BSTR: u16 = 8;

static ACTIVE_LOCKS: AtomicU32 = AtomicU32::new(0);
static ACTIVE_OBJECTS: AtomicU32 = AtomicU32::new(0);

#[inline]
fn sql_ok(rc: i16) -> bool {
    rc == SQL_SUCCESS || rc == SQL_SUCCESS_WITH_INFO
}

/// Win64 `DBPROPSET` layout (32 bytes on x86-64: `rgProperties` @ 0, `cProperties` @ 8,
/// `guidPropertySet` (align 4) @ 12, 4 bytes trailing padding).
#[repr(C)]
#[derive(Clone, Copy)]
struct DbPropSet {
    rg_properties: *mut DbProp,
    c_properties: u32,
    guid_property_set: Guid,
}

const _: () = assert!(std::mem::size_of::<DbPropSet>() == 32);
const _: () = assert!(std::mem::offset_of!(DbPropSet, rg_properties) == 0);
const _: () = assert!(std::mem::offset_of!(DbPropSet, c_properties) == 8);
const _: () = assert!(std::mem::offset_of!(DbPropSet, guid_property_set) == 12);

/// Minimal Win64 `DBPROP` layout:
/// dwPropertyID (4) + dwOptions (4) + dwStatus (4) + pad (4) +
/// colid (DBID: 24 bytes: GUID 16 + eKind 4 + pad 4 + union 8 = 32 bytes!) +
/// vValue (VARIANT: 24 bytes).
#[repr(C)]
#[derive(Clone, Copy)]
struct DbProp {
    dw_property_id: u32,
    dw_options: u32,
    dw_status: u32,
    _pad0: u32,
    colid_guid: Guid,
    colid_ekind: u32,
    _pad1: u32,
    colid_union: usize,
    v_vt: u16,
    v_res1: u16,
    v_res2: u16,
    v_res3: u16,
    v_val: usize,
    v_extra: usize,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct DbColumnInfo {
    pwsz_name: *mut u16,
    p_type_info: *mut c_void,
    i_ordinal: usize,
    dw_flags: u32,
    _pad0: u32,
    ul_column_size: usize,
    w_type: u16,
    b_precision: u8,
    b_scale: u8,
    _pad1: u32,
    column_id_guid: Guid,
    column_id_ekind: u32,
    _pad2: u32,
    column_id_union: usize,
}

const DBTYPE_WSTR: u16 = 130;

// ---------------------------------------------------------------------------
// MsdasqlRowset (IRowset + IColumnsInfo + IAccessor)
// ---------------------------------------------------------------------------

struct AccessorEntry {
    flags: u32,
    refs: u32,
}

struct RowsetState {
    columns: Vec<String>,
    rows: Vec<Vec<Option<String>>>,
    cursor: usize,
    row_refs: Vec<u32>,
    next_accessor: usize,
    accessors: Vec<(usize, AccessorEntry)>,
}

#[repr(C)]
struct RowsetInner {
    columns_info_vtbl: *const usize,
    accessor_vtbl: *const usize,
    state: Mutex<RowsetState>,
}

impl Drop for RowsetInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

#[inline]
unsafe fn rowset_from_columns_info(iface: *mut c_void) -> *mut ComObj<RowsetInner> {
    let off =
        std::mem::offset_of!(ComObj<RowsetInner>, inner) + std::mem::offset_of!(RowsetInner, columns_info_vtbl);
    (iface as *mut u8).sub(off) as *mut ComObj<RowsetInner>
}

#[inline]
unsafe fn rowset_from_accessor(iface: *mut c_void) -> *mut ComObj<RowsetInner> {
    let off =
        std::mem::offset_of!(ComObj<RowsetInner>, inner) + std::mem::offset_of!(RowsetInner, accessor_vtbl);
    (iface as *mut u8).sub(off) as *mut ComObj<RowsetInner>
}

unsafe extern "win64" fn rowset_qi(
    this: *mut ComObj<RowsetInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let col_ptr = std::ptr::addr_of_mut!((*this).inner.columns_info_vtbl) as *mut c_void;
    let acc_ptr = std::ptr::addr_of_mut!((*this).inner.accessor_vtbl) as *mut c_void;
    qi_from_table(
        this,
        riid,
        ppv,
        &[
            (IID_IRowset, this as *mut c_void),
            (IID_IColumnsInfo, col_ptr),
            (IID_IAccessor, acc_ptr),
        ],
    )
}

unsafe extern "win64" fn rowset_add_ref_rows(
    this: *mut ComObj<RowsetInner>,
    c_rows: usize,
    rgh_rows: *const usize,
    rg_ref_counts: *mut u32,
    rg_row_status: *mut u32,
) -> HRESULT {
    if c_rows > 0 && rgh_rows.is_null() {
        return E_INVALIDARG;
    }
    let mut g = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    for i in 0..c_rows {
        let h = std::ptr::read_unaligned(rgh_rows.add(i));
        if h == 0 || h > g.row_refs.len() {
            return DB_E_BADROWHANDLE;
        }
        g.row_refs[h - 1] = g.row_refs[h - 1].saturating_add(1);
        if !rg_ref_counts.is_null() {
            std::ptr::write_unaligned(rg_ref_counts.add(i), g.row_refs[h - 1]);
        }
        if !rg_row_status.is_null() {
            std::ptr::write_unaligned(rg_row_status.add(i), 0);
        }
    }
    S_OK
}

unsafe extern "win64" fn rowset_get_data(
    this: *mut ComObj<RowsetInner>,
    h_row: usize,
    h_accessor: usize,
    p_data: *mut c_void,
) -> HRESULT {
    if p_data.is_null() {
        return E_INVALIDARG;
    }
    let g = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if h_row == 0 || h_row > g.rows.len() {
        return DB_E_BADROWHANDLE;
    }
    if !g.accessors.iter().any(|(h, _)| *h == h_accessor) {
        return DB_E_BADACCESSORHANDLE;
    }
    S_OK
}

unsafe extern "win64" fn rowset_get_next_rows(
    this: *mut ComObj<RowsetInner>,
    _h_reserved: usize,
    l_rows_offset: isize,
    c_rows: isize,
    pc_rows_obtained: *mut usize,
    prgh_rows: *mut *mut usize,
) -> HRESULT {
    if pc_rows_obtained.is_null() || prgh_rows.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(pc_rows_obtained, 0);
    if c_rows == 0 {
        return S_OK;
    }

    let mut g = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());

    let start = (g.cursor as isize).saturating_add(l_rows_offset);
    if start < 0 || (start as usize) >= g.rows.len() {
        return DB_S_ENDOFROWSET;
    }
    let start_idx = start as usize;
    let want = c_rows.unsigned_abs();
    let avail = g.rows.len().saturating_sub(start_idx);
    let count = want.min(avail);
    if count == 0 {
        return DB_S_ENDOFROWSET;
    }

    let mut out_buf = std::ptr::read_unaligned(prgh_rows);
    if out_buf.is_null() {
        let bytes = count.saturating_mul(std::mem::size_of::<usize>());
        out_buf = ole32::CoTaskMemAlloc(bytes) as *mut usize;
        if out_buf.is_null() {
            return E_OUTOFMEMORY;
        }
        std::ptr::write_unaligned(prgh_rows, out_buf);
    }

    for i in 0..count {
        let idx = start_idx + i;
        g.row_refs[idx] = g.row_refs[idx].saturating_add(1);
        std::ptr::write_unaligned(out_buf.add(i), idx + 1);
    }
    g.cursor = start_idx + count;
    std::ptr::write_unaligned(pc_rows_obtained, count);
    if count < want {
        DB_S_ENDOFROWSET
    } else {
        S_OK
    }
}

unsafe extern "win64" fn rowset_release_rows(
    this: *mut ComObj<RowsetInner>,
    c_rows: usize,
    rgh_rows: *const usize,
    _rg_row_options: *const u32,
    rg_ref_counts: *mut u32,
    rg_row_status: *mut u32,
) -> HRESULT {
    if c_rows > 0 && rgh_rows.is_null() {
        return E_INVALIDARG;
    }
    let mut g = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    for i in 0..c_rows {
        let h = std::ptr::read_unaligned(rgh_rows.add(i));
        if h == 0 || h > g.row_refs.len() {
            return DB_E_BADROWHANDLE;
        }
        g.row_refs[h - 1] = g.row_refs[h - 1].saturating_sub(1);
        if !rg_ref_counts.is_null() {
            std::ptr::write_unaligned(rg_ref_counts.add(i), g.row_refs[h - 1]);
        }
        if !rg_row_status.is_null() {
            std::ptr::write_unaligned(rg_row_status.add(i), 0);
        }
    }
    S_OK
}

unsafe extern "win64" fn rowset_restart_position(
    this: *mut ComObj<RowsetInner>,
    _h_reserved: usize,
) -> HRESULT {
    let mut g = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    g.cursor = 0;
    S_OK
}

// IColumnsInfo (5 slots)
unsafe extern "win64" fn colinfo_qi(
    iface: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    rowset_qi(rowset_from_columns_info(iface), riid, ppv)
}

unsafe extern "win64" fn colinfo_add_ref(iface: *mut c_void) -> u32 {
    com_add_ref(rowset_from_columns_info(iface))
}

unsafe extern "win64" fn colinfo_release(iface: *mut c_void) -> u32 {
    com_release(rowset_from_columns_info(iface))
}

unsafe extern "win64" fn colinfo_get_column_info(
    iface: *mut c_void,
    pc_columns: *mut usize,
    prg_info: *mut *mut DbColumnInfo,
    pp_strings_buffer: *mut *mut u16,
) -> HRESULT {
    if pc_columns.is_null() || prg_info.is_null() || pp_strings_buffer.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(pc_columns, 0);
    std::ptr::write_unaligned(prg_info, std::ptr::null_mut());
    std::ptr::write_unaligned(pp_strings_buffer, std::ptr::null_mut());

    let this = rowset_from_columns_info(iface);
    let cols = {
        let g = ComObj::inner(this)
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        g.columns.clone()
    };
    if cols.is_empty() {
        return S_OK;
    }

    let info_bytes = cols.len().saturating_mul(std::mem::size_of::<DbColumnInfo>());
    let info_ptr = ole32::CoTaskMemAlloc(info_bytes) as *mut DbColumnInfo;
    if info_ptr.is_null() {
        return E_OUTOFMEMORY;
    }

    let mut wide_buf: Vec<u16> = Vec::new();
    let mut offsets: Vec<usize> = Vec::with_capacity(cols.len());
    for name in &cols {
        offsets.push(wide_buf.len());
        wide_buf.extend(name.encode_utf16());
        wide_buf.push(0);
    }
    let str_bytes = wide_buf.len().saturating_mul(2);
    let str_ptr = ole32::CoTaskMemAlloc(str_bytes.max(2)) as *mut u16;
    if str_ptr.is_null() {
        ole32::CoTaskMemFree(info_ptr as *mut c_void);
        return E_OUTOFMEMORY;
    }
    if !wide_buf.is_empty() {
        std::ptr::copy_nonoverlapping(wide_buf.as_ptr() as *const u8, str_ptr as *mut u8, str_bytes);
    }

    for (i, off) in offsets.iter().enumerate() {
        let col_info = DbColumnInfo {
            pwsz_name: str_ptr.add(*off),
            p_type_info: std::ptr::null_mut(),
            i_ordinal: i + 1,
            dw_flags: 0,
            _pad0: 0,
            ul_column_size: 256,
            w_type: DBTYPE_WSTR,
            b_precision: 0,
            b_scale: 0,
            _pad1: 0,
            column_id_guid: Guid::ZERO,
            column_id_ekind: 2, // DBKIND_NAME
            _pad2: 0,
            column_id_union: str_ptr.add(*off) as usize,
        };
        std::ptr::write_unaligned(info_ptr.add(i), col_info);
    }

    std::ptr::write_unaligned(pc_columns, cols.len());
    std::ptr::write_unaligned(prg_info, info_ptr);
    std::ptr::write_unaligned(pp_strings_buffer, str_ptr);
    S_OK
}

unsafe extern "win64" fn colinfo_map_column_ids(
    _iface: *mut c_void,
    c_column_ids: usize,
    _rg_column_ids: *const c_void,
    rg_columns: *mut usize,
) -> HRESULT {
    if c_column_ids > 0 && rg_columns.is_null() {
        return E_INVALIDARG;
    }
    for i in 0..c_column_ids {
        std::ptr::write_unaligned(rg_columns.add(i), i + 1);
    }
    S_OK
}

// IAccessor (7 slots)
unsafe extern "win64" fn acc_qi(
    iface: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    rowset_qi(rowset_from_accessor(iface), riid, ppv)
}

unsafe extern "win64" fn acc_add_ref(iface: *mut c_void) -> u32 {
    com_add_ref(rowset_from_accessor(iface))
}

unsafe extern "win64" fn acc_release(iface: *mut c_void) -> u32 {
    com_release(rowset_from_accessor(iface))
}

unsafe extern "win64" fn acc_add_ref_accessor(
    iface: *mut c_void,
    h_accessor: usize,
    pc_ref_count: *mut u32,
) -> HRESULT {
    let this = rowset_from_accessor(iface);
    let mut g = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let Some((_, entry)) = g.accessors.iter_mut().find(|(h, _)| *h == h_accessor) else {
        return DB_E_BADACCESSORHANDLE;
    };
    entry.refs = entry.refs.saturating_add(1);
    if !pc_ref_count.is_null() {
        std::ptr::write_unaligned(pc_ref_count, entry.refs);
    }
    S_OK
}

unsafe extern "win64" fn acc_create_accessor(
    iface: *mut c_void,
    dw_flags: u32,
    _c_bindings: usize,
    _rg_bindings: *const c_void,
    _cb_row_size: usize,
    ph_accessor: *mut usize,
    _rg_status: *mut u32,
) -> HRESULT {
    if ph_accessor.is_null() {
        return E_INVALIDARG;
    }
    let this = rowset_from_accessor(iface);
    let mut g = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let h = g.next_accessor;
    g.next_accessor = g.next_accessor.wrapping_add(1).max(1);
    g.accessors.push((
        h,
        AccessorEntry {
            flags: dw_flags,
            refs: 1,
        },
    ));
    std::ptr::write_unaligned(ph_accessor, h);
    S_OK
}

unsafe extern "win64" fn acc_get_bindings(
    iface: *mut c_void,
    h_accessor: usize,
    pdw_flags: *mut u32,
    pc_bindings: *mut usize,
    prg_bindings: *mut *mut c_void,
) -> HRESULT {
    if pdw_flags.is_null() || pc_bindings.is_null() || prg_bindings.is_null() {
        return E_INVALIDARG;
    }
    let this = rowset_from_accessor(iface);
    let g = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let Some((_, entry)) = g.accessors.iter().find(|(h, _)| *h == h_accessor) else {
        return DB_E_BADACCESSORHANDLE;
    };
    std::ptr::write_unaligned(pdw_flags, entry.flags);
    std::ptr::write_unaligned(pc_bindings, 0);
    std::ptr::write_unaligned(prg_bindings, std::ptr::null_mut());
    S_OK
}

unsafe extern "win64" fn acc_release_accessor(
    iface: *mut c_void,
    h_accessor: usize,
    pc_ref_count: *mut u32,
) -> HRESULT {
    let this = rowset_from_accessor(iface);
    let mut g = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let Some(pos) = g.accessors.iter().position(|(h, _)| *h == h_accessor) else {
        return DB_E_BADACCESSORHANDLE;
    };
    g.accessors[pos].1.refs = g.accessors[pos].1.refs.saturating_sub(1);
    let rem = g.accessors[pos].1.refs;
    if rem == 0 {
        g.accessors.remove(pos);
    }
    if !pc_ref_count.is_null() {
        std::ptr::write_unaligned(pc_ref_count, rem);
    }
    S_OK
}

static ROWSET_VTBL: OnceLock<[usize; 8]> = OnceLock::new();
static COLINFO_VTBL: OnceLock<[usize; 5]> = OnceLock::new();
static ACCESSOR_VTBL: OnceLock<[usize; 7]> = OnceLock::new();

fn rowset_vtbl() -> *const usize {
    register_vtable_once(&ROWSET_VTBL, || {
        [
            rowset_qi as *const () as usize,
            com_add_ref::<RowsetInner> as *const () as usize,
            com_release::<RowsetInner> as *const () as usize,
            rowset_add_ref_rows as *const () as usize,
            rowset_get_data as *const () as usize,
            rowset_get_next_rows as *const () as usize,
            rowset_release_rows as *const () as usize,
            rowset_restart_position as *const () as usize,
        ]
    })
}

fn colinfo_vtbl() -> *const usize {
    register_vtable_once(&COLINFO_VTBL, || {
        [
            colinfo_qi as *const () as usize,
            colinfo_add_ref as *const () as usize,
            colinfo_release as *const () as usize,
            colinfo_get_column_info as *const () as usize,
            colinfo_map_column_ids as *const () as usize,
        ]
    })
}

fn accessor_vtbl() -> *const usize {
    register_vtable_once(&ACCESSOR_VTBL, || {
        [
            acc_qi as *const () as usize,
            acc_add_ref as *const () as usize,
            acc_release as *const () as usize,
            acc_add_ref_accessor as *const () as usize,
            acc_create_accessor as *const () as usize,
            acc_get_bindings as *const () as usize,
            acc_release_accessor as *const () as usize,
        ]
    })
}

fn create_rowset(columns: Vec<String>, rows: Vec<Vec<Option<String>>>) -> *mut ComObj<RowsetInner> {
    let row_refs = vec![0u32; rows.len()];
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    ComObj::new(
        rowset_vtbl(),
        RowsetInner {
            columns_info_vtbl: colinfo_vtbl(),
            accessor_vtbl: accessor_vtbl(),
            state: Mutex::new(RowsetState {
                columns,
                rows,
                cursor: 0,
                row_refs,
                next_accessor: 1,
                accessors: Vec::new(),
            }),
        },
    )
}

// ---------------------------------------------------------------------------
// MsdasqlCommand (ICommand + ICommandText: 8 slots)
// ---------------------------------------------------------------------------

struct CommandState {
    text: String,
    dialect: Guid,
}

struct CommandInner {
    session: usize, // *mut ComObj<SessionInner> (holds an AddRef)
    state: Mutex<CommandState>,
}

impl Drop for CommandInner {
    fn drop(&mut self) {
        if self.session != 0 {
            unsafe {
                com_release(self.session as *mut ComObj<SessionInner>);
            }
        }
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

unsafe extern "win64" fn cmd_qi(
    this: *mut ComObj<CommandInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_ICommand, IID_ICommandText])
}

unsafe extern "win64" fn cmd_cancel(_this: *mut ComObj<CommandInner>) -> HRESULT {
    S_OK
}

unsafe fn exec_odbc_query(
    hdbc: usize,
    sql: &str,
) -> Result<(Vec<String>, Vec<Vec<Option<String>>>, isize), HRESULT> {
    if hdbc == 0 {
        return Err(E_FAIL);
    }
    let mut hstmt: *mut c_void = std::ptr::null_mut();
    if !sql_ok(odbc32::SQLAllocHandle(
        SQL_HANDLE_STMT,
        hdbc as *mut c_void,
        &mut hstmt,
    )) {
        return Err(E_FAIL);
    }
    let wsql = to_wide_z(sql);
    let rc = odbc32::SQLExecDirectW(hstmt, wsql.as_ptr(), SQL_NTS as i32);
    if !sql_ok(rc) && rc != SQL_NO_DATA {
        odbc32::SQLFreeHandle(SQL_HANDLE_STMT, hstmt);
        return Err(E_FAIL);
    }

    let mut affected: isize = -1;
    let _ = odbc32::SQLRowCount(hstmt, &mut affected);

    let mut ncols: i16 = 0;
    let _ = odbc32::SQLNumResultCols(hstmt, &mut ncols);
    let mut columns = Vec::new();
    let mut rows = Vec::new();

    if ncols > 0 {
        for c in 1..=ncols {
            let mut name_buf = [0u16; 128];
            let mut name_len: i16 = 0;
            let mut data_type: i16 = 0;
            let mut col_size: usize = 0;
            let mut dec: i16 = 0;
            let mut nullable: i16 = 0;
            let _ = odbc32::SQLDescribeColW(
                hstmt,
                c as u16,
                name_buf.as_mut_ptr(),
                name_buf.len() as i16,
                &mut name_len,
                &mut data_type,
                &mut col_size,
                &mut dec,
                &mut nullable,
            );
            let col_name = if name_len > 0 {
                let n = (name_len as usize).min(name_buf.len());
                String::from_utf16_lossy(&name_buf[..n])
            } else {
                format!("col{c}")
            };
            columns.push(col_name);
        }

        loop {
            let frc = odbc32::SQLFetch(hstmt);
            if !sql_ok(frc) {
                break;
            }
            let mut row = Vec::with_capacity(ncols as usize);
            for c in 1..=ncols {
                let mut val_buf = [0u8; 512];
                let mut ind: isize = 0;
                let grc = odbc32::SQLGetData(
                    hstmt,
                    c as u16,
                    SQL_C_CHAR,
                    val_buf.as_mut_ptr() as *mut c_void,
                    val_buf.len() as isize,
                    &mut ind,
                );
                if sql_ok(grc) && ind >= 0 {
                    let n = (ind as usize).min(val_buf.len().saturating_sub(1));
                    row.push(Some(String::from_utf8_lossy(&val_buf[..n]).into_owned()));
                } else {
                    row.push(None);
                }
            }
            rows.push(row);
        }
    }

    odbc32::SQLFreeHandle(SQL_HANDLE_STMT, hstmt);
    Ok((columns, rows, affected))
}

unsafe extern "win64" fn cmd_execute(
    this: *mut ComObj<CommandInner>,
    outer: *mut c_void,
    riid: *const Guid,
    _p_params: *const c_void,
    pc_rows_affected: *mut isize,
    pp_rowset: *mut *mut c_void,
) -> HRESULT {
    if !pp_rowset.is_null() {
        write_null_out(pp_rowset);
    }
    if !outer.is_null() {
        return CLASS_E_NOAGGREGATION;
    }
    let sql = {
        let g = ComObj::inner(this)
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        g.text.clone()
    };
    if sql.trim().is_empty() {
        return DB_E_NOCOMMAND;
    }

    let sess = ComObj::inner(this).session as *mut ComObj<SessionInner>;
    let hdbc = {
        let g = ComObj::inner(sess)
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        g.hdbc
    };

    match exec_odbc_query(hdbc, &sql) {
        Ok((cols, rows, affected)) => {
            if !pc_rows_affected.is_null() {
                std::ptr::write_unaligned(pc_rows_affected, affected);
            }
            if !pp_rowset.is_null() && !riid.is_null() {
                let Some(iid) = read_guid(riid) else {
                    return E_POINTER;
                };
                if iid != Guid::ZERO {
                    let rs = create_rowset(cols, rows);
                    let hr = rowset_qi(rs, &iid, pp_rowset);
                    com_release(rs);
                    return hr;
                }
            }
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn cmd_get_db_session(
    this: *mut ComObj<CommandInner>,
    riid: *const Guid,
    pp_session: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_session);
    if riid.is_null() || pp_session.is_null() {
        return E_INVALIDARG;
    }
    let sess = ComObj::inner(this).session as *mut ComObj<SessionInner>;
    session_qi(sess, riid, pp_session)
}

unsafe extern "win64" fn cmd_get_command_text(
    this: *mut ComObj<CommandInner>,
    pguid_dialect: *mut Guid,
    ppwsz_command: *mut *mut u16,
) -> HRESULT {
    if ppwsz_command.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(ppwsz_command, std::ptr::null_mut());
    let (dialect, text) = {
        let g = ComObj::inner(this)
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        (g.dialect, g.text.clone())
    };
    if text.is_empty() {
        return DB_E_NOCOMMAND;
    }
    if !pguid_dialect.is_null() {
        std::ptr::write_unaligned(pguid_dialect, dialect);
    }
    let w = to_wide_z(&text);
    let bytes = w.len().saturating_mul(2);
    let buf = ole32::CoTaskMemAlloc(bytes) as *mut u16;
    if buf.is_null() {
        return E_OUTOFMEMORY;
    }
    std::ptr::copy_nonoverlapping(w.as_ptr() as *const u8, buf as *mut u8, bytes);
    std::ptr::write_unaligned(ppwsz_command, buf);
    S_OK
}

unsafe extern "win64" fn cmd_set_command_text(
    this: *mut ComObj<CommandInner>,
    rguid_dialect: *const Guid,
    pwsz_command: *const u16,
) -> HRESULT {
    let dialect = read_guid(rguid_dialect).unwrap_or(DBGUID_DEFAULT);
    let text = if pwsz_command.is_null() {
        String::new()
    } else {
        read_wide_z(pwsz_command, 65536)
    };
    let mut g = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    g.dialect = dialect;
    g.text = text;
    S_OK
}

static CMD_VTBL: OnceLock<[usize; 8]> = OnceLock::new();

fn cmd_vtbl() -> *const usize {
    register_vtable_once(&CMD_VTBL, || {
        [
            cmd_qi as *const () as usize,
            com_add_ref::<CommandInner> as *const () as usize,
            com_release::<CommandInner> as *const () as usize,
            cmd_cancel as *const () as usize,
            cmd_execute as *const () as usize,
            cmd_get_db_session as *const () as usize,
            cmd_get_command_text as *const () as usize,
            cmd_set_command_text as *const () as usize,
        ]
    })
}

fn create_command(sess: *mut ComObj<SessionInner>) -> *mut ComObj<CommandInner> {
    unsafe {
        com_add_ref(sess);
    }
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    ComObj::new(
        cmd_vtbl(),
        CommandInner {
            session: sess as usize,
            state: Mutex::new(CommandState {
                text: String::new(),
                dialect: DBGUID_DEFAULT,
            }),
        },
    )
}

// ---------------------------------------------------------------------------
// MsdasqlSession (IUnknown + IOpenRowset + IDBCreateCommand + ISessionProperties + IGetDataSource)
// ---------------------------------------------------------------------------

struct SessionState {
    hdbc: usize,
    connected: bool,
}

#[repr(C)]
struct SessionInner {
    open_rowset_vtbl: *const usize,
    create_cmd_vtbl: *const usize,
    sess_props_vtbl: *const usize,
    get_ds_vtbl: *const usize,
    provider: usize, // *mut ComObj<ProviderInner> (holds an AddRef)
    state: Mutex<SessionState>,
}

impl Drop for SessionInner {
    fn drop(&mut self) {
        let (hdbc, connected) = {
            let mut g = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let pair = (g.hdbc, g.connected);
            g.hdbc = 0;
            g.connected = false;
            pair
        };
        unsafe {
            if hdbc != 0 {
                if connected {
                    let _ = odbc32::SQLDisconnect(hdbc as *mut c_void);
                }
                let _ = odbc32::SQLFreeHandle(SQL_HANDLE_DBC, hdbc as *mut c_void);
            }
            if self.provider != 0 {
                com_release(self.provider as *mut ComObj<ProviderInner>);
            }
        }
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

#[inline]
unsafe fn session_from_open_rowset(iface: *mut c_void) -> *mut ComObj<SessionInner> {
    let off =
        std::mem::offset_of!(ComObj<SessionInner>, inner) + std::mem::offset_of!(SessionInner, open_rowset_vtbl);
    (iface as *mut u8).sub(off) as *mut ComObj<SessionInner>
}

#[inline]
unsafe fn session_from_create_cmd(iface: *mut c_void) -> *mut ComObj<SessionInner> {
    let off =
        std::mem::offset_of!(ComObj<SessionInner>, inner) + std::mem::offset_of!(SessionInner, create_cmd_vtbl);
    (iface as *mut u8).sub(off) as *mut ComObj<SessionInner>
}

#[inline]
unsafe fn session_from_props(iface: *mut c_void) -> *mut ComObj<SessionInner> {
    let off =
        std::mem::offset_of!(ComObj<SessionInner>, inner) + std::mem::offset_of!(SessionInner, sess_props_vtbl);
    (iface as *mut u8).sub(off) as *mut ComObj<SessionInner>
}

#[inline]
unsafe fn session_from_get_ds(iface: *mut c_void) -> *mut ComObj<SessionInner> {
    let off =
        std::mem::offset_of!(ComObj<SessionInner>, inner) + std::mem::offset_of!(SessionInner, get_ds_vtbl);
    (iface as *mut u8).sub(off) as *mut ComObj<SessionInner>
}

unsafe extern "win64" fn session_qi(
    this: *mut ComObj<SessionInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let or_ptr = std::ptr::addr_of_mut!((*this).inner.open_rowset_vtbl) as *mut c_void;
    let cc_ptr = std::ptr::addr_of_mut!((*this).inner.create_cmd_vtbl) as *mut c_void;
    let sp_ptr = std::ptr::addr_of_mut!((*this).inner.sess_props_vtbl) as *mut c_void;
    let ds_ptr = std::ptr::addr_of_mut!((*this).inner.get_ds_vtbl) as *mut c_void;
    qi_from_table(
        this,
        riid,
        ppv,
        &[
            (IID_IOpenRowset, or_ptr),
            (IID_IDBCreateCommand, cc_ptr),
            (IID_ISessionProperties, sp_ptr),
            (IID_IGetDataSource, ds_ptr),
        ],
    )
}

unsafe extern "win64" fn open_rowset_qi(
    iface: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    session_qi(session_from_open_rowset(iface), riid, ppv)
}

unsafe extern "win64" fn open_rowset_add_ref(iface: *mut c_void) -> u32 {
    com_add_ref(session_from_open_rowset(iface))
}

unsafe extern "win64" fn open_rowset_release(iface: *mut c_void) -> u32 {
    com_release(session_from_open_rowset(iface))
}

unsafe extern "win64" fn open_rowset_open(
    iface: *mut c_void,
    outer: *mut c_void,
    p_table_id: *const c_void,
    _p_index_id: *const c_void,
    riid: *const Guid,
    _c_prop_sets: u32,
    _rg_prop_sets: *mut c_void,
    pp_rowset: *mut *mut c_void,
) -> HRESULT {
    if !pp_rowset.is_null() {
        write_null_out(pp_rowset);
    }
    if !outer.is_null() {
        return CLASS_E_NOAGGREGATION;
    }
    if p_table_id.is_null() || riid.is_null() || pp_rowset.is_null() {
        return E_INVALIDARG;
    }
    // Extract table name from DBID (eKind == 2 => DBKIND_NAME, union at offset 24)
    let ekind = std::ptr::read_unaligned((p_table_id as *const u8).add(16) as *const u32);
    let table_name = if ekind == 2 || ekind == 1 {
        let wptr = std::ptr::read_unaligned((p_table_id as *const u8).add(24) as *const *const u16);
        if wptr.is_null() {
            return E_INVALIDARG;
        }
        read_wide_z(wptr, 1024)
    } else {
        return E_INVALIDARG;
    };

    let this = session_from_open_rowset(iface);
    let hdbc = {
        let g = ComObj::inner(this)
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        g.hdbc
    };
    let sql = format!("SELECT * FROM {}", table_name);
    match exec_odbc_query(hdbc, &sql) {
        Ok((cols, rows, _)) => {
            let rs = create_rowset(cols, rows);
            let hr = rowset_qi(rs, riid, pp_rowset);
            com_release(rs);
            hr
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn create_cmd_qi(
    iface: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    session_qi(session_from_create_cmd(iface), riid, ppv)
}

unsafe extern "win64" fn create_cmd_add_ref(iface: *mut c_void) -> u32 {
    com_add_ref(session_from_create_cmd(iface))
}

unsafe extern "win64" fn create_cmd_release(iface: *mut c_void) -> u32 {
    com_release(session_from_create_cmd(iface))
}

unsafe extern "win64" fn create_cmd_create(
    iface: *mut c_void,
    outer: *mut c_void,
    riid: *const Guid,
    pp_command: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_command);
    if riid.is_null() || pp_command.is_null() {
        return E_INVALIDARG;
    }
    if !outer.is_null() {
        return CLASS_E_NOAGGREGATION;
    }
    let this = session_from_create_cmd(iface);
    let cmd = create_command(this);
    let hr = cmd_qi(cmd, riid, pp_command);
    com_release(cmd);
    hr
}

unsafe extern "win64" fn sess_props_qi(
    iface: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    session_qi(session_from_props(iface), riid, ppv)
}

unsafe extern "win64" fn sess_props_add_ref(iface: *mut c_void) -> u32 {
    com_add_ref(session_from_props(iface))
}

unsafe extern "win64" fn sess_props_release(iface: *mut c_void) -> u32 {
    com_release(session_from_props(iface))
}

unsafe extern "win64" fn sess_props_get(
    _iface: *mut c_void,
    _c_sets: u32,
    _rg_sets: *const c_void,
    pc_prop_sets: *mut u32,
    prg_prop_sets: *mut *mut c_void,
) -> HRESULT {
    if !pc_prop_sets.is_null() {
        std::ptr::write_unaligned(pc_prop_sets, 0);
    }
    write_null_out(prg_prop_sets);
    S_OK
}

unsafe extern "win64" fn sess_props_set(
    _iface: *mut c_void,
    _c_sets: u32,
    _rg_sets: *const c_void,
) -> HRESULT {
    S_OK
}

unsafe extern "win64" fn get_ds_qi(
    iface: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    session_qi(session_from_get_ds(iface), riid, ppv)
}

unsafe extern "win64" fn get_ds_add_ref(iface: *mut c_void) -> u32 {
    com_add_ref(session_from_get_ds(iface))
}

unsafe extern "win64" fn get_ds_release(iface: *mut c_void) -> u32 {
    com_release(session_from_get_ds(iface))
}

unsafe extern "win64" fn get_ds_get_data_source(
    iface: *mut c_void,
    riid: *const Guid,
    pp_ds: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_ds);
    if riid.is_null() || pp_ds.is_null() {
        return E_INVALIDARG;
    }
    let this = session_from_get_ds(iface);
    let prov = ComObj::inner(this).provider as *mut ComObj<ProviderInner>;
    provider_qi(prov, riid, pp_ds)
}

static SESSION_VTBL: OnceLock<[usize; 3]> = OnceLock::new();
static OPEN_ROWSET_VTBL: OnceLock<[usize; 4]> = OnceLock::new();
static CREATE_CMD_VTBL: OnceLock<[usize; 4]> = OnceLock::new();
static SESS_PROPS_VTBL: OnceLock<[usize; 5]> = OnceLock::new();
static GET_DS_VTBL: OnceLock<[usize; 4]> = OnceLock::new();

fn session_vtbl() -> *const usize {
    register_vtable_once(&SESSION_VTBL, || {
        [
            session_qi as *const () as usize,
            com_add_ref::<SessionInner> as *const () as usize,
            com_release::<SessionInner> as *const () as usize,
        ]
    })
}

fn open_rowset_vtbl() -> *const usize {
    register_vtable_once(&OPEN_ROWSET_VTBL, || {
        [
            open_rowset_qi as *const () as usize,
            open_rowset_add_ref as *const () as usize,
            open_rowset_release as *const () as usize,
            open_rowset_open as *const () as usize,
        ]
    })
}

fn create_cmd_vtbl() -> *const usize {
    register_vtable_once(&CREATE_CMD_VTBL, || {
        [
            create_cmd_qi as *const () as usize,
            create_cmd_add_ref as *const () as usize,
            create_cmd_release as *const () as usize,
            create_cmd_create as *const () as usize,
        ]
    })
}

fn sess_props_vtbl() -> *const usize {
    register_vtable_once(&SESS_PROPS_VTBL, || {
        [
            sess_props_qi as *const () as usize,
            sess_props_add_ref as *const () as usize,
            sess_props_release as *const () as usize,
            sess_props_get as *const () as usize,
            sess_props_set as *const () as usize,
        ]
    })
}

fn get_ds_vtbl() -> *const usize {
    register_vtable_once(&GET_DS_VTBL, || {
        [
            get_ds_qi as *const () as usize,
            get_ds_add_ref as *const () as usize,
            get_ds_release as *const () as usize,
            get_ds_get_data_source as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// MsdasqlProvider (IUnknown + IDBInitialize + IDBProperties + IDBCreateSession + IPersist)
// ---------------------------------------------------------------------------

struct ProviderState {
    initialized: bool,
    henv: usize,
    dsn: String,
    provider_str: String,
    user: String,
    password: String,
    catalog: String,
}

#[repr(C)]
struct ProviderInner {
    dbinit_vtbl: *const usize,
    dbprops_vtbl: *const usize,
    dbsess_vtbl: *const usize,
    persist_vtbl: *const usize,
    state: Mutex<ProviderState>,
}

impl Drop for ProviderInner {
    fn drop(&mut self) {
        let henv = {
            let mut g = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let h = g.henv;
            g.henv = 0;
            g.initialized = false;
            h
        };
        if henv != 0 {
            unsafe {
                let _ = odbc32::SQLFreeHandle(SQL_HANDLE_ENV, henv as *mut c_void);
            }
        }
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

#[inline]
unsafe fn provider_from_dbinit(iface: *mut c_void) -> *mut ComObj<ProviderInner> {
    let off =
        std::mem::offset_of!(ComObj<ProviderInner>, inner) + std::mem::offset_of!(ProviderInner, dbinit_vtbl);
    (iface as *mut u8).sub(off) as *mut ComObj<ProviderInner>
}

#[inline]
unsafe fn provider_from_dbprops(iface: *mut c_void) -> *mut ComObj<ProviderInner> {
    let off =
        std::mem::offset_of!(ComObj<ProviderInner>, inner) + std::mem::offset_of!(ProviderInner, dbprops_vtbl);
    (iface as *mut u8).sub(off) as *mut ComObj<ProviderInner>
}

#[inline]
unsafe fn provider_from_dbsess(iface: *mut c_void) -> *mut ComObj<ProviderInner> {
    let off =
        std::mem::offset_of!(ComObj<ProviderInner>, inner) + std::mem::offset_of!(ProviderInner, dbsess_vtbl);
    (iface as *mut u8).sub(off) as *mut ComObj<ProviderInner>
}

#[inline]
unsafe fn provider_from_persist(iface: *mut c_void) -> *mut ComObj<ProviderInner> {
    let off =
        std::mem::offset_of!(ComObj<ProviderInner>, inner) + std::mem::offset_of!(ProviderInner, persist_vtbl);
    (iface as *mut u8).sub(off) as *mut ComObj<ProviderInner>
}

unsafe extern "win64" fn provider_qi(
    this: *mut ComObj<ProviderInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let init_ptr = std::ptr::addr_of_mut!((*this).inner.dbinit_vtbl) as *mut c_void;
    let props_ptr = std::ptr::addr_of_mut!((*this).inner.dbprops_vtbl) as *mut c_void;
    let sess_ptr = std::ptr::addr_of_mut!((*this).inner.dbsess_vtbl) as *mut c_void;
    let pers_ptr = std::ptr::addr_of_mut!((*this).inner.persist_vtbl) as *mut c_void;
    qi_from_table(
        this,
        riid,
        ppv,
        &[
            (CLSID_MSDASQL, this as *mut c_void),
            (IID_IDBInitialize, init_ptr),
            (IID_IDBProperties, props_ptr),
            (IID_IDBCreateSession, sess_ptr),
            (IID_IPersist, pers_ptr),
        ],
    )
}

// IDBInitialize (5 slots)
unsafe extern "win64" fn dbinit_qi(
    iface: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    provider_qi(provider_from_dbinit(iface), riid, ppv)
}

unsafe extern "win64" fn dbinit_add_ref(iface: *mut c_void) -> u32 {
    com_add_ref(provider_from_dbinit(iface))
}

unsafe extern "win64" fn dbinit_release(iface: *mut c_void) -> u32 {
    com_release(provider_from_dbinit(iface))
}

unsafe extern "win64" fn dbinit_initialize(iface: *mut c_void) -> HRESULT {
    let this = provider_from_dbinit(iface);
    let mut g = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if g.initialized {
        return DB_E_ALREADYINITIALIZED;
    }
    let mut henv: *mut c_void = std::ptr::null_mut();
    if !sql_ok(odbc32::SQLAllocHandle(
        SQL_HANDLE_ENV,
        std::ptr::null_mut(),
        &mut henv,
    )) {
        return E_FAIL;
    }
    let _ = odbc32::SQLSetEnvAttr(henv, SQL_ATTR_ODBC_VERSION, SQL_OV_ODBC3 as *mut c_void, 0);
    g.henv = henv as usize;
    g.initialized = true;
    S_OK
}

unsafe extern "win64" fn dbinit_uninitialize(iface: *mut c_void) -> HRESULT {
    let this = provider_from_dbinit(iface);
    let henv = {
        let mut g = ComObj::inner(this)
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let h = g.henv;
        g.henv = 0;
        g.initialized = false;
        h
    };
    if henv != 0 {
        let _ = odbc32::SQLFreeHandle(SQL_HANDLE_ENV, henv as *mut c_void);
    }
    S_OK
}

// IDBProperties (6 slots)
unsafe extern "win64" fn dbprops_qi(
    iface: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    provider_qi(provider_from_dbprops(iface), riid, ppv)
}

unsafe extern "win64" fn dbprops_add_ref(iface: *mut c_void) -> u32 {
    com_add_ref(provider_from_dbprops(iface))
}

unsafe extern "win64" fn dbprops_release(iface: *mut c_void) -> u32 {
    com_release(provider_from_dbprops(iface))
}

unsafe extern "win64" fn dbprops_get_properties(
    _iface: *mut c_void,
    _c_sets: u32,
    _rg_sets: *const c_void,
    pc_prop_sets: *mut u32,
    prg_prop_sets: *mut *mut c_void,
) -> HRESULT {
    if !pc_prop_sets.is_null() {
        std::ptr::write_unaligned(pc_prop_sets, 0);
    }
    write_null_out(prg_prop_sets);
    S_OK
}

unsafe extern "win64" fn dbprops_get_property_info(
    _iface: *mut c_void,
    _c_sets: u32,
    _rg_sets: *const c_void,
    pc_info_sets: *mut u32,
    prg_info_sets: *mut *mut c_void,
    pp_desc_buffer: *mut *mut u16,
) -> HRESULT {
    if !pc_info_sets.is_null() {
        std::ptr::write_unaligned(pc_info_sets, 0);
    }
    write_null_out(prg_info_sets);
    if !pp_desc_buffer.is_null() {
        std::ptr::write_unaligned(pp_desc_buffer, std::ptr::null_mut());
    }
    S_OK
}

unsafe extern "win64" fn dbprops_set_properties(
    iface: *mut c_void,
    c_sets: u32,
    rg_sets: *mut DbPropSet,
) -> HRESULT {
    if c_sets > 0 && rg_sets.is_null() {
        return E_INVALIDARG;
    }
    let this = provider_from_dbprops(iface);
    let mut g = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());

    for s in 0..(c_sets as usize) {
        let pset = std::ptr::read_unaligned(rg_sets.add(s));
        if pset.c_properties == 0 || pset.rg_properties.is_null() {
            continue;
        }
        if pset.guid_property_set != DBPROPSET_DBINIT {
            continue;
        }
        for p in 0..(pset.c_properties as usize) {
            let prop_ptr = pset.rg_properties.add(p);
            let mut prop = std::ptr::read_unaligned(prop_ptr);
            if prop.v_vt == VT_BSTR && prop.v_val != 0 {
                let text = read_wide_z(prop.v_val as *const u16, 4096);
                match prop.dw_property_id {
                    DBPROP_INIT_DATASOURCE => g.dsn = text,
                    DBPROP_INIT_PROVIDERSTRING => g.provider_str = text,
                    DBPROP_AUTH_USERID => g.user = text,
                    DBPROP_AUTH_PASSWORD => g.password = text,
                    DBPROP_INIT_CATALOG => g.catalog = text,
                    _ => {}
                }
            }
            prop.dw_status = 0; // DBPROPSTATUS_OK
            std::ptr::write_unaligned(prop_ptr, prop);
        }
    }
    S_OK
}

// IDBCreateSession (4 slots)
unsafe extern "win64" fn dbsess_qi(
    iface: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    provider_qi(provider_from_dbsess(iface), riid, ppv)
}

unsafe extern "win64" fn dbsess_add_ref(iface: *mut c_void) -> u32 {
    com_add_ref(provider_from_dbsess(iface))
}

unsafe extern "win64" fn dbsess_release(iface: *mut c_void) -> u32 {
    com_release(provider_from_dbsess(iface))
}

unsafe extern "win64" fn dbsess_create_session(
    iface: *mut c_void,
    outer: *mut c_void,
    riid: *const Guid,
    pp_session: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_session);
    if riid.is_null() || pp_session.is_null() {
        return E_INVALIDARG;
    }
    if !outer.is_null() {
        return CLASS_E_NOAGGREGATION;
    }
    let this = provider_from_dbsess(iface);
    let (initialized, henv, dsn, provider_str, user, password) = {
        let g = ComObj::inner(this)
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        (
            g.initialized,
            g.henv,
            g.dsn.clone(),
            g.provider_str.clone(),
            g.user.clone(),
            g.password.clone(),
        )
    };
    if !initialized || henv == 0 {
        return E_UNEXPECTED;
    }

    let mut hdbc: *mut c_void = std::ptr::null_mut();
    if !sql_ok(odbc32::SQLAllocHandle(
        SQL_HANDLE_DBC,
        henv as *mut c_void,
        &mut hdbc,
    )) {
        return E_FAIL;
    }

    let mut connected = false;
    if !provider_str.is_empty() {
        let wconn = to_wide_z(&provider_str);
        let mut out_len: i16 = 0;
        let rc = odbc32::SQLDriverConnectW(
            hdbc,
            std::ptr::null_mut(),
            wconn.as_ptr(),
            SQL_NTS,
            std::ptr::null_mut(),
            0,
            &mut out_len,
            SQL_DRIVER_NOPROMPT,
        );
        connected = sql_ok(rc);
    } else if !dsn.is_empty() {
        let wdsn = to_wide_z(&dsn);
        let wuser = to_wide_z(&user);
        let wpass = to_wide_z(&password);
        let rc = odbc32::SQLConnectW(
            hdbc,
            wdsn.as_ptr(),
            SQL_NTS,
            wuser.as_ptr(),
            SQL_NTS,
            wpass.as_ptr(),
            SQL_NTS,
        );
        connected = sql_ok(rc);
    }

    com_add_ref(this);
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let sess = ComObj::new(
        session_vtbl(),
        SessionInner {
            open_rowset_vtbl: open_rowset_vtbl(),
            create_cmd_vtbl: create_cmd_vtbl(),
            sess_props_vtbl: sess_props_vtbl(),
            get_ds_vtbl: get_ds_vtbl(),
            provider: this as usize,
            state: Mutex::new(SessionState {
                hdbc: hdbc as usize,
                connected,
            }),
        },
    );
    let hr = session_qi(sess, riid, pp_session);
    com_release(sess);
    hr
}

// IPersist (4 slots)
unsafe extern "win64" fn persist_qi(
    iface: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    provider_qi(provider_from_persist(iface), riid, ppv)
}

unsafe extern "win64" fn persist_add_ref(iface: *mut c_void) -> u32 {
    com_add_ref(provider_from_persist(iface))
}

unsafe extern "win64" fn persist_release(iface: *mut c_void) -> u32 {
    com_release(provider_from_persist(iface))
}

unsafe extern "win64" fn persist_get_class_id(_iface: *mut c_void, p_clsid: *mut Guid) -> HRESULT {
    if p_clsid.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(p_clsid, CLSID_MSDASQL);
    S_OK
}

static PROVIDER_VTBL: OnceLock<[usize; 3]> = OnceLock::new();
static DBINIT_VTBL: OnceLock<[usize; 5]> = OnceLock::new();
static DBPROPS_VTBL: OnceLock<[usize; 6]> = OnceLock::new();
static DBSESS_VTBL: OnceLock<[usize; 4]> = OnceLock::new();
static PERSIST_VTBL: OnceLock<[usize; 4]> = OnceLock::new();

fn provider_vtbl() -> *const usize {
    register_vtable_once(&PROVIDER_VTBL, || {
        [
            provider_qi as *const () as usize,
            com_add_ref::<ProviderInner> as *const () as usize,
            com_release::<ProviderInner> as *const () as usize,
        ]
    })
}

fn dbinit_vtbl() -> *const usize {
    register_vtable_once(&DBINIT_VTBL, || {
        [
            dbinit_qi as *const () as usize,
            dbinit_add_ref as *const () as usize,
            dbinit_release as *const () as usize,
            dbinit_initialize as *const () as usize,
            dbinit_uninitialize as *const () as usize,
        ]
    })
}

fn dbprops_vtbl() -> *const usize {
    register_vtable_once(&DBPROPS_VTBL, || {
        [
            dbprops_qi as *const () as usize,
            dbprops_add_ref as *const () as usize,
            dbprops_release as *const () as usize,
            dbprops_get_properties as *const () as usize,
            dbprops_get_property_info as *const () as usize,
            dbprops_set_properties as *const () as usize,
        ]
    })
}

fn dbsess_vtbl() -> *const usize {
    register_vtable_once(&DBSESS_VTBL, || {
        [
            dbsess_qi as *const () as usize,
            dbsess_add_ref as *const () as usize,
            dbsess_release as *const () as usize,
            dbsess_create_session as *const () as usize,
        ]
    })
}

fn persist_vtbl() -> *const usize {
    register_vtable_once(&PERSIST_VTBL, || {
        [
            persist_qi as *const () as usize,
            persist_add_ref as *const () as usize,
            persist_release as *const () as usize,
            persist_get_class_id as *const () as usize,
        ]
    })
}

fn create_provider() -> *mut ComObj<ProviderInner> {
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    ComObj::new(
        provider_vtbl(),
        ProviderInner {
            dbinit_vtbl: dbinit_vtbl(),
            dbprops_vtbl: dbprops_vtbl(),
            dbsess_vtbl: dbsess_vtbl(),
            persist_vtbl: persist_vtbl(),
            state: Mutex::new(ProviderState {
                initialized: false,
                henv: 0,
                dsn: String::new(),
                provider_str: String::new(),
                user: String::new(),
                password: String::new(),
                catalog: String::new(),
            }),
        },
    )
}

// ---------------------------------------------------------------------------
// MsdasqlEnumerator (ISourcesRowset: 4 slots)
// ---------------------------------------------------------------------------

struct EnumeratorInner;

impl Drop for EnumeratorInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

unsafe extern "win64" fn enum_qi(
    this: *mut ComObj<EnumeratorInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_ISourcesRowset])
}

unsafe extern "win64" fn enum_get_sources_rowset(
    _this: *mut ComObj<EnumeratorInner>,
    outer: *mut c_void,
    riid: *const Guid,
    _c_prop_sets: u32,
    _rg_prop_sets: *mut c_void,
    pp_sources_rowset: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_sources_rowset);
    if riid.is_null() || pp_sources_rowset.is_null() {
        return E_INVALIDARG;
    }
    if !outer.is_null() {
        return CLASS_E_NOAGGREGATION;
    }
    let sources = odbccp32::list_data_sources();
    let cols = vec![
        "SOURCES_NAME".to_string(),
        "SOURCES_PARSENAME".to_string(),
        "SOURCES_DESCRIPTION".to_string(),
        "SOURCES_TYPE".to_string(),
        "SOURCES_ISPARENT".to_string(),
    ];
    let rows = sources
        .into_iter()
        .map(|(name, desc)| {
            vec![
                Some(name.clone()),
                Some(name),
                Some(desc),
                Some("1".to_string()), // DBSOURCETYPE_DATASOURCE
                Some("0".to_string()),
            ]
        })
        .collect();
    let rs = create_rowset(cols, rows);
    let hr = rowset_qi(rs, riid, pp_sources_rowset);
    com_release(rs);
    hr
}

static ENUM_VTBL: OnceLock<[usize; 4]> = OnceLock::new();

fn enum_vtbl() -> *const usize {
    register_vtable_once(&ENUM_VTBL, || {
        [
            enum_qi as *const () as usize,
            com_add_ref::<EnumeratorInner> as *const () as usize,
            com_release::<EnumeratorInner> as *const () as usize,
            enum_get_sources_rowset as *const () as usize,
        ]
    })
}

fn create_enumerator() -> *mut ComObj<EnumeratorInner> {
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    ComObj::new(enum_vtbl(), EnumeratorInner)
}

// ---------------------------------------------------------------------------
// IClassFactory (5 slots)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
enum FactoryKind {
    Provider,
    Enumerator,
}

struct ClassFactoryInner {
    kind: FactoryKind,
}

impl Drop for ClassFactoryInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

unsafe extern "win64" fn cf_qi(
    this: *mut ComObj<ClassFactoryInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IClassFactory])
}

unsafe extern "win64" fn cf_create_instance(
    this: *mut ComObj<ClassFactoryInner>,
    outer: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    write_null_out(ppv);
    if ppv.is_null() || riid.is_null() {
        return E_POINTER;
    }
    if !outer.is_null() {
        return CLASS_E_NOAGGREGATION;
    }
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    match ComObj::inner(this).kind {
        FactoryKind::Provider => {
            let p = create_provider();
            let hr = provider_qi(p, &iid, ppv);
            com_release(p);
            hr
        }
        FactoryKind::Enumerator => {
            let e = create_enumerator();
            let hr = enum_qi(e, &iid, ppv);
            com_release(e);
            hr
        }
    }
}

unsafe extern "win64" fn cf_lock_server(
    _this: *mut ComObj<ClassFactoryInner>,
    f_lock: BOOL,
) -> HRESULT {
    if f_lock != 0 {
        ACTIVE_LOCKS.fetch_add(1, Ordering::AcqRel);
    } else {
        let _ = ACTIVE_LOCKS.fetch_update(Ordering::AcqRel, Ordering::Acquire, |v| {
            Some(v.saturating_sub(1))
        });
    }
    S_OK
}

static CF_VTBL: OnceLock<[usize; 5]> = OnceLock::new();

fn cf_vtbl() -> *const usize {
    register_vtable_once(&CF_VTBL, || {
        [
            cf_qi as *const () as usize,
            com_add_ref::<ClassFactoryInner> as *const () as usize,
            com_release::<ClassFactoryInner> as *const () as usize,
            cf_create_instance as *const () as usize,
            cf_lock_server as *const () as usize,
        ]
    })
}

fn create_cf(kind: FactoryKind) -> *mut ComObj<ClassFactoryInner> {
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    ComObj::new(cf_vtbl(), ClassFactoryInner { kind })
}

// ---------------------------------------------------------------------------
// Exported DLL entry points (msdasql.spec)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn DllGetClassObject(
    rclsid: *const Guid,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    write_null_out(ppv);
    if rclsid.is_null() || riid.is_null() || ppv.is_null() {
        return E_POINTER;
    }
    let (Some(clsid), Some(iid)) = (read_guid(rclsid), read_guid(riid)) else {
        return E_POINTER;
    };
    let kind = if clsid == CLSID_MSDASQL {
        FactoryKind::Provider
    } else if clsid == CLSID_MSDASQL_ENUMERATOR {
        FactoryKind::Enumerator
    } else {
        return CLASS_E_CLASSNOTAVAILABLE;
    };
    let cf = create_cf(kind);
    let hr = cf_qi(cf, &iid, ppv);
    com_release(cf);
    hr
}

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    if ACTIVE_LOCKS.load(Ordering::Acquire) == 0 && ACTIVE_OBJECTS.load(Ordering::Acquire) == 0 {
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
    use crate::misc::oleaut32;

    #[test]
    fn msdasql_provider_and_sqlite_query_roundtrip() {
        unsafe {
            assert_eq!(DllRegisterServer(), S_OK);
            assert_eq!(DllUnregisterServer(), S_OK);

            // 1. Obtain IClassFactory for CLSID_MSDASQL
            let mut cf: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                DllGetClassObject(&CLSID_MSDASQL, &IID_IClassFactory, &mut cf),
                S_OK
            );
            let cf_obj = cf as *mut ComObj<ClassFactoryInner>;

            // 2. Create provider asking for IDBInitialize
            let mut dbinit: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                cf_create_instance(cf_obj, std::ptr::null_mut(), &IID_IDBInitialize, &mut dbinit),
                S_OK
            );
            assert!(!dbinit.is_null());

            // Verify IPersist::GetClassID via secondary interface QI
            let mut persist: *mut c_void = std::ptr::null_mut();
            assert_eq!(dbinit_qi(dbinit, &IID_IPersist, &mut persist), S_OK);
            let mut clsid = Guid::ZERO;
            assert_eq!(persist_get_class_id(persist, &mut clsid), S_OK);
            assert_eq!(clsid, CLSID_MSDASQL);
            persist_release(persist);

            // Set provider connection string to in-memory SQLite3 ODBC driver
            let mut dbprops: *mut c_void = std::ptr::null_mut();
            assert_eq!(dbinit_qi(dbinit, &IID_IDBProperties, &mut dbprops), S_OK);
            let conn_w = to_wide_z("Driver={SQLite3 ODBC Driver};Database=:memory:;");
            let bstr = oleaut32::SysAllocString(conn_w.as_ptr());
            let mut prop = DbProp {
                dw_property_id: DBPROP_INIT_PROVIDERSTRING,
                dw_options: 0,
                dw_status: 99,
                _pad0: 0,
                colid_guid: Guid::ZERO,
                colid_ekind: 0,
                _pad1: 0,
                colid_union: 0,
                v_vt: VT_BSTR,
                v_res1: 0,
                v_res2: 0,
                v_res3: 0,
                v_val: bstr as usize,
                v_extra: 0,
            };
            let mut pset = DbPropSet {
                rg_properties: &mut prop,
                c_properties: 1,
                guid_property_set: DBPROPSET_DBINIT,
            };
            assert_eq!(dbprops_set_properties(dbprops, 1, &mut pset), S_OK);
            assert_eq!(prop.dw_status, 0);
            oleaut32::SysFreeString(bstr);
            dbprops_release(dbprops);

            // Initialize & double-initialize check
            assert_eq!(dbinit_initialize(dbinit), S_OK);
            assert_eq!(dbinit_initialize(dbinit), DB_E_ALREADYINITIALIZED);

            // Create session -> create command -> execute SQL against SQLite3!
            let mut dbsess: *mut c_void = std::ptr::null_mut();
            assert_eq!(dbinit_qi(dbinit, &IID_IDBCreateSession, &mut dbsess), S_OK);
            let mut create_cmd: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                dbsess_create_session(
                    dbsess,
                    std::ptr::null_mut(),
                    &IID_IDBCreateCommand,
                    &mut create_cmd
                ),
                S_OK
            );

            let mut cmd: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                create_cmd_create(
                    create_cmd,
                    std::ptr::null_mut(),
                    &IID_ICommandText,
                    &mut cmd
                ),
                S_OK
            );
            let cmd_obj = cmd as *mut ComObj<CommandInner>;

            let ddl = to_wide_z("CREATE TABLE items (id INT, name TEXT)");
            assert_eq!(cmd_set_command_text(cmd_obj, &DBGUID_DEFAULT, ddl.as_ptr()), S_OK);
            let mut out_dialect = Guid::ZERO;
            let mut out_text: *mut u16 = std::ptr::null_mut();
            assert_eq!(cmd_get_command_text(cmd_obj, &mut out_dialect, &mut out_text), S_OK);
            assert_eq!(read_wide_z(out_text, 256), "CREATE TABLE items (id INT, name TEXT)");
            ole32::CoTaskMemFree(out_text as *mut c_void);

            let mut affected: isize = 0;
            assert_eq!(
                cmd_execute(
                    cmd_obj,
                    std::ptr::null_mut(),
                    &Guid::ZERO,
                    std::ptr::null(),
                    &mut affected,
                    std::ptr::null_mut()
                ),
                S_OK
            );

            let ins = to_wide_z("INSERT INTO items VALUES (1, 'alpha'), (2, 'beta')");
            assert_eq!(cmd_set_command_text(cmd_obj, &DBGUID_DEFAULT, ins.as_ptr()), S_OK);
            assert_eq!(
                cmd_execute(
                    cmd_obj,
                    std::ptr::null_mut(),
                    &Guid::ZERO,
                    std::ptr::null(),
                    &mut affected,
                    std::ptr::null_mut()
                ),
                S_OK
            );
            assert_eq!(affected, 2);

            let sel = to_wide_z("SELECT id, name FROM items ORDER BY id");
            assert_eq!(cmd_set_command_text(cmd_obj, &DBGUID_DEFAULT, sel.as_ptr()), S_OK);
            let mut rs_ptr: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                cmd_execute(
                    cmd_obj,
                    std::ptr::null_mut(),
                    &IID_IRowset,
                    std::ptr::null(),
                    &mut affected,
                    &mut rs_ptr
                ),
                S_OK
            );
            assert!(!rs_ptr.is_null());
            let rs_obj = rs_ptr as *mut ComObj<RowsetInner>;

            // Inspect columns via IColumnsInfo
            let mut ci_ptr: *mut c_void = std::ptr::null_mut();
            assert_eq!(rowset_qi(rs_obj, &IID_IColumnsInfo, &mut ci_ptr), S_OK);
            let mut ncols = 0usize;
            let mut pinfo: *mut DbColumnInfo = std::ptr::null_mut();
            let mut pstr: *mut u16 = std::ptr::null_mut();
            assert_eq!(colinfo_get_column_info(ci_ptr, &mut ncols, &mut pinfo, &mut pstr), S_OK);
            assert_eq!(ncols, 2);
            assert_eq!(read_wide_z((*pinfo).pwsz_name, 128), "id");
            assert_eq!(read_wide_z((*pinfo.add(1)).pwsz_name, 128), "name");
            ole32::CoTaskMemFree(pinfo as *mut c_void);
            ole32::CoTaskMemFree(pstr as *mut c_void);
            colinfo_release(ci_ptr);

            // Fetch rows via IRowset::GetNextRows
            let mut got = 0usize;
            let mut rgh: *mut usize = std::ptr::null_mut();
            assert_eq!(rowset_get_next_rows(rs_obj, 0, 0, 10, &mut got, &mut rgh), DB_S_ENDOFROWSET);
            assert_eq!(got, 2);
            assert_eq!(rowset_release_rows(rs_obj, got, rgh, std::ptr::null(), std::ptr::null_mut(), std::ptr::null_mut()), S_OK);
            ole32::CoTaskMemFree(rgh as *mut c_void);
            assert_eq!(rowset_restart_position(rs_obj, 0), S_OK);

            // Cleanup in reverse order
            assert_eq!(com_release(rs_obj), 0);
            assert_eq!(com_release(cmd_obj), 0);
            create_cmd_release(create_cmd);
            dbsess_release(dbsess);
            assert_eq!(dbinit_uninitialize(dbinit), S_OK);
            dbinit_release(dbinit);
            assert_eq!(com_release(cf_obj), 0);
        }
    }

    #[test]
    fn msdasql_enumerator_sources_rowset() {
        unsafe {
            let mut cf: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                DllGetClassObject(&CLSID_MSDASQL_ENUMERATOR, &IID_IClassFactory, &mut cf),
                S_OK
            );
            let cf_obj = cf as *mut ComObj<ClassFactoryInner>;
            let mut sr: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                cf_create_instance(cf_obj, std::ptr::null_mut(), &IID_ISourcesRowset, &mut sr),
                S_OK
            );
            let sr_obj = sr as *mut ComObj<EnumeratorInner>;
            let mut rs: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                enum_get_sources_rowset(
                    sr_obj,
                    std::ptr::null_mut(),
                    &IID_IRowset,
                    0,
                    std::ptr::null_mut(),
                    &mut rs
                ),
                S_OK
            );
            assert!(!rs.is_null());
            assert_eq!(com_release(rs as *mut ComObj<RowsetInner>), 0);
            assert_eq!(com_release(sr_obj), 0);
            assert_eq!(com_release(cf_obj), 0);
        }
    }

    #[test]
    fn exports_present_in_msdasql_table() {
        let dlls = crate::misc::dlls();
        let dll = dlls
            .iter()
            .find(|d| d.name.eq_ignore_ascii_case("msdasql.dll"))
            .expect("msdasql.dll registered");
        for name in [
            "DllCanUnloadNow",
            "DllGetClassObject",
            "DllRegisterServer",
            "DllUnregisterServer",
        ] {
            assert!(
                dll.exports.iter().any(|e| e.name == name),
                "missing msdasql.dll!{name}"
            );
        }
    }
}
