// Ported from Wine 11.23 dlls/qedit/ (LGPL-2.1-or-later)
//! `qedit.dll`: DirectShow Editing Services — `CLSID_SampleGrabber` (`ISampleGrabber`),
//! `CLSID_MediaDet` (`IMediaDet`), `CLSID_NullRenderer`, and `CLSID_AMTimeline` (`IAMTimeline`).

#![allow(non_upper_case_globals)]

use crate::com::{
    com_add_ref, com_call_add_ref, com_call_release, com_release, guid, qi_helper, read_guid,
    register_vtable_once, warn_qi_failed_once, write_guid, write_null_out, ComObj, Guid,
    IID_IClassFactory, IID_IPersist, IID_IUnknown,
};
use crate::misc::oleaut32::SysAllocString;
use crate::misc::quartz::abi::{
    alloc_cotask_wide, encode_fixed_wide, probe_media_file, AmMediaType, FilterInfo,
    MediaFileProbe, OwnedMediaType, CLASS_E_CLASSNOTAVAILABLE, CLASS_E_NOAGGREGATION,
    FORMAT_VideoInfo, FORMAT_WaveFormatEx, IID_IBaseFilter, IID_IMediaFilter, MEDIASUBTYPE_PCM,
    MEDIASUBTYPE_RGB24, MEDIATYPE_Audio, MEDIATYPE_Video, MAX_FILTER_NAME, PINDIR_INPUT,
    PINDIR_OUTPUT, STATE_PAUSED, STATE_RUNNING, STATE_STOPPED, VFW_E_NOT_CONNECTED,
    VFW_E_NOT_FOUND, VFW_E_WRONG_STATE,
};
use crate::misc::quartz::filters::{create_enum_pins, create_pin, create_standard_filter};
use crate::strings::from_wide;
use crate::types::*;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// CLSIDs & IIDs (qedit.idl / qedit_classes.idl)
// ---------------------------------------------------------------------------

pub const CLSID_AMTimeline: Guid = guid("78530b75-61f9-11d2-8cad-00a024580902");
pub const CLSID_MediaDet: Guid = guid("65bd0711-24d2-4ff7-9324-ed2e5d3abafa");
pub const CLSID_NullRenderer: Guid = guid("c1f400a4-3f08-11d3-9f0b-006008039e37");
pub const CLSID_SampleGrabber: Guid = guid("c1f400a0-3f08-11d3-9f0b-006008039e37");

pub const IID_ISampleGrabberCB: Guid = guid("0579154a-2b53-4994-b0d0-e773148eff85");
pub const IID_ISampleGrabber: Guid = guid("6b652fff-11fe-4fce-92ad-0266b5d7c78f");
pub const IID_IMediaDet: Guid = guid("65bd0710-24d2-4ff7-9324-ed2e5d3abafa");
pub const IID_IAMTimeline: Guid = guid("78530b74-61f9-11d2-8cad-00a024580902");
pub const IID_IAMTimelineObj: Guid = guid("78530b77-61f9-11d2-8cad-00a024580902");
pub const IID_IAMSetErrorLog: Guid = guid("963566da-be21-4eaf-88e9-35704f8f52a1");

fn format_guid_braced(g: &Guid) -> String {
    format!(
        "{{{:08X}-{:04X}-{:04X}-{:02X}{:02X}-{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}}}",
        g.d1, g.d2, g.d3, g.d4[0], g.d4[1], g.d4[2], g.d4[3], g.d4[4], g.d4[5], g.d4[6], g.d4[7]
    )
}

unsafe fn alloc_bstr(s: &str) -> *mut u16 {
    let w: Vec<u16> = s.encode_utf16().chain(std::iter::once(0)).collect();
    SysAllocString(w.as_ptr())
}

// ---------------------------------------------------------------------------
// CLSID_SampleGrabber (IBaseFilter + ISampleGrabber)
// ---------------------------------------------------------------------------

struct SampleGrabberState {
    name: String,
    state: i32,
    graph: usize,
    clock: usize,
    pins: Vec<(String, usize)>,
    one_shot: bool,
    buffer_samples: bool,
    desired_mt: Option<OwnedMediaType>,
    connected_mt: Option<OwnedMediaType>,
    buffer_data: Vec<u8>,
    callback: usize, // AddRef'd ISampleGrabberCB*
    callback_method: i32,
}

#[repr(C)]
struct SampleGrabberObj {
    vtbl_filter: *const usize,
    vtbl_grabber: *const usize,
    refs: AtomicU32,
    state: Mutex<SampleGrabberState>,
}

const SG_OFF_GRABBER: usize = std::mem::offset_of!(SampleGrabberObj, vtbl_grabber);

#[inline]
unsafe fn sg_from_off<'a>(this: usize, off: usize) -> Option<&'a SampleGrabberObj> {
    if this < off || this - off == 0 {
        None
    } else {
        Some(&*((this - off) as *const SampleGrabberObj))
    }
}

unsafe fn sg_qi_inner(obj: &SampleGrabberObj, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    let base = obj as *const SampleGrabberObj as usize;
    if iid == IID_IUnknown || iid == IID_IPersist || iid == IID_IMediaFilter || iid == IID_IBaseFilter
    {
        obj.refs.fetch_add(1, Ordering::AcqRel);
        std::ptr::write_unaligned(ppv, base as *mut c_void);
        S_OK
    } else if iid == IID_ISampleGrabber {
        obj.refs.fetch_add(1, Ordering::AcqRel);
        std::ptr::write_unaligned(ppv, (base + SG_OFF_GRABBER) as *mut c_void);
        S_OK
    } else {
        warn_qi_failed_once("SampleGrabber", &iid);
        E_NOINTERFACE
    }
}

unsafe fn sg_release_inner(base_ptr: *mut SampleGrabberObj) -> u32 {
    if base_ptr.is_null() {
        return 0;
    }
    let prev = (*base_ptr).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        let (clk, cb, pins) = {
            let mut st = (*base_ptr).state.lock().unwrap_or_else(|e| e.into_inner());
            let c = std::mem::replace(&mut st.clock, 0);
            let cb = std::mem::replace(&mut st.callback, 0);
            let p: Vec<usize> = st.pins.drain(..).map(|(_, x)| x).collect();
            (c, cb, p)
        };
        if clk != 0 {
            com_call_release(clk as *mut c_void);
        }
        if cb != 0 {
            com_call_release(cb as *mut c_void);
        }
        for p in pins {
            if p != 0 {
                crate::misc::quartz::filters::detach_pin_owner(p);
                com_call_release(p as *mut c_void);
            }
        }
        drop(Box::from_raw(base_ptr));
        0
    } else {
        prev - 1
    }
}

unsafe extern "win64" fn sgf_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    let Some(obj) = sg_from_off(this, 0) else {
        write_null_out(ppv);
        return E_INVALIDARG;
    };
    sg_qi_inner(obj, riid, ppv)
}

