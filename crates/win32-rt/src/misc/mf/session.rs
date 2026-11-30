//! `IMFPresentationClock` and `IMFMediaSession` COM implementations for `mf.dll`.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::ffi::c_void;
use std::sync::atomic::{AtomicI64, AtomicU32, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::thread::ThreadId;
use std::time::{Duration, Instant};

use crate::com::{
    com_call_add_ref, com_call_qi, com_call_release, com_call_slot, com_call_slot_raw, read_guid,
    register_vtable, warn_qi_failed_once, write_null_out, Guid, IID_IUnknown,
};
use crate::misc::mfplat::{
    IID_IMFActivate, IID_IMFGetService, IID_IMFMediaEventGenerator, IID_IMFPresentationDescriptor,
    IID_IMFSample, IID_IMFShutdown, IID_IMFStreamDescriptor, MFCreateEventQueue,
    MFCreateMediaEvent, MF_EVENT_FLAG_NO_WAIT, MF_E_INVALIDREQUEST, MF_E_INVALID_STATE_TRANSITION,
    MF_E_NOT_FOUND, MF_E_NO_EVENTS_AVAILABLE, MF_E_SHUTDOWN, MF_E_UNSUPPORTED_SERVICE,
};
use crate::misc::ole32::PropVariantClear;
use crate::types::{E_FAIL, E_INVALIDARG, E_NOINTERFACE, E_POINTER, HRESULT, S_OK};

use super::{
    IID_IMFClock, IID_IMFClockStateSink, IID_IMFMediaSession, IID_IMFMediaSink,
    IID_IMFMediaSource, IID_IMFMediaStream, IID_IMFPresentationClock,
    IID_IMFPresentationTimeSource, IID_IMFStreamSink, IID_IMFTopology, MFSESSIONCAP_PAUSE,
    MFSESSIONCAP_START, MFSESSION_GETFULLTOPOLOGY_CURRENT, MFSESSION_SETTOPOLOGY_CLEAR_CURRENT,
    MFSESSION_SETTOPOLOGY_IMMEDIATE, MFSESSION_SETTOPOLOGY_NORESOLUTION,
    MF_E_CLOCK_NOT_SIMPLE, MF_E_CLOCK_NO_TIME_SOURCE, MF_E_END_OF_STREAM, MF_E_TOPO_UNSUPPORTED,
    MF_E_UNSUPPORTED_TIME_FORMAT, MF_EVENT_TOPOLOGY_STATUS, MF_TOPOLOGY_OUTPUT_NODE,
    MF_TOPOLOGY_SOURCESTREAM_NODE, MF_TOPOLOGY_TEE_NODE, MF_TOPOLOGY_TRANSFORM_NODE,
    MF_TOPONODE_PRESENTATION_DESCRIPTOR, MF_TOPONODE_SOURCE, MF_TOPONODE_STREAMID,
    MF_TOPONODE_STREAM_DESCRIPTOR, MF_TOPOSTATUS_ENDED, MF_TOPOSTATUS_READY,
    MF_TOPOSTATUS_STARTED_SOURCE, ME_END_OF_PRESENTATION, ME_END_OF_STREAM, ME_ERROR,
    ME_MEDIA_SAMPLE, ME_NEW_STREAM, ME_SESSION_CLOSED, ME_SESSION_ENDED, ME_SESSION_PAUSED,
    ME_SESSION_STARTED, ME_SESSION_STOPPED, ME_SESSION_TOPOLOGIES_CLEARED,
    ME_SESSION_TOPOLOGY_SET, ME_SESSION_TOPOLOGY_STATUS, ME_SOURCE_PAUSED, ME_SOURCE_STOPPED,
    ME_STREAM_PAUSED, ME_STREAM_SINK_MARKER, ME_STREAM_SINK_PAUSED, ME_STREAM_SINK_REQUEST_SAMPLE,
    ME_STREAM_SINK_STOPPED, ME_STREAM_STOPPED, ME_UPDATED_STREAM, PRESENTATION_CURRENT_POSITION,
};

const VT_EMPTY: u16 = 0;
const VT_UNKNOWN: u16 = 13;
const VT_I8: u16 = 20;

const MFSTREAMSINK_MARKER_ENDOFSEGMENT: u32 = 1;
const E_NOTIMPL: HRESULT = 0x8000_4001u32 as HRESULT;

static NEXT_EOS_MARKER_COOKIE: AtomicI64 = AtomicI64::new(1);

fn alloc_eos_marker_cookie() -> i64 {
    loop {
        let v = NEXT_EOS_MARKER_COOKIE.fetch_add(1, Ordering::Relaxed);
        if v != 0 {
            return v;
        }
    }
}

const MFCLOCK_STATE_RUNNING: u32 = 1;
const MFCLOCK_STATE_STOPPED: u32 = 2;
const MFCLOCK_STATE_PAUSED: u32 = 3;
const MFCLOCK_CHARACTERISTICS_FLAG_FREQUENCY_10MHZ: u32 = 0x0000_0002;

#[repr(C)]
struct MfClockProperties {
    qw_correlation_rate: u64,
    guid_clock_id: Guid,
    dw_clock_flags: u32,
    qw_clock_frequency: u64,
    dw_clock_tolerance: u32,
    dw_clock_jitter: u32,
}

const _: () = assert!(std::mem::size_of::<MfClockProperties>() == 48);

fn system_time_100ns() -> i64 {
    static ORIGIN: OnceLock<Instant> = OnceLock::new();
    let t0 = ORIGIN.get_or_init(Instant::now);
    (t0.elapsed().as_nanos() / 100) as i64
}

// ============================================================================
// IMFPresentationClock (inherits IMFClock, slots 0..16)
// ============================================================================

struct ClockState {
    state: u32,
    gen: u64,
    base_offset_100ns: i64,
    start_instant: Option<Instant>,
    time_source: usize,      // AddRef'd IMFPresentationTimeSource*
    time_source_sink: usize, // AddRef'd IMFClockStateSink* QI'd from `time_source`
    sinks: Vec<usize>,       // AddRef'd IMFClockStateSink*
}

impl ClockState {
    fn current_time_100ns(&self) -> i64 {
        match (self.state, self.start_instant) {
            (MFCLOCK_STATE_RUNNING, Some(t0)) => {
                let elapsed = (t0.elapsed().as_nanos() / 100) as i64;
                self.base_offset_100ns.saturating_add(elapsed)
            }
            (MFCLOCK_STATE_PAUSED, _) => self.base_offset_100ns,
            _ => 0,
        }
    }
}

impl Drop for ClockState {
    fn drop(&mut self) {
        if self.time_source_sink != 0 {
            let p = std::mem::replace(&mut self.time_source_sink, 0);
            unsafe { com_call_release(p as *mut c_void) };
        }
        if self.time_source != 0 {
            let p = std::mem::replace(&mut self.time_source, 0);
            unsafe { com_call_release(p as *mut c_void) };
        }
        for s in self.sinks.drain(..) {
            if s != 0 {
                unsafe { com_call_release(s as *mut c_void) };
            }
        }
    }
}

#[repr(C)]
struct PresentationClockObj {
    vtbl: *const usize,
    refs: AtomicU32,
    state: Mutex<ClockState>,
}

#[inline]
unsafe fn clock_ref<'a>(this: usize) -> Option<&'a PresentationClockObj> {
    if this == 0 {
        None
    } else {
        Some(&*(this as *const PresentationClockObj))
    }
}

unsafe fn retain_clock_time_source(c: &PresentationClockObj) -> *mut c_void {
    let st = c.state.lock().unwrap_or_else(|e| e.into_inner());
    if st.time_source != 0 {
        com_call_add_ref(st.time_source as *mut c_void);
        st.time_source as *mut c_void
    } else {
        std::ptr::null_mut()
    }
}

unsafe extern "win64" fn clock_qi(
    this: usize,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(c) = clock_ref(this) else {
        return E_INVALIDARG;
    };
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    if iid == IID_IUnknown || iid == IID_IMFClock || iid == IID_IMFPresentationClock {
        c.refs.fetch_add(1, Ordering::AcqRel);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else {
        warn_qi_failed_once("IMFPresentationClock", &iid);
        E_NOINTERFACE
    }
}

unsafe extern "win64" fn clock_add_ref(this: usize) -> u32 {
    let Some(c) = clock_ref(this) else {
        return 0;
    };
    c.refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn clock_release(this: usize) -> u32 {
    let Some(c) = clock_ref(this) else {
        return 0;
    };
    let prev = c.refs.fetch_sub(1, Ordering::Release);
    if prev == 1 {
        std::sync::atomic::fence(Ordering::Acquire);
        drop(Box::from_raw(this as *mut PresentationClockObj));
        0
    } else {
        prev.saturating_sub(1)
    }
}

// IMFClock (slots 3..8, exact mfidl.h order: GetClockCharacteristics=3, GetCorrelatedTime=4)
unsafe extern "win64" fn clock_get_characteristics(this: usize, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let Some(c) = clock_ref(this) else {
        return E_INVALIDARG;
    };
    let ts = retain_clock_time_source(c);
    if !ts.is_null() {
        let hr = com_call_slot(ts, 3, out as u64, 0, 0);
        com_call_release(ts);
        return hr;
    }
    std::ptr::write_unaligned(out, MFCLOCK_CHARACTERISTICS_FLAG_FREQUENCY_10MHZ);
    S_OK
}

unsafe extern "win64" fn clock_get_correlated_time(
    this: usize,
    reserved: u32,
    pll_clock_time: *mut i64,
    phns_sys_time: *mut i64,
) -> HRESULT {
    if pll_clock_time.is_null() || phns_sys_time.is_null() {
        return E_POINTER;
    }
    let Some(c) = clock_ref(this) else {
        return E_INVALIDARG;
    };
    let ts = retain_clock_time_source(c);
    if !ts.is_null() {
        let hr = com_call_slot(
            ts,
            4,
            reserved as u64,
            pll_clock_time as u64,
            phns_sys_time as u64,
        );
        com_call_release(ts);
        return hr;
    }
    let t = c
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .current_time_100ns();
    std::ptr::write_unaligned(pll_clock_time, t);
    std::ptr::write_unaligned(phns_sys_time, system_time_100ns());
    S_OK
}

unsafe extern "win64" fn clock_get_continuity_key(this: usize, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let Some(c) = clock_ref(this) else {
        return E_INVALIDARG;
    };
    let ts = retain_clock_time_source(c);
    if !ts.is_null() {
        let hr = com_call_slot(ts, 5, out as u64, 0, 0);
        com_call_release(ts);
        return hr;
    }
    std::ptr::write_unaligned(out, 0);
    S_OK
}

unsafe extern "win64" fn clock_get_state(this: usize, reserved: u32, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let Some(c) = clock_ref(this) else {
        return E_INVALIDARG;
    };
    let ts = retain_clock_time_source(c);
    if !ts.is_null() {
        let hr = com_call_slot(ts, 6, reserved as u64, out as u64, 0);
        com_call_release(ts);
        return hr;
    }
    let st = c.state.lock().unwrap_or_else(|e| e.into_inner()).state;
    std::ptr::write_unaligned(out, st);
    S_OK
}

unsafe extern "win64" fn clock_get_properties(
    this: usize,
    out: *mut MfClockProperties,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let Some(c) = clock_ref(this) else {
        return E_INVALIDARG;
    };
    let ts = retain_clock_time_source(c);
    if !ts.is_null() {
        let hr = com_call_slot(ts, 7, out as u64, 0, 0);
        com_call_release(ts);
        return hr;
    }
    std::ptr::write_unaligned(
        out,
        MfClockProperties {
            qw_correlation_rate: 0,
            guid_clock_id: Guid::ZERO,
            dw_clock_flags: 0,
            qw_clock_frequency: 10_000_000,
            dw_clock_tolerance: 50,
            dw_clock_jitter: 1,
        },
    );
    S_OK
}

// IMFPresentationClock (slots 8..16)
unsafe extern "win64" fn clock_set_time_source(this: usize, p_ts: *mut c_void) -> HRESULT {
    let Some(c) = clock_ref(this) else {
        return E_INVALIDARG;
    };
    let (new_ts, new_ts_sink) = if p_ts.is_null() {
        (0usize, 0usize)
    } else {
        // Per IMFPresentationClock::SetTimeSource, the time source must implement both
        // IMFPresentationTimeSource and IMFClockStateSink and advertise 10 MHz frequency.
        let mut ts_ptr: *mut c_void = std::ptr::null_mut();
        let qhr = com_call_qi(p_ts, &IID_IMFPresentationTimeSource, &mut ts_ptr);
        if qhr < 0 || ts_ptr.is_null() {
            return if qhr < 0 { qhr } else { E_NOINTERFACE };
        }
        let mut ts_sink: *mut c_void = std::ptr::null_mut();
        let shr = com_call_qi(p_ts, &IID_IMFClockStateSink, &mut ts_sink);
        if shr < 0 || ts_sink.is_null() {
            com_call_release(ts_ptr);
            return if shr < 0 { shr } else { E_NOINTERFACE };
        }
        let mut chars = 0u32;
        let chr = com_call_slot(ts_ptr, 3, (&mut chars as *mut u32) as u64, 0, 0);
        if chr < 0 {
            com_call_release(ts_sink);
            com_call_release(ts_ptr);
            return chr;
        }
        if (chars & MFCLOCK_CHARACTERISTICS_FLAG_FREQUENCY_10MHZ) == 0 {
            com_call_release(ts_sink);
            com_call_release(ts_ptr);
            return MF_E_CLOCK_NOT_SIMPLE;
        }
        (ts_ptr as usize, ts_sink as usize)
    };
    let (old_ts, old_ts_sink) = {
        let mut st = c.state.lock().unwrap_or_else(|e| e.into_inner());
        (
            std::mem::replace(&mut st.time_source, new_ts),
            std::mem::replace(&mut st.time_source_sink, new_ts_sink),
        )
    };
    if old_ts_sink != 0 {
        com_call_release(old_ts_sink as *mut c_void);
    }
    if old_ts != 0 {
        com_call_release(old_ts as *mut c_void);
    }
    S_OK
}

unsafe extern "win64" fn clock_get_time_source(this: usize, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    let Some(c) = clock_ref(this) else {
        return E_INVALIDARG;
    };
    let ts = {
        let st = c.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.time_source == 0 {
            return MF_E_CLOCK_NO_TIME_SOURCE;
        }
        com_call_add_ref(st.time_source as *mut c_void);
        st.time_source
    };
    std::ptr::write_unaligned(out, ts as *mut c_void);
    S_OK
}

unsafe extern "win64" fn clock_get_time(this: usize, out: *mut i64) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let Some(c) = clock_ref(this) else {
        return E_INVALIDARG;
    };
    let ts = retain_clock_time_source(c);
    if !ts.is_null() {
        let mut clock_time = 0i64;
        let mut sys_time = 0i64;
        // Time source frequency is verified 10 MHz (100ns units) on SetTimeSource.
        let hr = com_call_slot(
            ts,
            4,
            0,
            (&mut clock_time as *mut i64) as u64,
            (&mut sys_time as *mut i64) as u64,
        );
        com_call_release(ts);
        if hr < 0 {
            return hr;
        }
        std::ptr::write_unaligned(out, clock_time);
        return S_OK;
    }
    let t = c
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .current_time_100ns();
    std::ptr::write_unaligned(out, t);
    S_OK
}

unsafe extern "win64" fn clock_add_state_sink(this: usize, p_sink: *mut c_void) -> HRESULT {
    if p_sink.is_null() {
        return E_INVALIDARG;
    }
    let Some(c) = clock_ref(this) else {
        return E_INVALIDARG;
    };
    let mut st = c.state.lock().unwrap_or_else(|e| e.into_inner());
    if !st.sinks.contains(&(p_sink as usize)) {
        com_call_add_ref(p_sink);
        st.sinks.push(p_sink as usize);
    }
    S_OK
}

unsafe extern "win64" fn clock_remove_state_sink(this: usize, p_sink: *mut c_void) -> HRESULT {
    if p_sink.is_null() {
        return E_INVALIDARG;
    }
    let Some(c) = clock_ref(this) else {
        return E_INVALIDARG;
    };
    let removed = {
        let mut st = c.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(pos) = st.sinks.iter().position(|&s| s == p_sink as usize) {
            Some(st.sinks.remove(pos))
        } else {
            None
        }
    };
    if let Some(s) = removed {
        com_call_release(s as *mut c_void);
    }
    S_OK
}

unsafe extern "win64" fn clock_start(this: usize, start_offset: i64) -> HRESULT {
    let Some(c) = clock_ref(this) else {
        return E_INVALIDARG;
    };
    let sys_t = system_time_100ns();
    let (ts, ts_sink, sinks, was_paused_resume, mut eff_offset) = {
        let st = c.state.lock().unwrap_or_else(|e| e.into_inner());
        let resume =
            st.state == MFCLOCK_STATE_PAUSED && start_offset == PRESENTATION_CURRENT_POSITION;
        let offset = if start_offset == PRESENTATION_CURRENT_POSITION {
            st.current_time_100ns()
        } else {
            start_offset
        };
        if st.time_source != 0 {
            com_call_add_ref(st.time_source as *mut c_void);
        }
        if st.time_source_sink != 0 {
            com_call_add_ref(st.time_source_sink as *mut c_void);
        }
        let snap: Vec<usize> = st
            .sinks
            .iter()
            .copied()
            .inspect(|&p| {
                com_call_add_ref(p as *mut c_void);
            })
            .collect();
        (st.time_source, st.time_source_sink, snap, resume, offset)
    };
    // When an external time source is installed and Start(PRESENTATION_CURRENT_POSITION) is
    // called while already running, snapshot its live correlated time so OnClockStart preserves
    // the current position rather than rewinding to the previous base offset.
    if ts != 0 {
        if start_offset == PRESENTATION_CURRENT_POSITION && !was_paused_resume {
            let mut ts_time = 0i64;
            let mut ts_sys = 0i64;
            if com_call_slot(
                ts as *mut c_void,
                4,
                0,
                (&mut ts_time as *mut i64) as u64,
                (&mut ts_sys as *mut i64) as u64,
            ) >= 0
            {
                eff_offset = ts_time;
            }
        }
        com_call_release(ts as *mut c_void);
    }
    // Notify the installed presentation time source first; propagate failure without mutating
    // clock state or notifying downstream sinks.
    if ts_sink != 0 {
        let ts_hr = if was_paused_resume {
            com_call_slot(ts_sink as *mut c_void, 6, sys_t as u64, 0, 0)
        } else {
            com_call_slot(ts_sink as *mut c_void, 3, sys_t as u64, eff_offset as u64, 0)
        };
        com_call_release(ts_sink as *mut c_void);
        if ts_hr < 0 {
            for s in sinks {
                com_call_release(s as *mut c_void);
            }
            return ts_hr;
        }
    }
    let my_gen = {
        let mut st = c.state.lock().unwrap_or_else(|e| e.into_inner());
        if start_offset == PRESENTATION_CURRENT_POSITION
            && st.state == MFCLOCK_STATE_RUNNING
            && ts == 0
        {
            st.base_offset_100ns = st.current_time_100ns();
        } else {
            st.base_offset_100ns = eff_offset;
        }
        st.start_instant = Some(Instant::now());
        st.state = MFCLOCK_STATE_RUNNING;
        st.gen = st.gen.wrapping_add(1);
        st.gen
    };
    for s in sinks {
        if s != ts_sink {
            let still_current = c.state.lock().unwrap_or_else(|e| e.into_inner()).gen == my_gen;
            if still_current {
                if was_paused_resume {
                    // IMFClockStateSink::OnClockRestart is slot 6.
                    let _ = com_call_slot(s as *mut c_void, 6, sys_t as u64, 0, 0);
                } else {
                    // IMFClockStateSink::OnClockStart is slot 3.
                    let _ = com_call_slot(s as *mut c_void, 3, sys_t as u64, eff_offset as u64, 0);
                }
            }
        }
        com_call_release(s as *mut c_void);
    }
    S_OK
}

unsafe extern "win64" fn clock_stop(this: usize) -> HRESULT {
    let Some(c) = clock_ref(this) else {
        return E_INVALIDARG;
    };
    let sys_t = system_time_100ns();
    let (ts_sink, sinks) = {
        let st = c.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.time_source_sink != 0 {
            com_call_add_ref(st.time_source_sink as *mut c_void);
        }
        let snap: Vec<usize> = st
            .sinks
            .iter()
            .copied()
            .inspect(|&p| {
                com_call_add_ref(p as *mut c_void);
            })
            .collect();
        (st.time_source_sink, snap)
    };
    if ts_sink != 0 {
        let ts_hr = com_call_slot(ts_sink as *mut c_void, 4, sys_t as u64, 0, 0);
        com_call_release(ts_sink as *mut c_void);
        if ts_hr < 0 {
            for s in sinks {
                com_call_release(s as *mut c_void);
            }
            return ts_hr;
        }
    }
    let my_gen = {
        let mut st = c.state.lock().unwrap_or_else(|e| e.into_inner());
        st.state = MFCLOCK_STATE_STOPPED;
        st.base_offset_100ns = 0;
        st.start_instant = None;
        st.gen = st.gen.wrapping_add(1);
        st.gen
    };
    for s in sinks {
        if s != ts_sink && c.state.lock().unwrap_or_else(|e| e.into_inner()).gen == my_gen {
            // IMFClockStateSink::OnClockStop is slot 4.
            let _ = com_call_slot(s as *mut c_void, 4, sys_t as u64, 0, 0);
        }
        com_call_release(s as *mut c_void);
    }
    S_OK
}

unsafe extern "win64" fn clock_pause(this: usize) -> HRESULT {
    let Some(c) = clock_ref(this) else {
        return E_INVALIDARG;
    };
    let sys_t = system_time_100ns();
    let (ts_sink, sinks) = {
        let st = c.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.time_source_sink != 0 {
            com_call_add_ref(st.time_source_sink as *mut c_void);
        }
        let snap: Vec<usize> = st
            .sinks
            .iter()
            .copied()
            .inspect(|&p| {
                com_call_add_ref(p as *mut c_void);
            })
            .collect();
        (st.time_source_sink, snap)
    };
    if ts_sink != 0 {
        let ts_hr = com_call_slot(ts_sink as *mut c_void, 5, sys_t as u64, 0, 0);
        com_call_release(ts_sink as *mut c_void);
        if ts_hr < 0 {
            for s in sinks {
                com_call_release(s as *mut c_void);
            }
            return ts_hr;
        }
    }
    let my_gen = {
        let mut st = c.state.lock().unwrap_or_else(|e| e.into_inner());
        st.base_offset_100ns = st.current_time_100ns();
        st.start_instant = None;
        st.state = MFCLOCK_STATE_PAUSED;
        st.gen = st.gen.wrapping_add(1);
        st.gen
    };
    for s in sinks {
        if s != ts_sink && c.state.lock().unwrap_or_else(|e| e.into_inner()).gen == my_gen {
            // IMFClockStateSink::OnClockPause is slot 5.
            let _ = com_call_slot(s as *mut c_void, 5, sys_t as u64, 0, 0);
        }
        com_call_release(s as *mut c_void);
    }
    S_OK
}

fn presentation_clock_vtable() -> &'static [usize; 16] {
    static VTBL: OnceLock<[usize; 16]> = OnceLock::new();
    VTBL.get_or_init(|| {
        register_vtable([
            clock_qi as *const () as usize,
            clock_add_ref as *const () as usize,
            clock_release as *const () as usize,
            clock_get_characteristics as *const () as usize,
            clock_get_correlated_time as *const () as usize,
            clock_get_continuity_key as *const () as usize,
            clock_get_state as *const () as usize,
            clock_get_properties as *const () as usize,
            clock_set_time_source as *const () as usize,
            clock_get_time_source as *const () as usize,
            clock_get_time as *const () as usize,
            clock_add_state_sink as *const () as usize,
            clock_remove_state_sink as *const () as usize,
            clock_start as *const () as usize,
            clock_stop as *const () as usize,
            clock_pause as *const () as usize,
        ])
    })
}

unsafe fn create_presentation_clock() -> *mut c_void {
    let obj = Box::new(PresentationClockObj {
        vtbl: presentation_clock_vtable().as_ptr(),
        refs: AtomicU32::new(1),
        state: Mutex::new(ClockState {
            state: MFCLOCK_STATE_STOPPED,
            gen: 0,
            base_offset_100ns: 0,
            start_instant: None,
            time_source: 0,
            time_source_sink: 0,
            sinks: Vec::new(),
        }),
    });
    Box::into_raw(obj) as *mut c_void
}

pub(super) unsafe fn create_presentation_clock_out(pp_clock: *mut *mut c_void) -> HRESULT {
    if pp_clock.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_clock);
    std::ptr::write_unaligned(pp_clock, create_presentation_clock());
    S_OK
}

