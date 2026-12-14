//! comctl32_v6.dll: Common Controls v6.16 (`DSA_*`, `DPA_*`, `ImageList_*`,
//! window subclassing, `TaskDialog`/`TaskDialogIndirect`, `FlatSB_*`,
//! status/toolbar/updown/propertysheet controls, MRU lists, `Str_GetPtr`/`Str_SetPtr`,
//! `LoadIconMetric`, `LoadIconWithScaleDown`, `DrawShadowText`, `DllGetVersion` 6.16).
//!
//! Ported from Wine 11.23 dlls/comctl32_v6/ and dlls/comctl32/ (LGPL-2.1-or-later).
//! Image-list storage, drawing and drag operations follow Wine 12.0-rc2
//! dlls/comctl32/imagelist.c. Copyright 1998 Eric Kohl, 2000 Jason Mawdsley,
//! 2001 and 2004 Michael Stefaniuc, 2001 Charles Loep, 2002 Dimitrie O. Paun,
//! 2009 Owen Rudge. LGPL-2.1-or-later.

use crate::com::{
    self, com_add_ref, guid, qi_helper, ComObj, Guid,
};
use crate::misc::{gdi32, uxtheme};
use super::comctl32::bitmap::{self, Raster};
use super::comctl32::image_stream::{ImageStorage, Snapshot};
use crate::types::*;
use crate::user32::{
    self, class, cursor, defproc, misc as u32_misc, window, LPARAM, LRESULT, POINT, RECT,
    WPARAM,
};
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::sync::atomic::{AtomicU16, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

// v5 and v6 use the same Win64 slot adapters for the long control signatures.
pub use super::comctl32::construct::{CreateToolbarEx, CreateUpDownControl, ImageList_DrawEx};

pub static EXTRA_EXPORTS: &[crate::Export] = &[
    crate::Export { name: "CreateToolbarEx", ptr: super::comctl32::TOOLBAR_ENTRY },
    crate::Export { name: "CreateUpDownControl", ptr: super::comctl32::UPDOWN_ENTRY },
    crate::Export { name: "ImageList_DrawEx", ptr: super::comctl32::DRAW_EX_ENTRY },
    // Wine 12.0-rc2 dlls/comctl32_v6/comctl32_v6.spec, forwarded ordinals.
    crate::Export { name: "StrChrA", ptr: crate::Ptr(crate::misc::shlwapi::StrChrA as *const ()) },
    crate::Export { name: "StrRChrA", ptr: crate::Ptr(crate::misc::shlwapi::StrRChrA as *const ()) },
    crate::Export { name: "StrCmpNA", ptr: crate::Ptr(crate::misc::shlwapi::StrCmpNA as *const ()) },
    crate::Export { name: "StrCmpNIA", ptr: crate::Ptr(crate::misc::shlwapi::StrCmpNIA as *const ()) },
    crate::Export { name: "StrStrA", ptr: crate::Ptr(crate::misc::shlwapi::StrStrA as *const ()) },
    crate::Export { name: "StrStrIA", ptr: crate::Ptr(crate::misc::shell32::StrStrIA as *const ()) },
    crate::Export { name: "StrCSpnA", ptr: crate::Ptr(crate::misc::shlwapi::StrCSpnA as *const ()) },
    crate::Export { name: "StrToIntA", ptr: crate::Ptr(crate::misc::shlwapi::StrToIntA as *const ()) },
    crate::Export { name: "StrChrW", ptr: crate::Ptr(crate::misc::shlwapi::StrChrW as *const ()) },
    crate::Export { name: "StrRChrW", ptr: crate::Ptr(crate::misc::shlwapi::StrRChrW as *const ()) },
    crate::Export { name: "StrCmpNW", ptr: crate::Ptr(crate::misc::shlwapi::StrCmpNW as *const ()) },
    crate::Export { name: "StrCmpNIW", ptr: crate::Ptr(crate::misc::shlwapi::StrCmpNIW as *const ()) },
    crate::Export { name: "StrStrW", ptr: crate::Ptr(crate::misc::shlwapi::StrStrW as *const ()) },
    crate::Export { name: "StrStrIW", ptr: crate::Ptr(crate::misc::shell32::StrStrIW as *const ()) },
    crate::Export { name: "StrCSpnW", ptr: crate::Ptr(crate::misc::shlwapi::StrCSpnW as *const ()) },
    crate::Export { name: "StrToIntW", ptr: crate::Ptr(crate::misc::shlwapi::StrToIntW as *const ()) },
    crate::Export { name: "StrChrIA", ptr: crate::Ptr(crate::misc::shlwapi::StrChrIA as *const ()) },
    crate::Export { name: "StrChrIW", ptr: crate::Ptr(crate::misc::shlwapi::StrChrIW as *const ()) },
    crate::Export { name: "StrRChrIA", ptr: crate::Ptr(crate::misc::shlwapi::StrRChrIA as *const ()) },
    crate::Export { name: "StrRChrIW", ptr: crate::Ptr(crate::misc::shlwapi::StrRChrIW as *const ()) },
    crate::Export { name: "StrRStrIA", ptr: crate::Ptr(crate::misc::shlwapi::StrRStrIA as *const ()) },
    crate::Export { name: "StrRStrIW", ptr: crate::Ptr(crate::misc::shlwapi::StrRStrIW as *const ()) },
    crate::Export { name: "StrCSpnIA", ptr: crate::Ptr(crate::misc::shlwapi::StrCSpnIA as *const ()) },
    crate::Export { name: "StrCSpnIW", ptr: crate::Ptr(crate::misc::shlwapi::StrCSpnIW as *const ()) },
    crate::Export { name: "DrawTextWrap", ptr: crate::Ptr(crate::user32::misc::DrawTextW as *const ()) },
    crate::Export { name: "DrawTextExPrivWrap", ptr: crate::Ptr(crate::user32::misc::DrawTextExW as *const ()) },
    crate::Export { name: "ExtTextOutWrap", ptr: crate::Ptr(crate::misc::gdi32::ExtTextOutW as *const ()) },
    crate::Export { name: "GetCharWidthWrap", ptr: crate::Ptr(crate::misc::gdi32::GetCharWidthW as *const ()) },
    crate::Export { name: "GetTextExtentPointWrap", ptr: crate::Ptr(crate::misc::gdi32::GetTextExtentPointW as *const ()) },
    crate::Export { name: "GetTextExtentPoint32Wrap", ptr: crate::Ptr(crate::misc::gdi32::GetTextExtentPoint32W as *const ()) },
    crate::Export { name: "TextOutWrap", ptr: crate::Ptr(crate::misc::gdi32::TextOutW as *const ()) },
    crate::Export {
        name: "CreatePropertySheetPage",
        ptr: crate::Ptr(CreatePropertySheetPageA as *const ()),
    },
    crate::Export {
        name: "CreateStatusWindow",
        ptr: crate::Ptr(CreateStatusWindowA as *const ()),
    },
    crate::Export {
        name: "DrawStatusText",
        ptr: crate::Ptr(DrawStatusTextA as *const ()),
    },
    crate::Export {
        name: "ImageList_LoadImage",
        ptr: crate::Ptr(ImageList_LoadImageA as *const ()),
    },
    crate::Export {
        name: "PropertySheet",
        ptr: crate::Ptr(PropertySheetA as *const ()),
    },
    crate::Export {
        name: "#383",
        ptr: crate::Ptr(super::comctl32::reader::do_reader_mode as *const ()),
    },
];

pub static ORDINALS: &[(u16, &str)] = &[
    (2, "MenuHelp"),
    (3, "ShowHideMenuCtl"),
    (4, "GetEffectiveClientRect"),
    (5, "DrawStatusTextA"),
    (6, "CreateStatusWindowA"),
    (7, "CreateToolbar"),
    (8, "CreateMappedBitmap"),
    (9, "DPA_LoadStream"),
    (10, "DPA_SaveStream"),
    (11, "DPA_Merge"),
    (13, "MakeDragList"),
    (14, "LBItemFromPt"),
    (15, "DrawInsert"),
    (16, "CreateUpDownControl"),
    (17, "InitCommonControls"),
    (71, "Alloc"),
    (72, "ReAlloc"),
    (73, "Free"),
    (74, "GetSize"),
    (151, "CreateMRUListA"),
    (152, "FreeMRUList"),
    (153, "AddMRUStringA"),
    (154, "EnumMRUListA"),
    (155, "FindMRUStringA"),
    (156, "DelMRUString"),
    (157, "CreateMRUListLazyA"),
    (167, "AddMRUData"),
    (169, "FindMRUData"),
    (233, "Str_GetPtrA"),
    (234, "Str_SetPtrA"),
    (235, "Str_GetPtrW"),
    (236, "Str_SetPtrW"),
    (320, "DSA_Create"),
    (321, "DSA_Destroy"),
    (322, "DSA_GetItem"),
    (323, "DSA_GetItemPtr"),
    (324, "DSA_InsertItem"),
    (325, "DSA_SetItem"),
    (326, "DSA_DeleteItem"),
    (327, "DSA_DeleteAllItems"),
    (328, "DPA_Create"),
    (329, "DPA_Destroy"),
    (330, "DPA_Grow"),
    (331, "DPA_Clone"),
    (332, "DPA_GetPtr"),
    (333, "DPA_GetPtrIndex"),
    (334, "DPA_InsertPtr"),
    (335, "DPA_SetPtr"),
    (336, "DPA_DeletePtr"),
    (337, "DPA_DeleteAllPtrs"),
    (338, "DPA_Sort"),
    (339, "DPA_Search"),
    (340, "DPA_CreateEx"),
    (341, "SendNotify"),
    (342, "SendNotifyEx"),
    (344, "TaskDialog"),
    (345, "TaskDialogIndirect"),
    (350, "StrChrA"),
    (351, "StrRChrA"),
    (352, "StrCmpNA"),
    (353, "StrCmpNIA"),
    (354, "StrStrA"),
    (355, "StrStrIA"),
    (356, "StrCSpnA"),
    (357, "StrToIntA"),
    (358, "StrChrW"),
    (359, "StrRChrW"),
    (360, "StrCmpNW"),
    (361, "StrCmpNIW"),
    (362, "StrStrW"),
    (363, "StrStrIW"),
    (364, "StrCSpnW"),
    (365, "StrToIntW"),
    (366, "StrChrIA"),
    (367, "StrChrIW"),
    (368, "StrRChrIA"),
    (369, "StrRChrIW"),
    (372, "StrRStrIA"),
    (373, "StrRStrIW"),
    (374, "StrCSpnIA"),
    (375, "StrCSpnIW"),
    (376, "IntlStrEqWorkerA"),
    (377, "IntlStrEqWorkerW"),
    (380, "LoadIconMetric"),
    (381, "LoadIconWithScaleDown"),
    (382, "SmoothScrollWindow"),
    (383, "#383"),
    (384, "SetPathWordBreakProc"),
    (385, "DPA_EnumCallback"),
    (386, "DPA_DestroyCallback"),
    (387, "DSA_EnumCallback"),
    (388, "DSA_DestroyCallback"),
    (390, "ImageList_SetColorTable"),
    (400, "CreateMRUListW"),
    (401, "AddMRUStringW"),
    (402, "FindMRUStringW"),
    (403, "EnumMRUListW"),
    (404, "CreateMRUListLazyW"),
    (410, "SetWindowSubclass"),
    (411, "GetWindowSubclass"),
    (412, "RemoveWindowSubclass"),
    (413, "DefSubclassProc"),
    (414, "MirrorIcon"),
    (415, "DrawTextWrap"),
    (416, "DrawTextExPrivWrap"),
    (417, "ExtTextOutWrap"),
    (418, "GetCharWidthWrap"),
    (419, "GetTextExtentPointWrap"),
    (420, "GetTextExtentPoint32Wrap"),
    (421, "TextOutWrap"),
];

// ---------------------------------------------------------------------------
// Constants & Win32 struct layouts
// ---------------------------------------------------------------------------

const DLLVER_PLATFORM_NT: u32 = 2;
const COMCTL32_V6_MAJOR: u32 = 6;
const COMCTL32_V6_MINOR: u32 = 16;
const COMCTL32_V6_BUILD: u32 = 7600;
const COMCTL32_V6_QFE: u32 = 16385;

const LIM_SMALL: i32 = 0;
const LIM_LARGE: i32 = 1;
const SM_CXICON: i32 = 11;
const SM_CYICON: i32 = 12;
const SM_CXSMICON: i32 = 49;
const SM_CYSMICON: i32 = 50;
const IMAGE_ICON: u32 = 1;
const LR_LOADFROMFILE: u32 = 0x0010;
const TRANSPARENT_BK: i32 = 1;

const DPAS_SORTED: u32 = 0x0001;
const DPAS_INSERTBEFORE: u32 = 0x0002;
const DPAS_INSERTAFTER: u32 = 0x0004;

const DPAM_SORTED: u32 = 0x0001;
const DPAM_NORMAL: u32 = 0x0002;
const DPAM_UNION: u32 = 0x0004;
const DPAM_INTERSECT: u32 = 0x0008;

const DPAMM_MERGE: u32 = 1;
const DPAMM_DELETE: u32 = 2;
const DPAMM_INSERT: u32 = 3;

const CLR_NONE: u32 = 0xFFFF_FFFF;
const CLR_DEFAULT: u32 = 0xFF00_0000;
const ILC_MASK: u32 = 0x0000_0001;
const SRCCOPY: u32 = 0x00CC_0020;

const SIF_RANGE: u32 = 0x0001;
const SIF_PAGE: u32 = 0x0002;
const SIF_POS: u32 = 0x0004;
const SIF_TRACKPOS: u32 = 0x0010;

const IID_IImageList: Guid = guid("46eb5926-582e-4017-9fdf-e8998daa0950");
const IID_IImageList2: Guid = guid("192b9d83-50fc-457b-90a0-2b82a8b5dae1");
pub(crate) const CLSID_ImageList: Guid = guid("7c476ba2-02b1-48f4-8048-b24619ddc058");

const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;
const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110u32 as i32;

const MAX_ALLOC_BYTES: usize = 64 * 1024 * 1024;

#[repr(C)]
#[derive(Clone, Copy)]
struct DllVersionInfo {
    cb_size: u32,
    dw_major_version: u32,
    dw_minor_version: u32,
    dw_build_number: u32,
    dw_platform_id: u32,
}
const _: () = assert!(std::mem::size_of::<DllVersionInfo>() == 20);

#[repr(C)]
#[derive(Clone, Copy)]
struct DllVersionInfo2 {
    info1: DllVersionInfo,
    dw_flags: u32,
    ull_version: u64,
}
const _: () = assert!(std::mem::size_of::<DllVersionInfo2>() == 32);

#[repr(C, packed)]
#[derive(Clone, Copy)]
struct TaskDialogConfigPacked {
    cb_size: u32,
    hwnd_parent: HWND,
    h_instance: HINSTANCE,
    dw_flags: u32,
    dw_common_buttons: u32,
    psz_window_title: LPCWSTR,
    main_icon: usize,
    psz_main_instruction: LPCWSTR,
    psz_content: LPCWSTR,
    c_buttons: u32,
    p_buttons: usize,
    n_default_button: i32,
    c_radio_buttons: u32,
    p_radio_buttons: usize,
    n_default_radio_button: i32,
    psz_verification_text: LPCWSTR,
    psz_expanded_information: LPCWSTR,
    psz_expanded_control_text: LPCWSTR,
    psz_collapsed_control_text: LPCWSTR,
    footer_icon: usize,
    psz_footer: LPCWSTR,
    pf_callback: usize,
    lp_callback_data: isize,
    cx_width: u32,
}
const _: () = assert!(std::mem::size_of::<TaskDialogConfigPacked>() == 160);

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct ImageInfo {
    pub hbm_image: usize,
    pub hbm_mask: usize,
    pub unused1: i32,
    pub unused2: i32,
    pub rc_image: RECT,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct ImageListDrawParamsV1 {
    cb_size: u32,
    himl: *mut c_void,
    i: i32,
    hdc_dst: usize,
    x: i32,
    y: i32,
    cx: i32,
    cy: i32,
    x_bitmap: i32,
    y_bitmap: i32,
    rgb_bk: u32,
    rgb_fg: u32,
    f_style: u32,
    dw_rop: u32,
}
const IMAGELISTDRAWPARAMS_V3_SIZE: usize = 72;
const _: () = assert!(std::mem::size_of::<ImageListDrawParamsV1>() == IMAGELISTDRAWPARAMS_V3_SIZE);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ImageListDrawParams {
    pub cb_size: u32,
    pub himl: *mut c_void,
    pub i: i32,
    pub hdc_dst: usize,
    pub x: i32,
    pub y: i32,
    pub cx: i32,
    pub cy: i32,
    pub x_bitmap: i32,
    pub y_bitmap: i32,
    pub rgb_bk: u32,
    pub rgb_fg: u32,
    pub f_style: u32,
    pub dw_rop: u32,
    pub f_state: u32,
    pub frame: u32,
    pub cr_effect: u32,
}
const _: () = assert!(std::mem::size_of::<ImageListDrawParams>() == 88);

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct ImageListStats {
    pub cb_size: u32,
    pub c_alloc: i32,
    pub c_used: i32,
    pub c_standby: i32,
}
const _: () = assert!(std::mem::size_of::<ImageListStats>() == 16);

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct ScrollInfo {
    pub cb_size: u32,
    pub f_mask: u32,
    pub n_min: i32,
    pub n_max: i32,
    pub n_page: u32,
    pub n_pos: i32,
    pub n_track_pos: i32,
}
const _: () = assert!(std::mem::size_of::<ScrollInfo>() == 28);

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct NmHdr {
    pub hwnd_from: HWND,
    pub id_from: usize,
    pub code: u32,
}

// ---------------------------------------------------------------------------
// Initialization, Version, MUI & Class Registration
// ---------------------------------------------------------------------------

static MUI_LANG: AtomicU16 = AtomicU16::new(0x0409); // en-US

const COMMON_CONTROL_CLASSES: &[&str] = &[
    "msctls_statusbar32",
    "ToolbarWindow32",
    "msctls_updown32",
    "msctls_progress32",
    "msctls_trackbar32",
    "msctls_hotkey32",
    "SysListView32",
    "SysTreeView32",
    "SysTabControl32",
    "SysHeader32",
    "SysAnimate32",
    "SysDateTimePick32",
    "SysMonthCal32",
    "SysIPAddress32",
    "SysLink",
    "SysPager",
    "ReBarWindow32",
    "ComboBoxEx32",
    "tooltips_class32",
    "NativeFontCtl",
    "Button",
    "Edit",
    "ListBox",
    "ComboBox",
    "Static",
    "ScrollBar",
];

unsafe extern "win64" fn common_control_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    defproc::DefWindowProcW(hwnd, msg, wparam, lparam)
}

fn register_common_class(name: &str) {
    let w = crate::strings::to_wide_z(name);
    let proc_handle = user32::register_typed_host_wndproc(common_control_wndproc);
    let wc = class::WNDCLASS {
        style: 0x4000, // CS_GLOBALCLASS
        wndproc: proc_handle,
        cls_extra: 0,
        wnd_extra: 8,
        instance: 0,
        icon: 0,
        cursor: 0,
        background: 0,
        menu_name: 0,
        class_name: w.as_ptr() as usize,
    };
    unsafe {
        let _ = class::RegisterClassW(&wc);
    }
}

pub unsafe extern "win64" fn InitCommonControls() {
    for &cls in COMMON_CONTROL_CLASSES {
        register_common_class(cls);
    }
}

pub unsafe extern "win64" fn InitCommonControlsEx(icce: *const u8) -> BOOL {
    if icce.is_null() {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let size = std::ptr::read_unaligned(icce as *const u32);
    if size != 8 {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    InitCommonControls();
    TRUE
}

pub unsafe extern "win64" fn RegisterClassNameW(class_name: LPCWSTR) -> BOOL {
    if class_name.is_null() {
        return FALSE;
    }
    let name = crate::strings::from_wide(class_name);
    if name.is_empty() {
        return FALSE;
    }
    register_common_class(&name);
    TRUE
}

pub unsafe extern "win64" fn DllGetVersion(pdvi: *mut u8) -> HRESULT {
    if pdvi.is_null() {
        return E_INVALIDARG;
    }
    let cb = std::ptr::read_unaligned(pdvi as *const u32);
    if cb != std::mem::size_of::<DllVersionInfo>() as u32
        && cb != std::mem::size_of::<DllVersionInfo2>() as u32
    {
        return E_INVALIDARG;
    }
    let info1 = DllVersionInfo {
        cb_size: cb,
        dw_major_version: COMCTL32_V6_MAJOR,
        dw_minor_version: COMCTL32_V6_MINOR,
        dw_build_number: COMCTL32_V6_BUILD,
        dw_platform_id: DLLVER_PLATFORM_NT,
    };
    if cb == std::mem::size_of::<DllVersionInfo2>() as u32 {
        let ull = ((COMCTL32_V6_MAJOR as u64) << 48)
            | ((COMCTL32_V6_MINOR as u64) << 32)
            | ((COMCTL32_V6_BUILD as u64) << 16)
            | (COMCTL32_V6_QFE as u64);
        let info2 = DllVersionInfo2 {
            info1,
            dw_flags: 0,
            ull_version: ull,
        };
        std::ptr::write_unaligned(pdvi as *mut DllVersionInfo2, info2);
    } else {
        std::ptr::write_unaligned(pdvi as *mut DllVersionInfo, info1);
    }
    S_OK
}

pub unsafe extern "win64" fn DllInstall(_install: BOOL, _cmdline: LPCWSTR) -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn InitMUILanguage(lang: u16) {
    MUI_LANG.store(lang, Ordering::Relaxed);
}

pub unsafe extern "win64" fn GetMUILanguage() -> u16 {
    MUI_LANG.load(Ordering::Relaxed)
}

pub unsafe extern "win64" fn _TrackMouseEvent(tme: *mut u8) -> BOOL {
    uxtheme::_TrackMouseEvent(tme)
}

// ---------------------------------------------------------------------------
// Private Heap Allocators (ordinals 71..74) & Str_GetPtr / Str_SetPtr (233..236)
// ---------------------------------------------------------------------------

struct AllocEntry {
    buf: Box<[u8]>,
}

fn alloc_table() -> &'static Mutex<HashMap<usize, AllocEntry>> {
    static T: OnceLock<Mutex<HashMap<usize, AllocEntry>>> = OnceLock::new();
    T.get_or_init(|| Mutex::new(HashMap::new()))
}

pub unsafe extern "win64" fn Alloc(size: u32) -> *mut c_void {
    let sz = (size as usize).min(MAX_ALLOC_BYTES);
    let len = sz.max(1);
    let mut entry = AllocEntry {
        buf: vec![0u8; len].into_boxed_slice(),
    };
    let ptr = entry.buf.as_mut_ptr() as usize;
    alloc_table()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(ptr, entry);
    ptr as *mut c_void
}

pub unsafe extern "win64" fn ReAlloc(old: *mut c_void, size: u32) -> *mut c_void {
    if old.is_null() {
        return Alloc(size);
    }
    let sz = (size as usize).min(MAX_ALLOC_BYTES);
    let mut tbl = alloc_table().lock().unwrap_or_else(|e| e.into_inner());
    let Some(prev) = tbl.remove(&(old as usize)) else {
        drop(tbl);
        return Alloc(size);
    };
    let mut next = vec![0u8; sz.max(1)].into_boxed_slice();
    let copy_len = prev.buf.len().min(sz);
    next[..copy_len].copy_from_slice(&prev.buf[..copy_len]);
    let ptr = next.as_mut_ptr() as usize;
    tbl.insert(ptr, AllocEntry { buf: next });
    ptr as *mut c_void
}

pub unsafe extern "win64" fn Free(ptr: *mut c_void) -> BOOL {
    if ptr.is_null() {
        return TRUE;
    }
    let removed = alloc_table()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&(ptr as usize))
        .is_some();
    if removed { TRUE } else { FALSE }
}

pub unsafe extern "win64" fn GetSize(ptr: *mut c_void) -> u32 {
    if ptr.is_null() {
        return 0;
    }
    alloc_table()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&(ptr as usize))
        .map_or(0, |e| e.buf.len() as u32)
}

pub unsafe extern "win64" fn Str_GetPtrA(src: LPCSTR, dst: LPSTR, max_len: i32) -> i32 {
    if (dst.is_null() || max_len == 0) && !src.is_null() {
        return (crate::strings::read_ansi_bytes_z(src, 1024 * 1024).len() + 1) as i32;
    }
    if dst.is_null() || max_len <= 0 {
        return 0;
    }
    if src.is_null() {
        std::ptr::write_unaligned(dst, 0u8);
        return 0;
    }
    let bytes = crate::strings::read_ansi_bytes_z(src, 1024 * 1024);
    let copy_len = bytes.len().min((max_len as usize) - 1);
    if copy_len > 0 {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), dst, copy_len);
    }
    std::ptr::write_unaligned(dst.add(copy_len), 0u8);
    (copy_len + 1) as i32
}

