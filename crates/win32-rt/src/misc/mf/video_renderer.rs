//! EVR `IMFMediaSink` / `IMFStreamSink` / `IMFVideoRenderer` / `IMFGetService` COM implementation
//! (`MFCreateVideoRenderer` and `MFCreateVideoRendererActivate`).
//!
//! Based on Wine 11.23 `dlls/mf/evr.c` (LGPL-2.1-or-later).

use std::collections::VecDeque;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use crate::com::{
    com_call_add_ref, com_call_qi, com_call_release, com_call_slot, guid, read_guid,
    register_vtable, warn_qi_failed_once, write_null_out, Guid, IID_IUnknown,
};
use crate::misc::evr::{
    presenter_record_sample, IID_IMFTopologyServiceLookup, IID_IMFTopologyServiceLookupClient,
    IID_IMFVideoDisplayControl, IID_IMFVideoPresenter, IID_IMFVideoRenderer,
    MFCreateVideoMixerAndPresenter, MFVP_MESSAGE_FLUSH, MFVP_MESSAGE_INVALIDATEMEDIATYPE,
    MFVP_MESSAGE_PROCESSINPUTNOTIFY, MR_VIDEO_ACCELERATION_SERVICE, MR_VIDEO_MIXER_SERVICE,
    MR_VIDEO_RENDER_SERVICE,
};
use crate::misc::mfplat::format_helpers::MF_MEDIA_TYPE_VIDEO;
use crate::misc::mfplat::mft_enum::create_activate_with_attrs_factory;
use crate::misc::mfplat::{
    MFCreateEventQueue, MFCreateMediaType, IID_IMFGetService, IID_IMFMediaEventGenerator,
    IID_IMFMediaTypeHandler, IID_IMFShutdown, MF_E_INVALIDMEDIATYPE, MF_E_INVALIDREQUEST,
    MF_E_INVALIDSTREAMNUMBER, MF_E_NO_MORE_TYPES, MF_E_SHUTDOWN, MF_E_STREAMSINKS_FIXED,
    MF_E_UNSUPPORTED_SERVICE,
};
use crate::misc::ole32::{PropVariantClear, PropVariantCopy};
use crate::types::{E_INVALIDARG, E_NOINTERFACE, E_POINTER, HRESULT, S_OK};

const E_ABORT: HRESULT = 0x8000_4004u32 as HRESULT;

use super::source_reader::{
    IID_IMFTransform, MFT_MESSAGE_COMMAND_FLUSH, MF_E_TRANSFORM_TYPE_NOT_SET,
};
use super::{
    IID_IMFClock, IID_IMFClockStateSink, IID_IMFMediaSink, IID_IMFStreamSink,
    MEDIASINK_FIXED_STREAMS, ME_STREAM_SINK_MARKER, ME_STREAM_SINK_PAUSED,
    ME_STREAM_SINK_REQUEST_SAMPLE, ME_STREAM_SINK_STARTED, ME_STREAM_SINK_STOPPED,
};

pub const MF_ACTIVATE_CUSTOM_VIDEO_MIXER_ACTIVATE: Guid =
    guid("ba491364-be50-451e-95ab-6d40cc8b9204");
pub const MF_ACTIVATE_CUSTOM_VIDEO_PRESENTER_ACTIVATE: Guid =
    guid("ba491365-be50-451e-95ab-6d40cc8b9204");

const MF_SHUTDOWN_INITIATED: u32 = 0;
const MF_SHUTDOWN_COMPLETED: u32 = 1;

const MFCLOCK_STATE_RUNNING: u32 = 1;
const MFCLOCK_STATE_STOPPED: u32 = 2;
const MFCLOCK_STATE_PAUSED: u32 = 3;

const MFT_SET_TYPE_TEST_ONLY: u32 = 0x0000_0001;

struct PendingMarker {
    pv_context: [u8; 24],
    has_context: bool,
}

impl Drop for PendingMarker {
    fn drop(&mut self) {
        if self.has_context {
            unsafe {
                let _ = PropVariantClear(self.pv_context.as_mut_ptr());
            }
            self.has_context = false;
        }
    }
}

struct EvrSinkState {
    shutdown: bool,
    clock_state: u32,
    clock: usize,         // AddRef'd IMFPresentationClock*
    mixer: usize,         // AddRef'd IMFTransform*
    presenter: usize,     // AddRef'd IMFVideoPresenter*
    current_type: usize,  // AddRef'd IMFMediaType*
    event_queue: usize,   // AddRef'd IMFMediaEventQueue*
    parent_sink: usize,   // Non-owning pointer to EvrVideoRendererObj while alive
    stream_sink: usize,   // Non-owning pointer to EvrStreamSinkObj (cached lazily)
    video_window: usize,  // Optional HWND configured by Activate
    pending_markers: VecDeque<PendingMarker>,
    in_flight_samples: u32,
}

impl Drop for EvrSinkState {
    fn drop(&mut self) {
        self.pending_markers.clear();
        unsafe {
            for ptr in [
                std::mem::replace(&mut self.event_queue, 0),
                std::mem::replace(&mut self.current_type, 0),
                std::mem::replace(&mut self.presenter, 0),
                std::mem::replace(&mut self.mixer, 0),
                std::mem::replace(&mut self.clock, 0),
            ] {
                if ptr != 0 {
                    com_call_release(ptr as *mut c_void);
                }
            }
        }
    }
}

struct EvrShared {
    state: Mutex<EvrSinkState>,
}

unsafe fn emit_stream_event(
    eq: usize,
    met: u32,
    hr_status: HRESULT,
    pv: *const u8,
) -> HRESULT {
    if eq == 0 {
        return MF_E_SHUTDOWN;
    }
    let guid_null = Guid::ZERO;
    // IMFMediaEventQueue::QueueEventParamVar = slot 7 (4 args -> com_call_slot_raw!)
    match crate::com::com_call_slot_raw(
        eq as *mut c_void,
        7,
        &[
            met as u64,
            (&guid_null as *const Guid) as u64,
            hr_status as u32 as u64,
            pv as u64,
        ],
    ) {
        Some(v) => v as u32 as HRESULT,
        None => crate::types::E_FAIL,
    }
}

unsafe fn flush_pending_markers(markers: Vec<PendingMarker>, eq: usize, status: HRESULT) {
    for m in markers {
        if eq != 0 {
            let pv_ptr = if m.has_context {
                m.pv_context.as_ptr()
            } else {
                std::ptr::null()
            };
            let _ = emit_stream_event(eq, ME_STREAM_SINK_MARKER, status, pv_ptr);
        }
        drop(m);
    }
}

// ============================================================================
// EvrStreamSinkObj (IMFStreamSink + IMFMediaTypeHandler + IMFGetService)
// ============================================================================

#[repr(C)]
struct EvrStreamSinkObj {
    vtbl_stream: *const usize,
    vtbl_handler: *const usize,
    vtbl_get_service: *const usize,
    refs: AtomicU32,
    shared: Arc<EvrShared>,
}

const STREAM_OFF_HANDLER: usize = std::mem::offset_of!(EvrStreamSinkObj, vtbl_handler);
const STREAM_OFF_GET_SVC: usize = std::mem::offset_of!(EvrStreamSinkObj, vtbl_get_service);

#[inline]
unsafe fn evr_stream_from_offset<'a>(this: usize, off: usize) -> Option<&'a EvrStreamSinkObj> {
    if this < off || this - off == 0 {
        None
    } else {
        Some(&*((this - off) as *const EvrStreamSinkObj))
    }
}

unsafe fn evr_stream_qi_inner(
    obj: &EvrStreamSinkObj,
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
    let base = obj as *const EvrStreamSinkObj as usize;
    let out = if iid == IID_IUnknown
        || iid == IID_IMFMediaEventGenerator
        || iid == IID_IMFStreamSink
    {
        base
    } else if iid == IID_IMFMediaTypeHandler {
        base + STREAM_OFF_HANDLER
    } else if iid == IID_IMFGetService {
        base + STREAM_OFF_GET_SVC
    } else {
        warn_qi_failed_once("EvrStreamSink", &iid);
        return E_NOINTERFACE;
    };
    obj.refs.fetch_add(1, Ordering::AcqRel);
    std::ptr::write_unaligned(ppv, out as *mut c_void);
    S_OK
}