unsafe extern "win64" fn sgf_add_ref(this: usize) -> u32 {
    let Some(obj) = sg_from_off(this, 0) else {
        return 0;
    };
    obj.refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn sgf_release(this: usize) -> u32 {
    sg_release_inner(this as *mut SampleGrabberObj)
}

unsafe extern "win64" fn sgf_get_class_id(this: usize, p: *mut Guid) -> HRESULT {
    if p.is_null() {
        return E_POINTER;
    }
    if sg_from_off(this, 0).is_none() {
        return E_INVALIDARG;
    }
    write_guid(p, CLSID_SampleGrabber);
    S_OK
}

unsafe extern "win64" fn sgf_stop(this: usize) -> HRESULT {
    let Some(obj) = sg_from_off(this, 0) else {
        return E_INVALIDARG;
    };
    obj.state.lock().unwrap_or_else(|e| e.into_inner()).state = STATE_STOPPED;
    S_OK
}

unsafe extern "win64" fn sgf_pause(this: usize) -> HRESULT {
    let Some(obj) = sg_from_off(this, 0) else {
        return E_INVALIDARG;
    };
    obj.state.lock().unwrap_or_else(|e| e.into_inner()).state = STATE_PAUSED;
    S_OK
}

unsafe extern "win64" fn sgf_run(this: usize, _t: i64) -> HRESULT {
    let Some(obj) = sg_from_off(this, 0) else {
        return E_INVALIDARG;
    };
    obj.state.lock().unwrap_or_else(|e| e.into_inner()).state = STATE_RUNNING;
    S_OK
}

unsafe extern "win64" fn sgf_get_state(this: usize, _to: u32, p: *mut i32) -> HRESULT {
    if p.is_null() {
        return E_POINTER;
    }
    let Some(obj) = sg_from_off(this, 0) else {
        return E_INVALIDARG;
    };
    std::ptr::write_unaligned(p, obj.state.lock().unwrap_or_else(|e| e.into_inner()).state);
    S_OK
}

unsafe extern "win64" fn sgf_set_sync_source(this: usize, clk: *mut c_void) -> HRESULT {
    let Some(obj) = sg_from_off(this, 0) else {
        return E_INVALIDARG;
    };
    if !clk.is_null() {
        com_call_add_ref(clk);
    }
    let old = std::mem::replace(
        &mut obj.state.lock().unwrap_or_else(|e| e.into_inner()).clock,
        clk as usize,
    );
    if old != 0 {
        com_call_release(old as *mut c_void);
    }
    S_OK
}

unsafe extern "win64" fn sgf_get_sync_source(this: usize, pp: *mut *mut c_void) -> HRESULT {
    if pp.is_null() {
        return E_POINTER;
    }
    write_null_out(pp);
    let Some(obj) = sg_from_off(this, 0) else {
        return E_INVALIDARG;
    };
    let clk = obj.state.lock().unwrap_or_else(|e| e.into_inner()).clock;
    if clk != 0 {
        com_call_add_ref(clk as *mut c_void);
        std::ptr::write_unaligned(pp, clk as *mut c_void);
    }
    S_OK
}

unsafe extern "win64" fn sgf_enum_pins(this: usize, pp: *mut *mut c_void) -> HRESULT {
    if pp.is_null() {
        return E_POINTER;
    }
    write_null_out(pp);
    let Some(obj) = sg_from_off(this, 0) else {
        return E_INVALIDARG;
    };
    let pins: Vec<usize> = obj
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .pins
        .iter()
        .map(|(_, p)| *p)
        .collect();
    for &p in &pins {
        if p != 0 {
            com_call_add_ref(p as *mut c_void);
        }
    }
    std::ptr::write_unaligned(pp, create_enum_pins(pins));
    S_OK
}

unsafe extern "win64" fn sgf_find_pin(this: usize, id: LPCWSTR, pp: *mut *mut c_void) -> HRESULT {
    if pp.is_null() || id.is_null() {
        write_null_out(pp);
        return E_POINTER;
    }
    write_null_out(pp);
    let Some(obj) = sg_from_off(this, 0) else {
        return E_INVALIDARG;
    };
    let want = from_wide(id);
    let found = obj
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .pins
        .iter()
        .find(|(n, _)| n.eq_ignore_ascii_case(&want))
        .map(|(_, p)| *p);
    if let Some(p) = found {
        com_call_add_ref(p as *mut c_void);
        std::ptr::write_unaligned(pp, p as *mut c_void);
        S_OK
    } else {
        VFW_E_NOT_FOUND
    }
}

unsafe extern "win64" fn sgf_query_filter_info(this: usize, p_info: *mut FilterInfo) -> HRESULT {
    if p_info.is_null() {
        return E_POINTER;
    }
    let Some(obj) = sg_from_off(this, 0) else {
        return E_INVALIDARG;
    };
    let (name, graph) = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        (st.name.clone(), st.graph)
    };
    if graph != 0 {
        com_call_add_ref(graph as *mut c_void);
    }
    std::ptr::write_unaligned(
        p_info,
        FilterInfo {
            ach_name: encode_fixed_wide::<MAX_FILTER_NAME>(&name),
            p_graph: graph as *mut c_void,
        },
    );
    S_OK
}

unsafe extern "win64" fn sgf_join_filter_graph(
    this: usize,
    p_graph: *mut c_void,
    p_name: LPCWSTR,
) -> HRESULT {
    let Some(obj) = sg_from_off(this, 0) else {
        return E_INVALIDARG;
    };
    let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    st.graph = p_graph as usize;
    if !p_name.is_null() {
        st.name = from_wide(p_name);
    }
    S_OK
}

unsafe extern "win64" fn sgf_query_vendor_info(this: usize, p: *mut *mut u16) -> HRESULT {
    if p.is_null() {
        return E_POINTER;
    }
    write_null_out(p);
    if sg_from_off(this, 0).is_none() {
        return E_INVALIDARG;
    }
    let s = alloc_cotask_wide("Microsoft Corporation");
    if s.is_null() {
        return E_OUTOFMEMORY;
    }
    std::ptr::write_unaligned(p, s);
    S_OK
}

// ISampleGrabber methods
unsafe extern "win64" fn sg_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    let Some(obj) = sg_from_off(this, SG_OFF_GRABBER) else {
        write_null_out(ppv);
        return E_INVALIDARG;
    };
    sg_qi_inner(obj, riid, ppv)
}

unsafe extern "win64" fn sg_add_ref(this: usize) -> u32 {
    let Some(obj) = sg_from_off(this, SG_OFF_GRABBER) else {
        return 0;
    };
    obj.refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn sg_release(this: usize) -> u32 {
    if this < SG_OFF_GRABBER {
        return 0;
    }
    sg_release_inner((this - SG_OFF_GRABBER) as *mut SampleGrabberObj)
}

unsafe extern "win64" fn sg_set_one_shot(this: usize, one_shot: BOOL) -> HRESULT {
    let Some(obj) = sg_from_off(this, SG_OFF_GRABBER) else {
        return E_INVALIDARG;
    };
    obj.state.lock().unwrap_or_else(|e| e.into_inner()).one_shot = one_shot != 0;
    S_OK
}

unsafe extern "win64" fn sg_set_media_type(this: usize, p_type: *const AmMediaType) -> HRESULT {
    let Some(obj) = sg_from_off(this, SG_OFF_GRABBER) else {
        return E_INVALIDARG;
    };
    let mt = OwnedMediaType::read_from(p_type);
    obj.state.lock().unwrap_or_else(|e| e.into_inner()).desired_mt = mt;
    S_OK
}

unsafe extern "win64" fn sg_get_connected_media_type(
    this: usize,
    p_type: *mut AmMediaType,
) -> HRESULT {
    if p_type.is_null() {
        return E_POINTER;
    }
    let Some(obj) = sg_from_off(this, SG_OFF_GRABBER) else {
        return E_INVALIDARG;
    };
    let mt = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        st.connected_mt.clone().or_else(|| st.desired_mt.clone())
    };
    match mt {
        Some(m) => m.write_to(p_type),
        None => VFW_E_NOT_CONNECTED,
    }
}

unsafe extern "win64" fn sg_set_buffer_samples(this: usize, buffer_them: BOOL) -> HRESULT {
    let Some(obj) = sg_from_off(this, SG_OFF_GRABBER) else {
        return E_INVALIDARG;
    };
    obj.state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .buffer_samples = buffer_them != 0;
    S_OK
}

