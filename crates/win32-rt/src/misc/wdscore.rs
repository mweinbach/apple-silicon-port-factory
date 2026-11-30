// Ported from Wine 11.23 dlls/wdscore/ (LGPL-2.1-or-later)
//! `wdscore.dll`: Windows Deployment Services Core (Panther setup engine).
//!
//! Provides Panther setup logging (`WdsSetupLogInit`, `WdsSetupLogDestroy`,
//! `WdsSetupLogMessageA`, `WdsSetupLogMessageW`, `WdsGenericSetupLogInit`,
//! `WdsGetSetupLog`, `WdsLogCreate`, `WdsLogDestroy`), formatted partial
//! message builders (`ConstructPartialMsgVA`, `ConstructPartialMsgVW`,
//! `ConstructPartialMsgIfA`, `ConstructPartialMsgIfW`, `CurrentIP`), an
//! in-memory typed blackboard & collection engine (`WdsCreateBlackboard`,
//! `WdsSetBlackboardValue`, `WdsGetBlackboardValue`, `WdsAllocCollection`,
//! `WdsPackCollection`/`WdsUnpackCollection`), major/minor task tracking,
//! execution group state, and sequential memory helpers.

use crate::strings::{from_ansi, read_wide_z_opt, to_wide_z};
use crate::teb::set_last_error;
use crate::types::{err::*, BOOL, DWORD, FALSE, HANDLE, LPCSTR, LPCWSTR, LPSTR, LPVOID, LPWSTR, TRUE};
use std::collections::{BTreeMap, HashMap};
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[
    crate::Export {
        name: "g_bEnableDiagnosticMode",
        ptr: crate::Ptr(&G_ENABLE_DIAGNOSTIC_MODE as *const AtomicU32 as *const ()),
    },
    crate::Export {
        name: "g_Kernel32",
        ptr: crate::Ptr(&G_KERNEL32 as *const AtomicUsize as *const ()),
    },
];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// Constants & WDS_DATA ABI layout
// ---------------------------------------------------------------------------

pub const WDS_LOG_SEVERITY_INFO: DWORD = 0x0400_0000;
pub const WDS_LOG_SEVERITY_WARNING: DWORD = 0x0300_0000;
pub const WDS_LOG_SEVERITY_ERROR: DWORD = 0x0200_0000;
pub const WDS_LOG_SEVERITY_FATAL: DWORD = 0x0100_0000;

pub const WDS_DATA_NONE: DWORD = 0;
pub const WDS_DATA_STRING: DWORD = 1;
pub const WDS_DATA_UINT32: DWORD = 2;
pub const WDS_DATA_UINT64: DWORD = 3;
pub const WDS_DATA_BINARY: DWORD = 4;
pub const WDS_DATA_STRING_A: DWORD = 5;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct WdsData {
    pub dw_type: DWORD,
    pub cb_data: DWORD,
    pub data: *mut u8,
}
const _: () = assert!(std::mem::size_of::<WdsData>() == 16);

// ---------------------------------------------------------------------------
// Global State
// ---------------------------------------------------------------------------

static G_ENABLE_DIAGNOSTIC_MODE: AtomicU32 = AtomicU32::new(0);
static G_KERNEL32: AtomicUsize = AtomicUsize::new(0);
static ASSERT_FLAGS: AtomicU32 = AtomicU32::new(0);
static UI_LANGUAGE: AtomicU32 = AtomicU32::new(0x0409); // en-US
static EXIT_ENABLED: AtomicBool = AtomicBool::new(false);
static NEXT_HANDLE: AtomicUsize = AtomicUsize::new(0x5744_0001);

fn alloc_handle() -> usize {
    NEXT_HANDLE.fetch_add(1, Ordering::Relaxed)
}

#[derive(Clone, Debug)]
struct PartialMsg {
    severity: DWORD,
    text: String,
}

#[derive(Clone, Debug)]
struct StoredValue {
    ty: DWORD,
    bytes: Vec<u8>,
}

#[derive(Clone, Debug, Default)]
struct Blackboard {
    items: BTreeMap<(String, String), StoredValue>,
}

#[derive(Clone, Debug)]
struct BbEnumCursor {
    entries: Vec<(String, String, StoredValue)>,
    index: usize,
}

#[derive(Clone, Debug, Default)]
struct Collection {
    values: Vec<StoredValue>,
}

#[derive(Clone, Debug)]
struct CollEnumCursor {
    values: Vec<StoredValue>,
    index: usize,
}

#[derive(Default)]
struct WdsState {
    initialized: bool,
    setup_log_handle: usize,
    setup_log_path: Option<String>,
    log_lines: Vec<String>,
    logs: HashMap<usize, Option<String>>,
    providers: HashMap<usize, usize>,
    partial_msgs: HashMap<usize, PartialMsg>,
    blackboards: HashMap<usize, Blackboard>,
    bb_enums: HashMap<usize, BbEnumCursor>,
    collections: HashMap<usize, Collection>,
    coll_enums: HashMap<usize, CollEnumCursor>,
    major_task: String,
    minor_task: String,
    current_exec_group: String,
    next_exec_group: String,
    exec_group_locked: bool,
    subscriptions: HashMap<usize, String>,
}

fn state() -> &'static Mutex<WdsState> {
    static STATE: OnceLock<Mutex<WdsState>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(WdsState::default()))
}

unsafe fn copy_ansi_out(dst: LPSTR, cap: usize, text: &str) -> usize {
    if dst.is_null() || cap == 0 {
        return 0;
    }
    let bytes = text.as_bytes();
    let n = bytes.len().min(cap.saturating_sub(1));
    if n > 0 {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), dst, n);
    }
    std::ptr::write_unaligned(dst.add(n), 0u8);
    n
}

unsafe fn copy_wide_out(dst: LPWSTR, cap: usize, text: &str) -> usize {
    if dst.is_null() || cap == 0 {
        return 0;
    }
    let wide: Vec<u16> = text.encode_utf16().collect();
    let n = wide.len().min(cap.saturating_sub(1));
    if n > 0 {
        std::ptr::copy_nonoverlapping(wide.as_ptr() as *const u8, dst as *mut u8, n * 2);
    }
    std::ptr::write_unaligned(dst.add(n), 0u16);
    n
}

/// Safe printf-subset formatter for `ConstructPartialMsgVA`/`VW` consuming a
/// `va_list` represented as a pointer to packed 64-bit Win64 argument slots.
unsafe fn format_printf_slots(fmt: &str, va: *const u64, wide_default: bool) -> String {
    if va.is_null() || !fmt.contains('%') {
        return fmt.to_string();
    }
    let mut out = String::with_capacity(fmt.len() + 32);
    let chars: Vec<char> = fmt.chars().collect();
    let mut i = 0usize;
    let mut arg_idx = 0usize;
    while i < chars.len() {
        if chars[i] != '%' {
            out.push(chars[i]);
            i += 1;
            continue;
        }
        i += 1;
        if i >= chars.len() {
            out.push('%');
            break;
        }
        if chars[i] == '%' {
            out.push('%');
            i += 1;
            continue;
        }
        // Skip flags, width, precision.
        while i < chars.len() && matches!(chars[i], '-' | '+' | ' ' | '#' | '0') {
            i += 1;
        }
        while i < chars.len() && chars[i].is_ascii_digit() {
            i += 1;
        }
        if i < chars.len() && chars[i] == '.' {
            i += 1;
            while i < chars.len() && chars[i].is_ascii_digit() {
                i += 1;
            }
        }
        let mut is_long = false;
        let mut is_short = false;
        if i < chars.len() && chars[i] == 'l' {
            is_long = true;
            i += 1;
            if i < chars.len() && chars[i] == 'l' {
                i += 1;
            }
        } else if i < chars.len() && chars[i] == 'h' {
            is_short = true;
            i += 1;
        } else if i < chars.len() && chars[i] == 'I' {
            i += 1;
            if i + 1 < chars.len() && chars[i] == '6' && chars[i + 1] == '4' {
                is_long = true;
                i += 2;
            } else if i + 1 < chars.len() && chars[i] == '3' && chars[i + 1] == '2' {
                i += 2;
            }
        }
        if i >= chars.len() {
            break;
        }
        let spec = chars[i];
        i += 1;
        let val = std::ptr::read_unaligned(va.add(arg_idx));
        arg_idx += 1;
        match spec {
            'd' | 'i' => {
                if is_long {
                    out.push_str(&(val as i64).to_string());
                } else {
                    out.push_str(&(val as i32).to_string());
                }
            }
            'u' => {
                if is_long {
                    out.push_str(&val.to_string());
                } else {
                    out.push_str(&(val as u32).to_string());
                }
            }
            'x' => {
                if is_long {
                    out.push_str(&format!("{val:x}"));
                } else {
                    out.push_str(&format!("{:x}", val as u32));
                }
            }
            'X' => {
                if is_long {
                    out.push_str(&format!("{val:X}"));
                } else {
                    out.push_str(&format!("{:X}", val as u32));
                }
            }
            'p' => out.push_str(&format!("0x{val:016X}")),
            'c' | 'C' => {
                let ch = char::from_u32((val & 0xFFFF) as u32).unwrap_or('?');
                out.push(ch);
            }
            's' | 'S' => {
                let use_wide = if is_long {
                    true
                } else if is_short {
                    false
                } else if spec == 'S' {
                    !wide_default
                } else {
                    wide_default
                };
                if val == 0 {
                    out.push_str("(null)");
                } else if use_wide {
                    let s = read_wide_z_opt(val as LPCWSTR, 4096).unwrap_or_default();
                    out.push_str(&s);
                } else {
                    let s = from_ansi(val as LPCSTR);
                    out.push_str(&s);
                }
            }
            _ => {
                out.push('%');
                out.push(spec);
            }
        }
    }
    out
}

