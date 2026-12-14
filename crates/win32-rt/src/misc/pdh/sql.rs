//! PDH SQL / ODBC performance log database provider (`CounterDetails`,
//! `CounterData`, `DisplayToID`) backed by `crate::misc::odbc32` and
//! `crate::misc::odbccp32` (built-in `SQLite3 ODBC Driver`).
//!
//! Public C ABI and status codes follow Windows SDK `pdh.h` / `pdhmsg.h`
//! (`PdhCreateSQLTables{A,W}`, `PdhVerifySQLDB{A,W}`, `PdhEnumLogSetNames{A,W}`,
//! `PdhGetLogSetGUID`, `PdhSetLogSetRunID`, `PDH_LOG_TYPE_SQL`).
//!
//! Limitation: connects through the runtime's local `odbc32` SQLite3 driver;
//! external network ODBC drivers (SQL Server / Oracle) are not available.

use super::paths::{self, Unit};
use super::sources::{self, Log, Row, Source};
use super::*;
use crate::misc::odbc32::{
    SQLAllocHandle, SQLConnectW, SQLDisconnect, SQLExecDirectW, SQLFetch, SQLFreeHandle,
    SQLGetData, SQLSetEnvAttr, SQLHANDLE, SQLLEN, SQLPOINTER, SQLRETURN, SQL_ATTR_ODBC_VERSION,
    SQL_C_CHAR, SQL_C_DOUBLE, SQL_C_SLONG, SQL_HANDLE_DBC, SQL_HANDLE_ENV, SQL_HANDLE_STMT,
    SQL_NO_DATA, SQL_NTS, SQL_NULL_DATA, SQL_OV_ODBC3, SQL_SUCCESS, SQL_SUCCESS_WITH_INFO,
};
use crate::strings::to_wide_z;
use std::ffi::c_void;
use std::ptr::null_mut;

pub(super) const PDH_LOG_TYPE_SQL: u32 = 7;

const PDH_INVALID_SQLDB: i32 = 0xC000_0BDEu32 as i32;
const PDH_SQL_ALLOC_FAILED: i32 = 0xC000_0BE0u32 as i32;
const PDH_SQL_ALLOCCON_FAILED: i32 = 0xC000_0BE1u32 as i32;
const PDH_SQL_EXEC_DIRECT_FAILED: i32 = 0xC000_0BE2u32 as i32;
const PDH_SQL_FETCH_FAILED: i32 = 0xC000_0BE3u32 as i32;
const PDH_SQL_CONNECT_FAILED: i32 = 0xC000_0BE6u32 as i32;
const PDH_INVALID_SQL_LOG_FORMAT: i32 = 0xC000_0BF5u32 as i32;

const MAX_SQL_RECORDS: usize = 250_000;
const MAX_SQL_CELLS: usize = 2_000_000;

#[derive(Clone, Debug)]
pub(super) struct SqlLogMeta {
    pub(super) guid: [u8; 16],
    pub(super) run_id: i32,
}

pub(super) struct SqlWriteLog {
    dsn: String,
    guid: [u8; 16],
    guid_str: String,
    run_id: i32,
    query: usize,
    record_count: u64,
    max_records: u64,
    columns: Vec<String>,
    counter_ids: Vec<i32>,
    header_written: bool,
    start_time: String,
}

fn sql_ok(rc: SQLRETURN) -> bool {
    rc == SQL_SUCCESS || rc == SQL_SUCCESS_WITH_INFO
}

fn quote_sql(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('\'');
    for ch in s.chars() {
        if ch == '\'' {
            out.push('\'');
        }
        out.push(ch);
    }
    out.push('\'');
    out
}

fn format_guid(bytes: &[u8; 16]) -> String {
    let d1 = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    let d2 = u16::from_le_bytes([bytes[4], bytes[5]]);
    let d3 = u16::from_le_bytes([bytes[6], bytes[7]]);
    format!(
        "{{{:08X}-{:04X}-{:04X}-{:02X}{:02X}-{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}}}",
        d1,
        d2,
        d3,
        bytes[8],
        bytes[9],
        bytes[10],
        bytes[11],
        bytes[12],
        bytes[13],
        bytes[14],
        bytes[15]
    )
}

fn parse_guid(text: &str) -> Option<[u8; 16]> {
    let s = text.trim().trim_start_matches('{').trim_end_matches('}');
    let parts: Vec<&str> = s.split('-').collect();
    if parts.len() != 5
        || parts[0].len() != 8
        || parts[1].len() != 4
        || parts[2].len() != 4
        || parts[3].len() != 4
        || parts[4].len() != 12
    {
        return None;
    }
    let d1 = u32::from_str_radix(parts[0], 16).ok()?;
    let d2 = u16::from_str_radix(parts[1], 16).ok()?;
    let d3 = u16::from_str_radix(parts[2], 16).ok()?;
    let mut out = [0u8; 16];
    out[0..4].copy_from_slice(&d1.to_le_bytes());
    out[4..6].copy_from_slice(&d2.to_le_bytes());
    out[6..8].copy_from_slice(&d3.to_le_bytes());
    let tail = format!("{}{}", parts[3], parts[4]);
    for i in 0..8 {
        out[8 + i] = u8::from_str_radix(&tail[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(out)
}

fn new_guid() -> [u8; 16] {
    let mut bytes = [0u8; 16];
    let hr = unsafe { crate::misc::ole32::CoCreateGuid(bytes.as_mut_ptr()) };
    if hr < 0 {
        let t = now_filetime();
        let n = NEXT_HANDLE.fetch_add(1, Ordering::Relaxed) as u64;
        bytes[0..8].copy_from_slice(&t.to_le_bytes());
        bytes[8..16].copy_from_slice(&n.to_le_bytes());
        bytes[6] = (bytes[6] & 0x0f) | 0x40;
        bytes[8] = (bytes[8] & 0x3f) | 0x80;
    }
    bytes
}

fn format_sql_timestamp(stamp: u64) -> String {
    let st = crate::kernel32::time::filetime_to_systemtime(stamp);
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}.{:03}",
        st.wYear, st.wMonth, st.wDay, st.wHour, st.wMinute, st.wSecond, st.wMilliseconds
    )
}

fn parse_sql_timestamp(text: &str) -> Option<u64> {
    let nums: Vec<u16> = text
        .trim()
        .split(['-', ':', ' ', '.', '/'])
        .filter(|s| !s.is_empty())
        .map(|s| s.parse::<u16>().ok())
        .collect::<Option<Vec<_>>>()?;
    if !matches!(nums.len(), 6 | 7) {
        return None;
    }
    let (year, month, day) = if nums[0] >= 1601 {
        (nums[0], nums[1], nums[2])
    } else {
        (nums[2], nums[0], nums[1])
    };
    crate::kernel32::time::systemtime_to_filetime(&SYSTEMTIME {
        wYear: year,
        wMonth: month,
        wDay: day,
        wDayOfWeek: 0,
        wHour: nums[3],
        wMinute: nums[4],
        wSecond: nums[5],
        wMilliseconds: nums.get(6).copied().unwrap_or(0),
    })
}

/// Returns true when `name` uses the PDH `SQL:<DSN>!<LogSetName>` prefix.
pub(super) fn is_sql_spec(name: &str) -> bool {
    name.get(..4)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("SQL:"))
}

