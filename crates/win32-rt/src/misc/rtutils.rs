// Ported from Wine 11.23 dlls/rtutils/ (LGPL-2.1-or-later)
//! `rtutils.dll`: Windows Routing and Remote Access (RRAS) trace & router event logging utilities.
//!
//! Provides real stateful trace client registration (`TraceRegisterExA/W`, `TraceDeregister*`),
//! printf/vprintf/puts/hexdump trace emission (`TracePrintf*`, `TraceVprintfEx*`, `TracePutsEx*`,
//! `TraceDumpEx*`), router event log source handles (`RouterLogRegister*`, `RouterLogDeregister*`,
//! `RouterLogEvent*`), and `LocalAlloc`-backed error string formatting (`RouterGetErrorStringA/W`).

use std::collections::{HashMap, VecDeque};
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

use crate::strings::{from_ansi, from_wide, to_wide_z};
use crate::teb::set_last_error;
use crate::types::err::*;
use crate::types::*;
use crate::va::{win64_varargs_thunk, VaList};

mod timers;
pub use timers::{
    CreateWaitEvent, CreateWaitEventBinding, CreateWaitTimer, DeRegisterWaitEventBinding,
    DeRegisterWaitEventBindingSelf, DeRegisterWaitEventsTimers, DeRegisterWaitEventsTimersSelf,
    DebugPrintWaitWorkerThreads, ListEntry, MprSetupProtocolEnum, MprSetupProtocolFree,
    QueueWorkItem, RegisterWaitEventBinding, RegisterWaitEventsTimers, SetIoCompletionProc,
    UpdateWaitTimer, WTFreeEvent, WTFreeTimer, WtEventEntry, WtTimerEntry, WtWorkItem,
    MPR_PROTOCOL_0,
};
// @exports CreateWaitEventBinding CreateWaitTimer DeRegisterWaitEventBinding
// @exports DeRegisterWaitEventBindingSelf DeRegisterWaitEventsTimers DeRegisterWaitEventsTimersSelf
// @exports DebugPrintWaitWorkerThreads MprSetupProtocolEnum MprSetupProtocolFree QueueWorkItem
// @exports RegisterWaitEventBinding RegisterWaitEventsTimers SetIoCompletionProc UpdateWaitTimer
// @exports WTFreeEvent WTFreeTimer

// CreateWaitEvent takes 10 parameters (2 stack slots past x7); bridge it on aarch64.
crate::win64_bridge!(fn CreateWaitEvent(
    HANDLE, *mut c_void, BOOL, BOOL, LPCSTR, BOOL, usize, LPVOID, DWORD, BOOL
) -> *mut WtEventEntry);
const CREATE_WAIT_EVENT_ENTRY: crate::Ptr = crate::Ptr(crate::bridge_entry!(CreateWaitEvent));

pub static EXTRA_EXPORTS: &[crate::Export] = &[
    crate::Export {
        name: "CreateWaitEvent",
        ptr: CREATE_WAIT_EVENT_ENTRY,
    },
];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// Constants (rtutils.h)
// ---------------------------------------------------------------------------

pub const INVALID_TRACEID: DWORD = 0xFFFF_FFFF;

pub const TRACE_USE_FILE: DWORD = 0x0000_0001;
pub const TRACE_USE_CONSOLE: DWORD = 0x0000_0002;
pub const TRACE_NO_STDINFO: DWORD = 0x0000_0001;
pub const TRACE_USE_MASK: DWORD = 0xFFFF_0000;

const EVENTLOG_ERROR_TYPE: DWORD = 0x0001;
const EVENTLOG_WARNING_TYPE: DWORD = 0x0002;
const LPTR: u32 = 0x0040;
const MAX_HISTORY_PER_CLIENT: usize = 256;

// ---------------------------------------------------------------------------
// Internal state
// ---------------------------------------------------------------------------

struct TraceClient {
    name: String,
    _flags: DWORD,
    history: VecDeque<String>,
}

struct RouterLogClient {
    source: String,
    events: VecDeque<String>,
}

#[derive(Default)]
struct RtutilsState {
    traces: HashMap<DWORD, TraceClient>,
    router_logs: HashMap<usize, RouterLogClient>,
}

static NEXT_TRACE_ID: AtomicU32 = AtomicU32::new(1);
static NEXT_ROUTER_HANDLE: AtomicUsize = AtomicUsize::new(0x5254_0001);

fn rt_state() -> &'static Mutex<RtutilsState> {
    static STATE: OnceLock<Mutex<RtutilsState>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(RtutilsState::default()))
}

