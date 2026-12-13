// Ported from Wine 11.23 dlls/wmvcore/async_reader.c (LGPL-2.1-or-later)
//! `IWMReader` / `IWMReaderAdvanced`..`IWMReaderAdvanced6` and `IWMSyncReader` / `IWMSyncReader2`
//! COM implementations for `wmvcore.dll`.

use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use crate::com::{
    com_add_ref, com_call_add_ref, com_call_slot_raw, com_release, read_guid,
    register_vtable_once, warn_qi_failed_once, write_null_out, ComObj, ComPtr, Guid, IID_IUnknown,
};
use crate::misc::wmasf::{parse_asf_header, ASF_AUDIO_MEDIA};
use crate::strings::from_wide;
use crate::types::{
    BOOL, E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_POINTER, FALSE, HRESULT, S_OK, TRUE,
};

use super::{
    create_header_info_tearoff, create_media_props, create_profile,
    write_wide_out_u32, HeaderInfoStore, OwnedWmMediaType, IID_IWMHeaderInfo, IID_IWMHeaderInfo2,
    IID_IWMHeaderInfo3, IID_IWMProfile, IID_IWMProfile2, IID_IWMProfile3, IID_IWMReader,
    IID_IWMReaderAdvanced, IID_IWMReaderAdvanced2, IID_IWMReaderAdvanced3, IID_IWMReaderAdvanced4,
    IID_IWMReaderAdvanced5, IID_IWMReaderAdvanced6, IID_IWMSyncReader, IID_IWMSyncReader2,
    NS_E_FILE_NOT_FOUND, NS_E_INVALID_REQUEST, NS_E_INVALID_STREAM, NS_E_NO_MORE_SAMPLES,
    WMMEDIASUBTYPE_PCM, WMMEDIASUBTYPE_WMV3, WMMEDIATYPE_AUDIO, WMMEDIATYPE_VIDEO, WMT_CLOSED,
    WMT_END_OF_STREAMING, WMT_EOF, WMT_ON, WMT_OPENED, WMT_STARTED, WMT_STOPPED, WMT_TYPE_DWORD,
    WMT_VER_9_0,
};

// ============================================================================
// Shared Stream/Output Descriptor State
// ============================================================================

#[derive(Clone)]
struct OutputTrack {
    stream_num: u16,
    media_type: OwnedWmMediaType,
    selection: u32,
    read_compressed: bool,
    allocate_for_output: bool,
    allocate_for_stream: bool,
    max_sample_size: u32,
}

fn load_asf_from_path(win_path: &str, store: &Arc<Mutex<HeaderInfoStore>>) -> Result<Vec<OutputTrack>, HRESULT> {
    let host = crate::path::to_host(win_path)
        .unwrap_or_else(|| std::path::PathBuf::from(win_path));
    let bytes = std::fs::read(&host).map_err(|_| NS_E_FILE_NOT_FOUND)?;
    let info = parse_asf_header(&bytes)?;
    store.lock().unwrap_or_else(|e| e.into_inner()).populate_from_asf(&info);
    let mut tracks = Vec::new();
    for s in &info.streams {
        let is_audio = s.stream_type == ASF_AUDIO_MEDIA;
        let mt = OwnedWmMediaType {
            majortype: if is_audio { WMMEDIATYPE_AUDIO } else { WMMEDIATYPE_VIDEO },
            subtype: if is_audio { WMMEDIASUBTYPE_PCM } else { WMMEDIASUBTYPE_WMV3 },
            fixed_size_samples: TRUE,
            temporal_compression: if is_audio { FALSE } else { TRUE },
            sample_size: 4096,
            formattype: Guid::ZERO,
            format_data: s.type_specific_data.clone(),
        };
        tracks.push(OutputTrack {
            stream_num: s.stream_number,
            media_type: mt,
            selection: WMT_ON,
            read_compressed: false,
            allocate_for_output: false,
            allocate_for_stream: false,
            max_sample_size: info.max_packet_size.max(4096),
        });
    }
    Ok(tracks)
}

unsafe fn fire_status_callback(cb: *mut c_void, status: u32, hr: HRESULT, ctx: *mut c_void) {
    if cb.is_null() {
        return;
    }
    let zero: u32 = 0;
    // IWMStatusCallback::OnStatus = vtable slot 3
    let _ = com_call_slot_raw(
        cb,
        3,
        &[
            status as u64,
            hr as u32 as u64,
            WMT_TYPE_DWORD as u64,
            (&zero as *const u32) as u64,
            ctx as u64,
        ],
    );
}

// ============================================================================
// IWMReader (14 slots) + IWMReaderAdvanced6 (51 slots)
// ============================================================================

struct AsyncReaderState {
    opened: bool,
    started: bool,
    paused: bool,
    url: String,
    callback: Option<Arc<ComPtr>>,
    context: usize,
    user_clock: bool,
    user_time: u64,
    manual_stream_sel: bool,
    recv_sel_callbacks: bool,
    play_mode: u32,
    log_client_id: bool,
    tracks: Vec<OutputTrack>,
    output_settings: HashMap<(u32, String), (u32, Vec<u8>)>,
}

#[repr(C)]
struct AsyncReaderObj {
    vtbl_reader: *const usize,
    vtbl_adv: *const usize,
    refs: AtomicU32,
    header_info: Arc<Mutex<HeaderInfoStore>>,
    state: Mutex<AsyncReaderState>,
}

const AR_OFF_ADV: usize = std::mem::offset_of!(AsyncReaderObj, vtbl_adv);

#[inline]
unsafe fn ar_from_offset<'a>(this: usize, off: usize) -> Option<&'a AsyncReaderObj> {
    if this < off || this - off == 0 {
        None
    } else {
        Some(&*((this - off) as *const AsyncReaderObj))
    }
}

