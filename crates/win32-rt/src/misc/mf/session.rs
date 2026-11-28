//! `IMFPresentationClock` and `IMFMediaSession` COM implementations for `mf.dll`.

use std::collections::VecDeque;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

use crate::com::{
    com_call_add_ref, com_call_qi, com_call_release, com_call_slot, com_call_slot_raw, read_guid,
    register_vtable, warn_qi_failed_once, write_null_out, Guid, IID_IUnknown,
};
use crate::misc::mfplat::{
    IID_IMFActivate, IID_IMFGetService, IID_IMFMediaEventGenerator, IID_IMFShutdown,
    MFCreateEventQueue, MFCreateMediaEvent, MF_E_INVALIDREQUEST, MF_E_INVALID_STATE_TRANSITION,
    MF_E_NOT_FOUND, MF_E_SHUTDOWN, MF_E_UNSUPPORTED_SERVICE,
};
use crate::types::{E_INVALIDARG, E_NOINTERFACE, E_POINTER, HRESULT, S_OK};

use super::{
    IID_IMFClock, IID_IMFMediaSession, IID_IMFMediaSink, IID_IMFPresentationClock, IID_IMFTopology,
    MFSESSIONCAP_PAUSE, MFSESSIONCAP_START, MFSESSION_GETFULLTOPOLOGY_CURRENT,
    MFSESSION_SETTOPOLOGY_IMMEDIATE, MF_E_CLOCK_NO_TIME_SOURCE, MF_E_UNSUPPORTED_TIME_FORMAT,
    MF_EVENT_TOPOLOGY_STATUS, MF_TOPOSTATUS_READY, MF_TOPOSTATUS_STARTED_SOURCE, ME_SESSION_CLOSED,
    ME_SESSION_PAUSED, ME_SESSION_STARTED, ME_SESSION_STOPPED, ME_SESSION_TOPOLOGIES_CLEARED,
    ME_SESSION_TOPOLOGY_STATUS, PRESENTATION_CURRENT_POSITION,
};

const VT_EMPTY: u16 = 0;
const VT_UNKNOWN: u16 = 13;
const VT_I8: u16 = 20;

const MFCLOCK_STATE_RUNNING: u32 = 1;
const MFCLOCK_STATE_STOPPED: u32 = 2;
const MFCLOCK_STATE_PAUSED: u32 = 3;
const MFCLOCK_CHARACTERISTICS_FLAG_FREQUENCY_10MHZ: u32 = 0x0000_0001;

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
    base_offset_100ns: i64,
    start_instant: Option<Instant>,
    time_source: usize, // AddRef'd IMFPresentationTimeSource*
    sinks: Vec<usize>,  // AddRef'd IMFClockStateSink*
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

// IMFClock (slots 3..8)
unsafe extern "win64" fn clock_get_correlated_time(
    this: usize,
    _reserved: u32,
    pll_clock_time: *mut i64,
    phns_sys_time: *mut i64,
) -> HRESULT {
    if pll_clock_time.is_null() || phns_sys_time.is_null() {
        return E_POINTER;
    }
    let Some(c) = clock_ref(this) else {
        return E_INVALIDARG;
    };
    let t = c.state.lock().unwrap_or_else(|e| e.into_inner()).current_time_100ns();
    std::ptr::write_unaligned(pll_clock_time, t);
    std::ptr::write_unaligned(phns_sys_time, system_time_100ns());
    S_OK
}

unsafe extern "win64" fn clock_get_characteristics(this: usize, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    if clock_ref(this).is_none() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(out, MFCLOCK_CHARACTERISTICS_FLAG_FREQUENCY_10MHZ);
    S_OK
}

unsafe extern "win64" fn clock_get_continuity_key(this: usize, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    if clock_ref(this).is_none() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(out, 0);
    S_OK
}