fn record_trace_line(trace_id: DWORD, line: String) -> DWORD {
    if trace_id == INVALID_TRACEID {
        return 0;
    }
    let mut st = rt_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(client) = st.traces.get_mut(&trace_id) else {
        return 0;
    };
    let char_count = line.chars().count() as DWORD;
    log::debug!(target: "rtutils", "[{}] {}", client.name, line);
    if client.history.len() >= MAX_HISTORY_PER_CLIENT {
        client.history.pop_front();
    }
    client.history.push_back(line);
    char_count
}

fn record_router_event(
    h_log: HANDLE,
    event_type: DWORD,
    msg_id: DWORD,
    substrings: &[String],
    error_code: DWORD,
) {
    if h_log.is_null() {
        return;
    }
    let mut st = rt_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(client) = st.router_logs.get_mut(&(h_log as usize)) else {
        return;
    };
    let msg = format!(
        "[{}] msg={:#x} err={} args={:?}",
        client.source, msg_id, error_code, substrings
    );
    match event_type {
        EVENTLOG_ERROR_TYPE => log::warn!(target: "rtutils", "RouterLog ERROR: {msg}"),
        EVENTLOG_WARNING_TYPE => log::warn!(target: "rtutils", "RouterLog WARN: {msg}"),
        _ => log::debug!(target: "rtutils", "RouterLog INFO: {msg}"),
    }
    if client.events.len() >= MAX_HISTORY_PER_CLIENT {
        client.events.pop_front();
    }
    client.events.push_back(msg);
}

fn format_dump_lines(
    bytes: &[u8],
    base_addr: usize,
    group_size: DWORD,
    addr_prefix: bool,
    prefix: &str,
) -> Vec<String> {
    let grp = match group_size {
        2 => 2usize,
        4 => 4usize,
        _ => 1usize,
    };
    let mut lines = Vec::new();
    for (row, chunk) in bytes.chunks(16).enumerate() {
        let mut line = String::new();
        if !prefix.is_empty() {
            line.push_str(prefix);
        }
        if addr_prefix {
            line.push_str(&format!("{:08X}: ", base_addr.wrapping_add(row * 16)));
        }
        let mut i = 0usize;
        while i < chunk.len() {
            if grp == 4 && i + 4 <= chunk.len() {
                let v = u32::from_le_bytes([chunk[i], chunk[i + 1], chunk[i + 2], chunk[i + 3]]);
                line.push_str(&format!("{v:08X} "));
                i += 4;
            } else if grp == 2 && i + 2 <= chunk.len() {
                let v = u16::from_le_bytes([chunk[i], chunk[i + 1]]);
                line.push_str(&format!("{v:04X} "));
                i += 2;
            } else {
                line.push_str(&format!("{:02X} ", chunk[i]));
                i += 1;
            }
        }
        line.push('|');
        for &b in chunk {
            let ch = if (0x20..=0x7E).contains(&b) { b as char } else { '.' };
            line.push(ch);
        }
        line.push('|');
        lines.push(line);
    }
    lines
}

fn error_code_message(code: DWORD) -> String {
    match code {
        0 => "The operation completed successfully.".to_string(),
        ERROR_INVALID_FUNCTION => "Incorrect function.".to_string(),
        ERROR_FILE_NOT_FOUND => "The system cannot find the file specified.".to_string(),
        ERROR_PATH_NOT_FOUND => "The system cannot find the path specified.".to_string(),
        ERROR_ACCESS_DENIED => "Access is denied.".to_string(),
        ERROR_INVALID_HANDLE => "The handle is invalid.".to_string(),
        ERROR_NOT_ENOUGH_MEMORY | ERROR_OUTOFMEMORY => "Not enough memory resources are available.".to_string(),
        ERROR_NOT_SUPPORTED => "The request is not supported.".to_string(),
        ERROR_INVALID_PARAMETER => "The parameter is incorrect.".to_string(),
        ERROR_INSUFFICIENT_BUFFER => "The data area passed to a system call is too small.".to_string(),
        ERROR_MORE_DATA => "More data is available.".to_string(),
        ERROR_NO_MORE_ITEMS => "No more data is available.".to_string(),
        600 => "An operation is pending.".to_string(),
        602 => "The port is already open.".to_string(),
        603 => "Caller's buffer is too small.".to_string(),
        608 => "The device does not exist.".to_string(),
        619 => "A connection to the remote computer could not be established.".to_string(),
        623 => "The system could not find the phone book entry for this connection.".to_string(),
        691 => "The remote connection was denied because the user name and password combination was not recognized.".to_string(),
        797 => "A connection to the remote computer could not be established because the modem was not found.".to_string(),
        _ => format!("Routing and Remote Access error {code}."),
    }
}

