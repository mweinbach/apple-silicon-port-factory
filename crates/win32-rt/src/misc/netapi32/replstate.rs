//! Process-local guest metadata for the LAN Manager Directory Replicator
//! APIs (`NetRepl*`) in `netapi32.dll`.
//!
//! References:
//! - MinGW-w64 public-domain `lmrepl.h` (lines 13-124), `lmcons.h` (`PARMNUM_BASE_INFOLEVEL`),
//!   `lmerr.h` (`NERR_UnknownDevDir`), and `winerror.h` (`ERROR_NOT_LOCKED`).
//! - Windows NT LAN Manager Network Management Replicator API contracts
//!   (`REPL_INFO_{0,1000..1003}`, `REPL_EDIR_INFO_{0,1,2,1000,1001}`,
//!   `REPL_IDIR_INFO_{0,1}`).
//! - Wine 12.0-rc2 `dlls/netapi32/netapi32.spec` (export names).
//!
//! Scope and limits:
//! - All configuration, export/import directory tables, and lock counters live
//!   exclusively in process-local guest memory.
//! - No files are transferred or inspected on the host or virtual filesystem,
//!   no network or remote server operations occur, and no host accounts or
//!   privileged services are accessed.
//! - Import directories always report `REPL_STATE_NEVER_REPLICATED`, a `NULL`
//!   master name, and `rpid1_last_update_time == 0`; successful replication is
//!   never claimed.

use super::*;
use crate::misc::mswsock::storage::{read, string, writable};
use std::mem::{offset_of, size_of};
use std::ptr::null_mut;
use std::time::{SystemTime, UNIX_EPOCH};

// ---------------------------------------------------------------------------
// Constants (lmrepl.h / lmcons.h / lmerr.h / winerror.h)
// ---------------------------------------------------------------------------

const PARMNUM_BASE_INFOLEVEL: DWORD = 1000;

const REPL_ROLE_EXPORT: DWORD = 1;
const REPL_ROLE_IMPORT: DWORD = 2;
const REPL_ROLE_BOTH: DWORD = 3;

const REPL_INTERVAL_INFOLEVEL: DWORD = PARMNUM_BASE_INFOLEVEL;
const REPL_PULSE_INFOLEVEL: DWORD = PARMNUM_BASE_INFOLEVEL + 1;
const REPL_GUARDTIME_INFOLEVEL: DWORD = PARMNUM_BASE_INFOLEVEL + 2;
const REPL_RANDOM_INFOLEVEL: DWORD = PARMNUM_BASE_INFOLEVEL + 3;

const REPL_INTEGRITY_FILE: DWORD = 1;
const REPL_INTEGRITY_TREE: DWORD = 2;

const REPL_EXTENT_FILE: DWORD = 1;
const REPL_EXTENT_TREE: DWORD = 2;

const REPL_EXPORT_INTEGRITY_INFOLEVEL: DWORD = PARMNUM_BASE_INFOLEVEL;
const REPL_EXPORT_EXTENT_INFOLEVEL: DWORD = PARMNUM_BASE_INFOLEVEL + 1;

const REPL_UNLOCK_NOFORCE: DWORD = 0;
const REPL_UNLOCK_FORCE: DWORD = 1;

const REPL_STATE_NEVER_REPLICATED: DWORD = 3;

const NERR_UNKNOWN_DEV_DIR: DWORD = NERR_BASE + 16;
const ERROR_NOT_LOCKED: DWORD = 158;

// 1-based member parameter indices for parm_err reporting.
const REPL_ROLE_PARMNUM: DWORD = 1;
const REPL_EXPORTPATH_PARMNUM: DWORD = 2;
const REPL_EXPORTLIST_PARMNUM: DWORD = 3;
const REPL_IMPORTPATH_PARMNUM: DWORD = 4;
const REPL_IMPORTLIST_PARMNUM: DWORD = 5;
const REPL_LOGONUSERNAME_PARMNUM: DWORD = 6;
const REPL_INTERVAL_PARMNUM: DWORD = 7;
const REPL_PULSE_PARMNUM: DWORD = 8;
const REPL_GUARDTIME_PARMNUM: DWORD = 9;
const REPL_RANDOM_PARMNUM: DWORD = 10;

const REPL_EDIR_DIRNAME_PARMNUM: DWORD = 1;
const REPL_EDIR_INTEGRITY_PARMNUM: DWORD = 2;
const REPL_EDIR_EXTENT_PARMNUM: DWORD = 3;

const REPL_IDIR_DIRNAME_PARMNUM: DWORD = 1;

const MAX_REPL_PATH: usize = 260;
const MAX_REPL_DIRNAME: usize = 255;
const MAX_REPL_LIST_LEN: usize = 4096;
const MAX_REPL_USERNAME: usize = 256;

const DEFAULT_EXPORT_PATH: &str = r"C:\Windows\System32\Repl\Export";
const DEFAULT_IMPORT_PATH: &str = r"C:\Windows\System32\Repl\Import";

