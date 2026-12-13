// Ported from Wine 11.23 dlls/mfsrcsnk/ (LGPL-2.1-or-later)
//! `mfsrcsnk.dll`: Media Foundation WAVE Media Sink (`MFCreateWAVEMediaSink`), AVI/WAV/MP3
//! Byte Stream Handlers, and forwarding entry points for ASF/MP3/MPEG-4 media sinks.

mod avi;
mod wave;
pub(crate) use avi::open_avi_stream;

use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use crate::com::{
    com_call_add_ref, com_call_qi, com_call_release, com_call_slot, com_call_slot_raw, guid,
    read_guid, register_vtable, write_guid, write_null_out, Guid, IID_IClassFactory, IID_IUnknown,
};
use crate::misc::mf::{
    IID_IMFClockStateSink, IID_IMFMediaSink, IID_IMFStreamSink, MEDIASINK_FIXED_STREAMS,
    MEDIASINK_RATELESS, ME_STREAM_SINK_PAUSED, ME_STREAM_SINK_STARTED, ME_STREAM_SINK_STOPPED,
};
use crate::misc::mfasfsrcsnk::{
    self, CLSID_AsfByteStreamPlugin, IID_IMFFinalizableMediaSink,
};
use crate::misc::mferror::{
    MF_E_INVALIDINDEX, MF_E_INVALIDSTREAMNUMBER, MF_E_NO_CLOCK, MF_E_SHUTDOWN,
    MF_E_STREAMSINKS_FIXED, MF_E_STREAMSINK_REMOVED,
};
use crate::misc::mfmp4srcsnk::{
    self, CLSID_MF3GPSinkClassFactory, CLSID_MFFMPEG4SinkClassFactory, CLSID_MFMP3SinkClassFactory,
    CLSID_MFMPEG4SinkClassFactory, CLSID_MPEG4ByteStreamHandlerPlugin, IID_IMFSinkClassFactory,
};
use crate::misc::mfplat::format_helpers::MF_MEDIA_TYPE_AUDIO;
use crate::misc::mfplat::sink_io;
use crate::misc::mfplat::{
    IID_IMFMediaEventGenerator, IID_IMFMediaTypeHandler, MFCreateEventQueue,
    MFCreateMediaType, MFCreateWaveFormatExFromMFMediaType,
};
use crate::misc::ole32::CoTaskMemFree;
use crate::types::{
    BOOL, E_FAIL, E_INVALIDARG, E_NOINTERFACE, E_OUTOFMEMORY, E_POINTER, HRESULT,
    S_FALSE, S_OK,
};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

pub const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110u32 as HRESULT;
pub const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as HRESULT;

// ============================================================================
// CLSIDs (mfsrcsnk.idl / wine/mfinternal.idl)
// ============================================================================

pub const CLSID_AVIByteStreamPlugin: Guid = guid("7afa253e-f823-42f6-a5d9-714bde467412");
pub const CLSID_WAVByteStreamPlugin: Guid = guid("42c9b9f5-16fc-47ef-af22-da05f7c842e3");
pub const CLSID_MP3ByteStreamPlugin: Guid = guid("a82e50ba-8e92-41eb-9df2-433f50ec2993");
pub const CLSID_MFWAVESinkClassFactory: Guid = guid("36f99745-23c9-4c9c-8dd5-cc31ce964390");

const MFBYTESTREAM_IS_WRITABLE: u32 = 0x0000_0002;
const GUID_NULL: Guid = Guid::ZERO;

const SINK_SHUT_DOWN: u32 = 0x1;
const SINK_CLOCK_STARTED: u32 = 0x2;

static SERVER_LOCKS: AtomicU64 = AtomicU64::new(0);

// ============================================================================
// Lock-Safe Owned COM Pointer Wrapper & ByteStream Helpers
// ============================================================================

struct OwnedCom(usize);

impl OwnedCom {
    unsafe fn from_raw(ptr: *mut c_void) -> Option<Arc<Self>> {
        if ptr.is_null() {
            None
        } else {
            Some(Arc::new(Self(ptr as usize)))
        }
    }

    unsafe fn retain(ptr: *mut c_void) -> Option<Arc<Self>> {
        if ptr.is_null() {
            None
        } else {
            com_call_add_ref(ptr);
            Some(Arc::new(Self(ptr as usize)))
        }
    }

    fn as_ptr(&self) -> *mut c_void {
        self.0 as *mut c_void
    }

    unsafe fn clone_raw(&self) -> *mut c_void {
        let p = self.as_ptr();
        com_call_add_ref(p);
        p
    }
}

impl Drop for OwnedCom {
    fn drop(&mut self) {
        if self.0 != 0 {
            unsafe { com_call_release(self.0 as *mut c_void) };
        }
    }
}

// ============================================================================
// WAVE Media Sink (Ported from Wine 11.23 dlls/mfsrcsnk/wave.c)
// ============================================================================

struct WaveSinkState {
    flags: u32,
    event_queue: Arc<OwnedCom>,
    stream_event_queue: Arc<OwnedCom>,
    clock: sink_io::ClockSlot,
    media_type: Arc<OwnedCom>,
    format: Arc<wave::Format>,
    bytestream: Arc<OwnedCom>,
    writer: Option<wave::Writer>,
}

#[repr(C)]
struct WaveSinkObj {
    vtbl_sink: *const usize,         // offset 0: IMFFinalizableMediaSink / IMFMediaSink
    vtbl_events: *const usize,       // offset 8: IMFMediaEventGenerator
    vtbl_clock_sink: *const usize,   // offset 16: IMFClockStateSink
    vtbl_type_handler: *const usize, // offset 24: IMFMediaTypeHandler
    vtbl_stream_sink: *const usize,  // offset 32: IMFStreamSink
    refs: AtomicU32,
    state: Mutex<WaveSinkState>,
}

const WAVE_OFF_EVENTS: usize = std::mem::offset_of!(WaveSinkObj, vtbl_events);
const WAVE_OFF_CLOCK: usize = std::mem::offset_of!(WaveSinkObj, vtbl_clock_sink);
const WAVE_OFF_TH: usize = std::mem::offset_of!(WaveSinkObj, vtbl_type_handler);
const WAVE_OFF_STREAM: usize = std::mem::offset_of!(WaveSinkObj, vtbl_stream_sink);

#[inline]
unsafe fn wave_from_offset<'a>(this: usize, off: usize) -> Option<&'a WaveSinkObj> {
    if this < off {
        return None;
    }
    let base = this - off;
    if base == 0 {
        None
    } else {
        Some(&*(base as *const WaveSinkObj))
    }
}

unsafe extern "win64" fn wave_sink_qi_common(
    base: usize,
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
    let Some(obj) = wave_from_offset(base, 0) else {
        return E_INVALIDARG;
    };
    let ptr = if iid == IID_IUnknown
        || iid == IID_IMFMediaSink
        || iid == IID_IMFFinalizableMediaSink
    {
        base
    } else if iid == IID_IMFMediaEventGenerator {
        base + WAVE_OFF_EVENTS
    } else if iid == IID_IMFClockStateSink {
        base + WAVE_OFF_CLOCK
    } else {
        return E_NOINTERFACE;
    };
    obj.refs.fetch_add(1, Ordering::AcqRel);
    std::ptr::write_unaligned(ppv, ptr as *mut c_void);
    S_OK
}

unsafe extern "win64" fn wave_stream_qi_common(
    base: usize,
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
    let Some(obj) = wave_from_offset(base, 0) else {
        return E_INVALIDARG;
    };
    let ptr = if iid == IID_IUnknown
        || iid == IID_IMFStreamSink
        || iid == IID_IMFMediaEventGenerator
    {
        base + WAVE_OFF_STREAM
    } else if iid == IID_IMFMediaTypeHandler {
        base + WAVE_OFF_TH
    } else {
        return E_NOINTERFACE;
    };
    obj.refs.fetch_add(1, Ordering::AcqRel);
    std::ptr::write_unaligned(ppv, ptr as *mut c_void);
    S_OK
}

