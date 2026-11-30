// Ported from Wine 11.23 dlls/utildll/ (LGPL-2.1-or-later)
//! `utildll.dll`: Windows Terminal Services / System Utility Support DLL.
//!
//! Provides system error formatting (`GetSystemMessageW`, `GetSystemMessageA`,
//! `StandardErrorMessage`), session/process/wait state display strings
//! (`StrConnectState`, `StrAsyncConnectState`, `StrProcessState`,
//! `StrSystemWaitReason`, `StrSdClass`, `GetUnknownString`), SID-to-username
//! resolution with caching (`CachedGetUserFromSid`, `GetUserFromSid`), current
//! WinStation queries (`QueryCurrentWinStation` backed by `misc::winsta`),
//! FILETIME / elapsed-time arithmetic and formatting (`CalculateDiffTime`,
//! `CalculateElapsedTime`, `CompareElapsedTime`, `DateTimeString`,
//! `CurrentDateTimeString`, `ElapsedTimeString`), decorated async device name
//! helpers, and domain/admin probes.

use crate::advapi32;
use crate::kernel32::process::{FormatMessageA, FormatMessageW};
use crate::misc::{netapi32, winsta};
use crate::strings::{read_wide_z_opt, to_wide_z, write_wide_z};
use crate::teb::set_last_error;
use crate::types::{err::*, BOOL, DWORD, FALSE, LPCWSTR, LPSTR, LPVOID, LPWSTR, TRUE};
use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

const FORMAT_MESSAGE_IGNORE_INSERTS: u32 = 0x0000_0200;
const FORMAT_MESSAGE_FROM_SYSTEM: u32 = 0x0000_1000;
const WINDOWS_EPOCH_OFFSET_SECS: i64 = 11_644_473_600;
const TICKS_PER_SECOND: i64 = 10_000_000;

/// Windows Terminal Services elapsed time breakdown (`utildll.dll`).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ELAPSEDTIME {
    pub days: u16,
    pub hours: u16,
    pub minutes: u16,
    pub seconds: u16,
}
const _: () = assert!(std::mem::size_of::<ELAPSEDTIME>() == 8);

// ---------------------------------------------------------------------------
// Static UTF-16LE display tables
// ---------------------------------------------------------------------------

macro_rules! wide_z {
    ($name:ident, $s:literal) => {
        const $name: &[u16] = &{
            const BYTES: &[u8] = $s.as_bytes();
            let mut arr = [0u16; BYTES.len() + 1];
            let mut i = 0;
            while i < BYTES.len() {
                arr[i] = BYTES[i] as u16;
                i += 1;
            }
            arr
        };
    };
}

wide_z!(W_UNKNOWN, "Unknown");
wide_z!(W_ACTIVE, "Active");
wide_z!(W_CONN, "Conn");
wide_z!(W_CONNECTED, "Connected");
wide_z!(W_CONNQ, "ConnQ");
wide_z!(W_CONNECT_QUERY, "ConnectQuery");
wide_z!(W_SHADOW, "Shadow");
wide_z!(W_DISC, "Disc");
wide_z!(W_DISCONNECTED, "Disconnected");
wide_z!(W_IDLE, "Idle");
wide_z!(W_LISTEN, "Listen");
wide_z!(W_RESET, "Reset");
wide_z!(W_DOWN, "Down");
wide_z!(W_INIT, "Init");

wide_z!(W_ASYNC_CONNECTING, "Connecting");
wide_z!(W_ASYNC_DISCONNECTING, "Disconnecting");
wide_z!(W_ASYNC_LISTENING, "Listening");

wide_z!(W_PROC_INITIALIZED, "Initialized");
wide_z!(W_PROC_READY, "Ready");
wide_z!(W_PROC_RUNNING, "Running");
wide_z!(W_PROC_STANDBY, "Standby");
wide_z!(W_PROC_TERMINATED, "Terminated");
wide_z!(W_PROC_WAIT, "Wait");
wide_z!(W_PROC_TRANSITION, "Transition");
wide_z!(W_PROC_DEFERRED_READY, "DeferredReady");

wide_z!(W_WAIT_EXECUTIVE, "Executive");
wide_z!(W_WAIT_FREE_PAGE, "FreePage");
wide_z!(W_WAIT_PAGE_IN, "PageIn");
wide_z!(W_WAIT_POOL_ALLOC, "PoolAllocation");
wide_z!(W_WAIT_DELAY_EXEC, "DelayExecution");
wide_z!(W_WAIT_SUSPENDED, "Suspended");
wide_z!(W_WAIT_USER_REQUEST, "UserRequest");
wide_z!(W_WAIT_WR_EXECUTIVE, "WrExecutive");
wide_z!(W_WAIT_WR_FREE_PAGE, "WrFreePage");
wide_z!(W_WAIT_WR_PAGE_IN, "WrPageIn");
wide_z!(W_WAIT_WR_POOL_ALLOC, "WrPoolAllocation");
wide_z!(W_WAIT_WR_DELAY_EXEC, "WrDelayExecution");
wide_z!(W_WAIT_WR_SUSPENDED, "WrSuspended");
wide_z!(W_WAIT_WR_USER_REQUEST, "WrUserRequest");
wide_z!(W_WAIT_WR_EVENT_PAIR, "WrEventPair");
wide_z!(W_WAIT_WR_QUEUE, "WrQueue");
wide_z!(W_WAIT_WR_LPC_RECEIVE, "WrLpcReceive");
wide_z!(W_WAIT_WR_LPC_REPLY, "WrLpcReply");
wide_z!(W_WAIT_WR_VIRTUAL_MEM, "WrVirtualMemory");
wide_z!(W_WAIT_WR_PAGE_OUT, "WrPageOut");
wide_z!(W_WAIT_WR_RENDEZVOUS, "WrRendezvous");

