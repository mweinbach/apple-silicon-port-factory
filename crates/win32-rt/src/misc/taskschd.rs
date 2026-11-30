// Ported from Wine 11.23 dlls/taskschd/ (LGPL-2.1-or-later)
//! `taskschd.dll`: Windows Task Scheduler 2.0 COM API.
//!
//! Exports `DllGetClassObject`, `DllCanUnloadNow`, `DllRegisterServer`, `DllUnregisterServer`,
//! and `DllGetVersion`, providing `CLSID_TaskScheduler` (`ITaskService`) along with
//! `ITaskFolder`, `ITaskFolderCollection`, `IRegisteredTask`, `IRegisteredTaskCollection`,
//! `ITaskDefinition`, `IRegistrationInfo`, `ITaskSettings`, `IPrincipal`, `IActionCollection`,
//! `IExecAction`, `ITriggerCollection`, `ITrigger`, and `IEnumVARIANT`.

use std::collections::BTreeMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use crate::com::{
    com_add_ref, com_from_iface, com_release, guid, qi_helper, read_guid, register_vtable_once,
    write_null_out, ComObj, Guid, IID_IClassFactory, IID_IDispatch,
};
use crate::misc::oleaut32::{SysAllocString, VariantInit};
use crate::strings::{from_wide, read_wide_z_opt, to_wide_z};
use crate::types::*;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// CLSIDs, IIDs & Constants (taskschd.idl)
// ---------------------------------------------------------------------------

pub const CLSID_TaskScheduler: Guid = guid("0f87369f-a4e5-4cfc-bd3e-73e6154572dd");

pub const IID_ITaskService: Guid = guid("2faba4c7-4da9-4013-9697-20cc3fd40f85");
pub const IID_ITaskFolder: Guid = guid("8cfac062-a080-4c15-9a88-aa7c2af80dfc");
pub const IID_ITaskFolderCollection: Guid = guid("79184a66-8664-423f-97f1-637356a5d812");
pub const IID_IRegisteredTask: Guid = guid("9c86f320-dee3-4dd1-b972-a303f26b061e");
pub const IID_IRegisteredTaskCollection: Guid = guid("86627eb4-42a7-41e4-a4d9-ac33a72f2d52");
pub const IID_ITaskDefinition: Guid = guid("f5bc8fc5-536d-4f77-b852-fbc1356fdeb6");
pub const IID_IRegistrationInfo: Guid = guid("416d8b73-cb41-4ea1-805c-9be9a5ac4a74");
pub const IID_ITaskSettings: Guid = guid("8fd4711d-2d02-4c8c-87e3-eff699de127e");
pub const IID_IPrincipal: Guid = guid("d98d51e5-c9b4-496a-a9c1-18980261cf0f");
pub const IID_IActionCollection: Guid = guid("02820e19-7b98-4ed2-b2e8-fdccceff619b");
pub const IID_IAction: Guid = guid("bae54997-48b1-4cbe-9965-d6be263ebea4");
pub const IID_IExecAction: Guid = guid("4c3d624d-fd6b-49a3-b9b7-09cb3cd3f047");
pub const IID_ITriggerCollection: Guid = guid("85df5081-1b24-4f32-878a-d9d14df4cb77");
pub const IID_ITrigger: Guid = guid("09941815-ea89-4b5b-89e0-2a773801fac3");
pub const IID_ITimeTrigger: Guid = guid("b45747e0-eba7-4276-9f29-85c5bb300006");
pub const IID_IDailyTrigger: Guid = guid("126c5cd8-b288-41d5-8dbf-e491446adc5c");
pub const IID_IBootTrigger: Guid = guid("2a9c35da-d357-41f4-bbc1-207ac1b1f3cb");
pub const IID_ILogonTrigger: Guid = guid("72dade38-fae4-4b3e-baf4-5d009af02b1c");
pub const IID_IRegistrationTrigger: Guid = guid("4c8fec3a-c218-4e0c-b23d-629024db91a2");
pub const IID_IIdleTrigger: Guid = guid("d537d2b0-9fb3-4d34-9739-1ff5ce7b1ef3");
pub const IID_IEnumVARIANT: Guid = guid("00020404-0000-0000-c000-000000000046");

pub const TASK_ACTION_EXEC: i32 = 0;

pub const TASK_STATE_UNKNOWN: i32 = 0;
pub const TASK_STATE_DISABLED: i32 = 1;
pub const TASK_STATE_QUEUED: i32 = 2;
pub const TASK_STATE_READY: i32 = 3;
pub const TASK_STATE_RUNNING: i32 = 4;

pub const TASK_CREATE: i32 = 2;
pub const TASK_UPDATE: i32 = 4;
pub const TASK_CREATE_OR_UPDATE: i32 = 6;
pub const TASK_DISABLE: i32 = 8;

const VARIANT_TRUE: i16 = -1;
const VARIANT_FALSE: i16 = 0;
const VT_I2: u16 = 2;
const VT_I4: u16 = 3;
const VT_BSTR: u16 = 8;
const VT_DISPATCH: u16 = 9;
const VT_UI4: u16 = 19;

const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110u32 as i32;
const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;
const SCHED_E_NOT_CONNECTED: HRESULT = 0x8004_1315u32 as i32;
const HRESULT_FILE_NOT_FOUND: HRESULT = 0x8007_0002u32 as i32;
const HRESULT_PATH_NOT_FOUND: HRESULT = 0x8007_0003u32 as i32;
const HRESULT_ALREADY_EXISTS: HRESULT = 0x8007_00B7u32 as i32;
const DISP_E_BADINDEX: HRESULT = 0x8002_000Bu32 as i32;

static LIVE_OBJECTS: AtomicU32 = AtomicU32::new(0);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DLLVERSIONINFO {
    pub cbSize: u32,
    pub dwMajorVersion: u32,
    pub dwMinorVersion: u32,
    pub dwBuildNumber: u32,
    pub dwPlatformID: u32,
}

unsafe fn alloc_bstr(s: &str) -> *mut u16 {
    let w = to_wide_z(s);
    SysAllocString(w.as_ptr())
}

unsafe fn write_bstr_out(out: *mut *mut u16, s: &str) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let b = alloc_bstr(s);
    if b.is_null() {
        return E_OUTOFMEMORY;
    }
    std::ptr::write_unaligned(out, b);
    S_OK
}

unsafe fn variant_to_opt_string(v: *const u8) -> Option<String> {
    if v.is_null() {
        return None;
    }
    let vt = std::ptr::read_unaligned(v as *const u16);
    if vt == VT_BSTR {
        let p = std::ptr::read_unaligned(v.add(8) as *const *const u16);
        if p.is_null() {
            Some(String::new())
        } else {
            Some(from_wide(p))
        }
    } else {
        None
    }
}

unsafe fn variant_to_index_1based(v: *const u8) -> Option<usize> {
    if v.is_null() {
        return None;
    }
    let vt = std::ptr::read_unaligned(v as *const u16);
    let idx: i64 = match vt {
        VT_I2 => std::ptr::read_unaligned(v.add(8) as *const i16) as i64,
        VT_I4 => std::ptr::read_unaligned(v.add(8) as *const i32) as i64,
        VT_UI4 => std::ptr::read_unaligned(v.add(8) as *const u32) as i64,
        _ => return None,
    };
    if idx >= 1 {
        Some((idx - 1) as usize)
    } else {
        None
    }
}

// ---------------------------------------------------------------------------
// Shared Task Scheduler 2.0 Data Model & Global Store
// ---------------------------------------------------------------------------

#[derive(Clone, Default)]
struct RegInfoModel {
    description: String,
    author: String,
    version: String,
    date: String,
    documentation: String,
    uri: String,
    source: String,
}

#[derive(Clone)]
struct SettingsModel {
    start_when_available: bool,
    enabled: bool,
    priority: i32,
    hidden: bool,
}

impl Default for SettingsModel {
    fn default() -> Self {
        Self {
            start_when_available: false,
            enabled: true,
            priority: 7,
            hidden: false,
        }
    }
}

#[derive(Clone, Default)]
struct PrincipalModel {
    id: String,
    user_id: String,
    logon_type: i32,
    run_level: i32,
}

#[derive(Clone)]
struct ActionModel {
    id: String,
    action_type: i32,
    path: String,
    arguments: String,
    working_dir: String,
}

impl Default for ActionModel {
    fn default() -> Self {
        Self {
            id: String::new(),
            action_type: TASK_ACTION_EXEC,
            path: String::new(),
            arguments: String::new(),
            working_dir: String::new(),
        }
    }
}

#[derive(Clone)]
struct TriggerModel {
    trigger_type: i32,
    id: String,
    start_boundary: String,
    end_boundary: String,
    enabled: bool,
}

impl TriggerModel {
    fn new(trigger_type: i32) -> Self {
        Self {
            trigger_type,
            id: String::new(),
            start_boundary: String::new(),
            end_boundary: String::new(),
            enabled: true,
        }
    }
}

#[derive(Clone, Default)]
struct TaskDefModel {
    reg_info: RegInfoModel,
    settings: SettingsModel,
    principal: PrincipalModel,
    actions: Vec<ActionModel>,
    actions_context: String,
    triggers: Vec<TriggerModel>,
    data: String,
    raw_xml: Option<String>,
}

impl TaskDefModel {
    fn to_xml(&self) -> String {
        if let Some(ref xml) = self.raw_xml {
            return xml.clone();
        }
        let mut s = String::from(
            "<?xml version=\"1.0\" encoding=\"UTF-16\"?>\n<Task version=\"1.2\" xmlns=\"http://schemas.microsoft.com/windows/2004/02/mit/task\">\n",
        );
        s.push_str("  <RegistrationInfo>\n");
        if !self.reg_info.author.is_empty() {
            s.push_str(&format!("    <Author>{}</Author>\n", self.reg_info.author));
        }
        if !self.reg_info.description.is_empty() {
            s.push_str(&format!(
                "    <Description>{}</Description>\n",
                self.reg_info.description
            ));
        }
        if !self.reg_info.uri.is_empty() {
            s.push_str(&format!("    <URI>{}</URI>\n", self.reg_info.uri));
        }
        s.push_str("  </RegistrationInfo>\n");
        s.push_str("  <Settings>\n");
        s.push_str(&format!(
            "    <Enabled>{}</Enabled>\n    <Hidden>{}</Hidden>\n    <Priority>{}</Priority>\n",
            self.settings.enabled, self.settings.hidden, self.settings.priority
        ));
        s.push_str("  </Settings>\n");
        s.push_str("  <Actions>\n");
        for a in &self.actions {
            s.push_str("    <Exec>\n");
            s.push_str(&format!("      <Command>{}</Command>\n", a.path));
            if !a.arguments.is_empty() {
                s.push_str(&format!("      <Arguments>{}</Arguments>\n", a.arguments));
            }
            if !a.working_dir.is_empty() {
                s.push_str(&format!(
                    "      <WorkingDirectory>{}</WorkingDirectory>\n",
                    a.working_dir
                ));
            }
            s.push_str("    </Exec>\n");
        }
        s.push_str("  </Actions>\n</Task>\n");
        s
    }
}