unsafe extern "win64" fn wave_add_ref_base(base: usize) -> u32 {
    wave_from_offset(base, 0).map_or(0, |o| o.refs.fetch_add(1, Ordering::AcqRel) + 1)
}

unsafe extern "win64" fn wave_release_base(base: usize) -> u32 {
    let Some(obj) = wave_from_offset(base, 0) else {
        return 0;
    };
    let prev = obj.refs.fetch_sub(1, Ordering::AcqRel);
    if prev == 1 {
        let _ = Box::from_raw(base as *mut WaveSinkObj);
        0
    } else {
        prev - 1
    }
}

// --- IMFFinalizableMediaSink / IMFMediaSink (14 slots) ---

unsafe extern "win64" fn wave_sink_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    wave_sink_qi_common(this, riid, ppv)
}
unsafe extern "win64" fn wave_sink_add_ref(this: usize) -> u32 {
    wave_add_ref_base(this)
}
unsafe extern "win64" fn wave_sink_release(this: usize) -> u32 {
    wave_release_base(this)
}
unsafe extern "win64" fn wave_sink_get_characteristics(this: usize, pdw: *mut u32) -> HRESULT {
    if pdw.is_null() {
        return E_POINTER;
    }
    let Some(obj) = wave_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    if (obj.state.lock().unwrap_or_else(|e| e.into_inner()).flags & SINK_SHUT_DOWN) != 0 {
        return MF_E_SHUTDOWN;
    }
    std::ptr::write_unaligned(pdw, MEDIASINK_FIXED_STREAMS | MEDIASINK_RATELESS);
    S_OK
}
unsafe extern "win64" fn wave_sink_add_stream_sink(
    this: usize,
    _id: u32,
    _mt: *mut c_void,
    pp_ss: *mut *mut c_void,
) -> HRESULT {
    if !pp_ss.is_null() {
        write_null_out(pp_ss);
    }
    let Some(obj) = wave_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    if (obj.state.lock().unwrap_or_else(|e| e.into_inner()).flags & SINK_SHUT_DOWN) != 0 {
        MF_E_SHUTDOWN
    } else {
        MF_E_STREAMSINKS_FIXED
    }
}
unsafe extern "win64" fn wave_sink_remove_stream_sink(this: usize, _id: u32) -> HRESULT {
    let Some(obj) = wave_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    if (obj.state.lock().unwrap_or_else(|e| e.into_inner()).flags & SINK_SHUT_DOWN) != 0 {
        MF_E_SHUTDOWN
    } else {
        MF_E_STREAMSINKS_FIXED
    }
}
unsafe extern "win64" fn wave_sink_get_stream_sink_count(this: usize, pc: *mut u32) -> HRESULT {
    if pc.is_null() {
        return E_POINTER;
    }
    let Some(obj) = wave_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    if (obj.state.lock().unwrap_or_else(|e| e.into_inner()).flags & SINK_SHUT_DOWN) != 0 {
        return MF_E_SHUTDOWN;
    }
    std::ptr::write_unaligned(pc, 1);
    S_OK
}
unsafe extern "win64" fn wave_sink_get_stream_sink_by_index(
    this: usize,
    index: u32,
    pp_stream: *mut *mut c_void,
) -> HRESULT {
    if pp_stream.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_stream);
    let Some(obj) = wave_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    if (obj.state.lock().unwrap_or_else(|e| e.into_inner()).flags & SINK_SHUT_DOWN) != 0 {
        return MF_E_SHUTDOWN;
    }
    if index != 0 {
        return MF_E_INVALIDINDEX;
    }
    obj.refs.fetch_add(1, Ordering::AcqRel);
    std::ptr::write_unaligned(pp_stream, (this + WAVE_OFF_STREAM) as *mut c_void);
    S_OK
}
unsafe extern "win64" fn wave_sink_get_stream_sink_by_id(
    this: usize,
    stream_sink_id: u32,
    pp_stream: *mut *mut c_void,
) -> HRESULT {
    if pp_stream.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_stream);
    let Some(obj) = wave_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    if (obj.state.lock().unwrap_or_else(|e| e.into_inner()).flags & SINK_SHUT_DOWN) != 0 {
        return MF_E_SHUTDOWN;
    }
    if stream_sink_id != 1 {
        return MF_E_INVALIDSTREAMNUMBER;
    }
    obj.refs.fetch_add(1, Ordering::AcqRel);
    std::ptr::write_unaligned(pp_stream, (this + WAVE_OFF_STREAM) as *mut c_void);
    S_OK
}
unsafe extern "win64" fn wave_sink_set_presentation_clock(
    this: usize,
    p_clock: *mut c_void,
) -> HRESULT {
    let Some(obj) = wave_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    sink_io::replace_clock(&obj.state, this + WAVE_OFF_CLOCK, p_clock, |st| {
        (st.flags & SINK_SHUT_DOWN == 0).then_some(&mut st.clock)
    })
}

unsafe extern "win64" fn wave_sink_get_presentation_clock(
    this: usize,
    pp_clock: *mut *mut c_void,
) -> HRESULT {
    if pp_clock.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_clock);
    let Some(obj) = wave_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let clk = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if (st.flags & SINK_SHUT_DOWN) != 0 {
            return MF_E_SHUTDOWN;
        }
        st.clock.current.clone()
    };
    let Some(clk) = clk else {
        return MF_E_NO_CLOCK;
    };
    com_call_add_ref(clk.as_ptr());
    std::ptr::write_unaligned(pp_clock, clk.as_ptr());
    S_OK
}
unsafe extern "win64" fn wave_sink_shutdown(this: usize) -> HRESULT {
    let Some(obj) = wave_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let (eq, seq, old_clk) = {
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if (st.flags & SINK_SHUT_DOWN) != 0 {
            return MF_E_SHUTDOWN;
        }
        if st.clock.changing || st.writer.is_none() {
            return crate::misc::mferror::MF_E_NOTACCEPTING;
        }
        st.flags |= SINK_SHUT_DOWN;
        (
            Arc::clone(&st.event_queue),
            Arc::clone(&st.stream_event_queue),
            st.clock.current.take(),
        )
    };
    let _ = com_call_slot(eq.as_ptr(), 9, 0, 0, 0);
    let _ = com_call_slot(seq.as_ptr(), 9, 0, 0, 0);
    if let Some(clk) = old_clk {
        let _ = com_call_slot(clk.as_ptr(), 12, (this + WAVE_OFF_CLOCK) as u64, 0, 0);
    }
    S_OK
}

unsafe extern "win64" fn wave_sink_begin_finalize(
    this: usize,
    p_callback: *mut c_void,
    punk_state: *mut c_void,
) -> HRESULT {
    let Some(obj) = wave_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    sink_io::begin_finalize(this, p_callback, punk_state, || {
        wave::run(obj, wave::Operation::Finalize)
    }).map_or_else(|hr| hr, |_| S_OK)
}

unsafe extern "win64" fn wave_sink_end_finalize(this: usize, result: *mut c_void) -> HRESULT {
    sink_io::end_finalize(this, result)
}

fn wave_sink_vtable() -> &'static [usize; 14] {
    static VTBL: OnceLock<[usize; 14]> = OnceLock::new();
    VTBL.get_or_init(|| {
        register_vtable([
            wave_sink_qi as *const () as usize,
            wave_sink_add_ref as *const () as usize,
            wave_sink_release as *const () as usize,
            wave_sink_get_characteristics as *const () as usize,
            wave_sink_add_stream_sink as *const () as usize,
            wave_sink_remove_stream_sink as *const () as usize,
            wave_sink_get_stream_sink_count as *const () as usize,
            wave_sink_get_stream_sink_by_index as *const () as usize,
            wave_sink_get_stream_sink_by_id as *const () as usize,
            wave_sink_set_presentation_clock as *const () as usize,
            wave_sink_get_presentation_clock as *const () as usize,
            wave_sink_shutdown as *const () as usize,
            wave_sink_begin_finalize as *const () as usize,
            wave_sink_end_finalize as *const () as usize,
        ])
    })
}