unsafe fn ar_qi_inner(obj: &AsyncReaderObj, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    let base = obj as *const AsyncReaderObj as usize;
    if iid == IID_IUnknown || iid == IID_IWMReader {
        obj.refs.fetch_add(1, Ordering::AcqRel);
        std::ptr::write_unaligned(ppv, base as *mut c_void);
        S_OK
    } else if iid == IID_IWMReaderAdvanced
        || iid == IID_IWMReaderAdvanced2
        || iid == IID_IWMReaderAdvanced3
        || iid == IID_IWMReaderAdvanced4
        || iid == IID_IWMReaderAdvanced5
        || iid == IID_IWMReaderAdvanced6
    {
        obj.refs.fetch_add(1, Ordering::AcqRel);
        std::ptr::write_unaligned(ppv, (base + AR_OFF_ADV) as *mut c_void);
        S_OK
    } else if iid == IID_IWMHeaderInfo || iid == IID_IWMHeaderInfo2 || iid == IID_IWMHeaderInfo3 {
        let hi = create_header_info_tearoff(Arc::clone(&obj.header_info));
        std::ptr::write_unaligned(ppv, hi);
        S_OK
    } else if iid == IID_IWMProfile || iid == IID_IWMProfile2 || iid == IID_IWMProfile3 {
        let prof = create_profile(WMT_VER_9_0, "ReaderProfile".to_string(), String::new());
        std::ptr::write_unaligned(ppv, prof);
        S_OK
    } else {
        warn_qi_failed_once("WMAsyncReader", &iid);
        E_NOINTERFACE
    }
}

unsafe fn ar_release_inner(base_ptr: *mut AsyncReaderObj) -> u32 {
    if base_ptr.is_null() {
        return 0;
    }
    let prev = (*base_ptr).refs.fetch_sub(1, Ordering::Release);
    if prev == 1 {
        std::sync::atomic::fence(Ordering::Acquire);
        let old_cb = (*base_ptr)
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .callback
            .take();
        drop(old_cb);
        drop(Box::from_raw(base_ptr));
        0
    } else {
        prev.saturating_sub(1)
    }
}

unsafe extern "win64" fn ar_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    let Some(obj) = ar_from_offset(this, 0) else {
        write_null_out(ppv);
        return E_INVALIDARG;
    };
    ar_qi_inner(obj, riid, ppv)
}
unsafe extern "win64" fn ar_add_ref(this: usize) -> u32 {
    ar_from_offset(this, 0).map_or(0, |o| o.refs.fetch_add(1, Ordering::AcqRel) + 1)
}
unsafe extern "win64" fn ar_release(this: usize) -> u32 {
    ar_release_inner(this as *mut AsyncReaderObj)
}

unsafe extern "win64" fn ar_open(
    this: usize,
    pwsz_url: *const u16,
    p_callback: *mut c_void,
    pv_context: *mut c_void,
) -> HRESULT {
    let Some(obj) = ar_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    if pwsz_url.is_null() || p_callback.is_null() {
        return E_INVALIDARG;
    }
    let url = from_wide(pwsz_url);
    let tracks = match load_asf_from_path(&url, &obj.header_info) {
        Ok(t) => t,
        Err(hr) => return hr,
    };
    let cb_ptr = ComPtr::retain(p_callback).map(Arc::new);
    let old_cb = {
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        st.opened = true;
        st.started = false;
        st.paused = false;
        st.url = url;
        st.context = pv_context as usize;
        st.tracks = tracks;
        std::mem::replace(&mut st.callback, cb_ptr)
    };
    drop(old_cb);
    fire_status_callback(p_callback, WMT_OPENED, S_OK, pv_context);
    S_OK
}

unsafe extern "win64" fn ar_close(this: usize) -> HRESULT {
    let Some(obj) = ar_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let (cb, ctx) = {
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if !st.opened {
            return S_OK;
        }
        st.opened = false;
        st.started = false;
        st.paused = false;
        st.tracks.clear();
        (st.callback.take(), st.context as *mut c_void)
    };
    if let Some(c) = cb {
        fire_status_callback(c.as_ptr(), WMT_CLOSED, S_OK, ctx);
        drop(c);
    }
    S_OK
}

unsafe extern "win64" fn ar_get_output_count(this: usize, pc_outputs: *mut u32) -> HRESULT {
    if pc_outputs.is_null() {
        return E_POINTER;
    }
    let Some(obj) = ar_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(pc_outputs, st.tracks.len() as u32);
    S_OK
}

unsafe extern "win64" fn ar_get_output_props(
    this: usize,
    output_num: u32,
    pp_output: *mut *mut c_void,
) -> HRESULT {
    if pp_output.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_output);
    let Some(obj) = ar_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let mt = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        let Some(t) = st.tracks.get(output_num as usize) else {
            return E_INVALIDARG;
        };
        t.media_type.clone()
    };
    let props = create_media_props(true, mt, format!("Output {output_num}"), String::new());
    std::ptr::write_unaligned(pp_output, props);
    S_OK
}

unsafe extern "win64" fn ar_set_output_props(
    this: usize,
    output_num: u32,
    p_output: *mut c_void,
) -> HRESULT {
    let Some(obj) = ar_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    if p_output.is_null() {
        return E_INVALIDARG;
    }
    let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    if (output_num as usize) >= st.tracks.len() {
        return E_INVALIDARG;
    }
    S_OK
}

unsafe extern "win64" fn ar_get_output_format_count(
    this: usize,
    output_num: u32,
    pc_formats: *mut u32,
) -> HRESULT {
    if pc_formats.is_null() {
        return E_POINTER;
    }
    let Some(obj) = ar_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    if (output_num as usize) >= st.tracks.len() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(pc_formats, 1);
    S_OK
}

unsafe extern "win64" fn ar_get_output_format(
    this: usize,
    output_num: u32,
    format_num: u32,
    pp_props: *mut *mut c_void,
) -> HRESULT {
    if format_num != 0 {
        write_null_out(pp_props);
        return E_INVALIDARG;
    }
    ar_get_output_props(this, output_num, pp_props)
}

unsafe extern "win64" fn ar_start(
    this: usize,
    _cns_start: u64,
    _cns_duration: u64,
    _f_rate: f32,
    pv_context: *mut c_void,
) -> HRESULT {
    let Some(obj) = ar_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let cb = {
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if !st.opened {
            return NS_E_INVALID_REQUEST;
        }
        st.started = true;
        st.paused = false;
        st.context = pv_context as usize;
        st.callback.clone()
    };
    if let Some(c) = cb {
        let p = c.as_ptr();
        fire_status_callback(p, WMT_STARTED, S_OK, pv_context);
        fire_status_callback(p, WMT_END_OF_STREAMING, S_OK, pv_context);
        fire_status_callback(p, WMT_EOF, S_OK, pv_context);
    }
    S_OK
}
crate::win64_bridge!(fn ar_start(usize, u64, u64, f32, *mut c_void) -> HRESULT);

