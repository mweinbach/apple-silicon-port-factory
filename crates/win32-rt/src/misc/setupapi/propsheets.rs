//! SetupAPI device property sheet and wizard page providers:
//! - `SetupDiGetClassDevPropertySheetsA` / `SetupDiGetClassDevPropertySheetsW`
//! - `ExtensionPropSheetPageProc`
//! - `SetupDiGetWizardPage`
//!
//! ABI and struct layouts verified against:
//! - Windows SDK `SetupAPI.h` (`SP_PROPSHEETPAGE_REQUEST`, `SP_INSTALLWIZARD_DATA`,
//!   `SP_ADDPROPERTYPAGE_DATA`, `DIGCDP_FLAG_*`, `SPWPT_SELECTDEVICE`,
//!   `SPWP_USE_DEVINFO_DATA`, `SPPSR_*`, `ERROR_INVALID_PROPPAGE_PROVIDER`)
//! - Wine 12 `include/setupapi.h` and `include/prsht.h` (`PROPSHEETHEADERW/A`)
//! - ReactOS `dll/win32/setupapi/devclass.c` (LGPL-2.1-or-later)
//! - MinGW-w64 `lib32/setupapi.def` (`SetupDiGetClassDevPropertySheetsA/W@24`,
//!   `ExtensionPropSheetPageProc@12`, `SetupDiGetWizardPage@20`)
//!
//! Scope: strictly guest-local. Creates real `comctl32_v6` `HPROPSHEETPAGE`
//! handles, queries guest class/driver `EnumPropPages32`/`BasicProperties32`
//! providers and `SP_ADDPROPERTYPAGE_DATA` class install parameters, and
//! rejects remote property sheet flags (`DIGCDP_FLAG_REMOTE_*`).

use super::cfgmgr::accessible;
use super::*;
use crate::advapi32::{RegCloseKey, RegQueryValueExW};
use crate::kernel32::module::{FreeLibrary, GetProcAddress, LoadLibraryW};
use crate::misc::comctl32_v6::{CreatePropertySheetPageW, DestroyPropertySheetPage};
use crate::strings::to_wide_z;
use std::ptr::{null, null_mut};
use std::sync::OnceLock;

const ERROR_CALL_NOT_IMPLEMENTED: u32 = 120;
const ERROR_NOT_ENOUGH_MEMORY: u32 = 8;
const ERROR_INVALID_PROPPAGE_PROVIDER: u32 = 0xe000_0224;

const PSH_PROPSHEETPAGE: u32 = 0x0008;
const PROPSHEETHEADER_V1_SIZE: u32 = 72;
const PROPSHEETHEADER_OFF_FLAGS: usize = 4;
const PROPSHEETHEADER_OFF_NPAGES: usize = 40;
const PROPSHEETHEADER_OFF_PHPAGE: usize = 56;

const DIGCDP_FLAG_BASIC: u32 = 1;
const DIGCDP_FLAG_ADVANCED: u32 = 2;
const DIGCDP_FLAG_REMOTE_BASIC: u32 = 3;
const DIGCDP_FLAG_REMOTE_ADVANCED: u32 = 4;

const SPPSR_SELECT_DEVICE_RESOURCES: u32 = 1;
const SPPSR_ENUM_BASIC_DEVICE_PROPERTIES: u32 = 2;
const SPPSR_ENUM_ADV_DEVICE_PROPERTIES: u32 = 3;

const SPWPT_SELECTDEVICE: u32 = 1;
const SPWP_USE_DEVINFO_DATA: u32 = 1;

const DIF_ADDPROPERTYPAGE_ADVANCED: u32 = 0x23;
const DIF_ADDPROPERTYPAGE_BASIC: u32 = 0x24;

const DIOCR_INSTALLER: u32 = 1;
const DICS_FLAG_GLOBAL: u32 = 1;
const KEY_QUERY_VALUE: u32 = 0x0001;
const REG_EXPAND_SZ: u32 = 2;

