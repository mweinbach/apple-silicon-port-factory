// Ported from Wine 11.23 dlls/dswave/ and dlls/dmusic/wave.c (LGPL-2.1-or-later)
//
// DirectSound / DirectMusic Wave Object (`dswave.dll`):
//   CLSID_DirectSoundWave -> IDirectMusicObject + IPersistStream (RIFF WAVE parser)

#![allow(non_snake_case, non_camel_case_types, non_upper_case_globals)]

use crate::com::{read_guid, register_vtable, write_guid, write_null_out, Guid, IID_IUnknown};
use crate::misc::dmusic::common::{
    dmus_get_class_object, iter_riff_subchunks, parse_riff_header, read_istream_all,
    write_istream_all, DmObjMeta, DmusObjectDesc, CLASS_E_CLASSNOTAVAILABLE, CLSID_DirectSoundWave,
    IID_IDirectMusicObject, IID_IPersist, IID_IPersistStream,
};
use crate::types::*;
use std::ffi::c_void;
use std::ptr;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

struct WaveState {
    meta: DmObjMeta,
    format_tag: u16,
    channels: u16,
    sample_rate: u32,
    avg_bytes_per_sec: u32,
    block_align: u16,
    bits_per_sample: u16,
    pcm_data: Vec<u8>,
}

impl WaveState {
    fn parse_wave_riff(&mut self, data: &[u8]) {
        if let Some(root) = parse_riff_header(data) {
            if root.form_type == Some(*b"WAVE") || root.form_type == Some(*b"wave") {
                for sub in iter_riff_subchunks(root.payload) {
                    if &sub.id == b"fmt " && sub.payload.len() >= 16 {
                        self.format_tag =
                            u16::from_le_bytes(sub.payload[0..2].try_into().unwrap_or([0; 2]));
                        self.channels =
                            u16::from_le_bytes(sub.payload[2..4].try_into().unwrap_or([0; 2]));
                        self.sample_rate =
                            u32::from_le_bytes(sub.payload[4..8].try_into().unwrap_or([0; 4]));
                        self.avg_bytes_per_sec =
                            u32::from_le_bytes(sub.payload[8..12].try_into().unwrap_or([0; 4]));
                        self.block_align =
                            u16::from_le_bytes(sub.payload[12..14].try_into().unwrap_or([0; 2]));
                        self.bits_per_sample =
                            u16::from_le_bytes(sub.payload[14..16].try_into().unwrap_or([0; 2]));
                    } else if &sub.id == b"data" {
                        self.pcm_data = sub.payload.to_vec();
                    }
                }
            }
        }
    }
}

#[repr(C)]
struct DsWaveObj {
    vtbl_dmobj: *const usize,
    vtbl_persist: *const usize,
    refs: AtomicU32,
    state: Mutex<WaveState>,
}

static WAVE_DM_VTBL: OnceLock<[usize; 6]> = OnceLock::new();
static WAVE_PS_VTBL: OnceLock<[usize; 8]> = OnceLock::new();

fn wave_dm_vtbl() -> *const usize {
    WAVE_DM_VTBL
        .get_or_init(|| {
            register_vtable([
                wave_qi as *const () as usize,
                wave_add_ref as *const () as usize,
                wave_release as *const () as usize,
                wave_get_desc as *const () as usize,
                wave_set_desc as *const () as usize,
                wave_parse_desc as *const () as usize,
            ])
        })
        .as_ptr()
}

fn wave_ps_vtbl() -> *const usize {
    WAVE_PS_VTBL
        .get_or_init(|| {
            register_vtable([
                wave_ps_qi as *const () as usize,
                wave_ps_add_ref as *const () as usize,
                wave_ps_release as *const () as usize,
                wave_ps_get_class_id as *const () as usize,
                wave_ps_is_dirty as *const () as usize,
                wave_ps_load as *const () as usize,
                wave_ps_save as *const () as usize,
                wave_ps_get_size_max as *const () as usize,
            ])
        })
        .as_ptr()
}

