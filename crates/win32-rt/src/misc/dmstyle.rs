// Ported from Wine 11.23 dlls/dmstyle/ (LGPL-2.1-or-later)
//
// DirectMusic Style (`dmstyle.dll`):
//   CLSID_DirectMusicStyle        -> IDirectMusicStyle8 / IDirectMusicStyle + IDirectMusicObject + IPersistStream
//   CLSID_DirectMusicPatternTrack -> IDirectMusicPatternTrack + IDirectMusicTrack8 + IPersistStream
//   CLSID_DirectMusicSection      -> IDirectMusicObject + IPersistStream
//   Tracks: Chord, Command, Style, Motif, Mute, MelodyFormulation.

#![allow(non_snake_case, non_camel_case_types, non_upper_case_globals)]

use crate::com::{read_guid, register_vtable, write_guid, write_null_out, Guid, IID_IUnknown};
use crate::misc::dmband::create_band_qi;
use crate::misc::dmcompos::create_chordmap_qi;
use crate::misc::dmime::create_segment_qi;
use crate::misc::dmusic::common::{
    create_dmus_track_qi, create_simple_dmobj_qi, dmus_get_class_object, read_istream_all,
    read_wstr_ptr, write_istream_all, write_wstr_ptr, DmObjMeta, DmusObjectDesc, DmusTimeSignature,
    CLASS_E_CLASSNOTAVAILABLE, CLSID_DirectMusicChordTrack, CLSID_DirectMusicCommandTrack,
    CLSID_DirectMusicMelodyFormulationTrack, CLSID_DirectMusicMotifTrack,
    CLSID_DirectMusicMuteTrack, CLSID_DirectMusicPatternTrack, CLSID_DirectMusicSection,
    CLSID_DirectMusicStyle, CLSID_DirectMusicStyleTrack, DMUS_MAX_NAME, DMUS_PPQ,
    IID_IDirectMusicBand, IID_IDirectMusicChordMap, IID_IDirectMusicObject,
    IID_IDirectMusicPatternTrack, IID_IDirectMusicSegment, IID_IDirectMusicStyle,
    IID_IDirectMusicStyle8, IID_IDirectMusicTrack, IID_IDirectMusicTrack8, IID_IPersist,
    IID_IPersistStream,
};
use crate::types::*;
use std::ffi::c_void;
use std::ptr;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// IDirectMusicStyle8 + IDirectMusicObject + IPersistStream
// ---------------------------------------------------------------------------

struct StyleState {
    meta: DmObjMeta,
    tempo: f64,
    time_sig: DmusTimeSignature,
    bands: Vec<String>,
    motifs: Vec<String>,
    chordmaps: Vec<String>,
}

#[repr(C)]
struct DmStyleObj {
    vtbl_style: *const usize,
    vtbl_dmobj: *const usize,
    vtbl_persist: *const usize,
    refs: AtomicU32,
    state: Mutex<StyleState>,
}

static STYLE_VTBL: OnceLock<[usize; 15]> = OnceLock::new();
static STYLE_DM_VTBL: OnceLock<[usize; 6]> = OnceLock::new();
static STYLE_PS_VTBL: OnceLock<[usize; 8]> = OnceLock::new();

fn style_vtbl() -> *const usize {
    STYLE_VTBL
        .get_or_init(|| {
            register_vtable([
                style_qi as *const () as usize,
                style_add_ref as *const () as usize,
                style_release as *const () as usize,
                style_get_band as *const () as usize,
                style_enum_band as *const () as usize,
                style_get_default_band as *const () as usize,
                style_enum_motif as *const () as usize,
                style_get_motif as *const () as usize,
                style_get_default_chordmap as *const () as usize,
                style_enum_chordmap as *const () as usize,
                style_get_chordmap as *const () as usize,
                style_get_time_sig as *const () as usize,
                style_get_embellishment_len as *const () as usize,
                style_get_tempo as *const () as usize,
                style_enum_pattern as *const () as usize,
            ])
        })
        .as_ptr()
}

