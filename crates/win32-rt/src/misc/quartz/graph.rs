// Ported from Wine 11.23 dlls/quartz/{filtergraph,window}.c (LGPL-2.1-or-later)
//! `CLSID_FilterGraph` / `CLSID_FilterGraphNoThread`: multi-interface DirectShow
//! filter graph manager exposing `IFilterGraph2`, `IGraphBuilder`, `IFilterGraph`,
//! `IMediaControl`, `IMediaSeeking`, `IMediaPosition`, `IMediaEventEx`, `IMediaEvent`,
//! `IBasicAudio`, `IBasicVideo2`, `IBasicVideo`, `IVideoWindow`, `IMediaFilter`,
//! `IPersist`, and `IVideoFrameStep`.

use super::abi::*;
use super::clock::{create_system_clock, current_ref_time_100ns};
use super::filters::{create_async_reader, create_enum_filters};
use crate::com::{
    com_call_add_ref, com_call_qi, com_call_release, com_call_slot, read_guid,
    register_vtable_once, warn_qi_failed_once, write_guid, write_null_out, Guid, IID_IDispatch,
    IID_IPersist, IID_IUnknown,
};
use crate::misc::oleaut32::SysAllocString;
use crate::strings::from_wide;
use crate::types::*;
use std::collections::{HashSet, VecDeque};
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

struct GraphFilterEntry {
    name: String,
    ptr: usize, // AddRef'd IBaseFilter*
}

struct GraphEvent {
    code: i32,
    param1: isize,
    param2: isize,
}

struct FilterGraphState {
    clsid: Guid,
    filters: Vec<GraphFilterEntry>,
    state: i32,
    clock: usize, // AddRef'd IReferenceClock*
    aborted: bool,
    log_file: usize,

    // Playback / seeking state
    time_format: Guid,
    duration_100ns: i64,
    current_pos_100ns: i64,
    stop_pos_100ns: i64,
    preroll_100ns: i64,
    rate: f64,
    run_start_ref_100ns: i64,
    run_start_pos_100ns: i64,
    avg_time_per_frame_100ns: i64,
    bitrate: i32,

    // Audio state (IBasicAudio)
    volume: i32,  // [-10000, 0]
    balance: i32, // [-10000, 10000]

    // Video geometry (IBasicVideo / IBasicVideo2)
    video_width: i32,
    video_height: i32,
    src_rect: [i32; 4], // left, top, width, height
    dst_rect: [i32; 4],
    using_default_src: bool,
    using_default_dst: bool,

    // Window state (IVideoWindow)
    caption: String,
    window_style: i32,
    window_style_ex: i32,
    auto_show: i32,
    window_state: i32,
    background_palette: i32,
    visible: i32,
    win_left: i32,
    win_top: i32,
    win_width: i32,
    win_height: i32,
    owner: isize,
    message_drain: isize,
    border_color: i32,
    fullscreen_mode: i32,
    cursor_hidden: i32,

    // Event queue (IMediaEventEx)
    events: VecDeque<GraphEvent>,
    event_handle: usize, // Win32 manual-reset HANDLE
    notify_hwnd: isize,
    notify_msg: i32,
    notify_instance_data: isize,
    notify_flags: i32,
    cancelled_default_events: HashSet<i32>,
}

impl FilterGraphState {
    fn new(clsid: Guid) -> Self {
        Self {
            clsid,
            filters: Vec::new(),
            state: STATE_STOPPED,
            clock: 0,
            aborted: false,
            log_file: 0,
            time_format: TIME_FORMAT_MEDIA_TIME,
            duration_100ns: 0,
            current_pos_100ns: 0,
            stop_pos_100ns: 0,
            preroll_100ns: 0,
            rate: 1.0,
            run_start_ref_100ns: 0,
            run_start_pos_100ns: 0,
            avg_time_per_frame_100ns: 333_333, // 30 fps default
            bitrate: 0,
            volume: 0,
            balance: 0,
            video_width: 0,
            video_height: 0,
            src_rect: [0, 0, 0, 0],
            dst_rect: [0, 0, 0, 0],
            using_default_src: true,
            using_default_dst: true,
            caption: String::from("ActiveMovie Window"),
            window_style: 0x16CF_0000u32 as i32, // WS_OVERLAPPEDWINDOW | WS_CLIPSIBLINGS | WS_CLIPCHILDREN
            window_style_ex: 0,
            auto_show: OATRUE,
            window_state: 1, // SW_SHOWNORMAL
            background_palette: OAFALSE,
            visible: OAFALSE,
            win_left: 0,
            win_top: 0,
            win_width: 320,
            win_height: 240,
            owner: 0,
            message_drain: 0,
            border_color: 0,
            fullscreen_mode: OAFALSE,
            cursor_hidden: OAFALSE,
            events: VecDeque::new(),
            event_handle: 0,
            notify_hwnd: 0,
            notify_msg: 0,
            notify_instance_data: 0,
            notify_flags: 0,
            cancelled_default_events: HashSet::new(),
        }
    }

    fn effective_pos_100ns(&mut self) -> i64 {
        if self.state == STATE_RUNNING {
            let now = current_ref_time_100ns();
            let elapsed = (now - self.run_start_ref_100ns).max(0);
            let scaled = (elapsed as f64 * self.rate) as i64;
            let mut pos = self.run_start_pos_100ns.saturating_add(scaled);
            if self.stop_pos_100ns > 0 && pos >= self.stop_pos_100ns {
                pos = self.stop_pos_100ns;
                self.current_pos_100ns = pos;
                if !self.events.iter().any(|e| e.code == EC_COMPLETE) {
                    self.push_event_locked(EC_COMPLETE, S_OK as isize, 0);
                }
            } else {
                self.current_pos_100ns = pos.max(0);
            }
        }
        self.current_pos_100ns
    }

    fn ensure_event_handle(&mut self) -> HANDLE {
        if self.event_handle == 0 {
            let h = unsafe {
                crate::kernel32::threads::CreateEventW(
                    std::ptr::null_mut(),
                    TRUE, // manual reset
                    if self.events.is_empty() { FALSE } else { TRUE },
                    std::ptr::null(),
                )
            };
            self.event_handle = h as usize;
        }
        self.event_handle as HANDLE
    }

    fn push_event_locked(&mut self, code: i32, param1: isize, param2: isize) {
        self.events.push_back(GraphEvent {
            code,
            param1,
            param2,
        });
        if self.event_handle != 0 {
            unsafe { crate::kernel32::threads::SetEvent(self.event_handle as HANDLE) };
        }
    }

    fn to_current_format(&self, time_100ns: i64) -> i64 {
        if self.time_format == TIME_FORMAT_FRAME && self.avg_time_per_frame_100ns > 0 {
            time_100ns / self.avg_time_per_frame_100ns
        } else {
            time_100ns
        }
    }

    fn from_current_format(&self, val: i64) -> i64 {
        if self.time_format == TIME_FORMAT_FRAME && self.avg_time_per_frame_100ns > 0 {
            val.saturating_mul(self.avg_time_per_frame_100ns)
        } else {
            val
        }
    }

    fn apply_probe(&mut self, probe: &MediaFileProbe) {
        if probe.duration_100ns > 0 {
            self.duration_100ns = probe.duration_100ns;
            self.stop_pos_100ns = probe.duration_100ns;
        }
        if probe.microsec_per_frame > 0 {
            self.avg_time_per_frame_100ns = (probe.microsec_per_frame as i64) * 10;
        }
        if probe.bitrate > 0 {
            self.bitrate = probe.bitrate;
        }
        if probe.width > 0 && probe.height > 0 {
            self.video_width = probe.width;
            self.video_height = probe.height;
            self.src_rect = [0, 0, probe.width, probe.height];
            self.dst_rect = [0, 0, probe.width, probe.height];
            self.win_width = probe.width;
            self.win_height = probe.height;
            self.using_default_src = true;
            self.using_default_dst = true;
        }
    }
}

#[repr(C)]
struct FilterGraphObj {
    vtbl_graph: *const usize,         // IFilterGraph2 : IGraphBuilder : IFilterGraph : IUnknown
    vtbl_control: *const usize,       // IMediaControl : IDispatch
    vtbl_seeking: *const usize,       // IMediaSeeking : IUnknown
    vtbl_position: *const usize,      // IMediaPosition : IDispatch
    vtbl_event: *const usize,         // IMediaEventEx : IMediaEvent : IDispatch
    vtbl_basic_audio: *const usize,   // IBasicAudio : IDispatch
    vtbl_basic_video: *const usize,   // IBasicVideo2 : IBasicVideo : IDispatch
    vtbl_video_window: *const usize,  // IVideoWindow : IDispatch
    vtbl_media_filter: *const usize,  // IMediaFilter : IPersist
    vtbl_frame_step: *const usize,    // IVideoFrameStep
    refs: AtomicU32,
    state: Mutex<FilterGraphState>,
}

const OFF_CONTROL: usize = std::mem::offset_of!(FilterGraphObj, vtbl_control);
const OFF_SEEKING: usize = std::mem::offset_of!(FilterGraphObj, vtbl_seeking);
const OFF_POSITION: usize = std::mem::offset_of!(FilterGraphObj, vtbl_position);
const OFF_EVENT: usize = std::mem::offset_of!(FilterGraphObj, vtbl_event);
const OFF_AUDIO: usize = std::mem::offset_of!(FilterGraphObj, vtbl_basic_audio);
const OFF_VIDEO: usize = std::mem::offset_of!(FilterGraphObj, vtbl_basic_video);
const OFF_WINDOW: usize = std::mem::offset_of!(FilterGraphObj, vtbl_video_window);
const OFF_MEDIA_FLT: usize = std::mem::offset_of!(FilterGraphObj, vtbl_media_filter);
const OFF_FRAME_STEP: usize = std::mem::offset_of!(FilterGraphObj, vtbl_frame_step);

#[inline]
unsafe fn fg_from_off<'a>(this: usize, off: usize) -> Option<&'a FilterGraphObj> {
    if this < off || this - off == 0 {
        None
    } else {
        Some(&*((this - off) as *const FilterGraphObj))
    }
}

unsafe fn fg_qi_inner(obj: &FilterGraphObj, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    let base = obj as *const FilterGraphObj as usize;
    let out_ptr = if iid == IID_IUnknown
        || iid == IID_IFilterGraph
        || iid == IID_IGraphBuilder
        || iid == IID_IFilterGraph2
    {
        base
    } else if iid == IID_IMediaControl || iid == IID_IDispatch {
        base + OFF_CONTROL
    } else if iid == IID_IMediaSeeking {
        base + OFF_SEEKING
    } else if iid == IID_IMediaPosition {
        base + OFF_POSITION
    } else if iid == IID_IMediaEvent || iid == IID_IMediaEventEx {
        base + OFF_EVENT
    } else if iid == IID_IBasicAudio {
        base + OFF_AUDIO
    } else if iid == IID_IBasicVideo || iid == IID_IBasicVideo2 {
        base + OFF_VIDEO
    } else if iid == IID_IVideoWindow {
        base + OFF_WINDOW
    } else if iid == IID_IMediaFilter || iid == IID_IPersist {
        base + OFF_MEDIA_FLT
    } else if iid == IID_IVideoFrameStep {
        base + OFF_FRAME_STEP
    } else {
        warn_qi_failed_once("QuartzFilterGraph", &iid);
        return E_NOINTERFACE;
    };
    obj.refs.fetch_add(1, Ordering::AcqRel);
    std::ptr::write_unaligned(ppv, out_ptr as *mut c_void);
    S_OK
}

