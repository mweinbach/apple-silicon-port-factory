//! Guest-local `wer.dll!WerpSetCallBack` report callback registration and
//! submission/recovery callback dispatch.
//!
//! # Verified static Win64 AMD64 PE/PDB evidence
//! Verified via read-only PE export inspection, PDB public symbol decoding, and
//! `llvm-objdump -d -M intel --print-imm-hex` against official Microsoft x64
//! retail `wer.dll` binaries and RSDS-matched PDB files:
//!
//! 1. **Windows 7 RTM (`6.1.7600.16385`) x64 `wer.dll`** (MSDL `4A5BE0817c000`,
//!    SHA-256 `914ad22d98975578bc14d821f72e8dfce24f2092f9c299d24ebbaf5408fe8b8b`;
//!    RSDS `wer.pdb` `73B967D92AC143868AFF9F21BDFA12A22`):
//!    - `WerpSetCallBack` (ord `#87`, RVA `0x3395c`, symbol `WerpSetCallBack`):
//!      resolves `CReportHandleInstance *` via `GetInstanceFromHandle`
//!      (`0x3e7c`), returns `E_INVALIDARG (0x80070057)` if NULL, otherwise
//!      stores `pfnCallback` at `+0x10` and `pvContext` at `+0x18`, returning
//!      `S_OK`.
//!    - `CReportManager::ExternalCallbackDocRecoveryNotification` (`0x3e710`):
//!      invokes `pfnCallback(pvContext, &data)` with `hReport`, `dwEvent = 4`,
//!      `hCancelEvent`; nonzero `BOOL` return handles recovery and skips
//!      `DefaultDocRecoveryHandler` (`0x3ed78`), while zero falls through.
//!
//! 2. **Windows 8 RTM (`6.2.9200.16384`, MSDL `501081CC6e000`, `wer.pdb`
//!    `78387D764F934E009F06708FEB413F182`)** and **Windows 8.1 (`6.3.9600.17415`,
//!    MSDL `54503B1284000`, `wer.pdb` `7EF9FEE536B241539C3DB3634F07E4A92`)**:
//!    - `WerpSetCallBack` (Win8 ord `#95` RVA `0xbdc4`; Win8.1 ord `#120` RVA
//!      `0x2c730`): identical 3-arg ABI and semantics.
//!    - Win8.1 `CReportHandleInstance::DoFinalCallback` (`0xe4d0`): zero-init
//!      `0x70`-byte payload, `+0x00 = hReport`, `+0x08 = 7`, `+0x10 = NULL`,
//!      `+0x18 = hrSubmit`.
//!
//! 3. **Windows 10 (`10.0.10240.18519`) x64 `wer.dll`** (MSDL `5E5F690Ca0000`,
//!    SHA-256 `120cd337dd3a3a80a486758cc1bbc2ffd3ef7afa63a06dfcb879430438d36af6`;
//!    RSDS `Wer.pdb` `B8489DB7F9B646C894B809DC3161F32B1`) and **Windows 11
//!    (`10.0.26100.712`) x64 `wer.dll`** (MSDL `4389CF4Aec000`, SHA-256
//!    `c1c0dfb490790a1dd40af49c757cdb36a18a7b3cfaeaf1598267ecae84f60456`;
//!    RSDS `Wer.pdb` `3AC55CE2441D7EDF58D0DC5BB29D06881`):
//!    - `WerpSetCallBack` (Win10 ord `#126` RVA `0x8880`; Win11 ord `#115` RVA
//!      `0x560f0`): identical 3-arg ABI and semantics.
//!    - `CReportManager::ExternalCallbackDocRecoveryNotification` (Win10
//!      `0x35b98`, Win11 `0x6e5c4`): zeroed `0x70`-byte struct (`+0x00=hReport`,
//!      `+0x08=4`, `+0x10=hCancelEvent`); nonzero `BOOL` skips
//!      `DefaultDocRecoveryHandler`, zero falls through.
//!    - `CReportHandleInstance::SubmitReport` (Win10 `0xec20`/`0xf004`, Win11
//!      `0x5ca50`/`0x5cd72`): when pre-cancelled before `ReportProblem`, skips
//!      both recovery and Event `7`; otherwise invokes Event `7` (`+0x00=hReport`,
//!      `+0x08=7`, `+0x10=NULL`, `+0x18=hrSubmit` with `0x001B0003` for
//!      `WER_DISABLED` and `0x801B8001` for `WER_REPORT_CANCELLED`) after
//!      `ReportProblem` completes.
//!
//! # Withheld exports
//! - `WerpRestartApplication` (Win7 `#62` `0x342e0`, Win8 `#64` `0xc7c8`,
//!   Win8.1 `#66` `0x28fe0`, Win10 `#67` `0x92b0`, Win11 `#113` `0x557a0`,
//!   `?WerpRestartApplication@@YAJPEAXPEBG1PEAH2@Z`): requires
//!   `TerminateProcess(hProcess, 0xFF)` and external process launch via
//!   `CreateProcessAsUserW` (plus `WerpLaunchPackagedCWA` on Win11); no
//!   verified local non-launch positive path. Remains withheld.
//! - `WerpIsTransportAvailable` (Win7 `#55` `0xa034`
//!   `?WerpIsTransportAvailable@@YAHXZ` 0-arg `BOOL(void)` vs Win8 `#54`
//!   `0xb48c`, Win8.1 `#54` `0x9060`, Win10 `#55` `0x7ee0`, Win11 `#102`
//!   `0x54de0` `?WerpIsTransportAvailable@@YAJHPEAH@Z` 2-arg
//!   `HRESULT(BOOL, BOOL *)`): breaking Win64 ABI divergence (0-arg `BOOL` vs
//!   2-arg `HRESULT` writing `[rdx]`) and depends on external network/upload
//!   transport (`IsNetworkAlive`/`UtilIsNetworkConnected`); no guest-local WER
//!   transport exists. Remains withheld.
//!
//! # Scope, invariants & parent wiring
//! - Strictly guest-local: validates live `HREPORT` handles and executable
//!   guest callback pointers (`threadpool::valid_callback`), drops all locks
//!   before calling guest code, revalidates report liveness and callback
//!   executability before every dispatch, and prevents re-entrant submission
//!   recursion on the same handle.
//! - Event `0xA` (post-`DefaultDocRecoveryHandler`) is not fabricated because
//!   `recover_submitted_application` does not report whether a recovery
//!   callback was registered and ran.
//! - The synchronous local path has no external cancellation event.
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use std::mem::{offset_of, size_of};
use std::ptr;
use std::sync::Arc;