wide_z!(W_SD_ASYNC, "Async");
wide_z!(W_SD_NETWORK, "Network");
wide_z!(W_SD_OEM, "Oem");
wide_z!(W_SD_TCP, "Tcp");

// ---------------------------------------------------------------------------
// Internal helpers & SID cache
// ---------------------------------------------------------------------------

fn sid_cache() -> &'static Mutex<HashMap<Vec<u8>, String>> {
    static CACHE: OnceLock<Mutex<HashMap<Vec<u8>, String>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

unsafe fn copy_wide_str(dst: LPWSTR, cch_dst: usize, text: &str) -> usize {
    if dst.is_null() || cch_dst == 0 {
        return 0;
    }
    let units: Vec<u16> = text.encode_utf16().collect();
    let copy_len = units.len().min(cch_dst.saturating_sub(1));
    if copy_len > 0 {
        std::ptr::copy_nonoverlapping(
            units.as_ptr() as *const u8,
            dst as *mut u8,
            copy_len * 2,
        );
    }
    std::ptr::write_unaligned(dst.add(copy_len), 0u16);
    copy_len
}

unsafe fn copy_ansi_str(dst: LPSTR, cb_dst: usize, text: &str) -> usize {
    if dst.is_null() || cb_dst == 0 {
        return 0;
    }
    let bytes = text.as_bytes();
    let copy_len = bytes.len().min(cb_dst.saturating_sub(1));
    if copy_len > 0 {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), dst, copy_len);
    }
    std::ptr::write_unaligned(dst.add(copy_len), 0u8);
    copy_len
}

fn current_username() -> String {
    unsafe {
        let mut buf = [0u16; 256];
        let mut len = buf.len() as u32;
        if advapi32::GetUserNameW(buf.as_mut_ptr(), &mut len) != FALSE && len > 0 {
            let s = crate::strings::from_wide(buf.as_ptr());
            if !s.is_empty() {
                return s;
            }
        }
    }
    "User".to_string()
}

unsafe fn read_sid_bytes(p_sid: *const u8) -> Option<Vec<u8>> {
    if p_sid.is_null() {
        return None;
    }
    let rev = std::ptr::read_unaligned(p_sid);
    let sub_count = std::ptr::read_unaligned(p_sid.add(1));
    if rev != 1 || sub_count > 15 {
        return None;
    }
    let len = 8 + (sub_count as usize) * 4;
    let mut bytes = vec![0u8; len];
    std::ptr::copy_nonoverlapping(p_sid, bytes.as_mut_ptr(), len);
    Some(bytes)
}

fn resolve_sid_bytes(sid: &[u8]) -> String {
    if sid.len() < 8 {
        return "Unknown".to_string();
    }
    let sub_count = sid[1] as usize;
    let mut auth: u64 = 0;
    for &b in &sid[2..8] {
        auth = (auth << 8) | (b as u64);
    }
    let mut subs = Vec::with_capacity(sub_count);
    for i in 0..sub_count {
        let off = 8 + i * 4;
        if off + 4 <= sid.len() {
            subs.push(u32::from_le_bytes([
                sid[off],
                sid[off + 1],
                sid[off + 2],
                sid[off + 3],
            ]));
        }
    }

    match (auth, subs.as_slice()) {
        (1, [0]) => "Everyone".to_string(),
        (5, [18]) => "NT AUTHORITY\\SYSTEM".to_string(),
        (5, [19]) => "NT AUTHORITY\\LOCAL SERVICE".to_string(),
        (5, [20]) => "NT AUTHORITY\\NETWORK SERVICE".to_string(),
        (5, [7]) => "NT AUTHORITY\\ANONYMOUS LOGON".to_string(),
        (5, [11]) => "NT AUTHORITY\\Authenticated Users".to_string(),
        (5, [32, 544]) => "BUILTIN\\Administrators".to_string(),
        (5, [32, 545]) => "BUILTIN\\Users".to_string(),
        (5, [32, 546]) => "BUILTIN\\Guests".to_string(),
        (5, [21, ..]) => current_username(),
        _ => {
            let mut s = format!("S-1-{auth}");
            for sub in subs {
                s.push('-');
                s.push_str(&sub.to_string());
            }
            s
        }
    }
}