// ============================================================================
// Resolved Topology Pipeline & Real Source->Sink Sample Pump
// ============================================================================

struct ResolvedSource {
    source: usize, // AddRef'd IMFMediaSource*
    pd: usize,     // AddRef'd IMFPresentationDescriptor*
}

#[derive(Default)]
struct RouteResumeState {
    media_stream: usize,               // AddRef'd IMFMediaStream*
    buffered_samples: VecDeque<usize>, // AddRef'd IMFSample*
    source_eos: bool,
    eos_marker_cookie: Option<i64>,
    sink_drained: bool,
    ended: bool,
}

impl RouteResumeState {
    fn clear(&mut self) {
        if self.media_stream != 0 {
            let ms = std::mem::replace(&mut self.media_stream, 0);
            unsafe { com_call_release(ms as *mut c_void) };
        }
        for sample in self.buffered_samples.drain(..) {
            if sample != 0 {
                unsafe { com_call_release(sample as *mut c_void) };
            }
        }
        self.source_eos = false;
        self.eos_marker_cookie = None;
        self.sink_drained = false;
        self.ended = false;
    }
}

impl Drop for RouteResumeState {
    fn drop(&mut self) {
        self.clear();
    }
}

struct StreamRoute {
    source: usize,      // Non-owning key matching `ResolvedSource::source`
    stream_id: u32,
    stream_sink: usize, // AddRef'd IMFStreamSink*
    resume_state: RouteResumeState,
}

struct LoadedTopology {
    topology: usize, // AddRef'd IMFTopology*
    sources: Vec<ResolvedSource>,
    routes: Vec<StreamRoute>,
    sinks: Vec<usize>, // Deduplicated AddRef'd IMFMediaSink*
    started: bool,
    ended: bool,
}

impl LoadedTopology {
    unsafe fn retain_sources(&self) -> Vec<(usize, usize)> {
        self.sources
            .iter()
            .map(|rs| {
                com_call_add_ref(rs.source as *mut c_void);
                com_call_add_ref(rs.pd as *mut c_void);
                (rs.source, rs.pd)
            })
            .collect()
    }

    fn take_resume_states(&mut self) -> Vec<RouteResumeState> {
        self.routes
            .iter_mut()
            .map(|r| std::mem::take(&mut r.resume_state))
            .collect()
    }

    unsafe fn retain_routes(&self) -> Vec<(usize, u32, usize)> {
        self.routes
            .iter()
            .map(|r| {
                com_call_add_ref(r.stream_sink as *mut c_void);
                (r.source, r.stream_id, r.stream_sink)
            })
            .collect()
    }

    unsafe fn shutdown_and_release_except(mut self, keep_sinks: &[usize]) {
        for r in self.routes.drain(..) {
            if r.stream_sink != 0 {
                com_call_release(r.stream_sink as *mut c_void);
            }
        }
        let mut to_shutdown = Vec::new();
        for s in self.sinks.drain(..) {
            if s == 0 {
                continue;
            }
            if keep_sinks.contains(&s) {
                // Sink is still referenced by the current or a queued topology: release this
                // topology's reference without shutting the sink down.
                com_call_release(s as *mut c_void);
            } else {
                to_shutdown.push(s);
            }
        }
        shutdown_and_release_sinks(to_shutdown);
        for rs in self.sources.drain(..) {
            if rs.pd != 0 {
                com_call_release(rs.pd as *mut c_void);
            }
            if rs.source != 0 {
                com_call_release(rs.source as *mut c_void);
            }
        }
        if self.topology != 0 {
            let p = std::mem::replace(&mut self.topology, 0);
            com_call_release(p as *mut c_void);
        }
    }
}

impl Drop for LoadedTopology {
    fn drop(&mut self) {
        // Release refs only (never shut down sinks implicitly on Drop so failed topology
        // resolution never tears down a sink still owned by the caller or another topology).
        unsafe {
            for r in self.routes.drain(..) {
                if r.stream_sink != 0 {
                    com_call_release(r.stream_sink as *mut c_void);
                }
            }
            for s in self.sinks.drain(..) {
                if s != 0 {
                    com_call_release(s as *mut c_void);
                }
            }
            for rs in self.sources.drain(..) {
                if rs.pd != 0 {
                    com_call_release(rs.pd as *mut c_void);
                }
                if rs.source != 0 {
                    com_call_release(rs.source as *mut c_void);
                }
            }
            if self.topology != 0 {
                let p = std::mem::replace(&mut self.topology, 0);
                com_call_release(p as *mut c_void);
            }
        }
    }
}

/// RAII wrapper for an owned COM interface pointer (`AddRef`'d on creation, `Release`'d on drop).
struct ComRef(usize);

impl ComRef {
    #[inline]
    fn new(ptr: *mut c_void) -> Self {
        Self(ptr as usize)
    }

    #[inline]
    fn as_ptr(&self) -> *mut c_void {
        self.0 as *mut c_void
    }

    #[inline]
    fn is_null(&self) -> bool {
        self.0 == 0
    }
}

impl Drop for ComRef {
    fn drop(&mut self) {
        if self.0 != 0 {
            let p = std::mem::replace(&mut self.0, 0);
            unsafe { com_call_release(p as *mut c_void) };
        }
    }
}

enum DeferredPumpAction {
    Stop {
        eq: ComRef,
        clk: ComRef,
        sources: Vec<ComRef>,
    },
    CompletePause {
        eq: ComRef,
    },
    Close {
        eq: ComRef,
        clk: ComRef,
        topos: Vec<LoadedTopology>,
    },
    Shutdown {
        eq: ComRef,
        clk: ComRef,
        topos: Vec<LoadedTopology>,
    },
    ApplyTopology {
        apply_gen: u64,
        eq: ComRef,
        clk: ComRef,
        topo_qi: Option<ComRef>,
        ended_prev_topo: Option<ComRef>,
        stop_clock: bool,
        attach_sinks: Vec<ComRef>,
        dropped: Vec<LoadedTopology>,
        keep_sinks: Vec<usize>,
        restart_gen: Option<u64>,
    },
    Start {
        expected_gen: u64,
        tf_guid: Guid,
        pv_bytes: [u8; 24],
        start_offset: i64,
    },
}

struct PumpControl {
    started: bool,
    stop: bool,
    worker_tid: Option<ThreadId>,
    deferred: VecDeque<DeferredPumpAction>,
}

struct PumpHandle {
    ctrl: Arc<(Mutex<PumpControl>, Condvar)>,
    done: Arc<(Mutex<bool>, Condvar)>,
}

