//! `MFCreateSampleGrabberSinkActivate` (`IMFActivate` + `IMFMediaSink` + `IMFStreamSink`
//! + `IMFClockStateSink` + `IMFShutdown`) implementation for `mf.dll`.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::thread::ThreadId;
use std::time::Duration;

use crate::com::{
    com_call_add_ref, com_call_qi, com_call_release, com_call_slot, com_call_slot_i64_f32,
    com_call_slot_raw, read_guid, register_vtable, warn_qi_failed_once, write_null_out, Guid,
    IID_IUnknown,
};
use crate::misc::mfplat::descriptors::create_media_type_handler_with_current;
use crate::misc::mfplat::mft_enum::create_activate_with_attrs_factory;
use crate::misc::mfplat::{
    IID_IMFMediaEventGenerator, IID_IMFShutdown, MFCreateEventQueue, MFCreateMediaType,
    MF_E_INVALIDINDEX, MF_E_INVALIDSTREAMNUMBER, MF_E_NO_CLOCK, MF_E_SHUTDOWN,
    MF_E_STREAMSINKS_FIXED,
};
use crate::misc::ole32::{PropVariantClear, PropVariantCopy};
use crate::types::{E_FAIL, E_INVALIDARG, E_NOINTERFACE, E_POINTER, HRESULT, S_OK};

use super::{
    IID_IMFClockStateSink, IID_IMFMediaSink, IID_IMFSampleGrabberSinkCallback2, IID_IMFStreamSink,
    MEDIASINK_FIXED_STREAMS, MEDIASINK_RATELESS, ME_ERROR, ME_STREAM_SINK_MARKER,
    ME_STREAM_SINK_PAUSED, ME_STREAM_SINK_REQUEST_SAMPLE, ME_STREAM_SINK_STARTED,
    ME_STREAM_SINK_STOPPED, MF_SAMPLEGRABBERSINK_IGNORE_CLOCK,
    MF_SAMPLEGRABBERSINK_SAMPLE_TIME_OFFSET,
};

const MFCLOCK_STATE_RUNNING: u32 = 1;
const MFCLOCK_STATE_STOPPED: u32 = 2;
const MFCLOCK_STATE_PAUSED: u32 = 3;
const E_ABORT: HRESULT = 0x8000_4004u32 as HRESULT;

/// `Send + Sync` RAII holder for a COM interface pointer captured by an `ActivateFactory`.
struct ComGuard(usize);

impl ComGuard {
    unsafe fn retain(p: *mut c_void) -> Self {
        if !p.is_null() {
            com_call_add_ref(p);
        }
        Self(p as usize)
    }

    fn ptr(&self) -> *mut c_void {
        self.0 as *mut c_void
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.0 != 0 {
            unsafe { com_call_release(self.0 as *mut c_void) };
        }
    }
}

// ============================================================================
// Shared state between SampleGrabberSinkObj (IMFMediaSink) & GrabberStreamSinkObj
// ============================================================================

enum ScheduledItem {
    Sample {
        sample: usize, // AddRef'd IMFSample*
        major: Guid,
        flags: u32,
        sample_time: i64,
        sample_dur: i64,
        target_time: i64,
    },
    Marker {
        pv_context: [u8; 24],
        has_context: bool,
    },
}

impl Drop for ScheduledItem {
    fn drop(&mut self) {
        unsafe {
            match self {
                ScheduledItem::Sample { sample, .. } => {
                    if *sample != 0 {
                        let p = std::mem::replace(sample, 0);
                        com_call_release(p as *mut c_void);
                    }
                }
                ScheduledItem::Marker {
                    pv_context,
                    has_context,
                } => {
                    if *has_context {
                        *has_context = false;
                        let _ = PropVariantClear(pv_context.as_mut_ptr());
                    }
                }
            }
        }
    }
}

struct GrabberState {
    shutdown: bool,
    /// `MF_SAMPLEGRABBERSINK_IGNORE_CLOCK` (default `false`: schedule against presentation clock).
    ignore_clock: bool,
    /// `MF_SAMPLEGRABBERSINK_SAMPLE_TIME_OFFSET` in 100ns units (default `0`).
    sample_time_offset: i64,
    /// Last known presentation clock state (`MFCLOCK_STATE_*`).
    clock_state: u32,
    /// Incremented on `Flush`, `OnClockStop`, and `Shutdown` to invalidate in-flight checks.
    flush_gen: u64,
    /// Non-owning pointer to parent `SampleGrabberSinkObj` (cleared in its `Drop`).
    parent_sink: usize,
    /// Owned `IMFStreamSink*` (released in `Shutdown` and `SampleGrabberSinkObj::drop`).
    stream_sink: usize,
    /// Owned `IMFPresentationClock*` (detached & released in `Shutdown`/`Drop`).
    clock: usize,
    /// Owned `IMFSampleGrabberSinkCallback*`.
    callback: usize,
    /// Optional `IMFSampleGrabberSinkCallback2*` (0 if callback doesn't implement v2).
    callback2: usize,
    /// Owned `IMFMediaTypeHandler*`.
    handler: usize,
    /// Owned `IMFMediaEventQueue*` backing the stream sink's `IMFMediaEventGenerator`.
    event_queue: usize,
    /// FIFO queue of future/paused samples and serialized markers awaiting scheduled delivery.
    pending: VecDeque<ScheduledItem>,
    /// True while the scheduler thread has popped a sample and is still delivering its callback.
    delivering_scheduled: bool,
    /// Whether the background clock-scheduler thread is currently alive.
    scheduler_running: bool,
    /// `ThreadId` of the active scheduler thread (to avoid self-deadlock on re-entrant shutdown).
    scheduler_tid: Option<ThreadId>,
    /// Deferred `IMFSampleGrabberSinkCallback*` for `OnShutdown` if `Shutdown()` ran re-entrantly
    /// from inside `OnProcessSample[Ex]`.
    deferred_shutdown_cb: usize,
}

impl Drop for GrabberState {
    fn drop(&mut self) {
        self.pending.clear();
        let ptrs = [
            std::mem::replace(&mut self.deferred_shutdown_cb, 0),
            std::mem::replace(&mut self.clock, 0),
            std::mem::replace(&mut self.callback2, 0),
            std::mem::replace(&mut self.callback, 0),
            std::mem::replace(&mut self.handler, 0),
            std::mem::replace(&mut self.event_queue, 0),
        ];
        for p in ptrs {
            if p != 0 {
                unsafe { com_call_release(p as *mut c_void) };
            }
        }
    }
}

struct GrabberShared {
    state: Mutex<GrabberState>,
    cv: Condvar,
}

thread_local! {
    static ACTIVE_GRABBER_CB: RefCell<Vec<usize>> = const { RefCell::new(Vec::new()) };
}

fn is_in_grabber_callback(shared_ptr: usize) -> bool {
    ACTIVE_GRABBER_CB.with(|stack| stack.borrow().contains(&shared_ptr))
}

struct ActiveCallbackGuard<'a> {
    shared: &'a GrabberShared,
    shared_ptr: usize,
}

impl<'a> ActiveCallbackGuard<'a> {
    fn enter(shared: &'a GrabberShared) -> Self {
        let shared_ptr = shared as *const GrabberShared as usize;
        ACTIVE_GRABBER_CB.with(|stack| stack.borrow_mut().push(shared_ptr));
        Self { shared, shared_ptr }
    }
}

impl Drop for ActiveCallbackGuard<'_> {
    fn drop(&mut self) {
        ACTIVE_GRABBER_CB.with(|stack| {
            let mut s = stack.borrow_mut();
            if let Some(pos) = s.iter().rposition(|&p| p == self.shared_ptr) {
                s.remove(pos);
            }
        });
        if !is_in_grabber_callback(self.shared_ptr) {
            let deferred_cb = {
                let mut st = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
                std::mem::replace(&mut st.deferred_shutdown_cb, 0)
            };
            if deferred_cb != 0 {
                unsafe {
                    // IMFSampleGrabberSinkCallback::OnShutdown is slot 10.
                    let _ = com_call_slot(deferred_cb as *mut c_void, 10, 0, 0, 0);
                    com_call_release(deferred_cb as *mut c_void);
                }
            }
        }
    }
}

