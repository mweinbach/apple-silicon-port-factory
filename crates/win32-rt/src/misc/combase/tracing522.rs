//! `combase!UpdateProcessTracing` and guest-local COM WPP tracing.
//!
//! # Retail PE + PDB evidence
//! Verified statically via `llvm-objdump -d` and MSF `S_PUB32` symbols against
//! retail x64 Win11 `combase.dll` `10.0.22621.317`
//! (SHA-256 `8114983b37d555c35466a528285ba610aa87bb336a3ac90f925e1a73c893f75e`)
//! and matching `combase.pdb`:
//! - `UpdateProcessTracing` (`?UpdateProcessTracing@@YAJKH@Z`, ord `85`,
//!   RVA `0x1c0fc0`): takes `(ULONG pid, BOOL enabled)` and tail-jumps to
//!   `CRpcResolver::ControlTracingForProcess` (`0x1beee4`), which invokes
//!   `rpcss` via `RPCRT4!NdrClientCall2`.
//! - `_ControlTracing` (RVA `0xfdd60`): target-process RPC callback that stores
//!   `edx` (`enabled`) into `gfEnableTracing` (`0x18033746c`) and returns `S_OK`.
//! - `DllMain` (`0x109442`..`0x10944d`): initializes `gfEnableTracing` from
//!   `IsCurrentBinaryEnabledForTracing` (`0x258608`), which reads
//!   `HKLM\Software\Microsoft\OLE\Tracing\ExecutablesToTrace` (`REG_MULTI_SZ`)
//!   and matches `"*"` or the current `GetModuleFileNameW(NULL, ..., 260)` path
//!   case-insensitively, then calls `InitializeTracing` (`0x5a6c0`) ->
//!   `WppInitUm` (`0x5a7cc`) to register classic ETW WPP control GUID
//!   `WPP_ThisDir_CTLGUID_OLE32` = `bda92ae8-9f11-4d49-ba1d-a4c2abca692e`
//!   (RVA `0x2e5ec8`, LE bytes `e8 2a a9 bd 11 9f 49 4d ba 1d a4 c2 ab ca 69 2e`)
//!   with `WppControlCallback` (`0x153090`).
//! - `_CoInitializeEx` (`0x924ed`..`0x92517` -> `0x185ecf`): on subsequent
//!   same-mode re-initialization (`cComInits != 1`, returning `S_FALSE`),
//!   double-gates on `gfEnableTracing != 0` and
//!   `(WPP_GLOBAL_Control->Flags[0] & 0x8) != 0` (bit 3 / value `8`), then calls
//!   `ComTraceMessageT<KKJ>` (`0x72920`) -> `ComTraceMessage` (`0xced40`) ->
//!   `ComTraceMessageWorker` (`0xa9030`, cold block `0x14b1fc`..`0x14b313`),
//!   formatting `"(%S):(%S):(%d) "` (`0x2ccec8`) with
//!   `file = "onecore\\com\\combase\\class\\compobj.cxx"` (`0x2c4490`),
//!   `func = "_CoInitializeEx"` (`0x2c0b98`), `line = 3702` (`0xe76`),
//!   plus `FormatTraceMessage` (`0xa9510`) expanding
//!   `L"Not the first call in thread. Flags:%d TLS->Flags %d %!HRESULT!"`
//!   (`0x2e8350`, `%!HRESULT!` -> `%#x` at `0x282990`), and dispatching level 3
//!   as message ID `0x0d` (`0x14b2d9`) to `WPP_SF_S` (`0x152ea4`).
//! - `WPP_SF_S` (RVA `0x152ea4`): calls `ntdll!EtwTraceMessage` with message
//!   GUID `WPP_84f1380310ea3d015412c78a33c6777b_Traceguids` =
//!   `84f13803-10ea-3d01-5412-c78a33c6777b` (RVA `0x2ccee8`, LE bytes
//!   `03 38 f1 84 ea 10 01 3d 54 12 c7 8a 33 c6 77 7b`), message ID `0x0d`, and
//!   the NUL-terminated UTF-16LE message string (`(wcslen + 1) * 2` bytes).
//!
//! # Scope and documented limitations
//! - Guest current PID only: `pid == 0` returns `E_INVALIDARG`; any other
//!   non-current PID returns `E_ACCESSDENIED`. No foreign PID control and no
//!   external `rpcss` RPC are performed.
//! - Retail `WPP_SF_S` passes `MessageFlags = 0x2b` (`TRACE_MESSAGE_SEQUENCE |
//!   TRACE_MESSAGE_GUID | TRACE_MESSAGE_TIMESTAMP | TRACE_MESSAGE_SYSTEMINFO`).
//!   Because the local real-time ETW backend (`advapi32::etw_classic`) rejects
//!   `TRACE_MESSAGE_SEQUENCE` (`0x01`) with `ERROR_INVALID_PARAMETER`, this
//!   emitter passes the supported `0x2a` mask (sequence numbering omitted).
//! - Kernel debugger check (`KUSER_SHARED_DATA.KdDebuggerEnabled`) is absent
//!   in user-mode guest execution; process-default tracing comes solely from
//!   the guest `HKLM\Software\Microsoft\OLE\Tracing\ExecutablesToTrace`
//!   `REG_MULTI_SZ` value.
//! - Only the `CoInitializeEx` re-init level 3 (`0x0d`) emission site is wired.
//!
//! # Lock ordering and lifetimes
//! - Only initialize the registry default if no explicit update won while
//!   the loader and registry were being queried.
//! - `WPP_REG_LOCK` serializes `WPP_REG_HANDLE` registration/unregistration via
//!   `classic_register_host` / `classic_unregister`. Because
//!   `classic_register_host` may synchronously invoke `wpp_control_callback` for
//!   a pre-enabled session, `wpp_control_callback` never acquires `WPP_REG_LOCK`.
//! - `WPP_CONTROL` is a leaf mutex holding `(logger, flags, level)` so updates
//!   from `wpp_control_callback` and snapshots from `trace_coinitialize_reinit`
//!   never observe torn fields and never call external code while locked.

