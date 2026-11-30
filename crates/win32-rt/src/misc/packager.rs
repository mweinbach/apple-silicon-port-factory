// Ported from Wine 11.23 dlls/packager/ (LGPL-2.1-or-later)
//! `packager.dll`: Windows Object Packager (`CLSID_Package`, `IOleObject`,
//! `IPersistStorage` with `\1Ole10Native` payload extraction).

#![allow(non_camel_case_types, non_snake_case, non_upper_case_globals)]

use crate::com::{
    com_add_ref, com_call_add_ref, com_call_release, com_call_slot, com_call_slot_raw,
    com_release, guid, qi_helper, read_guid, register_vtable_once, write_guid, write_null_out,
    ComObj, Guid, IID_IClassFactory, IID_IPersist, IID_IUnknown,
};
use crate::misc::ole32;
use crate::strings::read_wide_z_opt;
use crate::types::*;
use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// Wine 11.23 dlls/packager/packager_classes.idl
pub const CLSID_Package: Guid = guid("f20da720-c02f-11ce-927b-0800095ae340");
pub const IID_IOleObject: Guid = guid("00000112-0000-0000-c000-000000000046");
pub const IID_IPersistStorage: Guid = guid("0000010a-0000-0000-c000-000000000046");

const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110u32 as i32;
const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;
const STGM_SHARE_EXCLUSIVE: u32 = 0x0000_0010;
const STREAM_SEEK_SET: u32 = 0;
const STREAM_SEEK_CUR: u32 = 1;
const OLE_E_NOCONNECTION: HRESULT = 0x8004_0004u32 as i32;

static ACTIVE_OBJECTS: AtomicU32 = AtomicU32::new(0);
static SERVER_LOCKS: AtomicU32 = AtomicU32::new(0);
static NEXT_ADVISE_COOKIE: AtomicU32 = AtomicU32::new(1);

struct ComHolder(usize);

impl ComHolder {
    fn as_ptr(&self) -> *mut c_void {
        self.0 as *mut c_void
    }
}

impl Drop for ComHolder {
    fn drop(&mut self) {
        let p = self.as_ptr();
        if !p.is_null() {
            unsafe {
                com_call_release(p);
            }
        }
    }
}

struct PackageState {
    client_site: Option<Arc<ComHolder>>,
    advises: Vec<(u32, Arc<ComHolder>)>,
    extracted_path: Option<PathBuf>,
    label: String,
    extent: (i32, i32),
    dirty: bool,
}

impl Drop for PackageState {
    fn drop(&mut self) {
        let _ = self.client_site.take();
        self.advises.clear();
        if let Some(p) = self.extracted_path.take() {
            let _ = std::fs::remove_file(p);
        }
    }
}

struct PackageCore {
    state: Mutex<PackageState>,
}

struct PackageFace {
    core: Arc<PackageCore>,
}

impl Drop for PackageFace {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

type PPackage = *mut ComObj<PackageFace>;

unsafe fn pkg_qi_common(
    core: &Arc<PackageCore>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else {
        return E_INVALIDARG;
    };
    let vtbl = if iid == IID_IUnknown || iid == IID_IOleObject {
        ole_object_vtbl()
    } else if iid == IID_IPersist || iid == IID_IPersistStorage {
        persist_storage_vtbl()
    } else {
        return E_NOINTERFACE;
    };
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let face = ComObj::new(vtbl, PackageFace { core: Arc::clone(core) });
    std::ptr::write_unaligned(ppv, face as *mut c_void);
    S_OK
}

unsafe extern "win64" fn pkg_qi(
    this: PPackage,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    pkg_qi_common(&ComObj::inner(this).core, riid, ppv)
}

// ---------------------------------------------------------------------------
// IOleObject (24 slots)
// ---------------------------------------------------------------------------

unsafe extern "win64" fn oo_set_client_site(
    this: PPackage,
    p_client_site: *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let new_holder = if !p_client_site.is_null() {
        com_call_add_ref(p_client_site);
        Some(Arc::new(ComHolder(p_client_site as usize)))
    } else {
        None
    };
    let old = {
        let mut st = ComObj::inner(this).core.state.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::replace(&mut st.client_site, new_holder)
    };
    drop(old);
    S_OK
}

unsafe extern "win64" fn oo_get_client_site(
    this: PPackage,
    pp_client_site: *mut *mut c_void,
) -> HRESULT {
    if pp_client_site.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_client_site);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let holder = {
        let st = ComObj::inner(this).core.state.lock().unwrap_or_else(|e| e.into_inner());
        st.client_site.as_ref().map(Arc::clone)
    };
    if let Some(h) = holder {
        let p = h.as_ptr();
        com_call_add_ref(p);
        std::ptr::write_unaligned(pp_client_site, p);
    }
    S_OK
}

