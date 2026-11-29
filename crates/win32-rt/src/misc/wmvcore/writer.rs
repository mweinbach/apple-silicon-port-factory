// Ported from Wine 11.23 dlls/wmvcore/writer.c (LGPL-2.1-or-later)
//! `IWMWriter`, `IWMWriterAdvanced`..`IWMWriterAdvanced3`, `IWMWriterFileSink`,
//! `IWMWriterNetworkSink`, and `IWMWriterPushSink` COM implementations for `wmvcore.dll`.

use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use crate::com::{
    com_add_ref, com_call_add_ref, com_call_slot, com_release, qi_helper,
    read_guid, register_vtable_once, warn_qi_failed_once, write_null_out, ComObj, ComPtr, Guid,
    IID_IUnknown,
};
use crate::strings::from_wide;
use crate::types::{
    BOOL, E_INVALIDARG, E_NOINTERFACE, E_POINTER, FALSE, HRESULT, S_OK, TRUE,
};

use super::{
    create_header_info_tearoff, create_media_props, create_nss_buffer, write_wide_out_u32,
    HeaderInfoStore, OwnedWmMediaType, ASF_E_NOTFOUND, IID_IWMHeaderInfo, IID_IWMHeaderInfo2,
    IID_IWMHeaderInfo3, IID_IWMWriter, IID_IWMWriterAdvanced, IID_IWMWriterAdvanced2,
    IID_IWMWriterAdvanced3, IID_IWMWriterFileSink, IID_IWMWriterFileSink2, IID_IWMWriterFileSink3,
    IID_IWMWriterNetworkSink, IID_IWMWriterPushSink, IID_IWMWriterSink, NS_E_INVALID_REQUEST,
    NS_E_NOT_CONFIGURED, NS_E_SDK_BUFFERTOOSMALL, WMMEDIASUBTYPE_PCM, WMMEDIATYPE_AUDIO,
};

// ============================================================================
// IWMWriter (16 slots) + IWMWriterAdvanced3 (18 slots)
// ============================================================================

struct WriterState {
    profile: Option<ComPtr>,
    output_filename: String,
    writing: bool,
    live_source: bool,
    non_blocking: bool,
    sync_tolerance_ms: u32,
    writer_time_100ns: u64,
    sample_count: u64,
    byte_count: u64,
    inputs: Vec<OwnedWmMediaType>,
    sinks: Vec<Arc<ComPtr>>,
    input_settings: HashMap<(u32, String), (u32, Vec<u8>)>,
}

#[repr(C)]
struct WriterObj {
    vtbl_writer: *const usize,
    vtbl_adv: *const usize,
    refs: AtomicU32,
    header_info: Arc<Mutex<HeaderInfoStore>>,
    state: Mutex<WriterState>,
}

const W_OFF_ADV: usize = std::mem::offset_of!(WriterObj, vtbl_adv);

#[inline]
unsafe fn writer_from_offset<'a>(this: usize, off: usize) -> Option<&'a WriterObj> {
    if this < off || this - off == 0 {
        None
    } else {
        Some(&*((this - off) as *const WriterObj))
    }
}

unsafe fn writer_qi_inner(obj: &WriterObj, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    let base = obj as *const WriterObj as usize;
    if iid == IID_IUnknown || iid == IID_IWMWriter {
        obj.refs.fetch_add(1, Ordering::AcqRel);
        std::ptr::write_unaligned(ppv, base as *mut c_void);
        S_OK
    } else if iid == IID_IWMWriterAdvanced
        || iid == IID_IWMWriterAdvanced2
        || iid == IID_IWMWriterAdvanced3
    {
        obj.refs.fetch_add(1, Ordering::AcqRel);
        std::ptr::write_unaligned(ppv, (base + W_OFF_ADV) as *mut c_void);
        S_OK
    } else if iid == IID_IWMHeaderInfo || iid == IID_IWMHeaderInfo2 || iid == IID_IWMHeaderInfo3 {
        let hi = create_header_info_tearoff(Arc::clone(&obj.header_info));
        std::ptr::write_unaligned(ppv, hi);
        S_OK
    } else {
        warn_qi_failed_once("WMWriter", &iid);
        E_NOINTERFACE
    }
}

unsafe fn writer_release_inner(base_ptr: *mut WriterObj) -> u32 {
    if base_ptr.is_null() {
        return 0;
    }
    let prev = (*base_ptr).refs.fetch_sub(1, Ordering::Release);
    if prev == 1 {
        std::sync::atomic::fence(Ordering::Acquire);
        let (old_prof, old_sinks) = {
            let mut st = (*base_ptr).state.lock().unwrap_or_else(|e| e.into_inner());
            (st.profile.take(), std::mem::take(&mut st.sinks))
        };
        drop(old_prof);
        drop(old_sinks);
        drop(Box::from_raw(base_ptr));
        0
    } else {
        prev.saturating_sub(1)
    }
}