use crate::kernel32::memory::callback_generation;
use crate::kernel32::threadpool;
use crate::types::{E_INVALIDARG, HANDLE, HRESULT, LPVOID, S_OK};

use super::{wer_state, WER_REPORT_CANCELLED};

/// `ExternalCallbackDocRecoveryNotification` event ID (`wer.dll` Win7 `0x3e75d`,
/// Win10 `0x35be2`, Win11 `0x6e600`).
pub const WER_CALLBACK_DOC_RECOVERY: u32 = 4;

/// Final submission callback event ID (`wer.dll` Win8.1 `0xe4eb`, Win10
/// `0xf008`, Win11 `0x5cd7f`).
pub const WER_CALLBACK_FINAL: u32 = 7;

/// Retail internal submit `HRESULT` mapped to `WER_DISABLED (5)` (`wer.dll`
/// Win10 `0xed26..0xed32`, `0x33f66`).
pub const WER_S_DISABLED: HRESULT = 0x001B_0003;

/// Retail internal submit `HRESULT` mapped to `WER_REPORT_CANCELLED (6)`
/// (`wer.dll` Win10 `0xecf6..0xf0dc`, `0x344fc`).
pub const WER_E_CANCELLED: HRESULT = 0x801B_8001u32 as i32;

/// Win64 `0x70`-byte callback payload passed as `rdx` to `WerpSetCallBack`
/// callbacks (verified in Win8.1 `0xe4d0`, Win10 `0xf004`/`0x35b98`, and
/// Win11 `0x5cd72`/`0x6e5c4`; prefix `0x28` bytes match Win7 `0x3e710`).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct WerCallbackData {
    pub h_report: HANDLE,
    pub event_type: u32,
    pub _pad0: u32,
    pub h_cancel_event: HANDLE,
    pub status: HRESULT,
    pub elapsed_ms: u32,
    pub reserved: [u8; 0x50],
}