unsafe extern "win64" fn ar_stop(this: usize) -> HRESULT {
    let Some(obj) = ar_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let (cb, ctx) = {
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if !st.opened {
            return NS_E_INVALID_REQUEST;
        }
        st.started = false;
        st.paused = false;
        (st.callback.clone(), st.context as *mut c_void)
    };
    if let Some(c) = cb {
        fire_status_callback(c.as_ptr(), WMT_STOPPED, S_OK, ctx);
    }
    S_OK
}

unsafe extern "win64" fn ar_pause(this: usize) -> HRESULT {
    let Some(obj) = ar_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    if !st.started {
        return NS_E_INVALID_REQUEST;
    }
    st.paused = true;
    S_OK
}

unsafe extern "win64" fn ar_resume(this: usize) -> HRESULT {
    let Some(obj) = ar_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    if !st.paused {
        return NS_E_INVALID_REQUEST;
    }
    st.paused = false;
    S_OK
}

// Secondary IWMReaderAdvanced6 (51 slots)
unsafe extern "win64" fn ar_adv_qi(
    this: usize,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let Some(obj) = ar_from_offset(this, AR_OFF_ADV) else {
        write_null_out(ppv);
        return E_INVALIDARG;
    };
    ar_qi_inner(obj, riid, ppv)
}
unsafe extern "win64" fn ar_adv_add_ref(this: usize) -> u32 {
    ar_from_offset(this, AR_OFF_ADV).map_or(0, |o| o.refs.fetch_add(1, Ordering::AcqRel) + 1)
}
unsafe extern "win64" fn ar_adv_release(this: usize) -> u32 {
    if this < AR_OFF_ADV {
        return 0;
    }
    ar_release_inner((this - AR_OFF_ADV) as *mut AsyncReaderObj)
}
unsafe extern "win64" fn ar_adv_set_user_clock(this: usize, user_clock: BOOL) -> HRESULT {
    let Some(obj) = ar_from_offset(this, AR_OFF_ADV) else {
        return E_INVALIDARG;
    };
    obj.state.lock().unwrap_or_else(|e| e.into_inner()).user_clock = user_clock != 0;
    S_OK
}
unsafe extern "win64" fn ar_adv_get_user_clock(this: usize, pf: *mut BOOL) -> HRESULT {
    if pf.is_null() {
        return E_POINTER;
    }
    let Some(obj) = ar_from_offset(this, AR_OFF_ADV) else {
        return E_INVALIDARG;
    };
    let uc = obj.state.lock().unwrap_or_else(|e| e.into_inner()).user_clock;
    std::ptr::write_unaligned(pf, if uc { TRUE } else { FALSE });
    S_OK
}
unsafe extern "win64" fn ar_adv_deliver_time(this: usize, cns_time: u64) -> HRESULT {
    let Some(obj) = ar_from_offset(this, AR_OFF_ADV) else {
        return E_INVALIDARG;
    };
    let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    if !st.user_clock {
        return NS_E_INVALID_REQUEST;
    }
    st.user_time = cns_time;
    S_OK
}
unsafe extern "win64" fn ar_adv_set_manual_sel(this: usize, f: BOOL) -> HRESULT {
    let Some(obj) = ar_from_offset(this, AR_OFF_ADV) else {
        return E_INVALIDARG;
    };
    obj.state.lock().unwrap_or_else(|e| e.into_inner()).manual_stream_sel = f != 0;
    S_OK
}
unsafe extern "win64" fn ar_adv_get_manual_sel(this: usize, pf: *mut BOOL) -> HRESULT {
    if pf.is_null() {
        return E_POINTER;
    }
    let Some(obj) = ar_from_offset(this, AR_OFF_ADV) else {
        return E_INVALIDARG;
    };
    let v = obj.state.lock().unwrap_or_else(|e| e.into_inner()).manual_stream_sel;
    std::ptr::write_unaligned(pf, if v { TRUE } else { FALSE });
    S_OK
}
unsafe extern "win64" fn ar_adv_set_streams_selected(
    this: usize,
    count: u16,
    nums: *const u16,
    sels: *const u32,
) -> HRESULT {
    let Some(obj) = ar_from_offset(this, AR_OFF_ADV) else {
        return E_INVALIDARG;
    };
    if count > 0 && (nums.is_null() || sels.is_null()) {
        return E_INVALIDARG;
    }
    let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    for i in 0..count as usize {
        let sn = std::ptr::read_unaligned(nums.add(i));
        let sel = std::ptr::read_unaligned(sels.add(i));
        if let Some(t) = st.tracks.iter_mut().find(|t| t.stream_num == sn) {
            t.selection = sel;
        }
    }
    S_OK
}
unsafe extern "win64" fn ar_adv_get_stream_selected(
    this: usize,
    stream_num: u16,
    psel: *mut u32,
) -> HRESULT {
    if psel.is_null() {
        return E_POINTER;
    }
    let Some(obj) = ar_from_offset(this, AR_OFF_ADV) else {
        return E_INVALIDARG;
    };
    let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    let Some(t) = st.tracks.iter().find(|t| t.stream_num == stream_num) else {
        return NS_E_INVALID_STREAM;
    };
    std::ptr::write_unaligned(psel, t.selection);
    S_OK
}
unsafe extern "win64" fn ar_adv_set_recv_sel_cb(this: usize, f: BOOL) -> HRESULT {
    let Some(obj) = ar_from_offset(this, AR_OFF_ADV) else {
        return E_INVALIDARG;
    };
    obj.state.lock().unwrap_or_else(|e| e.into_inner()).recv_sel_callbacks = f != 0;
    S_OK
}
unsafe extern "win64" fn ar_adv_get_recv_sel_cb(this: usize, pf: *mut BOOL) -> HRESULT {
    if pf.is_null() {
        return E_POINTER;
    }
    let Some(obj) = ar_from_offset(this, AR_OFF_ADV) else {
        return E_INVALIDARG;
    };
    let v = obj.state.lock().unwrap_or_else(|e| e.into_inner()).recv_sel_callbacks;
    std::ptr::write_unaligned(pf, if v { TRUE } else { FALSE });
    S_OK
}
unsafe extern "win64" fn ar_adv_set_recv_stream_samples(
    this: usize,
    stream_num: u16,
    f: BOOL,
) -> HRESULT {
    let Some(obj) = ar_from_offset(this, AR_OFF_ADV) else {
        return E_INVALIDARG;
    };
    let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    let Some(t) = st.tracks.iter_mut().find(|t| t.stream_num == stream_num) else {
        return NS_E_INVALID_STREAM;
    };
    t.read_compressed = f != 0;
    S_OK
}
unsafe extern "win64" fn ar_adv_get_recv_stream_samples(
    this: usize,
    stream_num: u16,
    pf: *mut BOOL,
) -> HRESULT {
    if pf.is_null() {
        return E_POINTER;
    }
    let Some(obj) = ar_from_offset(this, AR_OFF_ADV) else {
        return E_INVALIDARG;
    };
    let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    let Some(t) = st.tracks.iter().find(|t| t.stream_num == stream_num) else {
        return NS_E_INVALID_STREAM;
    };
    std::ptr::write_unaligned(pf, if t.read_compressed { TRUE } else { FALSE });
    S_OK
}
unsafe extern "win64" fn ar_adv_set_alloc_output(this: usize, out_num: u32, f: BOOL) -> HRESULT {
    let Some(obj) = ar_from_offset(this, AR_OFF_ADV) else {
        return E_INVALIDARG;
    };
    let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    let Some(t) = st.tracks.get_mut(out_num as usize) else {
        return E_INVALIDARG;
    };
    t.allocate_for_output = f != 0;
    S_OK
}
unsafe extern "win64" fn ar_adv_get_alloc_output(
    this: usize,
    out_num: u32,
    pf: *mut BOOL,
) -> HRESULT {
    if pf.is_null() {
        return E_POINTER;
    }
    let Some(obj) = ar_from_offset(this, AR_OFF_ADV) else {
        return E_INVALIDARG;
    };
    let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    let Some(t) = st.tracks.get(out_num as usize) else {
        return E_INVALIDARG;
    };
    std::ptr::write_unaligned(pf, if t.allocate_for_output { TRUE } else { FALSE });
    S_OK
}
unsafe extern "win64" fn ar_adv_set_alloc_stream(this: usize, snum: u16, f: BOOL) -> HRESULT {
    let Some(obj) = ar_from_offset(this, AR_OFF_ADV) else {
        return E_INVALIDARG;
    };
    let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    let Some(t) = st.tracks.iter_mut().find(|t| t.stream_num == snum) else {
        return NS_E_INVALID_STREAM;
    };
    t.allocate_for_stream = f != 0;
    S_OK
}
unsafe extern "win64" fn ar_adv_get_alloc_stream(
    this: usize,
    snum: u16,
    pf: *mut BOOL,
) -> HRESULT {
    if pf.is_null() {
        return E_POINTER;
    }
    let Some(obj) = ar_from_offset(this, AR_OFF_ADV) else {
        return E_INVALIDARG;
    };
    let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    let Some(t) = st.tracks.iter().find(|t| t.stream_num == snum) else {
        return NS_E_INVALID_STREAM;
    };
    std::ptr::write_unaligned(pf, if t.allocate_for_stream { TRUE } else { FALSE });
    S_OK
}
unsafe extern "win64" fn ar_adv_get_max_output_size(
    this: usize,
    out_num: u32,
    pcb: *mut u32,
) -> HRESULT {
    if pcb.is_null() {
        return E_POINTER;
    }
    let Some(obj) = ar_from_offset(this, AR_OFF_ADV) else {
        return E_INVALIDARG;
    };
    let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    let Some(t) = st.tracks.get(out_num as usize) else {
        return E_INVALIDARG;
    };
    std::ptr::write_unaligned(pcb, t.max_sample_size);
    S_OK
}
unsafe extern "win64" fn ar_adv_get_max_stream_size(
    this: usize,
    snum: u16,
    pcb: *mut u32,
) -> HRESULT {
    if pcb.is_null() {
        return E_POINTER;
    }
    let Some(obj) = ar_from_offset(this, AR_OFF_ADV) else {
        return E_INVALIDARG;
    };
    let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    let Some(t) = st.tracks.iter().find(|t| t.stream_num == snum) else {
        return NS_E_INVALID_STREAM;
    };
    std::ptr::write_unaligned(pcb, t.max_sample_size);
    S_OK
}
unsafe extern "win64" fn ar_adv_set_play_mode(this: usize, mode: u32) -> HRESULT {
    let Some(obj) = ar_from_offset(this, AR_OFF_ADV) else {
        return E_INVALIDARG;
    };
    obj.state.lock().unwrap_or_else(|e| e.into_inner()).play_mode = mode;
    S_OK
}
unsafe extern "win64" fn ar_adv_get_play_mode(this: usize, pmode: *mut u32) -> HRESULT {
    if pmode.is_null() {
        return E_POINTER;
    }
    let Some(obj) = ar_from_offset(this, AR_OFF_ADV) else {
        return E_INVALIDARG;
    };
    std::ptr::write_unaligned(pmode, obj.state.lock().unwrap_or_else(|e| e.into_inner()).play_mode);
    S_OK
}
unsafe extern "win64" fn ar_adv_start_at_marker(
    this: usize,
    _marker: u16,
    _dur: u64,
    _rate: f32,
    _ctx: *mut c_void,
) -> HRESULT {
    if ar_from_offset(this, AR_OFF_ADV).is_none() {
        return E_INVALIDARG;
    }
    E_NOTIMPL
}
crate::win64_bridge!(fn ar_adv_start_at_marker(usize, u16, u64, f32, *mut c_void) -> HRESULT);

