//! Workstation Service statistics provider (`wkscli.dll!NetWkstaStatisticsGet`),
//! shared with `netapi32.dll!NetStatisticsGet` (`SERVICE_WORKSTATION` /
//! `"LanmanWorkstation"`).
//!
//! Corroborated ABI & protocol contracts:
//! - Wine 12 `dlls/wkscli/wkscli.spec` (`NetWkstaStatisticsGet`) and
//!   `include/lmstats.h` (`STAT_WORKSTATION_0`)
//! - MinGW-w64 `mingw-w64-crt/lib32/wkscli.def` (`NetWkstaStatisticsGet@16`)
//!   and `mingw-w64-headers/include/lmstats.h` (`STAT_WORKSTATION_0`)
//! - Windows SDK `lmstats.h` & Microsoft Learn `NetStatisticsGet` /
//!   `STAT_WORKSTATION_0` (`ns-lmstats-stat_workstation_0~r1.md`)
//! - `[MS-WKST]` 2.2.5.11 (`STAT_WORKSTATION_0`) and 3.2.4.11
//!   (`NetrWorkstationStatisticsGet`, Opnum 13)
//!
//! Scope and limits:
//! - Process-local guest state only; remote `ServerName` targets always fail
//!   with `NERR_INVALID_COMPUTER` (2351).
//! - Observes `advapi32`'s in-memory guest SCM for `LanmanWorkstation`:
//!   returns `NERR_WKSTA_NOT_STARTED` (2138) whenever `LanmanWorkstation` is
//!   absent, stopped, or pending start/stop.
//! - Uses the timestamp recorded by the guest SCM on each transition to running.
//! - Observes live guest redirector activity from `crate::misc::mpr::uses`:
//!   `UseCount` reports the sum of active redirector `use_count`s (`NetUseAdd` /
//!   `WNetAddConnection*` / `NetUseDel` / `WNetCancelConnection*`) and
//!   `Sessions` reports the number of distinct remote UNC server hosts across
//!   active redirector mappings.
//! - Unmeasured SMB wire/I/O/dialect counters remain `0` because the guest
//!   redirector performs no SMB network traffic.
//! - Per Microsoft Learn `NetStatisticsGet`, no special group membership is
//!   required for local workstation statistics.

use crate::misc::mpr::uses as redirector;
use crate::misc::mswsock::storage::writable;
use crate::misc::netapi32::browser_stats::validate_local_server;
use crate::misc::netapi32::{NetApiBufferAllocate, NERR_BASE, NERR_SUCCESS};
use crate::types::err::{ERROR_INVALID_PARAMETER, ERROR_NOT_ENOUGH_MEMORY};
use crate::types::{DWORD, LPCWSTR, LPVOID};
use std::mem::{align_of, offset_of, size_of};
use std::ptr::null_mut;

const NERR_WKSTA_NOT_STARTED: DWORD = NERR_BASE + 38; // 2138
const ERROR_INVALID_LEVEL: DWORD = 124;

// ---------------------------------------------------------------------------
// Exact Win64 (LLP64) STAT_WORKSTATION_0 structure (lmstats.h / [MS-WKST])
// ---------------------------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct StatWorkstation0 {
    pub statistics_start_time: i64,
    pub bytes_received: i64,
    pub smbs_received: i64,
    pub paging_read_bytes_requested: i64,
    pub non_paging_read_bytes_requested: i64,
    pub cache_read_bytes_requested: i64,
    pub network_read_bytes_requested: i64,
    pub bytes_transmitted: i64,
    pub smbs_transmitted: i64,
    pub paging_write_bytes_requested: i64,
    pub non_paging_write_bytes_requested: i64,
    pub cache_write_bytes_requested: i64,
    pub network_write_bytes_requested: i64,
    pub initially_failed_operations: DWORD,
    pub failed_completion_operations: DWORD,
    pub read_operations: DWORD,
    pub random_read_operations: DWORD,
    pub read_smbs: DWORD,
    pub large_read_smbs: DWORD,
    pub small_read_smbs: DWORD,
    pub write_operations: DWORD,
    pub random_write_operations: DWORD,
    pub write_smbs: DWORD,
    pub large_write_smbs: DWORD,
    pub small_write_smbs: DWORD,
    pub raw_reads_denied: DWORD,
    pub raw_writes_denied: DWORD,
    pub network_errors: DWORD,
    pub sessions: DWORD,
    pub failed_sessions: DWORD,
    pub reconnects: DWORD,
    pub core_connects: DWORD,
    pub lanman20_connects: DWORD,
    pub lanman21_connects: DWORD,
    pub lanman_nt_connects: DWORD,
    pub server_disconnects: DWORD,
    pub hung_sessions: DWORD,
    pub use_count: DWORD,
    pub failed_use_count: DWORD,
    pub current_commands: DWORD,
}

