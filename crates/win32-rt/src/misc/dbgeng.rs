// Ported from Wine 11.23 dlls/dbgeng/ (LGPL-2.1-or-later)
//! `dbgeng.dll`: Windows Debugger Engine COM runtime.
//!
//! Implements `DebugCreate`, `DebugCreateEx`, `DebugConnect`, `DebugConnectWide`, and
//! `DebugExtensionInitialize`, backed by a multi-interface COM client exposing
//! `IDebugClient`..`IDebugClient7`, `IDebugDataSpaces`, `IDebugSymbols`..`IDebugSymbols3`,
//! `IDebugControl`..`IDebugControl4`, `IDebugAdvanced`..`IDebugAdvanced3`, and
//! `IDebugSystemObjects`.

use std::ffi::c_void;
use std::mem::offset_of;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use crate::com::{
    com_call_add_ref, com_call_release, guid, read_guid, register_vtable_once, write_null_out,
    Guid, IID_IUnknown,
};
use crate::strings::{
    from_ansi_opt, from_wide_opt, read_ansi_z_opt, read_wide_z_opt, write_ansi_z, write_wide_z,
};
use crate::teb::set_last_error;
use crate::types::err::*;
use crate::types::*;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// Constants & IIDs (dbgeng.h)
// ---------------------------------------------------------------------------

const E_UNEXPECTED: HRESULT = 0x8000_FFFFu32 as i32;

pub const IID_IDebugClient: Guid = guid("27fe5639-8407-4f47-8364-ee118fb08ac8");
pub const IID_IDebugClient2: Guid = guid("edbed635-372e-4dab-bbfe-ed0d2f63be81");
pub const IID_IDebugClient3: Guid = guid("dd492d7f-71b8-4ad6-a8dc-1c887479ff91");
pub const IID_IDebugClient4: Guid = guid("ca83c3de-5089-4cf8-93c8-d892387f2a5e");
pub const IID_IDebugClient5: Guid = guid("e3acb9d7-7ec2-4f0c-a0da-e81e0cbbe628");
pub const IID_IDebugClient6: Guid = guid("fd28b4c5-c498-4686-a28e-62cad2154eb3");
pub const IID_IDebugClient7: Guid = guid("13586be3-542e-481e-b1f2-8497ba74f9a9");

pub const IID_IDebugDataSpaces: Guid = guid("88f7dfab-3ea7-4c3a-aefb-c4e8106173aa");
pub const IID_IDebugDataSpaces2: Guid = guid("7a5e852f-96e9-468f-ac1b-0b3addc4a049");

pub const IID_IDebugSymbols: Guid = guid("8c31e98c-983a-48a5-9016-6fe5d667a950");
pub const IID_IDebugSymbols2: Guid = guid("3a707211-afdd-4495-ad4f-56fecdf8163f");
pub const IID_IDebugSymbols3: Guid = guid("f02fbecc-50ac-4f36-9ad9-c975e8f32ff8");

pub const IID_IDebugControl: Guid = guid("5182e668-105e-416e-ad92-24ef800424ba");
pub const IID_IDebugControl2: Guid = guid("d4366723-44df-4bed-8c7e-4c05424f4588");
pub const IID_IDebugControl3: Guid = guid("7df74a86-b03f-407f-90ab-a20dadcead08");
pub const IID_IDebugControl4: Guid = guid("94e60ce9-9b41-4b19-9fc0-6d9eb35272b3");

pub const IID_IDebugAdvanced: Guid = guid("f2df5f53-071f-47bd-9de6-5734c3fed689");
pub const IID_IDebugAdvanced2: Guid = guid("716d14c9-119b-4ba5-af1f-0890e672416a");
pub const IID_IDebugAdvanced3: Guid = guid("cba4abb4-84c4-444d-87ca-a04e13286739");

pub const IID_IDebugSystemObjects: Guid = guid("6b86fe2c-2c4f-4f0c-9da2-174311acc327");
pub const IID_IDebugSystemObjects2: Guid = guid("0ae9f5ff-1852-4679-b055-494bee6407ee");
pub const IID_IDebugSystemObjects3: Guid = guid("e9676e2f-e286-4ea3-b0f9-dfe5d9fc330e");

pub const DEBUG_ENGOPT_ALL: u32 = 0x01ef_ffff;

pub const DEBUG_ATTACH_DEFAULT: u32 = 0x0000_0000;
pub const DEBUG_ATTACH_NONINVASIVE: u32 = 0x0000_0001;
pub const DEBUG_ATTACH_NONINVASIVE_NO_SUSPEND: u32 = 0x0000_0004;

pub const DEBUG_CLASS_UNINITIALIZED: u32 = 0;
pub const DEBUG_CLASS_USER_WINDOWS: u32 = 2;
pub const DEBUG_USER_WINDOWS_PROCESS: u32 = 0;

pub const DEBUG_MODNAME_IMAGE: u32 = 0;
pub const DEBUG_MODNAME_MODULE: u32 = 1;
pub const DEBUG_MODNAME_LOADED_IMAGE: u32 = 2;
pub const DEBUG_MODNAME_SYMBOL_FILE: u32 = 3;
pub const DEBUG_MODNAME_MAPPED_IMAGE: u32 = 4;

pub const DEBUG_INVALID_OFFSET: u64 = u64::MAX;
pub const DEBUG_ANY_ID: u32 = 0xFFFF_FFFF;

pub const DEBUG_STATUS_NO_DEBUGGEE: u32 = 7;
pub const DEBUG_STATUS_BREAK: u32 = 6;

const IMAGE_FILE_MACHINE_I386: u32 = 0x014c;
const IMAGE_FILE_MACHINE_ARMNT: u32 = 0x01c4;
const IMAGE_FILE_MACHINE_IA64: u32 = 0x0200;
const IMAGE_FILE_MACHINE_AMD64: u32 = 0x8664;
const IMAGE_FILE_MACHINE_ARM64: u32 = 0xaa64;

const IMAGE_DOS_SIGNATURE: u16 = 0x5A4D;
const IMAGE_NT_SIGNATURE: u32 = 0x0000_4550;

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct DEBUG_MODULE_PARAMETERS {
    pub Base: u64,
    pub Size: u32,
    pub TimeDateStamp: u32,
    pub Checksum: u32,
    pub Flags: u32,
    pub SymbolType: u32,
    pub ImageNameSize: u32,
    pub ModuleNameSize: u32,
    pub LoadedImageNameSize: u32,
    pub SymbolFileNameSize: u32,
    pub MappedImageNameSize: u32,
    pub Reserved: [u64; 2],
}
const _: () = assert!(std::mem::size_of::<DEBUG_MODULE_PARAMETERS>() == 64);

// ---------------------------------------------------------------------------
// Internal target/module state
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct ModuleEntry {
    params: DEBUG_MODULE_PARAMETERS,
    image_name: String,
    module_name: String,
    symbol_file: String,
    synthetic: bool,
}

#[derive(Clone)]
struct TargetProcess {
    pid: u32,
    attach_flags: u32,
    attached: bool,
    cpu_type: u32,
    modules_initialized: bool,
    modules: Vec<ModuleEntry>,
}

/// Reference-counted ownership guard for a stored COM callback interface pointer.
///
/// Cloning `Arc<RetainedCom>` under `state.lock()` keeps the COM object alive after unlocking
/// without calling `AddRef`/`Release` while holding the mutex, preventing concurrent UAF races
/// between `Get*Callbacks*`, `Set*Callbacks*`, and final `Release`.
struct RetainedCom(usize);

impl RetainedCom {
    /// AddRef `ptr` (outside any mutex) and return a guard owning that reference.
    unsafe fn retain(ptr: *mut c_void) -> Arc<Self> {
        com_call_add_ref(ptr);
        Arc::new(Self(ptr as usize))
    }

    fn as_ptr(&self) -> *mut c_void {
        self.0 as *mut c_void
    }
}

impl Drop for RetainedCom {
    fn drop(&mut self) {
        if self.0 != 0 {
            unsafe { com_call_release(self.0 as *mut c_void) };
        }
    }
}

struct DebugClientState {
    engine_options: u32,
    process_options: u32,
    symbol_options: u32,
    type_options: u32,
    output_mask: u32,
    output_width: u32,
    radix: u32,
    code_level: u32,
    expr_syntax: u32,
    log_mask: u32,
    interrupt_timeout: u32,
    interrupt_flags: u32,
    execution_status: u32,
    effective_processor: u32,
    symbol_path: String,
    image_path: String,
    source_path: String,
    output_prefix_stack: Vec<String>,
    quit_lock_string: String,
    targets: Vec<TargetProcess>,
    current_target: usize,
    event_callbacks: Option<Arc<RetainedCom>>,
    event_callbacks_wide: Option<Arc<RetainedCom>>,
    output_callbacks: Option<Arc<RetainedCom>>,
    output_callbacks_wide: Option<Arc<RetainedCom>>,
    input_callbacks: Option<Arc<RetainedCom>>,
}

impl Default for DebugClientState {
    fn default() -> Self {
        Self {
            engine_options: 0,
            process_options: 0,
            symbol_options: 0,
            type_options: 0,
            output_mask: 0xFFFF_FFFF,
            output_width: 80,
            radix: 16,
            code_level: 1,
            expr_syntax: 0,
            log_mask: 0,
            interrupt_timeout: 0,
            interrupt_flags: 0,
            execution_status: DEBUG_STATUS_NO_DEBUGGEE,
            effective_processor: IMAGE_FILE_MACHINE_AMD64,
            symbol_path: String::new(),
            image_path: String::new(),
            source_path: String::new(),
            output_prefix_stack: Vec::new(),
            quit_lock_string: String::new(),
            targets: Vec::new(),
            current_target: 0,
            event_callbacks: None,
            event_callbacks_wide: None,
            output_callbacks: None,
            output_callbacks_wide: None,
            input_callbacks: None,
        }
    }
}

#[repr(C)]
struct DebugClientObj {
    client_vtbl: *const usize,
    dataspaces_vtbl: *const usize,
    symbols_vtbl: *const usize,
    control_vtbl: *const usize,
    advanced_vtbl: *const usize,
    sysobj_vtbl: *const usize,
    refs: AtomicU32,
    state: Mutex<DebugClientState>,
}

fn current_pid() -> u32 {
    std::process::id()
}

fn current_tid() -> u32 {
    crate::teb::current_tid()
}

fn basename_no_ext(path: &str) -> String {
    let fname = path.rsplit(['\\', '/']).next().unwrap_or(path);
    match fname.rfind('.') {
        Some(dot) if dot > 0 => fname[..dot].to_string(),
        _ => fname.to_string(),
    }
}

fn probe_pe_header(base: u64) -> (u32, u32, u32) {
    // Returns (machine, timedatestamp, checksum)
    let mut dos = [0u8; 0x40];
    if !crate::crash::safe_read(base, &mut dos) {
        return (IMAGE_FILE_MACHINE_AMD64, 0, 0);
    }
    if u16::from_le_bytes([dos[0], dos[1]]) != IMAGE_DOS_SIGNATURE {
        return (IMAGE_FILE_MACHINE_AMD64, 0, 0);
    }
    let lfanew = i32::from_le_bytes([dos[0x3c], dos[0x3d], dos[0x3e], dos[0x3f]]);
    if lfanew <= 0 || lfanew > 0x0100_0000 {
        return (IMAGE_FILE_MACHINE_AMD64, 0, 0);
    }
    let Some(nt_va) = base.checked_add(lfanew as u64) else {
        return (IMAGE_FILE_MACHINE_AMD64, 0, 0);
    };
    let mut nt = [0u8; 0x60];
    if !crate::crash::safe_read(nt_va, &mut nt) {
        return (IMAGE_FILE_MACHINE_AMD64, 0, 0);
    }
    if u32::from_le_bytes([nt[0], nt[1], nt[2], nt[3]]) != IMAGE_NT_SIGNATURE {
        return (IMAGE_FILE_MACHINE_AMD64, 0, 0);
    }
    let machine = u16::from_le_bytes([nt[4], nt[5]]) as u32;
    let timestamp = u32::from_le_bytes([nt[12], nt[13], nt[14], nt[15]]);
    let checksum = u32::from_le_bytes([nt[0x58], nt[0x59], nt[0x5a], nt[0x5b]]);
    (machine, timestamp, checksum)
}

fn init_target_modules(target: &mut TargetProcess) -> HRESULT {
    if target.modules_initialized {
        return S_OK;
    }
    if !target.attached {
        return E_UNEXPECTED;
    }
    if let Some(loader) = crate::try_loader() {
        for (base, size, image_name) in loader.loaded_modules() {
            let base_u64 = base as u64;
            let (machine, timestamp, checksum) = probe_pe_header(base_u64);
            if target.modules.is_empty() && machine != 0 {
                target.cpu_type = machine;
            }
            let module_name = basename_no_ext(&image_name);
            let params = DEBUG_MODULE_PARAMETERS {
                Base: base_u64,
                Size: size,
                TimeDateStamp: timestamp,
                Checksum: checksum,
                Flags: 0,
                SymbolType: 0,
                ImageNameSize: (image_name.len() + 1) as u32,
                ModuleNameSize: (module_name.len() + 1) as u32,
                LoadedImageNameSize: (image_name.len() + 1) as u32,
                SymbolFileNameSize: 1,
                MappedImageNameSize: (image_name.len() + 1) as u32,
                Reserved: [0; 2],
            };
            target.modules.push(ModuleEntry {
                params,
                image_name,
                module_name,
                symbol_file: String::new(),
                synthetic: false,
            });
        }
    }
    if target.cpu_type == 0 {
        target.cpu_type = IMAGE_FILE_MACHINE_AMD64;
    }
    target.modules_initialized = true;
    S_OK
}