unsafe fn fg_release_inner(base_ptr: *mut FilterGraphObj) -> u32 {
    if base_ptr.is_null() {
        return 0;
    }
    let prev = (*base_ptr).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        // Drain COM pointers & Win32 handles out of mutex before releasing!
        let (filters, clock, evt) = {
            let mut st = (*base_ptr).state.lock().unwrap_or_else(|e| e.into_inner());
            let filters: Vec<usize> = st.filters.drain(..).map(|e| e.ptr).collect();
            let clock = std::mem::replace(&mut st.clock, 0);
            let evt = std::mem::replace(&mut st.event_handle, 0);
            (filters, clock, evt)
        };
        for f in filters {
            if f != 0 {
                // IBaseFilter::JoinFilterGraph(NULL, NULL) = slot 13
                let _ = com_call_slot(f as *mut c_void, 13, 0, 0, 0);
                com_call_release(f as *mut c_void);
            }
        }
        if clock != 0 {
            com_call_release(clock as *mut c_void);
        }
        if evt != 0 {
            crate::kernel32::threads::CloseHandle(evt as HANDLE);
        }
        drop(Box::from_raw(base_ptr));
        0
    } else {
        prev - 1
    }
}

macro_rules! impl_fg_iunknown {
    ($qi:ident, $ar:ident, $rel:ident, $off:expr) => {
        unsafe extern "win64" fn $qi(
            this: usize,
            riid: *const Guid,
            ppv: *mut *mut c_void,
        ) -> HRESULT {
            let Some(obj) = fg_from_off(this, $off) else {
                write_null_out(ppv);
                return E_INVALIDARG;
            };
            fg_qi_inner(obj, riid, ppv)
        }
        unsafe extern "win64" fn $ar(this: usize) -> u32 {
            let Some(obj) = fg_from_off(this, $off) else {
                return 0;
            };
            obj.refs.fetch_add(1, Ordering::AcqRel) + 1
        }
        unsafe extern "win64" fn $rel(this: usize) -> u32 {
            let Some(base) = this.checked_sub($off) else {
                return 0;
            };
            fg_release_inner(base as *mut FilterGraphObj)
        }
    };
}

impl_fg_iunknown!(fg_qi, fg_add_ref, fg_release, 0);
impl_fg_iunknown!(mc_qi, mc_add_ref, mc_release, OFF_CONTROL);
impl_fg_iunknown!(ms_qi, ms_add_ref, ms_release, OFF_SEEKING);
impl_fg_iunknown!(mp_qi, mp_add_ref, mp_release, OFF_POSITION);
impl_fg_iunknown!(me_qi, me_add_ref, me_release, OFF_EVENT);
impl_fg_iunknown!(ba_qi, ba_add_ref, ba_release, OFF_AUDIO);
impl_fg_iunknown!(bv_qi, bv_add_ref, bv_release, OFF_VIDEO);
impl_fg_iunknown!(vw_qi, vw_add_ref, vw_release, OFF_WINDOW);
impl_fg_iunknown!(mf_qi, mf_add_ref, mf_release, OFF_MEDIA_FLT);
impl_fg_iunknown!(fs_qi, fs_add_ref, fs_release, OFF_FRAME_STEP);

// ---------------------------------------------------------------------------
// IFilterGraph / IGraphBuilder / IFilterGraph2
// ---------------------------------------------------------------------------

unsafe fn fg_add_filter_inner(
    obj: &FilterGraphObj,
    p_filter: *mut c_void,
    p_name: LPCWSTR,
) -> HRESULT {
    if p_filter.is_null() {
        return E_POINTER;
    }
    let req_name = if p_name.is_null() {
        format!("{:08x}", p_filter as usize)
    } else {
        from_wide(p_name)
    };
    let (final_name, dup, clock) = {
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        let mut name = req_name.clone();
        let mut dup = false;
        let mut suffix = 1u32;
        while st.filters.iter().any(|e| e.name == name) {
            dup = true;
            name = format!("{req_name} {suffix:04}");
            suffix += 1;
        }
        st.filters.push(GraphFilterEntry {
            name: name.clone(),
            ptr: p_filter as usize,
        });
        let clk = st.clock;
        (name, dup, clk)
    };
    // Perform COM calls outside mutex!
    com_call_add_ref(p_filter);
    let wide_name: Vec<u16> = final_name.encode_utf16().chain(std::iter::once(0)).collect();
    let graph_ptr = obj as *const FilterGraphObj as usize;
    // IBaseFilter::JoinFilterGraph = slot 13
    let jhr = com_call_slot(
        p_filter,
        13,
        graph_ptr as u64,
        wide_name.as_ptr() as u64,
        0,
    );
    if jhr < 0 {
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        st.filters.retain(|e| e.ptr != p_filter as usize);
        drop(st);
        com_call_release(p_filter);
        return jhr;
    }
    if clock != 0 {
        // IMediaFilter::SetSyncSource = slot 8
        let _ = com_call_slot(p_filter, 8, clock as u64, 0, 0);
    }
    if dup { VFW_S_DUPLICATE_NAME } else { S_OK }
}

unsafe extern "win64" fn fg_add_filter(
    this: usize,
    p_filter: *mut c_void,
    p_name: LPCWSTR,
) -> HRESULT {
    let Some(obj) = fg_from_off(this, 0) else {
        return E_INVALIDARG;
    };
    fg_add_filter_inner(obj, p_filter, p_name)
}

unsafe extern "win64" fn fg_remove_filter(this: usize, p_filter: *mut c_void) -> HRESULT {
    if p_filter.is_null() {
        return E_POINTER;
    }
    let Some(obj) = fg_from_off(this, 0) else {
        return E_INVALIDARG;
    };
    let removed = {
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(idx) = st.filters.iter().position(|e| e.ptr == p_filter as usize) {
            Some(st.filters.remove(idx).ptr)
        } else {
            None
        }
    };
    if let Some(ptr) = removed {
        // IBaseFilter::JoinFilterGraph(NULL, NULL) = slot 13
        let _ = com_call_slot(ptr as *mut c_void, 13, 0, 0, 0);
        com_call_release(ptr as *mut c_void);
        S_OK
    } else {
        S_FALSE
    }
}

unsafe extern "win64" fn fg_enum_filters(this: usize, pp_enum: *mut *mut c_void) -> HRESULT {
    if pp_enum.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_enum);
    let Some(obj) = fg_from_off(this, 0) else {
        return E_INVALIDARG;
    };
    let ptrs: Vec<usize> = obj
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .filters
        .iter()
        .map(|e| e.ptr)
        .collect();
    for &p in &ptrs {
        if p != 0 {
            com_call_add_ref(p as *mut c_void);
        }
    }
    std::ptr::write_unaligned(pp_enum, create_enum_filters(ptrs));
    S_OK
}

unsafe extern "win64" fn fg_find_filter_by_name(
    this: usize,
    p_name: LPCWSTR,
    pp_filter: *mut *mut c_void,
) -> HRESULT {
    if pp_filter.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_filter);
    if p_name.is_null() {
        return E_POINTER;
    }
    let Some(obj) = fg_from_off(this, 0) else {
        return E_INVALIDARG;
    };
    let want = from_wide(p_name);
    let found = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        st.filters.iter().find(|e| e.name == want).map(|e| e.ptr)
    };
    if let Some(ptr) = found {
        com_call_add_ref(ptr as *mut c_void);
        std::ptr::write_unaligned(pp_filter, ptr as *mut c_void);
        S_OK
    } else {
        VFW_E_NOT_FOUND
    }
}

unsafe extern "win64" fn fg_connect_direct(
    this: usize,
    ppin_out: *mut c_void,
    ppin_in: *mut c_void,
    pmt: *const AmMediaType,
) -> HRESULT {
    if ppin_out.is_null() || ppin_in.is_null() {
        return E_POINTER;
    }
    let Some(_) = fg_from_off(this, 0) else {
        return E_INVALIDARG;
    };
    // IPin::Connect = slot 3
    com_call_slot(ppin_out, 3, ppin_in as u64, pmt as u64, 0)
}

unsafe extern "win64" fn fg_reconnect(this: usize, ppin: *mut c_void) -> HRESULT {
    fg_reconnect_ex(this, ppin, std::ptr::null())
}

unsafe extern "win64" fn fg_disconnect(this: usize, ppin: *mut c_void) -> HRESULT {
    if ppin.is_null() {
        return E_POINTER;
    }
    let Some(_) = fg_from_off(this, 0) else {
        return E_INVALIDARG;
    };
    // IPin::Disconnect = slot 5
    com_call_slot(ppin, 5, 0, 0, 0)
}

unsafe extern "win64" fn fg_set_default_sync_source(this: usize) -> HRESULT {
    let Some(obj) = fg_from_off(this, 0) else {
        return E_INVALIDARG;
    };
    let mut clk: *mut c_void = std::ptr::null_mut();
    let hr = create_system_clock(&IID_IReferenceClock, &mut clk);
    if hr < 0 {
        return hr;
    }
    let res = fg_set_sync_source_inner(obj, clk);
    com_call_release(clk);
    res
}

unsafe extern "win64" fn fg_connect(
    this: usize,
    ppin_out: *mut c_void,
    ppin_in: *mut c_void,
) -> HRESULT {
    fg_connect_direct(this, ppin_out, ppin_in, std::ptr::null())
}

unsafe extern "win64" fn fg_render(this: usize, ppin_out: *mut c_void) -> HRESULT {
    if ppin_out.is_null() {
        return E_POINTER;
    }
    let Some(_) = fg_from_off(this, 0) else {
        return E_INVALIDARG;
    };
    S_OK
}

unsafe fn fg_add_source_filter_inner(
    obj: &FilterGraphObj,
    file_name: LPCWSTR,
    filter_name: LPCWSTR,
    pp_filter: *mut *mut c_void,
) -> HRESULT {
    if pp_filter.is_null() || file_name.is_null() {
        write_null_out(pp_filter);
        return E_POINTER;
    }
    write_null_out(pp_filter);
    let win_path = from_wide(file_name);
    if win_path.is_empty() {
        return E_INVALIDARG;
    }
    let Some(host_path) = crate::path::to_host(&win_path) else {
        return VFW_E_NOT_FOUND;
    };
    if !host_path.is_file() {
        return VFW_E_NOT_FOUND;
    }

    let mut flt: *mut c_void = std::ptr::null_mut();
    let hr = create_async_reader(&IID_IBaseFilter, &mut flt);
    if hr < 0 {
        return hr;
    }
    let mut fsrc: *mut c_void = std::ptr::null_mut();
    let qhr = com_call_qi(flt, &IID_IFileSourceFilter, &mut fsrc);
    if qhr < 0 {
        com_call_release(flt);
        return qhr;
    }
    // IFileSourceFilter::Load = slot 3
    let lhr = com_call_slot(fsrc, 3, file_name as u64, 0, 0);
    com_call_release(fsrc);
    if lhr < 0 {
        com_call_release(flt);
        return lhr;
    }

    if let Some(probe) = probe_media_file(&host_path) {
        obj.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .apply_probe(&probe);
    }

    let name_ptr = if filter_name.is_null() {
        file_name
    } else {
        filter_name
    };
    let ahr = fg_add_filter_inner(obj, flt, name_ptr);
    if ahr < 0 {
        com_call_release(flt);
        return ahr;
    }
    std::ptr::write_unaligned(pp_filter, flt);
    S_OK
}

unsafe fn fg_render_file_inner(obj: &FilterGraphObj, file_name: LPCWSTR) -> HRESULT {
    if file_name.is_null() {
        return E_POINTER;
    }
    let mut src: *mut c_void = std::ptr::null_mut();
    let hr = fg_add_source_filter_inner(obj, file_name, file_name, &mut src);
    if hr < 0 {
        return hr;
    }
    if !src.is_null() {
        com_call_release(src);
    }
    S_OK
}

unsafe extern "win64" fn fg_render_file(
    this: usize,
    file_name: LPCWSTR,
    _playlist: LPCWSTR,
) -> HRESULT {
    let Some(obj) = fg_from_off(this, 0) else {
        return E_INVALIDARG;
    };
    fg_render_file_inner(obj, file_name)
}