unsafe fn emit_stream_event(eq: usize, met: u32, hr_status: HRESULT, pv_ptr: *const u8) -> HRESULT {
    if eq == 0 {
        return MF_E_SHUTDOWN;
    }
    com_call_slot_raw(
        eq as *mut c_void,
        7,
        &[
            met as u64,
            (&Guid::ZERO as *const Guid) as u64,
            hr_status as u32 as u64,
            pv_ptr as u64,
        ],
    )
    .map(|r| r as HRESULT)
    .unwrap_or(E_FAIL)
}

unsafe fn maybe_request_next_sample(shared: &GrabberShared) {
    let eq = {
        let st = shared.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.shutdown
            || st.clock_state != MFCLOCK_STATE_RUNNING
            || !st.pending.is_empty()
            || st.event_queue == 0
        {
            0
        } else {
            com_call_add_ref(st.event_queue as *mut c_void);
            st.event_queue
        }
    };
    if eq != 0 {
        let _ = emit_stream_event(eq, ME_STREAM_SINK_REQUEST_SAMPLE, S_OK, std::ptr::null());
        com_call_release(eq as *mut c_void);
    }
}

unsafe fn abort_pending_items(items: Vec<ScheduledItem>, eq: usize) {
    for item in items {
        if let ScheduledItem::Marker {
            pv_context,
            has_context,
        } = &item
        {
            if eq != 0 {
                let pv_ptr = if *has_context {
                    pv_context.as_ptr()
                } else {
                    std::ptr::null()
                };
                let _ = emit_stream_event(eq, ME_STREAM_SINK_MARKER, E_ABORT, pv_ptr);
            }
        }
        drop(item);
    }
}

#[allow(clippy::too_many_arguments)]
unsafe fn invoke_grabber_callback(
    shared: &GrabberShared,
    cb: usize,
    cb2: usize,
    major: &Guid,
    flags: u32,
    sample_time: i64,
    sample_dur: i64,
    data_ptr: *mut u8,
    cur_len: u32,
    p_sample: *mut c_void,
) -> HRESULT {
    let _guard = ActiveCallbackGuard::enter(shared);
    if cb2 != 0 {
        // IMFSampleGrabberSinkCallback2::OnProcessSampleEx (slot 11)
        com_call_slot_raw(
            cb2 as *mut c_void,
            11,
            &[
                (major as *const Guid) as u64,
                flags as u64,
                sample_time as u64,
                sample_dur as u64,
                data_ptr as u64,
                cur_len as u64,
                p_sample as u64,
            ],
        )
        .map(|r| r as HRESULT)
        .unwrap_or(E_FAIL)
    } else if cb != 0 {
        // IMFSampleGrabberSinkCallback::OnProcessSample (slot 9)
        com_call_slot_raw(
            cb as *mut c_void,
            9,
            &[
                (major as *const Guid) as u64,
                flags as u64,
                sample_time as u64,
                sample_dur as u64,
                data_ptr as u64,
                cur_len as u64,
            ],
        )
        .map(|r| r as HRESULT)
        .unwrap_or(E_FAIL)
    } else {
        S_OK
    }
}

unsafe fn retain_delivery_ptrs(st: &GrabberState) -> (usize, usize, usize) {
    if st.callback != 0 {
        com_call_add_ref(st.callback as *mut c_void);
    }
    if st.callback2 != 0 {
        com_call_add_ref(st.callback2 as *mut c_void);
    }
    if st.event_queue != 0 {
        com_call_add_ref(st.event_queue as *mut c_void);
    }
    (st.callback, st.callback2, st.event_queue)
}

unsafe fn deliver_scheduled_sample(
    shared: &GrabberShared,
    item: ScheduledItem,
    cb: usize,
    cb2: usize,
    eq: usize,
) {
    struct DeliveringGuard<'a>(&'a GrabberShared);
    impl Drop for DeliveringGuard<'_> {
        fn drop(&mut self) {
            let mut st = self.0.state.lock().unwrap_or_else(|e| e.into_inner());
            st.delivering_scheduled = false;
            self.0.cv.notify_all();
        }
    }
    let delivering_guard = DeliveringGuard(shared);

    let ScheduledItem::Sample {
        sample,
        major,
        flags,
        sample_time,
        sample_dur,
        ..
    } = &item
    else {
        drop(delivering_guard);
        if cb2 != 0 {
            com_call_release(cb2 as *mut c_void);
        }
        if cb != 0 {
            com_call_release(cb as *mut c_void);
        }
        if eq != 0 {
            com_call_release(eq as *mut c_void);
        }
        return;
    };
    let p_sample = *sample as *mut c_void;

    let mut buf: *mut c_void = std::ptr::null_mut();
    let buf_hr = com_call_slot(p_sample, 41, (&mut buf as *mut *mut c_void) as u64, 0, 0);
    let hr = if buf_hr < 0 || buf.is_null() {
        if !buf.is_null() {
            com_call_release(buf);
        }
        if buf_hr < 0 { buf_hr } else { E_FAIL }
    } else {
        let mut data_ptr: *mut u8 = std::ptr::null_mut();
        let mut max_len = 0u32;
        let mut cur_len = 0u32;
        let lock_hr = com_call_slot(
            buf,
            3,
            (&mut data_ptr as *mut *mut u8) as u64,
            (&mut max_len as *mut u32) as u64,
            (&mut cur_len as *mut u32) as u64,
        );
        let res = if lock_hr < 0 {
            lock_hr
        } else {
            let r = invoke_grabber_callback(
                shared,
                cb,
                cb2,
                major,
                *flags,
                *sample_time,
                *sample_dur,
                data_ptr,
                cur_len,
                p_sample,
            );
            let _ = com_call_slot(buf, 4, 0, 0, 0);
            r
        };
        com_call_release(buf);
        res
    };

    if cb2 != 0 {
        com_call_release(cb2 as *mut c_void);
    }
    if cb != 0 {
        com_call_release(cb as *mut c_void);
    }
    drop(item);
    drop(delivering_guard);

    if hr < 0 {
        if eq != 0 {
            let _ = emit_stream_event(eq, ME_ERROR, hr, std::ptr::null());
        }
    } else {
        maybe_request_next_sample(shared);
    }
    if eq != 0 {
        com_call_release(eq as *mut c_void);
    }
}

