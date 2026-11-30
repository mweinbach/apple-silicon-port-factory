// Ported from Wine 11.23 dlls/inseng/ and include/inseng.idl (LGPL-2.1-or-later)
//! `inseng.dll`: Microsoft Active Setup Install Engine (`CLSID_InstallEngine`,
//! `IInstallEngine`, `IInstallEngine2`, `ICifFile`) and helper exports.

use crate::com::{
    com_add_ref, com_release, guid, qi_helper, read_guid, register_vtable_once, write_null_out,
    ComObj, ComPtr, Guid, IID_IClassFactory,
};
use crate::misc::ole32::CoTaskMemAlloc;
use crate::strings::from_ansi;
use crate::types::*;
use std::collections::HashMap;
use std::ffi::c_void;
use std::path::Path;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// CLSIDs, IIDs & constants (inseng.idl)
// ---------------------------------------------------------------------------

pub const CLSID_INSTALL_ENGINE: Guid = guid("6e449686-c509-11cf-aafa-00aa00b6015c");
pub const CLSID_DOWNLOAD_SITE_MGR: Guid = guid("bfc880f1-7484-11d0-8309-00aa00b6015c");

pub const IID_IINSTALL_ENGINE: Guid = guid("6e449684-c509-11cf-aafa-00aa00b6015c");
pub const IID_IINSTALL_ENGINE_CALLBACK: Guid = guid("6e449685-c509-11cf-aafa-00aa00b6015c");
pub const IID_ICIF_FILE: Guid = guid("6e449688-c509-11cf-aafa-00aa00b6015c");
pub const IID_IINSTALL_ENGINE2: Guid = guid("6e449689-c509-11cf-aafa-00aa00b6015c");

const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110u32 as i32;
const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;

// Engine status constants (inseng.h)
const ENGINESTATUS_NOTREADY: DWORD = 0;
const ENGINESTATUS_READY: DWORD = 1;

// Component install status
const INSTALLSTATUS_NOTINSTALLED: DWORD = 0;

static ACTIVE_OBJECTS: AtomicU32 = AtomicU32::new(0);
static SERVER_LOCKS: AtomicU32 = AtomicU32::new(0);

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct COMPONENT_SIZES {
    pub cbSize: DWORD,
    pub dwInstallSize: DWORD,
    pub dwWinDriveSize: DWORD,
    pub dwDownloadSize: DWORD,
    pub dwDependancySize: DWORD,
    pub dwInstallDriveReq: DWORD,
    pub dwWinDriveReq: DWORD,
    pub dwDownloadDriveReq: DWORD,
    pub chWinDrive: u8,
    pub chInstallDrive: u8,
    pub chDownloadDrive: u8,
    pub _pad: u8,
    pub dwTotalDownloadSize: DWORD,
}
const _: () = assert!(std::mem::size_of::<COMPONENT_SIZES>() == 40);

// ---------------------------------------------------------------------------
// ICifFile implementation (INI-backed CIF reader)
// ---------------------------------------------------------------------------

struct CifFileState {
    description: String,
    components: HashMap<String, HashMap<String, String>>,
}

struct CifFileObj {
    state: Mutex<CifFileState>,
}

impl Drop for CifFileObj {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

fn parse_cif_text(text: &str) -> CifFileState {
    let mut sections: HashMap<String, HashMap<String, String>> = HashMap::new();
    let mut current = String::new();
    for raw in text.lines() {
        let t = raw.trim();
        if t.is_empty() || t.starts_with(';') {
            continue;
        }
        if t.starts_with('[') && t.ends_with(']') && t.len() >= 2 {
            current = t[1..t.len() - 1].trim().to_ascii_lowercase();
            sections.entry(current.clone()).or_default();
        } else if !current.is_empty() {
            if let Some((k, v)) = t.split_once('=') {
                sections
                    .entry(current.clone())
                    .or_default()
                    .insert(k.trim().to_ascii_lowercase(), v.trim().trim_matches('"').to_string());
            }
        }
    }
    let description = sections
        .get("version")
        .and_then(|s| s.get("displayname").or_else(|| s.get("description")))
        .cloned()
        .unwrap_or_default();
    CifFileState { description, components: sections }
}

fn create_cif_file_from_path(win_path: &str) -> Result<*mut ComObj<CifFileObj>, HRESULT> {
    let host = crate::path::to_host(win_path).ok_or(E_FAIL)?;
    let text = std::fs::read_to_string(&host).map_err(|_| E_FAIL)?;
    let state = parse_cif_text(&text);
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    Ok(ComObj::new(cif_file_vtbl(), CifFileObj { state: Mutex::new(state) }))
}

unsafe extern "win64" fn cif_qi(
    this: *mut ComObj<CifFileObj>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_ICIF_FILE])
}

