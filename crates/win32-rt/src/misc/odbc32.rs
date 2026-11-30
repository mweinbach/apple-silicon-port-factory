// Ported from Wine 11.23 dlls/odbc32/ and include/sql.h, sqlext.h, sqlucode.h (LGPL-2.1-or-later)
//! `odbc32.dll`: ODBC 3.x Driver Manager (`SQLAllocHandle`, `SQLFreeHandle`,
//! `SQLSetEnvAttr`, `SQLGetEnvAttr`, `SQLDriversA/W`, `SQLDataSourcesA/W`,
//! `SQLGetDiagRecA/W`, `SQLDriverConnectA/W`, `SQLConnectA/W`, `SQLDisconnect`,
//! `SQLPrepareA/W`, `SQLExecute`, `SQLExecDirectA/W`, `SQLBindParameter`,
//! `SQLBindCol`, `SQLFetch`, `SQLFetchScroll`, `SQLGetData`, `SQLNumResultCols`,
//! `SQLRowCount`, `SQLDescribeColA/W`, `SQLColAttributeA/W`, `SQLGetInfoA/W`,
//! `SQLEndTran`, `SQLTablesA/W`, `SQLColumnsA/W`, etc.) with a live built-in
//! `SQLite3 ODBC Driver` backed by `crate::misc::winsqlite3`.

use std::collections::HashMap;
use std::ffi::{c_char, c_void, CStr, CString};
use std::sync::{Mutex, OnceLock};

use crate::misc::odbccp32;
use crate::misc::winsqlite3;
use crate::strings::{read_ansi_bytes_z, read_wide_units_z};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];

pub static ORDINALS: &[(u16, &str)] = &[
    (1, "SQLAllocConnect"),
    (2, "SQLAllocEnv"),
    (3, "SQLAllocStmt"),
    (4, "SQLBindCol"),
    (5, "SQLCancel"),
    (7, "SQLConnect"),
    (8, "SQLDescribeCol"),
    (9, "SQLDisconnect"),
    (10, "SQLError"),
    (11, "SQLExecDirect"),
    (12, "SQLExecute"),
    (13, "SQLFetch"),
    (14, "SQLFreeConnect"),
    (15, "SQLFreeEnv"),
    (16, "SQLFreeStmt"),
    (17, "SQLGetCursorName"),
    (18, "SQLNumResultCols"),
    (19, "SQLPrepare"),
    (20, "SQLRowCount"),
    (21, "SQLSetCursorName"),
    (23, "SQLTransact"),
    (24, "SQLAllocHandle"),
    (26, "SQLCloseCursor"),
    (27, "SQLColAttribute"),
    (29, "SQLEndTran"),
    (30, "SQLFetchScroll"),
    (31, "SQLFreeHandle"),
    (32, "SQLGetConnectAttr"),
    (35, "SQLGetDiagField"),
    (36, "SQLGetDiagRec"),
    (37, "SQLGetEnvAttr"),
    (38, "SQLGetStmtAttr"),
    (39, "SQLSetConnectAttr"),
    (40, "SQLColumns"),
    (41, "SQLDriverConnect"),
    (43, "SQLGetData"),
    (44, "SQLGetFunctions"),
    (45, "SQLGetInfo"),
    (47, "SQLGetTypeInfo"),
    (54, "SQLTables"),
    (57, "SQLDataSources"),
    (61, "SQLMoreResults"),
    (62, "SQLNativeSql"),
    (63, "SQLNumParams"),
    (71, "SQLDrivers"),
    (72, "SQLBindParameter"),
    (75, "SQLSetEnvAttr"),
    (76, "SQLSetStmtAttr"),
    (77, "SQLAllocHandleStd"),
    (107, "SQLConnectW"),
    (108, "SQLDescribeColW"),
    (110, "SQLErrorW"),
    (111, "SQLExecDirectW"),
    (117, "SQLGetCursorNameW"),
    (119, "SQLPrepareW"),
    (121, "SQLSetCursorNameW"),
    (127, "SQLColAttributeW"),
    (132, "SQLGetConnectAttrW"),
    (135, "SQLGetDiagFieldW"),
    (136, "SQLGetDiagRecW"),
    (138, "SQLGetStmtAttrW"),
    (139, "SQLSetConnectAttrW"),
    (140, "SQLColumnsW"),
    (141, "SQLDriverConnectW"),
    (145, "SQLGetInfoW"),
    (147, "SQLGetTypeInfoW"),
    (154, "SQLTablesW"),
    (157, "SQLDataSourcesW"),
    (162, "SQLNativeSqlW"),
    (171, "SQLDriversW"),
    (176, "SQLSetStmtAttrW"),
    (207, "SQLConnectA"),
    (208, "SQLDescribeColA"),
    (210, "SQLErrorA"),
    (211, "SQLExecDirectA"),
    (217, "SQLGetCursorNameA"),
    (219, "SQLPrepareA"),
    (221, "SQLSetCursorNameA"),
    (227, "SQLColAttributeA"),
    (232, "SQLGetConnectAttrA"),
    (235, "SQLGetDiagFieldA"),
    (236, "SQLGetDiagRecA"),
    (238, "SQLGetStmtAttrA"),
    (239, "SQLSetConnectAttrA"),
    (240, "SQLColumnsA"),
    (241, "SQLDriverConnectA"),
    (245, "SQLGetInfoA"),
    (247, "SQLGetTypeInfoA"),
    (254, "SQLTablesA"),
    (257, "SQLDataSourcesA"),
    (262, "SQLNativeSqlA"),
    (271, "SQLDriversA"),
    (276, "SQLSetStmtAttrA"),
];

// ---------------------------------------------------------------------------
// ODBC 3.x types & constants (Win64 ABI: SQLLEN = i64, SQLULEN = u64)
// ---------------------------------------------------------------------------

pub type SQLRETURN = i16;
pub type SQLSMALLINT = i16;
pub type SQLUSMALLINT = u16;
pub type SQLINTEGER = i32;
pub type SQLUINTEGER = u32;
pub type SQLLEN = isize;
pub type SQLULEN = usize;
pub type SQLHANDLE = *mut c_void;
pub type SQLPOINTER = *mut c_void;

pub const SQL_SUCCESS: SQLRETURN = 0;
pub const SQL_SUCCESS_WITH_INFO: SQLRETURN = 1;
pub const SQL_STILL_EXECUTING: SQLRETURN = 2;
pub const SQL_NEED_DATA: SQLRETURN = 99;
pub const SQL_NO_DATA: SQLRETURN = 100;
pub const SQL_ERROR: SQLRETURN = -1;
pub const SQL_INVALID_HANDLE: SQLRETURN = -2;

pub const SQL_NULL_DATA: SQLLEN = -1;
pub const SQL_NTS: SQLINTEGER = -3;

pub const SQL_HANDLE_ENV: SQLSMALLINT = 1;
pub const SQL_HANDLE_DBC: SQLSMALLINT = 2;
pub const SQL_HANDLE_STMT: SQLSMALLINT = 3;
pub const SQL_HANDLE_DESC: SQLSMALLINT = 4;

pub const SQL_ATTR_ODBC_VERSION: SQLINTEGER = 200;
pub const SQL_ATTR_CONNECTION_POOLING: SQLINTEGER = 201;
pub const SQL_ATTR_CP_MATCH: SQLINTEGER = 202;
pub const SQL_ATTR_OUTPUT_NTS: SQLINTEGER = 10001;
pub const SQL_OV_ODBC2: usize = 2;
pub const SQL_OV_ODBC3: usize = 3;
pub const SQL_OV_ODBC3_80: usize = 380;

pub const SQL_ATTR_AUTOCOMMIT: SQLINTEGER = 102;
pub const SQL_ATTR_LOGIN_TIMEOUT: SQLINTEGER = 103;
pub const SQL_ATTR_ACCESS_MODE: SQLINTEGER = 101;
pub const SQL_ATTR_CONNECTION_DEAD: SQLINTEGER = 1209;

pub const SQL_FETCH_NEXT: SQLUSMALLINT = 1;
pub const SQL_FETCH_FIRST: SQLUSMALLINT = 2;
pub const SQL_FETCH_LAST: SQLUSMALLINT = 3;
pub const SQL_FETCH_PRIOR: SQLUSMALLINT = 4;
pub const SQL_FETCH_ABSOLUTE: SQLUSMALLINT = 5;
pub const SQL_FETCH_RELATIVE: SQLUSMALLINT = 6;
pub const SQL_FETCH_FIRST_USER: SQLUSMALLINT = 31;
pub const SQL_FETCH_FIRST_SYSTEM: SQLUSMALLINT = 32;

pub const SQL_CLOSE: SQLUSMALLINT = 0;
pub const SQL_DROP: SQLUSMALLINT = 1;
pub const SQL_UNBIND: SQLUSMALLINT = 2;
pub const SQL_RESET_PARAMS: SQLUSMALLINT = 3;

pub const SQL_COMMIT: SQLSMALLINT = 0;
pub const SQL_ROLLBACK: SQLSMALLINT = 1;

pub const SQL_CHAR: SQLSMALLINT = 1;
pub const SQL_INTEGER_TYPE: SQLSMALLINT = 4;
pub const SQL_SMALLINT_TYPE: SQLSMALLINT = 5;
pub const SQL_REAL: SQLSMALLINT = 7;
pub const SQL_DOUBLE: SQLSMALLINT = 8;
pub const SQL_VARCHAR: SQLSMALLINT = 12;
pub const SQL_WCHAR: SQLSMALLINT = -8;
pub const SQL_WVARCHAR: SQLSMALLINT = -9;
pub const SQL_BINARY: SQLSMALLINT = -2;
pub const SQL_VARBINARY: SQLSMALLINT = -3;
pub const SQL_BIGINT: SQLSMALLINT = -5;

pub const SQL_C_CHAR: SQLSMALLINT = 1;
pub const SQL_C_LONG: SQLSMALLINT = 4;
pub const SQL_C_SHORT: SQLSMALLINT = 5;
pub const SQL_C_FLOAT: SQLSMALLINT = 7;
pub const SQL_C_DOUBLE: SQLSMALLINT = 8;
pub const SQL_C_DEFAULT: SQLSMALLINT = 99;
pub const SQL_C_BINARY: SQLSMALLINT = -2;
pub const SQL_C_WCHAR: SQLSMALLINT = -8;
pub const SQL_C_SLONG: SQLSMALLINT = -16;
pub const SQL_C_SSHORT: SQLSMALLINT = -15;
pub const SQL_C_ULONG: SQLSMALLINT = -18;
pub const SQL_C_SBIGINT: SQLSMALLINT = -25;
pub const SQL_C_UBIGINT: SQLSMALLINT = -27;

pub const SQL_NULLABLE_UNKNOWN: SQLSMALLINT = 2;

pub const SQL_DIAG_RETURNCODE: SQLSMALLINT = 1;
pub const SQL_DIAG_NUMBER: SQLSMALLINT = 2;
pub const SQL_DIAG_ROW_COUNT: SQLSMALLINT = 3;
pub const SQL_DIAG_SQLSTATE: SQLSMALLINT = 4;
pub const SQL_DIAG_NATIVE: SQLSMALLINT = 5;
pub const SQL_DIAG_MESSAGE_TEXT: SQLSMALLINT = 6;

// ---------------------------------------------------------------------------
// Internal handle objects & diagnostics
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct DiagRecord {
    sqlstate: [u8; 5],
    native_error: i32,
    message: String,
}

impl DiagRecord {
    fn new(state: &str, native: i32, msg: impl Into<String>) -> Self {
        let mut s = *b"HY000";
        let b = state.as_bytes();
        for i in 0..5.min(b.len()) {
            s[i] = b[i];
        }
        Self {
            sqlstate: s,
            native_error: native,
            message: msg.into(),
        }
    }
}

struct EnvHandle {
    odbc_version: usize,
    connection_pooling: usize,
    cp_match: usize,
    output_nts: usize,
    driver_enum_idx: usize,
    dsn_enum_idx: usize,
    diag: Vec<DiagRecord>,
}

struct DbcHandle {
    env_id: usize,
    connected: bool,
    autocommit: bool,
    login_timeout: usize,
    access_mode: usize,
    conn_str: String,
    driver_name: String,
    sqlite_db: usize, // *mut c_void from winsqlite3
    diag: Vec<DiagRecord>,
}

#[derive(Clone)]
struct BoundCol {
    target_type: SQLSMALLINT,
    target_ptr: usize,
    buf_len: SQLLEN,
    ind_ptr: usize,
}

#[derive(Clone)]
struct BoundParam {
    value_type: SQLSMALLINT,
    param_ptr: usize,
    buf_len: SQLLEN,
    ind_ptr: usize,
}

#[derive(Clone, Debug)]
enum CellVal {
    Null,
    Int(i64),
    Float(f64),
    Text(String),
    Blob(Vec<u8>),
}

#[derive(Clone, Debug)]
struct ColMeta {
    name: String,
    sql_type: SQLSMALLINT,
    col_size: SQLULEN,
}

struct StmtHandle {
    dbc_id: usize,
    cursor_name: String,
    prepared_sql: Option<String>,
    cols: Vec<ColMeta>,
    rows: Vec<Vec<CellVal>>,
    row_cursor: isize, // -1 before first row
    row_count: SQLLEN,
    bound_cols: HashMap<u16, BoundCol>,
    bound_params: HashMap<u16, BoundParam>,
    attrs: HashMap<SQLINTEGER, usize>,
    diag: Vec<DiagRecord>,
}

struct DescHandle {
    #[allow(dead_code)]
    dbc_id: usize,
    diag: Vec<DiagRecord>,
}

enum OdbcHandle {
    Env(EnvHandle),
    Dbc(DbcHandle),
    Stmt(StmtHandle),
    Desc(DescHandle),
}

impl OdbcHandle {
    fn handle_type(&self) -> SQLSMALLINT {
        match self {
            OdbcHandle::Env(_) => SQL_HANDLE_ENV,
            OdbcHandle::Dbc(_) => SQL_HANDLE_DBC,
            OdbcHandle::Stmt(_) => SQL_HANDLE_STMT,
            OdbcHandle::Desc(_) => SQL_HANDLE_DESC,
        }
    }

    fn diag(&self) -> &[DiagRecord] {
        match self {
            OdbcHandle::Env(e) => &e.diag,
            OdbcHandle::Dbc(d) => &d.diag,
            OdbcHandle::Stmt(s) => &s.diag,
            OdbcHandle::Desc(d) => &d.diag,
        }
    }

    fn diag_mut(&mut self) -> &mut Vec<DiagRecord> {
        match self {
            OdbcHandle::Env(e) => &mut e.diag,
            OdbcHandle::Dbc(d) => &mut d.diag,
            OdbcHandle::Stmt(s) => &mut s.diag,
            OdbcHandle::Desc(d) => &mut d.diag,
        }
    }
}

struct OdbcState {
    next_id: usize,
    handles: HashMap<usize, OdbcHandle>,
}

impl OdbcState {
    fn new() -> Self {
        Self {
            next_id: 0x0DBC_0001,
            handles: HashMap::new(),
        }
    }

    fn alloc(&mut self, h: OdbcHandle) -> SQLHANDLE {
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1).max(1);
        self.handles.insert(id, h);
        id as SQLHANDLE
    }
}

fn odbc_state() -> &'static Mutex<OdbcState> {
    static STATE: OnceLock<Mutex<OdbcState>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(OdbcState::new()))
}