unsafe fn return_ansi_string(
    s: &str,
    buf: LPSTR,
    buf_size: u32,
    out_size: *mut u32,
) -> HRESULT {
    let bytes = s.as_bytes();
    let needed = bytes.len() + 1;
    if !out_size.is_null() {
        std::ptr::write_unaligned(out_size, needed as u32);
    }
    if !buf.is_null() && buf_size > 0 {
        write_ansi_z(buf, buf_size as usize, s);
    }
    if (bytes.len() as u32) < buf_size {
        S_OK
    } else {
        S_FALSE
    }
}

unsafe fn return_wide_string(
    s: &str,
    buf: LPWSTR,
    buf_size: u32,
    out_size: *mut u32,
) -> HRESULT {
    let units: Vec<u16> = s.encode_utf16().collect();
    let needed = units.len() + 1;
    if !out_size.is_null() {
        std::ptr::write_unaligned(out_size, needed as u32);
    }
    if !buf.is_null() && buf_size > 0 {
        write_wide_z(buf, buf_size as usize, s);
    }
    if (units.len() as u32) < buf_size {
        S_OK
    } else {
        S_FALSE
    }
}

// ---------------------------------------------------------------------------
// Multi-interface pointer recovery + shared IUnknown
// ---------------------------------------------------------------------------

#[inline]
unsafe fn obj_from_offset(iface: *mut c_void, off: usize) -> Option<*mut DebugClientObj> {
    if iface.is_null() {
        None
    } else {
        Some((iface as *mut u8).sub(off) as *mut DebugClientObj)
    }
}

#[inline]
unsafe fn obj_from_client(iface: *mut c_void) -> Option<*mut DebugClientObj> {
    obj_from_offset(iface, offset_of!(DebugClientObj, client_vtbl))
}

#[inline]
unsafe fn obj_from_dataspaces(iface: *mut c_void) -> Option<*mut DebugClientObj> {
    obj_from_offset(iface, offset_of!(DebugClientObj, dataspaces_vtbl))
}

#[inline]
unsafe fn obj_from_symbols(iface: *mut c_void) -> Option<*mut DebugClientObj> {
    obj_from_offset(iface, offset_of!(DebugClientObj, symbols_vtbl))
}

#[inline]
unsafe fn obj_from_control(iface: *mut c_void) -> Option<*mut DebugClientObj> {
    obj_from_offset(iface, offset_of!(DebugClientObj, control_vtbl))
}

#[inline]
unsafe fn obj_from_advanced(iface: *mut c_void) -> Option<*mut DebugClientObj> {
    obj_from_offset(iface, offset_of!(DebugClientObj, advanced_vtbl))
}

#[inline]
unsafe fn obj_from_sysobj(iface: *mut c_void) -> Option<*mut DebugClientObj> {
    obj_from_offset(iface, offset_of!(DebugClientObj, sysobj_vtbl))
}

unsafe fn client_qi_impl(
    obj: *mut DebugClientObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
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
    let iface_ptr: *mut c_void = if iid == IID_IUnknown
        || iid == IID_IDebugClient
        || iid == IID_IDebugClient2
        || iid == IID_IDebugClient3
        || iid == IID_IDebugClient4
        || iid == IID_IDebugClient5
        || iid == IID_IDebugClient6
        || iid == IID_IDebugClient7
    {
        &raw mut (*obj).client_vtbl as *mut c_void
    } else if iid == IID_IDebugDataSpaces || iid == IID_IDebugDataSpaces2 {
        &raw mut (*obj).dataspaces_vtbl as *mut c_void
    } else if iid == IID_IDebugSymbols || iid == IID_IDebugSymbols2 || iid == IID_IDebugSymbols3 {
        &raw mut (*obj).symbols_vtbl as *mut c_void
    } else if iid == IID_IDebugControl
        || iid == IID_IDebugControl2
        || iid == IID_IDebugControl3
        || iid == IID_IDebugControl4
    {
        &raw mut (*obj).control_vtbl as *mut c_void
    } else if iid == IID_IDebugAdvanced
        || iid == IID_IDebugAdvanced2
        || iid == IID_IDebugAdvanced3
    {
        &raw mut (*obj).advanced_vtbl as *mut c_void
    } else if iid == IID_IDebugSystemObjects
        || iid == IID_IDebugSystemObjects2
        || iid == IID_IDebugSystemObjects3
    {
        &raw mut (*obj).sysobj_vtbl as *mut c_void
    } else {
        crate::com::warn_qi_failed_once("dbgeng::DebugClient", &iid);
        return E_NOINTERFACE;
    };
    (*obj).refs.fetch_add(1, Ordering::AcqRel);
    std::ptr::write_unaligned(ppv, iface_ptr);
    S_OK
}

unsafe fn client_addref_impl(obj: *mut DebugClientObj) -> u32 {
    if obj.is_null() {
        return 0;
    }
    (*obj).refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe fn client_release_impl(obj: *mut DebugClientObj) -> u32 {
    if obj.is_null() {
        return 0;
    }
    let prev = (*obj).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        let boxed = Box::from_raw(obj);
        let cbs: [Option<Arc<RetainedCom>>; 5] = {
            let mut st = boxed.state.lock().unwrap_or_else(|e| e.into_inner());
            let list = [
                st.event_callbacks.take(),
                st.event_callbacks_wide.take(),
                st.output_callbacks.take(),
                st.output_callbacks_wide.take(),
                st.input_callbacks.take(),
            ];
            st.targets.clear();
            list
        };
        drop(boxed);
        // Release external COM callbacks after dropping locks & object.
        drop(cbs);
        0
    } else {
        prev - 1
    }
}

unsafe fn create_debug_client_obj(
    riid: *const Guid,
    initial_engine_opts: u32,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    if riid.is_null() {
        return E_POINTER;
    }
    let obj = Box::into_raw(Box::new(DebugClientObj {
        client_vtbl: client_vtbl(),
        dataspaces_vtbl: dataspaces_vtbl(),
        symbols_vtbl: symbols_vtbl(),
        control_vtbl: control_vtbl(),
        advanced_vtbl: advanced_vtbl(),
        sysobj_vtbl: sysobj_vtbl(),
        refs: AtomicU32::new(1),
        state: Mutex::new(DebugClientState {
            engine_options: initial_engine_opts,
            ..DebugClientState::default()
        }),
    }));
    let hr = client_qi_impl(obj, riid, ppv);
    client_release_impl(obj);
    hr
}

// Generic E_NOTIMPL COM method slot used for unimplemented vtable entries.
unsafe extern "win64" fn method_not_impl(_this: *mut c_void) -> HRESULT {
    E_NOTIMPL
}

// ---------------------------------------------------------------------------
// IDebugClient7 (97 slots)
// ---------------------------------------------------------------------------

unsafe extern "win64" fn dc_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let Some(obj) = obj_from_client(this) else {
        write_null_out(ppv);
        return E_INVALIDARG;
    };
    client_qi_impl(obj, riid, ppv)
}

unsafe extern "win64" fn dc_addref(this: *mut c_void) -> u32 {
    obj_from_client(this).map_or(0, |o| client_addref_impl(o))
}

unsafe extern "win64" fn dc_release(this: *mut c_void) -> u32 {
    obj_from_client(this).map_or(0, |o| client_release_impl(o))
}

unsafe extern "win64" fn dc_get_running_process_system_ids(
    this: *mut c_void,
    server: u64,
    ids: *mut u32,
    count: u32,
    actual_count: *mut u32,
) -> HRESULT {
    if obj_from_client(this).is_none() {
        return E_INVALIDARG;
    }
    if server != 0 {
        return E_NOTIMPL;
    }
    if !actual_count.is_null() {
        std::ptr::write_unaligned(actual_count, 1);
    }
    if !ids.is_null() && count >= 1 {
        std::ptr::write_unaligned(ids, current_pid());
        S_OK
    } else if count == 0 {
        S_FALSE
    } else {
        E_INVALIDARG
    }
}

unsafe extern "win64" fn dc_attach_process(
    this: *mut c_void,
    server: u64,
    pid: u32,
    flags: u32,
) -> HRESULT {
    let Some(obj) = obj_from_client(this) else {
        return E_INVALIDARG;
    };
    if server != 0 {
        return E_NOTIMPL;
    }
    let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    st.targets.insert(
        0,
        TargetProcess {
            pid,
            attach_flags: flags,
            attached: false,
            cpu_type: 0,
            modules_initialized: false,
            modules: Vec::new(),
        },
    );
    st.current_target = 0;
    S_OK
}

unsafe extern "win64" fn dc_get_process_options(this: *mut c_void, options: *mut u32) -> HRESULT {
    let Some(obj) = obj_from_client(this) else {
        return E_INVALIDARG;
    };
    if options.is_null() {
        return E_POINTER;
    }
    let st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(options, st.process_options);
    S_OK
}

unsafe extern "win64" fn dc_add_process_options(this: *mut c_void, options: u32) -> HRESULT {
    let Some(obj) = obj_from_client(this) else {
        return E_INVALIDARG;
    };
    let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    st.process_options |= options;
    S_OK
}

unsafe extern "win64" fn dc_remove_process_options(this: *mut c_void, options: u32) -> HRESULT {
    let Some(obj) = obj_from_client(this) else {
        return E_INVALIDARG;
    };
    let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    st.process_options &= !options;
    S_OK
}

unsafe extern "win64" fn dc_set_process_options(this: *mut c_void, options: u32) -> HRESULT {
    let Some(obj) = obj_from_client(this) else {
        return E_INVALIDARG;
    };
    let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    st.process_options = options;
    S_OK
}

unsafe extern "win64" fn dc_detach_processes(this: *mut c_void) -> HRESULT {
    let Some(obj) = obj_from_client(this) else {
        return E_INVALIDARG;
    };
    let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    for t in &mut st.targets {
        t.attached = false;
    }
    st.execution_status = DEBUG_STATUS_NO_DEBUGGEE;
    S_OK
}

unsafe extern "win64" fn dc_end_session(this: *mut c_void, _flags: u32) -> HRESULT {
    let Some(obj) = obj_from_client(this) else {
        return E_INVALIDARG;
    };
    let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    st.targets.clear();
    st.current_target = 0;
    st.execution_status = DEBUG_STATUS_NO_DEBUGGEE;
    S_OK
}

unsafe extern "win64" fn dc_get_exit_code(this: *mut c_void, code: *mut u32) -> HRESULT {
    let Some(obj) = obj_from_client(this) else {
        return E_INVALIDARG;
    };
    if code.is_null() {
        return E_POINTER;
    }
    let st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    if st.targets.is_empty() {
        return E_UNEXPECTED;
    }
    std::ptr::write_unaligned(code, 259); // STILL_ACTIVE
    S_OK
}

unsafe extern "win64" fn dc_create_client(
    this: *mut c_void,
    client_out: *mut *mut c_void,
) -> HRESULT {
    if obj_from_client(this).is_none() {
        return E_INVALIDARG;
    }
    create_debug_client_obj(&IID_IDebugClient, 0, client_out)
}

unsafe fn get_callback_slot(
    state: &Mutex<DebugClientState>,
    out: *mut *mut c_void,
    select: impl FnOnce(&DebugClientState) -> &Option<Arc<RetainedCom>>,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let retained = {
        let st = state.lock().unwrap_or_else(|e| e.into_inner());
        select(&st).clone()
    };
    if let Some(rc) = retained {
        let ptr = rc.as_ptr();
        com_call_add_ref(ptr);
        drop(rc);
        std::ptr::write_unaligned(out, ptr);
    } else {
        write_null_out(out);
    }
    S_OK
}

unsafe fn set_callback_slot(
    state: &Mutex<DebugClientState>,
    cb: *mut c_void,
    select: impl FnOnce(&mut DebugClientState) -> &mut Option<Arc<RetainedCom>>,
) -> HRESULT {
    let new_rc = if cb.is_null() {
        None
    } else {
        Some(RetainedCom::retain(cb))
    };
    let old_rc = {
        let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::replace(select(&mut st), new_rc)
    };
    drop(old_rc);
    S_OK
}

unsafe extern "win64" fn dc_get_input_callbacks(
    this: *mut c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    let Some(obj) = obj_from_client(this) else {
        return E_INVALIDARG;
    };
    get_callback_slot(&(*obj).state, out, |st| &st.input_callbacks)
}

unsafe extern "win64" fn dc_set_input_callbacks(this: *mut c_void, cb: *mut c_void) -> HRESULT {
    let Some(obj) = obj_from_client(this) else {
        return E_INVALIDARG;
    };
    set_callback_slot(&(*obj).state, cb, |st| &mut st.input_callbacks)
}

unsafe extern "win64" fn dc_get_output_callbacks(
    this: *mut c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    let Some(obj) = obj_from_client(this) else {
        return E_INVALIDARG;
    };
    get_callback_slot(&(*obj).state, out, |st| &st.output_callbacks)
}

unsafe extern "win64" fn dc_set_output_callbacks(this: *mut c_void, cb: *mut c_void) -> HRESULT {
    let Some(obj) = obj_from_client(this) else {
        return E_INVALIDARG;
    };
    set_callback_slot(&(*obj).state, cb, |st| &mut st.output_callbacks)
}

unsafe extern "win64" fn dc_get_output_mask(this: *mut c_void, mask: *mut u32) -> HRESULT {
    let Some(obj) = obj_from_client(this) else {
        return E_INVALIDARG;
    };
    if mask.is_null() {
        return E_POINTER;
    }
    let st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(mask, st.output_mask);
    S_OK
}

unsafe extern "win64" fn dc_set_output_mask(this: *mut c_void, mask: u32) -> HRESULT {
    let Some(obj) = obj_from_client(this) else {
        return E_INVALIDARG;
    };
    let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    st.output_mask = mask;
    S_OK
}