#[derive(Clone)]
struct RegisteredTaskEntry {
    enabled: bool,
    last_result: i32,
    sddl: String,
    def: TaskDefModel,
}

struct TaskStore {
    folders: BTreeMap<String, String>, // canonical path -> sddl
    tasks: BTreeMap<String, RegisteredTaskEntry>, // canonical path -> entry
}

impl TaskStore {
    fn new() -> Self {
        let mut folders = BTreeMap::new();
        folders.insert("\\".to_string(), String::new());
        Self {
            folders,
            tasks: BTreeMap::new(),
        }
    }
}

fn global_store() -> &'static Mutex<TaskStore> {
    static S: OnceLock<Mutex<TaskStore>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(TaskStore::new()))
}

fn normalize_task_path(base: &str, rel: &str) -> String {
    let trimmed = rel.trim().replace('/', "\\");
    let combined = if trimmed.is_empty() || trimmed == "\\" {
        base.to_string()
    } else if trimmed.starts_with('\\') {
        trimmed
    } else if base == "\\" {
        format!("\\{trimmed}")
    } else {
        format!("{base}\\{trimmed}")
    };
    let mut parts: Vec<&str> = Vec::new();
    for seg in combined.split('\\') {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." {
            parts.pop();
        } else {
            parts.push(seg);
        }
    }
    if parts.is_empty() {
        "\\".to_string()
    } else {
        format!("\\{}", parts.join("\\"))
    }
}

fn split_parent_and_name(path: &str) -> (&str, &str) {
    if path == "\\" {
        return ("\\", "\\");
    }
    match path.rfind('\\') {
        Some(0) => ("\\", &path[1..]),
        Some(pos) => (&path[..pos], &path[pos + 1..]),
        None => ("\\", path),
    }
}

// ---------------------------------------------------------------------------
// Shared IDispatch stub slots (all Task Scheduler 2.0 interfaces inherit IDispatch)
// ---------------------------------------------------------------------------

unsafe extern "win64" fn disp_get_type_info_count(
    _this: *mut c_void,
    pctinfo: *mut u32,
) -> HRESULT {
    if pctinfo.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(pctinfo, 0);
    S_OK
}

unsafe extern "win64" fn disp_get_type_info(
    _this: *mut c_void,
    _itinfo: u32,
    _lcid: u32,
    pptinfo: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pptinfo);
    E_NOTIMPL
}

unsafe extern "win64" fn disp_get_ids_of_names(
    _this: *mut c_void,
    _riid: *const Guid,
    _names: *const LPCWSTR,
    _cnames: u32,
    _lcid: u32,
    _rgdispid: *mut i32,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn disp_invoke(
    _this: *mut c_void,
    _dispid: i32,
    _riid: *const Guid,
    _lcid: u32,
    _flags: u16,
    _params: *mut c_void,
    _res: *mut c_void,
    _excep: *mut c_void,
    _arg_err: *mut u32,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn method_not_impl(_this: *mut c_void) -> HRESULT {
    E_NOTIMPL
}

// ---------------------------------------------------------------------------
// IEnumVARIANT for folder & task collections
// ---------------------------------------------------------------------------

struct ComDispatchEnum {
    items: Vec<*mut c_void>,
    pos: Mutex<usize>,
}

unsafe impl Send for ComDispatchEnum {}
unsafe impl Sync for ComDispatchEnum {}

impl Drop for ComDispatchEnum {
    fn drop(&mut self) {
        for &p in &self.items {
            if !p.is_null() {
                unsafe {
                    crate::com::com_call_release(p);
                }
            }
        }
        LIVE_OBJECTS.fetch_sub(1, Ordering::Relaxed);
    }
}

unsafe extern "win64" fn enum_var_qi(
    this: *mut ComObj<ComDispatchEnum>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IEnumVARIANT])
}

unsafe extern "win64" fn enum_var_next(
    this: *mut ComObj<ComDispatchEnum>,
    celt: u32,
    rgvar: *mut u8,
    fetched: *mut u32,
) -> HRESULT {
    if this.is_null() || rgvar.is_null() {
        return E_INVALIDARG;
    }
    let inner = ComObj::inner(this);
    let mut batch: Vec<*mut c_void> = Vec::new();
    {
        let mut pos = inner.pos.lock().unwrap_or_else(|e| e.into_inner());
        while batch.len() < celt as usize && *pos < inner.items.len() {
            batch.push(inner.items[*pos]);
            *pos += 1;
        }
    }
    // Call AddRef outside mutex.
    for (i, &p) in batch.iter().enumerate() {
        crate::com::com_call_add_ref(p);
        let dst = rgvar.add(i * 24);
        VariantInit(dst);
        std::ptr::write_unaligned(dst as *mut u16, VT_DISPATCH);
        std::ptr::write_unaligned(dst.add(8) as *mut *mut c_void, p);
    }
    if !fetched.is_null() {
        std::ptr::write_unaligned(fetched, batch.len() as u32);
    }
    if batch.len() == celt as usize {
        S_OK
    } else {
        S_FALSE
    }
}

unsafe extern "win64" fn enum_var_skip(this: *mut ComObj<ComDispatchEnum>, celt: u32) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let inner = ComObj::inner(this);
    let mut pos = inner.pos.lock().unwrap_or_else(|e| e.into_inner());
    let next = (*pos).saturating_add(celt as usize);
    if next <= inner.items.len() {
        *pos = next;
        S_OK
    } else {
        *pos = inner.items.len();
        S_FALSE
    }
}

unsafe extern "win64" fn enum_var_reset(this: *mut ComObj<ComDispatchEnum>) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    *ComObj::inner(this).pos.lock().unwrap_or_else(|e| e.into_inner()) = 0;
    S_OK
}

unsafe extern "win64" fn enum_var_clone(
    this: *mut ComObj<ComDispatchEnum>,
    pp_enum: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() || pp_enum.is_null() {
        return E_POINTER;
    }
    let inner = ComObj::inner(this);
    let cur = *inner.pos.lock().unwrap_or_else(|e| e.into_inner());
    let items = inner.items.clone();
    for &p in &items {
        crate::com::com_call_add_ref(p);
    }
    LIVE_OBJECTS.fetch_add(1, Ordering::Relaxed);
    let obj = ComObj::new(
        enum_var_vtbl(),
        ComDispatchEnum {
            items,
            pos: Mutex::new(cur),
        },
    );
    std::ptr::write_unaligned(pp_enum, obj as *mut c_void);
    S_OK
}

fn enum_var_vtbl() -> *const usize {
    static V: OnceLock<[usize; 7]> = OnceLock::new();
    register_vtable_once(&V, || {
        [
            enum_var_qi as *const () as usize,
            com_add_ref::<ComDispatchEnum> as *const () as usize,
            com_release::<ComDispatchEnum> as *const () as usize,
            enum_var_next as *const () as usize,
            enum_var_skip as *const () as usize,
            enum_var_reset as *const () as usize,
            enum_var_clone as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// IRegistrationInfo (25 slots)
// ---------------------------------------------------------------------------

struct RegInfoInner {
    def: Arc<Mutex<TaskDefModel>>,
}

impl Drop for RegInfoInner {
    fn drop(&mut self) {
        LIVE_OBJECTS.fetch_sub(1, Ordering::Relaxed);
    }
}

unsafe extern "win64" fn ri_qi(
    this: *mut ComObj<RegInfoInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IDispatch, IID_IRegistrationInfo])
}

macro_rules! def_bstr_prop {
    ($get_fn:ident, $put_fn:ident, $inner:ty, $field:ident) => {
        unsafe extern "win64" fn $get_fn(this: *mut ComObj<$inner>, out: *mut *mut u16) -> HRESULT {
            if this.is_null() {
                return E_INVALIDARG;
            }
            let val = ComObj::inner(this)
                .def
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .reg_info
                .$field
                .clone();
            write_bstr_out(out, &val)
        }
        unsafe extern "win64" fn $put_fn(this: *mut ComObj<$inner>, val: LPCWSTR) -> HRESULT {
            if this.is_null() {
                return E_INVALIDARG;
            }
            let s = read_wide_z_opt(val, 4096).unwrap_or_default();
            ComObj::inner(this)
                .def
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .reg_info
                .$field = s;
            S_OK
        }
    };
}

def_bstr_prop!(ri_get_desc, ri_put_desc, RegInfoInner, description);
def_bstr_prop!(ri_get_author, ri_put_author, RegInfoInner, author);
def_bstr_prop!(ri_get_version, ri_put_version, RegInfoInner, version);
def_bstr_prop!(ri_get_date, ri_put_date, RegInfoInner, date);
def_bstr_prop!(ri_get_doc, ri_put_doc, RegInfoInner, documentation);
def_bstr_prop!(ri_get_uri, ri_put_uri, RegInfoInner, uri);
def_bstr_prop!(ri_get_source, ri_put_source, RegInfoInner, source);

fn reg_info_vtbl() -> *const usize {
    static V: OnceLock<[usize; 25]> = OnceLock::new();
    register_vtable_once(&V, || {
        let mut t = [method_not_impl as *const () as usize; 25];
        t[0] = ri_qi as *const () as usize;
        t[1] = com_add_ref::<RegInfoInner> as *const () as usize;
        t[2] = com_release::<RegInfoInner> as *const () as usize;
        t[3] = disp_get_type_info_count as *const () as usize;
        t[4] = disp_get_type_info as *const () as usize;
        t[5] = disp_get_ids_of_names as *const () as usize;
        t[6] = disp_invoke as *const () as usize;
        t[7] = ri_get_desc as *const () as usize;
        t[8] = ri_put_desc as *const () as usize;
        t[9] = ri_get_author as *const () as usize;
        t[10] = ri_put_author as *const () as usize;
        t[11] = ri_get_version as *const () as usize;
        t[12] = ri_put_version as *const () as usize;
        t[13] = ri_get_date as *const () as usize;
        t[14] = ri_put_date as *const () as usize;
        t[15] = ri_get_doc as *const () as usize;
        t[16] = ri_put_doc as *const () as usize;
        t[19] = ri_get_uri as *const () as usize;
        t[20] = ri_put_uri as *const () as usize;
        t[23] = ri_get_source as *const () as usize;
        t[24] = ri_put_source as *const () as usize;
        t
    })
}

// ---------------------------------------------------------------------------
// ITaskSettings (55 slots)
// ---------------------------------------------------------------------------

struct SettingsInner {
    def: Arc<Mutex<TaskDefModel>>,
}

impl Drop for SettingsInner {
    fn drop(&mut self) {
        LIVE_OBJECTS.fetch_sub(1, Ordering::Relaxed);
    }
}

unsafe extern "win64" fn set_qi(
    this: *mut ComObj<SettingsInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IDispatch, IID_ITaskSettings])
}

unsafe extern "win64" fn set_get_enabled(this: *mut ComObj<SettingsInner>, out: *mut i16) -> HRESULT {
    if this.is_null() || out.is_null() {
        return E_POINTER;
    }
    let en = ComObj::inner(this).def.lock().unwrap_or_else(|e| e.into_inner()).settings.enabled;
    std::ptr::write_unaligned(out, if en { VARIANT_TRUE } else { VARIANT_FALSE });
    S_OK
}