// --- WAVE Sink IMFMediaEventGenerator (7 slots) ---

unsafe extern "win64" fn wave_ev_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if this < WAVE_OFF_EVENTS {
        return E_INVALIDARG;
    }
    wave_sink_qi_common(this - WAVE_OFF_EVENTS, riid, ppv)
}
unsafe extern "win64" fn wave_ev_add_ref(this: usize) -> u32 {
    if this < WAVE_OFF_EVENTS {
        return 0;
    }
    wave_add_ref_base(this - WAVE_OFF_EVENTS)
}
unsafe extern "win64" fn wave_ev_release(this: usize) -> u32 {
    if this < WAVE_OFF_EVENTS {
        return 0;
    }
    wave_release_base(this - WAVE_OFF_EVENTS)
}
unsafe extern "win64" fn wave_ev_get_event(this: usize, flags: u32, pp_ev: *mut *mut c_void) -> HRESULT {
    let Some(obj) = wave_from_offset(this, WAVE_OFF_EVENTS) else {
        return E_INVALIDARG;
    };
    let eq = Arc::clone(&obj.state.lock().unwrap_or_else(|e| e.into_inner()).event_queue);
    com_call_slot(eq.as_ptr(), 3, flags as u64, pp_ev as u64, 0)
}
unsafe extern "win64" fn wave_ev_begin_get_event(this: usize, cb: *mut c_void, state: *mut c_void) -> HRESULT {
    let Some(obj) = wave_from_offset(this, WAVE_OFF_EVENTS) else {
        return E_INVALIDARG;
    };
    let eq = Arc::clone(&obj.state.lock().unwrap_or_else(|e| e.into_inner()).event_queue);
    com_call_slot(eq.as_ptr(), 4, cb as u64, state as u64, 0)
}
unsafe extern "win64" fn wave_ev_end_get_event(this: usize, res: *mut c_void, pp_ev: *mut *mut c_void) -> HRESULT {
    let Some(obj) = wave_from_offset(this, WAVE_OFF_EVENTS) else {
        return E_INVALIDARG;
    };
    let eq = Arc::clone(&obj.state.lock().unwrap_or_else(|e| e.into_inner()).event_queue);
    com_call_slot(eq.as_ptr(), 5, res as u64, pp_ev as u64, 0)
}
unsafe extern "win64" fn wave_ev_queue_event(
    this: usize,
    met: u32,
    ext: *const Guid,
    hr_status: HRESULT,
    pv: *const u8,
) -> HRESULT {
    let Some(obj) = wave_from_offset(this, WAVE_OFF_EVENTS) else {
        return E_INVALIDARG;
    };
    let eq = Arc::clone(&obj.state.lock().unwrap_or_else(|e| e.into_inner()).event_queue);
    com_call_slot_raw(
        eq.as_ptr(),
        7,
        &[met as u64, ext as u64, hr_status as u32 as u64, pv as u64],
    )
    .map(|r| r as HRESULT)
    .unwrap_or(E_FAIL)
}

fn wave_events_vtable() -> &'static [usize; 7] {
    static VTBL: OnceLock<[usize; 7]> = OnceLock::new();
    VTBL.get_or_init(|| {
        register_vtable([
            wave_ev_qi as *const () as usize,
            wave_ev_add_ref as *const () as usize,
            wave_ev_release as *const () as usize,
            wave_ev_get_event as *const () as usize,
            wave_ev_begin_get_event as *const () as usize,
            wave_ev_end_get_event as *const () as usize,
            wave_ev_queue_event as *const () as usize,
        ])
    })
}

// --- WAVE Sink IMFClockStateSink (8 slots, slot 7 bridged for f32) ---

unsafe extern "win64" fn wave_clk_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if this < WAVE_OFF_CLOCK {
        return E_INVALIDARG;
    }
    wave_sink_qi_common(this - WAVE_OFF_CLOCK, riid, ppv)
}
unsafe extern "win64" fn wave_clk_add_ref(this: usize) -> u32 {
    if this < WAVE_OFF_CLOCK {
        return 0;
    }
    wave_add_ref_base(this - WAVE_OFF_CLOCK)
}
unsafe extern "win64" fn wave_clk_release(this: usize) -> u32 {
    if this < WAVE_OFF_CLOCK {
        return 0;
    }
    wave_release_base(this - WAVE_OFF_CLOCK)
}

unsafe fn wave_queue_stream_event(obj: &WaveSinkObj, met: u32) -> HRESULT {
    let seq = {
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.flags & SINK_SHUT_DOWN != 0 {
            return MF_E_SHUTDOWN;
        }
        match met {
            ME_STREAM_SINK_STARTED => st.flags |= SINK_CLOCK_STARTED,
            ME_STREAM_SINK_PAUSED | ME_STREAM_SINK_STOPPED => st.flags &= !SINK_CLOCK_STARTED,
            crate::misc::mf::ME_STREAM_SINK_REQUEST_SAMPLE if st.flags & SINK_CLOCK_STARTED == 0 => return S_OK,
            _ => (),
        }
        st.stream_event_queue.clone()
    };
    let send = |kind: u32| {
        com_call_slot_raw(seq.as_ptr(), 7,
            &[kind as u64, &GUID_NULL as *const Guid as u64, S_OK as u64, 0])
            .map(|r| r as HRESULT).unwrap_or(E_FAIL)
    };
    let hr = send(met);
    if hr >= 0 && met == ME_STREAM_SINK_STARTED {
        send(crate::misc::mf::ME_STREAM_SINK_REQUEST_SAMPLE)
    } else {
        hr
    }
}

unsafe extern "win64" fn wave_clk_on_start(this: usize, _systime: i64, _offset: i64) -> HRESULT {
    let Some(obj) = wave_from_offset(this, WAVE_OFF_CLOCK) else {
        return E_INVALIDARG;
    };
    wave_queue_stream_event(obj, ME_STREAM_SINK_STARTED)
}
unsafe extern "win64" fn wave_clk_on_stop(this: usize, _systime: i64) -> HRESULT {
    let Some(obj) = wave_from_offset(this, WAVE_OFF_CLOCK) else {
        return E_INVALIDARG;
    };
    wave_queue_stream_event(obj, ME_STREAM_SINK_STOPPED)
}
unsafe extern "win64" fn wave_clk_on_pause(this: usize, _systime: i64) -> HRESULT {
    let Some(obj) = wave_from_offset(this, WAVE_OFF_CLOCK) else {
        return E_INVALIDARG;
    };
    wave_queue_stream_event(obj, ME_STREAM_SINK_PAUSED)
}
unsafe extern "win64" fn wave_clk_on_restart(this: usize, _systime: i64) -> HRESULT {
    let Some(obj) = wave_from_offset(this, WAVE_OFF_CLOCK) else {
        return E_INVALIDARG;
    };
    wave_queue_stream_event(obj, ME_STREAM_SINK_STARTED)
}

unsafe extern "win64" fn wave_clk_on_set_rate(this: usize, _systime: i64, rate: f32) -> HRESULT {
    let Some(obj) = wave_from_offset(this, WAVE_OFF_CLOCK) else { return E_INVALIDARG };
    if !rate.is_finite() { return E_INVALIDARG; }
    // Rateless archives consume at the producer's speed. Rate changes
    // complete synchronously without rescaling already timestamped samples.
    wave_queue_stream_event(obj, sink_io::RATE_CHANGED)
}
crate::win64_bridge!(fn wave_clk_on_set_rate(usize, i64, f32) -> HRESULT);

fn wave_clock_vtable() -> &'static [usize; 8] {
    static VTBL: OnceLock<[usize; 8]> = OnceLock::new();
    VTBL.get_or_init(|| {
        register_vtable([
            wave_clk_qi as *const () as usize,
            wave_clk_add_ref as *const () as usize,
            wave_clk_release as *const () as usize,
            wave_clk_on_start as *const () as usize,
            wave_clk_on_stop as *const () as usize,
            wave_clk_on_pause as *const () as usize,
            wave_clk_on_restart as *const () as usize,
            crate::bridge_entry!(wave_clk_on_set_rate) as usize,
        ])
    })
}

