use super::*;

use super::super::interface::{InputWatch, MethodWatch};
use super::super::malloc;
use super::super::wait::{
    enter_send_receive_modal_loop, registered_message_filter, SendReceiveModalGuard,
};
use super::super::CO_E_NOT_SUPPORTED;
use crate::heap::OutputSpan;
use crate::kernel32::memory::inaccessible;
use crate::misc::ole32;
use crate::types::WAIT_OBJECT_0;
use crate::user32::message::QS_ALLPOSTMESSAGE;

// 2. InternalCMLSendReceive (Classic STA CCliModalLoop::SendReceive)
// ===========================================================================

const OLETLS_APARTMENTTHREADED: u32 = 0x80;
const IINTERNAL_CHANNEL_VTABLE_SLOTS: usize = IINTERNAL_CHANNEL_SEND_RECEIVE2_SLOT + 1;
const IINTERNAL_CHANNEL_VTABLE_BYTES: usize = IINTERNAL_CHANNEL_VTABLE_SLOTS * size_of::<usize>();
const MAX_WAIT_PUMPS: u32 = 64;
const MAX_WAIT_ITERS: u32 = 32;
const MAX_TOTAL_PUMPS: u32 = 256;

thread_local! {
    static CML_DEPTH: Cell<u32> = const { Cell::new(0) };
}

struct CmlDepthGuard;

impl CmlDepthGuard {
    fn enter() -> Option<Self> {
        CML_DEPTH.with(|d| {
            let cur = d.get();
            if cur >= MAX_CML_DEPTH {
                return None;
            }
            d.set(cur + 1);
            Some(Self)
        })
    }
}

impl Drop for CmlDepthGuard {
    fn drop(&mut self) {
        let _ = CML_DEPTH.try_with(|d| d.set(d.get().saturating_sub(1)));
    }
}

/// RAII guard mirroring `CCliModalLoop` (`combase.dll` `10.0.22621.317`
/// `0x20f84` -> `0x20e50` -> `0x20f68`): lazily acquires the Classic STA
/// generation's real `AptCallCtrl`, pushes an actual `SendReceive` modal loop
/// frame for `InternalOleModalLoopBlockFn` and incoming-call matching, pops it
/// on EVERY exit path, and re-posts any deferred `WM_QUIT`.
struct SendReceiveFrameGuard(Option<SendReceiveModalGuard>);

impl SendReceiveFrameGuard {
    fn enter(apt: ApartmentId, wake_mask: u32) -> Result<Self, HRESULT> {
        Ok(Self(Some(enter_send_receive_modal_loop(apt, wake_mask)?)))
    }

    fn inner(&self) -> &SendReceiveModalGuard {
        self.0.as_ref().expect("SendReceiveFrameGuard live")
    }
}

impl Drop for SendReceiveFrameGuard {
    fn drop(&mut self) {
        if let Some(guard) = self.0.take() {
            let quit = guard.take_deferred_quit();
            drop(guard);
            if let Some(code) = quit {
                unsafe {
                    PostQuitMessage(code);
                }
            }
        }
    }
}

fn require_classic_sta() -> Result<ApartmentId, HRESULT> {
    if ole32::thread_state_closing() {
        return Err(CO_E_NOTINITIALIZED);
    }
    let (com_refs, _ole_refs, model, _state) = ole32::thread_snapshot();
    if com_refs == 0 {
        return Err(CO_E_NOTINITIALIZED);
    }
    if model != OLETLS_APARTMENTTHREADED {
        return Err(RPC_E_WRONG_THREAD);
    }
    match current_apartment_id() {
        Some(id @ ApartmentId::Sta(_)) => Ok(id),
        _ => Err(RPC_E_WRONG_THREAD),
    }
}

fn ensure_same_sta(expected: ApartmentId) -> Result<(), HRESULT> {
    match require_classic_sta() {
        Ok(id) if id == expected => Ok(()),
        Ok(_) => Err(RPC_E_WRONG_THREAD),
        Err(hr) => Err(hr),
    }
}

#[inline]
fn ranges_overlap(a_start: usize, a_len: usize, b_start: usize, b_len: usize) -> bool {
    if a_len == 0 || b_len == 0 {
        return false;
    }
    let Some(a_end) = a_start.checked_add(a_len) else {
        return true;
    };
    let Some(b_end) = b_start.checked_add(b_len) else {
        return true;
    };
    a_start < b_end && b_start < a_end
}

#[inline]
fn readable_range(addr: usize, len: usize) -> bool {
    if len == 0 {
        return true;
    }
    if addr == 0 || addr.checked_add(len).is_none() {
        return false;
    }
    if inaccessible(addr, len, false).is_some() {
        return false;
    }
    !unsafe { malloc::extent(addr as *mut c_void) }.is_some_and(|size| size < len)
}

#[inline]
fn writable_range(addr: usize, len: usize) -> bool {
    if len == 0 {
        return true;
    }
    if addr == 0 || addr.checked_add(len).is_none() {
        return false;
    }
    if inaccessible(addr, len, true).is_some() {
        return false;
    }
    !unsafe { malloc::extent(addr as *mut c_void) }.is_some_and(|size| size < len)
}

#[inline]
fn is_retry_result(hr: HRESULT) -> bool {
    matches!(
        hr,
        RPC_E_CALL_REJECTED | RPC_E_SERVERCALL_RETRYLATER | RPC_E_UNEXPECTED | RPC_E_RETRY_ALT
    )
}

/// Lifetime-safe reference to the current STA's registered `IMessageFilter`
/// pinned with [`MethodWatch`] on `AddRef` (1), `Release` (2), and
/// `RetryRejectedCall` (4). Acquired directly from TLS without destructively
/// unregistering and re-registering the filter.
struct CheckedFilterRef(*mut c_void, MethodWatch<3>);

impl CheckedFilterRef {
    unsafe fn retain(ptr: *mut c_void) -> Result<Self, HRESULT> {
        let identity = MethodWatch::capture(ptr, [1, 2, IMESSAGE_FILTER_RETRY_REJECTED_SLOT])?;
        let add_ref = identity.target(1)?;
        if crate::call_guest8(add_ref, ptr as u64, 0, 0, 0, 0, 0, 0, 0) as u32 == 0 {
            return Err(E_POINTER);
        }
        identity.target(2)?;
        Ok(Self(ptr, identity))
    }

    #[inline]
    fn as_ptr(&self) -> *mut c_void {
        self.0
    }
}

impl Drop for CheckedFilterRef {
    fn drop(&mut self) {
        unsafe {
            if let Ok(release) = self.1.target(2) {
                let _ = crate::call_guest8(release, self.0 as u64, 0, 0, 0, 0, 0, 0, 0);
            }
        }
    }
}

unsafe fn validate_channel(p_chnl: *mut c_void) -> Result<(MethodWatch<1>, usize), HRESULT> {
    if !readable_range(p_chnl as usize, size_of::<usize>()) {
        return Err(E_POINTER);
    }
    let vtbl = p_chnl.cast::<*const usize>().read_unaligned();
    if vtbl.is_null() {
        return Err(E_POINTER);
    }
    if crate::has_guest_dispatcher() {
        // Reject built-in host channels (e.g. 9-slot IRpcChannelBuffer2 CCtxChnl)
        // before reading past IUnknown bounds.
        if !readable_range(vtbl as usize, 3 * size_of::<usize>()) {
            return Err(E_POINTER);
        }
        let qi_target = vtbl.read_unaligned();
        if !crate::unwind::is_validated_guest_callback_target(qi_target)
            || !crate::kernel32::threadpool::valid_callback(qi_target)
        {
            return Err(CO_E_NOT_SUPPORTED);
        }
    }
    if !readable_range(vtbl as usize, IINTERNAL_CHANNEL_VTABLE_BYTES) {
        return Err(E_POINTER);
    }
    let sr2_target = vtbl
        .add(IINTERNAL_CHANNEL_SEND_RECEIVE2_SLOT)
        .read_unaligned();
    if sr2_target == 0 {
        return Err(E_NOTIMPL);
    }
    if crate::has_guest_dispatcher() {
        if !crate::unwind::is_validated_guest_callback_target(sr2_target)
            || !crate::kernel32::threadpool::valid_callback(sr2_target)
        {
            return Err(CO_E_NOT_SUPPORTED);
        }
    } else {
        validate_function(sr2_target)?;
    }
    let watch = MethodWatch::capture(p_chnl, [IINTERNAL_CHANNEL_SEND_RECEIVE2_SLOT])?;
    Ok((watch, vtbl as usize))
}

struct LiveCallWatches {
    apt: ApartmentId,
    msg_span: OutputSpan,
    status_span: OutputSpan,
    msg_input: InputWatch,
    status_input: InputWatch,
    chnl_watch: MethodWatch<1>,
}

impl LiveCallWatches {
    fn verify_buffers_live(&self) -> Result<(), HRESULT> {
        ensure_same_sta(self.apt)?;
        if !self.msg_input.live()
            || !self.status_input.live()
            || !self.msg_span.publish(Some(&self.status_span), || {})
        {
            return Err(E_POINTER);
        }
        Ok(())
    }