unsafe extern "win64" fn set_put_enabled(this: *mut ComObj<SettingsInner>, v: i16) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    ComObj::inner(this).def.lock().unwrap_or_else(|e| e.into_inner()).settings.enabled = v != 0;
    S_OK
}

unsafe extern "win64" fn set_get_hidden(this: *mut ComObj<SettingsInner>, out: *mut i16) -> HRESULT {
    if this.is_null() || out.is_null() {
        return E_POINTER;
    }
    let h = ComObj::inner(this).def.lock().unwrap_or_else(|e| e.into_inner()).settings.hidden;
    std::ptr::write_unaligned(out, if h { VARIANT_TRUE } else { VARIANT_FALSE });
    S_OK
}

unsafe extern "win64" fn set_put_hidden(this: *mut ComObj<SettingsInner>, v: i16) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    ComObj::inner(this).def.lock().unwrap_or_else(|e| e.into_inner()).settings.hidden = v != 0;
    S_OK
}

unsafe extern "win64" fn set_get_priority(this: *mut ComObj<SettingsInner>, out: *mut i32) -> HRESULT {
    if this.is_null() || out.is_null() {
        return E_POINTER;
    }
    let p = ComObj::inner(this).def.lock().unwrap_or_else(|e| e.into_inner()).settings.priority;
    std::ptr::write_unaligned(out, p);
    S_OK
}

unsafe extern "win64" fn set_put_priority(this: *mut ComObj<SettingsInner>, p: i32) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    ComObj::inner(this).def.lock().unwrap_or_else(|e| e.into_inner()).settings.priority = p;
    S_OK
}

unsafe extern "win64" fn set_get_start_when_avail(
    this: *mut ComObj<SettingsInner>,
    out: *mut i16,
) -> HRESULT {
    if this.is_null() || out.is_null() {
        return E_POINTER;
    }
    let v = ComObj::inner(this)
        .def
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .settings
        .start_when_available;
    std::ptr::write_unaligned(out, if v { VARIANT_TRUE } else { VARIANT_FALSE });
    S_OK
}

unsafe extern "win64" fn set_put_start_when_avail(
    this: *mut ComObj<SettingsInner>,
    v: i16,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    ComObj::inner(this)
        .def
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .settings
        .start_when_available = v != 0;
    S_OK
}

fn settings_vtbl() -> *const usize {
    static V: OnceLock<[usize; 55]> = OnceLock::new();
    register_vtable_once(&V, || {
        let mut t = [method_not_impl as *const () as usize; 55];
        t[0] = set_qi as *const () as usize;
        t[1] = com_add_ref::<SettingsInner> as *const () as usize;
        t[2] = com_release::<SettingsInner> as *const () as usize;
        t[3] = disp_get_type_info_count as *const () as usize;
        t[4] = disp_get_type_info as *const () as usize;
        t[5] = disp_get_ids_of_names as *const () as usize;
        t[6] = disp_invoke as *const () as usize;
        t[21] = set_get_start_when_avail as *const () as usize;
        t[22] = set_put_start_when_avail as *const () as usize;
        t[29] = set_get_enabled as *const () as usize;
        t[30] = set_put_enabled as *const () as usize;
        t[33] = set_get_priority as *const () as usize;
        t[34] = set_put_priority as *const () as usize;
        t[37] = set_get_hidden as *const () as usize;
        t[38] = set_put_hidden as *const () as usize;
        t
    })
}

// ---------------------------------------------------------------------------
// IPrincipal (21 slots)
// ---------------------------------------------------------------------------

struct PrincipalInner {
    def: Arc<Mutex<TaskDefModel>>,
}

impl Drop for PrincipalInner {
    fn drop(&mut self) {
        LIVE_OBJECTS.fetch_sub(1, Ordering::Relaxed);
    }
}

unsafe extern "win64" fn prin_qi(
    this: *mut ComObj<PrincipalInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IDispatch, IID_IPrincipal])
}

unsafe extern "win64" fn prin_get_id(this: *mut ComObj<PrincipalInner>, out: *mut *mut u16) -> HRESULT {
    let s = ComObj::inner(this).def.lock().unwrap_or_else(|e| e.into_inner()).principal.id.clone();
    write_bstr_out(out, &s)
}

unsafe extern "win64" fn prin_put_id(this: *mut ComObj<PrincipalInner>, v: LPCWSTR) -> HRESULT {
    ComObj::inner(this).def.lock().unwrap_or_else(|e| e.into_inner()).principal.id =
        read_wide_z_opt(v, 1024).unwrap_or_default();
    S_OK
}

unsafe extern "win64" fn prin_get_userid(
    this: *mut ComObj<PrincipalInner>,
    out: *mut *mut u16,
) -> HRESULT {
    let s = ComObj::inner(this).def.lock().unwrap_or_else(|e| e.into_inner()).principal.user_id.clone();
    write_bstr_out(out, &s)
}

unsafe extern "win64" fn prin_put_userid(this: *mut ComObj<PrincipalInner>, v: LPCWSTR) -> HRESULT {
    ComObj::inner(this).def.lock().unwrap_or_else(|e| e.into_inner()).principal.user_id =
        read_wide_z_opt(v, 1024).unwrap_or_default();
    S_OK
}

unsafe extern "win64" fn prin_get_logon_type(
    this: *mut ComObj<PrincipalInner>,
    out: *mut i32,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let v = ComObj::inner(this).def.lock().unwrap_or_else(|e| e.into_inner()).principal.logon_type;
    std::ptr::write_unaligned(out, v);
    S_OK
}

unsafe extern "win64" fn prin_put_logon_type(
    this: *mut ComObj<PrincipalInner>,
    v: i32,
) -> HRESULT {
    ComObj::inner(this).def.lock().unwrap_or_else(|e| e.into_inner()).principal.logon_type = v;
    S_OK
}

unsafe extern "win64" fn prin_get_run_level(
    this: *mut ComObj<PrincipalInner>,
    out: *mut i32,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let v = ComObj::inner(this).def.lock().unwrap_or_else(|e| e.into_inner()).principal.run_level;
    std::ptr::write_unaligned(out, v);
    S_OK
}

unsafe extern "win64" fn prin_put_run_level(
    this: *mut ComObj<PrincipalInner>,
    v: i32,
) -> HRESULT {
    ComObj::inner(this).def.lock().unwrap_or_else(|e| e.into_inner()).principal.run_level = v;
    S_OK
}

fn principal_vtbl() -> *const usize {
    static V: OnceLock<[usize; 21]> = OnceLock::new();
    register_vtable_once(&V, || {
        let mut t = [method_not_impl as *const () as usize; 21];
        t[0] = prin_qi as *const () as usize;
        t[1] = com_add_ref::<PrincipalInner> as *const () as usize;
        t[2] = com_release::<PrincipalInner> as *const () as usize;
        t[3] = disp_get_type_info_count as *const () as usize;
        t[4] = disp_get_type_info as *const () as usize;
        t[5] = disp_get_ids_of_names as *const () as usize;
        t[6] = disp_invoke as *const () as usize;
        t[7] = prin_get_id as *const () as usize;
        t[8] = prin_put_id as *const () as usize;
        t[11] = prin_get_userid as *const () as usize;
        t[12] = prin_put_userid as *const () as usize;
        t[13] = prin_get_logon_type as *const () as usize;
        t[14] = prin_put_logon_type as *const () as usize;
        t[17] = prin_get_run_level as *const () as usize;
        t[18] = prin_put_run_level as *const () as usize;
        t
    })
}

// ---------------------------------------------------------------------------
// IAction / IExecAction (16 slots) & IActionCollection (16 slots)
// ---------------------------------------------------------------------------

struct ExecActionInner {
    def: Arc<Mutex<TaskDefModel>>,
    index: usize,
}

impl Drop for ExecActionInner {
    fn drop(&mut self) {
        LIVE_OBJECTS.fetch_sub(1, Ordering::Relaxed);
    }
}

unsafe extern "win64" fn act_qi(
    this: *mut ComObj<ExecActionInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IDispatch, IID_IAction, IID_IExecAction])
}

unsafe extern "win64" fn act_get_id(
    this: *mut ComObj<ExecActionInner>,
    out: *mut *mut u16,
) -> HRESULT {
    let inner = ComObj::inner(this);
    let s = inner
        .def
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .actions
        .get(inner.index)
        .map(|a| a.id.clone())
        .unwrap_or_default();
    write_bstr_out(out, &s)
}

unsafe extern "win64" fn act_put_id(this: *mut ComObj<ExecActionInner>, v: LPCWSTR) -> HRESULT {
    let inner = ComObj::inner(this);
    if let Some(a) = inner
        .def
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .actions
        .get_mut(inner.index)
    {
        a.id = read_wide_z_opt(v, 1024).unwrap_or_default();
    }
    S_OK
}

unsafe extern "win64" fn act_get_type(
    this: *mut ComObj<ExecActionInner>,
    out: *mut i32,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let inner = ComObj::inner(this);
    let ty = inner
        .def
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .actions
        .get(inner.index)
        .map_or(TASK_ACTION_EXEC, |a| a.action_type);
    std::ptr::write_unaligned(out, ty);
    S_OK
}

unsafe extern "win64" fn act_get_path(
    this: *mut ComObj<ExecActionInner>,
    out: *mut *mut u16,
) -> HRESULT {
    let inner = ComObj::inner(this);
    let s = inner
        .def
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .actions
        .get(inner.index)
        .map(|a| a.path.clone())
        .unwrap_or_default();
    write_bstr_out(out, &s)
}

unsafe extern "win64" fn act_put_path(this: *mut ComObj<ExecActionInner>, v: LPCWSTR) -> HRESULT {
    let inner = ComObj::inner(this);
    if let Some(a) = inner
        .def
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .actions
        .get_mut(inner.index)
    {
        a.path = read_wide_z_opt(v, 4096).unwrap_or_default();
    }
    S_OK
}

unsafe extern "win64" fn act_get_args(
    this: *mut ComObj<ExecActionInner>,
    out: *mut *mut u16,
) -> HRESULT {
    let inner = ComObj::inner(this);
    let s = inner
        .def
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .actions
        .get(inner.index)
        .map(|a| a.arguments.clone())
        .unwrap_or_default();
    write_bstr_out(out, &s)
}

unsafe extern "win64" fn act_put_args(this: *mut ComObj<ExecActionInner>, v: LPCWSTR) -> HRESULT {
    let inner = ComObj::inner(this);
    if let Some(a) = inner
        .def
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .actions
        .get_mut(inner.index)
    {
        a.arguments = read_wide_z_opt(v, 4096).unwrap_or_default();
    }
    S_OK
}

unsafe extern "win64" fn act_get_workdir(
    this: *mut ComObj<ExecActionInner>,
    out: *mut *mut u16,
) -> HRESULT {
    let inner = ComObj::inner(this);
    let s = inner
        .def
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .actions
        .get(inner.index)
        .map(|a| a.working_dir.clone())
        .unwrap_or_default();
    write_bstr_out(out, &s)
}

