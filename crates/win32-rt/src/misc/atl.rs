// Ported from Wine 11.23 dlls/atl/ (LGPL-2.1-or-later)
//! `atl.dll` — Active Template Library (ATL 3.0) runtime.
//!
//! Provides COM helper utilities (`AtlAdvise`, `AtlUnadvise`, `AtlInternalQueryInterface`,
//! `AtlComPtrAssign`, `AtlComQIPtrAssign`, in-proc stream marshaling), module lifecycle
//! (`AtlModuleInit`, `AtlModuleTerm`, `AtlModuleGetClassObject`,
//! `AtlModuleRegisterClassObjects`, `AtlModuleRevokeClassObjects`, `AtlModuleRegisterServer`,
//! `AtlModuleUnregisterServer*`, `AtlModuleAddTermFunc`, `AtlModuleAddCreateWndData`,
//! `AtlModuleExtractCreateWndData`, `AtlModuleRegisterWndClassInfo*`), ActiveX control
//! hosting (`AtlAxWinInit`, `AtlAxAttachControl`, `AtlAxCreateControl*`, `AtlAxGetControl`,
//! `AtlAxGetHost`, `AtlAxCreateDialog*`, `AtlAxDialogBox*`), ATL Registrar COM object
//! (`CLSID_Registrar` / `IRegistrar`), and GDI/message-loop helpers (`AtlCreateTargetDC`,
//! `AtlHiMetricToPixel`, `AtlPixelToHiMetric`, `AtlDevModeW2A`, `AtlWaitWithMessageLoop`).

use crate::advapi32::{
    RegCloseKey, RegCreateKeyExW, RegDeleteKeyW, RegDeleteTreeW, RegOpenKeyExW, RegSetValueExW,
};
use crate::com::{
    ComObj, Guid, IID_IClassFactory, IID_IConnectionPointContainer, IID_IDispatch, IID_IPersist,
    IID_IUnknown, com_add_ref, com_call_add_ref, com_call_qi, com_call_release, com_call_slot_raw,
    com_release, guid, qi_helper, read_guid, register_vtable_once, register_vtbl_struct,
    write_guid, write_null_out,
};
use crate::kernel32::file::{CreateFileW, GetFileSize, ReadFile};
use crate::kernel32::memory::GetProcessHeap;
use crate::kernel32::module::{
    FindResourceW, FreeResource, GetModuleFileNameW, GetModuleHandleW, LoadResource, LockResource,
    SizeofResource,
};
use crate::kernel32::threads::{CloseHandle, GetCurrentThreadId};
use crate::misc::gdi32::{CreateDCW, GetDeviceCaps};
use crate::misc::ole32::{
    CLSIDFromProgID, CLSIDFromString, CoCreateInstance, CoRegisterClassObject, CoRevokeClassObject,
    CreateStreamOnHGlobal, OleInitialize,
};
use crate::misc::oleaut32::{SetErrorInfo, SysAllocString, SysFreeString};
use crate::strings;
use crate::sync::{
    CriticalSection, DeleteCriticalSection, EnterCriticalSection, InitializeCriticalSection,
    LeaveCriticalSection,
};
use crate::types::*;
use crate::user32::class::{
    GetClassInfoExA, GetClassInfoExW, RegisterClassExA, RegisterClassExW, WNDCLASSEX,
};
use crate::user32::cursor::{LoadCursorA, LoadCursorW};
use crate::user32::defproc::DefWindowProcW;
use crate::user32::dialog::{CreateDialogIndirectParamW, DialogBoxIndirectParamW};
use crate::user32::message::{
    DispatchMessageW, GetMessageW, MsgWaitForMultipleObjects, TranslateMessage,
};
use crate::user32::misc::RegisterWindowMessageW;
use crate::user32::window::{
    GetDC, GetPropW, GetWindowTextLengthW, GetWindowTextW, ReleaseDC, RemovePropW, SetPropW,
    SetWindowLongPtrW,
};
use crate::user32::{ATOM, LPARAM, LRESULT, MSG, WPARAM};
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];

pub static ORDINALS: &[(u16, &str)] = &[
    (1, "DllCanUnloadNow"),
    (2, "DllGetClassObject"),
    (3, "DllRegisterServer"),
    (4, "DllUnregisterServer"),
    (10, "AtlAdvise"),
    (11, "AtlUnadvise"),
    (12, "AtlFreeMarshalStream"),
    (13, "AtlMarshalPtrInProc"),
    (14, "AtlUnmarshalPtr"),
    (15, "AtlModuleGetClassObject"),
    (16, "AtlModuleInit"),
    (17, "AtlModuleRegisterClassObjects"),
    (18, "AtlModuleRegisterServer"),
    (19, "AtlModuleRegisterTypeLib"),
    (20, "AtlModuleRevokeClassObjects"),
    (21, "AtlModuleTerm"),
    (22, "AtlModuleUnregisterServer"),
    (23, "AtlModuleUpdateRegistryFromResourceD"),
    (24, "AtlWaitWithMessageLoop"),
    (25, "AtlSetErrorInfo"),
    (26, "AtlCreateTargetDC"),
    (27, "AtlHiMetricToPixel"),
    (28, "AtlPixelToHiMetric"),
    (29, "AtlDevModeW2A"),
    (30, "AtlComPtrAssign"),
    (31, "AtlComQIPtrAssign"),
    (32, "AtlInternalQueryInterface"),
    (34, "AtlGetVersion"),
    (35, "AtlAxDialogBoxW"),
    (36, "AtlAxDialogBoxA"),
    (37, "AtlAxCreateDialogW"),
    (38, "AtlAxCreateDialogA"),
    (39, "AtlAxCreateControl"),
    (40, "AtlAxCreateControlEx"),
    (41, "AtlAxAttachControl"),
    (42, "AtlAxWinInit"),
    (43, "AtlModuleAddCreateWndData"),
    (44, "AtlModuleExtractCreateWndData"),
    (45, "AtlModuleRegisterWndClassInfoW"),
    (46, "AtlModuleRegisterWndClassInfoA"),
    (47, "AtlAxGetControl"),
    (48, "AtlAxGetHost"),
    (49, "AtlRegisterClassCategoriesHelper"),
    (50, "AtlIPersistStreamInit_Load"),
    (51, "AtlIPersistStreamInit_Save"),
    (52, "AtlIPersistPropertyBag_Load"),
    (53, "AtlIPersistPropertyBag_Save"),
    (54, "AtlGetObjectSourceInterface"),
    (55, "AtlModuleUnRegisterTypeLib"),
    (56, "AtlModuleLoadTypeLib"),
    (57, "AtlModuleUnregisterServerEx"),
    (58, "AtlModuleAddTermFunc"),
];

// ---------------------------------------------------------------------------
// Constants & GUIDs
// ---------------------------------------------------------------------------

pub(crate) const ATL_VER_30: DWORD = 0x0300;
pub(crate) const ATL_VER_110: DWORD = 0x0B00;

const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;
const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110u32 as i32;
const CO_E_CLASSSTRING: HRESULT = 0x8004_01F3u32 as i32;
const DISP_E_EXCEPTION: HRESULT = 0x8002_0009u32 as i32;
const TYPE_E_CANTLOADLIBRARY: HRESULT = 0x8002_9C4Au32 as i32;
const STG_E_INVALIDPOINTER: HRESULT = 0x8003_0009u32 as i32;

const LOGPIXELSX: i32 = 88;
const LOGPIXELSY: i32 = 90;
const HIMETRIC_PER_INCH: i64 = 2540;

pub(crate) const CS_DBLCLKS: u32 = 0x0008;
pub(crate) const CS_GLOBALCLASS: u32 = 0x4000;
const WM_CREATE: UINT = 0x0001;
const WM_NCDESTROY: UINT = 0x0082;
const GWLP_WNDPROC: i32 = -4;
const QS_ALLINPUT: u32 = 0x04FF;
const CLSCTX_ALL: u32 = 0x17;
const OLECLOSE_NOSAVE: u32 = 1;
const RT_DIALOG: usize = 5;
const DS_SETFONT: u32 = 0x40;
const DS_SHELLFONT: u32 = 0x48;

const REG_SZ: u32 = 1;
const REG_BINARY: u32 = 3;
const REG_DWORD: u32 = 4;
const KEY_ALL_ACCESS: u32 = 0x000F_003F;
const KEY_READ: u32 = 0x0002_0019;

const HKEY_CLASSES_ROOT: HANDLE = 0x8000_0000usize as HANDLE;
const HKEY_CURRENT_USER: HANDLE = 0x8000_0001usize as HANDLE;
const HKEY_LOCAL_MACHINE: HANDLE = 0x8000_0002usize as HANDLE;
const HKEY_USERS: HANDLE = 0x8000_0003usize as HANDLE;
const HKEY_PERFORMANCE_DATA: HANDLE = 0x8000_0004usize as HANDLE;
const HKEY_CURRENT_CONFIG: HANDLE = 0x8000_0005usize as HANDLE;
const HKEY_DYN_DATA: HANDLE = 0x8000_0006usize as HANDLE;

const ATL_MARSHAL_MAGIC: u32 = 0x4154_4C4D; // "ATLM"

pub(crate) const CLSID_Registrar: Guid = guid("44ec053a-400f-11d0-9dcd-00a0c90391d3");
const IID_IRegistrarBase: Guid = guid("e21f8a85-b05d-4243-8183-c7cb405588f7");
const IID_IRegistrar: Guid = guid("44ec053b-400f-11d0-9dcd-00a0c90391d3");
const IID_IErrorInfo: Guid = guid("1cf2b120-547d-101b-8e65-08002b2bd119");
const IID_IOleObject: Guid = guid("00000112-0000-0000-c000-000000000046");
const IID_IOleWindow: Guid = guid("00000114-0000-0000-c000-000000000046");
const IID_IOleInPlaceUIWindow: Guid = guid("00000115-0000-0000-c000-000000000046");
const IID_IOleClientSite: Guid = guid("00000118-0000-0000-c000-000000000046");
const IID_IOleContainer: Guid = guid("0000011b-0000-0000-c000-000000000046");
const IID_IOleInPlaceSite: Guid = guid("00000119-0000-0000-c000-000000000046");
const IID_IOleInPlaceSiteEx: Guid = guid("9c2cad80-3424-11cf-b670-00aa004cd6d8");
const IID_IOleInPlaceSiteWindowless: Guid = guid("922eada0-3424-11cf-b670-00aa004cd6d8");
const IID_IOleInPlaceFrame: Guid = guid("00000116-0000-0000-c000-000000000046");
const IID_IOleControlSite: Guid = guid("b196b289-bab4-101a-b69c-00aa00341d07");
const IID_IPersistStreamInit: Guid = guid("7fd52380-4e07-101b-ae2d-08002b2ec713");
const IID_IProvideClassInfo2: Guid = guid("a6bc3ac0-dbaa-11ce-9de3-00aa004bb851");
const CLSID_WebBrowser: Guid = guid("8856f961-340a-11d0-a96b-00c04fd705a2");

const ATL_CATMAP_ENTRY_END: i32 = 0;
const ATL_CATMAP_ENTRY_IMPLEMENTED: i32 = 1;