unsafe extern "win64" fn ar_adv_preroll(
    this: usize,
    _start: u64,
    _dur: u64,
    _rate: f32,
) -> HRESULT {
    if ar_from_offset(this, AR_OFF_ADV).is_none() {
        return E_INVALIDARG;
    }
    S_OK
}
crate::win64_bridge!(fn ar_adv_preroll(usize, u64, u64, f32) -> HRESULT);

unsafe extern "win64" fn ar_adv_start_at_position(
    this: usize,
    _snum: u16,
    _start: *mut c_void,
    _dur: *mut c_void,
    _fmt: u32,
    _rate: f32,
    _ctx: *mut c_void,
) -> HRESULT {
    if ar_from_offset(this, AR_OFF_ADV).is_none() {
        return E_INVALIDARG;
    }
    E_NOTIMPL
}
crate::win64_bridge!(
    fn ar_adv_start_at_position(usize, u16, *mut c_void, *mut c_void, u32, f32, *mut c_void) -> HRESULT
);

unsafe extern "win64" fn ar_adv_set_log_client_id(this: usize, f: BOOL) -> HRESULT {
    let Some(obj) = ar_from_offset(this, AR_OFF_ADV) else {
        return E_INVALIDARG;
    };
    obj.state.lock().unwrap_or_else(|e| e.into_inner()).log_client_id = f != 0;
    S_OK
}
unsafe extern "win64" fn ar_adv_get_log_client_id(this: usize, pf: *mut BOOL) -> HRESULT {
    if pf.is_null() {
        return E_POINTER;
    }
    let Some(obj) = ar_from_offset(this, AR_OFF_ADV) else {
        return E_INVALIDARG;
    };
    let v = obj.state.lock().unwrap_or_else(|e| e.into_inner()).log_client_id;
    std::ptr::write_unaligned(pf, if v { TRUE } else { FALSE });
    S_OK
}
unsafe extern "win64" fn ar_adv_open_stream(
    this: usize,
    p_stream: *mut c_void,
    p_callback: *mut c_void,
    pv_context: *mut c_void,
) -> HRESULT {
    let Some(obj) = ar_from_offset(this, AR_OFF_ADV) else {
        return E_INVALIDARG;
    };
    if p_stream.is_null() || p_callback.is_null() {
        return E_INVALIDARG;
    }
    let cb_ptr = ComPtr::retain(p_callback).map(Arc::new);
    let old_cb = {
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        st.opened = true;
        st.started = false;
        st.paused = false;
        st.url.clear();
        st.context = pv_context as usize;
        std::mem::replace(&mut st.callback, cb_ptr)
    };
    drop(old_cb);
    fire_status_callback(p_callback, WMT_OPENED, S_OK, pv_context);
    S_OK
}
unsafe extern "win64" fn ar_adv_get_url(this: usize, buf: *mut u16, pcch: *mut u32) -> HRESULT {
    let Some(obj) = ar_from_offset(this, AR_OFF_ADV) else {
        return E_INVALIDARG;
    };
    let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    write_wide_out_u32(&st.url, buf, pcch)
}
unsafe extern "win64" fn ar_adv_get_output_setting(
    this: usize,
    out_num: u32,
    name: *const u16,
    ptype: *mut u32,
    val: *mut u8,
    plen: *mut u16,
) -> HRESULT {
    let Some(obj) = ar_from_offset(this, AR_OFF_ADV) else {
        return E_INVALIDARG;
    };
    if name.is_null() || ptype.is_null() || plen.is_null() {
        return E_POINTER;
    }
    let key = (out_num, from_wide(name));
    let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    let Some((t, bytes)) = st.output_settings.get(&key) else {
        return super::ASF_E_NOTFOUND;
    };
    std::ptr::write_unaligned(ptype, *t);
    let needed = bytes.len().min(u16::MAX as usize) as u16;
    let avail = std::ptr::read_unaligned(plen);
    std::ptr::write_unaligned(plen, needed);
    if !val.is_null() {
        if avail < needed {
            return super::NS_E_SDK_BUFFERTOOSMALL;
        }
        if needed > 0 {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), val, needed as usize);
        }
    }
    S_OK
}
unsafe extern "win64" fn ar_adv_set_output_setting(
    this: usize,
    out_num: u32,
    name: *const u16,
    attr_type: u32,
    val: *const u8,
    len: u16,
) -> HRESULT {
    let Some(obj) = ar_from_offset(this, AR_OFF_ADV) else {
        return E_INVALIDARG;
    };
    if name.is_null() || (len > 0 && val.is_null()) {
        return E_INVALIDARG;
    }
    let mut v = vec![0u8; len as usize];
    if len > 0 {
        std::ptr::copy_nonoverlapping(val, v.as_mut_ptr(), len as usize);
    }
    obj.state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .output_settings
        .insert((out_num, from_wide(name)), (attr_type, v));
    S_OK
}
unsafe extern "win64" fn ar_adv_notimpl(this: usize) -> HRESULT {
    if ar_from_offset(this, AR_OFF_ADV).is_none() {
        return E_INVALIDARG;
    }
    E_NOTIMPL
}
unsafe extern "win64" fn ar_adv_ok(this: usize) -> HRESULT {
    if ar_from_offset(this, AR_OFF_ADV).is_none() {
        return E_INVALIDARG;
    }
    S_OK
}