// ---------------------------------------------------------------------------
// Trace registration & emission APIs
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn TraceRegisterExW(lpsz_caller_name: LPCWSTR, dw_flags: DWORD) -> DWORD {
    if lpsz_caller_name.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return INVALID_TRACEID;
    }
    let name = from_wide(lpsz_caller_name);
    if name.is_empty() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return INVALID_TRACEID;
    }
    let id = NEXT_TRACE_ID.fetch_add(1, Ordering::Relaxed);
    let mut st = rt_state().lock().unwrap_or_else(|e| e.into_inner());
    st.traces.insert(
        id,
        TraceClient {
            name,
            _flags: dw_flags,
            history: VecDeque::new(),
        },
    );
    id
}

pub unsafe extern "win64" fn TraceRegisterExA(lpsz_caller_name: LPCSTR, dw_flags: DWORD) -> DWORD {
    if lpsz_caller_name.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return INVALID_TRACEID;
    }
    let name = from_ansi(lpsz_caller_name);
    if name.is_empty() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return INVALID_TRACEID;
    }
    let w = to_wide_z(&name);
    TraceRegisterExW(w.as_ptr(), dw_flags)
}

pub unsafe extern "win64" fn TraceDeregisterExW(dw_trace_id: DWORD, _dw_flags: DWORD) -> DWORD {
    if dw_trace_id == INVALID_TRACEID {
        return ERROR_INVALID_PARAMETER;
    }
    let mut st = rt_state().lock().unwrap_or_else(|e| e.into_inner());
    if st.traces.remove(&dw_trace_id).is_some() {
        ERROR_SUCCESS
    } else {
        ERROR_INVALID_PARAMETER
    }
}

pub unsafe extern "win64" fn TraceDeregisterExA(dw_trace_id: DWORD, dw_flags: DWORD) -> DWORD {
    TraceDeregisterExW(dw_trace_id, dw_flags)
}

pub unsafe extern "win64" fn TraceDeregisterW(dw_trace_id: DWORD) -> DWORD {
    TraceDeregisterExW(dw_trace_id, 0)
}

pub unsafe extern "win64" fn TraceDeregisterA(dw_trace_id: DWORD) -> DWORD {
    TraceDeregisterExW(dw_trace_id, 0)
}

pub unsafe extern "win64" fn TraceVprintfExA(
    dw_trace_id: DWORD,
    _dw_flags: DWORD,
    lpsz_format: LPCSTR,
    arglist: *const u8,
) -> DWORD {
    if dw_trace_id == INVALID_TRACEID || lpsz_format.is_null() {
        return 0;
    }
    let Some(bytes) = crate::ucrt::printf::format_narrow_va(lpsz_format, arglist) else {
        return 0;
    };
    let text = String::from_utf8_lossy(&bytes).into_owned();
    record_trace_line(dw_trace_id, text)
}

pub unsafe extern "win64" fn TraceVprintfExW(
    dw_trace_id: DWORD,
    _dw_flags: DWORD,
    lpsz_format: LPCWSTR,
    arglist: *const u8,
) -> DWORD {
    if dw_trace_id == INVALID_TRACEID || lpsz_format.is_null() {
        return 0;
    }
    let Some(units) = crate::ucrt::printf::format_wide_va(lpsz_format, arglist) else {
        return 0;
    };
    let text = String::from_utf16_lossy(&units);
    record_trace_line(dw_trace_id, text)
}

unsafe extern "win64" fn trace_printf_a_impl(args: *const u64) -> i32 {
    let mut va = VaList::new(args as *const u8);
    let trace_id = va.next_u64() as DWORD;
    let fmt = va.next_ptr::<u8>() as LPCSTR;
    TraceVprintfExA(trace_id, 0, fmt, va.as_ptr()) as i32
}

unsafe extern "win64" fn trace_printf_w_impl(args: *const u64) -> i32 {
    let mut va = VaList::new(args as *const u8);
    let trace_id = va.next_u64() as DWORD;
    let fmt = va.next_ptr::<u16>() as LPCWSTR;
    TraceVprintfExW(trace_id, 0, fmt, va.as_ptr()) as i32
}

unsafe extern "win64" fn trace_printf_ex_a_impl(args: *const u64) -> i32 {
    let mut va = VaList::new(args as *const u8);
    let trace_id = va.next_u64() as DWORD;
    let flags = va.next_u64() as DWORD;
    let fmt = va.next_ptr::<u8>() as LPCSTR;
    TraceVprintfExA(trace_id, flags, fmt, va.as_ptr()) as i32
}

