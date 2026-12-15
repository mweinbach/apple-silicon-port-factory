//! Retail Windows 10 x64 `cryptui.dll` guest-local implementations replacing
//! Wine 12 stub declarations in `db/wine12_exports.tsv`.
//!
//! # Factual ABI & behavior evidence (retail Windows x64 `cryptui.dll`, `xcrun llvm-objdump -p/-d`)
//! - `CryptUIGetCertificatePropertiesPagesW` (Wine `#26`, retail `#43`, RVA `0x2ea40`) &
//!   `CryptUIGetCertificatePropertiesPagesA` (Wine `#25`, retail `#42`, RVA `0x2ea30` -> jumps to `W`):
//!   `(pCertViewInfo: *const CRYPTUI_VIEWCERTIFICATEPROPERTIES_STRUCTW/A, pfPropertiesChanged: *mut BOOL,
//!   ppPropSheetPages: *mut *mut PROPSHEETPAGEW/A, pcPropSheetPages: *mut u32) -> BOOL`.
//!   Validates the 88-byte (`0x58`) input struct (`dwSize == 0x58`, non-null `pCertContext`,
//!   readable `rghStores[0..cStores]`, optional executable `pfnPropSheetCallback`), resets
//!   `*pfPropertiesChanged = FALSE` when non-null, clones the struct with duplicated
//!   `PCCERT_CONTEXT` (`CertDuplicateCertificateContext`) and duplicated `HCERTSTORE`s
//!   (`CertDuplicateStore`) into an 88-byte (`0x58`) `LocalAlloc` helper block, queries
//!   `crypt32`'s `"CryptUIDlgClientCertPropPagesCallback"` OID function set (RVA `0x2a6f4`)
//!   for up to 20 extension `PROPSHEETPAGEW`s per provider, and allocates a `LocalAlloc(LPTR)`
//!   array of `4 + cExtPages` 104-byte (`0x68`) `PROPSHEETPAGEW` structs (`dwFlags = 0x80`
//!   `PSP_USECALLBACK`, built-in template IDs `0x89`/`0x9c`/`0x9f`/`0xa1`, distinct
//!   guest-callable `pfnDlgProc`s, and page 0 `pfnCallback` at RVA `0x2a630`).
//!   Page 0's `pfnCallback(hwnd, uMsg, ppsp)` forwards `(hwnd, uMsg, pvCallbackData)` to the
//!   caller's checked `pfnPropSheetCallback` and, on `PSPCB_RELEASE` (`1`), releases the
//!   duplicated certificate, duplicated stores, cloned struct, and helper block.
//! - `CryptUIFreeCertificatePropertiesPagesA` / `W` (Wine `#21`/`#22`, retail `#38`/`#39`, RVA `0x2ea00`) &
//!   `CryptUIFreeViewSignaturesPagesA` / `W` (Wine `#23`/`#24`, retail `#40`/`#41`, RVA `0x2ea00`):
//!   `(pPropSheetPages: *mut PROPSHEETPAGE, cPropSheetPages: u32) -> BOOL`.
//!   All four share RVA `0x2ea00` in retail `cryptui.dll`: calls `LocalFree(pPropSheetPages)`
//!   and returns `TRUE` (leaving `GetLastError() == ERROR_INVALID_HANDLE` on invalid/double-freed
//!   non-null pointers without crashing, and preserving helper lifetime until `PSPCB_RELEASE`).
//! - `CryptUIGetViewSignaturesPagesW` (Wine `#28`, retail `#45`, RVA `0x3c980`) &
//!   `CryptUIGetViewSignaturesPagesA` (Wine `#27`, retail `#44`, RVA `0x3c8c0`):
//!   `(pSigInfo: *const CRYPTUI_VIEWSIGNATURES_STRUCTW/A, ppPropSheetPages: *mut *mut PROPSHEETPAGEW/A,
//!   pcPropSheetPages: *mut u32) -> BOOL`.
//!   Validates the 120-byte (`0x78`) input struct (`dwSize == 0x78`, else `E_INVALIDARG`).
//!   `A` converts ANSI `szFileName` (`+0x38`) to UTF-16 and delegates to `W`. Clones the struct
//!   (RVA `0x39dd4`: duplicates `szFileName`, sets `hFile = INVALID_HANDLE_VALUE`, duplicates
//!   `cStores` stores, clones `CRYPT_DATA_BLOB` for `choice == 1` or duplicates `HCRYPTMSG` via
//!   `CryptMsgDuplicate` for `choice == 2`), opens a backing `HCERTSTORE` via
//!   `CertOpenStore(CERT_STORE_PROV_PKCS7=5, ...)` (`choice == 1`) or
//!   `CertOpenStore(CERT_STORE_PROV_MSG=1, ...)` (`choice == 2`), stores it in a 32-byte (`0x20`)
//!   `LocalAlloc` state block (`+0x00` cloned struct, `+0x10` `fFree = 1`, `+0x18` `hStore`),
//!   and returns 1 `LocalAlloc(LPTR)` 104-byte `PROPSHEETPAGEW` (`dwFlags = 0x80`, template
//!   `0x91`, guest-callable `pfnDlgProc`, and page 0 `pfnCallback` at RVA `0x3c150` which invokes
//!   `pfnPropSheetCallback(hwnd, uMsg, pvCallbackData)` and frees all owned handles/buffers on
//!   `PSPCB_RELEASE`).
//! - `CryptUIDlgFreeCAContext` (Wine `#3`, retail `#18`, RVA `0x30120`):
//!   `(pCAContext: *const CRYPTUI_CA_CONTEXT) -> BOOL`.
//!   Accepts `NULL` (returns `TRUE`), validates 24-byte readable guest memory for non-null
//!   pointers (`ERROR_INVALID_PARAMETER` -> `FALSE` if unmapped), frees non-null `LocalAlloc`'d
//!   `pwszCAName` (`+0x08`), `pwszCAMachineName` (`+0x10`), and `pCAContext` via `LocalFree`,
//!   and returns `TRUE`.
//!
//! # Reassessed & withheld `cryptui.dll` Wine 12 stubs (22 of 31 remain withheld)
//! - Interactive-UI-only / failure-only dialogs & launchers (9 retail exports):
//!   `CryptUIDlgViewCertificatePropertiesA/W` (`0x2e5d0`/`0x2e690`),
//!   `CryptUIDlgViewCRLA/W` (`0x38440`/`0x384e0`), and `CryptUIDlgViewCTLA/W` (`0x38780`/`0x38830`)
//!   all invoke `comctl32!PropertySheetW` (`0x180013c48`) and return `TRUE` iff `PropertySheetW >= 1`;
//!   with non-interactive `comctl32_v6::PropertySheetW` always returning `0`, they would be strictly
//!   failure-only. `CryptUIStartCertMgr` (`0x254c0`) launches `CryptUIDlgCertMgr` with a zeroed
//!   40-byte struct and unconditionally returns `0`. `CryptUIDlgSelectCA` (`0x301f0`) always runs
//!   modal `DialogBoxParamW` (resource `0xdd`) and optional AD CA lookup, so it can never return a
//!   selected CA context non-interactively. `ACUIProviderInvokeUI` (`0x3fa80`) constructs an
//!   Authenticode interactive trust UI dialog (`IACUIControl`) with no non-UI success path.
//! - External wizard-extension DLL forwarder (1 retail export):
//!   `CryptUIWizBuildCTL` (`0x3d2c0`) contains no built-in CTL builder; it reads
//!   `HKLM\SOFTWARE\Microsoft\Cryptography\UserInterface\WizardExtension`, loads that external DLL,
//!   resolves `GetFunctionTable`, and dispatches slot `1`, failing with `ERROR_FILE_NOT_FOUND`
//!   when no extension DLL is installed.
//! - Absent from retail Windows 10 x64 `cryptui.dll` (Wine declaration
//!   ordinals below). The COM cache helper and WizardFree use Win7 SP1
//!   AMD64 contracts, where their retail ordinals were 50 and 54.
//!   `CryptUIWizCertRequest` (`#31`), `CryptUIWizCreateCertRequestNoDS` (`#32`),
//!   `CryptUIWizFreeCertRequestNoDS` (`#35`), `CryptUIWizQueryCertRequestNoDS` (`#38`),
//!   `CryptUIWizSubmitCertRequestNoDS` (`#39`), `EnrollmentCOMObjectFactory_getInstance` (`#42`),
//!   `I_CryptUIProtect` (`#43`), `I_CryptUIProtectFailure` (`#44`), `LocalEnroll` (`#45`),
//!   `LocalEnrollNoDS` (`#46`), `RetrievePKCS7FromCA` (`#47`), `WizardFree` (`#48`).
//!
//! # Scope and limitations
//! - Strictly guest-local using existing `crypt32`, `kernel32`, and `comctl32` providers.
//! - Page `pfnDlgProc` handlers provide Win32 default dialog message handling (`WM_INITDIALOG` ->
//!   `1`, other messages -> `0`) without interactive property-sheet control rendering.
//! - OID extension page discovery queries `crypt32`'s `"CryptUIDlgClientCertPropPagesCallback"`
//!   set (both in-process `CryptInstallOIDFunctionAddress` default entries and registry DLL list
//!   via `CryptGetDefaultOIDDllList` / `CryptGetDefaultOIDFunctionAddress`) without loading
//!   arbitrary host DLLs from disk.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use crate::kernel32::memory::{read_terminated_bytes, LocalAlloc, LocalFree};
use crate::kernel32::module::GetModuleHandleW;
use crate::kernel32::string::mb_to_wide;
use crate::kernel32::threadpool::valid_callback;
use crate::kernel32::threads::CloseHandle;
use crate::misc::crypt32;
use crate::misc::wintrust::CertContext;
use crate::strings::to_wide_z;
use crate::teb::{last_error, set_last_error};
use crate::types::{
    err, BOOL, E_INVALIDARG, E_OUTOFMEMORY, FALSE, HANDLE, HINSTANCE, HWND, INVALID_HANDLE_VALUE,
    LPCSTR, LPCWSTR, TRUE,
};
use crate::user32::guest;
use crate::user32::{LPARAM, LRESULT, WPARAM};
use std::collections::HashMap;
use std::ffi::c_void;
use std::ptr::{null, null_mut, read_unaligned, write_unaligned};
use std::sync::{Arc, LazyLock, Mutex};

const LPTR: u32 = 0x0040;
const CP_ACP: u32 = 0;