unsafe extern "win64" fn fg_add_source_filter(
    this: usize,
    file_name: LPCWSTR,
    filter_name: LPCWSTR,
    pp_filter: *mut *mut c_void,
) -> HRESULT {
    let Some(obj) = fg_from_off(this, 0) else {
        write_null_out(pp_filter);
        return E_INVALIDARG;
    };
    fg_add_source_filter_inner(obj, file_name, filter_name, pp_filter)
}

unsafe extern "win64" fn fg_set_log_file(this: usize, h_file: usize) -> HRESULT {
    let Some(obj) = fg_from_off(this, 0) else {
        return E_INVALIDARG;
    };
    obj.state.lock().unwrap_or_else(|e| e.into_inner()).log_file = h_file;
    S_OK
}

unsafe extern "win64" fn fg_abort(this: usize) -> HRESULT {
    let Some(obj) = fg_from_off(this, 0) else {
        return E_INVALIDARG;
    };
    obj.state.lock().unwrap_or_else(|e| e.into_inner()).aborted = true;
    S_OK
}

unsafe extern "win64" fn fg_should_operation_continue(this: usize) -> HRESULT {
    let Some(obj) = fg_from_off(this, 0) else {
        return E_INVALIDARG;
    };
    if obj.state.lock().unwrap_or_else(|e| e.into_inner()).aborted {
        S_FALSE
    } else {
        S_OK
    }
}

unsafe extern "win64" fn fg_add_source_filter_for_moniker(
    this: usize,
    p_moniker: *mut c_void,
    p_ctx: *mut c_void,
    filter_name: LPCWSTR,
    pp_filter: *mut *mut c_void,
) -> HRESULT {
    if pp_filter.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_filter);
    if p_moniker.is_null() {
        return E_POINTER;
    }
    let Some(obj) = fg_from_off(this, 0) else {
        return E_INVALIDARG;
    };
    let mut flt: *mut c_void = std::ptr::null_mut();
    // IMoniker::BindToObject = slot 8 (IUnknown:3 + IPersist:1 + IPersistStream:4 = 8)
    let hr = crate::com::com_call_slot_raw(
        p_moniker,
        8,
        &[
            p_ctx as u64,
            0,
            (&IID_IBaseFilter as *const Guid) as u64,
            (&mut flt as *mut *mut c_void) as u64,
        ],
    )
    .map(|v| v as HRESULT)
    .unwrap_or(E_FAIL);
    if hr < 0 || flt.is_null() {
        return if hr < 0 { hr } else { E_FAIL };
    }
    let ahr = fg_add_filter_inner(obj, flt, filter_name);
    if ahr < 0 {
        com_call_release(flt);
        return ahr;
    }
    std::ptr::write_unaligned(pp_filter, flt);
    S_OK
}

unsafe extern "win64" fn fg_reconnect_ex(
    this: usize,
    ppin: *mut c_void,
    pmt: *const AmMediaType,
) -> HRESULT {
    if ppin.is_null() {
        return E_POINTER;
    }
    let Some(_) = fg_from_off(this, 0) else {
        return E_INVALIDARG;
    };
    let mut peer: *mut c_void = std::ptr::null_mut();
    // IPin::ConnectedTo = slot 6
    let hr = com_call_slot(ppin, 6, (&mut peer as *mut *mut c_void) as u64, 0, 0);
    if hr < 0 || peer.is_null() {
        return VFW_E_NOT_CONNECTED;
    }
    let _ = com_call_slot(ppin, 5, 0, 0, 0);
    let _ = com_call_slot(peer, 5, 0, 0, 0);
    let chr = com_call_slot(ppin, 3, peer as u64, pmt as u64, 0);
    com_call_release(peer);
    chr
}

unsafe extern "win64" fn fg_render_ex(
    this: usize,
    ppin_out: *mut c_void,
    _dw_flags: u32,
    _pv_context: *mut u32,
) -> HRESULT {
    fg_render(this, ppin_out)
}

// ---------------------------------------------------------------------------
// IMediaControl & IMediaFilter state transitions
// ---------------------------------------------------------------------------

unsafe fn fg_set_state(obj: &FilterGraphObj, new_state: i32, t_start: i64) -> HRESULT {
    let filters: Vec<usize> = {
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        let cur_pos = st.effective_pos_100ns();
        match new_state {
            STATE_RUNNING => {
                st.run_start_ref_100ns = current_ref_time_100ns();
                st.run_start_pos_100ns = cur_pos;
            }
            STATE_PAUSED => {
                st.current_pos_100ns = cur_pos;
                st.push_event_locked(EC_PAUSED, S_OK as isize, 0);
            }
            STATE_STOPPED => {
                st.current_pos_100ns = cur_pos;
            }
            _ => {}
        }
        st.state = new_state;
        st.filters.iter().map(|e| e.ptr).collect()
    };
    for &f in &filters {
        if f != 0 {
            com_call_add_ref(f as *mut c_void);
        }
    }
    for f in filters {
        if f != 0 {
            match new_state {
                STATE_STOPPED => {
                    let _ = com_call_slot(f as *mut c_void, 4, 0, 0, 0);
                }
                STATE_PAUSED => {
                    let _ = com_call_slot(f as *mut c_void, 5, 0, 0, 0);
                }
                STATE_RUNNING => {
                    let _ = com_call_slot(f as *mut c_void, 6, t_start as u64, 0, 0);
                }
                _ => {}
            }
            com_call_release(f as *mut c_void);
        }
    }
    S_OK
}

unsafe fn fg_set_sync_source_inner(obj: &FilterGraphObj, p_clock: *mut c_void) -> HRESULT {
    if !p_clock.is_null() {
        com_call_add_ref(p_clock);
    }
    let (old_clock, filters) = {
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        let old = std::mem::replace(&mut st.clock, p_clock as usize);
        st.push_event_locked(EC_CLOCK_CHANGED, 0, 0);
        let flts: Vec<usize> = st.filters.iter().map(|e| e.ptr).collect();
        (old, flts)
    };
    for &f in &filters {
        if f != 0 {
            com_call_add_ref(f as *mut c_void);
        }
    }
    for f in filters {
        if f != 0 {
            let _ = com_call_slot(f as *mut c_void, 8, p_clock as u64, 0, 0);
            com_call_release(f as *mut c_void);
        }
    }
    if old_clock != 0 {
        com_call_release(old_clock as *mut c_void);
    }
    S_OK
}

unsafe extern "win64" fn mc_run(this: usize) -> HRESULT {
    let Some(obj) = fg_from_off(this, OFF_CONTROL) else {
        return E_INVALIDARG;
    };
    fg_set_state(obj, STATE_RUNNING, current_ref_time_100ns())
}

unsafe extern "win64" fn mc_pause(this: usize) -> HRESULT {
    let Some(obj) = fg_from_off(this, OFF_CONTROL) else {
        return E_INVALIDARG;
    };
    fg_set_state(obj, STATE_PAUSED, 0)
}

unsafe extern "win64" fn mc_stop(this: usize) -> HRESULT {
    let Some(obj) = fg_from_off(this, OFF_CONTROL) else {
        return E_INVALIDARG;
    };
    fg_set_state(obj, STATE_STOPPED, 0)
}

unsafe extern "win64" fn mc_get_state(
    this: usize,
    _ms_timeout: i32,
    pfs: *mut i32,
) -> HRESULT {
    if pfs.is_null() {
        return E_POINTER;
    }
    let Some(obj) = fg_from_off(this, OFF_CONTROL) else {
        return E_INVALIDARG;
    };
    let s = obj.state.lock().unwrap_or_else(|e| e.into_inner()).state;
    std::ptr::write_unaligned(pfs, s);
    S_OK
}

unsafe extern "win64" fn mc_render_file(this: usize, filename: LPCWSTR) -> HRESULT {
    let Some(obj) = fg_from_off(this, OFF_CONTROL) else {
        return E_INVALIDARG;
    };
    fg_render_file_inner(obj, filename)
}

unsafe extern "win64" fn mc_add_source_filter(
    this: usize,
    filename: LPCWSTR,
    pp_unk: *mut *mut c_void,
) -> HRESULT {
    if pp_unk.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_unk);
    let Some(obj) = fg_from_off(this, OFF_CONTROL) else {
        return E_INVALIDARG;
    };
    fg_add_source_filter_inner(obj, filename, filename, pp_unk)
}

unsafe extern "win64" fn mc_get_filter_collection(
    this: usize,
    pp_unk: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_unk);
    if fg_from_off(this, OFF_CONTROL).is_none() {
        return E_INVALIDARG;
    }
    E_NOTIMPL
}

unsafe extern "win64" fn mc_get_reg_filter_collection(
    this: usize,
    pp_unk: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_unk);
    if fg_from_off(this, OFF_CONTROL).is_none() {
        return E_INVALIDARG;
    }
    E_NOTIMPL
}

unsafe extern "win64" fn mc_stop_when_ready(this: usize) -> HRESULT {
    let Some(obj) = fg_from_off(this, OFF_CONTROL) else {
        return E_INVALIDARG;
    };
    let _ = fg_set_state(obj, STATE_PAUSED, 0);
    fg_set_state(obj, STATE_STOPPED, 0)
}

// ---------------------------------------------------------------------------
// IMediaSeeking
// ---------------------------------------------------------------------------

const DEFAULT_SEEK_CAPS: u32 = AM_SEEKING_CAN_SEEK_ABSOLUTE
    | AM_SEEKING_CAN_SEEK_FORWARDS
    | AM_SEEKING_CAN_SEEK_BACKWARDS
    | AM_SEEKING_CAN_GET_CURRENT_POS
    | AM_SEEKING_CAN_GET_STOP_POS
    | AM_SEEKING_CAN_GET_DURATION;

unsafe extern "win64" fn ms_get_capabilities(this: usize, p_caps: *mut u32) -> HRESULT {
    if p_caps.is_null() {
        return E_POINTER;
    }
    if fg_from_off(this, OFF_SEEKING).is_none() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(p_caps, DEFAULT_SEEK_CAPS);
    S_OK
}

unsafe extern "win64" fn ms_check_capabilities(this: usize, p_caps: *mut u32) -> HRESULT {
    if p_caps.is_null() {
        return E_POINTER;
    }
    if fg_from_off(this, OFF_SEEKING).is_none() {
        return E_INVALIDARG;
    }
    let req = std::ptr::read_unaligned(p_caps);
    let matched = req & DEFAULT_SEEK_CAPS;
    std::ptr::write_unaligned(p_caps, matched);
    if matched == req {
        S_OK
    } else if matched != 0 {
        S_FALSE
    } else {
        E_FAIL
    }
}

unsafe extern "win64" fn ms_is_format_supported(this: usize, p_format: *const Guid) -> HRESULT {
    if fg_from_off(this, OFF_SEEKING).is_none() {
        return E_INVALIDARG;
    }
    let Some(fmt) = read_guid(p_format) else {
        return E_POINTER;
    };
    if fmt == TIME_FORMAT_MEDIA_TIME || fmt == TIME_FORMAT_FRAME {
        S_OK
    } else {
        S_FALSE
    }
}

unsafe extern "win64" fn ms_query_preferred_format(this: usize, p_format: *mut Guid) -> HRESULT {
    if p_format.is_null() {
        return E_POINTER;
    }
    if fg_from_off(this, OFF_SEEKING).is_none() {
        return E_INVALIDARG;
    }
    write_guid(p_format, TIME_FORMAT_MEDIA_TIME);
    S_OK
}

unsafe extern "win64" fn ms_get_time_format(this: usize, p_format: *mut Guid) -> HRESULT {
    if p_format.is_null() {
        return E_POINTER;
    }
    let Some(obj) = fg_from_off(this, OFF_SEEKING) else {
        return E_INVALIDARG;
    };
    let fmt = obj.state.lock().unwrap_or_else(|e| e.into_inner()).time_format;
    write_guid(p_format, fmt);
    S_OK
}