unsafe extern "win64" fn cif_enum_components(
    _this: *mut ComObj<CifFileObj>,
    out: *mut *mut c_void,
    _filter: DWORD,
    _pv: LPVOID,
) -> HRESULT {
    write_null_out(out);
    E_NOTIMPL
}

unsafe extern "win64" fn cif_find_component(
    this: *mut ComObj<CifFileObj>,
    id: LPCSTR,
    out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out);
    if this.is_null() || id.is_null() || out.is_null() {
        return E_INVALIDARG;
    }
    let key = from_ansi(id).to_ascii_lowercase();
    let exists = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .components
        .contains_key(&key);
    if exists { E_NOTIMPL } else { E_FAIL }
}

unsafe extern "win64" fn cif_enum_groups(
    _this: *mut ComObj<CifFileObj>,
    out: *mut *mut c_void,
    _filter: DWORD,
    _pv: LPVOID,
) -> HRESULT {
    write_null_out(out);
    E_NOTIMPL
}

unsafe extern "win64" fn cif_find_group(
    _this: *mut ComObj<CifFileObj>,
    _id: LPCSTR,
    out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out);
    E_FAIL
}

unsafe extern "win64" fn cif_enum_modes(
    _this: *mut ComObj<CifFileObj>,
    out: *mut *mut c_void,
    _filter: DWORD,
    _pv: LPVOID,
) -> HRESULT {
    write_null_out(out);
    E_NOTIMPL
}

unsafe extern "win64" fn cif_find_mode(
    _this: *mut ComObj<CifFileObj>,
    _id: LPCSTR,
    out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out);
    E_FAIL
}

unsafe extern "win64" fn cif_get_description(
    this: *mut ComObj<CifFileObj>,
    desc: LPSTR,
    size: DWORD,
) -> HRESULT {
    if this.is_null() || desc.is_null() || size == 0 {
        return E_INVALIDARG;
    }
    let text = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .description
        .clone();
    let bytes = text.as_bytes();
    let n = bytes.len().min((size as usize).saturating_sub(1));
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), desc, n);
    std::ptr::write_unaligned(desc.add(n), 0);
    S_OK
}

unsafe extern "win64" fn cif_get_det_dlls(
    _this: *mut ComObj<CifFileObj>,
    _dlls: *mut LPSTR,
    _size: DWORD,
) -> HRESULT {
    E_NOTIMPL
}

fn cif_file_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 11]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            cif_qi as *const () as usize,
            com_add_ref::<CifFileObj> as *const () as usize,
            com_release::<CifFileObj> as *const () as usize,
            cif_enum_components as *const () as usize,
            cif_find_component as *const () as usize,
            cif_enum_groups as *const () as usize,
            cif_find_group as *const () as usize,
            cif_enum_modes as *const () as usize,
            cif_find_mode as *const () as usize,
            cif_get_description as *const () as usize,
            cif_get_det_dlls as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// InstallEngine (`IInstallEngine` + `IInstallEngine2`)
// ---------------------------------------------------------------------------

struct InstallEngineState {
    status: DWORD,
    base_url: String,
    download_dir: String,
    install_drive: u8,
    install_options: DWORD,
    hwnd: usize,
    cif_path: String,
    cif_file: Option<Arc<ComPtr>>,
    callback: Option<Arc<ComPtr>>,
    stream: Option<Arc<ComPtr>>,
    actions: HashMap<String, (DWORD, DWORD)>,
    suspended: bool,
}

struct InstallEngineObj {
    state: Mutex<InstallEngineState>,
}

