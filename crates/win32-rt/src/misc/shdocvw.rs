// Ported from Wine 11.23 dlls/shdocvw/ (LGPL-2.1-or-later)
//! `shdocvw.dll`: Shell Document Object & Control Library.
//!
//! Provides COM registration (`DllGetClassObject`, `DllCanUnloadNow`, `DllGetVersion`,
//! `DllInstall`, `DllRegisterServer`, `DllUnregisterServer`), Shell Instance Objects
//! (`IPropertyBag` backed by the registry and `IClassFactory` wrapper), `CLSID_InternetShortcut`
//! (`IUniformResourceLocatorA/W`), `CLSID_TaskbarList` delegation, offline/session state,
//! URL/path helpers, and legacy shell ordinal exports.

use crate::advapi32::{RegCloseKey, RegOpenKeyExW, RegQueryValueExW};
use crate::com::{
    com_add_ref, com_call_qi, com_call_release, com_call_slot_raw, com_release, guid, qi_helper,
    read_guid, register_vtable_once, write_null_out, ComObj, Guid, IID_IClassFactory, IID_IUnknown,
};
use crate::misc::ole32::{
    CLSIDFromString, CoCreateInstance, CoTaskMemAlloc, StringFromGUID2,
};
use crate::misc::oleaut32::{SysAllocString, SysFreeString, VariantChangeTypeEx};
use crate::misc::shell32;
use crate::strings;
use crate::types::err::*;
use crate::types::*;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

mod restrictions;
mod retail;
mod search94;
mod ie107;
mod dialog290;
mod desktop325;
pub(crate) use desktop325::clear_thread_desktops;
mod automation296;
mod shortcuts53;
mod url94;
mod shell_helpers;
mod url_sub;
mod winlist;
mod webview;
mod folder438;
mod dde438;
mod drag438;
mod splash438;
mod pack439;
mod assoc450;
mod reset450;

// These internal Wine 12.0-rc2 shdocvw.spec keys are ordinal-only.
pub static EXTRA_EXPORTS: &[crate::Export] = &[
    crate::Export { name: "#152", ptr: crate::Ptr(automation296::cshell_ui_helper_create_instance2 as *const ()) },
    crate::Export { name: "#194", ptr: crate::Ptr(automation296::ie_clean_up_automation_object as *const ()) },
    crate::Export { name: "#195", ptr: crate::Ptr(automation296::ie_on_first_browser_creation as *const ()) },
    crate::Export { name: "#196", ptr: crate::Ptr(automation296::iedde_window_destroyed as *const ()) },
    crate::Export { name: "#197", ptr: crate::Ptr(automation296::iedde_new_window as *const ()) },
    crate::Export { name: "#139", ptr: crate::Ptr(ie107::open_pidl_order_stream as *const ()) },
    crate::Export { name: "#162", ptr: crate::Ptr(ie107::cdde_auto_navigate as *const ()) },
    crate::Export { name: "#185", ptr: crate::Ptr(ie107::fire_event_quit as *const ()) },
    crate::Export { name: "#187", ptr: crate::Ptr(ie107::shd_get_page_location as *const ()) },
    crate::Export { name: "#188", ptr: crate::Ptr(dialog290::sh_ie_error_msg_box as *const ()) },
    crate::Export { name: "#192", ptr: crate::Ptr(ie107::sh_get_history_pidl as *const ()) },
    crate::Export { name: "#200", ptr: crate::Ptr(ie107::sh_get_view_stream as *const ()) },
    crate::Export { name: "#203", ptr: crate::Ptr(ie107::nav_to_url_using_ie_a as *const ()) },
    crate::Export { name: "#204", ptr: crate::Ptr(ie107::nav_to_url_using_ie_w as *const ()) },
    crate::Export { name: "#208", ptr: crate::Ptr(ie107::search_for_element_in_head as *const ()) },
    crate::Export { name: "#209", ptr: crate::Ptr(ie107::jit_co_create_instance as *const ()) },
    crate::Export { name: "#211", ptr: crate::Ptr(ie107::clear_auto_suggest_for_forms as *const ()) },
    crate::Export { name: "#212", ptr: crate::Ptr(ie107::get_link_info as *const ()) },
    crate::Export { name: "#143", ptr: crate::Ptr(url94::il_is_web as *const ()) },
    crate::Export { name: "#153", ptr: crate::Ptr(url94::is_url_child as *const ()) },
    crate::Export { name: "#172", ptr: crate::Ptr(url94::iurl_qualify as *const ()) },
    crate::Export { name: "#183", ptr: crate::Ptr(url94::sh_map_nbsp_to_sp as *const ()) },
    crate::Export { name: "#191", ptr: crate::Ptr(search94::sh_is_registered_client as *const ()) },
    crate::Export { name: "#198", ptr: crate::Ptr(url94::is_error_url as *const ()) },
    crate::Export { name: "#210", ptr: crate::Ptr(url94::url_hits_net_w as *const ()) },
    crate::Export { name: "#213", ptr: crate::Ptr(search94::use_custom_internet_search as *const ()) },
    crate::Export { name: "#214", ptr: crate::Ptr(search94::get_search_assistant_url_w as *const ()) },
    crate::Export { name: "#215", ptr: crate::Ptr(search94::get_search_assistant_url_a as *const ()) },
    crate::Export { name: "#216", ptr: crate::Ptr(search94::get_default_internet_search_url_w as *const ()) },
    crate::Export { name: "#217", ptr: crate::Ptr(search94::get_default_internet_search_url_a as *const ()) },
    crate::Export { name: "#175", ptr: crate::Ptr(assoc450::detect_and_fix_associations as *const ()) },
    crate::Export { name: "#223", ptr: crate::Ptr(reset450::reset_web_settings as *const ()) },
    crate::Export { name: "#224", ptr: crate::Ptr(search94::is_reset_web_settings_required as *const ()) },
    crate::Export { name: "#226", ptr: crate::Ptr(url94::ie_is_link_safe as *const ()) },
    crate::Export { name: "#227", ptr: crate::Ptr(search94::sh_use_classic_toolbar_glyphs as *const ()) },
    crate::Export { name: "#103", ptr: crate::Ptr(shortcuts53::create_shortcut_in_dir_w as *const ()) },
    crate::Export { name: "#105", ptr: crate::Ptr(shortcuts53::create_shortcut_in_dir_ex as *const ()) },
    crate::Export { name: "#141", ptr: crate::Ptr(shortcuts53::ie_invalidate_image_list as *const ()) },
    crate::Export { name: "#142", ptr: crate::Ptr(shortcuts53::ie_map_pidl_to_system_image_list_index as *const ()) },
    crate::Export { name: "#228", ptr: crate::Ptr(retail::safe_open_prompt_for_shell_exec as *const ()) },
    crate::Export { name: "#229", ptr: crate::Ptr(pack439::safe_open_prompt_for_packager as *const ()) },
    crate::Export { name: "#111", ptr: crate::Ptr(winlist::terminate as *const ()) },
    crate::Export { name: "#115", ptr: crate::Ptr(folder438::CreateFromDesktop as *const ()) },
    crate::Export { name: "#116", ptr: crate::Ptr(dde438::DDECreatePostNotify as *const ()) },
    crate::Export { name: "#117", ptr: crate::Ptr(dde438::DDEHandleViewFolderNotify as *const ()) },
    crate::Export { name: "#131", ptr: crate::Ptr(splash438::SHCreateSplashScreen as *const ()) },
    crate::Export { name: "#140", ptr: crate::Ptr(drag438::DragDrop as *const ()) },
    crate::Export { name: "#119", ptr: crate::Ptr(desktop325::sh_create_desktop as *const ()) },
    crate::Export { name: "#120", ptr: crate::Ptr(desktop325::sh_desktop_message_loop as *const ()) },
    crate::Export { name: "#138", ptr: crate::Ptr(url_sub::url_sub_load_string as *const ()) },
    crate::Export { name: "#145", ptr: crate::Ptr(shell_helpers::ie_get_attributes_of as *const ()) },
    crate::Export { name: "#146", ptr: crate::Ptr(shell_helpers::ie_bind_to_object as *const ()) },
    crate::Export { name: "#147", ptr: crate::Ptr(shell_helpers::ie_get_name_and_flags as *const ()) },
    crate::Export { name: "#148", ptr: crate::Ptr(shell_helpers::ie_get_display_name as *const ()) },
    crate::Export { name: "#149", ptr: crate::Ptr(shell_helpers::ie_bind_to_object_ex as *const ()) },
    crate::Export { name: "#150", ptr: crate::Ptr(url_sub::get_std_location as *const ()) },
    crate::Export { name: "#151", ptr: crate::Ptr(url_sub::url_sub_reg_query_a as *const ()) },
    crate::Export { name: "#160", ptr: crate::Ptr(restrictions::sh_is_restricted2_w as *const ()) },
    crate::Export { name: "#165", ptr: crate::Ptr(url_sub::url_substitution as *const ()) },
    crate::Export { name: "#167", ptr: crate::Ptr(retail::is_ie_default_browser as *const ()) },
    crate::Export { name: "#171", ptr: crate::Ptr(shell_helpers::delete_pidl_dpa as *const ()) },
    crate::Export { name: "#173", ptr: crate::Ptr(restrictions::sh_is_restricted as *const ()) },
    crate::Export { name: "#176", ptr: crate::Ptr(webview::ensure_settings as *const ()) },
    crate::Export { name: "#177", ptr: crate::Ptr(winlist::notify_location as *const ()) },
    crate::Export { name: "#178", ptr: crate::Ptr(winlist::find_folder as *const ()) },
    crate::Export { name: "#179", ptr: crate::Ptr(winlist::get_shell_windows as *const ()) },
    crate::Export { name: "#180", ptr: crate::Ptr(winlist::register_pending as *const ()) },
    crate::Export { name: "#181", ptr: crate::Ptr(winlist::revoke as *const ()) },
    crate::Export { name: "#189", ptr: crate::Ptr(shell_helpers::ie_get_display_name as *const ()) },
    crate::Export {
        name: "#190",
        ptr: crate::Ptr(crate::misc::shlwapi::SHRunIndirectRegClientCommand as *const ()),
    },
    crate::Export { name: "#219", ptr: crate::Ptr(winlist::equal as *const ()) },
    crate::Export { name: "#221", ptr: crate::Ptr(shell_helpers::ie_create_from_path_cp_with_bc_a as *const ()) },
    crate::Export { name: "#222", ptr: crate::Ptr(shell_helpers::ie_create_from_path_cp_with_bc_w as *const ()) },
];