/// Parses `SQL:<DSN>!<LogSetName>` into `(dsn, log_set)`.
fn parse_sql_spec(name: &str) -> Result<(&str, &str), i32> {
    if !is_sql_spec(name) {
        return Err(PDH_INVALID_SQL_LOG_FORMAT);
    }
    let body = &name[4..];
    let Some((dsn, log_set)) = body.split_once('!') else {
        return Err(PDH_INVALID_SQL_LOG_FORMAT);
    };
    let dsn = dsn.trim();
    let log_set = log_set.trim();
    if dsn.is_empty() || log_set.is_empty() || dsn.contains('\0') || log_set.contains('\0') {
        return Err(PDH_INVALID_SQL_LOG_FORMAT);
    }
    Ok((dsn, log_set))
}

/// Extracts the ODBC DSN from `SQL:<DSN>!<LogSet>`, `SQL:<DSN>`, or bare `<DSN>`.
fn parse_sql_dsn(name: &str) -> Result<&str, i32> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err(PDH_INVALID_ARGUMENT);
    }
    let body = if is_sql_spec(trimmed) {
        &trimmed[4..]
    } else {
        trimmed
    };
    let dsn = body.split_once('!').map_or(body, |(d, _)| d).trim();
    if dsn.is_empty() || dsn.contains('\0') {
        return Err(PDH_INVALID_SQL_LOG_FORMAT);
    }
    Ok(dsn)
}

struct OdbcConn {
    henv: SQLHANDLE,
    hdbc: SQLHANDLE,
    connected: bool,
}

impl OdbcConn {
    fn connect(dsn: &str) -> Result<Self, i32> {
        unsafe {
            let mut henv: SQLHANDLE = null_mut();
            if !sql_ok(SQLAllocHandle(SQL_HANDLE_ENV, null_mut(), &mut henv)) || henv.is_null() {
                return Err(PDH_SQL_ALLOCCON_FAILED);
            }
            if !sql_ok(SQLSetEnvAttr(
                henv,
                SQL_ATTR_ODBC_VERSION,
                SQL_OV_ODBC3 as SQLPOINTER,
                0,
            )) {
                let _ = SQLFreeHandle(SQL_HANDLE_ENV, henv);
                return Err(PDH_SQL_ALLOCCON_FAILED);
            }
            let mut hdbc: SQLHANDLE = null_mut();
            if !sql_ok(SQLAllocHandle(SQL_HANDLE_DBC, henv, &mut hdbc)) || hdbc.is_null() {
                let _ = SQLFreeHandle(SQL_HANDLE_ENV, henv);
                return Err(PDH_SQL_ALLOCCON_FAILED);
            }
            let dsn_w = to_wide_z(dsn);
            let rc = SQLConnectW(
                hdbc,
                dsn_w.as_ptr(),
                SQL_NTS as i16,
                std::ptr::null(),
                0,
                std::ptr::null(),
                0,
            );
            if !sql_ok(rc) {
                let _ = SQLFreeHandle(SQL_HANDLE_DBC, hdbc);
                let _ = SQLFreeHandle(SQL_HANDLE_ENV, henv);
                return Err(PDH_SQL_CONNECT_FAILED);
            }
            Ok(Self {
                henv,
                hdbc,
                connected: true,
            })
        }
    }

    fn stmt(&self) -> Result<OdbcStmt, i32> {
        unsafe {
            let mut hstmt: SQLHANDLE = null_mut();
            if !sql_ok(SQLAllocHandle(SQL_HANDLE_STMT, self.hdbc, &mut hstmt)) || hstmt.is_null() {
                return Err(PDH_SQL_ALLOC_FAILED);
            }
            Ok(OdbcStmt { hstmt })
        }
    }

    fn exec(&self, sql: &str) -> Result<(), i32> {
        let stmt = self.stmt()?;
        stmt.exec(sql)
    }
}

impl Drop for OdbcConn {
    fn drop(&mut self) {
        unsafe {
            if self.connected && !self.hdbc.is_null() {
                let _ = SQLDisconnect(self.hdbc);
            }
            if !self.hdbc.is_null() {
                let _ = SQLFreeHandle(SQL_HANDLE_DBC, self.hdbc);
            }
            if !self.henv.is_null() {
                let _ = SQLFreeHandle(SQL_HANDLE_ENV, self.henv);
            }
        }
    }
}

struct OdbcStmt {
    hstmt: SQLHANDLE,
}

impl OdbcStmt {
    fn exec(&self, sql: &str) -> Result<(), i32> {
        let wide = to_wide_z(sql);
        let rc = unsafe { SQLExecDirectW(self.hstmt, wide.as_ptr(), SQL_NTS) };
        if sql_ok(rc) || rc == SQL_NO_DATA {
            Ok(())
        } else {
            Err(PDH_SQL_EXEC_DIRECT_FAILED)
        }
    }

