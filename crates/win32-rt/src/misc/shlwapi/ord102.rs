//! Verified historical retail `shlwapi.dll` ordinal-only (`-noname`) exports:
//! - `#246` `StopWatch_CheckMsg`
//! - `#248` `StopWatch_MarkSameFrameStart`
//! - `#251` `StopWatch_DispatchTime`
//! - `#253` `StopWatchExA`
//! - `#254` `StopWatchExW`
//! - `#255` `EventTraceHandler`
//! - `#396` `MLHtmlHelpA`
//! - `#398` `MLHtmlHelpW`
//! - `#414` `SHHtmlHelpOnDemandW`
//! - `#415` `SHHtmlHelpOnDemandA`
//! - `#482` `SHMessageBoxHelpA`
//! - `#483` `SHMessageBoxHelpW`
//! - `#488` `SHConvertGraphicsFile`
//!
//! # Retail PE/PDB verification
//! Verified via read-only PE disassembly and exact CodeView RSDS / PDB MSF
//! GUID+Age + `OMAP_FROM_SRC` matching against retail Microsoft `shlwapi.dll`
//! images and matching `shlwapi.pdb` files from Microsoft Symbol Server:
//! - Windows XP SP3 `shlwapi.dll` 6.0.2900.5512 (`4802A11676000`, SHA-256
//!   `b31589b029d52f8a1e493507cedb58331d1651c2e76d4c7ac3db69c67a366329`),
//!   `shlwapi.pdb` (`8519E3403447478884CFFE7F1A91BAE02`, SHA-256
//!   `dbea2bad71bf5acc4b269624b83285629659e5e7e3f0691184322a4d9a21808a`):
//!   - `#246` (`0x43cb7` `_StopWatch_CheckMsg@36`):
//!     `void WINAPI StopWatch_CheckMsg(HWND hwnd, MSG msg, LPCSTR lpcsz)`.
//!     On Win64, 48-byte `MSG` passed by value travels as a hidden `*const MSG`
//!     in `RDX`. When `SPMODE_SHELL` (`0x1`) is set and timer `0xabcd` is idle,
//!     `WM_KEYDOWN` (`0x100`) with `VK_RETURN` (`0x0d`) or `VK_BACK` (`0x08`)
//!     starts timer `0xabcd` (`StopWatch_TimerHandler(hwnd, 0, 3, &msg.hwnd)`)
//!     and records `"Shell Frame Same%s"`. When `SPMODE_MSGTRACE` (`0x0400`) is
//!     set, records `GetTickCount() - msg.time` latency buckets, increments the
//!     `TraceMsg` counter, and resets `dwMsgLastLocation` to `0`.
//!   - `#248` (`0x4428d` `_StopWatch_MarkSameFrameStart@4`):
//!     `void WINAPI StopWatch_MarkSameFrameStart(HWND hwnd)`.
//!     Captures `GetPerfTime()`, initializes stopwatch config, arms timer
//!     `0xabcd` and records `"Shell Frame Same"` (`SPMODE_SHELL`),
//!     `"Browser Frame Same"` (`SPMODE_BROWSER`), and `"Java Applet Same"`
//!     (`SPMODE_JAVA`).
//!   - `#251` (`0x44002` `_StopWatch_DispatchTime@36`):
//!     `DWORD WINAPI StopWatch_DispatchTime(BOOL fStart, MSG msg, DWORD dwStart)`.
//!     On Win64, `MSG` travels as `*const MSG` in `RDX`. On `fStart != 0`, logs
//!     `"+Dispatch"` (`dwId = 9, dwType = 1, dwFlags = 0x402, dwCount = dwStart`)
//!     and returns `GetPerfTime()`. On `fStart == 0`, captures `now = GetPerfTime()`,
//!     and if `now - dwStart >= MaxDispatchTime` (default `150` ms), queries
//!     `GetClassNameA` / `GetClassLongPtrA(GCLP_WNDPROC)` and logs
//!     `"-Dispatch (%s) ms=%u > %u, ..."` (`dwId = 9, dwType = 3, dwFlags = 0x402`).
//!     Returns `now`.
//!   - `#253` (`0x43a65` `_StopWatchExA@24`) and `#254` (`0x43a75` `_StopWatchExW@24`):
//!     `DWORD WINAPI StopWatchExA/W(DWORD dwId, LPCSTR/LPCWSTR pszDesc, DWORD dwType, DWORD dwFlags, DWORD dwCount, DWORD dwThreadId)`.
//!     `StopWatchExW` converts `pszDesc` via `WideCharToMultiByte(CP_ACP, 0, pszDesc, -1, buf, 256, NULL, NULL)`,
//!     returning `ERROR_NOT_ENOUGH_MEMORY` (`8`) if conversion fails, then enters
//!     `__StopWatch@24` (`0x43795`), which filters on `(dwFlags & mode & 0xf449) != 0`,
//!     stores up to `Nodes - 1` timing nodes (returning `ERROR_NOT_ENOUGH_MEMORY`
//!     when exhausted), formats `SWID_BROWSER_FRAME` (`4`) descriptions when
//!     `SPMODE_FORMAT` (`0x80`) is set (`MakeStopWatchDesc`, `0x42c1d`), and
//!     flushes on `SWTYPE_STOP` (`3`) for `SWID_SHELL_FRAME` (`1`) when
//!     `SPMODE_FLUSH` (`0x10`) is active.
//!   - `#255` (`0x42e03` `_EventTraceHandler@8`):
//!     `void WINAPI EventTraceHandler(DWORD dwEvent, LPCWSTR pwszData)`.
//!     When `SPMODE_EVENTTRACE` (`0x8000`) and `EventTrace & 1` are active,
//!     registers classic ETW control GUID `c_BrowserControlGuid`
//!     (`{5576f62e-4142-45a8-9516-262a510c13f0}`, `0x4299c`) and trace GUID
//!     `c_BrowserTraceGuid` (`{2b992163-736f-4a68-9153-95bc5f34d884}`, `0x42eac`)
//!     and emits a 64-byte `EVENT_TRACE_HEADER` + `MOF_FIELD`
//!     (`WNODE_FLAG_TRACED_GUID | WNODE_FLAG_USE_MOF_PTR`, `Class.Type = dwEvent as u8`)
//!     via `advapi32!TraceEvent`. When `(dwEvent as u8) == 0x12` and
//!     `SPMODE_EVENT` (`0x20`) is active, signals named event
//!     `"STOPWATCH_STOP_EVENT%x"` (`GetCurrentProcessId()`, `0x42a15`).
//!   - `#396` (`0x5ad29` `_MLHtmlHelpA@20`), `#398` (`0x5adf3` `_MLHtmlHelpW@20`),
//!     `#414` (`0x58d2b` `_SHHtmlHelpOnDemandW@24`), `#415` (`0x58d79` `_SHHtmlHelpOnDemandA@24`):
//!     Delegate to `_HtmlHelpA@16` (`0x68659`) / `_HtmlHelpW@16` (`0x6870f`), which
//!     resolve `HKCR\CLSID\{ADB880A6-D8FF-11CF-9377-00AA003B7A11}\InprocServer32`
//!     (fallback `"hhctrl.ocx"`), load the control DLL, look up ordinal `#14`
//!     (`HtmlHelpA`) or `#15` (`HtmlHelpW`), and invoke `(hwnd, pszFile, uCommand, dwData)`.
//!   - `#488` (`0x58f26` `_SHConvertGraphicsFile@12`):
//!     `HRESULT WINAPI SHConvertGraphicsFile(LPCWSTR pszFrom, LPCWSTR pszTo, DWORD dwFlags)`.
//!     Handles `dwFlags & 1` destination deletion (`DeleteFileW` -> `HRESULT_FROM_WIN32`),
//!     existing-destination rejection (`0x800700b7` `ERROR_ALREADY_EXISTS`), COM
//!     `CLSID_ShellImageDataFactory` (`{66e4e4fb-f385-4dd0-8d74-a2efd1bc6178}`) /
//!     `IID_IShellImageDataFactory` (`{9be8ed5c-edab-4d75-90f3-bd5bdbb21c82}`) /
//!     `IID_IPersistFile` (`{0000010b-0000-0000-c000-000000000046}`) delegation when
//!     registered, and built-in GDI+ image file transcoding (`BMP`/`JPEG`/`GIF`/`TIFF`/`PNG`).
//! - Windows Server 2003 SP2 `shlwapi.dll` 6.0.3790.3959 (`45D70AC052000`, SHA-256
//!   `f42f5dead8b4fc144f08e2c64ffe8c35e42043d7f825eb88e3c8a1a0d436a4b8`),
//!   `shlwapi.pdb` (`8FA57A6E412A4F048D0BCFC235C7D8A42`, SHA-256
//!   `127ea0c19ce07e456106731d09c0e026fce38a3e4d3f5b3ed9ef2a23ef2cf292`):
//!   - `#246` (`0x35cc3`), `#248` (`0x362b1`), `#251` (`0x36012`), `#253` (`0x35a71`),
//!     `#254` (`0x35a81`), `#255` (`0x34de7`), `#396` (`0x42107`), `#398` (`0x4203d`),
//!     `#414` (`0x3fb3b`), `#415` (`0x3fb89`), `#488` (`0x3fd04`).
//! - Windows Vista SP2 `shlwapi.dll` 6.0.6002.18005 (`49E037F159000`, SHA-256
//!   `7e9d96f64b19097f8346251fc4085b36a5a8730b7549d48fe473904462c095cf`),
//!   `shlwapi.pdb` (`4B71444384904537AE5971195A57C03D2`, SHA-256
//!   `205dce829b0d8c0b54ad3cdd1b4b38f3b0810813a95252cf71e79caa848858ea`):
//!   - `#246`/`#248`/`#251`/`#253`/`#254`/`#255` retired to `SHUNIMPL.#147/#149/#153/#155/#156/#157`.
//!   - `#396` (`0x4137d`), `#398` (`0x4139c`), `#414` (`0x413bb`), `#415` (`0x413da`)
//!     forward directly to `_HtmlHelpA@16` (`0x4f261`) / `_HtmlHelpW@16` (`0x4f31b`).
//!   - `#488` (`0x41e9c`) identical `SHConvertGraphicsFile` flow.
//!
//! - Windows Server 2003 SP2 x64 `shlwapi.dll` 6.0.3790.4603 matching
//!   `shlwapi.pdb` (`EA1B523D743A47C193C1EE9094F33D8B2`):
//!   - `#482` `SHMessageBoxHelpA` (`0x6ba60`) and `#483` `SHMessageBoxHelpW`
//!     (`0x6bc20`), implemented in child module [`help434`]:
//!     `int WINAPI SHMessageBoxHelpA/W(HWND, LPCSTR/LPCWSTR, LPCSTR/LPCWSTR, UINT, HRESULT, const HRESULTHELPMAPPING *, DWORD)`.
//!     Uses 24-byte `{hr, pad, ANSI file, ANSI topic}` entries even for `W`,
//!     first matching `hr` else default `ERROR_NO_NETWORK` (`0x800704c6`) ->
//!     `tshoot00.chm>windefault` / `w0networking.htm`, `WCHAR[1024]` /
//!     `WCHAR[256]` ANSI conversion (empty on failure/NULL), `#0x131` wrapper
//!     dialog owning the modal message box, `"\n\nFor more information, click Help."`
//!     suffix when matched (else stripping `MB_HELP`), and
//!     `WM_HELP` -> guest `HtmlHelpA` `#14` command `0`.
//!
//! Strictly guest-local: operates only on guest memory, guest registry keys,
//! guest windows/timers, guest classic ETW sessions, guest named events, guest
//! PE DLLs, guest COM objects, and guest VFS image files.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::stopwatch::StopWatch_SetMsgLastLocation;
use super::wine_alloc::GetPerfTime;
use super::wine_com::valid_buffer;
use crate::advapi32::{self, classic_register_host, GetTraceLoggerHandle, TraceEvent};
use crate::com::{guid, Guid};
use crate::kernel32::{file, guest, module, process, string, threads, time};
use crate::misc::combase::interface::method;
use crate::misc::{gdiplus, ole32, shell32};
use crate::teb;
use crate::types::{
    err, BOOL, E_FAIL, E_INVALIDARG, E_OUTOFMEMORY, FALSE, HANDLE, HMODULE, HRESULT, HWND, LPCSTR,
    LPCWSTR, S_OK, TRUE,
};
use crate::user32::{message, window, MSG};
use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, Once, OnceLock};