pub static ORDINALS: &[(u16, &str)] = &[
    (101, "IEWinMain"),
    (103, "#103"),
    (104, "WhichPlatform"),
    (105, "#105"),
    (106, "HlinkFindFrame"),
    (107, "SetShellOfflineState"),
    (108, "AddUrlToFavorites"),
    (110, "WinList_Init"),
    (111, "#111"),
    (115, "#115"),
    (116, "#116"),
    (117, "#117"),
    (118, "ShellDDEInit"),
    (119, "#119"),
    (120, "#120"),
    (121, "StopWatchModeFORWARD"),
    (122, "StopWatchFlushFORWARD"),
    (123, "StopWatchAFORWARD"),
    (124, "StopWatchWFORWARD"),
    (125, "RunInstallUninstallStubs"),
    (130, "RunInstallUninstallStubs2"),
    (131, "#131"),
    (135, "IsFileUrl"),
    (136, "IsFileUrlW"),
    (137, "PathIsFilePath"),
    (138, "#138"),
    (139, "#139"),
    (140, "#140"),
    (141, "#141"),
    (142, "#142"),
    (143, "#143"),
    (145, "#145"),
    (146, "#146"),
    (147, "#147"),
    (148, "#148"),
    (149, "#149"),
    (150, "#150"),
    (151, "#151"),
    (152, "#152"),
    (153, "#153"),
    (158, "SHRestricted2A"),
    (159, "SHRestricted2W"),
    (160, "#160"),
    (162, "#162"),
    (163, "SHAddSubscribeFavorite"),
    (164, "ResetProfileSharing"),
    (165, "#165"),
    (167, "#167"),
    (169, "ParseURLFromOutsideSourceA"),
    (170, "ParseURLFromOutsideSourceW"),
    (171, "#171"),
    (172, "#172"),
    (173, "#173"),
    (175, "#175"),
    (176, "#176"),
    (174, "SHIsGlobalOffline"),
    (177, "#177"),
    (178, "#178"),
    (179, "#179"),
    (180, "#180"),
    (181, "#181"),
    (183, "#183"),
    (185, "#185"),
    (187, "#187"),
    (188, "#188"),
    (189, "#189"),
    (190, "#190"),
    (191, "#191"),
    (192, "#192"),
    (194, "#194"),
    (195, "#195"),
    (196, "#196"),
    (197, "#197"),
    (198, "#198"),
    (200, "#200"),
    (203, "#203"),
    (204, "#204"),
    (208, "#208"),
    (209, "#209"),
    (210, "#210"),
    (211, "#211"),
    (212, "#212"),
    (213, "#213"),
    (214, "#214"),
    (215, "#215"),
    (216, "#216"),
    (217, "#217"),
    (218, "IEParseDisplayNameWithBCW"),
    (219, "#219"),
    (221, "#221"),
    (222, "#222"),
    (223, "#223"),
    (224, "#224"),
    (225, "PrepareURLForDisplayUTF8W"),
    (226, "#226"),
    (227, "#227"),
    (228, "#228"),
    (229, "#229"),
];

// ---------------------------------------------------------------------------
// Constants, IIDs, CLSIDs
// ---------------------------------------------------------------------------

const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110u32 as HRESULT;
const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as HRESULT;
const URL_E_INVALID_SYNTAX: HRESULT = 0x8004_1001u32 as HRESULT;
const E_FLAGS: HRESULT = 0x8004_1000u32 as HRESULT;

const HKEY_CLASSES_ROOT: HANDLE = 0x8000_0000usize as HANDLE;
const KEY_READ: u32 = 0x0002_0019;
const CLSCTX_INPROC_SERVER: u32 = 0x1;
const LOCALE_SYSTEM_DEFAULT: u32 = 0x0800;