    fn fetch(&self) -> Result<bool, i32> {
        let rc = unsafe { SQLFetch(self.hstmt) };
        if sql_ok(rc) {
            Ok(true)
        } else if rc == SQL_NO_DATA {
            Ok(false)
        } else {
            Err(PDH_SQL_FETCH_FAILED)
        }
    }

    fn get_string(&self, col: u16) -> Result<Option<String>, i32> {
        let mut out = Vec::new();
        let mut buf = [0u8; 512];
        loop {
            let mut ind: SQLLEN = 0;
            let rc = unsafe {
                SQLGetData(
                    self.hstmt,
                    col,
                    SQL_C_CHAR,
                    buf.as_mut_ptr() as *mut c_void,
                    buf.len() as SQLLEN,
                    &mut ind,
                )
            };
            if rc == SQL_NO_DATA {
                break;
            }
            if !sql_ok(rc) {
                return Err(PDH_SQL_FETCH_FAILED);
            }
            if ind == SQL_NULL_DATA {
                return Ok(None);
            }
            let nul = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
            out.extend_from_slice(&buf[..nul]);
            if rc == SQL_SUCCESS {
                break;
            }
            if out.len() > 1024 * 1024 {
                return Err(PDH_SQL_FETCH_FAILED);
            }
        }
        String::from_utf8(out)
            .map(Some)
            .map_err(|_| PDH_SQL_FETCH_FAILED)
    }

    fn get_i32(&self, col: u16) -> Result<Option<i32>, i32> {
        let mut val: i32 = 0;
        let mut ind: SQLLEN = 0;
        let rc = unsafe {
            SQLGetData(
                self.hstmt,
                col,
                SQL_C_SLONG,
                (&mut val as *mut i32).cast::<c_void>(),
                std::mem::size_of::<i32>() as SQLLEN,
                &mut ind,
            )
        };
        if !sql_ok(rc) {
            return Err(PDH_SQL_FETCH_FAILED);
        }
        if ind == SQL_NULL_DATA {
            Ok(None)
        } else {
            Ok(Some(val))
        }
    }

    fn get_f64(&self, col: u16) -> Result<Option<f64>, i32> {
        let mut val: f64 = 0.0;
        let mut ind: SQLLEN = 0;
        let rc = unsafe {
            SQLGetData(
                self.hstmt,
                col,
                SQL_C_DOUBLE,
                (&mut val as *mut f64).cast::<c_void>(),
                std::mem::size_of::<f64>() as SQLLEN,
                &mut ind,
            )
        };
        if !sql_ok(rc) {
            return Err(PDH_SQL_FETCH_FAILED);
        }
        if ind == SQL_NULL_DATA {
            Ok(None)
        } else {
            Ok(Some(val))
        }
    }
}

impl Drop for OdbcStmt {
    fn drop(&mut self) {
        unsafe {
            if !self.hstmt.is_null() {
                let _ = SQLFreeHandle(SQL_HANDLE_STMT, self.hstmt);
            }
        }
    }
}

fn create_tables_on(conn: &OdbcConn) -> Result<(), i32> {
    conn.exec(
        "CREATE TABLE IF NOT EXISTS CounterDetails (\
         CounterID INTEGER PRIMARY KEY AUTOINCREMENT, \
         MachineName TEXT NOT NULL, \
         ObjectName TEXT NOT NULL, \
         CounterName TEXT NOT NULL, \
         CounterType INTEGER NOT NULL, \
         DefaultScale INTEGER NOT NULL, \
         InstanceName TEXT, \
         InstanceIndex INTEGER, \
         ParentName TEXT, \
         ParentObjectID INTEGER, \
         TimeBaseA INTEGER, \
         TimeBaseB INTEGER)",
    )?;
    conn.exec(
        "CREATE TABLE IF NOT EXISTS CounterData (\
         GUID TEXT NOT NULL, \
         CounterID INTEGER NOT NULL, \
         RecordIndex INTEGER NOT NULL, \
         CounterDateTime TEXT NOT NULL, \
         CounterValue REAL NOT NULL, \
         FirstValueA INTEGER, \
         FirstValueB INTEGER, \
         SecondValueA INTEGER, \
         SecondValueB INTEGER, \
         MultiCount INTEGER)",
    )?;
    conn.exec(
        "CREATE TABLE IF NOT EXISTS DisplayToID (\
         GUID TEXT PRIMARY KEY, \
         RunID INTEGER NOT NULL, \
         DisplayString TEXT NOT NULL, \
         LogStartTime TEXT, \
         LogStopTime TEXT, \
         NumberOfRecords INTEGER NOT NULL, \
         MinutesToUTC INTEGER NOT NULL, \
         TimeZoneName TEXT)",
    )?;
    Ok(())
}

fn verify_tables_on(conn: &OdbcConn) -> Result<(), i32> {
    for probe in [
        "SELECT CounterID, MachineName, ObjectName, CounterName, CounterType, DefaultScale, \
         InstanceName, InstanceIndex, ParentName FROM CounterDetails LIMIT 0",
        "SELECT GUID, CounterID, RecordIndex, CounterDateTime, CounterValue FROM CounterData LIMIT 0",
        "SELECT GUID, RunID, DisplayString, LogStartTime, LogStopTime, NumberOfRecords \
         FROM DisplayToID LIMIT 0",
    ] {
        conn.exec(probe).map_err(|_| PDH_INVALID_SQLDB)?;
    }
    Ok(())
}

fn reconstruct_counter_path(
    machine: &str,
    object: &str,
    instance: Option<&str>,
    instance_idx: Option<i32>,
    parent: Option<&str>,
    counter: &str,
) -> String {
    let mut out = String::new();
    let m = machine.trim().trim_start_matches('\\');
    if !m.is_empty() {
        out.push_str(r"\\");
        out.push_str(m);
    }
    out.push('\\');
    out.push_str(object);
    if let Some(inst) = instance.filter(|s| !s.is_empty()) {
        out.push('(');
        if let Some(p) = parent.filter(|s| !s.is_empty()) {
            out.push_str(p);
            out.push('/');
        }
        out.push_str(inst);
        if let Some(idx) = instance_idx.filter(|&i| i > 0) {
            out.push('#');
            out.push_str(&idx.to_string());
        }
        out.push(')');
    }
    out.push('\\');
    out.push_str(counter);
    out
}