mod help434;
pub(super) use help434::{SHMessageBoxHelpA, SHMessageBoxHelpW};

const CHANNEL: &str = "shlwapi::ord102";

// Registry roots & access constants.
const HKEY_CLASSES_ROOT: HANDLE = 0x8000_0000usize as HANDLE;
const HKEY_LOCAL_MACHINE: HANDLE = 0x8000_0002usize as HANDLE;
const KEY_READ: u32 = 0x0002_0019;
const REG_SZ: u32 = 1;
const REG_EXPAND_SZ: u32 = 2;
const REG_DWORD: u32 = 4;

// StopWatch configuration registry path (XP 0x4fad -> 0x77f64fdc).
const PERF_REG_KEY: &[u8] =
    b"Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Performance\0";

// StopWatch mode bits verified from XP SP3 InitStopWatchMode / __StopWatch.
const SPMODE_SHELL: u32 = 0x0001;
const SPMODE_BROWSER: u32 = 0x0008;
const SPMODE_FLUSH: u32 = 0x0010;
const SPMODE_EVENT: u32 = 0x0020;
const SPMODE_JAVA: u32 = 0x0040;
const SPMODE_FORMAT: u32 = 0x0080;
const SPMODE_MSGTRACE: u32 = 0x0400;
const SPMODE_EVENTTRACE: u32 = 0x8000;
const SPMODE_LOG_MASK: u32 = 0xf449;

// StopWatch node types & IDs (XP 0x43795, 0x43cb7, 0x44002, 0x4428d).
const SWID_SHELL_FRAME: u32 = 1;
const SWID_BROWSER_FRAME: u32 = 4;
const SWID_JAVA_APPLET: u32 = 5;
const SWID_DISPATCH: u32 = 9;
const SWID_CLASS_MASK: u32 = 0xf7ff_ffff;
const SWTYPE_START: u32 = 1;
const SWTYPE_STOP: u32 = 3;

const ID_STOPWATCH_TIMER: usize = 0xabcd;
const WM_KEYDOWN: u32 = 0x0100;
const VK_BACK: usize = 0x08;
const VK_RETURN: usize = 0x0d;
const GCLP_WNDPROC: i32 = -24;

const DEFAULT_NODES: usize = 0x64;
const MAX_NODES_CAP: usize = 4096;
const DEFAULT_PAINT_INTERVAL: u32 = 0x3e8;
const DEFAULT_MAX_DISPATCH_TIME: u32 = 0x96;
const DEFAULT_MAX_MSG_TIME: u32 = 0x3e8;
const DEFAULT_MSG_INTERVAL: u32 = 0x32;
const MAX_STR_SCAN: usize = 4096;

// Classic ETW constants & GUIDs verified from XP SP3 0x4299c / 0x42eac.
const WMI_ENABLE_EVENTS: u32 = 4;
const WMI_DISABLE_EVENTS: u32 = 5;
const WNODE_FLAG_TRACED_GUID: u32 = 0x0002_0000;
const WNODE_FLAG_USE_MOF_PTR: u32 = 0x0010_0000;
const ETW_EVENT_BROWSER_STOP: u8 = 0x12;

/// `_c_BrowserControlGuid` (`{5576f62e-4142-45a8-9516-262a510c13f0}`, XP RVA `0x4299c`).
const C_BROWSER_CONTROL_GUID: [u8; 16] = [
    0x2e, 0xf6, 0x76, 0x55, 0x42, 0x41, 0xa8, 0x45, 0x95, 0x16, 0x26, 0x2a, 0x51, 0x0c, 0x13, 0xf0,
];

/// `_c_BrowserTraceGuid` (`{2b992163-736f-4a68-9153-95bc5f34d884}`, XP RVA `0x42eac`).
const C_BROWSER_TRACE_GUID: [u8; 16] = [
    0x63, 0x21, 0x99, 0x2b, 0x6f, 0x73, 0x68, 0x4a, 0x91, 0x53, 0x95, 0xbc, 0x5f, 0x34, 0xd8, 0x84,
];

// HtmlHelp CLSID registry key & ordinals (XP 0x685ca, 0x686d1, 0x68787; Vista 0x4f2e9, 0x4f3a3).
const HHCTRL_INPROC_KEY: &[u8] = b"CLSID\\{ADB880A6-D8FF-11CF-9377-00AA003B7A11}\\InprocServer32\0";
const HHCTRL_FALLBACK_DLL: &str = "hhctrl.ocx";
const ORD_HTML_HELP_A: u16 = 14;
const ORD_HTML_HELP_W: u16 = 15;

// SHConvertGraphicsFile COM & GDI+ constants (XP 0x59058..0x59078; Vista 0x41fb8..0x41fd8).
const CLSID_SHELL_IMAGE_DATA_FACTORY: Guid = guid("66e4e4fb-f385-4dd0-8d74-a2efd1bc6178");
const IID_ISHELL_IMAGE_DATA_FACTORY: Guid = guid("9be8ed5c-edab-4d75-90f3-bd5bdbb21c82");
const IID_IPERSIST_FILE: Guid = guid("0000010b-0000-0000-c000-000000000046");

const CLSCTX_INPROC_SERVER: u32 = 1;
const COINIT_APARTMENTTHREADED: u32 = 2;
const REGDB_E_CLASSNOTREG: HRESULT = 0x8004_0154u32 as i32;
const HR_ALREADY_EXISTS: HRESULT = 0x8007_00b7u32 as i32;
const HR_FILE_NOT_FOUND: HRESULT = 0x8007_0002u32 as i32;
const HR_ACCESS_DENIED: HRESULT = 0x8007_0005u32 as i32;

const CLSID_BMP_CODEC: [u8; 16] = [
    0x00, 0xf4, 0x7c, 0x55, 0x04, 0x1a, 0xd3, 0x11, 0x9a, 0x73, 0x00, 0x00, 0xf8, 0x1e, 0xf3, 0x2e,
];
const CLSID_JPEG_CODEC: [u8; 16] = [
    0x01, 0xf4, 0x7c, 0x55, 0x04, 0x1a, 0xd3, 0x11, 0x9a, 0x73, 0x00, 0x00, 0xf8, 0x1e, 0xf3, 0x2e,
];
const CLSID_GIF_CODEC: [u8; 16] = [
    0x02, 0xf4, 0x7c, 0x55, 0x04, 0x1a, 0xd3, 0x11, 0x9a, 0x73, 0x00, 0x00, 0xf8, 0x1e, 0xf3, 0x2e,
];
const CLSID_TIFF_CODEC: [u8; 16] = [
    0x05, 0xf4, 0x7c, 0x55, 0x04, 0x1a, 0xd3, 0x11, 0x9a, 0x73, 0x00, 0x00, 0xf8, 0x1e, 0xf3, 0x2e,
];
const CLSID_PNG_CODEC: [u8; 16] = [
    0x06, 0xf4, 0x7c, 0x55, 0x04, 0x1a, 0xd3, 0x11, 0x9a, 0x73, 0x00, 0x00, 0xf8, 0x1e, 0xf3, 0x2e,
];

// ============================================================================
// StopWatch & Classic ETW (#246, #248, #251, #253, #254, #255)
// ============================================================================

#[derive(Clone, Copy, Debug)]
struct PerfConfig {
    mode: u32,
    nodes: usize,
    paint_interval: u32,
    max_dispatch_time: u32,
    max_msg_time: u32,
    msg_interval: u32,
    trace_msg: u32,
    event_trace: u32,
}

impl Default for PerfConfig {
    fn default() -> Self {
        Self {
            mode: 0,
            nodes: DEFAULT_NODES,
            paint_interval: DEFAULT_PAINT_INTERVAL,
            max_dispatch_time: DEFAULT_MAX_DISPATCH_TIME,
            max_msg_time: DEFAULT_MAX_MSG_TIME,
            msg_interval: DEFAULT_MSG_INTERVAL,
            trace_msg: 0,
            event_trace: 0,
        }
    }
}

#[derive(Clone, Debug)]
struct StopwatchNode {
    id: u32,
    tid: u32,
    kind: u32,
    time: u32,
    flags: u32,
    desc: String,
}

#[derive(Default)]
struct StopwatchState {
    config_sig: (u32, usize),
    nodes: Vec<StopwatchNode>,
    timer_id: usize,
    timer_ticks: u32,
    timer_last_time: u32,
    msg_buckets: Vec<u32>,
    msg_overflow: u32,
    trace_msg_count: u32,
}

static STOPWATCH_STATE: OnceLock<Mutex<StopwatchState>> = OnceLock::new();
static TIMER_PROC_ONCE: Once = Once::new();

fn sw_state() -> &'static Mutex<StopwatchState> {
    STOPWATCH_STATE.get_or_init(|| Mutex::new(StopwatchState::default()))
}

unsafe fn query_reg_dword(hkey: HANDLE, value_name: &[u8]) -> Option<u32> {
    let mut ty = 0u32;
    let mut val = 0u32;
    let mut len = size_of::<u32>() as u32;
    let rc = advapi32::RegQueryValueExA(
        hkey,
        value_name.as_ptr(),
        null_mut(),
        &mut ty,
        (&mut val as *mut u32).cast(),
        &mut len,
    );
    (rc == err::ERROR_SUCCESS && ty == REG_DWORD && len == 4).then_some(val)
}

unsafe fn read_perf_config() -> PerfConfig {
    let mut cfg = PerfConfig::default();
    let mut hkey: HANDLE = null_mut();
    if advapi32::RegOpenKeyExA(
        HKEY_LOCAL_MACHINE,
        PERF_REG_KEY.as_ptr(),
        0,
        KEY_READ,
        &mut hkey,
    ) != err::ERROR_SUCCESS
        || hkey.is_null()
    {
        return cfg;
    }

    if let Some(mut mode) = query_reg_dword(hkey, b"Mode\0") {
        if mode != 0 {
            if mode & SPMODE_LOG_MASK == 0 {
                mode |= SPMODE_SHELL;
            }
            cfg.mode = mode;
            if let Some(n) = query_reg_dword(hkey, b"Nodes\0") {
                cfg.nodes = (n as usize).clamp(1, MAX_NODES_CAP);
            }
            let hi = (mode >> 16) & 0xffff;
            if hi != 0 {
                cfg.paint_interval = hi;
            }
            if let Some(v) = query_reg_dword(hkey, b"PaintInterval\0") {
                cfg.paint_interval = v;
            }
            if mode & SPMODE_EVENTTRACE != 0 {
                if let Some(et) = query_reg_dword(hkey, b"EventTrace\0") {
                    cfg.event_trace = et;
                    cfg.mode &= !SPMODE_BROWSER;
                }
            }
            if mode & SPMODE_MSGTRACE != 0 {
                if let Some(v) = query_reg_dword(hkey, b"MaxDispatchTime\0") {
                    cfg.max_dispatch_time = v;
                }
                if let Some(v) = query_reg_dword(hkey, b"MaxMsgTime\0") {
                    cfg.max_msg_time = v;
                }
                if let Some(v) = query_reg_dword(hkey, b"MsgInterval\0") {
                    cfg.msg_interval = v.max(1);
                }
                if let Some(v) = query_reg_dword(hkey, b"TraceMsg\0") {
                    cfg.trace_msg = v;
                }
            }
        }
    }

    advapi32::RegCloseKey(hkey);
    cfg
}

