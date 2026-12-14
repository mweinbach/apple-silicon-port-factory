//! Local PLA counter-log collection engine for `PdhPlaStartW/A` and
//! `PdhPlaStopW/A`, mounted as a child module of `perf75.rs`.
//!
//! # Primary static ABI & behavioral evidence (historical Microsoft retail MSDL)
//! Verified via read-only PE/COFF inspection and
//! `xcrun llvm-objdump -d --no-show-raw-insn --print-imm-hex` against:
//!
//! - **Microsoft Windows Server 2003 SP2 x64 `pdh.dll` `5.2.3790.4471`**
//!   (`srv03_sp2_gdr.090305-1205`, Machine `0x8664`, ImageBase `0x7ff5b170000`,
//!   MSDL key `49B0C91891000`, SHA-256
//!   `fe10d02e44ab03cc7db0911123ad73a14ad3618e5096ebbc04ecb4851fa15180`)
//!   with matching **`pdh.pdb`** (GUID `{E153C1BC-AA19-434D-8672-A65794AB5B97}`,
//!   Age `2`, SHA-256
//!   `c657986eafcc601a59280e10a4f99a4e23605aa5e5122885047a645bab9f10ae`):
//!   - `PdhPlaStartW` (ordinal `113`, RVA `0x654c0`)
//!   - `PdhPlaStartA` (ordinal `112`, RVA `0x6add0`)
//!   - `PdhPlaStopW` (ordinal `115`, RVA `0x65910`)
//!   - `PdhPlaStopA` (ordinal `114`, RVA `0x6afd0`)
//!
//! # Engine design
//! - Live collection ownership is keyed by canonicalized `SysmonLog\Log Queries`
//!   subkey name so `PdhPlaStartW/A`, `PdhPlaStopW/A`, and `is_running(sub)`
//!   always observe live worker state rather than stale registry flags.
//! - Only real local `PLA_COUNTER_LOG` collections targeting CSV (`0`) or TSV
//!   (`1`) files under a safe, existing, non-root guest mount are started.
//!   Unsupported log types (`PLA_TRACE_LOG`, `PLA_ALERT`), formats (BLG/SQL/ETL),
//!   schedules (future `AT`, `AFTER`, rollover, repeat, EOF command, restart),
//!   non-default `Run As` credentials, empty/invalid counter lists, and unsafe
//!   or missing paths are rejected before mutating registry state.
//! - On start, the engine opens a real PDH query, registers every counter from
//!   `"Counter List"`, exclusively creates the formatted log file via
//!   `PdhOpenLogW(..., PDH_LOG_WRITE_ACCESS | PDH_LOG_CREATE_NEW, ...)`, writes
//!   the immediate first sample via `PdhUpdateLogW`, spawns a background
//!   periodic sampler thread honoring `"Sample Interval"`, and rolls back all
//!   resources (closing handles, unlinking the exclusively created file, and
//!   restoring registry values) on any error.
//! - On stop, the engine signals and joins the live sampler thread (which
//!   flushes the log catalog and closes both log and query handles) before
//!   writing the verified Server 2003 SP2 stopped registry state.

use super::super::{
    PdhAddCounterW, PdhCloseLog, PdhCloseQuery, PdhOpenLogW, PdhOpenQueryW,
    PdhUpdateLogFileCatalog, PdhUpdateLogW, ERROR_SUCCESS, PDH_INVALID_ARGUMENT,
    PDH_NOT_IMPLEMENTED,
};
use super::{
    check_local_server, find_collection_key, is_default_runas_user, local_now_filetime,
    map_win32_to_pla_status, read_ansi_opt, read_wide_opt, reg_open, reg_query_dword,
    reg_query_multisz, reg_query_string, reg_query_time, reg_set_dword, reg_set_string,
    reg_set_time, touch_last_modified, PdhPlaGetLogFileNameW, PlaTimeInfo, KEY_ALL_ACCESS,
    MAX_TIME_VALUE, PDH_ACCESS_DENIED, PDH_INSUFFICIENT_BUFFER, PDH_UNKNOWN_LOG_FORMAT, PLA_ALERT,
    PLA_AUTO_MODE_AT, PLA_AUTO_MODE_NONE, PLA_COUNTER_LOG, PLA_FILENAME_CREATEONLY, PLA_TRACE_LOG,
    PLA_TT_DTYPE_DATETIME, PLA_TT_DTYPE_UNITS, PLA_TT_TTYPE_START, PLA_TT_TTYPE_STOP, REG_SZ,
    SYSMONLOG_QUERIES,
};
use crate::advapi32::RegDeleteValueW;
use crate::path;
use crate::strings::to_wide_z;
use crate::types::{HANDLE, LPCSTR, LPCWSTR};
use std::collections::HashMap;
use std::path::{Component, PathBuf};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::thread::JoinHandle;
use std::time::Duration;

// Exact documented `pdhmsg.h` PLA status codes verified in Srv03 SP2 `pdh.dll`.
const PLA_STATUS_MEMORY_ALLOC: i32 = 0xC000_0BBBu32 as i32;
const PLA_STATUS_ALREADY_RUNNING: i32 = 0xC000_0BE9u32 as i32;
const PLA_STATUS_SCHEDULE_ELAPSED: i32 = 0xC000_0BECu32 as i32;
const PLA_STATUS_NOSTART: i32 = 0xC000_0BEDu32 as i32;
const PLA_STATUS_FILEPATH: i32 = 0xC000_0BF0u32 as i32;

const PDH_LOG_WRITE_ACCESS: u32 = 0x0002_0000;
const PDH_LOG_CREATE_NEW: u32 = 0x0000_0001;
const PDH_LOG_OPT_MAX_IS_BYTES: u32 = 0x0400_0000;
const PDH_LOG_TYPE_CSV: u32 = 1;
const PDH_LOG_TYPE_TSV: u32 = 2;

const SLF_DATA_STORE_SIZE_ONE_K: u32 = 0x0004;
const SLF_DATA_STORE_SIZE_ONE_M: u32 = 0x0008;

const DEFAULT_SAMPLE_INTERVAL_MS: u64 = 15_000;
const MAX_SAMPLE_INTERVAL_MS: u64 = 365 * 86_400 * 1_000;

#[derive(Clone, Copy, PartialEq, Eq)]
enum StartGate {
    Waiting,
    Go,
    Abort,
}

struct ActiveCollector {
    running: Arc<AtomicBool>,
    stop_signal: Arc<(Mutex<bool>, Condvar)>,
    thread: Option<JoinHandle<()>>,
}

impl ActiveCollector {
    fn stop_and_join(&mut self) {
        {
            let (lock, cv) = &*self.stop_signal;
            let mut stopped = lock.lock().unwrap();
            *stopped = true;
            cv.notify_all();
        }
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

enum CollectionSlot {
    Starting,
    Running(ActiveCollector),
}

struct SessionTable {
    map: Mutex<HashMap<String, CollectionSlot>>,
    state_cv: Condvar,
}

fn sessions() -> &'static SessionTable {
    static TABLE: OnceLock<SessionTable> = OnceLock::new();
    TABLE.get_or_init(|| SessionTable {
        map: Mutex::new(HashMap::new()),
        state_cv: Condvar::new(),
    })
}

fn canonical_key(sub: &str) -> String {
    sub.to_ascii_lowercase()
}

/// Returns `true` when `sub` (the resolved `SysmonLog\Log Queries` subkey name)
/// has a live collection engine actively starting or sampling in this process.
pub(super) fn is_running(sub: &str) -> bool {
    let key = canonical_key(sub);
    let map = sessions().map.lock().unwrap();
    match map.get(&key) {
        Some(CollectionSlot::Starting) => true,
        Some(CollectionSlot::Running(c)) => c.running.load(Ordering::Acquire),
        None => false,
    }
}

struct StartReservation {
    key: String,
    armed: bool,
}

impl StartReservation {
    fn acquire(key: String) -> Result<Self, i32> {
        loop {
            let dead = {
                let mut map = sessions().map.lock().unwrap();
                match map.get(&key) {
                    Some(CollectionSlot::Starting) => {
                        return Err(PLA_STATUS_ALREADY_RUNNING);
                    }
                    Some(CollectionSlot::Running(c)) if c.running.load(Ordering::Acquire) => {
                        return Err(PLA_STATUS_ALREADY_RUNNING);
                    }
                    Some(CollectionSlot::Running(_)) => match map.remove(&key) {
                        Some(CollectionSlot::Running(c)) => Some(c),
                        _ => None,
                    },
                    None => {
                        map.insert(key.clone(), CollectionSlot::Starting);
                        return Ok(Self { key, armed: true });
                    }
                }
            };
            if let Some(mut old) = dead {
                old.stop_and_join();
            }
        }
    }