fn ensure_scheduler_started(
    shared: &Arc<GrabberShared>,
    st: &mut GrabberState,
) -> Result<(), HRESULT> {
    if st.scheduler_running {
        return Ok(());
    }
    st.scheduler_running = true;
    let shared_c = Arc::clone(shared);

    struct SchedulerExitGuard(Arc<GrabberShared>);
    impl Drop for SchedulerExitGuard {
        fn drop(&mut self) {
            let mut st = self.0.state.lock().unwrap_or_else(|e| e.into_inner());
            st.scheduler_running = false;
            st.scheduler_tid = None;
            self.0.cv.notify_all();
        }
    }

    enum PeekAction {
        DeliverMarker { item: ScheduledItem, eq: usize },
        DeliverSample {
            item: ScheduledItem,
            cb: usize,
            cb2: usize,
            eq: usize,
        },
        CheckClock {
            clock: usize,
            target_time: i64,
            gen: u64,
        },
    }

    let body: Box<dyn FnOnce() -> u32 + Send> = Box::new(move || {
        {
            let mut st = shared_c.state.lock().unwrap_or_else(|e| e.into_inner());
            st.scheduler_tid = Some(std::thread::current().id());
        }
        let _exit_guard = SchedulerExitGuard(Arc::clone(&shared_c));

        unsafe {
            loop {
                let action = {
                    let mut st = shared_c.state.lock().unwrap_or_else(|e| e.into_inner());
                    while !st.shutdown && st.pending.is_empty() {
                        st = shared_c.cv.wait(st).unwrap_or_else(|e| e.into_inner());
                    }
                    if st.shutdown {
                        break;
                    }
                    match st.pending.front().unwrap() {
                        ScheduledItem::Marker { .. } => {
                            let item = st.pending.pop_front().unwrap();
                            let eq = st.event_queue;
                            if eq != 0 {
                                com_call_add_ref(eq as *mut c_void);
                            }
                            PeekAction::DeliverMarker { item, eq }
                        }
                        ScheduledItem::Sample { target_time, .. } => {
                            let clock = st.clock;
                            if st.ignore_clock || clock == 0 {
                                let item = st.pending.pop_front().unwrap();
                                st.delivering_scheduled = true;
                                let (cb, cb2, eq) = retain_delivery_ptrs(&st);
                                PeekAction::DeliverSample { item, cb, cb2, eq }
                            } else {
                                com_call_add_ref(clock as *mut c_void);
                                PeekAction::CheckClock {
                                    clock,
                                    target_time: *target_time,
                                    gen: st.flush_gen,
                                }
                            }
                        }
                    }
                };

                match action {
                    PeekAction::DeliverMarker { item, eq } => {
                        if let ScheduledItem::Marker {
                            pv_context,
                            has_context,
                        } = &item
                        {
                            if eq != 0 {
                                let pv_ptr = if *has_context {
                                    pv_context.as_ptr()
                                } else {
                                    std::ptr::null()
                                };
                                let _ = emit_stream_event(eq, ME_STREAM_SINK_MARKER, S_OK, pv_ptr);
                            }
                        }
                        drop(item);
                        if eq != 0 {
                            com_call_release(eq as *mut c_void);
                        }
                    }
                    PeekAction::DeliverSample { item, cb, cb2, eq } => {
                        deliver_scheduled_sample(&shared_c, item, cb, cb2, eq);
                    }
                    PeekAction::CheckClock {
                        clock,
                        target_time,
                        gen,
                    } => {
                        let mut clk_state = MFCLOCK_STATE_STOPPED;
                        let mut now = 0i64;
                        let st_hr = com_call_slot(
                            clock as *mut c_void,
                            6,
                            0,
                            (&mut clk_state as *mut u32) as u64,
                            0,
                        );
                        let tm_hr = if st_hr >= 0 && clk_state == MFCLOCK_STATE_RUNNING {
                            com_call_slot(
                                clock as *mut c_void,
                                10,
                                (&mut now as *mut i64) as u64,
                                0,
                                0,
                            )
                        } else {
                            S_OK
                        };
                        com_call_release(clock as *mut c_void);

                        if st_hr >= 0
                            && tm_hr >= 0
                            && clk_state == MFCLOCK_STATE_RUNNING
                            && now >= target_time
                        {
                            let ready = {
                                let mut st =
                                    shared_c.state.lock().unwrap_or_else(|e| e.into_inner());
                                if st.shutdown || st.flush_gen != gen {
                                    None
                                } else if matches!(
                                    st.pending.front(),
                                    Some(ScheduledItem::Sample { .. })
                                ) {
                                    if st.clock == clock {
                                        st.clock_state = MFCLOCK_STATE_RUNNING;
                                    }
                                    let item = st.pending.pop_front().unwrap();
                                    st.delivering_scheduled = true;
                                    let (cb, cb2, eq) = retain_delivery_ptrs(&st);
                                    Some((item, cb, cb2, eq))
                                } else {
                                    None
                                }
                            };
                            if let Some((item, cb, cb2, eq)) = ready {
                                deliver_scheduled_sample(&shared_c, item, cb, cb2, eq);
                            }
                        } else {
                            let wait_dur =
                                if st_hr >= 0 && tm_hr >= 0 && clk_state == MFCLOCK_STATE_RUNNING {
                                    let rem_100ns = target_time.saturating_sub(now).max(1) as u64;
                                    Duration::from_nanos(rem_100ns.saturating_mul(100))
                                        .clamp(Duration::from_micros(200), Duration::from_millis(5))
                                } else {
                                    Duration::from_millis(5)
                                };
                            let st = shared_c.state.lock().unwrap_or_else(|e| e.into_inner());
                            if !st.shutdown && st.flush_gen == gen && !st.pending.is_empty() {
                                let _ = shared_c.cv.wait_timeout(st, wait_dur);
                            }
                        }
                    }
                }
            }
        }
        0
    });

    match crate::thread::spawn(body, 256 * 1024, false, false) {
        Ok(_thread) => Ok(()),
        Err(_) => {
            st.scheduler_running = false;
            Err(E_FAIL)
        }
    }
}

// ============================================================================
// GrabberStreamSinkObj (IMFStreamSink inherits IMFMediaEventGenerator, slots 0..13)
// ============================================================================

#[repr(C)]
struct GrabberStreamSinkObj {
    vtbl: *const usize,
    refs: AtomicU32,
    shared: Arc<GrabberShared>,
}

#[inline]
unsafe fn stream_ref<'a>(this: usize) -> Option<&'a GrabberStreamSinkObj> {
    if this == 0 {
        None
    } else {
        Some(&*(this as *const GrabberStreamSinkObj))
    }
}

unsafe fn retain_stream_event_queue(shared: &GrabberShared) -> Result<*mut c_void, HRESULT> {
    let st = shared.state.lock().unwrap_or_else(|e| e.into_inner());
    if st.shutdown || st.event_queue == 0 {
        return Err(MF_E_SHUTDOWN);
    }
    com_call_add_ref(st.event_queue as *mut c_void);
    Ok(st.event_queue as *mut c_void)
}

unsafe extern "win64" fn stream_qi(
    this: usize,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(s) = stream_ref(this) else {
        return E_INVALIDARG;
    };
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    if iid == IID_IUnknown || iid == IID_IMFMediaEventGenerator || iid == IID_IMFStreamSink {
        s.refs.fetch_add(1, Ordering::AcqRel);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else {
        warn_qi_failed_once("SampleGrabberStreamSink", &iid);
        E_NOINTERFACE
    }
}

unsafe extern "win64" fn stream_add_ref(this: usize) -> u32 {
    let Some(s) = stream_ref(this) else {
        return 0;
    };
    s.refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn stream_release(this: usize) -> u32 {
    let Some(s) = stream_ref(this) else {
        return 0;
    };
    let prev = s.refs.fetch_sub(1, Ordering::Release);
    if prev == 1 {
        std::sync::atomic::fence(Ordering::Acquire);
        drop(Box::from_raw(this as *mut GrabberStreamSinkObj));
        0
    } else {
        prev.saturating_sub(1)
    }
}

unsafe extern "win64" fn stream_get_event(
    this: usize,
    dw_flags: u32,
    pp_event: *mut *mut c_void,
) -> HRESULT {
    if pp_event.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_event);
    let Some(s) = stream_ref(this) else {
        return E_INVALIDARG;
    };
    let eq = match retain_stream_event_queue(&s.shared) {
        Ok(q) => q,
        Err(hr) => return hr,
    };
    let hr = com_call_slot(eq, 3, dw_flags as u64, pp_event as u64, 0);
    com_call_release(eq);
    hr
}

unsafe extern "win64" fn stream_begin_get_event(
    this: usize,
    p_callback: *mut c_void,
    punk_state: *mut c_void,
) -> HRESULT {
    let Some(s) = stream_ref(this) else {
        return E_INVALIDARG;
    };
    let eq = match retain_stream_event_queue(&s.shared) {
        Ok(q) => q,
        Err(hr) => return hr,
    };
    let hr = com_call_slot(eq, 4, p_callback as u64, punk_state as u64, 0);
    com_call_release(eq);
    hr
}

unsafe extern "win64" fn stream_end_get_event(
    this: usize,
    p_result: *mut c_void,
    pp_event: *mut *mut c_void,
) -> HRESULT {
    if pp_event.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_event);
    let Some(s) = stream_ref(this) else {
        return E_INVALIDARG;
    };
    let eq = match retain_stream_event_queue(&s.shared) {
        Ok(q) => q,
        Err(hr) => return hr,
    };
    let hr = com_call_slot(eq, 5, p_result as u64, pp_event as u64, 0);
    com_call_release(eq);
    hr
}