fn async_reader_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 14]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            ar_qi as *const () as usize,
            ar_add_ref as *const () as usize,
            ar_release as *const () as usize,
            ar_open as *const () as usize,
            ar_close as *const () as usize,
            ar_get_output_count as *const () as usize,
            ar_get_output_props as *const () as usize,
            ar_set_output_props as *const () as usize,
            ar_get_output_format_count as *const () as usize,
            ar_get_output_format as *const () as usize,
            crate::bridge_entry!(ar_start) as usize,
            ar_stop as *const () as usize,
            ar_pause as *const () as usize,
            ar_resume as *const () as usize,
        ]
    })
}

fn async_reader_adv_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 51]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            ar_adv_qi as *const () as usize,
            ar_adv_add_ref as *const () as usize,
            ar_adv_release as *const () as usize,
            ar_adv_set_user_clock as *const () as usize,
            ar_adv_get_user_clock as *const () as usize,
            ar_adv_deliver_time as *const () as usize,
            ar_adv_set_manual_sel as *const () as usize,
            ar_adv_get_manual_sel as *const () as usize,
            ar_adv_set_streams_selected as *const () as usize,
            ar_adv_get_stream_selected as *const () as usize,
            ar_adv_set_recv_sel_cb as *const () as usize,
            ar_adv_get_recv_sel_cb as *const () as usize,
            ar_adv_set_recv_stream_samples as *const () as usize,
            ar_adv_get_recv_stream_samples as *const () as usize,
            ar_adv_set_alloc_output as *const () as usize,
            ar_adv_get_alloc_output as *const () as usize,
            ar_adv_set_alloc_stream as *const () as usize,
            ar_adv_get_alloc_stream as *const () as usize,
            ar_adv_notimpl as *const () as usize, // GetStatistics
            ar_adv_ok as *const () as usize,      // SetClientInfo
            ar_adv_get_max_output_size as *const () as usize,
            ar_adv_get_max_stream_size as *const () as usize,
            ar_adv_ok as *const () as usize,      // NotifyLateDelivery
            ar_adv_set_play_mode as *const () as usize,
            ar_adv_get_play_mode as *const () as usize,
            ar_adv_notimpl as *const () as usize, // GetBufferProgress
            ar_adv_notimpl as *const () as usize, // GetDownloadProgress
            ar_adv_notimpl as *const () as usize, // GetSaveAsProgress
            ar_adv_notimpl as *const () as usize, // SaveFileAs
            ar_adv_notimpl as *const () as usize, // GetProtocolName
            crate::bridge_entry!(ar_adv_start_at_marker) as usize,
            ar_adv_get_output_setting as *const () as usize,
            ar_adv_set_output_setting as *const () as usize,
            crate::bridge_entry!(ar_adv_preroll) as usize,
            ar_adv_set_log_client_id as *const () as usize,
            ar_adv_get_log_client_id as *const () as usize,
            ar_adv_ok as *const () as usize,      // StopBuffering
            ar_adv_open_stream as *const () as usize,
            ar_adv_ok as *const () as usize,      // StopNetStreaming
            crate::bridge_entry!(ar_adv_start_at_position) as usize,
            ar_adv_notimpl as *const () as usize, // GetLanguageCount
            ar_adv_notimpl as *const () as usize, // GetLanguage
            ar_adv_notimpl as *const () as usize, // GetMaxSpeedFactor
            ar_adv_notimpl as *const () as usize, // IsUsingFastCache
            ar_adv_ok as *const () as usize,      // AddLogParam
            ar_adv_ok as *const () as usize,      // SendLogParams
            ar_adv_notimpl as *const () as usize, // CanSaveFileAs
            ar_adv_ok as *const () as usize,      // CancelSaveFileAs
            ar_adv_get_url as *const () as usize,
            ar_adv_notimpl as *const () as usize, // SetPlayerHook
            ar_adv_notimpl as *const () as usize, // SetProtectStreamSamples
        ]
    })
}