const VT_EMPTY: u16 = 0;
const VT_BSTR: u16 = 8;

const PLATFORM_INTEGRATED: u32 = 2;

const IURL_SETURL_FL_GUESS_PROTOCOL: u32 = 1;
const IURL_SETURL_FL_USE_DEFAULT_PROTOCOL: u32 = 2;

pub const CLSID_WebBrowser: Guid = guid("8856f961-340a-11d0-a96b-00c04fd705a2");
pub const CLSID_WebBrowser_V1: Guid = guid("eab22ac3-30c1-11cf-a7eb-0000c05bae0b");
pub const CLSID_InternetShortcut: Guid = guid("fbf23b40-e3f0-101b-8488-00aa003e56f8");
pub const CLSID_CUrlHistory: Guid = guid("3c374a40-bae4-11cf-bf7d-00aa006946ee");
pub const CLSID_TaskbarList: Guid = guid("56fdf344-fd6d-11d0-958a-006097c9a090");

const IID_IPropertyBag: Guid = guid("55272a00-42cb-11ce-8135-00aa004bb851");
const IID_IPersistPropertyBag: Guid = guid("37d84f60-42cb-11ce-8135-00aa004bb851");
const IID_IUniformResourceLocatorA: Guid = guid("fbf23b80-e3f0-101b-8488-00aa003e56f8");
const IID_IUniformResourceLocatorW: Guid = guid("cabb0da0-da57-11cf-9974-0020afd79762");

static MODULE_REFS: AtomicU32 = AtomicU32::new(0);
static SHELL_OFFLINE: AtomicBool = AtomicBool::new(false);
static NET_SESSION_COUNT: AtomicU32 = AtomicU32::new(0);

fn lock_module() {
    MODULE_REFS.fetch_add(1, Ordering::AcqRel);
}

fn unlock_module() {
    let _ = MODULE_REFS.fetch_update(Ordering::AcqRel, Ordering::Acquire, |v| {
        Some(v.saturating_sub(1))
    });
}

#[repr(C)]
#[derive(Clone, Copy)]
struct DLLVERSIONINFO {
    cb_size: u32,
    dw_major_version: u32,
    dw_minor_version: u32,
    dw_build_number: u32,
    dw_platform_id: u32,
}

const _: () = assert!(std::mem::size_of::<DLLVERSIONINFO>() == 20);

// ---------------------------------------------------------------------------
// RegistryPropertyBag (IPropertyBag over an open registry HKEY)
// ---------------------------------------------------------------------------

struct RegistryPropertyBagInner {
    hkey: usize,
}

impl Drop for RegistryPropertyBagInner {
    fn drop(&mut self) {
        if self.hkey != 0 {
            unsafe {
                RegCloseKey(self.hkey as HANDLE);
            }
        }
        unlock_module();
    }
}

type RegistryPropertyBagObj = ComObj<RegistryPropertyBagInner>;

static REG_PB_VTBL: OnceLock<[usize; 5]> = OnceLock::new();

unsafe extern "win64" fn reg_pb_qi(
    this: *mut RegistryPropertyBagObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IPropertyBag])
}

unsafe extern "win64" fn reg_pb_read(
    this: *mut RegistryPropertyBagObj,
    pwsz_prop_name: LPCWSTR,
    p_var: *mut u8,
    _p_error_log: *mut c_void,
) -> HRESULT {
    if this.is_null() || p_var.is_null() {
        return E_INVALIDARG;
    }
    let hkey = (*this).inner.hkey as HANDLE;
    let mut dw_type: u32 = 0;
    let mut cb_data: u32 = 0;
    let res = RegQueryValueExW(
        hkey,
        pwsz_prop_name,
        std::ptr::null_mut(),
        &mut dw_type,
        std::ptr::null_mut(),
        &mut cb_data,
    );
    if res != ERROR_SUCCESS || cb_data == 0 {
        return E_INVALIDARG;
    }
    let mut buf = vec![0u8; cb_data as usize + 2];
    let mut read_len = cb_data;
    let res = RegQueryValueExW(
        hkey,
        pwsz_prop_name,
        std::ptr::null_mut(),
        &mut dw_type,
        buf.as_mut_ptr(),
        &mut read_len,
    );
    if res != ERROR_SUCCESS {
        return E_INVALIDARG;
    }
    let vt_dst = std::ptr::read_unaligned(p_var as *const u16);
    let unit_count = (read_len as usize) / 2;
    let mut wide = Vec::with_capacity(unit_count + 1);
    for i in 0..unit_count {
        let u = u16::from_le_bytes([buf[i * 2], buf[i * 2 + 1]]);
        if u == 0 {
            break;
        }
        wide.push(u);
    }
    wide.push(0);
    let bstr = SysAllocString(wide.as_ptr());
    if bstr.is_null() {
        return E_OUTOFMEMORY;
    }
    std::ptr::write_unaligned(p_var as *mut u16, VT_BSTR);
    std::ptr::write_unaligned(p_var.add(8) as *mut usize, bstr as usize);

    if vt_dst != VT_BSTR && vt_dst != VT_EMPTY {
        let hr = VariantChangeTypeEx(p_var, p_var, LOCALE_SYSTEM_DEFAULT, 0, vt_dst);
        if hr < 0 {
            SysFreeString(bstr);
            std::ptr::write_unaligned(p_var as *mut u16, VT_EMPTY);
            std::ptr::write_unaligned(p_var.add(8) as *mut usize, 0usize);
        }
        hr
    } else {
        S_OK
    }
}

unsafe extern "win64" fn reg_pb_write(
    _this: *mut RegistryPropertyBagObj,
    _pwsz_prop_name: LPCWSTR,
    _p_var: *mut u8,
) -> HRESULT {
    E_NOTIMPL
}

fn reg_pb_vtbl() -> *const usize {
    register_vtable_once(&REG_PB_VTBL, || {
        [
            reg_pb_qi as *const () as usize,
            com_add_ref::<RegistryPropertyBagInner> as *const () as usize,
            com_release::<RegistryPropertyBagInner> as *const () as usize,
            reg_pb_read as *const () as usize,
            reg_pb_write as *const () as usize,
        ]
    })
}

unsafe fn create_registry_property_bag(hkey: HANDLE) -> *mut c_void {
    lock_module();
    ComObj::new(reg_pb_vtbl(), RegistryPropertyBagInner { hkey: hkey as usize }) as *mut c_void
}

// ---------------------------------------------------------------------------
// InstanceObjectFactory (IClassFactory for Shell Instance Objects)
// ---------------------------------------------------------------------------

struct InstanceFactoryInner {
    clsid_instance: Guid,
    prop_bag: usize,
}

impl Drop for InstanceFactoryInner {
    fn drop(&mut self) {
        if self.prop_bag != 0 {
            unsafe {
                com_call_release(self.prop_bag as *mut c_void);
            }
        }
        unlock_module();
    }
}

type InstanceFactoryObj = ComObj<InstanceFactoryInner>;

static INSTANCE_CF_VTBL: OnceLock<[usize; 5]> = OnceLock::new();

unsafe extern "win64" fn inst_cf_qi(
    this: *mut InstanceFactoryObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IClassFactory])
}