unsafe fn evr_stream_release_inner(base_ptr: *mut EvrStreamSinkObj) -> u32 {
    if base_ptr.is_null() {
        return 0;
    }
    let obj = &*base_ptr;
    let prev = obj.refs.fetch_sub(1, Ordering::Release);
    if prev == 1 {
        std::sync::atomic::fence(Ordering::Acquire);
        {
            let mut st = obj.shared.state.lock().unwrap_or_else(|e| e.into_inner());
            if st.stream_sink == base_ptr as usize {
                st.stream_sink = 0;
            }
        }
        drop(Box::from_raw(base_ptr));
        0
    } else {
        prev.saturating_sub(1)
    }
}

unsafe fn retain_evr_eq(shared: &EvrShared) -> Result<*mut c_void, HRESULT> {
    let st = shared.state.lock().unwrap_or_else(|e| e.into_inner());
    if st.shutdown || st.event_queue == 0 {
        return Err(MF_E_SHUTDOWN);
    }
    com_call_add_ref(st.event_queue as *mut c_void);
    Ok(st.event_queue as *mut c_void)
}

// IMFStreamSink vtable (slots 0..13)
unsafe extern "win64" fn evr_ss_qi(
    this: usize,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let Some(obj) = evr_stream_from_offset(this, 0) else {
        write_null_out(ppv);
        return E_INVALIDARG;
    };
    evr_stream_qi_inner(obj, riid, ppv)
}

unsafe extern "win64" fn evr_ss_add_ref(this: usize) -> u32 {
    let Some(obj) = evr_stream_from_offset(this, 0) else {
        return 0;
    };
    obj.refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn evr_ss_release(this: usize) -> u32 {
    evr_stream_release_inner(this as *mut EvrStreamSinkObj)
}

unsafe extern "win64" fn evr_ss_get_event(
    this: usize,
    flags: u32,
    pp_event: *mut *mut c_void,
) -> HRESULT {
    if pp_event.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_event);
    let Some(obj) = evr_stream_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let eq = match retain_evr_eq(&obj.shared) {
        Ok(q) => q,
        Err(hr) => return hr,
    };
    let hr = com_call_slot(eq, 3, flags as u64, pp_event as u64, 0);
    com_call_release(eq);
    hr
}

unsafe extern "win64" fn evr_ss_begin_get_event(
    this: usize,
    cb: *mut c_void,
    state: *mut c_void,
) -> HRESULT {
    let Some(obj) = evr_stream_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let eq = match retain_evr_eq(&obj.shared) {
        Ok(q) => q,
        Err(hr) => return hr,
    };
    let hr = com_call_slot(eq, 4, cb as u64, state as u64, 0);
    com_call_release(eq);
    hr
}

unsafe extern "win64" fn evr_ss_end_get_event(
    this: usize,
    result: *mut c_void,
    pp_event: *mut *mut c_void,
) -> HRESULT {
    if pp_event.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_event);
    let Some(obj) = evr_stream_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let eq = match retain_evr_eq(&obj.shared) {
        Ok(q) => q,
        Err(hr) => return hr,
    };
    let hr = com_call_slot(eq, 5, result as u64, pp_event as u64, 0);
    com_call_release(eq);
    hr
}

unsafe extern "win64" fn evr_ss_queue_event(
    this: usize,
    met: u32,
    ext: *const Guid,
    hr_status: HRESULT,
    pv: *const u8,
) -> HRESULT {
    let Some(obj) = evr_stream_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let eq = match retain_evr_eq(&obj.shared) {
        Ok(q) => q,
        Err(hr) => return hr,
    };
    // IMFMediaEventQueue::QueueEventParamVar = slot 7
    let hr = match crate::com::com_call_slot_raw(
        eq,
        7,
        &[met as u64, ext as u64, hr_status as u32 as u64, pv as u64],
    ) {
        Some(v) => v as u32 as HRESULT,
        None => crate::types::E_FAIL,
    };
    com_call_release(eq);
    hr
}

unsafe extern "win64" fn evr_ss_get_media_sink(
    this: usize,
    pp_sink: *mut *mut c_void,
) -> HRESULT {
    if pp_sink.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_sink);
    let Some(obj) = evr_stream_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let parent = {
        let st = obj.shared.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.shutdown || st.parent_sink == 0 {
            return MF_E_SHUTDOWN;
        }
        let parent_obj = &*(st.parent_sink as *const EvrVideoRendererObj);
        if parent_obj
            .refs
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |r| {
                if r > 0 { Some(r + 1) } else { None }
            })
            .is_err()
        {
            return MF_E_SHUTDOWN;
        }
        st.parent_sink
    };
    std::ptr::write_unaligned(pp_sink, parent as *mut c_void);
    S_OK
}

unsafe extern "win64" fn evr_ss_get_identifier(this: usize, pdw_id: *mut u32) -> HRESULT {
    if pdw_id.is_null() {
        return E_POINTER;
    }
    let Some(obj) = evr_stream_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    if obj.shared.state.lock().unwrap_or_else(|e| e.into_inner()).shutdown {
        return MF_E_SHUTDOWN;
    }
    std::ptr::write_unaligned(pdw_id, 0);
    S_OK
}

unsafe extern "win64" fn evr_ss_get_media_type_handler(
    this: usize,
    pp_handler: *mut *mut c_void,
) -> HRESULT {
    if pp_handler.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_handler);
    let Some(obj) = evr_stream_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    if obj.shared.state.lock().unwrap_or_else(|e| e.into_inner()).shutdown {
        return MF_E_SHUTDOWN;
    }
    evr_stream_qi_inner(obj, &IID_IMFMediaTypeHandler, pp_handler)
}

unsafe extern "win64" fn evr_ss_process_sample(this: usize, p_sample: *mut c_void) -> HRESULT {
    if p_sample.is_null() {
        return E_POINTER;
    }
    let Some(obj) = evr_stream_from_offset(this, 0) else {
        return E_INVALIDARG;
    };

    let (mixer, presenter, cur_mt, eq, running) = {
        let mut st = obj.shared.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.shutdown {
            return MF_E_SHUTDOWN;
        }
        if st.clock_state == MFCLOCK_STATE_STOPPED {
            return MF_E_INVALIDREQUEST;
        }
        st.in_flight_samples += 1;
        if st.mixer != 0 {
            com_call_add_ref(st.mixer as *mut c_void);
        }
        if st.presenter != 0 {
            com_call_add_ref(st.presenter as *mut c_void);
        }
        if st.current_type != 0 {
            com_call_add_ref(st.current_type as *mut c_void);
        }
        if st.event_queue != 0 {
            com_call_add_ref(st.event_queue as *mut c_void);
        }
        (
            st.mixer as *mut c_void,
            st.presenter as *mut c_void,
            st.current_type as *mut c_void,
            st.event_queue,
            st.clock_state == MFCLOCK_STATE_RUNNING,
        )
    };

    // Push sample into mixer and notify presenter (and record on default presenter for GetCurrentImage).
    let mut hr = S_OK;
    if !mixer.is_null() {
        // IMFTransform::ProcessInput = slot 24
        hr = com_call_slot(mixer, 24, 0, p_sample as usize as u64, 0);
    }
    if hr >= 0 && !presenter.is_null() {
        // IMFVideoPresenter::ProcessMessage(MFVP_MESSAGE_PROCESSINPUTNOTIFY, 0) = slot 8
        let _ = com_call_slot(presenter, 8, MFVP_MESSAGE_PROCESSINPUTNOTIFY as u64, 0, 0);
        presenter_record_sample(presenter, p_sample, cur_mt);
    }

    if !cur_mt.is_null() {
        com_call_release(cur_mt);
    }
    if !presenter.is_null() {
        com_call_release(presenter);
    }
    if !mixer.is_null() {
        com_call_release(mixer);
    }

    // Drain any markers serialized behind this sample.
    let markers_to_fire: Vec<PendingMarker> = {
        let mut st = obj.shared.state.lock().unwrap_or_else(|e| e.into_inner());
        st.in_flight_samples = st.in_flight_samples.saturating_sub(1);
        if st.in_flight_samples == 0 && !st.shutdown {
            st.pending_markers.drain(..).collect()
        } else {
            Vec::new()
        }
    };
    flush_pending_markers(markers_to_fire, eq, S_OK);

    if hr >= 0 && running && eq != 0 {
        let _ = emit_stream_event(eq, ME_STREAM_SINK_REQUEST_SAMPLE, S_OK, std::ptr::null());
    }
    if eq != 0 {
        com_call_release(eq as *mut c_void);
    }
    hr
}

