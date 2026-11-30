// Ported from Wine 11.23 dlls/odbcbcp/ (LGPL-2.1-or-later)
//! `odbcbcp.dll`: Microsoft SQL Server ODBC Bulk Copy Program (BCP) API
//! (`bcp_initA/W`, `bcp_bind`, `bcp_columns`, `bcp_colfmt`, `bcp_collen`,
//! `bcp_colptr`, `bcp_control`, `bcp_batch`, `bcp_done`, `bcp_exec`,
//! `bcp_getcolfmt`, `bcp_setcolfmt`, `bcp_moretext`, `bcp_readfmtA/W`,
//! `bcp_writefmtA/W`, `bcp_sendrow`, `dbprtypeA/W`, and server enumeration).

use std::collections::HashMap;
use std::ffi::{c_char, c_void};
use std::sync::{Mutex, OnceLock};

use crate::strings::{read_ansi_z, read_wide_z, to_wide_z};
use crate::types::*;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

pub const SUCCEED: i32 = 1;
pub const FAIL: i32 = 0;

pub const DB_IN: i32 = 1;
pub const DB_OUT: i32 = 2;

pub const SQL_SUCCESS: i16 = 0;
pub const SQL_NO_DATA: i16 = 100;
pub const SQL_ERROR: i16 = -1;

// SQL Server TDS/BCP type tokens (sqlncli.h / odbcss.h)
const SQLCHAR: i32 = 47;
const SQLVARCHAR: i32 = 39;
const SQLINTN: i32 = 38;
const SQLINT1: i32 = 48;
const SQLINT2: i32 = 52;
const SQLINT4: i32 = 56;
const SQLINT8: i32 = 127;
const SQLFLT4: i32 = 59;
const SQLFLT8: i32 = 62;
const SQLBIT: i32 = 50;
const SQLTEXT: i32 = 35;
const SQLIMAGE: i32 = 34;
const SQLBINARY: i32 = 45;
const SQLVARBINARY: i32 = 37;
const SQLDATETIME: i32 = 61;
const SQLDATETIM4: i32 = 58;
const SQLMONEY: i32 = 60;
const SQLMONEY4: i32 = 122;
const SQLDECIMAL: i32 = 106;
const SQLNUMERIC: i32 = 108;
const SQLUNIQUEID: i32 = 36;
const SQLNVARCHAR: i32 = 231;
const SQLNCHAR: i32 = 239;

struct BcpColBinding {
    data_ptr: usize,
    prefix_len: i32,
    data_len: i32,
    col_type: i32,
}

struct BcpSession {
    table: String,
    data_file: Option<String>,
    err_file: Option<String>,
    direction: i32,
    column_count: i32,
    bindings: HashMap<i32, BcpColBinding>,
    options: HashMap<i32, usize>,
    rows_sent: i32,
}

fn bcp_sessions() -> &'static Mutex<HashMap<usize, BcpSession>> {
    static MAP: OnceLock<Mutex<HashMap<usize, BcpSession>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

fn type_token_name(token: i32) -> &'static str {
    match token {
        SQLCHAR => "char",
        SQLVARCHAR => "varchar",
        SQLNCHAR => "nchar",
        SQLNVARCHAR => "nvarchar",
        SQLINT1 => "tinyint",
        SQLINT2 => "smallint",
        SQLINT4 => "int",
        SQLINT8 => "bigint",
        SQLINTN => "intn",
        SQLFLT4 => "real",
        SQLFLT8 => "float",
        SQLBIT => "bit",
        SQLTEXT => "text",
        SQLIMAGE => "image",
        SQLBINARY => "binary",
        SQLVARBINARY => "varbinary",
        SQLDATETIME => "datetime",
        SQLDATETIM4 => "smalldatetime",
        SQLMONEY => "money",
        SQLMONEY4 => "smallmoney",
        SQLDECIMAL => "decimal",
        SQLNUMERIC => "numeric",
        SQLUNIQUEID => "uniqueidentifier",
        _ => "",
    }
}

pub unsafe extern "win64" fn LibMain(
    _hinst: HINSTANCE,
    _reason: u32,
    _reserved: LPVOID,
) -> BOOL {
    TRUE
}

pub unsafe extern "win64" fn bcp_initW(
    hdbc: *mut c_void,
    sz_table: LPCWSTR,
    sz_data_file: LPCWSTR,
    sz_error_file: LPCWSTR,
    e_direction: i32,
) -> i32 {
    if hdbc.is_null() || sz_table.is_null() || !matches!(e_direction, DB_IN | DB_OUT) {
        return FAIL;
    }
    let table = read_wide_z(sz_table, 4096);
    if table.is_empty() {
        return FAIL;
    }
    let data_file = (!sz_data_file.is_null()).then(|| read_wide_z(sz_data_file, 32768));
    let err_file = (!sz_error_file.is_null()).then(|| read_wide_z(sz_error_file, 32768));
    let mut map = bcp_sessions().lock().unwrap_or_else(|e| e.into_inner());
    map.insert(
        hdbc as usize,
        BcpSession {
            table,
            data_file,
            err_file,
            direction: e_direction,
            column_count: 0,
            bindings: HashMap::new(),
            options: HashMap::new(),
            rows_sent: 0,
        },
    );
    SUCCEED
}