// ---------------------------------------------------------------------------
// MSVC x64 ATL Struct Layouts
// ---------------------------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy)]
pub struct AtlIntmapEntry {
    pub piid: *const Guid,
    pub dw: usize,
    pub p_func: usize,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct AtlTermFuncElem {
    pub p_func: usize,
    pub dw: usize,
    pub p_next: *mut AtlTermFuncElem,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct AtlCreateWndData {
    pub p_this: *mut c_void,
    pub thread_id: DWORD,
    pub _pad: u32,
    pub p_next: *mut AtlCreateWndData,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct AtlObjMapEntryV1 {
    pub pclsid: *const Guid,
    pub pfn_update_registry: usize,
    pub pfn_get_class_object: usize,
    pub pfn_create_instance: usize,
    pub p_cf: *mut c_void,
    pub dw_register: DWORD,
    pub _pad: u32,
    pub pfn_get_object_description: usize,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct AtlObjMapEntry {
    pub v1: AtlObjMapEntryV1,
    pub pfn_get_category_map: usize,
    pub pfn_object_main: usize,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct AtlObjMapCache {
    pub p_cf: *mut c_void,
    pub dw_register: DWORD,
    pub _pad: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct AtlObjMapEntry110 {
    pub pclsid: *const Guid,
    pub pfn_update_registry: usize,
    pub pfn_get_class_object: usize,
    pub pfn_create_instance: usize,
    pub p_cache: *mut AtlObjMapCache,
    pub pfn_get_object_description: usize,
    pub pfn_get_category_map: usize,
    pub pfn_object_main: usize,
}

#[repr(C)]
pub struct AtlModuleW {
    pub cb_size: UINT,
    pub _pad0: u32,
    pub h_inst: HINSTANCE,
    pub h_inst_resource: HINSTANCE,
    pub h_inst_typelib: HINSTANCE,
    pub p_obj_map: *mut AtlObjMapEntry,
    pub lock_cnt: LONG,
    pub _pad1: u32,
    pub h_heap: HANDLE,
    pub cs_type_info_holder: CriticalSection,
    pub cs_window_create: CriticalSection,
    pub cs_obj_map: CriticalSection,
    pub dw_atl_build_ver: DWORD,
    pub _pad2: u32,
    pub p_create_wnd_list: *mut AtlCreateWndData,
    pub b_destroy_heap: BOOL,
    pub _pad3: u32,
    pub pguid_ver: *mut Guid,
    pub dw_heaps: DWORD,
    pub _pad4: u32,
    pub ph_heaps: *mut HANDLE,
    pub n_heap: i32,
    pub _pad5: u32,
    pub p_term_funcs: *mut AtlTermFuncElem,
}

const ATL_VER1_SIZE: usize = std::mem::offset_of!(AtlModuleW, dw_atl_build_ver);

#[repr(C)]
pub struct AtlModule70 {
    pub cb_size: UINT,
    pub lock_cnt: LONG,
    pub p_term_funcs: *mut AtlTermFuncElem,
    pub cs_static_data_init: CriticalSection,
}

#[repr(C)]
pub struct AtlWinModule70 {
    pub cb_size: UINT,
    pub _pad: u32,
    pub cs_window_create: CriticalSection,
    pub p_create_wnd_list: *mut AtlCreateWndData,
    pub atoms_ptr: *mut ATOM,
    pub atoms_size: i32,
    pub atoms_alloc: i32,
}

#[repr(C)]
pub struct AtlComModule70 {
    pub cb_size: UINT,
    pub _pad: u32,
    pub h_inst_typelib: HINSTANCE,
    pub pp_auto_obj_map_first: *mut *mut AtlObjMapEntry110,
    pub pp_auto_obj_map_last: *mut *mut AtlObjMapEntry110,
    pub cs_obj_map: CriticalSection,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct AtlRegMapEntry {
    pub sz_key: LPCWSTR,
    pub sz_data: LPCWSTR,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct AtlCatMapEntry {
    pub i_type: i32,
    pub _pad: u32,
    pub pcatid: *const Guid,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Sizel {
    pub cx: i32,
    pub cy: i32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DvTargetDevice {
    pub td_size: u32,
    pub td_driver_name_offset: u16,
    pub td_device_name_offset: u16,
    pub td_port_name_offset: u16,
    pub td_ext_devmode_offset: u16,
}

#[repr(C)]
pub struct AtlWndClassInfoA {
    pub wc: WNDCLASSEX,
    pub lpsz_orig_name: LPCSTR,
    pub p_wnd_proc: usize,
    pub lpsz_cursor_id: LPCSTR,
    pub b_system_cursor: BOOL,
    pub atom: ATOM,
    pub sz_auto_name: [u8; 21],
}

#[repr(C)]
pub struct AtlWndClassInfoW {
    pub wc: WNDCLASSEX,
    pub lpsz_orig_name: LPCWSTR,
    pub p_wnd_proc: usize,
    pub lpsz_cursor_id: LPCWSTR,
    pub b_system_cursor: BOOL,
    pub atom: ATOM,
    pub sz_auto_name: [u16; 21],
}

#[inline]
fn is_intresource(p: usize) -> bool {
    (p >> 16) == 0
}

#[inline]
unsafe fn com_call_slot(
    obj: *mut c_void,
    slot: usize,
    a1: u64,
    a2: u64,
    a3: u64,
    a4: u64,
    a5: u64,
    a6: u64,
    a7: u64,
) -> u64 {
    com_call_slot_raw(obj, slot, &[a1, a2, a3, a4, a5, a6, a7]).unwrap_or(E_POINTER as u32 as u64)
}

unsafe fn read_wide_z(p: *const u16) -> String {
    if p.is_null() {
        return String::new();
    }
    String::from_utf16_lossy(&strings::wide_vec_unaligned(p))
}

unsafe fn read_ansi_z(p: *const u8) -> String {
    if p.is_null() {
        return String::new();
    }
    let mut bytes = Vec::new();
    let mut cur = p;
    loop {
        let b = std::ptr::read_unaligned(cur);
        if b == 0 {
            break;
        }
        bytes.push(b);
        cur = cur.add(1);
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

// ---------------------------------------------------------------------------
// Core COM Helpers (shared by atl.dll & atl110.dll)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn AtlAdvise(
    p_unk_cp: *mut c_void,
    p_unk: *mut c_void,
    iid: *const Guid,
    pdw: *mut DWORD,
) -> HRESULT {
    if p_unk_cp.is_null() || iid.is_null() {
        return E_INVALIDARG;
    }
    let mut container: *mut c_void = std::ptr::null_mut();
    let hr = com_call_qi(p_unk_cp, &IID_IConnectionPointContainer, &mut container);
    if hr < 0 {
        return hr;
    }
    let mut cp: *mut c_void = std::ptr::null_mut();
    // IConnectionPointContainer::FindConnectionPoint is vtable slot 4
    let hr = com_call_slot(
        container,
        4,
        iid as u64,
        (&mut cp as *mut *mut c_void) as u64,
        0,
        0,
        0,
        0,
        0,
    ) as HRESULT;
    com_call_release(container);
    if hr < 0 {
        return hr;
    }
    // IConnectionPoint::Advise is vtable slot 5
    let hr = com_call_slot(cp, 5, p_unk as u64, pdw as u64, 0, 0, 0, 0, 0) as HRESULT;
    com_call_release(cp);
    hr
}

pub unsafe extern "win64" fn AtlUnadvise(
    p_unk_cp: *mut c_void,
    iid: *const Guid,
    dw: DWORD,
) -> HRESULT {
    if p_unk_cp.is_null() || iid.is_null() {
        return E_INVALIDARG;
    }
    let mut container: *mut c_void = std::ptr::null_mut();
    let hr = com_call_qi(p_unk_cp, &IID_IConnectionPointContainer, &mut container);
    if hr < 0 {
        return hr;
    }
    let mut cp: *mut c_void = std::ptr::null_mut();
    let hr = com_call_slot(
        container,
        4,
        iid as u64,
        (&mut cp as *mut *mut c_void) as u64,
        0,
        0,
        0,
        0,
        0,
    ) as HRESULT;
    com_call_release(container);
    if hr < 0 {
        return hr;
    }
    // IConnectionPoint::Unadvise is vtable slot 6
    let hr = com_call_slot(cp, 6, dw as u64, 0, 0, 0, 0, 0, 0) as HRESULT;
    com_call_release(cp);
    hr
}

#[repr(C, packed)]
#[derive(Clone, Copy)]
struct InProcMarshalPacket {
    magic: u32,
    _reserved: u32,
    iid: Guid,
    obj_ptr: usize,
}

/// In-proc COM stream marshaling backed by `CreateStreamOnHGlobal`.
pub unsafe extern "win64" fn AtlMarshalPtrInProc(
    p_unk: *mut c_void,
    iid: *const Guid,
    pp_stm: *mut *mut c_void,
) -> HRESULT {
    if pp_stm.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_stm);
    if p_unk.is_null() || iid.is_null() {
        return E_INVALIDARG;
    }
    let mut iface: *mut c_void = std::ptr::null_mut();
    let hr = com_call_qi(p_unk, iid, &mut iface);
    if hr < 0 {
        return hr;
    }
    let mut stm: *mut c_void = std::ptr::null_mut();
    let hr = CreateStreamOnHGlobal(std::ptr::null_mut(), TRUE, &mut stm);
    if hr < 0 {
        com_call_release(iface);
        return hr;
    }
    let packet = InProcMarshalPacket {
        magic: ATL_MARSHAL_MAGIC,
        _reserved: 0,
        iid: std::ptr::read_unaligned(iid),
        obj_ptr: iface as usize,
    };
    let mut written: u32 = 0;
    // IStream::Write is slot 4
    let hr = com_call_slot(
        stm,
        4,
        (&packet as *const InProcMarshalPacket) as u64,
        std::mem::size_of::<InProcMarshalPacket>() as u64,
        (&mut written as *mut u32) as u64,
        0,
        0,
        0,
        0,
    ) as HRESULT;
    if hr < 0 || written as usize != std::mem::size_of::<InProcMarshalPacket>() {
        com_call_release(iface);
        com_call_release(stm);
        return if hr < 0 { hr } else { E_FAIL };
    }
    // Seek back to start (IStream::Seek is slot 5, STREAM_SEEK_SET = 0)
    let _ = com_call_slot(stm, 5, 0, 0, 0, 0, 0, 0, 0);
    std::ptr::write_unaligned(pp_stm, stm);
    S_OK
}

pub unsafe extern "win64" fn AtlUnmarshalPtr(
    stm: *mut c_void,
    iid: *const Guid,
    pp_unk: *mut *mut c_void,
) -> HRESULT {
    if pp_unk.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_unk);
    if stm.is_null() || iid.is_null() {
        return E_INVALIDARG;
    }
    let mut packet = InProcMarshalPacket {
        magic: 0,
        _reserved: 0,
        iid: Guid::ZERO,
        obj_ptr: 0,
    };
    let mut read: u32 = 0;
    // IStream::Read is slot 3
    let hr = com_call_slot(
        stm,
        3,
        (&mut packet as *mut InProcMarshalPacket) as u64,
        std::mem::size_of::<InProcMarshalPacket>() as u64,
        (&mut read as *mut u32) as u64,
        0,
        0,
        0,
        0,
    ) as HRESULT;
    if hr < 0
        || read as usize != std::mem::size_of::<InProcMarshalPacket>()
        || packet.magic != ATL_MARSHAL_MAGIC
        || packet.obj_ptr == 0
    {
        return STG_E_INVALIDPOINTER;
    }
    let iface = packet.obj_ptr as *mut c_void;
    // Invalidate the marshaled packet in `stm` before releasing so a subsequent
    // `AtlFreeMarshalStream` does not release the consumed reference a second time.
    let zero_pkt = InProcMarshalPacket {
        magic: 0,
        _reserved: 0,
        iid: Guid::ZERO,
        obj_ptr: 0,
    };
    let mut written: u32 = 0;
    let _ = com_call_slot(stm, 5, 0, 0, 0, 0, 0, 0, 0);
    let _ = com_call_slot(
        stm,
        4,
        (&zero_pkt as *const InProcMarshalPacket) as u64,
        std::mem::size_of::<InProcMarshalPacket>() as u64,
        (&mut written as *mut u32) as u64,
        0,
        0,
        0,
        0,
    );
    let hr = com_call_qi(iface, iid, pp_unk);
    com_call_release(iface);
    hr
}

pub unsafe extern "win64" fn AtlFreeMarshalStream(stm: *mut c_void) -> HRESULT {
    if stm.is_null() {
        return S_OK;
    }
    // Seek to 0 and release marshaled interface if still present.
    let _ = com_call_slot(stm, 5, 0, 0, 0, 0, 0, 0, 0);
    let mut packet = InProcMarshalPacket {
        magic: 0,
        _reserved: 0,
        iid: Guid::ZERO,
        obj_ptr: 0,
    };
    let mut read: u32 = 0;
    let hr = com_call_slot(
        stm,
        3,
        (&mut packet as *mut InProcMarshalPacket) as u64,
        std::mem::size_of::<InProcMarshalPacket>() as u64,
        (&mut read as *mut u32) as u64,
        0,
        0,
        0,
        0,
    ) as HRESULT;
    if hr >= 0
        && read as usize == std::mem::size_of::<InProcMarshalPacket>()
        && packet.magic == ATL_MARSHAL_MAGIC
        && packet.obj_ptr != 0
    {
        let zero_pkt = InProcMarshalPacket {
            magic: 0,
            _reserved: 0,
            iid: Guid::ZERO,
            obj_ptr: 0,
        };
        let mut written: u32 = 0;
        let _ = com_call_slot(stm, 5, 0, 0, 0, 0, 0, 0, 0);
        let _ = com_call_slot(
            stm,
            4,
            (&zero_pkt as *const InProcMarshalPacket) as u64,
            std::mem::size_of::<InProcMarshalPacket>() as u64,
            (&mut written as *mut u32) as u64,
            0,
            0,
            0,
            0,
        );
        com_call_release(packet.obj_ptr as *mut c_void);
    }
    com_call_release(stm);
    S_OK
}

pub unsafe extern "win64" fn AtlComPtrAssign(
    pp: *mut *mut c_void,
    p: *mut c_void,
) -> *mut c_void {
    if pp.is_null() {
        return std::ptr::null_mut();
    }
    if !p.is_null() {
        com_call_add_ref(p);
    }
    let old = std::ptr::read_unaligned(pp);
    if !old.is_null() {
        com_call_release(old);
    }
    std::ptr::write_unaligned(pp, p);
    p
}

pub unsafe extern "win64" fn AtlComQIPtrAssign(
    pp: *mut *mut c_void,
    p: *mut c_void,
    riid: *const Guid,
) -> *mut c_void {
    if pp.is_null() {
        return std::ptr::null_mut();
    }
    let mut new_p: *mut c_void = std::ptr::null_mut();
    if !p.is_null() && !riid.is_null() {
        let _ = com_call_qi(p, riid, &mut new_p);
    }
    let old = std::ptr::read_unaligned(pp);
    if !old.is_null() {
        com_call_release(old);
    }
    std::ptr::write_unaligned(pp, new_p);
    new_p
}

pub unsafe extern "win64" fn AtlInternalQueryInterface(
    this: *mut c_void,
    p_entries: *const AtlIntmapEntry,
    iid: *const Guid,
    ppv_object: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() || p_entries.is_null() {
        return E_INVALIDARG;
    }
    if ppv_object.is_null() || iid.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv_object);

    let target_iid = std::ptr::read_unaligned(iid);
    if target_iid == IID_IUnknown {
        let first = std::ptr::read_unaligned(p_entries);
        let unk = (this as *mut u8).wrapping_add(first.dw) as *mut c_void;
        std::ptr::write_unaligned(ppv_object, unk);
        com_call_add_ref(unk);
        return S_OK;
    }

    let mut i = 0usize;
    loop {
        let entry = std::ptr::read_unaligned(p_entries.add(i));
        if entry.p_func == 0 {
            break;
        }
        let matches = entry.piid.is_null() || std::ptr::read_unaligned(entry.piid) == target_iid;
        if matches {
            if entry.p_func == 1 {
                let iface = (this as *mut u8).wrapping_add(entry.dw) as *mut c_void;
                std::ptr::write_unaligned(ppv_object, iface);
                com_call_add_ref(iface);
                return S_OK;
            } else {
                let rc = crate::call_guest8(
                    entry.p_func,
                    this as u64,
                    iid as u64,
                    ppv_object as u64,
                    entry.dw as u64,
                    0,
                    0,
                    0,
                    0,
                ) as HRESULT;
                if rc == S_OK || !entry.piid.is_null() {
                    return rc;
                }
            }
        }
        i += 1;
    }
    E_NOINTERFACE
}

// ---------------------------------------------------------------------------
// Error Info, GDI & Message Loop Helpers
// ---------------------------------------------------------------------------

struct AtlErrorInfoInner {
    guid: Guid,
    source: *mut u16,
    description: *mut u16,
    help_file: *mut u16,
    help_context: DWORD,
}

impl Drop for AtlErrorInfoInner {
    fn drop(&mut self) {
        unsafe {
            SysFreeString(self.source);
            SysFreeString(self.description);
            SysFreeString(self.help_file);
        }
    }
}

unsafe extern "win64" fn atl_error_info_qi(
    this: *mut ComObj<AtlErrorInfoInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IErrorInfo])
}

unsafe extern "win64" fn atl_error_info_get_guid(
    this: *mut ComObj<AtlErrorInfoInner>,
    pguid: *mut Guid,
) -> HRESULT {
    if pguid.is_null() {
        return E_POINTER;
    }
    write_guid(pguid, ComObj::inner(this).guid);
    S_OK
}

unsafe extern "win64" fn atl_error_info_get_source(
    this: *mut ComObj<AtlErrorInfoInner>,
    pbstr: *mut *mut u16,
) -> HRESULT {
    if pbstr.is_null() {
        return E_POINTER;
    }
    let src = ComObj::inner(this).source;
    let copy = if src.is_null() { std::ptr::null_mut() } else { SysAllocString(src) };
    std::ptr::write_unaligned(pbstr, copy);
    S_OK
}

unsafe extern "win64" fn atl_error_info_get_description(
    this: *mut ComObj<AtlErrorInfoInner>,
    pbstr: *mut *mut u16,
) -> HRESULT {
    if pbstr.is_null() {
        return E_POINTER;
    }
    let desc = ComObj::inner(this).description;
    let copy = if desc.is_null() { std::ptr::null_mut() } else { SysAllocString(desc) };
    std::ptr::write_unaligned(pbstr, copy);
    S_OK
}

unsafe extern "win64" fn atl_error_info_get_help_file(
    this: *mut ComObj<AtlErrorInfoInner>,
    pbstr: *mut *mut u16,
) -> HRESULT {
    if pbstr.is_null() {
        return E_POINTER;
    }
    let hf = ComObj::inner(this).help_file;
    let copy = if hf.is_null() { std::ptr::null_mut() } else { SysAllocString(hf) };
    std::ptr::write_unaligned(pbstr, copy);
    S_OK
}

unsafe extern "win64" fn atl_error_info_get_help_context(
    this: *mut ComObj<AtlErrorInfoInner>,
    pdw: *mut DWORD,
) -> HRESULT {
    if pdw.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(pdw, ComObj::inner(this).help_context);
    S_OK
}

fn atl_error_info_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 8]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            atl_error_info_qi as *const () as usize,
            com_add_ref::<AtlErrorInfoInner> as *const () as usize,
            com_release::<AtlErrorInfoInner> as *const () as usize,
            atl_error_info_get_guid as *const () as usize,
            atl_error_info_get_source as *const () as usize,
            atl_error_info_get_description as *const () as usize,
            atl_error_info_get_help_file as *const () as usize,
            atl_error_info_get_help_context as *const () as usize,
        ]
    })
}

pub unsafe extern "win64" fn AtlSetErrorInfo(
    _pclsid: *const Guid,
    lpsz_desc: LPCWSTR,
    dw_help_id: DWORD,
    lpsz_help_file: LPCWSTR,
    iid: *const Guid,
    h_res: HRESULT,
    _h_inst: HINSTANCE,
) -> HRESULT {
    let g = read_guid(iid).unwrap_or(Guid::ZERO);
    let desc = if !lpsz_desc.is_null() && !is_intresource(lpsz_desc as usize) {
        SysAllocString(lpsz_desc)
    } else {
        std::ptr::null_mut()
    };
    let help = if !lpsz_help_file.is_null() {
        SysAllocString(lpsz_help_file)
    } else {
        std::ptr::null_mut()
    };
    let obj = ComObj::new(
        atl_error_info_vtbl(),
        AtlErrorInfoInner {
            guid: g,
            source: std::ptr::null_mut(),
            description: desc,
            help_file: help,
            help_context: dw_help_id,
        },
    );
    let _ = SetErrorInfo(0, obj as *mut c_void);
    ComObj::release(obj);
    if h_res == 0 { DISP_E_EXCEPTION } else { h_res }
}

pub unsafe extern "win64" fn AtlCreateTargetDC(
    hdc: usize,
    dv: *const DvTargetDevice,
) -> usize {
    let mut driver: LPCWSTR = std::ptr::null();
    let mut device: LPCWSTR = std::ptr::null();
    let mut port: LPCWSTR = std::ptr::null();
    let mut devmode: *const u8 = std::ptr::null();
    let display_w = strings::to_wide_z("display");

    if !dv.is_null() {
        let hdr = std::ptr::read_unaligned(dv);
        let base = dv as *const u8;
        if hdr.td_driver_name_offset != 0 {
            driver = base.add(hdr.td_driver_name_offset as usize) as LPCWSTR;
        }
        if hdr.td_device_name_offset != 0 {
            device = base.add(hdr.td_device_name_offset as usize) as LPCWSTR;
        }
        if hdr.td_port_name_offset != 0 {
            port = base.add(hdr.td_port_name_offset as usize) as LPCWSTR;
        }
        if hdr.td_ext_devmode_offset != 0 {
            devmode = base.add(hdr.td_ext_devmode_offset as usize);
        }
    } else {
        if hdc != 0 {
            return hdc;
        }
        driver = display_w.as_ptr();
    }
    CreateDCW(driver, device, port, devmode)
}

pub unsafe extern "win64" fn AtlHiMetricToPixel(
    lp_hi_metric: *const Sizel,
    lp_pix: *mut Sizel,
) {
    if lp_hi_metric.is_null() || lp_pix.is_null() {
        return;
    }
    let hm = std::ptr::read_unaligned(lp_hi_metric);
    let dc = GetDC(std::ptr::null_mut());
    let dpi_x = GetDeviceCaps(dc, LOGPIXELSX).max(1) as i64;
    let dpi_y = GetDeviceCaps(dc, LOGPIXELSY).max(1) as i64;
    ReleaseDC(std::ptr::null_mut(), dc);
    let cx = ((hm.cx as i64) * dpi_x + if hm.cx >= 0 { HIMETRIC_PER_INCH / 2 } else { -(HIMETRIC_PER_INCH / 2) }) / HIMETRIC_PER_INCH;
    let cy = ((hm.cy as i64) * dpi_y + if hm.cy >= 0 { HIMETRIC_PER_INCH / 2 } else { -(HIMETRIC_PER_INCH / 2) }) / HIMETRIC_PER_INCH;
    std::ptr::write_unaligned(lp_pix, Sizel { cx: cx as i32, cy: cy as i32 });
}

pub unsafe extern "win64" fn AtlPixelToHiMetric(
    lp_pix: *const Sizel,
    lp_hi_metric: *mut Sizel,
) {
    if lp_pix.is_null() || lp_hi_metric.is_null() {
        return;
    }
    let px = std::ptr::read_unaligned(lp_pix);
    let dc = GetDC(std::ptr::null_mut());
    let dpi_x = GetDeviceCaps(dc, LOGPIXELSX).max(1) as i64;
    let dpi_y = GetDeviceCaps(dc, LOGPIXELSY).max(1) as i64;
    ReleaseDC(std::ptr::null_mut(), dc);
    let cx = ((px.cx as i64) * HIMETRIC_PER_INCH + if px.cx >= 0 { dpi_x / 2 } else { -(dpi_x / 2) }) / dpi_x;
    let cy = ((px.cy as i64) * HIMETRIC_PER_INCH + if px.cy >= 0 { dpi_y / 2 } else { -(dpi_y / 2) }) / dpi_y;
    std::ptr::write_unaligned(lp_hi_metric, Sizel { cx: cx as i32, cy: cy as i32 });
}

/// Converts a `DEVMODEW` (220-byte fixed header + `dmDriverExtra`) into `DEVMODEA` (156-byte header + extra).
pub unsafe extern "win64" fn AtlDevModeW2A(
    lp_dev_mode_a: *mut u8,
    lp_dev_mode_w: *const u8,
) -> *mut u8 {
    if lp_dev_mode_a.is_null() || lp_dev_mode_w.is_null() {
        return std::ptr::null_mut();
    }
    // Convert dmDeviceName[32] (UTF-16 at +0..+64 -> ANSI at +0..+32)
    for i in 0..32 {
        let ch = std::ptr::read_unaligned(lp_dev_mode_w.add(i * 2) as *const u16);
        let b = if ch <= 0x7F { ch as u8 } else { b'?' };
        std::ptr::write_unaligned(lp_dev_mode_a.add(i), b);
    }
    // Copy middle fields (dmSpecVersion..dmYResolution): 38 bytes (W:+64..+102 -> A:+32..+70)
    std::ptr::copy_nonoverlapping(lp_dev_mode_w.add(64), lp_dev_mode_a.add(32), 38);
    // Update dmSize (offset 36 in DEVMODEA) to 156
    std::ptr::write_unaligned(lp_dev_mode_a.add(36) as *mut u16, 156u16);
    let driver_extra = std::ptr::read_unaligned(lp_dev_mode_w.add(70) as *const u16);
    // Convert dmFormName[32] (UTF-16 at +102..+166 -> ANSI at +70..+102)
    for i in 0..32 {
        let ch = std::ptr::read_unaligned(lp_dev_mode_w.add(102 + i * 2) as *const u16);
        let b = if ch <= 0x7F { ch as u8 } else { b'?' };
        std::ptr::write_unaligned(lp_dev_mode_a.add(70 + i), b);
    }
    // Copy tail fields (dmLogPixels..dmPanningHeight): 54 bytes (W:+166..+220 -> A:+102..+156)
    std::ptr::copy_nonoverlapping(lp_dev_mode_w.add(166), lp_dev_mode_a.add(102), 54);
    if driver_extra > 0 {
        std::ptr::copy_nonoverlapping(
            lp_dev_mode_w.add(220),
            lp_dev_mode_a.add(156),
            driver_extra as usize,
        );
    }
    lp_dev_mode_a
}

pub unsafe extern "win64" fn AtlWaitWithMessageLoop(handle: HANDLE) -> BOOL {
    let mut msg: MSG = std::mem::zeroed();
    loop {
        let res = MsgWaitForMultipleObjects(1, &handle, FALSE, INFINITE, QS_ALLINPUT);
        if res == WAIT_OBJECT_0 {
            return TRUE;
        }
        if res == WAIT_OBJECT_0 + 1 {
            let gm = GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0);
            if gm <= 0 {
                return FALSE;
            }
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        } else {
            return FALSE;
        }
    }
}

// ---------------------------------------------------------------------------
// Persistence, TypeLib & Category Helpers
// ---------------------------------------------------------------------------

pub(super) mod persist;

pub unsafe extern "win64" fn AtlIPersistStreamInit_Load(
    p_stm: *mut c_void,
    p_map: *const c_void,
    p_this: *mut c_void,
    p_unk: *mut c_void,
) -> HRESULT {
    persist::stream_load(ATL_VER_30, p_stm, p_map, p_this, p_unk)
}