unsafe fn write_wds_data_out(out: *mut WdsData, stored: &StoredValue) -> BOOL {
    if out.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let alloc_len = stored.bytes.len().max(1);
    let buf = crate::heap::alloc(alloc_len, true) as *mut u8;
    if buf.is_null() {
        set_last_error(ERROR_NOT_ENOUGH_MEMORY);
        return FALSE;
    }
    if !stored.bytes.is_empty() {
        std::ptr::copy_nonoverlapping(stored.bytes.as_ptr(), buf, stored.bytes.len());
    }
    let rec = WdsData {
        dw_type: stored.ty,
        cb_data: stored.bytes.len() as DWORD,
        data: buf,
    };
    std::ptr::write_unaligned(out, rec);
    TRUE
}

unsafe fn read_wds_data_in(p_data: *const WdsData) -> Option<StoredValue> {
    if p_data.is_null() {
        return None;
    }
    let rec = std::ptr::read_unaligned(p_data);
    let len = (rec.cb_data as usize).min(16 * 1024 * 1024);
    let mut bytes = vec![0u8; len];
    if len > 0 && !rec.data.is_null() {
        std::ptr::copy_nonoverlapping(rec.data, bytes.as_mut_ptr(), len);
    }
    Some(StoredValue {
        ty: rec.dw_type,
        bytes,
    })
}