pub unsafe extern "win64" fn bcp_initA(
    hdbc: *mut c_void,
    sz_table: LPCSTR,
    sz_data_file: LPCSTR,
    sz_error_file: LPCSTR,
    e_direction: i32,
) -> i32 {
    if hdbc.is_null() || sz_table.is_null() {
        return FAIL;
    }
    let wt = to_wide_z(&read_ansi_z(sz_table, 4096));
    let wd = (!sz_data_file.is_null()).then(|| to_wide_z(&read_ansi_z(sz_data_file, 32768)));
    let we = (!sz_error_file.is_null()).then(|| to_wide_z(&read_ansi_z(sz_error_file, 32768)));
    bcp_initW(
        hdbc,
        wt.as_ptr(),
        wd.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()),
        we.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()),
        e_direction,
    )
}

pub unsafe extern "win64" fn bcp_columns(hdbc: *mut c_void, n_columns: i32) -> i32 {
    if hdbc.is_null() || n_columns < 0 {
        return FAIL;
    }
    let mut map = bcp_sessions().lock().unwrap_or_else(|e| e.into_inner());
    let Some(sess) = map.get_mut(&(hdbc as usize)) else {
        return FAIL;
    };
    sess.column_count = n_columns;
    SUCCEED
}

pub unsafe extern "win64" fn bcp_bind(
    hdbc: *mut c_void,
    p_data: *const u8,
    cb_indicator: i32,
    cb_data: i32,
    _p_term: *const u8,
    _cb_term: i32,
    e_data_type: i32,
    idx_server_col: i32,
) -> i32 {
    if hdbc.is_null() || idx_server_col <= 0 {
        return FAIL;
    }
    let mut map = bcp_sessions().lock().unwrap_or_else(|e| e.into_inner());
    let Some(sess) = map.get_mut(&(hdbc as usize)) else {
        return FAIL;
    };
    sess.bindings.insert(
        idx_server_col,
        BcpColBinding {
            data_ptr: p_data as usize,
            prefix_len: cb_indicator,
            data_len: cb_data,
            col_type: e_data_type,
        },
    );
    SUCCEED
}

pub unsafe extern "win64" fn bcp_colptr(
    hdbc: *mut c_void,
    p_data: *const u8,
    idx_server_col: i32,
) -> i32 {
    let mut map = bcp_sessions().lock().unwrap_or_else(|e| e.into_inner());
    let Some(sess) = map.get_mut(&(hdbc as usize)) else {
        return FAIL;
    };
    let Some(b) = sess.bindings.get_mut(&idx_server_col) else {
        return FAIL;
    };
    b.data_ptr = p_data as usize;
    SUCCEED
}

pub unsafe extern "win64" fn bcp_collen(
    hdbc: *mut c_void,
    cb_data: i32,
    idx_server_col: i32,
) -> i32 {
    let mut map = bcp_sessions().lock().unwrap_or_else(|e| e.into_inner());
    let Some(sess) = map.get_mut(&(hdbc as usize)) else {
        return FAIL;
    };
    let Some(b) = sess.bindings.get_mut(&idx_server_col) else {
        return FAIL;
    };
    b.data_len = cb_data;
    SUCCEED
}

pub unsafe extern "win64" fn bcp_colfmt(
    hdbc: *mut c_void,
    idx_user_data_col: i32,
    e_user_data_type: u8,
    cb_indicator: i32,
    cb_user_data: i32,
    _p_user_data_term: *const u8,
    _cb_user_data_term: i32,
    idx_server_col: i32,
) -> i32 {
    if hdbc.is_null() || idx_user_data_col <= 0 {
        return FAIL;
    }
    let mut map = bcp_sessions().lock().unwrap_or_else(|e| e.into_inner());
    let Some(sess) = map.get_mut(&(hdbc as usize)) else {
        return FAIL;
    };
    sess.bindings.insert(
        idx_server_col.max(idx_user_data_col),
        BcpColBinding {
            data_ptr: 0,
            prefix_len: cb_indicator,
            data_len: cb_user_data,
            col_type: e_user_data_type as i32,
        },
    );
    SUCCEED
}