use crate::advapi32::{
    classic_register_host, classic_unregister, registry_multi_string, GetTraceEnableFlags,
    GetTraceEnableLevel, GetTraceLoggerHandle, TraceMessageVa,
};
use crate::kernel32::process::GetCurrentProcessId;
use crate::types::{err, BOOL, E_INVALIDARG, HRESULT, S_OK};
use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicU64, AtomicU8, Ordering};
use std::sync::Mutex;

const E_ACCESSDENIED: HRESULT = 0x8007_0005u32 as HRESULT;

const WMI_ENABLE_EVENTS: u32 = 4;
const WMI_DISABLE_EVENTS: u32 = 5;

const WPP_FLAG_LEVEL3: u32 = 0x8;
const WPP_MSG_ID_LEVEL3: u16 = 0x0d;

// Retail WPP_SF_S (0x152ef5) uses 0x2b (GUID | TIMESTAMP | SYSTEMINFO | SEQUENCE).
// Omit TRACE_MESSAGE_SEQUENCE (0x01), which advapi32::etw_classic rejects with
// ERROR_INVALID_PARAMETER because local real-time sessions have no sequence mode.
const TRACE_MESSAGE_GUID: u32 = 0x02;
const TRACE_MESSAGE_TIMESTAMP: u32 = 0x08;
const TRACE_MESSAGE_SYSTEMINFO: u32 = 0x20;
const TRACE_MESSAGE_FLAGS: u32 =
    TRACE_MESSAGE_GUID | TRACE_MESSAGE_TIMESTAMP | TRACE_MESSAGE_SYSTEMINFO; // 0x2a

const MAX_PATH_WCHARS: usize = 260;
const MAX_TRACE_WCHARS: usize = 1024;

const TRACING_REG_SUBKEY: &str = r"Software\Microsoft\OLE\Tracing";
const TRACING_REG_VALUE: &str = "ExecutablesToTrace";

const STATE_UNINITIALIZED: u8 = 0;
const STATE_DISABLED: u8 = 1;
const STATE_ENABLED: u8 = 2;

// First three Windows GUID fields are stored little-endian.
const fn guid_le(id: u128) -> [u8; 16] {
    let b = id.to_be_bytes();
    [
        b[3], b[2], b[1], b[0], b[5], b[4], b[7], b[6], b[8], b[9], b[10], b[11], b[12], b[13],
        b[14], b[15],
    ]
}

// Retail combase.dll 22621.317 WPP_ThisDir_CTLGUID_OLE32 (RVA 0x2e5ec8).
static WPP_CONTROL_GUID: [u8; 16] = guid_le(0xbda92ae8_9f11_4d49_ba1d_a4c2abca692e);

// Retail combase.dll 22621.317 WPP_84f1380310ea3d015412c78a33c6777b_Traceguids (RVA 0x2ccee8).
static WPP_MESSAGE_GUID: [u8; 16] = guid_le(0x84f13803_10ea_3d01_5412_c78a33c6777b);

#[repr(C)]
struct TraceGuidReg {
    guid: *const u8,
    handle: u64,
}

#[derive(Clone, Copy, Default)]
struct WppControl {
    logger: u64,
    flags: u32,
    #[cfg_attr(not(test), allow(dead_code))]
    level: u8,
}