unsafe extern "win64" fn act_put_workdir(
    this: *mut ComObj<ExecActionInner>,
    v: LPCWSTR,
) -> HRESULT {
    let inner = ComObj::inner(this);
    if let Some(a) = inner
        .def
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .actions
        .get_mut(inner.index)
    {
        a.working_dir = read_wide_z_opt(v, 4096).unwrap_or_default();
    }
    S_OK
}

fn exec_action_vtbl() -> *const usize {
    static V: OnceLock<[usize; 16]> = OnceLock::new();
    register_vtable_once(&V, || {
        [
            act_qi as *const () as usize,
            com_add_ref::<ExecActionInner> as *const () as usize,
            com_release::<ExecActionInner> as *const () as usize,
            disp_get_type_info_count as *const () as usize,
            disp_get_type_info as *const () as usize,
            disp_get_ids_of_names as *const () as usize,
            disp_invoke as *const () as usize,
            act_get_id as *const () as usize,
            act_put_id as *const () as usize,
            act_get_type as *const () as usize,
            act_get_path as *const () as usize,
            act_put_path as *const () as usize,
            act_get_args as *const () as usize,
            act_put_args as *const () as usize,
            act_get_workdir as *const () as usize,
            act_put_workdir as *const () as usize,
        ]
    })
}

struct ActionCollInner {
    def: Arc<Mutex<TaskDefModel>>,
}

impl Drop for ActionCollInner {
    fn drop(&mut self) {
        LIVE_OBJECTS.fetch_sub(1, Ordering::Relaxed);
    }
}

unsafe extern "win64" fn acoll_qi(
    this: *mut ComObj<ActionCollInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IDispatch, IID_IActionCollection])
}

unsafe extern "win64" fn acoll_get_count(
    this: *mut ComObj<ActionCollInner>,
    out: *mut i32,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let n = ComObj::inner(this)
        .def
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .actions
        .len();
    std::ptr::write_unaligned(out, n as i32);
    S_OK
}

unsafe extern "win64" fn acoll_get_item(
    this: *mut ComObj<ActionCollInner>,
    index_1based: i32,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    if index_1based < 1 {
        return E_INVALIDARG;
    }
    let idx = (index_1based - 1) as usize;
    let inner = ComObj::inner(this);
    let len = inner.def.lock().unwrap_or_else(|e| e.into_inner()).actions.len();
    if idx >= len {
        return E_INVALIDARG;
    }
    LIVE_OBJECTS.fetch_add(1, Ordering::Relaxed);
    let act = ComObj::new(
        exec_action_vtbl(),
        ExecActionInner {
            def: Arc::clone(&inner.def),
            index: idx,
        },
    );
    std::ptr::write_unaligned(out, act as *mut c_void);
    S_OK
}

unsafe extern "win64" fn acoll_create(
    this: *mut ComObj<ActionCollInner>,
    action_type: i32,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    if action_type != TASK_ACTION_EXEC {
        return E_INVALIDARG;
    }
    let inner = ComObj::inner(this);
    let idx = {
        let mut d = inner.def.lock().unwrap_or_else(|e| e.into_inner());
        let i = d.actions.len();
        d.actions.push(ActionModel::default());
        i
    };
    LIVE_OBJECTS.fetch_add(1, Ordering::Relaxed);
    let act = ComObj::new(
        exec_action_vtbl(),
        ExecActionInner {
            def: Arc::clone(&inner.def),
            index: idx,
        },
    );
    std::ptr::write_unaligned(out, act as *mut c_void);
    S_OK
}

unsafe extern "win64" fn acoll_remove(
    this: *mut ComObj<ActionCollInner>,
    index: *const u8,
) -> HRESULT {
    let Some(idx) = variant_to_index_1based(index) else {
        return E_INVALIDARG;
    };
    let mut d = ComObj::inner(this).def.lock().unwrap_or_else(|e| e.into_inner());
    if idx >= d.actions.len() {
        return E_INVALIDARG;
    }
    d.actions.remove(idx);
    S_OK
}

unsafe extern "win64" fn acoll_clear(this: *mut ComObj<ActionCollInner>) -> HRESULT {
    ComObj::inner(this)
        .def
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .actions
        .clear();
    S_OK
}

unsafe extern "win64" fn acoll_get_context(
    this: *mut ComObj<ActionCollInner>,
    out: *mut *mut u16,
) -> HRESULT {
    let s = ComObj::inner(this)
        .def
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .actions_context
        .clone();
    write_bstr_out(out, &s)
}

unsafe extern "win64" fn acoll_put_context(
    this: *mut ComObj<ActionCollInner>,
    val: LPCWSTR,
) -> HRESULT {
    ComObj::inner(this)
        .def
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .actions_context = read_wide_z_opt(val, 1024).unwrap_or_default();
    S_OK
}

fn action_coll_vtbl() -> *const usize {
    static V: OnceLock<[usize; 17]> = OnceLock::new();
    register_vtable_once(&V, || {
        let mut t = [method_not_impl as *const () as usize; 17];
        t[0] = acoll_qi as *const () as usize;
        t[1] = com_add_ref::<ActionCollInner> as *const () as usize;
        t[2] = com_release::<ActionCollInner> as *const () as usize;
        t[3] = disp_get_type_info_count as *const () as usize;
        t[4] = disp_get_type_info as *const () as usize;
        t[5] = disp_get_ids_of_names as *const () as usize;
        t[6] = disp_invoke as *const () as usize;
        t[7] = acoll_get_count as *const () as usize;
        t[8] = acoll_get_item as *const () as usize;
        t[12] = acoll_create as *const () as usize;
        t[13] = acoll_remove as *const () as usize;
        t[14] = acoll_clear as *const () as usize;
        t[15] = acoll_get_context as *const () as usize;
        t[16] = acoll_put_context as *const () as usize;
        t
    })
}

// ---------------------------------------------------------------------------
// ITrigger (24 slots) & ITriggerCollection (14 slots)
// ---------------------------------------------------------------------------

struct TriggerInner {
    def: Arc<Mutex<TaskDefModel>>,
    index: usize,
    trigger_type: i32,
}

impl Drop for TriggerInner {
    fn drop(&mut self) {
        LIVE_OBJECTS.fetch_sub(1, Ordering::Relaxed);
    }
}

unsafe extern "win64" fn trig_qi(
    this: *mut ComObj<TriggerInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(
        this,
        riid,
        ppv,
        &[
            IID_IDispatch,
            IID_ITrigger,
            IID_ITimeTrigger,
            IID_IDailyTrigger,
            IID_IBootTrigger,
            IID_ILogonTrigger,
            IID_IRegistrationTrigger,
            IID_IIdleTrigger,
        ],
    )
}

unsafe extern "win64" fn trig_get_type(this: *mut ComObj<TriggerInner>, out: *mut i32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, ComObj::inner(this).trigger_type);
    S_OK
}

unsafe extern "win64" fn trig_get_id(
    this: *mut ComObj<TriggerInner>,
    out: *mut *mut u16,
) -> HRESULT {
    let inner = ComObj::inner(this);
    let s = inner
        .def
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .triggers
        .get(inner.index)
        .map(|t| t.id.clone())
        .unwrap_or_default();
    write_bstr_out(out, &s)
}

unsafe extern "win64" fn trig_put_id(this: *mut ComObj<TriggerInner>, v: LPCWSTR) -> HRESULT {
    let inner = ComObj::inner(this);
    if let Some(t) = inner
        .def
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .triggers
        .get_mut(inner.index)
    {
        t.id = read_wide_z_opt(v, 1024).unwrap_or_default();
    }
    S_OK
}

unsafe extern "win64" fn trig_get_start(
    this: *mut ComObj<TriggerInner>,
    out: *mut *mut u16,
) -> HRESULT {
    let inner = ComObj::inner(this);
    let s = inner
        .def
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .triggers
        .get(inner.index)
        .map(|t| t.start_boundary.clone())
        .unwrap_or_default();
    write_bstr_out(out, &s)
}

unsafe extern "win64" fn trig_put_start(this: *mut ComObj<TriggerInner>, v: LPCWSTR) -> HRESULT {
    let inner = ComObj::inner(this);
    if let Some(t) = inner
        .def
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .triggers
        .get_mut(inner.index)
    {
        t.start_boundary = read_wide_z_opt(v, 1024).unwrap_or_default();
    }
    S_OK
}

unsafe extern "win64" fn trig_get_end(
    this: *mut ComObj<TriggerInner>,
    out: *mut *mut u16,
) -> HRESULT {
    let inner = ComObj::inner(this);
    let s = inner
        .def
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .triggers
        .get(inner.index)
        .map(|t| t.end_boundary.clone())
        .unwrap_or_default();
    write_bstr_out(out, &s)
}

unsafe extern "win64" fn trig_put_end(this: *mut ComObj<TriggerInner>, v: LPCWSTR) -> HRESULT {
    let inner = ComObj::inner(this);
    if let Some(t) = inner
        .def
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .triggers
        .get_mut(inner.index)
    {
        t.end_boundary = read_wide_z_opt(v, 1024).unwrap_or_default();
    }
    S_OK
}

unsafe extern "win64" fn trig_get_enabled(
    this: *mut ComObj<TriggerInner>,
    out: *mut i16,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let inner = ComObj::inner(this);
    let en = inner
        .def
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .triggers
        .get(inner.index)
        .is_some_and(|t| t.enabled);
    std::ptr::write_unaligned(out, if en { VARIANT_TRUE } else { VARIANT_FALSE });
    S_OK
}

unsafe extern "win64" fn trig_put_enabled(this: *mut ComObj<TriggerInner>, v: i16) -> HRESULT {
    let inner = ComObj::inner(this);
    if let Some(t) = inner
        .def
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .triggers
        .get_mut(inner.index)
    {
        t.enabled = v != 0;
    }
    S_OK
}

fn trigger_vtbl() -> *const usize {
    static V: OnceLock<[usize; 24]> = OnceLock::new();
    register_vtable_once(&V, || {
        let mut t = [method_not_impl as *const () as usize; 24];
        t[0] = trig_qi as *const () as usize;
        t[1] = com_add_ref::<TriggerInner> as *const () as usize;
        t[2] = com_release::<TriggerInner> as *const () as usize;
        t[3] = disp_get_type_info_count as *const () as usize;
        t[4] = disp_get_type_info as *const () as usize;
        t[5] = disp_get_ids_of_names as *const () as usize;
        t[6] = disp_invoke as *const () as usize;
        t[7] = trig_get_type as *const () as usize;
        t[8] = trig_get_id as *const () as usize;
        t[9] = trig_put_id as *const () as usize;
        t[14] = trig_get_start as *const () as usize;
        t[15] = trig_put_start as *const () as usize;
        t[16] = trig_get_end as *const () as usize;
        t[17] = trig_put_end as *const () as usize;
        t[18] = trig_get_enabled as *const () as usize;
        t[19] = trig_put_enabled as *const () as usize;
        t
    })
}