// --- WAVE Sink IMFStreamSink (13 slots) ---

unsafe extern "win64" fn wave_ss_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if this < WAVE_OFF_STREAM {
        return E_INVALIDARG;
    }
    wave_stream_qi_common(this - WAVE_OFF_STREAM, riid, ppv)
}
unsafe extern "win64" fn wave_ss_add_ref(this: usize) -> u32 {
    if this < WAVE_OFF_STREAM {
        return 0;
    }
    wave_add_ref_base(this - WAVE_OFF_STREAM)
}
unsafe extern "win64" fn wave_ss_release(this: usize) -> u32 {
    if this < WAVE_OFF_STREAM {
        return 0;
    }
    wave_release_base(this - WAVE_OFF_STREAM)
}
unsafe extern "win64" fn wave_ss_get_event(this: usize, flags: u32, pp_ev: *mut *mut c_void) -> HRESULT {
    let Some(obj) = wave_from_offset(this, WAVE_OFF_STREAM) else {
        return E_INVALIDARG;
    };
    let seq = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if (st.flags & SINK_SHUT_DOWN) != 0 {
            return MF_E_STREAMSINK_REMOVED;
        }
        Arc::clone(&st.stream_event_queue)
    };
    com_call_slot(seq.as_ptr(), 3, flags as u64, pp_ev as u64, 0)
}
unsafe extern "win64" fn wave_ss_begin_get_event(this: usize, cb: *mut c_void, state: *mut c_void) -> HRESULT {
    let Some(obj) = wave_from_offset(this, WAVE_OFF_STREAM) else {
        return E_INVALIDARG;
    };
    let seq = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if (st.flags & SINK_SHUT_DOWN) != 0 {
            return MF_E_STREAMSINK_REMOVED;
        }
        Arc::clone(&st.stream_event_queue)
    };
    com_call_slot(seq.as_ptr(), 4, cb as u64, state as u64, 0)
}
unsafe extern "win64" fn wave_ss_end_get_event(this: usize, res: *mut c_void, pp_ev: *mut *mut c_void) -> HRESULT {
    let Some(obj) = wave_from_offset(this, WAVE_OFF_STREAM) else {
        return E_INVALIDARG;
    };
    let seq = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if (st.flags & SINK_SHUT_DOWN) != 0 {
            return MF_E_STREAMSINK_REMOVED;
        }
        Arc::clone(&st.stream_event_queue)
    };
    com_call_slot(seq.as_ptr(), 5, res as u64, pp_ev as u64, 0)
}
unsafe extern "win64" fn wave_ss_queue_event(
    this: usize,
    met: u32,
    ext: *const Guid,
    hr_status: HRESULT,
    pv: *const u8,
) -> HRESULT {
    let Some(obj) = wave_from_offset(this, WAVE_OFF_STREAM) else {
        return E_INVALIDARG;
    };
    let seq = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if (st.flags & SINK_SHUT_DOWN) != 0 {
            return MF_E_STREAMSINK_REMOVED;
        }
        Arc::clone(&st.stream_event_queue)
    };
    com_call_slot_raw(
        seq.as_ptr(),
        7,
        &[met as u64, ext as u64, hr_status as u32 as u64, pv as u64],
    )
    .map(|r| r as HRESULT)
    .unwrap_or(E_FAIL)
}
unsafe extern "win64" fn wave_ss_get_media_sink(this: usize, pp_sink: *mut *mut c_void) -> HRESULT {
    if pp_sink.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_sink);
    let Some(obj) = wave_from_offset(this, WAVE_OFF_STREAM) else {
        return E_INVALIDARG;
    };
    if (obj.state.lock().unwrap_or_else(|e| e.into_inner()).flags & SINK_SHUT_DOWN) != 0 {
        return MF_E_STREAMSINK_REMOVED;
    }
    obj.refs.fetch_add(1, Ordering::AcqRel);
    std::ptr::write_unaligned(pp_sink, (this - WAVE_OFF_STREAM) as *mut c_void);
    S_OK
}
unsafe extern "win64" fn wave_ss_get_identifier(this: usize, pdw: *mut u32) -> HRESULT {
    if pdw.is_null() {
        return E_POINTER;
    }
    let Some(obj) = wave_from_offset(this, WAVE_OFF_STREAM) else {
        return E_INVALIDARG;
    };
    if (obj.state.lock().unwrap_or_else(|e| e.into_inner()).flags & SINK_SHUT_DOWN) != 0 {
        return MF_E_STREAMSINK_REMOVED;
    }
    std::ptr::write_unaligned(pdw, 1);
    S_OK
}
unsafe extern "win64" fn wave_ss_get_media_type_handler(
    this: usize,
    pp_th: *mut *mut c_void,
) -> HRESULT {
    if pp_th.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_th);
    let Some(obj) = wave_from_offset(this, WAVE_OFF_STREAM) else {
        return E_INVALIDARG;
    };
    if (obj.state.lock().unwrap_or_else(|e| e.into_inner()).flags & SINK_SHUT_DOWN) != 0 {
        return MF_E_STREAMSINK_REMOVED;
    }
    obj.refs.fetch_add(1, Ordering::AcqRel);
    std::ptr::write_unaligned(pp_th, (this - WAVE_OFF_STREAM + WAVE_OFF_TH) as *mut c_void);
    S_OK
}
unsafe extern "win64" fn wave_ss_process_sample(this: usize, sample: *mut c_void) -> HRESULT {
    if sample.is_null() {
        return E_POINTER;
    }
    let Some(obj) = wave_from_offset(this, WAVE_OFF_STREAM) else {
        return E_INVALIDARG;
    };
    if let Err(hr) = wave::run(obj, wave::Operation::Sample(sample)) {
        return hr;
    }
    wave_queue_stream_event(obj, crate::misc::mf::ME_STREAM_SINK_REQUEST_SAMPLE)
}

unsafe extern "win64" fn wave_ss_place_marker(
    this: usize,
    kind: u32,
    _value: *const u8,
    context: *const u8,
) -> HRESULT {
    let Some(obj) = wave_from_offset(this, WAVE_OFF_STREAM) else {
        return E_INVALIDARG;
    };
    if kind > 3 {
        return E_INVALIDARG;
    }
    if let Err(hr) = wave::marker_ready(obj) {
        return hr;
    }
    // All previously accepted samples have already been written. The event
    // queue copies the context PROPVARIANT before returning to the writer.
    wave_ss_queue_event(this, crate::misc::mf::ME_STREAM_SINK_MARKER, &GUID_NULL, S_OK, context)
}

unsafe extern "win64" fn wave_ss_flush(this: usize) -> HRESULT {
    let Some(obj) = wave_from_offset(this, WAVE_OFF_STREAM) else {
        return E_INVALIDARG;
    };
    wave::run(obj, wave::Operation::Flush).map_or_else(|hr| hr, |_| S_OK)
}

fn wave_stream_vtable() -> &'static [usize; 13] {
    static VTBL: OnceLock<[usize; 13]> = OnceLock::new();
    VTBL.get_or_init(|| {
        register_vtable([
            wave_ss_qi as *const () as usize,
            wave_ss_add_ref as *const () as usize,
            wave_ss_release as *const () as usize,
            wave_ss_get_event as *const () as usize,
            wave_ss_begin_get_event as *const () as usize,
            wave_ss_end_get_event as *const () as usize,
            wave_ss_queue_event as *const () as usize,
            wave_ss_get_media_sink as *const () as usize,
            wave_ss_get_identifier as *const () as usize,
            wave_ss_get_media_type_handler as *const () as usize,
            wave_ss_process_sample as *const () as usize,
            wave_ss_place_marker as *const () as usize,
            wave_ss_flush as *const () as usize,
        ])
    })
}

// --- WAVE Sink IMFMediaTypeHandler (9 slots) ---