static PROCESS_TRACING_STATE: AtomicU8 = AtomicU8::new(STATE_UNINITIALIZED);

static WPP_REG_HANDLE: AtomicU64 = AtomicU64::new(0);
static WPP_REG_LOCK: Mutex<()> = Mutex::new(());
static WPP_CONTROL: Mutex<WppControl> = Mutex::new(WppControl {
    logger: 0,
    flags: 0,
    level: 0,
});

/// Retail `combase!WppControlCallback` (`0x153090`).
///
/// Never acquires `WPP_REG_LOCK` because `classic_register_host`
/// may invoke this callback synchronously when a session has already enabled
/// `WPP_CONTROL_GUID`.
unsafe extern "win64" fn wpp_control_callback(
    request: u32,
    _ctx: *mut c_void,
    buf_len: *mut u32,
    buffer: *const u8,
) -> u32 {
    if !buf_len.is_null() {
        buf_len.write_unaligned(0);
    }
    match request {
        WMI_ENABLE_EVENTS => {
            let logger = GetTraceLoggerHandle(buffer);
            if logger == u64::MAX {
                return err::ERROR_INVALID_HANDLE;
            }
            let level = GetTraceEnableLevel(logger);
            let flags = GetTraceEnableFlags(logger);
            // Retail combase!WppControlCallback stores raw GetTraceEnableFlags
            // directly into WPP_GLOBAL_Control->Flags[0] without coercing 0.
            let mut ctrl = WPP_CONTROL.lock().unwrap_or_else(|e| e.into_inner());
            *ctrl = WppControl {
                logger,
                flags,
                level,
            };
            err::ERROR_SUCCESS
        }
        WMI_DISABLE_EVENTS => {
            let mut ctrl = WPP_CONTROL.lock().unwrap_or_else(|e| e.into_inner());
            *ctrl = WppControl::default();
            err::ERROR_SUCCESS
        }
        _ => err::ERROR_INVALID_PARAMETER,
    }
}

unsafe fn ensure_wpp_registered() {
    if WPP_REG_HANDLE.load(Ordering::Acquire) != 0 {
        return;
    }
    let _guard = WPP_REG_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    if WPP_REG_HANDLE.load(Ordering::Acquire) != 0 {
        return;
    }
    let cb = wpp_control_callback as *const ();
    crate::register_native_va(cb as u64, cb as usize);
    let mut entry = TraceGuidReg {
        guid: WPP_CONTROL_GUID.as_ptr(),
        handle: 0,
    };
    let mut reg_handle = 0u64;
    let rc = classic_register_host(
        wpp_control_callback,
        null_mut(),
        WPP_CONTROL_GUID.as_ptr(),
        1,
        (&mut entry as *mut TraceGuidReg).cast(),
        null(),
        null(),
        &mut reg_handle,
    );
    if rc == err::ERROR_SUCCESS && reg_handle != 0 {
        WPP_REG_HANDLE.store(reg_handle, Ordering::Release);
    } else {
        if reg_handle != 0 {
            let _ = classic_unregister(reg_handle);
        }
        log::warn!("combase: classic WPP registration failed with error {rc}");
    }
}

fn current_executable_path() -> Option<String> {
    crate::process::try_config()
        .map(|c| c.exe_path.clone())
        .or_else(|| crate::try_loader().and_then(|l| l.module_path(None)))
}

fn eq_wide_ignore_case(a: &[u16], b: &[u16]) -> bool {
    if a.len() == b.len()
        && a.iter().zip(b.iter()).all(|(&x, &y)| {
            if x <= 0x7f && y <= 0x7f {
                (x as u8).eq_ignore_ascii_case(&(y as u8))
            } else {
                x == y
            }
        })
    {
        return true;
    }
    match (String::from_utf16(a), String::from_utf16(b)) {
        (Ok(sa), Ok(sb)) => sa.to_uppercase() == sb.to_uppercase(),
        _ => false,
    }
}

/// Retail `IsCurrentBinaryEnabledForTracing` (`0x258608`) matcher against a
/// `REG_MULTI_SZ` UTF-16LE buffer.
fn match_executables_to_trace(entries: &[u16], exe_path: Option<&str>) -> bool {
    let exe_utf16 = match exe_path {
        Some(path) => {
            let units: Vec<u16> = path.encode_utf16().collect();
            if units.is_empty() || units.len() >= MAX_PATH_WCHARS {
                return false;
            }
            Some(units)
        }
        None => None,
    };

    let mut rest = entries;
    while !rest.is_empty() && rest[0] != 0 {
        let Some(nul) = rest.iter().position(|&c| c == 0) else {
            return false;
        };
        let entry = &rest[..nul];
        if entry == [b'*' as u16] {
            return true;
        }
        if let Some(ref target) = exe_utf16 {
            if eq_wide_ignore_case(entry, target) {
                return true;
            }
        }
        rest = &rest[nul + 1..];
    }
    false
}