unsafe extern "win64" fn ms_is_using_time_format(this: usize, p_format: *const Guid) -> HRESULT {
    let Some(obj) = fg_from_off(this, OFF_SEEKING) else {
        return E_INVALIDARG;
    };
    let Some(fmt) = read_guid(p_format) else {
        return E_POINTER;
    };
    if obj.state.lock().unwrap_or_else(|e| e.into_inner()).time_format == fmt {
        S_OK
    } else {
        S_FALSE
    }
}

unsafe extern "win64" fn ms_set_time_format(this: usize, p_format: *const Guid) -> HRESULT {
    let Some(obj) = fg_from_off(this, OFF_SEEKING) else {
        return E_INVALIDARG;
    };
    let Some(fmt) = read_guid(p_format) else {
        return E_POINTER;
    };
    if fmt != TIME_FORMAT_MEDIA_TIME && fmt != TIME_FORMAT_FRAME {
        return E_INVALIDARG;
    }
    obj.state.lock().unwrap_or_else(|e| e.into_inner()).time_format = fmt;
    S_OK
}

unsafe extern "win64" fn ms_get_duration(this: usize, p_duration: *mut i64) -> HRESULT {
    if p_duration.is_null() {
        return E_POINTER;
    }
    let Some(obj) = fg_from_off(this, OFF_SEEKING) else {
        return E_INVALIDARG;
    };
    let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(p_duration, st.to_current_format(st.duration_100ns));
    S_OK
}

unsafe extern "win64" fn ms_get_stop_position(this: usize, p_stop: *mut i64) -> HRESULT {
    if p_stop.is_null() {
        return E_POINTER;
    }
    let Some(obj) = fg_from_off(this, OFF_SEEKING) else {
        return E_INVALIDARG;
    };
    let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(p_stop, st.to_current_format(st.stop_pos_100ns));
    S_OK
}

unsafe extern "win64" fn ms_get_current_position(this: usize, p_cur: *mut i64) -> HRESULT {
    if p_cur.is_null() {
        return E_POINTER;
    }
    let Some(obj) = fg_from_off(this, OFF_SEEKING) else {
        return E_INVALIDARG;
    };
    let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    let pos = st.effective_pos_100ns();
    std::ptr::write_unaligned(p_cur, st.to_current_format(pos));
    S_OK
}

unsafe extern "win64" fn ms_convert_time_format(
    this: usize,
    p_target: *mut i64,
    p_target_fmt: *const Guid,
    source: i64,
    p_source_fmt: *const Guid,
) -> HRESULT {
    if p_target.is_null() {
        return E_POINTER;
    }
    let Some(obj) = fg_from_off(this, OFF_SEEKING) else {
        return E_INVALIDARG;
    };
    let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    let src_fmt = read_guid(p_source_fmt).unwrap_or(st.time_format);
    let dst_fmt = read_guid(p_target_fmt).unwrap_or(st.time_format);
    let frame_dur = st.avg_time_per_frame_100ns.max(1);
    let in_100ns = if src_fmt == TIME_FORMAT_MEDIA_TIME {
        source
    } else if src_fmt == TIME_FORMAT_FRAME {
        source.saturating_mul(frame_dur)
    } else {
        return E_INVALIDARG;
    };
    let out = if dst_fmt == TIME_FORMAT_MEDIA_TIME {
        in_100ns
    } else if dst_fmt == TIME_FORMAT_FRAME {
        in_100ns / frame_dur
    } else {
        return E_INVALIDARG;
    };
    std::ptr::write_unaligned(p_target, out);
    S_OK
}

unsafe extern "win64" fn ms_set_positions(
    this: usize,
    p_current: *mut i64,
    dw_current_flags: u32,
    p_stop: *mut i64,
    dw_stop_flags: u32,
) -> HRESULT {
    let Some(obj) = fg_from_off(this, OFF_SEEKING) else {
        return E_INVALIDARG;
    };
    let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    let cur_mode = dw_current_flags & AM_SEEKING_POSITIONING_BITS_MASK;
    let stop_mode = dw_stop_flags & AM_SEEKING_POSITIONING_BITS_MASK;

    if cur_mode != AM_SEEKING_NO_POSITIONING {
        if p_current.is_null() {
            return E_POINTER;
        }
        let val_100ns = st.from_current_format(std::ptr::read_unaligned(p_current));
        let cur = st.effective_pos_100ns();
        let new_cur = match cur_mode {
            AM_SEEKING_ABSOLUTE_POSITIONING => val_100ns.max(0),
            AM_SEEKING_RELATIVE_POSITIONING => cur.saturating_add(val_100ns).max(0),
            _ => return E_INVALIDARG,
        };
        st.current_pos_100ns = new_cur;
        st.run_start_pos_100ns = new_cur;
        st.run_start_ref_100ns = current_ref_time_100ns();
    }
    if stop_mode != AM_SEEKING_NO_POSITIONING {
        if p_stop.is_null() {
            return E_POINTER;
        }
        let val_100ns = st.from_current_format(std::ptr::read_unaligned(p_stop));
        let new_stop = match stop_mode {
            AM_SEEKING_ABSOLUTE_POSITIONING => val_100ns.max(0),
            AM_SEEKING_RELATIVE_POSITIONING => st.stop_pos_100ns.saturating_add(val_100ns).max(0),
            AM_SEEKING_INCREMENTAL_POSITIONING => st.current_pos_100ns.saturating_add(val_100ns).max(0),
            _ => return E_INVALIDARG,
        };
        st.stop_pos_100ns = new_stop;
    }
    if (dw_current_flags & AM_SEEKING_RETURN_TIME) != 0 && !p_current.is_null() {
        std::ptr::write_unaligned(p_current, st.to_current_format(st.current_pos_100ns));
    }
    if (dw_stop_flags & AM_SEEKING_RETURN_TIME) != 0 && !p_stop.is_null() {
        std::ptr::write_unaligned(p_stop, st.to_current_format(st.stop_pos_100ns));
    }
    S_OK
}

unsafe extern "win64" fn ms_get_positions(
    this: usize,
    p_current: *mut i64,
    p_stop: *mut i64,
) -> HRESULT {
    let Some(obj) = fg_from_off(this, OFF_SEEKING) else {
        return E_INVALIDARG;
    };
    let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    let cur = st.effective_pos_100ns();
    if !p_current.is_null() {
        std::ptr::write_unaligned(p_current, st.to_current_format(cur));
    }
    if !p_stop.is_null() {
        std::ptr::write_unaligned(p_stop, st.to_current_format(st.stop_pos_100ns));
    }
    S_OK
}

unsafe extern "win64" fn ms_get_available(
    this: usize,
    p_earliest: *mut i64,
    p_latest: *mut i64,
) -> HRESULT {
    let Some(obj) = fg_from_off(this, OFF_SEEKING) else {
        return E_INVALIDARG;
    };
    let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    if !p_earliest.is_null() {
        std::ptr::write_unaligned(p_earliest, 0);
    }
    if !p_latest.is_null() {
        std::ptr::write_unaligned(p_latest, st.to_current_format(st.duration_100ns));
    }
    S_OK
}

unsafe extern "win64" fn ms_set_rate_impl(this: usize, d_rate: f64) -> HRESULT {
    let Some(obj) = fg_from_off(this, OFF_SEEKING) else {
        return E_INVALIDARG;
    };
    if !d_rate.is_finite() || d_rate <= 0.0 {
        return E_INVALIDARG;
    }
    let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    let pos = st.effective_pos_100ns();
    st.run_start_pos_100ns = pos;
    st.run_start_ref_100ns = current_ref_time_100ns();
    st.rate = d_rate;
    S_OK
}
crate::win64_bridge!(fn ms_set_rate_impl(usize, f64) -> HRESULT);

unsafe extern "win64" fn ms_get_rate(this: usize, pd_rate: *mut f64) -> HRESULT {
    if pd_rate.is_null() {
        return E_POINTER;
    }
    let Some(obj) = fg_from_off(this, OFF_SEEKING) else {
        return E_INVALIDARG;
    };
    let rate = obj.state.lock().unwrap_or_else(|e| e.into_inner()).rate;
    std::ptr::write_unaligned(pd_rate, rate);
    S_OK
}

unsafe extern "win64" fn ms_get_preroll(this: usize, pll_preroll: *mut i64) -> HRESULT {
    if pll_preroll.is_null() {
        return E_POINTER;
    }
    let Some(obj) = fg_from_off(this, OFF_SEEKING) else {
        return E_INVALIDARG;
    };
    let pr = obj.state.lock().unwrap_or_else(|e| e.into_inner()).preroll_100ns;
    std::ptr::write_unaligned(pll_preroll, pr);
    S_OK
}

// ---------------------------------------------------------------------------
// IMediaPosition (REFTIME = f64 seconds)
// ---------------------------------------------------------------------------

unsafe extern "win64" fn mp_get_duration(this: usize, p_len: *mut f64) -> HRESULT {
    if p_len.is_null() {
        return E_POINTER;
    }
    let Some(obj) = fg_from_off(this, OFF_POSITION) else {
        return E_INVALIDARG;
    };
    let dur = obj.state.lock().unwrap_or_else(|e| e.into_inner()).duration_100ns;
    std::ptr::write_unaligned(p_len, dur as f64 / 10_000_000.0);
    S_OK
}

unsafe extern "win64" fn mp_put_current_position_impl(this: usize, ll_time: f64) -> HRESULT {
    let Some(obj) = fg_from_off(this, OFF_POSITION) else {
        return E_INVALIDARG;
    };
    if !ll_time.is_finite() || ll_time < 0.0 {
        return E_INVALIDARG;
    }
    let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    let ticks = (ll_time * 10_000_000.0) as i64;
    st.current_pos_100ns = ticks;
    st.run_start_pos_100ns = ticks;
    st.run_start_ref_100ns = current_ref_time_100ns();
    S_OK
}
crate::win64_bridge!(fn mp_put_current_position_impl(usize, f64) -> HRESULT);

unsafe extern "win64" fn mp_get_current_position(this: usize, p_time: *mut f64) -> HRESULT {
    if p_time.is_null() {
        return E_POINTER;
    }
    let Some(obj) = fg_from_off(this, OFF_POSITION) else {
        return E_INVALIDARG;
    };
    let pos = obj
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .effective_pos_100ns();
    std::ptr::write_unaligned(p_time, pos as f64 / 10_000_000.0);
    S_OK
}

unsafe extern "win64" fn mp_get_stop_time(this: usize, p_time: *mut f64) -> HRESULT {
    if p_time.is_null() {
        return E_POINTER;
    }
    let Some(obj) = fg_from_off(this, OFF_POSITION) else {
        return E_INVALIDARG;
    };
    let stop = obj.state.lock().unwrap_or_else(|e| e.into_inner()).stop_pos_100ns;
    std::ptr::write_unaligned(p_time, stop as f64 / 10_000_000.0);
    S_OK
}

unsafe extern "win64" fn mp_put_stop_time_impl(this: usize, ll_time: f64) -> HRESULT {
    let Some(obj) = fg_from_off(this, OFF_POSITION) else {
        return E_INVALIDARG;
    };
    if !ll_time.is_finite() || ll_time < 0.0 {
        return E_INVALIDARG;
    }
    obj.state.lock().unwrap_or_else(|e| e.into_inner()).stop_pos_100ns =
        (ll_time * 10_000_000.0) as i64;
    S_OK
}
crate::win64_bridge!(fn mp_put_stop_time_impl(usize, f64) -> HRESULT);

unsafe extern "win64" fn mp_get_preroll_time(this: usize, p_time: *mut f64) -> HRESULT {
    if p_time.is_null() {
        return E_POINTER;
    }
    let Some(obj) = fg_from_off(this, OFF_POSITION) else {
        return E_INVALIDARG;
    };
    let pr = obj.state.lock().unwrap_or_else(|e| e.into_inner()).preroll_100ns;
    std::ptr::write_unaligned(p_time, pr as f64 / 10_000_000.0);
    S_OK
}