unsafe extern "win64" fn stream_queue_event(
    this: usize,
    met: u32,
    guid_ext: *const Guid,
    hr_status: HRESULT,
    pv_value: *const u8,
) -> HRESULT {
    let Some(s) = stream_ref(this) else {
        return E_INVALIDARG;
    };
    let eq = match retain_stream_event_queue(&s.shared) {
        Ok(q) => q,
        Err(hr) => return hr,
    };
    // IMFMediaEventQueue::QueueEventParamVar is slot 7.
    let hr = com_call_slot_raw(
        eq,
        7,
        &[
            met as u64,
            guid_ext as u64,
            hr_status as u32 as u64,
            pv_value as u64,
        ],
    )
    .map(|r| r as HRESULT)
    .unwrap_or(E_INVALIDARG);
    com_call_release(eq);
    hr
}

unsafe extern "win64" fn stream_get_media_sink(
    this: usize,
    pp_sink: *mut *mut c_void,
) -> HRESULT {
    if pp_sink.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_sink);
    let Some(s) = stream_ref(this) else {
        return E_INVALIDARG;
    };
    let parent = {
        let st = s.shared.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.shutdown || st.parent_sink == 0 {
            return MF_E_SHUTDOWN;
        }
        let parent_obj = &*(st.parent_sink as *const SampleGrabberSinkObj);
        let ok = parent_obj
            .refs
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |r| {
                if r > 0 { Some(r + 1) } else { None }
            })
            .is_ok();
        if !ok {
            return MF_E_SHUTDOWN;
        }
        st.parent_sink
    };
    std::ptr::write_unaligned(pp_sink, parent as *mut c_void);
    S_OK
}

unsafe extern "win64" fn stream_get_identifier(this: usize, pdw_id: *mut u32) -> HRESULT {
    if pdw_id.is_null() {
        return E_POINTER;
    }
    let Some(s) = stream_ref(this) else {
        return E_INVALIDARG;
    };
    if s.shared.state.lock().unwrap_or_else(|e| e.into_inner()).shutdown {
        return MF_E_SHUTDOWN;
    }
    std::ptr::write_unaligned(pdw_id, 0);
    S_OK
}

unsafe extern "win64" fn stream_get_media_type_handler(
    this: usize,
    pp_handler: *mut *mut c_void,
) -> HRESULT {
    if pp_handler.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_handler);
    let Some(s) = stream_ref(this) else {
        return E_INVALIDARG;
    };
    let h = {
        let st = s.shared.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.shutdown || st.handler == 0 {
            return MF_E_SHUTDOWN;
        }
        com_call_add_ref(st.handler as *mut c_void);
        st.handler
    };
    std::ptr::write_unaligned(pp_handler, h as *mut c_void);
    S_OK
}

unsafe extern "win64" fn stream_process_sample(this: usize, p_sample: *mut c_void) -> HRESULT {
    if p_sample.is_null() {
        return E_POINTER;
    }
    let Some(s) = stream_ref(this) else {
        return E_INVALIDARG;
    };
    let (cb, cb2, handler, clock, ignore_clock, sample_time_offset, pending_empty) = {
        let st = s.shared.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.shutdown {
            return MF_E_SHUTDOWN;
        }
        if st.callback != 0 {
            com_call_add_ref(st.callback as *mut c_void);
        }
        if st.callback2 != 0 {
            com_call_add_ref(st.callback2 as *mut c_void);
        }
        if st.handler != 0 {
            com_call_add_ref(st.handler as *mut c_void);
        }
        if st.clock != 0 {
            com_call_add_ref(st.clock as *mut c_void);
        }
        (
            st.callback,
            st.callback2,
            st.handler,
            st.clock,
            st.ignore_clock,
            st.sample_time_offset,
            st.pending.is_empty(),
        )
    };

    let release_locals = |cb: usize, cb2: usize, clock: usize| {
        if clock != 0 {
            com_call_release(clock as *mut c_void);
        }
        if cb2 != 0 {
            com_call_release(cb2 as *mut c_void);
        }
        if cb != 0 {
            com_call_release(cb as *mut c_void);
        }
    };

    // Determine major media type from the stream sink's media type handler (slot 8).
    let mut major = Guid::ZERO;
    if handler != 0 {
        let _ = com_call_slot(
            handler as *mut c_void,
            8,
            (&mut major as *mut Guid) as u64,
            0,
            0,
        );
        com_call_release(handler as *mut c_void);
    }

    // Extract sample metadata: GetSampleFlags (33), GetSampleTime (35), GetSampleDuration (37).
    // Per IMFSampleGrabberSinkCallback::OnProcessSample, absent sample time or duration must be
    // passed as `_I64_MAX` (`i64::MAX`), distinct from an explicit 0 timestamp/duration.
    let mut flags = 0u32;
    let mut sample_time = i64::MAX;
    let mut sample_dur = i64::MAX;
    if com_call_slot(p_sample, 33, (&mut flags as *mut u32) as u64, 0, 0) < 0 {
        flags = 0;
    }
    let has_time =
        com_call_slot(p_sample, 35, (&mut sample_time as *mut i64) as u64, 0, 0) >= 0;
    if !has_time {
        sample_time = i64::MAX;
    }
    let has_dur =
        com_call_slot(p_sample, 37, (&mut sample_dur as *mut i64) as u64, 0, 0) >= 0;
    if !has_dur {
        sample_dur = i64::MAX;
    }

    // Flatten sample buffers via ConvertToContiguousBuffer (slot 41) and lock (slot 3).
    // Propagate failures honestly without invoking the application callback on missing/unreadable data.
    let mut buf: *mut c_void = std::ptr::null_mut();
    let buf_hr = com_call_slot(p_sample, 41, (&mut buf as *mut *mut c_void) as u64, 0, 0);
    if buf_hr < 0 || buf.is_null() {
        if !buf.is_null() {
            com_call_release(buf);
        }
        release_locals(cb, cb2, clock);
        return if buf_hr < 0 { buf_hr } else { E_FAIL };
    }

    let mut data_ptr: *mut u8 = std::ptr::null_mut();
    let mut max_len = 0u32;
    let mut cur_len = 0u32;
    let lock_hr = com_call_slot(
        buf,
        3,
        (&mut data_ptr as *mut *mut u8) as u64,
        (&mut max_len as *mut u32) as u64,
        (&mut cur_len as *mut u32) as u64,
    );
    if lock_hr < 0 {
        com_call_release(buf);
        release_locals(cb, cb2, clock);
        return lock_hr;
    }

    // Determine whether this sample is already due or must be scheduled against the presentation clock.
    let target_time = if has_time {
        sample_time.saturating_sub(sample_time_offset)
    } else {
        i64::MIN
    };
    let mut deliver_now = true;
    if !ignore_clock && clock != 0 && has_time {
        if !pending_empty {
            deliver_now = false;
        } else {
            let mut clk_state = MFCLOCK_STATE_STOPPED;
            let mut now = 0i64;
            let st_hr = com_call_slot(
                clock as *mut c_void,
                6,
                0,
                (&mut clk_state as *mut u32) as u64,
                0,
            );
            let tm_hr = if st_hr >= 0 && clk_state == MFCLOCK_STATE_RUNNING {
                com_call_slot(clock as *mut c_void, 10, (&mut now as *mut i64) as u64, 0, 0)
            } else {
                S_OK
            };
            if !(st_hr >= 0 && tm_hr >= 0 && clk_state == MFCLOCK_STATE_RUNNING && now >= target_time)
            {
                deliver_now = false;
            }
        }
    }

    // Re-check pending queue order so a sample never overtakes an already-queued earlier sample.
    if deliver_now {
        let st = s.shared.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.shutdown {
            drop(st);
            let _ = com_call_slot(buf, 4, 0, 0, 0);
            com_call_release(buf);
            release_locals(cb, cb2, clock);
            return MF_E_SHUTDOWN;
        }
        if !st.pending.is_empty() || st.delivering_scheduled {
            deliver_now = false;
        }
    }

    if !deliver_now {
        // Release buffer lock before waiting so upstream pools aren't pinned across pauses/waits.
        let _ = com_call_slot(buf, 4, 0, 0, 0);
        com_call_release(buf);
        release_locals(cb, cb2, clock);

        com_call_add_ref(p_sample);
        let mut st = s.shared.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.shutdown {
            drop(st);
            com_call_release(p_sample);
            return MF_E_SHUTDOWN;
        }
        st.pending.push_back(ScheduledItem::Sample {
            sample: p_sample as usize,
            major,
            flags,
            sample_time,
            sample_dur,
            target_time,
        });
        if let Err(err) = ensure_scheduler_started(&s.shared, &mut st) {
            let popped = st.pending.pop_back();
            drop(st);
            drop(popped);
            return err;
        }
        s.shared.cv.notify_all();
        return S_OK;
    }

    let hr = invoke_grabber_callback(
        &s.shared,
        cb,
        cb2,
        &major,
        flags,
        sample_time,
        sample_dur,
        data_ptr,
        cur_len,
        p_sample,
    );

    let _ = com_call_slot(buf, 4, 0, 0, 0);
    com_call_release(buf);
    release_locals(cb, cb2, clock);

    if hr >= 0 {
        maybe_request_next_sample(&s.shared);
    }
    hr
}

