//! Verified `windows.storage.dll` Shell Change Notify desktop initialization exports:
//! - `#1001` (`SCNSystemInitialize`, RVA `0x376b20` -> jumps unconditionally to `#1002`)
//! - `#1002` (`SCNInitializeDesktop`, RVA `0x372920` -> `_SCNGetWindow(TRUE)` `0x14e04c` -> `SetShellChangeNotifyWindow`)
//!
//! Static read-only ABI evidence (retail Windows 11 x64 `windows.storage.dll` 10.0.26100.863,
//! SHA-256 `51a1a9a305a773b1745aa7753c10b1230118bbcc70f14648a34688e1db29446e`, ImageBase `0x180000000`,
//! plus matching `Windows.Storage.pdb` and `shell32.dll`/`shell32.pdb`):
//! - `0x180376b20` (`#1001 SCNSystemInitialize`): `BOOL WINAPI (void)` -> `jmp 0x180372920`.
//! - `0x180372920` (`#1002 SCNInitializeDesktop`): `BOOL WINAPI (void)` -> calls `_SCNGetWindow(TRUE)`
//!   (`0x18014e04c`) and tail-calls `SetShellChangeNotifyWindow(hwnd)`. In `win32-rt`'s `user32`,
//!   `SetShellChangeNotifyWindow` enforces thread ownership (`window.tid == teb::thread_id()`), so
//!   for our own worker window we execute `SetShellChangeNotifyWindow(hwnd)` on the owning worker
//!   thread, while for a caller-supplied live `Global_WindowsStorage_hwndSCN` we call it on the
//!   calling thread after releasing `Global_WindowsStorage_csSCN`.
//! - `0x180374148` (`SCNInitialize`): serializes under `Global_WindowsStorage_csSCN` (`g_csSCN`),
//!   spawns the STA `ChangeNotify` worker thread (`SHCreateThread(..., 0x218, s_ThreadStartUp)`),
//!   and waits synchronously for `CChangeNotify::InitializeThread` (`0x180322a24`).
//! - `0x180322a24` (`CChangeNotify::InitializeThread`):
//!   - `SetThreadDescription(GetCurrentThread(), L"ChangeNotify")`
//!   - `SHCreateWorkerWindowW(CChangeNotify::s_WndProc, NULL, 0, 0, 0, extra)`
//!   - `ChangeWindowMessageFilterEx(hwnd, msg, MSGFLT_ALLOW (1), NULL)` for `0x401`, `0x402`,
//!     `0x403`, `0x406`, and `0x000` (`WM_NULL`).
//! - `0x18014eb40` (`CChangeNotify::s_WndProc`):
//!   - `0x0401` (`_OnChangeRegistration` `0x180136130`): locks `SHAllocShared` `CHANGEREGISTER`
//!     (`dwSig=0xDEAFDEAF`, `cbHeader=0x30`, `dwSize>=0x30`, `uidl` 0 or `0x30`), registers via
//!     `SHChangeNotifyRegister`, unlocks (caller owns handle), returns `ulID`.
//!   - `0x0402` (`_DeregisterClientByID` `0x180135fbc`): deregisters by `(ulID, pid)`, returns `BOOL`.
//!   - `0x0403` (`_OnNotifyEvent` `0x18014ed54`): locks `CHANGEEVENT` (`dwSig=0xFADEFADE`,
//!     `cbHeader=0x30`, `dwSize>=0x30`, single-bit `lEvent`, aligned `uidl1`/`uidl2`), dispatches
//!     via `SHChangeNotifyReceive`, unlocks + calls `SHFreeShared`, returns `1`.
//!   - `0x0406` (`_OnSuspendResume` `0x180244730`): locks `CHANGEEVENT`, calls
//!     `SHChangeNotifySuspendResume` (`uFlags & 1` suspend, `uFlags & 2` recursive), unlocks +
//!     calls `SHFreeShared`, returns `BOOL`.
//!   - `0x0408` (`WM_USER + 8`, posted by `#1003 SHChangeNotifyAutoplayDrive` `0x18055e3bd`):
//!     dispatches retail `SHELL32_CMountPoint_DoAutorunPrompt(drive)` (`shell32.dll` `0x1802b5f30` ->
//!     `0x18040c570` -> `0x1801c76bc`): validates `0 <= drive < 26`, queries the foreground window
//!     via `SendMessageTimeoutW(fg, RegisterWindowMessageW(L"QueryCancelAutoPlay"), drive, 0,
//!     SMTO_ABORTIFHUNG, 1000, &reply)` (`0x18040c270`), and if not cancelled reads
//!     `HKLM\Software\Microsoft\Windows\CurrentVersion\Explorer\AutoplayExtensions\ShellUI` default
//!     CLSID and instantiates `IID_IAutoPlayUI` (`{4d0bbc56-877f-463a-8252-8853f813470f}`) via
//!     `CoCreateInstance(..., CLSCTX_INPROC_SERVER)` (`0x1801852dc..0x180185338`).
//!   - `0x0409` (`_DeregisterClientByID` `0x180136032`): posts `0x040B` (`wParam=ulID`) to the
//!     subscriber window and deregisters.
//!   - `0x0404`, `0x0407`, `0x040A`: flush / delay-flush notifications returning `0`.
//! - Teardown (`WM_CLOSE` -> `DefWindowProcW` -> `DestroyWindow`, or `WM_QUIT` -> `~CChangeNotify`
//!   `0x18055cb00` -> `DestroyWindow`): conditionally clears `Global_WindowsStorage_hwndSCN` via
//!   compare-exchange so a dying worker never overwrites a newer HWND, deregisters its `0x401`
//!   clients, and exits the worker thread cleanly for subsequent reinitialization.

use crate::advapi32::RegGetValueW;
use crate::com::{guid, Guid};
use crate::kernel32::threads::{GetCurrentThread, SetThreadDescription};
use crate::misc::ole32::{CLSIDFromString, CoCreateInstance, CoInitializeEx, CoUninitialize};
use crate::misc::shell32::{
    WorkerSubscription, SHChangeNotifyReceive,
    SHChangeNotifySuspendResume,
};
use crate::misc::shlwapi::SHCreateWorkerWindowW;
use crate::strings::to_wide_z;
use crate::sync::{CriticalSection, EnterCriticalSection, LeaveCriticalSection};
use crate::teb;
use crate::types::{
    err, BOOL, FALSE, HANDLE, HWND, TRUE,
};
use crate::user32::{
    defproc::DefWindowProcW,
    input::GetForegroundWindow,
    message::{
        DispatchMessageW, GetMessageW, PostMessageW, PostQuitMessage, SendMessageTimeoutW,
        TranslateMessage,
    },
    misc::{ChangeWindowMessageFilterEx, RegisterWindowMessageW},
    register_typed_host_wndproc,
    window::{DestroyWindow, GetShellChangeNotifyWindow, IsWindow, SetShellChangeNotifyWindow},
    wm, MSG, LPARAM, LRESULT, WPARAM,
};
use std::collections::HashMap;
use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::Duration;

const MSGFLT_ALLOW: u32 = 1;
const COINIT_APARTMENTTHREADED: u32 = 0x2;
const CLSCTX_INPROC_SERVER: u32 = 0x1;
const SMTO_ABORTIFHUNG: u32 = 0x0002;
const HKEY_LOCAL_MACHINE: HANDLE = 0x8000_0002usize as HANDLE;
const RRF_RT_REG_SZ: u32 = 0x0000_0002;

