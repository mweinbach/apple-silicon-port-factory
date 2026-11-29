// Ported from Wine 11.23 dlls/dmime/ (LGPL-2.1-or-later)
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
    com_add_ref, com_release, qi_helper, read_guid, register_vtable,
    register_vtable_once, write_guid, write_null_out, ComObj, Guid, IID_IUnknown,
};
use crate::misc::dmusic::common::{
    call_slot, create_dmus_track_qi, create_reference_clock, create_simple_dmobj_qi,
    dmus_get_class_object, read_istream_all, safe_com_addref, safe_com_qi, safe_com_release,
    write_istream_all, DmObjMeta, DmusAudioParams, DmusObjectDesc, DmusPmsg, DmusTimeSignature,
    CLASS_E_CLASSNOTAVAILABLE, CLSID_DirectMusicAudioPathConfig, CLSID_DirectMusicGraph,
    CLSID_DirectMusicLyricsTrack, CLSID_DirectMusicMarkerTrack,
    CLSID_DirectMusicParamControlTrack, CLSID_DirectMusicPerformance,
    CLSID_DirectMusicSegTriggerTrack, CLSID_DirectMusicSegment, CLSID_DirectMusicSegmentState,
    CLSID_DirectMusicSeqTrack, CLSID_DirectMusicSong, CLSID_DirectMusicSysExTrack,
    CLSID_DirectMusicTempoTrack, CLSID_DirectMusicTimeSigTrack, CLSID_DirectMusicWaveTrack,
    DMUS_E_ALREADY_INITED, DMUS_E_NOT_FOUND, DMUS_E_NOT_INIT, DMUS_E_TRACK_NOT_FOUND,
    DMUS_E_TYPE_UNSUPPORTED, DMUS_PPQ, GUID_PerfMasterGrooveLevel, GUID_PerfMasterTempo,
    GUID_PerfMasterVolume, IID_IDirectMusic8, IID_IDirectMusicAudioPath,
    IID_IDirectMusicGraph, IID_IDirectMusicObject, IID_IDirectMusicPerformance,
    IID_IDirectMusicPerformance2, IID_IDirectMusicPerformance8, IID_IDirectMusicSegment,
    IID_IDirectMusicSegment2, IID_IDirectMusicSegment8, IID_IDirectMusicSegmentState,
    IID_IDirectMusicSegmentState8, IID_IPersist, IID_IPersistStream,
};
use crate::misc::dmusic::{create_default_port, create_dmusic_qi};
use crate::types::*;
use std::collections::HashMap;
use std::ffi::c_void;
use std::ptr;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// IDirectMusicGraph + IDirectMusicObject + IPersistStream
// ---------------------------------------------------------------------------

struct GraphState {
    meta: DmObjMeta,
    tools: Vec<(usize, Vec<u32>)>,
}

impl Drop for GraphState {
    fn drop(&mut self) {
        let items: Vec<*mut c_void> = self.tools.drain(..).map(|(p, _)| p as *mut c_void).collect();
        unsafe {
            for p in items {
                safe_com_release(p);
            }
        }
    }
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
unsafe extern "win64" fn graph_stamp_pmsg(this: *mut DmGraphObj, p_pmsg: *mut DmusPmsg) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    if p_pmsg.is_null() { return E_POINTER; }
    crate::misc::dmusic::common::DMUS_S_LAST_TOOL
}
unsafe extern "win64" fn graph_insert_tool(
    this: *mut DmGraphObj,
    p_tool: *mut c_void,
    pdw_pchannels: *const u32,
    c_pchannels: u32,
    l_index: i32,
) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    if p_tool.is_null() { return E_POINTER; }
    let mut chans = Vec::new();
    if !pdw_pchannels.is_null() && c_pchannels > 0 {
        for i in 0..(c_pchannels as usize).min(1024) {
            chans.push(ptr::read_unaligned(pdw_pchannels.add(i)));
        }
    }
    safe_com_addref(p_tool);
    let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    let pos = if l_index < 0 || (l_index as usize) >= st.tools.len() {
        st.tools.len()
    } else {
        l_index as usize
    };
    st.tools.insert(pos, (p_tool as usize, chans));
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
        st.tools.get(dw_index as usize).map(|(p, _)| *p as *mut c_void)
    };
    if let Some(p) = found {
        safe_com_addref(p);
        ptr::write_unaligned(pp_tool, p);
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
        if let Some(idx) = st.tools.iter().position(|(p, _)| *p == p_tool as usize) {
            Some(st.tools.remove(idx).0 as *mut c_void)
        } else {
            None
        }
    };
    if let Some(p) = removed {
        safe_com_release(p);
        S_OK
    } else {
        DMUS_E_NOT_FOUND
    }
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
    _pchannel_count: u32,
    _path_type: u32,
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
            _pchannel_count: pchannel_count.max(16),
            _path_type: path_type,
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
    _dw_pchannel: u32,
    _dw_stage: u32,
    _dw_buffer: u32,
    _guid_object: *const Guid,
    _dw_index: u32,
    _iid_interface: *const Guid,
    pp_object: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    if pp_object.is_null() { return E_POINTER; }
    write_null_out(pp_object);
    DMUS_E_NOT_FOUND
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