unsafe extern "win64" fn stream_place_marker(
    this: usize,
    marker_type: u32,
    _pv_marker: *const u8,
    pv_context: *const u8,
) -> HRESULT {
    let Some(s) = stream_ref(this) else {
        return E_INVALIDARG;
    };
    if s.shared.state.lock().unwrap_or_else(|e| e.into_inner()).shutdown {
        return MF_E_SHUTDOWN;
    }
    // MFSTREAMSINK_MARKER_TYPE valid range is 0..=3 (Default, EndOfSegment, Tick, Event).
    if marker_type > 3 {
        return E_INVALIDARG;
    }
    let mut copied_pv = [0u8; 24];
    let has_context = if !pv_context.is_null() {
        let chr = PropVariantCopy(copied_pv.as_mut_ptr(), pv_context);
        if chr < 0 {
            return chr;
        }
        true
    } else {
        false
    };

    let eq_if_immediate = {
        let mut st = s.shared.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.shutdown || st.event_queue == 0 {
            drop(st);
            if has_context {
                let _ = PropVariantClear(copied_pv.as_mut_ptr());
            }
            return MF_E_SHUTDOWN;
        }
        if st.pending.is_empty() && !st.delivering_scheduled {
            com_call_add_ref(st.event_queue as *mut c_void);
            Some(st.event_queue)
        } else {
            st.pending.push_back(ScheduledItem::Marker {
                pv_context: copied_pv,
                has_context,
            });
            if let Err(err) = ensure_scheduler_started(&s.shared, &mut st) {
                let popped = st.pending.pop_back();
                drop(st);
                drop(popped);
                return err;
            }
            s.shared.cv.notify_all();
            None
        }
    };

    if let Some(eq) = eq_if_immediate {
        let pv_ptr = if has_context {
            copied_pv.as_ptr()
        } else {
            std::ptr::null()
        };
        let hr = emit_stream_event(eq, ME_STREAM_SINK_MARKER, S_OK, pv_ptr);
        if has_context {
            let _ = PropVariantClear(copied_pv.as_mut_ptr());
        }
        com_call_release(eq as *mut c_void);
        hr
    } else {
        S_OK
    }
}

unsafe extern "win64" fn stream_flush(this: usize) -> HRESULT {
    let Some(s) = stream_ref(this) else {
        return E_INVALIDARG;
    };
    let (dropped, eq) = {
        let mut st = s.shared.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.shutdown {
            return MF_E_SHUTDOWN;
        }
        st.flush_gen = st.flush_gen.wrapping_add(1);
        let dropped: Vec<ScheduledItem> = st.pending.drain(..).collect();
        let eq_out = if !dropped.is_empty() && st.event_queue != 0 {
            com_call_add_ref(st.event_queue as *mut c_void);
            st.event_queue
        } else {
            0
        };
        s.shared.cv.notify_all();
        (dropped, eq_out)
    };
    abort_pending_items(dropped, eq);
    if eq != 0 {
        com_call_release(eq as *mut c_void);
    }
    S_OK
}

fn stream_sink_vtable() -> &'static [usize; 13] {
    static VTBL: OnceLock<[usize; 13]> = OnceLock::new();
    VTBL.get_or_init(|| {
        register_vtable([
            stream_qi as *const () as usize,
            stream_add_ref as *const () as usize,
            stream_release as *const () as usize,
            stream_get_event as *const () as usize,
            stream_begin_get_event as *const () as usize,
            stream_end_get_event as *const () as usize,
            stream_queue_event as *const () as usize,
            stream_get_media_sink as *const () as usize,
            stream_get_identifier as *const () as usize,
            stream_get_media_type_handler as *const () as usize,
            stream_process_sample as *const () as usize,
            stream_place_marker as *const () as usize,
            stream_flush as *const () as usize,
        ])
    })
}

// ============================================================================
// SampleGrabberSinkObj (IMFMediaSink + IMFClockStateSink + IMFShutdown)
// ============================================================================

#[repr(C)]
struct SampleGrabberSinkObj {
    vtbl_sink: *const usize,       // offset 0: IMFMediaSink (canonical IUnknown)
    vtbl_clock_sink: *const usize, // offset 8: IMFClockStateSink
    vtbl_shutdown: *const usize,   // offset 16: IMFShutdown
    refs: AtomicU32,
    shared: Arc<GrabberShared>,
}

const OFFSET_CLOCK_SINK: usize = std::mem::offset_of!(SampleGrabberSinkObj, vtbl_clock_sink);
const OFFSET_SHUTDOWN: usize = std::mem::offset_of!(SampleGrabberSinkObj, vtbl_shutdown);

impl Drop for SampleGrabberSinkObj {
    fn drop(&mut self) {
        let cur_tid = std::thread::current().id();
        let (stream_ptr, dropped) = {
            let mut st = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
            st.parent_sink = 0;
            st.shutdown = true;
            st.flush_gen = st.flush_gen.wrapping_add(1);
            let dropped: Vec<ScheduledItem> = st.pending.drain(..).collect();
            let stream_ptr = std::mem::replace(&mut st.stream_sink, 0);
            self.shared.cv.notify_all();
            while st.scheduler_running && st.scheduler_tid != Some(cur_tid) {
                st = self.shared.cv.wait(st).unwrap_or_else(|e| e.into_inner());
            }
            (stream_ptr, dropped)
        };
        drop(dropped);
        if stream_ptr != 0 {
            unsafe { com_call_release(stream_ptr as *mut c_void) };
        }
    }
}

#[inline]
unsafe fn sink_from_offset<'a>(this: usize, off: usize) -> Option<&'a SampleGrabberSinkObj> {
    if this < off || this - off == 0 {
        None
    } else {
        Some(&*((this - off) as *const SampleGrabberSinkObj))
    }
}