impl Drop for InstallEngineObj {
    fn drop(&mut self) {
        // Take retained COM pointers out of the Mutex before releasing them.
        let (cb, st, cif) = {
            let mut g = self.state.lock().unwrap_or_else(|e| e.into_inner());
            (g.callback.take(), g.stream.take(), g.cif_file.take())
        };
        drop(cb);
        drop(st);
        drop(cif);
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

fn create_install_engine() -> *mut ComObj<InstallEngineObj> {
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    ComObj::new(
        install_engine_vtbl(),
        InstallEngineObj {
            state: Mutex::new(InstallEngineState {
                status: ENGINESTATUS_NOTREADY,
                base_url: String::new(),
                download_dir: String::new(),
                install_drive: b'C',
                install_options: 0,
                hwnd: 0,
                cif_path: String::new(),
                cif_file: None,
                callback: None,
                stream: None,
                actions: HashMap::new(),
                suspended: false,
            }),
        },
    )
}

unsafe extern "win64" fn ie_qi(
    this: *mut ComObj<InstallEngineObj>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IINSTALL_ENGINE, IID_IINSTALL_ENGINE2])
}

unsafe extern "win64" fn ie_get_engine_status(
    this: *mut ComObj<InstallEngineObj>,
    status: *mut DWORD,
) -> HRESULT {
    if this.is_null() || status.is_null() {
        return E_INVALIDARG;
    }
    let st = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .status;
    std::ptr::write_unaligned(status, st);
    S_OK
}

unsafe extern "win64" fn ie_set_cif_file(
    this: *mut ComObj<InstallEngineObj>,
    _cab_name: LPCSTR,
    cif_name: LPCSTR,
) -> HRESULT {
    if this.is_null() || cif_name.is_null() {
        return E_INVALIDARG;
    }
    let name = from_ansi(cif_name);
    let mut g = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    g.cif_path = name;
    g.status = ENGINESTATUS_READY;
    S_OK
}

unsafe extern "win64" fn ie_download_components(
    this: *mut ComObj<InstallEngineObj>,
    _flags: DWORD,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    E_NOTIMPL
}

unsafe extern "win64" fn ie_install_components(
    this: *mut ComObj<InstallEngineObj>,
    _flags: DWORD,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    E_NOTIMPL
}

unsafe extern "win64" fn ie_enum_install_ids(
    this: *mut ComObj<InstallEngineObj>,
    index: UINT,
    id_out: *mut LPSTR,
) -> HRESULT {
    if this.is_null() || id_out.is_null() {
        return E_INVALIDARG;
    }
    write_null_out(id_out);
    let key = {
        let g = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        let mut keys: Vec<String> = g.actions.keys().cloned().collect();
        keys.sort();
        keys.get(index as usize).cloned()
    };
    let Some(k) = key else {
        return E_FAIL;
    };
    let bytes = k.as_bytes();
    let p = CoTaskMemAlloc(bytes.len() + 1) as LPSTR;
    if p.is_null() {
        return E_OUTOFMEMORY;
    }
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), p, bytes.len());
    std::ptr::write_unaligned(p.add(bytes.len()), 0);
    std::ptr::write_unaligned(id_out, p);
    S_OK
}

unsafe extern "win64" fn ie_enum_download_ids(
    this: *mut ComObj<InstallEngineObj>,
    index: UINT,
    id_out: *mut LPSTR,
) -> HRESULT {
    ie_enum_install_ids(this, index, id_out)
}

unsafe extern "win64" fn ie_is_component_installed(
    this: *mut ComObj<InstallEngineObj>,
    id: LPCSTR,
    status: *mut DWORD,
) -> HRESULT {
    if this.is_null() || id.is_null() || status.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(status, INSTALLSTATUS_NOTINSTALLED);
    S_OK
}

unsafe extern "win64" fn ie_register_callback(
    this: *mut ComObj<InstallEngineObj>,
    callback: *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let retained = ComPtr::retain(callback).map(Arc::new);
    let prev = {
        let mut g = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::replace(&mut g.callback, retained)
    };
    drop(prev);
    S_OK
}

unsafe extern "win64" fn ie_unregister_callback(this: *mut ComObj<InstallEngineObj>) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let prev = {
        let mut g = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        g.callback.take()
    };
    drop(prev);
    S_OK
}

unsafe extern "win64" fn ie_set_action(
    this: *mut ComObj<InstallEngineObj>,
    id: LPCSTR,
    action: DWORD,
    priority: DWORD,
) -> HRESULT {
    if this.is_null() || id.is_null() {
        return E_INVALIDARG;
    }
    let id_s = from_ansi(id);
    ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .actions
        .insert(id_s, (action, priority));
    S_OK
}

