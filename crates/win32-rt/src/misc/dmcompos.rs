// Ported from Wine 11.23 dlls/dmcompos/ (LGPL-2.1-or-later)
//
// DirectMusic Composer (`dmcompos.dll`):
//   CLSID_DirectMusicComposer       -> IDirectMusicComposer
//   CLSID_DirectMusicChordMap       -> IDirectMusicChordMap + IDirectMusicObject + IPersistStream
//   CLSID_DirectMusicTemplate       -> IDirectMusicObject + IPersistStream
//   CLSID_DirectMusicChordMapTrack  -> IDirectMusicTrack8 + IPersistStream
//   CLSID_DirectMusicSignPostTrack  -> IDirectMusicTrack8 + IPersistStream

#![allow(non_snake_case, non_camel_case_types, non_upper_case_globals)]

use crate::com::{
    com_add_ref, com_release, qi_helper, read_guid, register_vtable, register_vtable_once,
    write_guid, write_null_out, ComObj, Guid, IID_IUnknown,
};
use crate::misc::dmime::{create_segment_qi, create_segment_state};
use crate::misc::dmusic::common::{
    create_dmus_track_qi, create_simple_dmobj_qi, dmus_get_class_object, read_istream_all,
    write_istream_all, DmObjMeta, DmusObjectDesc, CLASS_E_CLASSNOTAVAILABLE,
    CLSID_DirectMusicChordMap, CLSID_DirectMusicChordMapTrack, CLSID_DirectMusicComposer,
    CLSID_DirectMusicSignPostTrack, CLSID_DirectMusicTemplate, IID_IDirectMusicChordMap,
    IID_IDirectMusicComposer, IID_IDirectMusicObject, IID_IDirectMusicSegment, IID_IPersist,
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
// IDirectMusicChordMap + IDirectMusicObject + IPersistStream
// ---------------------------------------------------------------------------

struct ChordMapState {
    meta: DmObjMeta,
    scale: u32,
}

#[repr(C)]
struct DmChordMapObj {
    vtbl_cm: *const usize,
    vtbl_dmobj: *const usize,
    vtbl_persist: *const usize,
    refs: AtomicU32,
    state: Mutex<ChordMapState>,
}

static CM_VTBL: OnceLock<[usize; 4]> = OnceLock::new();
static CM_DM_VTBL: OnceLock<[usize; 6]> = OnceLock::new();
static CM_PS_VTBL: OnceLock<[usize; 8]> = OnceLock::new();

fn cm_vtbl() -> *const usize {
    CM_VTBL
        .get_or_init(|| {
            register_vtable([
                cm_qi as *const () as usize,
                cm_add_ref as *const () as usize,
                cm_release as *const () as usize,
                cm_get_scale as *const () as usize,
            ])
        })
        .as_ptr()
}

fn cm_dm_vtbl() -> *const usize {
    CM_DM_VTBL
        .get_or_init(|| {
            register_vtable([
                cm_dm_qi as *const () as usize,
                cm_dm_add_ref as *const () as usize,
                cm_dm_release as *const () as usize,
                cm_dm_get_desc as *const () as usize,
                cm_dm_set_desc as *const () as usize,
                cm_dm_parse_desc as *const () as usize,
            ])
        })
        .as_ptr()
}

fn cm_ps_vtbl() -> *const usize {
    CM_PS_VTBL
        .get_or_init(|| {
            register_vtable([
                cm_ps_qi as *const () as usize,
                cm_ps_add_ref as *const () as usize,
                cm_ps_release as *const () as usize,
                cm_ps_get_class_id as *const () as usize,
                cm_ps_is_dirty as *const () as usize,
                cm_ps_load as *const () as usize,
                cm_ps_save as *const () as usize,
                cm_ps_get_size_max as *const () as usize,
            ])
        })
        .as_ptr()
}

pub(crate) unsafe fn create_chordmap_qi(riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    let obj = Box::into_raw(Box::new(DmChordMapObj {
        vtbl_cm: cm_vtbl(),
        vtbl_dmobj: cm_dm_vtbl(),
        vtbl_persist: cm_ps_vtbl(),
        refs: AtomicU32::new(1),
        state: Mutex::new(ChordMapState {
            meta: DmObjMeta::new(CLSID_DirectMusicChordMap),
            scale: 0x00AB_5AB5, // C major scale bitmask
        }),
    }));
    let hr = cm_qi(obj, riid, ppv);
    cm_release(obj);
    hr
}

unsafe fn cm_from_dm(p: *mut c_void) -> *mut DmChordMapObj {
    (p as *mut u8).sub(std::mem::offset_of!(DmChordMapObj, vtbl_dmobj)) as *mut DmChordMapObj
}
unsafe fn cm_from_ps(p: *mut c_void) -> *mut DmChordMapObj {
    (p as *mut u8).sub(std::mem::offset_of!(DmChordMapObj, vtbl_persist)) as *mut DmChordMapObj
}

unsafe extern "win64" fn cm_qi(this: *mut DmChordMapObj, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if ppv.is_null() { return E_POINTER; }
    write_null_out(ppv);
    if this.is_null() { return E_INVALIDARG; }
    let Some(iid) = read_guid(riid) else { return E_POINTER; };
    if iid == IID_IUnknown || iid == IID_IDirectMusicChordMap {
        cm_add_ref(this);
        ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else if iid == IID_IDirectMusicObject {
        cm_add_ref(this);
        ptr::write_unaligned(ppv, &mut (*this).vtbl_dmobj as *mut *const usize as *mut c_void);
        S_OK
    } else if iid == IID_IPersist || iid == IID_IPersistStream {
        cm_add_ref(this);
        ptr::write_unaligned(ppv, &mut (*this).vtbl_persist as *mut *const usize as *mut c_void);
        S_OK
    } else {
        E_NOINTERFACE
    }
}
unsafe extern "win64" fn cm_add_ref(this: *mut DmChordMapObj) -> u32 {
    if this.is_null() { 0 } else { (*this).refs.fetch_add(1, Ordering::AcqRel) + 1 }
}
unsafe extern "win64" fn cm_release(this: *mut DmChordMapObj) -> u32 {
    if this.is_null() { return 0; }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 { drop(Box::from_raw(this)); 0 } else { prev - 1 }
}
unsafe extern "win64" fn cm_get_scale(this: *mut DmChordMapObj, pdw_scale: *mut u32) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    if pdw_scale.is_null() { return E_POINTER; }
    ptr::write_unaligned(pdw_scale, (*this).state.lock().unwrap_or_else(|e| e.into_inner()).scale);
    S_OK
}
unsafe extern "win64" fn cm_dm_qi(t: *mut c_void, r: *const Guid, p: *mut *mut c_void) -> HRESULT {
    if t.is_null() { E_INVALIDARG } else { cm_qi(cm_from_dm(t), r, p) }
}
unsafe extern "win64" fn cm_dm_add_ref(t: *mut c_void) -> u32 {
    if t.is_null() { 0 } else { cm_add_ref(cm_from_dm(t)) }
}
unsafe extern "win64" fn cm_dm_release(t: *mut c_void) -> u32 {
    if t.is_null() { 0 } else { cm_release(cm_from_dm(t)) }
}
unsafe extern "win64" fn cm_dm_get_desc(t: *mut c_void, d: *mut DmusObjectDesc) -> HRESULT {
    if t.is_null() { return E_INVALIDARG; }
    (*cm_from_dm(t)).state.lock().unwrap_or_else(|e| e.into_inner()).meta.get_descriptor(d)
}
unsafe extern "win64" fn cm_dm_set_desc(t: *mut c_void, d: *const DmusObjectDesc) -> HRESULT {
    if t.is_null() { return E_INVALIDARG; }
    (*cm_from_dm(t)).state.lock().unwrap_or_else(|e| e.into_inner()).meta.set_descriptor(d)
}
unsafe extern "win64" fn cm_dm_parse_desc(t: *mut c_void, s: *mut c_void, d: *mut DmusObjectDesc) -> HRESULT {
    if t.is_null() { return E_INVALIDARG; }
    DmObjMeta::parse_descriptor(CLSID_DirectMusicChordMap, s, d)
}
unsafe extern "win64" fn cm_ps_qi(t: *mut c_void, r: *const Guid, p: *mut *mut c_void) -> HRESULT {
    if t.is_null() { E_INVALIDARG } else { cm_qi(cm_from_ps(t), r, p) }
}
unsafe extern "win64" fn cm_ps_add_ref(t: *mut c_void) -> u32 {
    if t.is_null() { 0 } else { cm_add_ref(cm_from_ps(t)) }
}
unsafe extern "win64" fn cm_ps_release(t: *mut c_void) -> u32 {
    if t.is_null() { 0 } else { cm_release(cm_from_ps(t)) }
}
unsafe extern "win64" fn cm_ps_get_class_id(t: *mut c_void, p: *mut Guid) -> HRESULT {
    if t.is_null() { return E_INVALIDARG; }
    if p.is_null() { return E_POINTER; }
    write_guid(p, CLSID_DirectMusicChordMap);
    S_OK
}
unsafe extern "win64" fn cm_ps_is_dirty(t: *mut c_void) -> HRESULT {
    if t.is_null() { return E_INVALIDARG; }
    if (*cm_from_ps(t)).state.lock().unwrap_or_else(|e| e.into_inner()).meta.dirty { S_OK } else { S_FALSE }
}
unsafe extern "win64" fn cm_ps_load(t: *mut c_void, stm: *mut c_void) -> HRESULT {
    if t.is_null() { return E_INVALIDARG; }
    let data = match read_istream_all(stm) { Ok(d) => d, Err(hr) => return hr };
    (*cm_from_ps(t)).state.lock().unwrap_or_else(|e| e.into_inner()).meta.apply_loaded_bytes(data);
    S_OK
}
unsafe extern "win64" fn cm_ps_save(t: *mut c_void, stm: *mut c_void, clear: i32) -> HRESULT {
    if t.is_null() { return E_INVALIDARG; }
    let bytes = {
        let mut st = (*cm_from_ps(t)).state.lock().unwrap_or_else(|e| e.into_inner());
        if clear != 0 { st.meta.dirty = false; }
        st.meta.raw_data.clone()
    };
    write_istream_all(stm, &bytes)
}
unsafe extern "win64" fn cm_ps_get_size_max(t: *mut c_void, pcb: *mut u64) -> HRESULT {
    if t.is_null() { return E_INVALIDARG; }
    if pcb.is_null() { return E_POINTER; }
    let sz = (*cm_from_ps(t)).state.lock().unwrap_or_else(|e| e.into_inner()).meta.raw_data.len() as u64;
    ptr::write_unaligned(pcb, sz);
    S_OK
}

// ---------------------------------------------------------------------------
// IDirectMusicComposer (9 slots)
// ---------------------------------------------------------------------------

struct ComposerInner;

static COMPOSER_VTBL: OnceLock<[usize; 9]> = OnceLock::new();

fn composer_vtbl() -> *const usize {
    register_vtable_once(&COMPOSER_VTBL, || {
        [
            comp_qi as *const () as usize,
            com_add_ref::<ComposerInner> as *const () as usize,
            com_release::<ComposerInner> as *const () as usize,
            comp_from_template as *const () as usize,
            comp_from_shape as *const () as usize,
            comp_transition as *const () as usize,
            comp_auto_transition as *const () as usize,
            comp_template_from_shape as *const () as usize,
            comp_change_chord_map as *const () as usize,
        ]
    })
}

unsafe extern "win64" fn comp_qi(
    this: *mut ComObj<ComposerInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IDirectMusicComposer])
}