fn query_registry_tracing_default() -> bool {
    let exe_path = current_executable_path();
    let Ok(Some(entries)) = registry_multi_string(true, TRACING_REG_SUBKEY, TRACING_REG_VALUE)
    else {
        return false;
    };
    match_executables_to_trace(&entries, exe_path.as_deref())
}

fn is_process_tracing_enabled() -> bool {
    let state = PROCESS_TRACING_STATE.load(Ordering::Acquire);
    if state != STATE_UNINITIALIZED {
        return state == STATE_ENABLED;
    }
    let enabled = query_registry_tracing_default();
    let default = if enabled {
        STATE_ENABLED
    } else {
        STATE_DISABLED
    };
    match PROCESS_TRACING_STATE.compare_exchange(
        STATE_UNINITIALIZED,
        default,
        Ordering::AcqRel,
        Ordering::Acquire,
    ) {
        Ok(_) => enabled,
        Err(winner) => winner == STATE_ENABLED,
    }
}

/// Format the exact UTF-16LE NUL-terminated payload emitted by retail
/// `_CoInitializeEx` (`0x185ecf`) -> `ComTraceMessageWorker` (`0x14b1fc`,
/// `0xa9510`) -> `WPP_SF_S` (`0x152ea4`).
fn format_coinit_reinit_message(dw_coinit: u32, tls_flags: u32, hr: HRESULT) -> Vec<u16> {
    let hr_text = if hr == 0 {
        "0".to_owned()
    } else {
        format!("0x{:x}", hr as u32)
    };
    let text = format!(
        "(onecore\\com\\combase\\class\\compobj.cxx):(_CoInitializeEx):(3702) \
         Not the first call in thread. Flags:{} TLS->Flags {} {}",
        dw_coinit as i32, tls_flags as i32, hr_text,
    );
    let mut wide: Vec<u16> = text.encode_utf16().take(MAX_TRACE_WCHARS - 1).collect();
    wide.push(0);
    wide
}

/// Guest-local `combase!UpdateProcessTracing` (22621.317 RVA `0x1c0fc0`,
/// target-side `_ControlTracing` RVA `0xfdd60`).
///
/// Controls only the current guest process (`GetCurrentProcessId()`); foreign
/// PIDs are rejected without external RPC.
pub unsafe extern "win64" fn UpdateProcessTracing(pid: u32, enabled: BOOL) -> HRESULT {
    if pid == 0 {
        return E_INVALIDARG;
    }
    if pid != GetCurrentProcessId() {
        return E_ACCESSDENIED;
    }
    let next = if enabled != 0 {
        STATE_ENABLED
    } else {
        STATE_DISABLED
    };
    PROCESS_TRACING_STATE.store(next, Ordering::Release);
    if enabled != 0 {
        ensure_wpp_registered();
    }
    S_OK
}

/// Emit the retail `_CoInitializeEx` (`0x185ecf`) level 3 (`0x0d`) WPP trace
/// on subsequent same-mode COM re-initialization (`S_FALSE`) when both the
/// process-local `gfEnableTracing` gate and WPP flags bit `0x8` are enabled.
pub(super) unsafe fn trace_coinitialize_reinit(dw_coinit: u32, tls_flags: u32, hr: HRESULT) {
    if !is_process_tracing_enabled() {
        return;
    }
    ensure_wpp_registered();
    let logger = {
        let ctrl = WPP_CONTROL.lock().unwrap_or_else(|e| e.into_inner());
        if ctrl.logger == 0 || (ctrl.flags & WPP_FLAG_LEVEL3) == 0 {
            return;
        }
        ctrl.logger
    };
    let wide = format_coinit_reinit_message(dw_coinit, tls_flags, hr);
    let byte_len = wide.len() * std::mem::size_of::<u16>();
    let va_list: [usize; 4] = [wide.as_ptr() as usize, byte_len, 0, 0];
    let _ = TraceMessageVa(
        logger,
        TRACE_MESSAGE_FLAGS,
        WPP_MESSAGE_GUID.as_ptr(),
        WPP_MSG_ID_LEVEL3,
        va_list.as_ptr().cast(),
    );
}

