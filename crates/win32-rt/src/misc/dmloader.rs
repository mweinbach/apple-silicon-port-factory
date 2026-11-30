// Ported from Wine 11.23 dlls/dmloader/ (LGPL-2.1-or-later)
//
// DirectMusic Loader (`dmloader.dll`):
//   CLSID_DirectMusicLoader    -> IDirectMusicLoader8 / IDirectMusicLoader
//   CLSID_DirectMusicContainer -> IDirectMusicContainer + IDirectMusicObject + IPersistStream

#![allow(non_snake_case, non_camel_case_types, non_upper_case_globals)]

use crate::com::{
    com_add_ref, com_call_qi, com_release, qi_helper, read_guid, register_vtable,
    register_vtable_once, write_guid, write_null_out, ComObj, Guid, IID_IUnknown,
};
use crate::misc::dmband::create_dmband_instance;
use crate::misc::dmcompos::create_dmcompos_instance;
use crate::misc::dmime::create_dmime_instance;
use crate::misc::dmscript::create_dmscript_instance;
use crate::misc::dmstyle::create_dmstyle_instance;
use crate::misc::dmusic::common::{
    call_slot, create_memory_istream, dmus_get_class_object, parse_dmus_riff_descriptor,
    read_istream_all,
    read_object_desc, read_wstr_ptr, read_wstr_slice, safe_com_addref, safe_com_qi,
    safe_com_release, write_istream_all, write_object_desc, write_wstr_slice, DmObjMeta,
    DmusObjectDesc, CLASS_E_CLASSNOTAVAILABLE, CLSID_DirectMusicCollection,
    CLSID_DirectMusicContainer, CLSID_DirectMusicLoader, CLSID_DirectSoundWave,
    DMUS_E_LOADER_BADPATH, DMUS_E_LOADER_FAILEDCREATE, DMUS_E_LOADER_FAILEDOPEN,
    DMUS_E_LOADER_NOCLASSID, DMUS_E_LOADER_OBJECTNOTFOUND, DMUS_OBJ_CLASS, DMUS_OBJ_FILENAME,
    DMUS_OBJ_FULLPATH, DMUS_OBJ_LOADED, DMUS_OBJ_MEMORY, DMUS_OBJ_NAME, DMUS_OBJ_OBJECT,
    DMUS_OBJ_STREAM, GUID_DefaultGMCollection, GUID_DirectMusicAllTypes,
    IID_IDirectMusicContainer, IID_IDirectMusicLoader, IID_IDirectMusicLoader8,
    IID_IDirectMusicObject, IID_IPersist, IID_IPersistStream,
};
use crate::misc::dmusic::create_collection_qi;
use crate::misc::dswave::create_dswave_instance;
use crate::types::*;
use std::collections::HashMap;
use std::ffi::c_void;
use std::path::PathBuf;
use std::ptr;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// Cross-DLL DirectMusic class instantiation helper
// ---------------------------------------------------------------------------

unsafe fn instantiate_dmus_class(clsid: Guid, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if clsid == CLSID_DirectMusicCollection {
        return create_collection_qi(riid, ppv);
    }
    if clsid == CLSID_DirectMusicContainer {
        return create_container_qi(riid, ppv);
    }
    if clsid == CLSID_DirectSoundWave {
        return create_dswave_instance(clsid, riid, ppv);
    }
    for f in [
        create_dmime_instance,
        create_dmband_instance,
        create_dmcompos_instance,
        create_dmscript_instance,
        create_dmstyle_instance,
    ] {
        let hr = f(clsid, riid, ppv);
        if hr != CLASS_E_CLASSNOTAVAILABLE {
            return hr;
        }
    }
    DMUS_E_LOADER_FAILEDCREATE
}

// ---------------------------------------------------------------------------
// IDirectMusicContainer + IDirectMusicObject + IPersistStream
// ---------------------------------------------------------------------------

struct ContainerState {
    meta: DmObjMeta,
    entries: Vec<(DmusObjectDesc, String)>,
}

#[repr(C)]
struct DmContainerObj {
    vtbl_con: *const usize,
    vtbl_dmobj: *const usize,
    vtbl_persist: *const usize,
    refs: AtomicU32,
    state: Mutex<ContainerState>,
}