const _: () = {
    assert!(size_of::<StatWorkstation0>() == 216);
    assert!(align_of::<StatWorkstation0>() == 8);
    assert!(offset_of!(StatWorkstation0, statistics_start_time) == 0);
    assert!(offset_of!(StatWorkstation0, bytes_received) == 8);
    assert!(offset_of!(StatWorkstation0, smbs_received) == 16);
    assert!(offset_of!(StatWorkstation0, bytes_transmitted) == 56);
    assert!(offset_of!(StatWorkstation0, smbs_transmitted) == 64);
    assert!(offset_of!(StatWorkstation0, network_write_bytes_requested) == 96);
    assert!(offset_of!(StatWorkstation0, initially_failed_operations) == 104);
    assert!(offset_of!(StatWorkstation0, read_operations) == 112);
    assert!(offset_of!(StatWorkstation0, write_operations) == 132);
    assert!(offset_of!(StatWorkstation0, network_errors) == 160);
    assert!(offset_of!(StatWorkstation0, sessions) == 164);
    assert!(offset_of!(StatWorkstation0, core_connects) == 176);
    assert!(offset_of!(StatWorkstation0, lanman_nt_connects) == 188);
    assert!(offset_of!(StatWorkstation0, use_count) == 200);
    assert!(offset_of!(StatWorkstation0, failed_use_count) == 204);
    assert!(offset_of!(StatWorkstation0, current_commands) == 208);
};

// ---------------------------------------------------------------------------
// Live guest redirector counters