unsafe extern "win64" fn evr_ss_place_marker(
    this: usize,
    marker_type: u32,
    _pv_marker: *const u8,
    pv_context: *const u8,
) -> HRESULT {
    let Some(obj) = evr_stream_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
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

    let immediate_eq = {
        let mut st = obj.shared.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.shutdown || st.event_queue == 0 {
            drop(st);
            if has_context {
                let _ = PropVariantClear(copied_pv.as_mut_ptr());
            }
            return MF_E_SHUTDOWN;
        }
        // When stopped or while samples are in flight, hold markers in queue (aborted on Flush/Shutdown).
        if st.in_flight_samples > 0 || st.clock_state == MFCLOCK_STATE_PAUSED {
            st.pending_markers.push_back(PendingMarker {
                pv_context: copied_pv,
                has_context,
            });
            None
        } else {
            com_call_add_ref(st.event_queue as *mut c_void);
            Some(st.event_queue)
        }
    };

    if let Some(eq) = immediate_eq {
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

unsafe extern "win64" fn evr_ss_flush(this: usize) -> HRESULT {
    let Some(obj) = evr_stream_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let (markers, mixer, presenter, eq) = {
        let mut st = obj.shared.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.shutdown {
            return MF_E_SHUTDOWN;
        }
        let markers: Vec<PendingMarker> = st.pending_markers.drain(..).collect();
        if st.mixer != 0 {
            com_call_add_ref(st.mixer as *mut c_void);
        }
        if st.presenter != 0 {
            com_call_add_ref(st.presenter as *mut c_void);
        }
        if st.event_queue != 0 {
            com_call_add_ref(st.event_queue as *mut c_void);
        }
        (
            markers,
            st.mixer as *mut c_void,
            st.presenter as *mut c_void,
            st.event_queue,
        )
    };

    if !mixer.is_null() {
        let _ = com_call_slot(mixer, 23, MFT_MESSAGE_COMMAND_FLUSH as u64, 0, 0);
        com_call_release(mixer);
    }
    if !presenter.is_null() {
        let _ = com_call_slot(presenter, 8, MFVP_MESSAGE_FLUSH as u64, 0, 0);
        com_call_release(presenter);
    }
    flush_pending_markers(markers, eq, E_ABORT);
    if eq != 0 {
        com_call_release(eq as *mut c_void);
    }
    S_OK
}

fn evr_stream_sink_vtable() -> &'static [usize; 13] {
    static VTBL: OnceLock<[usize; 13]> = OnceLock::new();
    VTBL.get_or_init(|| {
        register_vtable([
            evr_ss_qi as *const () as usize,
            evr_ss_add_ref as *const () as usize,
            evr_ss_release as *const () as usize,
            evr_ss_get_event as *const () as usize,
            evr_ss_begin_get_event as *const () as usize,
            evr_ss_end_get_event as *const () as usize,
            evr_ss_queue_event as *const () as usize,
            evr_ss_get_media_sink as *const () as usize,
            evr_ss_get_identifier as *const () as usize,
            evr_ss_get_media_type_handler as *const () as usize,
            evr_ss_process_sample as *const () as usize,
            evr_ss_place_marker as *const () as usize,
            evr_ss_flush as *const () as usize,
        ])
    })
}

// Secondary IMFMediaTypeHandler on EvrStreamSinkObj (slots 0..9)
unsafe extern "win64" fn evr_mth_qi(
    this: usize,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let Some(obj) = evr_stream_from_offset(this, STREAM_OFF_HANDLER) else {
        write_null_out(ppv);
        return E_INVALIDARG;
    };
    evr_stream_qi_inner(obj, riid, ppv)
}

unsafe extern "win64" fn evr_mth_add_ref(this: usize) -> u32 {
    let Some(obj) = evr_stream_from_offset(this, STREAM_OFF_HANDLER) else {
        return 0;
    };
    obj.refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn evr_mth_release(this: usize) -> u32 {
    if this < STREAM_OFF_HANDLER {
        return 0;
    }
    evr_stream_release_inner((this - STREAM_OFF_HANDLER) as *mut EvrStreamSinkObj)
}

unsafe extern "win64" fn evr_mth_is_media_type_supported(
    this: usize,
    p_media_type: *mut c_void,
    pp_closest: *mut *mut c_void,
) -> HRESULT {
    if !pp_closest.is_null() {
        write_null_out(pp_closest);
    }
    if p_media_type.is_null() {
        return E_POINTER;
    }
    let Some(obj) = evr_stream_from_offset(this, STREAM_OFF_HANDLER) else {
        return E_INVALIDARG;
    };
    let mixer = {
        let st = obj.shared.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.shutdown {
            return MF_E_SHUTDOWN;
        }
        if st.mixer != 0 {
            com_call_add_ref(st.mixer as *mut c_void);
            st.mixer as *mut c_void
        } else {
            std::ptr::null_mut()
        }
    };
    if !mixer.is_null() {
        // IMFTransform::SetInputType(0, p_media_type, MFT_SET_TYPE_TEST_ONLY) = slot 15
        let hr = com_call_slot(
            mixer,
            15,
            0,
            p_media_type as usize as u64,
            MFT_SET_TYPE_TEST_ONLY as u64,
        );
        com_call_release(mixer);
        return hr;
    }
    let mut major = Guid::ZERO;
    let _ = com_call_slot(p_media_type, 33, (&mut major as *mut Guid) as u64, 0, 0);
    if major == MF_MEDIA_TYPE_VIDEO {
        S_OK
    } else {
        MF_E_INVALIDMEDIATYPE
    }
}

unsafe extern "win64" fn evr_mth_get_media_type_count(
    this: usize,
    pdw_count: *mut u32,
) -> HRESULT {
    if pdw_count.is_null() {
        return E_POINTER;
    }
    let Some(obj) = evr_stream_from_offset(this, STREAM_OFF_HANDLER) else {
        return E_INVALIDARG;
    };
    if obj.shared.state.lock().unwrap_or_else(|e| e.into_inner()).shutdown {
        return MF_E_SHUTDOWN;
    }
    std::ptr::write_unaligned(pdw_count, 0);
    S_OK
}

unsafe extern "win64" fn evr_mth_get_media_type_by_index(
    _this: usize,
    _index: u32,
    pp_type: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_type);
    MF_E_NO_MORE_TYPES
}

unsafe extern "win64" fn evr_mth_set_current_media_type(
    this: usize,
    p_media_type: *mut c_void,
) -> HRESULT {
    if p_media_type.is_null() {
        return E_POINTER;
    }
    let Some(obj) = evr_stream_from_offset(this, STREAM_OFF_HANDLER) else {
        return E_INVALIDARG;
    };
    let (mixer, presenter) = {
        let st = obj.shared.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.shutdown {
            return MF_E_SHUTDOWN;
        }
        if st.mixer != 0 {
            com_call_add_ref(st.mixer as *mut c_void);
        }
        if st.presenter != 0 {
            com_call_add_ref(st.presenter as *mut c_void);
        }
        (st.mixer as *mut c_void, st.presenter as *mut c_void)
    };

    if !mixer.is_null() {
        let hr = com_call_slot(mixer, 15, 0, p_media_type as usize as u64, 0);
        com_call_release(mixer);
        if hr < 0 {
            if !presenter.is_null() {
                com_call_release(presenter);
            }
            return hr;
        }
    }

    // Clone and store current media type on the stream sink.
    let mut cloned: *mut c_void = std::ptr::null_mut();
    let hr = MFCreateMediaType(&mut cloned);
    if hr < 0 || cloned.is_null() {
        if !presenter.is_null() {
            com_call_release(presenter);
        }
        return if hr < 0 { hr } else { crate::types::E_OUTOFMEMORY };
    }
    let _ = com_call_slot(p_media_type, 32, cloned as usize as u64, 0, 0);
    let old = {
        let mut st = obj.shared.state.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::replace(&mut st.current_type, cloned as usize)
    };
    if old != 0 {
        com_call_release(old as *mut c_void);
    }

    if !presenter.is_null() {
        // Notify presenter so native size & output type are negotiated.
        let _ = com_call_slot(presenter, 8, MFVP_MESSAGE_INVALIDATEMEDIATYPE as u64, 0, 0);
        presenter_record_sample(presenter, std::ptr::null_mut(), p_media_type);
        com_call_release(presenter);
    }
    S_OK
}

unsafe extern "win64" fn evr_mth_get_current_media_type(
    this: usize,
    pp_type: *mut *mut c_void,
) -> HRESULT {
    if pp_type.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_type);
    let Some(obj) = evr_stream_from_offset(this, STREAM_OFF_HANDLER) else {
        return E_INVALIDARG;
    };
    let cur = {
        let st = obj.shared.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.shutdown {
            return MF_E_SHUTDOWN;
        }
        if st.current_type == 0 {
            return MF_E_TRANSFORM_TYPE_NOT_SET;
        }
        com_call_add_ref(st.current_type as *mut c_void);
        st.current_type as *mut c_void
    };
    let mut cloned: *mut c_void = std::ptr::null_mut();
    let hr = MFCreateMediaType(&mut cloned);
    if hr >= 0 && !cloned.is_null() {
        let _ = com_call_slot(cur, 32, cloned as usize as u64, 0, 0);
        std::ptr::write_unaligned(pp_type, cloned);
    }
    com_call_release(cur);
    hr
}

