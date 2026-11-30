// Ported from Wine 11.23 dlls/dmscript/ (LGPL-2.1-or-later)
//
// DirectMusic Scripting (`dmscript.dll`):
//   CLSID_DirectMusicScript      -> IDirectMusicScript + IDirectMusicObject + IPersistStream
//   CLSID_DirectMusicScriptTrack -> IDirectMusicTrack8 + IPersistStream
//   Plus ScriptAutoImp*, ScriptSourceCodeLoader, AudioVBScript CLSIDs.

#![allow(non_snake_case, non_camel_case_types, non_upper_case_globals)]

use crate::com::{
    com_call_qi, read_guid, register_vtable, write_guid, write_null_out, Guid, IID_IUnknown,
};
use crate::misc::dmusic::common::{
    create_dmus_track_qi, create_simple_dmobj_qi, dmus_get_class_object, read_istream_all,
    read_wstr_ptr, safe_com_addref, safe_com_release, write_istream_all, write_wstr_ptr, DmObjMeta,
    DmusObjectDesc, CLASS_E_CLASSNOTAVAILABLE, CLSID_AudioVBScript, CLSID_DirectMusicScript,
    CLSID_DirectMusicScriptAutoImpAudioPath, CLSID_DirectMusicScriptAutoImpAudioPathConfig,
    CLSID_DirectMusicScriptAutoImpPerformance, CLSID_DirectMusicScriptAutoImpSegment,
    CLSID_DirectMusicScriptAutoImpSegmentState, CLSID_DirectMusicScriptAutoImpSong,
    CLSID_DirectMusicScriptSourceCodeLoader, CLSID_DirectMusicScriptTrack, DMUS_E_NOT_INIT,
    DMUS_E_SCRIPT_ROUTINE_NOT_FOUND, DMUS_E_SCRIPT_VARIABLE_NOT_FOUND, DMUS_MAX_NAME,
    IID_IDirectMusicObject, IID_IDirectMusicScript, IID_IPersist, IID_IPersistStream,
};
use crate::types::*;
use std::collections::HashMap;
use std::ffi::c_void;
use std::ptr;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

enum ScriptVar {
    Number(i32),
    Variant([u8; 24]),
    Object(usize), // refcounted COM pointer
}

struct ScriptState {
    meta: DmObjMeta,
    perf: usize,
    routines: Vec<String>,
    vars: HashMap<String, ScriptVar>,
}

impl Drop for ScriptState {
    fn drop(&mut self) {
        let perf = self.perf as *mut c_void;
        self.perf = 0;
        let objs: Vec<*mut c_void> = self
            .vars
            .drain()
            .filter_map(|(_, v)| match v {
                ScriptVar::Object(p) if p != 0 => Some(p as *mut c_void),
                _ => None,
            })
            .collect();
        unsafe {
            safe_com_release(perf);
            for p in objs {
                safe_com_release(p);
            }
        }
    }
}

#[repr(C)]
struct DmScriptObj {
    vtbl_script: *const usize,
    vtbl_dmobj: *const usize,
    vtbl_persist: *const usize,
    refs: AtomicU32,
    state: Mutex<ScriptState>,
}

static SCRIPT_VTBL: OnceLock<[usize; 13]> = OnceLock::new();
static SCRIPT_DM_VTBL: OnceLock<[usize; 6]> = OnceLock::new();
static SCRIPT_PS_VTBL: OnceLock<[usize; 8]> = OnceLock::new();

fn script_vtbl() -> *const usize {
    SCRIPT_VTBL
        .get_or_init(|| {
            register_vtable([
                script_qi as *const () as usize,
                script_add_ref as *const () as usize,
                script_release as *const () as usize,
                script_init as *const () as usize,
                script_call_routine as *const () as usize,
                script_set_var_variant as *const () as usize,
                script_get_var_variant as *const () as usize,
                script_set_var_number as *const () as usize,
                script_get_var_number as *const () as usize,
                script_set_var_object as *const () as usize,
                script_get_var_object as *const () as usize,
                script_enum_routine as *const () as usize,
                script_enum_variable as *const () as usize,
            ])
        })
        .as_ptr()
}