static CON_VTBL: OnceLock<[usize; 4]> = OnceLock::new();
static CON_DM_VTBL: OnceLock<[usize; 6]> = OnceLock::new();
static CON_PS_VTBL: OnceLock<[usize; 8]> = OnceLock::new();

fn con_vtbl() -> *const usize {
    CON_VTBL
        .get_or_init(|| {
            register_vtable([
                con_qi as *const () as usize,
                con_add_ref as *const () as usize,
                con_release as *const () as usize,
                con_enum_object as *const () as usize,
            ])
        })
        .as_ptr()
}

fn con_dm_vtbl() -> *const usize {
    CON_DM_VTBL
        .get_or_init(|| {
            register_vtable([
                con_dm_qi as *const () as usize,
                con_dm_add_ref as *const () as usize,
                con_dm_release as *const () as usize,
                con_dm_get_desc as *const () as usize,
                con_dm_set_desc as *const () as usize,
                con_dm_parse_desc as *const () as usize,
            ])
        })
        .as_ptr()
}

fn con_ps_vtbl() -> *const usize {
    CON_PS_VTBL
        .get_or_init(|| {
            register_vtable([
                con_ps_qi as *const () as usize,
                con_ps_add_ref as *const () as usize,
                con_ps_release as *const () as usize,
                con_ps_get_class_id as *const () as usize,
                con_ps_is_dirty as *const () as usize,
                con_ps_load as *const () as usize,
                con_ps_save as *const () as usize,
                con_ps_get_size_max as *const () as usize,
            ])
        })
        .as_ptr()
}

pub(crate) unsafe fn create_container_qi(riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    let obj = Box::into_raw(Box::new(DmContainerObj {
        vtbl_con: con_vtbl(),
        vtbl_dmobj: con_dm_vtbl(),
        vtbl_persist: con_ps_vtbl(),
        refs: AtomicU32::new(1),
        state: Mutex::new(ContainerState {
            meta: DmObjMeta::new(CLSID_DirectMusicContainer),
            entries: Vec::new(),
        }),
    }));
    let hr = con_qi(obj, riid, ppv);
    con_release(obj);
    hr
}

unsafe fn con_from_dm(p: *mut c_void) -> *mut DmContainerObj {
    (p as *mut u8).sub(std::mem::offset_of!(DmContainerObj, vtbl_dmobj)) as *mut DmContainerObj
}
unsafe fn con_from_ps(p: *mut c_void) -> *mut DmContainerObj {
    (p as *mut u8).sub(std::mem::offset_of!(DmContainerObj, vtbl_persist)) as *mut DmContainerObj
}

unsafe extern "win64" fn con_qi(this: *mut DmContainerObj, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if ppv.is_null() { return E_POINTER; }
    write_null_out(ppv);
    if this.is_null() { return E_INVALIDARG; }
    let Some(iid) = read_guid(riid) else { return E_POINTER; };
    if iid == IID_IUnknown || iid == IID_IDirectMusicContainer {
        con_add_ref(this);
        ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else if iid == IID_IDirectMusicObject {
        con_add_ref(this);
        ptr::write_unaligned(ppv, &mut (*this).vtbl_dmobj as *mut *const usize as *mut c_void);
        S_OK
    } else if iid == IID_IPersist || iid == IID_IPersistStream {
        con_add_ref(this);
        ptr::write_unaligned(ppv, &mut (*this).vtbl_persist as *mut *const usize as *mut c_void);
        S_OK
    } else {
        E_NOINTERFACE
    }
}
unsafe extern "win64" fn con_add_ref(this: *mut DmContainerObj) -> u32 {
    if this.is_null() { 0 } else { (*this).refs.fetch_add(1, Ordering::AcqRel) + 1 }
}
unsafe extern "win64" fn con_release(this: *mut DmContainerObj) -> u32 {
    if this.is_null() { return 0; }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 { drop(Box::from_raw(this)); 0 } else { prev - 1 }
}
unsafe extern "win64" fn con_enum_object(
    this: *mut DmContainerObj,
    rguid_class: *const Guid,
    dw_index: u32,
    p_desc: *mut DmusObjectDesc,
    pwsz_alias: *mut u16,
) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    let Some(cls) = read_guid(rguid_class) else { return E_POINTER; };
    let st = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    let mut seen = 0u32;
    for (desc, alias) in &st.entries {
        if cls == GUID_DirectMusicAllTypes || cls == Guid::ZERO || desc.guid_class == cls {
            if seen == dw_index {
                if !p_desc.is_null() {
                    write_object_desc(p_desc, desc);
                }
                if !pwsz_alias.is_null() {
                    crate::misc::dmusic::common::write_wstr_ptr(pwsz_alias, 260, alias);
                }
                return S_OK;
            }
            seen += 1;
        }
    }
    S_FALSE
}

