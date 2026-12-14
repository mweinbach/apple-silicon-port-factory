// Ported from Wine 11.23 dlls/odbccp32/ and include/odbcinst.h (LGPL-2.1-or-later)
// Installer diagnostics and buffer contracts adapted from Wine 12.0-rc2,
// dlls/odbccp32/odbccp32.c and its tests (LGPL-2.1-or-later).
// Copyright 2005 Mike McCormack for CodeWeavers, 2005 Hans Leidekker,
// 2007 Bill Medland.
//! `odbccp32.dll`: ODBC Installer and Data Source Configuration API
//! (`SQLInstallerError`, `SQLPostInstallerError`, `SQLGetInstalledDrivers`,
//! `SQLWriteDSNToIni`, `SQLRemoveDSNFromIni`, `SQLWritePrivateProfileString`,
//! `SQLGetPrivateProfileString`, `SQLValidDSN`, `SQLConfigDataSource`,
//! `SQLGetConfigMode`, `SQLSetConfigMode`, `SQLReadFileDSN`, `SQLWriteFileDSN`,
//! and `*W` variants).

use std::collections::BTreeMap;
use std::ffi::c_void;
use std::sync::{Mutex, OnceLock};

use crate::strings::{read_ansi_z, read_wide_z, to_wide_z};
use crate::types::*;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
mod retail;
pub use retail::{SQLLoadDataSourcesListBox, SQLLoadDriverListBox, SelectTransDlg};
// @exports SelectTransDlg SQLLoadDriverListBox SQLLoadDataSourcesListBox

pub static ORDINALS: &[(u16, &str)] = &[
    (2, "SQLInstallDriver"),
    (3, "SQLInstallDriverManager"),
    (4, "SQLGetInstalledDrivers"),
    (5, "SQLGetAvailableDrivers"),
    (6, "SQLConfigDataSource"),
    (7, "SQLRemoveDefaultDataSource"),
    (8, "SQLWriteDSNToIni"),
    (9, "SQLRemoveDSNFromIni"),
    (10, "SQLInstallODBC"),
    (11, "SQLManageDataSources"),
    (12, "SQLCreateDataSource"),
    (13, "SQLGetTranslator"),
    (14, "SQLWritePrivateProfileString"),
    (15, "SQLGetPrivateProfileString"),
    (16, "SQLValidDSN"),
    (17, "SQLRemoveDriverManager"),
    (18, "SQLInstallTranslator"),
    (19, "SQLRemoveTranslator"),
    (20, "SQLRemoveDriver"),
    (21, "SQLConfigDriver"),
    (22, "SQLInstallerError"),
    (23, "SQLPostInstallerError"),
    (24, "SQLReadFileDSN"),
    (25, "SQLWriteFileDSN"),
    (26, "SQLInstallDriverEx"),
    (27, "SQLGetConfigMode"),
    (28, "SQLSetConfigMode"),
    (29, "SQLInstallTranslatorEx"),
    (101, "ODBCCPlApplet"),
    (112, "SelectTransDlg"),
    (202, "SQLInstallDriverW"),
    (203, "SQLInstallDriverManagerW"),
    (204, "SQLGetInstalledDriversW"),
    (205, "SQLGetAvailableDriversW"),
    (206, "SQLConfigDataSourceW"),
    (208, "SQLWriteDSNToIniW"),
    (209, "SQLRemoveDSNFromIniW"),
    (210, "SQLInstallODBCW"),
    (212, "SQLCreateDataSourceW"),
    (213, "SQLGetTranslatorW"),
    (214, "SQLWritePrivateProfileStringW"),
    (215, "SQLGetPrivateProfileStringW"),
    (216, "SQLValidDSNW"),
    (218, "SQLInstallTranslatorW"),
    (219, "SQLRemoveTranslatorW"),
    (220, "SQLRemoveDriverW"),
    (221, "SQLConfigDriverW"),
    (222, "SQLInstallerErrorW"),
    (223, "SQLPostInstallerErrorW"),
    (224, "SQLReadFileDSNW"),
    (225, "SQLWriteFileDSNW"),
    (226, "SQLInstallDriverExW"),
    (229, "SQLInstallTranslatorExW"),
    (230, "SQLCreateDataSourceExW"),
    (231, "SQLLoadDriverListBox"),
    (232, "SQLLoadDataSourcesListBox"),
];

// ---------------------------------------------------------------------------
// Constants (odbcinst.h)
// ---------------------------------------------------------------------------

pub const SQL_SUCCESS: i16 = 0;
pub const SQL_SUCCESS_WITH_INFO: i16 = 1;
pub const SQL_NO_DATA: i16 = 100;
pub const SQL_ERROR: i16 = -1;

pub const ODBC_BOTH_DSN: u16 = 0;
pub const ODBC_USER_DSN: u16 = 1;
pub const ODBC_SYSTEM_DSN: u16 = 2;

pub const ODBC_ADD_DSN: u16 = 1;
pub const ODBC_CONFIG_DSN: u16 = 2;
pub const ODBC_REMOVE_DSN: u16 = 3;
pub const ODBC_ADD_SYS_DSN: u16 = 4;
pub const ODBC_CONFIG_SYS_DSN: u16 = 5;
pub const ODBC_REMOVE_SYS_DSN: u16 = 6;
pub const ODBC_REMOVE_DEFAULT_DSN: u16 = 7;

pub const ODBC_INSTALL_INQUIRY: u16 = 1;
pub const ODBC_INSTALL_COMPLETE: u16 = 2;

pub const ODBC_ERROR_GENERAL_ERR: u32 = 1;
pub const ODBC_ERROR_INVALID_BUFF_LEN: u32 = 2;
pub const ODBC_ERROR_INVALID_HWND: u32 = 3;
pub const ODBC_ERROR_INVALID_STR: u32 = 4;
pub const ODBC_ERROR_INVALID_REQUEST_TYPE: u32 = 5;
pub const ODBC_ERROR_COMPONENT_NOT_FOUND: u32 = 6;
pub const ODBC_ERROR_INVALID_NAME: u32 = 7;
pub const ODBC_ERROR_INVALID_KEYWORD_VALUE: u32 = 8;
pub const ODBC_ERROR_INVALID_DSN: u32 = 9;
pub const ODBC_ERROR_INVALID_INF: u32 = 10;
pub const ODBC_ERROR_REQUEST_FAILED: u32 = 11;
pub const ODBC_ERROR_INVALID_PATH: u32 = 12;
pub const ODBC_ERROR_LOAD_LIB_FAILED: u32 = 13;
pub const ODBC_ERROR_INVALID_PARAM_SEQUENCE: u32 = 14;
pub const ODBC_ERROR_INVALID_LOG_FILE: u32 = 15;
pub const ODBC_ERROR_USER_CANCELED: u32 = 16;
pub const ODBC_ERROR_USAGE_UPDATE_FAILED: u32 = 17;
pub const ODBC_ERROR_CREATE_DSN_FAILED: u32 = 18;
pub const ODBC_ERROR_WRITING_SYSINFO_FAILED: u32 = 19;
pub const ODBC_ERROR_REMOVE_DSN_FAILED: u32 = 20;
pub const ODBC_ERROR_OUT_OF_MEM: u32 = 21;
pub const ODBC_ERROR_OUTPUT_STRING_TRUNCATED: u32 = 22;

// Microsoft Learn SQLCreateDataSourceExW / ODBC_CREATE_DATASOURCE_INFOW ABI.
pub const EV_CREATE_ANY_DSN: u32 = 0;
pub const EV_CREATE_MACHINE_DSN: u32 = 1;
pub const EV_CREATE_USER_DSN: u32 = 2;
pub const EV_CREATE_SYSTEM_DSN: u32 = 3;
pub const EV_CREATE_FILE_DSN: u32 = 4;

pub const DSNC_ATTEMPT_CONN: u32 = 0x0000_0001;
pub const DSNC_DRIVER_ONLY: u32 = 0x0000_0002;

pub const ODBC_MAX_PATH_DSN: usize = 260 + 1;

#[repr(C)]
#[derive(Clone, Copy)]
#[allow(non_camel_case_types, non_snake_case)]
pub struct ODBC_CREATE_DATASOURCE_INFOW {
    pub dwSize: u32,
    pub hwndParent: HWND,
    pub DSNType: u32,
    pub DSNRestrictType: u32,
    pub dwCIFlags: u32,
    pub szDSNName: [u16; ODBC_MAX_PATH_DSN],
    pub szParentDir: LPWSTR,
}
const _: () = assert!(std::mem::size_of::<ODBC_CREATE_DATASOURCE_INFOW>() == 560);
const _: () = assert!(std::mem::offset_of!(ODBC_CREATE_DATASOURCE_INFOW, hwndParent) == 8);
const _: () = assert!(std::mem::offset_of!(ODBC_CREATE_DATASOURCE_INFOW, DSNType) == 16);
const _: () = assert!(std::mem::offset_of!(ODBC_CREATE_DATASOURCE_INFOW, DSNRestrictType) == 20);
const _: () = assert!(std::mem::offset_of!(ODBC_CREATE_DATASOURCE_INFOW, dwCIFlags) == 24);
const _: () = assert!(std::mem::offset_of!(ODBC_CREATE_DATASOURCE_INFOW, szDSNName) == 28);
const _: () = assert!(std::mem::offset_of!(ODBC_CREATE_DATASOURCE_INFOW, szParentDir) == 552);

const MAX_INSTALLER_ERRORS: usize = 8;
pub const BUILTIN_SQLITE_DRIVER: &str = "SQLite3 ODBC Driver";

// Microsoft KB168250 documents a decimal REG_SZ, measured in seconds.
// As with the rest of the installer this profile belongs to the guest.
const POOLING_SECTION: &str = "ODBC Connection Pooling";
const RETRY_WAIT: &str = "Retry Wait";
const DEFAULT_RETRY_WAIT: u32 = 120;

// ---------------------------------------------------------------------------
// Global ODBC Installer State (shared with odbc32.rs)
// ---------------------------------------------------------------------------

struct OdbcConfigState {
    config_mode: u16,
    errors: Vec<(u32, String)>,
    /// INI file (uppercased name) -> Section -> (Key -> Value)
    ini: BTreeMap<String, BTreeMap<String, BTreeMap<String, String>>>,
    /// Driver name -> usage count
    driver_usage: BTreeMap<String, u32>,
}

impl OdbcConfigState {
    fn new() -> Self {
        let mut st = Self {
            config_mode: ODBC_BOTH_DSN,
            errors: Vec::new(),
            ini: BTreeMap::new(),
            driver_usage: BTreeMap::new(),
        };
        // Register built-in SQLite3 ODBC Driver
        st.driver_usage.insert(BUILTIN_SQLITE_DRIVER.to_string(), 1);
        let odbcinst = st.ini.entry("ODBCINST.INI".to_string()).or_default();
        odbcinst
            .entry(POOLING_SECTION.to_string())
            .or_default()
            .insert(RETRY_WAIT.to_string(), DEFAULT_RETRY_WAIT.to_string());
        odbcinst
            .entry("ODBC Drivers".to_string())
            .or_default()
            .insert(BUILTIN_SQLITE_DRIVER.to_string(), "Installed".to_string());
        let drv_sec = odbcinst.entry(BUILTIN_SQLITE_DRIVER.to_string()).or_default();
        drv_sec.insert("Driver".to_string(), "winsqlite3.dll".to_string());
        drv_sec.insert("Description".to_string(), "Built-in SQLite3 ODBC Driver".to_string());
        st
    }