// ---------------------------------------------------------------------------
// String / buffer unaligned helpers
// ---------------------------------------------------------------------------

unsafe fn read_sql_str_a(p: *const u8, len: SQLINTEGER) -> String {
    if p.is_null() {
        return String::new();
    }
    if len == SQL_NTS || len < 0 {
        String::from_utf8_lossy(&read_ansi_bytes_z(p, 1024 * 1024)).into_owned()
    } else {
        let n = (len as usize).min(1024 * 1024);
        let mut bytes = Vec::with_capacity(n);
        for i in 0..n {
            bytes.push(std::ptr::read_unaligned(p.add(i)));
        }
        String::from_utf8_lossy(&bytes).into_owned()
    }
}

unsafe fn read_sql_str_w(p: *const u16, len: SQLINTEGER) -> String {
    if p.is_null() {
        return String::new();
    }
    if len == SQL_NTS || len < 0 {
        String::from_utf16_lossy(&read_wide_units_z(p, 1024 * 1024))
    } else {
        let n = (len as usize).min(1024 * 1024);
        let mut units = Vec::with_capacity(n);
        for i in 0..n {
            units.push(std::ptr::read_unaligned(p.add(i)));
        }
        String::from_utf16_lossy(&units)
    }
}

/// Write ANSI string into ODBC buffer (`cap` bytes including NUL).
/// Returns `(truncated, full_byte_len_excl_nul)`.
unsafe fn write_sql_str_a(s: &str, buf: *mut u8, cap: i32) -> (bool, usize) {
    let b = s.as_bytes();
    if buf.is_null() || cap <= 0 {
        return (true, b.len());
    }
    let cap_u = cap as usize;
    let truncated = b.len() >= cap_u;
    let n = b.len().min(cap_u - 1);
    if n > 0 {
        std::ptr::copy_nonoverlapping(b.as_ptr(), buf, n);
    }
    std::ptr::write_unaligned(buf.add(n), 0u8);
    (truncated, b.len())
}

/// Write UTF-16 string into ODBC buffer (`cap_chars` UTF-16 units including NUL).
/// Returns `(truncated, full_char_len_excl_nul)`.
unsafe fn write_sql_str_w(s: &str, buf: *mut u16, cap_chars: i32) -> (bool, usize) {
    let units: Vec<u16> = s.encode_utf16().collect();
    if buf.is_null() || cap_chars <= 0 {
        return (true, units.len());
    }
    let cap_u = cap_chars as usize;
    let truncated = units.len() >= cap_u;
    let n = units.len().min(cap_u - 1);
    for (i, &u) in units[..n].iter().enumerate() {
        std::ptr::write_unaligned(buf.add(i), u);
    }
    std::ptr::write_unaligned(buf.add(n), 0u16);
    (truncated, units.len())
}

fn parse_conn_string(s: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for part in s.split(';') {
        let p = part.trim();
        if p.is_empty() {
            continue;
        }
        if let Some((k, v)) = p.split_once('=') {
            let key = k.trim().to_ascii_uppercase();
            let val = v.trim().trim_matches('{').trim_matches('}').to_string();
            map.insert(key, val);
        }
    }
    map
}

fn is_sqlite_driver(name: &str) -> bool {
    let low = name.to_ascii_lowercase();
    low.contains("sqlite")
}

// ---------------------------------------------------------------------------
// Handle allocation & deallocation
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn SQLAllocHandle(
    handle_type: SQLSMALLINT,
    input_handle: SQLHANDLE,
    output_handle: *mut SQLHANDLE,
) -> SQLRETURN {
    if output_handle.is_null() {
        return SQL_ERROR;
    }
    std::ptr::write_unaligned(output_handle, std::ptr::null_mut());
    let mut st = odbc_state().lock().unwrap_or_else(|e| e.into_inner());
    match handle_type {
        SQL_HANDLE_ENV => {
            if !input_handle.is_null() {
                return SQL_INVALID_HANDLE;
            }
            let h = st.alloc(OdbcHandle::Env(EnvHandle {
                odbc_version: 0,
                connection_pooling: 0,
                cp_match: 0,
                output_nts: 1,
                driver_enum_idx: 0,
                dsn_enum_idx: 0,
                diag: Vec::new(),
            }));
            std::ptr::write_unaligned(output_handle, h);
            SQL_SUCCESS
        }
        SQL_HANDLE_DBC => {
            let env_id = input_handle as usize;
            let Some(OdbcHandle::Env(env)) = st.handles.get_mut(&env_id) else {
                return SQL_INVALID_HANDLE;
            };
            env.diag.clear();
            let h = st.alloc(OdbcHandle::Dbc(DbcHandle {
                env_id,
                connected: false,
                autocommit: true,
                login_timeout: 15,
                access_mode: 0,
                conn_str: String::new(),
                driver_name: String::new(),
                sqlite_db: 0,
                diag: Vec::new(),
            }));
            std::ptr::write_unaligned(output_handle, h);
            SQL_SUCCESS
        }
        SQL_HANDLE_STMT => {
            let dbc_id = input_handle as usize;
            let Some(OdbcHandle::Dbc(dbc)) = st.handles.get_mut(&dbc_id) else {
                return SQL_INVALID_HANDLE;
            };
            dbc.diag.clear();
            let h = st.alloc(OdbcHandle::Stmt(StmtHandle {
                dbc_id,
                cursor_name: String::new(),
                prepared_sql: None,
                cols: Vec::new(),
                rows: Vec::new(),
                row_cursor: -1,
                row_count: -1,
                bound_cols: HashMap::new(),
                bound_params: HashMap::new(),
                attrs: HashMap::new(),
                diag: Vec::new(),
            }));
            std::ptr::write_unaligned(output_handle, h);
            SQL_SUCCESS
        }
        SQL_HANDLE_DESC => {
            let dbc_id = input_handle as usize;
            let Some(OdbcHandle::Dbc(dbc)) = st.handles.get_mut(&dbc_id) else {
                return SQL_INVALID_HANDLE;
            };
            dbc.diag.clear();
            let h = st.alloc(OdbcHandle::Desc(DescHandle {
                dbc_id,
                diag: Vec::new(),
            }));
            std::ptr::write_unaligned(output_handle, h);
            SQL_SUCCESS
        }
        _ => SQL_ERROR,
    }
}

pub unsafe extern "win64" fn SQLAllocHandleStd(
    handle_type: SQLSMALLINT,
    input_handle: SQLHANDLE,
    output_handle: *mut SQLHANDLE,
) -> SQLRETURN {
    let rc = SQLAllocHandle(handle_type, input_handle, output_handle);
    if rc == SQL_SUCCESS && handle_type == SQL_HANDLE_ENV && !output_handle.is_null() {
        let env = std::ptr::read_unaligned(output_handle);
        let _ = SQLSetEnvAttr(env, SQL_ATTR_ODBC_VERSION, SQL_OV_ODBC3 as SQLPOINTER, 0);
    }
    rc
}

pub unsafe extern "win64" fn SQLFreeHandle(
    handle_type: SQLSMALLINT,
    handle: SQLHANDLE,
) -> SQLRETURN {
    let id = handle as usize;
    let mut st = odbc_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(existing_type) = st.handles.get(&id).map(|h| h.handle_type()) else {
        return SQL_INVALID_HANDLE;
    };
    if existing_type != handle_type {
        return SQL_INVALID_HANDLE;
    }
    if handle_type == SQL_HANDLE_ENV {
        let has_children = st
            .handles
            .values()
            .any(|h| matches!(h, OdbcHandle::Dbc(d) if d.env_id == id));
        if has_children {
            if let Some(OdbcHandle::Env(e)) = st.handles.get_mut(&id) {
                e.diag.clear();
                e.diag.push(DiagRecord::new(
                    "HY010",
                    0,
                    "Function sequence error: open connection handles exist",
                ));
            }
            return SQL_ERROR;
        }
    }
    let removed = st.handles.remove(&id);
    if let Some(OdbcHandle::Dbc(dbc)) = removed {
        st.handles
            .retain(|_, v| !matches!(v, OdbcHandle::Stmt(s) if s.dbc_id == id));
        drop(st);
        if dbc.sqlite_db != 0 {
            winsqlite3::sqlite3_close(dbc.sqlite_db as *mut c_void);
        }
    }
    SQL_SUCCESS
}

pub unsafe extern "win64" fn SQLAllocEnv(phenv: *mut SQLHANDLE) -> SQLRETURN {
    SQLAllocHandleStd(SQL_HANDLE_ENV, std::ptr::null_mut(), phenv)
}

pub unsafe extern "win64" fn SQLFreeEnv(henv: SQLHANDLE) -> SQLRETURN {
    SQLFreeHandle(SQL_HANDLE_ENV, henv)
}

pub unsafe extern "win64" fn SQLAllocConnect(
    henv: SQLHANDLE,
    phdbc: *mut SQLHANDLE,
) -> SQLRETURN {
    SQLAllocHandle(SQL_HANDLE_DBC, henv, phdbc)
}

pub unsafe extern "win64" fn SQLFreeConnect(hdbc: SQLHANDLE) -> SQLRETURN {
    SQLFreeHandle(SQL_HANDLE_DBC, hdbc)
}

pub unsafe extern "win64" fn SQLAllocStmt(hdbc: SQLHANDLE, phstmt: *mut SQLHANDLE) -> SQLRETURN {
    SQLAllocHandle(SQL_HANDLE_STMT, hdbc, phstmt)
}

pub unsafe extern "win64" fn SQLFreeStmt(
    hstmt: SQLHANDLE,
    option: SQLUSMALLINT,
) -> SQLRETURN {
    match option {
        SQL_DROP => SQLFreeHandle(SQL_HANDLE_STMT, hstmt),
        SQL_CLOSE => SQLCloseCursor(hstmt),
        SQL_UNBIND => {
            let mut st = odbc_state().lock().unwrap_or_else(|e| e.into_inner());
            let Some(OdbcHandle::Stmt(s)) = st.handles.get_mut(&(hstmt as usize)) else {
                return SQL_INVALID_HANDLE;
            };
            s.bound_cols.clear();
            SQL_SUCCESS
        }
        SQL_RESET_PARAMS => {
            let mut st = odbc_state().lock().unwrap_or_else(|e| e.into_inner());
            let Some(OdbcHandle::Stmt(s)) = st.handles.get_mut(&(hstmt as usize)) else {
                return SQL_INVALID_HANDLE;
            };
            s.bound_params.clear();
            SQL_SUCCESS
        }
        _ => SQL_ERROR,
    }
}

// ---------------------------------------------------------------------------
// Environment, Connection, and Statement Attributes
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn SQLSetEnvAttr(
    henv: SQLHANDLE,
    attribute: SQLINTEGER,
    value: SQLPOINTER,
    _str_len: SQLINTEGER,
) -> SQLRETURN {
    let mut st = odbc_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(OdbcHandle::Env(env)) = st.handles.get_mut(&(henv as usize)) else {
        return SQL_INVALID_HANDLE;
    };
    env.diag.clear();
    let v = value as usize;
    match attribute {
        SQL_ATTR_ODBC_VERSION => {
            if matches!(v, SQL_OV_ODBC2 | SQL_OV_ODBC3 | SQL_OV_ODBC3_80) {
                env.odbc_version = v;
                SQL_SUCCESS
            } else {
                env.diag.push(DiagRecord::new("HY024", 0, "Invalid ODBC version attribute"));
                SQL_ERROR
            }
        }
        SQL_ATTR_CONNECTION_POOLING => {
            env.connection_pooling = v;
            SQL_SUCCESS
        }
        SQL_ATTR_CP_MATCH => {
            env.cp_match = v;
            SQL_SUCCESS
        }
        SQL_ATTR_OUTPUT_NTS => {
            env.output_nts = v;
            SQL_SUCCESS
        }
        _ => {
            env.diag.push(DiagRecord::new("HY092", 0, "Invalid environment attribute"));
            SQL_ERROR
        }
    }
}

pub unsafe extern "win64" fn SQLGetEnvAttr(
    henv: SQLHANDLE,
    attribute: SQLINTEGER,
    value: SQLPOINTER,
    _buf_len: SQLINTEGER,
    str_len_ptr: *mut SQLINTEGER,
) -> SQLRETURN {
    let mut st = odbc_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(OdbcHandle::Env(env)) = st.handles.get_mut(&(henv as usize)) else {
        return SQL_INVALID_HANDLE;
    };
    env.diag.clear();
    let val = match attribute {
        SQL_ATTR_ODBC_VERSION => env.odbc_version,
        SQL_ATTR_CONNECTION_POOLING => env.connection_pooling,
        SQL_ATTR_CP_MATCH => env.cp_match,
        SQL_ATTR_OUTPUT_NTS => env.output_nts,
        _ => {
            env.diag.push(DiagRecord::new("HY092", 0, "Invalid environment attribute"));
            return SQL_ERROR;
        }
    };
    if !value.is_null() {
        std::ptr::write_unaligned(value as *mut u32, val as u32);
    }
    if !str_len_ptr.is_null() {
        std::ptr::write_unaligned(str_len_ptr, 4);
    }
    SQL_SUCCESS
}

pub unsafe extern "win64" fn SQLSetConnectAttr(
    hdbc: SQLHANDLE,
    attribute: SQLINTEGER,
    value: SQLPOINTER,
    _str_len: SQLINTEGER,
) -> SQLRETURN {
    let mut st = odbc_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(OdbcHandle::Dbc(dbc)) = st.handles.get_mut(&(hdbc as usize)) else {
        return SQL_INVALID_HANDLE;
    };
    dbc.diag.clear();
    let v = value as usize;
    match attribute {
        SQL_ATTR_AUTOCOMMIT => dbc.autocommit = v != 0,
        SQL_ATTR_LOGIN_TIMEOUT => dbc.login_timeout = v,
        SQL_ATTR_ACCESS_MODE => dbc.access_mode = v,
        _ => {}
    }
    SQL_SUCCESS
}

pub unsafe extern "win64" fn SQLSetConnectAttrA(
    hdbc: SQLHANDLE,
    attribute: SQLINTEGER,
    value: SQLPOINTER,
    str_len: SQLINTEGER,
) -> SQLRETURN {
    SQLSetConnectAttr(hdbc, attribute, value, str_len)
}

pub unsafe extern "win64" fn SQLSetConnectAttrW(
    hdbc: SQLHANDLE,
    attribute: SQLINTEGER,
    value: SQLPOINTER,
    str_len: SQLINTEGER,
) -> SQLRETURN {
    SQLSetConnectAttr(hdbc, attribute, value, str_len)
}

pub unsafe extern "win64" fn SQLGetConnectAttr(
    hdbc: SQLHANDLE,
    attribute: SQLINTEGER,
    value: SQLPOINTER,
    _buf_len: SQLINTEGER,
    str_len_ptr: *mut SQLINTEGER,
) -> SQLRETURN {
    let mut st = odbc_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(OdbcHandle::Dbc(dbc)) = st.handles.get_mut(&(hdbc as usize)) else {
        return SQL_INVALID_HANDLE;
    };
    dbc.diag.clear();
    let out: u32 = match attribute {
        SQL_ATTR_AUTOCOMMIT => u32::from(dbc.autocommit),
        SQL_ATTR_LOGIN_TIMEOUT => dbc.login_timeout as u32,
        SQL_ATTR_ACCESS_MODE => dbc.access_mode as u32,
        SQL_ATTR_CONNECTION_DEAD => u32::from(!dbc.connected),
        _ => 0,
    };
    if !value.is_null() {
        std::ptr::write_unaligned(value as *mut u32, out);
    }
    if !str_len_ptr.is_null() {
        std::ptr::write_unaligned(str_len_ptr, 4);
    }
    SQL_SUCCESS
}