#[cfg(test)]
mod tests {
    use super::super::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
    use super::*;
    use crate::advapi32::{
        CloseTrace, EnableTraceEx2, OpenTraceA, ProcessTrace, RegCloseKey, RegCreateKeyExW,
        RegDeleteTreeW, RegOverridePredefKey, RegSetValueExW, StartTraceA, StopTraceA,
    };
    use crate::strings::to_wide_z;
    use crate::types::{FALSE, HANDLE, S_FALSE, TRUE};

    const WNODE_FLAG_TRACED_GUID: u32 = 0x20000;
    const EVENT_TRACE_REAL_TIME_MODE: u32 = 0x100;
    const PROCESS_TRACE_MODE_EVENT_RECORD: u32 = 0x1000_0000;
    const RPC_E_CHANGED_MODE: HRESULT = 0x8001_0106u32 as HRESULT;

    const HKEY_LOCAL_MACHINE: HANDLE = 0x8000_0002usize as HANDLE;
    const HKEY_USERS: HANDLE = 0x8000_0003usize as HANDLE;
    const KEY_ALL_ACCESS: u32 = 0x000F_003F;
    const REG_SZ: u32 = 1;
    const REG_MULTI_SZ: u32 = 7;

    struct ScopedTracingReset;

    impl ScopedTracingReset {
        fn new() -> Self {
            Self::reset();
            Self
        }

        fn reset() {
            PROCESS_TRACING_STATE.store(STATE_UNINITIALIZED, Ordering::Release);
            {
                let _guard = WPP_REG_LOCK.lock().unwrap_or_else(|e| e.into_inner());
                let handle = WPP_REG_HANDLE.swap(0, Ordering::AcqRel);
                if handle != 0 {
                    let _ = classic_unregister(handle);
                }
            }
            let mut ctrl = WPP_CONTROL.lock().unwrap_or_else(|e| e.into_inner());
            *ctrl = WppControl::default();
        }
    }

    impl Drop for ScopedTracingReset {
        fn drop(&mut self) {
            Self::reset();
        }
    }

    struct ScopedHklmOverride {
        temp_subkey_w: Vec<u16>,
    }

    impl ScopedHklmOverride {
        unsafe fn new(tag: &str) -> Self {
            let name = format!("CombaseTracing522_{}_{tag}", std::process::id());
            let temp_subkey_w = to_wide_z(&name);
            let mut key: HANDLE = null_mut();
            let mut disp: u32 = 0;
            assert_eq!(
                RegCreateKeyExW(
                    HKEY_USERS,
                    temp_subkey_w.as_ptr(),
                    0,
                    null_mut(),
                    0,
                    KEY_ALL_ACCESS,
                    null_mut(),
                    &mut key,
                    &mut disp,
                ),
                err::ERROR_SUCCESS
            );
            assert!(!key.is_null());
            assert_eq!(
                RegOverridePredefKey(HKEY_LOCAL_MACHINE, key),
                err::ERROR_SUCCESS
            );
            assert_eq!(RegCloseKey(key), err::ERROR_SUCCESS);
            Self { temp_subkey_w }
        }

        unsafe fn set_executables(&self, ty: u32, raw_wchars: &[u16]) {
            let sub_w = to_wide_z(TRACING_REG_SUBKEY);
            let val_w = to_wide_z(TRACING_REG_VALUE);
            let mut key: HANDLE = null_mut();
            let mut disp: u32 = 0;
            assert_eq!(
                RegCreateKeyExW(
                    HKEY_LOCAL_MACHINE,
                    sub_w.as_ptr(),
                    0,
                    null_mut(),
                    0,
                    KEY_ALL_ACCESS,
                    null_mut(),
                    &mut key,
                    &mut disp,
                ),
                err::ERROR_SUCCESS
            );
            let raw_bytes: Vec<u8> = raw_wchars
                .iter()
                .flat_map(|unit| unit.to_le_bytes())
                .collect();
            assert_eq!(
                RegSetValueExW(
                    key,
                    val_w.as_ptr(),
                    0,
                    ty,
                    raw_bytes.as_ptr(),
                    raw_bytes.len() as u32,
                ),
                err::ERROR_SUCCESS
            );
            assert_eq!(RegCloseKey(key), err::ERROR_SUCCESS);
        }
    }

    impl Drop for ScopedHklmOverride {
        fn drop(&mut self) {
            unsafe {
                let _ = RegOverridePredefKey(HKEY_LOCAL_MACHINE, null_mut());
                let _ = RegDeleteTreeW(HKEY_USERS, self.temp_subkey_w.as_ptr());
            }
        }
    }

    #[derive(Debug)]
    struct CapturedWpp {
        header_flags: u16,
        tid: u32,
        pid: u32,
        timestamp: u64,
        provider_id: [u8; 16],
        event_id: u16,
        data: Vec<u8>,
    }