struct TriggerCollInner {
    def: Arc<Mutex<TaskDefModel>>,
}

impl Drop for TriggerCollInner {
    fn drop(&mut self) {
        LIVE_OBJECTS.fetch_sub(1, Ordering::Relaxed);
    }
}

unsafe extern "win64" fn tcoll_qi(
    this: *mut ComObj<TriggerCollInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IDispatch, IID_ITriggerCollection])
}

unsafe extern "win64" fn tcoll_get_count(
    this: *mut ComObj<TriggerCollInner>,
    out: *mut i32,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let n = ComObj::inner(this)
        .def
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .triggers
        .len();
    std::ptr::write_unaligned(out, n as i32);
    S_OK
}

unsafe extern "win64" fn tcoll_get_item(
    this: *mut ComObj<TriggerCollInner>,
    index_1based: i32,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    if index_1based < 1 {
        return E_INVALIDARG;
    }
    let idx = (index_1based - 1) as usize;
    let inner = ComObj::inner(this);
    let ty = {
        let d = inner.def.lock().unwrap_or_else(|e| e.into_inner());
        let Some(t) = d.triggers.get(idx) else {
            return E_INVALIDARG;
        };
        t.trigger_type
    };
    LIVE_OBJECTS.fetch_add(1, Ordering::Relaxed);
    let obj = ComObj::new(
        trigger_vtbl(),
        TriggerInner {
            def: Arc::clone(&inner.def),
            index: idx,
            trigger_type: ty,
        },
    );
    std::ptr::write_unaligned(out, obj as *mut c_void);
    S_OK
}

unsafe extern "win64" fn tcoll_create(
    this: *mut ComObj<TriggerCollInner>,
    trigger_type: i32,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    let inner = ComObj::inner(this);
    let idx = {
        let mut d = inner.def.lock().unwrap_or_else(|e| e.into_inner());
        let i = d.triggers.len();
        d.triggers.push(TriggerModel::new(trigger_type));
        i
    };
    LIVE_OBJECTS.fetch_add(1, Ordering::Relaxed);
    let obj = ComObj::new(
        trigger_vtbl(),
        TriggerInner {
            def: Arc::clone(&inner.def),
            index: idx,
            trigger_type,
        },
    );
    std::ptr::write_unaligned(out, obj as *mut c_void);
    S_OK
}

unsafe extern "win64" fn tcoll_remove(
    this: *mut ComObj<TriggerCollInner>,
    index: *const u8,
) -> HRESULT {
    let Some(idx) = variant_to_index_1based(index) else {
        return E_INVALIDARG;
    };
    let mut d = ComObj::inner(this).def.lock().unwrap_or_else(|e| e.into_inner());
    if idx >= d.triggers.len() {
        return E_INVALIDARG;
    }
    d.triggers.remove(idx);
    S_OK
}

unsafe extern "win64" fn tcoll_clear(this: *mut ComObj<TriggerCollInner>) -> HRESULT {
    ComObj::inner(this)
        .def
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .triggers
        .clear();
    S_OK
}

fn trigger_coll_vtbl() -> *const usize {
    static V: OnceLock<[usize; 14]> = OnceLock::new();
    register_vtable_once(&V, || {
        let mut t = [method_not_impl as *const () as usize; 14];
        t[0] = tcoll_qi as *const () as usize;
        t[1] = com_add_ref::<TriggerCollInner> as *const () as usize;
        t[2] = com_release::<TriggerCollInner> as *const () as usize;
        t[3] = disp_get_type_info_count as *const () as usize;
        t[4] = disp_get_type_info as *const () as usize;
        t[5] = disp_get_ids_of_names as *const () as usize;
        t[6] = disp_invoke as *const () as usize;
        t[7] = tcoll_get_count as *const () as usize;
        t[8] = tcoll_get_item as *const () as usize;
        t[10] = tcoll_create as *const () as usize;
        t[11] = tcoll_remove as *const () as usize;
        t[12] = tcoll_clear as *const () as usize;
        t
    })
}

// ---------------------------------------------------------------------------
// ITaskDefinition (21 slots)
// ---------------------------------------------------------------------------

struct TaskDefInner {
    def: Arc<Mutex<TaskDefModel>>,
}

impl Drop for TaskDefInner {
    fn drop(&mut self) {
        LIVE_OBJECTS.fetch_sub(1, Ordering::Relaxed);
    }
}

unsafe extern "win64" fn tdef_qi(
    this: *mut ComObj<TaskDefInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IDispatch, IID_ITaskDefinition])
}

unsafe extern "win64" fn tdef_get_reg_info(
    this: *mut ComObj<TaskDefInner>,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    LIVE_OBJECTS.fetch_add(1, Ordering::Relaxed);
    let obj = ComObj::new(
        reg_info_vtbl(),
        RegInfoInner {
            def: Arc::clone(&ComObj::inner(this).def),
        },
    );
    std::ptr::write_unaligned(out, obj as *mut c_void);
    S_OK
}

unsafe extern "win64" fn tdef_get_triggers(
    this: *mut ComObj<TaskDefInner>,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    LIVE_OBJECTS.fetch_add(1, Ordering::Relaxed);
    let obj = ComObj::new(
        trigger_coll_vtbl(),
        TriggerCollInner {
            def: Arc::clone(&ComObj::inner(this).def),
        },
    );
    std::ptr::write_unaligned(out, obj as *mut c_void);
    S_OK
}

unsafe extern "win64" fn tdef_get_settings(
    this: *mut ComObj<TaskDefInner>,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    LIVE_OBJECTS.fetch_add(1, Ordering::Relaxed);
    let obj = ComObj::new(
        settings_vtbl(),
        SettingsInner {
            def: Arc::clone(&ComObj::inner(this).def),
        },
    );
    std::ptr::write_unaligned(out, obj as *mut c_void);
    S_OK
}

unsafe extern "win64" fn tdef_get_data(
    this: *mut ComObj<TaskDefInner>,
    out: *mut *mut u16,
) -> HRESULT {
    let s = ComObj::inner(this).def.lock().unwrap_or_else(|e| e.into_inner()).data.clone();
    write_bstr_out(out, &s)
}

unsafe extern "win64" fn tdef_put_data(this: *mut ComObj<TaskDefInner>, v: LPCWSTR) -> HRESULT {
    ComObj::inner(this).def.lock().unwrap_or_else(|e| e.into_inner()).data =
        read_wide_z_opt(v, 4096).unwrap_or_default();
    S_OK
}

unsafe extern "win64" fn tdef_get_principal(
    this: *mut ComObj<TaskDefInner>,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    LIVE_OBJECTS.fetch_add(1, Ordering::Relaxed);
    let obj = ComObj::new(
        principal_vtbl(),
        PrincipalInner {
            def: Arc::clone(&ComObj::inner(this).def),
        },
    );
    std::ptr::write_unaligned(out, obj as *mut c_void);
    S_OK
}

unsafe extern "win64" fn tdef_get_actions(
    this: *mut ComObj<TaskDefInner>,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    LIVE_OBJECTS.fetch_add(1, Ordering::Relaxed);
    let obj = ComObj::new(
        action_coll_vtbl(),
        ActionCollInner {
            def: Arc::clone(&ComObj::inner(this).def),
        },
    );
    std::ptr::write_unaligned(out, obj as *mut c_void);
    S_OK
}

unsafe extern "win64" fn tdef_get_xml_text(
    this: *mut ComObj<TaskDefInner>,
    out: *mut *mut u16,
) -> HRESULT {
    let xml = ComObj::inner(this).def.lock().unwrap_or_else(|e| e.into_inner()).to_xml();
    write_bstr_out(out, &xml)
}

unsafe extern "win64" fn tdef_put_xml_text(
    this: *mut ComObj<TaskDefInner>,
    xml: LPCWSTR,
) -> HRESULT {
    let Some(s) = read_wide_z_opt(xml, 65536) else {
        return E_INVALIDARG;
    };
    ComObj::inner(this).def.lock().unwrap_or_else(|e| e.into_inner()).raw_xml = Some(s);
    S_OK
}

fn task_def_vtbl() -> *const usize {
    static V: OnceLock<[usize; 21]> = OnceLock::new();
    register_vtable_once(&V, || {
        let mut t = [method_not_impl as *const () as usize; 21];
        t[0] = tdef_qi as *const () as usize;
        t[1] = com_add_ref::<TaskDefInner> as *const () as usize;
        t[2] = com_release::<TaskDefInner> as *const () as usize;
        t[3] = disp_get_type_info_count as *const () as usize;
        t[4] = disp_get_type_info as *const () as usize;
        t[5] = disp_get_ids_of_names as *const () as usize;
        t[6] = disp_invoke as *const () as usize;
        t[7] = tdef_get_reg_info as *const () as usize;
        t[9] = tdef_get_triggers as *const () as usize;
        t[11] = tdef_get_settings as *const () as usize;
        t[13] = tdef_get_data as *const () as usize;
        t[14] = tdef_put_data as *const () as usize;
        t[15] = tdef_get_principal as *const () as usize;
        t[17] = tdef_get_actions as *const () as usize;
        t[19] = tdef_get_xml_text as *const () as usize;
        t[20] = tdef_put_xml_text as *const () as usize;
        t
    })
}

fn new_task_def_obj(model: TaskDefModel) -> *mut c_void {
    LIVE_OBJECTS.fetch_add(1, Ordering::Relaxed);
    ComObj::new(
        task_def_vtbl(),
        TaskDefInner {
            def: Arc::new(Mutex::new(model)),
        },
    ) as *mut c_void
}

// ---------------------------------------------------------------------------
// IRegisteredTask (25 slots) & IRegisteredTaskCollection (10 slots)
// ---------------------------------------------------------------------------

struct RegTaskInner {
    path: String,
}

impl Drop for RegTaskInner {
    fn drop(&mut self) {
        LIVE_OBJECTS.fetch_sub(1, Ordering::Relaxed);
    }
}

unsafe extern "win64" fn rtask_qi(
    this: *mut ComObj<RegTaskInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IDispatch, IID_IRegisteredTask])
}

unsafe extern "win64" fn rtask_get_name(
    this: *mut ComObj<RegTaskInner>,
    out: *mut *mut u16,
) -> HRESULT {
    let (_, name) = split_parent_and_name(&ComObj::inner(this).path);
    write_bstr_out(out, name)
}

unsafe extern "win64" fn rtask_get_path(
    this: *mut ComObj<RegTaskInner>,
    out: *mut *mut u16,
) -> HRESULT {
    write_bstr_out(out, &ComObj::inner(this).path)
}

unsafe extern "win64" fn rtask_get_state(this: *mut ComObj<RegTaskInner>, out: *mut i32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let store = global_store().lock().unwrap_or_else(|e| e.into_inner());
    let st = match store.tasks.get(&ComObj::inner(this).path) {
        Some(t) if t.enabled => TASK_STATE_READY,
        Some(_) => TASK_STATE_DISABLED,
        None => TASK_STATE_UNKNOWN,
    };
    std::ptr::write_unaligned(out, st);
    S_OK
}