pub unsafe extern "win64" fn SQLGetConnectAttrA(
    hdbc: SQLHANDLE,
    attribute: SQLINTEGER,
    value: SQLPOINTER,
    buf_len: SQLINTEGER,
    str_len_ptr: *mut SQLINTEGER,
) -> SQLRETURN {
    SQLGetConnectAttr(hdbc, attribute, value, buf_len, str_len_ptr)
}

pub unsafe extern "win64" fn SQLGetConnectAttrW(
    hdbc: SQLHANDLE,
    attribute: SQLINTEGER,
    value: SQLPOINTER,
    buf_len: SQLINTEGER,
    str_len_ptr: *mut SQLINTEGER,
) -> SQLRETURN {
    SQLGetConnectAttr(hdbc, attribute, value, buf_len, str_len_ptr)
}

pub unsafe extern "win64" fn SQLSetStmtAttr(
    hstmt: SQLHANDLE,
    attribute: SQLINTEGER,
    value: SQLPOINTER,
    _str_len: SQLINTEGER,
) -> SQLRETURN {
    let mut st = odbc_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(OdbcHandle::Stmt(stmt)) = st.handles.get_mut(&(hstmt as usize)) else {
        return SQL_INVALID_HANDLE;
    };
    stmt.diag.clear();
    stmt.attrs.insert(attribute, value as usize);
    SQL_SUCCESS
}

pub unsafe extern "win64" fn SQLSetStmtAttrA(
    hstmt: SQLHANDLE,
    attribute: SQLINTEGER,
    value: SQLPOINTER,
    str_len: SQLINTEGER,
) -> SQLRETURN {
    SQLSetStmtAttr(hstmt, attribute, value, str_len)
}

pub unsafe extern "win64" fn SQLSetStmtAttrW(
    hstmt: SQLHANDLE,
    attribute: SQLINTEGER,
    value: SQLPOINTER,
    str_len: SQLINTEGER,
) -> SQLRETURN {
    SQLSetStmtAttr(hstmt, attribute, value, str_len)
}

pub unsafe extern "win64" fn SQLGetStmtAttr(
    hstmt: SQLHANDLE,
    attribute: SQLINTEGER,
    value: SQLPOINTER,
    _buf_len: SQLINTEGER,
    str_len_ptr: *mut SQLINTEGER,
) -> SQLRETURN {
    let mut st = odbc_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(OdbcHandle::Stmt(stmt)) = st.handles.get_mut(&(hstmt as usize)) else {
        return SQL_INVALID_HANDLE;
    };
    stmt.diag.clear();
    let v = stmt.attrs.get(&attribute).copied().unwrap_or(0);
    if !value.is_null() {
        std::ptr::write_unaligned(value as *mut usize, v);
    }
    if !str_len_ptr.is_null() {
        std::ptr::write_unaligned(str_len_ptr, std::mem::size_of::<usize>() as SQLINTEGER);
    }
    SQL_SUCCESS
}

pub unsafe extern "win64" fn SQLGetStmtAttrA(
    hstmt: SQLHANDLE,
    attribute: SQLINTEGER,
    value: SQLPOINTER,
    buf_len: SQLINTEGER,
    str_len_ptr: *mut SQLINTEGER,
) -> SQLRETURN {
    SQLGetStmtAttr(hstmt, attribute, value, buf_len, str_len_ptr)
}

pub unsafe extern "win64" fn SQLGetStmtAttrW(
    hstmt: SQLHANDLE,
    attribute: SQLINTEGER,
    value: SQLPOINTER,
    buf_len: SQLINTEGER,
    str_len_ptr: *mut SQLINTEGER,
) -> SQLRETURN {
    SQLGetStmtAttr(hstmt, attribute, value, buf_len, str_len_ptr)
}

// ---------------------------------------------------------------------------
// Drivers & Data Sources enumeration
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn SQLDrivers(
    henv: SQLHANDLE,
    direction: SQLUSMALLINT,
    driver_desc: *mut u8,
    buf_len1: SQLSMALLINT,
    desc_len_ptr: *mut SQLSMALLINT,
    driver_attrs: *mut u8,
    buf_len2: SQLSMALLINT,
    attrs_len_ptr: *mut SQLSMALLINT,
) -> SQLRETURN {
    let drivers = odbccp32::list_installed_drivers();
    let mut st = odbc_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(OdbcHandle::Env(env)) = st.handles.get_mut(&(henv as usize)) else {
        return SQL_INVALID_HANDLE;
    };
    env.diag.clear();
    if matches!(direction, SQL_FETCH_FIRST | SQL_FETCH_FIRST_USER | SQL_FETCH_FIRST_SYSTEM) {
        env.driver_enum_idx = 0;
    } else if direction != SQL_FETCH_NEXT {
        return SQL_ERROR;
    }
    let idx = env.driver_enum_idx;
    if idx >= drivers.len() {
        return SQL_NO_DATA;
    }
    env.driver_enum_idx += 1;
    drop(st);

    let (desc, attrs) = &drivers[idx];
    let (t1, l1) = write_sql_str_a(desc, driver_desc, buf_len1 as i32);
    if !desc_len_ptr.is_null() {
        std::ptr::write_unaligned(desc_len_ptr, l1 as SQLSMALLINT);
    }
    let (t2, l2) = write_sql_str_a(attrs, driver_attrs, buf_len2 as i32);
    if !attrs_len_ptr.is_null() {
        std::ptr::write_unaligned(attrs_len_ptr, l2 as SQLSMALLINT);
    }
    if (t1 && !driver_desc.is_null()) || (t2 && !driver_attrs.is_null()) {
        SQL_SUCCESS_WITH_INFO
    } else {
        SQL_SUCCESS
    }
}

pub unsafe extern "win64" fn SQLDriversA(
    henv: SQLHANDLE,
    direction: SQLUSMALLINT,
    driver_desc: *mut u8,
    buf_len1: SQLSMALLINT,
    desc_len_ptr: *mut SQLSMALLINT,
    driver_attrs: *mut u8,
    buf_len2: SQLSMALLINT,
    attrs_len_ptr: *mut SQLSMALLINT,
) -> SQLRETURN {
    SQLDrivers(
        henv,
        direction,
        driver_desc,
        buf_len1,
        desc_len_ptr,
        driver_attrs,
        buf_len2,
        attrs_len_ptr,
    )
}

pub unsafe extern "win64" fn SQLDriversW(
    henv: SQLHANDLE,
    direction: SQLUSMALLINT,
    driver_desc: *mut u16,
    buf_len1: SQLSMALLINT,
    desc_len_ptr: *mut SQLSMALLINT,
    driver_attrs: *mut u16,
    buf_len2: SQLSMALLINT,
    attrs_len_ptr: *mut SQLSMALLINT,
) -> SQLRETURN {
    let drivers = odbccp32::list_installed_drivers();
    let mut st = odbc_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(OdbcHandle::Env(env)) = st.handles.get_mut(&(henv as usize)) else {
        return SQL_INVALID_HANDLE;
    };
    env.diag.clear();
    if matches!(direction, SQL_FETCH_FIRST | SQL_FETCH_FIRST_USER | SQL_FETCH_FIRST_SYSTEM) {
        env.driver_enum_idx = 0;
    } else if direction != SQL_FETCH_NEXT {
        return SQL_ERROR;
    }
    let idx = env.driver_enum_idx;
    if idx >= drivers.len() {
        return SQL_NO_DATA;
    }
    env.driver_enum_idx += 1;
    drop(st);

    let (desc, attrs) = &drivers[idx];
    let (t1, l1) = write_sql_str_w(desc, driver_desc, buf_len1 as i32);
    if !desc_len_ptr.is_null() {
        std::ptr::write_unaligned(desc_len_ptr, l1 as SQLSMALLINT);
    }
    let (t2, l2) = write_sql_str_w(attrs, driver_attrs, buf_len2 as i32);
    if !attrs_len_ptr.is_null() {
        std::ptr::write_unaligned(attrs_len_ptr, l2 as SQLSMALLINT);
    }
    if (t1 && !driver_desc.is_null()) || (t2 && !driver_attrs.is_null()) {
        SQL_SUCCESS_WITH_INFO
    } else {
        SQL_SUCCESS
    }
}

pub unsafe extern "win64" fn SQLDataSources(
    henv: SQLHANDLE,
    direction: SQLUSMALLINT,
    server_name: *mut u8,
    buf_len1: SQLSMALLINT,
    name_len1_ptr: *mut SQLSMALLINT,
    description: *mut u8,
    buf_len2: SQLSMALLINT,
    name_len2_ptr: *mut SQLSMALLINT,
) -> SQLRETURN {
    let dsns = odbccp32::list_data_sources();
    let mut st = odbc_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(OdbcHandle::Env(env)) = st.handles.get_mut(&(henv as usize)) else {
        return SQL_INVALID_HANDLE;
    };
    env.diag.clear();
    if matches!(direction, SQL_FETCH_FIRST | SQL_FETCH_FIRST_USER | SQL_FETCH_FIRST_SYSTEM) {
        env.dsn_enum_idx = 0;
    } else if direction != SQL_FETCH_NEXT {
        return SQL_ERROR;
    }
    let idx = env.dsn_enum_idx;
    if idx >= dsns.len() {
        return SQL_NO_DATA;
    }
    env.dsn_enum_idx += 1;
    drop(st);

    let (name, drv) = &dsns[idx];
    let (t1, l1) = write_sql_str_a(name, server_name, buf_len1 as i32);
    if !name_len1_ptr.is_null() {
        std::ptr::write_unaligned(name_len1_ptr, l1 as SQLSMALLINT);
    }
    let (t2, l2) = write_sql_str_a(drv, description, buf_len2 as i32);
    if !name_len2_ptr.is_null() {
        std::ptr::write_unaligned(name_len2_ptr, l2 as SQLSMALLINT);
    }
    if (t1 && !server_name.is_null()) || (t2 && !description.is_null()) {
        SQL_SUCCESS_WITH_INFO
    } else {
        SQL_SUCCESS
    }
}

pub unsafe extern "win64" fn SQLDataSourcesA(
    henv: SQLHANDLE,
    direction: SQLUSMALLINT,
    server_name: *mut u8,
    buf_len1: SQLSMALLINT,
    name_len1_ptr: *mut SQLSMALLINT,
    description: *mut u8,
    buf_len2: SQLSMALLINT,
    name_len2_ptr: *mut SQLSMALLINT,
) -> SQLRETURN {
    SQLDataSources(
        henv,
        direction,
        server_name,
        buf_len1,
        name_len1_ptr,
        description,
        buf_len2,
        name_len2_ptr,
    )
}

pub unsafe extern "win64" fn SQLDataSourcesW(
    henv: SQLHANDLE,
    direction: SQLUSMALLINT,
    server_name: *mut u16,
    buf_len1: SQLSMALLINT,
    name_len1_ptr: *mut SQLSMALLINT,
    description: *mut u16,
    buf_len2: SQLSMALLINT,
    name_len2_ptr: *mut SQLSMALLINT,
) -> SQLRETURN {
    let dsns = odbccp32::list_data_sources();
    let mut st = odbc_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(OdbcHandle::Env(env)) = st.handles.get_mut(&(henv as usize)) else {
        return SQL_INVALID_HANDLE;
    };
    env.diag.clear();
    if matches!(direction, SQL_FETCH_FIRST | SQL_FETCH_FIRST_USER | SQL_FETCH_FIRST_SYSTEM) {
        env.dsn_enum_idx = 0;
    } else if direction != SQL_FETCH_NEXT {
        return SQL_ERROR;
    }
    let idx = env.dsn_enum_idx;
    if idx >= dsns.len() {
        return SQL_NO_DATA;
    }
    env.dsn_enum_idx += 1;
    drop(st);

    let (name, drv) = &dsns[idx];
    let (t1, l1) = write_sql_str_w(name, server_name, buf_len1 as i32);
    if !name_len1_ptr.is_null() {
        std::ptr::write_unaligned(name_len1_ptr, l1 as SQLSMALLINT);
    }
    let (t2, l2) = write_sql_str_w(drv, description, buf_len2 as i32);
    if !name_len2_ptr.is_null() {
        std::ptr::write_unaligned(name_len2_ptr, l2 as SQLSMALLINT);
    }
    if (t1 && !server_name.is_null()) || (t2 && !description.is_null()) {
        SQL_SUCCESS_WITH_INFO
    } else {
        SQL_SUCCESS
    }
}

// ---------------------------------------------------------------------------
// Diagnostics (`SQLGetDiagRec*`, `SQLGetDiagField*`, `SQLError*`)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn SQLGetDiagRec(
    handle_type: SQLSMALLINT,
    handle: SQLHANDLE,
    rec_number: SQLSMALLINT,
    sqlstate: *mut u8,
    native_error_ptr: *mut SQLINTEGER,
    message_text: *mut u8,
    buf_len: SQLSMALLINT,
    text_len_ptr: *mut SQLSMALLINT,
) -> SQLRETURN {
    if rec_number < 1 {
        return SQL_ERROR;
    }
    let st = odbc_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(obj) = st.handles.get(&(handle as usize)) else {
        return SQL_INVALID_HANDLE;
    };
    if obj.handle_type() != handle_type {
        return SQL_INVALID_HANDLE;
    }
    let Some(rec) = obj.diag().get((rec_number - 1) as usize).cloned() else {
        return SQL_NO_DATA;
    };
    drop(st);

    if !sqlstate.is_null() {
        std::ptr::copy_nonoverlapping(rec.sqlstate.as_ptr(), sqlstate, 5);
        std::ptr::write_unaligned(sqlstate.add(5), 0u8);
    }
    if !native_error_ptr.is_null() {
        std::ptr::write_unaligned(native_error_ptr, rec.native_error);
    }
    let (trunc, full_len) = write_sql_str_a(&rec.message, message_text, buf_len as i32);
    if !text_len_ptr.is_null() {
        std::ptr::write_unaligned(text_len_ptr, full_len as SQLSMALLINT);
    }
    if trunc && !message_text.is_null() {
        SQL_SUCCESS_WITH_INFO
    } else {
        SQL_SUCCESS
    }
}

pub unsafe extern "win64" fn SQLGetDiagRecA(
    handle_type: SQLSMALLINT,
    handle: SQLHANDLE,
    rec_number: SQLSMALLINT,
    sqlstate: *mut u8,
    native_error_ptr: *mut SQLINTEGER,
    message_text: *mut u8,
    buf_len: SQLSMALLINT,
    text_len_ptr: *mut SQLSMALLINT,
) -> SQLRETURN {
    SQLGetDiagRec(
        handle_type,
        handle,
        rec_number,
        sqlstate,
        native_error_ptr,
        message_text,
        buf_len,
        text_len_ptr,
    )
}