impl PumpHandle {
    fn is_done(&self) -> bool {
        *self.done.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn request_stop(&self) {
        let mut c = self.ctrl.0.lock().unwrap_or_else(|e| e.into_inner());
        c.stop = true;
        self.ctrl.1.notify_all();
    }

    fn stop_and_wait(&self) {
        let on_self = {
            let mut c = self.ctrl.0.lock().unwrap_or_else(|e| e.into_inner());
            c.stop = true;
            self.ctrl.1.notify_all();
            c.worker_tid == Some(std::thread::current().id())
        };
        if on_self {
            return;
        }
        let (m, cv) = &*self.done;
        let mut finished = m.lock().unwrap_or_else(|e| e.into_inner());
        while !*finished {
            finished = cv.wait(finished).unwrap_or_else(|e| e.into_inner());
        }
    }
}

thread_local! {
    static ACTIVE_PUMP: RefCell<Option<(usize, Arc<(Mutex<PumpControl>, Condvar)>)>> =
        const { RefCell::new(None) };
}

struct ActivePumpGuard;

impl Drop for ActivePumpGuard {
    fn drop(&mut self) {
        ACTIVE_PUMP.with(|slot| {
            *slot.borrow_mut() = None;
        });
    }
}

fn current_pump_ctrl_for(state_ptr: usize) -> Option<Arc<(Mutex<PumpControl>, Condvar)>> {
    ACTIVE_PUMP.with(|slot| {
        slot.borrow()
            .as_ref()
            .filter(|(ptr, _)| *ptr == state_ptr)
            .map(|(_, ctrl)| Arc::clone(ctrl))
    })
}

fn enqueue_deferred_action(
    ctrl: &(Mutex<PumpControl>, Condvar),
    action: DeferredPumpAction,
) {
    let mut c = ctrl.0.lock().unwrap_or_else(|e| e.into_inner());
    c.stop = true;
    c.deferred.push_back(action);
    ctrl.1.notify_all();
}

fn pop_deferred_action(ctrl: &(Mutex<PumpControl>, Condvar)) -> Option<DeferredPumpAction> {
    ctrl.0
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .deferred
        .pop_front()
}

fn pump_is_stopped(ctrl: &(Mutex<PumpControl>, Condvar)) -> bool {
    ctrl.0.lock().unwrap_or_else(|e| e.into_inner()).stop
}

fn pump_release_gate(ctrl: &(Mutex<PumpControl>, Condvar)) {
    let mut c = ctrl.0.lock().unwrap_or_else(|e| e.into_inner());
    c.started = true;
    ctrl.1.notify_all();
}

/// RAII owner of COM pointers captured by the pipeline pump thread so both normal exit and
/// `thread::spawn` failure release every reference cleanly.
struct PumpResources {
    eq_addr: usize,
    topo_addr: usize,
    sources: Vec<usize>,
    routes: Vec<(usize, u32, usize)>,
    initial_resume: Vec<RouteResumeState>,
}

impl Drop for PumpResources {
    fn drop(&mut self) {
        unsafe {
            for (_, _, ssink) in self.routes.drain(..) {
                if ssink != 0 {
                    com_call_release(ssink as *mut c_void);
                }
            }
            for src in self.sources.drain(..) {
                if src != 0 {
                    com_call_release(src as *mut c_void);
                }
            }
            if self.topo_addr != 0 {
                let p = std::mem::replace(&mut self.topo_addr, 0);
                com_call_release(p as *mut c_void);
            }
            if self.eq_addr != 0 {
                let p = std::mem::replace(&mut self.eq_addr, 0);
                com_call_release(p as *mut c_void);
            }
        }
    }
}

unsafe fn extract_event_unknown(ev: *mut c_void, riid: &Guid) -> *mut c_void {
    let mut pv = [0u8; 24];
    // IMFMediaEvent::GetValue is slot 36.
    if com_call_slot(ev, 36, pv.as_mut_ptr() as u64, 0, 0) < 0 {
        return std::ptr::null_mut();
    }
    let vt = std::ptr::read_unaligned(pv.as_ptr() as *const u16);
    let mut out: *mut c_void = std::ptr::null_mut();
    if vt == VT_UNKNOWN {
        let unk = std::ptr::read_unaligned(pv.as_ptr().add(8) as *const *mut c_void);
        if !unk.is_null() {
            let _ = com_call_qi(unk, riid, &mut out);
        }
    }
    let _ = PropVariantClear(pv.as_mut_ptr());
    out
}

unsafe fn stop_and_shutdown_topology_except(topo: LoadedTopology, keep_sinks: &[usize]) {
    for rs in &topo.sources {
        // IMFMediaSource::Stop is slot 10.
        let _ = com_call_slot(rs.source as *mut c_void, 10, 0, 0, 0);
    }
    // Flush every retired stream sink before releasing/preserving shared sinks so stale
    // scheduled samples from the replaced presentation never leak into a reused sink.
    for r in &topo.routes {
        if r.stream_sink != 0 {
            // IMFStreamSink::Flush is slot 12.
            let _ = com_call_slot(r.stream_sink as *mut c_void, 12, 0, 0, 0);
        }
    }
    topo.shutdown_and_release_except(keep_sinks);
}

unsafe fn execute_deferred_action(
    state: &Arc<Mutex<MediaSessionState>>,
    action: DeferredPumpAction,
) {
    match action {
        DeferredPumpAction::Stop { eq, clk, sources } => {
            let mut stop_hr = S_OK;
            for s in &sources {
                let hr = com_call_slot(s.as_ptr(), 10, 0, 0, 0);
                if hr < 0 && stop_hr >= 0 {
                    stop_hr = hr;
                }
            }
            let clk_hr = com_call_slot(clk.as_ptr(), 14, 0, 0, 0);
            if clk_hr < 0 && stop_hr >= 0 {
                stop_hr = clk_hr;
            }
            emit_session_event(
                eq.as_ptr(),
                ME_SESSION_STOPPED,
                stop_hr,
                std::ptr::null_mut(),
                None,
            );
        }
        DeferredPumpAction::CompletePause { eq } => {
            emit_session_event(eq.as_ptr(), ME_SESSION_PAUSED, S_OK, std::ptr::null_mut(), None);
        }
        DeferredPumpAction::Close { eq, clk, topos } => {
            let _ = com_call_slot(clk.as_ptr(), 14, 0, 0, 0);
            for t in topos {
                stop_and_shutdown_topology_except(t, &[]);
            }
            emit_session_event(eq.as_ptr(), ME_SESSION_CLOSED, S_OK, std::ptr::null_mut(), None);
        }
        DeferredPumpAction::Shutdown { eq, clk, topos } => {
            if !clk.is_null() {
                let _ = com_call_slot(clk.as_ptr(), 14, 0, 0, 0);
            }
            for t in topos {
                stop_and_shutdown_topology_except(t, &[]);
            }
            if !eq.is_null() {
                let _ = com_call_slot(eq.as_ptr(), 9, 0, 0, 0);
            }
        }
        DeferredPumpAction::ApplyTopology {
            apply_gen,
            eq,
            clk,
            topo_qi,
            ended_prev_topo,
            stop_clock,
            attach_sinks,
            dropped,
            keep_sinks,
            restart_gen,
        } => {
            if stop_clock {
                // IMFPresentationClock::Stop is slot 14.
                let _ = com_call_slot(clk.as_ptr(), 14, 0, 0, 0);
            }
            for t in dropped {
                stop_and_shutdown_topology_except(t, &keep_sinks);
            }
            if let Some(prev_topo) = ended_prev_topo {
                emit_session_event(
                    eq.as_ptr(),
                    ME_SESSION_TOPOLOGY_STATUS,
                    S_OK,
                    prev_topo.as_ptr(),
                    Some(MF_TOPOSTATUS_ENDED),
                );
            }
            let Some(topo_qi) = topo_qi else {
                emit_session_event(
                    eq.as_ptr(),
                    ME_SESSION_TOPOLOGY_SET,
                    S_OK,
                    std::ptr::null_mut(),
                    None,
                );
                return;
            };
            let attach_hr = if !attach_sinks.is_empty() {
                let raw: Vec<usize> = attach_sinks.iter().map(|c| c.0).collect();
                attach_clock_to_sinks(&raw, clk.as_ptr())
            } else {
                S_OK
            };
            if attach_hr < 0 {
                let (was_started, failed) = {
                    let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
                    if !st.shutdown && st.op_gen == apply_gen {
                        let was_started = st.run_state == SessionRunState::Started;
                        if was_started {
                            st.run_state = SessionRunState::Stopped;
                        }
                        (was_started, st.current_topology.take())
                    } else {
                        (false, None)
                    }
                };
                drop(failed);
                if was_started {
                    let _ = com_call_slot(clk.as_ptr(), 14, 0, 0, 0);
                }
                emit_session_event(
                    eq.as_ptr(),
                    ME_SESSION_TOPOLOGY_SET,
                    attach_hr,
                    topo_qi.as_ptr(),
                    None,
                );
                emit_session_event(eq.as_ptr(), ME_ERROR, attach_hr, std::ptr::null_mut(), None);
                return;
            }
            emit_session_event(
                eq.as_ptr(),
                ME_SESSION_TOPOLOGY_SET,
                S_OK,
                topo_qi.as_ptr(),
                None,
            );
            emit_session_event(
                eq.as_ptr(),
                ME_SESSION_TOPOLOGY_STATUS,
                S_OK,
                topo_qi.as_ptr(),
                Some(MF_TOPOSTATUS_READY),
            );
            if let Some(expected_gen) = restart_gen {
                let pv_empty = [0u8; 24];
                let hr = start_current_topology_sync(
                    state,
                    &Guid::ZERO,
                    pv_empty.as_ptr(),
                    0,
                    Some(expected_gen),
                );
                if hr < 0 {
                    {
                        let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
                        if !st.shutdown && st.op_gen == expected_gen {
                            st.run_state = SessionRunState::Stopped;
                        }
                    }
                    emit_session_event(eq.as_ptr(), ME_ERROR, hr, std::ptr::null_mut(), None);
                }
            }
        }
        DeferredPumpAction::Start {
            expected_gen,
            tf_guid,
            pv_bytes,
            start_offset,
        } => {
            let hr = start_current_topology_sync(
                state,
                &tf_guid,
                pv_bytes.as_ptr(),
                start_offset,
                Some(expected_gen),
            );
            if hr < 0 {
                let eq = {
                    let st = state.lock().unwrap_or_else(|e| e.into_inner());
                    if !st.shutdown && st.event_queue != 0 {
                        com_call_add_ref(st.event_queue as *mut c_void);
                        st.event_queue as *mut c_void
                    } else {
                        std::ptr::null_mut()
                    }
                };
                if !eq.is_null() {
                    emit_session_event(eq, ME_ERROR, hr, std::ptr::null_mut(), None);
                    com_call_release(eq);
                }
            }
        }
    }
}

/// Spawn a real Win32 worker thread driving `IMFMediaSource` -> `IMFMediaStream::RequestSample`
/// -> `IMFStreamSink::ProcessSample` until all streams and any queued topologies finish, or the
/// session stops/pauses/closes.
///
/// The worker waits on `PumpHandle::ctrl` until `pump_release_gate` is called so clock start and
/// `MESessionStarted` strictly precede `ProcessSample` and `MESessionEnded`.
unsafe fn spawn_pipeline_pump(
    state: Arc<Mutex<MediaSessionState>>,
    eq: *mut c_void,
    topology: *mut c_void,
    sources: Vec<usize>,              // AddRef'd IMFMediaSource*
    routes: Vec<(usize, u32, usize)>, // (source_key, stream_id, AddRef'd IMFStreamSink*)
    initial_resume: Vec<RouteResumeState>,
) -> Result<PumpHandle, HRESULT> {
    com_call_add_ref(eq);
    com_call_add_ref(topology);
    let initial_res = PumpResources {
        eq_addr: eq as usize,
        topo_addr: topology as usize,
        sources,
        routes,
        initial_resume,
    };

    let ctrl = Arc::new((
        Mutex::new(PumpControl {
            started: false,
            stop: false,
            worker_tid: None,
            deferred: VecDeque::new(),
        }),
        Condvar::new(),
    ));
    let done = Arc::new((Mutex::new(false), Condvar::new()));

    let ctrl_c = Arc::clone(&ctrl);
    let done_c = Arc::clone(&done);

    struct RoutePumpState {
        source_key: usize,
        stream_id: u32,
        stream_sink: usize, // Non-owning pointer kept alive by `res.routes`
        media_stream: usize, // AddRef'd IMFMediaStream* (0 until MENewStream/MEUpdatedStream)
        sink_demand: u32, // Outstanding MEStreamSinkRequestSample count from `stream_sink`
        pending_requests: u32, // In-flight IMFMediaStream::RequestSample calls
        buffered_samples: VecDeque<usize>, // AddRef'd IMFSample* waiting for `sink_demand > 0`
        source_eos: bool, // Stream emitted MEEndOfStream or returned MF_E_END_OF_STREAM
        eos_marker_cookie: Option<i64>, // End-of-segment marker placed on `stream_sink`
        sink_drained: bool, // True once `eos_marker_cookie` completes (or markers unsupported)
        ended: bool,
    }

    impl Drop for RoutePumpState {
        fn drop(&mut self) {
            unsafe {
                for sample in self.buffered_samples.drain(..) {
                    if sample != 0 {
                        com_call_release(sample as *mut c_void);
                    }
                }
                if self.media_stream != 0 {
                    let p = std::mem::replace(&mut self.media_stream, 0);
                    com_call_release(p as *mut c_void);
                }
            }
        }
    }

    let body: Box<dyn FnOnce() -> u32 + Send> = Box::new(move || {
        // Record our ThreadId and install the thread-local re-entrancy guard BEFORE waiting on
        // the start gate or invoking any COM callbacks.
        {
            let mut c = ctrl_c.0.lock().unwrap_or_else(|e| e.into_inner());
            c.worker_tid = Some(std::thread::current().id());
        }
        let state_ptr = Arc::as_ptr(&state) as usize;
        ACTIVE_PUMP.with(|slot| {
            *slot.borrow_mut() = Some((state_ptr, Arc::clone(&ctrl_c)));
        });
        let _active_guard = ActivePumpGuard;

        // Wait for session_start to finish clock->Start + MESessionStarted, or exit if stopped.
        {
            let mut c = ctrl_c.0.lock().unwrap_or_else(|e| e.into_inner());
            while !c.started && !c.stop {
                c = ctrl_c.1.wait(c).unwrap_or_else(|e| e.into_inner());
            }
        }

        let mut cur_res: Option<PumpResources> = Some(initial_res);

        'topology: while !pump_is_stopped(&ctrl_c) {
            let Some(res) = cur_res.as_mut() else {
                break;
            };
            let mut source_ended = vec![false; res.sources.len()];
            let mut saved_states: VecDeque<RouteResumeState> =
                res.initial_resume.drain(..).collect();
            let mut route_states: Vec<RoutePumpState> = res
                .routes
                .iter()
                .map(|&(source_key, stream_id, stream_sink)| {
                    let mut rs = saved_states.pop_front().unwrap_or_default();
                    RoutePumpState {
                        source_key,
                        stream_id,
                        stream_sink,
                        media_stream: std::mem::replace(&mut rs.media_stream, 0),
                        sink_demand: 0,
                        pending_requests: 0,
                        buffered_samples: std::mem::take(&mut rs.buffered_samples),
                        source_eos: rs.source_eos,
                        eos_marker_cookie: rs.eos_marker_cookie,
                        sink_drained: rs.sink_drained,
                        ended: rs.ended,
                    }
                })
                .collect();
            drop(saved_states);
            let mut fatal_err_hr: Option<HRESULT> = None;
            let mut natural_end = false;

            while !pump_is_stopped(&ctrl_c) {
                let mut progressed = false;

                // 1. Drain pending IMFStreamSink events for each route so we track exact
                //    MEStreamSinkRequestSample demand and never overrun limited-buffer sinks.
                for route in &mut route_states {
                    if route.ended || fatal_err_hr.is_some() || pump_is_stopped(&ctrl_c) {
                        continue;
                    }
                    for _ in 0..64 {
                        if route.ended || fatal_err_hr.is_some() || pump_is_stopped(&ctrl_c) {
                            break;
                        }
                        let mut ev: *mut c_void = std::ptr::null_mut();
                        let hr = com_call_slot(
                            route.stream_sink as *mut c_void,
                            3, // IMFMediaEventGenerator::GetEvent
                            MF_EVENT_FLAG_NO_WAIT as u64,
                            (&mut ev as *mut *mut c_void) as u64,
                            0,
                        );
                        if hr == MF_E_NO_EVENTS_AVAILABLE {
                            break;
                        }
                        if hr < 0 || ev.is_null() {
                            if hr < 0 && hr != MF_E_SHUTDOWN {
                                fatal_err_hr = Some(hr);
                            }
                            route.ended = true;
                            break;
                        }
                        progressed = true;
                        let mut met = 0u32;
                        let mut ev_hr: HRESULT = S_OK;
                        let _ = com_call_slot(ev, 33, (&mut met as *mut u32) as u64, 0, 0);
                        let _ = com_call_slot(ev, 35, (&mut ev_hr as *mut HRESULT) as u64, 0, 0);
                        if met == ME_STREAM_SINK_MARKER {
                            let mut matched_active = false;
                            if let Some(expected_cookie) = route.eos_marker_cookie {
                                let mut pv = [0u8; 24];
                                if com_call_slot(ev, 36, pv.as_mut_ptr() as u64, 0, 0) >= 0 {
                                    let vt = std::ptr::read_unaligned(pv.as_ptr() as *const u16);
                                    let val = std::ptr::read_unaligned(
                                        pv.as_ptr().add(8) as *const i64,
                                    );
                                    let _ = PropVariantClear(pv.as_mut_ptr());
                                    if vt == VT_I8 && val == expected_cookie {
                                        matched_active = true;
                                    }
                                }
                            }
                            com_call_release(ev);
                            if matched_active {
                                if ev_hr < 0 {
                                    if !pump_is_stopped(&ctrl_c) {
                                        fatal_err_hr = Some(ev_hr);
                                    }
                                    route.ended = true;
                                    break;
                                }
                                route.sink_drained = true;
                                route.ended = true;
                            }
                            // Unmatched markers (including E_ABORT from flushing a retired
                            // presentation or explicit seek on a reused sink) are ignored.
                            continue;
                        }
                        if met == ME_ERROR || ev_hr < 0 {
                            com_call_release(ev);
                            let err_hr = if ev_hr < 0 { ev_hr } else { E_FAIL };
                            fatal_err_hr = Some(err_hr);
                            route.ended = true;
                            break;
                        }
                        match met {
                            ME_STREAM_SINK_REQUEST_SAMPLE => {
                                route.sink_demand = route.sink_demand.saturating_add(1);
                            }
                            ME_STREAM_SINK_STOPPED | ME_STREAM_SINK_PAUSED => {
                                // Clear any stale pre-stop/pre-pause demand before subsequent
                                // fresh MEStreamSinkRequestSample events in the queue.
                                route.sink_demand = 0;
                            }
                            _ => {}
                        }
                        com_call_release(ev);
                    }
                    if fatal_err_hr.is_some() {
                        break;
                    }
                }
                if fatal_err_hr.is_some() || pump_is_stopped(&ctrl_c) {
                    break;
                }

                // 2. Poll each IMFMediaSource for MENewStream / MEUpdatedStream / MEEndOfPresentation.
                for (idx, &src) in res.sources.iter().enumerate() {
                    if source_ended[idx] || fatal_err_hr.is_some() || pump_is_stopped(&ctrl_c) {
                        continue;
                    }
                    let mut ev: *mut c_void = std::ptr::null_mut();
                    let hr = com_call_slot(
                        src as *mut c_void,
                        3, // IMFMediaEventGenerator::GetEvent
                        MF_EVENT_FLAG_NO_WAIT as u64,
                        (&mut ev as *mut *mut c_void) as u64,
                        0,
                    );
                    if hr == MF_E_NO_EVENTS_AVAILABLE {
                        continue;
                    }
                    if hr < 0 || ev.is_null() {
                        if hr < 0 && hr != MF_E_SHUTDOWN {
                            fatal_err_hr = Some(hr);
                            source_ended[idx] = true;
                            break;
                        }
                        source_ended[idx] = true;
                        continue;
                    }
                    progressed = true;
                    let mut met = 0u32;
                    let mut ev_hr: HRESULT = S_OK;
                    let _ = com_call_slot(ev, 33, (&mut met as *mut u32) as u64, 0, 0);
                    let _ = com_call_slot(ev, 35, (&mut ev_hr as *mut HRESULT) as u64, 0, 0);
                    if met == ME_ERROR || ev_hr < 0 {
                        let err_hr = if ev_hr < 0 { ev_hr } else { E_FAIL };
                        fatal_err_hr = Some(err_hr);
                        source_ended[idx] = true;
                        com_call_release(ev);
                        break;
                    }
                    match met {
                        ME_NEW_STREAM | ME_UPDATED_STREAM => {
                            let mstream = extract_event_unknown(ev, &IID_IMFMediaStream);
                            if !mstream.is_null() {
                                // IMFMediaStream::GetStreamDescriptor is slot 8.
                                let mut sd: *mut c_void = std::ptr::null_mut();
                                let mut sid = 0u32;
                                if com_call_slot(
                                    mstream,
                                    8,
                                    (&mut sd as *mut *mut c_void) as u64,
                                    0,
                                    0,
                                ) >= 0
                                    && !sd.is_null()
                                {
                                    // IMFStreamDescriptor::GetStreamIdentifier is slot 33.
                                    let _ =
                                        com_call_slot(sd, 33, (&mut sid as *mut u32) as u64, 0, 0);
                                    com_call_release(sd);
                                }
                                if let Some(route) = route_states
                                    .iter_mut()
                                    .find(|r| r.source_key == src && r.stream_id == sid)
                                {
                                    if route.media_stream != 0 {
                                        com_call_release(route.media_stream as *mut c_void);
                                    }
                                    route.media_stream = mstream as usize;
                                    route.pending_requests = 0;
                                    // Preserve restored EOS / pending marker drain state across
                                    // pause->resume MEUpdatedStream notifications.
                                    if met == ME_NEW_STREAM || !route.source_eos {
                                        route.source_eos = false;
                                        route.eos_marker_cookie = None;
                                        route.sink_drained = false;
                                        route.ended = false;
                                    }
                                } else {
                                    com_call_release(mstream);
                                }
                            }
                        }
                        ME_END_OF_PRESENTATION => {
                            source_ended[idx] = true;
                        }
                        ME_SOURCE_STOPPED | ME_SOURCE_PAUSED => {
                            // Consume stale stop/pause notifications from prior transitions
                            // without aborting an active Start() run.
                        }
                        _ => {}
                    }
                    com_call_release(ev);
                }
                if fatal_err_hr.is_some() || pump_is_stopped(&ctrl_c) {
                    break;
                }

                // 3. Poll each bound IMFMediaStream for MEMediaSample / MEEndOfStream.
                for route in &mut route_states {
                    if route.media_stream == 0
                        || route.ended
                        || fatal_err_hr.is_some()
                        || pump_is_stopped(&ctrl_c)
                    {
                        continue;
                    }
                    let mut ev: *mut c_void = std::ptr::null_mut();
                    let hr = com_call_slot(
                        route.media_stream as *mut c_void,
                        3,
                        MF_EVENT_FLAG_NO_WAIT as u64,
                        (&mut ev as *mut *mut c_void) as u64,
                        0,
                    );
                    if hr == MF_E_NO_EVENTS_AVAILABLE {
                        continue;
                    }
                    if hr < 0 || ev.is_null() {
                        if hr < 0 && hr != MF_E_SHUTDOWN {
                            fatal_err_hr = Some(hr);
                            route.ended = true;
                            break;
                        }
                        route.ended = true;
                        continue;
                    }
                    progressed = true;
                    let mut met = 0u32;
                    let mut ev_hr: HRESULT = S_OK;
                    let _ = com_call_slot(ev, 33, (&mut met as *mut u32) as u64, 0, 0);
                    let _ = com_call_slot(ev, 35, (&mut ev_hr as *mut HRESULT) as u64, 0, 0);
                    if met == ME_ERROR || ev_hr < 0 {
                        let err_hr = if ev_hr < 0 { ev_hr } else { E_FAIL };
                        fatal_err_hr = Some(err_hr);
                        route.ended = true;
                        com_call_release(ev);
                        break;
                    }
                    match met {
                        ME_MEDIA_SAMPLE => {
                            route.pending_requests = route.pending_requests.saturating_sub(1);
                            let sample = extract_event_unknown(ev, &IID_IMFSample);
                            if !sample.is_null() {
                                route.buffered_samples.push_back(sample as usize);
                            }
                        }
                        ME_END_OF_STREAM => {
                            route.pending_requests = 0;
                            route.source_eos = true;
                        }
                        ME_STREAM_STOPPED | ME_STREAM_PAUSED => {}
                        _ => {}
                    }
                    com_call_release(ev);
                }
                if fatal_err_hr.is_some() || pump_is_stopped(&ctrl_c) {
                    break;
                }

                // 4. Honor per-sink demand: deliver buffered samples only when `sink_demand > 0`
                //    and issue upstream `RequestSample` calls only up to remaining sink demand.
                for route in &mut route_states {
                    if route.ended || fatal_err_hr.is_some() || pump_is_stopped(&ctrl_c) {
                        continue;
                    }
                    while route.sink_demand > 0 && !route.buffered_samples.is_empty() {
                        if pump_is_stopped(&ctrl_c) {
                            break;
                        }
                        let sample = route.buffered_samples.pop_front().unwrap();
                        route.sink_demand -= 1;
                        progressed = true;
                        // IMFStreamSink::ProcessSample is slot 10.
                        let phr = com_call_slot(
                            route.stream_sink as *mut c_void,
                            10,
                            sample as u64,
                            0,
                            0,
                        );
                        com_call_release(sample as *mut c_void);
                        if phr < 0 {
                            fatal_err_hr = Some(phr);
                            route.ended = true;
                            break;
                        }
                    }
                    if route.ended || fatal_err_hr.is_some() || pump_is_stopped(&ctrl_c) {
                        if fatal_err_hr.is_some() {
                            break;
                        }
                        continue;
                    }
                    while route.media_stream != 0
                        && !route.source_eos
                        && !route.ended
                        && !pump_is_stopped(&ctrl_c)
                        && (route.buffered_samples.len() as u32)
                            .saturating_add(route.pending_requests)
                            < route.sink_demand
                    {
                        progressed = true;
                        // IMFMediaStream::RequestSample(NULL) is slot 9.
                        let rhr =
                            com_call_slot(route.media_stream as *mut c_void, 9, 0, 0, 0);
                        if rhr == MF_E_END_OF_STREAM {
                            // Documented normal end-of-stream return from RequestSample.
                            route.source_eos = true;
                            break;
                        } else if rhr < 0 {
                            fatal_err_hr = Some(rhr);
                            route.ended = true;
                            break;
                        } else {
                            route.pending_requests = route.pending_requests.saturating_add(1);
                        }
                    }
                    if fatal_err_hr.is_some() {
                        break;
                    }
                    if !route.ended
                        && route.source_eos
                        && route.buffered_samples.is_empty()
                        && route.pending_requests == 0
                    {
                        if route.sink_drained {
                            route.ended = true;
                            progressed = true;
                        } else if route.eos_marker_cookie.is_none() {
                            // Place an end-of-segment marker on the stream sink and wait for
                            // MEStreamSinkMarker so async/clock-scheduled sinks finish delivering
                            // their final buffered sample before the presentation is retired.
                            let cookie = alloc_eos_marker_cookie();
                            let mut pv_ctx = [0u8; 24];
                            std::ptr::write_unaligned(pv_ctx.as_mut_ptr() as *mut u16, VT_I8);
                            std::ptr::write_unaligned(
                                pv_ctx.as_mut_ptr().add(8) as *mut i64,
                                cookie,
                            );
                            // IMFStreamSink::PlaceMarker is slot 11.
                            let mhr = com_call_slot(
                                route.stream_sink as *mut c_void,
                                11,
                                MFSTREAMSINK_MARKER_ENDOFSEGMENT as u64,
                                0,
                                pv_ctx.as_ptr() as u64,
                            );
                            progressed = true;
                            if mhr >= 0 {
                                route.eos_marker_cookie = Some(cookie);
                            } else if mhr == E_NOTIMPL || mhr == MF_E_SHUTDOWN {
                                route.sink_drained = true;
                                route.ended = true;
                            } else {
                                fatal_err_hr = Some(mhr);
                                route.ended = true;
                                break;
                            }
                        }
                    }
                }
                if fatal_err_hr.is_some() || pump_is_stopped(&ctrl_c) {
                    break;
                }

                // 5. Check for natural end of the current topology once every routed stream
                //    (or every source) has drained cleanly.
                let all_routed_streams_done =
                    !route_states.is_empty() && route_states.iter().all(|r| r.ended);
                let all_sources_done = source_ended.iter().all(|&e| e)
                    && route_states.iter().all(|r| {
                        r.ended
                            || (r.media_stream == 0
                                && r.buffered_samples.is_empty()
                                && !r.source_eos
                                && r.eos_marker_cookie.is_none())
                    });
                if (all_routed_streams_done || all_sources_done) && !pump_is_stopped(&ctrl_c) {
                    natural_end = true;
                    break;
                }

                if !progressed {
                    let c = ctrl_c.0.lock().unwrap_or_else(|e| e.into_inner());
                    if !c.stop {
                        let _ = ctrl_c.1.wait_timeout(c, Duration::from_millis(1));
                    }
                }
            }

            // If the pump was stopped early during Pause() or an in-place Start(VT_EMPTY)
            // restart (not natural completion or fatal error), preserve each route's pending
            // EOS / marker / buffered-sample drain state on the current topology so resuming at
            // the current position finishes draining seamlessly.
            if !natural_end && fatal_err_hr.is_none() {
                let mut discarded_resume: Vec<RouteResumeState> = Vec::new();
                {
                    let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
                    if !st.shutdown
                        && (st.run_state == SessionRunState::Paused
                            || st.run_state == SessionRunState::Started)
                    {
                        if let Some(cur) = st.current_topology.as_mut() {
                            if cur.topology == res.topo_addr {
                                for (dst, src) in
                                    cur.routes.iter_mut().zip(route_states.iter_mut())
                                {
                                    let saved = RouteResumeState {
                                        media_stream: std::mem::replace(&mut src.media_stream, 0),
                                        buffered_samples: std::mem::take(&mut src.buffered_samples),
                                        source_eos: src.source_eos,
                                        eos_marker_cookie: src.eos_marker_cookie,
                                        sink_drained: src.sink_drained,
                                        ended: src.ended,
                                    };
                                    discarded_resume
                                        .push(std::mem::replace(&mut dst.resume_state, saved));
                                }
                            }
                        }
                    }
                }
                drop(discarded_resume);
            }

            // Release all route stream/sample references from this presentation before transitioning.
            drop(route_states);

            // On any fatal source/stream/sink error, halt the pipeline immediately: stop all
            // presentation sources and the presentation clock, commit Stopped + ended state, and
            // emit MEError after teardown so callers never observe stale running state or deadlock
            // waiting on unfulfilled sample requests.
            if let Some(err_hr) = fatal_err_hr {
                let cur_topo_addr = res.topo_addr;
                let cur_eq_addr = res.eq_addr;
                if !pump_is_stopped(&ctrl_c) {
                    for &s in &res.sources {
                        // IMFMediaSource::Stop is slot 10.
                        let _ = com_call_slot(s as *mut c_void, 10, 0, 0, 0);
                    }
                    let (clk, discarded_resume) = {
                        let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
                        let clk = if !st.shutdown && st.clock != 0 {
                            com_call_add_ref(st.clock as *mut c_void);
                            st.clock as *mut c_void
                        } else {
                            std::ptr::null_mut()
                        };
                        let discarded = if !st.shutdown {
                            if st.run_state == SessionRunState::Started {
                                st.run_state = SessionRunState::Stopped;
                            }
                            if let Some(cur) = st.current_topology.as_mut() {
                                if cur.topology == cur_topo_addr {
                                    cur.ended = true;
                                    cur.take_resume_states()
                                } else {
                                    Vec::new()
                                }
                            } else {
                                Vec::new()
                            }
                        } else {
                            Vec::new()
                        };
                        (clk, discarded)
                    };
                    drop(discarded_resume);
                    if !clk.is_null() {
                        // IMFPresentationClock::Stop is slot 14.
                        let _ = com_call_slot(clk, 14, 0, 0, 0);
                        com_call_release(clk);
                    }
                    emit_session_event(
                        cur_eq_addr as *mut c_void,
                        ME_ERROR,
                        err_hr,
                        std::ptr::null_mut(),
                        None,
                    );
                }
                break 'topology;
            }

            if !natural_end || pump_is_stopped(&ctrl_c) {
                break 'topology;
            }

            let cur_topo_addr = res.topo_addr;
            let cur_eq_addr = res.eq_addr;

            // Current topology ended cleanly: emit MF_TOPOSTATUS_ENDED, then promote the next
            // queued presentation if one was scheduled via SetTopology(0, next), or emit
            // MESessionEnded after the final presentation completes.
            emit_session_event(
                cur_eq_addr as *mut c_void,
                ME_SESSION_TOPOLOGY_STATUS,
                S_OK,
                cur_topo_addr as *mut c_void,
                Some(MF_TOPOSTATUS_ENDED),
            );

            enum NextStep {
                Abort,
                FinalEnded,
                Promote {
                    prev_topo: Option<LoadedTopology>,
                    keep_sinks: Vec<usize>,
                    eq: ComRef,
                    clk: ComRef,
                    next_topo_ptr: usize,
                    attach_sinks: Vec<ComRef>,
                    sources_pd: Vec<(usize, usize)>,
                    routes: Vec<(usize, u32, usize)>,
                },
            }

            let next_step = {
                let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
                if pump_is_stopped(&ctrl_c)
                    || st.shutdown
                    || st.run_state != SessionRunState::Started
                    || st.current_topology.as_ref().map(|c| c.topology) != Some(cur_topo_addr)
                {
                    NextStep::Abort
                } else if let Some(mut next_topo) = st.queued_topologies.pop_front() {
                    next_topo.started = true;
                    next_topo.ended = false;
                    let next_topo_ptr = next_topo.topology;
                    com_call_add_ref(next_topo_ptr as *mut c_void);
                    let attach_sinks: Vec<ComRef> = next_topo
                        .sinks
                        .iter()
                        .map(|&s| {
                            com_call_add_ref(s as *mut c_void);
                            ComRef::new(s as *mut c_void)
                        })
                        .collect();
                    let sources_pd = next_topo.retain_sources();
                    let routes = next_topo.retain_routes();
                    com_call_add_ref(st.event_queue as *mut c_void);
                    com_call_add_ref(st.clock as *mut c_void);
                    let eq = ComRef::new(st.event_queue as *mut c_void);
                    let clk = ComRef::new(st.clock as *mut c_void);
                    let prev_topo = st.current_topology.replace(next_topo);
                    let keep_sinks = collect_live_sinks(&st);
                    NextStep::Promote {
                        prev_topo,
                        keep_sinks,
                        eq,
                        clk,
                        next_topo_ptr,
                        attach_sinks,
                        sources_pd,
                        routes,
                    }
                } else {
                    if let Some(cur) = st.current_topology.as_mut() {
                        cur.ended = true;
                    }
                    NextStep::FinalEnded
                }
            };

            match next_step {
                NextStep::Abort => break 'topology,
                NextStep::FinalEnded => {
                    emit_session_event(
                        cur_eq_addr as *mut c_void,
                        ME_SESSION_ENDED,
                        S_OK,
                        std::ptr::null_mut(),
                        None,
                    );
                    break 'topology;
                }
                NextStep::Promote {
                    prev_topo,
                    keep_sinks,
                    eq,
                    clk,
                    next_topo_ptr,
                    attach_sinks,
                    sources_pd,
                    routes,
                } => {
                    // Release previous topology's pump references BEFORE tearing it down,
                    // preserving any sinks still shared with the promoted or pending topologies.
                    cur_res = None;
                    if let Some(prev) = prev_topo {
                        stop_and_shutdown_topology_except(prev, &keep_sinks);
                    }

                    if pump_is_stopped(&ctrl_c) {
                        drop(attach_sinks);
                        for (s, p) in sources_pd {
                            com_call_release(p as *mut c_void);
                            com_call_release(s as *mut c_void);
                        }
                        for (_, _, ssink) in routes {
                            com_call_release(ssink as *mut c_void);
                        }
                        com_call_release(next_topo_ptr as *mut c_void);
                        break 'topology;
                    }

                    // Attach presentation clock to the promoted topology's sinks and announce READY.
                    let attach_hr = if !attach_sinks.is_empty() {
                        let raw: Vec<usize> = attach_sinks.iter().map(|c| c.0).collect();
                        attach_clock_to_sinks(&raw, clk.as_ptr())
                    } else {
                        S_OK
                    };
                    drop(attach_sinks);
                    if attach_hr < 0 {
                        for (s, p) in sources_pd {
                            com_call_release(p as *mut c_void);
                            com_call_release(s as *mut c_void);
                        }
                        for (_, _, ssink) in routes {
                            com_call_release(ssink as *mut c_void);
                        }
                        let (was_started, failed) = {
                            let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
                            if !st.shutdown {
                                let was_started = st.run_state == SessionRunState::Started;
                                if was_started {
                                    st.run_state = SessionRunState::Stopped;
                                }
                                let f = if st
                                    .current_topology
                                    .as_ref()
                                    .is_some_and(|c| c.topology == next_topo_ptr)
                                {
                                    st.current_topology.take()
                                } else {
                                    None
                                };
                                (was_started, f)
                            } else {
                                (false, None)
                            }
                        };
                        drop(failed);
                        if was_started {
                            let _ = com_call_slot(clk.as_ptr(), 14, 0, 0, 0);
                        }
                        emit_session_event(
                            eq.as_ptr(),
                            ME_ERROR,
                            attach_hr,
                            std::ptr::null_mut(),
                            None,
                        );
                        com_call_release(next_topo_ptr as *mut c_void);
                        drop(eq);
                        drop(clk);
                        break 'topology;
                    }
                    emit_session_event(
                        eq.as_ptr(),
                        ME_SESSION_TOPOLOGY_STATUS,
                        S_OK,
                        next_topo_ptr as *mut c_void,
                        Some(MF_TOPOSTATUS_READY),
                    );

                    if pump_is_stopped(&ctrl_c) {
                        for (s, p) in sources_pd {
                            com_call_release(p as *mut c_void);
                            com_call_release(s as *mut c_void);
                        }
                        for (_, _, ssink) in routes {
                            com_call_release(ssink as *mut c_void);
                        }
                        com_call_release(next_topo_ptr as *mut c_void);
                        break 'topology;
                    }

                    // Start every source of the promoted presentation from its start (VT_EMPTY).
                    let pv_empty = [0u8; 24];
                    let mut started_next: Vec<usize> = Vec::with_capacity(sources_pd.len());
                    let mut start_err: Option<HRESULT> = None;
                    for &(src, pd) in &sources_pd {
                        let shr = com_call_slot(
                            src as *mut c_void,
                            9,
                            pd as u64,
                            (&Guid::ZERO as *const Guid) as u64,
                            pv_empty.as_ptr() as u64,
                        );
                        if shr < 0 {
                            start_err = Some(shr);
                            break;
                        }
                        started_next.push(src);
                    }
                    if let Some(shr) = start_err {
                        for s in started_next {
                            let _ = com_call_slot(s as *mut c_void, 10, 0, 0, 0);
                        }
                        for (s, p) in sources_pd {
                            com_call_release(p as *mut c_void);
                            com_call_release(s as *mut c_void);
                        }
                        for (_, _, ssink) in routes {
                            com_call_release(ssink as *mut c_void);
                        }
                        let was_started = {
                            let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
                            if !st.shutdown {
                                let ws = st.run_state == SessionRunState::Started;
                                if ws {
                                    st.run_state = SessionRunState::Stopped;
                                }
                                if let Some(cur) = st.current_topology.as_mut() {
                                    if cur.topology == next_topo_ptr {
                                        cur.ended = true;
                                    }
                                }
                                ws
                            } else {
                                false
                            }
                        };
                        if was_started {
                            let _ = com_call_slot(clk.as_ptr(), 14, 0, 0, 0);
                        }
                        emit_session_event(eq.as_ptr(), ME_ERROR, shr, std::ptr::null_mut(), None);
                        com_call_release(next_topo_ptr as *mut c_void);
                        break 'topology;
                    }

                    let mut next_pump_sources: Vec<usize> = Vec::with_capacity(sources_pd.len());
                    for (s, p) in sources_pd {
                        com_call_release(p as *mut c_void);
                        next_pump_sources.push(s);
                    }

                    if !pump_is_stopped(&ctrl_c) {
                        // Reset presentation clock to 0 and notify newly attached sinks via OnClockStart.
                        // Propagate clock startup failures honestly instead of stalling on a stopped clock.
                        let clk_hr = com_call_slot(clk.as_ptr(), 13, 0, 0, 0);
                        if clk_hr < 0 {
                            for s in next_pump_sources {
                                let _ = com_call_slot(s as *mut c_void, 10, 0, 0, 0);
                                com_call_release(s as *mut c_void);
                            }
                            for (_, _, ssink) in routes {
                                com_call_release(ssink as *mut c_void);
                            }
                            let was_started = {
                                let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
                                if !st.shutdown {
                                    let ws = st.run_state == SessionRunState::Started;
                                    if ws {
                                        st.run_state = SessionRunState::Stopped;
                                    }
                                    if let Some(cur) = st.current_topology.as_mut() {
                                        if cur.topology == next_topo_ptr {
                                            cur.ended = true;
                                        }
                                    }
                                    ws
                                } else {
                                    false
                                }
                            };
                            if was_started {
                                let _ = com_call_slot(clk.as_ptr(), 14, 0, 0, 0);
                            }
                            emit_session_event(
                                eq.as_ptr(),
                                ME_ERROR,
                                clk_hr,
                                std::ptr::null_mut(),
                                None,
                            );
                            com_call_release(next_topo_ptr as *mut c_void);
                            drop(eq);
                            drop(clk);
                            break 'topology;
                        }
                        let still_active = !pump_is_stopped(&ctrl_c) && {
                            let st = state.lock().unwrap_or_else(|e| e.into_inner());
                            !st.shutdown
                                && st.run_state == SessionRunState::Started
                                && st
                                    .current_topology
                                    .as_ref()
                                    .is_some_and(|c| c.topology == next_topo_ptr)
                        };
                        if !still_active {
                            for s in next_pump_sources {
                                com_call_release(s as *mut c_void);
                            }
                            for (_, _, ssink) in routes {
                                com_call_release(ssink as *mut c_void);
                            }
                            com_call_release(next_topo_ptr as *mut c_void);
                            drop(eq);
                            drop(clk);
                            break 'topology;
                        }
                        emit_session_event(
                            eq.as_ptr(),
                            ME_SESSION_TOPOLOGY_STATUS,
                            S_OK,
                            next_topo_ptr as *mut c_void,
                            Some(MF_TOPOSTATUS_STARTED_SOURCE),
                        );
                    }

                    // Transfer `eq` ownership into `cur_res` (add_ref for PumpResources, drop ComRef).
                    com_call_add_ref(eq.as_ptr());
                    let next_eq_addr = eq.0;
                    drop(eq);
                    drop(clk);
                    cur_res = Some(PumpResources {
                        eq_addr: next_eq_addr,
                        topo_addr: next_topo_ptr,
                        sources: next_pump_sources,
                        routes,
                        initial_resume: Vec::new(),
                    });
                }
            }
        }

        // Release all pump COM refs BEFORE running deferred re-entrant transitions and BEFORE
        // signaling `done` so callbacks & callers see zero dangling pump references.
        drop(cur_res);

        while let Some(action) = pop_deferred_action(&ctrl_c) {
            execute_deferred_action(&state, action);
        }

        {
            let (m, cv) = &*done_c;
            *m.lock().unwrap_or_else(|e| e.into_inner()) = true;
            cv.notify_all();
        }
        0
    });