unsafe extern "win64" fn rtask_get_enabled(
    this: *mut ComObj<RegTaskInner>,
    out: *mut i16,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let store = global_store().lock().unwrap_or_else(|e| e.into_inner());
    let en = store
        .tasks
        .get(&ComObj::inner(this).path)
        .is_some_and(|t| t.enabled);
    std::ptr::write_unaligned(out, if en { VARIANT_TRUE } else { VARIANT_FALSE });
    S_OK
}

unsafe extern "win64" fn rtask_put_enabled(this: *mut ComObj<RegTaskInner>, v: i16) -> HRESULT {
    let mut store = global_store().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(t) = store.tasks.get_mut(&ComObj::inner(this).path) {
        t.enabled = v != 0;
        t.def.settings.enabled = v != 0;
        S_OK
    } else {
        HRESULT_FILE_NOT_FOUND
    }
}

unsafe extern "win64" fn rtask_get_last_result(
    this: *mut ComObj<RegTaskInner>,
    out: *mut i32,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let store = global_store().lock().unwrap_or_else(|e| e.into_inner());
    let res = store
        .tasks
        .get(&ComObj::inner(this).path)
        .map_or(0, |t| t.last_result);
    std::ptr::write_unaligned(out, res);
    S_OK
}

unsafe extern "win64" fn rtask_get_missed_runs(
    _this: *mut ComObj<RegTaskInner>,
    out: *mut i32,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, 0);
    S_OK
}

unsafe extern "win64" fn rtask_get_definition(
    this: *mut ComObj<RegTaskInner>,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    let model = {
        let store = global_store().lock().unwrap_or_else(|e| e.into_inner());
        let Some(t) = store.tasks.get(&ComObj::inner(this).path) else {
            return HRESULT_FILE_NOT_FOUND;
        };
        t.def.clone()
    };
    std::ptr::write_unaligned(out, new_task_def_obj(model));
    S_OK
}

unsafe extern "win64" fn rtask_get_xml(
    this: *mut ComObj<RegTaskInner>,
    out: *mut *mut u16,
) -> HRESULT {
    let xml = {
        let store = global_store().lock().unwrap_or_else(|e| e.into_inner());
        let Some(t) = store.tasks.get(&ComObj::inner(this).path) else {
            return HRESULT_FILE_NOT_FOUND;
        };
        t.def.to_xml()
    };
    write_bstr_out(out, &xml)
}

unsafe extern "win64" fn rtask_get_sddl(
    this: *mut ComObj<RegTaskInner>,
    _sec_info: i32,
    out: *mut *mut u16,
) -> HRESULT {
    let s = {
        let store = global_store().lock().unwrap_or_else(|e| e.into_inner());
        store
            .tasks
            .get(&ComObj::inner(this).path)
            .map(|t| t.sddl.clone())
            .unwrap_or_default()
    };
    write_bstr_out(out, &s)
}

unsafe extern "win64" fn rtask_set_sddl(
    this: *mut ComObj<RegTaskInner>,
    sddl: LPCWSTR,
    _flags: i32,
) -> HRESULT {
    let s = read_wide_z_opt(sddl, 4096).unwrap_or_default();
    let mut store = global_store().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(t) = store.tasks.get_mut(&ComObj::inner(this).path) {
        t.sddl = s;
        S_OK
    } else {
        HRESULT_FILE_NOT_FOUND
    }
}

unsafe extern "win64" fn rtask_stop(_this: *mut ComObj<RegTaskInner>, _flags: i32) -> HRESULT {
    S_OK
}

fn reg_task_vtbl() -> *const usize {
    static V: OnceLock<[usize; 25]> = OnceLock::new();
    register_vtable_once(&V, || {
        let mut t = [method_not_impl as *const () as usize; 25];
        t[0] = rtask_qi as *const () as usize;
        t[1] = com_add_ref::<RegTaskInner> as *const () as usize;
        t[2] = com_release::<RegTaskInner> as *const () as usize;
        t[3] = disp_get_type_info_count as *const () as usize;
        t[4] = disp_get_type_info as *const () as usize;
        t[5] = disp_get_ids_of_names as *const () as usize;
        t[6] = disp_invoke as *const () as usize;
        t[7] = rtask_get_name as *const () as usize;
        t[8] = rtask_get_path as *const () as usize;
        t[9] = rtask_get_state as *const () as usize;
        t[10] = rtask_get_enabled as *const () as usize;
        t[11] = rtask_put_enabled as *const () as usize;
        t[16] = rtask_get_last_result as *const () as usize;
        t[17] = rtask_get_missed_runs as *const () as usize;
        t[19] = rtask_get_definition as *const () as usize;
        t[20] = rtask_get_xml as *const () as usize;
        t[21] = rtask_get_sddl as *const () as usize;
        t[22] = rtask_set_sddl as *const () as usize;
        t[23] = rtask_stop as *const () as usize;
        t
    })
}

fn new_reg_task_obj(path: String) -> *mut c_void {
    LIVE_OBJECTS.fetch_add(1, Ordering::Relaxed);
    ComObj::new(reg_task_vtbl(), RegTaskInner { path }) as *mut c_void
}

struct RegTaskCollInner {
    paths: Vec<String>,
}

impl Drop for RegTaskCollInner {
    fn drop(&mut self) {
        LIVE_OBJECTS.fetch_sub(1, Ordering::Relaxed);
    }
}

unsafe extern "win64" fn rtcoll_qi(
    this: *mut ComObj<RegTaskCollInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IDispatch, IID_IRegisteredTaskCollection])
}

unsafe extern "win64" fn rtcoll_get_count(
    this: *mut ComObj<RegTaskCollInner>,
    out: *mut i32,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, ComObj::inner(this).paths.len() as i32);
    S_OK
}

unsafe extern "win64" fn rtcoll_get_item(
    this: *mut ComObj<RegTaskCollInner>,
    index: *const u8,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    let paths = &ComObj::inner(this).paths;
    let found = if let Some(idx) = variant_to_index_1based(index) {
        paths.get(idx).cloned()
    } else if let Some(name) = variant_to_opt_string(index) {
        paths
            .iter()
            .find(|p| split_parent_and_name(p).1.eq_ignore_ascii_case(&name))
            .cloned()
    } else {
        None
    };
    let Some(path) = found else {
        return DISP_E_BADINDEX;
    };
    std::ptr::write_unaligned(out, new_reg_task_obj(path));
    S_OK
}

unsafe extern "win64" fn rtcoll_new_enum(
    this: *mut ComObj<RegTaskCollInner>,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let items: Vec<*mut c_void> = ComObj::inner(this)
        .paths
        .iter()
        .map(|p| new_reg_task_obj(p.clone()))
        .collect();
    LIVE_OBJECTS.fetch_add(1, Ordering::Relaxed);
    let obj = ComObj::new(
        enum_var_vtbl(),
        ComDispatchEnum {
            items,
            pos: Mutex::new(0),
        },
    );
    std::ptr::write_unaligned(out, obj as *mut c_void);
    S_OK
}

fn reg_task_coll_vtbl() -> *const usize {
    static V: OnceLock<[usize; 10]> = OnceLock::new();
    register_vtable_once(&V, || {
        [
            rtcoll_qi as *const () as usize,
            com_add_ref::<RegTaskCollInner> as *const () as usize,
            com_release::<RegTaskCollInner> as *const () as usize,
            disp_get_type_info_count as *const () as usize,
            disp_get_type_info as *const () as usize,
            disp_get_ids_of_names as *const () as usize,
            disp_invoke as *const () as usize,
            rtcoll_get_count as *const () as usize,
            rtcoll_get_item as *const () as usize,
            rtcoll_new_enum as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// ITaskFolder (20 slots) & ITaskFolderCollection (10 slots)
// ---------------------------------------------------------------------------

struct FolderInner {
    path: String,
}

impl Drop for FolderInner {
    fn drop(&mut self) {
        LIVE_OBJECTS.fetch_sub(1, Ordering::Relaxed);
    }
}

fn new_folder_obj(path: String) -> *mut c_void {
    LIVE_OBJECTS.fetch_add(1, Ordering::Relaxed);
    ComObj::new(folder_vtbl(), FolderInner { path }) as *mut c_void
}

unsafe extern "win64" fn fld_qi(
    this: *mut ComObj<FolderInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IDispatch, IID_ITaskFolder])
}

unsafe extern "win64" fn fld_get_name(
    this: *mut ComObj<FolderInner>,
    out: *mut *mut u16,
) -> HRESULT {
    let (_, name) = split_parent_and_name(&ComObj::inner(this).path);
    write_bstr_out(out, name)
}

unsafe extern "win64" fn fld_get_path(
    this: *mut ComObj<FolderInner>,
    out: *mut *mut u16,
) -> HRESULT {
    write_bstr_out(out, &ComObj::inner(this).path)
}

unsafe extern "win64" fn fld_get_folder(
    this: *mut ComObj<FolderInner>,
    subpath: LPCWSTR,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    let Some(rel) = read_wide_z_opt(subpath, 2048) else {
        return E_INVALIDARG;
    };
    let full = normalize_task_path(&ComObj::inner(this).path, &rel);
    let exists = global_store()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .folders
        .contains_key(&full);
    if !exists {
        return HRESULT_PATH_NOT_FOUND;
    }
    std::ptr::write_unaligned(out, new_folder_obj(full));
    S_OK
}

unsafe extern "win64" fn fld_get_folders(
    this: *mut ComObj<FolderInner>,
    _flags: i32,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let parent = &ComObj::inner(this).path;
    let children: Vec<String> = {
        let store = global_store().lock().unwrap_or_else(|e| e.into_inner());
        store
            .folders
            .keys()
            .filter(|k| k.as_str() != "\\" && split_parent_and_name(k).0 == parent)
            .cloned()
            .collect()
    };
    LIVE_OBJECTS.fetch_add(1, Ordering::Relaxed);
    let obj = ComObj::new(folder_coll_vtbl(), FolderCollInner { paths: children });
    std::ptr::write_unaligned(out, obj as *mut c_void);
    S_OK
}

unsafe extern "win64" fn fld_create_folder(
    this: *mut ComObj<FolderInner>,
    subpath: LPCWSTR,
    sddl_var: *const u8,
    out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out);
    let Some(rel) = read_wide_z_opt(subpath, 2048) else {
        return E_INVALIDARG;
    };
    let full = normalize_task_path(&ComObj::inner(this).path, &rel);
    let sddl = variant_to_opt_string(sddl_var).unwrap_or_default();
    {
        let mut store = global_store().lock().unwrap_or_else(|e| e.into_inner());
        if store.folders.contains_key(&full) {
            return HRESULT_ALREADY_EXISTS;
        }
        // Ensure intermediate parents exist.
        let mut cur = String::new();
        for seg in full.split('\\').filter(|s| !s.is_empty()) {
            cur.push('\\');
            cur.push_str(seg);
            store.folders.entry(cur.clone()).or_default();
        }
        store.folders.insert(full.clone(), sddl);
    }
    if !out.is_null() {
        std::ptr::write_unaligned(out, new_folder_obj(full));
    }
    S_OK
}

unsafe extern "win64" fn fld_delete_folder(
    this: *mut ComObj<FolderInner>,
    subpath: LPCWSTR,
    _flags: i32,
) -> HRESULT {
    let Some(rel) = read_wide_z_opt(subpath, 2048) else {
        return E_INVALIDARG;
    };
    let full = normalize_task_path(&ComObj::inner(this).path, &rel);
    if full == "\\" {
        return E_INVALIDARG;
    }
    let mut store = global_store().lock().unwrap_or_else(|e| e.into_inner());
    if store.folders.remove(&full).is_some() {
        S_OK
    } else {
        HRESULT_FILE_NOT_FOUND
    }
}

unsafe extern "win64" fn fld_get_task(
    this: *mut ComObj<FolderInner>,
    name: LPCWSTR,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    let Some(rel) = read_wide_z_opt(name, 2048) else {
        return E_INVALIDARG;
    };
    let full = normalize_task_path(&ComObj::inner(this).path, &rel);
    let exists = global_store()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .tasks
        .contains_key(&full);
    if !exists {
        return HRESULT_FILE_NOT_FOUND;
    }
    std::ptr::write_unaligned(out, new_reg_task_obj(full));
    S_OK
}

unsafe extern "win64" fn fld_get_tasks(
    this: *mut ComObj<FolderInner>,
    flags: i32,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let parent = &ComObj::inner(this).path;
    let include_hidden = (flags & 1) != 0;
    let tasks: Vec<String> = {
        let store = global_store().lock().unwrap_or_else(|e| e.into_inner());
        store
            .tasks
            .iter()
            .filter(|(k, v)| {
                split_parent_and_name(k).0 == parent && (include_hidden || !v.def.settings.hidden)
            })
            .map(|(k, _)| k.clone())
            .collect()
    };
    LIVE_OBJECTS.fetch_add(1, Ordering::Relaxed);
    let obj = ComObj::new(reg_task_coll_vtbl(), RegTaskCollInner { paths: tasks });
    std::ptr::write_unaligned(out, obj as *mut c_void);
    S_OK
}

unsafe extern "win64" fn fld_delete_task(
    this: *mut ComObj<FolderInner>,
    name: LPCWSTR,
    _flags: i32,
) -> HRESULT {
    let Some(rel) = read_wide_z_opt(name, 2048) else {
        return E_INVALIDARG;
    };
    let full = normalize_task_path(&ComObj::inner(this).path, &rel);
    let mut store = global_store().lock().unwrap_or_else(|e| e.into_inner());
    if store.tasks.remove(&full).is_some() {
        S_OK
    } else {
        HRESULT_FILE_NOT_FOUND
    }
}

unsafe fn register_task_common(
    base_folder: &str,
    path: LPCWSTR,
    model: TaskDefModel,
    flags: i32,
    sddl_var: *const u8,
    out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out);
    let rel = read_wide_z_opt(path, 2048).unwrap_or_else(|| {
        format!("Task_{}", LIVE_OBJECTS.load(Ordering::Relaxed))
    });
    let full = normalize_task_path(base_folder, &rel);
    let (parent, _tname) = split_parent_and_name(&full);
    let sddl = variant_to_opt_string(sddl_var).unwrap_or_default();
    let enabled = (flags & TASK_DISABLE) == 0 && model.settings.enabled;

    {
        let mut store = global_store().lock().unwrap_or_else(|e| e.into_inner());
        if !store.folders.contains_key(parent) {
            return HRESULT_PATH_NOT_FOUND;
        }
        let exists = store.tasks.contains_key(&full);
        if (flags & TASK_CREATE_OR_UPDATE) == TASK_CREATE && exists {
            return HRESULT_ALREADY_EXISTS;
        }
        if (flags & TASK_CREATE_OR_UPDATE) == TASK_UPDATE && !exists {
            return HRESULT_FILE_NOT_FOUND;
        }
        let mut m = model;
        m.reg_info.uri = full.clone();
        store.tasks.insert(
            full.clone(),
            RegisteredTaskEntry {
                enabled,
                last_result: 0,
                sddl,
                def: m,
            },
        );
    }

    if !out.is_null() {
        std::ptr::write_unaligned(out, new_reg_task_obj(full));
    }
    S_OK
}