pub unsafe extern "win64" fn SQLGetDiagRecW(
    handle_type: SQLSMALLINT,
    handle: SQLHANDLE,
    rec_number: SQLSMALLINT,
    sqlstate: *mut u16,
    native_error_ptr: *mut SQLINTEGER,
    message_text: *mut u16,
    buf_len: SQLSMALLINT,
    text_len_ptr: *mut SQLSMALLINT,
) -> SQLRETURN {
    if rec_number < 1 {
        return SQL_ERROR;
    }
    let st = odbc_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(obj) = st.handles.get(&(handle as usize)) else {
        return SQL_INVALID_HANDLE;
    };
    if obj.handle_type() != handle_type {
        return SQL_INVALID_HANDLE;
    }
    let Some(rec) = obj.diag().get((rec_number - 1) as usize).cloned() else {
        return SQL_NO_DATA;
    };
    drop(st);

    if !sqlstate.is_null() {
        for (i, &b) in rec.sqlstate.iter().enumerate() {
            std::ptr::write_unaligned(sqlstate.add(i), b as u16);
        }
        std::ptr::write_unaligned(sqlstate.add(5), 0u16);
    }
    if !native_error_ptr.is_null() {
        std::ptr::write_unaligned(native_error_ptr, rec.native_error);
    }
    let (trunc, full_len) = write_sql_str_w(&rec.message, message_text, buf_len as i32);
    if !text_len_ptr.is_null() {
        std::ptr::write_unaligned(text_len_ptr, full_len as SQLSMALLINT);
    }
    if trunc && !message_text.is_null() {
        SQL_SUCCESS_WITH_INFO
    } else {
        SQL_SUCCESS
    }
}

pub unsafe extern "win64" fn SQLGetDiagField(
    handle_type: SQLSMALLINT,
    handle: SQLHANDLE,
    rec_number: SQLSMALLINT,
    diag_id: SQLSMALLINT,
    diag_info_ptr: SQLPOINTER,
    buf_len: SQLSMALLINT,
    str_len_ptr: *mut SQLSMALLINT,
) -> SQLRETURN {
    let st = odbc_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(obj) = st.handles.get(&(handle as usize)) else {
        return SQL_INVALID_HANDLE;
    };
    if obj.handle_type() != handle_type {
        return SQL_INVALID_HANDLE;
    }
    match diag_id {
        SQL_DIAG_NUMBER => {
            if !diag_info_ptr.is_null() {
                std::ptr::write_unaligned(diag_info_ptr as *mut SQLINTEGER, obj.diag().len() as i32);
            }
            SQL_SUCCESS
        }
        SQL_DIAG_RETURNCODE => {
            if !diag_info_ptr.is_null() {
                let rc = if obj.diag().is_empty() { SQL_SUCCESS } else { SQL_ERROR };
                std::ptr::write_unaligned(diag_info_ptr as *mut SQLRETURN, rc);
            }
            SQL_SUCCESS
        }
        SQL_DIAG_ROW_COUNT => {
            let rc = match obj {
                OdbcHandle::Stmt(s) => s.row_count,
                _ => 0,
            };
            if !diag_info_ptr.is_null() {
                std::ptr::write_unaligned(diag_info_ptr as *mut SQLLEN, rc);
            }
            SQL_SUCCESS
        }
        SQL_DIAG_SQLSTATE | SQL_DIAG_NATIVE | SQL_DIAG_MESSAGE_TEXT => {
            if rec_number < 1 {
                return SQL_ERROR;
            }
            let Some(rec) = obj.diag().get((rec_number - 1) as usize).cloned() else {
                return SQL_NO_DATA;
            };
            drop(st);
            match diag_id {
                SQL_DIAG_NATIVE => {
                    if !diag_info_ptr.is_null() {
                        std::ptr::write_unaligned(diag_info_ptr as *mut SQLINTEGER, rec.native_error);
                    }
                    SQL_SUCCESS
                }
                SQL_DIAG_SQLSTATE => {
                    let s = std::str::from_utf8(&rec.sqlstate).unwrap_or("HY000");
                    let (_, n) = write_sql_str_a(s, diag_info_ptr as *mut u8, buf_len as i32);
                    if !str_len_ptr.is_null() {
                        std::ptr::write_unaligned(str_len_ptr, n as SQLSMALLINT);
                    }
                    SQL_SUCCESS
                }
                _ => {
                    let (_, n) =
                        write_sql_str_a(&rec.message, diag_info_ptr as *mut u8, buf_len as i32);
                    if !str_len_ptr.is_null() {
                        std::ptr::write_unaligned(str_len_ptr, n as SQLSMALLINT);
                    }
                    SQL_SUCCESS
                }
            }
        }
        _ => SQL_ERROR,
    }
}

pub unsafe extern "win64" fn SQLGetDiagFieldA(
    handle_type: SQLSMALLINT,
    handle: SQLHANDLE,
    rec_number: SQLSMALLINT,
    diag_id: SQLSMALLINT,
    diag_info_ptr: SQLPOINTER,
    buf_len: SQLSMALLINT,
    str_len_ptr: *mut SQLSMALLINT,
) -> SQLRETURN {
    SQLGetDiagField(
        handle_type,
        handle,
        rec_number,
        diag_id,
        diag_info_ptr,
        buf_len,
        str_len_ptr,
    )
}

pub unsafe extern "win64" fn SQLGetDiagFieldW(
    handle_type: SQLSMALLINT,
    handle: SQLHANDLE,
    rec_number: SQLSMALLINT,
    diag_id: SQLSMALLINT,
    diag_info_ptr: SQLPOINTER,
    buf_len: SQLSMALLINT,
    str_len_ptr: *mut SQLSMALLINT,
) -> SQLRETURN {
    if matches!(diag_id, SQL_DIAG_SQLSTATE | SQL_DIAG_MESSAGE_TEXT) {
        if rec_number < 1 {
            return SQL_ERROR;
        }
        let st = odbc_state().lock().unwrap_or_else(|e| e.into_inner());
        let Some(obj) = st.handles.get(&(handle as usize)) else {
            return SQL_INVALID_HANDLE;
        };
        if obj.handle_type() != handle_type {
            return SQL_INVALID_HANDLE;
        }
        let Some(rec) = obj.diag().get((rec_number - 1) as usize).cloned() else {
            return SQL_NO_DATA;
        };
        drop(st);
        let text = if diag_id == SQL_DIAG_SQLSTATE {
            std::str::from_utf8(&rec.sqlstate).unwrap_or("HY000").to_string()
        } else {
            rec.message
        };
        let (_, n) = write_sql_str_w(&text, diag_info_ptr as *mut u16, (buf_len / 2) as i32);
        if !str_len_ptr.is_null() {
            std::ptr::write_unaligned(str_len_ptr, (n * 2) as SQLSMALLINT);
        }
        return SQL_SUCCESS;
    }
    SQLGetDiagField(
        handle_type,
        handle,
        rec_number,
        diag_id,
        diag_info_ptr,
        buf_len,
        str_len_ptr,
    )
}

pub unsafe extern "win64" fn SQLError(
    henv: SQLHANDLE,
    hdbc: SQLHANDLE,
    hstmt: SQLHANDLE,
    sqlstate: *mut u8,
    native_error: *mut SQLINTEGER,
    message_text: *mut u8,
    buf_len: SQLSMALLINT,
    text_len_ptr: *mut SQLSMALLINT,
) -> SQLRETURN {
    let (ht, h) = if !hstmt.is_null() {
        (SQL_HANDLE_STMT, hstmt)
    } else if !hdbc.is_null() {
        (SQL_HANDLE_DBC, hdbc)
    } else {
        (SQL_HANDLE_ENV, henv)
    };
    let rc = SQLGetDiagRec(ht, h, 1, sqlstate, native_error, message_text, buf_len, text_len_ptr);
    if rc == SQL_SUCCESS || rc == SQL_SUCCESS_WITH_INFO {
        let mut st = odbc_state().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(obj) = st.handles.get_mut(&(h as usize)) {
            if !obj.diag().is_empty() {
                obj.diag_mut().remove(0);
            }
        }
    }
    rc
}

pub unsafe extern "win64" fn SQLErrorA(
    henv: SQLHANDLE,
    hdbc: SQLHANDLE,
    hstmt: SQLHANDLE,
    sqlstate: *mut u8,
    native_error: *mut SQLINTEGER,
    message_text: *mut u8,
    buf_len: SQLSMALLINT,
    text_len_ptr: *mut SQLSMALLINT,
) -> SQLRETURN {
    SQLError(henv, hdbc, hstmt, sqlstate, native_error, message_text, buf_len, text_len_ptr)
}

pub unsafe extern "win64" fn SQLErrorW(
    henv: SQLHANDLE,
    hdbc: SQLHANDLE,
    hstmt: SQLHANDLE,
    sqlstate: *mut u16,
    native_error: *mut SQLINTEGER,
    message_text: *mut u16,
    buf_len: SQLSMALLINT,
    text_len_ptr: *mut SQLSMALLINT,
) -> SQLRETURN {
    let (ht, h) = if !hstmt.is_null() {
        (SQL_HANDLE_STMT, hstmt)
    } else if !hdbc.is_null() {
        (SQL_HANDLE_DBC, hdbc)
    } else {
        (SQL_HANDLE_ENV, henv)
    };
    let rc = SQLGetDiagRecW(ht, h, 1, sqlstate, native_error, message_text, buf_len, text_len_ptr);
    if rc == SQL_SUCCESS || rc == SQL_SUCCESS_WITH_INFO {
        let mut st = odbc_state().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(obj) = st.handles.get_mut(&(h as usize)) {
            if !obj.diag().is_empty() {
                obj.diag_mut().remove(0);
            }
        }
    }
    rc
}

// ---------------------------------------------------------------------------
// Connection management (`SQLDriverConnect*`, `SQLConnect*`, `SQLDisconnect`)
// ---------------------------------------------------------------------------

unsafe fn connect_with_params(
    hdbc: SQLHANDLE,
    driver: Option<&str>,
    database: Option<&str>,
    full_conn_str: String,
) -> SQLRETURN {
    let Some(drv) = driver else {
        let mut st = odbc_state().lock().unwrap_or_else(|e| e.into_inner());
        let Some(OdbcHandle::Dbc(dbc)) = st.handles.get_mut(&(hdbc as usize)) else {
            return SQL_INVALID_HANDLE;
        };
        dbc.diag.clear();
        dbc.diag.push(DiagRecord::new(
            "IM002",
            0,
            "Data source name not found and no default driver specified",
        ));
        return SQL_ERROR;
    };

    if !is_sqlite_driver(drv) {
        let mut st = odbc_state().lock().unwrap_or_else(|e| e.into_inner());
        let Some(OdbcHandle::Dbc(dbc)) = st.handles.get_mut(&(hdbc as usize)) else {
            return SQL_INVALID_HANDLE;
        };
        dbc.diag.clear();
        dbc.diag.push(DiagRecord::new(
            "IM002",
            0,
            format!("ODBC driver '{drv}' is not installed"),
        ));
        return SQL_ERROR;
    }

    let db_path = database.unwrap_or(":memory:");
    let c_path = CString::new(db_path).unwrap_or_else(|_| CString::new(":memory:").unwrap());
    let mut raw_db: *mut c_void = std::ptr::null_mut();
    let rc = winsqlite3::sqlite3_open(c_path.as_ptr(), &mut raw_db);
    if rc != winsqlite3::SQLITE_OK || raw_db.is_null() {
        let err_msg = if !raw_db.is_null() {
            let p = winsqlite3::sqlite3_errmsg(raw_db);
            let s = if p.is_null() {
                "sqlite3_open failed".to_string()
            } else {
                CStr::from_ptr(p).to_string_lossy().into_owned()
            };
            winsqlite3::sqlite3_close(raw_db);
            s
        } else {
            "sqlite3_open failed".to_string()
        };
        let mut st = odbc_state().lock().unwrap_or_else(|e| e.into_inner());
        let Some(OdbcHandle::Dbc(dbc)) = st.handles.get_mut(&(hdbc as usize)) else {
            return SQL_INVALID_HANDLE;
        };
        dbc.diag.clear();
        dbc.diag.push(DiagRecord::new("08001", rc, err_msg));
        return SQL_ERROR;
    }

    let mut st = odbc_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(OdbcHandle::Dbc(dbc)) = st.handles.get_mut(&(hdbc as usize)) else {
        drop(st);
        winsqlite3::sqlite3_close(raw_db);
        return SQL_INVALID_HANDLE;
    };
    dbc.diag.clear();
    if dbc.sqlite_db != 0 {
        let old = dbc.sqlite_db;
        dbc.sqlite_db = raw_db as usize;
        dbc.connected = true;
        dbc.conn_str = full_conn_str;
        dbc.driver_name = drv.to_string();
        drop(st);
        winsqlite3::sqlite3_close(old as *mut c_void);
    } else {
        dbc.sqlite_db = raw_db as usize;
        dbc.connected = true;
        dbc.conn_str = full_conn_str;
        dbc.driver_name = drv.to_string();
    }
    SQL_SUCCESS
}

pub unsafe extern "win64" fn SQLDriverConnect(
    hdbc: SQLHANDLE,
    _hwnd: SQLHANDLE,
    in_conn_str: *const u8,
    str_len1: SQLSMALLINT,
    out_conn_str: *mut u8,
    buf_len: SQLSMALLINT,
    str_len2_ptr: *mut SQLSMALLINT,
    _driver_completion: SQLUSMALLINT,
) -> SQLRETURN {
    let conn = read_sql_str_a(in_conn_str, str_len1 as SQLINTEGER);
    let mut kv = parse_conn_string(&conn);
    if let Some(dsn) = kv.get("DSN").cloned() {
        if let Some(dsn_props) = odbccp32::lookup_dsn_props(&dsn) {
            for (k, v) in dsn_props {
                kv.entry(k.to_ascii_uppercase()).or_insert(v);
            }
        }
    }
    let drv = kv.get("DRIVER").cloned();
    let db = kv.get("DATABASE").or_else(|| kv.get("DBQ")).cloned();
    let rc = connect_with_params(hdbc, drv.as_deref(), db.as_deref(), conn.clone());
    if rc == SQL_SUCCESS {
        let (_, n) = write_sql_str_a(&conn, out_conn_str, buf_len as i32);
        if !str_len2_ptr.is_null() {
            std::ptr::write_unaligned(str_len2_ptr, n as SQLSMALLINT);
        }
    }
    rc
}

pub unsafe extern "win64" fn SQLDriverConnectA(
    hdbc: SQLHANDLE,
    hwnd: SQLHANDLE,
    in_conn_str: *const u8,
    str_len1: SQLSMALLINT,
    out_conn_str: *mut u8,
    buf_len: SQLSMALLINT,
    str_len2_ptr: *mut SQLSMALLINT,
    driver_completion: SQLUSMALLINT,
) -> SQLRETURN {
    SQLDriverConnect(
        hdbc,
        hwnd,
        in_conn_str,
        str_len1,
        out_conn_str,
        buf_len,
        str_len2_ptr,
        driver_completion,
    )
}

pub unsafe extern "win64" fn SQLDriverConnectW(
    hdbc: SQLHANDLE,
    _hwnd: SQLHANDLE,
    in_conn_str: *const u16,
    str_len1: SQLSMALLINT,
    out_conn_str: *mut u16,
    buf_len: SQLSMALLINT,
    str_len2_ptr: *mut SQLSMALLINT,
    _driver_completion: SQLUSMALLINT,
) -> SQLRETURN {
    let conn = read_sql_str_w(in_conn_str, str_len1 as SQLINTEGER);
    let mut kv = parse_conn_string(&conn);
    if let Some(dsn) = kv.get("DSN").cloned() {
        if let Some(dsn_props) = odbccp32::lookup_dsn_props(&dsn) {
            for (k, v) in dsn_props {
                kv.entry(k.to_ascii_uppercase()).or_insert(v);
            }
        }
    }
    let drv = kv.get("DRIVER").cloned();
    let db = kv.get("DATABASE").or_else(|| kv.get("DBQ")).cloned();
    let rc = connect_with_params(hdbc, drv.as_deref(), db.as_deref(), conn.clone());
    if rc == SQL_SUCCESS {
        let (_, n) = write_sql_str_w(&conn, out_conn_str, buf_len as i32);
        if !str_len2_ptr.is_null() {
            std::ptr::write_unaligned(str_len2_ptr, n as SQLSMALLINT);
        }
    }
    rc
}