unsafe extern "win64" fn sg_get_current_buffer(
    this: usize,
    p_buffer_size: *mut i32,
    p_buffer: *mut i32,
) -> HRESULT {
    if p_buffer_size.is_null() {
        return E_POINTER;
    }
    let Some(obj) = sg_from_off(this, SG_OFF_GRABBER) else {
        return E_INVALIDARG;
    };
    let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    if !st.buffer_samples {
        return E_INVALIDARG;
    }
    if st.buffer_data.is_empty() {
        return VFW_E_WRONG_STATE;
    }
    if p_buffer.is_null() {
        std::ptr::write_unaligned(p_buffer_size, st.buffer_data.len() as i32);
        return S_OK;
    }
    let avail = std::ptr::read_unaligned(p_buffer_size).max(0) as usize;
    let copy_len = st.buffer_data.len().min(avail);
    if copy_len > 0 {
        std::ptr::copy_nonoverlapping(st.buffer_data.as_ptr(), p_buffer as *mut u8, copy_len);
    }
    std::ptr::write_unaligned(p_buffer_size, copy_len as i32);
    S_OK
}

unsafe extern "win64" fn sg_get_current_sample(
    this: usize,
    pp_sample: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_sample);
    if sg_from_off(this, SG_OFF_GRABBER).is_none() {
        return E_INVALIDARG;
    }
    E_NOTIMPL
}

unsafe extern "win64" fn sg_set_callback(
    this: usize,
    p_callback: *mut c_void,
    which_method: i32,
) -> HRESULT {
    let Some(obj) = sg_from_off(this, SG_OFF_GRABBER) else {
        return E_INVALIDARG;
    };
    if which_method != 0 && which_method != 1 {
        return E_INVALIDARG;
    }
    if !p_callback.is_null() {
        com_call_add_ref(p_callback);
    }
    let old = {
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        st.callback_method = which_method;
        std::mem::replace(&mut st.callback, p_callback as usize)
    };
    if old != 0 {
        com_call_release(old as *mut c_void);
    }
    S_OK
}

fn sg_filter_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 15]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            sgf_qi as *const () as usize,
            sgf_add_ref as *const () as usize,
            sgf_release as *const () as usize,
            sgf_get_class_id as *const () as usize,
            sgf_stop as *const () as usize,
            sgf_pause as *const () as usize,
            sgf_run as *const () as usize,
            sgf_get_state as *const () as usize,
            sgf_set_sync_source as *const () as usize,
            sgf_get_sync_source as *const () as usize,
            sgf_enum_pins as *const () as usize,
            sgf_find_pin as *const () as usize,
            sgf_query_filter_info as *const () as usize,
            sgf_join_filter_graph as *const () as usize,
            sgf_query_vendor_info as *const () as usize,
        ]
    })
}

fn sg_grabber_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 10]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            sg_qi as *const () as usize,
            sg_add_ref as *const () as usize,
            sg_release as *const () as usize,
            sg_set_one_shot as *const () as usize,
            sg_set_media_type as *const () as usize,
            sg_get_connected_media_type as *const () as usize,
            sg_set_buffer_samples as *const () as usize,
            sg_get_current_buffer as *const () as usize,
            sg_get_current_sample as *const () as usize,
            sg_set_callback as *const () as usize,
        ]
    })
}

unsafe fn create_sample_grabber(iid: &Guid, out: *mut *mut c_void) -> HRESULT {
    let obj = Box::into_raw(Box::new(SampleGrabberObj {
        vtbl_filter: sg_filter_vtable(),
        vtbl_grabber: sg_grabber_vtable(),
        refs: AtomicU32::new(1),
        state: Mutex::new(SampleGrabberState {
            name: String::from("SampleGrabber"),
            state: STATE_STOPPED,
            graph: 0,
            clock: 0,
            pins: Vec::new(),
            one_shot: false,
            buffer_samples: false,
            desired_mt: None,
            connected_mt: None,
            buffer_data: Vec::new(),
            callback: 0,
            callback_method: 0,
        }),
    }));
    {
        let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
        let pin_in = create_pin(obj as usize, "In", PINDIR_INPUT, Vec::new()) as usize;
        let pin_out = create_pin(obj as usize, "Out", PINDIR_OUTPUT, Vec::new()) as usize;
        st.pins.push((String::from("In"), pin_in));
        st.pins.push((String::from("Out"), pin_out));
    }
    let hr = sg_qi_inner(&*obj, iid, out);
    sg_release_inner(obj);
    hr
}

// ---------------------------------------------------------------------------
// CLSID_MediaDet (IMediaDet)
// ---------------------------------------------------------------------------

struct MediaDetStream {
    major_type: Guid,
    media_type: OwnedMediaType,
    duration_sec: f64,
    frame_rate: f64,
}

struct MediaDetState {
    filename: Option<String>,
    filter: usize, // AddRef'd IUnknown*
    streams: Vec<MediaDetStream>,
    current_stream: i32,
    bitmap_grab_mode: bool,
    grabber: usize, // AddRef'd ISampleGrabber*
}

struct MediaDetInner {
    state: Mutex<MediaDetState>,
}

impl Drop for MediaDetInner {
    fn drop(&mut self) {
        let (flt, grb) = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            (
                std::mem::replace(&mut st.filter, 0),
                std::mem::replace(&mut st.grabber, 0),
            )
        };
        unsafe {
            if flt != 0 {
                com_call_release(flt as *mut c_void);
            }
            if grb != 0 {
                com_call_release(grb as *mut c_void);
            }
        }
    }
}

fn build_streams_from_probe(probe: &MediaFileProbe) -> Vec<MediaDetStream> {
    let mut streams = Vec::new();
    let dur = probe.duration_100ns as f64 / 10_000_000.0;
    if probe.has_video {
        let fps = if probe.microsec_per_frame > 0 {
            1_000_000.0 / probe.microsec_per_frame as f64
        } else {
            30.0
        };
        let mut vih = vec![0u8; 88]; // VIDEOINFOHEADER = 48 bytes + 40-byte BITMAPINFOHEADER
        let avg_100ns = if probe.microsec_per_frame > 0 {
            (probe.microsec_per_frame as i64) * 10
        } else {
            333_333
        };
        vih[40..48].copy_from_slice(&avg_100ns.to_le_bytes());
        if probe.video_bmi.len() >= 40 {
            vih[48..88].copy_from_slice(&probe.video_bmi[..40]);
        } else {
            vih[48..52].copy_from_slice(&40u32.to_le_bytes());
            vih[52..56].copy_from_slice(&probe.width.to_le_bytes());
            vih[56..60].copy_from_slice(&probe.height.to_le_bytes());
            vih[60..62].copy_from_slice(&1u16.to_le_bytes());
            vih[62..64].copy_from_slice(&24u16.to_le_bytes());
        }
        streams.push(MediaDetStream {
            major_type: MEDIATYPE_Video,
            media_type: OwnedMediaType {
                majortype: MEDIATYPE_Video,
                subtype: MEDIASUBTYPE_RGB24,
                b_fixed_size_samples: TRUE,
                b_temporal_compression: FALSE,
                l_sample_size: (probe.width.max(0) as u32)
                    .saturating_mul(probe.height.max(0) as u32)
                    .saturating_mul(3),
                formattype: FORMAT_VideoInfo,
                format: vih,
            },
            duration_sec: dur,
            frame_rate: fps,
        });
    }
    if probe.has_audio {
        streams.push(MediaDetStream {
            major_type: MEDIATYPE_Audio,
            media_type: OwnedMediaType {
                majortype: MEDIATYPE_Audio,
                subtype: MEDIASUBTYPE_PCM,
                b_fixed_size_samples: TRUE,
                b_temporal_compression: FALSE,
                l_sample_size: probe.audio_block_align.max(1) as u32,
                formattype: FORMAT_WaveFormatEx,
                format: probe.wave_fmt.clone(),
            },
            duration_sec: dur,
            frame_rate: 0.0,
        });
    }
    streams
}

