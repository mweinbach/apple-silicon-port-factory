//! Retail Windows x64 `cryptui.dll` local modal property-sheet dialogs replacing
//! Wine 12 stub declarations in `db/wine12_exports.tsv`:
//! - `CryptUIDlgViewCRLA` / `CryptUIDlgViewCRLW` (Wine `#10`/`#11`, retail `#27`/`#28`, RVAs `0x38440`/`0x384e0`)
//! - `CryptUIDlgViewCTLA` / `CryptUIDlgViewCTLW` (Wine `#12`/`#13`, retail `#29`/`#30`, RVAs `0x38780`/`0x38830`)
//! - `CryptUIDlgViewCertificatePropertiesA` / `CryptUIDlgViewCertificatePropertiesW`
//!   (Wine `#15`/`#16`, retail `#32`/`#33`, RVAs `0x2e5d0`/`0x2e690`)
//!
//! # Verified static ABI evidence
//! Read-only static inspection via `xcrun llvm-objdump -p -d --no-show-raw-insn`
//! against SHA256-verified Microsoft x64 `cryptui.dll` version `10.0.26100.712`
//! (SHA256 `2504d12ef2a64881c4a4453cb64f6f6ea70fd74b0f41014fa7e6a53a599e4628`):
//!
//! - `CryptUIDlgViewCRLA` (`0x38440`) / `CryptUIDlgViewCRLW` (`0x384e0`):
//!   `BOOL WINAPI(PCCRYPTUI_VIEWCRL_STRUCTA/W pViewCRL)`.
//!   Input struct is 72 bytes (`0x48`): `dwSize @ +0x00` (must be `0x48`, else
//!   `SetLastError(E_INVALIDARG)` -> `FALSE`), `hwndParent @ +0x08`,
//!   `dwFlags @ +0x10` (bit 0 `CRYPTUI_HIDE_REVOCATIONLISTPAGE` hides page 1),
//!   `szTitle @ +0x18`, `pCRLContext @ +0x20`, `cStores @ +0x28`, `rghStores @ +0x30`,
//!   `cPropSheetPages @ +0x38` (capped at `0xFF`), `rgPropSheetPages @ +0x40`.
//!   `A` converts `szTitle` and `rgPropSheetPages` to wide and delegates to `W`.
//!   Displays built-in General (`0x8f`) and optional Revocation List (`0x90`) pages
//!   plus caller custom pages; sets `ERROR_CANCELLED` (`0x4c7`) when cancelled and
//!   returns `TRUE` iff the sheet was accepted (`>= 1`).
//! - `CryptUIDlgViewCTLA` (`0x38780`) / `CryptUIDlgViewCTLW` (`0x38830`):
//!   `BOOL WINAPI(PCCRYPTUI_VIEWCTL_STRUCTA/W pViewCTL)`.
//!   Input struct is 88 bytes (`0x58`): `dwSize @ +0x00` (must be `0x58`, else
//!   `SetLastError(E_INVALIDARG)` -> `FALSE`), `hwndParent @ +0x08`,
//!   `dwFlags @ +0x10` (bit 0 `CRYPTUI_HIDE_TRUSTLISTPAGE` hides page 1 for
//!   non-catalog CTLs), `szTitle @ +0x18`, `pCTLContext @ +0x20`,
//!   `cStores @ +0x38`, `rghStores @ +0x40`, `cPropSheetPages @ +0x48`
//!   (capped at `0xFF`), `rgPropSheetPages @ +0x50`.
//!   Checks `CTL_INFO.SubjectUsage` (`0x18003814c`) for single OID
//!   `"1.3.6.1.4.1.311.12.1.1"` (`szOID_CATALOG_LIST`): catalogs default to
//!   `"Security Catalog"` (`0xcfd`) with both General (`0xa0`) and Catalog (`0x95`)
//!   pages; ordinary CTLs default to `"Certificate Trust List"` (`0xcb3`) with
//!   General (`0x8a`) and optional Trust List (`0x8b`) pages. Opens a transient
//!   `CERT_STORE_PROV_MSG` store from `pCTLContext->hCryptMsg` for the lifetime
//!   of the dialog and closes it on return.
//! - `CryptUIDlgViewCertificatePropertiesA` (`0x2e5d0`) /
//!   `CryptUIDlgViewCertificatePropertiesW` (`0x2e690`):
//!   `BOOL WINAPI(PCCRYPTUI_VIEWCERTIFICATEPROPERTIES_STRUCTA/W pCertViewInfo, BOOL *pfPropertiesChanged)`.
//!   Input struct is 88 bytes (`0x58`): `dwSize @ +0x00` (must be `0x58`, else
//!   `SetLastError(E_INVALIDARG)` -> `FALSE`), `hwndParent @ +0x08`,
//!   `dwFlags @ +0x10`, `szTitle @ +0x18`, `pCertContext @ +0x20`,
//!   `pfnPropSheetCallback @ +0x28`, `pvCallbackData @ +0x30`, `cStores @ +0x38`,
//!   `rghStores @ +0x40`, `cPropSheetPages @ +0x48` (capped at `0xFF`),
//!   `rgPropSheetPages @ +0x50`.
//!   Initializes `*pfPropertiesChanged = FALSE` when non-null, discovers OID
//!   extension pages from `"CryptUIDlgClientCertPropPagesCallback"` (up to `0xFF`),
//!   hosts 4 built-in pages (General `0x89` with editable Friendly Name `0x66`
//!   and Description `0x65`, Details `0x9c`, Certification Path `0x9f`, and
//!   Cross-Certificates `0xa1`) plus caller and OID extension pages, persists
//!   edited `CERT_FRIENDLY_NAME_PROP_ID` / `CERT_DESCRIPTION_PROP_ID` on Apply/OK
//!   and sets `*pfPropertiesChanged = TRUE` when a property write succeeds.
//!
//! # Scope and invariants
//! - Genuine local Win32 modal UI built on `user32::dialog::DialogBoxIndirectParamW`
//!   and standard USER32 controls (`Button`, `Static`, `Edit`, `ListBox`) plus
//!   real child dialogs (`CreateDialogIndirectParamW/A`) for custom `PROPSHEETPAGE`s.
//! - Zero host UI interactions, zero network I/O, zero auto-dismiss in production:
//!   interactive sessions run the modal loop until dismissed; non-interactive
//!   headless sessions without any guest driver (custom page/callback/OID page/hook)
//!   fail honestly with `ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION` (`1459`).
//! - Strictly verifies `crypt32` ownership of every `PCCERT_CONTEXT`,
//!   `PCCRL_CONTEXT`, `PCCTL_CONTEXT`, and `HCERTSTORE`, duplicating handles into
//!   RAII guards before any callback or dialog begins.
//! - Snapshots all guest structs, strings, and pages before any guest callback;
//!   never holds any `Mutex` or `RefCell` borrow across `call_guest8` or `user32`
//!   message dispatch.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use crate::kernel32::memory::{inaccessible, read_terminated_bytes};
use crate::kernel32::module::{FindResourceA, FindResourceW};
use crate::kernel32::string::mb_to_wide;
use crate::kernel32::threadpool::valid_callback;
use crate::misc::crypt32;
use crate::misc::wintrust::{CertContext, CertInfo};
use crate::strings::to_wide_z;
use crate::teb::{last_error, set_last_error};
use crate::types::{
    err, BOOL, E_INVALIDARG, FALSE, HINSTANCE, HWND, LPCSTR, LPCWSTR, TRUE,
};
use crate::user32::{
    self, controls, dialog, message, misc, window, wm, ws, LPARAM, LRESULT, RECT, WPARAM,
};
use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::{null, null_mut, read_unaligned, write_unaligned};
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};

const CP_ACP: u32 = 0;
const X509_ASN_ENCODING: u32 = 0x0000_0001;
const PKCS_7_ASN_ENCODING: u32 = 0x0001_0000;
const CERT_STORE_PROV_MSG: usize = 1;
const CERT_SHA1_HASH_PROP_ID: u32 = 3;
const CERT_FRIENDLY_NAME_PROP_ID: u32 = 11;
const CERT_DESCRIPTION_PROP_ID: u32 = 13;
const CERT_ACCESS_STATE_PROP_ID: u32 = 14;
const CERT_NAME_SIMPLE_DISPLAY_TYPE: u32 = 4;
const CERT_NAME_ISSUER_FLAG: u32 = 0x0000_0001;
const CERT_X500_NAME_STR: u32 = 3;

const CRYPTUI_HIDE_REVOCATIONLISTPAGE: u32 = 0x0000_0001;
const CRYPTUI_HIDE_TRUSTLISTPAGE: u32 = 0x0000_0001;

const ERROR_CANCELLED: u32 = 1223; // 0x4c7
const ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION: u32 = 1459;
const ERROR_ARITHMETIC_OVERFLOW: u32 = 534;

const OID_CATALOG_LIST: &[u8] = b"1.3.6.1.4.1.311.12.1.1";
const OID_CERT_PROP_PAGES_CALLBACK: &[u8] = b"CryptUIDlgClientCertPropPagesCallback\0";

// Property-sheet constants (prsht.h).
const PSP_DLGINDIRECT: u32 = 0x0000_0001;
const PSP_USETITLE: u32 = 0x0000_0008;
const PSP_USECALLBACK: u32 = 0x0000_0080;
const PSPCB_RELEASE: u32 = 1;
const PSPCB_CREATE: u32 = 2;

const WM_NOTIFY: u32 = 0x004E;
const EN_CHANGE: u16 = 0x0300;
const LB_ADDSTRING: u32 = 0x0180;
const LB_RESETCONTENT: u32 = 0x0184;
const RT_DIALOG: usize = 5;

const PSM_SETCURSEL: u32 = wm::USER + 101;
const PSM_CHANGED: u32 = wm::USER + 104;
const PSM_UNCHANGED: u32 = wm::USER + 109;
const PSM_PRESSBUTTON: u32 = wm::USER + 113;
const PSM_GETCURRENTPAGEHWND: u32 = wm::USER + 118;

const PSBTN_FINISH: usize = 2;
const PSBTN_OK: usize = 3;
const PSBTN_APPLYNOW: usize = 4;
const PSBTN_CANCEL: usize = 5;

const PSN_SETACTIVE: u32 = 0u32.wrapping_sub(200);
const PSN_KILLACTIVE: u32 = 0u32.wrapping_sub(201);
const PSN_APPLY: u32 = 0u32.wrapping_sub(202);
const PSN_RESET: u32 = 0u32.wrapping_sub(203);
const PSN_QUERYCANCEL: u32 = 0u32.wrapping_sub(209);
const PSNRET_NOERROR: isize = 0;

// Dialog control IDs matching retail cryptui.dll general-page IDs and standard
// property-sheet action button IDs.
const IDOK: i32 = 1;
const IDCANCEL: i32 = 2;
const ID_APPLY: i32 = 0x3021;
const IDC_PAGE_LIST: i32 = 0x0064;
const IDC_DESCRIPTION: i32 = 0x0065;
const IDC_FRIENDLY_NAME: i32 = 0x0066;
const IDC_SUMMARY: i32 = 0x0067;
const IDC_FRIENDLY_LABEL: i32 = 0x0068;
const IDC_DESC_LABEL: i32 = 0x0069;
const IDC_TAB_BASE: u16 = 0x0600;

// Hard resource and allocation bounds.
const MAX_STORES: u32 = 0x1000;
const MAX_CUSTOM_PAGES: u32 = 0xFF;
const MAX_EXT_PAGES_PER_PROVIDER: usize = 20;
const MAX_TOTAL_EXT_PAGES: usize = 0xFF;
const MAX_OID_PROVIDERS: usize = 64;
const MAX_STRING_UNITS: usize = 4096;
const MAX_DISPLAY_ENTRIES: usize = 1024;
const MAX_VISIBLE_TAB_BUTTONS: usize = 16;
const MIN_PSP_SIZE: u32 = 72; // PROPSHEETPAGE_V1_SIZE on Win64
const MAX_PSP_SIZE: u32 = 4096;