fn lookup_or_insert_counter_id(conn: &OdbcConn, full_path: &str, counter_type: u32) -> Result<i32, i32> {
    let Some(parsed) = paths::Path::parse(full_path) else {
        return Err(PDH_INVALID_ARGUMENT);
    };
    let computer = crate::config::app_config().computer_name;
    let machine = format!(r"\\{}", parsed.machine_name().unwrap_or(&computer));
    let object = parsed.object_name();
    let counter = parsed.counter_name();
    let inst = parsed.instance_opt();
    let parent = parsed.parent_opt();
    let inst_idx = parsed.instance_index() as i32;

    let where_inst = match inst {
        Some(s) => format!("InstanceName = {}", quote_sql(s)),
        None => "InstanceName IS NULL".to_owned(),
    };
    let where_parent = match parent {
        Some(s) => format!("ParentName = {}", quote_sql(s)),
        None => "ParentName IS NULL".to_owned(),
    };
    let select_sql = format!(
        "SELECT CounterID FROM CounterDetails WHERE MachineName = {} AND ObjectName = {} \
         AND CounterName = {} AND {where_inst} AND {where_parent} AND InstanceIndex = {inst_idx} LIMIT 1",
        quote_sql(&machine),
        quote_sql(object),
        quote_sql(counter),
    );
    let stmt = conn.stmt()?;
    stmt.exec(&select_sql)?;
    if stmt.fetch()? {
        if let Some(id) = stmt.get_i32(1)? {
            return Ok(id);
        }
    }
    drop(stmt);

    let inst_sql = inst.map_or_else(|| "NULL".to_owned(), quote_sql);
    let parent_sql = parent.map_or_else(|| "NULL".to_owned(), quote_sql);
    let insert_sql = format!(
        "INSERT INTO CounterDetails (MachineName, ObjectName, CounterName, CounterType, DefaultScale, \
         InstanceName, InstanceIndex, ParentName, ParentObjectID, TimeBaseA, TimeBaseB) \
         VALUES ({}, {}, {}, {}, 0, {inst_sql}, {inst_idx}, {parent_sql}, 0, 10000000, 0)",
        quote_sql(&machine),
        quote_sql(object),
        quote_sql(counter),
        counter_type,
    );
    conn.exec(&insert_sql)?;

    let stmt2 = conn.stmt()?;
    stmt2.exec(&select_sql)?;
    if stmt2.fetch()? {
        if let Some(id) = stmt2.get_i32(1)? {
            return Ok(id);
        }
    }
    Err(PDH_SQL_FETCH_FAILED)
}

impl SqlWriteLog {
    pub(super) fn open(
        spec: &str,
        access: u32,
        create: u32,
        opts: u32,
        query: usize,
        max_size: u32,
    ) -> Result<Self, i32> {
        let (dsn, log_set) = parse_sql_spec(spec)?;
        if query == 0 || !state().lock().unwrap().queries.contains_key(&query) {
            return Err(PDH_INVALID_HANDLE);
        }
        // Circular / user-string options are rejected honestly for SQL logs.
        if opts & (0x0100_0000 | 0x0200_0000) != 0 {
            return Err(PDH_INVALID_ARGUMENT);
        }
        let disposition = match (access, create) {
            (0x0002_0000, 0) => 2, // WRITE -> CREATE_ALWAYS
            (0x0004_0000, 0) => 3, // UPDATE -> OPEN_ALWAYS
            (_, 1 | 2 | 3 | 4) => create,
            _ => return Err(PDH_INVALID_ARGUMENT),
        };
        let append_mode = access == 0x0004_0000 || (opts & 0x0800_0000 != 0);

        let conn = OdbcConn::connect(dsn)?;
        if disposition == 4 {
            verify_tables_on(&conn)?;
        } else {
            create_tables_on(&conn)?;
        }

        // Check whether this DisplayString already exists.
        let existing = {
            let stmt = conn.stmt()?;
            stmt.exec(&format!(
                "SELECT GUID, RunID, NumberOfRecords, LogStartTime FROM DisplayToID \
                 WHERE DisplayString = {} ORDER BY rowid DESC LIMIT 1",
                quote_sql(log_set)
            ))?;
            if stmt.fetch()? {
                let g_str = stmt.get_string(1)?.unwrap_or_default();
                let run_id = stmt.get_i32(2)?.unwrap_or(0);
                let recs = stmt.get_i32(3)?.unwrap_or(0).max(0) as u64;
                let start = stmt.get_string(4)?.unwrap_or_default();
                Some((g_str, run_id, recs, start))
            } else {
                None
            }
        };

        let max_records = if max_size == 0 {
            MAX_SQL_RECORDS as u64
        } else {
            (max_size as u64).min(MAX_SQL_RECORDS as u64)
        };

        let (guid, guid_str, run_id, record_count, start_time) = match (disposition, existing) {
            (1, Some(_)) => return Err(sources::FILE_ALREADY_EXISTS),
            (4, None) => return Err(sources::FILE_NOT_FOUND),
            (3 | 4, Some((g_str, run_id, recs, start))) if append_mode => {
                let g = parse_guid(&g_str).ok_or(PDH_INVALID_SQLDB)?;
                (g, g_str, run_id, recs, start)
            }
            (2 | 3 | 4, Some((old_g, _, _, _))) => {
                // Overwrite existing log set with a fresh run.
                conn.exec(&format!(
                    "DELETE FROM CounterData WHERE GUID = {}",
                    quote_sql(&old_g)
                ))?;
                conn.exec(&format!(
                    "DELETE FROM DisplayToID WHERE GUID = {}",
                    quote_sql(&old_g)
                ))?;
                let g = new_guid();
                let g_str = format_guid(&g);
                let now_s = format_sql_timestamp(now_filetime());
                conn.exec(&format!(
                    "INSERT INTO DisplayToID (GUID, RunID, DisplayString, LogStartTime, LogStopTime, \
                     NumberOfRecords, MinutesToUTC, TimeZoneName) VALUES ({}, 0, {}, {}, {}, 0, 0, 'UTC')",
                    quote_sql(&g_str),
                    quote_sql(log_set),
                    quote_sql(&now_s),
                    quote_sql(&now_s),
                ))?;
                (g, g_str, 0, 0, now_s)
            }
            (1..=3, None) => {
                let g = new_guid();
                let g_str = format_guid(&g);
                let now_s = format_sql_timestamp(now_filetime());
                conn.exec(&format!(
                    "INSERT INTO DisplayToID (GUID, RunID, DisplayString, LogStartTime, LogStopTime, \
                     NumberOfRecords, MinutesToUTC, TimeZoneName) VALUES ({}, 0, {}, {}, {}, 0, 0, 'UTC')",
                    quote_sql(&g_str),
                    quote_sql(log_set),
                    quote_sql(&now_s),
                    quote_sql(&now_s),
                ))?;
                (g, g_str, 0, 0, now_s)
            }
            _ => return Err(PDH_INVALID_ARGUMENT),
        };

        Ok(Self {
            dsn: dsn.to_owned(),
            guid,
            guid_str,
            run_id,
            query,
            record_count,
            max_records,
            columns: Vec::new(),
            counter_ids: Vec::new(),
            header_written: false,
            start_time,
        })
    }