unsafe extern "win64" fn evr_mth_get_major_type(this: usize, p_major: *mut Guid) -> HRESULT {
    if p_major.is_null() {
        return E_POINTER;
    }
    let Some(obj) = evr_stream_from_offset(this, STREAM_OFF_HANDLER) else {
        return E_INVALIDARG;
    };
    if obj.shared.state.lock().unwrap_or_else(|e| e.into_inner()).shutdown {
        return MF_E_SHUTDOWN;
    }
    std::ptr::write_unaligned(p_major, MF_MEDIA_TYPE_VIDEO);
    S_OK
}

fn evr_mth_vtable() -> &'static [usize; 9] {
    static VTBL: OnceLock<[usize; 9]> = OnceLock::new();
    VTBL.get_or_init(|| {
        register_vtable([
            evr_mth_qi as *const () as usize,
            evr_mth_add_ref as *const () as usize,
            evr_mth_release as *const () as usize,
            evr_mth_is_media_type_supported as *const () as usize,
            evr_mth_get_media_type_count as *const () as usize,
            evr_mth_get_media_type_by_index as *const () as usize,
            evr_mth_set_current_media_type as *const () as usize,
            evr_mth_get_current_media_type as *const () as usize,
            evr_mth_get_major_type as *const () as usize,
        ])
    })
}

// Secondary IMFGetService on EvrStreamSinkObj (slots 0..4)
unsafe extern "win64" fn evr_ss_svc_qi(
    this: usize,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let Some(obj) = evr_stream_from_offset(this, STREAM_OFF_GET_SVC) else {
        write_null_out(ppv);
        return E_INVALIDARG;
    };
    evr_stream_qi_inner(obj, riid, ppv)
}

unsafe extern "win64" fn evr_ss_svc_add_ref(this: usize) -> u32 {
    let Some(obj) = evr_stream_from_offset(this, STREAM_OFF_GET_SVC) else {
        return 0;
    };
    obj.refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn evr_ss_svc_release(this: usize) -> u32 {
    if this < STREAM_OFF_GET_SVC {
        return 0;
    }
    evr_stream_release_inner((this - STREAM_OFF_GET_SVC) as *mut EvrStreamSinkObj)
}

unsafe extern "win64" fn evr_ss_get_service(
    this: usize,
    guid_service: *const Guid,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let Some(obj) = evr_stream_from_offset(this, STREAM_OFF_GET_SVC) else {
        write_null_out(ppv);
        return E_INVALIDARG;
    };
    evr_shared_get_service(&obj.shared, guid_service, riid, ppv)
}

fn evr_ss_svc_vtable() -> &'static [usize; 4] {
    static VTBL: OnceLock<[usize; 4]> = OnceLock::new();
    VTBL.get_or_init(|| {
        register_vtable([
            evr_ss_svc_qi as *const () as usize,
            evr_ss_svc_add_ref as *const () as usize,
            evr_ss_svc_release as *const () as usize,
            evr_ss_get_service as *const () as usize,
        ])
    })
}

// Shared service routing across EVR sink & stream sink (MR_VIDEO_RENDER_SERVICE,
// MR_VIDEO_MIXER_SERVICE, MR_VIDEO_ACCELERATION_SERVICE).
unsafe fn evr_shared_get_service(
    shared: &EvrShared,
    guid_service: *const Guid,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let (Some(svc), Some(iid)) = (read_guid(guid_service), read_guid(riid)) else {
        return E_POINTER;
    };

    let target = {
        let st = shared.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.shutdown {
            return MF_E_SHUTDOWN;
        }
        let raw = if svc == MR_VIDEO_RENDER_SERVICE || svc == MR_VIDEO_ACCELERATION_SERVICE {
            st.presenter
        } else if svc == MR_VIDEO_MIXER_SERVICE {
            st.mixer
        } else {
            return MF_E_UNSUPPORTED_SERVICE;
        };
        if raw == 0 {
            return MF_E_UNSUPPORTED_SERVICE;
        }
        com_call_add_ref(raw as *mut c_void);
        raw as *mut c_void
    };

    // Delegate through target's IMFGetService first, falling back to direct QI.
    let mut gs: *mut c_void = std::ptr::null_mut();
    let hr = if com_call_qi(target, &IID_IMFGetService, &mut gs) >= 0 && !gs.is_null() {
        let ghr = com_call_slot(
            gs,
            3,
            (&svc as *const Guid) as u64,
            (&iid as *const Guid) as u64,
            ppv as u64,
        );
        com_call_release(gs);
        ghr
    } else {
        com_call_qi(target, &iid, ppv)
    };
    com_call_release(target);
    hr
}

// ============================================================================
// EvrVideoRendererObj (IMFMediaSink + IMFVideoRenderer + IMFClockStateSink +
// IMFGetService + IMFTopologyServiceLookup + IMFShutdown)
// ============================================================================

#[repr(C)]
struct EvrVideoRendererObj {
    vtbl_sink: *const usize,
    vtbl_video_renderer: *const usize,
    vtbl_clock_sink: *const usize,
    vtbl_get_service: *const usize,
    vtbl_service_lookup: *const usize,
    vtbl_shutdown: *const usize,
    refs: AtomicU32,
    shared: Arc<EvrShared>,
}

const EVR_OFF_VR: usize = std::mem::offset_of!(EvrVideoRendererObj, vtbl_video_renderer);
const EVR_OFF_CLOCK: usize = std::mem::offset_of!(EvrVideoRendererObj, vtbl_clock_sink);
const EVR_OFF_GET_SVC: usize = std::mem::offset_of!(EvrVideoRendererObj, vtbl_get_service);
const EVR_OFF_LOOKUP: usize = std::mem::offset_of!(EvrVideoRendererObj, vtbl_service_lookup);
const EVR_OFF_SHUTDOWN: usize = std::mem::offset_of!(EvrVideoRendererObj, vtbl_shutdown);

#[inline]
unsafe fn evr_from_offset<'a>(this: usize, off: usize) -> Option<&'a EvrVideoRendererObj> {
    if this < off || this - off == 0 {
        None
    } else {
        Some(&*((this - off) as *const EvrVideoRendererObj))
    }
}