unsafe extern "win64" fn con_dm_qi(t: *mut c_void, r: *const Guid, p: *mut *mut c_void) -> HRESULT {
    if t.is_null() { E_INVALIDARG } else { con_qi(con_from_dm(t), r, p) }
}
unsafe extern "win64" fn con_dm_add_ref(t: *mut c_void) -> u32 {
    if t.is_null() { 0 } else { con_add_ref(con_from_dm(t)) }
}
unsafe extern "win64" fn con_dm_release(t: *mut c_void) -> u32 {
    if t.is_null() { 0 } else { con_release(con_from_dm(t)) }
}
unsafe extern "win64" fn con_dm_get_desc(t: *mut c_void, d: *mut DmusObjectDesc) -> HRESULT {
    if t.is_null() { return E_INVALIDARG; }
    (*con_from_dm(t)).state.lock().unwrap_or_else(|e| e.into_inner()).meta.get_descriptor(d)
}
unsafe extern "win64" fn con_dm_set_desc(t: *mut c_void, d: *const DmusObjectDesc) -> HRESULT {
    if t.is_null() { return E_INVALIDARG; }
    (*con_from_dm(t)).state.lock().unwrap_or_else(|e| e.into_inner()).meta.set_descriptor(d)
}
unsafe extern "win64" fn con_dm_parse_desc(t: *mut c_void, s: *mut c_void, d: *mut DmusObjectDesc) -> HRESULT {
    if t.is_null() { return E_INVALIDARG; }
    DmObjMeta::parse_descriptor(CLSID_DirectMusicContainer, s, d)
}
unsafe extern "win64" fn con_ps_qi(t: *mut c_void, r: *const Guid, p: *mut *mut c_void) -> HRESULT {
    if t.is_null() { E_INVALIDARG } else { con_qi(con_from_ps(t), r, p) }
}
unsafe extern "win64" fn con_ps_add_ref(t: *mut c_void) -> u32 {
    if t.is_null() { 0 } else { con_add_ref(con_from_ps(t)) }
}
unsafe extern "win64" fn con_ps_release(t: *mut c_void) -> u32 {
    if t.is_null() { 0 } else { con_release(con_from_ps(t)) }
}
unsafe extern "win64" fn con_ps_get_class_id(t: *mut c_void, p: *mut Guid) -> HRESULT {
    if t.is_null() { return E_INVALIDARG; }
    if p.is_null() { return E_POINTER; }
    write_guid(p, CLSID_DirectMusicContainer);
    S_OK
}
unsafe extern "win64" fn con_ps_is_dirty(t: *mut c_void) -> HRESULT {
    if t.is_null() { return E_INVALIDARG; }
    if (*con_from_ps(t)).state.lock().unwrap_or_else(|e| e.into_inner()).meta.dirty { S_OK } else { S_FALSE }
}
unsafe extern "win64" fn con_ps_load(t: *mut c_void, stm: *mut c_void) -> HRESULT {
    if t.is_null() { return E_INVALIDARG; }
    let data = match read_istream_all(stm) { Ok(d) => d, Err(hr) => return hr };
    (*con_from_ps(t)).state.lock().unwrap_or_else(|e| e.into_inner()).meta.apply_loaded_bytes(data);
    S_OK
}
unsafe extern "win64" fn con_ps_save(t: *mut c_void, stm: *mut c_void, clear: i32) -> HRESULT {
    if t.is_null() { return E_INVALIDARG; }
    let bytes = {
        let mut st = (*con_from_ps(t)).state.lock().unwrap_or_else(|e| e.into_inner());
        if clear != 0 { st.meta.dirty = false; }
        st.meta.raw_data.clone()
    };
    write_istream_all(stm, &bytes)
}
unsafe extern "win64" fn con_ps_get_size_max(t: *mut c_void, pcb: *mut u64) -> HRESULT {
    if t.is_null() { return E_INVALIDARG; }
    if pcb.is_null() { return E_POINTER; }
    let sz = (*con_from_ps(t)).state.lock().unwrap_or_else(|e| e.into_inner()).meta.raw_data.len() as u64;
    ptr::write_unaligned(pcb, sz);
    S_OK
}

