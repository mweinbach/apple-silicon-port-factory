// Ported from Wine 11.23 dlls/dmime/ (LGPL-2.1-or-later)
// Performance clock, segment state, stop and wave PMsg handling adapted from Wine 12.0-rc2
// dlls/dmime/{performance.c,segment.c,segmentstate.c,graph.c,audiopath.c,tests/dmime.c} (LGPL-2.1-or-later).
// Copyright (C) 2003-2004 Rok Mandeljc, Raphael Junqueira
// Copyright (C) 2012, 2014 Michael Stefaniuc
//
// DirectMusic Interactive Music Engine (`dmime.dll`):
//   CLSID_DirectMusicPerformance      -> IDirectMusicPerformance8 / 2 / 1
//   CLSID_DirectMusicSegment          -> IDirectMusicSegment8 / 2 / 1 + IDirectMusicObject + IPersistStream
//   CLSID_DirectMusicSegmentState     -> IDirectMusicSegmentState8 / 1
//   CLSID_DirectMusicAudioPathConfig  -> IDirectMusicAudioPath + IDirectMusicObject + IPersistStream
//   CLSID_DirectMusicGraph            -> IDirectMusicGraph + IDirectMusicObject + IPersistStream
//   CLSID_DirectMusicSong             -> IDirectMusicObject + IPersistStream
//   Tracks: Tempo, Seq, SysEx, TimeSig, ParamControl, Marker, Lyrics, SegTrigger, Wave.

#![allow(non_snake_case, non_camel_case_types, non_upper_case_globals)]

use crate::com::{
    com_add_ref, com_call_qi, com_release, qi_helper, read_guid, register_vtable, ComPtr,
    register_vtable_once, write_guid, write_null_out, ComObj, Guid, IID_IUnknown,
};
use crate::misc::dmusic::common::{
    call_slot, create_dmus_track_qi, create_simple_dmobj_qi,
    dmus_get_class_object, read_istream_all, safe_com_addref, safe_com_qi, safe_com_release,
    write_istream_all, DmObjMeta, DmusAudioParams, DmusObjectDesc, DmusPmsg, DmusTimeSignature,
    CLASS_E_CLASSNOTAVAILABLE, CLSID_DirectMusicAudioPathConfig, CLSID_DirectMusicGraph,
    CLSID_DirectMusicLyricsTrack, CLSID_DirectMusicMarkerTrack,
    CLSID_DirectMusicParamControlTrack, CLSID_DirectMusicPerformance,
    CLSID_DirectMusicSegTriggerTrack, CLSID_DirectMusicSegment, CLSID_DirectMusicSegmentState,
    CLSID_DirectMusicSeqTrack, CLSID_DirectMusicSong, CLSID_DirectMusicSysExTrack,
    CLSID_DirectMusicTempoTrack, CLSID_DirectMusicTimeSigTrack, CLSID_DirectMusicWaveTrack,
    DMUS_E_ALREADY_EXISTS, DMUS_E_ALREADY_INITED, DMUS_E_ALREADY_SENT, DMUS_E_CANNOT_FREE,
    DMUS_E_AUDIOPATHS_IN_USE, DMUS_E_AUDIOPATH_INACTIVE, DMUS_E_AUDIOPATHS_NOT_VALID, DmusPortParams8,
    DMUS_E_NO_MASTER_CLOCK, DMUS_S_FREE, DMUS_S_LAST_TOOL, DMUS_S_REQUEUE,
    DMUS_E_NOT_FOUND, DMUS_E_NOT_INIT, DMUS_E_OUT_OF_RANGE, DMUS_E_TRACK_NOT_FOUND,
    DMUS_E_TYPE_UNSUPPORTED, DMUS_PPQ, GUID_PerfMasterGrooveLevel, GUID_PerfMasterTempo,
    GUID_PerfMasterVolume, IID_IDirectMusic8, IID_IDirectMusicAudioPath,
    IID_IDirectMusicGraph, IID_IDirectMusicObject, IID_IDirectMusicPerformance,
    IID_IDirectMusicPerformance2, IID_IDirectMusicPerformance8, IID_IDirectMusicSegment,
    IID_IDirectMusicSegment2, IID_IDirectMusicSegment8, IID_IDirectMusicSegmentState,
    IID_IDirectMusicSegmentState8, IID_IPersist, IID_IPersistStream,
};
use crate::misc::dmusic::{create_default_port, create_dmusic_qi};
use crate::types::*;
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::ptr;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// IDirectMusicGraph + IDirectMusicObject + IPersistStream
// ---------------------------------------------------------------------------

struct GraphTool {
    object: Arc<ComPtr>,
    channels: Vec<u32>,
    delivery: u32,
}

struct GraphState {
    meta: DmObjMeta,
    tools: Vec<GraphTool>,
    // Init can call InsertTool on the same graph before the tool is published.
    initializing: HashSet<usize>,
}

#[repr(C)]
struct DmGraphObj {
    vtbl_graph: *const usize,
    vtbl_dmobj: *const usize,
    vtbl_persist: *const usize,
    refs: AtomicU32,
    state: Mutex<GraphState>,
}

static GRAPH_VTBL: OnceLock<[usize; 7]> = OnceLock::new();
static GRAPH_DM_VTBL: OnceLock<[usize; 6]> = OnceLock::new();
static GRAPH_PS_VTBL: OnceLock<[usize; 8]> = OnceLock::new();

fn graph_vtbl() -> *const usize {
    GRAPH_VTBL
        .get_or_init(|| {
            register_vtable([
                graph_qi as *const () as usize,
                graph_add_ref as *const () as usize,
                graph_release as *const () as usize,
                graph_stamp_pmsg as *const () as usize,
                graph_insert_tool as *const () as usize,
                graph_get_tool as *const () as usize,
                graph_remove_tool as *const () as usize,
            ])
        })
        .as_ptr()
}

fn graph_dm_vtbl() -> *const usize {
    GRAPH_DM_VTBL
        .get_or_init(|| {
            register_vtable([
                graph_dm_qi as *const () as usize,
                graph_dm_add_ref as *const () as usize,
                graph_dm_release as *const () as usize,
                graph_dm_get_desc as *const () as usize,
                graph_dm_set_desc as *const () as usize,
                graph_dm_parse_desc as *const () as usize,
            ])
        })
        .as_ptr()
}

fn graph_ps_vtbl() -> *const usize {
    GRAPH_PS_VTBL
        .get_or_init(|| {
            register_vtable([
                graph_ps_qi as *const () as usize,
                graph_ps_add_ref as *const () as usize,
                graph_ps_release as *const () as usize,
                graph_ps_get_class_id as *const () as usize,
                graph_ps_is_dirty as *const () as usize,
                graph_ps_load as *const () as usize,
                graph_ps_save as *const () as usize,
                graph_ps_get_size_max as *const () as usize,
            ])
        })
        .as_ptr()
}

pub(crate) unsafe fn create_graph_qi(riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    let obj = Box::into_raw(Box::new(DmGraphObj {
        vtbl_graph: graph_vtbl(),
        vtbl_dmobj: graph_dm_vtbl(),
        vtbl_persist: graph_ps_vtbl(),
        refs: AtomicU32::new(1),
        state: Mutex::new(GraphState {
            meta: DmObjMeta::new(CLSID_DirectMusicGraph),
            tools: Vec::new(),
            initializing: HashSet::new(),
        }),
    }));
    let hr = graph_qi(obj, riid, ppv);
    graph_release(obj);
    hr
}

unsafe fn graph_from_dm(p: *mut c_void) -> *mut DmGraphObj {
    (p as *mut u8).sub(std::mem::offset_of!(DmGraphObj, vtbl_dmobj)) as *mut DmGraphObj
}
unsafe fn graph_from_ps(p: *mut c_void) -> *mut DmGraphObj {
    (p as *mut u8).sub(std::mem::offset_of!(DmGraphObj, vtbl_persist)) as *mut DmGraphObj
}

unsafe extern "win64" fn graph_qi(this: *mut DmGraphObj, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if ppv.is_null() { return E_POINTER; }
    write_null_out(ppv);
    if this.is_null() { return E_INVALIDARG; }
    let Some(iid) = read_guid(riid) else { return E_POINTER; };
    if iid == IID_IUnknown || iid == IID_IDirectMusicGraph {
        graph_add_ref(this);
        ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else if iid == IID_IDirectMusicObject {
        graph_add_ref(this);
        ptr::write_unaligned(ppv, &mut (*this).vtbl_dmobj as *mut *const usize as *mut c_void);
        S_OK
    } else if iid == IID_IPersist || iid == IID_IPersistStream {
        graph_add_ref(this);
        ptr::write_unaligned(ppv, &mut (*this).vtbl_persist as *mut *const usize as *mut c_void);
        S_OK
    } else {
        E_NOINTERFACE
    }
}
unsafe extern "win64" fn graph_add_ref(this: *mut DmGraphObj) -> u32 {
    if this.is_null() { 0 } else { (*this).refs.fetch_add(1, Ordering::AcqRel) + 1 }
}
unsafe extern "win64" fn graph_release(this: *mut DmGraphObj) -> u32 {
    if this.is_null() { return 0; }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 { drop(Box::from_raw(this)); 0 } else { prev - 1 }
}
unsafe extern "win64" fn graph_stamp_pmsg(this: *mut DmGraphObj, msg: *mut DmusPmsg) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    if msg.is_null() { return E_POINTER; }
    // StampPMsg also accepts a zero-initialized header whose dwSize is zero.
    let tool = ptr::addr_of_mut!((*msg).p_tool);
    let previous = tool.read_unaligned();
    let channel = ptr::addr_of!((*msg).dw_pchannel).read_unaligned();
    let next = {
        let st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        let start = st.tools.iter().position(|t| t.object.as_ptr() == previous).map_or(0, |i| i + 1);
        st.tools[start..].iter().find(|t| {
            t.channels.is_empty() || t.channels.contains(&channel) || channel >= 0xffff_fffb
        }).map(|t| (t.object.clone(), t.delivery))
    };
    let hr = if let Some((next, delivery)) = next {
        let graph = ptr::addr_of_mut!((*msg).p_graph);
        if graph.read_unaligned().is_null() {
            graph_add_ref(this);
            graph.write_unaligned(this.cast());
        }
        safe_com_addref(next.as_ptr());
        tool.write_unaligned(next.as_ptr());
        let flags = ptr::addr_of_mut!((*msg).dw_flags);
        flags.write_unaligned((flags.read_unaligned() & !DMUS_PMSGF_DELIVERY) | delivery);
        S_OK
    } else {
        tool.write_unaligned(ptr::null_mut());
        DMUS_S_LAST_TOOL
    };
    // Preserve the caller's graph even on the last step. Only the tool
    // reference is transferred to the next entry.
    safe_com_release(previous);
    hr
}

unsafe extern "win64" fn graph_insert_tool(
    this: *mut DmGraphObj,
    p_tool: *mut c_void,
    pdw_pchannels: *const u32,
    c_pchannels: u32,
    l_index: i32,
) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    if p_tool.is_null() || (c_pchannels != 0 && pdw_pchannels.is_null()) { return E_POINTER; }
    if c_pchannels > 1024 { return E_INVALIDARG; }
    let channels = (0..c_pchannels as usize)
        .map(|index| pdw_pchannels.add(index).read_unaligned())
        .collect();
    let key = p_tool as usize;
    {
        let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        if st.tools.iter().any(|t| t.object.as_ptr() == p_tool) || !st.initializing.insert(key) {
            return DMUS_E_ALREADY_EXISTS;
        }
    }
    // IDirectMusicTool::Init and GetMsgDeliveryType may invoke guest code.
    // Keep them outside the graph lock, including AddRef and Release.
    let object = Arc::new(ComPtr::retain(p_tool).unwrap());
    let init = call_slot(p_tool, 3, this as u64, 0, 0, 0, 0, 0, 0) as HRESULT;
    let mut delivery = 0u32;
    if init >= 0 || init == E_NOTIMPL {
        let hr = call_slot(p_tool, 4, &mut delivery as *mut u32 as u64, 0, 0, 0, 0, 0, 0) as HRESULT;
        if hr < 0 { delivery = DMUS_PMSGF_TOOL_IMMEDIATE; }
    }
    let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    st.initializing.remove(&key);
    if init < 0 && init != E_NOTIMPL { return init; }
    if !matches!(delivery, DMUS_PMSGF_TOOL_IMMEDIATE | DMUS_PMSGF_TOOL_QUEUE | DMUS_PMSGF_TOOL_ATTIME) {
        return E_INVALIDARG;
    }
    let pos = (l_index.max(0) as usize).min(st.tools.len());
    st.tools.insert(pos, GraphTool { object, channels, delivery });
    S_OK
}

unsafe extern "win64" fn graph_get_tool(
    this: *mut DmGraphObj,
    dw_index: u32,
    pp_tool: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    if pp_tool.is_null() { return E_POINTER; }
    write_null_out(pp_tool);
    let found = {
        let st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        st.tools.get(dw_index as usize).map(|t| t.object.clone())
    };
    if let Some(p) = found {
        safe_com_addref(p.as_ptr());
        pp_tool.write_unaligned(p.as_ptr());
        S_OK
    } else {
        DMUS_E_NOT_FOUND
    }
}

unsafe extern "win64" fn graph_remove_tool(this: *mut DmGraphObj, p_tool: *mut c_void) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    if p_tool.is_null() { return E_POINTER; }
    let removed = {
        let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        let Some(idx) = st.tools.iter().position(|t| t.object.as_ptr() == p_tool) else {
            return DMUS_E_NOT_FOUND;
        };
        st.tools.remove(idx)
    };
    drop(removed);
    S_OK
}
unsafe extern "win64" fn graph_dm_qi(t: *mut c_void, r: *const Guid, p: *mut *mut c_void) -> HRESULT {
    if t.is_null() { E_INVALIDARG } else { graph_qi(graph_from_dm(t), r, p) }
}
unsafe extern "win64" fn graph_dm_add_ref(t: *mut c_void) -> u32 {
    if t.is_null() { 0 } else { graph_add_ref(graph_from_dm(t)) }
}
unsafe extern "win64" fn graph_dm_release(t: *mut c_void) -> u32 {
    if t.is_null() { 0 } else { graph_release(graph_from_dm(t)) }
}
unsafe extern "win64" fn graph_dm_get_desc(t: *mut c_void, d: *mut DmusObjectDesc) -> HRESULT {
    if t.is_null() { return E_INVALIDARG; }
    (*graph_from_dm(t)).state.lock().unwrap_or_else(|e| e.into_inner()).meta.get_descriptor(d)
}
unsafe extern "win64" fn graph_dm_set_desc(t: *mut c_void, d: *const DmusObjectDesc) -> HRESULT {
    if t.is_null() { return E_INVALIDARG; }
    (*graph_from_dm(t)).state.lock().unwrap_or_else(|e| e.into_inner()).meta.set_descriptor(d)
}
unsafe extern "win64" fn graph_dm_parse_desc(t: *mut c_void, s: *mut c_void, d: *mut DmusObjectDesc) -> HRESULT {
    if t.is_null() { return E_INVALIDARG; }
    DmObjMeta::parse_descriptor(CLSID_DirectMusicGraph, s, d)
}
unsafe extern "win64" fn graph_ps_qi(t: *mut c_void, r: *const Guid, p: *mut *mut c_void) -> HRESULT {
    if t.is_null() { E_INVALIDARG } else { graph_qi(graph_from_ps(t), r, p) }
}
unsafe extern "win64" fn graph_ps_add_ref(t: *mut c_void) -> u32 {
    if t.is_null() { 0 } else { graph_add_ref(graph_from_ps(t)) }
}
unsafe extern "win64" fn graph_ps_release(t: *mut c_void) -> u32 {
    if t.is_null() { 0 } else { graph_release(graph_from_ps(t)) }
}
unsafe extern "win64" fn graph_ps_get_class_id(t: *mut c_void, p: *mut Guid) -> HRESULT {
    if t.is_null() { return E_INVALIDARG; }
    if p.is_null() { return E_POINTER; }
    write_guid(p, CLSID_DirectMusicGraph);
    S_OK
}
unsafe extern "win64" fn graph_ps_is_dirty(t: *mut c_void) -> HRESULT {
    if t.is_null() { return E_INVALIDARG; }
    if (*graph_from_ps(t)).state.lock().unwrap_or_else(|e| e.into_inner()).meta.dirty { S_OK } else { S_FALSE }
}
unsafe extern "win64" fn graph_ps_load(t: *mut c_void, stm: *mut c_void) -> HRESULT {
    if t.is_null() { return E_INVALIDARG; }
    let data = match read_istream_all(stm) { Ok(d) => d, Err(hr) => return hr };
    (*graph_from_ps(t)).state.lock().unwrap_or_else(|e| e.into_inner()).meta.apply_loaded_bytes(data);
    S_OK
}
unsafe extern "win64" fn graph_ps_save(t: *mut c_void, stm: *mut c_void, clear: i32) -> HRESULT {
    if t.is_null() { return E_INVALIDARG; }
    let bytes = {
        let mut st = (*graph_from_ps(t)).state.lock().unwrap_or_else(|e| e.into_inner());
        if clear != 0 { st.meta.dirty = false; }
        st.meta.raw_data.clone()
    };
    write_istream_all(stm, &bytes)
}
unsafe extern "win64" fn graph_ps_get_size_max(t: *mut c_void, pcb: *mut u64) -> HRESULT {
    if t.is_null() { return E_INVALIDARG; }
    if pcb.is_null() { return E_POINTER; }
    let sz = (*graph_from_ps(t)).state.lock().unwrap_or_else(|e| e.into_inner()).meta.raw_data.len() as u64;
    ptr::write_unaligned(pcb, sz);
    S_OK
}

// ---------------------------------------------------------------------------
// IDirectMusicAudioPath + IDirectMusicObject + IPersistStream
// ---------------------------------------------------------------------------

struct AudioPathState {
    meta: DmObjMeta,
    active: bool,
    volume: i32,
    pchannel_count: u32,
    _path_type: u32,
    graph: Option<Arc<ComPtr>>,
    port: Option<Arc<ComPtr>>,
}

#[repr(C)]
struct DmAudioPathObj {
    vtbl_ap: *const usize,
    vtbl_dmobj: *const usize,
    vtbl_persist: *const usize,
    refs: AtomicU32,
    state: Mutex<AudioPathState>,
}

static AP_VTBL: OnceLock<[usize; 7]> = OnceLock::new();
static AP_DM_VTBL: OnceLock<[usize; 6]> = OnceLock::new();
static AP_PS_VTBL: OnceLock<[usize; 8]> = OnceLock::new();

fn ap_vtbl() -> *const usize {
    AP_VTBL
        .get_or_init(|| {
            register_vtable([
                ap_qi as *const () as usize,
                ap_add_ref as *const () as usize,
                ap_release as *const () as usize,
                ap_get_object_in_path as *const () as usize,
                ap_activate as *const () as usize,
                ap_set_volume as *const () as usize,
                ap_convert_pchannel as *const () as usize,
            ])
        })
        .as_ptr()
}

fn ap_dm_vtbl() -> *const usize {
    AP_DM_VTBL
        .get_or_init(|| {
            register_vtable([
                ap_dm_qi as *const () as usize,
                ap_dm_add_ref as *const () as usize,
                ap_dm_release as *const () as usize,
                ap_dm_get_desc as *const () as usize,
                ap_dm_set_desc as *const () as usize,
                ap_dm_parse_desc as *const () as usize,
            ])
        })
        .as_ptr()
}

fn ap_ps_vtbl() -> *const usize {
    AP_PS_VTBL
        .get_or_init(|| {
            register_vtable([
                ap_ps_qi as *const () as usize,
                ap_ps_add_ref as *const () as usize,
                ap_ps_release as *const () as usize,
                ap_ps_get_class_id as *const () as usize,
                ap_ps_is_dirty as *const () as usize,
                ap_ps_load as *const () as usize,
                ap_ps_save as *const () as usize,
                ap_ps_get_size_max as *const () as usize,
            ])
        })
        .as_ptr()
}

pub(crate) unsafe fn create_audiopath_qi(
    path_type: u32,
    pchannel_count: u32,
    active: bool,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let obj = Box::into_raw(Box::new(DmAudioPathObj {
        vtbl_ap: ap_vtbl(),
        vtbl_dmobj: ap_dm_vtbl(),
        vtbl_persist: ap_ps_vtbl(),
        refs: AtomicU32::new(1),
        state: Mutex::new(AudioPathState {
            meta: DmObjMeta::new(CLSID_DirectMusicAudioPathConfig),
            active,
            volume: 0,
            pchannel_count: pchannel_count.max(16),
            _path_type: path_type,
            graph: None,
            port: None,
        }),
    }));
    let hr = ap_qi(obj, riid, ppv);
    ap_release(obj);
    hr
}

unsafe fn ap_from_dm(p: *mut c_void) -> *mut DmAudioPathObj {
    (p as *mut u8).sub(std::mem::offset_of!(DmAudioPathObj, vtbl_dmobj)) as *mut DmAudioPathObj
}
unsafe fn ap_from_ps(p: *mut c_void) -> *mut DmAudioPathObj {
    (p as *mut u8).sub(std::mem::offset_of!(DmAudioPathObj, vtbl_persist)) as *mut DmAudioPathObj
}