unsafe extern "win64" fn w_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    let Some(obj) = writer_from_offset(this, 0) else {
        write_null_out(ppv);
        return E_INVALIDARG;
    };
    writer_qi_inner(obj, riid, ppv)
}
unsafe extern "win64" fn w_add_ref(this: usize) -> u32 {
    writer_from_offset(this, 0).map_or(0, |o| o.refs.fetch_add(1, Ordering::AcqRel) + 1)
}
unsafe extern "win64" fn w_release(this: usize) -> u32 {
    writer_release_inner(this as *mut WriterObj)
}

unsafe extern "win64" fn w_set_profile_by_id(this: usize, guid_profile: *const Guid) -> HRESULT {
    let Some(obj) = writer_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    if read_guid(guid_profile).is_none() {
        return E_POINTER;
    }
    let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    if st.inputs.is_empty() {
        st.inputs.push(OwnedWmMediaType {
            majortype: WMMEDIATYPE_AUDIO,
            subtype: WMMEDIASUBTYPE_PCM,
            fixed_size_samples: TRUE,
            ..Default::default()
        });
    }
    S_OK
}

unsafe extern "win64" fn w_set_profile(this: usize, p_profile: *mut c_void) -> HRESULT {
    let Some(obj) = writer_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    if p_profile.is_null() {
        return E_INVALIDARG;
    }
    // Query stream count outside lock (IWMProfile::GetStreamCount = slot 8)
    let mut scount = 0u32;
    let _ = com_call_slot(p_profile, 8, (&mut scount as *mut u32) as u64, 0, 0);
    let mut inputs = Vec::with_capacity(scount as usize);
    for _ in 0..scount {
        inputs.push(OwnedWmMediaType {
            majortype: WMMEDIATYPE_AUDIO,
            subtype: WMMEDIASUBTYPE_PCM,
            fixed_size_samples: TRUE,
            ..Default::default()
        });
    }
    let cp = ComPtr::retain(p_profile);
    let old = {
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        st.inputs = inputs;
        std::mem::replace(&mut st.profile, cp)
    };
    drop(old);
    S_OK
}

unsafe extern "win64" fn w_set_output_filename(this: usize, filename: *const u16) -> HRESULT {
    let Some(obj) = writer_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    if filename.is_null() {
        return E_INVALIDARG;
    }
    obj.state.lock().unwrap_or_else(|e| e.into_inner()).output_filename = from_wide(filename);
    S_OK
}

unsafe extern "win64" fn w_get_input_count(this: usize, pc_inputs: *mut u32) -> HRESULT {
    if pc_inputs.is_null() {
        return E_POINTER;
    }
    let Some(obj) = writer_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    std::ptr::write_unaligned(
        pc_inputs,
        obj.state.lock().unwrap_or_else(|e| e.into_inner()).inputs.len() as u32,
    );
    S_OK
}

unsafe extern "win64" fn w_get_input_props(
    this: usize,
    input_num: u32,
    pp_input: *mut *mut c_void,
) -> HRESULT {
    if pp_input.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_input);
    let Some(obj) = writer_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let mt = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        let Some(m) = st.inputs.get(input_num as usize) else {
            return E_INVALIDARG;
        };
        m.clone()
    };
    std::ptr::write_unaligned(
        pp_input,
        create_media_props(false, mt, format!("Input {input_num}"), String::new()),
    );
    S_OK
}

unsafe extern "win64" fn w_set_input_props(
    this: usize,
    input_num: u32,
    p_input: *mut c_void,
) -> HRESULT {
    let Some(obj) = writer_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    if (input_num as usize) >= st.inputs.len() {
        return E_INVALIDARG;
    }
    let _ = p_input;
    S_OK
}

unsafe extern "win64" fn w_get_input_format_count(
    this: usize,
    input_num: u32,
    pc_formats: *mut u32,
) -> HRESULT {
    if pc_formats.is_null() {
        return E_POINTER;
    }
    let Some(obj) = writer_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    if (input_num as usize) >= st.inputs.len() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(pc_formats, 1);
    S_OK
}

unsafe extern "win64" fn w_get_input_format(
    this: usize,
    input_num: u32,
    format_num: u32,
    pp_props: *mut *mut c_void,
) -> HRESULT {
    if format_num != 0 {
        write_null_out(pp_props);
        return E_INVALIDARG;
    }
    w_get_input_props(this, input_num, pp_props)
}