pub unsafe extern "win64" fn Str_SetPtrA(pp_dst: *mut LPSTR, src: LPCSTR) -> BOOL {
    if pp_dst.is_null() {
        return FALSE;
    }
    let cur = std::ptr::read_unaligned(pp_dst);
    if src.is_null() {
        let _ = Free(cur as *mut c_void);
        std::ptr::write_unaligned(pp_dst, std::ptr::null_mut());
        return TRUE;
    }
    let bytes = crate::strings::read_ansi_bytes_z(src, 1024 * 1024);
    let p = ReAlloc(cur as *mut c_void, (bytes.len() + 1) as u32) as LPSTR;
    if p.is_null() {
        return FALSE;
    }
    if !bytes.is_empty() {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), p, bytes.len());
    }
    std::ptr::write_unaligned(p.add(bytes.len()), 0u8);
    std::ptr::write_unaligned(pp_dst, p);
    TRUE
}

pub unsafe extern "win64" fn Str_GetPtrW(src: LPCWSTR, dst: LPWSTR, max_len: i32) -> i32 {
    if dst.is_null() && !src.is_null() {
        return crate::strings::read_wide_units_z(src, 1024 * 1024).len() as i32;
    }
    if dst.is_null() || max_len <= 0 {
        return 0;
    }
    if src.is_null() {
        std::ptr::write_unaligned(dst, 0u16);
        return 0;
    }
    let units = crate::strings::read_wide_units_z(src, 1024 * 1024);
    let copy_len = units.len().min((max_len as usize) - 1);
    for (i, &u) in units[..copy_len].iter().enumerate() {
        std::ptr::write_unaligned(dst.add(i), u);
    }
    std::ptr::write_unaligned(dst.add(copy_len), 0u16);
    copy_len as i32
}

pub unsafe extern "win64" fn Str_SetPtrW(pp_dst: *mut LPWSTR, src: LPCWSTR) -> BOOL {
    if pp_dst.is_null() {
        return FALSE;
    }
    let cur = std::ptr::read_unaligned(pp_dst);
    if src.is_null() {
        let _ = Free(cur as *mut c_void);
        std::ptr::write_unaligned(pp_dst, std::ptr::null_mut());
        return TRUE;
    }
    let units = crate::strings::read_wide_units_z(src, 1024 * 1024);
    let p = ReAlloc(cur as *mut c_void, ((units.len() + 1) * 2) as u32) as LPWSTR;
    if p.is_null() {
        return FALSE;
    }
    for (i, &u) in units.iter().enumerate() {
        std::ptr::write_unaligned(p.add(i), u);
    }
    std::ptr::write_unaligned(p.add(units.len()), 0u16);
    std::ptr::write_unaligned(pp_dst, p);
    TRUE
}

pub unsafe extern "win64" fn IntlStrEqWorkerA(
    case_sensitive: BOOL,
    s1: LPCSTR,
    s2: LPCSTR,
    n_char: i32,
) -> BOOL {
    if s1.is_null() || s2.is_null() || n_char < 0 {
        return FALSE;
    }
    let a = crate::strings::read_ansi_len(s1, n_char as usize);
    let b = crate::strings::read_ansi_len(s2, n_char as usize);
    let eq = if case_sensitive != 0 {
        a == b
    } else {
        a.eq_ignore_ascii_case(&b)
    };
    if eq { TRUE } else { FALSE }
}

pub unsafe extern "win64" fn IntlStrEqWorkerW(
    case_sensitive: BOOL,
    s1: LPCWSTR,
    s2: LPCWSTR,
    n_char: i32,
) -> BOOL {
    if s1.is_null() || s2.is_null() || n_char < 0 {
        return FALSE;
    }
    let a = crate::strings::read_wide_len(s1, n_char as usize);
    let b = crate::strings::read_wide_len(s2, n_char as usize);
    let eq = if case_sensitive != 0 {
        a == b
    } else {
        a.to_lowercase() == b.to_lowercase()
    };
    if eq { TRUE } else { FALSE }
}

// ---------------------------------------------------------------------------
// DSA — Dynamic Structure Array (ordinals 320..327, 387..388, DSA_Clone, DSA_GetSize)
// Matches Windows / Wine `struct _DSA` header so `DSA_GetItemCount(hdsa)` macro works.
// ---------------------------------------------------------------------------

#[repr(C)]
struct DsaHeader {
    n_item_count: i32,
    p_data: *mut u8,
    n_max_count: i32,
    n_item_size: i32,
    n_grow: i32,
    // Backing Rust Vec owned alongside the C-compatible header.
    storage: Vec<u8>,
}

fn live_dsas() -> &'static Mutex<HashSet<usize>> {
    static S: OnceLock<Mutex<HashSet<usize>>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(HashSet::new()))
}

fn dsa_ensure_capacity(dsa: &mut DsaHeader, needed: usize) -> bool {
    if needed <= dsa.n_max_count as usize {
        return true;
    }
    let grow = (dsa.n_grow.max(1)) as usize;
    let new_max = needed.div_ceil(grow).saturating_mul(grow);
    let Some(new_bytes) = new_max.checked_mul(dsa.n_item_size as usize) else {
        return false;
    };
    if new_bytes > MAX_ALLOC_BYTES {
        return false;
    }
    dsa.storage.resize(new_bytes, 0);
    dsa.p_data = dsa.storage.as_mut_ptr();
    dsa.n_max_count = new_max as i32;
    true
}

pub unsafe extern "win64" fn DSA_Create(item_size: i32, grow: i32) -> *mut c_void {
    if item_size <= 0 {
        return std::ptr::null_mut();
    }
    let eff_grow = if grow <= 0 { 1 } else { grow };
    let boxed = Box::new(DsaHeader {
        n_item_count: 0,
        p_data: std::ptr::null_mut(),
        n_max_count: 0,
        n_item_size: item_size,
        n_grow: eff_grow,
        storage: Vec::new(),
    });
    let raw = Box::into_raw(boxed) as *mut c_void;
    live_dsas()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(raw as usize);
    raw
}

pub unsafe extern "win64" fn DSA_Destroy(hdsa: *mut c_void) -> BOOL {
    if hdsa.is_null() {
        return TRUE;
    }
    let valid = live_dsas()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&(hdsa as usize));
    if !valid {
        return FALSE;
    }
    drop(Box::from_raw(hdsa as *mut DsaHeader));
    TRUE
}

pub unsafe extern "win64" fn DSA_EnumCallback(hdsa: *mut c_void, cb: usize, data: *mut c_void) {
    if hdsa.is_null() || cb == 0 {
        return;
    }
    let valid = live_dsas()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains(&(hdsa as usize));
    if !valid {
        return;
    }
    let (count, item_size, base_ptr) = {
        let dsa = &*(hdsa as *const DsaHeader);
        (dsa.n_item_count.max(0) as usize, dsa.n_item_size as usize, dsa.p_data)
    };
    if base_ptr.is_null() {
        return;
    }
    for i in 0..count {
        let ptr = base_ptr.add(i * item_size);
        let cont = crate::call_guest8(cb, ptr as u64, data as u64, 0, 0, 0, 0, 0, 0) as i32;
        if cont == 0 {
            break;
        }
    }
}

pub unsafe extern "win64" fn DSA_DestroyCallback(
    hdsa: *mut c_void,
    cb: usize,
    data: *mut c_void,
) {
    if hdsa.is_null() {
        return;
    }
    if cb != 0 {
        DSA_EnumCallback(hdsa, cb, data);
    }
    let _ = DSA_Destroy(hdsa);
}

pub unsafe extern "win64" fn DSA_GetItem(hdsa: *mut c_void, index: i32, dest: *mut u8) -> BOOL {
    if hdsa.is_null() || dest.is_null() || index < 0 {
        return FALSE;
    }
    let dsa = &*(hdsa as *const DsaHeader);
    if index >= dsa.n_item_count {
        return FALSE;
    }
    let item_size = dsa.n_item_size as usize;
    let off = (index as usize) * item_size;
    std::ptr::copy_nonoverlapping(dsa.storage.as_ptr().add(off), dest, item_size);
    TRUE
}

pub unsafe extern "win64" fn DSA_GetItemPtr(hdsa: *mut c_void, index: i32) -> *mut u8 {
    if hdsa.is_null() || index < 0 {
        return std::ptr::null_mut();
    }
    let dsa = &*(hdsa as *const DsaHeader);
    if index >= dsa.n_item_count || dsa.p_data.is_null() {
        return std::ptr::null_mut();
    }
    dsa.p_data.add((index as usize) * (dsa.n_item_size as usize))
}

pub unsafe extern "win64" fn DSA_SetItem(hdsa: *mut c_void, index: i32, src: *const u8) -> BOOL {
    if hdsa.is_null() || src.is_null() || index < 0 {
        return FALSE;
    }
    let dsa = &mut *(hdsa as *mut DsaHeader);
    let idx = index as usize;
    if idx >= dsa.n_item_count as usize {
        if !dsa_ensure_capacity(dsa, idx + 1) {
            return FALSE;
        }
        dsa.n_item_count = (idx + 1) as i32;
    }
    let item_size = dsa.n_item_size as usize;
    let off = idx * item_size;
    std::ptr::copy_nonoverlapping(src, dsa.storage.as_mut_ptr().add(off), item_size);
    TRUE
}

pub unsafe extern "win64" fn DSA_InsertItem(
    hdsa: *mut c_void,
    index: i32,
    src: *const u8,
) -> i32 {
    if hdsa.is_null() || src.is_null() || index < 0 {
        return -1;
    }
    let dsa = &mut *(hdsa as *mut DsaHeader);
    let count = dsa.n_item_count.max(0) as usize;
    let insert_at = (index as usize).min(count);
    if !dsa_ensure_capacity(dsa, count + 1) {
        return -1;
    }
    let item_size = dsa.n_item_size as usize;
    if insert_at < count {
        let src_off = insert_at * item_size;
        let dst_off = (insert_at + 1) * item_size;
        let move_bytes = (count - insert_at) * item_size;
        dsa.storage.copy_within(src_off..src_off + move_bytes, dst_off);
    }
    let off = insert_at * item_size;
    std::ptr::copy_nonoverlapping(src, dsa.storage.as_mut_ptr().add(off), item_size);
    dsa.n_item_count = (count + 1) as i32;
    insert_at as i32
}

pub unsafe extern "win64" fn DSA_DeleteItem(hdsa: *mut c_void, index: i32) -> BOOL {
    if hdsa.is_null() || index < 0 {
        return FALSE;
    }
    let dsa = &mut *(hdsa as *mut DsaHeader);
    let count = dsa.n_item_count.max(0) as usize;
    let idx = index as usize;
    if idx >= count {
        return FALSE;
    }
    let item_size = dsa.n_item_size as usize;
    if idx + 1 < count {
        let src_off = (idx + 1) * item_size;
        let dst_off = idx * item_size;
        let move_bytes = (count - idx - 1) * item_size;
        dsa.storage.copy_within(src_off..src_off + move_bytes, dst_off);
    }
    dsa.n_item_count = (count - 1) as i32;
    TRUE
}

pub unsafe extern "win64" fn DSA_DeleteAllItems(hdsa: *mut c_void) -> BOOL {
    if hdsa.is_null() {
        return FALSE;
    }
    let dsa = &mut *(hdsa as *mut DsaHeader);
    dsa.n_item_count = 0;
    dsa.n_max_count = 0;
    dsa.storage.clear();
    dsa.p_data = std::ptr::null_mut();
    TRUE
}

pub unsafe extern "win64" fn DSA_Clone(hdsa: *mut c_void) -> *mut c_void {
    if hdsa.is_null() {
        return std::ptr::null_mut();
    }
    let src = &*(hdsa as *const DsaHeader);
    let mut storage = src.storage.clone();
    let p_data = if storage.is_empty() {
        std::ptr::null_mut()
    } else {
        storage.as_mut_ptr()
    };
    let boxed = Box::new(DsaHeader {
        n_item_count: src.n_item_count,
        p_data,
        n_max_count: src.n_max_count,
        n_item_size: src.n_item_size,
        n_grow: src.n_grow,
        storage,
    });
    let raw = Box::into_raw(boxed) as *mut c_void;
    live_dsas()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(raw as usize);
    raw
}

pub unsafe extern "win64" fn DSA_GetSize(hdsa: *mut c_void) -> u64 {
    if hdsa.is_null() {
        return 0;
    }
    let dsa = &*(hdsa as *const DsaHeader);
    (std::mem::size_of::<DsaHeader>() + dsa.storage.len()) as u64
}

// ---------------------------------------------------------------------------
// DPA — Dynamic Pointer Array (ordinals 9..11, 328..340, 385..386, DPA_GetSize)
// Matches Windows / Wine `struct _DPA` header so `DPA_GetPtrCount` / `DPA_FastGetPtr` work.
// ---------------------------------------------------------------------------

#[repr(C)]
struct DpaHeader {
    n_item_count: i32,
    ptrs: *mut *mut c_void,
    h_heap: HANDLE,
    n_grow: i32,
    n_max_count: i32,
    storage: Vec<*mut c_void>,
}

fn live_dpas() -> &'static Mutex<HashSet<usize>> {
    static S: OnceLock<Mutex<HashSet<usize>>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(HashSet::new()))
}

fn dpa_ensure_capacity(dpa: &mut DpaHeader, needed: usize) -> bool {
    if needed <= dpa.n_max_count as usize {
        return true;
    }
    let grow = (dpa.n_grow.max(8)) as usize;
    let new_max = needed.div_ceil(grow).saturating_mul(grow);
    if new_max.saturating_mul(std::mem::size_of::<*mut c_void>()) > MAX_ALLOC_BYTES {
        return false;
    }
    dpa.storage.resize(new_max, std::ptr::null_mut());
    dpa.ptrs = dpa.storage.as_mut_ptr();
    dpa.n_max_count = new_max as i32;
    true
}

pub unsafe extern "win64" fn DPA_CreateEx(grow: i32, h_heap: HANDLE) -> *mut c_void {
    let eff_grow = if grow <= 0 { 8 } else { grow };
    let boxed = Box::new(DpaHeader {
        n_item_count: 0,
        ptrs: std::ptr::null_mut(),
        h_heap,
        n_grow: eff_grow,
        n_max_count: 0,
        storage: Vec::new(),
    });
    let raw = Box::into_raw(boxed) as *mut c_void;
    live_dpas()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(raw as usize);
    raw
}

pub unsafe extern "win64" fn DPA_Create(grow: i32) -> *mut c_void {
    DPA_CreateEx(grow, std::ptr::null_mut())
}

pub unsafe extern "win64" fn DPA_Destroy(hdpa: *mut c_void) -> BOOL {
    if hdpa.is_null() {
        return TRUE;
    }
    let valid = live_dpas()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&(hdpa as usize));
    if !valid {
        return FALSE;
    }
    drop(Box::from_raw(hdpa as *mut DpaHeader));
    TRUE
}

pub unsafe extern "win64" fn DPA_Grow(hdpa: *mut c_void, cp: i32) -> BOOL {
    if hdpa.is_null() || cp < 0 {
        return FALSE;
    }
    let dpa = &mut *(hdpa as *mut DpaHeader);
    if dpa_ensure_capacity(dpa, cp as usize) {
        TRUE
    } else {
        FALSE
    }
}

pub unsafe extern "win64" fn DPA_Clone(hdpa: *mut c_void, hdpa_new: *mut c_void) -> *mut c_void {
    if hdpa.is_null() {
        return std::ptr::null_mut();
    }
    if hdpa == hdpa_new {
        return hdpa_new;
    }
    let src = &*(hdpa as *const DpaHeader);
    let dst_raw = if hdpa_new.is_null() {
        DPA_CreateEx(src.n_grow, src.h_heap)
    } else {
        hdpa_new
    };
    if dst_raw.is_null() {
        return std::ptr::null_mut();
    }
    let dst = &mut *(dst_raw as *mut DpaHeader);
    let count = src.n_item_count.max(0) as usize;
    if !dpa_ensure_capacity(dst, count) {
        if hdpa_new.is_null() {
            let _ = DPA_Destroy(dst_raw);
        }
        return std::ptr::null_mut();
    }
    dst.storage[..count].copy_from_slice(&src.storage[..count]);
    dst.n_item_count = src.n_item_count;
    dst_raw
}

pub unsafe extern "win64" fn DPA_GetPtr(hdpa: *mut c_void, index: isize) -> *mut c_void {
    if hdpa.is_null() || index < 0 {
        return std::ptr::null_mut();
    }
    let dpa = &*(hdpa as *const DpaHeader);
    if (index as usize) >= (dpa.n_item_count.max(0) as usize) {
        return std::ptr::null_mut();
    }
    dpa.storage[index as usize]
}

pub unsafe extern "win64" fn DPA_GetPtrIndex(hdpa: *mut c_void, ptr: *const c_void) -> i32 {
    if hdpa.is_null() {
        return -1;
    }
    let dpa = &*(hdpa as *const DpaHeader);
    let count = dpa.n_item_count.max(0) as usize;
    for i in 0..count {
        if dpa.storage[i] as *const c_void == ptr {
            return i as i32;
        }
    }
    -1
}

pub unsafe extern "win64" fn DPA_InsertPtr(
    hdpa: *mut c_void,
    index: i32,
    p: *mut c_void,
) -> i32 {
    if hdpa.is_null() || index < 0 {
        return -1;
    }
    let dpa = &mut *(hdpa as *mut DpaHeader);
    let count = dpa.n_item_count.max(0) as usize;
    let insert_at = (index as usize).min(count);
    if !dpa_ensure_capacity(dpa, count + 1) {
        return -1;
    }
    if insert_at < count {
        dpa.storage.copy_within(insert_at..count, insert_at + 1);
    }
    dpa.storage[insert_at] = p;
    dpa.n_item_count = (count + 1) as i32;
    insert_at as i32
}

pub unsafe extern "win64" fn DPA_SetPtr(hdpa: *mut c_void, index: i32, p: *mut c_void) -> BOOL {
    if hdpa.is_null() || index < 0 {
        return FALSE;
    }
    let dpa = &mut *(hdpa as *mut DpaHeader);
    let idx = index as usize;
    if idx >= dpa.n_item_count.max(0) as usize {
        if !dpa_ensure_capacity(dpa, idx + 1) {
            return FALSE;
        }
        let old_count = dpa.n_item_count.max(0) as usize;
        for slot in &mut dpa.storage[old_count..idx] {
            *slot = std::ptr::null_mut();
        }
        dpa.n_item_count = (idx + 1) as i32;
    }
    dpa.storage[idx] = p;
    TRUE
}

pub unsafe extern "win64" fn DPA_DeletePtr(hdpa: *mut c_void, index: i32) -> *mut c_void {
    if hdpa.is_null() || index < 0 {
        return std::ptr::null_mut();
    }
    let dpa = &mut *(hdpa as *mut DpaHeader);
    let count = dpa.n_item_count.max(0) as usize;
    let idx = index as usize;
    if idx >= count {
        return std::ptr::null_mut();
    }
    let removed = dpa.storage[idx];
    if idx + 1 < count {
        dpa.storage.copy_within(idx + 1..count, idx);
    }
    dpa.storage[count - 1] = std::ptr::null_mut();
    dpa.n_item_count = (count - 1) as i32;
    removed
}

pub unsafe extern "win64" fn DPA_DeleteAllPtrs(hdpa: *mut c_void) -> BOOL {
    if hdpa.is_null() {
        return FALSE;
    }
    let dpa = &mut *(hdpa as *mut DpaHeader);
    dpa.n_item_count = 0;
    dpa.n_max_count = 0;
    dpa.storage.clear();
    dpa.ptrs = std::ptr::null_mut();
    TRUE
}

unsafe fn dpa_cmp(pfn: usize, a: *mut c_void, b: *mut c_void, lparam: LPARAM) -> i32 {
    crate::call_guest8(pfn, a as u64, b as u64, lparam as u64, 0, 0, 0, 0, 0) as i32
}

pub unsafe extern "win64" fn DPA_Sort(
    hdpa: *mut c_void,
    pfn_compare: usize,
    lparam: LPARAM,
) -> BOOL {
    if hdpa.is_null() || pfn_compare == 0 {
        return FALSE;
    }
    let mut items = {
        let dpa = &*(hdpa as *const DpaHeader);
        let count = dpa.n_item_count.max(0) as usize;
        if count <= 1 {
            return TRUE;
        }
        dpa.storage[..count].to_vec()
    };
    let count = items.len();
    // Stable merge sort with no borrows or locks held during guest callback invocation.
    let mut buf = vec![std::ptr::null_mut(); count];
    let mut width = 1usize;
    while width < count {
        let mut left = 0usize;
        while left < count {
            let mid = (left + width).min(count);
            let right = (left + 2 * width).min(count);
            let (mut i, mut j, mut k) = (left, mid, left);
            while i < mid && j < right {
                if dpa_cmp(pfn_compare, items[i], items[j], lparam) <= 0 {
                    buf[k] = items[i];
                    i += 1;
                } else {
                    buf[k] = items[j];
                    j += 1;
                }
                k += 1;
            }
            while i < mid {
                buf[k] = items[i];
                i += 1;
                k += 1;
            }
            while j < right {
                buf[k] = items[j];
                j += 1;
                k += 1;
            }
            items[left..right].copy_from_slice(&buf[left..right]);
            left += 2 * width;
        }
        width *= 2;
    }
    let dpa = &mut *(hdpa as *mut DpaHeader);
    let write_len = count.min(dpa.n_item_count.max(0) as usize);
    dpa.storage[..write_len].copy_from_slice(&items[..write_len]);
    TRUE
}

pub unsafe extern "win64" fn DPA_Search(
    hdpa: *mut c_void,
    p_find: *mut c_void,
    start: i32,
    pfn_compare: usize,
    lparam: LPARAM,
    options: u32,
) -> i32 {
    if hdpa.is_null() || pfn_compare == 0 {
        return -1;
    }
    let snapshot = {
        let dpa = &*(hdpa as *const DpaHeader);
        let count = dpa.n_item_count.max(0) as usize;
        dpa.storage[..count].to_vec()
    };
    let count = snapshot.len();
    if (options & DPAS_SORTED) != 0 {
        let mut lo = 0usize;
        let mut hi = count;
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            let cmp = dpa_cmp(pfn_compare, p_find, snapshot[mid], lparam);
            if cmp < 0 {
                hi = mid;
            } else if cmp > 0 {
                lo = mid + 1;
            } else {
                if (options & DPAS_INSERTBEFORE) != 0 {
                    let mut m = mid;
                    while m > 0 && dpa_cmp(pfn_compare, p_find, snapshot[m - 1], lparam) == 0 {
                        m -= 1;
                    }
                    return m as i32;
                }
                if (options & DPAS_INSERTAFTER) != 0 {
                    let mut m = mid;
                    while m + 1 < count
                        && dpa_cmp(pfn_compare, p_find, snapshot[m + 1], lparam) == 0
                    {
                        m += 1;
                    }
                    return (m + 1) as i32;
                }
                return mid as i32;
            }
        }
        if (options & (DPAS_INSERTBEFORE | DPAS_INSERTAFTER)) != 0 {
            lo as i32
        } else {
            -1
        }
    } else {
        let begin = start.max(0) as usize;
        for (i, &item) in snapshot.iter().enumerate().skip(begin) {
            if dpa_cmp(pfn_compare, p_find, item, lparam) == 0 {
                return i as i32;
            }
        }
        -1
    }
}

pub unsafe extern "win64" fn DPA_EnumCallback(hdpa: *mut c_void, cb: usize, data: *mut c_void) {
    if hdpa.is_null() || cb == 0 {
        return;
    }
    let snapshot = {
        let dpa = &*(hdpa as *const DpaHeader);
        let count = dpa.n_item_count.max(0) as usize;
        dpa.storage[..count].to_vec()
    };
    for p in snapshot {
        let cont = crate::call_guest8(cb, p as u64, data as u64, 0, 0, 0, 0, 0, 0) as i32;
        if cont == 0 {
            break;
        }
    }
}

pub unsafe extern "win64" fn DPA_DestroyCallback(
    hdpa: *mut c_void,
    cb: usize,
    data: *mut c_void,
) {
    if hdpa.is_null() {
        return;
    }
    if cb != 0 {
        DPA_EnumCallback(hdpa, cb, data);
    }
    let _ = DPA_Destroy(hdpa);
}