struct SegmentTrackEntry {
    track: usize,
    group_bits: u32,
    clsid: Guid,
}

struct SegmentState {
    meta: DmObjMeta,
    length: i32,
    repeats: u32,
    resolution: u32,
    start_point: i32,
    loop_start: i32,
    loop_end: i32,
    graph: usize,
    tracks: Vec<SegmentTrackEntry>,
    notifications: Vec<Guid>,
    pchannels: Vec<u32>,
}

impl Drop for SegmentState {
    fn drop(&mut self) {
        let g = self.graph as *mut c_void;
        self.graph = 0;
        let tracks: Vec<*mut c_void> = self.tracks.drain(..).map(|t| t.track as *mut c_void).collect();
        unsafe {
            safe_com_release(g);
            for t in tracks {
                safe_com_release(t);
            }
        }
    }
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
            graph: 0,
            tracks: Vec::new(),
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
                    res = Some(entry.track as *mut c_void);
                    break;
                }
                seen += 1;
            }
        }
        res
    };
    if let Some(t) = found {
        safe_com_addref(t);
        ptr::write_unaligned(pp_track, t);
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
    if let Some(e) = st.tracks.iter().find(|t| t.track == p_track as usize) {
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
    // Query track's CLSID via IPersistStream if available (outside lock!)
    let mut clsid = Guid::ZERO;
    if let Some(ps) = safe_com_qi(p_track, IID_IPersistStream) {
        call_slot(ps, 3, &mut clsid as *mut Guid as u64, 0, 0, 0, 0, 0, 0);
        safe_com_release(ps);
    }
    safe_com_addref(p_track);
    let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    st.tracks.push(SegmentTrackEntry {
        track: p_track as *const () as usize,
        group_bits: dw_group_bits,
        clsid,
    });
    S_OK
}
unsafe extern "win64" fn seg_remove_track(this: *mut DmSegmentObj, p_track: *mut c_void) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    if p_track.is_null() { return E_POINTER; }
    let removed = {
        let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(idx) = st.tracks.iter().position(|t| t.track == p_track as usize) {
            Some(st.tracks.remove(idx).track as *mut c_void)
        } else {
            None
        }
    };
    if let Some(t) = removed {
        safe_com_release(t);
        S_OK
    } else {
        S_FALSE
    }
}
unsafe extern "win64" fn seg_init_play(
    this: *mut DmSegmentObj,
    pp_seg_state: *mut *mut c_void,
    _p_perf: *mut c_void,
    _dw_flags: u32,
) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    if pp_seg_state.is_null() { return E_POINTER; }
    let (repeats, start_pt) = {
        let st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        (st.repeats, st.start_point)
    };
    let ss = create_segment_state(this as *mut c_void, repeats, 0, start_pt);
    ptr::write_unaligned(pp_seg_state, ss);
    S_OK
}
unsafe extern "win64" fn seg_get_graph(this: *mut DmSegmentObj, pp_graph: *mut *mut c_void) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    if pp_graph.is_null() { return E_POINTER; }
    write_null_out(pp_graph);
    let g = (*this).state.lock().unwrap_or_else(|e| e.into_inner()).graph as *mut c_void;
    if g.is_null() {
        return DMUS_E_NOT_FOUND;
    }
    safe_com_addref(g);
    ptr::write_unaligned(pp_graph, g);
    S_OK
}
unsafe extern "win64" fn seg_set_graph(this: *mut DmSegmentObj, p_graph: *mut c_void) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    safe_com_addref(p_graph);
    let old = {
        let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        let prev = st.graph as *mut c_void;
        st.graph = p_graph as usize;
        prev
    };
    safe_com_release(old);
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
    let tracks: Vec<*mut c_void> = {
        let st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        let v: Vec<*mut c_void> = st
            .tracks
            .iter()
            .filter(|t| (t.group_bits & dw_group_bits) != 0)
            .map(|t| t.track as *mut c_void)
            .collect();
        v
    };
    for &t in &tracks {
        safe_com_addref(t);
    }
    let mut matched = 0u32;
    let mut result = DMUS_E_TRACK_NOT_FOUND;
    for &t in &tracks {
        // IDirectMusicTrack::IsParamSupported = slot 9
        let sup = call_slot(t, 9, rguid_type as u64, 0, 0, 0, 0, 0, 0) as HRESULT;
        if sup >= 0 {
            if matched == dw_index {
                // IDirectMusicTrack::GetParam = slot 7
                result = call_slot(
                    t,
                    7,
                    rguid_type as u64,
                    mt_time as u64,
                    pmt_next as u64,
                    p_param as u64,
                    0,
                    0,
                    0,
                ) as HRESULT;
                break;
            }
            matched += 1;
        }
    }
    for t in tracks {
        safe_com_release(t);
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
    let tracks: Vec<*mut c_void> = {
        let st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        st.tracks
            .iter()
            .filter(|t| (t.group_bits & dw_group_bits) != 0)
            .map(|t| t.track as *mut c_void)
            .collect()
    };
    for &t in &tracks {
        safe_com_addref(t);
    }
    let mut matched = 0u32;
    let mut result = S_OK;
    for &t in &tracks {
        let sup = call_slot(t, 9, rguid_type as u64, 0, 0, 0, 0, 0, 0) as HRESULT;
        if sup >= 0 {
            if dw_index == 0xFFFF_FFFF || matched == dw_index {
                result = call_slot(
                    t,
                    8,
                    rguid_type as u64,
                    mt_time as u64,
                    p_param as u64,
                    0,
                    0,
                    0,
                    0,
                ) as HRESULT;
                if dw_index != 0xFFFF_FFFF {
                    break;
                }
            }
            matched += 1;
        }
    }
    for t in tracks {
        safe_com_release(t);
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
            graph: 0,
            tracks: Vec::new(),
            notifications: Vec::new(),
            pchannels: Vec::new(),
        }),
    }));
    ptr::write_unaligned(pp_segment, cloned as *mut c_void);
    S_OK
}
unsafe extern "win64" fn seg_set_start_point(this: *mut DmSegmentObj, mt: i32) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    (*this).state.lock().unwrap_or_else(|e| e.into_inner()).start_point = mt;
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