pub unsafe extern "win64" fn bcp_getcolfmt(
    hdbc: *mut c_void,
    field: i32,
    property: i32,
    p_value: *mut c_void,
    cb_value: i32,
    pcb_len: *mut i32,
) -> i32 {
    let map = bcp_sessions().lock().unwrap_or_else(|e| e.into_inner());
    let Some(sess) = map.get(&(hdbc as usize)) else {
        return FAIL;
    };
    let Some(b) = sess.bindings.get(&field) else {
        return FAIL;
    };
    let val = match property {
        1 => b.col_type,
        2 => b.prefix_len,
        3 => b.data_len,
        _ => return FAIL,
    };
    if !p_value.is_null() && cb_value >= 4 {
        std::ptr::write_unaligned(p_value as *mut i32, val);
    }
    if !pcb_len.is_null() {
        std::ptr::write_unaligned(pcb_len, 4);
    }
    SUCCEED
}

pub unsafe extern "win64" fn bcp_setcolfmt(
    hdbc: *mut c_void,
    field: i32,
    property: i32,
    p_value: *mut c_void,
    cb_value: i32,
) -> i32 {
    let mut map = bcp_sessions().lock().unwrap_or_else(|e| e.into_inner());
    let Some(sess) = map.get_mut(&(hdbc as usize)) else {
        return FAIL;
    };
    let b = sess.bindings.entry(field).or_insert(BcpColBinding {
        data_ptr: 0,
        prefix_len: 0,
        data_len: 0,
        col_type: 0,
    });
    if p_value.is_null() || cb_value < 4 {
        return FAIL;
    }
    let val = std::ptr::read_unaligned(p_value as *const i32);
    match property {
        1 => b.col_type = val,
        2 => b.prefix_len = val,
        3 => b.data_len = val,
        _ => return FAIL,
    }
    SUCCEED
}

pub unsafe extern "win64" fn bcp_control(
    hdbc: *mut c_void,
    e_option: i32,
    i_value: *mut c_void,
) -> i32 {
    let mut map = bcp_sessions().lock().unwrap_or_else(|e| e.into_inner());
    let Some(sess) = map.get_mut(&(hdbc as usize)) else {
        return FAIL;
    };
    sess.options.insert(e_option, i_value as usize);
    SUCCEED
}

pub unsafe extern "win64" fn bcp_sendrow(hdbc: *mut c_void) -> i32 {
    let mut map = bcp_sessions().lock().unwrap_or_else(|e| e.into_inner());
    let Some(sess) = map.get_mut(&(hdbc as usize)) else {
        return FAIL;
    };
    if sess.direction != DB_IN || sess.data_file.is_some() {
        return FAIL;
    }
    sess.rows_sent += 1;
    SUCCEED
}

pub unsafe extern "win64" fn bcp_batch(hdbc: *mut c_void) -> i32 {
    let mut map = bcp_sessions().lock().unwrap_or_else(|e| e.into_inner());
    let Some(sess) = map.get_mut(&(hdbc as usize)) else {
        return -1;
    };
    let n = sess.rows_sent;
    sess.rows_sent = 0;
    n
}

pub unsafe extern "win64" fn bcp_done(hdbc: *mut c_void) -> i32 {
    let mut map = bcp_sessions().lock().unwrap_or_else(|e| e.into_inner());
    let Some(sess) = map.remove(&(hdbc as usize)) else {
        return -1;
    };
    let _ = (&sess.table, &sess.err_file);
    sess.rows_sent
}

pub unsafe extern "win64" fn bcp_exec(hdbc: *mut c_void, pn_rows_processed: *mut isize) -> i32 {
    if !pn_rows_processed.is_null() {
        std::ptr::write_unaligned(pn_rows_processed, 0);
    }
    let map = bcp_sessions().lock().unwrap_or_else(|e| e.into_inner());
    if !map.contains_key(&(hdbc as usize)) {
        return FAIL;
    }
    FAIL
}

pub unsafe extern "win64" fn bcp_moretext(
    _hdbc: *mut c_void,
    _cb_data: i32,
    _p_data: *const u8,
) -> i32 {
    FAIL
}

pub unsafe extern "win64" fn bcp_readfmtA(_hdbc: *mut c_void, _sz_format_file: LPCSTR) -> i32 {
    FAIL
}

pub unsafe extern "win64" fn bcp_readfmtW(_hdbc: *mut c_void, _sz_format_file: LPCWSTR) -> i32 {
    FAIL
}

pub unsafe extern "win64" fn bcp_writefmtA(_hdbc: *mut c_void, _sz_format_file: LPCSTR) -> i32 {
    FAIL
}

pub unsafe extern "win64" fn bcp_writefmtW(_hdbc: *mut c_void, _sz_format_file: LPCWSTR) -> i32 {
    FAIL
}