unsafe extern "win64" fn inst_cf_create_instance(
    this: *mut InstanceFactoryObj,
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
    if this.is_null() || riid.is_null() {
        return E_INVALIDARG;
    }
    let clsid_bytes = (*this).inner.clsid_instance.to_bytes();
    let iid_ppb_bytes = IID_IPersistPropertyBag.to_bytes();
    let mut ppb: *mut c_void = std::ptr::null_mut();
    let hr = CoCreateInstance(
        clsid_bytes.as_ptr(),
        std::ptr::null_mut(),
        CLSCTX_INPROC_SERVER,
        iid_ppb_bytes.as_ptr(),
        &mut ppb,
    );
    if hr < 0 || ppb.is_null() {
        return if hr < 0 { hr } else { E_FAIL };
    }
    let prop_bag = (*this).inner.prop_bag as u64;
    let load_hr = com_call_slot_raw(ppb, 5, &[prop_bag, 0]).unwrap_or(E_FAIL as u64) as HRESULT;
    if load_hr < 0 {
        com_call_release(ppb);
        return load_hr;
    }
    let qi_hr = com_call_qi(ppb, riid, ppv);
    com_call_release(ppb);
    qi_hr
}

unsafe extern "win64" fn inst_cf_lock_server(
    _this: *mut InstanceFactoryObj,
    f_lock: BOOL,
) -> HRESULT {
    if f_lock != FALSE {
        lock_module();
    } else {
        unlock_module();
    }
    S_OK
}

fn instance_cf_vtbl() -> *const usize {
    register_vtable_once(&INSTANCE_CF_VTBL, || {
        [
            inst_cf_qi as *const () as usize,
            com_add_ref::<InstanceFactoryInner> as *const () as usize,
            com_release::<InstanceFactoryInner> as *const () as usize,
            inst_cf_create_instance as *const () as usize,
            inst_cf_lock_server as *const () as usize,
        ]
    })
}

unsafe fn get_shell_instance_object_class_object(
    rclsid: *const Guid,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let Some(clsid) = read_guid(rclsid) else {
        return CLASS_E_CLASSNOTAVAILABLE;
    };
    let mut guid_buf = [0u16; 40];
    let clsid_bytes = clsid.to_bytes();
    if StringFromGUID2(clsid_bytes.as_ptr(), guid_buf.as_mut_ptr(), 39) == 0 {
        return CLASS_E_CLASSNOTAVAILABLE;
    }
    let guid_str = strings::read_wide_z(guid_buf.as_ptr(), 40);
    let subkey = strings::to_wide_z(&format!("CLSID\\{guid_str}\\Instance"));
    let mut h_instance: HANDLE = std::ptr::null_mut();
    if RegOpenKeyExW(HKEY_CLASSES_ROOT, subkey.as_ptr(), 0, KEY_READ, &mut h_instance)
        != ERROR_SUCCESS
    {
        return CLASS_E_CLASSNOTAVAILABLE;
    }
    let val_name = strings::to_wide_z("CLSID");
    let mut dw_type: u32 = 0;
    let mut clsid_wide = [0u16; 40];
    let mut cb_bytes: u32 = (clsid_wide.len() * 2) as u32;
    let qres = RegQueryValueExW(
        h_instance,
        val_name.as_ptr(),
        std::ptr::null_mut(),
        &mut dw_type,
        clsid_wide.as_mut_ptr() as *mut u8,
        &mut cb_bytes,
    );
    let mut target_clsid_bytes = [0u8; 16];
    if qres != ERROR_SUCCESS
        || CLSIDFromString(clsid_wide.as_ptr(), target_clsid_bytes.as_mut_ptr()) < 0
    {
        RegCloseKey(h_instance);
        return CLASS_E_CLASSNOTAVAILABLE;
    }
    let bag_sub = strings::to_wide_z("InitPropertyBag");
    let mut h_bag: HANDLE = std::ptr::null_mut();
    let bag_res = RegOpenKeyExW(h_instance, bag_sub.as_ptr(), 0, KEY_READ, &mut h_bag);
    RegCloseKey(h_instance);
    if bag_res != ERROR_SUCCESS {
        return CLASS_E_CLASSNOTAVAILABLE;
    }

    let prop_bag = create_registry_property_bag(h_bag);
    lock_module();
    let factory = ComObj::new(
        instance_cf_vtbl(),
        InstanceFactoryInner {
            clsid_instance: Guid::from_bytes(target_clsid_bytes),
            prop_bag: prop_bag as usize,
        },
    );
    let hr = com_call_qi(factory as *mut c_void, riid, ppv);
    com_call_release(factory as *mut c_void);
    hr
}

// ---------------------------------------------------------------------------
// InternetShortcut COM object (IUniformResourceLocatorA / IUniformResourceLocatorW)
// ---------------------------------------------------------------------------

#[repr(C)]
struct InternetShortcutObj {
    vtbl_a: *const usize,
    vtbl_w: *const usize,
    refs: AtomicU32,
    url: Mutex<String>,
}

static SHORTCUT_VTBL_A: OnceLock<[usize; 6]> = OnceLock::new();
static SHORTCUT_VTBL_W: OnceLock<[usize; 6]> = OnceLock::new();
static SHORTCUT_CF_VTBL: OnceLock<[usize; 5]> = OnceLock::new();

impl InternetShortcutObj {
    unsafe fn from_w(iface: *mut c_void) -> *mut Self {
        let off = std::mem::offset_of!(Self, vtbl_w);
        (iface as *mut u8).sub(off) as *mut Self
    }

    unsafe fn iface_w(this: *mut Self) -> *mut c_void {
        let off = std::mem::offset_of!(Self, vtbl_w);
        (this as *mut u8).add(off) as *mut c_void
    }

    unsafe fn qi_impl(this: *mut Self, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
        if ppv.is_null() {
            return E_POINTER;
        }
        write_null_out(ppv);
        if this.is_null() {
            return E_INVALIDARG;
        }
        let Some(iid) = read_guid(riid) else {
            return E_POINTER;
        };
        if iid == IID_IUnknown || iid == IID_IUniformResourceLocatorW {
            (*this).refs.fetch_add(1, Ordering::AcqRel);
            std::ptr::write_unaligned(ppv, Self::iface_w(this));
            S_OK
        } else if iid == IID_IUniformResourceLocatorA {
            (*this).refs.fetch_add(1, Ordering::AcqRel);
            std::ptr::write_unaligned(ppv, this as *mut c_void);
            S_OK
        } else {
            E_NOINTERFACE
        }
    }

