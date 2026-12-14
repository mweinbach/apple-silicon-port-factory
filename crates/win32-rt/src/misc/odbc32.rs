// Ported from Wine 12.0-rc2 dlls/odbc32/{odbc32.spec,proxyodbc.c} and
// include/{sql.h,sqlext.h,sqltypes.h,sqlucode.h} (LGPL-2.1-or-later).
// Copyright 1999 Xiang Li, Corel Corporation. See THIRD_PARTY_NOTICES.md.
//! `odbc32.dll`: ODBC 3.x Driver Manager (`SQLAllocHandle`, `SQLFreeHandle`,
//! `SQLSetEnvAttr`, `SQLGetEnvAttr`, `SQLDriversA/W`, `SQLDataSourcesA/W`,
//! `SQLGetDiagRecA/W`, `SQLDriverConnectA/W`, `SQLConnectA/W`, `SQLDisconnect`,
//! `SQLPrepareA/W`, `SQLExecute`, `SQLExecDirectA/W`, `SQLBindParameter`,
//! `SQLBindCol`, `SQLFetch`, `SQLFetchScroll`, `SQLGetData`, `SQLNumResultCols`,
//! `SQLRowCount`, `SQLDescribeColA/W`, `SQLColAttributeA/W`, `SQLGetInfoA/W`,
//! `SQLEndTran`, `SQLTablesA/W`, `SQLColumnsA/W`, etc.) with a live built-in
//! `SQLite3 ODBC Driver` backed by `crate::misc::winsqlite3`.

use std::collections::HashMap;
use std::ffi::{c_void, CStr, CString};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

use crate::misc::odbccp32;
use crate::misc::winsqlite3;
use crate::strings::{read_ansi_bytes_z, read_wide_units_z};

mod input;
use input::{
    SQL_ATTR_PARAM_BIND_OFFSET_PTR, SQL_ATTR_PARAM_BIND_TYPE, SQL_ATTR_PARAM_OPERATION_PTR,
};
mod descriptors;
use descriptors::{
    SQL_ATTR_ENABLE_AUTO_IPD, SQL_ATTR_IMP_PARAM_DESC, SQL_ATTR_IMP_ROW_DESC,
    SQL_DESC_NUM_PREC_RADIX, SQL_DESC_PARAMETER_TYPE,
};
mod metadata;
mod parameters;
pub use parameters::SQLDescribeParam;
// @exports SQLDescribeParam

mod rowset;
pub use rowset::SQLBulkOperations;
use rowset::{
    MAX_ROWSET, SQL_ATTR_RETRIEVE_DATA, SQL_ATTR_ROW_BIND_OFFSET_PTR, SQL_ATTR_ROW_BIND_TYPE,
    SQL_ATTR_USE_BOOKMARKS, SQL_UB_VARIABLE,
};
// @exports SQLBulkOperations

mod catalog;
pub use catalog::*;
// @exports SQLColumnPrivileges SQLColumnPrivilegesA SQLColumnPrivilegesW
// @exports SQLProcedureColumns SQLProcedureColumnsA SQLProcedureColumnsW
// @exports SQLProcedures SQLProceduresA SQLProceduresW
// @exports SQLTablePrivileges SQLTablePrivilegesA SQLTablePrivilegesW

mod perf;
mod odbc157;
mod msg187;
// @exports PostODBCComponentError PostODBCError
pub use msg187::{PostODBCComponentError, PostODBCError};
// @exports LockHandle
pub use odbc157::LockHandle;
mod retail;
// @exports CursorLibTransact ODBCInternalConnectW ODBCQualifyFileDSNW
// @exports PostComponentError SearchStatusCode VFreeErrors ValidateErrorQueue
pub use retail::{
    CursorLibTransact, ODBCInternalConnectW, ODBCQualifyFileDSNW, PostComponentError,
    SearchStatusCode, VFreeErrors, ValidateErrorQueue,
};

// Shared dynamic-tracing flag (Microsoft Learn "Tracing" / "Dynamic Tracing",
// MinGW lib32/odbc32.def data export, Wine odbc32.spec #300).
static ODBC_SHARED_TRACE_FLAG: AtomicU32 = AtomicU32::new(0);

// Wine 12 spells #86 without the C in ODBC. Keep the Windows name as
// the ordinal owner and share its exact address with the spec spelling.
pub static EXTRA_EXPORTS: &[crate::Export] = &[
    crate::Export {
        name: "ODBSetTryWaitValue",
        ptr: crate::Ptr(ODBCSetTryWaitValue as *const ()),
    },
    crate::Export {
        name: "ODBCSharedTraceFlag",
        ptr: crate::Ptr(&ODBC_SHARED_TRACE_FLAG as *const AtomicU32 as *const ()),
    },
];