pub(super) unsafe fn create_async_reader(
    _p_unk_cert: *mut c_void,
    _dw_rights: u32,
    pp_reader: *mut *mut c_void,
) -> HRESULT {
    if pp_reader.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_reader);
    let obj = Box::new(AsyncReaderObj {
        vtbl_reader: async_reader_vtable(),
        vtbl_adv: async_reader_adv_vtable(),
        refs: AtomicU32::new(1),
        header_info: Arc::new(Mutex::new(HeaderInfoStore::default())),
        state: Mutex::new(AsyncReaderState {
            opened: false,
            started: false,
            paused: false,
            url: String::new(),
            callback: None,
            context: 0,
            user_clock: false,
            user_time: 0,
            manual_stream_sel: false,
            recv_sel_callbacks: false,
            play_mode: 0,
            log_client_id: false,
            tracks: Vec::new(),
            output_settings: HashMap::new(),
        }),
    });
    std::ptr::write_unaligned(pp_reader, Box::into_raw(obj) as *mut c_void);
    S_OK
}

// ============================================================================
// IWMSyncReader / IWMSyncReader2 (30 slots)
// ============================================================================

struct SyncReaderState {
    opened: bool,
    range_start: u64,
    range_duration: i64,
    tracks: Vec<OutputTrack>,
    output_settings: HashMap<(u32, String), (u32, Vec<u8>)>,
    output_allocators: HashMap<u32, Arc<ComPtr>>,
    stream_allocators: HashMap<u32, Arc<ComPtr>>,
}

mod aggregate;
pub(in crate::misc) use aggregate::create_wine_sync_reader;

struct SyncReaderInner {
    aggregate: Option<Box<aggregate::Identity>>,
    header_info: Arc<Mutex<HeaderInfoStore>>,
    state: Mutex<SyncReaderState>,
}
type PSyncReader = *mut ComObj<SyncReaderInner>;

unsafe extern "win64" fn sr_qi(
    this: PSyncReader,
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
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    if iid == IID_IUnknown || iid == IID_IWMSyncReader || iid == IID_IWMSyncReader2 {
        ComObj::add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else if iid == IID_IWMHeaderInfo || iid == IID_IWMHeaderInfo2 || iid == IID_IWMHeaderInfo3 {
        let hi = create_header_info_tearoff(Arc::clone(&ComObj::inner(this).header_info));
        std::ptr::write_unaligned(ppv, hi);
        S_OK
    } else if iid == IID_IWMProfile || iid == IID_IWMProfile2 || iid == IID_IWMProfile3 {
        let prof = create_profile(WMT_VER_9_0, "SyncReaderProfile".to_string(), String::new());
        std::ptr::write_unaligned(ppv, prof);
        S_OK
    } else {
        warn_qi_failed_once("WMSyncReader", &iid);
        E_NOINTERFACE
    }
}

unsafe extern "win64" fn sr_open(this: PSyncReader, filename: *const u16) -> HRESULT {
    if this.is_null() || filename.is_null() {
        return E_INVALIDARG;
    }
    let win_path = from_wide(filename);
    let inner = ComObj::inner(this);
    let tracks = match load_asf_from_path(&win_path, &inner.header_info) {
        Ok(t) => t,
        Err(hr) => return hr,
    };
    let mut st = inner.state.lock().unwrap_or_else(|e| e.into_inner());
    st.opened = true;
    st.tracks = tracks;
    S_OK
}

unsafe extern "win64" fn sr_close(this: PSyncReader) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let (old_out, old_stm) = {
        let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        st.opened = false;
        st.tracks.clear();
        (
            std::mem::take(&mut st.output_allocators),
            std::mem::take(&mut st.stream_allocators),
        )
    };
    drop(old_out);
    drop(old_stm);
    S_OK
}

unsafe extern "win64" fn sr_set_range(
    this: PSyncReader,
    start: u64,
    duration: i64,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    st.range_start = start;
    st.range_duration = duration;
    S_OK
}