fn script_dm_vtbl() -> *const usize {
    SCRIPT_DM_VTBL
        .get_or_init(|| {
            register_vtable([
                script_dm_qi as *const () as usize,
                script_dm_add_ref as *const () as usize,
                script_dm_release as *const () as usize,
                script_dm_get_desc as *const () as usize,
                script_dm_set_desc as *const () as usize,
                script_dm_parse_desc as *const () as usize,
            ])
        })
        .as_ptr()
}

fn script_ps_vtbl() -> *const usize {
    SCRIPT_PS_VTBL
        .get_or_init(|| {
            register_vtable([
                script_ps_qi as *const () as usize,
                script_ps_add_ref as *const () as usize,
                script_ps_release as *const () as usize,
                script_ps_get_class_id as *const () as usize,
                script_ps_is_dirty as *const () as usize,
                script_ps_load as *const () as usize,
                script_ps_save as *const () as usize,
                script_ps_get_size_max as *const () as usize,
            ])
        })
        .as_ptr()
}

pub(crate) unsafe fn create_script_qi(riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    let obj = Box::into_raw(Box::new(DmScriptObj {
        vtbl_script: script_vtbl(),
        vtbl_dmobj: script_dm_vtbl(),
        vtbl_persist: script_ps_vtbl(),
        refs: AtomicU32::new(1),
        state: Mutex::new(ScriptState {
            meta: DmObjMeta::new(CLSID_DirectMusicScript),
            perf: 0,
            routines: Vec::new(),
            vars: HashMap::new(),
        }),
    }));
    let hr = script_qi(obj, riid, ppv);
    script_release(obj);
    hr
}

unsafe fn script_from_dm(p: *mut c_void) -> *mut DmScriptObj {
    (p as *mut u8).sub(std::mem::offset_of!(DmScriptObj, vtbl_dmobj)) as *mut DmScriptObj
}
unsafe fn script_from_ps(p: *mut c_void) -> *mut DmScriptObj {
    (p as *mut u8).sub(std::mem::offset_of!(DmScriptObj, vtbl_persist)) as *mut DmScriptObj
}

unsafe extern "win64" fn script_qi(this: *mut DmScriptObj, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if ppv.is_null() { return E_POINTER; }
    write_null_out(ppv);
    if this.is_null() { return E_INVALIDARG; }
    let Some(iid) = read_guid(riid) else { return E_POINTER; };
    if iid == IID_IUnknown || iid == IID_IDirectMusicScript {
        script_add_ref(this);
        ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else if iid == IID_IDirectMusicObject {
        script_add_ref(this);
        ptr::write_unaligned(ppv, &mut (*this).vtbl_dmobj as *mut *const usize as *mut c_void);
        S_OK
    } else if iid == IID_IPersist || iid == IID_IPersistStream {
        script_add_ref(this);
        ptr::write_unaligned(ppv, &mut (*this).vtbl_persist as *mut *const usize as *mut c_void);
        S_OK
    } else {
        E_NOINTERFACE
    }
}
unsafe extern "win64" fn script_add_ref(this: *mut DmScriptObj) -> u32 {
    if this.is_null() { 0 } else { (*this).refs.fetch_add(1, Ordering::AcqRel) + 1 }
}
unsafe extern "win64" fn script_release(this: *mut DmScriptObj) -> u32 {
    if this.is_null() { return 0; }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 { drop(Box::from_raw(this)); 0 } else { prev - 1 }
}

unsafe extern "win64" fn script_init(
    this: *mut DmScriptObj,
    p_perf: *mut c_void,
    _p_error_info: *mut c_void,
) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    if p_perf.is_null() { return E_POINTER; }
    safe_com_addref(p_perf);
    let old = {
        let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        let prev = st.perf as *mut c_void;
        st.perf = p_perf as usize;
        prev
    };
    safe_com_release(old);
    S_OK
}

unsafe extern "win64" fn script_call_routine(
    this: *mut DmScriptObj,
    pwsz_routine: *const u16,
    _p_error_info: *mut c_void,
) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    let Some(name) = read_wstr_ptr(pwsz_routine) else { return E_POINTER; };
    let st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    if st.perf == 0 {
        return DMUS_E_NOT_INIT;
    }
    if st.routines.iter().any(|r| r.eq_ignore_ascii_case(&name)) {
        S_OK
    } else {
        DMUS_E_SCRIPT_ROUTINE_NOT_FOUND
    }
}