unsafe extern "win64" fn ap_qi(this: *mut DmAudioPathObj, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if ppv.is_null() { return E_POINTER; }
    write_null_out(ppv);
    if this.is_null() { return E_INVALIDARG; }
    let Some(iid) = read_guid(riid) else { return E_POINTER; };
    if iid == IID_IUnknown || iid == IID_IDirectMusicAudioPath {
        ap_add_ref(this);
        ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else if iid == IID_IDirectMusicObject {
        ap_add_ref(this);
        ptr::write_unaligned(ppv, &mut (*this).vtbl_dmobj as *mut *const usize as *mut c_void);
        S_OK
    } else if iid == IID_IPersist || iid == IID_IPersistStream {
        ap_add_ref(this);
        ptr::write_unaligned(ppv, &mut (*this).vtbl_persist as *mut *const usize as *mut c_void);
        S_OK
    } else {
        E_NOINTERFACE
    }
}
unsafe extern "win64" fn ap_add_ref(this: *mut DmAudioPathObj) -> u32 {
    if this.is_null() { 0 } else { (*this).refs.fetch_add(1, Ordering::AcqRel) + 1 }
}
unsafe extern "win64" fn ap_release(this: *mut DmAudioPathObj) -> u32 {
    if this.is_null() { return 0; }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 { drop(Box::from_raw(this)); 0 } else { prev - 1 }
}
unsafe extern "win64" fn ap_get_object_in_path(
    this: *mut DmAudioPathObj,
    dw_pchannel: u32,
    dw_stage: u32,
    _dw_buffer: u32,
    _guid_object: *const Guid,
    dw_index: u32,
    iid_interface: *const Guid,
    pp_object: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    if pp_object.is_null() { return E_POINTER; }
    write_null_out(pp_object);
    if iid_interface.is_null() { return E_POINTER; }
    if dw_index != 0 { return DMUS_E_NOT_FOUND; }
    let object = {
        let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        match dw_stage {
            0x2200 => { // DMUS_PATH_AUDIOPATH_GRAPH
                if st.graph.is_none() {
                    let mut graph = ptr::null_mut();
                    let hr = create_graph_qi(&IID_IDirectMusicGraph, &mut graph);
                    if hr < 0 { return hr; }
                    st.graph = ComPtr::from_raw(graph).map(Arc::new);
                }
                st.graph.clone()
            }
            0x4000 if dw_pchannel < st.pchannel_count || dw_pchannel == 0xffff_fffb => {
                st.port.clone() // DMUS_PATH_PORT, including DMUS_PCHANNEL_ALL
            }
            _ => None,
        }
    };
    let Some(object) = object else { return DMUS_E_NOT_FOUND; };
    com_call_qi(object.as_ptr(), iid_interface, pp_object)
}
unsafe extern "win64" fn ap_activate(this: *mut DmAudioPathObj, f_activate: i32) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    let next = f_activate != 0;
    if st.active == next { return S_FALSE; }
    st.active = next;
    S_OK
}
unsafe extern "win64" fn ap_set_volume(
    this: *mut DmAudioPathObj,
    l_volume: i32,
    _dw_duration: u32,
) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    if !(-9600..=0).contains(&l_volume) {
        return E_INVALIDARG;
    }
    let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    st.volume = l_volume;
    S_OK
}
unsafe extern "win64" fn ap_convert_pchannel(
    this: *mut DmAudioPathObj,
    dw_in: u32,
    pdw_out: *mut u32,
) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    if pdw_out.is_null() { return E_POINTER; }
    ptr::write_unaligned(pdw_out, dw_in);
    S_OK
}
unsafe extern "win64" fn ap_dm_qi(t: *mut c_void, r: *const Guid, p: *mut *mut c_void) -> HRESULT {
    if t.is_null() { E_INVALIDARG } else { ap_qi(ap_from_dm(t), r, p) }
}
unsafe extern "win64" fn ap_dm_add_ref(t: *mut c_void) -> u32 {
    if t.is_null() { 0 } else { ap_add_ref(ap_from_dm(t)) }
}
unsafe extern "win64" fn ap_dm_release(t: *mut c_void) -> u32 {
    if t.is_null() { 0 } else { ap_release(ap_from_dm(t)) }
}
unsafe extern "win64" fn ap_dm_get_desc(t: *mut c_void, d: *mut DmusObjectDesc) -> HRESULT {
    if t.is_null() { return E_INVALIDARG; }
    (*ap_from_dm(t)).state.lock().unwrap_or_else(|e| e.into_inner()).meta.get_descriptor(d)
}
unsafe extern "win64" fn ap_dm_set_desc(t: *mut c_void, d: *const DmusObjectDesc) -> HRESULT {
    if t.is_null() { return E_INVALIDARG; }
    (*ap_from_dm(t)).state.lock().unwrap_or_else(|e| e.into_inner()).meta.set_descriptor(d)
}
unsafe extern "win64" fn ap_dm_parse_desc(t: *mut c_void, s: *mut c_void, d: *mut DmusObjectDesc) -> HRESULT {
    if t.is_null() { return E_INVALIDARG; }
    DmObjMeta::parse_descriptor(CLSID_DirectMusicAudioPathConfig, s, d)
}
unsafe extern "win64" fn ap_ps_qi(t: *mut c_void, r: *const Guid, p: *mut *mut c_void) -> HRESULT {
    if t.is_null() { E_INVALIDARG } else { ap_qi(ap_from_ps(t), r, p) }
}
unsafe extern "win64" fn ap_ps_add_ref(t: *mut c_void) -> u32 {
    if t.is_null() { 0 } else { ap_add_ref(ap_from_ps(t)) }
}
unsafe extern "win64" fn ap_ps_release(t: *mut c_void) -> u32 {
    if t.is_null() { 0 } else { ap_release(ap_from_ps(t)) }
}
unsafe extern "win64" fn ap_ps_get_class_id(t: *mut c_void, p: *mut Guid) -> HRESULT {
    if t.is_null() { return E_INVALIDARG; }
    if p.is_null() { return E_POINTER; }
    write_guid(p, CLSID_DirectMusicAudioPathConfig);
    S_OK
}
unsafe extern "win64" fn ap_ps_is_dirty(t: *mut c_void) -> HRESULT {
    if t.is_null() { return E_INVALIDARG; }
    if (*ap_from_ps(t)).state.lock().unwrap_or_else(|e| e.into_inner()).meta.dirty { S_OK } else { S_FALSE }
}
unsafe extern "win64" fn ap_ps_load(t: *mut c_void, stm: *mut c_void) -> HRESULT {
    if t.is_null() { return E_INVALIDARG; }
    let data = match read_istream_all(stm) { Ok(d) => d, Err(hr) => return hr };
    (*ap_from_ps(t)).state.lock().unwrap_or_else(|e| e.into_inner()).meta.apply_loaded_bytes(data);
    S_OK
}
unsafe extern "win64" fn ap_ps_save(t: *mut c_void, stm: *mut c_void, clear: i32) -> HRESULT {
    if t.is_null() { return E_INVALIDARG; }
    let bytes = {
        let mut st = (*ap_from_ps(t)).state.lock().unwrap_or_else(|e| e.into_inner());
        if clear != 0 { st.meta.dirty = false; }
        st.meta.raw_data.clone()
    };
    write_istream_all(stm, &bytes)
}
unsafe extern "win64" fn ap_ps_get_size_max(t: *mut c_void, pcb: *mut u64) -> HRESULT {
    if t.is_null() { return E_INVALIDARG; }
    if pcb.is_null() { return E_POINTER; }
    let sz = (*ap_from_ps(t)).state.lock().unwrap_or_else(|e| e.into_inner()).meta.raw_data.len() as u64;
    ptr::write_unaligned(pcb, sz);
    S_OK
}

// ---------------------------------------------------------------------------
// IDirectMusicSegmentState8 (10 slots)
// ---------------------------------------------------------------------------

struct SegmentStateInner {
    segment: usize,
    repeats: u32,
    start_time: i32,
    seek: i32,
    start_point: i32,
}

impl Drop for SegmentStateInner {
    fn drop(&mut self) {
        let seg = self.segment as *mut c_void;
        self.segment = 0;
        unsafe { safe_com_release(seg); }
    }
}

static SEGSTATE_VTBL: OnceLock<[usize; 10]> = OnceLock::new();

fn segstate_vtbl() -> *const usize {
    register_vtable_once(&SEGSTATE_VTBL, || {
        [
            segstate_qi as *const () as usize,
            com_add_ref::<Mutex<SegmentStateInner>> as *const () as usize,
            com_release::<Mutex<SegmentStateInner>> as *const () as usize,
            segstate_get_repeats as *const () as usize,
            segstate_get_segment as *const () as usize,
            segstate_get_start_time as *const () as usize,
            segstate_get_seek as *const () as usize,
            segstate_get_start_point as *const () as usize,
            segstate_set_track_config as *const () as usize,
            segstate_get_object_in_path as *const () as usize,
        ]
    })
}

pub(crate) unsafe fn create_segment_state(
    segment: *mut c_void,
    repeats: u32,
    start_time: i32,
    start_point: i32,
) -> *mut c_void {
    safe_com_addref(segment);
    ComObj::new(
        segstate_vtbl(),
        Mutex::new(SegmentStateInner {
            segment: segment as *const () as usize,
            repeats,
            start_time,
            seek: start_point,
            start_point,
        }),
    ) as *mut c_void
}

unsafe extern "win64" fn segstate_qi(
    this: *mut ComObj<Mutex<SegmentStateInner>>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IDirectMusicSegmentState, IID_IDirectMusicSegmentState8])
}
unsafe extern "win64" fn segstate_get_repeats(this: *mut ComObj<Mutex<SegmentStateInner>>, p: *mut u32) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    if p.is_null() { return E_POINTER; }
    ptr::write_unaligned(p, (*this).inner.lock().unwrap_or_else(|e| e.into_inner()).repeats);
    S_OK
}
unsafe extern "win64" fn segstate_get_segment(this: *mut ComObj<Mutex<SegmentStateInner>>, pp: *mut *mut c_void) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    if pp.is_null() { return E_POINTER; }
    write_null_out(pp);
    let seg = (*this).inner.lock().unwrap_or_else(|e| e.into_inner()).segment as *mut c_void;
    if seg.is_null() {
        return DMUS_E_NOT_FOUND;
    }
    safe_com_addref(seg);
    ptr::write_unaligned(pp, seg);
    S_OK
}
unsafe extern "win64" fn segstate_get_start_time(this: *mut ComObj<Mutex<SegmentStateInner>>, p: *mut i32) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    if p.is_null() { return E_POINTER; }
    ptr::write_unaligned(p, (*this).inner.lock().unwrap_or_else(|e| e.into_inner()).start_time);
    S_OK
}
unsafe extern "win64" fn segstate_get_seek(this: *mut ComObj<Mutex<SegmentStateInner>>, p: *mut i32) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    if p.is_null() { return E_POINTER; }
    ptr::write_unaligned(p, (*this).inner.lock().unwrap_or_else(|e| e.into_inner()).seek);
    S_OK
}
unsafe extern "win64" fn segstate_get_start_point(this: *mut ComObj<Mutex<SegmentStateInner>>, p: *mut i32) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    if p.is_null() { return E_POINTER; }
    ptr::write_unaligned(p, (*this).inner.lock().unwrap_or_else(|e| e.into_inner()).start_point);
    S_OK
}
unsafe extern "win64" fn segstate_set_track_config(
    this: *mut ComObj<Mutex<SegmentStateInner>>,
    _rguid: *const Guid,
    _group: u32,
    _idx: u32,
    _on: u32,
    _off: u32,
) -> HRESULT {
    if this.is_null() { E_INVALIDARG } else { S_OK }
}
unsafe extern "win64" fn segstate_get_object_in_path(
    this: *mut ComObj<Mutex<SegmentStateInner>>,
    _pch: u32,
    _stage: u32,
    _buf: u32,
    _guid: *const Guid,
    _idx: u32,
    _iid: *const Guid,
    pp: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    if pp.is_null() { return E_POINTER; }
    write_null_out(pp);
    DMUS_E_NOT_FOUND
}

// ---------------------------------------------------------------------------
// IDirectMusicSegment8 + IDirectMusicObject + IPersistStream
// ---------------------------------------------------------------------------

const DMUS_SEG_ALLTRACKS: u32 = 0x8000_0000;

struct SegmentTrackEntry {
    track: ComPtr,
    group_bits: u32,
    clsid: Guid,
}

impl Drop for SegmentTrackEntry {
    fn drop(&mut self) {
        // IDirectMusicTrack::Init(NULL) detaches the track before Release.
        unsafe { call_slot(self.track.as_ptr(), 3, 0, 0, 0, 0, 0, 0, 0); }
    }
}

struct SegmentState {
    meta: DmObjMeta,
    length: i32,
    repeats: u32,
    resolution: u32,
    start_point: i32,
    loop_start: i32,
    loop_end: i32,
    graph: Option<Arc<ComPtr>>,
    tracks: Vec<Arc<SegmentTrackEntry>>,
    initializing: HashSet<usize>,
    notifications: Vec<Guid>,
    pchannels: Vec<u32>,
}

#[repr(C)]
struct DmSegmentObj {
    vtbl_seg: *const usize,
    vtbl_dmobj: *const usize,
    vtbl_persist: *const usize,
    refs: AtomicU32,
    state: Mutex<SegmentState>,
}

static SEG_VTBL: OnceLock<[usize; 31]> = OnceLock::new();
static SEG_DM_VTBL: OnceLock<[usize; 6]> = OnceLock::new();
static SEG_PS_VTBL: OnceLock<[usize; 8]> = OnceLock::new();

fn seg_vtbl() -> *const usize {
    SEG_VTBL
        .get_or_init(|| {
            register_vtable([
                seg_qi as *const () as usize,
                seg_add_ref as *const () as usize,
                seg_release as *const () as usize,
                seg_get_length as *const () as usize,
                seg_set_length as *const () as usize,
                seg_get_repeats as *const () as usize,
                seg_set_repeats as *const () as usize,
                seg_get_default_resolution as *const () as usize,
                seg_set_default_resolution as *const () as usize,
                seg_get_track as *const () as usize,
                seg_get_track_group as *const () as usize,
                seg_insert_track as *const () as usize,
                seg_remove_track as *const () as usize,
                seg_init_play as *const () as usize,
                seg_get_graph as *const () as usize,
                seg_set_graph as *const () as usize,
                seg_add_notification_type as *const () as usize,
                seg_remove_notification_type as *const () as usize,
                seg_get_param as *const () as usize,
                seg_set_param as *const () as usize,
                seg_clone as *const () as usize,
                seg_set_start_point as *const () as usize,
                seg_get_start_point as *const () as usize,
                seg_set_loop_points as *const () as usize,
                seg_get_loop_points as *const () as usize,
                seg_set_pchannels_used as *const () as usize,
                seg_set_track_config as *const () as usize,
                seg_get_audio_path_config as *const () as usize,
                seg_compose as *const () as usize,
                seg_download as *const () as usize,
                seg_unload as *const () as usize,
            ])
        })
        .as_ptr()
}

fn seg_dm_vtbl() -> *const usize {
    SEG_DM_VTBL
        .get_or_init(|| {
            register_vtable([
                seg_dm_qi as *const () as usize,
                seg_dm_add_ref as *const () as usize,
                seg_dm_release as *const () as usize,
                seg_dm_get_desc as *const () as usize,
                seg_dm_set_desc as *const () as usize,
                seg_dm_parse_desc as *const () as usize,
            ])
        })
        .as_ptr()
}

fn seg_ps_vtbl() -> *const usize {
    SEG_PS_VTBL
        .get_or_init(|| {
            register_vtable([
                seg_ps_qi as *const () as usize,
                seg_ps_add_ref as *const () as usize,
                seg_ps_release as *const () as usize,
                seg_ps_get_class_id as *const () as usize,
                seg_ps_is_dirty as *const () as usize,
                seg_ps_load as *const () as usize,
                seg_ps_save as *const () as usize,
                seg_ps_get_size_max as *const () as usize,
            ])
        })
        .as_ptr()
}

pub(crate) unsafe fn create_segment_qi(riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    let obj = Box::into_raw(Box::new(DmSegmentObj {
        vtbl_seg: seg_vtbl(),
        vtbl_dmobj: seg_dm_vtbl(),
        vtbl_persist: seg_ps_vtbl(),
        refs: AtomicU32::new(1),
        state: Mutex::new(SegmentState {
            meta: DmObjMeta::new(CLSID_DirectMusicSegment),
            length: DMUS_PPQ * 4,
            repeats: 0,
            resolution: 0,
            start_point: 0,
            loop_start: 0,
            loop_end: 0,
            graph: None,
            tracks: Vec::new(),
            initializing: HashSet::new(),
            notifications: Vec::new(),
            pchannels: Vec::new(),
        }),
    }));
    let hr = seg_qi(obj, riid, ppv);
    seg_release(obj);
    hr
}

unsafe fn seg_from_dm(p: *mut c_void) -> *mut DmSegmentObj {
    (p as *mut u8).sub(std::mem::offset_of!(DmSegmentObj, vtbl_dmobj)) as *mut DmSegmentObj
}
unsafe fn seg_from_ps(p: *mut c_void) -> *mut DmSegmentObj {
    (p as *mut u8).sub(std::mem::offset_of!(DmSegmentObj, vtbl_persist)) as *mut DmSegmentObj
}

unsafe extern "win64" fn seg_qi(this: *mut DmSegmentObj, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if ppv.is_null() { return E_POINTER; }
    write_null_out(ppv);
    if this.is_null() { return E_INVALIDARG; }
    let Some(iid) = read_guid(riid) else { return E_POINTER; };
    if iid == IID_IUnknown
        || iid == IID_IDirectMusicSegment
        || iid == IID_IDirectMusicSegment2
        || iid == IID_IDirectMusicSegment8
    {
        seg_add_ref(this);
        ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else if iid == IID_IDirectMusicObject {
        seg_add_ref(this);
        ptr::write_unaligned(ppv, &mut (*this).vtbl_dmobj as *mut *const usize as *mut c_void);
        S_OK
    } else if iid == IID_IPersist || iid == IID_IPersistStream {
        seg_add_ref(this);
        ptr::write_unaligned(ppv, &mut (*this).vtbl_persist as *mut *const usize as *mut c_void);
        S_OK
    } else {
        E_NOINTERFACE
    }
}
unsafe extern "win64" fn seg_add_ref(this: *mut DmSegmentObj) -> u32 {
    if this.is_null() { 0 } else { (*this).refs.fetch_add(1, Ordering::AcqRel) + 1 }
}
unsafe extern "win64" fn seg_release(this: *mut DmSegmentObj) -> u32 {
    if this.is_null() { return 0; }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 { drop(Box::from_raw(this)); 0 } else { prev - 1 }
}
unsafe extern "win64" fn seg_get_length(this: *mut DmSegmentObj, p: *mut i32) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    if p.is_null() { return E_POINTER; }
    ptr::write_unaligned(p, (*this).state.lock().unwrap_or_else(|e| e.into_inner()).length);
    S_OK
}
unsafe extern "win64" fn seg_set_length(this: *mut DmSegmentObj, mt: i32) -> HRESULT {
    if this.is_null() || mt < 0 { return E_INVALIDARG; }
    (*this).state.lock().unwrap_or_else(|e| e.into_inner()).length = mt;
    S_OK
}
unsafe extern "win64" fn seg_get_repeats(this: *mut DmSegmentObj, p: *mut u32) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    if p.is_null() { return E_POINTER; }
    ptr::write_unaligned(p, (*this).state.lock().unwrap_or_else(|e| e.into_inner()).repeats);
    S_OK
}
unsafe extern "win64" fn seg_set_repeats(this: *mut DmSegmentObj, r: u32) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    (*this).state.lock().unwrap_or_else(|e| e.into_inner()).repeats = r;
    S_OK
}
unsafe extern "win64" fn seg_get_default_resolution(this: *mut DmSegmentObj, p: *mut u32) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    if p.is_null() { return E_POINTER; }
    ptr::write_unaligned(p, (*this).state.lock().unwrap_or_else(|e| e.into_inner()).resolution);
    S_OK
}
unsafe extern "win64" fn seg_set_default_resolution(this: *mut DmSegmentObj, r: u32) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    (*this).state.lock().unwrap_or_else(|e| e.into_inner()).resolution = r;
    S_OK
}
unsafe extern "win64" fn seg_get_track(
    this: *mut DmSegmentObj,
    rguid_type: *const Guid,
    dw_group_bits: u32,
    dw_index: u32,
    pp_track: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    if pp_track.is_null() { return E_POINTER; }
    write_null_out(pp_track);
    let wanted = read_guid(rguid_type).unwrap_or(Guid::ZERO);
    let found = {
        let st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        let mut seen = 0u32;
        let mut res = None;
        for entry in &st.tracks {
            let group_ok = (entry.group_bits & dw_group_bits) != 0;
            let type_ok = wanted == Guid::ZERO || wanted == crate::misc::dmusic::common::GUID_DirectMusicAllTypes || entry.clsid == wanted;
            if group_ok && type_ok {
                if seen == dw_index {
                    res = Some(entry.clone());
                    break;
                }
                seen += 1;
            }
        }
        res
    };
    if let Some(t) = found {
        safe_com_addref(t.track.as_ptr());
        pp_track.write_unaligned(t.track.as_ptr());
        S_OK
    } else {
        DMUS_E_NOT_FOUND
    }
}
unsafe extern "win64" fn seg_get_track_group(
    this: *mut DmSegmentObj,
    p_track: *mut c_void,
    pdw_group_bits: *mut u32,
) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    if p_track.is_null() || pdw_group_bits.is_null() { return E_POINTER; }
    let st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(e) = st.tracks.iter().find(|t| t.track.as_ptr() == p_track) {
        ptr::write_unaligned(pdw_group_bits, e.group_bits);
        S_OK
    } else {
        DMUS_E_NOT_FOUND
    }
}
unsafe extern "win64" fn seg_insert_track(
    this: *mut DmSegmentObj,
    p_track: *mut c_void,
    dw_group_bits: u32,
) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    if p_track.is_null() { return E_POINTER; }
    if dw_group_bits == 0 { return E_INVALIDARG; }
    let key = p_track as usize;
    {
        let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        if st.tracks.iter().any(|entry| entry.track.as_ptr() == p_track) || !st.initializing.insert(key) {
            return E_FAIL;
        }
    }
    // Guest Init and IPersistStream callbacks can inspect this segment.
    // Publish the entry only after Init has accepted the binding.
    let track = ComPtr::retain(p_track).unwrap();
    let mut clsid = Guid::ZERO;
    if let Some(ps) = safe_com_qi(p_track, IID_IPersistStream) {
        call_slot(ps, 3, &mut clsid as *mut Guid as u64, 0, 0, 0, 0, 0, 0);
        safe_com_release(ps);
    }
    let entry = Arc::new(SegmentTrackEntry { track, group_bits: dw_group_bits, clsid });
    let hr = call_slot(p_track, 3, this as u64, 0, 0, 0, 0, 0, 0) as HRESULT;
    let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    st.initializing.remove(&key);
    if hr >= 0 { st.tracks.push(entry); }
    hr
}
unsafe extern "win64" fn seg_remove_track(this: *mut DmSegmentObj, p_track: *mut c_void) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    if p_track.is_null() { return E_POINTER; }
    let removed = {
        let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        let Some(idx) = st.tracks.iter().position(|entry| entry.track.as_ptr() == p_track) else {
            return S_FALSE;
        };
        st.tracks.remove(idx)
    };
    drop(removed);
    S_OK
}
unsafe extern "win64" fn seg_init_play(
    this: *mut DmSegmentObj,
    pp_seg_state: *mut *mut c_void,
    _p_perf: *mut c_void,
    _dw_flags: u32,
) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    if pp_seg_state.is_null() { return E_POINTER; }
    // InitPlay returns an unbound state. Only a performance actually
    // scheduling this segment captures the segment, start point and repeats.
    let ss = create_segment_state(ptr::null_mut(), 0, -1, 0);
    ptr::write_unaligned(pp_seg_state, ss);
    S_OK
}
unsafe extern "win64" fn seg_get_graph(this: *mut DmSegmentObj, pp_graph: *mut *mut c_void) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    if pp_graph.is_null() { return E_POINTER; }
    write_null_out(pp_graph);
    let graph = (*this).state.lock().unwrap_or_else(|e| e.into_inner()).graph.clone();
    let Some(graph) = graph else { return DMUS_E_NOT_FOUND; };
    safe_com_addref(graph.as_ptr());
    pp_graph.write_unaligned(graph.as_ptr());
    S_OK
}
unsafe extern "win64" fn seg_set_graph(this: *mut DmSegmentObj, p_graph: *mut c_void) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    let graph = ComPtr::retain(p_graph).map(Arc::new);
    let old = {
        let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::replace(&mut st.graph, graph)
    };
    drop(old);
    S_OK
}
unsafe extern "win64" fn seg_add_notification_type(this: *mut DmSegmentObj, rguid: *const Guid) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    let Some(g) = read_guid(rguid) else { return E_POINTER; };
    let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    if !st.notifications.contains(&g) {
        st.notifications.push(g);
    }
    S_OK
}
unsafe extern "win64" fn seg_remove_notification_type(this: *mut DmSegmentObj, rguid: *const Guid) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    let Some(g) = read_guid(rguid) else { return E_POINTER; };
    let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    st.notifications.retain(|x| *x != g);
    S_OK
}
// Hold the track entries through guest callbacks without taking a COM
// reference under the segment lock or racing a concurrent RemoveTrack.
unsafe fn segment_tracks(this: *mut DmSegmentObj, group: u32) -> Vec<Arc<SegmentTrackEntry>> {
    let st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    st.tracks.iter().filter(|t| t.group_bits & group != 0).cloned().collect()
}