    unsafe extern "win64" fn capture_wpp(event: *const u8) {
        let out = event
            .add(104)
            .cast::<*mut Vec<CapturedWpp>>()
            .read_unaligned();
        let data_ptr = event.add(96).cast::<*const u8>().read_unaligned();
        let data_len = event.add(86).cast::<u16>().read_unaligned() as usize;
        let data = if data_len == 0 || data_ptr.is_null() {
            Vec::new()
        } else {
            std::slice::from_raw_parts(data_ptr, data_len).to_vec()
        };
        (*out).push(CapturedWpp {
            header_flags: event.add(4).cast::<u16>().read_unaligned(),
            tid: event.add(8).cast::<u32>().read_unaligned(),
            pid: event.add(12).cast::<u32>().read_unaligned(),
            timestamp: event.add(16).cast::<u64>().read_unaligned(),
            provider_id: event.add(24).cast::<[u8; 16]>().read_unaligned(),
            event_id: event.add(40).cast::<u16>().read_unaligned(),
            data,
        });
    }

    unsafe fn start_realtime_session(props: &mut [u8; 256], name: &[u8]) -> u64 {
        let p = props.as_mut_ptr();
        p.cast::<u32>().write_unaligned(props.len() as u32);
        p.add(44)
            .cast::<u32>()
            .write_unaligned(WNODE_FLAG_TRACED_GUID);
        p.add(48).cast::<u32>().write_unaligned(4);
        p.add(64)
            .cast::<u32>()
            .write_unaligned(EVENT_TRACE_REAL_TIME_MODE);
        p.add(116).cast::<u32>().write_unaligned(120);
        let mut handle = 0u64;
        assert_eq!(
            StartTraceA(&mut handle, name.as_ptr(), p),
            err::ERROR_SUCCESS
        );
        handle
    }

    unsafe fn open_realtime_consumer(name: &[u8], events: &mut Vec<CapturedWpp>) -> u64 {
        let mut logfile = [0u8; 448];
        let log = logfile.as_mut_ptr();
        let cb = capture_wpp as *const () as usize;
        crate::register_native_va(cb as u64, cb);
        log.add(8)
            .cast::<*const u8>()
            .write_unaligned(name.as_ptr());
        log.add(28)
            .cast::<u32>()
            .write_unaligned(PROCESS_TRACE_MODE_EVENT_RECORD | EVENT_TRACE_REAL_TIME_MODE);
        log.add(424).cast::<usize>().write_unaligned(cb);
        log.add(440)
            .cast::<*mut Vec<CapturedWpp>>()
            .write_unaligned(events);
        let reader = OpenTraceA(log);
        assert_ne!(reader, u64::MAX);
        reader
    }

    fn utf16le_z(text: &str) -> Vec<u8> {
        text.encode_utf16()
            .chain(std::iter::once(0))
            .flat_map(|unit| unit.to_le_bytes())
            .collect()
    }