// Note: VARIANT is 24 bytes on Win64 so by-value `VARIANT` is passed by pointer (`*const u8`)!
unsafe extern "win64" fn script_set_var_variant(
    this: *mut DmScriptObj,
    pwsz_name: *const u16,
    p_var_value: *const u8,
    _f_set_ref: i32,
    _p_error_info: *mut c_void,
) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    let Some(name) = read_wstr_ptr(pwsz_name) else { return E_POINTER; };
    if p_var_value.is_null() { return E_POINTER; }
    let mut raw = [0u8; 24];
    ptr::copy_nonoverlapping(p_var_value, raw.as_mut_ptr(), 24);
    let old_obj = {
        let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        match st.vars.insert(name, ScriptVar::Variant(raw)) {
            Some(ScriptVar::Object(p)) if p != 0 => Some(p as *mut c_void),
            _ => None,
        }
    };
    if let Some(p) = old_obj {
        safe_com_release(p);
    }
    S_OK
}

unsafe extern "win64" fn script_get_var_variant(
    this: *mut DmScriptObj,
    pwsz_name: *const u16,
    p_var_out: *mut u8,
    _p_error_info: *mut c_void,
) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    let Some(name) = read_wstr_ptr(pwsz_name) else { return E_POINTER; };
    if p_var_out.is_null() { return E_POINTER; }
    let st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    match st.vars.get(&name) {
        Some(ScriptVar::Variant(raw)) => {
            ptr::copy_nonoverlapping(raw.as_ptr(), p_var_out, 24);
            S_OK
        }
        Some(ScriptVar::Number(n)) => {
            ptr::write_bytes(p_var_out, 0, 24);
            ptr::write_unaligned(p_var_out as *mut u16, 3); // VT_I4
            ptr::write_unaligned(p_var_out.add(8) as *mut i32, *n);
            S_OK
        }
        _ => DMUS_E_SCRIPT_VARIABLE_NOT_FOUND,
    }
}

unsafe extern "win64" fn script_set_var_number(
    this: *mut DmScriptObj,
    pwsz_name: *const u16,
    l_value: i32,
    _p_error_info: *mut c_void,
) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    let Some(name) = read_wstr_ptr(pwsz_name) else { return E_POINTER; };
    let old_obj = {
        let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        match st.vars.insert(name, ScriptVar::Number(l_value)) {
            Some(ScriptVar::Object(p)) if p != 0 => Some(p as *mut c_void),
            _ => None,
        }
    };
    if let Some(p) = old_obj {
        safe_com_release(p);
    }
    S_OK
}

unsafe extern "win64" fn script_get_var_number(
    this: *mut DmScriptObj,
    pwsz_name: *const u16,
    pl_value: *mut i32,
    _p_error_info: *mut c_void,
) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    let Some(name) = read_wstr_ptr(pwsz_name) else { return E_POINTER; };
    if pl_value.is_null() { return E_POINTER; }
    let st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    match st.vars.get(&name) {
        Some(ScriptVar::Number(n)) => {
            ptr::write_unaligned(pl_value, *n);
            S_OK
        }
        _ => DMUS_E_SCRIPT_VARIABLE_NOT_FOUND,
    }
}

unsafe extern "win64" fn script_set_var_object(
    this: *mut DmScriptObj,
    pwsz_name: *const u16,
    punk_value: *mut c_void,
    _p_error_info: *mut c_void,
) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    let Some(name) = read_wstr_ptr(pwsz_name) else { return E_POINTER; };
    safe_com_addref(punk_value);
    let old_obj = {
        let mut st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        match st.vars.insert(name, ScriptVar::Object(punk_value as usize)) {
            Some(ScriptVar::Object(p)) if p != 0 => Some(p as *mut c_void),
            _ => None,
        }
    };
    if let Some(p) = old_obj {
        safe_com_release(p);
    }
    S_OK
}