unsafe extern "win64" fn wave_th_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if this < WAVE_OFF_TH {
        return E_INVALIDARG;
    }
    wave_stream_qi_common(this - WAVE_OFF_TH, riid, ppv)
}
unsafe extern "win64" fn wave_th_add_ref(this: usize) -> u32 {
    if this < WAVE_OFF_TH {
        return 0;
    }
    wave_add_ref_base(this - WAVE_OFF_TH)
}
unsafe extern "win64" fn wave_th_release(this: usize) -> u32 {
    if this < WAVE_OFF_TH {
        return 0;
    }
    wave_release_base(this - WAVE_OFF_TH)
}
unsafe extern "win64" fn wave_th_is_supported(
    this: usize,
    media: *mut c_void,
    closest: *mut *mut c_void,
) -> HRESULT {
    if !closest.is_null() {
        write_null_out(closest);
    }
    let Some(obj) = wave_from_offset(this, WAVE_OFF_TH) else {
        return E_INVALIDARG;
    };
    wave::supports(obj, media).map_or_else(|hr| hr, |_| S_OK)
}

unsafe extern "win64" fn wave_th_get_count(this: usize, pdw: *mut u32) -> HRESULT {
    if pdw.is_null() {
        return E_POINTER;
    }
    let Some(obj) = wave_from_offset(this, WAVE_OFF_TH) else {
        return E_INVALIDARG;
    };
    if obj.state.lock().unwrap_or_else(|e| e.into_inner()).flags & SINK_SHUT_DOWN != 0 {
        return MF_E_STREAMSINK_REMOVED;
    }
    std::ptr::write_unaligned(pdw, 1);
    S_OK
}
unsafe extern "win64" fn wave_th_get_by_index(
    this: usize,
    index: u32,
    pp_mt: *mut *mut c_void,
) -> HRESULT {
    if pp_mt.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_mt);
    if index != 0 {
        return MF_E_INVALIDINDEX;
    }
    wave_th_get_current(this, pp_mt)
}
unsafe extern "win64" fn wave_th_set_current(this: usize, mt: *mut c_void) -> HRESULT {
    // A fixed archive stream cannot switch its WAVE format mid-file.
    wave_th_is_supported(this, mt, std::ptr::null_mut())
}
unsafe extern "win64" fn wave_th_get_current(this: usize, pp_mt: *mut *mut c_void) -> HRESULT {
    if pp_mt.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_mt);
    let Some(obj) = wave_from_offset(this, WAVE_OFF_TH) else {
        return E_INVALIDARG;
    };
    let mt = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if (st.flags & SINK_SHUT_DOWN) != 0 {
            return MF_E_STREAMSINK_REMOVED;
        }
        Arc::clone(&st.media_type)
    };
    wave::get_type(&mt, pp_mt)
}
unsafe extern "win64" fn wave_th_get_major_type(this: usize, p_guid: *mut Guid) -> HRESULT {
    if p_guid.is_null() {
        return E_POINTER;
    }
    let Some(obj) = wave_from_offset(this, WAVE_OFF_TH) else {
        return E_INVALIDARG;
    };
    if (obj.state.lock().unwrap_or_else(|e| e.into_inner()).flags & SINK_SHUT_DOWN) != 0 {
        return MF_E_STREAMSINK_REMOVED;
    }
    write_guid(p_guid, MF_MEDIA_TYPE_AUDIO);
    S_OK
}

fn wave_th_vtable() -> &'static [usize; 9] {
    static VTBL: OnceLock<[usize; 9]> = OnceLock::new();
    VTBL.get_or_init(|| {
        register_vtable([
            wave_th_qi as *const () as usize,
            wave_th_add_ref as *const () as usize,
            wave_th_release as *const () as usize,
            wave_th_is_supported as *const () as usize,
            wave_th_get_count as *const () as usize,
            wave_th_get_by_index as *const () as usize,
            wave_th_set_current as *const () as usize,
            wave_th_get_current as *const () as usize,
            wave_th_get_major_type as *const () as usize,
        ])
    })
}

// ============================================================================
// AVI / WAV / MP3 Byte Stream Handlers + WAVE Sink ClassFactory
// ============================================================================

#[derive(Clone, Copy)]
enum SrcSnkKind {
    AviHandler,
    WavHandler,
    Mp3Handler,
    WaveSinkFactory,
}

unsafe fn open_audio<const MP3: bool>(stream: *mut c_void) -> Result<crate::com::ComPtr, HRESULT> {
    crate::misc::mf::open_audio_stream(stream, MP3)
}

// The public mf.dll entry point takes REFIID, LPVOID*. It has no import
// library. Use the same handler as CLSID_MP3ByteStreamPlugin activation.
// https://learn.microsoft.com/windows/win32/medfound/mfcreatemp3bytestreamplugin
pub(super) unsafe extern "win64" fn create_mp3_plugin(
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    // Resolving MP3 requires an index of the complete seekable stream.
    create_plugin(open_audio::<true>, 0, iid, out)
}

unsafe fn create_plugin(
    open: unsafe fn(*mut c_void) -> Result<crate::com::ComPtr, HRESULT>,
    max_probe: u64,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    write_null_out(out);
    if iid.is_null() { return E_POINTER; }
    let handler = crate::misc::mf::receive_com(|slot| {
        crate::misc::mf::source_resolver::create_handler(open, max_probe, slot)
    });
    match handler {
        Ok(ptr) => com_call_qi(ptr.as_ptr(), iid, out),
        Err(hr) => hr,
    }
}

// --- IClassFactory + IMFSinkClassFactory ---

#[repr(C)]
struct SrcSnkFactoryObj {
    vtbl_cf: *const usize,  // offset 0: IClassFactory
    vtbl_scf: *const usize, // offset 8: IMFSinkClassFactory
    refs: AtomicU32,
    kind: SrcSnkKind,
}

const SSF_OFF_SCF: usize = std::mem::offset_of!(SrcSnkFactoryObj, vtbl_scf);

#[inline]
unsafe fn ssf_from_offset<'a>(this: usize, off: usize) -> Option<&'a SrcSnkFactoryObj> {
    if this < off {
        return None;
    }
    let base = this - off;
    if base == 0 {
        None
    } else {
        Some(&*(base as *const SrcSnkFactoryObj))
    }
}

unsafe extern "win64" fn ssf_qi_common(
    base: usize,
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
    let Some(obj) = ssf_from_offset(base, 0) else {
        return E_INVALIDARG;
    };
    let ptr = if iid == IID_IUnknown || iid == IID_IClassFactory {
        base
    } else if iid == IID_IMFSinkClassFactory && matches!(obj.kind, SrcSnkKind::WaveSinkFactory) {
        base + SSF_OFF_SCF
    } else {
        return E_NOINTERFACE;
    };
    obj.refs.fetch_add(1, Ordering::AcqRel);
    std::ptr::write_unaligned(ppv, ptr as *mut c_void);
    S_OK
}
unsafe extern "win64" fn ssf_add_ref_base(base: usize) -> u32 {
    ssf_from_offset(base, 0).map_or(0, |o| o.refs.fetch_add(1, Ordering::AcqRel) + 1)
}
unsafe extern "win64" fn ssf_release_base(base: usize) -> u32 {
    let Some(obj) = ssf_from_offset(base, 0) else {
        return 0;
    };
    let prev = obj.refs.fetch_sub(1, Ordering::AcqRel);
    if prev == 1 {
        let _ = Box::from_raw(base as *mut SrcSnkFactoryObj);
        0
    } else {
        prev - 1
    }
}

