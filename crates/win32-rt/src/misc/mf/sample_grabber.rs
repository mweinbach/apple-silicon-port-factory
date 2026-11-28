//! `MFCreateSampleGrabberSinkActivate` (`IMFActivate` + `IMFMediaSink` + `IMFStreamSink`
//! + `IMFClockStateSink` + `IMFShutdown`) implementation for `mf.dll`.

use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use crate::com::{
    com_call_add_ref, com_call_qi, com_call_release, com_call_slot, com_call_slot_i64_f32,
    com_call_slot_raw, read_guid, register_vtable, warn_qi_failed_once, write_null_out, Guid,
    IID_IUnknown,
};
use crate::misc::mfplat::descriptors::create_media_type_handler_with_current;
use crate::misc::mfplat::mft_enum::create_activate_with_factory;
use crate::misc::mfplat::{
    IID_IMFMediaEventGenerator, IID_IMFShutdown, MFCreateEventQueue, MFCreateMediaType,
    MF_E_INVALIDINDEX, MF_E_INVALIDSTREAMNUMBER, MF_E_NO_CLOCK, MF_E_SHUTDOWN,
    MF_E_STREAMSINKS_FIXED,
};
use crate::types::{E_FAIL, E_INVALIDARG, E_NOINTERFACE, E_POINTER, HRESULT, S_OK};

use super::{
    IID_IMFClockStateSink, IID_IMFMediaSink, IID_IMFSampleGrabberSinkCallback2, IID_IMFStreamSink,
    MEDIASINK_FIXED_STREAMS, MEDIASINK_RATELESS, ME_STREAM_SINK_MARKER, ME_STREAM_SINK_PAUSED,
    ME_STREAM_SINK_STARTED, ME_STREAM_SINK_STOPPED,
};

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

struct GrabberState {
    shutdown: bool,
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
}