const MAX_INSTALLWIZARD_DYNAPAGES: usize = 20;
const SP_PROPSHEETPAGE_REQUEST_SIZE: usize = 24;
const SP_INSTALLWIZARD_DATA_SIZE: usize = 208;
const SP_ADDPROPERTYPAGE_DATA_SIZE: usize = 192;
const PROPSHEETPAGE_V4_SIZE: usize = 104;

#[repr(C)]
struct SpPropSheetPageRequest {
    cb_size: u32,
    page_requested: u32,
    device_info_set: HANDLE,
    device_info_data: *mut u8,
}
const _: () = assert!(std::mem::size_of::<SpPropSheetPageRequest>() == SP_PROPSHEETPAGE_REQUEST_SIZE);

struct Collector {
    phpage: usize,
    cap: u32,
    n_pages: u32,
    added: u32,
    dont_cancel: bool,
}

unsafe extern "win64" fn add_prop_sheet_page_cb(hpage: usize, lparam: isize) -> BOOL {
    if hpage == 0 || lparam == 0 {
        return FALSE;
    }
    let state = &mut *(lparam as *mut Collector);
    state.added = state.added.saturating_add(1);
    if state.n_pages < state.cap && state.phpage != 0 {
        let slot = (state.phpage as *mut usize).add(state.n_pages as usize);
        slot.write_unaligned(hpage);
        state.n_pages += 1;
        return TRUE;
    }
    if state.dont_cancel {
        // Count the page for RequiredSize without leaking the overflow handle.
        DestroyPropertySheetPage(hpage);
        TRUE
    } else {
        FALSE
    }
}

fn collector_callback_va() -> usize {
    static VA: OnceLock<usize> = OnceLock::new();
    *VA.get_or_init(|| {
        let addr = add_prop_sheet_page_cb as *const () as usize;
        crate::register_native_va(addr as u64, addr);
        addr
    })
}

unsafe fn create_synthetic_page() -> usize {
    let mut psp = [0u8; PROPSHEETPAGE_V4_SIZE];
    psp[0..4].copy_from_slice(&(PROPSHEETPAGE_V4_SIZE as u32).to_le_bytes());
    CreatePropertySheetPageW(psp.as_ptr())
}