struct PerfInner {
    inited: bool,
    dmusic: usize,
    dsound: usize,
    clock: usize,
    default_audiopath: usize,
    graph: usize,
    ports: Vec<usize>,
    pchannels: HashMap<u32, (usize, u32, u32)>, // pchannel -> (port, group, mchannel)
    active_segments: Vec<(usize, usize)>,      // (segment, seg_state)
    prepare_time_ms: u32,
    bumper_length_ms: u32,
    master_tempo: f32,
    master_volume: i32,
    master_groove: i8,
    time_offset_100ns: i64,
    notif_handle: usize,
    notif_types: Vec<Guid>,
    pmsgs: HashMap<usize, Vec<u8>>,
}

impl PerfInner {
    fn take_all_refs(&mut self) -> Vec<*mut c_void> {
        let mut refs = Vec::new();
        if self.dmusic != 0 { refs.push(self.dmusic as *mut c_void); self.dmusic = 0; }
        if self.dsound != 0 { refs.push(self.dsound as *mut c_void); self.dsound = 0; }
        if self.clock != 0 { refs.push(self.clock as *mut c_void); self.clock = 0; }
        if self.default_audiopath != 0 {
            refs.push(self.default_audiopath as *mut c_void);
            self.default_audiopath = 0;
        }
        if self.graph != 0 { refs.push(self.graph as *mut c_void); self.graph = 0; }
        for p in self.ports.drain(..) {
            refs.push(p as *mut c_void);
        }
        for (_, ss) in self.active_segments.drain(..) {
            refs.push(ss as *mut c_void);
        }
        self.pchannels.clear();
        self.inited = false;
        refs
    }
}