unsafe extern "win64" fn comp_from_template(
    this: *mut ComObj<ComposerInner>,
    _p_style: *mut c_void,
    _p_template: *mut c_void,
    _w_activity: u16,
    _p_chordmap: *mut c_void,
    pp_segment: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    if pp_segment.is_null() { return E_POINTER; }
    create_segment_qi(&IID_IDirectMusicSegment, pp_segment)
}

unsafe extern "win64" fn comp_from_shape(
    this: *mut ComObj<ComposerInner>,
    _p_style: *mut c_void,
    _w_num_measures: u16,
    _w_shape: u16,
    _w_activity: u16,
    _f_intro: i32,
    _f_end: i32,
    _p_chordmap: *mut c_void,
    pp_segment: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    if pp_segment.is_null() { return E_POINTER; }
    create_segment_qi(&IID_IDirectMusicSegment, pp_segment)
}

unsafe extern "win64" fn comp_transition(
    this: *mut ComObj<ComposerInner>,
    _p_from_seg: *mut c_void,
    _p_to_seg: *mut c_void,
    _mt_time: i32,
    _w_command: u16,
    _dw_flags: u32,
    _p_chordmap: *mut c_void,
    pp_trans_seg: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    if pp_trans_seg.is_null() { return E_POINTER; }
    create_segment_qi(&IID_IDirectMusicSegment, pp_trans_seg)
}