unsafe fn evr_qi_inner(
    obj: &EvrVideoRendererObj,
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
    let base = obj as *const EvrVideoRendererObj as usize;
    let out = if iid == IID_IUnknown || iid == IID_IMFMediaSink {
        base
    } else if iid == IID_IMFVideoRenderer {
        base + EVR_OFF_VR
    } else if iid == IID_IMFClockStateSink {
        base + EVR_OFF_CLOCK
    } else if iid == IID_IMFGetService {
        base + EVR_OFF_GET_SVC
    } else if iid == IID_IMFTopologyServiceLookup {
        base + EVR_OFF_LOOKUP
    } else if iid == IID_IMFShutdown {
        base + EVR_OFF_SHUTDOWN
    } else {
        warn_qi_failed_once("EvrVideoRenderer", &iid);
        return E_NOINTERFACE;
    };
    obj.refs.fetch_add(1, Ordering::AcqRel);
    std::ptr::write_unaligned(ppv, out as *mut c_void);
    S_OK
}

unsafe fn evr_init_component_services(obj: &EvrVideoRendererObj) {
    let lookup_ptr = (obj as *const EvrVideoRendererObj as usize + EVR_OFF_LOOKUP) as *mut c_void;
    let (mixer, presenter) = {
        let st = obj.shared.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.mixer != 0 {
            com_call_add_ref(st.mixer as *mut c_void);
        }
        if st.presenter != 0 {
            com_call_add_ref(st.presenter as *mut c_void);
        }
        (st.mixer as *mut c_void, st.presenter as *mut c_void)
    };
    for comp in [mixer, presenter] {
        if !comp.is_null() {
            let mut client: *mut c_void = std::ptr::null_mut();
            if com_call_qi(comp, &IID_IMFTopologyServiceLookupClient, &mut client) >= 0
                && !client.is_null()
            {
                let _ = com_call_slot(client, 3, lookup_ptr as usize as u64, 0, 0);
                com_call_release(client);
            }
            com_call_release(comp);
        }
    }
}

unsafe fn evr_release_component_services(mixer: *mut c_void, presenter: *mut c_void) {
    for comp in [mixer, presenter] {
        if !comp.is_null() {
            let mut client: *mut c_void = std::ptr::null_mut();
            if com_call_qi(comp, &IID_IMFTopologyServiceLookupClient, &mut client) >= 0
                && !client.is_null()
            {
                let _ = com_call_slot(client, 4, 0, 0, 0);
                com_call_release(client);
            }
        }
    }
}

unsafe fn evr_do_shutdown(obj: &EvrVideoRendererObj) -> HRESULT {
    let (markers, clock, mixer, presenter, eq) = {
        let mut st = obj.shared.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.shutdown {
            return S_OK;
        }
        st.shutdown = true;
        st.clock_state = MFCLOCK_STATE_STOPPED;
        let markers: Vec<PendingMarker> = st.pending_markers.drain(..).collect();
        let clock = std::mem::replace(&mut st.clock, 0);
        let mixer = std::mem::replace(&mut st.mixer, 0);
        let presenter = std::mem::replace(&mut st.presenter, 0);
        let eq = std::mem::replace(&mut st.event_queue, 0);
        (markers, clock, mixer, presenter, eq)
    };

    if clock != 0 {
        let cs_ptr = (obj as *const EvrVideoRendererObj as usize + EVR_OFF_CLOCK) as *mut c_void;
        // IMFPresentationClock::RemoveClockStateSink = slot 12
        let _ = com_call_slot(clock as *mut c_void, 12, cs_ptr as usize as u64, 0, 0);
        com_call_release(clock as *mut c_void);
    }
    evr_release_component_services(mixer as *mut c_void, presenter as *mut c_void);
    if mixer != 0 {
        com_call_release(mixer as *mut c_void);
    }
    if presenter != 0 {
        com_call_release(presenter as *mut c_void);
    }
    flush_pending_markers(markers, eq, E_ABORT);
    if eq != 0 {
        // IMFMediaEventQueue::Shutdown = slot 9
        let _ = com_call_slot(eq as *mut c_void, 9, 0, 0, 0);
        com_call_release(eq as *mut c_void);
    }
    S_OK
}

unsafe fn evr_release_inner(base_ptr: *mut EvrVideoRendererObj) -> u32 {
    if base_ptr.is_null() {
        return 0;
    }
    let obj = &*base_ptr;
    let prev = obj.refs.fetch_sub(1, Ordering::Release);
    if prev == 1 {
        std::sync::atomic::fence(Ordering::Acquire);
        {
            let mut st = obj.shared.state.lock().unwrap_or_else(|e| e.into_inner());
            st.parent_sink = 0;
        }
        let _ = evr_do_shutdown(obj);
        drop(Box::from_raw(base_ptr));
        0
    } else {
        prev.saturating_sub(1)
    }
}

unsafe fn evr_get_or_create_stream_sink(obj: &EvrVideoRendererObj) -> Result<*mut c_void, HRESULT> {
    let mut st = obj.shared.state.lock().unwrap_or_else(|e| e.into_inner());
    if st.shutdown {
        return Err(MF_E_SHUTDOWN);
    }
    if st.stream_sink != 0 {
        let ss = &*(st.stream_sink as *const EvrStreamSinkObj);
        if ss
            .refs
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |r| {
                if r > 0 { Some(r + 1) } else { None }
            })
            .is_ok()
        {
            return Ok(st.stream_sink as *mut c_void);
        }
    }
    let ss_ptr = Box::into_raw(Box::new(EvrStreamSinkObj {
        vtbl_stream: evr_stream_sink_vtable().as_ptr(),
        vtbl_handler: evr_mth_vtable().as_ptr(),
        vtbl_get_service: evr_ss_svc_vtable().as_ptr(),
        refs: AtomicU32::new(1),
        shared: Arc::clone(&obj.shared),
    }));
    st.stream_sink = ss_ptr as usize;
    Ok(ss_ptr as *mut c_void)
}

// Primary IMFMediaSink (slots 0..11)
unsafe extern "win64" fn evr_sink_qi(
    this: usize,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let Some(obj) = evr_from_offset(this, 0) else {
        write_null_out(ppv);
        return E_INVALIDARG;
    };
    evr_qi_inner(obj, riid, ppv)
}

unsafe extern "win64" fn evr_sink_add_ref(this: usize) -> u32 {
    let Some(obj) = evr_from_offset(this, 0) else {
        return 0;
    };
    obj.refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn evr_sink_release(this: usize) -> u32 {
    evr_release_inner(this as *mut EvrVideoRendererObj)
}

unsafe extern "win64" fn evr_sink_get_characteristics(
    this: usize,
    pdw_chars: *mut u32,
) -> HRESULT {
    if pdw_chars.is_null() {
        return E_POINTER;
    }
    let Some(obj) = evr_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    if obj.shared.state.lock().unwrap_or_else(|e| e.into_inner()).shutdown {
        return MF_E_SHUTDOWN;
    }
    std::ptr::write_unaligned(pdw_chars, MEDIASINK_FIXED_STREAMS);
    S_OK
}

unsafe extern "win64" fn evr_sink_add_stream_sink(
    this: usize,
    _id: u32,
    _mt: *mut c_void,
    pp_ss: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_ss);
    let Some(obj) = evr_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    if obj.shared.state.lock().unwrap_or_else(|e| e.into_inner()).shutdown {
        return MF_E_SHUTDOWN;
    }
    MF_E_STREAMSINKS_FIXED
}

unsafe extern "win64" fn evr_sink_remove_stream_sink(this: usize, _id: u32) -> HRESULT {
    let Some(obj) = evr_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    if obj.shared.state.lock().unwrap_or_else(|e| e.into_inner()).shutdown {
        return MF_E_SHUTDOWN;
    }
    MF_E_STREAMSINKS_FIXED
}

unsafe extern "win64" fn evr_sink_get_stream_sink_count(
    this: usize,
    pc_count: *mut u32,
) -> HRESULT {
    if pc_count.is_null() {
        return E_POINTER;
    }
    let Some(obj) = evr_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    if obj.shared.state.lock().unwrap_or_else(|e| e.into_inner()).shutdown {
        return MF_E_SHUTDOWN;
    }
    std::ptr::write_unaligned(pc_count, 1);
    S_OK
}