fn append_setup_log(line: String) {
    log::debug!(target: "wdscore", "{line}");
    let path_opt = {
        let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
        if st.log_lines.len() < 4096 {
            st.log_lines.push(line.clone());
        }
        st.setup_log_path.clone()
    };
    if let Some(win_path) = path_opt {
        if let Some(host_path) = crate::path::to_host(&win_path) {
            if let Some(parent) = host_path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            if let Ok(mut f) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&host_path)
            {
                use std::io::Write;
                let _ = writeln!(f, "{line}");
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Win64 DLL Exports — Logging & Partial Message Construction
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn CurrentIP() -> *const c_void {
    CurrentIP as *const c_void
}

pub unsafe extern "win64" fn WdsSetupLogInit(
    _h_reserved: HANDLE,
    _dw_flags: DWORD,
    psz_log_file_path: LPCWSTR,
) -> HANDLE {
    let path = read_wide_z_opt(psz_log_file_path, 1024).filter(|s| !s.is_empty());
    let h = alloc_handle();
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    st.setup_log_handle = h;
    st.setup_log_path = path.clone();
    st.logs.insert(h, path);
    set_last_error(ERROR_SUCCESS);
    h as HANDLE
}

pub unsafe extern "win64" fn WdsGenericSetupLogInit(
    psz_log_file_path: LPCWSTR,
    dw_flags: DWORD,
) -> HANDLE {
    WdsSetupLogInit(std::ptr::null_mut(), dw_flags, psz_log_file_path)
}

pub unsafe extern "win64" fn WdsSetupLogDestroy() {
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    let h = st.setup_log_handle;
    if h != 0 {
        st.logs.remove(&h);
        st.setup_log_handle = 0;
    }
    st.setup_log_path = None;
}

pub unsafe extern "win64" fn WdsGetSetupLog() -> HANDLE {
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    if st.setup_log_handle == 0 {
        let h = alloc_handle();
        st.setup_log_handle = h;
        st.logs.insert(h, None);
    }
    st.setup_log_handle as HANDLE
}

pub unsafe extern "win64" fn WdsLogCreate(
    psz_log_file_path: LPCWSTR,
    _dw_flags: DWORD,
) -> HANDLE {
    let path = read_wide_z_opt(psz_log_file_path, 1024).filter(|s| !s.is_empty());
    let h = alloc_handle();
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    st.logs.insert(h, path);
    h as HANDLE
}

pub unsafe extern "win64" fn WdsLogDestroy(h_log: HANDLE) -> BOOL {
    if h_log.is_null() {
        return FALSE;
    }
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    let removed = st.logs.remove(&(h_log as usize)).is_some();
    if st.setup_log_handle == h_log as usize {
        st.setup_log_handle = 0;
    }
    removed as BOOL
}

pub unsafe extern "win64" fn WdsLogRegisterProvider(
    h_log: HANDLE,
    _p_provider: LPVOID,
) -> HANDLE {
    let id = alloc_handle();
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    st.providers.insert(id, h_log as usize);
    id as HANDLE
}

pub unsafe extern "win64" fn WdsLogUnRegisterProvider(h_provider: HANDLE) -> BOOL {
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    st.providers.remove(&(h_provider as usize)).is_some() as BOOL
}

pub unsafe extern "win64" fn WdsLogRegStockProviders(
    _h_log: HANDLE,
    _dw_flags: DWORD,
) -> BOOL {
    TRUE
}

pub unsafe extern "win64" fn WdsLogUnRegStockProviders(_h_log: HANDLE) -> BOOL {
    TRUE
}

pub unsafe extern "win64" fn ConstructPartialMsgVA(
    dw_severity: DWORD,
    psz_format: LPCSTR,
    va: *const u64,
) -> LPVOID {
    let fmt = if psz_format.is_null() {
        String::new()
    } else {
        from_ansi(psz_format)
    };
    let text = format_printf_slots(&fmt, va, false);
    let h = alloc_handle();
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    st.partial_msgs.insert(
        h,
        PartialMsg {
            severity: dw_severity,
            text,
        },
    );
    h as LPVOID
}

pub unsafe extern "win64" fn ConstructPartialMsgVW(
    dw_severity: DWORD,
    psz_format: LPCWSTR,
    va: *const u64,
) -> LPVOID {
    let fmt = read_wide_z_opt(psz_format, 4096).unwrap_or_default();
    let text = format_printf_slots(&fmt, va, true);
    let h = alloc_handle();
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    st.partial_msgs.insert(
        h,
        PartialMsg {
            severity: dw_severity,
            text,
        },
    );
    h as LPVOID
}

unsafe extern "win64" fn construct_partial_msg_if_a_impl(args: *const u64) -> LPVOID {
    if args.is_null() {
        return std::ptr::null_mut();
    }
    let f_condition = std::ptr::read_unaligned(args) as BOOL;
    if f_condition == FALSE {
        return std::ptr::null_mut();
    }
    let dw_severity = std::ptr::read_unaligned(args.add(1)) as DWORD;
    let psz_format = std::ptr::read_unaligned(args.add(2)) as usize as LPCSTR;
    ConstructPartialMsgVA(dw_severity, psz_format, args.add(3))
}

unsafe extern "win64" fn construct_partial_msg_if_w_impl(args: *const u64) -> LPVOID {
    if args.is_null() {
        return std::ptr::null_mut();
    }
    let f_condition = std::ptr::read_unaligned(args) as BOOL;
    if f_condition == FALSE {
        return std::ptr::null_mut();
    }
    let dw_severity = std::ptr::read_unaligned(args.add(1)) as DWORD;
    let psz_format = std::ptr::read_unaligned(args.add(2)) as usize as LPCWSTR;
    ConstructPartialMsgVW(dw_severity, psz_format, args.add(3))
}

#[cfg(target_arch = "x86_64")]
#[unsafe(naked)]
pub unsafe extern "win64" fn ConstructPartialMsgIfA() -> LPVOID {
    ::std::arch::naked_asm!(
        "mov [rsp+8], rcx",
        "mov [rsp+16], rdx",
        "mov [rsp+24], r8",
        "mov [rsp+32], r9",
        "sub rsp, 40",
        "lea rcx, [rsp+48]",
        "call {imp}",
        "add rsp, 40",
        "ret",
        imp = sym construct_partial_msg_if_a_impl,
    )
}

#[cfg(not(target_arch = "x86_64"))]
pub unsafe extern "win64" fn ConstructPartialMsgIfA(
    a0: u64,
    a1: u64,
    a2: u64,
    a3: u64,
    a4: u64,
    a5: u64,
    a6: u64,
    a7: u64,
    a8: u64,
    a9: u64,
    a10: u64,
    a11: u64,
) -> LPVOID {
    let (rsp_lo, rsp_hi) = crate::incoming_rsp();
    if rsp_lo != 0 && rsp_hi.saturating_sub(rsp_lo) >= 0x20 {
        std::ptr::write_unaligned(rsp_lo as *mut u64, a0);
        std::ptr::write_unaligned((rsp_lo + 8) as *mut u64, a1);
        std::ptr::write_unaligned((rsp_lo + 16) as *mut u64, a2);
        std::ptr::write_unaligned((rsp_lo + 24) as *mut u64, a3);
        return construct_partial_msg_if_a_impl(rsp_lo as *const u64);
    }
    let args = [a0, a1, a2, a3, a4, a5, a6, a7, a8, a9, a10, a11];
    construct_partial_msg_if_a_impl(args.as_ptr())
}

#[cfg(target_arch = "x86_64")]
#[unsafe(naked)]
pub unsafe extern "win64" fn ConstructPartialMsgIfW() -> LPVOID {
    ::std::arch::naked_asm!(
        "mov [rsp+8], rcx",
        "mov [rsp+16], rdx",
        "mov [rsp+24], r8",
        "mov [rsp+32], r9",
        "sub rsp, 40",
        "lea rcx, [rsp+48]",
        "call {imp}",
        "add rsp, 40",
        "ret",
        imp = sym construct_partial_msg_if_w_impl,
    )
}

#[cfg(not(target_arch = "x86_64"))]
pub unsafe extern "win64" fn ConstructPartialMsgIfW(
    a0: u64,
    a1: u64,
    a2: u64,
    a3: u64,
    a4: u64,
    a5: u64,
    a6: u64,
    a7: u64,
    a8: u64,
    a9: u64,
    a10: u64,
    a11: u64,
) -> LPVOID {
    let (rsp_lo, rsp_hi) = crate::incoming_rsp();
    if rsp_lo != 0 && rsp_hi.saturating_sub(rsp_lo) >= 0x20 {
        std::ptr::write_unaligned(rsp_lo as *mut u64, a0);
        std::ptr::write_unaligned((rsp_lo + 8) as *mut u64, a1);
        std::ptr::write_unaligned((rsp_lo + 16) as *mut u64, a2);
        std::ptr::write_unaligned((rsp_lo + 24) as *mut u64, a3);
        return construct_partial_msg_if_w_impl(rsp_lo as *const u64);
    }
    let args = [a0, a1, a2, a3, a4, a5, a6, a7, a8, a9, a10, a11];
    construct_partial_msg_if_w_impl(args.as_ptr())
}

pub unsafe extern "win64" fn WdsSetupLogMessageA(
    p_partial_msg: LPVOID,
    dw_severity: DWORD,
    psz_module: LPCSTR,
    _psz_unused: LPCSTR,
    dw_line: DWORD,
    psz_file: LPCSTR,
    psz_function: LPCSTR,
    _p_return_address: *const c_void,
    dw_error: DWORD,
    psz_message: LPCSTR,
    _reserved: LPVOID,
) -> DWORD {
    let partial = if !p_partial_msg.is_null() {
        let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
        st.partial_msgs.remove(&(p_partial_msg as usize))
    } else {
        None
    };
    let sev = partial.as_ref().map(|p| p.severity).unwrap_or(dw_severity);
    let module = if psz_module.is_null() {
        "WDS".to_string()
    } else {
        from_ansi(psz_module)
    };
    let file = if psz_file.is_null() {
        String::new()
    } else {
        from_ansi(psz_file)
    };
    let func = if psz_function.is_null() {
        String::new()
    } else {
        from_ansi(psz_function)
    };
    let body = partial
        .map(|p| p.text)
        .or_else(|| (!psz_message.is_null()).then(|| from_ansi(psz_message)))
        .unwrap_or_default();
    let line = format!("[0x{sev:08X}][{module}] {file}:{dw_line} {func} (err={dw_error}): {body}");
    append_setup_log(line);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn WdsSetupLogMessageW(
    p_partial_msg: LPVOID,
    dw_severity: DWORD,
    psz_module: LPCWSTR,
    _psz_unused: LPCWSTR,
    dw_line: DWORD,
    psz_file: LPCWSTR,
    psz_function: LPCWSTR,
    _p_return_address: *const c_void,
    dw_error: DWORD,
    psz_message: LPCWSTR,
    _reserved: LPVOID,
) -> DWORD {
    let partial = if !p_partial_msg.is_null() {
        let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
        st.partial_msgs.remove(&(p_partial_msg as usize))
    } else {
        None
    };
    let sev = partial.as_ref().map(|p| p.severity).unwrap_or(dw_severity);
    let module = read_wide_z_opt(psz_module, 256).unwrap_or_else(|| "WDS".to_string());
    let file = read_wide_z_opt(psz_file, 260).unwrap_or_default();
    let func = read_wide_z_opt(psz_function, 256).unwrap_or_default();
    let body = partial
        .map(|p| p.text)
        .or_else(|| read_wide_z_opt(psz_message, 4096))
        .unwrap_or_default();
    let line = format!("[0x{sev:08X}][{module}] {file}:{dw_line} {func} (err={dw_error}): {body}");
    append_setup_log(line);
    ERROR_SUCCESS
}

/// Alias matching Wine `wdscore.spec` naming (`WdsSetLogMessageA`).
pub unsafe extern "win64" fn WdsSetLogMessageA(
    p_partial_msg: LPVOID,
    dw_severity: DWORD,
    psz_module: LPCSTR,
    psz_unused: LPCSTR,
    dw_line: DWORD,
    psz_file: LPCSTR,
    psz_function: LPCSTR,
    p_return_address: *const c_void,
    dw_error: DWORD,
    psz_message: LPCSTR,
    reserved: LPVOID,
) -> DWORD {
    WdsSetupLogMessageA(
        p_partial_msg,
        dw_severity,
        psz_module,
        psz_unused,
        dw_line,
        psz_file,
        psz_function,
        p_return_address,
        dw_error,
        psz_message,
        reserved,
    )
}

/// Alias matching Wine `wdscore.spec` naming (`WdsSetLogMessageW`).
pub unsafe extern "win64" fn WdsSetLogMessageW(
    p_partial_msg: LPVOID,
    dw_severity: DWORD,
    psz_module: LPCWSTR,
    psz_unused: LPCWSTR,
    dw_line: DWORD,
    psz_file: LPCWSTR,
    psz_function: LPCWSTR,
    p_return_address: *const c_void,
    dw_error: DWORD,
    psz_message: LPCWSTR,
    reserved: LPVOID,
) -> DWORD {
    WdsSetupLogMessageW(
        p_partial_msg,
        dw_severity,
        psz_module,
        psz_unused,
        dw_line,
        psz_file,
        psz_function,
        p_return_address,
        dw_error,
        psz_message,
        reserved,
    )
}

pub unsafe extern "win64" fn WdsLogStructuredException(
    _p_exc_pointers: LPVOID,
    dw_severity: DWORD,
    psz_module: LPCWSTR,
) -> DWORD {
    let module = read_wide_z_opt(psz_module, 256).unwrap_or_else(|| "WDS".to_string());
    append_setup_log(format!("[0x{dw_severity:08X}][{module}] Structured exception recorded"));
    ERROR_SUCCESS
}

// ---------------------------------------------------------------------------
// Win64 DLL Exports — Task Tracking
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn StartMajorTask(psz_name: LPCWSTR) -> BOOL {
    let name = read_wide_z_opt(psz_name, 512).unwrap_or_default();
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    st.major_task = name;
    TRUE
}

pub unsafe extern "win64" fn EndMajorTask() -> BOOL {
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    st.major_task.clear();
    TRUE
}

pub unsafe extern "win64" fn GetMajorTask(psz_buf: LPWSTR, cch_buf: DWORD) -> BOOL {
    if psz_buf.is_null() || cch_buf == 0 {
        return FALSE;
    }
    let task = state().lock().unwrap_or_else(|e| e.into_inner()).major_task.clone();
    copy_wide_out(psz_buf, cch_buf as usize, &task);
    TRUE
}

pub unsafe extern "win64" fn GetMajorTaskA(psz_buf: LPSTR, cb_buf: DWORD) -> BOOL {
    if psz_buf.is_null() || cb_buf == 0 {
        return FALSE;
    }
    let task = state().lock().unwrap_or_else(|e| e.into_inner()).major_task.clone();
    copy_ansi_out(psz_buf, cb_buf as usize, &task);
    TRUE
}

pub unsafe extern "win64" fn StartMinorTask(psz_name: LPCWSTR) -> BOOL {
    let name = read_wide_z_opt(psz_name, 512).unwrap_or_default();
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    st.minor_task = name;
    TRUE
}

pub unsafe extern "win64" fn EndMinorTask() -> BOOL {
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    st.minor_task.clear();
    TRUE
}

pub unsafe extern "win64" fn GetMinorTask(psz_buf: LPWSTR, cch_buf: DWORD) -> BOOL {
    if psz_buf.is_null() || cch_buf == 0 {
        return FALSE;
    }
    let task = state().lock().unwrap_or_else(|e| e.into_inner()).minor_task.clone();
    copy_wide_out(psz_buf, cch_buf as usize, &task);
    TRUE
}

pub unsafe extern "win64" fn GetMinorTaskA(psz_buf: LPSTR, cb_buf: DWORD) -> BOOL {
    if psz_buf.is_null() || cb_buf == 0 {
        return FALSE;
    }
    let task = state().lock().unwrap_or_else(|e| e.into_inner()).minor_task.clone();
    copy_ansi_out(psz_buf, cb_buf as usize, &task);
    TRUE
}

// ---------------------------------------------------------------------------
// Win64 DLL Exports — Typed Data & Blackboard
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn WdsInitializeDataBinary(
    p_data: *mut WdsData,
    p_src: *const u8,
    cb_src: DWORD,
) -> BOOL {
    if p_data.is_null() {
        return FALSE;
    }
    let mut bytes = vec![0u8; cb_src as usize];
    if cb_src > 0 && !p_src.is_null() {
        std::ptr::copy_nonoverlapping(p_src, bytes.as_mut_ptr(), cb_src as usize);
    }
    write_wds_data_out(
        p_data,
        &StoredValue {
            ty: WDS_DATA_BINARY,
            bytes,
        },
    )
}

pub unsafe extern "win64" fn WdsInitializeDataStringA(
    p_data: *mut WdsData,
    psz_src: LPCSTR,
) -> BOOL {
    if p_data.is_null() {
        return FALSE;
    }
    let s = if psz_src.is_null() {
        String::new()
    } else {
        from_ansi(psz_src)
    };
    let mut bytes = s.into_bytes();
    bytes.push(0);
    write_wds_data_out(
        p_data,
        &StoredValue {
            ty: WDS_DATA_STRING_A,
            bytes,
        },
    )
}

pub unsafe extern "win64" fn WdsInitializeDataStringW(
    p_data: *mut WdsData,
    psz_src: LPCWSTR,
) -> BOOL {
    if p_data.is_null() {
        return FALSE;
    }
    let s = read_wide_z_opt(psz_src, 4096).unwrap_or_default();
    let wide = to_wide_z(&s);
    let mut bytes = Vec::with_capacity(wide.len() * 2);
    for u in wide {
        bytes.extend_from_slice(&u.to_le_bytes());
    }
    write_wds_data_out(
        p_data,
        &StoredValue {
            ty: WDS_DATA_STRING,
            bytes,
        },
    )
}

pub unsafe extern "win64" fn WdsInitializeDataUInt32(p_data: *mut WdsData, val: DWORD) -> BOOL {
    if p_data.is_null() {
        return FALSE;
    }
    write_wds_data_out(
        p_data,
        &StoredValue {
            ty: WDS_DATA_UINT32,
            bytes: val.to_le_bytes().to_vec(),
        },
    )
}

pub unsafe extern "win64" fn WdsInitializeDataUInt64(p_data: *mut WdsData, val: u64) -> BOOL {
    if p_data.is_null() {
        return FALSE;
    }
    write_wds_data_out(
        p_data,
        &StoredValue {
            ty: WDS_DATA_UINT64,
            bytes: val.to_le_bytes().to_vec(),
        },
    )
}

pub unsafe extern "win64" fn WdsDuplicateData(
    p_src: *const WdsData,
    p_dst: *mut WdsData,
) -> BOOL {
    let Some(stored) = read_wds_data_in(p_src) else {
        return FALSE;
    };
    write_wds_data_out(p_dst, &stored)
}

pub unsafe extern "win64" fn WdsFreeData(p_data: *mut WdsData) {
    if p_data.is_null() {
        return;
    }
    let rec = std::ptr::read_unaligned(p_data);
    if !rec.data.is_null() {
        crate::heap::free(rec.data as *mut c_void);
    }
    std::ptr::write_unaligned(
        p_data,
        WdsData {
            dw_type: WDS_DATA_NONE,
            cb_data: 0,
            data: std::ptr::null_mut(),
        },
    );
}

pub unsafe extern "win64" fn WdsCreateBlackboard(
    _psz_path: LPCWSTR,
    _dw_flags: DWORD,
) -> HANDLE {
    let h = alloc_handle();
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    st.blackboards.insert(h, Blackboard::default());
    set_last_error(ERROR_SUCCESS);
    h as HANDLE
}

pub unsafe extern "win64" fn WdsDestroyBlackboard(h_bb: HANDLE) {
    if h_bb.is_null() {
        return;
    }
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    st.blackboards.remove(&(h_bb as usize));
}

pub unsafe extern "win64" fn WdsValidBlackboard(h_bb: HANDLE) -> BOOL {
    if h_bb.is_null() {
        return FALSE;
    }
    let st = state().lock().unwrap_or_else(|e| e.into_inner());
    st.blackboards.contains_key(&(h_bb as usize)) as BOOL
}

pub unsafe extern "win64" fn WdsSetBlackboardValue(
    h_bb: HANDLE,
    psz_key_path: LPCWSTR,
    psz_value_name: LPCWSTR,
    p_data: *const WdsData,
) -> BOOL {
    let Some(val) = read_wds_data_in(p_data) else {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    let ns = read_wide_z_opt(psz_key_path, 1024).unwrap_or_default().to_ascii_uppercase();
    let key = read_wide_z_opt(psz_value_name, 1024).unwrap_or_default().to_ascii_uppercase();
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(bb) = st.blackboards.get_mut(&(h_bb as usize)) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    bb.items.insert((ns, key), val);
    set_last_error(ERROR_SUCCESS);
    TRUE
}

pub unsafe extern "win64" fn WdsGetBlackboardValue(
    h_bb: HANDLE,
    psz_key_path: LPCWSTR,
    psz_value_name: LPCWSTR,
    p_data: *mut WdsData,
) -> BOOL {
    if p_data.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let ns = read_wide_z_opt(psz_key_path, 1024).unwrap_or_default().to_ascii_uppercase();
    let key = read_wide_z_opt(psz_value_name, 1024).unwrap_or_default().to_ascii_uppercase();
    let found = {
        let st = state().lock().unwrap_or_else(|e| e.into_inner());
        st.blackboards
            .get(&(h_bb as usize))
            .and_then(|bb| bb.items.get(&(ns, key)).cloned())
    };
    let Some(val) = found else {
        set_last_error(ERROR_FILE_NOT_FOUND);
        return FALSE;
    };
    write_wds_data_out(p_data, &val)
}

pub unsafe extern "win64" fn WdsGetBlackboardStringW(
    h_bb: HANDLE,
    psz_key_path: LPCWSTR,
    psz_value_name: LPCWSTR,
    psz_buf: LPWSTR,
    cch_buf: DWORD,
) -> BOOL {
    if psz_buf.is_null() || cch_buf == 0 {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let ns = read_wide_z_opt(psz_key_path, 1024).unwrap_or_default().to_ascii_uppercase();
    let key = read_wide_z_opt(psz_value_name, 1024).unwrap_or_default().to_ascii_uppercase();
    let found = {
        let st = state().lock().unwrap_or_else(|e| e.into_inner());
        st.blackboards
            .get(&(h_bb as usize))
            .and_then(|bb| bb.items.get(&(ns, key)).cloned())
    };
    let Some(val) = found else {
        set_last_error(ERROR_FILE_NOT_FOUND);
        return FALSE;
    };
    let text = if val.ty == WDS_DATA_STRING {
        let units: Vec<u16> = val
            .bytes
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .take_while(|&u| u != 0)
            .collect();
        String::from_utf16_lossy(&units)
    } else {
        let len = val.bytes.iter().position(|&b| b == 0).unwrap_or(val.bytes.len());
        String::from_utf8_lossy(&val.bytes[..len]).into_owned()
    };
    copy_wide_out(psz_buf, cch_buf as usize, &text);
    TRUE
}

pub unsafe extern "win64" fn WdsGetBlackboardStringA(
    h_bb: HANDLE,
    psz_key_path: LPCWSTR,
    psz_value_name: LPCWSTR,
    psz_buf: LPSTR,
    cb_buf: DWORD,
) -> BOOL {
    if psz_buf.is_null() || cb_buf == 0 {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let mut wbuf = vec![0u16; cb_buf as usize];
    if WdsGetBlackboardStringW(h_bb, psz_key_path, psz_value_name, wbuf.as_mut_ptr(), cb_buf)
        == FALSE
    {
        return FALSE;
    }
    let text = crate::strings::from_wide(wbuf.as_ptr());
    copy_ansi_out(psz_buf, cb_buf as usize, &text);
    TRUE
}

pub unsafe extern "win64" fn WdsGetBlackboardBinaryData(
    h_bb: HANDLE,
    psz_key_path: LPCWSTR,
    psz_value_name: LPCWSTR,
    p_buf: *mut u8,
    pcb_buf: *mut DWORD,
) -> BOOL {
    if pcb_buf.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let ns = read_wide_z_opt(psz_key_path, 1024).unwrap_or_default().to_ascii_uppercase();
    let key = read_wide_z_opt(psz_value_name, 1024).unwrap_or_default().to_ascii_uppercase();
    let found = {
        let st = state().lock().unwrap_or_else(|e| e.into_inner());
        st.blackboards
            .get(&(h_bb as usize))
            .and_then(|bb| bb.items.get(&(ns, key)).cloned())
    };
    let Some(val) = found else {
        set_last_error(ERROR_FILE_NOT_FOUND);
        return FALSE;
    };
    let cap = std::ptr::read_unaligned(pcb_buf) as usize;
    std::ptr::write_unaligned(pcb_buf, val.bytes.len() as DWORD);
    if p_buf.is_null() || cap < val.bytes.len() {
        set_last_error(ERROR_INSUFFICIENT_BUFFER);
        return FALSE;
    }
    if !val.bytes.is_empty() {
        std::ptr::copy_nonoverlapping(val.bytes.as_ptr(), p_buf, val.bytes.len());
    }
    TRUE
}

pub unsafe extern "win64" fn WdsGetBlackboardUintPtr(
    h_bb: HANDLE,
    psz_key_path: LPCWSTR,
    psz_value_name: LPCWSTR,
    p_out: *mut usize,
) -> BOOL {
    if p_out.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let ns = read_wide_z_opt(psz_key_path, 1024).unwrap_or_default().to_ascii_uppercase();
    let key = read_wide_z_opt(psz_value_name, 1024).unwrap_or_default().to_ascii_uppercase();
    let found = {
        let st = state().lock().unwrap_or_else(|e| e.into_inner());
        st.blackboards
            .get(&(h_bb as usize))
            .and_then(|bb| bb.items.get(&(ns, key)).cloned())
    };
    let Some(val) = found else {
        set_last_error(ERROR_FILE_NOT_FOUND);
        return FALSE;
    };
    let num = if val.bytes.len() >= 8 {
        u64::from_le_bytes(val.bytes[..8].try_into().unwrap()) as usize
    } else if val.bytes.len() >= 4 {
        u32::from_le_bytes(val.bytes[..4].try_into().unwrap()) as usize
    } else {
        0
    };
    std::ptr::write_unaligned(p_out, num);
    TRUE
}

pub unsafe extern "win64" fn WdsDeleteBlackboardValue(
    h_bb: HANDLE,
    psz_key_path: LPCWSTR,
    psz_value_name: LPCWSTR,
) -> BOOL {
    let ns = read_wide_z_opt(psz_key_path, 1024).unwrap_or_default().to_ascii_uppercase();
    let key = read_wide_z_opt(psz_value_name, 1024).unwrap_or_default().to_ascii_uppercase();
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(bb) = st.blackboards.get_mut(&(h_bb as usize)) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    bb.items.remove(&(ns, key)).is_some() as BOOL
}

pub unsafe extern "win64" fn WdsLockBlackboardValue(
    h_bb: HANDLE,
    _psz_key_path: LPCWSTR,
    _psz_value_name: LPCWSTR,
) -> BOOL {
    WdsValidBlackboard(h_bb)
}

pub unsafe extern "win64" fn WdsCopyBlackboardItems(
    h_src: HANDLE,
    h_dst: HANDLE,
    psz_key_path: LPCWSTR,
) -> BOOL {
    WdsCopyBlackboardItemsEx(h_src, h_dst, psz_key_path, 0)
}

pub unsafe extern "win64" fn WdsCopyBlackboardItemsEx(
    h_src: HANDLE,
    h_dst: HANDLE,
    psz_key_path: LPCWSTR,
    _dw_flags: DWORD,
) -> BOOL {
    let prefix = read_wide_z_opt(psz_key_path, 1024)
        .unwrap_or_default()
        .to_ascii_uppercase();
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(src) = st.blackboards.get(&(h_src as usize)) else {
        return FALSE;
    };
    let copied: Vec<((String, String), StoredValue)> = src
        .items
        .iter()
        .filter(|((ns, _), _)| prefix.is_empty() || ns.starts_with(&prefix))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    let Some(dst) = st.blackboards.get_mut(&(h_dst as usize)) else {
        return FALSE;
    };
    for (k, v) in copied {
        dst.items.insert(k, v);
    }
    TRUE
}

pub unsafe extern "win64" fn WdsEnumFirstBlackboardItem(
    h_bb: HANDLE,
    psz_key_path: LPCWSTR,
    p_data: *mut WdsData,
) -> HANDLE {
    let prefix = read_wide_z_opt(psz_key_path, 1024)
        .unwrap_or_default()
        .to_ascii_uppercase();
    let entries: Vec<(String, String, StoredValue)> = {
        let st = state().lock().unwrap_or_else(|e| e.into_inner());
        let Some(bb) = st.blackboards.get(&(h_bb as usize)) else {
            return std::ptr::null_mut();
        };
        bb.items
            .iter()
            .filter(|((ns, _), _)| prefix.is_empty() || ns.starts_with(&prefix))
            .map(|((ns, k), v)| (ns.clone(), k.clone(), v.clone()))
            .collect()
    };
    if entries.is_empty() {
        return std::ptr::null_mut();
    }
    if !p_data.is_null() {
        write_wds_data_out(p_data, &entries[0].2);
    }
    let eh = alloc_handle();
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    st.bb_enums.insert(eh, BbEnumCursor { entries, index: 1 });
    eh as HANDLE
}

pub unsafe extern "win64" fn WdsEnumNextBlackboardItem(
    h_enum: HANDLE,
    p_data: *mut WdsData,
) -> BOOL {
    let next_val = {
        let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
        let Some(cur) = st.bb_enums.get_mut(&(h_enum as usize)) else {
            return FALSE;
        };
        if cur.index >= cur.entries.len() {
            return FALSE;
        }
        let v = cur.entries[cur.index].2.clone();
        cur.index += 1;
        v
    };
    if !p_data.is_null() {
        return write_wds_data_out(p_data, &next_val);
    }
    TRUE
}

pub unsafe extern "win64" fn WdsAbortBlackboardItemEnum(h_enum: HANDLE) -> BOOL {
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    st.bb_enums.remove(&(h_enum as usize)).is_some() as BOOL
}

// ---------------------------------------------------------------------------
// Win64 DLL Exports — Collections
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn WdsAllocCollection() -> HANDLE {
    let h = alloc_handle();
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    st.collections.insert(h, Collection::default());
    h as HANDLE
}

pub unsafe extern "win64" fn WdsFreeCollection(h_coll: HANDLE) {
    if h_coll.is_null() {
        return;
    }
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    st.collections.remove(&(h_coll as usize));
}

pub unsafe extern "win64" fn WdsCollectionAddValue(
    h_coll: HANDLE,
    p_data: *const WdsData,
) -> BOOL {
    let Some(val) = read_wds_data_in(p_data) else {
        return FALSE;
    };
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(coll) = st.collections.get_mut(&(h_coll as usize)) else {
        return FALSE;
    };
    coll.values.push(val);
    TRUE
}

pub unsafe extern "win64" fn WdsCollectionGetValue(
    h_coll: HANDLE,
    index: DWORD,
    p_data: *mut WdsData,
) -> BOOL {
    let found = {
        let st = state().lock().unwrap_or_else(|e| e.into_inner());
        st.collections
            .get(&(h_coll as usize))
            .and_then(|c| c.values.get(index as usize).cloned())
    };
    let Some(val) = found else {
        return FALSE;
    };
    write_wds_data_out(p_data, &val)
}

pub unsafe extern "win64" fn WdsEnumFirstCollectionValue(
    h_coll: HANDLE,
    p_data: *mut WdsData,
) -> HANDLE {
    let values = {
        let st = state().lock().unwrap_or_else(|e| e.into_inner());
        let Some(c) = st.collections.get(&(h_coll as usize)) else {
            return std::ptr::null_mut();
        };
        c.values.clone()
    };
    if values.is_empty() {
        return std::ptr::null_mut();
    }
    if !p_data.is_null() {
        write_wds_data_out(p_data, &values[0]);
    }
    let eh = alloc_handle();
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    st.coll_enums.insert(eh, CollEnumCursor { values, index: 1 });
    eh as HANDLE
}

pub unsafe extern "win64" fn WdsEnumNextCollectionValue(
    h_enum: HANDLE,
    p_data: *mut WdsData,
) -> BOOL {
    let next = {
        let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
        let Some(cur) = st.coll_enums.get_mut(&(h_enum as usize)) else {
            return FALSE;
        };
        if cur.index >= cur.values.len() {
            return FALSE;
        }
        let v = cur.values[cur.index].clone();
        cur.index += 1;
        v
    };
    if !p_data.is_null() {
        return write_wds_data_out(p_data, &next);
    }
    TRUE
}

pub unsafe extern "win64" fn WdsPackCollection(
    h_coll: HANDLE,
    pp_buf: *mut *mut u8,
    pcb_buf: *mut DWORD,
) -> BOOL {
    if pp_buf.is_null() || pcb_buf.is_null() {
        return FALSE;
    }
    let values = {
        let st = state().lock().unwrap_or_else(|e| e.into_inner());
        let Some(c) = st.collections.get(&(h_coll as usize)) else {
            return FALSE;
        };
        c.values.clone()
    };
    let mut packed = Vec::new();
    packed.extend_from_slice(&(values.len() as u32).to_le_bytes());
    for v in &values {
        packed.extend_from_slice(&v.ty.to_le_bytes());
        packed.extend_from_slice(&(v.bytes.len() as u32).to_le_bytes());
        packed.extend_from_slice(&v.bytes);
    }
    let buf = crate::heap::alloc(packed.len().max(1), true) as *mut u8;
    if buf.is_null() {
        return FALSE;
    }
    std::ptr::copy_nonoverlapping(packed.as_ptr(), buf, packed.len());
    std::ptr::write_unaligned(pp_buf, buf);
    std::ptr::write_unaligned(pcb_buf, packed.len() as DWORD);
    TRUE
}

pub unsafe extern "win64" fn WdsUnpackCollection(
    p_buf: *const u8,
    cb_buf: DWORD,
) -> HANDLE {
    if p_buf.is_null() || cb_buf < 4 {
        return std::ptr::null_mut();
    }
    let mut raw = vec![0u8; cb_buf as usize];
    std::ptr::copy_nonoverlapping(p_buf, raw.as_mut_ptr(), cb_buf as usize);
    let count = u32::from_le_bytes(raw[0..4].try_into().unwrap()) as usize;
    let mut off = 4usize;
    let mut values = Vec::with_capacity(count.min(4096));
    for _ in 0..count {
        if off + 8 > raw.len() {
            return std::ptr::null_mut();
        }
        let ty = u32::from_le_bytes(raw[off..off + 4].try_into().unwrap());
        let len = u32::from_le_bytes(raw[off + 4..off + 8].try_into().unwrap()) as usize;
        off += 8;
        if off + len > raw.len() {
            return std::ptr::null_mut();
        }
        values.push(StoredValue {
            ty,
            bytes: raw[off..off + len].to_vec(),
        });
        off += len;
    }
    let h = alloc_handle();
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    st.collections.insert(h, Collection { values });
    h as HANDLE
}

// ---------------------------------------------------------------------------
// Win64 DLL Exports — Engine Lifecycle, Execution Groups, Queues & Helpers
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn WdsInitialize(
    _psz_app_name: LPCWSTR,
    _dw_flags: DWORD,
    _psz_log_dir: LPCWSTR,
    _h_instance: HANDLE,
    _dw_reserved1: DWORD,
    _dw_reserved2: DWORD,
    _p_callback: LPVOID,
) -> HANDLE {
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    st.initialized = true;
    alloc_handle() as HANDLE
}

pub unsafe extern "win64" fn WdsTerminate() {
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    st.initialized = false;
}

pub unsafe extern "win64" fn WdsGetPointer(_dw_index: DWORD) -> LPVOID {
    std::ptr::null_mut()
}

pub unsafe extern "win64" fn WdsAddModule(_psz_module: LPCWSTR) -> BOOL {
    TRUE
}

pub unsafe extern "win64" fn WdsAddUsmtLogStack(_psz_path: LPCWSTR) -> BOOL {
    TRUE
}

pub unsafe extern "win64" fn WdsEnableDiagnosticMode(f_enable: BOOL) {
    G_ENABLE_DIAGNOSTIC_MODE.store(u32::from(f_enable != FALSE), Ordering::Release);
}

pub unsafe extern "win64" fn WdsIsDiagnosticModeEnabled() -> BOOL {
    (G_ENABLE_DIAGNOSTIC_MODE.load(Ordering::Acquire) != 0) as BOOL
}

pub unsafe extern "win64" fn WdsSetAssertFlags(dw_flags: DWORD) -> DWORD {
    ASSERT_FLAGS.swap(dw_flags, Ordering::AcqRel)
}

pub unsafe extern "win64" fn WdsGetAssertFlags() -> DWORD {
    ASSERT_FLAGS.load(Ordering::Acquire)
}

pub unsafe extern "win64" fn WdsSetUILanguage(lang_id: u16) -> BOOL {
    UI_LANGUAGE.store(lang_id as u32, Ordering::Release);
    TRUE
}

pub unsafe extern "win64" fn WdsTempDir(psz_buf: LPWSTR, cch_buf: DWORD) -> BOOL {
    if psz_buf.is_null() || cch_buf == 0 {
        return FALSE;
    }
    copy_wide_out(psz_buf, cch_buf as usize, "C:\\Windows\\Temp");
    TRUE
}

pub unsafe extern "win64" fn WdsEnableExit(f_enable: BOOL) -> BOOL {
    EXIT_ENABLED.swap(f_enable != FALSE, Ordering::AcqRel) as BOOL
}

pub unsafe extern "win64" fn WdsEnableExitEx(f_enable: BOOL, _dw_flags: DWORD) -> BOOL {
    WdsEnableExit(f_enable)
}

pub unsafe extern "win64" fn WdsExitImmediately(_dw_exit_code: DWORD) {}

pub unsafe extern "win64" fn WdsExitImmediatelyEx(_dw_exit_code: DWORD, _dw_flags: DWORD) {}

pub unsafe extern "win64" fn WdsSeqAlloc(cb_size: usize) -> LPVOID {
    crate::heap::alloc(cb_size.max(1), true) as LPVOID
}

pub unsafe extern "win64" fn WdsSeqFree(p_mem: LPVOID) {
    if !p_mem.is_null() {
        crate::heap::free(p_mem);
    }
}

pub unsafe extern "win64" fn WdsGetCurrentExecutionGroup(psz_buf: LPWSTR, cch_buf: DWORD) -> BOOL {
    if psz_buf.is_null() || cch_buf == 0 {
        return FALSE;
    }
    let grp = state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .current_exec_group
        .clone();
    copy_wide_out(psz_buf, cch_buf as usize, &grp);
    TRUE
}

pub unsafe extern "win64" fn WdsSetNextExecutionGroup(psz_group: LPCWSTR) -> BOOL {
    let grp = read_wide_z_opt(psz_group, 256).unwrap_or_default();
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    if st.exec_group_locked {
        return FALSE;
    }
    st.next_exec_group = grp.clone();
    if st.current_exec_group.is_empty() {
        st.current_exec_group = grp;
    }
    TRUE
}

pub unsafe extern "win64" fn WdsLockExecutionGroup(_psz_group: LPCWSTR) -> BOOL {
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    st.exec_group_locked = true;
    TRUE
}

pub unsafe extern "win64" fn WdsUnlockExecutionGroup(_psz_group: LPCWSTR) -> BOOL {
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    st.exec_group_locked = false;
    TRUE
}

pub unsafe extern "win64" fn WdsInitializeCallbackArray(_p_array: LPVOID, _count: DWORD) -> BOOL {
    TRUE
}

pub unsafe extern "win64" fn WdsPublish(_dw_event: DWORD, _p_data: *const WdsData) -> BOOL {
    TRUE
}

pub unsafe extern "win64" fn WdsPublishEx(
    _dw_event: DWORD,
    _p_data: *const WdsData,
    _dw_flags: DWORD,
) -> BOOL {
    TRUE
}

pub unsafe extern "win64" fn WdsPublishImmediateAsynch(
    _dw_event: DWORD,
    _p_data: *const WdsData,
) -> BOOL {
    TRUE
}

pub unsafe extern "win64" fn WdsPublishImmediateEx(
    _dw_event: DWORD,
    _p_data: *const WdsData,
    _dw_flags: DWORD,
) -> BOOL {
    TRUE
}

pub unsafe extern "win64" fn WdsPublishOffline(
    _dw_event: DWORD,
    _p_data: *const WdsData,
) -> BOOL {
    TRUE
}

pub unsafe extern "win64" fn WdsSubscribeEx(
    psz_event: LPCWSTR,
    _p_callback: LPVOID,
    _p_context: LPVOID,
    _dw_flags: DWORD,
) -> HANDLE {
    let name = read_wide_z_opt(psz_event, 256).unwrap_or_default();
    let h = alloc_handle();
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    st.subscriptions.insert(h, name);
    h as HANDLE
}

pub unsafe extern "win64" fn WdsUnsubscribe(h_sub: HANDLE) -> BOOL {
    let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
    st.subscriptions.remove(&(h_sub as usize)).is_some() as BOOL
}

pub unsafe extern "win64" fn WdsUnsubscribeEx(h_sub: HANDLE, _dw_flags: DWORD) -> BOOL {
    WdsUnsubscribe(h_sub)
}

pub unsafe extern "win64" fn WdsDeleteEvent(_h_event: HANDLE) -> BOOL {
    TRUE
}

pub unsafe extern "win64" fn WdsExecuteWorkQueue(_dw_flags: DWORD) -> BOOL {
    TRUE
}

pub unsafe extern "win64" fn WdsExecuteWorkQueue2(_dw_flags: DWORD, _p_ctx: LPVOID) -> BOOL {
    TRUE
}

pub unsafe extern "win64" fn WdsExecuteWorkQueueEx(
    _dw_flags: DWORD,
    _p_ctx: LPVOID,
    _dw_timeout: DWORD,
) -> BOOL {
    TRUE
}

pub unsafe extern "win64" fn WdsIterateQueue(_p_callback: LPVOID, _p_ctx: LPVOID) -> BOOL {
    TRUE
}

pub unsafe extern "win64" fn WdsIterateOfflineQueue(_p_callback: LPVOID, _p_ctx: LPVOID) -> BOOL {
    TRUE
}

// ---------------------------------------------------------------------------
// Unit Tests (must remain at the bottom for win32-rt/build.rs export scanner)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::from_wide;

    #[test]
    fn exports_present_in_wdscore_table() {
        for sym in [
            "WdsSetupLogInit",
            "WdsSetupLogDestroy",
            "WdsSetupLogMessageA",
            "WdsSetupLogMessageW",
            "WdsSetLogMessageA",
            "WdsSetLogMessageW",
            "ConstructPartialMsgVA",
            "ConstructPartialMsgVW",
            "ConstructPartialMsgIfA",
            "ConstructPartialMsgIfW",
            "CurrentIP",
            "WdsCreateBlackboard",
            "WdsDestroyBlackboard",
            "WdsSetBlackboardValue",
            "WdsGetBlackboardValue",
            "WdsAllocCollection",
            "WdsPackCollection",
            "WdsUnpackCollection",
            "g_bEnableDiagnosticMode",
            "g_Kernel32",
        ] {
            assert!(
                crate::lookup("wdscore.dll", sym).is_some(),
                "missing wdscore.dll!{sym}"
            );
        }
    }

    #[test]
    fn setup_log_partial_msg_and_current_ip() {
        unsafe {
            assert!(!CurrentIP().is_null());
            let h = WdsSetupLogInit(std::ptr::null_mut(), 0, std::ptr::null());
            assert!(!h.is_null());
            assert_eq!(WdsGetSetupLog(), h);

            let arg_str = b"alpha\0";
            let slots: [u64; 2] = [arg_str.as_ptr() as u64, 42u64];
            let pm = ConstructPartialMsgVA(
                WDS_LOG_SEVERITY_INFO,
                b"Item %s count=%u\0".as_ptr(),
                slots.as_ptr(),
            );
            assert!(!pm.is_null());
            assert_eq!(
                WdsSetupLogMessageA(
                    pm,
                    WDS_LOG_SEVERITY_INFO,
                    b"Setup\0".as_ptr(),
                    std::ptr::null(),
                    10,
                    b"test.c\0".as_ptr(),
                    b"test_fn\0".as_ptr(),
                    CurrentIP(),
                    0,
                    std::ptr::null(),
                    std::ptr::null_mut(),
                ),
                ERROR_SUCCESS
            );

            let fmt_w = to_wide_z("Wide %u");
            let wslots = [77u64];
            let pmw = ConstructPartialMsgVW(WDS_LOG_SEVERITY_WARNING, fmt_w.as_ptr(), wslots.as_ptr());
            assert!(!pmw.is_null());
            let mod_w = to_wide_z("Panther");
            assert_eq!(
                WdsSetupLogMessageW(
                    pmw,
                    WDS_LOG_SEVERITY_WARNING,
                    mod_w.as_ptr(),
                    std::ptr::null(),
                    20,
                    std::ptr::null(),
                    std::ptr::null(),
                    CurrentIP(),
                    0,
                    std::ptr::null(),
                    std::ptr::null_mut(),
                ),
                ERROR_SUCCESS
            );

            let lines = state().lock().unwrap().log_lines.clone();
            assert!(lines.iter().any(|l| l.contains("Item alpha count=42")));
            assert!(lines.iter().any(|l| l.contains("Wide 77")));

            WdsSetupLogDestroy();
        }
    }

    #[test]
    fn blackboard_and_collection_pack_round_trip() {
        unsafe {
            let bb = WdsCreateBlackboard(std::ptr::null(), 0);
            assert_eq!(WdsValidBlackboard(bb), TRUE);

            let ns = to_wide_z("Setup\\State");
            let key = to_wide_z("Phase");
            let val_str = to_wide_z("Online");
            let mut data = WdsData {
                dw_type: 0,
                cb_data: 0,
                data: std::ptr::null_mut(),
            };
            assert_eq!(WdsInitializeDataStringW(&mut data, val_str.as_ptr()), TRUE);
            assert_eq!(WdsSetBlackboardValue(bb, ns.as_ptr(), key.as_ptr(), &data), TRUE);
            WdsFreeData(&mut data);

            let mut out_buf = [0u16; 64];
            assert_eq!(
                WdsGetBlackboardStringW(bb, ns.as_ptr(), key.as_ptr(), out_buf.as_mut_ptr(), 64),
                TRUE
            );
            assert_eq!(from_wide(out_buf.as_ptr()), "Online");
            WdsDestroyBlackboard(bb);
            assert_eq!(WdsValidBlackboard(bb), FALSE);

            // Collection pack/unpack round-trip.
            let c = WdsAllocCollection();
            let mut d32 = WdsData {
                dw_type: 0,
                cb_data: 0,
                data: std::ptr::null_mut(),
            };
            assert_eq!(WdsInitializeDataUInt32(&mut d32, 0xCAFE_BABE), TRUE);
            assert_eq!(WdsCollectionAddValue(c, &d32), TRUE);
            WdsFreeData(&mut d32);

            let mut packed_ptr: *mut u8 = std::ptr::null_mut();
            let mut packed_len: DWORD = 0;
            assert_eq!(WdsPackCollection(c, &mut packed_ptr, &mut packed_len), TRUE);
            assert!(!packed_ptr.is_null() && packed_len >= 12);

            let c2 = WdsUnpackCollection(packed_ptr, packed_len);
            assert!(!c2.is_null());
            let mut got = WdsData {
                dw_type: 0,
                cb_data: 0,
                data: std::ptr::null_mut(),
            };
            assert_eq!(WdsCollectionGetValue(c2, 0, &mut got), TRUE);
            assert_eq!(got.dw_type, WDS_DATA_UINT32);
            assert_eq!(got.cb_data, 4);
            assert_eq!(std::ptr::read_unaligned(got.data as *const u32), 0xCAFE_BABE);
            WdsFreeData(&mut got);
            crate::heap::free(packed_ptr as *mut c_void);
            WdsFreeCollection(c);
            WdsFreeCollection(c2);
        }
    }

    #[test]
    fn construct_partial_msg_if_variadic_abi_inline_and_guest_stack() {
        unsafe {
            let fmt_a = b"Err %d in %s\0";
            let arg_a = b"loader\0";

            // Unconditional test of the shared Win64 slot-based impl (works on both x86_64 and ARM64).
            let raw_slots: [u64; 5] = [
                TRUE as u64,
                WDS_LOG_SEVERITY_ERROR as u64,
                fmt_a.as_ptr() as u64,
                42,
                arg_a.as_ptr() as u64,
            ];
            let pm_impl = construct_partial_msg_if_a_impl(raw_slots.as_ptr());
            assert!(!pm_impl.is_null());
            assert_eq!(
                WdsSetupLogMessageA(
                    pm_impl,
                    WDS_LOG_SEVERITY_ERROR,
                    b"IfImpl\0".as_ptr(),
                    std::ptr::null(),
                    0,
                    std::ptr::null(),
                    std::ptr::null(),
                    CurrentIP(),
                    0,
                    std::ptr::null(),
                    std::ptr::null_mut(),
                ),
                ERROR_SUCCESS
            );
            assert!(state()
                .lock()
                .unwrap()
                .log_lines
                .iter()
                .any(|l| l.contains("Err 42 in loader")));

            #[cfg(not(target_arch = "x86_64"))]
            {
                // Condition == FALSE returns NULL without touching variadic args.
                assert!(ConstructPartialMsgIfA(
                    FALSE as u64,
                    WDS_LOG_SEVERITY_ERROR as u64,
                    fmt_a.as_ptr() as u64,
                    0x1337,
                    arg_a.as_ptr() as u64,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                )
                .is_null());

                // Inline Win64 varargs: slot 3 holds integer 42 (must NOT be dereferenced as pointer!).
                let pma = ConstructPartialMsgIfA(
                    TRUE as u64,
                    WDS_LOG_SEVERITY_ERROR as u64,
                    fmt_a.as_ptr() as u64,
                    42,
                    arg_a.as_ptr() as u64,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                );
                assert!(!pma.is_null());
                assert_eq!(
                    WdsSetupLogMessageA(
                        pma,
                        WDS_LOG_SEVERITY_ERROR,
                        b"IfTest\0".as_ptr(),
                        std::ptr::null(),
                        1,
                        std::ptr::null(),
                        std::ptr::null(),
                        CurrentIP(),
                        0,
                        std::ptr::null(),
                        std::ptr::null_mut(),
                    ),
                    ERROR_SUCCESS
                );

                // Wide variadic variant with integer + wide string inline arguments.
                let fmt_w = to_wide_z("Code %u item %s");
                let arg_w = to_wide_z("kernel");
                let pmw = ConstructPartialMsgIfW(
                    TRUE as u64,
                    WDS_LOG_SEVERITY_WARNING as u64,
                    fmt_w.as_ptr() as u64,
                    9001,
                    arg_w.as_ptr() as u64,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                );
                assert!(!pmw.is_null());
                let mod_w = to_wide_z("IfTestW");
                assert_eq!(
                    WdsSetupLogMessageW(
                        pmw,
                        WDS_LOG_SEVERITY_WARNING,
                        mod_w.as_ptr(),
                        std::ptr::null(),
                        2,
                        std::ptr::null(),
                        std::ptr::null(),
                        CurrentIP(),
                        0,
                        std::ptr::null(),
                        std::ptr::null_mut(),
                    ),
                    ERROR_SUCCESS
                );

                let lines = state().lock().unwrap().log_lines.clone();
                assert!(lines.iter().any(|l| l.contains("Err 42 in loader")));
                assert!(lines.iter().any(|l| l.contains("Code 9001 item kernel")));
            }

            // Verify ARM64 guest stack incoming_rsp() shadow-space spill path (>12 total Win64 args).
            #[cfg(target_arch = "aarch64")]
            {
                use std::sync::atomic::AtomicU64;
                static TEST_WDS_RSP_LO: AtomicU64 = AtomicU64::new(0);
                static TEST_WDS_RSP_HI: AtomicU64 = AtomicU64::new(0);
                fn test_wds_rsp() -> (u64, u64) {
                    (
                        TEST_WDS_RSP_LO.load(Ordering::Acquire),
                        TEST_WDS_RSP_HI.load(Ordering::Acquire),
                    )
                }
                let fmt_many = b"%u-%u-%u-%u-%u-%u-%u-%u-%u-%u-%s\0";
                let tail_str = b"tail14\0";
                // Win64 stack frame: [0..4] shadow space, [4..14] args 4..13 (14 total args).
                let mut stack = [0u64; 32];
                for k in 4..13usize {
                    stack[k] = (k - 2) as u64; // values 2..=10
                }
                stack[13] = tail_str.as_ptr() as u64;
                let lo = stack.as_ptr() as u64;
                TEST_WDS_RSP_LO.store(lo, Ordering::Release);
                TEST_WDS_RSP_HI.store(lo + 256, Ordering::Release);
                crate::set_incoming_rsp_reader(test_wds_rsp);
                let pm_big = ConstructPartialMsgIfA(
                    TRUE as u64,
                    WDS_LOG_SEVERITY_INFO as u64,
                    fmt_many.as_ptr() as u64,
                    1, // slot 3 (first vararg, homed into stack[3])
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                );
                TEST_WDS_RSP_LO.store(0, Ordering::Release);
                TEST_WDS_RSP_HI.store(0, Ordering::Release);
                assert!(!pm_big.is_null());
                assert_eq!(
                    WdsSetupLogMessageA(
                        pm_big,
                        WDS_LOG_SEVERITY_INFO,
                        b"BigVarargs\0".as_ptr(),
                        std::ptr::null(),
                        3,
                        std::ptr::null(),
                        std::ptr::null(),
                        CurrentIP(),
                        0,
                        std::ptr::null(),
                        std::ptr::null_mut(),
                    ),
                    ERROR_SUCCESS
                );
                let lines2 = state().lock().unwrap().log_lines.clone();
                assert!(
                    lines2
                        .iter()
                        .any(|l| l.contains("1-2-3-4-5-6-7-8-9-10-tail14"))
                );
            }
        }
    }
}