fn sync_config(st: &mut StopwatchState, cfg: PerfConfig) {
    let sig = (cfg.mode, cfg.nodes);
    if st.config_sig != sig {
        st.config_sig = sig;
        st.nodes.clear();
        st.timer_id = 0;
        st.timer_ticks = 0;
        st.msg_buckets.clear();
        st.msg_overflow = 0;
        st.trace_msg_count = 0;
    }
}

fn truncate_bytes(s: &str, max_bytes: usize) -> String {
    if s.len() <= max_bytes {
        return s.to_owned();
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    s[..end].to_owned()
}

/// Retail `_MakeStopWatchDesc@20` (XP RVA `0x42c1d`): formats browser stop text
/// when `SPMODE_FORMAT` (`0x80`) is set for `SWID_BROWSER_FRAME` (`4`).
fn format_stopwatch_desc(dw_id: u32, raw_desc: &str, dw_flags: u32) -> String {
    if (dw_flags & SPMODE_FORMAT) != 0 && (dw_id & SWID_CLASS_MASK) == SWID_BROWSER_FRAME {
        let formatted = format!("Browser Frame Stop ({raw_desc})");
        if formatted.len() < 255 {
            return formatted;
        }
        return "ERROR:Desc too long!".to_owned();
    }
    truncate_bytes(raw_desc, 255)
}

/// Retail `_StopWatch_SignalEvent@0` (XP RVA `0x42a15`): creates/opens and
/// signals `"STOPWATCH_STOP_EVENT%x"` (lowercase hex PID).
unsafe fn signal_stopwatch_event() {
    let pid = process::GetCurrentProcessId();
    let name = format!("STOPWATCH_STOP_EVENT{pid:x}\0");
    let ev = threads::CreateEventA(null_mut(), FALSE, FALSE, name.as_ptr());
    if !ev.is_null() {
        threads::SetEvent(ev);
        threads::CloseHandle(ev);
    }
}

/// Retail `__StopWatch@24` (XP RVA `0x43795`, WS03 RVA `0x3578d`).
unsafe fn record_stopwatch(
    dw_id: u32,
    raw_desc: &str,
    dw_type: u32,
    dw_flags: u32,
    dw_count: u32,
    dw_thread_id: u32,
) -> u32 {
    let cfg = read_perf_config();
    if cfg.mode == 0 {
        let mut st = sw_state().lock().unwrap_or_else(|e| e.into_inner());
        sync_config(&mut st, cfg);
        return err::ERROR_SUCCESS;
    }
    if (dw_flags & cfg.mode & SPMODE_LOG_MASK) == 0 {
        let mut st = sw_state().lock().unwrap_or_else(|e| e.into_inner());
        sync_config(&mut st, cfg);
        return err::ERROR_SUCCESS;
    }

    let ts = if dw_count != 0 {
        dw_count
    } else {
        GetPerfTime()
    };
    let tid = if dw_thread_id != 0 {
        dw_thread_id
    } else {
        threads::GetCurrentThreadId()
    };
    let desc = format_stopwatch_desc(dw_id, raw_desc, dw_flags);

    let mut should_flush = false;
    {
        let mut st = sw_state().lock().unwrap_or_else(|e| e.into_inner());
        sync_config(&mut st, cfg);
        let usable = cfg.nodes.saturating_sub(1);
        if st.nodes.len() >= usable {
            log::trace!(
                target: CHANNEL,
                "stopwatch out of nodes (capacity={}) id={dw_id:#x} tid={tid} kind={dw_type}",
                cfg.nodes
            );
            return err::ERROR_NOT_ENOUGH_MEMORY;
        }
        let node = StopwatchNode {
            id: dw_id,
            tid,
            kind: dw_type,
            time: ts,
            flags: dw_flags,
            desc,
        };
        log::trace!(
            target: CHANNEL,
            "stopwatch id={:#x} tid={} kind={} time={} flags={:#x} desc={:?}",
            node.id,
            node.tid,
            node.kind,
            node.time,
            node.flags,
            node.desc
        );
        st.nodes.push(node);
        if dw_type == SWTYPE_STOP
            && (cfg.mode & SPMODE_FLUSH) != 0
            && (dw_id & SWID_CLASS_MASK) == SWID_SHELL_FRAME
        {
            st.nodes.clear();
            should_flush = true;
        }
    }
    if should_flush {
        log::logger().flush();
    }
    err::ERROR_SUCCESS
}

/// Retail `_StopWatch_TimerProc@16` (XP RVA `0x42d92`): increments tick counter
/// and after 3 ticks kills timer `0xabcd`, logs `"Shell Frame Stop (<title>)"`,
/// and signals `"STOPWATCH_STOP_EVENT%x"` when `SPMODE_SHELL | SPMODE_EVENT`
/// (`0x21`) are both active.
unsafe extern "win64" fn stopwatch_timer_proc(hwnd: HWND, _msg: u32, _id: usize, _time: u32) {
    let stop_info = {
        let mut st = sw_state().lock().unwrap_or_else(|e| e.into_inner());
        st.timer_ticks = st.timer_ticks.saturating_add(1);
        if st.timer_ticks < 3 {
            None
        } else {
            let last_ts = st.timer_last_time;
            st.timer_id = 0;
            st.timer_ticks = 0;
            Some(last_ts)
        }
    };
    let Some(last_ts) = stop_info else {
        return;
    };
    message::KillTimer(hwnd, ID_STOPWATCH_TIMER);
    let mut title_buf = [0u8; 192];
    let len = window::GetWindowTextA(hwnd, title_buf.as_mut_ptr(), 0xbf);
    let title = if len > 0 {
        let n = (len as usize).min(title_buf.len());
        String::from_utf8_lossy(&title_buf[..n]).into_owned()
    } else {
        String::new()
    };
    let desc = truncate_bytes(&format!("Shell Frame Stop ({title})"), 0xd6);
    record_stopwatch(SWID_SHELL_FRAME, &desc, SWTYPE_STOP, 3, last_ts, 0);
    let cfg = read_perf_config();
    if cfg.mode & (SPMODE_SHELL | SPMODE_EVENT) == (SPMODE_SHELL | SPMODE_EVENT) {
        signal_stopwatch_event();
    }
}

unsafe fn stopwatch_timer_start(hwnd: HWND, interval: u32) {
    let cb = stopwatch_timer_proc as *const () as usize;
    TIMER_PROC_ONCE.call_once(|| {
        crate::register_native_va(cb as u64, cb);
    });
    let ts = GetPerfTime();
    let timer_id = message::SetTimer(hwnd, ID_STOPWATCH_TIMER, interval, cb);
    let mut st = sw_state().lock().unwrap_or_else(|e| e.into_inner());
    st.timer_last_time = ts;
    st.timer_ticks = 0;
    st.timer_id = timer_id;
}

/// `SHLWAPI` ordinal `#246` (`StopWatch_CheckMsg`, ordinal-only).
///
/// Verified against XP SP3 (`0x43cb7`) and WS2003 SP2 (`0x35cc3`).
/// On Win64, 48-byte `MSG` passed by value is supplied by hidden pointer in `RDX`.
pub(super) unsafe extern "win64" fn StopWatch_CheckMsg(
    hwnd: HWND,
    msg_ptr: *const MSG,
    label: LPCSTR,
) {
    if !valid_buffer(msg_ptr, size_of::<MSG>(), false) {
        teb::set_last_error(err::ERROR_NOACCESS);
        return;
    }
    let msg = msg_ptr.read_unaligned();
    let suffix = if label.is_null() {
        String::new()
    } else {
        match guest::ansi(label, MAX_STR_SCAN) {
            Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
            Err(code) => {
                teb::set_last_error(code);
                return;
            }
        }
    };

    let cfg = read_perf_config();
    if cfg.mode == 0 {
        let mut st = sw_state().lock().unwrap_or_else(|e| e.into_inner());
        sync_config(&mut st, cfg);
        return;
    }

    if (cfg.mode & SPMODE_SHELL) != 0 {
        let timer_running = {
            let mut st = sw_state().lock().unwrap_or_else(|e| e.into_inner());
            sync_config(&mut st, cfg);
            st.timer_id != 0
        };
        if !timer_running
            && msg.message == WM_KEYDOWN
            && (msg.wparam == VK_RETURN || msg.wparam == VK_BACK)
        {
            let desc = truncate_bytes(&format!("Shell Frame Same{suffix}"), 0x4f);
            stopwatch_timer_start(hwnd, cfg.paint_interval);
            record_stopwatch(SWID_SHELL_FRAME, &desc, SWTYPE_START, 3, 0, 0);
        }
    }

    if (cfg.mode & SPMODE_MSGTRACE) != 0 {
        let now = time::GetTickCount();
        let mut st = sw_state().lock().unwrap_or_else(|e| e.into_inner());
        sync_config(&mut st, cfg);
        if now > msg.time {
            let delta = now - msg.time;
            if delta >= cfg.max_msg_time {
                st.msg_overflow = st.msg_overflow.saturating_add(1);
            } else {
                let interval = cfg.msg_interval.max(1);
                let bucket = (delta / interval) as usize;
                let max_buckets = ((cfg.max_msg_time / interval) as usize).min(1024);
                if st.msg_buckets.len() < max_buckets {
                    st.msg_buckets.resize(max_buckets, 0);
                }
                if let Some(slot) = st.msg_buckets.get_mut(bucket) {
                    *slot = slot.saturating_add(1);
                }
            }
        }
        if cfg.trace_msg != 0 && msg.message == cfg.trace_msg {
            st.trace_msg_count = st.trace_msg_count.saturating_add(1);
        }
        drop(st);
        StopWatch_SetMsgLastLocation(0);
    }
}

/// `SHLWAPI` ordinal `#248` (`StopWatch_MarkSameFrameStart`, ordinal-only).
///
/// Verified against XP SP3 (`0x4428d`) and WS2003 SP2 (`0x362b1`).
pub(super) unsafe extern "win64" fn StopWatch_MarkSameFrameStart(hwnd: HWND) {
    let ts = GetPerfTime();
    let cfg = read_perf_config();
    if cfg.mode == 0 {
        let mut st = sw_state().lock().unwrap_or_else(|e| e.into_inner());
        sync_config(&mut st, cfg);
        return;
    }
    if (cfg.mode & SPMODE_SHELL) != 0 {
        stopwatch_timer_start(hwnd, cfg.paint_interval);
        record_stopwatch(SWID_SHELL_FRAME, "Shell Frame Same", SWTYPE_START, 3, ts, 0);
    }
    if (cfg.mode & SPMODE_BROWSER) != 0 {
        record_stopwatch(
            SWID_BROWSER_FRAME,
            "Browser Frame Same",
            SWTYPE_START,
            0x0a,
            ts,
            0,
        );
    }
    if (cfg.mode & SPMODE_JAVA) != 0 {
        record_stopwatch(
            SWID_JAVA_APPLET,
            "Java Applet Same",
            SWTYPE_START,
            0x42,
            ts,
            0,
        );
    }
}

/// `SHLWAPI` ordinal `#251` (`StopWatch_DispatchTime`, ordinal-only).
///
/// Verified against XP SP3 (`0x44002`) and WS2003 SP2 (`0x36012`).
/// On Win64, 48-byte `MSG` passed by value is supplied by hidden pointer in `RDX`.
pub(super) unsafe extern "win64" fn StopWatch_DispatchTime(
    f_start: BOOL,
    msg_ptr: *const MSG,
    dw_start: u32,
) -> u32 {
    if !valid_buffer(msg_ptr, size_of::<MSG>(), false) {
        teb::set_last_error(err::ERROR_NOACCESS);
        return 0;
    }
    let msg = msg_ptr.read_unaligned();
    let cfg = read_perf_config();

    if f_start != FALSE {
        record_stopwatch(SWID_DISPATCH, "+Dispatch", SWTYPE_START, 0x402, dw_start, 0);
        return GetPerfTime();
    }

    let now = GetPerfTime();
    let elapsed = now.wrapping_sub(dw_start);
    if elapsed >= cfg.max_dispatch_time {
        let mut cls_buf = [0u8; 40];
        let n = window::GetClassNameA(msg.hwnd as HWND, cls_buf.as_mut_ptr(), 0x27);
        let cls = if n > 0 {
            String::from_utf8_lossy(&cls_buf[..(n as usize).min(cls_buf.len())]).into_owned()
        } else {
            String::new()
        };
        let wndproc = window::GetClassLongPtrA(msg.hwnd as HWND, GCLP_WNDPROC);
        let desc = truncate_bytes(
            &format!(
                "-Dispatch ({cls}) ms={elapsed} > {}, hwnd={:#x}, wndproc={:#x}, msg=0x{:x}({:x}), w={:#x}, l={:#x}",
                cfg.max_dispatch_time,
                msg.hwnd,
                wndproc,
                msg.message,
                msg.message,
                msg.wparam,
                msg.lparam
            ),
            0xfe,
        );
        record_stopwatch(SWID_DISPATCH, &desc, SWTYPE_STOP, 0x402, now, 0);
    }
    now
}

/// `SHLWAPI` ordinal `#253` (`StopWatchExA`, ordinal-only).
///
/// Verified against XP SP3 (`0x43a65`) and WS2003 SP2 (`0x35a71`).
pub(super) unsafe extern "win64" fn StopWatchExA(
    dw_id: u32,
    psz_desc: LPCSTR,
    dw_type: u32,
    dw_flags: u32,
    dw_count: u32,
    dw_thread_id: u32,
) -> u32 {
    let desc = if psz_desc.is_null() {
        String::new()
    } else {
        match guest::ansi(psz_desc, MAX_STR_SCAN) {
            Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
            Err(code) => return code,
        }
    };
    record_stopwatch(dw_id, &desc, dw_type, dw_flags, dw_count, dw_thread_id)
}

/// `SHLWAPI` ordinal `#254` (`StopWatchExW`, ordinal-only).
///
/// Verified against XP SP3 (`0x43a75`) and WS2003 SP2 (`0x35a81`).
pub(super) unsafe extern "win64" fn StopWatchExW(
    dw_id: u32,
    psz_desc: LPCWSTR,
    dw_type: u32,
    dw_flags: u32,
    dw_count: u32,
    dw_thread_id: u32,
) -> u32 {
    if psz_desc.is_null() {
        return err::ERROR_NOT_ENOUGH_MEMORY;
    }
    let Ok(mut wide) = guest::wide(psz_desc, 256) else {
        return err::ERROR_NOT_ENOUGH_MEMORY;
    };
    wide.push(0);
    let mut ansi = [0u8; 256];
    let n = string::WideCharToMultiByte(
        0,
        0,
        wide.as_ptr(),
        -1,
        ansi.as_mut_ptr(),
        ansi.len() as i32,
        null(),
        null_mut(),
    );
    if n <= 0 {
        return err::ERROR_NOT_ENOUGH_MEMORY;
    }
    let end = (n as usize).min(ansi.len()).saturating_sub(1);
    let desc = String::from_utf8_lossy(&ansi[..end]);
    record_stopwatch(dw_id, &desc, dw_type, dw_flags, dw_count, dw_thread_id)
}

#[repr(C)]
#[allow(dead_code)]
struct TraceGuidReg {
    guid: *const u8,
    handle: u64,
}

static ETW_LOGGER_HANDLE: AtomicU64 = AtomicU64::new(0);
static ETW_REG_HANDLE: AtomicU64 = AtomicU64::new(0);
static ETW_REG_LOCK: Mutex<()> = Mutex::new(());

/// Retail `_ulEtwBrowserControlCallback@16` (XP RVA `0x4284c`).
unsafe extern "win64" fn etw_browser_control_callback(
    request: u32,
    _ctx: *mut c_void,
    buf_len: *mut u32,
    buffer: *const u8,
) -> u32 {
    let status = match request {
        WMI_ENABLE_EVENTS => {
            let logger = GetTraceLoggerHandle(buffer);
            if logger != u64::MAX {
                ETW_LOGGER_HANDLE.store(logger, Ordering::Release);
            }
            err::ERROR_SUCCESS
        }
        WMI_DISABLE_EVENTS => {
            ETW_LOGGER_HANDLE.store(0, Ordering::Release);
            err::ERROR_SUCCESS
        }
        _ => err::ERROR_INVALID_PARAMETER,
    };
    if !buf_len.is_null() {
        buf_len.write_unaligned(0);
    }
    status
}

unsafe fn ensure_browser_etw_registered() {
    if ETW_REG_HANDLE.load(Ordering::Acquire) != 0 {
        return;
    }
    let _guard = ETW_REG_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    if ETW_REG_HANDLE.load(Ordering::Acquire) != 0 {
        return;
    }
    let cb = etw_browser_control_callback as *const ();
    crate::register_native_va(cb as u64, cb as usize);
    let mut reg_entry = TraceGuidReg {
        guid: C_BROWSER_TRACE_GUID.as_ptr(),
        handle: 0,
    };
    let mut reg_handle = 0u64;
    // Note: classic_register_host may synchronously invoke etw_browser_control_callback
    // if a controller already enabled c_BrowserControlGuid; that callback only touches
    // AtomicU64 ETW_LOGGER_HANDLE and never acquires ETW_REG_LOCK.
    let rc = classic_register_host(
        etw_browser_control_callback,
        null_mut(),
        C_BROWSER_CONTROL_GUID.as_ptr(),
        1,
        (&mut reg_entry as *mut TraceGuidReg).cast(),
        null(),
        null(),
        &mut reg_handle,
    );
    if rc == err::ERROR_SUCCESS && reg_handle != 0 {
        ETW_REG_HANDLE.store(reg_handle, Ordering::Release);
    }
}

/// `SHLWAPI` ordinal `#255` (`EventTraceHandler`, ordinal-only).
///
/// Verified against XP SP3 (`0x42e03`) and WS2003 SP2 (`0x34de7`).
pub(super) unsafe extern "win64" fn EventTraceHandler(dw_event: u32, pwsz_data: LPCWSTR) {
    let payload_wide = if pwsz_data.is_null() {
        None
    } else {
        match guest::wide(pwsz_data, 32768) {
            Ok(mut units) => {
                units.push(0);
                Some(units)
            }
            Err(code) => {
                teb::set_last_error(code);
                return;
            }
        }
    };

    let cfg = read_perf_config();
    if (cfg.mode & SPMODE_EVENTTRACE) == 0 || (cfg.event_trace & 1) == 0 {
        return;
    }

    ensure_browser_etw_registered();
    let event_type = dw_event as u8;
    let logger = ETW_LOGGER_HANDLE.load(Ordering::Acquire);
    if logger != 0 {
        // 48-byte EVENT_TRACE_HEADER + 16-byte MOF_FIELD = 64 bytes (0x40),
        // identical in size and field offsets to XP SP3 0x42e3a..0x42e8d.
        let mut record = [0u8; 64];
        record[0..2].copy_from_slice(&64u16.to_le_bytes());
        record[4] = event_type;
        record[24..40].copy_from_slice(&C_BROWSER_TRACE_GUID);
        record[44..48]
            .copy_from_slice(&(WNODE_FLAG_TRACED_GUID | WNODE_FLAG_USE_MOF_PTR).to_le_bytes());
        if let Some(ref units) = payload_wide {
            let byte_len = (units.len() * 2) as u32;
            record[48..56].copy_from_slice(&(units.as_ptr() as u64).to_le_bytes());
            record[56..60].copy_from_slice(&byte_len.to_le_bytes());
        }
        TraceEvent(logger, record.as_ptr());
    }

    if event_type == ETW_EVENT_BROWSER_STOP && (cfg.mode & SPMODE_EVENT) != 0 {
        signal_stopwatch_event();
    }
}

// ============================================================================
// HtmlHelp dynamic control delegation (#396, #398, #414, #415)
// ============================================================================

trait HtmlHelpLoader {
    unsafe fn invoke(
        &self,
        dll_path: &str,
        ordinal: u16,
        hwnd: HWND,
        file: usize,
        command: u32,
        data: usize,
    ) -> Option<HWND>;
}

struct GuestHtmlHelpLoader;

impl HtmlHelpLoader for GuestHtmlHelpLoader {
    unsafe fn invoke(
        &self,
        dll_path: &str,
        ordinal: u16,
        hwnd: HWND,
        file: usize,
        command: u32,
        data: usize,
    ) -> Option<HWND> {
        let loader = crate::try_loader()?;
        let hmod: HMODULE = module::load_library(dll_path, 0);
        if hmod.is_null() {
            return None;
        }
        struct LibGuard(HMODULE);
        impl Drop for LibGuard {
            fn drop(&mut self) {
                unsafe {
                    module::FreeLibrary(self.0);
                }
            }
        }
        let _lib = LibGuard(hmod);
        let entry = loader.get_proc_address(hmod as usize, crate::ProcName::Ordinal(ordinal))?;
        if entry == 0
            || !loader.is_guest_pe_code(entry)
            || loader.module_from_address(entry) != Some(hmod as usize)
        {
            return None;
        }
        let res = crate::call_guest8(
            entry,
            hwnd as u64,
            file as u64,
            command as u64,
            data as u64,
            0,
            0,
            0,
            0,
        );
        Some(res as usize as HWND)
    }
}

/// Queries `HKCR\CLSID\{ADB880A6-D8FF-11CF-9377-00AA003B7A11}\InprocServer32`
/// default value, matching XP SP3 `0x685b6` and Vista SP2 `0x4f138`.
unsafe fn query_hhctrl_path() -> Option<String> {
    let mut hkey: HANDLE = null_mut();
    if advapi32::RegOpenKeyExA(
        HKEY_CLASSES_ROOT,
        HHCTRL_INPROC_KEY.as_ptr(),
        0,
        KEY_READ,
        &mut hkey,
    ) != err::ERROR_SUCCESS
        || hkey.is_null()
    {
        return None;
    }
    let mut ty = 0u32;
    let mut buf = [0u8; 520];
    let mut len = (buf.len() - 1) as u32;
    let rc = advapi32::RegQueryValueExA(
        hkey,
        b"\0".as_ptr(),
        null_mut(),
        &mut ty,
        buf.as_mut_ptr(),
        &mut len,
    );
    advapi32::RegCloseKey(hkey);
    if rc != err::ERROR_SUCCESS || (ty != REG_SZ && ty != REG_EXPAND_SZ) || len == 0 {
        return None;
    }
    let slice = &buf[..(len as usize).min(buf.len())];
    let nul = slice.iter().position(|&b| b == 0).unwrap_or(slice.len());
    if nul == 0 {
        return None;
    }
    if ty == REG_EXPAND_SZ {
        let mut src = Vec::with_capacity(nul + 1);
        src.extend_from_slice(&slice[..nul]);
        src.push(0);
        let mut exp = [0u8; 520];
        let n =
            process::ExpandEnvironmentStringsA(src.as_ptr(), exp.as_mut_ptr(), exp.len() as u32);
        if n > 1 && (n as usize) <= exp.len() {
            let exp_nul = exp[..n as usize]
                .iter()
                .position(|&b| b == 0)
                .unwrap_or((n as usize).saturating_sub(1));
            if exp_nul > 0 {
                return Some(String::from_utf8_lossy(&exp[..exp_nul]).into_owned());
            }
        }
    }
    Some(String::from_utf8_lossy(&slice[..nul]).into_owned())
}

unsafe fn dispatch_html_help<L: HtmlHelpLoader + ?Sized>(
    loader: &L,
    hwnd_caller: HWND,
    psz_file: usize,
    u_command: u32,
    dw_data: usize,
    wide: bool,
) -> HWND {
    if psz_file != 0 {
        let check = if wide {
            guest::wide(psz_file as LPCWSTR, MAX_STR_SCAN).map(|_| ())
        } else {
            guest::ansi(psz_file as LPCSTR, MAX_STR_SCAN).map(|_| ())
        };
        if let Err(code) = check {
            teb::set_last_error(code);
            return null_mut();
        }
    }

    let ordinal = if wide {
        ORD_HTML_HELP_W
    } else {
        ORD_HTML_HELP_A
    };
    if let Some(reg_path) = query_hhctrl_path() {
        if let Some(hwnd) = loader.invoke(
            &reg_path,
            ordinal,
            hwnd_caller,
            psz_file,
            u_command,
            dw_data,
        ) {
            return hwnd;
        }
    }
    loader
        .invoke(
            HHCTRL_FALLBACK_DLL,
            ordinal,
            hwnd_caller,
            psz_file,
            u_command,
            dw_data,
        )
        .unwrap_or(null_mut())
}

/// `SHLWAPI` ordinal `#396` (`MLHtmlHelpA`, ordinal-only).
///
/// Verified against XP SP3 (`0x5ad29`), WS2003 SP2 (`0x42107`), and Vista SP2 (`0x4137d`).
pub(super) unsafe extern "win64" fn MLHtmlHelpA(
    hwnd_caller: HWND,
    psz_file: LPCSTR,
    u_command: u32,
    dw_data: usize,
    _dw_cross_code_page: u32,
) -> HWND {
    dispatch_html_help(
        &GuestHtmlHelpLoader,
        hwnd_caller,
        psz_file as usize,
        u_command,
        dw_data,
        false,
    )
}

/// `SHLWAPI` ordinal `#398` (`MLHtmlHelpW`, ordinal-only).
///
/// Verified against XP SP3 (`0x5adf3`), WS2003 SP2 (`0x4203d`), and Vista SP2 (`0x4139c`).
pub(super) unsafe extern "win64" fn MLHtmlHelpW(
    hwnd_caller: HWND,
    psz_file: LPCWSTR,
    u_command: u32,
    dw_data: usize,
    _dw_cross_code_page: u32,
) -> HWND {
    dispatch_html_help(
        &GuestHtmlHelpLoader,
        hwnd_caller,
        psz_file as usize,
        u_command,
        dw_data,
        true,
    )
}

/// `SHLWAPI` ordinal `#414` (`SHHtmlHelpOnDemandW`, ordinal-only).
///
/// Verified against XP SP3 (`0x58d2b`), WS2003 SP2 (`0x3fb3b`), and Vista SP2 (`0x413bb`).
pub(super) unsafe extern "win64" fn SHHtmlHelpOnDemandW(
    hwnd: HWND,
    psz_file: LPCWSTR,
    u_command: u32,
    dw_data: usize,
    _dw_cross_code_page: u32,
    _b_use_ml: BOOL,
) -> HWND {
    dispatch_html_help(
        &GuestHtmlHelpLoader,
        hwnd,
        psz_file as usize,
        u_command,
        dw_data,
        true,
    )
}

/// `SHLWAPI` ordinal `#415` (`SHHtmlHelpOnDemandA`, ordinal-only).
///
/// Verified against XP SP3 (`0x58d79`), WS2003 SP2 (`0x3fb89`), and Vista SP2 (`0x413da`).
pub(super) unsafe extern "win64" fn SHHtmlHelpOnDemandA(
    hwnd: HWND,
    psz_file: LPCSTR,
    u_command: u32,
    dw_data: usize,
    _dw_cross_code_page: u32,
    _b_use_ml: BOOL,
) -> HWND {
    dispatch_html_help(
        &GuestHtmlHelpLoader,
        hwnd,
        psz_file as usize,
        u_command,
        dw_data,
        false,
    )
}

// ============================================================================
// Graphics file transcoding (#488 SHConvertGraphicsFile)
// ============================================================================

#[inline]
fn hr_from_win32(code: u32) -> HRESULT {
    if code == 0 {
        S_OK
    } else if (code as i32) < 0 {
        code as i32
    } else {
        (0x8007_0000u32 | (code & 0xffff)) as i32
    }
}

fn map_gp_status(status: u32) -> HRESULT {
    match status {
        0 => S_OK,
        2 => E_INVALIDARG,       // InvalidParameter
        3 => E_OUTOFMEMORY,      // OutOfMemory
        10 => HR_FILE_NOT_FOUND, // FileNotFound
        12 => HR_ACCESS_DENIED,  // AccessDenied
        _ => E_FAIL,
    }
}

fn encoder_clsid_for_path(path_units: &[u16]) -> Option<[u8; 16]> {
    let text = String::from_utf16_lossy(path_units);
    let leaf = text.rsplit(['\\', '/']).next()?;
    let dot = leaf.rfind('.')?;
    let ext = &leaf[dot + 1..];
    if ext.eq_ignore_ascii_case("bmp")
        || ext.eq_ignore_ascii_case("dib")
        || ext.eq_ignore_ascii_case("rle")
    {
        Some(CLSID_BMP_CODEC)
    } else if ext.eq_ignore_ascii_case("jpg")
        || ext.eq_ignore_ascii_case("jpeg")
        || ext.eq_ignore_ascii_case("jpe")
        || ext.eq_ignore_ascii_case("jfif")
    {
        Some(CLSID_JPEG_CODEC)
    } else if ext.eq_ignore_ascii_case("gif") {
        Some(CLSID_GIF_CODEC)
    } else if ext.eq_ignore_ascii_case("tif") || ext.eq_ignore_ascii_case("tiff") {
        Some(CLSID_TIFF_CODEC)
    } else if ext.eq_ignore_ascii_case("png") {
        Some(CLSID_PNG_CODEC)
    } else {
        None
    }
}

struct ComReleaseGuard(*mut c_void);
impl Drop for ComReleaseGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                if let Ok(release) = method(self.0, 2) {
                    crate::call_guest8(release, self.0 as u64, 0, 0, 0, 0, 0, 0, 0);
                }
            }
        }
    }
}