pub(crate) unsafe fn create_dswave_instance(
    clsid: Guid,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if clsid != CLSID_DirectSoundWave {
        return CLASS_E_CLASSNOTAVAILABLE;
    }
    let obj = Box::into_raw(Box::new(DsWaveObj {
        vtbl_dmobj: wave_dm_vtbl(),
        vtbl_persist: wave_ps_vtbl(),
        refs: AtomicU32::new(1),
        state: Mutex::new(WaveState {
            meta: DmObjMeta::new(CLSID_DirectSoundWave),
            format_tag: 1,
            channels: 1,
            sample_rate: 44_100,
            avg_bytes_per_sec: 88_200,
            block_align: 2,
            bits_per_sample: 16,
            pcm_data: Vec::new(),
        }),
    }));
    let hr = wave_qi(obj, riid, ppv);
    wave_release(obj);
    hr
}

unsafe fn wave_from_ps(p: *mut c_void) -> *mut DsWaveObj {
    (p as *mut u8).sub(std::mem::offset_of!(DsWaveObj, vtbl_persist)) as *mut DsWaveObj
}

unsafe extern "win64" fn wave_qi(this: *mut DsWaveObj, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if ppv.is_null() { return E_POINTER; }
    write_null_out(ppv);
    if this.is_null() { return E_INVALIDARG; }
    let Some(iid) = read_guid(riid) else { return E_POINTER; };
    if iid == IID_IUnknown || iid == IID_IDirectMusicObject {
        wave_add_ref(this);
        ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else if iid == IID_IPersist || iid == IID_IPersistStream {
        wave_add_ref(this);
        ptr::write_unaligned(ppv, &mut (*this).vtbl_persist as *mut *const usize as *mut c_void);
        S_OK
    } else {
        E_NOINTERFACE
    }
}
unsafe extern "win64" fn wave_add_ref(this: *mut DsWaveObj) -> u32 {
    if this.is_null() { 0 } else { (*this).refs.fetch_add(1, Ordering::AcqRel) + 1 }
}
unsafe extern "win64" fn wave_release(this: *mut DsWaveObj) -> u32 {
    if this.is_null() { return 0; }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 { drop(Box::from_raw(this)); 0 } else { prev - 1 }
}
unsafe extern "win64" fn wave_get_desc(this: *mut DsWaveObj, d: *mut DmusObjectDesc) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    (*this).state.lock().unwrap_or_else(|e| e.into_inner()).meta.get_descriptor(d)
}
unsafe extern "win64" fn wave_set_desc(this: *mut DsWaveObj, d: *const DmusObjectDesc) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    (*this).state.lock().unwrap_or_else(|e| e.into_inner()).meta.set_descriptor(d)
}
unsafe extern "win64" fn wave_parse_desc(this: *mut DsWaveObj, s: *mut c_void, d: *mut DmusObjectDesc) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    DmObjMeta::parse_descriptor(CLSID_DirectSoundWave, s, d)
}

unsafe extern "win64" fn wave_ps_qi(t: *mut c_void, r: *const Guid, p: *mut *mut c_void) -> HRESULT {
    if t.is_null() { E_INVALIDARG } else { wave_qi(wave_from_ps(t), r, p) }
}
unsafe extern "win64" fn wave_ps_add_ref(t: *mut c_void) -> u32 {
    if t.is_null() { 0 } else { wave_add_ref(wave_from_ps(t)) }
}
unsafe extern "win64" fn wave_ps_release(t: *mut c_void) -> u32 {
    if t.is_null() { 0 } else { wave_release(wave_from_ps(t)) }
}
unsafe extern "win64" fn wave_ps_get_class_id(t: *mut c_void, p: *mut Guid) -> HRESULT {
    if t.is_null() { return E_INVALIDARG; }
    if p.is_null() { return E_POINTER; }
    write_guid(p, CLSID_DirectSoundWave);
    S_OK
}
unsafe extern "win64" fn wave_ps_is_dirty(t: *mut c_void) -> HRESULT {
    if t.is_null() { return E_INVALIDARG; }
    if (*wave_from_ps(t)).state.lock().unwrap_or_else(|e| e.into_inner()).meta.dirty { S_OK } else { S_FALSE }
}
unsafe extern "win64" fn wave_ps_load(t: *mut c_void, stm: *mut c_void) -> HRESULT {
    if t.is_null() { return E_INVALIDARG; }
    let data = match read_istream_all(stm) { Ok(d) => d, Err(hr) => return hr };
    let mut st = (*wave_from_ps(t)).state.lock().unwrap_or_else(|e| e.into_inner());
    st.parse_wave_riff(&data);
    st.meta.apply_loaded_bytes(data);
    S_OK
}
unsafe extern "win64" fn wave_ps_save(t: *mut c_void, stm: *mut c_void, clear: i32) -> HRESULT {
    if t.is_null() { return E_INVALIDARG; }
    let bytes = {
        let mut st = (*wave_from_ps(t)).state.lock().unwrap_or_else(|e| e.into_inner());
        if clear != 0 { st.meta.dirty = false; }
        st.meta.raw_data.clone()
    };
    write_istream_all(stm, &bytes)
}
unsafe extern "win64" fn wave_ps_get_size_max(t: *mut c_void, pcb: *mut u64) -> HRESULT {
    if t.is_null() { return E_INVALIDARG; }
    if pcb.is_null() { return E_POINTER; }
    let sz = (*wave_from_ps(t)).state.lock().unwrap_or_else(|e| e.into_inner()).meta.raw_data.len() as u64;
    ptr::write_unaligned(pcb, sz);
    S_OK
}