pub unsafe extern "win64" fn SQLConnect(
    hdbc: SQLHANDLE,
    server_name: *const u8,
    name_len1: SQLSMALLINT,
    _user_name: *const u8,
    _name_len2: SQLSMALLINT,
    _auth: *const u8,
    _name_len3: SQLSMALLINT,
) -> SQLRETURN {
    let dsn = read_sql_str_a(server_name, name_len1 as SQLINTEGER);
    let props = odbccp32::lookup_dsn_props(&dsn);
    let drv = props
        .as_ref()
        .and_then(|p| p.iter().find(|(k, _)| k.eq_ignore_ascii_case("Driver")).map(|(_, v)| v.clone()));
    let db = props.as_ref().and_then(|p| {
        p.iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("Database") || k.eq_ignore_ascii_case("DBQ"))
            .map(|(_, v)| v.clone())
    });
    connect_with_params(hdbc, drv.as_deref(), db.as_deref(), format!("DSN={dsn};"))
}

pub unsafe extern "win64" fn SQLConnectA(
    hdbc: SQLHANDLE,
    server_name: *const u8,
    name_len1: SQLSMALLINT,
    user_name: *const u8,
    name_len2: SQLSMALLINT,
    auth: *const u8,
    name_len3: SQLSMALLINT,
) -> SQLRETURN {
    SQLConnect(hdbc, server_name, name_len1, user_name, name_len2, auth, name_len3)
}

pub unsafe extern "win64" fn SQLConnectW(
    hdbc: SQLHANDLE,
    server_name: *const u16,
    name_len1: SQLSMALLINT,
    _user_name: *const u16,
    _name_len2: SQLSMALLINT,
    _auth: *const u16,
    _name_len3: SQLSMALLINT,
) -> SQLRETURN {
    let dsn = read_sql_str_w(server_name, name_len1 as SQLINTEGER);
    let props = odbccp32::lookup_dsn_props(&dsn);
    let drv = props
        .as_ref()
        .and_then(|p| p.iter().find(|(k, _)| k.eq_ignore_ascii_case("Driver")).map(|(_, v)| v.clone()));
    let db = props.as_ref().and_then(|p| {
        p.iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("Database") || k.eq_ignore_ascii_case("DBQ"))
            .map(|(_, v)| v.clone())
    });
    connect_with_params(hdbc, drv.as_deref(), db.as_deref(), format!("DSN={dsn};"))
}

pub unsafe extern "win64" fn SQLDisconnect(hdbc: SQLHANDLE) -> SQLRETURN {
    let mut st = odbc_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(OdbcHandle::Dbc(dbc)) = st.handles.get_mut(&(hdbc as usize)) else {
        return SQL_INVALID_HANDLE;
    };
    dbc.diag.clear();
    if !dbc.connected {
        dbc.diag.push(DiagRecord::new("08003", 0, "Connection not open"));
        return SQL_ERROR;
    }
    dbc.connected = false;
    let raw_db = std::mem::replace(&mut dbc.sqlite_db, 0);
    drop(st);
    if raw_db != 0 {
        winsqlite3::sqlite3_close(raw_db as *mut c_void);
    }
    SQL_SUCCESS
}

// ---------------------------------------------------------------------------
// Statement execution, parameter binding, cursor fetch & data extraction
// ---------------------------------------------------------------------------

unsafe fn execute_sql_on_stmt(hstmt: SQLHANDLE, sql: &str) -> SQLRETURN {
    let (sqlite_db, params) = {
        let mut st = odbc_state().lock().unwrap_or_else(|e| e.into_inner());
        let Some(OdbcHandle::Stmt(stmt)) = st.handles.get_mut(&(hstmt as usize)) else {
            return SQL_INVALID_HANDLE;
        };
        stmt.diag.clear();
        let dbc_id = stmt.dbc_id;
        let params = stmt.bound_params.clone();
        let db = match st.handles.get(&dbc_id) {
            Some(OdbcHandle::Dbc(dbc)) if dbc.connected && dbc.sqlite_db != 0 => dbc.sqlite_db,
            _ => {
                if let Some(OdbcHandle::Stmt(s)) = st.handles.get_mut(&(hstmt as usize)) {
                    s.diag.push(DiagRecord::new("08003", 0, "Connection not open"));
                }
                return SQL_ERROR;
            }
        };
        (db, params)
    };

    let c_sql = CString::new(sql).unwrap_or_else(|_| CString::new("").unwrap());
    let mut sq_stmt: *mut c_void = std::ptr::null_mut();
    let rc = winsqlite3::sqlite3_prepare_v2(
        sqlite_db as *mut c_void,
        c_sql.as_ptr(),
        -1,
        &mut sq_stmt,
        std::ptr::null_mut(),
    );
    if rc != winsqlite3::SQLITE_OK {
        let msg = CStr::from_ptr(winsqlite3::sqlite3_errmsg(sqlite_db as *mut c_void))
            .to_string_lossy()
            .into_owned();
        let mut st = odbc_state().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(OdbcHandle::Stmt(s)) = st.handles.get_mut(&(hstmt as usize)) {
            s.diag.push(DiagRecord::new("42000", rc, msg));
        }
        return SQL_ERROR;
    }
    if sq_stmt.is_null() {
        return SQL_SUCCESS;
    }

    // Bind parameters
    for (pnum, bp) in &params {
        let idx = *pnum as i32;
        let ind = if bp.ind_ptr != 0 {
            std::ptr::read_unaligned(bp.ind_ptr as *const SQLLEN)
        } else {
            SQL_NTS as SQLLEN
        };
        if ind == SQL_NULL_DATA || bp.param_ptr == 0 {
            let _ = winsqlite3::sqlite3_bind_null(sq_stmt, idx);
            continue;
        }
        match bp.value_type {
            SQL_C_LONG | SQL_C_SLONG | SQL_C_ULONG => {
                let v = std::ptr::read_unaligned(bp.param_ptr as *const i32);
                let _ = winsqlite3::sqlite3_bind_int(sq_stmt, idx, v);
            }
            SQL_C_SHORT | SQL_C_SSHORT => {
                let v = std::ptr::read_unaligned(bp.param_ptr as *const i16);
                let _ = winsqlite3::sqlite3_bind_int(sq_stmt, idx, v as i32);
            }
            SQL_C_SBIGINT | SQL_C_UBIGINT => {
                let v = std::ptr::read_unaligned(bp.param_ptr as *const i64);
                let _ = winsqlite3::sqlite3_bind_int64(sq_stmt, idx, v);
            }
            SQL_C_WCHAR => {
                let len_chars = if ind == SQL_NTS as SQLLEN { -1 } else { (ind / 2) as i32 };
                let s = read_sql_str_w(bp.param_ptr as *const u16, len_chars);
                let cs = CString::new(s).unwrap_or_default();
                let _ = winsqlite3::sqlite3_bind_text(
                    sq_stmt,
                    idx,
                    cs.as_ptr(),
                    -1,
                    winsqlite3::SQLITE_TRANSIENT,
                );
            }
            SQL_C_BINARY => {
                let len = if ind >= 0 { ind as i32 } else { bp.buf_len as i32 };
                let _ = winsqlite3::sqlite3_bind_blob(
                    sq_stmt,
                    idx,
                    bp.param_ptr as *const c_void,
                    len.max(0),
                    winsqlite3::SQLITE_TRANSIENT,
                );
            }
            _ => {
                let s = read_sql_str_a(bp.param_ptr as *const u8, ind as i32);
                let cs = CString::new(s).unwrap_or_default();
                let _ = winsqlite3::sqlite3_bind_text(
                    sq_stmt,
                    idx,
                    cs.as_ptr(),
                    -1,
                    winsqlite3::SQLITE_TRANSIENT,
                );
            }
        }
    }

    let ncol = winsqlite3::sqlite3_column_count(sq_stmt).max(0) as usize;
    let mut cols = Vec::with_capacity(ncol);
    for i in 0..ncol {
        let cname_ptr = winsqlite3::sqlite3_column_name(sq_stmt, i as i32);
        let cname = if cname_ptr.is_null() {
            format!("col{}", i + 1)
        } else {
            CStr::from_ptr(cname_ptr).to_string_lossy().into_owned()
        };
        let decl_ptr = winsqlite3::sqlite3_column_decltype(sq_stmt, i as i32);
        let decl = if decl_ptr.is_null() {
            String::new()
        } else {
            CStr::from_ptr(decl_ptr).to_string_lossy().to_ascii_uppercase()
        };
        let (sql_type, col_size) = if decl.contains("INT") {
            (SQL_INTEGER_TYPE, 10)
        } else if decl.contains("REAL") || decl.contains("FLOA") || decl.contains("DOUB") {
            (SQL_DOUBLE, 15)
        } else if decl.contains("BLOB") || decl.contains("BIN") {
            (SQL_VARBINARY, 4096)
        } else {
            (SQL_VARCHAR, 255)
        };
        cols.push(ColMeta {
            name: cname,
            sql_type,
            col_size,
        });
    }

    let mut rows = Vec::new();
    let mut step_err: Option<(i32, String)> = None;
    loop {
        let sr = winsqlite3::sqlite3_step(sq_stmt);
        if sr == winsqlite3::SQLITE_ROW {
            let mut row = Vec::with_capacity(ncol);
            for i in 0..ncol {
                let ctype = winsqlite3::sqlite3_column_type(sq_stmt, i as i32);
                let cell = match ctype {
                    winsqlite3::SQLITE_NULL => CellVal::Null,
                    winsqlite3::SQLITE_INTEGER => {
                        CellVal::Int(winsqlite3::sqlite3_column_int64(sq_stmt, i as i32))
                    }
                    winsqlite3::SQLITE_FLOAT => {
                        let txt = winsqlite3::sqlite3_column_text(sq_stmt, i as i32);
                        let v = if txt.is_null() {
                            0.0
                        } else {
                            CStr::from_ptr(txt as *const c_char)
                                .to_string_lossy()
                                .parse::<f64>()
                                .unwrap_or(0.0)
                        };
                        CellVal::Float(v)
                    }
                    winsqlite3::SQLITE_BLOB => {
                        let ptr = winsqlite3::sqlite3_column_blob(sq_stmt, i as i32) as *const u8;
                        let n = winsqlite3::sqlite3_column_bytes(sq_stmt, i as i32).max(0) as usize;
                        if ptr.is_null() || n == 0 {
                            CellVal::Blob(Vec::new())
                        } else {
                            CellVal::Blob(std::slice::from_raw_parts(ptr, n).to_vec())
                        }
                    }
                    _ => {
                        let ptr = winsqlite3::sqlite3_column_text(sq_stmt, i as i32);
                        let n = winsqlite3::sqlite3_column_bytes(sq_stmt, i as i32).max(0) as usize;
                        if ptr.is_null() {
                            CellVal::Text(String::new())
                        } else {
                            let s = String::from_utf8_lossy(std::slice::from_raw_parts(ptr, n))
                                .into_owned();
                            CellVal::Text(s)
                        }
                    }
                };
                row.push(cell);
            }
            rows.push(row);
        } else if sr == winsqlite3::SQLITE_DONE {
            break;
        } else {
            let msg = CStr::from_ptr(winsqlite3::sqlite3_errmsg(sqlite_db as *mut c_void))
                .to_string_lossy()
                .into_owned();
            step_err = Some((sr, msg));
            break;
        }
    }
    let _ = winsqlite3::sqlite3_finalize(sq_stmt);

    if let Some((code, msg)) = step_err {
        let mut st = odbc_state().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(OdbcHandle::Stmt(s)) = st.handles.get_mut(&(hstmt as usize)) {
            s.diag.push(DiagRecord::new("HY000", code, msg));
        }
        return SQL_ERROR;
    }

    let row_count = if ncol > 0 {
        rows.len() as SQLLEN
    } else {
        winsqlite3::sqlite3_changes(sqlite_db as *mut c_void) as SQLLEN
    };

    let mut st = odbc_state().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(OdbcHandle::Stmt(s)) = st.handles.get_mut(&(hstmt as usize)) {
        s.cols = cols;
        s.rows = rows;
        s.row_cursor = -1;
        s.row_count = row_count;
    }
    SQL_SUCCESS
}

pub unsafe extern "win64" fn SQLPrepare(
    hstmt: SQLHANDLE,
    stmt_text: *const u8,
    text_len: SQLINTEGER,
) -> SQLRETURN {
    let sql = read_sql_str_a(stmt_text, text_len);
    let mut st = odbc_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(OdbcHandle::Stmt(s)) = st.handles.get_mut(&(hstmt as usize)) else {
        return SQL_INVALID_HANDLE;
    };
    s.diag.clear();
    s.prepared_sql = Some(sql);
    SQL_SUCCESS
}

pub unsafe extern "win64" fn SQLPrepareA(
    hstmt: SQLHANDLE,
    stmt_text: *const u8,
    text_len: SQLINTEGER,
) -> SQLRETURN {
    SQLPrepare(hstmt, stmt_text, text_len)
}

pub unsafe extern "win64" fn SQLPrepareW(
    hstmt: SQLHANDLE,
    stmt_text: *const u16,
    text_len: SQLINTEGER,
) -> SQLRETURN {
    let sql = read_sql_str_w(stmt_text, text_len);
    let mut st = odbc_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(OdbcHandle::Stmt(s)) = st.handles.get_mut(&(hstmt as usize)) else {
        return SQL_INVALID_HANDLE;
    };
    s.diag.clear();
    s.prepared_sql = Some(sql);
    SQL_SUCCESS
}

pub unsafe extern "win64" fn SQLExecute(hstmt: SQLHANDLE) -> SQLRETURN {
    let sql = {
        let mut st = odbc_state().lock().unwrap_or_else(|e| e.into_inner());
        let Some(OdbcHandle::Stmt(s)) = st.handles.get_mut(&(hstmt as usize)) else {
            return SQL_INVALID_HANDLE;
        };
        match s.prepared_sql.clone() {
            Some(q) => q,
            None => {
                s.diag.clear();
                s.diag.push(DiagRecord::new("HY010", 0, "No prepared statement"));
                return SQL_ERROR;
            }
        }
    };
    execute_sql_on_stmt(hstmt, &sql)
}

pub unsafe extern "win64" fn SQLExecDirect(
    hstmt: SQLHANDLE,
    stmt_text: *const u8,
    text_len: SQLINTEGER,
) -> SQLRETURN {
    let sql = read_sql_str_a(stmt_text, text_len);
    execute_sql_on_stmt(hstmt, &sql)
}

pub unsafe extern "win64" fn SQLExecDirectA(
    hstmt: SQLHANDLE,
    stmt_text: *const u8,
    text_len: SQLINTEGER,
) -> SQLRETURN {
    SQLExecDirect(hstmt, stmt_text, text_len)
}