unsafe extern "win64" fn ssf_cf_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    ssf_qi_common(this, riid, ppv)
}
unsafe extern "win64" fn ssf_cf_add_ref(this: usize) -> u32 {
    ssf_add_ref_base(this)
}
unsafe extern "win64" fn ssf_cf_release(this: usize) -> u32 {
    ssf_release_base(this)
}
unsafe extern "win64" fn ssf_cf_create_instance(
    this: usize,
    p_outer: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    if !p_outer.is_null() {
        return CLASS_E_NOAGGREGATION;
    }
    let Some(obj) = ssf_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    match obj.kind {
        SrcSnkKind::WaveSinkFactory => ssf_qi_common(this, riid, ppv),
        SrcSnkKind::Mp3Handler => create_mp3_plugin(riid, ppv),
        // A WAVE object ends by the RIFF u32 size plus its signature and length field.
        SrcSnkKind::WavHandler => create_plugin(open_audio::<false>, u32::MAX as u64 + 8, riid, ppv),
        SrcSnkKind::AviHandler => create_plugin(open_avi_stream, avi::MAX_SCAN, riid, ppv),
    }
}
unsafe extern "win64" fn ssf_cf_lock_server(_this: usize, f_lock: BOOL) -> HRESULT {
    if f_lock != 0 {
        SERVER_LOCKS.fetch_add(1, Ordering::AcqRel);
    } else {
        let _ = SERVER_LOCKS.fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| {
            Some(n.saturating_sub(1))
        });
    }
    S_OK
}

fn ssf_cf_vtable() -> &'static [usize; 5] {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    VTBL.get_or_init(|| {
        register_vtable([
            ssf_cf_qi as *const () as usize,
            ssf_cf_add_ref as *const () as usize,
            ssf_cf_release as *const () as usize,
            ssf_cf_create_instance as *const () as usize,
            ssf_cf_lock_server as *const () as usize,
        ])
    })
}

unsafe extern "win64" fn ssf_scf_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if this < SSF_OFF_SCF {
        return E_INVALIDARG;
    }
    ssf_qi_common(this - SSF_OFF_SCF, riid, ppv)
}
unsafe extern "win64" fn ssf_scf_add_ref(this: usize) -> u32 {
    if this < SSF_OFF_SCF {
        return 0;
    }
    ssf_add_ref_base(this - SSF_OFF_SCF)
}
unsafe extern "win64" fn ssf_scf_release(this: usize) -> u32 {
    if this < SSF_OFF_SCF {
        return 0;
    }
    ssf_release_base(this - SSF_OFF_SCF)
}
unsafe extern "win64" fn ssf_scf_create_media_sink(
    this: usize,
    p_bs: *mut c_void,
    _p_video_mt: *mut c_void,
    p_audio_mt: *mut c_void,
    pp_sink: *mut *mut c_void,
) -> HRESULT {
    if ssf_from_offset(this, SSF_OFF_SCF).is_none() {
        return E_INVALIDARG;
    }
    MFCreateWAVEMediaSink(p_bs, p_audio_mt, pp_sink)
}

fn ssf_scf_vtable() -> &'static [usize; 4] {
    static VTBL: OnceLock<[usize; 4]> = OnceLock::new();
    VTBL.get_or_init(|| {
        register_vtable([
            ssf_scf_qi as *const () as usize,
            ssf_scf_add_ref as *const () as usize,
            ssf_scf_release as *const () as usize,
            ssf_scf_create_media_sink as *const () as usize,
        ])
    })
}

// ============================================================================
// Exported Functions (`mfsrcsnk.dll`)
// ============================================================================

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    if SERVER_LOCKS.load(Ordering::Acquire) == 0 {
        S_OK
    } else {
        S_FALSE
    }
}

pub unsafe extern "win64" fn DllGetClassObject(
    rclsid: *const Guid,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(clsid) = read_guid(rclsid) else {
        return E_INVALIDARG;
    };
    let kind = if clsid == CLSID_AVIByteStreamPlugin {
        SrcSnkKind::AviHandler
    } else if clsid == CLSID_WAVByteStreamPlugin {
        SrcSnkKind::WavHandler
    } else if clsid == CLSID_MP3ByteStreamPlugin {
        SrcSnkKind::Mp3Handler
    } else if clsid == CLSID_MFWAVESinkClassFactory {
        SrcSnkKind::WaveSinkFactory
    } else if clsid == CLSID_AsfByteStreamPlugin {
        return mfasfsrcsnk::DllGetClassObject(rclsid, riid, ppv);
    } else if clsid == CLSID_MPEG4ByteStreamHandlerPlugin
        || clsid == CLSID_MFMP3SinkClassFactory
        || clsid == CLSID_MFMPEG4SinkClassFactory
        || clsid == CLSID_MFFMPEG4SinkClassFactory
        || clsid == CLSID_MF3GPSinkClassFactory
    {
        return mfmp4srcsnk::DllGetClassObject(rclsid, riid, ppv);
    } else {
        return CLASS_E_CLASSNOTAVAILABLE;
    };

    let obj = Box::new(SrcSnkFactoryObj {
        vtbl_cf: ssf_cf_vtable().as_ptr(),
        vtbl_scf: ssf_scf_vtable().as_ptr(),
        refs: AtomicU32::new(1),
        kind,
    });
    let ptr = Box::into_raw(obj) as *mut c_void;
    let hr = com_call_qi(ptr, riid, ppv);
    com_call_release(ptr);
    hr
}

pub unsafe extern "win64" fn DllRegisterServer() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn DllUnregisterServer() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn MFCreateWAVEMediaSink(
    p_target_byte_stream: *mut c_void,
    p_audio_media_type: *mut c_void,
    pp_media_sink: *mut *mut c_void,
) -> HRESULT {
    if p_target_byte_stream.is_null() || p_audio_media_type.is_null() || pp_media_sink.is_null() {
        if !pp_media_sink.is_null() {
            write_null_out(pp_media_sink);
        }
        return E_POINTER;
    }
    write_null_out(pp_media_sink);

    let mut caps = 0u32;
    let chr = com_call_slot(p_target_byte_stream, 3, (&mut caps as *mut u32) as u64, 0, 0);
    if chr < 0 {
        return chr;
    }
    if (caps & MFBYTESTREAM_IS_WRITABLE) == 0 {
        return E_INVALIDARG;
    }

    if caps & 0x4 == 0 { // MFBYTESTREAM_IS_SEEKABLE
        log::warn!("MFCreateWAVEMediaSink: RIFF size updates require seekable output");
        return crate::misc::mferror::MF_E_BYTESTREAM_NOT_SEEKABLE;
    }
    let (mt_owned, format) = match wave::Format::prepare(p_audio_media_type) {
        Ok(pair) => pair,
        Err(hr) => return hr,
    };

    let Some(bs_owned) = OwnedCom::retain(p_target_byte_stream) else {
        return E_POINTER;
    };

    let mut eq: *mut c_void = std::ptr::null_mut();
    let ehr = MFCreateEventQueue(&mut eq);
    if ehr < 0 || eq.is_null() {
        return if ehr < 0 { ehr } else { E_OUTOFMEMORY };
    }
    let Some(eq_owned) = OwnedCom::from_raw(eq) else {
        return E_OUTOFMEMORY;
    };

    let mut seq: *mut c_void = std::ptr::null_mut();
    let sehr = MFCreateEventQueue(&mut seq);
    if sehr < 0 || seq.is_null() {
        return if sehr < 0 { sehr } else { E_OUTOFMEMORY };
    }
    let Some(seq_owned) = OwnedCom::from_raw(seq) else {
        return E_OUTOFMEMORY;
    };

    let obj = Box::new(WaveSinkObj {
        vtbl_sink: wave_sink_vtable().as_ptr(),
        vtbl_events: wave_events_vtable().as_ptr(),
        vtbl_clock_sink: wave_clock_vtable().as_ptr(),
        vtbl_type_handler: wave_th_vtable().as_ptr(),
        vtbl_stream_sink: wave_stream_vtable().as_ptr(),
        refs: AtomicU32::new(1),
        state: Mutex::new(WaveSinkState {
            flags: 0,
            event_queue: eq_owned,
            stream_event_queue: seq_owned,
            clock: sink_io::ClockSlot::default(),
            media_type: mt_owned,
            format,
            bytestream: bs_owned,
            writer: Some(wave::Writer::default()),
        }),
    });
    std::ptr::write_unaligned(pp_media_sink, Box::into_raw(obj) as *mut c_void);
    S_OK
}