pub unsafe extern "win64" fn DPA_Merge(
    hdpa_dest: *mut c_void,
    hdpa_src: *mut c_void,
    flags: u32,
    pfn_compare: usize,
    pfn_merge: usize,
    lparam: LPARAM,
) -> BOOL {
    if hdpa_dest.is_null() || hdpa_src.is_null() || pfn_compare == 0 || pfn_merge == 0 {
        return FALSE;
    }
    if (flags & DPAM_SORTED) == 0 {
        let _ = DPA_Sort(hdpa_dest, pfn_compare, lparam);
        let _ = DPA_Sort(hdpa_src, pfn_compare, lparam);
    }
    let dst_items = {
        let dst = &*(hdpa_dest as *const DpaHeader);
        dst.storage[..(dst.n_item_count.max(0) as usize)].to_vec()
    };
    let src_items = {
        let src = &*(hdpa_src as *const DpaHeader);
        src.storage[..(src.n_item_count.max(0) as usize)].to_vec()
    };
    let mut rev_out = Vec::with_capacity(dst_items.len() + src_items.len());
    let mut i = dst_items.len() as isize - 1;
    let mut j = src_items.len() as isize - 1;
    while i >= 0 && j >= 0 {
        let pd = dst_items[i as usize];
        let ps = src_items[j as usize];
        let cmp = dpa_cmp(pfn_compare, pd, ps, lparam);
        if cmp == 0 {
            let kept = if (flags & DPAM_NORMAL) != 0 {
                crate::call_guest8(
                    pfn_merge,
                    DPAMM_MERGE as u64,
                    pd as u64,
                    ps as u64,
                    lparam as u64,
                    0,
                    0,
                    0,
                    0,
                ) as *mut c_void
            } else {
                pd
            };
            rev_out.push(kept);
            i -= 1;
            j -= 1;
        } else if cmp > 0 {
            if (flags & DPAM_INTERSECT) != 0 {
                let _ = crate::call_guest8(
                    pfn_merge,
                    DPAMM_DELETE as u64,
                    pd as u64,
                    0,
                    lparam as u64,
                    0,
                    0,
                    0,
                    0,
                );
            } else {
                rev_out.push(pd);
            }
            i -= 1;
        } else {
            if (flags & DPAM_UNION) != 0 {
                let inserted = crate::call_guest8(
                    pfn_merge,
                    DPAMM_INSERT as u64,
                    ps as u64,
                    0,
                    lparam as u64,
                    0,
                    0,
                    0,
                    0,
                ) as *mut c_void;
                rev_out.push(inserted);
            }
            j -= 1;
        }
    }
    while i >= 0 {
        let pd = dst_items[i as usize];
        if (flags & DPAM_INTERSECT) != 0 {
            let _ = crate::call_guest8(
                pfn_merge,
                DPAMM_DELETE as u64,
                pd as u64,
                0,
                lparam as u64,
                0,
                0,
                0,
                0,
            );
        } else {
            rev_out.push(pd);
        }
        i -= 1;
    }
    while j >= 0 {
        if (flags & DPAM_UNION) != 0 {
            let ps = src_items[j as usize];
            let inserted = crate::call_guest8(
                pfn_merge,
                DPAMM_INSERT as u64,
                ps as u64,
                0,
                lparam as u64,
                0,
                0,
                0,
                0,
            ) as *mut c_void;
            rev_out.push(inserted);
        }
        j -= 1;
    }
    rev_out.reverse();
    let dst = &mut *(hdpa_dest as *mut DpaHeader);
    if !dpa_ensure_capacity(dst, rev_out.len()) {
        return FALSE;
    }
    let new_len = rev_out.len();
    dst.storage[..new_len].copy_from_slice(&rev_out);
    for slot in &mut dst.storage[new_len..] {
        *slot = std::ptr::null_mut();
    }
    dst.n_item_count = new_len as i32;
    TRUE
}

pub unsafe extern "win64" fn DPA_GetSize(hdpa: *mut c_void) -> u64 {
    if hdpa.is_null() {
        return 0;
    }
    let dpa = &*(hdpa as *const DpaHeader);
    (std::mem::size_of::<DpaHeader>() + dpa.storage.len() * std::mem::size_of::<*mut c_void>())
        as u64
}

// Both common-control versions share DPA storage and stream encoding.
// @exports DPA_LoadStream DPA_SaveStream
pub use super::comctl32::{DPA_LoadStream, DPA_SaveStream};

// ---------------------------------------------------------------------------
// ImageList_* & IImageList / IImageList2 COM
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct ImageSlot {
    hbm_image: usize,
    hbm_mask: usize,
    orig_size: Option<(i32, i32)>,
}

struct ImageListState {
    cx: i32,
    cy: i32,
    storage: ImageStorage,
    flags: u32,
    bk_color: u32,
    overlays: [i32; 15],
    images: Vec<ImageSlot>,
    callback: usize,
}

struct ImageListObj {
    state: Mutex<ImageListState>,
}

// A merged cursor changes the displayed HIMAGELIST, and an external
// IImageList reference can keep an ended drag's images alive. Track the
// operation itself so SHELL32 cannot move or end a replacement drag.
#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) struct DragToken(usize);

impl DragToken {
    pub(super) fn is_active(self) -> bool {
        drag_state().lock().unwrap_or_else(|e| e.into_inner())
            .as_ref().is_some_and(|drag| drag.token == self)
    }
}

struct DragState {
    token: DragToken,
    himl: usize,
    base: usize,
    background: usize,
    x_hot: i32,
    y_hot: i32,
    x_pos: i32,
    y_pos: i32,
    visible: bool,
    hwnd_lock: usize,
}

fn drag_state() -> &'static Mutex<Option<DragState>> {
    static D: OnceLock<Mutex<Option<DragState>>> = OnceLock::new();
    D.get_or_init(|| Mutex::new(None))
}

fn live_imagelists() -> &'static Mutex<HashSet<usize>> {
    static S: OnceLock<Mutex<HashSet<usize>>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(HashSet::new()))
}

fn imagelist_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 44]> = OnceLock::new();
    com::register_vtable_once(&VTBL, || {
        [
            // IUnknown (0..=2)
            iml_qi as *const () as usize,
            com_add_ref::<ImageListObj> as *const () as usize,
            iml_release as *const () as usize,
            // IImageList (3..=31)
            iml_add as *const () as usize,
            iml_replace_icon as *const () as usize,
            iml_set_overlay_image as *const () as usize,
            iml_replace as *const () as usize,
            iml_add_masked as *const () as usize,
            iml_draw as *const () as usize,
            iml_remove as *const () as usize,
            iml_get_icon as *const () as usize,
            iml_get_image_info as *const () as usize,
            iml_copy as *const () as usize,
            iml_merge as *const () as usize,
            iml_clone as *const () as usize,
            iml_get_image_rect as *const () as usize,
            iml_get_icon_size as *const () as usize,
            iml_set_icon_size as *const () as usize,
            iml_get_image_count as *const () as usize,
            iml_set_image_count as *const () as usize,
            iml_set_bk_color as *const () as usize,
            iml_get_bk_color as *const () as usize,
            iml_begin_drag as *const () as usize,
            iml_end_drag as *const () as usize,
            iml_drag_enter as *const () as usize,
            iml_drag_leave as *const () as usize,
            iml_drag_move as *const () as usize,
            iml_set_drag_cursor_image as *const () as usize,
            iml_drag_show_nolock as *const () as usize,
            iml_get_drag_image as *const () as usize,
            iml_get_item_flags as *const () as usize,
            iml_get_overlay_image as *const () as usize,
            // IImageList2 (32..=43)
            iml_resize as *const () as usize,
            iml_get_original_size as *const () as usize,
            iml_set_original_size as *const () as usize,
            iml_set_callback as *const () as usize,
            iml_get_callback as *const () as usize,
            iml_force_image_present as *const () as usize,
            iml_discard_images as *const () as usize,
            iml_preload_images as *const () as usize,
            iml_get_statistics as *const () as usize,
            iml_initialize as *const () as usize,
            iml_replace2 as *const () as usize,
            iml_replace_from_image_list as *const () as usize,
        ]
    })
}

unsafe extern "win64" fn iml_qi(
    this: *mut ComObj<ImageListObj>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IImageList, IID_IImageList2])
}

unsafe extern "win64" fn iml_release(this: *mut ComObj<ImageListObj>) -> u32 {
    if this.is_null() {
        return 0;
    }
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        live_imagelists()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&(this as usize));
        let boxed = Box::from_raw(this);
        let (slots, callback) = {
            let mut st = boxed
                .inner
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            (
                std::mem::take(&mut st.images),
                std::mem::replace(&mut st.callback, 0),
            )
        };
        if callback != 0 {
            com::com_call_release(callback as *mut c_void);
        }
        for slot in slots {
            if slot.hbm_image != 0 {
                let _ = gdi32::DeleteObject(slot.hbm_image);
            }
            if slot.hbm_mask != 0 {
                let _ = gdi32::DeleteObject(slot.hbm_mask);
            }
        }
        0
    } else {
        prev - 1
    }
}

unsafe extern "win64" fn iml_add(
    this: *mut ComObj<ImageListObj>,
    hbm_image: usize,
    hbm_mask: usize,
    pi: *mut i32,
) -> HRESULT {
    let idx = ImageList_Add(this as *mut c_void, hbm_image, hbm_mask);
    if !pi.is_null() {
        std::ptr::write_unaligned(pi, idx);
    }
    if idx >= 0 { S_OK } else { E_FAIL }
}

unsafe extern "win64" fn iml_replace_icon(
    this: *mut ComObj<ImageListObj>,
    i: i32,
    hicon: usize,
    pi: *mut i32,
) -> HRESULT {
    let idx = ImageList_ReplaceIcon(this as *mut c_void, i, hicon);
    if !pi.is_null() {
        std::ptr::write_unaligned(pi, idx);
    }
    if idx >= 0 { S_OK } else { E_FAIL }
}

unsafe extern "win64" fn iml_set_overlay_image(
    this: *mut ComObj<ImageListObj>,
    i_image: i32,
    i_overlay: i32,
) -> HRESULT {
    if ImageList_SetOverlayImage(this as *mut c_void, i_image, i_overlay) != 0 {
        S_OK
    } else {
        E_INVALIDARG
    }
}

unsafe extern "win64" fn iml_replace(
    this: *mut ComObj<ImageListObj>,
    i: i32,
    hbm_image: usize,
    hbm_mask: usize,
) -> HRESULT {
    if ImageList_Replace(this as *mut c_void, i, hbm_image, hbm_mask) != 0 {
        S_OK
    } else {
        E_INVALIDARG
    }
}

unsafe extern "win64" fn iml_add_masked(
    this: *mut ComObj<ImageListObj>,
    hbm_image: usize,
    cr_mask: u32,
    pi: *mut i32,
) -> HRESULT {
    let idx = ImageList_AddMasked(this as *mut c_void, hbm_image, cr_mask);
    if !pi.is_null() {
        std::ptr::write_unaligned(pi, idx);
    }
    if idx >= 0 { S_OK } else { E_FAIL }
}

unsafe extern "win64" fn iml_draw(
    _this: *mut ComObj<ImageListObj>,
    pimldp: *mut ImageListDrawParams,
) -> HRESULT {
    if ImageList_DrawIndirect(pimldp) != 0 {
        S_OK
    } else {
        E_INVALIDARG
    }
}

unsafe extern "win64" fn iml_remove(this: *mut ComObj<ImageListObj>, i: i32) -> HRESULT {
    if ImageList_Remove(this as *mut c_void, i) != 0 {
        S_OK
    } else {
        E_INVALIDARG
    }
}

unsafe extern "win64" fn iml_get_icon(
    this: *mut ComObj<ImageListObj>,
    i: i32,
    flags: u32,
    picon: *mut usize,
) -> HRESULT {
    // Wine 12 ImageListImpl_GetIcon publishes only a successful HICON.
    if picon.is_null() {
        return E_FAIL;
    }
    if !image_output(picon) {
        return E_POINTER;
    }
    let h = ImageList_GetIcon(this as *mut c_void, i, flags);
    if h == 0 {
        return E_FAIL;
    }
    if !image_output(picon) {
        cursor::DestroyIcon(h);
        return E_POINTER;
    }
    picon.write_unaligned(h);
    S_OK
}

unsafe extern "win64" fn iml_get_image_info(
    this: *mut ComObj<ImageListObj>,
    i: i32,
    info: *mut ImageInfo,
) -> HRESULT {
    if ImageList_GetImageInfo(this as *mut c_void, i, info) != 0 {
        S_OK
    } else {
        E_INVALIDARG
    }
}

unsafe extern "win64" fn iml_copy(
    this: *mut ComObj<ImageListObj>,
    i_dst: i32,
    punk_src: *mut c_void,
    i_src: i32,
    u_flags: u32,
) -> HRESULT {
    if ImageList_Copy(this as *mut c_void, i_dst, punk_src, i_src, u_flags) != 0 {
        S_OK
    } else {
        E_INVALIDARG
    }
}

unsafe extern "win64" fn iml_merge(
    this: *mut ComObj<ImageListObj>,
    i1: i32,
    punk2: *mut c_void,
    i2: i32,
    dx: i32,
    dy: i32,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(ppv, std::ptr::null_mut());
    let merged = ImageList_Merge(this as *mut c_void, i1, punk2, i2, dx, dy);
    if merged.is_null() {
        return E_FAIL;
    }
    let hr = HIMAGELIST_QueryInterface(merged, riid, ppv);
    let _ = ImageList_Destroy(merged);
    hr
}

unsafe extern "win64" fn iml_clone(
    this: *mut ComObj<ImageListObj>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(ppv, std::ptr::null_mut());
    let dup = ImageList_Duplicate(this as *mut c_void);
    if dup.is_null() {
        return E_OUTOFMEMORY;
    }
    let hr = HIMAGELIST_QueryInterface(dup, riid, ppv);
    let _ = ImageList_Destroy(dup);
    hr
}

unsafe extern "win64" fn iml_get_image_rect(
    this: *mut ComObj<ImageListObj>,
    i: i32,
    prc: *mut RECT,
) -> HRESULT {
    if ImageList_GetImageRect(this as *mut c_void, i, prc) != 0 {
        S_OK
    } else {
        E_INVALIDARG
    }
}

unsafe extern "win64" fn iml_get_icon_size(
    this: *mut ComObj<ImageListObj>,
    cx: *mut i32,
    cy: *mut i32,
) -> HRESULT {
    if ImageList_GetIconSize(this as *mut c_void, cx, cy) != 0 {
        S_OK
    } else {
        E_INVALIDARG
    }
}

unsafe extern "win64" fn iml_set_icon_size(
    this: *mut ComObj<ImageListObj>,
    cx: i32,
    cy: i32,
) -> HRESULT {
    if ImageList_SetIconSize(this as *mut c_void, cx, cy) != 0 {
        S_OK
    } else {
        E_INVALIDARG
    }
}

unsafe extern "win64" fn iml_get_image_count(
    this: *mut ComObj<ImageListObj>,
    pi: *mut i32,
) -> HRESULT {
    if pi.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(pi, ImageList_GetImageCount(this as *mut c_void));
    S_OK
}

unsafe extern "win64" fn iml_set_image_count(
    this: *mut ComObj<ImageListObj>,
    count: u32,
) -> HRESULT {
    if ImageList_SetImageCount(this as *mut c_void, count) != 0 {
        S_OK
    } else {
        E_INVALIDARG
    }
}

unsafe extern "win64" fn iml_set_bk_color(
    this: *mut ComObj<ImageListObj>,
    clr_bk: u32,
    pclr: *mut u32,
) -> HRESULT {
    let old = ImageList_SetBkColor(this as *mut c_void, clr_bk);
    if !pclr.is_null() {
        std::ptr::write_unaligned(pclr, old);
    }
    S_OK
}

unsafe extern "win64" fn iml_get_bk_color(
    this: *mut ComObj<ImageListObj>,
    pclr: *mut u32,
) -> HRESULT {
    if pclr.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(pclr, ImageList_GetBkColor(this as *mut c_void));
    S_OK
}

unsafe extern "win64" fn iml_begin_drag(
    this: *mut ComObj<ImageListObj>,
    i_track: i32,
    dx_hot: i32,
    dy_hot: i32,
) -> HRESULT {
    if ImageList_BeginDrag(this as *mut c_void, i_track, dx_hot, dy_hot) != 0 {
        S_OK
    } else {
        E_FAIL
    }
}

unsafe extern "win64" fn iml_end_drag(_this: *mut ComObj<ImageListObj>) -> HRESULT {
    ImageList_EndDrag();
    S_OK
}

unsafe extern "win64" fn iml_drag_enter(
    _this: *mut ComObj<ImageListObj>,
    hwnd_lock: HWND,
    x: i32,
    y: i32,
) -> HRESULT {
    if ImageList_DragEnter(hwnd_lock, x, y) != 0 {
        S_OK
    } else {
        E_FAIL
    }
}

unsafe extern "win64" fn iml_drag_leave(
    _this: *mut ComObj<ImageListObj>,
    hwnd_lock: HWND,
) -> HRESULT {
    if ImageList_DragLeave(hwnd_lock) != 0 {
        S_OK
    } else {
        E_FAIL
    }
}

unsafe extern "win64" fn iml_drag_move(
    _this: *mut ComObj<ImageListObj>,
    x: i32,
    y: i32,
) -> HRESULT {
    if ImageList_DragMove(x, y) != 0 {
        S_OK
    } else {
        E_FAIL
    }
}

unsafe extern "win64" fn iml_set_drag_cursor_image(
    _this: *mut ComObj<ImageListObj>,
    punk: *mut c_void,
    i_drag: i32,
    dx: i32,
    dy: i32,
) -> HRESULT {
    if ImageList_SetDragCursorImage(punk, i_drag, dx, dy) != 0 {
        S_OK
    } else {
        E_FAIL
    }
}

unsafe extern "win64" fn iml_drag_show_nolock(
    _this: *mut ComObj<ImageListObj>,
    f_show: BOOL,
) -> HRESULT {
    if ImageList_DragShowNolock(f_show) != 0 {
        S_OK
    } else {
        E_FAIL
    }
}

unsafe extern "win64" fn iml_get_drag_image(
    _this: *mut ComObj<ImageListObj>,
    ppt: *mut POINT,
    ppt_hot: *mut POINT,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(ppv, std::ptr::null_mut());
    let himl = ImageList_GetDragImage(ppt, ppt_hot);
    if himl.is_null() {
        return E_FAIL;
    }
    HIMAGELIST_QueryInterface(himl, riid, ppv)
}

unsafe extern "win64" fn iml_get_item_flags(
    this: *mut ComObj<ImageListObj>,
    i: i32,
    dw_flags: *mut u32,
) -> HRESULT {
    if dw_flags.is_null() {
        return E_POINTER;
    }
    let Some(obj) = imagelist_from_handle(this.cast()) else { return E_INVALIDARG };
    let st = obj.inner.state.lock().unwrap_or_else(|e| e.into_inner());
    let Some(slot) = st.images.get(i as usize) else { return E_INVALIDARG };
    let alpha = if st.flags & 0xfe == 32 {
        let Some(data) = super::comctl32::drawing::pixels(slot.hbm_image, st.cx, st.cy) else {
            return E_FAIL;
        };
        data.iter().any(|p| p[3] != 0)
    } else {
        false
    };
    dw_flags.write_unaligned(alpha as u32); // ILIF_ALPHA
    S_OK
}

unsafe extern "win64" fn iml_get_overlay_image(
    this: *mut ComObj<ImageListObj>,
    i_overlay: i32,
    pi_index: *mut i32,
) -> HRESULT {
    if pi_index.is_null() || !(1..=15).contains(&i_overlay) {
        return E_INVALIDARG;
    }
    let Some(obj) = imagelist_from_handle(this as *mut c_void) else {
        return E_INVALIDARG;
    };
    let st = obj.inner.state.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(pi_index, st.overlays[(i_overlay - 1) as usize]);
    S_OK
}

unsafe extern "win64" fn iml_resize(
    this: *mut ComObj<ImageListObj>,
    x_size: i32,
    y_size: i32,
) -> HRESULT {
    if x_size <= 0 || y_size <= 0 {
        return E_INVALIDARG;
    }
    let Some(obj) = imagelist_from_handle(this as *mut c_void) else {
        return E_INVALIDARG;
    };
    let mut st = obj.inner.state.lock().unwrap_or_else(|e| e.into_inner());
    if !bitmap::valid_size(x_size, y_size, st.images.len()) {
        return E_INVALIDARG;
    }
    let mut resized = Vec::new();
    if resized.try_reserve_exact(st.images.len()).is_err() { return E_OUTOFMEMORY; }
    let table = bitmap::palette(&st.storage, st.flags);
    for slot in &st.images {
        let Some(mut cell) = copy_slot(slot, (x_size, y_size), st.flags, &table) else {
            discard_cells(resized);
            return E_OUTOFMEMORY;
        };
        cell.orig_size = slot.orig_size.or(Some((st.cx, st.cy)));
        resized.push(cell);
    }
    st.cx = x_size;
    st.cy = y_size;
    let old = std::mem::replace(&mut st.images, resized);
    drop(st);
    discard_cells(old);
    S_OK
}

unsafe extern "win64" fn iml_get_original_size(
    this: *mut ComObj<ImageListObj>,
    i_image: i32,
    _dw_flags: u32,
    pcx: *mut i32,
    pcy: *mut i32,
) -> HRESULT {
    if pcx.is_null() || pcy.is_null() {
        return E_POINTER;
    }
    let Some(obj) = imagelist_from_handle(this as *mut c_void) else {
        return E_INVALIDARG;
    };
    let st = obj.inner.state.lock().unwrap_or_else(|e| e.into_inner());
    if i_image < 0 || (i_image as usize) >= st.images.len() {
        return E_INVALIDARG;
    }
    let (cx, cy) = st.images[i_image as usize]
        .orig_size
        .unwrap_or((st.cx, st.cy));
    std::ptr::write_unaligned(pcx, cx);
    std::ptr::write_unaligned(pcy, cy);
    S_OK
}

unsafe extern "win64" fn iml_set_original_size(
    this: *mut ComObj<ImageListObj>,
    i_image: i32,
    cx: i32,
    cy: i32,
) -> HRESULT {
    if i_image < 0 || cx < 0 || cy < 0 {
        return E_INVALIDARG;
    }
    let Some(obj) = imagelist_from_handle(this as *mut c_void) else {
        return E_INVALIDARG;
    };
    let mut st = obj.inner.state.lock().unwrap_or_else(|e| e.into_inner());
    if (i_image as usize) >= st.images.len() {
        return E_INVALIDARG;
    }
    st.images[i_image as usize].orig_size = Some((cx, cy));
    S_OK
}

unsafe extern "win64" fn iml_set_callback(
    this: *mut ComObj<ImageListObj>,
    callback: *mut c_void,
) -> HRESULT {
    let Some(obj) = imagelist_from_handle(this as *mut c_void) else {
        return E_INVALIDARG;
    };
    if !callback.is_null() {
        com::com_call_add_ref(callback);
    }
    let old = {
        let mut st = obj.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::replace(&mut st.callback, callback as usize)
    };
    if old != 0 {
        com::com_call_release(old as *mut c_void);
    }
    S_OK
}

unsafe extern "win64" fn iml_get_callback(
    this: *mut ComObj<ImageListObj>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(ppv, std::ptr::null_mut());
    if riid.is_null() {
        return E_INVALIDARG;
    }
    let Some(obj) = imagelist_from_handle(this as *mut c_void) else {
        return E_INVALIDARG;
    };
    let cb = obj
        .inner
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .callback;
    if cb == 0 {
        return E_NOINTERFACE;
    }
    com::com_call_qi(cb as *mut c_void, riid, ppv)
}

unsafe extern "win64" fn iml_force_image_present(
    this: *mut ComObj<ImageListObj>,
    i_image: i32,
    _dw_flags: u32,
) -> HRESULT {
    let Some(obj) = imagelist_from_handle(this as *mut c_void) else {
        return E_INVALIDARG;
    };
    let st = obj.inner.state.lock().unwrap_or_else(|e| e.into_inner());
    if i_image < 0 || (i_image as usize) >= st.images.len() {
        return E_INVALIDARG;
    }
    S_OK
}

unsafe extern "win64" fn iml_discard_images(
    this: *mut ComObj<ImageListObj>,
    i_first_image: i32,
    i_last_image: i32,
    _dw_flags: u32,
) -> HRESULT {
    if imagelist_from_handle(this as *mut c_void).is_none() {
        return E_INVALIDARG;
    }
    if i_first_image < 0 || (i_last_image != -1 && i_last_image < i_first_image) {
        return E_INVALIDARG;
    }
    S_OK
}