pub unsafe extern "win64" fn SQLExecDirectW(
    hstmt: SQLHANDLE,
    stmt_text: *const u16,
    text_len: SQLINTEGER,
) -> SQLRETURN {
    let sql = read_sql_str_w(stmt_text, text_len);
    execute_sql_on_stmt(hstmt, &sql)
}

pub unsafe extern "win64" fn SQLBindParameter(
    hstmt: SQLHANDLE,
    param_num: SQLUSMALLINT,
    _io_type: SQLSMALLINT,
    value_type: SQLSMALLINT,
    _param_type: SQLSMALLINT,
    _col_size: SQLULEN,
    _decimal_digits: SQLSMALLINT,
    param_val_ptr: SQLPOINTER,
    buf_len: SQLLEN,
    str_len_or_ind_ptr: *mut SQLLEN,
) -> SQLRETURN {
    let mut st = odbc_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(OdbcHandle::Stmt(s)) = st.handles.get_mut(&(hstmt as usize)) else {
        return SQL_INVALID_HANDLE;
    };
    if param_num == 0 {
        return SQL_ERROR;
    }
    s.bound_params.insert(
        param_num,
        BoundParam {
            value_type,
            param_ptr: param_val_ptr as usize,
            buf_len,
            ind_ptr: str_len_or_ind_ptr as usize,
        },
    );
    SQL_SUCCESS
}

pub unsafe extern "win64" fn SQLBindCol(
    hstmt: SQLHANDLE,
    col_num: SQLUSMALLINT,
    target_type: SQLSMALLINT,
    target_ptr: SQLPOINTER,
    buf_len: SQLLEN,
    ind_ptr: *mut SQLLEN,
) -> SQLRETURN {
    let mut st = odbc_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(OdbcHandle::Stmt(s)) = st.handles.get_mut(&(hstmt as usize)) else {
        return SQL_INVALID_HANDLE;
    };
    if target_ptr.is_null() {
        s.bound_cols.remove(&col_num);
    } else {
        s.bound_cols.insert(
            col_num,
            BoundCol {
                target_type,
                target_ptr: target_ptr as usize,
                buf_len,
                ind_ptr: ind_ptr as usize,
            },
        );
    }
    SQL_SUCCESS
}

unsafe fn write_cell_to_guest(
    cell: &CellVal,
    target_type: SQLSMALLINT,
    target_ptr: SQLPOINTER,
    buf_len: SQLLEN,
    ind_ptr: *mut SQLLEN,
) -> SQLRETURN {
    if matches!(cell, CellVal::Null) {
        if !ind_ptr.is_null() {
            std::ptr::write_unaligned(ind_ptr, SQL_NULL_DATA);
        }
        return SQL_SUCCESS;
    }
    let effective = if target_type == SQL_C_DEFAULT {
        match cell {
            CellVal::Int(_) => SQL_C_LONG,
            CellVal::Float(_) => SQL_C_DOUBLE,
            CellVal::Blob(_) => SQL_C_BINARY,
            _ => SQL_C_CHAR,
        }
    } else {
        target_type
    };
    match effective {
        SQL_C_LONG | SQL_C_SLONG | SQL_C_ULONG => {
            let v: i32 = match cell {
                CellVal::Int(n) => *n as i32,
                CellVal::Float(f) => *f as i32,
                CellVal::Text(s) => s.trim().parse::<i32>().unwrap_or(0),
                _ => 0,
            };
            if !target_ptr.is_null() {
                std::ptr::write_unaligned(target_ptr as *mut i32, v);
            }
            if !ind_ptr.is_null() {
                std::ptr::write_unaligned(ind_ptr, 4);
            }
            SQL_SUCCESS
        }
        SQL_C_SHORT | SQL_C_SSHORT => {
            let v: i16 = match cell {
                CellVal::Int(n) => *n as i16,
                CellVal::Float(f) => *f as i16,
                CellVal::Text(s) => s.trim().parse::<i16>().unwrap_or(0),
                _ => 0,
            };
            if !target_ptr.is_null() {
                std::ptr::write_unaligned(target_ptr as *mut i16, v);
            }
            if !ind_ptr.is_null() {
                std::ptr::write_unaligned(ind_ptr, 2);
            }
            SQL_SUCCESS
        }
        SQL_C_SBIGINT | SQL_C_UBIGINT => {
            let v: i64 = match cell {
                CellVal::Int(n) => *n,
                CellVal::Float(f) => *f as i64,
                CellVal::Text(s) => s.trim().parse::<i64>().unwrap_or(0),
                _ => 0,
            };
            if !target_ptr.is_null() {
                std::ptr::write_unaligned(target_ptr as *mut i64, v);
            }
            if !ind_ptr.is_null() {
                std::ptr::write_unaligned(ind_ptr, 8);
            }
            SQL_SUCCESS
        }
        SQL_C_DOUBLE => {
            let v: f64 = match cell {
                CellVal::Float(f) => *f,
                CellVal::Int(n) => *n as f64,
                CellVal::Text(s) => s.trim().parse::<f64>().unwrap_or(0.0),
                _ => 0.0,
            };
            if !target_ptr.is_null() {
                std::ptr::write_unaligned(target_ptr as *mut f64, v);
            }
            if !ind_ptr.is_null() {
                std::ptr::write_unaligned(ind_ptr, 8);
            }
            SQL_SUCCESS
        }
        SQL_C_FLOAT => {
            let v: f32 = match cell {
                CellVal::Float(f) => *f as f32,
                CellVal::Int(n) => *n as f32,
                CellVal::Text(s) => s.trim().parse::<f32>().unwrap_or(0.0),
                _ => 0.0,
            };
            if !target_ptr.is_null() {
                std::ptr::write_unaligned(target_ptr as *mut f32, v);
            }
            if !ind_ptr.is_null() {
                std::ptr::write_unaligned(ind_ptr, 4);
            }
            SQL_SUCCESS
        }
        SQL_C_BINARY => {
            let data: Vec<u8> = match cell {
                CellVal::Blob(b) => b.clone(),
                CellVal::Text(s) => s.as_bytes().to_vec(),
                CellVal::Int(n) => n.to_le_bytes().to_vec(),
                CellVal::Float(f) => f.to_le_bytes().to_vec(),
                CellVal::Null => Vec::new(),
            };
            let cap = buf_len.max(0) as usize;
            let n = data.len().min(cap);
            if !target_ptr.is_null() && n > 0 {
                std::ptr::copy_nonoverlapping(data.as_ptr(), target_ptr as *mut u8, n);
            }
            if !ind_ptr.is_null() {
                std::ptr::write_unaligned(ind_ptr, data.len() as SQLLEN);
            }
            if n < data.len() {
                SQL_SUCCESS_WITH_INFO
            } else {
                SQL_SUCCESS
            }
        }
        SQL_C_WCHAR => {
            let s = cell_to_string(cell);
            let (trunc, n_chars) =
                write_sql_str_w(&s, target_ptr as *mut u16, (buf_len / 2) as i32);
            if !ind_ptr.is_null() {
                std::ptr::write_unaligned(ind_ptr, (n_chars * 2) as SQLLEN);
            }
            if trunc {
                SQL_SUCCESS_WITH_INFO
            } else {
                SQL_SUCCESS
            }
        }
        _ => {
            let s = cell_to_string(cell);
            let (trunc, n_bytes) = write_sql_str_a(&s, target_ptr as *mut u8, buf_len as i32);
            if !ind_ptr.is_null() {
                std::ptr::write_unaligned(ind_ptr, n_bytes as SQLLEN);
            }
            if trunc {
                SQL_SUCCESS_WITH_INFO
            } else {
                SQL_SUCCESS
            }
        }
    }
}

fn cell_to_string(cell: &CellVal) -> String {
    match cell {
        CellVal::Null => String::new(),
        CellVal::Int(n) => n.to_string(),
        CellVal::Float(f) => f.to_string(),
        CellVal::Text(s) => s.clone(),
        CellVal::Blob(b) => b.iter().map(|x| format!("{x:02X}")).collect(),
    }
}

pub unsafe extern "win64" fn SQLFetch(hstmt: SQLHANDLE) -> SQLRETURN {
    SQLFetchScroll(hstmt, SQL_FETCH_NEXT as SQLSMALLINT, 0)
}

pub unsafe extern "win64" fn SQLFetchScroll(
    hstmt: SQLHANDLE,
    orientation: SQLSMALLINT,
    offset: SQLLEN,
) -> SQLRETURN {
    let (row, bound) = {
        let mut st = odbc_state().lock().unwrap_or_else(|e| e.into_inner());
        let Some(OdbcHandle::Stmt(s)) = st.handles.get_mut(&(hstmt as usize)) else {
            return SQL_INVALID_HANDLE;
        };
        s.diag.clear();
        let len = s.rows.len() as isize;
        let next = match orientation as SQLUSMALLINT {
            SQL_FETCH_NEXT => s.row_cursor + 1,
            SQL_FETCH_FIRST => 0,
            SQL_FETCH_LAST => len - 1,
            SQL_FETCH_PRIOR => s.row_cursor - 1,
            SQL_FETCH_ABSOLUTE => {
                if offset > 0 {
                    offset - 1
                } else {
                    len + offset
                }
            }
            SQL_FETCH_RELATIVE => s.row_cursor + offset,
            _ => return SQL_ERROR,
        };
        if next < 0 || next >= len {
            s.row_cursor = if next >= len { len } else { -1 };
            return SQL_NO_DATA;
        }
        s.row_cursor = next;
        (s.rows[next as usize].clone(), s.bound_cols.clone())
    };

    let mut rc = SQL_SUCCESS;
    for (col_num, bc) in bound {
        if col_num == 0 || (col_num as usize) > row.len() {
            continue;
        }
        let cell = &row[(col_num - 1) as usize];
        let r = write_cell_to_guest(
            cell,
            bc.target_type,
            bc.target_ptr as SQLPOINTER,
            bc.buf_len,
            bc.ind_ptr as *mut SQLLEN,
        );
        if r == SQL_SUCCESS_WITH_INFO {
            rc = SQL_SUCCESS_WITH_INFO;
        }
    }
    rc
}

pub unsafe extern "win64" fn SQLGetData(
    hstmt: SQLHANDLE,
    col_or_param_num: SQLUSMALLINT,
    target_type: SQLSMALLINT,
    target_ptr: SQLPOINTER,
    buf_len: SQLLEN,
    str_len_or_ind_ptr: *mut SQLLEN,
) -> SQLRETURN {
    let cell = {
        let mut st = odbc_state().lock().unwrap_or_else(|e| e.into_inner());
        let Some(OdbcHandle::Stmt(s)) = st.handles.get_mut(&(hstmt as usize)) else {
            return SQL_INVALID_HANDLE;
        };
        s.diag.clear();
        if s.row_cursor < 0 || (s.row_cursor as usize) >= s.rows.len() {
            s.diag.push(DiagRecord::new("24000", 0, "Invalid cursor state"));
            return SQL_ERROR;
        }
        let row = &s.rows[s.row_cursor as usize];
        if col_or_param_num == 0 || (col_or_param_num as usize) > row.len() {
            s.diag.push(DiagRecord::new("07009", 0, "Invalid descriptor index"));
            return SQL_ERROR;
        }
        row[(col_or_param_num - 1) as usize].clone()
    };
    let rc = write_cell_to_guest(&cell, target_type, target_ptr, buf_len, str_len_or_ind_ptr);
    if rc == SQL_SUCCESS_WITH_INFO {
        let mut st = odbc_state().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(OdbcHandle::Stmt(s)) = st.handles.get_mut(&(hstmt as usize)) {
            s.diag.push(DiagRecord::new("01004", 0, "String data, right truncated"));
        }
    }
    rc
}

pub unsafe extern "win64" fn SQLNumResultCols(
    hstmt: SQLHANDLE,
    col_count_ptr: *mut SQLSMALLINT,
) -> SQLRETURN {
    let st = odbc_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(OdbcHandle::Stmt(s)) = st.handles.get(&(hstmt as usize)) else {
        return SQL_INVALID_HANDLE;
    };
    if !col_count_ptr.is_null() {
        std::ptr::write_unaligned(col_count_ptr, s.cols.len() as SQLSMALLINT);
    }
    SQL_SUCCESS
}

pub unsafe extern "win64" fn SQLRowCount(
    hstmt: SQLHANDLE,
    row_count_ptr: *mut SQLLEN,
) -> SQLRETURN {
    let st = odbc_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(OdbcHandle::Stmt(s)) = st.handles.get(&(hstmt as usize)) else {
        return SQL_INVALID_HANDLE;
    };
    if !row_count_ptr.is_null() {
        std::ptr::write_unaligned(row_count_ptr, s.row_count);
    }
    SQL_SUCCESS
}

pub unsafe extern "win64" fn SQLDescribeCol(
    hstmt: SQLHANDLE,
    col_num: SQLUSMALLINT,
    col_name: *mut u8,
    buf_len: SQLSMALLINT,
    name_len_ptr: *mut SQLSMALLINT,
    data_type_ptr: *mut SQLSMALLINT,
    col_size_ptr: *mut SQLULEN,
    decimal_digits_ptr: *mut SQLSMALLINT,
    nullable_ptr: *mut SQLSMALLINT,
) -> SQLRETURN {
    let meta = {
        let st = odbc_state().lock().unwrap_or_else(|e| e.into_inner());
        let Some(OdbcHandle::Stmt(s)) = st.handles.get(&(hstmt as usize)) else {
            return SQL_INVALID_HANDLE;
        };
        if col_num == 0 || (col_num as usize) > s.cols.len() {
            return SQL_ERROR;
        }
        s.cols[(col_num - 1) as usize].clone()
    };
    let (_, n) = write_sql_str_a(&meta.name, col_name, buf_len as i32);
    if !name_len_ptr.is_null() {
        std::ptr::write_unaligned(name_len_ptr, n as SQLSMALLINT);
    }
    if !data_type_ptr.is_null() {
        std::ptr::write_unaligned(data_type_ptr, meta.sql_type);
    }
    if !col_size_ptr.is_null() {
        std::ptr::write_unaligned(col_size_ptr, meta.col_size);
    }
    if !decimal_digits_ptr.is_null() {
        std::ptr::write_unaligned(decimal_digits_ptr, 0);
    }
    if !nullable_ptr.is_null() {
        std::ptr::write_unaligned(nullable_ptr, SQL_NULLABLE_UNKNOWN);
    }
    SQL_SUCCESS
}

pub unsafe extern "win64" fn SQLDescribeColA(
    hstmt: SQLHANDLE,
    col_num: SQLUSMALLINT,
    col_name: *mut u8,
    buf_len: SQLSMALLINT,
    name_len_ptr: *mut SQLSMALLINT,
    data_type_ptr: *mut SQLSMALLINT,
    col_size_ptr: *mut SQLULEN,
    decimal_digits_ptr: *mut SQLSMALLINT,
    nullable_ptr: *mut SQLSMALLINT,
) -> SQLRETURN {
    SQLDescribeCol(
        hstmt,
        col_num,
        col_name,
        buf_len,
        name_len_ptr,
        data_type_ptr,
        col_size_ptr,
        decimal_digits_ptr,
        nullable_ptr,
    )
}