    unsafe fn add_ref_impl(this: *mut Self) -> u32 {
        if this.is_null() {
            return 0;
        }
        (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
    }

    unsafe fn release_impl(this: *mut Self) -> u32 {
        if this.is_null() {
            return 0;
        }
        let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
        if prev <= 1 {
            drop(Box::from_raw(this));
            unlock_module();
            0
        } else {
            prev - 1
        }
    }
}

fn qualify_url_str(input: &str, flags: u32) -> Result<String, HRESULT> {
    let valid_mask = IURL_SETURL_FL_GUESS_PROTOCOL | IURL_SETURL_FL_USE_DEFAULT_PROTOCOL;
    if (flags & !valid_mask) != 0 {
        return Err(E_FLAGS);
    }
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Ok(String::new());
    }
    if trimmed.contains("://")
        || trimmed.starts_with("mailto:")
        || trimmed.starts_with("file:")
        || trimmed.starts_with("javascript:")
        || trimmed.starts_with("about:")
    {
        return Ok(trimmed.to_string());
    }
    if (flags & IURL_SETURL_FL_GUESS_PROTOCOL) != 0 {
        let lower = trimmed.to_ascii_lowercase();
        if lower.starts_with("ftp.") {
            return Ok(format!("ftp://{trimmed}"));
        }
        if trimmed.contains('@') && !trimmed.contains('/') {
            return Ok(format!("mailto:{trimmed}"));
        }
        return Ok(format!("http://{trimmed}"));
    }
    if (flags & IURL_SETURL_FL_USE_DEFAULT_PROTOCOL) != 0 {
        return Ok(format!("http://{trimmed}"));
    }
    if !trimmed.contains(':') {
        return Err(URL_E_INVALID_SYNTAX);
    }
    Ok(trimmed.to_string())
}

unsafe extern "win64" fn sc_a_qi(
    this: *mut InternetShortcutObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    InternetShortcutObj::qi_impl(this, riid, ppv)
}
unsafe extern "win64" fn sc_a_add_ref(this: *mut InternetShortcutObj) -> u32 {
    InternetShortcutObj::add_ref_impl(this)
}
unsafe extern "win64" fn sc_a_release(this: *mut InternetShortcutObj) -> u32 {
    InternetShortcutObj::release_impl(this)
}
unsafe extern "win64" fn sc_a_set_url(
    this: *mut InternetShortcutObj,
    pcsz_url: LPCSTR,
    flags: u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let s = strings::from_ansi_opt(pcsz_url).unwrap_or_default();
    match qualify_url_str(&s, flags) {
        Ok(u) => {
            *(*this).url.lock().unwrap_or_else(|e| e.into_inner()) = u;
            S_OK
        }
        Err(hr) => hr,
    }
}
unsafe extern "win64" fn sc_a_get_url(
    this: *mut InternetShortcutObj,
    ppsz_url: *mut LPSTR,
) -> HRESULT {
    if ppsz_url.is_null() {
        return E_POINTER;
    }
    write_null_out(ppsz_url);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let s = (*this).url.lock().unwrap_or_else(|e| e.into_inner()).clone();
    if s.is_empty() {
        return S_FALSE;
    }
    let bytes = s.as_bytes();
    let mem = CoTaskMemAlloc(bytes.len() + 1) as *mut u8;
    if mem.is_null() {
        return E_OUTOFMEMORY;
    }
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), mem, bytes.len());
    std::ptr::write_unaligned(mem.add(bytes.len()), 0u8);
    std::ptr::write_unaligned(ppsz_url, mem);
    S_OK
}
unsafe extern "win64" fn sc_a_invoke_command(
    _this: *mut InternetShortcutObj,
    _info: *mut c_void,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn sc_w_qi(
    iface: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    InternetShortcutObj::qi_impl(InternetShortcutObj::from_w(iface), riid, ppv)
}
unsafe extern "win64" fn sc_w_add_ref(iface: *mut c_void) -> u32 {
    InternetShortcutObj::add_ref_impl(InternetShortcutObj::from_w(iface))
}
unsafe extern "win64" fn sc_w_release(iface: *mut c_void) -> u32 {
    InternetShortcutObj::release_impl(InternetShortcutObj::from_w(iface))
}
unsafe extern "win64" fn sc_w_set_url(
    iface: *mut c_void,
    pcsz_url: LPCWSTR,
    flags: u32,
) -> HRESULT {
    let this = InternetShortcutObj::from_w(iface);
    let s = strings::from_wide_opt(pcsz_url).unwrap_or_default();
    match qualify_url_str(&s, flags) {
        Ok(u) => {
            *(*this).url.lock().unwrap_or_else(|e| e.into_inner()) = u;
            S_OK
        }
        Err(hr) => hr,
    }
}
unsafe extern "win64" fn sc_w_get_url(iface: *mut c_void, ppsz_url: *mut LPWSTR) -> HRESULT {
    if ppsz_url.is_null() {
        return E_POINTER;
    }
    write_null_out(ppsz_url);
    let this = InternetShortcutObj::from_w(iface);
    let s = (*this).url.lock().unwrap_or_else(|e| e.into_inner()).clone();
    if s.is_empty() {
        return S_FALSE;
    }
    let wide = strings::to_wide_z(&s);
    let byte_len = wide.len() * 2;
    let mem = CoTaskMemAlloc(byte_len) as *mut u8;
    if mem.is_null() {
        return E_OUTOFMEMORY;
    }
    std::ptr::copy_nonoverlapping(wide.as_ptr() as *const u8, mem, byte_len);
    std::ptr::write_unaligned(ppsz_url, mem as *mut u16);
    S_OK
}
unsafe extern "win64" fn sc_w_invoke_command(
    _iface: *mut c_void,
    _info: *mut c_void,
) -> HRESULT {
    E_NOTIMPL
}

fn shortcut_vtbl_a() -> *const usize {
    register_vtable_once(&SHORTCUT_VTBL_A, || {
        [
            sc_a_qi as *const () as usize,
            sc_a_add_ref as *const () as usize,
            sc_a_release as *const () as usize,
            sc_a_set_url as *const () as usize,
            sc_a_get_url as *const () as usize,
            sc_a_invoke_command as *const () as usize,
        ]
    })
}

fn shortcut_vtbl_w() -> *const usize {
    register_vtable_once(&SHORTCUT_VTBL_W, || {
        [
            sc_w_qi as *const () as usize,
            sc_w_add_ref as *const () as usize,
            sc_w_release as *const () as usize,
            sc_w_set_url as *const () as usize,
            sc_w_get_url as *const () as usize,
            sc_w_invoke_command as *const () as usize,
        ]
    })
}

type ShortcutFactoryObj = ComObj<()>;

unsafe extern "win64" fn sc_cf_qi(
    this: *mut ShortcutFactoryObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IClassFactory])
}

unsafe extern "win64" fn sc_cf_create(
    _this: *mut ShortcutFactoryObj,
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
    lock_module();
    let obj = Box::into_raw(Box::new(InternetShortcutObj {
        vtbl_a: shortcut_vtbl_a(),
        vtbl_w: shortcut_vtbl_w(),
        refs: AtomicU32::new(1),
        url: Mutex::new(String::new()),
    }));
    let hr = InternetShortcutObj::qi_impl(obj, riid, ppv);
    InternetShortcutObj::release_impl(obj);
    hr
}

unsafe extern "win64" fn sc_cf_lock(_this: *mut ShortcutFactoryObj, f_lock: BOOL) -> HRESULT {
    if f_lock != FALSE {
        lock_module();
    } else {
        unlock_module();
    }
    S_OK
}

