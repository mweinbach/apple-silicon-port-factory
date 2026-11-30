// Ported from Wine 11.23 dlls/dmband/ (LGPL-2.1-or-later)
//
// DirectMusic Band (`dmband.dll`):
//   CLSID_DirectMusicBand      -> IDirectMusicBand + IDirectMusicObject + IPersistStream
//   CLSID_DirectMusicBandTrack -> IDirectMusicTrack8 + IPersistStream

#![allow(non_snake_case, non_camel_case_types, non_upper_case_globals)]

use crate::com::{read_guid, register_vtable, write_guid, write_null_out, Guid, IID_IUnknown};
use crate::misc::dmime::create_segment_qi;
use crate::misc::dmusic::common::{
    create_dmus_track_qi, dmus_get_class_object, read_istream_all, write_istream_all, DmObjMeta,
    DmusObjectDesc, CLASS_E_CLASSNOTAVAILABLE, CLSID_DirectMusicBand, CLSID_DirectMusicBandTrack,
    IID_IDirectMusicBand, IID_IDirectMusicObject, IID_IDirectMusicSegment, IID_IPersist,
    IID_IPersistStream,
};
use crate::types::*;
use std::ffi::c_void;
use std::ptr;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

struct BandState {
    meta: DmObjMeta,
    downloaded: bool,
}

#[repr(C)]
struct DmBandObj {
    vtbl_band: *const usize,
    vtbl_dmobj: *const usize,
    vtbl_persist: *const usize,
    refs: AtomicU32,
    state: Mutex<BandState>,
}

static BAND_VTBL: OnceLock<[usize; 6]> = OnceLock::new();
static BAND_DM_VTBL: OnceLock<[usize; 6]> = OnceLock::new();
static BAND_PS_VTBL: OnceLock<[usize; 8]> = OnceLock::new();

fn band_vtbl() -> *const usize {
    BAND_VTBL
        .get_or_init(|| {
            register_vtable([
                band_qi as *const () as usize,
                band_add_ref as *const () as usize,
                band_release as *const () as usize,
                band_create_segment as *const () as usize,
                band_download as *const () as usize,
                band_unload as *const () as usize,
            ])
        })
        .as_ptr()
}

fn band_dm_vtbl() -> *const usize {
    BAND_DM_VTBL
        .get_or_init(|| {
            register_vtable([
                band_dm_qi as *const () as usize,
                band_dm_add_ref as *const () as usize,
                band_dm_release as *const () as usize,
                band_dm_get_desc as *const () as usize,
                band_dm_set_desc as *const () as usize,
                band_dm_parse_desc as *const () as usize,
            ])
        })
        .as_ptr()
}

fn band_ps_vtbl() -> *const usize {
    BAND_PS_VTBL
        .get_or_init(|| {
            register_vtable([
                band_ps_qi as *const () as usize,
                band_ps_add_ref as *const () as usize,
                band_ps_release as *const () as usize,
                band_ps_get_class_id as *const () as usize,
                band_ps_is_dirty as *const () as usize,
                band_ps_load as *const () as usize,
                band_ps_save as *const () as usize,
                band_ps_get_size_max as *const () as usize,
            ])
        })
        .as_ptr()
}

pub(crate) unsafe fn create_band_qi(riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    let obj = Box::into_raw(Box::new(DmBandObj {
        vtbl_band: band_vtbl(),
        vtbl_dmobj: band_dm_vtbl(),
        vtbl_persist: band_ps_vtbl(),
        refs: AtomicU32::new(1),
        state: Mutex::new(BandState {
            meta: DmObjMeta::new(CLSID_DirectMusicBand),
            downloaded: false,
        }),
    }));
    let hr = band_qi(obj, riid, ppv);
    band_release(obj);
    hr
}

unsafe fn band_from_dm(p: *mut c_void) -> *mut DmBandObj {
    (p as *mut u8).sub(std::mem::offset_of!(DmBandObj, vtbl_dmobj)) as *mut DmBandObj
}
unsafe fn band_from_ps(p: *mut c_void) -> *mut DmBandObj {
    (p as *mut u8).sub(std::mem::offset_of!(DmBandObj, vtbl_persist)) as *mut DmBandObj
}