unsafe extern "win64" fn dc_get_output_width(this: *mut c_void, cols: *mut u32) -> HRESULT {
    let Some(obj) = obj_from_client(this) else {
        return E_INVALIDARG;
    };
    if cols.is_null() {
        return E_POINTER;
    }
    let st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(cols, st.output_width);
    S_OK
}

unsafe extern "win64" fn dc_set_output_width(this: *mut c_void, cols: u32) -> HRESULT {
    let Some(obj) = obj_from_client(this) else {
        return E_INVALIDARG;
    };
    let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    st.output_width = cols;
    S_OK
}

unsafe extern "win64" fn dc_get_output_line_prefix(
    this: *mut c_void,
    buf: LPSTR,
    buf_size: u32,
    prefix_size: *mut u32,
) -> HRESULT {
    let Some(obj) = obj_from_client(this) else {
        return E_INVALIDARG;
    };
    let s = {
        let st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
        st.output_prefix_stack.last().cloned().unwrap_or_default()
    };
    return_ansi_string(&s, buf, buf_size, prefix_size)
}

unsafe extern "win64" fn dc_set_output_line_prefix(this: *mut c_void, prefix: LPCSTR) -> HRESULT {
    let Some(obj) = obj_from_client(this) else {
        return E_INVALIDARG;
    };
    let s = from_ansi_opt(prefix).unwrap_or_default();
    let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    st.output_prefix_stack.clear();
    if !s.is_empty() {
        st.output_prefix_stack.push(s);
    }
    S_OK
}

unsafe extern "win64" fn dc_get_identity(
    this: *mut c_void,
    buf: LPSTR,
    buf_size: u32,
    identity_size: *mut u32,
) -> HRESULT {
    if obj_from_client(this).is_none() {
        return E_INVALIDARG;
    }
    return_ansi_string("Host: local", buf, buf_size, identity_size)
}

unsafe extern "win64" fn dc_get_event_callbacks(
    this: *mut c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    let Some(obj) = obj_from_client(this) else {
        return E_INVALIDARG;
    };
    get_callback_slot(&(*obj).state, out, |st| &st.event_callbacks)
}

unsafe extern "win64" fn dc_set_event_callbacks(this: *mut c_void, cb: *mut c_void) -> HRESULT {
    let Some(obj) = obj_from_client(this) else {
        return E_INVALIDARG;
    };
    set_callback_slot(&(*obj).state, cb, |st| &mut st.event_callbacks)
}

unsafe extern "win64" fn dc_flush_callbacks(this: *mut c_void) -> HRESULT {
    if obj_from_client(this).is_none() {
        return E_INVALIDARG;
    }
    S_OK
}

unsafe extern "win64" fn dc_is_kernel_debugger_enabled(this: *mut c_void) -> HRESULT {
    if obj_from_client(this).is_none() {
        return E_INVALIDARG;
    }
    S_FALSE
}

unsafe extern "win64" fn dc_detach_current_process(this: *mut c_void) -> HRESULT {
    let Some(obj) = obj_from_client(this) else {
        return E_INVALIDARG;
    };
    let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    let cur = st.current_target;
    if let Some(t) = st.targets.get_mut(cur) {
        t.attached = false;
        S_OK
    } else {
        E_UNEXPECTED
    }
}

unsafe extern "win64" fn dc_get_number_dump_files(this: *mut c_void, count: *mut u32) -> HRESULT {
    if obj_from_client(this).is_none() {
        return E_INVALIDARG;
    }
    if count.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(count, 0);
    S_OK
}

unsafe extern "win64" fn dc_get_output_callbacks_wide(
    this: *mut c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    let Some(obj) = obj_from_client(this) else {
        return E_INVALIDARG;
    };
    get_callback_slot(&(*obj).state, out, |st| &st.output_callbacks_wide)
}

unsafe extern "win64" fn dc_set_output_callbacks_wide(
    this: *mut c_void,
    cb: *mut c_void,
) -> HRESULT {
    let Some(obj) = obj_from_client(this) else {
        return E_INVALIDARG;
    };
    set_callback_slot(&(*obj).state, cb, |st| &mut st.output_callbacks_wide)
}

unsafe extern "win64" fn dc_get_output_line_prefix_wide(
    this: *mut c_void,
    buf: LPWSTR,
    buf_size: u32,
    prefix_size: *mut u32,
) -> HRESULT {
    let Some(obj) = obj_from_client(this) else {
        return E_INVALIDARG;
    };
    let s = {
        let st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
        st.output_prefix_stack.last().cloned().unwrap_or_default()
    };
    return_wide_string(&s, buf, buf_size, prefix_size)
}

unsafe extern "win64" fn dc_set_output_line_prefix_wide(
    this: *mut c_void,
    prefix: LPCWSTR,
) -> HRESULT {
    let Some(obj) = obj_from_client(this) else {
        return E_INVALIDARG;
    };
    let s = from_wide_opt(prefix).unwrap_or_default();
    let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    st.output_prefix_stack.clear();
    if !s.is_empty() {
        st.output_prefix_stack.push(s);
    }
    S_OK
}

unsafe extern "win64" fn dc_get_identity_wide(
    this: *mut c_void,
    buf: LPWSTR,
    buf_size: u32,
    identity_size: *mut u32,
) -> HRESULT {
    if obj_from_client(this).is_none() {
        return E_INVALIDARG;
    }
    return_wide_string("Host: local", buf, buf_size, identity_size)
}

unsafe extern "win64" fn dc_get_event_callbacks_wide(
    this: *mut c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    let Some(obj) = obj_from_client(this) else {
        return E_INVALIDARG;
    };
    get_callback_slot(&(*obj).state, out, |st| &st.event_callbacks_wide)
}

unsafe extern "win64" fn dc_set_event_callbacks_wide(
    this: *mut c_void,
    cb: *mut c_void,
) -> HRESULT {
    let Some(obj) = obj_from_client(this) else {
        return E_INVALIDARG;
    };
    set_callback_slot(&(*obj).state, cb, |st| &mut st.event_callbacks_wide)
}

unsafe extern "win64" fn dc_push_output_line_prefix(
    this: *mut c_void,
    prefix: LPCSTR,
    handle: *mut u64,
) -> HRESULT {
    let Some(obj) = obj_from_client(this) else {
        return E_INVALIDARG;
    };
    let s = from_ansi_opt(prefix).unwrap_or_default();
    let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    st.output_prefix_stack.push(s);
    let h = st.output_prefix_stack.len() as u64;
    if !handle.is_null() {
        std::ptr::write_unaligned(handle, h);
    }
    S_OK
}

unsafe extern "win64" fn dc_push_output_line_prefix_wide(
    this: *mut c_void,
    prefix: LPCWSTR,
    handle: *mut u64,
) -> HRESULT {
    let Some(obj) = obj_from_client(this) else {
        return E_INVALIDARG;
    };
    let s = from_wide_opt(prefix).unwrap_or_default();
    let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    st.output_prefix_stack.push(s);
    let h = st.output_prefix_stack.len() as u64;
    if !handle.is_null() {
        std::ptr::write_unaligned(handle, h);
    }
    S_OK
}

unsafe extern "win64" fn dc_pop_output_line_prefix(this: *mut c_void, _handle: u64) -> HRESULT {
    let Some(obj) = obj_from_client(this) else {
        return E_INVALIDARG;
    };
    let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    if st.output_prefix_stack.pop().is_some() {
        S_OK
    } else {
        E_INVALIDARG
    }
}

unsafe extern "win64" fn dc_get_number_input_callbacks(
    this: *mut c_void,
    count: *mut u32,
) -> HRESULT {
    let Some(obj) = obj_from_client(this) else {
        return E_INVALIDARG;
    };
    if count.is_null() {
        return E_POINTER;
    }
    let st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(count, u32::from(st.input_callbacks.is_some()));
    S_OK
}

unsafe extern "win64" fn dc_get_number_output_callbacks(
    this: *mut c_void,
    count: *mut u32,
) -> HRESULT {
    let Some(obj) = obj_from_client(this) else {
        return E_INVALIDARG;
    };
    if count.is_null() {
        return E_POINTER;
    }
    let st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    let n = u32::from(st.output_callbacks.is_some())
        + u32::from(st.output_callbacks_wide.is_some());
    std::ptr::write_unaligned(count, n);
    S_OK
}

unsafe extern "win64" fn dc_get_number_event_callbacks(
    this: *mut c_void,
    _event_flags: u32,
    count: *mut u32,
) -> HRESULT {
    let Some(obj) = obj_from_client(this) else {
        return E_INVALIDARG;
    };
    if count.is_null() {
        return E_POINTER;
    }
    let st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    let n = u32::from(st.event_callbacks.is_some())
        + u32::from(st.event_callbacks_wide.is_some());
    std::ptr::write_unaligned(count, n);
    S_OK
}

unsafe extern "win64" fn dc_get_quit_lock_string(
    this: *mut c_void,
    buf: LPSTR,
    buf_size: u32,
    str_size: *mut u32,
) -> HRESULT {
    let Some(obj) = obj_from_client(this) else {
        return E_INVALIDARG;
    };
    let s = (*obj).state.lock().unwrap_or_else(|e| e.into_inner()).quit_lock_string.clone();
    return_ansi_string(&s, buf, buf_size, str_size)
}

unsafe extern "win64" fn dc_set_quit_lock_string(this: *mut c_void, s: LPCSTR) -> HRESULT {
    let Some(obj) = obj_from_client(this) else {
        return E_INVALIDARG;
    };
    let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    st.quit_lock_string = from_ansi_opt(s).unwrap_or_default();
    S_OK
}

unsafe extern "win64" fn dc_get_quit_lock_string_wide(
    this: *mut c_void,
    buf: LPWSTR,
    buf_size: u32,
    str_size: *mut u32,
) -> HRESULT {
    let Some(obj) = obj_from_client(this) else {
        return E_INVALIDARG;
    };
    let s = (*obj).state.lock().unwrap_or_else(|e| e.into_inner()).quit_lock_string.clone();
    return_wide_string(&s, buf, buf_size, str_size)
}

unsafe extern "win64" fn dc_set_quit_lock_string_wide(this: *mut c_void, s: LPCWSTR) -> HRESULT {
    let Some(obj) = obj_from_client(this) else {
        return E_INVALIDARG;
    };
    let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    st.quit_lock_string = from_wide_opt(s).unwrap_or_default();
    S_OK
}

fn client_vtbl() -> *const usize {
    static V: OnceLock<[usize; 97]> = OnceLock::new();
    register_vtable_once(&V, || {
        let mut t = [method_not_impl as *const () as usize; 97];
        t[0] = dc_qi as *const () as usize;
        t[1] = dc_addref as *const () as usize;
        t[2] = dc_release as *const () as usize;
        t[9] = dc_get_running_process_system_ids as *const () as usize;
        t[12] = dc_attach_process as *const () as usize;
        t[15] = dc_get_process_options as *const () as usize;
        t[16] = dc_add_process_options as *const () as usize;
        t[17] = dc_remove_process_options as *const () as usize;
        t[18] = dc_set_process_options as *const () as usize;
        t[25] = dc_detach_processes as *const () as usize;
        t[26] = dc_end_session as *const () as usize;
        t[27] = dc_get_exit_code as *const () as usize;
        t[30] = dc_create_client as *const () as usize;
        t[31] = dc_get_input_callbacks as *const () as usize;
        t[32] = dc_set_input_callbacks as *const () as usize;
        t[33] = dc_get_output_callbacks as *const () as usize;
        t[34] = dc_set_output_callbacks as *const () as usize;
        t[35] = dc_get_output_mask as *const () as usize;
        t[36] = dc_set_output_mask as *const () as usize;
        t[39] = dc_get_output_width as *const () as usize;
        t[40] = dc_set_output_width as *const () as usize;
        t[41] = dc_get_output_line_prefix as *const () as usize;
        t[42] = dc_set_output_line_prefix as *const () as usize;
        t[43] = dc_get_identity as *const () as usize;
        t[45] = dc_get_event_callbacks as *const () as usize;
        t[46] = dc_set_event_callbacks as *const () as usize;
        t[47] = dc_flush_callbacks as *const () as usize;
        t[52] = dc_is_kernel_debugger_enabled as *const () as usize;
        t[54] = dc_detach_current_process as *const () as usize;
        t[63] = dc_get_number_dump_files as *const () as usize;
        t[73] = dc_get_output_callbacks_wide as *const () as usize;
        t[74] = dc_set_output_callbacks_wide as *const () as usize;
        t[75] = dc_get_output_line_prefix_wide as *const () as usize;
        t[76] = dc_set_output_line_prefix_wide as *const () as usize;
        t[77] = dc_get_identity_wide as *const () as usize;
        t[79] = dc_get_event_callbacks_wide as *const () as usize;
        t[80] = dc_set_event_callbacks_wide as *const () as usize;
        t[85] = dc_push_output_line_prefix as *const () as usize;
        t[86] = dc_push_output_line_prefix_wide as *const () as usize;
        t[87] = dc_pop_output_line_prefix as *const () as usize;
        t[88] = dc_get_number_input_callbacks as *const () as usize;
        t[89] = dc_get_number_output_callbacks as *const () as usize;
        t[90] = dc_get_number_event_callbacks as *const () as usize;
        t[91] = dc_get_quit_lock_string as *const () as usize;
        t[92] = dc_set_quit_lock_string as *const () as usize;
        t[93] = dc_get_quit_lock_string_wide as *const () as usize;
        t[94] = dc_set_quit_lock_string_wide as *const () as usize;
        t
    })
}

// ---------------------------------------------------------------------------
// IDebugDataSpaces (23 slots)
// ---------------------------------------------------------------------------

unsafe extern "win64" fn ds_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let Some(obj) = obj_from_dataspaces(this) else {
        write_null_out(ppv);
        return E_INVALIDARG;
    };
    client_qi_impl(obj, riid, ppv)
}