fn shortcut_cf_vtbl() -> *const usize {
    register_vtable_once(&SHORTCUT_CF_VTBL, || {
        [
            sc_cf_qi as *const () as usize,
            com_add_ref::<()> as *const () as usize,
            com_release::<()> as *const () as usize,
            sc_cf_create as *const () as usize,
            sc_cf_lock as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// Win64 DLL Exports
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    if MODULE_REFS.load(Ordering::Acquire) == 0 {
        S_OK
    } else {
        S_FALSE
    }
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
    if riid.is_null() {
        return E_INVALIDARG;
    }
    if clsid == CLSID_TaskbarList {
        return crate::misc::explorerframe::DllGetClassObject(rclsid, riid, ppv);
    }
    if clsid == CLSID_InternetShortcut {
        let cf = ComObj::new(shortcut_cf_vtbl(), ());
        let hr = com_call_qi(cf as *mut c_void, riid, ppv);
        com_call_release(cf as *mut c_void);
        return hr;
    }
    if clsid == CLSID_WebBrowser || clsid == CLSID_WebBrowser_V1 || clsid == CLSID_CUrlHistory {
        return CLASS_E_CLASSNOTAVAILABLE;
    }
    get_shell_instance_object_class_object(rclsid, riid, ppv)
}

pub unsafe extern "win64" fn DllGetVersion(pdvi: *mut u8) -> HRESULT {
    if pdvi.is_null() {
        return E_INVALIDARG;
    }
    let cb = std::ptr::read_unaligned(pdvi as *const u32);
    if cb < std::mem::size_of::<DLLVERSIONINFO>() as u32 {
        return E_INVALIDARG;
    }
    let info = DLLVERSIONINFO {
        cb_size: cb,
        dw_major_version: 6,
        dw_minor_version: 0,
        dw_build_number: 2900,
        dw_platform_id: 2,
    };
    std::ptr::write_unaligned(pdvi as *mut DLLVERSIONINFO, info);
    S_OK
}

pub unsafe extern "win64" fn DllInstall(_b_install: BOOL, _cmdline: LPCWSTR) -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn DllRegisterServer() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn DllUnregisterServer() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn DllRegisterWindowClasses(info: *const c_void) -> BOOL {
    retail::dll_register_window_classes(info)
}

pub unsafe extern "win64" fn IEWinMain(_cmdline: LPSTR, _show: i32) -> u32 {
    ERROR_CALL_NOT_IMPLEMENTED
}

pub unsafe extern "win64" fn WhichPlatform() -> u32 {
    PLATFORM_INTEGRATED
}

pub unsafe extern "win64" fn WinList_Init() -> u32 {
    winlist::initialize()
}

pub unsafe extern "win64" fn ShellDDEInit(_start: BOOL) -> BOOL {
    FALSE
}

pub unsafe extern "win64" fn StopWatchModeFORWARD() {}

pub unsafe extern "win64" fn StopWatchFlushFORWARD() {}

pub unsafe extern "win64" fn StopWatchAFORWARD(
    _dw_class: u32,
    _lpsz_str: LPCSTR,
    _dw_unknown: u32,
    _dw_mode: u32,
    _dw_timestamp: u32,
) -> u32 {
    ERROR_CALL_NOT_IMPLEMENTED
}

pub unsafe extern "win64" fn StopWatchWFORWARD(
    _dw_class: u32,
    _lpsz_str: LPCWSTR,
    _dw_unknown: u32,
    _dw_mode: u32,
    _dw_timestamp: u32,
) -> u32 {
    ERROR_CALL_NOT_IMPLEMENTED
}

pub unsafe extern "win64" fn RunInstallUninstallStubs() -> u32 {
    0x0DEA_DBEE
}

pub unsafe extern "win64" fn RunInstallUninstallStubs2(_arg: i32) -> u32 {
    0x0DEA_DBEE
}

pub unsafe extern "win64" fn SetQueryNetSessionCount(op: u32) -> u32 {
    match op {
        0 => NET_SESSION_COUNT.load(Ordering::Acquire),
        1 | 3 => NET_SESSION_COUNT.fetch_add(1, Ordering::AcqRel) + 1,
        2 => {
            let prev = NET_SESSION_COUNT
                .fetch_update(Ordering::AcqRel, Ordering::Acquire, |v| {
                    Some(v.saturating_sub(1))
                })
                .unwrap_or(0);
            prev.saturating_sub(1)
        }
        _ => NET_SESSION_COUNT.load(Ordering::Acquire),
    }
}

pub unsafe extern "win64" fn SetShellOfflineState(offline: BOOL) -> BOOL {
    SHELL_OFFLINE.store(offline != FALSE, Ordering::Release);
    TRUE
}

pub unsafe extern "win64" fn SHIsGlobalOffline() -> BOOL {
    if SHELL_OFFLINE.load(Ordering::Acquire) {
        TRUE
    } else {
        FALSE
    }
}

pub unsafe extern "win64" fn SHRestricted2W(
    restriction: u32,
    url: LPCWSTR,
    reserved: u32,
) -> u32 {
    restrictions::sh_restricted2_w(restriction, url, reserved)
}

pub unsafe extern "win64" fn SHRestricted2A(
    restriction: u32,
    url: LPCSTR,
    reserved: u32,
) -> u32 {
    let wide = strings::from_ansi_opt(url).map(|s| strings::to_wide_z(&s));
    SHRestricted2W(
        restriction,
        wide.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()),
        reserved,
    )
}

pub unsafe extern "win64" fn ImportPrivacySettings(
    _filename: LPCWSTR,
    p_global_prefs: *mut BOOL,
    p_per_site_prefs: *mut BOOL,
) -> BOOL {
    if !p_global_prefs.is_null() {
        std::ptr::write_unaligned(p_global_prefs, FALSE);
    }
    if !p_per_site_prefs.is_null() {
        std::ptr::write_unaligned(p_per_site_prefs, FALSE);
    }
    TRUE
}

pub unsafe extern "win64" fn ResetProfileSharing(_hwnd: HWND) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn InstallReg_RunDLL(
    _hwnd: HWND,
    _handle: HINSTANCE,
    _cmdline: LPCSTR,
    _show: i32,
) {
}

pub unsafe extern "win64" fn OpenURL(
    _hwnd: HWND,
    _inst: HINSTANCE,
    _cmdline: LPCSTR,
    _show: i32,
) {
}

pub unsafe extern "win64" fn DoFileDownload(_filename: LPWSTR) -> BOOL {
    FALSE
}

pub unsafe extern "win64" fn DoFileDownloadEx(_filename: LPWSTR, _save_as: BOOL) -> BOOL {
    FALSE
}

pub unsafe extern "win64" fn DoOrganizeFavDlgW(_hwnd: HWND, _init_dir: LPCWSTR) -> BOOL {
    FALSE
}

pub unsafe extern "win64" fn DoOrganizeFavDlg(hwnd: HWND, init_dir: LPCSTR) -> BOOL {
    let wide = strings::from_ansi_opt(init_dir).map(|s| strings::to_wide_z(&s));
    DoOrganizeFavDlgW(
        hwnd,
        wide.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()),
    )
}

pub unsafe extern "win64" fn DoAddToFavDlg(
    _hwnd: HWND,
    _sz_path: LPSTR,
    _cch_path: u32,
    _sz_title: LPSTR,
    _cch_title: u32,
    _pidl: *mut c_void,
) -> BOOL {
    FALSE
}

pub unsafe extern "win64" fn DoAddToFavDlgW(
    _hwnd: HWND,
    _sz_path: LPWSTR,
    _cch_path: u32,
    _sz_title: LPWSTR,
    _cch_title: u32,
    _pidl: *mut c_void,
) -> BOOL {
    FALSE
}

pub unsafe extern "win64" fn DoPrivacyDlg(
    _hwnd: HWND,
    _url: LPCWSTR,
    _p_enum: *mut c_void,
    _report_all: BOOL,
) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn AddUrlToFavorites(
    _hwnd: HWND,
    _url: LPCWSTR,
    _title: LPCWSTR,
    _display_ui: BOOL,
) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn SHAddSubscribeFavorite(
    _hwnd: HWND,
    _url: LPCWSTR,
    _title: LPCWSTR,
    _flags: u32,
    _sub_type: u32,
    _info: *mut c_void,
) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn HlinkFindFrame(_name: LPCWSTR, pp_unk: *mut *mut c_void) -> HRESULT {
    write_null_out(pp_unk);
    E_NOTIMPL
}

pub unsafe extern "win64" fn HlinkFrameNavigate(
    _flags: u32,
    _pbc: *mut c_void,
    _pbsc: *mut c_void,
    _phl: *mut c_void,
    _phl_bc: *mut c_void,
) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn HlinkFrameNavigateNHL(
    _flags: u32,
    _pbc: *mut c_void,
    _pbsc: *mut c_void,
    _target: LPCWSTR,
    _location: LPCWSTR,
) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn IEAboutBox(_hwnd: HWND) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn IEWriteErrorLog(_url: LPCWSTR, _msg: LPCWSTR) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn SHGetIDispatchForFolder(
    _pidl: *const c_void,
    pp_disp: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_disp);
    E_NOTIMPL
}