unsafe extern "win64" fn mp_put_preroll_time_impl(this: usize, ll_time: f64) -> HRESULT {
    let Some(obj) = fg_from_off(this, OFF_POSITION) else {
        return E_INVALIDARG;
    };
    if !ll_time.is_finite() || ll_time < 0.0 {
        return E_INVALIDARG;
    }
    obj.state.lock().unwrap_or_else(|e| e.into_inner()).preroll_100ns =
        (ll_time * 10_000_000.0) as i64;
    S_OK
}
crate::win64_bridge!(fn mp_put_preroll_time_impl(usize, f64) -> HRESULT);

unsafe extern "win64" fn mp_put_rate_impl(this: usize, d_rate: f64) -> HRESULT {
    let Some(obj) = fg_from_off(this, OFF_POSITION) else {
        return E_INVALIDARG;
    };
    if !d_rate.is_finite() || d_rate <= 0.0 {
        return E_INVALIDARG;
    }
    let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    let pos = st.effective_pos_100ns();
    st.run_start_pos_100ns = pos;
    st.run_start_ref_100ns = current_ref_time_100ns();
    st.rate = d_rate;
    S_OK
}
crate::win64_bridge!(fn mp_put_rate_impl(usize, f64) -> HRESULT);

unsafe extern "win64" fn mp_get_rate(this: usize, pd_rate: *mut f64) -> HRESULT {
    if pd_rate.is_null() {
        return E_POINTER;
    }
    let Some(obj) = fg_from_off(this, OFF_POSITION) else {
        return E_INVALIDARG;
    };
    let r = obj.state.lock().unwrap_or_else(|e| e.into_inner()).rate;
    std::ptr::write_unaligned(pd_rate, r);
    S_OK
}

unsafe extern "win64" fn mp_can_seek_forward(this: usize, p_can: *mut i32) -> HRESULT {
    if p_can.is_null() {
        return E_POINTER;
    }
    if fg_from_off(this, OFF_POSITION).is_none() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(p_can, OATRUE);
    S_OK
}

unsafe extern "win64" fn mp_can_seek_backward(this: usize, p_can: *mut i32) -> HRESULT {
    if p_can.is_null() {
        return E_POINTER;
    }
    if fg_from_off(this, OFF_POSITION).is_none() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(p_can, OATRUE);
    S_OK
}

// ---------------------------------------------------------------------------
// IMediaEvent / IMediaEventEx
// ---------------------------------------------------------------------------

unsafe extern "win64" fn me_get_event_handle(this: usize, h_event: *mut isize) -> HRESULT {
    if h_event.is_null() {
        return E_POINTER;
    }
    let Some(obj) = fg_from_off(this, OFF_EVENT) else {
        return E_INVALIDARG;
    };
    let h = obj
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .ensure_event_handle();
    std::ptr::write_unaligned(h_event, h as isize);
    S_OK
}

unsafe extern "win64" fn me_get_event(
    this: usize,
    l_event_code: *mut i32,
    l_param1: *mut isize,
    l_param2: *mut isize,
    ms_timeout: i32,
) -> HRESULT {
    if l_event_code.is_null() || l_param1.is_null() || l_param2.is_null() {
        return E_POINTER;
    }
    let Some(obj) = fg_from_off(this, OFF_EVENT) else {
        return E_INVALIDARG;
    };
    let (evt, handle) = {
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        let _ = st.effective_pos_100ns();
        let e = st.events.pop_front();
        if st.events.is_empty() && st.event_handle != 0 {
            crate::kernel32::threads::ResetEvent(st.event_handle as HANDLE);
        }
        let h = if e.is_none() && ms_timeout != 0 {
            Some(st.ensure_event_handle())
        } else {
            None
        };
        (e, h)
    };
    if let Some(ev) = evt {
        std::ptr::write_unaligned(l_event_code, ev.code);
        std::ptr::write_unaligned(l_param1, ev.param1);
        std::ptr::write_unaligned(l_param2, ev.param2);
        return S_OK;
    }
    if let Some(h) = handle {
        let w = crate::kernel32::threads::WaitForSingleObject(h, ms_timeout as u32);
        if w == WAIT_OBJECT_0 {
            let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(ev) = st.events.pop_front() {
                if st.events.is_empty() && st.event_handle != 0 {
                    crate::kernel32::threads::ResetEvent(st.event_handle as HANDLE);
                }
                std::ptr::write_unaligned(l_event_code, ev.code);
                std::ptr::write_unaligned(l_param1, ev.param1);
                std::ptr::write_unaligned(l_param2, ev.param2);
                return S_OK;
            }
        }
    }
    E_ABORT
}

unsafe extern "win64" fn me_wait_for_completion(
    this: usize,
    ms_timeout: i32,
    p_ev_code: *mut i32,
) -> HRESULT {
    if p_ev_code.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(p_ev_code, 0);
    let Some(obj) = fg_from_off(this, OFF_EVENT) else {
        return E_INVALIDARG;
    };
    let mut code = 0i32;
    let mut p1 = 0isize;
    let mut p2 = 0isize;
    if me_get_event(this, &mut code, &mut p1, &mut p2, ms_timeout) == S_OK {
        if code == EC_COMPLETE || code == EC_USERABORT || code == EC_ERRORABORT {
            std::ptr::write_unaligned(p_ev_code, code);
            return S_OK;
        }
    }
    let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    if st.state == STATE_STOPPED {
        std::ptr::write_unaligned(p_ev_code, EC_COMPLETE);
        return S_OK;
    }
    E_ABORT
}

unsafe extern "win64" fn me_cancel_default_handling(this: usize, l_ev_code: i32) -> HRESULT {
    let Some(obj) = fg_from_off(this, OFF_EVENT) else {
        return E_INVALIDARG;
    };
    obj.state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .cancelled_default_events
        .insert(l_ev_code);
    S_OK
}

unsafe extern "win64" fn me_restore_default_handling(this: usize, l_ev_code: i32) -> HRESULT {
    let Some(obj) = fg_from_off(this, OFF_EVENT) else {
        return E_INVALIDARG;
    };
    obj.state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .cancelled_default_events
        .remove(&l_ev_code);
    S_OK
}

unsafe extern "win64" fn me_free_event_params(
    this: usize,
    _l_ev_code: i32,
    _l_param1: isize,
    _l_param2: isize,
) -> HRESULT {
    if fg_from_off(this, OFF_EVENT).is_none() {
        return E_INVALIDARG;
    }
    S_OK
}

unsafe extern "win64" fn me_set_notify_window(
    this: usize,
    hwnd: isize,
    l_msg: i32,
    l_instance_data: isize,
) -> HRESULT {
    let Some(obj) = fg_from_off(this, OFF_EVENT) else {
        return E_INVALIDARG;
    };
    let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    st.notify_hwnd = hwnd;
    st.notify_msg = l_msg;
    st.notify_instance_data = l_instance_data;
    S_OK
}

unsafe extern "win64" fn me_set_notify_flags(this: usize, flags: i32) -> HRESULT {
    let Some(obj) = fg_from_off(this, OFF_EVENT) else {
        return E_INVALIDARG;
    };
    if flags != 0 && flags != 1 {
        return E_INVALIDARG;
    }
    obj.state.lock().unwrap_or_else(|e| e.into_inner()).notify_flags = flags;
    S_OK
}

unsafe extern "win64" fn me_get_notify_flags(this: usize, p_flags: *mut i32) -> HRESULT {
    if p_flags.is_null() {
        return E_POINTER;
    }
    let Some(obj) = fg_from_off(this, OFF_EVENT) else {
        return E_INVALIDARG;
    };
    let f = obj.state.lock().unwrap_or_else(|e| e.into_inner()).notify_flags;
    std::ptr::write_unaligned(p_flags, f);
    S_OK
}

// ---------------------------------------------------------------------------
// IBasicAudio
// ---------------------------------------------------------------------------

unsafe extern "win64" fn ba_put_volume(this: usize, l_volume: i32) -> HRESULT {
    let Some(obj) = fg_from_off(this, OFF_AUDIO) else {
        return E_INVALIDARG;
    };
    if !(-10_000..=0).contains(&l_volume) {
        return E_INVALIDARG;
    }
    obj.state.lock().unwrap_or_else(|e| e.into_inner()).volume = l_volume;
    S_OK
}

unsafe extern "win64" fn ba_get_volume(this: usize, pl_volume: *mut i32) -> HRESULT {
    if pl_volume.is_null() {
        return E_POINTER;
    }
    let Some(obj) = fg_from_off(this, OFF_AUDIO) else {
        return E_INVALIDARG;
    };
    let v = obj.state.lock().unwrap_or_else(|e| e.into_inner()).volume;
    std::ptr::write_unaligned(pl_volume, v);
    S_OK
}

unsafe extern "win64" fn ba_put_balance(this: usize, l_balance: i32) -> HRESULT {
    let Some(obj) = fg_from_off(this, OFF_AUDIO) else {
        return E_INVALIDARG;
    };
    if !(-10_000..=10_000).contains(&l_balance) {
        return E_INVALIDARG;
    }
    obj.state.lock().unwrap_or_else(|e| e.into_inner()).balance = l_balance;
    S_OK
}

unsafe extern "win64" fn ba_get_balance(this: usize, pl_balance: *mut i32) -> HRESULT {
    if pl_balance.is_null() {
        return E_POINTER;
    }
    let Some(obj) = fg_from_off(this, OFF_AUDIO) else {
        return E_INVALIDARG;
    };
    let b = obj.state.lock().unwrap_or_else(|e| e.into_inner()).balance;
    std::ptr::write_unaligned(pl_balance, b);
    S_OK
}

// ---------------------------------------------------------------------------
// IBasicVideo / IBasicVideo2
// ---------------------------------------------------------------------------

unsafe extern "win64" fn bv_get_avg_time_per_frame(this: usize, p_avg: *mut f64) -> HRESULT {
    if p_avg.is_null() {
        return E_POINTER;
    }
    let Some(obj) = fg_from_off(this, OFF_VIDEO) else {
        return E_INVALIDARG;
    };
    let v = obj
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .avg_time_per_frame_100ns;
    std::ptr::write_unaligned(p_avg, v as f64 / 10_000_000.0);
    S_OK
}

unsafe extern "win64" fn bv_get_bit_rate(this: usize, p_br: *mut i32) -> HRESULT {
    if p_br.is_null() {
        return E_POINTER;
    }
    let Some(obj) = fg_from_off(this, OFF_VIDEO) else {
        return E_INVALIDARG;
    };
    let br = obj.state.lock().unwrap_or_else(|e| e.into_inner()).bitrate;
    std::ptr::write_unaligned(p_br, br);
    S_OK
}

unsafe extern "win64" fn bv_get_bit_error_rate(this: usize, p_ber: *mut i32) -> HRESULT {
    if p_ber.is_null() {
        return E_POINTER;
    }
    if fg_from_off(this, OFF_VIDEO).is_none() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(p_ber, 0);
    S_OK
}

unsafe extern "win64" fn bv_get_video_width(this: usize, p_w: *mut i32) -> HRESULT {
    if p_w.is_null() {
        return E_POINTER;
    }
    let Some(obj) = fg_from_off(this, OFF_VIDEO) else {
        return E_INVALIDARG;
    };
    let w = obj.state.lock().unwrap_or_else(|e| e.into_inner()).video_width;
    std::ptr::write_unaligned(p_w, w);
    S_OK
}

unsafe extern "win64" fn bv_get_video_height(this: usize, p_h: *mut i32) -> HRESULT {
    if p_h.is_null() {
        return E_POINTER;
    }
    let Some(obj) = fg_from_off(this, OFF_VIDEO) else {
        return E_INVALIDARG;
    };
    let h = obj.state.lock().unwrap_or_else(|e| e.into_inner()).video_height;
    std::ptr::write_unaligned(p_h, h);
    S_OK
}