fn extract_unc_host(remote: &str) -> Option<String> {
    let rest = if remote
        .get(..8)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case(r"\\?\UNC\"))
    {
        &remote[8..]
    } else if let Some(stripped) = remote.strip_prefix(r"\\") {
        stripped
    } else {
        return None;
    };
    let host = rest.split('\\').next().unwrap_or("");
    if matches!(host, "" | "." | ".." | "?") {
        return None;
    }
    Some(host.to_ascii_lowercase())
}

/// Observes the live process-local redirector mapping table (`mpr::uses`) to
/// report `(use_count, sessions)` driven by real guest `NetUse*` and `WNet*`
/// operations.
fn observe_redirector_activity() -> (DWORD, DWORD) {
    let rows = redirector::mappings(None);
    let mut use_count: DWORD = 0;
    let mut hosts: Vec<String> = Vec::new();
    for row in rows {
        use_count = use_count.saturating_add(row.count);
        if let Some(host) = extract_unc_host(&row.remote) {
            if !hosts.iter().any(|existing| existing == &host) {
                hosts.push(host);
            }
        }
    }
    let sessions = DWORD::try_from(hosts.len()).unwrap_or(DWORD::MAX);
    (use_count, sessions)
}

/// `[MS-WKST]` 3.2.4.11 `NetrWorkstationStatisticsGet` (Opnum 13) /
/// MinGW `lib32/wkscli.def` `NetWkstaStatisticsGet@16`.
///
/// Observes `advapi32`'s guest SCM for an active `LanmanWorkstation` service
/// run and `mpr::uses`'s live redirector mapping table: returns
/// `NERR_WKSTA_NOT_STARTED` (2138) when `LanmanWorkstation` is absent or
/// stopped, and otherwise returns a `NetApiBufferAllocate`-owned 216-byte
/// `STAT_WORKSTATION_0` record with the live run's Unix-epoch start timestamp
/// and live `UseCount` / `Sessions` counters.
pub unsafe extern "win64" fn NetWkstaStatisticsGet(
    server_name: LPCWSTR,
    level: DWORD,
    options: DWORD,
    bufptr: *mut *mut u8,
) -> DWORD {
    if writable(bufptr, 1).is_err() {
        return ERROR_INVALID_PARAMETER;
    }
    bufptr.write_unaligned(null_mut());
    if options != 0 {
        return ERROR_INVALID_PARAMETER;
    }
    if level != 0 {
        return ERROR_INVALID_LEVEL;
    }
    if let Err(code) = validate_local_server(server_name) {
        return code;
    }

    let Some(run) = crate::advapi32::guest_workstation_run() else {
        return NERR_WKSTA_NOT_STARTED;
    };
    let (use_count, sessions) = observe_redirector_activity();
    let snap = StatWorkstation0 {
        statistics_start_time: i64::from(run.start_secs),
        sessions,
        use_count,
        ..Default::default()
    };

    let total_bytes = size_of::<StatWorkstation0>();
    let mut raw: LPVOID = null_mut();
    let st = NetApiBufferAllocate(total_bytes as DWORD, &mut raw);
    if st != NERR_SUCCESS {
        return st;
    }
    if raw.is_null() {
        return ERROR_NOT_ENOUGH_MEMORY;
    }
    std::ptr::write_bytes(raw.cast::<u8>(), 0, total_bytes);
    raw.cast::<StatWorkstation0>().write_unaligned(snap);
    bufptr.write_unaligned(raw.cast::<u8>());
    NERR_SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advapi32::{CloseServiceHandle, OpenSCManagerW, SERVICE_STATUS};
    use crate::advapi32::{
        ControlService, CreateServiceW, DeleteService, RegisterServiceCtrlHandlerW,
        SetServiceStatus, StartServiceCtrlDispatcherW, SERVICE_TABLE_ENTRYW,
    };
    use crate::misc::mpr::{
        NetResourceW, WNetAddConnection2W, WNetCancelConnection2W, RESOURCETYPE_DISK,
    };
    use crate::misc::netapi32::{
        NetApiBufferFree, NetServiceControl, NetServiceInstall, NetStatisticsGet, NetUseAdd,
        NetUseDel, NERR_INVALID_COMPUTER,
    };
    use crate::strings::to_wide_z;
    use crate::types::{HANDLE, TRUE};
    use std::ptr::null;
    const SERVICE_RUNNING: u32 = 4;
    const SERVICE_PAUSED: u32 = 7;
    struct ScmGuard(HANDLE);

    impl Drop for ScmGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    let _ = CloseServiceHandle(self.0);
                }
            }
        }
    }

    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::time::Duration;

    const SERVICE_CONTROL_STOP: u32 = 1;
    const SERVICE_CONTROL_PAUSE: u32 = 2;
    const SERVICE_CONTROL_CONTINUE: u32 = 3;
    const SERVICE_STOPPED: u32 = 1;
    const SERVICE_ACCEPT_STOP: u32 = 0x1;
    const SERVICE_ACCEPT_PAUSE_CONTINUE: u32 = 0x2;
    const SERVICE_CTRL_UNINSTALL: DWORD = 3;

    #[test]
    fn wksta_statistics_rejects_invalid_args_remote_and_stopped_service() {
        unsafe {
            let remote = to_wide_z(r"\\remote.invalid");
            let local = to_wide_z(r"\\localhost");
            let empty = to_wide_z("");
            let mut out: *mut u8 = std::ptr::dangling_mut();

            assert_eq!(
                NetWkstaStatisticsGet(null(), 0, 0, null_mut()),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                NetWkstaStatisticsGet(null(), 0, 1, &mut out),
                ERROR_INVALID_PARAMETER
            );
            assert!(out.is_null());

            out = std::ptr::dangling_mut();
            assert_eq!(
                NetWkstaStatisticsGet(null(), 1, 0, &mut out),
                ERROR_INVALID_LEVEL
            );
            assert!(out.is_null());

            out = std::ptr::dangling_mut();
            assert_eq!(
                NetWkstaStatisticsGet(remote.as_ptr(), 0, 0, &mut out),
                NERR_INVALID_COMPUTER
            );
            assert!(out.is_null());

            // Unaligned output slot with guard bytes + LastError preservation when stopped.
            let mut slot = [0xA5u8; 10];
            let p_out = slot.as_mut_ptr().add(1).cast::<*mut u8>();
            p_out.write_unaligned(std::ptr::dangling_mut());
            crate::teb::set_last_error(0x1357_2468);
            assert_eq!(
                NetWkstaStatisticsGet(null(), 0, 0, p_out),
                NERR_WKSTA_NOT_STARTED
            );
            assert_eq!(crate::teb::last_error(), 0x1357_2468);
            assert_eq!((slot[0], slot[9]), (0xA5, 0xA5));
            assert!(p_out.read_unaligned().is_null());

            for srv in [empty.as_ptr(), local.as_ptr()] {
                out = std::ptr::dangling_mut();
                assert_eq!(
                    NetWkstaStatisticsGet(srv, 0, 0, &mut out),
                    NERR_WKSTA_NOT_STARTED
                );
                assert!(out.is_null());
            }
        }
    }

    #[test]
    fn wksta_statistics_tracks_live_lanmanworkstation_scm_and_redirector_uses() {
        static STATUS_PTR: AtomicUsize = AtomicUsize::new(0);
        static RUNNING_READY: AtomicBool = AtomicBool::new(false);
        static STOP_REQ: AtomicBool = AtomicBool::new(false);

        unsafe extern "win64" fn ctrl_handler(ctrl: u32) {
            let h = STATUS_PTR.load(Ordering::Acquire) as HANDLE;
            if h.is_null() {
                return;
            }
            let next_state = match ctrl {
                SERVICE_CONTROL_STOP => {
                    STOP_REQ.store(true, Ordering::Release);
                    SERVICE_STOPPED
                }
                SERVICE_CONTROL_PAUSE => SERVICE_PAUSED,
                SERVICE_CONTROL_CONTINUE => SERVICE_RUNNING,
                _ => SERVICE_RUNNING,
            };
            let st = SERVICE_STATUS {
                dwServiceType: 0x20,
                dwCurrentState: next_state,
                dwControlsAccepted: if next_state == SERVICE_STOPPED {
                    0
                } else {
                    SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_PAUSE_CONTINUE
                },
                ..Default::default()
            };
            let _ = SetServiceStatus(h, &st);
        }

        unsafe extern "win64" fn svc_main(_argc: u32, _argv: *const LPCWSTR) {
            let name_w = to_wide_z("LanmanWorkstation");
            let h =
                RegisterServiceCtrlHandlerW(name_w.as_ptr(), ctrl_handler as *const () as *const _);
            STATUS_PTR.store(h as usize, Ordering::Release);
            let st = SERVICE_STATUS {
                dwServiceType: 0x20,
                dwCurrentState: SERVICE_RUNNING,
                dwControlsAccepted: SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_PAUSE_CONTINUE,
                ..Default::default()
            };
            let _ = SetServiceStatus(h, &st);
            RUNNING_READY.store(true, Ordering::Release);
            for _ in 0..400 {
                if STOP_REQ.load(Ordering::Acquire) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        }

        unsafe {
            STATUS_PTR.store(0, Ordering::Release);
            RUNNING_READY.store(false, Ordering::Release);
            STOP_REQ.store(false, Ordering::Release);

            let main_va = svc_main as *const () as usize;
            let ctrl_va = ctrl_handler as *const () as usize;
            crate::register_native_va(main_va as u64, main_va);
            crate::register_native_va(ctrl_va as u64, ctrl_va);

            let scm = OpenSCManagerW(null(), null(), 0xF003F);
            assert!(!scm.is_null());
            let _scm_guard = ScmGuard(scm);

            let svc_name = to_wide_z("LanmanWorkstation");
            let disp_name = to_wide_z("Workstation");
            let bin_path = to_wide_z(r"C:\Windows\System32\svchost.exe");
            let hsvc = CreateServiceW(
                scm,
                svc_name.as_ptr(),
                disp_name.as_ptr(),
                0xF01FF,
                0x20,
                3,
                1,
                bin_path.as_ptr(),
                null(),
                null_mut(),
                null(),
                null(),
                null(),
            );
            assert!(!hsvc.is_null());

            struct ServiceCleanup(HANDLE);
            impl Drop for ServiceCleanup {
                fn drop(&mut self) {
                    unsafe {
                        STOP_REQ.store(true, Ordering::Release);
                        let _ = DeleteService(self.0);
                        let _ = CloseServiceHandle(self.0);
                    }
                }
            }
            let _svc_cleanup = ServiceCleanup(hsvc);

            struct UsesCleanup;
            impl Drop for UsesCleanup {
                fn drop(&mut self) {
                    unsafe {
                        for name in ["Q:", "R:", r"\\wksta-alpha\share2"] {
                            let w = to_wide_z(name);
                            let _ = NetUseDel(null(), w.as_ptr(), 2);
                        }
                    }
                }
            }
            let _uses_cleanup = UsesCleanup;

            let worker = std::thread::spawn(move || {
                let mut nm = to_wide_z("LanmanWorkstation");
                let table = [
                    SERVICE_TABLE_ENTRYW {
                        lpServiceName: nm.as_mut_ptr(),
                        lpServiceProc: main_va,
                    },
                    SERVICE_TABLE_ENTRYW {
                        lpServiceName: null_mut(),
                        lpServiceProc: 0,
                    },
                ];
                StartServiceCtrlDispatcherW(table.as_ptr())
            });

            let mut inst_buf: *mut u8 = null_mut();
            let mut started = false;
            for _ in 0..100 {
                if NetServiceInstall(null(), svc_name.as_ptr(), 0, null(), &mut inst_buf)
                    == NERR_SUCCESS
                {
                    started = true;
                    if !inst_buf.is_null() {
                        let _ = NetApiBufferFree(inst_buf.cast());
                    }
                    break;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            assert!(started);
            for _ in 0..200 {
                if RUNNING_READY.load(Ordering::Acquire) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            assert!(RUNNING_READY.load(Ordering::Acquire));

            // 1) Baseline query via unaligned output slot while LanmanWorkstation is running.
            let mut slot = [0xEEu8; 10];
            let p_out = slot.as_mut_ptr().add(1).cast::<*mut u8>();
            crate::teb::set_last_error(0x2468_1357);
            assert_eq!(NetWkstaStatisticsGet(null(), 0, 0, p_out), NERR_SUCCESS);
            assert_eq!(crate::teb::last_error(), 0x2468_1357);
            assert_eq!((slot[0], slot[9]), (0xEE, 0xEE));
            let base_ptr = p_out.read_unaligned().cast::<StatWorkstation0>();
            assert!(!base_ptr.is_null());
            let base = base_ptr.read_unaligned();
            assert!(base.statistics_start_time > 1_700_000_000);
            assert_eq!(base.bytes_received, 0);
            assert_eq!(base.smbs_received, 0);
            assert_eq!(base.bytes_transmitted, 0);
            assert_eq!(base.smbs_transmitted, 0);
            assert_eq!(base.current_commands, 0);
            assert_eq!(NetApiBufferFree(base_ptr.cast()), NERR_SUCCESS);

            // 2) Drive real guest redirector uses (NetUseAdd + WNetAddConnection2W).
            let local_q = to_wide_z("Q:");
            let remote_a1 = to_wide_z(r"\\wksta-alpha\share1");
            let mut ui1_storage = [0u8; 42];
            let ui1 = ui1_storage.as_mut_ptr().add(1);
            ui1.cast::<LPCWSTR>().write_unaligned(local_q.as_ptr());
            ui1.add(8)
                .cast::<LPCWSTR>()
                .write_unaligned(remote_a1.as_ptr());
            assert_eq!(NetUseAdd(null(), 1, ui1, null_mut()), NERR_SUCCESS);

            // Second share on same host (case-insensitively) added twice deviceless.
            let remote_a2 = to_wide_z(r"\\WKSTA-ALPHA\share2");
            let mut ui1_deviceless = [0usize; 5];
            ui1_deviceless[1] = remote_a2.as_ptr() as usize;
            for _ in 0..2 {
                assert_eq!(
                    NetUseAdd(null(), 1, ui1_deviceless.as_ptr().cast(), null_mut()),
                    NERR_SUCCESS
                );
            }

            // Distinct remote host via WNetAddConnection2W.
            let mut local_r = to_wide_z("R:");
            let mut remote_b = to_wide_z(r"\\wksta-beta\share3");
            let mut nr = NetResourceW {
                dw_scope: 0,
                dw_type: RESOURCETYPE_DISK,
                dw_display_type: 0,
                dw_usage: 0,
                lp_local_name: local_r.as_mut_ptr(),
                lp_remote_name: remote_b.as_mut_ptr(),
                lp_comment: null_mut(),
                lp_provider: null_mut(),
            };
            assert_eq!(WNetAddConnection2W(&mut nr, null(), null(), 0), 0);

            // Verify both wkscli!NetWkstaStatisticsGet and netapi32!NetStatisticsGet agree.
            let local_srv = to_wide_z(r"\\localhost");
            assert_eq!(
                NetWkstaStatisticsGet(local_srv.as_ptr(), 0, 0, p_out),
                NERR_SUCCESS
            );
            let after_wks = p_out
                .read_unaligned()
                .cast::<StatWorkstation0>()
                .read_unaligned();
            assert_eq!(after_wks.statistics_start_time, base.statistics_start_time);
            assert_eq!(after_wks.use_count, base.use_count + 4);
            assert_eq!(after_wks.sessions, base.sessions + 2);
            assert_eq!(
                NetApiBufferFree(p_out.read_unaligned().cast()),
                NERR_SUCCESS
            );

            assert_eq!(
                NetStatisticsGet(null(), svc_name.as_ptr(), 0, 0, p_out),
                NERR_SUCCESS
            );
            let after_net = p_out
                .read_unaligned()
                .cast::<StatWorkstation0>()
                .read_unaligned();
            assert_eq!(after_net.statistics_start_time, base.statistics_start_time);
            assert_eq!(after_net.use_count, base.use_count + 4);
            assert_eq!(after_net.sessions, base.sessions + 2);
            assert_eq!(
                NetApiBufferFree(p_out.read_unaligned().cast()),
                NERR_SUCCESS
            );

            // 3) Paused LanmanWorkstation remains active and retains the same run timestamp.
            let mut cur_st = SERVICE_STATUS::default();
            assert_eq!(
                ControlService(hsvc, SERVICE_CONTROL_PAUSE, &mut cur_st),
                TRUE
            );
            assert_eq!(cur_st.dwCurrentState, SERVICE_PAUSED);
            assert_eq!(NetWkstaStatisticsGet(null(), 0, 0, p_out), NERR_SUCCESS);
            let paused = p_out
                .read_unaligned()
                .cast::<StatWorkstation0>()
                .read_unaligned();
            assert_eq!(paused.statistics_start_time, base.statistics_start_time);
            assert_eq!(paused.use_count, base.use_count + 4);
            assert_eq!(
                NetApiBufferFree(p_out.read_unaligned().cast()),
                NERR_SUCCESS
            );
            assert_eq!(
                ControlService(hsvc, SERVICE_CONTROL_CONTINUE, &mut cur_st),
                TRUE
            );
            assert_eq!(cur_st.dwCurrentState, SERVICE_RUNNING);

            // 4) Remove mappings and verify counters return to baseline.
            assert_eq!(WNetCancelConnection2W(local_r.as_ptr(), 0, TRUE), 0);
            assert_eq!(NetUseDel(null(), local_q.as_ptr(), 0), NERR_SUCCESS);
            assert_eq!(NetUseDel(null(), remote_a2.as_ptr(), 2), NERR_SUCCESS);
            assert_eq!(NetWkstaStatisticsGet(null(), 0, 0, p_out), NERR_SUCCESS);
            let cleaned = p_out
                .read_unaligned()
                .cast::<StatWorkstation0>()
                .read_unaligned();
            assert_eq!(cleaned.statistics_start_time, base.statistics_start_time);
            assert_eq!(cleaned.use_count, base.use_count);
            assert_eq!(cleaned.sessions, base.sessions);
            assert_eq!(
                NetApiBufferFree(p_out.read_unaligned().cast()),
                NERR_SUCCESS
            );

            // 5) Stop LanmanWorkstation -> immediately returns NERR_WKSTA_NOT_STARTED.
            let mut ctrl_buf: *mut u8 = null_mut();
            assert_eq!(
                NetServiceControl(
                    null(),
                    svc_name.as_ptr(),
                    SERVICE_CTRL_UNINSTALL,
                    0,
                    &mut ctrl_buf
                ),
                NERR_SUCCESS
            );
            if !ctrl_buf.is_null() {
                let _ = NetApiBufferFree(ctrl_buf.cast());
            }
            assert_eq!(worker.join().unwrap(), TRUE);

            let mut out: *mut u8 = std::ptr::dangling_mut();
            assert_eq!(
                NetWkstaStatisticsGet(null(), 0, 0, &mut out),
                NERR_WKSTA_NOT_STARTED
            );
            assert!(out.is_null());
            out = std::ptr::dangling_mut();
            assert_eq!(
                NetStatisticsGet(null(), svc_name.as_ptr(), 0, 0, &mut out),
                NERR_WKSTA_NOT_STARTED
            );
            assert!(out.is_null());
        }
    }
}