unsafe extern "win64" fn ds_addref(this: *mut c_void) -> u32 {
    obj_from_dataspaces(this).map_or(0, |o| client_addref_impl(o))
}

unsafe extern "win64" fn ds_release(this: *mut c_void) -> u32 {
    obj_from_dataspaces(this).map_or(0, |o| client_release_impl(o))
}

unsafe extern "win64" fn ds_read_virtual(
    this: *mut c_void,
    offset: u64,
    buffer: *mut c_void,
    buffer_size: u32,
    bytes_read: *mut u32,
) -> HRESULT {
    let Some(obj) = obj_from_dataspaces(this) else {
        return E_INVALIDARG;
    };
    let (attached, pid) = {
        let st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
        let Some(t) = st.targets.get(st.current_target) else {
            return E_UNEXPECTED;
        };
        (t.attached, t.pid)
    };
    if !attached {
        return E_UNEXPECTED;
    }
    if buffer_size == 0 {
        if !bytes_read.is_null() {
            std::ptr::write_unaligned(bytes_read, 0);
        }
        return S_OK;
    }
    if buffer.is_null() {
        return E_POINTER;
    }
    if pid != 0 && pid != current_pid() {
        return 0x8007_0005u32 as i32; // E_ACCESSDENIED (cross-process read unavailable)
    }
    let mut tmp = vec![0u8; buffer_size as usize];
    if !crate::crash::safe_read(offset, &mut tmp) {
        return 0x8007_012Bu32 as i32; // HRESULT_FROM_WIN32(ERROR_PARTIAL_COPY)
    }
    std::ptr::copy_nonoverlapping(tmp.as_ptr(), buffer as *mut u8, tmp.len());
    if !bytes_read.is_null() {
        std::ptr::write_unaligned(bytes_read, buffer_size);
    }
    S_OK
}

/// Write memory in the current process via `mach_vm_write` without faulting on unmapped,
/// read-only, or W^X executable pages.
fn safe_write(addr: u64, bytes: &[u8]) -> bool {
    if addr < 0x1000 || bytes.is_empty() {
        return false;
    }
    if addr.checked_add(bytes.len() as u64).is_none() {
        return false;
    }
    let Ok(cnt) = u32::try_from(bytes.len()) else {
        return false;
    };
    unsafe extern "C" {
        static mach_task_self_: u32;
        fn mach_vm_write(task: u32, addr: u64, data: usize, count: u32) -> i32;
    }
    unsafe { mach_vm_write(mach_task_self_, addr, bytes.as_ptr() as usize, cnt) == 0 }
}

unsafe extern "win64" fn ds_write_virtual(
    this: *mut c_void,
    offset: u64,
    buffer: *const c_void,
    buffer_size: u32,
    bytes_written: *mut u32,
) -> HRESULT {
    let Some(obj) = obj_from_dataspaces(this) else {
        return E_INVALIDARG;
    };
    let (attached, pid) = {
        let st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
        let Some(t) = st.targets.get(st.current_target) else {
            return E_UNEXPECTED;
        };
        (t.attached, t.pid)
    };
    if !attached {
        return E_UNEXPECTED;
    }
    if buffer_size == 0 {
        if !bytes_written.is_null() {
            std::ptr::write_unaligned(bytes_written, 0);
        }
        return S_OK;
    }
    if buffer.is_null() || offset == 0 {
        return E_INVALIDARG;
    }
    if pid != 0 && pid != current_pid() {
        return 0x8007_0005u32 as i32;
    }
    // Stage source bytes safely via `safe_read` so overlapping self-process writes never hit UB
    // and unreadable source pointers fail cleanly without faulting.
    let mut staging = Vec::new();
    if staging.try_reserve_exact(buffer_size as usize).is_err() {
        if !bytes_written.is_null() {
            std::ptr::write_unaligned(bytes_written, 0);
        }
        return E_OUTOFMEMORY;
    }
    staging.resize(buffer_size as usize, 0);
    if !crate::crash::safe_read(buffer as usize as u64, &mut staging)
        || !safe_write(offset, &staging)
    {
        if !bytes_written.is_null() {
            std::ptr::write_unaligned(bytes_written, 0);
        }
        return 0x8007_012Bu32 as i32;
    }
    if !bytes_written.is_null() {
        std::ptr::write_unaligned(bytes_written, buffer_size);
    }
    S_OK
}

unsafe extern "win64" fn ds_read_pointers_virtual(
    this: *mut c_void,
    count: u32,
    offset: u64,
    ptrs: *mut u64,
) -> HRESULT {
    if count == 0 {
        return S_OK;
    }
    if ptrs.is_null() {
        return E_POINTER;
    }
    let Some(byte_len) = count.checked_mul(8) else {
        return E_INVALIDARG;
    };
    let mut read_n = 0u32;
    ds_read_virtual(this, offset, ptrs as *mut c_void, byte_len, &mut read_n)
}

unsafe extern "win64" fn ds_write_pointers_virtual(
    this: *mut c_void,
    count: u32,
    offset: u64,
    ptrs: *const u64,
) -> HRESULT {
    if count == 0 {
        return S_OK;
    }
    if ptrs.is_null() {
        return E_POINTER;
    }
    let Some(byte_len) = count.checked_mul(8) else {
        return E_INVALIDARG;
    };
    let mut written = 0u32;
    ds_write_virtual(this, offset, ptrs as *const c_void, byte_len, &mut written)
}

fn dataspaces_vtbl() -> *const usize {
    static V: OnceLock<[usize; 29]> = OnceLock::new();
    register_vtable_once(&V, || {
        let mut t = [method_not_impl as *const () as usize; 29];
        t[0] = ds_qi as *const () as usize;
        t[1] = ds_addref as *const () as usize;
        t[2] = ds_release as *const () as usize;
        t[3] = ds_read_virtual as *const () as usize;
        t[4] = ds_write_virtual as *const () as usize;
        t[6] = ds_read_virtual as *const () as usize;
        t[7] = ds_write_virtual as *const () as usize;
        t[8] = ds_read_pointers_virtual as *const () as usize;
        t[9] = ds_write_pointers_virtual as *const () as usize;
        t
    })
}

// ---------------------------------------------------------------------------
// IDebugSymbols3 (126 slots)
// ---------------------------------------------------------------------------

unsafe extern "win64" fn sym_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let Some(obj) = obj_from_symbols(this) else {
        write_null_out(ppv);
        return E_INVALIDARG;
    };
    client_qi_impl(obj, riid, ppv)
}

unsafe extern "win64" fn sym_addref(this: *mut c_void) -> u32 {
    obj_from_symbols(this).map_or(0, |o| client_addref_impl(o))
}

unsafe extern "win64" fn sym_release(this: *mut c_void) -> u32 {
    obj_from_symbols(this).map_or(0, |o| client_release_impl(o))
}

unsafe extern "win64" fn sym_get_symbol_options(this: *mut c_void, opts: *mut u32) -> HRESULT {
    let Some(obj) = obj_from_symbols(this) else {
        return E_INVALIDARG;
    };
    if opts.is_null() {
        return E_POINTER;
    }
    let st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(opts, st.symbol_options);
    S_OK
}

unsafe extern "win64" fn sym_add_symbol_options(this: *mut c_void, opts: u32) -> HRESULT {
    let Some(obj) = obj_from_symbols(this) else {
        return E_INVALIDARG;
    };
    let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    st.symbol_options |= opts;
    S_OK
}

unsafe extern "win64" fn sym_remove_symbol_options(this: *mut c_void, opts: u32) -> HRESULT {
    let Some(obj) = obj_from_symbols(this) else {
        return E_INVALIDARG;
    };
    let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    st.symbol_options &= !opts;
    S_OK
}

unsafe extern "win64" fn sym_set_symbol_options(this: *mut c_void, opts: u32) -> HRESULT {
    let Some(obj) = obj_from_symbols(this) else {
        return E_INVALIDARG;
    };
    let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    st.symbol_options = opts;
    S_OK
}

unsafe extern "win64" fn sym_get_number_modules(
    this: *mut c_void,
    loaded: *mut u32,
    unloaded: *mut u32,
) -> HRESULT {
    let Some(obj) = obj_from_symbols(this) else {
        return E_INVALIDARG;
    };
    let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    let cur = st.current_target;
    let Some(target) = st.targets.get_mut(cur) else {
        return E_UNEXPECTED;
    };
    let hr = init_target_modules(target);
    if hr < 0 {
        return hr;
    }
    if !loaded.is_null() {
        std::ptr::write_unaligned(loaded, target.modules.len() as u32);
    }
    if !unloaded.is_null() {
        std::ptr::write_unaligned(unloaded, 0);
    }
    S_OK
}

unsafe extern "win64" fn sym_get_module_by_index(
    this: *mut c_void,
    index: u32,
    base: *mut u64,
) -> HRESULT {
    let Some(obj) = obj_from_symbols(this) else {
        return E_INVALIDARG;
    };
    if base.is_null() {
        return E_POINTER;
    }
    let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    let cur = st.current_target;
    let Some(target) = st.targets.get_mut(cur) else {
        return E_UNEXPECTED;
    };
    let hr = init_target_modules(target);
    if hr < 0 {
        return hr;
    }
    let Some(m) = target.modules.get(index as usize) else {
        return E_INVALIDARG;
    };
    std::ptr::write_unaligned(base, m.params.Base);
    S_OK
}

unsafe extern "win64" fn sym_get_module_by_module_name(
    this: *mut c_void,
    name: LPCSTR,
    start_index: u32,
    index_out: *mut u32,
    base_out: *mut u64,
) -> HRESULT {
    let Some(obj) = obj_from_symbols(this) else {
        return E_INVALIDARG;
    };
    let Some(needle) = read_ansi_z_opt(name, 1024) else {
        return E_INVALIDARG;
    };
    let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    let cur = st.current_target;
    let Some(target) = st.targets.get_mut(cur) else {
        return E_UNEXPECTED;
    };
    let hr = init_target_modules(target);
    if hr < 0 {
        return hr;
    }
    for (idx, m) in target.modules.iter().enumerate().skip(start_index as usize) {
        if m.module_name.eq_ignore_ascii_case(&needle) {
            if !index_out.is_null() {
                std::ptr::write_unaligned(index_out, idx as u32);
            }
            if !base_out.is_null() {
                std::ptr::write_unaligned(base_out, m.params.Base);
            }
            return S_OK;
        }
    }
    E_NOINTERFACE
}

unsafe extern "win64" fn sym_get_module_by_module_name_wide(
    this: *mut c_void,
    name: LPCWSTR,
    start_index: u32,
    index_out: *mut u32,
    base_out: *mut u64,
) -> HRESULT {
    let Some(obj) = obj_from_symbols(this) else {
        return E_INVALIDARG;
    };
    let Some(needle) = read_wide_z_opt(name, 1024) else {
        return E_INVALIDARG;
    };
    let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    let cur = st.current_target;
    let Some(target) = st.targets.get_mut(cur) else {
        return E_UNEXPECTED;
    };
    let hr = init_target_modules(target);
    if hr < 0 {
        return hr;
    }
    for (idx, m) in target.modules.iter().enumerate().skip(start_index as usize) {
        if m.module_name.eq_ignore_ascii_case(&needle) {
            if !index_out.is_null() {
                std::ptr::write_unaligned(index_out, idx as u32);
            }
            if !base_out.is_null() {
                std::ptr::write_unaligned(base_out, m.params.Base);
            }
            return S_OK;
        }
    }
    E_NOINTERFACE
}

unsafe extern "win64" fn sym_get_module_by_offset(
    this: *mut c_void,
    offset: u64,
    start_index: u32,
    index_out: *mut u32,
    base_out: *mut u64,
) -> HRESULT {
    let Some(obj) = obj_from_symbols(this) else {
        return E_INVALIDARG;
    };
    let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    let cur = st.current_target;
    let Some(target) = st.targets.get_mut(cur) else {
        return E_UNEXPECTED;
    };
    let hr = init_target_modules(target);
    if hr < 0 {
        return hr;
    }
    for (idx, m) in target.modules.iter().enumerate().skip(start_index as usize) {
        let end = m.params.Base.saturating_add(m.params.Size as u64);
        if offset >= m.params.Base && offset < end {
            if !index_out.is_null() {
                std::ptr::write_unaligned(index_out, idx as u32);
            }
            if !base_out.is_null() {
                std::ptr::write_unaligned(base_out, m.params.Base);
            }
            return S_OK;
        }
    }
    E_INVALIDARG
}

unsafe extern "win64" fn sym_get_module_parameters(
    this: *mut c_void,
    count: u32,
    bases: *const u64,
    start: u32,
    params: *mut DEBUG_MODULE_PARAMETERS,
) -> HRESULT {
    let Some(obj) = obj_from_symbols(this) else {
        return E_INVALIDARG;
    };
    if count == 0 {
        return S_OK;
    }
    if params.is_null() {
        return E_POINTER;
    }
    let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    let cur = st.current_target;
    let Some(target) = st.targets.get_mut(cur) else {
        return E_UNEXPECTED;
    };
    let hr = init_target_modules(target);
    if hr < 0 {
        return hr;
    }
    let mut ret = S_OK;
    if !bases.is_null() {
        for i in 0..count as usize {
            let b = std::ptr::read_unaligned(bases.add(i));
            if let Some(m) = target.modules.iter().find(|m| m.params.Base == b) {
                std::ptr::write_unaligned(params.add(i), m.params);
            } else {
                let mut empty = DEBUG_MODULE_PARAMETERS::default();
                empty.Base = DEBUG_INVALID_OFFSET;
                std::ptr::write_unaligned(params.add(i), empty);
            }
        }
    } else {
        for i in 0..count as usize {
            if let Some(m) = target.modules.get(start as usize + i) {
                std::ptr::write_unaligned(params.add(i), m.params);
            } else {
                let mut empty = DEBUG_MODULE_PARAMETERS::default();
                empty.Base = DEBUG_INVALID_OFFSET;
                std::ptr::write_unaligned(params.add(i), empty);
                ret = E_INVALIDARG;
            }
        }
    }
    ret
}