    fn clear_errors(&mut self) {
        self.errors.clear();
    }

    // Profile lookups already ignore case. Reuse existing registry spellings
    // on writes and deletes so the A, W and Driver Manager paths agree.
    fn write_profile(
        &mut self,
        file: String,
        section: String,
        entry: Option<String>,
        value: Option<String>,
    ) {
        let sections = self.ini.entry(file).or_default();
        let section = sections
            .keys()
            .find(|s| s.eq_ignore_ascii_case(&section))
            .cloned()
            .unwrap_or(section);
        let Some(entry) = entry else {
            sections.remove(&section);
            return;
        };
        let entries = match value {
            Some(_) => sections.entry(section).or_default(),
            None => {
                let Some(existing) = sections.get_mut(&section) else {
                    return;
                };
                existing
            }
        };
        let entry = entries
            .keys()
            .find(|e| e.eq_ignore_ascii_case(&entry))
            .cloned()
            .unwrap_or(entry);
        if let Some(value) = value {
            entries.insert(entry, value);
        } else {
            entries.remove(&entry);
        }
    }

    fn push_error(&mut self, code: u32, msg: &str) {
        if self.errors.len() < MAX_INSTALLER_ERRORS {
            self.errors.push((code, msg.to_string()));
        }
    }
}

fn config_state() -> &'static Mutex<OdbcConfigState> {
    static STATE: OnceLock<Mutex<OdbcConfigState>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(OdbcConfigState::new()))
}

pub(super) fn retry_wait_seconds() -> u32 {
    query_private_profile(Some(POOLING_SECTION), Some(RETRY_WAIT), "", "ODBCINST.INI")
        .err()
        .and_then(|s| s.trim().parse::<u32>().ok())
        .unwrap_or(DEFAULT_RETRY_WAIT)
}

pub(super) fn set_retry_wait_seconds(seconds: u32) {
    let mut st = config_state().lock().unwrap_or_else(|e| e.into_inner());
    st.write_profile(
        "ODBCINST.INI".to_string(),
        POOLING_SECTION.to_string(),
        Some(RETRY_WAIT.to_string()),
        Some(seconds.to_string()),
    );
}

fn norm_ini_name(name: &str) -> String {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        "ODBC.INI".to_string()
    } else {
        trimmed.to_ascii_uppercase()
    }
}

/// Snapshot of installed ODBC drivers `(name, attrs_kv_string)` for `odbc32::SQLDrivers*`.
pub(crate) fn list_installed_drivers() -> Vec<(String, String)> {
    let st = config_state().lock().unwrap_or_else(|e| e.into_inner());
    let mut out = Vec::new();
    if let Some(inst) = st.ini.get("ODBCINST.INI") {
        if let Some(drivers) = inst.get("ODBC Drivers") {
            for (name, status) in drivers {
                if status.eq_ignore_ascii_case("Installed") {
                    let mut attrs = Vec::new();
                    if let Some(sec) = inst.get(name) {
                        for (k, v) in sec {
                            attrs.push(format!("{k}={v}"));
                        }
                    }
                    out.push((name.clone(), attrs.join("\0")));
                }
            }
        }
    }
    out
}

/// Snapshot of configured ODBC data sources `(dsn_name, driver_name)` for `odbc32::SQLDataSources*`.
pub(crate) fn list_data_sources() -> Vec<(String, String)> {
    let st = config_state().lock().unwrap_or_else(|e| e.into_inner());
    let mut out = Vec::new();
    if let Some(odbc) = st.ini.get("ODBC.INI") {
        if let Some(dsns) = odbc.get("ODBC Data Sources") {
            for (dsn, drv) in dsns {
                out.push((dsn.clone(), drv.clone()));
            }
        }
    }
    out
}

/// Lookup DSN section properties in `ODBC.INI` for `odbc32::SQLConnect*`.
pub(crate) fn lookup_dsn_props(dsn: &str) -> Option<BTreeMap<String, String>> {
    let st = config_state().lock().unwrap_or_else(|e| e.into_inner());
    let odbc = st.ini.get("ODBC.INI")?;
    let mut props = odbc
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(dsn))
        .map(|(_, v)| v.clone())
        .unwrap_or_default();
    if let Some(dsns) = odbc.get("ODBC Data Sources") {
        if let Some((_, drv)) = dsns.iter().find(|(k, _)| k.eq_ignore_ascii_case(dsn)) {
            props.entry("Driver".to_string()).or_insert_with(|| drv.clone());
            return Some(props);
        }
    }
    if props.is_empty() {
        None
    } else {
        Some(props)
    }
}

/// Lookup `[ODBC]` section properties for a virtual File DSN for `odbc32::SQLDriverConnect*`.
pub(crate) fn lookup_file_dsn_props(file_dsn: &str) -> Option<BTreeMap<String, String>> {
    let st = config_state().lock().unwrap_or_else(|e| e.into_inner());
    let key = norm_ini_name(file_dsn);
    let fmap = st.ini.get(&key).or_else(|| {
        if !key.ends_with(".DSN") {
            st.ini.get(&format!("{key}.DSN"))
        } else {
            None
        }
    })?;
    fmap.iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("ODBC"))
        .map(|(_, v)| v.clone())
}

fn is_valid_dsn_str(dsn: &str) -> bool {
    if dsn.is_empty() || dsn.encode_utf16().count() > 32 {
        return false;
    }
    !dsn.chars()
        .any(|c| matches!(c, '[' | ']' | '{' | '}' | '(' | ')' | ',' | ';' | '?' | '*' | '=' | '!' | '@' | '\\'))
}

unsafe fn write_multistring_a(items: &[String], buf: LPSTR, cap: u16, out_len: *mut u16) -> BOOL {
    let mut raw = Vec::<u8>::new();
    for item in items {
        raw.extend_from_slice(item.as_bytes());
        raw.push(0);
    }
    raw.push(0);
    if !out_len.is_null() {
        std::ptr::write_unaligned(out_len, raw.len().min(cap as usize) as u16);
    }
    if buf.is_null() || cap == 0 {
        return TRUE;
    }
    let cap_u = cap as usize;
    if raw.len() <= cap_u {
        std::ptr::copy_nonoverlapping(raw.as_ptr(), buf, raw.len());
    } else {
        let n = cap_u.saturating_sub(2);
        if n > 0 {
            std::ptr::copy_nonoverlapping(raw.as_ptr(), buf, n);
        }
        if cap_u >= 2 {
            std::ptr::write_unaligned(buf.add(n), 0);
            std::ptr::write_unaligned(buf.add(n + 1), 0);
        } else if cap_u == 1 {
            std::ptr::write_unaligned(buf, 0);
        }
    }
    TRUE
}

unsafe fn write_multistring_w(items: &[String], buf: LPWSTR, cap: u16, out_len: *mut u16) -> BOOL {
    let mut raw = Vec::<u16>::new();
    for item in items {
        raw.extend(item.encode_utf16());
        raw.push(0);
    }
    raw.push(0);
    if !out_len.is_null() {
        std::ptr::write_unaligned(out_len, raw.len().min(cap as usize) as u16);
    }
    if buf.is_null() || cap == 0 {
        return TRUE;
    }
    let cap_u = cap as usize;
    let copy_n = if raw.len() <= cap_u {
        raw.len()
    } else {
        cap_u.saturating_sub(2)
    };
    for (i, &u) in raw[..copy_n].iter().enumerate() {
        std::ptr::write_unaligned(buf.add(i), u);
    }
    if raw.len() > cap_u {
        if cap_u >= 2 {
            std::ptr::write_unaligned(buf.add(copy_n), 0);
            std::ptr::write_unaligned(buf.add(copy_n + 1), 0);
        } else if cap_u == 1 {
            std::ptr::write_unaligned(buf, 0);
        }
    }
    TRUE
}

unsafe fn parse_double_nul_a(p: LPCSTR) -> Vec<(String, String)> {
    let mut out = Vec::new();
    if p.is_null() {
        return out;
    }
    let mut off = 0usize;
    loop {
        let mut bytes = Vec::new();
        loop {
            let b = std::ptr::read_unaligned(p.add(off));
            off += 1;
            if b == 0 {
                break;
            }
            bytes.push(b);
            if bytes.len() > 65536 {
                break;
            }
        }
        if bytes.is_empty() {
            break;
        }
        let s = String::from_utf8_lossy(&bytes);
        if let Some((k, v)) = s.split_once('=') {
            out.push((k.trim().to_string(), v.trim().to_string()));
        } else {
            out.push((s.trim().to_string(), String::new()));
        }
    }
    out
}