unsafe extern "win64" fn trace_printf_ex_w_impl(args: *const u64) -> i32 {
    let mut va = VaList::new(args as *const u8);
    let trace_id = va.next_u64() as DWORD;
    let flags = va.next_u64() as DWORD;
    let fmt = va.next_ptr::<u16>() as LPCWSTR;
    TraceVprintfExW(trace_id, flags, fmt, va.as_ptr()) as i32
}

win64_varargs_thunk!(TracePrintfA => trace_printf_a_impl);
win64_varargs_thunk!(TracePrintfW => trace_printf_w_impl);
win64_varargs_thunk!(TracePrintfExA => trace_printf_ex_a_impl);
win64_varargs_thunk!(TracePrintfExW => trace_printf_ex_w_impl);

pub unsafe extern "win64" fn TracePutsExA(
    dw_trace_id: DWORD,
    _dw_flags: DWORD,
    lpsz_string: LPCSTR,
) -> DWORD {
    if dw_trace_id == INVALID_TRACEID || lpsz_string.is_null() {
        return 0;
    }
    record_trace_line(dw_trace_id, from_ansi(lpsz_string))
}

pub unsafe extern "win64" fn TracePutsExW(
    dw_trace_id: DWORD,
    _dw_flags: DWORD,
    lpsz_string: LPCWSTR,
) -> DWORD {
    if dw_trace_id == INVALID_TRACEID || lpsz_string.is_null() {
        return 0;
    }
    record_trace_line(dw_trace_id, from_wide(lpsz_string))
}

pub unsafe extern "win64" fn TraceDumpExA(
    dw_trace_id: DWORD,
    _dw_flags: DWORD,
    lpb_bytes: *const u8,
    dw_byte_count: DWORD,
    dw_group_size: DWORD,
    b_address_prefix: BOOL,
    lpsz_prefix: LPCSTR,
) -> DWORD {
    if dw_trace_id == INVALID_TRACEID || lpb_bytes.is_null() || dw_byte_count == 0 {
        return 0;
    }
    let prefix = if lpsz_prefix.is_null() {
        String::new()
    } else {
        from_ansi(lpsz_prefix)
    };
    let count = (dw_byte_count as usize).min(64 * 1024);
    let data = std::slice::from_raw_parts(lpb_bytes, count);
    let lines = format_dump_lines(data, lpb_bytes as usize, dw_group_size, b_address_prefix != FALSE, &prefix);
    let mut total = 0u32;
    for line in lines {
        let written = record_trace_line(dw_trace_id, line);
        if written == 0 {
            return 0;
        }
        total = total.saturating_add(written);
    }
    total
}

pub unsafe extern "win64" fn TraceDumpExW(
    dw_trace_id: DWORD,
    _dw_flags: DWORD,
    lpb_bytes: *const u8,
    dw_byte_count: DWORD,
    dw_group_size: DWORD,
    b_address_prefix: BOOL,
    lpsz_prefix: LPCWSTR,
) -> DWORD {
    if dw_trace_id == INVALID_TRACEID || lpb_bytes.is_null() || dw_byte_count == 0 {
        return 0;
    }
    let prefix = if lpsz_prefix.is_null() {
        String::new()
    } else {
        from_wide(lpsz_prefix)
    };
    let count = (dw_byte_count as usize).min(64 * 1024);
    let data = std::slice::from_raw_parts(lpb_bytes, count);
    let lines = format_dump_lines(data, lpb_bytes as usize, dw_group_size, b_address_prefix != FALSE, &prefix);
    let mut total = 0u32;
    for line in lines {
        let written = record_trace_line(dw_trace_id, line);
        if written == 0 {
            return 0;
        }
        total = total.saturating_add(written);
    }
    total
}

pub unsafe extern "win64" fn TraceGetConsoleW(
    dw_trace_id: DWORD,
    lph_console: *mut HANDLE,
) -> DWORD {
    if lph_console.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    std::ptr::write_unaligned(lph_console, std::ptr::null_mut());
    let st = rt_state().lock().unwrap_or_else(|e| e.into_inner());
    if !st.traces.contains_key(&dw_trace_id) {
        return ERROR_INVALID_PARAMETER;
    }
    ERROR_NOT_SUPPORTED
}

pub unsafe extern "win64" fn TraceGetConsoleA(
    dw_trace_id: DWORD,
    lph_console: *mut HANDLE,
) -> DWORD {
    TraceGetConsoleW(dw_trace_id, lph_console)
}