unsafe extern "win64" fn sym_get_module_name_string(
    this: *mut c_void,
    which: u32,
    index: u32,
    base: u64,
    buffer: LPSTR,
    buffer_size: u32,
    name_size: *mut u32,
) -> HRESULT {
    let Some(obj) = obj_from_symbols(this) else {
        return E_INVALIDARG;
    };
    let found = {
        let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
        let cur = st.current_target;
        let Some(target) = st.targets.get_mut(cur) else {
            return E_UNEXPECTED;
        };
        let hr = init_target_modules(target);
        if hr < 0 {
            return hr;
        }
        let m = if index == DEBUG_ANY_ID {
            target.modules.iter().find(|m| m.params.Base == base)
        } else {
            target.modules.get(index as usize)
        };
        let Some(m) = m else {
            return E_INVALIDARG;
        };
        match which {
            DEBUG_MODNAME_IMAGE | DEBUG_MODNAME_LOADED_IMAGE | DEBUG_MODNAME_MAPPED_IMAGE => {
                m.image_name.clone()
            }
            DEBUG_MODNAME_MODULE => m.module_name.clone(),
            DEBUG_MODNAME_SYMBOL_FILE => m.symbol_file.clone(),
            _ => return E_INVALIDARG,
        }
    };
    return_ansi_string(&found, buffer, buffer_size, name_size)
}

unsafe extern "win64" fn sym_get_module_name_string_wide(
    this: *mut c_void,
    which: u32,
    index: u32,
    base: u64,
    buffer: LPWSTR,
    buffer_size: u32,
    name_size: *mut u32,
) -> HRESULT {
    let Some(obj) = obj_from_symbols(this) else {
        return E_INVALIDARG;
    };
    let found = {
        let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
        let cur = st.current_target;
        let Some(target) = st.targets.get_mut(cur) else {
            return E_UNEXPECTED;
        };
        let hr = init_target_modules(target);
        if hr < 0 {
            return hr;
        }
        let m = if index == DEBUG_ANY_ID {
            target.modules.iter().find(|m| m.params.Base == base)
        } else {
            target.modules.get(index as usize)
        };
        let Some(m) = m else {
            return E_INVALIDARG;
        };
        match which {
            DEBUG_MODNAME_IMAGE | DEBUG_MODNAME_LOADED_IMAGE | DEBUG_MODNAME_MAPPED_IMAGE => {
                m.image_name.clone()
            }
            DEBUG_MODNAME_MODULE => m.module_name.clone(),
            DEBUG_MODNAME_SYMBOL_FILE => m.symbol_file.clone(),
            _ => return E_INVALIDARG,
        }
    };
    return_wide_string(&found, buffer, buffer_size, name_size)
}

unsafe extern "win64" fn sym_get_symbol_path(
    this: *mut c_void,
    buf: LPSTR,
    buf_size: u32,
    path_size: *mut u32,
) -> HRESULT {
    let Some(obj) = obj_from_symbols(this) else {
        return E_INVALIDARG;
    };
    let s = (*obj).state.lock().unwrap_or_else(|e| e.into_inner()).symbol_path.clone();
    return_ansi_string(&s, buf, buf_size, path_size)
}

unsafe extern "win64" fn sym_set_symbol_path(this: *mut c_void, path: LPCSTR) -> HRESULT {
    let Some(obj) = obj_from_symbols(this) else {
        return E_INVALIDARG;
    };
    let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    st.symbol_path = from_ansi_opt(path).unwrap_or_default();
    S_OK
}

unsafe extern "win64" fn sym_append_symbol_path(this: *mut c_void, add: LPCSTR) -> HRESULT {
    let Some(obj) = obj_from_symbols(this) else {
        return E_INVALIDARG;
    };
    let extra = from_ansi_opt(add).unwrap_or_default();
    if !extra.is_empty() {
        let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
        if !st.symbol_path.is_empty() {
            st.symbol_path.push(';');
        }
        st.symbol_path.push_str(&extra);
    }
    S_OK
}

unsafe extern "win64" fn sym_get_image_path(
    this: *mut c_void,
    buf: LPSTR,
    buf_size: u32,
    path_size: *mut u32,
) -> HRESULT {
    let Some(obj) = obj_from_symbols(this) else {
        return E_INVALIDARG;
    };
    let s = (*obj).state.lock().unwrap_or_else(|e| e.into_inner()).image_path.clone();
    return_ansi_string(&s, buf, buf_size, path_size)
}

unsafe extern "win64" fn sym_set_image_path(this: *mut c_void, path: LPCSTR) -> HRESULT {
    let Some(obj) = obj_from_symbols(this) else {
        return E_INVALIDARG;
    };
    let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    st.image_path = from_ansi_opt(path).unwrap_or_default();
    S_OK
}

unsafe extern "win64" fn sym_append_image_path(this: *mut c_void, add: LPCSTR) -> HRESULT {
    let Some(obj) = obj_from_symbols(this) else {
        return E_INVALIDARG;
    };
    let extra = from_ansi_opt(add).unwrap_or_default();
    if !extra.is_empty() {
        let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
        if !st.image_path.is_empty() {
            st.image_path.push(';');
        }
        st.image_path.push_str(&extra);
    }
    S_OK
}

unsafe extern "win64" fn sym_get_source_path(
    this: *mut c_void,
    buf: LPSTR,
    buf_size: u32,
    path_size: *mut u32,
) -> HRESULT {
    let Some(obj) = obj_from_symbols(this) else {
        return E_INVALIDARG;
    };
    let s = (*obj).state.lock().unwrap_or_else(|e| e.into_inner()).source_path.clone();
    return_ansi_string(&s, buf, buf_size, path_size)
}

unsafe extern "win64" fn sym_set_source_path(this: *mut c_void, path: LPCSTR) -> HRESULT {
    let Some(obj) = obj_from_symbols(this) else {
        return E_INVALIDARG;
    };
    let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    st.source_path = from_ansi_opt(path).unwrap_or_default();
    S_OK
}

unsafe extern "win64" fn sym_append_source_path(this: *mut c_void, add: LPCSTR) -> HRESULT {
    let Some(obj) = obj_from_symbols(this) else {
        return E_INVALIDARG;
    };
    let extra = from_ansi_opt(add).unwrap_or_default();
    if !extra.is_empty() {
        let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
        if !st.source_path.is_empty() {
            st.source_path.push(';');
        }
        st.source_path.push_str(&extra);
    }
    S_OK
}

unsafe extern "win64" fn sym_get_type_options(this: *mut c_void, opts: *mut u32) -> HRESULT {
    let Some(obj) = obj_from_symbols(this) else {
        return E_INVALIDARG;
    };
    if opts.is_null() {
        return E_POINTER;
    }
    let st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(opts, st.type_options);
    S_OK
}

unsafe extern "win64" fn sym_add_type_options(this: *mut c_void, opts: u32) -> HRESULT {
    let Some(obj) = obj_from_symbols(this) else {
        return E_INVALIDARG;
    };
    let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    st.type_options |= opts;
    S_OK
}

unsafe extern "win64" fn sym_remove_type_options(this: *mut c_void, opts: u32) -> HRESULT {
    let Some(obj) = obj_from_symbols(this) else {
        return E_INVALIDARG;
    };
    let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    st.type_options &= !opts;
    S_OK
}

unsafe extern "win64" fn sym_set_type_options(this: *mut c_void, opts: u32) -> HRESULT {
    let Some(obj) = obj_from_symbols(this) else {
        return E_INVALIDARG;
    };
    let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    st.type_options = opts;
    S_OK
}

unsafe extern "win64" fn sym_get_symbol_path_wide(
    this: *mut c_void,
    buf: LPWSTR,
    buf_size: u32,
    path_size: *mut u32,
) -> HRESULT {
    let Some(obj) = obj_from_symbols(this) else {
        return E_INVALIDARG;
    };
    let s = (*obj).state.lock().unwrap_or_else(|e| e.into_inner()).symbol_path.clone();
    return_wide_string(&s, buf, buf_size, path_size)
}

unsafe extern "win64" fn sym_set_symbol_path_wide(this: *mut c_void, path: LPCWSTR) -> HRESULT {
    let Some(obj) = obj_from_symbols(this) else {
        return E_INVALIDARG;
    };
    let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    st.symbol_path = from_wide_opt(path).unwrap_or_default();
    S_OK
}

unsafe extern "win64" fn sym_append_symbol_path_wide(this: *mut c_void, add: LPCWSTR) -> HRESULT {
    let Some(obj) = obj_from_symbols(this) else {
        return E_INVALIDARG;
    };
    let extra = from_wide_opt(add).unwrap_or_default();
    if !extra.is_empty() {
        let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
        if !st.symbol_path.is_empty() {
            st.symbol_path.push(';');
        }
        st.symbol_path.push_str(&extra);
    }
    S_OK
}

unsafe extern "win64" fn sym_add_synthetic_module(
    this: *mut c_void,
    base: u64,
    size: u32,
    image_path: LPCSTR,
    module_name: LPCSTR,
    _flags: u32,
) -> HRESULT {
    let Some(obj) = obj_from_symbols(this) else {
        return E_INVALIDARG;
    };
    let img = from_ansi_opt(image_path).unwrap_or_default();
    let mname = from_ansi_opt(module_name).unwrap_or_else(|| basename_no_ext(&img));
    let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    let cur = st.current_target;
    let Some(target) = st.targets.get_mut(cur) else {
        return E_UNEXPECTED;
    };
    let hr = init_target_modules(target);
    if hr < 0 {
        return hr;
    }
    if target.modules.iter().any(|m| m.params.Base == base) {
        return E_INVALIDARG;
    }
    let params = DEBUG_MODULE_PARAMETERS {
        Base: base,
        Size: size,
        ImageNameSize: (img.len() + 1) as u32,
        ModuleNameSize: (mname.len() + 1) as u32,
        LoadedImageNameSize: (img.len() + 1) as u32,
        SymbolFileNameSize: 1,
        MappedImageNameSize: (img.len() + 1) as u32,
        ..DEBUG_MODULE_PARAMETERS::default()
    };
    target.modules.push(ModuleEntry {
        params,
        image_name: img,
        module_name: mname,
        symbol_file: String::new(),
        synthetic: true,
    });
    S_OK
}

unsafe extern "win64" fn sym_add_synthetic_module_wide(
    this: *mut c_void,
    base: u64,
    size: u32,
    image_path: LPCWSTR,
    module_name: LPCWSTR,
    _flags: u32,
) -> HRESULT {
    let Some(obj) = obj_from_symbols(this) else {
        return E_INVALIDARG;
    };
    let img = from_wide_opt(image_path).unwrap_or_default();
    let mname = from_wide_opt(module_name).unwrap_or_else(|| basename_no_ext(&img));
    let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    let cur = st.current_target;
    let Some(target) = st.targets.get_mut(cur) else {
        return E_UNEXPECTED;
    };
    let hr = init_target_modules(target);
    if hr < 0 {
        return hr;
    }
    if target.modules.iter().any(|m| m.params.Base == base) {
        return E_INVALIDARG;
    }
    let params = DEBUG_MODULE_PARAMETERS {
        Base: base,
        Size: size,
        ImageNameSize: (img.len() + 1) as u32,
        ModuleNameSize: (mname.len() + 1) as u32,
        LoadedImageNameSize: (img.len() + 1) as u32,
        SymbolFileNameSize: 1,
        MappedImageNameSize: (img.len() + 1) as u32,
        ..DEBUG_MODULE_PARAMETERS::default()
    };
    target.modules.push(ModuleEntry {
        params,
        image_name: img,
        module_name: mname,
        symbol_file: String::new(),
        synthetic: true,
    });
    S_OK
}

unsafe extern "win64" fn sym_remove_synthetic_module(this: *mut c_void, base: u64) -> HRESULT {
    let Some(obj) = obj_from_symbols(this) else {
        return E_INVALIDARG;
    };
    let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    let cur = st.current_target;
    let Some(target) = st.targets.get_mut(cur) else {
        return E_UNEXPECTED;
    };
    if let Some(pos) = target.modules.iter().position(|m| m.synthetic && m.params.Base == base) {
        target.modules.remove(pos);
        S_OK
    } else {
        E_NOINTERFACE
    }
}

fn symbols_vtbl() -> *const usize {
    static V: OnceLock<[usize; 126]> = OnceLock::new();
    register_vtable_once(&V, || {
        let mut t = [method_not_impl as *const () as usize; 126];
        t[0] = sym_qi as *const () as usize;
        t[1] = sym_addref as *const () as usize;
        t[2] = sym_release as *const () as usize;
        t[3] = sym_get_symbol_options as *const () as usize;
        t[4] = sym_add_symbol_options as *const () as usize;
        t[5] = sym_remove_symbol_options as *const () as usize;
        t[6] = sym_set_symbol_options as *const () as usize;
        t[12] = sym_get_number_modules as *const () as usize;
        t[13] = sym_get_module_by_index as *const () as usize;
        t[14] = sym_get_module_by_module_name as *const () as usize;
        t[15] = sym_get_module_by_offset as *const () as usize;
        t[17] = sym_get_module_parameters as *const () as usize;
        t[40] = sym_get_symbol_path as *const () as usize;
        t[41] = sym_set_symbol_path as *const () as usize;
        t[42] = sym_append_symbol_path as *const () as usize;
        t[43] = sym_get_image_path as *const () as usize;
        t[44] = sym_set_image_path as *const () as usize;
        t[45] = sym_append_image_path as *const () as usize;
        t[46] = sym_get_source_path as *const () as usize;
        t[48] = sym_set_source_path as *const () as usize;
        t[49] = sym_append_source_path as *const () as usize;
        t[53] = sym_get_module_name_string as *const () as usize;
        t[56] = sym_get_type_options as *const () as usize;
        t[57] = sym_add_type_options as *const () as usize;
        t[58] = sym_remove_type_options as *const () as usize;
        t[59] = sym_set_type_options as *const () as usize;
        t[65] = sym_get_module_by_module_name_wide as *const () as usize;
        t[76] = sym_get_symbol_path_wide as *const () as usize;
        t[77] = sym_set_symbol_path_wide as *const () as usize;
        t[78] = sym_append_symbol_path_wide as *const () as usize;
        t[89] = sym_get_module_name_string_wide as *const () as usize;
        t[96] = sym_add_synthetic_module as *const () as usize;
        t[97] = sym_add_synthetic_module_wide as *const () as usize;
        t[98] = sym_remove_synthetic_module as *const () as usize;
        t
    })
}