struct CoUninitGuard(bool);
impl Drop for CoUninitGuard {
    fn drop(&mut self) {
        if self.0 {
            unsafe {
                ole32::CoUninitialize();
            }
        }
    }
}

struct GdipTokenGuard(usize);
impl Drop for GdipTokenGuard {
    fn drop(&mut self) {
        if self.0 != 0 {
            unsafe {
                gdiplus::GdiplusShutdown(self.0);
            }
        }
    }
}

/// Retail COM pipeline via `IShellImageDataFactory` when a guest registers
/// `CLSID_ShellImageDataFactory`:
/// 1. `IShellImageDataFactory::GetDataFormatFromPath` (vtable slot 6)
/// 2. `IShellImageDataFactory::CreateImageFromFile`   (vtable slot 4)
/// 3. `IShellImageData::Decode(0, 0, 0)`              (vtable slot 3)
/// 4. `IShellImageData::QueryInterface(IID_IPersistFile)`
/// 5. `IPersistFile::Save(pszTo, TRUE)`               (vtable slot 6)
unsafe fn convert_via_com_factory(factory: *mut c_void, from_z: &[u16], to_z: &[u16]) -> HRESULT {
    let get_fmt = match method(factory, 6) {
        Ok(f) => f,
        Err(hr) => return hr,
    };
    let mut fmt_guid = [0u8; 16];
    let hr = crate::call_guest8(
        get_fmt,
        factory as u64,
        to_z.as_ptr() as u64,
        fmt_guid.as_mut_ptr() as u64,
        0,
        0,
        0,
        0,
        0,
    ) as HRESULT;
    if hr < 0 {
        return hr;
    }

    let create_from_file = match method(factory, 4) {
        Ok(f) => f,
        Err(hr) => return hr,
    };
    let mut img: *mut c_void = null_mut();
    let hr = crate::call_guest8(
        create_from_file,
        factory as u64,
        from_z.as_ptr() as u64,
        (&mut img as *mut *mut c_void) as u64,
        0,
        0,
        0,
        0,
        0,
    ) as HRESULT;
    if hr < 0 {
        return hr;
    }
    if img.is_null() {
        return E_FAIL;
    }
    let _img_guard = ComReleaseGuard(img);

    let decode = match method(img, 3) {
        Ok(f) => f,
        Err(hr) => return hr,
    };
    let hr = crate::call_guest8(decode, img as u64, 0, 0, 0, 0, 0, 0, 0) as HRESULT;
    if hr < 0 {
        return hr;
    }

    let mut persist: *mut c_void = null_mut();
    let qi = match method(img, 0) {
        Ok(f) => f,
        Err(hr) => return hr,
    };
    let hr = crate::call_guest8(
        qi,
        img as u64,
        &IID_IPERSIST_FILE as *const Guid as u64,
        (&raw mut persist) as u64,
        0,
        0,
        0,
        0,
        0,
    ) as HRESULT;
    if hr < 0 {
        return hr;
    }
    if persist.is_null() {
        return E_FAIL;
    }
    let _persist_guard = ComReleaseGuard(persist);

    let save = match method(persist, 6) {
        Ok(f) => f,
        Err(hr) => return hr,
    };
    crate::call_guest8(
        save,
        persist as u64,
        to_z.as_ptr() as u64,
        TRUE as u64,
        0,
        0,
        0,
        0,
        0,
    ) as HRESULT
}