// ---------------------------------------------------------------------------
// IDirectMusicLoader8 (15 slots)
// ---------------------------------------------------------------------------

struct CachedEntry {
    desc: DmusObjectDesc,
    obj: usize, // optional refcounted IDirectMusicObject* (0 if only cataloged)
}

struct LoaderInner {
    search_dirs: HashMap<Guid, String>,
    cache_enabled: HashMap<Guid, bool>,
    default_cache: bool,
    entries: Vec<CachedEntry>,
}

impl Drop for LoaderInner {
    fn drop(&mut self) {
        let objs: Vec<*mut c_void> = self
            .entries
            .drain(..)
            .filter_map(|e| if e.obj != 0 { Some(e.obj as *mut c_void) } else { None })
            .collect();
        unsafe {
            for p in objs {
                safe_com_release(p);
            }
        }
    }
}

impl LoaderInner {
    fn is_cache_enabled(&self, clsid: Guid) -> bool {
        self.cache_enabled.get(&clsid).copied().unwrap_or(self.default_cache)
    }

    fn resolve_file(&self, clsid: Guid, file_name: &str, is_full_path: bool) -> Option<PathBuf> {
        if is_full_path || file_name.contains(':') || file_name.starts_with('/') {
            if let Some(p) = crate::path::to_host(file_name) {
                if p.exists() {
                    return Some(p);
                }
            }
            let direct = PathBuf::from(file_name);
            if direct.exists() {
                return Some(direct);
            }
        }
        if let Some(dir) = self.search_dirs.get(&clsid).or_else(|| self.search_dirs.get(&GUID_DirectMusicAllTypes)) {
            let joined = format!("{}\\{}", dir.trim_end_matches(['\\', '/']), file_name);
            if let Some(p) = crate::path::to_host(&joined) {
                if p.exists() {
                    return Some(p);
                }
            }
            let host_dir = PathBuf::from(dir);
            let direct = host_dir.join(file_name);
            if direct.exists() {
                return Some(direct);
            }
        }
        if let Some(p) = crate::path::to_host(file_name) {
            if p.exists() {
                return Some(p);
            }
        }
        let direct = PathBuf::from(file_name);
        if direct.exists() {
            return Some(direct);
        }
        None
    }
}

static LOADER_VTBL: OnceLock<[usize; 15]> = OnceLock::new();

fn loader_vtbl() -> *const usize {
    register_vtable_once(&LOADER_VTBL, || {
        [
            loader_qi as *const () as usize,
            com_add_ref::<Mutex<LoaderInner>> as *const () as usize,
            com_release::<Mutex<LoaderInner>> as *const () as usize,
            loader_get_object as *const () as usize,
            loader_set_object as *const () as usize,
            loader_set_search_directory as *const () as usize,
            loader_scan_directory as *const () as usize,
            loader_cache_object as *const () as usize,
            loader_release_object as *const () as usize,
            loader_clear_cache as *const () as usize,
            loader_enable_cache as *const () as usize,
            loader_enum_object as *const () as usize,
            loader_collect_garbage as *const () as usize,
            loader_release_object_by_unknown as *const () as usize,
            loader_load_object_from_file as *const () as usize,
        ]
    })
}

pub(crate) unsafe fn create_loader_qi(riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    let inner = Mutex::new(LoaderInner {
        search_dirs: HashMap::new(),
        cache_enabled: HashMap::new(),
        default_cache: true,
        entries: Vec::new(),
    });
    let obj = ComObj::new(loader_vtbl(), inner);
    let hr = loader_qi(obj, riid, ppv);
    com_release(obj);
    hr
}

unsafe extern "win64" fn loader_qi(
    this: *mut ComObj<Mutex<LoaderInner>>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IDirectMusicLoader, IID_IDirectMusicLoader8])
}