// ---------------------------------------------------------------------------
// IDebugControl4 (169 slots)
// ---------------------------------------------------------------------------

unsafe extern "win64" fn ctl_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let Some(obj) = obj_from_control(this) else {
        write_null_out(ppv);
        return E_INVALIDARG;
    };
    client_qi_impl(obj, riid, ppv)
}

unsafe extern "win64" fn ctl_addref(this: *mut c_void) -> u32 {
    obj_from_control(this).map_or(0, |o| client_addref_impl(o))
}

unsafe extern "win64" fn ctl_release(this: *mut c_void) -> u32 {
    obj_from_control(this).map_or(0, |o| client_release_impl(o))
}

unsafe extern "win64" fn ctl_get_interrupt(this: *mut c_void) -> HRESULT {
    let Some(obj) = obj_from_control(this) else {
        return E_INVALIDARG;
    };
    let st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    if st.interrupt_flags != 0 {
        S_OK
    } else {
        S_FALSE
    }
}

unsafe extern "win64" fn ctl_set_interrupt(this: *mut c_void, flags: u32) -> HRESULT {
    let Some(obj) = obj_from_control(this) else {
        return E_INVALIDARG;
    };
    let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    st.interrupt_flags = flags;
    S_OK
}

unsafe extern "win64" fn ctl_get_interrupt_timeout(
    this: *mut c_void,
    seconds: *mut u32,
) -> HRESULT {
    let Some(obj) = obj_from_control(this) else {
        return E_INVALIDARG;
    };
    if seconds.is_null() {
        return E_POINTER;
    }
    let st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(seconds, st.interrupt_timeout);
    S_OK
}

unsafe extern "win64" fn ctl_set_interrupt_timeout(this: *mut c_void, seconds: u32) -> HRESULT {
    let Some(obj) = obj_from_control(this) else {
        return E_INVALIDARG;
    };
    let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    st.interrupt_timeout = seconds;
    S_OK
}

unsafe extern "win64" fn ctl_get_log_mask(this: *mut c_void, mask: *mut u32) -> HRESULT {
    let Some(obj) = obj_from_control(this) else {
        return E_INVALIDARG;
    };
    if mask.is_null() {
        return E_POINTER;
    }
    let st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(mask, st.log_mask);
    S_OK
}

unsafe extern "win64" fn ctl_set_log_mask(this: *mut c_void, mask: u32) -> HRESULT {
    let Some(obj) = obj_from_control(this) else {
        return E_INVALIDARG;
    };
    let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    st.log_mask = mask;
    S_OK
}

unsafe extern "win64" fn ctl_get_debuggee_type(
    this: *mut c_void,
    debug_class: *mut u32,
    qualifier: *mut u32,
) -> HRESULT {
    let Some(obj) = obj_from_control(this) else {
        return E_INVALIDARG;
    };
    if !debug_class.is_null() {
        std::ptr::write_unaligned(debug_class, DEBUG_CLASS_UNINITIALIZED);
    }
    if !qualifier.is_null() {
        std::ptr::write_unaligned(qualifier, 0);
    }
    let st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    if st.targets.get(st.current_target).is_none() {
        return E_UNEXPECTED;
    }
    if !debug_class.is_null() {
        std::ptr::write_unaligned(debug_class, DEBUG_CLASS_USER_WINDOWS);
    }
    if !qualifier.is_null() {
        std::ptr::write_unaligned(qualifier, DEBUG_USER_WINDOWS_PROCESS);
    }
    S_OK
}

unsafe extern "win64" fn ctl_get_actual_processor_type(
    this: *mut c_void,
    proc_type: *mut u32,
) -> HRESULT {
    ctl_get_executing_processor_type(this, proc_type)
}

unsafe extern "win64" fn ctl_get_executing_processor_type(
    this: *mut c_void,
    proc_type: *mut u32,
) -> HRESULT {
    let Some(obj) = obj_from_control(this) else {
        return E_INVALIDARG;
    };
    if proc_type.is_null() {
        return E_POINTER;
    }
    let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    let cur = st.current_target;
    let Some(target) = st.targets.get_mut(cur) else {
        return E_UNEXPECTED;
    };
    let hr = init_target_modules(target);
    if hr < 0 {
        return hr;
    }
    std::ptr::write_unaligned(proc_type, target.cpu_type);
    S_OK
}

unsafe extern "win64" fn ctl_get_number_processors(this: *mut c_void, count: *mut u32) -> HRESULT {
    if obj_from_control(this).is_none() {
        return E_INVALIDARG;
    }
    if count.is_null() {
        return E_POINTER;
    }
    let cpus = std::thread::available_parallelism()
        .map(|n| n.get() as u32)
        .unwrap_or(1);
    std::ptr::write_unaligned(count, cpus);
    S_OK
}

unsafe extern "win64" fn ctl_get_page_size(this: *mut c_void, size: *mut u32) -> HRESULT {
    if obj_from_control(this).is_none() {
        return E_INVALIDARG;
    }
    if size.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(size, 4096);
    S_OK
}

unsafe extern "win64" fn ctl_is_pointer_64bit(this: *mut c_void) -> HRESULT {
    let Some(obj) = obj_from_control(this) else {
        return E_INVALIDARG;
    };
    let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    let cur = st.current_target;
    let Some(target) = st.targets.get_mut(cur) else {
        return E_UNEXPECTED;
    };
    let hr = init_target_modules(target);
    if hr < 0 {
        return hr;
    }
    match target.cpu_type {
        IMAGE_FILE_MACHINE_I386 | IMAGE_FILE_MACHINE_ARMNT => S_FALSE,
        IMAGE_FILE_MACHINE_IA64 | IMAGE_FILE_MACHINE_AMD64 | IMAGE_FILE_MACHINE_ARM64 => S_OK,
        _ => E_UNEXPECTED,
    }
}

unsafe extern "win64" fn ctl_get_effective_processor_type(
    this: *mut c_void,
    proc_type: *mut u32,
) -> HRESULT {
    let Some(obj) = obj_from_control(this) else {
        return E_INVALIDARG;
    };
    if proc_type.is_null() {
        return E_POINTER;
    }
    let st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(proc_type, st.effective_processor);
    S_OK
}

unsafe extern "win64" fn ctl_set_effective_processor_type(
    this: *mut c_void,
    proc_type: u32,
) -> HRESULT {
    let Some(obj) = obj_from_control(this) else {
        return E_INVALIDARG;
    };
    let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    st.effective_processor = proc_type;
    S_OK
}

unsafe extern "win64" fn ctl_get_execution_status(this: *mut c_void, status: *mut u32) -> HRESULT {
    let Some(obj) = obj_from_control(this) else {
        return E_INVALIDARG;
    };
    if status.is_null() {
        return E_POINTER;
    }
    let st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(status, st.execution_status);
    S_OK
}

unsafe extern "win64" fn ctl_set_execution_status(this: *mut c_void, status: u32) -> HRESULT {
    let Some(obj) = obj_from_control(this) else {
        return E_INVALIDARG;
    };
    let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    st.execution_status = status;
    S_OK
}

unsafe extern "win64" fn ctl_get_code_level(this: *mut c_void, level: *mut u32) -> HRESULT {
    let Some(obj) = obj_from_control(this) else {
        return E_INVALIDARG;
    };
    if level.is_null() {
        return E_POINTER;
    }
    let st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(level, st.code_level);
    S_OK
}

unsafe extern "win64" fn ctl_set_code_level(this: *mut c_void, level: u32) -> HRESULT {
    let Some(obj) = obj_from_control(this) else {
        return E_INVALIDARG;
    };
    let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    st.code_level = level;
    S_OK
}

unsafe extern "win64" fn ctl_get_engine_options(this: *mut c_void, options: *mut u32) -> HRESULT {
    let Some(obj) = obj_from_control(this) else {
        return E_INVALIDARG;
    };
    if options.is_null() {
        return E_POINTER;
    }
    let st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(options, st.engine_options);
    S_OK
}

unsafe extern "win64" fn ctl_add_engine_options(this: *mut c_void, options: u32) -> HRESULT {
    let Some(obj) = obj_from_control(this) else {
        return E_INVALIDARG;
    };
    if (options & !DEBUG_ENGOPT_ALL) != 0 {
        return E_INVALIDARG;
    }
    let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    st.engine_options |= options;
    S_OK
}

unsafe extern "win64" fn ctl_remove_engine_options(this: *mut c_void, options: u32) -> HRESULT {
    let Some(obj) = obj_from_control(this) else {
        return E_INVALIDARG;
    };
    let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    st.engine_options &= !options;
    S_OK
}

unsafe extern "win64" fn ctl_set_engine_options(this: *mut c_void, options: u32) -> HRESULT {
    let Some(obj) = obj_from_control(this) else {
        return E_INVALIDARG;
    };
    if (options & !DEBUG_ENGOPT_ALL) != 0 {
        return E_INVALIDARG;
    }
    let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    st.engine_options = options;
    S_OK
}

unsafe extern "win64" fn ctl_get_radix(this: *mut c_void, radix: *mut u32) -> HRESULT {
    let Some(obj) = obj_from_control(this) else {
        return E_INVALIDARG;
    };
    if radix.is_null() {
        return E_POINTER;
    }
    let st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(radix, st.radix);
    S_OK
}

unsafe extern "win64" fn ctl_set_radix(this: *mut c_void, radix: u32) -> HRESULT {
    let Some(obj) = obj_from_control(this) else {
        return E_INVALIDARG;
    };
    if !matches!(radix, 8 | 10 | 16) {
        return E_INVALIDARG;
    }
    let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    st.radix = radix;
    S_OK
}

unsafe extern "win64" fn ctl_wait_for_event(
    this: *mut c_void,
    _flags: u32,
    _timeout: u32,
) -> HRESULT {
    let Some(obj) = obj_from_control(this) else {
        return E_INVALIDARG;
    };
    let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    let cur = st.current_target;
    let Some(target) = st.targets.get_mut(cur) else {
        return E_UNEXPECTED;
    };
    if (target.attach_flags & DEBUG_ATTACH_NONINVASIVE) != 0 {
        target.attached = true;
        st.execution_status = DEBUG_STATUS_BREAK;
        S_OK
    } else {
        E_NOTIMPL
    }
}

unsafe extern "win64" fn ctl_get_current_time_date(
    this: *mut c_void,
    time_date: *mut u32,
) -> HRESULT {
    if obj_from_control(this).is_none() {
        return E_INVALIDARG;
    }
    if time_date.is_null() {
        return E_POINTER;
    }
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as u32)
        .unwrap_or(0);
    std::ptr::write_unaligned(time_date, secs);
    S_OK
}

unsafe extern "win64" fn ctl_get_expression_syntax(this: *mut c_void, flags: *mut u32) -> HRESULT {
    let Some(obj) = obj_from_control(this) else {
        return E_INVALIDARG;
    };
    if flags.is_null() {
        return E_POINTER;
    }
    let st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(flags, st.expr_syntax);
    S_OK
}

unsafe extern "win64" fn ctl_set_expression_syntax(this: *mut c_void, flags: u32) -> HRESULT {
    let Some(obj) = obj_from_control(this) else {
        return E_INVALIDARG;
    };
    if flags > 1 {
        return E_INVALIDARG;
    }
    let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    st.expr_syntax = flags;
    S_OK
}

unsafe extern "win64" fn ctl_get_system_version_values(
    this: *mut c_void,
    platform_id: *mut u32,
    win32_major: *mut u32,
    win32_minor: *mut u32,
    kd_major: *mut u32,
    kd_minor: *mut u32,
) -> HRESULT {
    if obj_from_control(this).is_none() {
        return E_INVALIDARG;
    }
    if !platform_id.is_null() {
        std::ptr::write_unaligned(platform_id, 2); // VER_PLATFORM_WIN32_NT
    }
    if !win32_major.is_null() {
        std::ptr::write_unaligned(win32_major, 10);
    }
    if !win32_minor.is_null() {
        std::ptr::write_unaligned(win32_minor, 0);
    }
    if !kd_major.is_null() {
        std::ptr::write_unaligned(kd_major, 0x000F);
    }
    if !kd_minor.is_null() {
        std::ptr::write_unaligned(kd_minor, 19045);
    }
    S_OK
}