// ---------------------------------------------------------------------------
// Router event logging & error string APIs
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn RouterLogRegisterW(lpsz_source: LPCWSTR) -> HANDLE {
    if lpsz_source.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return std::ptr::null_mut();
    }
    let source = from_wide(lpsz_source);
    if source.is_empty() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return std::ptr::null_mut();
    }
    let id = NEXT_ROUTER_HANDLE.fetch_add(4, Ordering::Relaxed);
    let mut st = rt_state().lock().unwrap_or_else(|e| e.into_inner());
    st.router_logs.insert(
        id,
        RouterLogClient {
            source,
            events: VecDeque::new(),
        },
    );
    id as HANDLE
}

pub unsafe extern "win64" fn RouterLogRegisterA(lpsz_source: LPCSTR) -> HANDLE {
    if lpsz_source.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return std::ptr::null_mut();
    }
    let source = from_ansi(lpsz_source);
    if source.is_empty() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return std::ptr::null_mut();
    }
    let w = to_wide_z(&source);
    RouterLogRegisterW(w.as_ptr())
}

pub unsafe extern "win64" fn RouterLogDeregisterW(h_log_handle: HANDLE) {
    if h_log_handle.is_null() {
        return;
    }
    let mut st = rt_state().lock().unwrap_or_else(|e| e.into_inner());
    st.router_logs.remove(&(h_log_handle as usize));
}

pub unsafe extern "win64" fn RouterLogDeregisterA(h_log_handle: HANDLE) {
    RouterLogDeregisterW(h_log_handle);
}

pub unsafe extern "win64" fn RouterLogEventA(
    h_log_handle: HANDLE,
    dw_event_type: DWORD,
    dw_message_id: DWORD,
    dw_sub_string_count: DWORD,
    plpsz_sub_string_array: *const LPCSTR,
    dw_error_code: DWORD,
) {
    let mut subs = Vec::new();
    if !plpsz_sub_string_array.is_null() {
        let count = (dw_sub_string_count as usize).min(64);
        for i in 0..count {
            let p = std::ptr::read_unaligned(plpsz_sub_string_array.add(i));
            if !p.is_null() {
                subs.push(from_ansi(p));
            }
        }
    }
    record_router_event(h_log_handle, dw_event_type, dw_message_id, &subs, dw_error_code);
}

pub unsafe extern "win64" fn RouterLogEventW(
    h_log_handle: HANDLE,
    dw_event_type: DWORD,
    dw_message_id: DWORD,
    dw_sub_string_count: DWORD,
    plpsz_sub_string_array: *const LPCWSTR,
    dw_error_code: DWORD,
) {
    let mut subs = Vec::new();
    if !plpsz_sub_string_array.is_null() {
        let count = (dw_sub_string_count as usize).min(64);
        for i in 0..count {
            let p = std::ptr::read_unaligned(plpsz_sub_string_array.add(i));
            if !p.is_null() {
                subs.push(from_wide(p));
            }
        }
    }
    record_router_event(h_log_handle, dw_event_type, dw_message_id, &subs, dw_error_code);
}

pub unsafe extern "win64" fn RouterLogEventDataA(
    h_log_handle: HANDLE,
    dw_event_type: DWORD,
    dw_message_id: DWORD,
    dw_sub_string_count: DWORD,
    plpsz_sub_string_array: *const LPCSTR,
    _dw_data_bytes: DWORD,
    _lpb_data_bytes: *const u8,
) {
    RouterLogEventA(
        h_log_handle,
        dw_event_type,
        dw_message_id,
        dw_sub_string_count,
        plpsz_sub_string_array,
        0,
    );
}

pub unsafe extern "win64" fn RouterLogEventDataW(
    h_log_handle: HANDLE,
    dw_event_type: DWORD,
    dw_message_id: DWORD,
    dw_sub_string_count: DWORD,
    plpsz_sub_string_array: *const LPCWSTR,
    _dw_data_bytes: DWORD,
    _lpb_data_bytes: *const u8,
) {
    RouterLogEventW(
        h_log_handle,
        dw_event_type,
        dw_message_id,
        dw_sub_string_count,
        plpsz_sub_string_array,
        0,
    );
}

pub unsafe extern "win64" fn RouterLogEventStringA(
    h_log_handle: HANDLE,
    dw_event_type: DWORD,
    dw_message_id: DWORD,
    dw_sub_string_count: DWORD,
    plpsz_sub_string_array: *const LPCSTR,
    dw_error_code: DWORD,
    _dw_error_index: DWORD,
) {
    RouterLogEventA(
        h_log_handle,
        dw_event_type,
        dw_message_id,
        dw_sub_string_count,
        plpsz_sub_string_array,
        dw_error_code,
    );
}