unsafe extern "win64" fn comp_auto_transition(
    this: *mut ComObj<ComposerInner>,
    _p_perf: *mut c_void,
    p_to_seg: *mut c_void,
    _w_command: u16,
    _dw_flags: u32,
    _p_chordmap: *mut c_void,
    pp_trans_seg: *mut *mut c_void,
    pp_to_seg_state: *mut *mut c_void,
    pp_trans_seg_state: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    let mut trans_seg: *mut c_void = ptr::null_mut();
    let hr = create_segment_qi(&IID_IDirectMusicSegment, &mut trans_seg);
    if hr < 0 { return hr; }
    if !pp_to_seg_state.is_null() {
        ptr::write_unaligned(pp_to_seg_state, create_segment_state(p_to_seg, 0, 0, 0));
    }
    if !pp_trans_seg_state.is_null() {
        ptr::write_unaligned(pp_trans_seg_state, create_segment_state(trans_seg, 0, 0, 0));
    }
    if !pp_trans_seg.is_null() {
        ptr::write_unaligned(pp_trans_seg, trans_seg);
    } else {
        crate::misc::dmusic::common::safe_com_release(trans_seg);
    }
    S_OK
}

unsafe extern "win64" fn comp_template_from_shape(
    this: *mut ComObj<ComposerInner>,
    _w_num_measures: u16,
    _w_shape: u16,
    _f_intro: i32,
    _f_end: i32,
    _w_end_len: u16,
    pp_template: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    if pp_template.is_null() { return E_POINTER; }
    create_segment_qi(&IID_IDirectMusicSegment, pp_template)
}