const _: () = {
    assert!(size_of::<WerCallbackData>() == 0x70);
    assert!(offset_of!(WerCallbackData, h_report) == 0x00);
    assert!(offset_of!(WerCallbackData, event_type) == 0x08);
    assert!(offset_of!(WerCallbackData, h_cancel_event) == 0x10);
    assert!(offset_of!(WerCallbackData, status) == 0x18);
    assert!(offset_of!(WerCallbackData, elapsed_ms) == 0x1C);
    assert!(offset_of!(WerCallbackData, reserved) == 0x20);
};

impl WerCallbackData {
    fn new(h_report: HANDLE, event_type: u32, status: HRESULT) -> Self {
        Self {
            h_report,
            event_type,
            _pad0: 0,
            h_cancel_event: ptr::null_mut(),
            status,
            elapsed_ms: 0,
            reserved: [0u8; 0x50],
        }
    }
}

pub(super) struct CallbackEntry {
    callback: usize,
    context: usize,
    generation: Option<u64>,
}

impl CallbackEntry {
    unsafe fn notify(&self, data: WerCallbackData) -> bool {
        let Some(payload) = crate::heap::ProcessView::new(size_of::<WerCallbackData>()) else {
            return false;
        };
        payload
            .as_ptr()
            .cast::<WerCallbackData>()
            .write_unaligned(data);
        if !threadpool::valid_callback(self.callback)
            || callback_generation(self.callback) != self.generation
        {
            return false;
        }
        crate::call_guest8(
            self.callback,
            self.context as u64,
            payload.as_ptr() as u64,
            0,
            0,
            0,
            0,
            0,
            0,
        ) as u32
            != 0
    }
}

struct InFlightGuard {
    key: usize,
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        let mut st = wer_state().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(report) = st.reports.get_mut(&self.key) {
            report.dispatching = false;
        }
    }
}

/// `wer.dll!WerpSetCallBack` (Win7 `#87` `0x3395c`, Win8 `#95` `0xbdc4`,
/// Win8.1 `#120` `0x2c730`, Win10 `#126` `0x8880`, Win11 `#115` `0x560f0`).
///
/// Registers or clears (`pfnCallback == NULL`) the guest report callback and
/// opaque context pointer on a live `HREPORT` handle.
pub unsafe extern "win64" fn WerpSetCallBack(
    hReportHandle: HANDLE,
    pfnCallback: LPVOID,
    pvContext: LPVOID,
) -> HRESULT {
    if hReportHandle.is_null() {
        return E_INVALIDARG;
    }
    let cb = pfnCallback as usize;
    if cb != 0 && !threadpool::valid_callback(cb) {
        return E_INVALIDARG;
    }
    let callback = if cb == 0 {
        None
    } else {
        let generation = callback_generation(cb);
        if generation.is_none() && crate::has_guest_dispatcher() {
            return E_INVALIDARG;
        }
        Some(Arc::new(CallbackEntry {
            callback: cb,
            context: pvContext as usize,
            generation,
        }))
    };
    let mut wer = wer_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(report) = wer.reports.get_mut(&(hReportHandle as usize)) else {
        return E_INVALIDARG;
    };
    report.callback = callback;
    S_OK
}