pub unsafe extern "win64" fn SQLDescribeColW(
    hstmt: SQLHANDLE,
    col_num: SQLUSMALLINT,
    col_name: *mut u16,
    buf_len: SQLSMALLINT,
    name_len_ptr: *mut SQLSMALLINT,
    data_type_ptr: *mut SQLSMALLINT,
    col_size_ptr: *mut SQLULEN,
    decimal_digits_ptr: *mut SQLSMALLINT,
    nullable_ptr: *mut SQLSMALLINT,
) -> SQLRETURN {
    let meta = {
        let st = odbc_state().lock().unwrap_or_else(|e| e.into_inner());
        let Some(OdbcHandle::Stmt(s)) = st.handles.get(&(hstmt as usize)) else {
            return SQL_INVALID_HANDLE;
        };
        if col_num == 0 || (col_num as usize) > s.cols.len() {
            return SQL_ERROR;
        }
        s.cols[(col_num - 1) as usize].clone()
    };
    let (_, n) = write_sql_str_w(&meta.name, col_name, buf_len as i32);
    if !name_len_ptr.is_null() {
        std::ptr::write_unaligned(name_len_ptr, n as SQLSMALLINT);
    }
    if !data_type_ptr.is_null() {
        std::ptr::write_unaligned(data_type_ptr, meta.sql_type);
    }
    if !col_size_ptr.is_null() {
        std::ptr::write_unaligned(col_size_ptr, meta.col_size);
    }
    if !decimal_digits_ptr.is_null() {
        std::ptr::write_unaligned(decimal_digits_ptr, 0);
    }
    if !nullable_ptr.is_null() {
        std::ptr::write_unaligned(nullable_ptr, SQL_NULLABLE_UNKNOWN);
    }
    SQL_SUCCESS
}

pub unsafe extern "win64" fn SQLColAttribute(
    hstmt: SQLHANDLE,
    col_num: SQLUSMALLINT,
    field_id: SQLUSMALLINT,
    char_attr_ptr: SQLPOINTER,
    buf_len: SQLSMALLINT,
    str_len_ptr: *mut SQLSMALLINT,
    num_attr_ptr: *mut SQLLEN,
) -> SQLRETURN {
    let meta = {
        let st = odbc_state().lock().unwrap_or_else(|e| e.into_inner());
        let Some(OdbcHandle::Stmt(s)) = st.handles.get(&(hstmt as usize)) else {
            return SQL_INVALID_HANDLE;
        };
        if col_num == 0 || (col_num as usize) > s.cols.len() {
            return SQL_ERROR;
        }
        s.cols[(col_num - 1) as usize].clone()
    };
    match field_id {
        1011 | 18 => {
            // SQL_DESC_NAME / SQL_DESC_LABEL
            let (_, n) = write_sql_str_a(&meta.name, char_attr_ptr as *mut u8, buf_len as i32);
            if !str_len_ptr.is_null() {
                std::ptr::write_unaligned(str_len_ptr, n as SQLSMALLINT);
            }
        }
        1002 | 2 => {
            // SQL_DESC_TYPE / SQL_DESC_CONCISE_TYPE
            if !num_attr_ptr.is_null() {
                std::ptr::write_unaligned(num_attr_ptr, meta.sql_type as SQLLEN);
            }
        }
        1003 | 6 => {
            // SQL_DESC_LENGTH / SQL_DESC_DISPLAY_SIZE
            if !num_attr_ptr.is_null() {
                std::ptr::write_unaligned(num_attr_ptr, meta.col_size as SQLLEN);
            }
        }
        _ => {
            if !num_attr_ptr.is_null() {
                std::ptr::write_unaligned(num_attr_ptr, 0);
            }
        }
    }
    SQL_SUCCESS
}

pub unsafe extern "win64" fn SQLColAttributeA(
    hstmt: SQLHANDLE,
    col_num: SQLUSMALLINT,
    field_id: SQLUSMALLINT,
    char_attr_ptr: SQLPOINTER,
    buf_len: SQLSMALLINT,
    str_len_ptr: *mut SQLSMALLINT,
    num_attr_ptr: *mut SQLLEN,
) -> SQLRETURN {
    SQLColAttribute(hstmt, col_num, field_id, char_attr_ptr, buf_len, str_len_ptr, num_attr_ptr)
}

pub unsafe extern "win64" fn SQLColAttributeW(
    hstmt: SQLHANDLE,
    col_num: SQLUSMALLINT,
    field_id: SQLUSMALLINT,
    char_attr_ptr: SQLPOINTER,
    buf_len: SQLSMALLINT,
    str_len_ptr: *mut SQLSMALLINT,
    num_attr_ptr: *mut SQLLEN,
) -> SQLRETURN {
    if matches!(field_id, 1011 | 18) {
        let meta = {
            let st = odbc_state().lock().unwrap_or_else(|e| e.into_inner());
            let Some(OdbcHandle::Stmt(s)) = st.handles.get(&(hstmt as usize)) else {
                return SQL_INVALID_HANDLE;
            };
            if col_num == 0 || (col_num as usize) > s.cols.len() {
                return SQL_ERROR;
            }
            s.cols[(col_num - 1) as usize].clone()
        };
        let (_, n) = write_sql_str_w(&meta.name, char_attr_ptr as *mut u16, (buf_len / 2) as i32);
        if !str_len_ptr.is_null() {
            std::ptr::write_unaligned(str_len_ptr, (n * 2) as SQLSMALLINT);
        }
        return SQL_SUCCESS;
    }
    SQLColAttribute(hstmt, col_num, field_id, char_attr_ptr, buf_len, str_len_ptr, num_attr_ptr)
}

pub unsafe extern "win64" fn SQLCloseCursor(hstmt: SQLHANDLE) -> SQLRETURN {
    let mut st = odbc_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(OdbcHandle::Stmt(s)) = st.handles.get_mut(&(hstmt as usize)) else {
        return SQL_INVALID_HANDLE;
    };
    s.rows.clear();
    s.cols.clear();
    s.row_cursor = -1;
    SQL_SUCCESS
}

pub unsafe extern "win64" fn SQLMoreResults(hstmt: SQLHANDLE) -> SQLRETURN {
    let st = odbc_state().lock().unwrap_or_else(|e| e.into_inner());
    if !matches!(st.handles.get(&(hstmt as usize)), Some(OdbcHandle::Stmt(_))) {
        return SQL_INVALID_HANDLE;
    }
    SQL_NO_DATA
}

pub unsafe extern "win64" fn SQLCancel(hstmt: SQLHANDLE) -> SQLRETURN {
    let st = odbc_state().lock().unwrap_or_else(|e| e.into_inner());
    if !matches!(st.handles.get(&(hstmt as usize)), Some(OdbcHandle::Stmt(_))) {
        return SQL_INVALID_HANDLE;
    }
    SQL_SUCCESS
}

pub unsafe extern "win64" fn SQLNumParams(
    hstmt: SQLHANDLE,
    param_count_ptr: *mut SQLSMALLINT,
) -> SQLRETURN {
    let st = odbc_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(OdbcHandle::Stmt(s)) = st.handles.get(&(hstmt as usize)) else {
        return SQL_INVALID_HANDLE;
    };
    let count = s
        .prepared_sql
        .as_deref()
        .map_or(0, |q| q.bytes().filter(|&b| b == b'?').count()) as SQLSMALLINT;
    if !param_count_ptr.is_null() {
        std::ptr::write_unaligned(param_count_ptr, count);
    }
    SQL_SUCCESS
}