unsafe fn sink_qi_inner(
    obj: &SampleGrabberSinkObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    let base = obj as *const SampleGrabberSinkObj as usize;
    if iid == IID_IUnknown || iid == IID_IMFMediaSink {
        obj.refs.fetch_add(1, Ordering::AcqRel);
        std::ptr::write_unaligned(ppv, base as *mut c_void);
        S_OK
    } else if iid == IID_IMFClockStateSink {
        obj.refs.fetch_add(1, Ordering::AcqRel);
        std::ptr::write_unaligned(ppv, (base + OFFSET_CLOCK_SINK) as *mut c_void);
        S_OK
    } else if iid == IID_IMFShutdown {
        obj.refs.fetch_add(1, Ordering::AcqRel);
        std::ptr::write_unaligned(ppv, (base + OFFSET_SHUTDOWN) as *mut c_void);
        S_OK
    } else {
        warn_qi_failed_once("SampleGrabberSink", &iid);
        E_NOINTERFACE
    }
}

unsafe fn sink_release_inner(base_ptr: *mut SampleGrabberSinkObj) -> u32 {
    if base_ptr.is_null() {
        return 0;
    }
    let prev = (*base_ptr).refs.fetch_sub(1, Ordering::Release);
    if prev == 1 {
        std::sync::atomic::fence(Ordering::Acquire);
        drop(Box::from_raw(base_ptr));
        0
    } else {
        prev.saturating_sub(1)
    }
}

unsafe fn sink_do_shutdown(obj: &SampleGrabberSinkObj) -> HRESULT {
    let base = obj as *const SampleGrabberSinkObj as usize;
    let clock_sink_ptr = (base + OFFSET_CLOCK_SINK) as *mut c_void;
    let shared_ptr = Arc::as_ptr(&obj.shared) as usize;
    let in_cb = is_in_grabber_callback(shared_ptr);
    let cur_tid = std::thread::current().id();

    let (old_clock, eq, cb, stream_ptr, dropped) = {
        let mut st = obj.shared.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.shutdown {
            return S_OK;
        }
        st.shutdown = true;
        st.clock_state = MFCLOCK_STATE_STOPPED;
        st.flush_gen = st.flush_gen.wrapping_add(1);
        let dropped: Vec<ScheduledItem> = st.pending.drain(..).collect();
        let old_clock = std::mem::replace(&mut st.clock, 0);
        let eq = st.event_queue;
        if eq != 0 {
            com_call_add_ref(eq as *mut c_void);
        }
        let cb = st.callback;
        if cb != 0 {
            com_call_add_ref(cb as *mut c_void);
        }
        let stream_ptr = std::mem::replace(&mut st.stream_sink, 0);
        obj.shared.cv.notify_all();
        if !in_cb && st.scheduler_tid != Some(cur_tid) {
            while st.scheduler_running {
                st = obj.shared.cv.wait(st).unwrap_or_else(|e| e.into_inner());
            }
        }
        (old_clock, eq, cb, stream_ptr, dropped)
    };
    abort_pending_items(dropped, eq);
    if old_clock != 0 {
        // IMFPresentationClock::RemoveClockStateSink is slot 12.
        let _ = com_call_slot(old_clock as *mut c_void, 12, clock_sink_ptr as u64, 0, 0);
        com_call_release(old_clock as *mut c_void);
    }
    if eq != 0 {
        // IMFMediaEventQueue::Shutdown is slot 9.
        let _ = com_call_slot(eq as *mut c_void, 9, 0, 0, 0);
        com_call_release(eq as *mut c_void);
    }
    if cb != 0 {
        if in_cb {
            // Defer OnShutdown until right after OnProcessSample[Ex] unwinds.
            let old_deferred = {
                let mut st = obj.shared.state.lock().unwrap_or_else(|e| e.into_inner());
                std::mem::replace(&mut st.deferred_shutdown_cb, cb)
            };
            if old_deferred != 0 {
                com_call_release(old_deferred as *mut c_void);
            }
        } else {
            // IMFSampleGrabberSinkCallback::OnShutdown is slot 10.
            let _ = com_call_slot(cb as *mut c_void, 10, 0, 0, 0);
            com_call_release(cb as *mut c_void);
        }
    }
    if stream_ptr != 0 {
        com_call_release(stream_ptr as *mut c_void);
    }
    S_OK
}

// Primary IMFMediaSink slots (0..12)
unsafe extern "win64" fn sink_qi(
    this: usize,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let Some(obj) = sink_from_offset(this, 0) else {
        write_null_out(ppv);
        return E_INVALIDARG;
    };
    sink_qi_inner(obj, riid, ppv)
}

unsafe extern "win64" fn sink_add_ref(this: usize) -> u32 {
    let Some(obj) = sink_from_offset(this, 0) else {
        return 0;
    };
    obj.refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn sink_release(this: usize) -> u32 {
    sink_release_inner(this as *mut SampleGrabberSinkObj)
}

unsafe extern "win64" fn sink_get_characteristics(this: usize, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let Some(obj) = sink_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let (shutdown, ignore_clock) = {
        let st = obj.shared.state.lock().unwrap_or_else(|e| e.into_inner());
        (st.shutdown, st.ignore_clock)
    };
    if shutdown {
        return MF_E_SHUTDOWN;
    }
    let chars = if ignore_clock {
        MEDIASINK_FIXED_STREAMS | MEDIASINK_RATELESS
    } else {
        MEDIASINK_FIXED_STREAMS
    };
    std::ptr::write_unaligned(out, chars);
    S_OK
}

unsafe extern "win64" fn sink_add_stream_sink(
    this: usize,
    _id: u32,
    _mt: *mut c_void,
    pp_stream: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_stream);
    let Some(obj) = sink_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    if obj.shared.state.lock().unwrap_or_else(|e| e.into_inner()).shutdown {
        MF_E_SHUTDOWN
    } else {
        MF_E_STREAMSINKS_FIXED
    }
}

unsafe extern "win64" fn sink_remove_stream_sink(this: usize, _id: u32) -> HRESULT {
    let Some(obj) = sink_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    if obj.shared.state.lock().unwrap_or_else(|e| e.into_inner()).shutdown {
        MF_E_SHUTDOWN
    } else {
        MF_E_STREAMSINKS_FIXED
    }
}

unsafe extern "win64" fn sink_get_stream_sink_count(this: usize, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let Some(obj) = sink_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    if obj.shared.state.lock().unwrap_or_else(|e| e.into_inner()).shutdown {
        return MF_E_SHUTDOWN;
    }
    std::ptr::write_unaligned(out, 1);
    S_OK
}

unsafe extern "win64" fn sink_get_stream_by_index(
    this: usize,
    idx: u32,
    pp_stream: *mut *mut c_void,
) -> HRESULT {
    if pp_stream.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_stream);
    let Some(obj) = sink_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let s = {
        let st = obj.shared.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.shutdown {
            return MF_E_SHUTDOWN;
        }
        if idx != 0 {
            return MF_E_INVALIDINDEX;
        }
        if st.stream_sink == 0 {
            return MF_E_SHUTDOWN;
        }
        com_call_add_ref(st.stream_sink as *mut c_void);
        st.stream_sink
    };
    std::ptr::write_unaligned(pp_stream, s as *mut c_void);
    S_OK
}

unsafe extern "win64" fn sink_get_stream_by_id(
    this: usize,
    id: u32,
    pp_stream: *mut *mut c_void,
) -> HRESULT {
    if pp_stream.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_stream);
    let Some(obj) = sink_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let s = {
        let st = obj.shared.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.shutdown {
            return MF_E_SHUTDOWN;
        }
        if id != 0 {
            return MF_E_INVALIDSTREAMNUMBER;
        }
        if st.stream_sink == 0 {
            return MF_E_SHUTDOWN;
        }
        com_call_add_ref(st.stream_sink as *mut c_void);
        st.stream_sink
    };
    std::ptr::write_unaligned(pp_stream, s as *mut c_void);
    S_OK
}