unsafe extern "win64" fn md_qi(
    this: *mut ComObj<MediaDetInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IMediaDet])
}

unsafe extern "win64" fn md_get_filter(
    this: *mut ComObj<MediaDetInner>,
    p_val: *mut *mut c_void,
) -> HRESULT {
    if p_val.is_null() {
        return E_POINTER;
    }
    write_null_out(p_val);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let flt = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).filter;
    if flt != 0 {
        com_call_add_ref(flt as *mut c_void);
        std::ptr::write_unaligned(p_val, flt as *mut c_void);
    }
    S_OK
}

unsafe extern "win64" fn md_put_filter(
    this: *mut ComObj<MediaDetInner>,
    new_val: *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if !new_val.is_null() {
        com_call_add_ref(new_val);
    }
    let old = {
        let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::replace(&mut st.filter, new_val as usize)
    };
    if old != 0 {
        com_call_release(old as *mut c_void);
    }
    S_OK
}

unsafe extern "win64" fn md_get_output_streams(
    this: *mut ComObj<MediaDetInner>,
    p_val: *mut i32,
) -> HRESULT {
    if p_val.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(p_val, st.streams.len() as i32);
    S_OK
}

unsafe extern "win64" fn md_get_current_stream(
    this: *mut ComObj<MediaDetInner>,
    p_val: *mut i32,
) -> HRESULT {
    if p_val.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let cur = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .current_stream;
    std::ptr::write_unaligned(p_val, cur);
    S_OK
}

unsafe extern "win64" fn md_put_current_stream(
    this: *mut ComObj<MediaDetInner>,
    new_val: i32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if new_val < 0 || (!st.streams.is_empty() && (new_val as usize) >= st.streams.len()) {
        return E_INVALIDARG;
    }
    st.current_stream = new_val;
    S_OK
}

unsafe extern "win64" fn md_get_stream_type(
    this: *mut ComObj<MediaDetInner>,
    p_val: *mut Guid,
) -> HRESULT {
    if p_val.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    let Some(s) = st.streams.get(st.current_stream.max(0) as usize) else {
        return E_INVALIDARG;
    };
    write_guid(p_val, s.major_type);
    S_OK
}

unsafe extern "win64" fn md_get_stream_type_b(
    this: *mut ComObj<MediaDetInner>,
    p_val: *mut *mut u16,
) -> HRESULT {
    if p_val.is_null() {
        return E_POINTER;
    }
    write_null_out(p_val);
    let mut g = Guid::ZERO;
    let hr = md_get_stream_type(this, &mut g);
    if hr < 0 {
        return hr;
    }
    let bstr = alloc_bstr(&format_guid_braced(&g));
    if bstr.is_null() {
        return E_OUTOFMEMORY;
    }
    std::ptr::write_unaligned(p_val, bstr);
    S_OK
}

unsafe extern "win64" fn md_get_stream_length(
    this: *mut ComObj<MediaDetInner>,
    p_val: *mut f64,
) -> HRESULT {
    if p_val.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    let Some(s) = st.streams.get(st.current_stream.max(0) as usize) else {
        return E_INVALIDARG;
    };
    std::ptr::write_unaligned(p_val, s.duration_sec);
    S_OK
}

unsafe extern "win64" fn md_get_filename(
    this: *mut ComObj<MediaDetInner>,
    p_val: *mut *mut u16,
) -> HRESULT {
    if p_val.is_null() {
        return E_POINTER;
    }
    write_null_out(p_val);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let fname = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .filename
        .clone();
    if let Some(name) = fname {
        let bstr = alloc_bstr(&name);
        if bstr.is_null() {
            return E_OUTOFMEMORY;
        }
        std::ptr::write_unaligned(p_val, bstr);
    }
    S_OK
}

unsafe extern "win64" fn md_put_filename(
    this: *mut ComObj<MediaDetInner>,
    new_val: LPCWSTR,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if new_val.is_null() {
        return E_POINTER;
    }
    let win_path = from_wide(new_val);
    let Some(host_path) = crate::path::to_host(&win_path) else {
        return VFW_E_NOT_FOUND;
    };
    if !host_path.is_file() {
        return VFW_E_NOT_FOUND;
    }
    let probe = probe_media_file(&host_path).unwrap_or_default();
    let streams = build_streams_from_probe(&probe);
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    st.filename = Some(win_path);
    st.streams = streams;
    st.current_stream = 0;
    S_OK
}

unsafe extern "win64" fn md_get_bitmap_bits_impl(
    this: *mut ComObj<MediaDetInner>,
    _stream_time: f64,
    p_buf_size: *mut i32,
    p_buffer: *mut u8,
    width: i32,
    height: i32,
) -> HRESULT {
    if p_buf_size.is_null() {
        return E_POINTER;
    }
    if this.is_null() || width <= 0 || height <= 0 {
        return E_INVALIDARG;
    }
    let stride = (((width as usize) * 24 + 31) / 32) * 4;
    let img_sz = stride.saturating_mul(height as usize);
    let total = 40 + img_sz;
    std::ptr::write_unaligned(p_buf_size, total as i32);
    if p_buffer.is_null() {
        return S_OK;
    }
    let mut hdr = [0u8; 40];
    hdr[0..4].copy_from_slice(&40u32.to_le_bytes());
    hdr[4..8].copy_from_slice(&width.to_le_bytes());
    hdr[8..12].copy_from_slice(&height.to_le_bytes());
    hdr[12..14].copy_from_slice(&1u16.to_le_bytes());
    hdr[14..16].copy_from_slice(&24u16.to_le_bytes());
    hdr[20..24].copy_from_slice(&(img_sz as u32).to_le_bytes());
    std::ptr::copy_nonoverlapping(hdr.as_ptr(), p_buffer, 40);
    std::ptr::write_bytes(p_buffer.add(40), 0, img_sz);
    S_OK
}
crate::win64_bridge!(
    fn md_get_bitmap_bits_impl(
        *mut ComObj<MediaDetInner>,
        f64,
        *mut i32,
        *mut u8,
        i32,
        i32
    ) -> HRESULT
);

unsafe extern "win64" fn md_write_bitmap_bits_impl(
    this: *mut ComObj<MediaDetInner>,
    stream_time: f64,
    width: i32,
    height: i32,
    filename: LPCWSTR,
) -> HRESULT {
    if this.is_null() || filename.is_null() || width <= 0 || height <= 0 {
        return E_INVALIDARG;
    }
    let mut size = 0i32;
    let hr = md_get_bitmap_bits_impl(
        this,
        stream_time,
        &mut size,
        std::ptr::null_mut(),
        width,
        height,
    );
    if hr < 0 || size <= 0 {
        return E_FAIL;
    }
    let mut dib = vec![0u8; size as usize];
    let hr2 = md_get_bitmap_bits_impl(
        this,
        stream_time,
        &mut size,
        dib.as_mut_ptr(),
        width,
        height,
    );
    if hr2 < 0 {
        return hr2;
    }
    let Some(host_path) = crate::path::to_host(&from_wide(filename)) else {
        return E_FAIL;
    };
    if crate::path::is_protected_host_write(&host_path) {
        return E_FAIL;
    }
    // Prepend 14-byte BITMAPFILEHEADER
    let file_size = (14 + dib.len()) as u32;
    let mut bmp = Vec::with_capacity(file_size as usize);
    bmp.extend_from_slice(b"BM");
    bmp.extend_from_slice(&file_size.to_le_bytes());
    bmp.extend_from_slice(&0u32.to_le_bytes());
    bmp.extend_from_slice(&54u32.to_le_bytes());
    bmp.extend_from_slice(&dib);
    if std::fs::write(&host_path, bmp).is_ok() { S_OK } else { E_FAIL }
}
crate::win64_bridge!(
    fn md_write_bitmap_bits_impl(*mut ComObj<MediaDetInner>, f64, i32, i32, LPCWSTR) -> HRESULT
);