fn desc_matches(a: &DmusObjectDesc, b: &DmusObjectDesc) -> bool {
    if (b.dw_valid_data & DMUS_OBJ_CLASS) != 0 && a.guid_class != b.guid_class {
        return false;
    }
    if (b.dw_valid_data & DMUS_OBJ_OBJECT) != 0
        && (a.dw_valid_data & DMUS_OBJ_OBJECT) != 0
        && a.guid_object == b.guid_object
    {
        return true;
    }
    if (b.dw_valid_data & DMUS_OBJ_FILENAME) != 0 && (a.dw_valid_data & DMUS_OBJ_FILENAME) != 0 {
        let fa = read_wstr_slice(&a.wsz_file_name);
        let fb = read_wstr_slice(&b.wsz_file_name);
        if !fa.is_empty() && fa.eq_ignore_ascii_case(&fb) {
            return true;
        }
    }
    if (b.dw_valid_data & DMUS_OBJ_NAME) != 0 && (a.dw_valid_data & DMUS_OBJ_NAME) != 0 {
        let na = read_wstr_slice(&a.wsz_name);
        let nb = read_wstr_slice(&b.wsz_name);
        if !na.is_empty() && na.eq_ignore_ascii_case(&nb) {
            return true;
        }
    }
    false
}

unsafe extern "win64" fn loader_get_object(
    this: *mut ComObj<Mutex<LoaderInner>>,
    p_desc: *mut DmusObjectDesc,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    if ppv.is_null() { return E_POINTER; }
    write_null_out(ppv);
    let Some(mut desc) = read_object_desc(p_desc) else { return E_POINTER; };
    if riid.is_null() { return E_POINTER; }
    if (desc.dw_valid_data & DMUS_OBJ_CLASS) == 0 || desc.guid_class == Guid::ZERO {
        return DMUS_E_LOADER_NOCLASSID;
    }

    // 1. Check cache first (addref after dropping mutex).
    let (cached_obj, catalog_desc) = {
        let st = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
        let mut found_obj = ptr::null_mut();
        let mut found_desc = None;
        for entry in &st.entries {
            if desc_matches(&entry.desc, &desc) {
                if entry.obj != 0 {
                    found_obj = entry.obj as *mut c_void;
                }
                found_desc = Some(entry.desc);
                break;
            }
        }
        (found_obj, found_desc)
    };
    if !cached_obj.is_null() {
        return com_call_qi(cached_obj, riid, ppv);
    }
    if let Some(cd) = catalog_desc {
        if (desc.dw_valid_data & DMUS_OBJ_FILENAME) == 0 && (cd.dw_valid_data & DMUS_OBJ_FILENAME) != 0 {
            desc.wsz_file_name = cd.wsz_file_name;
            desc.dw_valid_data |= DMUS_OBJ_FILENAME | (cd.dw_valid_data & DMUS_OBJ_FULLPATH);
        }
    }

    // 2. Builtin Default GM Collection shortcut
    if desc.guid_class == CLSID_DirectMusicCollection
        && (desc.dw_valid_data & DMUS_OBJ_OBJECT) != 0
        && desc.guid_object == GUID_DefaultGMCollection
    {
        return create_collection_qi(riid, ppv);
    }

    // 3. Determine backing stream (memory, explicit stream, or file on disk)
    let mut owned_stream: *mut c_void = ptr::null_mut();
    let stream_to_load: *mut c_void = if (desc.dw_valid_data & DMUS_OBJ_MEMORY) != 0
        && !desc.pb_mem_data.is_null()
        && desc.ll_mem_length > 0
    {
        let len = (desc.ll_mem_length as usize).min(64 * 1024 * 1024);
        let mut buf = vec![0u8; len];
        ptr::copy_nonoverlapping(desc.pb_mem_data, buf.as_mut_ptr(), len);
        owned_stream = create_memory_istream(buf);
        owned_stream
    } else if (desc.dw_valid_data & DMUS_OBJ_STREAM) != 0 && !desc.p_stream.is_null() {
        desc.p_stream
    } else if (desc.dw_valid_data & DMUS_OBJ_FILENAME) != 0 {
        let fname = read_wstr_slice(&desc.wsz_file_name);
        let is_full = (desc.dw_valid_data & DMUS_OBJ_FULLPATH) != 0;
        let path_opt = {
            let st = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
            st.resolve_file(desc.guid_class, &fname, is_full)
        };
        let Some(host_path) = path_opt else {
            return DMUS_E_LOADER_FAILEDOPEN;
        };
        let Ok(bytes) = std::fs::read(&host_path) else {
            return DMUS_E_LOADER_FAILEDOPEN;
        };
        owned_stream = create_memory_istream(bytes);
        owned_stream
    } else {
        return DMUS_E_LOADER_OBJECTNOTFOUND;
    };

    // 4. Instantiate target DirectMusic object
    let mut dmobj: *mut c_void = ptr::null_mut();
    let hr = instantiate_dmus_class(desc.guid_class, &IID_IDirectMusicObject, &mut dmobj);
    if hr < 0 || dmobj.is_null() {
        safe_com_release(owned_stream);
        return hr;
    }

    // 5. Load via IPersistStream::Load (slot 5)
    if let Some(ps) = safe_com_qi(dmobj, IID_IPersistStream) {
        let lhr = call_slot(ps, 5, stream_to_load as u64, 0, 0, 0, 0, 0, 0) as HRESULT;
        safe_com_release(ps);
        if lhr < 0 {
            safe_com_release(owned_stream);
            safe_com_release(dmobj);
            return lhr;
        }
    }
    safe_com_release(owned_stream);

    // 6. Set descriptor & optionally cache
    desc.dw_valid_data |= DMUS_OBJ_LOADED;
    call_slot(dmobj, 4, &desc as *const DmusObjectDesc as u64, 0, 0, 0, 0, 0, 0);

    let cache_on = (*this).inner.lock().unwrap_or_else(|e| e.into_inner()).is_cache_enabled(desc.guid_class);
    if cache_on {
        safe_com_addref(dmobj);
        let mut st = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
        st.entries.push(CachedEntry {
            desc,
            obj: dmobj as *const () as usize,
        });
    }

    let qhr = com_call_qi(dmobj, riid, ppv);
    safe_com_release(dmobj);
    qhr
}