unsafe extern "win64" fn seg_get_param(
    this: *mut DmSegmentObj,
    rguid_type: *const Guid,
    dw_group_bits: u32,
    dw_index: u32,
    mt_time: i32,
    pmt_next: *mut i32,
    p_param: *mut c_void,
) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    if rguid_type.is_null() || p_param.is_null() { return E_POINTER; }
    let mut matched = 0u32;
    let mut result = DMUS_E_TRACK_NOT_FOUND;
    for entry in segment_tracks(this, dw_group_bits) {
        let track = entry.track.as_ptr();
        let supported = call_slot(track, 9, rguid_type as u64, 0, 0, 0, 0, 0, 0) as HRESULT;
        if supported < 0 { continue; }
        // DMUS_SEG_ANYTRACK has the same value as DMUS_SEG_ALLTRACKS.
        if matched == dw_index || dw_index == DMUS_SEG_ALLTRACKS {
            result = call_slot(track, 7, rguid_type as u64, mt_time as u64, pmt_next as u64,
                p_param as u64, 0, 0, 0) as HRESULT;
            if result >= 0 || dw_index != DMUS_SEG_ALLTRACKS { break; }
        }
        matched += 1;
    }
    result
}

unsafe extern "win64" fn seg_set_param(
    this: *mut DmSegmentObj,
    rguid_type: *const Guid,
    dw_group_bits: u32,
    dw_index: u32,
    mt_time: i32,
    p_param: *mut c_void,
) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    if rguid_type.is_null() { return E_POINTER; }
    let all = dw_index == DMUS_SEG_ALLTRACKS || dw_index == u32::MAX;
    let mut matched = 0u32;
    let mut result = DMUS_E_TRACK_NOT_FOUND;
    for entry in segment_tracks(this, dw_group_bits) {
        let track = entry.track.as_ptr();
        let supported = call_slot(track, 9, rguid_type as u64, 0, 0, 0, 0, 0, 0) as HRESULT;
        if supported < 0 { continue; }
        if all || matched == dw_index {
            result = call_slot(track, 8, rguid_type as u64, mt_time as u64, p_param as u64,
                0, 0, 0, 0) as HRESULT;
            if result < 0 || !all { break; }
        }
        matched += 1;
    }
    result
}
unsafe extern "win64" fn seg_clone(
    this: *mut DmSegmentObj,
    _mt_start: i32,
    _mt_end: i32,
    pp_segment: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    if pp_segment.is_null() { return E_POINTER; }
    write_null_out(pp_segment);
    let (length, repeats, resolution, start_point, loop_start, loop_end, raw) = {
        let st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        (
            st.length,
            st.repeats,
            st.resolution,
            st.start_point,
            st.loop_start,
            st.loop_end,
            st.meta.raw_data.clone(),
        )
    };
    let mut meta = DmObjMeta::new(CLSID_DirectMusicSegment);
    meta.raw_data = raw;
    let cloned = Box::into_raw(Box::new(DmSegmentObj {
        vtbl_seg: seg_vtbl(),
        vtbl_dmobj: seg_dm_vtbl(),
        vtbl_persist: seg_ps_vtbl(),
        refs: AtomicU32::new(1),
        state: Mutex::new(SegmentState {
            meta,
            length,
            repeats,
            resolution,
            start_point,
            loop_start,
            loop_end,
            graph: None,
            tracks: Vec::new(),
            initializing: HashSet::new(),
            notifications: Vec::new(),
            pchannels: Vec::new(),
        }),
    }));
    ptr::write_unaligned(pp_segment, cloned as *mut c_void);
    S_OK
}
unsafe extern "win64" fn seg_set_start_point(this: *mut DmSegmentObj, mt: i32) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    if mt < 0 || mt >= st.length { return DMUS_E_OUT_OF_RANGE; }
    st.start_point = mt;
    S_OK
}
unsafe extern "win64" fn seg_get_start_point(this: *mut DmSegmentObj, p: *mut i32) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    if p.is_null() { return E_POINTER; }
    ptr::write_unaligned(p, (*this).state.lock().unwrap_or_else(|e| e.into_inner()).start_point);
    S_OK
}
unsafe extern "win64" fn seg_set_loop_points(this: *mut DmSegmentObj, s: i32, e: i32) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    let mut st = (*this).state.lock().unwrap_or_else(|err| err.into_inner());
    if (s != 0 || e != 0) && (s < 0 || s >= st.length || e > st.length || s > e) {
        return DMUS_E_OUT_OF_RANGE;
    }
    st.loop_start = s;
    st.loop_end = e;
    S_OK
}
unsafe extern "win64" fn seg_get_loop_points(this: *mut DmSegmentObj, ps: *mut i32, pe: *mut i32) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    if ps.is_null() || pe.is_null() { return E_POINTER; }
    let st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    ptr::write_unaligned(ps, st.loop_start);
    ptr::write_unaligned(pe, st.loop_end);
    S_OK
}
unsafe extern "win64" fn seg_set_pchannels_used(
    this: *mut DmSegmentObj,
    dw_num: u32,
    pa_pchannels: *const u32,
) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    if dw_num > 0 && pa_pchannels.is_null() { return E_POINTER; }
    let mut v = Vec::with_capacity((dw_num as usize).min(4096));
    for i in 0..(dw_num as usize).min(4096) {
        v.push(ptr::read_unaligned(pa_pchannels.add(i)));
    }
    (*this).state.lock().unwrap_or_else(|e| e.into_inner()).pchannels = v;
    S_OK
}
unsafe extern "win64" fn seg_set_track_config(
    this: *mut DmSegmentObj,
    _rguid: *const Guid,
    _group: u32,
    _idx: u32,
    _on: u32,
    _off: u32,
) -> HRESULT {
    if this.is_null() { E_INVALIDARG } else { S_OK }
}
unsafe extern "win64" fn seg_get_audio_path_config(
    this: *mut DmSegmentObj,
    pp_config: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    if pp_config.is_null() { return E_POINTER; }
    write_null_out(pp_config);
    DMUS_E_NOT_FOUND
}
unsafe extern "win64" fn seg_compose(
    this: *mut DmSegmentObj,
    _mt_time: i32,
    _p_from: *mut c_void,
    _p_to: *mut c_void,
    pp_composed: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    if pp_composed.is_null() { return E_POINTER; }
    create_segment_qi(&IID_IDirectMusicSegment, pp_composed)
}
unsafe extern "win64" fn seg_download(this: *mut DmSegmentObj, p_audio_path: *mut c_void) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    if p_audio_path.is_null() { return E_POINTER; }
    S_OK
}
unsafe extern "win64" fn seg_unload(this: *mut DmSegmentObj, p_audio_path: *mut c_void) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    if p_audio_path.is_null() { return E_POINTER; }
    S_OK
}
unsafe extern "win64" fn seg_dm_qi(t: *mut c_void, r: *const Guid, p: *mut *mut c_void) -> HRESULT {
    if t.is_null() { E_INVALIDARG } else { seg_qi(seg_from_dm(t), r, p) }
}
unsafe extern "win64" fn seg_dm_add_ref(t: *mut c_void) -> u32 {
    if t.is_null() { 0 } else { seg_add_ref(seg_from_dm(t)) }
}
unsafe extern "win64" fn seg_dm_release(t: *mut c_void) -> u32 {
    if t.is_null() { 0 } else { seg_release(seg_from_dm(t)) }
}
unsafe extern "win64" fn seg_dm_get_desc(t: *mut c_void, d: *mut DmusObjectDesc) -> HRESULT {
    if t.is_null() { return E_INVALIDARG; }
    (*seg_from_dm(t)).state.lock().unwrap_or_else(|e| e.into_inner()).meta.get_descriptor(d)
}
unsafe extern "win64" fn seg_dm_set_desc(t: *mut c_void, d: *const DmusObjectDesc) -> HRESULT {
    if t.is_null() { return E_INVALIDARG; }
    (*seg_from_dm(t)).state.lock().unwrap_or_else(|e| e.into_inner()).meta.set_descriptor(d)
}
unsafe extern "win64" fn seg_dm_parse_desc(t: *mut c_void, s: *mut c_void, d: *mut DmusObjectDesc) -> HRESULT {
    if t.is_null() { return E_INVALIDARG; }
    DmObjMeta::parse_descriptor(CLSID_DirectMusicSegment, s, d)
}
unsafe extern "win64" fn seg_ps_qi(t: *mut c_void, r: *const Guid, p: *mut *mut c_void) -> HRESULT {
    if t.is_null() { E_INVALIDARG } else { seg_qi(seg_from_ps(t), r, p) }
}
unsafe extern "win64" fn seg_ps_add_ref(t: *mut c_void) -> u32 {
    if t.is_null() { 0 } else { seg_add_ref(seg_from_ps(t)) }
}
unsafe extern "win64" fn seg_ps_release(t: *mut c_void) -> u32 {
    if t.is_null() { 0 } else { seg_release(seg_from_ps(t)) }
}
unsafe extern "win64" fn seg_ps_get_class_id(t: *mut c_void, p: *mut Guid) -> HRESULT {
    if t.is_null() { return E_INVALIDARG; }
    if p.is_null() { return E_POINTER; }
    write_guid(p, CLSID_DirectMusicSegment);
    S_OK
}
unsafe extern "win64" fn seg_ps_is_dirty(t: *mut c_void) -> HRESULT {
    if t.is_null() { return E_INVALIDARG; }
    if (*seg_from_ps(t)).state.lock().unwrap_or_else(|e| e.into_inner()).meta.dirty { S_OK } else { S_FALSE }
}
unsafe extern "win64" fn seg_ps_load(t: *mut c_void, stm: *mut c_void) -> HRESULT {
    if t.is_null() { return E_INVALIDARG; }
    let data = match read_istream_all(stm) { Ok(d) => d, Err(hr) => return hr };
    // Parse segh header if present to update segment length/repeats
    let mut parsed_len: Option<i32> = None;
    let mut parsed_rep: Option<u32> = None;
    if let Some(root) = crate::misc::dmusic::common::parse_riff_header(&data) {
        for sub in crate::misc::dmusic::common::iter_riff_subchunks(root.payload) {
            if &sub.id == b"segh" && sub.payload.len() >= 12 {
                let rep = u32::from_le_bytes(sub.payload[0..4].try_into().unwrap_or([0; 4]));
                let len = i32::from_le_bytes(sub.payload[4..8].try_into().unwrap_or([0; 4]));
                parsed_rep = Some(rep);
                if len > 0 {
                    parsed_len = Some(len);
                }
            }
        }
    }
    let mut st = (*seg_from_ps(t)).state.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(l) = parsed_len { st.length = l; }
    if let Some(r) = parsed_rep { st.repeats = r; }
    st.meta.apply_loaded_bytes(data);
    S_OK
}
unsafe extern "win64" fn seg_ps_save(t: *mut c_void, stm: *mut c_void, clear: i32) -> HRESULT {
    if t.is_null() { return E_INVALIDARG; }
    let bytes = {
        let mut st = (*seg_from_ps(t)).state.lock().unwrap_or_else(|e| e.into_inner());
        if clear != 0 { st.meta.dirty = false; }
        st.meta.raw_data.clone()
    };
    write_istream_all(stm, &bytes)
}
unsafe extern "win64" fn seg_ps_get_size_max(t: *mut c_void, pcb: *mut u64) -> HRESULT {
    if t.is_null() { return E_INVALIDARG; }
    if pcb.is_null() { return E_POINTER; }
    let sz = (*seg_from_ps(t)).state.lock().unwrap_or_else(|e| e.into_inner()).meta.raw_data.len() as u64;
    ptr::write_unaligned(pcb, sz);
    S_OK
}

// ---------------------------------------------------------------------------
// IDirectMusicPerformance8 (53 slots)
// ---------------------------------------------------------------------------

const DMUS_SEGF_REFTIME: u32 = 0x40;
const DMUS_SEGF_SECONDARY: u32 = 0x80;
const DMUS_SEGF_CONTROL: u32 = 0x200;
const DMUS_SEGF_DEFAULT: u32 = 0x4000;

// The state owns its segment reference even when the caller declines the
// optional PlaySegment output. These are playback intervals. Track rendering
// and PMsg delivery are separate operations.
struct PlayingSegment {
    segment: usize,
    state: Arc<ComPtr>,
    path: Option<Arc<ComPtr>>,
    start: i32,
    end: i64,
    secondary: bool,
    control: bool,
}

// A master-tempo adjustment changes the slope from the instant it is
// applied. Keep the earlier intervals for inverse conversions and avoid
// rounding away the fractional tick at each change.
struct TempoAnchor {
    reference: i64,
    music: f64,
    factor: f32,
}

// Wine dlls/dmime/performance.c channel_block_init. Each group has sixteen
// MIDI channels. A block pins its port until all routes have been replaced,
// even after the application releases its own interface or removes the port.
type ChannelBlock = [(Arc<ComPtr>, u32, u32); 16];

fn channel_block(port: &Arc<ComPtr>, group: u32) -> ChannelBlock {
    std::array::from_fn(|channel| (port.clone(), group, channel as u32))
}

unsafe fn default_routes(
    groups: u32, channels: u32,
) -> Result<HashMap<u32, ChannelBlock>, HRESULT> {
    // Same channel group limit as IDirectMusicPort::SetNumChannelGroups.
    if !(1..=1000).contains(&groups) { return Err(E_INVALIDARG); }
    let params = DmusPortParams8 {
        dw_size: std::mem::size_of::<DmusPortParams8>() as u32,
        dw_valid_params: 0x02 | 0x04, // CHANNELGROUPS | AUDIOCHANNELS
        dw_channel_groups: groups,
        dw_audio_channels: channels,
        ..Default::default()
    };
    let port = ComPtr::from_raw(create_default_port(Some(&params))).ok_or(E_OUTOFMEMORY)?;
    let hr = call_slot(port.as_ptr(), 15, 1, 0, 0, 0, 0, 0, 0) as HRESULT; // Activate
    if hr < 0 { return Err(hr); }
    let port = Arc::new(port);
    Ok((0..groups).map(|i| (i, channel_block(&port, i + 1))).collect())
}

#[derive(Default)]
struct Playback {
    audio_paths_enabled: bool,
    ports: Vec<Arc<ComPtr>>,
    routes: HashMap<u32, ChannelBlock>,
    clock: Option<Arc<ComPtr>>,
    tempos: Vec<TempoAnchor>,
    default_path: Option<Arc<ComPtr>>,
    graph: Option<Arc<ComPtr>>,
    segments: Vec<PlayingSegment>,
}

struct PerfInner {
    inited: bool,
    dmusic: usize,
    dsound: usize,
    playback: Playback,
    prepare_time_ms: u32,
    bumper_length_ms: u32,
    master_tempo: f32,
    master_volume: i32,
    master_groove: i8,
    time_offset_100ns: i64,
    notif_handle: usize,
    notif_types: Vec<Guid>,
    pmsgs: HashMap<usize, MessageEntry>,
}

impl PerfInner {
    // At 120 BPM, a quarter note lasts 5,000,000 reference-clock units.
    fn music_ticks(&self, time: i64) -> f64 {
        let tempos = &self.playback.tempos;
        let next = tempos.partition_point(|t| t.reference <= time);
        let anchor = &tempos[next.saturating_sub(1)];
        let delta = time.saturating_sub(anchor.reference);
        anchor.music + delta as f64 * DMUS_PPQ as f64 * anchor.factor as f64 / 5_000_000.0
    }

    fn reference_to_music(&self, time: i64) -> i32 {
        self.music_ticks(time).round() as i32
    }

    fn music_to_reference(&self, music: i32) -> i64 {
        let tempos = &self.playback.tempos;
        let next = tempos.partition_point(|t| t.music <= music as f64);
        let anchor = &tempos[next.saturating_sub(1)];
        let delta = (music as f64 - anchor.music) * 5_000_000.0 / (DMUS_PPQ as f64 * anchor.factor as f64);
        anchor.reference.saturating_add(delta as i64)
    }

    fn resolve_time(&self, time: i64, flags: u32, now: i32) -> Result<i32, HRESULT> {
        if time == 0 {
            Ok(now)
        } else if flags & DMUS_SEGF_REFTIME != 0 {
            Ok(self.reference_to_music(time))
        } else {
            i32::try_from(time).map_err(|_| E_INVALIDARG)
        }
    }

    fn take_all_refs(&mut self) -> (Vec<*mut c_void>, Playback) {
        let mut refs = Vec::new();
        if self.dmusic != 0 { refs.push(self.dmusic as *mut c_void); self.dmusic = 0; }
        if self.dsound != 0 { refs.push(self.dsound as *mut c_void); self.dsound = 0; }
        self.inited = false;
        self.time_offset_100ns = 0;
        (refs, std::mem::take(&mut self.playback))
    }
}

impl Drop for PerfInner {
    fn drop(&mut self) {
        let (refs, _playback) = self.take_all_refs();
        unsafe {
            for p in refs {
                safe_com_release(p);
            }
        }
    }
}

static PERF_VTBL: OnceLock<[usize; 53]> = OnceLock::new();

fn perf_vtbl() -> *const usize {
    register_vtable_once(&PERF_VTBL, || {
        [
            perf_qi as *const () as usize,
            com_add_ref::<Mutex<PerfInner>> as *const () as usize,
            com_release::<Mutex<PerfInner>> as *const () as usize,
            perf_init as *const () as usize,
            perf_play_segment as *const () as usize,
            perf_stop as *const () as usize,
            perf_get_segment_state as *const () as usize,
            perf_set_prepare_time as *const () as usize,
            perf_get_prepare_time as *const () as usize,
            perf_set_bumper_length as *const () as usize,
            perf_get_bumper_length as *const () as usize,
            perf_send_pmsg as *const () as usize,
            perf_music_to_ref_time as *const () as usize,
            perf_ref_to_music_time as *const () as usize,
            perf_is_playing as *const () as usize,
            perf_get_time as *const () as usize,
            perf_alloc_pmsg as *const () as usize,
            perf_free_pmsg as *const () as usize,
            perf_get_graph as *const () as usize,
            perf_set_graph as *const () as usize,
            perf_set_notification_handle as *const () as usize,
            perf_get_notification_pmsg as *const () as usize,
            perf_add_notification_type as *const () as usize,
            perf_remove_notification_type as *const () as usize,
            perf_add_port as *const () as usize,
            perf_remove_port as *const () as usize,
            perf_assign_pchannel_block as *const () as usize,
            perf_assign_pchannel as *const () as usize,
            perf_pchannel_info as *const () as usize,
            perf_download_instrument as *const () as usize,
            perf_invalidate as *const () as usize,
            perf_get_param as *const () as usize,
            perf_set_param as *const () as usize,
            perf_get_global_param as *const () as usize,
            perf_set_global_param as *const () as usize,
            perf_get_latency_time as *const () as usize,
            perf_get_queue_time as *const () as usize,
            perf_adjust_time as *const () as usize,
            perf_close_down as *const () as usize,
            perf_get_resolved_time as *const () as usize,
            perf_midi_to_music as *const () as usize,
            perf_music_to_midi as *const () as usize,
            perf_time_to_rhythm as *const () as usize,
            perf_rhythm_to_time as *const () as usize,
            perf_init_audio as *const () as usize,
            perf_play_segment_ex as *const () as usize,
            perf_stop_ex as *const () as usize,
            perf_clone_pmsg as *const () as usize,
            perf_create_audio_path as *const () as usize,
            perf_create_standard_audio_path as *const () as usize,
            perf_set_default_audio_path as *const () as usize,
            perf_get_default_audio_path as *const () as usize,
            perf_get_param_ex as *const () as usize,
        ]
    })
}

pub(crate) unsafe fn create_performance_qi(riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    let inner = Mutex::new(PerfInner {
        inited: false,
        dmusic: 0,
        dsound: 0,
        playback: Playback::default(),
        prepare_time_ms: 1000,
        bumper_length_ms: 50,
        master_tempo: 1.0,
        master_volume: 0,
        master_groove: 0,
        time_offset_100ns: 0,
        notif_handle: 0,
        notif_types: Vec::new(),
        pmsgs: HashMap::new(),
    });
    let obj = ComObj::new(perf_vtbl(), inner);
    let hr = perf_qi(obj, riid, ppv);
    com_release(obj);
    hr
}

unsafe extern "win64" fn perf_qi(
    this: *mut ComObj<Mutex<PerfInner>>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(
        this,
        riid,
        ppv,
        &[IID_IDirectMusicPerformance, IID_IDirectMusicPerformance2, IID_IDirectMusicPerformance8],
    )
}

unsafe fn read_clock(clock: &ComPtr) -> Result<i64, HRESULT> {
    let mut now = 0i64;
    let hr = call_slot(clock.as_ptr(), 3, &mut now as *mut i64 as u64, 0, 0, 0, 0, 0, 0) as HRESULT;
    if hr < 0 { Err(hr) } else { Ok(now) }
}

// GetTime can call a guest-provided clock. Pin it without holding the
// performance lock across guest code. Release expired states and paths only
// after unlocking, including on a reentrant CloseDown.
unsafe fn with_performance_time<T>(
    this: *mut ComObj<Mutex<PerfInner>>,
    f: impl FnOnce(&mut PerfInner, i64, i32) -> T,
) -> Result<T, HRESULT> {
    let clock = {
        let st = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
        st.playback.clock.clone().ok_or(DMUS_E_NO_MASTER_CLOCK)?
    };
    let raw_time = read_clock(&clock)?;
    let mut st = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
    if !st.playback.clock.as_ref().is_some_and(|c| Arc::ptr_eq(c, &clock)) {
        return Err(DMUS_E_NO_MASTER_CLOCK);
    }
    let time = raw_time.saturating_add(st.time_offset_100ns);
    let now = st.reference_to_music(time);
    let result = f(&mut st, time, now);
    let finished: Vec<_> = st.playback.segments.extract_if(.., |s| s.end <= i64::from(now)).collect();
    drop(st);
    drop(finished);
    Ok(result)
}

unsafe extern "win64" fn perf_init(
    this: *mut ComObj<Mutex<PerfInner>>,
    pp_dmusic: *mut *mut c_void,
    p_dsound: *mut c_void,
    _hwnd: usize,
) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    if (*this).inner.lock().unwrap_or_else(|e| e.into_inner()).inited {
        return DMUS_E_ALREADY_INITED;
    }
    let existing = if pp_dmusic.is_null() { ptr::null_mut() } else { pp_dmusic.read_unaligned() };
    let dm = if let Some(dm) = ComPtr::retain(existing) {
        dm
    } else {
        let mut dm = ptr::null_mut();
        let hr = create_dmusic_qi(&IID_IDirectMusic8, &mut dm);
        if hr < 0 { return hr; }
        let Some(dm) = ComPtr::from_raw(dm) else { return E_FAIL; };
        dm
    };
    // IDirectMusic::GetMasterClock supplies the same time base that the
    // application sees, including when it installed an external clock.
    let mut clock = ptr::null_mut();
    let hr = call_slot(dm.as_ptr(), 7, 0, &mut clock as *mut *mut c_void as u64, 0, 0, 0, 0, 0) as HRESULT;
    if hr < 0 { return hr; }
    let Some(clock) = ComPtr::from_raw(clock) else { return DMUS_E_NO_MASTER_CLOCK; };
    let origin = match read_clock(&clock) {
        Ok(time) => time,
        Err(hr) => return hr,
    };
    let ds = ComPtr::retain(p_dsound);
    let output = (!pp_dmusic.is_null() && existing.is_null()).then(|| dm.clone());
    let mut st = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
    if st.inited { return DMUS_E_ALREADY_INITED; }
    st.dmusic = dm.into_raw() as usize;
    st.dsound = ds.map_or(0, |p| p.into_raw() as usize);
    st.playback.clock = Some(Arc::new(clock));
    st.playback.tempos = vec![TempoAnchor { reference: origin, music: 0.0, factor: st.master_tempo }];
    st.inited = true;
    if let Some(dm) = output { pp_dmusic.write_unaligned(dm.into_raw()); }
    S_OK
}