unsafe extern "win64" fn iml_preload_images(
    this: *mut ComObj<ImageListObj>,
    pimldp: *mut ImageListDrawParams,
) -> HRESULT {
    if imagelist_from_handle(this as *mut c_void).is_none() {
        return E_INVALIDARG;
    }
    if pimldp.is_null() {
        return E_POINTER;
    }
    let cb_size = std::ptr::read_unaligned(pimldp as *const u32) as usize;
    if cb_size < IMAGELISTDRAWPARAMS_V3_SIZE {
        return E_INVALIDARG;
    }
    S_OK
}

unsafe extern "win64" fn iml_get_statistics(
    this: *mut ComObj<ImageListObj>,
    pils: *mut ImageListStats,
) -> HRESULT {
    if pils.is_null() {
        return E_POINTER;
    }
    let cb_size = std::ptr::read_unaligned(pils as *const u32) as usize;
    if cb_size != std::mem::size_of::<ImageListStats>() {
        return E_INVALIDARG;
    }
    let Some(obj) = imagelist_from_handle(this as *mut c_void) else {
        return E_INVALIDARG;
    };
    let st = obj.inner.state.lock().unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(
        pils,
        ImageListStats {
            cb_size: std::mem::size_of::<ImageListStats>() as u32,
            c_alloc: st.images.capacity().max(st.images.len()) as i32,
            c_used: st.images.len() as i32,
            c_standby: 0,
        },
    );
    S_OK
}

unsafe extern "win64" fn iml_initialize(
    this: *mut ComObj<ImageListObj>,
    cx: i32,
    cy: i32,
    flags: u32,
    c_initial: i32,
    c_grow: i32,
) -> HRESULT {
    if cx < 0 || cy < 0 || c_initial < 0 {
        return E_INVALIDARG;
    }
    if !bitmap::valid_size(cx, cy, 1) && !((flags & 0xFE) == 0xFE && (cx == 0 || cy == 0)) {
        return E_INVALIDARG;
    }
    let Some(obj) = imagelist_from_handle(this as *mut c_void) else {
        return E_INVALIDARG;
    };
    let old = {
        let mut st = obj.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        st.cx = cx;
        st.cy = cy;
        st.flags = flags;
        st.storage = ImageStorage::new(c_initial, c_grow);
        st.bk_color = CLR_NONE;
        st.overlays = [-1; 15];
        let prev = std::mem::take(&mut st.images);
        st.images.reserve((c_initial as usize).min(1024));
        prev
    };
    for slot in old {
        if slot.hbm_image != 0 {
            let _ = gdi32::DeleteObject(slot.hbm_image);
        }
        if slot.hbm_mask != 0 {
            let _ = gdi32::DeleteObject(slot.hbm_mask);
        }
    }
    S_OK
}

unsafe extern "win64" fn iml_replace2(
    this: *mut ComObj<ImageListObj>,
    i: i32,
    hbm_image: usize,
    hbm_mask: usize,
    _punk: *mut c_void,
    _dw_flags: u32,
) -> HRESULT {
    if ImageList_Replace(this as *mut c_void, i, hbm_image, hbm_mask) != 0 {
        S_OK
    } else {
        E_INVALIDARG
    }
}

unsafe extern "win64" fn iml_replace_from_image_list(
    this: *mut ComObj<ImageListObj>,
    i: i32,
    pil: *mut c_void,
    i_src: i32,
    _punk: *mut c_void,
    _dw_flags: u32,
) -> HRESULT {
    if ImageList_Copy(this.cast(), i, pil, i_src, 0) != FALSE { S_OK } else { E_INVALIDARG }
}

unsafe fn imagelist_from_handle<'a>(himl: *mut c_void) -> Option<&'a ComObj<ImageListObj>> {
    if himl.is_null() {
        return None;
    }
    let valid = live_imagelists()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains(&(himl as usize));
    if !valid {
        return None;
    }
    Some(&*(himl as *const ComObj<ImageListObj>))
}

struct ImageListPin(*mut ComObj<ImageListObj>);

impl ImageListPin {
    fn state(&self) -> std::sync::MutexGuard<'_, ImageListState> {
        let list = unsafe { &*self.0 };
        list.inner.state.lock().unwrap_or_else(|e| e.into_inner())
    }
}

impl Drop for ImageListPin {
    fn drop(&mut self) {
        unsafe { iml_release(self.0); }
    }
}

fn pin_image_lists(handles: &[usize]) -> Option<Vec<ImageListPin>> {
    let mut pins = Vec::with_capacity(handles.len());
    // A final release removes the handle from this set before freeing
    // the object. It may already have decremented its count to zero.
    // Drop the live-set guard before releasing any pins on failure.
    let live = live_imagelists().lock().unwrap_or_else(|e| e.into_inner());
    for &handle in handles {
        if !live.contains(&handle) {
            return None;
        }
        let ptr = handle as *mut ComObj<ImageListObj>;
        let refs = unsafe { &(*ptr).refs };
        refs.fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| {
            if n == 0 { None } else { n.checked_add(1) }
        }).ok()?;
        pins.push(ImageListPin(ptr));
    }
    Some(pins)
}