unsafe extern "win64" fn comp_change_chord_map(
    this: *mut ComObj<ComposerInner>,
    p_segment: *mut c_void,
    _f_track_scale: i32,
    p_chordmap: *mut c_void,
) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    if p_segment.is_null() || p_chordmap.is_null() { return E_POINTER; }
    S_OK
}

// ---------------------------------------------------------------------------
// DLL exports
// ---------------------------------------------------------------------------

const SUPPORTED_CLSIDS: &[Guid] = &[
    CLSID_DirectMusicComposer,
    CLSID_DirectMusicChordMap,
    CLSID_DirectMusicTemplate,
    CLSID_DirectMusicChordMapTrack,
    CLSID_DirectMusicSignPostTrack,
];

pub(crate) unsafe fn create_dmcompos_instance(
    clsid: Guid,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if clsid == CLSID_DirectMusicComposer {
        let obj = ComObj::new(composer_vtbl(), ComposerInner);
        let hr = comp_qi(obj, riid, ppv);
        com_release(obj);
        hr
    } else if clsid == CLSID_DirectMusicChordMap {
        create_chordmap_qi(riid, ppv)
    } else if clsid == CLSID_DirectMusicTemplate {
        create_simple_dmobj_qi(CLSID_DirectMusicTemplate, riid, ppv)
    } else if clsid == CLSID_DirectMusicChordMapTrack || clsid == CLSID_DirectMusicSignPostTrack {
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
    dmus_get_class_object(rclsid, riid, ppv, SUPPORTED_CLSIDS, create_dmcompos_instance)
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
    fn composer_and_chordmap() {
        unsafe {
            let mut cf: *mut c_void = ptr::null_mut();
            assert_eq!(DllGetClassObject(&CLSID_DirectMusicComposer, &IID_IClassFactory, &mut cf), S_OK);
            let mut comp: *mut c_void = ptr::null_mut();
            assert_eq!(
                call_slot(cf, 3, 0, &IID_IDirectMusicComposer as *const Guid as u64, &mut comp as *mut *mut c_void as u64, 0, 0, 0, 0) as HRESULT,
                S_OK
            );
            com_call_release(cf);

            let mut seg: *mut c_void = ptr::null_mut();
            assert_eq!(
                call_slot(comp, 3, 0, 0, 1, 0, &mut seg as *mut *mut c_void as u64, 0, 0) as HRESULT,
                S_OK
            );
            assert!(!seg.is_null());
            com_call_release(seg);
            com_call_release(comp);

            let mut cm: *mut c_void = ptr::null_mut();
            assert_eq!(create_chordmap_qi(&IID_IDirectMusicChordMap, &mut cm), S_OK);
            let mut scale = 0u32;
            assert_eq!(call_slot(cm, 3, &mut scale as *mut u32 as u64, 0, 0, 0, 0, 0, 0) as HRESULT, S_OK);
            assert_ne!(scale, 0);
            com_call_release(cm);
        }
    }
}