    unsafe fn verify_send_receive2(&self) -> Result<usize, HRESULT> {
        self.verify_buffers_live()?;
        let target = self
            .chnl_watch
            .target(IINTERNAL_CHANNEL_SEND_RECEIVE2_SLOT)?;
        if crate::has_guest_dispatcher()
            && (!crate::unwind::is_validated_guest_callback_target(target)
                || !crate::kernel32::threadpool::valid_callback(target))
        {
            return Err(E_POINTER);
        }
        Ok(target)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RetryAction {
    Cancel,
    Immediate,
    WaitMs(u32),
}

fn auto_retry_without_filter(hr: HRESULT, auto_retries: &mut u32) -> RetryAction {
    // Retail HandleRejectedCall (`10.0.10240.16384` `0x1645e6`, `10.0.22621.317`
    // `0x1d62e0`): without a registered IMessageFilter, only `RPC_E_UNEXPECTED`
    // (`0x8001FFFF`) enters bounded auto-retry backoff; all other retry results
    // cancel immediately with `RPC_E_CALL_REJECTED`.
    if hr == RPC_E_UNEXPECTED && *auto_retries < MAX_AUTO_RETRIES {
        *auto_retries += 1;
        RetryAction::WaitMs((*auto_retries).saturating_mul(10))
    } else {
        RetryAction::Cancel
    }
}

unsafe fn handle_rejected_call(
    watches: &LiveCallWatches,
    modal: &SendReceiveModalGuard,
    hr: HRESULT,
    start: Instant,
    auto_retries: &mut u32,
) -> Result<RetryAction, HRESULT> {
    let Some(filter_ptr) = registered_message_filter(watches.apt) else {
        return Ok(auto_retry_without_filter(hr, auto_retries));
    };

    let held = CheckedFilterRef::retain(filter_ptr)?;
    // Guest AddRef may uninitialize/reinit the STA, revoke/replace the filter,
    // or free/tamper caller buffers and channel vtable.
    ensure_same_sta(watches.apt)?;
    if registered_message_filter(watches.apt) != Some(filter_ptr) {
        drop(held);
        let _ = watches.verify_send_receive2()?;
        return Ok(auto_retry_without_filter(hr, auto_retries));
    }
    let _ = watches.verify_send_receive2()?;

    let retry_fn = held.1.target(IMESSAGE_FILTER_RETRY_REJECTED_SLOT)?;
    let elapsed = start.elapsed().as_millis().min(u32::MAX as u128) as u32;
    // Retail HandleRejectedCall (`10.0.10240.16384` `0x164557`, `10.0.22621.317`
    // `0x1d625c`): `dwRejectType = (hr == RPC_E_CALL_REJECTED) ? SERVERCALL_REJECTED (1)
    // : SERVERCALL_RETRYLATER (2)`.
    let reject_type = if hr == RPC_E_CALL_REJECTED {
        SERVERCALL_REJECTED
    } else {
        SERVERCALL_RETRYLATER
    };
    let decision = {
        let _filter_guard = modal.enter_msg_filter();
        crate::call_guest8(
            retry_fn,
            held.as_ptr() as u64,
            0, // htaskCallee (retail CCliModalLoop ctor passes dwTIDCallee = 0)
            elapsed as u64,
            reject_type as u64,
            0,
            0,
            0,
            0,
        ) as u32
    };

    drop(held);

    // Revalidate STA generation, caller buffers, and channel after both
    // RetryRejectedCall and Release.
    let _ = watches.verify_send_receive2()?;

    // Retail HandleRejectedCall (`10.0.10240.16384` `0x1645d1..0x16462b`,
    // `10.0.22621.317` `0x1d62ce..0x1d6329`):
    // - `0xFFFFFFFF` (-1): cancel with `RPC_E_CALL_REJECTED`
    // - `0..100`: immediate retry (`RPC_E_SERVERCALL_RETRYLATER`, no wait)
    // - `100..0xFFFFFFFF`: wait & pump (`RPC_S_WAITONTIMER`) then retry
    if decision == u32::MAX {
        Ok(RetryAction::Cancel)
    } else if decision < 100 {
        Ok(RetryAction::Immediate)
    } else {
        Ok(RetryAction::WaitMs(decision))
    }
}

unsafe fn wait_before_retry(
    watches: &LiveCallWatches,
    modal: &SendReceiveModalGuard,
    wait_ms: u32,
    wake_mask: u32,
    total_pumps: &mut u32,
) -> Result<(), HRESULT> {
    const PM_NOYIELD: u32 = 2;
    const VALID_WAKE_MASK: u32 = QS_ALLINPUT | QS_ALLPOSTMESSAGE;

    let bounded_ms = wait_ms.min(MAX_SINGLE_RETRY_WAIT_MS);
    let _timer_guard = modal.enter_retry_timer(bounded_ms);
    let mask = match wake_mask & VALID_WAKE_MASK {
        0 => QS_ALLINPUT,
        m => m,
    };
    let deadline = Instant::now() + std::time::Duration::from_millis(bounded_ms as u64);
    let mut batch_pumps = 0u32;

    for _iter in 0..MAX_WAIT_ITERS {
        let mut last_paint: Option<usize> = None;
        let mut msg = MSG::default();
        while batch_pumps < MAX_WAIT_PUMPS
            && *total_pumps < MAX_TOTAL_PUMPS
            && (modal.peek_controller_ranges(&mut msg, PM_REMOVE | PM_NOYIELD)
                || PeekMessageW(&mut msg, null_mut(), 0, 0, PM_REMOVE | PM_NOYIELD) != FALSE)
        {
            batch_pumps += 1;
            *total_pumps += 1;
            if msg.message == wm::QUIT {
                modal.record_quit(msg.wparam as i32);
                continue;
            }
            // Invalidated windows keep generating WM_PAINT until validated.
            if msg.message == wm::PAINT {
                if last_paint == Some(msg.hwnd) {
                    break;
                }
                last_paint = Some(msg.hwnd);
            }
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
            let _ = watches.verify_send_receive2()?;
        }

        // PeekMessageW dispatches sent messages even when it returns FALSE.
        let _ = watches.verify_send_receive2()?;

        let now = Instant::now();
        if now >= deadline || batch_pumps >= MAX_WAIT_PUMPS || *total_pumps >= MAX_TOTAL_PUMPS {
            break;
        }
        let rem = (deadline - now).as_millis().min(bounded_ms as u128) as u32;
        let wait_rc = MsgWaitForMultipleObjectsEx(0, null(), rem.max(1), mask, 0);
        if wait_rc != WAIT_OBJECT_0 {
            break;
        }
    }

    let _ = watches.verify_send_receive2()?;
    Ok(())
}

/// `HRESULT WINAPI InternalCMLSendReceive(DWORD dwMsgQInputFlag, RPCOLEMESSAGE *pMsg, ULONG *pulStatus, IInternalChannelBuffer *pChnl)`
///
/// Verified against retail Win10 `combase.dll` `10.0.10240.16384` (ord `383`,
/// RVA `0x164c90` -> `CCliModalLoop::SendReceive` `0x164aac`,
/// `HandleRejectedCall` `0x164510`, `IsRetryResult` `0xc19a0`) and corroborated
/// against Win11 `10.0.22621.317` + matching `combase.pdb`
/// (`InternalCMLSendReceive2` `0x1d6cd0` -> `CCliModalLoop::SendReceiveWithRetry`
/// `0x1d6b04`, `IsRetryResult` `0x21604`, `HandleRejectedCall` `0x1d6200`,
/// `WaitBeforeRetry` `0x1d6ba0`, `CSyncClientCall::SendReceive2` `0x88380`
/// `?SendReceive2@CSyncClientCall@@UEAAJPEAUtagRPCOLEMESSAGE@@PEAK@Z` at vtable
/// slot 16 / `+0x80`).
pub unsafe extern "win64" fn InternalCMLSendReceive(
    dw_msg_q_input_flag: u32,
    p_msg: *mut u8,
    pul_status: *mut u32,
    p_chnl: *mut c_void,
) -> HRESULT {
    let apt = match require_classic_sta() {
        Ok(id) => id,
        Err(hr) => return hr,
    };
    if p_msg.is_null() || pul_status.is_null() || p_chnl.is_null() {
        return E_INVALIDARG;
    }

    let Some(msg_span) = OutputSpan::capture(p_msg as usize, RPCOLEMESSAGE_SIZE, writable_range)
    else {
        return E_POINTER;
    };
    let Some(status_span) =
        OutputSpan::capture(pul_status as usize, size_of::<u32>(), writable_range)
    else {
        return E_POINTER;
    };
    let Ok(msg_input) = InputWatch::capture(p_msg as usize, RPCOLEMESSAGE_SIZE) else {
        return E_POINTER;
    };
    let Ok(status_input) = InputWatch::capture(pul_status as usize, size_of::<u32>()) else {
        return E_POINTER;
    };

    let (chnl_watch, chnl_vtbl) = match validate_channel(p_chnl) {
        Ok(v) => v,
        Err(hr) => return hr,
    };

    let msg_addr = p_msg as usize;
    let status_addr = pul_status as usize;
    let chnl_addr = p_chnl as usize;
    if ranges_overlap(msg_addr, RPCOLEMESSAGE_SIZE, status_addr, size_of::<u32>())
        || ranges_overlap(msg_addr, RPCOLEMESSAGE_SIZE, chnl_addr, size_of::<usize>())
        || ranges_overlap(status_addr, size_of::<u32>(), chnl_addr, size_of::<usize>())
        || ranges_overlap(
            msg_addr,
            RPCOLEMESSAGE_SIZE,
            chnl_vtbl,
            IINTERNAL_CHANNEL_VTABLE_BYTES,
        )
        || ranges_overlap(
            status_addr,
            size_of::<u32>(),
            chnl_vtbl,
            IINTERNAL_CHANNEL_VTABLE_BYTES,
        )
    {
        return E_INVALIDARG;
    }

    let Some(_depth_guard) = CmlDepthGuard::enter() else {
        return E_UNEXPECTED;
    };
    let modal_frame = match SendReceiveFrameGuard::enter(apt, dw_msg_q_input_flag) {
        Ok(frame) => frame,
        Err(hr) => return hr,
    };

    let watches = LiveCallWatches {
        apt,
        msg_span,
        status_span,
        msg_input,
        status_input,
        chnl_watch,
    };

    let start = Instant::now();
    let mut auto_retries: u32 = 0;
    let mut total_pumps: u32 = 0;
    let mut final_hr = RPC_E_CALL_REJECTED;

    for attempt in 0..MAX_CML_RETRIES {
        let send_receive2 = match watches.verify_send_receive2() {
            Ok(target) => target,
            Err(hr) => return hr,
        };
        let hr = crate::call_guest8(
            send_receive2,
            p_chnl as u64,
            p_msg as u64,
            pul_status as u64,
            0,
            0,
            0,
            0,
            0,
        ) as HRESULT;

        if let Err(err_hr) = watches.verify_buffers_live() {
            return err_hr;
        }
        if !is_retry_result(hr) {
            return hr;
        }
        if let Err(err_hr) = watches.verify_send_receive2() {
            return err_hr;
        }

        let action = match handle_rejected_call(&watches, modal_frame.inner(), hr, start, &mut auto_retries) {
            Ok(action) => action,
            Err(err_hr) => return err_hr,
        };

        match action {
            RetryAction::Cancel => {
                final_hr = RPC_E_CALL_REJECTED;
                break;
            }
            RetryAction::Immediate => {
                final_hr = RPC_E_SERVERCALL_RETRYLATER;
            }
            RetryAction::WaitMs(wait_ms) => {
                if attempt + 1 >= MAX_CML_RETRIES {
                    final_hr = RPC_E_SERVERCALL_RETRYLATER;
                    break;
                }
                if let Err(wait_hr) = wait_before_retry(
                    &watches,
                    modal_frame.inner(),
                    wait_ms,
                    dw_msg_q_input_flag,
                    &mut total_pumps,
                ) {
                    return wait_hr;
                }
                final_hr = RPC_E_SERVERCALL_RETRYLATER;
            }
        }
    }

    final_hr
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::OnceLock;
    use crate::com::{com_add_ref, com_release, register_vtable_once, ComObj};
    use crate::kernel32::memory::{GetProcessHeap, HeapAlloc, HeapFree};
    use crate::misc::combase::{CoRegisterMessageFilter, CoUninitialize};
    use crate::user32::message::current_queue;
    use std::ptr;
    use std::sync::atomic::AtomicBool;
    use std::sync::Condvar;

    const COINIT_MULTITHREADED: u32 = 0x0;

    #[derive(Clone, Copy)]
    enum ChannelSideEffect {
        None,
        UninitializeCom,
        ReinitStaGeneration,
        RecurseSelf { remaining: u32 },
    }

    #[repr(C)]
    struct TestChannel {
        vtbl: *const usize,
        calls: AtomicU32,
        fail_count: AtomicU32,
        fail_hr: HRESULT,
        side_effect: Cell<ChannelSideEffect>,
        tamper_calls: AtomicU32,
    }

    unsafe extern "win64" fn test_chnl_qi(
        _this: *mut c_void,
        _riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        if !ppv.is_null() {
            ppv.write_unaligned(null_mut());
        }
        E_NOINTERFACE
    }

    unsafe extern "win64" fn test_chnl_ref(_this: *mut c_void) -> u32 {
        1
    }

    unsafe extern "win64" fn test_chnl_sr2(
        this: *mut c_void,
        p_msg: *mut u8,
        pul_status: *mut u32,
    ) -> HRESULT {
        let ch = &*(this as *const TestChannel);
        let idx = ch.calls.fetch_add(1, Ordering::SeqCst);
        match ch.side_effect.get() {
            ChannelSideEffect::None => {}
            ChannelSideEffect::UninitializeCom => {
                CoUninitialize();
            }
            ChannelSideEffect::ReinitStaGeneration => {
                CoUninitialize();
                assert_eq!(CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED), S_OK);
            }
            ChannelSideEffect::RecurseSelf { remaining } => {
                if remaining > 0 {
                    ch.side_effect.set(ChannelSideEffect::RecurseSelf {
                        remaining: remaining - 1,
                    });
                    let mut nested_msg = [0u8; RPCOLEMESSAGE_SIZE];
                    let mut nested_status = 0u32;
                    let hr = InternalCMLSendReceive(
                        QS_ALLINPUT,
                        nested_msg.as_mut_ptr(),
                        &mut nested_status,
                        this,
                    );
                    if hr < 0 {
                        return hr;
                    }
                }
            }
        }
        let _ = p_msg;
        if idx < ch.fail_count.load(Ordering::SeqCst) {
            pul_status.write_unaligned(0x55);
            return ch.fail_hr;
        }
        pul_status.write_unaligned(0x485);
        S_OK
    }

    unsafe extern "win64" fn test_chnl_tampered_sr2(
        this: *mut c_void,
        _p_msg: *mut u8,
        _pul_status: *mut u32,
    ) -> HRESULT {
        let ch = &*(this as *const TestChannel);
        ch.tamper_calls.fetch_add(1, Ordering::SeqCst);
        S_OK
    }

    fn test_chnl_vtbl() -> *const usize {
        static VTBL: OnceLock<[usize; IINTERNAL_CHANNEL_VTABLE_SLOTS]> = OnceLock::new();
        register_vtable_once(&VTBL, || {
            let mut slots = [0usize; IINTERNAL_CHANNEL_VTABLE_SLOTS];
            slots[0] = test_chnl_qi as *const () as usize;
            slots[1] = test_chnl_ref as *const () as usize;
            slots[2] = test_chnl_ref as *const () as usize;
            slots[IINTERNAL_CHANNEL_SEND_RECEIVE2_SLOT] = test_chnl_sr2 as *const () as usize;
            slots
        })
    }

    fn alt_chnl_vtbl() -> *const usize {
        static VTBL: OnceLock<[usize; IINTERNAL_CHANNEL_VTABLE_SLOTS]> = OnceLock::new();
        register_vtable_once(&VTBL, || {
            let mut slots = [0usize; IINTERNAL_CHANNEL_VTABLE_SLOTS];
            slots[0] = test_chnl_qi as *const () as usize;
            slots[1] = test_chnl_ref as *const () as usize;
            slots[2] = test_chnl_ref as *const () as usize;
            slots[IINTERNAL_CHANNEL_SEND_RECEIVE2_SLOT] =
                test_chnl_tampered_sr2 as *const () as usize;
            slots
        })
    }

    fn null_slot16_chnl_vtbl() -> *const usize {
        static VTBL: OnceLock<[usize; IINTERNAL_CHANNEL_VTABLE_SLOTS]> = OnceLock::new();
        register_vtable_once(&VTBL, || {
            let mut slots = [0usize; IINTERNAL_CHANNEL_VTABLE_SLOTS];
            slots[0] = test_chnl_qi as *const () as usize;
            slots[1] = test_chnl_ref as *const () as usize;
            slots[2] = test_chnl_ref as *const () as usize;
            slots
        })
    }

    fn new_channel(fail_count: u32, fail_hr: HRESULT) -> TestChannel {
        TestChannel {
            vtbl: test_chnl_vtbl(),
            calls: AtomicU32::new(0),
            fail_count: AtomicU32::new(fail_count),
            fail_hr,
            side_effect: Cell::new(ChannelSideEffect::None),
            tamper_calls: AtomicU32::new(0),
        }
    }

    #[derive(Clone, Copy)]
    enum FilterRetryEffect {
        None,
        ReinitStaGeneration,
        RevokeSelf,
        FreeAndReuseHeapBlock {
            ptr: usize,
            size: usize,
            reinit_vtbl: usize,
        },
        SwapChannelVtbl {
            chnl: usize,
            new_vtbl: usize,
        },
        OverwriteSlot16 {
            slot16: usize,
            new_target: usize,
        },
        QueuePumpSideEffect {
            free_ptr: usize,
            reinit_sta: bool,
            post_quit: Option<i32>,
        },
    }

    struct TestFilterState {
        retry_rc: Cell<u32>,
        retry_calls: Cell<u32>,
        last_reject_type: Cell<u32>,
        last_htask: Cell<usize>,
        refcount_during_retry: Cell<u32>,
        saw_self_still_registered_in_addref: Cell<bool>,
        fail_next_addref: Cell<bool>,
        revoke_on_next_addref: Cell<bool>,
        retry_effect: Cell<FilterRetryEffect>,
        reallocated_ptr: Cell<usize>,
        destroyed: Arc<AtomicBool>,
    }

    impl TestFilterState {
        fn new(retry_rc: u32, destroyed: Arc<AtomicBool>) -> Self {
            Self {
                retry_rc: Cell::new(retry_rc),
                retry_calls: Cell::new(0),
                last_reject_type: Cell::new(0),
                last_htask: Cell::new(usize::MAX),
                refcount_during_retry: Cell::new(0),
                saw_self_still_registered_in_addref: Cell::new(false),
                fail_next_addref: Cell::new(false),
                revoke_on_next_addref: Cell::new(false),
                retry_effect: Cell::new(FilterRetryEffect::None),
                reallocated_ptr: Cell::new(0),
                destroyed,
            }
        }
    }

    impl Drop for TestFilterState {
        fn drop(&mut self) {
            self.destroyed.store(true, Ordering::SeqCst);
        }
    }

    unsafe extern "win64" fn test_filter_addref(this: *mut ComObj<TestFilterState>) -> u32 {
        let st = ComObj::inner(this);
        if let Some(apt) = current_apartment_id() {
            if registered_message_filter(apt) == Some(this.cast()) {
                st.saw_self_still_registered_in_addref.set(true);
            }
        }
        if st.fail_next_addref.replace(false) {
            return 0;
        }
        let refs = com_add_ref(this);
        if st.revoke_on_next_addref.replace(false) {
            assert_eq!(CoRegisterMessageFilter(null_mut(), null_mut()), S_OK);
        }
        refs
    }

    unsafe extern "win64" fn test_filter_incoming(
        _this: *mut ComObj<TestFilterState>,
        _cat: u32,
        _htask: HANDLE,
        _tick: u32,
        _info: *mut c_void,
    ) -> u32 {
        0
    }

    unsafe extern "win64" fn test_filter_retry(
        this: *mut ComObj<TestFilterState>,
        htask: HANDLE,
        _tick: u32,
        reject_type: u32,
    ) -> u32 {
        let st = ComObj::inner(this);
        st.retry_calls.set(st.retry_calls.get() + 1);
        st.last_htask.set(htask as usize);
        st.last_reject_type.set(reject_type);
        st.refcount_during_retry.set(ComObj::ref_count(this));
        match st.retry_effect.replace(FilterRetryEffect::None) {
            FilterRetryEffect::None => {}
            FilterRetryEffect::ReinitStaGeneration => {
                CoUninitialize();
                assert_eq!(CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED), S_OK);
            }
            FilterRetryEffect::RevokeSelf => {
                assert_eq!(CoRegisterMessageFilter(null_mut(), null_mut()), S_OK);
            }
            FilterRetryEffect::FreeAndReuseHeapBlock {
                ptr,
                size,
                reinit_vtbl,
            } => {
                assert_ne!(HeapFree(GetProcessHeap(), 0, ptr as *mut c_void), 0);
                let reused = HeapAlloc(GetProcessHeap(), 0, size);
                assert!(!reused.is_null());
                ptr::write_bytes(reused.cast::<u8>(), 0, size);
                if reinit_vtbl != 0 {
                    reused.cast::<usize>().write_unaligned(reinit_vtbl);
                }
                st.reallocated_ptr.set(reused as usize);
            }
            FilterRetryEffect::SwapChannelVtbl { chnl, new_vtbl } => {
                (chnl as *mut usize).write_unaligned(new_vtbl);
            }
            FilterRetryEffect::OverwriteSlot16 { slot16, new_target } => {
                (slot16 as *mut usize).write_unaligned(new_target);
            }
            FilterRetryEffect::QueuePumpSideEffect {
                free_ptr,
                reinit_sta,
                post_quit,
            } => {
                if let Some(code) = post_quit {
                    PostQuitMessage(code);
                }
                current_queue().call(move || unsafe {
                    if free_ptr != 0 {
                        assert_ne!(HeapFree(GetProcessHeap(), 0, free_ptr as *mut c_void), 0);
                    }
                    if reinit_sta {
                        CoUninitialize();
                        assert_eq!(CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED), S_OK);
                    }
                });
            }
        }
        st.retry_rc.get()
    }

    unsafe extern "win64" fn test_filter_pending(
        _this: *mut ComObj<TestFilterState>,
        _htask: HANDLE,
        _tick: u32,
        _pending: u32,
    ) -> u32 {
        2
    }

    fn new_filter(retry_rc: u32, destroyed: Arc<AtomicBool>) -> *mut ComObj<TestFilterState> {
        static VT: OnceLock<[usize; 6]> = OnceLock::new();
        let table = register_vtable_once(&VT, || {
            [
                0,
                test_filter_addref as *const () as usize,
                com_release::<TestFilterState> as *const () as usize,
                test_filter_incoming as *const () as usize,
                test_filter_retry as *const () as usize,
                test_filter_pending as *const () as usize,
            ]
        });
        ComObj::new(table, TestFilterState::new(retry_rc, destroyed))
    }

    #[test]
    fn exact_sta_generation_uninit_mta_and_reinit_rejection() {
        // Keep an active MTA on a helper thread so implicit MTA exists process-wide.
        let mta_ready = Arc::new((Mutex::new(false), Condvar::new()));
        let mta_stop = Arc::new((Mutex::new(false), Condvar::new()));
        let r2 = Arc::clone(&mta_ready);
        let s2 = Arc::clone(&mta_stop);
        let mta_thread = std::thread::spawn(move || unsafe {
            assert_eq!(CoInitializeEx(null_mut(), COINIT_MULTITHREADED), S_OK);
            {
                let (lock, cvar) = &*r2;
                *lock.lock().unwrap() = true;
                cvar.notify_all();
            }
            {
                let (lock, cvar) = &*s2;
                let mut done = lock.lock().unwrap();
                while !*done {
                    done = cvar.wait(done).unwrap();
                }
            }
            CoUninitialize();
        });
        {
            let (lock, cvar) = &*mta_ready;
            let mut ready = lock.lock().unwrap();
            while !*ready {
                ready = cvar.wait(ready).unwrap();
            }
        }

        std::thread::spawn(|| unsafe {
            let mut msg = [0u8; RPCOLEMESSAGE_SIZE];
            let mut status = 0u32;
            let mut chnl = new_channel(0, S_OK);

            // 1. Uninitialized thread returns CO_E_NOTINITIALIZED even while MTA exists elsewhere.
            assert_eq!(
                InternalCMLSendReceive(
                    QS_ALLINPUT,
                    msg.as_mut_ptr(),
                    &mut status,
                    (&mut chnl as *mut TestChannel).cast(),
                ),
                CO_E_NOTINITIALIZED
            );

            // 2. Explicit MTA thread returns RPC_E_WRONG_THREAD.
            assert_eq!(CoInitializeEx(null_mut(), COINIT_MULTITHREADED), S_OK);
            assert_eq!(
                InternalCMLSendReceive(
                    QS_ALLINPUT,
                    msg.as_mut_ptr(),
                    &mut status,
                    (&mut chnl as *mut TestChannel).cast(),
                ),
                RPC_E_WRONG_THREAD
            );
            CoUninitialize();

            // 3. SendReceive2 calling CoUninitialize() aborts with CO_E_NOTINITIALIZED.
            assert_eq!(CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED), S_OK);
            chnl = new_channel(3, RPC_E_SERVERCALL_RETRYLATER);
            chnl.side_effect.set(ChannelSideEffect::UninitializeCom);
            assert_eq!(
                InternalCMLSendReceive(
                    QS_ALLINPUT,
                    msg.as_mut_ptr(),
                    &mut status,
                    (&mut chnl as *mut TestChannel).cast(),
                ),
                CO_E_NOTINITIALIZED
            );
            assert_eq!(chnl.calls.load(Ordering::SeqCst), 1);

            // 4. SendReceive2 replacing STA with a new STA generation -> RPC_E_WRONG_THREAD.
            assert_eq!(CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED), S_OK);
            chnl = new_channel(3, RPC_E_SERVERCALL_RETRYLATER);
            chnl.side_effect.set(ChannelSideEffect::ReinitStaGeneration);
            assert_eq!(
                InternalCMLSendReceive(
                    QS_ALLINPUT,
                    msg.as_mut_ptr(),
                    &mut status,
                    (&mut chnl as *mut TestChannel).cast(),
                ),
                RPC_E_WRONG_THREAD
            );
            assert_eq!(chnl.calls.load(Ordering::SeqCst), 1);

            // 5. Filter RetryRejectedCall replacing STA generation -> RPC_E_WRONG_THREAD, no retry.
            let destroyed = Arc::new(AtomicBool::new(false));
            let flt = new_filter(0, Arc::clone(&destroyed));
            assert_eq!(CoRegisterMessageFilter(flt.cast(), null_mut()), S_OK);
            ComObj::inner(flt)
                .retry_effect
                .set(FilterRetryEffect::ReinitStaGeneration);
            chnl = new_channel(3, RPC_E_SERVERCALL_RETRYLATER);
            assert_eq!(
                InternalCMLSendReceive(
                    QS_ALLINPUT,
                    msg.as_mut_ptr(),
                    &mut status,
                    (&mut chnl as *mut TestChannel).cast(),
                ),
                RPC_E_WRONG_THREAD
            );
            assert_eq!(chnl.calls.load(Ordering::SeqCst), 1);
            assert_eq!(ComObj::inner(flt).retry_calls.get(), 1);
            assert_eq!(com_release(flt), 0);
            assert!(destroyed.load(Ordering::SeqCst));

            // 6. Message pump callback replacing STA generation -> RPC_E_WRONG_THREAD, no retry.
            let destroyed2 = Arc::new(AtomicBool::new(false));
            let flt2 = new_filter(105, Arc::clone(&destroyed2));
            assert_eq!(CoRegisterMessageFilter(flt2.cast(), null_mut()), S_OK);
            ComObj::inner(flt2)
                .retry_effect
                .set(FilterRetryEffect::QueuePumpSideEffect {
                    free_ptr: 0,
                    reinit_sta: true,
                    post_quit: None,
                });
            chnl = new_channel(3, RPC_E_SERVERCALL_RETRYLATER);
            assert_eq!(
                InternalCMLSendReceive(
                    QS_ALLINPUT,
                    msg.as_mut_ptr(),
                    &mut status,
                    (&mut chnl as *mut TestChannel).cast(),
                ),
                RPC_E_WRONG_THREAD
            );
            assert_eq!(chnl.calls.load(Ordering::SeqCst), 1);
            assert_eq!(com_release(flt2), 0);
            assert!(destroyed2.load(Ordering::SeqCst));

            CoUninitialize();
        })
        .join()
        .unwrap();

        {
            let (lock, cvar) = &*mta_stop;
            *lock.lock().unwrap() = true;
            cvar.notify_all();
        }
        mta_thread.join().unwrap();
    }

    #[test]
    fn watches_reject_overlap_uaf_reuse_and_vtable_tamper() {
        std::thread::spawn(|| unsafe {
            assert_eq!(CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED), S_OK);

            // 1. Aliasing / overlap between p_msg, pul_status, and p_chnl rejected.
            let mut msg = [0u8; RPCOLEMESSAGE_SIZE];
            let mut status = 0u32;
            let mut chnl = new_channel(0, S_OK);
            assert_eq!(
                InternalCMLSendReceive(
                    QS_ALLINPUT,
                    msg.as_mut_ptr(),
                    msg.as_mut_ptr().add(8).cast::<u32>(),
                    (&mut chnl as *mut TestChannel).cast(),
                ),
                E_INVALIDARG
            );
            assert_eq!(chnl.calls.load(Ordering::SeqCst), 0);

            // 2. Null slot 16 -> E_NOTIMPL; short 9-slot heap vtable -> E_POINTER.
            let mut null_sr2 = TestChannel {
                vtbl: null_slot16_chnl_vtbl(),
                ..new_channel(0, S_OK)
            };
            assert_eq!(
                InternalCMLSendReceive(
                    QS_ALLINPUT,
                    msg.as_mut_ptr(),
                    &mut status,
                    (&mut null_sr2 as *mut TestChannel).cast(),
                ),
                E_NOTIMPL
            );
            let short_vtbl = HeapAlloc(GetProcessHeap(), 0, 9 * size_of::<usize>()).cast::<usize>();
            assert!(!short_vtbl.is_null());
            ptr::write_bytes(short_vtbl.cast::<u8>(), 0, 9 * size_of::<usize>());
            let mut short_chnl = TestChannel {
                vtbl: short_vtbl.cast_const(),
                ..new_channel(0, S_OK)
            };
            assert_eq!(
                InternalCMLSendReceive(
                    QS_ALLINPUT,
                    msg.as_mut_ptr(),
                    &mut status,
                    (&mut short_chnl as *mut TestChannel).cast(),
                ),
                E_POINTER
            );
            assert_ne!(HeapFree(GetProcessHeap(), 0, short_vtbl.cast()), 0);

            // 3. p_msg freed + reallocated during RetryRejectedCall caught by OutputSpan/InputWatch.
            let destroyed = Arc::new(AtomicBool::new(false));
            let flt = new_filter(0, Arc::clone(&destroyed));
            assert_eq!(CoRegisterMessageFilter(flt.cast(), null_mut()), S_OK);

            let heap_msg = HeapAlloc(GetProcessHeap(), 0, RPCOLEMESSAGE_SIZE).cast::<u8>();
            assert!(!heap_msg.is_null());
            ptr::write_bytes(heap_msg, 0, RPCOLEMESSAGE_SIZE);
            ComObj::inner(flt)
                .retry_effect
                .set(FilterRetryEffect::FreeAndReuseHeapBlock {
                    ptr: heap_msg as usize,
                    size: RPCOLEMESSAGE_SIZE,
                    reinit_vtbl: 0,
                });
            chnl = new_channel(3, RPC_E_SERVERCALL_RETRYLATER);
            assert_eq!(
                InternalCMLSendReceive(
                    QS_ALLINPUT,
                    heap_msg,
                    &mut status,
                    (&mut chnl as *mut TestChannel).cast(),
                ),
                E_POINTER
            );
            assert_eq!(chnl.calls.load(Ordering::SeqCst), 1);
            let reused = ComObj::inner(flt).reallocated_ptr.replace(0);
            assert_ne!(reused, 0);
            assert_ne!(HeapFree(GetProcessHeap(), 0, reused as *mut c_void), 0);

            // 4. Channel vtable pointer swap during RetryRejectedCall caught by MethodWatch.
            chnl = new_channel(3, RPC_E_SERVERCALL_RETRYLATER);
            ComObj::inner(flt)
                .retry_effect
                .set(FilterRetryEffect::SwapChannelVtbl {
                    chnl: (&mut chnl as *mut TestChannel) as usize,
                    new_vtbl: alt_chnl_vtbl() as usize,
                });
            assert_eq!(
                InternalCMLSendReceive(
                    QS_ALLINPUT,
                    msg.as_mut_ptr(),
                    &mut status,
                    (&mut chnl as *mut TestChannel).cast(),
                ),
                E_POINTER
            );
            assert_eq!(chnl.calls.load(Ordering::SeqCst), 1);
            assert_eq!(chnl.tamper_calls.load(Ordering::SeqCst), 0);

            // 5. In-place slot 16 overwrite on mutable heap vtable caught by MethodWatch.
            let mut_vtbl =
                HeapAlloc(GetProcessHeap(), 0, IINTERNAL_CHANNEL_VTABLE_BYTES).cast::<usize>();
            assert!(!mut_vtbl.is_null());
            ptr::write_bytes(mut_vtbl.cast::<u8>(), 0, IINTERNAL_CHANNEL_VTABLE_BYTES);
            let orig_sr2 = test_chnl_sr2 as *const () as usize;
            let alt_sr2 = test_chnl_tampered_sr2 as *const () as usize;
            crate::register_native_va(orig_sr2 as u64, orig_sr2);
            crate::register_native_va(alt_sr2 as u64, alt_sr2);
            mut_vtbl
                .add(IINTERNAL_CHANNEL_SEND_RECEIVE2_SLOT)
                .write_unaligned(orig_sr2);
            let mut mut_chnl = TestChannel {
                vtbl: mut_vtbl.cast_const(),
                ..new_channel(3, RPC_E_SERVERCALL_RETRYLATER)
            };
            ComObj::inner(flt)
                .retry_effect
                .set(FilterRetryEffect::OverwriteSlot16 {
                    slot16: mut_vtbl.add(IINTERNAL_CHANNEL_SEND_RECEIVE2_SLOT) as usize,
                    new_target: alt_sr2,
                });
            assert_eq!(
                InternalCMLSendReceive(
                    QS_ALLINPUT,
                    msg.as_mut_ptr(),
                    &mut status,
                    (&mut mut_chnl as *mut TestChannel).cast(),
                ),
                E_POINTER
            );
            assert_eq!(mut_chnl.calls.load(Ordering::SeqCst), 1);
            assert_eq!(mut_chnl.tamper_calls.load(Ordering::SeqCst), 0);
            assert_ne!(HeapFree(GetProcessHeap(), 0, mut_vtbl.cast()), 0);

            // 6. Heap-allocated channel freed + reused during RetryRejectedCall caught by MethodWatch.
            let heap_chnl =
                HeapAlloc(GetProcessHeap(), 0, size_of::<TestChannel>()).cast::<TestChannel>();
            assert!(!heap_chnl.is_null());
            heap_chnl.write_unaligned(new_channel(3, RPC_E_SERVERCALL_RETRYLATER));
            ComObj::inner(flt)
                .retry_effect
                .set(FilterRetryEffect::FreeAndReuseHeapBlock {
                    ptr: heap_chnl as usize,
                    size: size_of::<TestChannel>(),
                    reinit_vtbl: test_chnl_vtbl() as usize,
                });
            assert_eq!(
                InternalCMLSendReceive(
                    QS_ALLINPUT,
                    msg.as_mut_ptr(),
                    &mut status,
                    heap_chnl.cast(),
                ),
                E_POINTER
            );
            let reused_ch = ComObj::inner(flt).reallocated_ptr.replace(0);
            assert_ne!(reused_ch, 0);
            assert_ne!(HeapFree(GetProcessHeap(), 0, reused_ch as *mut c_void), 0);

            assert_eq!(CoRegisterMessageFilter(null_mut(), null_mut()), S_OK);
            assert_eq!(com_release(flt), 0);
            assert!(destroyed.load(Ordering::SeqCst));
            CoUninitialize();
        })
        .join()
        .unwrap();
    }

    #[test]
    fn safe_filter_acquisition_reject_types_and_revocation() {
        std::thread::spawn(|| unsafe {
            assert_eq!(CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED), S_OK);

            let mut msg = [0u8; RPCOLEMESSAGE_SIZE];
            let mut status = 0u32;

            // 1. Exact retail dwRejectType mapping and non-destructive AddRef acquisition.
            let destroyed = Arc::new(AtomicBool::new(false));
            let flt = new_filter(u32::MAX, Arc::clone(&destroyed));
            assert_eq!(CoRegisterMessageFilter(flt.cast(), null_mut()), S_OK);

            for (hr, expected_reject_type) in [
                (RPC_E_CALL_REJECTED, SERVERCALL_REJECTED),
                (RPC_E_SERVERCALL_RETRYLATER, SERVERCALL_RETRYLATER),
                (RPC_E_UNEXPECTED, SERVERCALL_RETRYLATER),
                (RPC_E_RETRY_ALT, SERVERCALL_RETRYLATER),
            ] {
                ComObj::inner(flt)
                    .saw_self_still_registered_in_addref
                    .set(false);
                let mut chnl = new_channel(1, hr);
                assert_eq!(
                    InternalCMLSendReceive(
                        QS_ALLINPUT,
                        msg.as_mut_ptr(),
                        &mut status,
                        (&mut chnl as *mut TestChannel).cast(),
                    ),
                    RPC_E_CALL_REJECTED
                );
                assert!(ComObj::inner(flt).saw_self_still_registered_in_addref.get());
                assert_eq!(ComObj::inner(flt).refcount_during_retry.get(), 3);
                assert_eq!(ComObj::inner(flt).last_htask.get(), 0);
                assert_eq!(
                    ComObj::inner(flt).last_reject_type.get(),
                    expected_reject_type
                );
            }

            // 2. Threshold 99 -> immediate retry (does NOT pump posted message); 100 -> pumps.
            let ping_msg = wm::USER + 0x485;
            current_queue().post(MSG {
                message: ping_msg,
                ..MSG::default()
            });
            ComObj::inner(flt).retry_rc.set(99);
            let mut chnl = new_channel(1, RPC_E_SERVERCALL_RETRYLATER);
            assert_eq!(
                InternalCMLSendReceive(
                    QS_ALLINPUT,
                    msg.as_mut_ptr(),
                    &mut status,
                    (&mut chnl as *mut TestChannel).cast(),
                ),
                S_OK
            );
            assert_eq!(chnl.calls.load(Ordering::SeqCst), 2);
            let mut peeked = MSG::default();
            assert_eq!(
                PeekMessageW(&mut peeked, null_mut(), ping_msg, ping_msg, PM_REMOVE),
                TRUE
            );

            current_queue().post(MSG {
                message: ping_msg,
                ..MSG::default()
            });
            ComObj::inner(flt).retry_rc.set(100);
            chnl = new_channel(1, RPC_E_SERVERCALL_RETRYLATER);
            assert_eq!(
                InternalCMLSendReceive(
                    QS_ALLINPUT,
                    msg.as_mut_ptr(),
                    &mut status,
                    (&mut chnl as *mut TestChannel).cast(),
                ),
                S_OK
            );
            assert_eq!(chnl.calls.load(Ordering::SeqCst), 2);
            assert_eq!(
                PeekMessageW(&mut peeked, null_mut(), ping_msg, ping_msg, PM_REMOVE),
                FALSE
            );

            // 3. AddRef returning 0 fails E_POINTER without invoking RetryRejectedCall.
            let calls_before = ComObj::inner(flt).retry_calls.get();
            ComObj::inner(flt).fail_next_addref.set(true);
            chnl = new_channel(1, RPC_E_SERVERCALL_RETRYLATER);
            assert_eq!(
                InternalCMLSendReceive(
                    QS_ALLINPUT,
                    msg.as_mut_ptr(),
                    &mut status,
                    (&mut chnl as *mut TestChannel).cast(),
                ),
                E_POINTER
            );
            assert_eq!(ComObj::inner(flt).retry_calls.get(), calls_before);

            // 4. AddRef revoking the filter skips RetryRejectedCall and cancels cleanly.
            ComObj::inner(flt).revoke_on_next_addref.set(true);
            chnl = new_channel(1, RPC_E_SERVERCALL_RETRYLATER);
            assert_eq!(
                InternalCMLSendReceive(
                    QS_ALLINPUT,
                    msg.as_mut_ptr(),
                    &mut status,
                    (&mut chnl as *mut TestChannel).cast(),
                ),
                RPC_E_CALL_REJECTED
            );
            assert_eq!(ComObj::inner(flt).retry_calls.get(), calls_before);
            assert_eq!(com_release(flt), 0);
            assert!(destroyed.load(Ordering::SeqCst));

            // 5. Filter that owns only the registration ref and revokes itself inside
            //    RetryRejectedCall stays alive via CheckedFilterRef until Release.
            let self_destroyed = Arc::new(AtomicBool::new(false));
            let self_flt = new_filter(u32::MAX, Arc::clone(&self_destroyed));
            assert_eq!(CoRegisterMessageFilter(self_flt.cast(), null_mut()), S_OK);
            assert_eq!(com_release(self_flt), 1); // Only TLS registration holds a ref now.
            ComObj::inner(self_flt)
                .retry_effect
                .set(FilterRetryEffect::RevokeSelf);
            chnl = new_channel(1, RPC_E_SERVERCALL_RETRYLATER);
            assert_eq!(
                InternalCMLSendReceive(
                    QS_ALLINPUT,
                    msg.as_mut_ptr(),
                    &mut status,
                    (&mut chnl as *mut TestChannel).cast(),
                ),
                RPC_E_CALL_REJECTED
            );
            assert!(self_destroyed.load(Ordering::SeqCst));

            // 6. Registered filter with NULL slot 4 returns E_NOTIMPL cleanly.
            static NO_SLOT4_VT: OnceLock<[usize; 6]> = OnceLock::new();
            let no_slot4_vt = register_vtable_once(&NO_SLOT4_VT, || {
                [
                    0,
                    com_add_ref::<TestFilterState> as *const () as usize,
                    com_release::<TestFilterState> as *const () as usize,
                    test_filter_incoming as *const () as usize,
                    0,
                    test_filter_pending as *const () as usize,
                ]
            });
            let d4 = Arc::new(AtomicBool::new(false));
            let no_slot4 = ComObj::new(no_slot4_vt, TestFilterState::new(0, Arc::clone(&d4)));
            assert_eq!(CoRegisterMessageFilter(no_slot4.cast(), null_mut()), S_OK);
            chnl = new_channel(1, RPC_E_SERVERCALL_RETRYLATER);
            assert_eq!(
                InternalCMLSendReceive(
                    QS_ALLINPUT,
                    msg.as_mut_ptr(),
                    &mut status,
                    (&mut chnl as *mut TestChannel).cast(),
                ),
                E_NOTIMPL
            );
            assert_eq!(CoRegisterMessageFilter(null_mut(), null_mut()), S_OK);
            assert_eq!(com_release(no_slot4), 0);
            assert!(d4.load(Ordering::SeqCst));

            CoUninitialize();
        })
        .join()
        .unwrap();
    }

    #[test]
    fn caps_retries_reentry_depth_and_guards_wm_quit_on_error() {
        std::thread::spawn(|| unsafe {
            assert_eq!(CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED), S_OK);

            let mut msg = [0u8; RPCOLEMESSAGE_SIZE];
            let mut status = 0u32;

            // 1. No filter + persistent RPC_E_UNEXPECTED stops after MAX_AUTO_RETRIES -> RPC_E_CALL_REJECTED.
            let mut chnl = new_channel(u32::MAX, RPC_E_UNEXPECTED);
            assert_eq!(
                InternalCMLSendReceive(
                    QS_ALLINPUT,
                    msg.as_mut_ptr(),
                    &mut status,
                    (&mut chnl as *mut TestChannel).cast(),
                ),
                RPC_E_CALL_REJECTED
            );
            assert_eq!(chnl.calls.load(Ordering::SeqCst), MAX_AUTO_RETRIES + 1);

            // 2. Persistent immediate retry is capped at MAX_CML_RETRIES -> RPC_E_SERVERCALL_RETRYLATER.
            let destroyed = Arc::new(AtomicBool::new(false));
            let flt = new_filter(0, Arc::clone(&destroyed));
            assert_eq!(CoRegisterMessageFilter(flt.cast(), null_mut()), S_OK);
            chnl = new_channel(u32::MAX, RPC_E_SERVERCALL_RETRYLATER);
            assert_eq!(
                InternalCMLSendReceive(
                    QS_ALLINPUT,
                    msg.as_mut_ptr(),
                    &mut status,
                    (&mut chnl as *mut TestChannel).cast(),
                ),
                RPC_E_SERVERCALL_RETRYLATER
            );
            assert_eq!(chnl.calls.load(Ordering::SeqCst), MAX_CML_RETRIES);

            // 3. Recursive reentry past MAX_CML_DEPTH returns E_UNEXPECTED and unwinds cleanly.
            chnl = new_channel(0, S_OK);
            chnl.side_effect.set(ChannelSideEffect::RecurseSelf {
                remaining: MAX_CML_DEPTH,
            });
            assert_eq!(
                InternalCMLSendReceive(
                    QS_ALLINPUT,
                    msg.as_mut_ptr(),
                    &mut status,
                    (&mut chnl as *mut TestChannel).cast(),
                ),
                E_UNEXPECTED
            );
            assert_eq!(CML_DEPTH.with(|d| d.get()), 0);
            // Subsequent call succeeds after depth unwind.
            chnl = new_channel(0, S_OK);
            assert_eq!(
                InternalCMLSendReceive(
                    QS_ALLINPUT,
                    msg.as_mut_ptr(),
                    &mut status,
                    (&mut chnl as *mut TestChannel).cast(),
                ),
                S_OK
            );

            // 4. WM_QUIT is preserved even when a message-pump callback frees pul_status (E_POINTER).
            let heap_status = HeapAlloc(GetProcessHeap(), 0, size_of::<u32>()).cast::<u32>();
            assert!(!heap_status.is_null());
            heap_status.write_unaligned(0);
            ComObj::inner(flt).retry_rc.set(105);
            ComObj::inner(flt)
                .retry_effect
                .set(FilterRetryEffect::QueuePumpSideEffect {
                    free_ptr: heap_status as usize,
                    reinit_sta: false,
                    post_quit: Some(0x77),
                });
            chnl = new_channel(2, RPC_E_SERVERCALL_RETRYLATER);
            assert_eq!(
                InternalCMLSendReceive(
                    QS_ALLINPUT,
                    msg.as_mut_ptr(),
                    heap_status,
                    (&mut chnl as *mut TestChannel).cast(),
                ),
                E_POINTER
            );
            assert_eq!(chnl.calls.load(Ordering::SeqCst), 1);

            let mut qmsg = MSG::default();
            assert_eq!(
                PeekMessageW(&mut qmsg, null_mut(), wm::QUIT, wm::QUIT, PM_REMOVE),
                TRUE
            );
            assert_eq!(qmsg.message, wm::QUIT);
            assert_eq!(qmsg.wparam, 0x77usize);

            assert_eq!(CoRegisterMessageFilter(null_mut(), null_mut()), S_OK);
            assert_eq!(com_release(flt), 0);
            assert!(destroyed.load(Ordering::SeqCst));
            CoUninitialize();
        })
        .join()
        .unwrap();
    }

    #[test]
    fn send_receive_lazily_acquires_controller_and_drives_modal_block_incoming_nested_and_quit() {
        use super::super::super::ole_tls;
        use super::super::super::wait::InternalSetAptCallCtrlOnTlsIfRequired;
        use crate::kernel32::threads::{CloseHandle, CreateEventW, SetEvent};
        use crate::misc::combase::{
            CoWaitForMultipleHandles, InternalOleModalLoopBlockFn, InternalSTAInvoke,
        };
        use std::sync::atomic::{AtomicI32, AtomicUsize};

        const RPC_S_CALLPENDING: HRESULT = 0x8001_0115u32 as i32;
        const WM_DDE_FIRST: u32 = 0x03e0;
        const CALLCAT_SYNCHRONOUS: u32 = 1;
        const CALLCAT_ASYNC: u32 = 2;
        const CALLTYPE_TOPLEVEL: u32 = 1;
        const CALLTYPE_NESTED: u32 = 2;
        const CALLTYPE_ASYNC_CALLPENDING: u32 = 5;
        const PENDINGTYPE_TOPLEVEL: u32 = 1;
        const PENDINGTYPE_NESTED: u32 = 2;
        const IID_PROBE: Guid = guid("22334455-6677-8899-aabb-ccddeeff0011");

        #[repr(C)]
        #[allow(dead_code)]
        struct ServerIface {
            length: u32,
            iid: Guid,
            pad: [u8; 0x4c],
        }

        #[repr(C)]
        #[allow(dead_code)]
        struct ProbeStub {
            vtbl: *const usize,
            invokes: AtomicU32,
        }

        unsafe extern "win64" fn probe_stub_invoke(
            this: *mut c_void,
            _p_msg: *mut c_void,
            _p_chnl: *mut c_void,
        ) -> HRESULT {
            (*(this as *const ProbeStub))
                .invokes
                .fetch_add(1, Ordering::SeqCst);
            S_OK
        }

        struct ProbeFilter {
            last_call_type: AtomicU32,
            saw_pending_toplevel: AtomicU32,
            saw_pending_nested: AtomicU32,
        }

        unsafe extern "win64" fn pf_incoming(
            this: *mut ComObj<ProbeFilter>,
            call_type: u32,
            _htask: HANDLE,
            _tick: u32,
            _info: *mut c_void,
        ) -> u32 {
            ComObj::inner(this)
                .last_call_type
                .store(call_type, Ordering::SeqCst);
            0
        }

        unsafe extern "win64" fn pf_retry(
            _this: *mut ComObj<ProbeFilter>,
            _htask: HANDLE,
            _tick: u32,
            _reject_type: u32,
        ) -> u32 {
            u32::MAX
        }

        unsafe extern "win64" fn pf_pending(
            this: *mut ComObj<ProbeFilter>,
            _htask: HANDLE,
            _tick: u32,
            pending_type: u32,
        ) -> u32 {
            let st = ComObj::inner(this);
            if pending_type == PENDINGTYPE_TOPLEVEL {
                st.saw_pending_toplevel.fetch_add(1, Ordering::SeqCst);
            } else if pending_type == PENDINGTYPE_NESTED {
                st.saw_pending_nested.fetch_add(1, Ordering::SeqCst);
            }
            2
        }

        #[repr(C)]
        #[allow(dead_code)]
        struct ProbeChannel {
            vtbl: *const usize,
            ctrl_in_sr: AtomicUsize,
            top_cml_in_sr: AtomicUsize,
            block_hr_wake: AtomicI32,
            block_hr_bounded: AtomicI32,
            cb_ran: AtomicU32,
            sync_type_in_sr: AtomicU32,
            async_type_in_sr: AtomicU32,
            sync_type_after_nested: AtomicU32,
            filter: *mut ComObj<ProbeFilter>,
            stub: *mut ProbeStub,
            iface: *mut ServerIface,
        }

        unsafe extern "win64" fn probe_chnl_sr2(
            this: *mut c_void,
            _p_msg: *mut u8,
            pul_status: *mut u32,
        ) -> HRESULT {
            let ch = &*(this as *const ProbeChannel);

            // 1. Lazy controller already exists; explicit install publishes the same mirror
            //    with +0x08 == 0 (never a host pointer).
            assert_eq!(InternalSetAptCallCtrlOnTlsIfRequired(), S_OK);
            let teb = crate::teb::current();
            let tls = crate::teb::field::<*mut u8>(teb, ole_tls::RESERVED_FOR_OLE);
            assert!(!tls.is_null());
            let ctrl_addr = tls
                .add(ole_tls::CALL_CTRL_OFFSET)
                .cast::<usize>()
                .read_unaligned();
            ch.ctrl_in_sr.store(ctrl_addr, Ordering::SeqCst);
            ch.top_cml_in_sr.store(
                (ctrl_addr as *const u8)
                    .add(0x08)
                    .cast::<usize>()
                    .read_unaligned(),
                Ordering::SeqCst,
            );

            // 2. InternalOleModalLoopBlockFn runs on the SendReceive modal frame:
            //    dispatches queued callback + DDE range, preserves unrelated WM_USER,
            //    and defers WM_QUIT until InternalCMLSendReceive exits.
            let ping_user = wm::USER + 0x52;
            current_queue().post(MSG {
                message: ping_user,
                ..MSG::default()
            });
            current_queue().post(MSG {
                message: WM_DDE_FIRST,
                ..MSG::default()
            });
            PostQuitMessage(0x51);
            let ch_addr = this as usize;
            current_queue().call(move || unsafe {
                (*(ch_addr as *const ProbeChannel))
                    .cb_ran
                    .fetch_add(1, Ordering::SeqCst);
            });
            ch.block_hr_wake
                .store(InternalOleModalLoopBlockFn(), Ordering::SeqCst);

            let mut peeked = MSG::default();
            assert_eq!(
                PeekMessageW(&mut peeked, null_mut(), WM_DDE_FIRST, WM_DDE_FIRST, PM_REMOVE),
                FALSE
            );
            assert_eq!(
                PeekMessageW(&mut peeked, null_mut(), wm::QUIT, wm::QUIT, PM_REMOVE),
                FALSE
            );
            assert_eq!(
                PeekMessageW(&mut peeked, null_mut(), ping_user, ping_user, PM_REMOVE),
                TRUE
            );

            // 3. Bounded wait: empty queue returns RPC_S_CALLPENDING without hanging.
            let t0 = Instant::now();
            ch.block_hr_bounded
                .store(InternalOleModalLoopBlockFn(), Ordering::SeqCst);
            assert!(t0.elapsed() < std::time::Duration::from_secs(2));

            // 4. Incoming-call matching sees active SendReceive modal frame.
            let mut in_msg = [0u8; RPCOLEMESSAGE_SIZE];
            in_msg
                .as_mut_ptr()
                .add(0x1c)
                .cast::<u32>()
                .write_unaligned(3);
            in_msg
                .as_mut_ptr()
                .add(0x28)
                .cast::<usize>()
                .write_unaligned(ch.iface as usize);
            let mut fault = u32::MAX;
            assert_eq!(
                InternalSTAInvoke(
                    in_msg.as_mut_ptr().cast(),
                    CALLCAT_SYNCHRONOUS,
                    ch.stub.cast(),
                    this,
                    null_mut(),
                    null_mut(),
                    &mut fault,
                ),
                S_OK
            );
            ch.sync_type_in_sr.store(
                ComObj::inner(ch.filter)
                    .last_call_type
                    .load(Ordering::SeqCst),
                Ordering::SeqCst,
            );
            assert_eq!(
                InternalSTAInvoke(
                    in_msg.as_mut_ptr().cast(),
                    CALLCAT_ASYNC,
                    ch.stub.cast(),
                    this,
                    null_mut(),
                    null_mut(),
                    &mut fault,
                ),
                S_OK
            );
            ch.async_type_in_sr.store(
                ComObj::inner(ch.filter)
                    .last_call_type
                    .load(Ordering::SeqCst),
                Ordering::SeqCst,
            );

            // 5. Nested CoWaitForMultipleHandles inside SendReceive reports PENDINGTYPE_NESTED
            //    and leaves the outer SendReceive modal frame active after unwind.
            let ev = CreateEventW(null_mut(), FALSE, FALSE, null());
            assert!(!ev.is_null());
            let ev_addr = ev as usize;
            current_queue().post(MSG {
                message: WM_DDE_FIRST,
                ..MSG::default()
            });
            current_queue().call(move || unsafe {
                SetEvent(ev_addr as HANDLE);
            });
            let mut idx = u32::MAX;
            assert_eq!(CoWaitForMultipleHandles(0, 500, 1, &ev, &mut idx), S_OK);
            assert_eq!(idx, 0);
            CloseHandle(ev);

            assert_eq!(
                InternalSTAInvoke(
                    in_msg.as_mut_ptr().cast(),
                    CALLCAT_SYNCHRONOUS,
                    ch.stub.cast(),
                    this,
                    null_mut(),
                    null_mut(),
                    &mut fault,
                ),
                S_OK
            );
            ch.sync_type_after_nested.store(
                ComObj::inner(ch.filter)
                    .last_call_type
                    .load(Ordering::SeqCst),
                Ordering::SeqCst,
            );

            pul_status.write_unaligned(0x513);
            S_OK
        }

        std::thread::spawn(|| unsafe {
            assert_eq!(CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED), S_OK);

            static FILTER_VT: OnceLock<[usize; 6]> = OnceLock::new();
            let filter_vt = register_vtable_once(&FILTER_VT, || {
                [
                    0,
                    com_add_ref::<ProbeFilter> as *const () as usize,
                    com_release::<ProbeFilter> as *const () as usize,
                    pf_incoming as *const () as usize,
                    pf_retry as *const () as usize,
                    pf_pending as *const () as usize,
                ]
            });
            let filter = ComObj::new(
                filter_vt,
                ProbeFilter {
                    last_call_type: AtomicU32::new(0),
                    saw_pending_toplevel: AtomicU32::new(0),
                    saw_pending_nested: AtomicU32::new(0),
                },
            );
            assert_eq!(CoRegisterMessageFilter(filter.cast(), null_mut()), S_OK);

            static STUB_VT: OnceLock<[usize; 6]> = OnceLock::new();
            let stub_vt = register_vtable_once(&STUB_VT, || {
                [
                    test_chnl_qi as *const () as usize,
                    test_chnl_ref as *const () as usize,
                    test_chnl_ref as *const () as usize,
                    0,
                    0,
                    probe_stub_invoke as *const () as usize,
                ]
            });
            let mut stub = ProbeStub {
                vtbl: stub_vt,
                invokes: AtomicU32::new(0),
            };
            let mut iface = ServerIface {
                length: 0x60,
                iid: IID_PROBE,
                pad: [0; 0x4c],
            };

            static CHNL_VT: OnceLock<[usize; IINTERNAL_CHANNEL_VTABLE_SLOTS]> = OnceLock::new();
            let chnl_vt = register_vtable_once(&CHNL_VT, || {
                let mut slots = [0usize; IINTERNAL_CHANNEL_VTABLE_SLOTS];
                slots[0] = test_chnl_qi as *const () as usize;
                slots[1] = test_chnl_ref as *const () as usize;
                slots[2] = test_chnl_ref as *const () as usize;
                slots[IINTERNAL_CHANNEL_SEND_RECEIVE2_SLOT] =
                    probe_chnl_sr2 as *const () as usize;
                slots
            });
            let mut chnl = ProbeChannel {
                vtbl: chnl_vt,
                ctrl_in_sr: AtomicUsize::new(0),
                top_cml_in_sr: AtomicUsize::new(usize::MAX),
                block_hr_wake: AtomicI32::new(0),
                block_hr_bounded: AtomicI32::new(0),
                cb_ran: AtomicU32::new(0),
                sync_type_in_sr: AtomicU32::new(0),
                async_type_in_sr: AtomicU32::new(0),
                sync_type_after_nested: AtomicU32::new(0),
                filter,
                stub: &mut stub,
                iface: &mut iface,
            };

            let mut msg = [0u8; RPCOLEMESSAGE_SIZE];
            let mut status = 0u32;
            assert_eq!(
                InternalCMLSendReceive(
                    QS_ALLINPUT,
                    msg.as_mut_ptr(),
                    &mut status,
                    (&mut chnl as *mut ProbeChannel).cast(),
                ),
                S_OK
            );
            assert_eq!(status, 0x513);
            let ctrl_in_sr = chnl.ctrl_in_sr.load(Ordering::SeqCst);
            assert_ne!(ctrl_in_sr, 0);
            assert_eq!(chnl.top_cml_in_sr.load(Ordering::SeqCst), 0);
            assert_eq!(chnl.block_hr_wake.load(Ordering::SeqCst), RPC_S_CALLPENDING);
            assert_eq!(
                chnl.block_hr_bounded.load(Ordering::SeqCst),
                RPC_S_CALLPENDING
            );
            assert_eq!(chnl.cb_ran.load(Ordering::SeqCst), 1);
            assert_eq!(chnl.sync_type_in_sr.load(Ordering::SeqCst), CALLTYPE_NESTED);
            assert_eq!(
                chnl.async_type_in_sr.load(Ordering::SeqCst),
                CALLTYPE_ASYNC_CALLPENDING
            );
            assert_eq!(
                chnl.sync_type_after_nested.load(Ordering::SeqCst),
                CALLTYPE_NESTED
            );
            assert!(
                ComObj::inner(filter)
                    .saw_pending_toplevel
                    .load(Ordering::SeqCst)
                    >= 1
            );
            assert!(
                ComObj::inner(filter)
                    .saw_pending_nested
                    .load(Ordering::SeqCst)
                    >= 1
            );
            assert_eq!(stub.invokes.load(Ordering::SeqCst), 3);

            // Deferred WM_QUIT from InternalOleModalLoopBlockFn is re-posted on exit.
            let mut qmsg = MSG::default();
            assert_eq!(
                PeekMessageW(&mut qmsg, null_mut(), wm::QUIT, wm::QUIT, PM_REMOVE),
                TRUE
            );
            assert_eq!(qmsg.wparam, 0x51usize);

            // SendReceive frame popped: BlockFn returns E_UNEXPECTED and incoming call is TOPLEVEL.
            assert_eq!(InternalOleModalLoopBlockFn(), E_UNEXPECTED);
            let mut out_msg = [0u8; RPCOLEMESSAGE_SIZE];
            out_msg
                .as_mut_ptr()
                .add(0x1c)
                .cast::<u32>()
                .write_unaligned(3);
            out_msg
                .as_mut_ptr()
                .add(0x28)
                .cast::<usize>()
                .write_unaligned((&mut iface as *mut ServerIface) as usize);
            let mut fault = u32::MAX;
            assert_eq!(
                InternalSTAInvoke(
                    out_msg.as_mut_ptr().cast(),
                    CALLCAT_SYNCHRONOUS,
                    (&mut stub as *mut ProbeStub).cast(),
                    (&mut chnl as *mut ProbeChannel).cast(),
                    null_mut(),
                    null_mut(),
                    &mut fault,
                ),
                S_OK
            );
            assert_eq!(
                ComObj::inner(filter)
                    .last_call_type
                    .load(Ordering::SeqCst),
                CALLTYPE_TOPLEVEL
            );

            // Repeated InternalSetAptCallCtrlOnTlsIfRequired returns the exact same ptr.
            assert_eq!(InternalSetAptCallCtrlOnTlsIfRequired(), S_OK);
            let teb = crate::teb::current();
            let tls = crate::teb::field::<*mut u8>(teb, ole_tls::RESERVED_FOR_OLE);
            assert_eq!(
                tls.add(ole_tls::CALL_CTRL_OFFSET)
                    .cast::<usize>()
                    .read_unaligned(),
                ctrl_in_sr
            );

            assert_eq!(CoRegisterMessageFilter(null_mut(), null_mut()), S_OK);
            assert_eq!(com_release(filter), 0);
            CoUninitialize();
            ole_tls::CleanupTlsOleState(tls);
        })
        .join()
        .unwrap();
    }
}