    pub(super) fn query_id(&self) -> usize {
        self.query
    }

    pub(super) fn record_count(&self) -> u64 {
        self.record_count
    }

    pub(super) fn guid(&self) -> [u8; 16] {
        self.guid
    }

    pub(super) fn run_id(&self) -> i32 {
        self.run_id
    }

    pub(super) fn set_run_id(&mut self, run_id: i32) -> Result<(), i32> {
        let conn = OdbcConn::connect(&self.dsn)?;
        conn.exec(&format!(
            "UPDATE DisplayToID SET RunID = {run_id} WHERE GUID = {}",
            quote_sql(&self.guid_str)
        ))?;
        self.run_id = run_id;
        Ok(())
    }

    pub(super) fn write_sample(
        &mut self,
        stamp: u64,
        samples: &[(String, u32, Option<f64>)],
    ) -> Result<(), i32> {
        if samples.is_empty() {
            return Err(PDH_NO_DATA);
        }
        if self.record_count >= self.max_records {
            return Err(sources::LOG_FILE_TOO_SMALL);
        }
        let conn = OdbcConn::connect(&self.dsn)?;
        if !self.header_written {
            let mut ids = Vec::with_capacity(samples.len());
            let mut cols = Vec::with_capacity(samples.len());
            for (path, perf_type, _) in samples {
                let cid = lookup_or_insert_counter_id(&conn, path, *perf_type)?;
                ids.push(cid);
                cols.push(path.clone());
            }
            self.counter_ids = ids;
            self.columns = cols;
            self.header_written = true;
        } else if self.columns.len() != samples.len()
            || !self
                .columns
                .iter()
                .zip(samples.iter())
                .all(|(a, (b, _, _))| paths::same_counter_path(a, b))
        {
            return Err(sources::UNMATCHED_APPEND_COUNTER);
        }

        let next_index = (self.record_count + 1) as i64;
        let ts = format_sql_timestamp(stamp);
        if self.record_count == 0 {
            self.start_time = ts.clone();
        }
        for (&cid, (_, _, val)) in self.counter_ids.iter().zip(samples.iter()) {
            let v = match val {
                Some(v) if v.is_finite() => *v,
                _ => 0.0,
            };
            conn.exec(&format!(
                "INSERT INTO CounterData (GUID, CounterID, RecordIndex, CounterDateTime, \
                 CounterValue, FirstValueA, FirstValueB, SecondValueA, SecondValueB, MultiCount) \
                 VALUES ({}, {cid}, {next_index}, {}, {v}, 0, 0, 0, 0, 1)",
                quote_sql(&self.guid_str),
                quote_sql(&ts),
            ))?;
        }
        self.record_count += 1;
        conn.exec(&format!(
            "UPDATE DisplayToID SET LogStartTime = {}, LogStopTime = {}, NumberOfRecords = {} \
             WHERE GUID = {}",
            quote_sql(&self.start_time),
            quote_sql(&ts),
            self.record_count,
            quote_sql(&self.guid_str),
        ))?;
        Ok(())
    }
}