unsafe fn parse_double_nul_w(p: LPCWSTR) -> Vec<(String, String)> {
    let mut out = Vec::new();
    if p.is_null() {
        return out;
    }
    let mut off = 0usize;
    loop {
        let mut units = Vec::new();
        loop {
            let u = std::ptr::read_unaligned(p.add(off));
            off += 1;
            if u == 0 {
                break;
            }
            units.push(u);
            if units.len() > 65536 {
                break;
            }
        }
        if units.is_empty() {
            break;
        }
        let s = String::from_utf16_lossy(&units);
        if let Some((k, v)) = s.split_once('=') {
            out.push((k.trim().to_string(), v.trim().to_string()));
        } else {
            out.push((s.trim().to_string(), String::new()));
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Exported ODBC Installer functions
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn SQLInstallerErrorW(
    i_error: u16,
    pf_error_code: *mut u32,
    lpsz_error_msg: LPWSTR,
    cb_error_msg_max: u16,
    pcb_error_msg: *mut u16,
) -> i16 {
    if i_error == 0 {
        return SQL_ERROR;
    }
    let st = config_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some((code, msg)) = st.errors.get((i_error - 1) as usize).cloned() else {
        if !pcb_error_msg.is_null() {
            pcb_error_msg.write_unaligned(0);
        }
        if !lpsz_error_msg.is_null() && cb_error_msg_max != 0 {
            lpsz_error_msg.write_unaligned(0);
        }
        return SQL_NO_DATA;
    };
    drop(st);
    if !pf_error_code.is_null() {
        std::ptr::write_unaligned(pf_error_code, code);
    }
    let units: Vec<u16> = msg.encode_utf16().collect();
    if !pcb_error_msg.is_null() {
        std::ptr::write_unaligned(pcb_error_msg, units.len().min(u16::MAX as usize) as u16);
    }
    if lpsz_error_msg.is_null() || cb_error_msg_max == 0 {
        return SQL_SUCCESS_WITH_INFO;
    }
    let cap = cb_error_msg_max as usize;
    let truncated = units.len() >= cap;
    let copy_n = units.len().min(cap - 1);
    for (i, &u) in units[..copy_n].iter().enumerate() {
        std::ptr::write_unaligned(lpsz_error_msg.add(i), u);
    }
    std::ptr::write_unaligned(lpsz_error_msg.add(copy_n), 0u16);
    if truncated {
        SQL_SUCCESS_WITH_INFO
    } else {
        SQL_SUCCESS
    }
}

pub unsafe extern "win64" fn SQLInstallerError(
    i_error: u16,
    pf_error_code: *mut u32,
    lpsz_error_msg: LPSTR,
    cb_error_msg_max: u16,
    pcb_error_msg: *mut u16,
) -> i16 {
    if i_error == 0 {
        return SQL_ERROR;
    }
    let st = config_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some((code, msg)) = st.errors.get((i_error - 1) as usize).cloned() else {
        if !pcb_error_msg.is_null() {
            pcb_error_msg.write_unaligned(0);
        }
        if !lpsz_error_msg.is_null() && cb_error_msg_max != 0 {
            lpsz_error_msg.write_unaligned(0);
        }
        return SQL_NO_DATA;
    };
    drop(st);
    if !pf_error_code.is_null() {
        std::ptr::write_unaligned(pf_error_code, code);
    }
    let bytes = msg.as_bytes();
    if !pcb_error_msg.is_null() {
        std::ptr::write_unaligned(pcb_error_msg, bytes.len().min(u16::MAX as usize) as u16);
    }
    if lpsz_error_msg.is_null() || cb_error_msg_max == 0 {
        return SQL_SUCCESS_WITH_INFO;
    }
    let cap = cb_error_msg_max as usize;
    let truncated = bytes.len() >= cap;
    let copy_n = bytes.len().min(cap - 1);
    if copy_n > 0 {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), lpsz_error_msg, copy_n);
    }
    std::ptr::write_unaligned(lpsz_error_msg.add(copy_n), 0u8);
    if truncated {
        SQL_SUCCESS_WITH_INFO
    } else {
        SQL_SUCCESS
    }
}

pub unsafe extern "win64" fn SQLPostInstallerErrorW(
    f_error_code: u32,
    sz_error_msg: LPCWSTR,
) -> i16 {
    let msg = if sz_error_msg.is_null() {
        String::new()
    } else {
        read_wide_z(sz_error_msg, 4096)
    };
    let mut st = config_state().lock().unwrap_or_else(|e| e.into_inner());
    if st.errors.len() == MAX_INSTALLER_ERRORS {
        return SQL_SUCCESS_WITH_INFO;
    }
    st.push_error(f_error_code, &msg);
    SQL_SUCCESS
}

pub unsafe extern "win64" fn SQLPostInstallerError(
    f_error_code: u32,
    sz_error_msg: LPCSTR,
) -> i16 {
    let msg = if sz_error_msg.is_null() {
        String::new()
    } else {
        read_ansi_z(sz_error_msg, 4096)
    };
    let mut st = config_state().lock().unwrap_or_else(|e| e.into_inner());
    if st.errors.len() == MAX_INSTALLER_ERRORS {
        return SQL_SUCCESS_WITH_INFO;
    }
    st.push_error(f_error_code, &msg);
    SQL_SUCCESS
}

pub unsafe extern "win64" fn SQLGetConfigMode(pw_config_mode: *mut u16) -> BOOL {
    let mut st = config_state().lock().unwrap_or_else(|e| e.into_inner());
    st.clear_errors();
    if !pw_config_mode.is_null() {
        std::ptr::write_unaligned(pw_config_mode, st.config_mode);
    }
    TRUE
}

pub unsafe extern "win64" fn SQLSetConfigMode(w_config_mode: u16) -> BOOL {
    let mut st = config_state().lock().unwrap_or_else(|e| e.into_inner());
    st.clear_errors();
    match w_config_mode {
        ODBC_BOTH_DSN | ODBC_USER_DSN | ODBC_SYSTEM_DSN => {
            st.config_mode = w_config_mode;
            TRUE
        }
        _ => {
            st.push_error(ODBC_ERROR_INVALID_PARAM_SEQUENCE, "Invalid config mode");
            FALSE
        }
    }
}

pub unsafe extern "win64" fn SQLValidDSN(lpsz_dsn: LPCSTR) -> BOOL {
    config_state().lock().unwrap_or_else(|e| e.into_inner()).clear_errors();
    if lpsz_dsn.is_null() {
        return FALSE;
    }
    let bytes = crate::strings::read_ansi_bytes_z(lpsz_dsn, 33);
    BOOL::from(bytes.len() <= 32 && is_valid_dsn_str(&String::from_utf8_lossy(&bytes)))
}

pub unsafe extern "win64" fn SQLValidDSNW(lpsz_dsn: LPCWSTR) -> BOOL {
    config_state().lock().unwrap_or_else(|e| e.into_inner()).clear_errors();
    if lpsz_dsn.is_null() {
        return FALSE;
    }
    let s = read_wide_z(lpsz_dsn, 33);
    BOOL::from(is_valid_dsn_str(&s))
}

pub unsafe extern "win64" fn SQLGetInstalledDrivers(
    lpsz_buf: LPSTR,
    cb_buf_max: u16,
    pcb_buf_out: *mut u16,
) -> BOOL {
    let mut st = config_state().lock().unwrap_or_else(|e| e.into_inner());
    st.clear_errors();
    if lpsz_buf.is_null() || cb_buf_max == 0 {
        st.push_error(ODBC_ERROR_INVALID_BUFF_LEN, "Invalid buffer length");
        return FALSE;
    }
    let names: Vec<String> = st
        .ini
        .get("ODBCINST.INI")
        .and_then(|i| i.get("ODBC Drivers"))
        .map(|m| {
            m.iter()
                .filter(|(_, v)| v.eq_ignore_ascii_case("Installed"))
                .map(|(k, _)| k.clone())
                .collect()
        })
        .unwrap_or_default();
    drop(st);
    write_multistring_a(&names, lpsz_buf, cb_buf_max, pcb_buf_out)
}

pub unsafe extern "win64" fn SQLGetInstalledDriversW(
    lpsz_buf: LPWSTR,
    cb_buf_max: u16,
    pcb_buf_out: *mut u16,
) -> BOOL {
    let mut st = config_state().lock().unwrap_or_else(|e| e.into_inner());
    st.clear_errors();
    if lpsz_buf.is_null() || cb_buf_max == 0 {
        st.push_error(ODBC_ERROR_INVALID_BUFF_LEN, "Invalid buffer length");
        return FALSE;
    }
    let names: Vec<String> = st
        .ini
        .get("ODBCINST.INI")
        .and_then(|i| i.get("ODBC Drivers"))
        .map(|m| {
            m.iter()
                .filter(|(_, v)| v.eq_ignore_ascii_case("Installed"))
                .map(|(k, _)| k.clone())
                .collect()
        })
        .unwrap_or_default();
    drop(st);
    write_multistring_w(&names, lpsz_buf, cb_buf_max, pcb_buf_out)
}

pub unsafe extern "win64" fn SQLGetAvailableDrivers(
    _lpsz_inf_file: LPCSTR,
    lpsz_buf: LPSTR,
    cb_buf_max: u16,
    pcb_buf_out: *mut u16,
) -> BOOL {
    SQLGetInstalledDrivers(lpsz_buf, cb_buf_max, pcb_buf_out)
}

pub unsafe extern "win64" fn SQLGetAvailableDriversW(
    _lpsz_inf_file: LPCWSTR,
    lpsz_buf: LPWSTR,
    cb_buf_max: u16,
    pcb_buf_out: *mut u16,
) -> BOOL {
    SQLGetInstalledDriversW(lpsz_buf, cb_buf_max, pcb_buf_out)
}

pub unsafe extern "win64" fn SQLWritePrivateProfileString(
    lpsz_section: LPCSTR,
    lpsz_entry: LPCSTR,
    lpsz_string: LPCSTR,
    lpsz_filename: LPCSTR,
) -> BOOL {
    let mut st = config_state().lock().unwrap_or_else(|e| e.into_inner());
    st.clear_errors();
    if lpsz_section.is_null() {
        st.push_error(ODBC_ERROR_INVALID_STR, "NULL section");
        return FALSE;
    }
    let sec = read_ansi_z(lpsz_section, 1024);
    let file = if lpsz_filename.is_null() {
        "ODBC.INI".to_string()
    } else {
        norm_ini_name(&read_ansi_z(lpsz_filename, 4096))
    };
    let entry = (!lpsz_entry.is_null()).then(|| read_ansi_z(lpsz_entry, 1024));
    let value =
        (entry.is_some() && !lpsz_string.is_null()).then(|| read_ansi_z(lpsz_string, 65536));
    st.write_profile(file, sec, entry, value);
    TRUE
}

pub unsafe extern "win64" fn SQLWritePrivateProfileStringW(
    lpsz_section: LPCWSTR,
    lpsz_entry: LPCWSTR,
    lpsz_string: LPCWSTR,
    lpsz_filename: LPCWSTR,
) -> BOOL {
    let mut st = config_state().lock().unwrap_or_else(|e| e.into_inner());
    st.clear_errors();
    if lpsz_section.is_null() {
        st.push_error(ODBC_ERROR_INVALID_STR, "NULL section");
        return FALSE;
    }
    let sec = read_wide_z(lpsz_section, 1024);
    let file = if lpsz_filename.is_null() {
        "ODBC.INI".to_string()
    } else {
        norm_ini_name(&read_wide_z(lpsz_filename, 4096))
    };
    let entry = (!lpsz_entry.is_null()).then(|| read_wide_z(lpsz_entry, 1024));
    let value =
        (entry.is_some() && !lpsz_string.is_null()).then(|| read_wide_z(lpsz_string, 65536));
    st.write_profile(file, sec, entry, value);
    TRUE
}

fn query_private_profile(
    sec: Option<&str>,
    entry: Option<&str>,
    default_val: &str,
    filename: &str,
) -> Result<Vec<String>, String> {
    let st = config_state().lock().unwrap_or_else(|e| e.into_inner());
    let file = norm_ini_name(filename);
    let Some(fmap) = st.ini.get(&file) else {
        return match (sec, entry) {
            (Some(_), Some(_)) => Err(default_val.to_string()),
            _ => Ok(Vec::new()),
        };
    };
    let Some(sec_name) = sec else {
        return Ok(fmap.keys().cloned().collect());
    };
    let smap = fmap
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(sec_name))
        .map(|(_, v)| v);
    let Some(smap) = smap else {
        return match entry {
            Some(_) => Err(default_val.to_string()),
            None => Ok(Vec::new()),
        };
    };
    let Some(entry_name) = entry else {
        return Ok(smap.keys().cloned().collect());
    };
    let val = smap
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(entry_name))
        .map(|(_, v)| v.clone())
        .unwrap_or_else(|| default_val.to_string());
    Err(val)
}

pub unsafe extern "win64" fn SQLGetPrivateProfileString(
    lpsz_section: LPCSTR,
    lpsz_entry: LPCSTR,
    lpsz_default: LPCSTR,
    ret_buffer: LPSTR,
    cb_ret_buffer: i32,
    lpsz_filename: LPCSTR,
) -> i32 {
    if ret_buffer.is_null() || cb_ret_buffer <= 0 {
        return 0;
    }
    let sec = (!lpsz_section.is_null()).then(|| read_ansi_z(lpsz_section, 1024));
    let entry = (!lpsz_entry.is_null()).then(|| read_ansi_z(lpsz_entry, 1024));
    let def = if lpsz_default.is_null() {
        String::new()
    } else {
        read_ansi_z(lpsz_default, 4096)
    };
    let file = if lpsz_filename.is_null() {
        "ODBC.INI".to_string()
    } else {
        read_ansi_z(lpsz_filename, 4096)
    };
    match query_private_profile(sec.as_deref(), entry.as_deref(), &def, &file) {
        Ok(list) => {
            let mut out_len = 0u16;
            write_multistring_a(
                &list,
                ret_buffer,
                cb_ret_buffer.min(u16::MAX as i32) as u16,
                &mut out_len,
            );
            (out_len as i32).saturating_sub(1)
        }
        Err(val) => {
            let bytes = val.as_bytes();
            let cap = cb_ret_buffer as usize;
            let n = bytes.len().min(cap - 1);
            if n > 0 {
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), ret_buffer, n);
            }
            std::ptr::write_unaligned(ret_buffer.add(n), 0u8);
            n as i32
        }
    }
}