// Reserve an exclusive sibling and publish by same-directory rename. Never
// unlink a different file substituted by a reentrant guest image encoder.
unsafe fn save_staged(to: &[u16], replace: bool, save: impl FnOnce(&[u16]) -> HRESULT) -> HRESULT {
    use std::os::unix::fs::MetadataExt;
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let Ok(name) = String::from_utf16(to) else {
        return E_INVALIDARG;
    };
    let dest = crate::path::absolute(&name);
    let Some((dir, leaf)) = dest.rsplit_once('\\') else {
        return E_INVALIDARG;
    };
    let Some((_, ext)) = leaf.rsplit_once('.') else {
        return E_FAIL;
    };
    if ext.is_empty() || ext.contains([':', '/']) {
        return E_INVALIDARG;
    }
    let host = match file::host_path(&dest) {
        Ok(p) => p,
        Err(err) => return hr_from_win32(err),
    };
    if crate::path::is_protected_host_write(&host)
        || crate::path::is_host_private_keystore_path(&host)
    {
        return HR_ACCESS_DENIED;
    }
    for _ in 0..16 {
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let temp = format!(r"{dir}\~shgfx-{}-{n}.{ext}", std::process::id());
        if temp.eq_ignore_ascii_case(&dest) {
            continue;
        }
        let Ok(stage) = file::host_path(&temp) else {
            return E_FAIL;
        };
        if stage.parent() != host.parent()
            || stage == host
            || crate::path::is_protected_host_write(&stage)
        {
            return HR_ACCESS_DENIED;
        }
        let owner = match std::fs::File::create_new(&stage) {
            Ok(file) => file,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => return HR_ACCESS_DENIED,
            Err(_) => return E_FAIL,
        };
        let owned = || {
            let (Ok(a), Ok(b)) = (owner.metadata(), stage.symlink_metadata()) else {
                return false;
            };
            b.is_file() && (a.dev(), a.ino()) == (b.dev(), b.ino())
        };
        let hr = save(&crate::strings::to_wide_z(&temp));
        if !owned() {
            return E_FAIL;
        }
        let failure = if hr < 0 {
            hr
        } else if !owner
            .metadata()
            .is_ok_and(|m| m.len() != 0 && m.nlink() == 1)
            || file::host_path(&temp).as_ref() != Ok(&stage)
            || file::host_path(&dest).as_ref() != Ok(&host)
        {
            E_FAIL
        } else if file::move_file(&temp, &dest, u32::from(replace)) != FALSE {
            return hr;
        } else {
            hr_from_win32(teb::last_error())
        };
        if owned() {
            let _ = std::fs::remove_file(&stage);
        }
        return failure;
    }
    HR_ALREADY_EXISTS
}