unsafe extern "win64" fn evr_sink_get_stream_sink_by_index(
    this: usize,
    index: u32,
    pp_ss: *mut *mut c_void,
) -> HRESULT {
    if pp_ss.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_ss);
    let Some(obj) = evr_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    if index != 0 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    match evr_get_or_create_stream_sink(obj) {
        Ok(ss) => {
            std::ptr::write_unaligned(pp_ss, ss);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn evr_sink_get_stream_sink_by_id(
    this: usize,
    id: u32,
    pp_ss: *mut *mut c_void,
) -> HRESULT {
    evr_sink_get_stream_sink_by_index(this, id, pp_ss)
}

unsafe extern "win64" fn evr_sink_set_presentation_clock(
    this: usize,
    p_clock: *mut c_void,
) -> HRESULT {
    let Some(obj) = evr_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let cs_ptr = (obj as *const EvrVideoRendererObj as usize + EVR_OFF_CLOCK) as *mut c_void;
    let old_clock = {
        let mut st = obj.shared.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.shutdown {
            return MF_E_SHUTDOWN;
        }
        if !p_clock.is_null() {
            com_call_add_ref(p_clock);
        }
        std::mem::replace(&mut st.clock, p_clock as usize)
    };
    if old_clock != 0 {
        let _ = com_call_slot(old_clock as *mut c_void, 12, cs_ptr as usize as u64, 0, 0);
        com_call_release(old_clock as *mut c_void);
    }
    if !p_clock.is_null() {
        // IMFPresentationClock::AddClockStateSink = slot 11
        let _ = com_call_slot(p_clock, 11, cs_ptr as usize as u64, 0, 0);
    }
    evr_init_component_services(obj);
    S_OK
}

unsafe extern "win64" fn evr_sink_get_presentation_clock(
    this: usize,
    pp_clock: *mut *mut c_void,
) -> HRESULT {
    if pp_clock.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_clock);
    let Some(obj) = evr_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let st = obj.shared.state.lock().unwrap_or_else(|e| e.into_inner());
    if st.shutdown {
        return MF_E_SHUTDOWN;
    }
    if st.clock == 0 {
        return crate::misc::mfplat::MF_E_NO_CLOCK;
    }
    com_call_add_ref(st.clock as *mut c_void);
    std::ptr::write_unaligned(pp_clock, st.clock as *mut c_void);
    S_OK
}

unsafe extern "win64" fn evr_sink_shutdown(this: usize) -> HRESULT {
    let Some(obj) = evr_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    evr_do_shutdown(obj)
}

fn evr_sink_vtable() -> &'static [usize; 12] {
    static VTBL: OnceLock<[usize; 12]> = OnceLock::new();
    VTBL.get_or_init(|| {
        register_vtable([
            evr_sink_qi as *const () as usize,
            evr_sink_add_ref as *const () as usize,
            evr_sink_release as *const () as usize,
            evr_sink_get_characteristics as *const () as usize,
            evr_sink_add_stream_sink as *const () as usize,
            evr_sink_remove_stream_sink as *const () as usize,
            evr_sink_get_stream_sink_count as *const () as usize,
            evr_sink_get_stream_sink_by_index as *const () as usize,
            evr_sink_get_stream_sink_by_id as *const () as usize,
            evr_sink_set_presentation_clock as *const () as usize,
            evr_sink_get_presentation_clock as *const () as usize,
            evr_sink_shutdown as *const () as usize,
        ])
    })
}

// Secondary IMFVideoRenderer (slots 0..4)
unsafe extern "win64" fn evr_vr_qi(
    this: usize,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let Some(obj) = evr_from_offset(this, EVR_OFF_VR) else {
        write_null_out(ppv);
        return E_INVALIDARG;
    };
    evr_qi_inner(obj, riid, ppv)
}

unsafe extern "win64" fn evr_vr_add_ref(this: usize) -> u32 {
    let Some(obj) = evr_from_offset(this, EVR_OFF_VR) else {
        return 0;
    };
    obj.refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn evr_vr_release(this: usize) -> u32 {
    if this < EVR_OFF_VR {
        return 0;
    }
    evr_release_inner((this - EVR_OFF_VR) as *mut EvrVideoRendererObj)
}

unsafe extern "win64" fn evr_vr_initialize_renderer(
    this: usize,
    p_video_mixer: *mut c_void,
    p_video_presenter: *mut c_void,
) -> HRESULT {
    let Some(obj) = evr_from_offset(this, EVR_OFF_VR) else {
        return E_INVALIDARG;
    };
    if obj.shared.state.lock().unwrap_or_else(|e| e.into_inner()).shutdown {
        return MF_E_SHUTDOWN;
    }

    let new_mixer: *mut c_void;
    let new_presenter: *mut c_void;
    if p_video_mixer.is_null() || p_video_presenter.is_null() {
        let mut def_m: *mut c_void = std::ptr::null_mut();
        let mut def_p: *mut c_void = std::ptr::null_mut();
        let hr = MFCreateVideoMixerAndPresenter(
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &IID_IMFTransform,
            &mut def_m,
            &IID_IMFVideoPresenter,
            &mut def_p,
        );
        if hr < 0 {
            return hr;
        }
        if p_video_mixer.is_null() {
            new_mixer = def_m;
        } else {
            com_call_release(def_m);
            com_call_add_ref(p_video_mixer);
            new_mixer = p_video_mixer;
        }
        if p_video_presenter.is_null() {
            new_presenter = def_p;
        } else {
            com_call_release(def_p);
            com_call_add_ref(p_video_presenter);
            new_presenter = p_video_presenter;
        }
    } else {
        com_call_add_ref(p_video_mixer);
        com_call_add_ref(p_video_presenter);
        new_mixer = p_video_mixer;
        new_presenter = p_video_presenter;
    }

    let (old_m, old_p, hwnd) = {
        let mut st = obj.shared.state.lock().unwrap_or_else(|e| e.into_inner());
        let om = std::mem::replace(&mut st.mixer, new_mixer as usize);
        let op = std::mem::replace(&mut st.presenter, new_presenter as usize);
        (om, op, st.video_window)
    };
    evr_release_component_services(old_m as *mut c_void, old_p as *mut c_void);
    if old_m != 0 {
        com_call_release(old_m as *mut c_void);
    }
    if old_p != 0 {
        com_call_release(old_p as *mut c_void);
    }
    if hwnd != 0 && !new_presenter.is_null() {
        let mut vdc: *mut c_void = std::ptr::null_mut();
        if com_call_qi(new_presenter, &IID_IMFVideoDisplayControl, &mut vdc) >= 0 && !vdc.is_null() {
            // IMFVideoDisplayControl::SetVideoWindow = slot 9
            let _ = com_call_slot(vdc, 9, hwnd as u64, 0, 0);
            com_call_release(vdc);
        }
    }
    evr_init_component_services(obj);
    S_OK
}

fn evr_vr_vtable() -> &'static [usize; 4] {
    static VTBL: OnceLock<[usize; 4]> = OnceLock::new();
    VTBL.get_or_init(|| {
        register_vtable([
            evr_vr_qi as *const () as usize,
            evr_vr_add_ref as *const () as usize,
            evr_vr_release as *const () as usize,
            evr_vr_initialize_renderer as *const () as usize,
        ])
    })
}

// Secondary IMFClockStateSink (slots 0..8)
unsafe extern "win64" fn evr_cs_qi(
    this: usize,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let Some(obj) = evr_from_offset(this, EVR_OFF_CLOCK) else {
        write_null_out(ppv);
        return E_INVALIDARG;
    };
    evr_qi_inner(obj, riid, ppv)
}