pub unsafe extern "win64" fn SQLGetPrivateProfileStringW(
    lpsz_section: LPCWSTR,
    lpsz_entry: LPCWSTR,
    lpsz_default: LPCWSTR,
    ret_buffer: LPWSTR,
    cb_ret_buffer: i32,
    lpsz_filename: LPCWSTR,
) -> i32 {
    if ret_buffer.is_null() || cb_ret_buffer <= 0 {
        return 0;
    }
    let sec = (!lpsz_section.is_null()).then(|| read_wide_z(lpsz_section, 1024));
    let entry = (!lpsz_entry.is_null()).then(|| read_wide_z(lpsz_entry, 1024));
    let def = if lpsz_default.is_null() {
        String::new()
    } else {
        read_wide_z(lpsz_default, 4096)
    };
    let file = if lpsz_filename.is_null() {
        "ODBC.INI".to_string()
    } else {
        read_wide_z(lpsz_filename, 4096)
    };
    match query_private_profile(sec.as_deref(), entry.as_deref(), &def, &file) {
        Ok(list) => {
            let mut out_len = 0u16;
            write_multistring_w(
                &list,
                ret_buffer,
                cb_ret_buffer.min(u16::MAX as i32) as u16,
                &mut out_len,
            );
            (out_len as i32).saturating_sub(1)
        }
        Err(val) => {
            let units: Vec<u16> = val.encode_utf16().collect();
            let cap = cb_ret_buffer as usize;
            let n = units.len().min(cap - 1);
            for (i, &u) in units[..n].iter().enumerate() {
                std::ptr::write_unaligned(ret_buffer.add(i), u);
            }
            std::ptr::write_unaligned(ret_buffer.add(n), 0u16);
            n as i32
        }
    }
}

pub unsafe extern "win64" fn SQLWriteDSNToIniW(lpsz_dsn: LPCWSTR, lpsz_driver: LPCWSTR) -> BOOL {
    let mut st = config_state().lock().unwrap_or_else(|e| e.into_inner());
    st.clear_errors();
    if lpsz_dsn.is_null() || lpsz_driver.is_null() {
        st.push_error(ODBC_ERROR_INVALID_DSN, "Invalid DSN or driver");
        return FALSE;
    }
    let dsn = read_wide_z(lpsz_dsn, 256);
    let driver = read_wide_z(lpsz_driver, 256);
    if !is_valid_dsn_str(&dsn) {
        st.push_error(ODBC_ERROR_INVALID_DSN, "Invalid DSN name");
        return FALSE;
    }
    let odbc = st.ini.entry("ODBC.INI".to_string()).or_default();
    odbc.entry("ODBC Data Sources".to_string())
        .or_default()
        .insert(dsn.clone(), driver.clone());
    odbc.entry(dsn)
        .or_default()
        .insert("Driver".to_string(), driver);
    TRUE
}

pub unsafe extern "win64" fn SQLWriteDSNToIni(lpsz_dsn: LPCSTR, lpsz_driver: LPCSTR) -> BOOL {
    if lpsz_dsn.is_null() || lpsz_driver.is_null() {
        let mut st = config_state().lock().unwrap_or_else(|e| e.into_inner());
        st.clear_errors();
        st.push_error(ODBC_ERROR_INVALID_DSN, "Invalid DSN or driver");
        return FALSE;
    }
    let wd = to_wide_z(&read_ansi_z(lpsz_dsn, 256));
    let wdrv = to_wide_z(&read_ansi_z(lpsz_driver, 256));
    SQLWriteDSNToIniW(wd.as_ptr(), wdrv.as_ptr())
}

pub unsafe extern "win64" fn SQLRemoveDSNFromIniW(lpsz_dsn: LPCWSTR) -> BOOL {
    let mut st = config_state().lock().unwrap_or_else(|e| e.into_inner());
    st.clear_errors();
    if lpsz_dsn.is_null() {
        st.push_error(ODBC_ERROR_INVALID_DSN, "NULL DSN");
        return FALSE;
    }
    let dsn = read_wide_z(lpsz_dsn, 256);
    if !is_valid_dsn_str(&dsn) {
        st.push_error(ODBC_ERROR_INVALID_DSN, "Invalid DSN");
        return FALSE;
    }
    if let Some(odbc) = st.ini.get_mut("ODBC.INI") {
        if let Some(dsns) = odbc.get_mut("ODBC Data Sources") {
            dsns.remove(&dsn);
        }
        odbc.remove(&dsn);
    }
    TRUE
}

pub unsafe extern "win64" fn SQLRemoveDSNFromIni(lpsz_dsn: LPCSTR) -> BOOL {
    if lpsz_dsn.is_null() {
        return FALSE;
    }
    let wd = to_wide_z(&read_ansi_z(lpsz_dsn, 256));
    SQLRemoveDSNFromIniW(wd.as_ptr())
}

pub unsafe extern "win64" fn SQLRemoveDefaultDataSource() -> BOOL {
    let w = to_wide_z("Default");
    SQLRemoveDSNFromIniW(w.as_ptr())
}

pub unsafe extern "win64" fn SQLConfigDataSourceW(
    _hwnd_parent: HWND,
    f_request: u16,
    lpsz_driver: LPCWSTR,
    lpsz_attributes: LPCWSTR,
) -> BOOL {
    let mut st = config_state().lock().unwrap_or_else(|e| e.into_inner());
    st.clear_errors();
    if lpsz_driver.is_null() {
        st.push_error(ODBC_ERROR_INVALID_STR, "NULL driver");
        return FALSE;
    }
    let driver = read_wide_z(lpsz_driver, 256);
    let kvs = parse_double_nul_w(lpsz_attributes);
    let dsn = kvs
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("DSN"))
        .map(|(_, v)| v.clone());
    match f_request {
        ODBC_ADD_DSN | ODBC_ADD_SYS_DSN | ODBC_CONFIG_DSN | ODBC_CONFIG_SYS_DSN => {
            let Some(dsn_name) = dsn else {
                st.push_error(ODBC_ERROR_INVALID_DSN, "Missing DSN attribute");
                return FALSE;
            };
            if !is_valid_dsn_str(&dsn_name) {
                st.push_error(ODBC_ERROR_INVALID_DSN, "Invalid DSN name");
                return FALSE;
            }
            let odbc = st.ini.entry("ODBC.INI".to_string()).or_default();
            odbc.entry("ODBC Data Sources".to_string())
                .or_default()
                .insert(dsn_name.clone(), driver.clone());
            let sec = odbc.entry(dsn_name).or_default();
            sec.insert("Driver".to_string(), driver);
            for (k, v) in kvs {
                if !k.eq_ignore_ascii_case("DSN") {
                    sec.insert(k, v);
                }
            }
            TRUE
        }
        ODBC_REMOVE_DSN | ODBC_REMOVE_SYS_DSN => {
            let Some(dsn_name) = dsn else {
                st.push_error(ODBC_ERROR_INVALID_DSN, "Missing DSN attribute");
                return FALSE;
            };
            if let Some(odbc) = st.ini.get_mut("ODBC.INI") {
                if let Some(dsns) = odbc.get_mut("ODBC Data Sources") {
                    dsns.remove(&dsn_name);
                }
                odbc.remove(&dsn_name);
            }
            TRUE
        }
        ODBC_REMOVE_DEFAULT_DSN => {
            if let Some(odbc) = st.ini.get_mut("ODBC.INI") {
                odbc.remove("Default");
            }
            TRUE
        }
        _ => {
            st.push_error(ODBC_ERROR_INVALID_REQUEST_TYPE, "Invalid request type");
            FALSE
        }
    }
}

pub unsafe extern "win64" fn SQLConfigDataSource(
    hwnd_parent: HWND,
    f_request: u16,
    lpsz_driver: LPCSTR,
    lpsz_attributes: LPCSTR,
) -> BOOL {
    if lpsz_driver.is_null() {
        let mut st = config_state().lock().unwrap_or_else(|e| e.into_inner());
        st.clear_errors();
        st.push_error(ODBC_ERROR_INVALID_STR, "NULL driver");
        return FALSE;
    }
    let wdrv = to_wide_z(&read_ansi_z(lpsz_driver, 256));
    let kvs = parse_double_nul_a(lpsz_attributes);
    let mut wattr = Vec::<u16>::new();
    for (k, v) in kvs {
        wattr.extend(format!("{k}={v}").encode_utf16());
        wattr.push(0);
    }
    wattr.push(0);
    SQLConfigDataSourceW(hwnd_parent, f_request, wdrv.as_ptr(), wattr.as_ptr())
}

pub unsafe extern "win64" fn SQLInstallDriverExW(
    lpsz_driver: LPCWSTR,
    lpsz_path_in: LPCWSTR,
    lpsz_path_out: LPWSTR,
    cb_path_out_max: u16,
    pcb_path_out: *mut u16,
    _f_request: u16,
    lpdw_usage_count: *mut u32,
) -> BOOL {
    let mut st = config_state().lock().unwrap_or_else(|e| e.into_inner());
    st.clear_errors();
    if lpsz_driver.is_null() {
        st.push_error(ODBC_ERROR_INVALID_STR, "NULL driver");
        return FALSE;
    }
    let parts = parse_double_nul_w(lpsz_driver);
    let Some((drv_name, _)) = parts.first() else {
        st.push_error(ODBC_ERROR_INVALID_STR, "Empty driver spec");
        return FALSE;
    };
    let drv_name = drv_name.clone();
    let usage = {
        let cnt = st.driver_usage.entry(drv_name.clone()).or_insert(0);
        *cnt += 1;
        *cnt
    };
    let inst = st.ini.entry("ODBCINST.INI".to_string()).or_default();
    inst.entry("ODBC Drivers".to_string())
        .or_default()
        .insert(drv_name.clone(), "Installed".to_string());
    let sec = inst.entry(drv_name).or_default();
    for (k, v) in parts.iter().skip(1) {
        sec.insert(k.clone(), v.clone());
    }
    drop(st);

    let out_dir = if lpsz_path_in.is_null() {
        "C:\\Windows\\System32".to_string()
    } else {
        read_wide_z(lpsz_path_in, 4096)
    };
    let units: Vec<u16> = out_dir.encode_utf16().collect();
    if !pcb_path_out.is_null() {
        std::ptr::write_unaligned(pcb_path_out, units.len().min(u16::MAX as usize) as u16);
    }
    if !lpsz_path_out.is_null() && cb_path_out_max > 0 {
        let n = units.len().min(cb_path_out_max as usize - 1);
        for (i, &u) in units[..n].iter().enumerate() {
            std::ptr::write_unaligned(lpsz_path_out.add(i), u);
        }
        std::ptr::write_unaligned(lpsz_path_out.add(n), 0u16);
    }
    if !lpdw_usage_count.is_null() {
        std::ptr::write_unaligned(lpdw_usage_count, usage);
    }
    TRUE
}