unsafe extern "win64" fn md_get_stream_media_type(
    this: *mut ComObj<MediaDetInner>,
    p_val: *mut AmMediaType,
) -> HRESULT {
    if p_val.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mt = {
        let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        st.streams
            .get(st.current_stream.max(0) as usize)
            .map(|s| s.media_type.clone())
    };
    match mt {
        Some(m) => m.write_to(p_val),
        None => E_INVALIDARG,
    }
}

unsafe extern "win64" fn md_get_sample_grabber(
    this: *mut ComObj<MediaDetInner>,
    pp_val: *mut *mut c_void,
) -> HRESULT {
    if pp_val.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_val);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let existing = {
        let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        if !st.bitmap_grab_mode {
            return E_INVALIDARG;
        }
        st.grabber
    };
    if existing != 0 {
        com_call_add_ref(existing as *mut c_void);
        std::ptr::write_unaligned(pp_val, existing as *mut c_void);
        return S_OK;
    }
    let mut grb: *mut c_void = std::ptr::null_mut();
    let hr = create_sample_grabber(&IID_ISampleGrabber, &mut grb);
    if hr < 0 {
        return hr;
    }
    com_call_add_ref(grb);
    let old = {
        let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::replace(&mut st.grabber, grb as usize)
    };
    if old != 0 {
        com_call_release(old as *mut c_void);
    }
    std::ptr::write_unaligned(pp_val, grb);
    S_OK
}

unsafe extern "win64" fn md_get_frame_rate(
    this: *mut ComObj<MediaDetInner>,
    p_val: *mut f64,
) -> HRESULT {
    if p_val.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    let Some(s) = st.streams.get(st.current_stream.max(0) as usize) else {
        return E_INVALIDARG;
    };
    if s.major_type != MEDIATYPE_Video {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(p_val, s.frame_rate);
    S_OK
}

unsafe extern "win64" fn md_enter_bitmap_grab_mode_impl(
    this: *mut ComObj<MediaDetInner>,
    _seek_time: f64,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .bitmap_grab_mode = true;
    S_OK
}
crate::win64_bridge!(fn md_enter_bitmap_grab_mode_impl(*mut ComObj<MediaDetInner>, f64) -> HRESULT);

fn media_det_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 19]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            md_qi as *const () as usize,
            com_add_ref::<MediaDetInner> as *const () as usize,
            com_release::<MediaDetInner> as *const () as usize,
            md_get_filter as *const () as usize,
            md_put_filter as *const () as usize,
            md_get_output_streams as *const () as usize,
            md_get_current_stream as *const () as usize,
            md_put_current_stream as *const () as usize,
            md_get_stream_type as *const () as usize,
            md_get_stream_type_b as *const () as usize,
            md_get_stream_length as *const () as usize,
            md_get_filename as *const () as usize,
            md_put_filename as *const () as usize,
            crate::bridge_entry!(md_get_bitmap_bits_impl) as usize,
            crate::bridge_entry!(md_write_bitmap_bits_impl) as usize,
            md_get_stream_media_type as *const () as usize,
            md_get_sample_grabber as *const () as usize,
            md_get_frame_rate as *const () as usize,
            crate::bridge_entry!(md_enter_bitmap_grab_mode_impl) as usize,
        ]
    })
}

unsafe fn create_media_det(iid: &Guid, out: *mut *mut c_void) -> HRESULT {
    let obj = ComObj::new(
        media_det_vtable(),
        MediaDetInner {
            state: Mutex::new(MediaDetState {
                filename: None,
                filter: 0,
                streams: Vec::new(),
                current_stream: 0,
                bitmap_grab_mode: false,
                grabber: 0,
            }),
        },
    );
    let hr = md_qi(obj, iid, out);
    ComObj::release(obj);
    hr
}

// ---------------------------------------------------------------------------
// CLSID_AMTimeline (IAMTimeline) & IAMTimelineObj
// ---------------------------------------------------------------------------

struct TimelineObjState {
    major_type: i32,
    start: i64,
    stop: i64,
    user_id: i32,
    user_name: String,
    muted: bool,
    locked: bool,
}

struct TimelineObjInner {
    state: Mutex<TimelineObjState>,
}

unsafe extern "win64" fn to_qi(
    this: *mut ComObj<TimelineObjInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IAMTimelineObj])
}

unsafe extern "win64" fn to_get_start_stop(
    this: *mut ComObj<TimelineObjInner>,
    p_start: *mut i64,
    p_stop: *mut i64,
) -> HRESULT {
    if p_start.is_null() || p_stop.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(p_start, st.start);
    std::ptr::write_unaligned(p_stop, st.stop);
    S_OK
}

unsafe extern "win64" fn to_get_start_stop2(
    this: *mut ComObj<TimelineObjInner>,
    p_start: *mut f64,
    p_stop: *mut f64,
) -> HRESULT {
    if p_start.is_null() || p_stop.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(p_start, st.start as f64 / 10_000_000.0);
    std::ptr::write_unaligned(p_stop, st.stop as f64 / 10_000_000.0);
    S_OK
}

unsafe extern "win64" fn to_set_start_stop(
    this: *mut ComObj<TimelineObjInner>,
    start: i64,
    stop: i64,
) -> HRESULT {
    if this.is_null() || start < 0 || stop < start {
        return E_INVALIDARG;
    }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    st.start = start;
    st.stop = stop;
    S_OK
}

unsafe extern "win64" fn to_set_start_stop2_impl(
    this: *mut ComObj<TimelineObjInner>,
    start: f64,
    stop: f64,
) -> HRESULT {
    if this.is_null() || !start.is_finite() || !stop.is_finite() || start < 0.0 || stop < start {
        return E_INVALIDARG;
    }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    st.start = (start * 10_000_000.0) as i64;
    st.stop = (stop * 10_000_000.0) as i64;
    S_OK
}
crate::win64_bridge!(
    fn to_set_start_stop2_impl(*mut ComObj<TimelineObjInner>, f64, f64) -> HRESULT
);

unsafe extern "win64" fn to_get_timeline_type(
    this: *mut ComObj<TimelineObjInner>,
    p_type: *mut i32,
) -> HRESULT {
    if p_type.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(
        p_type,
        ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).major_type,
    );
    S_OK
}

unsafe extern "win64" fn to_set_timeline_type(
    this: *mut ComObj<TimelineObjInner>,
    t: i32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).major_type = t;
    S_OK
}

unsafe extern "win64" fn to_get_user_id(
    this: *mut ComObj<TimelineObjInner>,
    p: *mut i32,
) -> HRESULT {
    if p.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(
        p,
        ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).user_id,
    );
    S_OK
}

unsafe extern "win64" fn to_set_user_id(this: *mut ComObj<TimelineObjInner>, v: i32) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).user_id = v;
    S_OK
}

unsafe extern "win64" fn to_get_user_name(
    this: *mut ComObj<TimelineObjInner>,
    p: *mut *mut u16,
) -> HRESULT {
    if p.is_null() {
        return E_POINTER;
    }
    write_null_out(p);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let name = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .user_name
        .clone();
    std::ptr::write_unaligned(p, alloc_bstr(&name));
    S_OK
}

unsafe extern "win64" fn to_set_user_name(
    this: *mut ComObj<TimelineObjInner>,
    name: LPCWSTR,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let s = if name.is_null() { String::new() } else { from_wide(name) };
    ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).user_name = s;
    S_OK
}

unsafe extern "win64" fn to_get_muted(this: *mut ComObj<TimelineObjInner>, p: *mut BOOL) -> HRESULT {
    if p.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let m = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).muted;
    std::ptr::write_unaligned(p, if m { TRUE } else { FALSE });
    S_OK
}