fn style_dm_vtbl() -> *const usize {
    STYLE_DM_VTBL
        .get_or_init(|| {
            register_vtable([
                style_dm_qi as *const () as usize,
                style_dm_add_ref as *const () as usize,
                style_dm_release as *const () as usize,
                style_dm_get_desc as *const () as usize,
                style_dm_set_desc as *const () as usize,
                style_dm_parse_desc as *const () as usize,
            ])
        })
        .as_ptr()
}

fn style_ps_vtbl() -> *const usize {
    STYLE_PS_VTBL
        .get_or_init(|| {
            register_vtable([
                style_ps_qi as *const () as usize,
                style_ps_add_ref as *const () as usize,
                style_ps_release as *const () as usize,
                style_ps_get_class_id as *const () as usize,
                style_ps_is_dirty as *const () as usize,
                style_ps_load as *const () as usize,
                style_ps_save as *const () as usize,
                style_ps_get_size_max as *const () as usize,
            ])
        })
        .as_ptr()
}

pub(crate) unsafe fn create_style_qi(riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    let obj = Box::into_raw(Box::new(DmStyleObj {
        vtbl_style: style_vtbl(),
        vtbl_dmobj: style_dm_vtbl(),
        vtbl_persist: style_ps_vtbl(),
        refs: AtomicU32::new(1),
        state: Mutex::new(StyleState {
            meta: DmObjMeta::new(CLSID_DirectMusicStyle),
            tempo: 120.0,
            time_sig: DmusTimeSignature {
                mt_time: 0,
                b_beats_per_measure: 4,
                b_beat: 4,
                w_grids_per_beat: 4,
            },
            bands: vec!["Default".to_string()],
            motifs: Vec::new(),
            chordmaps: Vec::new(),
        }),
    }));
    let hr = style_qi(obj, riid, ppv);
    style_release(obj);
    hr
}

unsafe fn style_from_dm(p: *mut c_void) -> *mut DmStyleObj {
    (p as *mut u8).sub(std::mem::offset_of!(DmStyleObj, vtbl_dmobj)) as *mut DmStyleObj
}
unsafe fn style_from_ps(p: *mut c_void) -> *mut DmStyleObj {
    (p as *mut u8).sub(std::mem::offset_of!(DmStyleObj, vtbl_persist)) as *mut DmStyleObj
}