    fn commit(mut self, collector: ActiveCollector) {
        let tbl = sessions();
        let mut map = tbl.map.lock().unwrap();
        map.insert(self.key.clone(), CollectionSlot::Running(collector));
        self.armed = false;
        tbl.state_cv.notify_all();
    }
}

impl Drop for StartReservation {
    fn drop(&mut self) {
        if self.armed {
            let tbl = sessions();
            let mut map = tbl.map.lock().unwrap();
            if matches!(map.get(&self.key), Some(CollectionSlot::Starting)) {
                map.remove(&self.key);
                tbl.state_cv.notify_all();
            }
        }
    }
}

fn take_running_collector(key: &str) -> Option<ActiveCollector> {
    let tbl = sessions();
    let mut map = tbl.map.lock().unwrap();
    while matches!(map.get(key), Some(CollectionSlot::Starting)) {
        map = tbl.state_cv.wait(map).unwrap();
    }
    match map.remove(key) {
        Some(CollectionSlot::Running(c)) => Some(c),
        _ => None,
    }
}

struct QueryGuard(Option<usize>);

impl QueryGuard {
    fn disarm(&mut self) {
        self.0 = None;
    }
}

impl Drop for QueryGuard {
    fn drop(&mut self) {
        if let Some(q) = self.0.take() {
            unsafe {
                let _ = PdhCloseQuery(q);
            }
        }
    }
}

struct LogCreationGuard {
    handle: Option<usize>,
    host_path: PathBuf,
}

impl LogCreationGuard {
    fn disarm(&mut self) {
        self.handle = None;
    }
}

impl Drop for LogCreationGuard {
    fn drop(&mut self) {
        if let Some(h) = self.handle.take() {
            unsafe {
                let _ = PdhCloseLog(h, 1);
            }
            let _ = std::fs::remove_file(&self.host_path);
        }
    }
}

struct WorkerGateGuard {
    gate: Arc<(Mutex<StartGate>, Condvar)>,
    thread: Option<JoinHandle<()>>,
}

impl WorkerGateGuard {
    fn disarm_take_thread(&mut self) -> JoinHandle<()> {
        self.thread.take().expect("worker thread already taken")
    }
}

impl Drop for WorkerGateGuard {
    fn drop(&mut self) {
        if let Some(handle) = self.thread.take() {
            {
                let (lock, cv) = &*self.gate;
                let mut st = lock.lock().unwrap();
                *st = StartGate::Abort;
                cv.notify_all();
            }
            let _ = handle.join();
        }
    }
}

fn next_serial_number(cur: u32) -> u32 {
    if cur == 0 || cur >= 999_999 {
        1
    } else {
        cur + 1
    }
}

unsafe fn parse_file_format(hkey: HANDLE) -> Result<(u32, &'static str), i32> {
    let fmt = reg_query_dword(hkey, "Log File Type").unwrap_or(2);
    match fmt {
        0 => Ok((PDH_LOG_TYPE_CSV, ".csv")),
        1 => Ok((PDH_LOG_TYPE_TSV, ".tsv")),
        2 | 3 | 6 => Err(PDH_NOT_IMPLEMENTED),
        _ => Err(PDH_UNKNOWN_LOG_FORMAT),
    }
}

unsafe fn parse_max_size(hkey: HANDLE) -> Result<(u32, u32), i32> {
    let attrs = reg_query_dword(hkey, "Data Store Attributes").unwrap_or(0);
    let supported = SLF_DATA_STORE_SIZE_ONE_K | SLF_DATA_STORE_SIZE_ONE_M;
    if attrs & !supported != 0 {
        return Err(PDH_NOT_IMPLEMENTED);
    }
    if (attrs & SLF_DATA_STORE_SIZE_ONE_K != 0) && (attrs & SLF_DATA_STORE_SIZE_ONE_M != 0) {
        return Err(PDH_INVALID_ARGUMENT);
    }
    let raw = reg_query_dword(hkey, "Log File Max Size").unwrap_or(0);
    if raw == 0 || raw == u32::MAX {
        return Ok((0, 0));
    }
    if attrs & SLF_DATA_STORE_SIZE_ONE_K != 0 {
        Ok((raw.saturating_mul(1024), PDH_LOG_OPT_MAX_IS_BYTES))
    } else {
        Ok((raw, 0))
    }
}

unsafe fn parse_sample_interval(hkey: HANDLE) -> Result<Duration, i32> {
    let Some(ti) = reg_query_time(hkey, "Sample Interval") else {
        return Ok(Duration::from_millis(DEFAULT_SAMPLE_INTERVAL_MS));
    };
    if ti.w_data_type != PLA_TT_DTYPE_UNITS || ti.raw_lo == 0 {
        return Err(PDH_INVALID_ARGUMENT);
    }
    let unit_secs: u64 = match ti.raw_hi {
        1 => 1,
        2 => 60,
        3 => 3_600,
        4 => 86_400,
        _ => return Err(PDH_INVALID_ARGUMENT),
    };
    let ms = (ti.raw_lo as u64)
        .checked_mul(unit_secs)
        .and_then(|s| s.checked_mul(1_000))
        .ok_or(PDH_INVALID_ARGUMENT)?;
    if ms == 0 || ms > MAX_SAMPLE_INTERVAL_MS {
        return Err(PDH_INVALID_ARGUMENT);
    }
    Ok(Duration::from_millis(ms))
}

unsafe fn validate_schedules(hkey: HANDLE) -> Result<(), i32> {
    if let Some(stop_ti) = reg_query_time(hkey, "Stop") {
        if stop_ti.dw_auto_mode == PLA_AUTO_MODE_AT {
            if stop_ti.w_data_type != PLA_TT_DTYPE_DATETIME || stop_ti.datetime() <= 0 {
                return Err(PDH_INVALID_ARGUMENT);
            }
            let now = local_now_filetime();
            if now > stop_ti.datetime() {
                return Err(PLA_STATUS_SCHEDULE_ELAPSED);
            }
            return Err(PDH_NOT_IMPLEMENTED);
        } else if stop_ti.dw_auto_mode != PLA_AUTO_MODE_NONE {
            return Err(PDH_NOT_IMPLEMENTED);
        }
    }
    if let Some(rep) = reg_query_time(hkey, "Repeat Schedule") {
        if rep.dw_auto_mode != PLA_AUTO_MODE_NONE {
            return Err(PDH_NOT_IMPLEMENTED);
        }
    }
    if let Some(cn) = reg_query_time(hkey, "Create New File") {
        if cn.dw_auto_mode != PLA_AUTO_MODE_NONE {
            return Err(PDH_NOT_IMPLEMENTED);
        }
    }
    if let Some(eof) = reg_query_string(hkey, "EOF Command File") {
        if !eof.trim().is_empty() {
            return Err(PDH_NOT_IMPLEMENTED);
        }
    }
    if reg_query_dword(hkey, "Restart").unwrap_or(0) != 0 {
        return Err(PDH_NOT_IMPLEMENTED);
    }
    Ok(())
}

unsafe fn validate_raw_path_fields(hkey: HANDLE) -> Result<(), i32> {
    if let Some(folder) = reg_query_string(hkey, "Log File Folder") {
        if !folder.is_empty() {
            if path::is_unc_path(&folder)
                || path::is_volume_guid_path(&folder)
                || folder.starts_with(r"\\")
                || folder.starts_with("//")
                || folder.len() < 3
            {
                return Err(PLA_STATUS_FILEPATH);
            }
            let bytes = folder.as_bytes();
            if !bytes[0].is_ascii_alphabetic()
                || bytes[1] != b':'
                || (bytes[2] != b'\\' && bytes[2] != b'/')
            {
                return Err(PLA_STATUS_FILEPATH);
            }
            let tail = folder[3..].trim_end_matches(['\\', '/']);
            if !tail.is_empty()
                && tail
                    .split(['\\', '/'])
                    .any(|seg| seg.is_empty() || seg == "." || seg == "..")
            {
                return Err(PLA_STATUS_FILEPATH);
            }
        }
    }
    if let Some(base) = reg_query_string(hkey, "Log File Base Name") {
        if !base.is_empty()
            && (base.contains(['\\', '/', ':']) || base == "." || base == ".." || base.contains(".."))
        {
            return Err(PLA_STATUS_FILEPATH);
        }
    }
    Ok(())
}

unsafe fn format_collection_log_path(name: &str, server: Option<&str>) -> Result<String, i32> {
    let name_w = to_wide_z(name);
    let server_w = server.map(to_wide_z);
    let server_ptr = server_w.as_ref().map_or(null(), |v| v.as_ptr());

    let mut cch: u32 = 0;
    let probe_rc = PdhPlaGetLogFileNameW(
        name_w.as_ptr(),
        server_ptr,
        null(),
        PLA_FILENAME_CREATEONLY,
        &mut cch,
        null_mut(),
    );
    if probe_rc != ERROR_SUCCESS && probe_rc != PDH_INSUFFICIENT_BUFFER {
        return Err(probe_rc);
    }
    if cch <= 1 || cch > 32_768 {
        return Err(PLA_STATUS_FILEPATH);
    }
    let mut buf = vec![0u16; cch as usize];
    let mut out_cch = cch;
    let rc = PdhPlaGetLogFileNameW(
        name_w.as_ptr(),
        server_ptr,
        null(),
        PLA_FILENAME_CREATEONLY,
        &mut out_cch,
        buf.as_mut_ptr(),
    );
    if rc != ERROR_SUCCESS {
        return Err(rc);
    }
    let len = buf.iter().position(|&u| u == 0).unwrap_or(buf.len());
    String::from_utf16(&buf[..len]).map_err(|_| PLA_STATUS_FILEPATH)
}

fn validate_local_log_path(guest_path: &str, expected_ext: &str) -> Result<PathBuf, i32> {
    if guest_path.is_empty()
        || path::is_unc_path(guest_path)
        || path::is_volume_guid_path(guest_path)
        || guest_path.starts_with(r"\\")
        || guest_path.starts_with("//")
    {
        return Err(PLA_STATUS_FILEPATH);
    }
    if guest_path
        .get(..4)
        .is_some_and(|p| p.eq_ignore_ascii_case("SQL:"))
    {
        return Err(PLA_STATUS_FILEPATH);
    }
    let bytes = guest_path.as_bytes();
    if bytes.len() < 4 || !bytes[0].is_ascii_alphabetic() || bytes[1] != b':' || bytes[2] != b'\\' {
        return Err(PLA_STATUS_FILEPATH);
    }
    if !guest_path
        .to_ascii_lowercase()
        .ends_with(expected_ext)
    {
        return Err(PLA_STATUS_FILEPATH);
    }

    let mut seg_count = 0usize;
    for seg in guest_path[3..].split(['\\', '/']) {
        seg_count += 1;
        if seg.is_empty()
            || seg == "."
            || seg == ".."
            || seg.contains([':', '*', '?', '"', '<', '>', '|'])
            || seg.chars().any(char::is_control)
            || seg.ends_with(['.', ' '])
            || path::device_name(seg).is_some()
        {
            return Err(PLA_STATUS_FILEPATH);
        }
    }
    if seg_count == 0 {
        return Err(PLA_STATUS_FILEPATH);
    }

    let (_, mount) = path::list_mounts()
        .into_iter()
        .find(|(prefix, _)| {
            guest_path
                .get(..prefix.len())
                .is_some_and(|p| p.eq_ignore_ascii_case(prefix))
                && (guest_path.len() == prefix.len()
                    || guest_path.as_bytes()[prefix.len()] == b'\\')
        })
        .ok_or(PLA_STATUS_FILEPATH)?;

    let root = mount.canonicalize().map_err(|_| PLA_STATUS_FILEPATH)?;
    if !mount.is_absolute()
        || root.parent().is_none()
        || path::is_host_private_keystore_path(&root)
    {
        return Err(PLA_STATUS_FILEPATH);
    }

    let host = path::to_host(guest_path).ok_or(PLA_STATUS_FILEPATH)?;
    let suffix = host.strip_prefix(&mount).map_err(|_| PLA_STATUS_FILEPATH)?;
    let mut out = root;
    for part in suffix.components() {
        let Component::Normal(part) = part else {
            return Err(PLA_STATUS_FILEPATH);
        };
        out.push(part);
        if out.symlink_metadata().is_ok_and(|m| m.is_symlink()) {
            return Err(PLA_STATUS_FILEPATH);
        }
    }

    if path::is_host_private_keystore_path(&out) || path::is_protected_host_open_for_write(&out) {
        return Err(PLA_STATUS_FILEPATH);
    }

    let parent = out.parent().ok_or(PLA_STATUS_FILEPATH)?;
    let pmeta = std::fs::symlink_metadata(parent).map_err(|_| PLA_STATUS_FILEPATH)?;
    if !pmeta.is_dir() || pmeta.is_symlink() {
        return Err(PLA_STATUS_FILEPATH);
    }

    Ok(out)
}

unsafe fn restore_opt_time(hkey: HANDLE, name: &str, prev: Option<PlaTimeInfo>) {
    match prev {
        Some(t) => {
            let _ = reg_set_time(hkey, name, t);
        }
        None => {
            let w = to_wide_z(name);
            let _ = RegDeleteValueW(hkey, w.as_ptr());
        }
    }
}

unsafe fn restore_opt_string(hkey: HANDLE, name: &str, prev: Option<String>) {
    match prev {
        Some(s) => {
            let _ = reg_set_string(hkey, name, &s, REG_SZ);
        }
        None => {
            let w = to_wide_z(name);
            let _ = RegDeleteValueW(hkey, w.as_ptr());
        }
    }
}

unsafe fn restore_opt_dword(hkey: HANDLE, name: &str, prev: Option<u32>) {
    match prev {
        Some(v) => {
            let _ = reg_set_dword(hkey, name, v);
        }
        None => {
            let w = to_wide_z(name);
            let _ = RegDeleteValueW(hkey, w.as_ptr());
        }
    }
}

fn collector_worker_loop(
    h_log: usize,
    sub_owned: String,
    interval: Duration,
    gate: Arc<(Mutex<StartGate>, Condvar)>,
    stop_signal: Arc<(Mutex<bool>, Condvar)>,
    running: Arc<AtomicBool>,
) {
    let start_decision = {
        let (lock, cv) = &*gate;
        let mut st = lock.lock().unwrap();
        while *st == StartGate::Waiting {
            st = cv.wait(st).unwrap();
        }
        *st
    };
    if start_decision != StartGate::Go {
        running.store(false, Ordering::Release);
        return;
    }

    let mut self_stopped = false;
    loop {
        let (lock, cv) = &*stop_signal;
        let guard = lock.lock().unwrap();
        let (guard, _) = cv
            .wait_timeout_while(guard, interval, |stopped| !*stopped)
            .unwrap();
        if *guard {
            break;
        }
        drop(guard);

        let tick_rc = unsafe { PdhUpdateLogW(h_log, null()) };
        if tick_rc != ERROR_SUCCESS {
            self_stopped = true;
            break;
        }
    }

    unsafe {
        let _ = PdhUpdateLogFileCatalog(h_log);
        let _ = PdhCloseLog(h_log, 1);
    }

    if self_stopped {
        unsafe {
            let full = format!("{SYSMONLOG_QUERIES}\\{sub_owned}");
            if let Ok(k) = reg_open(&full, KEY_ALL_ACCESS) {
                let _ = reg_set_dword(k.0, "Current State", 0);
                let _ = touch_last_modified(k.0);
            }
        }
    }

    running.store(false, Ordering::Release);
}

unsafe fn start_collection(name: &str, server: Option<&str>) -> i32 {
    let (sub, key) = match find_collection_key(name, KEY_ALL_ACCESS) {
        Ok(v) => v,
        Err(e) => return e,
    };

    let canon = canonical_key(&sub);
    let reservation = match StartReservation::acquire(canon) {
        Ok(r) => r,
        Err(e) => return e,
    };

    // 1. Validate collection type, format, credentials, schedules, interval, size, counters, and path.
    let log_type = reg_query_dword(key.0, "Log Type").unwrap_or(PLA_COUNTER_LOG);
    match log_type {
        PLA_COUNTER_LOG => {}
        PLA_TRACE_LOG | PLA_ALERT => return PDH_NOT_IMPLEMENTED,
        _ => return PDH_INVALID_ARGUMENT,
    }

    let (pdh_log_type, expected_ext) = match parse_file_format(key.0) {
        Ok(v) => v,
        Err(e) => return e,
    };

    let run_as = reg_query_string(key.0, "Run As").unwrap_or_default();
    if !is_default_runas_user(Some(&run_as)) {
        return PDH_ACCESS_DENIED;
    }

    if let Err(e) = validate_schedules(key.0) {
        return e;
    }

    let (pdh_max_size, pdh_opts) = match parse_max_size(key.0) {
        Ok(v) => v,
        Err(e) => return e,
    };

    let interval = match parse_sample_interval(key.0) {
        Ok(d) => d,
        Err(e) => return e,
    };

    let counters = reg_query_multisz(key.0, "Counter List").unwrap_or_default();
    if counters.is_empty() {
        return PLA_STATUS_NOSTART;
    }

    if let Err(e) = validate_raw_path_fields(key.0) {
        return e;
    }

    let guest_path = match format_collection_log_path(name, server) {
        Ok(p) => p,
        Err(e) => return e,
    };

    let host_path = match validate_local_log_path(&guest_path, expected_ext) {
        Ok(p) => p,
        Err(e) => return e,
    };

    // 2. Open a real local PDH query and register every configured counter.
    let mut h_query: usize = 0;
    let q_rc = PdhOpenQueryW(null(), 0, &mut h_query);
    if q_rc != ERROR_SUCCESS {
        return q_rc;
    }
    let mut query_guard = QueryGuard(Some(h_query));

    for counter in &counters {
        let cw = to_wide_z(counter);
        let mut h_counter: usize = 0;
        let c_rc = PdhAddCounterW(h_query, cw.as_ptr(), 0, &mut h_counter);
        if c_rc != ERROR_SUCCESS {
            return c_rc;
        }
    }

    // 3. Exclusively create the target CSV/TSV log file (O_CREAT | O_EXCL | O_NOFOLLOW_ANY).
    let path_w = to_wide_z(&guest_path);
    let mut log_type_io = pdh_log_type;
    let mut h_log: usize = 0;
    let open_flags = PDH_LOG_WRITE_ACCESS | PDH_LOG_CREATE_NEW | pdh_opts;
    let open_rc = PdhOpenLogW(
        path_w.as_ptr(),
        open_flags,
        &mut log_type_io,
        h_query,
        pdh_max_size,
        null(),
        &mut h_log,
    );
    if open_rc != ERROR_SUCCESS {
        return open_rc;
    }
    query_guard.disarm();
    let mut log_guard = LogCreationGuard {
        handle: Some(h_log),
        host_path,
    };

    // 4. Write the immediate first real sample synchronously before transitioning state.
    let sample_rc = PdhUpdateLogW(h_log, null());
    if sample_rc != ERROR_SUCCESS {
        return sample_rc;
    }

    // 5. Spawn the periodic sampling worker gated behind `StartGate` so registry
    //    failures cleanly abort without leaving a running thread or partial file.
    let gate = Arc::new((Mutex::new(StartGate::Waiting), Condvar::new()));
    let stop_signal = Arc::new((Mutex::new(false), Condvar::new()));
    let running = Arc::new(AtomicBool::new(true));

    let gate_w = Arc::clone(&gate);
    let stop_w = Arc::clone(&stop_signal);
    let running_w = Arc::clone(&running);
    let sub_owned = sub.clone();

    let spawn_res = std::thread::Builder::new()
        .name(format!("PLA {}", sub))
        .spawn(move || {
            collector_worker_loop(h_log, sub_owned, interval, gate_w, stop_w, running_w);
        });

    let Ok(thread_handle) = spawn_res else {
        return PLA_STATUS_MEMORY_ALLOC;
    };
    let mut worker_guard = WorkerGateGuard {
        gate: Arc::clone(&gate),
        thread: Some(thread_handle),
    };

    // 6. Snapshot prior registry state and apply verified Srv03 SP2 start transition.
    let prev_repeat = reg_query_time(key.0, "Repeat Schedule");
    let prev_start = reg_query_time(key.0, "Start");
    let prev_stop = reg_query_time(key.0, "Stop");
    let prev_cur_file = reg_query_string(key.0, "Current Log File Name");
    let prev_serial = reg_query_dword(key.0, "Log File Serial Number");
    let prev_state = reg_query_dword(key.0, "Current State");
    let auto_format = reg_query_dword(key.0, "Log File Auto Format").unwrap_or(u32::MAX);

    let reg_res = reg_set_time(key.0, "Repeat Schedule", PlaTimeInfo::default())
        .and_then(|_| {
            reg_set_time(
                key.0,
                "Start",
                PlaTimeInfo::from_datetime(PLA_TT_TTYPE_START, PLA_AUTO_MODE_NONE, 0),
            )
        })
        .and_then(|_| {
            reg_set_time(
                key.0,
                "Stop",
                PlaTimeInfo::from_datetime(PLA_TT_TTYPE_STOP, PLA_AUTO_MODE_NONE, MAX_TIME_VALUE),
            )
        })
        .and_then(|_| reg_set_string(key.0, "Current Log File Name", &guest_path, REG_SZ))
        .and_then(|_| {
            if auto_format == 1 {
                let next = next_serial_number(prev_serial.unwrap_or(1));
                reg_set_dword(key.0, "Log File Serial Number", next)
            } else {
                Ok(())
            }
        })
        .and_then(|_| reg_set_dword(key.0, "Current State", 1));

    if let Err(e) = reg_res {
        restore_opt_time(key.0, "Repeat Schedule", prev_repeat);
        restore_opt_time(key.0, "Start", prev_start);
        restore_opt_time(key.0, "Stop", prev_stop);
        restore_opt_string(key.0, "Current Log File Name", prev_cur_file);
        restore_opt_dword(key.0, "Log File Serial Number", prev_serial);
        restore_opt_dword(key.0, "Current State", prev_state);
        return map_win32_to_pla_status(e);
    }

    let _ = touch_last_modified(key.0);

    // 7. Commit live ownership before releasing the worker thread.
    log_guard.disarm();
    let thread = worker_guard.disarm_take_thread();
    reservation.commit(ActiveCollector {
        running,
        stop_signal,
        thread: Some(thread),
    });

    {
        let (lock, cv) = &*gate;
        let mut st = lock.lock().unwrap();
        *st = StartGate::Go;
        cv.notify_all();
    }

    ERROR_SUCCESS
}

unsafe fn stop_collection(name: &str) -> i32 {
    let (sub, key) = match find_collection_key(name, KEY_ALL_ACCESS) {
        Ok(v) => v,
        Err(e) => return e,
    };

    let canon = canonical_key(&sub);
    if let Some(mut collector) = take_running_collector(&canon) {
        collector.stop_and_join();
    }

    // Verified Srv03 SP2 stop transitions (`0x659a0..0x65b00`).
    if let Err(e) = reg_set_dword(key.0, "Current State", 0) {
        return map_win32_to_pla_status(e);
    }
    if reg_query_dword(key.0, "Restart").unwrap_or(0) != 0 {
        let _ = reg_set_dword(key.0, "Restart", 0);
    }
    let _ = reg_set_time(key.0, "Repeat Schedule", PlaTimeInfo::default());
    let _ = reg_set_time(
        key.0,
        "Stop",
        PlaTimeInfo::from_datetime(PLA_TT_TTYPE_STOP, PLA_AUTO_MODE_NONE, 0),
    );
    if reg_query_time(key.0, "Start").is_some_and(|t| t.dw_auto_mode == PLA_AUTO_MODE_NONE) {
        let _ = reg_set_time(
            key.0,
            "Start",
            PlaTimeInfo::from_datetime(PLA_TT_TTYPE_START, PLA_AUTO_MODE_NONE, MAX_TIME_VALUE),
        );
    }
    let _ = touch_last_modified(key.0);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn PdhPlaStartW(sz_name: LPCWSTR, sz_server: LPCWSTR) -> i32 {
    let name = match read_wide_opt(sz_name) {
        Ok(Some(s)) if !s.is_empty() => s,
        _ => return PDH_INVALID_ARGUMENT,
    };
    let server = match read_wide_opt(sz_server) {
        Ok(s) => s,
        Err(e) => return e,
    };
    if let Err(e) = check_local_server(server.as_deref()) {
        return e;
    }
    start_collection(&name, server.as_deref())
}

pub unsafe extern "win64" fn PdhPlaStartA(sz_name: LPCSTR, sz_server: LPCSTR) -> i32 {
    let name = match read_ansi_opt(sz_name) {
        Ok(Some(s)) if !s.is_empty() => s,
        _ => return PDH_INVALID_ARGUMENT,
    };
    let server = match read_ansi_opt(sz_server) {
        Ok(s) => s,
        Err(e) => return e,
    };
    let name_w = to_wide_z(&name);
    let server_w = server.as_deref().map(to_wide_z);
    PdhPlaStartW(
        name_w.as_ptr(),
        server_w.as_ref().map_or(null(), |v| v.as_ptr()),
    )
}

pub unsafe extern "win64" fn PdhPlaStopW(sz_name: LPCWSTR, sz_server: LPCWSTR) -> i32 {
    let name = match read_wide_opt(sz_name) {
        Ok(Some(s)) if !s.is_empty() => s,
        _ => return PDH_INVALID_ARGUMENT,
    };
    let server = match read_wide_opt(sz_server) {
        Ok(s) => s,
        Err(e) => return e,
    };
    if let Err(e) = check_local_server(server.as_deref()) {
        return e;
    }
    stop_collection(&name)
}

pub unsafe extern "win64" fn PdhPlaStopA(sz_name: LPCSTR, sz_server: LPCSTR) -> i32 {
    let name = match read_ansi_opt(sz_name) {
        Ok(Some(s)) if !s.is_empty() => s,
        _ => return PDH_INVALID_ARGUMENT,
    };
    let server = match read_ansi_opt(sz_server) {
        Ok(s) => s,
        Err(e) => return e,
    };
    let name_w = to_wide_z(&name);
    let server_w = server.as_deref().map(to_wide_z);
    PdhPlaStopW(
        name_w.as_ptr(),
        server_w.as_ref().map_or(null(), |v| v.as_ptr()),
    )
}

#[cfg(test)]
mod tests {
    use super::super::super::{
        sources, PdhGetDataSourceTimeRangeH, PdhGetLogFileTypeW, PDH_CSTATUS_NO_MACHINE,
        PDH_CSTATUS_NO_OBJECT, PDH_MORE_DATA,
    };
    use super::super::{
        PdhListLogFileHeaderW, PdhPlaCreateW, PdhPlaDeleteW, PdhPlaGetInfoW,
        PdhPlaRemoveAllItemsW, PdhPlaScheduleW, PdhPlaSetInfoW, PDH_PLA_INFO_SIZE_X64,
        PDH_TIME_INFO_SIZE, PLA_AUTO_MODE_AFTER, PLA_AUTO_MODE_CALENDAR, PLA_FILENAME_CURRENTLOG,
        PLA_INFO_FLAG_AUTOFORMAT, PLA_INFO_FLAG_COUNTERS, PLA_INFO_FLAG_CREATENEWFILE,
        PLA_INFO_FLAG_DATASTORE, PLA_INFO_FLAG_DEFAULTDIR, PLA_INFO_FLAG_EOFCMD,
        PLA_INFO_FLAG_FILENAME, PLA_INFO_FLAG_FORMAT, PLA_INFO_FLAG_INTERVAL,
        PLA_INFO_FLAG_MAXSIZE, PLA_INFO_FLAG_REPEAT, PLA_INFO_FLAG_SERIAL, PLA_INFO_FLAG_TYPE,
        PLA_TIME_INFO_SIZE,
    };
    use super::*;
    use std::sync::atomic::AtomicU32;

    const PLA_STATUS_NOT_FOUND: i32 = 0xC000_0BEBu32 as i32;
    const PDH_LOG_READ_ACCESS: u32 = 0x0001_0000;
    const PDH_LOG_OPEN_EXISTING: u32 = 0x0000_0004;

    fn unique_tag(prefix: &str) -> String {
        static SEQ: AtomicU32 = AtomicU32::new(1);
        let id = SEQ.fetch_add(1, Ordering::Relaxed);
        format!("{prefix}_{}_{}", std::process::id(), id)
    }

    struct CollectionCleanup {
        name: String,
    }

    impl Drop for CollectionCleanup {
        fn drop(&mut self) {
            unsafe {
                let w = to_wide_z(&self.name);
                let _ = PdhPlaStopW(w.as_ptr(), null());
                let _ = PdhPlaDeleteW(w.as_ptr(), null());
            }
        }
    }

    struct DirCleanup(PathBuf);

    impl Drop for DirCleanup {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    unsafe fn create_counter_collection(
        name: &str,
        folder: &str,
        base: &str,
        file_format: u32,
        auto_format: u32,
        serial: u32,
        interval_secs: u32,
        counters: &[&str],
    ) {
        let name_w = to_wide_z(name);
        let dir_w = to_wide_z(folder);
        let base_w = to_wide_z(base);
        let mut c_msz = Vec::<u16>::new();
        for c in counters {
            c_msz.extend(c.encode_utf16());
            c_msz.push(0);
        }
        if c_msz.is_empty() {
            c_msz.push(0);
        }
        c_msz.push(0);

        let mut info = [0u8; PDH_PLA_INFO_SIZE_X64];
        let p = info.as_mut_ptr();
        let mut mask = PLA_INFO_FLAG_TYPE
            | PLA_INFO_FLAG_FORMAT
            | PLA_INFO_FLAG_AUTOFORMAT
            | PLA_INFO_FLAG_SERIAL
            | PLA_INFO_FLAG_DEFAULTDIR
            | PLA_INFO_FLAG_FILENAME
            | PLA_INFO_FLAG_COUNTERS;
        if interval_secs > 0 {
            mask |= PLA_INFO_FLAG_INTERVAL;
            let iv = PlaTimeInfo::from_units(0, 0, interval_secs, 1).to_bytes();
            std::ptr::copy_nonoverlapping(iv.as_ptr(), p.add(0xE0), PLA_TIME_INFO_SIZE);
        }
        p.add(0x00).cast::<u32>().write_unaligned(mask);
        p.add(0x18).cast::<u32>().write_unaligned(PLA_COUNTER_LOG);
        p.add(0x30)
            .cast::<usize>()
            .write_unaligned(dir_w.as_ptr() as usize);
        p.add(0x38)
            .cast::<usize>()
            .write_unaligned(base_w.as_ptr() as usize);
        p.add(0x48).cast::<u32>().write_unaligned(file_format);
        p.add(0x4C).cast::<u32>().write_unaligned(auto_format);
        p.add(0x50).cast::<u32>().write_unaligned(serial);
        p.add(0xC0)
            .cast::<usize>()
            .write_unaligned(c_msz.as_ptr() as usize);
        assert_eq!(PdhPlaCreateW(name_w.as_ptr(), null(), p), ERROR_SUCCESS);
    }

    unsafe fn current_log_file_name(name: &str) -> String {
        let name_w = to_wide_z(name);
        let mut cch = 0u32;
        assert_eq!(
            PdhPlaGetLogFileNameW(
                name_w.as_ptr(),
                null(),
                null(),
                PLA_FILENAME_CURRENTLOG,
                &mut cch,
                null_mut()
            ),
            PDH_INSUFFICIENT_BUFFER
        );
        let mut buf = vec![0u16; cch as usize];
        let mut out = cch;
        assert_eq!(
            PdhPlaGetLogFileNameW(
                name_w.as_ptr(),
                null(),
                null(),
                PLA_FILENAME_CURRENTLOG,
                &mut out,
                buf.as_mut_ptr()
            ),
            ERROR_SUCCESS
        );
        let len = buf.iter().position(|&u| u == 0).unwrap_or(buf.len());
        String::from_utf16_lossy(&buf[..len])
    }

    unsafe fn query_collection_state(name: &str) -> u32 {
        let name_w = to_wide_z(name);
        let mut sz = 0u32;
        assert_eq!(
            PdhPlaGetInfoW(name_w.as_ptr(), null(), &mut sz, null_mut()),
            ERROR_SUCCESS
        );
        let mut buf = vec![0u8; (sz as usize).max(PDH_PLA_INFO_SIZE_X64)];
        assert_eq!(
            PdhPlaGetInfoW(name_w.as_ptr(), null(), &mut sz, buf.as_mut_ptr()),
            ERROR_SUCCESS
        );
        buf.as_ptr().add(0xA8).cast::<u32>().read_unaligned()
    }

    #[test]
    fn pla_collect102_csv_immediate_and_periodic_round_trip() {
        unsafe {
            let tag = unique_tag("pdh-collect102-csv");
            let root = std::env::temp_dir().join(&tag);
            std::fs::create_dir(&root).unwrap();
            let _dir_guard = DirCleanup(root.clone());
            let _mount = crate::path::tests::scoped_mount_for_test(r"S:\", &root);

            let cname = unique_tag("Collect102Csv");
            let _col_guard = CollectionCleanup {
                name: cname.clone(),
            };
            create_counter_collection(
                &cname,
                r"S:\",
                "metrics",
                0, // CSV
                1, // nnnnnn serial
                1,
                1, // 1-second interval
                &[r"\Memory\Available Bytes", r"\System\System Up Time"],
            );

            let cname_w = to_wide_z(&cname);
            let cname_a = format!("{cname}\0");
            assert!(!is_running(&cname));
            assert_eq!(query_collection_state(&cname), 0);

            assert_eq!(PdhPlaStartW(cname_w.as_ptr(), null()), ERROR_SUCCESS);
            assert!(is_running(&cname));
            assert!(is_running(&cname.to_ascii_uppercase()));
            assert_eq!(query_collection_state(&cname), 1);

            // Duplicate start (wide or ANSI) must report already running.
            assert_eq!(
                PdhPlaStartW(cname_w.as_ptr(), null()),
                PLA_STATUS_ALREADY_RUNNING
            );
            assert_eq!(
                PdhPlaStartA(cname_a.as_ptr(), null()),
                PLA_STATUS_ALREADY_RUNNING
            );

            let cur_log = current_log_file_name(&cname);
            assert_eq!(cur_log, r"S:\metrics_000001.csv");
            let first_disk = root.join("metrics_000001.csv");
            assert!(first_disk.is_file());
            let initial_text = std::fs::read_to_string(&first_disk).unwrap();
            assert!(initial_text.starts_with("\"(PDH-CSV 4.0)"));
            assert!(initial_text.lines().count() >= 2);

            // Wait across one 1-second tick for at least one periodic sample.
            std::thread::sleep(Duration::from_millis(1_250));

            assert_eq!(PdhPlaStopW(cname_w.as_ptr(), null()), ERROR_SUCCESS);
            assert!(!is_running(&cname));
            assert_eq!(query_collection_state(&cname), 0);

            // Second stop on an already-stopped collection succeeds cleanly.
            assert_eq!(PdhPlaStopW(cname_w.as_ptr(), null()), ERROR_SUCCESS);

            // Read back the CSV via real PDH APIs.
            let first_w = to_wide_z(&cur_log);
            let mut ftype = 0u32;
            assert_eq!(PdhGetLogFileTypeW(first_w.as_ptr(), &mut ftype), ERROR_SUCCESS);
            assert_eq!(ftype, PDH_LOG_TYPE_CSV);

            let mut h_read = 0usize;
            let mut rtype = 0u32;
            assert_eq!(
                PdhOpenLogW(
                    first_w.as_ptr(),
                    PDH_LOG_READ_ACCESS | PDH_LOG_OPEN_EXISTING,
                    &mut rtype,
                    0,
                    0,
                    null(),
                    &mut h_read
                ),
                ERROR_SUCCESS
            );
            let mut entries = 0u32;
            let mut ti = [0u8; PDH_TIME_INFO_SIZE];
            let mut ti_sz = PDH_TIME_INFO_SIZE as u32;
            assert_eq!(
                PdhGetDataSourceTimeRangeH(h_read, &mut entries, ti.as_mut_ptr(), &mut ti_sz),
                ERROR_SUCCESS
            );
            let sample_count = u32::from_le_bytes(ti[16..20].try_into().unwrap());
            assert!(
                sample_count >= 2,
                "expected immediate + periodic samples, got {sample_count}"
            );
            assert_eq!(PdhCloseLog(h_read, 0), ERROR_SUCCESS);

            let mut hdr_cch = 0u32;
            assert_eq!(
                PdhListLogFileHeaderW(first_w.as_ptr(), null_mut(), &mut hdr_cch),
                PDH_MORE_DATA
            );
            let mut hdr_buf = vec![0u16; hdr_cch as usize];
            assert_eq!(
                PdhListLogFileHeaderW(first_w.as_ptr(), hdr_buf.as_mut_ptr(), &mut hdr_cch),
                ERROR_SUCCESS
            );
            let hdr_joined = String::from_utf16_lossy(&hdr_buf).to_ascii_lowercase();
            assert!(hdr_joined.contains("available bytes"));
            assert!(hdr_joined.contains("system up time"));

            // Second run via ANSI exports advances serial to 000002.
            assert_eq!(PdhPlaStartA(cname_a.as_ptr(), null()), ERROR_SUCCESS);
            assert!(is_running(&cname));
            assert_eq!(current_log_file_name(&cname), r"S:\metrics_000002.csv");
            assert_eq!(PdhPlaStopA(cname_a.as_ptr(), null()), ERROR_SUCCESS);
            assert!(!is_running(&cname));
            assert!(root.join("metrics_000002.csv").is_file());
        }
    }

    #[test]
    fn pla_collect102_tsv_exclusive_creation_and_error_cleanup() {
        unsafe {
            let tag = unique_tag("pdh-collect102-tsv");
            let root = std::env::temp_dir().join(&tag);
            std::fs::create_dir(&root).unwrap();
            let _dir_guard = DirCleanup(root.clone());
            let _mount = crate::path::tests::scoped_mount_for_test(r"S:\", &root);

            let cname = unique_tag("Collect102Tsv");
            let _col_guard = CollectionCleanup {
                name: cname.clone(),
            };
            create_counter_collection(
                &cname,
                r"S:\",
                "fixed",
                1,        // TSV
                u32::MAX, // fixed name, no suffix
                1,
                1,
                &[r"\Memory\Available MBytes"],
            );

            let cname_w = to_wide_z(&cname);
            assert_eq!(PdhPlaStartW(cname_w.as_ptr(), null()), ERROR_SUCCESS);
            assert_eq!(current_log_file_name(&cname), r"S:\fixed.tsv");
            assert_eq!(PdhPlaStopW(cname_w.as_ptr(), null()), ERROR_SUCCESS);

            let tsv_disk = root.join("fixed.tsv");
            let tsv_before = std::fs::read_to_string(&tsv_disk).unwrap();
            assert!(tsv_before.starts_with("\"(PDH-TSV 4.0)"));
            assert!(tsv_before.contains('\t'));

            let mut ftype = 0u32;
            assert_eq!(
                PdhGetLogFileTypeW(to_wide_z(r"S:\fixed.tsv").as_ptr(), &mut ftype),
                ERROR_SUCCESS
            );
            assert_eq!(ftype, PDH_LOG_TYPE_TSV);

            // Second start targeting the exact same fixed filename must fail exclusively
            // without overwriting the existing file or transitioning Current State.
            assert_eq!(
                PdhPlaStartW(cname_w.as_ptr(), null()),
                sources::FILE_ALREADY_EXISTS
            );
            assert!(!is_running(&cname));
            assert_eq!(query_collection_state(&cname), 0);
            assert_eq!(std::fs::read_to_string(&tsv_disk).unwrap(), tsv_before);

            // Cleanup on immediate write error: 1 KB cap with 30 counters overflows
            // header + first sample -> LOG_FILE_TOO_SMALL and newly created file is unlinked.
            let cname_small = unique_tag("Collect102Small");
            let _small_guard = CollectionCleanup {
                name: cname_small.clone(),
            };
            let many: Vec<&str> = (0..30).map(|_| r"\Memory\Available Bytes").collect();
            create_counter_collection(
                &cname_small,
                r"S:\",
                "overflow",
                0,
                u32::MAX,
                1,
                1,
                &many,
            );
            let small_w = to_wide_z(&cname_small);
            let mut upd = [0u8; PDH_PLA_INFO_SIZE_X64];
            upd.as_mut_ptr()
                .add(0x00)
                .cast::<u32>()
                .write_unaligned(PLA_INFO_FLAG_DATASTORE | PLA_INFO_FLAG_MAXSIZE);
            upd.as_mut_ptr()
                .add(0x1C)
                .cast::<u32>()
                .write_unaligned(1); // 1 KB
            upd.as_mut_ptr()
                .add(0x60)
                .cast::<u32>()
                .write_unaligned(SLF_DATA_STORE_SIZE_ONE_K);
            assert_eq!(
                PdhPlaSetInfoW(small_w.as_ptr(), null(), upd.as_ptr()),
                ERROR_SUCCESS
            );
            assert_eq!(
                PdhPlaStartW(small_w.as_ptr(), null()),
                sources::LOG_FILE_TOO_SMALL
            );
            assert!(!root.join("overflow.csv").exists());
            assert!(!is_running(&cname_small));
            assert_eq!(query_collection_state(&cname_small), 0);
        }
    }

    #[test]
    fn pla_collect102_rejects_unsupported_configs_schedules_credentials_and_paths() {
        unsafe {
            let tag = unique_tag("pdh-collect102-neg");
            let root = std::env::temp_dir().join(&tag);
            std::fs::create_dir(&root).unwrap();
            let _dir_guard = DirCleanup(root.clone());
            let _mount = crate::path::tests::scoped_mount_for_test(r"S:\", &root);

            // Null / empty / remote / missing collection checks.
            assert_eq!(PdhPlaStartW(null(), null()), PDH_INVALID_ARGUMENT);
            assert_eq!(PdhPlaStartW(to_wide_z("").as_ptr(), null()), PDH_INVALID_ARGUMENT);
            assert_eq!(PdhPlaStartA(null(), null()), PDH_INVALID_ARGUMENT);
            assert_eq!(PdhPlaStopW(null(), null()), PDH_INVALID_ARGUMENT);
            assert_eq!(PdhPlaStopA(null(), null()), PDH_INVALID_ARGUMENT);
            assert_eq!(
                PdhPlaStartW(
                    to_wide_z("MissingCol102").as_ptr(),
                    to_wide_z(r"\\remote-102.invalid").as_ptr()
                ),
                PDH_CSTATUS_NO_MACHINE
            );
            assert_eq!(
                PdhPlaStopW(
                    to_wide_z("MissingCol102").as_ptr(),
                    to_wide_z(r"\\remote-102.invalid").as_ptr()
                ),
                PDH_CSTATUS_NO_MACHINE
            );
            assert_eq!(
                PdhPlaStartW(to_wide_z("MissingCol102").as_ptr(), null()),
                PLA_STATUS_NOT_FOUND
            );
            assert_eq!(
                PdhPlaStopW(to_wide_z("MissingCol102").as_ptr(), null()),
                PLA_STATUS_NOT_FOUND
            );

            // Trace log and alert types are honestly rejected.
            for (suffix, ltype, fmt) in [("Trace", PLA_TRACE_LOG, 4u32), ("Alert", PLA_ALERT, 0u32)] {
                let name = unique_tag(&format!("Collect102{suffix}"));
                let _g = CollectionCleanup { name: name.clone() };
                let nw = to_wide_z(&name);
                let mut info = [0u8; PDH_PLA_INFO_SIZE_X64];
                info.as_mut_ptr()
                    .add(0x00)
                    .cast::<u32>()
                    .write_unaligned(PLA_INFO_FLAG_TYPE | PLA_INFO_FLAG_FORMAT);
                info.as_mut_ptr().add(0x18).cast::<u32>().write_unaligned(ltype);
                info.as_mut_ptr().add(0x48).cast::<u32>().write_unaligned(fmt);
                assert_eq!(PdhPlaCreateW(nw.as_ptr(), null(), info.as_ptr()), ERROR_SUCCESS);
                assert_eq!(PdhPlaStartW(nw.as_ptr(), null()), PDH_NOT_IMPLEMENTED);
                assert!(!is_running(&name));
                assert_eq!(query_collection_state(&name), 0);
            }

            // Counter log negative matrix on a dedicated collection.
            let cname = unique_tag("Collect102Neg");
            let _col_guard = CollectionCleanup {
                name: cname.clone(),
            };
            create_counter_collection(
                &cname,
                r"S:\",
                "neg",
                0,
                1,
                1,
                1,
                &[r"\Memory\Available Bytes"],
            );
            let cname_w = to_wide_z(&cname);

            // Unsupported file formats: BLG (2), Circular BLG (3), SQL (6).
            for fmt in [2u32, 3u32, 6u32] {
                let mut u = [0u8; PDH_PLA_INFO_SIZE_X64];
                u.as_mut_ptr()
                    .add(0x00)
                    .cast::<u32>()
                    .write_unaligned(PLA_INFO_FLAG_FORMAT);
                u.as_mut_ptr().add(0x48).cast::<u32>().write_unaligned(fmt);
                assert_eq!(PdhPlaSetInfoW(cname_w.as_ptr(), null(), u.as_ptr()), ERROR_SUCCESS);
                assert_eq!(PdhPlaStartW(cname_w.as_ptr(), null()), PDH_NOT_IMPLEMENTED);
                assert_eq!(query_collection_state(&cname), 0);
            }
            // Restore CSV format.
            {
                let mut u = [0u8; PDH_PLA_INFO_SIZE_X64];
                u.as_mut_ptr()
                    .add(0x00)
                    .cast::<u32>()
                    .write_unaligned(PLA_INFO_FLAG_FORMAT);
                u.as_mut_ptr().add(0x48).cast::<u32>().write_unaligned(0);
                assert_eq!(PdhPlaSetInfoW(cname_w.as_ptr(), null(), u.as_ptr()), ERROR_SUCCESS);
            }

            // Unsupported schedules: elapsed AT -> 0xC0000BEC, future AT -> NOT_IMPLEMENTED,
            // AFTER -> NOT_IMPLEMENTED, Repeat/CreateNewFile/EOF/Restart -> NOT_IMPLEMENTED.
            let now = local_now_filetime();
            let mut sched = [0u8; PDH_TIME_INFO_SIZE];
            sched[8..16].copy_from_slice(&(now - 600_000_000i64).to_le_bytes());
            assert_eq!(
                PdhPlaScheduleW(cname_w.as_ptr(), null(), PLA_AUTO_MODE_AT, sched.as_ptr()),
                ERROR_SUCCESS
            );
            assert_eq!(
                PdhPlaStartW(cname_w.as_ptr(), null()),
                PLA_STATUS_SCHEDULE_ELAPSED
            );

            sched[8..16].copy_from_slice(&(now + 600_000_000i64).to_le_bytes());
            assert_eq!(
                PdhPlaScheduleW(cname_w.as_ptr(), null(), PLA_AUTO_MODE_AT, sched.as_ptr()),
                ERROR_SUCCESS
            );
            assert_eq!(PdhPlaStartW(cname_w.as_ptr(), null()), PDH_NOT_IMPLEMENTED);

            let mut after_sched = [0u8; PDH_TIME_INFO_SIZE];
            after_sched[8..16].copy_from_slice(&10i64.to_le_bytes());
            after_sched[16..20].copy_from_slice(&1u32.to_le_bytes());
            assert_eq!(
                PdhPlaScheduleW(
                    cname_w.as_ptr(),
                    null(),
                    PLA_AUTO_MODE_AFTER,
                    after_sched.as_ptr()
                ),
                ERROR_SUCCESS
            );
            assert_eq!(PdhPlaStartW(cname_w.as_ptr(), null()), PDH_NOT_IMPLEMENTED);

            // Clear schedule back to NONE.
            let zero_sched = [0u8; PDH_TIME_INFO_SIZE];
            assert_eq!(
                PdhPlaScheduleW(
                    cname_w.as_ptr(),
                    null(),
                    PLA_AUTO_MODE_NONE,
                    zero_sched.as_ptr()
                ),
                ERROR_SUCCESS
            );

            // Repeat Schedule / Create New File / EOF Command File / Restart.
            {
                let mut u = [0u8; PDH_PLA_INFO_SIZE_X64];
                u.as_mut_ptr()
                    .add(0x00)
                    .cast::<u32>()
                    .write_unaligned(PLA_INFO_FLAG_REPEAT);
                let rep = PlaTimeInfo::from_units(0, PLA_AUTO_MODE_CALENDAR, 1, 4).to_bytes();
                std::ptr::copy_nonoverlapping(rep.as_ptr(), u.as_mut_ptr().add(0x98), PLA_TIME_INFO_SIZE);
                assert_eq!(PdhPlaSetInfoW(cname_w.as_ptr(), null(), u.as_ptr()), ERROR_SUCCESS);
                assert_eq!(PdhPlaStartW(cname_w.as_ptr(), null()), PDH_NOT_IMPLEMENTED);
                let clr = PlaTimeInfo::default().to_bytes();
                std::ptr::copy_nonoverlapping(clr.as_ptr(), u.as_mut_ptr().add(0x98), PLA_TIME_INFO_SIZE);
                assert_eq!(PdhPlaSetInfoW(cname_w.as_ptr(), null(), u.as_ptr()), ERROR_SUCCESS);
            }
            {
                let mut u = [0u8; PDH_PLA_INFO_SIZE_X64];
                u.as_mut_ptr()
                    .add(0x00)
                    .cast::<u32>()
                    .write_unaligned(PLA_INFO_FLAG_CREATENEWFILE);
                let cn = PlaTimeInfo::from_units(0, PLA_AUTO_MODE_AFTER, 1, 3).to_bytes();
                std::ptr::copy_nonoverlapping(cn.as_ptr(), u.as_mut_ptr().add(0x88), PLA_TIME_INFO_SIZE);
                assert_eq!(PdhPlaSetInfoW(cname_w.as_ptr(), null(), u.as_ptr()), ERROR_SUCCESS);
                assert_eq!(PdhPlaStartW(cname_w.as_ptr(), null()), PDH_NOT_IMPLEMENTED);
                let clr = PlaTimeInfo::default().to_bytes();
                std::ptr::copy_nonoverlapping(clr.as_ptr(), u.as_mut_ptr().add(0x88), PLA_TIME_INFO_SIZE);
                assert_eq!(PdhPlaSetInfoW(cname_w.as_ptr(), null(), u.as_ptr()), ERROR_SUCCESS);
            }
            {
                let eof_w = to_wide_z(r"C:\Windows\System32\cmd.exe");
                let empty_w = to_wide_z("");
                let mut u = [0u8; PDH_PLA_INFO_SIZE_X64];
                u.as_mut_ptr()
                    .add(0x00)
                    .cast::<u32>()
                    .write_unaligned(PLA_INFO_FLAG_EOFCMD);
                u.as_mut_ptr()
                    .add(0x58)
                    .cast::<usize>()
                    .write_unaligned(eof_w.as_ptr() as usize);
                assert_eq!(PdhPlaSetInfoW(cname_w.as_ptr(), null(), u.as_ptr()), ERROR_SUCCESS);
                assert_eq!(PdhPlaStartW(cname_w.as_ptr(), null()), PDH_NOT_IMPLEMENTED);
                u.as_mut_ptr()
                    .add(0x58)
                    .cast::<usize>()
                    .write_unaligned(empty_w.as_ptr() as usize);
                assert_eq!(PdhPlaSetInfoW(cname_w.as_ptr(), null(), u.as_ptr()), ERROR_SUCCESS);
            }

            // Non-default Run As credential in registry must be rejected honestly.
            {
                let (_, key) = find_collection_key(&cname, KEY_ALL_ACCESS).unwrap();
                reg_set_string(key.0, "Run As", r"CONTOSO\ServiceAcct", REG_SZ).unwrap();
                assert_eq!(PdhPlaStartW(cname_w.as_ptr(), null()), PDH_ACCESS_DENIED);
                reg_set_string(key.0, "Run As", "", REG_SZ).unwrap();

                // Restart != 0 rejected.
                reg_set_dword(key.0, "Restart", 1).unwrap();
                assert_eq!(PdhPlaStartW(cname_w.as_ptr(), null()), PDH_NOT_IMPLEMENTED);
                reg_set_dword(key.0, "Restart", 0).unwrap();

                // Unsupported Data Store Attributes (append/overwrite) rejected.
                reg_set_dword(key.0, "Data Store Attributes", 1).unwrap();
                assert_eq!(PdhPlaStartW(cname_w.as_ptr(), null()), PDH_NOT_IMPLEMENTED);
                reg_set_dword(key.0, "Data Store Attributes", 0).unwrap();

                // Invalid Sample Interval (zero value / unknown unit) rejected.
                reg_set_time(
                    key.0,
                    "Sample Interval",
                    PlaTimeInfo::from_units(0, 0, 0, 1),
                )
                .unwrap();
                assert_eq!(PdhPlaStartW(cname_w.as_ptr(), null()), PDH_INVALID_ARGUMENT);
                reg_set_time(
                    key.0,
                    "Sample Interval",
                    PlaTimeInfo::from_units(0, 0, 1, 9),
                )
                .unwrap();
                assert_eq!(PdhPlaStartW(cname_w.as_ptr(), null()), PDH_INVALID_ARGUMENT);
                reg_set_time(
                    key.0,
                    "Sample Interval",
                    PlaTimeInfo::from_units(0, 0, 1, 1),
                )
                .unwrap();
            }

            // Unsafe / missing / symlink paths rejected with PLA_STATUS_FILEPATH.
            let real_sub = root.join("real_sub");
            std::fs::create_dir(&real_sub).unwrap();
            let sym_sub = root.join("sym_sub");
            std::os::unix::fs::symlink(&real_sub, &sym_sub).unwrap();

            for bad_dir in [
                r"S:\missing_dir",
                r"\\server\share",
                r"relative\dir",
                r"Z:\tmp",
                r"S:\sym_sub",
            ] {
                let bw = to_wide_z(bad_dir);
                let mut u = [0u8; PDH_PLA_INFO_SIZE_X64];
                u.as_mut_ptr()
                    .add(0x00)
                    .cast::<u32>()
                    .write_unaligned(PLA_INFO_FLAG_DEFAULTDIR);
                u.as_mut_ptr()
                    .add(0x30)
                    .cast::<usize>()
                    .write_unaligned(bw.as_ptr() as usize);
                assert_eq!(PdhPlaSetInfoW(cname_w.as_ptr(), null(), u.as_ptr()), ERROR_SUCCESS);
                assert_eq!(
                    PdhPlaStartW(cname_w.as_ptr(), null()),
                    PLA_STATUS_FILEPATH,
                    "expected PLA_STATUS_FILEPATH for folder {bad_dir}"
                );
                assert!(!is_running(&cname));
                assert_eq!(query_collection_state(&cname), 0);
            }

            // Restore valid folder, test base-name traversal rejection.
            {
                let good_dir = to_wide_z(r"S:\real_sub");
                let bad_base = to_wide_z(r"..\escape");
                let mut u = [0u8; PDH_PLA_INFO_SIZE_X64];
                u.as_mut_ptr()
                    .add(0x00)
                    .cast::<u32>()
                    .write_unaligned(PLA_INFO_FLAG_DEFAULTDIR | PLA_INFO_FLAG_FILENAME);
                u.as_mut_ptr()
                    .add(0x30)
                    .cast::<usize>()
                    .write_unaligned(good_dir.as_ptr() as usize);
                u.as_mut_ptr()
                    .add(0x38)
                    .cast::<usize>()
                    .write_unaligned(bad_base.as_ptr() as usize);
                assert_eq!(PdhPlaSetInfoW(cname_w.as_ptr(), null(), u.as_ptr()), ERROR_SUCCESS);
                assert_eq!(PdhPlaStartW(cname_w.as_ptr(), null()), PLA_STATUS_FILEPATH);
                let good_base = to_wide_z("good");
                u.as_mut_ptr()
                    .add(0x38)
                    .cast::<usize>()
                    .write_unaligned(good_base.as_ptr() as usize);
                assert_eq!(PdhPlaSetInfoW(cname_w.as_ptr(), null(), u.as_ptr()), ERROR_SUCCESS);
            }

            // Invalid counter rejected before creating any file.
            {
                let mut bad_c = to_wide_z(r"\NoSuchObject102\Foo");
                bad_c.push(0);
                let mut u = [0u8; PDH_PLA_INFO_SIZE_X64];
                u.as_mut_ptr()
                    .add(0x00)
                    .cast::<u32>()
                    .write_unaligned(PLA_INFO_FLAG_COUNTERS);
                u.as_mut_ptr()
                    .add(0xC0)
                    .cast::<usize>()
                    .write_unaligned(bad_c.as_ptr() as usize);
                assert_eq!(PdhPlaSetInfoW(cname_w.as_ptr(), null(), u.as_ptr()), ERROR_SUCCESS);
                assert_eq!(PdhPlaStartW(cname_w.as_ptr(), null()), PDH_CSTATUS_NO_OBJECT);
                assert!(!is_running(&cname));
                assert_eq!(query_collection_state(&cname), 0);
                assert!(std::fs::read_dir(&real_sub).unwrap().next().is_none());
            }

            // Empty counter list rejected with PLA_STATUS_NOSTART.
            assert_eq!(PdhPlaRemoveAllItemsW(cname_w.as_ptr(), null()), ERROR_SUCCESS);
            assert_eq!(PdhPlaStartW(cname_w.as_ptr(), null()), PLA_STATUS_NOSTART);
            assert!(!is_running(&cname));
            assert_eq!(query_collection_state(&cname), 0);
            assert!(std::fs::read_dir(&real_sub).unwrap().next().is_none());
        }
    }
}