/// Dispatch verified guest-local `WerpSetCallBack` notifications and local
/// application recovery during `WerReportSubmit`.
pub(super) unsafe fn run_submit_callbacks_and_recovery(
    h_report: HANDLE,
    result: u32,
    recover: bool,
    exception: Option<u32>,
) {
    if h_report.is_null() {
        return;
    }
    let key = h_report as usize;

    let (pre_cancelled, doc_cb) = {
        let mut wer = wer_state().lock().unwrap_or_else(|e| e.into_inner());
        let Some(report) = wer.reports.get_mut(&key) else {
            return;
        };
        if report.dispatching {
            return;
        }
        report.dispatching = true;
        (report.submission.cancelled, report.callback.clone())
    };
    let _guard = InFlightGuard { key };

    // Retail SubmitReport (Win10 0xefc5..0xefd8, Win11 0x5cd1e..0x5cd37)
    // short-circuits before ReportProblem and Event 7 when pre-cancelled.
    if pre_cancelled {
        return;
    }

    if recover {
        let handled = doc_cb.is_some_and(|entry| {
            entry.notify(WerCallbackData::new(h_report, WER_CALLBACK_DOC_RECOVERY, 0))
        });
        let still_active = wer_state()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .reports
            .get(&key)
            .is_some_and(|r| !r.submission.cancelled);
        if !handled && still_active {
            crate::kernel32::process::recover_submitted_application(exception);
        }
    }

    // Revalidate handle liveness, cancellation, and current callback before
    // firing Event 7 (Win8.1 0xe4d0, Win10 0xf004, Win11 0x5cd72).
    let final_dispatch = {
        let wer = wer_state().lock().unwrap_or_else(|e| e.into_inner());
        let Some(report) = wer.reports.get(&key) else {
            return;
        };
        let cancelled_now = report.submission.cancelled || result == WER_REPORT_CANCELLED;
        report.callback.clone().map(|entry| (entry, cancelled_now))
    };

    if let Some((entry, cancelled_now)) = final_dispatch {
        let status = if cancelled_now {
            WER_E_CANCELLED
        } else {
            WER_S_DISABLED
        };
        entry.notify(WerCallbackData::new(h_report, WER_CALLBACK_FINAL, status));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::process::{
        ApplicationRecoveryFinished, ApplicationRecoveryInProgress,
        RegisterApplicationRecoveryCallback,
    };
    use crate::misc::wer::{
        WerReportCloseHandle, WerReportCreate, WerReportSubmit, WerpReportCancel,
        WER_CONSENT_APPROVED, WER_CONSENT_DENIED, WER_DISABLED, WER_REPORT_APPLICATION_CRASH,
        WER_REPORT_NON_CRITICAL,
    };
    use crate::strings::to_wide_z;
    use crate::types::{BOOL, FALSE, TRUE};
    use std::sync::atomic::{AtomicU32, Ordering};

    const WER_SUBMIT_HONOR_RECOVERY: u32 = 0x0000_0001;

    // Static app-recovery state so the process-global registration never
    // references a test-local stack variable after a test finishes.
    static APP_REC_CALLS: AtomicU32 = AtomicU32::new(0);
    static APP_REC_PING_OK: AtomicU32 = AtomicU32::new(0);
    static EVENT_SEQ: AtomicU32 = AtomicU32::new(0);
    static APP_REC_ORDER: AtomicU32 = AtomicU32::new(0);

    unsafe extern "win64" fn static_app_recovery_cb(_param: LPVOID) -> u32 {
        let seq = EVENT_SEQ.fetch_add(1, Ordering::AcqRel) + 1;
        APP_REC_ORDER.store(seq, Ordering::Release);
        APP_REC_CALLS.fetch_add(1, Ordering::AcqRel);
        let mut cancelled: BOOL = 123;
        if ApplicationRecoveryInProgress(&mut cancelled) == S_OK && cancelled == FALSE {
            APP_REC_PING_OK.fetch_add(1, Ordering::AcqRel);
        }
        ApplicationRecoveryFinished(TRUE);
        0
    }

    #[derive(Default)]
    struct TraceCtx {
        expected_handle: usize,
        doc_return: BOOL,
        events: Vec<(u32, usize, usize, HRESULT, u32)>,
        orders: Vec<u32>,
        action: u32, // 0=none, 1=clear, 2=replace, 3=close, 4=nested submit, 5=cancel
        alt_cb: usize,
        alt_ctx: usize,
    }

    unsafe extern "win64" fn trace_cb(pv_context: LPVOID, p_data: *mut WerCallbackData) -> BOOL {
        let ctx = &mut *(pv_context as *mut TraceCtx);
        let data = ptr::read_unaligned(p_data);
        assert!(data.reserved.iter().all(|&b| b == 0));
        let seq = EVENT_SEQ.fetch_add(1, Ordering::AcqRel) + 1;
        ctx.orders.push(seq);
        ctx.events.push((
            data.event_type,
            data.h_report as usize,
            data.h_cancel_event as usize,
            data.status,
            data.elapsed_ms,
        ));
        if data.event_type == WER_CALLBACK_DOC_RECOVERY {
            match ctx.action {
                1 => {
                    assert_eq!(
                        WerpSetCallBack(data.h_report, ptr::null_mut(), ptr::null_mut()),
                        S_OK
                    );
                }
                2 => {
                    assert_eq!(
                        WerpSetCallBack(data.h_report, ctx.alt_cb as LPVOID, ctx.alt_ctx as LPVOID),
                        S_OK
                    );
                }
                3 => {
                    assert_eq!(WerReportCloseHandle(data.h_report), S_OK);
                }
                4 => {
                    let mut nested_res = 0u32;
                    assert_eq!(
                        WerReportSubmit(
                            data.h_report,
                            WER_CONSENT_APPROVED,
                            WER_SUBMIT_HONOR_RECOVERY,
                            &mut nested_res
                        ),
                        S_OK
                    );
                }
                5 => {
                    assert_eq!(WerpReportCancel(data.h_report), S_OK);
                }
                _ => {}
            }
            return ctx.doc_return;
        }
        assert_eq!(data.h_report as usize, ctx.expected_handle);
        FALSE
    }

    unsafe extern "win64" fn alt_final_cb(
        pv_context: LPVOID,
        p_data: *mut WerCallbackData,
    ) -> BOOL {
        let ctx = &mut *(pv_context as *mut TraceCtx);
        let data = ptr::read_unaligned(p_data);
        ctx.events.push((
            data.event_type,
            data.h_report as usize,
            data.h_cancel_event as usize,
            data.status,
            data.elapsed_ms,
        ));
        FALSE
    }

    unsafe fn create_report(rep_type: u32) -> HANDLE {
        let ev = to_wide_z("APPCRASH_RECOVERY466");
        let mut h: HANDLE = ptr::null_mut();
        assert_eq!(
            WerReportCreate(ev.as_ptr(), rep_type, ptr::null(), &mut h),
            S_OK
        );
        assert!(!h.is_null());
        h
    }

    #[test]
    fn exports_and_withheld_status_recovery466() {
        assert!(
            crate::lookup("wer.dll", "WerpSetCallBack").is_some_and(|p| !crate::is_wine_stub(p))
        );
        assert!(crate::lookup("wer.dll", "WerpRestartApplication").is_some_and(crate::is_wine_stub));
        assert!(
            crate::lookup("wer.dll", "WerpIsTransportAvailable").is_some_and(crate::is_wine_stub)
        );
    }

    #[test]
    fn rejects_invalid_handles_and_non_exec_callbacks() {
        unsafe {
            let valid_cb = trace_cb as *const () as LPVOID;
            assert_eq!(
                WerpSetCallBack(ptr::null_mut(), valid_cb, ptr::null_mut()),
                E_INVALIDARG
            );
            assert_eq!(
                WerpSetCallBack(0xDEAD_BEEFusize as HANDLE, valid_cb, ptr::null_mut()),
                E_INVALIDARG
            );

            let h = create_report(WER_REPORT_APPLICATION_CRASH);
            let mut stack_buf = [0xC3u8; 16];
            assert_eq!(
                WerpSetCallBack(h, stack_buf.as_mut_ptr() as LPVOID, ptr::null_mut()),
                E_INVALIDARG
            );
            assert_eq!(WerpSetCallBack(h, valid_cb, 0x1234usize as LPVOID), S_OK);
            assert_eq!(
                WerpSetCallBack(h, ptr::null_mut(), 0x5678usize as LPVOID),
                S_OK
            );
            assert_eq!(WerReportCloseHandle(h), S_OK);
            assert_eq!(WerpSetCallBack(h, valid_cb, ptr::null_mut()), E_INVALIDARG);
        }
    }

    #[test]
    fn doc_recovery_handles_or_falls_through_and_final_fires() {
        unsafe {
            assert_eq!(
                RegisterApplicationRecoveryCallback(
                    static_app_recovery_cb as *const () as usize,
                    ptr::null_mut(),
                    5000,
                    0
                ),
                S_OK
            );

            // 1. Custom callback handles Event 4 (returns TRUE) -> skips default app recovery, fires Event 7.
            let h1 = create_report(WER_REPORT_APPLICATION_CRASH);
            let mut ctx1 = TraceCtx {
                expected_handle: h1 as usize,
                doc_return: TRUE,
                ..Default::default()
            };
            let before1 = APP_REC_CALLS.load(Ordering::Acquire);
            assert_eq!(
                WerpSetCallBack(
                    h1,
                    trace_cb as *const () as LPVOID,
                    (&mut ctx1 as *mut TraceCtx) as LPVOID
                ),
                S_OK
            );
            let mut res = 0u32;
            assert_eq!(
                WerReportSubmit(
                    h1,
                    WER_CONSENT_APPROVED,
                    WER_SUBMIT_HONOR_RECOVERY,
                    &mut res
                ),
                S_OK
            );
            assert_eq!(res, WER_DISABLED);
            assert_eq!(APP_REC_CALLS.load(Ordering::Acquire), before1);
            assert_eq!(
                ctx1.events,
                vec![
                    (WER_CALLBACK_DOC_RECOVERY, h1 as usize, 0, 0, 0),
                    (WER_CALLBACK_FINAL, h1 as usize, 0, WER_S_DISABLED, 0),
                ]
            );
            assert_eq!(WerReportCloseHandle(h1), S_OK);

            // 2. Custom callback declines Event 4 (returns FALSE) -> falls through to app recovery, then Event 7.
            let h2 = create_report(WER_REPORT_APPLICATION_CRASH);
            let mut ctx2 = TraceCtx {
                expected_handle: h2 as usize,
                doc_return: FALSE,
                ..Default::default()
            };
            EVENT_SEQ.store(0, Ordering::Release);
            APP_REC_ORDER.store(0, Ordering::Release);
            let before2 = APP_REC_CALLS.load(Ordering::Acquire);
            let ping_before = APP_REC_PING_OK.load(Ordering::Acquire);
            assert_eq!(
                WerpSetCallBack(
                    h2,
                    trace_cb as *const () as LPVOID,
                    (&mut ctx2 as *mut TraceCtx) as LPVOID
                ),
                S_OK
            );
            assert_eq!(
                WerReportSubmit(
                    h2,
                    WER_CONSENT_APPROVED,
                    WER_SUBMIT_HONOR_RECOVERY,
                    &mut res
                ),
                S_OK
            );
            assert_eq!(res, WER_DISABLED);
            assert_eq!(APP_REC_CALLS.load(Ordering::Acquire), before2 + 1);
            assert_eq!(APP_REC_PING_OK.load(Ordering::Acquire), ping_before + 1);
            assert_eq!(ctx2.orders, vec![1, 3]);
            assert_eq!(APP_REC_ORDER.load(Ordering::Acquire), 2);
            assert_eq!(
                ctx2.events,
                vec![
                    (WER_CALLBACK_DOC_RECOVERY, h2 as usize, 0, 0, 0),
                    (WER_CALLBACK_FINAL, h2 as usize, 0, WER_S_DISABLED, 0),
                ]
            );

            // 3. Clearing callback suppresses Event 4 & Event 7 while app recovery still runs.
            ctx2.events.clear();
            let before3 = APP_REC_CALLS.load(Ordering::Acquire);
            assert_eq!(WerpSetCallBack(h2, ptr::null_mut(), ptr::null_mut()), S_OK);
            assert_eq!(
                WerReportSubmit(
                    h2,
                    WER_CONSENT_APPROVED,
                    WER_SUBMIT_HONOR_RECOVERY,
                    &mut res
                ),
                S_OK
            );
            assert_eq!(APP_REC_CALLS.load(Ordering::Acquire), before3 + 1);
            assert!(ctx2.events.is_empty());
            assert_eq!(WerReportCloseHandle(h2), S_OK);

            // 4. Consent denied skips Event 4/recovery and fires Event 7 with WER_E_CANCELLED.
            let h3 = create_report(WER_REPORT_APPLICATION_CRASH);
            let mut ctx3 = TraceCtx {
                expected_handle: h3 as usize,
                doc_return: TRUE,
                ..Default::default()
            };
            assert_eq!(
                WerpSetCallBack(
                    h3,
                    trace_cb as *const () as LPVOID,
                    (&mut ctx3 as *mut TraceCtx) as LPVOID
                ),
                S_OK
            );
            assert_eq!(
                WerReportSubmit(h3, WER_CONSENT_DENIED, WER_SUBMIT_HONOR_RECOVERY, &mut res),
                S_OK
            );
            assert_eq!(res, WER_REPORT_CANCELLED);
            assert_eq!(
                ctx3.events,
                vec![(WER_CALLBACK_FINAL, h3 as usize, 0, WER_E_CANCELLED, 0)]
            );

            // 5. Pre-cancelled report (WerpReportCancel) skips both Event 4 and Event 7.
            ctx3.events.clear();
            assert_eq!(WerpReportCancel(h3), S_OK);
            assert_eq!(
                WerReportSubmit(
                    h3,
                    WER_CONSENT_APPROVED,
                    WER_SUBMIT_HONOR_RECOVERY,
                    &mut res
                ),
                S_OK
            );
            assert_eq!(res, WER_REPORT_CANCELLED);
            assert!(ctx3.events.is_empty());
            assert_eq!(WerReportCloseHandle(h3), S_OK);
        }
    }

    #[test]
    fn reentrant_clear_replace_close_cancel_and_nested_submit_are_safe() {
        unsafe {
            let mut res = 0u32;

            // A. Non-critical report skips Event 4 and fires Event 7 with WER_S_DISABLED.
            let h_nc = create_report(WER_REPORT_NON_CRITICAL);
            let mut ctx_nc = TraceCtx {
                expected_handle: h_nc as usize,
                doc_return: TRUE,
                ..Default::default()
            };
            assert_eq!(
                WerpSetCallBack(
                    h_nc,
                    trace_cb as *const () as LPVOID,
                    (&mut ctx_nc as *mut TraceCtx) as LPVOID
                ),
                S_OK
            );
            assert_eq!(
                WerReportSubmit(
                    h_nc,
                    WER_CONSENT_APPROVED,
                    WER_SUBMIT_HONOR_RECOVERY,
                    &mut res
                ),
                S_OK
            );
            assert_eq!(
                ctx_nc.events,
                vec![(WER_CALLBACK_FINAL, h_nc as usize, 0, WER_S_DISABLED, 0)]
            );
            assert_eq!(WerReportCloseHandle(h_nc), S_OK);

            // B. Clearing callback inside Event 4 suppresses Event 7.
            let h_clr = create_report(WER_REPORT_APPLICATION_CRASH);
            let mut ctx_clr = TraceCtx {
                expected_handle: h_clr as usize,
                doc_return: TRUE,
                action: 1,
                ..Default::default()
            };
            assert_eq!(
                WerpSetCallBack(
                    h_clr,
                    trace_cb as *const () as LPVOID,
                    (&mut ctx_clr as *mut TraceCtx) as LPVOID
                ),
                S_OK
            );
            assert_eq!(
                WerReportSubmit(
                    h_clr,
                    WER_CONSENT_APPROVED,
                    WER_SUBMIT_HONOR_RECOVERY,
                    &mut res
                ),
                S_OK
            );
            assert_eq!(
                ctx_clr.events,
                vec![(WER_CALLBACK_DOC_RECOVERY, h_clr as usize, 0, 0, 0)]
            );
            assert_eq!(WerReportCloseHandle(h_clr), S_OK);

            // C. Replacing callback inside Event 4 delivers Event 7 to replacement.
            let h_rep = create_report(WER_REPORT_APPLICATION_CRASH);
            let mut alt_ctx = TraceCtx {
                expected_handle: h_rep as usize,
                ..Default::default()
            };
            let mut ctx_rep = TraceCtx {
                expected_handle: h_rep as usize,
                doc_return: TRUE,
                action: 2,
                alt_cb: alt_final_cb as *const () as usize,
                alt_ctx: (&mut alt_ctx as *mut TraceCtx) as usize,
                ..Default::default()
            };
            assert_eq!(
                WerpSetCallBack(
                    h_rep,
                    trace_cb as *const () as LPVOID,
                    (&mut ctx_rep as *mut TraceCtx) as LPVOID
                ),
                S_OK
            );
            assert_eq!(
                WerReportSubmit(
                    h_rep,
                    WER_CONSENT_APPROVED,
                    WER_SUBMIT_HONOR_RECOVERY,
                    &mut res
                ),
                S_OK
            );
            assert_eq!(
                ctx_rep.events,
                vec![(WER_CALLBACK_DOC_RECOVERY, h_rep as usize, 0, 0, 0)]
            );
            assert_eq!(
                alt_ctx.events,
                vec![(WER_CALLBACK_FINAL, h_rep as usize, 0, WER_S_DISABLED, 0)]
            );
            assert_eq!(WerReportCloseHandle(h_rep), S_OK);

            // D. Closing handle inside Event 4 safely skips Event 7.
            let h_cls = create_report(WER_REPORT_APPLICATION_CRASH);
            let mut ctx_cls = TraceCtx {
                expected_handle: h_cls as usize,
                doc_return: TRUE,
                action: 3,
                ..Default::default()
            };
            assert_eq!(
                WerpSetCallBack(
                    h_cls,
                    trace_cb as *const () as LPVOID,
                    (&mut ctx_cls as *mut TraceCtx) as LPVOID
                ),
                S_OK
            );
            assert_eq!(
                WerReportSubmit(
                    h_cls,
                    WER_CONSENT_APPROVED,
                    WER_SUBMIT_HONOR_RECOVERY,
                    &mut res
                ),
                S_OK
            );
            assert_eq!(
                ctx_cls.events,
                vec![(WER_CALLBACK_DOC_RECOVERY, h_cls as usize, 0, 0, 0)]
            );

            // E. Nested WerReportSubmit on the same handle inside Event 4 does not recurse.
            let h_nest = create_report(WER_REPORT_APPLICATION_CRASH);
            let mut ctx_nest = TraceCtx {
                expected_handle: h_nest as usize,
                doc_return: TRUE,
                action: 4,
                ..Default::default()
            };
            assert_eq!(
                WerpSetCallBack(
                    h_nest,
                    trace_cb as *const () as LPVOID,
                    (&mut ctx_nest as *mut TraceCtx) as LPVOID
                ),
                S_OK
            );
            assert_eq!(
                WerReportSubmit(
                    h_nest,
                    WER_CONSENT_APPROVED,
                    WER_SUBMIT_HONOR_RECOVERY,
                    &mut res
                ),
                S_OK
            );
            assert_eq!(
                ctx_nest.events,
                vec![
                    (WER_CALLBACK_DOC_RECOVERY, h_nest as usize, 0, 0, 0),
                    (WER_CALLBACK_FINAL, h_nest as usize, 0, WER_S_DISABLED, 0),
                ]
            );
            assert_eq!(WerReportCloseHandle(h_nest), S_OK);

            // F. Cancelling report inside Event 4 delivers WER_E_CANCELLED to Event 7.
            let h_can = create_report(WER_REPORT_APPLICATION_CRASH);
            let mut ctx_can = TraceCtx {
                expected_handle: h_can as usize,
                doc_return: TRUE,
                action: 5,
                ..Default::default()
            };
            assert_eq!(
                WerpSetCallBack(
                    h_can,
                    trace_cb as *const () as LPVOID,
                    (&mut ctx_can as *mut TraceCtx) as LPVOID
                ),
                S_OK
            );
            assert_eq!(
                WerReportSubmit(
                    h_can,
                    WER_CONSENT_APPROVED,
                    WER_SUBMIT_HONOR_RECOVERY,
                    &mut res
                ),
                S_OK
            );
            assert_eq!(
                ctx_can.events,
                vec![
                    (WER_CALLBACK_DOC_RECOVERY, h_can as usize, 0, 0, 0),
                    (WER_CALLBACK_FINAL, h_can as usize, 0, WER_E_CANCELLED, 0),
                ]
            );
            assert_eq!(WerReportCloseHandle(h_can), S_OK);
        }
    }
}