unsafe extern "win64" fn style_qi(this: *mut DmStyleObj, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if ppv.is_null() { return E_POINTER; }
    write_null_out(ppv);
    if this.is_null() { return E_INVALIDARG; }
    let Some(iid) = read_guid(riid) else { return E_POINTER; };
    if iid == IID_IUnknown || iid == IID_IDirectMusicStyle || iid == IID_IDirectMusicStyle8 {
        style_add_ref(this);
        ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else if iid == IID_IDirectMusicObject {
        style_add_ref(this);
        ptr::write_unaligned(ppv, &mut (*this).vtbl_dmobj as *mut *const usize as *mut c_void);
        S_OK
    } else if iid == IID_IPersist || iid == IID_IPersistStream {
        style_add_ref(this);
        ptr::write_unaligned(ppv, &mut (*this).vtbl_persist as *mut *const usize as *mut c_void);
        S_OK
    } else {
        E_NOINTERFACE
    }
}
unsafe extern "win64" fn style_add_ref(this: *mut DmStyleObj) -> u32 {
    if this.is_null() { 0 } else { (*this).refs.fetch_add(1, Ordering::AcqRel) + 1 }
}
unsafe extern "win64" fn style_release(this: *mut DmStyleObj) -> u32 {
    if this.is_null() { return 0; }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 { drop(Box::from_raw(this)); 0 } else { prev - 1 }
}
unsafe extern "win64" fn style_get_band(this: *mut DmStyleObj, pwsz_name: *const u16, pp_band: *mut *mut c_void) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    if pwsz_name.is_null() || pp_band.is_null() { return E_POINTER; }
    write_null_out(pp_band);
    let Some(name) = read_wstr_ptr(pwsz_name) else { return E_POINTER; };
    let exists = (*this).state.lock().unwrap_or_else(|e| e.into_inner()).bands.iter().any(|b| b.eq_ignore_ascii_case(&name));
    if !exists { return S_FALSE; }
    create_band_qi(&IID_IDirectMusicBand, pp_band)
}
unsafe extern "win64" fn style_enum_band(this: *mut DmStyleObj, dw_index: u32, pwsz_name: *mut u16) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    if pwsz_name.is_null() { return E_POINTER; }
    let st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    let Some(b) = st.bands.get(dw_index as usize) else { return S_FALSE; };
    write_wstr_ptr(pwsz_name, DMUS_MAX_NAME, b)
}
unsafe extern "win64" fn style_get_default_band(this: *mut DmStyleObj, pp_band: *mut *mut c_void) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    if pp_band.is_null() { return E_POINTER; }
    create_band_qi(&IID_IDirectMusicBand, pp_band)
}
unsafe extern "win64" fn style_enum_motif(this: *mut DmStyleObj, dw_index: u32, pwsz_name: *mut u16) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    if pwsz_name.is_null() { return E_POINTER; }
    let st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    let Some(m) = st.motifs.get(dw_index as usize) else { return S_FALSE; };
    write_wstr_ptr(pwsz_name, DMUS_MAX_NAME, m)
}
unsafe extern "win64" fn style_get_motif(this: *mut DmStyleObj, pwsz_name: *const u16, pp_seg: *mut *mut c_void) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    if pwsz_name.is_null() || pp_seg.is_null() { return E_POINTER; }
    write_null_out(pp_seg);
    let Some(name) = read_wstr_ptr(pwsz_name) else { return E_POINTER; };
    let exists = (*this).state.lock().unwrap_or_else(|e| e.into_inner()).motifs.iter().any(|m| m.eq_ignore_ascii_case(&name));
    if !exists { return S_FALSE; }
    create_segment_qi(&IID_IDirectMusicSegment, pp_seg)
}
unsafe extern "win64" fn style_get_default_chordmap(this: *mut DmStyleObj, pp_cm: *mut *mut c_void) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    if pp_cm.is_null() { return E_POINTER; }
    create_chordmap_qi(&IID_IDirectMusicChordMap, pp_cm)
}
unsafe extern "win64" fn style_enum_chordmap(this: *mut DmStyleObj, dw_index: u32, pwsz_name: *mut u16) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    if pwsz_name.is_null() { return E_POINTER; }
    let st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    let Some(c) = st.chordmaps.get(dw_index as usize) else { return S_FALSE; };
    write_wstr_ptr(pwsz_name, DMUS_MAX_NAME, c)
}
unsafe extern "win64" fn style_get_chordmap(this: *mut DmStyleObj, pwsz_name: *const u16, pp_cm: *mut *mut c_void) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    if pwsz_name.is_null() || pp_cm.is_null() { return E_POINTER; }
    write_null_out(pp_cm);
    let Some(name) = read_wstr_ptr(pwsz_name) else { return E_POINTER; };
    let exists = (*this).state.lock().unwrap_or_else(|e| e.into_inner()).chordmaps.iter().any(|c| c.eq_ignore_ascii_case(&name));
    if !exists { return S_FALSE; }
    create_chordmap_qi(&IID_IDirectMusicChordMap, pp_cm)
}
unsafe extern "win64" fn style_get_time_sig(this: *mut DmStyleObj, p_ts: *mut DmusTimeSignature) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    if p_ts.is_null() { return E_POINTER; }
    let ts = (*this).state.lock().unwrap_or_else(|e| e.into_inner()).time_sig;
    ptr::copy_nonoverlapping(
        &ts as *const DmusTimeSignature as *const u8,
        p_ts as *mut u8,
        std::mem::size_of::<DmusTimeSignature>(),
    );
    S_OK
}
unsafe extern "win64" fn style_get_embellishment_len(
    this: *mut DmStyleObj,
    _dw_type: u32,
    _dw_level: u32,
    pdw_min: *mut u32,
    pdw_max: *mut u32,
) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    if pdw_min.is_null() || pdw_max.is_null() { return E_POINTER; }
    ptr::write_unaligned(pdw_min, 1);
    ptr::write_unaligned(pdw_max, 1);
    S_OK
}
unsafe extern "win64" fn style_get_tempo(this: *mut DmStyleObj, p_tempo: *mut f64) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    if p_tempo.is_null() { return E_POINTER; }
    let t = (*this).state.lock().unwrap_or_else(|e| e.into_inner()).tempo;
    ptr::write_unaligned(p_tempo, t);
    S_OK
}
unsafe extern "win64" fn style_enum_pattern(
    this: *mut DmStyleObj,
    _dw_index: u32,
    _dw_pattern_type: u32,
    pwsz_name: *mut u16,
) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    if pwsz_name.is_null() { return E_POINTER; }
    S_FALSE
}