unsafe extern "win64" fn oo_set_host_names(
    this: PPackage,
    _sz_container_app: LPCWSTR,
    sz_container_obj: LPCWSTR,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if let Some(s) = read_wide_z_opt(sz_container_obj, 1024) {
        let mut st = ComObj::inner(this).core.state.lock().unwrap_or_else(|e| e.into_inner());
        st.label = s;
    }
    S_OK
}

unsafe extern "win64" fn oo_close(this: PPackage, _dw_save_option: u32) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let advises = {
        let st = ComObj::inner(this).core.state.lock().unwrap_or_else(|e| e.into_inner());
        st.advises.iter().map(|(_, h)| Arc::clone(h)).collect::<Vec<_>>()
    };
    for adv in advises {
        // IAdviseSink::OnClose is vtable slot 7
        let _ = com_call_slot(adv.as_ptr(), 7, 0, 0, 0);
    }
    S_OK
}

unsafe extern "win64" fn oo_set_moniker(
    _this: PPackage,
    _dw_which: u32,
    _pmk: *mut c_void,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn oo_get_moniker(
    _this: PPackage,
    _dw_assign: u32,
    _dw_which: u32,
    ppmk: *mut *mut c_void,
) -> HRESULT {
    write_null_out(ppmk);
    E_NOTIMPL
}

unsafe extern "win64" fn oo_init_from_data(
    _this: PPackage,
    _p_data: *mut c_void,
    _f_creation: BOOL,
    _dw_reserved: u32,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn oo_get_clipboard_data(
    _this: PPackage,
    _dw_reserved: u32,
    pp_data: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_data);
    E_NOTIMPL
}

unsafe extern "win64" fn oo_do_verb(
    this: PPackage,
    i_verb: i32,
    _lpmsg: *const c_void,
    _p_active_site: *mut c_void,
    _lindex: i32,
    _hwnd_parent: HWND,
    _lprc_pos_rect: *const c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    // Primary / Open / Show verbs succeed if payload is loaded; otherwise E_FAIL.
    let has_file = ComObj::inner(this)
        .core
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .extracted_path
        .is_some();
    if matches!(i_verb, 0 | -1 | -2 | -3) {
        if has_file { S_OK } else { E_FAIL }
    } else {
        E_NOTIMPL
    }
}

unsafe extern "win64" fn oo_enum_verbs(_this: PPackage, pp_enum: *mut *mut c_void) -> HRESULT {
    write_null_out(pp_enum);
    E_NOTIMPL
}

unsafe extern "win64" fn oo_update(_this: PPackage) -> HRESULT {
    S_OK
}

unsafe extern "win64" fn oo_is_up_to_date(_this: PPackage) -> HRESULT {
    S_OK
}

unsafe extern "win64" fn oo_get_user_class_id(this: PPackage, p_clsid: *mut Guid) -> HRESULT {
    if this.is_null() || p_clsid.is_null() {
        return E_POINTER;
    }
    write_guid(p_clsid, CLSID_Package);
    S_OK
}

unsafe extern "win64" fn oo_get_user_type(
    _this: PPackage,
    _dw_form: u32,
    psz_user_type: *mut *mut u16,
) -> HRESULT {
    if psz_user_type.is_null() {
        return E_POINTER;
    }
    let units: Vec<u16> = "Package".encode_utf16().chain(std::iter::once(0)).collect();
    let ptr = ole32::CoTaskMemAlloc(units.len() * 2) as *mut u16;
    if ptr.is_null() {
        return E_OUTOFMEMORY;
    }
    for (i, &u) in units.iter().enumerate() {
        std::ptr::write_unaligned(ptr.add(i), u);
    }
    std::ptr::write_unaligned(psz_user_type, ptr);
    S_OK
}

unsafe extern "win64" fn oo_set_extent(
    this: PPackage,
    _dw_aspect: u32,
    psizel: *const [i32; 2],
) -> HRESULT {
    if this.is_null() || psizel.is_null() {
        return E_POINTER;
    }
    let sz = std::ptr::read_unaligned(psizel);
    let mut st = ComObj::inner(this).core.state.lock().unwrap_or_else(|e| e.into_inner());
    st.extent = (sz[0], sz[1]);
    S_OK
}

unsafe extern "win64" fn oo_get_extent(
    this: PPackage,
    _dw_aspect: u32,
    psizel: *mut [i32; 2],
) -> HRESULT {
    if this.is_null() || psizel.is_null() {
        return E_POINTER;
    }
    let st = ComObj::inner(this).core.state.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(psizel, [st.extent.0, st.extent.1]);
    S_OK
}

unsafe extern "win64" fn oo_advise(
    this: PPackage,
    p_adv_sink: *mut c_void,
    pdw_connection: *mut u32,
) -> HRESULT {
    if pdw_connection.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(pdw_connection, 0);
    if this.is_null() || p_adv_sink.is_null() {
        return E_INVALIDARG;
    }
    com_call_add_ref(p_adv_sink);
    let cookie = NEXT_ADVISE_COOKIE.fetch_add(1, Ordering::Relaxed);
    let mut st = ComObj::inner(this).core.state.lock().unwrap_or_else(|e| e.into_inner());
    st.advises.push((cookie, Arc::new(ComHolder(p_adv_sink as usize))));
    std::ptr::write_unaligned(pdw_connection, cookie);
    S_OK
}

unsafe extern "win64" fn oo_unadvise(this: PPackage, dw_connection: u32) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let removed = {
        let mut st = ComObj::inner(this).core.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(idx) = st.advises.iter().position(|(c, _)| *c == dw_connection) {
            Some(st.advises.remove(idx))
        } else {
            None
        }
    };
    if let Some((_, holder)) = removed {
        drop(holder);
        S_OK
    } else {
        OLE_E_NOCONNECTION
    }
}