unsafe extern "win64" fn loader_set_object(
    this: *mut ComObj<Mutex<LoaderInner>>,
    p_desc: *mut DmusObjectDesc,
) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    let Some(desc) = read_object_desc(p_desc) else { return E_POINTER; };
    if (desc.dw_valid_data & DMUS_OBJ_CLASS) == 0 {
        return DMUS_E_LOADER_NOCLASSID;
    }
    let mut st = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(e) = st.entries.iter_mut().find(|e| desc_matches(&e.desc, &desc)) {
        e.desc = desc;
    } else {
        st.entries.push(CachedEntry { desc, obj: 0 });
    }
    S_OK
}

unsafe extern "win64" fn loader_set_search_directory(
    this: *mut ComObj<Mutex<LoaderInner>>,
    rguid_class: *const Guid,
    pwz_path: *const u16,
    f_clear: i32,
) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    let Some(cls) = read_guid(rguid_class) else { return E_POINTER; };
    let path = read_wstr_ptr(pwz_path).unwrap_or_default();
    let mut st = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
    if f_clear != 0 {
        st.entries.retain(|e| e.obj != 0 || (cls != GUID_DirectMusicAllTypes && e.desc.guid_class != cls));
    }
    if path.is_empty() {
        st.search_dirs.remove(&cls);
    } else {
        st.search_dirs.insert(cls, path);
    }
    S_OK
}

unsafe extern "win64" fn loader_scan_directory(
    this: *mut ComObj<Mutex<LoaderInner>>,
    rguid_class: *const Guid,
    pwz_ext: *const u16,
    _pwz_scan_file: *const u16,
) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    let Some(cls) = read_guid(rguid_class) else { return E_POINTER; };
    let ext = read_wstr_ptr(pwz_ext).unwrap_or_default().trim_start_matches('.').to_ascii_lowercase();
    let dir_opt = {
        let st = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
        st.search_dirs.get(&cls).or_else(|| st.search_dirs.get(&GUID_DirectMusicAllTypes)).cloned()
    };
    let Some(dir) = dir_opt else { return DMUS_E_LOADER_BADPATH; };
    let host_dir = crate::path::to_host(&dir)
        .filter(|p| p.is_dir())
        .unwrap_or_else(|| PathBuf::from(&dir));
    let Ok(rd) = std::fs::read_dir(&host_dir) else { return DMUS_E_LOADER_BADPATH; };
    let mut found = Vec::new();
    for entry in rd.flatten() {
        let p = entry.path();
        if !p.is_file() { continue; }
        let file_ext = p.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
        if !ext.is_empty() && ext != "*" && file_ext != ext {
            continue;
        }
        let Ok(bytes) = std::fs::read(&p) else { continue; };
        let mut desc = parse_dmus_riff_descriptor(&bytes, cls);
        if let Some(fname) = p.file_name().and_then(|s| s.to_str()) {
            write_wstr_slice(&mut desc.wsz_file_name, fname);
            desc.dw_valid_data |= DMUS_OBJ_FILENAME;
        }
        found.push(desc);
    }
    let count = found.len();
    let mut st = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
    for desc in found {
        st.entries.push(CachedEntry { desc, obj: 0 });
    }
    if count > 0 { S_OK } else { S_FALSE }
}