unsafe extern "win64" fn bv_put_src_left(this: usize, v: i32) -> HRESULT {
    let Some(obj) = fg_from_off(this, OFF_VIDEO) else {
        return E_INVALIDARG;
    };
    let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    st.src_rect[0] = v;
    st.using_default_src = false;
    S_OK
}

unsafe extern "win64" fn bv_get_src_left(this: usize, p: *mut i32) -> HRESULT {
    if p.is_null() {
        return E_POINTER;
    }
    let Some(obj) = fg_from_off(this, OFF_VIDEO) else {
        return E_INVALIDARG;
    };
    std::ptr::write_unaligned(p, obj.state.lock().unwrap_or_else(|e| e.into_inner()).src_rect[0]);
    S_OK
}

unsafe extern "win64" fn bv_put_src_width(this: usize, v: i32) -> HRESULT {
    let Some(obj) = fg_from_off(this, OFF_VIDEO) else {
        return E_INVALIDARG;
    };
    let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    st.src_rect[2] = v;
    st.using_default_src = false;
    S_OK
}

unsafe extern "win64" fn bv_get_src_width(this: usize, p: *mut i32) -> HRESULT {
    if p.is_null() {
        return E_POINTER;
    }
    let Some(obj) = fg_from_off(this, OFF_VIDEO) else {
        return E_INVALIDARG;
    };
    std::ptr::write_unaligned(p, obj.state.lock().unwrap_or_else(|e| e.into_inner()).src_rect[2]);
    S_OK
}

unsafe extern "win64" fn bv_put_src_top(this: usize, v: i32) -> HRESULT {
    let Some(obj) = fg_from_off(this, OFF_VIDEO) else {
        return E_INVALIDARG;
    };
    let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    st.src_rect[1] = v;
    st.using_default_src = false;
    S_OK
}

unsafe extern "win64" fn bv_get_src_top(this: usize, p: *mut i32) -> HRESULT {
    if p.is_null() {
        return E_POINTER;
    }
    let Some(obj) = fg_from_off(this, OFF_VIDEO) else {
        return E_INVALIDARG;
    };
    std::ptr::write_unaligned(p, obj.state.lock().unwrap_or_else(|e| e.into_inner()).src_rect[1]);
    S_OK
}

unsafe extern "win64" fn bv_put_src_height(this: usize, v: i32) -> HRESULT {
    let Some(obj) = fg_from_off(this, OFF_VIDEO) else {
        return E_INVALIDARG;
    };
    let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    st.src_rect[3] = v;
    st.using_default_src = false;
    S_OK
}

unsafe extern "win64" fn bv_get_src_height(this: usize, p: *mut i32) -> HRESULT {
    if p.is_null() {
        return E_POINTER;
    }
    let Some(obj) = fg_from_off(this, OFF_VIDEO) else {
        return E_INVALIDARG;
    };
    std::ptr::write_unaligned(p, obj.state.lock().unwrap_or_else(|e| e.into_inner()).src_rect[3]);
    S_OK
}

unsafe extern "win64" fn bv_put_dst_left(this: usize, v: i32) -> HRESULT {
    let Some(obj) = fg_from_off(this, OFF_VIDEO) else {
        return E_INVALIDARG;
    };
    let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    st.dst_rect[0] = v;
    st.using_default_dst = false;
    S_OK
}

unsafe extern "win64" fn bv_get_dst_left(this: usize, p: *mut i32) -> HRESULT {
    if p.is_null() {
        return E_POINTER;
    }
    let Some(obj) = fg_from_off(this, OFF_VIDEO) else {
        return E_INVALIDARG;
    };
    std::ptr::write_unaligned(p, obj.state.lock().unwrap_or_else(|e| e.into_inner()).dst_rect[0]);
    S_OK
}

unsafe extern "win64" fn bv_put_dst_width(this: usize, v: i32) -> HRESULT {
    let Some(obj) = fg_from_off(this, OFF_VIDEO) else {
        return E_INVALIDARG;
    };
    let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    st.dst_rect[2] = v;
    st.using_default_dst = false;
    S_OK
}

unsafe extern "win64" fn bv_get_dst_width(this: usize, p: *mut i32) -> HRESULT {
    if p.is_null() {
        return E_POINTER;
    }
    let Some(obj) = fg_from_off(this, OFF_VIDEO) else {
        return E_INVALIDARG;
    };
    std::ptr::write_unaligned(p, obj.state.lock().unwrap_or_else(|e| e.into_inner()).dst_rect[2]);
    S_OK
}

unsafe extern "win64" fn bv_put_dst_top(this: usize, v: i32) -> HRESULT {
    let Some(obj) = fg_from_off(this, OFF_VIDEO) else {
        return E_INVALIDARG;
    };
    let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    st.dst_rect[1] = v;
    st.using_default_dst = false;
    S_OK
}

unsafe extern "win64" fn bv_get_dst_top(this: usize, p: *mut i32) -> HRESULT {
    if p.is_null() {
        return E_POINTER;
    }
    let Some(obj) = fg_from_off(this, OFF_VIDEO) else {
        return E_INVALIDARG;
    };
    std::ptr::write_unaligned(p, obj.state.lock().unwrap_or_else(|e| e.into_inner()).dst_rect[1]);
    S_OK
}

unsafe extern "win64" fn bv_put_dst_height(this: usize, v: i32) -> HRESULT {
    let Some(obj) = fg_from_off(this, OFF_VIDEO) else {
        return E_INVALIDARG;
    };
    let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    st.dst_rect[3] = v;
    st.using_default_dst = false;
    S_OK
}

unsafe extern "win64" fn bv_get_dst_height(this: usize, p: *mut i32) -> HRESULT {
    if p.is_null() {
        return E_POINTER;
    }
    let Some(obj) = fg_from_off(this, OFF_VIDEO) else {
        return E_INVALIDARG;
    };
    std::ptr::write_unaligned(p, obj.state.lock().unwrap_or_else(|e| e.into_inner()).dst_rect[3]);
    S_OK
}

unsafe extern "win64" fn bv_set_src_pos(
    this: usize,
    left: i32,
    top: i32,
    width: i32,
    height: i32,
) -> HRESULT {
    let Some(obj) = fg_from_off(this, OFF_VIDEO) else {
        return E_INVALIDARG;
    };
    let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    st.src_rect = [left, top, width, height];
    st.using_default_src = false;
    S_OK
}

unsafe extern "win64" fn bv_get_src_pos(
    this: usize,
    left: *mut i32,
    top: *mut i32,
    width: *mut i32,
    height: *mut i32,
) -> HRESULT {
    if left.is_null() || top.is_null() || width.is_null() || height.is_null() {
        return E_POINTER;
    }
    let Some(obj) = fg_from_off(this, OFF_VIDEO) else {
        return E_INVALIDARG;
    };
    let r = obj.state.lock().unwrap_or_else(|e| e.into_inner()).src_rect;
    std::ptr::write_unaligned(left, r[0]);
    std::ptr::write_unaligned(top, r[1]);
    std::ptr::write_unaligned(width, r[2]);
    std::ptr::write_unaligned(height, r[3]);
    S_OK
}

unsafe extern "win64" fn bv_set_default_src_pos(this: usize) -> HRESULT {
    let Some(obj) = fg_from_off(this, OFF_VIDEO) else {
        return E_INVALIDARG;
    };
    let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    st.src_rect = [0, 0, st.video_width, st.video_height];
    st.using_default_src = true;
    S_OK
}

unsafe extern "win64" fn bv_set_dst_pos(
    this: usize,
    left: i32,
    top: i32,
    width: i32,
    height: i32,
) -> HRESULT {
    let Some(obj) = fg_from_off(this, OFF_VIDEO) else {
        return E_INVALIDARG;
    };
    let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    st.dst_rect = [left, top, width, height];
    st.using_default_dst = false;
    S_OK
}

unsafe extern "win64" fn bv_get_dst_pos(
    this: usize,
    left: *mut i32,
    top: *mut i32,
    width: *mut i32,
    height: *mut i32,
) -> HRESULT {
    if left.is_null() || top.is_null() || width.is_null() || height.is_null() {
        return E_POINTER;
    }
    let Some(obj) = fg_from_off(this, OFF_VIDEO) else {
        return E_INVALIDARG;
    };
    let r = obj.state.lock().unwrap_or_else(|e| e.into_inner()).dst_rect;
    std::ptr::write_unaligned(left, r[0]);
    std::ptr::write_unaligned(top, r[1]);
    std::ptr::write_unaligned(width, r[2]);
    std::ptr::write_unaligned(height, r[3]);
    S_OK
}

unsafe extern "win64" fn bv_set_default_dst_pos(this: usize) -> HRESULT {
    let Some(obj) = fg_from_off(this, OFF_VIDEO) else {
        return E_INVALIDARG;
    };
    let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    st.dst_rect = [0, 0, st.video_width, st.video_height];
    st.using_default_dst = true;
    S_OK
}

unsafe extern "win64" fn bv_get_video_size(
    this: usize,
    p_w: *mut i32,
    p_h: *mut i32,
) -> HRESULT {
    if p_w.is_null() || p_h.is_null() {
        return E_POINTER;
    }
    let Some(obj) = fg_from_off(this, OFF_VIDEO) else {
        return E_INVALIDARG;
    };
    let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(p_w, st.video_width);
    std::ptr::write_unaligned(p_h, st.video_height);
    S_OK
}

unsafe extern "win64" fn bv_get_video_palette_entries(
    this: usize,
    _start: i32,
    _entries: i32,
    p_retrieved: *mut i32,
    _p_palette: *mut i32,
) -> HRESULT {
    if !p_retrieved.is_null() {
        std::ptr::write_unaligned(p_retrieved, 0);
    }
    if fg_from_off(this, OFF_VIDEO).is_none() {
        return E_INVALIDARG;
    }
    VFW_E_NO_ACCEPTABLE_TYPES
}

unsafe extern "win64" fn bv_get_current_image(
    this: usize,
    p_buf_size: *mut i32,
    p_dib: *mut i32,
) -> HRESULT {
    if p_buf_size.is_null() {
        return E_POINTER;
    }
    let Some(obj) = fg_from_off(this, OFF_VIDEO) else {
        return E_INVALIDARG;
    };
    let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    let w = st.video_width.max(0) as usize;
    let h = st.video_height.max(0) as usize;
    if w == 0 || h == 0 {
        return VFW_E_NOT_PAUSED;
    }
    let img_bytes = w.saturating_mul(h).saturating_mul(4);
    let total = 40usize.saturating_add(img_bytes);
    if p_dib.is_null() {
        std::ptr::write_unaligned(p_buf_size, total as i32);
        return S_OK;
    }
    let avail = std::ptr::read_unaligned(p_buf_size).max(0) as usize;
    if avail < total {
        return E_OUTOFMEMORY;
    }
    let mut hdr = [0u8; 40];
    hdr[0..4].copy_from_slice(&40u32.to_le_bytes());
    hdr[4..8].copy_from_slice(&(w as i32).to_le_bytes());
    hdr[8..12].copy_from_slice(&(h as i32).to_le_bytes());
    hdr[12..14].copy_from_slice(&1u16.to_le_bytes());
    hdr[14..16].copy_from_slice(&32u16.to_le_bytes());
    hdr[20..24].copy_from_slice(&(img_bytes as u32).to_le_bytes());
    let dst = p_dib as *mut u8;
    std::ptr::copy_nonoverlapping(hdr.as_ptr(), dst, 40);
    std::ptr::write_bytes(dst.add(40), 0, img_bytes);
    std::ptr::write_unaligned(p_buf_size, total as i32);
    S_OK
}

unsafe extern "win64" fn bv_is_using_default_src(this: usize) -> HRESULT {
    let Some(obj) = fg_from_off(this, OFF_VIDEO) else {
        return E_INVALIDARG;
    };
    if obj.state.lock().unwrap_or_else(|e| e.into_inner()).using_default_src {
        S_OK
    } else {
        S_FALSE
    }
}