pub unsafe extern "win64" fn RouterLogEventStringW(
    h_log_handle: HANDLE,
    dw_event_type: DWORD,
    dw_message_id: DWORD,
    dw_sub_string_count: DWORD,
    plpsz_sub_string_array: *const LPCWSTR,
    dw_error_code: DWORD,
    _dw_error_index: DWORD,
) {
    RouterLogEventW(
        h_log_handle,
        dw_event_type,
        dw_message_id,
        dw_sub_string_count,
        plpsz_sub_string_array,
        dw_error_code,
    );
}

pub unsafe extern "win64" fn RouterLogEventValistExA(
    h_log_handle: HANDLE,
    dw_event_type: DWORD,
    dw_error_code: DWORD,
    dw_message_id: DWORD,
    ptsz_format: LPCSTR,
    arglist: *const u8,
) {
    let mut subs = Vec::new();
    if !ptsz_format.is_null() {
        if let Some(bytes) = crate::ucrt::printf::format_narrow_va(ptsz_format, arglist) {
            subs.push(String::from_utf8_lossy(&bytes).into_owned());
        }
    }
    record_router_event(h_log_handle, dw_event_type, dw_message_id, &subs, dw_error_code);
}

pub unsafe extern "win64" fn RouterLogEventValistExW(
    h_log_handle: HANDLE,
    dw_event_type: DWORD,
    dw_error_code: DWORD,
    dw_message_id: DWORD,
    ptsz_format: LPCWSTR,
    arglist: *const u8,
) {
    let mut subs = Vec::new();
    if !ptsz_format.is_null() {
        if let Some(units) = crate::ucrt::printf::format_wide_va(ptsz_format, arglist) {
            subs.push(String::from_utf16_lossy(&units));
        }
    }
    record_router_event(h_log_handle, dw_event_type, dw_message_id, &subs, dw_error_code);
}

unsafe extern "win64" fn router_log_event_ex_a_impl(args: *const u64) -> i32 {
    let mut va = VaList::new(args as *const u8);
    let h_log = va.next_ptr::<c_void>();
    let event_type = va.next_u64() as DWORD;
    let error_code = va.next_u64() as DWORD;
    let msg_id = va.next_u64() as DWORD;
    let fmt = va.next_ptr::<u8>() as LPCSTR;
    RouterLogEventValistExA(h_log, event_type, error_code, msg_id, fmt, va.as_ptr());
    0
}

unsafe extern "win64" fn router_log_event_ex_w_impl(args: *const u64) -> i32 {
    let mut va = VaList::new(args as *const u8);
    let h_log = va.next_ptr::<c_void>();
    let event_type = va.next_u64() as DWORD;
    let error_code = va.next_u64() as DWORD;
    let msg_id = va.next_u64() as DWORD;
    let fmt = va.next_ptr::<u16>() as LPCWSTR;
    RouterLogEventValistExW(h_log, event_type, error_code, msg_id, fmt, va.as_ptr());
    0
}

win64_varargs_thunk!(RouterLogEventExA => router_log_event_ex_a_impl);
win64_varargs_thunk!(RouterLogEventExW => router_log_event_ex_w_impl);