pub unsafe extern "win64" fn dbprtypeA(token: i32) -> *const c_char {
    static CACHE: OnceLock<Mutex<HashMap<i32, usize>>> = OnceLock::new();
    let name = type_token_name(token);
    if name.is_empty() {
        return b"\0".as_ptr() as *const c_char;
    }
    let m = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let mut guard = m.lock().unwrap_or_else(|e| e.into_inner());
    let ptr = *guard.entry(token).or_insert_with(|| {
        let mut bytes = name.as_bytes().to_vec();
        bytes.push(0);
        Box::leak(bytes.into_boxed_slice()).as_ptr() as usize
    });
    ptr as *const c_char
}

pub unsafe extern "win64" fn dbprtypeW(token: i32) -> LPCWSTR {
    static CACHE: OnceLock<Mutex<HashMap<i32, usize>>> = OnceLock::new();
    let name = type_token_name(token);
    if name.is_empty() {
        static EMPTY: [u16; 1] = [0];
        return EMPTY.as_ptr();
    }
    let m = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let mut guard = m.lock().unwrap_or_else(|e| e.into_inner());
    let ptr = *guard.entry(token).or_insert_with(|| {
        Box::leak(to_wide_z(name).into_boxed_slice()).as_ptr() as usize
    });
    ptr as LPCWSTR
}

pub unsafe extern "win64" fn SQLInitEnumServers(
    _pwch_server_name: LPCWSTR,
    _pwch_instance_name: LPCWSTR,
) -> *mut c_void {
    std::ptr::null_mut()
}

pub unsafe extern "win64" fn SQLGetNextEnumeration(
    _h_enum_handle: *mut c_void,
    _prg_enum_data: *mut u8,
    pi_enum_length: *mut i32,
) -> i32 {
    if !pi_enum_length.is_null() {
        std::ptr::write_unaligned(pi_enum_length, 0);
    }
    2 // ENUM_FIN
}

pub unsafe extern "win64" fn SQLCloseEnumServers(_h_enum_handle: *mut c_void) {}

pub unsafe extern "win64" fn SQLLinkedCatalogsA(
    _hstmt: *mut c_void,
    _server_name: LPCSTR,
    _cb_server_name: i16,
) -> i16 {
    SQL_ERROR
}

pub unsafe extern "win64" fn SQLLinkedCatalogsW(
    _hstmt: *mut c_void,
    _server_name: LPCWSTR,
    _cb_server_name: i16,
) -> i16 {
    SQL_ERROR
}

pub unsafe extern "win64" fn SQLLinkedServers(_hstmt: *mut c_void) -> i16 {
    SQL_ERROR
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::CStr;

    #[test]
    fn odbcbcp_session_and_type_names() {
        unsafe {
            assert_eq!(CStr::from_ptr(dbprtypeA(SQLINT4)).to_str().unwrap(), "int");
            assert_eq!(CStr::from_ptr(dbprtypeA(SQLVARCHAR)).to_str().unwrap(), "varchar");
            assert_eq!(read_wide_z(dbprtypeW(SQLFLT8), 32), "float");

            let fake_dbc = 0x1000usize as *mut c_void;
            assert_eq!(
                bcp_initA(
                    fake_dbc,
                    b"dbo.Scores\0".as_ptr(),
                    std::ptr::null(),
                    std::ptr::null(),
                    DB_IN,
                ),
                SUCCEED
            );
            let mut val = 42i32;
            assert_eq!(
                bcp_bind(
                    fake_dbc,
                    &mut val as *mut i32 as *const u8,
                    0,
                    4,
                    std::ptr::null(),
                    0,
                    SQLINT4,
                    1,
                ),
                SUCCEED
            );
            let mut got_type = 0i32;
            let mut got_len = 0i32;
            assert_eq!(
                bcp_getcolfmt(
                    fake_dbc,
                    1,
                    1,
                    &mut got_type as *mut i32 as *mut c_void,
                    4,
                    &mut got_len,
                ),
                SUCCEED
            );
            assert_eq!(got_type, SQLINT4);
            assert_eq!(bcp_sendrow(fake_dbc), SUCCEED);
            assert_eq!(bcp_sendrow(fake_dbc), SUCCEED);
            assert_eq!(bcp_batch(fake_dbc), 2);
            assert_eq!(bcp_done(fake_dbc), 0);
        }
    }

    #[test]
    fn exports_present_in_odbcbcp_table() {
        for sym in [
            "bcp_initA",
            "bcp_initW",
            "bcp_bind",
            "bcp_columns",
            "bcp_colfmt",
            "bcp_control",
            "bcp_batch",
            "bcp_done",
            "bcp_exec",
            "bcp_sendrow",
            "dbprtypeA",
            "dbprtypeW",
            "SQLInitEnumServers",
            "SQLGetNextEnumeration",
            "SQLCloseEnumServers",
        ] {
            assert!(
                crate::lookup("odbcbcp.dll", sym).is_some(),
                "missing odbcbcp.dll!{sym}"
            );
        }
    }
}