fn control_vtbl() -> *const usize {
    static V: OnceLock<[usize; 169]> = OnceLock::new();
    register_vtable_once(&V, || {
        let mut t = [method_not_impl as *const () as usize; 169];
        t[0] = ctl_qi as *const () as usize;
        t[1] = ctl_addref as *const () as usize;
        t[2] = ctl_release as *const () as usize;
        t[3] = ctl_get_interrupt as *const () as usize;
        t[4] = ctl_set_interrupt as *const () as usize;
        t[5] = ctl_get_interrupt_timeout as *const () as usize;
        t[6] = ctl_set_interrupt_timeout as *const () as usize;
        t[10] = ctl_get_log_mask as *const () as usize;
        t[11] = ctl_set_log_mask as *const () as usize;
        t[34] = ctl_get_debuggee_type as *const () as usize;
        t[35] = ctl_get_actual_processor_type as *const () as usize;
        t[36] = ctl_get_executing_processor_type as *const () as usize;
        t[39] = ctl_get_number_processors as *const () as usize;
        t[41] = ctl_get_page_size as *const () as usize;
        t[42] = ctl_is_pointer_64bit as *const () as usize;
        t[47] = ctl_get_effective_processor_type as *const () as usize;
        t[48] = ctl_set_effective_processor_type as *const () as usize;
        t[49] = ctl_get_execution_status as *const () as usize;
        t[50] = ctl_set_execution_status as *const () as usize;
        t[51] = ctl_get_code_level as *const () as usize;
        t[52] = ctl_set_code_level as *const () as usize;
        t[53] = ctl_get_engine_options as *const () as usize;
        t[54] = ctl_add_engine_options as *const () as usize;
        t[55] = ctl_remove_engine_options as *const () as usize;
        t[56] = ctl_set_engine_options as *const () as usize;
        t[61] = ctl_get_radix as *const () as usize;
        t[62] = ctl_set_radix as *const () as usize;
        t[93] = ctl_wait_for_event as *const () as usize;
        t[95] = ctl_get_current_time_date as *const () as usize;
        t[107] = ctl_get_expression_syntax as *const () as usize;
        t[108] = ctl_set_expression_syntax as *const () as usize;
        t[160] = ctl_get_system_version_values as *const () as usize;
        t
    })
}

// ---------------------------------------------------------------------------
// IDebugAdvanced3 (13 slots)
// ---------------------------------------------------------------------------

unsafe extern "win64" fn adv_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let Some(obj) = obj_from_advanced(this) else {
        write_null_out(ppv);
        return E_INVALIDARG;
    };
    client_qi_impl(obj, riid, ppv)
}

unsafe extern "win64" fn adv_addref(this: *mut c_void) -> u32 {
    obj_from_advanced(this).map_or(0, |o| client_addref_impl(o))
}

unsafe extern "win64" fn adv_release(this: *mut c_void) -> u32 {
    obj_from_advanced(this).map_or(0, |o| client_release_impl(o))
}

fn advanced_vtbl() -> *const usize {
    static V: OnceLock<[usize; 13]> = OnceLock::new();
    register_vtable_once(&V, || {
        let mut t = [method_not_impl as *const () as usize; 13];
        t[0] = adv_qi as *const () as usize;
        t[1] = adv_addref as *const () as usize;
        t[2] = adv_release as *const () as usize;
        t
    })
}

// ---------------------------------------------------------------------------
// IDebugSystemObjects (32 slots)
// ---------------------------------------------------------------------------

unsafe extern "win64" fn sys_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let Some(obj) = obj_from_sysobj(this) else {
        write_null_out(ppv);
        return E_INVALIDARG;
    };
    client_qi_impl(obj, riid, ppv)
}

unsafe extern "win64" fn sys_addref(this: *mut c_void) -> u32 {
    obj_from_sysobj(this).map_or(0, |o| client_addref_impl(o))
}

unsafe extern "win64" fn sys_release(this: *mut c_void) -> u32 {
    obj_from_sysobj(this).map_or(0, |o| client_release_impl(o))
}

unsafe extern "win64" fn sys_get_current_thread_id(this: *mut c_void, id: *mut u32) -> HRESULT {
    let Some(obj) = obj_from_sysobj(this) else {
        return E_INVALIDARG;
    };
    if id.is_null() {
        return E_POINTER;
    }
    let st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    if st.targets.is_empty() {
        return E_UNEXPECTED;
    }
    std::ptr::write_unaligned(id, 0);
    S_OK
}

unsafe extern "win64" fn sys_get_current_process_id(this: *mut c_void, id: *mut u32) -> HRESULT {
    let Some(obj) = obj_from_sysobj(this) else {
        return E_INVALIDARG;
    };
    if id.is_null() {
        return E_POINTER;
    }
    let st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    if st.targets.is_empty() {
        return E_UNEXPECTED;
    }
    std::ptr::write_unaligned(id, st.current_target as u32);
    S_OK
}

unsafe extern "win64" fn sys_set_current_process_id(this: *mut c_void, id: u32) -> HRESULT {
    let Some(obj) = obj_from_sysobj(this) else {
        return E_INVALIDARG;
    };
    let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    if (id as usize) >= st.targets.len() {
        return E_INVALIDARG;
    }
    st.current_target = id as usize;
    S_OK
}

unsafe extern "win64" fn sys_get_number_threads(this: *mut c_void, number: *mut u32) -> HRESULT {
    let Some(obj) = obj_from_sysobj(this) else {
        return E_INVALIDARG;
    };
    if number.is_null() {
        return E_POINTER;
    }
    let st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    if st.targets.is_empty() {
        return E_UNEXPECTED;
    }
    std::ptr::write_unaligned(number, 1);
    S_OK
}

unsafe extern "win64" fn sys_get_current_thread_system_id(
    this: *mut c_void,
    sys_id: *mut u32,
) -> HRESULT {
    let Some(obj) = obj_from_sysobj(this) else {
        return E_INVALIDARG;
    };
    if sys_id.is_null() {
        return E_POINTER;
    }
    let st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    if st.targets.is_empty() {
        return E_UNEXPECTED;
    }
    std::ptr::write_unaligned(sys_id, current_tid());
    S_OK
}

unsafe extern "win64" fn sys_get_number_processes(this: *mut c_void, number: *mut u32) -> HRESULT {
    let Some(obj) = obj_from_sysobj(this) else {
        return E_INVALIDARG;
    };
    if number.is_null() {
        return E_POINTER;
    }
    let st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(number, st.targets.len() as u32);
    S_OK
}

unsafe extern "win64" fn sys_get_process_ids_by_index(
    this: *mut c_void,
    start: u32,
    count: u32,
    ids: *mut u32,
    sys_ids: *mut u32,
) -> HRESULT {
    let Some(obj) = obj_from_sysobj(this) else {
        return E_INVALIDARG;
    };
    let st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    if (start as usize).saturating_add(count as usize) > st.targets.len() {
        return E_INVALIDARG;
    }
    for i in 0..count as usize {
        let idx = start as usize + i;
        if !ids.is_null() {
            std::ptr::write_unaligned(ids.add(i), idx as u32);
        }
        if !sys_ids.is_null() {
            std::ptr::write_unaligned(sys_ids.add(i), st.targets[idx].pid);
        }
    }
    S_OK
}

unsafe extern "win64" fn sys_get_current_process_system_id(
    this: *mut c_void,
    sys_id: *mut u32,
) -> HRESULT {
    let Some(obj) = obj_from_sysobj(this) else {
        return E_INVALIDARG;
    };
    if sys_id.is_null() {
        return E_POINTER;
    }
    let st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
    let Some(t) = st.targets.get(st.current_target) else {
        return E_UNEXPECTED;
    };
    std::ptr::write_unaligned(sys_id, t.pid);
    S_OK
}

unsafe extern "win64" fn sys_get_current_process_executable_name(
    this: *mut c_void,
    buf: LPSTR,
    buf_size: u32,
    exe_size: *mut u32,
) -> HRESULT {
    let Some(obj) = obj_from_sysobj(this) else {
        return E_INVALIDARG;
    };
    let exe_name = {
        let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
        let cur = st.current_target;
        let Some(t) = st.targets.get_mut(cur) else {
            return E_UNEXPECTED;
        };
        let _ = init_target_modules(t);
        t.modules
            .first()
            .map(|m| m.image_name.clone())
            .unwrap_or_default()
    };
    return_ansi_string(&exe_name, buf, buf_size, exe_size)
}

fn sysobj_vtbl() -> *const usize {
    static V: OnceLock<[usize; 46]> = OnceLock::new();
    register_vtable_once(&V, || {
        let mut t = [method_not_impl as *const () as usize; 46];
        t[0] = sys_qi as *const () as usize;
        t[1] = sys_addref as *const () as usize;
        t[2] = sys_release as *const () as usize;
        t[5] = sys_get_current_thread_id as *const () as usize;
        t[7] = sys_get_current_process_id as *const () as usize;
        t[8] = sys_set_current_process_id as *const () as usize;
        t[9] = sys_get_number_threads as *const () as usize;
        t[17] = sys_get_current_thread_system_id as *const () as usize;
        t[21] = sys_get_number_processes as *const () as usize;
        t[22] = sys_get_process_ids_by_index as *const () as usize;
        t[27] = sys_get_current_process_system_id as *const () as usize;
        t[31] = sys_get_current_process_executable_name as *const () as usize;
        t
    })
}

// ---------------------------------------------------------------------------
// Exported DLL entry points
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn DebugCreate(riid: *const Guid, obj: *mut *mut c_void) -> HRESULT {
    create_debug_client_obj(riid, 0, obj)
}

pub unsafe extern "win64" fn DebugCreateEx(
    riid: *const Guid,
    dbgeng_options: u32,
    obj: *mut *mut c_void,
) -> HRESULT {
    if obj.is_null() {
        return E_POINTER;
    }
    write_null_out(obj);
    if (dbgeng_options & !DEBUG_ENGOPT_ALL) != 0 {
        return E_INVALIDARG;
    }
    create_debug_client_obj(riid, dbgeng_options, obj)
}

pub unsafe extern "win64" fn DebugConnect(
    remote_options: LPCSTR,
    riid: *const Guid,
    obj: *mut *mut c_void,
) -> HRESULT {
    if obj.is_null() {
        return E_POINTER;
    }
    write_null_out(obj);
    if remote_options.is_null() || riid.is_null() {
        return E_INVALIDARG;
    }
    let opts = crate::strings::read_ansi_z(remote_options, 1024);
    if opts.trim().is_empty() {
        return E_INVALIDARG;
    }
    // Remote debugger transport (tcp/npipe/ssl) is not hosted locally; return documented failure.
    set_last_error(ERROR_NOT_SUPPORTED);
    E_NOTIMPL
}

pub unsafe extern "win64" fn DebugConnectWide(
    remote_options: LPCWSTR,
    riid: *const Guid,
    obj: *mut *mut c_void,
) -> HRESULT {
    if obj.is_null() {
        return E_POINTER;
    }
    write_null_out(obj);
    if remote_options.is_null() || riid.is_null() {
        return E_INVALIDARG;
    }
    let opts = crate::strings::read_wide_z(remote_options, 1024);
    if opts.trim().is_empty() {
        return E_INVALIDARG;
    }
    set_last_error(ERROR_NOT_SUPPORTED);
    E_NOTIMPL
}