unsafe extern "win64" fn perf_init_audio(
    this: *mut ComObj<Mutex<PerfInner>>,
    pp_dmusic: *mut *mut c_void,
    pp_dsound: *mut *mut c_void,
    hwnd: usize,
    dw_default_path_type: u32,
    dw_pchannel_count: u32,
    _dw_flags: u32,
    _p_params: *mut DmusAudioParams,
) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    if (*this).inner.lock().unwrap_or_else(|e| e.into_inner()).inited {
        return DMUS_E_ALREADY_INITED;
    }
    // Prepare all requested outputs before committing the performance. An
    // invalid path or failing DirectSound creation must leave Init retryable.
    let (path, routes) = if dw_default_path_type == 0 {
        (None, HashMap::new())
    } else {
        match standard_audio_path(dw_default_path_type, dw_pchannel_count, false) {
            Ok((path, routes)) => (Some(Arc::new(path)), routes),
            Err(hr) => return hr,
        }
    };
    let existing_ds = if pp_dsound.is_null() { ptr::null_mut() } else { pp_dsound.read_unaligned() };
    let new_ds = if !pp_dsound.is_null() && existing_ds.is_null() {
        let mut ds = ptr::null_mut();
        let hr = crate::misc::dsound::DirectSoundCreate8(ptr::null(), &mut ds, ptr::null_mut());
        if hr < 0 { return hr; }
        let Some(ds) = ComPtr::from_raw(ds) else { return E_FAIL; };
        Some(ds)
    } else {
        None
    };
    let ds = new_ds.as_ref().map_or(existing_ds, ComPtr::as_ptr);
    let hr = perf_init(this, pp_dmusic, ds, hwnd);
    if hr < 0 { return hr; }
    let mut st = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
    st.playback.audio_paths_enabled = true;
    let old_routes = std::mem::replace(&mut st.playback.routes, routes);
    let old_path = std::mem::replace(&mut st.playback.default_path, path);
    if let Some(ds) = new_ds { pp_dsound.write_unaligned(ds.into_raw()); }
    drop(st);
    drop((old_routes, old_path));
    S_OK
}

unsafe extern "win64" fn perf_play_segment(
    this: *mut ComObj<Mutex<PerfInner>>,
    p_segment: *mut c_void,
    dw_flags: u32,
    i64_start_time: i64,
    pp_seg_state: *mut *mut c_void,
) -> HRESULT {
    perf_play_segment_ex(
        this,
        p_segment,
        ptr::null(),
        ptr::null_mut(),
        dw_flags,
        i64_start_time,
        pp_seg_state,
        ptr::null_mut(),
        ptr::null_mut(),
    )
}

unsafe fn queried_interface(object: *mut c_void, iid: &Guid) -> Result<ComPtr, HRESULT> {
    let mut result = ptr::null_mut();
    let hr = com_call_qi(object, iid, &mut result);
    if hr < 0 { return Err(hr); }
    ComPtr::from_raw(result).ok_or(E_NOINTERFACE)
}

struct SegmentTiming {
    start_point: i32,
    repeats: u32,
    duration: i64,
}

unsafe fn segment_timing(segment: *mut c_void) -> Result<SegmentTiming, HRESULT> {
    // IDirectMusicSegment::GetStartPoint, GetLength, GetLoopPoints and
    // GetRepeats. Use the vtable for both native and guest segments.
    let (mut start, mut length, mut loop_start, mut loop_end, mut repeats) = (0i32, 0i32, 0i32, 0i32, 0u32);
    for (slot, p, q) in [
        (22, &mut start as *mut i32 as u64, 0),
        (3, &mut length as *mut i32 as u64, 0),
        (24, &mut loop_start as *mut i32 as u64, &mut loop_end as *mut i32 as u64),
        (5, &mut repeats as *mut u32 as u64, 0),
    ] {
        let hr = call_slot(segment, slot, p, q, 0, 0, 0, 0, 0) as HRESULT;
        if hr < 0 { return Err(hr); }
    }
    if loop_end == 0 { loop_end = length; }
    if start < 0 || start > length
        || (repeats != 0 && (loop_start < 0 || loop_start >= loop_end || loop_end > length))
    {
        return Err(E_INVALIDARG);
    }
    // The final iteration continues to the segment end. The initial
    // iteration starts at the seek position, subsequent ones at loop_start.
    let mut duration = i64::from(length - start);
    if repeats == u32::MAX {
        duration = i64::MAX;
    } else if repeats != 0 {
        duration += i64::from(repeats) * i64::from(loop_end - loop_start);
    }
    Ok(SegmentTiming { start_point: start, repeats, duration })
}

unsafe extern "win64" fn perf_play_segment_ex(
    this: *mut ComObj<Mutex<PerfInner>>,
    p_source: *mut c_void,
    pwz_seg_name: *const u16,
    p_transition: *mut c_void,
    dw_flags: u32,
    i64_start_time: i64,
    pp_seg_state: *mut *mut c_void,
    p_from: *mut c_void,
    p_audiopath: *mut c_void,
) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    if !pp_seg_state.is_null() { write_null_out(pp_seg_state); }
    if p_source.is_null() { return E_POINTER; }
    if !pwz_seg_name.is_null() {
        log::warn!("DirectMusic PlaySegmentEx cannot select a named song segment");
        return E_NOTIMPL;
    }
    if !p_transition.is_null() || !p_from.is_null() {
        log::warn!("DirectMusic PlaySegmentEx cannot compose a transition between segments");
        return E_NOTIMPL;
    }
    let unsupported = dw_flags & !(DMUS_SEGF_DEFAULT | DMUS_SEGF_REFTIME | DMUS_SEGF_SECONDARY | DMUS_SEGF_CONTROL);
    if unsupported != 0 {
        log::warn!("DirectMusic PlaySegmentEx unsupported scheduling flags {unsupported:#x}");
        return E_NOTIMPL;
    }
    let segment = match queried_interface(p_source, &IID_IDirectMusicSegment) {
        Ok(seg) => seg,
        Err(hr) => return hr,
    };
    let timing = match segment_timing(segment.as_ptr()) {
        Ok(timing) => timing,
        Err(hr) => return hr,
    };
    let explicit_path = if p_audiopath.is_null() {
        None
    } else {
        match queried_interface(p_audiopath, &IID_IDirectMusicAudioPath) {
            Ok(ap) => Some(Arc::new(ap)),
            Err(hr) => return hr,
        }
    };
    let (clock, start) = match with_performance_time(this, |st, _, now| {
        st.resolve_time(i64_start_time, dw_flags, now).map(|time| (st.playback.clock.clone(), time))
    }) {
        Ok(Ok(values)) => values,
        Ok(Err(hr)) | Err(hr) => return hr,
    };
    let state = create_segment_state(segment.as_ptr(), timing.repeats, start, timing.start_point);
    let Some(state) = ComPtr::from_raw(state) else { return E_OUTOFMEMORY; };
    let output = (!pp_seg_state.is_null()).then(|| state.clone());
    let mut st = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
    if !matches!((&st.playback.clock, &clock), (Some(a), Some(b)) if Arc::ptr_eq(a, b)) {
        return DMUS_E_NO_MASTER_CLOCK;
    }
    let path = explicit_path.or_else(|| st.playback.default_path.clone());
    st.playback.segments.push(PlayingSegment {
        segment: segment.as_usize(),
        state: Arc::new(state),
        path,
        start,
        end: i64::from(start).saturating_add(timing.duration),
        secondary: dw_flags & DMUS_SEGF_SECONDARY != 0,
        control: dw_flags & DMUS_SEGF_CONTROL != 0,
    });
    if let Some(state) = output { pp_seg_state.write_unaligned(state.into_raw()); }
    S_OK
}

unsafe extern "win64" fn perf_stop(
    this: *mut ComObj<Mutex<PerfInner>>,
    p_segment: *mut c_void,
    p_seg_state: *mut c_void,
    mt_time: i32,
    dw_flags: u32,
) -> HRESULT {
    let object = if p_seg_state.is_null() { p_segment } else { p_seg_state };
    perf_stop_ex(this, object, i64::from(mt_time), dw_flags & !DMUS_SEGF_REFTIME)
}

unsafe extern "win64" fn perf_stop_ex(
    this: *mut ComObj<Mutex<PerfInner>>,
    object: *mut c_void,
    stop_time: i64,
    flags: u32,
) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    enum Target {
        All,
        Segment(ComPtr),
        State(ComPtr),
        Path(ComPtr),
    }
    let target = if object.is_null() {
        Target::All
    } else if let Ok(segment) = queried_interface(object, &IID_IDirectMusicSegment) {
        Target::Segment(segment)
    } else if let Ok(state) = queried_interface(object, &IID_IDirectMusicSegmentState) {
        Target::State(state)
    } else {
        match queried_interface(object, &IID_IDirectMusicAudioPath) {
            Ok(path) => Target::Path(path),
            Err(hr) => return hr,
        }
    };
    let unsupported = flags & !(DMUS_SEGF_REFTIME | DMUS_SEGF_DEFAULT);
    if unsupported != 0 {
        log::warn!("DirectMusic StopEx unsupported scheduling flags {unsupported:#x}");
        return E_NOTIMPL;
    }
    with_performance_time(this, |st, _, now| {
        let when = match st.resolve_time(stop_time, flags, now) {
            Ok(time) => i64::from(time),
            Err(hr) => return hr,
        };
        for entry in &mut st.playback.segments {
            let matches = match &target {
                Target::All => true,
                Target::Segment(seg) => entry.segment == seg.as_usize(),
                Target::State(state) => entry.state.as_usize() == state.as_usize(),
                Target::Path(path) => entry.path.as_ref().is_some_and(|p| p.as_usize() == path.as_usize()),
            };
            if matches { entry.end = entry.end.min(when); }
        }
        S_OK
    }).unwrap_or_else(|hr| hr)
}

unsafe extern "win64" fn perf_get_segment_state(
    this: *mut ComObj<Mutex<PerfInner>>,
    pp_seg_state: *mut *mut c_void,
    mt_time: i32,
) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    if pp_seg_state.is_null() { return E_POINTER; }
    write_null_out(pp_seg_state);
    let found = with_performance_time(this, |st, _, now| {
        st.playback.segments.iter().rev().find(|s| {
            !s.secondary && i64::from(now) < s.end
                && (mt_time == 0 || (s.start <= mt_time && i64::from(mt_time) < s.end))
        }).map(|s| s.state.clone())
    });
    match found {
        Ok(Some(state)) => {
            safe_com_addref(state.as_ptr());
            pp_seg_state.write_unaligned(state.as_ptr());
            S_OK
        }
        Ok(None) | Err(DMUS_E_NO_MASTER_CLOCK) => DMUS_E_NOT_FOUND,
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn perf_set_prepare_time(this: *mut ComObj<Mutex<PerfInner>>, ms: u32) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    (*this).inner.lock().unwrap_or_else(|e| e.into_inner()).prepare_time_ms = ms;
    S_OK
}
unsafe extern "win64" fn perf_get_prepare_time(this: *mut ComObj<Mutex<PerfInner>>, p: *mut u32) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    if p.is_null() { return E_POINTER; }
    ptr::write_unaligned(p, (*this).inner.lock().unwrap_or_else(|e| e.into_inner()).prepare_time_ms);
    S_OK
}
unsafe extern "win64" fn perf_set_bumper_length(this: *mut ComObj<Mutex<PerfInner>>, ms: u32) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    (*this).inner.lock().unwrap_or_else(|e| e.into_inner()).bumper_length_ms = ms;
    S_OK
}
unsafe extern "win64" fn perf_get_bumper_length(this: *mut ComObj<Mutex<PerfInner>>, p: *mut u32) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    if p.is_null() { return E_POINTER; }
    ptr::write_unaligned(p, (*this).inner.lock().unwrap_or_else(|e| e.into_inner()).bumper_length_ms);
    S_OK
}
// Wine 12.0-rc2 include/dmusici.h, pack(8). PMsg buffers always hold at
// least a complete header. Caller-provided interface references transfer to
// the message and are released by FreePMsg or DMUS_S_FREE.
struct PerfMessage(Vec<u8>);

struct MessageEntry {
    allocation: Arc<PerfMessage>,
    // A tool can clone the current message, but cannot recursively free
    // or send the same allocation while ProcessPMsg is running.
    sending: bool,
}

impl PerfMessage {
    fn interfaces(&self) -> [*mut c_void; 3] {
        let msg = self.0.as_ptr().cast::<DmusPmsg>();
        unsafe {
            [
                ptr::addr_of!((*msg).p_tool).read_unaligned(),
                ptr::addr_of!((*msg).p_graph).read_unaligned(),
                ptr::addr_of!((*msg).punk_user).read_unaligned(),
            ]
        }
    }
}

impl Drop for PerfMessage {
    fn drop(&mut self) {
        for interface in self.interfaces() {
            unsafe { safe_com_release(interface); }
        }
    }
}

#[repr(C)]
struct WavePmsg {
    header: DmusPmsg,
    start_offset: i64,
    duration: i64,
    offset: i32,
    volume: i32,
    pitch: i32,
    flags: u8,
}

const _: () = assert!(std::mem::size_of::<DmusPmsg>() == 72);
const _: () = assert!(std::mem::size_of::<WavePmsg>() == 104);
const IID_DS_BUFFER: Guid = crate::com::guid("279afa85-4981-11ce-a521-0020af0be560");
const DMUS_PMSGT_WAVE: u32 = 0x0c;
const DMUS_PMSGF_REFTIME: u32 = 1;
const DMUS_PMSGF_MUSICTIME: u32 = 2;
const DMUS_PMSGF_TOOL_IMMEDIATE: u32 = 4;
const DMUS_PMSGF_TOOL_QUEUE: u32 = 8;
const DMUS_PMSGF_TOOL_ATTIME: u32 = 0x10;
const DMUS_PMSGF_DX8: u32 = 0x80;
const DMUS_PMSGF_DELIVERY: u32 = DMUS_PMSGF_TOOL_IMMEDIATE | DMUS_PMSGF_TOOL_QUEUE | DMUS_PMSGF_TOOL_ATTIME;

unsafe fn deliver_immediate_pmsg(
    this: *mut ComObj<Mutex<PerfInner>>,
    msg: *mut DmusPmsg,
    capacity: usize,
) -> HRESULT {
    let timing = DMUS_PMSGF_REFTIME | DMUS_PMSGF_MUSICTIME;
    let mut visited = HashSet::new();
    loop {
        // A tool may stamp the next tool, edit the flags, or alter dwSize.
        // Revalidate the buffer at every step of immediate delivery.
        let header = msg.read_unaligned();
        let cb = header.dw_size as usize;
        if cb < std::mem::size_of::<DmusPmsg>() || cb > capacity || header.dw_flags & timing == 0 {
            return E_INVALIDARG;
        }
        let delivery = header.dw_flags & DMUS_PMSGF_DELIVERY;
        if delivery.count_ones() > 1 { return E_INVALIDARG; }
        let unsupported = header.dw_flags & !(timing | DMUS_PMSGF_TOOL_IMMEDIATE | DMUS_PMSGF_DX8);
        if unsupported != 0 {
            log::warn!("DirectMusic SendPMsg unsupported delivery flags {unsupported:#x}");
            return E_NOTIMPL;
        }
        if header.p_tool.is_null() {
            if header.dw_type != DMUS_PMSGT_WAVE {
                log::warn!("DirectMusic SendPMsg unsupported message type {:#x}", header.dw_type);
                return DMUS_E_TYPE_UNSUPPORTED;
            }
            if cb < std::mem::size_of::<WavePmsg>() { return E_INVALIDARG; }
            let hr = deliver_wave_pmsg(msg.cast::<WavePmsg>().read_unaligned());
            return if hr < 0 { hr } else { DMUS_S_FREE };
        }
        if !visited.insert(header.p_tool as usize) {
            log::warn!("DirectMusic immediate tool requeued a message in a cycle");
            return E_FAIL;
        }
        // Wine supplies both timestamps before handing the PMsg to a tool.
        let hr = if header.dw_flags & DMUS_PMSGF_MUSICTIME == 0 {
            perf_ref_to_music_time(this, header.rt_time, ptr::addr_of_mut!((*msg).mt_time))
        } else if header.dw_flags & DMUS_PMSGF_REFTIME == 0 {
            let mt = if header.mt_time == -1 { 0 } else { header.mt_time };
            perf_music_to_ref_time(this, mt, ptr::addr_of_mut!((*msg).rt_time))
        } else {
            S_OK
        };
        if hr < 0 { return hr; }
        ptr::addr_of_mut!((*msg).dw_flags).write_unaligned(header.dw_flags | timing | DMUS_PMSGF_TOOL_IMMEDIATE);
        // StampPMsg releases the current message's tool. Retain it until
        // IDirectMusicTool::ProcessPMsg (slot 7) returns, outside all locks.
        let Some(tool) = ComPtr::retain(header.p_tool) else { return E_POINTER; };
        let hr = call_slot(tool.as_ptr(), 7, this as u64, msg as u64, 0, 0, 0, 0, 0) as HRESULT;
        if hr != DMUS_S_REQUEUE { return hr; }
    }
}

unsafe fn deliver_wave_pmsg(wave: WavePmsg) -> HRESULT {
    if wave.start_offset < 0 || wave.duration < 0 { return E_INVALIDARG; }
    if wave.flags != 0 || wave.pitch != 0 || wave.volume != 0 || wave.offset != 0 {
        log::warn!("DirectMusic wave PMsg cannot apply playback modifiers");
        return E_NOTIMPL;
    }
    let buffer = match queried_interface(wave.header.punk_user, &IID_DS_BUFFER) {
        Ok(buffer) => buffer,
        Err(hr) => return hr,
    };
    // IDirectSoundBuffer::GetFormat. Allow the full WAVEFORMATEXTENSIBLE
    // size and use the two fields common to all WAVEFORMATEX variants.
    let mut format = [0u8; 40];
    let hr = call_slot(buffer.as_ptr(), 5, format.as_mut_ptr() as u64, format.len() as u64, 0, 0, 0, 0, 0) as HRESULT;
    if hr < 0 { return hr; }
    let rate = format.as_ptr().add(4).cast::<u32>().read_unaligned();
    let align = format.as_ptr().add(12).cast::<u16>().read_unaligned();
    if rate == 0 || align == 0 { return E_INVALIDARG; }
    let frames = wave.start_offset as u128 * u128::from(rate) / 10_000_000;
    let Ok(position) = u32::try_from(frames * u128::from(align)) else { return E_INVALIDARG; };
    if wave.duration != 0 {
        // A one-shot buffer naturally stops at its end. A shorter duration
        // needs a timed stop, which immediate delivery cannot guarantee.
        let mut caps = [20u32, 0, 0, 0, 0]; // DSBCAPS with dwSize
        let hr = call_slot(buffer.as_ptr(), 3, caps.as_mut_ptr() as u64, 0, 0, 0, 0, 0, 0) as HRESULT;
        if hr < 0 { return hr; }
        let Some(remaining) = caps[2].checked_sub(position) else { return E_INVALIDARG; };
        if remaining == 0 { return E_INVALIDARG; }
        let duration_frames = wave.duration as u128 * u128::from(rate) / 10_000_000;
        if duration_frames * u128::from(align) < u128::from(remaining) {
            log::warn!("DirectMusic wave PMsg requires a timed stop before the buffer ends");
            return E_NOTIMPL;
        }
    }
    // Stop, seek in whole sample frames, then Play. Do not replay from the
    // previous position after a failed seek.
    for (slot, arg) in [(18, 0), (13, u64::from(position)), (12, 0)] {
        let hr = call_slot(buffer.as_ptr(), slot, arg, 0, 0, 0, 0, 0, 0) as HRESULT;
        if hr < 0 { return hr; }
    }
    S_OK
}

unsafe extern "win64" fn perf_send_pmsg(this: *mut ComObj<Mutex<PerfInner>>, p_pmsg: *mut DmusPmsg) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    if p_pmsg.is_null() { return E_POINTER; }
    let key = p_pmsg as usize;
    let message = {
        let mut st = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
        if st.playback.clock.is_none() { return DMUS_E_NO_MASTER_CLOCK; }
        let Some(entry) = st.pmsgs.get_mut(&key) else { return E_INVALIDARG; };
        if entry.sending { return DMUS_E_ALREADY_SENT; }
        entry.sending = true;
        entry.allocation.clone()
    };
    let hr = deliver_immediate_pmsg(this, p_pmsg, message.0.len());
    {
        let mut st = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
        if hr == DMUS_S_FREE {
            st.pmsgs.remove(&key);
        } else if let Some(entry) = st.pmsgs.get_mut(&key) {
            entry.sending = false;
        }
    }
    // Dropping the final allocation can invoke guest Release. S_OK from
    // a tool means it retained the message, DMUS_S_FREE returns it here.
    drop(message);
    if hr == DMUS_S_FREE { S_OK } else { hr }
}

unsafe extern "win64" fn perf_music_to_ref_time(
    this: *mut ComObj<Mutex<PerfInner>>,
    mt_time: i32,
    prt_time: *mut i64,
) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    if prt_time.is_null() { return E_POINTER; }
    prt_time.write_unaligned(0);
    let st = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
    if st.playback.clock.is_none() { return DMUS_E_NO_MASTER_CLOCK; }
    prt_time.write_unaligned(st.music_to_reference(mt_time));
    S_OK
}
unsafe extern "win64" fn perf_ref_to_music_time(
    this: *mut ComObj<Mutex<PerfInner>>,
    rt_time: i64,
    pmt_time: *mut i32,
) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    if pmt_time.is_null() { return E_POINTER; }
    pmt_time.write_unaligned(0);
    let st = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
    if st.playback.clock.is_none() { return DMUS_E_NO_MASTER_CLOCK; }
    pmt_time.write_unaligned(st.reference_to_music(rt_time));
    S_OK
}
unsafe extern "win64" fn perf_is_playing(
    this: *mut ComObj<Mutex<PerfInner>>,
    p_segment: *mut c_void,
    p_seg_state: *mut c_void,
) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    with_performance_time(this, |st, _, now| {
        if p_segment.is_null() && p_seg_state.is_null() { return E_POINTER; }
        let playing = st.playback.segments.iter().any(|s| {
            s.start <= now && i64::from(now) < s.end
                && (s.segment == p_segment as usize || s.state.as_usize() == p_seg_state as usize)
        });
        if playing { S_OK } else { S_FALSE }
    }).unwrap_or_else(|hr| hr)
}
unsafe extern "win64" fn perf_get_time(
    this: *mut ComObj<Mutex<PerfInner>>,
    prt_now: *mut i64,
    pmt_now: *mut i32,
) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    match with_performance_time(this, |_, rt, mt| (rt, mt)) {
        Ok((rt, mt)) => {
            if !prt_now.is_null() { prt_now.write_unaligned(rt); }
            if !pmt_now.is_null() { pmt_now.write_unaligned(mt); }
            S_OK
        }
        Err(hr) => hr,
    }
}
unsafe extern "win64" fn perf_alloc_pmsg(
    this: *mut ComObj<Mutex<PerfInner>>,
    cb: u32,
    pp_pmsg: *mut *mut DmusPmsg,
) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    if pp_pmsg.is_null() { return E_POINTER; }
    write_null_out(pp_pmsg);
    let min_sz = std::mem::size_of::<DmusPmsg>();
    if (cb as usize) < min_sz || cb > 1024 * 1024 {
        return E_INVALIDARG;
    }
    let mut buf = vec![0u8; cb as usize];
    buf[0..4].copy_from_slice(&cb.to_le_bytes());
    let address = buf.as_mut_ptr() as usize;
    let message = Arc::new(PerfMessage(buf));
    let entry = MessageEntry { allocation: message, sending: false };
    (*this).inner.lock().unwrap_or_else(|e| e.into_inner()).pmsgs.insert(address, entry);
    pp_pmsg.write_unaligned(address as *mut DmusPmsg);
    S_OK
}