// Multi-list changes validate and pin every HIMAGELIST before mutation.
// The operation must not acquire other locks or call out to guest code.
fn with_image_lists(
    mut handles: Vec<usize>,
    operation: impl FnOnce(&[usize], &mut [std::sync::MutexGuard<'_, ImageListState>]) -> bool,
) -> bool {
    handles.sort_unstable();
    if handles.is_empty() || handles[0] == 0 || handles.windows(2).any(|p| p[0] == p[1]) {
        return false;
    }
    let Some(pins) = pin_image_lists(&handles) else { return false };
    // Match ImageList_Copy's address order. No live-set lock is held here.
    // The state guards are dropped before any of the pins can be released.
    let mut states: Vec<_> = pins.iter().map(ImageListPin::state).collect();
    operation(&handles, &mut states)
}

// FileIconInit replaces a complete set of system images. Keep HIMAGELIST,
// COM identity and callbacks intact, and never publish a partial refresh.
pub(super) fn swap_image_list_contents<const N: usize>(
    current: &[usize; N],
    prepared: &[usize; N],
) -> bool {
    let all = [current.as_slice(), prepared.as_slice()].concat();
    with_image_lists(all, |handles, states| {
        for (active, staged) in current.iter().zip(prepared) {
            // Both handles occur exactly once in the validated, sorted array.
            let i = handles.partition_point(|h| h < active);
            let j = handles.partition_point(|h| h < staged);
            let (lo, hi) = states.split_at_mut(i.max(j));
            let (left, right) = (&mut *lo[i.min(j)], &mut *hi[0]);
            std::mem::swap(left, right);
            std::mem::swap(&mut left.callback, &mut right.callback);
        }
        true
    })
}

// A system image index names one cell in each of the shell's size lists.
// Stage independent copies before taking any shell locks. A failed commit
// leaves every list unchanged, including its overlay table. The caller
// drops the batch after unlocking the shell cache, since the last release
// of an image list can invoke a registered COM callback.
pub(super) struct ShellIconBatch {
    lists: Vec<ImageListPin>,
    sizes: Vec<(i32, i32)>,
    cells: Vec<ImageSlot>,
}

impl ShellIconBatch {
    const FLAGS: u32 = 0x20 | ILC_MASK; // ILC_COLOR32, no palette.

    pub(super) unsafe fn prepare<const N: usize>(
        handles: &[usize; N],
        icons: [usize; N],
    ) -> Option<Self> {
        let mut pairs = std::array::from_fn::<_, N, _>(|i| (handles[i], icons[i]));
        pairs.sort_unstable_by_key(|p| p.0);
        if N == 0 || pairs.windows(2).any(|p| p[0].0 == p[1].0) {
            return None;
        }
        let lists = pin_image_lists(&pairs.map(|p| p.0))?;
        let mut batch = Self {
            lists,
            sizes: Vec::with_capacity(N),
            cells: Vec::with_capacity(N),
        };
        for (pin, (_, icon)) in batch.lists.iter().zip(pairs) {
            let size = {
                let state = pin.state();
                if state.flags != Self::FLAGS {
                    return None;
                }
                (state.cx, state.cy)
            };
            let mut info = cursor::ICONINFO {
                f_icon: 0, x_hotspot: 0, y_hotspot: 0, hbm_color: 0, hbm_mask: 0,
            };
            if icon == 0 || cursor::GetIconInfo(icon, &mut info) == FALSE {
                return None;
            }
            let source = ImageSlot {
                hbm_image: info.hbm_color,
                hbm_mask: info.hbm_mask,
                orig_size: None,
            };
            let cell = copy_slot(&source, size, Self::FLAGS, &[]);
            discard_cells([source]);
            batch.cells.push(cell?);
            batch.sizes.push(size);
        }
        Some(batch)
    }

    // index == count appends, otherwise the existing cell is replaced.
    // All handle pins are in address order, matching ImageList_Copy.
    pub(super) fn publish(&mut self, count: usize, index: usize, overlay: Option<i32>) -> bool {
        if self.sizes.is_empty() || index > count || overlay.is_some_and(|v| !(1..=15).contains(&v)) {
            return false;
        }
        let mut states: Vec<_> = self.lists.iter().map(ImageListPin::state).collect();
        for (st, &size) in states.iter_mut().zip(&self.sizes) {
            if st.images.len() != count || (st.cx, st.cy) != size || st.flags != Self::FLAGS {
                return false;
            }
            if index == count && (!bitmap::valid_size(st.cx, st.cy, count.saturating_add(1))
                || st.images.try_reserve(1).is_err())
            {
                return false;
            }
        }
        if index == count {
            for (st, cell) in states.iter_mut().zip(self.cells.drain(..)) {
                st.storage.expand(count, 1);
                st.images.push(cell);
            }
        } else {
            for (st, cell) in states.iter_mut().zip(&mut self.cells) {
                std::mem::swap(&mut st.images[index], cell);
            }
        }
        if let Some(slot) = overlay {
            for st in &mut states {
                st.overlays[(slot - 1) as usize] = index as i32;
            }
        }
        self.sizes.clear(); // one commit, even for a replacement
        true
    }
}

impl Drop for ShellIconBatch {
    fn drop(&mut self) {
        // On replacement these are the retired cells. On failure they
        // are unpublished copies. Neither case requires a list lock.
        unsafe { discard_cells(self.cells.drain(..)); }
    }
}

// A shell overlay must refer to the same image index at all five sizes.
pub(super) fn set_overlay_images(lists: &[usize], image: i32, slot: i32) -> bool {
    if !(1..=15).contains(&slot) || image < 0 {
        return false;
    }
    with_image_lists(lists.to_vec(), |_, states| {
        if states.iter().any(|state| image as usize >= state.images.len()) {
            return false;
        }
        for state in states {
            state.overlays[(slot - 1) as usize] = image;
        }
        true
    })
}

// Complete the native snapshot before any potentially reentrant IStream call.
pub(super) unsafe fn image_stream_snapshot(himl: *mut c_void) -> Option<Snapshot> {
    let obj = imagelist_from_handle(himl)?;
    let st = obj.inner.state.lock().unwrap_or_else(|e| e.into_inner());
    Some(Snapshot {
        cx: st.cx,
        cy: st.cy,
        flags: st.flags,
        bk: st.bk_color,
        overlays: st.overlays[..4].try_into().ok()?,
        storage: st.storage.clone(),
        cells: st.images.iter().map(|s| (s.hbm_image, s.hbm_mask)).collect(),
    })
}

pub(super) unsafe fn restore_image_storage(himl: *mut c_void, storage: ImageStorage) -> bool {
    let Some(obj) = imagelist_from_handle(himl) else { return false };
    let mut st = obj.inner.state.lock().unwrap_or_else(|e| e.into_inner());
    st.storage = storage;
    true
}

unsafe fn create_cell_bitmap(cx: i32, cy: i32) -> usize {
    let dc = gdi32::CreateCompatibleDC(0);
    let bmp = gdi32::CreateCompatibleBitmap(dc, cx.max(1), cy.max(1));
    let _ = gdi32::DeleteDC(dc);
    bmp
}

unsafe fn copy_slot(
    src: &ImageSlot,
    size: (i32, i32),
    flags: u32,
    palette: &[[u8; 4]],
) -> Option<ImageSlot> {
    let (hbm_image, hbm_mask) =
        bitmap::copy_cell(src.hbm_image, src.hbm_mask, size, flags, palette)?;
    Some(ImageSlot { hbm_image, hbm_mask, orig_size: src.orig_size })
}

pub unsafe extern "win64" fn ImageList_Create(
    cx: i32,
    cy: i32,
    flags: u32,
    c_initial: i32,
    c_grow: i32,
) -> *mut c_void {
    if !bitmap::valid_size(cx, cy, 1) || c_initial < 0 {
        return std::ptr::null_mut();
    }
    let obj = ComObj::new(
        imagelist_vtbl(),
        ImageListObj {
            state: Mutex::new(ImageListState {
                cx,
                cy,
                storage: ImageStorage::new(c_initial, c_grow),
                flags,
                bk_color: CLR_NONE,
                overlays: [-1; 15],
                images: Vec::with_capacity((c_initial as usize).min(1024)),
                callback: 0,
            }),
        },
    );
    live_imagelists()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(obj as usize);
    obj as *mut c_void
}

pub unsafe extern "win64" fn ImageList_Destroy(himl: *mut c_void) -> BOOL {
    if himl.is_null() {
        return TRUE;
    }
    let valid = live_imagelists()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains(&(himl as usize));
    if !valid {
        return FALSE;
    }
    let _ = iml_release(himl as *mut ComObj<ImageListObj>);
    TRUE
}

pub unsafe extern "win64" fn ImageList_GetImageCount(himl: *mut c_void) -> i32 {
    let Some(obj) = imagelist_from_handle(himl) else {
        return 0;
    };
    obj.inner
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .images
        .len() as i32
}

// Keep partially allocated cell batches private until every bitmap is ready.
unsafe fn discard_cells(cells: impl IntoIterator<Item = ImageSlot>) {
    for slot in cells {
        if slot.hbm_image != 0 {
            gdi32::DeleteObject(slot.hbm_image);
        }
        if slot.hbm_mask != 0 {
            gdi32::DeleteObject(slot.hbm_mask);
        }
    }
}

pub unsafe extern "win64" fn ImageList_SetImageCount(himl: *mut c_void, new_count: u32) -> BOOL {
    let Some(obj) = imagelist_from_handle(himl) else {
        return FALSE;
    };
    let mut st = obj.inner.state.lock().unwrap_or_else(|e| e.into_inner());
    let (cx, cy, has_mask) = (st.cx, st.cy, st.flags & ILC_MASK != 0);
    let target = new_count as usize;
    if !bitmap::valid_size(cx, cy, target) {
        return FALSE;
    }
    let original = st.images.len();
    if st.images.try_reserve(target.saturating_sub(original)).is_err() {
        return FALSE;
    }
    while st.images.len() < target {
        let hbm_image = create_cell_bitmap(cx, cy);
        let hbm_mask = if has_mask { create_cell_bitmap(cx, cy) } else { 0 };
        st.images.push(ImageSlot { hbm_image, hbm_mask, orig_size: None });
        if hbm_image == 0 || (has_mask && hbm_mask == 0) {
            discard_cells(st.images.drain(original..));
            return FALSE;
        }
    }
    discard_cells(st.images.drain(target..));
    st.storage.max = target + 1;
    TRUE
}

unsafe fn add_strip(
    himl: *mut c_void,
    hbm_image: usize,
    hbm_mask: usize,
    key: Option<u32>,
) -> Option<i32> {
    let obj = imagelist_from_handle(himl)?;
    let mut st = obj.inner.state.lock().unwrap_or_else(|e| e.into_inner());
    let (cx, cy, flags) = (st.cx, st.cy, st.flags);
    if !bitmap::valid_size(cx, cy, 1) {
        return None;
    }
    let mut image = Raster::read(hbm_image)?;
    let count = (image.width / cx) as usize;
    let first = st.images.len();
    if !bitmap::valid_size(cx, cy, first.checked_add(count)?) {
        return None;
    }
    st.images.try_reserve(count).ok()?;
    let mask = if let Some(color) = key {
        Some(image.apply_key(hbm_image, color)?)
    } else if flags & ILC_MASK != 0 && hbm_mask != 0 {
        Some(Raster::read(hbm_mask)?)
    } else {
        None
    };
    let table = bitmap::palette(&st.storage, flags);
    for i in 0..count {
        let Some((hbm_image, hbm_mask)) = image.cell(i, mask.as_ref(), (cx, cy), flags, &table) else {
            discard_cells(st.images.drain(first..));
            return None;
        };
        st.images.push(ImageSlot { hbm_image, hbm_mask, orig_size: None });
    }
    st.storage.expand(first, count);
    Some(first as i32)
}

pub unsafe extern "win64" fn ImageList_Add(
    himl: *mut c_void,
    hbm_image: usize,
    hbm_mask: usize,
) -> i32 {
    add_strip(himl, hbm_image, hbm_mask, None).unwrap_or(-1)
}

pub unsafe extern "win64" fn ImageList_AddMasked(
    himl: *mut c_void,
    hbm_image: usize,
    cr_mask: u32,
) -> i32 {
    add_strip(himl, hbm_image, 0, Some(cr_mask)).unwrap_or(-1)
}

pub unsafe extern "win64" fn ImageList_Replace(
    himl: *mut c_void,
    i: i32,
    hbm_image: usize,
    hbm_mask: usize,
) -> BOOL {
    let Some(obj) = imagelist_from_handle(himl) else {
        return FALSE;
    };
    let mut st = obj.inner.state.lock().unwrap_or_else(|e| e.into_inner());
    if i < 0 || i as usize >= st.images.len() {
        return FALSE;
    }
    let Some(image) = Raster::read(hbm_image) else { return FALSE };
    let mask = if st.flags & ILC_MASK != 0 && hbm_mask != 0 {
        let Some(mask) = Raster::read(hbm_mask) else { return FALSE };
        Some(mask)
    } else {
        None
    };
    let table = bitmap::palette(&st.storage, st.flags);
    let Some((image, mask)) = image.cell(0, mask.as_ref(), (st.cx, st.cy), st.flags, &table) else {
        return FALSE;
    };
    let slot = ImageSlot { hbm_image: image, hbm_mask: mask, orig_size: None };
    let old = std::mem::replace(&mut st.images[i as usize], slot);
    drop(st);
    discard_cells([old]);
    TRUE
}

pub unsafe extern "win64" fn ImageList_ReplaceIcon(
    himl: *mut c_void,
    i: i32,
    hicon: usize,
) -> i32 {
    let Some(obj) = imagelist_from_handle(himl) else {
        return -1;
    };
    let mut ii = cursor::ICONINFO {
        f_icon: 0,
        x_hotspot: 0,
        y_hotspot: 0,
        hbm_mask: 0,
        hbm_color: 0,
    };
    if hicon == 0 || cursor::GetIconInfo(hicon, &mut ii) == FALSE {
        return -1;
    }
    let mut st = obj.inner.state.lock().unwrap_or_else(|e| e.into_inner());
    let source = ImageSlot { hbm_image: ii.hbm_color, hbm_mask: ii.hbm_mask, orig_size: None };
    let append = i == -1;
    let valid = if append {
        bitmap::valid_size(st.cx, st.cy, st.images.len() + 1) && st.images.try_reserve(1).is_ok()
    } else {
        i >= 0 && (i as usize) < st.images.len()
    };
    let slot = if valid {
        let table = bitmap::palette(&st.storage, st.flags);
        copy_slot(&source, (st.cx, st.cy), st.flags, &table)
    } else {
        None
    };
    discard_cells([source]);
    let Some(slot) = slot else { return -1 };
    if append {
        let index = st.images.len();
        st.storage.expand(index, 1);
        st.images.push(slot);
        index as i32
    } else {
        let old = std::mem::replace(&mut st.images[i as usize], slot);
        drop(st);
        discard_cells([old]);
        i
    }
}

pub unsafe extern "win64" fn ImageList_AddIcon(himl: *mut c_void, hicon: usize) -> i32 {
    ImageList_ReplaceIcon(himl, -1, hicon)
}

pub unsafe extern "win64" fn ImageList_Remove(himl: *mut c_void, i: i32) -> BOOL {
    let Some(obj) = imagelist_from_handle(himl) else {
        return FALSE;
    };
    let removed = {
        let mut st = obj.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        if i == -1 {
            if !st.images.is_empty() {
                st.storage.max = st.storage.grow as usize;
                st.overlays = [-1; 15];
            }
            std::mem::take(&mut st.images)
        } else if i >= 0 && (i as usize) < st.images.len() {
            vec![st.images.remove(i as usize)]
        } else {
            return FALSE;
        }
    };
    for slot in removed {
        if slot.hbm_image != 0 {
            let _ = gdi32::DeleteObject(slot.hbm_image);
        }
        if slot.hbm_mask != 0 {
            let _ = gdi32::DeleteObject(slot.hbm_mask);
        }
    }
    TRUE
}

unsafe fn image_output<T>(value: *mut T) -> bool {
    !value.is_null()
        && crate::kernel32::memory::IsBadWritePtr(value.cast(), std::mem::size_of::<T>()) == FALSE
}

pub unsafe extern "win64" fn ImageList_GetIconSize(
    himl: *mut c_void,
    cx: *mut i32,
    cy: *mut i32,
) -> BOOL {
    if (!cx.is_null() && !image_output(cx)) || (!cy.is_null() && !image_output(cy)) {
        return FALSE;
    }
    let Some(obj) = imagelist_from_handle(himl) else {
        return FALSE;
    };
    let st = obj.inner.state.lock().unwrap_or_else(|e| e.into_inner());
    if !cx.is_null() {
        std::ptr::write_unaligned(cx, st.cx);
    }
    if !cy.is_null() {
        std::ptr::write_unaligned(cy, st.cy);
    }
    TRUE
}

pub unsafe extern "win64" fn ImageList_SetIconSize(himl: *mut c_void, cx: i32, cy: i32) -> BOOL {
    if !bitmap::valid_size(cx, cy, 1) {
        return FALSE;
    }
    let Some(obj) = imagelist_from_handle(himl) else {
        return FALSE;
    };
    let old = {
        let mut st = obj.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        st.cx = cx;
        st.cy = cy;
        st.storage.max = st.storage.initial + 1;
        st.overlays = [-1; 15];
        std::mem::take(&mut st.images)
    };
    for slot in old {
        if slot.hbm_image != 0 {
            let _ = gdi32::DeleteObject(slot.hbm_image);
        }
        if slot.hbm_mask != 0 {
            let _ = gdi32::DeleteObject(slot.hbm_mask);
        }
    }
    TRUE
}

pub unsafe extern "win64" fn ImageList_GetBkColor(himl: *mut c_void) -> u32 {
    let Some(obj) = imagelist_from_handle(himl) else {
        return CLR_NONE;
    };
    obj.inner
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .bk_color
}

pub unsafe extern "win64" fn ImageList_SetBkColor(himl: *mut c_void, clr_bk: u32) -> u32 {
    let Some(obj) = imagelist_from_handle(himl) else {
        return CLR_NONE;
    };
    let mut st = obj.inner.state.lock().unwrap_or_else(|e| e.into_inner());
    let prev = st.bk_color;
    st.bk_color = if clr_bk == CLR_DEFAULT { CLR_NONE } else { clr_bk };
    prev
}

pub unsafe extern "win64" fn ImageList_GetFlags(himl: *mut c_void) -> u32 {
    let Some(obj) = imagelist_from_handle(himl) else {
        return 0;
    };
    obj.inner
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .flags
}

pub unsafe extern "win64" fn ImageList_SetFlags(himl: *mut c_void, flags: u32) -> BOOL {
    let Some(obj) = imagelist_from_handle(himl) else {
        return FALSE;
    };
    let old = {
        let mut st = obj.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        st.flags = flags;
        st.storage.max = st.storage.initial + 1;
        st.storage.palette.clear();
        st.overlays = [-1; 15];
        std::mem::take(&mut st.images)
    };
    for slot in old {
        if slot.hbm_image != 0 {
            let _ = gdi32::DeleteObject(slot.hbm_image);
        }
        if slot.hbm_mask != 0 {
            let _ = gdi32::DeleteObject(slot.hbm_mask);
        }
    }
    TRUE
}

pub unsafe extern "win64" fn ImageList_SetOverlayImage(
    himl: *mut c_void,
    i_image: i32,
    i_overlay: i32,
) -> BOOL {
    if !(1..=15).contains(&i_overlay) {
        return FALSE;
    }
    let Some(obj) = imagelist_from_handle(himl) else {
        return FALSE;
    };
    let mut st = obj.inner.state.lock().unwrap_or_else(|e| e.into_inner());
    if i_image < 0 || (i_image as usize) >= st.images.len() {
        return FALSE;
    }
    st.overlays[(i_overlay - 1) as usize] = i_image;
    TRUE
}

pub unsafe extern "win64" fn ImageList_Draw(
    himl: *mut c_void,
    i: i32,
    hdc_dst: usize,
    x: i32,
    y: i32,
    f_style: u32,
) -> BOOL {
    ImageList_DrawEx(himl, i, hdc_dst, x, y, 0, 0, CLR_DEFAULT, CLR_DEFAULT, f_style)
}

pub unsafe extern "win64" fn ImageList_DrawIndirect(pimldp: *mut ImageListDrawParams) -> BOOL {
    use crate::kernel32::memory::IsBadReadPtr;
    if pimldp.is_null() || IsBadReadPtr(pimldp.cast(), 4) != FALSE {
        return FALSE;
    }
    let cb_size = std::ptr::read_unaligned(pimldp as *const u32) as usize;
    if cb_size < IMAGELISTDRAWPARAMS_V3_SIZE {
        return FALSE;
    }
    let full = cb_size >= std::mem::size_of::<ImageListDrawParams>();
    let expected = if full {
        std::mem::size_of::<ImageListDrawParams>()
    } else {
        IMAGELISTDRAWPARAMS_V3_SIZE
    };
    if IsBadReadPtr(pimldp.cast(), expected) != FALSE {
        return FALSE;
    }
    let p = if full {
        pimldp.read_unaligned()
    } else {
        let v1 = pimldp.cast::<ImageListDrawParamsV1>().read_unaligned();
        ImageListDrawParams {
            cb_size: v1.cb_size,
            himl: v1.himl,
            i: v1.i,
            hdc_dst: v1.hdc_dst,
            x: v1.x,
            y: v1.y,
            cx: v1.cx,
            cy: v1.cy,
            x_bitmap: v1.x_bitmap,
            y_bitmap: v1.y_bitmap,
            rgb_bk: v1.rgb_bk,
            rgb_fg: v1.rgb_fg,
            f_style: v1.f_style,
            dw_rop: v1.dw_rop,
            f_state: 0,
            frame: 0,
            cr_effect: 0,
        }
    };
    // A cell can be replaced while drawing, even with a live list pin.
    // Copy both planes and the overlay under one state lock, then paint
    // without retaining a state guard or any borrowed bitmap handles.
    let Some(pins) = pin_image_lists(&[p.himl as usize]) else { return FALSE };
    let source = {
        let st = pins[0].state();
        let Some(slot) = st.images.get(p.i as usize) else {
            return FALSE;
        };
        let overlay = ((p.f_style >> 8) & 15).checked_sub(1)
            .and_then(|i| st.images.get(st.overlays[i as usize] as usize))
            .map(|s| (s.hbm_image, s.hbm_mask));
        super::comctl32::drawing::capture(
            p, st.cx, st.cy, st.flags, st.bk_color, (slot.hbm_image, slot.hbm_mask), overlay,
        )
    };
    source.map_or(FALSE, |snapshot| super::comctl32::drawing::draw(snapshot))
}

pub unsafe extern "win64" fn ImageList_Duplicate(himl: *mut c_void) -> *mut c_void {
    let Some(obj) = imagelist_from_handle(himl) else { return std::ptr::null_mut() };
    let src = obj.inner.state.lock().unwrap_or_else(|e| e.into_inner());
    let dup = ImageList_Create(src.cx, src.cy, src.flags, src.images.len() as i32, src.storage.grow as i32);
    let Some(dest) = imagelist_from_handle(dup) else { return std::ptr::null_mut() };
    let mut dst = dest.inner.state.lock().unwrap_or_else(|e| e.into_inner());
    dst.bk_color = src.bk_color;
    dst.overlays = src.overlays;
    dst.storage.palette = src.storage.palette.clone();
    let table = bitmap::palette(&src.storage, src.flags);
    for s in &src.images {
        let Some(slot) = copy_slot(s, (src.cx, src.cy), src.flags, &table) else {
            drop(dst);
            ImageList_Destroy(dup);
            return std::ptr::null_mut();
        };
        dst.images.push(slot);
    }
    dup
}

unsafe fn copy_between(
    dst: &mut ImageListState, i_dst: usize, src: &mut ImageListState, i_src: usize, swap: bool,
) -> BOOL {
    let (Some(from), Some(to)) = (src.images.get(i_src), dst.images.get(i_dst)) else {
        return FALSE;
    };
    let dst_table = bitmap::palette(&dst.storage, dst.flags);
    let Some(new_dst) = copy_slot(from, (dst.cx, dst.cy), dst.flags, &dst_table) else {
        return FALSE;
    };
    if swap {
        let src_table = bitmap::palette(&src.storage, src.flags);
        let Some(new_src) = copy_slot(to, (src.cx, src.cy), src.flags, &src_table) else {
            discard_cells([new_dst]);
            return FALSE;
        };
        discard_cells([std::mem::replace(&mut src.images[i_src], new_src)]);
    }
    discard_cells([std::mem::replace(&mut dst.images[i_dst], new_dst)]);
    TRUE
}

pub unsafe extern "win64" fn ImageList_Copy(
    himl_dst: *mut c_void,
    i_dst: i32,
    himl_src: *mut c_void,
    i_src: i32,
    u_flags: u32,
) -> BOOL {
    let (Some(dst), Some(src)) = (imagelist_from_handle(himl_dst), imagelist_from_handle(himl_src)) else {
        return FALSE;
    };
    let (i_dst, i_src, swap) = (i_dst as usize, i_src as usize, u_flags & 1 != 0);
    if himl_dst == himl_src {
        let mut st = dst.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        if i_src >= st.images.len() || i_dst >= st.images.len() { return FALSE; }
        if swap {
            st.images.swap(i_dst, i_src);
        } else if i_dst != i_src {
            let table = bitmap::palette(&st.storage, st.flags);
            let Some(new) = copy_slot(&st.images[i_src], (st.cx, st.cy), st.flags, &table) else {
                return FALSE;
            };
            discard_cells([std::mem::replace(&mut st.images[i_dst], new)]);
        }
        return TRUE;
    }
    // Opposing copies acquire the same two locks in address order.
    let (first, second) = if himl_dst < himl_src { (&dst, &src) } else { (&src, &dst) };
    let mut first = first.inner.state.lock().unwrap_or_else(|e| e.into_inner());
    let mut second = second.inner.state.lock().unwrap_or_else(|e| e.into_inner());
    if himl_dst < himl_src {
        copy_between(&mut first, i_dst, &mut second, i_src, swap)
    } else {
        copy_between(&mut second, i_dst, &mut first, i_src, swap)
    }
}

pub unsafe extern "win64" fn ImageList_GetImageInfo(
    himl: *mut c_void,
    i: i32,
    info: *mut ImageInfo,
) -> BOOL {
    if !image_output(info) || i < 0 {
        return FALSE;
    }
    let Some(obj) = imagelist_from_handle(himl) else {
        return FALSE;
    };
    let st = obj.inner.state.lock().unwrap_or_else(|e| e.into_inner());
    if (i as usize) >= st.images.len() {
        return FALSE;
    }
    let slot = &st.images[i as usize];
    std::ptr::write_unaligned(
        info,
        ImageInfo {
            hbm_image: slot.hbm_image,
            hbm_mask: slot.hbm_mask,
            unused1: 0,
            unused2: 0,
            rc_image: RECT::new(0, 0, st.cx, st.cy),
        },
    );
    TRUE
}

pub unsafe extern "win64" fn ImageList_GetImageRect(
    himl: *mut c_void,
    i: i32,
    prc: *mut RECT,
) -> BOOL {
    if !image_output(prc) || i < 0 {
        return FALSE;
    }
    let Some(obj) = imagelist_from_handle(himl) else {
        return FALSE;
    };
    let st = obj.inner.state.lock().unwrap_or_else(|e| e.into_inner());
    if (i as usize) >= st.images.len() {
        return FALSE;
    }
    std::ptr::write_unaligned(prc, RECT::new(0, 0, st.cx, st.cy));
    TRUE
}

pub unsafe extern "win64" fn ImageList_GetIcon(
    himl: *mut c_void,
    i: i32,
    flags: u32,
) -> usize {
    if i < 0 {
        return 0;
    }
    // ImageList_GetIcon takes ImageList_Draw style bits, including the
    // one-based overlay slot. Arbitrary ROPs and scaling need DrawIndirect.
    // https://learn.microsoft.com/windows/win32/api/commctrl/nf-commctrl-imagelist_draw
    if flags & !0x1f37 != 0 {
        log::warn!("ImageList_GetIcon: unsupported drawing style {flags:#x}");
        return 0;
    }
    let Some(pins) = pin_image_lists(&[himl as usize]) else { return 0 };
    // Keep the cell bitmaps alive until USER32 owns private copies of
    // both planes. Neither the state guard nor the pin escapes this call.
    let st = pins[0].state();
    let Some(cell) = st.images.get(i as usize) else { return 0 };
    let (cx, cy) = (st.cx, st.cy);
    let overlay = ((flags >> 8) & 15).checked_sub(1)
        .and_then(|slot| st.images.get(st.overlays[slot as usize] as usize))
        .map(|entry| (entry.hbm_image, entry.hbm_mask));
    let styled = overlay.is_some() || (cell.hbm_mask != 0 && flags & 0x36 != 0);
    let (color, mask) = if styled {
        let Some(result) = super::comctl32::drawing::styled_icon_planes(
            (cx, cy), st.flags, flags, (cell.hbm_image, cell.hbm_mask), overlay,
        ) else { return 0 };
        result
    } else {
        // Keep the exact original mask, including fully transparent cells.
        let Some(mask) = bitmap::icon_mask(cx, cy, cell.hbm_mask) else { return 0 };
        (cell.hbm_image, mask)
    };
    let ii = cursor::ICONINFO {
        f_icon: TRUE,
        x_hotspot: (cx / 2).max(0) as u32,
        y_hotspot: (cy / 2).max(0) as u32,
        hbm_mask: mask,
        hbm_color: color,
    };
    let icon = cursor::CreateIconIndirect(&ii);
    gdi32::DeleteObject(mask);
    if styled {
        gdi32::DeleteObject(color);
    }
    icon
}

pub unsafe extern "win64" fn ImageList_Merge(
    himl1: *mut c_void,
    i1: i32,
    himl2: *mut c_void,
    i2: i32,
    dx: i32,
    dy: i32,
) -> *mut c_void {
    let (Some(o1), Some(o2)) = (imagelist_from_handle(himl1), imagelist_from_handle(himl2)) else {
        return std::ptr::null_mut();
    };
    let layer = |state: &ImageListState, index: i32| bitmap::Layer {
        size: (state.cx, state.cy),
        cell: state.images.get(index as usize).map(|cell| (cell.hbm_image, cell.hbm_mask)),
    };
    let (first, flags1) = {
        let st = o1.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        (layer(&st, i1), st.flags)
    };
    let (second, flags2) = {
        let st = o2.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        (layer(&st, i2), st.flags)
    };
    let Some((cx, cy, hbm_image, hbm_mask)) = bitmap::merge(first, second, dx, dy) else {
        return std::ptr::null_mut();
    };
    let mut depth = flags1.max(flags2) & 0xfe;
    if depth == 0xfe && flags1 & 0xfe == 16 { depth = 16; }
    let merged = ImageList_Create(cx, cy, depth | ILC_MASK, 1, 1);
    let slot = ImageSlot { hbm_image, hbm_mask, orig_size: None };
    let Some(obj) = imagelist_from_handle(merged) else {
        discard_cells([slot]);
        return std::ptr::null_mut();
    };
    obj.inner.state.lock().unwrap_or_else(|e| e.into_inner()).images.push(slot);
    merged
}

pub unsafe extern "win64" fn ImageList_BeginDrag(
    himl: *mut c_void,
    i_track: i32,
    dx_hot: i32,
    dy_hot: i32,
) -> BOOL {
    BOOL::from(begin_drag(himl, i_track, dx_hot, dy_hot).is_some())
}

pub(super) unsafe fn begin_drag(
    himl: *mut c_void,
    i_track: i32,
    dx_hot: i32,
    dy_hot: i32,
) -> Option<DragToken> {
    static NEXT: AtomicUsize = AtomicUsize::new(1);
    // Pin before taking the drag lock. Dropping the last reference may
    // invoke an IImageList callback's Release, which can start another drag.
    let source = pin_image_lists(&[himl as usize])?;
    let mut drag = drag_state().lock().unwrap_or_else(|e| e.into_inner());
    if drag.is_some() { return None; }
    let (slot, cx, cy, flags, table) = {
        let st = source[0].state();
        let Some(source) = st.images.get(i_track as usize) else { return None };
        let table = bitmap::palette(&st.storage, st.flags);
        let Some(slot) = copy_slot(source, (st.cx, st.cy), st.flags, &table) else { return None };
        (slot, st.cx, st.cy, st.flags, table)
    };
    let copy = ImageList_Create(cx, cy, flags, 1, 1);
    let Some(obj) = imagelist_from_handle(copy) else {
        discard_cells([slot]);
        return None;
    };
    {
        let mut st = obj.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        st.storage.palette = table;
        st.images.push(slot);
    }
    let token = DragToken(NEXT.fetch_add(1, Ordering::Relaxed));
    *drag = Some(DragState {
        token, himl: copy as usize, base: copy as usize, background: 0,
        x_hot: dx_hot, y_hot: dy_hot, x_pos: 0, y_pos: 0, visible: false, hwnd_lock: 0,
    });
    Some(token)
}

impl DragState {
    unsafe fn show(&mut self, visible: bool) -> BOOL {
        if visible == self.visible { return FALSE; }
        let Some(x) = self.x_pos.checked_sub(self.x_hot) else { return FALSE };
        let Some(y) = self.y_pos.checked_sub(self.y_hot) else { return FALSE };
        let (mut cx, mut cy) = (0, 0);
        let list = self.himl as *mut c_void;
        if ImageList_GetIconSize(list, &mut cx, &mut cy) == FALSE {
            return FALSE;
        }
        let hwnd = self.hwnd_lock as HWND;
        let dc = window::GetWindowDC(hwnd);
        if dc == 0 { return FALSE; }
        let memory = gdi32::CreateCompatibleDC(dc);
        if self.background == 0 {
            self.background = gdi32::CreateCompatibleBitmap(dc, cx, cy);
        }
        let previous = gdi32::SelectObject(memory, self.background);
        let result = if self.background == 0 || gdi32::GetCurrentObject(memory, 7) != self.background {
            FALSE
        } else if visible {
            if gdi32::BitBlt(memory, 0, 0, cx, cy, dc, x, y, SRCCOPY) == FALSE {
                FALSE
            } else {
                // Wine ImageList_InternalDragDraw uses ILS_ALPHA with a frame of 192.
                let mut params = ImageListDrawParams {
                    cb_size: std::mem::size_of::<ImageListDrawParams>() as u32,
                    himl: list, i: 0, hdc_dst: dc, x, y, cx, cy, x_bitmap: 0, y_bitmap: 0,
                    rgb_bk: CLR_DEFAULT, rgb_fg: CLR_DEFAULT, f_style: 0, dw_rop: SRCCOPY,
                    f_state: 8, frame: 192, cr_effect: 0,
                };
                ImageList_DrawIndirect(&mut params)
            }
        } else {
            gdi32::BitBlt(dc, x, y, cx, cy, memory, 0, 0, SRCCOPY)
        };
        gdi32::SelectObject(memory, previous);
        gdi32::DeleteDC(memory);
        window::ReleaseDC(hwnd, dc);
        if result != FALSE {
            self.visible = visible;
        }
        result
    }
}

pub unsafe extern "win64" fn ImageList_EndDrag() {
    end_drag(None);
}

pub(super) unsafe fn end_drag(owner: Option<DragToken>) -> BOOL {
    let drag = {
        let mut guard = drag_state().lock().unwrap_or_else(|e| e.into_inner());
        if owner.is_some_and(|expected| guard.as_ref().is_none_or(|d| d.token != expected)) {
            return FALSE;
        }
        guard.take()
    };
    let Some(mut d) = drag else { return FALSE };
    if d.visible { d.show(false); }
    if d.background != 0 { gdi32::DeleteObject(d.background); }
    if d.base != d.himl { ImageList_Destroy(d.base as *mut c_void); }
    ImageList_Destroy(d.himl as *mut c_void);
    TRUE
}

pub(super) enum DragAction {
    Enter(HWND, i32, i32),
    Leave,
    Move(i32, i32),
    Show(bool),
}

pub(super) unsafe fn update_drag(owner: Option<DragToken>, action: DragAction) -> BOOL {
    let mut guard = drag_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(d) = guard.as_mut() else { return FALSE };
    if owner.is_some_and(|expected| expected != d.token) {
        return FALSE;
    }
    match action {
        DragAction::Enter(hwnd_lock, x, y) => {
            if d.visible { return FALSE; }
            let lock = if hwnd_lock.is_null() { window::GetDesktopWindow() } else { hwnd_lock };
            d.hwnd_lock = lock as usize;
            d.x_pos = x;
            d.y_pos = y;
            d.show(true)
        }
        DragAction::Leave => if d.visible { d.show(false) } else { TRUE },
        DragAction::Move(x, y) => {
            let visible = d.visible;
            if visible && d.show(false) == FALSE { return FALSE; }
            d.x_pos = x;
            d.y_pos = y;
            if visible { d.show(true) } else { TRUE }
        }
        DragAction::Show(visible) => d.show(visible),
    }
}

pub unsafe extern "win64" fn ImageList_DragEnter(hwnd_lock: HWND, x: i32, y: i32) -> BOOL {
    update_drag(None, DragAction::Enter(hwnd_lock, x, y))
}

pub unsafe extern "win64" fn ImageList_DragLeave(_hwnd_lock: HWND) -> BOOL {
    update_drag(None, DragAction::Leave)
}

pub unsafe extern "win64" fn ImageList_DragMove(x: i32, y: i32) -> BOOL {
    update_drag(None, DragAction::Move(x, y))
}

pub unsafe extern "win64" fn ImageList_DragShowNolock(f_show: BOOL) -> BOOL {
    update_drag(None, DragAction::Show(f_show != FALSE))
}

pub unsafe extern "win64" fn ImageList_GetDragImage(
    ppt: *mut POINT,
    ppt_hot: *mut POINT,
) -> *mut c_void {
    if (!ppt.is_null() && !image_output(ppt)) || (!ppt_hot.is_null() && !image_output(ppt_hot)) {
        return std::ptr::null_mut();
    }
    let g = drag_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(ref d) = *g else {
        return std::ptr::null_mut();
    };
    if !ppt.is_null() {
        std::ptr::write_unaligned(ppt, POINT { x: d.x_pos, y: d.y_pos });
    }
    if !ppt_hot.is_null() {
        std::ptr::write_unaligned(ppt_hot, POINT { x: d.x_hot, y: d.y_hot });
    }
    d.himl as *mut c_void
}

pub unsafe extern "win64" fn ImageList_SetDragCursorImage(
    himl_drag: *mut c_void,
    i_drag: i32,
    dx_hot: i32,
    dy_hot: i32,
) -> BOOL {
    let mut guard = drag_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(d) = guard.as_mut() else { return FALSE };
    let merged = ImageList_Merge(d.base as *mut c_void, 0, himl_drag, i_drag, dx_hot, dy_hot);
    if merged.is_null() { return FALSE; }
    let visible = d.visible;
    if visible && d.show(false) == FALSE {
        ImageList_Destroy(merged);
        return FALSE;
    }
    let previous = d.himl;
    let base = d.base;
    d.himl = merged as usize;
    if d.background != 0 {
        gdi32::DeleteObject(d.background);
        d.background = 0;
    }
    let result = if visible { d.show(true) } else { TRUE };
    drop(guard);
    if previous != base {
        ImageList_Destroy(previous as *mut c_void);
    }
    result
}

pub unsafe extern "win64" fn ImageList_LoadImageW(
    hi: HINSTANCE,
    lpbmp: LPCWSTR,
    cx: i32,
    c_grow: i32,
    cr_mask: u32,
    u_type: u32,
    u_flags: u32,
) -> *mut c_void {
    const IMAGE_BITMAP: u32 = 0;
    const IMAGE_CURSOR: u32 = 2;
    if lpbmp.is_null() || cx < 0 { return std::ptr::null_mut(); }
    if u_type == IMAGE_BITMAP {
        // Load the full strip. The requested width is the cell width.
        let image = if u_flags & LR_LOADFROMFILE != 0 {
            super::comctl32::image_stream::load_bitmap_file(lpbmp).unwrap_or(0)
        } else {
            cursor::LoadBitmapW(hi, lpbmp)
        };
        if image == 0 { return std::ptr::null_mut(); }
        let load = || -> Option<*mut c_void> {
            let (width, height, depth) = bitmap::dimensions(image)?;
            let cx = if cx > 0 { cx } else if u_flags & 8 != 0 {
                u32_misc::GetSystemMetrics(11) // DI_DEFAULTSIZE, SM_CXICON
            } else {
                height
            };
            if cx <= 0 || cx > width { return None; }
            let flags = (depth as u32 & 0xfe) | (cr_mask != CLR_NONE) as u32;
            let list = ImageList_Create(cx, height, flags, width / cx, c_grow);
            if list.is_null() { return None; }
            let index = if cr_mask == CLR_NONE {
                ImageList_Add(list, image, 0)
            } else {
                ImageList_AddMasked(list, image, cr_mask)
            };
            if index < 0 {
                ImageList_Destroy(list);
                return None;
            }
            Some(list)
        };
        let result = load();
        gdi32::DeleteObject(image);
        return result.unwrap_or(std::ptr::null_mut());
    }
    if !matches!(u_type, IMAGE_ICON | IMAGE_CURSOR) {
        return std::ptr::null_mut();
    }
    let icon = cursor::LoadImageW(hi, lpbmp, u_type, 0, 0, u_flags);
    if icon == 0 { return std::ptr::null_mut(); }
    let mut ii = cursor::ICONINFO { f_icon: 0, x_hotspot: 0, y_hotspot: 0, hbm_color: 0, hbm_mask: 0 };
    let mut list = std::ptr::null_mut();
    if cursor::GetIconInfo(icon, &mut ii) != FALSE {
        if let Some((width, height, _)) = bitmap::dimensions(ii.hbm_color) {
            list = ImageList_Create(width, height, ILC_MASK | 32, 1, c_grow);
            if !list.is_null() && ImageList_Add(list, ii.hbm_color, ii.hbm_mask) < 0 {
                ImageList_Destroy(list);
                list = std::ptr::null_mut();
            }
        }
        discard_cells([ImageSlot { hbm_image: ii.hbm_color, hbm_mask: ii.hbm_mask, orig_size: None }]);
    }
    if u_type == IMAGE_ICON { cursor::DestroyIcon(icon); } else { cursor::DestroyCursor(icon); }
    list
}

pub unsafe extern "win64" fn ImageList_LoadImageA(
    hi: HINSTANCE,
    lpbmp: LPCSTR,
    cx: i32,
    c_grow: i32,
    cr_mask: u32,
    u_type: u32,
    u_flags: u32,
) -> *mut c_void {
    if (lpbmp as usize) <= 0xFFFF {
        return ImageList_LoadImageW(hi, lpbmp as LPCWSTR, cx, c_grow, cr_mask, u_type, u_flags);
    }
    let s = crate::strings::from_ansi(lpbmp);
    let w = crate::strings::to_wide_z(&s);
    ImageList_LoadImageW(hi, w.as_ptr(), cx, c_grow, cr_mask, u_type, u_flags)
}

pub unsafe extern "win64" fn ImageList_SetColorTable(
    himl: *mut c_void,
    start: i32,
    len: i32,
    prgb: *const u32,
) -> u32 {
    let Some(obj) = imagelist_from_handle(himl) else { return 0 };
    let mut st = obj.inner.state.lock().unwrap_or_else(|e| e.into_inner());
    let old = bitmap::palette(&st.storage, st.flags);
    let bitmaps = st.images.iter().map(|s| s.hbm_image);
    let Some((table, count)) = bitmap::set_table(&old, bitmaps, (st.cx, st.cy), start, len, prgb) else {
        return 0;
    };
    st.storage.palette = table;
    count
}

pub unsafe extern "win64" fn ImageList_SetFilter(
    _himl: *mut c_void,
    _i: i32,
    _dw_filter: u32,
) -> BOOL {
    FALSE
}

// @exports ImageList_Read ImageList_Write
pub use super::comctl32::{ImageList_Read, ImageList_Write};

pub unsafe extern "win64" fn ImageList_WriteEx(
    himl: *mut c_void,
    _dw_flags: u32,
    pstm: *mut c_void,
) -> HRESULT {
    // Wine 12.0-rc2 dlls/comctl32/imagelist.c uses the standard stream
    // encoder for every flag value and converts its BOOL to an HRESULT.
    if ImageList_Write(himl, pstm) != FALSE { S_OK } else { E_FAIL }
}

pub unsafe extern "win64" fn HIMAGELIST_QueryInterface(
    himl: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(ppv, std::ptr::null_mut());
    if imagelist_from_handle(himl).is_none() {
        return E_INVALIDARG;
    }
    iml_qi(himl as *mut ComObj<ImageListObj>, riid, ppv)
}

pub unsafe extern "win64" fn ImageList_CoCreateInstance(
    rclsid: *const Guid,
    punk_outer: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(ppv, std::ptr::null_mut());
    if !punk_outer.is_null() {
        return CLASS_E_NOAGGREGATION;
    }
    let Some(clsid) = Guid::read(rclsid) else {
        return E_INVALIDARG;
    };
    if clsid != CLSID_ImageList {
        return CLASS_E_CLASSNOTAVAILABLE;
    }
    let himl = ImageList_Create(16, 16, ILC_MASK | 0x20, 0, 4);
    if himl.is_null() {
        return E_OUTOFMEMORY;
    }
    let hr = HIMAGELIST_QueryInterface(himl, riid, ppv);
    let _ = ImageList_Destroy(himl);
    hr
}

// ---------------------------------------------------------------------------
// Window Subclassing (ordinals 410..413) — shared table with uxtheme/comctl32
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn SetWindowSubclass(
    hwnd: HWND,
    pfn_subclass: usize,
    u_id_subclass: usize,
    dw_ref_data: usize,
) -> BOOL {
    uxtheme::SetWindowSubclass(hwnd, pfn_subclass, u_id_subclass, dw_ref_data)
}

pub unsafe extern "win64" fn GetWindowSubclass(
    hwnd: HWND,
    pfn_subclass: usize,
    u_id_subclass: usize,
    pdw_ref_data: *mut usize,
) -> BOOL {
    uxtheme::GetWindowSubclass(hwnd, pfn_subclass, u_id_subclass, pdw_ref_data)
}

pub unsafe extern "win64" fn RemoveWindowSubclass(
    hwnd: HWND,
    pfn_subclass: usize,
    u_id_subclass: usize,
) -> BOOL {
    uxtheme::RemoveWindowSubclass(hwnd, pfn_subclass, u_id_subclass)
}

pub unsafe extern "win64" fn DefSubclassProc(
    hwnd: HWND,
    u_msg: u32,
    w_param: WPARAM,
    l_param: LPARAM,
) -> LRESULT {
    uxtheme::DefSubclassProc(hwnd, u_msg, w_param, l_param)
}

// ---------------------------------------------------------------------------
// TaskDialog & TaskDialogIndirect (ordinals 344..345)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn TaskDialogIndirect(
    config: *const u8,
    pn_button: *mut i32,
    pn_radio_button: *mut i32,
    pf_verification_flag_checked: *mut BOOL,
) -> HRESULT {
    uxtheme::TaskDialogIndirect(
        config,
        pn_button,
        pn_radio_button,
        pf_verification_flag_checked,
    )
}

pub unsafe extern "win64" fn TaskDialog(
    hwnd_owner: HWND,
    h_instance: HINSTANCE,
    psz_window_title: LPCWSTR,
    psz_main_instruction: LPCWSTR,
    psz_content: LPCWSTR,
    dw_common_buttons: u32,
    psz_icon: LPCWSTR,
    pn_button: *mut i32,
) -> HRESULT {
    let cfg = TaskDialogConfigPacked {
        cb_size: std::mem::size_of::<TaskDialogConfigPacked>() as u32,
        hwnd_parent: hwnd_owner,
        h_instance,
        dw_flags: 0,
        dw_common_buttons,
        psz_window_title,
        main_icon: psz_icon as usize,
        psz_main_instruction,
        psz_content,
        c_buttons: 0,
        p_buttons: 0,
        n_default_button: 0,
        c_radio_buttons: 0,
        p_radio_buttons: 0,
        n_default_radio_button: 0,
        psz_verification_text: std::ptr::null(),
        psz_expanded_information: std::ptr::null(),
        psz_expanded_control_text: std::ptr::null(),
        psz_collapsed_control_text: std::ptr::null(),
        footer_icon: 0,
        psz_footer: std::ptr::null(),
        pf_callback: 0,
        lp_callback_data: 0,
        cx_width: 0,
    };
    TaskDialogIndirect(
        &cfg as *const TaskDialogConfigPacked as *const u8,
        pn_button,
        std::ptr::null_mut(),
        std::ptr::null_mut(),
    )
}

// ---------------------------------------------------------------------------
// Status Bar, Toolbar, UpDown, PropertySheet & DragList Controls
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn CreateStatusWindowW(
    style: i32,
    text: LPCWSTR,
    hwnd_parent: HWND,
    id: u32,
) -> HWND {
    InitCommonControls();
    let cls = crate::strings::to_wide_z("msctls_statusbar32");
    window::CreateWindowExW(
        0,
        cls.as_ptr(),
        text,
        style as u32,
        0,
        0,
        0,
        24,
        hwnd_parent,
        id as usize,
        std::ptr::null_mut(),
        std::ptr::null_mut(),
    )
}

pub unsafe extern "win64" fn CreateStatusWindowA(
    style: i32,
    text: LPCSTR,
    hwnd_parent: HWND,
    id: u32,
) -> HWND {
    let w = if text.is_null() {
        None
    } else {
        Some(crate::strings::to_wide_z(&crate::strings::from_ansi(text)))
    };
    let ptr = w.as_ref().map_or(std::ptr::null(), |v| v.as_ptr());
    CreateStatusWindowW(style, ptr, hwnd_parent, id)
}

pub unsafe extern "win64" fn DrawStatusTextW(
    hdc: usize,
    lprc: *const RECT,
    psz_text: LPCWSTR,
    _u_flags: u32,
) {
    if hdc == 0 || lprc.is_null() || psz_text.is_null() {
        return;
    }
    let mut r = std::ptr::read_unaligned(lprc);
    let _ = u32_misc::DrawTextW(hdc, psz_text, -1, &mut r, 0x0024); // DT_SINGLELINE | DT_VCENTER
}

pub unsafe extern "win64" fn DrawStatusTextA(
    hdc: usize,
    lprc: *const RECT,
    psz_text: LPCSTR,
    u_flags: u32,
) {
    if psz_text.is_null() {
        return;
    }
    let w = crate::strings::to_wide_z(&crate::strings::from_ansi(psz_text));
    DrawStatusTextW(hdc, lprc, w.as_ptr(), u_flags);
}

pub unsafe extern "win64" fn CreateToolbar(
    hwnd: HWND,
    ws: u32,
    w_id: u32,
    n_bitmaps: i32,
    hbm_inst: HINSTANCE,
    w_bm_id: u32,
    lp_buttons: *const u8,
    i_num_buttons: i32,
) -> HWND {
    CreateToolbarEx(
        hwnd, ws | 0x40 /* CCS_NODIVIDER */, w_id, n_bitmaps, hbm_inst, w_bm_id as usize,
        lp_buttons, i_num_buttons, 0, 0, 0, 0, 24, // CCSIZEOF_STRUCT(TBBUTTON, dwData)
    )
}

pub unsafe extern "win64" fn CreateMappedBitmap(
    h_instance: HINSTANCE,
    id_bitmap: isize,
    _w_flags: u32,
    _lp_color_map: *const u8,
    _i_num_maps: i32,
) -> usize {
    cursor::LoadBitmapW(h_instance, id_bitmap as usize as LPCWSTR)
}

// Property Sheet pages
struct PropSheetPageData {
    _raw: Vec<u8>,
}

fn prop_pages() -> &'static Mutex<HashMap<usize, PropSheetPageData>> {
    static P: OnceLock<Mutex<HashMap<usize, PropSheetPageData>>> = OnceLock::new();
    P.get_or_init(|| Mutex::new(HashMap::new()))
}