unsafe extern "win64" fn w_begin_writing(this: usize) -> HRESULT {
    let Some(obj) = writer_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    if st.inputs.is_empty() && st.profile.is_none() {
        return NS_E_NOT_CONFIGURED;
    }
    st.writing = true;
    S_OK
}

unsafe extern "win64" fn w_end_writing(this: usize) -> HRESULT {
    let Some(obj) = writer_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    let sinks: Vec<Arc<ComPtr>> = {
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if !st.writing {
            return NS_E_INVALID_REQUEST;
        }
        st.writing = false;
        st.sinks.iter().map(Arc::clone).collect()
    };
    for s in sinks {
        // IWMWriterSink::OnEndWriting = slot 7
        let _ = com_call_slot(s.as_ptr(), 7, 0, 0, 0);
    }
    S_OK
}

unsafe extern "win64" fn w_allocate_sample(
    this: usize,
    sample_size: u32,
    pp_sample: *mut *mut c_void,
) -> HRESULT {
    if pp_sample.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_sample);
    if writer_from_offset(this, 0).is_none() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(pp_sample, create_nss_buffer(sample_size as usize));
    S_OK
}

unsafe extern "win64" fn w_write_sample(
    this: usize,
    input_num: u32,
    sample_time: u64,
    _flags: u32,
    p_sample: *mut c_void,
) -> HRESULT {
    let Some(obj) = writer_from_offset(this, 0) else {
        return E_INVALIDARG;
    };
    if p_sample.is_null() {
        return E_INVALIDARG;
    }
    // Query INSSBuffer::GetLength (slot 3) outside lock
    let mut len = 0u32;
    let _ = com_call_slot(p_sample, 3, (&mut len as *mut u32) as u64, 0, 0);
    let sinks: Vec<Arc<ComPtr>> = {
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        if !st.writing {
            return NS_E_INVALID_REQUEST;
        }
        if (input_num as usize) >= st.inputs.len() {
            return E_INVALIDARG;
        }
        st.sample_count = st.sample_count.saturating_add(1);
        st.byte_count = st.byte_count.saturating_add(len as u64);
        st.writer_time_100ns = st.writer_time_100ns.max(sample_time);
        st.sinks.iter().map(Arc::clone).collect()
    };
    for s in sinks {
        // IWMWriterSink::OnDataUnit = slot 6
        let _ = com_call_slot(s.as_ptr(), 6, p_sample as u64, 0, 0);
    }
    S_OK
}

unsafe extern "win64" fn w_flush(this: usize) -> HRESULT {
    if writer_from_offset(this, 0).is_none() {
        return E_INVALIDARG;
    }
    S_OK
}

