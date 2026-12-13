// Ported from Wine 11.23 dlls/mstask/ (LGPL-2.1-or-later)
//! `mstask.dll`: Windows Task Scheduler 1.0 COM API (`ITaskScheduler`, `ITask`, `ITaskTrigger`,
//! `IEnumWorkItems`, `IPersistFile`) and AT Service (`NetrJobAdd`/`Del`/`Enum`/`GetInfo`).

use std::collections::BTreeMap;
use std::ffi::c_void;
use std::mem::offset_of;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use crate::com::{
    com_add_ref, com_release, guid, qi_helper, read_guid, register_vtable_once,
    write_guid, write_null_out, ComObj, Guid, IID_IClassFactory, IID_IPersist, IID_IUnknown,
};
use crate::misc::ole32::CoTaskMemAlloc;
use crate::strings::{read_wide_z_opt, to_wide_z, write_wide_z};
use crate::types::err::*;
use crate::types::*;

pub static EXTRA_EXPORTS: &[crate::Export] = &[
    crate::Export {
        name: "_ConvertAtJobsToTasks@0",
        ptr: crate::Ptr(ConvertAtJobsToTasks as *const ()),
    },
    crate::Export {
        name: "_DllCanUnloadNow@0",
        ptr: crate::Ptr(DllCanUnloadNow as *const ()),
    },
    crate::Export {
        name: "_DllGetClassObject@12",
        ptr: crate::Ptr(DllGetClassObject as *const ()),
    },
    crate::Export {
        name: "_NetrJobAdd@12",
        ptr: crate::Ptr(NetrJobAdd as *const ()),
    },
    crate::Export {
        name: "_NetrJobDel@12",
        ptr: crate::Ptr(NetrJobDel as *const ()),
    },
    crate::Export {
        name: "_NetrJobEnum@20",
        ptr: crate::Ptr(NetrJobEnum as *const ()),
    },
    crate::Export {
        name: "_NetrJobGetInfo@12",
        ptr: crate::Ptr(NetrJobGetInfo as *const ()),
    },
];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// CLSIDs, IIDs & ABI structures (mstask.idl / atsvc.idl)
// ---------------------------------------------------------------------------

pub const CLSID_CTaskScheduler: Guid = guid("148bd52a-a2ab-11ce-b11f-00aa00530503");
pub const CLSID_CTask: Guid = guid("148bd520-a2ab-11ce-b11f-00aa00530503");

pub const IID_ITaskScheduler: Guid = guid("148bd527-a2ab-11ce-b11f-00aa00530503");
pub const IID_IScheduledWorkItem: Guid = guid("a6b952f0-a4b1-11d0-997d-00aa006887ec");
pub const IID_ITask: Guid = guid("148bd524-a2ab-11ce-b11f-00aa00530503");
pub const IID_ITaskTrigger: Guid = guid("148bd52b-a2ab-11ce-b11f-00aa00530503");
pub const IID_IEnumWorkItems: Guid = guid("148bd528-a2ab-11ce-b11f-00aa00530503");
pub const IID_IPersistFile: Guid = guid("0000010b-0000-0000-c000-000000000046");

const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110u32 as i32;
const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;
const SCHED_S_TASK_READY: HRESULT = 0x0004_1300;
const SCHED_S_TASK_HAS_NOT_RUN: HRESULT = 0x0004_1303;
const HRESULT_FILE_NOT_FOUND: HRESULT = 0x8007_0002u32 as i32;
const HRESULT_FILE_EXISTS: HRESULT = 0x8007_0050u32 as i32;
const APE_AT_ID_NOT_FOUND: u32 = 0x0000_0EDE;

static LIVE_OBJECTS: AtomicU32 = AtomicU32::new(0);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct TASK_TRIGGER {
    pub cbTriggerSize: u16,
    pub Reserved1: u16,
    pub wBeginYear: u16,
    pub wBeginMonth: u16,
    pub wBeginDay: u16,
    pub wEndYear: u16,
    pub wEndMonth: u16,
    pub wEndDay: u16,
    pub wStartHour: u16,
    pub wStartMinute: u16,
    pub MinutesDuration: u32,
    pub MinutesInterval: u32,
    pub rgFlags: u32,
    pub TriggerType: u32,
    pub Type: [u8; 8],
    pub Reserved2: u16,
    pub wRandomMinutesInterval: u16,
}
const _: () = assert!(std::mem::size_of::<TASK_TRIGGER>() == 48);

impl Default for TASK_TRIGGER {
    fn default() -> Self {
        Self {
            cbTriggerSize: 48,
            Reserved1: 0,
            wBeginYear: 2026,
            wBeginMonth: 1,
            wBeginDay: 1,
            wEndYear: 0,
            wEndMonth: 0,
            wEndDay: 0,
            wStartHour: 0,
            wStartMinute: 0,
            MinutesDuration: 0,
            MinutesInterval: 0,
            rgFlags: 0,
            TriggerType: 0,
            Type: [0; 8],
            Reserved2: 0,
            wRandomMinutesInterval: 0,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct AT_INFO {
    pub JobTime: usize,
    pub DaysOfMonth: u32,
    pub DaysOfWeek: u8,
    pub Flags: u8,
    pub _pad: u16,
    pub Command: LPWSTR,
}
const _: () = assert!(std::mem::size_of::<AT_INFO>() == 24);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct AT_ENUM {
    pub JobId: u32,
    pub _pad0: u32,
    pub JobTime: usize,
    pub DaysOfMonth: u32,
    pub DaysOfWeek: u8,
    pub Flags: u8,
    pub _pad1: u16,
    pub Command: LPWSTR,
}
const _: () = assert!(std::mem::size_of::<AT_ENUM>() == 32);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct AT_ENUM_CONTAINER {
    pub EntriesRead: u32,
    pub _pad: u32,
    pub Buffer: *mut AT_ENUM,
}
const _: () = assert!(std::mem::size_of::<AT_ENUM_CONTAINER>() == 16);

unsafe fn alloc_cotask_wide(s: &str) -> LPWSTR {
    let units = to_wide_z(s);
    let byte_len = units.len() * 2;
    let ptr = CoTaskMemAlloc(byte_len) as *mut u16;
    if !ptr.is_null() {
        std::ptr::copy_nonoverlapping(units.as_ptr() as *const u8, ptr as *mut u8, byte_len);
    }
    ptr
}

// ---------------------------------------------------------------------------
// Global Task 1.0 & AT Job Store
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct TaskData {
    name: String,
    application_name: String,
    parameters: String,
    working_dir: String,
    comment: String,
    creator: String,
    account: String,
    work_item_data: Vec<u8>,
    flags: u32,
    task_flags: u32,
    priority: u32,
    max_run_time: u32,
    idle_wait: u16,
    idle_deadline: u16,
    triggers: Vec<TASK_TRIGGER>,
    cur_file: Option<String>,
    dirty: bool,
}

impl TaskData {
    fn new(name: String) -> Self {
        Self {
            name,
            application_name: String::new(),
            parameters: String::new(),
            working_dir: String::new(),
            comment: String::new(),
            creator: std::env::var("USER").unwrap_or_else(|_| "player".to_string()),
            account: String::new(),
            work_item_data: Vec::new(),
            flags: 0,
            task_flags: 0,
            priority: 0x0000_0020, // NORMAL_PRIORITY_CLASS
            max_run_time: 259_200_000,
            idle_wait: 10,
            idle_deadline: 60,
            triggers: Vec::new(),
            cur_file: None,
            dirty: true,
        }
    }
}

#[derive(Clone)]
struct AtJobRecord {
    job_id: u32,
    job_time: usize,
    days_of_month: u32,
    days_of_week: u8,
    flags: u8,
    command: String,
}

struct MsTaskStore {
    tasks: BTreeMap<String, Arc<Mutex<TaskData>>>,
    at_jobs: BTreeMap<u32, AtJobRecord>,
    next_job_id: u32,
}

impl Default for MsTaskStore {
    fn default() -> Self {
        Self {
            tasks: BTreeMap::new(),
            at_jobs: BTreeMap::new(),
            next_job_id: 1,
        }
    }
}

fn mstask_store() -> &'static Mutex<MsTaskStore> {
    static S: OnceLock<Mutex<MsTaskStore>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(MsTaskStore::default()))
}

fn canonical_job_name(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.to_ascii_lowercase().ends_with(".job") {
        trimmed.to_string()
    } else {
        format!("{trimmed}.job")
    }
}

// ---------------------------------------------------------------------------
// ITaskTrigger (6 slots)
// ---------------------------------------------------------------------------

struct TaskTriggerInner {
    task: Arc<Mutex<TaskData>>,
    index: usize,
}

impl Drop for TaskTriggerInner {
    fn drop(&mut self) {
        LIVE_OBJECTS.fetch_sub(1, Ordering::Relaxed);
    }
}

unsafe extern "win64" fn trig_qi(
    this: *mut ComObj<TaskTriggerInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_ITaskTrigger])
}