unsafe extern "win64" fn to_set_muted(this: *mut ComObj<TimelineObjInner>, m: BOOL) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).muted = m != 0;
    S_OK
}

unsafe extern "win64" fn to_get_locked(
    this: *mut ComObj<TimelineObjInner>,
    p: *mut BOOL,
) -> HRESULT {
    if p.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let l = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).locked;
    std::ptr::write_unaligned(p, if l { TRUE } else { FALSE });
    S_OK
}

unsafe extern "win64" fn to_set_locked(this: *mut ComObj<TimelineObjInner>, l: BOOL) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).locked = l != 0;
    S_OK
}

unsafe extern "win64" fn to_set_dirty_range2_impl(
    _this: *mut ComObj<TimelineObjInner>,
    _start: f64,
    _stop: f64,
) -> HRESULT {
    E_NOTIMPL
}
crate::win64_bridge!(
    fn to_set_dirty_range2_impl(*mut ComObj<TimelineObjInner>, f64, f64) -> HRESULT
);

unsafe extern "win64" fn to_notimpl(_this: *mut ComObj<TimelineObjInner>) -> HRESULT {
    E_NOTIMPL
}

fn timeline_obj_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 41]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        let ni = to_notimpl as *const () as usize;
        [
            to_qi as *const () as usize,
            com_add_ref::<TimelineObjInner> as *const () as usize,
            com_release::<TimelineObjInner> as *const () as usize,
            to_get_start_stop as *const () as usize,
            to_get_start_stop2 as *const () as usize,
            ni,
            ni,
            to_set_start_stop as *const () as usize,
            crate::bridge_entry!(to_set_start_stop2_impl) as usize,
            ni,
            ni,
            ni,
            ni,
            ni,
            ni,
            ni,
            ni,
            ni,
            to_get_timeline_type as *const () as usize,
            to_set_timeline_type as *const () as usize,
            to_get_user_id as *const () as usize,
            to_set_user_id as *const () as usize,
            ni,
            to_get_user_name as *const () as usize,
            to_set_user_name as *const () as usize,
            ni,
            ni,
            to_get_muted as *const () as usize,
            to_set_muted as *const () as usize,
            to_get_locked as *const () as usize,
            to_set_locked as *const () as usize,
            ni,
            ni,
            ni,
            crate::bridge_entry!(to_set_dirty_range2_impl) as usize,
            ni,
            ni,
            ni,
            ni,
            ni,
            ni,
        ]
    })
}

struct TimelineState {
    groups: Vec<usize>, // AddRef'd IAMTimelineObj*
    insert_mode: i32,
    transitions_enabled: bool,
    effects_enabled: bool,
    default_fps: f64,
    default_transition: Guid,
    default_effect: Guid,
}

struct TimelineInner {
    state: Mutex<TimelineState>,
}

impl Drop for TimelineInner {
    fn drop(&mut self) {
        let groups: Vec<usize> = self
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .groups
            .drain(..)
            .collect();
        for g in groups {
            if g != 0 {
                unsafe { com_call_release(g as *mut c_void) };
            }
        }
    }
}

unsafe extern "win64" fn tl_qi(
    this: *mut ComObj<TimelineInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IAMTimeline])
}

unsafe extern "win64" fn tl_create_empty_node(
    this: *mut ComObj<TimelineInner>,
    pp_obj: *mut *mut c_void,
    major_type: i32,
) -> HRESULT {
    if pp_obj.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_obj);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let obj = ComObj::new(
        timeline_obj_vtable(),
        TimelineObjInner {
            state: Mutex::new(TimelineObjState {
                major_type,
                start: 0,
                stop: 0,
                user_id: 0,
                user_name: String::new(),
                muted: false,
                locked: false,
            }),
        },
    );
    std::ptr::write_unaligned(pp_obj, obj as *mut c_void);
    S_OK
}

unsafe extern "win64" fn tl_add_group(
    this: *mut ComObj<TimelineInner>,
    group: *mut c_void,
) -> HRESULT {
    if this.is_null() || group.is_null() {
        return E_INVALIDARG;
    }
    com_call_add_ref(group);
    ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .groups
        .push(group as usize);
    S_OK
}

unsafe extern "win64" fn tl_rem_group(
    this: *mut ComObj<TimelineInner>,
    group: *mut c_void,
) -> HRESULT {
    if this.is_null() || group.is_null() {
        return E_INVALIDARG;
    }
    let removed = {
        let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(i) = st.groups.iter().position(|&g| g == group as usize) {
            Some(st.groups.remove(i))
        } else {
            None
        }
    };
    if let Some(g) = removed {
        com_call_release(g as *mut c_void);
    }
    S_OK
}

unsafe extern "win64" fn tl_get_group(
    this: *mut ComObj<TimelineInner>,
    pp_group: *mut *mut c_void,
    index: i32,
) -> HRESULT {
    if pp_group.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_group);
    if this.is_null() || index < 0 {
        return E_INVALIDARG;
    }
    let found = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .groups
        .get(index as usize)
        .copied();
    let Some(g) = found else {
        return E_INVALIDARG;
    };
    com_call_add_ref(g as *mut c_void);
    std::ptr::write_unaligned(pp_group, g as *mut c_void);
    S_OK
}

unsafe extern "win64" fn tl_get_group_count(
    this: *mut ComObj<TimelineInner>,
    p_count: *mut i32,
) -> HRESULT {
    if p_count.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let n = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .groups
        .len() as i32;
    std::ptr::write_unaligned(p_count, n);
    S_OK
}

unsafe extern "win64" fn tl_clear_all_groups(this: *mut ComObj<TimelineInner>) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let drained: Vec<usize> = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .groups
        .drain(..)
        .collect();
    for g in drained {
        if g != 0 {
            com_call_release(g as *mut c_void);
        }
    }
    S_OK
}

unsafe extern "win64" fn tl_get_insert_mode(
    this: *mut ComObj<TimelineInner>,
    p: *mut i32,
) -> HRESULT {
    if p.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(
        p,
        ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).insert_mode,
    );
    S_OK
}

unsafe extern "win64" fn tl_set_insert_mode(this: *mut ComObj<TimelineInner>, m: i32) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).insert_mode = m;
    S_OK
}

unsafe extern "win64" fn tl_enable_transitions(
    this: *mut ComObj<TimelineInner>,
    e: BOOL,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|x| x.into_inner())
        .transitions_enabled = e != 0;
    S_OK
}

unsafe extern "win64" fn tl_transitions_enabled(
    this: *mut ComObj<TimelineInner>,
    p: *mut BOOL,
) -> HRESULT {
    if p.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let v = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|x| x.into_inner())
        .transitions_enabled;
    std::ptr::write_unaligned(p, if v { TRUE } else { FALSE });
    S_OK
}

unsafe extern "win64" fn tl_enable_effects(this: *mut ComObj<TimelineInner>, e: BOOL) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|x| x.into_inner())
        .effects_enabled = e != 0;
    S_OK
}

unsafe extern "win64" fn tl_effects_enabled(
    this: *mut ComObj<TimelineInner>,
    p: *mut BOOL,
) -> HRESULT {
    if p.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let v = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|x| x.into_inner())
        .effects_enabled;
    std::ptr::write_unaligned(p, if v { TRUE } else { FALSE });
    S_OK
}

unsafe extern "win64" fn tl_get_duration(this: *mut ComObj<TimelineInner>, p: *mut i64) -> HRESULT {
    if p.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(p, 0);
    S_OK
}

unsafe extern "win64" fn tl_get_duration2(
    this: *mut ComObj<TimelineInner>,
    p: *mut f64,
) -> HRESULT {
    if p.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(p, 0.0);
    S_OK
}