unsafe extern "win64" fn evr_cs_add_ref(this: usize) -> u32 {
    let Some(obj) = evr_from_offset(this, EVR_OFF_CLOCK) else {
        return 0;
    };
    obj.refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn evr_cs_release(this: usize) -> u32 {
    if this < EVR_OFF_CLOCK {
        return 0;
    }
    evr_release_inner((this - EVR_OFF_CLOCK) as *mut EvrVideoRendererObj)
}

unsafe fn evr_clock_transition(
    obj: &EvrVideoRendererObj,
    new_state: u32,
    met: u32,
    request_sample: bool,
    presenter_slot: usize,
    arg0: i64,
    arg1: i64,
) -> HRESULT {
    let (presenter, eq) = {
        let mut st = obj.shared.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.shutdown {
            return MF_E_SHUTDOWN;
        }
        st.clock_state = new_state;
        if st.presenter != 0 {
            com_call_add_ref(st.presenter as *mut c_void);
        }
        if st.event_queue != 0 {
            com_call_add_ref(st.event_queue as *mut c_void);
        }
        (st.presenter as *mut c_void, st.event_queue)
    };
    if !presenter.is_null() {
        let _ = com_call_slot(presenter, presenter_slot, arg0 as u64, arg1 as u64, 0);
        com_call_release(presenter);
    }
    if eq != 0 {
        let _ = emit_stream_event(eq, met, S_OK, std::ptr::null());
        if request_sample {
            let _ = emit_stream_event(eq, ME_STREAM_SINK_REQUEST_SAMPLE, S_OK, std::ptr::null());
        }
        com_call_release(eq as *mut c_void);
    }
    S_OK
}

unsafe extern "win64" fn evr_cs_on_clock_start(this: usize, sys: i64, off: i64) -> HRESULT {
    let Some(obj) = evr_from_offset(this, EVR_OFF_CLOCK) else {
        return E_INVALIDARG;
    };
    evr_clock_transition(
        obj,
        MFCLOCK_STATE_RUNNING,
        ME_STREAM_SINK_STARTED,
        true,
        3,
        sys,
        off,
    )
}

unsafe extern "win64" fn evr_cs_on_clock_stop(this: usize, sys: i64) -> HRESULT {
    let Some(obj) = evr_from_offset(this, EVR_OFF_CLOCK) else {
        return E_INVALIDARG;
    };
    evr_clock_transition(
        obj,
        MFCLOCK_STATE_STOPPED,
        ME_STREAM_SINK_STOPPED,
        false,
        4,
        sys,
        0,
    )
}

unsafe extern "win64" fn evr_cs_on_clock_pause(this: usize, sys: i64) -> HRESULT {
    let Some(obj) = evr_from_offset(this, EVR_OFF_CLOCK) else {
        return E_INVALIDARG;
    };
    evr_clock_transition(
        obj,
        MFCLOCK_STATE_PAUSED,
        ME_STREAM_SINK_PAUSED,
        false,
        5,
        sys,
        0,
    )
}

unsafe extern "win64" fn evr_cs_on_clock_restart(this: usize, sys: i64) -> HRESULT {
    let Some(obj) = evr_from_offset(this, EVR_OFF_CLOCK) else {
        return E_INVALIDARG;
    };
    evr_clock_transition(
        obj,
        MFCLOCK_STATE_RUNNING,
        ME_STREAM_SINK_STARTED,
        true,
        6,
        sys,
        0,
    )
}

pub(super) unsafe extern "win64" fn evr_cs_on_clock_set_rate(
    this: usize,
    _sys: i64,
    _rate: f32,
) -> HRESULT {
    let Some(obj) = evr_from_offset(this, EVR_OFF_CLOCK) else {
        return E_INVALIDARG;
    };
    if obj.shared.state.lock().unwrap_or_else(|e| e.into_inner()).shutdown {
        return MF_E_SHUTDOWN;
    }
    S_OK
}
crate::win64_bridge!(fn evr_cs_on_clock_set_rate(usize, i64, f32) -> HRESULT);

fn evr_clock_sink_vtable() -> &'static [usize; 8] {
    static VTBL: OnceLock<[usize; 8]> = OnceLock::new();
    VTBL.get_or_init(|| {
        register_vtable([
            evr_cs_qi as *const () as usize,
            evr_cs_add_ref as *const () as usize,
            evr_cs_release as *const () as usize,
            evr_cs_on_clock_start as *const () as usize,
            evr_cs_on_clock_stop as *const () as usize,
            evr_cs_on_clock_pause as *const () as usize,
            evr_cs_on_clock_restart as *const () as usize,
            crate::bridge_entry!(evr_cs_on_clock_set_rate) as usize,
        ])
    })
}

// Secondary IMFGetService (slots 0..4)
unsafe extern "win64" fn evr_svc_qi(
    this: usize,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let Some(obj) = evr_from_offset(this, EVR_OFF_GET_SVC) else {
        write_null_out(ppv);
        return E_INVALIDARG;
    };
    evr_qi_inner(obj, riid, ppv)
}

unsafe extern "win64" fn evr_svc_add_ref(this: usize) -> u32 {
    let Some(obj) = evr_from_offset(this, EVR_OFF_GET_SVC) else {
        return 0;
    };
    obj.refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn evr_svc_release(this: usize) -> u32 {
    if this < EVR_OFF_GET_SVC {
        return 0;
    }
    evr_release_inner((this - EVR_OFF_GET_SVC) as *mut EvrVideoRendererObj)
}

unsafe extern "win64" fn evr_svc_get_service(
    this: usize,
    guid_service: *const Guid,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let Some(obj) = evr_from_offset(this, EVR_OFF_GET_SVC) else {
        write_null_out(ppv);
        return E_INVALIDARG;
    };
    evr_shared_get_service(&obj.shared, guid_service, riid, ppv)
}

fn evr_get_service_vtable() -> &'static [usize; 4] {
    static VTBL: OnceLock<[usize; 4]> = OnceLock::new();
    VTBL.get_or_init(|| {
        register_vtable([
            evr_svc_qi as *const () as usize,
            evr_svc_add_ref as *const () as usize,
            evr_svc_release as *const () as usize,
            evr_svc_get_service as *const () as usize,
        ])
    })
}

// Secondary IMFTopologyServiceLookup (slots 0..4)
unsafe extern "win64" fn evr_lookup_qi(
    this: usize,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let Some(obj) = evr_from_offset(this, EVR_OFF_LOOKUP) else {
        write_null_out(ppv);
        return E_INVALIDARG;
    };
    evr_qi_inner(obj, riid, ppv)
}

unsafe extern "win64" fn evr_lookup_add_ref(this: usize) -> u32 {
    let Some(obj) = evr_from_offset(this, EVR_OFF_LOOKUP) else {
        return 0;
    };
    obj.refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn evr_lookup_release(this: usize) -> u32 {
    if this < EVR_OFF_LOOKUP {
        return 0;
    }
    evr_release_inner((this - EVR_OFF_LOOKUP) as *mut EvrVideoRendererObj)
}

unsafe extern "win64" fn evr_lookup_service(
    this: usize,
    _lookup_type: u32,
    _index: u32,
    guid_service: *const Guid,
    riid: *const Guid,
    ppv_objects: *mut *mut c_void,
    pn_objects: *mut u32,
) -> HRESULT {
    if ppv_objects.is_null() || pn_objects.is_null() {
        return E_POINTER;
    }
    let count = std::ptr::read_unaligned(pn_objects);
    if count == 0 {
        return E_INVALIDARG;
    }
    write_null_out(ppv_objects);
    let Some(obj) = evr_from_offset(this, EVR_OFF_LOOKUP) else {
        return E_INVALIDARG;
    };
    let (Some(svc), Some(iid)) = (read_guid(guid_service), read_guid(riid)) else {
        return E_POINTER;
    };

    if svc == MR_VIDEO_RENDER_SERVICE && iid == IID_IMFClock {
        let clock = {
            let st = obj.shared.state.lock().unwrap_or_else(|e| e.into_inner());
            if st.clock != 0 {
                com_call_add_ref(st.clock as *mut c_void);
                st.clock as *mut c_void
            } else {
                std::ptr::null_mut()
            }
        };
        if clock.is_null() {
            return E_NOINTERFACE;
        }
        let hr = com_call_qi(clock, &iid, ppv_objects);
        com_call_release(clock);
        if hr >= 0 {
            std::ptr::write_unaligned(pn_objects, 1);
        }
        return hr;
    }

    let hr = evr_shared_get_service(&obj.shared, &svc, &iid, ppv_objects);
    if hr >= 0 {
        std::ptr::write_unaligned(pn_objects, 1);
    }
    hr
}

fn evr_lookup_vtable() -> &'static [usize; 4] {
    static VTBL: OnceLock<[usize; 4]> = OnceLock::new();
    VTBL.get_or_init(|| {
        register_vtable([
            evr_lookup_qi as *const () as usize,
            evr_lookup_add_ref as *const () as usize,
            evr_lookup_release as *const () as usize,
            evr_lookup_service as *const () as usize,
        ])
    })
}