const X509_ASN_ENCODING: u32 = 0x0000_0001;
const PKCS_7_ASN_ENCODING: u32 = 0x0001_0000;
const CERT_STORE_PROV_MSG: usize = 1;
const CERT_STORE_PROV_PKCS7: usize = 5;

const PSP_USECALLBACK: u32 = 0x0000_0080;
const PSPCB_RELEASE: u32 = 1;
const WM_INITDIALOG: u32 = 0x0110;

const CERT_PROPS_TEMPLATE_GENERAL: usize = 0x89;
const CERT_PROPS_TEMPLATE_DETAILS: usize = 0x9c;
const CERT_PROPS_TEMPLATE_HIERARCHY: usize = 0x9f;
const CERT_PROPS_TEMPLATE_CTL: usize = 0xa1;
const VIEW_SIG_TEMPLATE: usize = 0x91;

const VIEW_SIG_CHOICE_NONE: u16 = 0;
const VIEW_SIG_CHOICE_BLOB: u16 = 1;
const VIEW_SIG_CHOICE_MSG: u16 = 2;

const MAX_STORES: u32 = 0x1000;
const MAX_EXT_PAGES_PER_PROVIDER: usize = 20;
const MAX_TOTAL_EXT_PAGES: usize = 0xFF;
const MAX_OID_PROVIDERS: usize = 64;
const MAX_STRING_UNITS: usize = 32768;
const MAX_SIG_BLOB_BYTES: u32 = 16 * 1024 * 1024;
const ERROR_ARITHMETIC_OVERFLOW: u32 = 534; // 0x216

const OID_CERT_PROP_PAGES_CALLBACK: &[u8] = b"CryptUIDlgClientCertPropPagesCallback\0";

// Page descriptors and their helper blocks are guest-writable. Keep ownership
// records separately and pin them until the last in-flight callback returns.
struct PageResources {
    callback: usize,
    data: usize,
    helper: usize,
    info: usize,
    stores: Vec<usize>,
    store_array: usize,
    cert: usize,
    message: usize,
    blob: usize,
    filename: usize,
    store: usize,
}

impl Drop for PageResources {
    fn drop(&mut self) {
        unsafe {
            if self.store != 0 {
                crypt32::CertCloseStore(self.store as HANDLE, 0);
            }
            if self.message != 0 {
                crypt32::CryptMsgClose(self.message as HANDLE);
            }
            if self.cert != 0 {
                crypt32::CertFreeCertificateContext(self.cert as HANDLE);
            }
            for &h in &self.stores {
                if h != 0 {
                    crypt32::CertCloseStore(h as HANDLE, 0);
                }
            }
            for address in [
                self.store_array,
                self.filename,
                self.blob,
                self.info,
                self.helper,
            ] {
                if address != 0 {
                    LocalFree(address as HANDLE);
                }
            }
        }
    }
}

type PageMap = LazyLock<Mutex<HashMap<usize, Arc<PageResources>>>>;
static CERT_PROPS_STATES: PageMap = LazyLock::new(|| Mutex::new(HashMap::new()));
static VIEW_SIG_STATES: PageMap = LazyLock::new(|| Mutex::new(HashMap::new()));

unsafe fn page_callback(map: &PageMap, hwnd: HWND, msg: u32, page: *mut PropSheetPage) -> u32 {
    if !guest::valid(page as usize, std::mem::size_of::<PropSheetPage>(), false) {
        return 1;
    }
    let key = page.read_unaligned().l_param as usize;
    let entry = {
        let mut pages = map.lock().unwrap_or_else(|e| e.into_inner());
        if msg == PSPCB_RELEASE {
            pages.remove(&key)
        } else {
            pages.get(&key).cloned()
        }
    };
    if let Some(owner) = entry {
        if valid_callback(owner.callback) {
            crate::call_guest8(
                owner.callback,
                hwnd as u64,
                msg as u64,
                owner.data as u64,
                0,
                0,
                0,
                0,
                0,
            );
        }
    }
    1
}

#[repr(C)]
#[derive(Clone, Copy)]
struct PropSheetPage {
    dw_size: u32,
    dw_flags: u32,
    h_instance: HINSTANCE,
    psz_template: usize,
    psz_icon: usize,
    psz_title: usize,
    pfn_dlg_proc: usize,
    l_param: isize,
    pfn_callback: usize,
    pc_ref_parent: *mut u32,
    psz_header_title: usize,
    psz_header_sub_title: usize,
    h_act_ctx: HANDLE,
    hbm_header: usize,
}
const _: () = assert!(std::mem::size_of::<PropSheetPage>() == 0x68);