impl Drop for GrabberState {
    fn drop(&mut self) {
        let ptrs = [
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
    let (cb, cb2, handler) = {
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
        (st.callback, st.callback2, st.handler)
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
    let mut flags = 0u32;
    let mut sample_time = 0i64;
    let mut sample_dur = 0i64;
    let _ = com_call_slot(p_sample, 33, (&mut flags as *mut u32) as u64, 0, 0);
    let _ = com_call_slot(p_sample, 35, (&mut sample_time as *mut i64) as u64, 0, 0);
    let _ = com_call_slot(p_sample, 37, (&mut sample_dur as *mut i64) as u64, 0, 0);

    // Flatten sample buffers via ConvertToContiguousBuffer (slot 41) and lock (slot 3).
    // Propagate failures honestly without invoking the application callback on missing/unreadable data.
    let mut buf: *mut c_void = std::ptr::null_mut();
    let buf_hr = com_call_slot(p_sample, 41, (&mut buf as *mut *mut c_void) as u64, 0, 0);
    if buf_hr < 0 || buf.is_null() {
        if !buf.is_null() {
            com_call_release(buf);
        }
        if cb2 != 0 {
            com_call_release(cb2 as *mut c_void);
        }
        if cb != 0 {
            com_call_release(cb as *mut c_void);
        }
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
        if cb2 != 0 {
            com_call_release(cb2 as *mut c_void);
        }
        if cb != 0 {
            com_call_release(cb as *mut c_void);
        }
        return lock_hr;
    }

    let hr = if cb2 != 0 {
        // IMFSampleGrabberSinkCallback2::OnProcessSampleEx (slot 11)
        com_call_slot_raw(
            cb2 as *mut c_void,
            11,
            &[
                (&major as *const Guid) as u64,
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
                (&major as *const Guid) as u64,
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
    };

    let _ = com_call_slot(buf, 4, 0, 0, 0);
    com_call_release(buf);
    if cb2 != 0 {
        com_call_release(cb2 as *mut c_void);
    }
    if cb != 0 {
        com_call_release(cb as *mut c_void);
    }
    hr
}

unsafe extern "win64" fn stream_place_marker(
    this: usize,
    _marker_type: u32,
    _pv_marker: *const u8,
    pv_context: *const u8,
) -> HRESULT {
    let Some(s) = stream_ref(this) else {
        return E_INVALIDARG;
    };
    let eq = match retain_stream_event_queue(&s.shared) {
        Ok(q) => q,
        Err(hr) => return hr,
    };
    let hr = com_call_slot_raw(
        eq,
        7,
        &[
            ME_STREAM_SINK_MARKER as u64,
            (&Guid::ZERO as *const Guid) as u64,
            S_OK as u32 as u64,
            pv_context as u64,
        ],
    )
    .map(|r| r as HRESULT)
    .unwrap_or(S_OK);
    com_call_release(eq);
    hr
}

unsafe extern "win64" fn stream_flush(this: usize) -> HRESULT {
    let Some(s) = stream_ref(this) else {
        return E_INVALIDARG;
    };
    if s.shared.state.lock().unwrap_or_else(|e| e.into_inner()).shutdown {
        return MF_E_SHUTDOWN;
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
        let stream_ptr = {
            let mut st = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
            st.parent_sink = 0;
            std::mem::replace(&mut st.stream_sink, 0)
        };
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
    let (old_clock, eq, cb, stream_ptr) = {
        let mut st = obj.shared.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.shutdown {
            return S_OK;
        }
        st.shutdown = true;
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
        (old_clock, eq, cb, stream_ptr)
    };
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
        // IMFSampleGrabberSinkCallback::OnShutdown is slot 10.
        let _ = com_call_slot(cb as *mut c_void, 10, 0, 0, 0);
        com_call_release(cb as *mut c_void);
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
    if obj.shared.state.lock().unwrap_or_else(|e| e.into_inner()).shutdown {
        return MF_E_SHUTDOWN;
    }
    std::ptr::write_unaligned(out, MEDIASINK_FIXED_STREAMS | MEDIASINK_RATELESS);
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
    if !p_clock.is_null() {
        com_call_add_ref(p_clock);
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
        let cb = st.callback;
        if cb != 0 {
            com_call_add_ref(cb as *mut c_void);
        }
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
    let hr = if cb != 0 {
        // IMFSampleGrabberSinkCallback::OnSetPresentationClock is slot 8.
        let r = com_call_slot(cb as *mut c_void, 8, p_clock as u64, 0, 0);
        com_call_release(cb as *mut c_void);
        r
    } else {
        S_OK
    };
    hr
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
    stream_event: Option<u32>,
) -> HRESULT {
    let Some(obj) = sink_from_offset(this, OFFSET_CLOCK_SINK) else {
        return E_INVALIDARG;
    };
    let (cb, eq) = {
        let st = obj.shared.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.shutdown {
            return MF_E_SHUTDOWN;
        }
        if st.callback != 0 {
            com_call_add_ref(st.callback as *mut c_void);
        }
        if st.event_queue != 0 {
            com_call_add_ref(st.event_queue as *mut c_void);
        }
        (st.callback, st.event_queue)
    };
    let hr = if cb != 0 {
        let r = com_call_slot(cb as *mut c_void, cb_slot, a1, a2, 0);
        com_call_release(cb as *mut c_void);
        r
    } else {
        S_OK
    };
    if eq != 0 {
        if let Some(met) = stream_event {
            let _ = com_call_slot_raw(
                eq as *mut c_void,
                7,
                &[met as u64, (&Guid::ZERO as *const Guid) as u64, hr as u32 as u64, 0],
            );
        }
        com_call_release(eq as *mut c_void);
    }
    hr
}

unsafe extern "win64" fn cs_on_clock_start(this: usize, sys_time: i64, start_offset: i64) -> HRESULT {
    forward_clock_event(this, 3, sys_time as u64, start_offset as u64, Some(ME_STREAM_SINK_STARTED))
}

unsafe extern "win64" fn cs_on_clock_stop(this: usize, sys_time: i64) -> HRESULT {
    forward_clock_event(this, 4, sys_time as u64, 0, Some(ME_STREAM_SINK_STOPPED))
}

unsafe extern "win64" fn cs_on_clock_pause(this: usize, sys_time: i64) -> HRESULT {
    forward_clock_event(this, 5, sys_time as u64, 0, Some(ME_STREAM_SINK_PAUSED))
}

unsafe extern "win64" fn cs_on_clock_restart(this: usize, sys_time: i64) -> HRESULT {
    forward_clock_event(this, 6, sys_time as u64, 0, Some(ME_STREAM_SINK_STARTED))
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
            parent_sink: 0,
            stream_sink: 0,
            clock: 0,
            callback: p_callback as usize,
            callback2: cb2 as usize,
            handler: handler as usize,
            event_queue: eq as usize,
        }),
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
    let factory = Arc::new(move |riid: &Guid, ppv: *mut *mut c_void| unsafe {
        create_sample_grabber_sink(mt_guard.ptr(), cb_guard.ptr(), riid, ppv)
    });
    let act = create_activate_with_factory(factory);
    std::ptr::write_unaligned(pp_activate, act);
    S_OK
}
