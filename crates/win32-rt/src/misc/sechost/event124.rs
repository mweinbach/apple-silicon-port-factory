//! Retail-verified guest-local ETW consumer and SCM/Svchost `sechost.dll` exports
//! replacing Wine 12 stub declarations in `db/wine12_exports.tsv`:
//! - `EtwQueryRealtimeConsumer`
//! - `I_RegisterSvchostNotificationCallback`
//! - `I_ScPnPGetServiceName`
//!
//! # Static verification summary
//! Verified via read-only `xcrun llvm-objdump` / PDB TPI & public symbol inspection against:
//! - Microsoft x64 `sechost.dll` 10.0.19041.388
//!   (`sha256: 2653af8a97d2fd52ce8e699c93337b84f893ab08ccfc71deb3a0794c88bd1e59`,
//!   PDB `sechost.pdb` `A1DE0D4E5AA82084794C17F9613F39551`, ImageBase `0x180000000`):
//!   - `EtwQueryRealtimeConsumer` (ord `#98`, RVA `0x4ad60`)
//!   - `I_RegisterSvchostNotificationCallback` (ord `#115`, RVA `0xe760`)
//!   - `I_ScPnPGetServiceName` (ord `#118`, RVA `0xaa40`)
//! - Microsoft x64 `sechost.dll` 10.0.26100
//!   (`sha256: 5e7c073ce6e78e776e4f1d03563a63041e7deb2b843d95353cabe11f782511b1`,
//!   PDB `sechost.pdb` `FC10CFF8C964AA203297E678FB42F3D21`, ImageBase `0x180000000`):
//!   - `EtwQueryRealtimeConsumer` (internal symbol RVA `0x52af0`, identical logic with
//!     `_TRACELOG_CONTEXT` offsets `0x298`/`0x29c`)
//!   - `I_RegisterSvchostNotificationCallback` (ord `#1128`, RVA `0x27340`; stores callback in
//!     `g_NotificationCallback` at `0x9d808`, dispatched in `ScDispatcherLoop` at `0xf640` on
//!     `SERVICE_CONTROL_LOWRESOURCES = 0x60`)
//!   - `I_ScPnPGetServiceName` (ord `#1131`, RVA `0x26e50`, calls `StringCchCopyW` at `0xc75c`)
//! - Microsoft x64 `ntoskrnl.exe` 10.0.19041.329
//!   (PDB `ntkrnlmp.pdb` `BBED7C2955FBE4522AAA23F4B8677AD91`, ImageBase `0x140000000`):
//!   - `_ETW_REALTIME_CONSUMER` (`+0x88 EventsLostCount: PULONG`, `+0x90 BuffersLostCount: PULONG`)
//!   - `EtwpRealtimeConnect` (`0x709098`): binds connect struct `+0x38` (`&ctx->0x288`) ->
//!     `EventsLostCount` and `+0x40` (`&ctx->0x28c`) -> `BuffersLostCount`
//!   - `EtwpRealtimeInjectEtwBuffer` (`0x699abc`): writes `_WMI_LOGGER_CONTEXT+0x100`
//!     (`EventsLost`) and `+0x114` (`RealTimeBuffersLost`) to those user counters
//! - Microsoft x64 `svchost.exe` 10.0.26100.1150
//!   (`sha256: 324451797ac909a4dd40c7a2f7347ef91f6b7c786941ad5035f609c0fc15edaa`,
//!   PDB `svchost.pdb` `407F24F98482118F2D013494BA8941711`, ImageBase `0x140000000`):
//!   - `SvcHostMain` (`0x1b35`) registers `SvcHostNotificationCallback` (`0x6aa0`), which checks
//!     `dwNotificationCode == 0x60` and calls `LowResourceNotificationCallback` (`0x74f4`) taking
//!     `(LPCWSTR lpServiceName, PSC_SVCHOST_NOTIFICATION pNotification)`.
//!
//! # Verified contracts
//! - `EtwQueryRealtimeConsumer(TRACEHANDLE, PULONG EventsLostCount, PULONG BuffersLostCount) -> ULONG`:
//!   - Rejects `0` and `u64::MAX` (`INVALID_PROCESSTRACE_HANDLE`) with `ERROR_INVALID_HANDLE` (`6`)
//!     before checking output pointers (exact retail order at `0x18004ad6f..0x18004ad8c`).
//!   - Rejects NULL output pointers with `ERROR_INVALID_PARAMETER` (`87`).
//!   - Resolves the live real-time consumer record in `advapi32::etw`; returns
//!     `ERROR_INVALID_HANDLE` if absent, closing, or not `PROCESS_TRACE_MODE_REAL_TIME` (`0x100`).
//!   - Revalidates both output pointers (`guest_io_accessible`, 4 bytes each, writable) before
//!     writing either counter via unaligned-safe `write_guest_io_bytes`.
//! - `I_ScPnPGetServiceName(SERVICE_STATUS_HANDLE, LPWSTR, DWORD cchServiceName) -> DWORD`:
//!   - Resolves the live guest `ServiceStatusHandleObj` via `advapi32::service_status_handle_name`;
//!     returns `ERROR_SERVICE_NOT_IN_EXE` (`1083` = `0x43b`) if unknown, wrong handle type, or
//!     deleted.
//!   - Matches retail `StringCchCopyW` (`0x18000c75c`): `cch == 0` returns `ERROR_SUCCESS` without
//!     touching the output buffer; `cch > 0x7fff_ffff` writes a single NUL WCHAR; otherwise copies
//!     up to `cch - 1` WCHARs plus trailing NUL and returns `ERROR_SUCCESS`.
//!   - Validates output writability via `guest_io_accessible` and commits via `write_guest_io_bytes`.
//! - `I_RegisterSvchostNotificationCallback(PFN_SC_SVCHOST_NOTIFICATION_CALLBACK) -> DWORD`:
//!   - Stores a validated guest callback (or `0` to clear) in `SVCHOST_NOTIFICATION_CALLBACK` and
//!     returns `ERROR_SUCCESS`; rejects non-null invalid/non-executable pointers with
//!     `ERROR_INVALID_PARAMETER` without overwriting an active registration.
//!   - Wired into `advapi32::ControlService` for `SERVICE_CONTROL_LOWRESOURCES` (`0x60`) via
//!     `should_forward_low_resources`: invokes the callback with no locks held, live
//!     `ullAvailableMemory` from `sysinfo::available_physical_memory()`, and thread-local
//!     reentrancy protection, forwarding `0x60` to the service handler iff `rc == 0 && bForward != 0`.
//!
//! # Scope and limits
//! - Strictly guest-local: inspects only in-process guest ETW consumer records, guest SCM
//!   status handles/control dispatch, and guest physical memory status.
//! - Requires minimal shared hooks in `advapi32/etw.rs` (`query_realtime_consumer`),
//!   `advapi32.rs` (`service_status_handle_name` + `ControlService` `0x60` hook), and
//!   `misc/sechost.rs` (`mod event124` + `// @exports`).
//! SPDX-License-Identifier: LGPL-2.1-or-later