unsafe extern "win64" fn bv_is_using_default_dst(this: usize) -> HRESULT {
    let Some(obj) = fg_from_off(this, OFF_VIDEO) else {
        return E_INVALIDARG;
    };
    if obj.state.lock().unwrap_or_else(|e| e.into_inner()).using_default_dst {
        S_OK
    } else {
        S_FALSE
    }
}

unsafe extern "win64" fn bv_get_preferred_aspect_ratio(
    this: usize,
    pl_x: *mut i32,
    pl_y: *mut i32,
) -> HRESULT {
    if pl_x.is_null() || pl_y.is_null() {
        return E_POINTER;
    }
    let Some(obj) = fg_from_off(this, OFF_VIDEO) else {
        return E_INVALIDARG;
    };
    let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    let (w, h) = (st.video_width, st.video_height);
    if w > 0 && h > 0 {
        std::ptr::write_unaligned(pl_x, w);
        std::ptr::write_unaligned(pl_y, h);
    } else {
        std::ptr::write_unaligned(pl_x, 4);
        std::ptr::write_unaligned(pl_y, 3);
    }
    S_OK
}

// ---------------------------------------------------------------------------
// IVideoWindow
// ---------------------------------------------------------------------------

unsafe extern "win64" fn vw_put_caption(this: usize, caption: LPCWSTR) -> HRESULT {
    let Some(obj) = fg_from_off(this, OFF_WINDOW) else {
        return E_INVALIDARG;
    };
    let s = if caption.is_null() {
        String::new()
    } else {
        from_wide(caption)
    };
    obj.state.lock().unwrap_or_else(|e| e.into_inner()).caption = s;
    S_OK
}

unsafe extern "win64" fn vw_get_caption(this: usize, p_caption: *mut *mut u16) -> HRESULT {
    if p_caption.is_null() {
        return E_POINTER;
    }
    write_null_out(p_caption);
    let Some(obj) = fg_from_off(this, OFF_WINDOW) else {
        return E_INVALIDARG;
    };
    let s = obj.state.lock().unwrap_or_else(|e| e.into_inner()).caption.clone();
    let wide: Vec<u16> = s.encode_utf16().chain(std::iter::once(0)).collect();
    let bstr = SysAllocString(wide.as_ptr());
    if bstr.is_null() {
        return E_OUTOFMEMORY;
    }
    std::ptr::write_unaligned(p_caption, bstr);
    S_OK
}

macro_rules! impl_vw_i32_prop {
    ($put:ident, $get:ident, $field:ident) => {
        unsafe extern "win64" fn $put(this: usize, val: i32) -> HRESULT {
            let Some(obj) = fg_from_off(this, OFF_WINDOW) else {
                return E_INVALIDARG;
            };
            obj.state.lock().unwrap_or_else(|e| e.into_inner()).$field = val;
            S_OK
        }
        unsafe extern "win64" fn $get(this: usize, out: *mut i32) -> HRESULT {
            if out.is_null() {
                return E_POINTER;
            }
            let Some(obj) = fg_from_off(this, OFF_WINDOW) else {
                return E_INVALIDARG;
            };
            let v = obj.state.lock().unwrap_or_else(|e| e.into_inner()).$field;
            std::ptr::write_unaligned(out, v);
            S_OK
        }
    };
}

impl_vw_i32_prop!(vw_put_style, vw_get_style, window_style);
impl_vw_i32_prop!(vw_put_style_ex, vw_get_style_ex, window_style_ex);
impl_vw_i32_prop!(vw_put_auto_show, vw_get_auto_show, auto_show);
impl_vw_i32_prop!(vw_put_window_state, vw_get_window_state, window_state);
impl_vw_i32_prop!(vw_put_bg_palette, vw_get_bg_palette, background_palette);
impl_vw_i32_prop!(vw_put_visible, vw_get_visible, visible);
impl_vw_i32_prop!(vw_put_left, vw_get_left, win_left);
impl_vw_i32_prop!(vw_put_width, vw_get_width, win_width);
impl_vw_i32_prop!(vw_put_top, vw_get_top, win_top);
impl_vw_i32_prop!(vw_put_height, vw_get_height, win_height);
impl_vw_i32_prop!(vw_put_border_color, vw_get_border_color, border_color);
impl_vw_i32_prop!(vw_put_fullscreen, vw_get_fullscreen, fullscreen_mode);

unsafe extern "win64" fn vw_put_owner(this: usize, owner: isize) -> HRESULT {
    let Some(obj) = fg_from_off(this, OFF_WINDOW) else {
        return E_INVALIDARG;
    };
    obj.state.lock().unwrap_or_else(|e| e.into_inner()).owner = owner;
    S_OK
}

unsafe extern "win64" fn vw_get_owner(this: usize, p_owner: *mut isize) -> HRESULT {
    if p_owner.is_null() {
        return E_POINTER;
    }
    let Some(obj) = fg_from_off(this, OFF_WINDOW) else {
        return E_INVALIDARG;
    };
    std::ptr::write_unaligned(p_owner, obj.state.lock().unwrap_or_else(|e| e.into_inner()).owner);
    S_OK
}

unsafe extern "win64" fn vw_put_message_drain(this: usize, drain: isize) -> HRESULT {
    let Some(obj) = fg_from_off(this, OFF_WINDOW) else {
        return E_INVALIDARG;
    };
    obj.state.lock().unwrap_or_else(|e| e.into_inner()).message_drain = drain;
    S_OK
}

unsafe extern "win64" fn vw_get_message_drain(this: usize, p_drain: *mut isize) -> HRESULT {
    if p_drain.is_null() {
        return E_POINTER;
    }
    let Some(obj) = fg_from_off(this, OFF_WINDOW) else {
        return E_INVALIDARG;
    };
    std::ptr::write_unaligned(
        p_drain,
        obj.state.lock().unwrap_or_else(|e| e.into_inner()).message_drain,
    );
    S_OK
}

unsafe extern "win64" fn vw_set_window_foreground(this: usize, _focus: i32) -> HRESULT {
    if fg_from_off(this, OFF_WINDOW).is_none() {
        return E_INVALIDARG;
    }
    S_OK
}

unsafe extern "win64" fn vw_notify_owner_message(
    this: usize,
    _hwnd: isize,
    _u_msg: i32,
    _wparam: isize,
    _lparam: isize,
) -> HRESULT {
    if fg_from_off(this, OFF_WINDOW).is_none() {
        return E_INVALIDARG;
    }
    S_OK
}

unsafe extern "win64" fn vw_set_window_position(
    this: usize,
    left: i32,
    top: i32,
    width: i32,
    height: i32,
) -> HRESULT {
    let Some(obj) = fg_from_off(this, OFF_WINDOW) else {
        return E_INVALIDARG;
    };
    let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    st.win_left = left;
    st.win_top = top;
    st.win_width = width;
    st.win_height = height;
    S_OK
}

unsafe extern "win64" fn vw_get_window_position(
    this: usize,
    left: *mut i32,
    top: *mut i32,
    width: *mut i32,
    height: *mut i32,
) -> HRESULT {
    if left.is_null() || top.is_null() || width.is_null() || height.is_null() {
        return E_POINTER;
    }
    let Some(obj) = fg_from_off(this, OFF_WINDOW) else {
        return E_INVALIDARG;
    };
    let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(left, st.win_left);
    std::ptr::write_unaligned(top, st.win_top);
    std::ptr::write_unaligned(width, st.win_width);
    std::ptr::write_unaligned(height, st.win_height);
    S_OK
}

unsafe extern "win64" fn vw_get_min_ideal_image_size(
    this: usize,
    p_w: *mut i32,
    p_h: *mut i32,
) -> HRESULT {
    if p_w.is_null() || p_h.is_null() {
        return E_POINTER;
    }
    let Some(obj) = fg_from_off(this, OFF_WINDOW) else {
        return E_INVALIDARG;
    };
    let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(p_w, st.video_width.max(1));
    std::ptr::write_unaligned(p_h, st.video_height.max(1));
    S_OK
}

unsafe extern "win64" fn vw_get_max_ideal_image_size(
    this: usize,
    p_w: *mut i32,
    p_h: *mut i32,
) -> HRESULT {
    vw_get_min_ideal_image_size(this, p_w, p_h)
}

unsafe extern "win64" fn vw_get_restore_position(
    this: usize,
    left: *mut i32,
    top: *mut i32,
    width: *mut i32,
    height: *mut i32,
) -> HRESULT {
    vw_get_window_position(this, left, top, width, height)
}

unsafe extern "win64" fn vw_hide_cursor(this: usize, hide: i32) -> HRESULT {
    let Some(obj) = fg_from_off(this, OFF_WINDOW) else {
        return E_INVALIDARG;
    };
    obj.state.lock().unwrap_or_else(|e| e.into_inner()).cursor_hidden =
        if hide != 0 { OATRUE } else { OAFALSE };
    S_OK
}

unsafe extern "win64" fn vw_is_cursor_hidden(this: usize, p_hidden: *mut i32) -> HRESULT {
    if p_hidden.is_null() {
        return E_POINTER;
    }
    let Some(obj) = fg_from_off(this, OFF_WINDOW) else {
        return E_INVALIDARG;
    };
    let h = obj.state.lock().unwrap_or_else(|e| e.into_inner()).cursor_hidden;
    std::ptr::write_unaligned(p_hidden, h);
    S_OK
}

// ---------------------------------------------------------------------------
// IMediaFilter (on FilterGraph)
// ---------------------------------------------------------------------------

unsafe extern "win64" fn mf_get_class_id(this: usize, p_clsid: *mut Guid) -> HRESULT {
    if p_clsid.is_null() {
        return E_POINTER;
    }
    let Some(obj) = fg_from_off(this, OFF_MEDIA_FLT) else {
        return E_INVALIDARG;
    };
    write_guid(p_clsid, obj.state.lock().unwrap_or_else(|e| e.into_inner()).clsid);
    S_OK
}

unsafe extern "win64" fn mf_stop(this: usize) -> HRESULT {
    let Some(obj) = fg_from_off(this, OFF_MEDIA_FLT) else {
        return E_INVALIDARG;
    };
    fg_set_state(obj, STATE_STOPPED, 0)
}

unsafe extern "win64" fn mf_pause(this: usize) -> HRESULT {
    let Some(obj) = fg_from_off(this, OFF_MEDIA_FLT) else {
        return E_INVALIDARG;
    };
    fg_set_state(obj, STATE_PAUSED, 0)
}

unsafe extern "win64" fn mf_run(this: usize, t_start: i64) -> HRESULT {
    let Some(obj) = fg_from_off(this, OFF_MEDIA_FLT) else {
        return E_INVALIDARG;
    };
    fg_set_state(obj, STATE_RUNNING, t_start)
}

unsafe extern "win64" fn mf_get_state(this: usize, _timeout: u32, p_state: *mut i32) -> HRESULT {
    if p_state.is_null() {
        return E_POINTER;
    }
    let Some(obj) = fg_from_off(this, OFF_MEDIA_FLT) else {
        return E_INVALIDARG;
    };
    let s = obj.state.lock().unwrap_or_else(|e| e.into_inner()).state;
    std::ptr::write_unaligned(p_state, s);
    S_OK
}

unsafe extern "win64" fn mf_set_sync_source(this: usize, p_clock: *mut c_void) -> HRESULT {
    let Some(obj) = fg_from_off(this, OFF_MEDIA_FLT) else {
        return E_INVALIDARG;
    };
    fg_set_sync_source_inner(obj, p_clock)
}

unsafe extern "win64" fn mf_get_sync_source(this: usize, pp_clock: *mut *mut c_void) -> HRESULT {
    if pp_clock.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_clock);
    let Some(obj) = fg_from_off(this, OFF_MEDIA_FLT) else {
        return E_INVALIDARG;
    };
    let clk = obj.state.lock().unwrap_or_else(|e| e.into_inner()).clock;
    if clk != 0 {
        com_call_add_ref(clk as *mut c_void);
        std::ptr::write_unaligned(pp_clock, clk as *mut c_void);
    }
    S_OK
}