/// Property sheet page extension entry point (`setupapi.dll!ExtensionPropSheetPageProc`).
/// Handles `SPPSR_SELECT_DEVICE_RESOURCES (1)` by creating a `comctl32`
/// `HPROPSHEETPAGE` and delivering it to `add_page_proc`.
pub unsafe extern "win64" fn ExtensionPropSheetPageProc(
    request: *const u8,
    add_page_proc: usize,
    lparam: isize,
) -> BOOL {
    if !accessible(request as usize, SP_PROPSHEETPAGE_REQUEST_SIZE, false)
        || !crate::kernel32::threadpool::valid_callback(add_page_proc)
    {
        set_err(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let req = request.cast::<SpPropSheetPageRequest>().read_unaligned();
    if req.cb_size as usize != SP_PROPSHEETPAGE_REQUEST_SIZE {
        set_err(ERROR_INVALID_USER_BUFFER);
        return FALSE;
    }
    if req.page_requested != SPPSR_SELECT_DEVICE_RESOURCES {
        set_err(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    if let Err(err) = devices::entry(req.device_info_set, req.device_info_data, false) {
        set_err(err);
        return FALSE;
    }
    let hpage = create_synthetic_page();
    if hpage == 0 {
        set_err(ERROR_NOT_ENOUGH_MEMORY);
        return FALSE;
    }
    let accepted = crate::call_guest8(
        add_page_proc,
        hpage as u64,
        lparam as u64,
        0,
        0,
        0,
        0,
        0,
        0,
    ) as BOOL;
    if accepted == FALSE {
        DestroyPropertySheetPage(hpage);
        return FALSE;
    }
    set_err(0);
    TRUE
}

/// Return a `HPROPSHEETPAGE` handle for `SPWPT_SELECTDEVICE` wizard integration.
pub unsafe extern "win64" fn SetupDiGetWizardPage(
    set: HANDLE,
    dev_info: *const u8,
    install_wizard_data: *const u8,
    page_type: u32,
    flags: u32,
) -> usize {
    if page_type != SPWPT_SELECTDEVICE {
        set_err(ERROR_INVALID_PARAMETER);
        return 0;
    }
    if flags & !SPWP_USE_DEVINFO_DATA != 0 {
        set_err(ERROR_INVALID_FLAGS);
        return 0;
    }
    if install_wizard_data.is_null() {
        set_err(ERROR_INVALID_PARAMETER);
        return 0;
    }
    if !accessible(install_wizard_data as usize, SP_INSTALLWIZARD_DATA_SIZE, false)
        || install_wizard_data.cast::<u32>().read_unaligned() != 8
    {
        set_err(ERROR_INVALID_USER_BUFFER);
        return 0;
    }
    if flags & SPWP_USE_DEVINFO_DATA != 0 || !dev_info.is_null() {
        if let Err(err) = devices::entry(set, dev_info, false) {
            set_err(err);
            return 0;
        }
    } else if let Err(err) = devices::set_class(set) {
        set_err(err);
        return 0;
    }
    let hpage = create_synthetic_page();
    if hpage == 0 {
        set_err(ERROR_NOT_ENOUGH_MEMORY);
        return 0;
    }
    set_err(0);
    hpage
}

unsafe fn query_reg_string(hkey: HANDLE, value_name: &str) -> Option<String> {
    if hkey == INVALID_HANDLE_VALUE || hkey.is_null() {
        return None;
    }
    let name = to_wide_z(value_name);
    let mut ty = 0u32;
    let mut len = 0u32;
    let rc = RegQueryValueExW(hkey, name.as_ptr(), null_mut(), &mut ty, null_mut(), &mut len);
    if rc != 0 || !matches!(ty, REG_SZ | REG_EXPAND_SZ) || len < 2 || len > 65536 {
        return None;
    }
    let mut raw = vec![0u8; len as usize];
    let mut read_len = len;
    if RegQueryValueExW(
        hkey,
        name.as_ptr(),
        null_mut(),
        &mut ty,
        raw.as_mut_ptr(),
        &mut read_len,
    ) != 0
    {
        return None;
    }
    let units: Vec<u16> = raw[..read_len as usize]
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .take_while(|&u| u != 0)
        .collect();
    let s = String::from_utf16_lossy(&units).trim().to_owned();
    (!s.is_empty()).then_some(s)
}

unsafe fn invoke_provider(
    spec: &str,
    request: &SpPropSheetPageRequest,
    collector: &mut Collector,
) -> Result<(), u32> {
    let (dll_raw, proc_raw) = spec
        .split_once(',')
        .ok_or(ERROR_INVALID_PROPPAGE_PROVIDER)?;
    let dll = dll_raw.trim().trim_matches('"');
    let proc_name = proc_raw.trim();
    if dll.is_empty() || proc_name.is_empty() || !proc_name.is_ascii() {
        return Err(ERROR_INVALID_PROPPAGE_PROVIDER);
    }
    let dll_w = to_wide_z(dll);
    let hmod = LoadLibraryW(dll_w.as_ptr());
    if hmod.is_null() {
        return Err(ERROR_INVALID_PROPPAGE_PROVIDER);
    }
    let mut proc_c = Vec::with_capacity(proc_name.len() + 1);
    proc_c.extend_from_slice(proc_name.as_bytes());
    proc_c.push(0);
    let proc_ptr = GetProcAddress(hmod, proc_c.as_ptr());
    if proc_ptr.is_null() {
        FreeLibrary(hmod);
        return Err(ERROR_INVALID_PROPPAGE_PROVIDER);
    }
    let before = collector.added;
    let cb_va = collector_callback_va();
    let _ = crate::call_guest8(
        proc_ptr as usize,
        request as *const SpPropSheetPageRequest as u64,
        cb_va as u64,
        collector as *mut Collector as u64,
        0,
        0,
        0,
        0,
        0,
    );
    if collector.added == before {
        FreeLibrary(hmod);
    }
    Ok(())
}

unsafe fn get_class_dev_property_sheets(
    set: HANDLE,
    dev_info: *const u8,
    psh: *mut u8,
    page_list_size: u32,
    required_size: *mut u32,
    sheet_type: u32,
) -> BOOL {
    if psh.is_null() {
        set_err(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    if !required_size.is_null() && !accessible(required_size as usize, 4, true) {
        set_err(ERROR_INVALID_USER_BUFFER);
        return FALSE;
    }
    if !accessible(psh as usize, PROPSHEETHEADER_V1_SIZE as usize, true) {
        set_err(ERROR_INVALID_USER_BUFFER);
        return FALSE;
    }
    let dw_size = psh.cast::<u32>().read_unaligned();
    if dw_size < PROPSHEETHEADER_V1_SIZE {
        set_err(ERROR_INVALID_USER_BUFFER);
        return FALSE;
    }
    let dw_flags = psh.add(PROPSHEETHEADER_OFF_FLAGS).cast::<u32>().read_unaligned();
    if dw_flags & PSH_PROPSHEETPAGE != 0 {
        set_err(ERROR_INVALID_FLAGS);
        return FALSE;
    }
    let (reg_value, page_req, dif_code) = match sheet_type {
        DIGCDP_FLAG_BASIC => (
            "BasicProperties32",
            SPPSR_ENUM_BASIC_DEVICE_PROPERTIES,
            DIF_ADDPROPERTYPAGE_BASIC,
        ),
        DIGCDP_FLAG_ADVANCED => (
            "EnumPropPages32",
            SPPSR_ENUM_ADV_DEVICE_PROPERTIES,
            DIF_ADDPROPERTYPAGE_ADVANCED,
        ),
        DIGCDP_FLAG_REMOTE_BASIC | DIGCDP_FLAG_REMOTE_ADVANCED => {
            set_err(ERROR_CALL_NOT_IMPLEMENTED);
            return FALSE;
        }
        _ => {
            set_err(ERROR_INVALID_PARAMETER);
            return FALSE;
        }
    };

    let class_guid = if !dev_info.is_null() {
        match devices::entry(set, dev_info, false) {
            Ok(entry) => *entry.class_guid(),
            Err(err) => {
                set_err(err);
                return FALSE;
            }
        }
    } else {
        match devices::set_class(set) {
            Ok(Some(guid)) => guid,
            Ok(None) => {
                set_err(ERROR_INVALID_PARAMETER);
                return FALSE;
            }
            Err(err) => {
                set_err(err);
                return FALSE;
            }
        }
    };

    let initial_pages = psh
        .add(PROPSHEETHEADER_OFF_NPAGES)
        .cast::<u32>()
        .read_unaligned();
    let phpage = psh
        .add(PROPSHEETHEADER_OFF_PHPAGE)
        .cast::<usize>()
        .read_unaligned();
    if page_list_size > 0 && phpage == 0 {
        set_err(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    if page_list_size > 0 && !accessible(phpage, page_list_size as usize * 8, true) {
        set_err(ERROR_INVALID_USER_BUFFER);
        return FALSE;
    }

    // Collect provider specs before invoking any guest callback.
    let mut providers: Vec<String> = Vec::new();
    let class_key = SetupDiOpenClassRegKeyExW(
        class_guid.as_ptr(),
        KEY_QUERY_VALUE,
        DIOCR_INSTALLER,
        null(),
        null_mut(),
    );
    if class_key != INVALID_HANDLE_VALUE {
        if let Some(spec) = query_reg_string(class_key, reg_value) {
            providers.push(spec);
        }
        RegCloseKey(class_key);
    }
    if !dev_info.is_null() {
        let drv_key = SetupDiOpenDevRegKey(
            set,
            dev_info,
            DICS_FLAG_GLOBAL,
            0,
            DIREG_DRV,
            KEY_QUERY_VALUE,
        );
        if drv_key != INVALID_HANDLE_VALUE {
            if let Some(spec) = query_reg_string(drv_key, reg_value) {
                providers.push(spec);
            }
            RegCloseKey(drv_key);
        }
    }

    let request = SpPropSheetPageRequest {
        cb_size: SP_PROPSHEETPAGE_REQUEST_SIZE as u32,
        page_requested: page_req,
        device_info_set: set,
        device_info_data: dev_info as *mut u8,
    };
    let mut collector = Collector {
        phpage,
        cap: page_list_size,
        n_pages: initial_pages,
        added: 0,
        dont_cancel: !required_size.is_null(),
    };

    for spec in &providers {
        if let Err(err) = invoke_provider(spec, &request, &mut collector) {
            set_err(err);
            return FALSE;
        }
    }

    // Also include any pre-staged SP_ADDPROPERTYPAGE_DATA dynamic pages for this DIF.
    let mut add_data = [0u8; SP_ADDPROPERTYPAGE_DATA_SIZE];
    add_data[0..4].copy_from_slice(&8u32.to_le_bytes());
    let mut got_size = 0u32;
    if SetupDiGetClassInstallParamsW(
        set,
        dev_info,
        add_data.as_mut_ptr(),
        SP_ADDPROPERTYPAGE_DATA_SIZE as u32,
        &mut got_size,
    ) != FALSE
        && got_size as usize == SP_ADDPROPERTYPAGE_DATA_SIZE
    {
        let fn_code = add_data.as_ptr().add(4).cast::<u32>().read_unaligned();
        if fn_code == dif_code {
            let num = (add_data.as_ptr().add(176).cast::<u32>().read_unaligned() as usize)
                .min(MAX_INSTALLWIZARD_DYNAPAGES);
            for i in 0..num {
                let hpage = add_data
                    .as_ptr()
                    .add(16 + i * 8)
                    .cast::<usize>()
                    .read_unaligned();
                if hpage != 0 {
                    collector.added = collector.added.saturating_add(1);
                    if collector.n_pages < collector.cap && collector.phpage != 0 {
                        let slot = (collector.phpage as *mut usize).add(collector.n_pages as usize);
                        slot.write_unaligned(hpage);
                        collector.n_pages += 1;
                    }
                }
            }
        }
    }

    psh.add(PROPSHEETHEADER_OFF_NPAGES)
        .cast::<u32>()
        .write_unaligned(collector.n_pages);
    if !required_size.is_null() {
        required_size.write_unaligned(collector.added);
    }

    if initial_pages.saturating_add(collector.added) <= page_list_size {
        set_err(0);
        TRUE
    } else {
        set_err(ERROR_INSUFFICIENT_BUFFER);
        FALSE
    }
}

pub unsafe extern "win64" fn SetupDiGetClassDevPropertySheetsA(
    set: HANDLE,
    dev_info: *const u8,
    psh: *mut u8,
    page_list_size: u32,
    required_size: *mut u32,
    sheet_type: u32,
) -> BOOL {
    get_class_dev_property_sheets(set, dev_info, psh, page_list_size, required_size, sheet_type)
}

pub unsafe extern "win64" fn SetupDiGetClassDevPropertySheetsW(
    set: HANDLE,
    dev_info: *const u8,
    psh: *mut u8,
    page_list_size: u32,
    required_size: *mut u32,
    sheet_type: u32,
) -> BOOL {
    get_class_dev_property_sheets(set, dev_info, psh, page_list_size, required_size, sheet_type)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::teb::last_error;

    unsafe extern "win64" fn accept_page_cb(hpage: usize, lparam: isize) -> BOOL {
        let out = lparam as *mut usize;
        out.write_unaligned(hpage);
        TRUE
    }

    unsafe extern "win64" fn reject_page_cb(hpage: usize, lparam: isize) -> BOOL {
        let out = lparam as *mut usize;
        out.write_unaligned(hpage);
        FALSE
    }

    #[test]
    fn extension_proc_and_wizard_page_create_and_validate_handles() {
        unsafe {
            let class = crate::com::guid("99887766-5544-3322-1100-aabbccddeeff").to_bytes();
            let set = SetupDiCreateDeviceInfoList(class.as_ptr(), null_mut());
            assert_ne!(set, INVALID_HANDLE_VALUE);
            let mut dd = [0u8; 32];
            dd[0] = 32;
            let name = to_wide_z("PSHEETDEV");
            assert_eq!(
                SetupDiCreateDeviceInfoW(
                    set,
                    name.as_ptr(),
                    class.as_ptr(),
                    null(),
                    null_mut(),
                    1,
                    dd.as_mut_ptr()
                ),
                TRUE
            );

            // 1. ExtensionPropSheetPageProc creates a destroyable HPROPSHEETPAGE (unaligned req).
            let mut req_raw = [0xAAu8; SP_PROPSHEETPAGE_REQUEST_SIZE + 2];
            let req = req_raw.as_mut_ptr().add(1);
            req.cast::<u32>()
                .write_unaligned(SP_PROPSHEETPAGE_REQUEST_SIZE as u32);
            req.add(4)
                .cast::<u32>()
                .write_unaligned(SPPSR_SELECT_DEVICE_RESOURCES);
            req.add(8).cast::<HANDLE>().write_unaligned(set);
            req.add(16).cast::<*mut u8>().write_unaligned(dd.as_mut_ptr());

            let mut received = 0usize;
            assert_eq!(
                ExtensionPropSheetPageProc(
                    req,
                    accept_page_cb as *const () as usize,
                    &mut received as *mut usize as isize
                ),
                TRUE
            );
            assert_ne!(received, 0);
            assert_eq!(DestroyPropertySheetPage(received), TRUE);

            // Rejected callback destroys the page automatically.
            let mut rejected = 0usize;
            assert_eq!(
                ExtensionPropSheetPageProc(
                    req,
                    reject_page_cb as *const () as usize,
                    &mut rejected as *mut usize as isize
                ),
                FALSE
            );
            assert_ne!(rejected, 0);
            assert_eq!(DestroyPropertySheetPage(rejected), FALSE);

            // Wrong PageRequested fails.
            req.add(4)
                .cast::<u32>()
                .write_unaligned(SPPSR_ENUM_ADV_DEVICE_PROPERTIES);
            assert_eq!(
                ExtensionPropSheetPageProc(
                    req,
                    accept_page_cb as *const () as usize,
                    &mut received as *mut usize as isize
                ),
                FALSE
            );
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);

            // 2. SetupDiGetWizardPage returns a valid HPROPSHEETPAGE and rejects bad flags/type.
            let mut wiz_raw = [0u8; SP_INSTALLWIZARD_DATA_SIZE + 2];
            let wiz = wiz_raw.as_mut_ptr().add(1);
            wiz.cast::<u32>().write_unaligned(8); // SP_CLASSINSTALL_HEADER.cbSize
            wiz.add(4).cast::<u32>().write_unaligned(0x10); // DIF_INSTALLWIZARD
            let wpage = SetupDiGetWizardPage(
                set,
                dd.as_ptr(),
                wiz,
                SPWPT_SELECTDEVICE,
                SPWP_USE_DEVINFO_DATA,
            );
            assert_ne!(wpage, 0);
            assert_eq!(DestroyPropertySheetPage(wpage), TRUE);

            assert_eq!(SetupDiGetWizardPage(set, dd.as_ptr(), wiz, 99, 0), 0);
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);
            assert_eq!(
                SetupDiGetWizardPage(set, dd.as_ptr(), wiz, SPWPT_SELECTDEVICE, 0x80),
                0
            );
            assert_eq!(last_error(), ERROR_INVALID_FLAGS);

            assert_eq!(SetupDiDestroyDeviceInfoList(set), TRUE);
        }
    }

    #[test]
    fn get_class_dev_property_sheets_collects_dynamic_pages_and_validates_buffers() {
        unsafe {
            let class = crate::com::guid("11223344-5566-7788-99aa-bbccddeeff00").to_bytes();
            let set = SetupDiCreateDeviceInfoList(class.as_ptr(), null_mut());
            assert_ne!(set, INVALID_HANDLE_VALUE);
            let mut dd = [0u8; 32];
            dd[0] = 32;
            let name = to_wide_z("CLASSPSH");
            assert_eq!(
                SetupDiCreateDeviceInfoW(
                    set,
                    name.as_ptr(),
                    class.as_ptr(),
                    null(),
                    null_mut(),
                    1,
                    dd.as_mut_ptr()
                ),
                TRUE
            );

            // Stage one dynamic page in SP_ADDPROPERTYPAGE_DATA for DIF_ADDPROPERTYPAGE_ADVANCED.
            let page = create_synthetic_page();
            assert_ne!(page, 0);
            let mut add_params = [0u8; SP_ADDPROPERTYPAGE_DATA_SIZE];
            add_params[0..4].copy_from_slice(&8u32.to_le_bytes());
            add_params[4..8].copy_from_slice(&DIF_ADDPROPERTYPAGE_ADVANCED.to_le_bytes());
            add_params[16..24].copy_from_slice(&page.to_le_bytes());
            add_params[176..180].copy_from_slice(&1u32.to_le_bytes());
            assert_eq!(
                SetupDiSetClassInstallParamsW(
                    set,
                    dd.as_ptr(),
                    add_params.as_ptr(),
                    SP_ADDPROPERTYPAGE_DATA_SIZE as u32
                ),
                TRUE
            );

            // Insufficient buffer reports RequiredSize = 1 and ERROR_INSUFFICIENT_BUFFER.
            let mut pages = [0usize; 4];
            let mut psh_raw = [0u8; 98];
            let psh = psh_raw.as_mut_ptr().add(1);
            psh.cast::<u32>().write_unaligned(96);
            psh.add(PROPSHEETHEADER_OFF_PHPAGE)
                .cast::<usize>()
                .write_unaligned(pages.as_mut_ptr() as usize);
            let mut req_raw = [0xCCu8; 6];
            let req = req_raw.as_mut_ptr().add(1).cast::<u32>();

            assert_eq!(
                SetupDiGetClassDevPropertySheetsW(
                    set,
                    dd.as_ptr(),
                    psh,
                    0,
                    req,
                    DIGCDP_FLAG_ADVANCED
                ),
                FALSE
            );
            assert_eq!(last_error(), ERROR_INSUFFICIENT_BUFFER);
            assert_eq!(req.read_unaligned(), 1);
            assert_eq!((req_raw[0], req_raw[5]), (0xCC, 0xCC));

            // Sufficient buffer populates phpage[0] and increments nPages.
            assert_eq!(
                SetupDiGetClassDevPropertySheetsA(
                    set,
                    dd.as_ptr(),
                    psh,
                    4,
                    req,
                    DIGCDP_FLAG_ADVANCED
                ),
                TRUE
            );
            assert_eq!(req.read_unaligned(), 1);
            assert_eq!(
                psh.add(PROPSHEETHEADER_OFF_NPAGES)
                    .cast::<u32>()
                    .read_unaligned(),
                1
            );
            assert_eq!(pages[0], page);

            // PSH_PROPSHEETPAGE rejected with ERROR_INVALID_FLAGS; remote rejected.
            psh.add(PROPSHEETHEADER_OFF_FLAGS)
                .cast::<u32>()
                .write_unaligned(PSH_PROPSHEETPAGE);
            assert_eq!(
                SetupDiGetClassDevPropertySheetsW(
                    set,
                    dd.as_ptr(),
                    psh,
                    4,
                    req,
                    DIGCDP_FLAG_ADVANCED
                ),
                FALSE
            );
            assert_eq!(last_error(), ERROR_INVALID_FLAGS);

            psh.add(PROPSHEETHEADER_OFF_FLAGS)
                .cast::<u32>()
                .write_unaligned(0);
            assert_eq!(
                SetupDiGetClassDevPropertySheetsW(
                    set,
                    dd.as_ptr(),
                    psh,
                    4,
                    req,
                    DIGCDP_FLAG_REMOTE_ADVANCED
                ),
                FALSE
            );
            assert_eq!(last_error(), ERROR_CALL_NOT_IMPLEMENTED);

            assert_eq!(DestroyPropertySheetPage(page), TRUE);
            assert_eq!(SetupDiDestroyDeviceInfoList(set), TRUE);
        }
    }
}