pub unsafe extern "win64" fn DebugExtensionInitialize(
    version: *mut u32,
    flags: *mut u32,
) -> HRESULT {
    let _ = (version, flags);
    set_last_error(ERROR_CALL_NOT_IMPLEMENTED);
    E_NOTIMPL
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_qi, com_call_release};

    #[test]
    fn debug_create_and_qi_all_interfaces() {
        unsafe {
            let mut client: *mut c_void = std::ptr::null_mut();
            assert_eq!(DebugCreate(&IID_IDebugClient, &mut client), S_OK);
            assert!(!client.is_null());

            let mut control: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(client, &IID_IDebugControl4, &mut control), S_OK);
            assert!(!control.is_null());
            assert_ne!(control, client);

            let mut symbols: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(control, &IID_IDebugSymbols3, &mut symbols), S_OK);
            assert!(!symbols.is_null());

            let mut ds: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(symbols, &IID_IDebugDataSpaces, &mut ds), S_OK);
            assert!(!ds.is_null());

            let mut sysobj: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(ds, &IID_IDebugSystemObjects, &mut sysobj), S_OK);
            assert!(!sysobj.is_null());

            // Unknown IID fails cleanly with E_NOINTERFACE.
            let bogus = guid("11111111-2222-3333-4444-555555555555");
            let mut out = 0x1234usize as *mut c_void;
            assert_eq!(com_call_qi(client, &bogus, &mut out), E_NOINTERFACE);
            assert!(out.is_null());

            assert_eq!(com_call_release(sysobj), 4);
            assert_eq!(com_call_release(ds), 3);
            assert_eq!(com_call_release(symbols), 2);
            assert_eq!(com_call_release(control), 1);
            assert_eq!(com_call_release(client), 0);
        }
    }

    #[test]
    fn engine_options_match_wine_conformance() {
        unsafe {
            let mut control: *mut c_void = std::ptr::null_mut();
            assert_eq!(DebugCreate(&IID_IDebugControl, &mut control), S_OK);

            let mut opts = 0xFu32;
            assert_eq!(ctl_get_engine_options(control, &mut opts), S_OK);
            assert_eq!(opts, 0);

            assert_eq!(ctl_add_engine_options(control, 0x20), S_OK);
            assert_eq!(ctl_get_engine_options(control, &mut opts), S_OK);
            assert_eq!(opts, 0x20);

            // Invalid bit rejected without mutating state.
            assert_eq!(ctl_add_engine_options(control, 0x1000_0000), E_INVALIDARG);
            assert_eq!(ctl_get_engine_options(control, &mut opts), S_OK);
            assert_eq!(opts, 0x20);

            // Remove tolerates unknown bits.
            assert_eq!(ctl_remove_engine_options(control, 0x1000_0000), S_OK);
            assert_eq!(ctl_add_engine_options(control, 0x01), S_OK);
            assert_eq!(ctl_remove_engine_options(control, 0x20), S_OK);
            assert_eq!(ctl_get_engine_options(control, &mut opts), S_OK);
            assert_eq!(opts, 0x01);

            assert_eq!(ctl_set_engine_options(control, 0x20), S_OK);
            assert_eq!(ctl_set_engine_options(control, 0x1000_0000 | 0x01), E_INVALIDARG);
            assert_eq!(ctl_get_engine_options(control, &mut opts), S_OK);
            assert_eq!(opts, 0x20);

            assert_eq!(com_call_release(control), 0);
        }
    }

    #[test]
    fn attach_wait_synthetic_modules_and_virtual_read() {
        unsafe {
            let mut client: *mut c_void = std::ptr::null_mut();
            assert_eq!(DebugCreateEx(&IID_IDebugClient, 0x20, &mut client), S_OK);
            let mut control: *mut c_void = std::ptr::null_mut();
            let mut symbols: *mut c_void = std::ptr::null_mut();
            let mut ds: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(client, &IID_IDebugControl, &mut control), S_OK);
            assert_eq!(com_call_qi(client, &IID_IDebugSymbols3, &mut symbols), S_OK);
            assert_eq!(com_call_qi(client, &IID_IDebugDataSpaces, &mut ds), S_OK);

            // Before attach, IsPointer64Bit fails with E_UNEXPECTED.
            assert_eq!(ctl_is_pointer_64bit(control), E_UNEXPECTED);

            // Attach non-invasively to current process, then WaitForEvent.
            assert_eq!(dc_attach_process(client, 0, current_pid(), DEBUG_ATTACH_NONINVASIVE), S_OK);
            assert_eq!(ctl_is_pointer_64bit(control), E_UNEXPECTED);
            assert_eq!(ctl_wait_for_event(control, 0, INFINITE), S_OK);
            assert_eq!(ctl_is_pointer_64bit(control), S_OK);

            let mut dbg_class = 0u32;
            let mut qual = 0u32;
            assert_eq!(ctl_get_debuggee_type(control, &mut dbg_class, &mut qual), S_OK);
            assert_eq!(dbg_class, DEBUG_CLASS_USER_WINDOWS);
            assert_eq!(qual, DEBUG_USER_WINDOWS_PROCESS);

            // Add synthetic module and query by index, offset, name, and parameters.
            let img = b"C:\\app\\sample.dll\0";
            let mname = b"sample\0";
            assert_eq!(
                sym_add_synthetic_module(symbols, 0x1000_0000, 0x4000, img.as_ptr(), mname.as_ptr(), 0),
                S_OK
            );

            let mut loaded = 0u32;
            let mut unloaded = 99u32;
            assert_eq!(sym_get_number_modules(symbols, &mut loaded, &mut unloaded), S_OK);
            assert!(loaded >= 1);
            assert_eq!(unloaded, 0);

            let mut idx = 0u32;
            let mut base = 0u64;
            assert_eq!(
                sym_get_module_by_offset(symbols, 0x1000_0123, 0, &mut idx, &mut base),
                S_OK
            );
            assert_eq!(base, 0x1000_0000);

            let mut params = [DEBUG_MODULE_PARAMETERS::default(); 2];
            let bases = [0x1000_0001u64, 0x1000_0000u64];
            assert_eq!(
                sym_get_module_parameters(symbols, 2, bases.as_ptr(), 0, params.as_mut_ptr()),
                S_OK
            );
            assert_eq!(params[0].Base, DEBUG_INVALID_OFFSET);
            assert_eq!(params[1].Base, 0x1000_0000);
            assert_eq!(params[1].Size, 0x4000);

            let mut name_buf = [0u8; 64];
            let mut name_len = 0u32;
            assert_eq!(
                sym_get_module_name_string(
                    symbols,
                    DEBUG_MODNAME_IMAGE,
                    DEBUG_ANY_ID,
                    0x1000_0000,
                    name_buf.as_mut_ptr(),
                    name_buf.len() as u32,
                    &mut name_len
                ),
                S_OK
            );
            assert_eq!(crate::strings::read_ansi_z(name_buf.as_ptr(), 64), "C:\\app\\sample.dll");
            assert_eq!(name_len as usize, "C:\\app\\sample.dll".len() + 1);

            // ReadVirtual against live process memory.
            let sample_data: [u8; 8] = *b"MZ\x90\x00test";
            let mut out_buf = [0u8; 8];
            let mut nread = 0u32;
            assert_eq!(
                ds_read_virtual(
                    ds,
                    sample_data.as_ptr() as usize as u64,
                    out_buf.as_mut_ptr() as *mut c_void,
                    8,
                    &mut nread
                ),
                S_OK
            );
            assert_eq!(nread, 8);
            assert_eq!(out_buf, sample_data);

            assert_eq!(sym_remove_synthetic_module(symbols, 0x1000_0000), S_OK);
            assert_eq!(dc_detach_processes(client), S_OK);

            // Connect / ConnectWide error handling.
            let mut out_conn: *mut c_void = std::ptr::null_mut();
            assert_eq!(DebugConnect(std::ptr::null(), &IID_IDebugClient, &mut out_conn), E_INVALIDARG);
            assert_eq!(
                DebugConnect(b"tcp:port=5000,server=127.0.0.1\0".as_ptr(), &IID_IDebugClient, &mut out_conn),
                E_NOTIMPL
            );
            let wopts = crate::strings::to_wide_z("tcp:port=5000");
            assert_eq!(
                DebugConnectWide(wopts.as_ptr(), &IID_IDebugClient, &mut out_conn),
                E_NOTIMPL
            );

            assert_eq!(com_call_release(ds), 3);
            assert_eq!(com_call_release(symbols), 2);
            assert_eq!(com_call_release(control), 1);
            assert_eq!(com_call_release(client), 0);
        }
    }

    #[test]
    fn dataspaces2_and_sysobj3_vtable_slots_in_bounds() {
        unsafe {
            let mut client: *mut c_void = std::ptr::null_mut();
            assert_eq!(DebugCreate(&IID_IDebugClient, &mut client), S_OK);

            // IDebugDataSpaces2 has 29 slots (0..28); slot 28 is QueryVirtual.
            let mut ds2: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(client, &IID_IDebugDataSpaces2, &mut ds2), S_OK);
            let ds2_vtbl = std::ptr::read_unaligned(ds2 as *const *const usize);
            let query_virtual_fn: unsafe extern "win64" fn(*mut c_void, u64, *mut c_void) -> HRESULT =
                std::mem::transmute(*ds2_vtbl.add(28));
            assert_eq!(query_virtual_fn(ds2, 0x1000, std::ptr::null_mut()), E_NOTIMPL);

            // IDebugSystemObjects3 has 46 slots (0..45); slot 45 is GetCurrentSystemServerName.
            let mut sys3: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(client, &IID_IDebugSystemObjects3, &mut sys3), S_OK);
            let sys3_vtbl = std::ptr::read_unaligned(sys3 as *const *const usize);
            let get_srv_name_fn: unsafe extern "win64" fn(*mut c_void, LPSTR, u32, *mut u32) -> HRESULT =
                std::mem::transmute(*sys3_vtbl.add(45));
            assert_eq!(
                get_srv_name_fn(sys3, std::ptr::null_mut(), 0, std::ptr::null_mut()),
                E_NOTIMPL
            );

            assert_eq!(com_call_release(sys3), 2);
            assert_eq!(com_call_release(ds2), 1);
            assert_eq!(com_call_release(client), 0);
        }
    }

    #[test]
    fn write_virtual_safe_writable_overlap_and_readonly() {
        unsafe {
            let mut client: *mut c_void = std::ptr::null_mut();
            assert_eq!(DebugCreate(&IID_IDebugClient, &mut client), S_OK);
            let mut control: *mut c_void = std::ptr::null_mut();
            let mut ds: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(client, &IID_IDebugControl, &mut control), S_OK);
            assert_eq!(com_call_qi(client, &IID_IDebugDataSpaces, &mut ds), S_OK);

            let pid = current_pid();
            assert_eq!(dc_attach_process(client, 0, pid, DEBUG_ATTACH_NONINVASIVE), S_OK);
            assert_eq!(ctl_wait_for_event(control, 0, INFINITE), S_OK);

            // 1. Valid write to writable memory.
            let mut target = *b"0123456789abcdef";
            let src = *b"HELLO!";
            let mut written = 0u32;
            assert_eq!(
                ds_write_virtual(
                    ds,
                    target.as_mut_ptr() as usize as u64,
                    src.as_ptr() as *const c_void,
                    src.len() as u32,
                    &mut written
                ),
                S_OK
            );
            assert_eq!(written, 6);
            assert_eq!(&target[..6], b"HELLO!");

            // 2. Overlapping self-process write must be overlap-safe.
            let mut overlap = *b"ABCDEFGH";
            assert_eq!(
                ds_write_virtual(
                    ds,
                    overlap.as_mut_ptr().add(2) as usize as u64,
                    overlap.as_ptr() as *const c_void,
                    6,
                    &mut written
                ),
                S_OK
            );
            assert_eq!(written, 6);
            assert_eq!(&overlap, b"ABABCDEF");

            // 3. Read-only (PROT_READ) page must fail cleanly without faulting.
            let ro_page = libc::mmap(
                std::ptr::null_mut(),
                4096,
                libc::PROT_READ,
                libc::MAP_PRIVATE | libc::MAP_ANON,
                -1,
                0,
            );
            assert_ne!(ro_page, libc::MAP_FAILED);
            written = 99;
            assert_eq!(
                ds_write_virtual(
                    ds,
                    ro_page as usize as u64,
                    src.as_ptr() as *const c_void,
                    4,
                    &mut written
                ),
                0x8007_012Bu32 as i32
            );
            assert_eq!(written, 0);
            libc::munmap(ro_page, 4096);

            // 4. Executable (W^X RX) code page must fail cleanly without faulting.
            assert_eq!(
                ds_write_virtual(
                    ds,
                    ds_write_virtual as *const () as usize as u64,
                    src.as_ptr() as *const c_void,
                    4,
                    &mut written
                ),
                0x8007_012Bu32 as i32
            );
            assert_eq!(written, 0);

            // 5. Unmapped address must fail cleanly without faulting.
            assert_eq!(
                ds_write_virtual(ds, 0x0000_0000_DEAD_0000, src.as_ptr() as *const c_void, 4, &mut written),
                0x8007_012Bu32 as i32
            );

            assert_eq!(dc_detach_processes(client), S_OK);
            assert_eq!(com_call_release(ds), 2);
            assert_eq!(com_call_release(control), 1);
            assert_eq!(com_call_release(client), 0);
        }
    }

    #[repr(C)]
    struct MockCallback {
        vtbl: *const usize,
        refs: AtomicU32,
        drops: Arc<AtomicU32>,
    }

    unsafe extern "win64" fn mock_cb_qi(
        _this: *mut MockCallback,
        _riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        write_null_out(ppv);
        E_NOINTERFACE
    }

    unsafe extern "win64" fn mock_cb_addref(this: *mut MockCallback) -> u32 {
        (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
    }

    unsafe extern "win64" fn mock_cb_release(this: *mut MockCallback) -> u32 {
        let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
        if prev == 1 {
            let boxed = Box::from_raw(this);
            boxed.drops.fetch_add(1, Ordering::AcqRel);
            0
        } else {
            prev - 1
        }
    }

    fn mock_cb_vtbl() -> *const usize {
        static V: OnceLock<[usize; 3]> = OnceLock::new();
        register_vtable_once(&V, || {
            [
                mock_cb_qi as *const () as usize,
                mock_cb_addref as *const () as usize,
                mock_cb_release as *const () as usize,
            ]
        })
    }

    fn new_mock_cb(drops: Arc<AtomicU32>) -> *mut c_void {
        Box::into_raw(Box::new(MockCallback {
            vtbl: mock_cb_vtbl(),
            refs: AtomicU32::new(1),
            drops,
        })) as *mut c_void
    }

    #[test]
    fn retained_callbacks_refcount_and_concurrent_get_set() {
        unsafe {
            let mut client: *mut c_void = std::ptr::null_mut();
            assert_eq!(DebugCreate(&IID_IDebugClient, &mut client), S_OK);

            // Single-threaded refcount lifecycle check.
            let drops = Arc::new(AtomicU32::new(0));
            let cb = new_mock_cb(Arc::clone(&drops));
            assert_eq!(dc_set_output_callbacks(client, cb), S_OK);
            // Release caller's own ref; client now holds the sole reference via RetainedCom.
            assert_eq!(com_call_release(cb), 1);
            assert_eq!(drops.load(Ordering::Acquire), 0);

            let mut got: *mut c_void = std::ptr::null_mut();
            assert_eq!(dc_get_output_callbacks(client, &mut got), S_OK);
            assert_eq!(got, cb);
            assert_eq!(com_call_release(got), 1);

            // Concurrent Get/Set race stress test (must never UAF when setters drop old callbacks).
            let client_addr = client as usize;
            let drops_c = Arc::clone(&drops);
            let setter = std::thread::spawn(move || {
                let cli = client_addr as *mut c_void;
                for _ in 0..200 {
                    let fresh = new_mock_cb(Arc::clone(&drops_c));
                    assert_eq!(dc_set_output_callbacks(cli, fresh), S_OK);
                    com_call_release(fresh);
                    assert_eq!(dc_set_output_callbacks(cli, std::ptr::null_mut()), S_OK);
                }
            });
            let getter = std::thread::spawn(move || {
                let cli = client_addr as *mut c_void;
                for _ in 0..400 {
                    let mut p: *mut c_void = std::ptr::null_mut();
                    assert_eq!(dc_get_output_callbacks(cli, &mut p), S_OK);
                    if !p.is_null() {
                        com_call_release(p);
                    }
                }
            });
            setter.join().unwrap();
            getter.join().unwrap();

            assert_eq!(com_call_release(client), 0);
            // Initial 1 + 200 fresh callbacks must all have been released cleanly to 0.
            assert_eq!(drops.load(Ordering::Acquire), 201);
        }
    }
}