/// Retail `CChangeNotify` window messages (`windows.storage.dll` `0x18014eb40`).
const WM_SCN_REGISTER: u32 = 0x0401;
const WM_SCN_DEREGISTER: u32 = 0x0402;
const WM_SCN_NOTIFY: u32 = 0x0403;
const WM_SCN_FLUSH: u32 = 0x0404;
const WM_SCN_SUSPEND_RESUME: u32 = 0x0406;
const WM_SCN_NOP: u32 = 0x0407;
const WM_SCN_AUTOPLAY_DRIVE: u32 = 0x0408;
const WM_SCN_DEREGISTER_AND_ACK: u32 = 0x0409;
const WM_SCN_FLUSH_DELAY: u32 = 0x040A;
const WM_SCN_DEREGISTER_ACK: u32 = 0x040B;

/// Retail shared-packet signatures and fixed 48-byte headers (`0x1801362e8`, `0x18014f464`).
const CHANGEREGISTER_SIG: u32 = 0xDEAF_DEAF;
const CHANGEEVENT_SIG: u32 = 0xFADE_FADE;
const SCN_HEADER_SIZE: usize = 0x30;
const MAX_SCN_PACKET_BYTES: usize = 2 * 1024 * 1024;
const MAX_PIDL_BYTES: usize = 0x10_0002;

/// `SCNSUSPENDFLAGS` verified from `SHChangeNotifySuspendResume` (`0x18016cc2a..0x18016cc45`).
const SCNSUSPEND_SUSPEND: u32 = 0x1;
const SCNSUSPEND_RECURSIVE: u32 = 0x2;

/// Verified `IID_IAutoPlayUI` from retail `shell32.dll` `.rdata` `0x1805d7788`.
const IID_IAUTOPLAY_UI: Guid = guid("4d0bbc56-877f-463a-8252-8853f813470f");

const AUTOPLAY_SHELLUI_KEY: &str =
    r"Software\Microsoft\Windows\CurrentVersion\Explorer\AutoplayExtensions\ShellUI";

/// Bounded wait for worker startup.
const WORKER_SYNC_TIMEOUT: Duration = Duration::from_secs(5);

#[repr(C)]
struct ShChangeNotifyEntry {
    pidl: *const c_void,
    f_recursive: BOOL,
}

struct ScnClient {
    ul_id: u32,
    pid: u32,
    hwnd: usize,
    subscription: WorkerSubscription,
}

struct StartupSignal {
    result: Mutex<Option<Result<usize, u32>>>,
    cv: Condvar,
}

impl StartupSignal {
    fn new() -> Self {
        Self {
            result: Mutex::new(None),
            cv: Condvar::new(),
        }
    }

    fn finish(&self, res: Result<usize, u32>) {
        let mut guard = self.result.lock().unwrap_or_else(|e| e.into_inner());
        if guard.is_none() {
            *guard = Some(res);
            self.cv.notify_all();
        }
    }

    fn wait(&self) -> Result<usize, u32> {
        let mut guard = self.result.lock().unwrap_or_else(|e| e.into_inner());
        let deadline = std::time::Instant::now() + WORKER_SYNC_TIMEOUT;
        while guard.is_none() {
            let Some(rem) = deadline.checked_duration_since(std::time::Instant::now()) else {
                *guard = Some(Err(err::ERROR_TIMEOUT));
                self.cv.notify_all();
                return Err(err::ERROR_TIMEOUT);
            };
            let (g, _) = self.cv.wait_timeout(guard, rem).unwrap_or_else(|e| e.into_inner());
            guard = g;
        }
        guard.unwrap_or(Err(err::ERROR_TIMEOUT))
    }
}

struct WorkerState {
    generation: u64,
    hwnd: AtomicUsize,
    tid: AtomicU32,
    clients: Mutex<Vec<ScnClient>>,
}

impl WorkerState {
    fn new(generation: u64) -> Self {
        Self {
            generation,
            hwnd: AtomicUsize::new(0),
            tid: AtomicU32::new(0),
            clients: Mutex::new(Vec::new()),
        }
    }
}

static NEXT_GENERATION: AtomicU64 = AtomicU64::new(1);
static ACTIVE_WORKER: OnceLock<Mutex<Option<Arc<WorkerState>>>> = OnceLock::new();
static WORKERS_BY_HWND: OnceLock<Mutex<HashMap<usize, Arc<WorkerState>>>> = OnceLock::new();
static SCN_WNDPROC_HANDLE: OnceLock<usize> = OnceLock::new();

fn active_worker_slot() -> &'static Mutex<Option<Arc<WorkerState>>> {
    ACTIVE_WORKER.get_or_init(|| Mutex::new(None))
}

fn workers_by_hwnd() -> &'static Mutex<HashMap<usize, Arc<WorkerState>>> {
    WORKERS_BY_HWND.get_or_init(|| Mutex::new(HashMap::new()))
}

fn wndproc_handle() -> usize {
    *SCN_WNDPROC_HANDLE.get_or_init(|| register_typed_host_wndproc(scn_wndproc))
}

#[inline]
unsafe fn hwnd_scn_atomic() -> &'static AtomicUsize {
    AtomicUsize::from_ptr(super::globals::Global_WindowsStorage_hwndSCN())
}

struct CsGuard(*mut CriticalSection);

impl CsGuard {
    unsafe fn enter(cs: *mut CriticalSection) -> Self {
        EnterCriticalSection(cs);
        Self(cs)
    }
}

impl Drop for CsGuard {
    fn drop(&mut self) {
        unsafe { LeaveCriticalSection(self.0) };
    }
}

struct ComInitGuard(bool);

impl Drop for ComInitGuard {
    fn drop(&mut self) {
        if self.0 {
            unsafe { CoUninitialize() };
        }
    }
}