// Forwarding exports for callers resolving split Win10 MF sink/ASF factories from `mfsrcsnk.dll`

pub unsafe extern "win64" fn MFCreateMP3MediaSink(
    p_target_byte_stream: *mut c_void,
    pp_media_sink: *mut *mut c_void,
) -> HRESULT {
    mfmp4srcsnk::MFCreateMP3MediaSink(p_target_byte_stream, pp_media_sink)
}

pub unsafe extern "win64" fn MFCreateMPEG4MediaSink(
    p_i_byte_stream: *mut c_void,
    p_video_media_type: *mut c_void,
    p_audio_media_type: *mut c_void,
    pp_i_media_sink: *mut *mut c_void,
) -> HRESULT {
    mfmp4srcsnk::MFCreateMPEG4MediaSink(
        p_i_byte_stream,
        p_video_media_type,
        p_audio_media_type,
        pp_i_media_sink,
    )
}

pub unsafe extern "win64" fn MFCreateFMPEG4MediaSink(
    p_i_byte_stream: *mut c_void,
    p_video_media_type: *mut c_void,
    p_audio_media_type: *mut c_void,
    pp_i_media_sink: *mut *mut c_void,
) -> HRESULT {
    mfmp4srcsnk::MFCreateFMPEG4MediaSink(
        p_i_byte_stream,
        p_video_media_type,
        p_audio_media_type,
        pp_i_media_sink,
    )
}

pub unsafe extern "win64" fn MFCreate3GPMediaSink(
    p_i_byte_stream: *mut c_void,
    p_video_media_type: *mut c_void,
    p_audio_media_type: *mut c_void,
    pp_i_media_sink: *mut *mut c_void,
) -> HRESULT {
    mfmp4srcsnk::MFCreate3GPMediaSink(
        p_i_byte_stream,
        p_video_media_type,
        p_audio_media_type,
        pp_i_media_sink,
    )
}

pub unsafe extern "win64" fn MFCreateASFByteStreamHandler(
    pp_handler: *mut *mut c_void,
) -> HRESULT {
    mfasfsrcsnk::MFCreateASFByteStreamHandler(pp_handler)
}

pub unsafe extern "win64" fn MFCreateASFMediaSink(
    p_i_byte_stream: *mut c_void,
    pp_i_media_sink: *mut *mut c_void,
) -> HRESULT {
    mfasfsrcsnk::MFCreateASFMediaSink(p_i_byte_stream, pp_i_media_sink)
}

pub unsafe extern "win64" fn MFCreateASFContentInfo(
    pp_i_contentinfo: *mut *mut c_void,
) -> HRESULT {
    mfasfsrcsnk::MFCreateASFContentInfo(pp_i_contentinfo)
}

pub unsafe extern "win64" fn MFCreateASFProfile(pp_i_profile: *mut *mut c_void) -> HRESULT {
    mfasfsrcsnk::MFCreateASFProfile(pp_i_profile)
}

pub unsafe extern "win64" fn MFCreateASFProfileFromPresentationDescriptor(
    p_ipd: *mut c_void,
    pp_i_profile: *mut *mut c_void,
) -> HRESULT {
    mfasfsrcsnk::MFCreateASFProfileFromPresentationDescriptor(p_ipd, pp_i_profile)
}

pub unsafe extern "win64" fn MFCreateASFSplitter(pp_i_splitter: *mut *mut c_void) -> HRESULT {
    mfasfsrcsnk::MFCreateASFSplitter(pp_i_splitter)
}

pub unsafe extern "win64" fn MFCreateASFMultiplexer(
    pp_i_multiplexer: *mut *mut c_void,
) -> HRESULT {
    mfasfsrcsnk::MFCreateASFMultiplexer(pp_i_multiplexer)
}

pub unsafe extern "win64" fn MFCreateASFIndexer(pp_i_indexer: *mut *mut c_void) -> HRESULT {
    mfasfsrcsnk::MFCreateASFIndexer(pp_i_indexer)
}

// ============================================================================
// Unit Tests (must remain at the bottom for win32-rt/build.rs export scanner)
// ============================================================================

#[cfg(test)]
mod tests {
    mod archive;

    use super::*;
    use crate::types::E_NOTIMPL;
    use std::sync::atomic::{AtomicI32, AtomicUsize};
    use crate::misc::mfplat::format_helpers::{
        MF_AUDIO_FORMAT_PCM, MF_MT_AUDIO_BITS_PER_SAMPLE, MF_MT_AUDIO_NUM_CHANNELS,
        MF_MT_AUDIO_SAMPLES_PER_SECOND,
    };
    use crate::misc::mfplat::{MFCreateMemoryBuffer, MFCreateSample, MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE};

    #[repr(C)]
    struct TestByteStream {
        vtbl: *const usize,
        refs: AtomicU32,
        inner: Mutex<(Vec<u8>, usize)>,
        caps: u32,
        limit: u32,
        flushes: AtomicU32,
        reenter: AtomicUsize,
        status: AtomicI32,
    }