pub unsafe extern "win64" fn AtlIPersistStreamInit_Save(
    p_stm: *mut c_void,
    f_clear_dirty: BOOL,
    p_map: *const c_void,
    p_this: *mut c_void,
    p_unk: *mut c_void,
) -> HRESULT {
    persist::stream_save(ATL_VER_30, p_stm, f_clear_dirty, p_map, p_this, p_unk)
}

pub unsafe extern "win64" fn AtlIPersistPropertyBag_Load(
    p_prop_bag: *mut c_void,
    p_error_log: *mut c_void,
    p_map: *const c_void,
    p_this: *mut c_void,
    p_unk: *mut c_void,
) -> HRESULT {
    persist::bag_load(ATL_VER_30, p_prop_bag, p_error_log, p_map, p_this, p_unk)
}

pub unsafe extern "win64" fn AtlIPersistPropertyBag_Save(
    p_prop_bag: *mut c_void,
    f_clear_dirty: BOOL,
    f_save_all: BOOL,
    p_map: *const c_void,
    p_this: *mut c_void,
    p_unk: *mut c_void,
) -> HRESULT {
    persist::bag_save(ATL_VER_30, p_prop_bag, f_clear_dirty, f_save_all, p_map, p_this, p_unk)
}

pub unsafe extern "win64" fn AtlRegisterClassCategoriesHelper(
    clsid: *const Guid,
    catmap: *const AtlCatMapEntry,
    reg: BOOL,
) -> HRESULT {
    if catmap.is_null() {
        return S_OK;
    }
    let Some(clsid_val) = read_guid(clsid) else {
        return E_INVALIDARG;
    };
    let clsid_str = format!(
        "CLSID\\{{{:08X}-{:04X}-{:04X}-{:02X}{:02X}-{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}}}",
        clsid_val.d1,
        clsid_val.d2,
        clsid_val.d3,
        clsid_val.d4[0],
        clsid_val.d4[1],
        clsid_val.d4[2],
        clsid_val.d4[3],
        clsid_val.d4[4],
        clsid_val.d4[5],
        clsid_val.d4[6],
        clsid_val.d4[7]
    );
    let mut cur = catmap;
    loop {
        let entry = std::ptr::read_unaligned(cur);
        if entry.i_type == ATL_CATMAP_ENTRY_END {
            break;
        }
        if let Some(cat) = read_guid(entry.pcatid) {
            let sub_cat = if entry.i_type == ATL_CATMAP_ENTRY_IMPLEMENTED {
                "Implemented Categories"
            } else {
                "Required Categories"
            };
            let cat_str = format!(
                "{clsid_str}\\{sub_cat}\\{{{:08X}-{:04X}-{:04X}-{:02X}{:02X}-{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}}}",
                cat.d1, cat.d2, cat.d3, cat.d4[0], cat.d4[1], cat.d4[2], cat.d4[3], cat.d4[4], cat.d4[5], cat.d4[6], cat.d4[7]
            );
            let sub_w = strings::to_wide_z(&cat_str);
            if reg != 0 {
                let mut hkey: HANDLE = std::ptr::null_mut();
                let mut disp: u32 = 0;
                if RegCreateKeyExW(
                    HKEY_CLASSES_ROOT,
                    sub_w.as_ptr(),
                    0,
                    std::ptr::null_mut(),
                    0,
                    KEY_ALL_ACCESS,
                    std::ptr::null_mut(),
                    &mut hkey,
                    &mut disp,
                ) == 0
                {
                    let _ = RegCloseKey(hkey);
                }
            } else {
                let _ = RegDeleteKeyW(HKEY_CLASSES_ROOT, sub_w.as_ptr());
            }
        }
        cur = cur.add(1);
    }
    if reg == 0 {
        for sub_cat in ["Implemented Categories", "Required Categories"] {
            let key_w = strings::to_wide_z(&format!("{clsid_str}\\{sub_cat}"));
            let _ = RegDeleteKeyW(HKEY_CLASSES_ROOT, key_w.as_ptr());
        }
    }
    S_OK
}

pub unsafe extern "win64" fn AtlGetObjectSourceInterface(
    unk: *mut c_void,
    libid: *mut Guid,
    iid: *mut Guid,
    major: *mut u16,
    minor: *mut u16,
) -> HRESULT {
    if unk.is_null() {
        return E_INVALIDARG;
    }
    let mut disp: *mut c_void = std::ptr::null_mut();
    let hr = com_call_qi(unk, &IID_IDispatch, &mut disp);
    if hr < 0 {
        return hr;
    }
    // IDispatch::GetTypeInfo is vtable slot 4
    let mut typeinfo: *mut c_void = std::ptr::null_mut();
    let hr = com_call_slot(
        disp,
        4,
        0,
        0,
        (&mut typeinfo as *mut *mut c_void) as u64,
        0,
        0,
        0,
        0,
    ) as HRESULT;
    com_call_release(disp);
    if hr < 0 || typeinfo.is_null() {
        return if hr < 0 { hr } else { E_FAIL };
    }
    // ITypeInfo::GetContainingTypeLib is slot 18
    let mut typelib: *mut c_void = std::ptr::null_mut();
    let hr = com_call_slot(
        typeinfo,
        18,
        (&mut typelib as *mut *mut c_void) as u64,
        0,
        0,
        0,
        0,
        0,
        0,
    ) as HRESULT;
    com_call_release(typeinfo);
    if hr < 0 || typelib.is_null() {
        return if hr < 0 { hr } else { E_FAIL };
    }
    // ITypeLib::GetLibAttr is slot 7, ReleaseTLibAttr is slot 12
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct TLibAttr {
        guid: Guid,
        lcid: u32,
        syskind: u32,
        major: u16,
        minor: u16,
        flags: u16,
    }
    let mut attr_ptr: *mut TLibAttr = std::ptr::null_mut();
    let hr = com_call_slot(
        typelib,
        7,
        (&mut attr_ptr as *mut *mut TLibAttr) as u64,
        0,
        0,
        0,
        0,
        0,
        0,
    ) as HRESULT;
    if hr < 0 || attr_ptr.is_null() {
        com_call_release(typelib);
        return if hr < 0 { hr } else { E_FAIL };
    }
    let attr = std::ptr::read_unaligned(attr_ptr);
    write_guid(libid, attr.guid);
    if !major.is_null() {
        std::ptr::write_unaligned(major, attr.major);
    }
    if !minor.is_null() {
        std::ptr::write_unaligned(minor, attr.minor);
    }
    let _ = com_call_slot(typelib, 12, attr_ptr as u64, 0, 0, 0, 0, 0, 0);

    // Prefer IProvideClassInfo2::GetGUID (slot 4)
    let mut pci2: *mut c_void = std::ptr::null_mut();
    if com_call_qi(unk, &IID_IProvideClassInfo2, &mut pci2) >= 0 && !pci2.is_null() {
        // GUIDKIND_DEFAULT_SOURCE_DISP_IID = 1
        let hr = com_call_slot(pci2, 4, 1, iid as u64, 0, 0, 0, 0, 0) as HRESULT;
        com_call_release(pci2);
        com_call_release(typelib);
        return hr;
    }

    let mut persist: *mut c_void = std::ptr::null_mut();
    let hr = com_call_qi(unk, &IID_IPersist, &mut persist);
    if hr >= 0 && !persist.is_null() {
        write_guid(iid, Guid::ZERO);
        com_call_release(persist);
        com_call_release(typelib);
        return S_OK;
    }
    com_call_release(typelib);
    hr
}

// ATL resource selectors are optional "\N" suffixes (atlbase.h). Validate
// the guest suffix before appending it to an otherwise trusted module path.
unsafe fn typelib_suffix(index: LPCWSTR) -> Result<Vec<u16>, HRESULT> {
    let mut units = Vec::new();
    if index.is_null() {
        return Ok(units);
    }
    for n in 0..u16::MAX as usize / 2 {
        let p = index.wrapping_add(n);
        if crate::kernel32::memory::inaccessible(p as usize, 2, false).is_some() {
            return Err(E_POINTER);
        }
        match (n, p.read_unaligned()) {
            (1, 0) => return Err(E_INVALIDARG),
            (_, 0) => return Ok(units),
            (0, 92) => units.push(92),
            (1.., ch @ 48..=57) => units.push(ch),
            _ => return Err(E_INVALIDARG),
        }
    }
    Err(TYPE_E_CANTLOADLIBRARY)
}

// Type-library loading, sidecar fallback and registration adapted from Wine
// 12.0-rc2 dlls/atl/atl.c (Stefan Leichter and Jacek Caban for CodeWeavers,
// Copyright 2012, LGPL-2.1-or-later). Keep the path in the guest namespace.
pub(crate) unsafe fn atl_load_typelib_impl(
    inst: HINSTANCE,
    lpsz_index: LPCWSTR,
    pbstr_path: *mut *mut u16,
    pp_typelib: *mut *mut c_void,
) -> HRESULT {
    if pbstr_path.is_null() || pp_typelib.is_null()
        || crate::kernel32::memory::inaccessible(pbstr_path as usize, 8, true).is_some()
        || crate::kernel32::memory::inaccessible(pp_typelib as usize, 8, true).is_some()
    {
        return E_POINTER;
    }
    write_null_out(pp_typelib);
    write_null_out(pbstr_path);
    let index = match typelib_suffix(lpsz_index) {
        Ok(index) => index,
        Err(hr) => return hr,
    };
    let mut path_buf = vec![0u16; u16::MAX as usize / 2];
    let path_len = GetModuleFileNameW(inst, path_buf.as_mut_ptr(), path_buf.len() as u32) as usize;
    if path_len == 0 {
        let err = crate::kernel32::process::GetLastError();
        return if err == 0 { E_FAIL } else { (0x8007_0000u32 | (err & 0xFFFF)) as i32 };
    }
    if path_len >= path_buf.len() {
        return TYPE_E_CANTLOADLIBRARY;
    }
    path_buf.truncate(path_len);
    if index.len() + path_len >= u16::MAX as usize / 2 {
        return TYPE_E_CANTLOADLIBRARY;
    }
    path_buf.extend_from_slice(&index);
    path_buf.push(0);
    let mut lib = std::ptr::null_mut();
    let mut hr = super::oleaut32::LoadTypeLib(path_buf.as_ptr(), &mut lib);
    if hr < 0 {
        // Replace only the filename extension. Do not include a resource
        // selector or truncate a dotted directory in the fallback path.
        path_buf.truncate(path_len);
        if let Some(at) = path_buf.iter().rposition(|&ch| matches!(ch, 46 | 47 | 92)) {
            if path_buf[at] == b'.' as u16 {
                path_buf.truncate(at);
            }
        }
        path_buf.extend(".tlb\0".encode_utf16());
        hr = super::oleaut32::LoadTypeLib(path_buf.as_ptr(), &mut lib);
    }
    if hr < 0 {
        return hr;
    }
    if lib.is_null() {
        return TYPE_E_CANTLOADLIBRARY;
    }
    let path = SysAllocString(path_buf.as_ptr());
    if path.is_null() {
        com_call_release(lib);
        return E_OUTOFMEMORY;
    }
    pbstr_path.write_unaligned(path);
    pp_typelib.write_unaligned(lib);
    S_OK
}

pub(crate) unsafe fn atl_register_typelib_impl(inst: HINSTANCE, index: LPCWSTR) -> HRESULT {
    let mut path: *mut u16 = std::ptr::null_mut();
    let mut tlib: *mut c_void = std::ptr::null_mut();
    let hr = atl_load_typelib_impl(inst, index, &mut path, &mut tlib);
    if hr < 0 {
        return hr;
    }
    let hr = super::oleaut32::RegisterTypeLib(tlib, path, std::ptr::null());
    com_call_release(tlib);
    SysFreeString(path);
    hr
}

pub(super) unsafe fn atl_unregister_typelib_impl(inst: HINSTANCE, index: LPCWSTR) -> HRESULT {
    let mut path = std::ptr::null_mut();
    let mut lib = std::ptr::null_mut();
    let hr = atl_load_typelib_impl(inst, index, &mut path, &mut lib);
    if hr < 0 {
        return hr;
    }
    SysFreeString(path);
    // TLIBATTR layout from include/oaidl.idl, borrowed until ReleaseTLibAttr.
    let mut attr: *const u8 = std::ptr::null();
    let mut hr = crate::com::com_call_slot(lib, 7, &mut attr as *mut _ as u64, 0, 0);
    if hr >= 0 {
        if attr.is_null() {
            hr = E_FAIL;
        } else {
            hr = super::oleaut32::UnRegisterTypeLib(
                attr.cast(),
                attr.add(24).cast::<u16>().read_unaligned(),
                attr.add(26).cast::<u16>().read_unaligned(),
                attr.add(16).cast::<u32>().read_unaligned(),
                attr.add(20).cast::<u32>().read_unaligned(),
            );
            crate::com::com_call_slot(lib, 12, attr as u64, 0, 0);
        }
    }
    com_call_release(lib);
    hr
}

// ---------------------------------------------------------------------------
// ATL Registrar (`CLSID_Registrar` / `IRegistrar` COM Object & RGS Parser)
// ---------------------------------------------------------------------------

struct RegistrarInner {
    replacements: Mutex<Vec<(String, String)>>,
}

fn rgs_root_key(name: &str) -> Option<HANDLE> {
    if name.eq_ignore_ascii_case("HKEY_CLASSES_ROOT") || name.eq_ignore_ascii_case("HKCR") {
        Some(HKEY_CLASSES_ROOT)
    } else if name.eq_ignore_ascii_case("HKEY_CURRENT_USER") || name.eq_ignore_ascii_case("HKCU") {
        Some(HKEY_CURRENT_USER)
    } else if name.eq_ignore_ascii_case("HKEY_LOCAL_MACHINE") || name.eq_ignore_ascii_case("HKLM") {
        Some(HKEY_LOCAL_MACHINE)
    } else if name.eq_ignore_ascii_case("HKEY_USERS") || name.eq_ignore_ascii_case("HKU") {
        Some(HKEY_USERS)
    } else if name.eq_ignore_ascii_case("HKEY_PERFORMANCE_DATA") || name.eq_ignore_ascii_case("HKPD") {
        Some(HKEY_PERFORMANCE_DATA)
    } else if name.eq_ignore_ascii_case("HKEY_DYN_DATA") || name.eq_ignore_ascii_case("HKDD") {
        Some(HKEY_DYN_DATA)
    } else if name.eq_ignore_ascii_case("HKEY_CURRENT_CONFIG") || name.eq_ignore_ascii_case("HKCC") {
        Some(HKEY_CURRENT_CONFIG)
    } else {
        None
    }
}

fn rgs_preprocess(script: &str, reps: &[(String, String)]) -> Result<String, HRESULT> {
    let mut out = String::with_capacity(script.len());
    let mut chars = script.char_indices().peekable();
    while let Some((_, ch)) = chars.next() {
        if ch != '%' {
            out.push(ch);
            continue;
        }
        let mut token = String::new();
        let mut closed = false;
        for (_, tc) in chars.by_ref() {
            if tc == '%' {
                closed = true;
                break;
            }
            token.push(tc);
        }
        if !closed {
            return Err(DISP_E_EXCEPTION);
        }
        if token.is_empty() {
            out.push('%');
        } else if let Some((_, val)) = reps.iter().rev().find(|(k, _)| k.eq_ignore_ascii_case(&token)) {
            out.push_str(val);
        } else {
            return Err(DISP_E_EXCEPTION);
        }
    }
    Ok(out)
}

struct RgsLexer<'a> {
    s: &'a str,
    pos: usize,
}

impl<'a> RgsLexer<'a> {
    fn new(s: &'a str) -> Self {
        Self { s, pos: 0 }
    }

    fn skip_ws(&mut self) {
        while let Some(ch) = self.s.get(self.pos..).and_then(|t| t.chars().next()) {
            if ch.is_whitespace() {
                self.pos += ch.len_utf8();
            } else {
                break;
            }
        }
    }

    fn peek_char(&mut self) -> Option<char> {
        self.skip_ws();
        self.s.get(self.pos..).and_then(|t| t.chars().next())
    }

    fn next_word(&mut self) -> Result<String, HRESULT> {
        self.skip_ws();
        let Some(first) = self.s.get(self.pos..).and_then(|t| t.chars().next()) else {
            return Ok(String::new());
        };
        if first == '{' || first == '}' || first == '=' {
            self.pos += 1;
            return Ok(first.to_string());
        }
        if first == '\'' {
            self.pos += 1;
            let mut val = String::new();
            while let Some(ch) = self.s.get(self.pos..).and_then(|t| t.chars().next()) {
                self.pos += ch.len_utf8();
                if ch == '\'' {
                    if self.s.get(self.pos..).and_then(|t| t.chars().next()) == Some('\'') {
                        self.pos += 1;
                        val.push('\'');
                        continue;
                    }
                    return Ok(val);
                }
                val.push(ch);
            }
            return Err(DISP_E_EXCEPTION);
        }
        let start = self.pos;
        while let Some(ch) = self.s.get(self.pos..).and_then(|t| t.chars().next()) {
            if ch.is_whitespace() || ch == '{' || ch == '}' || ch == '=' {
                break;
            }
            self.pos += ch.len_utf8();
        }
        Ok(self.s.get(start..self.pos).unwrap_or("").to_string())
    }
}