    match crate::thread::spawn(body, 256 * 1024, false, false) {
        Ok(_thread) => {
            // Lifetime is synchronized via `done`.
            Ok(PumpHandle { ctrl, done })
        }
        Err(_) => {
            // `body` (and its captured `PumpResources`) dropped automatically, releasing all refs.
            Err(E_FAIL)
        }
    }
}

/// Validate and resolve a direct source→sink topology into a runnable [`LoadedTopology`].
/// Rejects unsupported topologies (transforms, tees, zero source nodes, missing source/descriptor
/// attributes, disconnected outputs, or unresolvable sinks) honestly with `MF_E_TOPO_UNSUPPORTED`.
unsafe fn resolve_topology_pipeline(p_topology: *mut c_void) -> Result<LoadedTopology, HRESULT> {
    let mut node_count = 0u16;
    // IMFTopology::GetNodeCount is slot 36.
    let hr = com_call_slot(p_topology, 36, (&mut node_count as *mut u16) as u64, 0, 0);
    if hr < 0 {
        return Err(hr);
    }

    let mut source_nodes: Vec<*mut c_void> = Vec::new();
    for i in 0..node_count {
        let mut node: *mut c_void = std::ptr::null_mut();
        // IMFTopology::GetNode is slot 37.
        if com_call_slot(
            p_topology,
            37,
            i as u64,
            (&mut node as *mut *mut c_void) as u64,
            0,
        ) < 0
            || node.is_null()
        {
            continue;
        }
        let mut ntype = u32::MAX;
        // IMFTopologyNode::GetNodeType is slot 35.
        let _ = com_call_slot(node, 35, (&mut ntype as *mut u32) as u64, 0, 0);
        match ntype {
            MF_TOPOLOGY_SOURCESTREAM_NODE => source_nodes.push(node),
            MF_TOPOLOGY_OUTPUT_NODE => {
                com_call_release(node);
            }
            MF_TOPOLOGY_TRANSFORM_NODE | MF_TOPOLOGY_TEE_NODE | _ => {
                com_call_release(node);
                for sn in source_nodes {
                    com_call_release(sn);
                }
                return Err(MF_E_TOPO_UNSUPPORTED);
            }
        }
    }

    if source_nodes.is_empty() {
        return Err(MF_E_TOPO_UNSUPPORTED);
    }

    com_call_add_ref(p_topology);
    let mut loaded = LoadedTopology {
        topology: p_topology as usize,
        sources: Vec::new(),
        routes: Vec::new(),
        sinks: Vec::new(),
        started: false,
        ended: false,
    };

    let mut result = Ok(());
    for &snode in &source_nodes {
        // Read mandatory attributes: MF_TOPONODE_SOURCE, MF_TOPONODE_PRESENTATION_DESCRIPTOR,
        // MF_TOPONODE_STREAM_DESCRIPTOR via IMFAttributes::GetUnknown (slot 17).
        let mut src: *mut c_void = std::ptr::null_mut();
        let mut pd: *mut c_void = std::ptr::null_mut();
        let mut sd: *mut c_void = std::ptr::null_mut();
        if com_call_slot(
            snode,
            17,
            (&MF_TOPONODE_SOURCE as *const Guid) as u64,
            (&IID_IMFMediaSource as *const Guid) as u64,
            (&mut src as *mut *mut c_void) as u64,
        ) < 0
            || src.is_null()
            || com_call_slot(
                snode,
                17,
                (&MF_TOPONODE_PRESENTATION_DESCRIPTOR as *const Guid) as u64,
                (&IID_IMFPresentationDescriptor as *const Guid) as u64,
                (&mut pd as *mut *mut c_void) as u64,
            ) < 0
            || pd.is_null()
            || com_call_slot(
                snode,
                17,
                (&MF_TOPONODE_STREAM_DESCRIPTOR as *const Guid) as u64,
                (&IID_IMFStreamDescriptor as *const Guid) as u64,
                (&mut sd as *mut *mut c_void) as u64,
            ) < 0
            || sd.is_null()
        {
            if !src.is_null() {
                com_call_release(src);
            }
            if !pd.is_null() {
                com_call_release(pd);
            }
            if !sd.is_null() {
                com_call_release(sd);
            }
            result = Err(MF_E_TOPO_UNSUPPORTED);
            break;
        }

        let mut stream_id = 0u32;
        let _ = com_call_slot(sd, 33, (&mut stream_id as *mut u32) as u64, 0, 0);
        com_call_release(sd);

        // Source node must have exactly one direct output connected to an MF_TOPOLOGY_OUTPUT_NODE.
        let mut out_count = 0u32;
        let mut out_node: *mut c_void = std::ptr::null_mut();
        let mut in_idx = 0u32;
        if com_call_slot(snode, 39, (&mut out_count as *mut u32) as u64, 0, 0) < 0
            || out_count != 1
            || com_call_slot(
                snode,
                43, // IMFTopologyNode::GetOutput
                0,
                (&mut out_node as *mut *mut c_void) as u64,
                (&mut in_idx as *mut u32) as u64,
            ) < 0
            || out_node.is_null()
        {
            com_call_release(src);
            com_call_release(pd);
            result = Err(MF_E_TOPO_UNSUPPORTED);
            break;
        }
        let mut out_type = u32::MAX;
        let _ = com_call_slot(out_node, 35, (&mut out_type as *mut u32) as u64, 0, 0);
        if out_type != MF_TOPOLOGY_OUTPUT_NODE {
            com_call_release(out_node);
            com_call_release(src);
            com_call_release(pd);
            result = Err(MF_E_TOPO_UNSUPPORTED);
            break;
        }

        // Resolve output node's object to `(Option<IMFMediaSink*>, IMFStreamSink*)`.
        let mut obj: *mut c_void = std::ptr::null_mut();
        if com_call_slot(out_node, 34, (&mut obj as *mut *mut c_void) as u64, 0, 0) < 0
            || obj.is_null()
        {
            com_call_release(out_node);
            com_call_release(src);
            com_call_release(pd);
            result = Err(MF_E_TOPO_UNSUPPORTED);
            break;
        }

        let mut media_sink: *mut c_void = std::ptr::null_mut();
        let mut stream_sink: *mut c_void = std::ptr::null_mut();
        if com_call_qi(obj, &IID_IMFStreamSink, &mut stream_sink) == S_OK && !stream_sink.is_null()
        {
            // IMFStreamSink::GetMediaSink is slot 7.
            let _ = com_call_slot(
                stream_sink,
                7,
                (&mut media_sink as *mut *mut c_void) as u64,
                0,
                0,
            );
        } else {
            if com_call_qi(obj, &IID_IMFMediaSink, &mut media_sink) != S_OK
                || media_sink.is_null()
            {
                let mut act: *mut c_void = std::ptr::null_mut();
                if com_call_qi(obj, &IID_IMFActivate, &mut act) == S_OK && !act.is_null() {
                    // IMFActivate::ActivateObject is slot 33.
                    let _ = com_call_slot(
                        act,
                        33,
                        (&IID_IMFMediaSink as *const Guid) as u64,
                        (&mut media_sink as *mut *mut c_void) as u64,
                        0,
                    );
                    com_call_release(act);
                }
            }
            if !media_sink.is_null() {
                let mut sink_stream_id = 0u32;
                let has_explicit_id = com_call_slot(
                    out_node,
                    7, // IMFAttributes::GetUINT32
                    (&MF_TOPONODE_STREAMID as *const Guid) as u64,
                    (&mut sink_stream_id as *mut u32) as u64,
                    0,
                ) >= 0;
                // IMFMediaSink::GetStreamSinkById is slot 8; GetStreamSinkByIndex is slot 7.
                let shr = com_call_slot(
                    media_sink,
                    8,
                    sink_stream_id as u64,
                    (&mut stream_sink as *mut *mut c_void) as u64,
                    0,
                );
                if (shr < 0 || stream_sink.is_null()) && !has_explicit_id {
                    let _ = com_call_slot(
                        media_sink,
                        7,
                        0,
                        (&mut stream_sink as *mut *mut c_void) as u64,
                        0,
                    );
                }
            }
        }
        com_call_release(obj);
        com_call_release(out_node);

        if stream_sink.is_null() {
            if !media_sink.is_null() {
                com_call_release(media_sink);
            }
            com_call_release(src);
            com_call_release(pd);
            result = Err(MF_E_TOPO_UNSUPPORTED);
            break;
        }

        // Reject duplicate (source, stream_id) fan-out routes (requires a tee node).
        if loaded
            .routes
            .iter()
            .any(|r| r.source == src as usize && r.stream_id == stream_id)
        {
            com_call_release(stream_sink);
            if !media_sink.is_null() {
                com_call_release(media_sink);
            }
            com_call_release(src);
            com_call_release(pd);
            result = Err(MF_E_TOPO_UNSUPPORTED);
            break;
        }

        // Deduplicate (source, pd) pairs and media sinks.
        if !loaded.sources.iter().any(|rs| rs.source == src as usize) {
            loaded.sources.push(ResolvedSource {
                source: src as usize,
                pd: pd as usize,
            });
        } else {
            com_call_release(src);
            com_call_release(pd);
        }
        if !media_sink.is_null() {
            if !loaded.sinks.contains(&(media_sink as usize)) {
                loaded.sinks.push(media_sink as usize);
            } else {
                com_call_release(media_sink);
            }
        }
        loaded.routes.push(StreamRoute {
            source: loaded
                .sources
                .iter()
                .find(|rs| rs.source == src as usize)
                .map(|rs| rs.source)
                .unwrap_or(src as usize),
            stream_id,
            stream_sink: stream_sink as usize,
            resume_state: RouteResumeState::default(),
        });
    }

    for sn in source_nodes {
        com_call_release(sn);
    }

    match result {
        Ok(()) => Ok(loaded),
        Err(e) => {
            // `loaded` drops automatically, releasing all partial refs cleanly.
            Err(e)
        }
    }
}