pub unsafe extern "win64" fn SQLInstallDriverEx(
    lpsz_driver: LPCSTR,
    lpsz_path_in: LPCSTR,
    lpsz_path_out: LPSTR,
    cb_path_out_max: u16,
    pcb_path_out: *mut u16,
    f_request: u16,
    lpdw_usage_count: *mut u32,
) -> BOOL {
    if lpsz_driver.is_null() {
        return FALSE;
    }
    let parts = parse_double_nul_a(lpsz_driver);
    let mut wdrv = Vec::<u16>::new();
    for (idx, (k, v)) in parts.iter().enumerate() {
        if idx == 0 && v.is_empty() {
            wdrv.extend(k.encode_utf16());
        } else {
            wdrv.extend(format!("{k}={v}").encode_utf16());
        }
        wdrv.push(0);
    }
    wdrv.push(0);
    let wpin = (!lpsz_path_in.is_null()).then(|| to_wide_z(&read_ansi_z(lpsz_path_in, 4096)));
    let mut wpout = vec![0u16; cb_path_out_max.max(1) as usize];
    let ok = SQLInstallDriverExW(
        wdrv.as_ptr(),
        wpin.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()),
        wpout.as_mut_ptr(),
        cb_path_out_max,
        pcb_path_out,
        f_request,
        lpdw_usage_count,
    );
    if ok != 0 && !lpsz_path_out.is_null() && cb_path_out_max > 0 {
        let s = read_wide_z(wpout.as_ptr(), wpout.len());
        crate::strings::write_ansi_z(lpsz_path_out, cb_path_out_max as usize, &s);
    }
    ok
}

pub unsafe extern "win64" fn SQLInstallDriverW(
    _lpsz_inf_file: LPCWSTR,
    lpsz_driver: LPCWSTR,
    lpsz_path: LPWSTR,
    cb_path_max: u16,
    pcb_path_out: *mut u16,
) -> BOOL {
    let mut usage = 0u32;
    SQLInstallDriverExW(
        lpsz_driver,
        std::ptr::null(),
        lpsz_path,
        cb_path_max,
        pcb_path_out,
        ODBC_INSTALL_COMPLETE,
        &mut usage,
    )
}

pub unsafe extern "win64" fn SQLInstallDriver(
    _lpsz_inf_file: LPCSTR,
    lpsz_driver: LPCSTR,
    lpsz_path: LPSTR,
    cb_path_max: u16,
    pcb_path_out: *mut u16,
) -> BOOL {
    let mut usage = 0u32;
    SQLInstallDriverEx(
        lpsz_driver,
        std::ptr::null(),
        lpsz_path,
        cb_path_max,
        pcb_path_out,
        ODBC_INSTALL_COMPLETE,
        &mut usage,
    )
}

pub unsafe extern "win64" fn SQLRemoveDriverW(
    lpsz_driver: LPCWSTR,
    _f_remove_dsn: BOOL,
    lpdw_usage_count: *mut u32,
) -> BOOL {
    let mut st = config_state().lock().unwrap_or_else(|e| e.into_inner());
    st.clear_errors();
    if lpsz_driver.is_null() {
        st.push_error(ODBC_ERROR_INVALID_STR, "NULL driver");
        return FALSE;
    }
    let name = read_wide_z(lpsz_driver, 256);
    let new_count = match st.driver_usage.get_mut(&name) {
        Some(c) => {
            *c = c.saturating_sub(1);
            *c
        }
        None => {
            st.push_error(ODBC_ERROR_COMPONENT_NOT_FOUND, "Driver not found");
            return FALSE;
        }
    };
    if new_count == 0 {
        st.driver_usage.remove(&name);
        if let Some(inst) = st.ini.get_mut("ODBCINST.INI") {
            if let Some(d) = inst.get_mut("ODBC Drivers") {
                d.remove(&name);
            }
            inst.remove(&name);
        }
    }
    if !lpdw_usage_count.is_null() {
        std::ptr::write_unaligned(lpdw_usage_count, new_count);
    }
    TRUE
}

pub unsafe extern "win64" fn SQLRemoveDriver(
    lpsz_driver: LPCSTR,
    f_remove_dsn: BOOL,
    lpdw_usage_count: *mut u32,
) -> BOOL {
    if lpsz_driver.is_null() {
        return FALSE;
    }
    let w = to_wide_z(&read_ansi_z(lpsz_driver, 256));
    SQLRemoveDriverW(w.as_ptr(), f_remove_dsn, lpdw_usage_count)
}

pub unsafe extern "win64" fn SQLInstallDriverManagerW(
    lpsz_path: LPWSTR,
    cb_path_max: u16,
    pcb_path_out: *mut u16,
) -> BOOL {
    let mut st = config_state().lock().unwrap_or_else(|e| e.into_inner());
    st.clear_errors();
    if lpsz_path.is_null() || cb_path_max < 260 {
        st.push_error(ODBC_ERROR_INVALID_BUFF_LEN, "Invalid buffer length");
        return FALSE;
    }
    drop(st);
    let p = "C:\\Windows\\System32";
    let units: Vec<u16> = p.encode_utf16().collect();
    if !pcb_path_out.is_null() {
        std::ptr::write_unaligned(pcb_path_out, units.len() as u16);
    }
    if !lpsz_path.is_null() && cb_path_max > 0 {
        crate::strings::write_wide_z(lpsz_path, cb_path_max as usize, p);
    }
    TRUE
}

pub unsafe extern "win64" fn SQLInstallDriverManager(
    lpsz_path: LPSTR,
    cb_path_max: u16,
    pcb_path_out: *mut u16,
) -> BOOL {
    let mut st = config_state().lock().unwrap_or_else(|e| e.into_inner());
    st.clear_errors();
    if lpsz_path.is_null() || cb_path_max < 260 {
        st.push_error(ODBC_ERROR_INVALID_BUFF_LEN, "Invalid buffer length");
        return FALSE;
    }
    drop(st);
    let p = "C:\\Windows\\System32";
    if !pcb_path_out.is_null() {
        std::ptr::write_unaligned(pcb_path_out, p.len() as u16);
    }
    if !lpsz_path.is_null() && cb_path_max > 0 {
        crate::strings::write_ansi_z(lpsz_path, cb_path_max as usize, p);
    }
    TRUE
}

pub unsafe extern "win64" fn SQLRemoveDriverManager(lpdw_usage_count: *mut u32) -> BOOL {
    if !lpdw_usage_count.is_null() {
        std::ptr::write_unaligned(lpdw_usage_count, 1);
    }
    TRUE
}

pub unsafe extern "win64" fn SQLReadFileDSNW(
    lpsz_file_name: LPCWSTR,
    lpsz_app_name: LPCWSTR,
    lpsz_key_name: LPCWSTR,
    lpsz_string: LPWSTR,
    cb_string: u16,
    pcb_string: *mut u16,
) -> BOOL {
    if lpsz_file_name.is_null() {
        return FALSE;
    }
    let n = SQLGetPrivateProfileStringW(
        lpsz_app_name,
        lpsz_key_name,
        to_wide_z("").as_ptr(),
        lpsz_string,
        cb_string as i32,
        lpsz_file_name,
    );
    if !pcb_string.is_null() {
        std::ptr::write_unaligned(pcb_string, n.max(0).min(u16::MAX as i32) as u16);
    }
    TRUE
}

pub unsafe extern "win64" fn SQLReadFileDSN(
    lpsz_file_name: LPCSTR,
    lpsz_app_name: LPCSTR,
    lpsz_key_name: LPCSTR,
    lpsz_string: LPSTR,
    cb_string: u16,
    pcb_string: *mut u16,
) -> BOOL {
    if lpsz_file_name.is_null() {
        return FALSE;
    }
    let n = SQLGetPrivateProfileString(
        lpsz_app_name,
        lpsz_key_name,
        b"\0".as_ptr(),
        lpsz_string,
        cb_string as i32,
        lpsz_file_name,
    );
    if !pcb_string.is_null() {
        std::ptr::write_unaligned(pcb_string, n.max(0).min(u16::MAX as i32) as u16);
    }
    TRUE
}

pub unsafe extern "win64" fn SQLWriteFileDSNW(
    lpsz_file_name: LPCWSTR,
    lpsz_app_name: LPCWSTR,
    lpsz_key_name: LPCWSTR,
    lpsz_string: LPCWSTR,
) -> BOOL {
    SQLWritePrivateProfileStringW(lpsz_app_name, lpsz_key_name, lpsz_string, lpsz_file_name)
}

pub unsafe extern "win64" fn SQLWriteFileDSN(
    lpsz_file_name: LPCSTR,
    lpsz_app_name: LPCSTR,
    lpsz_key_name: LPCSTR,
    lpsz_string: LPCSTR,
) -> BOOL {
    SQLWritePrivateProfileString(lpsz_app_name, lpsz_key_name, lpsz_string, lpsz_file_name)
}

pub unsafe extern "win64" fn SQLConfigDriverW(
    _hwnd_parent: HWND,
    _f_request: u16,
    _lpsz_driver: LPCWSTR,
    _lpsz_args: LPCWSTR,
    _lpsz_msg: LPWSTR,
    _cb_msg_max: u16,
    pcb_msg_out: *mut u16,
) -> BOOL {
    if !pcb_msg_out.is_null() {
        std::ptr::write_unaligned(pcb_msg_out, 0);
    }
    TRUE
}

pub unsafe extern "win64" fn SQLConfigDriver(
    hwnd_parent: HWND,
    f_request: u16,
    lpsz_driver: LPCSTR,
    lpsz_args: LPCSTR,
    _lpsz_msg: LPSTR,
    cb_msg_max: u16,
    pcb_msg_out: *mut u16,
) -> BOOL {
    let _ = (hwnd_parent, f_request, lpsz_driver, lpsz_args, cb_msg_max);
    if !pcb_msg_out.is_null() {
        std::ptr::write_unaligned(pcb_msg_out, 0);
    }
    TRUE
}

pub unsafe extern "win64" fn SQLInstallTranslatorExW(
    _lpsz_translator: LPCWSTR,
    _lpsz_path_in: LPCWSTR,
    _lpsz_path_out: LPWSTR,
    _cb_path_out_max: u16,
    pcb_path_out: *mut u16,
    _f_request: u16,
    lpdw_usage_count: *mut u32,
) -> BOOL {
    if !pcb_path_out.is_null() {
        std::ptr::write_unaligned(pcb_path_out, 0);
    }
    if !lpdw_usage_count.is_null() {
        std::ptr::write_unaligned(lpdw_usage_count, 1);
    }
    TRUE
}

pub unsafe extern "win64" fn SQLInstallTranslatorEx(
    _lpsz_translator: LPCSTR,
    _lpsz_path_in: LPCSTR,
    _lpsz_path_out: LPSTR,
    _cb_path_out_max: u16,
    pcb_path_out: *mut u16,
    _f_request: u16,
    lpdw_usage_count: *mut u32,
) -> BOOL {
    if !pcb_path_out.is_null() {
        std::ptr::write_unaligned(pcb_path_out, 0);
    }
    if !lpdw_usage_count.is_null() {
        std::ptr::write_unaligned(lpdw_usage_count, 1);
    }
    TRUE
}