unsafe extern "win64" fn loader_cache_object(
    this: *mut ComObj<Mutex<LoaderInner>>,
    p_object: *mut c_void,
) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    if p_object.is_null() { return E_POINTER; }
    let mut desc = DmusObjectDesc::default();
    call_slot(p_object, 3, &mut desc as *mut DmusObjectDesc as u64, 0, 0, 0, 0, 0, 0);
    safe_com_addref(p_object);
    let mut st = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
    if st.entries.iter().any(|e| e.obj == p_object as usize) {
        drop(st);
        safe_com_release(p_object);
        return S_FALSE;
    }
    st.entries.push(CachedEntry { desc, obj: p_object as usize });
    S_OK
}

unsafe extern "win64" fn loader_release_object(
    this: *mut ComObj<Mutex<LoaderInner>>,
    p_object: *mut c_void,
) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    if p_object.is_null() { return E_POINTER; }
    let removed = {
        let mut st = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(idx) = st.entries.iter().position(|e| e.obj == p_object as usize) {
            Some(st.entries.remove(idx).obj as *mut c_void)
        } else {
            None
        }
    };
    if let Some(p) = removed {
        safe_com_release(p);
        S_OK
    } else {
        S_FALSE
    }
}

unsafe extern "win64" fn loader_clear_cache(
    this: *mut ComObj<Mutex<LoaderInner>>,
    rguid_class: *const Guid,
) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    let Some(cls) = read_guid(rguid_class) else { return E_POINTER; };
    let to_release: Vec<*mut c_void> = {
        let mut st = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
        let mut out = Vec::new();
        for e in &mut st.entries {
            if e.obj != 0 && (cls == GUID_DirectMusicAllTypes || e.desc.guid_class == cls) {
                out.push(e.obj as *mut c_void);
                e.obj = 0;
            }
        }
        out
    };
    for p in to_release {
        safe_com_release(p);
    }
    S_OK
}

unsafe extern "win64" fn loader_enable_cache(
    this: *mut ComObj<Mutex<LoaderInner>>,
    rguid_class: *const Guid,
    f_enable: i32,
) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    let Some(cls) = read_guid(rguid_class) else { return E_POINTER; };
    let enable = f_enable != 0;
    {
        let mut st = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
        if cls == GUID_DirectMusicAllTypes {
            st.default_cache = enable;
            st.cache_enabled.clear();
        } else {
            st.cache_enabled.insert(cls, enable);
        }
    }
    if !enable {
        loader_clear_cache(this, rguid_class);
    }
    S_OK
}

unsafe extern "win64" fn loader_enum_object(
    this: *mut ComObj<Mutex<LoaderInner>>,
    rguid_class: *const Guid,
    dw_index: u32,
    p_desc: *mut DmusObjectDesc,
) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    let Some(cls) = read_guid(rguid_class) else { return E_POINTER; };
    if p_desc.is_null() { return E_POINTER; }
    let st = (*this).inner.lock().unwrap_or_else(|e| e.into_inner());
    let mut seen = 0u32;
    for e in &st.entries {
        if cls == GUID_DirectMusicAllTypes || cls == Guid::ZERO || e.desc.guid_class == cls {
            if seen == dw_index {
                return write_object_desc(p_desc, &e.desc);
            }
            seen += 1;
        }
    }
    S_FALSE
}

unsafe extern "win64" fn loader_collect_garbage(_this: *mut ComObj<Mutex<LoaderInner>>) {
    // No-op: cached objects remain valid until explicitly released or ClearCache is called.
}

unsafe extern "win64" fn loader_release_object_by_unknown(
    this: *mut ComObj<Mutex<LoaderInner>>,
    p_object: *mut c_void,
) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    if p_object.is_null() { return E_POINTER; }
    let Some(dmobj) = safe_com_qi(p_object, IID_IDirectMusicObject) else {
        return E_NOINTERFACE;
    };
    let hr = loader_release_object(this, dmobj);
    safe_com_release(dmobj);
    hr
}