unsafe fn rgs_process_key(
    lex: &mut RgsLexer<'_>,
    parent_key: HANDLE,
    do_register: bool,
) -> HRESULT {
    loop {
        let mut word = match lex.next_word() {
            Ok(w) => w,
            Err(hr) => return hr,
        };
        if word.is_empty() || word == "}" {
            return S_OK;
        }
        #[derive(PartialEq, Eq)]
        enum KeyType {
            Normal,
            NoRemove,
            IsVal,
            ForceRemove,
            DoDelete,
        }
        let key_type = if word.eq_ignore_ascii_case("NoRemove") {
            KeyType::NoRemove
        } else if word.eq_ignore_ascii_case("ForceRemove") {
            KeyType::ForceRemove
        } else if word.eq_ignore_ascii_case("val") {
            KeyType::IsVal
        } else if word.eq_ignore_ascii_case("Delete") {
            KeyType::DoDelete
        } else {
            KeyType::Normal
        };
        if key_type != KeyType::Normal {
            word = match lex.next_word() {
                Ok(w) => w,
                Err(hr) => return hr,
            };
        }

        let name_w = strings::to_wide_z(&word);
        let mut hkey: HANDLE = std::ptr::null_mut();
        let mut owned_hkey = false;

        if do_register {
            match key_type {
                KeyType::IsVal => {
                    hkey = parent_key;
                }
                KeyType::DoDelete => {
                    let _ = RegDeleteTreeW(parent_key, name_w.as_ptr());
                }
                _ => {
                    if key_type == KeyType::ForceRemove {
                        let _ = RegDeleteTreeW(parent_key, name_w.as_ptr());
                    }
                    let mut disp: u32 = 0;
                    let rc = RegCreateKeyExW(
                        parent_key,
                        name_w.as_ptr(),
                        0,
                        std::ptr::null_mut(),
                        0,
                        KEY_ALL_ACCESS,
                        std::ptr::null_mut(),
                        &mut hkey,
                        &mut disp,
                    );
                    if rc != 0 {
                        return (0x8007_0000u32 | (rc & 0xFFFF)) as i32;
                    }
                    owned_hkey = true;
                }
            }
        } else if key_type != KeyType::IsVal && key_type != KeyType::DoDelete {
            if RegOpenKeyExW(parent_key, name_w.as_ptr(), 0, KEY_READ, &mut hkey) == 0 {
                owned_hkey = true;
            }
        }

        if key_type != KeyType::DoDelete && lex.peek_char() == Some('=') {
            let _ = lex.next_word(); // '='
            let val_type = match lex.next_word() {
                Ok(w) => w,
                Err(hr) => {
                    if owned_hkey {
                        let _ = RegCloseKey(hkey);
                    }
                    return hr;
                }
            };
            let val_data = match lex.next_word() {
                Ok(w) => w,
                Err(hr) => {
                    if owned_hkey {
                        let _ = RegCloseKey(hkey);
                    }
                    return hr;
                }
            };
            if do_register && !hkey.is_null() {
                let val_name_ptr = if key_type == KeyType::IsVal {
                    name_w.as_ptr()
                } else {
                    std::ptr::null()
                };
                match val_type.as_str() {
                    "s" | "S" => {
                        let data_w = strings::to_wide_z(&val_data);
                        let _ = RegSetValueExW(
                            hkey,
                            val_name_ptr,
                            0,
                            REG_SZ,
                            data_w.as_ptr() as *const u8,
                            (data_w.len() * 2) as u32,
                        );
                    }
                    "d" | "D" => {
                        let dw: u32 = val_data.parse().unwrap_or(0);
                        let bytes = dw.to_le_bytes();
                        let _ = RegSetValueExW(hkey, val_name_ptr, 0, REG_DWORD, bytes.as_ptr(), 4);
                    }
                    "b" | "B" => {
                        let hex: Vec<u8> = val_data.bytes().filter(|b| b.is_ascii_hexdigit()).collect();
                        let mut bin = Vec::with_capacity((hex.len() + 1) / 2);
                        for chunk in hex.chunks(2) {
                            let hi = (chunk[0] as char).to_digit(16).unwrap_or(0) as u8;
                            let lo = chunk.get(1).and_then(|&c| (c as char).to_digit(16)).unwrap_or(0) as u8;
                            bin.push((hi << 4) | lo);
                        }
                        let _ = RegSetValueExW(
                            hkey,
                            val_name_ptr,
                            0,
                            REG_BINARY,
                            bin.as_ptr(),
                            bin.len() as u32,
                        );
                    }
                    _ => {
                        if owned_hkey {
                            let _ = RegCloseKey(hkey);
                        }
                        return DISP_E_EXCEPTION;
                    }
                }
            }
        }

        if lex.peek_char() == Some('{') {
            let _ = lex.next_word(); // '{'
            let hr = rgs_process_key(lex, hkey, do_register);
            if hr < 0 {
                if owned_hkey {
                    let _ = RegCloseKey(hkey);
                }
                return hr;
            }
        }

        if owned_hkey {
            let _ = RegCloseKey(hkey);
        }
        if !do_register
            && (key_type == KeyType::Normal || key_type == KeyType::ForceRemove)
            && !parent_key.is_null()
        {
            if key_type == KeyType::ForceRemove {
                let _ = RegDeleteTreeW(parent_key, name_w.as_ptr());
            } else {
                let _ = RegDeleteKeyW(parent_key, name_w.as_ptr());
            }
        }
    }
}

unsafe fn rgs_string_register(
    inner: &RegistrarInner,
    script: &str,
    do_register: bool,
) -> HRESULT {
    let reps = inner.replacements.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let expanded = match rgs_preprocess(script, &reps) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    let mut lex = RgsLexer::new(&expanded);
    loop {
        let root_word = match lex.next_word() {
            Ok(w) if w.is_empty() => return S_OK,
            Ok(w) => w,
            Err(hr) => return hr,
        };
        let Some(root_hkey) = rgs_root_key(&root_word) else {
            return DISP_E_EXCEPTION;
        };
        if lex.next_word().ok().as_deref() != Some("{") {
            return DISP_E_EXCEPTION;
        }
        let hr = rgs_process_key(&mut lex, root_hkey, do_register);
        if hr < 0 {
            return hr;
        }
    }
}

unsafe extern "win64" fn registrar_qi(
    this: *mut ComObj<RegistrarInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IRegistrar, IID_IRegistrarBase])
}

unsafe extern "win64" fn registrar_add_replacement(
    this: *mut ComObj<RegistrarInner>,
    key: LPCWSTR,
    item: LPCWSTR,
) -> HRESULT {
    if key.is_null() || item.is_null() {
        return E_INVALIDARG;
    }
    let k = read_wide_z(key);
    let v = read_wide_z(item);
    ComObj::inner(this)
        .replacements
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push((k, v));
    S_OK
}

unsafe extern "win64" fn registrar_clear_replacements(
    this: *mut ComObj<RegistrarInner>,
) -> HRESULT {
    ComObj::inner(this)
        .replacements
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
    S_OK
}

unsafe fn registrar_resource_impl(
    this: *mut ComObj<RegistrarInner>,
    res_file_name: LPCWSTR,
    sz_id: LPCWSTR,
    sz_type: LPCWSTR,
    do_register: bool,
) -> HRESULT {
    if res_file_name.is_null() || sz_id.is_null() || sz_type.is_null() {
        return E_INVALIDARG;
    }
    let hmod = GetModuleHandleW(res_file_name);
    if hmod.is_null() {
        return E_FAIL;
    }
    let hrsrc = FindResourceW(hmod, sz_id, sz_type);
    if hrsrc.is_null() {
        return E_FAIL;
    }
    let hglob = LoadResource(hmod, hrsrc);
    if hglob.is_null() {
        return E_FAIL;
    }
    let ptr = LockResource(hglob) as *const u8;
    let sz = SizeofResource(hmod, hrsrc) as usize;
    if ptr.is_null() || sz == 0 {
        let _ = FreeResource(hglob);
        return E_FAIL;
    }
    let mut bytes = vec![0u8; sz];
    std::ptr::copy_nonoverlapping(ptr, bytes.as_mut_ptr(), sz);
    let _ = FreeResource(hglob);
    let script = String::from_utf8_lossy(&bytes);
    rgs_string_register(ComObj::inner(this), &script, do_register)
}

unsafe extern "win64" fn registrar_resource_register_sz(
    this: *mut ComObj<RegistrarInner>,
    res_file_name: LPCWSTR,
    sz_id: LPCWSTR,
    sz_type: LPCWSTR,
) -> HRESULT {
    registrar_resource_impl(this, res_file_name, sz_id, sz_type, true)
}

unsafe extern "win64" fn registrar_resource_unregister_sz(
    this: *mut ComObj<RegistrarInner>,
    res_file_name: LPCWSTR,
    sz_id: LPCWSTR,
    sz_type: LPCWSTR,
) -> HRESULT {
    registrar_resource_impl(this, res_file_name, sz_id, sz_type, false)
}

unsafe fn registrar_file_impl(
    this: *mut ComObj<RegistrarInner>,
    file_name: LPCWSTR,
    do_register: bool,
) -> HRESULT {
    if file_name.is_null() {
        return E_INVALIDARG;
    }
    const GENERIC_READ: u32 = 0x8000_0000;
    const FILE_SHARE_READ: u32 = 1;
    const OPEN_EXISTING: u32 = 3;
    let h = CreateFileW(
        file_name,
        GENERIC_READ,
        FILE_SHARE_READ,
        std::ptr::null_mut(),
        OPEN_EXISTING,
        0,
        std::ptr::null_mut(),
    );
    if h == INVALID_HANDLE_VALUE {
        let err = crate::kernel32::process::GetLastError();
        return (0x8007_0000u32 | (err & 0xFFFF)) as i32;
    }
    let len_u32 = GetFileSize(h, std::ptr::null_mut());
    if len_u32 == u32::MAX {
        let err = crate::kernel32::process::GetLastError();
        CloseHandle(h);
        return if err == 0 { E_FAIL } else { (0x8007_0000u32 | (err & 0xFFFF)) as i32 };
    }
    let len = len_u32 as usize;
    if len > 64 * 1024 * 1024 {
        CloseHandle(h);
        return E_OUTOFMEMORY;
    }
    let mut buf = vec![0u8; len];
    let mut read = 0u32;
    let ok = if len == 0 {
        1
    } else {
        ReadFile(h, buf.as_mut_ptr() as *mut c_void, len_u32, &mut read, std::ptr::null_mut())
    };
    CloseHandle(h);
    if ok == 0 {
        return E_FAIL;
    }
    let valid = (read as usize).min(buf.len());
    let script = String::from_utf8_lossy(&buf[..valid]);
    rgs_string_register(ComObj::inner(this), &script, do_register)
}

unsafe extern "win64" fn registrar_file_register(
    this: *mut ComObj<RegistrarInner>,
    file_name: LPCWSTR,
) -> HRESULT {
    registrar_file_impl(this, file_name, true)
}

unsafe extern "win64" fn registrar_file_unregister(
    this: *mut ComObj<RegistrarInner>,
    file_name: LPCWSTR,
) -> HRESULT {
    registrar_file_impl(this, file_name, false)
}

unsafe extern "win64" fn registrar_string_register(
    this: *mut ComObj<RegistrarInner>,
    data: LPCWSTR,
) -> HRESULT {
    if data.is_null() {
        return E_INVALIDARG;
    }
    let script = read_wide_z(data);
    rgs_string_register(ComObj::inner(this), &script, true)
}

unsafe extern "win64" fn registrar_string_unregister(
    this: *mut ComObj<RegistrarInner>,
    data: LPCWSTR,
) -> HRESULT {
    if data.is_null() {
        return E_INVALIDARG;
    }
    let script = read_wide_z(data);
    rgs_string_register(ComObj::inner(this), &script, false)
}

unsafe extern "win64" fn registrar_resource_register(
    this: *mut ComObj<RegistrarInner>,
    res_file_name: LPCWSTR,
    n_id: UINT,
    sz_type: LPCWSTR,
) -> HRESULT {
    registrar_resource_impl(this, res_file_name, (n_id as usize) as LPCWSTR, sz_type, true)
}

unsafe extern "win64" fn registrar_resource_unregister(
    this: *mut ComObj<RegistrarInner>,
    res_file_name: LPCWSTR,
    n_id: UINT,
    sz_type: LPCWSTR,
) -> HRESULT {
    registrar_resource_impl(this, res_file_name, (n_id as usize) as LPCWSTR, sz_type, false)
}

fn registrar_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 13]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            registrar_qi as *const () as usize,
            com_add_ref::<RegistrarInner> as *const () as usize,
            com_release::<RegistrarInner> as *const () as usize,
            registrar_add_replacement as *const () as usize,
            registrar_clear_replacements as *const () as usize,
            registrar_resource_register_sz as *const () as usize,
            registrar_resource_unregister_sz as *const () as usize,
            registrar_file_register as *const () as usize,
            registrar_file_unregister as *const () as usize,
            registrar_string_register as *const () as usize,
            registrar_string_unregister as *const () as usize,
            registrar_resource_register as *const () as usize,
            registrar_resource_unregister as *const () as usize,
        ]
    })
}

pub(crate) unsafe fn atl_create_registrar_impl(ret: *mut *mut c_void) -> HRESULT {
    if ret.is_null() {
        return E_POINTER;
    }
    let obj = ComObj::new(
        registrar_vtbl(),
        RegistrarInner {
            replacements: Mutex::new(Vec::new()),
        },
    );
    std::ptr::write_unaligned(ret, obj as *mut c_void);
    S_OK
}

pub(crate) unsafe fn atl_update_registry_from_resource_d_impl(
    inst: HINSTANCE,
    res: LPCWSTR,
    b_register: BOOL,
    p_map_entries: *const AtlRegMapEntry,
    p_reg: *mut c_void,
) -> HRESULT {
    let mut mod_buf = vec![0u16; 260];
    if GetModuleFileNameW(inst, mod_buf.as_mut_ptr(), mod_buf.len() as u32) == 0 {
        return E_FAIL;
    }
    let mut owned_reg = false;
    let reg = if !p_reg.is_null() {
        p_reg
    } else {
        let mut new_reg: *mut c_void = std::ptr::null_mut();
        let hr = atl_create_registrar_impl(&mut new_reg);
        if hr < 0 {
            return hr;
        }
        owned_reg = true;
        new_reg
    };

    let key_module = strings::to_wide_z("MODULE");
    // IRegistrar::AddReplacement is slot 3
    let _ = com_call_slot(
        reg,
        3,
        key_module.as_ptr() as u64,
        mod_buf.as_ptr() as u64,
        0,
        0,
        0,
        0,
        0,
    );

    if !p_map_entries.is_null() {
        let mut iter = p_map_entries;
        loop {
            let entry = std::ptr::read_unaligned(iter);
            if entry.sz_key.is_null() {
                break;
            }
            let _ = com_call_slot(
                reg,
                3,
                entry.sz_key as u64,
                entry.sz_data as u64,
                0,
                0,
                0,
                0,
                0,
            );
            iter = iter.add(1);
        }
    }

    let ty_registry = strings::to_wide_z("REGISTRY");
    let hr = if is_intresource(res as usize) {
        // IRegistrar::ResourceRegister (slot 11) / ResourceUnregister (slot 12) take UINT nID.
        let slot = if b_register != 0 { 11 } else { 12 };
        com_call_slot(
            reg,
            slot,
            mod_buf.as_ptr() as u64,
            (res as usize as u32) as u64,
            ty_registry.as_ptr() as u64,
            0,
            0,
            0,
            0,
        ) as HRESULT
    } else {
        // IRegistrar::ResourceRegisterSz (slot 5) / ResourceUnregisterSz (slot 6) take LPCOLESTR.
        let slot = if b_register != 0 { 5 } else { 6 };
        com_call_slot(
            reg,
            slot,
            mod_buf.as_ptr() as u64,
            res as u64,
            ty_registry.as_ptr() as u64,
            0,
            0,
            0,
            0,
        ) as HRESULT
    };

    if owned_reg {
        com_call_release(reg);
    }
    hr
}

// Registrar ClassFactory singleton (for atl.dll!DllGetClassObject)

#[repr(C)]
struct RegistrarCfVtbl {
    qi: unsafe extern "win64" fn(*mut c_void, *const Guid, *mut *mut c_void) -> HRESULT,
    add_ref: unsafe extern "win64" fn(*mut c_void) -> u32,
    release: unsafe extern "win64" fn(*mut c_void) -> u32,
    create_instance: unsafe extern "win64" fn(*mut c_void, *mut c_void, *const Guid, *mut *mut c_void) -> HRESULT,
    lock_server: unsafe extern "win64" fn(*mut c_void, BOOL) -> HRESULT,
}

#[repr(C)]
struct RegistrarCfObj {
    vtbl: *const RegistrarCfVtbl,
}
unsafe impl Sync for RegistrarCfObj {}

unsafe extern "win64" fn registrar_cf_qi(
    iface: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    if iid == IID_IUnknown || iid == IID_IClassFactory {
        std::ptr::write_unaligned(ppv, iface);
        S_OK
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "win64" fn registrar_cf_add_ref(_iface: *mut c_void) -> u32 {
    2
}

unsafe extern "win64" fn registrar_cf_release(_iface: *mut c_void) -> u32 {
    1
}

unsafe extern "win64" fn registrar_cf_create_instance(
    _iface: *mut c_void,
    p_unk_outer: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    if !p_unk_outer.is_null() {
        return CLASS_E_NOAGGREGATION;
    }
    let mut reg: *mut c_void = std::ptr::null_mut();
    let hr = atl_create_registrar_impl(&mut reg);
    if hr < 0 {
        return hr;
    }
    let hr = com_call_qi(reg, riid, ppv);
    com_call_release(reg);
    hr
}

unsafe extern "win64" fn registrar_cf_lock_server(_iface: *mut c_void, _lock: BOOL) -> HRESULT {
    S_OK
}

static REGISTRAR_CF_VTBL: RegistrarCfVtbl = RegistrarCfVtbl {
    qi: registrar_cf_qi,
    add_ref: registrar_cf_add_ref,
    release: registrar_cf_release,
    create_instance: registrar_cf_create_instance,
    lock_server: registrar_cf_lock_server,
};

static REGISTRAR_CF: RegistrarCfObj = RegistrarCfObj {
    vtbl: &REGISTRAR_CF_VTBL,
};

// ---------------------------------------------------------------------------
// ActiveX Control Hosting (`IOCS` Container & `AtlAxWin*`)
// ---------------------------------------------------------------------------

static WM_ATL_GET_HOST: AtomicU32 = AtomicU32::new(0);
static WM_ATL_GET_CONTROL: AtomicU32 = AtomicU32::new(0);
static IOCS_PROP_NAME: OnceLock<Vec<u16>> = OnceLock::new();

fn iocs_prop_ptr() -> LPCWSTR {
    IOCS_PROP_NAME
        .get_or_init(|| strings::to_wide_z("__ATL_IOCS"))
        .as_ptr()
}

struct IocsState {
    hwnd: HWND,
    control: *mut c_void,
    control_is_ole_object: bool,
    orig_wndproc: usize,
}

/// Multi-interface ATL ActiveX container (`IOCS`), mirroring Wine `dlls/atl/atl_ax.c`.
///
/// Each supported COM interface has its own sub-object vtable pointer and properly
/// laid-out vtable so `QueryInterface` returns an interface-accurate pointer and
/// method slots never collide or read out of bounds.
#[repr(C)]
struct IocsObject {
    client_site_vtbl: *const usize,
    container_vtbl: *const usize,
    inplace_site_vtbl: *const usize,
    inplace_frame_vtbl: *const usize,
    control_site_vtbl: *const usize,
    refs: AtomicU32,
    state: Mutex<IocsState>,
}

impl IocsObject {
    #[inline]
    unsafe fn from_sub(sub: *mut c_void, byte_offset: usize) -> *mut Self {
        (sub as *mut u8).sub(byte_offset) as *mut Self
    }
    #[inline]
    unsafe fn add_ref(obj: *mut Self) -> u32 {
        if obj.is_null() {
            return 0;
        }
        (*obj).refs.fetch_add(1, Ordering::Relaxed) + 1
    }
    #[inline]
    unsafe fn release(obj: *mut Self) -> u32 {
        if obj.is_null() {
            return 0;
        }
        let prev = (*obj).refs.fetch_sub(1, Ordering::AcqRel);
        if prev <= 1 {
            iocs_detach_object(&*obj);
            drop(Box::from_raw(obj));
            0
        } else {
            prev - 1
        }
    }
}

unsafe fn iocs_detach_object(obj: &IocsObject) {
    let (hwnd, orig_wp, ctrl, is_ole_object) = {
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        let h = st.hwnd;
        let wp = st.orig_wndproc;
        let c = st.control;
        let is_ole = st.control_is_ole_object;
        st.hwnd = std::ptr::null_mut();
        st.orig_wndproc = 0;
        st.control = std::ptr::null_mut();
        st.control_is_ole_object = false;
        (h, wp, c, is_ole)
    };
    if !hwnd.is_null() {
        if orig_wp != 0 {
            let _ = SetWindowLongPtrW(hwnd, GWLP_WNDPROC, orig_wp as isize);
        }
        let _ = RemovePropW(hwnd, iocs_prop_ptr());
    }
    if !ctrl.is_null() {
        if is_ole_object {
            // IOleObject::Close (slot 6), SetClientSite(NULL) (slot 3)
            let _ = com_call_slot(ctrl, 6, OLECLOSE_NOSAVE as u64, 0, 0, 0, 0, 0, 0);
            let _ = com_call_slot(ctrl, 3, 0, 0, 0, 0, 0, 0, 0);
        }
        com_call_release(ctrl);
    }
}

unsafe fn iocs_qi_base(obj: *mut IocsObject, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    if obj.is_null() || riid.is_null() {
        return E_INVALIDARG;
    }
    let Some(iid) = read_guid(riid) else {
        return E_INVALIDARG;
    };
    let iface_ptr: *mut c_void = if iid == IID_IUnknown || iid == IID_IOleClientSite {
        std::ptr::addr_of_mut!((*obj).client_site_vtbl) as *mut c_void
    } else if iid == IID_IOleContainer {
        std::ptr::addr_of_mut!((*obj).container_vtbl) as *mut c_void
    } else if iid == IID_IOleWindow
        || iid == IID_IOleInPlaceSite
        || iid == IID_IOleInPlaceSiteEx
        || iid == IID_IOleInPlaceSiteWindowless
    {
        std::ptr::addr_of_mut!((*obj).inplace_site_vtbl) as *mut c_void
    } else if iid == IID_IOleInPlaceUIWindow || iid == IID_IOleInPlaceFrame {
        std::ptr::addr_of_mut!((*obj).inplace_frame_vtbl) as *mut c_void
    } else if iid == IID_IOleControlSite {
        std::ptr::addr_of_mut!((*obj).control_site_vtbl) as *mut c_void
    } else {
        return E_NOINTERFACE;
    };
    IocsObject::add_ref(obj);
    std::ptr::write_unaligned(ppv, iface_ptr);
    S_OK
}

// --- IOleClientSite sub-object (offset 0x00, 9 slots) ---

unsafe extern "win64" fn iocs_cs_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    iocs_qi_base(this as *mut IocsObject, riid, ppv)
}

unsafe extern "win64" fn iocs_cs_add_ref(this: *mut c_void) -> u32 {
    IocsObject::add_ref(this as *mut IocsObject)
}

unsafe extern "win64" fn iocs_cs_release(this: *mut c_void) -> u32 {
    IocsObject::release(this as *mut IocsObject)
}

unsafe extern "win64" fn iocs_save_object(_this: *mut c_void) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn iocs_get_moniker(
    _this: *mut c_void,
    _assign: DWORD,
    _which: DWORD,
    ppmk: *mut *mut c_void,
) -> HRESULT {
    write_null_out(ppmk);
    E_NOTIMPL
}

unsafe extern "win64" fn iocs_get_container(
    this: *mut c_void,
    pp_container: *mut *mut c_void,
) -> HRESULT {
    iocs_qi_base(this as *mut IocsObject, &IID_IOleContainer, pp_container)
}

unsafe extern "win64" fn iocs_show_object(_this: *mut c_void) -> HRESULT {
    S_OK
}

unsafe extern "win64" fn iocs_on_show_window(_this: *mut c_void, _show: BOOL) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn iocs_request_new_layout(_this: *mut c_void) -> HRESULT {
    E_NOTIMPL
}

fn iocs_client_site_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 9]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            iocs_cs_qi as *const () as usize,
            iocs_cs_add_ref as *const () as usize,
            iocs_cs_release as *const () as usize,
            iocs_save_object as *const () as usize,
            iocs_get_moniker as *const () as usize,
            iocs_get_container as *const () as usize,
            iocs_show_object as *const () as usize,
            iocs_on_show_window as *const () as usize,
            iocs_request_new_layout as *const () as usize,
        ]
    })
}