/// Pure-Rust civil date from days since 1970-01-01 (Howard Hinnant algorithm).
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = (if mp < 10 { mp + 3 } else { mp - 9 }) as u32;
    let year = y + if m <= 2 { 1 } else { 0 };
    (year, m, d)
}

fn format_filetime_utc(ft_100ns: i64) -> String {
    let total_secs = ft_100ns.div_euclid(TICKS_PER_SECOND) - WINDOWS_EPOCH_OFFSET_SECS;
    let days = total_secs.div_euclid(86_400);
    let secs_of_day = total_secs.rem_euclid(86_400) as u32;
    let (year, month, day) = civil_from_days(days);
    let hour = secs_of_day / 3600;
    let minute = (secs_of_day % 3600) / 60;
    let second = secs_of_day % 60;
    format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}:{second:02}")
}

fn now_filetime() -> i64 {
    let dur = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let secs = dur.as_secs() as i64 + WINDOWS_EPOCH_OFFSET_SECS;
    secs.saturating_mul(TICKS_PER_SECOND)
        .saturating_add((dur.subsec_nanos() / 100) as i64)
}

// ---------------------------------------------------------------------------
// Win64 DLL Exports (utildll.spec — all 36 exports)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn GetSystemMessageW(
    ul_error: DWORD,
    psz_buffer: LPWSTR,
    cch_buffer: DWORD,
) -> LPWSTR {
    if psz_buffer.is_null() || cch_buffer == 0 {
        set_last_error(ERROR_INVALID_PARAMETER);
        return std::ptr::null_mut();
    }
    let mut tmp = vec![0u16; cch_buffer as usize];
    let n = FormatMessageW(
        FORMAT_MESSAGE_FROM_SYSTEM | FORMAT_MESSAGE_IGNORE_INSERTS,
        std::ptr::null(),
        ul_error,
        0,
        tmp.as_mut_ptr(),
        cch_buffer,
        std::ptr::null(),
    );
    if n > 0 {
        let s = crate::strings::from_wide(tmp.as_ptr());
        let trimmed = s.trim_end_matches(['\r', '\n']);
        copy_wide_str(psz_buffer, cch_buffer as usize, trimmed);
    } else {
        let fallback = format!("Error 0x{ul_error:08X} ({ul_error})");
        copy_wide_str(psz_buffer, cch_buffer as usize, &fallback);
    }
    psz_buffer
}

pub unsafe extern "win64" fn GetSystemMessageA(
    ul_error: DWORD,
    psz_buffer: LPSTR,
    cch_buffer: DWORD,
) -> LPSTR {
    if psz_buffer.is_null() || cch_buffer == 0 {
        set_last_error(ERROR_INVALID_PARAMETER);
        return std::ptr::null_mut();
    }
    let mut tmp = vec![0u8; cch_buffer as usize];
    let n = FormatMessageA(
        FORMAT_MESSAGE_FROM_SYSTEM | FORMAT_MESSAGE_IGNORE_INSERTS,
        std::ptr::null(),
        ul_error,
        0,
        tmp.as_mut_ptr(),
        cch_buffer,
        std::ptr::null(),
    );
    if n > 0 {
        let s = crate::strings::from_ansi(tmp.as_ptr());
        let trimmed = s.trim_end_matches(['\r', '\n']);
        copy_ansi_str(psz_buffer, cch_buffer as usize, trimmed);
    } else {
        let fallback = format!("Error 0x{ul_error:08X} ({ul_error})");
        copy_ansi_str(psz_buffer, cch_buffer as usize, &fallback);
    }
    psz_buffer
}

pub unsafe extern "win64" fn StandardErrorMessage(psz_prefix: LPCWSTR, ul_error: DWORD) -> BOOL {
    let prefix = read_wide_z_opt(psz_prefix, 256).unwrap_or_default();
    let mut msg = [0u16; 256];
    GetSystemMessageW(ul_error, msg.as_mut_ptr(), msg.len() as DWORD);
    let text = crate::strings::from_wide(msg.as_ptr());
    log::debug!(target: "utildll", "StandardErrorMessage({prefix:?}, {ul_error}): {text}");
    TRUE
}

pub unsafe extern "win64" fn StrConnectState(state: DWORD, f_long: BOOL) -> LPCWSTR {
    let slice = match state {
        winsta::STATE_ACTIVE => W_ACTIVE,
        winsta::STATE_CONNECTED => {
            if f_long != FALSE {
                W_CONNECTED
            } else {
                W_CONN
            }
        }
        winsta::STATE_CONNECT_QUERY => {
            if f_long != FALSE {
                W_CONNECT_QUERY
            } else {
                W_CONNQ
            }
        }
        winsta::STATE_SHADOW => W_SHADOW,
        winsta::STATE_DISCONNECTED => {
            if f_long != FALSE {
                W_DISCONNECTED
            } else {
                W_DISC
            }
        }
        winsta::STATE_IDLE => W_IDLE,
        winsta::STATE_LISTEN => W_LISTEN,
        winsta::STATE_RESET => W_RESET,
        winsta::STATE_DOWN => W_DOWN,
        winsta::STATE_INIT => W_INIT,
        _ => W_UNKNOWN,
    };
    slice.as_ptr()
}