#[inline]
fn read_u32_le(bytes: &[u8], off: usize) -> Option<u32> {
    let slice = bytes.get(off..off + 4)?;
    Some(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

#[inline]
fn read_i32_le(bytes: &[u8], off: usize) -> Option<i32> {
    read_u32_le(bytes, off).map(|v| v as i32)
}

/// Validates a null-terminated `ITEMIDLIST` inside `slice` and returns its exact byte length
/// (including the trailing 2-byte zero terminator).
fn pidl_byte_len(slice: &[u8]) -> Option<usize> {
    let mut pos = 0usize;
    loop {
        let hdr = slice.get(pos..pos + 2)?;
        let cb = u16::from_le_bytes([hdr[0], hdr[1]]) as usize;
        if cb == 0 {
            let total = pos + 2;
            return (total <= MAX_PIDL_BYTES).then_some(total);
        }
        if cb < 2 {
            return None;
        }
        pos = pos.checked_add(cb)?;
        if pos > MAX_PIDL_BYTES || pos > slice.len() {
            return None;
        }
    }
}

/// A private grant pins the section even after consuming its guest handle.
/// Registration borrows it; notifications transfer ownership to the worker.
unsafe fn snapshot_shared_packet(handle: HANDLE, pid: u32, consume: bool) -> Option<Vec<u8>> {
    if pid != crate::kernel32::process::GetCurrentProcessId() {
        return None;
    }
    let grant = crate::kernel32::file::SharedOutput::acquire(handle).ok()?;
    if !grant.is_shell_shared() || (consume && !crate::handles::close(handle)) {
        return None;
    }
    grant.shell_snapshot(MAX_SCN_PACKET_BYTES)
}

/// Handles `0x0401` (`CChangeNotify::_OnChangeRegistration`, `0x180136130`).
unsafe fn handle_change_registration(
    worker: &WorkerState,
    h_shared: HANDLE,
    pid: u32,
) -> LRESULT {
    let Some(buf) = snapshot_shared_packet(h_shared, pid, false) else {
        return 0;
    };
    let Some(sig) = read_u32_le(&buf, 0x00) else { return 0 };
    let Some(dw_size) = read_u32_le(&buf, 0x04).map(|v| v as usize) else { return 0 };
    let Some(cb_header) = read_u32_le(&buf, 0x08).map(|v| v as usize) else { return 0 };
    if sig != CHANGEREGISTER_SIG
        || cb_header != SCN_HEADER_SIZE
        || dw_size < SCN_HEADER_SIZE
        || dw_size > buf.len()
    {
        return 0;
    }
    let packet = &buf[..dw_size];
    let Some(hwnd_raw) = read_i32_le(packet, 0x0C) else { return 0 };
    let Some(u_msg) = read_u32_le(packet, 0x10) else { return 0 };
    let Some(ul_id) = read_u32_le(packet, 0x14) else { return 0 };
    let Some(f_sources) = read_i32_le(packet, 0x18) else { return 0 };
    let Some(l_events) = read_i32_le(packet, 0x1C) else { return 0 };
    let Some(f_recursive) = read_i32_le(packet, 0x20) else { return 0 };
    let Some(uidl) = read_u32_le(packet, 0x24).map(|v| v as usize) else { return 0 };

    let pidl_slice: Option<&[u8]> = if uidl == 0 {
        None
    } else if uidl == SCN_HEADER_SIZE {
        let Some(len) = pidl_byte_len(&packet[SCN_HEADER_SIZE..]) else {
            return 0;
        };
        Some(&packet[SCN_HEADER_SIZE..SCN_HEADER_SIZE + len])
    } else {
        return 0;
    };

    let client_hwnd = (hwnd_raw as isize) as HWND;
    let mut client_pid = 0;
    if ul_id == 0 || read_u32_le(packet, 0x28) != Some(pid)
        || crate::user32::window::GetWindowThreadProcessId(client_hwnd, &mut client_pid) == 0
        || client_pid != pid
        || !matches!(f_recursive, 0 | 1)
        || client_hwnd as usize == worker.hwnd.load(Ordering::Acquire)
    {
        return 0;
    }
    {
        let mut clients = worker.clients.lock().unwrap_or_else(|e| e.into_inner());
        clients.retain(|c| c.subscription.live());
        if clients.len() >= 1024 || clients.iter().any(|c| c.ul_id == ul_id) {
            return 0;
        }
    }
    let entry = ShChangeNotifyEntry {
        pidl: pidl_slice.map_or(null(), |s| s.as_ptr().cast::<c_void>()),
        f_recursive,
    };
    let Some(subscription) = WorkerSubscription::register(
        client_hwnd,
        f_sources,
        l_events,
        u_msg,
        (&entry as *const ShChangeNotifyEntry).cast::<c_void>(),
    ) else {
        return 0;
    };
    worker
        .clients
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push(ScnClient {
            ul_id,
            pid,
            hwnd: client_hwnd as usize,
            subscription,
        });
    ul_id as LRESULT
}

/// Handles `0x0402` and `0x0409` (`CChangeNotify::_DeregisterClientByID`, `0x180135fbc`).
unsafe fn handle_deregister_client(
    worker: &WorkerState,
    msg: u32,
    ul_id: u32,
    pid: u32,
) -> LRESULT {
    let removed = {
        let mut clients = worker.clients.lock().unwrap_or_else(|e| e.into_inner());
        clients
            .iter()
            .position(|c| c.ul_id == ul_id && c.pid == pid)
            .map(|idx| clients.remove(idx))
    };
    let Some(client) = removed else {
        return 0;
    };
    let ok = client.subscription.remove();
    if ok && msg == WM_SCN_DEREGISTER_AND_ACK && client.hwnd != 0 && IsWindow(client.hwnd as HWND) != FALSE
    {
        let _ = PostMessageW(client.hwnd as HWND, WM_SCN_DEREGISTER_ACK, ul_id as WPARAM, 0);
    }
    ok as LRESULT
}

struct ParsedChangeEvent {
    l_event: i32,
    u_flags: u32,
    pidl1: Option<Vec<u8>>,
    pidl2: Option<Vec<u8>>,
}

/// Validates a `CHANGEEVENT` snapshot matching `CHANGEEVENT::IsValid` (`0x18014f464`).
fn parse_change_event(buf: &[u8]) -> Option<ParsedChangeEvent> {
    let sig = read_u32_le(buf, 0x00)?;
    let dw_size = read_u32_le(buf, 0x04)? as usize;
    let cb_header = read_u32_le(buf, 0x08)? as usize;
    if sig != CHANGEEVENT_SIG
        || cb_header != SCN_HEADER_SIZE
        || dw_size < SCN_HEADER_SIZE
        || dw_size > buf.len()
    {
        return None;
    }
    let packet = &buf[..dw_size];
    let l_event = read_i32_le(packet, 0x0C)?;
    let ev_bits = l_event as u32;
    if ev_bits != 0 && (ev_bits & ev_bits.wrapping_sub(1)) != 0 {
        return None;
    }
    let u_flags = read_u32_le(packet, 0x10)?;
    let uidl1 = read_u32_le(packet, 0x18)? as usize;
    let uidl2 = read_u32_le(packet, 0x1C)? as usize;

    let (pidl1, pidl1_len) = if uidl1 == 0 {
        (None, 0usize)
    } else if uidl1 == SCN_HEADER_SIZE {
        let len = pidl_byte_len(&packet[SCN_HEADER_SIZE..])?;
        (Some(packet[SCN_HEADER_SIZE..SCN_HEADER_SIZE + len].to_vec()), len)
    } else {
        return None;
    };

    let pidl2 = if uidl2 == 0 {
        None
    } else {
        let expected_uidl2 = SCN_HEADER_SIZE.checked_add((pidl1_len.checked_add(7)?) & !7)?;
        if uidl2 != expected_uidl2 || uidl2 >= dw_size {
            return None;
        }
        let len = pidl_byte_len(&packet[uidl2..])?;
        Some(packet[uidl2..uidl2 + len].to_vec())
    };

    Some(ParsedChangeEvent {
        l_event,
        u_flags,
        pidl1,
        pidl2,
    })
}

/// Handles `0x0403` (`CChangeNotify::_OnNotifyEvent`, `0x18014ed54`).
/// Always frees `h_shared` via `SHFreeShared` and returns `1` (`0x18014eeea..0x18014eef6`).
unsafe fn handle_notify_event(h_shared: HANDLE, pid: u32) -> LRESULT {
    let Some(bytes) = snapshot_shared_packet(h_shared, pid, true) else { return 0 };
    let parsed = parse_change_event(&bytes);
    if let Some(ev) = parsed {
        let p1 = ev.pidl1.as_ref().map_or(null(), |v| v.as_ptr().cast::<c_void>());
        let p2 = ev.pidl2.as_ref().map_or(null(), |v| v.as_ptr().cast::<c_void>());
        SHChangeNotifyReceive(ev.l_event, ev.u_flags, p1, p2);
    }
    1
}

/// Handles `0x0406` (`CChangeNotify::_OnSuspendResume`, `0x180244730`).
/// Always frees `h_shared` via `SHFreeShared`.
unsafe fn handle_suspend_resume(h_shared: HANDLE, pid: u32) -> LRESULT {
    let parsed = snapshot_shared_packet(h_shared, pid, true).and_then(|b| parse_change_event(&b));
    let Some(ev) = parsed else {
        return 0;
    };
    let Some(pidl) = ev.pidl1.as_ref() else {
        return 0;
    };
    let suspend = if ev.u_flags & SCNSUSPEND_SUSPEND != 0 { TRUE } else { FALSE };
    let recursive = if ev.u_flags & SCNSUSPEND_RECURSIVE != 0 { TRUE } else { FALSE };
    let ok = SHChangeNotifySuspendResume(suspend, pidl.as_ptr(), recursive, 0);
    if ok != FALSE { 1 } else { 0 }
}

/// Handles `0x0408` (`WM_SCN_AUTOPLAY_DRIVE`) posted by `#1003 SHChangeNotifyAutoplayDrive`
/// (`windows.storage.dll` `0x18014ed39` -> `SHELL32_CMountPoint_DoAutorunPrompt` `0x1802b5f30` ->
/// `CMountPoint::DoAutorun` `0x1801c76bc` -> `CMountPoint::AppAllowsAutoRun` `0x18040c270` ->
/// `CAutoPlayParams::PromptUser` `0x1801852dc`).
unsafe fn handle_autoplay_drive(self_hwnd: HWND, drive: i32) {
    if !(0..26).contains(&drive) {
        return;
    }

    // 1. Retail `CMountPoint::AppAllowsAutoRun` (`0x18040c270`): send registered message
    //    `QueryCancelAutoPlay` to the foreground window with wParam = drive (0..25), lParam = 0,
    //    SMTO_ABORTIFHUNG, 1000 ms. Non-zero reply cancels AutoPlay.
    let fg = GetForegroundWindow();
    if !fg.is_null() && fg != self_hwnd && IsWindow(fg) != FALSE {
        let cancel_msg = RegisterWindowMessageW(to_wide_z("QueryCancelAutoPlay").as_ptr());
        if cancel_msg != 0 {
            let mut reply: usize = 0;
            let sent = SendMessageTimeoutW(
                fg,
                cancel_msg,
                drive as usize,
                0,
                SMTO_ABORTIFHUNG,
                1000,
                &mut reply,
            );
            if sent != 0 && reply != 0 {
                return;
            }
        }
    }

    // 2. Retail `CAutoPlayParams::PromptUser` (`0x1801852dc..0x180185338`): read
    //    `HKLM\Software\Microsoft\Windows\CurrentVersion\Explorer\AutoplayExtensions\ShellUI`
    //    default REG_SZ CLSID and instantiate `IID_IAutoPlayUI` via `CoCreateInstance`.
    let subkey = to_wide_z(AUTOPLAY_SHELLUI_KEY);
    let mut clsid_buf = [0u16; 64];
    let mut cb = (clsid_buf.len() * std::mem::size_of::<u16>()) as u32;
    let rc = RegGetValueW(
        HKEY_LOCAL_MACHINE,
        subkey.as_ptr(),
        null(),
        RRF_RT_REG_SZ,
        null_mut(),
        clsid_buf.as_mut_ptr().cast::<c_void>(),
        &mut cb,
    );
    if rc != err::ERROR_SUCCESS {
        return;
    }
    clsid_buf[clsid_buf.len() - 1] = 0;

    let mut clsid = [0u8; 16];
    if CLSIDFromString(clsid_buf.as_ptr(), clsid.as_mut_ptr()) < 0 {
        return;
    }

    let mut ui: *mut c_void = null_mut();
    let iid_bytes = IID_IAUTOPLAY_UI.to_bytes();
    let hr = CoCreateInstance(
        clsid.as_ptr(),
        null_mut(),
        CLSCTX_INPROC_SERVER,
        iid_bytes.as_ptr(),
        &mut ui,
    );
    if hr >= 0 && !ui.is_null() {
        if let Ok(release) = crate::misc::combase::interface::method(ui, 2) {
            crate::call_guest8(release, ui as u64, 0, 0, 0, 0, 0, 0, 0);
        }
    }
}

unsafe fn retire_worker_handles(worker: &Arc<WorkerState>, hwnd: usize) {
    let clients = std::mem::take(&mut *worker.clients.lock().unwrap_or_else(|e| e.into_inner()));
    for client in clients {
        client.subscription.remove();
    }
    workers_by_hwnd()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&hwnd);
    {
        let mut slot = active_worker_slot().lock().unwrap_or_else(|e| e.into_inner());
        if slot.as_ref().is_some_and(|cur| Arc::ptr_eq(cur, worker)) {
            *slot = None;
        }
    }
    // Conditional clear: never overwrite a newer HWND written by another owner or reinit.
    let _ = hwnd_scn_atomic().compare_exchange(hwnd, 0, Ordering::AcqRel, Ordering::Acquire);
}

unsafe extern "win64" fn scn_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let hwnd_key = hwnd as usize;
    let worker = workers_by_hwnd()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&hwnd_key)
        .cloned();
    if !worker.as_ref().is_some_and(|w| w.tid.load(Ordering::Acquire) == teb::thread_id()) {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }

    match msg {
        WM_SCN_REGISTER => {
            if let Some(w) = worker {
                handle_change_registration(&w, wparam as HANDLE, lparam as u32)
            } else {
                0
            }
        }
        WM_SCN_DEREGISTER | WM_SCN_DEREGISTER_AND_ACK => {
            if let Some(w) = worker {
                handle_deregister_client(&w, msg, wparam as u32, lparam as u32)
            } else {
                0
            }
        }
        WM_SCN_NOTIFY => handle_notify_event(wparam as HANDLE, lparam as u32),
        WM_SCN_SUSPEND_RESUME => handle_suspend_resume(wparam as HANDLE, lparam as u32),
        WM_SCN_AUTOPLAY_DRIVE => {
            handle_autoplay_drive(hwnd, (wparam as isize) as i32);
            0
        }
        WM_SCN_FLUSH | WM_SCN_NOP | WM_SCN_FLUSH_DELAY => 0,
        wm::NCDESTROY => {
            if let Some(w) = worker {
                retire_worker_handles(&w, hwnd_key);
            }
            PostQuitMessage(0);
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe fn run_worker(worker: Arc<WorkerState>, startup: Arc<StartupSignal>) -> u32 {
    worker.tid.store(teb::thread_id(), Ordering::Release);

    let thread_name = to_wide_z("ChangeNotify");
    let _ = SetThreadDescription(GetCurrentThread(), thread_name.as_ptr());

    let com_hr = CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED);
    if com_hr < 0 {
        startup.finish(Err(err::ERROR_NOT_SUPPORTED));
        return 1;
    }
    let _com_guard = ComInitGuard(com_hr >= 0);

    let hwnd = SHCreateWorkerWindowW(
        wndproc_handle(),
        null_mut(),
        0,
        0,
        0,
        worker.generation as isize,
    );
    if hwnd.is_null() {
        let code = teb::last_error();
        startup.finish(Err(if code != 0 {
            code
        } else {
            err::ERROR_NOT_ENOUGH_MEMORY
        }));
        return 1;
    }

    let hwnd_key = hwnd as usize;
    worker.hwnd.store(hwnd_key, Ordering::Release);
    workers_by_hwnd()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(hwnd_key, Arc::clone(&worker));

    // Exact 5 UIPI filters registered by retail `CChangeNotify::InitializeThread` (`0x180322a91..0x180322b10`).
    for filter_msg in [
        WM_SCN_REGISTER,
        WM_SCN_DEREGISTER,
        WM_SCN_NOTIFY,
        WM_SCN_SUSPEND_RESUME,
        wm::NULL,
    ] {
        let _ = ChangeWindowMessageFilterEx(hwnd, filter_msg, MSGFLT_ALLOW, null_mut());
    }

    // Call `SetShellChangeNotifyWindow` on the owning worker thread so user32 accepts the owner TID.
    // On failure (e.g. a live foreign window on another thread owns the desktop slot), tear down our
    // temporary window without touching the existing global or desktop HWND.
    let mut ready = startup.result.lock().unwrap_or_else(|e| e.into_inner());
    if ready.is_some() || SetShellChangeNotifyWindow(hwnd) == FALSE {
        let code = teb::last_error();
        drop(ready);
        workers_by_hwnd()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&hwnd_key);
        let _ = DestroyWindow(hwnd);
        startup.finish(Err(if code != 0 {
            code
        } else {
            err::ERROR_ACCESS_DENIED
        }));
        return 1;
    }

    {
        let mut slot = active_worker_slot().lock().unwrap_or_else(|e| e.into_inner());
        *slot = Some(Arc::clone(&worker));
    }
    *ready = Some(Ok(hwnd_key));
    startup.cv.notify_all();
    drop(ready);

    let mut msg = MSG::default();
    loop {
        let rc = GetMessageW(&mut msg, null_mut(), 0, 0);
        if rc <= 0 {
            break;
        }
        TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }

    // Retail `CChangeNotify::~CChangeNotify` (`0x18055cb00`): destroy window if still alive
    // (e.g. loop exited via `PostThreadMessageW(tid, WM_QUIT, ...)`), then clean up registered clients.
    if IsWindow(hwnd) != FALSE {
        let _ = DestroyWindow(hwnd);
    }
    retire_worker_handles(&worker, hwnd_key);

    0
}