// --- IOleContainer sub-object (6 slots: IUnknown + IParseDisplayName + IOleContainer) ---

unsafe extern "win64" fn iocs_cont_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let obj = IocsObject::from_sub(this, std::mem::offset_of!(IocsObject, container_vtbl));
    iocs_qi_base(obj, riid, ppv)
}

unsafe extern "win64" fn iocs_cont_add_ref(this: *mut c_void) -> u32 {
    let obj = IocsObject::from_sub(this, std::mem::offset_of!(IocsObject, container_vtbl));
    IocsObject::add_ref(obj)
}

unsafe extern "win64" fn iocs_cont_release(this: *mut c_void) -> u32 {
    let obj = IocsObject::from_sub(this, std::mem::offset_of!(IocsObject, container_vtbl));
    IocsObject::release(obj)
}

unsafe extern "win64" fn iocs_cont_parse_display_name(
    _this: *mut c_void,
    _pbc: *mut c_void,
    _display_name: LPCWSTR,
    pch_eaten: *mut u32,
    ppmk_out: *mut *mut c_void,
) -> HRESULT {
    if !pch_eaten.is_null() {
        std::ptr::write_unaligned(pch_eaten, 0);
    }
    write_null_out(ppmk_out);
    E_NOTIMPL
}

unsafe extern "win64" fn iocs_cont_enum_objects(
    _this: *mut c_void,
    _flags: DWORD,
    ppenum: *mut *mut c_void,
) -> HRESULT {
    write_null_out(ppenum);
    E_NOTIMPL
}

unsafe extern "win64" fn iocs_cont_lock_container(_this: *mut c_void, _lock: BOOL) -> HRESULT {
    S_OK
}

fn iocs_container_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 6]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            iocs_cont_qi as *const () as usize,
            iocs_cont_add_ref as *const () as usize,
            iocs_cont_release as *const () as usize,
            iocs_cont_parse_display_name as *const () as usize,
            iocs_cont_enum_objects as *const () as usize,
            iocs_cont_lock_container as *const () as usize,
        ]
    })
}

// --- IOleInPlaceSiteWindowless sub-object (30 slots: IUnknown + IOleWindow +
//     IOleInPlaceSite + IOleInPlaceSiteEx + IOleInPlaceSiteWindowless) ---

unsafe extern "win64" fn iocs_ips_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let obj = IocsObject::from_sub(this, std::mem::offset_of!(IocsObject, inplace_site_vtbl));
    iocs_qi_base(obj, riid, ppv)
}

unsafe extern "win64" fn iocs_ips_add_ref(this: *mut c_void) -> u32 {
    let obj = IocsObject::from_sub(this, std::mem::offset_of!(IocsObject, inplace_site_vtbl));
    IocsObject::add_ref(obj)
}

unsafe extern "win64" fn iocs_ips_release(this: *mut c_void) -> u32 {
    let obj = IocsObject::from_sub(this, std::mem::offset_of!(IocsObject, inplace_site_vtbl));
    IocsObject::release(obj)
}

unsafe extern "win64" fn iocs_ips_get_window(this: *mut c_void, phwnd: *mut HWND) -> HRESULT {
    if phwnd.is_null() {
        return E_POINTER;
    }
    let obj = IocsObject::from_sub(this, std::mem::offset_of!(IocsObject, inplace_site_vtbl));
    let hwnd = (*obj).state.lock().unwrap_or_else(|e| e.into_inner()).hwnd;
    std::ptr::write_unaligned(phwnd, hwnd);
    S_OK
}

unsafe extern "win64" fn iocs_ips_context_sensitive_help(
    _this: *mut c_void,
    _enter_mode: BOOL,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn iocs_ips_can_inplace_activate(_this: *mut c_void) -> HRESULT {
    S_OK
}

unsafe extern "win64" fn iocs_ips_on_inplace_activate(_this: *mut c_void) -> HRESULT {
    S_OK
}

unsafe extern "win64" fn iocs_ips_on_ui_activate(_this: *mut c_void) -> HRESULT {
    S_OK
}

unsafe extern "win64" fn iocs_ips_get_window_context(
    this: *mut c_void,
    pp_frame: *mut *mut c_void,
    pp_doc: *mut *mut c_void,
    lprc_pos: *mut [i32; 4],
    lprc_clip: *mut [i32; 4],
    lp_frame_info: *mut u8,
) -> HRESULT {
    let obj = IocsObject::from_sub(this, std::mem::offset_of!(IocsObject, inplace_site_vtbl));
    write_null_out(pp_doc);
    if !pp_frame.is_null() {
        let _ = iocs_qi_base(obj, &IID_IOleInPlaceFrame, pp_frame);
    }
    let hwnd = (*obj).state.lock().unwrap_or_else(|e| e.into_inner()).hwnd;
    let rect = [0i32; 4];
    if !lprc_pos.is_null() {
        std::ptr::write_unaligned(lprc_pos, rect);
    }
    if !lprc_clip.is_null() {
        std::ptr::write_unaligned(lprc_clip, rect);
    }
    if !lp_frame_info.is_null() {
        // OLEINPLACEFRAMEINFO: cb(u32), fMDIApp(BOOL), hwndFrame(HWND), haccel(HACCEL), cAccelEntries(u32)
        std::ptr::write_unaligned(lp_frame_info as *mut u32, 32);
        std::ptr::write_unaligned(lp_frame_info.add(4) as *mut i32, FALSE);
        std::ptr::write_unaligned(lp_frame_info.add(8) as *mut HWND, hwnd);
        std::ptr::write_unaligned(lp_frame_info.add(16) as *mut usize, 0);
        std::ptr::write_unaligned(lp_frame_info.add(24) as *mut u32, 0);
    }
    S_OK
}

unsafe extern "win64" fn iocs_ips_scroll(_this: *mut c_void, _scroll_extant: u64) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn iocs_ips_on_ui_deactivate(_this: *mut c_void, _undoable: BOOL) -> HRESULT {
    S_OK
}

unsafe extern "win64" fn iocs_ips_on_inplace_deactivate(_this: *mut c_void) -> HRESULT {
    S_OK
}

unsafe extern "win64" fn iocs_ips_discard_undo_state(_this: *mut c_void) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn iocs_ips_deactivate_and_undo(_this: *mut c_void) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn iocs_ips_on_pos_rect_change(
    _this: *mut c_void,
    _lprc_pos_rect: *const [i32; 4],
) -> HRESULT {
    S_OK
}

unsafe extern "win64" fn iocs_ips_on_inplace_activate_ex(
    _this: *mut c_void,
    pf_no_redraw: *mut BOOL,
    _flags: DWORD,
) -> HRESULT {
    if !pf_no_redraw.is_null() {
        std::ptr::write_unaligned(pf_no_redraw, FALSE);
    }
    S_OK
}

unsafe extern "win64" fn iocs_ips_on_inplace_deactivate_ex(
    _this: *mut c_void,
    _no_redraw: BOOL,
) -> HRESULT {
    S_OK
}

unsafe extern "win64" fn iocs_ips_request_ui_activate(_this: *mut c_void) -> HRESULT {
    S_OK
}

unsafe extern "win64" fn iocs_ips_can_windowless_activate(_this: *mut c_void) -> HRESULT {
    S_FALSE
}

unsafe extern "win64" fn iocs_ips_get_capture(_this: *mut c_void) -> HRESULT {
    S_FALSE
}

unsafe extern "win64" fn iocs_ips_set_capture(_this: *mut c_void, _capture: BOOL) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn iocs_ips_get_focus(_this: *mut c_void) -> HRESULT {
    S_FALSE
}

unsafe extern "win64" fn iocs_ips_set_focus(_this: *mut c_void, _focus: BOOL) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn iocs_ips_get_dc(
    _this: *mut c_void,
    _prc: *const [i32; 4],
    _flags: DWORD,
    phdc: *mut HANDLE,
) -> HRESULT {
    if !phdc.is_null() {
        std::ptr::write_unaligned(phdc, std::ptr::null_mut());
    }
    E_NOTIMPL
}

unsafe extern "win64" fn iocs_ips_release_dc(_this: *mut c_void, _hdc: HANDLE) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn iocs_ips_invalidate_rect(
    _this: *mut c_void,
    _prc: *const [i32; 4],
    _erase: BOOL,
) -> HRESULT {
    S_OK
}

unsafe extern "win64" fn iocs_ips_invalidate_rgn(
    _this: *mut c_void,
    _hrgn: HANDLE,
    _erase: BOOL,
) -> HRESULT {
    S_OK
}

unsafe extern "win64" fn iocs_ips_scroll_rect(
    _this: *mut c_void,
    _dx: i32,
    _dy: i32,
    _prc_scroll: *const [i32; 4],
    _prc_clip: *const [i32; 4],
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn iocs_ips_adjust_rect(
    _this: *mut c_void,
    _prc: *mut [i32; 4],
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn iocs_ips_on_def_window_message(
    _this: *mut c_void,
    _msg: UINT,
    _wparam: WPARAM,
    _lparam: LPARAM,
    pl_result: *mut LRESULT,
) -> HRESULT {
    if !pl_result.is_null() {
        std::ptr::write_unaligned(pl_result, 0);
    }
    S_FALSE
}

fn iocs_inplace_site_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 30]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            iocs_ips_qi as *const () as usize,
            iocs_ips_add_ref as *const () as usize,
            iocs_ips_release as *const () as usize,
            iocs_ips_get_window as *const () as usize,
            iocs_ips_context_sensitive_help as *const () as usize,
            iocs_ips_can_inplace_activate as *const () as usize,
            iocs_ips_on_inplace_activate as *const () as usize,
            iocs_ips_on_ui_activate as *const () as usize,
            iocs_ips_get_window_context as *const () as usize,
            iocs_ips_scroll as *const () as usize,
            iocs_ips_on_ui_deactivate as *const () as usize,
            iocs_ips_on_inplace_deactivate as *const () as usize,
            iocs_ips_discard_undo_state as *const () as usize,
            iocs_ips_deactivate_and_undo as *const () as usize,
            iocs_ips_on_pos_rect_change as *const () as usize,
            iocs_ips_on_inplace_activate_ex as *const () as usize,
            iocs_ips_on_inplace_deactivate_ex as *const () as usize,
            iocs_ips_request_ui_activate as *const () as usize,
            iocs_ips_can_windowless_activate as *const () as usize,
            iocs_ips_get_capture as *const () as usize,
            iocs_ips_set_capture as *const () as usize,
            iocs_ips_get_focus as *const () as usize,
            iocs_ips_set_focus as *const () as usize,
            iocs_ips_get_dc as *const () as usize,
            iocs_ips_release_dc as *const () as usize,
            iocs_ips_invalidate_rect as *const () as usize,
            iocs_ips_invalidate_rgn as *const () as usize,
            iocs_ips_scroll_rect as *const () as usize,
            iocs_ips_adjust_rect as *const () as usize,
            iocs_ips_on_def_window_message as *const () as usize,
        ]
    })
}

// --- IOleInPlaceFrame sub-object (15 slots: IUnknown + IOleWindow +
//     IOleInPlaceUIWindow + IOleInPlaceFrame) ---

unsafe extern "win64" fn iocs_ipf_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let obj = IocsObject::from_sub(this, std::mem::offset_of!(IocsObject, inplace_frame_vtbl));
    iocs_qi_base(obj, riid, ppv)
}

unsafe extern "win64" fn iocs_ipf_add_ref(this: *mut c_void) -> u32 {
    let obj = IocsObject::from_sub(this, std::mem::offset_of!(IocsObject, inplace_frame_vtbl));
    IocsObject::add_ref(obj)
}

unsafe extern "win64" fn iocs_ipf_release(this: *mut c_void) -> u32 {
    let obj = IocsObject::from_sub(this, std::mem::offset_of!(IocsObject, inplace_frame_vtbl));
    IocsObject::release(obj)
}

unsafe extern "win64" fn iocs_ipf_get_window(this: *mut c_void, phwnd: *mut HWND) -> HRESULT {
    if phwnd.is_null() {
        return E_POINTER;
    }
    let obj = IocsObject::from_sub(this, std::mem::offset_of!(IocsObject, inplace_frame_vtbl));
    let hwnd = (*obj).state.lock().unwrap_or_else(|e| e.into_inner()).hwnd;
    std::ptr::write_unaligned(phwnd, hwnd);
    S_OK
}

unsafe extern "win64" fn iocs_ipf_context_sensitive_help(
    _this: *mut c_void,
    _enter_mode: BOOL,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn iocs_ipf_get_border(
    _this: *mut c_void,
    _lprect: *mut [i32; 4],
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn iocs_ipf_request_border_space(
    _this: *mut c_void,
    _pborderwidths: *const [i32; 4],
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn iocs_ipf_set_border_space(
    _this: *mut c_void,
    _pborderwidths: *const [i32; 4],
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn iocs_ipf_set_active_object(
    _this: *mut c_void,
    _p_active_obj: *mut c_void,
    _psz_obj_name: LPCWSTR,
) -> HRESULT {
    S_OK
}

unsafe extern "win64" fn iocs_ipf_insert_menus(
    _this: *mut c_void,
    _hmenu_shared: HANDLE,
    _lp_menu_widths: *mut c_void,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn iocs_ipf_set_menu(
    _this: *mut c_void,
    _hmenu_shared: HANDLE,
    _holemenu: HANDLE,
    _hwnd_active_obj: HWND,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn iocs_ipf_remove_menus(
    _this: *mut c_void,
    _hmenu_shared: HANDLE,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn iocs_ipf_set_status_text(
    _this: *mut c_void,
    _psz_status_text: LPCWSTR,
) -> HRESULT {
    S_OK
}

unsafe extern "win64" fn iocs_ipf_enable_modeless(_this: *mut c_void, _enable: BOOL) -> HRESULT {
    S_OK
}

unsafe extern "win64" fn iocs_ipf_translate_accelerator(
    _this: *mut c_void,
    _lpmsg: *mut MSG,
    _w_id: u16,
) -> HRESULT {
    S_FALSE
}

fn iocs_inplace_frame_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 15]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            iocs_ipf_qi as *const () as usize,
            iocs_ipf_add_ref as *const () as usize,
            iocs_ipf_release as *const () as usize,
            iocs_ipf_get_window as *const () as usize,
            iocs_ipf_context_sensitive_help as *const () as usize,
            iocs_ipf_get_border as *const () as usize,
            iocs_ipf_request_border_space as *const () as usize,
            iocs_ipf_set_border_space as *const () as usize,
            iocs_ipf_set_active_object as *const () as usize,
            iocs_ipf_insert_menus as *const () as usize,
            iocs_ipf_set_menu as *const () as usize,
            iocs_ipf_remove_menus as *const () as usize,
            iocs_ipf_set_status_text as *const () as usize,
            iocs_ipf_enable_modeless as *const () as usize,
            iocs_ipf_translate_accelerator as *const () as usize,
        ]
    })
}

// --- IOleControlSite sub-object (10 slots) ---

unsafe extern "win64" fn iocs_ctrl_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let obj = IocsObject::from_sub(this, std::mem::offset_of!(IocsObject, control_site_vtbl));
    iocs_qi_base(obj, riid, ppv)
}

unsafe extern "win64" fn iocs_ctrl_add_ref(this: *mut c_void) -> u32 {
    let obj = IocsObject::from_sub(this, std::mem::offset_of!(IocsObject, control_site_vtbl));
    IocsObject::add_ref(obj)
}

unsafe extern "win64" fn iocs_ctrl_release(this: *mut c_void) -> u32 {
    let obj = IocsObject::from_sub(this, std::mem::offset_of!(IocsObject, control_site_vtbl));
    IocsObject::release(obj)
}

unsafe extern "win64" fn iocs_ctrl_on_control_info_changed(_this: *mut c_void) -> HRESULT {
    S_OK
}

unsafe extern "win64" fn iocs_ctrl_lock_inplace_active(_this: *mut c_void, _lock: BOOL) -> HRESULT {
    S_OK
}

unsafe extern "win64" fn iocs_ctrl_get_extended_control(
    _this: *mut c_void,
    pp_disp: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_disp);
    E_NOTIMPL
}