// ---------------------------------------------------------------------------
// Exact Win64 (LLP64) struct layouts (lmrepl.h)
// ---------------------------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ReplInfo0 {
    pub rp0_role: DWORD,
    pub rp0_exportpath: LPWSTR,
    pub rp0_exportlist: LPWSTR,
    pub rp0_importpath: LPWSTR,
    pub rp0_importlist: LPWSTR,
    pub rp0_logonusername: LPWSTR,
    pub rp0_interval: DWORD,
    pub rp0_pulse: DWORD,
    pub rp0_guardtime: DWORD,
    pub rp0_random: DWORD,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ReplInfo1000 {
    pub rp1000_interval: DWORD,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ReplInfo1001 {
    pub rp1001_pulse: DWORD,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ReplInfo1002 {
    pub rp1002_guardtime: DWORD,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ReplInfo1003 {
    pub rp1003_random: DWORD,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ReplEdirInfo0 {
    pub rped0_dirname: LPWSTR,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ReplEdirInfo1 {
    pub rped1_dirname: LPWSTR,
    pub rped1_integrity: DWORD,
    pub rped1_extent: DWORD,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ReplEdirInfo2 {
    pub rped2_dirname: LPWSTR,
    pub rped2_integrity: DWORD,
    pub rped2_extent: DWORD,
    pub rped2_lockcount: DWORD,
    pub rped2_locktime: DWORD,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ReplEdirInfo1000 {
    pub rped1000_integrity: DWORD,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ReplEdirInfo1001 {
    pub rped1001_extent: DWORD,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ReplIdirInfo0 {
    pub rpid0_dirname: LPWSTR,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ReplIdirInfo1 {
    pub rpid1_dirname: LPWSTR,
    pub rpid1_state: DWORD,
    pub rpid1_mastername: LPWSTR,
    pub rpid1_last_update_time: DWORD,
    pub rpid1_lockcount: DWORD,
    pub rpid1_locktime: DWORD,
}

const _: () = {
    assert!(size_of::<ReplInfo0>() == 64);
    assert!(offset_of!(ReplInfo0, rp0_role) == 0);
    assert!(offset_of!(ReplInfo0, rp0_exportpath) == 8);
    assert!(offset_of!(ReplInfo0, rp0_exportlist) == 16);
    assert!(offset_of!(ReplInfo0, rp0_importpath) == 24);
    assert!(offset_of!(ReplInfo0, rp0_importlist) == 32);
    assert!(offset_of!(ReplInfo0, rp0_logonusername) == 40);
    assert!(offset_of!(ReplInfo0, rp0_interval) == 48);
    assert!(offset_of!(ReplInfo0, rp0_pulse) == 52);
    assert!(offset_of!(ReplInfo0, rp0_guardtime) == 56);
    assert!(offset_of!(ReplInfo0, rp0_random) == 60);

    assert!(size_of::<ReplInfo1000>() == 4);
    assert!(size_of::<ReplInfo1001>() == 4);
    assert!(size_of::<ReplInfo1002>() == 4);
    assert!(size_of::<ReplInfo1003>() == 4);

    assert!(size_of::<ReplEdirInfo0>() == 8);
    assert!(size_of::<ReplEdirInfo1>() == 16);
    assert!(offset_of!(ReplEdirInfo1, rped1_integrity) == 8);
    assert!(offset_of!(ReplEdirInfo1, rped1_extent) == 12);

    assert!(size_of::<ReplEdirInfo2>() == 24);
    assert!(offset_of!(ReplEdirInfo2, rped2_integrity) == 8);
    assert!(offset_of!(ReplEdirInfo2, rped2_extent) == 12);
    assert!(offset_of!(ReplEdirInfo2, rped2_lockcount) == 16);
    assert!(offset_of!(ReplEdirInfo2, rped2_locktime) == 20);

    assert!(size_of::<ReplEdirInfo1000>() == 4);
    assert!(size_of::<ReplEdirInfo1001>() == 4);

    assert!(size_of::<ReplIdirInfo0>() == 8);
    assert!(size_of::<ReplIdirInfo1>() == 40);
    assert!(offset_of!(ReplIdirInfo1, rpid1_dirname) == 0);
    assert!(offset_of!(ReplIdirInfo1, rpid1_state) == 8);
    assert!(offset_of!(ReplIdirInfo1, rpid1_mastername) == 16);
    assert!(offset_of!(ReplIdirInfo1, rpid1_last_update_time) == 24);
    assert!(offset_of!(ReplIdirInfo1, rpid1_lockcount) == 28);
    assert!(offset_of!(ReplIdirInfo1, rpid1_locktime) == 32);
};

// ---------------------------------------------------------------------------
// Process-local state
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
struct ReplConfig {
    role: DWORD,
    exportpath: String,
    exportlist: String,
    importpath: String,
    importlist: String,
    logonusername: String,
    interval: DWORD,
    pulse: DWORD,
    guardtime: DWORD,
    random: DWORD,
}

impl Default for ReplConfig {
    fn default() -> Self {
        Self {
            role: REPL_ROLE_IMPORT,
            exportpath: DEFAULT_EXPORT_PATH.into(),
            exportlist: String::new(),
            importpath: DEFAULT_IMPORT_PATH.into(),
            importlist: String::new(),
            logonusername: String::new(),
            interval: 5,
            pulse: 3,
            guardtime: 2,
            random: 60,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
struct ExportDirRecord {
    dirname: String,
    integrity: DWORD,
    extent: DWORD,
    lockcount: DWORD,
    locktime: DWORD,
}

#[derive(Clone, Debug, PartialEq)]
struct ImportDirRecord {
    dirname: String,
    lockcount: DWORD,
    locktime: DWORD,
}

#[derive(Default)]
struct ReplState {
    config: ReplConfig,
    export_dirs: Vec<ExportDirRecord>,
    import_dirs: Vec<ImportDirRecord>,
}

fn repl_state() -> &'static Mutex<ReplState> {
    static STATE: OnceLock<Mutex<ReplState>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(ReplState::default()))
}

fn current_unix_seconds() -> DWORD {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| u32::try_from(d.as_secs()).unwrap_or(u32::MAX))
        .unwrap_or(1)
        .max(1)
}

// ---------------------------------------------------------------------------
// Validation helpers
// ---------------------------------------------------------------------------

fn valid_role(role: DWORD) -> bool {
    matches!(role, REPL_ROLE_EXPORT | REPL_ROLE_IMPORT | REPL_ROLE_BOTH)
}

fn valid_interval(interval: DWORD) -> bool {
    (1..=60).contains(&interval)
}

fn valid_pulse(pulse: DWORD) -> bool {
    (1..=10).contains(&pulse)
}

fn valid_guardtime(guardtime: DWORD, interval: DWORD) -> bool {
    guardtime <= interval / 2
}

fn valid_random(random: DWORD) -> bool {
    (1..=120).contains(&random)
}

fn valid_integrity(integrity: DWORD) -> bool {
    matches!(integrity, REPL_INTEGRITY_FILE | REPL_INTEGRITY_TREE)
}

fn valid_extent(extent: DWORD) -> bool {
    matches!(extent, REPL_EXTENT_FILE | REPL_EXTENT_TREE)
}

fn has_control_chars(s: &str) -> bool {
    s.chars().any(|c| (c as u32) < 0x20)
}

unsafe fn read_opt_path(ptr: LPCWSTR) -> Result<String, ()> {
    let text = string(ptr.cast(), true).map_err(|_| ())?;
    if text.encode_utf16().count() > MAX_REPL_PATH
        || has_control_chars(&text)
        || text.split(['\\', '/']).any(|seg| seg == "..")
    {
        return Err(());
    }
    Ok(text)
}

unsafe fn read_opt_list(ptr: LPCWSTR) -> Result<String, ()> {
    let text = string(ptr.cast(), true).map_err(|_| ())?;
    if text.encode_utf16().count() > MAX_REPL_LIST_LEN || has_control_chars(&text) {
        return Err(());
    }
    Ok(text)
}

unsafe fn read_opt_username(ptr: LPCWSTR) -> Result<String, ()> {
    let text = string(ptr.cast(), true).map_err(|_| ())?;
    if text.encode_utf16().count() > MAX_REPL_USERNAME || has_control_chars(&text) {
        return Err(());
    }
    Ok(text)
}

unsafe fn read_dirname(ptr: LPCWSTR) -> Result<String, DWORD> {
    if ptr.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let name = string(ptr.cast(), true).map_err(|_| ERROR_INVALID_PARAMETER)?;
    let units = name.encode_utf16().count();
    if units == 0
        || units > MAX_REPL_DIRNAME
        || matches!(name.as_str(), "." | "..")
        || has_control_chars(&name)
        || name
            .chars()
            .any(|c| matches!(c, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|'))
    {
        return Err(ERROR_INVALID_PARAMETER);
    }
    Ok(name)
}

unsafe fn validate_enum_outs(
    bufptr: *mut *mut u8,
    entriesread: *mut DWORD,
    totalentries: *mut DWORD,
    resumehandle: *mut DWORD,
) -> Result<usize, DWORD> {
    if writable(bufptr, 1).is_err()
        || writable(entriesread, 1).is_err()
        || writable(totalentries, 1).is_err()
        || (!resumehandle.is_null() && writable(resumehandle, 1).is_err())
    {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let start = if resumehandle.is_null() {
        0usize
    } else {
        resumehandle.read_unaligned() as usize
    };
    bufptr.write_unaligned(null_mut());
    entriesread.write_unaligned(0);
    totalentries.write_unaligned(0);
    Ok(start)
}

// ---------------------------------------------------------------------------
// Buffer packing helpers
// ---------------------------------------------------------------------------

unsafe fn pack_config(cfg: &ReplConfig) -> Result<*mut u8, DWORD> {
    let width = size_of::<ReplInfo0>();
    let total = width
        .checked_add(wstr_bytes(&cfg.exportpath))
        .and_then(|v| v.checked_add(wstr_bytes(&cfg.exportlist)))
        .and_then(|v| v.checked_add(wstr_bytes(&cfg.importpath)))
        .and_then(|v| v.checked_add(wstr_bytes(&cfg.importlist)))
        .and_then(|v| v.checked_add(wstr_bytes(&cfg.logonusername)))
        .ok_or(ERROR_NOT_ENOUGH_MEMORY)?;
    let mut p = NetBufPacker::alloc(total, width)?;
    let info = ReplInfo0 {
        rp0_role: cfg.role,
        rp0_exportpath: p.push_wstr(&cfg.exportpath),
        rp0_exportlist: p.push_wstr(&cfg.exportlist),
        rp0_importpath: p.push_wstr(&cfg.importpath),
        rp0_importlist: p.push_wstr(&cfg.importlist),
        rp0_logonusername: p.push_wstr(&cfg.logonusername),
        rp0_interval: cfg.interval,
        rp0_pulse: cfg.pulse,
        rp0_guardtime: cfg.guardtime,
        rp0_random: cfg.random,
    };
    p.base().cast::<ReplInfo0>().write_unaligned(info);
    p.finish()
}

fn export_level_width(level: DWORD) -> Result<usize, DWORD> {
    match level {
        0 => Ok(size_of::<ReplEdirInfo0>()),
        1 => Ok(size_of::<ReplEdirInfo1>()),
        2 => Ok(size_of::<ReplEdirInfo2>()),
        _ => Err(ERROR_INVALID_LEVEL),
    }
}

unsafe fn pack_export_rows(
    rows: &[ExportDirRecord],
    level: DWORD,
    prefmaxlen: DWORD,
) -> Result<(*mut u8, usize), DWORD> {
    let width = export_level_width(level)?;
    let mut bytes = 0usize;
    let mut count = 0usize;
    for row in rows {
        let needed = width
            .checked_add(wstr_bytes(&row.dirname))
            .ok_or(ERROR_NOT_ENOUGH_MEMORY)?;
        let next = bytes.checked_add(needed).ok_or(ERROR_NOT_ENOUGH_MEMORY)?;
        if prefmaxlen != MAX_PREFERRED_LENGTH && next > prefmaxlen as usize {
            break;
        }
        bytes = next;
        count += 1;
    }
    if count == 0 {
        return Ok((null_mut(), 0));
    }
    let mut p = NetBufPacker::alloc(bytes, count * width)?;
    for (i, row) in rows[..count].iter().enumerate() {
        let slot = p.base().add(i * width);
        let dirname = p.push_wstr(&row.dirname);
        match level {
            0 => slot
                .cast::<ReplEdirInfo0>()
                .write_unaligned(ReplEdirInfo0 {
                    rped0_dirname: dirname,
                }),
            1 => slot
                .cast::<ReplEdirInfo1>()
                .write_unaligned(ReplEdirInfo1 {
                    rped1_dirname: dirname,
                    rped1_integrity: row.integrity,
                    rped1_extent: row.extent,
                }),
            2 => slot
                .cast::<ReplEdirInfo2>()
                .write_unaligned(ReplEdirInfo2 {
                    rped2_dirname: dirname,
                    rped2_integrity: row.integrity,
                    rped2_extent: row.extent,
                    rped2_lockcount: row.lockcount,
                    rped2_locktime: row.locktime,
                }),
            _ => unreachable!(),
        }
    }
    Ok((p.finish()?, count))
}

fn import_level_width(level: DWORD) -> Result<usize, DWORD> {
    match level {
        0 => Ok(size_of::<ReplIdirInfo0>()),
        1 => Ok(size_of::<ReplIdirInfo1>()),
        _ => Err(ERROR_INVALID_LEVEL),
    }
}

unsafe fn pack_import_rows(
    rows: &[ImportDirRecord],
    level: DWORD,
    prefmaxlen: DWORD,
) -> Result<(*mut u8, usize), DWORD> {
    let width = import_level_width(level)?;
    let mut bytes = 0usize;
    let mut count = 0usize;
    for row in rows {
        let needed = width
            .checked_add(wstr_bytes(&row.dirname))
            .ok_or(ERROR_NOT_ENOUGH_MEMORY)?;
        let next = bytes.checked_add(needed).ok_or(ERROR_NOT_ENOUGH_MEMORY)?;
        if prefmaxlen != MAX_PREFERRED_LENGTH && next > prefmaxlen as usize {
            break;
        }
        bytes = next;
        count += 1;
    }
    if count == 0 {
        return Ok((null_mut(), 0));
    }
    let mut p = NetBufPacker::alloc(bytes, count * width)?;
    for (i, row) in rows[..count].iter().enumerate() {
        let slot = p.base().add(i * width);
        let dirname = p.push_wstr(&row.dirname);
        match level {
            0 => slot
                .cast::<ReplIdirInfo0>()
                .write_unaligned(ReplIdirInfo0 {
                    rpid0_dirname: dirname,
                }),
            1 => slot
                .cast::<ReplIdirInfo1>()
                .write_unaligned(ReplIdirInfo1 {
                    rpid1_dirname: dirname,
                    rpid1_state: REPL_STATE_NEVER_REPLICATED,
                    rpid1_mastername: null_mut(),
                    rpid1_last_update_time: 0,
                    rpid1_lockcount: row.lockcount,
                    rpid1_locktime: row.locktime,
                }),
            _ => unreachable!(),
        }
    }
    Ok((p.finish()?, count))
}

// ---------------------------------------------------------------------------
// Exported Win64 APIs — Global Replicator Configuration
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn NetReplGetInfo(
    servername: LPCWSTR,
    level: DWORD,
    bufptr: *mut *mut u8,
) -> DWORD {
    if writable(bufptr, 1).is_err() {
        return ERROR_INVALID_PARAMETER;
    }
    bufptr.write_unaligned(null_mut());
    if level != 0 {
        return ERROR_INVALID_LEVEL;
    }
    if let Err(code) = local_request(servername) {
        return code;
    }
    let cfg = repl_state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .config
        .clone();
    match pack_config(&cfg) {
        Ok(ptr) => {
            bufptr.write_unaligned(ptr);
            NERR_SUCCESS
        }
        Err(code) => code,
    }
}

pub unsafe extern "win64" fn NetReplSetInfo(
    servername: LPCWSTR,
    level: DWORD,
    buf: *const u8,
    parm_err: *mut DWORD,
) -> DWORD {
    if !parm_err.is_null() && writable(parm_err, 1).is_err() {
        return ERROR_INVALID_PARAMETER;
    }
    if !matches!(
        level,
        0 | REPL_INTERVAL_INFOLEVEL
            | REPL_PULSE_INFOLEVEL
            | REPL_GUARDTIME_INFOLEVEL
            | REPL_RANDOM_INFOLEVEL
    ) {
        return ERROR_INVALID_LEVEL;
    }
    if let Err(code) = local_request(servername) {
        return code;
    }
    if buf.is_null() {
        return ERROR_INVALID_PARAMETER;
    }

    let mut state = repl_state().lock().unwrap_or_else(|e| e.into_inner());
    let mut next = state.config.clone();

    let field_err: Result<(), DWORD> = match level {
        0 => {
            let Ok(row) = read(buf.cast::<ReplInfo0>()) else {
                return ERROR_INVALID_PARAMETER;
            };
            if !valid_role(row.rp0_role) {
                Err(REPL_ROLE_PARMNUM)
            } else {
                next.role = row.rp0_role;
                match read_opt_path(row.rp0_exportpath) {
                    Ok(v) => next.exportpath = v,
                    Err(()) => return parameter_error(parm_err, REPL_EXPORTPATH_PARMNUM),
                }
                match read_opt_list(row.rp0_exportlist) {
                    Ok(v) => next.exportlist = v,
                    Err(()) => return parameter_error(parm_err, REPL_EXPORTLIST_PARMNUM),
                }
                match read_opt_path(row.rp0_importpath) {
                    Ok(v) => next.importpath = v,
                    Err(()) => return parameter_error(parm_err, REPL_IMPORTPATH_PARMNUM),
                }
                match read_opt_list(row.rp0_importlist) {
                    Ok(v) => next.importlist = v,
                    Err(()) => return parameter_error(parm_err, REPL_IMPORTLIST_PARMNUM),
                }
                match read_opt_username(row.rp0_logonusername) {
                    Ok(v) => next.logonusername = v,
                    Err(()) => return parameter_error(parm_err, REPL_LOGONUSERNAME_PARMNUM),
                }
                if !valid_interval(row.rp0_interval) {
                    Err(REPL_INTERVAL_PARMNUM)
                } else if !valid_pulse(row.rp0_pulse) {
                    Err(REPL_PULSE_PARMNUM)
                } else if !valid_guardtime(row.rp0_guardtime, row.rp0_interval) {
                    Err(REPL_GUARDTIME_PARMNUM)
                } else if !valid_random(row.rp0_random) {
                    Err(REPL_RANDOM_PARMNUM)
                } else {
                    next.interval = row.rp0_interval;
                    next.pulse = row.rp0_pulse;
                    next.guardtime = row.rp0_guardtime;
                    next.random = row.rp0_random;
                    Ok(())
                }
            }
        }
        REPL_INTERVAL_INFOLEVEL => {
            let Ok(row) = read(buf.cast::<ReplInfo1000>()) else {
                return ERROR_INVALID_PARAMETER;
            };
            if !valid_interval(row.rp1000_interval)
                || !valid_guardtime(next.guardtime, row.rp1000_interval)
            {
                Err(REPL_INTERVAL_PARMNUM)
            } else {
                next.interval = row.rp1000_interval;
                Ok(())
            }
        }
        REPL_PULSE_INFOLEVEL => {
            let Ok(row) = read(buf.cast::<ReplInfo1001>()) else {
                return ERROR_INVALID_PARAMETER;
            };
            if !valid_pulse(row.rp1001_pulse) {
                Err(REPL_PULSE_PARMNUM)
            } else {
                next.pulse = row.rp1001_pulse;
                Ok(())
            }
        }
        REPL_GUARDTIME_INFOLEVEL => {
            let Ok(row) = read(buf.cast::<ReplInfo1002>()) else {
                return ERROR_INVALID_PARAMETER;
            };
            if !valid_guardtime(row.rp1002_guardtime, next.interval) {
                Err(REPL_GUARDTIME_PARMNUM)
            } else {
                next.guardtime = row.rp1002_guardtime;
                Ok(())
            }
        }
        REPL_RANDOM_INFOLEVEL => {
            let Ok(row) = read(buf.cast::<ReplInfo1003>()) else {
                return ERROR_INVALID_PARAMETER;
            };
            if !valid_random(row.rp1003_random) {
                Err(REPL_RANDOM_PARMNUM)
            } else {
                next.random = row.rp1003_random;
                Ok(())
            }
        }
        _ => unreachable!(),
    };

    match field_err {
        Ok(()) => {
            state.config = next;
            NERR_SUCCESS
        }
        Err(field) => parameter_error(parm_err, field),
    }
}

// ---------------------------------------------------------------------------
// Exported Win64 APIs — Export Directory Metadata & Locks
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn NetReplExportDirAdd(
    servername: LPCWSTR,
    level: DWORD,
    buf: *const u8,
    parm_err: *mut DWORD,
) -> DWORD {
    if !parm_err.is_null() && writable(parm_err, 1).is_err() {
        return ERROR_INVALID_PARAMETER;
    }
    if level != 1 {
        return ERROR_INVALID_LEVEL;
    }
    if let Err(code) = local_request(servername) {
        return code;
    }
    let Ok(row) = read(buf.cast::<ReplEdirInfo1>()) else {
        return ERROR_INVALID_PARAMETER;
    };
    let Ok(dirname) = read_dirname(row.rped1_dirname) else {
        return parameter_error(parm_err, REPL_EDIR_DIRNAME_PARMNUM);
    };
    if !valid_integrity(row.rped1_integrity) {
        return parameter_error(parm_err, REPL_EDIR_INTEGRITY_PARMNUM);
    }
    if !valid_extent(row.rped1_extent) {
        return parameter_error(parm_err, REPL_EDIR_EXTENT_PARMNUM);
    }

    let mut state = repl_state().lock().unwrap_or_else(|e| e.into_inner());
    if state
        .export_dirs
        .iter()
        .any(|d| accounts::compare(&d.dirname, &dirname).is_eq())
    {
        return ERROR_ALREADY_EXISTS;
    }
    if state.export_dirs.try_reserve(1).is_err() {
        return ERROR_NOT_ENOUGH_MEMORY;
    }
    state.export_dirs.push(ExportDirRecord {
        dirname,
        integrity: row.rped1_integrity,
        extent: row.rped1_extent,
        lockcount: 0,
        locktime: 0,
    });
    NERR_SUCCESS
}

pub unsafe extern "win64" fn NetReplExportDirDel(servername: LPCWSTR, dirname: LPCWSTR) -> DWORD {
    if let Err(code) = local_request(servername) {
        return code;
    }
    let Ok(name) = read_dirname(dirname) else {
        return ERROR_INVALID_PARAMETER;
    };
    let mut state = repl_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(pos) = state
        .export_dirs
        .iter()
        .position(|d| accounts::compare(&d.dirname, &name).is_eq())
    else {
        return NERR_UNKNOWN_DEV_DIR;
    };
    state.export_dirs.remove(pos);
    NERR_SUCCESS
}

pub unsafe extern "win64" fn NetReplExportDirEnum(
    servername: LPCWSTR,
    level: DWORD,
    bufptr: *mut *mut u8,
    prefmaxlen: DWORD,
    entriesread: *mut DWORD,
    totalentries: *mut DWORD,
    resumehandle: *mut DWORD,
) -> DWORD {
    let start = match validate_enum_outs(bufptr, entriesread, totalentries, resumehandle) {
        Ok(start) => start,
        Err(code) => return code,
    };
    if export_level_width(level).is_err() {
        return ERROR_INVALID_LEVEL;
    }
    if let Err(code) = local_request(servername) {
        return code;
    }
    let rows = repl_state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .export_dirs
        .clone();
    if DWORD::try_from(rows.len()).is_err() {
        return ERROR_NOT_ENOUGH_MEMORY;
    }
    if start >= rows.len() {
        if !resumehandle.is_null() {
            resumehandle.write_unaligned(0);
        }
        return NERR_SUCCESS;
    }
    let slice = &rows[start..];
    let remaining = slice.len() as DWORD;
    let (packed, count) = match pack_export_rows(slice, level, prefmaxlen) {
        Ok(v) => v,
        Err(code) => return code,
    };
    if count == 0 {
        totalentries.write_unaligned(remaining);
        return ERROR_MORE_DATA;
    }
    let more = count < slice.len();
    bufptr.write_unaligned(packed);
    entriesread.write_unaligned(count as DWORD);
    totalentries.write_unaligned(remaining);
    if !resumehandle.is_null() {
        resumehandle.write_unaligned(if more { (start + count) as DWORD } else { 0 });
    }
    if more {
        ERROR_MORE_DATA
    } else {
        NERR_SUCCESS
    }
}

pub unsafe extern "win64" fn NetReplExportDirGetInfo(
    servername: LPCWSTR,
    dirname: LPCWSTR,
    level: DWORD,
    bufptr: *mut *mut u8,
) -> DWORD {
    if writable(bufptr, 1).is_err() {
        return ERROR_INVALID_PARAMETER;
    }
    bufptr.write_unaligned(null_mut());
    if export_level_width(level).is_err() {
        return ERROR_INVALID_LEVEL;
    }
    if let Err(code) = local_request(servername) {
        return code;
    }
    let Ok(name) = read_dirname(dirname) else {
        return ERROR_INVALID_PARAMETER;
    };
    let record = {
        let state = repl_state().lock().unwrap_or_else(|e| e.into_inner());
        state
            .export_dirs
            .iter()
            .find(|d| accounts::compare(&d.dirname, &name).is_eq())
            .cloned()
    };
    let Some(record) = record else {
        return NERR_UNKNOWN_DEV_DIR;
    };
    match pack_export_rows(&[record], level, MAX_PREFERRED_LENGTH) {
        Ok((ptr, 1)) => {
            bufptr.write_unaligned(ptr);
            NERR_SUCCESS
        }
        Ok(_) => ERROR_NOT_ENOUGH_MEMORY,
        Err(code) => code,
    }
}

pub unsafe extern "win64" fn NetReplExportDirSetInfo(
    servername: LPCWSTR,
    dirname: LPCWSTR,
    level: DWORD,
    buf: *const u8,
    parm_err: *mut DWORD,
) -> DWORD {
    if !parm_err.is_null() && writable(parm_err, 1).is_err() {
        return ERROR_INVALID_PARAMETER;
    }
    if !matches!(
        level,
        1 | REPL_EXPORT_INTEGRITY_INFOLEVEL | REPL_EXPORT_EXTENT_INFOLEVEL
    ) {
        return ERROR_INVALID_LEVEL;
    }
    if let Err(code) = local_request(servername) {
        return code;
    }
    let Ok(name) = read_dirname(dirname) else {
        return ERROR_INVALID_PARAMETER;
    };
    if buf.is_null() {
        return ERROR_INVALID_PARAMETER;
    }

    let (new_integrity, new_extent) = match level {
        1 => {
            let Ok(row) = read(buf.cast::<ReplEdirInfo1>()) else {
                return ERROR_INVALID_PARAMETER;
            };
            if !valid_integrity(row.rped1_integrity) {
                return parameter_error(parm_err, REPL_EDIR_INTEGRITY_PARMNUM);
            }
            if !valid_extent(row.rped1_extent) {
                return parameter_error(parm_err, REPL_EDIR_EXTENT_PARMNUM);
            }
            (Some(row.rped1_integrity), Some(row.rped1_extent))
        }
        REPL_EXPORT_INTEGRITY_INFOLEVEL => {
            let Ok(row) = read(buf.cast::<ReplEdirInfo1000>()) else {
                return ERROR_INVALID_PARAMETER;
            };
            if !valid_integrity(row.rped1000_integrity) {
                return parameter_error(parm_err, REPL_EDIR_INTEGRITY_PARMNUM);
            }
            (Some(row.rped1000_integrity), None)
        }
        REPL_EXPORT_EXTENT_INFOLEVEL => {
            let Ok(row) = read(buf.cast::<ReplEdirInfo1001>()) else {
                return ERROR_INVALID_PARAMETER;
            };
            if !valid_extent(row.rped1001_extent) {
                return parameter_error(parm_err, REPL_EDIR_EXTENT_PARMNUM);
            }
            (None, Some(row.rped1001_extent))
        }
        _ => unreachable!(),
    };

    let mut state = repl_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(entry) = state
        .export_dirs
        .iter_mut()
        .find(|d| accounts::compare(&d.dirname, &name).is_eq())
    else {
        return NERR_UNKNOWN_DEV_DIR;
    };
    if let Some(integrity) = new_integrity {
        entry.integrity = integrity;
    }
    if let Some(extent) = new_extent {
        entry.extent = extent;
    }
    NERR_SUCCESS
}

pub unsafe extern "win64" fn NetReplExportDirLock(servername: LPCWSTR, dirname: LPCWSTR) -> DWORD {
    if let Err(code) = local_request(servername) {
        return code;
    }
    let Ok(name) = read_dirname(dirname) else {
        return ERROR_INVALID_PARAMETER;
    };
    let mut state = repl_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(entry) = state
        .export_dirs
        .iter_mut()
        .find(|d| accounts::compare(&d.dirname, &name).is_eq())
    else {
        return NERR_UNKNOWN_DEV_DIR;
    };
    let Some(next) = entry.lockcount.checked_add(1) else {
        return ERROR_INVALID_PARAMETER;
    };
    if entry.lockcount == 0 {
        entry.locktime = current_unix_seconds();
    }
    entry.lockcount = next;
    NERR_SUCCESS
}

pub unsafe extern "win64" fn NetReplExportDirUnlock(
    servername: LPCWSTR,
    dirname: LPCWSTR,
    unlockforce: DWORD,
) -> DWORD {
    if !matches!(unlockforce, REPL_UNLOCK_NOFORCE | REPL_UNLOCK_FORCE) {
        return ERROR_INVALID_PARAMETER;
    }
    if let Err(code) = local_request(servername) {
        return code;
    }
    let Ok(name) = read_dirname(dirname) else {
        return ERROR_INVALID_PARAMETER;
    };
    let mut state = repl_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(entry) = state
        .export_dirs
        .iter_mut()
        .find(|d| accounts::compare(&d.dirname, &name).is_eq())
    else {
        return NERR_UNKNOWN_DEV_DIR;
    };
    if entry.lockcount == 0 {
        return ERROR_NOT_LOCKED;
    }
    if unlockforce == REPL_UNLOCK_FORCE {
        entry.lockcount = 0;
        entry.locktime = 0;
    } else {
        entry.lockcount -= 1;
        if entry.lockcount == 0 {
            entry.locktime = 0;
        }
    }
    NERR_SUCCESS
}

// ---------------------------------------------------------------------------
// Exported Win64 APIs — Import Directory Metadata & Locks
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn NetReplImportDirAdd(
    servername: LPCWSTR,
    level: DWORD,
    buf: *const u8,
    parm_err: *mut DWORD,
) -> DWORD {
    if !parm_err.is_null() && writable(parm_err, 1).is_err() {
        return ERROR_INVALID_PARAMETER;
    }
    if level != 0 {
        return ERROR_INVALID_LEVEL;
    }
    if let Err(code) = local_request(servername) {
        return code;
    }
    let Ok(row) = read(buf.cast::<ReplIdirInfo0>()) else {
        return ERROR_INVALID_PARAMETER;
    };
    let Ok(dirname) = read_dirname(row.rpid0_dirname) else {
        return parameter_error(parm_err, REPL_IDIR_DIRNAME_PARMNUM);
    };
    let mut state = repl_state().lock().unwrap_or_else(|e| e.into_inner());
    if state
        .import_dirs
        .iter()
        .any(|d| accounts::compare(&d.dirname, &dirname).is_eq())
    {
        return ERROR_ALREADY_EXISTS;
    }
    if state.import_dirs.try_reserve(1).is_err() {
        return ERROR_NOT_ENOUGH_MEMORY;
    }
    state.import_dirs.push(ImportDirRecord {
        dirname,
        lockcount: 0,
        locktime: 0,
    });
    NERR_SUCCESS
}

pub unsafe extern "win64" fn NetReplImportDirDel(servername: LPCWSTR, dirname: LPCWSTR) -> DWORD {
    if let Err(code) = local_request(servername) {
        return code;
    }
    let Ok(name) = read_dirname(dirname) else {
        return ERROR_INVALID_PARAMETER;
    };
    let mut state = repl_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(pos) = state
        .import_dirs
        .iter()
        .position(|d| accounts::compare(&d.dirname, &name).is_eq())
    else {
        return NERR_UNKNOWN_DEV_DIR;
    };
    state.import_dirs.remove(pos);
    NERR_SUCCESS
}

pub unsafe extern "win64" fn NetReplImportDirEnum(
    servername: LPCWSTR,
    level: DWORD,
    bufptr: *mut *mut u8,
    prefmaxlen: DWORD,
    entriesread: *mut DWORD,
    totalentries: *mut DWORD,
    resumehandle: *mut DWORD,
) -> DWORD {
    let start = match validate_enum_outs(bufptr, entriesread, totalentries, resumehandle) {
        Ok(start) => start,
        Err(code) => return code,
    };
    if import_level_width(level).is_err() {
        return ERROR_INVALID_LEVEL;
    }
    if let Err(code) = local_request(servername) {
        return code;
    }
    let rows = repl_state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .import_dirs
        .clone();
    if DWORD::try_from(rows.len()).is_err() {
        return ERROR_NOT_ENOUGH_MEMORY;
    }
    if start >= rows.len() {
        if !resumehandle.is_null() {
            resumehandle.write_unaligned(0);
        }
        return NERR_SUCCESS;
    }
    let slice = &rows[start..];
    let remaining = slice.len() as DWORD;
    let (packed, count) = match pack_import_rows(slice, level, prefmaxlen) {
        Ok(v) => v,
        Err(code) => return code,
    };
    if count == 0 {
        totalentries.write_unaligned(remaining);
        return ERROR_MORE_DATA;
    }
    let more = count < slice.len();
    bufptr.write_unaligned(packed);
    entriesread.write_unaligned(count as DWORD);
    totalentries.write_unaligned(remaining);
    if !resumehandle.is_null() {
        resumehandle.write_unaligned(if more { (start + count) as DWORD } else { 0 });
    }
    if more {
        ERROR_MORE_DATA
    } else {
        NERR_SUCCESS
    }
}

pub unsafe extern "win64" fn NetReplImportDirGetInfo(
    servername: LPCWSTR,
    dirname: LPCWSTR,
    level: DWORD,
    bufptr: *mut *mut u8,
) -> DWORD {
    if writable(bufptr, 1).is_err() {
        return ERROR_INVALID_PARAMETER;
    }
    bufptr.write_unaligned(null_mut());
    if import_level_width(level).is_err() {
        return ERROR_INVALID_LEVEL;
    }
    if let Err(code) = local_request(servername) {
        return code;
    }
    let Ok(name) = read_dirname(dirname) else {
        return ERROR_INVALID_PARAMETER;
    };
    let record = {
        let state = repl_state().lock().unwrap_or_else(|e| e.into_inner());
        state
            .import_dirs
            .iter()
            .find(|d| accounts::compare(&d.dirname, &name).is_eq())
            .cloned()
    };
    let Some(record) = record else {
        return NERR_UNKNOWN_DEV_DIR;
    };
    match pack_import_rows(&[record], level, MAX_PREFERRED_LENGTH) {
        Ok((ptr, 1)) => {
            bufptr.write_unaligned(ptr);
            NERR_SUCCESS
        }
        Ok(_) => ERROR_NOT_ENOUGH_MEMORY,
        Err(code) => code,
    }
}

pub unsafe extern "win64" fn NetReplImportDirLock(servername: LPCWSTR, dirname: LPCWSTR) -> DWORD {
    if let Err(code) = local_request(servername) {
        return code;
    }
    let Ok(name) = read_dirname(dirname) else {
        return ERROR_INVALID_PARAMETER;
    };
    let mut state = repl_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(entry) = state
        .import_dirs
        .iter_mut()
        .find(|d| accounts::compare(&d.dirname, &name).is_eq())
    else {
        return NERR_UNKNOWN_DEV_DIR;
    };
    let Some(next) = entry.lockcount.checked_add(1) else {
        return ERROR_INVALID_PARAMETER;
    };
    if entry.lockcount == 0 {
        entry.locktime = current_unix_seconds();
    }
    entry.lockcount = next;
    NERR_SUCCESS
}

pub unsafe extern "win64" fn NetReplImportDirUnlock(
    servername: LPCWSTR,
    dirname: LPCWSTR,
    unlockforce: DWORD,
) -> DWORD {
    if !matches!(unlockforce, REPL_UNLOCK_NOFORCE | REPL_UNLOCK_FORCE) {
        return ERROR_INVALID_PARAMETER;
    }
    if let Err(code) = local_request(servername) {
        return code;
    }
    let Ok(name) = read_dirname(dirname) else {
        return ERROR_INVALID_PARAMETER;
    };
    let mut state = repl_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(entry) = state
        .import_dirs
        .iter_mut()
        .find(|d| accounts::compare(&d.dirname, &name).is_eq())
    else {
        return NERR_UNKNOWN_DEV_DIR;
    };
    if entry.lockcount == 0 {
        return ERROR_NOT_LOCKED;
    }
    if unlockforce == REPL_UNLOCK_FORCE {
        entry.lockcount = 0;
        entry.locktime = 0;
    } else {
        entry.lockcount -= 1;
        if entry.lockcount == 0 {
            entry.locktime = 0;
        }
    }
    NERR_SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null;

    const REPL_STATE_OK: DWORD = 0;

    fn test_lock() -> std::sync::MutexGuard<'static, ()> {
        static TEST_MUTEX: OnceLock<Mutex<()>> = OnceLock::new();
        TEST_MUTEX
            .get_or_init(|| Mutex::new(()))
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    }

    fn reset_state() {
        let mut state = repl_state().lock().unwrap_or_else(|e| e.into_inner());
        state.config = ReplConfig::default();
        state.export_dirs.clear();
        state.import_dirs.clear();
    }

    fn wide(s: &str) -> Vec<u16> {
        crate::strings::to_wide_z(s)
    }

    #[test]
    fn repl_config_round_trips_and_validates_atomically() {
        let _guard = test_lock();
        reset_state();
        unsafe {
            let mut buf: *mut u8 = null_mut();
            assert_eq!(NetReplGetInfo(null(), 1, &mut buf), ERROR_INVALID_LEVEL);
            assert!(buf.is_null());
            let remote = wide(r"\\other-host");
            assert_eq!(
                NetReplGetInfo(remote.as_ptr(), 0, &mut buf),
                NERR_INVALID_COMPUTER
            );
            assert_eq!(NetReplGetInfo(null(), 0, &mut buf), NERR_SUCCESS);
            assert!(!buf.is_null());
            let initial = buf.cast::<ReplInfo0>().read_unaligned();
            assert_eq!(initial.rp0_role, REPL_ROLE_IMPORT);
            assert_eq!(read_wide_z(initial.rp0_exportpath, 300), DEFAULT_EXPORT_PATH);
            assert_eq!(read_wide_z(initial.rp0_importpath, 300), DEFAULT_IMPORT_PATH);
            assert_eq!(initial.rp0_interval, 5);
            assert_eq!(initial.rp0_pulse, 3);
            assert_eq!(initial.rp0_guardtime, 2);
            assert_eq!(initial.rp0_random, 60);
            assert_eq!(NetApiBufferFree(buf.cast()), NERR_SUCCESS);

            let mut exp_path = wide(r"C:\GuestRepl\Export");
            let mut exp_list = wide("NODEA;NODEB");
            let mut imp_path = wide(r"C:\GuestRepl\Import");
            let mut imp_list = wide("MASTER1");
            let mut user = wide("repluser");
            let mut storage = [0u8; size_of::<ReplInfo0>() + 2];
            let odd = storage.as_mut_ptr().add(1);
            let mut cfg = ReplInfo0 {
                rp0_role: REPL_ROLE_BOTH,
                rp0_exportpath: exp_path.as_mut_ptr(),
                rp0_exportlist: exp_list.as_mut_ptr(),
                rp0_importpath: imp_path.as_mut_ptr(),
                rp0_importlist: imp_list.as_mut_ptr(),
                rp0_logonusername: user.as_mut_ptr(),
                rp0_interval: 10,
                rp0_pulse: 4,
                rp0_guardtime: 6, // invalid: > interval / 2
                rp0_random: 30,
            };
            odd.cast::<ReplInfo0>().write_unaligned(cfg);
            let mut parm = 0x5555_5555;
            assert_eq!(
                NetReplSetInfo(null(), 0, odd, &mut parm),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(parm, REPL_GUARDTIME_PARMNUM);
            // Atomic failure: original defaults remain untouched.
            assert_eq!(
                repl_state().lock().unwrap().config.role,
                REPL_ROLE_IMPORT
            );

            cfg.rp0_guardtime = 5;
            odd.cast::<ReplInfo0>().write_unaligned(cfg);
            parm = 0x7777_7777;
            assert_eq!(
                NetReplSetInfo(null(), 99, odd, &mut parm),
                ERROR_INVALID_LEVEL
            );
            assert_eq!(parm, 0x7777_7777);
            assert_eq!(NetReplSetInfo(null(), 0, odd, &mut parm), NERR_SUCCESS);
            assert_eq!(parm, 0x7777_7777);

            // Mutating caller buffers must not affect stored metadata.
            exp_path[0] = b'Z' as u16;
            let mut iv = ReplInfo1000 { rp1000_interval: 8 };
            // guardtime is 5 > 8 / 2 -> rejected atomically
            assert_eq!(
                NetReplSetInfo(
                    null(),
                    REPL_INTERVAL_INFOLEVEL,
                    (&raw const iv).cast(),
                    &mut parm
                ),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(parm, REPL_INTERVAL_PARMNUM);

            let gt = ReplInfo1002 { rp1002_guardtime: 3 };
            assert_eq!(
                NetReplSetInfo(
                    null(),
                    REPL_GUARDTIME_INFOLEVEL,
                    (&raw const gt).cast(),
                    &mut parm
                ),
                NERR_SUCCESS
            );
            iv.rp1000_interval = 12;
            assert_eq!(
                NetReplSetInfo(
                    null(),
                    REPL_INTERVAL_INFOLEVEL,
                    (&raw const iv).cast(),
                    &mut parm
                ),
                NERR_SUCCESS
            );
            let pulse = ReplInfo1001 { rp1001_pulse: 7 };
            assert_eq!(
                NetReplSetInfo(
                    null(),
                    REPL_PULSE_INFOLEVEL,
                    (&raw const pulse).cast(),
                    null_mut()
                ),
                NERR_SUCCESS
            );
            let rnd = ReplInfo1003 { rp1003_random: 90 };
            assert_eq!(
                NetReplSetInfo(
                    null(),
                    REPL_RANDOM_INFOLEVEL,
                    (&raw const rnd).cast(),
                    null_mut()
                ),
                NERR_SUCCESS
            );

            assert_eq!(NetReplGetInfo(null(), 0, &mut buf), NERR_SUCCESS);
            let updated = buf.cast::<ReplInfo0>().read_unaligned();
            assert_eq!(updated.rp0_role, REPL_ROLE_BOTH);
            assert_eq!(read_wide_z(updated.rp0_exportpath, 300), r"C:\GuestRepl\Export");
            assert_eq!(read_wide_z(updated.rp0_exportlist, 300), "NODEA;NODEB");
            assert_eq!(read_wide_z(updated.rp0_importpath, 300), r"C:\GuestRepl\Import");
            assert_eq!(read_wide_z(updated.rp0_importlist, 300), "MASTER1");
            assert_eq!(read_wide_z(updated.rp0_logonusername, 300), "repluser");
            assert_eq!(updated.rp0_interval, 12);
            assert_eq!(updated.rp0_pulse, 7);
            assert_eq!(updated.rp0_guardtime, 3);
            assert_eq!(updated.rp0_random, 90);
            assert_eq!(NetApiBufferFree(buf.cast()), NERR_SUCCESS);
        }
        reset_state();
    }

    #[test]
    fn export_dirs_support_crud_locks_and_resumed_enum() {
        let _guard = test_lock();
        reset_state();
        unsafe {
            let mut scripts = wide("Scripts");
            let mut scripts_upper = wide("SCRIPTS");
            let mut themes = wide("Themes");
            let mut bad_dir = wide(r"sub\dir");
            let mut parm = 0;

            let mut add1 = ReplEdirInfo1 {
                rped1_dirname: bad_dir.as_mut_ptr(),
                rped1_integrity: REPL_INTEGRITY_FILE,
                rped1_extent: REPL_EXTENT_TREE,
            };
            assert_eq!(
                NetReplExportDirAdd(null(), 0, (&raw const add1).cast(), &mut parm),
                ERROR_INVALID_LEVEL
            );
            assert_eq!(
                NetReplExportDirAdd(null(), 1, (&raw const add1).cast(), &mut parm),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(parm, REPL_EDIR_DIRNAME_PARMNUM);

            add1.rped1_dirname = scripts.as_mut_ptr();
            add1.rped1_integrity = 9;
            assert_eq!(
                NetReplExportDirAdd(null(), 1, (&raw const add1).cast(), &mut parm),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(parm, REPL_EDIR_INTEGRITY_PARMNUM);

            add1.rped1_integrity = REPL_INTEGRITY_FILE;
            assert_eq!(
                NetReplExportDirAdd(null(), 1, (&raw const add1).cast(), &mut parm),
                NERR_SUCCESS
            );
            // Case-insensitive duplicate rejection.
            add1.rped1_dirname = scripts_upper.as_mut_ptr();
            assert_eq!(
                NetReplExportDirAdd(null(), 1, (&raw const add1).cast(), &mut parm),
                ERROR_ALREADY_EXISTS
            );

            let add2 = ReplEdirInfo1 {
                rped1_dirname: themes.as_mut_ptr(),
                rped1_integrity: REPL_INTEGRITY_TREE,
                rped1_extent: REPL_EXTENT_FILE,
            };
            assert_eq!(
                NetReplExportDirAdd(null(), 1, (&raw const add2).cast(), null_mut()),
                NERR_SUCCESS
            );

            // Lock / unlock semantics and unlock-when-not-locked error.
            assert_eq!(
                NetReplExportDirUnlock(null(), scripts.as_ptr(), REPL_UNLOCK_NOFORCE),
                ERROR_NOT_LOCKED
            );
            assert_eq!(
                NetReplExportDirUnlock(null(), scripts.as_ptr(), 2),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(NetReplExportDirLock(null(), scripts_upper.as_ptr()), NERR_SUCCESS);
            assert_eq!(NetReplExportDirLock(null(), scripts.as_ptr()), NERR_SUCCESS);

            // SetInfo preserves lock count and lock time.
            let set_int = ReplEdirInfo1000 {
                rped1000_integrity: REPL_INTEGRITY_TREE,
            };
            assert_eq!(
                NetReplExportDirSetInfo(
                    null(),
                    scripts.as_ptr(),
                    REPL_EXPORT_INTEGRITY_INFOLEVEL,
                    (&raw const set_int).cast(),
                    &mut parm
                ),
                NERR_SUCCESS
            );
            let mut out: *mut u8 = null_mut();
            assert_eq!(
                NetReplExportDirGetInfo(null(), scripts.as_ptr(), 2, &mut out),
                NERR_SUCCESS
            );
            let info2 = out.cast::<ReplEdirInfo2>().read_unaligned();
            assert_eq!(read_wide_z(info2.rped2_dirname, 64), "Scripts");
            assert_eq!(info2.rped2_integrity, REPL_INTEGRITY_TREE);
            assert_eq!(info2.rped2_extent, REPL_EXTENT_TREE);
            assert_eq!(info2.rped2_lockcount, 2);
            assert!(info2.rped2_locktime > 0);
            let lock_ts = info2.rped2_locktime;
            assert_eq!(NetApiBufferFree(out.cast()), NERR_SUCCESS);

            assert_eq!(
                NetReplExportDirUnlock(null(), scripts.as_ptr(), REPL_UNLOCK_NOFORCE),
                NERR_SUCCESS
            );
            assert_eq!(
                NetReplExportDirGetInfo(null(), scripts.as_ptr(), 2, &mut out),
                NERR_SUCCESS
            );
            let after_one = out.cast::<ReplEdirInfo2>().read_unaligned();
            assert_eq!(after_one.rped2_lockcount, 1);
            assert_eq!(after_one.rped2_locktime, lock_ts);
            assert_eq!(NetApiBufferFree(out.cast()), NERR_SUCCESS);

            assert_eq!(NetReplExportDirLock(null(), scripts.as_ptr()), NERR_SUCCESS);
            assert_eq!(
                NetReplExportDirUnlock(null(), scripts.as_ptr(), REPL_UNLOCK_FORCE),
                NERR_SUCCESS
            );
            assert_eq!(
                NetReplExportDirGetInfo(null(), scripts.as_ptr(), 2, &mut out),
                NERR_SUCCESS
            );
            let unlocked = out.cast::<ReplEdirInfo2>().read_unaligned();
            assert_eq!(unlocked.rped2_lockcount, 0);
            assert_eq!(unlocked.rped2_locktime, 0);
            assert_eq!(NetApiBufferFree(out.cast()), NERR_SUCCESS);

            // Enum pagination: too-small prefmaxlen, then 1-row page, then remainder.
            let (mut read_n, mut total_n, mut resume) = (0, 0, 0);
            assert_eq!(
                NetReplExportDirEnum(
                    null(),
                    2,
                    &mut out,
                    1,
                    &mut read_n,
                    &mut total_n,
                    &mut resume
                ),
                ERROR_MORE_DATA
            );
            assert!(out.is_null() && read_n == 0 && total_n == 2 && resume == 0);

            let one_row_budget = (size_of::<ReplEdirInfo2>() + wstr_bytes("Scripts")) as DWORD;
            assert_eq!(
                NetReplExportDirEnum(
                    null(),
                    2,
                    &mut out,
                    one_row_budget,
                    &mut read_n,
                    &mut total_n,
                    &mut resume
                ),
                ERROR_MORE_DATA
            );
            assert_eq!((read_n, total_n, resume), (1, 2, 1));
            assert_eq!(
                read_wide_z(out.cast::<ReplEdirInfo2>().read_unaligned().rped2_dirname, 64),
                "Scripts"
            );
            assert_eq!(NetApiBufferFree(out.cast()), NERR_SUCCESS);

            assert_eq!(
                NetReplExportDirEnum(
                    null(),
                    2,
                    &mut out,
                    MAX_PREFERRED_LENGTH,
                    &mut read_n,
                    &mut total_n,
                    &mut resume
                ),
                NERR_SUCCESS
            );
            assert_eq!((read_n, total_n, resume), (1, 1, 0));
            assert_eq!(
                read_wide_z(out.cast::<ReplEdirInfo2>().read_unaligned().rped2_dirname, 64),
                "Themes"
            );
            assert_eq!(NetApiBufferFree(out.cast()), NERR_SUCCESS);

            assert_eq!(NetReplExportDirDel(null(), scripts.as_ptr()), NERR_SUCCESS);
            assert_eq!(
                NetReplExportDirDel(null(), scripts.as_ptr()),
                NERR_UNKNOWN_DEV_DIR
            );
        }
        reset_state();
    }

    #[test]
    fn import_dirs_never_claim_replication_and_track_locks() {
        let _guard = test_lock();
        reset_state();
        unsafe {
            let mut dir_a = wide("LoginScripts");
            let mut dir_b = wide("Policies");
            let mut parm = 0;

            let add_a = ReplIdirInfo0 {
                rpid0_dirname: dir_a.as_mut_ptr(),
            };
            assert_eq!(
                NetReplImportDirAdd(null(), 1, (&raw const add_a).cast(), &mut parm),
                ERROR_INVALID_LEVEL
            );
            assert_eq!(
                NetReplImportDirAdd(null(), 0, (&raw const add_a).cast(), &mut parm),
                NERR_SUCCESS
            );
            assert_eq!(
                NetReplImportDirAdd(null(), 0, (&raw const add_a).cast(), &mut parm),
                ERROR_ALREADY_EXISTS
            );

            let add_b = ReplIdirInfo0 {
                rpid0_dirname: dir_b.as_mut_ptr(),
            };
            assert_eq!(
                NetReplImportDirAdd(null(), 0, (&raw const add_b).cast(), null_mut()),
                NERR_SUCCESS
            );

            assert_eq!(
                NetReplImportDirUnlock(null(), dir_a.as_ptr(), REPL_UNLOCK_NOFORCE),
                ERROR_NOT_LOCKED
            );
            assert_eq!(NetReplImportDirLock(null(), dir_a.as_ptr()), NERR_SUCCESS);
            assert_eq!(NetReplImportDirLock(null(), dir_a.as_ptr()), NERR_SUCCESS);

            let mut out: *mut u8 = null_mut();
            assert_eq!(
                NetReplImportDirGetInfo(null(), dir_a.as_ptr(), 1, &mut out),
                NERR_SUCCESS
            );
            let info1 = out.cast::<ReplIdirInfo1>().read_unaligned();
            assert_eq!(read_wide_z(info1.rpid1_dirname, 64), "LoginScripts");
            assert_eq!(info1.rpid1_state, REPL_STATE_NEVER_REPLICATED);
            assert_ne!(info1.rpid1_state, REPL_STATE_OK);
            assert!(info1.rpid1_mastername.is_null());
            assert_eq!(info1.rpid1_last_update_time, 0);
            assert_eq!(info1.rpid1_lockcount, 2);
            assert!(info1.rpid1_locktime > 0);
            assert_eq!(NetApiBufferFree(out.cast()), NERR_SUCCESS);

            assert_eq!(
                NetReplImportDirUnlock(null(), dir_a.as_ptr(), REPL_UNLOCK_FORCE),
                NERR_SUCCESS
            );
            let (mut read_n, mut total_n, mut resume) = (0, 0, 0);
            assert_eq!(
                NetReplImportDirEnum(
                    null(),
                    1,
                    &mut out,
                    MAX_PREFERRED_LENGTH,
                    &mut read_n,
                    &mut total_n,
                    &mut resume
                ),
                NERR_SUCCESS
            );
            assert_eq!((read_n, total_n, resume), (2, 2, 0));
            for i in 0..2 {
                let row = out.cast::<ReplIdirInfo1>().add(i).read_unaligned();
                assert_eq!(row.rpid1_state, REPL_STATE_NEVER_REPLICATED);
                assert!(row.rpid1_mastername.is_null());
                assert_eq!(row.rpid1_last_update_time, 0);
                assert_eq!(row.rpid1_lockcount, 0);
                assert_eq!(row.rpid1_locktime, 0);
            }
            assert_eq!(NetApiBufferFree(out.cast()), NERR_SUCCESS);

            assert_eq!(NetReplImportDirDel(null(), dir_a.as_ptr()), NERR_SUCCESS);
            assert_eq!(
                NetReplImportDirGetInfo(null(), dir_a.as_ptr(), 0, &mut out),
                NERR_UNKNOWN_DEV_DIR
            );
            assert!(out.is_null());
        }
        reset_state();
    }
}