unsafe extern "win64" fn tl_set_default_fps_impl(
    this: *mut ComObj<TimelineInner>,
    fps: f64,
) -> HRESULT {
    if this.is_null() || !fps.is_finite() || fps <= 0.0 {
        return E_INVALIDARG;
    }
    ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).default_fps = fps;
    S_OK
}
crate::win64_bridge!(fn tl_set_default_fps_impl(*mut ComObj<TimelineInner>, f64) -> HRESULT);

unsafe extern "win64" fn tl_get_default_fps(
    this: *mut ComObj<TimelineInner>,
    p: *mut f64,
) -> HRESULT {
    if p.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let fps = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .default_fps;
    std::ptr::write_unaligned(p, fps);
    S_OK
}

unsafe extern "win64" fn tl_set_default_transition(
    this: *mut ComObj<TimelineInner>,
    g: *const Guid,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let Some(guid) = read_guid(g) else {
        return E_POINTER;
    };
    ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .default_transition = guid;
    S_OK
}

unsafe extern "win64" fn tl_get_default_transition(
    this: *mut ComObj<TimelineInner>,
    g: *mut Guid,
) -> HRESULT {
    if g.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    write_guid(
        g,
        ComObj::inner(this)
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .default_transition,
    );
    S_OK
}

unsafe extern "win64" fn tl_set_default_effect(
    this: *mut ComObj<TimelineInner>,
    g: *const Guid,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let Some(guid) = read_guid(g) else {
        return E_POINTER;
    };
    ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .default_effect = guid;
    S_OK
}

unsafe extern "win64" fn tl_get_default_effect(
    this: *mut ComObj<TimelineInner>,
    g: *mut Guid,
) -> HRESULT {
    if g.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    write_guid(
        g,
        ComObj::inner(this)
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .default_effect,
    );
    S_OK
}

unsafe extern "win64" fn tl_notimpl(_this: *mut ComObj<TimelineInner>) -> HRESULT {
    E_NOTIMPL
}

fn timeline_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 32]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        let ni = tl_notimpl as *const () as usize;
        [
            tl_qi as *const () as usize,
            com_add_ref::<TimelineInner> as *const () as usize,
            com_release::<TimelineInner> as *const () as usize,
            tl_create_empty_node as *const () as usize,
            tl_add_group as *const () as usize,
            tl_rem_group as *const () as usize,
            tl_get_group as *const () as usize,
            tl_get_group_count as *const () as usize,
            tl_clear_all_groups as *const () as usize,
            tl_get_insert_mode as *const () as usize,
            tl_set_insert_mode as *const () as usize,
            tl_enable_transitions as *const () as usize,
            tl_transitions_enabled as *const () as usize,
            tl_enable_effects as *const () as usize,
            tl_effects_enabled as *const () as usize,
            ni, // SetInterestRange
            tl_get_duration as *const () as usize,
            tl_get_duration2 as *const () as usize,
            crate::bridge_entry!(tl_set_default_fps_impl) as usize,
            tl_get_default_fps as *const () as usize,
            ni, // IsDirty
            ni, // GetDirtyRange
            ni, // GetCountOfType
            ni, // ValidateSourceNames
            tl_set_default_transition as *const () as usize,
            tl_get_default_transition as *const () as usize,
            tl_set_default_effect as *const () as usize,
            tl_get_default_effect as *const () as usize,
            ni,
            ni,
            ni,
            ni,
        ]
    })
}

unsafe fn create_timeline(iid: &Guid, out: *mut *mut c_void) -> HRESULT {
    let obj = ComObj::new(
        timeline_vtable(),
        TimelineInner {
            state: Mutex::new(TimelineState {
                groups: Vec::new(),
                insert_mode: 1,
                transitions_enabled: true,
                effects_enabled: true,
                default_fps: 15.0,
                default_transition: Guid::ZERO,
                default_effect: Guid::ZERO,
            }),
        },
    );
    let hr = tl_qi(obj, iid, out);
    ComObj::release(obj);
    hr
}

// ---------------------------------------------------------------------------
// Class Registry, IClassFactory & DLL Exports
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
enum QeditClass {
    SampleGrabber,
    MediaDet,
    NullRenderer,
    AMTimeline,
}

fn classify_clsid(clsid: &Guid) -> Option<QeditClass> {
    if *clsid == CLSID_SampleGrabber {
        Some(QeditClass::SampleGrabber)
    } else if *clsid == CLSID_MediaDet {
        Some(QeditClass::MediaDet)
    } else if *clsid == CLSID_NullRenderer {
        Some(QeditClass::NullRenderer)
    } else if *clsid == CLSID_AMTimeline {
        Some(QeditClass::AMTimeline)
    } else {
        None
    }
}

unsafe fn instantiate(kind: QeditClass, iid: &Guid, out: *mut *mut c_void) -> HRESULT {
    match kind {
        QeditClass::SampleGrabber => create_sample_grabber(iid, out),
        QeditClass::MediaDet => create_media_det(iid, out),
        QeditClass::NullRenderer => create_standard_filter(
            CLSID_NullRenderer,
            "Null Renderer",
            &[("In", PINDIR_INPUT)],
            0x0000_0001,
            iid,
            out,
        ),
        QeditClass::AMTimeline => create_timeline(iid, out),
    }
}

pub unsafe fn create_instance(
    clsid: &Guid,
    iid: &Guid,
    outer: *mut c_void,
    out: *mut *mut c_void,
) -> Option<HRESULT> {
    let kind = classify_clsid(clsid)?;
    if out.is_null() {
        return Some(E_POINTER);
    }
    write_null_out(out);
    if !outer.is_null() {
        return Some(CLASS_E_NOAGGREGATION);
    }
    Some(instantiate(kind, iid, out))
}

struct QeditCfInner {
    kind: QeditClass,
}

unsafe extern "win64" fn qedit_cf_qi(
    this: *mut ComObj<QeditCfInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IClassFactory])
}

unsafe extern "win64" fn qedit_cf_create(
    this: *mut ComObj<QeditCfInner>,
    outer: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    if this.is_null() {
        return E_INVALIDARG;
    }
    if !outer.is_null() {
        return CLASS_E_NOAGGREGATION;
    }
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    instantiate(ComObj::inner(this).kind, &iid, ppv)
}

unsafe extern "win64" fn qedit_cf_lock(this: *mut ComObj<QeditCfInner>, _lock: BOOL) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    S_OK
}

fn qedit_cf_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            qedit_cf_qi as *const () as usize,
            com_add_ref::<QeditCfInner> as *const () as usize,
            com_release::<QeditCfInner> as *const () as usize,
            qedit_cf_create as *const () as usize,
            qedit_cf_lock as *const () as usize,
        ]
    })
}

pub unsafe extern "win64" fn DllGetClassObject(
    rclsid: *const u8,
    riid: *const u8,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(clsid) = read_guid(rclsid as *const Guid) else {
        return E_INVALIDARG;
    };
    let Some(iid) = read_guid(riid as *const Guid) else {
        return E_INVALIDARG;
    };
    let Some(kind) = classify_clsid(&clsid) else {
        return CLASS_E_CLASSNOTAVAILABLE;
    };
    let cf = ComObj::new(qedit_cf_vtable(), QeditCfInner { kind });
    let hr = qedit_cf_qi(cf, &iid, ppv);
    ComObj::release(cf);
    hr
}

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    S_FALSE
}