unsafe extern "win64" fn perf_free_pmsg(this: *mut ComObj<Mutex<PerfInner>>, p_pmsg: *mut DmusPmsg) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    if p_pmsg.is_null() { return E_POINTER; }
    let key = p_pmsg as usize;
    let message = {
        let mut st = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
        match st.pmsgs.get(&key) {
            Some(entry) if entry.sending => return DMUS_E_CANNOT_FREE,
            None => return E_INVALIDARG,
            Some(_) => st.pmsgs.remove(&key),
        }
    };
    drop(message);
    S_OK
}

unsafe extern "win64" fn perf_clone_pmsg(
    this: *mut ComObj<Mutex<PerfInner>>,
    p_src: *mut DmusPmsg,
    pp_copy: *mut *mut DmusPmsg,
) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    if p_src.is_null() || pp_copy.is_null() { return E_POINTER; }
    // Pin a local allocation across guest AddRef. External PMsg structures
    // are also accepted, as in IDirectMusicPerformance8::ClonePMsg.
    let source = {
        let st = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
        st.pmsgs.get(&(p_src as usize)).map(|entry| entry.allocation.clone())
    };
    if source.is_none() && crate::kernel32::memory::IsBadReadPtr(p_src.cast(), 4) != 0 {
        return E_POINTER;
    }
    let cb = p_src.cast::<u32>().read_unaligned() as usize;
    if !(std::mem::size_of::<DmusPmsg>()..=1024 * 1024).contains(&cb)
        || source.as_ref().is_some_and(|msg| cb > msg.0.len())
    {
        return E_INVALIDARG;
    }
    if source.is_none() && crate::kernel32::memory::IsBadReadPtr(p_src.cast(), cb) != 0 {
        return E_POINTER;
    }
    let mut bytes = vec![0u8; cb];
    ptr::copy_nonoverlapping(p_src.cast::<u8>(), bytes.as_mut_ptr(), cb);
    let address = bytes.as_mut_ptr() as usize;
    let copy = Arc::new(PerfMessage(bytes));
    for interface in copy.interfaces() { safe_com_addref(interface); }
    let entry = MessageEntry { allocation: copy, sending: false };
    (*this).inner.lock().unwrap_or_else(|e| e.into_inner()).pmsgs.insert(address, entry);
    pp_copy.write_unaligned(address as *mut DmusPmsg);
    S_OK
}

unsafe extern "win64" fn perf_get_graph(this: *mut ComObj<Mutex<PerfInner>>, pp: *mut *mut c_void) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    if pp.is_null() { return E_POINTER; }
    write_null_out(pp);
    let graph = (*this).inner.lock().unwrap_or_else(|e| e.into_inner()).playback.graph.clone();
    let Some(graph) = graph else { return DMUS_E_NOT_FOUND; };
    safe_com_addref(graph.as_ptr());
    pp.write_unaligned(graph.as_ptr());
    S_OK
}
unsafe extern "win64" fn perf_set_graph(this: *mut ComObj<Mutex<PerfInner>>, p: *mut c_void) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    let graph = ComPtr::retain(p).map(Arc::new);
    let old = {
        let mut st = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::replace(&mut st.playback.graph, graph)
    };
    drop(old);
    S_OK
}
unsafe extern "win64" fn perf_set_notification_handle(
    this: *mut ComObj<Mutex<PerfInner>>,
    h_notif: usize,
    _rt_min: i64,
) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    (*this).inner.lock().unwrap_or_else(|e| e.into_inner()).notif_handle = h_notif;
    S_OK
}
unsafe extern "win64" fn perf_get_notification_pmsg(
    this: *mut ComObj<Mutex<PerfInner>>,
    pp: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    if pp.is_null() { return E_POINTER; }
    write_null_out(pp);
    S_FALSE
}
unsafe extern "win64" fn perf_add_notification_type(this: *mut ComObj<Mutex<PerfInner>>, rguid: *const Guid) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    let Some(g) = read_guid(rguid) else { return E_POINTER; };
    let mut st = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
    if !st.notif_types.contains(&g) { st.notif_types.push(g); }
    S_OK
}
unsafe extern "win64" fn perf_remove_notification_type(this: *mut ComObj<Mutex<PerfInner>>, rguid: *const Guid) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    let Some(g) = read_guid(rguid) else { return E_POINTER; };
    let mut st = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
    st.notif_types.retain(|x| *x != g);
    S_OK
}
unsafe extern "win64" fn perf_add_port(this: *mut ComObj<Mutex<PerfInner>>, p_port: *mut c_void) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    {
        let st = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
        if !st.inited { return DMUS_E_NOT_INIT; }
        if st.playback.audio_paths_enabled { return DMUS_E_AUDIOPATHS_IN_USE; }
    }
    // Do not call a guest AddRef or Release while holding the performance lock.
    let port = ComPtr::retain(p_port).map(Arc::new);
    let routes = if port.is_none() {
        match default_routes(1, 2) {
            Ok(routes) => Some(routes),
            Err(hr) => return hr,
        }
    } else {
        None
    };
    let mut st = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
    if !st.inited { return DMUS_E_NOT_INIT; }
    if st.playback.audio_paths_enabled { return DMUS_E_AUDIOPATHS_IN_USE; }
    if let Some(port) = port { st.playback.ports.push(port); }
    if let Some(routes) = routes {
        let old = std::mem::replace(&mut st.playback.routes, routes);
        drop(st);
        drop(old);
    }
    S_OK
}

unsafe extern "win64" fn perf_remove_port(this: *mut ComObj<Mutex<PerfInner>>, p_port: *mut c_void) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    let mut st = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
    if st.playback.audio_paths_enabled { return DMUS_E_AUDIOPATHS_IN_USE; }
    if p_port.is_null() { return E_POINTER; }
    let Some(i) = st.playback.ports.iter().position(|p| p.as_ptr() == p_port) else {
        return DMUS_E_NOT_FOUND;
    };
    let removed = st.playback.ports.remove(i);
    drop(st);
    drop(removed);
    S_OK
}

unsafe extern "win64" fn perf_assign_pchannel_block(
    this: *mut ComObj<Mutex<PerfInner>>,
    dw_block: u32,
    p_port: *mut c_void,
    dw_group: u32,
) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    if p_port.is_null() { return E_POINTER; }
    // Native tests reserve the highest two blocks for special PChannels.
    if dw_block >= u32::MAX / 16 - 1 { return E_INVALIDARG; }
    if (*this).inner.lock().unwrap_or_else(|e| e.into_inner()).playback.audio_paths_enabled {
        return DMUS_E_AUDIOPATHS_IN_USE;
    }
    let Some(port) = ComPtr::retain(p_port).map(Arc::new) else { return E_POINTER; };
    let mut st = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
    if st.playback.audio_paths_enabled { return DMUS_E_AUDIOPATHS_IN_USE; }
    let old = st.playback.routes.insert(dw_block, channel_block(&port, dw_group));
    drop(st);
    drop(old);
    S_OK
}

unsafe extern "win64" fn perf_assign_pchannel(
    this: *mut ComObj<Mutex<PerfInner>>,
    dw_pchannel: u32,
    p_port: *mut c_void,
    dw_group: u32,
    dw_mchannel: u32,
) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    if p_port.is_null() { return E_POINTER; }
    if (*this).inner.lock().unwrap_or_else(|e| e.into_inner()).playback.audio_paths_enabled {
        return DMUS_E_AUDIOPATHS_IN_USE;
    }
    let Some(port) = ComPtr::retain(p_port).map(Arc::new) else { return E_POINTER; };
    let mut st = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
    if st.playback.audio_paths_enabled { return DMUS_E_AUDIOPATHS_IN_USE; }
    let block = st.playback.routes.entry(dw_pchannel / 16).or_insert_with(|| channel_block(&port, 0));
    let old = std::mem::replace(&mut block[(dw_pchannel % 16) as usize], (port, dw_group, dw_mchannel));
    drop(st);
    drop(old);
    S_OK
}

unsafe extern "win64" fn perf_pchannel_info(
    this: *mut ComObj<Mutex<PerfInner>>,
    dw_pchannel: u32,
    pp_port: *mut *mut c_void,
    pdw_group: *mut u32,
    pdw_mchannel: *mut u32,
) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    if dw_pchannel / 16 == u32::MAX / 16 { return E_INVALIDARG; }
    let (port, group, channel) = {
        let st = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
        let Some(block) = st.playback.routes.get(&(dw_pchannel / 16)) else { return E_INVALIDARG; };
        block[(dw_pchannel % 16) as usize].clone()
    };
    if !pp_port.is_null() {
        safe_com_addref(port.as_ptr());
        pp_port.write_unaligned(port.as_ptr());
    }
    if !pdw_group.is_null() { pdw_group.write_unaligned(group); }
    if !pdw_mchannel.is_null() { pdw_mchannel.write_unaligned(channel); }
    S_OK
}
unsafe extern "win64" fn perf_download_instrument(
    this: *mut ComObj<Mutex<PerfInner>>,
    p_inst: *mut c_void,
    dw_pchannel: u32,
    pp_down_inst: *mut *mut c_void,
    p_note_ranges: *mut c_void,
    dw_num_ranges: u32,
    pp_port: *mut *mut c_void,
    pdw_group: *mut u32,
    pdw_mchannel: *mut u32,
) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    if p_inst.is_null() || pp_down_inst.is_null() { return E_POINTER; }
    let mut port: *mut c_void = ptr::null_mut();
    let mut grp = 0u32;
    let mut mch = 0u32;
    let hr = perf_pchannel_info(this, dw_pchannel, &mut port, &mut grp, &mut mch);
    if hr < 0 { return hr; }
    if port.is_null() { return DMUS_E_NOT_FOUND; }
    // IDirectMusicPort::DownloadInstrument = slot 6
    let dhr = call_slot(
        port,
        6,
        p_inst as u64,
        pp_down_inst as u64,
        p_note_ranges as u64,
        dw_num_ranges as u64,
        0,
        0,
        0,
    ) as HRESULT;
    if !pp_port.is_null() {
        safe_com_addref(port);
        ptr::write_unaligned(pp_port, port);
    }
    if !pdw_group.is_null() { ptr::write_unaligned(pdw_group, grp); }
    if !pdw_mchannel.is_null() { ptr::write_unaligned(pdw_mchannel, mch); }
    safe_com_release(port);
    dhr
}
unsafe extern "win64" fn perf_invalidate(
    this: *mut ComObj<Mutex<PerfInner>>,
    _mt_time: i32,
    _dw_flags: u32,
) -> HRESULT {
    if this.is_null() { E_INVALIDARG } else { S_OK }
}
// The control segment takes precedence. Keep its state alive across a
// guest GetParam/SetParam even if it reenters StopEx or CloseDown.
unsafe fn performance_param(
    this: *mut ComObj<Mutex<PerfInner>>,
    writing: bool,
    operation: impl Fn(*mut c_void) -> HRESULT,
) -> HRESULT {
    let sources = with_performance_time(this, |st, _, now| {
        let active = || st.playback.segments.iter().rev()
            .filter(|s| s.start <= now && i64::from(now) < s.end);
        let control = active().find(|s| s.control);
        let primary = active().find(|s| !s.secondary);
        [control, primary].map(|entry| entry.map(|s| (s.segment, s.state.clone())))
    });
    let sources = match sources {
        Ok(sources) => sources,
        Err(DMUS_E_NO_MASTER_CLOCK) => return DMUS_E_NOT_FOUND,
        Err(hr) => return hr,
    };
    let mut last = None;
    let mut hr = DMUS_E_NOT_FOUND;
    for (segment, _state) in sources.into_iter().flatten() {
        if last == Some(segment) { continue; }
        last = Some(segment);
        hr = operation(segment as *mut c_void);
        if hr >= 0 { break; }
        if writing && !matches!(hr, DMUS_E_TRACK_NOT_FOUND | DMUS_E_NOT_FOUND | DMUS_E_TYPE_UNSUPPORTED) {
            break;
        }
    }
    hr
}

unsafe extern "win64" fn perf_get_param(
    this: *mut ComObj<Mutex<PerfInner>>,
    rguid_type: *const Guid,
    dw_group_bits: u32,
    dw_index: u32,
    mt_time: i32,
    pmt_next: *mut i32,
    p_param: *mut c_void,
) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    if rguid_type.is_null() || p_param.is_null() { return E_POINTER; }
    if !pmt_next.is_null() { pmt_next.write_unaligned(0); }
    performance_param(this, false, |segment| {
        call_slot(segment, 18, rguid_type as u64, dw_group_bits as u64, dw_index as u64,
            mt_time as u64, pmt_next as u64, p_param as u64, 0) as HRESULT
    })
}

unsafe extern "win64" fn perf_set_param(
    this: *mut ComObj<Mutex<PerfInner>>,
    rguid_type: *const Guid,
    dw_group_bits: u32,
    dw_index: u32,
    mt_time: i32,
    p_param: *mut c_void,
) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    if rguid_type.is_null() { return E_POINTER; }
    performance_param(this, true, |segment| {
        call_slot(segment, 19, rguid_type as u64, dw_group_bits as u64, dw_index as u64,
            mt_time as u64, p_param as u64, 0, 0) as HRESULT
    })
}
unsafe extern "win64" fn perf_get_global_param(
    this: *mut ComObj<Mutex<PerfInner>>,
    rguid_type: *const Guid,
    p_param: *mut c_void,
    dw_size: u32,
) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    let Some(g) = read_guid(rguid_type) else { return E_POINTER; };
    if p_param.is_null() { return E_POINTER; }
    let st = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
    if g == GUID_PerfMasterTempo {
        if dw_size < 4 { return E_INVALIDARG; }
        ptr::write_unaligned(p_param as *mut f32, st.master_tempo);
        S_OK
    } else if g == GUID_PerfMasterVolume {
        if dw_size < 4 { return E_INVALIDARG; }
        ptr::write_unaligned(p_param as *mut i32, st.master_volume);
        S_OK
    } else if g == GUID_PerfMasterGrooveLevel {
        if dw_size < 1 { return E_INVALIDARG; }
        ptr::write_unaligned(p_param as *mut i8, st.master_groove);
        S_OK
    } else {
        DMUS_E_TYPE_UNSUPPORTED
    }
}
unsafe extern "win64" fn perf_set_global_param(
    this: *mut ComObj<Mutex<PerfInner>>,
    rguid_type: *const Guid,
    p_param: *const c_void,
    dw_size: u32,
) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    let Some(g) = read_guid(rguid_type) else { return E_POINTER; };
    if p_param.is_null() { return E_POINTER; }
    let mut st = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
    if g == GUID_PerfMasterTempo {
        if dw_size < 4 { return E_INVALIDARG; }
        let v = ptr::read_unaligned(p_param as *const f32);
        if !(0.01..=100.0).contains(&v) { return DMUS_E_OUT_OF_RANGE; }
        if !st.inited || st.master_tempo == v {
            st.master_tempo = v;
            return S_OK;
        }
        drop(st);
        with_performance_time(this, |st, reference, _| {
            let music = st.music_ticks(reference);
            let tempos = &mut st.playback.tempos;
            // AdjustTime can have moved the clock behind an earlier change.
            let keep = tempos.partition_point(|t| t.reference < reference);
            tempos.truncate(keep);
            tempos.push(TempoAnchor { reference, music, factor: v });
            st.master_tempo = v;
            S_OK
        }).unwrap_or_else(|hr| hr)
    } else if g == GUID_PerfMasterVolume {
        if dw_size < 4 { return E_INVALIDARG; }
        st.master_volume = ptr::read_unaligned(p_param as *const i32);
        S_OK
    } else if g == GUID_PerfMasterGrooveLevel {
        if dw_size < 1 { return E_INVALIDARG; }
        st.master_groove = ptr::read_unaligned(p_param as *const i8);
        S_OK
    } else {
        DMUS_E_TYPE_UNSUPPORTED
    }
}
unsafe extern "win64" fn perf_get_latency_time(this: *mut ComObj<Mutex<PerfInner>>, prt: *mut i64) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    if prt.is_null() { return E_POINTER; }
    let mut now = 0;
    let hr = perf_get_time(this, &mut now, ptr::null_mut());
    if hr < 0 { return hr; }
    ptr::write_unaligned(prt, now.saturating_add(500_000)); // +50ms latency
    S_OK
}
unsafe extern "win64" fn perf_get_queue_time(this: *mut ComObj<Mutex<PerfInner>>, prt: *mut i64) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    if prt.is_null() { return E_POINTER; }
    let mut now = 0;
    let hr = perf_get_time(this, &mut now, ptr::null_mut());
    if hr < 0 { return hr; }
    let bumper = (*this).inner.lock().unwrap_or_else(|e| e.into_inner()).bumper_length_ms as i64;
    ptr::write_unaligned(prt, now.saturating_add(bumper * 10_000));
    S_OK
}
unsafe extern "win64" fn perf_adjust_time(this: *mut ComObj<Mutex<PerfInner>>, rt_amount: i64) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    let mut st = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
    st.time_offset_100ns = st.time_offset_100ns.saturating_add(rt_amount);
    S_OK
}
unsafe extern "win64" fn perf_close_down(this: *mut ComObj<Mutex<PerfInner>>) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    let (refs, _playback) = (*this).inner.lock().unwrap_or_else(|e| e.into_inner()).take_all_refs();
    for p in refs {
        safe_com_release(p);
    }
    S_OK
}
unsafe extern "win64" fn perf_get_resolved_time(
    this: *mut ComObj<Mutex<PerfInner>>,
    rt_time: i64,
    prt_resolved: *mut i64,
    _dw_flags: u32,
) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    if prt_resolved.is_null() { return E_POINTER; }
    ptr::write_unaligned(prt_resolved, rt_time);
    S_OK
}
unsafe extern "win64" fn perf_midi_to_music(
    this: *mut ComObj<Mutex<PerfInner>>,
    b_midi: u8,
    _p_chord: *const c_void,
    _b_play_mode: u8,
    _b_chord_level: u8,
    pw_music: *mut u16,
) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    if pw_music.is_null() { return E_POINTER; }
    ptr::write_unaligned(pw_music, b_midi as u16);
    S_OK
}
unsafe extern "win64" fn perf_music_to_midi(
    this: *mut ComObj<Mutex<PerfInner>>,
    w_music: u16,
    _p_chord: *const c_void,
    _b_play_mode: u8,
    _b_chord_level: u8,
    pb_midi: *mut u8,
) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    if pb_midi.is_null() { return E_POINTER; }
    ptr::write_unaligned(pb_midi, (w_music & 0x7F) as u8);
    S_OK
}
unsafe extern "win64" fn perf_time_to_rhythm(
    this: *mut ComObj<Mutex<PerfInner>>,
    mt_time: i32,
    p_time_sig: *const DmusTimeSignature,
    pw_measure: *mut u16,
    pb_beat: *mut u8,
    pb_grid: *mut u8,
    pn_offset: *mut i16,
) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    if p_time_sig.is_null() { return E_POINTER; }
    let ts = ptr::read_unaligned(p_time_sig);
    let beats_per_meas = ts.b_beats_per_measure.max(1) as i32;
    let beat_len = if ts.b_beat == 0 { DMUS_PPQ } else { (DMUS_PPQ * 4) / (ts.b_beat as i32) };
    let grids_per_beat = ts.w_grids_per_beat.max(1) as i32;
    let grid_len = (beat_len / grids_per_beat).max(1);
    let meas_len = beat_len * beats_per_meas;
    let rel = mt_time.saturating_sub(ts.mt_time).max(0);
    let measure = (rel / meas_len) as u16;
    let rem_m = rel % meas_len;
    let beat = (rem_m / beat_len) as u8;
    let rem_b = rem_m % beat_len;
    let grid = (rem_b / grid_len) as u8;
    let offset = (rem_b % grid_len) as i16;
    if !pw_measure.is_null() { ptr::write_unaligned(pw_measure, measure); }
    if !pb_beat.is_null() { ptr::write_unaligned(pb_beat, beat); }
    if !pb_grid.is_null() { ptr::write_unaligned(pb_grid, grid); }
    if !pn_offset.is_null() { ptr::write_unaligned(pn_offset, offset); }
    S_OK
}
unsafe extern "win64" fn perf_rhythm_to_time(
    this: *mut ComObj<Mutex<PerfInner>>,
    w_measure: u16,
    b_beat: u8,
    b_grid: u8,
    n_offset: i16,
    p_time_sig: *const DmusTimeSignature,
    pmt_time: *mut i32,
) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    if p_time_sig.is_null() || pmt_time.is_null() { return E_POINTER; }
    let ts = ptr::read_unaligned(p_time_sig);
    let beats_per_meas = ts.b_beats_per_measure.max(1) as i32;
    let beat_len = if ts.b_beat == 0 { DMUS_PPQ } else { (DMUS_PPQ * 4) / (ts.b_beat as i32) };
    let grids_per_beat = ts.w_grids_per_beat.max(1) as i32;
    let grid_len = (beat_len / grids_per_beat).max(1);
    let mt = ts.mt_time
        + (w_measure as i32) * beats_per_meas * beat_len
        + (b_beat as i32) * beat_len
        + (b_grid as i32) * grid_len
        + (n_offset as i32);
    ptr::write_unaligned(pmt_time, mt);
    S_OK
}
// Decode a single zero-based port and buffer assignment from a DMAP form.
// Reject truncated, duplicate or multi-port configurations before changing
// the live routing table. See Wine 12.0-rc2 dlls/dmime/audiopath.c.
fn audio_path_config(data: &[u8]) -> Result<(u32, u32), HRESULT> {
    const INVALID: HRESULT = DMUS_E_AUDIOPATHS_NOT_VALID;
    fn find_chunk<'a>(
        mut bytes: &'a [u8], id: &[u8; 4], form: Option<&[u8; 4]>,
    ) -> Result<Option<&'a [u8]>, HRESULT> {
        let mut found = None;
        while !bytes.is_empty() {
            if bytes.len() < 8 { return Err(INVALID); }
            let size = u32::from_le_bytes(bytes[4..8].try_into().unwrap()) as usize;
            let payload = bytes.get(8..8 + size).ok_or(INVALID)?;
            if &bytes[..4] == id {
                let candidate = match form {
                    Some(kind) => payload.strip_prefix(kind.as_slice()),
                    None => Some(payload),
                };
                if let Some(value) = candidate {
                    if found.replace(value).is_some() { return Err(INVALID); }
                }
            }
            bytes = bytes.get(8 + size + (size & 1)..).ok_or(INVALID)?;
        }
        Ok(found)
    }
    fn chunk<'a>(bytes: &'a [u8], id: &[u8; 4], form: Option<&[u8; 4]>) -> Result<&'a [u8], HRESULT> {
        find_chunk(bytes, id, form)?.ok_or(INVALID)
    }
    let root = chunk(data, b"RIFF", Some(b"DMAP"))?;
    let ports = chunk(root, b"LIST", Some(b"pcsl"))?;
    let port = chunk(ports, b"LIST", Some(b"pcfl"))?;
    let header = chunk(port, b"pcfh", None)?;
    if header.len() != 28 || header[16..20] != [0; 4] || header[24..28] != [0; 4] {
        return Err(INVALID);
    }
    let port_id = Guid::from_bytes(header[..16].try_into().unwrap());
    if port_id != Guid::ZERO && port_id != crate::misc::dmusic::common::CLSID_DirectMusicSynth {
        return Err(INVALID);
    }
    // Only default synth parameters are handled by the standard paths.
    if let Some(params) = find_chunk(port, b"pprh", None)? {
        if !matches!(params.len(), 32 | 36) || params[4..8] != [0; 4] { return Err(INVALID); }
    }
    let count = u32::from_le_bytes(header[20..24].try_into().unwrap());
    let mappings = chunk(port, b"LIST", Some(b"pchl"))?;
    let assignment = chunk(mappings, b"pchh", None)?;
    if count == 0 || assignment.len() < 16 || assignment[..8] != header[16..24]
        || assignment[12..16] != [0; 4]
    {
        return Err(INVALID);
    }
    let buffers = u32::from_le_bytes(assignment[8..12].try_into().unwrap()) as usize;
    let (ids, remainder) = assignment[16..].as_chunks::<16>();
    if !remainder.is_empty() || ids.len() != buffers { return Err(INVALID); }
    let stereo = crate::com::guid("186cc545-db29-11d3-9bd1-0080c7150a74").to_bytes();
    let mono = crate::com::guid("186cc547-db29-11d3-9bd1-0080c7150a74").to_bytes();
    let dry = crate::com::guid("186cc546-db29-11d3-9bd1-0080c7150a74").to_bytes();
    let reverb = crate::com::guid("186cc541-db29-11d3-9bd1-0080c7150a74").to_bytes();
    let path_type = match ids {
        [id] if *id == stereo => 8,
        [id] if *id == mono => 7,
        [id] if *id == dry => 6,
        [a, b] if (*a == stereo && *b == reverb) || (*a == reverb && *b == stereo) => 1,
        _ => return Err(INVALID),
    };
    Ok((path_type, count))
}