unsafe extern "win64" fn sr_set_range_by_frame(
    this: PSyncReader,
    _stream_num: u16,
    _frame: u64,
    _count: i64,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    S_OK
}

unsafe extern "win64" fn sr_get_next_sample(
    this: PSyncReader,
    _stream_num: u16,
    pp_sample: *mut *mut c_void,
    _p_time: *mut u64,
    _p_dur: *mut u64,
    _p_flags: *mut u32,
    _p_out_num: *mut u32,
    _p_stream_num: *mut u16,
) -> HRESULT {
    write_null_out(pp_sample);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if !st.opened {
        return NS_E_INVALID_REQUEST;
    }
    NS_E_NO_MORE_SAMPLES
}

unsafe extern "win64" fn sr_set_streams_selected(
    this: PSyncReader,
    count: u16,
    nums: *const u16,
    sels: *const u32,
) -> HRESULT {
    if this.is_null() || (count > 0 && (nums.is_null() || sels.is_null())) {
        return E_INVALIDARG;
    }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    for i in 0..count as usize {
        let sn = std::ptr::read_unaligned(nums.add(i));
        let sel = std::ptr::read_unaligned(sels.add(i));
        if let Some(t) = st.tracks.iter_mut().find(|t| t.stream_num == sn) {
            t.selection = sel;
        }
    }
    S_OK
}

unsafe extern "win64" fn sr_get_stream_selected(
    this: PSyncReader,
    stream_num: u16,
    psel: *mut u32,
) -> HRESULT {
    if psel.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    let Some(t) = st.tracks.iter().find(|t| t.stream_num == stream_num) else {
        return NS_E_INVALID_STREAM;
    };
    std::ptr::write_unaligned(psel, t.selection);
    S_OK
}

unsafe extern "win64" fn sr_set_read_stream_samples(
    this: PSyncReader,
    stream_num: u16,
    compressed: BOOL,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    let Some(t) = st.tracks.iter_mut().find(|t| t.stream_num == stream_num) else {
        return NS_E_INVALID_STREAM;
    };
    t.read_compressed = compressed != 0;
    S_OK
}

unsafe extern "win64" fn sr_get_read_stream_samples(
    this: PSyncReader,
    stream_num: u16,
    pf: *mut BOOL,
) -> HRESULT {
    if pf.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    let Some(t) = st.tracks.iter().find(|t| t.stream_num == stream_num) else {
        return NS_E_INVALID_STREAM;
    };
    std::ptr::write_unaligned(pf, if t.read_compressed { TRUE } else { FALSE });
    S_OK
}

unsafe extern "win64" fn sr_get_output_setting(
    this: PSyncReader,
    out_num: u32,
    name: *const u16,
    ptype: *mut u32,
    val: *mut u8,
    plen: *mut u16,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if name.is_null() || ptype.is_null() || plen.is_null() {
        return E_POINTER;
    }
    let key = (out_num, from_wide(name));
    let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    let Some((t, bytes)) = st.output_settings.get(&key) else {
        return super::ASF_E_NOTFOUND;
    };
    std::ptr::write_unaligned(ptype, *t);
    let needed = bytes.len().min(u16::MAX as usize) as u16;
    let avail = std::ptr::read_unaligned(plen);
    std::ptr::write_unaligned(plen, needed);
    if !val.is_null() {
        if avail < needed {
            return super::NS_E_SDK_BUFFERTOOSMALL;
        }
        if needed > 0 {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), val, needed as usize);
        }
    }
    S_OK
}

unsafe extern "win64" fn sr_set_output_setting(
    this: PSyncReader,
    out_num: u32,
    name: *const u16,
    attr_type: u32,
    val: *const u8,
    len: u16,
) -> HRESULT {
    if this.is_null() || name.is_null() || (len > 0 && val.is_null()) {
        return E_INVALIDARG;
    }
    let mut v = vec![0u8; len as usize];
    if len > 0 {
        std::ptr::copy_nonoverlapping(val, v.as_mut_ptr(), len as usize);
    }
    ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .output_settings
        .insert((out_num, from_wide(name)), (attr_type, v));
    S_OK
}

unsafe extern "win64" fn sr_get_output_count(this: PSyncReader, pc: *mut u32) -> HRESULT {
    if pc.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(
        pc,
        ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).tracks.len() as u32,
    );
    S_OK
}

unsafe extern "win64" fn sr_get_output_props(
    this: PSyncReader,
    out_num: u32,
    pp: *mut *mut c_void,
) -> HRESULT {
    if pp.is_null() {
        return E_POINTER;
    }
    write_null_out(pp);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mt = {
        let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        let Some(t) = st.tracks.get(out_num as usize) else {
            return E_INVALIDARG;
        };
        t.media_type.clone()
    };
    let props = create_media_props(true, mt, format!("Output {out_num}"), String::new());
    std::ptr::write_unaligned(pp, props);
    S_OK
}

unsafe extern "win64" fn sr_set_output_props(
    this: PSyncReader,
    out_num: u32,
    p_out: *mut c_void,
) -> HRESULT {
    if this.is_null() || p_out.is_null() {
        return E_INVALIDARG;
    }
    let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if (out_num as usize) >= st.tracks.len() {
        return E_INVALIDARG;
    }
    S_OK
}

unsafe extern "win64" fn sr_get_output_format_count(
    this: PSyncReader,
    out_num: u32,
    pc: *mut u32,
) -> HRESULT {
    if pc.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if (out_num as usize) >= st.tracks.len() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(pc, 1);
    S_OK
}

unsafe extern "win64" fn sr_get_output_format(
    this: PSyncReader,
    out_num: u32,
    fmt_num: u32,
    pp: *mut *mut c_void,
) -> HRESULT {
    if fmt_num != 0 {
        write_null_out(pp);
        return E_INVALIDARG;
    }
    sr_get_output_props(this, out_num, pp)
}

unsafe extern "win64" fn sr_get_output_for_stream(
    this: PSyncReader,
    snum: u16,
    p_out: *mut u32,
) -> HRESULT {
    if p_out.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    let Some(idx) = st.tracks.iter().position(|t| t.stream_num == snum) else {
        return NS_E_INVALID_STREAM;
    };
    std::ptr::write_unaligned(p_out, idx as u32);
    S_OK
}