pub unsafe extern "win64" fn RouterGetErrorStringA(
    dw_error: DWORD,
    lplpsz_error_string: *mut LPSTR,
) -> DWORD {
    if lplpsz_error_string.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let msg = error_code_message(dw_error);
    let mut bytes = msg.into_bytes();
    bytes.push(0);
    let mem = crate::kernel32::memory::LocalAlloc(LPTR, bytes.len()) as *mut u8;
    if mem.is_null() {
        std::ptr::write_unaligned(lplpsz_error_string, std::ptr::null_mut());
        return ERROR_OUTOFMEMORY;
    }
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), mem, bytes.len());
    std::ptr::write_unaligned(lplpsz_error_string, mem);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn RouterGetErrorStringW(
    dw_error: DWORD,
    lplpsz_error_string: *mut LPWSTR,
) -> DWORD {
    if lplpsz_error_string.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let msg = error_code_message(dw_error);
    let wide = to_wide_z(&msg);
    let byte_len = wide.len() * 2;
    let mem = crate::kernel32::memory::LocalAlloc(LPTR, byte_len) as *mut u16;
    if mem.is_null() {
        std::ptr::write_unaligned(lplpsz_error_string, std::ptr::null_mut());
        return ERROR_OUTOFMEMORY;
    }
    std::ptr::copy_nonoverlapping(wide.as_ptr() as *const u8, mem as *mut u8, byte_len);
    std::ptr::write_unaligned(lplpsz_error_string, mem);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn RouterAssert(
    psz_failed_assertion: LPCSTR,
    psz_file_name: LPCSTR,
    dw_line_number: DWORD,
    psz_message: LPCSTR,
) {
    let expr = if psz_failed_assertion.is_null() { String::new() } else { from_ansi(psz_failed_assertion) };
    let file = if psz_file_name.is_null() { String::new() } else { from_ansi(psz_file_name) };
    let msg = if psz_message.is_null() { String::new() } else { from_ansi(psz_message) };
    log::warn!(target: "rtutils", "RouterAssert failed: {expr} at {file}:{dw_line_number} ({msg})");
}

pub unsafe extern "win64" fn LogErrorA(
    dw_message_id: DWORD,
    c_num_sub_strings: DWORD,
    plpsz_sub_strings: *const LPCSTR,
    dw_error_code: DWORD,
) {
    let mut subs = Vec::new();
    if !plpsz_sub_strings.is_null() {
        for i in 0..(c_num_sub_strings as usize).min(64) {
            let p = std::ptr::read_unaligned(plpsz_sub_strings.add(i));
            if !p.is_null() {
                subs.push(from_ansi(p));
            }
        }
    }
    log::warn!(target: "rtutils", "LogErrorA msg={dw_message_id:#x} err={dw_error_code} subs={subs:?}");
}

pub unsafe extern "win64" fn LogErrorW(
    dw_message_id: DWORD,
    c_num_sub_strings: DWORD,
    plpsz_sub_strings: *const LPCWSTR,
    dw_error_code: DWORD,
) {
    let mut subs = Vec::new();
    if !plpsz_sub_strings.is_null() {
        for i in 0..(c_num_sub_strings as usize).min(64) {
            let p = std::ptr::read_unaligned(plpsz_sub_strings.add(i));
            if !p.is_null() {
                subs.push(from_wide(p));
            }
        }
    }
    log::warn!(target: "rtutils", "LogErrorW msg={dw_message_id:#x} err={dw_error_code} subs={subs:?}");
}

pub unsafe extern "win64" fn LogEventA(
    w_event_type: DWORD,
    dw_message_id: DWORD,
    c_num_sub_strings: DWORD,
    plpsz_sub_strings: *const LPCSTR,
) {
    let _ = w_event_type;
    LogErrorA(dw_message_id, c_num_sub_strings, plpsz_sub_strings, 0);
}

pub unsafe extern "win64" fn LogEventW(
    w_event_type: DWORD,
    dw_message_id: DWORD,
    c_num_sub_strings: DWORD,
    plpsz_sub_strings: *const LPCWSTR,
) {
    let _ = w_event_type;
    LogErrorW(dw_message_id, c_num_sub_strings, plpsz_sub_strings, 0);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exports_present_in_rtutils_table() {
        for sym in [
            "TraceRegisterExA",
            "TraceRegisterExW",
            "TraceDeregisterExA",
            "TraceDeregisterExW",
            "TraceDeregisterA",
            "TraceDeregisterW",
            "TracePrintfA",
            "TracePrintfW",
            "TracePrintfExA",
            "TracePrintfExW",
            "TraceVprintfExA",
            "TraceVprintfExW",
            "TracePutsExA",
            "TracePutsExW",
            "TraceDumpExA",
            "TraceDumpExW",
            "RouterLogRegisterA",
            "RouterLogRegisterW",
            "RouterLogDeregisterA",
            "RouterLogDeregisterW",
            "RouterLogEventA",
            "RouterLogEventW",
            "RouterGetErrorStringA",
            "RouterGetErrorStringW",
        ] {
            assert!(crate::lookup("rtutils.dll", sym).is_some(), "missing rtutils.dll!{sym}");
        }
    }

    #[test]
    fn trace_register_puts_vprintf_dump_deregister() {
        unsafe {
            assert_eq!(TraceRegisterExA(std::ptr::null(), 0), INVALID_TRACEID);
            assert_eq!(TraceRegisterExW(std::ptr::null(), 0), INVALID_TRACEID);

            let id_a = TraceRegisterExA(b"RasClient\0".as_ptr(), TRACE_USE_FILE);
            assert_ne!(id_a, INVALID_TRACEID);

            let n1 = TracePutsExA(id_a, 0, b"hello world\0".as_ptr());
            assert_eq!(n1, 11);

            // TraceVprintfExA with format arguments
            let va_args: [u64; 2] = [b"eth0\0".as_ptr() as u64, 42u64];
            let n2 = TraceVprintfExA(
                id_a,
                0,
                b"iface=%s mtu=%u\0".as_ptr(),
                va_args.as_ptr() as *const u8,
            );
            assert_eq!(n2, "iface=eth0 mtu=42".len() as u32);

            // TraceDumpExA
            let payload = b"ABCDEFGHIJKLMNOP1234";
            let n3 = TraceDumpExA(id_a, 0, payload.as_ptr(), payload.len() as u32, 4, TRUE, b"PKT ".as_ptr());
            assert!(n3 > 0);

            {
                let st = rt_state().lock().unwrap_or_else(|e| e.into_inner());
                let cli = st.traces.get(&id_a).unwrap();
                assert_eq!(cli.history[0], "hello world");
                assert_eq!(cli.history[1], "iface=eth0 mtu=42");
                assert!(cli.history[2].starts_with("PKT "));
                assert!(cli.history[2].contains("|ABCDEFGHIJKLMNOP|"));
            }

            assert_eq!(TraceDeregisterA(id_a), ERROR_SUCCESS);
            assert_eq!(TraceDeregisterA(id_a), ERROR_INVALID_PARAMETER);
            assert_eq!(TracePutsExA(id_a, 0, b"after close\0".as_ptr()), 0);
        }
    }

    #[test]
    fn trace_wide_and_varargs_thunks() {
        unsafe {
            let name = to_wide_z("IpRouter");
            let id_w = TraceRegisterExW(name.as_ptr(), TRACE_USE_CONSOLE);
            assert_ne!(id_w, INVALID_TRACEID);

            let fmt_w = to_wide_z("route %d -> %s");
            let dst_w = to_wide_z("10.0.0.1");
            let va_args: [u64; 2] = [7u64, dst_w.as_ptr() as u64];
            let written = TraceVprintfExW(id_w, 0, fmt_w.as_ptr(), va_args.as_ptr() as *const u8);
            assert_eq!(written, "route 7 -> 10.0.0.1".len() as u32);

            // Test variadic impl directly via raw slot array
            let msg_w = to_wide_z("port=%u");
            let slots: [u64; 4] = [id_w as u64, 0, msg_w.as_ptr() as u64, 443];
            assert_eq!(trace_printf_ex_w_impl(slots.as_ptr()), 8);

            let msg_a = b"code=%d\0";
            let slots_a: [u64; 3] = [id_w as u64, msg_a.as_ptr() as u64, 200];
            assert_eq!(trace_printf_a_impl(slots_a.as_ptr()), 8);

            assert_eq!(TraceDeregisterExW(id_w, 0), ERROR_SUCCESS);
        }
    }

    #[test]
    fn router_log_and_error_strings() {
        unsafe {
            assert!(RouterLogRegisterA(std::ptr::null()).is_null());
            let h = RouterLogRegisterA(b"RemoteAccess\0".as_ptr());
            assert!(!h.is_null());

            let s1 = b"ppp0\0".as_ptr();
            let subs = [s1];
            RouterLogEventA(h, EVENTLOG_WARNING_TYPE, 20100, 1, subs.as_ptr(), ERROR_ACCESS_DENIED);
            {
                let st = rt_state().lock().unwrap_or_else(|e| e.into_inner());
                let rl = st.router_logs.get(&(h as usize)).unwrap();
                assert_eq!(rl.events.len(), 1);
                assert!(rl.events[0].contains("ppp0"));
            }
            RouterLogDeregisterA(h);

            // Error string A
            assert_eq!(RouterGetErrorStringA(5, std::ptr::null_mut()), ERROR_INVALID_PARAMETER);
            let mut ptr_a: LPSTR = std::ptr::null_mut();
            assert_eq!(RouterGetErrorStringA(ERROR_ACCESS_DENIED, &mut ptr_a), ERROR_SUCCESS);
            assert!(!ptr_a.is_null());
            assert_eq!(from_ansi(ptr_a), "Access is denied.");
            crate::kernel32::memory::LocalFree(ptr_a as *mut c_void);

            // Error string W
            let mut ptr_w: LPWSTR = std::ptr::null_mut();
            assert_eq!(RouterGetErrorStringW(691, &mut ptr_w), ERROR_SUCCESS);
            assert!(!ptr_w.is_null());
            assert!(from_wide(ptr_w).contains("remote connection was denied"));
            crate::kernel32::memory::LocalFree(ptr_w as *mut c_void);
        }
    }
}