    unsafe extern "win64" fn tbs_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
        if ppv.is_null() {
            return E_POINTER;
        }
        write_null_out(ppv);
        if read_guid(riid) == Some(IID_IUnknown) {
            (*(this as *const TestByteStream)).refs.fetch_add(1, Ordering::AcqRel);
            std::ptr::write_unaligned(ppv, this as *mut c_void);
            S_OK
        } else {
            E_NOINTERFACE
        }
    }
    unsafe extern "win64" fn tbs_add_ref(this: usize) -> u32 {
        (*(this as *const TestByteStream)).refs.fetch_add(1, Ordering::AcqRel) + 1
    }
    unsafe extern "win64" fn tbs_release(this: usize) -> u32 {
        let prev = (*(this as *const TestByteStream)).refs.fetch_sub(1, Ordering::AcqRel);
        if prev == 1 {
            let _ = Box::from_raw(this as *mut TestByteStream);
            0
        } else {
            prev - 1
        }
    }
    unsafe extern "win64" fn tbs_caps(this: usize, pdw: *mut u32) -> HRESULT {
        std::ptr::write_unaligned(pdw, (*(this as *const TestByteStream)).caps);
        S_OK
    }
    unsafe extern "win64" fn tbs_get_len(this: usize, pqw: *mut u64) -> HRESULT {
        let g = (*(this as *const TestByteStream)).inner.lock().unwrap();
        std::ptr::write_unaligned(pqw, g.0.len() as u64);
        S_OK
    }
    unsafe extern "win64" fn tbs_set_len(this: usize, len: u64) -> HRESULT {
        let mut g = (*(this as *const TestByteStream)).inner.lock().unwrap();
        g.0.resize(len as usize, 0);
        S_OK
    }
    unsafe extern "win64" fn tbs_get_pos(this: usize, pqw: *mut u64) -> HRESULT {
        let g = (*(this as *const TestByteStream)).inner.lock().unwrap();
        std::ptr::write_unaligned(pqw, g.1 as u64);
        S_OK
    }
    unsafe extern "win64" fn tbs_set_pos(this: usize, pos: u64) -> HRESULT {
        let mut g = (*(this as *const TestByteStream)).inner.lock().unwrap();
        g.1 = pos as usize;
        S_OK
    }
    unsafe extern "win64" fn tbs_is_eos(this: usize, pf: *mut BOOL) -> HRESULT {
        let g = (*(this as *const TestByteStream)).inner.lock().unwrap();
        std::ptr::write_unaligned(pf, i32::from(g.1 >= g.0.len()));
        S_OK
    }
    unsafe extern "win64" fn tbs_read(this: usize, pb: *mut u8, cb: u32, pcb: *mut u32) -> HRESULT {
        let mut g = (*(this as *const TestByteStream)).inner.lock().unwrap();
        let avail = g.0.len().saturating_sub(g.1).min(cb as usize);
        if avail > 0 {
            let p = g.1;
            std::ptr::copy_nonoverlapping(g.0.as_ptr().add(p), pb, avail);
            g.1 += avail;
        }
        if !pcb.is_null() {
            std::ptr::write_unaligned(pcb, avail as u32);
        }
        S_OK
    }
    unsafe extern "win64" fn tbs_write(this: usize, pb: *const u8, cb: u32, pcb: *mut u32) -> HRESULT {
        let stream = &*(this as *const TestByteStream);
        let target = stream.reenter.swap(0, Ordering::AcqRel);
        if target != 0 {
            let hr = com_call_slot(target as *mut c_void, 12, 0, 0, 0);
            stream.status.store(hr, Ordering::Release);
        }
        let cb = cb.min(stream.limit);
        let mut g = stream.inner.lock().unwrap();
        let p = g.1;
        let end = p + cb as usize;
        if g.0.len() < end {
            g.0.resize(end, 0);
        }
        if cb > 0 {
            std::ptr::copy_nonoverlapping(pb, g.0.as_mut_ptr().add(p), cb as usize);
        }
        g.1 = end;
        if !pcb.is_null() {
            std::ptr::write_unaligned(pcb, cb);
        }
        S_OK
    }
    unsafe extern "win64" fn tbs_unimpl(_this: usize) -> HRESULT {
        E_NOTIMPL
    }
    unsafe extern "win64" fn tbs_flush(this: usize) -> HRESULT {
        (*(this as *const TestByteStream)).flushes.fetch_add(1, Ordering::AcqRel);
        S_OK
    }
    unsafe extern "win64" fn tbs_ok(_this: usize) -> HRESULT {
        S_OK
    }

    fn make_test_bs() -> *mut TestByteStream {
        static VTBL: OnceLock<[usize; 18]> = OnceLock::new();
        let vt = VTBL.get_or_init(|| {
            register_vtable([
                tbs_qi as *const () as usize,
                tbs_add_ref as *const () as usize,
                tbs_release as *const () as usize,
                tbs_caps as *const () as usize,
                tbs_get_len as *const () as usize,
                tbs_set_len as *const () as usize,
                tbs_get_pos as *const () as usize,
                tbs_set_pos as *const () as usize,
                tbs_is_eos as *const () as usize,
                tbs_read as *const () as usize,
                tbs_unimpl as *const () as usize,
                tbs_unimpl as *const () as usize,
                tbs_write as *const () as usize,
                tbs_unimpl as *const () as usize,
                tbs_unimpl as *const () as usize,
                tbs_unimpl as *const () as usize,
                tbs_flush as *const () as usize,
                tbs_ok as *const () as usize,
            ])
        });
        Box::into_raw(Box::new(TestByteStream {
            vtbl: vt.as_ptr(),
            refs: AtomicU32::new(1),
            inner: Mutex::new((Vec::new(), 0)),
            caps: 7,
            limit: u32::MAX,
            flushes: AtomicU32::new(0),
            reenter: AtomicUsize::new(0),
            status: AtomicI32::new(0),
        }))
    }

    #[test]
    fn wave_media_sink_writes_valid_riff_wave_and_patches_sizes_on_finalize() {
        unsafe {
            let bs_raw = make_test_bs();
            let bs = bs_raw as *mut c_void;

            let mut mt: *mut c_void = std::ptr::null_mut();
            assert_eq!(MFCreateMediaType(&mut mt), S_OK);
            assert_eq!(
                com_call_slot(
                    mt,
                    24,
                    &MF_MT_MAJOR_TYPE as *const Guid as u64,
                    &MF_MEDIA_TYPE_AUDIO as *const Guid as u64,
                    0,
                ),
                S_OK
            );
            assert_eq!(
                com_call_slot(
                    mt,
                    24,
                    &MF_MT_SUBTYPE as *const Guid as u64,
                    &MF_AUDIO_FORMAT_PCM as *const Guid as u64,
                    0,
                ),
                S_OK
            );
            // SetUINT32 is slot 21
            assert_eq!(com_call_slot(mt, 21, &MF_MT_AUDIO_NUM_CHANNELS as *const Guid as u64, 2, 0), S_OK);
            assert_eq!(com_call_slot(mt, 21, &MF_MT_AUDIO_SAMPLES_PER_SECOND as *const Guid as u64, 48_000, 0), S_OK);
            assert_eq!(com_call_slot(mt, 21, &MF_MT_AUDIO_BITS_PER_SAMPLE as *const Guid as u64, 16, 0), S_OK);

            let mut sink: *mut c_void = std::ptr::null_mut();
            assert_eq!(MFCreateWAVEMediaSink(bs, mt, &mut sink), S_OK);

            let mut ss: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(sink, 8, 1, (&mut ss as *mut *mut c_void) as u64, 0),
                S_OK
            );

            // Process a 16-byte PCM sample
            let mut sample: *mut c_void = std::ptr::null_mut();
            assert_eq!(MFCreateSample(&mut sample), S_OK);
            let mut buf: *mut c_void = std::ptr::null_mut();
            assert_eq!(MFCreateMemoryBuffer(16, &mut buf), S_OK);
            let mut p: *mut u8 = std::ptr::null_mut();
            let mut m = 0u32;
            let mut c = 0u32;
            assert_eq!(
                com_call_slot(buf, 3, (&mut p as *mut *mut u8) as u64, (&mut m as *mut u32) as u64, (&mut c as *mut u32) as u64),
                S_OK
            );
            std::ptr::copy_nonoverlapping([0x11u8; 16].as_ptr(), p, 16);
            let _ = com_call_slot(buf, 4, 0, 0, 0);
            let _ = com_call_slot(buf, 6, 16, 0, 0);
            let _ = com_call_slot(sample, 42, buf as u64, 0, 0);
            com_call_release(buf);

            assert_eq!(com_call_slot(ss, 10, sample as u64, 0, 0), S_OK);
            com_call_release(sample);
            com_call_release(ss);

            // BeginFinalize synchronously
            assert_eq!(com_call_slot(sink, 12, 0, 0, 0), S_OK);

            let data = (*bs_raw).inner.lock().unwrap().0.clone();
            // Layout: RIFF(4) + size(4) + WAVE(4) + JUNK(4+4+28=36) + fmt (4+4+18=26) + data(4+4) + payload(16) = 98 bytes
            assert_eq!(data.len(), 98);
            assert_eq!(&data[0..4], b"RIFF");
            assert_eq!(u32::from_le_bytes([data[4], data[5], data[6], data[7]]), 90);
            assert_eq!(&data[8..12], b"WAVE");
            assert_eq!(&data[12..16], b"JUNK");
            assert_eq!(&data[48..52], b"fmt ");
            assert_eq!(&data[74..78], b"data");
            assert_eq!(u32::from_le_bytes([data[78], data[79], data[80], data[81]]), 16);
            assert_eq!(&data[82..98], &[0x11u8; 16]);

            assert_eq!(com_call_slot(sink, 11, 0, 0, 0), S_OK); // Shutdown
            com_call_release(sink);
            com_call_release(mt);
            com_call_release(bs);
        }
    }

    #[test]
    fn dll_get_class_object_resolves_plugins_and_forwards() {
        unsafe {
            assert_eq!(DllCanUnloadNow(), S_OK);
            assert_eq!(DllRegisterServer(), S_OK);
            assert_eq!(DllUnregisterServer(), S_OK);

            for clsid in [
                CLSID_AVIByteStreamPlugin,
                CLSID_WAVByteStreamPlugin,
                CLSID_MP3ByteStreamPlugin,
                CLSID_MFWAVESinkClassFactory,
                CLSID_AsfByteStreamPlugin,
                CLSID_MPEG4ByteStreamHandlerPlugin,
            ] {
                let mut cf: *mut c_void = std::ptr::null_mut();
                assert_eq!(DllGetClassObject(&clsid, &IID_IClassFactory, &mut cf), S_OK);
                assert!(!cf.is_null());
                com_call_release(cf);
            }

            let mut prof: *mut c_void = std::ptr::null_mut();
            assert_eq!(MFCreateASFProfile(&mut prof), S_OK);
            assert!(!prof.is_null());
            com_call_release(prof);
        }
    }
}