static NEXT_PROP_PAGE: AtomicUsize = AtomicUsize::new(0x5000_0001);

unsafe fn create_prop_sheet_page(psp: *const u8) -> usize {
    if psp.is_null() {
        return 0;
    }
    let dw_size = std::ptr::read_unaligned(psp as *const u32) as usize;
    if dw_size < 40 || dw_size > 4096 {
        return 0;
    }
    let mut raw = vec![0u8; dw_size];
    std::ptr::copy_nonoverlapping(psp, raw.as_mut_ptr(), dw_size);
    let h = NEXT_PROP_PAGE.fetch_add(1, Ordering::Relaxed);
    prop_pages()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(h, PropSheetPageData { _raw: raw });
    h
}

pub unsafe extern "win64" fn CreatePropertySheetPageA(psp: *const u8) -> usize {
    create_prop_sheet_page(psp)
}

pub unsafe extern "win64" fn CreatePropertySheetPageW(psp: *const u8) -> usize {
    create_prop_sheet_page(psp)
}

pub unsafe extern "win64" fn DestroyPropertySheetPage(hpage: usize) -> BOOL {
    if hpage == 0 {
        return FALSE;
    }
    let removed = prop_pages()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&hpage)
        .is_some();
    if removed { TRUE } else { FALSE }
}

pub unsafe extern "win64" fn PropertySheetA(lppsh: *const u8) -> isize {
    if lppsh.is_null() {
        return -1;
    }
    let dw_size = std::ptr::read_unaligned(lppsh as *const u32);
    if dw_size < 40 {
        return -1;
    }
    0 // Dismissed / cancelled cleanly in non-interactive mode
}

pub unsafe extern "win64" fn PropertySheetW(lppsh: *const u8) -> isize {
    PropertySheetA(lppsh)
}

// ---------------------------------------------------------------------------
// Icons & Shadow Text (ordinals 380..381, DrawShadowText)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn LoadIconWithScaleDown(
    hinst: HINSTANCE,
    name: LPCWSTR,
    cx: i32,
    cy: i32,
    picon: *mut usize,
) -> HRESULT {
    if picon.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(picon, 0);
    if name.is_null() {
        return E_INVALIDARG;
    }
    let is_int_res = (name as usize) <= 0xFFFF;
    let flags = if !hinst.is_null() || is_int_res {
        0
    } else {
        LR_LOADFROMFILE
    };
    let h = cursor::LoadImageW(hinst, name, IMAGE_ICON, cx, cy, flags);
    if h == 0 {
        let e = crate::teb::last_error();
        let hr = if e == 0 {
            E_FAIL
        } else {
            (0x8007_0000u32 | (e & 0xFFFF)) as i32
        };
        return hr;
    }
    std::ptr::write_unaligned(picon, h);
    S_OK
}

pub unsafe extern "win64" fn LoadIconMetric(
    hinst: HINSTANCE,
    name: LPCWSTR,
    lims: i32,
    picon: *mut usize,
) -> HRESULT {
    if picon.is_null() {
        return E_POINTER;
    }
    let (cx, cy) = match lims {
        LIM_SMALL => (
            u32_misc::GetSystemMetrics(SM_CXSMICON),
            u32_misc::GetSystemMetrics(SM_CYSMICON),
        ),
        LIM_LARGE => (
            u32_misc::GetSystemMetrics(SM_CXICON),
            u32_misc::GetSystemMetrics(SM_CYICON),
        ),
        _ => {
            std::ptr::write_unaligned(picon, 0);
            return E_INVALIDARG;
        }
    };
    LoadIconWithScaleDown(hinst, name, cx, cy, picon)
}

pub unsafe extern "win64" fn DrawShadowText(
    hdc: usize,
    text: LPCWSTR,
    cch: u32,
    rect: *mut RECT,
    flags: u32,
    cr_text: u32,
    cr_shadow: u32,
    ix_offset: i32,
    iy_offset: i32,
) -> i32 {
    if hdc == 0 || text.is_null() || rect.is_null() {
        return 0;
    }
    let bk = gdi32::SetBkMode(hdc, TRANSPARENT_BK);
    let old_clr = gdi32::SetTextColor(hdc, cr_shadow);
    let mut shadow_rc = std::ptr::read_unaligned(rect);
    shadow_rc.left = shadow_rc.left.saturating_add(ix_offset);
    shadow_rc.top = shadow_rc.top.saturating_add(iy_offset);
    shadow_rc.right = shadow_rc.right.saturating_add(ix_offset);
    shadow_rc.bottom = shadow_rc.bottom.saturating_add(iy_offset);
    let _ = u32_misc::DrawTextW(hdc, text, cch as i32, &mut shadow_rc, flags);
    let _ = gdi32::SetTextColor(hdc, cr_text);
    let ret = u32_misc::DrawTextW(hdc, text, cch as i32, rect, flags);
    let _ = gdi32::SetTextColor(hdc, old_clr);
    let _ = gdi32::SetBkMode(hdc, bk);
    ret
}

// ---------------------------------------------------------------------------
// Flat Scroll Bars (FlatSB_*)
// ---------------------------------------------------------------------------

#[derive(Default)]
struct FlatSbBar {
    min: i32,
    max: i32,
    page: u32,
    pos: i32,
    track_pos: i32,
    visible: bool,
    enable_flags: u32,
}

#[derive(Default)]
struct FlatSbWindow {
    horz: FlatSbBar,
    vert: FlatSbBar,
    props: HashMap<i32, isize>,
}

fn flat_sb_table() -> &'static Mutex<HashMap<usize, FlatSbWindow>> {
    static T: OnceLock<Mutex<HashMap<usize, FlatSbWindow>>> = OnceLock::new();
    T.get_or_init(|| Mutex::new(HashMap::new()))
}

fn flat_sb_bar_mut(win: &mut FlatSbWindow, code: i32) -> Option<&mut FlatSbBar> {
    match code {
        0 => Some(&mut win.horz), // SB_HORZ
        1 => Some(&mut win.vert), // SB_VERT
        _ => None,
    }
}

pub unsafe extern "win64" fn InitializeFlatSB(hwnd: HWND) -> BOOL {
    if hwnd.is_null() {
        return FALSE;
    }
    flat_sb_table()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .entry(hwnd as usize)
        .or_default();
    TRUE
}

pub unsafe extern "win64" fn UninitializeFlatSB(hwnd: HWND) -> HRESULT {
    if hwnd.is_null() {
        return E_FAIL;
    }
    let existed = flat_sb_table()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&(hwnd as usize))
        .is_some();
    if existed { S_OK } else { S_FALSE }
}

pub unsafe extern "win64" fn FlatSB_EnableScrollBar(hwnd: HWND, sb_flags: i32, arrows: u32) -> BOOL {
    let mut tbl = flat_sb_table().lock().unwrap_or_else(|e| e.into_inner());
    let Some(win) = tbl.get_mut(&(hwnd as usize)) else {
        return FALSE;
    };
    match sb_flags {
        0 => win.horz.enable_flags = arrows,
        1 => win.vert.enable_flags = arrows,
        3 => {
            win.horz.enable_flags = arrows;
            win.vert.enable_flags = arrows;
        }
        _ => return FALSE,
    }
    TRUE
}

pub unsafe extern "win64" fn FlatSB_ShowScrollBar(hwnd: HWND, code: i32, show: BOOL) -> BOOL {
    let mut tbl = flat_sb_table().lock().unwrap_or_else(|e| e.into_inner());
    let Some(win) = tbl.get_mut(&(hwnd as usize)) else {
        return FALSE;
    };
    match code {
        0 => win.horz.visible = show != 0,
        1 => win.vert.visible = show != 0,
        3 => {
            win.horz.visible = show != 0;
            win.vert.visible = show != 0;
        }
        _ => return FALSE,
    }
    TRUE
}

pub unsafe extern "win64" fn FlatSB_GetScrollInfo(
    hwnd: HWND,
    code: i32,
    lpsi: *mut ScrollInfo,
) -> BOOL {
    if lpsi.is_null() {
        return FALSE;
    }
    let mut tbl = flat_sb_table().lock().unwrap_or_else(|e| e.into_inner());
    let Some(win) = tbl.get_mut(&(hwnd as usize)) else {
        return FALSE;
    };
    let Some(bar) = flat_sb_bar_mut(win, code) else {
        return FALSE;
    };
    let mut si = std::ptr::read_unaligned(lpsi);
    if (si.f_mask & SIF_RANGE) != 0 {
        si.n_min = bar.min;
        si.n_max = bar.max;
    }
    if (si.f_mask & SIF_PAGE) != 0 {
        si.n_page = bar.page;
    }
    if (si.f_mask & SIF_POS) != 0 {
        si.n_pos = bar.pos;
    }
    if (si.f_mask & SIF_TRACKPOS) != 0 {
        si.n_track_pos = bar.track_pos;
    }
    std::ptr::write_unaligned(lpsi, si);
    TRUE
}

pub unsafe extern "win64" fn FlatSB_SetScrollInfo(
    hwnd: HWND,
    code: i32,
    lpsi: *const ScrollInfo,
    _redraw: BOOL,
) -> i32 {
    if lpsi.is_null() {
        return 0;
    }
    let mut tbl = flat_sb_table().lock().unwrap_or_else(|e| e.into_inner());
    let Some(win) = tbl.get_mut(&(hwnd as usize)) else {
        return 0;
    };
    let Some(bar) = flat_sb_bar_mut(win, code) else {
        return 0;
    };
    let si = std::ptr::read_unaligned(lpsi);
    if (si.f_mask & SIF_RANGE) != 0 {
        bar.min = si.n_min;
        bar.max = si.n_max;
    }
    if (si.f_mask & SIF_PAGE) != 0 {
        bar.page = si.n_page;
    }
    if (si.f_mask & SIF_POS) != 0 {
        bar.pos = si.n_pos.clamp(bar.min, bar.max.max(bar.min));
        bar.track_pos = bar.pos;
    }
    bar.pos
}

pub unsafe extern "win64" fn FlatSB_GetScrollPos(hwnd: HWND, code: i32) -> i32 {
    let mut tbl = flat_sb_table().lock().unwrap_or_else(|e| e.into_inner());
    let Some(win) = tbl.get_mut(&(hwnd as usize)) else {
        return 0;
    };
    flat_sb_bar_mut(win, code).map_or(0, |b| b.pos)
}

pub unsafe extern "win64" fn FlatSB_SetScrollPos(
    hwnd: HWND,
    code: i32,
    pos: i32,
    _redraw: BOOL,
) -> i32 {
    let mut tbl = flat_sb_table().lock().unwrap_or_else(|e| e.into_inner());
    let Some(win) = tbl.get_mut(&(hwnd as usize)) else {
        return 0;
    };
    let Some(bar) = flat_sb_bar_mut(win, code) else {
        return 0;
    };
    let prev = bar.pos;
    bar.pos = pos.clamp(bar.min, bar.max.max(bar.min));
    bar.track_pos = bar.pos;
    prev
}

pub unsafe extern "win64" fn FlatSB_GetScrollRange(
    hwnd: HWND,
    code: i32,
    lp_min: *mut i32,
    lp_max: *mut i32,
) -> BOOL {
    let mut tbl = flat_sb_table().lock().unwrap_or_else(|e| e.into_inner());
    let Some(win) = tbl.get_mut(&(hwnd as usize)) else {
        return FALSE;
    };
    let Some(bar) = flat_sb_bar_mut(win, code) else {
        return FALSE;
    };
    if !lp_min.is_null() {
        std::ptr::write_unaligned(lp_min, bar.min);
    }
    if !lp_max.is_null() {
        std::ptr::write_unaligned(lp_max, bar.max);
    }
    TRUE
}

pub unsafe extern "win64" fn FlatSB_SetScrollRange(
    hwnd: HWND,
    code: i32,
    min: i32,
    max: i32,
    _redraw: BOOL,
) -> BOOL {
    let mut tbl = flat_sb_table().lock().unwrap_or_else(|e| e.into_inner());
    let Some(win) = tbl.get_mut(&(hwnd as usize)) else {
        return FALSE;
    };
    let Some(bar) = flat_sb_bar_mut(win, code) else {
        return FALSE;
    };
    bar.min = min;
    bar.max = max;
    bar.pos = bar.pos.clamp(min, max.max(min));
    TRUE
}

pub unsafe extern "win64" fn FlatSB_GetScrollProp(
    hwnd: HWND,
    index: i32,
    p_value: *mut isize,
) -> BOOL {
    if p_value.is_null() {
        return FALSE;
    }
    let tbl = flat_sb_table().lock().unwrap_or_else(|e| e.into_inner());
    let Some(win) = tbl.get(&(hwnd as usize)) else {
        return FALSE;
    };
    let val = win.props.get(&index).copied().unwrap_or(0);
    std::ptr::write_unaligned(p_value, val);
    TRUE
}

pub unsafe extern "win64" fn FlatSB_SetScrollProp(
    hwnd: HWND,
    index: u32,
    new_value: isize,
    _redraw: BOOL,
) -> BOOL {
    let mut tbl = flat_sb_table().lock().unwrap_or_else(|e| e.into_inner());
    let Some(win) = tbl.get_mut(&(hwnd as usize)) else {
        return FALSE;
    };
    win.props.insert(index as i32, new_value);
    TRUE
}

// ---------------------------------------------------------------------------
// MRU Lists (ordinals 151..157, 167, 169, 400..404)
// ---------------------------------------------------------------------------

struct MruList {
    max_items: usize,
    items: Vec<Vec<u8>>,
}

fn mru_table() -> &'static Mutex<HashMap<usize, MruList>> {
    static T: OnceLock<Mutex<HashMap<usize, MruList>>> = OnceLock::new();
    T.get_or_init(|| Mutex::new(HashMap::new()))
}

static NEXT_MRU_ID: AtomicUsize = AtomicUsize::new(0x5100_0001);

unsafe fn create_mru_common(info: *const u8) -> usize {
    if info.is_null() {
        return 0;
    }
    let n_max = std::ptr::read_unaligned(info.add(4) as *const u32).clamp(1, 29) as usize;
    let h = NEXT_MRU_ID.fetch_add(1, Ordering::Relaxed);
    mru_table()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(
            h,
            MruList {
                max_items: n_max,
                items: Vec::new(),
            },
        );
    h
}

pub unsafe extern "win64" fn CreateMRUListA(info: *const u8) -> usize {
    create_mru_common(info)
}

pub unsafe extern "win64" fn CreateMRUListW(info: *const u8) -> usize {
    create_mru_common(info)
}

pub unsafe extern "win64" fn CreateMRUListLazyA(
    info: *const u8,
    _dw_param1: u32,
    _dw_param2: u32,
    _dw_param3: u32,
) -> usize {
    create_mru_common(info)
}

pub unsafe extern "win64" fn CreateMRUListLazyW(
    info: *const u8,
    _dw_param1: u32,
    _dw_param2: u32,
    _dw_param3: u32,
) -> usize {
    create_mru_common(info)
}

pub unsafe extern "win64" fn FreeMRUList(h_list: usize) -> i32 {
    mru_table()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&h_list);
    0
}

pub unsafe extern "win64" fn AddMRUData(h_list: usize, lp_data: *const u8, cb_data: u32) -> i32 {
    if lp_data.is_null() || cb_data == 0 {
        return -1;
    }
    let mut data = vec![0u8; (cb_data as usize).min(MAX_ALLOC_BYTES)];
    std::ptr::copy_nonoverlapping(lp_data, data.as_mut_ptr(), data.len());
    let mut tbl = mru_table().lock().unwrap_or_else(|e| e.into_inner());
    let Some(mru) = tbl.get_mut(&h_list) else {
        return -1;
    };
    if let Some(pos) = mru.items.iter().position(|x| x == &data) {
        let item = mru.items.remove(pos);
        mru.items.insert(0, item);
    } else {
        mru.items.insert(0, data);
        if mru.items.len() > mru.max_items {
            mru.items.truncate(mru.max_items);
        }
    }
    0
}

pub unsafe extern "win64" fn AddMRUStringA(h_list: usize, lpsz_string: LPCSTR) -> i32 {
    if lpsz_string.is_null() {
        return -1;
    }
    let mut bytes = crate::strings::read_ansi_bytes_z(lpsz_string, 65536);
    bytes.push(0);
    AddMRUData(h_list, bytes.as_ptr(), bytes.len() as u32)
}

pub unsafe extern "win64" fn AddMRUStringW(h_list: usize, lpsz_string: LPCWSTR) -> i32 {
    if lpsz_string.is_null() {
        return -1;
    }
    let units = crate::strings::read_wide_units_z(lpsz_string, 65536);
    let mut bytes = Vec::with_capacity((units.len() + 1) * 2);
    for u in units {
        bytes.extend_from_slice(&u.to_le_bytes());
    }
    bytes.extend_from_slice(&[0u8, 0u8]);
    AddMRUData(h_list, bytes.as_ptr(), bytes.len() as u32)
}