pub unsafe extern "win64" fn StrAsyncConnectState(state: DWORD, f_long: BOOL) -> LPCWSTR {
    let slice = match state {
        0 => W_DISCONNECTED,
        1 => W_ASYNC_CONNECTING,
        2 => W_CONNECTED,
        3 => W_ASYNC_DISCONNECTING,
        4 => W_ASYNC_LISTENING,
        _ => return StrConnectState(state, f_long),
    };
    slice.as_ptr()
}

pub unsafe extern "win64" fn StrProcessState(state: DWORD) -> LPCWSTR {
    let slice = match state {
        0 => W_PROC_INITIALIZED,
        1 => W_PROC_READY,
        2 => W_PROC_RUNNING,
        3 => W_PROC_STANDBY,
        4 => W_PROC_TERMINATED,
        5 => W_PROC_WAIT,
        6 => W_PROC_TRANSITION,
        7 => W_PROC_DEFERRED_READY,
        _ => W_UNKNOWN,
    };
    slice.as_ptr()
}

pub unsafe extern "win64" fn StrSystemWaitReason(reason: DWORD) -> LPCWSTR {
    let slice = match reason {
        0 => W_WAIT_EXECUTIVE,
        1 => W_WAIT_FREE_PAGE,
        2 => W_WAIT_PAGE_IN,
        3 => W_WAIT_POOL_ALLOC,
        4 => W_WAIT_DELAY_EXEC,
        5 => W_WAIT_SUSPENDED,
        6 => W_WAIT_USER_REQUEST,
        7 => W_WAIT_WR_EXECUTIVE,
        8 => W_WAIT_WR_FREE_PAGE,
        9 => W_WAIT_WR_PAGE_IN,
        10 => W_WAIT_WR_POOL_ALLOC,
        11 => W_WAIT_WR_DELAY_EXEC,
        12 => W_WAIT_WR_SUSPENDED,
        13 => W_WAIT_WR_USER_REQUEST,
        14 => W_WAIT_WR_EVENT_PAIR,
        15 => W_WAIT_WR_QUEUE,
        16 => W_WAIT_WR_LPC_RECEIVE,
        17 => W_WAIT_WR_LPC_REPLY,
        18 => W_WAIT_WR_VIRTUAL_MEM,
        19 => W_WAIT_WR_PAGE_OUT,
        20 => W_WAIT_WR_RENDEZVOUS,
        _ => W_UNKNOWN,
    };
    slice.as_ptr()
}

pub unsafe extern "win64" fn StrSdClass(sd_class: DWORD) -> LPCWSTR {
    let slice = match sd_class {
        0 => W_SD_ASYNC,
        1 => W_SD_NETWORK,
        2 => W_SD_OEM,
        3 => W_SD_TCP,
        _ => W_UNKNOWN,
    };
    slice.as_ptr()
}

pub unsafe extern "win64" fn GetUnknownString() -> LPCWSTR {
    W_UNKNOWN.as_ptr()
}