unsafe extern "win64" fn sink_get_presentation_clock(
    this: usize,
    pp_clock: *mut *mut c_void,
) -> HRESULT {
    if pp_clock.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_clock);
    let Some(obj) = sink_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let clk = {
        let st = obj.shared.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.shutdown {
            return MF_E_SHUTDOWN;
        }
        if st.clock == 0 {
            return MF_E_NO_CLOCK;
        }
        com_call_add_ref(st.clock as *mut c_void);
        st.clock
    };
    std::ptr::write_unaligned(pp_clock, clk as *mut c_void);
    S_OK
}

unsafe extern "win64" fn sink_set_presentation_clock(
    this: usize,
    p_clock: *mut c_void,
) -> HRESULT {
    let Some(obj) = sink_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let clock_sink_ptr = (this + OFFSET_CLOCK_SINK) as *mut c_void;
    let mut initial_clock_state = MFCLOCK_STATE_STOPPED;
    if !p_clock.is_null() {
        com_call_add_ref(p_clock);
        let _ = com_call_slot(
            p_clock,
            6,
            0,
            (&mut initial_clock_state as *mut u32) as u64,
            0,
        );
    }
    let (old_clock, cb) = {
        let mut st = obj.shared.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.shutdown {
            drop(st);
            if !p_clock.is_null() {
                com_call_release(p_clock);
            }
            return MF_E_SHUTDOWN;
        }
        let old = std::mem::replace(&mut st.clock, p_clock as usize);
        st.clock_state = initial_clock_state;
        let cb = st.callback;
        if cb != 0 {
            com_call_add_ref(cb as *mut c_void);
        }
        obj.shared.cv.notify_all();
        (old, cb)
    };
    if old_clock != 0 {
        let _ = com_call_slot(old_clock as *mut c_void, 12, clock_sink_ptr as u64, 0, 0);
        com_call_release(old_clock as *mut c_void);
    }
    if !p_clock.is_null() {
        // IMFPresentationClock::AddClockStateSink is slot 11.
        let _ = com_call_slot(p_clock, 11, clock_sink_ptr as u64, 0, 0);
        // Re-check after unlocking: if Shutdown or another SetPresentationClock replaced
        // `st.clock` concurrently, detach immediately so we never leave a stale sink registered.
        let still_current = {
            let st = obj.shared.state.lock().unwrap_or_else(|e| e.into_inner());
            !st.shutdown && st.clock == p_clock as usize
        };
        if !still_current {
            let _ = com_call_slot(p_clock, 12, clock_sink_ptr as u64, 0, 0);
        }
    }
    if cb != 0 {
        // IMFSampleGrabberSinkCallback::OnSetPresentationClock is slot 8.
        let r = com_call_slot(cb as *mut c_void, 8, p_clock as u64, 0, 0);
        com_call_release(cb as *mut c_void);
        r
    } else {
        S_OK
    }
}

unsafe extern "win64" fn sink_shutdown(this: usize) -> HRESULT {
    let Some(obj) = sink_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    sink_do_shutdown(obj)
}

// Secondary IMFClockStateSink (slots 0..8)
unsafe extern "win64" fn cs_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    let Some(obj) = sink_from_offset(this, OFFSET_CLOCK_SINK) else {
        write_null_out(ppv);
        return E_INVALIDARG;
    };
    sink_qi_inner(obj, riid, ppv)
}

unsafe extern "win64" fn cs_add_ref(this: usize) -> u32 {
    let Some(obj) = sink_from_offset(this, OFFSET_CLOCK_SINK) else {
        return 0;
    };
    obj.refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn cs_release(this: usize) -> u32 {
    if this < OFFSET_CLOCK_SINK {
        return 0;
    }
    sink_release_inner((this - OFFSET_CLOCK_SINK) as *mut SampleGrabberSinkObj)
}

unsafe fn forward_clock_event(
    this: usize,
    cb_slot: usize,
    a1: u64,
    a2: u64,
    new_clock_state: u32,
    clear_pending: bool,
    stream_event: Option<u32>,
    request_sample: bool,
) -> HRESULT {
    let Some(obj) = sink_from_offset(this, OFFSET_CLOCK_SINK) else {
        return E_INVALIDARG;
    };
    let (cb, eq, dropped) = {
        let mut st = obj.shared.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.shutdown {
            return MF_E_SHUTDOWN;
        }
        st.clock_state = new_clock_state;
        let dropped = if clear_pending {
            st.flush_gen = st.flush_gen.wrapping_add(1);
            st.pending.drain(..).collect()
        } else {
            Vec::new()
        };
        if st.callback != 0 {
            com_call_add_ref(st.callback as *mut c_void);
        }
        if st.event_queue != 0 {
            com_call_add_ref(st.event_queue as *mut c_void);
        }
        obj.shared.cv.notify_all();
        (st.callback, st.event_queue, dropped)
    };
    abort_pending_items(dropped, eq);
    let hr = if cb != 0 {
        let r = com_call_slot(cb as *mut c_void, cb_slot, a1, a2, 0);
        com_call_release(cb as *mut c_void);
        r
    } else {
        S_OK
    };
    if eq != 0 {
        if let Some(met) = stream_event {
            let _ = emit_stream_event(eq, met, hr, std::ptr::null());
        }
        if request_sample && hr >= 0 {
            maybe_request_next_sample(&obj.shared);
        }
        com_call_release(eq as *mut c_void);
    }
    hr
}

unsafe extern "win64" fn cs_on_clock_start(this: usize, sys_time: i64, start_offset: i64) -> HRESULT {
    forward_clock_event(
        this,
        3,
        sys_time as u64,
        start_offset as u64,
        MFCLOCK_STATE_RUNNING,
        false,
        Some(ME_STREAM_SINK_STARTED),
        true,
    )
}

unsafe extern "win64" fn cs_on_clock_stop(this: usize, sys_time: i64) -> HRESULT {
    forward_clock_event(
        this,
        4,
        sys_time as u64,
        0,
        MFCLOCK_STATE_STOPPED,
        true,
        Some(ME_STREAM_SINK_STOPPED),
        false,
    )
}

unsafe extern "win64" fn cs_on_clock_pause(this: usize, sys_time: i64) -> HRESULT {
    forward_clock_event(
        this,
        5,
        sys_time as u64,
        0,
        MFCLOCK_STATE_PAUSED,
        false,
        Some(ME_STREAM_SINK_PAUSED),
        false,
    )
}

unsafe extern "win64" fn cs_on_clock_restart(this: usize, sys_time: i64) -> HRESULT {
    forward_clock_event(
        this,
        6,
        sys_time as u64,
        0,
        MFCLOCK_STATE_RUNNING,
        false,
        Some(ME_STREAM_SINK_STARTED),
        true,
    )
}

pub(super) unsafe extern "win64" fn cs_on_clock_set_rate(
    this: usize,
    sys_time: i64,
    rate: f32,
) -> HRESULT {
    let Some(obj) = sink_from_offset(this, OFFSET_CLOCK_SINK) else {
        return E_INVALIDARG;
    };
    let cb = {
        let st = obj.shared.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.shutdown {
            return MF_E_SHUTDOWN;
        }
        if st.callback != 0 {
            com_call_add_ref(st.callback as *mut c_void);
        }
        st.callback
    };
    if cb != 0 {
        // IMFSampleGrabberSinkCallback::OnClockSetRate is slot 7 (takes `f32` in Win64 `xmm2`).
        let hr = com_call_slot_i64_f32(cb as *mut c_void, 7, sys_time, rate);
        com_call_release(cb as *mut c_void);
        hr
    } else {
        S_OK
    }
}

// Slot 7 takes `f32` in Win64 slot 3 (`xmm2`) after two integer/pointer slots.
crate::win64_bridge!(fn cs_on_clock_set_rate(usize, i64, f32) -> HRESULT);

// Secondary IMFShutdown (slots 0..5)
unsafe extern "win64" fn sd_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    let Some(obj) = sink_from_offset(this, OFFSET_SHUTDOWN) else {
        write_null_out(ppv);
        return E_INVALIDARG;
    };
    sink_qi_inner(obj, riid, ppv)
}