unsafe fn attach_clock_to_sinks(sinks: &[usize], clock: *mut c_void) -> HRESULT {
    let mut attached: Vec<usize> = Vec::with_capacity(sinks.len());
    for &s in sinks {
        if s == 0 {
            continue;
        }
        // IMFMediaSink::SetPresentationClock is vtable slot 9 (mfidl.h).
        let hr = com_call_slot(s as *mut c_void, 9, clock as u64, 0, 0);
        if hr < 0 {
            for prev in attached {
                let _ = com_call_slot(prev as *mut c_void, 9, 0, 0, 0);
            }
            return hr;
        }
        attached.push(s);
    }
    S_OK
}

unsafe fn shutdown_and_release_sinks(sinks: Vec<usize>) {
    for s in sinks {
        if s == 0 {
            continue;
        }
        // IMFMediaSink::Shutdown is slot 11.
        let _ = com_call_slot(s as *mut c_void, 11, 0, 0, 0);
        let mut sd: *mut c_void = std::ptr::null_mut();
        if com_call_qi(s as *mut c_void, &IID_IMFShutdown, &mut sd) == S_OK && !sd.is_null() {
            let _ = com_call_slot(sd, 3, 0, 0, 0);
            com_call_release(sd);
        }
        com_call_release(s as *mut c_void);
    }
}

// ============================================================================
// IMFMediaSession (inherits IMFMediaEventGenerator, slots 0..17) + IMFGetService
// ============================================================================

#[derive(Clone, Copy, PartialEq, Eq)]
enum SessionRunState {
    Stopped,
    Started,
    Paused,
    Closed,
}

struct MediaSessionState {
    shutdown: bool,
    run_state: SessionRunState,
    op_gen: u64,
    event_queue: usize, // AddRef'd IMFMediaEventQueue*
    clock: usize,       // AddRef'd IMFPresentationClock*
    current_topology: Option<LoadedTopology>,
    queued_topologies: VecDeque<LoadedTopology>,
    pump: Option<PumpHandle>,
    retiring_pumps: Vec<PumpHandle>,
}

fn take_all_pumps(st: &mut MediaSessionState) -> Vec<PumpHandle> {
    let mut pumps = std::mem::take(&mut st.retiring_pumps);
    if let Some(p) = st.pump.take() {
        pumps.push(p);
    }
    pumps
}

fn retire_active_pump(st: &mut MediaSessionState) {
    st.retiring_pumps.retain(|p| !p.is_done());
    if let Some(p) = st.pump.take() {
        p.request_stop();
        st.retiring_pumps.push(p);
    }
}

fn collect_live_sinks(st: &MediaSessionState) -> Vec<usize> {
    let mut sinks = Vec::new();
    if let Some(ref cur) = st.current_topology {
        sinks.extend_from_slice(&cur.sinks);
    }
    for q in &st.queued_topologies {
        sinks.extend_from_slice(&q.sinks);
    }
    sinks
}

impl Drop for MediaSessionState {
    fn drop(&mut self) {
        if let Some(p) = self.pump.take() {
            p.stop_and_wait();
        }
        for p in self.retiring_pumps.drain(..) {
            p.stop_and_wait();
        }
        if let Some(cur) = self.current_topology.take() {
            unsafe { cur.shutdown_and_release_except(&[]) };
        }
        for q in self.queued_topologies.drain(..) {
            unsafe { q.shutdown_and_release_except(&[]) };
        }
        if self.clock != 0 {
            let p = std::mem::replace(&mut self.clock, 0);
            unsafe { com_call_release(p as *mut c_void) };
        }
        if self.event_queue != 0 {
            let p = std::mem::replace(&mut self.event_queue, 0);
            unsafe { com_call_release(p as *mut c_void) };
        }
    }
}

#[repr(C)]
struct MediaSessionObj {
    vtbl_session: *const usize, // offset 0: IMFMediaSession (canonical IUnknown)
    vtbl_service: *const usize, // offset 8: IMFGetService
    refs: AtomicU32,
    state: Arc<Mutex<MediaSessionState>>,
}

impl Drop for MediaSessionObj {
    fn drop(&mut self) {
        let state_ptr = Arc::as_ptr(&self.state) as usize;
        if let Some(ctrl) = current_pump_ctrl_for(state_ptr) {
            {
                let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                st.shutdown = true;
                st.run_state = SessionRunState::Closed;
            }
            let mut c = ctrl.0.lock().unwrap_or_else(|e| e.into_inner());
            c.stop = true;
            ctrl.1.notify_all();
            return;
        }
        let pumps = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.shutdown = true;
            st.run_state = SessionRunState::Closed;
            take_all_pumps(&mut st)
        };
        for p in pumps {
            p.stop_and_wait();
        }
    }
}

const SESSION_SERVICE_OFFSET: usize = std::mem::offset_of!(MediaSessionObj, vtbl_service);

#[inline]
unsafe fn session_from_offset<'a>(this: usize, off: usize) -> Option<&'a MediaSessionObj> {
    if this < off || this - off == 0 {
        None
    } else {
        Some(&*((this - off) as *const MediaSessionObj))
    }
}