unsafe extern "win64" fn sr_get_stream_for_output(
    this: PSyncReader,
    out_num: u32,
    p_snum: *mut u16,
) -> HRESULT {
    if p_snum.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    let Some(t) = st.tracks.get(out_num as usize) else {
        return E_INVALIDARG;
    };
    std::ptr::write_unaligned(p_snum, t.stream_num);
    S_OK
}

unsafe extern "win64" fn sr_get_max_output_size(
    this: PSyncReader,
    out_num: u32,
    pcb: *mut u32,
) -> HRESULT {
    if pcb.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    let Some(t) = st.tracks.get(out_num as usize) else {
        return E_INVALIDARG;
    };
    std::ptr::write_unaligned(pcb, t.max_sample_size);
    S_OK
}

unsafe extern "win64" fn sr_get_max_stream_size(
    this: PSyncReader,
    snum: u16,
    pcb: *mut u32,
) -> HRESULT {
    if pcb.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    let Some(t) = st.tracks.iter().find(|t| t.stream_num == snum) else {
        return NS_E_INVALID_STREAM;
    };
    std::ptr::write_unaligned(pcb, t.max_sample_size);
    S_OK
}

unsafe extern "win64" fn sr_open_stream(this: PSyncReader, p_stream: *mut c_void) -> HRESULT {
    if this.is_null() || p_stream.is_null() {
        return E_INVALIDARG;
    }
    ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).opened = true;
    S_OK
}

unsafe extern "win64" fn sr_set_range_by_timecode(
    this: PSyncReader,
    _snum: u16,
    _start: *const c_void,
    _end: *const c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    E_NOTIMPL
}

unsafe extern "win64" fn sr_set_range_by_frame_ex(
    this: PSyncReader,
    _snum: u16,
    _frame: u64,
    _count: i64,
    p_start_time: *mut u64,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if !p_start_time.is_null() {
        std::ptr::write_unaligned(p_start_time, 0);
    }
    S_OK
}

unsafe extern "win64" fn sr_set_alloc_output(
    this: PSyncReader,
    out_num: u32,
    p_alloc: *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let cp = if p_alloc.is_null() { None } else { ComPtr::retain(p_alloc).map(Arc::new) };
    let old = {
        let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(c) = cp {
            st.output_allocators.insert(out_num, c)
        } else {
            st.output_allocators.remove(&out_num)
        }
    };
    drop(old);
    S_OK
}

unsafe extern "win64" fn sr_get_alloc_output(
    this: PSyncReader,
    out_num: u32,
    pp_alloc: *mut *mut c_void,
) -> HRESULT {
    if pp_alloc.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_alloc);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let alloc_arc = {
        let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        st.output_allocators.get(&out_num).cloned()
    };
    if let Some(a) = alloc_arc {
        let p = a.as_ptr();
        com_call_add_ref(p);
        std::ptr::write_unaligned(pp_alloc, p);
    }
    S_OK
}

unsafe extern "win64" fn sr_set_alloc_stream(
    this: PSyncReader,
    snum: u32,
    p_alloc: *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let cp = if p_alloc.is_null() { None } else { ComPtr::retain(p_alloc).map(Arc::new) };
    let old = {
        let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(c) = cp {
            st.stream_allocators.insert(snum, c)
        } else {
            st.stream_allocators.remove(&snum)
        }
    };
    drop(old);
    S_OK
}

unsafe extern "win64" fn sr_get_alloc_stream(
    this: PSyncReader,
    snum: u32,
    pp_alloc: *mut *mut c_void,
) -> HRESULT {
    if pp_alloc.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_alloc);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let alloc_arc = {
        let st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        st.stream_allocators.get(&snum).cloned()
    };
    if let Some(a) = alloc_arc {
        let p = a.as_ptr();
        com_call_add_ref(p);
        std::ptr::write_unaligned(pp_alloc, p);
    }
    S_OK
}

fn sync_reader_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 30]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            sr_qi as *const () as usize,
            com_add_ref::<SyncReaderInner> as *const () as usize,
            com_release::<SyncReaderInner> as *const () as usize,
            sr_open as *const () as usize,
            sr_close as *const () as usize,
            sr_set_range as *const () as usize,
            sr_set_range_by_frame as *const () as usize,
            sr_get_next_sample as *const () as usize,
            sr_set_streams_selected as *const () as usize,
            sr_get_stream_selected as *const () as usize,
            sr_set_read_stream_samples as *const () as usize,
            sr_get_read_stream_samples as *const () as usize,
            sr_get_output_setting as *const () as usize,
            sr_set_output_setting as *const () as usize,
            sr_get_output_count as *const () as usize,
            sr_get_output_props as *const () as usize,
            sr_set_output_props as *const () as usize,
            sr_get_output_format_count as *const () as usize,
            sr_get_output_format as *const () as usize,
            sr_get_output_for_stream as *const () as usize,
            sr_get_stream_for_output as *const () as usize,
            sr_get_max_output_size as *const () as usize,
            sr_get_max_stream_size as *const () as usize,
            sr_open_stream as *const () as usize,
            sr_set_range_by_timecode as *const () as usize,
            sr_set_range_by_frame_ex as *const () as usize,
            sr_set_alloc_output as *const () as usize,
            sr_get_alloc_output as *const () as usize,
            sr_set_alloc_stream as *const () as usize,
            sr_get_alloc_stream as *const () as usize,
        ]
    })
}

pub(super) unsafe fn create_sync_reader(
    _p_unk_cert: *mut c_void,
    _dw_rights: u32,
    pp_sync_reader: *mut *mut c_void,
) -> HRESULT {
    if pp_sync_reader.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_sync_reader);
    let obj = ComObj::new(
        sync_reader_vtable(),
        SyncReaderInner {
            aggregate: None,
            header_info: Arc::new(Mutex::new(HeaderInfoStore::default())),
            state: Mutex::new(SyncReaderState {
                opened: false,
                range_start: 0,
                range_duration: 0,
                tracks: Vec::new(),
                output_settings: HashMap::new(),
                output_allocators: HashMap::new(),
                stream_allocators: HashMap::new(),
            }),
        },
    );
    std::ptr::write_unaligned(pp_sync_reader, obj as *mut c_void);
    S_OK
}