/// Reads an existing SQL performance log (`SQL:<DSN>!<LogSetName>`) into an
/// immutable `Log` snapshot so all read/query/enum/time-range APIs work natively.
pub(super) fn read_sql_log(spec: &str) -> Result<Log, i32> {
    let (dsn, log_set) = parse_sql_spec(spec)?;
    let conn = OdbcConn::connect(dsn)?;
    verify_tables_on(&conn)?;

    let (guid_str, guid, run_id, num_records) = {
        let stmt = conn.stmt()?;
        stmt.exec(&format!(
            "SELECT GUID, RunID, NumberOfRecords FROM DisplayToID \
             WHERE DisplayString = {} ORDER BY rowid DESC LIMIT 1",
            quote_sql(log_set)
        ))?;
        if !stmt.fetch()? {
            return Err(sources::FILE_NOT_FOUND);
        }
        let g_str = stmt.get_string(1)?.unwrap_or_default();
        let g = parse_guid(&g_str).ok_or(PDH_INVALID_SQLDB)?;
        let run_id = stmt.get_i32(2)?.unwrap_or(0);
        let recs = stmt.get_i32(3)?.unwrap_or(0).max(0) as u64;
        (g_str, g, run_id, recs)
    };

    // Fetch distinct counters referenced by this GUID in stable CounterID order.
    let mut counter_ids: Vec<i32> = Vec::new();
    let mut names: Vec<String> = Vec::new();
    {
        let stmt = conn.stmt()?;
        stmt.exec(&format!(
            "SELECT DISTINCT cd.CounterID, cd.MachineName, cd.ObjectName, cd.CounterName, \
             cd.InstanceName, cd.InstanceIndex, cd.ParentName \
             FROM CounterDetails cd \
             INNER JOIN CounterData d ON d.CounterID = cd.CounterID \
             WHERE d.GUID = {} ORDER BY cd.CounterID",
            quote_sql(&guid_str)
        ))?;
        while stmt.fetch()? {
            let cid = stmt.get_i32(1)?.ok_or(PDH_INVALID_SQLDB)?;
            let machine = stmt.get_string(2)?.unwrap_or_default();
            let object = stmt.get_string(3)?.unwrap_or_default();
            let counter = stmt.get_string(4)?.unwrap_or_default();
            let instance = stmt.get_string(5)?;
            let inst_idx = stmt.get_i32(6)?;
            let parent = stmt.get_string(7)?;
            let path = reconstruct_counter_path(
                &machine,
                &object,
                instance.as_deref(),
                inst_idx,
                parent.as_deref(),
                &counter,
            );
            counter_ids.push(cid);
            names.push(path);
        }
    }

    // Group CounterData rows by RecordIndex.
    let mut rows: Vec<Row> = Vec::new();
    if !counter_ids.is_empty() {
        let mut id_to_col = HashMap::with_capacity(counter_ids.len());
        for (i, &cid) in counter_ids.iter().enumerate() {
            id_to_col.insert(cid, i);
        }
        let stmt = conn.stmt()?;
        stmt.exec(&format!(
            "SELECT RecordIndex, CounterDateTime, CounterID, CounterValue \
             FROM CounterData WHERE GUID = {} ORDER BY RecordIndex, CounterID",
            quote_sql(&guid_str)
        ))?;
        let mut cur_rec: Option<i32> = None;
        let mut cur_stamp: u64 = 0;
        let mut cur_ts = String::new();
        let mut cur_vals: Vec<Option<f64>> = Vec::new();

        let flush_row = |rows: &mut Vec<Row>,
                         stamp: u64,
                         ts: &str,
                         vals: Vec<Option<f64>>| {
            let mut raw = format!("\"{ts}\"");
            for v in &vals {
                raw.push(',');
                match v {
                    Some(n) => raw.push_str(&format!("\"{n}\"")),
                    None => raw.push_str("\" \""),
                }
            }
            rows.push(Row::new(stamp, vals, raw));
        };

        while stmt.fetch()? {
            let rec = stmt.get_i32(1)?.ok_or(PDH_INVALID_SQLDB)?;
            let ts = stmt.get_string(2)?.unwrap_or_default();
            let cid = stmt.get_i32(3)?.ok_or(PDH_INVALID_SQLDB)?;
            let val = stmt.get_f64(4)?;
            let stamp = parse_sql_timestamp(&ts).ok_or(sources::BAD_DATA)?;
            if cur_rec != Some(rec) {
                if cur_rec.is_some() {
                    if rows.len() >= MAX_SQL_RECORDS
                        || rows.len().saturating_mul(names.len()) >= MAX_SQL_CELLS
                    {
                        return Err(sources::BAD_DATA);
                    }
                    flush_row(&mut rows, cur_stamp, &cur_ts, std::mem::take(&mut cur_vals));
                }
                cur_rec = Some(rec);
                cur_stamp = stamp;
                cur_ts = ts;
                cur_vals = vec![None; names.len()];
            }
            if let Some(&col) = id_to_col.get(&cid) {
                cur_vals[col] = val.filter(|v| v.is_finite());
            }
        }
        if cur_rec.is_some() {
            flush_row(&mut rows, cur_stamp, &cur_ts, cur_vals);
        }
    }

    let size = num_records.max(rows.len() as u64);
    Ok(Log::from_sql(
        size,
        names,
        rows,
        SqlLogMeta { guid, run_id },
    ))
}

unsafe fn create_sql_tables(data_source: *const u8, wide: bool) -> i32 {
    let Ok(raw) = sources::text(data_source, wide) else {
        return PDH_INVALID_ARGUMENT;
    };
    let dsn = match parse_sql_dsn(&raw) {
        Ok(d) => d,
        Err(e) => return e,
    };
    let conn = match OdbcConn::connect(dsn) {
        Ok(c) => c,
        Err(e) => return e,
    };
    match create_tables_on(&conn) {
        Ok(()) => ERROR_SUCCESS,
        Err(e) => e,
    }
}

pub unsafe extern "win64" fn PdhCreateSQLTablesA(sz_data_source: LPCSTR) -> i32 {
    create_sql_tables(sz_data_source, false)
}

pub unsafe extern "win64" fn PdhCreateSQLTablesW(sz_data_source: LPCWSTR) -> i32 {
    create_sql_tables(sz_data_source.cast(), true)
}

unsafe fn verify_sql_db(data_source: *const u8, wide: bool) -> i32 {
    let Ok(raw) = sources::text(data_source, wide) else {
        return PDH_INVALID_ARGUMENT;
    };
    let dsn = match parse_sql_dsn(&raw) {
        Ok(d) => d,
        Err(e) => return e,
    };
    let conn = match OdbcConn::connect(dsn) {
        Ok(c) => c,
        Err(e) => return e,
    };
    match verify_tables_on(&conn) {
        Ok(()) => ERROR_SUCCESS,
        Err(e) => e,
    }
}

pub unsafe extern "win64" fn PdhVerifySQLDBA(sz_data_source: LPCSTR) -> i32 {
    verify_sql_db(sz_data_source, false)
}

pub unsafe extern "win64" fn PdhVerifySQLDBW(sz_data_source: LPCWSTR) -> i32 {
    verify_sql_db(sz_data_source.cast(), true)
}