impl Drop for PerfInner {
    fn drop(&mut self) {
        let refs = self.take_all_refs();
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
        clock: create_reference_clock() as usize,
        default_audiopath: 0,
        graph: 0,
        ports: Vec::new(),
        pchannels: HashMap::new(),
        active_segments: Vec::new(),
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

unsafe fn perf_now_100ns(this: *mut ComObj<Mutex<PerfInner>>) -> i64 {
    let (clk, offset) = {
        let st = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
        (st.clock as *mut c_void, st.time_offset_100ns)
    };
    let mut now = 0i64;
    if !clk.is_null() {
        call_slot(clk, 3, &mut now as *mut i64 as u64, 0, 0, 0, 0, 0, 0);
    }
    now.saturating_add(offset)
}

unsafe extern "win64" fn perf_init(
    this: *mut ComObj<Mutex<PerfInner>>,
    pp_dmusic: *mut *mut c_void,
    p_dsound: *mut c_void,
    _hwnd: usize,
) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    {
        let st = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
        if st.inited {
            return DMUS_E_ALREADY_INITED;
        }
    }
    let mut dm: *mut c_void = ptr::null_mut();
    if !pp_dmusic.is_null() {
        let existing = ptr::read_unaligned(pp_dmusic);
        if !existing.is_null() {
            safe_com_addref(existing);
            dm = existing;
        }
    }
    if dm.is_null() {
        let hr = create_dmusic_qi(&IID_IDirectMusic8, &mut dm);
        if hr < 0 { return hr; }
        if !pp_dmusic.is_null() {
            safe_com_addref(dm);
            ptr::write_unaligned(pp_dmusic, dm);
        }
    }
    safe_com_addref(p_dsound);
    let mut st = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
    st.dmusic = dm as usize;
    st.dsound = p_dsound as usize;
    st.inited = true;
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
    let existing_ds = if !pp_dsound.is_null() {
        ptr::read_unaligned(pp_dsound)
    } else {
        ptr::null_mut()
    };
    let hr = perf_init(this, pp_dmusic, existing_ds, hwnd);
    if hr < 0 { return hr; }
    // Ensure a default port is attached
    let port = create_default_port(None);
    {
        let mut st = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
        st.ports.push(port as usize);
        let pcount = if dw_pchannel_count == 0 { 64 } else { dw_pchannel_count.min(1024) };
        for ch in 0..pcount {
            st.pchannels.insert(ch, (port as usize, ch / 16, ch % 16));
        }
    }
    if dw_default_path_type != 0 {
        let mut ap: *mut c_void = ptr::null_mut();
        let hr_ap = create_audiopath_qi(
            dw_default_path_type,
            dw_pchannel_count.max(16),
            true,
            &IID_IDirectMusicAudioPath,
            &mut ap,
        );
        if hr_ap >= 0 && !ap.is_null() {
            let mut st = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
            st.default_audiopath = ap as usize;
        }
    }
    if !pp_dsound.is_null() && existing_ds.is_null() {
        // Provide a valid IDirectSound8 via dsound.rs if caller requested one
        let mut ds: *mut c_void = ptr::null_mut();
        let hr_ds = crate::misc::dsound::DirectSoundCreate8(ptr::null(), &mut ds, ptr::null_mut());
        if hr_ds >= 0 && !ds.is_null() {
            safe_com_addref(ds);
            let old = {
                let mut st = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
                let prev = st.dsound as *mut c_void;
                st.dsound = ds as usize;
                prev
            };
            safe_com_release(old);
            ptr::write_unaligned(pp_dsound, ds);
        }
    }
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

unsafe extern "win64" fn perf_play_segment_ex(
    this: *mut ComObj<Mutex<PerfInner>>,
    p_source: *mut c_void,
    _pwz_seg_name: *const u16,
    _p_transition: *mut c_void,
    _dw_flags: u32,
    i64_start_time: i64,
    pp_seg_state: *mut *mut c_void,
    _p_from: *mut c_void,
    _p_audiopath: *mut c_void,
) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    if p_source.is_null() { return E_POINTER; }
    if !pp_seg_state.is_null() {
        write_null_out(pp_seg_state);
    }
    let ss = create_segment_state(p_source, 0, i64_start_time as i32, 0);
    safe_com_addref(ss);
    {
        let mut st = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
        st.active_segments.push((p_source as usize, ss as usize));
    }
    if !pp_seg_state.is_null() {
        ptr::write_unaligned(pp_seg_state, ss);
    } else {
        safe_com_release(ss);
    }
    S_OK
}

unsafe extern "win64" fn perf_stop(
    this: *mut ComObj<Mutex<PerfInner>>,
    p_segment: *mut c_void,
    p_seg_state: *mut c_void,
    _mt_time: i32,
    _dw_flags: u32,
) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    let removed: Vec<*mut c_void> = {
        let mut st = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
        if p_segment.is_null() && p_seg_state.is_null() {
            st.active_segments.drain(..).map(|(_, ss)| ss as *mut c_void).collect()
        } else {
            let mut out = Vec::new();
            st.active_segments.retain(|&(seg, ss)| {
                let hit = (!p_segment.is_null() && seg == p_segment as usize)
                    || (!p_seg_state.is_null() && ss == p_seg_state as usize);
                if hit {
                    out.push(ss as *mut c_void);
                    false
                } else {
                    true
                }
            });
            out
        }
    };
    for ss in removed {
        safe_com_release(ss);
    }
    S_OK
}