pub unsafe extern "win64" fn SQLInstallTranslatorW(
    _lpsz_inf_file: LPCWSTR,
    lpsz_translator: LPCWSTR,
    lpsz_path_in: LPCWSTR,
    lpsz_path_out: LPWSTR,
    cb_path_out_max: u16,
    pcb_path_out: *mut u16,
    f_request: u16,
    lpdw_usage_count: *mut u32,
) -> BOOL {
    SQLInstallTranslatorExW(
        lpsz_translator,
        lpsz_path_in,
        lpsz_path_out,
        cb_path_out_max,
        pcb_path_out,
        f_request,
        lpdw_usage_count,
    )
}

pub unsafe extern "win64" fn SQLInstallTranslator(
    _lpsz_inf_file: LPCSTR,
    lpsz_translator: LPCSTR,
    lpsz_path_in: LPCSTR,
    lpsz_path_out: LPSTR,
    cb_path_out_max: u16,
    pcb_path_out: *mut u16,
    f_request: u16,
    lpdw_usage_count: *mut u32,
) -> BOOL {
    SQLInstallTranslatorEx(
        lpsz_translator,
        lpsz_path_in,
        lpsz_path_out,
        cb_path_out_max,
        pcb_path_out,
        f_request,
        lpdw_usage_count,
    )
}

pub unsafe extern "win64" fn SQLRemoveTranslatorW(
    _lpsz_translator: LPCWSTR,
    lpdw_usage_count: *mut u32,
) -> BOOL {
    if !lpdw_usage_count.is_null() {
        std::ptr::write_unaligned(lpdw_usage_count, 0);
    }
    TRUE
}

pub unsafe extern "win64" fn SQLRemoveTranslator(
    _lpsz_translator: LPCSTR,
    lpdw_usage_count: *mut u32,
) -> BOOL {
    if !lpdw_usage_count.is_null() {
        std::ptr::write_unaligned(lpdw_usage_count, 0);
    }
    TRUE
}

pub unsafe extern "win64" fn SQLGetTranslatorW(
    _hwnd_parent: HWND,
    _lpsz_name: LPWSTR,
    _cb_name_max: u16,
    _pcb_name_out: *mut u16,
    _lpsz_path: LPWSTR,
    _cb_path_max: u16,
    _pcb_path_out: *mut u16,
    _pv_option: *mut u32,
) -> BOOL {
    FALSE
}

pub unsafe extern "win64" fn SQLGetTranslator(
    _hwnd_parent: HWND,
    _lpsz_name: LPSTR,
    _cb_name_max: u16,
    _pcb_name_out: *mut u16,
    _lpsz_path: LPSTR,
    _cb_path_max: u16,
    _pcb_path_out: *mut u16,
    _pv_option: *mut u32,
) -> BOOL {
    FALSE
}

pub unsafe extern "win64" fn SQLInstallODBCW(
    _hwnd_parent: HWND,
    _lpsz_inf_file: LPCWSTR,
    _lpsz_src_path: LPCWSTR,
    _lpsz_drivers: LPCWSTR,
) -> BOOL {
    FALSE
}

pub unsafe extern "win64" fn SQLInstallODBC(
    _hwnd_parent: HWND,
    _lpsz_inf_file: LPCSTR,
    _lpsz_src_path: LPCSTR,
    _lpsz_drivers: LPCSTR,
) -> BOOL {
    FALSE
}

pub unsafe extern "win64" fn SQLManageDataSources(_hwnd_parent: HWND) -> BOOL {
    FALSE
}

pub unsafe extern "win64" fn SQLCreateDataSourceW(_hwnd: HWND, _lpsz_ds: LPCWSTR) -> BOOL {
    FALSE
}

pub unsafe extern "win64" fn SQLCreateDataSource(_hwnd: HWND, _lpsz_ds: LPCSTR) -> BOOL {
    FALSE
}

fn dsn_type_mask(kind: u32) -> Option<u8> {
    const USER: u8 = 0x1;
    const SYSTEM: u8 = 0x2;
    const FILE: u8 = 0x4;
    match kind {
        EV_CREATE_ANY_DSN => Some(USER | SYSTEM | FILE),
        EV_CREATE_MACHINE_DSN => Some(USER | SYSTEM),
        EV_CREATE_USER_DSN => Some(USER),
        EV_CREATE_SYSTEM_DSN => Some(SYSTEM),
        EV_CREATE_FILE_DSN => Some(FILE),
        _ => None,
    }
}

fn resolve_create_dsn_kind(dsn_type: u32, restrict_type: u32, config_mode: u16) -> Option<u32> {
    const USER: u8 = 0x1;
    const SYSTEM: u8 = 0x2;
    const FILE: u8 = 0x4;
    let compat = dsn_type_mask(dsn_type)? & dsn_type_mask(restrict_type)?;
    if compat == 0 {
        return None;
    }
    if compat == FILE {
        Some(EV_CREATE_FILE_DSN)
    } else if compat == SYSTEM {
        Some(EV_CREATE_SYSTEM_DSN)
    } else if compat == USER {
        Some(EV_CREATE_USER_DSN)
    } else if config_mode == ODBC_SYSTEM_DSN && (compat & SYSTEM) != 0 {
        Some(EV_CREATE_SYSTEM_DSN)
    } else {
        Some(EV_CREATE_USER_DSN)
    }
}

fn is_valid_file_dsn_name(name: &str) -> bool {
    if name.is_empty() || name.ends_with('\\') || name.ends_with('/') {
        return false;
    }
    !name
        .chars()
        .any(|c| c.is_control() || matches!(c, '*' | '?' | '<' | '>' | '|' | '"'))
}

fn is_windows_rooted(path: &str) -> bool {
    let bytes = path.as_bytes();
    (bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && matches!(bytes[2], b'\\' | b'/'))
        || path.starts_with("\\\\")
        || path.starts_with('/')
}

fn probe_sqlite_memory_connection() -> bool {
    unsafe {
        let mut db: *mut c_void = std::ptr::null_mut();
        let rc = crate::misc::winsqlite3::sqlite3_open(c":memory:".as_ptr(), &mut db);
        let ok = rc == crate::misc::winsqlite3::SQLITE_OK && !db.is_null();
        if !db.is_null() {
            crate::misc::winsqlite3::sqlite3_close(db);
        }
        ok
    }
}

// Microsoft Learn SQLCreateDataSourceExW (ordinal #230): local SQLite machine and file DSNs.
pub unsafe extern "win64" fn SQLCreateDataSourceExW(
    p_create_ds_info_w: *mut ODBC_CREATE_DATASOURCE_INFOW,
) -> BOOL {
    let mut st = config_state().lock().unwrap_or_else(|e| e.into_inner());
    st.clear_errors();
    if p_create_ds_info_w.is_null() {
        st.push_error(ODBC_ERROR_INVALID_PARAM_SEQUENCE, "NULL creation info pointer");
        return FALSE;
    }
    let mut info = std::ptr::read_unaligned(p_create_ds_info_w);
    if info.dwSize != std::mem::size_of::<ODBC_CREATE_DATASOURCE_INFOW>() as u32 {
        st.push_error(ODBC_ERROR_INVALID_BUFF_LEN, "Invalid ODBC_CREATE_DATASOURCE_INFOW size");
        return FALSE;
    }
    if (info.dwCIFlags & !(DSNC_ATTEMPT_CONN | DSNC_DRIVER_ONLY)) != 0 {
        st.push_error(ODBC_ERROR_INVALID_PARAM_SEQUENCE, "Invalid creation flags");
        return FALSE;
    }
    let Some(resolved_kind) =
        resolve_create_dsn_kind(info.DSNType, info.DSNRestrictType, st.config_mode)
    else {
        st.push_error(
            ODBC_ERROR_INVALID_PARAM_SEQUENCE,
            "Invalid or incompatible DSN type and restriction",
        );
        return FALSE;
    };

    let name_end = info
        .szDSNName
        .iter()
        .position(|&u| u == 0)
        .unwrap_or(info.szDSNName.len());
    let raw_name = String::from_utf16_lossy(&info.szDSNName[..name_end])
        .trim()
        .to_string();
    if raw_name.is_empty() {
        st.push_error(ODBC_ERROR_INVALID_DSN, "Missing DSN name");
        return FALSE;
    }

    let sqlite_installed = st
        .ini
        .get("ODBCINST.INI")
        .and_then(|i| i.get("ODBC Drivers"))
        .and_then(|d| {
            d.iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(BUILTIN_SQLITE_DRIVER))
                .map(|(_, v)| v.eq_ignore_ascii_case("Installed"))
        })
        .unwrap_or(false);
    if !sqlite_installed {
        st.push_error(
            ODBC_ERROR_COMPONENT_NOT_FOUND,
            "SQLite3 ODBC Driver is not installed",
        );
        return FALSE;
    }

    let attempt_conn = (info.dwCIFlags & DSNC_ATTEMPT_CONN) != 0;
    let driver_only = (info.dwCIFlags & DSNC_DRIVER_ONLY) != 0;

    if resolved_kind == EV_CREATE_FILE_DSN {
        if !is_valid_file_dsn_name(&raw_name) {
            st.push_error(ODBC_ERROR_INVALID_PATH, "Invalid File DSN path");
            return FALSE;
        }
        let with_ext = if raw_name.to_ascii_lowercase().ends_with(".dsn") {
            raw_name
        } else {
            format!("{raw_name}.dsn")
        };
        let parent = if info.szParentDir.is_null() {
            String::new()
        } else {
            read_wide_z(info.szParentDir, 4096).trim().to_string()
        };
        if !parent.is_empty()
            && parent
                .chars()
                .any(|c| c.is_control() || matches!(c, '*' | '?' | '<' | '>' | '|' | '"'))
        {
            st.push_error(ODBC_ERROR_INVALID_PATH, "Invalid File DSN parent directory");
            return FALSE;
        }
        let full_path = if !parent.is_empty() && !is_windows_rooted(&with_ext) {
            let base = parent.trim_end_matches(['\\', '/']);
            format!("{base}\\{with_ext}")
        } else {
            with_ext
        };
        let wide_units: Vec<u16> = full_path.encode_utf16().collect();
        if wide_units.len() >= ODBC_MAX_PATH_DSN {
            st.push_error(ODBC_ERROR_INVALID_PATH, "File DSN path exceeds _MAX_PATH");
            return FALSE;
        }
        drop(st);
        if attempt_conn && !probe_sqlite_memory_connection() {
            let mut st = config_state().lock().unwrap_or_else(|e| e.into_inner());
            st.push_error(ODBC_ERROR_CREATE_DSN_FAILED, "SQLite connection test failed");
            return FALSE;
        }
        let mut st = config_state().lock().unwrap_or_else(|e| e.into_inner());
        let file_key = norm_ini_name(&full_path);
        st.write_profile(
            file_key.clone(),
            "ODBC".to_string(),
            Some("DRIVER".to_string()),
            Some(BUILTIN_SQLITE_DRIVER.to_string()),
        );
        if !driver_only {
            let has_db = st
                .ini
                .get(&file_key)
                .and_then(|f| f.iter().find(|(k, _)| k.eq_ignore_ascii_case("ODBC")))
                .map(|(_, s)| {
                    s.keys()
                        .any(|k| k.eq_ignore_ascii_case("Database") || k.eq_ignore_ascii_case("DBQ"))
                })
                .unwrap_or(false);
            if !has_db {
                st.write_profile(
                    file_key,
                    "ODBC".to_string(),
                    Some("Database".to_string()),
                    Some(":memory:".to_string()),
                );
            }
        }
        drop(st);
        info.DSNType = EV_CREATE_FILE_DSN;
        info.szDSNName.fill(0);
        info.szDSNName[..wide_units.len()].copy_from_slice(&wide_units);
        std::ptr::write_unaligned(p_create_ds_info_w, info);
        return TRUE;
    }

    if !is_valid_dsn_str(&raw_name) {
        st.push_error(ODBC_ERROR_INVALID_DSN, "Invalid DSN name");
        return FALSE;
    }
    drop(st);
    if attempt_conn && !probe_sqlite_memory_connection() {
        let mut st = config_state().lock().unwrap_or_else(|e| e.into_inner());
        st.push_error(ODBC_ERROR_CREATE_DSN_FAILED, "SQLite connection test failed");
        return FALSE;
    }
    let mut st = config_state().lock().unwrap_or_else(|e| e.into_inner());
    st.write_profile(
        "ODBC.INI".to_string(),
        "ODBC Data Sources".to_string(),
        Some(raw_name.clone()),
        Some(BUILTIN_SQLITE_DRIVER.to_string()),
    );
    st.write_profile(
        "ODBC.INI".to_string(),
        raw_name.clone(),
        Some("Driver".to_string()),
        Some(BUILTIN_SQLITE_DRIVER.to_string()),
    );
    if !driver_only {
        let has_db = st
            .ini
            .get("ODBC.INI")
            .and_then(|f| f.iter().find(|(k, _)| k.eq_ignore_ascii_case(&raw_name)))
            .map(|(_, s)| {
                s.keys()
                    .any(|k| k.eq_ignore_ascii_case("Database") || k.eq_ignore_ascii_case("DBQ"))
            })
            .unwrap_or(false);
        if !has_db {
            st.write_profile(
                "ODBC.INI".to_string(),
                raw_name,
                Some("Database".to_string()),
                Some(":memory:".to_string()),
            );
        }
    }
    drop(st);
    info.DSNType = resolved_kind;
    std::ptr::write_unaligned(p_create_ds_info_w, info);
    TRUE
}