unsafe extern "win64" fn sd_add_ref(this: usize) -> u32 {
    let Some(obj) = sink_from_offset(this, OFFSET_SHUTDOWN) else {
        return 0;
    };
    obj.refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn sd_release(this: usize) -> u32 {
    if this < OFFSET_SHUTDOWN {
        return 0;
    }
    sink_release_inner((this - OFFSET_SHUTDOWN) as *mut SampleGrabberSinkObj)
}

unsafe extern "win64" fn sd_shutdown(this: usize) -> HRESULT {
    let Some(obj) = sink_from_offset(this, OFFSET_SHUTDOWN) else {
        return E_INVALIDARG;
    };
    sink_do_shutdown(obj)
}

unsafe extern "win64" fn sd_get_shutdown_status(this: usize, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let Some(obj) = sink_from_offset(this, OFFSET_SHUTDOWN) else {
        return E_INVALIDARG;
    };
    let is_sd = obj.shared.state.lock().unwrap_or_else(|e| e.into_inner()).shutdown;
    if !is_sd {
        return crate::misc::mfplat::MF_E_INVALIDREQUEST;
    }
    // MFSHUTDOWN_COMPLETED = 1
    std::ptr::write_unaligned(out, 1);
    S_OK
}

fn sink_vtable() -> &'static [usize; 12] {
    static VTBL: OnceLock<[usize; 12]> = OnceLock::new();
    VTBL.get_or_init(|| {
        register_vtable([
            sink_qi as *const () as usize,
            sink_add_ref as *const () as usize,
            sink_release as *const () as usize,
            sink_get_characteristics as *const () as usize,
            sink_add_stream_sink as *const () as usize,
            sink_remove_stream_sink as *const () as usize,
            sink_get_stream_sink_count as *const () as usize,
            sink_get_stream_by_index as *const () as usize,
            sink_get_stream_by_id as *const () as usize,
            sink_set_presentation_clock as *const () as usize,
            sink_get_presentation_clock as *const () as usize,
            sink_shutdown as *const () as usize,
        ])
    })
}

fn clock_sink_vtable() -> &'static [usize; 8] {
    static VTBL: OnceLock<[usize; 8]> = OnceLock::new();
    VTBL.get_or_init(|| {
        register_vtable([
            cs_qi as *const () as usize,
            cs_add_ref as *const () as usize,
            cs_release as *const () as usize,
            cs_on_clock_start as *const () as usize,
            cs_on_clock_stop as *const () as usize,
            cs_on_clock_pause as *const () as usize,
            cs_on_clock_restart as *const () as usize,
            crate::bridge_entry!(cs_on_clock_set_rate) as usize,
        ])
    })
}

fn shutdown_vtable() -> &'static [usize; 5] {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    VTBL.get_or_init(|| {
        register_vtable([
            sd_qi as *const () as usize,
            sd_add_ref as *const () as usize,
            sd_release as *const () as usize,
            sd_shutdown as *const () as usize,
            sd_get_shutdown_status as *const () as usize,
        ])
    })
}

unsafe fn create_sample_grabber_sink(
    act_attrs: *mut c_void,
    p_media_type: *mut c_void,
    p_callback: *mut c_void,
    riid: &Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let mut eq: *mut c_void = std::ptr::null_mut();
    let hr = MFCreateEventQueue(&mut eq);
    if hr < 0 {
        return hr;
    }

    // Read MF_SAMPLEGRABBERSINK_IGNORE_CLOCK (default FALSE -> clocked) and
    // MF_SAMPLEGRABBERSINK_SAMPLE_TIME_OFFSET (default 0) from the IMFActivate's IMFAttributes.
    let mut ignore_clock = false;
    let mut sample_time_offset = 0i64;
    if !act_attrs.is_null() {
        let mut ignore_val = 0u32;
        // IMFAttributes::GetUINT32 is slot 7.
        if com_call_slot(
            act_attrs,
            7,
            (&MF_SAMPLEGRABBERSINK_IGNORE_CLOCK as *const Guid) as u64,
            (&mut ignore_val as *mut u32) as u64,
            0,
        ) >= 0
        {
            ignore_clock = ignore_val != 0;
        }
        let mut offset_val = 0u64;
        // IMFAttributes::GetUINT64 is slot 8.
        if com_call_slot(
            act_attrs,
            8,
            (&MF_SAMPLEGRABBERSINK_SAMPLE_TIME_OFFSET as *const Guid) as u64,
            (&mut offset_val as *mut u64) as u64,
            0,
        ) >= 0
        {
            sample_time_offset = offset_val as i64;
        }
    }

    // Clone the media type so the sink has an independent copy of its advertised/current type.
    let mut mt_copy: *mut c_void = std::ptr::null_mut();
    let mhr = MFCreateMediaType(&mut mt_copy);
    if mhr < 0 {
        com_call_release(eq);
        return mhr;
    }
    let _ = com_call_slot(p_media_type, 32, mt_copy as u64, 0, 0);
    // MediaTypeHandler takes ownership of the refs in `media_types` and `current_type`.
    com_call_add_ref(mt_copy);
    let handler = create_media_type_handler_with_current(vec![mt_copy as usize], mt_copy as usize);

    com_call_add_ref(p_callback);
    let mut cb2: *mut c_void = std::ptr::null_mut();
    let _ = com_call_qi(p_callback, &IID_IMFSampleGrabberSinkCallback2, &mut cb2);

    let shared = Arc::new(GrabberShared {
        state: Mutex::new(GrabberState {
            shutdown: false,
            ignore_clock,
            sample_time_offset,
            clock_state: MFCLOCK_STATE_STOPPED,
            flush_gen: 0,
            parent_sink: 0,
            stream_sink: 0,
            clock: 0,
            callback: p_callback as usize,
            callback2: cb2 as usize,
            handler: handler as usize,
            event_queue: eq as usize,
            pending: VecDeque::new(),
            delivering_scheduled: false,
            scheduler_running: false,
            scheduler_tid: None,
            deferred_shutdown_cb: 0,
        }),
        cv: Condvar::new(),
    });

    let stream = Box::into_raw(Box::new(GrabberStreamSinkObj {
        vtbl: stream_sink_vtable().as_ptr(),
        refs: AtomicU32::new(1),
        shared: Arc::clone(&shared),
    })) as *mut c_void;

    let sink = Box::into_raw(Box::new(SampleGrabberSinkObj {
        vtbl_sink: sink_vtable().as_ptr(),
        vtbl_clock_sink: clock_sink_vtable().as_ptr(),
        vtbl_shutdown: shutdown_vtable().as_ptr(),
        refs: AtomicU32::new(1),
        shared: Arc::clone(&shared),
    })) as *mut c_void;

    {
        let mut st = shared.state.lock().unwrap_or_else(|e| e.into_inner());
        st.parent_sink = sink as usize;
        st.stream_sink = stream as usize;
    }

    let qhr = com_call_qi(sink, riid, ppv);
    com_call_release(sink);
    qhr
}

pub(super) unsafe fn create_sample_grabber_sink_activate(
    p_media_type: *mut c_void,
    p_callback: *mut c_void,
    pp_activate: *mut *mut c_void,
) -> HRESULT {
    if pp_activate.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_activate);
    if p_media_type.is_null() || p_callback.is_null() {
        return E_INVALIDARG;
    }
    let mt_guard = Arc::new(ComGuard::retain(p_media_type));
    let cb_guard = Arc::new(ComGuard::retain(p_callback));
    let factory = Arc::new(
        move |act_attrs: *mut c_void, riid: &Guid, ppv: *mut *mut c_void| unsafe {
            create_sample_grabber_sink(act_attrs, mt_guard.ptr(), cb_guard.ptr(), riid, ppv)
        },
    );
    let act = create_activate_with_attrs_factory(factory);
    std::ptr::write_unaligned(pp_activate, act);
    S_OK
}