pub unsafe extern "win64" fn SoftwareUpdateMessageBox(
    _hwnd: HWND,
    _dist_unit: LPCWSTR,
    _flags: u32,
    _info: *mut c_void,
) -> u32 {
    ERROR_CALL_NOT_IMPLEMENTED
}

fn is_file_url_str(s: &str) -> bool {
    s.trim().to_ascii_lowercase().starts_with("file:")
}

fn is_file_path_str(s: &str) -> bool {
    let t = s.trim();
    if t.starts_with("\\\\") || t.starts_with('/') {
        return true;
    }
    let b = t.as_bytes();
    b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':'
}

pub unsafe extern "win64" fn IsFileUrl(url: LPCSTR) -> BOOL {
    match strings::from_ansi_opt(url) {
        Some(s) if is_file_url_str(&s) => TRUE,
        _ => FALSE,
    }
}

pub unsafe extern "win64" fn IsFileUrlW(url: LPCWSTR) -> BOOL {
    match strings::from_wide_opt(url) {
        Some(s) if is_file_url_str(&s) => TRUE,
        _ => FALSE,
    }
}

pub unsafe extern "win64" fn PathIsFilePath(path: LPCWSTR) -> BOOL {
    match strings::from_wide_opt(path) {
        Some(s) if is_file_path_str(&s) => TRUE,
        _ => FALSE,
    }
}

pub unsafe extern "win64" fn IEParseDisplayNameWithBCW(
    _codepage: u32,
    lpsz_display_name: LPCWSTR,
    _pbc: *mut c_void,
    ppidl: *mut *mut u8,
) -> HRESULT {
    write_null_out(ppidl);
    if lpsz_display_name.is_null() || ppidl.is_null() {
        return E_INVALIDARG;
    }
    let s = strings::from_wide(lpsz_display_name);
    if is_file_path_str(&s) {
        let pidl = shell32::ILCreateFromPathW(lpsz_display_name);
        if !pidl.is_null() {
            std::ptr::write_unaligned(ppidl, pidl);
            return S_OK;
        }
    }
    E_FAIL
}

pub unsafe extern "win64" fn URLQualifyW(
    psz_url: LPCWSTR,
    _flags: u32,
    ppsz_translated: *mut LPWSTR,
) -> HRESULT {
    if ppsz_translated.is_null() {
        return E_INVALIDARG;
    }
    write_null_out(ppsz_translated);
    let Some(s) = strings::from_wide_opt(psz_url) else {
        return E_INVALIDARG;
    };
    let qualified = match qualify_url_str(&s, IURL_SETURL_FL_GUESS_PROTOCOL) {
        Ok(q) => q,
        Err(hr) => return hr,
    };
    let wide = strings::to_wide_z(&qualified);
    let mem = CoTaskMemAlloc(wide.len() * 2) as *mut u8;
    if mem.is_null() {
        return E_OUTOFMEMORY;
    }
    std::ptr::copy_nonoverlapping(wide.as_ptr() as *const u8, mem, wide.len() * 2);
    std::ptr::write_unaligned(ppsz_translated, mem as *mut u16);
    S_OK
}

pub unsafe extern "win64" fn URLQualifyA(
    psz_url: LPCSTR,
    _flags: u32,
    ppsz_translated: *mut LPSTR,
) -> HRESULT {
    if ppsz_translated.is_null() {
        return E_INVALIDARG;
    }
    write_null_out(ppsz_translated);
    let Some(s) = strings::from_ansi_opt(psz_url) else {
        return E_INVALIDARG;
    };
    let qualified = match qualify_url_str(&s, IURL_SETURL_FL_GUESS_PROTOCOL) {
        Ok(q) => q,
        Err(hr) => return hr,
    };
    let bytes = qualified.as_bytes();
    let mem = CoTaskMemAlloc(bytes.len() + 1) as *mut u8;
    if mem.is_null() {
        return E_OUTOFMEMORY;
    }
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), mem, bytes.len());
    std::ptr::write_unaligned(mem.add(bytes.len()), 0u8);
    std::ptr::write_unaligned(ppsz_translated, mem);
    S_OK
}

pub unsafe extern "win64" fn ParseURLFromOutsideSourceW(
    psz_url: LPCWSTR,
    psz_out: LPWSTR,
    pcch_out: *mut u32,
    pf_was_search_url: *mut BOOL,
) -> BOOL {
    if !pf_was_search_url.is_null() {
        std::ptr::write_unaligned(pf_was_search_url, FALSE);
    }
    if psz_url.is_null() || pcch_out.is_null() {
        return FALSE;
    }
    let s = strings::from_wide(psz_url);
    let Ok(qualified) = qualify_url_str(&s, IURL_SETURL_FL_GUESS_PROTOCOL) else {
        return FALSE;
    };
    let cap = std::ptr::read_unaligned(pcch_out) as usize;
    let units = strings::to_wide(&qualified);
    if psz_out.is_null() || cap < units.len() + 1 {
        std::ptr::write_unaligned(pcch_out, (units.len() + 1) as u32);
        return FALSE;
    }
    let written = strings::write_wide_z(psz_out, cap, &qualified);
    std::ptr::write_unaligned(pcch_out, written as u32);
    TRUE
}