// ---------------------------------------------------------------------------
// Verified Win64 ABI structures
// ---------------------------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy)]
struct CryptUiViewCrlStruct {
    dw_size: u32,
    _pad0: u32,
    hwnd_parent: HWND,
    dw_flags: u32,
    _pad1: u32,
    sz_title: usize,
    p_crl_context: *const c_void,
    c_stores: u32,
    _pad2: u32,
    rgh_stores: *const *mut c_void,
    c_prop_sheet_pages: u32,
    _pad3: u32,
    rg_prop_sheet_pages: *const c_void,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct CryptUiViewCtlStruct {
    dw_size: u32,
    _pad0: u32,
    hwnd_parent: HWND,
    dw_flags: u32,
    _pad1: u32,
    sz_title: usize,
    p_ctl_context: *const c_void,
    c_purposes_or_reserved: u32,
    _pad2: u32,
    rgsz_purposes_or_reserved: *const c_void,
    c_stores: u32,
    _pad3: u32,
    rgh_stores: *const *mut c_void,
    c_prop_sheet_pages: u32,
    _pad4: u32,
    rg_prop_sheet_pages: *const c_void,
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
    h_act_ctx: *mut c_void,
    hbm_header: usize,
}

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
struct NmHdr {
    hwnd_from: HWND,
    id_from: usize,
    code: u32,
    _pad0: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct PshNotify {
    hdr: NmHdr,
    l_param: LPARAM,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct DataBlob {
    cb_data: u32,
    _pad0: u32,
    pb_data: *const u8,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct AlgId {
    psz_obj_id: LPCSTR,
    parameters: DataBlob,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct CrlContextView {
    dw_cert_encoding_type: u32,
    _pad0: u32,
    pb_crl_encoded: *const u8,
    cb_crl_encoded: u32,
    _pad1: u32,
    p_crl_info: *const CrlInfoView,
    h_cert_store: *mut c_void,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct CrlEntryView {
    serial_number: DataBlob,
    revocation_date: u64,
    c_extension: u32,
    _pad0: u32,
    rg_extension: *const c_void,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct CrlInfoView {
    dw_version: u32,
    _pad0: u32,
    signature_algorithm: AlgId,
    issuer: DataBlob,
    this_update: u64,
    next_update: u64,
    c_crl_entry: u32,
    _pad1: u32,
    rg_crl_entry: *const CrlEntryView,
    c_extension: u32,
    _pad2: u32,
    rg_extension: *const c_void,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct CtlContextView {
    dw_msg_and_cert_encoding_type: u32,
    _pad0: u32,
    pb_ctl_encoded: *const u8,
    cb_ctl_encoded: u32,
    _pad1: u32,
    p_ctl_info: *const CtlInfoView,
    h_cert_store: *mut c_void,
    h_crypt_msg: *mut c_void,
    pb_ctl_content: *const u8,
    cb_ctl_content: u32,
    _pad2: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct CtlUsageView {
    c_usage_identifier: u32,
    _pad0: u32,
    rgpsz_usage_identifier: *const LPCSTR,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct CtlEntryView {
    subject_identifier: DataBlob,
    c_attribute: u32,
    _pad0: u32,
    rg_attribute: *const c_void,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct CtlInfoView {
    dw_version: u32,
    _pad0: u32,
    subject_usage: CtlUsageView,
    list_identifier: DataBlob,
    sequence_number: DataBlob,
    this_update: u64,
    next_update: u64,
    subject_algorithm: AlgId,
    c_ctl_entry: u32,
    _pad1: u32,
    rg_ctl_entry: *const CtlEntryView,
    c_extension: u32,
    _pad2: u32,
    rg_extension: *const c_void,
}

const _: () = {
    assert!(size_of::<CryptUiViewCrlStruct>() == 0x48);
    assert!(std::mem::offset_of!(CryptUiViewCrlStruct, p_crl_context) == 0x20);
    assert!(std::mem::offset_of!(CryptUiViewCrlStruct, c_stores) == 0x28);
    assert!(std::mem::offset_of!(CryptUiViewCrlStruct, rgh_stores) == 0x30);
    assert!(std::mem::offset_of!(CryptUiViewCrlStruct, c_prop_sheet_pages) == 0x38);
    assert!(std::mem::offset_of!(CryptUiViewCrlStruct, rg_prop_sheet_pages) == 0x40);

    assert!(size_of::<CryptUiViewCtlStruct>() == 0x58);
    assert!(std::mem::offset_of!(CryptUiViewCtlStruct, p_ctl_context) == 0x20);
    assert!(std::mem::offset_of!(CryptUiViewCtlStruct, c_stores) == 0x38);
    assert!(std::mem::offset_of!(CryptUiViewCtlStruct, rgh_stores) == 0x40);
    assert!(std::mem::offset_of!(CryptUiViewCtlStruct, c_prop_sheet_pages) == 0x48);
    assert!(std::mem::offset_of!(CryptUiViewCtlStruct, rg_prop_sheet_pages) == 0x50);

    assert!(size_of::<CryptUiViewCertificatePropertiesStruct>() == 0x58);
    assert!(std::mem::offset_of!(CryptUiViewCertificatePropertiesStruct, p_cert_context) == 0x20);
    assert!(
        std::mem::offset_of!(CryptUiViewCertificatePropertiesStruct, pfn_prop_sheet_callback)
            == 0x28
    );
    assert!(std::mem::offset_of!(CryptUiViewCertificatePropertiesStruct, c_stores) == 0x38);
    assert!(std::mem::offset_of!(CryptUiViewCertificatePropertiesStruct, rgh_stores) == 0x40);
    assert!(
        std::mem::offset_of!(CryptUiViewCertificatePropertiesStruct, c_prop_sheet_pages) == 0x48
    );
    assert!(
        std::mem::offset_of!(CryptUiViewCertificatePropertiesStruct, rg_prop_sheet_pages) == 0x50
    );

    assert!(size_of::<PropSheetPage>() == 0x68);
    assert!(size_of::<NmHdr>() == 24);
    assert!(size_of::<PshNotify>() == 32);
    assert!(size_of::<DataBlob>() == 16);
    assert!(size_of::<AlgId>() == 24);
    assert!(size_of::<CrlContextView>() == 40);
    assert!(size_of::<CrlEntryView>() == 40);
    assert!(size_of::<CrlInfoView>() == 96);
    assert!(size_of::<CtlContextView>() == 64);
    assert!(size_of::<CtlUsageView>() == 16);
    assert!(size_of::<CtlEntryView>() == 32);
    assert!(size_of::<CtlInfoView>() == 128);
};

// ---------------------------------------------------------------------------
// Verified crypt32 context & store ownership guards
// ---------------------------------------------------------------------------

unsafe fn is_owned_cert_context(ptr: *const c_void) -> bool {
    if ptr.is_null() || inaccessible(ptr as usize, size_of::<CertContext>(), false).is_some() {
        return false;
    }
    let saved = last_error();
    set_last_error(0);
    let prop = crypt32::CertEnumCertificateContextProperties(ptr, 0);
    let err_after = last_error();
    set_last_error(saved);
    !(prop == 0 && err_after == err::ERROR_INVALID_HANDLE)
}

unsafe fn is_owned_store(handle: *mut c_void) -> bool {
    if handle.is_null() {
        return false;
    }
    let saved = last_error();
    let mut cb = 0u32;
    let ok = crypt32::CertGetStoreProperty(handle, CERT_ACCESS_STATE_PROP_ID, null_mut(), &mut cb);
    set_last_error(saved);
    ok != FALSE
}

struct OwnedCert(*mut c_void);

impl OwnedCert {
    unsafe fn acquire(ptr: *const c_void) -> Result<Self, u32> {
        if ptr.is_null() || inaccessible(ptr as usize, size_of::<CertContext>(), false).is_some() {
            return Err(E_INVALIDARG as u32);
        }
        if !is_owned_cert_context(ptr) {
            return Err(err::ERROR_INVALID_HANDLE);
        }
        let dup = crypt32::CertDuplicateCertificateContext(ptr.cast_mut());
        if dup.is_null() || !is_owned_cert_context(dup) {
            return Err(err::ERROR_INVALID_HANDLE);
        }
        Ok(Self(dup))
    }

    fn as_ptr(&self) -> *mut c_void {
        self.0
    }
}

impl Drop for OwnedCert {
    fn drop(&mut self) {
        unsafe {
            crypt32::CertFreeCertificateContext(self.0);
        }
    }
}

struct OwnedCrl(*mut c_void);

impl OwnedCrl {
    unsafe fn acquire(ptr: *const c_void) -> Result<Self, u32> {
        if ptr.is_null()
            || inaccessible(ptr as usize, size_of::<CrlContextView>(), false).is_some()
        {
            return Err(E_INVALIDARG as u32);
        }
        let dup = crypt32::CertDuplicateCRLContext(ptr);
        if dup.is_null() {
            return Err(err::ERROR_INVALID_HANDLE);
        }
        Ok(Self(dup))
    }

    fn as_ptr(&self) -> *const c_void {
        self.0
    }
}

impl Drop for OwnedCrl {
    fn drop(&mut self) {
        unsafe {
            crypt32::CertFreeCRLContext(self.0);
        }
    }
}

struct OwnedCtl(*mut c_void);

impl OwnedCtl {
    unsafe fn acquire(ptr: *const c_void) -> Result<Self, u32> {
        if ptr.is_null()
            || inaccessible(ptr as usize, size_of::<CtlContextView>(), false).is_some()
        {
            return Err(E_INVALIDARG as u32);
        }
        let dup = crypt32::CertDuplicateCTLContext(ptr);
        if dup.is_null() {
            return Err(err::ERROR_INVALID_HANDLE);
        }
        Ok(Self(dup))
    }

    fn as_ptr(&self) -> *const c_void {
        self.0
    }
}

impl Drop for OwnedCtl {
    fn drop(&mut self) {
        unsafe {
            crypt32::CertFreeCTLContext(self.0);
        }
    }
}

struct OwnedStore(*mut c_void);

impl OwnedStore {
    unsafe fn duplicate_verified(handle: *mut c_void) -> Result<Self, u32> {
        if !is_owned_store(handle) {
            return Err(err::ERROR_INVALID_HANDLE);
        }
        let dup = crypt32::CertDuplicateStore(handle);
        if dup.is_null() || !is_owned_store(dup) {
            return Err(err::ERROR_INVALID_HANDLE);
        }
        Ok(Self(dup))
    }

    unsafe fn open_from_msg(h_msg: *mut c_void) -> Option<Self> {
        if h_msg.is_null() {
            return None;
        }
        let saved = last_error();
        let h = crypt32::CertOpenStore(
            CERT_STORE_PROV_MSG as *const u8,
            X509_ASN_ENCODING | PKCS_7_ASN_ENCODING,
            0,
            0,
            h_msg as *const c_void,
        );
        set_last_error(saved);
        if h.is_null() {
            None
        } else {
            Some(Self(h))
        }
    }
}

impl Drop for OwnedStore {
    fn drop(&mut self) {
        unsafe {
            crypt32::CertCloseStore(self.0, 0);
        }
    }
}

// ---------------------------------------------------------------------------
// Checked guest reading, snapshotting, and formatting helpers
// ---------------------------------------------------------------------------

fn interactive() -> bool {
    cfg!(target_os = "macos")
        && crate::macos::active()
        && !crate::macos::is_main_thread()
        && !crate::macos::single_surface_mode()
}

unsafe fn valid_owner(hwnd: HWND) -> Result<HWND, u32> {
    if hwnd.is_null() {
        return Ok(null_mut());
    }
    if window::IsWindow(hwnd) == FALSE {
        return Err(err::ERROR_INVALID_WINDOW_HANDLE);
    }
    Ok(hwnd)
}

unsafe fn read_struct_checked<T: Copy>(ptr: *const c_void, expected_size: u32) -> Result<T, u32> {
    if ptr.is_null() || inaccessible(ptr as usize, size_of::<u32>(), false).is_some() {
        return Err(E_INVALIDARG as u32);
    }
    let cb = read_unaligned(ptr as *const u32);
    if cb != expected_size || inaccessible(ptr as usize, size_of::<T>(), false).is_some() {
        return Err(E_INVALIDARG as u32);
    }
    Ok(read_unaligned(ptr as *const T))
}

unsafe fn read_wide_string_checked(ptr: usize) -> Result<String, u32> {
    let bytes =
        read_terminated_bytes::<2>(ptr, MAX_STRING_UNITS).map_err(|_| E_INVALIDARG as u32)?;
    let units: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    Ok(String::from_utf16_lossy(&units))
}

unsafe fn read_ansi_string_checked(ptr: usize) -> Result<String, u32> {
    let bytes =
        read_terminated_bytes::<1>(ptr, MAX_STRING_UNITS).map_err(|_| E_INVALIDARG as u32)?;
    let units = mb_to_wide(CP_ACP, 0, &bytes).map_err(|_| E_INVALIDARG as u32)?;
    Ok(String::from_utf16_lossy(&units))
}

unsafe fn read_opt_title(ptr: usize, ansi: bool) -> Result<Option<String>, u32> {
    if ptr == 0 {
        return Ok(None);
    }
    let text = if ansi {
        read_ansi_string_checked(ptr)?
    } else {
        read_wide_string_checked(ptr)?
    };
    Ok(Some(text))
}

unsafe fn read_cstr_lossy(ptr: LPCSTR) -> Option<String> {
    if ptr.is_null() {
        return None;
    }
    let bytes = read_terminated_bytes::<1>(ptr as usize, MAX_STRING_UNITS).ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

unsafe fn snapshot_stores(
    count: u32,
    ptr: *const *mut c_void,
) -> Result<Vec<OwnedStore>, u32> {
    if count == 0 {
        return Ok(Vec::new());
    }
    if count > MAX_STORES {
        return Err(E_INVALIDARG as u32);
    }
    let bytes = (count as usize)
        .checked_mul(size_of::<*mut c_void>())
        .ok_or(E_INVALIDARG as u32)?;
    if ptr.is_null() || inaccessible(ptr as usize, bytes, false).is_some() {
        return Err(E_INVALIDARG as u32);
    }
    let mut owned = Vec::new();
    owned
        .try_reserve_exact(count as usize)
        .map_err(|_| err::ERROR_NOT_ENOUGH_MEMORY)?;
    for i in 0..count as usize {
        let h = read_unaligned(ptr.add(i));
        if !h.is_null() {
            owned.push(OwnedStore::duplicate_verified(h)?);
        }
    }
    Ok(owned)
}

struct CustomPageSpec {
    title: String,
    ansi: bool,
    raw: Box<PropSheetPage>,
    // Keep wide title buffer alive when raw.psz_title points into it.
    _title_wide: Vec<u16>,
    // Keep template name string alive when non-indirect and non-integer resource.
    template_name_bytes: Vec<u8>,
    template_name_wide: Vec<u16>,
}

impl CustomPageSpec {
    fn has_callback(&self) -> bool {
        (self.raw.dw_flags & PSP_USECALLBACK) != 0 && self.raw.pfn_callback != 0
    }

    fn is_guest_driven(&self) -> bool {
        self.raw.pfn_dlg_proc != 0 || self.has_callback()
    }
}

unsafe fn validate_and_build_page(
    mut raw: PropSheetPage,
    ansi: bool,
    fallback_idx: usize,
) -> Result<CustomPageSpec, u32> {
    raw.dw_size = size_of::<PropSheetPage>() as u32;
    if raw.pfn_dlg_proc != 0 && !dialog::valid_dialog_proc(raw.pfn_dlg_proc) {
        return Err(E_INVALIDARG as u32);
    }
    if (raw.dw_flags & PSP_USECALLBACK) != 0
        && raw.pfn_callback != 0
        && !valid_callback(raw.pfn_callback)
    {
        return Err(E_INVALIDARG as u32);
    }

    let mut title_wide = Vec::new();
    let title = if (raw.dw_flags & PSP_USETITLE) != 0 && raw.psz_title != 0 {
        if raw.psz_title > 0xFFFF {
            let s = if ansi {
                read_ansi_string_checked(raw.psz_title)?
            } else {
                read_wide_string_checked(raw.psz_title)?
            };
            title_wide = to_wide_z(&s);
            raw.psz_title = title_wide.as_ptr() as usize;
            s
        } else {
            format!("Page {}", fallback_idx + 1)
        }
    } else {
        format!("Page {}", fallback_idx + 1)
    };

    let mut template_name_bytes = Vec::new();
    let mut template_name_wide = Vec::new();
    if (raw.dw_flags & PSP_DLGINDIRECT) != 0 {
        if raw.psz_template == 0 || inaccessible(raw.psz_template, 18, false).is_some() {
            return Err(E_INVALIDARG as u32);
        }
    } else if raw.psz_template > 0xFFFF {
        if ansi {
            let mut b = read_terminated_bytes::<1>(raw.psz_template, MAX_STRING_UNITS)
                .map_err(|_| E_INVALIDARG as u32)?;
            b.push(0);
            template_name_bytes = b;
        } else {
            let s = read_wide_string_checked(raw.psz_template)?;
            template_name_wide = to_wide_z(&s);
        }
    }

    Ok(CustomPageSpec {
        title,
        ansi,
        raw: Box::new(raw),
        _title_wide: title_wide,
        template_name_bytes,
        template_name_wide,
    })
}

unsafe fn snapshot_custom_pages(
    count: u32,
    ptr: *const c_void,
    ansi: bool,
) -> Result<Vec<CustomPageSpec>, u32> {
    if count == 0 {
        return Ok(Vec::new());
    }
    if count > MAX_CUSTOM_PAGES || ptr.is_null() {
        return Err(E_INVALIDARG as u32);
    }
    let mut pages = Vec::new();
    pages
        .try_reserve_exact(count as usize)
        .map_err(|_| err::ERROR_NOT_ENOUGH_MEMORY)?;
    let mut cursor = ptr as usize;
    for i in 0..count as usize {
        if inaccessible(cursor, size_of::<u32>(), false).is_some() {
            return Err(E_INVALIDARG as u32);
        }
        let page_size = read_unaligned(cursor as *const u32);
        if page_size < MIN_PSP_SIZE
            || page_size > MAX_PSP_SIZE
            || inaccessible(cursor, page_size as usize, false).is_some()
        {
            return Err(E_INVALIDARG as u32);
        }
        let mut buf = [0u8; size_of::<PropSheetPage>()];
        let copy_len = (page_size as usize).min(buf.len());
        std::ptr::copy_nonoverlapping(cursor as *const u8, buf.as_mut_ptr(), copy_len);
        let raw = read_unaligned(buf.as_ptr() as *const PropSheetPage);
        pages.push(validate_and_build_page(raw, ansi, i)?);
        cursor = cursor
            .checked_add(page_size as usize)
            .ok_or(E_INVALIDARG as u32)?;
    }
    Ok(pages)
}

unsafe fn invoke_oid_cert_prop_provider(
    pfn: usize,
    cert: *const c_void,
    out: &mut Vec<CustomPageSpec>,
) -> Result<(), u32> {
    if !valid_callback(pfn) || !misc::can_invoke_guest_hooks_on_this_thread() {
        return Ok(());
    }
    let mut buf = [PropSheetPage::zeroed(); MAX_EXT_PAGES_PER_PROVIDER];
    let mut count = MAX_EXT_PAGES_PER_PROVIDER as u32;
    let ok = crate::call_guest8(
        pfn,
        cert as u64,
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
    out.try_reserve(new_total - out.len())
        .map_err(|_| err::ERROR_NOT_ENOUGH_MEMORY)?;
    for raw in buf.iter().take(count as usize) {
        if raw.dw_size < MIN_PSP_SIZE || raw.dw_size > MAX_PSP_SIZE {
            return Err(E_INVALIDARG as u32);
        }
        let idx = out.len();
        out.push(validate_and_build_page(*raw, false, idx)?);
    }
    Ok(())
}

unsafe fn collect_oid_extension_pages(cert: *const c_void) -> Result<Vec<CustomPageSpec>, u32> {
    let h_func_set =
        crypt32::CryptInitOIDFunctionSet(OID_CERT_PROP_PAGES_CALLBACK.as_ptr() as LPCSTR, 0);
    if h_func_set.is_null() {
        return Ok(Vec::new());
    }
    let mut pages = Vec::new();

    // 1. In-process default OID providers installed via CryptInstallOIDFunctionAddress.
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
        if let Err(code) = invoke_oid_cert_prop_provider(pfn as usize, cert, &mut pages) {
            if !h_addr.is_null() {
                crypt32::CryptFreeOIDFunctionAddress(h_addr, 0);
            }
            return Err(code);
        }
    }
    if !h_addr.is_null() {
        crypt32::CryptFreeOIDFunctionAddress(h_addr, 0);
    }

    // 2. Registry-listed default DLL providers (retail RVA 0x2a77d..0x2a952).
    let mut cch = 0u32;
    if crypt32::CryptGetDefaultOIDDllList(h_func_set, 0, null_mut(), &mut cch) != FALSE
        && cch > 1
        && (cch as usize) <= MAX_STRING_UNITS * 8
    {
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
                        let res = invoke_oid_cert_prop_provider(pfn as usize, cert, &mut pages);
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

// Pure calendar formatting of Windows FILETIME (100ns ticks since 1601-01-01 UTC).
fn format_filetime_utc(ft: u64) -> String {
    if ft == 0 {
        return "None".to_string();
    }
    const TICKS_PER_SEC: u64 = 10_000_000;
    const SECS_PER_DAY: i64 = 86_400;
    const EPOCH_1601_TO_1970_DAYS: i64 = 134_774;

    let total_secs = (ft / TICKS_PER_SEC) as i64;
    let days_since_1601 = total_secs.div_euclid(SECS_PER_DAY);
    let secs_of_day = total_secs.rem_euclid(SECS_PER_DAY);
    let hour = secs_of_day / 3600;
    let min = (secs_of_day % 3600) / 60;
    let sec = secs_of_day % 60;

    // Civil date from days since 1970-01-01 (Howard Hinnant algorithm).
    let z = days_since_1601 - EPOCH_1601_TO_1970_DAYS + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02} {hour:02}:{min:02}:{sec:02} UTC")
}

fn format_hex_bytes(bytes: &[u8], reverse: bool, max_bytes: usize) -> String {
    if bytes.is_empty() {
        return "None".to_string();
    }
    let count = bytes.len().min(max_bytes);
    let mut out = String::with_capacity(count * 3);
    for i in 0..count {
        let b = if reverse {
            bytes[bytes.len() - 1 - i]
        } else {
            bytes[i]
        };
        if i > 0 {
            out.push(' ');
        }
        use std::fmt::Write;
        let _ = write!(&mut out, "{b:02x}");
    }
    if bytes.len() > max_bytes {
        out.push_str(" ...");
    }
    out
}

unsafe fn read_raw_blob_bounded(pb: *const u8, cb: u32, max_len: usize) -> Vec<u8> {
    let len = (cb as usize).min(max_len);
    if len == 0 || pb.is_null() || inaccessible(pb as usize, len, false).is_some() {
        return Vec::new();
    }
    let mut out = vec![0u8; len];
    std::ptr::copy_nonoverlapping(pb, out.as_mut_ptr(), len);
    out
}

unsafe fn read_blob_bytes_bounded(blob: DataBlob, max_len: usize) -> Vec<u8> {
    read_raw_blob_bounded(blob.pb_data, blob.cb_data, max_len)
}

unsafe fn format_x500_name_ptr(blob_ptr: *const c_void) -> String {
    let mut cch = crypt32::CertNameToStrW(
        X509_ASN_ENCODING,
        blob_ptr,
        CERT_X500_NAME_STR,
        null_mut(),
        0,
    );
    if cch <= 1 || cch > MAX_STRING_UNITS as u32 {
        return "Unknown".to_string();
    }
    let mut buf = vec![0u16; cch as usize];
    cch = crypt32::CertNameToStrW(
        X509_ASN_ENCODING,
        blob_ptr,
        CERT_X500_NAME_STR,
        buf.as_mut_ptr(),
        cch,
    );
    let len = (cch as usize).saturating_sub(1).min(buf.len());
    String::from_utf16_lossy(&buf[..len])
}

unsafe fn read_cert_wide_prop(cert: *const c_void, prop_id: u32) -> String {
    let mut cb = 0u32;
    if crypt32::CertGetCertificateContextProperty(cert, prop_id, null_mut(), &mut cb) == FALSE
        || cb < 2
        || (cb as usize) > MAX_STRING_UNITS * 2
    {
        return String::new();
    }
    let mut raw = vec![0u8; cb as usize];
    if crypt32::CertGetCertificateContextProperty(
        cert,
        prop_id,
        raw.as_mut_ptr() as *mut c_void,
        &mut cb,
    ) == FALSE
    {
        return String::new();
    }
    let used = (cb as usize).min(raw.len());
    let mut units: Vec<u16> = raw[..used]
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    while units.last() == Some(&0) {
        units.pop();
    }
    String::from_utf16_lossy(&units)
}

unsafe fn write_cert_wide_prop(cert: *const c_void, prop_id: u32, text: &str) -> bool {
    if text.is_empty() {
        return crypt32::CertSetCertificateContextProperty(cert, prop_id, 0, null()) != FALSE;
    }
    let wide = to_wide_z(text);
    let bytes: Vec<u8> = wide.iter().flat_map(|u| u.to_le_bytes()).collect();
    let blob = DataBlob {
        cb_data: bytes.len() as u32,
        _pad0: 0,
        pb_data: bytes.as_ptr(),
    };
    crypt32::CertSetCertificateContextProperty(
        cert,
        prop_id,
        0,
        &blob as *const DataBlob as *const c_void,
    ) != FALSE
}

unsafe fn read_cert_name_simple(cert: *mut c_void, issuer: bool) -> String {
    let flags = if issuer { CERT_NAME_ISSUER_FLAG } else { 0 };
    let cch = crypt32::CertGetNameStringW(
        cert,
        CERT_NAME_SIMPLE_DISPLAY_TYPE,
        flags,
        null_mut(),
        null_mut(),
        0,
    );
    if cch <= 1 || cch > MAX_STRING_UNITS as u32 {
        return "Unknown".to_string();
    }
    let mut buf = vec![0u16; cch as usize];
    let written = crypt32::CertGetNameStringW(
        cert,
        CERT_NAME_SIMPLE_DISPLAY_TYPE,
        flags,
        null_mut(),
        buf.as_mut_ptr(),
        cch,
    );
    let len = (written as usize).saturating_sub(1).min(buf.len());
    String::from_utf16_lossy(&buf[..len])
}

// ---------------------------------------------------------------------------
// Built-in page builders for CRL, CTL, and Certificate Properties
// ---------------------------------------------------------------------------

struct BuiltinPageData {
    title: String,
    summary: String,
    items: Vec<String>,
    editable_cert_props: bool,
}

unsafe fn extract_crl_pages(crl: &OwnedCrl, hide_revocation_list: bool) -> Vec<BuiltinPageData> {
    let ctx = read_unaligned(crl.as_ptr() as *const CrlContextView);
    let mut general = Vec::new();
    let mut revoked = Vec::new();

    if !ctx.p_crl_info.is_null()
        && inaccessible(ctx.p_crl_info as usize, size_of::<CrlInfoView>(), false).is_none()
    {
        let info = read_unaligned(ctx.p_crl_info);
        general.push(format!("Version: V{}", info.dw_version.saturating_add(1)));
        general.push(format!(
            "Issuer: {}",
            format_x500_name_ptr(&info.issuer as *const DataBlob as *const c_void)
        ));
        let alg = read_cstr_lossy(info.signature_algorithm.psz_obj_id)
            .unwrap_or_else(|| "Unknown".to_string());
        general.push(format!("Signature algorithm: {alg}"));
        general.push(format!(
            "Effective date: {}",
            format_filetime_utc(info.this_update)
        ));
        general.push(format!(
            "Next update: {}",
            format_filetime_utc(info.next_update)
        ));
        general.push(format!("Revoked certificates: {}", info.c_crl_entry));
        general.push(format!("Extensions: {}", info.c_extension));

        if info.c_crl_entry > 0 && !info.rg_crl_entry.is_null() {
            let display = (info.c_crl_entry as usize).min(MAX_DISPLAY_ENTRIES);
            let array_bytes = display.saturating_mul(size_of::<CrlEntryView>());
            if inaccessible(info.rg_crl_entry as usize, array_bytes, false).is_none() {
                for i in 0..display {
                    let entry = read_unaligned(info.rg_crl_entry.add(i));
                    let serial = read_blob_bytes_bounded(entry.serial_number, 64);
                    revoked.push(format!(
                        "Serial: {} | Revoked: {}",
                        format_hex_bytes(&serial, true, 64),
                        format_filetime_utc(entry.revocation_date)
                    ));
                }
            }
        }
    } else {
        general.push(format!("Encoded CRL bytes: {}", ctx.cb_crl_encoded));
    }

    if revoked.is_empty() {
        revoked.push("No revoked certificates".to_string());
    }

    let mut pages = vec![BuiltinPageData {
        title: "General".to_string(),
        summary: "Certificate Revocation List — General".to_string(),
        items: general,
        editable_cert_props: false,
    }];
    if !hide_revocation_list {
        pages.push(BuiltinPageData {
            title: "Revocation List".to_string(),
            summary: "Certificate Revocation List — Revocation List".to_string(),
            items: revoked,
            editable_cert_props: false,
        });
    }
    pages
}

unsafe fn ctl_is_catalog(info: &CtlInfoView) -> bool {
    if info.subject_usage.c_usage_identifier != 1
        || info.subject_usage.rgpsz_usage_identifier.is_null()
        || inaccessible(
            info.subject_usage.rgpsz_usage_identifier as usize,
            size_of::<LPCSTR>(),
            false,
        )
        .is_some()
    {
        return false;
    }
    let first = read_unaligned(info.subject_usage.rgpsz_usage_identifier);
    if first.is_null() {
        return false;
    }
    read_terminated_bytes::<1>(first as usize, 128)
        .map(|b| b.as_slice() == OID_CATALOG_LIST)
        .unwrap_or(false)
}

unsafe fn extract_ctl_pages(
    ctl: &OwnedCtl,
    hide_trust_list: bool,
) -> (bool, Vec<BuiltinPageData>) {
    let ctx = read_unaligned(ctl.as_ptr() as *const CtlContextView);
    let mut is_catalog = false;
    let mut general = Vec::new();
    let mut entries = Vec::new();

    if !ctx.p_ctl_info.is_null()
        && inaccessible(ctx.p_ctl_info as usize, size_of::<CtlInfoView>(), false).is_none()
    {
        let info = read_unaligned(ctx.p_ctl_info);
        is_catalog = ctl_is_catalog(&info);
        general.push(format!(
            "Type: {}",
            if is_catalog {
                "Security Catalog"
            } else {
                "Certificate Trust List"
            }
        ));
        general.push(format!("Version: V{}", info.dw_version.saturating_add(1)));

        let usage_count = (info.subject_usage.c_usage_identifier as usize).min(64);
        if usage_count > 0 && !info.subject_usage.rgpsz_usage_identifier.is_null() {
            let bytes = usage_count * size_of::<LPCSTR>();
            if inaccessible(
                info.subject_usage.rgpsz_usage_identifier as usize,
                bytes,
                false,
            )
            .is_none()
            {
                let mut oids = Vec::with_capacity(usage_count);
                for i in 0..usage_count {
                    let p = read_unaligned(info.subject_usage.rgpsz_usage_identifier.add(i));
                    if let Some(s) = read_cstr_lossy(p) {
                        oids.push(s);
                    }
                }
                if !oids.is_empty() {
                    general.push(format!("Subject usage: {}", oids.join(", ")));
                }
            }
        }

        let list_id = read_blob_bytes_bounded(info.list_identifier, 64);
        if !list_id.is_empty() {
            general.push(format!(
                "List identifier: {}",
                format_hex_bytes(&list_id, false, 64)
            ));
        }
        let seq = read_blob_bytes_bounded(info.sequence_number, 64);
        if !seq.is_empty() {
            general.push(format!(
                "Sequence number: {}",
                format_hex_bytes(&seq, true, 64)
            ));
        }
        general.push(format!(
            "Effective date: {}",
            format_filetime_utc(info.this_update)
        ));
        general.push(format!(
            "Next update: {}",
            format_filetime_utc(info.next_update)
        ));
        let alg = read_cstr_lossy(info.subject_algorithm.psz_obj_id)
            .unwrap_or_else(|| "Unknown".to_string());
        general.push(format!("Subject algorithm: {alg}"));
        general.push(format!("Entries: {}", info.c_ctl_entry));
        general.push(format!("Extensions: {}", info.c_extension));

        if info.c_ctl_entry > 0 && !info.rg_ctl_entry.is_null() {
            let display = (info.c_ctl_entry as usize).min(MAX_DISPLAY_ENTRIES);
            let array_bytes = display.saturating_mul(size_of::<CtlEntryView>());
            if inaccessible(info.rg_ctl_entry as usize, array_bytes, false).is_none() {
                for i in 0..display {
                    let entry = read_unaligned(info.rg_ctl_entry.add(i));
                    let subj = read_blob_bytes_bounded(entry.subject_identifier, 64);
                    entries.push(format!(
                        "Entry {}: {} (attributes: {})",
                        i + 1,
                        format_hex_bytes(&subj, false, 64),
                        entry.c_attribute
                    ));
                }
            }
        }
    } else {
        general.push(format!("Encoded CTL bytes: {}", ctx.cb_ctl_encoded));
    }

    if entries.is_empty() {
        entries.push("No entries".to_string());
    }

    let kind_label = if is_catalog {
        "Security Catalog"
    } else {
        "Certificate Trust List"
    };
    let mut pages = vec![BuiltinPageData {
        title: "General".to_string(),
        summary: format!("{kind_label} — General"),
        items: general,
        editable_cert_props: false,
    }];
    // Retail RVA 0x38965: Security Catalogs always include the second page (0x95);
    // ordinary CTLs omit Trust List (0x8b) when CRYPTUI_HIDE_TRUSTLISTPAGE is set.
    if is_catalog || !hide_trust_list {
        let second_title = if is_catalog {
            "Security Catalog"
        } else {
            "Trust List"
        };
        pages.push(BuiltinPageData {
            title: second_title.to_string(),
            summary: format!("{kind_label} — {second_title}"),
            items: entries,
            editable_cert_props: false,
        });
    }
    (is_catalog, pages)
}

struct CertPropEditor {
    cert: OwnedCert,
    initial_friendly: String,
    initial_description: String,
    saved_friendly: RefCell<String>,
    saved_description: RefCell<String>,
    changed: Cell<bool>,
}

unsafe fn extract_cert_pages(
    cert: &OwnedCert,
    store_count: usize,
) -> (String, String, Vec<BuiltinPageData>) {
    let cert_ptr = cert.as_ptr();
    let friendly = read_cert_wide_prop(cert_ptr, CERT_FRIENDLY_NAME_PROP_ID);
    let description = read_cert_wide_prop(cert_ptr, CERT_DESCRIPTION_PROP_ID);
    let subject = read_cert_name_simple(cert_ptr, false);
    let issuer = read_cert_name_simple(cert_ptr, true);

    let mut sha1_cb = 0u32;
    let thumbprint = if crypt32::CertGetCertificateContextProperty(
        cert_ptr,
        CERT_SHA1_HASH_PROP_ID,
        null_mut(),
        &mut sha1_cb,
    ) != FALSE
        && sha1_cb > 0
        && sha1_cb <= 64
    {
        let mut hash = vec![0u8; sha1_cb as usize];
        if crypt32::CertGetCertificateContextProperty(
            cert_ptr,
            CERT_SHA1_HASH_PROP_ID,
            hash.as_mut_ptr() as *mut c_void,
            &mut sha1_cb,
        ) != FALSE
        {
            format_hex_bytes(&hash[..(sha1_cb as usize).min(hash.len())], false, 64)
        } else {
            "Unavailable".to_string()
        }
    } else {
        "Unavailable".to_string()
    };

    let general = vec![
        format!("Subject: {subject}"),
        format!("Issuer: {issuer}"),
        format!("Thumbprint (SHA-1): {thumbprint}"),
    ];

    let mut details = Vec::new();
    let cc = read_unaligned(cert_ptr as *const CertContext);
    if !cc.p_cert_info.is_null()
        && inaccessible(cc.p_cert_info as usize, size_of::<CertInfo>(), false).is_none()
    {
        let ci = read_unaligned(cc.p_cert_info);
        let serial = read_raw_blob_bounded(ci.serial_number.pb_data, ci.serial_number.cb_data, 64);
        let sig_alg = read_cstr_lossy(ci.signature_algorithm.psz_obj_id)
            .unwrap_or_else(|| "Unknown".to_string());
        details.push(format!("Version: V{}", ci.dw_version.saturating_add(1)));
        details.push(format!(
            "Serial number: {}",
            format_hex_bytes(&serial, true, 64)
        ));
        details.push(format!("Signature algorithm: {sig_alg}"));
        details.push(format!(
            "Issuer: {}",
            format_x500_name_ptr(&ci.issuer as *const _ as *const c_void)
        ));
        details.push(format!("Valid from: {}", format_filetime_utc(ci.not_before)));
        details.push(format!("Valid to: {}", format_filetime_utc(ci.not_after)));
        details.push(format!(
            "Subject: {}",
            format_x500_name_ptr(&ci.subject as *const _ as *const c_void)
        ));
        details.push(format!("Extensions: {}", ci.c_extension));
    }
    details.push(format!("Thumbprint (SHA-1): {thumbprint}"));

    let hierarchy = vec![
        format!("Subject: {subject}"),
        format!("Issued by: {issuer}"),
        format!("Additional stores: {store_count}"),
    ];

    let mut props = Vec::new();
    let mut prev_prop = 0u32;
    for _ in 0..128 {
        let next = crypt32::CertEnumCertificateContextProperties(cert_ptr, prev_prop);
        if next == 0 {
            break;
        }
        props.push(format!("Property ID: {next}"));
        prev_prop = next;
    }
    if props.is_empty() {
        props.push("No stored extended properties".to_string());
    }

    let pages = vec![
        BuiltinPageData {
            title: "General".to_string(),
            summary: "Certificate Properties — General".to_string(),
            items: general,
            editable_cert_props: true,
        },
        BuiltinPageData {
            title: "Details".to_string(),
            summary: "Certificate Properties — Details".to_string(),
            items: details,
            editable_cert_props: false,
        },
        BuiltinPageData {
            title: "Certification Path".to_string(),
            summary: "Certificate Properties — Certification Path".to_string(),
            items: hierarchy,
            editable_cert_props: false,
        },
        BuiltinPageData {
            title: "Cross-Certificates".to_string(),
            summary: "Certificate Properties — Cross-Certificates".to_string(),
            items: props,
            editable_cert_props: false,
        },
    ];
    (friendly, description, pages)
}

// ---------------------------------------------------------------------------
// Genuine local Win32 modal property-sheet dialog host
// ---------------------------------------------------------------------------

// Guaranteed PSPCB_RELEASE teardown for every custom/extension page with
// PSP_USECALLBACK. Always runs outside any thread-local borrow or lock.
struct PageReleaseGuard {
    pages: Vec<CustomPageSpec>,
}

impl Drop for PageReleaseGuard {
    fn drop(&mut self) {
        unsafe {
            if !misc::can_invoke_guest_hooks_on_this_thread() {
                return;
            }
            for page in &mut self.pages {
                if page.has_callback() && valid_callback(page.raw.pfn_callback) {
                    let psp_ptr = (&mut *page.raw) as *mut PropSheetPage as u64;
                    let _ = crate::call_guest8(
                        page.raw.pfn_callback,
                        0,
                        PSPCB_RELEASE as u64,
                        psp_ptr,
                        0,
                        0,
                        0,
                        0,
                        0,
                    );
                }
            }
        }
    }
}

struct ActiveCustomPage {
    title: String,
    ansi: bool,
    h_instance: HINSTANCE,
    dw_flags: u32,
    psz_template: usize,
    pfn_dlg_proc: usize,
    psp_ptr: usize,
    template_name_bytes: Vec<u8>,
    template_name_wide: Vec<u16>,
    hwnd: Cell<HWND>,
}

struct Sheet {
    id: usize,
    hwnd: Cell<HWND>,
    builtin_pages: Vec<BuiltinPageData>,
    custom_pages: Vec<ActiveCustomPage>,
    cert_editor: Option<CertPropEditor>,
    sheet_callback: usize,
    sheet_callback_data: usize,
    selected: Cell<usize>,
    page_area: Cell<RECT>,
    busy: Cell<bool>,
    accepted: Cell<bool>,
    cancelled: Cell<bool>,
    error: Cell<u32>,
    init_hwnd_for_release: Cell<HWND>,
}

thread_local! {
    // Support nested modal dialogs via a stack keyed by non-pointer token on
    // WM_INITDIALOG and by HWND thereafter. Never hold borrows across dispatch.
    static SHEETS: RefCell<Vec<Rc<Sheet>>> = const { RefCell::new(Vec::new()) };
}

fn has_guest_driver(custom_pages: &[CustomPageSpec], sheet_callback: usize) -> bool {
    sheet_callback != 0
        || custom_pages.iter().any(CustomPageSpec::is_guest_driven)
        || misc::has_hooks(misc::WH_CALLWNDPROC)
        || misc::has_hooks(misc::WH_GETMESSAGE)
        || misc::has_hooks(misc::WH_MSGFILTER)
        || misc::has_hooks(misc::WH_SYSMSGFILTER)
}

fn push_dlg_item(
    words: &mut Vec<u16>,
    style: u32,
    rect: [i16; 4],
    id: u16,
    class_ord: u16,
    text: &str,
) {
    if words.len() & 1 != 0 {
        words.push(0);
    }
    words[4] = words[4].wrapping_add(1);
    let full_style = ws::CHILD | ws::VISIBLE | style;
    words.extend_from_slice(&[
        full_style as u16,
        (full_style >> 16) as u16,
        0,
        0,
        rect[0] as u16,
        rect[1] as u16,
        rect[2] as u16,
        rect[3] as u16,
        id,
        0xFFFF,
        class_ord,
    ]);
    words.extend(to_wide_z(text));
    words.push(0); // zero creation data
}

fn build_sheet_template(
    caption: &str,
    tab_titles: &[String],
    has_cert_editor: bool,
) -> (Vec<u16>, RECT) {
    const DS_MODALFRAME: u32 = 0x0080;
    const DS_SETFONT: u32 = 0x0040;

    let width: i16 = 320;
    let visible_tabs = tab_titles.len().min(MAX_VISIBLE_TAB_BUTTONS);
    let cols = visible_tabs.clamp(1, 4) as i16;
    let rows = visible_tabs.div_ceil(cols as usize) as i16;
    let tab_top: i16 = 6;
    let content_top: i16 = tab_top + rows * 16 + 4;
    let content_height: i16 = 166;
    let button_y: i16 = content_top + content_height + 8;
    let height: i16 = button_y + 20;

    // Omit WS_VISIBLE so DialogBoxIndirectParamW finishes WM_INITDIALOG before
    // showing the window via ShowWindow (matching standard modal Win32 dialogs).
    let style = ws::POPUP | ws::CAPTION | ws::SYSMENU | DS_MODALFRAME | DS_SETFONT;
    let mut words = vec![
        style as u16,
        (style >> 16) as u16,
        0,
        0,
        0, // cdit updated by push_dlg_item
        32,
        24,
        width as u16,
        height as u16,
        0,
        0,
    ];
    words.extend(to_wide_z(caption));
    words.push(8);
    words.extend(to_wide_z("MS Shell Dlg"));

    let usable_w = width - 12;
    let col_w = usable_w / cols;
    for (idx, title) in tab_titles.iter().take(visible_tabs).enumerate() {
        let col = (idx as i16) % cols;
        let row = (idx as i16) / cols;
        let x = 6 + col * col_w;
        let y = tab_top + row * 16;
        push_dlg_item(
            &mut words,
            ws::TABSTOP | controls::BS_PUSHBUTTON,
            [x, y, col_w - 2, 14],
            IDC_TAB_BASE + idx as u16,
            0x0080,
            title,
        );
    }

    push_dlg_item(
        &mut words,
        controls::SS_LEFT,
        [6, content_top, usable_w, 12],
        IDC_SUMMARY as u16,
        0x0082,
        "",
    );

    let list_top = if has_cert_editor {
        push_dlg_item(
            &mut words,
            controls::SS_LEFT,
            [6, content_top + 16, 62, 12],
            IDC_FRIENDLY_LABEL as u16,
            0x0082,
            "Friendly name:",
        );
        push_dlg_item(
            &mut words,
            ws::TABSTOP | ws::BORDER | controls::ES_AUTOHSCROLL,
            [70, content_top + 14, usable_w - 64, 14],
            IDC_FRIENDLY_NAME as u16,
            0x0081,
            "",
        );
        push_dlg_item(
            &mut words,
            controls::SS_LEFT,
            [6, content_top + 34, 62, 12],
            IDC_DESC_LABEL as u16,
            0x0082,
            "Description:",
        );
        push_dlg_item(
            &mut words,
            ws::TABSTOP | ws::BORDER | controls::ES_AUTOHSCROLL,
            [70, content_top + 32, usable_w - 64, 14],
            IDC_DESCRIPTION as u16,
            0x0081,
            "",
        );
        content_top + 52
    } else {
        content_top + 16
    };
    let list_h = (content_top + content_height) - list_top;
    push_dlg_item(
        &mut words,
        ws::TABSTOP | ws::BORDER | ws::VSCROLL,
        [6, list_top, usable_w, list_h.max(24)],
        IDC_PAGE_LIST as u16,
        0x0083,
        "",
    );

    push_dlg_item(
        &mut words,
        ws::TABSTOP | controls::BS_DEFPUSHBUTTON,
        [width - 166, button_y, 50, 14],
        IDOK as u16,
        0x0080,
        "OK",
    );
    push_dlg_item(
        &mut words,
        ws::TABSTOP | controls::BS_PUSHBUTTON,
        [width - 112, button_y, 50, 14],
        IDCANCEL as u16,
        0x0080,
        "Cancel",
    );
    push_dlg_item(
        &mut words,
        ws::TABSTOP | controls::BS_PUSHBUTTON | if has_cert_editor { 0 } else { ws::DISABLED },
        [width - 58, button_y, 50, 14],
        ID_APPLY as u16,
        0x0080,
        "Apply",
    );

    let area = RECT::new(
        6,
        content_top as i32,
        (width - 6) as i32,
        (content_top + content_height) as i32,
    );
    (words, area)
}

fn build_child_page_template(title: &str, width: i16, height: i16) -> Vec<u16> {
    const DS_CONTROL: u32 = 0x0400;
    let style = ws::CHILD | DS_CONTROL;
    let mut words = vec![
        style as u16,
        (style >> 16) as u16,
        0,
        0,
        0,
        0,
        0,
        width.max(40) as u16,
        height.max(40) as u16,
        0,
        0,
    ];
    words.extend(to_wide_z(title));
    words
}

unsafe fn read_dlg_item_text(hwnd: HWND, id: i32) -> String {
    let child = dialog::GetDlgItem(hwnd, id);
    if child.is_null() {
        return String::new();
    }
    let len = window::GetWindowTextLengthW(child);
    if len <= 0 || len as usize >= MAX_STRING_UNITS {
        return String::new();
    }
    let mut buf = vec![0u16; len as usize + 1];
    let copied = dialog::GetDlgItemTextW(hwnd, id, buf.as_mut_ptr(), buf.len() as i32);
    let used = (copied as usize).min(len as usize);
    String::from_utf16_lossy(&buf[..used])
}

unsafe fn set_ctrl_visible(hwnd: HWND, id: i32, visible: bool) {
    let child = dialog::GetDlgItem(hwnd, id);
    if !child.is_null() {
        window::ShowWindow(child, if visible { window::SW_SHOW } else { window::SW_HIDE });
    }
}

impl Sheet {
    fn total_pages(&self) -> usize {
        self.builtin_pages.len() + self.custom_pages.len()
    }

    unsafe fn send_page_notify(&self, page_hwnd: HWND, code: u32, l_param: LPARAM) -> isize {
        if page_hwnd.is_null() || window::IsWindow(page_hwnd) == FALSE {
            return 0;
        }
        window::SetWindowLongPtrW(page_hwnd, dialog::DWLP_MSGRESULT, 0);
        let notify = PshNotify {
            hdr: NmHdr {
                hwnd_from: self.hwnd.get(),
                id_from: 0,
                code,
                _pad0: 0,
            },
            l_param,
        };
        let _ = message::SendMessageW(
            page_hwnd,
            WM_NOTIFY,
            0,
            &notify as *const PshNotify as LPARAM,
        );
        if window::IsWindow(page_hwnd) == FALSE {
            return 0;
        }
        window::GetWindowLongPtrW(page_hwnd, dialog::DWLP_MSGRESULT)
    }

    unsafe fn create_custom_page_dialogs(&self, sheet_hwnd: HWND) {
        let area = self.page_area.get();
        let w = area.width().max(60);
        let h = area.height().max(40);
        for page in &self.custom_pages {
            if page.pfn_dlg_proc == 0 && (page.dw_flags & PSP_DLGINDIRECT) == 0 {
                continue;
            }
            let child = if (page.dw_flags & PSP_DLGINDIRECT) != 0 {
                if page.ansi {
                    dialog::CreateDialogIndirectParamA(
                        page.h_instance,
                        page.psz_template as *const u8,
                        sheet_hwnd,
                        page.pfn_dlg_proc,
                        page.psp_ptr as LPARAM,
                    )
                } else {
                    dialog::CreateDialogIndirectParamW(
                        page.h_instance,
                        page.psz_template as *const u8,
                        sheet_hwnd,
                        page.pfn_dlg_proc,
                        page.psp_ptr as LPARAM,
                    )
                }
            } else {
                let has_resource = if !page.h_instance.is_null() && page.psz_template != 0 {
                    if page.ansi {
                        let name = if page.psz_template <= 0xFFFF {
                            page.psz_template as LPCSTR
                        } else {
                            page.template_name_bytes.as_ptr() as LPCSTR
                        };
                        !FindResourceA(page.h_instance, name, RT_DIALOG as LPCSTR).is_null()
                    } else {
                        let name = if page.psz_template <= 0xFFFF {
                            page.psz_template as LPCWSTR
                        } else {
                            page.template_name_wide.as_ptr()
                        };
                        !FindResourceW(page.h_instance, name, RT_DIALOG as LPCWSTR).is_null()
                    }
                } else {
                    false
                };
                if has_resource {
                    if page.ansi {
                        let name = if page.psz_template <= 0xFFFF {
                            page.psz_template as LPCSTR
                        } else {
                            page.template_name_bytes.as_ptr() as LPCSTR
                        };
                        dialog::CreateDialogParamA(
                            page.h_instance,
                            name,
                            sheet_hwnd,
                            page.pfn_dlg_proc,
                            page.psp_ptr as LPARAM,
                        )
                    } else {
                        let name = if page.psz_template <= 0xFFFF {
                            page.psz_template as LPCWSTR
                        } else {
                            page.template_name_wide.as_ptr()
                        };
                        dialog::CreateDialogParamW(
                            page.h_instance,
                            name,
                            sheet_hwnd,
                            page.pfn_dlg_proc,
                            page.psp_ptr as LPARAM,
                        )
                    }
                } else {
                    let fallback = build_child_page_template(&page.title, 280, 140);
                    if page.ansi {
                        dialog::CreateDialogIndirectParamA(
                            page.h_instance,
                            fallback.as_ptr().cast(),
                            sheet_hwnd,
                            page.pfn_dlg_proc,
                            page.psp_ptr as LPARAM,
                        )
                    } else {
                        dialog::CreateDialogIndirectParamW(
                            page.h_instance,
                            fallback.as_ptr().cast(),
                            sheet_hwnd,
                            page.pfn_dlg_proc,
                            page.psp_ptr as LPARAM,
                        )
                    }
                }
            };
            if !child.is_null() && window::IsWindow(child) != FALSE {
                window::MoveWindow(child, area.left, area.top, w, h, FALSE);
                window::ShowWindow(child, window::SW_HIDE);
                page.hwnd.set(child);
            }
            if window::IsWindow(sheet_hwnd) == FALSE {
                return;
            }
        }
    }

    unsafe fn populate_builtin_page(&self, sheet_hwnd: HWND, idx: usize) {
        let Some(page) = self.builtin_pages.get(idx) else {
            return;
        };
        let summary_w = to_wide_z(&page.summary);
        dialog::SetDlgItemTextW(sheet_hwnd, IDC_SUMMARY, summary_w.as_ptr());

        set_ctrl_visible(sheet_hwnd, IDC_SUMMARY, true);
        set_ctrl_visible(sheet_hwnd, IDC_PAGE_LIST, true);
        if self.cert_editor.is_some() {
            let show_edit = page.editable_cert_props;
            set_ctrl_visible(sheet_hwnd, IDC_FRIENDLY_LABEL, show_edit);
            set_ctrl_visible(sheet_hwnd, IDC_FRIENDLY_NAME, show_edit);
            set_ctrl_visible(sheet_hwnd, IDC_DESC_LABEL, show_edit);
            set_ctrl_visible(sheet_hwnd, IDC_DESCRIPTION, show_edit);
        }

        let list = dialog::GetDlgItem(sheet_hwnd, IDC_PAGE_LIST);
        if !list.is_null() {
            message::SendMessageW(list, LB_RESETCONTENT, 0, 0);
            for item in &page.items {
                let w = to_wide_z(item);
                message::SendMessageW(list, LB_ADDSTRING, 0, w.as_ptr() as LPARAM);
            }
        }
    }

    unsafe fn select_page(&self, sheet_hwnd: HWND, new_idx: usize, notify_old: bool) -> bool {
        if new_idx >= self.total_pages() {
            return false;
        }
        let old_idx = self.selected.get();
        if notify_old && old_idx == new_idx {
            return true;
        }
        if notify_old && old_idx >= self.builtin_pages.len() {
            let custom_idx = old_idx - self.builtin_pages.len();
            if let Some(old_page) = self.custom_pages.get(custom_idx) {
                let old_hwnd = old_page.hwnd.get();
                if self.send_page_notify(old_hwnd, PSN_KILLACTIVE, 0) != 0 {
                    return false;
                }
                if !old_hwnd.is_null() && window::IsWindow(old_hwnd) != FALSE {
                    window::ShowWindow(old_hwnd, window::SW_HIDE);
                }
            }
        }

        self.selected.set(new_idx);
        if new_idx < self.builtin_pages.len() {
            self.populate_builtin_page(sheet_hwnd, new_idx);
        } else {
            set_ctrl_visible(sheet_hwnd, IDC_SUMMARY, false);
            set_ctrl_visible(sheet_hwnd, IDC_PAGE_LIST, false);
            if self.cert_editor.is_some() {
                set_ctrl_visible(sheet_hwnd, IDC_FRIENDLY_LABEL, false);
                set_ctrl_visible(sheet_hwnd, IDC_FRIENDLY_NAME, false);
                set_ctrl_visible(sheet_hwnd, IDC_DESC_LABEL, false);
                set_ctrl_visible(sheet_hwnd, IDC_DESCRIPTION, false);
            }
            let custom_idx = new_idx - self.builtin_pages.len();
            if let Some(page) = self.custom_pages.get(custom_idx) {
                let child = page.hwnd.get();
                if !child.is_null() && window::IsWindow(child) != FALSE {
                    window::ShowWindow(child, window::SW_SHOW);
                    let _ = self.send_page_notify(child, PSN_SETACTIVE, 0);
                }
            }
        }
        true
    }

    unsafe fn apply_all(&self, sheet_hwnd: HWND, is_ok: bool) -> bool {
        let lp = if is_ok { 1 } else { 0 };
        for page in &self.custom_pages {
            let child = page.hwnd.get();
            if !child.is_null() && window::IsWindow(child) != FALSE {
                let ret = self.send_page_notify(child, PSN_APPLY, lp);
                if ret != PSNRET_NOERROR {
                    return false;
                }
            }
        }

        if let Some(editor) = &self.cert_editor {
            let cur_friendly = read_dlg_item_text(sheet_hwnd, IDC_FRIENDLY_NAME);
            let cur_desc = read_dlg_item_text(sheet_hwnd, IDC_DESCRIPTION);
            let prev_friendly = editor.saved_friendly.borrow().clone();
            let prev_desc = editor.saved_description.borrow().clone();

            if cur_friendly != prev_friendly
                && write_cert_wide_prop(
                    editor.cert.as_ptr(),
                    CERT_FRIENDLY_NAME_PROP_ID,
                    &cur_friendly,
                )
            {
                *editor.saved_friendly.borrow_mut() = cur_friendly;
                editor.changed.set(true);
            }
            if cur_desc != prev_desc
                && write_cert_wide_prop(editor.cert.as_ptr(), CERT_DESCRIPTION_PROP_ID, &cur_desc)
            {
                *editor.saved_description.borrow_mut() = cur_desc;
                editor.changed.set(true);
            }
        }
        true
    }

    unsafe fn cancel_sheet(&self, sheet_hwnd: HWND) {
        for page in &self.custom_pages {
            let child = page.hwnd.get();
            if !child.is_null() && window::IsWindow(child) != FALSE {
                if self.send_page_notify(child, PSN_QUERYCANCEL, 0) != 0 {
                    return;
                }
            }
        }
        for page in &self.custom_pages {
            let child = page.hwnd.get();
            if !child.is_null() && window::IsWindow(child) != FALSE {
                let _ = self.send_page_notify(child, PSN_RESET, 0);
            }
        }
        self.cancelled.set(true);
        dialog::EndDialog(sheet_hwnd, 0);
    }

    unsafe fn destroy_custom_pages(&self) {
        for page in &self.custom_pages {
            let child = page.hwnd.replace(null_mut());
            if !child.is_null() && window::IsWindow(child) != FALSE {
                window::DestroyWindow(child);
            }
        }
    }

    fn current_page_hwnd(&self, sheet_hwnd: HWND) -> HWND {
        let idx = self.selected.get();
        if idx >= self.builtin_pages.len() {
            if let Some(page) = self.custom_pages.get(idx - self.builtin_pages.len()) {
                let h = page.hwnd.get();
                if !h.is_null() {
                    return h;
                }
            }
        }
        sheet_hwnd
    }
}

unsafe extern "win64" fn sheet_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let sheet = SHEETS.with(|stack| {
        stack
            .borrow()
            .iter()
            .rev()
            .find(|entry| {
                if msg == wm::INITDIALOG {
                    entry.id == lparam as usize && entry.hwnd.get().is_null()
                } else {
                    entry.hwnd.get() == hwnd
                }
            })
            .cloned()
    });
    let Some(sheet) = sheet else {
        return 0;
    };

    if msg == wm::DESTROY {
        sheet.hwnd.set(null_mut());
        sheet.destroy_custom_pages();
        return 0;
    }

    if msg == PSM_GETCURRENTPAGEHWND {
        window::SetWindowLongPtrW(hwnd, dialog::DWLP_MSGRESULT, sheet.current_page_hwnd(hwnd) as isize);
        return 1;
    }
    if msg == PSM_CHANGED {
        let apply = dialog::GetDlgItem(hwnd, ID_APPLY);
        if !apply.is_null() {
            window::EnableWindow(apply, TRUE);
        }
        window::SetWindowLongPtrW(hwnd, dialog::DWLP_MSGRESULT, 1);
        return 1;
    }
    if msg == PSM_UNCHANGED {
        let apply = dialog::GetDlgItem(hwnd, ID_APPLY);
        if !apply.is_null() {
            window::EnableWindow(apply, FALSE);
        }
        window::SetWindowLongPtrW(hwnd, dialog::DWLP_MSGRESULT, 1);
        return 1;
    }

    if msg == wm::INITDIALOG {
        sheet.hwnd.set(hwnd);
        sheet.init_hwnd_for_release.set(hwnd);
        let mut area = sheet.page_area.get();
        if dialog::MapDialogRect(hwnd, &mut area) != FALSE {
            sheet.page_area.set(area);
        }
        if let Some(editor) = &sheet.cert_editor {
            let fw = to_wide_z(&editor.initial_friendly);
            let dw = to_wide_z(&editor.initial_description);
            dialog::SetDlgItemTextW(hwnd, IDC_FRIENDLY_NAME, fw.as_ptr());
            dialog::SetDlgItemTextW(hwnd, IDC_DESCRIPTION, dw.as_ptr());
        }
        sheet.create_custom_page_dialogs(hwnd);
        if window::IsWindow(hwnd) == FALSE || sheet.accepted.get() || sheet.cancelled.get() {
            return 0;
        }
        sheet.select_page(hwnd, 0, false);

        if sheet.sheet_callback != 0
            && valid_callback(sheet.sheet_callback)
            && misc::can_invoke_guest_hooks_on_this_thread()
        {
            let _ = crate::call_guest8(
                sheet.sheet_callback,
                hwnd as u64,
                PSPCB_CREATE as u64,
                sheet.sheet_callback_data as u64,
                0,
                0,
                0,
                0,
                0,
            );
        }
        return 1;
    }

    if sheet.busy.replace(true) {
        if matches!(msg, wm::COMMAND | wm::CLOSE | PSM_SETCURSEL | PSM_PRESSBUTTON) {
            message::PostMessageW(hwnd, msg, wparam, lparam);
        }
        return 1;
    }

    let ret = match msg {
        wm::CLOSE => {
            sheet.cancel_sheet(hwnd);
            1
        }
        PSM_SETCURSEL => {
            let ok = isize::from(sheet.select_page(hwnd, wparam, true));
            window::SetWindowLongPtrW(hwnd, dialog::DWLP_MSGRESULT, ok);
            1
        }
        PSM_PRESSBUTTON => {
            match wparam {
                PSBTN_OK | PSBTN_FINISH => {
                    if sheet.apply_all(hwnd, true) {
                        sheet.accepted.set(true);
                        dialog::EndDialog(hwnd, IDOK as isize);
                    }
                }
                PSBTN_APPLYNOW => {
                    let _ = sheet.apply_all(hwnd, false);
                }
                PSBTN_CANCEL => {
                    sheet.cancel_sheet(hwnd);
                }
                _ => {}
            }
            window::SetWindowLongPtrW(hwnd, dialog::DWLP_MSGRESULT, 1);
            1
        }
        wm::COMMAND => {
            let id = (wparam & 0xFFFF) as u16;
            let code = ((wparam >> 16) & 0xFFFF) as u16;
            if code == EN_CHANGE
                && (id == IDC_FRIENDLY_NAME as u16 || id == IDC_DESCRIPTION as u16)
            {
                let apply = dialog::GetDlgItem(hwnd, ID_APPLY);
                if !apply.is_null() {
                    window::EnableWindow(apply, TRUE);
                }
                1
            } else if code != 0 {
                0
            } else if id == IDOK as u16 {
                if sheet.apply_all(hwnd, true) {
                    sheet.accepted.set(true);
                    dialog::EndDialog(hwnd, IDOK as isize);
                }
                1
            } else if id == ID_APPLY as u16 {
                let _ = sheet.apply_all(hwnd, false);
                1
            } else if id == IDCANCEL as u16 {
                sheet.cancel_sheet(hwnd);
                1
            } else if id >= IDC_TAB_BASE && ((id - IDC_TAB_BASE) as usize) < sheet.total_pages() {
                let _ = sheet.select_page(hwnd, (id - IDC_TAB_BASE) as usize, true);
                1
            } else {
                0
            }
        }
        _ => 0,
    };

    sheet.busy.set(false);
    ret
}

unsafe fn run_property_sheet(
    owner: HWND,
    caption: &str,
    builtin_pages: Vec<BuiltinPageData>,
    custom_pages: Vec<CustomPageSpec>,
    cert_editor: Option<CertPropEditor>,
    sheet_callback: usize,
    sheet_callback_data: usize,
) -> (BOOL, bool) {
    if !misc::can_invoke_guest_hooks_on_this_thread()
        || (!interactive() && !has_guest_driver(&custom_pages, sheet_callback))
    {
        set_last_error(ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION);
        return (FALSE, false);
    }

    // Hold all custom pages in PageReleaseGuard so PSPCB_RELEASE runs on every
    // exit path after the modal dialog returns.
    let mut guard = PageReleaseGuard {
        pages: custom_pages,
    };

    let mut active_custom = Vec::with_capacity(guard.pages.len());
    for page in &mut guard.pages {
        let psp_ptr = (&mut *page.raw) as *mut PropSheetPage as usize;
        if page.has_callback() && valid_callback(page.raw.pfn_callback) {
            let allow = crate::call_guest8(
                page.raw.pfn_callback,
                0,
                PSPCB_CREATE as u64,
                psp_ptr as u64,
                0,
                0,
                0,
                0,
                0,
            ) as u32;
            if allow == 0 {
                continue;
            }
        }
        active_custom.push(ActiveCustomPage {
            title: page.title.clone(),
            ansi: page.ansi,
            h_instance: page.raw.h_instance,
            dw_flags: page.raw.dw_flags,
            psz_template: page.raw.psz_template,
            pfn_dlg_proc: page.raw.pfn_dlg_proc,
            psp_ptr,
            template_name_bytes: page.template_name_bytes.clone(),
            template_name_wide: page.template_name_wide.clone(),
            hwnd: Cell::new(null_mut()),
        });
    }

    // Re-check after PSPCB_CREATE in case every custom page callback vetoed creation
    // or supplied no dialog proc in a headless session.
    let has_active_driver = sheet_callback != 0
        || active_custom.iter().any(|p| p.pfn_dlg_proc != 0)
        || misc::has_hooks(misc::WH_CALLWNDPROC)
        || misc::has_hooks(misc::WH_GETMESSAGE)
        || misc::has_hooks(misc::WH_MSGFILTER)
        || misc::has_hooks(misc::WH_SYSMSGFILTER);
    if !interactive() && !has_active_driver {
        drop(guard);
        set_last_error(ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION);
        return (FALSE, false);
    }

    let mut tab_titles: Vec<String> = builtin_pages.iter().map(|p| p.title.clone()).collect();
    for p in &active_custom {
        tab_titles.push(p.title.clone());
    }

    let (template, area) = build_sheet_template(caption, &tab_titles, cert_editor.is_some());

    static NEXT_SHEET_ID: AtomicUsize = AtomicUsize::new(1);
    let sheet = Rc::new(Sheet {
        id: NEXT_SHEET_ID.fetch_add(1, Ordering::Relaxed),
        hwnd: Cell::new(null_mut()),
        builtin_pages,
        custom_pages: active_custom,
        cert_editor,
        sheet_callback,
        sheet_callback_data,
        selected: Cell::new(0),
        page_area: Cell::new(area),
        busy: Cell::new(false),
        accepted: Cell::new(false),
        cancelled: Cell::new(false),
        error: Cell::new(0),
        init_hwnd_for_release: Cell::new(null_mut()),
    });

    SHEETS.with(|stack| stack.borrow_mut().push(sheet.clone()));
    let proc = user32::register_typed_host_wndproc(sheet_proc);
    let dlg_res = dialog::DialogBoxIndirectParamW(
        null_mut(),
        template.as_ptr().cast(),
        owner,
        proc,
        sheet.id as LPARAM,
    );
    SHEETS.with(|stack| stack.borrow_mut().retain(|entry| entry.id != sheet.id));
    sheet.destroy_custom_pages();

    if sheet.sheet_callback != 0
        && valid_callback(sheet.sheet_callback)
        && misc::can_invoke_guest_hooks_on_this_thread()
    {
        let _ = crate::call_guest8(
            sheet.sheet_callback,
            sheet.init_hwnd_for_release.get() as u64,
            PSPCB_RELEASE as u64,
            sheet.sheet_callback_data as u64,
            0,
            0,
            0,
            0,
            0,
        );
    }

    let props_changed = sheet
        .cert_editor
        .as_ref()
        .is_some_and(|editor| editor.changed.get());

    drop(guard);

    if sheet.cancelled.get() {
        set_last_error(ERROR_CANCELLED);
        return (FALSE, props_changed);
    }
    if dlg_res >= 1 && sheet.accepted.get() {
        return (TRUE, props_changed);
    }
    let err_code = sheet.error.get();
    if err_code != 0 {
        set_last_error(err_code);
    }
    (FALSE, props_changed)
}

// ---------------------------------------------------------------------------
// Internal entry-point implementations
// ---------------------------------------------------------------------------

unsafe fn view_crl_impl(p_view_crl: *const c_void, ansi: bool) -> BOOL {
    let input: CryptUiViewCrlStruct =
        match read_struct_checked(p_view_crl, size_of::<CryptUiViewCrlStruct>() as u32) {
            Ok(v) => v,
            Err(code) => {
                set_last_error(code);
                return FALSE;
            }
        };
    let owner = match valid_owner(input.hwnd_parent) {
        Ok(h) => h,
        Err(code) => {
            set_last_error(code);
            return FALSE;
        }
    };
    let title = match read_opt_title(input.sz_title, ansi) {
        Ok(t) => t,
        Err(code) => {
            set_last_error(code);
            return FALSE;
        }
    };
    let crl = match OwnedCrl::acquire(input.p_crl_context) {
        Ok(c) => c,
        Err(code) => {
            set_last_error(code);
            return FALSE;
        }
    };
    let _stores = match snapshot_stores(input.c_stores, input.rgh_stores) {
        Ok(s) => s,
        Err(code) => {
            set_last_error(code);
            return FALSE;
        }
    };
    let custom_pages =
        match snapshot_custom_pages(input.c_prop_sheet_pages, input.rg_prop_sheet_pages, ansi) {
            Ok(p) => p,
            Err(code) => {
                set_last_error(code);
                return FALSE;
            }
        };

    let hide_list = (input.dw_flags & CRYPTUI_HIDE_REVOCATIONLISTPAGE) != 0;
    let builtin_pages = extract_crl_pages(&crl, hide_list);
    let caption = title.unwrap_or_else(|| "Certificate Revocation List".to_string());

    let (ok, _) = run_property_sheet(owner, &caption, builtin_pages, custom_pages, None, 0, 0);
    ok
}

unsafe fn view_ctl_impl(p_view_ctl: *const c_void, ansi: bool) -> BOOL {
    let input: CryptUiViewCtlStruct =
        match read_struct_checked(p_view_ctl, size_of::<CryptUiViewCtlStruct>() as u32) {
            Ok(v) => v,
            Err(code) => {
                set_last_error(code);
                return FALSE;
            }
        };
    let owner = match valid_owner(input.hwnd_parent) {
        Ok(h) => h,
        Err(code) => {
            set_last_error(code);
            return FALSE;
        }
    };
    let title = match read_opt_title(input.sz_title, ansi) {
        Ok(t) => t,
        Err(code) => {
            set_last_error(code);
            return FALSE;
        }
    };
    let ctl = match OwnedCtl::acquire(input.p_ctl_context) {
        Ok(c) => c,
        Err(code) => {
            set_last_error(code);
            return FALSE;
        }
    };
    let _stores = match snapshot_stores(input.c_stores, input.rgh_stores) {
        Ok(s) => s,
        Err(code) => {
            set_last_error(code);
            return FALSE;
        }
    };
    let custom_pages =
        match snapshot_custom_pages(input.c_prop_sheet_pages, input.rg_prop_sheet_pages, ansi) {
            Ok(p) => p,
            Err(code) => {
                set_last_error(code);
                return FALSE;
            }
        };

    // Retail RVA 0x388b4..0x388cd: open transient CERT_STORE_PROV_MSG from hCryptMsg
    // and close it via CertCloseStore when the property sheet exits.
    let ctl_view = read_unaligned(ctl.as_ptr() as *const CtlContextView);
    let _msg_store = OwnedStore::open_from_msg(ctl_view.h_crypt_msg);

    let hide_list = (input.dw_flags & CRYPTUI_HIDE_TRUSTLISTPAGE) != 0;
    let (is_catalog, builtin_pages) = extract_ctl_pages(&ctl, hide_list);
    let caption = title.unwrap_or_else(|| {
        if is_catalog {
            "Security Catalog".to_string()
        } else {
            "Certificate Trust List".to_string()
        }
    });

    let (ok, _) = run_property_sheet(owner, &caption, builtin_pages, custom_pages, None, 0, 0);
    ok
}

unsafe fn view_cert_properties_impl(
    p_cert_view_info: *const c_void,
    pf_properties_changed: *mut BOOL,
    ansi: bool,
) -> BOOL {
    if !pf_properties_changed.is_null() {
        if inaccessible(pf_properties_changed as usize, size_of::<BOOL>(), true).is_some() {
            set_last_error(E_INVALIDARG as u32);
            return FALSE;
        }
        write_unaligned(pf_properties_changed, FALSE);
    }

    let input: CryptUiViewCertificatePropertiesStruct = match read_struct_checked(
        p_cert_view_info,
        size_of::<CryptUiViewCertificatePropertiesStruct>() as u32,
    ) {
        Ok(v) => v,
        Err(code) => {
            set_last_error(code);
            return FALSE;
        }
    };
    let owner = match valid_owner(input.hwnd_parent) {
        Ok(h) => h,
        Err(code) => {
            set_last_error(code);
            return FALSE;
        }
    };
    let title = match read_opt_title(input.sz_title, ansi) {
        Ok(t) => t,
        Err(code) => {
            set_last_error(code);
            return FALSE;
        }
    };
    if input.pfn_prop_sheet_callback != 0 && !valid_callback(input.pfn_prop_sheet_callback) {
        set_last_error(E_INVALIDARG as u32);
        return FALSE;
    }

    let cert = match OwnedCert::acquire(input.p_cert_context) {
        Ok(c) => c,
        Err(code) => {
            set_last_error(code);
            return FALSE;
        }
    };
    let stores = match snapshot_stores(input.c_stores, input.rgh_stores) {
        Ok(s) => s,
        Err(code) => {
            set_last_error(code);
            return FALSE;
        }
    };
    let mut custom_pages =
        match snapshot_custom_pages(input.c_prop_sheet_pages, input.rg_prop_sheet_pages, ansi) {
            Ok(p) => p,
            Err(code) => {
                set_last_error(code);
                return FALSE;
            }
        };

    // Retail RVA 0x2e761: collect OID extension pages after struct/context validation.
    let ext_pages = match collect_oid_extension_pages(cert.as_ptr()) {
        Ok(p) => p,
        Err(code) => {
            set_last_error(code);
            return FALSE;
        }
    };
    custom_pages.extend(ext_pages);

    let (friendly, description, builtin_pages) = extract_cert_pages(&cert, stores.len());
    let editor = CertPropEditor {
        cert,
        initial_friendly: friendly.clone(),
        initial_description: description.clone(),
        saved_friendly: RefCell::new(friendly),
        saved_description: RefCell::new(description),
        changed: Cell::new(false),
    };
    let caption = title.unwrap_or_else(|| "Certificate Properties".to_string());

    let (ok, props_changed) = run_property_sheet(
        owner,
        &caption,
        builtin_pages,
        custom_pages,
        Some(editor),
        input.pfn_prop_sheet_callback,
        input.pv_callback_data,
    );
    if props_changed
        && !pf_properties_changed.is_null()
        && inaccessible(pf_properties_changed as usize, size_of::<BOOL>(), true).is_none()
    {
        write_unaligned(pf_properties_changed, TRUE);
    }
    ok
}

// ---------------------------------------------------------------------------
// Exported Win64 cryptui.dll dialog APIs
// ---------------------------------------------------------------------------

/// Retail `CryptUIDlgViewCRLA` (Wine `#10`, retail `#27`, RVA `0x38440`).
pub unsafe extern "win64" fn CryptUIDlgViewCRLA(p_view_crl: *const c_void) -> BOOL {
    view_crl_impl(p_view_crl, true)
}

/// Retail `CryptUIDlgViewCRLW` (Wine `#11`, retail `#28`, RVA `0x384e0`).
pub unsafe extern "win64" fn CryptUIDlgViewCRLW(p_view_crl: *const c_void) -> BOOL {
    view_crl_impl(p_view_crl, false)
}

/// Retail `CryptUIDlgViewCTLA` (Wine `#12`, retail `#29`, RVA `0x38780`).
pub unsafe extern "win64" fn CryptUIDlgViewCTLA(p_view_ctl: *const c_void) -> BOOL {
    view_ctl_impl(p_view_ctl, true)
}

/// Retail `CryptUIDlgViewCTLW` (Wine `#13`, retail `#30`, RVA `0x38830`).
pub unsafe extern "win64" fn CryptUIDlgViewCTLW(p_view_ctl: *const c_void) -> BOOL {
    view_ctl_impl(p_view_ctl, false)
}

/// Retail `CryptUIDlgViewCertificatePropertiesA` (Wine `#15`, retail `#32`, RVA `0x2e5d0`).
pub unsafe extern "win64" fn CryptUIDlgViewCertificatePropertiesA(
    p_cert_view_info: *const c_void,
    pf_properties_changed: *mut BOOL,
) -> BOOL {
    view_cert_properties_impl(p_cert_view_info, pf_properties_changed, true)
}

/// Retail `CryptUIDlgViewCertificatePropertiesW` (Wine `#16`, retail `#33`, RVA `0x2e690`).
pub unsafe extern "win64" fn CryptUIDlgViewCertificatePropertiesW(
    p_cert_view_info: *const c_void,
    pf_properties_changed: *mut BOOL,
) -> BOOL {
    view_cert_properties_impl(p_cert_view_info, pf_properties_changed, false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::threads::GetCurrentThreadId;
    use crate::user32::misc::{CallNextHookEx, SetWindowsHookExW, UnhookWindowsHookEx, CWPSTRUCT};
    use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize};

    const CERT_STORE_PROV_MEMORY: usize = 2;
    const LB_GETCOUNT: u32 = 0x018B;
    const LB_GETTEXT: u32 = 0x0189;
    const LB_GETTEXTLEN: u32 = 0x018A;

    fn der_tlv(tag: u8, val: &[u8]) -> Vec<u8> {
        let mut out = vec![tag];
        if val.len() < 128 {
            out.push(val.len() as u8);
        } else if val.len() < 256 {
            out.push(0x81);
            out.push(val.len() as u8);
        } else {
            out.push(0x82);
            out.push((val.len() >> 8) as u8);
            out.push((val.len() & 0xFF) as u8);
        }
        out.extend_from_slice(val);
        out
    }

    fn build_test_cert_der() -> Vec<u8> {
        const TBS: &[u8] = &[
            0x30, 0x81, 0xcf, 0x02, 0x01, 0x01, 0x30, 0x02, 0x06, 0x00, 0x30, 0x15, 0x31, 0x13,
            0x30, 0x11, 0x06, 0x03, 0x55, 0x04, 0x03, 0x13, 0x0a, 0x4a, 0x75, 0x61, 0x6e, 0x20,
            0x4c, 0x61, 0x6e, 0x67, 0x00, 0x30, 0x22, 0x18, 0x0f, 0x31, 0x36, 0x30, 0x31, 0x30,
            0x31, 0x30, 0x31, 0x30, 0x30, 0x30, 0x30, 0x30, 0x30, 0x5a, 0x18, 0x0f, 0x31, 0x36,
            0x30, 0x31, 0x30, 0x31, 0x30, 0x31, 0x30, 0x30, 0x30, 0x30, 0x30, 0x30, 0x5a, 0x30,
            0x15, 0x31, 0x13, 0x30, 0x11, 0x06, 0x03, 0x55, 0x04, 0x03, 0x13, 0x0a, 0x4a, 0x75,
            0x61, 0x6e, 0x20, 0x4c, 0x61, 0x6e, 0x67, 0x00, 0x30, 0x5c, 0x30, 0x0d, 0x06, 0x09,
            0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x01, 0x05, 0x00, 0x03, 0x4b, 0x00,
            0x30, 0x48, 0x02, 0x41, 0x00, 0xe2, 0x54, 0x3a, 0xa7, 0x83, 0xb1, 0x27, 0x14, 0x3e,
            0x59, 0xbb, 0xb4, 0x53, 0xe6, 0x1f, 0xe7, 0x5d, 0xf1, 0x21, 0x68, 0xad, 0x85, 0x53,
            0xdb, 0x6b, 0x1e, 0xeb, 0x65, 0x97, 0x03, 0x86, 0x60, 0xde, 0xf3, 0x6c, 0x38, 0x75,
            0xe0, 0x4c, 0x61, 0xbb, 0xbc, 0x62, 0x17, 0xa9, 0xcd, 0x79, 0x3f, 0x21, 0x4e, 0x96,
            0xcb, 0x0e, 0xdc, 0x61, 0x94, 0x30, 0x18, 0x10, 0x6b, 0xd0, 0x1c, 0x10, 0x79, 0x02,
            0x03, 0x01, 0x00, 0x01, 0xa3, 0x16, 0x30, 0x14, 0x30, 0x12, 0x06, 0x03, 0x55, 0x1d,
            0x13, 0x01, 0x01, 0xff, 0x04, 0x08, 0x30, 0x06, 0x01, 0x01, 0xff, 0x02, 0x01, 0x01,
        ];
        const SIG_ALG: &[u8] = &[
            0x30, 0x0d, 0x06, 0x09, 0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x05, 0x05,
            0x00,
        ];
        const SIG_VAL: &[u8] = &[0x03, 0x05, 0x00, 0x01, 0x02, 0x03, 0x04];
        let body = [TBS, SIG_ALG, SIG_VAL].concat();
        der_tlv(0x30, &body)
    }

    fn build_test_crl_der() -> Vec<u8> {
        let cn = der_tlv(
            0x30,
            &[der_tlv(0x06, &[0x55, 0x04, 0x03]), der_tlv(0x13, b"Test CRL Issuer")].concat(),
        );
        let issuer = der_tlv(0x30, &der_tlv(0x31, &cn));
        let alg = der_tlv(
            0x30,
            &[
                der_tlv(0x06, &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x01, 0x0B]),
                der_tlv(0x05, &[]),
            ]
            .concat(),
        );
        let rev1 = der_tlv(
            0x30,
            &[der_tlv(0x02, &[0x11, 0x22]), der_tlv(0x17, b"260102030405Z")].concat(),
        );
        let rev2 = der_tlv(
            0x30,
            &[der_tlv(0x02, &[0x33, 0x44]), der_tlv(0x17, b"260203040506Z")].concat(),
        );
        let revoked = der_tlv(0x30, &[rev1, rev2].concat());
        let tbs = der_tlv(
            0x30,
            &[
                der_tlv(0x02, &[0x01]),
                alg.clone(),
                issuer,
                der_tlv(0x17, b"260101000000Z"),
                der_tlv(0x17, b"270101000000Z"),
                revoked,
            ]
            .concat(),
        );
        der_tlv(
            0x30,
            &[tbs, alg, der_tlv(0x03, &[0x00, 0xAA, 0xBB])].concat(),
        )
    }

    fn build_test_ctl_der(catalog: bool) -> Vec<u8> {
        // 1.3.6.1.4.1.311.12.1.1 (szOID_CATALOG_LIST) vs 1.3.6.1.5.5.7.3.3 (codeSigning)
        let usage_oid: &[u8] = if catalog {
            &[0x2B, 0x06, 0x01, 0x04, 0x01, 0x82, 0x37, 0x0C, 0x01, 0x01]
        } else {
            &[0x2B, 0x06, 0x01, 0x05, 0x05, 0x07, 0x03, 0x03]
        };
        let subject_usage = der_tlv(0x30, &der_tlv(0x06, usage_oid));
        let list_id = der_tlv(0x04, b"CTL1");
        let seq_num = der_tlv(0x02, &[0x07]);
        let this_upd = der_tlv(0x17, b"260101000000Z");
        let next_upd = der_tlv(0x17, b"270101000000Z");
        let subj_alg = der_tlv(
            0x30,
            &[der_tlv(0x06, &[0x2B, 0x0E, 0x03, 0x02, 0x1A]), der_tlv(0x05, &[])].concat(),
        );
        let entry1 = der_tlv(
            0x30,
            &[der_tlv(0x04, &[0xDE, 0xAD, 0xBE, 0xEF]), der_tlv(0x31, &[])].concat(),
        );
        let entries = der_tlv(0x30, &entry1);
        let ctl_seq = der_tlv(
            0x30,
            &[
                subject_usage,
                list_id,
                seq_num,
                this_upd,
                next_upd,
                subj_alg,
                entries,
            ]
            .concat(),
        );
        let eci = der_tlv(
            0x30,
            &[
                der_tlv(0x06, &[0x2B, 0x06, 0x01, 0x04, 0x01, 0x82, 0x37, 0x0A, 0x01]),
                der_tlv(0xA0, &ctl_seq),
            ]
            .concat(),
        );
        let signed_data = der_tlv(
            0x30,
            &[
                der_tlv(0x02, &[0x01]),
                der_tlv(0x31, &[]),
                eci,
                der_tlv(0x31, &[]),
            ]
            .concat(),
        );
        der_tlv(
            0x30,
            &[
                der_tlv(0x06, &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x07, 0x02]),
                der_tlv(0xA0, &signed_data),
            ]
            .concat(),
        )
    }

    unsafe fn read_window_text(hwnd: HWND) -> String {
        let len = window::GetWindowTextLengthW(hwnd);
        if len <= 0 {
            return String::new();
        }
        let mut buf = vec![0u16; len as usize + 1];
        let n = window::GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
        String::from_utf16_lossy(&buf[..(n as usize).min(len as usize)])
    }

    unsafe fn read_listbox_items(hdlg: HWND, id: i32) -> Vec<String> {
        let lb = dialog::GetDlgItem(hdlg, id);
        if lb.is_null() {
            return Vec::new();
        }
        let count = message::SendMessageW(lb, LB_GETCOUNT, 0, 0);
        let mut out = Vec::new();
        for i in 0..count.max(0) as usize {
            let len = message::SendMessageW(lb, LB_GETTEXTLEN, i, 0);
            if len <= 0 {
                continue;
            }
            let mut buf = vec![0u16; len as usize + 1];
            let n = message::SendMessageW(lb, LB_GETTEXT, i, buf.as_mut_ptr() as LPARAM);
            if n > 0 {
                out.push(String::from_utf16_lossy(&buf[..(n as usize).min(len as usize)]));
            }
        }
        out
    }

    // Hook driver for unit tests: observes real WM_SHOWWINDOW, inspects controls,
    // optionally edits cert properties / switches tabs, and posts OK or Cancel.
    struct HookPlan {
        action: i32, // IDOK or IDCANCEL
        switch_tab: Option<usize>,
        new_friendly: Option<String>,
        new_desc: Option<String>,
        captured_caption: String,
        captured_tab0_items: Vec<String>,
        captured_tab1_items: Vec<String>,
        captured_initial_friendly: String,
        captured_initial_desc: String,
        has_tab1_button: bool,
        fired: bool,
    }

    thread_local! {
        static HOOK_PLAN: RefCell<Option<HookPlan>> = const { RefCell::new(None) };
    }

    unsafe extern "win64" fn test_callwndproc_hook(
        code: i32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if code >= 0 && lparam != 0 {
            let cwp = read_unaligned(lparam as *const CWPSTRUCT);
            if cwp.message == wm::SHOWWINDOW && cwp.wparam != 0 {
                let hdlg = cwp.hwnd as HWND;
                let has_list = !dialog::GetDlgItem(hdlg, IDC_PAGE_LIST).is_null();
                if has_list {
                    let should_run = HOOK_PLAN.with(|p| {
                        p.borrow_mut().as_mut().is_some_and(|plan| {
                            if plan.fired {
                                false
                            } else {
                                plan.fired = true;
                                true
                            }
                        })
                    });
                    if should_run {
                        let caption = read_window_text(hdlg);
                        let tab0 = read_listbox_items(hdlg, IDC_PAGE_LIST);
                        let init_f = read_dlg_item_text(hdlg, IDC_FRIENDLY_NAME);
                        let init_d = read_dlg_item_text(hdlg, IDC_DESCRIPTION);
                        let has_tab1 =
                            !dialog::GetDlgItem(hdlg, (IDC_TAB_BASE + 1) as i32).is_null();

                        let (new_f, new_d, switch_tab, action) = HOOK_PLAN.with(|p| {
                            let borrow = p.borrow();
                            let plan = borrow.as_ref().unwrap();
                            (
                                plan.new_friendly.clone(),
                                plan.new_desc.clone(),
                                plan.switch_tab,
                                plan.action,
                            )
                        });
                        if let Some(f) = new_f {
                            let w = to_wide_z(&f);
                            dialog::SetDlgItemTextW(hdlg, IDC_FRIENDLY_NAME, w.as_ptr());
                        }
                        if let Some(d) = new_d {
                            let w = to_wide_z(&d);
                            dialog::SetDlgItemTextW(hdlg, IDC_DESCRIPTION, w.as_ptr());
                        }
                        let mut tab1 = Vec::new();
                        if let Some(tab_idx) = switch_tab {
                            message::SendMessageW(hdlg, PSM_SETCURSEL, tab_idx, 0);
                            tab1 = read_listbox_items(hdlg, IDC_PAGE_LIST);
                        }
                        HOOK_PLAN.with(|p| {
                            if let Some(plan) = p.borrow_mut().as_mut() {
                                plan.captured_caption = caption;
                                plan.captured_tab0_items = tab0;
                                plan.captured_tab1_items = tab1;
                                plan.captured_initial_friendly = init_f;
                                plan.captured_initial_desc = init_d;
                                plan.has_tab1_button = has_tab1;
                            }
                        });
                        message::PostMessageW(hdlg, wm::COMMAND, action as WPARAM, 0);
                    }
                }
            }
        }
        CallNextHookEx(0, code, wparam, lparam)
    }

    unsafe fn with_hook_plan<F: FnOnce()>(plan: HookPlan, f: F) -> HookPlan {
        HOOK_PLAN.with(|p| *p.borrow_mut() = Some(plan));
        let hook_ptr = test_callwndproc_hook as *const () as usize;
        crate::register_native_va(hook_ptr as u64, hook_ptr);
        let hhk = SetWindowsHookExW(misc::WH_CALLWNDPROC, hook_ptr, null_mut(), GetCurrentThreadId());
        assert_ne!(hhk, 0);
        f();
        assert_eq!(UnhookWindowsHookEx(hhk), TRUE);
        HOOK_PLAN.with(|p| p.borrow_mut().take().unwrap())
    }

    static CUSTOM_EVENTS: AtomicU32 = AtomicU32::new(0);
    static CUSTOM_VETO_ONCE: AtomicBool = AtomicBool::new(false);
    static CUSTOM_LPARAM_SEEN: AtomicUsize = AtomicUsize::new(0);

    unsafe extern "win64" fn custom_page_callback(
        _hwnd: HWND,
        u_msg: u32,
        ppsp: *mut PropSheetPage,
    ) -> u32 {
        if !ppsp.is_null() {
            CUSTOM_LPARAM_SEEN.store(read_unaligned(ppsp).l_param as usize, Ordering::SeqCst);
        }
        if u_msg == PSPCB_CREATE {
            CUSTOM_EVENTS.fetch_or(1, Ordering::SeqCst);
        } else if u_msg == PSPCB_RELEASE {
            CUSTOM_EVENTS.fetch_or(2, Ordering::SeqCst);
        }
        1
    }

    unsafe extern "win64" fn custom_page_dlgproc(
        hwnd: HWND,
        msg: u32,
        _wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if msg == wm::INITDIALOG {
            CUSTOM_EVENTS.fetch_or(4, Ordering::SeqCst);
            let parent = window::GetParent(hwnd);
            if !parent.is_null() {
                message::PostMessageW(parent, PSM_PRESSBUTTON, PSBTN_OK, 0);
            }
            return 1;
        }
        if msg == WM_NOTIFY && lparam != 0 {
            let notify = read_unaligned(lparam as *const PshNotify);
            if notify.hdr.code == PSN_APPLY {
                CUSTOM_EVENTS.fetch_or(8, Ordering::SeqCst);
                if CUSTOM_VETO_ONCE.swap(false, Ordering::SeqCst) {
                    window::SetWindowLongPtrW(hwnd, dialog::DWLP_MSGRESULT, 1);
                    let parent = window::GetParent(hwnd);
                    if !parent.is_null() {
                        message::PostMessageW(parent, wm::COMMAND, IDOK as WPARAM, 0);
                    }
                    return 1;
                }
                window::SetWindowLongPtrW(hwnd, dialog::DWLP_MSGRESULT, PSNRET_NOERROR);
                return 1;
            }
        }
        0
    }

    static SHEET_CB_EVENTS: AtomicU32 = AtomicU32::new(0);
    static SHEET_CB_DATA: AtomicUsize = AtomicUsize::new(0);

    unsafe extern "win64" fn test_sheet_callback(
        hwnd: HWND,
        u_msg: u32,
        pv_data: usize,
    ) -> u32 {
        SHEET_CB_DATA.store(pv_data, Ordering::SeqCst);
        if u_msg == PSPCB_CREATE {
            SHEET_CB_EVENTS.fetch_or(1, Ordering::SeqCst);
            if !hwnd.is_null() {
                let w = to_wide_z("Callback Friendly");
                dialog::SetDlgItemTextW(hwnd, IDC_FRIENDLY_NAME, w.as_ptr());
                message::PostMessageW(hwnd, wm::COMMAND, IDOK as WPARAM, 0);
            }
        } else if u_msg == PSPCB_RELEASE {
            SHEET_CB_EVENTS.fetch_or(2, Ordering::SeqCst);
        }
        1
    }

    #[test]
    fn view_crl_local_ui_tabs_custom_page_and_negative_ownership() {
        unsafe {
            let crl_der = build_test_crl_der();
            let crl =
                crypt32::CertCreateCRLContext(X509_ASN_ENCODING, crl_der.as_ptr(), crl_der.len() as u32);
            assert!(!crl.is_null());

            let cert_der = build_test_cert_der();
            let cert = crypt32::CertCreateCertificateContext(
                X509_ASN_ENCODING,
                cert_der.as_ptr(),
                cert_der.len() as u32,
            );
            assert!(!cert.is_null());

            // 1. Headless without driver fails honestly (no auto-dismiss).
            let mut info: CryptUiViewCrlStruct = std::mem::zeroed();
            info.dw_size = size_of::<CryptUiViewCrlStruct>() as u32;
            info.p_crl_context = crl;
            assert_eq!(CryptUIDlgViewCRLW(&info as *const _ as *const c_void), FALSE);
            assert_eq!(last_error(), ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION);

            // 2. Ownership validation: forged stack CRL_CONTEXT and cross-type CERT_CONTEXT rejected.
            let fake_crl: CrlContextView = std::mem::zeroed();
            info.p_crl_context = &fake_crl as *const _ as *const c_void;
            assert_eq!(CryptUIDlgViewCRLW(&info as *const _ as *const c_void), FALSE);
            assert_eq!(last_error(), err::ERROR_INVALID_HANDLE);

            info.p_crl_context = cert;
            assert_eq!(CryptUIDlgViewCRLW(&info as *const _ as *const c_void), FALSE);
            assert_eq!(last_error(), err::ERROR_INVALID_HANDLE);

            // 3. Positive modal UI with WH_CALLWNDPROC inspecting default caption + both tabs.
            info.p_crl_context = crl;
            let mut odd_buf = [0x5Au8; size_of::<CryptUiViewCrlStruct>() + 2];
            write_unaligned(odd_buf.as_mut_ptr().add(1) as *mut CryptUiViewCrlStruct, info);
            let mut res = FALSE;
            let plan = with_hook_plan(
                HookPlan {
                    action: IDOK,
                    switch_tab: Some(1),
                    new_friendly: None,
                    new_desc: None,
                    captured_caption: String::new(),
                    captured_tab0_items: Vec::new(),
                    captured_tab1_items: Vec::new(),
                    captured_initial_friendly: String::new(),
                    captured_initial_desc: String::new(),
                    has_tab1_button: false,
                    fired: false,
                },
                || {
                    res = CryptUIDlgViewCRLW(odd_buf.as_ptr().add(1) as *const c_void);
                },
            );
            assert_eq!(res, TRUE);
            assert!(plan.fired);
            assert_eq!(plan.captured_caption, "Certificate Revocation List");
            assert!(plan.has_tab1_button);
            assert!(plan
                .captured_tab0_items
                .iter()
                .any(|s| s.contains("Test CRL Issuer")));
            assert!(plan
                .captured_tab1_items
                .iter()
                .any(|s| s.contains("11 22")));

            // 4. ANSI custom title + CRYPTUI_HIDE_REVOCATIONLISTPAGE + Cancel -> FALSE + ERROR_CANCELLED.
            info.dw_flags = CRYPTUI_HIDE_REVOCATIONLISTPAGE;
            info.sz_title = c"ANSI CRL View".as_ptr() as usize;
            let plan_cancel = with_hook_plan(
                HookPlan {
                    action: IDCANCEL,
                    switch_tab: None,
                    new_friendly: None,
                    new_desc: None,
                    captured_caption: String::new(),
                    captured_tab0_items: Vec::new(),
                    captured_tab1_items: Vec::new(),
                    captured_initial_friendly: String::new(),
                    captured_initial_desc: String::new(),
                    has_tab1_button: true,
                    fired: false,
                },
                || {
                    res = CryptUIDlgViewCRLA(&info as *const _ as *const c_void);
                },
            );
            assert_eq!(res, FALSE);
            assert_eq!(last_error(), ERROR_CANCELLED);
            assert_eq!(plan_cancel.captured_caption, "ANSI CRL View");
            assert!(!plan_cancel.has_tab1_button);

            // 5. Custom PROPSHEETPAGE lifecycle (PSPCB_CREATE, WM_INITDIALOG, PSN_APPLY veto + retry, PSPCB_RELEASE).
            CUSTOM_EVENTS.store(0, Ordering::SeqCst);
            CUSTOM_VETO_ONCE.store(true, Ordering::SeqCst);
            CUSTOM_LPARAM_SEEN.store(0, Ordering::SeqCst);
            let cb_va = custom_page_callback as *const () as usize;
            crate::register_native_va(cb_va as u64, cb_va);
            let dlg_va = user32::register_typed_host_wndproc(custom_page_dlgproc);
            let mut psp = PropSheetPage::zeroed();
            let title_w = to_wide_z("Extra CRL");
            psp.dw_size = size_of::<PropSheetPage>() as u32;
            psp.dw_flags = PSP_USECALLBACK | PSP_USETITLE;
            psp.psz_title = title_w.as_ptr() as usize;
            psp.pfn_dlg_proc = dlg_va;
            psp.pfn_callback = cb_va;
            psp.l_param = 0x55AA_1234;

            info.dw_flags = 0;
            info.sz_title = 0;
            info.c_prop_sheet_pages = 1;
            info.rg_prop_sheet_pages = &psp as *const _ as *const c_void;
            assert_eq!(CryptUIDlgViewCRLW(&info as *const _ as *const c_void), TRUE);
            assert_eq!(CUSTOM_EVENTS.load(Ordering::SeqCst), 1 | 2 | 4 | 8);
            assert_eq!(CUSTOM_LPARAM_SEEN.load(Ordering::SeqCst), 0x55AA_1234);

            // 6. Negative size/null checks.
            assert_eq!(CryptUIDlgViewCRLW(null()), FALSE);
            assert_eq!(last_error(), E_INVALIDARG as u32);
            let short_sz = 4u32;
            assert_eq!(
                CryptUIDlgViewCRLA(&short_sz as *const u32 as *const c_void),
                FALSE
            );
            assert_eq!(last_error(), E_INVALIDARG as u32);

            assert_eq!(crypt32::CertFreeCRLContext(crl), TRUE);
            assert_eq!(crypt32::CertFreeCertificateContext(cert), TRUE);
        }
    }

    #[test]
    fn view_ctl_standard_and_security_catalog_and_ownership() {
        unsafe {
            let ctl_der = build_test_ctl_der(false);
            let ctl = crypt32::CertCreateCTLContext(
                X509_ASN_ENCODING | PKCS_7_ASN_ENCODING,
                ctl_der.as_ptr(),
                ctl_der.len() as u32,
            );
            assert!(!ctl.is_null());

            let cat_der = build_test_ctl_der(true);
            let cat = crypt32::CertCreateCTLContext(
                X509_ASN_ENCODING | PKCS_7_ASN_ENCODING,
                cat_der.as_ptr(),
                cat_der.len() as u32,
            );
            assert!(!cat.is_null());

            let crl_der = build_test_crl_der();
            let crl =
                crypt32::CertCreateCRLContext(X509_ASN_ENCODING, crl_der.as_ptr(), crl_der.len() as u32);
            assert!(!crl.is_null());

            // Ownership check: CRL passed as CTL fails with ERROR_INVALID_HANDLE.
            let mut info: CryptUiViewCtlStruct = std::mem::zeroed();
            info.dw_size = size_of::<CryptUiViewCtlStruct>() as u32;
            info.p_ctl_context = crl;
            assert_eq!(CryptUIDlgViewCTLW(&info as *const _ as *const c_void), FALSE);
            assert_eq!(last_error(), err::ERROR_INVALID_HANDLE);

            // Standard CTL default caption + Trust List entries.
            info.p_ctl_context = ctl;
            let mut res = FALSE;
            let plan_ctl = with_hook_plan(
                HookPlan {
                    action: IDOK,
                    switch_tab: Some(1),
                    new_friendly: None,
                    new_desc: None,
                    captured_caption: String::new(),
                    captured_tab0_items: Vec::new(),
                    captured_tab1_items: Vec::new(),
                    captured_initial_friendly: String::new(),
                    captured_initial_desc: String::new(),
                    has_tab1_button: false,
                    fired: false,
                },
                || {
                    res = CryptUIDlgViewCTLW(&info as *const _ as *const c_void);
                },
            );
            assert_eq!(res, TRUE);
            assert_eq!(plan_ctl.captured_caption, "Certificate Trust List");
            assert!(plan_ctl.has_tab1_button);
            assert!(plan_ctl
                .captured_tab1_items
                .iter()
                .any(|s| s.contains("de ad be ef")));

            // Security Catalog CTL default caption ("Security Catalog") keeps page 1 even with bit 0.
            info.p_ctl_context = cat;
            info.dw_flags = CRYPTUI_HIDE_TRUSTLISTPAGE;
            let plan_cat = with_hook_plan(
                HookPlan {
                    action: IDOK,
                    switch_tab: None,
                    new_friendly: None,
                    new_desc: None,
                    captured_caption: String::new(),
                    captured_tab0_items: Vec::new(),
                    captured_tab1_items: Vec::new(),
                    captured_initial_friendly: String::new(),
                    captured_initial_desc: String::new(),
                    has_tab1_button: false,
                    fired: false,
                },
                || {
                    res = CryptUIDlgViewCTLA(&info as *const _ as *const c_void);
                },
            );
            assert_eq!(res, TRUE);
            assert_eq!(plan_cat.captured_caption, "Security Catalog");
            assert!(plan_cat.has_tab1_button);

            assert_eq!(crypt32::CertFreeCTLContext(ctl), TRUE);
            assert_eq!(crypt32::CertFreeCTLContext(cat), TRUE);
            assert_eq!(crypt32::CertFreeCRLContext(crl), TRUE);
        }
    }

    #[test]
    fn view_cert_properties_edit_persistence_callback_and_ownership() {
        unsafe {
            let cert_der = build_test_cert_der();
            let cert = crypt32::CertCreateCertificateContext(
                X509_ASN_ENCODING,
                cert_der.as_ptr(),
                cert_der.len() as u32,
            );
            assert!(!cert.is_null());
            let store =
                crypt32::CertOpenStore(CERT_STORE_PROV_MEMORY as *const u8, 0, 0, 0, null());
            assert!(!store.is_null());

            // 1. Ownership check: forged stack CERT_CONTEXT rejected with ERROR_INVALID_HANDLE.
            let fake_cert: CertContext = std::mem::zeroed();
            let mut info: CryptUiViewCertificatePropertiesStruct = std::mem::zeroed();
            info.dw_size = size_of::<CryptUiViewCertificatePropertiesStruct>() as u32;
            info.p_cert_context = &fake_cert as *const _ as *const c_void;
            let mut changed = TRUE;
            assert_eq!(
                CryptUIDlgViewCertificatePropertiesW(
                    &info as *const _ as *const c_void,
                    &mut changed,
                ),
                FALSE
            );
            assert_eq!(last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(changed, FALSE);

            // 2. Edit Friendly Name & Description via local modal UI -> persisted & *pfPropertiesChanged = TRUE.
            assert!(write_cert_wide_prop(cert, CERT_FRIENDLY_NAME_PROP_ID, "Initial Name"));
            let stores = [store];
            info.p_cert_context = cert;
            info.c_stores = 1;
            info.rgh_stores = stores.as_ptr();
            let mut raw_changed = [0xCCu8; 8];
            let odd_changed = raw_changed.as_mut_ptr().add(1) as *mut BOOL;
            let mut res = FALSE;
            let plan = with_hook_plan(
                HookPlan {
                    action: IDOK,
                    switch_tab: Some(1),
                    new_friendly: Some("Updated Friendly".to_string()),
                    new_desc: Some("Updated Description".to_string()),
                    captured_caption: String::new(),
                    captured_tab0_items: Vec::new(),
                    captured_tab1_items: Vec::new(),
                    captured_initial_friendly: String::new(),
                    captured_initial_desc: String::new(),
                    has_tab1_button: false,
                    fired: false,
                },
                || {
                    res = CryptUIDlgViewCertificatePropertiesW(
                        &info as *const _ as *const c_void,
                        odd_changed,
                    );
                },
            );
            assert_eq!(res, TRUE);
            assert_eq!(read_unaligned(odd_changed), TRUE);
            assert_eq!(plan.captured_caption, "Certificate Properties");
            assert_eq!(plan.captured_initial_friendly, "Initial Name");
            assert_eq!(read_cert_wide_prop(cert, CERT_FRIENDLY_NAME_PROP_ID), "Updated Friendly");
            assert_eq!(read_cert_wide_prop(cert, CERT_DESCRIPTION_PROP_ID), "Updated Description");

            // 3. Cancel discards edits, leaves *pfPropertiesChanged = FALSE, sets ERROR_CANCELLED.
            info.sz_title = c"ANSI Cert Props".as_ptr() as usize;
            let mut changed_cancel = TRUE;
            let plan_cancel = with_hook_plan(
                HookPlan {
                    action: IDCANCEL,
                    switch_tab: None,
                    new_friendly: Some("Should Discard".to_string()),
                    new_desc: None,
                    captured_caption: String::new(),
                    captured_tab0_items: Vec::new(),
                    captured_tab1_items: Vec::new(),
                    captured_initial_friendly: String::new(),
                    captured_initial_desc: String::new(),
                    has_tab1_button: false,
                    fired: false,
                },
                || {
                    res = CryptUIDlgViewCertificatePropertiesA(
                        &info as *const _ as *const c_void,
                        &mut changed_cancel,
                    );
                },
            );
            assert_eq!(res, FALSE);
            assert_eq!(last_error(), ERROR_CANCELLED);
            assert_eq!(changed_cancel, FALSE);
            assert_eq!(plan_cancel.captured_caption, "ANSI Cert Props");
            assert_eq!(read_cert_wide_prop(cert, CERT_FRIENDLY_NAME_PROP_ID), "Updated Friendly");

            // 4. pfnPropSheetCallback drives modal dialog directly without any hook.
            SHEET_CB_EVENTS.store(0, Ordering::SeqCst);
            SHEET_CB_DATA.store(0, Ordering::SeqCst);
            let cb_va = test_sheet_callback as *const () as usize;
            crate::register_native_va(cb_va as u64, cb_va);
            info.sz_title = 0;
            info.pfn_prop_sheet_callback = cb_va;
            info.pv_callback_data = 0xCAFE_1320;
            let mut changed_cb = FALSE;
            assert_eq!(
                CryptUIDlgViewCertificatePropertiesW(
                    &info as *const _ as *const c_void,
                    &mut changed_cb,
                ),
                TRUE
            );
            assert_eq!(changed_cb, TRUE);
            assert_eq!(SHEET_CB_EVENTS.load(Ordering::SeqCst), 1 | 2);
            assert_eq!(SHEET_CB_DATA.load(Ordering::SeqCst), 0xCAFE_1320);
            assert_eq!(read_cert_wide_prop(cert, CERT_FRIENDLY_NAME_PROP_ID), "Callback Friendly");

            // 5. Foreign store handle in rghStores rejected with ERROR_INVALID_HANDLE.
            let bad_stores = [0x1234_5678usize as *mut c_void];
            info.pfn_prop_sheet_callback = 0;
            info.c_stores = 1;
            info.rgh_stores = bad_stores.as_ptr();
            assert_eq!(
                CryptUIDlgViewCertificatePropertiesW(&info as *const _ as *const c_void, null_mut()),
                FALSE
            );
            assert_eq!(last_error(), err::ERROR_INVALID_HANDLE);

            assert_eq!(crypt32::CertCloseStore(store, 0), TRUE);
            assert_eq!(crypt32::CertFreeCertificateContext(cert), TRUE);
        }
    }
}