unsafe extern "win64" fn iocs_ctrl_transform_coords(
    _this: *mut c_void,
    _p_ptl_himetric: *mut Sizel,
    _p_ptf_container: *mut [f32; 2],
    _flags: DWORD,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn iocs_ctrl_translate_accelerator(
    _this: *mut c_void,
    _p_msg: *mut MSG,
    _grf_modifiers: DWORD,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn iocs_ctrl_on_focus(_this: *mut c_void, _got_focus: BOOL) -> HRESULT {
    S_OK
}

unsafe extern "win64" fn iocs_ctrl_show_property_frame(_this: *mut c_void) -> HRESULT {
    E_NOTIMPL
}

fn iocs_control_site_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 10]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            iocs_ctrl_qi as *const () as usize,
            iocs_ctrl_add_ref as *const () as usize,
            iocs_ctrl_release as *const () as usize,
            iocs_ctrl_on_control_info_changed as *const () as usize,
            iocs_ctrl_lock_inplace_active as *const () as usize,
            iocs_ctrl_get_extended_control as *const () as usize,
            iocs_ctrl_transform_coords as *const () as usize,
            iocs_ctrl_translate_accelerator as *const () as usize,
            iocs_ctrl_on_focus as *const () as usize,
            iocs_ctrl_show_property_frame as *const () as usize,
        ]
    })
}

unsafe extern "win64" fn iocs_wndproc(
    hwnd: HWND,
    msg: UINT,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let raw = GetPropW(hwnd, iocs_prop_ptr());
    if raw == 0 {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let obj = raw as *mut IocsObject;
    let orig = (*obj)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .orig_wndproc;
    if msg == WM_NCDESTROY {
        iocs_detach_object(&*obj);
        IocsObject::release(obj);
    }
    if orig != 0 {
        crate::call_guest8(orig, hwnd as u64, msg as u64, wparam as u64, lparam as u64, 0, 0, 0, 0)
            as LRESULT
    } else {
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }
}

unsafe extern "win64" fn atl_ax_win_wndproc(
    hwnd: HWND,
    msg: UINT,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_CREATE {
        let len = GetWindowTextLengthW(hwnd);
        let mut buf = vec![0u16; (len.max(0) as usize) + 1];
        GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
        let _ = AtlAxCreateControlEx(
            buf.as_ptr(),
            hwnd,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null(),
            std::ptr::null_mut(),
        );
        return 0;
    }
    let wm_ctrl = WM_ATL_GET_CONTROL.load(Ordering::Acquire);
    if wm_ctrl != 0 && msg == wm_ctrl {
        let mut ctrl: *mut c_void = std::ptr::null_mut();
        let _ = AtlAxGetControl(hwnd, &mut ctrl);
        return ctrl as isize;
    }
    let wm_host = WM_ATL_GET_HOST.load(Ordering::Acquire);
    if wm_host != 0 && msg == wm_host {
        let mut host: *mut c_void = std::ptr::null_mut();
        let _ = AtlAxGetHost(hwnd, &mut host);
        return host as isize;
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

pub(crate) unsafe fn atl_ax_win_init_with_names(
    class_names: &[&str],
    style: u32,
) -> BOOL {
    if OleInitialize(std::ptr::null_mut()) < 0 {
        return FALSE;
    }
    let wp = atl_ax_win_wndproc as *const () as usize;
    crate::register_native_va(wp as u64, wp);
    let hinst = GetModuleHandleW(std::ptr::null());

    for &name in class_names {
        let name_w = strings::to_wide_z(name);
        let mut existing: WNDCLASSEX = std::mem::zeroed();
        existing.cb_size = std::mem::size_of::<WNDCLASSEX>() as u32;
        if GetClassInfoExW(hinst, name_w.as_ptr(), &mut existing) != 0 {
            continue;
        }
        let wcex = WNDCLASSEX {
            cb_size: std::mem::size_of::<WNDCLASSEX>() as u32,
            style,
            wndproc: wp,
            cls_extra: 0,
            wnd_extra: 0,
            instance: hinst as usize,
            icon: 0,
            cursor: 0,
            background: 0,
            menu_name: 0,
            class_name: name_w.as_ptr() as usize,
            icon_sm: 0,
        };
        if RegisterClassExW(&wcex) == 0 {
            return FALSE;
        }
    }

    if WM_ATL_GET_CONTROL.load(Ordering::Acquire) == 0 {
        let m = RegisterWindowMessageW(strings::to_wide_z("WM_ATLGETCONTROL").as_ptr());
        WM_ATL_GET_CONTROL.store(m, Ordering::Release);
    }
    if WM_ATL_GET_HOST.load(Ordering::Acquire) == 0 {
        let m = RegisterWindowMessageW(strings::to_wide_z("WM_ATLGETHOST").as_ptr());
        WM_ATL_GET_HOST.store(m, Ordering::Release);
    }
    TRUE
}

pub unsafe extern "win64" fn AtlAxWinInit() -> BOOL {
    atl_ax_win_init_with_names(&["AtlAxWin"], CS_GLOBALCLASS)
}

pub unsafe extern "win64" fn AtlAxAttachControl(
    control: *mut c_void,
    hwnd: HWND,
    container: *mut *mut c_void,
) -> HRESULT {
    if control.is_null() {
        return E_INVALIDARG;
    }
    let mut ole_obj: *mut c_void = std::ptr::null_mut();
    let hr_ole = com_call_qi(control, &IID_IOleObject, &mut ole_obj);
    let control_is_ole_object = hr_ole >= 0 && !ole_obj.is_null();
    let stored_ctrl = if control_is_ole_object {
        ole_obj
    } else {
        com_call_add_ref(control);
        control
    };

    let obj = Box::into_raw(Box::new(IocsObject {
        client_site_vtbl: iocs_client_site_vtbl(),
        container_vtbl: iocs_container_vtbl(),
        inplace_site_vtbl: iocs_inplace_site_vtbl(),
        inplace_frame_vtbl: iocs_inplace_frame_vtbl(),
        control_site_vtbl: iocs_control_site_vtbl(),
        refs: AtomicU32::new(1),
        state: Mutex::new(IocsState {
            hwnd,
            control: stored_ctrl,
            control_is_ole_object,
            orig_wndproc: 0,
        }),
    }));

    if control_is_ole_object {
        let _ = com_call_slot(ole_obj, 3, obj as u64, 0, 0, 0, 0, 0, 0);
    }

    if !hwnd.is_null() {
        let wp = iocs_wndproc as *const () as usize;
        crate::register_native_va(wp as u64, wp);
        let orig = SetWindowLongPtrW(hwnd, GWLP_WNDPROC, wp as isize) as usize;
        (*obj)
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .orig_wndproc = orig;
        IocsObject::add_ref(obj);
        SetPropW(hwnd, iocs_prop_ptr(), obj as usize);
    }

    if !container.is_null() {
        IocsObject::add_ref(obj);
        std::ptr::write_unaligned(container, obj as *mut c_void);
    }
    IocsObject::release(obj);

    if !hwnd.is_null() { S_OK } else { S_FALSE }
}

pub(crate) unsafe fn atl_ax_create_control_lic_ex_impl(
    lpsz_name: LPCWSTR,
    hwnd: HWND,
    p_stream: *mut c_void,
    pp_unk_container: *mut *mut c_void,
    pp_unk_control: *mut *mut c_void,
    _iid_sink: *const Guid,
    _punk_sink: *mut c_void,
    _lic: LPCWSTR,
) -> HRESULT {
    write_null_out(pp_unk_container);
    write_null_out(pp_unk_control);
    if lpsz_name.is_null() {
        return S_OK;
    }
    let name = read_wide_z(lpsz_name);
    if name.is_empty() {
        return S_OK;
    }

    let mut clsid_bytes = [0u8; 16];
    let resolved = if CLSIDFromString(lpsz_name, clsid_bytes.as_mut_ptr()) == S_OK
        || CLSIDFromProgID(lpsz_name, clsid_bytes.as_mut_ptr()) == S_OK
    {
        true
    } else if name.contains("://")
        || name.to_ascii_lowercase().starts_with("mshtml:")
        || name.to_ascii_lowercase().starts_with("about:")
    {
        clsid_bytes = CLSID_WebBrowser.to_bytes();
        true
    } else {
        false
    };
    if !resolved {
        return CO_E_CLASSSTRING;
    }

    let mut p_control: *mut c_void = std::ptr::null_mut();
    let iid_ole = IID_IOleObject.to_bytes();
    let hr = CoCreateInstance(
        clsid_bytes.as_ptr(),
        std::ptr::null_mut(),
        CLSCTX_ALL,
        iid_ole.as_ptr(),
        &mut p_control,
    );
    if hr < 0 {
        return hr;
    }

    let mut ps_init: *mut c_void = std::ptr::null_mut();
    if com_call_qi(p_control, &IID_IPersistStreamInit, &mut ps_init) >= 0 && !ps_init.is_null() {
        if p_stream.is_null() {
            // IPersistStreamInit::InitNew is slot 8
            let _ = com_call_slot(ps_init, 8, 0, 0, 0, 0, 0, 0, 0);
        } else {
            // IPersistStreamInit::Load is slot 5
            let _ = com_call_slot(ps_init, 5, p_stream as u64, 0, 0, 0, 0, 0, 0);
        }
        com_call_release(ps_init);
    }

    let mut p_unk_ctrl: *mut c_void = std::ptr::null_mut();
    let _ = com_call_qi(p_control, &IID_IUnknown, &mut p_unk_ctrl);
    com_call_release(p_control);

    let mut p_container: *mut c_void = std::ptr::null_mut();
    let _ = AtlAxAttachControl(p_unk_ctrl, hwnd, &mut p_container);

    if !pp_unk_container.is_null() {
        if !p_container.is_null() {
            com_call_add_ref(p_container);
        }
        std::ptr::write_unaligned(pp_unk_container, p_container);
    }
    if !pp_unk_control.is_null() {
        if !p_unk_ctrl.is_null() {
            com_call_add_ref(p_unk_ctrl);
        }
        std::ptr::write_unaligned(pp_unk_control, p_unk_ctrl);
    }
    if !p_unk_ctrl.is_null() {
        com_call_release(p_unk_ctrl);
    }
    if !p_container.is_null() {
        com_call_release(p_container);
    }
    S_OK
}

pub unsafe extern "win64" fn AtlAxCreateControl(
    lpsz_name: LPCWSTR,
    hwnd: HWND,
    p_stream: *mut c_void,
    pp_unk_container: *mut *mut c_void,
) -> HRESULT {
    atl_ax_create_control_lic_ex_impl(
        lpsz_name,
        hwnd,
        p_stream,
        pp_unk_container,
        std::ptr::null_mut(),
        std::ptr::null(),
        std::ptr::null_mut(),
        std::ptr::null(),
    )
}

pub unsafe extern "win64" fn AtlAxCreateControlEx(
    lpsz_name: LPCWSTR,
    hwnd: HWND,
    p_stream: *mut c_void,
    pp_unk_container: *mut *mut c_void,
    pp_unk_control: *mut *mut c_void,
    iid_sink: *const Guid,
    punk_sink: *mut c_void,
) -> HRESULT {
    atl_ax_create_control_lic_ex_impl(
        lpsz_name,
        hwnd,
        p_stream,
        pp_unk_container,
        pp_unk_control,
        iid_sink,
        punk_sink,
        std::ptr::null(),
    )
}

pub unsafe extern "win64" fn AtlAxGetHost(hwnd: HWND, host: *mut *mut c_void) -> HRESULT {
    if host.is_null() {
        return E_POINTER;
    }
    write_null_out(host);
    let raw = GetPropW(hwnd, iocs_prop_ptr());
    if raw == 0 {
        return E_FAIL;
    }
    let obj = raw as *mut IocsObject;
    iocs_qi_base(obj, &IID_IUnknown, host)
}

pub unsafe extern "win64" fn AtlAxGetControl(hwnd: HWND, p_unk: *mut *mut c_void) -> HRESULT {
    if p_unk.is_null() {
        return E_POINTER;
    }
    write_null_out(p_unk);
    let raw = GetPropW(hwnd, iocs_prop_ptr());
    if raw == 0 {
        return E_FAIL;
    }
    let obj = raw as *mut IocsObject;
    let ctrl = (*obj)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .control;
    if ctrl.is_null() {
        return E_FAIL;
    }
    com_call_qi(ctrl, &IID_IUnknown, p_unk)
}

/// Rewrites `{CLSID}` dialog item class names into `AtlAxWin` class + title per Wine `AX_ConvertDialogTemplate`.
unsafe fn convert_ax_dialog_template(src_tmpl: *const u8) -> Option<Vec<u16>> {
    if src_tmpl.is_null() {
        return None;
    }
    let mut off;
    let rd16 = |o: usize| -> u16 { std::ptr::read_unaligned(src_tmpl.add(o) as *const u16) };
    let rd32 = |o: usize| -> u32 { std::ptr::read_unaligned(src_tmpl.add(o) as *const u32) };
    let mut out: Vec<u16> = Vec::with_capacity(256);
    let push_words = |out: &mut Vec<u16>, start_b: usize, end_b: usize| {
        let mut p = start_b;
        while p + 2 <= end_b {
            out.push(rd16(p));
            p += 2;
        }
    };
    let read_wstr_end = |mut o: usize| -> usize {
        while rd16(o) != 0 {
            o += 2;
        }
        o + 2
    };

    let sig = rd16(0);
    let ver = rd16(2);
    let (ext, item_count) = if sig == 1 && ver == 0xFFFF {
        let style = rd32(12);
        let count = rd16(16);
        off = 26;
        off = if rd16(off) == 0xFFFF { off + 4 } else { read_wstr_end(off) }; // menu
        off = if rd16(off) == 0xFFFF { off + 4 } else { read_wstr_end(off) }; // class
        off = read_wstr_end(off); // title
        if (style & (DS_SETFONT | DS_SHELLFONT)) != 0 {
            off += 6;
            off = read_wstr_end(off);
        }
        (true, count)
    } else {
        let style = rd32(0);
        let count = rd16(8);
        off = 18;
        off = if rd16(off) == 0xFFFF { off + 4 } else { read_wstr_end(off) };
        off = if rd16(off) == 0xFFFF { off + 4 } else { read_wstr_end(off) };
        off = read_wstr_end(off);
        if (style & DS_SETFONT) != 0 {
            off += 2;
            off = read_wstr_end(off);
        }
        (false, count)
    };
    push_words(&mut out, 0, off);

    let ax_win_w = strings::to_wide_z("AtlAxWin");
    for _ in 0..item_count {
        off = (off + 3) & !3;
        if out.len() % 2 != 0 {
            out.push(0);
        }
        let item_hdr_end = off + if ext { 24 } else { 18 };
        push_words(&mut out, off, item_hdr_end);
        off = item_hdr_end;

        let cls_start = off;
        let cls_end = if rd16(off) == 0xFFFF { off + 4 } else { read_wstr_end(off) };
        let title_end = if rd16(cls_end) == 0xFFFF {
            cls_end + 4
        } else {
            read_wstr_end(cls_end)
        };
        if rd16(cls_start) == b'{' as u16 {
            out.extend_from_slice(&ax_win_w);
            push_words(&mut out, cls_start, cls_end);
        } else {
            push_words(&mut out, cls_start, title_end);
        }
        off = title_end;

        let extra_count = rd16(off) as usize;
        if extra_count == 0 {
            out.push(0);
            off += 2;
        } else {
            // DLGITEMTEMPLATEEX.extraCount counts only the creation-data bytes following the
            // 2-byte extraCount WORD; standard DLGITEMTEMPLATE includes the 2-byte count itself.
            let total_bytes = if ext { 2 + extra_count } else { extra_count.max(2) };
            let mut p = off;
            let end_b = off + total_bytes;
            while p + 2 <= end_b {
                out.push(rd16(p));
                p += 2;
            }
            if p < end_b {
                let last_byte = std::ptr::read_unaligned(src_tmpl.add(p));
                out.push(last_byte as u16);
            }
            off = end_b;
        }
    }
    Some(out)
}

pub unsafe extern "win64" fn AtlAxCreateDialogW(
    h_inst: HINSTANCE,
    name: LPCWSTR,
    owner: HWND,
    dlg_proc: usize,
    param: LPARAM,
) -> HWND {
    let hrsrc = FindResourceW(h_inst, name, RT_DIALOG as LPCWSTR);
    if hrsrc.is_null() {
        return std::ptr::null_mut();
    }
    let hgl = LoadResource(h_inst, hrsrc);
    if hgl.is_null() {
        return std::ptr::null_mut();
    }
    let ptr = LockResource(hgl) as *const u8;
    let res = if let Some(tmpl) = convert_ax_dialog_template(ptr) {
        CreateDialogIndirectParamW(h_inst, tmpl.as_ptr() as *const u8, owner, dlg_proc, param)
    } else {
        std::ptr::null_mut()
    };
    let _ = FreeResource(hgl);
    res
}

pub unsafe extern "win64" fn AtlAxCreateDialogA(
    h_inst: HINSTANCE,
    name: LPCSTR,
    owner: HWND,
    dlg_proc: usize,
    param: LPARAM,
) -> HWND {
    if is_intresource(name as usize) {
        return AtlAxCreateDialogW(h_inst, name as LPCWSTR, owner, dlg_proc, param);
    }
    let wide = strings::to_wide_z(&read_ansi_z(name));
    AtlAxCreateDialogW(h_inst, wide.as_ptr(), owner, dlg_proc, param)
}

pub unsafe extern "win64" fn AtlAxDialogBoxW(
    h_inst: HINSTANCE,
    name: LPCWSTR,
    owner: HWND,
    dlg_proc: usize,
    param: LPARAM,
) -> isize {
    let hrsrc = FindResourceW(h_inst, name, RT_DIALOG as LPCWSTR);
    if hrsrc.is_null() {
        return 0;
    }
    let hgl = LoadResource(h_inst, hrsrc);
    if hgl.is_null() {
        return 0;
    }
    let ptr = LockResource(hgl) as *const u8;
    let res = if let Some(tmpl) = convert_ax_dialog_template(ptr) {
        DialogBoxIndirectParamW(h_inst, tmpl.as_ptr() as *const u8, owner, dlg_proc, param)
    } else {
        0
    };
    let _ = FreeResource(hgl);
    res
}

pub unsafe extern "win64" fn AtlAxDialogBoxA(
    h_inst: HINSTANCE,
    name: LPCSTR,
    owner: HWND,
    dlg_proc: usize,
    param: LPARAM,
) -> isize {
    if is_intresource(name as usize) {
        return AtlAxDialogBoxW(h_inst, name as LPCWSTR, owner, dlg_proc, param);
    }
    let wide = strings::to_wide_z(&read_ansi_z(name));
    AtlAxDialogBoxW(h_inst, wide.as_ptr(), owner, dlg_proc, param)
}

// ---------------------------------------------------------------------------
// ATL 3.0 Module Lifecycle & Exports (`atl.dll`)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn AtlGetVersion(_reserved: *mut c_void) -> DWORD {
    ATL_VER_30
}

unsafe fn get_objmap_entry_v1(p_m: *const AtlModuleW, index: usize) -> Option<*mut AtlObjMapEntryV1> {
    let base = std::ptr::read_unaligned(std::ptr::addr_of!((*p_m).p_obj_map));
    if base.is_null() {
        return None;
    }
    let cb_size = std::ptr::read_unaligned(std::ptr::addr_of!((*p_m).cb_size)) as usize;
    let entry_ptr = if cb_size == ATL_VER1_SIZE {
        (base as *mut AtlObjMapEntryV1).add(index)
    } else {
        base.add(index) as *mut AtlObjMapEntryV1
    };
    let pclsid = std::ptr::read_unaligned(std::ptr::addr_of!((*entry_ptr).pclsid));
    if pclsid.is_null() { None } else { Some(entry_ptr) }
}

pub unsafe extern "win64" fn AtlModuleInit(
    p_m: *mut AtlModuleW,
    p: *mut AtlObjMapEntry,
    h: HINSTANCE,
) -> HRESULT {
    if p_m.is_null() {
        return E_INVALIDARG;
    }
    let size = std::ptr::read_unaligned(std::ptr::addr_of!((*p_m).cb_size)) as usize;
    let full_size = std::mem::size_of::<AtlModuleW>();
    if size != ATL_VER1_SIZE && size != full_size && size != full_size + std::mem::size_of::<usize>() {
        return E_INVALIDARG;
    }
    std::ptr::write_bytes(p_m as *mut u8, 0, size);
    std::ptr::write_unaligned(std::ptr::addr_of_mut!((*p_m).cb_size), size as u32);
    std::ptr::write_unaligned(std::ptr::addr_of_mut!((*p_m).h_inst), h);
    std::ptr::write_unaligned(std::ptr::addr_of_mut!((*p_m).h_inst_resource), h);
    std::ptr::write_unaligned(std::ptr::addr_of_mut!((*p_m).h_inst_typelib), h);
    std::ptr::write_unaligned(std::ptr::addr_of_mut!((*p_m).p_obj_map), p);
    std::ptr::write_unaligned(std::ptr::addr_of_mut!((*p_m).h_heap), GetProcessHeap());

    InitializeCriticalSection(std::ptr::addr_of_mut!((*p_m).cs_type_info_holder));
    InitializeCriticalSection(std::ptr::addr_of_mut!((*p_m).cs_window_create));
    InitializeCriticalSection(std::ptr::addr_of_mut!((*p_m).cs_obj_map));

    if !p.is_null() && size > ATL_VER1_SIZE {
        let mut i = 0usize;
        loop {
            let entry = std::ptr::read_unaligned(p.add(i));
            if entry.v1.pclsid.is_null() {
                break;
            }
            if entry.pfn_object_main != 0 {
                let _ = crate::call_guest8(entry.pfn_object_main, TRUE as u64, 0, 0, 0, 0, 0, 0, 0);
            }
            i += 1;
        }
    }
    S_OK
}

pub unsafe extern "win64" fn AtlModuleTerm(p_m: *mut AtlModuleW) -> HRESULT {
    if p_m.is_null() {
        return E_INVALIDARG;
    }
    let size = std::ptr::read_unaligned(std::ptr::addr_of!((*p_m).cb_size)) as usize;
    if size > ATL_VER1_SIZE {
        let mut iter = std::ptr::read_unaligned(std::ptr::addr_of!((*p_m).p_term_funcs));
        std::ptr::write_unaligned(std::ptr::addr_of_mut!((*p_m).p_term_funcs), std::ptr::null_mut());
        while !iter.is_null() {
            let elem = std::ptr::read_unaligned(iter);
            if elem.p_func != 0 {
                let _ = crate::call_guest8(elem.p_func, elem.dw as u64, 0, 0, 0, 0, 0, 0, 0);
            }
            let next = elem.p_next;
            crate::ucrt::heap::free(iter as *mut c_void);
            iter = next;
        }
    }
    DeleteCriticalSection(std::ptr::addr_of_mut!((*p_m).cs_type_info_holder));
    DeleteCriticalSection(std::ptr::addr_of_mut!((*p_m).cs_window_create));
    DeleteCriticalSection(std::ptr::addr_of_mut!((*p_m).cs_obj_map));
    S_OK
}

pub unsafe extern "win64" fn AtlModuleAddTermFunc(
    p_m: *mut AtlModuleW,
    p_func: usize,
    dw: usize,
) -> HRESULT {
    if p_m.is_null() {
        return E_INVALIDARG;
    }
    let size = std::ptr::read_unaligned(std::ptr::addr_of!((*p_m).cb_size)) as usize;
    if size > ATL_VER1_SIZE {
        let node = crate::ucrt::heap::malloc(std::mem::size_of::<AtlTermFuncElem>())
            as *mut AtlTermFuncElem;
        if node.is_null() {
            return E_OUTOFMEMORY;
        }
        let head = std::ptr::read_unaligned(std::ptr::addr_of!((*p_m).p_term_funcs));
        std::ptr::write_unaligned(
            node,
            AtlTermFuncElem {
                p_func,
                dw,
                p_next: head,
            },
        );
        std::ptr::write_unaligned(std::ptr::addr_of_mut!((*p_m).p_term_funcs), node);
    }
    S_OK
}

pub unsafe extern "win64" fn AtlModuleGetClassObject(
    p_m: *mut AtlModuleW,
    rclsid: *const Guid,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    if p_m.is_null() || rclsid.is_null() || riid.is_null() {
        return E_INVALIDARG;
    }
    let target = std::ptr::read_unaligned(rclsid);
    let mut i = 0usize;
    while let Some(obj) = get_objmap_entry_v1(p_m, i) {
        let entry = std::ptr::read_unaligned(obj);
        if std::ptr::read_unaligned(entry.pclsid) == target && entry.pfn_get_class_object != 0 {
            let mut p_cf = entry.p_cf;
            let mut hres = S_OK;
            if p_cf.is_null() {
                hres = crate::call_guest8(
                    entry.pfn_get_class_object,
                    entry.pfn_create_instance as u64,
                    (&IID_IUnknown as *const Guid) as u64,
                    (&mut p_cf as *mut *mut c_void) as u64,
                    0,
                    0,
                    0,
                    0,
                    0,
                ) as HRESULT;
                std::ptr::write_unaligned(std::ptr::addr_of_mut!((*obj).p_cf), p_cf);
            }
            if !p_cf.is_null() {
                hres = com_call_qi(p_cf, riid, ppv);
            }
            return hres;
        }
        i += 1;
    }
    CLASS_E_CLASSNOTAVAILABLE
}

pub unsafe extern "win64" fn AtlModuleRegisterClassObjects(
    p_m: *mut AtlModuleW,
    dw_cls_context: DWORD,
    dw_flags: DWORD,
) -> HRESULT {
    if p_m.is_null() {
        return E_INVALIDARG;
    }
    let mut i = 0usize;
    while let Some(obj) = get_objmap_entry_v1(p_m, i) {
        let entry = std::ptr::read_unaligned(obj);
        if entry.pfn_get_class_object != 0 {
            let mut p_unk: *mut c_void = std::ptr::null_mut();
            let rc = crate::call_guest8(
                entry.pfn_get_class_object,
                entry.pfn_create_instance as u64,
                (&IID_IUnknown as *const Guid) as u64,
                (&mut p_unk as *mut *mut c_void) as u64,
                0,
                0,
                0,
                0,
                0,
            ) as HRESULT;
            if rc >= 0 && !p_unk.is_null() {
                let mut reg_id: DWORD = 0;
                let clsid_bytes = std::ptr::read_unaligned(entry.pclsid).to_bytes();
                let _ = CoRegisterClassObject(
                    clsid_bytes.as_ptr(),
                    p_unk,
                    dw_cls_context,
                    dw_flags,
                    &mut reg_id,
                );
                std::ptr::write_unaligned(std::ptr::addr_of_mut!((*obj).dw_register), reg_id);
                com_call_release(p_unk);
            }
        }
        i += 1;
    }
    S_OK
}

pub unsafe extern "win64" fn AtlModuleRevokeClassObjects(p_m: *mut AtlModuleW) -> HRESULT {
    if p_m.is_null() {
        return E_INVALIDARG;
    }
    let mut i = 0usize;
    while let Some(obj) = get_objmap_entry_v1(p_m, i) {
        let reg_id = std::ptr::read_unaligned(std::ptr::addr_of!((*obj).dw_register));
        if reg_id != 0 {
            let _ = CoRevokeClassObject(reg_id);
            std::ptr::write_unaligned(std::ptr::addr_of_mut!((*obj).dw_register), 0);
        }
        i += 1;
    }
    S_OK
}

pub unsafe extern "win64" fn AtlModuleRegisterServer(
    p_m: *mut AtlModuleW,
    b_reg_typelib: BOOL,
    clsid: *const Guid,
) -> HRESULT {
    if p_m.is_null() {
        return E_INVALIDARG;
    }
    let filter = read_guid(clsid);
    let cb_size = std::ptr::read_unaligned(std::ptr::addr_of!((*p_m).cb_size)) as usize;
    let mut i = 0usize;
    while let Some(obj) = get_objmap_entry_v1(p_m, i) {
        let v1 = std::ptr::read_unaligned(obj);
        let obj_clsid = std::ptr::read_unaligned(v1.pclsid);
        if filter.is_none() || filter == Some(obj_clsid) {
            if v1.pfn_update_registry != 0 {
                let hr = crate::call_guest8(
                    v1.pfn_update_registry,
                    TRUE as u64,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                ) as HRESULT;
                if hr < 0 {
                    return hr;
                }
            }
            if cb_size > ATL_VER1_SIZE {
                let full = std::ptr::read_unaligned(obj as *const AtlObjMapEntry);
                if full.pfn_get_category_map != 0 {
                    let catmap = crate::call_guest8(
                        full.pfn_get_category_map,
                        0,
                        0,
                        0,
                        0,
                        0,
                        0,
                        0,
                        0,
                    ) as *const AtlCatMapEntry;
                    if !catmap.is_null() {
                        let hr = AtlRegisterClassCategoriesHelper(v1.pclsid, catmap, TRUE);
                        if hr < 0 {
                            return hr;
                        }
                    }
                }
            }
        }
        i += 1;
    }
    if b_reg_typelib != 0 {
        let hinst_tlb = std::ptr::read_unaligned(std::ptr::addr_of!((*p_m).h_inst_typelib));
        let hr = atl_register_typelib_impl(hinst_tlb, std::ptr::null());
        if hr < 0 {
            return hr;
        }
    }
    S_OK
}

pub unsafe extern "win64" fn AtlModuleUnregisterServerEx(
    p_m: *mut AtlModuleW,
    _b_unreg_typelib: BOOL,
    clsid: *const Guid,
) -> HRESULT {
    if p_m.is_null() {
        return E_INVALIDARG;
    }
    let filter = read_guid(clsid);
    let cb_size = std::ptr::read_unaligned(std::ptr::addr_of!((*p_m).cb_size)) as usize;
    let mut i = 0usize;
    while let Some(obj) = get_objmap_entry_v1(p_m, i) {
        let v1 = std::ptr::read_unaligned(obj);
        let obj_clsid = std::ptr::read_unaligned(v1.pclsid);
        if filter.is_none() || filter == Some(obj_clsid) {
            if cb_size > ATL_VER1_SIZE {
                let full = std::ptr::read_unaligned(obj as *const AtlObjMapEntry);
                if full.pfn_get_category_map != 0 {
                    let catmap = crate::call_guest8(
                        full.pfn_get_category_map,
                        0,
                        0,
                        0,
                        0,
                        0,
                        0,
                        0,
                        0,
                    ) as *const AtlCatMapEntry;
                    if !catmap.is_null() {
                        let _ = AtlRegisterClassCategoriesHelper(v1.pclsid, catmap, FALSE);
                    }
                }
            }
            if v1.pfn_update_registry != 0 {
                let hr = crate::call_guest8(
                    v1.pfn_update_registry,
                    FALSE as u64,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                    0,
                ) as HRESULT;
                if hr < 0 {
                    return hr;
                }
            }
        }
        i += 1;
    }
    S_OK
}

pub unsafe extern "win64" fn AtlModuleUnregisterServer(
    p_m: *mut AtlModuleW,
    clsid: *const Guid,
) -> HRESULT {
    AtlModuleUnregisterServerEx(p_m, FALSE, clsid)
}

pub unsafe extern "win64" fn AtlModuleLoadTypeLib(
    p_m: *mut AtlModuleW,
    lpsz_index: LPCWSTR,
    pbstr_path: *mut *mut u16,
    pp_typelib: *mut *mut c_void,
) -> HRESULT {
    if p_m.is_null() {
        return E_INVALIDARG;
    }
    let hinst_tlb = std::ptr::read_unaligned(std::ptr::addr_of!((*p_m).h_inst_typelib));
    atl_load_typelib_impl(hinst_tlb, lpsz_index, pbstr_path, pp_typelib)
}

pub unsafe extern "win64" fn AtlModuleRegisterTypeLib(
    p_m: *mut AtlModuleW,
    lpsz_index: LPCWSTR,
) -> HRESULT {
    if p_m.is_null() {
        return E_INVALIDARG;
    }
    let hinst_tlb = std::ptr::read_unaligned(std::ptr::addr_of!((*p_m).h_inst_typelib));
    atl_register_typelib_impl(hinst_tlb, lpsz_index)
}

pub unsafe extern "win64" fn AtlModuleUnRegisterTypeLib(
    p_m: *mut AtlModuleW,
    lpsz_index: LPCWSTR,
) -> HRESULT {
    if p_m.is_null() {
        return E_INVALIDARG;
    }
    let inst = std::ptr::addr_of!((*p_m).h_inst_typelib).read_unaligned();
    atl_unregister_typelib_impl(inst, lpsz_index)
}

pub unsafe extern "win64" fn AtlModuleUpdateRegistryFromResourceD(
    p_m: *mut AtlModuleW,
    lpsz_res: LPCWSTR,
    b_register: BOOL,
    p_map_entries: *const AtlRegMapEntry,
    p_reg: *mut c_void,
) -> HRESULT {
    if p_m.is_null() {
        return E_INVALIDARG;
    }
    let h_inst = std::ptr::read_unaligned(std::ptr::addr_of!((*p_m).h_inst));
    atl_update_registry_from_resource_d_impl(h_inst, lpsz_res, b_register, p_map_entries, p_reg)
}

pub unsafe extern "win64" fn AtlModuleAddCreateWndData(
    p_m: *mut AtlModuleW,
    p_data: *mut AtlCreateWndData,
    pv_object: *mut c_void,
) {
    if p_m.is_null() || p_data.is_null() {
        return;
    }
    let tid = GetCurrentThreadId();
    std::ptr::write_unaligned(std::ptr::addr_of_mut!((*p_data).p_this), pv_object);
    std::ptr::write_unaligned(std::ptr::addr_of_mut!((*p_data).thread_id), tid);

    let cs = std::ptr::addr_of_mut!((*p_m).cs_window_create);
    EnterCriticalSection(cs);
    let head = std::ptr::read_unaligned(std::ptr::addr_of!((*p_m).p_create_wnd_list));
    std::ptr::write_unaligned(std::ptr::addr_of_mut!((*p_data).p_next), head);
    std::ptr::write_unaligned(std::ptr::addr_of_mut!((*p_m).p_create_wnd_list), p_data);
    LeaveCriticalSection(cs);
}

pub unsafe extern "win64" fn AtlModuleExtractCreateWndData(p_m: *mut AtlModuleW) -> *mut c_void {
    if p_m.is_null() {
        return std::ptr::null_mut();
    }
    let tid = GetCurrentThreadId();
    let cs = std::ptr::addr_of_mut!((*p_m).cs_window_create);
    EnterCriticalSection(cs);
    let mut prev: *mut AtlCreateWndData = std::ptr::null_mut();
    let mut iter = std::ptr::read_unaligned(std::ptr::addr_of!((*p_m).p_create_wnd_list));
    let mut ret = std::ptr::null_mut();
    while !iter.is_null() {
        let cur = std::ptr::read_unaligned(iter);
        if cur.thread_id == tid {
            if prev.is_null() {
                std::ptr::write_unaligned(std::ptr::addr_of_mut!((*p_m).p_create_wnd_list), cur.p_next);
            } else {
                std::ptr::write_unaligned(std::ptr::addr_of_mut!((*prev).p_next), cur.p_next);
            }
            ret = cur.p_this;
            break;
        }
        prev = iter;
        iter = cur.p_next;
    }
    LeaveCriticalSection(cs);
    ret
}

pub(crate) unsafe fn atl_register_wnd_class_info_a_impl(
    h_inst: HINSTANCE,
    wci: *mut AtlWndClassInfoA,
    p_proc: *mut usize,
) -> ATOM {
    if wci.is_null() {
        return 0;
    }
    let mut atom = std::ptr::read_unaligned(std::ptr::addr_of!((*wci).atom));
    if atom == 0 {
        let mut wc = std::ptr::read_unaligned(std::ptr::addr_of!((*wci).wc));
        if wc.class_name == 0 {
            let auto_s = format!("ATL:{:016X}\0", wci as usize);
            let bytes = auto_s.as_bytes();
            let n = bytes.len().min(21);
            let auto_ptr = std::ptr::addr_of_mut!((*wci).sz_auto_name) as *mut u8;
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), auto_ptr, n);
            if n == 21 {
                std::ptr::write_unaligned(auto_ptr.add(20), 0);
            }
            wc.class_name = auto_ptr as usize;
            std::ptr::write_unaligned(std::ptr::addr_of_mut!((*wci).wc.class_name), wc.class_name);
        }
        let mut existing: WNDCLASSEX = std::mem::zeroed();
        existing.cb_size = std::mem::size_of::<WNDCLASSEX>() as u32;
        atom = GetClassInfoExA(h_inst, wc.class_name as LPCSTR, &mut existing) as ATOM;
        let wndproc = wc.wndproc;
        if atom == 0 {
            wc.cb_size = std::mem::size_of::<WNDCLASSEX>() as u32;
            wc.instance = h_inst as usize;
            let b_sys = std::ptr::read_unaligned(std::ptr::addr_of!((*wci).b_system_cursor));
            let cursor_id = std::ptr::read_unaligned(std::ptr::addr_of!((*wci).lpsz_cursor_id));
            wc.cursor = LoadCursorA(if b_sys != 0 { std::ptr::null_mut() } else { h_inst }, cursor_id);
            atom = RegisterClassExA(&wc);
            std::ptr::write_unaligned(std::ptr::addr_of_mut!((*wci).wc), wc);
        }
        std::ptr::write_unaligned(std::ptr::addr_of_mut!((*wci).p_wnd_proc), wndproc);
        std::ptr::write_unaligned(std::ptr::addr_of_mut!((*wci).atom), atom);
    }
    let orig_name = std::ptr::read_unaligned(std::ptr::addr_of!((*wci).lpsz_orig_name));
    if !orig_name.is_null() && !p_proc.is_null() {
        let wp = std::ptr::read_unaligned(std::ptr::addr_of!((*wci).p_wnd_proc));
        std::ptr::write_unaligned(p_proc, wp);
    }
    atom
}