unsafe extern "win64" fn oo_enum_advise(_this: PPackage, pp_enum: *mut *mut c_void) -> HRESULT {
    write_null_out(pp_enum);
    E_NOTIMPL
}

unsafe extern "win64" fn oo_get_misc_status(
    _this: PPackage,
    _dw_aspect: u32,
    pdw_status: *mut u32,
) -> HRESULT {
    if pdw_status.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(pdw_status, 0);
    S_OK
}

unsafe extern "win64" fn oo_set_color_scheme(_this: PPackage, _plogpal: *const c_void) -> HRESULT {
    E_NOTIMPL
}

fn ole_object_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 24]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            pkg_qi as *const () as usize,
            com_add_ref::<PackageFace> as *const () as usize,
            com_release::<PackageFace> as *const () as usize,
            oo_set_client_site as *const () as usize,
            oo_get_client_site as *const () as usize,
            oo_set_host_names as *const () as usize,
            oo_close as *const () as usize,
            oo_set_moniker as *const () as usize,
            oo_get_moniker as *const () as usize,
            oo_init_from_data as *const () as usize,
            oo_get_clipboard_data as *const () as usize,
            oo_do_verb as *const () as usize,
            oo_enum_verbs as *const () as usize,
            oo_update as *const () as usize,
            oo_is_up_to_date as *const () as usize,
            oo_get_user_class_id as *const () as usize,
            oo_get_user_type as *const () as usize,
            oo_set_extent as *const () as usize,
            oo_get_extent as *const () as usize,
            oo_advise as *const () as usize,
            oo_unadvise as *const () as usize,
            oo_enum_advise as *const () as usize,
            oo_get_misc_status as *const () as usize,
            oo_set_color_scheme as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// IPersistStorage (10 slots)