pub unsafe extern "win64" fn ODBCCPlApplet(
    _hwnd: HWND,
    _msg: u32,
    _lparam1: isize,
    _lparam2: *mut c_void,
) -> isize {
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn odbc32_try_wait_ordinals_and_shared_installer_profile() {
        use crate::misc::odbc32::{ODBCGetTryWaitValue, ODBCSetTryWaitValue};

        type GetWait = unsafe extern "win64" fn() -> u32;
        type SetWait = unsafe extern "win64" fn(u32) -> BOOL;
        let getter: GetWait = ODBCGetTryWaitValue;
        let setter: SetWait = ODBCSetTryWaitValue;
        for (slot, name, handler) in [
            (84, "ODBCGetTryWaitValue", getter as *const ()),
            (86, "ODBCSetTryWaitValue", setter as *const ()),
        ] {
            assert_eq!(crate::lookup_ordinal("odbc32.dll", slot), Some(handler));
            assert_eq!(crate::lookup("odbc32.dll", name), Some(handler));
        }
        assert_eq!(crate::lookup("odbc32.dll", "ODBSetTryWaitValue"), Some(setter as *const ()));

        // The runtime tests share one installer profile. Preserve any values
        // and their original spelling even when a check below panics.
        struct Restore(OdbcConfigState);
        impl Drop for Restore {
            fn drop(&mut self) {
                let mut st = config_state().lock().unwrap_or_else(|e| e.into_inner());
                std::mem::swap(&mut *st, &mut self.0);
            }
        }
        let _guard = {
            let mut st = config_state().lock().unwrap_or_else(|e| e.into_inner());
            Restore(std::mem::replace(&mut *st, OdbcConfigState::new()))
        };
        unsafe {
            let get: GetWait = std::mem::transmute(crate::lookup_ordinal("odbc32.dll", 84).unwrap());
            let set: SetWait = std::mem::transmute(crate::lookup_ordinal("odbc32.dll", 86).unwrap());
            let section = b"odbc connection pooling\0".as_ptr();
            let key = b"retry wait\0".as_ptr();
            let ini = b"odbcinst.ini\0".as_ptr();
            assert_eq!(get(), 120);
            for value in [0, 31, u32::MAX] {
                assert_eq!(set(value), TRUE);
                assert_eq!(get(), value);
                let mut text = [0x7fu8; 12];
                let len = SQLGetPrivateProfileString(
                    section, key, b"?\0".as_ptr(), text.as_mut_ptr(), 12, ini,
                ) as usize;
                assert_eq!(&text[..len], value.to_string().as_bytes());
                assert_eq!(text[len], 0);
                assert_eq!(text[len + 1], 0x7f);
            }
            let wide = |s: &str| s.encode_utf16().chain(Some(0)).collect::<Vec<u16>>();
            assert_eq!(
                SQLWritePrivateProfileStringW(
                    wide("odbc connection POOLING").as_ptr(),
                    wide("RETRY wait").as_ptr(),
                    wide("45").as_ptr(),
                    wide("odbcinst.ini").as_ptr(),
                ),
                TRUE
            );
            assert_eq!(get(), 45);
            for bad in [b"-1\0".as_ptr(), b"4294967296\0".as_ptr(), std::ptr::null()] {
                assert_eq!(SQLWritePrivateProfileString(section, key, bad, ini), TRUE);
                assert_eq!(get(), 120);
            }
        }
    }

    #[test]
    fn odbccp32_drivers_dsn_ini_and_errors() {
        unsafe {
            // Built-in SQLite3 ODBC Driver listed
            let mut buf = [0u8; 256];
            let mut out_len = 0u16;
            assert_eq!(SQLGetInstalledDrivers(buf.as_mut_ptr(), 256, &mut out_len), TRUE);
            let s = String::from_utf8_lossy(&buf[..out_len as usize]);
            assert!(s.contains(BUILTIN_SQLITE_DRIVER));

            // DSN validation
            assert_eq!(SQLValidDSN(b"MyGameDB\0".as_ptr()), TRUE);
            assert_eq!(SQLValidDSN(b"Bad[DSN]\0".as_ptr()), FALSE);
            assert_eq!(SQLValidDSN(b"\0".as_ptr()), FALSE);

            // Private profile string write & read
            assert_eq!(
                SQLWritePrivateProfileString(
                    b"TestDsn\0".as_ptr(),
                    b"Database\0".as_ptr(),
                    b":memory:\0".as_ptr(),
                    b"ODBC.INI\0".as_ptr(),
                ),
                TRUE
            );
            let mut val = [0u8; 64];
            let n = SQLGetPrivateProfileString(
                b"TestDsn\0".as_ptr(),
                b"Database\0".as_ptr(),
                b"default\0".as_ptr(),
                val.as_mut_ptr(),
                64,
                b"ODBC.INI\0".as_ptr(),
            );
            assert_eq!(&val[..n as usize], b":memory:");

            // ConfigDataSource add & remove
            assert_eq!(
                SQLConfigDataSource(
                    std::ptr::null_mut(),
                    ODBC_ADD_DSN,
                    b"SQLite3 ODBC Driver\0".as_ptr(),
                    b"DSN=UnitDsn\0Database=:memory:\0\0".as_ptr(),
                ),
                TRUE
            );
            let props = lookup_dsn_props("UnitDsn").unwrap();
            assert_eq!(props.get("Database").map(String::as_str), Some(":memory:"));
            assert_eq!(SQLRemoveDSNFromIni(b"UnitDsn\0".as_ptr()), TRUE);

            // Installer error queue
            assert_eq!(
                SQLPostInstallerError(ODBC_ERROR_INVALID_DSN, b"bad dsn\0".as_ptr()),
                SQL_SUCCESS
            );
            let mut ecode = 0u32;
            let mut emsg = [0u8; 64];
            let mut elen = 0u16;
            assert_eq!(
                SQLInstallerError(1, &mut ecode, emsg.as_mut_ptr(), 64, &mut elen),
                SQL_SUCCESS
            );
            assert_eq!(ecode, ODBC_ERROR_INVALID_DSN);
            assert_eq!(&emsg[..elen as usize], b"bad dsn");
            assert_eq!(
                SQLInstallerError(2, &mut ecode, emsg.as_mut_ptr(), 64, &mut elen),
                SQL_NO_DATA
            );

            // Config mode roundtrip
            let mut mode = 0u16;
            assert_eq!(SQLSetConfigMode(ODBC_USER_DSN), TRUE);
            assert_eq!(SQLGetConfigMode(&mut mode), TRUE);
            assert_eq!(mode, ODBC_USER_DSN);
            assert_eq!(SQLSetConfigMode(ODBC_BOTH_DSN), TRUE);
        }
    }

    #[test]
    fn installer_diagnostics_and_bounded_driver_lists() {
        use std::ptr::null_mut;
        unsafe {
            let mut bytes = [0xa5u8; 24];
            let mut len = 0xcafe;
            assert_eq!(SQLGetInstalledDrivers(null_mut(), 10, &mut len), FALSE);
            assert_eq!(len, 0xcafe);
            let code = bytes.as_mut_ptr().add(1).cast::<u32>();
            assert_eq!(SQLInstallerError(0, code, null_mut(), 0, &mut len), SQL_ERROR);
            assert_eq!(len, 0xcafe);
            assert_eq!(SQLInstallerErrorW(1, code, null_mut(), 0, &mut len), SQL_SUCCESS_WITH_INFO);
            assert_eq!(code.read_unaligned(), ODBC_ERROR_INVALID_BUFF_LEN);
            assert_eq!(len as usize, "Invalid buffer length".len());
            let out = bytes.as_mut_ptr().add(1).cast::<u16>();
            assert_eq!(SQLInstallerErrorW(2, null_mut(), out, 2, &mut len), SQL_NO_DATA);
            assert_eq!((len, out.read_unaligned()), (0, 0));
            assert_eq!(SQLGetInstalledDriversW(out, 10, &mut len), TRUE);
            assert_eq!(len, 10);
            assert_ne!(out.add(7).read_unaligned(), 0);
            assert_eq!((out.add(8).read_unaligned(), out.add(9).read_unaligned()), (0, 0));
            assert_eq!((bytes[0], bytes[21]), (0xa5, 0xa5));
            assert_eq!(SQLGetInstalledDrivers(bytes.as_mut_ptr(), 10, &mut len), TRUE);
            assert_eq!(len, 10);
            assert_eq!(&bytes[8..10], &[0, 0]);
            assert_eq!(SQLInstallDriverManager(bytes.as_mut_ptr(), 20, &mut len), FALSE);
            assert_eq!(len, 10);
            assert_eq!(SQLInstallerError(1, code, null_mut(), 0, null_mut()), SQL_SUCCESS_WITH_INFO);
            assert_eq!(code.read_unaligned(), ODBC_ERROR_INVALID_BUFF_LEN);

            let dsn = "界".repeat(32);
            assert_eq!(SQLValidDSNW(to_wide_z(&dsn).as_ptr()), TRUE);
            assert_eq!(SQLValidDSNW(to_wide_z(&(dsn + "x")).as_ptr()), FALSE);
            assert_eq!(SQLInstallerError(1, null_mut(), null_mut(), 0, null_mut()), SQL_NO_DATA);
            for _ in 0..MAX_INSTALLER_ERRORS {
                assert_eq!(SQLPostInstallerError(ODBC_ERROR_INVALID_DSN, b"bad\0".as_ptr()), SQL_SUCCESS);
            }
            assert_eq!(SQLPostInstallerError(ODBC_ERROR_INVALID_DSN, b"overflow\0".as_ptr()), SQL_SUCCESS_WITH_INFO);
            assert_eq!(SQLGetConfigMode(null_mut()), TRUE);
        }
    }

    #[test]
    fn exports_present_in_odbccp32_table() {
        for sym in [
            "SQLInstallerError",
            "SQLInstallerErrorW",
            "SQLPostInstallerError",
            "SQLGetInstalledDrivers",
            "SQLGetInstalledDriversW",
            "SQLGetPrivateProfileString",
            "SQLGetPrivateProfileStringW",
            "SQLWritePrivateProfileString",
            "SQLWritePrivateProfileStringW",
            "SQLWriteDSNToIni",
            "SQLRemoveDSNFromIni",
            "SQLConfigDataSource",
            "SQLValidDSN",
            "SQLGetConfigMode",
            "SQLSetConfigMode",
            "SQLCreateDataSourceExW",
        ] {
            assert!(
                crate::lookup("odbccp32.dll", sym).is_some(),
                "missing odbccp32.dll!{sym}"
            );
        }
    }

    #[test]
    fn create_data_source_ex_w_machine_file_and_blocked_stubs() {
        struct Restore(OdbcConfigState);
        impl Drop for Restore {
            fn drop(&mut self) {
                let mut st = config_state().lock().unwrap_or_else(|e| e.into_inner());
                std::mem::swap(&mut *st, &mut self.0);
            }
        }
        let _guard = {
            let mut st = config_state().lock().unwrap_or_else(|e| e.into_inner());
            Restore(std::mem::replace(&mut *st, OdbcConfigState::new()))
        };

        let ptr = crate::lookup("odbccp32.dll", "SQLCreateDataSourceExW").unwrap();
        assert_eq!(
            crate::lookup_ordinal("odbccp32.dll", 230),
            Some(ptr),
            "ordinal 230 must bind SQLCreateDataSourceExW"
        );
        assert_eq!(ptr, SQLCreateDataSourceExW as *const ());
        assert!(!crate::is_wine_stub(ptr));

        {
            let (slot, blocked) = (30u16, "SQLCreateDataSourceEx");
            let stub_ptr = crate::lookup("odbccp32.dll", blocked).expect(blocked);
            assert_eq!(crate::lookup_ordinal("odbccp32.dll", slot), Some(stub_ptr));
            assert!(crate::is_wine_stub(stub_ptr), "{blocked} must remain wine stub");
        }

        let make_info = |dsn_type: u32, restrict: u32, flags: u32, name: &str, parent: LPWSTR| {
            let mut info = ODBC_CREATE_DATASOURCE_INFOW {
                dwSize: std::mem::size_of::<ODBC_CREATE_DATASOURCE_INFOW>() as u32,
                hwndParent: std::ptr::null_mut(),
                DSNType: dsn_type,
                DSNRestrictType: restrict,
                dwCIFlags: flags,
                szDSNName: [0u16; ODBC_MAX_PATH_DSN],
                szParentDir: parent,
            };
            let units: Vec<u16> = name.encode_utf16().collect();
            let n = units.len().min(ODBC_MAX_PATH_DSN - 1);
            info.szDSNName[..n].copy_from_slice(&units[..n]);
            info
        };

        unsafe {
            let mut err_code = 0u32;
            // NULL pointer and bad dwSize
            assert_eq!(SQLCreateDataSourceExW(std::ptr::null_mut()), FALSE);
            assert_eq!(
                SQLInstallerError(1, &mut err_code, std::ptr::null_mut(), 0, std::ptr::null_mut()),
                SQL_SUCCESS_WITH_INFO
            );
            assert_eq!(err_code, ODBC_ERROR_INVALID_PARAM_SEQUENCE);

            let mut bad_size = make_info(
                EV_CREATE_USER_DSN,
                EV_CREATE_ANY_DSN,
                0,
                "BadSizeDsn",
                std::ptr::null_mut(),
            );
            bad_size.dwSize = 128;
            assert_eq!(SQLCreateDataSourceExW(&mut bad_size), FALSE);
            assert_eq!(
                SQLInstallerError(1, &mut err_code, std::ptr::null_mut(), 0, std::ptr::null_mut()),
                SQL_SUCCESS_WITH_INFO
            );
            assert_eq!(err_code, ODBC_ERROR_INVALID_BUFF_LEN);

            // Unknown flag bit & incompatible restriction
            let mut bad_flags = make_info(
                EV_CREATE_USER_DSN,
                EV_CREATE_ANY_DSN,
                0x4,
                "BadFlagsDsn",
                std::ptr::null_mut(),
            );
            assert_eq!(SQLCreateDataSourceExW(&mut bad_flags), FALSE);
            assert_eq!(
                SQLInstallerError(1, &mut err_code, std::ptr::null_mut(), 0, std::ptr::null_mut()),
                SQL_SUCCESS_WITH_INFO
            );
            assert_eq!(err_code, ODBC_ERROR_INVALID_PARAM_SEQUENCE);

            let mut conflict = make_info(
                EV_CREATE_SYSTEM_DSN,
                EV_CREATE_USER_DSN,
                0,
                "ConflictDsn",
                std::ptr::null_mut(),
            );
            assert_eq!(SQLCreateDataSourceExW(&mut conflict), FALSE);

            let mut invalid_name = make_info(
                EV_CREATE_USER_DSN,
                EV_CREATE_ANY_DSN,
                0,
                "Bad[Dsn]",
                std::ptr::null_mut(),
            );
            assert_eq!(SQLCreateDataSourceExW(&mut invalid_name), FALSE);
            assert_eq!(
                SQLInstallerError(1, &mut err_code, std::ptr::null_mut(), 0, std::ptr::null_mut()),
                SQL_SUCCESS_WITH_INFO
            );
            assert_eq!(err_code, ODBC_ERROR_INVALID_DSN);

            // Unaligned struct write for User DSN with DSNC_ATTEMPT_CONN
            let mut raw = vec![0x5Au8; std::mem::size_of::<ODBC_CREATE_DATASOURCE_INFOW>() + 2];
            let unaligned_ptr = raw.as_mut_ptr().add(1).cast::<ODBC_CREATE_DATASOURCE_INFOW>();
            let user_info = make_info(
                EV_CREATE_ANY_DSN,
                EV_CREATE_MACHINE_DSN,
                DSNC_ATTEMPT_CONN,
                "ExUserDsn",
                std::ptr::null_mut(),
            );
            std::ptr::write_unaligned(unaligned_ptr, user_info);
            assert_eq!(SQLCreateDataSourceExW(unaligned_ptr), TRUE);
            assert_eq!(raw[0], 0x5A);
            assert_eq!(*raw.last().unwrap(), 0x5A);
            let out_user = std::ptr::read_unaligned(unaligned_ptr);
            assert_eq!(out_user.DSNType, EV_CREATE_USER_DSN);
            let props = lookup_dsn_props("ExUserDsn").unwrap();
            assert_eq!(props.get("Driver").map(String::as_str), Some(BUILTIN_SQLITE_DRIVER));
            assert_eq!(props.get("Database").map(String::as_str), Some(":memory:"));

            // System DSN mode with DSNC_DRIVER_ONLY
            assert_eq!(SQLSetConfigMode(ODBC_SYSTEM_DSN), TRUE);
            let mut sys_info = make_info(
                EV_CREATE_ANY_DSN,
                EV_CREATE_MACHINE_DSN,
                DSNC_DRIVER_ONLY,
                "ExSysDsn",
                std::ptr::null_mut(),
            );
            assert_eq!(SQLCreateDataSourceExW(&mut sys_info), TRUE);
            assert_eq!(sys_info.DSNType, EV_CREATE_SYSTEM_DSN);
            let sys_props = lookup_dsn_props("ExSysDsn").unwrap();
            assert_eq!(sys_props.get("Driver").map(String::as_str), Some(BUILTIN_SQLITE_DRIVER));
            assert!(!sys_props.contains_key("Database"));
            assert_eq!(SQLSetConfigMode(ODBC_BOTH_DSN), TRUE);

            // File DSN with parent directory qualification and SQLReadFileDSNW roundtrip
            let mut parent = to_wide_z("C:\\OdbcFiles\\");
            let mut file_info = make_info(
                EV_CREATE_FILE_DSN,
                EV_CREATE_ANY_DSN,
                DSNC_ATTEMPT_CONN,
                "local_sqlite",
                parent.as_mut_ptr(),
            );
            assert_eq!(SQLCreateDataSourceExW(&mut file_info), TRUE);
            assert_eq!(file_info.DSNType, EV_CREATE_FILE_DSN);
            let qualified = read_wide_z(file_info.szDSNName.as_ptr(), ODBC_MAX_PATH_DSN);
            assert_eq!(qualified, "C:\\OdbcFiles\\local_sqlite.dsn");
            let fprops = lookup_file_dsn_props(&qualified).unwrap();
            assert_eq!(fprops.get("DRIVER").map(String::as_str), Some(BUILTIN_SQLITE_DRIVER));
            assert_eq!(fprops.get("Database").map(String::as_str), Some(":memory:"));

            let mut out_drv = [0u16; 64];
            let mut out_len = 0u16;
            assert_eq!(
                SQLReadFileDSNW(
                    file_info.szDSNName.as_ptr(),
                    to_wide_z("ODBC").as_ptr(),
                    to_wide_z("DRIVER").as_ptr(),
                    out_drv.as_mut_ptr(),
                    64,
                    &mut out_len,
                ),
                TRUE
            );
            assert_eq!(read_wide_z(out_drv.as_ptr(), 64), BUILTIN_SQLITE_DRIVER);

            // Invalid file DSN character -> ODBC_ERROR_INVALID_PATH
            let mut bad_file = make_info(
                EV_CREATE_FILE_DSN,
                EV_CREATE_FILE_DSN,
                0,
                "bad*file",
                std::ptr::null_mut(),
            );
            assert_eq!(SQLCreateDataSourceExW(&mut bad_file), FALSE);
            assert_eq!(
                SQLInstallerError(1, &mut err_code, std::ptr::null_mut(), 0, std::ptr::null_mut()),
                SQL_SUCCESS_WITH_INFO
            );
            assert_eq!(err_code, ODBC_ERROR_INVALID_PATH);

            // Missing SQLite driver -> ODBC_ERROR_COMPONENT_NOT_FOUND
            let mut usage = 0u32;
            assert_eq!(SQLRemoveDriverW(to_wide_z(BUILTIN_SQLITE_DRIVER).as_ptr(), FALSE, &mut usage), TRUE);
            let mut missing_drv = make_info(
                EV_CREATE_USER_DSN,
                EV_CREATE_ANY_DSN,
                0,
                "NoDriverDsn",
                std::ptr::null_mut(),
            );
            assert_eq!(SQLCreateDataSourceExW(&mut missing_drv), FALSE);
            assert_eq!(
                SQLInstallerError(1, &mut err_code, std::ptr::null_mut(), 0, std::ptr::null_mut()),
                SQL_SUCCESS_WITH_INFO
            );
            assert_eq!(err_code, ODBC_ERROR_COMPONENT_NOT_FOUND);
        }
    }
}