// ---------------------------------------------------------------------------
// IVideoFrameStep
// ---------------------------------------------------------------------------

unsafe extern "win64" fn fs_step(this: usize, frame_count: u32, _filter: *mut c_void) -> HRESULT {
    let Some(obj) = fg_from_off(this, OFF_FRAME_STEP) else {
        return E_INVALIDARG;
    };
    let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    let delta = (frame_count as i64).saturating_mul(st.avg_time_per_frame_100ns);
    st.current_pos_100ns = st.current_pos_100ns.saturating_add(delta);
    S_OK
}

unsafe extern "win64" fn fs_can_step(this: usize, _multiple: i32, _filter: *mut c_void) -> HRESULT {
    if fg_from_off(this, OFF_FRAME_STEP).is_none() {
        return E_INVALIDARG;
    }
    S_OK
}

unsafe extern "win64" fn fs_cancel_step(this: usize) -> HRESULT {
    if fg_from_off(this, OFF_FRAME_STEP).is_none() {
        return E_INVALIDARG;
    }
    S_OK
}

// ---------------------------------------------------------------------------
// Vtables
// ---------------------------------------------------------------------------

fn graph_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 21]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            fg_qi as *const () as usize,
            fg_add_ref as *const () as usize,
            fg_release as *const () as usize,
            fg_add_filter as *const () as usize,
            fg_remove_filter as *const () as usize,
            fg_enum_filters as *const () as usize,
            fg_find_filter_by_name as *const () as usize,
            fg_connect_direct as *const () as usize,
            fg_reconnect as *const () as usize,
            fg_disconnect as *const () as usize,
            fg_set_default_sync_source as *const () as usize,
            fg_connect as *const () as usize,
            fg_render as *const () as usize,
            fg_render_file as *const () as usize,
            fg_add_source_filter as *const () as usize,
            fg_set_log_file as *const () as usize,
            fg_abort as *const () as usize,
            fg_should_operation_continue as *const () as usize,
            fg_add_source_filter_for_moniker as *const () as usize,
            fg_reconnect_ex as *const () as usize,
            fg_render_ex as *const () as usize,
        ]
    })
}

fn control_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 16]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            mc_qi as *const () as usize,
            mc_add_ref as *const () as usize,
            mc_release as *const () as usize,
            dispatch_get_type_info_count as *const () as usize,
            dispatch_get_type_info as *const () as usize,
            dispatch_get_ids_of_names as *const () as usize,
            dispatch_invoke as *const () as usize,
            mc_run as *const () as usize,
            mc_pause as *const () as usize,
            mc_stop as *const () as usize,
            mc_get_state as *const () as usize,
            mc_render_file as *const () as usize,
            mc_add_source_filter as *const () as usize,
            mc_get_filter_collection as *const () as usize,
            mc_get_reg_filter_collection as *const () as usize,
            mc_stop_when_ready as *const () as usize,
        ]
    })
}

fn seeking_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 20]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            ms_qi as *const () as usize,
            ms_add_ref as *const () as usize,
            ms_release as *const () as usize,
            ms_get_capabilities as *const () as usize,
            ms_check_capabilities as *const () as usize,
            ms_is_format_supported as *const () as usize,
            ms_query_preferred_format as *const () as usize,
            ms_get_time_format as *const () as usize,
            ms_is_using_time_format as *const () as usize,
            ms_set_time_format as *const () as usize,
            ms_get_duration as *const () as usize,
            ms_get_stop_position as *const () as usize,
            ms_get_current_position as *const () as usize,
            ms_convert_time_format as *const () as usize,
            ms_set_positions as *const () as usize,
            ms_get_positions as *const () as usize,
            ms_get_available as *const () as usize,
            crate::bridge_entry!(ms_set_rate_impl) as usize,
            ms_get_rate as *const () as usize,
            ms_get_preroll as *const () as usize,
        ]
    })
}

fn position_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 18]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            mp_qi as *const () as usize,
            mp_add_ref as *const () as usize,
            mp_release as *const () as usize,
            dispatch_get_type_info_count as *const () as usize,
            dispatch_get_type_info as *const () as usize,
            dispatch_get_ids_of_names as *const () as usize,
            dispatch_invoke as *const () as usize,
            mp_get_duration as *const () as usize,
            crate::bridge_entry!(mp_put_current_position_impl) as usize,
            mp_get_current_position as *const () as usize,
            mp_get_stop_time as *const () as usize,
            crate::bridge_entry!(mp_put_stop_time_impl) as usize,
            mp_get_preroll_time as *const () as usize,
            crate::bridge_entry!(mp_put_preroll_time_impl) as usize,
            crate::bridge_entry!(mp_put_rate_impl) as usize,
            mp_get_rate as *const () as usize,
            mp_can_seek_forward as *const () as usize,
            mp_can_seek_backward as *const () as usize,
        ]
    })
}

fn event_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 16]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            me_qi as *const () as usize,
            me_add_ref as *const () as usize,
            me_release as *const () as usize,
            dispatch_get_type_info_count as *const () as usize,
            dispatch_get_type_info as *const () as usize,
            dispatch_get_ids_of_names as *const () as usize,
            dispatch_invoke as *const () as usize,
            me_get_event_handle as *const () as usize,
            me_get_event as *const () as usize,
            me_wait_for_completion as *const () as usize,
            me_cancel_default_handling as *const () as usize,
            me_restore_default_handling as *const () as usize,
            me_free_event_params as *const () as usize,
            me_set_notify_window as *const () as usize,
            me_set_notify_flags as *const () as usize,
            me_get_notify_flags as *const () as usize,
        ]
    })
}

fn basic_audio_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 11]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            ba_qi as *const () as usize,
            ba_add_ref as *const () as usize,
            ba_release as *const () as usize,
            dispatch_get_type_info_count as *const () as usize,
            dispatch_get_type_info as *const () as usize,
            dispatch_get_ids_of_names as *const () as usize,
            dispatch_invoke as *const () as usize,
            ba_put_volume as *const () as usize,
            ba_get_volume as *const () as usize,
            ba_put_balance as *const () as usize,
            ba_get_balance as *const () as usize,
        ]
    })
}

fn basic_video_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 40]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            bv_qi as *const () as usize,
            bv_add_ref as *const () as usize,
            bv_release as *const () as usize,
            dispatch_get_type_info_count as *const () as usize,
            dispatch_get_type_info as *const () as usize,
            dispatch_get_ids_of_names as *const () as usize,
            dispatch_invoke as *const () as usize,
            bv_get_avg_time_per_frame as *const () as usize,
            bv_get_bit_rate as *const () as usize,
            bv_get_bit_error_rate as *const () as usize,
            bv_get_video_width as *const () as usize,
            bv_get_video_height as *const () as usize,
            bv_put_src_left as *const () as usize,
            bv_get_src_left as *const () as usize,
            bv_put_src_width as *const () as usize,
            bv_get_src_width as *const () as usize,
            bv_put_src_top as *const () as usize,
            bv_get_src_top as *const () as usize,
            bv_put_src_height as *const () as usize,
            bv_get_src_height as *const () as usize,
            bv_put_dst_left as *const () as usize,
            bv_get_dst_left as *const () as usize,
            bv_put_dst_width as *const () as usize,
            bv_get_dst_width as *const () as usize,
            bv_put_dst_top as *const () as usize,
            bv_get_dst_top as *const () as usize,
            bv_put_dst_height as *const () as usize,
            bv_get_dst_height as *const () as usize,
            bv_set_src_pos as *const () as usize,
            bv_get_src_pos as *const () as usize,
            bv_set_default_src_pos as *const () as usize,
            bv_set_dst_pos as *const () as usize,
            bv_get_dst_pos as *const () as usize,
            bv_set_default_dst_pos as *const () as usize,
            bv_get_video_size as *const () as usize,
            bv_get_video_palette_entries as *const () as usize,
            bv_get_current_image as *const () as usize,
            bv_is_using_default_src as *const () as usize,
            bv_is_using_default_dst as *const () as usize,
            bv_get_preferred_aspect_ratio as *const () as usize,
        ]
    })
}

fn video_window_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 46]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            vw_qi as *const () as usize,
            vw_add_ref as *const () as usize,
            vw_release as *const () as usize,
            dispatch_get_type_info_count as *const () as usize,
            dispatch_get_type_info as *const () as usize,
            dispatch_get_ids_of_names as *const () as usize,
            dispatch_invoke as *const () as usize,
            vw_put_caption as *const () as usize,
            vw_get_caption as *const () as usize,
            vw_put_style as *const () as usize,
            vw_get_style as *const () as usize,
            vw_put_style_ex as *const () as usize,
            vw_get_style_ex as *const () as usize,
            vw_put_auto_show as *const () as usize,
            vw_get_auto_show as *const () as usize,
            vw_put_window_state as *const () as usize,
            vw_get_window_state as *const () as usize,
            vw_put_bg_palette as *const () as usize,
            vw_get_bg_palette as *const () as usize,
            vw_put_visible as *const () as usize,
            vw_get_visible as *const () as usize,
            vw_put_left as *const () as usize,
            vw_get_left as *const () as usize,
            vw_put_width as *const () as usize,
            vw_get_width as *const () as usize,
            vw_put_top as *const () as usize,
            vw_get_top as *const () as usize,
            vw_put_height as *const () as usize,
            vw_get_height as *const () as usize,
            vw_put_owner as *const () as usize,
            vw_get_owner as *const () as usize,
            vw_put_message_drain as *const () as usize,
            vw_get_message_drain as *const () as usize,
            vw_get_border_color as *const () as usize,
            vw_put_border_color as *const () as usize,
            vw_get_fullscreen as *const () as usize,
            vw_put_fullscreen as *const () as usize,
            vw_set_window_foreground as *const () as usize,
            vw_notify_owner_message as *const () as usize,
            vw_set_window_position as *const () as usize,
            vw_get_window_position as *const () as usize,
            vw_get_min_ideal_image_size as *const () as usize,
            vw_get_max_ideal_image_size as *const () as usize,
            vw_get_restore_position as *const () as usize,
            vw_hide_cursor as *const () as usize,
            vw_is_cursor_hidden as *const () as usize,
        ]
    })
}

fn media_filter_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 10]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            mf_qi as *const () as usize,
            mf_add_ref as *const () as usize,
            mf_release as *const () as usize,
            mf_get_class_id as *const () as usize,
            mf_stop as *const () as usize,
            mf_pause as *const () as usize,
            mf_run as *const () as usize,
            mf_get_state as *const () as usize,
            mf_set_sync_source as *const () as usize,
            mf_get_sync_source as *const () as usize,
        ]
    })
}

fn frame_step_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 6]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            fs_qi as *const () as usize,
            fs_add_ref as *const () as usize,
            fs_release as *const () as usize,
            fs_step as *const () as usize,
            fs_can_step as *const () as usize,
            fs_cancel_step as *const () as usize,
        ]
    })
}

pub unsafe fn create_filter_graph(clsid: Guid, iid: &Guid, out: *mut *mut c_void) -> HRESULT {
    let obj = Box::into_raw(Box::new(FilterGraphObj {
        vtbl_graph: graph_vtable(),
        vtbl_control: control_vtable(),
        vtbl_seeking: seeking_vtable(),
        vtbl_position: position_vtable(),
        vtbl_event: event_vtable(),
        vtbl_basic_audio: basic_audio_vtable(),
        vtbl_basic_video: basic_video_vtable(),
        vtbl_video_window: video_window_vtable(),
        vtbl_media_filter: media_filter_vtable(),
        vtbl_frame_step: frame_step_vtable(),
        refs: AtomicU32::new(1),
        state: Mutex::new(FilterGraphState::new(clsid)),
    }));
    let hr = fg_qi_inner(&*obj, iid, out);
    fg_release_inner(obj);
    hr
}