unsafe extern "win64" fn band_qi(
    this: *mut DmBandObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() { return E_POINTER; }
    write_null_out(ppv);
    if this.is_null() { return E_INVALIDARG; }
    let Some(iid) = read_guid(riid) else { return E_POINTER; };
    if iid == IID_IUnknown || iid == IID_IDirectMusicBand {
        band_add_ref(this);
        ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else if iid == IID_IDirectMusicObject {
        band_add_ref(this);
        ptr::write_unaligned(ppv, &mut (*this).vtbl_dmobj as *mut *const usize as *mut c_void);
        S_OK
    } else if iid == IID_IPersist || iid == IID_IPersistStream {
        band_add_ref(this);
        ptr::write_unaligned(ppv, &mut (*this).vtbl_persist as *mut *const usize as *mut c_void);
        S_OK
    } else {
        E_NOINTERFACE
    }
}
unsafe extern "win64" fn band_add_ref(this: *mut DmBandObj) -> u32 {
    if this.is_null() { 0 } else { (*this).refs.fetch_add(1, Ordering::AcqRel) + 1 }
}
unsafe extern "win64" fn band_release(this: *mut DmBandObj) -> u32 {
    if this.is_null() { return 0; }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 { drop(Box::from_raw(this)); 0 } else { prev - 1 }
}
unsafe extern "win64" fn band_create_segment(
    this: *mut DmBandObj,
    pp_segment: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    if pp_segment.is_null() { return E_POINTER; }
    create_segment_qi(&IID_IDirectMusicSegment, pp_segment)
}
unsafe extern "win64" fn band_download(
    this: *mut DmBandObj,
    p_perf: *mut c_void,
) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    if p_perf.is_null() { return E_POINTER; }
    (*this).state.lock().unwrap_or_else(|e| e.into_inner()).downloaded = true;
    S_OK
}
unsafe extern "win64" fn band_unload(
    this: *mut DmBandObj,
    p_perf: *mut c_void,
) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    if p_perf.is_null() { return E_POINTER; }
    (*this).state.lock().unwrap_or_else(|e| e.into_inner()).downloaded = false;
    S_OK
}