unsafe extern "win64" fn perf_stop_ex(
    this: *mut ComObj<Mutex<PerfInner>>,
    p_object_to_stop: *mut c_void,
    i64_stop_time: i64,
    dw_flags: u32,
) -> HRESULT {
    perf_stop(this, p_object_to_stop, p_object_to_stop, i64_stop_time as i32, dw_flags)
}

unsafe extern "win64" fn perf_get_segment_state(
    this: *mut ComObj<Mutex<PerfInner>>,
    pp_seg_state: *mut *mut c_void,
    _mt_time: i32,
) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    if pp_seg_state.is_null() { return E_POINTER; }
    write_null_out(pp_seg_state);
    let found = {
        let st = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
        st.active_segments.last().map(|&(_, ss)| ss as *mut c_void)
    };
    if let Some(ss) = found {
        safe_com_addref(ss);
        ptr::write_unaligned(pp_seg_state, ss);
        S_OK
    } else {
        DMUS_E_NOT_FOUND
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
unsafe extern "win64" fn perf_send_pmsg(this: *mut ComObj<Mutex<PerfInner>>, p_pmsg: *mut DmusPmsg) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    if p_pmsg.is_null() { return E_POINTER; }
    // Performance takes ownership of the PMsg upon SendPMsg; free it cleanly.
    perf_free_pmsg(this, p_pmsg)
}
unsafe extern "win64" fn perf_music_to_ref_time(
    this: *mut ComObj<Mutex<PerfInner>>,
    mt_time: i32,
    prt_time: *mut i64,
) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    if prt_time.is_null() { return E_POINTER; }
    // At 120 BPM (0.5s/beat), 768 ticks/beat -> 1 tick = 5_000_000 / 768 100ns units
    let tempo = (*this).inner.lock().unwrap_or_else(|e| e.into_inner()).master_tempo.max(0.01) as f64;
    let rt = ((mt_time as f64) * (5_000_000.0 / (DMUS_PPQ as f64) / tempo)) as i64;
    ptr::write_unaligned(prt_time, rt);
    S_OK
}
unsafe extern "win64" fn perf_ref_to_music_time(
    this: *mut ComObj<Mutex<PerfInner>>,
    rt_time: i64,
    pmt_time: *mut i32,
) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    if pmt_time.is_null() { return E_POINTER; }
    let tempo = (*this).inner.lock().unwrap_or_else(|e| e.into_inner()).master_tempo.max(0.01) as f64;
    let mt = ((rt_time as f64) * ((DMUS_PPQ as f64) * tempo / 5_000_000.0)) as i32;
    ptr::write_unaligned(pmt_time, mt);
    S_OK
}
unsafe extern "win64" fn perf_is_playing(
    this: *mut ComObj<Mutex<PerfInner>>,
    p_segment: *mut c_void,
    p_seg_state: *mut c_void,
) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    let st = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
    let playing = if p_segment.is_null() && p_seg_state.is_null() {
        !st.active_segments.is_empty()
    } else {
        st.active_segments.iter().any(|&(seg, ss)| {
            (!p_segment.is_null() && seg == p_segment as usize)
                || (!p_seg_state.is_null() && ss == p_seg_state as usize)
        })
    };
    if playing { S_OK } else { S_FALSE }
}
unsafe extern "win64" fn perf_get_time(
    this: *mut ComObj<Mutex<PerfInner>>,
    prt_now: *mut i64,
    pmt_now: *mut i32,
) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    let now = perf_now_100ns(this);
    if !prt_now.is_null() {
        ptr::write_unaligned(prt_now, now);
    }
    if !pmt_now.is_null() {
        let mut mt = 0i32;
        perf_ref_to_music_time(this, now, &mut mt);
        ptr::write_unaligned(pmt_now, mt);
    }
    S_OK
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
    let ptr_addr = buf.as_mut_ptr() as usize;
    (*this).inner.lock().unwrap_or_else(|e| e.into_inner()).pmsgs.insert(ptr_addr, buf);
    ptr::write_unaligned(pp_pmsg, ptr_addr as *mut DmusPmsg);
    S_OK
}
unsafe extern "win64" fn perf_free_pmsg(this: *mut ComObj<Mutex<PerfInner>>, p_pmsg: *mut DmusPmsg) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    if p_pmsg.is_null() { return E_POINTER; }
    (*this).inner.lock().unwrap_or_else(|e| e.into_inner()).pmsgs.remove(&(p_pmsg as usize));
    S_OK
}
unsafe extern "win64" fn perf_clone_pmsg(
    this: *mut ComObj<Mutex<PerfInner>>,
    p_src: *mut DmusPmsg,
    pp_copy: *mut *mut DmusPmsg,
) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    if p_src.is_null() || pp_copy.is_null() { return E_POINTER; }
    let cb = ptr::read_unaligned(p_src as *const u32);
    let mut copy: *mut DmusPmsg = ptr::null_mut();
    let hr = perf_alloc_pmsg(this, cb, &mut copy);
    if hr < 0 { return hr; }
    ptr::copy_nonoverlapping(p_src as *const u8, copy as *mut u8, cb as usize);
    ptr::write_unaligned(pp_copy, copy);
    S_OK
}
unsafe extern "win64" fn perf_get_graph(this: *mut ComObj<Mutex<PerfInner>>, pp: *mut *mut c_void) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    if pp.is_null() { return E_POINTER; }
    write_null_out(pp);
    let g = (*this).inner.lock().unwrap_or_else(|e| e.into_inner()).graph as *mut c_void;
    if g.is_null() { return DMUS_E_NOT_FOUND; }
    safe_com_addref(g);
    ptr::write_unaligned(pp, g);
    S_OK
}
unsafe extern "win64" fn perf_set_graph(this: *mut ComObj<Mutex<PerfInner>>, p: *mut c_void) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    safe_com_addref(p);
    let old = {
        let mut st = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
        let prev = st.graph as *mut c_void;
        st.graph = p as usize;
        prev
    };
    safe_com_release(old);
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
    let port = if p_port.is_null() {
        create_default_port(None)
    } else {
        safe_com_addref(p_port);
        p_port
    };
    let mut st = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
    if !st.inited {
        drop(st);
        safe_com_release(port);
        return DMUS_E_NOT_INIT;
    }
    st.ports.push(port as usize);
    S_OK
}
unsafe extern "win64" fn perf_remove_port(this: *mut ComObj<Mutex<PerfInner>>, p_port: *mut c_void) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    if p_port.is_null() { return E_POINTER; }
    let removed = {
        let mut st = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(i) = st.ports.iter().position(|&p| p == p_port as usize) {
            Some(st.ports.remove(i) as *mut c_void)
        } else {
            None
        }
    };
    if let Some(p) = removed {
        safe_com_release(p);
        S_OK
    } else {
        DMUS_E_NOT_FOUND
    }
}
unsafe extern "win64" fn perf_assign_pchannel_block(
    this: *mut ComObj<Mutex<PerfInner>>,
    dw_block: u32,
    p_port: *mut c_void,
    dw_group: u32,
) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    if p_port.is_null() { return E_POINTER; }
    let mut st = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
    for i in 0..16u32 {
        st.pchannels.insert(dw_block * 16 + i, (p_port as usize, dw_group, i));
    }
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
    let mut st = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
    st.pchannels.insert(dw_pchannel, (p_port as usize, dw_group, dw_mchannel));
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
    let found = {
        let st = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
        st.pchannels.get(&dw_pchannel).copied()
    };
    let Some((port, grp, mch)) = found else {
        return DMUS_E_NOT_FOUND;
    };
    if !pp_port.is_null() {
        safe_com_addref(port as *mut c_void);
        ptr::write_unaligned(pp_port, port as *mut c_void);
    }
    if !pdw_group.is_null() { ptr::write_unaligned(pdw_group, grp); }
    if !pdw_mchannel.is_null() { ptr::write_unaligned(pdw_mchannel, mch); }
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
    if hr < 0 || port.is_null() {
        return DMUS_E_NOT_FOUND;
    }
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
unsafe extern "win64" fn perf_get_param(
    this: *mut ComObj<Mutex<PerfInner>>,
    rguid_type: *const Guid,
    _dw_group_bits: u32,
    _dw_index: u32,
    _mt_time: i32,
    pmt_next: *mut i32,
    p_param: *mut c_void,
) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    if rguid_type.is_null() || p_param.is_null() { return E_POINTER; }
    if !pmt_next.is_null() { ptr::write_unaligned(pmt_next, 0); }
    DMUS_E_TRACK_NOT_FOUND
}
unsafe extern "win64" fn perf_set_param(
    this: *mut ComObj<Mutex<PerfInner>>,
    rguid_type: *const Guid,
    _dw_group_bits: u32,
    _dw_index: u32,
    _mt_time: i32,
    _p_param: *mut c_void,
) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    if rguid_type.is_null() { return E_POINTER; }
    S_OK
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
        if v.is_finite() && v > 0.0 { st.master_tempo = v; }
        S_OK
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
    let now = perf_now_100ns(this);
    ptr::write_unaligned(prt, now.saturating_add(500_000)); // +50ms latency
    S_OK
}
unsafe extern "win64" fn perf_get_queue_time(this: *mut ComObj<Mutex<PerfInner>>, prt: *mut i64) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    if prt.is_null() { return E_POINTER; }
    let now = perf_now_100ns(this);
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
    let refs = (*this).inner.lock().unwrap_or_else(|e| e.into_inner()).take_all_refs();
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
unsafe extern "win64" fn perf_create_audio_path(
    this: *mut ComObj<Mutex<PerfInner>>,
    _p_source_config: *mut c_void,
    f_activate: i32,
    pp_new_path: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    if pp_new_path.is_null() { return E_POINTER; }
    create_audiopath_qi(1, 64, f_activate != 0, &IID_IDirectMusicAudioPath, pp_new_path)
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
    create_audiopath_qi(dw_type, dw_pchannel_count, f_activate != 0, &IID_IDirectMusicAudioPath, pp_new_path)
}
unsafe extern "win64" fn perf_set_default_audio_path(
    this: *mut ComObj<Mutex<PerfInner>>,
    p_ap: *mut c_void,
) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    safe_com_addref(p_ap);
    let old = {
        let mut st = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
        let prev = st.default_audiopath as *mut c_void;
        st.default_audiopath = p_ap as usize;
        prev
    };
    safe_com_release(old);
    S_OK
}
unsafe extern "win64" fn perf_get_default_audio_path(
    this: *mut ComObj<Mutex<PerfInner>>,
    pp_ap: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    if pp_ap.is_null() { return E_POINTER; }
    write_null_out(pp_ap);
    let ap = (*this).inner.lock().unwrap_or_else(|e| e.into_inner()).default_audiopath as *mut c_void;
    if ap.is_null() { return S_OK; }
    safe_com_addref(ap);
    ptr::write_unaligned(pp_ap, ap);
    S_OK
}
unsafe extern "win64" fn perf_get_param_ex(
    this: *mut ComObj<Mutex<PerfInner>>,
    rguid_type: *const Guid,
    _dw_track_id: u32,
    dw_group_bits: u32,
    dw_index: u32,
    mt_time: i32,
    pmt_next: *mut i32,
    p_param: *mut c_void,
) -> HRESULT {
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
        let ss = create_segment_state(ptr::null_mut(), 0, 0, 0);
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