pub static ORDINALS: &[(u16, &str)] = &[
    (85, "CursorLibTransact"),
    (301, "ODBCQualifyFileDSNW"),
    (1, "SQLAllocConnect"),
    (2, "SQLAllocEnv"),
    (3, "SQLAllocStmt"),
    (4, "SQLBindCol"),
    (5, "SQLCancel"),
    (6, "SQLColAttributes"),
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
    (22, "SQLSetParam"),
    (23, "SQLTransact"),
    (24, "SQLAllocHandle"),
    (25, "SQLBindParam"),
    (26, "SQLCloseCursor"),
    (27, "SQLColAttribute"),
    (28, "SQLCopyDesc"),
    (29, "SQLEndTran"),
    (30, "SQLFetchScroll"),
    (31, "SQLFreeHandle"),
    (32, "SQLGetConnectAttr"),
    (33, "SQLGetDescField"),
    (34, "SQLGetDescRec"),
    (35, "SQLGetDiagField"),
    (36, "SQLGetDiagRec"),
    (37, "SQLGetEnvAttr"),
    (38, "SQLGetStmtAttr"),
    (39, "SQLSetConnectAttr"),
    (40, "SQLColumns"),
    (41, "SQLDriverConnect"),
    (42, "SQLGetConnectOption"),
    (43, "SQLGetData"),
    (44, "SQLGetFunctions"),
    (45, "SQLGetInfo"),
    (46, "SQLGetStmtOption"),
    (47, "SQLGetTypeInfo"),
    (48, "SQLParamData"),
    (49, "SQLPutData"),
    (50, "SQLSetConnectOption"),
    (51, "SQLSetStmtOption"),
    (52, "SQLSpecialColumns"),
    (53, "SQLStatistics"),
    (54, "SQLTables"),
    (55, "SQLBrowseConnect"),
    (56, "SQLColumnPrivileges"),
    (57, "SQLDataSources"),
    (58, "SQLDescribeParam"),
    (59, "SQLExtendedFetch"),
    (60, "SQLForeignKeys"),
    (61, "SQLMoreResults"),
    (62, "SQLNativeSql"),
    (63, "SQLNumParams"),
    (64, "SQLParamOptions"),
    (65, "SQLPrimaryKeys"),
    (66, "SQLProcedureColumns"),
    (67, "SQLProcedures"),
    (68, "SQLSetPos"),
    (69, "SQLSetScrollOptions"),
    (70, "SQLTablePrivileges"),
    (71, "SQLDrivers"),
    (72, "SQLBindParameter"),
    (73, "SQLSetDescField"),
    (74, "SQLSetDescRec"),
    (75, "SQLSetEnvAttr"),
    (76, "SQLSetStmtAttr"),
    (77, "SQLAllocHandleStd"),
    (78, "SQLBulkOperations"),
    (79, "CloseODBCPerfData"),
    (80, "CollectODBCPerfData"),
    (84, "ODBCGetTryWaitValue"),
    (86, "ODBCSetTryWaitValue"),
    (106, "SQLColAttributesW"),
    (107, "SQLConnectW"),
    (108, "SQLDescribeColW"),
    (110, "SQLErrorW"),
    (111, "SQLExecDirectW"),
    (117, "SQLGetCursorNameW"),
    (119, "SQLPrepareW"),
    (121, "SQLSetCursorNameW"),
    (127, "SQLColAttributeW"),
    (132, "SQLGetConnectAttrW"),
    (133, "SQLGetDescFieldW"),
    (134, "SQLGetDescRecW"),
    (135, "SQLGetDiagFieldW"),
    (136, "SQLGetDiagRecW"),
    (138, "SQLGetStmtAttrW"),
    (139, "SQLSetConnectAttrW"),
    (140, "SQLColumnsW"),
    (141, "SQLDriverConnectW"),
    (142, "SQLGetConnectOptionW"),
    (145, "SQLGetInfoW"),
    (147, "SQLGetTypeInfoW"),
    (150, "SQLSetConnectOptionW"),
    (152, "SQLSpecialColumnsW"),
    (153, "SQLStatisticsW"),
    (154, "SQLTablesW"),
    (155, "SQLBrowseConnectW"),
    (156, "SQLColumnPrivilegesW"),
    (157, "SQLDataSourcesW"),
    (160, "SQLForeignKeysW"),
    (162, "SQLNativeSqlW"),
    (165, "SQLPrimaryKeysW"),
    (166, "SQLProcedureColumnsW"),
    (167, "SQLProceduresW"),
    (170, "SQLTablePrivilegesW"),
    (171, "SQLDriversW"),
    (173, "SQLSetDescFieldW"),
    (176, "SQLSetStmtAttrW"),
    (206, "SQLColAttributesA"),
    (207, "SQLConnectA"),
    (208, "SQLDescribeColA"),
    (210, "SQLErrorA"),
    (211, "SQLExecDirectA"),
    (217, "SQLGetCursorNameA"),
    (219, "SQLPrepareA"),
    (221, "SQLSetCursorNameA"),
    (227, "SQLColAttributeA"),
    (232, "SQLGetConnectAttrA"),
    (233, "SQLGetDescFieldA"),
    (234, "SQLGetDescRecA"),
    (235, "SQLGetDiagFieldA"),
    (236, "SQLGetDiagRecA"),
    (238, "SQLGetStmtAttrA"),
    (239, "SQLSetConnectAttrA"),
    (240, "SQLColumnsA"),
    (241, "SQLDriverConnectA"),
    (242, "SQLGetConnectOptionA"),
    (245, "SQLGetInfoA"),
    (247, "SQLGetTypeInfoA"),
    (250, "SQLSetConnectOptionA"),
    (252, "SQLSpecialColumnsA"),
    (253, "SQLStatisticsA"),
    (254, "SQLTablesA"),
    (255, "SQLBrowseConnectA"),
    (256, "SQLColumnPrivilegesA"),
    (257, "SQLDataSourcesA"),
    (260, "SQLForeignKeysA"),
    (262, "SQLNativeSqlA"),
    (265, "SQLPrimaryKeysA"),
    (266, "SQLProcedureColumnsA"),
    (267, "SQLProceduresA"),
    (270, "SQLTablePrivilegesA"),
    (271, "SQLDriversA"),
    (273, "SQLSetDescFieldA"),
    (276, "SQLSetStmtAttrA"),
    (300, "ODBCSharedTraceFlag"),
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

// Windows SDK sqlext.h and the Windows ODBC32 export directory. Wine
// 12.0-rc2's untyped #86 stub omits the C in ODBC. Keep the Windows name.
// The setting lives in the virtual installer profile (Microsoft KB168250).
pub unsafe extern "win64" fn ODBCGetTryWaitValue() -> u32 {
    odbccp32::retry_wait_seconds()
}

pub unsafe extern "win64" fn ODBCSetTryWaitValue(seconds: u32) -> crate::types::BOOL {
    odbccp32::set_retry_wait_seconds(seconds);
    crate::types::TRUE
}

// Win32 Extensible Performance Counter provider exports (winperf.h:
// PM_OPEN_PROC, PM_COLLECT_PROC, PM_CLOSE_PROC; ordinals #79 and #80).
pub unsafe extern "win64" fn OpenODBCPerfData(lp_device_names: crate::types::LPCWSTR) -> u32 {
    perf::open(lp_device_names)
}

pub unsafe extern "win64" fn CollectODBCPerfData(
    lp_value_name: crate::types::LPCWSTR,
    lpp_data: *mut *mut c_void,
    lpcb_total_bytes: *mut u32,
    lp_num_object_types: *mut u32,
) -> u32 {
    perf::collect(lp_value_name, lpp_data, lpcb_total_bytes, lp_num_object_types)
}

pub unsafe extern "win64" fn CloseODBCPerfData() -> u32 {
    perf::close()
}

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

const SQL_ATTR_METADATA_ID: SQLINTEGER = 10014;
pub const SQL_ATTR_AUTOCOMMIT: SQLINTEGER = 102;
pub const SQL_ATTR_LOGIN_TIMEOUT: SQLINTEGER = 103;
pub const SQL_ATTR_TRACE: SQLINTEGER = 104;
pub const SQL_ATTR_TRACEFILE: SQLINTEGER = 105;
pub const SQL_OPT_TRACE_OFF: usize = 0;
pub const SQL_OPT_TRACE_ON: usize = 1;
const SQL_OPT_TRACE_FILE_DEFAULT: &str = "\\SQL.LOG";
const SQL_MAX_OPTION_STRING_LENGTH: SQLINTEGER = 256;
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
const SQL_C_BIT: SQLSMALLINT = -7;
const SQL_C_TINYINT: SQLSMALLINT = -6;
const SQL_C_STINYINT: SQLSMALLINT = -26;
const SQL_C_UTINYINT: SQLSMALLINT = -28;
const SQL_C_USHORT: SQLSMALLINT = -17;

pub const SQL_NULLABLE_UNKNOWN: SQLSMALLINT = 2;

pub const SQL_DIAG_RETURNCODE: SQLSMALLINT = 1;
pub const SQL_DIAG_NUMBER: SQLSMALLINT = 2;
pub const SQL_DIAG_ROW_COUNT: SQLSMALLINT = 3;
pub const SQL_DIAG_SQLSTATE: SQLSMALLINT = 4;
pub const SQL_DIAG_NATIVE: SQLSMALLINT = 5;
pub const SQL_DIAG_MESSAGE_TEXT: SQLSMALLINT = 6;
const SQL_DIAG_ROW_NUMBER: SQLSMALLINT = -1248;
const SQL_DIAG_COLUMN_NUMBER: SQLSMALLINT = -1247;

// ---------------------------------------------------------------------------
// Internal handle objects & diagnostics
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct DiagRecord {
    sqlstate: [u8; 5],
    native_error: i32,
    row: SQLLEN,
    column: SQLINTEGER,
    return_code: SQLRETURN,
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
            row: -1,
            column: -1,
            return_code: if state.starts_with("01") { SQL_SUCCESS_WITH_INFO } else { SQL_ERROR },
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
    metadata_id: bool,
    trace_override: Option<bool>,
    trace_file: Option<String>,
    conn_str: String,
    browse_driver: Option<String>,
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
    len_ptr: usize,
}

#[derive(Clone)]
struct BoundParam {
    value_type: SQLSMALLINT,
    param_ptr: usize,
    buf_len: SQLLEN,
    ind_ptr: usize,
    len_ptr: usize,
}

#[derive(Clone, Debug)]
enum CellVal {
    Null,
    Int(i64),
    Float(f64),
    Text(String),
    Blob(Vec<u8>),
}

#[derive(Debug, Default)]
struct ColMeta {
    name: String,
    sql_type: SQLSMALLINT,
    col_size: SQLULEN,
    base_column: String,
    base_table: String,
}

struct StmtHandle {
    dbc_id: usize,
    cursor_name: String,
    prepared_sql: Option<String>,
    prepared_columns: Option<Vec<ColMeta>>,
    // SQLDescribeParam and SQLNumParams apply to the last direct execution
    // too. Catalog queries have their own private markers.
    last_direct: Option<(String, i32)>,
    pending: Option<PendingExecution>,
    get_data: Option<ColumnRead>,
    cols: Vec<ColMeta>,
    rows: Vec<Vec<CellVal>>,
    row_cursor: isize, // -1 before first row
    rowset: rowset::Rowset,
    row_count: SQLLEN,
    batch_counts: std::collections::VecDeque<SQLLEN>,
    automatic: [usize; 4],
    metadata_version: u64,
    attrs: HashMap<SQLINTEGER, usize>,
    diag: Vec<DiagRecord>,
}

impl StmtHandle {
    fn reset_cursor(&mut self) {
        self.metadata_version = self.metadata_version.wrapping_add(1);
        self.prepared_columns = None;
        self.get_data = None;
        self.rows.clear();
        self.cols.clear();
        self.row_cursor = -1;
        self.rowset = rowset::Rowset::default();
        self.row_count = -1;
        self.batch_counts.clear();
    }

    fn error(&mut self, state: &str, message: &str) -> SQLRETURN {
        self.diag.push(DiagRecord::new(state, 0, message));
        SQL_ERROR
    }
}

struct DescHandle {
    dbc_id: usize,
    automatic: Option<descriptors::Automatic>,
    cached_version: Option<u64>,
    data: DescriptorData,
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
    process_trace: bool,
    shared_trace_snapshot: u32,
    trace_file: String,
}

impl OdbcState {
    fn new() -> Self {
        let shared = ODBC_SHARED_TRACE_FLAG.load(Ordering::Relaxed);
        Self {
            next_id: 0x0DBC_0001,
            handles: HashMap::new(),
            process_trace: shared != 0,
            shared_trace_snapshot: shared,
            trace_file: SQL_OPT_TRACE_FILE_DEFAULT.to_string(),
        }
    }

    fn effective_process_trace(&mut self) -> bool {
        let shared = ODBC_SHARED_TRACE_FLAG.load(Ordering::Relaxed);
        if shared != self.shared_trace_snapshot {
            self.shared_trace_snapshot = shared;
            self.process_trace = shared != 0;
        }
        self.process_trace
    }

    fn set_process_trace(&mut self, enabled: bool) {
        self.shared_trace_snapshot = ODBC_SHARED_TRACE_FLAG.load(Ordering::Relaxed);
        self.process_trace = enabled;
    }

    fn alloc(&mut self, h: OdbcHandle) -> SQLHANDLE {
        let id = self.next_id;
        self.next_id += 1;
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
    [odbccp32::BUILTIN_SQLITE_DRIVER, "SQLite ODBC Driver", "SQLite", "SQLite3"]
        .iter()
        .any(|driver| name.eq_ignore_ascii_case(driver))
}

// ---------------------------------------------------------------------------
// Handle allocation & deallocation
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn SQLAllocHandle(
    handle_type: SQLSMALLINT,
    input_handle: SQLHANDLE,
    output_handle: *mut SQLHANDLE,
) -> SQLRETURN {
    let _parent = match handle_type {
        SQL_HANDLE_DBC => Some(odbc157::lock_handle_guard(input_handle, SQL_HANDLE_ENV)),
        SQL_HANDLE_STMT | SQL_HANDLE_DESC => Some(odbc157::lock_handle_guard(input_handle, SQL_HANDLE_DBC)),
        _ => None,
    };
    if output_handle.is_null() || !metadata::writable(output_handle as usize, size_of::<SQLHANDLE>()) {
        return SQL_ERROR;
    }
    std::ptr::write_unaligned(output_handle, std::ptr::null_mut());
    let mut st = odbc_state().lock().unwrap_or_else(|e| e.into_inner());
    // LockHandle returns void. Refuse exhaustion here, before publishing a
    // handle whose lock could silently fail. Statements also own four descriptors.
    let needed = if handle_type == SQL_HANDLE_STMT { 5 } else { 1 };
    if st.handles.len() > odbc157::MAX_HANDLES - needed || st.next_id.checked_add(needed).is_none() {
        return SQL_ERROR;
    }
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
            if env.odbc_version == 0 {
                env.diag.push(DiagRecord::new("HY010", 0, "Set the ODBC version before allocating a connection"));
                return SQL_ERROR;
            }
            let h = st.alloc(OdbcHandle::Dbc(DbcHandle {
                env_id,
                connected: false,
                autocommit: true,
                login_timeout: 15,
                access_mode: 0,
                metadata_id: false,
                trace_override: None,
                trace_file: None,
                conn_str: String::new(),
                browse_driver: None,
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
            if !dbc.connected {
                dbc.diag.push(DiagRecord::new("08003", 0, "Connection not open"));
                return SQL_ERROR;
            }
            let metadata_id = usize::from(dbc.metadata_id);
            let h = st.alloc(OdbcHandle::Stmt(StmtHandle {
                dbc_id,
                cursor_name: String::new(),
                prepared_sql: None,
                prepared_columns: None,
                last_direct: None,
                pending: None,
                get_data: None,
                cols: Vec::new(),
                rows: Vec::new(),
                row_cursor: -1,
                rowset: rowset::Rowset::default(),
                row_count: -1,
                batch_counts: std::collections::VecDeque::new(),
                automatic: [0; 4],
                metadata_version: 0,
                attrs: HashMap::from([(SQL_ATTR_METADATA_ID, metadata_id)]),
                diag: Vec::new(),
            }));
            descriptors::allocate(&mut st, h as usize, dbc_id);
            std::ptr::write_unaligned(output_handle, h);
            SQL_SUCCESS
        }
        SQL_HANDLE_DESC => {
            let dbc_id = input_handle as usize;
            let Some(OdbcHandle::Dbc(dbc)) = st.handles.get_mut(&dbc_id) else {
                return SQL_INVALID_HANDLE;
            };
            dbc.diag.clear();
            if !dbc.connected {
                dbc.diag.push(DiagRecord::new("08003", 0, "Connection not open"));
                return SQL_ERROR;
            }
            let h = st.alloc(OdbcHandle::Desc(DescHandle {
                dbc_id,
                automatic: None,
                cached_version: None,
                data: DescriptorData::default(),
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
    let _hlock = odbc157::lock_handle_guard(handle, handle_type);
    let id = handle as usize;
    let mut st = odbc_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(existing_type) = st.handles.get(&id).map(|h| h.handle_type()) else {
        return SQL_INVALID_HANDLE;
    };
    if existing_type != handle_type {
        return SQL_INVALID_HANDLE;
    }
    if retirement_blocked(&mut st, id) {
        return SQL_ERROR;
    }
    match st.handles.get_mut(&id) {
        Some(OdbcHandle::Stmt(stmt)) if stmt.pending.is_some() => {
            stmt.diag.clear();
            return stmt.error("HY010", "Parameter input is pending");
        }
        Some(OdbcHandle::Dbc(dbc)) if dbc.connected => {
            dbc.diag.clear();
            dbc.diag.push(DiagRecord::new("HY010", 0, "Disconnect before freeing a connection"));
            return SQL_ERROR;
        }
        _ => {}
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
    if handle_type == SQL_HANDLE_DESC {
        if let Some(OdbcHandle::Desc(desc)) = st.handles.get_mut(&id) {
            if desc.automatic.is_some() {
                desc.diag.clear();
                return desc_error(desc, "HY017", "Cannot free an automatic descriptor");
            }
        }
        if descriptors::pending(&st, id) {
            if let Some(OdbcHandle::Desc(desc)) = st.handles.get_mut(&id) {
                desc.diag.clear();
                return desc_error(desc, "HY010", "Descriptor has pending parameter input");
            }
        }
        // Revert every referencing statement to its implicit descriptor.
        for item in st.handles.values_mut() {
            if let OdbcHandle::Stmt(stmt) = item {
                for attr in [SQL_ATTR_APP_ROW_DESC, SQL_ATTR_APP_PARAM_DESC] {
                    if stmt.attrs.get(&attr) == Some(&id) {
                        stmt.attrs.remove(&attr);
                    }
                }
            }
        }
    }
    let mut retired = vec![id];
    let removed = st.handles.remove(&id);
    if let Some(OdbcHandle::Stmt(stmt)) = &removed {
        for descriptor in stmt.automatic {
            st.handles.remove(&descriptor);
            retired.push(descriptor);
        }
    }
    if handle_type == SQL_HANDLE_DBC {
        remove_connection_children(&mut st, id, &mut retired);
    }
    odbc157::retire_handles(&retired);
    drop(st);
    if let Some(OdbcHandle::Dbc(dbc)) = removed {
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
    let _hlock = odbc157::lock_handle_guard(hstmt, SQL_HANDLE_STMT);
    match option {
        SQL_DROP => SQLFreeHandle(SQL_HANDLE_STMT, hstmt),
        SQL_CLOSE => close_cursor(hstmt, false),
        SQL_UNBIND => {
            let mut st = odbc_state().lock().unwrap_or_else(|e| e.into_inner());
            let Some(OdbcHandle::Stmt(s)) = st.handles.get_mut(&(hstmt as usize)) else {
                return SQL_INVALID_HANDLE;
            };
            s.diag.clear();
            if s.pending.is_some() {
                return s.error("HY010", "Parameter input is pending");
            }
            // SQL_UNBIND resets SQL_DESC_COUNT, which excludes bookmark 0.
            let id = s.active(SQL_ATTR_APP_ROW_DESC);
            if let Err(rc) = descriptors::check_binding(&mut st, hstmt as usize, id) {
                return rc;
            }
            let Some(OdbcHandle::Desc(desc)) = st.handles.get_mut(&id) else {
                return SQL_INVALID_HANDLE;
            };
            desc.data.records.clear();
            SQL_SUCCESS
        }
        SQL_RESET_PARAMS => {
            let mut st = odbc_state().lock().unwrap_or_else(|e| e.into_inner());
            let Some(OdbcHandle::Stmt(s)) = st.handles.get_mut(&(hstmt as usize)) else {
                return SQL_INVALID_HANDLE;
            };
            s.diag.clear();
            if s.pending.is_some() {
                return s.error("HY010", "Parameter input is pending");
            }
            let apd = s.active(SQL_ATTR_APP_PARAM_DESC);
            let ipd = s.active(SQL_ATTR_IMP_PARAM_DESC);
            if let Err(rc) = descriptors::check_binding(&mut st, hstmt as usize, apd) {
                return rc;
            }
            for id in [apd, ipd] {
                let Some(OdbcHandle::Desc(desc)) = st.handles.get_mut(&id) else {
                    return SQL_INVALID_HANDLE;
                };
                desc.data.records.clear();
            }
            SQL_SUCCESS
        }
        _ => statement_error(hstmt, "HY092", "Invalid SQLFreeStmt option"),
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
    let _hlock = odbc157::lock_handle_guard(henv, SQL_HANDLE_ENV);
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
    let _hlock = odbc157::lock_handle_guard(henv, SQL_HANDLE_ENV);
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

// Explicit ODBC application descriptors store guest addresses, not copies of
// pointed-to data. Interpreter access is always unaligned, including SQLLEN.
const SQL_ATTR_APP_ROW_DESC: i32 = 10010;
const SQL_ATTR_APP_PARAM_DESC: i32 = 10011;
const SQL_DESC_COUNT: i16 = 1001;
const SQL_DESC_TYPE: i16 = 1002;
const SQL_DESC_LENGTH: i16 = 1003;
const SQL_DESC_OCTET_LENGTH_PTR: i16 = 1004;
const SQL_DESC_PRECISION: i16 = 1005;
const SQL_DESC_SCALE: i16 = 1006;
const SQL_DESC_DATETIME_INTERVAL_CODE: i16 = 1007;
const SQL_DESC_NULLABLE: i16 = 1008;
const SQL_DESC_INDICATOR_PTR: i16 = 1009;
const SQL_DESC_DATA_PTR: i16 = 1010;
const SQL_DESC_NAME: i16 = 1011;
const SQL_DESC_UNNAMED: i16 = 1012;
const SQL_DESC_OCTET_LENGTH: i16 = 1013;
const SQL_DESC_ALLOC_TYPE: i16 = 1099;
const SQL_DESC_CONCISE_TYPE: i16 = 2;
const SQL_DESC_ARRAY_SIZE: i16 = 20;
const SQL_DESC_ARRAY_STATUS_PTR: i16 = 21;
const SQL_DESC_BIND_OFFSET_PTR: i16 = 24;
const SQL_DESC_BIND_TYPE: i16 = 25;
const SQL_DESC_ROWS_PROCESSED_PTR: i16 = 34;

#[derive(Clone, Default)]
struct DescRecord {
    data_type: i16,
    subtype: i16,
    length: usize,
    octets: isize,
    precision: i16,
    scale: i16,
    data_ptr: usize,
    length_ptr: usize,
    indicator_ptr: usize,
    name: String,
    base_column: String,
    base_table: String,
    parameter_type: i16,
    radix: i32,
    suspended: bool,
}

impl DescRecord {
    fn bound(&self) -> bool {
        !self.suspended && (self.data_ptr != 0 || self.indicator_ptr != 0 || self.length_ptr != 0)
    }

    fn concise_type(&self) -> i16 {
        match (self.data_type, self.subtype) {
            (9, 1..=3) => 90 + self.subtype,
            (10, 1..=13) => 100 + self.subtype,
            _ => self.data_type,
        }
    }

    fn set_concise_type(&mut self, kind: i16) {
        (self.data_type, self.subtype) = match kind {
            91..=93 => (9, kind - 90),
            101..=113 => (10, kind - 100),
            _ => (kind, 0),
        };
    }
}

#[derive(Clone, Default)]
struct DescriptorData {
    records: Vec<DescRecord>,
    bookmark: Option<DescRecord>, // record zero is outside SQL_DESC_COUNT
    array_size: usize, // zero-initialized descriptors default to one row
    bind_offset_ptr: usize,
    bind_type: usize,
    array_status_ptr: usize,
    rows_processed_ptr: usize,
}

impl DescriptorData {
    fn resize(&mut self, count: usize) {
        self.records.resize_with(count, DescRecord::application);
    }

    fn record(&self, number: usize) -> Option<&DescRecord> {
        if number == 0 {
            self.bookmark.as_ref()
        } else {
            self.records.get(number - 1)
        }
    }

    fn record_mut(&mut self, number: usize) -> &mut DescRecord {
        if number == 0 {
            return self.bookmark.get_or_insert_with(DescRecord::application);
        }
        if self.records.len() < number {
            self.resize(number);
        }
        &mut self.records[number - 1]
    }

    fn bound_rows(&self) -> HashMap<u16, BoundCol> {
        self.bookmark
            .iter()
            .map(|rec| (0, rec))
            .chain(self.records.iter().enumerate().map(|(i, rec)| ((i + 1) as u16, rec)))
            .filter(|(_, rec)| rec.bound())
            .map(|(number, rec)| {
                (number, BoundCol {
                    target_type: rec.concise_type(),
                    target_ptr: rec.data_ptr,
                    buf_len: rec.octets,
                    ind_ptr: rec.indicator_ptr,
                    len_ptr: rec.length_ptr,
                })
            })
            .collect()
    }

    fn bound_parameters(&self) -> HashMap<u16, BoundParam> {
        self.records
            .iter()
            .enumerate()
            .filter_map(|(i, rec)| {
                if !rec.bound() {
                    return None;
                }
                Some((
                    (i + 1) as u16,
                    BoundParam {
                        value_type: rec.concise_type(),
                        param_ptr: rec.data_ptr,
                        buf_len: rec.octets,
                        ind_ptr: rec.indicator_ptr,
                        len_ptr: rec.length_ptr,
                    },
                ))
            })
            .collect()
    }
}

fn descriptor_data(state: &OdbcState, hstmt: SQLHANDLE, attribute: i32) -> Option<&DescriptorData> {
    let OdbcHandle::Stmt(stmt) = state.handles.get(&(hstmt as usize))? else {
        return None;
    };
    let id = stmt.active(attribute);
    let OdbcHandle::Desc(desc) = state.handles.get(&id)? else {
        return None;
    };
    Some(&desc.data)
}

fn desc_error(desc: &mut DescHandle, state: &str, message: &str) -> SQLRETURN {
    desc.diag.push(DiagRecord::new(state, 0, message));
    SQL_ERROR
}

pub unsafe extern "win64" fn SQLCopyDesc(source: SQLHANDLE, target: SQLHANDLE) -> SQLRETURN {
    // Simultaneous A -> B and B -> A copies take the same lock order.
    let _first = odbc157::lock_handle_guard(source.min(target), SQL_HANDLE_DESC);
    let _second = odbc157::lock_handle_guard(source.max(target), SQL_HANDLE_DESC);
    let mut state = odbc_state().lock().unwrap_or_else(|e| e.into_inner());
    if !matches!(state.handles.get(&(target as usize)), Some(OdbcHandle::Desc(_))) {
        return SQL_INVALID_HANDLE;
    }
    let src = match descriptors::access(&mut state, source as usize, 0, Some(SQL_DESC_COUNT), false) {
        Ok(d) => d,
        Err(rc) => {
            // SQLCopyDesc diagnostics belong to the target descriptor.
            if rc != SQL_INVALID_HANDLE && source != target {
                let messages = match state.handles.get_mut(&(source as usize)) {
                    Some(OdbcHandle::Desc(d)) => std::mem::take(&mut d.diag),
                    _ => return SQL_INVALID_HANDLE,
                };
                if let Some(OdbcHandle::Desc(d)) = state.handles.get_mut(&(target as usize)) {
                    d.diag = messages;
                }
            }
            return rc;
        }
    };
    let data = src.data.clone();
    let dst = match descriptors::access(&mut state, target as usize, 0, Some(SQL_DESC_COUNT), true) {
        Ok(d) => d,
        Err(rc) => return rc,
    };
    dst.data = data;
    SQL_SUCCESS
}

pub unsafe extern "win64" fn SQLSetDescRec(
    descriptor: SQLHANDLE,
    number: SQLSMALLINT,
    data_type: SQLSMALLINT,
    subtype: SQLSMALLINT,
    length: SQLLEN,
    precision: SQLSMALLINT,
    scale: SQLSMALLINT,
    data: SQLPOINTER,
    length_ptr: *mut SQLLEN,
    indicator: *mut SQLLEN,
) -> SQLRETURN {
    let _hlock = odbc157::lock_handle_guard(descriptor, SQL_HANDLE_DESC);
    let mut state = odbc_state().lock().unwrap_or_else(|e| e.into_inner());
    let desc = match descriptors::access(&mut state, descriptor as usize, number, None, true) {
        Ok(d) => d,
        Err(rc) => return rc,
    };
    if number < 0 {
        return desc_error(desc, "07009", "Invalid descriptor index");
    }
    if length < 0 {
        return desc_error(desc, "HY090", "Negative octet length");
    }
    if (data_type == 9 && !(1..=3).contains(&subtype))
        || (data_type == 10 && !(1..=13).contains(&subtype))
    {
        return desc_error(desc, "HY021", "Inconsistent date or interval type");
    }
    let rec = desc.data.record_mut(number as usize);
    rec.data_type = data_type;
    rec.subtype = if matches!(data_type, 9 | 10) {
        subtype
    } else {
        0
    };
    rec.octets = length;
    rec.precision = precision;
    rec.scale = scale;
    rec.suspended = false;
    rec.data_ptr = data as usize;
    rec.length_ptr = length_ptr as usize;
    rec.indicator_ptr = indicator as usize;
    SQL_SUCCESS
}

unsafe fn get_descriptor_record(
    descriptor: SQLHANDLE,
    number: SQLSMALLINT,
    name: SQLPOINTER,
    capacity: SQLSMALLINT,
    name_len: *mut SQLSMALLINT,
    data_type: *mut SQLSMALLINT,
    subtype: *mut SQLSMALLINT,
    length: *mut SQLLEN,
    precision: *mut SQLSMALLINT,
    scale: *mut SQLSMALLINT,
    nullable: *mut SQLSMALLINT,
    wide: bool,
) -> SQLRETURN {
    let _hlock = odbc157::lock_handle_guard(descriptor, SQL_HANDLE_DESC);
    let mut state = odbc_state().lock().unwrap_or_else(|e| e.into_inner());
    let desc = match descriptors::access(&mut state, descriptor as usize, number, None, false) {
        Ok(d) => d,
        Err(rc) => return rc,
    };
    if number < 0 {
        return desc_error(desc, "07009", "Invalid descriptor index");
    }
    if capacity < 0 {
        return desc_error(desc, "HY090", "Invalid name buffer length");
    }
    let Some(rec) = desc.data.record(number as usize) else {
        return SQL_NO_DATA;
    };
    if !metadata::writable(name as usize, capacity as usize * if wide { 2 } else { 1 })
        || !metadata::writable(length as usize, size_of::<SQLLEN>())
        || [name_len, data_type, subtype, precision, scale, nullable].iter()
            .any(|&out| !metadata::writable(out as usize, size_of::<SQLSMALLINT>()))
    {
        return desc_error(desc, "HY009", "Inaccessible descriptor record output");
    }
    let (truncated, count) = if wide {
        write_sql_str_w(&rec.name, name.cast(), capacity as i32)
    } else {
        write_sql_str_a(&rec.name, name.cast(), capacity as i32)
    };
    if !length.is_null() {
        length.write_unaligned(rec.octets);
    }
    for (out, value) in [
        (name_len, count.min(i16::MAX as usize) as i16),
        (data_type, rec.data_type),
        (subtype, rec.subtype),
        (precision, rec.precision),
        (scale, rec.scale),
        (nullable, if number == 0 { 0 } else { SQL_NULLABLE_UNKNOWN }),
    ] {
        if !out.is_null() {
            out.write_unaligned(value);
        }
    }
    if truncated && !name.is_null() {
        desc.diag
            .push(DiagRecord::new("01004", 0, "Descriptor name truncated"));
        SQL_SUCCESS_WITH_INFO
    } else {
        SQL_SUCCESS
    }
}

unsafe fn get_descriptor_field(
    descriptor: SQLHANDLE,
    number: SQLSMALLINT,
    field: SQLSMALLINT,
    output: SQLPOINTER,
    capacity: SQLINTEGER,
    length: *mut SQLINTEGER,
    wide: bool,
) -> SQLRETURN {
    let _hlock = odbc157::lock_handle_guard(descriptor, SQL_HANDLE_DESC);
    let mut state = odbc_state().lock().unwrap_or_else(|e| e.into_inner());
    let desc = match descriptors::access(&mut state, descriptor as usize, number, Some(field), false) {
        Ok(d) => d,
        Err(rc) => return rc,
    };
    descriptors::get(desc, number, field, output, capacity, length, wide)
}

unsafe fn set_descriptor_field(
    descriptor: SQLHANDLE,
    number: SQLSMALLINT,
    field: SQLSMALLINT,
    value: SQLPOINTER,
    bytes: SQLINTEGER,
    wide: bool,
) -> SQLRETURN {
    let _hlock = odbc157::lock_handle_guard(descriptor, SQL_HANDLE_DESC);
    let mut state = odbc_state().lock().unwrap_or_else(|e| e.into_inner());
    let desc = match descriptors::access(&mut state, descriptor as usize, number, Some(field), true) {
        Ok(d) => d,
        Err(rc) => return rc,
    };
    let raw = value as usize;
    match field {
        SQL_DESC_COUNT if raw <= i16::MAX as usize => desc.data.resize(raw),
        SQL_DESC_COUNT => return desc_error(desc, "HY024", "Invalid descriptor count"),
        SQL_DESC_ARRAY_SIZE if (1..=MAX_ROWSET).contains(&raw) => desc.data.array_size = raw,
        SQL_DESC_ARRAY_SIZE => return desc_error(desc, "HY024", "Invalid descriptor array size"),
        SQL_DESC_ARRAY_STATUS_PTR => desc.data.array_status_ptr = raw,
        SQL_DESC_BIND_OFFSET_PTR => desc.data.bind_offset_ptr = raw,
        SQL_DESC_BIND_TYPE => desc.data.bind_type = raw,
        SQL_DESC_ROWS_PROCESSED_PTR => desc.data.rows_processed_ptr = raw,
        SQL_DESC_ALLOC_TYPE | SQL_DESC_NULLABLE => {
            return desc_error(desc, "HY091", "Read-only descriptor field")
        }
        _ if number < 0 => return desc_error(desc, "07009", "Invalid descriptor index"),
        _ => {
            // Validate before expanding SQL_DESC_COUNT on a failed update.
            let mut rec = desc
                .data
                .record(number as usize)
                .cloned()
                .unwrap_or_else(DescRecord::application);
            match field {
                SQL_DESC_NAME => {
                    rec.name = match descriptors::read_name(value.cast(), bytes, wide) {
                        Ok(name) => name,
                        Err(diag) => {
                            desc.diag.push(diag);
                            return SQL_ERROR;
                        }
                    };
                    if rec.name.len() > i16::MAX as usize {
                        return desc_error(desc, "HY090", "Descriptor name too long");
                    }
                }
                SQL_DESC_UNNAMED if raw == 1 => rec.name.clear(),
                SQL_DESC_UNNAMED => return desc_error(desc, "HY024", "Invalid name setting"),
                SQL_DESC_DATA_PTR => rec.data_ptr = raw,
                SQL_DESC_PARAMETER_TYPE if matches!(raw, 1 | 2) => rec.parameter_type = raw as i16,
                SQL_DESC_PARAMETER_TYPE => return desc_error(desc, "HY105", "Invalid parameter type"),
                SQL_DESC_NUM_PREC_RADIX => rec.radix = raw as i32,
                SQL_DESC_INDICATOR_PTR => rec.indicator_ptr = raw,
                SQL_DESC_OCTET_LENGTH_PTR => rec.length_ptr = raw,
                SQL_DESC_LENGTH => rec.length = raw,
                SQL_DESC_OCTET_LENGTH if raw <= isize::MAX as usize => rec.octets = raw as isize,
                SQL_DESC_OCTET_LENGTH => return desc_error(desc, "HY090", "Negative octet length"),
                SQL_DESC_TYPE => rec.data_type = raw as i16,
                SQL_DESC_CONCISE_TYPE => rec.set_concise_type(raw as i16),
                SQL_DESC_PRECISION => rec.precision = raw as i16,
                SQL_DESC_SCALE => rec.scale = raw as i16,
                SQL_DESC_DATETIME_INTERVAL_CODE => rec.subtype = raw as i16,
                _ => return desc_error(desc, "HY091", "Invalid descriptor field"),
            }
            // Changing a type or a size invalidates the old data binding.
            // Deferred pointers can be assigned in any order.
            match field {
                SQL_DESC_DATA_PTR | SQL_DESC_OCTET_LENGTH_PTR | SQL_DESC_INDICATOR_PTR => {
                    rec.suspended = false;
                }
                SQL_DESC_NAME | SQL_DESC_UNNAMED => {}
                _ if rec.bound() => {
                    rec.data_ptr = 0;
                    rec.suspended = true;
                }
                _ => {}
            }
            *desc.data.record_mut(number as usize) = rec;
        }
    }
    SQL_SUCCESS
}
pub unsafe extern "win64" fn SQLGetDescField(
    descriptor: SQLHANDLE,
    number: SQLSMALLINT,
    field: SQLSMALLINT,
    output: SQLPOINTER,
    capacity: SQLINTEGER,
    length: *mut SQLINTEGER,
) -> SQLRETURN {
    get_descriptor_field(descriptor, number, field, output, capacity, length, false)
}
pub unsafe extern "win64" fn SQLSetDescField(
    descriptor: SQLHANDLE,
    number: SQLSMALLINT,
    field: SQLSMALLINT,
    value: SQLPOINTER,
    bytes: SQLINTEGER,
) -> SQLRETURN {
    set_descriptor_field(descriptor, number, field, value, bytes, false)
}
pub unsafe extern "win64" fn SQLGetDescRec(
    descriptor: SQLHANDLE,
    number: SQLSMALLINT,
    name: *mut u8,
    capacity: SQLSMALLINT,
    name_len: *mut SQLSMALLINT,
    data_type: *mut SQLSMALLINT,
    subtype: *mut SQLSMALLINT,
    length: *mut SQLLEN,
    precision: *mut SQLSMALLINT,
    scale: *mut SQLSMALLINT,
    nullable: *mut SQLSMALLINT,
) -> SQLRETURN {
    get_descriptor_record(
        descriptor,
        number,
        name.cast(),
        capacity,
        name_len,
        data_type,
        subtype,
        length,
        precision,
        scale,
        nullable,
        false,
    )
}
pub unsafe extern "win64" fn SQLGetDescFieldA(
    descriptor: SQLHANDLE,
    number: SQLSMALLINT,
    field: SQLSMALLINT,
    output: SQLPOINTER,
    capacity: SQLINTEGER,
    length: *mut SQLINTEGER,
) -> SQLRETURN {
    get_descriptor_field(descriptor, number, field, output, capacity, length, false)
}
pub unsafe extern "win64" fn SQLSetDescFieldA(
    descriptor: SQLHANDLE,
    number: SQLSMALLINT,
    field: SQLSMALLINT,
    value: SQLPOINTER,
    bytes: SQLINTEGER,
) -> SQLRETURN {
    set_descriptor_field(descriptor, number, field, value, bytes, false)
}
pub unsafe extern "win64" fn SQLGetDescRecA(
    descriptor: SQLHANDLE,
    number: SQLSMALLINT,
    name: *mut u8,
    capacity: SQLSMALLINT,
    name_len: *mut SQLSMALLINT,
    data_type: *mut SQLSMALLINT,
    subtype: *mut SQLSMALLINT,
    length: *mut SQLLEN,
    precision: *mut SQLSMALLINT,
    scale: *mut SQLSMALLINT,
    nullable: *mut SQLSMALLINT,
) -> SQLRETURN {
    get_descriptor_record(
        descriptor,
        number,
        name.cast(),
        capacity,
        name_len,
        data_type,
        subtype,
        length,
        precision,
        scale,
        nullable,
        false,
    )
}
pub unsafe extern "win64" fn SQLGetDescFieldW(
    descriptor: SQLHANDLE,
    number: SQLSMALLINT,
    field: SQLSMALLINT,
    output: SQLPOINTER,
    capacity: SQLINTEGER,
    length: *mut SQLINTEGER,
) -> SQLRETURN {
    get_descriptor_field(descriptor, number, field, output, capacity, length, true)
}
pub unsafe extern "win64" fn SQLSetDescFieldW(
    descriptor: SQLHANDLE,
    number: SQLSMALLINT,
    field: SQLSMALLINT,
    value: SQLPOINTER,
    bytes: SQLINTEGER,
) -> SQLRETURN {
    set_descriptor_field(descriptor, number, field, value, bytes, true)
}
pub unsafe extern "win64" fn SQLGetDescRecW(
    descriptor: SQLHANDLE,
    number: SQLSMALLINT,
    name: *mut u16,
    capacity: SQLSMALLINT,
    name_len: *mut SQLSMALLINT,
    data_type: *mut SQLSMALLINT,
    subtype: *mut SQLSMALLINT,
    length: *mut SQLLEN,
    precision: *mut SQLSMALLINT,
    scale: *mut SQLSMALLINT,
    nullable: *mut SQLSMALLINT,
) -> SQLRETURN {
    get_descriptor_record(
        descriptor,
        number,
        name.cast(),
        capacity,
        name_len,
        data_type,
        subtype,
        length,
        precision,
        scale,
        nullable,
        true,
    )
}

unsafe fn set_connect_attr(
    hdbc: SQLHANDLE,
    attribute: SQLINTEGER,
    value: SQLPOINTER,
    str_len: SQLINTEGER,
    wide: bool,
) -> SQLRETURN {
    let _hlock = odbc157::lock_handle_guard(hdbc, SQL_HANDLE_DBC);
    if attribute == SQL_ATTR_TRACE {
        let v = value as usize;
        let mut st = odbc_state().lock().unwrap_or_else(|e| e.into_inner());
        if hdbc.is_null() {
            if v > SQL_OPT_TRACE_ON {
                return SQL_ERROR;
            }
            st.set_process_trace(v == SQL_OPT_TRACE_ON);
            return SQL_SUCCESS;
        }
        let Some(OdbcHandle::Dbc(dbc)) = st.handles.get_mut(&(hdbc as usize)) else {
            return SQL_INVALID_HANDLE;
        };
        dbc.diag.clear();
        if v > SQL_OPT_TRACE_ON {
            dbc.diag.push(DiagRecord::new("HY024", 0, "Invalid attribute value"));
            return SQL_ERROR;
        }
        dbc.trace_override = Some(v == SQL_OPT_TRACE_ON);
        return SQL_SUCCESS;
    }
    if attribute == SQL_ATTR_TRACEFILE {
        let mut st = odbc_state().lock().unwrap_or_else(|e| e.into_inner());
        if value.is_null() {
            if !hdbc.is_null() {
                if let Some(OdbcHandle::Dbc(dbc)) = st.handles.get_mut(&(hdbc as usize)) {
                    dbc.diag.clear();
                    dbc.diag.push(DiagRecord::new("HY009", 0, "Invalid use of null pointer"));
                } else {
                    return SQL_INVALID_HANDLE;
                }
            }
            return SQL_ERROR;
        }
        let path = if wide {
            let char_len = if str_len == SQL_NTS || str_len < 0 {
                SQL_NTS
            } else {
                str_len / 2
            };
            read_sql_str_w(value.cast(), char_len)
        } else {
            read_sql_str_a(value.cast(), str_len)
        };
        if hdbc.is_null() {
            st.trace_file = path;
            return SQL_SUCCESS;
        }
        let Some(OdbcHandle::Dbc(dbc)) = st.handles.get_mut(&(hdbc as usize)) else {
            return SQL_INVALID_HANDLE;
        };
        dbc.diag.clear();
        dbc.trace_file = Some(path);
        return SQL_SUCCESS;
    }

    let mut st = odbc_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(OdbcHandle::Dbc(dbc)) = st.handles.get_mut(&(hdbc as usize)) else {
        return SQL_INVALID_HANDLE;
    };
    dbc.diag.clear();
    let v = value as usize;
    match attribute {
        SQL_ATTR_AUTOCOMMIT if v <= 1 => {
            if v == 1 && !dbc.autocommit && dbc.sqlite_db != 0 {
                let db = dbc.sqlite_db as *mut c_void;
                if winsqlite3::sqlite3_get_autocommit(db) == 0 {
                    if let Err(diag) = transaction_sql(db, c"COMMIT") {
                        dbc.diag.push(diag);
                        return SQL_ERROR;
                    }
                }
            }
            dbc.autocommit = v == 1;
        }
        SQL_ATTR_LOGIN_TIMEOUT if v <= u32::MAX as usize => dbc.login_timeout = v,
        SQL_ATTR_ACCESS_MODE if v <= 1 => dbc.access_mode = v,
        SQL_ATTR_METADATA_ID if v <= 1 => dbc.metadata_id = v == 1,
        SQL_ATTR_ACCESS_MODE | SQL_ATTR_LOGIN_TIMEOUT | SQL_ATTR_AUTOCOMMIT | SQL_ATTR_METADATA_ID => {
            dbc.diag.push(DiagRecord::new("HY024", 0, "Invalid attribute value"));
            return SQL_ERROR;
        }
        _ => {
            dbc.diag.push(DiagRecord::new("HY092", 0, "Unsupported connection attribute"));
            return SQL_ERROR;
        }
    }
    SQL_SUCCESS
}

pub unsafe extern "win64" fn SQLSetConnectAttr(
    hdbc: SQLHANDLE,
    attribute: SQLINTEGER,
    value: SQLPOINTER,
    str_len: SQLINTEGER,
) -> SQLRETURN {
    set_connect_attr(hdbc, attribute, value, str_len, false)
}

pub unsafe extern "win64" fn SQLSetConnectAttrA(
    hdbc: SQLHANDLE,
    attribute: SQLINTEGER,
    value: SQLPOINTER,
    str_len: SQLINTEGER,
) -> SQLRETURN {
    set_connect_attr(hdbc, attribute, value, str_len, false)
}

pub unsafe extern "win64" fn SQLSetConnectAttrW(
    hdbc: SQLHANDLE,
    attribute: SQLINTEGER,
    value: SQLPOINTER,
    str_len: SQLINTEGER,
) -> SQLRETURN {
    set_connect_attr(hdbc, attribute, value, str_len, true)
}

unsafe fn get_connect_attr(
    hdbc: SQLHANDLE,
    attribute: SQLINTEGER,
    value: SQLPOINTER,
    buf_len: SQLINTEGER,
    str_len_ptr: *mut SQLINTEGER,
    wide: bool,
) -> SQLRETURN {
    let _hlock = odbc157::lock_handle_guard(hdbc, SQL_HANDLE_DBC);
    if attribute == SQL_ATTR_TRACE {
        let mut st = odbc_state().lock().unwrap_or_else(|e| e.into_inner());
        let enabled = if hdbc.is_null() {
            st.effective_process_trace()
        } else {
            let override_val = match st.handles.get_mut(&(hdbc as usize)) {
                Some(OdbcHandle::Dbc(dbc)) => {
                    dbc.diag.clear();
                    dbc.trace_override
                }
                _ => return SQL_INVALID_HANDLE,
            };
            override_val.unwrap_or_else(|| st.effective_process_trace())
        };
        if !value.is_null() {
            std::ptr::write_unaligned(value as *mut u32, u32::from(enabled));
        }
        if !str_len_ptr.is_null() {
            std::ptr::write_unaligned(str_len_ptr, 4);
        }
        return SQL_SUCCESS;
    }
    if attribute == SQL_ATTR_TRACEFILE {
        let mut st = odbc_state().lock().unwrap_or_else(|e| e.into_inner());
        let path = if hdbc.is_null() {
            if buf_len < 0 {
                return SQL_ERROR;
            }
            st.trace_file.clone()
        } else {
            let Some(OdbcHandle::Dbc(dbc)) = st.handles.get_mut(&(hdbc as usize)) else {
                return SQL_INVALID_HANDLE;
            };
            dbc.diag.clear();
            if buf_len < 0 {
                dbc.diag.push(DiagRecord::new("HY090", 0, "Invalid string or buffer length"));
                return SQL_ERROR;
            }
            dbc.trace_file.clone().unwrap_or_else(|| st.trace_file.clone())
        };
        let (trunc, full_bytes) = if wide {
            let (t, chars) = write_sql_str_w(&path, value.cast(), buf_len / 2);
            (t, chars * 2)
        } else {
            write_sql_str_a(&path, value.cast(), buf_len)
        };
        if !str_len_ptr.is_null() {
            std::ptr::write_unaligned(str_len_ptr, full_bytes as SQLINTEGER);
        }
        if trunc && !value.is_null() {
            if !hdbc.is_null() {
                if let Some(OdbcHandle::Dbc(dbc)) = st.handles.get_mut(&(hdbc as usize)) {
                    dbc.diag.push(DiagRecord::new("01004", 0, "String data, right truncated"));
                }
            }
            return SQL_SUCCESS_WITH_INFO;
        }
        return SQL_SUCCESS;
    }

    let mut st = odbc_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(OdbcHandle::Dbc(dbc)) = st.handles.get_mut(&(hdbc as usize)) else {
        return SQL_INVALID_HANDLE;
    };
    dbc.diag.clear();
    let out: u32 = match attribute {
        SQL_ATTR_AUTOCOMMIT => u32::from(dbc.autocommit),
        SQL_ATTR_LOGIN_TIMEOUT => dbc.login_timeout as u32,
        SQL_ATTR_ACCESS_MODE => dbc.access_mode as u32,
        SQL_ATTR_METADATA_ID => u32::from(dbc.metadata_id),
        SQL_ATTR_CONNECTION_DEAD => u32::from(!dbc.connected),
        _ => {
            dbc.diag.push(DiagRecord::new("HY092", 0, "Unsupported connection attribute"));
            return SQL_ERROR;
        }
    };
    if !value.is_null() {
        std::ptr::write_unaligned(value as *mut u32, out);
    }
    if !str_len_ptr.is_null() {
        std::ptr::write_unaligned(str_len_ptr, 4);
    }
    SQL_SUCCESS
}

pub unsafe extern "win64" fn SQLGetConnectAttr(
    hdbc: SQLHANDLE,
    attribute: SQLINTEGER,
    value: SQLPOINTER,
    buf_len: SQLINTEGER,
    str_len_ptr: *mut SQLINTEGER,
) -> SQLRETURN {
    get_connect_attr(hdbc, attribute, value, buf_len, str_len_ptr, false)
}

pub unsafe extern "win64" fn SQLGetConnectAttrA(
    hdbc: SQLHANDLE,
    attribute: SQLINTEGER,
    value: SQLPOINTER,
    buf_len: SQLINTEGER,
    str_len_ptr: *mut SQLINTEGER,
) -> SQLRETURN {
    get_connect_attr(hdbc, attribute, value, buf_len, str_len_ptr, false)
}

pub unsafe extern "win64" fn SQLGetConnectAttrW(
    hdbc: SQLHANDLE,
    attribute: SQLINTEGER,
    value: SQLPOINTER,
    buf_len: SQLINTEGER,
    str_len_ptr: *mut SQLINTEGER,
) -> SQLRETURN {
    get_connect_attr(hdbc, attribute, value, buf_len, str_len_ptr, true)
}

pub unsafe extern "win64" fn SQLSetStmtAttr(
    hstmt: SQLHANDLE,
    attribute: SQLINTEGER,
    value: SQLPOINTER,
    _str_len: SQLINTEGER,
) -> SQLRETURN {
    let _hlock = odbc157::lock_handle_guard(hstmt, SQL_HANDLE_STMT);
    let mut st = odbc_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(OdbcHandle::Stmt(stmt)) = st.handles.get_mut(&(hstmt as usize)) else {
        return SQL_INVALID_HANDLE;
    };
    stmt.diag.clear();
    if stmt.pending.is_some() {
        return stmt.error("HY010", "Parameter input is pending");
    }
    if (SQL_ATTR_APP_ROW_DESC..=SQL_ATTR_IMP_PARAM_DESC).contains(&attribute) {
        return descriptors::assign(&mut st, hstmt as usize, attribute, value as usize);
    }
    if let Err(code) = descriptors::valid_attribute(attribute) {
        return stmt.error(code, "Unsupported statement attribute");
    }
    if attribute == SQL_ROW_NUMBER {
        return stmt.error("HY092", "Read-only statement attribute");
    }
    if attribute == SQL_ATTR_ENABLE_AUTO_IPD && !value.is_null() {
        return stmt.error("HYC00", "Automatic parameter metadata is not supported");
    }
    if attribute == SQL_ATTR_METADATA_ID && value as usize > 1 {
        stmt.diag.push(DiagRecord::new("HY024", 0, "Invalid metadata identifier flag"));
        return SQL_ERROR;
    }
    if (attribute == SQL_ATTR_CURSOR_TYPE && !matches!(value as usize, 0 | 3))
        || (attribute == SQL_ATTR_CONCURRENCY && value as usize != 1)
    {
        stmt.diag.push(DiagRecord::new("HYC00", 0, "Unsupported cursor option"));
        return SQL_ERROR;
    }
    let mut raw = value as usize;
    if attribute == SQL_ATTR_PARAMSET_SIZE && !(1..=MAX_ROWSET).contains(&raw) {
        return stmt.error("HY024", "Invalid parameter set size");
    }
    if attribute == SQL_ATTR_RETRIEVE_DATA && raw > 1 {
        return stmt.error("HY024", "Invalid retrieve data mode");
    }
    if attribute == SQL_ATTR_USE_BOOKMARKS {
        if !stmt.cols.is_empty() {
            return stmt.error("24000", "Cannot change bookmark mode with an open cursor");
        }
        if stmt.prepared_sql.is_some() {
            return stmt.error("HY011", "Set bookmark mode before preparing a statement");
        }
        if !matches!(raw, 0 | SQL_UB_VARIABLE) {
            return stmt.error("HYC00", "Only variable-length bookmarks are supported");
        }
        if raw != 0 && stmt.attrs.get(&SQL_ATTR_CURSOR_TYPE) == Some(&0) {
            return stmt.error("HYC00", "Bookmarks require a static cursor");
        }
    }
    if attribute == SQL_ATTR_CURSOR_TYPE && raw == 0 && stmt.bookmarks_enabled() {
        return stmt.error("HYC00", "Bookmarks require a static cursor");
    }
    let mut rc = SQL_SUCCESS;
    if matches!(attribute, SQL_ROWSET_SIZE | SQL_ATTR_ROW_ARRAY_SIZE) && raw == 0 {
        return stmt.error("HY024", "Invalid row array size");
    }
    if matches!(attribute, SQL_ROWSET_SIZE | SQL_ATTR_ROW_ARRAY_SIZE) && raw > MAX_ROWSET {
        stmt.diag.push(DiagRecord::new("01S02", 0, "Row array size reduced to driver limit"));
        rc = SQL_SUCCESS_WITH_INFO;
        raw = MAX_ROWSET;
    }
    if let Some((role, field)) = descriptors::header_for(attribute) {
        let id = stmt.active(role);
        if let Err(rc) = descriptors::check_binding(&mut st, hstmt as usize, id) {
            return rc;
        }
        let Some(OdbcHandle::Desc(desc)) = st.handles.get_mut(&id) else {
            return SQL_INVALID_HANDLE;
        };
        desc.data.set_header(field, raw);
        return rc;
    }
    stmt.attrs.insert(attribute, raw);
    rc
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
    buf_len: SQLINTEGER,
    str_len_ptr: *mut SQLINTEGER,
) -> SQLRETURN {
    let _hlock = odbc157::lock_handle_guard(hstmt, SQL_HANDLE_STMT);
    let mut st = odbc_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(OdbcHandle::Stmt(stmt)) = st.handles.get_mut(&(hstmt as usize)) else {
        return SQL_INVALID_HANDLE;
    };
    stmt.diag.clear();
    if stmt.pending.is_some() {
        return stmt.error("HY010", "Parameter input is pending");
    }
    if let Err(code) = descriptors::valid_attribute(attribute) {
        return stmt.error(code, "Unsupported statement attribute");
    }
    let v = match attribute {
        SQL_ATTR_CONCURRENCY => 1,
        SQL_ROWSET_SIZE | SQL_ATTR_RETRIEVE_DATA => {
            stmt.attrs.get(&attribute).copied().unwrap_or(1)
        }
        SQL_ATTR_APP_ROW_DESC..=SQL_ATTR_IMP_PARAM_DESC => stmt.active(attribute),
        SQL_ATTR_CURSOR_TYPE => stmt.attrs.get(&attribute).copied().unwrap_or(3),
        SQL_ROW_NUMBER if (stmt.row_cursor as usize) < stmt.rows.len() => stmt.row_cursor as usize + 1,
        SQL_ROW_NUMBER => {
            stmt.diag.push(DiagRecord::new("24000", 0, "Cursor is not positioned on a row"));
            return SQL_ERROR;
        }
        _ => stmt.attrs.get(&attribute).copied().unwrap_or(0),
    };
    let v = if let Some((role, field)) = descriptors::header_for(attribute) {
        let Some(data) = descriptor_data(&st, hstmt, role) else { return SQL_INVALID_HANDLE; };
        data.header(field)
    } else {
        v
    };
    // ODBC 64-bit uses SQLULEN for these options. Also honor explicit
    // four-byte buffers from clients using a legacy SQLUINTEGER.
    let scalar = buf_len == 4
        && matches!(attribute, SQL_ATTR_CURSOR_TYPE | SQL_ATTR_CONCURRENCY | SQL_ATTR_METADATA_ID);
    let width = if scalar { 4 } else { size_of::<usize>() };
    if !metadata::writable(value as usize, width) || !metadata::writable(str_len_ptr as usize, 4) {
        let Some(OdbcHandle::Stmt(stmt)) = st.handles.get_mut(&(hstmt as usize)) else {
            return SQL_INVALID_HANDLE;
        };
        return stmt.error("HY009", "Inaccessible statement attribute output");
    }
    if !value.is_null() {
        if scalar {
            value.cast::<u32>().write_unaligned(v as u32);
        } else {
            value.cast::<usize>().write_unaligned(v);
        }
    }
    if !str_len_ptr.is_null() {
        str_len_ptr.write_unaligned(width as SQLINTEGER);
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
    let _hlock = odbc157::lock_handle_guard(henv, SQL_HANDLE_ENV);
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
    let _hlock = odbc157::lock_handle_guard(henv, SQL_HANDLE_ENV);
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
    let _hlock = odbc157::lock_handle_guard(henv, SQL_HANDLE_ENV);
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
    let _hlock = odbc157::lock_handle_guard(henv, SQL_HANDLE_ENV);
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
    let _hlock = odbc157::lock_handle_guard(handle, handle_type);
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
    let _hlock = odbc157::lock_handle_guard(handle, handle_type);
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
    let _hlock = odbc157::lock_handle_guard(handle, handle_type);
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
                let rc = obj.diag().first().map_or(SQL_SUCCESS, |diag| diag.return_code);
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
        SQL_DIAG_ROW_NUMBER | SQL_DIAG_COLUMN_NUMBER => {
            if handle_type != SQL_HANDLE_STMT || rec_number < 1 {
                return SQL_ERROR;
            }
            let Some(diag) = obj.diag().get(rec_number as usize - 1) else {
                return SQL_NO_DATA;
            };
            if !diag_info_ptr.is_null() {
                if diag_id == SQL_DIAG_ROW_NUMBER {
                    diag_info_ptr.cast::<SQLLEN>().write_unaligned(diag.row);
                } else {
                    diag_info_ptr.cast::<SQLINTEGER>().write_unaligned(diag.column);
                }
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
    let _hlock = odbc157::lock_handle_guard(handle, handle_type);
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
    let _hlock = odbc157::lock_handle_guard(h, ht);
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
    let _hlock = odbc157::lock_handle_guard(h, ht);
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
    let _hlock = odbc157::lock_handle_guard(hdbc, SQL_HANDLE_DBC);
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
    dbc.browse_driver = None;
    let was_connected = dbc.connected;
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
    if !was_connected {
        perf::record_connect();
    }
    SQL_SUCCESS
}

// ODBC browse negotiation is local to the built-in driver. Persist only
// the selected driver name, never unrelated input attributes.
unsafe fn browse_connect(
    hdbc: SQLHANDLE,
    input: *const c_void,
    length: SQLSMALLINT,
    output: SQLPOINTER,
    capacity: SQLSMALLINT,
    output_len: *mut SQLSMALLINT,
    wide: bool,
) -> SQLRETURN {
    let _hlock = odbc157::lock_handle_guard(hdbc, SQL_HANDLE_DBC);
    let mut state = odbc_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(OdbcHandle::Dbc(dbc)) = state.handles.get_mut(&(hdbc as usize)) else {
        return SQL_INVALID_HANDLE;
    };
    dbc.diag.clear();
    if dbc.connected {
        dbc.diag
            .push(DiagRecord::new("08002", 0, "Connection already open"));
        return SQL_ERROR;
    }
    if capacity < 0 || (length < 0 && i32::from(length) != SQL_NTS) {
        dbc.diag.push(DiagRecord::new(
            "HY090",
            0,
            "Invalid connection string length",
        ));
        return SQL_ERROR;
    }
    if input.is_null() {
        dbc.diag
            .push(DiagRecord::new("HY009", 0, "Null connection string"));
        return SQL_ERROR;
    }
    let text = if wide {
        read_sql_str_w(input.cast(), i32::from(length))
    } else {
        read_sql_str_a(input.cast(), i32::from(length))
    };
    if text.contains('\0') {
        dbc.diag.push(DiagRecord::new(
            "HY090",
            0,
            "Embedded null in connection string",
        ));
        return SQL_ERROR;
    }
    let mut params = parse_conn_string(&text);
    if let Some(dsn) = params.get("DSN") {
        let Some(values) = odbccp32::lookup_dsn_props(dsn) else {
            dbc.diag
                .push(DiagRecord::new("IM002", 0, "Unknown data source"));
            return SQL_ERROR;
        };
        for (key, value) in values {
            params.entry(key.to_ascii_uppercase()).or_insert(value);
        }
    }
    let driver = params.remove("DRIVER").or_else(|| dbc.browse_driver.take());
    if !driver.as_deref().is_some_and(is_sqlite_driver) {
        dbc.diag
            .push(DiagRecord::new("IM002", 0, "Unknown driver or data source"));
        return SQL_ERROR;
    };
    let db = params.remove("DATABASE").or_else(|| params.remove("DBQ"));
    let db = db.as_deref().filter(|v| !v.is_empty() && *v != "?");
    let driver = odbccp32::BUILTIN_SQLITE_DRIVER;
    let (rc, answer) = if let Some(db) = db {
        drop(state);
        let completed = format!(
            "DRIVER={{{driver}}};DATABASE={{{}}};",
            db.replace('}', "}}")
        );
        let rc = connect_with_params(hdbc, Some(driver), Some(db), completed.clone());
        if rc != SQL_SUCCESS {
            return rc;
        }
        (SQL_SUCCESS, completed)
    } else {
        dbc.browse_driver = Some(driver.to_owned());
        drop(state);
        (SQL_NEED_DATA, "DATABASE:Database=?;".to_owned())
    };
    let (truncated, n) = if wide {
        write_sql_str_w(&answer, output.cast(), capacity as i32)
    } else {
        write_sql_str_a(&answer, output.cast(), capacity as i32)
    };
    if !output_len.is_null() {
        output_len.write_unaligned(n.min(i16::MAX as usize) as i16);
    }
    if truncated && !output.is_null() {
        let mut state = odbc_state().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(OdbcHandle::Dbc(dbc)) = state.handles.get_mut(&(hdbc as usize)) {
            dbc.diag
                .push(DiagRecord::new("01004", 0, "Connection string truncated"));
        }
        if rc == SQL_SUCCESS {
            return SQL_SUCCESS_WITH_INFO;
        }
    }
    rc
}

pub unsafe extern "win64" fn SQLBrowseConnect(
    hdbc: SQLHANDLE,
    input: *const u8,
    length: SQLSMALLINT,
    output: *mut u8,
    capacity: SQLSMALLINT,
    output_len: *mut SQLSMALLINT,
) -> SQLRETURN {
    browse_connect(
        hdbc,
        input.cast(),
        length,
        output.cast(),
        capacity,
        output_len,
        false,
    )
}

pub unsafe extern "win64" fn SQLBrowseConnectA(
    hdbc: SQLHANDLE,
    input: *const u8,
    length: SQLSMALLINT,
    output: *mut u8,
    capacity: SQLSMALLINT,
    output_len: *mut SQLSMALLINT,
) -> SQLRETURN {
    SQLBrowseConnect(hdbc, input, length, output, capacity, output_len)
}

pub unsafe extern "win64" fn SQLBrowseConnectW(
    hdbc: SQLHANDLE,
    input: *const u16,
    length: SQLSMALLINT,
    output: *mut u16,
    capacity: SQLSMALLINT,
    output_len: *mut SQLSMALLINT,
) -> SQLRETURN {
    browse_connect(
        hdbc,
        input.cast(),
        length,
        output.cast(),
        capacity,
        output_len,
        true,
    )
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
    if let Some(file_dsn) = kv.get("FILEDSN").cloned() {
        if let Some(dsn_props) = odbccp32::lookup_file_dsn_props(&file_dsn) {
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
    if let Some(file_dsn) = kv.get("FILEDSN").cloned() {
        if let Some(dsn_props) = odbccp32::lookup_file_dsn_props(&file_dsn) {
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
    let _hlock = odbc157::lock_handle_guard(hdbc, SQL_HANDLE_DBC);
    let mut st = odbc_state().lock().unwrap_or_else(|e| e.into_inner());
    if matches!(st.handles.get(&(hdbc as usize)), Some(OdbcHandle::Dbc(_)))
        && retirement_blocked(&mut st, hdbc as usize) {
        return SQL_ERROR;
    }
    let Some(OdbcHandle::Dbc(dbc)) = st.handles.get_mut(&(hdbc as usize)) else {
        return SQL_INVALID_HANDLE;
    };
    dbc.diag.clear();
    if !dbc.connected && dbc.browse_driver.take().is_some() {
        return SQL_SUCCESS;
    }
    if !dbc.connected {
        dbc.diag.push(DiagRecord::new("08003", 0, "Connection not open"));
        return SQL_ERROR;
    }
    let db = dbc.sqlite_db as *mut c_void;
    if !db.is_null() {
        if winsqlite3::sqlite3_get_autocommit(db) == 0 {
            dbc.diag.push(DiagRecord::new("25000", 0, "Transaction is still active"));
            return SQL_ERROR;
        }
        let rc = winsqlite3::sqlite3_close(db);
        if rc != winsqlite3::SQLITE_OK {
            dbc.diag.push(database_error(db, "HY000", rc));
            return SQL_ERROR;
        }
    }
    dbc.connected = false;
    dbc.sqlite_db = 0;
    perf::record_disconnect();
    // SQLDisconnect frees child statements and explicit descriptors. No
    // cursor, bookmark or guest binding may survive a later reconnection.
    let mut retired = Vec::new();
    remove_connection_children(&mut st, hdbc as usize, &mut retired);
    odbc157::retire_handles(&retired);
    drop(st);
    SQL_SUCCESS
}

fn retirement_blocked(st: &mut OdbcState, id: usize) -> bool {
    let busy = match st.handles.get(&id) {
        Some(OdbcHandle::Stmt(stmt)) => odbc157::busy_children(stmt.automatic.into_iter()),
        Some(OdbcHandle::Dbc(_)) => odbc157::busy_children(st.handles.iter().filter_map(|(&key, h)| {
            match h {
                OdbcHandle::Stmt(s) if s.dbc_id == id => Some(key),
                OdbcHandle::Desc(d) if d.dbc_id == id => Some(key),
                _ => None,
            }
        })),
        Some(OdbcHandle::Desc(_)) => odbc157::busy_children(st.handles.iter().filter_map(|(&key, h)| {
            let OdbcHandle::Stmt(stmt) = h else { return None };
            [SQL_ATTR_APP_ROW_DESC, SQL_ATTR_APP_PARAM_DESC].iter()
                .any(|attr| stmt.attrs.get(attr) == Some(&id)).then_some(key)
        })),
        _ => false,
    };
    if busy {
        let diag = st.handles.get_mut(&id).unwrap().diag_mut();
        diag.clear();
        diag.push(DiagRecord::new("HY010", 0, "Related handle in use by another thread"));
    }
    busy
}

fn remove_connection_children(st: &mut OdbcState, id: usize, retired: &mut Vec<usize>) {
    st.handles.retain(|&key, child| {
        let remove = match child {
            OdbcHandle::Stmt(stmt) => stmt.dbc_id == id,
            OdbcHandle::Desc(desc) => desc.dbc_id == id,
            _ => false,
        };
        if remove {
            retired.push(key);
        }
        !remove
    });
}

// ---------------------------------------------------------------------------
// Statement execution, parameter binding, cursor fetch & data extraction
// ---------------------------------------------------------------------------

/// Keep the state lock across SQLite calls so a concurrent disconnect cannot
/// close the native database during prepare, binding, stepping or finalization.
/// These private connections never install guest callbacks.
fn connected_statement(
    state: &mut OdbcState,
    hstmt: SQLHANDLE,
) -> Result<(&mut StmtHandle, *mut c_void, bool, bool), SQLRETURN> {
    let Some(OdbcHandle::Stmt(stmt)) = state.handles.get(&(hstmt as usize)) else {
        return Err(SQL_INVALID_HANDLE);
    };
    let connection = match state.handles.get(&stmt.dbc_id) {
        Some(OdbcHandle::Dbc(dbc)) if dbc.connected && dbc.sqlite_db != 0 => Some((
            dbc.sqlite_db as *mut c_void,
            dbc.autocommit,
            dbc.access_mode == 1,
        )),
        _ => None,
    };
    let Some(OdbcHandle::Stmt(stmt)) = state.handles.get_mut(&(hstmt as usize)) else {
        return Err(SQL_INVALID_HANDLE);
    };
    stmt.diag.clear();
    match connection {
        Some((db, auto, read_only)) => Ok((stmt, db, auto, read_only)),
        None => {
            stmt.diag
                .push(DiagRecord::new("08003", 0, "Connection not open"));
            Err(SQL_ERROR)
        }
    }
}

struct LocalStatement(*mut c_void);

impl Drop for LocalStatement {
    fn drop(&mut self) {
        unsafe {
            winsqlite3::sqlite3_finalize(self.0);
        }
    }
}

unsafe fn database_error(db: *mut c_void, state: &str, rc: i32) -> DiagRecord {
    let ptr = winsqlite3::sqlite3_errmsg(db);
    let msg = if ptr.is_null() {
        "SQLite error".to_owned()
    } else {
        CStr::from_ptr(ptr).to_string_lossy().into_owned()
    };
    DiagRecord::new(state, rc, msg)
}

unsafe fn prepare_local(db: *mut c_void, sql: &str) -> Result<LocalStatement, DiagRecord> {
    let c_sql =
        CString::new(sql).map_err(|_| DiagRecord::new("42000", 0, "Embedded null in SQL text"))?;
    let mut native = std::ptr::null_mut();
    let rc =
        winsqlite3::sqlite3_prepare_v2(db, c_sql.as_ptr(), -1, &mut native, std::ptr::null_mut());
    if rc != winsqlite3::SQLITE_OK {
        Err(database_error(db, "42000", rc))
    } else if native.is_null() {
        Err(DiagRecord::new("42000", 0, "Empty SQL statement"))
    } else {
        Ok(LocalStatement(native))
    }
}

unsafe fn transaction_sql(db: *mut c_void, command: &CStr) -> Result<(), DiagRecord> {
    let rc = winsqlite3::sqlite3_exec(
        db,
        command.as_ptr(),
        0,
        std::ptr::null_mut(),
        std::ptr::null_mut(),
    );
    if rc == winsqlite3::SQLITE_OK {
        Ok(())
    } else {
        Err(database_error(db, "HY000", rc))
    }
}

// Catalog filters are driver-owned parameters. They must never consume the
// bindings left on a statement by an earlier SQLBindParameter call.
unsafe fn execute_local(
    hstmt: SQLHANDLE,
    sql: &str,
    filters: Option<&[Option<String>]>,
) -> SQLRETURN {
    let _hlock = odbc157::lock_handle_guard(hstmt, SQL_HANDLE_STMT);
    let mut state = odbc_state().lock().unwrap_or_else(|e| e.into_inner());
    execute_with_inputs(&mut state, hstmt, sql, filters, None)
}

unsafe fn execute_with_inputs(
    state: &mut OdbcState,
    hstmt: SQLHANDLE,
    sql: &str,
    filters: Option<&[Option<String>]>,
    ready: Option<PendingExecution>,
) -> SQLRETURN {
    let layout = if filters.is_none() && ready.is_none() {
        input::Layout::capture(state, hstmt)
    } else {
        None
    };
    let (stmt, db, auto, read_only) = match connected_statement(state, hstmt) {
        Ok(parts) => parts,
        Err(rc) => return rc,
    };
    if stmt.pending.is_some() {
        stmt.diag.push(DiagRecord::new("HY010", 0, "Parameter input is pending"));
        return SQL_ERROR;
    }
    stmt.reset_cursor();
    let prepared = match prepare_local(db, sql) {
        Ok(native) => native,
        Err(diag) => {
            stmt.diag.push(diag);
            return SQL_ERROR;
        }
    };
    let sq_stmt = prepared.0;
    if read_only && winsqlite3::sqlite3_stmt_readonly(sq_stmt) == 0 {
        stmt.diag
            .push(DiagRecord::new("25006", 0, "Read-only connection"));
        return SQL_ERROR;
    }
    let count = winsqlite3::sqlite3_bind_parameter_count(sq_stmt);
    if let Some(filters) = filters {
        for idx in 1..=count {
            let rc = match filters.get((idx - 1) as usize).and_then(Option::as_ref) {
                Some(text) => winsqlite3::sqlite3_bind_text(
                    sq_stmt,
                    idx,
                    text.as_ptr().cast(),
                    text.len() as i32,
                    winsqlite3::SQLITE_TRANSIENT,
                ),
                None => winsqlite3::sqlite3_bind_null(sq_stmt, idx),
            };
            if rc != winsqlite3::SQLITE_OK {
                stmt.diag.push(database_error(db, "HY000", rc));
                return SQL_ERROR;
            }
        }
        return match execute_bound(stmt, db, auto, sq_stmt, true) {
            Ok(()) => SQL_SUCCESS,
            Err(diag) => {
                stmt.diag.push(diag);
                SQL_ERROR
            }
        };
    }
    let rc = input::execute(stmt, db, auto, sq_stmt, sql, count, layout, ready);
    if matches!(rc, SQL_SUCCESS | SQL_SUCCESS_WITH_INFO) {
        stmt.last_direct = (stmt.prepared_sql.as_deref() != Some(sql)).then(|| {
            let text = if count > 0 { sql.to_owned() } else { String::new() };
            (text, count)
        });
    }
    rc
}

unsafe fn execute_bound(
    stmt: &mut StmtHandle,
    db: *mut c_void,
    auto: bool,
    sq_stmt: *mut c_void,
    catalog: bool,
) -> Result<(), DiagRecord> {
    if !auto && winsqlite3::sqlite3_get_autocommit(db) != 0 {
        transaction_sql(db, c"BEGIN")?;
    }
    let max_rows = stmt.attrs.get(&SQL_MAX_ROWS).copied().unwrap_or(0);
    let cols = metadata::columns(sq_stmt, catalog);
    let ncol = cols.len();
    let mut rows = Vec::new();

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
                        CellVal::Float(winsqlite3::sqlite3_column_double_impl(sq_stmt, i as i32))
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
            if max_rows != 0 && rows.len() >= max_rows {
                break;
            }
        } else if sr == winsqlite3::SQLITE_DONE {
            break;
        } else {
            let state = if sr & 0xff == winsqlite3::SQLITE_CONSTRAINT { "23000" } else { "HY000" };
            return Err(database_error(db, state, sr));
        }
    }
    stmt.row_count = if ncol > 0 {
        rows.len() as SQLLEN
    } else {
        winsqlite3::sqlite3_changes(db) as SQLLEN
    };
    stmt.cols = cols;
    stmt.rows = rows;
    Ok(())
}

unsafe fn submit_statement(
    hstmt: SQLHANDLE,
    stmt_text: *const u8,
    text_len: SQLINTEGER,
    wide: bool,
    prepare: bool,
) -> SQLRETURN {
    let _hlock = odbc157::lock_handle_guard(hstmt, SQL_HANDLE_STMT);
    let mut st = odbc_state().lock().unwrap_or_else(|e| e.into_inner());
    let (stmt, _, _, _) = match connected_statement(&mut st, hstmt) {
        Ok(parts) => parts,
        Err(rc) => return rc,
    };
    if stmt.pending.is_some() {
        return stmt.error("HY010", "Parameter input is pending");
    }
    if prepare && !stmt.cols.is_empty() {
        return stmt.error("24000", "Cannot prepare with an open cursor");
    }
    let sql = match parameters::statement_text(stmt_text, text_len, wide) {
        Ok(sql) => sql,
        Err(diag) => {
            stmt.diag.push(diag);
            return SQL_ERROR;
        }
    };
    if prepare {
        stmt.reset_cursor();
        stmt.prepared_sql = Some(sql);
        stmt.last_direct = None;
        SQL_SUCCESS
    } else {
        execute_with_inputs(&mut st, hstmt, &sql, None, None)
    }
}

pub unsafe extern "win64" fn SQLPrepare(
    hstmt: SQLHANDLE,
    stmt_text: *const u8,
    text_len: SQLINTEGER,
) -> SQLRETURN {
    submit_statement(hstmt, stmt_text, text_len, false, true)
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
    submit_statement(hstmt, stmt_text.cast(), text_len, true, true)
}

pub unsafe extern "win64" fn SQLExecute(hstmt: SQLHANDLE) -> SQLRETURN {
    let _hlock = odbc157::lock_handle_guard(hstmt, SQL_HANDLE_STMT);
    let mut st = odbc_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(OdbcHandle::Stmt(stmt)) = st.handles.get_mut(&(hstmt as usize)) else {
        return SQL_INVALID_HANDLE;
    };
    let Some(sql) = stmt.prepared_sql.clone() else {
        stmt.diag.clear();
        return stmt.error("HY010", "No prepared statement");
    };
    execute_with_inputs(&mut st, hstmt, &sql, None, None)
}

pub unsafe extern "win64" fn SQLExecDirect(
    hstmt: SQLHANDLE,
    stmt_text: *const u8,
    text_len: SQLINTEGER,
) -> SQLRETURN {
    submit_statement(hstmt, stmt_text, text_len, false, false)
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
    submit_statement(hstmt, stmt_text.cast(), text_len, true, false)
}

pub unsafe extern "win64" fn SQLBindParameter(
    hstmt: SQLHANDLE,
    param_num: SQLUSMALLINT,
    io_type: SQLSMALLINT,
    value_type: SQLSMALLINT,
    param_type: SQLSMALLINT,
    col_size: SQLULEN,
    decimal_digits: SQLSMALLINT,
    param_val_ptr: SQLPOINTER,
    buf_len: SQLLEN,
    str_len_or_ind_ptr: *mut SQLLEN,
) -> SQLRETURN {
    let _hlock = odbc157::lock_handle_guard(hstmt, SQL_HANDLE_STMT);
    let mut st = odbc_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(OdbcHandle::Stmt(s)) = st.handles.get_mut(&(hstmt as usize)) else {
        return SQL_INVALID_HANDLE;
    };
    s.diag.clear();
    if s.pending.is_some() {
        s.diag.push(DiagRecord::new("HY010", 0, "Parameter input is pending"));
        return SQL_ERROR;
    }
    if param_num == 0 {
        s.diag.push(DiagRecord::new("07009", 0, "Invalid parameter number"));
        return SQL_ERROR;
    }
    if !matches!(io_type, 1 | 2) {
        return s.error("HY105", "SQLite only accepts input parameters");
    }
    if param_val_ptr.is_null() && str_len_or_ind_ptr.is_null() {
        return s.error("HY009", "No parameter data or indicator");
    }
    if buf_len < 0 && !(io_type == 2 && buf_len == -1) {
        return s.error("HY090", "Negative parameter buffer length");
    }
    let value_type = if value_type == SQL_C_DEFAULT {
        match param_type {
            SQL_SMALLINT_TYPE => SQL_C_SHORT,
            SQL_INTEGER_TYPE => SQL_C_LONG,
            SQL_BIGINT => SQL_C_SBIGINT,
            SQL_DOUBLE => SQL_C_DOUBLE,
            SQL_REAL => SQL_C_FLOAT,
            SQL_BINARY | SQL_VARBINARY => SQL_C_BINARY,
            SQL_WCHAR | SQL_WVARCHAR => SQL_C_WCHAR,
            _ => SQL_C_CHAR,
        }
    } else {
        value_type
    };
    if rowset::output_width(value_type, 0).is_err() {
        return s.error("HY003", "Unsupported parameter C type");
    }
    if param_num > i16::MAX as u16 {
        return s.error("07009", "Invalid descriptor index");
    }
    let (apd, ipd) = (s.active(SQL_ATTR_APP_PARAM_DESC), s.active(SQL_ATTR_IMP_PARAM_DESC));
    if let Err(rc) = descriptors::check_binding(&mut st, hstmt as usize, apd) {
        return rc;
    }
    let Some(OdbcHandle::Desc(desc)) = st.handles.get_mut(&apd) else {
        return SQL_INVALID_HANDLE;
    };
    let rec = desc.data.record_mut(param_num as usize);
    rec.set_concise_type(value_type);
    rec.suspended = false;
    rec.octets = buf_len.max(0);
    rec.data_ptr = param_val_ptr as usize;
    rec.indicator_ptr = str_len_or_ind_ptr as usize;
    rec.length_ptr = str_len_or_ind_ptr as usize;
    let Some(OdbcHandle::Desc(desc)) = st.handles.get_mut(&ipd) else {
        return SQL_INVALID_HANDLE;
    };
    let rec = desc.data.record_mut(param_num as usize);
    rec.set_sql_type(param_type, col_size, decimal_digits);
    rec.parameter_type = io_type;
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
    let _hlock = odbc157::lock_handle_guard(hstmt, SQL_HANDLE_STMT);
    let mut st = odbc_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(OdbcHandle::Stmt(s)) = st.handles.get_mut(&(hstmt as usize)) else {
        return SQL_INVALID_HANDLE;
    };
    s.diag.clear();
    if s.pending.is_some() {
        return s.error("HY010", "Parameter input is pending");
    }
    let unbind = target_ptr.is_null() && ind_ptr.is_null();
    if (col_num == 0 && !unbind && !s.bookmarks_enabled()) || col_num > i16::MAX as u16 {
        s.diag.push(DiagRecord::new("07009", 0, "Invalid column index"));
        return SQL_ERROR;
    }
    if buf_len < 0 {
        s.diag.push(DiagRecord::new("HY090", 0, "Negative column buffer length"));
        return SQL_ERROR;
    }
    let id = s.active(SQL_ATTR_APP_ROW_DESC);
    if let Err(rc) = descriptors::check_binding(&mut st, hstmt as usize, id) {
        return rc;
    }
    let Some(OdbcHandle::Desc(desc)) = st.handles.get_mut(&id) else {
        return SQL_INVALID_HANDLE;
    };
    if unbind {
        let n = col_num as usize;
        if n == 0 {
            desc.data.bookmark = None;
        } else if n <= desc.data.records.len() {
            let record = &mut desc.data.records[n - 1];
            record.data_ptr = 0;
            record.indicator_ptr = 0;
            record.length_ptr = 0;
            if n == desc.data.records.len() {
                while desc.data.records.last().is_some_and(|r| !r.bound()) {
                    desc.data.records.pop();
                }
            }
        }
        return SQL_SUCCESS;
    }
    let rec = desc.data.record_mut(col_num as usize);
    rec.set_concise_type(target_type);
    rec.suspended = false;
    rec.octets = buf_len;
    rec.data_ptr = target_ptr as usize;
    rec.indicator_ptr = ind_ptr as usize;
    rec.length_ptr = ind_ptr as usize;
    SQL_SUCCESS
}

// The ODBC C default follows the result descriptor. In particular catalog
// fields such as KEY_SEQ are SQLSMALLINT even though SQLite stores an i64.
fn default_target(meta: &ColMeta, target: SQLSMALLINT) -> SQLSMALLINT {
    if target != SQL_C_DEFAULT { return target; }
    match meta.sql_type {
        SQL_SMALLINT_TYPE => SQL_C_SHORT,
        SQL_INTEGER_TYPE => SQL_C_LONG,
        SQL_BIGINT => SQL_C_SBIGINT,
        SQL_DOUBLE => SQL_C_DOUBLE,
        SQL_REAL => SQL_C_FLOAT,
        SQL_VARBINARY | SQL_BINARY => SQL_C_BINARY,
        SQL_WCHAR | SQL_WVARCHAR => SQL_C_WCHAR,
        _ => SQL_C_CHAR,
    }
}

// A conversion can succeed with a warning. Keep the warning distinct from a
// failure so row status, diagnostic fields and SQLGetData agree.
type Conversion = Result<Option<DiagRecord>, DiagRecord>;

fn numeric_range_error() -> DiagRecord {
    DiagRecord::new("22003", 0, "Numeric value out of range")
}

fn numeric_value(cell: &CellVal) -> Result<f64, DiagRecord> {
    let number = match cell {
        CellVal::Float(n) => *n,
        CellVal::Int(n) => *n as f64,
        CellVal::Text(s) => s.trim().parse::<f64>()
            .map_err(|_| DiagRecord::new("22018", 0, "Invalid numeric literal"))?,
        _ => return Err(DiagRecord::new("07006", 0, "Unsupported numeric conversion")),
    };
    number.is_finite().then_some(number).ok_or_else(numeric_range_error)
}

unsafe fn write_number<T>(value: T, output: SQLPOINTER, indicator: *mut SQLLEN) {
    if !output.is_null() {
        output.cast::<T>().write_unaligned(value);
    }
    if !indicator.is_null() {
        indicator.write_unaligned(size_of::<T>() as SQLLEN);
    }
}

unsafe fn write_integer<T: TryFrom<i128>>(
    cell: &CellVal,
    output: SQLPOINTER,
    indicator: *mut SQLLEN,
    bit: bool,
) -> Conversion {
    // Keep exact integer literals out of the floating-point conversion path,
    // including the upper half of the range of SQL_C_UBIGINT.
    let exact = match cell {
        CellVal::Int(n) => Some(i128::from(*n)),
        CellVal::Text(s) => s.trim().parse::<i128>().ok(),
        _ => None,
    };
    let (value, truncated) = if let Some(n) = exact {
        (n, false)
    } else {
        let n = numeric_value(cell)?;
        (n as i128, n.fract() != 0.0)
    };
    if bit && !matches!(value, 0 | 1) {
        return Err(numeric_range_error());
    }
    let converted = T::try_from(value).map_err(|_| numeric_range_error())?;
    write_number(converted, output, indicator);
    Ok(truncated.then(|| DiagRecord::new("01S07", 0, "Fractional truncation")))
}

unsafe fn write_cell_to_guest(
    cell: &CellVal,
    target_type: SQLSMALLINT,
    target_ptr: SQLPOINTER,
    buf_len: SQLLEN,
    ind_ptr: *mut SQLLEN,
) -> Conversion {
    if matches!(cell, CellVal::Null) {
        if ind_ptr.is_null() {
            return Err(DiagRecord::new("22002", 0, "Null value requires an indicator"));
        }
        ind_ptr.write_unaligned(SQL_NULL_DATA);
        return Ok(None);
    }
    let variable = match target_type {
        SQL_C_BIT | SQL_C_UTINYINT => {
            return write_integer::<u8>(cell, target_ptr, ind_ptr, target_type == SQL_C_BIT);
        }
        SQL_C_TINYINT | SQL_C_STINYINT => return write_integer::<i8>(cell, target_ptr, ind_ptr, false),
        SQL_C_SHORT | SQL_C_SSHORT => return write_integer::<i16>(cell, target_ptr, ind_ptr, false),
        SQL_C_USHORT => return write_integer::<u16>(cell, target_ptr, ind_ptr, false),
        SQL_C_LONG | SQL_C_SLONG => return write_integer::<i32>(cell, target_ptr, ind_ptr, false),
        SQL_C_ULONG => return write_integer::<u32>(cell, target_ptr, ind_ptr, false),
        SQL_C_SBIGINT => return write_integer::<i64>(cell, target_ptr, ind_ptr, false),
        SQL_C_UBIGINT => return write_integer::<u64>(cell, target_ptr, ind_ptr, false),
        SQL_C_DOUBLE => {
            write_number(numeric_value(cell)?, target_ptr, ind_ptr);
            return Ok(None);
        }
        SQL_C_FLOAT => {
            let value = numeric_value(cell)? as f32;
            if !value.is_finite() {
                return Err(numeric_range_error());
            }
            write_number(value, target_ptr, ind_ptr);
            return Ok(None);
        }
        SQL_C_BINARY => {
            let data = binary_cell(cell);
            let count = data.len().min(buf_len.max(0) as usize);
            if !target_ptr.is_null() && count > 0 {
                std::ptr::copy_nonoverlapping(data.as_ptr(), target_ptr.cast::<u8>(), count);
            }
            (count < data.len(), data.len())
        }
        SQL_C_WCHAR => {
            let capacity = i32::try_from(buf_len / 2).unwrap_or(i32::MAX);
            let (truncated, units) = write_sql_str_w(&cell_to_string(cell), target_ptr.cast(), capacity);
            (truncated, units * 2)
        }
        SQL_C_CHAR => {
            let capacity = i32::try_from(buf_len).unwrap_or(i32::MAX);
            write_sql_str_a(&cell_to_string(cell), target_ptr.cast(), capacity)
        }
        _ => return Err(DiagRecord::new("HY003", 0, "Unsupported C type")),
    };
    let (truncated, length) = variable;
    if !ind_ptr.is_null() {
        ind_ptr.write_unaligned(length as SQLLEN);
    }
    Ok((truncated && !target_ptr.is_null()).then(|| DiagRecord::new("01004", 0, "String data, right truncated")))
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
    rowset::fetch(hstmt, orientation as u16, offset, None)
}

pub unsafe extern "win64" fn SQLNumResultCols(
    hstmt: SQLHANDLE,
    col_count_ptr: *mut SQLSMALLINT,
) -> SQLRETURN {
    let _hlock = odbc157::lock_handle_guard(hstmt, SQL_HANDLE_STMT);
    let mut state = odbc_state().lock().unwrap_or_else(|e| e.into_inner());
    let (stmt, db, _, _) = match connected_statement(&mut state, hstmt) {
        Ok(parts) => parts,
        Err(rc) => return rc,
    };
    let count = match stmt.metadata_count(db) {
        Ok(n) => n,
        Err(rc) => return rc,
    };
    if !metadata::writable(col_count_ptr as usize, size_of::<SQLSMALLINT>()) {
        return stmt.error("HY009", "Inaccessible column count");
    }
    if !col_count_ptr.is_null() {
        col_count_ptr.write_unaligned(count as SQLSMALLINT);
    }
    SQL_SUCCESS
}

pub unsafe extern "win64" fn SQLRowCount(
    hstmt: SQLHANDLE,
    row_count_ptr: *mut SQLLEN,
) -> SQLRETURN {
    let _hlock = odbc157::lock_handle_guard(hstmt, SQL_HANDLE_STMT);
    let mut st = odbc_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(OdbcHandle::Stmt(s)) = st.handles.get_mut(&(hstmt as usize)) else {
        return SQL_INVALID_HANDLE;
    };
    s.diag.clear();
    if s.pending.is_some() {
        return s.error("HY010", "Parameter input is pending");
    }
    if row_count_ptr.is_null() || !metadata::writable(row_count_ptr as usize, size_of::<SQLLEN>()) {
        return s.error("HY009", "Inaccessible row count output");
    }
    row_count_ptr.write_unaligned(s.row_count);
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
    metadata::describe_column(
        hstmt, col_num, col_name.cast(), buf_len, name_len_ptr, data_type_ptr, col_size_ptr,
        decimal_digits_ptr, nullable_ptr, false,
    )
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
    metadata::describe_column(
        hstmt, col_num, col_name.cast(), buf_len, name_len_ptr, data_type_ptr, col_size_ptr,
        decimal_digits_ptr, nullable_ptr, true,
    )
}

unsafe fn column_attribute(
    hstmt: SQLHANDLE,
    column: SQLUSMALLINT,
    field: SQLUSMALLINT,
    chars: SQLPOINTER,
    bytes: SQLSMALLINT,
    length: *mut SQLSMALLINT,
    numeric: *mut SQLLEN,
    wide: bool,
) -> SQLRETURN {
    let _hlock = odbc157::lock_handle_guard(hstmt, SQL_HANDLE_STMT);
    let mut state = odbc_state().lock().unwrap_or_else(|e| e.into_inner());
    let (stmt, db, _, _) = match connected_statement(&mut state, hstmt) {
        Ok(parts) => parts,
        Err(rc) => return rc,
    };
    let count = match stmt.metadata_count(db) {
        Ok(n) => n,
        Err(rc) => return rc,
    };
    let number = if matches!(field, 0 | 1001) {
        count as SQLLEN // SQL_COLUMN_COUNT / SQL_DESC_COUNT
    } else if count == 0 {
        return stmt.error("07005", "Statement does not return columns");
    } else {
        let Some(meta) = stmt.column_meta(column) else {
            stmt.diag
                .push(DiagRecord::new("07009", 0, "Invalid column number"));
            return SQL_ERROR;
        };
        let text = match field {
            1 | 18 | 1011 => Some(meta.name.as_str()),
            15 | 23 => Some(meta.base_table.as_str()),
            16 | 17 => Some(""), // SQLite driver exposes neither catalogs nor schemas.
            22 => Some(meta.base_column.as_str()),
            14 => Some(descriptors::type_name(meta.sql_type)),
            _ => None,
        };
        if let Some(text) = text {
            if bytes < 0 {
                stmt.diag
                    .push(DiagRecord::new("HY090", 0, "Invalid buffer length"));
                return SQL_ERROR;
            }
            if !metadata::writable(chars as usize, bytes as usize)
                || !metadata::writable(length as usize, size_of::<SQLSMALLINT>())
            {
                return stmt.error("HY009", "Inaccessible column attribute output");
            }
            // SQLColAttributeW specifies both length and buffer size in bytes.
            let (truncated, full_len) = if wide {
                let (tr, n) = write_sql_str_w(text, chars.cast(), i32::from(bytes) / 2);
                (tr, n * 2)
            } else {
                write_sql_str_a(text, chars.cast(), i32::from(bytes))
            };
            if !length.is_null() {
                std::ptr::write_unaligned(length, full_len.min(i16::MAX as usize) as i16);
            }
            if !chars.is_null() && truncated {
                stmt.diag
                    .push(DiagRecord::new("01004", 0, "String data, right truncated"));
                return SQL_SUCCESS_WITH_INFO;
            }
            return SQL_SUCCESS;
        }
        match field {
            2 | 1002 => meta.sql_type as SQLLEN,
            10 => 0, // SQL_ATTR_READONLY
            4 | 1005 => match meta.sql_type {
                SQL_DOUBLE => 53,
                SQL_INTEGER_TYPE => 10,
                SQL_SMALLINT_TYPE => 5,
                SQL_BIGINT => 19,
                _ => 0,
            },
            5 | 1006 => 0,
            6 | 1003 => meta.col_size as SQLLEN,
            3 | 1013 => match meta.sql_type {
                SQL_INTEGER_TYPE => 4,
                SQL_SMALLINT_TYPE => 2,
                SQL_DOUBLE | SQL_BIGINT => 8,
                _ => meta.col_size as SQLLEN,
            },
            7 | 1008 => if column == 0 { 0 } else { SQL_NULLABLE_UNKNOWN as SQLLEN },
            _ => {
                stmt.diag
                    .push(DiagRecord::new("HY091", 0, "Unsupported descriptor field"));
                return SQL_ERROR;
            }
        }
    };
    if !metadata::writable(numeric as usize, size_of::<SQLLEN>()) {
        return stmt.error("HY009", "Inaccessible column attribute output");
    }
    if !numeric.is_null() {
        std::ptr::write_unaligned(numeric, number);
    }
    SQL_SUCCESS
}

pub unsafe extern "win64" fn SQLColAttribute(
    hstmt: SQLHANDLE,
    column: SQLUSMALLINT,
    field: SQLUSMALLINT,
    chars: SQLPOINTER,
    bytes: SQLSMALLINT,
    length: *mut SQLSMALLINT,
    numeric: *mut SQLLEN,
) -> SQLRETURN {
    column_attribute(hstmt, column, field, chars, bytes, length, numeric, false)
}

pub unsafe extern "win64" fn SQLColAttributeA(
    hstmt: SQLHANDLE,
    column: SQLUSMALLINT,
    field: SQLUSMALLINT,
    chars: SQLPOINTER,
    bytes: SQLSMALLINT,
    length: *mut SQLSMALLINT,
    numeric: *mut SQLLEN,
) -> SQLRETURN {
    column_attribute(hstmt, column, field, chars, bytes, length, numeric, false)
}

pub unsafe extern "win64" fn SQLColAttributeW(
    hstmt: SQLHANDLE,
    column: SQLUSMALLINT,
    field: SQLUSMALLINT,
    chars: SQLPOINTER,
    bytes: SQLSMALLINT,
    length: *mut SQLSMALLINT,
    numeric: *mut SQLLEN,
) -> SQLRETURN {
    column_attribute(hstmt, column, field, chars, bytes, length, numeric, true)
}

pub unsafe extern "win64" fn SQLColAttributes(
    hstmt: SQLHANDLE,
    column: SQLUSMALLINT,
    field: SQLUSMALLINT,
    chars: SQLPOINTER,
    bytes: SQLSMALLINT,
    length: *mut SQLSMALLINT,
    numeric: *mut SQLLEN,
) -> SQLRETURN {
    column_attribute(hstmt, column, field, chars, bytes, length, numeric, false)
}

pub unsafe extern "win64" fn SQLColAttributesA(
    hstmt: SQLHANDLE,
    column: SQLUSMALLINT,
    field: SQLUSMALLINT,
    chars: SQLPOINTER,
    bytes: SQLSMALLINT,
    length: *mut SQLSMALLINT,
    numeric: *mut SQLLEN,
) -> SQLRETURN {
    column_attribute(hstmt, column, field, chars, bytes, length, numeric, false)
}

pub unsafe extern "win64" fn SQLColAttributesW(
    hstmt: SQLHANDLE,
    column: SQLUSMALLINT,
    field: SQLUSMALLINT,
    chars: SQLPOINTER,
    bytes: SQLSMALLINT,
    length: *mut SQLSMALLINT,
    numeric: *mut SQLLEN,
) -> SQLRETURN {
    column_attribute(hstmt, column, field, chars, bytes, length, numeric, true)
}

fn close_cursor(hstmt: SQLHANDLE, require_open: bool) -> SQLRETURN {
    let _hlock = odbc157::lock_handle_guard(hstmt, SQL_HANDLE_STMT);
    let mut st = odbc_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(OdbcHandle::Stmt(s)) = st.handles.get_mut(&(hstmt as usize)) else {
        return SQL_INVALID_HANDLE;
    };
    s.diag.clear();
    if s.pending.is_some() {
        return s.error("HY010", "Parameter input is pending");
    }
    if require_open && s.cols.is_empty() && s.batch_counts.is_empty() {
        return s.error("24000", "No open cursor");
    }
    s.reset_cursor();
    SQL_SUCCESS
}

pub unsafe extern "win64" fn SQLCloseCursor(hstmt: SQLHANDLE) -> SQLRETURN {
    close_cursor(hstmt, true)
}

pub unsafe extern "win64" fn SQLMoreResults(hstmt: SQLHANDLE) -> SQLRETURN {
    let _hlock = odbc157::lock_handle_guard(hstmt, SQL_HANDLE_STMT);
    let mut state = odbc_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(OdbcHandle::Stmt(stmt)) = state.handles.get_mut(&(hstmt as usize)) else {
        return SQL_INVALID_HANDLE;
    };
    stmt.diag.clear();
    if stmt.pending.is_some() {
        return stmt.error("HY010", "Parameter input is pending");
    }
    stmt.batch_counts.pop_front();
    if let Some(&count) = stmt.batch_counts.front() {
        stmt.row_count = count;
        SQL_SUCCESS
    } else {
        stmt.reset_cursor();
        SQL_NO_DATA
    }
}

// SQL_DATA_AT_EXEC and SQL_LEN_DATA_AT_EXEC use the application pointer
// as an opaque token. Never dereference it as a parameter buffer.
struct PendingExecution {
    batch: input::Batch,
    sql: String,
    requested: usize,
    limit: usize,
    inputs: Vec<DeferredInput>,
}

struct DeferredInput {
    number: i32,
    token: usize,
    c_type: i16,
    bytes: Vec<u8>,
    received: bool,
    is_null: bool,
}

impl DeferredInput {
    unsafe fn bind(&self, statement: *mut c_void) -> i32 {
        if self.is_null {
            return winsqlite3::sqlite3_bind_null(statement, self.number);
        }
        let len = self.bytes.len() as i32;
        let data = self.bytes.as_ptr();
        match self.c_type {
            SQL_C_CHAR => winsqlite3::sqlite3_bind_text(
                statement,
                self.number,
                data.cast(),
                len,
                winsqlite3::SQLITE_TRANSIENT,
            ),
            SQL_C_WCHAR => winsqlite3::sqlite3_bind_text16(
                statement,
                self.number,
                data.cast(),
                len,
                winsqlite3::SQLITE_TRANSIENT,
            ),
            SQL_C_BINARY => winsqlite3::sqlite3_bind_blob(
                statement,
                self.number,
                data.cast(),
                len,
                winsqlite3::SQLITE_TRANSIENT,
            ),
            _ => winsqlite3::SQLITE_ERROR,
        }
    }

    unsafe fn put(
        &mut self,
        data: SQLPOINTER,
        length: SQLLEN,
        limit: usize,
    ) -> Result<(), DiagRecord> {
        if self.is_null || (self.received && length == SQL_NULL_DATA) {
            return Err(DiagRecord::new(
                "HY020",
                0,
                "Cannot concatenate a null value",
            ));
        }
        if length == SQL_NULL_DATA {
            self.received = true;
            self.is_null = true;
            return Ok(());
        }
        if data.is_null() && length != 0 {
            return Err(DiagRecord::new("HY009", 0, "Null data pointer"));
        }
        // The native UTF-16 bridge accepts at most 64 MiB in one aligned copy.
        // Refuse overlarge values rather than executing with a truncated prefix.
        let limit = if self.c_type == SQL_C_WCHAR { limit.min(64 * 1024 * 1024) } else { limit };
        let invalid_length = || DiagRecord::new("HY090", 0, "Invalid chunk length");
        let unreadable = || DiagRecord::new("HY009", 0, "Unreadable parameter data");
        let too_long = || DiagRecord::new("22001", 0, "Parameter exceeds the SQLite length limit");
        let length = if length >= 0 {
            length as usize
        } else if length == SQL_NTS as SQLLEN && self.c_type != SQL_C_BINARY {
            let max = limit.saturating_sub(self.bytes.len());
            parameters::terminated_bytes(data.cast(), self.c_type == SQL_C_WCHAR, max)?
                .ok_or_else(too_long)?
        } else {
            return Err(invalid_length());
        };
        if length > limit.saturating_sub(self.bytes.len()) {
            return Err(too_long());
        }
        if crate::kernel32::memory::inaccessible(data as usize, length, false).is_some() {
            return Err(unreadable());
        }
        self.bytes
            .try_reserve(length)
            .map_err(|_| DiagRecord::new("HY001", 0, "Unable to grow parameter buffer"))?;
        if length != 0 {
            self.bytes
                .extend_from_slice(std::slice::from_raw_parts(data.cast::<u8>(), length));
        }
        self.received = true;
        Ok(())
    }
}

pub unsafe extern "win64" fn SQLPutData(
    hstmt: SQLHANDLE,
    data: SQLPOINTER,
    length: SQLLEN,
) -> SQLRETURN {
    let _hlock = odbc157::lock_handle_guard(hstmt, SQL_HANDLE_STMT);
    let mut state = odbc_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(OdbcHandle::Stmt(stmt)) = state.handles.get_mut(&(hstmt as usize)) else {
        return SQL_INVALID_HANDLE;
    };
    stmt.diag.clear();
    let Some(pending) = stmt.pending.as_mut().filter(|p| p.requested != 0) else {
        stmt.diag.push(DiagRecord::new(
            "HY010",
            0,
            "SQLParamData has not requested input",
        ));
        return SQL_ERROR;
    };
    let input = &mut pending.inputs[pending.requested - 1];
    if let Err(error) = input.put(data, length, pending.limit) {
        stmt.diag.push(error);
        return SQL_ERROR;
    }
    SQL_SUCCESS
}

pub unsafe extern "win64" fn SQLParamData(hstmt: SQLHANDLE, token: *mut SQLPOINTER) -> SQLRETURN {
    let _hlock = odbc157::lock_handle_guard(hstmt, SQL_HANDLE_STMT);
    let mut state = odbc_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(OdbcHandle::Stmt(stmt)) = state.handles.get_mut(&(hstmt as usize)) else {
        return SQL_INVALID_HANDLE;
    };
    stmt.diag.clear();
    let Some(pending) = stmt.pending.as_mut() else {
        stmt.diag
            .push(DiagRecord::new("HY010", 0, "No pending input parameters"));
        return SQL_ERROR;
    };
    if pending.requested != 0 {
        let previous = &pending.inputs[pending.requested - 1];
        if !previous.received {
            stmt.diag.push(DiagRecord::new(
                "HY010",
                0,
                "SQLPutData is required for this parameter",
            ));
            return SQL_ERROR;
        }
        if previous.c_type == SQL_C_WCHAR && previous.bytes.len() % 2 != 0 {
            stmt.diag
                .push(DiagRecord::new("HY090", 0, "Partial UTF-16 unit"));
            return SQL_ERROR;
        }
    }
    if pending.requested == pending.inputs.len() {
        let Some(mut ready) = stmt.pending.take() else {
            return SQL_ERROR;
        };
        let sql = std::mem::take(&mut ready.sql);
        let rc = execute_with_inputs(&mut state, hstmt, &sql, None, Some(ready));
        if rc != SQL_NEED_DATA {
            return rc;
        }
        // A subsequent row needs data. Return its first token in this call,
        // without replaying any previously completed parameter set.
    }
    let Some(OdbcHandle::Stmt(stmt)) = state.handles.get_mut(&(hstmt as usize)) else {
        return SQL_INVALID_HANDLE;
    };
    let Some(pending) = stmt.pending.as_mut() else {
        return stmt.error("HY010", "No pending parameter input");
    };
    let Some(input) = pending.inputs.get(pending.requested) else {
        return stmt.error("HY010", "No pending parameter token");
    };
    if token.is_null() || !metadata::writable(token as usize, size_of::<SQLPOINTER>()) {
        return stmt.error("HY009", "Inaccessible parameter token output");
    }
    token.write_unaligned(input.token as SQLPOINTER);
    pending.requested += 1;
    SQL_NEED_DATA
}

pub unsafe extern "win64" fn SQLCancel(hstmt: SQLHANDLE) -> SQLRETURN {
    let _hlock = odbc157::lock_handle_guard(hstmt, SQL_HANDLE_STMT);
    let mut state = odbc_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(OdbcHandle::Stmt(stmt)) = state.handles.get_mut(&(hstmt as usize)) else {
        return SQL_INVALID_HANDLE;
    };
    stmt.diag.clear();
    stmt.pending = None;
    if !stmt.batch_counts.is_empty() {
        stmt.reset_cursor();
    }
    SQL_SUCCESS
}

const SQL_MAX_ROWS: SQLINTEGER = 1;
const SQL_ROWSET_SIZE: SQLINTEGER = 9;
const SQL_ROW_NUMBER: SQLINTEGER = 14;
const SQL_ATTR_ROW_ARRAY_SIZE: SQLINTEGER = 27;

pub unsafe extern "win64" fn SQLSetConnectOption(
    hdbc: SQLHANDLE,
    option: SQLUSMALLINT,
    value: SQLULEN,
) -> SQLRETURN {
    set_connect_attr(hdbc, option as i32, value as SQLPOINTER, SQL_NTS, false)
}

pub unsafe extern "win64" fn SQLSetConnectOptionA(
    hdbc: SQLHANDLE,
    option: SQLUSMALLINT,
    value: SQLULEN,
) -> SQLRETURN {
    set_connect_attr(hdbc, option as i32, value as SQLPOINTER, SQL_NTS, false)
}

pub unsafe extern "win64" fn SQLSetConnectOptionW(
    hdbc: SQLHANDLE,
    option: SQLUSMALLINT,
    value: SQLULEN,
) -> SQLRETURN {
    set_connect_attr(hdbc, option as i32, value as SQLPOINTER, SQL_NTS, true)
}

pub unsafe extern "win64" fn SQLGetConnectOption(
    hdbc: SQLHANDLE,
    option: SQLUSMALLINT,
    value: SQLPOINTER,
) -> SQLRETURN {
    let buf_len = if option as i32 == SQL_ATTR_TRACEFILE {
        SQL_MAX_OPTION_STRING_LENGTH
    } else {
        0
    };
    get_connect_attr(hdbc, option as i32, value, buf_len, std::ptr::null_mut(), false)
}

pub unsafe extern "win64" fn SQLGetConnectOptionA(
    hdbc: SQLHANDLE,
    option: SQLUSMALLINT,
    value: SQLPOINTER,
) -> SQLRETURN {
    SQLGetConnectOption(hdbc, option, value)
}

pub unsafe extern "win64" fn SQLGetConnectOptionW(
    hdbc: SQLHANDLE,
    option: SQLUSMALLINT,
    value: SQLPOINTER,
) -> SQLRETURN {
    let buf_len = if option as i32 == SQL_ATTR_TRACEFILE {
        SQL_MAX_OPTION_STRING_LENGTH * 2
    } else {
        0
    };
    get_connect_attr(hdbc, option as i32, value, buf_len, std::ptr::null_mut(), true)
}

pub unsafe extern "win64" fn SQLSetStmtOption(
    hstmt: SQLHANDLE,
    option: SQLUSMALLINT,
    value: SQLULEN,
) -> SQLRETURN {
    match option as i32 {
        SQL_MAX_ROWS | SQL_ROWSET_SIZE | SQL_ATTR_RETRIEVE_DATA | SQL_ATTR_USE_BOOKMARKS => {
            SQLSetStmtAttr(hstmt, option as i32, value as SQLPOINTER, 0)
        }
        _ => statement_error(hstmt, "HY092", "Unsupported statement option"),
    }
}

pub unsafe extern "win64" fn SQLGetStmtOption(
    hstmt: SQLHANDLE,
    option: SQLUSMALLINT,
    value: SQLPOINTER,
) -> SQLRETURN {
    match option as i32 {
        SQL_MAX_ROWS | SQL_ROW_NUMBER | SQL_ROWSET_SIZE | SQL_ATTR_RETRIEVE_DATA | SQL_ATTR_USE_BOOKMARKS => {
            SQLGetStmtAttr(hstmt, option as i32, value, 0, std::ptr::null_mut())
        }
        _ => statement_error(hstmt, "HY092", "Unsupported statement option"),
    }
}

fn statement_error(hstmt: SQLHANDLE, state: &str, message: &str) -> SQLRETURN {
    let _hlock = odbc157::lock_handle_guard(hstmt, SQL_HANDLE_STMT);
    let mut st = odbc_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(OdbcHandle::Stmt(stmt)) = st.handles.get_mut(&(hstmt as usize)) else {
        return SQL_INVALID_HANDLE;
    };
    stmt.diag.clear();
    stmt.diag.push(DiagRecord::new(state, 0, message));
    SQL_ERROR
}

pub unsafe extern "win64" fn SQLBindParam(
    hstmt: SQLHANDLE,
    number: SQLUSMALLINT,
    value_type: SQLSMALLINT,
    parameter_type: SQLSMALLINT,
    column_size: SQLULEN,
    decimal_digits: SQLSMALLINT,
    value: SQLPOINTER,
    indicator: *mut SQLLEN,
) -> SQLRETURN {
    SQLBindParameter(
        hstmt,
        number,
        1,
        value_type,
        parameter_type,
        column_size,
        decimal_digits,
        value,
        0,
        indicator,
    )
}

pub unsafe extern "win64" fn SQLSetParam(
    hstmt: SQLHANDLE,
    number: SQLUSMALLINT,
    value_type: SQLSMALLINT,
    parameter_type: SQLSMALLINT,
    column_size: SQLULEN,
    decimal_digits: SQLSMALLINT,
    value: SQLPOINTER,
    indicator: *mut SQLLEN,
) -> SQLRETURN {
    // SQL_PARAM_INPUT_OUTPUT. SQLite has input markers only.
    SQLBindParameter(
        hstmt,
        number,
        2,
        value_type,
        parameter_type,
        column_size,
        decimal_digits,
        value,
        -1,
        indicator,
    )
}

pub unsafe extern "win64" fn SQLExtendedFetch(
    hstmt: SQLHANDLE,
    orientation: SQLUSMALLINT,
    offset: SQLLEN,
    row_count: *mut SQLULEN,
    row_status: *mut SQLUSMALLINT,
) -> SQLRETURN {
    rowset::fetch(hstmt, orientation, offset, Some((row_count, row_status)))
}

pub unsafe extern "win64" fn SQLNumParams(
    hstmt: SQLHANDLE,
    param_count_ptr: *mut SQLSMALLINT,
) -> SQLRETURN {
    let _hlock = odbc157::lock_handle_guard(hstmt, SQL_HANDLE_STMT);
    let mut state = odbc_state().lock().unwrap_or_else(|e| e.into_inner());
    let (stmt, db, _, _) = match connected_statement(&mut state, hstmt) {
        Ok(parts) => parts,
        Err(rc) => return rc,
    };
    if stmt.pending.is_some() {
        return stmt.error("HY010", "Parameter input is pending");
    }
    let count = if let Some((_, count)) = stmt.last_direct.as_ref() {
        *count
    } else if let Some(sql) = stmt.prepared_sql.as_deref() {
        match parameters::count_markers(db, sql) {
            Ok(n) => n,
            Err(diag) => {
                stmt.diag.push(diag);
                return SQL_ERROR;
            }
        }
    } else {
        return stmt.error("HY010", "No prepared or executed statement");
    };
    let Ok(count) = SQLSMALLINT::try_from(count) else {
        stmt.diag
            .push(DiagRecord::new("22003", 0, "Too many parameters"));
        return SQL_ERROR;
    };
    if !param_count_ptr.is_null() {
        if crate::kernel32::memory::inaccessible(param_count_ptr as usize, size_of::<SQLSMALLINT>(), true).is_some() {
            return stmt.error("HY009", "Inaccessible parameter count");
        }
        std::ptr::write_unaligned(param_count_ptr, count);
    }
    SQL_SUCCESS
}

pub unsafe extern "win64" fn SQLEndTran(
    handle_type: SQLSMALLINT,
    handle: SQLHANDLE,
    completion_type: SQLSMALLINT,
) -> SQLRETURN {
    let _hlock = odbc157::lock_handle_guard(handle, handle_type);
    let mut st = odbc_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(target) = st.handles.get_mut(&(handle as usize)) else {
        return SQL_INVALID_HANDLE;
    };
    if target.handle_type() != handle_type
        || !matches!(handle_type, SQL_HANDLE_DBC | SQL_HANDLE_ENV)
    {
        return SQL_INVALID_HANDLE;
    }
    target.diag_mut().clear();
    let sql = match completion_type {
        SQL_COMMIT => c"COMMIT",
        SQL_ROLLBACK => c"ROLLBACK",
        _ => {
            target
                .diag_mut()
                .push(DiagRecord::new("HY012", 0, "Invalid transaction operation"));
            return SQL_ERROR;
        }
    };
    if let OdbcHandle::Dbc(dbc) = target {
        if !dbc.connected {
            dbc.diag
                .push(DiagRecord::new("08003", 0, "Connection not open"));
            return SQL_ERROR;
        }
    }
    let mut result = SQL_SUCCESS;
    for (id, entry) in &mut st.handles {
        let OdbcHandle::Dbc(dbc) = entry else {
            continue;
        };
        let applies = if handle_type == SQL_HANDLE_ENV {
            dbc.env_id == handle as usize
        } else {
            *id == handle as usize
        };
        if !applies || dbc.sqlite_db == 0 {
            continue;
        }
        let db = dbc.sqlite_db as *mut c_void;
        if winsqlite3::sqlite3_get_autocommit(db) == 0 {
            if let Err(error) = transaction_sql(db, sql) {
                dbc.diag.clear();
                dbc.diag.push(error);
                result = SQL_ERROR;
            }
        }
    }
    if result == SQL_ERROR && handle_type == SQL_HANDLE_ENV {
        if let Some(OdbcHandle::Env(env)) = st.handles.get_mut(&(handle as usize)) {
            env.diag.push(DiagRecord::new(
                "HY000",
                0,
                "Transaction failed on a connection",
            ));
        }
    }
    result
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

const SQL_ATTR_PARAMS_PROCESSED_PTR: i32 = 21;
const SQL_ATTR_PARAMSET_SIZE: i32 = 22;
const SQL_ATTR_CURSOR_TYPE: i32 = 6;
const SQL_ATTR_CONCURRENCY: i32 = 7;

pub unsafe extern "win64" fn SQLParamOptions(
    hstmt: SQLHANDLE,
    count: SQLULEN,
    processed: *mut SQLULEN,
) -> SQLRETURN {
    let rc = SQLSetStmtAttr(hstmt, SQL_ATTR_PARAMSET_SIZE, count as SQLPOINTER, 0);
    if rc != SQL_SUCCESS {
        return rc;
    }
    SQLSetStmtAttr(hstmt, SQL_ATTR_PARAMS_PROCESSED_PTR, processed.cast(), 0)
}

pub unsafe extern "win64" fn SQLSetScrollOptions(
    hstmt: SQLHANDLE,
    concurrency: SQLUSMALLINT,
    keyset: SQLLEN,
    rowset: SQLUSMALLINT,
) -> SQLRETURN {
    let _hlock = odbc157::lock_handle_guard(hstmt, SQL_HANDLE_STMT);
    let mut state = odbc_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(OdbcHandle::Stmt(stmt)) = state.handles.get_mut(&(hstmt as usize)) else {
        return SQL_INVALID_HANDLE;
    };
    stmt.diag.clear();
    if concurrency != 1 || !matches!(keyset, 0 | -3) || rowset == 0
        || (keyset == 0 && stmt.bookmarks_enabled())
    {
        stmt.diag.push(DiagRecord::new(
            "HYC00",
            0,
            "Only read-only forward and static cursors are supported",
        ));
        return SQL_ERROR;
    }
    stmt.attrs
        .insert(SQL_ATTR_CURSOR_TYPE, if keyset == -3 { 3 } else { 0 });
    stmt.attrs.insert(SQL_ATTR_CONCURRENCY, 1);
    stmt.attrs.insert(SQL_ROWSET_SIZE, rowset as usize);
    SQL_SUCCESS
}

// SQL_POSITION and SQL_REFRESH operate on the last fetched block.
// Positioned writes and locking require a driver with updateable cursors.
pub unsafe extern "win64" fn SQLSetPos(
    hstmt: SQLHANDLE,
    row: SQLULEN,
    operation: SQLUSMALLINT,
    lock: SQLUSMALLINT,
) -> SQLRETURN {
    let _hlock = odbc157::lock_handle_guard(hstmt, SQL_HANDLE_STMT);
    if operation == 1 && lock == 0 {
        return rowset::refresh(hstmt, row);
    }
    let mut state = odbc_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(OdbcHandle::Stmt(stmt)) = state.handles.get_mut(&(hstmt as usize)) else {
        return SQL_INVALID_HANDLE;
    };
    stmt.diag.clear();
    if operation != 0 || lock != 0 {
        stmt.diag.push(DiagRecord::new(
            "HYC00",
            0,
            "Positioned updates and locks are not supported",
        ));
        return SQL_ERROR;
    }
    if row == 0 || stmt.attrs.get(&SQL_ATTR_CURSOR_TYPE) == Some(&0) {
        return stmt.error("HY109", "Invalid cursor position");
    }
    if row > stmt.rowset.count {
        stmt.diag.push(DiagRecord::new(
            "HY107",
            0,
            "No such row in the current rowset",
        ));
        return SQL_ERROR;
    }
    stmt.row_cursor = (stmt.rowset.first + row - 1) as isize;
    stmt.get_data = None;
    SQL_SUCCESS
}

struct ColumnRead {
    column: u16,
    target: i16,
    data: Vec<u8>,
    offset: usize,
    done: bool,
}

fn binary_cell(cell: &CellVal) -> Vec<u8> {
    match cell {
        CellVal::Blob(b) => b.clone(),
        CellVal::Text(s) => s.as_bytes().to_vec(),
        CellVal::Int(n) => n.to_le_bytes().to_vec(),
        CellVal::Float(f) => f.to_le_bytes().to_vec(),
        CellVal::Null => Vec::new(),
    }
}

pub unsafe extern "win64" fn SQLGetData(
    hstmt: SQLHANDLE,
    column: SQLUSMALLINT,
    target: SQLSMALLINT,
    output: SQLPOINTER,
    capacity: SQLLEN,
    indicator: *mut SQLLEN,
) -> SQLRETURN {
    let _hlock = odbc157::lock_handle_guard(hstmt, SQL_HANDLE_STMT);
    let mut state = odbc_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(OdbcHandle::Stmt(stmt)) = state.handles.get_mut(&(hstmt as usize)) else {
        return SQL_INVALID_HANDLE;
    };
    stmt.diag.clear();
    let Some(row) = stmt.rows.get(stmt.row_cursor as usize) else {
        stmt.diag
            .push(DiagRecord::new("24000", 0, "Invalid cursor state"));
        return SQL_ERROR;
    };
    let slot = (stmt.row_cursor as usize).saturating_sub(stmt.rowset.first);
    if (stmt.attrs.get(&SQL_ATTR_CURSOR_TYPE) == Some(&0) && stmt.rowset.capacity > 1)
        || stmt.rowset.failed_slots.binary_search(&slot).is_ok()
    {
        return stmt.error("HY109", "Invalid cursor position for SQLGetData");
    }
    let bookmark;
    let cell = if column == 0 {
        if !stmt.bookmarks_enabled() {
            return stmt.error("07009", "Bookmarks are disabled");
        }
        if target != SQL_C_BINARY {
            return stmt.error("HY003", "Expected SQL_C_VARBOOKMARK");
        }
        bookmark = CellVal::Blob(stmt.bookmark(stmt.row_cursor as usize).to_le_bytes().to_vec());
        &bookmark
    } else if let Some(cell) = row.get(column as usize - 1) {
        cell
    } else {
        return stmt.error("07009", "Invalid descriptor index");
    };
    if output.is_null() || capacity < 0 {
        stmt.diag.push(DiagRecord::new(
            if output.is_null() { "HY009" } else { "HY090" },
            0,
            "Invalid data output",
        ));
        return SQL_ERROR;
    }
    if matches!(cell, CellVal::Null) && indicator.is_null() {
        stmt.diag.push(DiagRecord::new(
            "22002",
            0,
            "Null value requires an indicator",
        ));
        return SQL_ERROR;
    }
    let target = if column == 0 { SQL_C_BINARY } else {
        default_target(&stmt.cols[column as usize - 1], target)
    };
    let width = match rowset::output_width(target, capacity) {
        Ok(n) => n,
        Err(diag) => {
            stmt.diag.push(diag);
            return SQL_ERROR;
        }
    };
    if !indicator.is_null()
        && crate::kernel32::memory::inaccessible(indicator as usize, size_of::<SQLLEN>(), true).is_some()
    {
        return stmt.error("HY009", "Inaccessible data indicator");
    }
    if stmt
        .get_data
        .as_ref()
        .is_none_or(|c| c.column != column || c.target != target)
    {
        let data = match target {
            SQL_C_BINARY => binary_cell(cell),
            SQL_C_WCHAR => cell_to_string(cell)
                .encode_utf16()
                .flat_map(u16::to_le_bytes)
                .collect(),
            SQL_C_CHAR => cell_to_string(cell).into_bytes(),
            _ => Vec::new(),
        };
        stmt.get_data = Some(ColumnRead {
            column,
            target,
            data,
            offset: 0,
            done: false,
        });
    }
    let Some(read) = stmt.get_data.as_mut() else {
        return SQL_ERROR;
    };
    if read.done {
        return SQL_NO_DATA;
    }
    if matches!(cell, CellVal::Null) || !matches!(target, SQL_C_CHAR | SQL_C_WCHAR | SQL_C_BINARY) {
        if !matches!(cell, CellVal::Null)
            && crate::kernel32::memory::inaccessible(output as usize, width, true).is_some()
        {
            return stmt.error("HY009", "Inaccessible data output");
        }
        return match write_cell_to_guest(cell, target, output, capacity, indicator) {
            Ok(warning) => {
                read.done = true;
                if let Some(diag) = warning {
                    stmt.diag.push(diag);
                    SQL_SUCCESS_WITH_INFO
                } else {
                    SQL_SUCCESS
                }
            }
            Err(diag) => {
                stmt.diag.push(diag);
                SQL_ERROR
            }
        };
    }
    let unit = match target {
        SQL_C_CHAR => 1,
        SQL_C_WCHAR => 2,
        _ => 0,
    };
    let room = (capacity as usize).saturating_sub(unit);
    let room = if unit == 2 { room & !1 } else { room };
    let remaining = read.data.len() - read.offset;
    let copy = remaining.min(room);
    let written = copy + unit.min(capacity as usize);
    if crate::kernel32::memory::inaccessible(output as usize, written, true).is_some() {
        return stmt.error("HY009", "Inaccessible data output");
    }
    if !indicator.is_null() {
        indicator.write_unaligned(remaining as isize);
    }
    if copy > 0 {
        std::ptr::copy_nonoverlapping(
            read.data.as_ptr().add(read.offset),
            output.cast::<u8>(),
            copy,
        );
    }
    if unit != 0 && capacity as usize >= unit {
        std::ptr::write_bytes(output.cast::<u8>().add(copy), 0, unit);
    }
    read.offset += copy;
    if copy < remaining {
        stmt.diag
            .push(DiagRecord::new("01004", 0, "String data, right truncated"));
        SQL_SUCCESS_WITH_INFO
    } else {
        read.done = true;
        SQL_SUCCESS
    }
}

// SQLGetInfoW strings use byte lengths, while numeric values use the
// SQLUSMALLINT or SQLUINTEGER width assigned to each information type.
unsafe fn local_info(
    hdbc: SQLHANDLE,
    kind: SQLUSMALLINT,
    output: SQLPOINTER,
    capacity: SQLSMALLINT,
    length: *mut SQLSMALLINT,
    wide: bool,
) -> SQLRETURN {
    let _hlock = odbc157::lock_handle_guard(hdbc, SQL_HANDLE_DBC);
    let mut state = odbc_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(OdbcHandle::Dbc(dbc)) = state.handles.get_mut(&(hdbc as usize)) else {
        return SQL_INVALID_HANDLE;
    };
    dbc.diag.clear();
    let version;
    let mut small: Option<u16> = None;
    let mut large: Option<u32> = None;
    let text = match kind {
        6 => {
            if dbc.driver_name.is_empty() {
                odbccp32::BUILTIN_SQLITE_DRIVER
            } else {
                dbc.driver_name.as_str()
            }
        }
        7 | 18 => {
            let n = winsqlite3::sqlite3_libversion_number();
            if n <= 0 {
                dbc.diag
                    .push(DiagRecord::new("IM003", 0, "SQLite driver unavailable"));
                return SQL_ERROR;
            }
            version = format!(
                "{:02}.{:02}.{:04}",
                n / 1_000_000,
                (n / 1_000) % 1000,
                n % 1000
            );
            &version
        }
        10 | 77 => "03.80",
        14 => "\\",
        17 => "SQLite",
        19 | 38 | 87 | 10002 => "Y",
        20 | 21 | 36 | 37 | 111 | 10003 => "N",
        25 => {
            if dbc.access_mode == 1 {
                "Y"
            } else {
                "N"
            }
        }
        29 => "\"",
        39 | 42 | 47 => "",
        45 => "table",
        0 | 1 | 22 | 30 | 35 => {
            small = Some(0);
            ""
        }
        23 | 24 | 46 => {
            small = Some(2);
            ""
        } // SQL_CB_PRESERVE / SQL_TC_ALL
        28 | 93 => {
            small = Some(4);
            ""
        } // SQL_IC_MIXED
        85 => {
            small = Some(1);
            ""
        } // SQL_NC_LOW
        8 => {
            large = Some(0xbf);
            ""
        } // NEXT, FIRST, LAST, PRIOR, ABSOLUTE, RELATIVE, BOOKMARK
        26 | 72 => {
            large = Some(8);
            ""
        } // SQL_TXN_SERIALIZABLE
        44 => {
            large = Some(0x11);
            ""
        } // SQL_SO_FORWARD_ONLY | SQL_SO_STATIC
        78 | 79 => {
            large = Some(if kind == 78 { 1 } else { 3 });
            ""
        } // SQL_LCK_NO_CHANGE / SQL_POS_POSITION | SQL_POS_REFRESH
        81 => {
            large = Some(0xf);
            ""
        } // SQL_GD_ANY_COLUMN | SQL_GD_ANY_ORDER | SQL_GD_BLOCK | SQL_GD_BOUND
        82 => {
            large = Some(0x48);
            ""
        } // SQL_BP_SCROLL | SQL_BP_TRANSACTION (materialized static cursor)
        153 | 154 => {
            large = Some(if kind == 153 { 1 } else { 3 });
            ""
        } // SQL_PARC_BATCH / SQL_PAS_NO_SELECT
        146 | 167 => {
            // Forward-only cursors only advance. Static cursors also support
            // scrolling, bookmarks, SQL_POSITION and SQL_REFRESH without locks.
            large = Some(if kind == 167 { 0x0008_124f } else { 1 });
            ""
        }
        147 | 168 => {
            large = Some(0x1001);
            ""
        } // SQL_CA2_READ_ONLY_CONCURRENCY | SQL_CA2_CRC_EXACT
        _ => {
            dbc.diag
                .push(DiagRecord::new("HY096", 0, "Unsupported information type"));
            return SQL_ERROR;
        }
    };
    let width = if small.is_some() {
        2
    } else if large.is_some() {
        4
    } else {
        capacity.max(0) as usize
    };
    if !metadata::writable(output as usize, width) || !metadata::writable(length as usize, 2) {
        dbc.diag.push(DiagRecord::new("HY009", 0, "Inaccessible information output"));
        return SQL_ERROR;
    }
    let (truncated, len) = if let Some(v) = small {
        if !output.is_null() {
            output.cast::<u16>().write_unaligned(v);
        }
        (false, 2)
    } else if let Some(v) = large {
        if !output.is_null() {
            output.cast::<u32>().write_unaligned(v);
        }
        (false, 4)
    } else if capacity < 0 {
        dbc.diag.push(DiagRecord::new(
            "HY090",
            0,
            "Invalid information buffer length",
        ));
        return SQL_ERROR;
    } else if wide {
        let (tr, n) = write_sql_str_w(text, output.cast(), i32::from(capacity) / 2);
        (tr, n * 2)
    } else {
        write_sql_str_a(text, output.cast(), i32::from(capacity))
    };
    if !length.is_null() {
        length.write_unaligned(len.min(i16::MAX as usize) as i16);
    }
    if !output.is_null() && truncated {
        dbc.diag
            .push(DiagRecord::new("01004", 0, "String data, right truncated"));
        SQL_SUCCESS_WITH_INFO
    } else {
        SQL_SUCCESS
    }
}

pub unsafe extern "win64" fn SQLGetInfo(
    hdbc: SQLHANDLE,
    kind: SQLUSMALLINT,
    output: SQLPOINTER,
    capacity: SQLSMALLINT,
    length: *mut SQLSMALLINT,
) -> SQLRETURN {
    local_info(hdbc, kind, output, capacity, length, false)
}

pub unsafe extern "win64" fn SQLGetInfoA(
    hdbc: SQLHANDLE,
    kind: SQLUSMALLINT,
    output: SQLPOINTER,
    capacity: SQLSMALLINT,
    length: *mut SQLSMALLINT,
) -> SQLRETURN {
    SQLGetInfo(hdbc, kind, output, capacity, length)
}

pub unsafe extern "win64" fn SQLGetInfoW(
    hdbc: SQLHANDLE,
    kind: SQLUSMALLINT,
    output: SQLPOINTER,
    capacity: SQLSMALLINT,
    length: *mut SQLSMALLINT,
) -> SQLRETURN {
    local_info(hdbc, kind, output, capacity, length, true)
}

// SQL_API_* identifiers in Wine include/sql.h and sqlext.h differ from
// the DLL ordinals. Keep both ODBC 2 and ODBC 3 capability masks honest.
const SUPPORTED_FUNCTIONS: &[u16] = &[
    1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 40, 41,
    42,
    43, 44, 45, 46, 47, 48, 49, 50, 51, 52, 53, 54, 55, 56, 57, 58, 59, 60, 61, 62, 63, 64, 65, 66, 67,
    68, 69, 70, 71,
    72, 73, 1001, 1002, 1003, 1004, 1005, 1006, 1007, 1008, 1009, 1010, 1011, 1012, 1014, 1016,
    1017, 1018, 1019, 1020, 1021,
];
pub unsafe extern "win64" fn SQLGetFunctions(
    hdbc: SQLHANDLE,
    function_id: SQLUSMALLINT,
    supported_ptr: *mut SQLUSMALLINT,
) -> SQLRETURN {
    let _hlock = odbc157::lock_handle_guard(hdbc, SQL_HANDLE_DBC);
    let mut st = odbc_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(OdbcHandle::Dbc(dbc)) = st.handles.get_mut(&(hdbc as usize)) else {
        return SQL_INVALID_HANDLE;
    };
    dbc.diag.clear();
    let units = match function_id { 999 => 250, 0 => 100, _ => 1 };
    if supported_ptr.is_null() || !metadata::writable(supported_ptr as usize, units * size_of::<u16>()) {
        dbc.diag
            .push(DiagRecord::new("HY009", 0, "Inaccessible capability output"));
        return SQL_ERROR;
    }
    match function_id {
        999 => {
            let mut bits = [0u16; 250];
            for &id in SUPPORTED_FUNCTIONS {
                bits[id as usize >> 4] |= 1u16 << (id & 15);
            }
            for (i, value) in bits.iter().enumerate() {
                supported_ptr.add(i).write_unaligned(*value);
            }
        }
        0 => {
            for i in 0..100 {
                supported_ptr
                    .add(i)
                    .write_unaligned(u16::from(SUPPORTED_FUNCTIONS.contains(&(i as u16))));
            }
        }
        id => supported_ptr.write_unaligned(u16::from(SUPPORTED_FUNCTIONS.contains(&id))),
    }
    SQL_SUCCESS
}

// Wine 12.0-rc2 dlls/odbc32/{odbc32.spec,proxyodbc.c} and
// include/{sql.h,sqlext.h,sqlucode.h}, Copyright (C) 1999 Xiang Li,
// Corel Corporation, LGPL-2.1-or-later. The built-in SQLite driver exposes
// the main database as an unqualified namespace. Unknown catalog values
// (constraint names, cardinality, deferrability) are SQL NULL.
enum CatalogCall {
    Tables,
    Columns,
    PrimaryKeys,
    ForeignKeys,
    Statistics(SQLUSMALLINT, SQLUSMALLINT),
    SpecialColumns(SQLUSMALLINT, SQLUSMALLINT, SQLUSMALLINT),
}

fn catalog_column_type(name: &str, column_count: usize) -> (SQLSMALLINT, usize) {
    match name {
        "COLUMN_SIZE" | "BUFFER_LENGTH" | "CHAR_OCTET_LENGTH" | "CARDINALITY" | "PAGES"
        | "NUM_PREC_RADIX" | "INTERVAL_PRECISION" => (SQL_INTEGER_TYPE, 10),
        "ORDINAL_POSITION" if column_count == 18 => (SQL_INTEGER_TYPE, 10),
        "DATA_TYPE" | "NULLABLE" | "DECIMAL_DIGITS" | "SQL_DATA_TYPE" | "SQL_DATETIME_SUB"
        | "KEY_SEQ" | "UPDATE_RULE" | "DELETE_RULE" | "DEFERRABILITY" | "NON_UNIQUE" | "TYPE"
        | "ORDINAL_POSITION" | "PSEUDO_COLUMN" | "SCOPE" | "CASE_SENSITIVE" | "SEARCHABLE"
        | "UNSIGNED_ATTRIBUTE" | "FIXED_PREC_SCALE" | "AUTO_UNIQUE_VALUE" | "MINIMUM_SCALE"
        | "MAXIMUM_SCALE" => (SQL_SMALLINT_TYPE, 5),
        _ => (SQL_VARCHAR, 255),
    }
}

// The xinfo pragma includes generated columns. Omit hidden virtual-table
// implementation columns while keeping generated columns in declaration order.
const COLUMN_FIELDS: &str = r#"
    WITH fields AS (
      SELECT m.name AS tbl, m.sql AS ddl, p.cid, p.name AS col, p.pk, p.dflt_value,
        coalesce(nullif(p.type,''),'BLOB') AS decl,
        CASE WHEN upper(p.type) LIKE '%INT%' THEN 4
             WHEN upper(p.type) LIKE '%BLOB%' OR upper(p.type) LIKE '%BIN%' OR p.type='' THEN -3
             WHEN upper(p.type) LIKE '%REAL%' OR upper(p.type) LIKE '%FLOA%'
               OR upper(p.type) LIKE '%DOUB%' THEN 8 ELSE 12 END AS dtype,
        CASE WHEN p."notnull" OR (p.pk AND (upper(p.type)='INTEGER'
             OR upper(m.sql) LIKE '%WITHOUT ROWID%')) THEN 0 ELSE 1 END AS can_null
      FROM main.sqlite_master AS m JOIN pragma_table_xinfo(m.name, 'main') AS p
      WHERE m.type IN ('table','view') AND m.name NOT GLOB 'sqlite_*' AND p.hidden != 1
        AND '' LIKE coalesce(?1,'%') ESCAPE '\' AND '' LIKE coalesce(?2,'%') ESCAPE '\'
    ), sizes AS (
      SELECT *, CASE dtype WHEN 4 THEN 10 WHEN 8 THEN 15 WHEN -3 THEN 4096
                  ELSE coalesce(nullif(cast(substr(decl, nullif(instr(decl,'('),0)+1) AS INTEGER),0),255)
                END AS width
      FROM fields
    )"#;

const ODBC_COLUMNS: &str = r#"
    SELECT NULL AS TABLE_CAT, NULL AS TABLE_SCHEM, tbl AS TABLE_NAME, col AS COLUMN_NAME,
      dtype AS DATA_TYPE, decl AS TYPE_NAME, width AS COLUMN_SIZE,
      CASE dtype WHEN 4 THEN 4 WHEN 8 THEN 8 ELSE width END AS BUFFER_LENGTH,
      CASE dtype WHEN 4 THEN 0 END AS DECIMAL_DIGITS,
      CASE dtype WHEN 4 THEN 10 WHEN 8 THEN 2 END AS NUM_PREC_RADIX,
      can_null AS NULLABLE, NULL AS REMARKS, dflt_value AS COLUMN_DEF,
      dtype AS SQL_DATA_TYPE, NULL AS SQL_DATETIME_SUB,
      CASE WHEN dtype IN (-3,12) THEN width END AS CHAR_OCTET_LENGTH,
      cid + 1 AS ORDINAL_POSITION, CASE can_null WHEN 1 THEN 'YES' ELSE 'NO' END AS IS_NULLABLE
    FROM sizes WHERE tbl LIKE coalesce(?3,'%') ESCAPE '\' AND col LIKE coalesce(?4,'%') ESCAPE '\'
    ORDER BY tbl, cid"#;

const ODBC_SPECIAL_COLUMNS: &str = r#"
    SELECT 2 AS SCOPE, col AS COLUMN_NAME, dtype AS DATA_TYPE, decl AS TYPE_NAME,
        width AS COLUMN_SIZE, CASE dtype WHEN 4 THEN 4 WHEN 8 THEN 8 ELSE width END AS BUFFER_LENGTH,
        CASE dtype WHEN 4 THEN 0 END AS DECIMAL_DIGITS, 1 AS PSEUDO_COLUMN
    FROM sizes WHERE tbl=?3 COLLATE NOCASE AND pk>0 AND ?4='1'
      AND (?5='1' OR NOT EXISTS (SELECT 1 FROM sizes AS other
            WHERE other.tbl=sizes.tbl AND other.pk>0 AND other.can_null))
    UNION ALL
    SELECT 2, 'rowid', -5, 'INTEGER', 19, 8, 0, 2
    FROM main.sqlite_master AS m WHERE m.type='table' AND m.name=?3 COLLATE NOCASE
      AND ?4='1' AND upper(m.sql) NOT LIKE '%WITHOUT ROWID%'
      AND EXISTS (SELECT 1 FROM fields WHERE tbl=m.name)
      AND NOT EXISTS (SELECT 1 FROM fields WHERE tbl=m.name AND (pk>0 OR lower(col)='rowid'))"#;

const ODBC_PRIMARY_KEYS: &str = r#"
    SELECT NULL AS TABLE_CAT, NULL AS TABLE_SCHEM, m.name AS TABLE_NAME, p.name AS COLUMN_NAME,
        p.pk AS KEY_SEQ, NULL AS PK_NAME
    FROM main.sqlite_master AS m JOIN pragma_table_xinfo(m.name,'main') AS p
    WHERE m.type='table' AND p.pk>0 AND m.name=?3 COLLATE NOCASE
      AND coalesce(?1,'')='' AND coalesce(?2,'')='' ORDER BY p.pk"#;

const ODBC_FOREIGN_KEYS: &str = r#"
    SELECT NULL AS PKTABLE_CAT, NULL AS PKTABLE_SCHEM, f."table" AS PKTABLE_NAME,
        coalesce(f."to", (SELECT p.name FROM pragma_table_info(f."table",'main') AS p
                          WHERE p.pk=f.seq+1)) AS PKCOLUMN_NAME,
        NULL AS FKTABLE_CAT, NULL AS FKTABLE_SCHEM, m.name AS FKTABLE_NAME, f."from" AS FKCOLUMN_NAME,
        f.seq+1 AS KEY_SEQ,
        CASE f.on_update WHEN 'CASCADE' THEN 0 WHEN 'RESTRICT' THEN 1 WHEN 'SET NULL' THEN 2
             WHEN 'NO ACTION' THEN 3 WHEN 'SET DEFAULT' THEN 4 END AS UPDATE_RULE,
        CASE f.on_delete WHEN 'CASCADE' THEN 0 WHEN 'RESTRICT' THEN 1 WHEN 'SET NULL' THEN 2
             WHEN 'NO ACTION' THEN 3 WHEN 'SET DEFAULT' THEN 4 END AS DELETE_RULE,
        NULL AS FK_NAME, NULL AS PK_NAME, NULL AS DEFERRABILITY
    FROM main.sqlite_master AS m JOIN pragma_foreign_key_list(m.name,'main') AS f
    WHERE m.type='table' AND (?3 IS NULL OR f."table"=?3 COLLATE NOCASE)
      AND (?6 IS NULL OR m.name=?6 COLLATE NOCASE)
      AND coalesce(?1,'')='' AND coalesce(?2,'')='' AND coalesce(?4,'')='' AND coalesce(?5,'')=''
    ORDER BY f."table", m.name, f.id, f.seq"#;

const ODBC_STATISTICS: &str = r#"
    SELECT NULL AS TABLE_CAT, NULL AS TABLE_SCHEM, m.name AS TABLE_NAME,
        1-i."unique" AS NON_UNIQUE, NULL AS INDEX_QUALIFIER, i.name AS INDEX_NAME,
        3 AS TYPE, x.seqno+1 AS ORDINAL_POSITION, x.name AS COLUMN_NAME,
        CASE x."desc" WHEN 1 THEN 'D' ELSE 'A' END AS ASC_OR_DESC,
        NULL AS CARDINALITY, NULL AS PAGES, NULL AS FILTER_CONDITION
    FROM main.sqlite_master AS m JOIN pragma_index_list(m.name,'main') AS i
        JOIN pragma_index_xinfo(i.name,'main') AS x
    WHERE m.type='table' AND m.name=?3 COLLATE NOCASE AND x."key"=1
        AND coalesce(?1,'')='' AND coalesce(?2,'')='' AND (i."unique"=1 OR ?4='1')
    ORDER BY NON_UNIQUE, i.name, x.seqno"#;

const ODBC_TABLES: &str = r#"
    SELECT NULL AS TABLE_CAT, NULL AS TABLE_SCHEM, name AS TABLE_NAME,
        upper(type) AS TABLE_TYPE, NULL AS REMARKS
    FROM main.sqlite_master WHERE type IN ('table','view') AND name NOT GLOB 'sqlite_*'
        AND '' LIKE coalesce(?1,'%') ESCAPE '\' AND '' LIKE coalesce(?2,'%') ESCAPE '\'
        AND name LIKE coalesce(?3,'%') ESCAPE '\'
        AND (?4 IS NULL OR instr(?4, ',' || upper(type) || ',') > 0)
    ORDER BY TABLE_TYPE, name"#;

const ODBC_TABLE_TYPES: &str = "
    SELECT NULL AS TABLE_CAT, NULL AS TABLE_SCHEM, NULL AS TABLE_NAME,
        'TABLE' AS TABLE_TYPE, NULL AS REMARKS UNION ALL SELECT NULL,NULL,NULL,'VIEW',NULL";

unsafe fn catalog_query(
    hstmt: SQLHANDLE,
    operation: CatalogCall,
    wide: bool,
    inputs: &[(*const c_void, SQLSMALLINT)],
) -> SQLRETURN {
    let _hlock = odbc157::lock_handle_guard(hstmt, SQL_HANDLE_STMT);
    let metadata_id = {
        let state = odbc_state().lock().unwrap_or_else(|e| e.into_inner());
        let Some(OdbcHandle::Stmt(stmt)) = state.handles.get(&(hstmt as usize)) else {
            return SQL_INVALID_HANDLE;
        };
        stmt.attrs.get(&SQL_ATTR_METADATA_ID) == Some(&1)
    };
    let mut args = Vec::with_capacity(inputs.len() + 2);
    for &(ptr, len) in inputs {
        if ptr.is_null() {
            args.push(None);
        } else if len < 0 && i32::from(len) != SQL_NTS {
            return statement_error(hstmt, "HY090", "Invalid catalog string length");
        } else if wide {
            args.push(Some(read_sql_str_w(ptr.cast(), i32::from(len))));
        } else {
            args.push(Some(read_sql_str_a(ptr.cast(), i32::from(len))));
        }
    }
    if metadata_id {
        if let Err(reason) = catalog::identifier_filters(&operation, &mut args) {
            return statement_error(hstmt, "HY009", reason);
        }
    }
    let combined;
    let sql = match operation {
        CatalogCall::Tables => {
            if !metadata_id && args[..3].iter().all(|a| a.as_deref() == Some("")) && args[3].as_deref() == Some("%")
            {
                ODBC_TABLE_TYPES
            } else {
                args[3] = args[3].take().map(|list| {
                    let types = list
                        .split(',')
                        .map(|s| s.trim().trim_matches('\'').to_ascii_uppercase())
                        .collect::<Vec<_>>()
                        .join(",");
                    format!(",{types},")
                });
                ODBC_TABLES
            }
        }
        CatalogCall::Columns => {
            combined = format!("{COLUMN_FIELDS} {ODBC_COLUMNS}");
            &combined
        }
        CatalogCall::ForeignKeys => {
            if args[2].is_none() && args[5].is_none() {
                return statement_error(hstmt, "HY009", "Primary or foreign table required");
            }
            ODBC_FOREIGN_KEYS
        }
        _ if args[2].is_none() => return statement_error(hstmt, "HY009", "Table name required"),
        CatalogCall::PrimaryKeys => ODBC_PRIMARY_KEYS,
        CatalogCall::Statistics(unique, accuracy) => {
            if unique > 1 {
                return statement_error(hstmt, "HY100", "Invalid uniqueness option");
            }
            if accuracy > 1 {
                return statement_error(hstmt, "HY101", "Invalid accuracy option");
            }
            args.push(Some(unique.to_string()));
            ODBC_STATISTICS
        }
        CatalogCall::SpecialColumns(identifier, scope, nullable) => {
            if !matches!(identifier, 1 | 2) {
                return statement_error(hstmt, "HY097", "Invalid identifier type");
            }
            if scope > 2 {
                return statement_error(hstmt, "HY098", "Invalid scope");
            }
            if nullable > 1 {
                return statement_error(hstmt, "HY099", "Invalid nullability");
            }
            args.push(Some(identifier.to_string()));
            args.push(Some(nullable.to_string()));
            combined = format!("{COLUMN_FIELDS} {ODBC_SPECIAL_COLUMNS}");
            &combined
        }
    };
    execute_local(hstmt, sql, Some(&args))
}

pub unsafe extern "win64" fn SQLGetTypeInfo(hstmt: SQLHANDLE, data_type: SQLSMALLINT) -> SQLRETURN {
    // Only types produced by the local driver's column mapping are listed.
    let sql = r#"
        WITH types(tname,tcode,width,prefix,suffix,radix) AS (VALUES
          ('BLOB',-3,4096,'X''','''',NULL),('INTEGER',4,10,NULL,NULL,10),
          ('DOUBLE',8,15,NULL,NULL,2),('VARCHAR',12,255,'''','''',NULL))
        SELECT tname AS TYPE_NAME, tcode AS DATA_TYPE, width AS COLUMN_SIZE,
          prefix AS LITERAL_PREFIX, suffix AS LITERAL_SUFFIX, CASE tcode WHEN 12 THEN 'length' END AS CREATE_PARAMS,
          1 AS NULLABLE, tcode=12 AS CASE_SENSITIVE, CASE tcode WHEN 12 THEN 3 ELSE 2 END AS SEARCHABLE,
          CASE WHEN radix IS NOT NULL THEN 0 END AS UNSIGNED_ATTRIBUTE, 0 AS FIXED_PREC_SCALE,
          CASE tcode WHEN 4 THEN 1 END AS AUTO_UNIQUE_VALUE, NULL AS LOCAL_TYPE_NAME,
          CASE tcode WHEN 4 THEN 0 END AS MINIMUM_SCALE, CASE tcode WHEN 4 THEN 0 END AS MAXIMUM_SCALE,
          tcode AS SQL_DATA_TYPE, NULL AS SQL_DATETIME_SUB, radix AS NUM_PREC_RADIX, NULL AS INTERVAL_PRECISION
        FROM types WHERE ?1='0' OR tcode=CAST(?1 AS INTEGER) ORDER BY tcode"#;
    execute_local(hstmt, sql, Some(&[Some(data_type.to_string())]))
}

pub unsafe extern "win64" fn SQLTables(
    hstmt: SQLHANDLE,
    catalog: *const u8,
    catalog_len: SQLSMALLINT,
    schema: *const u8,
    schema_len: SQLSMALLINT,
    table: *const u8,
    table_len: SQLSMALLINT,
    types: *const u8,
    types_len: SQLSMALLINT,
) -> SQLRETURN {
    catalog_query(
        hstmt,
        CatalogCall::Tables,
        false,
        &[
            (catalog.cast(), catalog_len),
            (schema.cast(), schema_len),
            (table.cast(), table_len),
            (types.cast(), types_len),
        ],
    )
}

pub unsafe extern "win64" fn SQLTablesA(
    hstmt: SQLHANDLE,
    catalog: *const u8,
    catalog_len: SQLSMALLINT,
    schema: *const u8,
    schema_len: SQLSMALLINT,
    table: *const u8,
    table_len: SQLSMALLINT,
    types: *const u8,
    types_len: SQLSMALLINT,
) -> SQLRETURN {
    SQLTables(
        hstmt,
        catalog,
        catalog_len,
        schema,
        schema_len,
        table,
        table_len,
        types,
        types_len,
    )
}

pub unsafe extern "win64" fn SQLTablesW(
    hstmt: SQLHANDLE,
    catalog: *const u16,
    catalog_len: SQLSMALLINT,
    schema: *const u16,
    schema_len: SQLSMALLINT,
    table: *const u16,
    table_len: SQLSMALLINT,
    types: *const u16,
    types_len: SQLSMALLINT,
) -> SQLRETURN {
    catalog_query(
        hstmt,
        CatalogCall::Tables,
        true,
        &[
            (catalog.cast(), catalog_len),
            (schema.cast(), schema_len),
            (table.cast(), table_len),
            (types.cast(), types_len),
        ],
    )
}

pub unsafe extern "win64" fn SQLColumns(
    hstmt: SQLHANDLE,
    catalog: *const u8,
    catalog_len: SQLSMALLINT,
    schema: *const u8,
    schema_len: SQLSMALLINT,
    table: *const u8,
    table_len: SQLSMALLINT,
    column: *const u8,
    column_len: SQLSMALLINT,
) -> SQLRETURN {
    catalog_query(
        hstmt,
        CatalogCall::Columns,
        false,
        &[
            (catalog.cast(), catalog_len),
            (schema.cast(), schema_len),
            (table.cast(), table_len),
            (column.cast(), column_len),
        ],
    )
}

pub unsafe extern "win64" fn SQLColumnsA(
    hstmt: SQLHANDLE,
    catalog: *const u8,
    catalog_len: SQLSMALLINT,
    schema: *const u8,
    schema_len: SQLSMALLINT,
    table: *const u8,
    table_len: SQLSMALLINT,
    column: *const u8,
    column_len: SQLSMALLINT,
) -> SQLRETURN {
    SQLColumns(
        hstmt,
        catalog,
        catalog_len,
        schema,
        schema_len,
        table,
        table_len,
        column,
        column_len,
    )
}

pub unsafe extern "win64" fn SQLColumnsW(
    hstmt: SQLHANDLE,
    catalog: *const u16,
    catalog_len: SQLSMALLINT,
    schema: *const u16,
    schema_len: SQLSMALLINT,
    table: *const u16,
    table_len: SQLSMALLINT,
    column: *const u16,
    column_len: SQLSMALLINT,
) -> SQLRETURN {
    catalog_query(
        hstmt,
        CatalogCall::Columns,
        true,
        &[
            (catalog.cast(), catalog_len),
            (schema.cast(), schema_len),
            (table.cast(), table_len),
            (column.cast(), column_len),
        ],
    )
}

pub unsafe extern "win64" fn SQLPrimaryKeys(
    hstmt: SQLHANDLE,
    catalog: *const u8,
    catalog_len: SQLSMALLINT,
    schema: *const u8,
    schema_len: SQLSMALLINT,
    table: *const u8,
    table_len: SQLSMALLINT,
) -> SQLRETURN {
    catalog_query(
        hstmt,
        CatalogCall::PrimaryKeys,
        false,
        &[
            (catalog.cast(), catalog_len),
            (schema.cast(), schema_len),
            (table.cast(), table_len),
        ],
    )
}

pub unsafe extern "win64" fn SQLPrimaryKeysA(
    hstmt: SQLHANDLE,
    catalog: *const u8,
    catalog_len: SQLSMALLINT,
    schema: *const u8,
    schema_len: SQLSMALLINT,
    table: *const u8,
    table_len: SQLSMALLINT,
) -> SQLRETURN {
    SQLPrimaryKeys(
        hstmt,
        catalog,
        catalog_len,
        schema,
        schema_len,
        table,
        table_len,
    )
}

pub unsafe extern "win64" fn SQLPrimaryKeysW(
    hstmt: SQLHANDLE,
    catalog: *const u16,
    catalog_len: SQLSMALLINT,
    schema: *const u16,
    schema_len: SQLSMALLINT,
    table: *const u16,
    table_len: SQLSMALLINT,
) -> SQLRETURN {
    catalog_query(
        hstmt,
        CatalogCall::PrimaryKeys,
        true,
        &[
            (catalog.cast(), catalog_len),
            (schema.cast(), schema_len),
            (table.cast(), table_len),
        ],
    )
}

pub unsafe extern "win64" fn SQLForeignKeys(
    hstmt: SQLHANDLE,
    pk_catalog: *const u8,
    pk_catalog_len: SQLSMALLINT,
    pk_schema: *const u8,
    pk_schema_len: SQLSMALLINT,
    pk_table: *const u8,
    pk_table_len: SQLSMALLINT,
    fk_catalog: *const u8,
    fk_catalog_len: SQLSMALLINT,
    fk_schema: *const u8,
    fk_schema_len: SQLSMALLINT,
    fk_table: *const u8,
    fk_table_len: SQLSMALLINT,
) -> SQLRETURN {
    catalog_query(
        hstmt,
        CatalogCall::ForeignKeys,
        false,
        &[
            (pk_catalog.cast(), pk_catalog_len),
            (pk_schema.cast(), pk_schema_len),
            (pk_table.cast(), pk_table_len),
            (fk_catalog.cast(), fk_catalog_len),
            (fk_schema.cast(), fk_schema_len),
            (fk_table.cast(), fk_table_len),
        ],
    )
}

pub unsafe extern "win64" fn SQLForeignKeysA(
    hstmt: SQLHANDLE,
    pk_catalog: *const u8,
    pk_catalog_len: SQLSMALLINT,
    pk_schema: *const u8,
    pk_schema_len: SQLSMALLINT,
    pk_table: *const u8,
    pk_table_len: SQLSMALLINT,
    fk_catalog: *const u8,
    fk_catalog_len: SQLSMALLINT,
    fk_schema: *const u8,
    fk_schema_len: SQLSMALLINT,
    fk_table: *const u8,
    fk_table_len: SQLSMALLINT,
) -> SQLRETURN {
    SQLForeignKeys(
        hstmt,
        pk_catalog,
        pk_catalog_len,
        pk_schema,
        pk_schema_len,
        pk_table,
        pk_table_len,
        fk_catalog,
        fk_catalog_len,
        fk_schema,
        fk_schema_len,
        fk_table,
        fk_table_len,
    )
}

pub unsafe extern "win64" fn SQLForeignKeysW(
    hstmt: SQLHANDLE,
    pk_catalog: *const u16,
    pk_catalog_len: SQLSMALLINT,
    pk_schema: *const u16,
    pk_schema_len: SQLSMALLINT,
    pk_table: *const u16,
    pk_table_len: SQLSMALLINT,
    fk_catalog: *const u16,
    fk_catalog_len: SQLSMALLINT,
    fk_schema: *const u16,
    fk_schema_len: SQLSMALLINT,
    fk_table: *const u16,
    fk_table_len: SQLSMALLINT,
) -> SQLRETURN {
    catalog_query(
        hstmt,
        CatalogCall::ForeignKeys,
        true,
        &[
            (pk_catalog.cast(), pk_catalog_len),
            (pk_schema.cast(), pk_schema_len),
            (pk_table.cast(), pk_table_len),
            (fk_catalog.cast(), fk_catalog_len),
            (fk_schema.cast(), fk_schema_len),
            (fk_table.cast(), fk_table_len),
        ],
    )
}

pub unsafe extern "win64" fn SQLStatistics(
    hstmt: SQLHANDLE,
    catalog: *const u8,
    catalog_len: SQLSMALLINT,
    schema: *const u8,
    schema_len: SQLSMALLINT,
    table: *const u8,
    table_len: SQLSMALLINT,
    unique: SQLUSMALLINT,
    accuracy: SQLUSMALLINT,
) -> SQLRETURN {
    catalog_query(
        hstmt,
        CatalogCall::Statistics(unique, accuracy),
        false,
        &[
            (catalog.cast(), catalog_len),
            (schema.cast(), schema_len),
            (table.cast(), table_len),
        ],
    )
}

pub unsafe extern "win64" fn SQLStatisticsA(
    hstmt: SQLHANDLE,
    catalog: *const u8,
    catalog_len: SQLSMALLINT,
    schema: *const u8,
    schema_len: SQLSMALLINT,
    table: *const u8,
    table_len: SQLSMALLINT,
    unique: SQLUSMALLINT,
    accuracy: SQLUSMALLINT,
) -> SQLRETURN {
    SQLStatistics(
        hstmt,
        catalog,
        catalog_len,
        schema,
        schema_len,
        table,
        table_len,
        unique,
        accuracy,
    )
}

pub unsafe extern "win64" fn SQLStatisticsW(
    hstmt: SQLHANDLE,
    catalog: *const u16,
    catalog_len: SQLSMALLINT,
    schema: *const u16,
    schema_len: SQLSMALLINT,
    table: *const u16,
    table_len: SQLSMALLINT,
    unique: SQLUSMALLINT,
    accuracy: SQLUSMALLINT,
) -> SQLRETURN {
    catalog_query(
        hstmt,
        CatalogCall::Statistics(unique, accuracy),
        true,
        &[
            (catalog.cast(), catalog_len),
            (schema.cast(), schema_len),
            (table.cast(), table_len),
        ],
    )
}

// Scope and nullable occupy separate eight-byte Win64 stack slots. Darwin
// otherwise packs these two 16-bit parameters into one slot after x0..x7.
pub unsafe extern "win64" fn SQLSpecialColumns(
    hstmt: SQLHANDLE,
    identifier: SQLUSMALLINT,
    catalog: *const u8,
    catalog_len: SQLSMALLINT,
    schema: *const u8,
    schema_len: SQLSMALLINT,
    table: *const u8,
    table_len: SQLSMALLINT,
    scope: u64,
    nullable: u64,
) -> SQLRETURN {
    catalog_query(
        hstmt,
        CatalogCall::SpecialColumns(identifier, scope as u16, nullable as u16),
        false,
        &[
            (catalog.cast(), catalog_len),
            (schema.cast(), schema_len),
            (table.cast(), table_len),
        ],
    )
}

pub unsafe extern "win64" fn SQLSpecialColumnsA(
    hstmt: SQLHANDLE,
    identifier: SQLUSMALLINT,
    catalog: *const u8,
    catalog_len: SQLSMALLINT,
    schema: *const u8,
    schema_len: SQLSMALLINT,
    table: *const u8,
    table_len: SQLSMALLINT,
    scope: u64,
    nullable: u64,
) -> SQLRETURN {
    SQLSpecialColumns(
        hstmt,
        identifier,
        catalog,
        catalog_len,
        schema,
        schema_len,
        table,
        table_len,
        scope,
        nullable,
    )
}

pub unsafe extern "win64" fn SQLSpecialColumnsW(
    hstmt: SQLHANDLE,
    identifier: SQLUSMALLINT,
    catalog: *const u16,
    catalog_len: SQLSMALLINT,
    schema: *const u16,
    schema_len: SQLSMALLINT,
    table: *const u16,
    table_len: SQLSMALLINT,
    scope: u64,
    nullable: u64,
) -> SQLRETURN {
    catalog_query(
        hstmt,
        CatalogCall::SpecialColumns(identifier, scope as u16, nullable as u16),
        true,
        &[
            (catalog.cast(), catalog_len),
            (schema.cast(), schema_len),
            (table.cast(), table_len),
        ],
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
    let _hlock = odbc157::lock_handle_guard(hdbc, SQL_HANDLE_DBC);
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
    let _hlock = odbc157::lock_handle_guard(hdbc, SQL_HANDLE_DBC);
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
    let _hlock = odbc157::lock_handle_guard(hstmt, SQL_HANDLE_STMT);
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
    let _hlock = odbc157::lock_handle_guard(hstmt, SQL_HANDLE_STMT);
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
    let _hlock = odbc157::lock_handle_guard(hstmt, SQL_HANDLE_STMT);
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
    let _hlock = odbc157::lock_handle_guard(hstmt, SQL_HANDLE_STMT);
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
pub(super) mod tests {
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

    pub(in crate::misc) unsafe fn with_memory_database(test: impl FnOnce(SQLHANDLE, SQLHANDLE)) {
        let (mut env, mut conn, mut stmt) = (
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        );
        assert_eq!(SQLAllocEnv(&mut env), SQL_SUCCESS);
        assert_eq!(SQLAllocConnect(env, &mut conn), SQL_SUCCESS);
        assert_eq!(
            SQLDriverConnectA(
                conn,
                std::ptr::null_mut(),
                c"Driver={SQLite3 ODBC Driver};Database=:memory:;"
                    .as_ptr()
                    .cast(),
                SQL_NTS as i16,
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut(),
                0
            ),
            SQL_SUCCESS
        );
        assert_eq!(SQLAllocStmt(conn, &mut stmt), SQL_SUCCESS);
        test(conn, stmt);
        assert_eq!(SQLFreeStmt(stmt, SQL_DROP), SQL_SUCCESS);
        assert_eq!(SQLDisconnect(conn), SQL_SUCCESS);
        assert_eq!(SQLFreeConnect(conn), SQL_SUCCESS);
        assert_eq!(SQLFreeEnv(env), SQL_SUCCESS);
    }

    pub(super) unsafe fn set(stmt: SQLHANDLE, attr: i32, value: usize) {
        assert_eq!(
            SQLSetStmtAttr(stmt, attr, value as SQLPOINTER, 0),
            SQL_SUCCESS,
            "attr {attr}"
        );
    }

    pub(super) unsafe fn check_state(stmt: SQLHANDLE, code: &[u8; 5]) {
        let mut state = [0u8; 6];
        assert_eq!(
            SQLGetDiagRec(
                SQL_HANDLE_STMT,
                stmt,
                1,
                state.as_mut_ptr(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut()
            ),
            SQL_SUCCESS,
        );
        assert_eq!(&state[..5], code);
    }

    pub(super) unsafe fn run(stmt: SQLHANDLE, sql: &str) {
        assert_eq!(
            SQLExecDirect(stmt, sql.as_ptr(), sql.len() as i32),
            SQL_SUCCESS,
            "{sql}"
        );
    }

    pub(in crate::misc) unsafe fn field(stmt: SQLHANDLE, column: u16) -> String {
        let mut out = [0u8; 128];
        let mut len = 0;
        assert_eq!(
            SQLGetData(
                stmt,
                column,
                SQL_C_CHAR,
                out.as_mut_ptr().cast(),
                out.len() as isize,
                &mut len
            ),
            SQL_SUCCESS
        );
        if len == SQL_NULL_DATA {
            return "<null>".to_owned();
        }
        String::from_utf8(out[..len as usize].to_vec()).unwrap()
    }

    #[test]
    fn odbc_catalogs_use_real_constraint_and_index_metadata() {
        unsafe {
            with_memory_database(|_, stmt| {
                let null = std::ptr::null();
                let parent = b"parent".as_ptr();
                let child = b"child".as_ptr();
                run(
                    stmt,
                    "CREATE TABLE parent(a INTEGER NOT NULL,b INTEGER NOT NULL, PRIMARY KEY(b,a))",
                );
                run(stmt,"CREATE TABLE child(x INTEGER,y INTEGER, FOREIGN KEY(x,y) REFERENCES parent ON DELETE CASCADE ON UPDATE SET NULL)");
                run(stmt, "CREATE UNIQUE INDEX ordering ON child(y DESC,x)");
                run(stmt, "CREATE INDEX extra ON child(x)");
                assert_eq!(
                    SQLPrimaryKeys(stmt, null, 0, null, 0, parent, 6),
                    SQL_SUCCESS
                );
                for (name, position) in [("b", "1"), ("a", "2")] {
                    assert_eq!(SQLFetch(stmt), SQL_SUCCESS);
                    assert_eq!(field(stmt, 4), name);
                    assert_eq!(field(stmt, 5), position);
                    assert_eq!(field(stmt, 6), "<null>");
                }
                assert_eq!(SQLFetch(stmt), SQL_NO_DATA);
                assert_eq!(
                    SQLForeignKeysA(stmt, null, 0, null, 0, null, 0, null, 0, null, 0, child, 5),
                    SQL_SUCCESS
                );
                for (pk, fk) in [("b", "x"), ("a", "y")] {
                    assert_eq!(SQLFetch(stmt), SQL_SUCCESS);
                    assert_eq!(field(stmt, 3), "parent");
                    assert_eq!(field(stmt, 4), pk);
                    assert_eq!(field(stmt, 8), fk);
                    assert_eq!(field(stmt, 10), "2");
                    assert_eq!(field(stmt, 11), "0");
                }
                assert_eq!(SQLFetch(stmt), SQL_NO_DATA);
                assert_eq!(
                    SQLStatistics(stmt, null, 0, null, 0, child, 5, 0, 0),
                    SQL_SUCCESS
                );
                for (col, order) in [("y", "D"), ("x", "A")] {
                    assert_eq!(SQLFetch(stmt), SQL_SUCCESS);
                    assert_eq!(field(stmt, 4), "0");
                    assert_eq!(field(stmt, 6), "ordering");
                    assert_eq!(field(stmt, 9), col);
                    assert_eq!(field(stmt, 10), order);
                }
                assert_eq!(SQLFetch(stmt), SQL_NO_DATA);
                assert_eq!(
                    SQLStatistics(stmt, null, 0, null, 0, child, 5, 2, 0),
                    SQL_ERROR
                );
                assert_eq!(SQLPrimaryKeys(stmt, null, 0, null, 0, null, 0), SQL_ERROR);
                assert_eq!(
                    SQLSpecialColumns(stmt, 1, null, 0, null, 0, child, 5, 0, 1),
                    SQL_SUCCESS
                );
                assert_eq!(SQLFetch(stmt), SQL_SUCCESS);
                assert_eq!(field(stmt, 2), "rowid");
                assert_eq!(field(stmt, 8), "2");
                assert_eq!(
                    SQLSpecialColumns(stmt, 2, null, 0, null, 0, child, 5, 2, 0),
                    SQL_SUCCESS
                );
                assert_eq!(SQLFetch(stmt), SQL_NO_DATA);
            });
        }
    }

    #[test]
    fn odbc_catalog_patterns_wide_attributes_and_capability_bits() {
        unsafe {
            with_memory_database(|conn, stmt| {
                let null = std::ptr::null();
                let mut words = [0xa5u8; 502];
                let mask = words.as_mut_ptr().add(1).cast::<u16>();
                assert_eq!(SQLGetFunctions(conn, 999, mask), SQL_SUCCESS);
                for (id, supported) in [(24usize, true), (25, false), (65, true), (1001, true), (3999, false)] {
                    assert_eq!(
                        mask.add(id >> 4).read_unaligned() & (1 << (id & 15)) != 0,
                        supported
                    );
                }
                assert_eq!((words[0], words[501]), (0xa5, 0xa5));
                assert_eq!(SQLGetFunctions(conn, 0, mask), SQL_SUCCESS);
                assert_eq!(mask.add(24).read_unaligned(), 1);
                assert_eq!(mask.add(25).read_unaligned(), 0);
                assert_eq!(mask.add(65).read_unaligned(), 1);
                assert_eq!(SQLGetFunctions(conn, 65535, mask), SQL_SUCCESS);
                assert_eq!(mask.read_unaligned(), 0);
                run(stmt,"CREATE TABLE scores(id INTEGER PRIMARY KEY, label VARCHAR(17) NOT NULL DEFAULT 'abc')");
                run(stmt, "CREATE VIEW summary AS SELECT id FROM scores");
                let mut input = [0u8; 17];
                let wide = input.as_mut_ptr().add(1).cast::<u16>();
                for (i, unit) in "s%".encode_utf16().enumerate() {
                    wide.add(i).write_unaligned(unit);
                }
                let ty: Vec<u16> = "'VIEW'".encode_utf16().collect();
                assert_eq!(
                    SQLTablesW(stmt, null, 0, null, 0, wide, 2, ty.as_ptr(), 6),
                    SQL_SUCCESS
                );
                assert_eq!(SQLFetch(stmt), SQL_SUCCESS);
                assert_eq!(field(stmt, 3), "summary");
                assert_eq!(SQLFetch(stmt), SQL_NO_DATA);
                assert_eq!(
                    SQLColumnsW(stmt, null, 0, null, 0, wide, 2, [108u16, 37].as_ptr(), 2),
                    SQL_SUCCESS
                );
                let mut number = 0;
                assert_eq!(
                    SQLColAttributes(
                        stmt,
                        0,
                        0,
                        std::ptr::null_mut(),
                        0,
                        std::ptr::null_mut(),
                        &mut number
                    ),
                    SQL_SUCCESS
                );
                assert_eq!(number, 18);
                assert_eq!(SQLFetch(stmt), SQL_SUCCESS);
                assert_eq!(field(stmt, 4), "label");
                assert_eq!(field(stmt, 7), "17");
                assert_eq!(field(stmt, 11), "0");
                assert_eq!(field(stmt, 13), "'abc'");
                assert_eq!(field(stmt, 17), "2");
                assert_eq!(SQLFetch(stmt), SQL_NO_DATA);
                let mut out = [0xa5u8; 8];
                let mut length = -1;
                assert_eq!(
                    SQLColAttributesW(
                        stmt,
                        4,
                        1,
                        out.as_mut_ptr().add(1).cast(),
                        6,
                        &mut length,
                        std::ptr::null_mut()
                    ),
                    SQL_SUCCESS_WITH_INFO
                );
                assert_eq!(length, 22);
                assert_eq!(out, [0xa5, b'C', 0, b'O', 0, 0, 0, 0xa5]);
                assert_eq!(SQLGetTypeInfoA(stmt, SQL_DOUBLE), SQL_SUCCESS);
                assert_eq!(SQLFetch(stmt), SQL_SUCCESS);
                assert_eq!(field(stmt, 1), "DOUBLE");
                assert_eq!(field(stmt, 16), "8");
                assert_eq!(SQLFetch(stmt), SQL_NO_DATA);
                assert_eq!(SQLGetTypeInfoW(stmt, 127), SQL_SUCCESS);
                assert_eq!(SQLFetch(stmt), SQL_NO_DATA);
            });
        }
    }

    #[test]
    fn odbc_parameter_count_manual_transactions_and_scroll_limits() {
        unsafe {
            with_memory_database(|conn, stmt| {
                let mut buffer = [0xa5u8; 10];
                let ptr = buffer.as_mut_ptr().add(1);
                run(stmt, "CREATE TABLE t(val REAL, n INTEGER)");
                assert_eq!(SQLSetConnectOptionA(conn, 102, 0), SQL_SUCCESS);
                assert_eq!(SQLGetConnectOptionW(conn, 102, ptr.cast()), SQL_SUCCESS);
                assert_eq!(ptr.cast::<u32>().read_unaligned(), 0);
                let text = c"INSERT INTO t VALUES(?, ?) /* '?' */";
                assert_eq!(SQLPrepare(stmt, text.as_ptr().cast(), SQL_NTS), SQL_SUCCESS);
                assert_eq!(SQLNumParams(stmt, ptr.cast()), SQL_SUCCESS);
                assert_eq!(ptr.cast::<u16>().read_unaligned(), 2);
                ptr.cast::<f64>().write_unaligned(7.25);
                let mut value = 33i32;
                assert_eq!(
                    SQLBindParam(
                        stmt,
                        1,
                        SQL_C_DOUBLE,
                        SQL_DOUBLE,
                        0,
                        0,
                        ptr.cast(),
                        std::ptr::null_mut()
                    ),
                    SQL_SUCCESS
                );
                assert_eq!(SQLExecute(stmt), SQL_ERROR);
                assert_eq!(
                    SQLSetParam(
                        stmt,
                        2,
                        SQL_C_DEFAULT,
                        SQL_INTEGER_TYPE,
                        10,
                        0,
                        (&mut value as *mut i32).cast(),
                        std::ptr::null_mut()
                    ),
                    SQL_SUCCESS
                );
                assert_eq!(SQLExecute(stmt), SQL_SUCCESS);
                assert_eq!(SQLEndTran(SQL_HANDLE_DBC, conn, SQL_ROLLBACK), SQL_SUCCESS);
                run(stmt, "SELECT count(*) FROM t");
                assert_eq!(SQLFetch(stmt), SQL_SUCCESS);
                assert_eq!(field(stmt, 1), "0");
                assert_eq!(SQLExecute(stmt), SQL_SUCCESS);
                assert_eq!(SQLSetConnectOptionW(conn, 102, 1), SQL_SUCCESS);
                assert_eq!(SQLSetConnectOption(conn, 102, 2), SQL_ERROR);
                run(stmt, "INSERT INTO t VALUES(9.5, 42)");
                assert_eq!(SQLSetStmtOption(stmt, 1, 1), SQL_SUCCESS);
                assert_eq!(SQLSetStmtOption(stmt, 9, 0), SQL_ERROR);
                assert_eq!(SQLSetStmtOption(stmt, 9, 2), SQL_SUCCESS);
                assert_eq!(SQLSetStmtOption(stmt, 9, 1), SQL_SUCCESS);
                run(stmt, "SELECT val,n FROM t ORDER BY n");
                let mut status = 0xffff;
                assert_eq!(
                    SQLExtendedFetch(stmt, SQL_FETCH_NEXT, 0, ptr.cast(), &mut status),
                    SQL_SUCCESS
                );
                assert_eq!(ptr.cast::<usize>().read_unaligned(), 1);
                assert_eq!(status, 0);
                assert_eq!(field(stmt, 1), "7.25");
                assert_eq!(field(stmt, 2), "33");
                assert_eq!(
                    SQLExtendedFetch(stmt, SQL_FETCH_NEXT, 0, ptr.cast(), &mut status),
                    SQL_NO_DATA
                );
                assert_eq!(ptr.cast::<usize>().read_unaligned(), 0);
                assert_eq!(status, 3);
                assert_eq!((buffer[0], buffer[9]), (0xa5, 0xa5));
                assert_eq!(
                    SQLFetchScroll(stmt, SQL_FETCH_ABSOLUTE as i16, 0),
                    SQL_NO_DATA
                );
                assert_eq!(SQLFetch(stmt), SQL_SUCCESS);
            });
        }
    }

    #[test]
    fn odbc_explicit_descriptors_copy_bind_and_detach() {
        unsafe {
            with_memory_database(|conn, stmt| {
                let (mut rows, mut copy, mut params) = (
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                );
                for ptr in [&mut rows, &mut copy, &mut params] {
                    assert_eq!(SQLAllocHandle(SQL_HANDLE_DESC, conn, ptr), SQL_SUCCESS);
                }
                let mut data = [0xa5u8; 6];
                let mut indicator = 23isize;
                let mut octets = -1isize;
                let mut offset = 1usize;
                assert_eq!(
                    SQLSetDescRec(
                        rows,
                        1,
                        SQL_C_LONG,
                        0,
                        4,
                        10,
                        0,
                        data.as_mut_ptr().add(1).cast(),
                        &mut octets,
                        &mut indicator
                    ),
                    SQL_SUCCESS
                );
                let mut title: Vec<u16> = "πx".encode_utf16().collect();
                assert_eq!(
                    SQLSetDescFieldW(rows, 1, SQL_DESC_NAME, title.as_mut_ptr().cast(), 4),
                    SQL_SUCCESS
                );
                assert_eq!(SQLCopyDesc(rows, copy), SQL_SUCCESS);
                assert_eq!(
                    SQLSetDescFieldA(rows, 0, SQL_DESC_COUNT, std::ptr::null_mut(), 0),
                    SQL_SUCCESS
                );
                let mut column = [0xa5u8; 10];
                let mut bytes = 0;
                assert_eq!(
                    SQLGetDescFieldW(
                        copy,
                        1,
                        SQL_DESC_NAME,
                        column.as_mut_ptr().add(1).cast(),
                        6,
                        &mut bytes
                    ),
                    SQL_SUCCESS
                );
                assert_eq!(bytes, 4);
                assert_eq!(
                    column.as_ptr().add(1).cast::<u16>().read_unaligned(),
                    0x03c0
                );
                let mut kind = 0;
                let null = std::ptr::null_mut();
                let mut chars = 0;
                let mut length = -1;
                assert_eq!(
                    SQLGetDescRecW(
                        copy,
                        1,
                        column.as_mut_ptr().add(1).cast(),
                        2,
                        &mut chars,
                        &mut kind,
                        null,
                        &mut length,
                        null,
                        null,
                        null
                    ),
                    SQL_SUCCESS_WITH_INFO
                );
                assert_eq!((kind, chars, length), (SQL_C_LONG, 2, 4));
                assert_eq!(
                    SQLGetDescRecA(
                        rows,
                        1,
                        std::ptr::null_mut(),
                        0,
                        null,
                        null,
                        null,
                        std::ptr::null_mut(),
                        null,
                        null,
                        null
                    ),
                    SQL_NO_DATA
                );
                assert_eq!(
                    SQLGetDescField(
                        copy,
                        0,
                        SQL_DESC_COUNT,
                        column.as_mut_ptr().add(1).cast(),
                        0,
                        std::ptr::null_mut()
                    ),
                    SQL_SUCCESS
                );
                assert_eq!(column.as_ptr().add(1).cast::<u16>().read_unaligned(), 1);
                assert_eq!(
                    SQLSetDescField(copy, 3, 2456, std::ptr::null_mut(), 0),
                    SQL_ERROR
                );
                let mut source = [0xa5u8; 6];
                source.as_mut_ptr().add(1).cast::<i32>().write_unaligned(71);
                assert_eq!(
                    SQLSetDescRec(
                        params,
                        1,
                        SQL_C_LONG,
                        0,
                        4,
                        0,
                        0,
                        source.as_mut_ptr().cast(),
                        std::ptr::null_mut(),
                        std::ptr::null_mut()
                    ),
                    SQL_SUCCESS
                );
                assert_eq!(
                    SQLSetDescField(
                        params,
                        0,
                        SQL_DESC_BIND_OFFSET_PTR,
                        (&mut offset as *mut usize).cast(),
                        0
                    ),
                    SQL_SUCCESS
                );
                assert_eq!(
                    SQLSetStmtAttr(stmt, SQL_ATTR_APP_PARAM_DESC, params, 0),
                    SQL_SUCCESS
                );
                assert_eq!(
                    SQLSetStmtAttr(stmt, SQL_ATTR_APP_ROW_DESC, copy, 0),
                    SQL_SUCCESS
                );
                run(stmt, "SELECT ? + 1 UNION ALL SELECT NULL");
                assert_eq!(SQLFetch(stmt), SQL_SUCCESS);
                assert_eq!(data.as_ptr().add(1).cast::<i32>().read_unaligned(), 72);
                assert_eq!((data[0], data[5], indicator, octets), (0xa5, 0xa5, 0, 4));
                assert_eq!(SQLFetch(stmt), SQL_SUCCESS);
                assert_eq!(indicator, SQL_NULL_DATA);
                for handle in [rows, copy, params] {
                    assert_eq!(SQLFreeHandle(SQL_HANDLE_DESC, handle), SQL_SUCCESS);
                }
                assert_eq!(
                    SQLSetStmtAttr(stmt, SQL_ATTR_APP_ROW_DESC, copy, 0),
                    SQL_ERROR
                );
                run(stmt, "SELECT 555");
                assert_eq!(SQLFetch(stmt), SQL_SUCCESS);
                assert_eq!(data.as_ptr().add(1).cast::<i32>().read_unaligned(), 72);
            });
        }
    }

    #[test]
    fn odbc_data_at_execution_streams_opaque_tokens_and_cancels() {
        unsafe {
            with_memory_database(|_, stmt| {
                let mut binary = -104isize;
                let mut wide = -2isize;
                let mut text = -2isize;
                let mut token_out = [0xa5u8; 10];
                let result = token_out.as_mut_ptr().add(1).cast::<SQLPOINTER>();
                for (n, kind, ptr) in [
                    (1, SQL_C_BINARY, &mut binary),
                    (2, SQL_C_WCHAR, &mut wide),
                    (3, SQL_C_CHAR, &mut text),
                ] {
                    assert_eq!(
                        SQLBindParam(
                            stmt,
                            n,
                            kind,
                            kind,
                            0,
                            0,
                            (0xabc0 + n as usize) as SQLPOINTER,
                            ptr
                        ),
                        SQL_SUCCESS
                    );
                }
                assert_eq!(SQLPutData(stmt, std::ptr::null_mut(), 0), SQL_ERROR);
                assert_eq!(
                    SQLPrepare(stmt, c"SELECT hex(?), ?, ?".as_ptr().cast(), SQL_NTS),
                    SQL_SUCCESS
                );
                assert_eq!(SQLExecute(stmt), SQL_NEED_DATA);
                assert_eq!(SQLParamData(stmt, result), SQL_NEED_DATA);
                assert_eq!(result.read_unaligned() as usize, 0xabc1);
                assert_eq!(SQLCancel(stmt), SQL_SUCCESS);
                assert_eq!(SQLParamData(stmt, result), SQL_ERROR);
                assert_eq!(SQLExecute(stmt), SQL_NEED_DATA);
                assert_eq!(SQLExecute(stmt), SQL_ERROR);
                assert_eq!(SQLParamData(stmt, result), SQL_NEED_DATA);
                assert_eq!(SQLParamData(stmt, result), SQL_ERROR);
                assert_eq!(
                    SQLPutData(stmt, [0u8, 0xff].as_mut_ptr().cast(), 2),
                    SQL_SUCCESS
                );
                assert_eq!(
                    SQLPutData(stmt, [0x13u8, 0x37].as_mut_ptr().cast(), 2),
                    SQL_SUCCESS
                );
                assert_eq!(
                    SQLPutData(stmt, std::ptr::null_mut(), SQL_NULL_DATA),
                    SQL_ERROR
                );
                assert_eq!(SQLParamData(stmt, result), SQL_NEED_DATA);
                assert_eq!(result.read_unaligned() as usize, 0xabc2);
                let mut chars: Vec<u16> = "a☃".encode_utf16().collect();
                let p = chars.as_mut_ptr().cast::<u8>();
                assert_eq!(SQLPutData(stmt, p.cast(), 1), SQL_SUCCESS);
                assert_eq!(SQLParamData(stmt, result), SQL_ERROR);
                assert_eq!(SQLPutData(stmt, p.add(1).cast(), 3), SQL_SUCCESS);
                assert_eq!(SQLParamData(stmt, result), SQL_NEED_DATA);
                assert_eq!(result.read_unaligned() as usize, 0xabc3);
                assert_eq!(
                    SQLPutData(stmt, std::ptr::null_mut(), SQL_NULL_DATA),
                    SQL_SUCCESS
                );
                assert_eq!(SQLParamData(stmt, result), SQL_SUCCESS);
                assert_eq!(SQLFetch(stmt), SQL_SUCCESS);
                assert_eq!(field(stmt, 1), "00FF1337");
                assert_eq!(field(stmt, 2), "a☃");
                assert_eq!(field(stmt, 3), "<null>");
                assert_eq!((token_out[0], token_out[9]), (0xa5, 0xa5));
                assert_eq!(SQLParamData(stmt, result), SQL_ERROR);
            });
        }
    }

    #[test]
    fn odbc_default_catalog_types_and_checked_integer_widths() {
        unsafe {
            with_memory_database(|_, stmt| {
                let mut data = [0xa5u8; 6];
                let mut length = 0;
                let out = data.as_mut_ptr().add(1).cast();
                assert_eq!(SQLGetTypeInfo(stmt, SQL_DOUBLE), SQL_SUCCESS);
                assert_eq!(SQLFetch(stmt), SQL_SUCCESS);
                assert_eq!(SQLGetData(stmt, 2, SQL_C_DEFAULT, out, 2, &mut length), SQL_SUCCESS);
                assert_eq!(length, 2);
                assert_eq!(data, [0xa5, 8, 0, 0xa5, 0xa5, 0xa5]);
                run(stmt, "SELECT 256, -1, 65535");
                assert_eq!(SQLFetch(stmt), SQL_SUCCESS);
                assert_eq!(SQLGetData(stmt, 1, SQL_C_UTINYINT, out, 1, &mut length), SQL_ERROR);
                assert_eq!(SQLGetData(stmt, 2, SQL_C_USHORT, out, 2, &mut length), SQL_ERROR);
                assert_eq!(data, [0xa5, 8, 0, 0xa5, 0xa5, 0xa5]);
                assert_eq!(SQLGetData(stmt, 3, SQL_C_USHORT, out, 2, &mut length), SQL_SUCCESS);
                assert_eq!(data, [0xa5, 0xff, 0xff, 0xa5, 0xa5, 0xa5]);
                let mut size = 0;
                assert_eq!(SQLGetStmtAttr(stmt, SQL_ATTR_CURSOR_TYPE, out, 4, &mut size), SQL_SUCCESS);
                assert_eq!((size, data), (4, [0xa5, 3, 0, 0, 0, 0xa5]));
            });
        }
    }

    #[test]
    fn odbc_long_values_reposition_and_info_buffer_widths() {
        unsafe {
            with_memory_database(|conn, stmt| {
                let mut out = [0xa5u8; 8];
                let mut len = 0i16;
                assert_eq!(
                    SQLGetInfoW(conn, 17, out.as_mut_ptr().add(1).cast(), 6, &mut len),
                    SQL_SUCCESS_WITH_INFO
                );
                assert_eq!((out, len), ([0xa5, b'S', 0, b'Q', 0, 0, 0, 0xa5], 12));
                out.fill(0xa5);
                assert_eq!(
                    SQLGetInfo(conn, 46, out.as_mut_ptr().add(1).cast(), 0, &mut len),
                    SQL_SUCCESS
                );
                assert_eq!((out, len), ([0xa5, 2, 0, 0xa5, 0xa5, 0xa5, 0xa5, 0xa5], 2));
                assert_eq!(
                    SQLGetInfoA(conn, 65000, out.as_mut_ptr().cast(), 8, &mut len),
                    SQL_ERROR
                );
                let mut processed = 55usize;
                assert_eq!(SQLParamOptions(stmt, 0, &mut processed), SQL_ERROR);
                assert_eq!(SQLParamOptions(stmt, 2, &mut processed), SQL_SUCCESS);
                assert_eq!(SQLParamOptions(stmt, 1, &mut processed), SQL_SUCCESS);
                assert_eq!(SQLSetScrollOptions(stmt, 1, -3, 1), SQL_SUCCESS);
                run(stmt, "SELECT 'abcd', x'0102030405'");
                assert_eq!(processed, 1);
                assert_eq!(SQLSetPos(stmt, 1, 0, 0), SQL_ERROR);
                assert_eq!(SQLFetch(stmt), SQL_SUCCESS);
                let mut n = 0;
                let data = out.as_mut_ptr().add(1).cast();
                assert_eq!(
                    SQLGetData(stmt, 1, SQL_C_WCHAR, data, 6, &mut n),
                    SQL_SUCCESS_WITH_INFO
                );
                assert_eq!((n, &out[1..7]), (8, &[b'a', 0, b'b', 0, 0, 0][..]));
                assert_eq!(
                    SQLGetData(stmt, 1, SQL_C_WCHAR, data, 6, &mut n),
                    SQL_SUCCESS
                );
                assert_eq!((n, &out[1..7]), (4, &[b'c', 0, b'd', 0, 0, 0][..]));
                assert_eq!(
                    SQLGetData(stmt, 1, SQL_C_WCHAR, data, 6, &mut n),
                    SQL_NO_DATA
                );
                assert_eq!(SQLSetPos(stmt, 1, 0, 0), SQL_SUCCESS);
                assert_eq!(
                    SQLGetData(stmt, 1, SQL_C_WCHAR, data, 6, &mut n),
                    SQL_SUCCESS_WITH_INFO
                );
                assert_eq!(n, 8);
                assert_eq!(
                    SQLGetData(stmt, 2, SQL_C_BINARY, data, 3, &mut n),
                    SQL_SUCCESS_WITH_INFO
                );
                assert_eq!((n, &out[1..4]), (5, &[1, 2, 3][..]));
                assert_eq!(
                    SQLGetData(stmt, 2, SQL_C_BINARY, data, 3, &mut n),
                    SQL_SUCCESS
                );
                assert_eq!((n, &out[1..3]), (2, &[4, 5][..]));
                assert_eq!((out[0], out[7]), (0xa5, 0xa5));
                assert_eq!(SQLSetScrollOptions(stmt, 1, 0, 1), SQL_SUCCESS);
                assert_eq!(SQLFetchScroll(stmt, SQL_FETCH_FIRST as i16, 0), SQL_ERROR);
            });
        }
    }

    #[test]
    fn odbc_browse_connect_requires_a_real_local_driver_and_completes_from_wide_input() {
        unsafe {
            let (mut env, mut conn, mut stmt) = (
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
            assert_eq!(SQLAllocEnv(&mut env), SQL_SUCCESS);
            assert_eq!(SQLAllocConnect(env, &mut conn), SQL_SUCCESS);
            let mut out = [0u8; 128];
            let mut length = 0;
            assert_eq!(
                SQLBrowseConnect(
                    conn,
                    c"Driver={invalid SQLite driver};".as_ptr().cast(),
                    -3,
                    out.as_mut_ptr(),
                    128,
                    &mut length
                ),
                SQL_ERROR
            );
            assert_eq!(
                SQLBrowseConnectA(
                    conn,
                    c"Driver={SQLite3 ODBC Driver};".as_ptr().cast(),
                    -3,
                    out.as_mut_ptr(),
                    128,
                    &mut length
                ),
                SQL_NEED_DATA
            );
            assert_eq!(&out[..length as usize], b"DATABASE:Database=?;");
            let input: Vec<u16> = "DATABASE=:memory:;".encode_utf16().collect();
            assert_eq!(
                SQLBrowseConnectW(
                    conn,
                    input.as_ptr(),
                    input.len() as i16,
                    out.as_mut_ptr().add(1).cast(),
                    63,
                    &mut length
                ),
                SQL_SUCCESS
            );
            let complete: Vec<u16> = (0..length as usize)
                .map(|i| out.as_ptr().add(1).cast::<u16>().add(i).read_unaligned())
                .collect();
            assert_eq!(
                String::from_utf16(&complete).unwrap(),
                "DRIVER={SQLite3 ODBC Driver};DATABASE={:memory:};"
            );
            assert_eq!(SQLAllocStmt(conn, &mut stmt), SQL_SUCCESS);
            run(stmt, "SELECT 40+2");
            assert_eq!(SQLFetch(stmt), SQL_SUCCESS);
            assert_eq!(field(stmt, 1), "42");
            assert_eq!(SQLFreeStmt(stmt, SQL_DROP), SQL_SUCCESS);
            assert_eq!(SQLDisconnect(conn), SQL_SUCCESS);
            assert_eq!(SQLFreeConnect(conn), SQL_SUCCESS);
            assert_eq!(SQLFreeEnv(env), SQL_SUCCESS);
        }
    }

    #[test]
    fn exports_present_in_odbc32_table() {
        for sym in [
            "SQLBrowseConnectW", "SQLBrowseConnectA", "SQLPutData", "SQLParamData",
            "SQLSetPos", "SQLSetScrollOptions", "SQLParamOptions",
            "SQLCopyDesc", "SQLGetDescFieldW", "SQLSetDescFieldA", "SQLSetDescRec", "SQLGetDescRecW",
            "SQLPrimaryKeysW", "SQLForeignKeysA", "SQLStatistics", "SQLSpecialColumnsW",
            "SQLSetParam", "SQLBindParam", "SQLExtendedFetch", "SQLSetConnectOptionA",
            "SQLGetConnectOptionW", "SQLColAttributes", "SQLSetStmtOption", "SQLGetStmtOption",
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

    #[test]
    fn deferred_input_stops_at_unreadable_page() {
        use crate::kernel32::memory::{
            VirtualAlloc, VirtualFree, VirtualProtect, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE,
            PAGE_NOACCESS, PAGE_READWRITE,
        };
        unsafe {
            let page = 64 * 1024;
            let mem = VirtualAlloc(std::ptr::null_mut(), 2 * page, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
            assert!(!mem.is_null());
            let boundary = mem.cast::<u8>().add(page);
            let mut old = 0;
            assert_ne!(VirtualProtect(boundary.cast(), page, PAGE_NOACCESS, &mut old), 0);
            let mut value = DeferredInput {
                number: 1, token: 0, c_type: SQL_C_CHAR, bytes: Vec::new(), received: false, is_null: false,
            };
            let ptr = boundary.sub(2);
            ptr.write(b'A');
            ptr.add(1).write(b'B');
            assert!(value.put(ptr.cast(), 3, 4096).is_err());
            assert!(value.put(ptr.cast(), SQL_NTS as isize, 4096).is_err());
            assert!(value.bytes.is_empty());
            ptr.add(1).write(0);
            assert!(value.put(ptr.cast(), SQL_NTS as isize, 4096).is_ok());
            assert_eq!(value.bytes, b"A");
            value.c_type = SQL_C_WCHAR;
            assert!(value.put(boundary.sub(1).cast(), SQL_NTS as isize, 4096).is_err());
            assert_ne!(VirtualFree(mem, 0, MEM_RELEASE), 0);
        }
    }

    #[cfg(target_arch = "aarch64")]
    #[test]
    fn odbc_special_columns_registered_win64_slots() {
        unsafe {
            with_memory_database(|conn, stmt| {
                let functions = crate::lookup("odbc32.dll", "SQLGetFunctions").unwrap();
                let mut mask = [0u16; 250];
                let result: usize;
                core::arch::asm!(
                    "blr x16",
                    inlateout("x0") conn as usize => result,
                    in("x1") 0xa5a5_a5a5_a5a5_03e7usize,
                    in("x2") mask.as_mut_ptr(),
                    in("x16") functions,
                    clobber_abi("C"),
                );
                assert_eq!(result as i16, SQL_SUCCESS);
                assert_ne!(mask[1001 >> 4] & (1 << (1001 & 15)), 0);
                assert_ne!(mask[24 >> 4] & (1 << (24 & 15)), 0);
                assert_eq!(mask[25 >> 4] & (1 << (25 & 15)), 0);
                run(stmt, "CREATE TABLE sample(id INTEGER PRIMARY KEY)");
                let wide: Vec<u16> = "sample\0".encode_utf16().collect();
                for name in ["SQLSpecialColumns", "SQLSpecialColumnsA", "SQLSpecialColumnsW"] {
                    let entry = crate::lookup("odbc32.dll", name).unwrap();
                    let table = if name.ends_with('W') {
                        wide.as_ptr() as usize
                    } else {
                        c"sample".as_ptr() as usize
                    };
                    // Mimic the translator's full-width registers and 8-byte stack
                    // slots instead of calling through a mismatched Rust type.
                    // SQL_NTS, identifier, scope and nullable have dirty upper bits.
                    let dirty = 0xa5a5_a5a5_a5a5_0000usize;
                    for (nullable, expected) in [(1usize, SQL_SUCCESS), (3, SQL_ERROR)] {
                        let result: usize;
                        core::arch::asm!(
                            "sub sp, sp, #16",
                            "stp x8, x9, [sp]",
                            "blr x16",
                            "add sp, sp, #16",
                            inlateout("x0") stmt as usize => result,
                            in("x1") dirty | 1,
                            in("x2") 0usize,
                            in("x3") dirty,
                            in("x4") 0usize,
                            in("x5") dirty,
                            in("x6") table,
                            in("x7") dirty | (SQL_NTS as u16 as usize),
                            in("x8") dirty | 2,
                            in("x9") dirty | nullable,
                            in("x16") entry,
                            clobber_abi("C"),
                        );
                        assert_eq!(result as i16, expected, "{name}");
                        if expected == SQL_SUCCESS {
                            assert_eq!(SQLFetch(stmt), SQL_SUCCESS);
                            assert_eq!(field(stmt, 2), "id");
                        }
                    }
                }
            });
        }
    }

    #[test]
    fn odbc_perf_data_ordinals_and_live_connection_counters() {
        use crate::advapi32::{
            RegCloseKey, RegCreateKeyExW, RegDeleteKeyW, RegDeleteValueW, RegSetValueExW,
        };
        use crate::strings::to_wide_z;
        use crate::types::err::{
            ERROR_FILE_NOT_FOUND, ERROR_INVALID_DATA, ERROR_INVALID_PARAMETER, ERROR_MORE_DATA,
            ERROR_SUCCESS,
        };
        use crate::types::HANDLE;

        const HKLM: HANDLE = 0x8000_0002usize as HANDLE;
        const KEY_ALL_ACCESS: u32 = 0x000F_003F;
        const REG_SZ: u32 = 1;
        const REG_DWORD: u32 = 4;
        const PERF_COUNTER_COUNTER: u32 = 0x1041_0400;
        const PERF_COUNTER_RAWCOUNT: u32 = 0x0001_0000;

        let open_p = crate::lookup("odbc32.dll", "OpenODBCPerfData").unwrap();
        let close_p = crate::lookup("odbc32.dll", "CloseODBCPerfData").unwrap();
        let collect_p = crate::lookup("odbc32.dll", "CollectODBCPerfData").unwrap();
        assert!(!crate::is_wine_stub(open_p));
        assert!(!crate::is_wine_stub(close_p));
        assert!(!crate::is_wine_stub(collect_p));
        assert_eq!(crate::lookup_ordinal("odbc32.dll", 79), Some(close_p));
        assert_eq!(crate::lookup_ordinal("odbc32.dll", 80), Some(collect_p));

        // Guard against leaking open count or registry keys if any assertion panics.
        struct PerfCleanup {
            opens: u32,
        }
        impl Drop for PerfCleanup {
            fn drop(&mut self) {
                unsafe {
                    for _ in 0..self.opens {
                        CloseODBCPerfData();
                    }
                    let sub = to_wide_z(perf::PERF_REG_SUBKEY);
                    let _ = RegDeleteKeyW(HKLM, sub.as_ptr());
                }
            }
        }

        unsafe {
            let sub = to_wide_z(perf::PERF_REG_SUBKEY);
            let _ = RegDeleteKeyW(HKLM, sub.as_ptr());
            let mut cleanup = PerfCleanup { opens: 0 };

            // Null output pointers must fail cleanly.
            assert_eq!(
                CollectODBCPerfData(
                    std::ptr::null(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                ),
                ERROR_INVALID_PARAMETER
            );

            // Without configured First Counter/First Help in HKLM, Open must fail honestly.
            assert_eq!(OpenODBCPerfData(std::ptr::null()), ERROR_FILE_NOT_FOUND);

            // Closed/unopened provider yields 0 bytes and 0 objects with ERROR_SUCCESS.
            let mut raw = [0xAAu8; 768];
            let mut ptr_out: *mut c_void = raw.as_mut_ptr().add(1).cast();
            let mut bytes = 700u32;
            let mut objs = 99u32;
            assert_eq!(
                CollectODBCPerfData(std::ptr::null(), &mut ptr_out, &mut bytes, &mut objs),
                ERROR_SUCCESS
            );
            assert_eq!(bytes, 0);
            assert_eq!(objs, 0);

            // Configure invalid registry values and verify honest ERROR_INVALID_DATA rejection.
            let mut hkey: HANDLE = std::ptr::null_mut();
            assert_eq!(
                RegCreateKeyExW(
                    HKLM,
                    sub.as_ptr(),
                    0,
                    std::ptr::null_mut(),
                    0,
                    KEY_ALL_ACCESS,
                    std::ptr::null_mut(),
                    &mut hkey,
                    std::ptr::null_mut(),
                ),
                ERROR_SUCCESS
            );
            let fc_name = to_wide_z("First Counter");
            let fh_name = to_wide_z("First Help");
            let lc_name = to_wide_z("Last Counter");
            let lh_name = to_wide_z("Last Help");

            // Wrong type (REG_SZ instead of REG_DWORD) -> ERROR_INVALID_DATA.
            let bad_str = to_wide_z("4200");
            assert_eq!(
                RegSetValueExW(
                    hkey,
                    fc_name.as_ptr(),
                    0,
                    REG_SZ,
                    bad_str.as_ptr().cast(),
                    (bad_str.len() * 2) as u32,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(OpenODBCPerfData(std::ptr::null()), ERROR_INVALID_DATA);

            // Zero index -> ERROR_INVALID_DATA.
            let zero = 0u32.to_le_bytes();
            let fh_val = 4201u32.to_le_bytes();
            assert_eq!(
                RegSetValueExW(hkey, fc_name.as_ptr(), 0, REG_DWORD, zero.as_ptr(), 4),
                ERROR_SUCCESS
            );
            assert_eq!(
                RegSetValueExW(hkey, fh_name.as_ptr(), 0, REG_DWORD, fh_val.as_ptr(), 4),
                ERROR_SUCCESS
            );
            assert_eq!(OpenODBCPerfData(std::ptr::null()), ERROR_INVALID_DATA);

            // Last Counter too small for 6 counters (< First Counter + 12) -> ERROR_INVALID_DATA.
            let fc_val = 4200u32.to_le_bytes();
            let bad_lc = 4210u32.to_le_bytes();
            assert_eq!(
                RegSetValueExW(hkey, fc_name.as_ptr(), 0, REG_DWORD, fc_val.as_ptr(), 4),
                ERROR_SUCCESS
            );
            assert_eq!(
                RegSetValueExW(hkey, lc_name.as_ptr(), 0, REG_DWORD, bad_lc.as_ptr(), 4),
                ERROR_SUCCESS
            );
            assert_eq!(OpenODBCPerfData(std::ptr::null()), ERROR_INVALID_DATA);

            // Valid configured indices: First Counter = 4200, First Help = 4201, Last = +12.
            let ok_lc = 4212u32.to_le_bytes();
            let ok_lh = 4213u32.to_le_bytes();
            assert_eq!(
                RegSetValueExW(hkey, lc_name.as_ptr(), 0, REG_DWORD, ok_lc.as_ptr(), 4),
                ERROR_SUCCESS
            );
            assert_eq!(
                RegSetValueExW(hkey, lh_name.as_ptr(), 0, REG_DWORD, ok_lh.as_ptr(), 4),
                ERROR_SUCCESS
            );
            assert_eq!(RegCloseKey(hkey), ERROR_SUCCESS);

            assert_eq!(OpenODBCPerfData(std::ptr::null()), ERROR_SUCCESS);
            cleanup.opens += 1;

            // Too-small buffer returns ERROR_MORE_DATA and zeros out lengths.
            bytes = 64;
            objs = 99;
            assert_eq!(
                CollectODBCPerfData(std::ptr::null(), &mut ptr_out, &mut bytes, &mut objs),
                ERROR_MORE_DATA
            );
            assert_eq!(bytes, 0);
            assert_eq!(objs, 0);

            // Foreign / Costly / unconfigured index (including legacy 2000) return 0 objects.
            for query in ["Foreign \\\\REMOTE", "Costly", "2000", "99999"] {
                let wq = to_wide_z(query);
                bytes = 700;
                objs = 77;
                assert_eq!(
                    CollectODBCPerfData(wq.as_ptr(), &mut ptr_out, &mut bytes, &mut objs),
                    ERROR_SUCCESS
                );
                assert_eq!(bytes, 0);
                assert_eq!(objs, 0);
            }

            let read_counters = |query: Option<&str>| -> (
                perf::PERF_OBJECT_TYPE,
                [perf::PERF_COUNTER_DEFINITION; 6],
                perf::PERF_INSTANCE_DEFINITION,
                String,
                [u32; 6],
            ) {
                let wq = query.map(to_wide_z);
                let qptr = wq.as_ref().map_or(std::ptr::null(), |v| v.as_ptr());
                let mut buf = [0xA5u8; 1024];
                let start = buf.as_mut_ptr().add(1);
                let mut cur: *mut c_void = start.cast();
                let mut cb = 960u32;
                let mut count = 0u32;
                assert_eq!(
                    CollectODBCPerfData(qptr, &mut cur, &mut cb, &mut count),
                    ERROR_SUCCESS
                );
                assert_eq!(count, 1);
                assert_eq!(cb % 8, 0);
                assert_eq!(cur as usize, start as usize + cb as usize);
                assert_eq!(buf[0], 0xA5);
                assert_eq!(buf[1 + cb as usize], 0xA5);

                let obj = std::ptr::read_unaligned(start as *const perf::PERF_OBJECT_TYPE);
                assert_eq!(obj.TotalByteLength, cb);
                assert_eq!(obj.DefinitionLength as usize, perf::PERF_DEFINITION_BYTES);
                assert_eq!(obj.HeaderLength, 64);
                assert_eq!(obj.NumCounters, 6);
                assert_eq!(obj.NumInstances, 1);
                assert_eq!(obj.CodePage, 0);

                let mut defs = [std::mem::zeroed::<perf::PERF_COUNTER_DEFINITION>(); 6];
                for i in 0..6 {
                    defs[i] = std::ptr::read_unaligned(
                        start.add(64 + i * 40) as *const perf::PERF_COUNTER_DEFINITION
                    );
                }

                let inst_ptr = start.add(perf::PERF_DEFINITION_BYTES);
                let inst = std::ptr::read_unaligned(inst_ptr as *const perf::PERF_INSTANCE_DEFINITION);
                assert_eq!(inst.NameOffset, 24);
                assert_eq!(inst.UniqueID, -1);
                assert_eq!(inst.ByteLength % 8, 0);
                assert!(inst.NameLength >= 4 && inst.NameLength % 2 == 0);
                let name_ptr = inst_ptr.add(inst.NameOffset as usize);
                let unit_count = (inst.NameLength as usize) / 2;
                let mut units = Vec::with_capacity(unit_count);
                for u in 0..unit_count {
                    units.push(std::ptr::read_unaligned(name_ptr.add(u * 2) as *const u16));
                }
                assert_eq!(*units.last().unwrap(), 0);
                let inst_name = String::from_utf16(&units[..units.len() - 1]).unwrap();
                assert!(!inst_name.is_empty());
                let pad_start = (inst.NameOffset + inst.NameLength) as usize;
                for p in pad_start..inst.ByteLength as usize {
                    assert_eq!(*inst_ptr.add(p), 0);
                }

                let block_ptr = inst_ptr.add(inst.ByteLength as usize);
                let block_len = std::ptr::read_unaligned(block_ptr as *const u32);
                assert_eq!(block_len, 32);
                assert_eq!(
                    perf::PERF_DEFINITION_BYTES + inst.ByteLength as usize + 32,
                    cb as usize
                );
                let mut vals = [0u32; 6];
                for i in 0..6 {
                    vals[i] = std::ptr::read_unaligned(block_ptr.add(4 + i * 4) as *const u32);
                }
                (obj, defs, inst, inst_name, vals)
            };

            let (obj0, defs0, _, _, base) = read_counters(Some("Global"));
            assert_eq!(obj0.ObjectNameTitleIndex, 4200);
            assert_eq!(obj0.ObjectHelpTitleIndex, 4201);
            for i in 0..6 {
                assert_eq!(defs0[i].CounterNameTitleIndex, 4200 + ((i + 1) * 2) as u32);
                assert_eq!(defs0[i].CounterHelpTitleIndex, 4201 + ((i + 1) * 2) as u32);
                let expected_type = if i < 4 {
                    PERF_COUNTER_COUNTER
                } else {
                    PERF_COUNTER_RAWCOUNT
                };
                assert_eq!(defs0[i].CounterType, expected_type);
                assert_eq!(defs0[i].CounterSize, 4);
                assert_eq!(defs0[i].CounterOffset, (4 + i * 4) as u32);
            }
            assert_eq!(base[1], 0);
            assert_eq!(base[3], 0);
            assert_eq!(base[5], 0);

            // Allocate ENV + DBC -> unconnected DBC is NOT a pooled free connection; free stays 0.
            let mut env: SQLHANDLE = std::ptr::null_mut();
            let mut dbc: SQLHANDLE = std::ptr::null_mut();
            assert_eq!(
                SQLAllocHandle(SQL_HANDLE_ENV, std::ptr::null_mut(), &mut env),
                SQL_SUCCESS
            );
            assert_eq!(
                SQLSetEnvAttr(env, SQL_ATTR_ODBC_VERSION, SQL_OV_ODBC3 as SQLPOINTER, 0),
                SQL_SUCCESS
            );
            assert_eq!(SQLAllocHandle(SQL_HANDLE_DBC, env, &mut dbc), SQL_SUCCESS);
            let (_, _, _, _, after_alloc) = read_counters(Some("100 4200 900"));
            assert_eq!(after_alloc[4], base[4]);
            assert_eq!(after_alloc[5], 0);

            // Connect -> hard_connects +1, active +1, soft/free remain 0.
            let conn = b"Driver={SQLite3 ODBC Driver};Database=:memory:\0";
            assert_eq!(
                SQLDriverConnect(
                    dbc,
                    std::ptr::null_mut(),
                    conn.as_ptr(),
                    SQL_NTS as SQLSMALLINT,
                    std::ptr::null_mut(),
                    0,
                    std::ptr::null_mut(),
                    0
                ),
                SQL_SUCCESS
            );
            let (_, _, _, _, after_conn) = read_counters(None);
            assert_eq!(after_conn[0], base[0] + 1);
            assert_eq!(after_conn[1], 0);
            assert_eq!(after_conn[4], base[4] + 1);
            assert_eq!(after_conn[5], 0);

            // Disconnect -> hard_disconnects +1, active back to baseline, soft/free remain 0.
            assert_eq!(SQLDisconnect(dbc), SQL_SUCCESS);
            let (_, _, _, _, after_disc) = read_counters(None);
            assert_eq!(after_disc[2], base[2] + 1);
            assert_eq!(after_disc[3], 0);
            assert_eq!(after_disc[4], base[4]);
            assert_eq!(after_disc[5], 0);

            assert_eq!(SQLFreeHandle(SQL_HANDLE_DBC, dbc), SQL_SUCCESS);
            assert_eq!(SQLFreeHandle(SQL_HANDLE_ENV, env), SQL_SUCCESS);

            // Close and verify collect returns 0 objects, and deleting First Counter makes re-open fail.
            assert_eq!(CloseODBCPerfData(), ERROR_SUCCESS);
            cleanup.opens -= 1;
            bytes = 700;
            objs = 11;
            let q_global = to_wide_z("Global");
            assert_eq!(
                CollectODBCPerfData(q_global.as_ptr(), &mut ptr_out, &mut bytes, &mut objs),
                ERROR_SUCCESS
            );
            assert_eq!(bytes, 0);
            assert_eq!(objs, 0);

            let mut del_key: HANDLE = std::ptr::null_mut();
            assert_eq!(
                RegCreateKeyExW(
                    HKLM,
                    sub.as_ptr(),
                    0,
                    std::ptr::null_mut(),
                    0,
                    KEY_ALL_ACCESS,
                    std::ptr::null_mut(),
                    &mut del_key,
                    std::ptr::null_mut(),
                ),
                ERROR_SUCCESS
            );
            assert_eq!(RegDeleteValueW(del_key, fc_name.as_ptr()), ERROR_SUCCESS);
            assert_eq!(RegCloseKey(del_key), ERROR_SUCCESS);
            assert_eq!(OpenODBCPerfData(std::ptr::null()), ERROR_FILE_NOT_FOUND);
        }
    }

    #[test]
    fn shared_trace_flag_file_dsn_connect_and_blocked_stubs() {
        struct RestoreTrace {
            prev_flag: u32,
            prev_process_trace: bool,
            prev_snapshot: u32,
            prev_trace_file: String,
        }
        impl Drop for RestoreTrace {
            fn drop(&mut self) {
                ODBC_SHARED_TRACE_FLAG.store(self.prev_flag, Ordering::Relaxed);
                let mut st = odbc_state().lock().unwrap_or_else(|e| e.into_inner());
                st.process_trace = self.prev_process_trace;
                st.shared_trace_snapshot = self.prev_snapshot;
                st.trace_file = self.prev_trace_file.clone();
            }
        }
        let _restore = {
            let prev_flag = ODBC_SHARED_TRACE_FLAG.load(Ordering::Relaxed);
            let mut st = odbc_state().lock().unwrap_or_else(|e| e.into_inner());
            let guard = RestoreTrace {
                prev_flag,
                prev_process_trace: st.process_trace,
                prev_snapshot: st.shared_trace_snapshot,
                prev_trace_file: st.trace_file.clone(),
            };
            ODBC_SHARED_TRACE_FLAG.store(0, Ordering::Relaxed);
            st.process_trace = false;
            st.shared_trace_snapshot = 0;
            st.trace_file = SQL_OPT_TRACE_FILE_DEFAULT.to_string();
            guard
        };

        let flag_ptr = crate::lookup("odbc32.dll", "ODBCSharedTraceFlag").unwrap();
        assert_eq!(crate::lookup_ordinal("odbc32.dll", 300), Some(flag_ptr));
        assert_eq!(flag_ptr, &ODBC_SHARED_TRACE_FLAG as *const AtomicU32 as *const ());
        assert!(!crate::is_wine_stub(flag_ptr));

        for (slot, blocked) in [
            (Some(81u16), "CursorLibLockDbc"),
            (Some(82), "CursorLibLockDesc"),
            (Some(83), "CursorLibLockStmt"),
            (Some(89), "ODBCSharedPerfMon"),
            (Some(90), "ODBCSharedVSFlag"),
            (None, "VRetrieveDriverErrorsRowCol"),
        ] {
            let p = crate::lookup("odbc32.dll", blocked).expect(blocked);
            if let Some(ord) = slot {
                assert_eq!(crate::lookup_ordinal("odbc32.dll", ord), Some(p));
            }
            assert!(crate::is_wine_stub(p), "{blocked} must remain wine stub");
        }

        unsafe {
            let mut env: SQLHANDLE = std::ptr::null_mut();
            let mut dbc1: SQLHANDLE = std::ptr::null_mut();
            let mut dbc2: SQLHANDLE = std::ptr::null_mut();
            assert_eq!(SQLAllocHandle(SQL_HANDLE_ENV, std::ptr::null_mut(), &mut env), SQL_SUCCESS);
            assert_eq!(
                SQLSetEnvAttr(env, SQL_ATTR_ODBC_VERSION, SQL_OV_ODBC3 as SQLPOINTER, 0),
                SQL_SUCCESS
            );
            assert_eq!(SQLAllocHandle(SQL_HANDLE_DBC, env, &mut dbc1), SQL_SUCCESS);
            assert_eq!(SQLAllocHandle(SQL_HANDLE_DBC, env, &mut dbc2), SQL_SUCCESS);

            // Dynamic tracing via exported ODBCSharedTraceFlag data symbol + unaligned out buffer
            let mut raw = [0xAAu8; 16];
            let out_val = raw.as_mut_ptr().add(1).cast::<u32>();
            let out_len = raw.as_mut_ptr().add(7).cast::<SQLINTEGER>();
            assert_eq!(
                SQLGetConnectAttr(dbc1, SQL_ATTR_TRACE, out_val.cast(), 0, out_len),
                SQL_SUCCESS
            );
            assert_eq!(out_val.read_unaligned(), 0);
            assert_eq!(out_len.read_unaligned(), 4);

            std::ptr::write_unaligned(flag_ptr as *mut u32, 1);
            assert_eq!(
                SQLGetConnectAttr(std::ptr::null_mut(), SQL_ATTR_TRACE, out_val.cast(), 0, out_len),
                SQL_SUCCESS
            );
            assert_eq!(out_val.read_unaligned(), 1);
            assert_eq!(
                SQLGetConnectAttr(dbc1, SQL_ATTR_TRACE, out_val.cast(), 0, out_len),
                SQL_SUCCESS
            );
            assert_eq!(out_val.read_unaligned(), 1);

            // Local connection disable overrides shared flag for dbc1 only
            assert_eq!(
                SQLSetConnectAttr(dbc1, SQL_ATTR_TRACE, SQL_OPT_TRACE_OFF as SQLPOINTER, 0),
                SQL_SUCCESS
            );
            assert_eq!(
                SQLGetConnectAttr(dbc1, SQL_ATTR_TRACE, out_val.cast(), 0, out_len),
                SQL_SUCCESS
            );
            assert_eq!(out_val.read_unaligned(), 0);
            assert_eq!(
                SQLGetConnectAttr(dbc2, SQL_ATTR_TRACE, out_val.cast(), 0, out_len),
                SQL_SUCCESS
            );
            assert_eq!(out_val.read_unaligned(), 1);

            let dbc_state = |dbc: SQLHANDLE| -> [u8; 5] {
                let mut state = [0u8; 6];
                assert_eq!(
                    SQLGetDiagRec(
                        SQL_HANDLE_DBC,
                        dbc,
                        1,
                        state.as_mut_ptr(),
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                        0,
                        std::ptr::null_mut(),
                    ),
                    SQL_SUCCESS
                );
                [state[0], state[1], state[2], state[3], state[4]]
            };

            // Invalid trace value -> HY024
            assert_eq!(
                SQLSetConnectAttr(dbc1, SQL_ATTR_TRACE, 2 as SQLPOINTER, 0),
                SQL_ERROR
            );
            assert_eq!(&dbc_state(dbc1), b"HY024");

            // Turning shared flag back off updates dbc2 and NULL hdbc
            std::ptr::write_unaligned(flag_ptr as *mut u32, 0);
            assert_eq!(
                SQLGetConnectAttr(dbc2, SQL_ATTR_TRACE, out_val.cast(), 0, out_len),
                SQL_SUCCESS
            );
            assert_eq!(out_val.read_unaligned(), 0);

            // SQL_ATTR_TRACEFILE A/W + truncation + SQLGetConnectOption
            let mut tf_a = [0u8; 32];
            let mut tf_len: SQLINTEGER = 0;
            assert_eq!(
                SQLGetConnectAttrA(dbc1, SQL_ATTR_TRACEFILE, tf_a.as_mut_ptr().cast(), 32, &mut tf_len),
                SQL_SUCCESS
            );
            assert_eq!(&tf_a[..tf_len as usize], b"\\SQL.LOG");

            let wide_path: Vec<u16> = "C:\\OdbcTrace\\dm.log\0".encode_utf16().collect();
            assert_eq!(
                SQLSetConnectAttrW(dbc1, SQL_ATTR_TRACEFILE, wide_path.as_ptr() as SQLPOINTER, SQL_NTS),
                SQL_SUCCESS
            );
            let mut tf_w = [0u16; 32];
            assert_eq!(
                SQLGetConnectAttrW(dbc1, SQL_ATTR_TRACEFILE, tf_w.as_mut_ptr().cast(), 64, &mut tf_len),
                SQL_SUCCESS
            );
            assert_eq!(tf_len, ("C:\\OdbcTrace\\dm.log".len() * 2) as i32);
            assert_eq!(
                String::from_utf16_lossy(&tf_w[..(tf_len as usize / 2)]),
                "C:\\OdbcTrace\\dm.log"
            );

            // Small buffer truncates with 01004
            let mut small_a = [0u8; 5];
            assert_eq!(
                SQLGetConnectAttrA(dbc1, SQL_ATTR_TRACEFILE, small_a.as_mut_ptr().cast(), 5, &mut tf_len),
                SQL_SUCCESS_WITH_INFO
            );
            assert_eq!(&dbc_state(dbc1), b"01004");
            assert_eq!(&small_a[..4], b"C:\\O");
            assert_eq!(small_a[4], 0);

            // Connect through a File DSN created by SQLCreateDataSourceExW
            let mut parent: Vec<u16> = "C:\\OdbcTest\\".encode_utf16().chain(Some(0)).collect();
            let mut ds_info = odbccp32::ODBC_CREATE_DATASOURCE_INFOW {
                dwSize: std::mem::size_of::<odbccp32::ODBC_CREATE_DATASOURCE_INFOW>() as u32,
                hwndParent: std::ptr::null_mut(),
                DSNType: odbccp32::EV_CREATE_FILE_DSN,
                DSNRestrictType: odbccp32::EV_CREATE_ANY_DSN,
                dwCIFlags: odbccp32::DSNC_ATTEMPT_CONN,
                szDSNName: [0u16; odbccp32::ODBC_MAX_PATH_DSN],
                szParentDir: parent.as_mut_ptr(),
            };
            let fbase: Vec<u16> = "trace_probe".encode_utf16().collect();
            ds_info.szDSNName[..fbase.len()].copy_from_slice(&fbase);
            assert_eq!(odbccp32::SQLCreateDataSourceExW(&mut ds_info), crate::types::TRUE);

            let fdsn_conn: Vec<u16> = "FILEDSN=C:\\OdbcTest\\trace_probe.dsn;\0"
                .encode_utf16()
                .collect();
            assert_eq!(
                SQLDriverConnectW(
                    dbc1,
                    std::ptr::null_mut(),
                    fdsn_conn.as_ptr(),
                    SQL_NTS as SQLSMALLINT,
                    std::ptr::null_mut(),
                    0,
                    std::ptr::null_mut(),
                    0,
                ),
                SQL_SUCCESS
            );
            let mut stmt: SQLHANDLE = std::ptr::null_mut();
            assert_eq!(SQLAllocHandle(SQL_HANDLE_STMT, dbc1, &mut stmt), SQL_SUCCESS);
            assert_eq!(
                SQLExecDirect(stmt, c"SELECT 42".as_ptr().cast(), SQL_NTS),
                SQL_SUCCESS
            );
            assert_eq!(SQLFetch(stmt), SQL_SUCCESS);
            assert_eq!(field(stmt, 1), "42");
            assert_eq!(SQLFreeHandle(SQL_HANDLE_STMT, stmt), SQL_SUCCESS);
            assert_eq!(SQLDisconnect(dbc1), SQL_SUCCESS);
            let odbc_sec: Vec<u16> = "ODBC\0".encode_utf16().collect();
            assert_eq!(
                odbccp32::SQLWriteFileDSNW(
                    ds_info.szDSNName.as_ptr(),
                    odbc_sec.as_ptr(),
                    std::ptr::null(),
                    std::ptr::null(),
                ),
                crate::types::TRUE
            );
            assert_eq!(SQLFreeHandle(SQL_HANDLE_DBC, dbc2), SQL_SUCCESS);
            assert_eq!(SQLFreeHandle(SQL_HANDLE_DBC, dbc1), SQL_SUCCESS);
            assert_eq!(SQLFreeHandle(SQL_HANDLE_ENV, env), SQL_SUCCESS);
        }
    }
}