    #[test]
    fn update_process_tracing_rejects_foreign_pids_and_double_gates_reinit() {
        let _reset = ScopedTracingReset::new();
        let _sig: unsafe extern "win64" fn(u32, BOOL) -> HRESULT = UpdateProcessTracing;

        // Independently verified retail 22621.317 GUID byte order.
        assert_eq!(
            WPP_CONTROL_GUID,
            [
                0xe8, 0x2a, 0xa9, 0xbd, 0x11, 0x9f, 0x49, 0x4d, 0xba, 0x1d, 0xa4, 0xc2, 0xab, 0xca,
                0x69, 0x2e,
            ]
        );
        assert_eq!(
            WPP_MESSAGE_GUID,
            [
                0x03, 0x38, 0xf1, 0x84, 0xea, 0x10, 0x01, 0x3d, 0x54, 0x12, 0xc7, 0x8a, 0x33, 0xc6,
                0x77, 0x7b,
            ]
        );

        unsafe {
            let _hklm = ScopedHklmOverride::new("double_gate");
            let current_pid = GetCurrentProcessId();
            let foreign_pid = current_pid.wrapping_add(1).max(1);
            assert_ne!(foreign_pid, current_pid);

            assert_eq!(UpdateProcessTracing(0, TRUE), E_INVALIDARG);
            assert_eq!(UpdateProcessTracing(foreign_pid, TRUE), E_ACCESSDENIED);
            assert_eq!(
                PROCESS_TRACING_STATE.load(Ordering::Acquire),
                STATE_UNINITIALIZED
            );
            assert_eq!(WPP_REG_HANDLE.load(Ordering::Acquire), 0);

            let name = b"combase-tracing522-gate\0";
            let mut props = [0u8; 256];
            let session = start_realtime_session(&mut props, name);
            let mut events = Vec::<CapturedWpp>::new();
            let reader = open_realtime_consumer(name, &mut events);

            // Enable WPP control GUID with flags bit 0x8 while gfEnableTracing is false.
            assert_eq!(
                EnableTraceEx2(
                    session,
                    WPP_CONTROL_GUID.as_ptr(),
                    1,
                    3,
                    WPP_FLAG_LEVEL3 as u64,
                    0,
                    u32::MAX,
                    null(),
                ),
                err::ERROR_SUCCESS
            );

            let worker_tid = std::thread::spawn(move || {
                let tid = crate::teb::thread_id();

                // Gate 1 closed (registry empty): re-init must not emit.
                assert_eq!(CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED), S_OK);
                assert_eq!(
                    CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED),
                    S_FALSE
                );

                // Gate 1 open, Gate 2 missing bit 0x8: re-init must not emit.
                assert_eq!(UpdateProcessTracing(current_pid, TRUE), S_OK);
                assert_eq!(
                    EnableTraceEx2(
                        session,
                        WPP_CONTROL_GUID.as_ptr(),
                        1,
                        3,
                        0x4,
                        0,
                        u32::MAX,
                        null(),
                    ),
                    err::ERROR_SUCCESS
                );
                assert_eq!(
                    CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED),
                    S_FALSE
                );

                // Both gates open (gfEnableTracing = TRUE, WPP flags & 0x8 != 0): emits STA re-init.
                assert_eq!(
                    EnableTraceEx2(
                        session,
                        WPP_CONTROL_GUID.as_ptr(),
                        1,
                        3,
                        WPP_FLAG_LEVEL3 as u64,
                        0,
                        u32::MAX,
                        null(),
                    ),
                    err::ERROR_SUCCESS
                );
                assert_eq!(
                    CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED),
                    S_FALSE
                );

                for _ in 0..4 {
                    CoUninitialize();
                }