unsafe extern "win64" fn clock_get_state(this: usize, _reserved: u32, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let Some(c) = clock_ref(this) else {
        return E_INVALIDARG;
    };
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
    if clock_ref(this).is_none() {
        return E_INVALIDARG;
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
    if !p_ts.is_null() {
        com_call_add_ref(p_ts);
    }
    let old = {
        let mut st = c.state.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::replace(&mut st.time_source, p_ts as usize)
    };
    if old != 0 {
        com_call_release(old as *mut c_void);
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
    let t = c.state.lock().unwrap_or_else(|e| e.into_inner()).current_time_100ns();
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
    let (sinks, was_paused_resume, eff_offset) = {
        let mut st = c.state.lock().unwrap_or_else(|e| e.into_inner());
        let resume =
            st.state == MFCLOCK_STATE_PAUSED && start_offset == PRESENTATION_CURRENT_POSITION;
        let offset = if start_offset == PRESENTATION_CURRENT_POSITION {
            st.base_offset_100ns
        } else {
            start_offset
        };
        st.base_offset_100ns = offset;
        st.start_instant = Some(Instant::now());
        st.state = MFCLOCK_STATE_RUNNING;
        let snap: Vec<usize> = st
            .sinks
            .iter()
            .copied()
            .inspect(|&p| {
                com_call_add_ref(p as *mut c_void);
            })
            .collect();
        (snap, resume, offset)
    };
    for s in sinks {
        if was_paused_resume {
            // IMFClockStateSink::OnClockRestart is slot 6.
            let _ = com_call_slot(s as *mut c_void, 6, sys_t as u64, 0, 0);
        } else {
            // IMFClockStateSink::OnClockStart is slot 3.
            let _ = com_call_slot(s as *mut c_void, 3, sys_t as u64, eff_offset as u64, 0);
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
    let sinks: Vec<usize> = {
        let mut st = c.state.lock().unwrap_or_else(|e| e.into_inner());
        st.state = MFCLOCK_STATE_STOPPED;
        st.base_offset_100ns = 0;
        st.start_instant = None;
        st.sinks
            .iter()
            .copied()
            .inspect(|&p| {
                com_call_add_ref(p as *mut c_void);
            })
            .collect()
    };
    for s in sinks {
        // IMFClockStateSink::OnClockStop is slot 4.
        let _ = com_call_slot(s as *mut c_void, 4, sys_t as u64, 0, 0);
        com_call_release(s as *mut c_void);
    }
    S_OK
}

unsafe extern "win64" fn clock_pause(this: usize) -> HRESULT {
    let Some(c) = clock_ref(this) else {
        return E_INVALIDARG;
    };
    let sys_t = system_time_100ns();
    let sinks: Vec<usize> = {
        let mut st = c.state.lock().unwrap_or_else(|e| e.into_inner());
        st.base_offset_100ns = st.current_time_100ns();
        st.start_instant = None;
        st.state = MFCLOCK_STATE_PAUSED;
        st.sinks
            .iter()
            .copied()
            .inspect(|&p| {
                com_call_add_ref(p as *mut c_void);
            })
            .collect()
    };
    for s in sinks {
        // IMFClockStateSink::OnClockPause is slot 5.
        let _ = com_call_slot(s as *mut c_void, 5, sys_t as u64, 0, 0);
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
            clock_get_correlated_time as *const () as usize,
            clock_get_characteristics as *const () as usize,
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
            base_offset_100ns: 0,
            start_instant: None,
            time_source: 0,
            sinks: Vec::new(),
        }),
    });
    Box::into_raw(obj) as *mut c_void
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

struct LoadedTopology {
    topology: usize,   // AddRef'd IMFTopology*
    sinks: Vec<usize>, // AddRef'd IMFMediaSink* activated for this topology
    started: bool,
}

impl LoadedTopology {
    unsafe fn shutdown_and_release(self) {
        shutdown_and_release_sinks(self.sinks);
        if self.topology != 0 {
            com_call_release(self.topology as *mut c_void);
        }
    }
}

struct MediaSessionState {
    shutdown: bool,
    run_state: SessionRunState,
    event_queue: usize, // AddRef'd IMFMediaEventQueue*
    clock: usize,       // AddRef'd IMFPresentationClock*
    current_topology: Option<LoadedTopology>,
    queued_topologies: VecDeque<LoadedTopology>,
}

impl Drop for MediaSessionState {
    fn drop(&mut self) {
        if let Some(cur) = self.current_topology.take() {
            unsafe { cur.shutdown_and_release() };
        }
        for q in self.queued_topologies.drain(..) {
            unsafe { q.shutdown_and_release() };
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
    state: Mutex<MediaSessionState>,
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
            // IMFAttributes::SetUINT32 is slot 21.
            let _ = com_call_slot(
                ev,
                21,
                (&MF_EVENT_TOPOLOGY_STATUS as *const Guid) as u64,
                status as u64,
                0,
            );
        }
        // IMFMediaEventQueue::QueueEvent is slot 6.
        let _ = com_call_slot(eq, 6, ev as u64, 0, 0);
        com_call_release(ev);
    }
}

/// Resolve any `IMFActivate` output nodes on `p_topology` into `IMFMediaSink`s and attach
/// the session's presentation clock to them.
unsafe fn activate_topology_sinks(p_topology: *mut c_void, clock: *mut c_void) -> Vec<usize> {
    let mut sinks = Vec::new();
    let mut coll: *mut c_void = std::ptr::null_mut();
    // IMFTopology::GetOutputNodeCollection is slot 42.
    if com_call_slot(p_topology, 42, (&mut coll as *mut *mut c_void) as u64, 0, 0) < 0
        || coll.is_null()
    {
        return sinks;
    }
    let mut count = 0u32;
    if com_call_slot(coll, 3, (&mut count as *mut u32) as u64, 0, 0) >= 0 {
        for i in 0..count {
            let mut node: *mut c_void = std::ptr::null_mut();
            if com_call_slot(coll, 4, i as u64, (&mut node as *mut *mut c_void) as u64, 0) < 0
                || node.is_null()
            {
                continue;
            }
            let mut obj: *mut c_void = std::ptr::null_mut();
            // IMFTopologyNode::GetObject is slot 34.
            if com_call_slot(node, 34, (&mut obj as *mut *mut c_void) as u64, 0, 0) >= 0
                && !obj.is_null()
            {
                let mut sink: *mut c_void = std::ptr::null_mut();
                if com_call_qi(obj, &IID_IMFMediaSink, &mut sink) == S_OK && !sink.is_null() {
                    // Already an IMFMediaSink.
                } else {
                    let mut act: *mut c_void = std::ptr::null_mut();
                    if com_call_qi(obj, &IID_IMFActivate, &mut act) == S_OK && !act.is_null() {
                        // IMFActivate::ActivateObject is slot 33.
                        let _ = com_call_slot(
                            act,
                            33,
                            (&IID_IMFMediaSink as *const Guid) as u64,
                            (&mut sink as *mut *mut c_void) as u64,
                            0,
                        );
                        com_call_release(act);
                    }
                }
                if !sink.is_null() {
                    // IMFMediaSink::SetPresentationClock is slot 10.
                    let _ = com_call_slot(sink, 10, clock as u64, 0, 0);
                    sinks.push(sink as usize);
                }
                com_call_release(obj);
            }
            com_call_release(node);
        }
    }
    com_call_release(coll);
    sinks
}

unsafe fn shutdown_and_release_sinks(sinks: Vec<usize>) {
    for s in sinks {
        if s == 0 {
            continue;
        }
        // IMFMediaSink::Shutdown is slot 11.
        let _ = com_call_slot(s as *mut c_void, 11, 0, 0, 0);
        // Also invoke IMFShutdown if implemented separately.
        let mut sd: *mut c_void = std::ptr::null_mut();
        if com_call_qi(s as *mut c_void, &IID_IMFShutdown, &mut sd) == S_OK && !sd.is_null() {
            let _ = com_call_slot(sd, 3, 0, 0, 0);
            com_call_release(sd);
        }
        com_call_release(s as *mut c_void);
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

unsafe extern "win64" fn session_set_topology(
    this: usize,
    dw_flags: u32,
    p_topology: *mut c_void,
) -> HRESULT {
    if p_topology.is_null() {
        return E_POINTER;
    }
    let Some(obj) = session_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    // Verify caller passed a valid IMFTopology.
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

    let new_sinks = activate_topology_sinks(topo_qi, clk);
    com_call_release(clk);

    let dropped: Vec<LoadedTopology> = {
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.shutdown {
            drop(st);
            shutdown_and_release_sinks(new_sinks);
            com_call_release(topo_qi);
            com_call_release(eq);
            return MF_E_SHUTDOWN;
        }
        let loaded = LoadedTopology {
            topology: topo_qi as usize,
            sinks: new_sinks,
            started: false,
        };
        let immediate = (dw_flags & MFSESSION_SETTOPOLOGY_IMMEDIATE) != 0;
        if immediate || st.current_topology.is_none() {
            let mut old = Vec::new();
            if let Some(prev) = st.current_topology.replace(loaded) {
                old.push(prev);
            }
            if immediate {
                old.extend(st.queued_topologies.drain(..));
            }
            old
        } else {
            st.queued_topologies.push_back(loaded);
            Vec::new()
        }
    };

    for t in dropped {
        t.shutdown_and_release();
    }

    emit_session_event(
        eq,
        ME_SESSION_TOPOLOGY_STATUS,
        S_OK,
        p_topology,
        Some(MF_TOPOSTATUS_READY),
    );
    com_call_release(eq);
    S_OK
}

unsafe extern "win64" fn session_clear_topologies(this: usize) -> HRESULT {
    let Some(obj) = session_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let (eq, dropped) = {
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.shutdown {
            return MF_E_SHUTDOWN;
        }
        com_call_add_ref(st.event_queue as *mut c_void);
        let q: Vec<LoadedTopology> = st.queued_topologies.drain(..).collect();
        (st.event_queue as *mut c_void, q)
    };
    for t in dropped {
        t.shutdown_and_release();
    }
    emit_session_event(eq, ME_SESSION_TOPOLOGIES_CLEARED, S_OK, std::ptr::null_mut(), None);
    com_call_release(eq);
    S_OK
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
    if let Some(tf) = read_guid(pguid_time_format) {
        if tf != Guid::ZERO {
            return MF_E_UNSUPPORTED_TIME_FORMAT;
        }
    }
    let vt = std::ptr::read_unaligned(pvar_start_position as *const u16);
    let start_offset = match vt {
        VT_EMPTY => PRESENTATION_CURRENT_POSITION,
        VT_I8 => std::ptr::read_unaligned(pvar_start_position.add(8) as *const i64),
        _ => return E_INVALIDARG,
    };

    let (eq, clk, started_topo) = {
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.shutdown {
            return MF_E_SHUTDOWN;
        }
        st.run_state = SessionRunState::Started;
        com_call_add_ref(st.event_queue as *mut c_void);
        com_call_add_ref(st.clock as *mut c_void);
        let notify_topo = if let Some(cur) = st.current_topology.as_mut() {
            if !cur.started && cur.topology != 0 {
                cur.started = true;
                com_call_add_ref(cur.topology as *mut c_void);
                cur.topology
            } else {
                0
            }
        } else {
            0
        };
        (
            st.event_queue as *mut c_void,
            st.clock as *mut c_void,
            notify_topo,
        )
    };

    // IMFPresentationClock::Start is slot 13.
    let _ = com_call_slot(clk, 13, start_offset as u64, 0, 0);
    com_call_release(clk);

    if started_topo != 0 {
        emit_session_event(
            eq,
            ME_SESSION_TOPOLOGY_STATUS,
            S_OK,
            started_topo as *mut c_void,
            Some(MF_TOPOSTATUS_STARTED_SOURCE),
        );
        com_call_release(started_topo as *mut c_void);
    }
    emit_session_event(eq, ME_SESSION_STARTED, S_OK, std::ptr::null_mut(), None);
    com_call_release(eq);
    S_OK
}

unsafe extern "win64" fn session_pause(this: usize) -> HRESULT {
    let Some(obj) = session_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let (eq, clk) = {
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.shutdown {
            return MF_E_SHUTDOWN;
        }
        if st.run_state != SessionRunState::Started {
            return MF_E_INVALID_STATE_TRANSITION;
        }
        st.run_state = SessionRunState::Paused;
        com_call_add_ref(st.event_queue as *mut c_void);
        com_call_add_ref(st.clock as *mut c_void);
        (st.event_queue as *mut c_void, st.clock as *mut c_void)
    };
    // IMFPresentationClock::Pause is slot 15.
    let _ = com_call_slot(clk, 15, 0, 0, 0);
    com_call_release(clk);
    emit_session_event(eq, ME_SESSION_PAUSED, S_OK, std::ptr::null_mut(), None);
    com_call_release(eq);
    S_OK
}

unsafe extern "win64" fn session_stop(this: usize) -> HRESULT {
    let Some(obj) = session_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let (eq, clk) = {
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.shutdown {
            return MF_E_SHUTDOWN;
        }
        st.run_state = SessionRunState::Stopped;
        com_call_add_ref(st.event_queue as *mut c_void);
        com_call_add_ref(st.clock as *mut c_void);
        (st.event_queue as *mut c_void, st.clock as *mut c_void)
    };
    // IMFPresentationClock::Stop is slot 14.
    let _ = com_call_slot(clk, 14, 0, 0, 0);
    com_call_release(clk);
    emit_session_event(eq, ME_SESSION_STOPPED, S_OK, std::ptr::null_mut(), None);
    com_call_release(eq);
    S_OK
}

unsafe extern "win64" fn session_close(this: usize) -> HRESULT {
    let Some(obj) = session_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let (eq, clk, topos) = {
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.shutdown {
            return MF_E_SHUTDOWN;
        }
        st.run_state = SessionRunState::Closed;
        com_call_add_ref(st.event_queue as *mut c_void);
        com_call_add_ref(st.clock as *mut c_void);
        let mut topos = Vec::new();
        if let Some(cur) = st.current_topology.take() {
            topos.push(cur);
        }
        topos.extend(st.queued_topologies.drain(..));
        (st.event_queue as *mut c_void, st.clock as *mut c_void, topos)
    };
    let _ = com_call_slot(clk, 14, 0, 0, 0);
    com_call_release(clk);
    for t in topos {
        t.shutdown_and_release();
    }
    emit_session_event(eq, ME_SESSION_CLOSED, S_OK, std::ptr::null_mut(), None);
    com_call_release(eq);
    S_OK
}

unsafe extern "win64" fn session_shutdown(this: usize) -> HRESULT {
    let Some(obj) = session_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let (eq, clk, topos) = {
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.shutdown {
            return S_OK;
        }
        st.shutdown = true;
        st.run_state = SessionRunState::Closed;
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
        (eq, clk, topos)
    };
    if clk != 0 {
        let _ = com_call_slot(clk as *mut c_void, 14, 0, 0, 0);
        com_call_release(clk as *mut c_void);
    }
    for t in topos {
        t.shutdown_and_release();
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
            // IMFTopology::GetTopologyID is slot 33.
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
    let (Some(obj), Some(_svc), Some(_iid)) = (
        session_from_offset(this, SESSION_SERVICE_OFFSET),
        read_guid(guid_service),
        read_guid(riid),
    ) else {
        return E_INVALIDARG;
    };
    if obj.state.lock().unwrap_or_else(|e| e.into_inner()).shutdown {
        return MF_E_SHUTDOWN;
    }
    MF_E_UNSUPPORTED_SERVICE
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
        state: Mutex::new(MediaSessionState {
            shutdown: false,
            run_state: SessionRunState::Stopped,
            event_queue: eq as usize,
            clock: clock as usize,
            current_topology: None,
            queued_topologies: VecDeque::new(),
        }),
    });
    std::ptr::write_unaligned(pp_media_session, Box::into_raw(obj) as *mut c_void);
    S_OK
}