pub unsafe extern "win64" fn SQLEndTran(
    handle_type: SQLSMALLINT,
    handle: SQLHANDLE,
    completion_type: SQLSMALLINT,
) -> SQLRETURN {
    let sql = match completion_type {
        SQL_COMMIT => b"COMMIT;\0".as_ptr() as *const c_char,
        SQL_ROLLBACK => b"ROLLBACK;\0".as_ptr() as *const c_char,
        _ => return SQL_ERROR,
    };
    let dbs: Vec<usize> = {
        let st = odbc_state().lock().unwrap_or_else(|e| e.into_inner());
        match handle_type {
            SQL_HANDLE_DBC => match st.handles.get(&(handle as usize)) {
                Some(OdbcHandle::Dbc(d)) => vec![d.sqlite_db],
                _ => return SQL_INVALID_HANDLE,
            },
            SQL_HANDLE_ENV => {
                if !matches!(st.handles.get(&(handle as usize)), Some(OdbcHandle::Env(_))) {
                    return SQL_INVALID_HANDLE;
                }
                st.handles
                    .values()
                    .filter_map(|v| match v {
                        OdbcHandle::Dbc(d) if d.env_id == handle as usize && d.sqlite_db != 0 => {
                            Some(d.sqlite_db)
                        }
                        _ => None,
                    })
                    .collect()
            }
            _ => return SQL_INVALID_HANDLE,
        }
    };
    for db in dbs {
        if db != 0 && winsqlite3::sqlite3_get_autocommit(db as *mut c_void) == 0 {
            let _ = winsqlite3::sqlite3_exec(
                db as *mut c_void,
                sql,
                0,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
        }
    }
    SQL_SUCCESS
}

pub unsafe extern "win64" fn SQLTransact(
    henv: SQLHANDLE,
    hdbc: SQLHANDLE,
    completion_type: SQLUSMALLINT,
) -> SQLRETURN {
    if !hdbc.is_null() {
        SQLEndTran(SQL_HANDLE_DBC, hdbc, completion_type as SQLSMALLINT)
    } else {
        SQLEndTran(SQL_HANDLE_ENV, henv, completion_type as SQLSMALLINT)
    }
}

// ---------------------------------------------------------------------------
// Info, Functions, Catalog, Cursor Name & NativeSql helpers
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn SQLGetInfo(
    hdbc: SQLHANDLE,
    info_type: SQLUSMALLINT,
    info_val_ptr: SQLPOINTER,
    buf_len: SQLSMALLINT,
    str_len_ptr: *mut SQLSMALLINT,
) -> SQLRETURN {
    let st = odbc_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(OdbcHandle::Dbc(dbc)) = st.handles.get(&(hdbc as usize)) else {
        return SQL_INVALID_HANDLE;
    };
    let drv = dbc.driver_name.clone();
    drop(st);
    let text = match info_type {
        6 => Some(if drv.is_empty() { "SQLite3".to_string() } else { drv }), // SQL_DRIVER_NAME
        7 | 18 => Some("03.80.0000".to_string()),                            // SQL_DRIVER_VER / DBMS_VER
        17 => Some("SQLite".to_string()),                                    // SQL_DBMS_NAME
        77 => Some("03.80".to_string()),                                     // SQL_DRIVER_ODBC_VER
        _ => None,
    };
    if let Some(s) = text {
        let (_, n) = write_sql_str_a(&s, info_val_ptr as *mut u8, buf_len as i32);
        if !str_len_ptr.is_null() {
            std::ptr::write_unaligned(str_len_ptr, n as SQLSMALLINT);
        }
        return SQL_SUCCESS;
    }
    if !info_val_ptr.is_null() && buf_len >= 4 {
        std::ptr::write_unaligned(info_val_ptr as *mut u32, 0);
    }
    if !str_len_ptr.is_null() {
        std::ptr::write_unaligned(str_len_ptr, 4);
    }
    SQL_SUCCESS
}

pub unsafe extern "win64" fn SQLGetInfoA(
    hdbc: SQLHANDLE,
    info_type: SQLUSMALLINT,
    info_val_ptr: SQLPOINTER,
    buf_len: SQLSMALLINT,
    str_len_ptr: *mut SQLSMALLINT,
) -> SQLRETURN {
    SQLGetInfo(hdbc, info_type, info_val_ptr, buf_len, str_len_ptr)
}

pub unsafe extern "win64" fn SQLGetInfoW(
    hdbc: SQLHANDLE,
    info_type: SQLUSMALLINT,
    info_val_ptr: SQLPOINTER,
    buf_len: SQLSMALLINT,
    str_len_ptr: *mut SQLSMALLINT,
) -> SQLRETURN {
    let st = odbc_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(OdbcHandle::Dbc(dbc)) = st.handles.get(&(hdbc as usize)) else {
        return SQL_INVALID_HANDLE;
    };
    let drv = dbc.driver_name.clone();
    drop(st);
    let text = match info_type {
        6 => Some(if drv.is_empty() { "SQLite3".to_string() } else { drv }),
        7 | 18 => Some("03.80.0000".to_string()),
        17 => Some("SQLite".to_string()),
        77 => Some("03.80".to_string()),
        _ => None,
    };
    if let Some(s) = text {
        let (_, n) = write_sql_str_w(&s, info_val_ptr as *mut u16, (buf_len / 2) as i32);
        if !str_len_ptr.is_null() {
            std::ptr::write_unaligned(str_len_ptr, (n * 2) as SQLSMALLINT);
        }
        return SQL_SUCCESS;
    }
    if !info_val_ptr.is_null() && buf_len >= 4 {
        std::ptr::write_unaligned(info_val_ptr as *mut u32, 0);
    }
    if !str_len_ptr.is_null() {
        std::ptr::write_unaligned(str_len_ptr, 4);
    }
    SQL_SUCCESS
}

pub unsafe extern "win64" fn SQLGetFunctions(
    hdbc: SQLHANDLE,
    function_id: SQLUSMALLINT,
    supported_ptr: *mut SQLUSMALLINT,
) -> SQLRETURN {
    let st = odbc_state().lock().unwrap_or_else(|e| e.into_inner());
    if !matches!(st.handles.get(&(hdbc as usize)), Some(OdbcHandle::Dbc(_))) {
        return SQL_INVALID_HANDLE;
    }
    drop(st);
    if supported_ptr.is_null() {
        return SQL_ERROR;
    }
    if function_id == 999 {
        // SQL_API_ODBC3_ALL_FUNCTIONS: 250-word bitmask
        for i in 0..250 {
            std::ptr::write_unaligned(supported_ptr.add(i), 0xFFFF);
        }
    } else if function_id == 0 {
        // SQL_API_ALL_FUNCTIONS: 100 SQLUSMALLINTs
        for i in 0..100 {
            std::ptr::write_unaligned(supported_ptr.add(i), 1);
        }
    } else {
        std::ptr::write_unaligned(supported_ptr, 1);
    }
    SQL_SUCCESS
}

pub unsafe extern "win64" fn SQLTables(
    hstmt: SQLHANDLE,
    _cat: *const u8,
    _cat_len: SQLSMALLINT,
    _schema: *const u8,
    _schema_len: SQLSMALLINT,
    _table: *const u8,
    _table_len: SQLSMALLINT,
    _table_type: *const u8,
    _type_len: SQLSMALLINT,
) -> SQLRETURN {
    execute_sql_on_stmt(
        hstmt,
        "SELECT '' AS TABLE_CAT, '' AS TABLE_SCHEM, name AS TABLE_NAME, UPPER(type) AS TABLE_TYPE, '' AS REMARKS FROM sqlite_master WHERE type IN ('table','view')",
    )
}

pub unsafe extern "win64" fn SQLTablesA(
    hstmt: SQLHANDLE,
    cat: *const u8,
    cat_len: SQLSMALLINT,
    schema: *const u8,
    schema_len: SQLSMALLINT,
    table: *const u8,
    table_len: SQLSMALLINT,
    table_type: *const u8,
    type_len: SQLSMALLINT,
) -> SQLRETURN {
    SQLTables(hstmt, cat, cat_len, schema, schema_len, table, table_len, table_type, type_len)
}

pub unsafe extern "win64" fn SQLTablesW(
    hstmt: SQLHANDLE,
    _cat: *const u16,
    _cat_len: SQLSMALLINT,
    _schema: *const u16,
    _schema_len: SQLSMALLINT,
    _table: *const u16,
    _table_len: SQLSMALLINT,
    _table_type: *const u16,
    _type_len: SQLSMALLINT,
) -> SQLRETURN {
    execute_sql_on_stmt(
        hstmt,
        "SELECT '' AS TABLE_CAT, '' AS TABLE_SCHEM, name AS TABLE_NAME, UPPER(type) AS TABLE_TYPE, '' AS REMARKS FROM sqlite_master WHERE type IN ('table','view')",
    )
}

pub unsafe extern "win64" fn SQLColumns(
    hstmt: SQLHANDLE,
    _cat: *const u8,
    _cat_len: SQLSMALLINT,
    _schema: *const u8,
    _schema_len: SQLSMALLINT,
    table: *const u8,
    table_len: SQLSMALLINT,
    _col: *const u8,
    _col_len: SQLSMALLINT,
) -> SQLRETURN {
    let tname = read_sql_str_a(table, table_len as SQLINTEGER).replace('\'', "''");
    execute_sql_on_stmt(hstmt, &format!("PRAGMA table_info('{tname}')"))
}

pub unsafe extern "win64" fn SQLColumnsA(
    hstmt: SQLHANDLE,
    cat: *const u8,
    cat_len: SQLSMALLINT,
    schema: *const u8,
    schema_len: SQLSMALLINT,
    table: *const u8,
    table_len: SQLSMALLINT,
    col: *const u8,
    col_len: SQLSMALLINT,
) -> SQLRETURN {
    SQLColumns(hstmt, cat, cat_len, schema, schema_len, table, table_len, col, col_len)
}

pub unsafe extern "win64" fn SQLColumnsW(
    hstmt: SQLHANDLE,
    _cat: *const u16,
    _cat_len: SQLSMALLINT,
    _schema: *const u16,
    _schema_len: SQLSMALLINT,
    table: *const u16,
    table_len: SQLSMALLINT,
    _col: *const u16,
    _col_len: SQLSMALLINT,
) -> SQLRETURN {
    let tname = read_sql_str_w(table, table_len as SQLINTEGER).replace('\'', "''");
    execute_sql_on_stmt(hstmt, &format!("PRAGMA table_info('{tname}')"))
}

pub unsafe extern "win64" fn SQLGetTypeInfo(
    hstmt: SQLHANDLE,
    _data_type: SQLSMALLINT,
) -> SQLRETURN {
    execute_sql_on_stmt(
        hstmt,
        "SELECT 'INTEGER' AS TYPE_NAME, 4 AS DATA_TYPE, 10 AS COLUMN_SIZE UNION ALL SELECT 'VARCHAR', 12, 255 UNION ALL SELECT 'DOUBLE', 8, 15",
    )
}

pub unsafe extern "win64" fn SQLGetTypeInfoA(
    hstmt: SQLHANDLE,
    data_type: SQLSMALLINT,
) -> SQLRETURN {
    SQLGetTypeInfo(hstmt, data_type)
}

pub unsafe extern "win64" fn SQLGetTypeInfoW(
    hstmt: SQLHANDLE,
    data_type: SQLSMALLINT,
) -> SQLRETURN {
    SQLGetTypeInfo(hstmt, data_type)
}

pub unsafe extern "win64" fn SQLNativeSql(
    hdbc: SQLHANDLE,
    in_stmt: *const u8,
    in_len: SQLINTEGER,
    out_stmt: *mut u8,
    buf_len: SQLINTEGER,
    out_len_ptr: *mut SQLINTEGER,
) -> SQLRETURN {
    let st = odbc_state().lock().unwrap_or_else(|e| e.into_inner());
    if !matches!(st.handles.get(&(hdbc as usize)), Some(OdbcHandle::Dbc(_))) {
        return SQL_INVALID_HANDLE;
    }
    drop(st);
    let sql = read_sql_str_a(in_stmt, in_len);
    let (_, n) = write_sql_str_a(&sql, out_stmt, buf_len);
    if !out_len_ptr.is_null() {
        std::ptr::write_unaligned(out_len_ptr, n as SQLINTEGER);
    }
    SQL_SUCCESS
}

pub unsafe extern "win64" fn SQLNativeSqlA(
    hdbc: SQLHANDLE,
    in_stmt: *const u8,
    in_len: SQLINTEGER,
    out_stmt: *mut u8,
    buf_len: SQLINTEGER,
    out_len_ptr: *mut SQLINTEGER,
) -> SQLRETURN {
    SQLNativeSql(hdbc, in_stmt, in_len, out_stmt, buf_len, out_len_ptr)
}

pub unsafe extern "win64" fn SQLNativeSqlW(
    hdbc: SQLHANDLE,
    in_stmt: *const u16,
    in_len: SQLINTEGER,
    out_stmt: *mut u16,
    buf_len: SQLINTEGER,
    out_len_ptr: *mut SQLINTEGER,
) -> SQLRETURN {
    let st = odbc_state().lock().unwrap_or_else(|e| e.into_inner());
    if !matches!(st.handles.get(&(hdbc as usize)), Some(OdbcHandle::Dbc(_))) {
        return SQL_INVALID_HANDLE;
    }
    drop(st);
    let sql = read_sql_str_w(in_stmt, in_len);
    let (_, n) = write_sql_str_w(&sql, out_stmt, buf_len);
    if !out_len_ptr.is_null() {
        std::ptr::write_unaligned(out_len_ptr, n as SQLINTEGER);
    }
    SQL_SUCCESS
}

pub unsafe extern "win64" fn SQLSetCursorName(
    hstmt: SQLHANDLE,
    cursor_name: *const u8,
    name_len: SQLSMALLINT,
) -> SQLRETURN {
    let name = read_sql_str_a(cursor_name, name_len as SQLINTEGER);
    let mut st = odbc_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(OdbcHandle::Stmt(s)) = st.handles.get_mut(&(hstmt as usize)) else {
        return SQL_INVALID_HANDLE;
    };
    s.cursor_name = name;
    SQL_SUCCESS
}

pub unsafe extern "win64" fn SQLSetCursorNameA(
    hstmt: SQLHANDLE,
    cursor_name: *const u8,
    name_len: SQLSMALLINT,
) -> SQLRETURN {
    SQLSetCursorName(hstmt, cursor_name, name_len)
}

pub unsafe extern "win64" fn SQLSetCursorNameW(
    hstmt: SQLHANDLE,
    cursor_name: *const u16,
    name_len: SQLSMALLINT,
) -> SQLRETURN {
    let name = read_sql_str_w(cursor_name, name_len as SQLINTEGER);
    let mut st = odbc_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(OdbcHandle::Stmt(s)) = st.handles.get_mut(&(hstmt as usize)) else {
        return SQL_INVALID_HANDLE;
    };
    s.cursor_name = name;
    SQL_SUCCESS
}

pub unsafe extern "win64" fn SQLGetCursorName(
    hstmt: SQLHANDLE,
    cursor_name: *mut u8,
    buf_len: SQLSMALLINT,
    name_len_ptr: *mut SQLSMALLINT,
) -> SQLRETURN {
    let name = {
        let st = odbc_state().lock().unwrap_or_else(|e| e.into_inner());
        let Some(OdbcHandle::Stmt(s)) = st.handles.get(&(hstmt as usize)) else {
            return SQL_INVALID_HANDLE;
        };
        s.cursor_name.clone()
    };
    let (_, n) = write_sql_str_a(&name, cursor_name, buf_len as i32);
    if !name_len_ptr.is_null() {
        std::ptr::write_unaligned(name_len_ptr, n as SQLSMALLINT);
    }
    SQL_SUCCESS
}

pub unsafe extern "win64" fn SQLGetCursorNameA(
    hstmt: SQLHANDLE,
    cursor_name: *mut u8,
    buf_len: SQLSMALLINT,
    name_len_ptr: *mut SQLSMALLINT,
) -> SQLRETURN {
    SQLGetCursorName(hstmt, cursor_name, buf_len, name_len_ptr)
}

pub unsafe extern "win64" fn SQLGetCursorNameW(
    hstmt: SQLHANDLE,
    cursor_name: *mut u16,
    buf_len: SQLSMALLINT,
    name_len_ptr: *mut SQLSMALLINT,
) -> SQLRETURN {
    let name = {
        let st = odbc_state().lock().unwrap_or_else(|e| e.into_inner());
        let Some(OdbcHandle::Stmt(s)) = st.handles.get(&(hstmt as usize)) else {
            return SQL_INVALID_HANDLE;
        };
        s.cursor_name.clone()
    };
    let (_, n) = write_sql_str_w(&name, cursor_name, buf_len as i32);
    if !name_len_ptr.is_null() {
        std::ptr::write_unaligned(name_len_ptr, n as SQLSMALLINT);
    }
    SQL_SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn odbc32_handle_lifecycle_sqlite_query_and_diagnostics() {
        unsafe {
            let mut henv: SQLHANDLE = std::ptr::null_mut();
            assert_eq!(SQLAllocHandle(SQL_HANDLE_ENV, std::ptr::null_mut(), &mut henv), SQL_SUCCESS);
            assert_eq!(
                SQLSetEnvAttr(henv, SQL_ATTR_ODBC_VERSION, SQL_OV_ODBC3 as SQLPOINTER, 0),
                SQL_SUCCESS
            );
            let mut ver: u32 = 0;
            let mut vlen: SQLINTEGER = 0;
            assert_eq!(
                SQLGetEnvAttr(henv, SQL_ATTR_ODBC_VERSION, &mut ver as *mut u32 as SQLPOINTER, 4, &mut vlen),
                SQL_SUCCESS
            );
            assert_eq!(ver as usize, SQL_OV_ODBC3);

            // Enumerate drivers -> finds built-in SQLite3 ODBC Driver
            let mut drv = [0u8; 64];
            let mut dlen = 0i16;
            assert_eq!(
                SQLDriversA(
                    henv,
                    SQL_FETCH_FIRST,
                    drv.as_mut_ptr(),
                    64,
                    &mut dlen,
                    std::ptr::null_mut(),
                    0,
                    std::ptr::null_mut(),
                ),
                SQL_SUCCESS
            );
            assert_eq!(&drv[..dlen as usize], odbccp32::BUILTIN_SQLITE_DRIVER.as_bytes());

            // Allocate connection and test missing driver diagnostics (IM002)
            let mut hdbc: SQLHANDLE = std::ptr::null_mut();
            assert_eq!(SQLAllocHandle(SQL_HANDLE_DBC, henv, &mut hdbc), SQL_SUCCESS);
            let bad_cs = b"Driver={NonExistentDriver};\0";
            assert_eq!(
                SQLDriverConnectA(
                    hdbc,
                    std::ptr::null_mut(),
                    bad_cs.as_ptr(),
                    SQL_NTS as i16,
                    std::ptr::null_mut(),
                    0,
                    std::ptr::null_mut(),
                    0,
                ),
                SQL_ERROR
            );
            let mut state = [0u8; 6];
            let mut native = 0i32;
            let mut msg = [0u8; 128];
            let mut mlen = 0i16;
            assert_eq!(
                SQLGetDiagRecA(
                    SQL_HANDLE_DBC,
                    hdbc,
                    1,
                    state.as_mut_ptr(),
                    &mut native,
                    msg.as_mut_ptr(),
                    128,
                    &mut mlen,
                ),
                SQL_SUCCESS
            );
            assert_eq!(&state[..5], b"IM002");

            // Connect to built-in SQLite3 in-memory database and run real SQL
            let good_cs = b"Driver={SQLite3 ODBC Driver};Database=:memory:;\0";
            assert_eq!(
                SQLDriverConnectA(
                    hdbc,
                    std::ptr::null_mut(),
                    good_cs.as_ptr(),
                    SQL_NTS as i16,
                    std::ptr::null_mut(),
                    0,
                    std::ptr::null_mut(),
                    0,
                ),
                SQL_SUCCESS
            );

            let mut hstmt: SQLHANDLE = std::ptr::null_mut();
            assert_eq!(SQLAllocHandle(SQL_HANDLE_STMT, hdbc, &mut hstmt), SQL_SUCCESS);
            assert_eq!(
                SQLExecDirectA(
                    hstmt,
                    b"CREATE TABLE scores(id INTEGER, player TEXT);\0".as_ptr(),
                    SQL_NTS,
                ),
                SQL_SUCCESS
            );
            assert_eq!(
                SQLExecDirectA(
                    hstmt,
                    b"INSERT INTO scores VALUES(1, 'Alice'), (2, 'Bob');\0".as_ptr(),
                    SQL_NTS,
                ),
                SQL_SUCCESS
            );
            assert_eq!(
                SQLExecDirectA(
                    hstmt,
                    b"SELECT id, player FROM scores ORDER BY id;\0".as_ptr(),
                    SQL_NTS,
                ),
                SQL_SUCCESS
            );
            let mut ncols = 0i16;
            assert_eq!(SQLNumResultCols(hstmt, &mut ncols), SQL_SUCCESS);
            assert_eq!(ncols, 2);

            assert_eq!(SQLFetch(hstmt), SQL_SUCCESS);
            let mut id_val = 0i32;
            let mut ind = 0isize;
            assert_eq!(
                SQLGetData(hstmt, 1, SQL_C_LONG, &mut id_val as *mut i32 as SQLPOINTER, 4, &mut ind),
                SQL_SUCCESS
            );
            assert_eq!(id_val, 1);
            let mut name_buf = [0u8; 32];
            assert_eq!(
                SQLGetData(hstmt, 2, SQL_C_CHAR, name_buf.as_mut_ptr() as SQLPOINTER, 32, &mut ind),
                SQL_SUCCESS
            );
            assert_eq!(&name_buf[..ind as usize], b"Alice");

            assert_eq!(SQLFetch(hstmt), SQL_SUCCESS);
            assert_eq!(
                SQLGetData(hstmt, 2, SQL_C_CHAR, name_buf.as_mut_ptr() as SQLPOINTER, 32, &mut ind),
                SQL_SUCCESS
            );
            assert_eq!(&name_buf[..ind as usize], b"Bob");
            assert_eq!(SQLFetch(hstmt), SQL_NO_DATA);

            assert_eq!(SQLFreeHandle(SQL_HANDLE_STMT, hstmt), SQL_SUCCESS);
            assert_eq!(SQLDisconnect(hdbc), SQL_SUCCESS);
            assert_eq!(SQLFreeHandle(SQL_HANDLE_DBC, hdbc), SQL_SUCCESS);
            assert_eq!(SQLFreeHandle(SQL_HANDLE_ENV, henv), SQL_SUCCESS);
        }
    }

    #[test]
    fn exports_present_in_odbc32_table() {
        for sym in [
            "SQLAllocHandle",
            "SQLFreeHandle",
            "SQLSetEnvAttr",
            "SQLGetEnvAttr",
            "SQLDriversA",
            "SQLDriversW",
            "SQLDataSourcesA",
            "SQLDataSourcesW",
            "SQLGetDiagRecA",
            "SQLGetDiagRecW",
            "SQLDriverConnectA",
            "SQLDriverConnectW",
            "SQLConnectA",
            "SQLConnectW",
            "SQLDisconnect",
            "SQLExecDirectA",
            "SQLExecDirectW",
            "SQLFetch",
            "SQLGetData",
            "SQLNumResultCols",
        ] {
            assert!(
                crate::lookup("odbc32.dll", sym).is_some(),
                "missing odbc32.dll!{sym}"
            );
        }
    }
}