/// `SHLWAPI` ordinal `#488` (`SHConvertGraphicsFile`, ordinal-only).
///
/// Verified against XP SP3 (`0x58f26`), WS2003 SP2 (`0x3fd04`), and Vista SP2 (`0x41e9c`).
pub(super) unsafe extern "win64" fn SHConvertGraphicsFile(
    psz_from: LPCWSTR,
    psz_to: LPCWSTR,
    dw_flags: u32,
) -> HRESULT {
    if psz_from.is_null() || psz_to.is_null() {
        return E_INVALIDARG;
    }
    let from_units = match guest::wide(psz_from, 32768) {
        Ok(u) if !u.is_empty() => u,
        Ok(_) => return E_INVALIDARG,
        Err(code) => return hr_from_win32(code),
    };
    let to_units = match guest::wide(psz_to, 32768) {
        Ok(u) if !u.is_empty() => u,
        Ok(_) => return E_INVALIDARG,
        Err(code) => return hr_from_win32(code),
    };

    let mut from_z = from_units;
    from_z.push(0);
    let mut to_z = to_units.clone();
    to_z.push(0);

    let co_hr = ole32::CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED);
    let _co_guard = CoUninitGuard(co_hr >= 0);

    let replace = dw_flags & 1 != 0;
    if !replace && shell32::PathFileExistsW(to_z.as_ptr()) != FALSE {
        return HR_ALREADY_EXISTS;
    }

    // Honor any guest-registered CLSID_ShellImageDataFactory COM server first.
    let mut factory: *mut c_void = null_mut();
    let clsid_bytes = CLSID_SHELL_IMAGE_DATA_FACTORY.to_bytes();
    let iid_bytes = IID_ISHELL_IMAGE_DATA_FACTORY.to_bytes();
    let cci_hr = ole32::CoCreateInstance(
        clsid_bytes.as_ptr(),
        null_mut(),
        CLSCTX_INPROC_SERVER,
        iid_bytes.as_ptr(),
        &mut factory,
    );
    if cci_hr >= 0 && !factory.is_null() {
        let _factory = ComReleaseGuard(factory);
        if replace {
            return save_staged(&to_units, true, |stage| {
                convert_via_com_factory(factory, &from_z, stage)
            });
        }
        return convert_via_com_factory(factory, &from_z, &to_z);
    }
    if cci_hr != REGDB_E_CLASSNOTREG {
        return if cci_hr < 0 { cci_hr } else { E_FAIL };
    }

    // Built-in GDI+ image conversion matching CShellImageDataFactory semantics.
    let Some(encoder_clsid) = encoder_clsid_for_path(&to_units) else {
        return E_FAIL;
    };

    let mut startup_input = [0u8; 24];
    startup_input[0..4].copy_from_slice(&1u32.to_le_bytes());
    let mut token = 0usize;
    let st = gdiplus::GdiplusStartup(&mut token, startup_input.as_ptr().cast(), null_mut());
    if st != 0 {
        return map_gp_status(st);
    }
    let _gdip_guard = GdipTokenGuard(token);

    let mut image: *mut c_void = null_mut();
    let st = gdiplus::GdipLoadImageFromFile(from_z.as_ptr(), &mut image);
    if st != 0 || image.is_null() {
        return map_gp_status(if st != 0 { st } else { 1 });
    }
    let result = save_staged(&to_units, replace, |stage| {
        map_gp_status(gdiplus::GdipSaveImageToFile(
            image,
            stage.as_ptr(),
            &encoder_clsid,
            null(),
        ))
    });
    gdiplus::GdipDisposeImage(image);
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advapi32::{
        CloseTrace, EnableTraceEx2, OpenTraceA, ProcessTrace, StartTraceA, StopTraceA,
    };
    use crate::strings::to_wide_z;
    use crate::user32::{class, defproc, window as uwin, ws};
    use std::sync::atomic::AtomicU32;

    static TEST_SERIAL: Mutex<()> = Mutex::new(());

    const KEY_ALL_ACCESS: u32 = 0x000f_003f;
    const WAIT_OBJECT_0: u32 = 0;
    const WAIT_TIMEOUT: u32 = 0x0000_0102;

    struct RegCleanup {
        root: HANDLE,
        subkey: Vec<u8>,
    }
    impl Drop for RegCleanup {
        fn drop(&mut self) {
            unsafe {
                advapi32::RegDeleteTreeA(self.root, self.subkey.as_ptr());
            }
        }
    }

    unsafe fn set_perf_dwords(pairs: &[(&[u8], u32)]) -> RegCleanup {
        let _ = advapi32::RegDeleteTreeA(HKEY_LOCAL_MACHINE, PERF_REG_KEY.as_ptr());
        let mut hkey: HANDLE = null_mut();
        assert_eq!(
            advapi32::RegCreateKeyExA(
                HKEY_LOCAL_MACHINE,
                PERF_REG_KEY.as_ptr(),
                0,
                null_mut(),
                0,
                KEY_ALL_ACCESS,
                null_mut(),
                &mut hkey,
                null_mut(),
            ),
            err::ERROR_SUCCESS
        );
        for &(name, val) in pairs {
            assert_eq!(
                advapi32::RegSetValueExA(
                    hkey,
                    name.as_ptr(),
                    0,
                    REG_DWORD,
                    (&val as *const u32).cast(),
                    4,
                ),
                err::ERROR_SUCCESS
            );
        }
        advapi32::RegCloseKey(hkey);
        RegCleanup {
            root: HKEY_LOCAL_MACHINE,
            subkey: PERF_REG_KEY.to_vec(),
        }
    }

    fn build_2x2_bmp() -> Vec<u8> {
        let mut bmp = vec![0u8; 54 + 16];
        bmp[0] = b'B';
        bmp[1] = b'M';
        let len = bmp.len() as u32;
        bmp[2..6].copy_from_slice(&len.to_le_bytes());
        bmp[10..14].copy_from_slice(&54u32.to_le_bytes());
        bmp[14..18].copy_from_slice(&40u32.to_le_bytes());
        bmp[18..22].copy_from_slice(&2i32.to_le_bytes());
        bmp[22..26].copy_from_slice(&2i32.to_le_bytes());
        bmp[26..28].copy_from_slice(&1u16.to_le_bytes());
        bmp[28..30].copy_from_slice(&24u16.to_le_bytes());
        bmp[34..38].copy_from_slice(&16u32.to_le_bytes());
        // Row 0 (bottom): red, green; Row 1 (top): blue, white (BGR + 2 pad bytes/row).
        bmp[54..60].copy_from_slice(&[0x00, 0x00, 0xff, 0x00, 0xff, 0x00]);
        bmp[62..68].copy_from_slice(&[0xff, 0x00, 0x00, 0xff, 0xff, 0xff]);
        bmp
    }

    #[test]
    fn ord102_exports_stay_ordinal_only() {
        let expected: &[(u16, &str, *const ())] = &[
            (246, "StopWatch_CheckMsg", StopWatch_CheckMsg as *const ()),
            (
                248,
                "StopWatch_MarkSameFrameStart",
                StopWatch_MarkSameFrameStart as *const (),
            ),
            (
                251,
                "StopWatch_DispatchTime",
                StopWatch_DispatchTime as *const (),
            ),
            (253, "StopWatchExA", StopWatchExA as *const ()),
            (254, "StopWatchExW", StopWatchExW as *const ()),
            (255, "EventTraceHandler", EventTraceHandler as *const ()),
            (396, "MLHtmlHelpA", MLHtmlHelpA as *const ()),
            (398, "MLHtmlHelpW", MLHtmlHelpW as *const ()),
            (414, "SHHtmlHelpOnDemandW", SHHtmlHelpOnDemandW as *const ()),
            (415, "SHHtmlHelpOnDemandA", SHHtmlHelpOnDemandA as *const ()),
            (482, "SHMessageBoxHelpA", SHMessageBoxHelpA as *const ()),
            (483, "SHMessageBoxHelpW", SHMessageBoxHelpW as *const ()),
            (
                488,
                "SHConvertGraphicsFile",
                SHConvertGraphicsFile as *const (),
            ),
        ];
        for &(ord, hidden, ptr) in expected {
            assert_eq!(crate::lookup_ordinal("shlwapi.dll", ord), Some(ptr));
            assert!(crate::lookup("shlwapi.dll", hidden).is_none());
            assert!(crate::lookup("shlwapi.dll", &format!("#{ord}")).is_none());
        }
    }

    #[test]
    fn stopwatch_ex_ring_flush_format_and_wide_validation() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let _ = advapi32::RegDeleteTreeA(HKEY_LOCAL_MACHINE, PERF_REG_KEY.as_ptr());
            // Disabled mode: StopWatchExW still validates WideCharToMultiByte like XP 0x43a75.
            assert_eq!(
                StopWatchExW(1, null(), 1, 1, 0, 0),
                err::ERROR_NOT_ENOUGH_MEMORY
            );
            assert_eq!(
                StopWatchExW(1, 1usize as LPCWSTR, 1, 1, 0, 0),
                err::ERROR_NOT_ENOUGH_MEMORY
            );
            let too_long_w = to_wide_z(&"x".repeat(300));
            assert_eq!(
                StopWatchExW(1, too_long_w.as_ptr(), 1, 1, 0, 0),
                err::ERROR_NOT_ENOUGH_MEMORY
            );
            let ok_w = to_wide_z("ok");
            assert_eq!(
                StopWatchExW(1, ok_w.as_ptr(), 1, 1, 0, 0),
                err::ERROR_SUCCESS
            );
            assert_eq!(StopWatchExA(1, null(), 1, 1, 0, 0), err::ERROR_SUCCESS);
            assert_eq!(
                StopWatchExA(1, 1usize as LPCSTR, 1, 1, 0, 0),
                err::ERROR_NOACCESS
            );

            // Enabled with Mode = SPMODE_SHELL | SPMODE_BROWSER | SPMODE_FLUSH, Nodes = 3 -> 2 usable slots.
            let _reg = set_perf_dwords(&[
                (b"Mode\0", SPMODE_SHELL | SPMODE_BROWSER | SPMODE_FLUSH),
                (b"Nodes\0", 3),
            ]);
            // Unaligned UTF-16 input.
            let mut raw_w = [0xeeu8; 16];
            let units = to_wide_z("ev0");
            std::ptr::copy_nonoverlapping(
                units.as_ptr().cast::<u8>(),
                raw_w.as_mut_ptr().add(1),
                8,
            );
            assert_eq!(
                StopWatchExW(
                    SWID_BROWSER_FRAME,
                    raw_w.as_ptr().add(1).cast(),
                    SWTYPE_START,
                    SPMODE_BROWSER | SPMODE_FORMAT,
                    123,
                    777
                ),
                err::ERROR_SUCCESS
            );
            // Filtered-out flags do not consume a node.
            assert_eq!(
                StopWatchExA(SWID_JAVA_APPLET, b"skip\0".as_ptr(), 1, SPMODE_JAVA, 0, 0),
                err::ERROR_SUCCESS
            );
            // Second node fills the 2 usable slots (Nodes - 1 == 2).
            assert_eq!(
                StopWatchExA(
                    SWID_SHELL_FRAME,
                    b"ev1\0".as_ptr(),
                    SWTYPE_START,
                    SPMODE_SHELL,
                    0,
                    0
                ),
                err::ERROR_SUCCESS
            );
            // Third node overflows -> ERROR_NOT_ENOUGH_MEMORY (8).
            assert_eq!(
                StopWatchExA(
                    SWID_SHELL_FRAME,
                    b"ev2\0".as_ptr(),
                    SWTYPE_START,
                    SPMODE_SHELL,
                    0,
                    0
                ),
                err::ERROR_NOT_ENOUGH_MEMORY
            );
            // Verify MakeStopWatchDesc formatted node 0.
            {
                let st = sw_state().lock().unwrap_or_else(|e| e.into_inner());
                assert_eq!(st.nodes.len(), 2);
                assert_eq!(st.nodes[0].desc, "Browser Frame Stop (ev0)");
                assert_eq!(st.nodes[0].tid, 777);
                assert_eq!(st.nodes[0].time, 123);
            }
            // Reconfigure with Nodes = 4 and verify SWTYPE_STOP + SPMODE_FLUSH clears the buffer.
            let _reg2 =
                set_perf_dwords(&[(b"Mode\0", SPMODE_SHELL | SPMODE_FLUSH), (b"Nodes\0", 4)]);
            assert_eq!(
                StopWatchExA(
                    SWID_SHELL_FRAME,
                    b"a\0".as_ptr(),
                    SWTYPE_START,
                    SPMODE_SHELL,
                    0,
                    0
                ),
                err::ERROR_SUCCESS
            );
            assert_eq!(
                StopWatchExA(
                    SWID_SHELL_FRAME,
                    b"b\0".as_ptr(),
                    SWTYPE_STOP,
                    SPMODE_SHELL,
                    0,
                    0
                ),
                err::ERROR_SUCCESS
            );
            assert!(sw_state()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .nodes
                .is_empty());
        }
    }

    #[test]
    fn stopwatch_check_msg_mark_same_frame_and_dispatch_time() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let cls_name = to_wide_z("Ord102StopWatchWnd");
            let wc = class::WNDCLASS {
                style: 0,
                wndproc: crate::user32::register_typed_host_wndproc(defproc::DefWindowProcW),
                cls_extra: 0,
                wnd_extra: 0,
                instance: 0,
                icon: 0,
                cursor: 0,
                background: 0,
                menu_name: 0,
                class_name: cls_name.as_ptr() as usize,
            };
            class::RegisterClassW(&wc);
            let hwnd = uwin::CreateWindowExW(
                0,
                cls_name.as_ptr(),
                to_wide_z("SW Title").as_ptr(),
                ws::POPUP,
                0,
                0,
                100,
                100,
                null_mut(),
                0,
                null_mut(),
                null_mut(),
            );
            assert!(!hwnd.is_null());

            // Disabled: no timer armed.
            let _ = advapi32::RegDeleteTreeA(HKEY_LOCAL_MACHINE, PERF_REG_KEY.as_ptr());
            StopWatch_MarkSameFrameStart(hwnd);
            assert_eq!(message::KillTimer(hwnd, ID_STOPWATCH_TIMER), FALSE);

            // Enabled SPMODE_SHELL: StopWatch_CheckMsg arms timer 0xabcd only on WM_KEYDOWN + VK_RETURN/VK_BACK.
            let _reg = set_perf_dwords(&[
                (b"Mode\0", SPMODE_SHELL | SPMODE_MSGTRACE),
                (b"Nodes\0", 4),
                (b"PaintInterval\0", 50),
                (b"MaxDispatchTime\0", 10),
                (b"TraceMsg\0", WM_KEYDOWN),
            ]);
            let mut msg = MSG {
                hwnd: hwnd as usize,
                message: WM_KEYDOWN,
                wparam: b'A' as usize,
                lparam: 0,
                time: time::GetTickCount().saturating_sub(25),
                ..Default::default()
            };
            StopWatch_CheckMsg(hwnd, &msg, b"Ignored\0".as_ptr());
            assert_eq!(message::KillTimer(hwnd, ID_STOPWATCH_TIMER), FALSE);

            // Unaligned MSG with VK_RETURN arms timer 0xabcd and logs "Shell Frame Same(Enter)".
            msg.wparam = VK_RETURN;
            let mut raw_msg = [0xabu8; size_of::<MSG>() + 2];
            std::ptr::copy_nonoverlapping(
                (&msg as *const MSG).cast::<u8>(),
                raw_msg.as_mut_ptr().add(1),
                size_of::<MSG>(),
            );
            StopWatch_CheckMsg(hwnd, raw_msg.as_ptr().add(1).cast(), b"(Enter)\0".as_ptr());
            assert_eq!(message::KillTimer(hwnd, ID_STOPWATCH_TIMER), TRUE);
            assert_eq!(
                sw_state()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .nodes
                    .len(),
                1
            );

            // StopWatch_MarkSameFrameStart also arms timer 0xabcd and records node.
            StopWatch_MarkSameFrameStart(hwnd);
            assert_eq!(message::KillTimer(hwnd, ID_STOPWATCH_TIMER), TRUE);

            // StopWatch_DispatchTime records +Dispatch and slow -Dispatch and returns monotonic perf time.
            let _reg2 = set_perf_dwords(&[
                (b"Mode\0", SPMODE_MSGTRACE | 0x0002),
                (b"Nodes\0", 3),
                (b"MaxDispatchTime\0", 5),
            ]);
            let t0 = StopWatch_DispatchTime(TRUE, raw_msg.as_ptr().add(1).cast(), 0);
            let t1 =
                StopWatch_DispatchTime(FALSE, raw_msg.as_ptr().add(1).cast(), t0.wrapping_sub(50));
            assert!(t1 >= t0);
            // Both slots used -> next matching StopWatchExA returns ERROR_NOT_ENOUGH_MEMORY.
            assert_eq!(
                StopWatchExA(SWID_DISPATCH, b"full\0".as_ptr(), 1, 0x402, 0, 0),
                err::ERROR_NOT_ENOUGH_MEMORY
            );
            // Invalid MSG pointer rejected cleanly without faulting.
            assert_eq!(StopWatch_DispatchTime(TRUE, 1usize as *const MSG, 0), 0);
            assert_eq!(teb::last_error(), err::ERROR_NOACCESS);

            uwin::DestroyWindow(hwnd);
            class::UnregisterClassW(cls_name.as_ptr(), null_mut());
        }
    }

    #[test]
    fn event_trace_handler_emits_classic_etw_and_signals_stop_event() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        #[derive(Debug)]
        struct Captured {
            guid: [u8; 16],
            opcode: u8,
            data: Vec<u8>,
        }
        unsafe extern "win64" fn on_event(ev: *const u8) {
            let out = ev.add(104).cast::<*mut Vec<Captured>>().read_unaligned();
            let ptr = ev.add(96).cast::<*const u8>().read_unaligned();
            let len = ev.add(86).cast::<u16>().read_unaligned() as usize;
            let data = if len == 0 || ptr.is_null() {
                Vec::new()
            } else {
                std::slice::from_raw_parts(ptr, len).to_vec()
            };
            (*out).push(Captured {
                guid: ev.add(24).cast::<[u8; 16]>().read_unaligned(),
                opcode: ev.add(45).read(),
                data,
            });
        }

        unsafe {
            let _reg = set_perf_dwords(&[
                (b"Mode\0", SPMODE_EVENTTRACE | SPMODE_EVENT),
                (b"EventTrace\0", 1),
            ]);

            // Create named stop event before triggering EventTraceHandler.
            let ev_name = format!("STOPWATCH_STOP_EVENT{:x}\0", process::GetCurrentProcessId());
            let stop_ev = threads::CreateEventA(null_mut(), TRUE, FALSE, ev_name.as_ptr());
            assert!(!stop_ev.is_null());

            // Start a guest classic ETW session and enable c_BrowserControlGuid.
            let sess_name = b"ord102-browser-etw\0";
            let mut props_buf = [0u8; 256];
            let props = props_buf.as_mut_ptr();
            props.cast::<u32>().write_unaligned(256);
            props
                .add(44)
                .cast::<u32>()
                .write_unaligned(WNODE_FLAG_TRACED_GUID);
            props.add(48).cast::<u32>().write_unaligned(4);
            props.add(64).cast::<u32>().write_unaligned(0x100);
            props.add(116).cast::<u32>().write_unaligned(120);
            let mut session = 0u64;
            assert_eq!(StartTraceA(&mut session, sess_name.as_ptr(), props), 0);
            assert_eq!(
                EnableTraceEx2(
                    session,
                    C_BROWSER_CONTROL_GUID.as_ptr(),
                    1,
                    0,
                    0,
                    0,
                    u32::MAX,
                    null(),
                ),
                0
            );

            let mut captured = Vec::<Captured>::new();
            let mut log_buf = [0u8; 448];
            let cb = on_event as *const () as usize;
            crate::register_native_va(cb as u64, cb);
            log_buf
                .as_mut_ptr()
                .add(8)
                .cast::<*const u8>()
                .write_unaligned(sess_name.as_ptr());
            log_buf
                .as_mut_ptr()
                .add(28)
                .cast::<u32>()
                .write_unaligned(0x1000_0100);
            log_buf
                .as_mut_ptr()
                .add(424)
                .cast::<usize>()
                .write_unaligned(cb);
            log_buf
                .as_mut_ptr()
                .add(440)
                .cast::<*mut Vec<Captured>>()
                .write_unaligned(&mut captured);
            let reader = OpenTraceA(log_buf.as_mut_ptr());
            assert_ne!(reader, u64::MAX);

            // Non-stop event (0x11) emits ETW payload and does NOT signal STOPWATCH_STOP_EVENT.
            let url = to_wide_z("https://example.test/");
            EventTraceHandler(0x11, url.as_ptr());
            assert_eq!(threads::WaitForSingleObject(stop_ev, 0), WAIT_TIMEOUT);

            // Stop event (0x12) with NULL data emits empty payload AND signals STOPWATCH_STOP_EVENT.
            EventTraceHandler(0x12, null());
            assert_eq!(threads::WaitForSingleObject(stop_ev, 0), WAIT_OBJECT_0);

            assert_eq!(StopTraceA(session, null(), props), 0);
            assert_eq!(ProcessTrace(&reader, 1, null(), null()), 0);
            assert_eq!(CloseTrace(reader), 0);
            threads::CloseHandle(stop_ev);
            let reg_h = ETW_REG_HANDLE.swap(0, Ordering::AcqRel);
            if reg_h != 0 {
                advapi32::classic_unregister(reg_h);
            }
            ETW_LOGGER_HANDLE.store(0, Ordering::Release);

            assert_eq!(captured.len(), 2);
            assert_eq!(captured[0].guid, C_BROWSER_TRACE_GUID);
            assert_eq!(captured[0].opcode, 0x11);
            let expected_bytes: Vec<u8> = url.iter().flat_map(|u| u.to_le_bytes()).collect();
            assert_eq!(captured[0].data, expected_bytes);
            assert_eq!(captured[1].guid, C_BROWSER_TRACE_GUID);
            assert_eq!(captured[1].opcode, 0x12);
            assert!(captured[1].data.is_empty());
        }
    }

    #[test]
    fn html_help_ordinals_resolve_inproc_server_and_dispatch_ordinals_14_and_15() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        struct MockLoader {
            calls: Mutex<Vec<(String, u16, usize, usize, u32, usize)>>,
            ret: HWND,
        }
        impl HtmlHelpLoader for MockLoader {
            unsafe fn invoke(
                &self,
                dll_path: &str,
                ordinal: u16,
                hwnd: HWND,
                file: usize,
                command: u32,
                data: usize,
            ) -> Option<HWND> {
                self.calls.lock().unwrap().push((
                    dll_path.to_owned(),
                    ordinal,
                    hwnd as usize,
                    file,
                    command,
                    data,
                ));
                if dll_path.eq_ignore_ascii_case(r"C:\Guest\mock_hhctrl.ocx") {
                    Some(self.ret)
                } else {
                    None
                }
            }
        }

        unsafe {
            // Absent InprocServer32 falls back to hhctrl.ocx and returns NULL cleanly.
            let _ = advapi32::RegDeleteTreeA(
                HKEY_CLASSES_ROOT,
                b"CLSID\\{ADB880A6-D8FF-11CF-9377-00AA003B7A11}\0".as_ptr(),
            );
            assert!(MLHtmlHelpA(null_mut(), b"a.chm\0".as_ptr(), 0, 0, 0).is_null());
            assert!(MLHtmlHelpW(null_mut(), to_wide_z("a.chm").as_ptr(), 0, 0, 0).is_null());
            assert!(
                SHHtmlHelpOnDemandW(null_mut(), to_wide_z("a.chm").as_ptr(), 0, 0, 0, TRUE)
                    .is_null()
            );
            assert!(SHHtmlHelpOnDemandA(null_mut(), b"a.chm\0".as_ptr(), 0, 0, 0, FALSE).is_null());

            // Register HKCR\CLSID\{ADB880A6-D8FF-11CF-9377-00AA003B7A11}\InprocServer32.
            let mut hkey: HANDLE = null_mut();
            assert_eq!(
                advapi32::RegCreateKeyExA(
                    HKEY_CLASSES_ROOT,
                    HHCTRL_INPROC_KEY.as_ptr(),
                    0,
                    null_mut(),
                    0,
                    KEY_ALL_ACCESS,
                    null_mut(),
                    &mut hkey,
                    null_mut(),
                ),
                err::ERROR_SUCCESS
            );
            let _cleanup = RegCleanup {
                root: HKEY_CLASSES_ROOT,
                subkey: b"CLSID\\{ADB880A6-D8FF-11CF-9377-00AA003B7A11}\0".to_vec(),
            };
            let mock_dll = b"C:\\Guest\\mock_hhctrl.ocx\0";
            assert_eq!(
                advapi32::RegSetValueExA(
                    hkey,
                    b"\0".as_ptr(),
                    0,
                    REG_SZ,
                    mock_dll.as_ptr(),
                    mock_dll.len() as u32,
                ),
                err::ERROR_SUCCESS
            );
            advapi32::RegCloseKey(hkey);

            let loader = MockLoader {
                calls: Mutex::new(Vec::new()),
                ret: 0x1020usize as HWND,
            };
            let file_a = b"help.chm\0";
            let file_w = to_wide_z("help.chm");
            let owner = 0x55usize as HWND;
            assert_eq!(
                dispatch_html_help(&loader, owner, file_a.as_ptr() as usize, 0x0f, 99, false),
                0x1020usize as HWND
            );
            assert_eq!(
                dispatch_html_help(&loader, owner, file_w.as_ptr() as usize, 0x00, 77, true),
                0x1020usize as HWND
            );
            // Invalid pointer is rejected before invoking loader.
            assert!(dispatch_html_help(&loader, owner, 1, 0, 0, false).is_null());
            assert_eq!(teb::last_error(), err::ERROR_NOACCESS);

            let calls = loader.calls.lock().unwrap();
            assert_eq!(calls.len(), 2);
            assert_eq!(calls[0].1, ORD_HTML_HELP_A);
            assert_eq!(calls[0].4, 0x0f);
            assert_eq!(calls[0].5, 99);
            assert_eq!(calls[1].1, ORD_HTML_HELP_W);
            assert_eq!(calls[1].4, 0x00);
            assert_eq!(calls[1].5, 77);
        }
    }

    #[test]
    fn convert_graphics_file_transcodes_and_honors_replace_flag_and_com_override() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("port-ord102-gfx-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let _mount = crate::path::tests::scoped_mount_for_test(r"Q:\Ord102Gfx", &dir);

        let src_host = dir.join("in.bmp");
        std::fs::write(&src_host, build_2x2_bmp()).unwrap();

        unsafe {
            let src_w = to_wide_z(r"Q:\Ord102Gfx\in.bmp");
            let png_w = to_wide_z(r"Q:\Ord102Gfx\out.png");
            let bmp2_w = to_wide_z(r"Q:\Ord102Gfx\roundtrip.bmp");
            let bad_ext_w = to_wide_z(r"Q:\Ord102Gfx\out.xyz");
            let missing_w = to_wide_z(r"Q:\Ord102Gfx\missing.bmp");

            // Negative argument & extension checks.
            assert_eq!(
                SHConvertGraphicsFile(null(), png_w.as_ptr(), 0),
                E_INVALIDARG
            );
            assert_eq!(
                SHConvertGraphicsFile(src_w.as_ptr(), null(), 0),
                E_INVALIDARG
            );
            assert_eq!(
                SHConvertGraphicsFile(src_w.as_ptr(), bad_ext_w.as_ptr(), 0),
                E_FAIL
            );
            assert_eq!(
                SHConvertGraphicsFile(missing_w.as_ptr(), png_w.as_ptr(), 0),
                HR_FILE_NOT_FOUND
            );

            // BMP -> PNG conversion with unaligned path pointers.
            let mut unaligned_src = vec![0x55u8; src_w.len() * 2 + 2];
            std::ptr::copy_nonoverlapping(
                src_w.as_ptr().cast::<u8>(),
                unaligned_src.as_mut_ptr().add(1),
                src_w.len() * 2,
            );
            assert_eq!(
                SHConvertGraphicsFile(unaligned_src.as_ptr().add(1).cast(), png_w.as_ptr(), 0),
                S_OK
            );
            let png_bytes = std::fs::read(dir.join("out.png")).unwrap();
            assert!(png_bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]));

            // Existing destination without flag 1 -> 0x800700b7 (ERROR_ALREADY_EXISTS).
            assert_eq!(
                SHConvertGraphicsFile(src_w.as_ptr(), png_w.as_ptr(), 0),
                HR_ALREADY_EXISTS
            );
            assert_eq!(
                SHConvertGraphicsFile(missing_w.as_ptr(), png_w.as_ptr(), 1),
                HR_FILE_NOT_FOUND
            );
            assert_eq!(
                save_staged(&png_w[..png_w.len() - 1], true, |_| E_FAIL),
                E_FAIL
            );
            assert_eq!(std::fs::read(dir.join("out.png")).unwrap(), png_bytes);
            assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2);
            assert_eq!(
                SHConvertGraphicsFile(src_w.as_ptr(), png_w.as_ptr(), 1),
                S_OK
            );

            // PNG -> BMP roundtrip.
            assert_eq!(
                SHConvertGraphicsFile(png_w.as_ptr(), bmp2_w.as_ptr(), 0),
                S_OK
            );
            let bmp2_bytes = std::fs::read(dir.join("roundtrip.bmp")).unwrap();
            assert!(bmp2_bytes.starts_with(b"BM"));

            // COM override via CoRegisterClassObject(CLSID_ShellImageDataFactory).
            static COM_STEPS: AtomicU32 = AtomicU32::new(0);
            #[repr(C)]
            struct MockImg {
                vtbl: *const usize,
            }
            #[repr(C)]
            struct MockFac {
                vtbl: *const usize,
                img: *mut c_void,
            }
            unsafe extern "win64" fn qi(
                this: *mut c_void,
                riid: *const Guid,
                out: *mut *mut c_void,
            ) -> HRESULT {
                if !riid.is_null() && riid.read_unaligned() == IID_IPERSIST_FILE {
                    COM_STEPS.fetch_or(0x08, Ordering::SeqCst);
                }
                out.write_unaligned(this);
                S_OK
            }
            unsafe extern "win64" fn addref(_this: *mut c_void) -> u32 {
                1
            }
            unsafe extern "win64" fn release(_this: *mut c_void) -> u32 {
                0
            }
            unsafe extern "win64" fn create_inst(
                this: *mut c_void,
                _outer: *mut c_void,
                _riid: *const Guid,
                out: *mut *mut c_void,
            ) -> HRESULT {
                out.write_unaligned(this);
                S_OK
            }
            unsafe extern "win64" fn decode(
                _this: *mut c_void,
                _f: u32,
                _cx: u32,
                _cy: u32,
            ) -> HRESULT {
                COM_STEPS.fetch_or(0x04, Ordering::SeqCst);
                S_OK
            }
            unsafe extern "win64" fn factory_create_img(
                this: *mut c_void,
                _p: LPCWSTR,
                out: *mut *mut c_void,
            ) -> HRESULT {
                COM_STEPS.fetch_or(0x02, Ordering::SeqCst);
                let fac = this as *const MockFac;
                out.write_unaligned((*fac).img);
                S_OK
            }
            unsafe extern "win64" fn get_fmt(
                _this: *mut c_void,
                _p: LPCWSTR,
                g: *mut u8,
            ) -> HRESULT {
                COM_STEPS.fetch_or(0x01, Ordering::SeqCst);
                std::ptr::write_bytes(g, 0xaa, 16);
                S_OK
            }
            unsafe extern "win64" fn save(_this: *mut c_void, _p: LPCWSTR, _rem: BOOL) -> HRESULT {
                COM_STEPS.fetch_or(0x10, Ordering::SeqCst);
                S_OK
            }
            for f in [
                qi as *const () as usize,
                addref as *const () as usize,
                release as *const () as usize,
                create_inst as *const () as usize,
                decode as *const () as usize,
                factory_create_img as *const () as usize,
                get_fmt as *const () as usize,
                save as *const () as usize,
            ] {
                crate::register_native_va(f as u64, f);
            }
            let img_vtbl: [usize; 7] = [
                qi as *const () as usize,
                addref as *const () as usize,
                release as *const () as usize,
                decode as *const () as usize,
                0,
                0,
                save as *const () as usize,
            ];
            let mut img_obj = MockImg {
                vtbl: img_vtbl.as_ptr(),
            };
            let fac_vtbl: [usize; 7] = [
                qi as *const () as usize,
                addref as *const () as usize,
                release as *const () as usize,
                create_inst as *const () as usize,
                factory_create_img as *const () as usize,
                0,
                get_fmt as *const () as usize,
            ];
            let mut fac_obj = MockFac {
                vtbl: fac_vtbl.as_ptr(),
                img: (&mut img_obj as *mut MockImg).cast(),
            };
            let mut cookie = 0u32;
            let clsid_bytes = CLSID_SHELL_IMAGE_DATA_FACTORY.to_bytes();
            assert_eq!(
                ole32::CoRegisterClassObject(
                    clsid_bytes.as_ptr(),
                    (&mut fac_obj as *mut MockFac).cast(),
                    CLSCTX_INPROC_SERVER,
                    1,
                    &mut cookie,
                ),
                S_OK
            );
            COM_STEPS.store(0, Ordering::SeqCst);
            let com_out = to_wide_z(r"Q:\Ord102Gfx\via_com.png");
            assert_eq!(
                SHConvertGraphicsFile(src_w.as_ptr(), com_out.as_ptr(), 0),
                S_OK
            );
            assert_eq!(COM_STEPS.load(Ordering::SeqCst), 0x1f);
            assert_eq!(ole32::CoRevokeClassObject(cookie), S_OK);
        }

        let _ = std::fs::remove_dir_all(&dir);
    }
}