unsafe extern "win64" fn style_dm_qi(t: *mut c_void, r: *const Guid, p: *mut *mut c_void) -> HRESULT {
    if t.is_null() { E_INVALIDARG } else { style_qi(style_from_dm(t), r, p) }
}
unsafe extern "win64" fn style_dm_add_ref(t: *mut c_void) -> u32 {
    if t.is_null() { 0 } else { style_add_ref(style_from_dm(t)) }
}
unsafe extern "win64" fn style_dm_release(t: *mut c_void) -> u32 {
    if t.is_null() { 0 } else { style_release(style_from_dm(t)) }
}
unsafe extern "win64" fn style_dm_get_desc(t: *mut c_void, d: *mut DmusObjectDesc) -> HRESULT {
    if t.is_null() { return E_INVALIDARG; }
    (*style_from_dm(t)).state.lock().unwrap_or_else(|e| e.into_inner()).meta.get_descriptor(d)
}
unsafe extern "win64" fn style_dm_set_desc(t: *mut c_void, d: *const DmusObjectDesc) -> HRESULT {
    if t.is_null() { return E_INVALIDARG; }
    (*style_from_dm(t)).state.lock().unwrap_or_else(|e| e.into_inner()).meta.set_descriptor(d)
}
unsafe extern "win64" fn style_dm_parse_desc(t: *mut c_void, s: *mut c_void, d: *mut DmusObjectDesc) -> HRESULT {
    if t.is_null() { return E_INVALIDARG; }
    DmObjMeta::parse_descriptor(CLSID_DirectMusicStyle, s, d)
}
unsafe extern "win64" fn style_ps_qi(t: *mut c_void, r: *const Guid, p: *mut *mut c_void) -> HRESULT {
    if t.is_null() { E_INVALIDARG } else { style_qi(style_from_ps(t), r, p) }
}
unsafe extern "win64" fn style_ps_add_ref(t: *mut c_void) -> u32 {
    if t.is_null() { 0 } else { style_add_ref(style_from_ps(t)) }
}
unsafe extern "win64" fn style_ps_release(t: *mut c_void) -> u32 {
    if t.is_null() { 0 } else { style_release(style_from_ps(t)) }
}
unsafe extern "win64" fn style_ps_get_class_id(t: *mut c_void, p: *mut Guid) -> HRESULT {
    if t.is_null() { return E_INVALIDARG; }
    if p.is_null() { return E_POINTER; }
    write_guid(p, CLSID_DirectMusicStyle);
    S_OK
}
unsafe extern "win64" fn style_ps_is_dirty(t: *mut c_void) -> HRESULT {
    if t.is_null() { return E_INVALIDARG; }
    if (*style_from_ps(t)).state.lock().unwrap_or_else(|e| e.into_inner()).meta.dirty { S_OK } else { S_FALSE }
}
unsafe extern "win64" fn style_ps_load(t: *mut c_void, stm: *mut c_void) -> HRESULT {
    if t.is_null() { return E_INVALIDARG; }
    let data = match read_istream_all(stm) { Ok(d) => d, Err(hr) => return hr };
    let mut parsed_tempo: Option<f64> = None;
    if let Some(root) = crate::misc::dmusic::common::parse_riff_header(&data) {
        for sub in crate::misc::dmusic::common::iter_riff_subchunks(root.payload) {
            if &sub.id == b"styh" && sub.payload.len() >= 16 {
                let bpm = f64::from_le_bytes(sub.payload[8..16].try_into().unwrap_or([0; 8]));
                if bpm.is_finite() && bpm > 0.0 {
                    parsed_tempo = Some(bpm);
                }
            }
        }
    }
    let mut st = (*style_from_ps(t)).state.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(bpm) = parsed_tempo { st.tempo = bpm; }
    st.meta.apply_loaded_bytes(data);
    S_OK
}
unsafe extern "win64" fn style_ps_save(t: *mut c_void, stm: *mut c_void, clear: i32) -> HRESULT {
    if t.is_null() { return E_INVALIDARG; }
    let bytes = {
        let mut st = (*style_from_ps(t)).state.lock().unwrap_or_else(|e| e.into_inner());
        if clear != 0 { st.meta.dirty = false; }
        st.meta.raw_data.clone()
    };
    write_istream_all(stm, &bytes)
}
unsafe extern "win64" fn style_ps_get_size_max(t: *mut c_void, pcb: *mut u64) -> HRESULT {
    if t.is_null() { return E_INVALIDARG; }
    if pcb.is_null() { return E_POINTER; }
    let sz = (*style_from_ps(t)).state.lock().unwrap_or_else(|e| e.into_inner()).meta.raw_data.len() as u64;
    ptr::write_unaligned(pcb, sz);
    S_OK
}