unsafe extern "win64" fn ie_get_sizes(
    this: *mut ComObj<InstallEngineObj>,
    _id: LPCSTR,
    sizes: *mut COMPONENT_SIZES,
) -> HRESULT {
    if this.is_null() || sizes.is_null() {
        return E_INVALIDARG;
    }
    let drive = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .install_drive;
    let mut s = COMPONENT_SIZES::default();
    s.cbSize = std::mem::size_of::<COMPONENT_SIZES>() as DWORD;
    s.chWinDrive = b'C';
    s.chInstallDrive = drive;
    s.chDownloadDrive = drive;
    std::ptr::write_unaligned(sizes, s);
    S_OK
}

unsafe extern "win64" fn ie_launch_extra_command(
    _this: *mut ComObj<InstallEngineObj>,
    _inf_name: LPCSTR,
    _section: LPCSTR,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn ie_get_display_name(
    _this: *mut ComObj<InstallEngineObj>,
    _id: LPCSTR,
    _name: LPCSTR,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn ie_set_base_url(
    this: *mut ComObj<InstallEngineObj>,
    base_name: LPCSTR,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let url = if base_name.is_null() {
        String::new()
    } else {
        from_ansi(base_name)
    };
    ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .base_url = url;
    S_OK
}

unsafe extern "win64" fn ie_set_download_dir(
    this: *mut ComObj<InstallEngineObj>,
    download_dir: LPCSTR,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let dir = if download_dir.is_null() {
        String::new()
    } else {
        from_ansi(download_dir)
    };
    ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .download_dir = dir;
    S_OK
}

unsafe extern "win64" fn ie_set_install_drive(
    this: *mut ComObj<InstallEngineObj>,
    drive: u8,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .install_drive = drive.to_ascii_uppercase();
    S_OK
}

unsafe extern "win64" fn ie_set_install_options(
    this: *mut ComObj<InstallEngineObj>,
    flags: DWORD,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .install_options = flags;
    S_OK
}

unsafe extern "win64" fn ie_set_hwnd(
    this: *mut ComObj<InstallEngineObj>,
    hwnd: HWND,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .hwnd = hwnd as usize;
    S_OK
}

unsafe extern "win64" fn ie_set_istream(
    this: *mut ComObj<InstallEngineObj>,
    stream: *mut c_void,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let retained = ComPtr::retain(stream).map(Arc::new);
    let prev = {
        let mut g = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::replace(&mut g.stream, retained)
    };
    drop(prev);
    S_OK
}

unsafe extern "win64" fn ie_abort(
    this: *mut ComObj<InstallEngineObj>,
    _flags: DWORD,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .status = ENGINESTATUS_READY;
    S_OK
}

unsafe extern "win64" fn ie_suspend(this: *mut ComObj<InstallEngineObj>) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .suspended = true;
    S_OK
}

unsafe extern "win64" fn ie_resume(this: *mut ComObj<InstallEngineObj>) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .suspended = false;
    S_OK
}

unsafe extern "win64" fn ie2_set_local_cif(
    this: *mut ComObj<InstallEngineObj>,
    cif: LPCSTR,
) -> HRESULT {
    if this.is_null() || cif.is_null() {
        return E_INVALIDARG;
    }
    let path = from_ansi(cif);
    let obj = create_cif_file_from_path(&path);
    match obj {
        Ok(ptr) => {
            let retained = ComPtr::from_raw(ptr as *mut c_void).map(Arc::new);
            let prev = {
                let mut g = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
                g.cif_path = path;
                g.status = ENGINESTATUS_READY;
                std::mem::replace(&mut g.cif_file, retained)
            };
            drop(prev);
            S_OK
        }
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn ie2_get_icif_file(
    this: *mut ComObj<InstallEngineObj>,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let cif_arc = {
        let g = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        g.cif_file.clone()
    };
    let Some(arc) = cif_arc else {
        return E_FAIL;
    };
    let raw = arc.as_ptr();
    crate::com::com_call_add_ref(raw);
    std::ptr::write_unaligned(out, raw);
    S_OK
}

fn install_engine_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 27]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            ie_qi as *const () as usize,
            com_add_ref::<InstallEngineObj> as *const () as usize,
            com_release::<InstallEngineObj> as *const () as usize,
            ie_get_engine_status as *const () as usize,
            ie_set_cif_file as *const () as usize,
            ie_download_components as *const () as usize,
            ie_install_components as *const () as usize,
            ie_enum_install_ids as *const () as usize,
            ie_enum_download_ids as *const () as usize,
            ie_is_component_installed as *const () as usize,
            ie_register_callback as *const () as usize,
            ie_unregister_callback as *const () as usize,
            ie_set_action as *const () as usize,
            ie_get_sizes as *const () as usize,
            ie_launch_extra_command as *const () as usize,
            ie_get_display_name as *const () as usize,
            ie_set_base_url as *const () as usize,
            ie_set_download_dir as *const () as usize,
            ie_set_install_drive as *const () as usize,
            ie_set_install_options as *const () as usize,
            ie_set_hwnd as *const () as usize,
            ie_set_istream as *const () as usize,
            ie_abort as *const () as usize,
            ie_suspend as *const () as usize,
            ie_resume as *const () as usize,
            ie2_set_local_cif as *const () as usize,
            ie2_get_icif_file as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// IClassFactory for CLSID_InstallEngine
// ---------------------------------------------------------------------------

struct InsengFactory;

impl Drop for InsengFactory {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}

unsafe extern "win64" fn cf_qi(
    this: *mut ComObj<InsengFactory>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IClassFactory])
}