unsafe extern "win64" fn trig_set_trigger(
    this: *mut ComObj<TaskTriggerInner>,
    trigger: *const TASK_TRIGGER,
) -> HRESULT {
    if this.is_null() || trigger.is_null() {
        return E_INVALIDARG;
    }
    let val = std::ptr::read_unaligned(trigger);
    if val.cbTriggerSize != std::mem::size_of::<TASK_TRIGGER>() as u16 {
        return E_INVALIDARG;
    }
    let inner = ComObj::inner(this);
    let mut td = inner.task.lock().unwrap_or_else(|e| e.into_inner());
    let Some(slot) = td.triggers.get_mut(inner.index) else {
        return E_INVALIDARG;
    };
    *slot = val;
    td.dirty = true;
    S_OK
}

unsafe extern "win64" fn trig_get_trigger(
    this: *mut ComObj<TaskTriggerInner>,
    trigger: *mut TASK_TRIGGER,
) -> HRESULT {
    if this.is_null() || trigger.is_null() {
        return E_INVALIDARG;
    }
    let inner = ComObj::inner(this);
    let td = inner.task.lock().unwrap_or_else(|e| e.into_inner());
    let Some(slot) = td.triggers.get(inner.index) else {
        return E_INVALIDARG;
    };
    std::ptr::write_unaligned(trigger, *slot);
    S_OK
}

unsafe extern "win64" fn trig_get_trigger_string(
    this: *mut ComObj<TaskTriggerInner>,
    out_str: *mut LPWSTR,
) -> HRESULT {
    if this.is_null() || out_str.is_null() {
        return E_POINTER;
    }
    let inner = ComObj::inner(this);
    let desc = {
        let td = inner.task.lock().unwrap_or_else(|e| e.into_inner());
        match td.triggers.get(inner.index) {
            Some(tr) => format!(
                "At {:02}:{:02} starting {:04}-{:02}-{:02}",
                tr.wStartHour, tr.wStartMinute, tr.wBeginYear, tr.wBeginMonth, tr.wBeginDay
            ),
            None => return E_INVALIDARG,
        }
    };
    let p = alloc_cotask_wide(&desc);
    if p.is_null() {
        return E_OUTOFMEMORY;
    }
    std::ptr::write_unaligned(out_str, p);
    S_OK
}