impl PropSheetPage {
    const fn zeroed() -> Self {
        Self {
            dw_size: 0,
            dw_flags: 0,
            h_instance: null_mut(),
            psz_template: 0,
            psz_icon: 0,
            psz_title: 0,
            pfn_dlg_proc: 0,
            l_param: 0,
            pfn_callback: 0,
            pc_ref_parent: null_mut(),
            psz_header_title: 0,
            psz_header_sub_title: 0,
            h_act_ctx: null_mut(),
            hbm_header: 0,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
struct CryptUiViewCertificatePropertiesStruct {
    dw_size: u32,
    _pad0: u32,
    hwnd_parent: HWND,
    dw_flags: u32,
    _pad1: u32,
    sz_title: usize,
    p_cert_context: *const c_void,
    pfn_prop_sheet_callback: usize,
    pv_callback_data: usize,
    c_stores: u32,
    _pad2: u32,
    rgh_stores: *const *mut c_void,
    c_prop_sheet_pages: u32,
    _pad3: u32,
    rg_prop_sheet_pages: *const c_void,
}
const _: () = assert!(std::mem::size_of::<CryptUiViewCertificatePropertiesStruct>() == 0x58);

#[repr(C)]
#[derive(Clone, Copy)]
struct CertViewPropertiesHelper {
    p_view_info: *mut CryptUiViewCertificatePropertiesStruct,
    _reserved0: [usize; 2],
    f_free_struct: u32,
    _pad0: u32,
    pf_properties_changed: *mut BOOL,
    _reserved1: u32,
    f_initialized: u32,
    _reserved2: [usize; 5],
}
const _: () = assert!(std::mem::size_of::<CertViewPropertiesHelper>() == 0x58);

#[repr(C)]
#[derive(Clone, Copy)]
struct CryptUiViewSignaturesStruct {
    dw_size: u32,
    _pad0: u32,
    hwnd_parent: HWND,
    dw_flags: u32,
    _pad1: u32,
    sz_title: usize,
    choice: u16,
    _pad2: [u8; 6],
    choice_word0: usize,
    choice_word1: usize,
    sz_file_name: usize,
    h_file: HANDLE,
    pfn_prop_sheet_callback: usize,
    pv_callback_data: usize,
    c_stores: u32,
    _pad3: u32,
    rgh_stores: *const *mut c_void,
    c_prop_sheet_pages: u32,
    _pad4: u32,
    rg_prop_sheet_pages: *const c_void,
}
const _: () = assert!(std::mem::size_of::<CryptUiViewSignaturesStruct>() == 0x78);

#[repr(C)]
#[derive(Clone, Copy)]
struct ViewSignaturesState {
    p_view_info: *mut CryptUiViewSignaturesStruct,
    p_extra: *mut c_void,
    f_free_struct: u32,
    _pad0: u32,
    h_store: *mut c_void,
}
const _: () = assert!(std::mem::size_of::<ViewSignaturesState>() == 0x20);

#[repr(C)]
#[derive(Clone, Copy)]
struct CryptUiCaContext {
    dw_size: u32,
    _pad0: u32,
    pwsz_ca_name: *mut u16,
    pwsz_ca_machine_name: *mut u16,
}
const _: () = assert!(std::mem::size_of::<CryptUiCaContext>() == 0x18);

#[repr(C)]
#[derive(Clone, Copy)]
struct LocalCryptDataBlob {
    cb_data: u32,
    _pad0: u32,
    pb_data: *mut u8,
}
const _: () = assert!(std::mem::size_of::<LocalCryptDataBlob>() == 0x10);

unsafe fn cryptui_hinstance() -> HINSTANCE {
    let saved = last_error();
    let dll = to_wide_z("cryptui.dll");
    let h = GetModuleHandleW(dll.as_ptr());
    set_last_error(saved);
    h
}

fn register_host_fn(ptr: usize) -> usize {
    crate::register_native_va(ptr as u64, ptr);
    ptr
}

unsafe fn default_page_dlgproc(
    _hwnd: HWND,
    u_msg: u32,
    _wparam: WPARAM,
    _lparam: LPARAM,
) -> LRESULT {
    if u_msg == WM_INITDIALOG {
        1
    } else {
        0
    }
}

unsafe extern "win64" fn cert_props_general_dlgproc(
    hwnd: HWND,
    u_msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    default_page_dlgproc(hwnd, u_msg, wparam, lparam)
}

unsafe extern "win64" fn cert_props_details_dlgproc(
    hwnd: HWND,
    u_msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    default_page_dlgproc(hwnd, u_msg, wparam, lparam)
}

unsafe extern "win64" fn cert_props_hierarchy_dlgproc(
    hwnd: HWND,
    u_msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    default_page_dlgproc(hwnd, u_msg, wparam, lparam)
}

unsafe extern "win64" fn cert_props_ctl_dlgproc(
    hwnd: HWND,
    u_msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    default_page_dlgproc(hwnd, u_msg, wparam, lparam)
}

unsafe extern "win64" fn view_signatures_dlgproc(
    hwnd: HWND,
    u_msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    default_page_dlgproc(hwnd, u_msg, wparam, lparam)
}

unsafe fn free_cloned_cert_props_struct(p_info: *mut CryptUiViewCertificatePropertiesStruct) {
    if p_info.is_null() {
        return;
    }
    let info = read_unaligned(p_info);
    if !info.p_cert_context.is_null() {
        crypt32::CertFreeCertificateContext(info.p_cert_context as *mut c_void);
    }
    if !info.rgh_stores.is_null() {
        for i in 0..info.c_stores as usize {
            let h_store = read_unaligned(info.rgh_stores.add(i));
            if !h_store.is_null() {
                crypt32::CertCloseStore(h_store, 0);
            }
        }
        LocalFree(info.rgh_stores as HANDLE);
    }
    LocalFree(p_info as HANDLE);
}

unsafe extern "win64" fn cert_props_page_callback(
    hwnd: HWND,
    u_msg: u32,
    ppsp: *mut PropSheetPage,
) -> u32 {
    page_callback(&CERT_PROPS_STATES, hwnd, u_msg, ppsp)
}

unsafe fn free_cloned_view_sig_struct(p_info: *mut CryptUiViewSignaturesStruct) {
    if p_info.is_null() {
        return;
    }
    let info = read_unaligned(p_info);
    if info.choice == VIEW_SIG_CHOICE_BLOB {
        let blob_ptr = info.choice_word1 as HANDLE;
        if !blob_ptr.is_null() {
            LocalFree(blob_ptr);
        }
    } else if info.choice == VIEW_SIG_CHOICE_MSG {
        let h_msg = info.choice_word0 as *mut c_void;
        if !h_msg.is_null() {
            crypt32::CryptMsgClose(h_msg);
        }
    }
    if info.sz_file_name != 0 {
        LocalFree(info.sz_file_name as HANDLE);
    }
    if info.h_file != INVALID_HANDLE_VALUE && !info.h_file.is_null() {
        CloseHandle(info.h_file);
    }
    if !info.rgh_stores.is_null() {
        for i in 0..info.c_stores as usize {
            let h_store = read_unaligned(info.rgh_stores.add(i));
            if !h_store.is_null() {
                crypt32::CertCloseStore(h_store, 0);
            }
        }
        LocalFree(info.rgh_stores as HANDLE);
    }
    LocalFree(p_info as HANDLE);
}

unsafe extern "win64" fn view_signatures_page_callback(
    hwnd: HWND,
    u_msg: u32,
    ppsp: *mut PropSheetPage,
) -> u32 {
    page_callback(&VIEW_SIG_STATES, hwnd, u_msg, ppsp)
}

unsafe fn invoke_oid_cert_prop_provider(
    pfn: usize,
    p_cert_context: *const c_void,
    out: &mut Vec<PropSheetPage>,
) -> Result<(), u32> {
    if !valid_callback(pfn) {
        return Ok(());
    }
    let mut buf = [PropSheetPage::zeroed(); MAX_EXT_PAGES_PER_PROVIDER];
    let mut count = MAX_EXT_PAGES_PER_PROVIDER as u32;
    let ok = crate::call_guest8(
        pfn,
        p_cert_context as u64,
        buf.as_mut_ptr() as u64,
        &mut count as *mut u32 as u64,
        0,
        0,
        0,
        0,
        0,
    ) as BOOL;
    if ok == FALSE || count == 0 {
        return Ok(());
    }
    if (count as usize) > MAX_EXT_PAGES_PER_PROVIDER {
        return Err(ERROR_ARITHMETIC_OVERFLOW);
    }
    let new_total = out
        .len()
        .checked_add(count as usize)
        .filter(|&n| n <= MAX_TOTAL_EXT_PAGES)
        .ok_or(ERROR_ARITHMETIC_OVERFLOW)?;
    out.reserve(new_total - out.len());
    out.extend_from_slice(&buf[..count as usize]);
    Ok(())
}

/// Retail RVA `0x2a6f4`: queries `crypt32` OID function set
/// `"CryptUIDlgClientCertPropPagesCallback"` for extension property pages.
unsafe fn collect_cert_prop_extension_pages(
    p_cert_context: *const c_void,
) -> Result<Vec<PropSheetPage>, u32> {
    let h_func_set =
        crypt32::CryptInitOIDFunctionSet(OID_CERT_PROP_PAGES_CALLBACK.as_ptr() as LPCSTR, 0);
    if h_func_set.is_null() {
        return Ok(Vec::new());
    }
    let mut pages = Vec::new();

    // 1. In-process installed default OID providers (`CryptInstallOIDFunctionAddress` + `CRYPT_DEFAULT_OID`).
    let mut h_addr: *mut c_void = null_mut();
    for _ in 0..MAX_OID_PROVIDERS {
        let mut pfn: *mut c_void = null_mut();
        if crypt32::CryptGetDefaultOIDFunctionAddress(
            h_func_set,
            0,
            null(),
            0,
            &mut pfn,
            &mut h_addr,
        ) == FALSE
        {
            break;
        }
        let res = invoke_oid_cert_prop_provider(pfn as usize, p_cert_context, &mut pages);
        if let Err(code) = res {
            if !h_addr.is_null() {
                crypt32::CryptFreeOIDFunctionAddress(h_addr, 0);
            }
            return Err(code);
        }
    }
    if !h_addr.is_null() {
        crypt32::CryptFreeOIDFunctionAddress(h_addr, 0);
    }

    // 2. Registry-listed default DLL providers (exact retail `0x2a77d..0x2a952` path).
    let mut cch: u32 = 0;
    if crypt32::CryptGetDefaultOIDDllList(h_func_set, 0, null_mut(), &mut cch) != FALSE && cch > 1 {
        let mut multi_sz = vec![0u16; cch as usize];
        if crypt32::CryptGetDefaultOIDDllList(h_func_set, 0, multi_sz.as_mut_ptr(), &mut cch)
            != FALSE
        {
            if let Some(last) = multi_sz.last_mut() {
                *last = 0;
            }
            let mut idx = 0usize;
            let mut providers = 0usize;
            while idx < multi_sz.len() && multi_sz[idx] != 0 && providers < MAX_OID_PROVIDERS {
                let start = idx;
                while idx < multi_sz.len() && multi_sz[idx] != 0 {
                    idx += 1;
                }
                if idx < multi_sz.len() {
                    let mut pfn: *mut c_void = null_mut();
                    let mut dll_addr: *mut c_void = null_mut();
                    if crypt32::CryptGetDefaultOIDFunctionAddress(
                        h_func_set,
                        0,
                        multi_sz.as_ptr().add(start),
                        0,
                        &mut pfn,
                        &mut dll_addr,
                    ) != FALSE
                    {
                        let res =
                            invoke_oid_cert_prop_provider(pfn as usize, p_cert_context, &mut pages);
                        if !dll_addr.is_null() {
                            crypt32::CryptFreeOIDFunctionAddress(dll_addr, 0);
                        }
                        if let Err(code) = res {
                            return Err(code);
                        }
                    }
                    idx += 1;
                }
                providers += 1;
            }
        }
    }

    Ok(pages)
}

unsafe fn duplicate_store_array(
    c_stores: u32,
    rgh_stores: *const *mut c_void,
) -> Result<*mut *mut c_void, u32> {
    if c_stores == 0 {
        return Ok(null_mut());
    }
    let byte_len = (c_stores as usize)
        .checked_mul(std::mem::size_of::<*mut c_void>())
        .ok_or(E_INVALIDARG as u32)?;
    let arr = LocalAlloc(LPTR, byte_len) as *mut *mut c_void;
    if arr.is_null() {
        return Err(E_OUTOFMEMORY as u32);
    }
    for i in 0..c_stores as usize {
        let src = read_unaligned(rgh_stores.add(i));
        let dup = if src.is_null() {
            null_mut()
        } else {
            let d = crypt32::CertDuplicateStore(src);
            if d.is_null() {
                for j in 0..i {
                    let prev = read_unaligned(arr.add(j));
                    if !prev.is_null() {
                        crypt32::CertCloseStore(prev, 0);
                    }
                }
                LocalFree(arr as HANDLE);
                return Err(err::ERROR_INVALID_HANDLE);
            }
            d
        };
        write_unaligned(arr.add(i), dup);
    }
    Ok(arr)
}

unsafe fn alloc_wide_copy(units: &[u16]) -> Result<*mut u16, u32> {
    let bytes = units
        .len()
        .checked_add(1)
        .and_then(|n| n.checked_mul(std::mem::size_of::<u16>()))
        .ok_or(E_OUTOFMEMORY as u32)?;
    let ptr = LocalAlloc(LPTR, bytes) as *mut u16;
    if ptr.is_null() {
        return Err(E_OUTOFMEMORY as u32);
    }
    if !units.is_empty() {
        std::ptr::copy_nonoverlapping(units.as_ptr(), ptr, units.len());
    }
    write_unaligned(ptr.add(units.len()), 0);
    Ok(ptr)
}

unsafe fn read_wide_z_checked(ptr: LPCWSTR) -> Result<Vec<u16>, u32> {
    let bytes = read_terminated_bytes::<2>(ptr as usize, MAX_STRING_UNITS)
        .map_err(|_| E_INVALIDARG as u32)?;
    Ok(bytes
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect())
}

unsafe fn read_ansi_to_wide_checked(ptr: LPCSTR) -> Result<Vec<u16>, u32> {
    let bytes = read_terminated_bytes::<1>(ptr as usize, MAX_STRING_UNITS)
        .map_err(|_| E_INVALIDARG as u32)?;
    mb_to_wide(CP_ACP, 0, &bytes).map_err(|_| E_INVALIDARG as u32)
}

// ---------------------------------------------------------------------------
// Exported Win64 cryptui.dll retail APIs
// ---------------------------------------------------------------------------

/// Retail `CryptUIGetCertificatePropertiesPagesW` (Wine `#26`, retail `#43`, RVA `0x2ea40`).
pub unsafe extern "win64" fn CryptUIGetCertificatePropertiesPagesW(
    p_cert_view_info: *const c_void,
    pf_properties_changed: *mut BOOL,
    pp_prop_sheet_pages: *mut *mut c_void,
    pc_prop_sheet_pages: *mut u32,
) -> BOOL {
    let pp_valid = !pp_prop_sheet_pages.is_null()
        && guest::valid(
            pp_prop_sheet_pages as usize,
            std::mem::size_of::<*mut c_void>(),
            true,
        );
    let pc_valid = !pc_prop_sheet_pages.is_null()
        && guest::valid(
            pc_prop_sheet_pages as usize,
            std::mem::size_of::<u32>(),
            true,
        );
    if pp_valid {
        write_unaligned(pp_prop_sheet_pages, null_mut());
    }
    if pc_valid {
        write_unaligned(pc_prop_sheet_pages, 0);
    }
    if !pp_valid || !pc_valid || p_cert_view_info.is_null() {
        set_last_error(E_INVALIDARG as u32);
        return FALSE;
    }
    if !pf_properties_changed.is_null()
        && !guest::valid(
            pf_properties_changed as usize,
            std::mem::size_of::<BOOL>(),
            true,
        )
    {
        set_last_error(E_INVALIDARG as u32);
        return FALSE;
    }
    if !guest::valid(p_cert_view_info as usize, std::mem::size_of::<u32>(), false) {
        set_last_error(E_INVALIDARG as u32);
        return FALSE;
    }
    let dw_size = read_unaligned(p_cert_view_info as *const u32);
    if dw_size != std::mem::size_of::<CryptUiViewCertificatePropertiesStruct>() as u32
        || !guest::valid(
            p_cert_view_info as usize,
            std::mem::size_of::<CryptUiViewCertificatePropertiesStruct>(),
            false,
        )
    {
        set_last_error(E_INVALIDARG as u32);
        return FALSE;
    }

    let input = read_unaligned(p_cert_view_info as *const CryptUiViewCertificatePropertiesStruct);
    if input.p_cert_context.is_null()
        || !guest::valid(
            input.p_cert_context as usize,
            std::mem::size_of::<CertContext>(),
            false,
        )
    {
        set_last_error(E_INVALIDARG as u32);
        return FALSE;
    }
    if input.pfn_prop_sheet_callback != 0 && !valid_callback(input.pfn_prop_sheet_callback) {
        set_last_error(E_INVALIDARG as u32);
        return FALSE;
    }
    if input.c_stores > MAX_STORES {
        set_last_error(E_INVALIDARG as u32);
        return FALSE;
    }
    if input.c_stores > 0 {
        let stores_bytes = (input.c_stores as usize) * std::mem::size_of::<*mut c_void>();
        if input.rgh_stores.is_null()
            || !guest::valid(input.rgh_stores as usize, stores_bytes, false)
        {
            set_last_error(E_INVALIDARG as u32);
            return FALSE;
        }
    }

    // Clone input struct + duplicate certificate context and stores (retail RVA 0x29f78).
    let cloned_ptr = LocalAlloc(
        LPTR,
        std::mem::size_of::<CryptUiViewCertificatePropertiesStruct>(),
    ) as *mut CryptUiViewCertificatePropertiesStruct;
    if cloned_ptr.is_null() {
        set_last_error(E_OUTOFMEMORY as u32);
        return FALSE;
    }
    let mut cloned = input;
    cloned.p_cert_context = null();
    cloned.rgh_stores = null();
    cloned.c_prop_sheet_pages = 0;
    cloned.rg_prop_sheet_pages = null();

    let dup_cert = crypt32::CertDuplicateCertificateContext(input.p_cert_context as *mut c_void);
    if dup_cert.is_null() {
        LocalFree(cloned_ptr as HANDLE);
        set_last_error(E_INVALIDARG as u32);
        return FALSE;
    }
    cloned.p_cert_context = dup_cert;

    match duplicate_store_array(input.c_stores, input.rgh_stores) {
        Ok(arr) => cloned.rgh_stores = arr,
        Err(code) => {
            crypt32::CertFreeCertificateContext(dup_cert);
            LocalFree(cloned_ptr as HANDLE);
            set_last_error(code);
            return FALSE;
        }
    }
    write_unaligned(cloned_ptr, cloned);

    let helper_ptr = LocalAlloc(LPTR, std::mem::size_of::<CertViewPropertiesHelper>())
        as *mut CertViewPropertiesHelper;
    if helper_ptr.is_null() {
        free_cloned_cert_props_struct(cloned_ptr);
        set_last_error(E_OUTOFMEMORY as u32);
        return FALSE;
    }
    let helper = CertViewPropertiesHelper {
        p_view_info: cloned_ptr,
        _reserved0: [0; 2],
        f_free_struct: 1,
        _pad0: 0,
        pf_properties_changed,
        _reserved1: 0,
        f_initialized: 1,
        _reserved2: [0; 5],
    };
    write_unaligned(helper_ptr, helper);

    if !pf_properties_changed.is_null() {
        write_unaligned(pf_properties_changed, FALSE);
    }

    let ext_pages = match collect_cert_prop_extension_pages(input.p_cert_context) {
        Ok(p) => p,
        Err(code) => {
            free_cloned_cert_props_struct(cloned_ptr);
            LocalFree(helper_ptr as HANDLE);
            set_last_error(code);
            return FALSE;
        }
    };

    if !guest::valid(pp_prop_sheet_pages as usize, 8, true)
        || !guest::valid(pc_prop_sheet_pages as usize, 4, true)
    {
        free_cloned_cert_props_struct(cloned_ptr);
        LocalFree(helper_ptr as HANDLE);
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let total_pages = 4usize + ext_pages.len();
    let Some(total_bytes) = total_pages.checked_mul(std::mem::size_of::<PropSheetPage>()) else {
        free_cloned_cert_props_struct(cloned_ptr);
        LocalFree(helper_ptr as HANDLE);
        set_last_error(ERROR_ARITHMETIC_OVERFLOW);
        return FALSE;
    };
    let pages_ptr = LocalAlloc(LPTR, total_bytes) as *mut PropSheetPage;
    if pages_ptr.is_null() {
        free_cloned_cert_props_struct(cloned_ptr);
        LocalFree(helper_ptr as HANDLE);
        set_last_error(E_OUTOFMEMORY as u32);
        return FALSE;
    }

    let h_inst = cryptui_hinstance();
    let cb_ptr = register_host_fn(cert_props_page_callback as *const () as usize);
    let builtins: [(usize, usize, usize); 4] = [
        (
            CERT_PROPS_TEMPLATE_GENERAL,
            register_host_fn(cert_props_general_dlgproc as *const () as usize),
            cb_ptr,
        ),
        (
            CERT_PROPS_TEMPLATE_DETAILS,
            register_host_fn(cert_props_details_dlgproc as *const () as usize),
            0,
        ),
        (
            CERT_PROPS_TEMPLATE_HIERARCHY,
            register_host_fn(cert_props_hierarchy_dlgproc as *const () as usize),
            0,
        ),
        (
            CERT_PROPS_TEMPLATE_CTL,
            register_host_fn(cert_props_ctl_dlgproc as *const () as usize),
            0,
        ),
    ];

    for (i, &(template, dlg_proc, callback)) in builtins.iter().enumerate() {
        let mut page = PropSheetPage::zeroed();
        page.dw_size = std::mem::size_of::<PropSheetPage>() as u32;
        page.dw_flags = PSP_USECALLBACK;
        page.h_instance = h_inst;
        page.psz_template = template;
        page.pfn_dlg_proc = dlg_proc;
        page.l_param = helper_ptr as isize;
        page.pfn_callback = callback;
        write_unaligned(pages_ptr.add(i), page);
    }
    for (i, &ext) in ext_pages.iter().enumerate() {
        write_unaligned(pages_ptr.add(4 + i), ext);
    }

    let owner = Arc::new(PageResources {
        callback: cloned.pfn_prop_sheet_callback,
        data: cloned.pv_callback_data,
        helper: helper_ptr as usize,
        info: cloned_ptr as usize,
        store_array: cloned.rgh_stores as usize,
        stores: (0..cloned.c_stores as usize)
            .map(|i| cloned.rgh_stores.add(i).read_unaligned() as usize)
            .collect(),
        cert: dup_cert as usize,
        message: 0,
        blob: 0,
        filename: 0,
        store: 0,
    });
    let replaced = CERT_PROPS_STATES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(helper_ptr as usize, owner);
    drop(replaced);

    write_unaligned(pp_prop_sheet_pages, pages_ptr as *mut c_void);
    write_unaligned(pc_prop_sheet_pages, total_pages as u32);
    TRUE
}

/// Retail `CryptUIGetCertificatePropertiesPagesA` (Wine `#25`, retail `#42`, RVA `0x2ea30`).
/// Retail directly jumps to `CryptUIGetCertificatePropertiesPagesW` because both structs
/// share identical 88-byte x64 layout and `szTitle` (`+0x18`) is unused when building pages.
pub unsafe extern "win64" fn CryptUIGetCertificatePropertiesPagesA(
    p_cert_view_info: *const c_void,
    pf_properties_changed: *mut BOOL,
    pp_prop_sheet_pages: *mut *mut c_void,
    pc_prop_sheet_pages: *mut u32,
) -> BOOL {
    CryptUIGetCertificatePropertiesPagesW(
        p_cert_view_info,
        pf_properties_changed,
        pp_prop_sheet_pages,
        pc_prop_sheet_pages,
    )
}

/// Retail `CryptUIFreeCertificatePropertiesPagesW` (Wine `#22`, retail `#39`, RVA `0x2ea00`).
pub unsafe extern "win64" fn CryptUIFreeCertificatePropertiesPagesW(
    p_prop_sheet_pages: *mut c_void,
    _c_prop_sheet_pages: u32,
) -> BOOL {
    let _ = LocalFree(p_prop_sheet_pages as HANDLE);
    TRUE
}

/// Retail `CryptUIFreeCertificatePropertiesPagesA` (Wine `#21`, retail `#38`, RVA `0x2ea00`).
pub unsafe extern "win64" fn CryptUIFreeCertificatePropertiesPagesA(
    p_prop_sheet_pages: *mut c_void,
    c_prop_sheet_pages: u32,
) -> BOOL {
    CryptUIFreeCertificatePropertiesPagesW(p_prop_sheet_pages, c_prop_sheet_pages)
}

unsafe fn get_view_signatures_pages_impl(
    p_sig_info: *const c_void,
    pp_prop_sheet_pages: *mut *mut c_void,
    pc_prop_sheet_pages: *mut u32,
    ansi: bool,
) -> BOOL {
    let pp_valid = !pp_prop_sheet_pages.is_null()
        && guest::valid(
            pp_prop_sheet_pages as usize,
            std::mem::size_of::<*mut c_void>(),
            true,
        );
    let pc_valid = !pc_prop_sheet_pages.is_null()
        && guest::valid(
            pc_prop_sheet_pages as usize,
            std::mem::size_of::<u32>(),
            true,
        );
    if pp_valid {
        write_unaligned(pp_prop_sheet_pages, null_mut());
    }
    if pc_valid {
        write_unaligned(pc_prop_sheet_pages, 0);
    }
    if !pp_valid || !pc_valid || p_sig_info.is_null() {
        set_last_error(E_INVALIDARG as u32);
        return FALSE;
    }
    if !guest::valid(p_sig_info as usize, std::mem::size_of::<u32>(), false) {
        set_last_error(E_INVALIDARG as u32);
        return FALSE;
    }
    let dw_size = read_unaligned(p_sig_info as *const u32);
    if dw_size != std::mem::size_of::<CryptUiViewSignaturesStruct>() as u32
        || !guest::valid(
            p_sig_info as usize,
            std::mem::size_of::<CryptUiViewSignaturesStruct>(),
            false,
        )
    {
        set_last_error(E_INVALIDARG as u32);
        return FALSE;
    }

    let input = read_unaligned(p_sig_info as *const CryptUiViewSignaturesStruct);
    if !matches!(
        input.choice,
        VIEW_SIG_CHOICE_NONE | VIEW_SIG_CHOICE_BLOB | VIEW_SIG_CHOICE_MSG
    ) {
        set_last_error(E_INVALIDARG as u32);
        return FALSE;
    }
    if input.pfn_prop_sheet_callback != 0 && !valid_callback(input.pfn_prop_sheet_callback) {
        set_last_error(E_INVALIDARG as u32);
        return FALSE;
    }
    if input.c_stores > MAX_STORES {
        set_last_error(E_INVALIDARG as u32);
        return FALSE;
    }
    if input.c_stores > 0 {
        let stores_bytes = (input.c_stores as usize) * std::mem::size_of::<*mut c_void>();
        if input.rgh_stores.is_null()
            || !guest::valid(input.rgh_stores as usize, stores_bytes, false)
        {
            set_last_error(E_INVALIDARG as u32);
            return FALSE;
        }
    }

    let file_name_wide = if input.sz_file_name != 0 {
        let parsed = if ansi {
            read_ansi_to_wide_checked(input.sz_file_name as LPCSTR)
        } else {
            read_wide_z_checked(input.sz_file_name as LPCWSTR)
        };
        match parsed {
            Ok(units) => Some(units),
            Err(code) => {
                set_last_error(code);
                return FALSE;
            }
        }
    } else {
        None
    };

    if input.choice == VIEW_SIG_CHOICE_BLOB {
        let cb = input.choice_word0 as u32;
        let pb = input.choice_word1 as *const u8;
        if cb > MAX_SIG_BLOB_BYTES
            || (cb > 0 && (pb.is_null() || !guest::valid(pb as usize, cb as usize, false)))
        {
            set_last_error(E_INVALIDARG as u32);
            return FALSE;
        }
    }

    // Clone 120-byte struct (retail RVA 0x39dd4).
    let cloned_ptr = LocalAlloc(LPTR, std::mem::size_of::<CryptUiViewSignaturesStruct>())
        as *mut CryptUiViewSignaturesStruct;
    if cloned_ptr.is_null() {
        set_last_error(E_OUTOFMEMORY as u32);
        return FALSE;
    }
    let mut cloned = input;
    cloned.h_file = INVALID_HANDLE_VALUE;
    cloned.sz_file_name = 0;
    cloned.rgh_stores = null();
    cloned.c_prop_sheet_pages = 0;
    cloned.rg_prop_sheet_pages = null();
    if cloned.choice == VIEW_SIG_CHOICE_BLOB {
        cloned.choice_word1 = 0;
    } else if cloned.choice == VIEW_SIG_CHOICE_MSG {
        cloned.choice_word0 = 0;
    }

    if let Some(ref units) = file_name_wide {
        match alloc_wide_copy(units) {
            Ok(w_ptr) => cloned.sz_file_name = w_ptr as usize,
            Err(code) => {
                LocalFree(cloned_ptr as HANDLE);
                set_last_error(code);
                return FALSE;
            }
        }
    }

    match duplicate_store_array(input.c_stores, input.rgh_stores) {
        Ok(arr) => cloned.rgh_stores = arr,
        Err(code) => {
            if cloned.sz_file_name != 0 {
                LocalFree(cloned.sz_file_name as HANDLE);
            }
            LocalFree(cloned_ptr as HANDLE);
            set_last_error(code);
            return FALSE;
        }
    }

    if input.choice == VIEW_SIG_CHOICE_BLOB {
        let cb = input.choice_word0 as u32;
        let pb = input.choice_word1 as *const u8;
        if cb > 0 {
            let copy = LocalAlloc(LPTR, cb as usize) as *mut u8;
            if copy.is_null() {
                write_unaligned(cloned_ptr, cloned);
                free_cloned_view_sig_struct(cloned_ptr);
                set_last_error(E_OUTOFMEMORY as u32);
                return FALSE;
            }
            std::ptr::copy_nonoverlapping(pb, copy, cb as usize);
            cloned.choice_word0 = cb as usize;
            cloned.choice_word1 = copy as usize;
        } else {
            cloned.choice_word0 = 0;
            cloned.choice_word1 = 0;
        }
    } else if input.choice == VIEW_SIG_CHOICE_MSG {
        let h_msg = input.choice_word0 as *mut c_void;
        if !h_msg.is_null() {
            let dup = crypt32::CryptMsgDuplicate(h_msg);
            if dup.is_null() {
                write_unaligned(cloned_ptr, cloned);
                free_cloned_view_sig_struct(cloned_ptr);
                set_last_error(err::ERROR_INVALID_HANDLE);
                return FALSE;
            }
            cloned.choice_word0 = dup as usize;
        }
    }
    write_unaligned(cloned_ptr, cloned);

    let state_ptr =
        LocalAlloc(LPTR, std::mem::size_of::<ViewSignaturesState>()) as *mut ViewSignaturesState;
    if state_ptr.is_null() {
        free_cloned_view_sig_struct(cloned_ptr);
        set_last_error(E_OUTOFMEMORY as u32);
        return FALSE;
    }

    let h_store = if cloned.choice == VIEW_SIG_CHOICE_BLOB && cloned.choice_word0 > 0 {
        let blob = LocalCryptDataBlob {
            cb_data: cloned.choice_word0 as u32,
            _pad0: 0,
            pb_data: cloned.choice_word1 as *mut u8,
        };
        crypt32::CertOpenStore(
            CERT_STORE_PROV_PKCS7 as *const u8,
            X509_ASN_ENCODING | PKCS_7_ASN_ENCODING,
            0,
            0,
            &blob as *const LocalCryptDataBlob as *const c_void,
        )
    } else if cloned.choice == VIEW_SIG_CHOICE_MSG && cloned.choice_word0 != 0 {
        crypt32::CertOpenStore(
            CERT_STORE_PROV_MSG as *const u8,
            X509_ASN_ENCODING | PKCS_7_ASN_ENCODING,
            0,
            0,
            cloned.choice_word0 as *const c_void,
        )
    } else {
        null_mut()
    };

    let state = ViewSignaturesState {
        p_view_info: cloned_ptr,
        p_extra: null_mut(),
        f_free_struct: 1,
        _pad0: 0,
        h_store,
    };
    write_unaligned(state_ptr, state);

    let page_ptr = LocalAlloc(LPTR, std::mem::size_of::<PropSheetPage>()) as *mut PropSheetPage;
    if page_ptr.is_null() {
        if !h_store.is_null() {
            crypt32::CertCloseStore(h_store, 0);
        }
        free_cloned_view_sig_struct(cloned_ptr);
        LocalFree(state_ptr as HANDLE);
        set_last_error(E_OUTOFMEMORY as u32);
        return FALSE;
    }

    let mut page = PropSheetPage::zeroed();
    page.dw_size = std::mem::size_of::<PropSheetPage>() as u32;
    page.dw_flags = PSP_USECALLBACK;
    page.h_instance = cryptui_hinstance();
    page.psz_template = VIEW_SIG_TEMPLATE;
    page.pfn_dlg_proc = register_host_fn(view_signatures_dlgproc as *const () as usize);
    page.l_param = state_ptr as isize;
    page.pfn_callback = register_host_fn(view_signatures_page_callback as *const () as usize);
    write_unaligned(page_ptr, page);

    let owner = Arc::new(PageResources {
        callback: cloned.pfn_prop_sheet_callback,
        data: cloned.pv_callback_data,
        helper: state_ptr as usize,
        info: cloned_ptr as usize,
        store_array: cloned.rgh_stores as usize,
        stores: (0..cloned.c_stores as usize)
            .map(|i| cloned.rgh_stores.add(i).read_unaligned() as usize)
            .collect(),
        cert: 0,
        message: if cloned.choice == VIEW_SIG_CHOICE_MSG {
            cloned.choice_word0
        } else {
            0
        },
        blob: if cloned.choice == VIEW_SIG_CHOICE_BLOB {
            cloned.choice_word1
        } else {
            0
        },
        filename: cloned.sz_file_name,
        store: h_store as usize,
    });
    let replaced = VIEW_SIG_STATES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(state_ptr as usize, owner);
    drop(replaced);

    write_unaligned(pp_prop_sheet_pages, page_ptr as *mut c_void);
    write_unaligned(pc_prop_sheet_pages, 1);
    TRUE
}

/// Retail `CryptUIGetViewSignaturesPagesW` (Wine `#28`, retail `#45`, RVA `0x3c980`).
pub unsafe extern "win64" fn CryptUIGetViewSignaturesPagesW(
    p_sig_info: *const c_void,
    pp_prop_sheet_pages: *mut *mut c_void,
    pc_prop_sheet_pages: *mut u32,
) -> BOOL {
    get_view_signatures_pages_impl(p_sig_info, pp_prop_sheet_pages, pc_prop_sheet_pages, false)
}

/// Retail `CryptUIGetViewSignaturesPagesA` (Wine `#27`, retail `#44`, RVA `0x3c8c0`).
pub unsafe extern "win64" fn CryptUIGetViewSignaturesPagesA(
    p_sig_info: *const c_void,
    pp_prop_sheet_pages: *mut *mut c_void,
    pc_prop_sheet_pages: *mut u32,
) -> BOOL {
    get_view_signatures_pages_impl(p_sig_info, pp_prop_sheet_pages, pc_prop_sheet_pages, true)
}

/// Retail `CryptUIFreeViewSignaturesPagesW` (Wine `#24`, retail `#41`, RVA `0x2ea00`).
pub unsafe extern "win64" fn CryptUIFreeViewSignaturesPagesW(
    p_prop_sheet_pages: *mut c_void,
    _c_prop_sheet_pages: u32,
) -> BOOL {
    let _ = LocalFree(p_prop_sheet_pages as HANDLE);
    TRUE
}

/// Retail `CryptUIFreeViewSignaturesPagesA` (Wine `#23`, retail `#40`, RVA `0x2ea00`).
pub unsafe extern "win64" fn CryptUIFreeViewSignaturesPagesA(
    p_prop_sheet_pages: *mut c_void,
    c_prop_sheet_pages: u32,
) -> BOOL {
    CryptUIFreeViewSignaturesPagesW(p_prop_sheet_pages, c_prop_sheet_pages)
}

/// Retail `CryptUIDlgFreeCAContext` (Wine `#3`, retail `#18`, RVA `0x30120`).
pub unsafe extern "win64" fn CryptUIDlgFreeCAContext(p_ca_context: *const c_void) -> BOOL {
    if p_ca_context.is_null() {
        return TRUE;
    }
    if !guest::valid(
        p_ca_context as usize,
        std::mem::size_of::<CryptUiCaContext>(),
        false,
    ) {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let ctx = read_unaligned(p_ca_context as *const CryptUiCaContext);
    if !ctx.pwsz_ca_name.is_null() {
        let _ = LocalFree(ctx.pwsz_ca_name as HANDLE);
    }
    if !ctx.pwsz_ca_machine_name.is_null() {
        let _ = LocalFree(ctx.pwsz_ca_machine_name as HANDLE);
    }
    let _ = LocalFree(p_ca_context as HANDLE);
    TRUE
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::memory::LocalSize;
    use crate::misc::comctl32_v6::{CreatePropertySheetPageW, DestroyPropertySheetPage};
    use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};

    const PSPCB_CREATE: u32 = 2;
    const CERT_STORE_PROV_MEMORY: usize = 2;
    const CERT_STORE_ADD_ALWAYS: u32 = 4;
    const CERT_STORE_SAVE_AS_PKCS7: u32 = 2;
    const CERT_STORE_SAVE_TO_MEMORY: u32 = 2;

    const TEST_TBS_CERT: &[u8] = &[
        0x30, 0x81, 0xcf, 0x02, 0x01, 0x01, 0x30, 0x02, 0x06, 0x00, 0x30, 0x15, 0x31, 0x13, 0x30,
        0x11, 0x06, 0x03, 0x55, 0x04, 0x03, 0x13, 0x0a, 0x4a, 0x75, 0x61, 0x6e, 0x20, 0x4c, 0x61,
        0x6e, 0x67, 0x00, 0x30, 0x22, 0x18, 0x0f, 0x31, 0x36, 0x30, 0x31, 0x30, 0x31, 0x30, 0x31,
        0x30, 0x30, 0x30, 0x30, 0x30, 0x30, 0x5a, 0x18, 0x0f, 0x31, 0x36, 0x30, 0x31, 0x30, 0x31,
        0x30, 0x31, 0x30, 0x30, 0x30, 0x30, 0x30, 0x30, 0x5a, 0x30, 0x15, 0x31, 0x13, 0x30, 0x11,
        0x06, 0x03, 0x55, 0x04, 0x03, 0x13, 0x0a, 0x4a, 0x75, 0x61, 0x6e, 0x20, 0x4c, 0x61, 0x6e,
        0x67, 0x00, 0x30, 0x5c, 0x30, 0x0d, 0x06, 0x09, 0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01,
        0x01, 0x01, 0x05, 0x00, 0x03, 0x4b, 0x00, 0x30, 0x48, 0x02, 0x41, 0x00, 0xe2, 0x54, 0x3a,
        0xa7, 0x83, 0xb1, 0x27, 0x14, 0x3e, 0x59, 0xbb, 0xb4, 0x53, 0xe6, 0x1f, 0xe7, 0x5d, 0xf1,
        0x21, 0x68, 0xad, 0x85, 0x53, 0xdb, 0x6b, 0x1e, 0xeb, 0x65, 0x97, 0x03, 0x86, 0x60, 0xde,
        0xf3, 0x6c, 0x38, 0x75, 0xe0, 0x4c, 0x61, 0xbb, 0xbc, 0x62, 0x17, 0xa9, 0xcd, 0x79, 0x3f,
        0x21, 0x4e, 0x96, 0xcb, 0x0e, 0xdc, 0x61, 0x94, 0x30, 0x18, 0x10, 0x6b, 0xd0, 0x1c, 0x10,
        0x79, 0x02, 0x03, 0x01, 0x00, 0x01, 0xa3, 0x16, 0x30, 0x14, 0x30, 0x12, 0x06, 0x03, 0x55,
        0x1d, 0x13, 0x01, 0x01, 0xff, 0x04, 0x08, 0x30, 0x06, 0x01, 0x01, 0xff, 0x02, 0x01, 0x01,
    ];

    fn build_x509_der() -> Vec<u8> {
        let sig_alg: &[u8] = &[
            0x30, 0x0d, 0x06, 0x09, 0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x05, 0x05,
            0x00,
        ];
        let sig_val: &[u8] = &[0x03, 0x05, 0x00, 0x01, 0x02, 0x03, 0x04];
        let body_len = TEST_TBS_CERT.len() + sig_alg.len() + sig_val.len();
        let mut out = Vec::with_capacity(body_len + 4);
        out.push(0x30);
        out.push(0x81);
        out.push(body_len as u8);
        out.extend_from_slice(TEST_TBS_CERT);
        out.extend_from_slice(sig_alg);
        out.extend_from_slice(sig_val);
        out
    }

    static CB_CALLS: AtomicU32 = AtomicU32::new(0);
    static CB_LAST_HWND: AtomicUsize = AtomicUsize::new(0);
    static CB_LAST_MSG: AtomicU32 = AtomicU32::new(0);
    static CB_LAST_DATA: AtomicUsize = AtomicUsize::new(0);

    unsafe extern "win64" fn test_prop_callback(hwnd: HWND, u_msg: u32, pv_data: usize) -> u32 {
        CB_CALLS.fetch_add(1, Ordering::SeqCst);
        CB_LAST_HWND.store(hwnd as usize, Ordering::SeqCst);
        CB_LAST_MSG.store(u_msg, Ordering::SeqCst);
        CB_LAST_DATA.store(pv_data, Ordering::SeqCst);
        1
    }

    static OID_ENABLED: AtomicBool = AtomicBool::new(false);
    static OID_LAST_CERT: AtomicUsize = AtomicUsize::new(0);
    const OID_EXT_TEMPLATE: usize = 0x1234;
    const OID_EXT_LPARAM: isize = 0x55AA_33CC;

    unsafe extern "win64" fn test_oid_ext_provider(
        p_cert: *const c_void,
        rg_pages: *mut PropSheetPage,
        pc_pages: *mut u32,
    ) -> BOOL {
        if !OID_ENABLED.load(Ordering::SeqCst) {
            return FALSE;
        }
        OID_LAST_CERT.store(p_cert as usize, Ordering::SeqCst);
        if rg_pages.is_null() || pc_pages.is_null() || read_unaligned(pc_pages) < 1 {
            return FALSE;
        }
        let mut ext = PropSheetPage::zeroed();
        ext.dw_size = std::mem::size_of::<PropSheetPage>() as u32;
        ext.psz_template = OID_EXT_TEMPLATE;
        ext.l_param = OID_EXT_LPARAM;
        write_unaligned(rg_pages, ext);
        write_unaligned(pc_pages, 1);
        TRUE
    }

    #[repr(C)]
    struct TestOidEntry {
        psz_oid: LPCSTR,
        pv_func_addr: usize,
    }

    #[test]
    fn cert_properties_pages_lifecycle_callbacks_oid_and_unaligned() {
        unsafe {
            let der = build_x509_der();
            let cert = crypt32::CertCreateCertificateContext(
                X509_ASN_ENCODING,
                der.as_ptr(),
                der.len() as u32,
            );
            assert!(!cert.is_null());
            let store =
                crypt32::CertOpenStore(CERT_STORE_PROV_MEMORY as *const u8, 0, 0, 0, null());
            assert!(!store.is_null());

            // Unaligned input struct + unaligned outputs.
            let mut raw_in = [0u8; 0x58 + 3];
            let mut raw_out = [0xAAu8; 32];
            let info_ptr =
                raw_in.as_mut_ptr().add(1) as *mut CryptUiViewCertificatePropertiesStruct;
            let changed_ptr = raw_out.as_mut_ptr().add(1) as *mut BOOL;
            let pp_ptr = raw_out.as_mut_ptr().add(7) as *mut *mut c_void;
            let pc_ptr = raw_out.as_mut_ptr().add(17) as *mut u32;
            write_unaligned(changed_ptr, TRUE);

            let stores = [store];
            let info = CryptUiViewCertificatePropertiesStruct {
                dw_size: std::mem::size_of::<CryptUiViewCertificatePropertiesStruct>() as u32,
                _pad0: 0,
                hwnd_parent: null_mut(),
                dw_flags: 0,
                _pad1: 0,
                sz_title: 0,
                p_cert_context: cert,
                pfn_prop_sheet_callback: test_prop_callback as *const () as usize,
                pv_callback_data: 0xDEAD_BEEF,
                c_stores: 1,
                _pad2: 0,
                rgh_stores: stores.as_ptr(),
                c_prop_sheet_pages: 99,
                _pad3: 0,
                rg_prop_sheet_pages: null(),
            };
            write_unaligned(info_ptr, info);

            assert_eq!(
                CryptUIGetCertificatePropertiesPagesW(
                    info_ptr as *const c_void,
                    changed_ptr,
                    pp_ptr,
                    pc_ptr,
                ),
                TRUE
            );
            assert_eq!(read_unaligned(changed_ptr), FALSE);
            let pages_ptr = read_unaligned(pp_ptr) as *mut PropSheetPage;
            let count = read_unaligned(pc_ptr);
            assert!(!pages_ptr.is_null());
            assert_eq!(count, 4);

            // Verify all 4 built-in pages match retail templates, flags, sizes, and callback layout.
            let expected_templates = [
                CERT_PROPS_TEMPLATE_GENERAL,
                CERT_PROPS_TEMPLATE_DETAILS,
                CERT_PROPS_TEMPLATE_HIERARCHY,
                CERT_PROPS_TEMPLATE_CTL,
            ];
            let mut dlg_procs = [0usize; 4];
            for i in 0..4 {
                let p = read_unaligned(pages_ptr.add(i));
                assert_eq!(p.dw_size, 0x68);
                assert_eq!(p.dw_flags, PSP_USECALLBACK);
                assert_eq!(p.psz_template, expected_templates[i]);
                assert_ne!(p.pfn_dlg_proc, 0);
                assert_ne!(p.l_param, 0);
                dlg_procs[i] = p.pfn_dlg_proc;
                if i == 0 {
                    assert_ne!(p.pfn_callback, 0);
                } else {
                    assert_eq!(p.pfn_callback, 0);
                }
                let hpage = CreatePropertySheetPageW(pages_ptr.add(i) as *const u8);
                assert_ne!(hpage, 0);
                assert_eq!(DestroyPropertySheetPage(hpage), TRUE);
            }
            // All 4 dlgprocs are distinct and respond to WM_INITDIALOG / other messages.
            assert_ne!(dlg_procs[0], dlg_procs[1]);
            assert_ne!(dlg_procs[1], dlg_procs[2]);
            assert_ne!(dlg_procs[2], dlg_procs[3]);
            assert_eq!(
                crate::call_guest8(dlg_procs[0], 0, WM_INITDIALOG as u64, 0, 0, 0, 0, 0, 0),
                1
            );
            assert_eq!(crate::call_guest8(dlg_procs[0], 0, 0, 0, 0, 0, 0, 0, 0), 0);

            // Invoke page 0 callback for PSPCB_CREATE then PSPCB_RELEASE; verify callback data.
            CB_CALLS.store(0, Ordering::SeqCst);
            let p0 = read_unaligned(pages_ptr);
            let fake_hwnd = 0x12340usize as HWND;
            assert_eq!(
                crate::call_guest8(
                    p0.pfn_callback,
                    fake_hwnd as u64,
                    PSPCB_CREATE as u64,
                    pages_ptr as u64,
                    0,
                    0,
                    0,
                    0,
                    0,
                ),
                1
            );
            assert_eq!(CB_CALLS.load(Ordering::SeqCst), 1);
            assert_eq!(CB_LAST_HWND.load(Ordering::SeqCst), fake_hwnd as usize);
            assert_eq!(CB_LAST_MSG.load(Ordering::SeqCst), PSPCB_CREATE);
            assert_eq!(CB_LAST_DATA.load(Ordering::SeqCst), 0xDEAD_BEEF);

            assert_eq!(
                crate::call_guest8(
                    p0.pfn_callback,
                    fake_hwnd as u64,
                    PSPCB_RELEASE as u64,
                    pages_ptr as u64,
                    0,
                    0,
                    0,
                    0,
                    0,
                ),
                1
            );
            assert_eq!(CB_CALLS.load(Ordering::SeqCst), 2);
            assert_eq!(CB_LAST_MSG.load(Ordering::SeqCst), PSPCB_RELEASE);
            // Second PSPCB_RELEASE on the same page is safely ignored (no double-free/callback).
            assert_eq!(
                crate::call_guest8(
                    p0.pfn_callback,
                    fake_hwnd as u64,
                    PSPCB_RELEASE as u64,
                    pages_ptr as u64,
                    0,
                    0,
                    0,
                    0,
                    0,
                ),
                1
            );
            assert_eq!(CB_CALLS.load(Ordering::SeqCst), 2);

            // Free pages array via CryptUIFreeCertificatePropertiesPagesW and verify heap release.
            assert!(LocalSize(pages_ptr as HANDLE) >= 4 * 0x68);
            assert_eq!(
                CryptUIFreeCertificatePropertiesPagesW(pages_ptr as *mut c_void, count),
                TRUE
            );
            assert_eq!(LocalSize(pages_ptr as HANDLE), 0);

            // A-variant + installed OID extension provider adds a 5th page.
            let entry = TestOidEntry {
                psz_oid: c"DEFAULT".as_ptr().cast(),
                pv_func_addr: test_oid_ext_provider as *const () as usize,
            };
            assert_eq!(
                crypt32::CryptInstallOIDFunctionAddress(
                    null_mut(),
                    0,
                    OID_CERT_PROP_PAGES_CALLBACK.as_ptr() as LPCSTR,
                    1,
                    &entry as *const TestOidEntry as *const c_void,
                    0,
                ),
                TRUE
            );
            OID_ENABLED.store(true, Ordering::SeqCst);
            let mut pages_a: *mut c_void = null_mut();
            let mut count_a: u32 = 0;
            assert_eq!(
                CryptUIGetCertificatePropertiesPagesA(
                    info_ptr as *const c_void,
                    null_mut(),
                    &mut pages_a,
                    &mut count_a,
                ),
                TRUE
            );
            OID_ENABLED.store(false, Ordering::SeqCst);
            assert_eq!(OID_LAST_CERT.load(Ordering::SeqCst), cert as usize);
            assert_eq!(count_a, 5);
            let ext_page = read_unaligned((pages_a as *const PropSheetPage).add(4));
            assert_eq!(ext_page.psz_template, OID_EXT_TEMPLATE);
            assert_eq!(ext_page.l_param, OID_EXT_LPARAM);

            let p0_a = read_unaligned(pages_a as *const PropSheetPage);
            let _ = crate::call_guest8(
                p0_a.pfn_callback,
                0,
                PSPCB_RELEASE as u64,
                pages_a as u64,
                0,
                0,
                0,
                0,
                0,
            );
            assert_eq!(
                CryptUIFreeCertificatePropertiesPagesA(pages_a, count_a),
                TRUE
            );
            assert_eq!(CryptUIFreeCertificatePropertiesPagesA(null_mut(), 0), TRUE);

            crypt32::CertCloseStore(store, 0);
            crypt32::CertFreeCertificateContext(cert);
        }
    }

    #[test]
    fn cert_properties_pages_negative_validation() {
        unsafe {
            let der = build_x509_der();
            let cert = crypt32::CertCreateCertificateContext(
                X509_ASN_ENCODING,
                der.as_ptr(),
                der.len() as u32,
            );
            assert!(!cert.is_null());

            let mut pages: *mut c_void = 0x1usize as *mut c_void;
            let mut count: u32 = 77;
            // Null input struct.
            assert_eq!(
                CryptUIGetCertificatePropertiesPagesW(null(), null_mut(), &mut pages, &mut count),
                FALSE
            );
            assert_eq!(last_error(), E_INVALIDARG as u32);
            assert!(pages.is_null());
            assert_eq!(count, 0);

            // Short 4-byte buffer with wrong dwSize (no over-read).
            let short_sz = 4u32;
            assert_eq!(
                CryptUIGetCertificatePropertiesPagesW(
                    &short_sz as *const u32 as *const c_void,
                    null_mut(),
                    &mut pages,
                    &mut count,
                ),
                FALSE
            );
            assert_eq!(last_error(), E_INVALIDARG as u32);

            // Null and unmapped pCertContext.
            let mut info: CryptUiViewCertificatePropertiesStruct = std::mem::zeroed();
            info.dw_size = std::mem::size_of::<CryptUiViewCertificatePropertiesStruct>() as u32;
            assert_eq!(
                CryptUIGetCertificatePropertiesPagesW(
                    &info as *const _ as *const c_void,
                    null_mut(),
                    &mut pages,
                    &mut count,
                ),
                FALSE
            );
            assert_eq!(last_error(), E_INVALIDARG as u32);

            info.p_cert_context = 0x1000 as *const c_void;
            assert_eq!(
                CryptUIGetCertificatePropertiesPagesW(
                    &info as *const _ as *const c_void,
                    null_mut(),
                    &mut pages,
                    &mut count,
                ),
                FALSE
            );
            assert_eq!(last_error(), E_INVALIDARG as u32);

            // Non-executable callback pointer (stack byte).
            let stack_byte = 0u8;
            info.p_cert_context = cert;
            info.pfn_prop_sheet_callback = &stack_byte as *const u8 as usize;
            assert_eq!(
                CryptUIGetCertificatePropertiesPagesW(
                    &info as *const _ as *const c_void,
                    null_mut(),
                    &mut pages,
                    &mut count,
                ),
                FALSE
            );
            assert_eq!(last_error(), E_INVALIDARG as u32);

            // cStores > 0 with null rghStores.
            info.pfn_prop_sheet_callback = 0;
            info.c_stores = 1;
            info.rgh_stores = null();
            assert_eq!(
                CryptUIGetCertificatePropertiesPagesW(
                    &info as *const _ as *const c_void,
                    null_mut(),
                    &mut pages,
                    &mut count,
                ),
                FALSE
            );
            assert_eq!(last_error(), E_INVALIDARG as u32);

            // Null output pointers.
            info.c_stores = 0;
            assert_eq!(
                CryptUIGetCertificatePropertiesPagesW(
                    &info as *const _ as *const c_void,
                    null_mut(),
                    null_mut(),
                    &mut count,
                ),
                FALSE
            );
            assert_eq!(last_error(), E_INVALIDARG as u32);

            // Invalid handle passed to CryptUIFree sets ERROR_INVALID_HANDLE safely.
            set_last_error(0);
            assert_eq!(
                CryptUIFreeCertificatePropertiesPagesW(&stack_byte as *const u8 as *mut c_void, 1),
                TRUE
            );
            assert_eq!(last_error(), err::ERROR_INVALID_HANDLE);

            crypt32::CertFreeCertificateContext(cert);
        }
    }

    #[test]
    fn view_signatures_pages_file_blob_msg_and_negative() {
        unsafe {
            let der = build_x509_der();
            let cert = crypt32::CertCreateCertificateContext(
                X509_ASN_ENCODING,
                der.as_ptr(),
                der.len() as u32,
            );
            assert!(!cert.is_null());
            let store =
                crypt32::CertOpenStore(CERT_STORE_PROV_MEMORY as *const u8, 0, 0, 0, null());
            assert!(!store.is_null());
            assert_eq!(
                crypt32::CertAddCertificateContextToStore(
                    store,
                    cert,
                    CERT_STORE_ADD_ALWAYS,
                    null_mut(),
                ),
                TRUE
            );

            // Export store to a real PKCS#7 blob.
            let mut p7_blob = LocalCryptDataBlob {
                cb_data: 0,
                _pad0: 0,
                pb_data: null_mut(),
            };
            assert_eq!(
                crypt32::CertSaveStore(
                    store,
                    X509_ASN_ENCODING | PKCS_7_ASN_ENCODING,
                    CERT_STORE_SAVE_AS_PKCS7,
                    CERT_STORE_SAVE_TO_MEMORY,
                    &mut p7_blob as *mut _ as *mut c_void,
                    0,
                ),
                TRUE
            );
            assert!(p7_blob.cb_data > 0);
            let mut p7_bytes = vec![0u8; p7_blob.cb_data as usize];
            p7_blob.pb_data = p7_bytes.as_mut_ptr();
            assert_eq!(
                crypt32::CertSaveStore(
                    store,
                    X509_ASN_ENCODING | PKCS_7_ASN_ENCODING,
                    CERT_STORE_SAVE_AS_PKCS7,
                    CERT_STORE_SAVE_TO_MEMORY,
                    &mut p7_blob as *mut _ as *mut c_void,
                    0,
                ),
                TRUE
            );

            // 1. Choice == 1 (PKCS#7 blob) via unaligned input struct.
            let mut raw_in = [0u8; 0x78 + 3];
            let sig_ptr = raw_in.as_mut_ptr().add(1) as *mut CryptUiViewSignaturesStruct;
            let mut sig: CryptUiViewSignaturesStruct = std::mem::zeroed();
            sig.dw_size = std::mem::size_of::<CryptUiViewSignaturesStruct>() as u32;
            sig.choice = VIEW_SIG_CHOICE_BLOB;
            sig.choice_word0 = p7_bytes.len();
            sig.choice_word1 = p7_bytes.as_ptr() as usize;
            sig.pfn_prop_sheet_callback = test_prop_callback as *const () as usize;
            sig.pv_callback_data = 0xCAFE_BABE;
            write_unaligned(sig_ptr, sig);

            let mut pages: *mut c_void = null_mut();
            let mut count: u32 = 0;
            assert_eq!(
                CryptUIGetViewSignaturesPagesW(sig_ptr as *const c_void, &mut pages, &mut count),
                TRUE
            );
            assert_eq!(count, 1);
            let p0 = read_unaligned(pages as *const PropSheetPage);
            assert_eq!(p0.dw_size, 0x68);
            assert_eq!(p0.dw_flags, PSP_USECALLBACK);
            assert_eq!(p0.psz_template, VIEW_SIG_TEMPLATE);
            assert_ne!(p0.pfn_dlg_proc, 0);
            assert_ne!(p0.pfn_callback, 0);

            // Backing PKCS#7 store opened at state + 0x18 contains our certificate.
            let st = read_unaligned(p0.l_param as *const ViewSignaturesState);
            assert!(!st.h_store.is_null());
            let found = crypt32::CertEnumCertificatesInStore(st.h_store, null_mut());
            assert!(!found.is_null());
            crypt32::CertFreeCertificateContext(found);

            CB_CALLS.store(0, Ordering::SeqCst);
            assert_eq!(
                crate::call_guest8(
                    p0.pfn_callback,
                    0x55550,
                    PSPCB_RELEASE as u64,
                    pages as u64,
                    0,
                    0,
                    0,
                    0,
                    0,
                ),
                1
            );
            assert_eq!(CB_CALLS.load(Ordering::SeqCst), 1);
            assert_eq!(CB_LAST_DATA.load(Ordering::SeqCst), 0xCAFE_BABE);
            assert_eq!(CryptUIFreeViewSignaturesPagesW(pages, count), TRUE);

            // 2. Choice == 2 (decoded HCRYPTMSG) + ANSI szFileName via CryptUIGetViewSignaturesPagesA.
            let h_msg = crypt32::CryptMsgOpenToDecode(
                X509_ASN_ENCODING | PKCS_7_ASN_ENCODING,
                0,
                0,
                0,
                null_mut(),
                null_mut(),
            );
            assert!(!h_msg.is_null());
            assert_eq!(
                crypt32::CryptMsgUpdate(h_msg, p7_bytes.as_ptr(), p7_bytes.len() as u32, TRUE),
                TRUE
            );
            let ansi_name = b"sample.exe\0";
            let mut sig_a: CryptUiViewSignaturesStruct = std::mem::zeroed();
            sig_a.dw_size = std::mem::size_of::<CryptUiViewSignaturesStruct>() as u32;
            sig_a.choice = VIEW_SIG_CHOICE_MSG;
            sig_a.choice_word0 = h_msg as usize;
            sig_a.sz_file_name = ansi_name.as_ptr() as usize;
            let mut pages_a: *mut c_void = null_mut();
            let mut count_a: u32 = 0;
            assert_eq!(
                CryptUIGetViewSignaturesPagesA(
                    &sig_a as *const _ as *const c_void,
                    &mut pages_a,
                    &mut count_a,
                ),
                TRUE
            );
            assert_eq!(count_a, 1);
            // Caller can close its HCRYPTMSG handle immediately because GetPages duplicated it.
            assert_eq!(crypt32::CryptMsgClose(h_msg), TRUE);
            let p0_a = read_unaligned(pages_a as *const PropSheetPage);
            let st_a = read_unaligned(p0_a.l_param as *const ViewSignaturesState);
            assert!(!st_a.h_store.is_null());
            let cloned_a = read_unaligned(st_a.p_view_info);
            assert_ne!(cloned_a.sz_file_name, 0);
            let wide_name = read_wide_z_checked(cloned_a.sz_file_name as LPCWSTR).unwrap();
            assert_eq!(String::from_utf16(&wide_name).unwrap(), "sample.exe");

            let _ = crate::call_guest8(
                p0_a.pfn_callback,
                0,
                PSPCB_RELEASE as u64,
                pages_a as u64,
                0,
                0,
                0,
                0,
                0,
            );
            assert_eq!(CryptUIFreeViewSignaturesPagesA(pages_a, count_a), TRUE);
            assert_eq!(CryptUIFreeViewSignaturesPagesA(null_mut(), 0), TRUE);

            // 3. Choice == 0 (file name wide) + negative checks: wrong dwSize, bogus choice,
            //    unmapped szFileName, invalid HCRYPTMSG, null blob ptr.
            let w_name = to_wide_z("file_only.bin");
            let mut sig_file: CryptUiViewSignaturesStruct = std::mem::zeroed();
            sig_file.dw_size = std::mem::size_of::<CryptUiViewSignaturesStruct>() as u32;
            sig_file.choice = VIEW_SIG_CHOICE_NONE;
            sig_file.sz_file_name = w_name.as_ptr() as usize;
            let mut pages_f: *mut c_void = null_mut();
            let mut count_f: u32 = 0;
            assert_eq!(
                CryptUIGetViewSignaturesPagesW(
                    &sig_file as *const _ as *const c_void,
                    &mut pages_f,
                    &mut count_f,
                ),
                TRUE
            );
            assert_eq!(count_f, 1);
            let p0_f = read_unaligned(pages_f as *const PropSheetPage);
            let st_f = read_unaligned(p0_f.l_param as *const ViewSignaturesState);
            assert!(st_f.h_store.is_null());
            let _ = crate::call_guest8(
                p0_f.pfn_callback,
                0,
                PSPCB_RELEASE as u64,
                pages_f as u64,
                0,
                0,
                0,
                0,
                0,
            );
            assert_eq!(CryptUIFreeViewSignaturesPagesW(pages_f, count_f), TRUE);

            let bad_sz = 16u32;
            assert_eq!(
                CryptUIGetViewSignaturesPagesW(
                    &bad_sz as *const u32 as *const c_void,
                    &mut pages,
                    &mut count,
                ),
                FALSE
            );
            assert_eq!(last_error(), E_INVALIDARG as u32);

            let mut bad_sig: CryptUiViewSignaturesStruct = std::mem::zeroed();
            bad_sig.dw_size = std::mem::size_of::<CryptUiViewSignaturesStruct>() as u32;
            bad_sig.choice = 9;
            assert_eq!(
                CryptUIGetViewSignaturesPagesW(
                    &bad_sig as *const _ as *const c_void,
                    &mut pages,
                    &mut count,
                ),
                FALSE
            );
            assert_eq!(last_error(), E_INVALIDARG as u32);

            bad_sig.choice = VIEW_SIG_CHOICE_NONE;
            bad_sig.sz_file_name = 0x1000;
            assert_eq!(
                CryptUIGetViewSignaturesPagesW(
                    &bad_sig as *const _ as *const c_void,
                    &mut pages,
                    &mut count,
                ),
                FALSE
            );
            assert_eq!(last_error(), E_INVALIDARG as u32);
            bad_sig.sz_file_name = 0;

            bad_sig.choice = VIEW_SIG_CHOICE_BLOB;
            bad_sig.choice_word0 = 8;
            bad_sig.choice_word1 = 0;
            assert_eq!(
                CryptUIGetViewSignaturesPagesW(
                    &bad_sig as *const _ as *const c_void,
                    &mut pages,
                    &mut count,
                ),
                FALSE
            );
            assert_eq!(last_error(), E_INVALIDARG as u32);

            bad_sig.choice = VIEW_SIG_CHOICE_MSG;
            bad_sig.choice_word0 = 0x9999_9999;
            assert_eq!(
                CryptUIGetViewSignaturesPagesW(
                    &bad_sig as *const _ as *const c_void,
                    &mut pages,
                    &mut count,
                ),
                FALSE
            );
            assert_eq!(last_error(), err::ERROR_INVALID_HANDLE);

            crypt32::CertCloseStore(store, 0);
            crypt32::CertFreeCertificateContext(cert);
        }
    }

    #[test]
    fn free_ca_context_positive_and_negative() {
        unsafe {
            assert_eq!(CryptUIDlgFreeCAContext(null()), TRUE);

            // Allocate a LocalAlloc CRYPTUI_CA_CONTEXT with LocalAlloc string fields (dwSize == 0
            // matches retail CryptUIDlgSelectCA output at RVA 0x30979).
            let ca =
                LocalAlloc(LPTR, std::mem::size_of::<CryptUiCaContext>()) as *mut CryptUiCaContext;
            let name = LocalAlloc(LPTR, 16) as *mut u16;
            let machine = LocalAlloc(LPTR, 16) as *mut u16;
            assert!(!ca.is_null() && !name.is_null() && !machine.is_null());
            write_unaligned(
                ca,
                CryptUiCaContext {
                    dw_size: 0,
                    _pad0: 0,
                    pwsz_ca_name: name,
                    pwsz_ca_machine_name: machine,
                },
            );
            set_last_error(0);
            assert_eq!(CryptUIDlgFreeCAContext(ca as *const c_void), TRUE);
            assert_eq!(last_error(), 0);
            assert_eq!(LocalSize(ca as HANDLE), 0);
            assert_eq!(LocalSize(name as HANDLE), 0);
            assert_eq!(LocalSize(machine as HANDLE), 0);

            // Unmapped non-null pointer fails cleanly with ERROR_INVALID_PARAMETER.
            assert_eq!(CryptUIDlgFreeCAContext(0x1000 as *const c_void), FALSE);
            assert_eq!(last_error(), err::ERROR_INVALID_PARAMETER);
        }
    }
}