// Secondary IWMWriterAdvanced3 (18 slots)
unsafe extern "win64" fn wadv_qi(
    this: usize,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let Some(obj) = writer_from_offset(this, W_OFF_ADV) else {
        write_null_out(ppv);
        return E_INVALIDARG;
    };
    writer_qi_inner(obj, riid, ppv)
}
unsafe extern "win64" fn wadv_add_ref(this: usize) -> u32 {
    writer_from_offset(this, W_OFF_ADV).map_or(0, |o| o.refs.fetch_add(1, Ordering::AcqRel) + 1)
}
unsafe extern "win64" fn wadv_release(this: usize) -> u32 {
    if this < W_OFF_ADV {
        return 0;
    }
    writer_release_inner((this - W_OFF_ADV) as *mut WriterObj)
}
unsafe extern "win64" fn wadv_get_sink_count(this: usize, pc: *mut u32) -> HRESULT {
    if pc.is_null() {
        return E_POINTER;
    }
    let Some(obj) = writer_from_offset(this, W_OFF_ADV) else {
        return E_INVALIDARG;
    };
    std::ptr::write_unaligned(
        pc,
        obj.state.lock().unwrap_or_else(|e| e.into_inner()).sinks.len() as u32,
    );
    S_OK
}
unsafe extern "win64" fn wadv_get_sink(
    this: usize,
    sink_num: u32,
    pp_sink: *mut *mut c_void,
) -> HRESULT {
    if pp_sink.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_sink);
    let Some(obj) = writer_from_offset(this, W_OFF_ADV) else {
        return E_INVALIDARG;
    };
    let sink_arc = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        let Some(s) = st.sinks.get(sink_num as usize) else {
            return E_INVALIDARG;
        };
        Arc::clone(s)
    };
    let ptr = sink_arc.as_ptr();
    com_call_add_ref(ptr);
    std::ptr::write_unaligned(pp_sink, ptr);
    S_OK
}
unsafe extern "win64" fn wadv_add_sink(this: usize, p_sink: *mut c_void) -> HRESULT {
    let Some(obj) = writer_from_offset(this, W_OFF_ADV) else {
        return E_INVALIDARG;
    };
    let Some(cp) = ComPtr::retain(p_sink).map(Arc::new) else {
        return E_INVALIDARG;
    };
    obj.state.lock().unwrap_or_else(|e| e.into_inner()).sinks.push(cp);
    S_OK
}
unsafe extern "win64" fn wadv_remove_sink(this: usize, p_sink: *mut c_void) -> HRESULT {
    let Some(obj) = writer_from_offset(this, W_OFF_ADV) else {
        return E_INVALIDARG;
    };
    if p_sink.is_null() {
        return E_INVALIDARG;
    }
    let removed = {
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        st.sinks.iter().position(|s| s.as_ptr() == p_sink).map(|i| st.sinks.remove(i))
    };
    if let Some(old) = removed {
        drop(old);
        S_OK
    } else {
        E_INVALIDARG
    }
}
unsafe extern "win64" fn wadv_write_stream_sample(
    this: usize,
    _stream_num: u16,
    sample_time: u64,
    _send_time: u32,
    _duration: u64,
    flags: u32,
    p_sample: *mut c_void,
) -> HRESULT {
    if this < W_OFF_ADV {
        return E_INVALIDARG;
    }
    w_write_sample(this - W_OFF_ADV, 0, sample_time, flags, p_sample)
}
unsafe extern "win64" fn wadv_set_live_source(this: usize, live: BOOL) -> HRESULT {
    let Some(obj) = writer_from_offset(this, W_OFF_ADV) else {
        return E_INVALIDARG;
    };
    obj.state.lock().unwrap_or_else(|e| e.into_inner()).live_source = live != 0;
    S_OK
}
unsafe extern "win64" fn wadv_is_real_time(this: usize, pf: *mut BOOL) -> HRESULT {
    if pf.is_null() {
        return E_POINTER;
    }
    let Some(obj) = writer_from_offset(this, W_OFF_ADV) else {
        return E_INVALIDARG;
    };
    let rt = obj.state.lock().unwrap_or_else(|e| e.into_inner()).live_source;
    std::ptr::write_unaligned(pf, if rt { TRUE } else { FALSE });
    S_OK
}
unsafe extern "win64" fn wadv_get_writer_time(this: usize, p_time: *mut u64) -> HRESULT {
    if p_time.is_null() {
        return E_POINTER;
    }
    let Some(obj) = writer_from_offset(this, W_OFF_ADV) else {
        return E_INVALIDARG;
    };
    std::ptr::write_unaligned(
        p_time,
        obj.state.lock().unwrap_or_else(|e| e.into_inner()).writer_time_100ns,
    );
    S_OK
}

#[repr(C)]
#[derive(Default)]
struct WmWriterStatistics {
    sample_count: u64,
    byte_count: u64,
    dropped_sample_count: u64,
    dropped_byte_count: u64,
    cur_bitrate: u32,
    avg_bitrate: u32,
    exp_bitrate: u32,
    cur_sample_rate: u32,
    avg_sample_rate: u32,
    exp_sample_rate: u32,
}
const _: () = assert!(std::mem::size_of::<WmWriterStatistics>() == 56);