unsafe extern "win64" fn cf_create_instance(
    _this: *mut ComObj<InsengFactory>,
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
    let eng = create_install_engine();
    let hr = ie_qi(eng, riid, ppv);
    com_release(eng);
    hr
}

unsafe extern "win64" fn cf_lock_server(
    _this: *mut ComObj<InsengFactory>,
    lock: BOOL,
) -> HRESULT {
    if lock != FALSE {
        SERVER_LOCKS.fetch_add(1, Ordering::AcqRel);
    } else {
        let _ = SERVER_LOCKS.fetch_update(Ordering::AcqRel, Ordering::Acquire, |v| {
            Some(v.saturating_sub(1))
        });
    }
    S_OK
}

fn factory_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            cf_qi as *const () as usize,
            com_add_ref::<InsengFactory> as *const () as usize,
            com_release::<InsengFactory> as *const () as usize,
            cf_create_instance as *const () as usize,
            cf_lock_server as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// Exported Win64 Functions (inseng.spec)
// ---------------------------------------------------------------------------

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
    if clsid == CLSID_INSTALL_ENGINE {
        ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
        let cf = ComObj::new(factory_vtbl(), InsengFactory);
        let hr = cf_qi(cf, riid, ppv);
        com_release(cf);
        return hr;
    }
    CLASS_E_CLASSNOTAVAILABLE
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

pub unsafe extern "win64" fn DllInstall(_bInstall: BOOL, _cmdline: LPCWSTR) -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn CheckTrustEx(
    _a: LPVOID,
    _b: LPVOID,
    _c: LPVOID,
    _d: LPVOID,
    _e: LPVOID,
) -> BOOL {
    TRUE
}

pub unsafe extern "win64" fn CheckTrust(
    _pszFile: LPCSTR,
    _pv1: LPVOID,
    _pv2: LPVOID,
) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn CheckForVersionConflict(
    _pszFile: LPCSTR,
    _dwVerHi: DWORD,
    _dwVerLo: DWORD,
    _pszSection: LPCSTR,
    _pszInf: LPCSTR,
    _dwFlags: DWORD,
) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn DownloadFile(
    _pszUrl: LPCSTR,
    _pszLocalFile: LPCSTR,
    _dwFlags: DWORD,
) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn GetICifFileFromFile(
    ppCifFile: *mut *mut c_void,
    pszFile: LPCSTR,
) -> HRESULT {
    if ppCifFile.is_null() {
        return E_POINTER;
    }
    write_null_out(ppCifFile);
    if pszFile.is_null() {
        return E_INVALIDARG;
    }
    let path = from_ansi(pszFile);
    match create_cif_file_from_path(&path) {
        Ok(obj) => {
            std::ptr::write_unaligned(ppCifFile, obj as *mut c_void);
            S_OK
        }
        Err(hr) => hr,
    }
}

pub unsafe extern "win64" fn GetICifRWFileFromFile(
    ppCifFile: *mut *mut c_void,
    pszFile: LPCSTR,
) -> HRESULT {
    GetICifFileFromFile(ppCifFile, pszFile)
}