unsafe extern "win64" fn fld_register_task(
    this: *mut ComObj<FolderInner>,
    path: LPCWSTR,
    xml_text: LPCWSTR,
    flags: i32,
    _user_id: *const u8,
    _password: *const u8,
    _logon_type: i32,
    sddl: *const u8,
    out: *mut *mut c_void,
) -> HRESULT {
    let Some(xml) = read_wide_z_opt(xml_text, 65536) else {
        return E_INVALIDARG;
    };
    let mut model = TaskDefModel::default();
    model.raw_xml = Some(xml);
    register_task_common(&ComObj::inner(this).path, path, model, flags, sddl, out)
}

unsafe extern "win64" fn fld_register_task_definition(
    this: *mut ComObj<FolderInner>,
    path: LPCWSTR,
    p_def: *mut c_void,
    flags: i32,
    _user_id: *const u8,
    _password: *const u8,
    _logon_type: i32,
    sddl: *const u8,
    out: *mut *mut c_void,
) -> HRESULT {
    if p_def.is_null() {
        return E_INVALIDARG;
    }
    let Some(def_obj) = com_from_iface::<TaskDefInner>(p_def, task_def_vtbl()) else {
        return E_INVALIDARG;
    };
    let model = def_obj
        .inner
        .def
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    register_task_common(&ComObj::inner(this).path, path, model, flags, sddl, out)
}

unsafe extern "win64" fn fld_get_sddl(
    this: *mut ComObj<FolderInner>,
    _sec_info: i32,
    out: *mut *mut u16,
) -> HRESULT {
    let s = global_store()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .folders
        .get(&ComObj::inner(this).path)
        .cloned()
        .unwrap_or_default();
    write_bstr_out(out, &s)
}

unsafe extern "win64" fn fld_set_sddl(
    this: *mut ComObj<FolderInner>,
    sddl: LPCWSTR,
    _flags: i32,
) -> HRESULT {
    let s = read_wide_z_opt(sddl, 4096).unwrap_or_default();
    let mut store = global_store().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(slot) = store.folders.get_mut(&ComObj::inner(this).path) {
        *slot = s;
        S_OK
    } else {
        HRESULT_PATH_NOT_FOUND
    }
}

fn folder_vtbl() -> *const usize {
    static V: OnceLock<[usize; 20]> = OnceLock::new();
    register_vtable_once(&V, || {
        [
            fld_qi as *const () as usize,
            com_add_ref::<FolderInner> as *const () as usize,
            com_release::<FolderInner> as *const () as usize,
            disp_get_type_info_count as *const () as usize,
            disp_get_type_info as *const () as usize,
            disp_get_ids_of_names as *const () as usize,
            disp_invoke as *const () as usize,
            fld_get_name as *const () as usize,
            fld_get_path as *const () as usize,
            fld_get_folder as *const () as usize,
            fld_get_folders as *const () as usize,
            fld_create_folder as *const () as usize,
            fld_delete_folder as *const () as usize,
            fld_get_task as *const () as usize,
            fld_get_tasks as *const () as usize,
            fld_delete_task as *const () as usize,
            fld_register_task as *const () as usize,
            fld_register_task_definition as *const () as usize,
            fld_get_sddl as *const () as usize,
            fld_set_sddl as *const () as usize,
        ]
    })
}

struct FolderCollInner {
    paths: Vec<String>,
}

impl Drop for FolderCollInner {
    fn drop(&mut self) {
        LIVE_OBJECTS.fetch_sub(1, Ordering::Relaxed);
    }
}

unsafe extern "win64" fn fcoll_qi(
    this: *mut ComObj<FolderCollInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IDispatch, IID_ITaskFolderCollection])
}

unsafe extern "win64" fn fcoll_get_count(
    this: *mut ComObj<FolderCollInner>,
    out: *mut i32,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, ComObj::inner(this).paths.len() as i32);
    S_OK
}

unsafe extern "win64" fn fcoll_get_item(
    this: *mut ComObj<FolderCollInner>,
    index: *const u8,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    let paths = &ComObj::inner(this).paths;
    let found = if let Some(idx) = variant_to_index_1based(index) {
        paths.get(idx).cloned()
    } else if let Some(name) = variant_to_opt_string(index) {
        paths
            .iter()
            .find(|p| split_parent_and_name(p).1.eq_ignore_ascii_case(&name))
            .cloned()
    } else {
        None
    };
    let Some(path) = found else {
        return DISP_E_BADINDEX;
    };
    std::ptr::write_unaligned(out, new_folder_obj(path));
    S_OK
}

unsafe extern "win64" fn fcoll_new_enum(
    this: *mut ComObj<FolderCollInner>,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let items: Vec<*mut c_void> = ComObj::inner(this)
        .paths
        .iter()
        .map(|p| new_folder_obj(p.clone()))
        .collect();
    LIVE_OBJECTS.fetch_add(1, Ordering::Relaxed);
    let obj = ComObj::new(
        enum_var_vtbl(),
        ComDispatchEnum {
            items,
            pos: Mutex::new(0),
        },
    );
    std::ptr::write_unaligned(out, obj as *mut c_void);
    S_OK
}