// ---------------------------------------------------------------------------
// IDirectMusicPatternTrack (6 slots) + delegates Track8/IPersistStream
// ---------------------------------------------------------------------------

#[repr(C)]
struct DmPatternTrackObj {
    vtbl_pat: *const usize,
    refs: AtomicU32,
    inner_track: *mut c_void,
}

impl Drop for DmPatternTrackObj {
    fn drop(&mut self) {
        let t = self.inner_track;
        self.inner_track = ptr::null_mut();
        unsafe { crate::misc::dmusic::common::safe_com_release(t); }
    }
}

static PAT_VTBL: OnceLock<[usize; 6]> = OnceLock::new();

fn pat_vtbl() -> *const usize {
    PAT_VTBL
        .get_or_init(|| {
            register_vtable([
                pat_qi as *const () as usize,
                pat_add_ref as *const () as usize,
                pat_release as *const () as usize,
                pat_create_segment as *const () as usize,
                pat_set_variation as *const () as usize,
                pat_set_pattern_by_name as *const () as usize,
            ])
        })
        .as_ptr()
}

unsafe fn create_pattern_track_qi(riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    let mut trk: *mut c_void = ptr::null_mut();
    let hr = create_dmus_track_qi(CLSID_DirectMusicPatternTrack, &IID_IDirectMusicTrack8, &mut trk);
    if hr < 0 { return hr; }
    let obj = Box::into_raw(Box::new(DmPatternTrackObj {
        vtbl_pat: pat_vtbl(),
        refs: AtomicU32::new(1),
        inner_track: trk,
    }));
    let qhr = pat_qi(obj, riid, ppv);
    pat_release(obj);
    qhr
}