pub unsafe extern "win64" fn DllRegisterServer() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn DllUnregisterServer() -> HRESULT {
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_qi, com_call_release, com_call_slot};
    use crate::misc::quartz::abi::com_call_slot_f64;

    #[test]
    fn sample_grabber_and_mediadet_and_timeline() {
        unsafe {
            // SampleGrabber via DllGetClassObject
            let mut cf: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                DllGetClassObject(
                    &CLSID_SampleGrabber as *const Guid as *const u8,
                    &IID_IClassFactory as *const Guid as *const u8,
                    &mut cf,
                ),
                S_OK
            );
            let mut sg: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(
                    cf,
                    3,
                    0,
                    (&IID_ISampleGrabber as *const Guid) as u64,
                    (&mut sg as *mut *mut c_void) as u64,
                ),
                S_OK
            );
            com_call_release(cf);

            assert_eq!(com_call_slot(sg, 3, TRUE as u64, 0, 0), S_OK); // SetOneShot
            assert_eq!(com_call_slot(sg, 6, TRUE as u64, 0, 0), S_OK); // SetBufferSamples
            let mut sz = 0i32;
            assert_eq!(
                com_call_slot(sg, 7, (&mut sz as *mut i32) as u64, 0, 0),
                VFW_E_WRONG_STATE
            );
            // Also QIs to IBaseFilter
            let mut flt: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(sg, &IID_IBaseFilter, &mut flt), S_OK);
            com_call_release(flt);
            com_call_release(sg);

            // MediaDet bridged EnterBitmapGrabMode + GetSampleGrabber
            let mut md: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                create_instance(&CLSID_MediaDet, &IID_IMediaDet, std::ptr::null_mut(), &mut md),
                Some(S_OK)
            );
            assert_eq!(com_call_slot_f64(md, 18, 0.5), S_OK);
            let mut md_sg: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(md, 16, (&mut md_sg as *mut *mut c_void) as u64, 0, 0),
                S_OK
            );
            assert!(!md_sg.is_null());
            com_call_release(md_sg);
            com_call_release(md);

            // AMTimeline bridged SetDefaultFPS + GetDefaultFPS + CreateEmptyNode + AddGroup
            let mut tl: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                create_instance(&CLSID_AMTimeline, &IID_IAMTimeline, std::ptr::null_mut(), &mut tl),
                Some(S_OK)
            );
            assert_eq!(com_call_slot_f64(tl, 18, 29.97), S_OK);
            let mut fps = 0.0f64;
            assert_eq!(com_call_slot(tl, 19, (&mut fps as *mut f64) as u64, 0, 0), S_OK);
            assert!((fps - 29.97).abs() < 1e-9);

            let mut node: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(tl, 3, (&mut node as *mut *mut c_void) as u64, 128, 0),
                S_OK
            );
            assert_eq!(com_call_slot(tl, 4, node as u64, 0, 0), S_OK);
            let mut cnt = 0i32;
            assert_eq!(com_call_slot(tl, 7, (&mut cnt as *mut i32) as u64, 0, 0), S_OK);
            assert_eq!(cnt, 1);
            com_call_release(node);
            com_call_release(tl);
        }
    }

    #[test]
    fn exports_and_mediadet_real_avi_probe() {
        let dlls = crate::misc::dlls();
        let dll = dlls.iter().find(|d| d.name == "qedit.dll").expect("qedit.dll missing");
        for name in ["DllCanUnloadNow", "DllGetClassObject", "DllRegisterServer", "DllUnregisterServer"] {
            assert!(dll.exports.iter().any(|e| e.name == name), "missing qedit export {name}");
        }

        // Build a minimal valid RIFF/AVI file (320x240, 25fps = 40_000 us/frame, 50 frames = 2.0s)
        let mut avih = vec![0u8; 56];
        avih[0..4].copy_from_slice(&40_000u32.to_le_bytes()); // dwMicroSecPerFrame
        avih[16..20].copy_from_slice(&50u32.to_le_bytes()); // dwTotalFrames
        avih[24..28].copy_from_slice(&1u32.to_le_bytes()); // dwStreams
        avih[32..36].copy_from_slice(&320u32.to_le_bytes()); // dwWidth
        avih[36..40].copy_from_slice(&240u32.to_le_bytes()); // dwHeight
        let mut hdrl = Vec::new();
        hdrl.extend_from_slice(b"hdrl");
        hdrl.extend_from_slice(b"avih");
        hdrl.extend_from_slice(&(avih.len() as u32).to_le_bytes());
        hdrl.extend_from_slice(&avih);
        let mut avi = Vec::new();
        avi.extend_from_slice(b"RIFF");
        avi.extend_from_slice(&((4 + 8 + hdrl.len()) as u32).to_le_bytes());
        avi.extend_from_slice(b"AVI ");
        avi.extend_from_slice(b"LIST");
        avi.extend_from_slice(&(hdrl.len() as u32).to_le_bytes());
        avi.extend_from_slice(&hdrl);

        let dir = std::env::temp_dir().join("win32_rt_qedit_avi_test");
        let _ = std::fs::create_dir_all(&dir);
        let host_avi = dir.join("clip.avi");
        std::fs::write(&host_avi, &avi).unwrap();
        let _mount = crate::path::tests::scoped_mount_for_test("R:\\QeditAviTest", &dir);

        unsafe {
            let mut md: *mut c_void = std::ptr::null_mut();
            assert_eq!(create_instance(&CLSID_MediaDet, &IID_IMediaDet, std::ptr::null_mut(), &mut md), Some(S_OK));
            let wpath: Vec<u16> = "R:\\QeditAviTest\\clip.avi\0".encode_utf16().collect();
            assert_eq!(com_call_slot(md, 12, wpath.as_ptr() as u64, 0, 0), S_OK); // put_Filename

            let mut streams = 0i32;
            assert_eq!(com_call_slot(md, 5, (&mut streams as *mut i32) as u64, 0, 0), S_OK);
            assert_eq!(streams, 1);

            let mut dur = 0.0f64;
            assert_eq!(com_call_slot(md, 10, (&mut dur as *mut f64) as u64, 0, 0), S_OK); // get_StreamLength
            assert!((dur - 2.0).abs() < 1e-3, "unexpected duration {dur}");

            let mut fps = 0.0f64;
            assert_eq!(com_call_slot(md, 17, (&mut fps as *mut f64) as u64, 0, 0), S_OK); // get_FrameRate
            assert!((fps - 25.0).abs() < 1e-3, "unexpected fps {fps}");

            let mut mt = AmMediaType::default();
            assert_eq!(com_call_slot(md, 15, (&mut mt as *mut AmMediaType) as u64, 0, 0), S_OK);
            assert_eq!(mt.majortype, MEDIATYPE_Video);
            assert!(!mt.pb_format.is_null() && mt.cb_format >= 88);
            let w = i32::from_le_bytes(std::slice::from_raw_parts(mt.pb_format.add(52), 4).try_into().unwrap());
            let h = i32::from_le_bytes(std::slice::from_raw_parts(mt.pb_format.add(56), 4).try_into().unwrap());
            assert_eq!((w, h), (320, 240));
            crate::misc::ole32::CoTaskMemFree(mt.pb_format as *mut c_void);

            com_call_release(md);
        }
        let _ = std::fs::remove_file(&host_avi);
        let _ = std::fs::remove_dir(&dir);
    }

    #[test]
    fn pin_outliving_sample_grabber_detaches_owner_safely() {
        unsafe {
            let mut sg: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                create_instance(&CLSID_SampleGrabber, &IID_IBaseFilter, std::ptr::null_mut(), &mut sg),
                Some(S_OK)
            );
            let pin_id: Vec<u16> = "In\0".encode_utf16().collect();
            let mut pin: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_slot(sg, 11, pin_id.as_ptr() as u64, (&mut pin as *mut *mut c_void) as u64, 0), S_OK);
            assert!(!pin.is_null());
            com_call_release(sg);
            let mut info = crate::misc::quartz::abi::PinInfo::default();
            assert_eq!(com_call_slot(pin, 8, (&mut info as *mut crate::misc::quartz::abi::PinInfo) as u64, 0, 0), S_OK);
            assert!(info.p_filter.is_null());
            com_call_release(pin);
        }
    }
}