unsafe fn spawn_scn_worker() -> Result<usize, u32> {
    let generation = NEXT_GENERATION.fetch_add(1, Ordering::Relaxed);
    let worker = Arc::new(WorkerState::new(generation));
    let startup = Arc::new(StartupSignal::new());
    let worker_bg = Arc::clone(&worker);
    let startup_bg = Arc::clone(&startup);

    if crate::thread::spawn(
        Box::new(move || run_worker(worker_bg, startup_bg)),
        0,
        false,
        false,
    )
    .is_err()
    {
        return Err(err::ERROR_NOT_ENOUGH_MEMORY);
    }
    startup.wait()
}

/// `BOOL WINAPI SCNSystemInitialize(void)`
/// (`windows.storage.dll` ordinal `#1001`, Win11 x64 RVA `0x376b20` -> jumps to `#1002`).
pub(super) unsafe extern "win64" fn scn_system_initialize() -> BOOL {
    scn_initialize_desktop()
}

/// `BOOL WINAPI SCNInitializeDesktop(void)`
/// (`windows.storage.dll` ordinal `#1002`, Win11 x64 RVA `0x372920`).
pub(super) unsafe extern "win64" fn scn_initialize_desktop() -> BOOL {
    let cs = super::globals::Global_WindowsStorage_csSCN();
    let _cs_guard = CsGuard::enter(cs);
    let active = active_worker_slot().lock().unwrap_or_else(|e| e.into_inner()).clone();
    if let Some(worker) = active {
        // A subscriber may be servicing a SendMessage from this very worker.
        // Repair the cache without posting back and waiting on that thread.
        if crate::user32::window::refresh_notify_worker(
            worker.hwnd.load(Ordering::Acquire),
            worker.tid.load(Ordering::Acquire),
            wndproc_handle(),
        ) {
            return TRUE;
        }
        teb::set_last_error(err::ERROR_INVALID_WINDOW_HANDLE);
        return FALSE;
    }
    // The guest-writable cache alone cannot designate a worker, even if
    // it names a real window owned by this very thread.
    if !GetShellChangeNotifyWindow().is_null() {
        teb::set_last_error(err::ERROR_ACCESS_DENIED);
        return FALSE;
    }
    match spawn_scn_worker() {
        Ok(_) => TRUE,
        Err(code) => {
            teb::set_last_error(code);
            FALSE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advapi32::{
        RegCloseKey, RegCreateKeyExW, RegDeleteTreeW, RegOverridePredefKey, RegSetValueExW,
    };
    use crate::com::{
        com_add_ref, com_release, qi_helper, register_vtable_once, ComObj, IID_IClassFactory,
        IID_IUnknown,
    };
    use crate::kernel32::memory::LocalFree;
    use crate::kernel32::process::GetCurrentProcessId;
    use crate::kernel32::threads::{
        CloseHandle, GetThreadDescription, OpenThread, WaitForSingleObject,
    };
    use crate::misc::ole32::{CoRegisterClassObject, CoRevokeClassObject};
    use crate::misc::shell32::{SHChangeNotification_Lock, SHChangeNotification_Unlock};
    use crate::misc::shlwapi::{SHAllocShared, SHFreeShared};
    use crate::strings::from_wide;
    use crate::types::{E_NOINTERFACE, E_POINTER, HRESULT, S_OK};
    use crate::user32::{
        class::{RegisterClassW, UnregisterClassW, WNDCLASS},
        input::SetForegroundWindow,
        message::{PeekMessageW, PostThreadMessageW, SendMessageW},
        window::{
            CreateWindowExW, GetClassNameW, GetWindowLongPtrW, GetWindowThreadProcessId,
            IsWindowUnicode, ShowWindow,
        },
        ws, TEST_SERIAL, WNDPROC_HANDLE_DEF_WINDOW_W,
    };
    use std::sync::atomic::AtomicI32;

    const HKU: HANDLE = 0x8000_0003usize as HANDLE;
    const KEY_ALL_ACCESS: u32 = 0x000F_003F;
    const REG_SZ: u32 = 1;
    const PM_REMOVE: u32 = 0x0001;
    const SW_SHOW: i32 = 5;
    const THREAD_QUERY_LIMITED_AND_SYNC: u32 = 0x0010_0800;
    const WAIT_OBJECT_0: u32 = 0;
    const REGCLS_MULTIPLEUSE: u32 = 1;
    const SHCNRF_SHELLLEVEL: i32 = 0x0002;
    const SHCNRF_NEWDELIVERY: i32 = 0x8000;
    const SHCNE_ASSOCCHANGED: i32 = 0x0800_0000;
    const WM_SUB_NOTIFY: u32 = 0x8010;
    const MSGFLTINFO_NONE: u32 = 0;
    const MSGFLTINFO_ALREADYALLOWED_FORWND: u32 = 1;

    static CANCEL_MSG_ID: AtomicU32 = AtomicU32::new(0);
    static DELIVERY: AtomicI32 = AtomicI32::new(0);
    static CANCEL_REPLY: AtomicI32 = AtomicI32::new(0);
    static CANCEL_COUNT: AtomicU32 = AtomicU32::new(0);
    static CANCEL_LAST_DRIVE: AtomicI32 = AtomicI32::new(-1);

    static SHELLUI_HITS: AtomicU32 = AtomicU32::new(0);
    static SHELLUI_WORKER_TID: AtomicU32 = AtomicU32::new(0);

    const TEST_SHELLUI_CLSID: Guid = guid("c7426389-1001-4002-9a3c-55e350372920");
    const TEST_SHELLUI_CLSID_STR: &str = "{c7426389-1001-4002-9a3c-55e350372920}";

    unsafe extern "win64" fn cancel_fg_wndproc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        let cancel_id = CANCEL_MSG_ID.load(Ordering::Acquire);
        if msg == WM_SUB_NOTIFY {
            let mut event = 0;
            let lock = SHChangeNotification_Lock(wparam as HANDLE, lparam as u32, null_mut(), &mut event);
            if !lock.is_null() && SHChangeNotification_Unlock(lock) != FALSE {
                DELIVERY.store(event, Ordering::Release);
            }
            return 0;
        }
        if cancel_id != 0 && msg == cancel_id {
            CANCEL_LAST_DRIVE.store((wparam as isize) as i32, Ordering::Release);
            CANCEL_COUNT.fetch_add(1, Ordering::AcqRel);
            return CANCEL_REPLY.load(Ordering::Acquire) as LRESULT;
        }
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }

    struct DummyUi;
    unsafe extern "win64" fn dummy_ui_qi(
        this: *mut ComObj<DummyUi>,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        qi_helper(this, riid, ppv, &[IID_IUnknown, IID_IAUTOPLAY_UI])
    }

    fn dummy_ui_vtable() -> *const usize {
        static VTBL: OnceLock<[usize; 3]> = OnceLock::new();
        register_vtable_once(&VTBL, || {
            [
                dummy_ui_qi as *const () as usize,
                com_add_ref::<DummyUi> as *const () as usize,
                com_release::<DummyUi> as *const () as usize,
            ]
        })
    }

    struct ShellUiFactory;
    unsafe extern "win64" fn factory_qi(
        this: *mut ComObj<ShellUiFactory>,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        qi_helper(this, riid, ppv, &[IID_IUnknown, IID_IClassFactory])
    }

    unsafe extern "win64" fn factory_create_instance(
        _this: *mut ComObj<ShellUiFactory>,
        outer: *mut c_void,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        if ppv.is_null() {
            return E_POINTER;
        }
        ppv.write_unaligned(null_mut());
        if !outer.is_null() || riid.is_null() {
            return E_NOINTERFACE;
        }
        if riid.read_unaligned() != IID_IAUTOPLAY_UI && riid.read_unaligned() != IID_IUnknown {
            return E_NOINTERFACE;
        }
        SHELLUI_WORKER_TID.store(teb::thread_id(), Ordering::Release);
        SHELLUI_HITS.fetch_add(1, Ordering::AcqRel);
        let ui = ComObj::new(dummy_ui_vtable(), DummyUi);
        ppv.write_unaligned(ui.cast());
        S_OK
    }

    unsafe extern "win64" fn factory_lock_server(
        _this: *mut ComObj<ShellUiFactory>,
        _lock: BOOL,
    ) -> HRESULT {
        S_OK
    }

    fn factory_vtable() -> *const usize {
        static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
        register_vtable_once(&VTBL, || {
            [
                factory_qi as *const () as usize,
                com_add_ref::<ShellUiFactory> as *const () as usize,
                com_release::<ShellUiFactory> as *const () as usize,
                factory_create_instance as *const () as usize,
                factory_lock_server as *const () as usize,
            ]
        })
    }

    struct HklmOverride(Vec<u16>);
    impl HklmOverride {
        unsafe fn install(suffix: &str) -> Self {
            let path = to_wide_z(&format!(
                r"Software\Scn389Tests\{}-{}",
                std::process::id(),
                suffix
            ));
            let mut key: HANDLE = null_mut();
            assert_eq!(
                RegCreateKeyExW(
                    HKU,
                    path.as_ptr(),
                    0,
                    null_mut(),
                    0,
                    KEY_ALL_ACCESS,
                    null_mut(),
                    &mut key,
                    null_mut(),
                ),
                err::ERROR_SUCCESS
            );
            assert_eq!(RegOverridePredefKey(HKEY_LOCAL_MACHINE, key), err::ERROR_SUCCESS);
            let _ = RegCloseKey(key);
            Self(path)
        }
    }
    impl Drop for HklmOverride {
        fn drop(&mut self) {
            unsafe {
                let _ = RegOverridePredefKey(HKEY_LOCAL_MACHINE, null_mut());
                let _ = RegDeleteTreeW(HKU, self.0.as_ptr());
            }
        }
    }

    unsafe fn pump_until(mut cond: impl FnMut() -> bool, max_ms: u64) -> bool {
        let deadline = std::time::Instant::now() + Duration::from_millis(max_ms);
        let mut msg = MSG::default();
        while std::time::Instant::now() < deadline {
            while PeekMessageW(&mut msg, null_mut(), 0, 0, PM_REMOVE) != FALSE {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            if cond() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        cond()
    }

    fn build_change_register_packet(
        hwnd: HWND,
        u_msg: u32,
        ul_id: u32,
        events: i32,
        sources: i32,
    ) -> [u8; SCN_HEADER_SIZE] {
        let mut buf = [0u8; SCN_HEADER_SIZE];
        buf[0x00..0x04].copy_from_slice(&CHANGEREGISTER_SIG.to_le_bytes());
        buf[0x04..0x08].copy_from_slice(&(SCN_HEADER_SIZE as u32).to_le_bytes());
        buf[0x08..0x0C].copy_from_slice(&(SCN_HEADER_SIZE as u32).to_le_bytes());
        buf[0x0C..0x10].copy_from_slice(&(hwnd as isize as i32).to_le_bytes());
        buf[0x10..0x14].copy_from_slice(&u_msg.to_le_bytes());
        buf[0x14..0x18].copy_from_slice(&ul_id.to_le_bytes());
        buf[0x18..0x1C].copy_from_slice(&sources.to_le_bytes());
        buf[0x1C..0x20].copy_from_slice(&events.to_le_bytes());
        buf[0x20..0x24].copy_from_slice(&1i32.to_le_bytes());
        buf[0x28..0x2c].copy_from_slice(&unsafe { GetCurrentProcessId() }.to_le_bytes());
        buf[0x2c..0x30].copy_from_slice(&teb::thread_id().to_le_bytes());
        buf[0x24..0x28].copy_from_slice(&0u32.to_le_bytes());
        buf
    }

    fn build_change_event_packet(l_event: i32, u_flags: u32) -> [u8; SCN_HEADER_SIZE] {
        let mut buf = [0u8; SCN_HEADER_SIZE];
        buf[0x00..0x04].copy_from_slice(&CHANGEEVENT_SIG.to_le_bytes());
        buf[0x04..0x08].copy_from_slice(&(SCN_HEADER_SIZE as u32).to_le_bytes());
        buf[0x08..0x0C].copy_from_slice(&(SCN_HEADER_SIZE as u32).to_le_bytes());
        buf[0x0C..0x10].copy_from_slice(&l_event.to_le_bytes());
        buf[0x10..0x14].copy_from_slice(&u_flags.to_le_bytes());
        buf
    }

    #[test]
    fn scn_lifecycle_autoplay_wire_protocol_and_reinit() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            // Ensure clean initial state.
            let prev = GetShellChangeNotifyWindow();
            if !prev.is_null() && IsWindow(prev) != FALSE {
                let _ = SendMessageW(prev, wm::CLOSE, 0, 0);
            }
            hwnd_scn_atomic().store(0, Ordering::Release);
            assert!(GetShellChangeNotifyWindow().is_null());

            // A live unrelated HWND in the writable cache is not a worker.
            let unrelated = SHCreateWorkerWindowW(
                wndproc_handle(), null_mut(), 0, 0, 0, 0,
            );
            assert!(!unrelated.is_null());
            hwnd_scn_atomic().store(unrelated as usize, Ordering::Release);
            // 1. Initialize via #1001 SCNSystemInitialize.
            assert_eq!(scn_system_initialize(), TRUE);
            let hwnd1 = GetShellChangeNotifyWindow();
            assert_ne!(hwnd1, unrelated);
            assert_eq!(DestroyWindow(unrelated), TRUE);
            assert!(!hwnd1.is_null());
            assert_eq!(hwnd_scn_atomic().load(Ordering::Acquire), hwnd1 as usize);
            assert_eq!(IsWindow(hwnd1), TRUE);
            assert_eq!(IsWindowUnicode(hwnd1), TRUE);
            assert_ne!(GetWindowLongPtrW(hwnd1, 0), 0);

            // Real WorkerW class via SHCreateWorkerWindowW.
            let mut cls = [0u16; 32];
            let n = GetClassNameW(hwnd1, cls.as_mut_ptr(), cls.len() as i32);
            assert!(n > 0);
            assert_eq!(from_wide(cls.as_ptr()), "WorkerW");

            // Dedicated "ChangeNotify" worker thread.
            let mut pid = 0u32;
            let tid1 = GetWindowThreadProcessId(hwnd1, &mut pid);
            assert_eq!(pid, GetCurrentProcessId());
            assert_ne!(tid1, 0);
            assert_ne!(tid1, teb::thread_id());

            let h_thread1 = OpenThread(THREAD_QUERY_LIMITED_AND_SYNC, FALSE, tid1);
            assert!(!h_thread1.is_null());
            let mut desc: *mut u16 = null_mut();
            assert_eq!(GetThreadDescription(h_thread1, &mut desc), S_OK);
            assert!(!desc.is_null());
            assert_eq!(from_wide(desc), "ChangeNotify");
            let _ = LocalFree(desc.cast());

            // Exact 5 UIPI filters registered.
            for msg in [
                WM_SCN_REGISTER,
                WM_SCN_DEREGISTER,
                WM_SCN_NOTIFY,
                WM_SCN_SUSPEND_RESUME,
                wm::NULL,
            ] {
                let mut cfs = [8u32, 0u32];
                assert_eq!(
                    ChangeWindowMessageFilterEx(hwnd1, msg, MSGFLT_ALLOW, cfs.as_mut_ptr()),
                    TRUE
                );
                assert_eq!(cfs[1], MSGFLTINFO_ALREADYALLOWED_FORWND);
            }
            let mut cfs_other = [8u32, 0xFFFF_FFFFu32];
            assert_eq!(
                ChangeWindowMessageFilterEx(hwnd1, 0x0455, MSGFLT_ALLOW, cfs_other.as_mut_ptr()),
                TRUE
            );
            assert_eq!(cfs_other[1], MSGFLTINFO_NONE);

            // 2. Idempotent re-calls & global HWND recovery after stale overwrite.
            assert_eq!(scn_initialize_desktop(), TRUE);
            assert_eq!(GetShellChangeNotifyWindow(), hwnd1);
            hwnd_scn_atomic().store(0xDEADusize, Ordering::Release);
            assert_eq!(scn_initialize_desktop(), TRUE);
            assert_eq!(hwnd_scn_atomic().load(Ordering::Acquire), hwnd1 as usize);
            assert_eq!(GetShellChangeNotifyWindow(), hwnd1);

            // 3. Downstream #1003 SHChangeNotifyAutoplayDrive -> 0x0408 -> QueryCancelAutoPlay + ShellUI.
            let _reg_guard = HklmOverride::install("autoplay");
            let subkey = to_wide_z(AUTOPLAY_SHELLUI_KEY);
            let mut h_ui_key: HANDLE = null_mut();
            assert_eq!(
                RegCreateKeyExW(
                    HKEY_LOCAL_MACHINE,
                    subkey.as_ptr(),
                    0,
                    null_mut(),
                    0,
                    KEY_ALL_ACCESS,
                    null_mut(),
                    &mut h_ui_key,
                    null_mut(),
                ),
                err::ERROR_SUCCESS
            );
            let clsid_w = to_wide_z(TEST_SHELLUI_CLSID_STR);
            assert_eq!(
                RegSetValueExW(
                    h_ui_key,
                    null(),
                    0,
                    REG_SZ,
                    clsid_w.as_ptr().cast::<u8>(),
                    (clsid_w.len() * 2) as u32,
                ),
                err::ERROR_SUCCESS
            );
            let _ = RegCloseKey(h_ui_key);

            let factory = ComObj::new(factory_vtable(), ShellUiFactory);
            let mut cookie = 0u32;
            assert_eq!(
                CoRegisterClassObject(
                    TEST_SHELLUI_CLSID.to_bytes().as_ptr(),
                    factory.cast(),
                    CLSCTX_INPROC_SERVER,
                    REGCLS_MULTIPLEUSE,
                    &mut cookie,
                ),
                S_OK
            );

            let fg_cls_name = to_wide_z("Scn389FgProbe");
            let wc = WNDCLASS {
                style: 0,
                wndproc: register_typed_host_wndproc(cancel_fg_wndproc),
                cls_extra: 0,
                wnd_extra: 0,
                instance: 0,
                icon: 0,
                cursor: 0,
                background: 0,
                menu_name: 0,
                class_name: fg_cls_name.as_ptr() as usize,
            };
            let _ = RegisterClassW(&wc);
            let fg_hwnd = CreateWindowExW(
                0,
                fg_cls_name.as_ptr(),
                fg_cls_name.as_ptr(),
                ws::POPUP | ws::VISIBLE,
                0,
                0,
                16,
                16,
                null_mut(),
                0,
                null_mut(),
                null_mut(),
            );
            assert!(!fg_hwnd.is_null());
            let _ = ShowWindow(fg_hwnd, SW_SHOW);
            assert_eq!(SetForegroundWindow(fg_hwnd), TRUE);

            CANCEL_MSG_ID.store(
                RegisterWindowMessageW(to_wide_z("QueryCancelAutoPlay").as_ptr()),
                Ordering::Release,
            );
            CANCEL_COUNT.store(0, Ordering::Release);
            CANCEL_LAST_DRIVE.store(-1, Ordering::Release);
            CANCEL_REPLY.store(0, Ordering::Release);
            SHELLUI_HITS.store(0, Ordering::Release);
            SHELLUI_WORKER_TID.store(0, Ordering::Release);

            // 3a. Allowed autoplay on D:\ -> both QueryCancelAutoPlay(3) and ShellUI CoCreateInstance fire.
            assert_eq!(
                super::super::scache110::sh_change_notify_autoplay_drive(
                    to_wide_z(r"D:\media").as_ptr()
                ),
                S_OK
            );
            assert!(pump_until(
                || CANCEL_COUNT.load(Ordering::Acquire) == 1
                    && SHELLUI_HITS.load(Ordering::Acquire) == 1,
                3000
            ));
            assert_eq!(CANCEL_LAST_DRIVE.load(Ordering::Acquire), 3);
            assert_eq!(SHELLUI_WORKER_TID.load(Ordering::Acquire), tid1);

            // 3b. Cancelled autoplay on E:\ -> QueryCancelAutoPlay(4) returns 1, ShellUI skipped.
            CANCEL_REPLY.store(1, Ordering::Release);
            assert_eq!(
                super::super::scache110::sh_change_notify_autoplay_drive(
                    to_wide_z(r"E:\disc").as_ptr()
                ),
                S_OK
            );
            assert!(pump_until(|| CANCEL_COUNT.load(Ordering::Acquire) == 2, 3000));
            assert_eq!(CANCEL_LAST_DRIVE.load(Ordering::Acquire), 4);
            let _ = SendMessageW(hwnd1, wm::NULL, 0, 0);
            assert_eq!(SHELLUI_HITS.load(Ordering::Acquire), 1);

            // 3c. Invalid drive (-1) does not prompt.
            assert_eq!(
                super::super::scache110::sh_change_notify_autoplay_drive(null()),
                S_OK
            );
            let _ = SendMessageW(hwnd1, wm::NULL, 0, 0);
            assert_eq!(CANCEL_COUNT.load(Ordering::Acquire), 2);
            assert_eq!(SHELLUI_HITS.load(Ordering::Acquire), 1);

            assert_eq!(DestroyWindow(fg_hwnd), TRUE);
            let _ = UnregisterClassW(fg_cls_name.as_ptr(), null_mut());
            assert_eq!(CoRevokeClassObject(cookie), S_OK);
            let _ = com_release(factory);

            // 4. Downstream CChangeNotify wire messages 0x0401 -> 0x0403 -> 0x0402.
            let sub_cls = to_wide_z("Scn389SubWnd");
            let sub_wc = WNDCLASS {
                style: 0,
                wndproc: register_typed_host_wndproc(cancel_fg_wndproc),
                cls_extra: 0,
                wnd_extra: 0,
                instance: 0,
                icon: 0,
                cursor: 0,
                background: 0,
                menu_name: 0,
                class_name: sub_cls.as_ptr() as usize,
            };
            let _ = RegisterClassW(&sub_wc);
            let sub_hwnd = CreateWindowExW(
                0,
                sub_cls.as_ptr(),
                sub_cls.as_ptr(),
                0,
                0,
                0,
                1,
                1,
                null_mut(),
                0,
                null_mut(),
                null_mut(),
            );
            assert!(!sub_hwnd.is_null());

            let cur_pid = GetCurrentProcessId();
            let reg_pkt = build_change_register_packet(
                sub_hwnd,
                WM_SUB_NOTIFY,
                77,
                SHCNE_ASSOCCHANGED,
                SHCNRF_SHELLLEVEL | SHCNRF_NEWDELIVERY,
            );
            let h_reg = SHAllocShared(reg_pkt.as_ptr().cast(), reg_pkt.len() as u32, cur_pid);
            assert!(!h_reg.is_null());
            assert_eq!(
                SendMessageW(hwnd1, WM_SCN_REGISTER, h_reg as WPARAM, cur_pid as LPARAM),
                77
            );
            assert_eq!(SHFreeShared(h_reg, cur_pid), TRUE);

            let ev_pkt = build_change_event_packet(SHCNE_ASSOCCHANGED, 0);
            let h_ev = SHAllocShared(ev_pkt.as_ptr().cast(), ev_pkt.len() as u32, cur_pid);
            assert!(!h_ev.is_null());
            assert_eq!(
                SendMessageW(hwnd1, WM_SCN_NOTIFY, h_ev as WPARAM, cur_pid as LPARAM),
                1
            );
            assert_eq!(DELIVERY.swap(0, Ordering::AcqRel), SHCNE_ASSOCCHANGED);
            assert!(!crate::handles::get(h_ev).is_some());

            assert_eq!(
                SendMessageW(hwnd1, WM_SCN_DEREGISTER, 77, cur_pid as LPARAM),
                1
            );
            assert_eq!(
                SendMessageW(hwnd1, WM_SCN_DEREGISTER, 77, cur_pid as LPARAM),
                0
            );
            assert_eq!(DestroyWindow(sub_hwnd), TRUE);
            let _ = UnregisterClassW(sub_cls.as_ptr(), null_mut());

            // 5. Teardown via WM_CLOSE and clean reinit via #1002.
            let _ = SendMessageW(hwnd1, wm::CLOSE, 0, 0);
            assert_eq!(IsWindow(hwnd1), FALSE);
            assert!(GetShellChangeNotifyWindow().is_null());
            assert_eq!(hwnd_scn_atomic().load(Ordering::Acquire), 0);
            assert_eq!(WaitForSingleObject(h_thread1, 5000), WAIT_OBJECT_0);
            let _ = CloseHandle(h_thread1);

            assert_eq!(scn_initialize_desktop(), TRUE);
            let hwnd2 = GetShellChangeNotifyWindow();
            assert!(!hwnd2.is_null());
            assert_ne!(hwnd2, hwnd1);
            assert_eq!(hwnd_scn_atomic().load(Ordering::Acquire), hwnd2 as usize);

            // Teardown via PostThreadMessageW(WM_QUIT).
            let tid2 = GetWindowThreadProcessId(hwnd2, null_mut());
            let h_thread2 = OpenThread(THREAD_QUERY_LIMITED_AND_SYNC, FALSE, tid2);
            assert!(!h_thread2.is_null());
            assert_eq!(PostThreadMessageW(tid2, wm::QUIT, 0, 0), TRUE);
            assert_eq!(WaitForSingleObject(h_thread2, 5000), WAIT_OBJECT_0);
            let _ = CloseHandle(h_thread2);
            assert_eq!(IsWindow(hwnd2), FALSE);
            assert!(GetShellChangeNotifyWindow().is_null());
            assert_eq!(hwnd_scn_atomic().load(Ordering::Acquire), 0);
        }
    }

    #[test]
    fn scn_respects_foreign_owner_without_overwriting_global_or_desktop() {
        let _serial = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let prev = GetShellChangeNotifyWindow();
            if !prev.is_null() && IsWindow(prev) != FALSE {
                let _ = SendMessageW(prev, wm::CLOSE, 0, 0);
            }
            hwnd_scn_atomic().store(0, Ordering::Release);

            // Spawn a foreign owner thread that registers its own window via SetShellChangeNotifyWindow.
            let ready = Arc::new((Mutex::new(None::<usize>), Condvar::new()));
            let stop = Arc::new((Mutex::new(false), Condvar::new()));
            let ready_bg = Arc::clone(&ready);
            let stop_bg = Arc::clone(&stop);

            let foreign_thread = std::thread::spawn(move || {
                let cls = to_wide_z("Scn389ForeignOwner");
                let wc = WNDCLASS {
                    style: 0,
                    wndproc: WNDPROC_HANDLE_DEF_WINDOW_W,
                    cls_extra: 0,
                    wnd_extra: 0,
                    instance: 0,
                    icon: 0,
                    cursor: 0,
                    background: 0,
                    menu_name: 0,
                    class_name: cls.as_ptr() as usize,
                };
                let _ = RegisterClassW(&wc);
                let hwnd = CreateWindowExW(
                    0,
                    cls.as_ptr(),
                    cls.as_ptr(),
                    0,
                    0,
                    0,
                    1,
                    1,
                    null_mut(),
                    0,
                    null_mut(),
                    null_mut(),
                );
                assert!(!hwnd.is_null());
                assert_eq!(SetShellChangeNotifyWindow(hwnd), TRUE);
                {
                    let (m, cv) = &*ready_bg;
                    *m.lock().unwrap() = Some(hwnd as usize);
                    cv.notify_all();
                }
                {
                    let (m, cv) = &*stop_bg;
                    let mut done = m.lock().unwrap();
                    while !*done {
                        done = cv.wait(done).unwrap();
                    }
                }
                assert_eq!(DestroyWindow(hwnd), TRUE);
                let _ = UnregisterClassW(cls.as_ptr(), null_mut());
            });

            let foreign_hwnd = {
                let (m, cv) = &*ready;
                let mut g = m.lock().unwrap();
                while g.is_none() {
                    g = cv.wait(g).unwrap();
                }
                g.unwrap() as HWND
            };

            // Calling SCNInitializeDesktop on a non-owning thread must fail with ACCESS_DENIED
            // and leave both desktop and global slots intact.
            assert_eq!(scn_initialize_desktop(), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);
            assert_eq!(GetShellChangeNotifyWindow(), foreign_hwnd);
            assert_eq!(
                hwnd_scn_atomic().load(Ordering::Acquire),
                foreign_hwnd as usize
            );

            // Even if global slot is cleared while foreign_hwnd owns the desktop slot,
            // SCNInitializeDesktop must fail cleanly without leaking or clobbering.
            hwnd_scn_atomic().store(0, Ordering::Release);
            assert_eq!(scn_initialize_desktop(), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);
            assert_eq!(GetShellChangeNotifyWindow(), foreign_hwnd);
            assert_eq!(hwnd_scn_atomic().load(Ordering::Acquire), 0);

            {
                let (m, cv) = &*stop;
                *m.lock().unwrap() = true;
                cv.notify_all();
            }
            foreign_thread.join().unwrap();
            assert!(GetShellChangeNotifyWindow().is_null());

            // Once foreign window is destroyed, SCNSystemInitialize succeeds.
            assert_eq!(scn_system_initialize(), TRUE);
            let own = GetShellChangeNotifyWindow();
            assert!(!own.is_null());
            let _ = SendMessageW(own, wm::CLOSE, 0, 0);
            assert!(GetShellChangeNotifyWindow().is_null());
        }
    }
}