pub unsafe extern "win64" fn EnumMRUListA(
    h_list: usize,
    n_item_pos: i32,
    lp_buffer: *mut u8,
    n_buffer_size: u32,
) -> i32 {
    let tbl = mru_table().lock().unwrap_or_else(|e| e.into_inner());
    let Some(mru) = tbl.get(&h_list) else {
        return -1;
    };
    if n_item_pos < 0 {
        return mru.items.len() as i32;
    }
    let Some(item) = mru.items.get(n_item_pos as usize) else {
        return -1;
    };
    if lp_buffer.is_null() || n_buffer_size == 0 {
        return item.len().saturating_sub(1) as i32;
    }
    let copy_len = item.len().min(n_buffer_size as usize);
    std::ptr::copy_nonoverlapping(item.as_ptr(), lp_buffer, copy_len);
    copy_len.saturating_sub(1) as i32
}

pub unsafe extern "win64" fn EnumMRUListW(
    h_list: usize,
    n_item_pos: i32,
    lp_buffer: *mut u16,
    n_buffer_size: u32,
) -> i32 {
    let tbl = mru_table().lock().unwrap_or_else(|e| e.into_inner());
    let Some(mru) = tbl.get(&h_list) else {
        return -1;
    };
    if n_item_pos < 0 {
        return mru.items.len() as i32;
    }
    let Some(item) = mru.items.get(n_item_pos as usize) else {
        return -1;
    };
    let char_count = item.len() / 2;
    if lp_buffer.is_null() || n_buffer_size == 0 {
        return char_count.saturating_sub(1) as i32;
    }
    let copy_chars = char_count.min(n_buffer_size as usize);
    std::ptr::copy_nonoverlapping(item.as_ptr(), lp_buffer as *mut u8, copy_chars * 2);
    copy_chars.saturating_sub(1) as i32
}

pub unsafe extern "win64" fn FindMRUData(
    h_list: usize,
    lp_data: *const u8,
    cb_data: u32,
    lp_reg_num: *mut i32,
) -> i32 {
    if lp_data.is_null() || cb_data == 0 {
        return -1;
    }
    let mut needle = vec![0u8; (cb_data as usize).min(MAX_ALLOC_BYTES)];
    std::ptr::copy_nonoverlapping(lp_data, needle.as_mut_ptr(), needle.len());
    let tbl = mru_table().lock().unwrap_or_else(|e| e.into_inner());
    let Some(mru) = tbl.get(&h_list) else {
        return -1;
    };
    if let Some(pos) = mru.items.iter().position(|x| x == &needle) {
        if !lp_reg_num.is_null() {
            std::ptr::write_unaligned(lp_reg_num, pos as i32);
        }
        pos as i32
    } else {
        -1
    }
}

pub unsafe extern "win64" fn FindMRUStringA(
    h_list: usize,
    lpsz_string: LPCSTR,
    lp_reg_num: *mut i32,
) -> i32 {
    if lpsz_string.is_null() {
        return -1;
    }
    let mut bytes = crate::strings::read_ansi_bytes_z(lpsz_string, 65536);
    bytes.push(0);
    FindMRUData(h_list, bytes.as_ptr(), bytes.len() as u32, lp_reg_num)
}

pub unsafe extern "win64" fn FindMRUStringW(
    h_list: usize,
    lpsz_string: LPCWSTR,
    lp_reg_num: *mut i32,
) -> i32 {
    if lpsz_string.is_null() {
        return -1;
    }
    let units = crate::strings::read_wide_units_z(lpsz_string, 65536);
    let mut bytes = Vec::with_capacity((units.len() + 1) * 2);
    for u in units {
        bytes.extend_from_slice(&u.to_le_bytes());
    }
    bytes.extend_from_slice(&[0u8, 0u8]);
    FindMRUData(h_list, bytes.as_ptr(), bytes.len() as u32, lp_reg_num)
}

pub unsafe extern "win64" fn DelMRUString(h_list: usize, n_item_pos: i32) -> BOOL {
    if n_item_pos < 0 {
        return FALSE;
    }
    let mut tbl = mru_table().lock().unwrap_or_else(|e| e.into_inner());
    let Some(mru) = tbl.get_mut(&h_list) else {
        return FALSE;
    };
    if (n_item_pos as usize) >= mru.items.len() {
        return FALSE;
    }
    mru.items.remove(n_item_pos as usize);
    TRUE
}

// ---------------------------------------------------------------------------
// Misc Common Control Helpers (ordinals 2..4, 13..15, 341..342, 382, 384, 414)
// ---------------------------------------------------------------------------

// @exports MenuHelp ShowHideMenuCtl GetEffectiveClientRect SendNotify SendNotifyEx SetPathWordBreakProc
pub use super::comctl32::{
    GetEffectiveClientRect, MenuHelp, SendNotify, SendNotifyEx, SetPathWordBreakProc, ShowHideMenuCtl,
};

// @exports DrawInsert LBItemFromPt MakeDragList SmoothScrollWindow
pub use super::comctl32::{DrawInsert, LBItemFromPt, MakeDragList, SmoothScrollWindow};