unsafe extern "win64" fn wadv_get_statistics(
    this: usize,
    _stream_num: u16,
    p_stats: *mut WmWriterStatistics,
) -> HRESULT {
    if p_stats.is_null() {
        return E_POINTER;
    }
    let Some(obj) = writer_from_offset(this, W_OFF_ADV) else {
        return E_INVALIDARG;
    };
    let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(
        p_stats,
        WmWriterStatistics {
            sample_count: st.sample_count,
            byte_count: st.byte_count,
            ..Default::default()
        },
    );
    S_OK
}
unsafe extern "win64" fn wadv_set_sync_tolerance(this: usize, ms: u32) -> HRESULT {
    let Some(obj) = writer_from_offset(this, W_OFF_ADV) else {
        return E_INVALIDARG;
    };
    obj.state.lock().unwrap_or_else(|e| e.into_inner()).sync_tolerance_ms = ms;
    S_OK
}
unsafe extern "win64" fn wadv_get_sync_tolerance(this: usize, pms: *mut u32) -> HRESULT {
    if pms.is_null() {
        return E_POINTER;
    }
    let Some(obj) = writer_from_offset(this, W_OFF_ADV) else {
        return E_INVALIDARG;
    };
    std::ptr::write_unaligned(
        pms,
        obj.state.lock().unwrap_or_else(|e| e.into_inner()).sync_tolerance_ms,
    );
    S_OK
}
unsafe extern "win64" fn wadv_get_input_setting(
    this: usize,
    input_num: u32,
    name: *const u16,
    ptype: *mut u32,
    val: *mut u8,
    plen: *mut u16,
) -> HRESULT {
    let Some(obj) = writer_from_offset(this, W_OFF_ADV) else {
        return E_INVALIDARG;
    };
    if name.is_null() || ptype.is_null() || plen.is_null() {
        return E_POINTER;
    }
    let key = (input_num, from_wide(name));
    let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    let Some((t, bytes)) = st.input_settings.get(&key) else {
        return ASF_E_NOTFOUND;
    };
    std::ptr::write_unaligned(ptype, *t);
    let needed = bytes.len().min(u16::MAX as usize) as u16;
    let avail = std::ptr::read_unaligned(plen);
    std::ptr::write_unaligned(plen, needed);
    if !val.is_null() {
        if avail < needed {
            return NS_E_SDK_BUFFERTOOSMALL;
        }
        if needed > 0 {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), val, needed as usize);
        }
    }
    S_OK
}
unsafe extern "win64" fn wadv_set_input_setting(
    this: usize,
    input_num: u32,
    name: *const u16,
    attr_type: u32,
    val: *const u8,
    len: u16,
) -> HRESULT {
    let Some(obj) = writer_from_offset(this, W_OFF_ADV) else {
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
        .input_settings
        .insert((input_num, from_wide(name)), (attr_type, v));
    S_OK
}
unsafe extern "win64" fn wadv_get_stats_ex(
    this: usize,
    _stream_num: u16,
    p_stats: *mut [u32; 7],
) -> HRESULT {
    if p_stats.is_null() {
        return E_POINTER;
    }
    if writer_from_offset(this, W_OFF_ADV).is_none() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(p_stats, [0u32; 7]);
    S_OK
}
unsafe extern "win64" fn wadv_set_non_blocking(this: usize) -> HRESULT {
    let Some(obj) = writer_from_offset(this, W_OFF_ADV) else {
        return E_INVALIDARG;
    };
    obj.state.lock().unwrap_or_else(|e| e.into_inner()).non_blocking = true;
    S_OK
}

fn writer_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 16]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            w_qi as *const () as usize,
            w_add_ref as *const () as usize,
            w_release as *const () as usize,
            w_set_profile_by_id as *const () as usize,
            w_set_profile as *const () as usize,
            w_set_output_filename as *const () as usize,
            w_get_input_count as *const () as usize,
            w_get_input_props as *const () as usize,
            w_set_input_props as *const () as usize,
            w_get_input_format_count as *const () as usize,
            w_get_input_format as *const () as usize,
            w_begin_writing as *const () as usize,
            w_end_writing as *const () as usize,
            w_allocate_sample as *const () as usize,
            w_write_sample as *const () as usize,
            w_flush as *const () as usize,
        ]
    })
}

fn writer_adv_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 18]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            wadv_qi as *const () as usize,
            wadv_add_ref as *const () as usize,
            wadv_release as *const () as usize,
            wadv_get_sink_count as *const () as usize,
            wadv_get_sink as *const () as usize,
            wadv_add_sink as *const () as usize,
            wadv_remove_sink as *const () as usize,
            wadv_write_stream_sample as *const () as usize,
            wadv_set_live_source as *const () as usize,
            wadv_is_real_time as *const () as usize,
            wadv_get_writer_time as *const () as usize,
            wadv_get_statistics as *const () as usize,
            wadv_set_sync_tolerance as *const () as usize,
            wadv_get_sync_tolerance as *const () as usize,
            wadv_get_input_setting as *const () as usize,
            wadv_set_input_setting as *const () as usize,
            wadv_get_stats_ex as *const () as usize,
            wadv_set_non_blocking as *const () as usize,
        ]
    })
}

pub(super) unsafe fn create_writer(
    _p_unk_reserved: *mut c_void,
    pp_writer: *mut *mut c_void,
) -> HRESULT {
    if pp_writer.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_writer);
    let obj = Box::new(WriterObj {
        vtbl_writer: writer_vtable(),
        vtbl_adv: writer_adv_vtable(),
        refs: AtomicU32::new(1),
        header_info: Arc::new(Mutex::new(HeaderInfoStore::default())),
        state: Mutex::new(WriterState {
            profile: None,
            output_filename: String::new(),
            writing: false,
            live_source: false,
            non_blocking: false,
            sync_tolerance_ms: 3000,
            writer_time_100ns: 0,
            sample_count: 0,
            byte_count: 0,
            inputs: Vec::new(),
            sinks: Vec::new(),
            input_settings: HashMap::new(),
        }),
    });
    std::ptr::write_unaligned(pp_writer, Box::into_raw(obj) as *mut c_void);
    S_OK
}