unsafe extern "win64" fn script_get_var_object(
    this: *mut DmScriptObj,
    pwsz_name: *const u16,
    riid: *const Guid,
    ppv: *mut *mut c_void,
    _p_error_info: *mut c_void,
) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    if ppv.is_null() { return E_POINTER; }
    write_null_out(ppv);
    let Some(name) = read_wstr_ptr(pwsz_name) else { return E_POINTER; };
    if riid.is_null() { return E_POINTER; }
    let obj = {
        let st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        match st.vars.get(&name) {
            Some(ScriptVar::Object(p)) if *p != 0 => Some(*p as *mut c_void),
            _ => None,
        }
    };
    if let Some(p) = obj {
        com_call_qi(p, riid, ppv)
    } else {
        DMUS_E_SCRIPT_VARIABLE_NOT_FOUND
    }
}

unsafe extern "win64" fn script_enum_routine(
    this: *mut DmScriptObj,
    dw_index: u32,
    pwsz_name: *mut u16,
) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    if pwsz_name.is_null() { return E_POINTER; }
    let st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    let Some(name) = st.routines.get(dw_index as usize) else { return S_FALSE; };
    write_wstr_ptr(pwsz_name, DMUS_MAX_NAME, name)
}

unsafe extern "win64" fn script_enum_variable(
    this: *mut DmScriptObj,
    dw_index: u32,
    pwsz_name: *mut u16,
) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    if pwsz_name.is_null() { return E_POINTER; }
    let st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    let mut keys: Vec<&String> = st.vars.keys().collect();
    keys.sort();
    let Some(name) = keys.get(dw_index as usize) else { return S_FALSE; };
    write_wstr_ptr(pwsz_name, DMUS_MAX_NAME, name)
}

unsafe extern "win64" fn script_dm_qi(t: *mut c_void, r: *const Guid, p: *mut *mut c_void) -> HRESULT {
    if t.is_null() { E_INVALIDARG } else { script_qi(script_from_dm(t), r, p) }
}
unsafe extern "win64" fn script_dm_add_ref(t: *mut c_void) -> u32 {
    if t.is_null() { 0 } else { script_add_ref(script_from_dm(t)) }
}
unsafe extern "win64" fn script_dm_release(t: *mut c_void) -> u32 {
    if t.is_null() { 0 } else { script_release(script_from_dm(t)) }
}
unsafe extern "win64" fn script_dm_get_desc(t: *mut c_void, d: *mut DmusObjectDesc) -> HRESULT {
    if t.is_null() { return E_INVALIDARG; }
    (*script_from_dm(t)).state.lock().unwrap_or_else(|e| e.into_inner()).meta.get_descriptor(d)
}
unsafe extern "win64" fn script_dm_set_desc(t: *mut c_void, d: *const DmusObjectDesc) -> HRESULT {
    if t.is_null() { return E_INVALIDARG; }
    (*script_from_dm(t)).state.lock().unwrap_or_else(|e| e.into_inner()).meta.set_descriptor(d)
}
unsafe extern "win64" fn script_dm_parse_desc(t: *mut c_void, s: *mut c_void, d: *mut DmusObjectDesc) -> HRESULT {
    if t.is_null() { return E_INVALIDARG; }
    DmObjMeta::parse_descriptor(CLSID_DirectMusicScript, s, d)
}
unsafe extern "win64" fn script_ps_qi(t: *mut c_void, r: *const Guid, p: *mut *mut c_void) -> HRESULT {
    if t.is_null() { E_INVALIDARG } else { script_qi(script_from_ps(t), r, p) }
}
unsafe extern "win64" fn script_ps_add_ref(t: *mut c_void) -> u32 {
    if t.is_null() { 0 } else { script_add_ref(script_from_ps(t)) }
}
unsafe extern "win64" fn script_ps_release(t: *mut c_void) -> u32 {
    if t.is_null() { 0 } else { script_release(script_from_ps(t)) }
}
unsafe extern "win64" fn script_ps_get_class_id(t: *mut c_void, p: *mut Guid) -> HRESULT {
    if t.is_null() { return E_INVALIDARG; }
    if p.is_null() { return E_POINTER; }
    write_guid(p, CLSID_DirectMusicScript);
    S_OK
}
unsafe extern "win64" fn script_ps_is_dirty(t: *mut c_void) -> HRESULT {
    if t.is_null() { return E_INVALIDARG; }
    if (*script_from_ps(t)).state.lock().unwrap_or_else(|e| e.into_inner()).meta.dirty { S_OK } else { S_FALSE }
}
unsafe extern "win64" fn script_ps_load(t: *mut c_void, stm: *mut c_void) -> HRESULT {
    if t.is_null() { return E_INVALIDARG; }
    let data = match read_istream_all(stm) { Ok(d) => d, Err(hr) => return hr };
    (*script_from_ps(t)).state.lock().unwrap_or_else(|e| e.into_inner()).meta.apply_loaded_bytes(data);
    S_OK
}
unsafe extern "win64" fn script_ps_save(t: *mut c_void, stm: *mut c_void, clear: i32) -> HRESULT {
    if t.is_null() { return E_INVALIDARG; }
    let bytes = {
        let mut st = (*script_from_ps(t)).state.lock().unwrap_or_else(|e| e.into_inner());
        if clear != 0 { st.meta.dirty = false; }
        st.meta.raw_data.clone()
    };
    write_istream_all(stm, &bytes)
}
unsafe extern "win64" fn script_ps_get_size_max(t: *mut c_void, pcb: *mut u64) -> HRESULT {
    if t.is_null() { return E_INVALIDARG; }
    if pcb.is_null() { return E_POINTER; }
    let sz = (*script_from_ps(t)).state.lock().unwrap_or_else(|e| e.into_inner()).meta.raw_data.len() as u64;
    ptr::write_unaligned(pcb, sz);
    S_OK
}