pub unsafe extern "win64" fn PurgeDownloadDirectory(pszDir: LPCSTR) -> HRESULT {
    if pszDir.is_null() {
        return E_INVALIDARG;
    }
    let dir = from_ansi(pszDir);
    if dir.is_empty() {
        return E_INVALIDARG;
    }
    let Some(host) = crate::path::to_host(&dir) else {
        return E_FAIL;
    };
    if !host.is_dir() || host == Path::new("/") || crate::path::is_protected_host_write(&host) {
        return E_FAIL;
    }
    let Ok(entries) = std::fs::read_dir(&host) else {
        return E_FAIL;
    };
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_file() {
            let _ = std::fs::remove_file(p);
        }
    }
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_release, com_call_slot};

    #[test]
    fn install_engine_com_lifecycle_and_cif() {
        let host = std::env::temp_dir().join(format!("inseng_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&host);
        std::fs::create_dir_all(&host).unwrap();
        std::fs::write(
            host.join("test.cif"),
            "[Version]\r\nDisplayName=\"Active Setup Test\"\r\n",
        )
        .unwrap();
        let win_dir = format!("T:\\inseng_{}", std::process::id());
        crate::path::add_mount(&win_dir, &host);

        unsafe {
            let mut cf: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                DllGetClassObject(&CLSID_INSTALL_ENGINE, &IID_IClassFactory, &mut cf),
                S_OK
            );
            assert!(!cf.is_null());

            let mut eng: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(cf, 3, 0, &IID_IINSTALL_ENGINE2 as *const Guid as u64, &mut eng as *mut _ as u64),
                S_OK
            );
            assert!(!eng.is_null());
            com_call_release(cf);

            let mut status = 99u32;
            assert_eq!(com_call_slot(eng, 3, &mut status as *mut u32 as u64, 0, 0), S_OK);
            assert_eq!(status, ENGINESTATUS_NOTREADY);

            let cif_path = format!("{win_dir}\\test.cif\0");
            assert_eq!(com_call_slot(eng, 25, cif_path.as_ptr() as u64, 0, 0), S_OK);
            assert_eq!(com_call_slot(eng, 3, &mut status as *mut u32 as u64, 0, 0), S_OK);
            assert_eq!(status, ENGINESTATUS_READY);

            let mut cif: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_slot(eng, 26, &mut cif as *mut _ as u64, 0, 0), S_OK);
            assert!(!cif.is_null());
            let mut desc = [0u8; 64];
            assert_eq!(com_call_slot(cif, 9, desc.as_mut_ptr() as u64, 64, 0), S_OK);
            assert_eq!(from_ansi(desc.as_ptr()), "Active Setup Test");
            com_call_release(cif);

            // SetAction & EnumInstallIDs
            assert_eq!(com_call_slot(eng, 12, b"compA\0".as_ptr() as u64, 1, 0), S_OK);
            let mut id_ptr: LPSTR = std::ptr::null_mut();
            assert_eq!(com_call_slot(eng, 7, 0, &mut id_ptr as *mut _ as u64, 0), S_OK);
            assert_eq!(from_ansi(id_ptr), "compA");
            crate::misc::ole32::CoTaskMemFree(id_ptr as *mut c_void);

            com_call_release(eng);

            // PurgeDownloadDirectory removes files safely.
            let win_z = format!("{win_dir}\0");
            assert_eq!(PurgeDownloadDirectory(win_z.as_ptr()), S_OK);
            assert!(!host.join("test.cif").exists());

            assert_eq!(CheckTrustEx(std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut()), TRUE);
            assert_eq!(DllInstall(TRUE, std::ptr::null()), S_OK);
            assert_eq!(DllRegisterServer(), S_OK);
            assert_eq!(DllUnregisterServer(), S_OK);
            assert_eq!(DllCanUnloadNow(), S_OK);
        }
        let _ = std::fs::remove_dir_all(&host);
    }

    #[test]
    fn exports_present_in_inseng_table() {
        for sym in [
            "CheckForVersionConflict",
            "CheckTrust",
            "CheckTrustEx",
            "DllCanUnloadNow",
            "DllGetClassObject",
            "DllInstall",
            "DllRegisterServer",
            "DllUnregisterServer",
            "DownloadFile",
            "GetICifFileFromFile",
            "GetICifRWFileFromFile",
            "PurgeDownloadDirectory",
        ] {
            assert!(
                crate::lookup("inseng.dll", sym).is_some(),
                "missing export inseng.dll!{sym}"
            );
        }
    }
}