unsafe extern "win64" fn pat_qi(this: *mut DmPatternTrackObj, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if ppv.is_null() { return E_POINTER; }
    write_null_out(ppv);
    if this.is_null() { return E_INVALIDARG; }
    let Some(iid) = read_guid(riid) else { return E_POINTER; };
    if iid == IID_IUnknown || iid == IID_IDirectMusicPatternTrack {
        pat_add_ref(this);
        ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else if iid == IID_IDirectMusicTrack || iid == IID_IDirectMusicTrack8 || iid == IID_IPersist || iid == IID_IPersistStream {
        crate::com::com_call_qi((*this).inner_track, riid, ppv)
    } else {
        E_NOINTERFACE
    }
}
unsafe extern "win64" fn pat_add_ref(this: *mut DmPatternTrackObj) -> u32 {
    if this.is_null() { 0 } else { (*this).refs.fetch_add(1, Ordering::AcqRel) + 1 }
}
unsafe extern "win64" fn pat_release(this: *mut DmPatternTrackObj) -> u32 {
    if this.is_null() { return 0; }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 { drop(Box::from_raw(this)); 0 } else { prev - 1 }
}
unsafe extern "win64" fn pat_create_segment(
    this: *mut DmPatternTrackObj,
    _p_style: *mut c_void,
    pp_seg: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    if pp_seg.is_null() { return E_POINTER; }
    create_segment_qi(&IID_IDirectMusicSegment, pp_seg)
}
unsafe extern "win64" fn pat_set_variation(
    this: *mut DmPatternTrackObj,
    _p_seg_state: *mut c_void,
    _dw_variation_flags: u32,
    _dw_part: u32,
) -> HRESULT {
    if this.is_null() { E_INVALIDARG } else { S_OK }
}
unsafe extern "win64" fn pat_set_pattern_by_name(
    this: *mut DmPatternTrackObj,
    _p_seg_state: *mut c_void,
    _wsz_name: *const u16,
    _p_style: *mut c_void,
    _dw_pattern_type: u32,
    pdw_length: *mut u32,
) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    if !pdw_length.is_null() {
        ptr::write_unaligned(pdw_length, (DMUS_PPQ * 4) as u32);
    }
    S_OK
}

// ---------------------------------------------------------------------------
// DLL exports
// ---------------------------------------------------------------------------

const SUPPORTED_CLSIDS: &[Guid] = &[
    CLSID_DirectMusicStyle,
    CLSID_DirectMusicSection,
    CLSID_DirectMusicPatternTrack,
    CLSID_DirectMusicChordTrack,
    CLSID_DirectMusicCommandTrack,
    CLSID_DirectMusicStyleTrack,
    CLSID_DirectMusicMotifTrack,
    CLSID_DirectMusicMuteTrack,
    CLSID_DirectMusicMelodyFormulationTrack,
];

pub(crate) unsafe fn create_dmstyle_instance(
    clsid: Guid,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if clsid == CLSID_DirectMusicStyle {
        create_style_qi(riid, ppv)
    } else if clsid == CLSID_DirectMusicPatternTrack {
        create_pattern_track_qi(riid, ppv)
    } else if clsid == CLSID_DirectMusicSection {
        create_simple_dmobj_qi(CLSID_DirectMusicSection, riid, ppv)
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
    dmus_get_class_object(rclsid, riid, ppv, SUPPORTED_CLSIDS, create_dmstyle_instance)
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
    use crate::misc::dmusic::common::call_slot;

    #[test]
    fn style_and_pattern_track() {
        unsafe {
            let mut cf: *mut c_void = ptr::null_mut();
            assert_eq!(DllGetClassObject(&CLSID_DirectMusicStyle, &IID_IClassFactory, &mut cf), S_OK);
            let mut style: *mut c_void = ptr::null_mut();
            assert_eq!(
                call_slot(cf, 3, 0, &IID_IDirectMusicStyle8 as *const Guid as u64, &mut style as *mut *mut c_void as u64, 0, 0, 0, 0) as HRESULT,
                S_OK
            );
            com_call_release(cf);

            let mut tempo = 0.0f64;
            assert_eq!(call_slot(style, 13, &mut tempo as *mut f64 as u64, 0, 0, 0, 0, 0, 0) as HRESULT, S_OK);
            assert!((tempo - 120.0).abs() < 1e-6);

            let mut band: *mut c_void = ptr::null_mut();
            assert_eq!(call_slot(style, 5, &mut band as *mut *mut c_void as u64, 0, 0, 0, 0, 0, 0) as HRESULT, S_OK);
            assert!(!band.is_null());
            com_call_release(band);
            com_call_release(style);

            let mut pat: *mut c_void = ptr::null_mut();
            assert_eq!(create_pattern_track_qi(&IID_IDirectMusicPatternTrack, &mut pat), S_OK);
            let mut seg: *mut c_void = ptr::null_mut();
            assert_eq!(call_slot(pat, 3, 0, &mut seg as *mut *mut c_void as u64, 0, 0, 0, 0, 0) as HRESULT, S_OK);
            assert!(!seg.is_null());
            com_call_release(seg);
            com_call_release(pat);
        }
    }
}