pub unsafe extern "win64" fn DllGetClassObject(
    rclsid: *const Guid,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    dmus_get_class_object(rclsid, riid, ppv, &[CLSID_DirectSoundWave], create_dswave_instance)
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
    use crate::com::{com_call_qi, com_call_release, IID_IClassFactory};
    use crate::misc::dmusic::common::{call_slot, create_memory_istream};

    #[test]
    fn dswave_riff_load_and_duration() {
        unsafe {
            // Construct minimal 1-second 8000 Hz mono 16-bit PCM WAV
            let mut wav = Vec::new();
            wav.extend_from_slice(b"RIFF");
            let total_payload = 4 + (8 + 16) + (8 + 16000);
            wav.extend_from_slice(&(total_payload as u32).to_le_bytes());
            wav.extend_from_slice(b"WAVE");
            wav.extend_from_slice(b"fmt ");
            wav.extend_from_slice(&16u32.to_le_bytes());
            wav.extend_from_slice(&1u16.to_le_bytes());     // PCM
            wav.extend_from_slice(&1u16.to_le_bytes());     // mono
            wav.extend_from_slice(&8000u32.to_le_bytes());  // 8 kHz
            wav.extend_from_slice(&16000u32.to_le_bytes()); // avg bytes/sec
            wav.extend_from_slice(&2u16.to_le_bytes());     // block align
            wav.extend_from_slice(&16u16.to_le_bytes());    // bits/sample
            wav.extend_from_slice(b"data");
            wav.extend_from_slice(&16000u32.to_le_bytes());
            wav.resize(wav.len() + 16000, 0);

            let mut cf: *mut c_void = ptr::null_mut();
            assert_eq!(DllGetClassObject(&CLSID_DirectSoundWave, &IID_IClassFactory, &mut cf), S_OK);
            let mut dmobj: *mut c_void = ptr::null_mut();
            assert_eq!(
                call_slot(cf, 3, 0, &IID_IDirectMusicObject as *const Guid as u64, &mut dmobj as *mut *mut c_void as u64, 0, 0, 0, 0) as HRESULT,
                S_OK
            );
            com_call_release(cf);

            let mut ps: *mut c_void = ptr::null_mut();
            assert_eq!(com_call_qi(dmobj, &IID_IPersistStream, &mut ps), S_OK);
            let stm = create_memory_istream(wav);
            assert_eq!(call_slot(ps, 5, stm as u64, 0, 0, 0, 0, 0, 0) as HRESULT, S_OK);

            let raw = dmobj as *mut DsWaveObj;
            {
                let st = (*raw).state.lock().unwrap();
                assert_eq!(st.sample_rate, 8000);
                assert_eq!(st.pcm_data.len(), 16000);
                let frames = (st.pcm_data.len() / (st.block_align as usize)) as i128;
                let dur_100ns = ((frames * 10_000_000) / (st.sample_rate as i128)) as i64;
                assert_eq!(dur_100ns, 10_000_000);
            }

            com_call_release(stm);
            com_call_release(ps);
            com_call_release(dmobj);
        }
    }
}