unsafe fn enum_log_set_names<T: Unit>(
    data_source: *const T,
    out_buf: *mut T,
    buf_len: *mut u32,
) -> i32 {
    if data_source.is_null() || !sources::out(buf_len as usize, 4) {
        return PDH_INVALID_ARGUMENT;
    }
    let cap = buf_len.read_unaligned() as usize;
    if out_buf.is_null() && cap != 0 {
        return PDH_INVALID_ARGUMENT;
    }
    let wide = std::mem::size_of::<T>() == 2;
    let Ok(raw) = sources::text(data_source.cast(), wide) else {
        return PDH_INVALID_ARGUMENT;
    };
    let dsn = match parse_sql_dsn(&raw) {
        Ok(d) => d,
        Err(e) => return e,
    };
    let conn = match OdbcConn::connect(dsn) {
        Ok(c) => c,
        Err(e) => return e,
    };
    if let Err(e) = verify_tables_on(&conn) {
        return e;
    }
    let mut names: Vec<String> = Vec::new();
    let stmt = match conn.stmt() {
        Ok(s) => s,
        Err(e) => return e,
    };
    if let Err(e) =
        stmt.exec("SELECT DISTINCT DisplayString FROM DisplayToID ORDER BY DisplayString")
    {
        return e;
    }
    loop {
        match stmt.fetch() {
            Ok(true) => {
                if let Ok(Some(s)) = stmt.get_string(1) {
                    if !s.is_empty() {
                        names.push(s);
                    }
                }
            }
            Ok(false) => break,
            Err(e) => return e,
        }
    }
    let mut multi: Vec<T> = Vec::new();
    for name in &names {
        multi.extend(T::terminated(name));
    }
    if multi.is_empty() {
        multi.extend(T::terminated(""));
    }
    multi.extend(T::terminated(""));

    let Ok(needed) = u32::try_from(multi.len()) else {
        return PDH_INVALID_ARGUMENT;
    };
    buf_len.write_unaligned(needed);
    if out_buf.is_null() || cap < multi.len() {
        return PDH_MORE_DATA;
    }
    if !sources::out(out_buf as usize, std::mem::size_of_val(multi.as_slice())) {
        return PDH_INVALID_ARGUMENT;
    }
    paths::copy_units(&multi, out_buf.cast());
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn PdhEnumLogSetNamesA(
    sz_data_source: LPCSTR,
    msz_data_set_name_list: LPSTR,
    pcch_buffer_length: *mut u32,
) -> i32 {
    enum_log_set_names(sz_data_source, msz_data_set_name_list, pcch_buffer_length)
}

pub unsafe extern "win64" fn PdhEnumLogSetNamesW(
    sz_data_source: LPCWSTR,
    msz_data_set_name_list: LPWSTR,
    pcch_buffer_length: *mut u32,
) -> i32 {
    enum_log_set_names(sz_data_source, msz_data_set_name_list, pcch_buffer_length)
}

pub unsafe extern "win64" fn PdhGetLogSetGUID(
    h_log: usize,
    p_guid: *mut u8,
    p_run_id: *mut i32,
) -> i32 {
    if h_log == 0 {
        return PDH_INVALID_HANDLE;
    }
    if p_guid.is_null() && p_run_id.is_null() {
        return PDH_INVALID_ARGUMENT;
    }
    if !p_guid.is_null() && !sources::out(p_guid as usize, 16) {
        return PDH_INVALID_ARGUMENT;
    }
    if !p_run_id.is_null() && !sources::out(p_run_id as usize, 4) {
        return PDH_INVALID_ARGUMENT;
    }
    let (guid, run_id) = match Source::lookup(h_log) {
        Ok(Source::SqlWrite(writer)) => {
            let guard = writer.lock().unwrap();
            (guard.guid(), guard.run_id())
        }
        Ok(Source::Text(log)) => {
            let Some(meta) = log.sql_meta() else {
                return PDH_INVALID_ARGUMENT;
            };
            (meta.guid, meta.run_id)
        }
        Ok(Source::Live | Source::Write(_)) => return PDH_INVALID_ARGUMENT,
        Err(e) => return e,
    };
    if !p_guid.is_null() {
        std::ptr::copy_nonoverlapping(guid.as_ptr(), p_guid, 16);
    }
    if !p_run_id.is_null() {
        p_run_id.write_unaligned(run_id);
    }
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn PdhSetLogSetRunID(h_log: usize, run_id: i32) -> i32 {
    if h_log == 0 {
        return PDH_INVALID_HANDLE;
    }
    match Source::lookup(h_log) {
        Ok(Source::SqlWrite(writer)) => {
            let mut guard = writer.lock().unwrap();
            match guard.set_run_id(run_id) {
                Ok(()) => ERROR_SUCCESS,
                Err(e) => e,
            }
        }
        Ok(Source::Text(log)) => {
            if log.sql_meta().is_some() {
                sources::ACCESS_DENIED
            } else {
                PDH_INVALID_ARGUMENT
            }
        }
        Ok(Source::Live | Source::Write(_)) => PDH_INVALID_ARGUMENT,
        Err(e) => e,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::odbccp32;
    use std::ptr::{null, null_mut};

    #[test]
    fn sql_tables_verify_log_roundtrip_guid_runid_and_enum() {
        unsafe {
            let root = std::env::temp_dir().join(format!(
                "pdh-sql-{}-{}",
                std::process::id(),
                now_filetime()
            ));
            std::fs::create_dir(&root).unwrap();
            let _mount = crate::path::tests::scoped_mount_for_test(r"S:\", &root);

            let dsn = format!("PdhSqlTest_{}_{}", std::process::id(), now_filetime() & 0xffff);
            let dsn_w = to_wide_z(&dsn);
            let drv_w = to_wide_z(odbccp32::BUILTIN_SQLITE_DRIVER);
            let ini_w = to_wide_z("ODBC.INI");
            let key_w = to_wide_z("Database");
            let db_w = to_wide_z(r"S:\perf_sql.db");
            assert_eq!(odbccp32::SQLWriteDSNToIniW(dsn_w.as_ptr(), drv_w.as_ptr()), TRUE);
            assert_eq!(
                odbccp32::SQLWritePrivateProfileStringW(
                    dsn_w.as_ptr(),
                    key_w.as_ptr(),
                    db_w.as_ptr(),
                    ini_w.as_ptr(),
                ),
                TRUE
            );

            // Missing DSN fails honestly with PDH_SQL_CONNECT_FAILED.
            let missing_w = to_wide_z("NoSuchPdhDsn_XYZ");
            assert_eq!(PdhVerifySQLDBW(missing_w.as_ptr()), PDH_SQL_CONNECT_FAILED);
            assert_eq!(PdhCreateSQLTablesW(missing_w.as_ptr()), PDH_SQL_CONNECT_FAILED);
            assert_eq!(PdhVerifySQLDBA(null()), PDH_INVALID_ARGUMENT);
            assert_eq!(PdhCreateSQLTablesA(null()), PDH_INVALID_ARGUMENT);

            // Fresh SQLite DB lacks PDH tables -> PDH_INVALID_SQLDB before PdhCreateSQLTables.
            assert_eq!(PdhVerifySQLDBW(dsn_w.as_ptr()), PDH_INVALID_SQLDB);
            let mut elen = 0u32;
            assert_eq!(PdhEnumLogSetNamesW(dsn_w.as_ptr(), null_mut(), &mut elen), PDH_INVALID_SQLDB);

            // Create schema and verify via both W and A (with and without SQL: prefix).
            assert_eq!(PdhCreateSQLTablesW(dsn_w.as_ptr()), ERROR_SUCCESS);
            assert_eq!(PdhVerifySQLDBW(dsn_w.as_ptr()), ERROR_SUCCESS);
            let sql_prefixed_a = format!("SQL:{dsn}\0");
            assert_eq!(PdhVerifySQLDBA(sql_prefixed_a.as_ptr()), ERROR_SUCCESS);

            // Open a live query and log two samples to SQL:<DSN>!SetAlpha.
            let mut q = 0usize;
            let mut c = 0usize;
            assert_eq!(PdhOpenQueryA(null(), 0, &mut q), ERROR_SUCCESS);
            assert_eq!(
                PdhAddCounterA(q, c"\\Memory\\Available MBytes".as_ptr().cast(), 0, &mut c),
                ERROR_SUCCESS
            );
            let spec_a = format!("SQL:{dsn}!SetAlpha\0");
            let mut ltype = PDH_LOG_TYPE_SQL;
            let mut hlog = 0usize;
            assert_eq!(
                sources::PdhVbOpenLog(
                    spec_a.as_ptr(),
                    0x0002_0000 | 0x0000_0002, // WRITE | CREATE_ALWAYS
                    &mut ltype,
                    q,
                    0,
                    null(),
                    &mut hlog,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(ltype, PDH_LOG_TYPE_SQL);
            assert_ne!(hlog, 0);

            // Update RunID and read back GUID + RunID into unaligned output slots.
            assert_eq!(PdhSetLogSetRunID(0, 7), PDH_INVALID_HANDLE);
            assert_eq!(PdhSetLogSetRunID(hlog, 42), ERROR_SUCCESS);
            let mut guid_slab = [0xAAu8; 18];
            let mut run_slab = [0xBBu8; 6];
            assert_eq!(
                PdhGetLogSetGUID(
                    hlog,
                    guid_slab.as_mut_ptr().add(1),
                    run_slab.as_mut_ptr().add(1).cast::<i32>(),
                ),
                ERROR_SUCCESS
            );
            assert_eq!((guid_slab[0], guid_slab[17]), (0xAA, 0xAA));
            assert_eq!((run_slab[0], run_slab[5]), (0xBB, 0xBB));
            let written_guid: [u8; 16] = guid_slab[1..17].try_into().unwrap();
            assert_ne!(written_guid, [0u8; 16]);
            assert_eq!(
                run_slab.as_ptr().add(1).cast::<i32>().read_unaligned(),
                42
            );

            assert_eq!(sources::PdhUpdateLogA(hlog, null()), ERROR_SUCCESS);
            std::thread::sleep(std::time::Duration::from_millis(5));
            assert_eq!(sources::PdhUpdateLogA(hlog, null()), ERROR_SUCCESS);

            // PdhGetLogFileSize returns record count for SQL logs.
            let mut rec_count = 0i64;
            assert_eq!(sources::PdhGetLogFileSize(hlog, &mut rec_count), ERROR_SUCCESS);
            assert_eq!(rec_count, 2);
            assert_eq!(sources::PdhCloseLog(hlog, 1), ERROR_SUCCESS);

            // Enumerate log sets via both A and W.
            let mut n = 0u32;
            assert_eq!(PdhEnumLogSetNamesA(sql_prefixed_a.as_ptr(), null_mut(), &mut n), PDH_MORE_DATA);
            assert_eq!(n as usize, "SetAlpha".len() + 2);
            let mut list_a = vec![0xCCu8; n as usize + 2];
            assert_eq!(
                PdhEnumLogSetNamesA(sql_prefixed_a.as_ptr(), list_a.as_mut_ptr().add(1), &mut n),
                ERROR_SUCCESS
            );
            assert_eq!(&list_a[1..1 + "SetAlpha".len()], b"SetAlpha");
            assert_eq!((list_a[0], *list_a.last().unwrap()), (0xCC, 0xCC));

            // Reopen SQL log read-only and verify GUID, RunID, time range, and counter playback.
            let mut rtype = 0u32;
            let mut rlog = 0usize;
            assert_eq!(
                sources::PdhOpenLogA(
                    spec_a.as_ptr(),
                    0x0001_0000 | 0x0000_0004,
                    &mut rtype,
                    0,
                    0,
                    null(),
                    &mut rlog,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(rtype, PDH_LOG_TYPE_SQL);
            let mut rg = [0u8; 16];
            let mut rr = 0i32;
            assert_eq!(PdhGetLogSetGUID(rlog, rg.as_mut_ptr(), &mut rr), ERROR_SUCCESS);
            assert_eq!(rg, written_guid);
            assert_eq!(rr, 42);
            assert_eq!(PdhSetLogSetRunID(rlog, 99), sources::ACCESS_DENIED);

            let mut rq = 0usize;
            let mut rc = 0usize;
            assert_eq!(sources::PdhOpenQueryH(rlog, 0, &mut rq), ERROR_SUCCESS);
            assert_eq!(
                PdhAddCounterA(rq, c"\\Memory\\Available MBytes".as_ptr().cast(), 0, &mut rc),
                ERROR_SUCCESS
            );
            assert_eq!(PdhCollectQueryData(rq), ERROR_SUCCESS);
            assert!(sources::PdhVbGetDoubleCounterValue(rc, null_mut()) > 0.0);
            assert_eq!(PdhCloseQuery(rq), ERROR_SUCCESS);
            assert_eq!(sources::PdhCloseLog(rlog, 0), ERROR_SUCCESS);

            let _ = odbccp32::SQLRemoveDSNFromIniW(dsn_w.as_ptr());
            let _ = std::fs::remove_dir_all(&root);
        }
    }
}