// ============================================================================
// IWMWriterFileSink / IWMWriterNetworkSink / IWMWriterPushSink
// ============================================================================

struct FileSinkInner {
    state: Mutex<FileSinkState>,
}
struct FileSinkState {
    filename: String,
    bytes_written: u64,
    stopped: bool,
    auto_index: bool,
    mode: u32,
    unbuffered_io: bool,
}
type PFileSink = *mut ComObj<FileSinkInner>;

unsafe extern "win64" fn fs_qi(this: PFileSink, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    qi_helper(
        this,
        riid,
        ppv,
        &[IID_IWMWriterSink, IID_IWMWriterFileSink, IID_IWMWriterFileSink2, IID_IWMWriterFileSink3],
    )
}
unsafe extern "win64" fn fs_on_header(this: PFileSink, _hdr: *mut c_void) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    S_OK
}
unsafe extern "win64" fn fs_is_real_time(this: PFileSink, pf: *mut BOOL) -> HRESULT {
    if pf.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(pf, FALSE);
    S_OK
}
unsafe extern "win64" fn fs_alloc_data_unit(
    this: PFileSink,
    cb: u32,
    pp: *mut *mut c_void,
) -> HRESULT {
    if pp.is_null() {
        return E_POINTER;
    }
    write_null_out(pp);
    if this.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(pp, create_nss_buffer(cb as usize));
    S_OK
}
unsafe extern "win64" fn fs_on_data_unit(this: PFileSink, p_unit: *mut c_void) -> HRESULT {
    if this.is_null() || p_unit.is_null() {
        return E_INVALIDARG;
    }
    let mut len = 0u32;
    let _ = com_call_slot(p_unit, 3, (&mut len as *mut u32) as u64, 0, 0);
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    st.bytes_written = st.bytes_written.saturating_add(len as u64);
    S_OK
}
unsafe extern "win64" fn fs_on_end_writing(this: PFileSink) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).stopped = true;
    S_OK
}
unsafe extern "win64" fn fs_open(this: PFileSink, filename: *const u16) -> HRESULT {
    if this.is_null() || filename.is_null() {
        return E_INVALIDARG;
    }
    let mut st = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    st.filename = from_wide(filename);
    st.stopped = false;
    S_OK
}
unsafe extern "win64" fn fs_start(this: PFileSink, _start_time: u64) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).stopped = false;
    S_OK
}
unsafe extern "win64" fn fs_stop(this: PFileSink, _stop_time: u64) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).stopped = true;
    S_OK
}
unsafe extern "win64" fn fs_is_stopped(this: PFileSink, pf: *mut BOOL) -> HRESULT {
    if pf.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let stopped = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).stopped;
    std::ptr::write_unaligned(pf, if stopped { TRUE } else { FALSE });
    S_OK
}
unsafe extern "win64" fn fs_get_file_duration(this: PFileSink, p_dur: *mut u64) -> HRESULT {
    if p_dur.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(p_dur, 0);
    S_OK
}
unsafe extern "win64" fn fs_get_file_size(this: PFileSink, p_sz: *mut u64) -> HRESULT {
    if p_sz.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(
        p_sz,
        ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).bytes_written,
    );
    S_OK
}
unsafe extern "win64" fn fs_close(this: PFileSink) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).stopped = true;
    S_OK
}
unsafe extern "win64" fn fs_is_closed(this: PFileSink, pf: *mut BOOL) -> HRESULT {
    fs_is_stopped(this, pf)
}
unsafe extern "win64" fn fs_set_auto_indexing(this: PFileSink, f: BOOL) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).auto_index = f != 0;
    S_OK
}
unsafe extern "win64" fn fs_get_auto_indexing(this: PFileSink, pf: *mut BOOL) -> HRESULT {
    if pf.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let v = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).auto_index;
    std::ptr::write_unaligned(pf, if v { TRUE } else { FALSE });
    S_OK
}
unsafe extern "win64" fn fs_set_control_stream(
    this: PFileSink,
    _w_stream_number: u16,
    _f_control: BOOL,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    S_OK
}
unsafe extern "win64" fn fs_get_mode(this: PFileSink, pdw_mode: *mut u32) -> HRESULT {
    if pdw_mode.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mode = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).mode;
    std::ptr::write_unaligned(pdw_mode, mode);
    S_OK
}
unsafe extern "win64" fn fs_on_data_unit_ex(this: PFileSink, p_unit_ex: *mut c_void) -> HRESULT {
    if this.is_null() || p_unit_ex.is_null() {
        return E_INVALIDARG;
    }
    S_OK
}
unsafe extern "win64" fn fs_set_unbuffered_io(
    this: PFileSink,
    f_unbuffered: BOOL,
    _f_restrict_mem: BOOL,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).unbuffered_io =
        f_unbuffered != 0;
    S_OK
}
unsafe extern "win64" fn fs_get_unbuffered_io(
    this: PFileSink,
    pf_unbuffered: *mut BOOL,
) -> HRESULT {
    if pf_unbuffered.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let v = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).unbuffered_io;
    std::ptr::write_unaligned(pf_unbuffered, if v { TRUE } else { FALSE });
    S_OK
}
unsafe extern "win64" fn fs_complete_operations(this: PFileSink) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    S_OK
}