unsafe fn session_qi_inner(
    obj: &MediaSessionObj,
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
    let base = obj as *const MediaSessionObj as usize;
    if iid == IID_IUnknown || iid == IID_IMFMediaEventGenerator || iid == IID_IMFMediaSession {
        obj.refs.fetch_add(1, Ordering::AcqRel);
        std::ptr::write_unaligned(ppv, base as *mut c_void);
        S_OK
    } else if iid == IID_IMFGetService {
        obj.refs.fetch_add(1, Ordering::AcqRel);
        std::ptr::write_unaligned(ppv, (base + SESSION_SERVICE_OFFSET) as *mut c_void);
        S_OK
    } else {
        warn_qi_failed_once("IMFMediaSession", &iid);
        E_NOINTERFACE
    }
}

unsafe fn session_release_inner(base_ptr: *mut MediaSessionObj) -> u32 {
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

unsafe fn retain_session_eq(obj: &MediaSessionObj) -> Result<*mut c_void, HRESULT> {
    let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    if st.shutdown || st.event_queue == 0 {
        return Err(MF_E_SHUTDOWN);
    }
    com_call_add_ref(st.event_queue as *mut c_void);
    Ok(st.event_queue as *mut c_void)
}

unsafe fn emit_session_event(
    eq: *mut c_void,
    met: u32,
    hr_status: HRESULT,
    unk_payload: *mut c_void,
    topo_status: Option<u32>,
) {
    let mut pv = [0u8; 24];
    let pv_ptr = if !unk_payload.is_null() {
        std::ptr::write_unaligned(pv.as_mut_ptr() as *mut u16, VT_UNKNOWN);
        std::ptr::write_unaligned(pv.as_mut_ptr().add(8) as *mut usize, unk_payload as usize);
        pv.as_ptr()
    } else {
        std::ptr::null()
    };
    let mut ev: *mut c_void = std::ptr::null_mut();
    if MFCreateMediaEvent(met, &Guid::ZERO, hr_status, pv_ptr, &mut ev) >= 0 && !ev.is_null() {
        if let Some(status) = topo_status {
            let _ = com_call_slot(
                ev,
                21,
                (&MF_EVENT_TOPOLOGY_STATUS as *const Guid) as u64,
                status as u64,
                0,
            );
        }
        let _ = com_call_slot(eq, 6, ev as u64, 0, 0);
        com_call_release(ev);
    }
}

// Primary IMFMediaSession slots (0..17)
unsafe extern "win64" fn session_qi(
    this: usize,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let Some(obj) = session_from_offset(this, 0) else {
        write_null_out(ppv);
        return E_INVALIDARG;
    };
    session_qi_inner(obj, riid, ppv)
}

unsafe extern "win64" fn session_add_ref(this: usize) -> u32 {
    let Some(obj) = session_from_offset(this, 0) else {
        return 0;
    };
    obj.refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn session_release(this: usize) -> u32 {
    session_release_inner(this as *mut MediaSessionObj)
}

unsafe extern "win64" fn session_get_event(
    this: usize,
    dw_flags: u32,
    pp_event: *mut *mut c_void,
) -> HRESULT {
    if pp_event.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_event);
    let Some(obj) = session_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let eq = match retain_session_eq(obj) {
        Ok(q) => q,
        Err(hr) => return hr,
    };
    let hr = com_call_slot(eq, 3, dw_flags as u64, pp_event as u64, 0);
    com_call_release(eq);
    hr
}

unsafe extern "win64" fn session_begin_get_event(
    this: usize,
    p_callback: *mut c_void,
    punk_state: *mut c_void,
) -> HRESULT {
    let Some(obj) = session_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let eq = match retain_session_eq(obj) {
        Ok(q) => q,
        Err(hr) => return hr,
    };
    let hr = com_call_slot(eq, 4, p_callback as u64, punk_state as u64, 0);
    com_call_release(eq);
    hr
}

unsafe extern "win64" fn session_end_get_event(
    this: usize,
    p_result: *mut c_void,
    pp_event: *mut *mut c_void,
) -> HRESULT {
    if pp_event.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_event);
    let Some(obj) = session_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let eq = match retain_session_eq(obj) {
        Ok(q) => q,
        Err(hr) => return hr,
    };
    let hr = com_call_slot(eq, 5, p_result as u64, pp_event as u64, 0);
    com_call_release(eq);
    hr
}

unsafe extern "win64" fn session_queue_event(
    this: usize,
    met: u32,
    guid_ext: *const Guid,
    hr_status: HRESULT,
    pv_value: *const u8,
) -> HRESULT {
    let Some(obj) = session_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let eq = match retain_session_eq(obj) {
        Ok(q) => q,
        Err(hr) => return hr,
    };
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

unsafe fn session_clear_current_topology(
    obj: &MediaSessionObj,
    also_clear_queued: bool,
    p_topology: *mut c_void,
) -> HRESULT {
    let mut match_topo_qi: *mut c_void = std::ptr::null_mut();
    if !p_topology.is_null() {
        let qhr = com_call_qi(p_topology, &IID_IMFTopology, &mut match_topo_qi);
        if qhr < 0 || match_topo_qi.is_null() {
            return if qhr < 0 { qhr } else { E_NOINTERFACE };
        }
    }

    let state_ptr = Arc::as_ptr(&obj.state) as usize;
    let on_pump = current_pump_ctrl_for(state_ptr);
    let mut attach_sinks: Vec<usize> = Vec::new();
    let (
        matched,
        deferred_enqueued,
        apply_gen,
        restart_gen,
        stop_clock,
        eq,
        clk,
        ended_prev_topo,
        next_topo_qi,
        old_pumps,
        dropped,
        keep_sinks,
    ) = {
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.shutdown {
            drop(st);
            if !match_topo_qi.is_null() {
                com_call_release(match_topo_qi);
            }
            return MF_E_SHUTDOWN;
        }
        com_call_add_ref(st.event_queue as *mut c_void);
        com_call_add_ref(st.clock as *mut c_void);
        let eq = st.event_queue as *mut c_void;
        let clk = st.clock as *mut c_void;

        let matches_current = st
            .current_topology
            .as_ref()
            .is_some_and(|cur| match_topo_qi.is_null() || cur.topology == match_topo_qi as usize);
        if !matches_current {
            (
                false,
                false,
                0,
                None,
                false,
                eq,
                clk,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                Vec::new(),
                Vec::new(),
                Vec::new(),
            )
        } else {
            st.op_gen = st.op_gen.wrapping_add(1);
            let apply_gen = st.op_gen;
            let prev = st.current_topology.take().unwrap();
            let prev_was_ended = prev.ended;
            let ended_prev_topo = if prev.started && !prev.ended {
                com_call_add_ref(prev.topology as *mut c_void);
                prev.topology as *mut c_void
            } else {
                std::ptr::null_mut()
            };
            let mut old = vec![prev];
            let next = if also_clear_queued {
                old.extend(st.queued_topologies.drain(..));
                None
            } else {
                st.queued_topologies.pop_front()
            };

            let (next_topo_qi, restart_gen, stop_clock) = if let Some(next_topo) = next {
                let next_ptr = next_topo.topology as *mut c_void;
                com_call_add_ref(next_ptr);
                for &s in &next_topo.sinks {
                    com_call_add_ref(s as *mut c_void);
                    attach_sinks.push(s);
                }
                let should_restart =
                    st.run_state == SessionRunState::Started && !prev_was_ended;
                let stop_clock = !should_restart
                    && (st.run_state == SessionRunState::Started
                        || st.run_state == SessionRunState::Paused);
                if stop_clock {
                    st.run_state = SessionRunState::Stopped;
                }
                st.current_topology = Some(next_topo);
                (next_ptr, should_restart.then_some(apply_gen), stop_clock)
            } else {
                let stop_clock = st.run_state == SessionRunState::Started
                    || st.run_state == SessionRunState::Paused;
                if stop_clock {
                    st.run_state = SessionRunState::Stopped;
                }
                (std::ptr::null_mut(), None, stop_clock)
            };

            let keep_sinks = collect_live_sinks(&st);
            if let Some(ctrl) = on_pump {
                retire_active_pump(&mut st);
                let attach_refs = attach_sinks
                    .drain(..)
                    .map(|s| ComRef::new(s as *mut c_void))
                    .collect();
                drop(st);
                enqueue_deferred_action(
                    &ctrl,
                    DeferredPumpAction::ApplyTopology {
                        apply_gen,
                        eq: ComRef::new(eq),
                        clk: ComRef::new(clk),
                        topo_qi: (!next_topo_qi.is_null()).then(|| ComRef::new(next_topo_qi)),
                        ended_prev_topo: (!ended_prev_topo.is_null())
                            .then(|| ComRef::new(ended_prev_topo)),
                        stop_clock,
                        attach_sinks: attach_refs,
                        dropped: old,
                        keep_sinks,
                        restart_gen,
                    },
                );
                (
                    true,
                    true,
                    apply_gen,
                    None,
                    false,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    Vec::new(),
                    Vec::new(),
                    Vec::new(),
                )
            } else {
                let prev_pumps = take_all_pumps(&mut st);
                (
                    true,
                    false,
                    apply_gen,
                    restart_gen,
                    stop_clock,
                    eq,
                    clk,
                    ended_prev_topo,
                    next_topo_qi,
                    prev_pumps,
                    old,
                    keep_sinks,
                )
            }
        }
    };

    if !match_topo_qi.is_null() {
        com_call_release(match_topo_qi);
    }
    if deferred_enqueued {
        return S_OK;
    }
    if !matched {
        com_call_release(clk);
        emit_session_event(eq, ME_SESSION_TOPOLOGY_SET, S_OK, std::ptr::null_mut(), None);
        com_call_release(eq);
        return S_OK;
    }

    for p in old_pumps {
        p.stop_and_wait();
    }
    if stop_clock {
        // IMFPresentationClock::Stop is slot 14.
        let _ = com_call_slot(clk, 14, 0, 0, 0);
    }
    for t in dropped {
        stop_and_shutdown_topology_except(t, &keep_sinks);
    }
    if !ended_prev_topo.is_null() {
        emit_session_event(
            eq,
            ME_SESSION_TOPOLOGY_STATUS,
            S_OK,
            ended_prev_topo,
            Some(MF_TOPOSTATUS_ENDED),
        );
        com_call_release(ended_prev_topo);
    }

    if next_topo_qi.is_null() {
        com_call_release(clk);
        emit_session_event(eq, ME_SESSION_TOPOLOGY_SET, S_OK, std::ptr::null_mut(), None);
        com_call_release(eq);
        return S_OK;
    }

    let attach_hr = if !attach_sinks.is_empty() {
        let hr = attach_clock_to_sinks(&attach_sinks, clk);
        for s in attach_sinks {
            com_call_release(s as *mut c_void);
        }
        hr
    } else {
        S_OK
    };
    if attach_hr < 0 {
        let (was_started, failed) = {
            let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
            if !st.shutdown && st.op_gen == apply_gen {
                let was_started = st.run_state == SessionRunState::Started;
                if was_started {
                    st.run_state = SessionRunState::Stopped;
                }
                (was_started, st.current_topology.take())
            } else {
                (false, None)
            }
        };
        drop(failed);
        if was_started {
            let _ = com_call_slot(clk, 14, 0, 0, 0);
        }
        com_call_release(clk);
        emit_session_event(eq, ME_SESSION_TOPOLOGY_SET, attach_hr, next_topo_qi, None);
        com_call_release(next_topo_qi);
        com_call_release(eq);
        return attach_hr;
    }
    com_call_release(clk);

    emit_session_event(eq, ME_SESSION_TOPOLOGY_SET, S_OK, next_topo_qi, None);
    emit_session_event(
        eq,
        ME_SESSION_TOPOLOGY_STATUS,
        S_OK,
        next_topo_qi,
        Some(MF_TOPOSTATUS_READY),
    );
    com_call_release(next_topo_qi);

    let mut final_hr = S_OK;
    if let Some(expected_gen) = restart_gen {
        let pv_empty = [0u8; 24];
        let shr = start_current_topology_sync(
            &obj.state,
            &Guid::ZERO,
            pv_empty.as_ptr(),
            0,
            Some(expected_gen),
        );
        if shr < 0 {
            {
                let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
                if !st.shutdown && st.op_gen == expected_gen {
                    st.run_state = SessionRunState::Stopped;
                }
            }
            emit_session_event(eq, ME_ERROR, shr, std::ptr::null_mut(), None);
            final_hr = shr;
        }
    }
    com_call_release(eq);
    final_hr
}

unsafe extern "win64" fn session_set_topology(
    this: usize,
    dw_flags: u32,
    p_topology: *mut c_void,
) -> HRESULT {
    let Some(obj) = session_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    const MFSESSION_SETTOPOLOGY_VALID_MASK: u32 = MFSESSION_SETTOPOLOGY_IMMEDIATE
        | MFSESSION_SETTOPOLOGY_NORESOLUTION
        | MFSESSION_SETTOPOLOGY_CLEAR_CURRENT;
    if (dw_flags & !MFSESSION_SETTOPOLOGY_VALID_MASK) != 0 {
        return E_INVALIDARG;
    }
    if (dw_flags & MFSESSION_SETTOPOLOGY_CLEAR_CURRENT) != 0 {
        let also_clear_queued = (dw_flags & MFSESSION_SETTOPOLOGY_IMMEDIATE) != 0;
        return session_clear_current_topology(obj, also_clear_queued, p_topology);
    }
    if p_topology.is_null() {
        return E_POINTER;
    }
    let mut topo_qi: *mut c_void = std::ptr::null_mut();
    let qhr = com_call_qi(p_topology, &IID_IMFTopology, &mut topo_qi);
    if qhr < 0 || topo_qi.is_null() {
        return if qhr < 0 { qhr } else { E_NOINTERFACE };
    }

    let (eq, clk) = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.shutdown {
            drop(st);
            com_call_release(topo_qi);
            return MF_E_SHUTDOWN;
        }
        com_call_add_ref(st.event_queue as *mut c_void);
        com_call_add_ref(st.clock as *mut c_void);
        (st.event_queue as *mut c_void, st.clock as *mut c_void)
    };

    let resolved = match resolve_topology_pipeline(topo_qi) {
        Ok(l) => l,
        Err(hr) => {
            com_call_release(topo_qi);
            com_call_release(clk);
            com_call_release(eq);
            return hr;
        }
    };

    let immediate = (dw_flags & MFSESSION_SETTOPOLOGY_IMMEDIATE) != 0;
    let state_ptr = Arc::as_ptr(&obj.state) as usize;
    let on_pump = current_pump_ctrl_for(state_ptr);
    let mut attach_sinks: Vec<usize> = Vec::new();
    let (became_current, deferred_enqueued, apply_gen, restart_gen, old_pumps, dropped, keep_sinks) =
        {
            let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
            if st.shutdown {
                drop(st);
                drop(resolved);
                com_call_release(topo_qi);
                com_call_release(clk);
                com_call_release(eq);
                return MF_E_SHUTDOWN;
            }
            let prev_was_ended = st.current_topology.as_ref().is_some_and(|c| c.ended);
            let promote_now = immediate || st.current_topology.is_none() || prev_was_ended;
            if promote_now {
                st.op_gen = st.op_gen.wrapping_add(1);
                let apply_gen = st.op_gen;
                let should_restart =
                    immediate && st.run_state == SessionRunState::Started && !prev_was_ended;
                if prev_was_ended && !should_restart && st.run_state == SessionRunState::Started {
                    st.run_state = SessionRunState::Stopped;
                }
                let restart_gen = should_restart.then_some(apply_gen);
                for &s in &resolved.sinks {
                    com_call_add_ref(s as *mut c_void);
                    attach_sinks.push(s);
                }
                let mut old = Vec::new();
                if let Some(prev) = st.current_topology.replace(resolved) {
                    old.push(prev);
                }
                if immediate {
                    old.extend(st.queued_topologies.drain(..));
                }
                let keep_sinks = collect_live_sinks(&st);
                if let Some(ctrl) = on_pump {
                    retire_active_pump(&mut st);
                    let attach_refs = attach_sinks
                        .drain(..)
                        .map(|s| ComRef::new(s as *mut c_void))
                        .collect();
                    drop(st);
                    enqueue_deferred_action(
                        &ctrl,
                        DeferredPumpAction::ApplyTopology {
                            apply_gen,
                            eq: ComRef::new(eq),
                            clk: ComRef::new(clk),
                            topo_qi: Some(ComRef::new(topo_qi)),
                            ended_prev_topo: None,
                            stop_clock: false,
                            attach_sinks: attach_refs,
                            dropped: old,
                            keep_sinks,
                            restart_gen,
                        },
                    );
                    (true, true, apply_gen, None, Vec::new(), Vec::new(), Vec::new())
                } else {
                    let prev_pumps = take_all_pumps(&mut st);
                    (true, false, apply_gen, restart_gen, prev_pumps, old, keep_sinks)
                }
            } else {
                st.queued_topologies.push_back(resolved);
                (false, false, 0, None, Vec::new(), Vec::new(), Vec::new())
            }
        };

    if deferred_enqueued {
        return S_OK;
    }

    for p in old_pumps {
        p.stop_and_wait();
    }
    for t in dropped {
        stop_and_shutdown_topology_except(t, &keep_sinks);
    }
    let attach_hr = if !attach_sinks.is_empty() {
        let hr = attach_clock_to_sinks(&attach_sinks, clk);
        for s in attach_sinks {
            com_call_release(s as *mut c_void);
        }
        hr
    } else {
        S_OK
    };

    if attach_hr < 0 {
        let (was_started, failed) = {
            let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
            if !st.shutdown && st.op_gen == apply_gen {
                let was_started = st.run_state == SessionRunState::Started;
                if was_started {
                    st.run_state = SessionRunState::Stopped;
                }
                (was_started, st.current_topology.take())
            } else {
                (false, None)
            }
        };
        drop(failed);
        if was_started {
            let _ = com_call_slot(clk, 14, 0, 0, 0);
        }
        com_call_release(clk);
        emit_session_event(eq, ME_SESSION_TOPOLOGY_SET, attach_hr, topo_qi, None);
        com_call_release(topo_qi);
        com_call_release(eq);
        return attach_hr;
    }
    com_call_release(clk);

    // Emit MESessionTopologySet upon completing SetTopology (both active and queued).
    emit_session_event(eq, ME_SESSION_TOPOLOGY_SET, S_OK, topo_qi, None);

    if became_current {
        emit_session_event(
            eq,
            ME_SESSION_TOPOLOGY_STATUS,
            S_OK,
            topo_qi,
            Some(MF_TOPOSTATUS_READY),
        );
    }
    com_call_release(topo_qi);

    // Per IMFMediaSession::SetTopology, MFSESSION_SETTOPOLOGY_IMMEDIATE on a running session
    // starts the replacement presentation immediately.
    let mut final_hr = S_OK;
    if let Some(expected_gen) = restart_gen {
        let pv_empty = [0u8; 24];
        let shr = start_current_topology_sync(
            &obj.state,
            &Guid::ZERO,
            pv_empty.as_ptr(),
            0,
            Some(expected_gen),
        );
        if shr < 0 {
            {
                let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
                if !st.shutdown && st.op_gen == expected_gen {
                    st.run_state = SessionRunState::Stopped;
                }
            }
            emit_session_event(eq, ME_ERROR, shr, std::ptr::null_mut(), None);
            final_hr = shr;
        }
    }
    com_call_release(eq);
    final_hr
}