unsafe extern "win64" fn band_dm_qi(t: *mut c_void, r: *const Guid, p: *mut *mut c_void) -> HRESULT {
    if t.is_null() { E_INVALIDARG } else { band_qi(band_from_dm(t), r, p) }
}
unsafe extern "win64" fn band_dm_add_ref(t: *mut c_void) -> u32 {
    if t.is_null() { 0 } else { band_add_ref(band_from_dm(t)) }
}
unsafe extern "win64" fn band_dm_release(t: *mut c_void) -> u32 {
    if t.is_null() { 0 } else { band_release(band_from_dm(t)) }
}
unsafe extern "win64" fn band_dm_get_desc(t: *mut c_void, d: *mut DmusObjectDesc) -> HRESULT {
    if t.is_null() { return E_INVALIDARG; }
    (*band_from_dm(t)).state.lock().unwrap_or_else(|e| e.into_inner()).meta.get_descriptor(d)
}
unsafe extern "win64" fn band_dm_set_desc(t: *mut c_void, d: *const DmusObjectDesc) -> HRESULT {
    if t.is_null() { return E_INVALIDARG; }
    (*band_from_dm(t)).state.lock().unwrap_or_else(|e| e.into_inner()).meta.set_descriptor(d)
}
unsafe extern "win64" fn band_dm_parse_desc(t: *mut c_void, s: *mut c_void, d: *mut DmusObjectDesc) -> HRESULT {
    if t.is_null() { return E_INVALIDARG; }
    DmObjMeta::parse_descriptor(CLSID_DirectMusicBand, s, d)
}
unsafe extern "win64" fn band_ps_qi(t: *mut c_void, r: *const Guid, p: *mut *mut c_void) -> HRESULT {
    if t.is_null() { E_INVALIDARG } else { band_qi(band_from_ps(t), r, p) }
}
unsafe extern "win64" fn band_ps_add_ref(t: *mut c_void) -> u32 {
    if t.is_null() { 0 } else { band_add_ref(band_from_ps(t)) }
}
unsafe extern "win64" fn band_ps_release(t: *mut c_void) -> u32 {
    if t.is_null() { 0 } else { band_release(band_from_ps(t)) }
}
unsafe extern "win64" fn band_ps_get_class_id(t: *mut c_void, p: *mut Guid) -> HRESULT {
    if t.is_null() { return E_INVALIDARG; }
    if p.is_null() { return E_POINTER; }
    write_guid(p, CLSID_DirectMusicBand);
    S_OK
}
unsafe extern "win64" fn band_ps_is_dirty(t: *mut c_void) -> HRESULT {
    if t.is_null() { return E_INVALIDARG; }
    if (*band_from_ps(t)).state.lock().unwrap_or_else(|e| e.into_inner()).meta.dirty { S_OK } else { S_FALSE }
}
unsafe extern "win64" fn band_ps_load(t: *mut c_void, stm: *mut c_void) -> HRESULT {
    if t.is_null() { return E_INVALIDARG; }
    let data = match read_istream_all(stm) { Ok(d) => d, Err(hr) => return hr };
    (*band_from_ps(t)).state.lock().unwrap_or_else(|e| e.into_inner()).meta.apply_loaded_bytes(data);
    S_OK
}
unsafe extern "win64" fn band_ps_save(t: *mut c_void, stm: *mut c_void, clear: i32) -> HRESULT {
    if t.is_null() { return E_INVALIDARG; }
    let bytes = {
        let mut st = (*band_from_ps(t)).state.lock().unwrap_or_else(|e| e.into_inner());
        if clear != 0 { st.meta.dirty = false; }
        st.meta.raw_data.clone()
    };
    write_istream_all(stm, &bytes)
}
unsafe extern "win64" fn band_ps_get_size_max(t: *mut c_void, pcb: *mut u64) -> HRESULT {
    if t.is_null() { return E_INVALIDARG; }
    if pcb.is_null() { return E_POINTER; }
    let sz = (*band_from_ps(t)).state.lock().unwrap_or_else(|e| e.into_inner()).meta.raw_data.len() as u64;
    ptr::write_unaligned(pcb, sz);
    S_OK
}

pub(crate) unsafe fn create_dmband_instance(
    clsid: Guid,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if clsid == CLSID_DirectMusicBand {
        create_band_qi(riid, ppv)
    } else if clsid == CLSID_DirectMusicBandTrack {
        create_dmus_track_qi(CLSID_DirectMusicBandTrack, riid, ppv)
    } else {
        CLASS_E_CLASSNOTAVAILABLE
    }
}

pub unsafe extern "win64" fn DllGetClassObject(
    rclsid: *const Guid,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    dmus_get_class_object(
        rclsid,
        riid,
        ppv,
        &[CLSID_DirectMusicBand, CLSID_DirectMusicBandTrack],
        create_dmband_instance,
    )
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
    use crate::misc::dmusic::common::{call_slot, IID_IDirectMusicTrack8};

    #[test]
    fn band_and_band_track_creation() {
        unsafe {
            let mut cf: *mut c_void = ptr::null_mut();
            assert_eq!(DllGetClassObject(&CLSID_DirectMusicBand, &IID_IClassFactory, &mut cf), S_OK);
            let mut band: *mut c_void = ptr::null_mut();
            assert_eq!(
                call_slot(cf, 3, 0, &IID_IDirectMusicBand as *const Guid as u64, &mut band as *mut *mut c_void as u64, 0, 0, 0, 0) as HRESULT,
                S_OK
            );
            com_call_release(cf);

            let mut seg: *mut c_void = ptr::null_mut();
            assert_eq!(call_slot(band, 3, &mut seg as *mut *mut c_void as u64, 0, 0, 0, 0, 0, 0) as HRESULT, S_OK);
            assert!(!seg.is_null());
            com_call_release(seg);
            com_call_release(band);

            let mut track: *mut c_void = ptr::null_mut();
            assert_eq!(create_dmband_instance(CLSID_DirectMusicBandTrack, &IID_IDirectMusicTrack8, &mut track), S_OK);
            com_call_release(track);
        }
    }
}