// ---------------------------------------------------------------------------

unsafe fn stream_read_exact(stream: *mut c_void, buf: &mut [u8]) -> HRESULT {
    let mut off = 0usize;
    while off < buf.len() {
        let want = buf.len() - off;
        let mut nread = 0u32;
        let hr = com_call_slot(
            stream,
            3,
            buf.as_mut_ptr().add(off) as u64,
            want as u64,
            &mut nread as *mut u32 as u64,
        );
        if hr < 0 {
            return hr;
        }
        let got = (nread as usize).min(want);
        if got == 0 {
            return E_FAIL;
        }
        off += got;
    }
    S_OK
}

unsafe fn discard_cstr(stream: *mut c_void) -> HRESULT {
    let mut b = [0u8; 1];
    for _ in 0..4096 {
        let hr = stream_read_exact(stream, &mut b);
        if hr < 0 {
            return hr;
        }
        if b[0] == 0 {
            return S_OK;
        }
    }
    E_FAIL
}

unsafe extern "win64" fn ps_get_class_id(_this: PPackage, pclsid: *mut Guid) -> HRESULT {
    if pclsid.is_null() {
        return E_POINTER;
    }
    write_guid(pclsid, CLSID_Package);
    S_OK
}

unsafe extern "win64" fn ps_is_dirty(this: PPackage) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let dirty = ComObj::inner(this).core.state.lock().unwrap_or_else(|e| e.into_inner()).dirty;
    if dirty { S_OK } else { S_FALSE }
}

unsafe extern "win64" fn ps_init_new(this: PPackage, p_stg: *mut c_void) -> HRESULT {
    if this.is_null() || p_stg.is_null() {
        return E_INVALIDARG;
    }
    let mut st = ComObj::inner(this).core.state.lock().unwrap_or_else(|e| e.into_inner());
    st.dirty = true;
    S_OK
}