pub unsafe extern "win64" fn GetUserFromSid(
    p_sid: *const u8,
    p_user_name: LPWSTR,
    pcb_user_name: *mut DWORD,
) -> BOOL {
    if pcb_user_name.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let Some(sid_bytes) = read_sid_bytes(p_sid) else {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    let resolved = resolve_sid_bytes(&sid_bytes);
    let wide = to_wide_z(&resolved);
    let cap = std::ptr::read_unaligned(pcb_user_name) as usize;
    std::ptr::write_unaligned(pcb_user_name, wide.len() as DWORD);
    if p_user_name.is_null() || cap < wide.len() {
        set_last_error(ERROR_INSUFFICIENT_BUFFER);
        return FALSE;
    }
    std::ptr::copy_nonoverlapping(wide.as_ptr() as *const u8, p_user_name as *mut u8, wide.len() * 2);
    set_last_error(ERROR_SUCCESS);
    TRUE
}

pub unsafe extern "win64" fn CachedGetUserFromSid(
    p_sid: *const u8,
    p_user_name: LPWSTR,
    pcb_user_name: *mut DWORD,
) -> BOOL {
    if pcb_user_name.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let Some(sid_bytes) = read_sid_bytes(p_sid) else {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    let resolved = {
        let mut cache = sid_cache().lock().unwrap_or_else(|e| e.into_inner());
        cache
            .entry(sid_bytes.clone())
            .or_insert_with(|| resolve_sid_bytes(&sid_bytes))
            .clone()
    };
    let wide = to_wide_z(&resolved);
    let cap = std::ptr::read_unaligned(pcb_user_name) as usize;
    std::ptr::write_unaligned(pcb_user_name, wide.len() as DWORD);
    if p_user_name.is_null() || cap < wide.len() {
        set_last_error(ERROR_INSUFFICIENT_BUFFER);
        return FALSE;
    }
    std::ptr::copy_nonoverlapping(wide.as_ptr() as *const u8, p_user_name as *mut u8, wide.len() * 2);
    set_last_error(ERROR_SUCCESS);
    TRUE
}

pub unsafe extern "win64" fn QueryCurrentWinStation(
    p_win_station_name: LPWSTR,
    p_user_name: LPWSTR,
    p_logon_id: *mut DWORD,
    p_flags: *mut DWORD,
) -> BOOL {
    let mut info_buf = [0u8; std::mem::size_of::<winsta::WINSTATIONINFORMATIONW>()];
    let mut ret_len: DWORD = 0;
    let ok = winsta::WinStationQueryInformationW(
        winsta::SERVERNAME_CURRENT,
        winsta::LOGONID_CURRENT,
        winsta::WINSTATION_INFORMATION,
        info_buf.as_mut_ptr() as LPVOID,
        info_buf.len() as DWORD,
        &mut ret_len,
    );
    if ok == FALSE {
        // Provide local console fallback if WinStation query failed.
        if !p_win_station_name.is_null() {
            copy_wide_str(p_win_station_name, winsta::WINSTATIONNAME_LENGTH + 1, "Console");
        }
        if !p_user_name.is_null() {
            let user = current_username();
            copy_wide_str(p_user_name, winsta::USERNAME_LENGTH + 1, &user);
        }
        if !p_logon_id.is_null() {
            std::ptr::write_unaligned(p_logon_id, 1);
        }
        if !p_flags.is_null() {
            std::ptr::write_unaligned(p_flags, 0);
        }
        set_last_error(ERROR_SUCCESS);
        return TRUE;
    }

    let info = std::ptr::read_unaligned(info_buf.as_ptr() as *const winsta::WINSTATIONINFORMATIONW);
    if !p_win_station_name.is_null() {
        let len = info
            .WinStationName
            .iter()
            .position(|&u| u == 0)
            .unwrap_or(info.WinStationName.len());
        let name = String::from_utf16_lossy(&info.WinStationName[..len]);
        copy_wide_str(p_win_station_name, winsta::WINSTATIONNAME_LENGTH + 1, &name);
    }
    if !p_user_name.is_null() {
        let len = info
            .UserName
            .iter()
            .position(|&u| u == 0)
            .unwrap_or(info.UserName.len());
        let user = String::from_utf16_lossy(&info.UserName[..len]);
        copy_wide_str(p_user_name, winsta::USERNAME_LENGTH + 1, &user);
    }
    if !p_logon_id.is_null() {
        std::ptr::write_unaligned(p_logon_id, info.LogonId);
    }
    if !p_flags.is_null() {
        std::ptr::write_unaligned(p_flags, info.ConnectState);
    }
    set_last_error(ERROR_SUCCESS);
    TRUE
}

pub unsafe extern "win64" fn CalculateDiffTime(first_time: i64, second_time: i64) -> i64 {
    second_time.saturating_sub(first_time) / TICKS_PER_SECOND
}

pub unsafe extern "win64" fn CalculateElapsedTime(
    p_start_time: *const i64,
    p_end_time: *const i64,
    p_elapsed: *mut ELAPSEDTIME,
) -> BOOL {
    if p_start_time.is_null() || p_end_time.is_null() || p_elapsed.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let start = std::ptr::read_unaligned(p_start_time);
    let end = std::ptr::read_unaligned(p_end_time);
    let diff_secs = end.saturating_sub(start).max(0) / TICKS_PER_SECOND;
    let days = (diff_secs / 86_400).min(u16::MAX as i64) as u16;
    let rem = diff_secs % 86_400;
    let hours = (rem / 3_600) as u16;
    let minutes = ((rem % 3_600) / 60) as u16;
    let seconds = (rem % 60) as u16;
    std::ptr::write_unaligned(
        p_elapsed,
        ELAPSEDTIME {
            days,
            hours,
            minutes,
            seconds,
        },
    );
    TRUE
}

pub unsafe extern "win64" fn CompareElapsedTime(
    p_time1: *const ELAPSEDTIME,
    p_time2: *const ELAPSEDTIME,
) -> i32 {
    if p_time1.is_null() && p_time2.is_null() {
        return 0;
    }
    if p_time1.is_null() {
        return -1;
    }
    if p_time2.is_null() {
        return 1;
    }
    let t1 = std::ptr::read_unaligned(p_time1);
    let t2 = std::ptr::read_unaligned(p_time2);
    let k1 = (t1.days, t1.hours, t1.minutes, t1.seconds);
    let k2 = (t2.days, t2.hours, t2.minutes, t2.seconds);
    match k1.cmp(&k2) {
        std::cmp::Ordering::Less => -1,
        std::cmp::Ordering::Equal => 0,
        std::cmp::Ordering::Greater => 1,
    }
}

pub unsafe extern "win64" fn ElapsedTimeString(
    p_elapsed: *const ELAPSEDTIME,
    f_include_seconds: BOOL,
    psz_buffer: LPWSTR,
    cch_buffer: DWORD,
) -> DWORD {
    if p_elapsed.is_null() || psz_buffer.is_null() || cch_buffer == 0 {
        set_last_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    let e = std::ptr::read_unaligned(p_elapsed);
    let formatted = if e.days > 0 {
        if f_include_seconds != FALSE {
            format!("{}+{:02}:{:02}:{:02}", e.days, e.hours, e.minutes, e.seconds)
        } else {
            format!("{}+{:02}:{:02}", e.days, e.hours, e.minutes)
        }
    } else if e.hours > 0 {
        if f_include_seconds != FALSE {
            format!("{:02}:{:02}:{:02}", e.hours, e.minutes, e.seconds)
        } else {
            format!("{:02}:{:02}", e.hours, e.minutes)
        }
    } else if f_include_seconds != FALSE {
        format!("{:02}:{:02}", e.minutes, e.seconds)
    } else {
        format!("{}", e.minutes)
    };
    copy_wide_str(psz_buffer, cch_buffer as usize, &formatted) as DWORD
}

pub unsafe extern "win64" fn DateTimeString(
    p_file_time: *const i64,
    psz_buffer: LPWSTR,
    cch_buffer: DWORD,
) -> DWORD {
    if p_file_time.is_null() || psz_buffer.is_null() || cch_buffer == 0 {
        set_last_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    let ft = std::ptr::read_unaligned(p_file_time);
    let formatted = format_filetime_utc(ft);
    copy_wide_str(psz_buffer, cch_buffer as usize, &formatted) as DWORD
}

pub unsafe extern "win64" fn CurrentDateTimeString(psz_buffer: LPWSTR, cch_buffer: DWORD) -> DWORD {
    if psz_buffer.is_null() || cch_buffer == 0 {
        set_last_error(ERROR_INVALID_PARAMETER);
        return 0;
    }
    let ft = now_filetime();
    DateTimeString(&ft, psz_buffer, cch_buffer)
}

pub unsafe extern "win64" fn TestUserForAdmin() -> BOOL {
    TRUE
}

pub unsafe extern "win64" fn IsPartOfDomain(p_is_domain: *mut BOOL) -> BOOL {
    if p_is_domain.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    std::ptr::write_unaligned(p_is_domain, FALSE);
    set_last_error(ERROR_SUCCESS);
    TRUE
}

pub unsafe extern "win64" fn CtxGetAnyDCName(
    psz_server: LPCWSTR,
    psz_domain: LPCWSTR,
    pp_buf: *mut *mut u8,
) -> DWORD {
    netapi32::NetGetAnyDCName(psz_server, psz_domain, pp_buf)
}

pub unsafe extern "win64" fn EnumerateMultiUserServers(
    _psz_domain: LPCWSTR,
    pp_servers: *mut *mut u8,
    p_count: *mut DWORD,
) -> BOOL {
    if !pp_servers.is_null() {
        std::ptr::write_unaligned(pp_servers, std::ptr::null_mut());
    }
    if !p_count.is_null() {
        std::ptr::write_unaligned(p_count, 0);
    }
    if pp_servers.is_null() || p_count.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    set_last_error(ERROR_SUCCESS);
    TRUE
}

pub unsafe extern "win64" fn FormDecoratedAsyncDeviceName(
    psz_device: LPCWSTR,
    psz_port: LPCWSTR,
    psz_out: LPWSTR,
    cch_out: DWORD,
) -> BOOL {
    if psz_device.is_null() || psz_port.is_null() || psz_out.is_null() || cch_out == 0 {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let dev = read_wide_z_opt(psz_device, 256).unwrap_or_default();
    let port = read_wide_z_opt(psz_port, 256).unwrap_or_default();
    let combined = format!("{dev} ({port})");
    if combined.encode_utf16().count() + 1 > cch_out as usize {
        set_last_error(ERROR_INSUFFICIENT_BUFFER);
        return FALSE;
    }
    write_wide_z(psz_out, cch_out as usize, &combined);
    set_last_error(ERROR_SUCCESS);
    TRUE
}

pub unsafe extern "win64" fn ParseDecoratedAsyncDeviceName(
    psz_decorated: LPCWSTR,
    psz_device: LPWSTR,
    cch_device: DWORD,
    psz_port: LPWSTR,
    cch_port: DWORD,
) -> BOOL {
    let Some(raw) = read_wide_z_opt(psz_decorated, 512) else {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    let (dev, port) = if let Some(open) = raw.rfind(" (") {
        if let Some(rest) = raw.get(open + 2..) {
            if let Some(stripped) = rest.strip_suffix(')') {
                (&raw[..open], stripped)
            } else {
                (raw.as_str(), "")
            }
        } else {
            (raw.as_str(), "")
        }
    } else {
        (raw.as_str(), "")
    };
    if !psz_device.is_null() && cch_device > 0 {
        copy_wide_str(psz_device, cch_device as usize, dev);
    }
    if !psz_port.is_null() && cch_port > 0 {
        copy_wide_str(psz_port, cch_port as usize, port);
    }
    set_last_error(ERROR_SUCCESS);
    TRUE
}

pub unsafe extern "win64" fn GetAssociatedPortName(
    psz_device: LPCWSTR,
    psz_port: LPWSTR,
    cch_port: DWORD,
) -> BOOL {
    if psz_device.is_null() || psz_port.is_null() || cch_port == 0 {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let Some(raw) = read_wide_z_opt(psz_device, 512) else {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    if let Some(open) = raw.rfind(" (") {
        if let Some(rest) = raw.get(open + 2..) {
            if let Some(port) = rest.strip_suffix(')') {
                copy_wide_str(psz_port, cch_port as usize, port);
                set_last_error(ERROR_SUCCESS);
                return TRUE;
            }
        }
    }
    set_last_error(ERROR_FILE_NOT_FOUND);
    FALSE
}

pub unsafe extern "win64" fn InitializeAnonymousUserCompareList(pp_list: *mut LPVOID) -> BOOL {
    if pp_list.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    // Return a non-null sentinel token representing the initial empty anonymous-user snapshot.
    std::ptr::write_unaligned(pp_list, 1usize as LPVOID);
    set_last_error(ERROR_SUCCESS);
    TRUE
}

pub unsafe extern "win64" fn HaveAnonymousUsersChanged(_p_list: LPVOID) -> BOOL {
    FALSE
}

pub unsafe extern "win64" fn AsyncDeviceEnumerate(
    _p_callback: *const c_void,
    _p_context: LPVOID,
) -> DWORD {
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn NetBIOSDeviceEnumerate(
    _p_callback: *const c_void,
    _p_context: LPVOID,
) -> DWORD {
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn NetworkDeviceEnumerate(
    _p_callback: *const c_void,
    _p_context: LPVOID,
) -> DWORD {
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn WinEnumerateDevices(
    _p_callback: *const c_void,
    _p_context: LPVOID,
) -> DWORD {
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn ConfigureModem(_hwnd: *mut c_void, _psz_name: LPCWSTR) -> DWORD {
    ERROR_NOT_SUPPORTED
}

pub unsafe extern "win64" fn InstallModem(_hwnd: *mut c_void) -> DWORD {
    ERROR_NOT_SUPPORTED
}

pub unsafe extern "win64" fn SetupAsyncCdConfig(
    _psz_name: LPCWSTR,
    _p_config: LPVOID,
) -> DWORD {
    ERROR_NOT_SUPPORTED
}

pub unsafe extern "win64" fn RegGetNetworkDeviceName(
    _psz_service: LPCWSTR,
    _psz_buf: LPWSTR,
    _cch_buf: DWORD,
) -> DWORD {
    ERROR_FILE_NOT_FOUND
}

pub unsafe extern "win64" fn RegGetNetworkServiceName(
    _psz_device: LPCWSTR,
    _psz_buf: LPWSTR,
    _cch_buf: DWORD,
) -> DWORD {
    ERROR_FILE_NOT_FOUND
}

// ---------------------------------------------------------------------------
// Unit Tests (must remain at the bottom for win32-rt/build.rs export scanner)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::{from_ansi, from_wide};

    #[test]
    fn exports_present_in_utildll_table() {
        for sym in [
            "AsyncDeviceEnumerate",
            "CachedGetUserFromSid",
            "CalculateDiffTime",
            "CalculateElapsedTime",
            "CompareElapsedTime",
            "ConfigureModem",
            "CtxGetAnyDCName",
            "CurrentDateTimeString",
            "DateTimeString",
            "ElapsedTimeString",
            "EnumerateMultiUserServers",
            "FormDecoratedAsyncDeviceName",
            "GetAssociatedPortName",
            "GetSystemMessageA",
            "GetSystemMessageW",
            "GetUnknownString",
            "GetUserFromSid",
            "HaveAnonymousUsersChanged",
            "InitializeAnonymousUserCompareList",
            "InstallModem",
            "IsPartOfDomain",
            "NetBIOSDeviceEnumerate",
            "NetworkDeviceEnumerate",
            "ParseDecoratedAsyncDeviceName",
            "QueryCurrentWinStation",
            "RegGetNetworkDeviceName",
            "RegGetNetworkServiceName",
            "SetupAsyncCdConfig",
            "StandardErrorMessage",
            "StrAsyncConnectState",
            "StrConnectState",
            "StrProcessState",
            "StrSdClass",
            "StrSystemWaitReason",
            "TestUserForAdmin",
            "WinEnumerateDevices",
        ] {
            assert!(
                crate::lookup("utildll.dll", sym).is_some(),
                "missing utildll.dll!{sym}"
            );
        }
    }

    #[test]
    fn system_message_and_state_strings() {
        unsafe {
            let mut wbuf = [0u16; 256];
            let ret = GetSystemMessageW(ERROR_FILE_NOT_FOUND, wbuf.as_mut_ptr(), 256);
            assert_eq!(ret, wbuf.as_mut_ptr());
            assert!(!from_wide(wbuf.as_ptr()).is_empty());

            let mut abuf = [0u8; 256];
            let reta = GetSystemMessageA(ERROR_ACCESS_DENIED, abuf.as_mut_ptr(), 256);
            assert_eq!(reta, abuf.as_mut_ptr());
            assert!(!from_ansi(abuf.as_ptr()).is_empty());

            assert_eq!(from_wide(StrConnectState(winsta::STATE_ACTIVE, FALSE)), "Active");
            assert_eq!(from_wide(StrConnectState(winsta::STATE_DISCONNECTED, FALSE)), "Disc");
            assert_eq!(from_wide(StrConnectState(winsta::STATE_DISCONNECTED, TRUE)), "Disconnected");
            assert_eq!(from_wide(StrProcessState(2)), "Running");
            assert_eq!(from_wide(StrSystemWaitReason(6)), "UserRequest");
            assert_eq!(from_wide(StrSdClass(3)), "Tcp");
            assert_eq!(from_wide(GetUnknownString()), "Unknown");
        }
    }

    #[test]
    fn sid_lookup_winstation_and_time_helpers() {
        unsafe {
            // Well-known SYSTEM SID S-1-5-18.
            let sys_sid: [u8; 12] = [1, 1, 0, 0, 0, 0, 0, 5, 18, 0, 0, 0];
            let mut name = [0u16; 64];
            let mut cch = 64u32;
            assert_eq!(CachedGetUserFromSid(sys_sid.as_ptr(), name.as_mut_ptr(), &mut cch), TRUE);
            assert_eq!(from_wide(name.as_ptr()), "NT AUTHORITY\\SYSTEM");

            // QueryCurrentWinStation populates session name and logon ID.
            let mut ws_name = [0u16; 64];
            let mut user_name = [0u16; 64];
            let mut logon_id = 999u32;
            let mut flags = 999u32;
            assert_eq!(
                QueryCurrentWinStation(
                    ws_name.as_mut_ptr(),
                    user_name.as_mut_ptr(),
                    &mut logon_id,
                    &mut flags
                ),
                TRUE
            );
            assert!(!from_wide(ws_name.as_ptr()).is_empty());
            assert!(!from_wide(user_name.as_ptr()).is_empty());

            // Elapsed time math & formatting.
            let t0: i64 = WINDOWS_EPOCH_OFFSET_SECS * TICKS_PER_SECOND;
            let t1: i64 = t0 + (90_061 * TICKS_PER_SECOND); // 1d 1h 1m 1s
            assert_eq!(CalculateDiffTime(t0, t1), 90_061);
            let mut elapsed = ELAPSEDTIME {
                days: 0,
                hours: 0,
                minutes: 0,
                seconds: 0,
            };
            assert_eq!(CalculateElapsedTime(&t0, &t1, &mut elapsed), TRUE);
            assert_eq!(
                elapsed,
                ELAPSEDTIME {
                    days: 1,
                    hours: 1,
                    minutes: 1,
                    seconds: 1
                }
            );
            let mut ebuf = [0u16; 64];
            assert!(ElapsedTimeString(&elapsed, TRUE, ebuf.as_mut_ptr(), 64) > 0);
            assert_eq!(from_wide(ebuf.as_ptr()), "1+01:01:01");

            // Unix epoch 1970-01-01 00:00:00 formatting.
            let mut dbuf = [0u16; 64];
            assert!(DateTimeString(&t0, dbuf.as_mut_ptr(), 64) > 0);
            assert_eq!(from_wide(dbuf.as_ptr()), "1970-01-01 00:00:00");

            // Decorated async device name round-trip.
            let dev = to_wide_z("Standard Modem");
            let port = to_wide_z("COM3");
            let mut dec = [0u16; 128];
            assert_eq!(
                FormDecoratedAsyncDeviceName(dev.as_ptr(), port.as_ptr(), dec.as_mut_ptr(), 128),
                TRUE
            );
            assert_eq!(from_wide(dec.as_ptr()), "Standard Modem (COM3)");
            let mut p_dev = [0u16; 64];
            let mut p_port = [0u16; 32];
            assert_eq!(
                ParseDecoratedAsyncDeviceName(dec.as_ptr(), p_dev.as_mut_ptr(), 64, p_port.as_mut_ptr(), 32),
                TRUE
            );
            assert_eq!(from_wide(p_dev.as_ptr()), "Standard Modem");
            assert_eq!(from_wide(p_port.as_ptr()), "COM3");
        }
    }
}