use crate::advapi32::{query_realtime_consumer, service_status_handle_name};
use crate::kernel32::{memory, sysinfo, threadpool};
use crate::types::err::{
    ERROR_INVALID_HANDLE, ERROR_INVALID_PARAMETER, ERROR_NOACCESS, ERROR_SUCCESS,
};
use crate::types::HANDLE;
use std::cell::Cell;
use std::sync::atomic::{AtomicUsize, Ordering};

const ERROR_SERVICE_NOT_IN_EXE: u32 = 1083;
const SERVICE_CONTROL_LOWRESOURCES: u32 = 0x60;
const STRSAFE_MAX_CCH: u32 = 0x7fff_ffff;

/// Retail 16-byte `_SC_SVCHOST_NOTIFICATION` structure passed to `g_NotificationCallback`
/// (`sechost.dll!ScDispatcherLoop` `0x18000f650`, `svchost.exe!LowResourceNotificationCallback`
/// `0x1400074f4`).
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct ScSvchostNotification {
    ull_available_memory: u64,
    b_forward_control: u32,
    reserved: u32,
}

const _: () = assert!(std::mem::size_of::<ScSvchostNotification>() == 16);

static SVCHOST_NOTIFICATION_CALLBACK: AtomicUsize = AtomicUsize::new(0);

thread_local! {
    static SVCHOST_NOTIFY_ACTIVE: Cell<bool> = const { Cell::new(false) };
}

struct ReentrancyGuard;
impl Drop for ReentrancyGuard {
    fn drop(&mut self) {
        SVCHOST_NOTIFY_ACTIVE.with(|active| active.set(false));
    }
}

/// `sechost.dll!EtwQueryRealtimeConsumer`
/// (`sechost.dll` 10.0.19041.388 ord `#98`, RVA `0x4ad60`; 10.0.26100 internal RVA `0x52af0`).
pub unsafe extern "win64" fn EtwQueryRealtimeConsumer(
    trace_handle: u64,
    events_lost_count: *mut u32,
    buffers_lost_count: *mut u32,
) -> u32 {
    if trace_handle == 0 || trace_handle == u64::MAX {
        return ERROR_INVALID_HANDLE;
    }
    if events_lost_count.is_null() || buffers_lost_count.is_null() {
        return ERROR_INVALID_PARAMETER;
    }

    let (events_lost, buffers_lost) = match query_realtime_consumer(trace_handle) {
        Ok(counts) => counts,
        Err(code) => return code,
    };

    // Pin and revalidate both guest outputs before committing either counter so a
    // bad second pointer never leaves the first output partially mutated.
    if !memory::guest_io_accessible(events_lost_count as usize, 4, true)
        || !memory::guest_io_accessible(buffers_lost_count as usize, 4, true)
    {
        return ERROR_NOACCESS;
    }
    if memory::write_guest_io_bytes(events_lost_count.cast(), &events_lost.to_le_bytes()).is_err() {
        return ERROR_NOACCESS;
    }
    if memory::write_guest_io_bytes(buffers_lost_count.cast(), &buffers_lost.to_le_bytes()).is_err()
    {
        return ERROR_NOACCESS;
    }
    ERROR_SUCCESS
}

/// `sechost.dll!I_ScPnPGetServiceName`
/// (`sechost.dll` 10.0.26100 ord `#1131`, RVA `0x26e50`; 10.0.19041.388 ord `#118`, RVA `0xaa40`).
pub unsafe extern "win64" fn I_ScPnPGetServiceName(
    h_service_status: HANDLE,
    lp_service_name: *mut u16,
    cch_service_name: u32,
) -> u32 {
    if h_service_status.is_null() {
        return ERROR_SERVICE_NOT_IN_EXE;
    }
    let Some(name) = service_status_handle_name(h_service_status) else {
        return ERROR_SERVICE_NOT_IN_EXE;
    };

    // Retail StringCchCopyW (0x18000c75c) leaves destination untouched when cch == 0,
    // and I_ScPnPGetServiceName unconditionally returns ERROR_SUCCESS once the handle resolves.
    if cch_service_name == 0 {
        return ERROR_SUCCESS;
    }
    if lp_service_name.is_null() {
        return ERROR_INVALID_PARAMETER;
    }

    if cch_service_name > STRSAFE_MAX_CCH {
        if !memory::guest_io_accessible(lp_service_name as usize, 2, true) {
            return ERROR_NOACCESS;
        }
        return if memory::write_guest_io_bytes(lp_service_name.cast(), &[0u8; 2]).is_ok() {
            ERROR_SUCCESS
        } else {
            ERROR_NOACCESS
        };
    }

    let max_chars = (cch_service_name as usize) - 1;
    let units: Vec<u16> = name.encode_utf16().take(max_chars).collect();
    let mut out = Vec::with_capacity((units.len() + 1) * 2);
    for u in units {
        out.extend_from_slice(&u.to_le_bytes());
    }
    out.extend_from_slice(&0u16.to_le_bytes());

    if !memory::guest_io_accessible(lp_service_name as usize, out.len(), true) {
        return ERROR_NOACCESS;
    }
    if memory::write_guest_io_bytes(lp_service_name.cast(), &out).is_err() {
        return ERROR_NOACCESS;
    }
    ERROR_SUCCESS
}

