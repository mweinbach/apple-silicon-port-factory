//! compstui.dll: Common Property Sheet User Interface (`CommonPropertySheetUIA/W`,
//! `GetCPSUIUserData`, `SetCPSUIUserData`).
//!
//! Ported from Wine 11.23 dlls/compstui/ (LGPL-2.1-or-later).

use crate::strings::{write_ansi_z, write_wide_z};
use crate::teb::set_last_error;
use crate::types::*;
use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::{Mutex, Once, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

pub const PROPSHEETUI_REASON_INIT: u16 = 0;
pub const PROPSHEETUI_REASON_GET_INFO_HEADER: u16 = 1;
pub const PROPSHEETUI_REASON_DESTROY: u16 = 2;
pub const PROPSHEETUI_REASON_BEFORE_INIT: u16 = 5;

pub const PROPSHEETUI_INFO_VERSION: u16 = 0x0100;
pub const PSUIINFO_UNICODE: u16 = 0x0001;

pub const CPSFUNC_ADD_HPROPSHEETPAGE: u32 = 0;
pub const CPSFUNC_ADD_PROPSHEETPAGEW: u32 = 1;
pub const CPSFUNC_ADD_PFNPROPSHEETUIA: u32 = 4;
pub const CPSFUNC_ADD_PFNPROPSHEETUIW: u32 = 5;
pub const CPSFUNC_DELETE_HCOMPROPSHEET: u32 = 6;
pub const CPSFUNC_SET_HSTARTPAGE: u32 = 7;
pub const CPSFUNC_GET_PAGECOUNT: u32 = 8;
pub const CPSFUNC_SET_RESULT: u32 = 9;
pub const CPSFUNC_GET_HPSUIPAGES: u32 = 10;
pub const CPSFUNC_LOAD_CPSUI_STRINGA: u32 = 11;
pub const CPSFUNC_LOAD_CPSUI_STRINGW: u32 = 12;
pub const CPSFUNC_ADD_PROPSHEETPAGEA: u32 = 15;
pub const CPSFUNC_SET_DATABLOCK: u32 = 21;
pub const CPSFUNC_QUERY_DATABLOCK: u32 = 22;

pub const CPSUI_CANCEL: LONG = 0;
pub const CPSUI_OK: LONG = 1;
pub const ERR_CPSUI_GETLASTERROR: LONG = -1;
pub const ERR_CPSUI_NO_PROPSHEETPAGE: LONG = -8;

const HANDLE_FIRST: usize = 0x4344_0001;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PROPSHEETUI_INFO {
    pub cbSize: u16,
    pub Version: u16,
    pub Flags: u16,
    pub Reason: u16,
    pub hComPropSheet: HANDLE,
    pub pfnComPropSheet: *const c_void,
    pub lParamInit: isize,
    pub UserData: usize,
    pub Result: usize,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PROPSHEETUI_INFO_HEADER {
    pub cbSize: u16,
    pub Flags: u16,
    pub pTitle: LPVOID,
    pub hWndParent: HWND,
    pub hInst: HINSTANCE,
    pub hIconOrId: usize,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PSPINFO {
    pub cbSize: u16,
    pub wReserved: u16,
    pub hComPropSheet: HANDLE,
    pub hCPSUIPage: HANDLE,
    pub pfnComPropSheet: *const c_void,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct CPSUIDATABLOCK {
    pub cbData: u32,
    pub pbData: *mut u8,
}

const _: () = assert!(std::mem::size_of::<PROPSHEETUI_INFO>() == 48);
const _: () = assert!(std::mem::size_of::<PROPSHEETUI_INFO_HEADER>() == 40);
const _: () = assert!(std::mem::size_of::<PSPINFO>() == 32);
const _: () = assert!(std::mem::size_of::<CPSUIDATABLOCK>() == 16);
const _: () = assert!(std::mem::offset_of!(CPSUIDATABLOCK, pbData) == 8);

#[derive(Clone)]
struct ChildFunc {
    handle: usize,
    func_va: usize,
    lparam: isize,
    unicode: bool,
    user_data: usize,
    result: usize,
}

struct PropSheetState {
    pages: Vec<usize>,
    funcs: Vec<ChildFunc>,
    start_page: usize,
    result: usize,
    datablocks: HashMap<u32, Vec<u8>>,
}

struct CpsPageState {
    hpsp: usize,
}

enum CpsHandleEntry {
    PropSheet(PropSheetState),
    PropSheetPage(CpsPageState),
    PropSheetFunc(#[allow(dead_code)] usize), // parent sheet handle
}

struct CompstuiGlobal {
    next_id: usize,
    handles: HashMap<usize, CpsHandleEntry>,
    user_data: HashMap<usize, usize>,
}

fn global() -> &'static Mutex<CompstuiGlobal> {
    static G: OnceLock<Mutex<CompstuiGlobal>> = OnceLock::new();
    G.get_or_init(|| {
        Mutex::new(CompstuiGlobal {
            next_id: HANDLE_FIRST,
            handles: HashMap::new(),
            user_data: HashMap::new(),
        })
    })
}

fn alloc_handle(entry: CpsHandleEntry) -> usize {
    let mut g = global().lock().unwrap_or_else(|e| e.into_inner());
    let id = g.next_id;
    g.next_id = g.next_id.wrapping_add(1).max(HANDLE_FIRST);
    g.handles.insert(id, entry);
    id
}

fn free_handle(id: usize) {
    global().lock().unwrap_or_else(|e| e.into_inner()).handles.remove(&id);
}

fn cpsui_string(id: u32) -> Option<&'static str> {
    Some(match id {
        64700 => "Setup",
        64713 => "Properties",
        64714 => "Default Document",
        64715 => "Document",
        64717 => "Printer",
        64721 => "Options",
        64722 => "Advanced",
        64732 => "Default",
        64738 => "Orientation",
        64739 => "Scaling",
        64740 => "Copies",
        64743 => "Resolution",
        64745 => "Duplex",
        64753 => "Portrait",
        64754 => "Landscape",
        64756 => "Collate",
        64764 => "Color",
        64766 => "Monochrome",
        _ => return None,
    })
}

static CB_REG_ONCE: Once = Once::new();

fn cps_callback_ptr() -> *const c_void {
    CB_REG_ONCE.call_once(|| {
        let addr = cps_callback as *const () as usize;
        crate::register_native_va(addr as u64, addr);
    });
    cps_callback as *const c_void
}

unsafe fn invoke_pfn_propsheetui(func_va: usize, info: &mut PROPSHEETUI_INFO, lparam: isize) -> LONG {
    let ret = crate::call_guest8(
        func_va,
        info as *mut PROPSHEETUI_INFO as u64,
        lparam as u64,
        0,
        0,
        0,
        0,
        0,
        0,
    );
    ret as i32
}

unsafe extern "win64" fn cps_callback(
    hcps: HANDLE,
    func: u32,
    lparam1: isize,
    lparam2: isize,
) -> isize {
    let sheet_id = hcps as usize;
    match func {
        CPSFUNC_ADD_HPROPSHEETPAGE => {
            if lparam1 == 0 {
                return 0;
            }
            let mut g = global().lock().unwrap_or_else(|e| e.into_inner());
            if !matches!(g.handles.get(&sheet_id), Some(CpsHandleEntry::PropSheet(ps)) if ps.pages.len() < 100) {
                return 0;
            }
            let page_id = g.next_id;
            g.next_id = g.next_id.wrapping_add(1).max(HANDLE_FIRST);
            g.handles.insert(page_id, CpsHandleEntry::PropSheetPage(CpsPageState { hpsp: lparam1 as usize }));
            if let Some(CpsHandleEntry::PropSheet(ps)) = g.handles.get_mut(&sheet_id) {
                ps.pages.push(page_id);
            }
            page_id as isize
        }
        CPSFUNC_ADD_PROPSHEETPAGEA | CPSFUNC_ADD_PROPSHEETPAGEW => {
            if lparam1 == 0 {
                return 0;
            }
            let dw_size = std::ptr::read_unaligned(lparam1 as *const u32);
            if dw_size < 40 {
                return 0;
            }
            let mut g = global().lock().unwrap_or_else(|e| e.into_inner());
            if !matches!(g.handles.get(&sheet_id), Some(CpsHandleEntry::PropSheet(ps)) if ps.pages.len() < 100) {
                return 0;
            }
            let page_id = g.next_id;
            g.next_id = g.next_id.wrapping_add(1).max(HANDLE_FIRST);
            g.handles.insert(page_id, CpsHandleEntry::PropSheetPage(CpsPageState { hpsp: lparam1 as usize }));
            if let Some(CpsHandleEntry::PropSheet(ps)) = g.handles.get_mut(&sheet_id) {
                ps.pages.push(page_id);
            }
            page_id as isize
        }
        CPSFUNC_ADD_PFNPROPSHEETUIA | CPSFUNC_ADD_PFNPROPSHEETUIW => {
            if lparam1 == 0 {
                return 0;
            }
            let is_sheet = matches!(
                global().lock().unwrap_or_else(|e| e.into_inner()).handles.get(&sheet_id),
                Some(CpsHandleEntry::PropSheet(_))
            );
            if !is_sheet {
                return 0;
            }
            let unicode = func == CPSFUNC_ADD_PFNPROPSHEETUIW;
            let func_id = alloc_handle(CpsHandleEntry::PropSheetFunc(sheet_id));
            let base_info = PROPSHEETUI_INFO {
                cbSize: std::mem::size_of::<PROPSHEETUI_INFO>() as u16,
                Version: PROPSHEETUI_INFO_VERSION,
                Flags: if unicode { PSUIINFO_UNICODE } else { 0 },
                Reason: PROPSHEETUI_REASON_INIT,
                hComPropSheet: hcps,
                pfnComPropSheet: cps_callback_ptr(),
                lParamInit: lparam2,
                UserData: 0,
                Result: 0,
            };
            let mut cb_info = base_info;
            // Drop any locks before invoking guest callback
            let lret = invoke_pfn_propsheetui(lparam1 as usize, &mut cb_info, lparam2);
            if lret <= 0 {
                let mut dinfo = base_info;
                dinfo.Reason = PROPSHEETUI_REASON_DESTROY;
                dinfo.UserData = cb_info.UserData;
                dinfo.Result = cb_info.Result;
                free_handle(func_id);
                invoke_pfn_propsheetui(lparam1 as usize, &mut dinfo, 0);
                return 0;
            }
            let child = ChildFunc {
                handle: func_id,
                func_va: lparam1 as usize,
                lparam: lparam2,
                unicode,
                user_data: cb_info.UserData,
                result: cb_info.Result,
            };
            let mut g = global().lock().unwrap_or_else(|e| e.into_inner());
            if let Some(CpsHandleEntry::PropSheet(ps)) = g.handles.get_mut(&sheet_id) {
                ps.funcs.push(child);
                func_id as isize
            } else {
                g.handles.remove(&func_id);
                0
            }
        }
        CPSFUNC_DELETE_HCOMPROPSHEET => {
            let target = lparam1 as usize;
            let mut g = global().lock().unwrap_or_else(|e| e.into_inner());
            if let Some(CpsHandleEntry::PropSheet(ps)) = g.handles.get_mut(&sheet_id) {
                let before = ps.pages.len();
                ps.pages.retain(|&p| p != target);
                if ps.pages.len() != before {
                    g.handles.remove(&target);
                    return 1;
                }
            }
            0
        }
        CPSFUNC_SET_HSTARTPAGE => {
            let mut g = global().lock().unwrap_or_else(|e| e.into_inner());
            if let Some(CpsHandleEntry::PropSheet(ps)) = g.handles.get_mut(&sheet_id) {
                ps.start_page = lparam1 as usize;
                return 1;
            }
            0
        }
        CPSFUNC_GET_PAGECOUNT => {
            let g = global().lock().unwrap_or_else(|e| e.into_inner());
            match g.handles.get(&sheet_id) {
                Some(CpsHandleEntry::PropSheet(ps)) => ps.pages.len() as isize,
                _ => 0,
            }
        }
        CPSFUNC_SET_RESULT => {
            let mut g = global().lock().unwrap_or_else(|e| e.into_inner());
            if let Some(CpsHandleEntry::PropSheet(ps)) = g.handles.get_mut(&sheet_id) {
                ps.result = lparam2 as usize;
                return 1;
            }
            0
        }
        CPSFUNC_GET_HPSUIPAGES => {
            let g = global().lock().unwrap_or_else(|e| e.into_inner());
            let Some(CpsHandleEntry::PropSheet(ps)) = g.handles.get(&sheet_id) else {
                return 0;
            };
            if lparam1 == 0 || lparam2 <= 0 {
                return ps.pages.len() as isize;
            }
            let out = lparam1 as *mut HANDLE;
            let cap = (lparam2 as usize).min(ps.pages.len());
            for (i, &pid) in ps.pages[..cap].iter().enumerate() {
                let h = match g.handles.get(&pid) {
                    Some(CpsHandleEntry::PropSheetPage(p)) => p.hpsp as HANDLE,
                    _ => pid as HANDLE,
                };
                std::ptr::write_unaligned(out.add(i), h);
            }
            cap as isize
        }
        CPSFUNC_LOAD_CPSUI_STRINGW => {
            if lparam1 == 0 {
                return 0;
            }
            // lParam2 is MAKELONG(cchBuf, StringID); HIWORD >= 0x8000 (64700..64766)
            // may arrive sign-extended in 64-bit LPARAM, so mask as u32 first.
            let packed = lparam2 as u32;
            let cap = (packed & 0xFFFF) as usize;
            let str_id = (packed >> 16) & 0xFFFF;
            if cap == 0 || str_id == 0 {
                return 0;
            }
            let Some(s) = cpsui_string(str_id) else {
                return 0;
            };
            write_wide_z(lparam1 as LPWSTR, cap, s) as isize
        }
        CPSFUNC_LOAD_CPSUI_STRINGA => {
            if lparam1 == 0 {
                return 0;
            }
            let packed = lparam2 as u32;
            let cap = (packed & 0xFFFF) as usize;
            let str_id = (packed >> 16) & 0xFFFF;
            if cap == 0 || str_id == 0 {
                return 0;
            }
            let Some(s) = cpsui_string(str_id) else {
                return 0;
            };
            write_ansi_z(lparam1 as LPSTR, cap, s) as isize
        }
        CPSFUNC_SET_DATABLOCK => {
            if lparam1 == 0 || lparam2 == 0 {
                return 0;
            }
            let block = std::ptr::read_unaligned(lparam1 as *const CPSUIDATABLOCK);
            let cb = block.cbData as usize;
            let id = lparam2 as u32;
            if cb == 0 || block.pbData.is_null() {
                return 0;
            }
            let data = std::slice::from_raw_parts(block.pbData as *const u8, cb).to_vec();
            let mut g = global().lock().unwrap_or_else(|e| e.into_inner());
            if let Some(CpsHandleEntry::PropSheet(ps)) = g.handles.get_mut(&sheet_id) {
                ps.datablocks.insert(id, data);
                return 1;
            }
            0
        }
        CPSFUNC_QUERY_DATABLOCK => {
            if lparam1 == 0 || lparam2 == 0 {
                return 0;
            }
            let block = std::ptr::read_unaligned(lparam1 as *const CPSUIDATABLOCK);
            if block.pbData.is_null() {
                return 0;
            }
            let id = lparam2 as u32;
            let g = global().lock().unwrap_or_else(|e| e.into_inner());
            if let Some(CpsHandleEntry::PropSheet(ps)) = g.handles.get(&sheet_id) {
                if let Some(data) = ps.datablocks.get(&id) {
                    let cap = block.cbData as usize;
                    let n = cap.min(data.len());
                    if n > 0 {
                        std::ptr::copy_nonoverlapping(data.as_ptr(), block.pbData, n);
                    }
                    return n as isize;
                }
            }
            0
        }
        _ => 0,
    }
}

unsafe fn run_common_propsheet_ui(
    hwnd: HWND,
    callback: LPVOID,
    lparam: isize,
    res: *mut u32,
    unicode: bool,
) -> LONG {
    if callback.is_null() {
        set_last_error(0);
        return ERR_CPSUI_GETLASTERROR;
    }
    let cb_va = callback as usize;
    let sheet_id = alloc_handle(CpsHandleEntry::PropSheet(PropSheetState {
        pages: Vec::new(),
        funcs: Vec::new(),
        start_page: 0,
        result: 0,
        datablocks: HashMap::new(),
    }));
    let cps_handle = sheet_id as HANDLE;

    let mut info = PROPSHEETUI_INFO {
        cbSize: std::mem::size_of::<PROPSHEETUI_INFO>() as u16,
        Version: 0,
        Flags: 0,
        Reason: PROPSHEETUI_REASON_BEFORE_INIT,
        hComPropSheet: std::ptr::null_mut(),
        pfnComPropSheet: std::ptr::null(),
        lParamInit: lparam,
        UserData: 0,
        Result: 0,
    };

    let mut cb_info = info;
    invoke_pfn_propsheetui(cb_va, &mut cb_info, lparam);

    info.Version = PROPSHEETUI_INFO_VERSION;
    info.Flags = if unicode { PSUIINFO_UNICODE } else { 0 };
    info.hComPropSheet = cps_handle;
    info.pfnComPropSheet = cps_callback_ptr();

    cb_info = info;
    cb_info.Reason = PROPSHEETUI_REASON_INIT;
    let init_ret = invoke_pfn_propsheetui(cb_va, &mut cb_info, lparam);
    info.UserData = cb_info.UserData;
    info.Result = cb_info.Result;

    let final_ret: LONG;
    if init_ret <= 0 {
        final_ret = ERR_CPSUI_GETLASTERROR;
    } else {
        let mut header = PROPSHEETUI_INFO_HEADER {
            cbSize: std::mem::size_of::<PROPSHEETUI_INFO_HEADER>() as u16,
            Flags: 0,
            pTitle: std::ptr::null_mut(),
            hWndParent: hwnd,
            hInst: std::ptr::null_mut(),
            hIconOrId: 0,
        };
        cb_info = info;
        cb_info.Reason = PROPSHEETUI_REASON_GET_INFO_HEADER;
        let hdr_ret = invoke_pfn_propsheetui(
            cb_va,
            &mut cb_info,
            (&mut header as *mut PROPSHEETUI_INFO_HEADER) as isize,
        );
        info.UserData = cb_info.UserData;
        info.Result = cb_info.Result;
        if hdr_ret <= 0 {
            final_ret = ERR_CPSUI_GETLASTERROR;
        } else {
            let page_cnt = match global().lock().unwrap_or_else(|e| e.into_inner()).handles.get(&sheet_id) {
                Some(CpsHandleEntry::PropSheet(ps)) => ps.pages.len(),
                _ => 0,
            };
            final_ret = if page_cnt == 0 { ERR_CPSUI_NO_PROPSHEETPAGE } else { CPSUI_OK };
        }
    }

    // Drain child callbacks and pages without holding the lock across callbacks
    let (child_funcs, pages, sheet_result) = {
        let mut g = global().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(CpsHandleEntry::PropSheet(ps)) = g.handles.get_mut(&sheet_id) {
            (
                std::mem::take(&mut ps.funcs),
                std::mem::take(&mut ps.pages),
                ps.result,
            )
        } else {
            (Vec::new(), Vec::new(), 0)
        }
    };

    let destroy_lparam: isize = if final_ret <= 0 { 0 } else { 0x100 };
    info.Reason = PROPSHEETUI_REASON_DESTROY;
    for child in child_funcs {
        let mut dinfo = info;
        dinfo.Flags = if child.unicode { PSUIINFO_UNICODE } else { 0 };
        dinfo.lParamInit = child.lparam;
        dinfo.UserData = child.user_data;
        dinfo.Result = child.result;
        invoke_pfn_propsheetui(child.func_va, &mut dinfo, destroy_lparam);
        free_handle(child.handle);
    }

    cb_info = info;
    if sheet_result != 0 {
        cb_info.Result = sheet_result;
    }
    invoke_pfn_propsheetui(cb_va, &mut cb_info, destroy_lparam);

    for pid in pages {
        free_handle(pid);
    }
    free_handle(sheet_id);

    if !res.is_null() {
        std::ptr::write_unaligned(res, cb_info.Result as u32);
    }
    final_ret
}

pub unsafe extern "win64" fn CommonPropertySheetUIA(
    hwnd: HWND,
    callback: LPVOID,
    lparam: isize,
    res: *mut u32,
) -> LONG {
    if callback.is_null() {
        return CPSUI_CANCEL;
    }
    run_common_propsheet_ui(hwnd, callback, lparam, res, false)
}

pub unsafe extern "win64" fn CommonPropertySheetUIW(
    hwnd: HWND,
    callback: LPVOID,
    lparam: isize,
    res: *mut u32,
) -> LONG {
    run_common_propsheet_ui(hwnd, callback, lparam, res, true)
}

pub unsafe extern "win64" fn GetCPSUIUserData(hdlg: HWND) -> usize {
    global()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .user_data
        .get(&(hdlg as usize))
        .copied()
        .unwrap_or(0)
}

pub unsafe extern "win64" fn SetCPSUIUserData(hdlg: HWND, user_data: usize) -> BOOL {
    if hdlg.is_null() {
        return FALSE;
    }
    global()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .user_data
        .insert(hdlg as usize, user_data);
    TRUE
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::teb::last_error as get_last_error;

    #[test]
    fn compstui_null_callback_and_user_data_and_sheet_ops() {
        unsafe {
            set_last_error(0xDEAD_BEEF);
            let mut res = 0xDEAD_BEEFu32;
            let ret = CommonPropertySheetUIW(std::ptr::null_mut(), std::ptr::null_mut(), 0, &mut res);
            assert_eq!(ret, ERR_CPSUI_GETLASTERROR);
            assert_eq!(res, 0xDEAD_BEEF);
            assert_eq!(get_last_error(), 0);

            // Set/GetCPSUIUserData roundtrip
            let fake_dlg = 0x1234_5678usize as HWND;
            assert_eq!(GetCPSUIUserData(fake_dlg), 0);
            assert_eq!(SetCPSUIUserData(fake_dlg, 0xCAFE_BABE), TRUE);
            assert_eq!(GetCPSUIUserData(fake_dlg), 0xCAFE_BABE);
            assert_eq!(SetCPSUIUserData(std::ptr::null_mut(), 1), FALSE);

            // Direct cps_callback page count, add page, get pages, delete page
            let sheet = alloc_handle(CpsHandleEntry::PropSheet(PropSheetState {
                pages: Vec::new(),
                funcs: Vec::new(),
                start_page: 0,
                result: 0,
                datablocks: HashMap::new(),
            })) as HANDLE;
            assert_eq!(cps_callback(sheet, CPSFUNC_GET_PAGECOUNT, 0, 0), 0);
            let p1 = cps_callback(sheet, CPSFUNC_ADD_HPROPSHEETPAGE, 0x7777, 0);
            assert_ne!(p1, 0);
            assert_eq!(cps_callback(sheet, CPSFUNC_GET_PAGECOUNT, 0, 0), 1);

            let mut out_pages: [HANDLE; 4] = [std::ptr::null_mut(); 4];
            assert_eq!(
                cps_callback(sheet, CPSFUNC_GET_HPSUIPAGES, out_pages.as_mut_ptr() as isize, 4),
                1
            );
            assert_eq!(out_pages[0] as usize, 0x7777);
            assert_eq!(cps_callback(sheet, CPSFUNC_DELETE_HCOMPROPSHEET, p1, 0), 1);
            assert_eq!(cps_callback(sheet, CPSFUNC_GET_PAGECOUNT, 0, 0), 0);
            free_handle(sheet as usize);
        }
    }

    #[test]
    fn compstui_load_string_makelong_and_datablock_struct() {
        unsafe {
            let sheet = alloc_handle(CpsHandleEntry::PropSheet(PropSheetState {
                pages: Vec::new(),
                funcs: Vec::new(),
                start_page: 0,
                result: 0,
                datablocks: HashMap::new(),
            })) as HANDLE;

            // MAKELONG(cchBuf, StringID) where HIWORD >= 0x8000 (64700 = "Setup")
            // arrives sign-extended as a negative LPARAM on Win64.
            let lparam_w = ((64700u32 << 16) | 32u32) as i32 as isize;
            assert!(lparam_w < 0);
            let mut wbuf = [0u16; 32];
            let nw = cps_callback(sheet, CPSFUNC_LOAD_CPSUI_STRINGW, wbuf.as_mut_ptr() as isize, lparam_w);
            assert_eq!(nw, 5);
            assert_eq!(crate::strings::read_wide_z(wbuf.as_ptr(), wbuf.len()), "Setup");

            let lparam_a = ((64764u32 << 16) | 16u32) as i32 as isize;
            let mut abuf = [0u8; 16];
            let na = cps_callback(sheet, CPSFUNC_LOAD_CPSUI_STRINGA, abuf.as_mut_ptr() as isize, lparam_a);
            assert_eq!(na, 5);
            assert_eq!(&abuf[..6], b"Color\0");

            // Zero-capacity buffer must return 0 and MUST NOT write a NUL terminator.
            let mut sentinel_w = [0xBEEFu16; 2];
            let zero_cap = ((64700u32 << 16) | 0u32) as i32 as isize;
            assert_eq!(
                cps_callback(sheet, CPSFUNC_LOAD_CPSUI_STRINGW, sentinel_w.as_mut_ptr() as isize, zero_cap),
                0
            );
            assert_eq!(sentinel_w, [0xBEEF, 0xBEEF]);

            let mut sentinel_a = [0xCCu8; 2];
            assert_eq!(
                cps_callback(sheet, CPSFUNC_LOAD_CPSUI_STRINGA, sentinel_a.as_mut_ptr() as isize, zero_cap),
                0
            );
            assert_eq!(sentinel_a, [0xCC, 0xCC]);

            // str_id == 0 must return 0 (never treat LOWORD as string ID).
            assert_eq!(
                cps_callback(sheet, CPSFUNC_LOAD_CPSUI_STRINGW, sentinel_w.as_mut_ptr() as isize, 64700),
                0
            );
            assert_eq!(sentinel_w, [0xBEEF, 0xBEEF]);

            // CPSFUNC_SET_DATABLOCK / CPSFUNC_QUERY_DATABLOCK via CPSUIDATABLOCK { cbData, pbData }.
            let mut payload: Vec<u8> = (0u8..40u8).collect();
            let set_blk = CPSUIDATABLOCK {
                cbData: payload.len() as u32,
                pbData: payload.as_mut_ptr(),
            };
            assert_eq!(
                cps_callback(sheet, CPSFUNC_SET_DATABLOCK, (&set_blk as *const CPSUIDATABLOCK) as isize, 0x42),
                1
            );

            // Null pbData must fail safely without reading/writing.
            let null_blk = CPSUIDATABLOCK { cbData: 40, pbData: std::ptr::null_mut() };
            assert_eq!(
                cps_callback(sheet, CPSFUNC_SET_DATABLOCK, (&null_blk as *const CPSUIDATABLOCK) as isize, 0x43),
                0
            );
            assert_eq!(
                cps_callback(sheet, CPSFUNC_QUERY_DATABLOCK, (&null_blk as *const CPSUIDATABLOCK) as isize, 0x42),
                0
            );

            let mut out_payload = vec![0xEEu8; 40];
            let qry_blk = CPSUIDATABLOCK {
                cbData: out_payload.len() as u32,
                pbData: out_payload.as_mut_ptr(),
            };
            let copied = cps_callback(
                sheet,
                CPSFUNC_QUERY_DATABLOCK,
                (&qry_blk as *const CPSUIDATABLOCK) as isize,
                0x42,
            );
            assert_eq!(copied, 40);
            assert_eq!(out_payload, payload);
            // Header must remain completely intact.
            assert_eq!(qry_blk.cbData, 40);
            assert_eq!(qry_blk.pbData, out_payload.as_mut_ptr());

            free_handle(sheet as usize);
        }
    }
}