// Wine 12.0-rc2 dlls/comctl32{,_v6}/*.spec, ordinal 414. The in/out
// handle contract is documented at learn.microsoft.com/windows/win32/controls/mirroricon.
pub unsafe extern "win64" fn MirrorIcon(small: *mut usize, large: *mut usize) -> BOOL {
    use crate::kernel32::memory::inaccessible;
    let width = std::mem::size_of::<usize>();
    if !small.is_null() && !large.is_null() && small != large
        && (small as usize).abs_diff(large as usize) < width
    {
        return FALSE;
    }
    let slots = [small, large];
    let mut input = [0; 2];
    for (i, slot) in slots.iter().copied().enumerate() {
        if !slot.is_null() {
            if inaccessible(slot as usize, width, false).is_some()
                || inaccessible(slot as usize, width, true).is_some()
            {
                return FALSE;
            }
            input[i] = slot.read_unaligned();
        }
    }
    let Some(output) = cursor::mirror_icon_pair(input) else {
        return FALSE;
    };
    for (slot, handle) in slots.into_iter().zip(output) {
        if !slot.is_null() {
            slot.write_unaligned(handle);
        }
    }
    TRUE
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn comctl32_v6_dll_get_version_returns_6_16() {
        unsafe {
            let mut dvi = DllVersionInfo {
                cb_size: std::mem::size_of::<DllVersionInfo>() as u32,
                dw_major_version: 0,
                dw_minor_version: 0,
                dw_build_number: 0,
                dw_platform_id: 0,
            };
            assert_eq!(DllGetVersion(&mut dvi as *mut DllVersionInfo as *mut u8), S_OK);
            assert_eq!(dvi.dw_major_version, 6);
            assert_eq!(dvi.dw_minor_version, 16);
            assert_eq!(dvi.dw_platform_id, DLLVER_PLATFORM_NT);

            let mut dvi2 = DllVersionInfo2 {
                info1: DllVersionInfo {
                    cb_size: std::mem::size_of::<DllVersionInfo2>() as u32,
                    dw_major_version: 0,
                    dw_minor_version: 0,
                    dw_build_number: 0,
                    dw_platform_id: 0,
                },
                dw_flags: 99,
                ull_version: 0,
            };
            assert_eq!(DllGetVersion(&mut dvi2 as *mut DllVersionInfo2 as *mut u8), S_OK);
            assert_eq!(dvi2.info1.dw_major_version, 6);
            assert_eq!(dvi2.info1.dw_minor_version, 16);
            assert_eq!(dvi2.ull_version >> 48, 6);
            assert_eq!((dvi2.ull_version >> 32) & 0xFFFF, 16);

            let bad_sz = 12u32;
            assert_eq!(DllGetVersion(&bad_sz as *const u32 as *mut u8), E_INVALIDARG);
            assert_eq!(DllGetVersion(std::ptr::null_mut()), E_INVALIDARG);
        }
    }

    #[test]
    fn dsa_and_dpa_crud_sort_search_and_header_macros() {
        unsafe {
            // DSA CRUD + inline macro count check
            let dsa = DSA_Create(4, 2);
            assert!(!dsa.is_null());
            let v1 = 10u32;
            let v2 = 20u32;
            let v3 = 30u32;
            assert_eq!(DSA_InsertItem(dsa, 0, &v1 as *const u32 as *const u8), 0);
            assert_eq!(DSA_InsertItem(dsa, 999, &v3 as *const u32 as *const u8), 1);
            assert_eq!(DSA_InsertItem(dsa, 1, &v2 as *const u32 as *const u8), 1);
            // Windows DSA_GetItemCount macro reads *(i32*)hdsa
            assert_eq!(std::ptr::read_unaligned(dsa as *const i32), 3);

            let mut out = 0u32;
            assert_eq!(DSA_GetItem(dsa, 1, &mut out as *mut u32 as *mut u8), TRUE);
            assert_eq!(out, 20);
            let p2 = DSA_GetItemPtr(dsa, 2) as *const u32;
            assert_eq!(std::ptr::read_unaligned(p2), 30);

            let v2_new = 25u32;
            assert_eq!(DSA_SetItem(dsa, 1, &v2_new as *const u32 as *const u8), TRUE);
            assert_eq!(DSA_GetItem(dsa, 1, &mut out as *mut u32 as *mut u8), TRUE);
            assert_eq!(out, 25);

            let cloned = DSA_Clone(dsa);
            assert!(!cloned.is_null());
            assert_eq!(DSA_GetItem(cloned, 1, &mut out as *mut u32 as *mut u8), TRUE);
            assert_eq!(out, 25);
            assert_eq!(DSA_Destroy(cloned), TRUE);

            assert_eq!(DSA_DeleteItem(dsa, 1), TRUE);
            assert_eq!(std::ptr::read_unaligned(dsa as *const i32), 2);
            assert_eq!(DSA_DeleteAllItems(dsa), TRUE);
            assert_eq!(std::ptr::read_unaligned(dsa as *const i32), 0);
            assert_eq!(DSA_Destroy(dsa), TRUE);

            // DPA CRUD + Sort + Binary Search
            let dpa = DPA_Create(4);
            assert!(!dpa.is_null());
            assert_eq!(DPA_InsertPtr(dpa, 0, 30usize as *mut c_void), 0);
            assert_eq!(DPA_InsertPtr(dpa, 1, 10usize as *mut c_void), 1);
            assert_eq!(DPA_InsertPtr(dpa, 2, 20usize as *mut c_void), 2);
            assert_eq!(std::ptr::read_unaligned(dpa as *const i32), 3);
            assert_eq!(DPA_GetPtrIndex(dpa, 10usize as *const c_void), 1);

            unsafe extern "win64" fn cmp_ptrs(
                a: *mut c_void,
                b: *mut c_void,
                _lp: LPARAM,
            ) -> i32 {
                (a as usize).cmp(&(b as usize)) as i32
            }
            assert_eq!(DPA_Sort(dpa, cmp_ptrs as *const () as usize, 0), TRUE);
            assert_eq!(DPA_GetPtr(dpa, 0), 10usize as *mut c_void);
            assert_eq!(DPA_GetPtr(dpa, 1), 20usize as *mut c_void);
            assert_eq!(DPA_GetPtr(dpa, 2), 30usize as *mut c_void);
            assert_eq!(
                DPA_Search(dpa, 20usize as *mut c_void, 0, cmp_ptrs as *const () as usize, 0, DPAS_SORTED),
                1
            );
            assert_eq!(
                DPA_Search(
                    dpa,
                    25usize as *mut c_void,
                    0,
                    cmp_ptrs as *const () as usize,
                    0,
                    DPAS_SORTED | DPAS_INSERTBEFORE
                ),
                2
            );
            assert_eq!(DPA_DeletePtr(dpa, 1), 20usize as *mut c_void);
            assert_eq!(DPA_DeleteAllPtrs(dpa), TRUE);
            assert_eq!(DPA_Destroy(dpa), TRUE);
        }
    }

    #[test]
    fn imagelist_get_icon_composes_alpha_and_frees_each_owned_copy_independently() {
        let _guard = crate::user32::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let list = ImageList_Create(4, 1, 0x21, 2, 1);
            assert!(!list.is_null());
            let strip = [
                [10, 20, 30, 255], [0; 4], [100, 80, 10, 128], [0; 4],
                [110, 220, 50, 128], [20, 30, 40, 128], [0; 4], [0; 4],
            ];
            let mono = strip.map(|p| if p[3] == 0 { [255; 4] } else { [0, 0, 0, 255] });
            let color = bitmap::make_bitmap(8, 1, &strip).unwrap();
            let mask = bitmap::make_bitmap(8, 1, &mono).unwrap();
            assert_eq!(ImageList_Add(list, color, mask), 0);
            assert_eq!(gdi32::DeleteObject(color), TRUE);
            assert_eq!(gdi32::DeleteObject(mask), TRUE);
            assert_eq!(ImageList_SetOverlayImage(list, 1, 15), TRUE);
            let expected = [
                [60, 120, 40, 255], [20, 30, 40, 128], [100, 80, 10, 128], [0; 4],
            ];
            let base = ImageList_GetIcon(list, 0, 0);
            let read = cursor::icon_frame(base).unwrap();
            assert_eq!(read.2, strip[..4].concat());
            assert_eq!(read.3, [0x50, 0]);
            let highlight = u32_misc::GetSysColor(13);
            let tint = [(highlight >> 16) as u8, (highlight >> 8) as u8, highlight as u8];
            for dll in ["comctl32.dll", "comctl32_v6.dll"] {
                let get: unsafe extern "win64" fn(*mut c_void, i32, u32) -> usize =
                    std::mem::transmute(crate::lookup(dll, "ImageList_GetIcon").unwrap());
                let overlay = get(list, 0, 0x0f01);
                assert_ne!(overlay, 0);
                assert_ne!(overlay, base);
                let read = cursor::icon_frame(overlay).unwrap();
                assert_eq!(read.2, expected.concat());
                assert_eq!(read.3, [0x10, 0]);
                assert_eq!(cursor::DestroyIcon(overlay), TRUE);
                assert_eq!(get(list, 2, 0), 0);
                assert_eq!(get(list, -1, 0), 0);
                assert_eq!(get(list, 0, 0x8000_0000), 0);
                assert_eq!(get(usize::MAX as *mut c_void, 0, 0), 0);
                for (flag, weight) in [(2, 4u32), (4, 2)] {
                    let icon = get(list, 0, flag);
                    let view = cursor::icon_frame(icon).unwrap();
                    assert_eq!(view.3, [0x50, 0]);
                    for i in [0, 2] {
                        for channel in 0..3 {
                            let expected = (strip[i][channel] as u32 * (weight - 1)
                                + tint[channel] as u32) / weight;
                            assert_eq!(view.2[4 * i + channel], expected as u8);
                        }
                        assert_eq!(view.2[4 * i + 3], strip[i][3]);
                    }
                    assert_eq!(cursor::DestroyIcon(icon), TRUE);
                }
            }
            // Draw uses the same source-over pixels, then converts to GDI
            // alpha. Its fully transparent last column retains the target.
            let dc = gdi32::CreateCompatibleDC(0);
            let target = gdi32::CreateCompatibleBitmap(dc, 4, 1);
            let old = gdi32::SelectObject(dc, target);
            assert_eq!(gdi32::SetPixel(dc, 3, 0, 0x00ab_4c35), 0x00ab_4c35);
            assert_eq!(ImageList_Draw(list, 0, dc, 0, 0, 0x0f01), TRUE);
            assert_eq!(gdi32::GetPixel(dc, 0, 0), 0x003c_7828);
            assert_eq!(gdi32::GetPixel(dc, 3, 0), 0x00ab_4c35);
            gdi32::SelectObject(dc, old);
            gdi32::DeleteObject(target);
            gdi32::DeleteDC(dc);
            let mut packed = [0xa5u8; 10];
            let out = packed.as_mut_ptr().add(1).cast::<usize>();
            assert_eq!(iml_get_icon(list.cast(), 0, 0, std::ptr::null_mut()), E_FAIL);
            assert_eq!(iml_get_icon(list.cast(), 0, 0, 1usize as *mut usize), E_POINTER);
            assert_eq!(iml_get_icon(list.cast(), 99, 0, out), E_FAIL);
            assert_eq!(packed, [0xa5; 10]);
            assert_eq!(iml_get_icon(list.cast(), 0, 0x0f00, out), S_OK);
            let copy = out.read_unaligned();
            assert_eq!((packed[0], packed[9]), (0xa5, 0xa5));
            assert_eq!(ImageList_Destroy(list), TRUE);
            assert_eq!(ImageList_GetIcon(list, 0, 0), 0);
            assert_eq!(cursor::icon_frame(copy).unwrap().2, expected.concat());
            assert_eq!(cursor::icon_frame(base).unwrap().2, strip[..4].concat());
            assert_eq!(cursor::DestroyIcon(copy), TRUE);
            assert_eq!(cursor::DestroyIcon(base), TRUE);
        }
    }

    #[test]
    fn imagelist_get_icon_preserves_mask_only_cells_and_dithered_selection() {
        let _guard = crate::user32::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let list = ImageList_Create(4, 1, 0x19, 1, 1); // ILC_COLOR24 | ILC_MASK
            let image = bitmap::make_bitmap(4, 1, &[[3, 17, 93, 0]; 4]).unwrap();
            let black = [0, 0, 0, 255];
            let white = [255; 4];
            let mask = bitmap::make_bitmap(4, 1, &[black, black, white, black]).unwrap();
            assert_eq!(ImageList_Add(list, image, mask), 0);
            gdi32::DeleteObject(image);
            gdi32::DeleteObject(mask);
            let normal = ImageList_GetIcon(list, 0, 0);
            let selected = ImageList_GetIcon(list, 0, 4);
            let mask_only = ImageList_GetIcon(list, 0, 0x10);
            let image_only = ImageList_GetIcon(list, 0, 0x20);
            let original = cursor::icon_frame(normal).unwrap();
            let dithered = cursor::icon_frame(selected).unwrap();
            assert_eq!(original.3, [0x20, 0]);
            assert_eq!(dithered.3, original.3);
            assert_eq!(&dithered.2[..4], &original.2[..4]);
            let highlight = u32_misc::GetSysColor(13);
            let tint = [(highlight >> 16) as u8, (highlight >> 8) as u8, highlight as u8, 255];
            assert_eq!(&dithered.2[4..8], &tint);
            assert_eq!(&dithered.2[8..12], &[0; 4]);
            assert_eq!(&dithered.2[12..16], &tint);
            let isolated = cursor::icon_frame(mask_only).unwrap();
            assert_eq!(isolated.2, [black, black, white, black].concat());
            assert_eq!(isolated.3, [0, 0]);
            let unmasked = cursor::icon_frame(image_only).unwrap();
            assert_eq!(&unmasked.2[8..12], &black);
            assert_eq!(unmasked.3, [0, 0]);
            for icon in [normal, selected, mask_only, image_only] {
                assert_eq!(cursor::DestroyIcon(icon), TRUE);
            }
            assert_eq!(ImageList_Destroy(list), TRUE);
        }
    }

    #[test]
    fn imagelist_monochrome_icons_split_before_scaling_and_reject_invalid_masks() {
        let _guard = crate::user32::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let and = [0x30u8, 0, 0xc0, 0];
            let xor = [0x50u8, 0, 0xa0, 0];
            let source = cursor::CreateIcon(
                std::ptr::null_mut(), 4, 2, 1, 1, and.as_ptr(), xor.as_ptr(),
            );
            assert_ne!(source, 0);
            let list = ImageList_Create(8, 4, 0x21, 0, 1);
            assert_eq!(ImageList_AddIcon(list, source), 0);
            assert_eq!(ImageList_ReplaceIcon(list, 0, source), 0);
            assert_eq!(cursor::DestroyIcon(source), TRUE);
            let copy = ImageList_GetIcon(list, 0, 0);
            assert_eq!(ImageList_Destroy(list), TRUE);
            let (w, h, pixels, mask, _) = cursor::icon_frame(copy).unwrap();
            assert_eq!((w, h), (8, 4));
            assert_eq!(mask, [0x0f, 0, 0x0f, 0, 0xf0, 0, 0xf0, 0]);
            for (i, px) in pixels.chunks_exact(4).enumerate() {
                let x = i % 8;
                let y = i / 8;
                let hidden = (y < 2) == (x >= 4);
                let white = (2..6).contains(&x);
                let expected = if hidden { [0; 4] } else if white { [255; 4] } else { [0, 0, 0, 255] };
                assert_eq!(px, expected, "at ({x},{y})");
            }
            assert_eq!(cursor::DestroyIcon(copy), TRUE);
            assert!(bitmap::copy_cell(0, 0, (2, 1), 0x21, &[]).is_none());
            for (height, depth) in [(1, 1), (3, 1), (2, 32)] {
                let bad = gdi32::CreateBitmap(4, height, 1, depth, std::ptr::null());
                assert_ne!(bad, 0);
                assert!(bitmap::copy_cell(0, bad, (2, 1), 0x21, &[]).is_none());
                assert_eq!(gdi32::DeleteObject(bad), TRUE);
            }
        }
    }

    #[test]
    fn imagelist_draw_captures_matching_planes_and_survives_replacement_and_release() {
        use crate::misc::comctl32::drawing;
        let _guard = crate::user32::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let list = ImageList_Create(2, 1, 0x19, 0, 1) as usize; // ILC_COLOR24 | ILC_MASK
            let colors = [[27, 17, 13, 255, 0, 0, 0, 0], [0, 0, 0, 0, 211, 89, 151, 255]];
            let icons = [0, 1].map(|i| {
                cursor::CreateIcon(
                    std::ptr::null_mut(), 2, 1, 1, 32,
                    [0x40 << i, 0].as_ptr(), colors[i].as_ptr(),
                )
            });
            assert_eq!(ImageList_AddIcon(list as *mut _, icons[0]), 0);
            let dc = gdi32::CreateCompatibleDC(0);
            let target = gdi32::CreateCompatibleBitmap(dc, 2, 1);
            let old = gdi32::SelectObject(dc, target);
            let bg = 0x0088_44dd;
            let clear = || {
                for x in 0..2 {
                    assert_eq!(gdi32::SetPixel(dc, x, 0, bg), bg);
                }
            };
            let read = || (gdi32::GetPixel(dc, 0, 0), gdi32::GetPixel(dc, 1, 0));
            let left = (0x001b_110d, bg);
            let right = (bg, 0x00d3_5997);
            let captured = {
                let pins = pin_image_lists(&[list]).unwrap();
                let st = pins[0].state();
                let p = ImageListDrawParams {
                    cb_size: std::mem::size_of::<ImageListDrawParams>() as u32,
                    himl: list as *mut _, i: 0, hdc_dst: dc, x: 0, y: 0, cx: 0, cy: 0,
                    x_bitmap: 0, y_bitmap: 0, rgb_bk: CLR_DEFAULT, rgb_fg: CLR_DEFAULT,
                    f_style: 1, dw_rop: 0x00cc_0020, f_state: 0, frame: 0, cr_effect: 0,
                };
                let cell = &st.images[0];
                drawing::capture(
                    p, st.cx, st.cy, st.flags, st.bk_color, (cell.hbm_image, cell.hbm_mask), None,
                ).unwrap()
            };
            let writer = std::thread::spawn(move || {
                for i in 0..96 {
                    assert_eq!(ImageList_ReplaceIcon(list as *mut _, 0, icons[i % 2]), 0);
                    std::thread::yield_now();
                }
            });
            for _ in 0..96 {
                clear();
                assert_eq!(ImageList_Draw(list as *mut _, 0, dc, 0, 0, 1), TRUE);
                let pair = read();
                assert!(pair == left || pair == right, "{pair:x?}");
                std::thread::yield_now();
            }
            writer.join().unwrap();
            clear();
            assert_eq!(ImageList_Draw(list as *mut _, 0, dc, 0, 0, 1), TRUE);
            assert_eq!(read(), right);
            assert_eq!(ImageList_Destroy(list as *mut _), TRUE);
            for icon in icons {
                assert_eq!(cursor::DestroyIcon(icon), TRUE);
            }
            assert!(pin_image_lists(&[list]).is_none());
            clear();
            assert_eq!(drawing::draw(captured), TRUE);
            assert_eq!(read(), left);
            gdi32::SelectObject(dc, old);
            assert_eq!(gdi32::DeleteObject(target), TRUE);
            assert_eq!(gdi32::DeleteDC(dc), TRUE);
        }
    }

    #[test]
    fn imagelist_shell_batch_rejects_stale_cells_before_publishing_any_size() {
        let _guard = crate::user32::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let h = [1, 2].map(|size| ImageList_Create(size, size, 0x21, 0, 1) as usize);
            let icons = [17, 211].map(|blue| {
                cursor::CreateIcon(
                    std::ptr::null_mut(), 1, 1, 1, 32,
                    [0; 2].as_ptr(), [blue, 100, 110, 255].as_ptr(),
                )
            });
            assert!(icons.iter().all(|&h| h != 0));
            assert!(ShellIconBatch::prepare(&[h[0], h[0]], icons).is_none());
            assert!(ShellIconBatch::prepare(&[h[0], usize::MAX], icons).is_none());
            assert!(ShellIconBatch::prepare(&h, [icons[0], 0]).is_none());
            let view = |slot: usize| {
                let icon = ImageList_GetIcon(h[slot] as *mut _, 0, 0);
                let (w, height, pixels, _, _) = cursor::icon_frame(icon).unwrap();
                assert_eq!((w, height), (slot as u32 + 1, slot as u32 + 1));
                assert_eq!(cursor::DestroyIcon(icon), TRUE);
                pixels[0]
            };
            let mut add = ShellIconBatch::prepare(&h, icons).unwrap();
            assert!(!add.publish(0, 1, None));
            assert!(!add.publish(0, 0, Some(16)));
            assert_eq!(ImageList_SetImageCount(h[1] as *mut _, 1), TRUE);
            assert!(!add.publish(0, 0, Some(5)));
            assert_eq!(ImageList_GetImageCount(h[0] as *mut _), 0);
            assert_eq!(ImageList_SetImageCount(h[1] as *mut _, 0), TRUE);
            assert!(add.publish(0, 0, Some(5)));
            assert!(!add.publish(1, 1, None));
            drop(add);
            assert_eq!([view(0), view(1)], [17, 211]);
            let mut replacement = ShellIconBatch::prepare(&[h[1], h[0]], icons).unwrap();
            for icon in icons {
                assert_eq!(cursor::DestroyIcon(icon), TRUE);
            }
            assert_eq!(ImageList_SetImageCount(h[1] as *mut _, 2), TRUE);
            assert!(!replacement.publish(1, 0, None));
            assert_eq!([view(0), view(1)], [17, 211]);
            assert_eq!(ImageList_SetImageCount(h[1] as *mut _, 1), TRUE);
            assert!(replacement.publish(1, 0, None));
            assert!(!replacement.publish(1, 0, None));
            drop(replacement);
            assert_eq!([view(0), view(1)], [211, 17]);
            for list in h {
                let mut result = -1;
                assert_eq!(iml_get_overlay_image(list as *mut _, 5, &mut result), S_OK);
                assert_eq!(result, 0);
                assert_eq!(ImageList_Destroy(list as *mut _), TRUE);
                assert!(pin_image_lists(&[list]).is_none());
            }
        }
    }

    #[test]
    fn imagelist_drag_pin_survives_release_and_rejects_stale_sources() {
        let _guard = crate::user32::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let list = ImageList_Create(16, 16, 0x21, 1, 1) as usize;
            assert_ne!(list, 0);
            assert_eq!(ImageList_SetImageCount(list as *mut c_void, 1), TRUE);
            let pins = pin_image_lists(&[list]).unwrap();
            assert_eq!(std::thread::spawn(move || {
                ImageList_Destroy(list as *mut c_void)
            }).join().unwrap(), TRUE);
            assert_eq!(pins[0].state().images.len(), 1);
            assert!(begin_drag(list as *mut c_void, 1, 0, 0).is_none());
            let token = begin_drag(list as *mut c_void, 0, 0, 0).unwrap();
            drop(pins);
            assert!(pin_image_lists(&[list]).is_none());
            assert!(token.is_active());
            assert_eq!(end_drag(Some(token)), TRUE);
            assert!(begin_drag(list as *mut c_void, 0, 0, 0).is_none());
            assert!(begin_drag(usize::MAX as *mut c_void, 0, 0, 0).is_none());
        }
    }

    #[test]
    fn imagelist_overlay_sets_validate_every_size_before_mutation() {
        let _guard = crate::user32::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let handles = [12, 16, 24, 32, 48].map(|size| {
                ImageList_Create(size, size, 0x21, 1, 1) as usize
            });
            let assigned = |h: usize| {
                let mut cell = -2;
                assert_eq!(iml_get_overlay_image(h as *mut _, 15, &mut cell), S_OK);
                cell
            };
            for &handle in &handles[..4] {
                assert_eq!(ImageList_SetImageCount(handle as *mut c_void, 2), TRUE);
            }
            assert!(!set_overlay_images(&handles, 1, 15));
            assert_eq!(handles.map(assigned), [-1; 5]);
            assert_eq!(ImageList_SetImageCount(handles[4] as *mut c_void, 2), TRUE);
            assert!(set_overlay_images(&handles, 1, 15));
            assert!(!set_overlay_images(&handles, 0, 0));
            assert!(!set_overlay_images(&handles, 0, 16));
            assert!(!set_overlay_images(&handles, 2, 15));
            assert!(!set_overlay_images(&[handles[0], usize::MAX], 0, 15));
            assert!(!set_overlay_images(&[handles[0], handles[0]], 0, 15));
            assert_eq!(handles.map(assigned), [1; 5]);
            for handle in handles {
                assert_eq!(ImageList_Destroy(handle as *mut c_void), TRUE);
                assert!(imagelist_from_handle(handle as *mut c_void).is_none());
            }
        }
    }

    #[test]
    fn imagelist_swaps_preserve_handles_and_reject_aliases_before_mutation() {
        let _guard = crate::user32::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let create = |size| ImageList_Create(size, size, 0x21, 1, 1) as usize;
            let active = [create(12), create(16)];
            let staged = [create(24), create(32)];
            let width = |h: usize| {
                let (mut x, mut y) = (0, 0);
                assert_eq!(ImageList_GetIconSize(h as *mut c_void, &mut x, &mut y), TRUE);
                x
            };
            assert_eq!(ImageList_SetImageCount(staged[1] as *mut c_void, 1), TRUE);
            assert_eq!(ImageList_SetOverlayImage(staged[1] as *mut c_void, 0, 2), TRUE);
            assert!(!swap_image_list_contents(&active, &[staged[0], active[0]]));
            assert!(!swap_image_list_contents(&active, &[staged[0], usize::MAX]));
            assert_eq!(active.map(width), [12, 16]);
            assert!(swap_image_list_contents(&active, &staged));
            assert_eq!(active.map(width), [24, 32]);
            assert_eq!(staged.map(width), [12, 16]);
            let snapshot = image_stream_snapshot(active[1] as *mut c_void).unwrap();
            assert_eq!(snapshot.cells.len(), 1);
            assert_eq!(snapshot.overlays[1], 0);
            assert_eq!(ImageList_GetImageCount(staged[1] as *mut c_void), 0);

            let other = std::thread::spawn(move || {
                for _ in 0..20 {
                    assert!(swap_image_list_contents(&staged, &active));
                }
            });
            for _ in 0..20 {
                assert!(swap_image_list_contents(&active, &staged));
            }
            other.join().unwrap();
            assert_eq!(active.map(width), [24, 32]);
            for handle in active.into_iter().chain(staged) {
                assert_eq!(ImageList_Destroy(handle as *mut c_void), TRUE);
                assert!(imagelist_from_handle(handle as *mut c_void).is_none());
            }
        }
    }

    #[test]
    fn imagelist_lifecycle_duplicate_draw_and_com_qi() {
        unsafe {
            let himl = ImageList_Create(16, 16, ILC_MASK | 0x20, 2, 2);
            assert!(!himl.is_null());
            let mut cx = 0;
            let mut cy = 0;
            assert_eq!(ImageList_GetIconSize(himl, &mut cx, &mut cy), TRUE);
            assert_eq!((cx, cy), (16, 16));

            let dc = gdi32::CreateCompatibleDC(0);
            let bmp = gdi32::CreateCompatibleBitmap(dc, 32, 16);
            let first = ImageList_Add(himl, bmp, 0);
            assert_eq!(first, 0);
            assert_eq!(ImageList_GetImageCount(himl), 2);

            let mut info = ImageInfo::default();
            assert_eq!(ImageList_GetImageInfo(himl, 0, &mut info), TRUE);
            assert_eq!(info.rc_image, RECT::new(0, 0, 16, 16));

            // A fresh memory DC has only the stock bitmap. Give Draw a
            // writable destination and check that the black tile reached it.
            let target = gdi32::CreateCompatibleBitmap(dc, 16, 16);
            let old = gdi32::SelectObject(dc, target);
            assert_eq!(gdi32::SetPixel(dc, 15, 15, 0x00ab_4c35), 0x00ab_4c35);
            assert_eq!(ImageList_Draw(himl, 0, dc, 0, 0, 0), TRUE);
            assert_eq!(gdi32::GetPixel(dc, 15, 15), 0);
            assert_eq!(gdi32::SelectObject(dc, old), target);
            assert_eq!(gdi32::DeleteObject(target), TRUE);
            assert_eq!(ImageList_SetOverlayImage(himl, 1, 1), TRUE);

            let dup = ImageList_Duplicate(himl);
            assert!(!dup.is_null());
            assert_eq!(ImageList_GetImageCount(dup), 2);

            let mut iface: *mut c_void = std::ptr::null_mut();
            assert_eq!(HIMAGELIST_QueryInterface(himl, &IID_IImageList, &mut iface), S_OK);
            assert!(!iface.is_null());
            assert_eq!(com::com_call_release(iface), 1);

            assert_eq!(ImageList_Remove(himl, 0), TRUE);
            assert_eq!(ImageList_GetImageCount(himl), 1);
            assert_eq!(ImageList_Destroy(dup), TRUE);
            assert_eq!(ImageList_Destroy(himl), TRUE);
            let _ = gdi32::DeleteObject(bmp);
            let _ = gdi32::DeleteDC(dc);
        }
    }

    #[test]
    fn flatsb_str_set_ptr_mru_and_propsheet() {
        unsafe {
            let fake_hwnd = 0x1234usize as HWND;
            assert_eq!(InitializeFlatSB(fake_hwnd), TRUE);
            assert_eq!(FlatSB_SetScrollRange(fake_hwnd, 1, 0, 100, TRUE), TRUE);
            assert_eq!(FlatSB_SetScrollPos(fake_hwnd, 1, 42, TRUE), 0);
            assert_eq!(FlatSB_GetScrollPos(fake_hwnd, 1), 42);
            let mut si = ScrollInfo {
                cb_size: std::mem::size_of::<ScrollInfo>() as u32,
                f_mask: SIF_RANGE | SIF_POS,
                ..Default::default()
            };
            assert_eq!(FlatSB_GetScrollInfo(fake_hwnd, 1, &mut si), TRUE);
            assert_eq!((si.n_min, si.n_max, si.n_pos), (0, 100, 42));
            assert_eq!(UninitializeFlatSB(fake_hwnd), S_OK);

            // Str_SetPtrW / Str_GetPtrW
            let mut slot: LPWSTR = std::ptr::null_mut();
            let src = crate::strings::to_wide_z("ComCtl32v6");
            assert_eq!(Str_SetPtrW(&mut slot, src.as_ptr()), TRUE);
            assert!(!slot.is_null());
            let mut out = [0u16; 32];
            assert_eq!(Str_GetPtrW(slot, out.as_mut_ptr(), 32), 10);
            assert_eq!(crate::strings::from_wide(out.as_ptr()), "ComCtl32v6");
            assert_eq!(Str_SetPtrW(&mut slot, std::ptr::null()), TRUE);
            assert!(slot.is_null());

            // MRU list
            let mut mru_info = [0u8; 40];
            mru_info[0..4].copy_from_slice(&40u32.to_le_bytes());
            mru_info[4..8].copy_from_slice(&4u32.to_le_bytes());
            let hmru = CreateMRUListW(mru_info.as_ptr());
            assert_ne!(hmru, 0);
            let w1 = crate::strings::to_wide_z("Alpha");
            let w2 = crate::strings::to_wide_z("Beta");
            assert_eq!(AddMRUStringW(hmru, w1.as_ptr()), 0);
            assert_eq!(AddMRUStringW(hmru, w2.as_ptr()), 0);
            assert_eq!(EnumMRUListW(hmru, -1, std::ptr::null_mut(), 0), 2);
            assert_eq!(FindMRUStringW(hmru, w1.as_ptr(), std::ptr::null_mut()), 1);
            assert_eq!(FreeMRUList(hmru), 0);

            // Property sheet page create/destroy
            let mut psp = [0u8; 104];
            psp[0..4].copy_from_slice(&104u32.to_le_bytes());
            let hpage = CreatePropertySheetPageW(psp.as_ptr());
            assert_ne!(hpage, 0);
            assert_eq!(DestroyPropertySheetPage(hpage), TRUE);
            assert_eq!(DestroyPropertySheetPage(hpage), FALSE);
        }
    }

    #[test]
    fn exports_present_in_comctl32_v6_table() {
        assert!(crate::lookup("comctl32_v6.dll", "DllGetVersion").is_some());
        assert!(crate::lookup("comctl32_v6.dll", "DSA_Create").is_some());
        assert!(crate::lookup("comctl32_v6.dll", "DPA_Sort").is_some());
        assert!(crate::lookup("comctl32_v6.dll", "ImageList_Create").is_some());
        assert!(crate::lookup("comctl32_v6.dll", "TaskDialog").is_some());
        assert!(crate::lookup("comctl32_v6.dll", "TaskDialogIndirect").is_some());
        assert!(crate::lookup("comctl32_v6.dll", "LoadIconMetric").is_some());
        assert!(crate::lookup("comctl32_v6.dll", "LoadIconWithScaleDown").is_some());
        assert!(crate::lookup("comctl32_v6.dll", "DrawShadowText").is_some());
        assert!(crate::lookup("comctl32_v6.dll", "PropertySheet").is_some());
        for (ord, expected) in [
            (350, crate::misc::shlwapi::StrChrA as *const ()),
            (363, crate::misc::shell32::StrStrIW as *const ()),
            (375, crate::misc::shlwapi::StrCSpnIW as *const ()),
            (415, u32_misc::DrawTextW as *const ()),
            (416, u32_misc::DrawTextExW as *const ()),
            (417, gdi32::ExtTextOutW as *const ()),
            (418, gdi32::GetCharWidthW as *const ()),
            (419, gdi32::GetTextExtentPointW as *const ()),
            (421, gdi32::TextOutW as *const ()),
        ] {
            assert_eq!(crate::lookup_ordinal("comctl32_v6.dll", ord), Some(expected));
        }
        for ord in [2, 3, 4, 9, 10, 341, 342, 384] {
            let v6 = crate::lookup_ordinal("comctl32_v6.dll", ord);
            assert!(v6.is_some(), "missing ordinal {ord}");
            assert_eq!(v6, crate::lookup_ordinal("comctl32.dll", ord));
        }
        assert!(crate::lookup_ordinal("comctl32_v6.dll", 320).is_some());
        assert!(crate::lookup_ordinal("comctl32_v6.dll", 344).is_some());
        assert!(crate::lookup_ordinal("comctl32_v6.dll", 345).is_some());
        assert!(crate::lookup_ordinal("comctl32_v6.dll", 410).is_some());
        assert!(crate::lookup_ordinal("comctl32_v6.dll", 413).is_some());
    }

    #[test]
    fn iimagelist2_vtable_slots_and_edge_cases() {
        unsafe {
            // 1. Str_GetPtrA/W NULL dst safety (both src and dst NULL with max_len > 0)
            assert_eq!(Str_GetPtrA(std::ptr::null(), std::ptr::null_mut(), 16), 0);
            assert_eq!(Str_GetPtrA(std::ptr::null(), std::ptr::null_mut(), 0), 0);
            assert_eq!(Str_GetPtrW(std::ptr::null(), std::ptr::null_mut(), 16), 0);
            assert_eq!(Str_GetPtrW(std::ptr::null(), std::ptr::null_mut(), 0), 0);
            let mut buf_a = [b'X'; 4];
            assert_eq!(Str_GetPtrA(std::ptr::null(), buf_a.as_mut_ptr(), 4), 0);
            assert_eq!(buf_a[0], 0);
            let mut buf_w = [0x41u16; 4];
            assert_eq!(Str_GetPtrW(std::ptr::null(), buf_w.as_mut_ptr(), 4), 0);
            assert_eq!(buf_w[0], 0);

            // 2. DPA_Clone self-clone (hdpa == hdpa_new)
            let dpa = DPA_Create(4);
            assert!(!dpa.is_null());
            assert_eq!(DPA_InsertPtr(dpa, 0, 0x1111usize as *mut c_void), 0);
            assert_eq!(DPA_InsertPtr(dpa, 1, 0x2222usize as *mut c_void), 1);
            assert_eq!(DPA_Clone(dpa, dpa), dpa);
            assert_eq!(DPA_GetPtr(dpa, 0), 0x1111usize as *mut c_void);
            assert_eq!(DPA_GetPtr(dpa, 1), 0x2222usize as *mut c_void);
            assert_eq!(DPA_Destroy(dpa), TRUE);

            // 3. ImageList_DrawIndirect with 72-byte V1 struct & rejecting undersized cb_size
            let himl = ImageList_Create(16, 16, ILC_MASK | 0x20, 2, 2);
            assert!(!himl.is_null());
            let dc = gdi32::CreateCompatibleDC(0);
            let bmp = gdi32::CreateCompatibleBitmap(dc, 32, 16);
            assert_eq!(ImageList_Add(himl, bmp, 0), 0);
            let target = gdi32::CreateCompatibleBitmap(dc, 16, 16);
            let old = gdi32::SelectObject(dc, target);
            assert_eq!(gdi32::SetPixel(dc, 0, 0, 0x0031_ab75), 0x0031_ab75);
            let mut v1 = ImageListDrawParamsV1 {
                cb_size: IMAGELISTDRAWPARAMS_V3_SIZE as u32,
                himl,
                i: 0,
                hdc_dst: dc,
                x: 0,
                y: 0,
                cx: 0,
                cy: 0,
                x_bitmap: 0,
                y_bitmap: 0,
                rgb_bk: CLR_DEFAULT,
                rgb_fg: CLR_DEFAULT,
                f_style: 0,
                dw_rop: SRCCOPY,
            };
            assert_eq!(
                ImageList_DrawIndirect(&mut v1 as *mut ImageListDrawParamsV1 as *mut ImageListDrawParams),
                TRUE
            );
            assert_eq!(gdi32::GetPixel(dc, 0, 0), 0);
            assert_eq!(gdi32::SetPixel(dc, 0, 0, 0x0031_ab75), 0x0031_ab75);
            v1.cb_size = (IMAGELISTDRAWPARAMS_V3_SIZE - 4) as u32;
            assert_eq!(
                ImageList_DrawIndirect(&mut v1 as *mut ImageListDrawParamsV1 as *mut ImageListDrawParams),
                FALSE
            );
            assert_eq!(gdi32::GetPixel(dc, 0, 0), 0x0031_ab75);
            assert_eq!(gdi32::SelectObject(dc, old), target);
            assert_eq!(gdi32::DeleteObject(target), TRUE);
            assert_eq!(ImageList_Copy(himl, 1, himl, 0, 0), TRUE);

            // 4. IImageList2 exact 44-slot COM vtable dispatch (slots 32..=43)
            let mut il2_ptr: *mut c_void = std::ptr::null_mut();
            assert_eq!(HIMAGELIST_QueryInterface(himl, &IID_IImageList2, &mut il2_ptr), S_OK);
            assert!(!il2_ptr.is_null());
            let vtbl = *(il2_ptr as *const *const usize);

            // Slot 32: Resize(cx, cy)
            let f_resize: unsafe extern "win64" fn(*mut c_void, i32, i32) -> HRESULT =
                std::mem::transmute(*vtbl.add(32));
            assert_eq!(f_resize(il2_ptr, 24, 24), S_OK);
            let (mut cx, mut cy) = (0, 0);
            assert_eq!(ImageList_GetIconSize(himl, &mut cx, &mut cy), TRUE);
            assert_eq!((cx, cy), (24, 24));

            // Slot 33: GetOriginalSize -> returns pre-resize 16x16
            let f_get_orig: unsafe extern "win64" fn(*mut c_void, i32, u32, *mut i32, *mut i32) -> HRESULT =
                std::mem::transmute(*vtbl.add(33));
            assert_eq!(f_get_orig(il2_ptr, 0, 0, &mut cx, &mut cy), S_OK);
            assert_eq!((cx, cy), (16, 16));

            // Slot 34: SetOriginalSize
            let f_set_orig: unsafe extern "win64" fn(*mut c_void, i32, i32, i32) -> HRESULT =
                std::mem::transmute(*vtbl.add(34));
            assert_eq!(f_set_orig(il2_ptr, 0, 48, 48), S_OK);
            assert_eq!(f_get_orig(il2_ptr, 0, 0, &mut cx, &mut cy), S_OK);
            assert_eq!((cx, cy), (48, 48));

            // Slot 35 & 36: SetCallback / GetCallback (using a separate COM object)
            let cb_obj = ImageList_Create(8, 8, 0x20, 1, 1);
            let f_set_cb: unsafe extern "win64" fn(*mut c_void, *mut c_void) -> HRESULT =
                std::mem::transmute(*vtbl.add(35));
            let f_get_cb: unsafe extern "win64" fn(*mut c_void, *const Guid, *mut *mut c_void) -> HRESULT =
                std::mem::transmute(*vtbl.add(36));
            assert_eq!(f_set_cb(il2_ptr, cb_obj), S_OK);
            let mut got_cb: *mut c_void = std::ptr::null_mut();
            assert_eq!(f_get_cb(il2_ptr, &IID_IImageList, &mut got_cb), S_OK);
            assert_eq!(got_cb, cb_obj);
            assert_eq!(com::com_call_release(got_cb), 2);
            assert_eq!(f_set_cb(il2_ptr, std::ptr::null_mut()), S_OK);
            assert_eq!(f_get_cb(il2_ptr, &IID_IImageList, &mut got_cb), E_NOINTERFACE);
            assert_eq!(ImageList_Destroy(cb_obj), TRUE);

            // Slot 37, 38, 39, 40: ForceImagePresent, DiscardImages, PreloadImages, GetStatistics
            let f_force: unsafe extern "win64" fn(*mut c_void, i32, u32) -> HRESULT =
                std::mem::transmute(*vtbl.add(37));
            let f_discard: unsafe extern "win64" fn(*mut c_void, i32, i32, u32) -> HRESULT =
                std::mem::transmute(*vtbl.add(38));
            let f_preload: unsafe extern "win64" fn(*mut c_void, *mut ImageListDrawParams) -> HRESULT =
                std::mem::transmute(*vtbl.add(39));
            let f_stats: unsafe extern "win64" fn(*mut c_void, *mut ImageListStats) -> HRESULT =
                std::mem::transmute(*vtbl.add(40));
            assert_eq!(f_force(il2_ptr, 0, 0), S_OK);
            assert_eq!(f_discard(il2_ptr, 0, 1, 0), S_OK);
            v1.cb_size = IMAGELISTDRAWPARAMS_V3_SIZE as u32;
            assert_eq!(
                f_preload(il2_ptr, &mut v1 as *mut ImageListDrawParamsV1 as *mut ImageListDrawParams),
                S_OK
            );
            let mut stats = ImageListStats {
                cb_size: std::mem::size_of::<ImageListStats>() as u32,
                ..Default::default()
            };
            assert_eq!(f_stats(il2_ptr, &mut stats), S_OK);
            assert_eq!(stats.c_used, 2);
            assert_eq!(stats.c_standby, 0);

            // Slot 42 & 43: Replace2 & ReplaceFromImageList
            let f_replace2: unsafe extern "win64" fn(*mut c_void, i32, usize, usize, *mut c_void, u32) -> HRESULT =
                std::mem::transmute(*vtbl.add(42));
            let f_replace_from: unsafe extern "win64" fn(*mut c_void, i32, *mut c_void, i32, *mut c_void, u32) -> HRESULT =
                std::mem::transmute(*vtbl.add(43));
            assert_eq!(f_replace2(il2_ptr, 0, bmp, 0, std::ptr::null_mut(), 0), S_OK);
            assert_eq!(f_replace_from(il2_ptr, 1, il2_ptr, 0, std::ptr::null_mut(), 0), S_OK);

            // Slot 41: Initialize
            let f_init: unsafe extern "win64" fn(*mut c_void, i32, i32, u32, i32, i32) -> HRESULT =
                std::mem::transmute(*vtbl.add(41));
            assert_eq!(f_init(il2_ptr, 32, 32, 0x20, 4, 4), S_OK);
            assert_eq!(ImageList_GetImageCount(himl), 0);
            assert_eq!(ImageList_GetIconSize(himl, &mut cx, &mut cy), TRUE);
            assert_eq!((cx, cy), (32, 32));

            assert_eq!(com::com_call_release(il2_ptr), 1);
            assert_eq!(ImageList_Destroy(himl), TRUE);
            let _ = gdi32::DeleteObject(bmp);
            let _ = gdi32::DeleteDC(dc);
        }
    }
}