unsafe extern "win64" fn loader_load_object_from_file(
    this: *mut ComObj<Mutex<LoaderInner>>,
    rguid_class: *const Guid,
    iid: *const Guid,
    pwz_file_path: *const u16,
    pp_object: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    if pp_object.is_null() { return E_POINTER; }
    write_null_out(pp_object);
    let Some(cls) = read_guid(rguid_class) else { return E_POINTER; };
    let Some(path) = read_wstr_ptr(pwz_file_path) else { return E_POINTER; };
    let mut desc = DmusObjectDesc::default();
    desc.guid_class = cls;
    desc.dw_valid_data = DMUS_OBJ_CLASS | DMUS_OBJ_FILENAME | DMUS_OBJ_FULLPATH;
    write_wstr_slice(&mut desc.wsz_file_name, &path);
    loader_get_object(this, &mut desc, iid, pp_object)
}

// ---------------------------------------------------------------------------
// DLL exports
// ---------------------------------------------------------------------------

unsafe fn create_instance(clsid: Guid, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if clsid == CLSID_DirectMusicLoader {
        create_loader_qi(riid, ppv)
    } else if clsid == CLSID_DirectMusicContainer {
        create_container_qi(riid, ppv)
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
        &[CLSID_DirectMusicLoader, CLSID_DirectMusicContainer],
        create_instance,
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
    use crate::misc::dmusic::common::{CLSID_DirectMusicSegment, IID_IDirectMusicSegment8};

    #[test]
    fn loader_get_object_from_memory_and_cache() {
        unsafe {
            let mut cf: *mut c_void = ptr::null_mut();
            assert_eq!(DllGetClassObject(&CLSID_DirectMusicLoader, &IID_IClassFactory, &mut cf), S_OK);
            let mut loader: *mut c_void = ptr::null_mut();
            assert_eq!(
                call_slot(cf, 3, 0, &IID_IDirectMusicLoader8 as *const Guid as u64, &mut loader as *mut *mut c_void as u64, 0, 0, 0, 0) as HRESULT,
                S_OK
            );
            com_call_release(cf);

            // Build a tiny RIFF DMSG segment in memory
            let mut riff = Vec::new();
            riff.extend_from_slice(b"RIFF");
            riff.extend_from_slice(&28u32.to_le_bytes());
            riff.extend_from_slice(b"DMSG");
            riff.extend_from_slice(b"segh");
            riff.extend_from_slice(&16u32.to_le_bytes());
            riff.extend_from_slice(&2u32.to_le_bytes());    // dwRepeats = 2
            riff.extend_from_slice(&3072i32.to_le_bytes()); // mtLength = 3072
            riff.extend_from_slice(&0u64.to_le_bytes());

            let mut desc = DmusObjectDesc::default();
            desc.guid_class = CLSID_DirectMusicSegment;
            desc.dw_valid_data = DMUS_OBJ_CLASS | DMUS_OBJ_MEMORY | DMUS_OBJ_NAME;
            write_wstr_slice(&mut desc.wsz_name, "TestSeg");
            desc.ll_mem_length = riff.len() as i64;
            desc.pb_mem_data = riff.as_mut_ptr();

            let mut seg: *mut c_void = ptr::null_mut();
            assert_eq!(
                call_slot(loader, 3, &mut desc as *mut DmusObjectDesc as u64, &IID_IDirectMusicSegment8 as *const Guid as u64, &mut seg as *mut *mut c_void as u64, 0, 0, 0, 0) as HRESULT,
                S_OK
            );
            assert!(!seg.is_null());

            // Verify segh length & repeats were parsed
            let mut len = 0i32;
            let mut rep = 0u32;
            assert_eq!(call_slot(seg, 3, &mut len as *mut i32 as u64, 0, 0, 0, 0, 0, 0) as HRESULT, S_OK);
            assert_eq!(call_slot(seg, 5, &mut rep as *mut u32 as u64, 0, 0, 0, 0, 0, 0) as HRESULT, S_OK);
            assert_eq!((len, rep), (3072, 2));

            // ClearCache and release
            assert_eq!(call_slot(loader, 9, &GUID_DirectMusicAllTypes as *const Guid as u64, 0, 0, 0, 0, 0, 0) as HRESULT, S_OK);
            com_call_release(seg);
            com_call_release(loader);
        }
    }
}