fn task_trigger_vtbl() -> *const usize {
    static V: OnceLock<[usize; 6]> = OnceLock::new();
    register_vtable_once(&V, || {
        [
            trig_qi as *const () as usize,
            com_add_ref::<TaskTriggerInner> as *const () as usize,
            com_release::<TaskTriggerInner> as *const () as usize,
            trig_set_trigger as *const () as usize,
            trig_get_trigger as *const () as usize,
            trig_get_trigger_string as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// ITask (44 slots) + IPersistFile (9 slots) multi-interface COM object
// ---------------------------------------------------------------------------

#[repr(C)]
struct TaskObj {
    task_vtbl: *const usize,
    persist_vtbl: *const usize,
    refs: AtomicU32,
    data: Arc<Mutex<TaskData>>,
}

#[inline]
unsafe fn task_from_itask(p: *mut c_void) -> Option<*mut TaskObj> {
    if p.is_null() {
        return None;
    }
    if std::ptr::read_unaligned(p as *const *const usize) != itask_vtbl() {
        return None;
    }
    Some((p as *mut u8).sub(offset_of!(TaskObj, task_vtbl)) as *mut TaskObj)
}

#[inline]
unsafe fn task_from_persist(p: *mut c_void) -> Option<*mut TaskObj> {
    if p.is_null() {
        return None;
    }
    if std::ptr::read_unaligned(p as *const *const usize) != persist_file_vtbl() {
        return None;
    }
    Some((p as *mut u8).sub(offset_of!(TaskObj, persist_vtbl)) as *mut TaskObj)
}

unsafe fn task_qi_impl(obj: *mut TaskObj, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    if obj.is_null() {
        return E_INVALIDARG;
    }
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    let iface = if iid == IID_IUnknown || iid == IID_IScheduledWorkItem || iid == IID_ITask {
        &raw mut (*obj).task_vtbl as *mut c_void
    } else if iid == IID_IPersist || iid == IID_IPersistFile {
        &raw mut (*obj).persist_vtbl as *mut c_void
    } else {
        return E_NOINTERFACE;
    };
    (*obj).refs.fetch_add(1, Ordering::AcqRel);
    std::ptr::write_unaligned(ppv, iface);
    S_OK
}

unsafe fn task_addref_impl(obj: *mut TaskObj) -> u32 {
    if obj.is_null() {
        return 0;
    }
    (*obj).refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe fn task_release_impl(obj: *mut TaskObj) -> u32 {
    if obj.is_null() {
        return 0;
    }
    let prev = (*obj).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        LIVE_OBJECTS.fetch_sub(1, Ordering::Relaxed);
        drop(Box::from_raw(obj));
        0
    } else {
        prev - 1
    }
}

unsafe fn new_task_obj(data: Arc<Mutex<TaskData>>) -> *mut TaskObj {
    LIVE_OBJECTS.fetch_add(1, Ordering::Relaxed);
    Box::into_raw(Box::new(TaskObj {
        task_vtbl: itask_vtbl(),
        persist_vtbl: persist_file_vtbl(),
        refs: AtomicU32::new(1),
        data,
    }))
}

unsafe extern "win64" fn task_qi(p: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    match task_from_itask(p) {
        Some(obj) => task_qi_impl(obj, riid, ppv),
        None => {
            write_null_out(ppv);
            E_INVALIDARG
        }
    }
}

unsafe extern "win64" fn task_addref(p: *mut c_void) -> u32 {
    task_from_itask(p).map_or(0, |o| task_addref_impl(o))
}

unsafe extern "win64" fn task_release(p: *mut c_void) -> u32 {
    task_from_itask(p).map_or(0, |o| task_release_impl(o))
}

unsafe extern "win64" fn task_create_trigger(
    p: *mut c_void,
    out_idx: *mut u16,
    out_trig: *mut *mut c_void,
) -> HRESULT {
    let Some(obj) = task_from_itask(p) else {
        return E_INVALIDARG;
    };
    if out_idx.is_null() || out_trig.is_null() {
        return E_POINTER;
    }
    write_null_out(out_trig);
    let idx = {
        let mut td = (*obj).data.lock().unwrap_or_else(|e| e.into_inner());
        let i = td.triggers.len();
        td.triggers.push(TASK_TRIGGER::default());
        td.dirty = true;
        i
    };
    std::ptr::write_unaligned(out_idx, idx as u16);
    LIVE_OBJECTS.fetch_add(1, Ordering::Relaxed);
    let trig = ComObj::new(
        task_trigger_vtbl(),
        TaskTriggerInner {
            task: Arc::clone(&(*obj).data),
            index: idx,
        },
    );
    std::ptr::write_unaligned(out_trig, trig as *mut c_void);
    S_OK
}

unsafe extern "win64" fn task_delete_trigger(p: *mut c_void, idx: u16) -> HRESULT {
    let Some(obj) = task_from_itask(p) else {
        return E_INVALIDARG;
    };
    let mut td = (*obj).data.lock().unwrap_or_else(|e| e.into_inner());
    if (idx as usize) >= td.triggers.len() {
        return E_INVALIDARG;
    }
    td.triggers.remove(idx as usize);
    td.dirty = true;
    S_OK
}

unsafe extern "win64" fn task_get_trigger_count(p: *mut c_void, out: *mut u16) -> HRESULT {
    let Some(obj) = task_from_itask(p) else {
        return E_INVALIDARG;
    };
    if out.is_null() {
        return E_POINTER;
    }
    let n = (*obj).data.lock().unwrap_or_else(|e| e.into_inner()).triggers.len() as u16;
    std::ptr::write_unaligned(out, n);
    S_OK
}

unsafe extern "win64" fn task_get_trigger(
    p: *mut c_void,
    idx: u16,
    out_trig: *mut *mut c_void,
) -> HRESULT {
    let Some(obj) = task_from_itask(p) else {
        return E_INVALIDARG;
    };
    if out_trig.is_null() {
        return E_POINTER;
    }
    write_null_out(out_trig);
    let len = (*obj).data.lock().unwrap_or_else(|e| e.into_inner()).triggers.len();
    if (idx as usize) >= len {
        return E_INVALIDARG;
    }
    LIVE_OBJECTS.fetch_add(1, Ordering::Relaxed);
    let trig = ComObj::new(
        task_trigger_vtbl(),
        TaskTriggerInner {
            task: Arc::clone(&(*obj).data),
            index: idx as usize,
        },
    );
    std::ptr::write_unaligned(out_trig, trig as *mut c_void);
    S_OK
}

unsafe extern "win64" fn task_set_idle_wait(p: *mut c_void, wait: u16, deadline: u16) -> HRESULT {
    let Some(obj) = task_from_itask(p) else {
        return E_INVALIDARG;
    };
    let mut td = (*obj).data.lock().unwrap_or_else(|e| e.into_inner());
    td.idle_wait = wait;
    td.idle_deadline = deadline;
    td.dirty = true;
    S_OK
}

unsafe extern "win64" fn task_get_idle_wait(
    p: *mut c_void,
    wait: *mut u16,
    deadline: *mut u16,
) -> HRESULT {
    let Some(obj) = task_from_itask(p) else {
        return E_INVALIDARG;
    };
    let td = (*obj).data.lock().unwrap_or_else(|e| e.into_inner());
    if !wait.is_null() {
        std::ptr::write_unaligned(wait, td.idle_wait);
    }
    if !deadline.is_null() {
        std::ptr::write_unaligned(deadline, td.idle_deadline);
    }
    S_OK
}

unsafe extern "win64" fn task_get_status(p: *mut c_void, status: *mut HRESULT) -> HRESULT {
    if task_from_itask(p).is_none() || status.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(status, SCHED_S_TASK_READY);
    S_OK
}

unsafe extern "win64" fn task_get_exit_code(p: *mut c_void, code: *mut u32) -> HRESULT {
    if task_from_itask(p).is_none() || code.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(code, 0);
    SCHED_S_TASK_HAS_NOT_RUN
}

macro_rules! task_str_accessors {
    ($set_fn:ident, $get_fn:ident, $field:ident) => {
        unsafe extern "win64" fn $set_fn(p: *mut c_void, val: LPCWSTR) -> HRESULT {
            let Some(obj) = task_from_itask(p) else {
                return E_INVALIDARG;
            };
            let mut td = (*obj).data.lock().unwrap_or_else(|e| e.into_inner());
            td.$field = read_wide_z_opt(val, 4096).unwrap_or_default();
            td.dirty = true;
            S_OK
        }
        unsafe extern "win64" fn $get_fn(p: *mut c_void, out: *mut LPWSTR) -> HRESULT {
            let Some(obj) = task_from_itask(p) else {
                return E_INVALIDARG;
            };
            if out.is_null() {
                return E_POINTER;
            }
            let val = (*obj).data.lock().unwrap_or_else(|e| e.into_inner()).$field.clone();
            let buf = alloc_cotask_wide(&val);
            if buf.is_null() {
                return E_OUTOFMEMORY;
            }
            std::ptr::write_unaligned(out, buf);
            S_OK
        }
    };
}

task_str_accessors!(task_set_comment, task_get_comment, comment);
task_str_accessors!(task_set_creator, task_get_creator, creator);
task_str_accessors!(task_set_app_name, task_get_app_name, application_name);
task_str_accessors!(task_set_params, task_get_params, parameters);
task_str_accessors!(task_set_workdir, task_get_workdir, working_dir);

unsafe extern "win64" fn task_set_work_item_data(
    p: *mut c_void,
    len: u16,
    data: *const u8,
) -> HRESULT {
    let Some(obj) = task_from_itask(p) else {
        return E_INVALIDARG;
    };
    let bytes = if data.is_null() || len == 0 {
        Vec::new()
    } else {
        std::slice::from_raw_parts(data, len as usize).to_vec()
    };
    let mut td = (*obj).data.lock().unwrap_or_else(|e| e.into_inner());
    td.work_item_data = bytes;
    td.dirty = true;
    S_OK
}

unsafe extern "win64" fn task_get_work_item_data(
    p: *mut c_void,
    out_len: *mut u16,
    out_data: *mut *mut u8,
) -> HRESULT {
    let Some(obj) = task_from_itask(p) else {
        return E_INVALIDARG;
    };
    if out_len.is_null() || out_data.is_null() {
        return E_POINTER;
    }
    let bytes = (*obj).data.lock().unwrap_or_else(|e| e.into_inner()).work_item_data.clone();
    std::ptr::write_unaligned(out_len, bytes.len() as u16);
    if bytes.is_empty() {
        std::ptr::write_unaligned(out_data, std::ptr::null_mut());
    } else {
        let mem = CoTaskMemAlloc(bytes.len()) as *mut u8;
        if mem.is_null() {
            return E_OUTOFMEMORY;
        }
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), mem, bytes.len());
        std::ptr::write_unaligned(out_data, mem);
    }
    S_OK
}

unsafe extern "win64" fn task_set_flags(p: *mut c_void, flags: u32) -> HRESULT {
    let Some(obj) = task_from_itask(p) else {
        return E_INVALIDARG;
    };
    let mut td = (*obj).data.lock().unwrap_or_else(|e| e.into_inner());
    td.flags = flags;
    td.dirty = true;
    S_OK
}

unsafe extern "win64" fn task_get_flags(p: *mut c_void, out: *mut u32) -> HRESULT {
    let Some(obj) = task_from_itask(p) else {
        return E_INVALIDARG;
    };
    if out.is_null() {
        return E_POINTER;
    }
    let v = (*obj).data.lock().unwrap_or_else(|e| e.into_inner()).flags;
    std::ptr::write_unaligned(out, v);
    S_OK
}

unsafe extern "win64" fn task_set_account(
    p: *mut c_void,
    account: LPCWSTR,
    _password: LPCWSTR,
) -> HRESULT {
    let Some(obj) = task_from_itask(p) else {
        return E_INVALIDARG;
    };
    let mut td = (*obj).data.lock().unwrap_or_else(|e| e.into_inner());
    td.account = read_wide_z_opt(account, 1024).unwrap_or_default();
    td.dirty = true;
    S_OK
}

unsafe extern "win64" fn task_get_account(p: *mut c_void, out: *mut LPWSTR) -> HRESULT {
    let Some(obj) = task_from_itask(p) else {
        return E_INVALIDARG;
    };
    if out.is_null() {
        return E_POINTER;
    }
    let s = (*obj).data.lock().unwrap_or_else(|e| e.into_inner()).account.clone();
    let buf = alloc_cotask_wide(&s);
    if buf.is_null() {
        return E_OUTOFMEMORY;
    }
    std::ptr::write_unaligned(out, buf);
    S_OK
}

unsafe extern "win64" fn task_set_priority(p: *mut c_void, prio: u32) -> HRESULT {
    let Some(obj) = task_from_itask(p) else {
        return E_INVALIDARG;
    };
    let mut td = (*obj).data.lock().unwrap_or_else(|e| e.into_inner());
    td.priority = prio;
    td.dirty = true;
    S_OK
}

unsafe extern "win64" fn task_get_priority(p: *mut c_void, out: *mut u32) -> HRESULT {
    let Some(obj) = task_from_itask(p) else {
        return E_INVALIDARG;
    };
    if out.is_null() {
        return E_POINTER;
    }
    let v = (*obj).data.lock().unwrap_or_else(|e| e.into_inner()).priority;
    std::ptr::write_unaligned(out, v);
    S_OK
}

unsafe extern "win64" fn task_set_task_flags(p: *mut c_void, flags: u32) -> HRESULT {
    let Some(obj) = task_from_itask(p) else {
        return E_INVALIDARG;
    };
    let mut td = (*obj).data.lock().unwrap_or_else(|e| e.into_inner());
    td.task_flags = flags;
    td.dirty = true;
    S_OK
}

unsafe extern "win64" fn task_get_task_flags(p: *mut c_void, out: *mut u32) -> HRESULT {
    let Some(obj) = task_from_itask(p) else {
        return E_INVALIDARG;
    };
    if out.is_null() {
        return E_POINTER;
    }
    let v = (*obj).data.lock().unwrap_or_else(|e| e.into_inner()).task_flags;
    std::ptr::write_unaligned(out, v);
    S_OK
}

unsafe extern "win64" fn task_set_max_run_time(p: *mut c_void, ms: u32) -> HRESULT {
    let Some(obj) = task_from_itask(p) else {
        return E_INVALIDARG;
    };
    let mut td = (*obj).data.lock().unwrap_or_else(|e| e.into_inner());
    td.max_run_time = ms;
    td.dirty = true;
    S_OK
}

unsafe extern "win64" fn task_get_max_run_time(p: *mut c_void, out: *mut u32) -> HRESULT {
    let Some(obj) = task_from_itask(p) else {
        return E_INVALIDARG;
    };
    if out.is_null() {
        return E_POINTER;
    }
    let v = (*obj).data.lock().unwrap_or_else(|e| e.into_inner()).max_run_time;
    std::ptr::write_unaligned(out, v);
    S_OK
}

unsafe extern "win64" fn method_not_impl(_this: *mut c_void) -> HRESULT {
    E_NOTIMPL
}

fn itask_vtbl() -> *const usize {
    static V: OnceLock<[usize; 44]> = OnceLock::new();
    register_vtable_once(&V, || {
        let mut t = [method_not_impl as *const () as usize; 44];
        t[0] = task_qi as *const () as usize;
        t[1] = task_addref as *const () as usize;
        t[2] = task_release as *const () as usize;
        t[3] = task_create_trigger as *const () as usize;
        t[4] = task_delete_trigger as *const () as usize;
        t[5] = task_get_trigger_count as *const () as usize;
        t[6] = task_get_trigger as *const () as usize;
        t[10] = task_set_idle_wait as *const () as usize;
        t[11] = task_get_idle_wait as *const () as usize;
        t[16] = task_get_status as *const () as usize;
        t[17] = task_get_exit_code as *const () as usize;
        t[18] = task_set_comment as *const () as usize;
        t[19] = task_get_comment as *const () as usize;
        t[20] = task_set_creator as *const () as usize;
        t[21] = task_get_creator as *const () as usize;
        t[22] = task_set_work_item_data as *const () as usize;
        t[23] = task_get_work_item_data as *const () as usize;
        t[28] = task_set_flags as *const () as usize;
        t[29] = task_get_flags as *const () as usize;
        t[30] = task_set_account as *const () as usize;
        t[31] = task_get_account as *const () as usize;
        t[32] = task_set_app_name as *const () as usize;
        t[33] = task_get_app_name as *const () as usize;
        t[34] = task_set_params as *const () as usize;
        t[35] = task_get_params as *const () as usize;
        t[36] = task_set_workdir as *const () as usize;
        t[37] = task_get_workdir as *const () as usize;
        t[38] = task_set_priority as *const () as usize;
        t[39] = task_get_priority as *const () as usize;
        t[40] = task_set_task_flags as *const () as usize;
        t[41] = task_get_task_flags as *const () as usize;
        t[42] = task_set_max_run_time as *const () as usize;
        t[43] = task_get_max_run_time as *const () as usize;
        t
    })
}

// --- IPersistFile (9 slots) ---

unsafe extern "win64" fn pf_qi(p: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    match task_from_persist(p) {
        Some(obj) => task_qi_impl(obj, riid, ppv),
        None => {
            write_null_out(ppv);
            E_INVALIDARG
        }
    }
}

unsafe extern "win64" fn pf_addref(p: *mut c_void) -> u32 {
    task_from_persist(p).map_or(0, |o| task_addref_impl(o))
}

unsafe extern "win64" fn pf_release(p: *mut c_void) -> u32 {
    task_from_persist(p).map_or(0, |o| task_release_impl(o))
}

unsafe extern "win64" fn pf_get_class_id(p: *mut c_void, clsid: *mut Guid) -> HRESULT {
    if task_from_persist(p).is_none() || clsid.is_null() {
        return E_POINTER;
    }
    write_guid(clsid, CLSID_CTask);
    S_OK
}

unsafe extern "win64" fn pf_is_dirty(p: *mut c_void) -> HRESULT {
    let Some(obj) = task_from_persist(p) else {
        return E_INVALIDARG;
    };
    if (*obj).data.lock().unwrap_or_else(|e| e.into_inner()).dirty {
        S_OK
    } else {
        S_FALSE
    }
}

unsafe extern "win64" fn pf_load(p: *mut c_void, file: LPCWSTR, _mode: u32) -> HRESULT {
    let Some(obj) = task_from_persist(p) else {
        return E_INVALIDARG;
    };
    let Some(path) = read_wide_z_opt(file, 4096) else {
        return E_INVALIDARG;
    };
    let mut td = (*obj).data.lock().unwrap_or_else(|e| e.into_inner());
    td.cur_file = Some(path);
    td.dirty = false;
    S_OK
}

unsafe extern "win64" fn pf_save(p: *mut c_void, file: LPCWSTR, remember: BOOL) -> HRESULT {
    let Some(obj) = task_from_persist(p) else {
        return E_INVALIDARG;
    };
    let key = {
        let mut td = (*obj).data.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(path) = read_wide_z_opt(file, 4096) {
            if remember != 0 {
                td.cur_file = Some(path);
            }
        }
        td.dirty = false;
        canonical_job_name(&td.name)
    };
    mstask_store()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .tasks
        .insert(key, Arc::clone(&(*obj).data));
    S_OK
}

unsafe extern "win64" fn pf_save_completed(p: *mut c_void, _file: LPCWSTR) -> HRESULT {
    if task_from_persist(p).is_none() {
        return E_INVALIDARG;
    }
    S_OK
}

unsafe extern "win64" fn pf_get_cur_file(p: *mut c_void, out: *mut LPWSTR) -> HRESULT {
    let Some(obj) = task_from_persist(p) else {
        return E_INVALIDARG;
    };
    if out.is_null() {
        return E_POINTER;
    }
    let path = {
        let td = (*obj).data.lock().unwrap_or_else(|e| e.into_inner());
        td.cur_file
            .clone()
            .unwrap_or_else(|| format!("C:\\Windows\\Tasks\\{}", canonical_job_name(&td.name)))
    };
    let buf = alloc_cotask_wide(&path);
    if buf.is_null() {
        return E_OUTOFMEMORY;
    }
    std::ptr::write_unaligned(out, buf);
    S_OK
}

fn persist_file_vtbl() -> *const usize {
    static V: OnceLock<[usize; 9]> = OnceLock::new();
    register_vtable_once(&V, || {
        [
            pf_qi as *const () as usize,
            pf_addref as *const () as usize,
            pf_release as *const () as usize,
            pf_get_class_id as *const () as usize,
            pf_is_dirty as *const () as usize,
            pf_load as *const () as usize,
            pf_save as *const () as usize,
            pf_save_completed as *const () as usize,
            pf_get_cur_file as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// IEnumWorkItems (7 slots)
// ---------------------------------------------------------------------------

struct EnumWorkItemsInner {
    names: Vec<String>,
    pos: Mutex<usize>,
}

impl Drop for EnumWorkItemsInner {
    fn drop(&mut self) {
        LIVE_OBJECTS.fetch_sub(1, Ordering::Relaxed);
    }
}

unsafe extern "win64" fn ewi_qi(
    this: *mut ComObj<EnumWorkItemsInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IEnumWorkItems])
}

unsafe extern "win64" fn ewi_next(
    this: *mut ComObj<EnumWorkItemsInner>,
    celt: u32,
    out_names: *mut *mut LPWSTR,
    fetched: *mut u32,
) -> HRESULT {
    if this.is_null() || out_names.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(out_names, std::ptr::null_mut());
    if !fetched.is_null() {
        std::ptr::write_unaligned(fetched, 0);
    }
    let inner = ComObj::inner(this);
    let batch: Vec<String> = {
        let mut pos = inner.pos.lock().unwrap_or_else(|e| e.into_inner());
        let rem = inner.names.len().saturating_sub(*pos);
        let take = rem.min(celt as usize);
        let slice = inner.names[*pos..*pos + take].to_vec();
        *pos += take;
        slice
    };
    if batch.is_empty() {
        return S_FALSE;
    }
    let arr = CoTaskMemAlloc(batch.len() * std::mem::size_of::<LPWSTR>()) as *mut LPWSTR;
    if arr.is_null() {
        return E_OUTOFMEMORY;
    }
    for (i, name) in batch.iter().enumerate() {
        let s = alloc_cotask_wide(name);
        std::ptr::write_unaligned(arr.add(i), s);
    }
    std::ptr::write_unaligned(out_names, arr);
    if !fetched.is_null() {
        std::ptr::write_unaligned(fetched, batch.len() as u32);
    }
    if batch.len() == celt as usize {
        S_OK
    } else {
        S_FALSE
    }
}

unsafe extern "win64" fn ewi_skip(this: *mut ComObj<EnumWorkItemsInner>, celt: u32) -> HRESULT {
    let inner = ComObj::inner(this);
    let mut pos = inner.pos.lock().unwrap_or_else(|e| e.into_inner());
    let next = (*pos).saturating_add(celt as usize);
    if next <= inner.names.len() {
        *pos = next;
        S_OK
    } else {
        *pos = inner.names.len();
        S_FALSE
    }
}

unsafe extern "win64" fn ewi_reset(this: *mut ComObj<EnumWorkItemsInner>) -> HRESULT {
    *ComObj::inner(this).pos.lock().unwrap_or_else(|e| e.into_inner()) = 0;
    S_OK
}

unsafe extern "win64" fn ewi_clone(
    this: *mut ComObj<EnumWorkItemsInner>,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let inner = ComObj::inner(this);
    let cur = *inner.pos.lock().unwrap_or_else(|e| e.into_inner());
    LIVE_OBJECTS.fetch_add(1, Ordering::Relaxed);
    let cloned = ComObj::new(
        enum_work_items_vtbl(),
        EnumWorkItemsInner {
            names: inner.names.clone(),
            pos: Mutex::new(cur),
        },
    );
    std::ptr::write_unaligned(out, cloned as *mut c_void);
    S_OK
}

fn enum_work_items_vtbl() -> *const usize {
    static V: OnceLock<[usize; 7]> = OnceLock::new();
    register_vtable_once(&V, || {
        [
            ewi_qi as *const () as usize,
            com_add_ref::<EnumWorkItemsInner> as *const () as usize,
            com_release::<EnumWorkItemsInner> as *const () as usize,
            ewi_next as *const () as usize,
            ewi_skip as *const () as usize,
            ewi_reset as *const () as usize,
            ewi_clone as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// ITaskScheduler (11 slots)
// ---------------------------------------------------------------------------

struct TaskSchedulerInner {
    computer: Mutex<String>,
}

impl Drop for TaskSchedulerInner {
    fn drop(&mut self) {
        LIVE_OBJECTS.fetch_sub(1, Ordering::Relaxed);
    }
}

unsafe extern "win64" fn ts_qi(
    this: *mut ComObj<TaskSchedulerInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_ITaskScheduler])
}

unsafe extern "win64" fn ts_set_target_computer(
    this: *mut ComObj<TaskSchedulerInner>,
    computer: LPCWSTR,
) -> HRESULT {
    let comp = read_wide_z_opt(computer, 256).unwrap_or_default();
    let normalized = if comp.is_empty() {
        "\\\\LOCALHOST".to_string()
    } else if comp.starts_with("\\\\") {
        comp
    } else {
        format!("\\\\{comp}")
    };
    *ComObj::inner(this)
        .computer
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = normalized;
    S_OK
}

unsafe extern "win64" fn ts_get_target_computer(
    this: *mut ComObj<TaskSchedulerInner>,
    out: *mut LPWSTR,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let comp = ComObj::inner(this)
        .computer
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let buf = alloc_cotask_wide(&comp);
    if buf.is_null() {
        return E_OUTOFMEMORY;
    }
    std::ptr::write_unaligned(out, buf);
    S_OK
}

unsafe extern "win64" fn ts_enum(
    _this: *mut ComObj<TaskSchedulerInner>,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let names: Vec<String> = mstask_store()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .tasks
        .keys()
        .cloned()
        .collect();
    LIVE_OBJECTS.fetch_add(1, Ordering::Relaxed);
    let obj = ComObj::new(
        enum_work_items_vtbl(),
        EnumWorkItemsInner {
            names,
            pos: Mutex::new(0),
        },
    );
    std::ptr::write_unaligned(out, obj as *mut c_void);
    S_OK
}

unsafe extern "win64" fn ts_activate(
    _this: *mut ComObj<TaskSchedulerInner>,
    name: LPCWSTR,
    riid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    let Some(raw) = read_wide_z_opt(name, 1024) else {
        return E_INVALIDARG;
    };
    let key = canonical_job_name(&raw);
    let data = mstask_store()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .tasks
        .get(&key)
        .cloned();
    let Some(data) = data else {
        return HRESULT_FILE_NOT_FOUND;
    };
    let obj = new_task_obj(data);
    let hr = task_qi_impl(obj, riid, out);
    task_release_impl(obj);
    hr
}

unsafe extern "win64" fn ts_delete(
    _this: *mut ComObj<TaskSchedulerInner>,
    name: LPCWSTR,
) -> HRESULT {
    let Some(raw) = read_wide_z_opt(name, 1024) else {
        return E_INVALIDARG;
    };
    let key = canonical_job_name(&raw);
    if mstask_store()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .tasks
        .remove(&key)
        .is_some()
    {
        S_OK
    } else {
        HRESULT_FILE_NOT_FOUND
    }
}

unsafe extern "win64" fn ts_new_work_item(
    _this: *mut ComObj<TaskSchedulerInner>,
    name: LPCWSTR,
    rclsid: *const Guid,
    riid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    let Some(raw) = read_wide_z_opt(name, 1024) else {
        return E_INVALIDARG;
    };
    let Some(clsid) = read_guid(rclsid) else {
        return E_INVALIDARG;
    };
    if clsid != CLSID_CTask {
        return CLASS_E_CLASSNOTAVAILABLE;
    }
    let key = canonical_job_name(&raw);
    if mstask_store()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .tasks
        .contains_key(&key)
    {
        return HRESULT_FILE_EXISTS;
    }
    let data = Arc::new(Mutex::new(TaskData::new(key)));
    let obj = new_task_obj(data);
    let hr = task_qi_impl(obj, riid, out);
    task_release_impl(obj);
    hr
}

unsafe extern "win64" fn ts_add_work_item(
    _this: *mut ComObj<TaskSchedulerInner>,
    name: LPCWSTR,
    work_item: *mut c_void,
) -> HRESULT {
    let Some(raw) = read_wide_z_opt(name, 1024) else {
        return E_INVALIDARG;
    };
    if work_item.is_null() {
        return E_INVALIDARG;
    }
    let Some(obj) = task_from_itask(work_item) else {
        return E_INVALIDARG;
    };
    let key = canonical_job_name(&raw);
    mstask_store()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .tasks
        .insert(key, Arc::clone(&(*obj).data));
    S_OK
}

unsafe extern "win64" fn ts_is_of_type(
    _this: *mut ComObj<TaskSchedulerInner>,
    name: LPCWSTR,
    riid: *const Guid,
) -> HRESULT {
    let Some(raw) = read_wide_z_opt(name, 1024) else {
        return E_INVALIDARG;
    };
    let Some(iid) = read_guid(riid) else {
        return E_INVALIDARG;
    };
    let key = canonical_job_name(&raw);
    if !mstask_store()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .tasks
        .contains_key(&key)
    {
        return HRESULT_FILE_NOT_FOUND;
    }
    if iid == IID_ITask || iid == IID_IScheduledWorkItem || iid == IID_IUnknown {
        S_OK
    } else {
        S_FALSE
    }
}

fn task_scheduler_vtbl() -> *const usize {
    static V: OnceLock<[usize; 11]> = OnceLock::new();
    register_vtable_once(&V, || {
        [
            ts_qi as *const () as usize,
            com_add_ref::<TaskSchedulerInner> as *const () as usize,
            com_release::<TaskSchedulerInner> as *const () as usize,
            ts_set_target_computer as *const () as usize,
            ts_get_target_computer as *const () as usize,
            ts_enum as *const () as usize,
            ts_activate as *const () as usize,
            ts_delete as *const () as usize,
            ts_new_work_item as *const () as usize,
            ts_add_work_item as *const () as usize,
            ts_is_of_type as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// IClassFactory for CLSID_CTaskScheduler
// ---------------------------------------------------------------------------

struct MsTaskFactory;

unsafe extern "win64" fn cf_qi(
    this: *mut ComObj<MsTaskFactory>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IClassFactory])
}

unsafe extern "win64" fn cf_create_instance(
    _this: *mut ComObj<MsTaskFactory>,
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
    let obj = ComObj::new(
        task_scheduler_vtbl(),
        TaskSchedulerInner {
            computer: Mutex::new("\\\\LOCALHOST".to_string()),
        },
    );
    let hr = ts_qi(obj, riid, ppv);
    com_release(obj);
    hr
}

unsafe extern "win64" fn cf_lock_server(
    _this: *mut ComObj<MsTaskFactory>,
    _lock: BOOL,
) -> HRESULT {
    S_OK
}

fn cf_vtbl() -> *const usize {
    static V: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&V, || {
        [
            cf_qi as *const () as usize,
            com_add_ref::<MsTaskFactory> as *const () as usize,
            com_release::<MsTaskFactory> as *const () as usize,
            cf_create_instance as *const () as usize,
            cf_lock_server as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// Exported COM & AT-Service APIs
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
    if clsid != CLSID_CTaskScheduler {
        return CLASS_E_CLASSNOTAVAILABLE;
    }
    let cf = ComObj::new(cf_vtbl(), MsTaskFactory);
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

pub unsafe extern "win64" fn NetrJobAdd(
    _server_name: LPCWSTR,
    info: *const AT_INFO,
    job_id: *mut u32,
) -> u32 {
    if info.is_null() || job_id.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let at = std::ptr::read_unaligned(info);
    let Some(cmd) = read_wide_z_opt(at.Command, 4096) else {
        return ERROR_INVALID_PARAMETER;
    };
    let mut store = mstask_store().lock().unwrap_or_else(|e| e.into_inner());
    let id = store.next_job_id;
    store.next_job_id = store.next_job_id.wrapping_add(1).max(1);
    store.at_jobs.insert(
        id,
        AtJobRecord {
            job_id: id,
            job_time: at.JobTime,
            days_of_month: at.DaysOfMonth,
            days_of_week: at.DaysOfWeek,
            flags: at.Flags,
            command: cmd,
        },
    );
    std::ptr::write_unaligned(job_id, id);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn NetrJobDel(
    _server_name: LPCWSTR,
    min_job_id: u32,
    max_job_id: u32,
) -> u32 {
    if min_job_id > max_job_id {
        return ERROR_INVALID_PARAMETER;
    }
    let mut store = mstask_store().lock().unwrap_or_else(|e| e.into_inner());
    let before = store.at_jobs.len();
    store
        .at_jobs
        .retain(|&id, _| id < min_job_id || id > max_job_id);
    if store.at_jobs.len() < before {
        ERROR_SUCCESS
    } else {
        APE_AT_ID_NOT_FOUND
    }
}

pub unsafe extern "win64" fn NetrJobEnum(
    _server_name: LPCWSTR,
    container: *mut AT_ENUM_CONTAINER,
    _max_length: u32,
    total_entries: *mut u32,
    resume_handle: *mut u32,
) -> u32 {
    if container.is_null() || total_entries.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let jobs: Vec<AtJobRecord> = mstask_store()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .at_jobs
        .values()
        .cloned()
        .collect();
    let count = jobs.len();
    std::ptr::write_unaligned(total_entries, count as u32);
    if !resume_handle.is_null() {
        std::ptr::write_unaligned(resume_handle, 0);
    }
    if count == 0 {
        std::ptr::write_unaligned(
            container,
            AT_ENUM_CONTAINER {
                EntriesRead: 0,
                _pad: 0,
                Buffer: std::ptr::null_mut(),
            },
        );
        return ERROR_SUCCESS;
    }
    let arr_bytes = count * std::mem::size_of::<AT_ENUM>();
    let str_bytes: usize = jobs
        .iter()
        .map(|j| (j.command.encode_utf16().count() + 1) * 2)
        .sum();
    let mem = crate::heap::alloc(arr_bytes + str_bytes, true) as *mut u8;
    if mem.is_null() {
        return ERROR_NOT_ENOUGH_MEMORY;
    }
    let entries = mem as *mut AT_ENUM;
    let mut str_off = arr_bytes;
    for (i, j) in jobs.iter().enumerate() {
        let cmd_ptr = mem.add(str_off) as *mut u16;
        let cap = j.command.encode_utf16().count() + 1;
        write_wide_z(cmd_ptr, cap, &j.command);
        str_off += cap * 2;
        std::ptr::write_unaligned(
            entries.add(i),
            AT_ENUM {
                JobId: j.job_id,
                _pad0: 0,
                JobTime: j.job_time,
                DaysOfMonth: j.days_of_month,
                DaysOfWeek: j.days_of_week,
                Flags: j.flags,
                _pad1: 0,
                Command: cmd_ptr,
            },
        );
    }
    std::ptr::write_unaligned(
        container,
        AT_ENUM_CONTAINER {
            EntriesRead: count as u32,
            _pad: 0,
            Buffer: entries,
        },
    );
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn NetrJobGetInfo(
    _server_name: LPCWSTR,
    job_id: u32,
    info_out: *mut *mut AT_INFO,
) -> u32 {
    if info_out.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    std::ptr::write_unaligned(info_out, std::ptr::null_mut());
    let rec = mstask_store()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .at_jobs
        .get(&job_id)
        .cloned();
    let Some(j) = rec else {
        return APE_AT_ID_NOT_FOUND;
    };
    let cap = j.command.encode_utf16().count() + 1;
    let total = std::mem::size_of::<AT_INFO>() + cap * 2;
    let mem = crate::heap::alloc(total, true) as *mut u8;
    if mem.is_null() {
        return ERROR_NOT_ENOUGH_MEMORY;
    }
    let cmd_ptr = mem.add(std::mem::size_of::<AT_INFO>()) as *mut u16;
    write_wide_z(cmd_ptr, cap, &j.command);
    std::ptr::write_unaligned(
        mem as *mut AT_INFO,
        AT_INFO {
            JobTime: j.job_time,
            DaysOfMonth: j.days_of_month,
            DaysOfWeek: j.days_of_week,
            Flags: j.flags,
            _pad: 0,
            Command: cmd_ptr,
        },
    );
    std::ptr::write_unaligned(info_out, mem as *mut AT_INFO);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn ConvertAtJobsToTasks() -> HRESULT {
    let mut st = mstask_store().lock().unwrap_or_else(|e| e.into_inner());
    let jobs: Vec<AtJobRecord> = st.at_jobs.values().cloned().collect();
    for job in jobs {
        let name = format!("At{}.job", job.job_id);
        let key = name.to_ascii_lowercase();
        let total_mins = (job.job_time / 60_000) % (24 * 60);
        let trigger = TASK_TRIGGER {
            wStartHour: (total_mins / 60) as u16,
            wStartMinute: (total_mins % 60) as u16,
            TriggerType: if job.days_of_month != 0 {
                3 // TASK_TIME_TRIGGER_MONTHLYDATE
            } else if job.days_of_week != 0 {
                2 // TASK_TIME_TRIGGER_WEEKLY
            } else if job.flags & 0x01 != 0 {
                1 // TASK_TIME_TRIGGER_DAILY (JOB_RUN_PERIODICALLY)
            } else {
                0 // TASK_TIME_TRIGGER_ONCE
            },
            ..TASK_TRIGGER::default()
        };
        let mut data = TaskData::new(name);
        data.application_name = job.command;
        data.comment = format!("Converted from guest AT job {}", job.job_id);
        data.triggers.push(trigger);
        st.tasks.entry(key).or_insert_with(|| Arc::new(Mutex::new(data)));
    }
    S_OK
}

pub unsafe extern "win64" fn GetNetScheduleAccountInformation(
    _server: LPCWSTR,
    _cc_account: u32,
    _account: LPWSTR,
) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn SetNetScheduleAccountInformation(
    _server: LPCWSTR,
    _account: LPCWSTR,
    _password: LPCWSTR,
) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn SAGetAccountInformation(
    _server: LPCWSTR,
    _job: LPCWSTR,
    _cc_account: u32,
    _account: LPWSTR,
) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn SAGetNSAccountInformation(
    _server: LPCWSTR,
    _cc_account: u32,
    _account: LPWSTR,
) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn SASetAccountInformation(
    _server: LPCWSTR,
    _job: LPCWSTR,
    _account: LPCWSTR,
    _password: LPCWSTR,
    _flags: u32,
) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn SASetNSAccountInformation(
    _server: LPCWSTR,
    _account: LPCWSTR,
    _password: LPCWSTR,
) -> HRESULT {
    E_NOTIMPL
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_qi, com_call_release};
    use crate::misc::ole32::CoTaskMemFree;
    use crate::strings::read_wide_z;

    #[test]
    fn task_scheduler_v1_and_at_jobs_roundtrip() {
        unsafe {
            let mut cf: *mut c_void = std::ptr::null_mut();
            assert_eq!(DllGetClassObject(&CLSID_CTaskScheduler, &IID_IClassFactory, &mut cf), S_OK);
            let mut sched_p: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                cf_create_instance(
                    cf as *mut ComObj<MsTaskFactory>,
                    std::ptr::null_mut(),
                    &IID_ITaskScheduler,
                    &mut sched_p
                ),
                S_OK
            );
            let sched = sched_p as *mut ComObj<TaskSchedulerInner>;

            let jname = to_wide_z("MsTaskUnitJob");
            let mut task_p: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                ts_new_work_item(sched, jname.as_ptr(), &CLSID_CTask, &IID_ITask, &mut task_p),
                S_OK
            );
            let app = to_wide_z("C:\\Windows\\notepad.exe");
            assert_eq!(task_set_app_name(task_p, app.as_ptr()), S_OK);

            // Create trigger and persist via IPersistFile::Save
            let mut tidx = 0u16;
            let mut trig_p: *mut c_void = std::ptr::null_mut();
            assert_eq!(task_create_trigger(task_p, &mut tidx, &mut trig_p), S_OK);
            assert_eq!(tidx, 0);
            assert_eq!(com_call_release(trig_p), 0);

            let mut pf_p: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(task_p, &IID_IPersistFile, &mut pf_p), S_OK);
            assert_eq!(pf_save(pf_p, std::ptr::null(), FALSE), S_OK);

            // AddWorkItem must reject non-ITask COM pointers (e.g. IPersistFile* or foreign vtable).
            let bad_name = to_wide_z("MsTaskBadWorkItem");
            assert_eq!(ts_add_work_item(sched, bad_name.as_ptr(), pf_p), E_INVALIDARG);
            let fake_vtbl: [usize; 3] = [0, 0, 0];
            let mut fake_obj: *const usize = fake_vtbl.as_ptr();
            assert_eq!(
                ts_add_work_item(sched, bad_name.as_ptr(), (&mut fake_obj as *mut *const usize) as *mut c_void),
                E_INVALIDARG
            );
            // Valid ITask* succeeds.
            let added_name = to_wide_z("MsTaskAddedItem");
            assert_eq!(ts_add_work_item(sched, added_name.as_ptr(), task_p), S_OK);
            assert_eq!(ts_delete(sched, added_name.as_ptr()), S_OK);

            // Activate persisted job and read application name back
            let mut act_p: *mut c_void = std::ptr::null_mut();
            assert_eq!(ts_activate(sched, jname.as_ptr(), &IID_ITask, &mut act_p), S_OK);
            let mut got_app: LPWSTR = std::ptr::null_mut();
            assert_eq!(task_get_app_name(act_p, &mut got_app), S_OK);
            assert_eq!(read_wide_z(got_app, 256), "C:\\Windows\\notepad.exe");
            CoTaskMemFree(got_app as *mut c_void);

            assert_eq!(ts_delete(sched, jname.as_ptr()), S_OK);
            assert_eq!(com_call_release(act_p), 0);
            assert_eq!(com_call_release(pf_p), 1);
            assert_eq!(com_call_release(task_p), 0);
            assert_eq!(com_call_release(sched_p), 0);
            assert_eq!(com_call_release(cf), 0);

            // AT job add / get / enum / del
            let cmd = to_wide_z("echo hi");
            let info = AT_INFO {
                JobTime: 3_600_000,
                DaysOfMonth: 0,
                DaysOfWeek: 0,
                Flags: 0,
                _pad: 0,
                Command: cmd.as_ptr() as *mut u16,
            };
            let mut jid = 0u32;
            assert_eq!(NetrJobAdd(std::ptr::null(), &info, &mut jid), ERROR_SUCCESS);
            assert!(jid >= 1);

            let mut got_info: *mut AT_INFO = std::ptr::null_mut();
            assert_eq!(NetrJobGetInfo(std::ptr::null(), jid, &mut got_info), ERROR_SUCCESS);
            assert!(!got_info.is_null());
            assert_eq!(read_wide_z((*got_info).Command, 64), "echo hi");
            crate::heap::free(got_info as *mut c_void);

            let mut cont = AT_ENUM_CONTAINER {
                EntriesRead: 0,
                _pad: 0,
                Buffer: std::ptr::null_mut(),
            };
            let mut total = 0u32;
            assert_eq!(
                NetrJobEnum(std::ptr::null(), &mut cont, u32::MAX, &mut total, std::ptr::null_mut()),
                ERROR_SUCCESS
            );
            assert!(cont.EntriesRead >= 1);
            crate::heap::free(cont.Buffer as *mut c_void);

            assert_eq!(NetrJobDel(std::ptr::null(), jid, jid), ERROR_SUCCESS);
            assert_eq!(NetrJobDel(std::ptr::null(), jid, jid), APE_AT_ID_NOT_FOUND);
        }
    }

    #[test]
    fn convert_at_jobs_to_tasks_migrates_guest_jobs_and_account_exports_stay_stubs() {
        let ptr = crate::lookup("mstask.dll", "_ConvertAtJobsToTasks@0")
            .expect("missing _ConvertAtJobsToTasks@0");
        assert_eq!(ptr, ConvertAtJobsToTasks as *const ());
        assert!(!crate::is_wine_stub(ptr));

        for blocked in [
            "_GetNetScheduleAccountInformation@12",
            "_SAGetAccountInformation@16",
            "_SAGetNSAccountInformation@12",
            "_SASetAccountInformation@20",
            "_SASetNSAccountInformation@12",
            "_SetNetScheduleAccountInformation@12",
        ] {
            let stub = crate::lookup("mstask.dll", blocked).expect(blocked);
            assert!(crate::is_wine_stub(stub), "{blocked} must remain wine stub");
        }

        unsafe {
            let cmd = to_wide_z("C:\\Guest\\sync.exe");
            let info = AT_INFO {
                JobTime: (9 * 60 + 30) * 60_000, // 09:30
                DaysOfMonth: 0,
                DaysOfWeek: 0x02,
                Flags: 0x01,
                _pad: 0,
                Command: cmd.as_ptr() as *mut u16,
            };
            let mut jid = 0u32;
            assert_eq!(NetrJobAdd(std::ptr::null(), &info, &mut jid), ERROR_SUCCESS);
            assert_eq!(ConvertAtJobsToTasks(), S_OK);

            let key = format!("at{jid}.job");
            let task = {
                let st = mstask_store().lock().unwrap_or_else(|e| e.into_inner());
                st.tasks.get(&key).cloned().expect("converted task missing")
            };
            {
                let d = task.lock().unwrap_or_else(|e| e.into_inner());
                assert_eq!(d.application_name, "C:\\Guest\\sync.exe");
                assert_eq!(d.triggers.len(), 1);
                assert_eq!(d.triggers[0].wStartHour, 9);
                assert_eq!(d.triggers[0].wStartMinute, 30);
                assert_eq!(d.triggers[0].TriggerType, 2);
            }

            // Cleanup guest state.
            let _ = NetrJobDel(std::ptr::null(), jid, jid);
            mstask_store()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .tasks
                .remove(&key);
        }
    }
}