fn file_sink_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 24]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            fs_qi as *const () as usize,
            com_add_ref::<FileSinkInner> as *const () as usize,
            com_release::<FileSinkInner> as *const () as usize,
            fs_on_header as *const () as usize,
            fs_is_real_time as *const () as usize,
            fs_alloc_data_unit as *const () as usize,
            fs_on_data_unit as *const () as usize,
            fs_on_end_writing as *const () as usize,
            fs_open as *const () as usize,
            fs_start as *const () as usize,
            fs_stop as *const () as usize,
            fs_is_stopped as *const () as usize,
            fs_get_file_duration as *const () as usize,
            fs_get_file_size as *const () as usize,
            fs_close as *const () as usize,
            fs_is_closed as *const () as usize,
            fs_set_auto_indexing as *const () as usize,
            fs_get_auto_indexing as *const () as usize,
            fs_set_control_stream as *const () as usize,
            fs_get_mode as *const () as usize,
            fs_on_data_unit_ex as *const () as usize,
            fs_set_unbuffered_io as *const () as usize,
            fs_get_unbuffered_io as *const () as usize,
            fs_complete_operations as *const () as usize,
        ]
    })
}

pub(super) unsafe fn create_file_sink(pp_sink: *mut *mut c_void) -> HRESULT {
    if pp_sink.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_sink);
    let obj = ComObj::new(
        file_sink_vtable(),
        FileSinkInner {
            state: Mutex::new(FileSinkState {
                filename: String::new(),
                bytes_written: 0,
                stopped: true,
                auto_index: true,
                mode: 0,
                unbuffered_io: false,
            }),
        },
    );
    std::ptr::write_unaligned(pp_sink, obj as *mut c_void);
    S_OK
}

// IWMWriterNetworkSink (16 slots)
struct NetSinkInner {
    state: Mutex<(u32, u32, u32)>, // (max_clients, protocol, port)
}
type PNetSink = *mut ComObj<NetSinkInner>;

unsafe extern "win64" fn ns_qi(this: PNetSink, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IWMWriterSink, IID_IWMWriterNetworkSink])
}
unsafe extern "win64" fn ns_ok(this: PNetSink) -> HRESULT {
    if this.is_null() { E_INVALIDARG } else { S_OK }
}
unsafe extern "win64" fn ns_is_rt(this: PNetSink, pf: *mut BOOL) -> HRESULT {
    if pf.is_null() { return E_POINTER; }
    if this.is_null() { return E_INVALIDARG; }
    std::ptr::write_unaligned(pf, TRUE);
    S_OK
}
unsafe extern "win64" fn ns_alloc(this: PNetSink, cb: u32, pp: *mut *mut c_void) -> HRESULT {
    if pp.is_null() { return E_POINTER; }
    write_null_out(pp);
    if this.is_null() { return E_INVALIDARG; }
    std::ptr::write_unaligned(pp, create_nss_buffer(cb as usize));
    S_OK
}
unsafe extern "win64" fn ns_set_max_clients(this: PNetSink, max: u32) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).0 = max;
    S_OK
}
unsafe extern "win64" fn ns_get_max_clients(this: PNetSink, pmax: *mut u32) -> HRESULT {
    if pmax.is_null() { return E_POINTER; }
    if this.is_null() { return E_INVALIDARG; }
    std::ptr::write_unaligned(pmax, ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).0);
    S_OK
}
unsafe extern "win64" fn ns_set_proto(this: PNetSink, proto: u32) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).1 = proto;
    S_OK
}
unsafe extern "win64" fn ns_get_proto(this: PNetSink, pproto: *mut u32) -> HRESULT {
    if pproto.is_null() { return E_POINTER; }
    if this.is_null() { return E_INVALIDARG; }
    std::ptr::write_unaligned(pproto, ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).1);
    S_OK
}
unsafe extern "win64" fn ns_open(this: PNetSink, pport: *mut u32) -> HRESULT {
    if pport.is_null() { return E_POINTER; }
    if this.is_null() { return E_INVALIDARG; }
    let mut port = std::ptr::read_unaligned(pport);
    if port == 0 {
        port = 8080;
        std::ptr::write_unaligned(pport, port);
    }
    ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).2 = port;
    S_OK
}
unsafe extern "win64" fn ns_get_host_url(this: PNetSink, buf: *mut u16, pcch: *mut u32) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    let port = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).2;
    let url = format!("http://localhost:{port}/");
    write_wide_out_u32(&url, buf, pcch)
}