unsafe extern "win64" fn session_clear_topologies(this: usize) -> HRESULT {
    let Some(obj) = session_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let (eq, dropped, keep_sinks) = {
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.shutdown {
            return MF_E_SHUTDOWN;
        }
        com_call_add_ref(st.event_queue as *mut c_void);
        let q: Vec<LoadedTopology> = st.queued_topologies.drain(..).collect();
        let keep_sinks = collect_live_sinks(&st);
        (st.event_queue as *mut c_void, q, keep_sinks)
    };
    for t in dropped {
        t.shutdown_and_release_except(&keep_sinks);
    }
    emit_session_event(
        eq,
        ME_SESSION_TOPOLOGIES_CLEARED,
        S_OK,
        std::ptr::null_mut(),
        None,
    );
    com_call_release(eq);
    S_OK
}

unsafe fn start_current_topology_sync(
    state: &Arc<Mutex<MediaSessionState>>,
    tf_ptr: *const Guid,
    pvar_start_position: *const u8,
    start_offset: i64,
    expected_gen: Option<u64>,
) -> HRESULT {
    let (
        start_gen,
        prev_run_state,
        prev_cur_started,
        prev_cur_ended,
        old_pumps,
        eq,
        clk,
        topo_ptr,
        first_start,
        sources_pd,
        routes,
    ) = {
        let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
        if st.shutdown {
            return MF_E_SHUTDOWN;
        }
        if let Some(g) = expected_gen {
            if st.op_gen != g {
                return S_OK;
            }
        } else {
            st.op_gen = st.op_gen.wrapping_add(1);
        }
        let start_gen = st.op_gen;
        let prev_run_state = st.run_state;
        let Some(cur) = st.current_topology.as_mut() else {
            return MF_E_INVALIDREQUEST;
        };
        if cur.sources.is_empty() || cur.routes.is_empty() {
            return MF_E_TOPO_UNSUPPORTED;
        }
        let prev_cur_started = cur.started;
        let prev_cur_ended = cur.ended;
        let first_start = !cur.started;
        cur.ended = false;
        let topo_ptr = cur.topology;
        com_call_add_ref(topo_ptr as *mut c_void);
        let sources_pd = cur.retain_sources();
        let routes = cur.retain_routes();
        let eq = st.event_queue as *mut c_void;
        let clk = st.clock as *mut c_void;
        com_call_add_ref(eq);
        com_call_add_ref(clk);
        let old_pumps = take_all_pumps(&mut st);
        (
            start_gen,
            prev_run_state,
            prev_cur_started,
            prev_cur_ended,
            old_pumps,
            eq,
            clk,
            topo_ptr,
            first_start,
            sources_pd,
            routes,
        )
    };

    for p in old_pumps {
        p.stop_and_wait();
    }

    // Discard saved drain state on Stop -> Start or explicit VT_I8 seeks (outside the lock so COM
    // releases never happen while holding `state`). For Paused -> Start(VT_EMPTY) and in-place
    // Started -> Start(VT_EMPTY) restarts, keep the saved state intact until `IMFMediaSource::Start`
    // succeeds so pending EOS markers and buffered samples finish draining seamlessly.
    let is_current_pos_resume = (prev_run_state == SessionRunState::Paused
        || prev_run_state == SessionRunState::Started)
        && start_offset == PRESENTATION_CURRENT_POSITION;
    if !is_current_pos_resume {
        let discarded_resume = {
            let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(cur) = st.current_topology.as_mut() {
                if cur.topology == topo_ptr {
                    cur.take_resume_states()
                } else {
                    Vec::new()
                }
            } else {
                Vec::new()
            }
        };
        drop(discarded_resume);
    }

    // On an explicit seek restart (VT_I8 after initial start), flush sinks so stale queued
    // pre-seek samples are discarded before new samples arrive.
    let flushed_sinks = !first_start && start_offset != PRESENTATION_CURRENT_POSITION;
    if flushed_sinks {
        for &(_, _, ssink) in &routes {
            if ssink != 0 {
                // IMFStreamSink::Flush is slot 12.
                let _ = com_call_slot(ssink as *mut c_void, 12, 0, 0, 0);
            }
        }
    }

    // Actually start every IMFMediaSource in the topology before reporting success.
    // Keep separate AddRef'd rollback references so any error or concurrent shutdown can cleanly
    // stop every started source even after `pump_sources` moves into `spawn_pipeline_pump`.
    let mut started_sources: Vec<usize> = Vec::with_capacity(sources_pd.len());
    for &(src, pd) in &sources_pd {
        // IMFMediaSource::Start(pPresentationDescriptor, pguidTimeFormat, pvarStartPosition) is slot 9.
        let shr = com_call_slot(
            src as *mut c_void,
            9,
            pd as u64,
            tf_ptr as u64,
            pvar_start_position as u64,
        );
        if shr < 0 {
            // If we were paused and the very first source rejected Start(VT_EMPTY) before touching
            // sinks or clock, keep the consistent Paused state and saved resume state intact.
            // Otherwise (e.g., rejected seek during active playback or partial multi-source start),
            // stop every source and the presentation clock and commit a consistent Stopped state
            // so the session never stays Started with a running clock and no pump.
            let preserve_paused = prev_run_state == SessionRunState::Paused
                && is_current_pos_resume
                && started_sources.is_empty()
                && !flushed_sinks;
            if preserve_paused {
                let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
                if !st.shutdown && st.op_gen == start_gen {
                    if let Some(cur) = st.current_topology.as_mut() {
                        if cur.topology == topo_ptr {
                            cur.started = prev_cur_started;
                            cur.ended = prev_cur_ended;
                        }
                    }
                }
            } else {
                let was_active_or_paused = prev_run_state == SessionRunState::Started
                    || prev_run_state == SessionRunState::Paused;
                if was_active_or_paused {
                    for &(s, _) in &sources_pd {
                        let _ = com_call_slot(s as *mut c_void, 10, 0, 0, 0);
                    }
                    // IMFPresentationClock::Stop is slot 14.
                    let _ = com_call_slot(clk, 14, 0, 0, 0);
                } else {
                    for &started in &started_sources {
                        let _ = com_call_slot(started as *mut c_void, 10, 0, 0, 0);
                    }
                }
                let discarded_resume = {
                    let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
                    if !st.shutdown && st.op_gen == start_gen {
                        st.run_state = if prev_run_state == SessionRunState::Closed {
                            SessionRunState::Closed
                        } else {
                            SessionRunState::Stopped
                        };
                        if let Some(cur) = st.current_topology.as_mut() {
                            if cur.topology == topo_ptr {
                                cur.started = prev_cur_started;
                                cur.ended = prev_cur_ended;
                                cur.take_resume_states()
                            } else {
                                Vec::new()
                            }
                        } else {
                            Vec::new()
                        }
                    } else {
                        Vec::new()
                    }
                };
                drop(discarded_resume);
            }
            for started in started_sources {
                com_call_release(started as *mut c_void);
            }
            for (s, p) in sources_pd {
                com_call_release(p as *mut c_void);
                com_call_release(s as *mut c_void);
            }
            for (_, _, ssink) in routes {
                com_call_release(ssink as *mut c_void);
            }
            com_call_release(topo_ptr as *mut c_void);
            com_call_release(clk);
            com_call_release(eq);
            return shr;
        }
        com_call_add_ref(src as *mut c_void);
        started_sources.push(src);
    }

    // Transfer `sources` refs to the pump thread and release `pd` refs (no longer needed).
    let mut pump_sources: Vec<usize> = Vec::with_capacity(sources_pd.len());
    for (s, p) in sources_pd {
        com_call_release(p as *mut c_void);
        pump_sources.push(s);
    }

    let initial_resume = if is_current_pos_resume {
        let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(cur) = st.current_topology.as_mut() {
            if cur.topology == topo_ptr {
                cur.take_resume_states()
            } else {
                Vec::new()
            }
        } else {
            Vec::new()
        }
    } else {
        Vec::new()
    };

    let pump = match spawn_pipeline_pump(
        Arc::clone(state),
        eq,
        topo_ptr as *mut c_void,
        pump_sources,
        routes,
        initial_resume,
    ) {
        Ok(p) => p,
        Err(hr) => {
            for started in started_sources {
                let _ = com_call_slot(started as *mut c_void, 10, 0, 0, 0);
                com_call_release(started as *mut c_void);
            }
            if prev_run_state == SessionRunState::Started
                || prev_run_state == SessionRunState::Paused
            {
                let _ = com_call_slot(clk, 14, 0, 0, 0);
            }
            let discarded_resume = {
                let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
                if !st.shutdown && st.op_gen == start_gen {
                    st.run_state = if prev_run_state == SessionRunState::Closed {
                        SessionRunState::Closed
                    } else {
                        SessionRunState::Stopped
                    };
                    if let Some(cur) = st.current_topology.as_mut() {
                        if cur.topology == topo_ptr {
                            cur.started = prev_cur_started;
                            cur.ended = prev_cur_ended;
                            cur.take_resume_states()
                        } else {
                            Vec::new()
                        }
                    } else {
                        Vec::new()
                    }
                } else {
                    Vec::new()
                }
            };
            drop(discarded_resume);
            com_call_release(topo_ptr as *mut c_void);
            com_call_release(clk);
            com_call_release(eq);
            return hr;
        }
    };

    // Commit running state + pump handle unless Shutdown / Close / Stop / SetTopology raced.
    let commit_res: Result<
        (Arc<(Mutex<PumpControl>, Condvar)>, Option<PumpHandle>),
        (HRESULT, PumpHandle),
    > = {
        let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
        if st.shutdown {
            Err((MF_E_SHUTDOWN, pump))
        } else if st.op_gen != start_gen
            || st.run_state == SessionRunState::Closed
            || st.current_topology.as_ref().map(|c| c.topology) != Some(topo_ptr)
        {
            Err((MF_E_INVALID_STATE_TRANSITION, pump))
        } else {
            st.run_state = SessionRunState::Started;
            if let Some(cur) = st.current_topology.as_mut() {
                cur.started = true;
                cur.ended = false;
            }
            let gate = Arc::clone(&pump.ctrl);
            let prev = st.pump.replace(pump);
            Ok((gate, prev))
        }
    };

    let (pump_gate, replaced_pump) = match commit_res {
        Ok(ok) => ok,
        Err((err_hr, aborted_pump)) => {
            aborted_pump.stop_and_wait();
            for started in started_sources {
                let _ = com_call_slot(started as *mut c_void, 10, 0, 0, 0);
                com_call_release(started as *mut c_void);
            }
            com_call_release(topo_ptr as *mut c_void);
            com_call_release(clk);
            com_call_release(eq);
            return err_hr;
        }
    };

    if let Some(p) = replaced_pump {
        p.stop_and_wait();
    }

    // Start the presentation clock and emit STARTED_SOURCE + MESessionStarted BEFORE opening the
    // pump gate so OnClockStart and MESessionStarted strictly precede ProcessSample and
    // MESessionEnded. If IMFPresentationClock::Start fails (e.g., installed time source rejects
    // OnClockStart), roll back sources, pump, and session state and propagate the error honestly.
    let mut final_hr = S_OK;
    let mut should_release_gate = false;
    if !pump_is_stopped(&pump_gate) {
        // IMFPresentationClock::Start is slot 13.
        let clk_hr = com_call_slot(clk, 13, start_offset as u64, 0, 0);
        if clk_hr < 0 {
            let (aborted_pump, same_gen) = {
                let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
                let taken = if st
                    .pump
                    .as_ref()
                    .is_some_and(|p| Arc::ptr_eq(&p.ctrl, &pump_gate))
                {
                    st.pump.take()
                } else {
                    None
                };
                let same_gen = !st.shutdown && st.op_gen == start_gen;
                if same_gen {
                    st.run_state = if prev_run_state == SessionRunState::Closed {
                        SessionRunState::Closed
                    } else {
                        SessionRunState::Stopped
                    };
                    if let Some(cur) = st.current_topology.as_mut() {
                        if cur.topology == topo_ptr {
                            cur.started = prev_cur_started;
                            cur.ended = prev_cur_ended;
                        }
                    }
                }
                (taken, same_gen)
            };
            if let Some(p) = aborted_pump {
                p.stop_and_wait();
            } else {
                let mut c = pump_gate.0.lock().unwrap_or_else(|e| e.into_inner());
                c.stop = true;
                pump_gate.1.notify_all();
            }
            for started in started_sources {
                if same_gen {
                    let _ = com_call_slot(started as *mut c_void, 10, 0, 0, 0);
                }
                com_call_release(started as *mut c_void);
            }
            if same_gen
                && (prev_run_state == SessionRunState::Started
                    || prev_run_state == SessionRunState::Paused)
            {
                let _ = com_call_slot(clk, 14, 0, 0, 0);
            }
            final_hr = clk_hr;
        } else {
            for started in started_sources {
                com_call_release(started as *mut c_void);
            }
            // Revalidate after clock callbacks return: a re-entrant OnClockStart/OnClockRestart
            // callback may have called Stop/Pause/Close/Shutdown/SetTopology and canceled this
            // start. Never emit stale STARTED_SOURCE/MESessionStarted or open the pump gate if so.
            let still_active = {
                let st = state.lock().unwrap_or_else(|e| e.into_inner());
                !st.shutdown
                    && st.op_gen == start_gen
                    && st.run_state == SessionRunState::Started
                    && st
                        .pump
                        .as_ref()
                        .is_some_and(|p| Arc::ptr_eq(&p.ctrl, &pump_gate))
                    && !pump_is_stopped(&pump_gate)
            };
            if still_active {
                if first_start {
                    emit_session_event(
                        eq,
                        ME_SESSION_TOPOLOGY_STATUS,
                        S_OK,
                        topo_ptr as *mut c_void,
                        Some(MF_TOPOSTATUS_STARTED_SOURCE),
                    );
                }
                emit_session_event(eq, ME_SESSION_STARTED, S_OK, std::ptr::null_mut(), None);
                should_release_gate = true;
            }
        }
    } else {
        for started in started_sources {
            com_call_release(started as *mut c_void);
        }
    }
    com_call_release(clk);
    com_call_release(topo_ptr as *mut c_void);
    com_call_release(eq);

    if final_hr >= 0 && should_release_gate {
        pump_release_gate(&pump_gate);
    }
    final_hr
}

unsafe extern "win64" fn session_start(
    this: usize,
    pguid_time_format: *const Guid,
    pvar_start_position: *const u8,
) -> HRESULT {
    if pvar_start_position.is_null() {
        return E_POINTER;
    }
    let Some(obj) = session_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let tf_guid = if let Some(tf) = read_guid(pguid_time_format) {
        if tf != Guid::ZERO {
            return MF_E_UNSUPPORTED_TIME_FORMAT;
        }
        tf
    } else {
        Guid::ZERO
    };
    let vt = std::ptr::read_unaligned(pvar_start_position as *const u16);
    let start_offset = match vt {
        VT_EMPTY => PRESENTATION_CURRENT_POSITION,
        VT_I8 => std::ptr::read_unaligned(pvar_start_position.add(8) as *const i64),
        _ => return E_INVALIDARG,
    };

    let state_ptr = Arc::as_ptr(&obj.state) as usize;
    if let Some(ctrl) = current_pump_ctrl_for(state_ptr) {
        let expected_gen = {
            let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
            if st.shutdown {
                return MF_E_SHUTDOWN;
            }
            let Some(cur) = st.current_topology.as_ref() else {
                return MF_E_INVALIDREQUEST;
            };
            if cur.sources.is_empty() || cur.routes.is_empty() {
                return MF_E_TOPO_UNSUPPORTED;
            }
            st.op_gen = st.op_gen.wrapping_add(1);
            retire_active_pump(&mut st);
            st.op_gen
        };
        let mut pv_bytes = [0u8; 24];
        if vt == VT_I8 {
            std::ptr::write_unaligned(pv_bytes.as_mut_ptr() as *mut u16, VT_I8);
            std::ptr::write_unaligned(pv_bytes.as_mut_ptr().add(8) as *mut i64, start_offset);
        }
        enqueue_deferred_action(
            &ctrl,
            DeferredPumpAction::Start {
                expected_gen,
                tf_guid,
                pv_bytes,
                start_offset,
            },
        );
        return S_OK;
    }

    start_current_topology_sync(&obj.state, &tf_guid, pvar_start_position, start_offset, None)
}