// Secondary IMFShutdown (slots 0..5)
unsafe extern "win64" fn evr_sd_qi(
    this: usize,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let Some(obj) = evr_from_offset(this, EVR_OFF_SHUTDOWN) else {
        write_null_out(ppv);
        return E_INVALIDARG;
    };
    evr_qi_inner(obj, riid, ppv)
}

unsafe extern "win64" fn evr_sd_add_ref(this: usize) -> u32 {
    let Some(obj) = evr_from_offset(this, EVR_OFF_SHUTDOWN) else {
        return 0;
    };
    obj.refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn evr_sd_release(this: usize) -> u32 {
    if this < EVR_OFF_SHUTDOWN {
        return 0;
    }
    evr_release_inner((this - EVR_OFF_SHUTDOWN) as *mut EvrVideoRendererObj)
}

unsafe extern "win64" fn evr_sd_shutdown(this: usize) -> HRESULT {
    let Some(obj) = evr_from_offset(this, EVR_OFF_SHUTDOWN) else {
        return E_INVALIDARG;
    };
    evr_do_shutdown(obj)
}

unsafe extern "win64" fn evr_sd_get_status(this: usize, p_status: *mut u32) -> HRESULT {
    if p_status.is_null() {
        return E_POINTER;
    }
    let Some(obj) = evr_from_offset(this, EVR_OFF_SHUTDOWN) else {
        return E_INVALIDARG;
    };
    let st = obj.shared.state.lock().unwrap_or_else(|e| e.into_inner());
    if !st.shutdown {
        return MF_E_INVALIDREQUEST;
    }
    std::ptr::write_unaligned(p_status, MF_SHUTDOWN_COMPLETED);
    let _ = MF_SHUTDOWN_INITIATED;
    S_OK
}

fn evr_shutdown_vtable() -> &'static [usize; 5] {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    VTBL.get_or_init(|| {
        register_vtable([
            evr_sd_qi as *const () as usize,
            evr_sd_add_ref as *const () as usize,
            evr_sd_release as *const () as usize,
            evr_sd_shutdown as *const () as usize,
            evr_sd_get_status as *const () as usize,
        ])
    })
}

// ============================================================================
// Factory Entry Points (MFCreateVideoRenderer & MFCreateVideoRendererActivate)
// ============================================================================

pub(super) unsafe fn create_video_renderer_with_hwnd(
    hwnd_video: usize,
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

    let mut eq: *mut c_void = std::ptr::null_mut();
    let hr = MFCreateEventQueue(&mut eq);
    if hr < 0 {
        return hr;
    }

    let mut mixer: *mut c_void = std::ptr::null_mut();
    let mut presenter: *mut c_void = std::ptr::null_mut();
    let hr = MFCreateVideoMixerAndPresenter(
        std::ptr::null_mut(),
        std::ptr::null_mut(),
        &IID_IMFTransform,
        &mut mixer,
        &IID_IMFVideoPresenter,
        &mut presenter,
    );
    if hr < 0 {
        com_call_release(eq);
        return hr;
    }

    if hwnd_video != 0 {
        let mut vdc: *mut c_void = std::ptr::null_mut();
        if com_call_qi(presenter, &IID_IMFVideoDisplayControl, &mut vdc) >= 0 && !vdc.is_null() {
            let _ = com_call_slot(vdc, 9, hwnd_video as u64, 0, 0);
            com_call_release(vdc);
        }
    }

    let shared = Arc::new(EvrShared {
        state: Mutex::new(EvrSinkState {
            shutdown: false,
            clock_state: MFCLOCK_STATE_STOPPED,
            clock: 0,
            mixer: mixer as usize,
            presenter: presenter as usize,
            current_type: 0,
            event_queue: eq as usize,
            parent_sink: 0,
            stream_sink: 0,
            video_window: hwnd_video,
            pending_markers: VecDeque::new(),
            in_flight_samples: 0,
        }),
    });

    let raw = Box::into_raw(Box::new(EvrVideoRendererObj {
        vtbl_sink: evr_sink_vtable().as_ptr(),
        vtbl_video_renderer: evr_vr_vtable().as_ptr(),
        vtbl_clock_sink: evr_clock_sink_vtable().as_ptr(),
        vtbl_get_service: evr_get_service_vtable().as_ptr(),
        vtbl_service_lookup: evr_lookup_vtable().as_ptr(),
        vtbl_shutdown: evr_shutdown_vtable().as_ptr(),
        refs: AtomicU32::new(1),
        shared: Arc::clone(&shared),
    }));
    shared
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .parent_sink = raw as usize;

    evr_init_component_services(&*raw);

    let qhr = com_call_qi(raw as *mut c_void, &iid, ppv);
    com_call_release(raw as *mut c_void);
    qhr
}

pub(super) unsafe fn create_video_renderer(riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    create_video_renderer_with_hwnd(0, riid, ppv)
}

pub(super) unsafe fn create_video_renderer_activate(
    hwnd_video: usize,
    pp_activate: *mut *mut c_void,
) -> HRESULT {
    if pp_activate.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_activate);

    let act = create_activate_with_attrs_factory(Arc::new(move |attrs_obj, riid, ppv| {
        let mut vr_unk: *mut c_void = std::ptr::null_mut();
        let hr = create_video_renderer_with_hwnd(hwnd_video, &IID_IMFVideoRenderer, &mut vr_unk);
        if hr < 0 || vr_unk.is_null() {
            return hr;
        }
        // Honor optional custom mixer/presenter activate attributes if configured.
        if !attrs_obj.is_null() {
            let mut custom_mixer: *mut c_void = std::ptr::null_mut();
            let mut custom_pres: *mut c_void = std::ptr::null_mut();
            let mut act_m: *mut c_void = std::ptr::null_mut();
            if com_call_slot(
                attrs_obj,
                17,
                (&MF_ACTIVATE_CUSTOM_VIDEO_MIXER_ACTIVATE as *const Guid) as u64,
                (&crate::misc::mfplat::IID_IMFActivate as *const Guid) as u64,
                (&mut act_m as *mut *mut c_void) as u64,
            ) >= 0
                && !act_m.is_null()
            {
                let _ = com_call_slot(
                    act_m,
                    33,
                    (&IID_IMFTransform as *const Guid) as u64,
                    (&mut custom_mixer as *mut *mut c_void) as u64,
                    0,
                );
                com_call_release(act_m);
            }
            let mut act_p: *mut c_void = std::ptr::null_mut();
            if com_call_slot(
                attrs_obj,
                17,
                (&MF_ACTIVATE_CUSTOM_VIDEO_PRESENTER_ACTIVATE as *const Guid) as u64,
                (&crate::misc::mfplat::IID_IMFActivate as *const Guid) as u64,
                (&mut act_p as *mut *mut c_void) as u64,
            ) >= 0
                && !act_p.is_null()
            {
                let _ = com_call_slot(
                    act_p,
                    33,
                    (&IID_IMFVideoPresenter as *const Guid) as u64,
                    (&mut custom_pres as *mut *mut c_void) as u64,
                    0,
                );
                com_call_release(act_p);
            }
            if !custom_mixer.is_null() || !custom_pres.is_null() {
                // IMFVideoRenderer::InitializeRenderer = slot 3
                let _ = com_call_slot(
                    vr_unk,
                    3,
                    custom_mixer as usize as u64,
                    custom_pres as usize as u64,
                    0,
                );
                if !custom_mixer.is_null() {
                    com_call_release(custom_mixer);
                }
                if !custom_pres.is_null() {
                    com_call_release(custom_pres);
                }
            }
        }
        let qhr = com_call_qi(vr_unk, riid, ppv);
        com_call_release(vr_unk);
        qhr
    }));
    std::ptr::write_unaligned(pp_activate, act);
    S_OK
}