pub unsafe extern "win64" fn ParseURLFromOutsideSourceA(
    psz_url: LPCSTR,
    psz_out: LPSTR,
    pcch_out: *mut u32,
    pf_was_search_url: *mut BOOL,
) -> BOOL {
    if !pf_was_search_url.is_null() {
        std::ptr::write_unaligned(pf_was_search_url, FALSE);
    }
    if psz_url.is_null() || pcch_out.is_null() {
        return FALSE;
    }
    let s = strings::from_ansi(psz_url);
    let Ok(qualified) = qualify_url_str(&s, IURL_SETURL_FL_GUESS_PROTOCOL) else {
        return FALSE;
    };
    let cap = std::ptr::read_unaligned(pcch_out) as usize;
    let bytes = qualified.as_bytes();
    if psz_out.is_null() || cap < bytes.len() + 1 {
        std::ptr::write_unaligned(pcch_out, (bytes.len() + 1) as u32);
        return FALSE;
    }
    let written = strings::write_ansi_z(psz_out, cap, &qualified);
    std::ptr::write_unaligned(pcch_out, written as u32);
    TRUE
}

pub unsafe extern "win64" fn PrepareURLForDisplayUTF8W(
    pwz: LPCWSTR,
    pwz_out: LPWSTR,
    pcch_out: *mut u32,
    _utf8: BOOL,
) -> HRESULT {
    if pwz.is_null() || pcch_out.is_null() {
        return E_INVALIDARG;
    }
    let s = strings::from_wide(pwz);
    let units = strings::to_wide(&s);
    let cap = std::ptr::read_unaligned(pcch_out) as usize;
    if pwz_out.is_null() || cap < units.len() + 1 {
        std::ptr::write_unaligned(pcch_out, (units.len() + 1) as u32);
        return E_POINTER;
    }
    let written = strings::write_wide_z(pwz_out, cap, &s);
    std::ptr::write_unaligned(pcch_out, written as u32);
    S_OK
}

// ---------------------------------------------------------------------------
// Unit Tests (must remain at the bottom for win32-rt/build.rs export scanner)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::ole32::CoTaskMemFree;

    #[test]
    fn shdocvw_version_session_offline_and_url_helpers() {
        unsafe {
            assert_eq!(WhichPlatform(), PLATFORM_INTEGRATED);

            let mut dvi = DLLVERSIONINFO {
                cb_size: std::mem::size_of::<DLLVERSIONINFO>() as u32,
                dw_major_version: 0,
                dw_minor_version: 0,
                dw_build_number: 0,
                dw_platform_id: 0,
            };
            assert_eq!(DllGetVersion(&mut dvi as *mut DLLVERSIONINFO as *mut u8), S_OK);
            assert_eq!(dvi.dw_major_version, 6);
            assert_eq!(dvi.dw_platform_id, 2);
            assert_eq!(DllGetVersion(std::ptr::null_mut()), E_INVALIDARG);

            assert_eq!(SetShellOfflineState(TRUE), TRUE);
            assert_eq!(SHIsGlobalOffline(), TRUE);
            assert_eq!(SetShellOfflineState(FALSE), TRUE);
            assert_eq!(SHIsGlobalOffline(), FALSE);

            let base = SetQueryNetSessionCount(0);
            assert_eq!(SetQueryNetSessionCount(1), base + 1);
            assert_eq!(SetQueryNetSessionCount(0), base + 1);
            assert_eq!(SetQueryNetSessionCount(2), base);

            let file_u = strings::to_wide_z("file:///C:/test.txt");
            let http_u = strings::to_wide_z("https://example.com");
            let win_p = strings::to_wide_z("C:\\Windows\\notepad.exe");
            assert_eq!(IsFileUrlW(file_u.as_ptr()), TRUE);
            assert_eq!(IsFileUrlW(http_u.as_ptr()), FALSE);
            assert_eq!(IsFileUrl(b"FILE:///a/b\0".as_ptr()), TRUE);
            assert_eq!(PathIsFilePath(win_p.as_ptr()), TRUE);
            assert_eq!(PathIsFilePath(http_u.as_ptr()), FALSE);

            let raw = strings::to_wide_z("example.com/path");
            let mut out_w: LPWSTR = std::ptr::null_mut();
            assert_eq!(URLQualifyW(raw.as_ptr(), 0, &mut out_w), S_OK);
            assert!(!out_w.is_null());
            assert_eq!(strings::from_wide(out_w), "http://example.com/path");
            CoTaskMemFree(out_w as *mut c_void);

            let mut buf = [0u16; 64];
            let mut len = buf.len() as u32;
            let mut was_search: BOOL = TRUE;
            assert_eq!(
                ParseURLFromOutsideSourceW(raw.as_ptr(), buf.as_mut_ptr(), &mut len, &mut was_search),
                TRUE
            );
            assert_eq!(was_search, FALSE);
            assert_eq!(strings::from_wide(buf.as_ptr()), "http://example.com/path");

            let mut gp = TRUE;
            let mut ps = TRUE;
            assert_eq!(ImportPrivacySettings(std::ptr::null(), &mut gp, &mut ps), TRUE);
            assert_eq!(gp, FALSE);
            assert_eq!(ps, FALSE);
        }
    }

    #[test]
    fn shdocvw_internet_shortcut_com_roundtrip() {
        unsafe {
            let mut cf: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                DllGetClassObject(&CLSID_InternetShortcut, &IID_IClassFactory, &mut cf),
                S_OK
            );
            assert!(!cf.is_null());

            let mut url_w: *mut c_void = std::ptr::null_mut();
            let hr = com_call_slot_raw(
                cf,
                3,
                &[
                    0,
                    &IID_IUniformResourceLocatorW as *const Guid as u64,
                    &mut url_w as *mut *mut c_void as u64,
                ],
            )
            .unwrap() as HRESULT;
            assert_eq!(hr, S_OK);
            assert!(!url_w.is_null());

            let input = strings::to_wide_z("ftp.example.org/pub");
            let set_hr = com_call_slot_raw(
                url_w,
                3,
                &[input.as_ptr() as u64, IURL_SETURL_FL_GUESS_PROTOCOL as u64],
            )
            .unwrap() as HRESULT;
            assert_eq!(set_hr, S_OK);

            let mut out_w: LPWSTR = std::ptr::null_mut();
            let get_hr = com_call_slot_raw(url_w, 4, &[&mut out_w as *mut LPWSTR as u64])
                .unwrap() as HRESULT;
            assert_eq!(get_hr, S_OK);
            assert_eq!(strings::from_wide(out_w), "ftp://ftp.example.org/pub");
            CoTaskMemFree(out_w as *mut c_void);

            let mut url_a: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(url_w, &IID_IUniformResourceLocatorA, &mut url_a), S_OK);
            let mut out_a: LPSTR = std::ptr::null_mut();
            let get_a_hr = com_call_slot_raw(url_a, 4, &[&mut out_a as *mut LPSTR as u64])
                .unwrap() as HRESULT;
            assert_eq!(get_a_hr, S_OK);
            assert_eq!(strings::from_ansi(out_a), "ftp://ftp.example.org/pub");
            CoTaskMemFree(out_a as *mut c_void);

            com_call_release(url_a);
            com_call_release(url_w);
            com_call_release(cf);
            assert_eq!(DllCanUnloadNow(), S_OK);
        }
    }
}