unsafe extern "win64" fn ps_load(this: PPackage, p_stg: *mut c_void) -> HRESULT {
    if this.is_null() || p_stg.is_null() {
        return E_INVALIDARG;
    }
    // Open "\1Ole10Native" stream from IStorage (slot 4)
    let name: [u16; 13] = [
        1, b'O' as u16, b'l' as u16, b'e' as u16, b'1' as u16, b'0' as u16, b'N' as u16,
        b'a' as u16, b't' as u16, b'i' as u16, b'v' as u16, b'e' as u16, 0,
    ];
    let mut stream: *mut c_void = std::ptr::null_mut();
    let hr = com_call_slot_raw(
        p_stg,
        4,
        &[
            name.as_ptr() as u64,
            0,
            STGM_SHARE_EXCLUSIVE as u64,
            0,
            &mut stream as *mut *mut c_void as u64,
        ],
    )
    .map(|v| v as HRESULT)
    .unwrap_or(E_FAIL);
    if hr < 0 || stream.is_null() {
        return if hr < 0 { hr } else { E_FAIL };
    }

    let load_res = (|| -> Result<(PathBuf, Vec<u8>), HRESULT> {
        // Skip stream size (4) + unknown (2) = 6 bytes
        let hr = com_call_slot(stream, 5, 6, STREAM_SEEK_SET as u64, 0);
        if hr < 0 {
            return Err(hr);
        }
        // Discard label & original filename C-strings
        let hr = discard_cstr(stream);
        if hr < 0 {
            return Err(hr);
        }
        let hr = discard_cstr(stream);
        if hr < 0 {
            return Err(hr);
        }
        // Skip 4 unknown bytes
        let hr = com_call_slot(stream, 5, 4, STREAM_SEEK_CUR as u64, 0);
        if hr < 0 {
            return Err(hr);
        }
        // ASCIIZ filename length + bytes
        let mut len_buf = [0u8; 4];
        let hr = stream_read_exact(stream, &mut len_buf);
        if hr < 0 {
            return Err(hr);
        }
        let fn_a_len = u32::from_le_bytes(len_buf) as usize;
        if fn_a_len == 0 || fn_a_len > 4096 {
            return Err(E_FAIL);
        }
        let mut fn_a = vec![0u8; fn_a_len];
        let hr = stream_read_exact(stream, &mut fn_a);
        if hr < 0 {
            return Err(hr);
        }
        let fn_str = String::from_utf8_lossy(
            fn_a.split(|&b| b == 0).next().unwrap_or(b"package.bin"),
        )
        .into_owned();
        // Payload length + bytes
        let hr = stream_read_exact(stream, &mut len_buf);
        if hr < 0 {
            return Err(hr);
        }
        let payload_len = u32::from_le_bytes(len_buf) as usize;
        if payload_len > 64 * 1024 * 1024 {
            return Err(E_OUTOFMEMORY);
        }
        let mut payload = vec![0u8; payload_len];
        if payload_len > 0 {
            let hr = stream_read_exact(stream, &mut payload);
            if hr < 0 {
                return Err(hr);
            }
        }
        let base_name = fn_str
            .rsplit(['\\', '/'])
            .next()
            .filter(|s| !s.is_empty())
            .unwrap_or("package.bin");
        let sanitized: String = base_name
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') { c } else { '_' })
            .collect();
        let out_path = std::env::temp_dir().join(format!(
            "olepkg_{}_{}_{}",
            std::process::id(),
            NEXT_ADVISE_COOKIE.fetch_add(1, Ordering::Relaxed),
            sanitized
        ));
        Ok((out_path, payload))
    })();

    com_call_release(stream);

    match load_res {
        Ok((out_path, payload)) => {
            if std::fs::write(&out_path, &payload).is_err() {
                return E_FAIL;
            }
            let mut st = ComObj::inner(this).core.state.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(old) = st.extracted_path.replace(out_path) {
                let _ = std::fs::remove_file(old);
            }
            st.dirty = false;
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn ps_save(
    _this: PPackage,
    _p_stg_save: *mut c_void,
    _f_same_as_load: BOOL,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn ps_save_completed(_this: PPackage, _p_stg_new: *mut c_void) -> HRESULT {
    S_OK
}

unsafe extern "win64" fn ps_hands_off_storage(_this: PPackage) -> HRESULT {
    S_OK
}

fn persist_storage_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 10]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            pkg_qi as *const () as usize,
            com_add_ref::<PackageFace> as *const () as usize,
            com_release::<PackageFace> as *const () as usize,
            ps_get_class_id as *const () as usize,
            ps_is_dirty as *const () as usize,
            ps_init_new as *const () as usize,
            ps_load as *const () as usize,
            ps_save as *const () as usize,
            ps_save_completed as *const () as usize,
            ps_hands_off_storage as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// IClassFactory & DLL Exports
// ---------------------------------------------------------------------------

struct PackagerClassFactory;

impl Drop for PackagerClassFactory {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

type PPkgCf = *mut ComObj<PackagerClassFactory>;

unsafe extern "win64" fn cf_qi(
    this: PPkgCf,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IClassFactory])
}

unsafe extern "win64" fn cf_create_instance(
    _this: PPkgCf,
    outer: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    if !outer.is_null() {
        return CLASS_E_NOAGGREGATION;
    }
    let core = Arc::new(PackageCore {
        state: Mutex::new(PackageState {
            client_site: None,
            advises: Vec::new(),
            extracted_path: None,
            label: String::new(),
            extent: (1000, 1000),
            dirty: false,
        }),
    });
    pkg_qi_common(&core, riid, ppv)
}

unsafe extern "win64" fn cf_lock_server(_this: PPkgCf, flock: BOOL) -> HRESULT {
    if flock != 0 {
        SERVER_LOCKS.fetch_add(1, Ordering::AcqRel);
    } else {
        let _ = SERVER_LOCKS.fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| {
            Some(n.saturating_sub(1))
        });
    }
    S_OK
}

fn packager_cf_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            cf_qi as *const () as usize,
            com_add_ref::<PackagerClassFactory> as *const () as usize,
            com_release::<PackagerClassFactory> as *const () as usize,
            cf_create_instance as *const () as usize,
            cf_lock_server as *const () as usize,
        ]
    })
}