pub(crate) unsafe fn atl_register_wnd_class_info_w_impl(
    h_inst: HINSTANCE,
    wci: *mut AtlWndClassInfoW,
    p_proc: *mut usize,
) -> ATOM {
    if wci.is_null() {
        return 0;
    }
    let mut atom = std::ptr::read_unaligned(std::ptr::addr_of!((*wci).atom));
    if atom == 0 {
        let mut wc = std::ptr::read_unaligned(std::ptr::addr_of!((*wci).wc));
        if wc.class_name == 0 {
            let auto_w = strings::to_wide_z(&format!("ATL:{:016X}", wci as usize));
            let n = auto_w.len().min(21);
            let auto_ptr = std::ptr::addr_of_mut!((*wci).sz_auto_name) as *mut u16;
            for (i, &u) in auto_w[..n].iter().enumerate() {
                std::ptr::write_unaligned(auto_ptr.add(i), u);
            }
            if n == 21 {
                std::ptr::write_unaligned(auto_ptr.add(20), 0);
            }
            wc.class_name = auto_ptr as usize;
            std::ptr::write_unaligned(std::ptr::addr_of_mut!((*wci).wc.class_name), wc.class_name);
        }
        let mut existing: WNDCLASSEX = std::mem::zeroed();
        existing.cb_size = std::mem::size_of::<WNDCLASSEX>() as u32;
        atom = GetClassInfoExW(h_inst, wc.class_name as LPCWSTR, &mut existing) as ATOM;
        let wndproc = wc.wndproc;
        if atom == 0 {
            wc.cb_size = std::mem::size_of::<WNDCLASSEX>() as u32;
            wc.instance = h_inst as usize;
            let b_sys = std::ptr::read_unaligned(std::ptr::addr_of!((*wci).b_system_cursor));
            let cursor_id = std::ptr::read_unaligned(std::ptr::addr_of!((*wci).lpsz_cursor_id));
            wc.cursor = LoadCursorW(if b_sys != 0 { std::ptr::null_mut() } else { h_inst }, cursor_id);
            atom = RegisterClassExW(&wc);
            std::ptr::write_unaligned(std::ptr::addr_of_mut!((*wci).wc), wc);
        }
        std::ptr::write_unaligned(std::ptr::addr_of_mut!((*wci).p_wnd_proc), wndproc);
        std::ptr::write_unaligned(std::ptr::addr_of_mut!((*wci).atom), atom);
    }
    let orig_name = std::ptr::read_unaligned(std::ptr::addr_of!((*wci).lpsz_orig_name));
    if !orig_name.is_null() && !p_proc.is_null() {
        let wp = std::ptr::read_unaligned(std::ptr::addr_of!((*wci).p_wnd_proc));
        std::ptr::write_unaligned(p_proc, wp);
    }
    atom
}