unsafe extern "win64" fn session_pause(this: usize) -> HRESULT {
    let Some(obj) = session_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let state_ptr = Arc::as_ptr(&obj.state) as usize;
    let on_pump = current_pump_ctrl_for(state_ptr);

    // Snapshot sources without committing Paused or stopping the pump yet so any source rejecting
    // IMFMediaSource::Pause leaves playback running cleanly and propagates the failing HRESULT.
    let (pause_gen, eq, clk, sources_pd) = {
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.shutdown {
            return MF_E_SHUTDOWN;
        }
        if st.run_state != SessionRunState::Started {
            return MF_E_INVALID_STATE_TRANSITION;
        }
        st.op_gen = st.op_gen.wrapping_add(1);
        let pause_gen = st.op_gen;
        com_call_add_ref(st.event_queue as *mut c_void);
        com_call_add_ref(st.clock as *mut c_void);
        let eq = st.event_queue as *mut c_void;
        let clk = st.clock as *mut c_void;
        let sources_pd = st
            .current_topology
            .as_ref()
            .map(|c| c.retain_sources())
            .unwrap_or_default();
        (pause_gen, eq, clk, sources_pd)
    };

    let mut paused_so_far: Vec<(usize, usize)> = Vec::with_capacity(sources_pd.len());
    for &(src, pd) in &sources_pd {
        // IMFMediaSource::Pause is slot 11.
        let phr = com_call_slot(src as *mut c_void, 11, 0, 0, 0);
        if phr < 0 {
            // Roll back any already-paused earlier sources in a multi-source topology.
            let pv_empty = [0u8; 24];
            for (s, p) in paused_so_far {
                let _ = com_call_slot(
                    s as *mut c_void,
                    9,
                    p as u64,
                    (&Guid::ZERO as *const Guid) as u64,
                    pv_empty.as_ptr() as u64,
                );
            }
            for (s, p) in sources_pd {
                com_call_release(p as *mut c_void);
                com_call_release(s as *mut c_void);
            }
            com_call_release(clk);
            com_call_release(eq);
            return phr;
        }
        paused_so_far.push((src, pd));
    }

    // Pause the presentation clock BEFORE committing Paused or stopping the pump so an installed
    // time source rejecting OnClockPause rolls back cleanly and never leaves the clock running
    // while reporting MESessionPaused.
    // IMFPresentationClock::Pause is slot 15.
    let clk_hr = com_call_slot(clk, 15, 0, 0, 0);
    if clk_hr < 0 {
        let pv_empty = [0u8; 24];
        for (s, p) in paused_so_far {
            let _ = com_call_slot(
                s as *mut c_void,
                9,
                p as u64,
                (&Guid::ZERO as *const Guid) as u64,
                pv_empty.as_ptr() as u64,
            );
        }
        for (s, p) in sources_pd {
            com_call_release(p as *mut c_void);
            com_call_release(s as *mut c_void);
        }
        com_call_release(clk);
        com_call_release(eq);
        return clk_hr;
    }

    for (s, p) in sources_pd {
        com_call_release(p as *mut c_void);
        com_call_release(s as *mut c_void);
    }
    com_call_release(clk);

    // Sources and presentation clock paused cleanly: commit Paused and stop/defer the pump.
    let pumps = {
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.shutdown {
            drop(st);
            com_call_release(eq);
            return MF_E_SHUTDOWN;
        }
        if st.op_gen != pause_gen || st.run_state != SessionRunState::Started {
            drop(st);
            com_call_release(eq);
            return MF_E_INVALID_STATE_TRANSITION;
        }
        st.run_state = SessionRunState::Paused;
        if let Some(ctrl) = on_pump {
            retire_active_pump(&mut st);
            drop(st);
            enqueue_deferred_action(&ctrl, DeferredPumpAction::CompletePause { eq: ComRef::new(eq) });
            return S_OK;
        }
        take_all_pumps(&mut st)
    };
    for p in pumps {
        p.stop_and_wait();
    }
    emit_session_event(eq, ME_SESSION_PAUSED, S_OK, std::ptr::null_mut(), None);
    com_call_release(eq);
    S_OK
}

unsafe extern "win64" fn session_stop(this: usize) -> HRESULT {
    let Some(obj) = session_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let state_ptr = Arc::as_ptr(&obj.state) as usize;
    let on_pump = current_pump_ctrl_for(state_ptr);
    let (pumps, eq, clk, sources, discarded_resume) = {
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.shutdown {
            return MF_E_SHUTDOWN;
        }
        if st.run_state == SessionRunState::Closed {
            return MF_E_INVALID_STATE_TRANSITION;
        }
        st.run_state = SessionRunState::Stopped;
        st.op_gen = st.op_gen.wrapping_add(1);
        let discarded_resume = st
            .current_topology
            .as_mut()
            .map(|cur| cur.take_resume_states())
            .unwrap_or_default();
        com_call_add_ref(st.event_queue as *mut c_void);
        com_call_add_ref(st.clock as *mut c_void);
        let eq = st.event_queue as *mut c_void;
        let clk = st.clock as *mut c_void;
        let srcs: Vec<usize> = st
            .current_topology
            .as_ref()
            .map(|c| {
                c.sources
                    .iter()
                    .map(|rs| {
                        com_call_add_ref(rs.source as *mut c_void);
                        rs.source
                    })
                    .collect()
            })
            .unwrap_or_default();
        if let Some(ctrl) = on_pump {
            retire_active_pump(&mut st);
            drop(st);
            drop(discarded_resume);
            enqueue_deferred_action(
                &ctrl,
                DeferredPumpAction::Stop {
                    eq: ComRef::new(eq),
                    clk: ComRef::new(clk),
                    sources: srcs
                        .into_iter()
                        .map(|s| ComRef::new(s as *mut c_void))
                        .collect(),
                },
            );
            return S_OK;
        }
        let pumps = take_all_pumps(&mut st);
        (pumps, eq, clk, srcs, discarded_resume)
    };
    drop(discarded_resume);
    for p in pumps {
        p.stop_and_wait();
    }
    let mut stop_hr = S_OK;
    for s in sources {
        // IMFMediaSource::Stop is slot 10.
        let hr = com_call_slot(s as *mut c_void, 10, 0, 0, 0);
        if hr < 0 && stop_hr >= 0 {
            stop_hr = hr;
        }
        com_call_release(s as *mut c_void);
    }
    // IMFPresentationClock::Stop is slot 14.
    let clk_hr = com_call_slot(clk, 14, 0, 0, 0);
    if clk_hr < 0 && stop_hr >= 0 {
        stop_hr = clk_hr;
    }
    com_call_release(clk);
    emit_session_event(eq, ME_SESSION_STOPPED, stop_hr, std::ptr::null_mut(), None);
    com_call_release(eq);
    stop_hr
}

unsafe extern "win64" fn session_close(this: usize) -> HRESULT {
    let Some(obj) = session_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let state_ptr = Arc::as_ptr(&obj.state) as usize;
    let on_pump = current_pump_ctrl_for(state_ptr);
    let (pumps, eq, clk, topos) = {
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.shutdown {
            return MF_E_SHUTDOWN;
        }
        st.run_state = SessionRunState::Closed;
        st.op_gen = st.op_gen.wrapping_add(1);
        com_call_add_ref(st.event_queue as *mut c_void);
        com_call_add_ref(st.clock as *mut c_void);
        let eq = st.event_queue as *mut c_void;
        let clk = st.clock as *mut c_void;
        let mut topos = Vec::new();
        if let Some(cur) = st.current_topology.take() {
            topos.push(cur);
        }
        topos.extend(st.queued_topologies.drain(..));
        if let Some(ctrl) = on_pump {
            retire_active_pump(&mut st);
            drop(st);
            enqueue_deferred_action(
                &ctrl,
                DeferredPumpAction::Close {
                    eq: ComRef::new(eq),
                    clk: ComRef::new(clk),
                    topos,
                },
            );
            return S_OK;
        }
        let pumps = take_all_pumps(&mut st);
        (pumps, eq, clk, topos)
    };
    for p in pumps {
        p.stop_and_wait();
    }
    let _ = com_call_slot(clk, 14, 0, 0, 0);
    com_call_release(clk);
    for t in topos {
        stop_and_shutdown_topology_except(t, &[]);
    }
    emit_session_event(eq, ME_SESSION_CLOSED, S_OK, std::ptr::null_mut(), None);
    com_call_release(eq);
    S_OK
}

unsafe extern "win64" fn session_shutdown(this: usize) -> HRESULT {
    let Some(obj) = session_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let state_ptr = Arc::as_ptr(&obj.state) as usize;
    let on_pump = current_pump_ctrl_for(state_ptr);
    let (pumps, eq, clk, topos) = {
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.shutdown {
            return S_OK;
        }
        st.shutdown = true;
        st.run_state = SessionRunState::Closed;
        st.op_gen = st.op_gen.wrapping_add(1);
        let eq = st.event_queue;
        if eq != 0 {
            com_call_add_ref(eq as *mut c_void);
        }
        let clk = st.clock;
        if clk != 0 {
            com_call_add_ref(clk as *mut c_void);
        }
        let mut topos = Vec::new();
        if let Some(cur) = st.current_topology.take() {
            topos.push(cur);
        }
        topos.extend(st.queued_topologies.drain(..));
        if let Some(ctrl) = on_pump {
            retire_active_pump(&mut st);
            drop(st);
            enqueue_deferred_action(
                &ctrl,
                DeferredPumpAction::Shutdown {
                    eq: ComRef::new(eq as *mut c_void),
                    clk: ComRef::new(clk as *mut c_void),
                    topos,
                },
            );
            return S_OK;
        }
        let pumps = take_all_pumps(&mut st);
        (pumps, eq, clk, topos)
    };
    for p in pumps {
        p.stop_and_wait();
    }
    if clk != 0 {
        let _ = com_call_slot(clk as *mut c_void, 14, 0, 0, 0);
        com_call_release(clk as *mut c_void);
    }
    for t in topos {
        stop_and_shutdown_topology_except(t, &[]);
    }
    if eq != 0 {
        // IMFMediaEventQueue::Shutdown is slot 9.
        let _ = com_call_slot(eq as *mut c_void, 9, 0, 0, 0);
        com_call_release(eq as *mut c_void);
    }
    S_OK
}

unsafe extern "win64" fn session_get_clock(this: usize, pp_clock: *mut *mut c_void) -> HRESULT {
    if pp_clock.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_clock);
    let Some(obj) = session_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let clk = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.shutdown || st.clock == 0 {
            return MF_E_SHUTDOWN;
        }
        com_call_add_ref(st.clock as *mut c_void);
        st.clock
    };
    std::ptr::write_unaligned(pp_clock, clk as *mut c_void);
    S_OK
}

unsafe extern "win64" fn session_get_capabilities(this: usize, pdw_caps: *mut u32) -> HRESULT {
    if pdw_caps.is_null() {
        return E_POINTER;
    }
    let Some(obj) = session_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    if st.shutdown {
        return MF_E_SHUTDOWN;
    }
    let caps = if st.current_topology.is_some() {
        MFSESSIONCAP_START | MFSESSIONCAP_PAUSE
    } else {
        0
    };
    std::ptr::write_unaligned(pdw_caps, caps);
    S_OK
}

unsafe extern "win64" fn session_get_full_topology(
    this: usize,
    dw_flags: u32,
    topo_id: u64,
    pp_topo: *mut *mut c_void,
) -> HRESULT {
    if pp_topo.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_topo);
    let Some(obj) = session_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    if (dw_flags & MFSESSION_GETFULLTOPOLOGY_CURRENT) != 0 {
        let cur = {
            let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
            if st.shutdown {
                return MF_E_SHUTDOWN;
            }
            let Some(ref loaded) = st.current_topology else {
                return MF_E_INVALIDREQUEST;
            };
            com_call_add_ref(loaded.topology as *mut c_void);
            loaded.topology
        };
        std::ptr::write_unaligned(pp_topo, cur as *mut c_void);
        return S_OK;
    }

    let snapshot: Vec<usize> = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.shutdown {
            return MF_E_SHUTDOWN;
        }
        let mut all = Vec::with_capacity(1 + st.queued_topologies.len());
        if let Some(ref cur) = st.current_topology {
            if cur.topology != 0 {
                com_call_add_ref(cur.topology as *mut c_void);
                all.push(cur.topology);
            }
        }
        for q in &st.queued_topologies {
            if q.topology != 0 {
                com_call_add_ref(q.topology as *mut c_void);
                all.push(q.topology);
            }
        }
        all
    };

    let mut found: *mut c_void = std::ptr::null_mut();
    for t in snapshot {
        if found.is_null() {
            let mut id = 0u64;
            if com_call_slot(t as *mut c_void, 33, (&mut id as *mut u64) as u64, 0, 0) >= 0
                && id == topo_id
            {
                found = t as *mut c_void;
                continue;
            }
        }
        com_call_release(t as *mut c_void);
    }
    if found.is_null() {
        MF_E_NOT_FOUND
    } else {
        std::ptr::write_unaligned(pp_topo, found);
        S_OK
    }
}

// Secondary IMFGetService (slots 0..4)
unsafe extern "win64" fn session_svc_qi(
    this: usize,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let Some(obj) = session_from_offset(this, SESSION_SERVICE_OFFSET) else {
        write_null_out(ppv);
        return E_INVALIDARG;
    };
    session_qi_inner(obj, riid, ppv)
}

unsafe extern "win64" fn session_svc_add_ref(this: usize) -> u32 {
    let Some(obj) = session_from_offset(this, SESSION_SERVICE_OFFSET) else {
        return 0;
    };
    obj.refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn session_svc_release(this: usize) -> u32 {
    if this < SESSION_SERVICE_OFFSET {
        return 0;
    }
    session_release_inner((this - SESSION_SERVICE_OFFSET) as *mut MediaSessionObj)
}

// Based on Wine 11.23 dlls/mf/session.c `session_get_service_GetService` and
// `session_get_renderer_node_service` (LGPL-2.1-or-later).
unsafe extern "win64" fn session_get_service(
    this: usize,
    guid_service: *const Guid,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let (Some(obj), Some(svc), Some(iid)) = (
        session_from_offset(this, SESSION_SERVICE_OFFSET),
        read_guid(guid_service),
        read_guid(riid),
    ) else {
        return E_INVALIDARG;
    };

    let is_video_svc = svc == crate::misc::evr::MR_VIDEO_RENDER_SERVICE
        || svc == crate::misc::evr::MR_VIDEO_MIXER_SERVICE
        || svc == crate::misc::evr::MR_VIDEO_ACCELERATION_SERVICE;

    // Retain current topology sinks under lock, then invoke IMFGetService outside lock.
    let sinks: Vec<*mut c_void> = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.shutdown {
            return MF_E_SHUTDOWN;
        }
        if !is_video_svc {
            return MF_E_UNSUPPORTED_SERVICE;
        }
        let Some(ref topo) = st.current_topology else {
            return MF_E_UNSUPPORTED_SERVICE;
        };
        topo.sinks
            .iter()
            .filter(|&&s| s != 0)
            .map(|&s| {
                com_call_add_ref(s as *mut c_void);
                s as *mut c_void
            })
            .collect()
    };

    // Prefer sinks exposing IID_IMFVideoRenderer (matching Wine session_video_renderer_test_func),
    // then fall back to any sink whose IMFGetService resolves the requested service.
    let mut hr = MF_E_UNSUPPORTED_SERVICE;
    for prefer_vr in [true, false] {
        for &sink in &sinks {
            if prefer_vr {
                let mut vr: *mut c_void = std::ptr::null_mut();
                if com_call_qi(sink, &crate::misc::evr::IID_IMFVideoRenderer, &mut vr) < 0
                    || vr.is_null()
                {
                    continue;
                }
                com_call_release(vr);
            }
            let mut gs: *mut c_void = std::ptr::null_mut();
            if com_call_qi(sink, &IID_IMFGetService, &mut gs) >= 0 && !gs.is_null() {
                let ghr = com_call_slot(
                    gs,
                    3,
                    (&svc as *const Guid) as u64,
                    (&iid as *const Guid) as u64,
                    ppv as u64,
                );
                com_call_release(gs);
                if ghr >= 0 {
                    hr = ghr;
                    break;
                } else if hr == MF_E_UNSUPPORTED_SERVICE {
                    hr = ghr;
                }
            }
        }
        if hr >= 0 {
            break;
        }
    }

    for sink in sinks {
        com_call_release(sink);
    }
    hr
}

fn session_vtable() -> &'static [usize; 17] {
    static VTBL: OnceLock<[usize; 17]> = OnceLock::new();
    VTBL.get_or_init(|| {
        register_vtable([
            session_qi as *const () as usize,
            session_add_ref as *const () as usize,
            session_release as *const () as usize,
            session_get_event as *const () as usize,
            session_begin_get_event as *const () as usize,
            session_end_get_event as *const () as usize,
            session_queue_event as *const () as usize,
            session_set_topology as *const () as usize,
            session_clear_topologies as *const () as usize,
            session_start as *const () as usize,
            session_pause as *const () as usize,
            session_stop as *const () as usize,
            session_close as *const () as usize,
            session_shutdown as *const () as usize,
            session_get_clock as *const () as usize,
            session_get_capabilities as *const () as usize,
            session_get_full_topology as *const () as usize,
        ])
    })
}

fn session_service_vtable() -> &'static [usize; 4] {
    static VTBL: OnceLock<[usize; 4]> = OnceLock::new();
    VTBL.get_or_init(|| {
        register_vtable([
            session_svc_qi as *const () as usize,
            session_svc_add_ref as *const () as usize,
            session_svc_release as *const () as usize,
            session_get_service as *const () as usize,
        ])
    })
}

pub(super) unsafe fn create_media_session(
    _p_configuration: *mut c_void,
    pp_media_session: *mut *mut c_void,
) -> HRESULT {
    if pp_media_session.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_media_session);

    let mut eq: *mut c_void = std::ptr::null_mut();
    let hr = MFCreateEventQueue(&mut eq);
    if hr < 0 {
        return hr;
    }
    let clock = create_presentation_clock();

    let obj = Box::new(MediaSessionObj {
        vtbl_session: session_vtable().as_ptr(),
        vtbl_service: session_service_vtable().as_ptr(),
        refs: AtomicU32::new(1),
        state: Arc::new(Mutex::new(MediaSessionState {
            shutdown: false,
            run_state: SessionRunState::Stopped,
            op_gen: 0,
            event_queue: eq as usize,
            clock: clock as usize,
            current_topology: None,
            queued_topologies: VecDeque::new(),
            pump: None,
            retiring_pumps: Vec::new(),
        })),
    });
    std::ptr::write_unaligned(pp_media_session, Box::into_raw(obj) as *mut c_void);
    S_OK
}