fn folder_coll_vtbl() -> *const usize {
    static V: OnceLock<[usize; 10]> = OnceLock::new();
    register_vtable_once(&V, || {
        [
            fcoll_qi as *const () as usize,
            com_add_ref::<FolderCollInner> as *const () as usize,
            com_release::<FolderCollInner> as *const () as usize,
            disp_get_type_info_count as *const () as usize,
            disp_get_type_info as *const () as usize,
            disp_get_ids_of_names as *const () as usize,
            disp_invoke as *const () as usize,
            fcoll_get_count as *const () as usize,
            fcoll_get_item as *const () as usize,
            fcoll_new_enum as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// ITaskService (16 slots)
// ---------------------------------------------------------------------------

struct TaskServiceState {
    connected: bool,
    server: String,
    user: String,
    domain: String,
}

struct TaskServiceInner {
    state: Mutex<TaskServiceState>,
}

impl Drop for TaskServiceInner {
    fn drop(&mut self) {
        LIVE_OBJECTS.fetch_sub(1, Ordering::Relaxed);
    }
}

unsafe extern "win64" fn svc_qi(
    this: *mut ComObj<TaskServiceInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IDispatch, IID_ITaskService])
}

unsafe extern "win64" fn svc_get_folder(
    this: *mut ComObj<TaskServiceInner>,
    path: LPCWSTR,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    if !ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .connected
    {
        return SCHED_E_NOT_CONNECTED;
    }
    let rel = read_wide_z_opt(path, 2048).unwrap_or_else(|| "\\".to_string());
    let full = normalize_task_path("\\", &rel);
    let exists = global_store()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .folders
        .contains_key(&full);
    if !exists {
        return HRESULT_PATH_NOT_FOUND;
    }
    std::ptr::write_unaligned(out, new_folder_obj(full));
    S_OK
}

unsafe extern "win64" fn svc_get_running_tasks(
    this: *mut ComObj<TaskServiceInner>,
    _flags: i32,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    if !ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .connected
    {
        return SCHED_E_NOT_CONNECTED;
    }
    E_NOTIMPL
}

unsafe extern "win64" fn svc_new_task(
    this: *mut ComObj<TaskServiceInner>,
    flags: u32,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    if flags != 0 {
        return E_INVALIDARG;
    }
    if !ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .connected
    {
        return SCHED_E_NOT_CONNECTED;
    }
    std::ptr::write_unaligned(out, new_task_def_obj(TaskDefModel::default()));
    S_OK
}

unsafe extern "win64" fn svc_connect(
    this: *mut ComObj<TaskServiceInner>,
    server: *const u8,
    user: *const u8,
    domain: *const u8,
    _password: *const u8,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let srv = variant_to_opt_string(server).unwrap_or_default();
    let usr = variant_to_opt_string(user)
        .unwrap_or_else(|| std::env::var("USER").unwrap_or_else(|_| "player".to_string()));
    let dom = variant_to_opt_string(domain).unwrap_or_else(|| "LOCALHOST".to_string());
    let mut st = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    st.connected = true;
    st.server = if srv.is_empty() {
        "LOCALHOST".to_string()
    } else {
        srv
    };
    st.user = usr;
    st.domain = dom;
    S_OK
}

unsafe extern "win64" fn svc_get_connected(
    this: *mut ComObj<TaskServiceInner>,
    out: *mut i16,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let c = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .connected;
    std::ptr::write_unaligned(out, if c { VARIANT_TRUE } else { VARIANT_FALSE });
    S_OK
}

unsafe extern "win64" fn svc_get_target_server(
    this: *mut ComObj<TaskServiceInner>,
    out: *mut *mut u16,
) -> HRESULT {
    let st = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if !st.connected {
        return SCHED_E_NOT_CONNECTED;
    }
    let s = st.server.clone();
    drop(st);
    write_bstr_out(out, &s)
}

unsafe extern "win64" fn svc_get_connected_user(
    this: *mut ComObj<TaskServiceInner>,
    out: *mut *mut u16,
) -> HRESULT {
    let st = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if !st.connected {
        return SCHED_E_NOT_CONNECTED;
    }
    let s = st.user.clone();
    drop(st);
    write_bstr_out(out, &s)
}

unsafe extern "win64" fn svc_get_connected_domain(
    this: *mut ComObj<TaskServiceInner>,
    out: *mut *mut u16,
) -> HRESULT {
    let st = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if !st.connected {
        return SCHED_E_NOT_CONNECTED;
    }
    let s = st.domain.clone();
    drop(st);
    write_bstr_out(out, &s)
}

unsafe extern "win64" fn svc_get_highest_version(
    _this: *mut ComObj<TaskServiceInner>,
    out: *mut u32,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(out, 0x0001_0003); // 1.3 (Windows 7/8/10)
    S_OK
}

fn task_service_vtbl() -> *const usize {
    static V: OnceLock<[usize; 16]> = OnceLock::new();
    register_vtable_once(&V, || {
        [
            svc_qi as *const () as usize,
            com_add_ref::<TaskServiceInner> as *const () as usize,
            com_release::<TaskServiceInner> as *const () as usize,
            disp_get_type_info_count as *const () as usize,
            disp_get_type_info as *const () as usize,
            disp_get_ids_of_names as *const () as usize,
            disp_invoke as *const () as usize,
            svc_get_folder as *const () as usize,
            svc_get_running_tasks as *const () as usize,
            svc_new_task as *const () as usize,
            svc_connect as *const () as usize,
            svc_get_connected as *const () as usize,
            svc_get_target_server as *const () as usize,
            svc_get_connected_user as *const () as usize,
            svc_get_connected_domain as *const () as usize,
            svc_get_highest_version as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// IClassFactory for CLSID_TaskScheduler
// ---------------------------------------------------------------------------

struct TaskSchedFactory;

unsafe extern "win64" fn cf_qi(
    this: *mut ComObj<TaskSchedFactory>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IClassFactory])
}

unsafe extern "win64" fn cf_create_instance(
    _this: *mut ComObj<TaskSchedFactory>,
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
    LIVE_OBJECTS.fetch_add(1, Ordering::Relaxed);
    let svc = ComObj::new(
        task_service_vtbl(),
        TaskServiceInner {
            state: Mutex::new(TaskServiceState {
                connected: false,
                server: String::new(),
                user: String::new(),
                domain: String::new(),
            }),
        },
    );
    let hr = svc_qi(svc, riid, ppv);
    com_release(svc);
    hr
}

unsafe extern "win64" fn cf_lock_server(
    _this: *mut ComObj<TaskSchedFactory>,
    _lock: BOOL,
) -> HRESULT {
    S_OK
}

fn cf_vtbl() -> *const usize {
    static V: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&V, || {
        [
            cf_qi as *const () as usize,
            com_add_ref::<TaskSchedFactory> as *const () as usize,
            com_release::<TaskSchedFactory> as *const () as usize,
            cf_create_instance as *const () as usize,
            cf_lock_server as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// Exported DLL entry points
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn DllGetClassObject(
    rclsid: *const Guid,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if rclsid.is_null() || riid.is_null() || ppv.is_null() {
        write_null_out(ppv);
        return E_INVALIDARG;
    }
    write_null_out(ppv);
    let Some(clsid) = read_guid(rclsid) else {
        return E_INVALIDARG;
    };
    if clsid != CLSID_TaskScheduler {
        return CLASS_E_CLASSNOTAVAILABLE;
    }
    let cf = ComObj::new(cf_vtbl(), TaskSchedFactory);
    let hr = cf_qi(cf, riid, ppv);
    com_release(cf);
    hr
}

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    if LIVE_OBJECTS.load(Ordering::Relaxed) == 0 {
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

pub unsafe extern "win64" fn DllGetVersion(dvi: *mut DLLVERSIONINFO) -> HRESULT {
    if dvi.is_null() {
        return E_INVALIDARG;
    }
    let mut info = std::ptr::read_unaligned(dvi);
    if info.cbSize < std::mem::size_of::<DLLVERSIONINFO>() as u32 {
        return E_INVALIDARG;
    }
    info.dwMajorVersion = 10;
    info.dwMinorVersion = 0;
    info.dwBuildNumber = 19045;
    info.dwPlatformID = 2;
    std::ptr::write_unaligned(dvi, info);
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::com_call_release;
    use crate::misc::oleaut32::SysFreeString;
    use crate::strings::read_wide_z;

    #[test]
    fn task_service_folder_definition_and_registration_roundtrip() {
        unsafe {
            let mut cf: *mut c_void = std::ptr::null_mut();
            assert_eq!(DllGetClassObject(&CLSID_TaskScheduler, &IID_IClassFactory, &mut cf), S_OK);

            let mut svc_p: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                cf_create_instance(
                    cf as *mut ComObj<TaskSchedFactory>,
                    std::ptr::null_mut(),
                    &IID_ITaskService,
                    &mut svc_p
                ),
                S_OK
            );
            let svc = svc_p as *mut ComObj<TaskServiceInner>;

            // Must connect before GetFolder / NewTask
            let root_w = to_wide_z("\\");
            let mut root_p: *mut c_void = std::ptr::null_mut();
            assert_eq!(svc_get_folder(svc, root_w.as_ptr(), &mut root_p), SCHED_E_NOT_CONNECTED);

            let empty_var = [0u8; 24];
            assert_eq!(
                svc_connect(svc, empty_var.as_ptr(), empty_var.as_ptr(), empty_var.as_ptr(), empty_var.as_ptr()),
                S_OK
            );
            let mut conn: i16 = 0;
            assert_eq!(svc_get_connected(svc, &mut conn), S_OK);
            assert_eq!(conn, VARIANT_TRUE);

            assert_eq!(svc_get_folder(svc, root_w.as_ptr(), &mut root_p), S_OK);
            let root = root_p as *mut ComObj<FolderInner>;

            // Create subfolder
            let sub_w = to_wide_z("TestSub");
            let mut sub_p: *mut c_void = std::ptr::null_mut();
            let hr = fld_create_folder(root, sub_w.as_ptr(), empty_var.as_ptr(), &mut sub_p);
            assert!(hr == S_OK || hr == HRESULT_ALREADY_EXISTS);
            if sub_p.is_null() {
                assert_eq!(fld_get_folder(root, sub_w.as_ptr(), &mut sub_p), S_OK);
            }
            let sub = sub_p as *mut ComObj<FolderInner>;

            // Create ITaskDefinition, add an IExecAction, and register it
            let mut def_p: *mut c_void = std::ptr::null_mut();
            assert_eq!(svc_new_task(svc, 0, &mut def_p), S_OK);
            let def = def_p as *mut ComObj<TaskDefInner>;

            let mut acoll_p: *mut c_void = std::ptr::null_mut();
            assert_eq!(tdef_get_actions(def, &mut acoll_p), S_OK);
            let acoll = acoll_p as *mut ComObj<ActionCollInner>;

            let mut act_p: *mut c_void = std::ptr::null_mut();
            assert_eq!(acoll_create(acoll, TASK_ACTION_EXEC, &mut act_p), S_OK);
            let act = act_p as *mut ComObj<ExecActionInner>;
            let cmd = to_wide_z("C:\\Windows\\System32\\cmd.exe");
            assert_eq!(act_put_path(act, cmd.as_ptr()), S_OK);

            let tname = to_wide_z("UnitTestTask");
            let mut reg_p: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                fld_register_task_definition(
                    sub,
                    tname.as_ptr(),
                    def_p,
                    TASK_CREATE_OR_UPDATE,
                    empty_var.as_ptr(),
                    empty_var.as_ptr(),
                    0,
                    empty_var.as_ptr(),
                    &mut reg_p
                ),
                S_OK
            );
            assert!(!reg_p.is_null());
            let rtask = reg_p as *mut ComObj<RegTaskInner>;

            let mut xml_bstr: *mut u16 = std::ptr::null_mut();
            assert_eq!(rtask_get_xml(rtask, &mut xml_bstr), S_OK);
            let xml_str = read_wide_z(xml_bstr, 4096);
            assert!(xml_str.contains("cmd.exe"));
            SysFreeString(xml_bstr);

            let mut state = 0;
            assert_eq!(rtask_get_state(rtask, &mut state), S_OK);
            assert_eq!(state, TASK_STATE_READY);

            // Delete task & folder cleanly
            assert_eq!(fld_delete_task(sub, tname.as_ptr(), 0), S_OK);
            assert_eq!(fld_delete_folder(root, sub_w.as_ptr(), 0), S_OK);

            assert_eq!(com_call_release(reg_p), 0);
            assert_eq!(com_call_release(act_p), 0);
            assert_eq!(com_call_release(acoll_p), 0);
            assert_eq!(com_call_release(def_p), 0);
            assert_eq!(com_call_release(sub_p), 0);
            assert_eq!(com_call_release(root_p), 0);
            assert_eq!(com_call_release(svc_p), 0);
            assert_eq!(com_call_release(cf), 0);
        }
    }
}