pub unsafe extern "win64" fn AtlModuleRegisterWndClassInfoA(
    p_m: *mut AtlModuleW,
    wci: *mut AtlWndClassInfoA,
    p_proc: *mut usize,
) -> ATOM {
    if p_m.is_null() {
        return 0;
    }
    let h_inst = std::ptr::read_unaligned(std::ptr::addr_of!((*p_m).h_inst));
    atl_register_wnd_class_info_a_impl(h_inst, wci, p_proc)
}

pub unsafe extern "win64" fn AtlModuleRegisterWndClassInfoW(
    p_m: *mut AtlModuleW,
    wci: *mut AtlWndClassInfoW,
    p_proc: *mut usize,
) -> ATOM {
    if p_m.is_null() {
        return 0;
    }
    let h_inst = std::ptr::read_unaligned(std::ptr::addr_of!((*p_m).h_inst));
    atl_register_wnd_class_info_w_impl(h_inst, wci, p_proc)
}

// ---------------------------------------------------------------------------
// COM DLL Server Entry Points (`atl.dll`)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    S_FALSE
}

pub unsafe extern "win64" fn DllGetClassObject(
    clsid: *const Guid,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(c) = read_guid(clsid) else {
        return E_INVALIDARG;
    };
    if c == CLSID_Registrar {
        register_vtbl_struct(&REGISTRAR_CF_VTBL);
        return registrar_cf_qi(&REGISTRAR_CF as *const RegistrarCfObj as *mut c_void, riid, ppv);
    }
    CLASS_E_CLASSNOTAVAILABLE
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

    #[repr(C)]
    struct MockUnk {
        vtbl: *const usize,
        refs: AtomicU32,
        other_iface_offset: usize,
    }

    const IID_MOCK_ALT: Guid = guid("11111111-2222-3333-4444-555555555555");

    unsafe extern "win64" fn mock_qi(
        this: *mut MockUnk,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        let g = std::ptr::read_unaligned(riid);
        if g == IID_IUnknown || g == IID_MOCK_ALT {
            mock_add_ref(this);
            std::ptr::write_unaligned(ppv, this as *mut c_void);
            S_OK
        } else {
            write_null_out(ppv);
            E_NOINTERFACE
        }
    }

    unsafe extern "win64" fn mock_add_ref(this: *mut MockUnk) -> u32 {
        (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
    }

    unsafe extern "win64" fn mock_release(this: *mut MockUnk) -> u32 {
        (*this).refs.fetch_sub(1, Ordering::AcqRel).saturating_sub(1)
    }

    fn mock_vtbl() -> *const usize {
        static VTBL: OnceLock<[usize; 3]> = OnceLock::new();
        register_vtable_once(&VTBL, || {
            [
                mock_qi as *const () as usize,
                mock_add_ref as *const () as usize,
                mock_release as *const () as usize,
            ]
        })
    }

    #[test]
    fn atl_version_and_metric_roundtrip() {
        unsafe {
            assert_eq!(AtlGetVersion(std::ptr::null_mut()), ATL_VER_30);
            let px = Sizel { cx: 96, cy: 192 };
            let mut hm = Sizel { cx: 0, cy: 0 };
            let mut back = Sizel { cx: 0, cy: 0 };
            AtlPixelToHiMetric(&px, &mut hm);
            assert!(hm.cx > 0 && hm.cy > 0);
            AtlHiMetricToPixel(&hm, &mut back);
            assert_eq!(back.cx, px.cx);
            assert_eq!(back.cy, px.cy);
        }
    }

    #[test]
    fn atl_com_ptr_assign_and_internal_qi() {
        unsafe {
            let mut obj = MockUnk {
                vtbl: mock_vtbl(),
                refs: AtomicU32::new(1),
                other_iface_offset: 0,
            };
            let mut slot: *mut c_void = std::ptr::null_mut();
            let ret = AtlComPtrAssign(&mut slot, &mut obj as *mut MockUnk as *mut c_void);
            assert_eq!(ret, &mut obj as *mut MockUnk as *mut c_void);
            assert_eq!(obj.refs.load(Ordering::Acquire), 2);

            let entries = [
                AtlIntmapEntry {
                    piid: &IID_MOCK_ALT,
                    dw: 0,
                    p_func: 1,
                },
                AtlIntmapEntry {
                    piid: std::ptr::null(),
                    dw: 0,
                    p_func: 0,
                },
            ];
            let mut out: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                AtlInternalQueryInterface(
                    &mut obj as *mut MockUnk as *mut c_void,
                    entries.as_ptr(),
                    &IID_MOCK_ALT,
                    &mut out
                ),
                S_OK
            );
            assert_eq!(out, &mut obj as *mut MockUnk as *mut c_void);
            assert_eq!(obj.refs.load(Ordering::Acquire), 3);

            // Release via AtlComPtrAssign(NULL)
            AtlComPtrAssign(&mut slot, std::ptr::null_mut());
            assert!(slot.is_null());
            assert_eq!(obj.refs.load(Ordering::Acquire), 2);
            com_call_release(out);
            assert_eq!(obj.refs.load(Ordering::Acquire), 1);
        }
    }

    #[test]
    fn atl_inproc_marshal_roundtrip() {
        unsafe {
            let mut obj = MockUnk {
                vtbl: mock_vtbl(),
                refs: AtomicU32::new(1),
                other_iface_offset: 0,
            };
            let mut stm: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                AtlMarshalPtrInProc(
                    &mut obj as *mut MockUnk as *mut c_void,
                    &IID_IUnknown,
                    &mut stm
                ),
                S_OK
            );
            assert!(!stm.is_null());
            assert_eq!(obj.refs.load(Ordering::Acquire), 2);

            let mut out: *mut c_void = std::ptr::null_mut();
            assert_eq!(AtlUnmarshalPtr(stm, &IID_MOCK_ALT, &mut out), S_OK);
            assert_eq!(out, &mut obj as *mut MockUnk as *mut c_void);
            assert_eq!(obj.refs.load(Ordering::Acquire), 2);
            // Calling AtlFreeMarshalStream after AtlUnmarshalPtr must NOT double-release `obj`.
            assert_eq!(AtlFreeMarshalStream(stm), S_OK);
            assert_eq!(obj.refs.load(Ordering::Acquire), 2);
            com_call_release(out);
            assert_eq!(obj.refs.load(Ordering::Acquire), 1);
        }
    }

    #[test]
    fn atl_iocs_distinct_interface_vtables_and_dispatch() {
        unsafe {
            let mut mock = MockUnk {
                vtbl: mock_vtbl(),
                refs: AtomicU32::new(1),
                other_iface_offset: 0,
            };
            let mut site: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                AtlAxAttachControl(
                    &mut mock as *mut MockUnk as *mut c_void,
                    std::ptr::null_mut(),
                    &mut site,
                ),
                S_FALSE
            );
            assert!(!site.is_null());

            let mut cont: *mut c_void = std::ptr::null_mut();
            let mut ips: *mut c_void = std::ptr::null_mut();
            let mut ipf: *mut c_void = std::ptr::null_mut();
            let mut ctrl_site: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(site, &IID_IOleContainer, &mut cont), S_OK);
            assert_eq!(com_call_qi(site, &IID_IOleInPlaceSiteWindowless, &mut ips), S_OK);
            assert_eq!(com_call_qi(site, &IID_IOleInPlaceFrame, &mut ipf), S_OK);
            assert_eq!(com_call_qi(site, &IID_IOleControlSite, &mut ctrl_site), S_OK);

            // Distinct COM sub-object pointers for distinct interfaces
            assert_ne!(site, cont);
            assert_ne!(site, ips);
            assert_ne!(site, ipf);
            assert_ne!(site, ctrl_site);
            assert_ne!(cont, ips);

            // COM IUnknown identity holds across all sub-objects
            let mut unk_a: *mut c_void = std::ptr::null_mut();
            let mut unk_b: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(cont, &IID_IUnknown, &mut unk_a), S_OK);
            assert_eq!(com_call_qi(ctrl_site, &IID_IUnknown, &mut unk_b), S_OK);
            assert_eq!(unk_a, site);
            assert_eq!(unk_b, site);

            // Invoke high/distinct vtable slots safely without crashing or misdispatching
            let mut ppenum: *mut c_void = 0x1234usize as *mut c_void;
            assert_eq!(
                super::com_call_slot(cont, 4, 0, (&mut ppenum as *mut *mut c_void) as u64, 0, 0, 0, 0, 0)
                    as HRESULT,
                E_NOTIMPL
            );
            assert!(ppenum.is_null());
            // IOleInPlaceSite::CanInPlaceActivate (slot 5)
            assert_eq!(super::com_call_slot(ips, 5, 0, 0, 0, 0, 0, 0, 0) as HRESULT, S_OK);
            // IOleInPlaceSiteWindowless::CanWindowlessActivate (slot 18) & OnDefWindowMessage (slot 29)
            assert_eq!(super::com_call_slot(ips, 18, 0, 0, 0, 0, 0, 0, 0) as HRESULT, S_FALSE);
            let mut lres: LRESULT = 99;
            assert_eq!(
                super::com_call_slot(ips, 29, 0, 0, 0, (&mut lres as *mut LRESULT) as u64, 0, 0, 0)
                    as HRESULT,
                S_FALSE
            );
            assert_eq!(lres, 0);
            // IOleInPlaceFrame::EnableModeless (slot 13)
            assert_eq!(super::com_call_slot(ipf, 13, 1, 0, 0, 0, 0, 0, 0) as HRESULT, S_OK);
            // IOleControlSite::OnFocus (slot 8)
            assert_eq!(super::com_call_slot(ctrl_site, 8, 1, 0, 0, 0, 0, 0, 0) as HRESULT, S_OK);

            com_call_release(unk_a);
            com_call_release(unk_b);
            com_call_release(ctrl_site);
            com_call_release(ipf);
            com_call_release(ips);
            com_call_release(cont);
            com_call_release(site);
            assert_eq!(mock.refs.load(Ordering::Acquire), 1);
        }
    }

    #[test]
    fn atl_convert_ax_dialog_template_ex_extra_count() {
        unsafe {
            // Build a DLGTEMPLATEEX with 2 items:
            // Item 1 has extraCount = 4 bytes ([0x11, 0x22, 0x33, 0x44])
            // Item 2 has class "{1234}" and extraCount = 1 byte ([0x5A])
            let mut raw: Vec<u16> = Vec::new();
            // DLGTEMPLATEEX header (26 bytes = 13 u16s)
            raw.push(1); // dlgVer
            raw.push(0xFFFF); // signature
            raw.extend_from_slice(&[0, 0]); // helpID
            raw.extend_from_slice(&[0, 0]); // exStyle
            raw.extend_from_slice(&[0, 0]); // style (no DS_SETFONT)
            raw.push(2); // cDlgItems = 2
            raw.extend_from_slice(&[0, 0, 100, 100]); // x, y, cx, cy
            raw.push(0); // menu = ""
            raw.push(0); // class = ""
            raw.push(0); // title = ""
            // Align to 4 bytes before Item 1
            if raw.len() % 2 != 0 {
                raw.push(0);
            }
            // Item 1: DLGITEMTEMPLATEEX (24 bytes = 12 u16s)
            raw.extend_from_slice(&[0; 12]);
            raw.extend_from_slice(&[0xFFFF, 0x0080]); // class atom: Button
            raw.push(0); // title = ""
            raw.push(4); // extraCount = 4 payload bytes
            raw.push(0x2211); // payload bytes 0..2
            raw.push(0x4433); // payload bytes 2..4
            // Align to 4 bytes before Item 2
            if raw.len() % 2 != 0 {
                raw.push(0);
            }
            // Item 2: DLGITEMTEMPLATEEX (24 bytes = 12 u16s)
            raw.extend_from_slice(&[0; 12]);
            for ch in "{1234}\0".encode_utf16() {
                raw.push(ch);
            }
            raw.push(0); // title = ""
            raw.push(1); // extraCount = 1 payload byte
            raw.push(0x005A); // 1 payload byte 0x5A (+ trailing pad)

            let conv = convert_ax_dialog_template(raw.as_ptr() as *const u8).unwrap();
            // Item 1's 4 payload bytes (0x2211, 0x4433) must NOT be truncated
            assert!(conv.windows(3).any(|w| w == [4, 0x2211, 0x4433]));
            // Item 2's class "{1234}" must be rewritten to "AtlAxWin" followed by "{1234}"
            let ax_win = strings::to_wide_z("AtlAxWin");
            assert!(conv.windows(ax_win.len()).any(|w| w == ax_win.as_slice()));
            // Item 2's 1-byte creation data must be preserved
            assert!(conv.windows(2).any(|w| w == [1, 0x005A]));
        }
    }

    #[test]
    fn atl_module_init_create_wnd_data_and_registrar_cf() {
        unsafe {
            let mut module: AtlModuleW = std::mem::zeroed();
            module.cb_size = std::mem::size_of::<AtlModuleW>() as u32;
            assert_eq!(AtlModuleInit(&mut module, std::ptr::null_mut(), 0x1000 as HINSTANCE), S_OK);
            assert_eq!(module.h_inst, 0x1000 as HINSTANCE);

            let mut wnd_data: AtlCreateWndData = std::mem::zeroed();
            let sentinel = 0xCAFE_1234usize as *mut c_void;
            AtlModuleAddCreateWndData(&mut module, &mut wnd_data, sentinel);
            assert_eq!(AtlModuleExtractCreateWndData(&mut module), sentinel);
            assert!(AtlModuleExtractCreateWndData(&mut module).is_null());
            assert_eq!(AtlModuleTerm(&mut module), S_OK);

            // DllGetClassObject for CLSID_Registrar
            let mut cf: *mut c_void = std::ptr::null_mut();
            assert_eq!(DllGetClassObject(&CLSID_Registrar, &IID_IClassFactory, &mut cf), S_OK);
            assert!(!cf.is_null());
            let mut reg: *mut c_void = std::ptr::null_mut();
            // IClassFactory::CreateInstance is slot 3
            let hr = super::com_call_slot(
                cf,
                3,
                0,
                (&IID_IRegistrar as *const Guid) as u64,
                (&mut reg as *mut *mut c_void) as u64,
                0,
                0,
                0,
                0,
            ) as HRESULT;
            assert_eq!(hr, S_OK);
            assert!(!reg.is_null());
            let key = strings::to_wide_z("APP");
            let val = strings::to_wide_z("TestVal");
            assert_eq!(
                super::com_call_slot(reg, 3, key.as_ptr() as u64, val.as_ptr() as u64, 0, 0, 0, 0, 0) as HRESULT,
                S_OK
            );
            com_call_release(reg);
            com_call_release(cf);
        }
    }

    #[test]
    fn atl_iocs_detach_respects_ole_object_interface() {
        #[repr(C)]
        struct MockOleObj {
            vtbl: *const usize,
            refs: AtomicU32,
            set_client_site_non_null: AtomicU32,
            set_client_site_null: AtomicU32,
            close_calls: AtomicU32,
            last_close_flag: AtomicU32,
        }

        unsafe extern "win64" fn ole_qi(
            this: *mut MockOleObj,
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
            if iid == IID_IUnknown || iid == IID_IOleObject {
                (*this).refs.fetch_add(1, Ordering::Relaxed);
                std::ptr::write_unaligned(ppv, this as *mut c_void);
                S_OK
            } else {
                E_NOINTERFACE
            }
        }
        unsafe extern "win64" fn ole_add_ref(this: *mut MockOleObj) -> u32 {
            (*this).refs.fetch_add(1, Ordering::Relaxed) + 1
        }
        unsafe extern "win64" fn ole_release(this: *mut MockOleObj) -> u32 {
            (*this).refs.fetch_sub(1, Ordering::AcqRel).saturating_sub(1)
        }
        unsafe extern "win64" fn ole_set_client_site(
            this: *mut MockOleObj,
            site: *mut c_void,
        ) -> HRESULT {
            if site.is_null() {
                (*this).set_client_site_null.fetch_add(1, Ordering::Relaxed);
            } else {
                (*this).set_client_site_non_null.fetch_add(1, Ordering::Relaxed);
            }
            S_OK
        }
        unsafe extern "win64" fn ole_stub(_this: *mut MockOleObj) -> HRESULT {
            E_NOTIMPL
        }
        unsafe extern "win64" fn ole_close(this: *mut MockOleObj, save_opt: u32) -> HRESULT {
            (*this).close_calls.fetch_add(1, Ordering::Relaxed);
            (*this).last_close_flag.store(save_opt, Ordering::Relaxed);
            S_OK
        }

        static OLE_VTBL: OnceLock<[usize; 7]> = OnceLock::new();
        let vtbl = register_vtable_once(&OLE_VTBL, || {
            [
                ole_qi as *const () as usize,
                ole_add_ref as *const () as usize,
                ole_release as *const () as usize,
                ole_set_client_site as *const () as usize,
                ole_stub as *const () as usize,
                ole_stub as *const () as usize,
                ole_close as *const () as usize,
            ]
        });

        unsafe {
            let mut mock = MockOleObj {
                vtbl,
                refs: AtomicU32::new(1),
                set_client_site_non_null: AtomicU32::new(0),
                set_client_site_null: AtomicU32::new(0),
                close_calls: AtomicU32::new(0),
                last_close_flag: AtomicU32::new(u32::MAX),
            };
            let mut site: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                AtlAxAttachControl(
                    &mut mock as *mut MockOleObj as *mut c_void,
                    std::ptr::null_mut(),
                    &mut site,
                ),
                S_FALSE
            );
            assert!(!site.is_null());
            assert_eq!(mock.set_client_site_non_null.load(Ordering::Acquire), 1);
            assert_eq!(mock.refs.load(Ordering::Acquire), 2);

            com_call_release(site);
            assert_eq!(mock.close_calls.load(Ordering::Acquire), 1);
            assert_eq!(mock.last_close_flag.load(Ordering::Acquire), OLECLOSE_NOSAVE);
            assert_eq!(mock.set_client_site_null.load(Ordering::Acquire), 1);
            assert_eq!(mock.refs.load(Ordering::Acquire), 1);
        }
    }
}