unsafe extern "win64" fn perf_create_audio_path(
    this: *mut ComObj<Mutex<PerfInner>>,
    source: *mut c_void,
    f_activate: i32,
    pp_new_path: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    if pp_new_path.is_null() || source.is_null() { return E_POINTER; }
    if !(*this).inner.lock().unwrap_or_else(|e| e.into_inner()).playback.audio_paths_enabled {
        return DMUS_E_AUDIOPATH_INACTIVE;
    }
    write_null_out(pp_new_path);
    let object = match queried_interface(source, &IID_IDirectMusicObject) {
        Ok(obj) => obj,
        Err(hr) => return hr,
    };
    let mut desc = DmusObjectDesc::default();
    let hr = call_slot(object.as_ptr(), 3, &mut desc as *mut DmusObjectDesc as u64, 0, 0, 0, 0, 0, 0) as HRESULT;
    if hr < 0 { return hr; }
    if desc.guid_class != CLSID_DirectMusicAudioPathConfig { return E_INVALIDARG; }
    let persist = match queried_interface(source, &IID_IPersistStream) {
        Ok(obj) => obj,
        Err(hr) => return hr,
    };
    let stream = crate::misc::dmusic::common::create_memory_istream(Vec::new());
    let Some(stream) = ComPtr::from_raw(stream) else { return E_OUTOFMEMORY; };
    let hr = call_slot(persist.as_ptr(), 6, stream.as_usize() as u64, 0, 0, 0, 0, 0, 0) as HRESULT;
    if hr < 0 { return hr; }
    let hr = call_slot(stream.as_ptr(), 5, 0, 0, 0, 0, 0, 0, 0) as HRESULT;
    if hr < 0 { return hr; }
    let config = match read_istream_all(stream.as_ptr()) {
        Ok(data) => data,
        Err(hr) => return hr,
    };
    let (path_type, count) = match audio_path_config(&config) {
        Ok(params) => params,
        Err(hr) => return hr,
    };
    perf_create_standard_audio_path(this, path_type, count, f_activate, pp_new_path)
}

unsafe fn standard_audio_path(
    path_type: u32, count: u32, active: bool,
) -> Result<(ComPtr, HashMap<u32, ChannelBlock>), HRESULT> {
    let channels = match path_type {
        1 | 8 => 2, // shared stereo plus reverb or dynamic stereo
        6 | 7 => 1, // dynamic 3D or mono
        _ => return Err(E_INVALIDARG),
    };
    let groups = count.div_ceil(16).max(1);
    let routes = default_routes(groups, channels)?;
    let mut path = ptr::null_mut();
    let hr = create_audiopath_qi(path_type, groups * 16, active, &IID_IDirectMusicAudioPath, &mut path);
    if hr < 0 { return Err(hr); }
    let path = ComPtr::from_raw(path).ok_or(E_OUTOFMEMORY)?;
    // The freshly created native path owns its original port even when a
    // later CreateStandardAudioPath installs different performance routes.
    let native = path.as_ptr().cast::<DmAudioPathObj>();
    (*native).state.lock().unwrap_or_else(|e| e.into_inner()).port =
        routes.get(&0).map(|first| first[0].0.clone());
    Ok((path, routes))
}

unsafe extern "win64" fn perf_create_standard_audio_path(
    this: *mut ComObj<Mutex<PerfInner>>,
    dw_type: u32,
    dw_pchannel_count: u32,
    f_activate: i32,
    pp_new_path: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    if pp_new_path.is_null() { return E_POINTER; }
    if !(*this).inner.lock().unwrap_or_else(|e| e.into_inner()).playback.audio_paths_enabled {
        return DMUS_E_AUDIOPATH_INACTIVE;
    }
    write_null_out(pp_new_path);
    let (path, routes) = match standard_audio_path(dw_type, dw_pchannel_count, f_activate != 0) {
        Ok(values) => values,
        Err(hr) => return hr,
    };
    let mut st = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
    if !st.playback.audio_paths_enabled { return DMUS_E_AUDIOPATH_INACTIVE; }
    let old = std::mem::replace(&mut st.playback.routes, routes);
    pp_new_path.write_unaligned(path.into_raw());
    drop(st);
    drop(old);
    S_OK
}
unsafe extern "win64" fn perf_set_default_audio_path(
    this: *mut ComObj<Mutex<PerfInner>>,
    p_ap: *mut c_void,
) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    if !(*this).inner.lock().unwrap_or_else(|e| e.into_inner()).playback.audio_paths_enabled {
        return DMUS_E_AUDIOPATH_INACTIVE;
    }
    let path = ComPtr::retain(p_ap).map(Arc::new);
    let old = {
        let mut st = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
        if !st.playback.audio_paths_enabled { return DMUS_E_AUDIOPATH_INACTIVE; }
        std::mem::replace(&mut st.playback.default_path, path)
    };
    drop(old);
    S_OK
}
unsafe extern "win64" fn perf_get_default_audio_path(
    this: *mut ComObj<Mutex<PerfInner>>,
    pp_ap: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    if pp_ap.is_null() { return E_POINTER; }
    let ap = {
        let st = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
        if !st.playback.audio_paths_enabled { return DMUS_E_AUDIOPATH_INACTIVE; }
        st.playback.default_path.clone()
    };
    write_null_out(pp_ap);
    if let Some(ap) = ap {
        safe_com_addref(ap.as_ptr());
        pp_ap.write_unaligned(ap.as_ptr());
    }
    S_OK
}
unsafe extern "win64" fn perf_get_param_ex(
    this: *mut ComObj<Mutex<PerfInner>>,
    rguid_type: *const Guid,
    dw_track_id: u32,
    dw_group_bits: u32,
    dw_index: u32,
    mt_time: i32,
    pmt_next: *mut i32,
    p_param: *mut c_void,
) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    if rguid_type.is_null() || p_param.is_null() { return E_POINTER; }
    if dw_track_id != 0 { return DMUS_E_TRACK_NOT_FOUND; }
    perf_get_param(this, rguid_type, dw_group_bits, dw_index, mt_time, pmt_next, p_param)
}

// ---------------------------------------------------------------------------
// DLL exports
// ---------------------------------------------------------------------------

const SUPPORTED_CLSIDS: &[Guid] = &[
    CLSID_DirectMusicPerformance,
    CLSID_DirectMusicSegment,
    CLSID_DirectMusicSegmentState,
    CLSID_DirectMusicGraph,
    CLSID_DirectMusicAudioPathConfig,
    CLSID_DirectMusicSong,
    CLSID_DirectMusicTempoTrack,
    CLSID_DirectMusicSeqTrack,
    CLSID_DirectMusicSysExTrack,
    CLSID_DirectMusicTimeSigTrack,
    CLSID_DirectMusicParamControlTrack,
    CLSID_DirectMusicMarkerTrack,
    CLSID_DirectMusicLyricsTrack,
    CLSID_DirectMusicSegTriggerTrack,
    CLSID_DirectMusicWaveTrack,
];

pub(crate) unsafe fn create_dmime_instance(
    clsid: Guid,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if clsid == CLSID_DirectMusicPerformance {
        create_performance_qi(riid, ppv)
    } else if clsid == CLSID_DirectMusicSegment {
        create_segment_qi(riid, ppv)
    } else if clsid == CLSID_DirectMusicSegmentState {
        let ss = create_segment_state(ptr::null_mut(), 0, -1, 0);
        let hr = crate::com::com_call_qi(ss, riid, ppv);
        safe_com_release(ss);
        hr
    } else if clsid == CLSID_DirectMusicGraph {
        create_graph_qi(riid, ppv)
    } else if clsid == CLSID_DirectMusicAudioPathConfig {
        create_audiopath_qi(1, 64, false, riid, ppv)
    } else if clsid == CLSID_DirectMusicSong {
        create_simple_dmobj_qi(CLSID_DirectMusicSong, riid, ppv)
    } else if SUPPORTED_CLSIDS.contains(&clsid) {
        create_dmus_track_qi(clsid, riid, ppv)
    } else {
        CLASS_E_CLASSNOTAVAILABLE
    }
}