/// `sechost.dll!I_RegisterSvchostNotificationCallback`
/// (`sechost.dll` 10.0.26100 ord `#1128`, RVA `0x27340`; 10.0.19041.388 ord `#115`, RVA `0xe760`).
pub unsafe extern "win64" fn I_RegisterSvchostNotificationCallback(callback: usize) -> u32 {
    if callback != 0 && !threadpool::valid_callback(callback) {
        return ERROR_INVALID_PARAMETER;
    }
    SVCHOST_NOTIFICATION_CALLBACK.store(callback, Ordering::Release);
    ERROR_SUCCESS
}

/// Shared dispatch hook invoked by `advapi32::ControlService` when delivering
/// `SERVICE_CONTROL_LOWRESOURCES` (`0x60`) to an active guest service.
///
/// Caller MUST NOT hold any `advapi32` / SCM locks across this call.
/// Returns `true` if control `0x60` should be forwarded to the service's control
/// handler (either no svchost callback is registered, or the callback returned
/// `ERROR_SUCCESS` and set `bForwardControl != 0`).
pub(crate) unsafe fn should_forward_low_resources(service_name: &str) -> bool {
    let callback = SVCHOST_NOTIFICATION_CALLBACK.load(Ordering::Acquire);
    if callback == 0 {
        return true;
    }
    if !threadpool::valid_callback(callback) {
        log::warn!(
            "sechost: registered svchost notification callback {callback:#x} is no longer executable"
        );
        return false;
    }
    let already_active = SVCHOST_NOTIFY_ACTIVE.with(|active| {
        if active.get() {
            true
        } else {
            active.set(true);
            false
        }
    });
    if already_active {
        log::warn!("sechost: suppressing re-entrant svchost low-resource notification");
        return false;
    }
    let _reentrancy_guard = ReentrancyGuard;

    let wname: Vec<u16> = service_name
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let mut notif = ScSvchostNotification {
        ull_available_memory: sysinfo::available_physical_memory(),
        b_forward_control: 0,
        reserved: 0,
    };

    let rc = crate::call_guest8(
        callback,
        SERVICE_CONTROL_LOWRESOURCES as u64,
        wname.as_ptr() as u64,
        (&raw mut notif) as u64,
        0,
        0,
        0,
        0,
        0,
    ) as u32;

    rc == ERROR_SUCCESS && notif.b_forward_control != 0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advapi32::{
        CloseServiceHandle, CloseTrace, ControlService, CreateServiceW, DeleteService,
        EnableTraceEx2, EventRegister, EventUnregister, EventWriteTransfer, OpenSCManagerW,
        OpenTraceW, ProcessTrace, QueryServiceStatus, RegisterServiceCtrlHandlerExW,
        SetServiceStatus, StartServiceCtrlDispatcherW, StartTraceW, StopTraceW, SERVICE_STATUS,
        SERVICE_TABLE_ENTRYW,
    };
    use crate::kernel32::memory::{
        VirtualAlloc, VirtualFree, VirtualProtect, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE,
        PAGE_NOACCESS, PAGE_READONLY, PAGE_READWRITE,
    };
    use crate::kernel32::threads::{CloseHandle, CreateEventW, SetEvent, WaitForSingleObject};
    use crate::types::err::{ERROR_MORE_DATA, ERROR_NOT_ENOUGH_MEMORY, ERROR_NOT_SUPPORTED};
    use crate::types::{FALSE, TRUE};
    use std::ffi::c_void;
    use std::ptr::{null, null_mut};
    use std::sync::atomic::{AtomicU32, AtomicU64};
    use std::sync::{LazyLock, Mutex};

    const PAGE_STRIDE: usize = 0x4000;
    const SC_MANAGER_ALL_ACCESS: u32 = 0x000F_003F;
    const SERVICE_ALL_ACCESS: u32 = 0x000F_01FF;
    const SERVICE_WIN32_OWN_PROCESS: u32 = 0x0000_0010;
    const SERVICE_DEMAND_START: u32 = 3;
    const SERVICE_ERROR_NORMAL: u32 = 1;
    const SERVICE_STOPPED: u32 = 1;
    const SERVICE_RUNNING: u32 = 4;
    const SERVICE_CONTROL_STOP: u32 = 1;
    const SERVICE_ACCEPT_STOP: u32 = 1;
    const TRACE_REALTIME: u32 = 0x100;
    const TRACE_EVENT_RECORD: u32 = 0x1000_0000;

    static TEST_LOCK: LazyLock<Mutex<()>> = LazyLock::new(Mutex::default);

    struct SvchostCallbackGuard;
    impl Drop for SvchostCallbackGuard {
        fn drop(&mut self) {
            unsafe {
                let _ = I_RegisterSvchostNotificationCallback(0);
            }
        }
    }

    struct VmPages {
        noaccess: *mut u8,
        readonly: *mut u8,
        straddle: *mut u8,
    }

    impl VmPages {
        unsafe fn new() -> Self {
            let noaccess = VirtualAlloc(
                null_mut(),
                PAGE_STRIDE,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_NOACCESS,
            )
            .cast::<u8>();
            let readonly = VirtualAlloc(
                null_mut(),
                PAGE_STRIDE,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_READWRITE,
            )
            .cast::<u8>();
            let straddle = VirtualAlloc(
                null_mut(),
                PAGE_STRIDE * 2,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_READWRITE,
            )
            .cast::<u8>();
            assert!(!noaccess.is_null() && !readonly.is_null() && !straddle.is_null());
            let mut old = 0u32;
            assert_eq!(
                VirtualProtect(readonly.cast(), PAGE_STRIDE, PAGE_READONLY, &mut old),
                TRUE
            );
            assert_eq!(
                VirtualProtect(
                    straddle.add(PAGE_STRIDE).cast(),
                    PAGE_STRIDE,
                    PAGE_NOACCESS,
                    &mut old,
                ),
                TRUE
            );
            Self {
                noaccess,
                readonly,
                straddle,
            }
        }
    }

    impl Drop for VmPages {
        fn drop(&mut self) {
            unsafe {
                let _ = VirtualFree(self.straddle.cast(), 0, MEM_RELEASE);
                let _ = VirtualFree(self.readonly.cast(), 0, MEM_RELEASE);
                let _ = VirtualFree(self.noaccess.cast(), 0, MEM_RELEASE);
            }
        }
    }

    fn wide_z(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    unsafe fn wr_u32(dst: *mut u8, offset: usize, val: u32) {
        dst.add(offset).cast::<u32>().write_unaligned(val);
    }

    unsafe fn wr_u64(dst: *mut u8, offset: usize, val: u64) {
        dst.add(offset).cast::<u64>().write_unaligned(val);
    }

    unsafe fn rd_u32(src: *const u8, offset: usize) -> u32 {
        src.add(offset).cast::<u32>().read_unaligned()
    }

    fn make_etw_props(buf: &mut [u8], buffer_kb: u32, min_bufs: u32, max_bufs: u32) -> *mut u8 {
        buf.fill(0);
        let p = buf.as_mut_ptr();
        unsafe {
            wr_u32(p, 0, buf.len() as u32); // Wnode.BufferSize
            wr_u32(p, 44, 0x0002_0000); // WNODE_FLAG_TRACED_GUID
            wr_u32(p, 48, buffer_kb);
            wr_u32(p, 52, min_bufs);
            wr_u32(p, 56, max_bufs);
            wr_u32(p, 64, TRACE_REALTIME);
            wr_u32(p, 116, 120); // LoggerNameOffset
        }
        p
    }

    static ETW_CB_CONSUMER: AtomicU64 = AtomicU64::new(0);
    static ETW_CB_HITS: AtomicU32 = AtomicU32::new(0);
    static ETW_CB_QUERY_RC: AtomicU32 = AtomicU32::new(u32::MAX);
    static ETW_CB_EVENTS_LOST: AtomicU32 = AtomicU32::new(0);
    static ETW_CB_BUFFERS_LOST: AtomicU32 = AtomicU32::new(0);

    unsafe extern "win64" fn etw_reentrant_record_cb(
        _record: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
    ) -> u64 {
        ETW_CB_HITS.fetch_add(1, Ordering::SeqCst);
        let handle = ETW_CB_CONSUMER.load(Ordering::SeqCst);
        let mut ev_lost = u32::MAX;
        let mut buf_lost = u32::MAX;
        let rc = EtwQueryRealtimeConsumer(handle, &mut ev_lost, &mut buf_lost);
        ETW_CB_QUERY_RC.store(rc, Ordering::SeqCst);
        ETW_CB_EVENTS_LOST.store(ev_lost, Ordering::SeqCst);
        ETW_CB_BUFFERS_LOST.store(buf_lost, Ordering::SeqCst);
        0
    }

    #[test]
    fn etw_query_realtime_consumer_tracks_live_drops_reentrancy_and_guards() {
        let _serial = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            // Exact Win64 ABI verification for all three exports.
            let f_etw: unsafe extern "win64" fn(u64, *mut u32, *mut u32) -> u32 =
                EtwQueryRealtimeConsumer;
            let f_pnp: unsafe extern "win64" fn(HANDLE, *mut u16, u32) -> u32 =
                I_ScPnPGetServiceName;
            let f_svc: unsafe extern "win64" fn(usize) -> u32 =
                I_RegisterSvchostNotificationCallback;
            assert_eq!(
                crate::lookup("sechost.dll", "EtwQueryRealtimeConsumer"),
                Some(f_etw as *const ())
            );
            assert_eq!(
                crate::lookup("sechost.dll", "I_ScPnPGetServiceName"),
                Some(f_pnp as *const ())
            );
            assert_eq!(
                crate::lookup("sechost.dll", "I_RegisterSvchostNotificationCallback"),
                Some(f_svc as *const ())
            );

            let pages = VmPages::new();

            // Retail validation order: handle 0 / INVALID_PROCESSTRACE_HANDLE checked before NULL outputs.
            assert_eq!(
                EtwQueryRealtimeConsumer(0, null_mut(), null_mut()),
                ERROR_INVALID_HANDLE
            );
            assert_eq!(
                EtwQueryRealtimeConsumer(u64::MAX, null_mut(), null_mut()),
                ERROR_INVALID_HANDLE
            );
            let mut ev_lost = 0xDEAD_BEEFu32;
            let mut buf_lost = 0xCAFE_BABEu32;
            assert_eq!(
                EtwQueryRealtimeConsumer(1, null_mut(), &mut buf_lost),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                EtwQueryRealtimeConsumer(1, &mut ev_lost, null_mut()),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                EtwQueryRealtimeConsumer(0x1234, &mut ev_lost, &mut buf_lost),
                ERROR_INVALID_HANDLE
            );
            assert_eq!((ev_lost, buf_lost), (0xDEAD_BEEF, 0xCAFE_BABE));

            // Start a real-time ETW session with 4 KiB buffers x 2 max (8 KiB total queue capacity).
            let mut props_buf = [0u8; 320];
            let props = make_etw_props(&mut props_buf, 4, 2, 2);
            let session_name = wide_z("Event124RealtimeSession");
            let mut session = 0u64;
            assert_eq!(StartTraceW(&mut session, session_name.as_ptr(), props), 0);
            assert_ne!(session, 0);

            // Passing a session handle (not a consumer handle) fails with ERROR_INVALID_HANDLE.
            assert_eq!(
                EtwQueryRealtimeConsumer(session, &mut ev_lost, &mut buf_lost),
                ERROR_INVALID_HANDLE
            );

            let guid = crate::misc::new_guid();
            let mut provider = 0u64;
            assert_eq!(
                EventRegister(guid.as_ptr(), null(), null_mut(), &mut provider),
                0
            );
            assert_eq!(
                EnableTraceEx2(session, guid.as_ptr(), 1, 5, 1, 0, 0, null()),
                0
            );

            let cb_addr = etw_reentrant_record_cb as *const () as usize;
            crate::register_native_va(cb_addr as u64, cb_addr);

            let mut logfile = [0u8; 448];
            let lf = logfile.as_mut_ptr();
            wr_u64(lf, 8, session_name.as_ptr() as u64);
            wr_u32(lf, 28, TRACE_REALTIME | TRACE_EVENT_RECORD);
            wr_u64(lf, 424, cb_addr as u64);
            let consumer = OpenTraceW(lf);
            assert_ne!(consumer, u64::MAX);

            // Initial counts via unaligned output buffers (+1 and +5).
            let mut unaligned = [0xAAu8; 16];
            assert_eq!(
                EtwQueryRealtimeConsumer(
                    consumer,
                    unaligned.as_mut_ptr().add(1).cast(),
                    unaligned.as_mut_ptr().add(5).cast(),
                ),
                ERROR_SUCCESS
            );
            assert_eq!(rd_u32(unaligned.as_ptr(), 1), 0);
            assert_eq!(rd_u32(unaligned.as_ptr(), 5), 0);
            assert_eq!((unaligned[0], unaligned[9]), (0xAA, 0xAA));

            // 1) Oversized event (> 4096 - 72 bytes) increments EventsLost only, not BuffersLost.
            let mut desc = [0u8; 16];
            desc[4] = 4; // Level = Info
            desc[8] = 1; // Keyword = 1
            let big_payload = vec![0x5Au8; 4000];
            let mut data_desc = [0u8; 16];
            wr_u64(data_desc.as_mut_ptr(), 0, big_payload.as_ptr() as u64);
            wr_u32(data_desc.as_mut_ptr(), 8, big_payload.len() as u32);
            assert_eq!(
                EventWriteTransfer(
                    provider,
                    desc.as_ptr().cast(),
                    null(),
                    null(),
                    1,
                    data_desc.as_ptr().cast(),
                ),
                ERROR_MORE_DATA
            );
            assert_eq!(
                EtwQueryRealtimeConsumer(consumer, &mut ev_lost, &mut buf_lost),
                ERROR_SUCCESS
            );
            assert_eq!((ev_lost, buf_lost), (1, 0));

            // 2) Fill 8 KiB consumer queue (two 3080-byte records succeed, third overflows -> both counters advance).
            let med_payload = vec![0x33u8; 3000];
            wr_u64(data_desc.as_mut_ptr(), 0, med_payload.as_ptr() as u64);
            wr_u32(data_desc.as_mut_ptr(), 8, med_payload.len() as u32);
            assert_eq!(
                EventWriteTransfer(
                    provider,
                    desc.as_ptr().cast(),
                    null(),
                    null(),
                    1,
                    data_desc.as_ptr().cast(),
                ),
                0
            );
            assert_eq!(
                EventWriteTransfer(
                    provider,
                    desc.as_ptr().cast(),
                    null(),
                    null(),
                    1,
                    data_desc.as_ptr().cast(),
                ),
                0
            );
            assert_eq!(
                EventWriteTransfer(
                    provider,
                    desc.as_ptr().cast(),
                    null(),
                    null(),
                    1,
                    data_desc.as_ptr().cast(),
                ),
                ERROR_NOT_ENOUGH_MEMORY
            );
            assert_eq!(
                EtwQueryRealtimeConsumer(consumer, &mut ev_lost, &mut buf_lost),
                ERROR_SUCCESS
            );
            assert_eq!((ev_lost, buf_lost), (2, 1));

            // Aliased output pointers follow retail write order (EventsLost then BuffersLost).
            let mut aliased = 0x7777_7777u32;
            assert_eq!(
                EtwQueryRealtimeConsumer(consumer, &mut aliased, &mut aliased),
                ERROR_SUCCESS
            );
            assert_eq!(aliased, 1);

            // Guard-page checks: bad second pointer must not mutate the first output.
            let mut sentinel = 0x1122_3344u32;
            assert_eq!(
                EtwQueryRealtimeConsumer(consumer, pages.noaccess.cast(), &mut sentinel),
                ERROR_NOACCESS
            );
            assert_eq!(
                EtwQueryRealtimeConsumer(consumer, &mut sentinel, pages.readonly.cast()),
                ERROR_NOACCESS
            );
            assert_eq!(sentinel, 0x1122_3344);
            let straddle_out = pages.straddle.add(PAGE_STRIDE - 2);
            straddle_out.write(0xEE);
            straddle_out.add(1).write(0xDD);
            assert_eq!(
                EtwQueryRealtimeConsumer(consumer, &mut sentinel, straddle_out.cast()),
                ERROR_NOACCESS
            );
            assert_eq!(sentinel, 0x1122_3344);
            assert_eq!((straddle_out.read(), straddle_out.add(1).read()), (0xEE, 0xDD));

            // Stop session before ProcessTrace so ProcessTrace drains queued records and returns.
            // Re-entrant EtwQueryRealtimeConsumer inside EventRecordCallback must succeed without deadlock.
            assert_eq!(StopTraceW(session, null(), props), 0);
            assert_eq!(
                EtwQueryRealtimeConsumer(consumer, &mut ev_lost, &mut buf_lost),
                ERROR_SUCCESS
            );
            assert_eq!((ev_lost, buf_lost), (2, 1));

            ETW_CB_CONSUMER.store(consumer, Ordering::SeqCst);
            ETW_CB_HITS.store(0, Ordering::SeqCst);
            ETW_CB_QUERY_RC.store(u32::MAX, Ordering::SeqCst);
            assert_eq!(ProcessTrace(&consumer, 1, null(), null()), 0);
            assert_eq!(ETW_CB_HITS.load(Ordering::SeqCst), 2);
            assert_eq!(ETW_CB_QUERY_RC.load(Ordering::SeqCst), ERROR_SUCCESS);
            assert_eq!(ETW_CB_EVENTS_LOST.load(Ordering::SeqCst), 2);
            assert_eq!(ETW_CB_BUFFERS_LOST.load(Ordering::SeqCst), 1);

            // Closed consumer returns ERROR_INVALID_HANDLE.
            assert_eq!(CloseTrace(consumer), 0);
            assert_eq!(
                EtwQueryRealtimeConsumer(consumer, &mut ev_lost, &mut buf_lost),
                ERROR_INVALID_HANDLE
            );
            assert_eq!(EventUnregister(provider), 0);
        }
    }

    unsafe extern "win64" fn noop_ctrl_handler(
        _ctrl: u32,
        _ev: u32,
        _data: *const u8,
        _ctx: usize,
    ) -> u32 {
        ERROR_SUCCESS
    }

    #[test]
    fn pnp_get_service_name_tracks_live_status_handles_truncation_and_guards() {
        let _serial = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let pages = VmPages::new();
            let scm = OpenSCManagerW(null(), null(), SC_MANAGER_ALL_ACCESS);
            assert!(!scm.is_null());

            let svc_name = "Event124PnPSvc";
            let svc_name_w = wide_z(svc_name);
            let bin_w = wide_z(r"C:\Guest\event124_pnp.exe");
            let h_svc = CreateServiceW(
                scm,
                svc_name_w.as_ptr(),
                svc_name_w.as_ptr(),
                SERVICE_ALL_ACCESS,
                SERVICE_WIN32_OWN_PROCESS,
                SERVICE_DEMAND_START,
                SERVICE_ERROR_NORMAL,
                bin_w.as_ptr(),
                null(),
                null_mut(),
                null(),
                null(),
                null(),
            );
            assert!(!h_svc.is_null());

            let handler = noop_ctrl_handler as *const () as usize;
            crate::register_native_va(handler as u64, handler);
            let sh = RegisterServiceCtrlHandlerExW(
                svc_name_w.as_ptr(),
                handler as *const c_void,
                null_mut(),
            );
            assert!(!sh.is_null());

            // Wrong handle kinds fail with ERROR_SERVICE_NOT_IN_EXE without modifying output.
            let mut probe = [0x5555u16; 32];
            assert_eq!(
                I_ScPnPGetServiceName(null_mut(), probe.as_mut_ptr(), 32),
                ERROR_SERVICE_NOT_IN_EXE
            );
            assert_eq!(
                I_ScPnPGetServiceName(scm, probe.as_mut_ptr(), 32),
                ERROR_SERVICE_NOT_IN_EXE
            );
            assert_eq!(
                I_ScPnPGetServiceName(h_svc, probe.as_mut_ptr(), 32),
                ERROR_SERVICE_NOT_IN_EXE
            );
            assert_eq!(
                I_ScPnPGetServiceName(0xDEAD_BEEFusize as HANDLE, probe.as_mut_ptr(), 32),
                ERROR_SERVICE_NOT_IN_EXE
            );
            assert_eq!(probe[0], 0x5555);

            // Full wide name into unaligned (+1 byte) buffer.
            let mut raw = [0xCCu8; 64];
            assert_eq!(
                I_ScPnPGetServiceName(sh, raw.as_mut_ptr().add(1).cast(), 30),
                ERROR_SUCCESS
            );
            let got: Vec<u16> = (0..=svc_name.len())
                .map(|i| raw.as_ptr().add(1 + i * 2).cast::<u16>().read_unaligned())
                .collect();
            assert_eq!(got, svc_name_w);
            assert_eq!(raw[0], 0xCC);

            // Retail StringCchCopyW truncation and edge lengths.
            probe.fill(0x7777);
            assert_eq!(I_ScPnPGetServiceName(sh, probe.as_mut_ptr(), 5), ERROR_SUCCESS);
            assert_eq!(&probe[..5], &[b'E' as u16, b'v' as u16, b'e' as u16, b'n' as u16, 0]);
            assert_eq!(probe[5], 0x7777);

            probe.fill(0x7777);
            assert_eq!(I_ScPnPGetServiceName(sh, probe.as_mut_ptr(), 1), ERROR_SUCCESS);
            assert_eq!(probe[0], 0);
            assert_eq!(probe[1], 0x7777);

            // cch == 0 does not touch destination (even NULL or NOACCESS).
            assert_eq!(I_ScPnPGetServiceName(sh, null_mut(), 0), ERROR_SUCCESS);
            assert_eq!(
                I_ScPnPGetServiceName(sh, pages.noaccess.cast(), 0),
                ERROR_SUCCESS
            );

            // cch > STRSAFE_MAX_CCH writes a single NUL WCHAR (or rejects NULL/guard page).
            probe.fill(0x7777);
            assert_eq!(
                I_ScPnPGetServiceName(sh, probe.as_mut_ptr(), 0x8000_0000),
                ERROR_SUCCESS
            );
            assert_eq!(probe[0], 0);
            assert_eq!(probe[1], 0x7777);
            assert_eq!(
                I_ScPnPGetServiceName(sh, null_mut(), 0x8000_0000),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                I_ScPnPGetServiceName(sh, pages.readonly.cast(), 0x8000_0000),
                ERROR_NOACCESS
            );

            // NULL and 0x4000-stride guard pages.
            assert_eq!(
                I_ScPnPGetServiceName(sh, null_mut(), 16),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                I_ScPnPGetServiceName(sh, pages.noaccess.cast(), 16),
                ERROR_NOACCESS
            );
            assert_eq!(
                I_ScPnPGetServiceName(sh, pages.readonly.cast(), 16),
                ERROR_NOACCESS
            );
            // Exactly 4 writable bytes before NOACCESS: cch=2 (4 bytes) succeeds, cch=3 (6 bytes) fails untouched.
            let edge = pages.straddle.add(PAGE_STRIDE - 4);
            assert_eq!(I_ScPnPGetServiceName(sh, edge.cast(), 2), ERROR_SUCCESS);
            assert_eq!(edge.cast::<u16>().read_unaligned(), b'E' as u16);
            assert_eq!(edge.add(2).cast::<u16>().read_unaligned(), 0);
            edge.cast::<u32>().write_unaligned(0x1357_2468);
            assert_eq!(I_ScPnPGetServiceName(sh, edge.cast(), 3), ERROR_NOACCESS);
            assert_eq!(edge.cast::<u32>().read_unaligned(), 0x1357_2468);

            // Deleting the service invalidates the stale status handle.
            assert_eq!(DeleteService(h_svc), TRUE);
            assert_eq!(CloseServiceHandle(h_svc), TRUE);
            assert_eq!(
                I_ScPnPGetServiceName(sh, probe.as_mut_ptr(), 32),
                ERROR_SERVICE_NOT_IN_EXE
            );
            assert_eq!(CloseServiceHandle(scm), TRUE);
        }
    }

    static SVC_MODE: AtomicU32 = AtomicU32::new(0);
    static SVC_CB_HITS: AtomicU32 = AtomicU32::new(0);
    static SVC_CB_CODE: AtomicU32 = AtomicU32::new(0);
    static SVC_CB_AVAIL: AtomicU64 = AtomicU64::new(0);
    static SVC_CB_PNP_RC: AtomicU32 = AtomicU32::new(u32::MAX);
    static SVC_CB_REREG_RC: AtomicU32 = AtomicU32::new(u32::MAX);
    static SVC_CB_NAME_MATCH: AtomicU32 = AtomicU32::new(0);
    static SVC_HANDLER_LOW_HITS: AtomicU32 = AtomicU32::new(0);
    static SVC_READY_EVENT: AtomicUsize = AtomicUsize::new(0);
    static SVC_STOP_EVENT: AtomicUsize = AtomicUsize::new(0);
    static SVC_STATUS_HANDLE: AtomicUsize = AtomicUsize::new(0);
    static SVC_SERVICE_HANDLE: AtomicUsize = AtomicUsize::new(0);

    unsafe extern "win64" fn svchost_test_handler_ex(
        ctrl: u32,
        _ev: u32,
        _data: *const u8,
        _ctx: usize,
    ) -> u32 {
        if ctrl == SERVICE_CONTROL_LOWRESOURCES {
            SVC_HANDLER_LOW_HITS.fetch_add(1, Ordering::SeqCst);
        } else if ctrl == SERVICE_CONTROL_STOP {
            let stop_ev = SVC_STOP_EVENT.load(Ordering::Acquire) as HANDLE;
            if !stop_ev.is_null() {
                let _ = SetEvent(stop_ev);
            }
        }
        ERROR_SUCCESS
    }

    unsafe extern "win64" fn svchost_test_service_main(
        _argc: u32,
        argv: *mut *mut u16,
    ) {
        let name_ptr = if !argv.is_null() {
            argv.read_unaligned()
        } else {
            null_mut()
        };
        let handler = svchost_test_handler_ex as *const () as usize;
        let sh = RegisterServiceCtrlHandlerExW(name_ptr, handler as *const c_void, null_mut());
        SVC_STATUS_HANDLE.store(sh as usize, Ordering::Release);
        let running = SERVICE_STATUS {
            dwServiceType: SERVICE_WIN32_OWN_PROCESS,
            dwCurrentState: SERVICE_RUNNING,
            dwControlsAccepted: SERVICE_ACCEPT_STOP,
            ..Default::default()
        };
        let _ = SetServiceStatus(sh, &running);
        let ready = SVC_READY_EVENT.load(Ordering::Acquire) as HANDLE;
        let _ = SetEvent(ready);
        let stop = SVC_STOP_EVENT.load(Ordering::Acquire) as HANDLE;
        let _ = WaitForSingleObject(stop, 5000);
        let stopped = SERVICE_STATUS {
            dwServiceType: SERVICE_WIN32_OWN_PROCESS,
            dwCurrentState: SERVICE_STOPPED,
            ..Default::default()
        };
        let _ = SetServiceStatus(sh, &stopped);
    }

    unsafe extern "win64" fn svchost_notify_cb(
        code: u32,
        service_name: *const u16,
        notif: *mut ScSvchostNotification,
    ) -> u32 {
        SVC_CB_HITS.fetch_add(1, Ordering::SeqCst);
        SVC_CB_CODE.store(code, Ordering::SeqCst);
        if !notif.is_null() {
            let cur = notif.read_unaligned();
            SVC_CB_AVAIL.store(cur.ull_available_memory, Ordering::SeqCst);
        }
        if !service_name.is_null() {
            let got = crate::strings::from_wide(service_name);
            if got == "Event124SvchostSvc" {
                SVC_CB_NAME_MATCH.store(1, Ordering::SeqCst);
            }
        }
        // Verify no SCM lock is held during callback: call I_ScPnPGetServiceName,
        // QueryServiceStatus, and I_RegisterSvchostNotificationCallback re-entrantly.
        let sh = SVC_STATUS_HANDLE.load(Ordering::Acquire) as HANDLE;
        let mut buf = [0u16; 32];
        SVC_CB_PNP_RC.store(
            I_ScPnPGetServiceName(sh, buf.as_mut_ptr(), 32),
            Ordering::SeqCst,
        );
        let h_svc = SVC_SERVICE_HANDLE.load(Ordering::Acquire) as HANDLE;
        let mut st = SERVICE_STATUS::default();
        let _ = QueryServiceStatus(h_svc, &mut st);
        SVC_CB_REREG_RC.store(
            I_RegisterSvchostNotificationCallback(svchost_notify_cb as *const () as usize),
            Ordering::SeqCst,
        );

        match SVC_MODE.load(Ordering::Acquire) {
            0 => {
                // Suppress forwarding (b_forward_control = 0, return ERROR_SUCCESS).
                if !notif.is_null() {
                    let mut n = notif.read_unaligned();
                    n.b_forward_control = 0;
                    notif.write_unaligned(n);
                }
                ERROR_SUCCESS
            }
            1 => {
                // Allow forwarding (b_forward_control = 1, return ERROR_SUCCESS).
                if !notif.is_null() {
                    let mut n = notif.read_unaligned();
                    n.b_forward_control = 1;
                    notif.write_unaligned(n);
                }
                ERROR_SUCCESS
            }
            2 => {
                // Non-zero return suppresses forwarding even if b_forward_control = 1.
                if !notif.is_null() {
                    let mut n = notif.read_unaligned();
                    n.b_forward_control = 1;
                    notif.write_unaligned(n);
                }
                ERROR_NOT_SUPPORTED
            }
            _ => {
                // Re-entrantly dispatch 0x60: thread-local guard must suppress recursion.
                let mut inner_st = SERVICE_STATUS::default();
                let _ = ControlService(h_svc, SERVICE_CONTROL_LOWRESOURCES, &mut inner_st);
                if !notif.is_null() {
                    let mut n = notif.read_unaligned();
                    n.b_forward_control = 0;
                    notif.write_unaligned(n);
                }
                ERROR_SUCCESS
            }
        }
    }

    #[test]
    fn svchost_notification_callback_gates_low_resources_and_guards_reentrancy() {
        let _serial = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _cb_guard = SvchostCallbackGuard;
        unsafe {
            let pages = VmPages::new();
            let cb_addr = svchost_notify_cb as *const () as usize;
            let main_addr = svchost_test_service_main as *const () as usize;
            let handler_addr = svchost_test_handler_ex as *const () as usize;
            crate::register_native_va(cb_addr as u64, cb_addr);
            crate::register_native_va(main_addr as u64, main_addr);
            crate::register_native_va(handler_addr as u64, handler_addr);

            // Reject non-executable / inaccessible callback pointers without mutating state.
            assert_eq!(
                I_RegisterSvchostNotificationCallback(pages.noaccess as usize),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                I_RegisterSvchostNotificationCallback(pages.straddle as usize),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(I_RegisterSvchostNotificationCallback(cb_addr), ERROR_SUCCESS);
            assert_eq!(
                I_RegisterSvchostNotificationCallback(pages.readonly as usize),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                SVCHOST_NOTIFICATION_CALLBACK.load(Ordering::Acquire),
                cb_addr
            );

            let scm = OpenSCManagerW(null(), null(), SC_MANAGER_ALL_ACCESS);
            assert!(!scm.is_null());
            let svc_name_w = wide_z("Event124SvchostSvc");
            let bin_w = wide_z(r"C:\Guest\event124_svchost.exe");
            let h_svc = CreateServiceW(
                scm,
                svc_name_w.as_ptr(),
                svc_name_w.as_ptr(),
                SERVICE_ALL_ACCESS,
                SERVICE_WIN32_OWN_PROCESS,
                SERVICE_DEMAND_START,
                SERVICE_ERROR_NORMAL,
                bin_w.as_ptr(),
                null(),
                null_mut(),
                null(),
                null(),
                null(),
            );
            assert!(!h_svc.is_null());

            let ready_ev = CreateEventW(null_mut(), TRUE, FALSE, null());
            let stop_ev = CreateEventW(null_mut(), TRUE, FALSE, null());
            assert!(!ready_ev.is_null() && !stop_ev.is_null());
            SVC_READY_EVENT.store(ready_ev as usize, Ordering::Release);
            SVC_STOP_EVENT.store(stop_ev as usize, Ordering::Release);
            SVC_SERVICE_HANDLE.store(h_svc as usize, Ordering::Release);
            SVC_STATUS_HANDLE.store(0, Ordering::Release);

            // Run StartServiceCtrlDispatcherW on a worker thread, matching svchost.exe flow.
            let mut disp_name = svc_name_w.clone();
            let disp_thread = std::thread::spawn(move || {
                let table = [
                    SERVICE_TABLE_ENTRYW {
                        lpServiceName: disp_name.as_mut_ptr(),
                        lpServiceProc: main_addr,
                    },
                    SERVICE_TABLE_ENTRYW {
                        lpServiceName: null_mut(),
                        lpServiceProc: 0,
                    },
                ];
                StartServiceCtrlDispatcherW(table.as_ptr())
            });
            assert_eq!(WaitForSingleObject(ready_ev, 5000), 0);

            let mut st = SERVICE_STATUS::default();

            // Mode 0: callback suppresses 0x60 forwarding; verifies live available memory and no lock held.
            SVC_MODE.store(0, Ordering::Release);
            SVC_CB_HITS.store(0, Ordering::SeqCst);
            SVC_CB_CODE.store(0, Ordering::SeqCst);
            SVC_CB_AVAIL.store(0, Ordering::SeqCst);
            SVC_CB_NAME_MATCH.store(0, Ordering::SeqCst);
            SVC_CB_PNP_RC.store(u32::MAX, Ordering::SeqCst);
            SVC_CB_REREG_RC.store(u32::MAX, Ordering::SeqCst);
            SVC_HANDLER_LOW_HITS.store(0, Ordering::SeqCst);
            assert_eq!(ControlService(h_svc, SERVICE_CONTROL_LOWRESOURCES, &mut st), TRUE);
            assert_eq!(SVC_CB_HITS.load(Ordering::SeqCst), 1);
            assert_eq!(SVC_CB_CODE.load(Ordering::SeqCst), SERVICE_CONTROL_LOWRESOURCES);
            assert!(SVC_CB_AVAIL.load(Ordering::SeqCst) > 0);
            assert_eq!(SVC_CB_NAME_MATCH.load(Ordering::SeqCst), 1);
            assert_eq!(SVC_CB_PNP_RC.load(Ordering::SeqCst), ERROR_SUCCESS);
            assert_eq!(SVC_CB_REREG_RC.load(Ordering::SeqCst), ERROR_SUCCESS);
            assert_eq!(SVC_HANDLER_LOW_HITS.load(Ordering::SeqCst), 0);

            // Mode 1: callback approves forwarding -> HandlerEx receives 0x60.
            SVC_MODE.store(1, Ordering::Release);
            assert_eq!(ControlService(h_svc, SERVICE_CONTROL_LOWRESOURCES, &mut st), TRUE);
            assert_eq!(SVC_CB_HITS.load(Ordering::SeqCst), 2);
            assert_eq!(SVC_HANDLER_LOW_HITS.load(Ordering::SeqCst), 1);

            // Mode 2: non-zero callback return suppresses forwarding even with bForwardControl == 1.
            SVC_MODE.store(2, Ordering::Release);
            assert_eq!(ControlService(h_svc, SERVICE_CONTROL_LOWRESOURCES, &mut st), TRUE);
            assert_eq!(SVC_CB_HITS.load(Ordering::SeqCst), 3);
            assert_eq!(SVC_HANDLER_LOW_HITS.load(Ordering::SeqCst), 1);

            // Mode 3: recursive 0x60 inside callback is suppressed by reentrancy guard.
            SVC_MODE.store(3, Ordering::Release);
            assert_eq!(ControlService(h_svc, SERVICE_CONTROL_LOWRESOURCES, &mut st), TRUE);
            assert_eq!(SVC_CB_HITS.load(Ordering::SeqCst), 4);
            assert_eq!(SVC_HANDLER_LOW_HITS.load(Ordering::SeqCst), 1);

            // Unregistering callback (NULL) resumes direct forwarding to HandlerEx.
            assert_eq!(I_RegisterSvchostNotificationCallback(0), ERROR_SUCCESS);
            assert_eq!(ControlService(h_svc, SERVICE_CONTROL_LOWRESOURCES, &mut st), TRUE);
            assert_eq!(SVC_CB_HITS.load(Ordering::SeqCst), 4);
            assert_eq!(SVC_HANDLER_LOW_HITS.load(Ordering::SeqCst), 2);

            // Clean shutdown and fixture isolation.
            assert_eq!(ControlService(h_svc, SERVICE_CONTROL_STOP, &mut st), TRUE);
            assert_eq!(disp_thread.join().unwrap(), TRUE);
            assert_eq!(DeleteService(h_svc), TRUE);
            assert_eq!(CloseServiceHandle(h_svc), TRUE);
            assert_eq!(CloseServiceHandle(scm), TRUE);
            assert_eq!(CloseHandle(ready_ev), TRUE);
            assert_eq!(CloseHandle(stop_ev), TRUE);
        }
    }
}