fn net_sink_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 16]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            ns_qi as *const () as usize,
            com_add_ref::<NetSinkInner> as *const () as usize,
            com_release::<NetSinkInner> as *const () as usize,
            ns_ok as *const () as usize, // OnHeader
            ns_is_rt as *const () as usize,
            ns_alloc as *const () as usize,
            ns_ok as *const () as usize, // OnDataUnit
            ns_ok as *const () as usize, // OnEndWriting
            ns_set_max_clients as *const () as usize,
            ns_get_max_clients as *const () as usize,
            ns_set_proto as *const () as usize,
            ns_get_proto as *const () as usize,
            ns_get_host_url as *const () as usize, // slot 12: GetHostURL
            ns_open as *const () as usize,         // slot 13: Open
            ns_ok as *const () as usize,           // Disconnect
            ns_ok as *const () as usize, // Close
        ]
    })
}

pub(super) unsafe fn create_network_sink(pp_sink: *mut *mut c_void) -> HRESULT {
    if pp_sink.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_sink);
    let obj = ComObj::new(net_sink_vtable(), NetSinkInner { state: Mutex::new((5, 0, 8080)) });
    std::ptr::write_unaligned(pp_sink, obj as *mut c_void);
    S_OK
}

// IWMWriterPushSink (11 slots)
struct PushSinkInner {
    connected_url: Mutex<String>,
}
type PPushSink = *mut ComObj<PushSinkInner>;

unsafe extern "win64" fn ps_qi(
    this: PPushSink,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IWMWriterSink, IID_IWMWriterPushSink])
}
unsafe extern "win64" fn ps_ok(this: PPushSink) -> HRESULT {
    if this.is_null() { E_INVALIDARG } else { S_OK }
}
unsafe extern "win64" fn ps_is_rt(this: PPushSink, pf: *mut BOOL) -> HRESULT {
    if pf.is_null() { return E_POINTER; }
    if this.is_null() { return E_INVALIDARG; }
    std::ptr::write_unaligned(pf, TRUE);
    S_OK
}
unsafe extern "win64" fn ps_alloc(this: PPushSink, cb: u32, pp: *mut *mut c_void) -> HRESULT {
    if pp.is_null() { return E_POINTER; }
    write_null_out(pp);
    if this.is_null() { return E_INVALIDARG; }
    std::ptr::write_unaligned(pp, create_nss_buffer(cb as usize));
    S_OK
}
unsafe extern "win64" fn ps_connect(
    this: PPushSink,
    url: *const u16,
    _template_url: *const u16,
    _auto_destroy: BOOL,
) -> HRESULT {
    if this.is_null() || url.is_null() {
        return E_INVALIDARG;
    }
    *ComObj::inner(this).connected_url.lock().unwrap_or_else(|e| e.into_inner()) = from_wide(url);
    S_OK
}
unsafe extern "win64" fn ps_disconnect(this: PPushSink) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    ComObj::inner(this).connected_url.lock().unwrap_or_else(|e| e.into_inner()).clear();
    S_OK
}

fn push_sink_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 11]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            ps_qi as *const () as usize,
            com_add_ref::<PushSinkInner> as *const () as usize,
            com_release::<PushSinkInner> as *const () as usize,
            ps_ok as *const () as usize, // OnHeader
            ps_is_rt as *const () as usize,
            ps_alloc as *const () as usize,
            ps_ok as *const () as usize, // OnDataUnit
            ps_ok as *const () as usize, // OnEndWriting
            ps_connect as *const () as usize,
            ps_disconnect as *const () as usize,
            ps_disconnect as *const () as usize, // EndSession
        ]
    })
}

pub(super) unsafe fn create_push_sink(pp_sink: *mut *mut c_void) -> HRESULT {
    if pp_sink.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_sink);
    let obj = ComObj::new(push_sink_vtable(), PushSinkInner { connected_url: Mutex::new(String::new()) });
    std::ptr::write_unaligned(pp_sink, obj as *mut c_void);
    S_OK
}