                // Switch to MTA: first init (S_OK) does not emit; second (S_FALSE) emits;
                // mode conflict (RPC_E_CHANGED_MODE) does not emit.
                assert_eq!(CoInitializeEx(null_mut(), 0), S_OK);
                assert_eq!(CoInitializeEx(null_mut(), 0), S_FALSE);
                assert_eq!(
                    CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED),
                    RPC_E_CHANGED_MODE
                );

                // Closing Gate 1 via UpdateProcessTracing(pid, FALSE) silences subsequent re-init.
                assert_eq!(UpdateProcessTracing(current_pid, FALSE), S_OK);
                assert_eq!(CoInitializeEx(null_mut(), 0), S_FALSE);

                for _ in 0..3 {
                    CoUninitialize();
                }
                tid
            })
            .join()
            .unwrap();

            assert_eq!(
                StopTraceA(session, null(), props.as_mut_ptr()),
                err::ERROR_SUCCESS
            );
            assert_eq!(ProcessTrace(&reader, 1, null(), null()), err::ERROR_SUCCESS);
            assert_eq!(CloseTrace(reader), err::ERROR_SUCCESS);

            assert_eq!(events.len(), 2);

            let expected_sta = utf16le_z(
                "(onecore\\com\\combase\\class\\compobj.cxx):(_CoInitializeEx):(3702) \
                 Not the first call in thread. Flags:2 TLS->Flags 128 0x1",
            );
            let expected_mta = utf16le_z(
                "(onecore\\com\\combase\\class\\compobj.cxx):(_CoInitializeEx):(3702) \
                 Not the first call in thread. Flags:0 TLS->Flags 256 0x1",
            );

            for ev in &events {
                assert_eq!(ev.header_flags, 0x0158);
                assert_eq!(ev.provider_id, WPP_MESSAGE_GUID);
                assert_eq!(ev.event_id, WPP_MSG_ID_LEVEL3);
                assert_eq!(ev.pid, current_pid);
                assert_eq!(ev.tid, worker_tid);
                assert_ne!(ev.timestamp, 0);
            }
            assert_eq!(events[0].data, expected_sta);
            assert_eq!(events[1].data, expected_mta);
        }
    }

    #[test]
    fn registry_default_selection_and_pre_enabled_etw_session() {
        let _reset = ScopedTracingReset::new();

        // Direct unit coverage of REG_MULTI_SZ matcher rules.
        let encode_multi = |items: &[&str]| -> Vec<u16> {
            let mut out = Vec::new();
            for s in items {
                out.extend(s.encode_utf16());
                out.push(0);
            }
            out.push(0);
            out
        };
        assert!(!match_executables_to_trace(&[], Some(r"C:\app.exe")));
        assert!(!match_executables_to_trace(&[0], Some(r"C:\app.exe")));
        assert!(!match_executables_to_trace(
            &[b'*' as u16],
            Some(r"C:\app.exe")
        ));
        assert!(match_executables_to_trace(&encode_multi(&["*"]), None));
        assert!(match_executables_to_trace(
            &encode_multi(&[r"C:\Other.exe", r"c:\games\app.exe"]),
            Some(r"C:\Games\App.EXE"),
        ));
        assert!(!match_executables_to_trace(
            &encode_multi(&[r"C:\Other.exe"]),
            Some(r"C:\Games\App.EXE"),
        ));
        // Entries after an empty string (double-NUL terminator) are ignored.
        assert!(!match_executables_to_trace(
            &encode_multi(&[r"C:\Other.exe", "", "*"]),
            Some(r"C:\Games\App.EXE"),
        ));
        // Retail GetModuleFileNameW rejects paths >= MAX_PATH (260).
        let long_path = format!(r"C:\{}.exe", "a".repeat(MAX_PATH_WCHARS));
        assert!(!match_executables_to_trace(
            &encode_multi(&["*"]),
            Some(&long_path),
        ));

        unsafe {
            let hklm = ScopedHklmOverride::new("reg_default");

            // Non-REG_MULTI_SZ (REG_SZ "*") is ignored just like retail 0x258747.
            hklm.set_executables(REG_SZ, &to_wide_z("*"));
            assert!(!is_process_tracing_enabled());

            // Reset latch, write valid REG_MULTI_SZ with wildcard, and pre-enable ETW session.
            ScopedTracingReset::reset();
            hklm.set_executables(REG_MULTI_SZ, &encode_multi(&[r"C:\unused.exe", "*"]));

            let name = b"combase-tracing522-reg\0";
            let mut props = [0u8; 256];
            let session = start_realtime_session(&mut props, name);
            let mut events = Vec::<CapturedWpp>::new();
            let reader = open_realtime_consumer(name, &mut events);

            assert_eq!(
                EnableTraceEx2(
                    session,
                    WPP_CONTROL_GUID.as_ptr(),
                    1,
                    0,
                    WPP_FLAG_LEVEL3 as u64,
                    0,
                    u32::MAX,
                    null(),
                ),
                err::ERROR_SUCCESS
            );

            // Without calling UpdateProcessTracing, registry default opens Gate 1 and
            // lazy classic_register_host synchronously receives the pre-enabled session.
            std::thread::spawn(|| {
                assert_eq!(CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED), S_OK);
                assert_eq!(
                    CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED),
                    S_FALSE
                );
                assert_eq!(UpdateProcessTracing(GetCurrentProcessId(), FALSE), S_OK);
                assert_eq!(
                    CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED),
                    S_FALSE
                );
                for _ in 0..3 {
                    CoUninitialize();
                }
            })
            .join()
            .unwrap();

            assert_eq!(
                StopTraceA(session, null(), props.as_mut_ptr()),
                err::ERROR_SUCCESS
            );
            assert_eq!(ProcessTrace(&reader, 1, null(), null()), err::ERROR_SUCCESS);
            assert_eq!(CloseTrace(reader), err::ERROR_SUCCESS);

            assert_eq!(events.len(), 1);
            assert_eq!(events[0].provider_id, WPP_MESSAGE_GUID);
            assert_eq!(events[0].event_id, WPP_MSG_ID_LEVEL3);
        }
    }

    #[test]
    fn wpp_control_callback_validates_requests_and_clears_on_disable() {
        let _reset = ScopedTracingReset::new();
        unsafe {
            {
                let mut ctrl = WPP_CONTROL.lock().unwrap_or_else(|e| e.into_inner());
                *ctrl = WppControl {
                    logger: 0x1234,
                    flags: WPP_FLAG_LEVEL3,
                    level: 3,
                };
            }
            let mut len = 48u32;
            assert_eq!(
                wpp_control_callback(99, null_mut(), &mut len, null()),
                err::ERROR_INVALID_PARAMETER
            );
            assert_eq!(len, 0);
            assert_eq!(
                wpp_control_callback(WMI_ENABLE_EVENTS, null_mut(), null_mut(), null()),
                err::ERROR_INVALID_HANDLE
            );
            len = 48;
            assert_eq!(
                wpp_control_callback(WMI_DISABLE_EVENTS, null_mut(), &mut len, null()),
                err::ERROR_SUCCESS
            );
            assert_eq!(len, 0);
            let ctrl = *WPP_CONTROL.lock().unwrap_or_else(|e| e.into_inner());
            assert_eq!((ctrl.logger, ctrl.flags, ctrl.level), (0, 0, 0));
        }
    }
}