pub unsafe extern "win64" fn DllGetClassObject(
    rclsid: *const Guid,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(clsid) = read_guid(rclsid) else {
        return E_INVALIDARG;
    };
    if clsid != CLSID_Package {
        return CLASS_E_CLASSNOTAVAILABLE;
    }
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let cf = ComObj::new(packager_cf_vtbl(), PackagerClassFactory);
    let hr = cf_qi(cf, riid, ppv);
    ComObj::release(cf);
    hr
}

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    if ACTIVE_OBJECTS.load(Ordering::Acquire) == 0 && SERVER_LOCKS.load(Ordering::Acquire) == 0 {
        S_OK
    } else {
        S_FALSE
    }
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
    use crate::com::com_call_qi;
    use crate::misc::coml2::StgCreateDocfile;

    #[test]
    fn packager_ole_object_and_ole10native_load() {
        unsafe {
            let mut cf: *mut c_void = std::ptr::null_mut();
            assert_eq!(DllGetClassObject(&CLSID_Package, &IID_IClassFactory, &mut cf), S_OK);
            let mut oo: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(cf, 3, 0, &IID_IOleObject as *const Guid as u64, &mut oo as *mut _ as u64),
                S_OK
            );
            let mut clsid = Guid::ZERO;
            assert_eq!(com_call_slot(oo, 15, &mut clsid as *mut _ as u64, 0, 0), S_OK);
            assert_eq!(clsid, CLSID_Package);

            // Build in-memory Compound File with \1Ole10Native stream and test IPersistStorage::Load
            let mut stg: *mut c_void = std::ptr::null_mut();
            assert_eq!(StgCreateDocfile(std::ptr::null(), 0x1012, 0, &mut stg), S_OK);
            let stm_name: [u16; 13] = [
                1, b'O' as u16, b'l' as u16, b'e' as u16, b'1' as u16, b'0' as u16, b'N' as u16,
                b'a' as u16, b't' as u16, b'i' as u16, b'v' as u16, b'e' as u16, 0,
            ];
            let mut stm: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot_raw(
                    stg,
                    3,
                    &[stm_name.as_ptr() as u64, 0x1012, 0, 0, &mut stm as *mut _ as u64]
                ),
                Some(S_OK as u64)
            );
            let mut blob = Vec::new();
            blob.extend_from_slice(&0u32.to_le_bytes()); // total size placeholder
            blob.extend_from_slice(&2u16.to_le_bytes()); // format tag
            blob.extend_from_slice(b"Label\0");
            blob.extend_from_slice(b"C:\\tmp\\hello.txt\0");
            blob.extend_from_slice(&[0u8; 4]);
            let fname = b"C:\\tmp\\hello.txt\0";
            blob.extend_from_slice(&(fname.len() as u32).to_le_bytes());
            blob.extend_from_slice(fname);
            let payload = b"Hello Packager Payload!";
            blob.extend_from_slice(&(payload.len() as u32).to_le_bytes());
            blob.extend_from_slice(payload);
            assert_eq!(com_call_slot(stm, 4, blob.as_ptr() as u64, blob.len() as u64, 0), S_OK);
            com_call_release(stm);

            let mut ps: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(oo, &IID_IPersistStorage, &mut ps), S_OK);
            assert_eq!(com_call_slot(ps, 6, stg as u64, 0, 0), S_OK);
            assert_eq!(com_call_slot(oo, 11, 0, 0, 0), S_OK); // DoVerb(PRIMARY)

            com_call_release(ps);
            com_call_release(stg);
            com_call_release(oo);
            com_call_release(cf);
            assert_eq!(DllCanUnloadNow(), S_OK);
            assert_eq!(DllRegisterServer(), S_OK);
            assert_eq!(DllUnregisterServer(), S_OK);
        }
    }
}