pub unsafe extern "win64" fn DllGetClassObject(
    rclsid: *const Guid,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    dmus_get_class_object(rclsid, riid, ppv, SUPPORTED_CLSIDS, create_dmime_instance)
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
    use crate::com::{com_call_release, IID_IClassFactory};

    use std::sync::atomic::{AtomicI64, AtomicUsize};

    // Drive the public IDirectMusic8::SetExternalMasterClock path without
    // sleeping or depending on elapsed wall time. Use a nonzero epoch larger
    // than 32 bits to catch truncation in reference-time starts and stops.
    const EPOCH: i64 = 10_000_000_000;
    const BEAT: i64 = 5_000_000;

    struct TestClock {
        time: AtomicI64,
        close_on_get: AtomicUsize,
    }

    unsafe extern "win64" fn clock_qi(
        this: *mut ComObj<TestClock>,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        qi_helper(this, iid, out, &[crate::misc::dmusic::common::IID_IReferenceClock])
    }

    unsafe extern "win64" fn clock_time(this: *mut ComObj<TestClock>, out: *mut i64) -> HRESULT {
        let clock = &(*this).inner;
        let close = clock.close_on_get.swap(0, Ordering::AcqRel);
        if close != 0 {
            perf_close_down(close as *mut ComObj<Mutex<PerfInner>>);
        }
        let time = clock.time.load(Ordering::Acquire);
        if time == i64::MIN { return E_FAIL; }
        out.write_unaligned(time);
        S_OK
    }

    unsafe fn test_objects() -> (ComPtr, ComPtr, ComPtr, ComPtr) {
        static VTBL: OnceLock<[usize; 4]> = OnceLock::new();
        let table = register_vtable_once(&VTBL, || [
            clock_qi as *const () as usize,
            com_add_ref::<TestClock> as *const () as usize,
            com_release::<TestClock> as *const () as usize,
            clock_time as *const () as usize,
        ]);
        let clock = ComObj::new(table, TestClock {
            time: AtomicI64::new(EPOCH),
            close_on_get: AtomicUsize::new(0),
        });
        let mut dm = ptr::null_mut();
        let mut perf = ptr::null_mut();
        let mut seg = ptr::null_mut();
        assert_eq!(create_dmusic_qi(&IID_IDirectMusic8, &mut dm), S_OK);
        assert_eq!(call_slot(dm, 12, clock as u64, 0, 0, 0, 0, 0, 0) as HRESULT, S_OK);
        assert_eq!(create_performance_qi(&IID_IDirectMusicPerformance8, &mut perf), S_OK);
        assert_eq!(create_segment_qi(&IID_IDirectMusicSegment8, &mut seg), S_OK);
        (
            ComPtr::from_raw(perf).unwrap(),
            ComPtr::from_raw(dm).unwrap(),
            ComPtr::from_raw(seg).unwrap(),
            ComPtr::from_raw(clock.cast()).unwrap(),
        )
    }

    unsafe fn init(perf: &ComPtr, dm: &ComPtr) -> HRESULT {
        let mut supplied = dm.as_ptr();
        let hr = call_slot(perf.as_ptr(), 3, &mut supplied as *mut *mut c_void as u64, 0, 0, 0, 0, 0, 0);
        assert_eq!(supplied, dm.as_ptr());
        hr as HRESULT
    }

    #[test]
    fn performance_uses_master_clock_and_propagates_clock_failures() {
        unsafe {
            let (perf, dm, _seg, clock) = test_objects();
            let this = perf.as_ptr().cast();
            let clock = &(*clock.as_ptr().cast::<ComObj<TestClock>>()).inner;
            let mut data = [u64::MAX; 3];
            let rt = data.as_mut_ptr().cast::<u8>().add(1).cast::<i64>();
            let mt = data.as_mut_ptr().cast::<u8>().add(11).cast::<i32>();
            assert_eq!(perf_is_playing(this, ptr::null_mut(), ptr::null_mut()), DMUS_E_NO_MASTER_CLOCK);
            assert_eq!(perf_music_to_ref_time(this, 0, rt), DMUS_E_NO_MASTER_CLOCK);
            assert_eq!(perf_ref_to_music_time(this, 0, mt), DMUS_E_NO_MASTER_CLOCK);
            assert_eq!((rt.read_unaligned(), mt.read_unaligned()), (0, 0));

            clock.time.store(i64::MIN, Ordering::Release);
            assert_eq!(init(&perf, &dm), E_FAIL);
            clock.time.store(EPOCH, Ordering::Release);
            assert_eq!(init(&perf, &dm), S_OK);
            assert_eq!(init(&perf, &dm), DMUS_E_ALREADY_INITED);
            assert_eq!(perf_is_playing(this, ptr::null_mut(), ptr::null_mut()), E_POINTER);
            assert_eq!(perf_music_to_ref_time(this, DMUS_PPQ, rt), S_OK);
            assert_eq!(rt.read_unaligned(), EPOCH + BEAT);
            assert_eq!(perf_ref_to_music_time(this, EPOCH - BEAT, mt), S_OK);
            assert_eq!(mt.read_unaligned(), -DMUS_PPQ);
            clock.time.store(EPOCH + BEAT / 2, Ordering::Release);
            assert_eq!(perf_get_time(this, rt, mt), S_OK);
            assert_eq!((rt.read_unaligned(), mt.read_unaligned()), (EPOCH + BEAT / 2, DMUS_PPQ / 2));
            assert_eq!(data[0] & 0xff, 0xff);
            assert_eq!(data[1] >> 56, 0xff);

            clock.time.store(i64::MIN, Ordering::Release);
            assert_eq!(perf_is_playing(this, ptr::null_mut(), ptr::null_mut()), E_FAIL);
            clock.time.store(EPOCH + BEAT * 2, Ordering::Release);
            clock.close_on_get.store(perf.as_usize(), Ordering::Release);
            assert_eq!(perf_get_time(this, rt, mt), DMUS_E_NO_MASTER_CLOCK);
            assert_eq!(perf_is_playing(this, ptr::null_mut(), ptr::null_mut()), DMUS_E_NO_MASTER_CLOCK);
            assert_eq!(init(&perf, &dm), S_OK);
            assert_eq!(perf_get_time(this, rt, mt), S_OK);
            assert_eq!((rt.read_unaligned(), mt.read_unaligned()), (EPOCH + BEAT * 2, 0));
        }
    }

    #[test]
    fn changing_master_tempo_preserves_elapsed_time_and_scheduled_stops() {
        unsafe {
            let (perf, dm, seg, clock) = test_objects();
            let this = perf.as_ptr().cast();
            let clock = &(*clock.as_ptr().cast::<ComObj<TestClock>>()).inner;
            let set_tempo = |tempo: f32| {
                perf_set_global_param(this, &GUID_PerfMasterTempo, (&tempo as *const f32).cast(), 4)
            };
            assert_eq!(init(&perf, &dm), S_OK);
            assert_eq!(perf_play_segment(this, seg.as_ptr(), 0, 0, ptr::null_mut()), S_OK);
            assert_eq!(perf_stop_ex(this, seg.as_ptr(), i64::from(2 * DMUS_PPQ), 0), S_OK);
            clock.time.store(EPOCH + BEAT, Ordering::Release);
            assert_eq!(set_tempo(f32::NAN), DMUS_E_OUT_OF_RANGE);
            assert_eq!(set_tempo(0.0), DMUS_E_OUT_OF_RANGE);
            assert_eq!(set_tempo(101.0), DMUS_E_OUT_OF_RANGE);
            assert_eq!(set_tempo(2.0), S_OK);
            let mut music = 0;
            assert_eq!(perf_get_time(this, ptr::null_mut(), &mut music), S_OK);
            assert_eq!(music, DMUS_PPQ);
            let mut reference = 0;
            assert_eq!(perf_music_to_ref_time(this, DMUS_PPQ / 2, &mut reference), S_OK);
            assert_eq!(reference, EPOCH + BEAT / 2);
            assert_eq!(perf_music_to_ref_time(this, 2 * DMUS_PPQ, &mut reference), S_OK);
            assert_eq!(reference, EPOCH + BEAT * 3 / 2);
            assert_eq!(perf_is_playing(this, seg.as_ptr(), ptr::null_mut()), S_OK);
            clock.time.store(reference, Ordering::Release);
            assert_eq!(perf_is_playing(this, seg.as_ptr(), ptr::null_mut()), S_FALSE);
            assert_eq!(set_tempo(0.5), S_OK);
            assert_eq!(perf_ref_to_music_time(this, reference + BEAT * 2, &mut music), S_OK);
            assert_eq!(music, DMUS_PPQ * 3);
        }
    }

    #[test]
    fn init_play_and_scheduled_segment_states_have_distinct_bindings() {
        unsafe {
            let (perf, dm, seg, _clock) = test_objects();
            let segment = seg.as_ptr().cast();
            assert_eq!(seg_set_start_point(segment, 50), S_OK);
            assert_eq!(seg_set_repeats(segment, 3), S_OK);
            let mut raw = ptr::null_mut();
            assert_eq!(seg_init_play(segment, &mut raw, perf.as_ptr(), 0), S_OK);
            let empty = ComPtr::from_raw(raw).unwrap();
            let state = empty.as_ptr().cast();
            assert_eq!(segstate_get_segment(state, &mut raw), DMUS_E_NOT_FOUND);
            assert!(raw.is_null());
            let mut time = 0;
            assert_eq!(segstate_get_start_time(state, &mut time), S_OK);
            assert_eq!(time, -1);
            assert_eq!(segstate_get_start_point(state, &mut time), S_OK);
            assert_eq!(time, 0);
            let mut repeats = u32::MAX;
            assert_eq!(segstate_get_repeats(state, &mut repeats), S_OK);
            assert_eq!(repeats, 0);

            assert_eq!(init(&perf, &dm), S_OK);
            assert_eq!(perf_play_segment(perf.as_ptr().cast(), seg.as_ptr(), 0, 20, &mut raw), S_OK);
            let scheduled = ComPtr::from_raw(raw).unwrap();
            assert_ne!(scheduled.as_ptr(), empty.as_ptr());
            assert_eq!(segstate_get_segment(scheduled.as_ptr().cast(), &mut raw), S_OK);
            assert_eq!(raw, seg.as_ptr());
            com_call_release(raw);
            assert_eq!(segstate_get_start_time(scheduled.as_ptr().cast(), &mut time), S_OK);
            assert_eq!(time, 20);
            assert_eq!(segstate_get_start_point(scheduled.as_ptr().cast(), &mut time), S_OK);
            assert_eq!(time, 50);
            assert_eq!(segstate_get_repeats(scheduled.as_ptr().cast(), &mut repeats), S_OK);
            assert_eq!(repeats, 3);
        }
    }

    unsafe fn tempo_track() -> ComPtr {
        let mut raw = ptr::null_mut();
        assert_eq!(create_dmus_track_qi(CLSID_DirectMusicTempoTrack,
            &crate::misc::dmusic::common::IID_IDirectMusicTrack, &mut raw), S_OK);
        ComPtr::from_raw(raw).unwrap()
    }

    #[test]
    fn tempo_track_loads_relative_times_and_rejects_bad_chunks_atomically() {
        use crate::misc::dmusic::common::{
            create_memory_istream, DmusTempoParam, DMUS_E_UNSUPPORTED_STREAM, GUID_TempoParam,
        };
        unsafe {
            let track = tempo_track();
            let persist = track.query_interface(&IID_IPersistStream).unwrap();
            let load = |bytes| {
                let stream = ComPtr::from_raw(create_memory_istream(bytes)).unwrap();
                call_slot(persist.as_ptr(), 5, stream.as_usize() as u64, 0, 0, 0, 0, 0, 0) as HRESULT
            };
            let mut chunk = b"tetr".to_vec();
            chunk.extend_from_slice(&36u32.to_le_bytes());
            chunk.extend_from_slice(&16u32.to_le_bytes());
            for (time, tempo) in [(100i32, 80.0f64), (300, 40.0)] {
                chunk.extend_from_slice(&time.to_le_bytes());
                chunk.extend_from_slice(&[0; 4]);
                chunk.extend_from_slice(&tempo.to_le_bytes());
            }
            assert_eq!(load(chunk.clone()), S_OK);
            let mut bad = chunk.clone();
            bad[8] = 12;
            assert_eq!(load(bad), DMUS_E_UNSUPPORTED_STREAM);
            assert_eq!(load(chunk[..chunk.len() - 1].to_vec()), E_FAIL);
            bad = chunk.clone();
            bad[20..28].copy_from_slice(&f64::NAN.to_le_bytes());
            assert_eq!(load(bad), DMUS_E_OUT_OF_RANGE);

            let mut storage = [0xabu8; 24];
            let out = storage.as_mut_ptr().add(1).cast::<DmusTempoParam>();
            let next = storage.as_mut_ptr().add(19).cast::<i32>();
            for (query, relative, bpm, following) in [
                (0, 100, 80.0, 100), (100, 0, 80.0, 200), (299, -199, 80.0, 1),
                (300, 0, 40.0, 0), (400, -100, 40.0, 0),
            ] {
                assert_eq!(call_slot(track.as_ptr(), 7, &GUID_TempoParam as *const Guid as u64,
                    query as u64, next as u64, out as u64, 0, 0, 0) as HRESULT, S_OK);
                let value = out.read_unaligned();
                assert_eq!((value.mt_time, value.dbl_tempo, next.read_unaligned()),
                    (relative, bpm, following));
            }
            assert_eq!((storage[0], storage[17], storage[23]), (0xab, 0xab, 0xab));
            assert_eq!(&storage[5..9], &[0xab; 4]); // Win64 padding
        }
    }

    #[test]
    fn tempo_track_persists_edits_and_stays_dirty_on_short_write() {
        use crate::misc::dmusic::common::{
            create_memory_istream, DmusTempoParam, DMUS_E_CANNOTREAD, DMUS_E_CANNOTWRITE,
            GUID_TempoParam,
        };

        unsafe extern "win64" fn stream_qi(
            this: *mut ComObj<()>, iid: *const Guid, out: *mut *mut c_void,
        ) -> HRESULT {
            qi_helper(this, iid, out, &[crate::com::IID_ISequentialStream])
        }

        unsafe extern "win64" fn bad_read(
            _: *mut ComObj<()>, _: *mut u8, size: u32, count: *mut u32,
        ) -> HRESULT {
            count.write_unaligned(size + 1);
            S_OK
        }

        unsafe extern "win64" fn short_write(
            _: *mut ComObj<()>, _: *const u8, size: u32, count: *mut u32,
        ) -> HRESULT {
            count.write_unaligned(size - 1);
            S_OK
        }

        unsafe {
            static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
            let table = register_vtable_once(&VTBL, || [
                stream_qi as *const () as usize,
                com_add_ref::<()> as *const () as usize,
                com_release::<()> as *const () as usize,
                bad_read as *const () as usize,
                short_write as *const () as usize,
            ]);
            let bad_stream = ComPtr::from_raw(ComObj::new(table, ()).cast()).unwrap();
            let track = tempo_track();
            let persist = track.query_interface(&IID_IPersistStream).unwrap();
            let dirty = || call_slot(persist.as_ptr(), 4, 0, 0, 0, 0, 0, 0, 0) as HRESULT;
            let save = |stream: &ComPtr, clear| {
                call_slot(persist.as_ptr(), 6, stream.as_usize() as u64, clear, 0, 0, 0, 0, 0) as HRESULT
            };
            let param = DmusTempoParam { mt_time: 0, dbl_tempo: 97.0 };
            assert_eq!(call_slot(track.as_ptr(), 8, &GUID_TempoParam as *const Guid as u64,
                40, &param as *const DmusTempoParam as u64, 0, 0, 0, 0) as HRESULT, S_OK);
            assert_eq!(read_istream_all(bad_stream.as_ptr()), Err(DMUS_E_CANNOTREAD));
            assert_eq!(save(&bad_stream, 1), DMUS_E_CANNOTWRITE);
            assert_eq!(dirty(), S_OK);
            let stream = ComPtr::from_raw(create_memory_istream(Vec::new())).unwrap();
            assert_eq!(save(&stream, 1), S_OK);
            assert_eq!(dirty(), S_FALSE);
            assert_eq!(call_slot(stream.as_ptr(), 5, 0, 0, 0, 0, 0, 0, 0) as HRESULT, S_OK);
            let data = read_istream_all(stream.as_ptr()).unwrap();
            assert_eq!(data.len(), 28);
            assert_eq!(&data[..4], b"tetr");
            assert_eq!(&data[4..8], &20u32.to_le_bytes());
            assert_eq!(&data[8..12], &16u32.to_le_bytes());
            assert_eq!(&data[12..16], &40i32.to_le_bytes());
            assert_eq!(&data[20..], &97f64.to_le_bytes());

            // An untrusted persistence callback can seek beyond the stream.
            // The next write must fail without allocating an enormous gap.
            assert_eq!(call_slot(stream.as_ptr(), 5, i64::MAX as u64, 0, 0, 0, 0, 0, 0) as HRESULT, S_OK);
            assert_eq!(save(&stream, 0), E_OUTOFMEMORY);
            assert_eq!(call_slot(stream.as_ptr(), 6, u64::MAX, 0, 0, 0, 0, 0, 0) as HRESULT, E_OUTOFMEMORY);
        }
    }

    #[test]
    fn performance_resolves_control_then_primary_track_parameters() {
        use crate::misc::dmusic::common::{DmusTempoParam, GUID_TempoParam};
        unsafe {
            let (perf, dm, primary, _clock) = test_objects();
            let this = perf.as_ptr().cast();
            assert_eq!(init(&perf, &dm), S_OK);
            let mut raw = ptr::null_mut();
            assert_eq!(create_segment_qi(&IID_IDirectMusicSegment, &mut raw), S_OK);
            let control = ComPtr::from_raw(raw).unwrap();
            let track = tempo_track();
            let other = tempo_track();
            let primary_seg = primary.as_ptr().cast();
            assert_eq!(seg_insert_track(primary_seg, track.as_ptr(), 1), S_OK);
            assert_eq!(seg_insert_track(primary_seg, track.as_ptr(), 1), E_FAIL);
            assert_eq!(seg_insert_track(control.as_ptr().cast(), other.as_ptr(), 2), S_OK);
            assert_eq!(perf_play_segment(this, primary.as_ptr(), 0, 0, ptr::null_mut()), S_OK);
            let mut param = DmusTempoParam { mt_time: 0, dbl_tempo: 100.0 };
            let out = (&mut param as *mut DmusTempoParam).cast();
            let get = |group, time| {
                perf_get_param(this, &GUID_TempoParam, group, DMUS_SEG_ALLTRACKS, time, ptr::null_mut(), out)
            };
            assert_eq!(get(1, 0), DMUS_E_NOT_FOUND);
            assert_eq!(perf_set_param(this, &GUID_TempoParam, 1, DMUS_SEG_ALLTRACKS, 0, out), S_OK);
            assert_eq!(perf_play_segment(this, control.as_ptr(), DMUS_SEGF_SECONDARY | DMUS_SEGF_CONTROL,
                0, ptr::null_mut()), S_OK);
            for (time, tempo) in [(50, 90.0), (0, 125.0), (50, 95.0)] {
                param.dbl_tempo = tempo;
                assert_eq!(perf_set_param(this, &GUID_TempoParam, 2, DMUS_SEG_ALLTRACKS, time, out), S_OK);
            }
            assert_eq!(get(u32::MAX, 49), S_OK);
            assert_eq!((param.mt_time, param.dbl_tempo), (-49, 125.0));
            assert_eq!(get(u32::MAX, 50), S_OK);
            assert_eq!((param.mt_time, param.dbl_tempo), (0, 95.0));
            assert_eq!(get(1, 50), S_OK);
            assert_eq!(param.dbl_tempo, 100.0);
            assert_eq!(perf_stop_ex(this, control.as_ptr(), 0, DMUS_SEGF_DEFAULT), S_OK);
            assert_eq!(get(u32::MAX, 50), S_OK);
            assert_eq!(param.dbl_tempo, 100.0);
            assert_eq!(seg_remove_track(primary_seg, track.as_ptr()), S_OK);
            assert_eq!(seg_remove_track(primary_seg, track.as_ptr()), S_FALSE);
            assert_eq!(get(u32::MAX, 0), DMUS_E_TRACK_NOT_FOUND);
        }
    }

    #[test]
    fn is_playing_respects_start_point_repeats_and_end_time() {
        unsafe {
            let (perf, dm, seg, clock) = test_objects();
            let this = perf.as_ptr().cast();
            let clock = &(*clock.as_ptr().cast::<ComObj<TestClock>>()).inner;
            let segment = seg.as_ptr().cast();
            assert_eq!(init(&perf, &dm), S_OK);
            assert_eq!(seg_set_length(segment, 2 * DMUS_PPQ), S_OK);
            assert_eq!(seg_set_start_point(segment, DMUS_PPQ / 4), S_OK);
            assert_eq!(seg_set_start_point(segment, 2 * DMUS_PPQ), DMUS_E_OUT_OF_RANGE);
            assert_eq!(seg_set_loop_points(segment, DMUS_PPQ / 4, DMUS_PPQ / 2), S_OK);
            assert_eq!(seg_set_loop_points(segment, 3, 2), DMUS_E_OUT_OF_RANGE);
            assert_eq!(seg_set_loop_points(segment, 0, 2 * DMUS_PPQ + 1), DMUS_E_OUT_OF_RANGE);
            assert_eq!(seg_set_repeats(segment, 1), S_OK);
            let mut out = [0u64; 2];
            let output = out.as_mut_ptr().cast::<u8>().add(1).cast::<*mut c_void>();
            assert_eq!(perf_play_segment(this, seg.as_ptr(), DMUS_SEGF_REFTIME, EPOCH + BEAT, output), S_OK);
            let state = ComPtr::from_raw(output.read_unaligned()).unwrap();
            let mut value = 0;
            assert_eq!(segstate_get_start_time(state.as_ptr().cast(), &mut value), S_OK);
            assert_eq!(value, DMUS_PPQ);
            assert_eq!(segstate_get_start_point(state.as_ptr().cast(), &mut value), S_OK);
            assert_eq!(value, DMUS_PPQ / 4);
            let mut repeats = 0;
            assert_eq!(segstate_get_repeats(state.as_ptr().cast(), &mut repeats), S_OK);
            assert_eq!(repeats, 1);
            assert_eq!(perf_is_playing(this, seg.as_ptr(), ptr::null_mut()), S_FALSE);

            // This playback retains its snapshot despite later segment edits.
            assert_eq!(seg_set_length(segment, 8 * DMUS_PPQ), S_OK);
            clock.time.store(EPOCH + BEAT, Ordering::Release);
            assert_eq!(perf_is_playing(this, ptr::null_mut(), state.as_ptr()), S_OK);
            assert_eq!(perf_get_segment_state(this, output, 3 * DMUS_PPQ - 1), S_OK);
            assert_eq!(output.read_unaligned(), state.as_ptr());
            com_call_release(output.read_unaligned());
            assert_eq!(perf_get_segment_state(this, output, 3 * DMUS_PPQ), DMUS_E_NOT_FOUND);
            assert!(output.read_unaligned().is_null());
            clock.time.store(EPOCH + 3 * BEAT, Ordering::Release);
            assert_eq!(perf_is_playing(this, seg.as_ptr(), ptr::null_mut()), S_FALSE);
            assert_eq!(ComObj::ref_count(state.as_ptr().cast::<ComObj<Mutex<SegmentStateInner>>>()), 1);
        }
    }

    #[test]
    fn stop_state_takes_precedence_and_stop_ex_queries_the_target() {
        unsafe {
            let (perf, dm, seg, clock) = test_objects();
            let this = perf.as_ptr().cast();
            let clock = &(*clock.as_ptr().cast::<ComObj<TestClock>>()).inner;
            assert_eq!(init(&perf, &dm), S_OK);
            let mut primary = ptr::null_mut();
            let mut secondary = ptr::null_mut();
            assert_eq!(perf_play_segment(this, seg.as_ptr(), 0, 0, &mut primary), S_OK);
            assert_eq!(perf_play_segment(this, seg.as_ptr(), DMUS_SEGF_SECONDARY, 0, &mut secondary), S_OK);
            let first = ComPtr::from_raw(primary).unwrap();
            let second = ComPtr::from_raw(secondary).unwrap();
            let mut selected = ptr::null_mut();
            assert_eq!(perf_get_segment_state(this, &mut selected, 0), S_OK);
            assert_eq!(selected, first.as_ptr());
            com_call_release(selected);

            // Stop takes MUSIC_TIME even if DMUS_SEGF_REFTIME was supplied.
            assert_eq!(perf_stop(this, seg.as_ptr(), first.as_ptr(), DMUS_PPQ, DMUS_SEGF_REFTIME), S_OK);
            assert_eq!(perf_is_playing(this, ptr::null_mut(), first.as_ptr()), S_OK);
            clock.time.store(EPOCH + BEAT, Ordering::Release);
            assert_eq!(perf_is_playing(this, ptr::null_mut(), first.as_ptr()), S_FALSE);
            assert_eq!(perf_is_playing(this, ptr::null_mut(), second.as_ptr()), S_OK);
            assert_eq!(perf_is_playing(this, seg.as_ptr(), first.as_ptr()), S_OK);
            assert_eq!(perf_stop_ex(this, dm.as_ptr(), 0, 0), E_NOINTERFACE);
            assert_eq!(perf_is_playing(this, ptr::null_mut(), second.as_ptr()), S_OK);

            // A distinct IDirectMusicObject pointer for the same segment must match.
            let view = seg.query_interface(&IID_IDirectMusicObject).unwrap();
            assert_ne!(view.as_ptr(), seg.as_ptr());
            assert_eq!(
                call_slot(perf.as_ptr(), 46, view.as_usize() as u64, (EPOCH + 2 * BEAT) as u64,
                    DMUS_SEGF_REFTIME as u64, 0, 0, 0, 0) as HRESULT,
                S_OK
            );
            assert_eq!(perf_is_playing(this, seg.as_ptr(), ptr::null_mut()), S_OK);
            clock.time.store(EPOCH + BEAT * 2, Ordering::Release);
            assert_eq!(perf_is_playing(this, seg.as_ptr(), ptr::null_mut()), S_FALSE);
        }
    }

    #[test]
    fn stop_ex_scopes_paths_and_rejects_unsupported_scheduling() {
        unsafe {
            let (perf, dm, seg, _clock) = test_objects();
            let this = perf.as_ptr().cast();
            let mut supplied = dm.as_ptr();
            assert_eq!(perf_init_audio(this, &mut supplied, ptr::null_mut(), 0, 0, 0, 0, ptr::null_mut()), S_OK);
            let mut ap = ptr::null_mut();
            assert_eq!(create_audiopath_qi(1, 16, true, &IID_IDirectMusicAudioPath, &mut ap), S_OK);
            let path = ComPtr::from_raw(ap).unwrap();
            let mut out = ptr::null_mut();
            assert_eq!(perf_set_default_audio_path(this, path.as_ptr()), S_OK);
            assert_eq!(perf_play_segment(this, seg.as_ptr(), 0, 0, &mut out), S_OK);
            let first = ComPtr::from_raw(out).unwrap();
            assert_eq!(perf_set_default_audio_path(this, ptr::null_mut()), S_OK);
            assert_eq!(perf_play_segment(this, seg.as_ptr(), DMUS_SEGF_SECONDARY, 0, ptr::null_mut()), S_OK);
            assert_eq!(perf_stop_ex(this, path.as_ptr(), 0, 0), S_OK);
            assert_eq!(perf_is_playing(this, ptr::null_mut(), first.as_ptr()), S_FALSE);
            assert_eq!(perf_is_playing(this, seg.as_ptr(), ptr::null_mut()), S_OK);
            assert_eq!(perf_stop_ex(this, ptr::null_mut(), 0, 0x1000), E_NOTIMPL);
            assert_eq!(perf_stop_ex(this, ptr::null_mut(), i64::MAX, 0), E_INVALIDARG);
            assert_eq!(perf_is_playing(this, seg.as_ptr(), ptr::null_mut()), S_OK);
            assert_eq!(perf_stop_ex(this, ptr::null_mut(), 0, 0), S_OK);
            assert_eq!(perf_is_playing(this, seg.as_ptr(), ptr::null_mut()), S_FALSE);
            assert_eq!(perf_play_segment(this, dm.as_ptr(), 0, 0, &mut out), E_NOINTERFACE);
            assert!(out.is_null());
        }
    }

    struct TestTool {
        graph: AtomicUsize,
        delivery: u32,
        disposition: HRESULT,
        calls: AtomicU32,
        copy: AtomicUsize,
    }

    unsafe extern "win64" fn tool_qi(
        this: *mut ComObj<TestTool>,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        qi_helper(this, iid, out, &[crate::misc::dmusic::common::IID_IDirectMusicTool])
    }

    unsafe extern "win64" fn tool_init(this: *mut ComObj<TestTool>, graph: *mut c_void) -> HRESULT {
        (*this).inner.graph.store(graph as usize, Ordering::Release);
        // Reentrant insertion must not publish a half-initialized tool.
        let hr = call_slot(graph, 4, this as u64, 0, 0, 0, 0, 0, 0) as HRESULT;
        if hr == DMUS_E_ALREADY_EXISTS { S_OK } else { E_FAIL }
    }

    unsafe extern "win64" fn tool_delivery(this: *mut ComObj<TestTool>, out: *mut u32) -> HRESULT {
        out.write_unaligned((*this).inner.delivery);
        S_OK
    }

    unsafe extern "win64" fn tool_process(
        this: *mut ComObj<TestTool>,
        perf: *mut c_void,
        msg: *mut DmusPmsg,
    ) -> HRESULT {
        let tool = &(*this).inner;
        tool.calls.fetch_add(1, Ordering::AcqRel);
        if tool.disposition == DMUS_S_REQUEUE {
            let mut copy: *mut DmusPmsg = ptr::null_mut();
            let hr = call_slot(perf, 47, msg as u64, &mut copy as *mut *mut DmusPmsg as u64,
                0, 0, 0, 0, 0) as HRESULT;
            if hr < 0 { return hr; }
            tool.copy.store(copy as usize, Ordering::Release);
            let graph = ptr::addr_of!((*msg).p_graph).read_unaligned();
            let hr = call_slot(graph, 3, msg as u64, 0, 0, 0, 0, 0, 0) as HRESULT;
            if hr < 0 { return hr; }
        }
        tool.disposition
    }

    unsafe fn test_tool(delivery: u32, disposition: HRESULT) -> ComPtr {
        static VTBL: OnceLock<[usize; 9]> = OnceLock::new();
        let table = register_vtable_once(&VTBL, || [
            tool_qi as *const () as usize,
            com_add_ref::<TestTool> as *const () as usize,
            com_release::<TestTool> as *const () as usize,
            tool_init as *const () as usize,
            tool_delivery as *const () as usize,
            0, 0,
            tool_process as *const () as usize,
            0,
        ]);
        let obj = ComObj::new(table, TestTool {
            graph: AtomicUsize::new(0),
            delivery,
            disposition,
            calls: AtomicU32::new(0),
            copy: AtomicUsize::new(0),
        });
        ComPtr::from_raw(obj.cast()).unwrap()
    }

    #[test]
    fn graph_stamp_advances_tools_and_preserves_an_existing_graph() {
        unsafe {
            let mut raw = ptr::null_mut();
            assert_eq!(create_graph_qi(&IID_IDirectMusicGraph, &mut raw), S_OK);
            let graph = ComPtr::from_raw(raw).unwrap();
            let this = graph.as_ptr().cast();
            let first = test_tool(DMUS_PMSGF_TOOL_IMMEDIATE, DMUS_S_FREE);
            let last = test_tool(DMUS_PMSGF_TOOL_ATTIME, DMUS_S_FREE);
            assert_eq!(graph_insert_tool(this, last.as_ptr(), ptr::null(), 0, -1), S_OK);
            let mut channels = [0u8; 5];
            let channel = channels.as_mut_ptr().add(1).cast::<u32>();
            channel.write_unaligned(42);
            assert_eq!(graph_insert_tool(this, first.as_ptr(), channel, 1, -1), S_OK);
            assert_eq!(graph_insert_tool(this, first.as_ptr(), channel, 1, 0), DMUS_E_ALREADY_EXISTS);
            let first_obj = first.as_ptr().cast::<ComObj<TestTool>>();
            assert_eq!((*first_obj).inner.graph.load(Ordering::Acquire), graph.as_usize());
            assert_eq!(ComObj::ref_count(first_obj), 2);
            let mut returned = ptr::null_mut();
            assert_eq!(graph_get_tool(this, 0, &mut returned), S_OK);
            assert_eq!(returned, first.as_ptr());
            com_call_release(returned);

            let mut storage = [0u64; 10];
            let msg = storage.as_mut_ptr().cast::<u8>().add(1).cast::<DmusPmsg>();
            assert_eq!(create_graph_qi(&IID_IDirectMusicGraph, &mut raw), S_OK);
            let other = ComPtr::from_raw(raw).unwrap();
            ptr::addr_of_mut!((*msg).p_graph).write_unaligned(other.clone().into_raw());
            ptr::addr_of_mut!((*msg).dw_pchannel).write_unaligned(42);
            ptr::addr_of_mut!((*msg).dw_flags).write_unaligned(DMUS_PMSGF_REFTIME | DMUS_PMSGF_TOOL_QUEUE);
            assert_eq!(graph_stamp_pmsg(this, msg), S_OK);
            assert_eq!(msg.read_unaligned().p_tool, first.as_ptr());
            assert_eq!(msg.read_unaligned().p_graph, other.as_ptr());
            assert_eq!(msg.read_unaligned().dw_flags, DMUS_PMSGF_REFTIME | DMUS_PMSGF_TOOL_IMMEDIATE);
            assert_eq!(ComObj::ref_count(first_obj), 3);
            assert_eq!(graph_stamp_pmsg(this, msg), S_OK);
            assert_eq!(msg.read_unaligned().p_tool, last.as_ptr());
            assert_eq!(msg.read_unaligned().dw_flags, DMUS_PMSGF_REFTIME | DMUS_PMSGF_TOOL_ATTIME);
            assert_eq!(ComObj::ref_count(first_obj), 2);
            assert_eq!(graph_stamp_pmsg(this, msg), DMUS_S_LAST_TOOL);
            assert!(msg.read_unaligned().p_tool.is_null());
            assert_eq!(msg.read_unaligned().p_graph, other.as_ptr());
            ptr::addr_of_mut!((*msg).dw_pchannel).write_unaligned(41);
            assert_eq!(graph_stamp_pmsg(this, msg), S_OK);
            assert_eq!(msg.read_unaligned().p_tool, last.as_ptr());
            com_call_release(msg.read_unaligned().p_tool);
            com_call_release(msg.read_unaligned().p_graph);
            assert_eq!(graph_remove_tool(this, first.as_ptr()), S_OK);
            assert_eq!(graph_remove_tool(this, first.as_ptr()), DMUS_E_NOT_FOUND);
            assert_eq!(ComObj::ref_count(first_obj), 1);
        }
    }

    #[test]
    fn send_pmsg_allows_immediate_tools_to_clone_and_requeue() {
        unsafe {
            let (perf, dm, _seg, _clock) = test_objects();
            let this = perf.as_ptr().cast();
            assert_eq!(init(&perf, &dm), S_OK);
            let mut raw = ptr::null_mut();
            assert_eq!(create_graph_qi(&IID_IDirectMusicGraph, &mut raw), S_OK);
            let graph = ComPtr::from_raw(raw).unwrap();
            assert_eq!(perf_set_graph(this, graph.as_ptr()), S_OK);
            assert_eq!(perf_get_graph(this, &mut raw), S_OK);
            assert_eq!(raw, graph.as_ptr());
            com_call_release(raw);
            let a = test_tool(DMUS_PMSGF_TOOL_IMMEDIATE, DMUS_S_REQUEUE);
            let b = test_tool(DMUS_PMSGF_TOOL_IMMEDIATE, DMUS_S_FREE);
            let first = a.as_ptr().cast::<ComObj<TestTool>>();
            let last = b.as_ptr().cast::<ComObj<TestTool>>();
            assert_eq!(graph_insert_tool(graph.as_ptr().cast(), a.as_ptr(), ptr::null(), 0, 0), S_OK);
            assert_eq!(graph_insert_tool(graph.as_ptr().cast(), b.as_ptr(), ptr::null(), 0, 1), S_OK);

            for timing in [DMUS_PMSGF_REFTIME, DMUS_PMSGF_MUSICTIME] {
                let mut msg = ptr::null_mut();
                assert_eq!(perf_alloc_pmsg(this, 72, &mut msg), S_OK);
                ptr::addr_of_mut!((*msg).dw_flags).write_unaligned(timing);
                ptr::addr_of_mut!((*msg).dw_type).write_unaligned(0xff); // DMUS_PMSGT_USER
                if timing == DMUS_PMSGF_REFTIME {
                    ptr::addr_of_mut!((*msg).rt_time).write_unaligned(EPOCH + BEAT);
                } else {
                    ptr::addr_of_mut!((*msg).mt_time).write_unaligned(DMUS_PPQ);
                }
                assert_eq!(graph_stamp_pmsg(graph.as_ptr().cast(), msg), S_OK);
                assert_eq!(perf_send_pmsg(this, msg), S_OK);
                assert_eq!(perf_free_pmsg(this, msg), E_INVALIDARG);
                let copy = (*first).inner.copy.swap(0, Ordering::AcqRel) as *mut DmusPmsg;
                assert!(!copy.is_null());
                let header = copy.read_unaligned();
                assert_eq!((header.mt_time, header.rt_time), (DMUS_PPQ, EPOCH + BEAT));
                assert_eq!(header.dw_flags, DMUS_PMSGF_TOOL_IMMEDIATE | DMUS_PMSGF_MUSICTIME | DMUS_PMSGF_REFTIME);
                assert_eq!(header.p_tool, a.as_ptr());
                assert_eq!(header.p_graph, graph.as_ptr());
                assert_eq!(ComObj::ref_count(first), 3);
                assert_eq!(ComObj::ref_count(last), 2);
                assert_eq!(perf_free_pmsg(this, copy), S_OK);
                assert_eq!(ComObj::ref_count(first), 2);
            }
            assert_eq!((*first).inner.calls.load(Ordering::Acquire), 2);
            assert_eq!((*last).inner.calls.load(Ordering::Acquire), 2);
            assert_eq!(perf_set_graph(this, ptr::null_mut()), S_OK);
            assert_eq!(perf_get_graph(this, &mut raw), DMUS_E_NOT_FOUND);
            assert!(raw.is_null());
        }
    }

    // A minimal IDirectSoundBuffer keeps the test off the audio thread and
    // observes dispatch, ownership and reentrancy at the COM boundary.
    #[derive(Default)]
    struct TestBuffer {
        events: Mutex<Vec<(u32, u32)>>,
        seek_hr: std::sync::atomic::AtomicI32,
        reenter: Mutex<Option<(usize, usize)>>,
        reentry_results: Mutex<Option<(HRESULT, HRESULT)>>,
    }

    unsafe extern "win64" fn buffer_qi(
        this: *mut ComObj<TestBuffer>,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        qi_helper(this, iid, out, &[IID_DS_BUFFER])
    }

    unsafe extern "win64" fn buffer_caps(this: *mut ComObj<TestBuffer>, caps: *mut u32) -> HRESULT {
        if caps.is_null() || caps.read_unaligned() != 20 { return E_INVALIDARG; }
        (*this).inner.events.lock().unwrap().push((3, 0));
        caps.add(2).write_unaligned(192_000); // One second at 48 kHz, 16-bit stereo.
        S_OK
    }

    unsafe extern "win64" fn buffer_format(
        this: *mut ComObj<TestBuffer>,
        out: *mut u8,
        size: u32,
        written: *mut u32,
    ) -> HRESULT {
        if out.is_null() || size < 18 { return E_INVALIDARG; }
        (*this).inner.events.lock().unwrap().push((5, 0));
        out.add(4).cast::<u32>().write_unaligned(48_000);
        out.add(12).cast::<u16>().write_unaligned(4);
        if !written.is_null() { written.write_unaligned(18); }
        S_OK
    }

    unsafe extern "win64" fn buffer_stop(this: *mut ComObj<TestBuffer>) -> HRESULT {
        let buffer = &(*this).inner;
        buffer.events.lock().unwrap().push((18, 0));
        let reenter = buffer.reenter.lock().unwrap().take();
        if let Some((performance, msg)) = reenter {
            let perf = performance as *mut ComObj<Mutex<PerfInner>>;
            let msg = msg as *mut DmusPmsg;
            let results = (perf_free_pmsg(perf, msg), perf_send_pmsg(perf, msg));
            *buffer.reentry_results.lock().unwrap() = Some(results);
        }
        S_OK
    }

    unsafe extern "win64" fn buffer_seek(this: *mut ComObj<TestBuffer>, pos: u32) -> HRESULT {
        (*this).inner.events.lock().unwrap().push((13, pos));
        (*this).inner.seek_hr.load(Ordering::Acquire)
    }

    unsafe extern "win64" fn buffer_play(
        this: *mut ComObj<TestBuffer>,
        reserved: u32,
        priority: u32,
        flags: u32,
    ) -> HRESULT {
        if reserved != 0 || priority != 0 { return E_INVALIDARG; }
        (*this).inner.events.lock().unwrap().push((12, flags));
        S_OK
    }

    unsafe fn test_buffer() -> ComPtr {
        static VTBL: OnceLock<[usize; 21]> = OnceLock::new();
        let table = register_vtable_once(&VTBL, || {
            let mut slots = [0usize; 21];
            slots[0] = buffer_qi as *const () as usize;
            slots[1] = com_add_ref::<TestBuffer> as *const () as usize;
            slots[2] = com_release::<TestBuffer> as *const () as usize;
            slots[3] = buffer_caps as *const () as usize;
            slots[5] = buffer_format as *const () as usize;
            slots[12] = buffer_play as *const () as usize;
            slots[13] = buffer_seek as *const () as usize;
            slots[18] = buffer_stop as *const () as usize;
            slots
        });
        ComPtr::from_raw(ComObj::new(table, TestBuffer::default()).cast()).unwrap()
    }

    #[test]
    fn immediate_wave_pmsg_seeks_plays_and_preserves_failed_messages() {
        unsafe {
            let (perf, dm, _seg, _clock) = test_objects();
            let this = perf.as_ptr().cast();
            let buffer = test_buffer();
            let obj = buffer.as_ptr().cast::<ComObj<TestBuffer>>();
            let data = &(*obj).inner;
            let mut msg = ptr::null_mut();
            assert_eq!(perf_alloc_pmsg(this, 104, &mut msg), S_OK);
            assert_eq!(perf_send_pmsg(this, msg), DMUS_E_NO_MASTER_CLOCK);
            assert_eq!(init(&perf, &dm), S_OK);
            assert_eq!(perf_send_pmsg(this, msg), E_INVALIDARG);
            let mut wave = msg.cast::<WavePmsg>().read_unaligned();
            wave.header.dw_flags = DMUS_PMSGF_MUSICTIME;
            wave.header.dw_type = DMUS_PMSGT_WAVE;
            wave.header.punk_user = buffer.clone().into_raw();
            wave.start_offset = 2_500_001;
            msg.cast::<WavePmsg>().write_unaligned(wave);
            let mut copy = ptr::null_mut();
            assert_eq!(perf_clone_pmsg(this, msg, &mut copy), S_OK);
            assert_ne!(copy, msg);
            assert_eq!(ComObj::ref_count(obj), 3);
            *data.reenter.lock().unwrap() = Some((perf.as_usize(), copy as usize));
            assert_eq!(perf_send_pmsg(this, copy), S_OK);
            assert_eq!(data.reentry_results.lock().unwrap().take(),
                Some((DMUS_E_CANNOT_FREE, DMUS_E_ALREADY_SENT)));
            assert_eq!(*data.events.lock().unwrap(), [(5, 0), (18, 0), (13, 48_000), (12, 0)]);
            assert_eq!(ComObj::ref_count(obj), 2);
            assert_eq!(perf_free_pmsg(this, copy), E_INVALIDARG);

            data.events.lock().unwrap().clear();
            data.seek_hr.store(E_FAIL, Ordering::Release);
            assert_eq!(perf_send_pmsg(this, msg), E_FAIL);
            assert_eq!(*data.events.lock().unwrap(), [(5, 0), (18, 0), (13, 48_000)]);
            assert_eq!(ComObj::ref_count(obj), 2);
            assert_eq!(perf_free_pmsg(this, msg), S_OK);
            assert_eq!(ComObj::ref_count(obj), 1);
        }
    }

    #[test]
    fn wave_pmsg_validates_sizes_delivery_flags_and_offsets_before_playback() {
        unsafe {
            let (perf, dm, _seg, _clock) = test_objects();
            let this = perf.as_ptr().cast();
            assert_eq!(init(&perf, &dm), S_OK);
            let buffer = test_buffer();
            let obj = buffer.as_ptr().cast::<ComObj<TestBuffer>>();
            let events = &(*obj).inner.events;
            let mut msg = ptr::null_mut();
            assert_eq!(perf_alloc_pmsg(this, 71, &mut msg), E_INVALIDARG);
            assert!(msg.is_null());
            assert_eq!(perf_alloc_pmsg(this, 104, &mut msg), S_OK);
            let wave = msg.cast::<WavePmsg>();
            ptr::addr_of_mut!((*msg).punk_user).write_unaligned(buffer.clone().into_raw());
            let flags = ptr::addr_of_mut!((*msg).dw_flags);
            flags.write_unaligned(DMUS_PMSGF_REFTIME);
            assert_eq!(perf_send_pmsg(this, msg), DMUS_E_TYPE_UNSUPPORTED);
            ptr::addr_of_mut!((*msg).dw_type).write_unaligned(DMUS_PMSGT_WAVE);
            let size = ptr::addr_of_mut!((*msg).dw_size);
            size.write_unaligned(105);
            let mut copy = ptr::null_mut();
            assert_eq!(perf_clone_pmsg(this, 1usize as *mut DmusPmsg, &mut copy), E_POINTER);
            assert_eq!(perf_clone_pmsg(this, msg, &mut copy), E_INVALIDARG);
            assert_eq!(perf_send_pmsg(this, msg), E_INVALIDARG);
            size.write_unaligned(103);
            assert_eq!(perf_send_pmsg(this, msg), E_INVALIDARG);
            size.write_unaligned(104);
            flags.write_unaligned(DMUS_PMSGF_REFTIME | DMUS_PMSGF_TOOL_QUEUE);
            assert_eq!(perf_send_pmsg(this, msg), E_NOTIMPL);
            flags.write_unaligned(DMUS_PMSGF_REFTIME | DMUS_PMSGF_TOOL_QUEUE | DMUS_PMSGF_TOOL_IMMEDIATE);
            assert_eq!(perf_send_pmsg(this, msg), E_INVALIDARG);
            flags.write_unaligned(DMUS_PMSGF_REFTIME | DMUS_PMSGF_TOOL_IMMEDIATE);
            ptr::addr_of_mut!((*wave).start_offset).write_unaligned(-1);
            assert_eq!(perf_send_pmsg(this, msg), E_INVALIDARG);
            assert!(events.lock().unwrap().is_empty());
            ptr::addr_of_mut!((*wave).start_offset).write_unaligned(i64::MAX);
            assert_eq!(perf_send_pmsg(this, msg), E_INVALIDARG);
            assert_eq!(*events.lock().unwrap(), [(5, 0)]);
            events.lock().unwrap().clear();

            // A shorter-than-buffer clip needs scheduled delivery. Reject
            // it without stopping the buffer or consuming the message.
            ptr::addr_of_mut!((*wave).start_offset).write_unaligned(0);
            ptr::addr_of_mut!((*wave).duration).write_unaligned(1_000_000);
            assert_eq!(perf_send_pmsg(this, msg), E_NOTIMPL);
            assert_eq!(*events.lock().unwrap(), [(5, 0), (3, 0)]);
            events.lock().unwrap().clear();
            ptr::addr_of_mut!((*wave).duration).write_unaligned(10_000_000);
            assert_eq!(perf_send_pmsg(this, msg), S_OK);
            assert_eq!(*events.lock().unwrap(), [(5, 0), (3, 0), (18, 0), (13, 0), (12, 0)]);
            assert_eq!(ComObj::ref_count(obj), 1);
        }
    }

    #[test]
    fn default_port_and_individual_pchannels_pin_routes_and_handle_boundaries() {
        unsafe {
            let (perf, dm, _seg, _clock) = test_objects();
            let this = perf.as_ptr().cast();
            assert_eq!(perf_add_port(this, ptr::null_mut()), DMUS_E_NOT_INIT);
            assert_eq!(init(&perf, &dm), S_OK);
            let mut storage = [0xabu8; 21];
            let out = storage.as_mut_ptr().add(1).cast::<*mut c_void>();
            let group = storage.as_mut_ptr().add(11).cast::<u32>();
            let channel = storage.as_mut_ptr().add(15).cast::<u32>();
            let info = |number| perf_pchannel_info(this, number, out, group, channel);
            assert_eq!(info(0), E_INVALIDARG);
            assert_eq!(storage, [0xab; 21]);
            assert_eq!(perf_add_port(this, ptr::null_mut()), S_OK);
            assert_eq!(info(15), S_OK);
            let port = ComPtr::from_raw(out.read_unaligned()).unwrap();
            assert_eq!((group.read_unaligned(), channel.read_unaligned()), (1, 15));
            assert_eq!(info(16), E_INVALIDARG);
            assert_eq!(perf_assign_pchannel_block(this, u32::MAX, port.as_ptr(), 3), E_INVALIDARG);
            assert_eq!(perf_assign_pchannel_block(this, u32::MAX / 16 - 1, port.as_ptr(), 3), E_INVALIDARG);
            assert_eq!(perf_assign_pchannel_block(this, u32::MAX / 16 - 2, port.as_ptr(), 3), S_OK);
            assert_eq!(info(u32::MAX - 32), S_OK);
            assert_eq!((group.read_unaligned(), channel.read_unaligned()), (3, 15));
            com_call_release(out.read_unaligned());

            let other = create_default_port(None);
            assert_eq!(perf_add_port(this, other), S_OK);
            assert_eq!(perf_assign_pchannel(this, 4711, other, 1, 13), S_OK);
            assert_eq!(perf_remove_port(this, other), S_OK);
            com_call_release(other);
            // Only the routes are now keeping the other port alive.
            for (number, expected) in [(4711, (1, 13)), (4712, (0, 8)), (4719, (0, 15))] {
                assert_eq!(info(number), S_OK);
                assert_eq!(out.read_unaligned(), other);
                assert_eq!((group.read_unaligned(), channel.read_unaligned()), expected);
                com_call_release(out.read_unaligned());
            }
            assert_eq!(perf_add_port(this, ptr::null_mut()), S_OK);
            assert_eq!(info(4711), E_INVALIDARG);
            assert_eq!(info(u32::MAX), E_INVALIDARG);
            assert_eq!((storage[0], storage[9], storage[10], storage[19]), (0xab, 0xab, 0xab, 0xab));
            assert_eq!(perf_close_down(this), S_OK);
            assert_eq!(info(0), E_INVALIDARG);
        }
    }

    #[test]
    fn audio_path_config_routes_its_port_and_shares_one_graph() {
        use crate::misc::dmusic::common::{create_memory_istream, IID_IDirectMusicPort};

        fn chunk(tag: &[u8; 4], data: &[u8]) -> Vec<u8> {
            let mut result = tag.to_vec();
            result.extend_from_slice(&(data.len() as u32).to_le_bytes());
            result.extend_from_slice(data);
            if data.len() % 2 != 0 { result.push(0); }
            result
        }

        fn config(buffer_count: u32) -> Vec<u8> {
            let mut header = [0u8; 28];
            header[20..24].copy_from_slice(&29u32.to_le_bytes());
            let mut mapping = vec![0; 16];
            mapping[4..8].copy_from_slice(&29u32.to_le_bytes());
            mapping[8..12].copy_from_slice(&buffer_count.to_le_bytes());
            mapping.extend_from_slice(&crate::com::guid("186cc545-db29-11d3-9bd1-0080c7150a74").to_bytes());
            let mapping = chunk(b"pchh", &mapping);
            let channels = chunk(b"LIST", &[b"pchl".as_slice(), &mapping].concat());
            let port = chunk(b"LIST", &[b"pcfl".as_slice(), &chunk(b"pcfh", &header), &channels].concat());
            let ports = chunk(b"LIST", &[b"pcsl".as_slice(), &port].concat());
            chunk(b"RIFF", &[b"DMAP".as_slice(), &ports].concat())
        }

        unsafe {
            let (perf, dm, seg, _clock) = test_objects();
            let this = perf.as_ptr().cast();
            let mut supplied = dm.as_ptr();
            let mut path = ptr::null_mut();
            assert_eq!(perf_create_audio_path(this, ptr::null_mut(), 1, &mut path), E_POINTER);
            assert_eq!(perf_init_audio(this, &mut supplied, ptr::null_mut(), 0, 0, 0, 0, ptr::null_mut()), S_OK);
            assert_eq!(perf_create_audio_path(this, seg.as_ptr(), 1, &mut path), E_INVALIDARG);
            let mut raw = ptr::null_mut();
            assert_eq!(create_dmime_instance(CLSID_DirectMusicAudioPathConfig,
                &IID_IPersistStream, &mut raw), S_OK);
            let source = ComPtr::from_raw(raw).unwrap();
            let load = |data| {
                let stream = ComPtr::from_raw(create_memory_istream(data)).unwrap();
                call_slot(source.as_ptr(), 5, stream.as_usize() as u64, 0, 0, 0, 0, 0, 0) as HRESULT
            };
            let valid = config(1);
            for end in 0..valid.len() {
                assert_eq!(audio_path_config(&valid[..end]), Err(DMUS_E_AUDIOPATHS_NOT_VALID));
            }
            assert_eq!(load(config(2)), S_OK);
            assert_eq!(perf_create_audio_path(this, source.as_ptr(), 1, &mut path), DMUS_E_AUDIOPATHS_NOT_VALID);
            assert!(path.is_null());
            assert_eq!(load(valid), S_OK);
            assert_eq!(perf_create_audio_path(this, source.as_ptr(), 1, &mut path), S_OK);
            let path = ComPtr::from_raw(path).unwrap();
            let lookup = |channel, stage, iid: &Guid, out: &mut *mut c_void| {
                ap_get_object_in_path(path.as_ptr().cast(), channel, stage, 0, &Guid::ZERO, 0, iid, out)
            };
            let mut out = ptr::null_mut();
            assert_eq!(lookup(31, 0x4000, &IID_IDirectMusicPort, &mut out), S_OK);
            let port = ComPtr::from_raw(out).unwrap();
            assert_eq!(perf_pchannel_info(this, 31, &mut out, ptr::null_mut(), ptr::null_mut()), S_OK);
            assert_eq!(port.as_ptr(), out);
            com_call_release(out);
            assert_eq!(lookup(32, 0x4000, &IID_IDirectMusicPort, &mut out), DMUS_E_NOT_FOUND);
            assert!(out.is_null());
            assert_eq!(lookup(0, 0x2200, &IID_IDirectMusicGraph, &mut out), S_OK);
            let graph = ComPtr::from_raw(out).unwrap();
            assert_eq!(lookup(0, 0x2200, &IID_IUnknown, &mut out), S_OK);
            assert_eq!(out, graph.as_ptr());
            com_call_release(out);
        }
    }

    #[test]
    fn init_audio_rounds_groups_and_disallows_manual_port_assignment() {
        unsafe {
            let (perf, dm, _seg, _clock) = test_objects();
            let this = perf.as_ptr().cast();
            let mut supplied = dm.as_ptr();
            let init_audio = |supplied: &mut *mut c_void, path_type, count| {
                perf_init_audio(this, supplied, ptr::null_mut(), 0, path_type, count, 0, ptr::null_mut())
            };
            let mut ap = ptr::null_mut();
            assert_eq!(perf_get_default_audio_path(this, &mut ap), DMUS_E_AUDIOPATH_INACTIVE);
            assert_eq!(init_audio(&mut supplied, 2, 29), E_INVALIDARG);
            assert_eq!(init_audio(&mut supplied, 1, u32::MAX), E_INVALIDARG);
            assert_eq!(init_audio(&mut supplied, 1, 29), S_OK);
            assert_eq!(perf_get_default_audio_path(this, &mut ap), S_OK);
            let path = ComPtr::from_raw(ap).unwrap();
            assert_eq!(ap_activate(path.as_ptr().cast(), 0), S_FALSE);
            let mut port = ptr::null_mut();
            let (mut group, mut channel) = (0, 0);
            assert_eq!(perf_pchannel_info(this, 31, &mut port, &mut group, &mut channel), S_OK);
            assert_eq!((group, channel), (2, 15));
            let port = ComPtr::from_raw(port).unwrap();
            let mut groups = 0u32;
            assert_eq!(call_slot(port.as_ptr(), 14, &mut groups as *mut u32 as u64,
                0, 0, 0, 0, 0, 0) as HRESULT, S_OK);
            assert_eq!(groups, 2);
            assert_eq!(perf_pchannel_info(this, 32, ptr::null_mut(), ptr::null_mut(), ptr::null_mut()), E_INVALIDARG);
            assert_eq!(perf_assign_pchannel(this, 0, port.as_ptr(), 0, 0), DMUS_E_AUDIOPATHS_IN_USE);
            assert_eq!(perf_assign_pchannel_block(this, 0, port.as_ptr(), 0), DMUS_E_AUDIOPATHS_IN_USE);
            assert_eq!(perf_add_port(this, ptr::null_mut()), DMUS_E_AUDIOPATHS_IN_USE);
            assert_eq!(perf_remove_port(this, port.as_ptr()), DMUS_E_AUDIOPATHS_IN_USE);
            assert_eq!(perf_close_down(this), S_OK);
            assert_eq!(init_audio(&mut supplied, 0, 64), S_OK);
            assert_eq!(perf_get_default_audio_path(this, &mut ap), S_OK);
            assert!(ap.is_null());
            assert_eq!(perf_pchannel_info(this, 0, ptr::null_mut(), ptr::null_mut(), ptr::null_mut()), E_INVALIDARG);
            assert_eq!(perf_create_standard_audio_path(this, 8, 16, 1, &mut ap), S_OK);
            com_call_release(ap);
            assert_eq!(perf_pchannel_info(this, 0, ptr::null_mut(), ptr::null_mut(), ptr::null_mut()), S_OK);
        }
    }

    #[test]
    fn performance_init_audio_and_play_segment() {
        unsafe {
            let mut cf: *mut c_void = ptr::null_mut();
            assert_eq!(DllGetClassObject(&CLSID_DirectMusicPerformance, &IID_IClassFactory, &mut cf), S_OK);
            let mut perf: *mut c_void = ptr::null_mut();
            assert_eq!(
                call_slot(cf, 3, 0, &IID_IDirectMusicPerformance8 as *const Guid as u64, &mut perf as *mut *mut c_void as u64, 0, 0, 0, 0) as HRESULT,
                S_OK
            );
            com_call_release(cf);

            // InitAudio (slot 44)
            let mut dm: *mut c_void = ptr::null_mut();
            assert_eq!(
                call_slot(perf, 44, &mut dm as *mut *mut c_void as u64, 0, 0, 1, 64, 0, 0) as HRESULT,
                S_OK
            );
            assert!(!dm.is_null());

            // Create segment and play it
            let mut seg: *mut c_void = ptr::null_mut();
            assert_eq!(create_segment_qi(&IID_IDirectMusicSegment8, &mut seg), S_OK);
            assert_eq!(call_slot(seg, 4, (DMUS_PPQ * 8) as u64, 0, 0, 0, 0, 0, 0) as HRESULT, S_OK);

            let mut seg_state: *mut c_void = ptr::null_mut();
            assert_eq!(
                call_slot(perf, 4, seg as u64, 0, 0, &mut seg_state as *mut *mut c_void as u64, 0, 0, 0) as HRESULT,
                S_OK
            );
            assert!(!seg_state.is_null());
            assert_eq!(call_slot(perf, 14, seg as u64, 0, 0, 0, 0, 0, 0) as HRESULT, S_OK);

            // Stop & verify not playing
            assert_eq!(call_slot(perf, 5, seg as u64, 0, 0, 0, 0, 0, 0) as HRESULT, S_OK);
            assert_eq!(call_slot(perf, 14, seg as u64, 0, 0, 0, 0, 0, 0) as HRESULT, S_FALSE);

            // Master tempo global param
            let mut tempo: f32 = 1.5;
            assert_eq!(call_slot(perf, 34, &GUID_PerfMasterTempo as *const Guid as u64, &tempo as *const f32 as u64, 4, 0, 0, 0, 0) as HRESULT, S_OK);
            tempo = 0.0;
            assert_eq!(call_slot(perf, 33, &GUID_PerfMasterTempo as *const Guid as u64, &mut tempo as *mut f32 as u64, 4, 0, 0, 0, 0) as HRESULT, S_OK);
            assert!((tempo - 1.5).abs() < 1e-6);

            // CloseDown (slot 38)
            assert_eq!(call_slot(perf, 38, 0, 0, 0, 0, 0, 0, 0) as HRESULT, S_OK);
            com_call_release(seg_state);
            com_call_release(seg);
            com_call_release(dm);
            com_call_release(perf);
        }
    }
}