// ---------------------------------------------------------------------------
// DLL exports
// ---------------------------------------------------------------------------

const SUPPORTED_CLSIDS: &[Guid] = &[
    CLSID_DirectMusicScript,
    CLSID_DirectMusicScriptTrack,
    CLSID_DirectMusicScriptAutoImpSegment,
    CLSID_DirectMusicScriptAutoImpPerformance,
    CLSID_DirectMusicScriptSourceCodeLoader,
    CLSID_DirectMusicScriptAutoImpSegmentState,
    CLSID_DirectMusicScriptAutoImpAudioPathConfig,
    CLSID_DirectMusicScriptAutoImpAudioPath,
    CLSID_DirectMusicScriptAutoImpSong,
    CLSID_AudioVBScript,
];

pub(crate) unsafe fn create_dmscript_instance(
    clsid: Guid,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if clsid == CLSID_DirectMusicScript {
        create_script_qi(riid, ppv)
    } else if clsid == CLSID_DirectMusicScriptTrack {
        create_dmus_track_qi(CLSID_DirectMusicScriptTrack, riid, ppv)
    } else if SUPPORTED_CLSIDS.contains(&clsid) {
        create_simple_dmobj_qi(clsid, riid, ppv)
    } else {
        CLASS_E_CLASSNOTAVAILABLE
    }
}

pub unsafe extern "win64" fn DllGetClassObject(
    rclsid: *const Guid,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    dmus_get_class_object(rclsid, riid, ppv, SUPPORTED_CLSIDS, create_dmscript_instance)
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
    fn script_variable_roundtrip() {
        unsafe {
            let mut cf: *mut c_void = ptr::null_mut();
            assert_eq!(DllGetClassObject(&CLSID_DirectMusicScript, &IID_IClassFactory, &mut cf), S_OK);
            let mut script: *mut c_void = ptr::null_mut();
            assert_eq!(
                call_slot(cf, 3, 0, &IID_IDirectMusicScript as *const Guid as u64, &mut script as *mut *mut c_void as u64, 0, 0, 0, 0) as HRESULT,
                S_OK
            );
            com_call_release(cf);

            let var_name: Vec<u16> = "Intensity\0".encode_utf16().collect();
            assert_eq!(call_slot(script, 7, var_name.as_ptr() as u64, 42, 0, 0, 0, 0, 0) as HRESULT, S_OK);
            let mut out = 0i32;
            assert_eq!(call_slot(script, 8, var_name.as_ptr() as u64, &mut out as *mut i32 as u64, 0, 0, 0, 0, 0) as HRESULT, S_OK);
            assert_eq!(out, 42);

            // EnumVariable(0) returns "Intensity"
            let mut name_buf = [0u16; 64];
            assert_eq!(call_slot(script, 12, 0, name_buf.as_mut_ptr() as u64, 0, 0, 0, 0, 0) as HRESULT, S_OK);
            assert_eq!(crate::misc::dmusic::common::read_wstr_slice(&name_buf), "Intensity");

            com_call_release(script);
        }
    }
}
