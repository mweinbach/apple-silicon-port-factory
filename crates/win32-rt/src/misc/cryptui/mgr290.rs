//! Verified retail Windows x64 `cryptui.dll!CryptUIStartCertMgr` and
//! `cryptui.dll!ACUIProviderInvokeUI` guest-local modal implementations
//! replacing the Wine 12 stub rows in `db/wine12_exports.tsv`:
//!
//! - `ACUIProviderInvokeUI` (Wine 12 `dlls/cryptui/cryptui.spec` line 1:
//!   `1 stub ACUIProviderInvokeUI`, ordinal `#1`; retail Windows x64 `cryptui.dll`
//!   ordinal `#13`, RVA `0x3fa80`).
//! - `CryptUIStartCertMgr` (Wine 12 `dlls/cryptui/cryptui.spec` line 29:
//!   `29 stub CryptUIStartCertMgr`, ordinal `#29`; retail Windows x64 `cryptui.dll`
//!   ordinal `#46`, RVA `0x254c0`).
//!
//! # Verified static ABI evidence
//! Read-only static inspection via `xcrun llvm-objdump -p -d --x86-asm-syntax=intel`
//! against official Microsoft Windows 11 24H2 x64 `cryptui.dll` `10.0.26100.712`
//! (SHA-256 `2504d12ef2a64881c4a4453cb64f6f6ea70fd74b0f41014fa7e6a53a599e4628`):
//!
//! ## `CryptUIStartCertMgr` (retail `#46`, RVA `0x254c0`)
//! - Constructs a zero-initialized 40-byte (`0x28`) `CRYPTUI_CERT_MGR_STRUCT`
//!   (`dwSize = 0x28`, `hwndParent = NULL`, `dwFlags = 0`, `pwszTitle = NULL`,
//!   `pszInitUsageOID = NULL`), runs the modal Certificate Manager dialog
//!   (`CryptUIDlgCertMgr`, retail `#17`, RVA `0x252c0`, dialog `0xe5`, proc
//!   `0x227e0`, store loader `0x259ac`), and unconditionally returns `0`
//!   (`xor eax, eax` at `0x1800254ea`).
//! - Opens the 6 local Current User certificate stores (`0x180025ae2..0x180025bd0`):
//!   `"My"` (Personal), `"AddressBook"` (Other People), `"CA"` (Intermediate CAs),
//!   `"Root"` (Trusted Roots), `"TrustedPublisher"` (Trusted Publishers), and
//!   `"Disallowed"` (Untrusted Certificates).
//! - Uses retail control IDs: certificate list `0x0457`, purpose filter `0x0458`,
//!   store selector `0x0459`, View `0x045c`, Remove `0x045d`, detail text `0x0461`,
//!   and Close `IDCANCEL` (`2`) / `IDOK` (`1`).
//!
//! ## `ACUIProviderInvokeUI` (retail `#13`, RVA `0x3fa80`)
//! - Signature: `HRESULT WINAPI ACUIProviderInvokeUI(PACUI_INVOKE_INFO pInvokeInfo)`
//! - Validates `pInvokeInfo != NULL` and `cbSize >= 0x40` (64 bytes, `0x18003fab9`),
//!   else returns `E_INVALIDARG` (`0x80070057`):
//!   - `+0x00`: `cbSize` (`>= 0x40`)
//!   - `+0x08`: `hDisplay` (`HWND`, optional; NULL falls back to ownerless/desktop)
//!   - `+0x10`: `pProvData` (optional `PCRYPT_PROVIDER_DATA`, signer 0 / cert 0 via
//!     `WTHelperGetProvSignerFromChain` & `WTHelperGetProvCertFromChain`, `0x180042140`)
//!   - `+0x18`: `pOpusInfo` (optional `PSPC_SP_OPUS_INFO`: `+0x00 pwszProgramName`,
//!     `+0x08 pMoreInfo` `PSPC_LINK` with `dwLinkChoice` `1` URL / `3` FILE)
//!   - `+0x20`: `pwcsAltDisplayName` (optional display name / file path; filename
//!     extracted via `PathFindFileNameW` at `0x1800405f0`)
//!   - `+0x28`: `hrInvokeReason` (`0` = `S_OK` -> `CVerifiedTrustUI` dialog `0x2918`,
//!     nonzero -> `CUnverifiedTrustUI` dialog `0x2919`, `0x1800400cb`)
//!   - `+0x30`: `pPersonalTrustDB` (optional `IUnknown*`; queried for
//!     `{4001B231-8D76-11CF-AECE-00AA006C3706}` on `IDYES` when radio `0x2908`
//!     is selected, invoking vtable slot 4 `+0x20` with signer `PCCERT_CONTEXT`
//!     then `Release` at `0x18003fdc0`)
//!   - `+0x38`: `pDisallowedTrustDB` (optional `IUnknown*`; queried for
//!     `{4001B232-8D76-11CF-AECE-00AA006C3706}` on `IDNO` when radio `0x2909`
//!     is selected, invoking vtable slot 4 `+0x20` with signer `PCCERT_CONTEXT`
//!     then `Release` at `0x18003fd34`)
//! - Verified UI (`hrInvokeReason == 0`, `0x1800423d0..0x180042c99`):
//!   - Radio group `0x2908` (Always trust), `0x2909` (Never trust), `0x290A` (Trust
//!     once, initially selected via `CheckRadioButton`); `0x2908` disables `IDNO` (`7`),
//!     `0x2909` disables `IDYES` (`6`), `0x290A` enables both.
//!   - `IDYES` returns `S_OK` (`0`); `IDNO`/`IDCANCEL`/`WM_CLOSE` returns
//!     `TRUST_E_SUBJECT_NOT_TRUSTED` (`0x800B0004`).
//! - Unverified UI (`hrInvokeReason != 0`, `0x180042de0..0x1800430e0`):
//!   - `IDYES` is visible and enabled only when `hrInvokeReason` is one of the 8
//!     overridable trust codes (`0x800B0100`, `0x800B0003`, `0x800B0001`,
//!     `0x800B010C`, `0x800B0101`, `0x800B0109`, `0x800B010D`, `0x800B010A`) and
//!     `(pProvData->dwUIStateFlags & 3) != 1` (when `cbStruct >= 0xE0`).
//!   - Otherwise `IDYES` is hidden/disabled and rejected; `IDNO`/`IDCANCEL`/`WM_CLOSE`
//!     returns `TRUST_E_SUBJECT_NOT_TRUSTED` (`0x800B0004`).
//!
//! # Scope and invariants
//! - Strictly local guest certificate stores and genuine Win32 modal dialogs
//!   (`DialogBoxIndirectParamW`): zero credential operations, zero host keychain
//!   or policy mutations, zero network calls.
//! - Zero headless auto-acceptance: without an interactive window station or an
//!   active guest Win32 hook driver, refuses honestly with
//!   `ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION` (`1459` / `0x800705B3`).
//! - All guest memory is read via checked unaligned reads; COM interface vtables
//!   and callbacks are validated immediately before dispatch with zero borrows held.
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::{null_mut, read_unaligned};
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::kernel32::memory::{inaccessible, read_terminated_bytes};
use crate::misc::combase::interface::method;
use crate::misc::crypt32;
use crate::misc::wintrust::CertContext;
use crate::strings::to_wide_z;
use crate::teb::{last_error, set_last_error, thread_id};
use crate::types::{err, BOOL, E_INVALIDARG, FALSE, HRESULT, HWND, LPCWSTR, S_OK, TRUE};
use crate::user32::{
    self, controls, dialog, input, misc, window, wm, ws, LPARAM, LRESULT, WPARAM,
};

const X509_ASN_ENCODING: u32 = 0x0000_0001;
const PKCS_7_ASN_ENCODING: u32 = 0x0001_0000;
const CERT_STORE_PROV_SYSTEM_W: usize = 10;
const CERT_SYSTEM_STORE_CURRENT_USER: u32 = 0x0001_0000;
const CERT_FRIENDLY_NAME_PROP_ID: u32 = 11;
const CERT_NAME_SIMPLE_DISPLAY_TYPE: u32 = 4;
const CERT_NAME_ISSUER_FLAG: u32 = 0x0000_0001;
const CRYPT_E_NOT_FOUND: u32 = 0x8009_2004;

const ERROR_WINDOW_OF_OTHER_THREAD: u32 = 1408;
const ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION: u32 = 1459;

const TRUST_E_PROVIDER_UNKNOWN: u32 = 0x800B_0001;
const TRUST_E_SUBJECT_FORM_UNKNOWN: u32 = 0x800B_0003;
const TRUST_E_SUBJECT_NOT_TRUSTED: HRESULT = 0x800B_0004u32 as i32;
const TRUST_E_NOSIGNATURE: u32 = 0x800B_0100;
const CERT_E_EXPIRED: u32 = 0x800B_0101;
const CERT_E_UNTRUSTEDROOT: u32 = 0x800B_0109;
const CERT_E_CHAINING: u32 = 0x800B_010A;
const CERT_E_REVOKED: u32 = 0x800B_010C;
const CERT_E_UNTRUSTEDTESTROOT: u32 = 0x800B_010D;
const TRUST_E_BAD_DIGEST: u32 = 0x8009_6010;
const TRUST_E_CERT_SIGNATURE: u32 = 0x8009_6004;
const CERT_E_WRONG_USAGE: u32 = 0x800B_0110;

const MAX_STRING_UNITS: usize = 4096;
const MAX_DIALOG_STR_CCH: usize = 4095;
const MAX_CERTS_DISPLAY: usize = 1024;
const MAX_CHAIN_CERTS: u32 = 64;

const DS_MODALFRAME: u32 = 0x0000_0080;
const DS_CENTER: u32 = 0x0000_0800;
const SS_NOPREFIX: u32 = 0x0000_0080;
const LBS_NOTIFY: u32 = 0x0000_0001;
const LBS_USETABSTOPS: u32 = 0x0000_0080;
const CBS_DROPDOWNLIST: u32 = 0x0000_0003;

const CLASS_BUTTON: u16 = 0x0080;
const CLASS_STATIC: u16 = 0x0082;
const CLASS_LISTBOX: u16 = 0x0083;
const CLASS_COMBOBOX: u16 = 0x0085;

const LB_ADDSTRING: u32 = 0x0180;
const LB_RESETCONTENT: u32 = 0x0184;
const LB_SETCURSEL: u32 = 0x0186;
const LB_GETCURSEL: u32 = 0x0188;
const LB_SETITEMDATA: u32 = 0x019A;
const LBN_SELCHANGE: u16 = 1;
const LBN_DBLCLK: u16 = 2;

const CB_ADDSTRING: u32 = 0x0143;
const CB_GETCURSEL: u32 = 0x0147;
const CB_SETCURSEL: u32 = 0x014E;
const CBN_SELCHANGE: u16 = 1;

const SW_HIDE: i32 = 0;
const SW_SHOW: i32 = 5;

const IDOK: i32 = 1;
const IDCANCEL: i32 = 2;
const IDYES: i32 = 6;
const IDNO: i32 = 7;

// Retail cryptui.dll dialog 0xe5 (CertMgr) control IDs.
const IDC_CERTMGR_LIST: i32 = 0x0457;
const IDC_CERTMGR_PURPOSE: i32 = 0x0458;
const IDC_CERTMGR_STORE_TAB: i32 = 0x0459;
const IDC_CERTMGR_VIEW: i32 = 0x045C;
const IDC_CERTMGR_REMOVE: i32 = 0x045D;
const IDC_CERTMGR_DETAIL: i32 = 0x0461;

// Retail cryptui.dll dialog 0x2918 / 0x2919 (ACUI) control IDs.
const IDC_ACUI_MORE_INFO: i32 = 0x2907;
const IDC_ACUI_ALWAYS_TRUST: i32 = 0x2908;
const IDC_ACUI_NEVER_TRUST: i32 = 0x2909;
const IDC_ACUI_ASK_ONCE: i32 = 0x290A;
const IDC_ACUI_MORE_OPTIONS: i32 = 0x290B;
const IDC_ACUI_TITLE: i32 = 0x290C;
const IDC_ACUI_PROGRAM: i32 = 0x290D;
const IDC_ACUI_PUBLISHER: i32 = 0x290F;
const IDC_ACUI_REASON: i32 = 0x2912;

// Retail COM IIDs queried by CInvokeInfoHelper (0x18004c040 and 0x18004c050).
// {4001B231-8D76-11CF-AECE-00AA006C3706}
const IID_IPERSONAL_TRUST_DB: [u8; 16] = [
    0x31, 0xB2, 0x01, 0x40, 0x76, 0x8D, 0xCF, 0x11, 0xAE, 0xCE, 0x00, 0xAA, 0x00, 0x6C, 0x37, 0x06,
];
// {4001B232-8D76-11CF-AECE-00AA006C3706}
const IID_IDISALLOWED_TRUST_DB: [u8; 16] = [
    0x32, 0xB2, 0x01, 0x40, 0x76, 0x8D, 0xCF, 0x11, 0xAE, 0xCE, 0x00, 0xAA, 0x00, 0x6C, 0x37, 0x06,
];

const CERTMGR_TABS: [(&str, &str); 6] = [
    ("Personal", "My"),
    ("Other People", "AddressBook"),
    ("Intermediate Certification Authorities", "CA"),
    ("Trusted Root Certification Authorities", "Root"),
    ("Trusted Publishers", "TrustedPublisher"),
    ("Untrusted Certificates", "Disallowed"),
];

const CERTMGR_PURPOSES: [(&str, Option<&str>); 5] = [
    ("<All>", None),
    ("Client Authentication", Some("1.3.6.1.5.5.7.3.2")),
    ("Code Signing", Some("1.3.6.1.5.5.7.3.3")),
    ("Server Authentication", Some("1.3.6.1.5.5.7.3.1")),
    ("Secure Email", Some("1.3.6.1.5.5.7.3.4")),
];

// ---------------------------------------------------------------------------
// Verified Win64 ABI structures
// ---------------------------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy)]
struct AcuiInvokeInfo {
    _cb_size: u32,
    _pad0: u32,
    h_display: HWND,
    p_prov_data: *const c_void,
    p_opus_info: *const c_void,
    pwcs_alt_display_name: LPCWSTR,
    hr_invoke_reason: HRESULT,
    _pad1: u32,
    p_personal_trust_db: *mut c_void,
    p_disallowed_db: *mut c_void,
}
const _: () = assert!(size_of::<AcuiInvokeInfo>() == 0x40);

#[repr(C)]
#[derive(Clone, Copy)]
struct SpcLinkView {
    dw_link_choice: u32,
    _pad0: u32,
    ptr: LPCWSTR,
}
const _: () = assert!(size_of::<SpcLinkView>() == 0x10);

#[repr(C)]
#[derive(Clone, Copy)]
struct SpcSpOpusInfoView {
    pwsz_program_name: LPCWSTR,
    p_more_info: *const SpcLinkView,
    _p_publisher_info: *const SpcLinkView,
}
const _: () = assert!(size_of::<SpcSpOpusInfoView>() == 0x18);

#[repr(C)]
#[derive(Clone, Copy)]
struct CryptProviderCertView {
    _cb_struct: u32,
    _pad0: u32,
    p_cert: *const CertContext,
    _f_commercial: i32,
    _f_trusted_root: i32,
    _f_self_signed: i32,
    f_test_cert: i32,
}
const _: () = assert!(size_of::<CryptProviderCertView>() == 0x20);

#[repr(C)]
#[derive(Clone, Copy)]
struct CryptProviderSgnrView {
    _cb_struct: u32,
    _sft_verify_as_of: [u32; 2],
    cs_cert_chain: u32,
    pas_cert_chain: *const c_void,
    _dw_signer_type: u32,
    _pad0: u32,
    _ps_signer: *mut c_void,
    _dw_error: u32,
    _cs_counter_signers: u32,
    _pas_counter_signers: *mut c_void,
    _p_chain_context: *const c_void,
}
const _: () = assert!(size_of::<CryptProviderSgnrView>() == 0x40);

#[repr(C)]
#[derive(Clone, Copy)]
struct CryptProviderDataHead {
    _cb_struct: u32,
    _pad0: u32,
    _p_wintrust_data: *mut c_void,
    _f_opened_file: i32,
    _pad1: u32,
    _h_wnd_parent: HWND,
    _pg_action_id: *const u8,
    _h_prov: usize,
    _dw_error: u32,
    _dw_reg_security_settings: u32,
    _dw_reg_policy_settings: u32,
    _pad2: u32,
    _ps_pfns: *mut c_void,
    _cdw_trust_step_errors: u32,
    _pad3: u32,
    _padw_trust_step_errors: *mut u32,
    _ch_stores: u32,
    _pad4: u32,
    _pah_stores: *mut c_void,
    _dw_encoding: u32,
    _pad5: u32,
    _h_msg: *mut c_void,
    cs_signers: u32,
    _pad6: u32,
    pas_signers: *const c_void,
}
const _: () = assert!(size_of::<CryptProviderDataHead>() == 0x88);

const CRYPT_PROVIDER_DATA_FULL_SIZE: usize = 0xE0;
const CRYPT_PROVIDER_DATA_UI_STATE_OFFSET: usize = 0xDC;
const CRYPT_PROVIDER_CERT_STRIDE: usize = 0x58;

#[repr(C)]
#[derive(Clone, Copy)]
struct CertEnhkeyUsageHead {
    c_usage_identifier: u32,
    _pad0: u32,
    rgpsz_usage_identifier: *const *const u8,
}
const _: () = assert!(size_of::<CertEnhkeyUsageHead>() == 0x10);

// ---------------------------------------------------------------------------
// Shared helpers: interactive check, checked guest reads, RAII cert/store guards
// ---------------------------------------------------------------------------

#[inline]
fn hresult_from_win32(code: u32) -> HRESULT {
    if (code as i32) <= 0 {
        code as i32
    } else {
        (0x8007_0000u32 | (code & 0xFFFF)) as i32
    }
}

fn interactive() -> bool {
    cfg!(target_os = "macos")
        && crate::macos::active()
        && !crate::macos::is_main_thread()
        && !crate::macos::single_surface_mode()
}

unsafe fn normalize_owner(hwnd: HWND) -> Result<HWND, u32> {
    if hwnd.is_null() || hwnd == window::GetDesktopWindow() {
        return Ok(null_mut());
    }
    let Some(w) = window::get(hwnd as usize) else {
        return Err(err::ERROR_INVALID_WINDOW_HANDLE);
    };
    if w.tid != thread_id() {
        return Err(ERROR_WINDOW_OF_OTHER_THREAD);
    }
    Ok(hwnd)
}

unsafe fn read_optional_wide(ptr: LPCWSTR) -> Result<Option<String>, HRESULT> {
    if ptr.is_null() {
        return Ok(None);
    }
    let bytes = read_terminated_bytes::<2>(ptr as usize, MAX_STRING_UNITS)
        .map_err(|_| E_INVALIDARG)?;
    let units: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    Ok(Some(String::from_utf16_lossy(&units)))
}

fn path_file_name(path: &str) -> &str {
    let trimmed = path.trim();
    match trimmed.rfind(['\\', '/']) {
        Some(idx) if idx + 1 < trimmed.len() => &trimmed[idx + 1..],
        _ => trimmed,
    }
}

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

struct OwnedStore(*mut c_void);

impl OwnedStore {
    unsafe fn open_current_user(name: &str) -> Option<Self> {
        let w = to_wide_z(name);
        let h = crypt32::CertOpenStore(
            CERT_STORE_PROV_SYSTEM_W as *const u8,
            X509_ASN_ENCODING | PKCS_7_ASN_ENCODING,
            0,
            CERT_SYSTEM_STORE_CURRENT_USER,
            w.as_ptr() as *const c_void,
        );
        if h.is_null() {
            None
        } else {
            Some(Self(h))
        }
    }

    fn as_ptr(&self) -> *mut c_void {
        self.0
    }
}

impl Drop for OwnedStore {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                crypt32::CertCloseStore(self.0, 0);
            }
        }
    }
}

struct OwnedCert(*mut c_void);

impl OwnedCert {
    unsafe fn duplicate(ptr: *const c_void) -> Option<Self> {
        if !is_owned_cert_context(ptr) {
            return None;
        }
        let dup = crypt32::CertDuplicateCertificateContext(ptr.cast_mut());
        if dup.is_null() || !is_owned_cert_context(dup) {
            return None;
        }
        Some(Self(dup))
    }

    unsafe fn from_raw_encoded(der: &[u8]) -> Option<Self> {
        if der.is_empty() {
            return None;
        }
        let ctx = crypt32::CertCreateCertificateContext(
            X509_ASN_ENCODING | PKCS_7_ASN_ENCODING,
            der.as_ptr(),
            der.len() as u32,
        );
        if ctx.is_null() {
            None
        } else {
            Some(Self(ctx))
        }
    }

    fn as_ptr(&self) -> *mut c_void {
        self.0
    }
}

impl Drop for OwnedCert {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                crypt32::CertFreeCertificateContext(self.0);
            }
        }
    }
}

unsafe fn cert_simple_name(cert: *mut c_void, issuer: bool) -> String {
    let flags = if issuer { CERT_NAME_ISSUER_FLAG } else { 0 };
    let need = crypt32::CertGetNameStringW(
        cert,
        CERT_NAME_SIMPLE_DISPLAY_TYPE,
        flags,
        null_mut(),
        null_mut(),
        0,
    );
    if need <= 1 {
        return String::new();
    }
    let cap = (need as usize).min(MAX_STRING_UNITS);
    let mut buf = vec![0u16; cap];
    let got = crypt32::CertGetNameStringW(
        cert,
        CERT_NAME_SIMPLE_DISPLAY_TYPE,
        flags,
        null_mut(),
        buf.as_mut_ptr(),
        cap as u32,
    );
    if got <= 1 {
        return String::new();
    }
    let len = (got as usize - 1).min(buf.len());
    String::from_utf16_lossy(&buf[..len])
}

unsafe fn cert_friendly_name(cert: *mut c_void) -> Option<String> {
    let mut cb = 0u32;
    if crypt32::CertGetCertificateContextProperty(
        cert,
        CERT_FRIENDLY_NAME_PROP_ID,
        null_mut(),
        &mut cb,
    ) == FALSE
        || cb < 2
        || cb as usize > MAX_STRING_UNITS * 2
    {
        return None;
    }
    let mut raw = vec![0u8; cb as usize];
    if crypt32::CertGetCertificateContextProperty(
        cert,
        CERT_FRIENDLY_NAME_PROP_ID,
        raw.as_mut_ptr() as *mut c_void,
        &mut cb,
    ) == FALSE
    {
        return None;
    }
    let units: Vec<u16> = raw
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .take_while(|&u| u != 0)
        .collect();
    if units.is_empty() {
        None
    } else {
        Some(String::from_utf16_lossy(&units))
    }
}

unsafe fn cert_matches_purpose(cert: *mut c_void, target_oid: Option<&str>) -> bool {
    let Some(target) = target_oid else {
        return true;
    };
    let mut cb = 0u32;
    set_last_error(0);
    if crypt32::CertGetEnhancedKeyUsage(cert, 0, null_mut(), &mut cb) == FALSE {
        return false;
    }
    let query_err = last_error();
    if cb == 0 || cb as usize > 64 * 1024 {
        return query_err == CRYPT_E_NOT_FOUND;
    }
    let mut buf = vec![0u8; cb as usize];
    set_last_error(0);
    if crypt32::CertGetEnhancedKeyUsage(cert, 0, buf.as_mut_ptr() as *mut c_void, &mut cb)
        == FALSE
    {
        return false;
    }
    let got_err = last_error();
    if buf.len() < size_of::<CertEnhkeyUsageHead>() {
        return got_err == CRYPT_E_NOT_FOUND;
    }
    let head = read_unaligned(buf.as_ptr() as *const CertEnhkeyUsageHead);
    if head.c_usage_identifier == 0 {
        return got_err == CRYPT_E_NOT_FOUND;
    }
    if head.rgpsz_usage_identifier.is_null() {
        return false;
    }
    let count = (head.c_usage_identifier as usize).min(256);
    for i in 0..count {
        let ptr_addr = head.rgpsz_usage_identifier.add(i);
        if inaccessible(ptr_addr as usize, size_of::<*const u8>(), false).is_some() {
            break;
        }
        let oid_ptr = read_unaligned(ptr_addr);
        if oid_ptr.is_null() {
            continue;
        }
        if let Ok(bytes) = read_terminated_bytes::<1>(oid_ptr as usize, 256) {
            if bytes.as_slice() == target.as_bytes() {
                return true;
            }
        }
    }
    false
}

// ---------------------------------------------------------------------------
// Dialog template builder (standard DLGTEMPLATE for DialogBoxIndirectParamW)
// ---------------------------------------------------------------------------

pub(super) struct TemplateBuilder {
    bytes: Vec<u8>,
    count: u16,
}

impl TemplateBuilder {
    pub(super) fn new(title: &str, width: u16, height: u16) -> Self {
        let mut builder = Self {
            bytes: Vec::with_capacity(1024),
            count: 0,
        };
        let style = ws::POPUP | ws::CAPTION | ws::SYSMENU | DS_MODALFRAME | DS_CENTER;
        builder.bytes.extend_from_slice(&style.to_le_bytes());
        builder
            .bytes
            .extend_from_slice(&ws::EX_DLGMODALFRAME.to_le_bytes());
        builder.push_words(&[0, 0, 0, width, height, 0, 0]);
        builder.push_wide_z(title);
        builder
    }

    fn push_words(&mut self, words: &[u16]) {
        for &w in words {
            self.bytes.extend_from_slice(&w.to_le_bytes());
        }
    }

    fn push_wide_z(&mut self, text: &str) {
        let mut emitted = 0usize;
        for u in text.encode_utf16() {
            if u == 0 || emitted >= MAX_DIALOG_STR_CCH {
                break;
            }
            self.bytes.extend_from_slice(&u.to_le_bytes());
            emitted += 1;
        }
        self.bytes.extend_from_slice(&0u16.to_le_bytes());
    }

    pub(super) fn control(&mut self, class_atom: u16, id: i32, extra_style: u32, rect: [u16; 4], title: &str) {
        self.bytes.resize((self.bytes.len() + 3) & !3, 0);
        let style = ws::CHILD | ws::VISIBLE | extra_style;
        self.bytes.extend_from_slice(&style.to_le_bytes());
        self.bytes.extend_from_slice(&0u32.to_le_bytes());
        self.push_words(&rect);
        self.push_words(&[id as u16, 0xFFFF, class_atom]);
        if title.starts_with('\u{ffff}') {
            self.push_words(&[0x200B]);
        }
        self.push_wide_z(title);
        self.push_words(&[0]);
        self.count += 1;
        self.bytes[8..10].copy_from_slice(&self.count.to_le_bytes());
    }

    pub(super) fn finish(self) -> Vec<u8> {
        self.bytes
    }
}

// ---------------------------------------------------------------------------
// 1. CryptUIStartCertMgr modal dialog (retail dialog 0xe5)
// ---------------------------------------------------------------------------

struct CertMgrEntry {
    cert: OwnedCert,
    subject: String,
    issuer: String,
    friendly: Option<String>,
}

impl CertMgrEntry {
    fn list_row(&self) -> String {
        format!("{}\t{}", self.subject, self.issuer)
    }

    fn detail_text(&self) -> String {
        match self.friendly.as_deref() {
            Some(f) => format!("Subject: {} | Issuer: {} | Friendly: {}", self.subject, self.issuer, f),
            None => format!("Subject: {} | Issuer: {}", self.subject, self.issuer),
        }
    }
}

struct CertMgrSession {
    token: usize,
    hwnd: Cell<usize>,
    active_tab: Cell<usize>,
    active_purpose: Cell<usize>,
    store: RefCell<Option<OwnedStore>>,
    entries: RefCell<Vec<CertMgrEntry>>,
    error: Cell<u32>,
}

static NEXT_SESSION_TOKEN: AtomicUsize = AtomicUsize::new(1);

thread_local! {
    static ACTIVE_CERTMGR: RefCell<Vec<Rc<CertMgrSession>>> = const {
        RefCell::new(Vec::new())
    };
    static ACTIVE_ACUI: RefCell<Vec<Rc<AcuiSession>>> = const {
        RefCell::new(Vec::new())
    };
}

struct CertMgrSessionGuard(usize);

impl Drop for CertMgrSessionGuard {
    fn drop(&mut self) {
        ACTIVE_CERTMGR.with(|stack| {
            stack.borrow_mut().retain(|s| s.token != self.0);
        });
    }
}

fn build_certmgr_template() -> Vec<u8> {
    let mut b = TemplateBuilder::new("Certificates", 320, 230);
    b.control(
        CLASS_COMBOBOX,
        IDC_CERTMGR_PURPOSE,
        ws::TABSTOP | ws::VSCROLL | CBS_DROPDOWNLIST,
        [10, 10, 145, 70],
        "",
    );
    b.control(
        CLASS_COMBOBOX,
        IDC_CERTMGR_STORE_TAB,
        ws::TABSTOP | ws::VSCROLL | CBS_DROPDOWNLIST,
        [165, 10, 145, 90],
        "",
    );
    b.control(
        CLASS_LISTBOX,
        IDC_CERTMGR_LIST,
        ws::TABSTOP | ws::GROUP | ws::BORDER | ws::VSCROLL | LBS_NOTIFY | LBS_USETABSTOPS,
        [10, 32, 300, 124],
        "",
    );
    b.control(
        CLASS_STATIC,
        IDC_CERTMGR_DETAIL,
        SS_NOPREFIX,
        [10, 162, 300, 34],
        "",
    );
    b.control(
        CLASS_BUTTON,
        IDC_CERTMGR_VIEW,
        ws::TABSTOP,
        [10, 204, 62, 16],
        "View...",
    );
    b.control(
        CLASS_BUTTON,
        IDC_CERTMGR_REMOVE,
        ws::TABSTOP,
        [78, 204, 62, 16],
        "Remove",
    );
    b.control(
        CLASS_BUTTON,
        IDCANCEL,
        ws::TABSTOP | controls::BS_DEFPUSHBUTTON,
        [248, 204, 62, 16],
        "Close",
    );
    b.finish()
}

impl CertMgrSession {
    unsafe fn sync_selection_ui(&self, hwnd: HWND) {
        let sel = dialog::SendDlgItemMessageW(hwnd, IDC_CERTMGR_LIST, LB_GETCURSEL, 0, 0);
        let detail = {
            let list = self.entries.borrow();
            usize::try_from(sel)
                .ok()
                .and_then(|idx| list.get(idx))
                .map(CertMgrEntry::detail_text)
        };
        let has_sel = detail.is_some();
        let detail_w = to_wide_z(detail.as_deref().unwrap_or(""));
        dialog::SetDlgItemTextW(hwnd, IDC_CERTMGR_DETAIL, detail_w.as_ptr());

        let view_btn = dialog::GetDlgItem(hwnd, IDC_CERTMGR_VIEW);
        if !view_btn.is_null() {
            window::EnableWindow(view_btn, has_sel as BOOL);
        }
        let remove_btn = dialog::GetDlgItem(hwnd, IDC_CERTMGR_REMOVE);
        if !remove_btn.is_null() {
            window::EnableWindow(remove_btn, has_sel as BOOL);
        }
    }

    unsafe fn reload_active_store(&self, hwnd: HWND) {
        let tab_idx = self.active_tab.get().min(CERTMGR_TABS.len() - 1);
        let purpose_idx = self.active_purpose.get().min(CERTMGR_PURPOSES.len() - 1);
        let store_name = CERTMGR_TABS[tab_idx].1;
        let purpose_oid = CERTMGR_PURPOSES[purpose_idx].1;

        // Drop previous certificates before closing the previous store.
        self.entries.borrow_mut().clear();
        *self.store.borrow_mut() = None;

        let new_store = OwnedStore::open_current_user(store_name);
        let mut collected = Vec::new();
        if let Some(ref st) = new_store {
            let mut prev = null_mut();
            loop {
                prev = crypt32::CertEnumCertificatesInStore(st.as_ptr(), prev);
                if prev.is_null() {
                    break;
                }
                if collected.len() >= MAX_CERTS_DISPLAY {
                    crypt32::CertFreeCertificateContext(prev);
                    break;
                }
                if !cert_matches_purpose(prev, purpose_oid) {
                    continue;
                }
                if let Some(owned) = OwnedCert::duplicate(prev) {
                    let subject = cert_simple_name(owned.as_ptr(), false);
                    let issuer = cert_simple_name(owned.as_ptr(), true);
                    let friendly = cert_friendly_name(owned.as_ptr());
                    collected.push(CertMgrEntry {
                        cert: owned,
                        subject,
                        issuer,
                        friendly,
                    });
                }
            }
        }

        let rows: Vec<String> = collected.iter().map(CertMgrEntry::list_row).collect();
        *self.store.borrow_mut() = new_store;
        *self.entries.borrow_mut() = collected;

        dialog::SendDlgItemMessageW(hwnd, IDC_CERTMGR_LIST, LB_RESETCONTENT, 0, 0);
        for (idx, row) in rows.iter().enumerate() {
            let row_w = to_wide_z(row);
            let added = dialog::SendDlgItemMessageW(
                hwnd,
                IDC_CERTMGR_LIST,
                LB_ADDSTRING,
                0,
                row_w.as_ptr() as LPARAM,
            );
            if added >= 0 {
                dialog::SendDlgItemMessageW(
                    hwnd,
                    IDC_CERTMGR_LIST,
                    LB_SETITEMDATA,
                    added as WPARAM,
                    idx as LPARAM,
                );
            }
        }
        if !rows.is_empty() {
            dialog::SendDlgItemMessageW(hwnd, IDC_CERTMGR_LIST, LB_SETCURSEL, 0, 0);
        }
        self.sync_selection_ui(hwnd);
    }

    unsafe fn remove_selected(&self, hwnd: HWND) {
        let sel = dialog::SendDlgItemMessageW(hwnd, IDC_CERTMGR_LIST, LB_GETCURSEL, 0, 0);
        let cert_ptr = {
            let list = self.entries.borrow();
            usize::try_from(sel)
                .ok()
                .and_then(|idx| list.get(idx))
                .map(|e| e.cert.as_ptr())
        };
        let Some(ptr) = cert_ptr else {
            return;
        };
        let dup = crypt32::CertDuplicateCertificateContext(ptr);
        if !dup.is_null() {
            // CertDeleteCertificateFromStore consumes `dup` on both success and failure.
            let _ = crypt32::CertDeleteCertificateFromStore(dup);
        }
        self.reload_active_store(hwnd);
    }
}

unsafe extern "win64" fn certmgr_dialog_proc(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
) -> LRESULT {
    let session = ACTIVE_CERTMGR.with(|stack| {
        let list = stack.borrow();
        if msg == wm::INITDIALOG {
            let tok = lp as usize;
            list.iter()
                .rev()
                .find(|s| s.token == tok && s.hwnd.get() == 0)
                .cloned()
        } else {
            list.iter()
                .rev()
                .find(|s| s.hwnd.get() == hwnd as usize)
                .cloned()
        }
    });
    let Some(session) = session else {
        return 0;
    };

    match msg {
        wm::INITDIALOG => {
            session.hwnd.set(hwnd as usize);
            if interactive() {
                let close = dialog::GetDlgItem(hwnd, IDCANCEL);
                if !window::get(close as usize).is_some_and(|w| w.data().native_control) {
                    session.error.set(err::ERROR_NOT_SUPPORTED);
                    dialog::EndDialog(hwnd, -1);
                    return 1;
                }
            }
            for &(label, _) in &CERTMGR_PURPOSES {
                let w = to_wide_z(label);
                dialog::SendDlgItemMessageW(
                    hwnd,
                    IDC_CERTMGR_PURPOSE,
                    CB_ADDSTRING,
                    0,
                    w.as_ptr() as LPARAM,
                );
            }
            dialog::SendDlgItemMessageW(hwnd, IDC_CERTMGR_PURPOSE, CB_SETCURSEL, 0, 0);

            for &(label, _) in &CERTMGR_TABS {
                let w = to_wide_z(label);
                dialog::SendDlgItemMessageW(
                    hwnd,
                    IDC_CERTMGR_STORE_TAB,
                    CB_ADDSTRING,
                    0,
                    w.as_ptr() as LPARAM,
                );
            }
            dialog::SendDlgItemMessageW(hwnd, IDC_CERTMGR_STORE_TAB, CB_SETCURSEL, 0, 0);

            session.reload_active_store(hwnd);
            let list = dialog::GetDlgItem(hwnd, IDC_CERTMGR_LIST);
            if !list.is_null() {
                input::SetFocus(list);
                return 0;
            }
            1
        }
        wm::COMMAND => {
            let id = (wp & 0xFFFF) as i32;
            let notify = (wp >> 16) as u16;
            match (id, notify) {
                (IDOK, 0) | (IDCANCEL, 0) => {
                    let target = dialog::GetDlgItem(hwnd, id);
                    if lp != 0 && !target.is_null() && lp as HWND != target {
                        return 1;
                    }
                    dialog::EndDialog(hwnd, IDCANCEL as isize);
                    1
                }
                (IDC_CERTMGR_STORE_TAB, CBN_SELCHANGE) => {
                    let sel = dialog::SendDlgItemMessageW(
                        hwnd,
                        IDC_CERTMGR_STORE_TAB,
                        CB_GETCURSEL,
                        0,
                        0,
                    );
                    if let Ok(idx) = usize::try_from(sel) {
                        if idx < CERTMGR_TABS.len() {
                            session.active_tab.set(idx);
                            session.reload_active_store(hwnd);
                        }
                    }
                    1
                }
                (IDC_CERTMGR_PURPOSE, CBN_SELCHANGE) => {
                    let sel = dialog::SendDlgItemMessageW(
                        hwnd,
                        IDC_CERTMGR_PURPOSE,
                        CB_GETCURSEL,
                        0,
                        0,
                    );
                    if let Ok(idx) = usize::try_from(sel) {
                        if idx < CERTMGR_PURPOSES.len() {
                            session.active_purpose.set(idx);
                            session.reload_active_store(hwnd);
                        }
                    }
                    1
                }
                (IDC_CERTMGR_LIST, LBN_SELCHANGE) | (IDC_CERTMGR_LIST, LBN_DBLCLK) => {
                    session.sync_selection_ui(hwnd);
                    1
                }
                (IDC_CERTMGR_VIEW, 0) => {
                    let target = dialog::GetDlgItem(hwnd, IDC_CERTMGR_VIEW);
                    if lp != 0 && lp as HWND != target {
                        return 1;
                    }
                    if !target.is_null() && window::IsWindowEnabled(target) == FALSE {
                        return 1;
                    }
                    session.sync_selection_ui(hwnd);
                    1
                }
                (IDC_CERTMGR_REMOVE, 0) => {
                    let target = dialog::GetDlgItem(hwnd, IDC_CERTMGR_REMOVE);
                    if lp != 0 && lp as HWND != target {
                        return 1;
                    }
                    if !target.is_null() && window::IsWindowEnabled(target) == FALSE {
                        return 1;
                    }
                    session.remove_selected(hwnd);
                    1
                }
                _ => 0,
            }
        }
        wm::CLOSE => {
            dialog::EndDialog(hwnd, IDCANCEL as isize);
            1
        }
        wm::NCDESTROY => {
            session.entries.borrow_mut().clear();
            *session.store.borrow_mut() = None;
            session.hwnd.set(0);
            0
        }
        _ => 0,
    }
}

/// Retail `cryptui.dll!CryptUIStartCertMgr` (Wine `#29`, retail `#46`, RVA `0x254c0`).
///
/// Opens the local Certificate Manager modal dialog browsing Current User local
/// certificate stores (`My`, `AddressBook`, `CA`, `Root`, `TrustedPublisher`,
/// `Disallowed`) and returns `0` (`FALSE`) per retail `0x1800254ea`.
pub unsafe extern "win64" fn CryptUIStartCertMgr() -> BOOL {
    if !interactive() && !misc::has_modal_driver() {
        set_last_error(ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION);
        return FALSE;
    }

    let template = build_certmgr_template();
    let token = NEXT_SESSION_TOKEN.fetch_add(1, Ordering::Relaxed);
    let session = Rc::new(CertMgrSession {
        token,
        hwnd: Cell::new(0),
        active_tab: Cell::new(0),
        active_purpose: Cell::new(0),
        store: RefCell::new(None),
        entries: RefCell::new(Vec::new()),
        error: Cell::new(0),
    });

    ACTIVE_CERTMGR.with(|stack| stack.borrow_mut().push(session.clone()));
    let _guard = CertMgrSessionGuard(token);

    let proc = user32::register_typed_host_wndproc(certmgr_dialog_proc);
    let res = dialog::DialogBoxIndirectParamW(
        null_mut(),
        template.as_ptr(),
        null_mut(),
        proc,
        token as LPARAM,
    );

    let session_err = session.error.get();
    if session_err != 0 {
        set_last_error(session_err);
    } else if res != -1 {
        set_last_error(0);
    }

    // Retail 0x1800254ea (`xor eax, eax`): CryptUIStartCertMgr always returns 0.
    FALSE
}

// ---------------------------------------------------------------------------
// 2. ACUIProviderInvokeUI modal dialog (retail dialogs 0x2918 / 0x2919)
// ---------------------------------------------------------------------------

struct AcuiParsedInput {
    owner: HWND,
    hr_invoke_reason: HRESULT,
    allow_yes: bool,
    program_name: String,
    publisher_name: String,
    reason_text: String,
    more_info_link: String,
    signer_cert: Option<OwnedCert>,
    p_personal_trust_db: usize,
    p_disallowed_db: usize,
}

struct AcuiSession {
    token: usize,
    hwnd: Cell<usize>,
    verified: bool,
    allow_yes: bool,
    has_signer_cert: bool,
    program_name: String,
    publisher_name: String,
    reason_text: String,
    more_info_link: String,
    signer_cert: Option<OwnedCert>,
    p_personal_trust_db: usize,
    p_disallowed_db: usize,
    options_expanded: Cell<bool>,
    result_hr: Cell<HRESULT>,
    error: Cell<u32>,
}

struct AcuiSessionGuard(usize);

impl Drop for AcuiSessionGuard {
    fn drop(&mut self) {
        ACTIVE_ACUI.with(|stack| {
            stack.borrow_mut().retain(|s| s.token != self.0);
        });
    }
}

fn is_overridable_unverified_reason(hr: HRESULT) -> bool {
    matches!(
        hr as u32,
        TRUST_E_NOSIGNATURE
            | TRUST_E_SUBJECT_FORM_UNKNOWN
            | TRUST_E_PROVIDER_UNKNOWN
            | CERT_E_REVOKED
            | CERT_E_EXPIRED
            | CERT_E_UNTRUSTEDROOT
            | CERT_E_UNTRUSTEDTESTROOT
            | CERT_E_CHAINING
    )
}

fn describe_invoke_reason(hr: HRESULT) -> String {
    match hr as u32 {
        0 => "Verified digital signature".to_string(),
        TRUST_E_NOSIGNATURE => "No digital signature was present in the subject.".to_string(),
        TRUST_E_SUBJECT_FORM_UNKNOWN => "The subject form is not recognized.".to_string(),
        TRUST_E_PROVIDER_UNKNOWN => "Unknown trust provider.".to_string(),
        CERT_E_EXPIRED => "The publisher certificate has expired or is not yet valid.".to_string(),
        CERT_E_UNTRUSTEDROOT => {
            "The certificate chain terminated in a root certificate that is not trusted."
                .to_string()
        }
        CERT_E_UNTRUSTEDTESTROOT => {
            "The certificate chain terminated in an untrusted test root.".to_string()
        }
        CERT_E_CHAINING => "A certificate chain could not be built to a trusted root.".to_string(),
        CERT_E_REVOKED => "The publisher certificate has been revoked.".to_string(),
        TRUST_E_BAD_DIGEST => "The digital signature of the object did not verify.".to_string(),
        TRUST_E_CERT_SIGNATURE => "The signature of the certificate cannot be verified.".to_string(),
        CERT_E_WRONG_USAGE => "The certificate is not valid for the requested usage.".to_string(),
        code => format!("Trust verification failed (0x{code:08X})."),
    }
}

unsafe fn validate_com_iunknown(ptr: *mut c_void) -> Result<usize, HRESULT> {
    if ptr.is_null() {
        return Ok(0);
    }
    method(ptr, 0).map_err(|_| E_INVALIDARG)?;
    method(ptr, 2).map_err(|_| E_INVALIDARG)?;
    Ok(ptr as usize)
}

/// Invokes the retail Authenticode trust DB COM contract (`0x18003fdc0` / `0x18003fd34`):
/// `pUnk->QueryInterface(&iid, &pTrustDb)` -> `pTrustDb->slot4(pCert)` -> `pTrustDb->Release()`.
/// Re-validates every guest pointer and callback immediately before each dispatch.
unsafe fn invoke_trust_db_add(unk_obj: usize, iid: &[u8; 16], cert_ptr: *mut c_void) {
    if unk_obj == 0 || cert_ptr.is_null() {
        return;
    }
    let Ok(qi) = method(unk_obj as *mut c_void, 0) else { return };
    let mut iface: usize = 0;
    let hr = crate::call_guest8(
        qi,
        unk_obj as u64,
        iid.as_ptr() as u64,
        &mut iface as *mut usize as u64,
        0,
        0,
        0,
        0,
        0,
    ) as HRESULT;
    if hr != S_OK || iface == 0 {
        return;
    }
    let db = iface as *mut c_void;
    if is_owned_cert_context(cert_ptr) && method(db, 2).is_ok() {
        if let Ok(add_fn) = method(db, 4) {
            let _ = crate::call_guest8(add_fn, iface as u64, cert_ptr as u64, 0, 0, 0, 0, 0, 0);
        }
    }
    // Re-validate Release after guest AddTrustCert / AddDisallowedCert returns.
    if let Ok(rel_fn) = method(db, 2) {
        let _ = crate::call_guest8(rel_fn, iface as u64, 0, 0, 0, 0, 0, 0, 0);
    }
}

unsafe fn parse_acui_input(p_invoke_info: *const c_void) -> Result<AcuiParsedInput, HRESULT> {
    if p_invoke_info.is_null()
        || inaccessible(p_invoke_info as usize, size_of::<u32>(), false).is_some()
    {
        return Err(E_INVALIDARG);
    }
    let cb_size = read_unaligned(p_invoke_info as *const u32);
    if (cb_size as usize) < size_of::<AcuiInvokeInfo>()
        || inaccessible(p_invoke_info as usize, size_of::<AcuiInvokeInfo>(), false).is_some()
    {
        return Err(E_INVALIDARG);
    }
    let info = read_unaligned(p_invoke_info as *const AcuiInvokeInfo);

    let owner = normalize_owner(info.h_display).map_err(hresult_from_win32)?;
    let p_personal_trust_db = validate_com_iunknown(info.p_personal_trust_db)?;
    let p_disallowed_db = validate_com_iunknown(info.p_disallowed_db)?;

    // Retail 0x1800405bc: extract alt display name filename, overridden by pOpusInfo->pwszProgramName.
    let alt_name = read_optional_wide(info.pwcs_alt_display_name)?;
    let mut program_name = alt_name
        .as_deref()
        .map(path_file_name)
        .filter(|s| !s.is_empty())
        .unwrap_or("Unknown Program")
        .to_string();
    let mut more_info_link = String::new();

    if !info.p_opus_info.is_null() {
        if inaccessible(
            info.p_opus_info as usize,
            size_of::<SpcSpOpusInfoView>(),
            false,
        )
        .is_some()
        {
            return Err(E_INVALIDARG);
        }
        let opus = read_unaligned(info.p_opus_info as *const SpcSpOpusInfoView);
        if let Some(name) = read_optional_wide(opus.pwsz_program_name)? {
            if !name.is_empty() {
                program_name = name;
            }
        }
        if !opus.p_more_info.is_null() {
            if inaccessible(opus.p_more_info as usize, size_of::<SpcLinkView>(), false).is_some() {
                return Err(E_INVALIDARG);
            }
            let link = read_unaligned(opus.p_more_info);
            // Retail 0x180040286: SPC_URL_LINK_CHOICE (1) or SPC_FILE_LINK_CHOICE (3).
            if matches!(link.dw_link_choice, 1 | 3) {
                if let Some(s) = read_optional_wide(link.ptr)? {
                    if !s.is_empty() {
                        more_info_link = s;
                    }
                }
            }
        }
    }

    let mut ui_state_flags = 0u32;
    let mut signer_cert: Option<OwnedCert> = None;
    let mut is_test_cert = false;

    if !info.p_prov_data.is_null() {
        if inaccessible(info.p_prov_data as usize, size_of::<u32>(), false).is_some() {
            return Err(E_INVALIDARG);
        }
        let pd_size = read_unaligned(info.p_prov_data as *const u32) as usize;
        if pd_size < size_of::<CryptProviderDataHead>()
            || inaccessible(info.p_prov_data as usize, pd_size.min(CRYPT_PROVIDER_DATA_FULL_SIZE), false)
                .is_some()
        {
            return Err(E_INVALIDARG);
        }
        let pd = read_unaligned(info.p_prov_data as *const CryptProviderDataHead);
        if pd_size >= CRYPT_PROVIDER_DATA_FULL_SIZE {
            ui_state_flags = read_unaligned(
                (info.p_prov_data as usize + CRYPT_PROVIDER_DATA_UI_STATE_OFFSET) as *const u32,
            );
        }
        if pd.cs_signers > 0 {
            if pd.pas_signers.is_null()
                || inaccessible(
                    pd.pas_signers as usize,
                    size_of::<CryptProviderSgnrView>(),
                    false,
                )
                .is_some()
            {
                return Err(E_INVALIDARG);
            }
            let sgnr = read_unaligned(pd.pas_signers as *const CryptProviderSgnrView);
            if sgnr.cs_cert_chain > 0 {
                let count = sgnr.cs_cert_chain.min(MAX_CHAIN_CERTS) as usize;
                let chain_bytes = count
                    .checked_mul(CRYPT_PROVIDER_CERT_STRIDE)
                    .ok_or(E_INVALIDARG)?;
                if sgnr.pas_cert_chain.is_null()
                    || inaccessible(sgnr.pas_cert_chain as usize, chain_bytes, false).is_some()
                {
                    return Err(E_INVALIDARG);
                }
                for i in 0..count {
                    let elem_addr = sgnr.pas_cert_chain as usize + i * CRYPT_PROVIDER_CERT_STRIDE;
                    let elem = read_unaligned(elem_addr as *const CryptProviderCertView);
                    if elem.f_test_cert != 0 {
                        is_test_cert = true;
                    }
                    if i == 0 && !elem.p_cert.is_null() {
                        if inaccessible(elem.p_cert as usize, size_of::<CertContext>(), false)
                            .is_some()
                        {
                            return Err(E_INVALIDARG);
                        }
                        if let Some(owned) = OwnedCert::duplicate(elem.p_cert as *const c_void) {
                            signer_cert = Some(owned);
                        } else {
                            let raw_ctx = read_unaligned(elem.p_cert);
                            let len = raw_ctx.cb_cert_encoded as usize;
                            if !raw_ctx.pb_cert_encoded.is_null()
                                && len > 0
                                && len <= 1024 * 1024
                                && inaccessible(raw_ctx.pb_cert_encoded as usize, len, false)
                                    .is_none()
                            {
                                let der = std::slice::from_raw_parts(raw_ctx.pb_cert_encoded, len);
                                signer_cert = OwnedCert::from_raw_encoded(der);
                            }
                        }
                    }
                }
            }
        }
    }

    let (publisher_name, issuer_name) = if let Some(ref cert) = signer_cert {
        let sub = cert_simple_name(cert.as_ptr(), false);
        let iss = cert_simple_name(cert.as_ptr(), true);
        (
            if sub.is_empty() {
                "Unknown Publisher".to_string()
            } else {
                sub
            },
            iss,
        )
    } else {
        ("Unknown Publisher".to_string(), String::new())
    };

    let allow_yes = if info.hr_invoke_reason == S_OK {
        true
    } else {
        // Retail 0x180042de0..0x180042e3a: overridable error AND (dwUIStateFlags & 3) != 1.
        is_overridable_unverified_reason(info.hr_invoke_reason) && (ui_state_flags & 3) != 1
    };

    let mut reason_text = describe_invoke_reason(info.hr_invoke_reason);
    if info.hr_invoke_reason == S_OK && !issuer_name.is_empty() {
        reason_text = format!("Issued by: {issuer_name}");
    }
    if is_test_cert {
        reason_text.push_str(" (Test Root)");
    }

    Ok(AcuiParsedInput {
        owner,
        hr_invoke_reason: info.hr_invoke_reason,
        allow_yes,
        program_name,
        publisher_name,
        reason_text,
        more_info_link,
        signer_cert,
        p_personal_trust_db,
        p_disallowed_db,
    })
}

fn build_acui_template(verified: bool, allow_yes: bool) -> Vec<u8> {
    let caption = if verified {
        "Security Warning"
    } else {
        "Security Warning - Unverified Publisher"
    };
    let mut b = TemplateBuilder::new(caption, 300, if verified { 210 } else { 150 });
    b.control(
        CLASS_STATIC,
        IDC_ACUI_TITLE,
        SS_NOPREFIX,
        [10, 8, 280, 16],
        "",
    );
    b.control(
        CLASS_STATIC,
        IDC_ACUI_PROGRAM,
        SS_NOPREFIX,
        [10, 28, 280, 16],
        "",
    );
    b.control(
        CLASS_STATIC,
        IDC_ACUI_PUBLISHER,
        SS_NOPREFIX,
        [10, 48, 280, 16],
        "",
    );
    b.control(
        CLASS_STATIC,
        IDC_ACUI_REASON,
        SS_NOPREFIX,
        [10, 68, 280, 28],
        "",
    );
    b.control(
        CLASS_STATIC,
        IDC_ACUI_MORE_INFO,
        SS_NOPREFIX,
        [10, 98, 280, 14],
        "",
    );

    if verified {
        b.control(
            CLASS_BUTTON,
            IDC_ACUI_ALWAYS_TRUST,
            ws::GROUP | ws::TABSTOP | controls::BS_AUTORADIOBUTTON,
            [14, 118, 272, 14],
            "Always trust content from this publisher",
        );
        b.control(
            CLASS_BUTTON,
            IDC_ACUI_NEVER_TRUST,
            controls::BS_AUTORADIOBUTTON,
            [14, 134, 272, 14],
            "Never trust content from this publisher",
        );
        b.control(
            CLASS_BUTTON,
            IDC_ACUI_ASK_ONCE,
            controls::BS_AUTORADIOBUTTON,
            [14, 150, 272, 14],
            "Trust content from this publisher once",
        );
        b.control(
            CLASS_BUTTON,
            IDC_ACUI_MORE_OPTIONS,
            ws::GROUP | ws::TABSTOP,
            [10, 182, 76, 16],
            "More Options",
        );
        b.control(
            CLASS_BUTTON,
            IDYES,
            ws::TABSTOP,
            [176, 182, 54, 16],
            "Yes",
        );
        b.control(
            CLASS_BUTTON,
            IDNO,
            ws::TABSTOP | controls::BS_DEFPUSHBUTTON,
            [236, 182, 54, 16],
            "No",
        );
    } else {
        b.control(
            CLASS_BUTTON,
            IDYES,
            ws::GROUP | ws::TABSTOP,
            [176, 122, 54, 16],
            "Yes",
        );
        b.control(
            CLASS_BUTTON,
            IDNO,
            ws::TABSTOP | controls::BS_DEFPUSHBUTTON,
            [236, 122, 54, 16],
            if allow_yes { "No" } else { "OK" },
        );
    }
    b.finish()
}

impl AcuiSession {
    unsafe fn sync_verified_buttons(&self, hwnd: HWND) {
        let always = dialog::IsDlgButtonChecked(hwnd, IDC_ACUI_ALWAYS_TRUST) == controls::BST_CHECKED;
        let never = dialog::IsDlgButtonChecked(hwnd, IDC_ACUI_NEVER_TRUST) == controls::BST_CHECKED;
        // Retail 0x1800425aa..0x180042606:
        // - Always checked: IDYES enabled, IDNO disabled
        // - Never checked: IDYES disabled, IDNO enabled
        // - Otherwise (Ask once): both enabled
        let yes_enabled = always || !never;
        let no_enabled = never || !always;
        let h_yes = dialog::GetDlgItem(hwnd, IDYES);
        if !h_yes.is_null() {
            window::EnableWindow(h_yes, yes_enabled as BOOL);
        }
        let h_no = dialog::GetDlgItem(hwnd, IDNO);
        if !h_no.is_null() {
            window::EnableWindow(h_no, no_enabled as BOOL);
        }
    }
}

unsafe extern "win64" fn acui_dialog_proc(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
) -> LRESULT {
    let session = ACTIVE_ACUI.with(|stack| {
        let list = stack.borrow();
        if msg == wm::INITDIALOG {
            let tok = lp as usize;
            list.iter()
                .rev()
                .find(|s| s.token == tok && s.hwnd.get() == 0)
                .cloned()
        } else {
            list.iter()
                .rev()
                .find(|s| s.hwnd.get() == hwnd as usize)
                .cloned()
        }
    });
    let Some(session) = session else {
        return 0;
    };

    match msg {
        wm::INITDIALOG => {
            session.hwnd.set(hwnd as usize);
            if interactive() {
                let no_btn = dialog::GetDlgItem(hwnd, IDNO);
                if !window::get(no_btn as usize).is_some_and(|w| w.data().native_control) {
                    session.error.set(err::ERROR_NOT_SUPPORTED);
                    dialog::EndDialog(hwnd, -1);
                    return 1;
                }
            }

            let title_text = if session.verified {
                "Do you want to install and run the signed content?"
            } else if session.allow_yes {
                "The publisher could not be verified. Do you want to run this software?"
            } else {
                "Windows has blocked this software because it cannot verify the publisher."
            };
            dialog::SetDlgItemTextW(hwnd, IDC_ACUI_TITLE, to_wide_z(title_text).as_ptr());
            dialog::SetDlgItemTextW(
                hwnd,
                IDC_ACUI_PROGRAM,
                to_wide_z(&session.program_name).as_ptr(),
            );
            dialog::SetDlgItemTextW(
                hwnd,
                IDC_ACUI_PUBLISHER,
                to_wide_z(&session.publisher_name).as_ptr(),
            );
            dialog::SetDlgItemTextW(
                hwnd,
                IDC_ACUI_REASON,
                to_wide_z(&session.reason_text).as_ptr(),
            );
            dialog::SetDlgItemTextW(
                hwnd,
                IDC_ACUI_MORE_INFO,
                to_wide_z(&session.more_info_link).as_ptr(),
            );

            if session.verified {
                // Retail 0x180042870: default to IDC_ACUI_ASK_ONCE (0x290A).
                dialog::CheckRadioButton(
                    hwnd,
                    IDC_ACUI_ALWAYS_TRUST,
                    IDC_ACUI_ASK_ONCE,
                    IDC_ACUI_ASK_ONCE,
                );
                let h_always = dialog::GetDlgItem(hwnd, IDC_ACUI_ALWAYS_TRUST);
                if !h_always.is_null() {
                    let can_always =
                        session.has_signer_cert && session.p_personal_trust_db != 0;
                    window::EnableWindow(h_always, can_always as BOOL);
                }
                let h_never = dialog::GetDlgItem(hwnd, IDC_ACUI_NEVER_TRUST);
                if !h_never.is_null() {
                    let can_never = session.has_signer_cert && session.p_disallowed_db != 0;
                    window::EnableWindow(h_never, can_never as BOOL);
                }
                if !session.has_signer_cert {
                    // Retail 0x180042c45: hide More Options when no signer cert exists.
                    let h_more = dialog::GetDlgItem(hwnd, IDC_ACUI_MORE_OPTIONS);
                    if !h_more.is_null() {
                        window::ShowWindow(h_more, SW_HIDE);
                    }
                }
                session.sync_verified_buttons(hwnd);
            } else {
                let h_yes = dialog::GetDlgItem(hwnd, IDYES);
                if !h_yes.is_null() {
                    if session.allow_yes {
                        window::ShowWindow(h_yes, SW_SHOW);
                        window::EnableWindow(h_yes, TRUE);
                    } else {
                        // Retail 0x1800430db: hide & disable IDYES when not overridable.
                        window::ShowWindow(h_yes, SW_HIDE);
                        window::EnableWindow(h_yes, FALSE);
                    }
                }
            }

            // Retail 0x180042c6b: focus defaults to IDNO (safe default).
            let no_btn = dialog::GetDlgItem(hwnd, IDNO);
            if !no_btn.is_null() {
                input::SetFocus(no_btn);
                return 0;
            }
            1
        }
        wm::COMMAND => {
            let id = (wp & 0xFFFF) as i32;
            let notify = (wp >> 16) as u16;
            if notify != 0 {
                return 0;
            }
            match id {
                IDC_ACUI_ALWAYS_TRUST | IDC_ACUI_NEVER_TRUST | IDC_ACUI_ASK_ONCE
                    if session.verified =>
                {
                    let target = dialog::GetDlgItem(hwnd, id);
                    if lp != 0 && lp as HWND != target {
                        return 1;
                    }
                    if !target.is_null() && window::IsWindowEnabled(target) == FALSE {
                        return 1;
                    }
                    dialog::CheckRadioButton(
                        hwnd,
                        IDC_ACUI_ALWAYS_TRUST,
                        IDC_ACUI_ASK_ONCE,
                        id,
                    );
                    session.sync_verified_buttons(hwnd);
                    1
                }
                IDC_ACUI_MORE_OPTIONS if session.verified => {
                    let expanded = !session.options_expanded.get();
                    session.options_expanded.set(expanded);
                    let label = if expanded {
                        "Fewer Options"
                    } else {
                        "More Options"
                    };
                    dialog::SetDlgItemTextW(hwnd, IDC_ACUI_MORE_OPTIONS, to_wide_z(label).as_ptr());
                    1
                }
                IDYES => {
                    let target = dialog::GetDlgItem(hwnd, IDYES);
                    if lp != 0 && !target.is_null() && lp as HWND != target {
                        return 1;
                    }
                    if !session.allow_yes {
                        return 0;
                    }
                    if !target.is_null() && window::IsWindowEnabled(target) == FALSE {
                        return 0;
                    }
                    if session.verified
                        && dialog::IsDlgButtonChecked(hwnd, IDC_ACUI_ALWAYS_TRUST)
                            == controls::BST_CHECKED
                    {
                        if let Some(ref cert) = session.signer_cert {
                            invoke_trust_db_add(
                                session.p_personal_trust_db,
                                &IID_IPERSONAL_TRUST_DB,
                                cert.as_ptr(),
                            );
                        }
                    }
                    session.result_hr.set(S_OK);
                    dialog::EndDialog(hwnd, S_OK as isize);
                    1
                }
                IDNO => {
                    let target = dialog::GetDlgItem(hwnd, IDNO);
                    if lp != 0 && !target.is_null() && lp as HWND != target {
                        return 1;
                    }
                    if !target.is_null() && window::IsWindowEnabled(target) == FALSE {
                        return 0;
                    }
                    if session.verified
                        && dialog::IsDlgButtonChecked(hwnd, IDC_ACUI_NEVER_TRUST)
                            == controls::BST_CHECKED
                    {
                        if let Some(ref cert) = session.signer_cert {
                            invoke_trust_db_add(
                                session.p_disallowed_db,
                                &IID_IDISALLOWED_TRUST_DB,
                                cert.as_ptr(),
                            );
                        }
                    }
                    session.result_hr.set(TRUST_E_SUBJECT_NOT_TRUSTED);
                    dialog::EndDialog(hwnd, TRUST_E_SUBJECT_NOT_TRUSTED as isize);
                    1
                }
                IDCANCEL => {
                    session.result_hr.set(TRUST_E_SUBJECT_NOT_TRUSTED);
                    dialog::EndDialog(hwnd, TRUST_E_SUBJECT_NOT_TRUSTED as isize);
                    1
                }
                _ => 0,
            }
        }
        wm::CLOSE => {
            session.result_hr.set(TRUST_E_SUBJECT_NOT_TRUSTED);
            dialog::EndDialog(hwnd, TRUST_E_SUBJECT_NOT_TRUSTED as isize);
            1
        }
        wm::NCDESTROY => {
            session.hwnd.set(0);
            0
        }
        _ => 0,
    }
}

/// Retail `cryptui.dll!ACUIProviderInvokeUI` (Wine `#1`, retail `#13`, RVA `0x3fa80`).
///
/// Validates the 64-byte `ACUI_INVOKE_INFO` structure and optional WinTrust
/// `CRYPT_PROVIDER_DATA` / `SPC_SP_OPUS_INFO`, presents a genuine local Win32
/// Authenticode trust dialog (`CVerifiedTrustUI` for `hrInvokeReason == S_OK`,
/// `CUnverifiedTrustUI` otherwise), and returns `S_OK` on explicit user acceptance
/// or `TRUST_E_SUBJECT_NOT_TRUSTED` (`0x800B0004`) on denial/cancel.
pub unsafe extern "win64" fn ACUIProviderInvokeUI(p_invoke_info: *const c_void) -> HRESULT {
    let parsed = match parse_acui_input(p_invoke_info) {
        Ok(p) => p,
        Err(hr) => return hr,
    };

    if !interactive() && !misc::has_modal_driver() {
        set_last_error(ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION);
        return hresult_from_win32(ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION);
    }

    let verified = parsed.hr_invoke_reason == S_OK;
    let template = build_acui_template(verified, parsed.allow_yes);
    let token = NEXT_SESSION_TOKEN.fetch_add(1, Ordering::Relaxed);
    let has_signer_cert = parsed.signer_cert.is_some();
    let session = Rc::new(AcuiSession {
        token,
        hwnd: Cell::new(0),
        verified,
        allow_yes: parsed.allow_yes,
        has_signer_cert,
        program_name: parsed.program_name,
        publisher_name: parsed.publisher_name,
        reason_text: parsed.reason_text,
        more_info_link: parsed.more_info_link,
        signer_cert: parsed.signer_cert,
        p_personal_trust_db: parsed.p_personal_trust_db,
        p_disallowed_db: parsed.p_disallowed_db,
        options_expanded: Cell::new(false),
        result_hr: Cell::new(TRUST_E_SUBJECT_NOT_TRUSTED),
        error: Cell::new(0),
    });

    ACTIVE_ACUI.with(|stack| stack.borrow_mut().push(session.clone()));
    let _guard = AcuiSessionGuard(token);

    let proc = user32::register_typed_host_wndproc(acui_dialog_proc);
    let res = dialog::DialogBoxIndirectParamW(
        null_mut(),
        template.as_ptr(),
        parsed.owner,
        proc,
        token as LPARAM,
    );

    let session_err = session.error.get();
    if session_err != 0 {
        set_last_error(session_err);
        return hresult_from_win32(session_err);
    }
    if res == -1 {
        let le = last_error();
        let hr = if le != 0 {
            hresult_from_win32(le)
        } else {
            TRUST_E_SUBJECT_NOT_TRUSTED
        };
        return hr;
    }

    session.result_hr.get()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, write_unaligned};
    use std::sync::atomic::AtomicU32;

    use crate::kernel32::memory::{
        VirtualAlloc, VirtualFree, VirtualProtect, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE,
        PAGE_NOACCESS, PAGE_READWRITE,
    };
    use crate::kernel32::threads::GetCurrentThreadId;
    use crate::misc::crypt32::tests::test_vectors::PKCS7_SIGNED_DER;
    use crate::misc::wintrust::{
        CryptDataBlob, WTHelperProvDataFromStateData, WinVerifyTrust,
    };
    use crate::user32::message;
    use crate::user32::misc::{CallNextHookEx, SetWindowsHookExW, UnhookWindowsHookEx, CWPSTRUCT};

    const PAGE_STRIDE: usize = 0x4000;
    const LB_GETCOUNT: u32 = 0x018B;
    const LB_GETTEXT: u32 = 0x0189;
    const LB_GETTEXTLEN: u32 = 0x018A;
    const CB_GETCOUNT: u32 = 0x0146;

    const WTD_CHOICE_BLOB: u32 = 3;
    const WTD_STATEACTION_VERIFY: u32 = 1;
    const WTD_STATEACTION_CLOSE: u32 = 2;

    const WINTRUST_ACTION_GENERIC_VERIFY_V2: [u8; 16] = [
        0x6B, 0xC5, 0xAA, 0x00, 0x44, 0xCD, 0xD0, 0x11, 0x8C, 0xC2, 0x00, 0xC0, 0x4F, 0xC2, 0x95,
        0xEE,
    ];

    // Minimal valid self-signed DER X.509 certificate (CN=Mgr290 Test Cert).
    fn build_der_cert(cn: &str) -> Vec<u8> {
        fn tlv(tag: u8, body: &[u8]) -> Vec<u8> {
            let mut out = vec![tag];
            if body.len() < 128 {
                out.push(body.len() as u8);
            } else if body.len() < 256 {
                out.push(0x81);
                out.push(body.len() as u8);
            } else {
                out.push(0x82);
                out.push((body.len() >> 8) as u8);
                out.push((body.len() & 0xFF) as u8);
            }
            out.extend_from_slice(body);
            out
        }
        let oid_cn = tlv(0x06, &[0x55, 0x04, 0x03]);
        let val_cn = tlv(0x0C, cn.as_bytes());
        let mut atv = Vec::new();
        atv.extend_from_slice(&oid_cn);
        atv.extend_from_slice(&val_cn);
        let name = tlv(0x30, &tlv(0x31, &tlv(0x30, &atv)));
        let alg = tlv(
            0x30,
            &[
                0x06, 0x09, 0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x01, 0x0B, 0x05, 0x00,
            ],
        );
        let mut validity = Vec::new();
        validity.extend_from_slice(&tlv(0x17, b"240101000000Z"));
        validity.extend_from_slice(&tlv(0x17, b"491231235959Z"));
        let validity = tlv(0x30, &validity);
        let spki = tlv(
            0x30,
            &[
                0x30, 0x0D, 0x06, 0x09, 0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x01, 0x01,
                0x05, 0x00, 0x03, 0x04, 0x00, 0x30, 0x01, 0x00,
            ],
        );
        let mut serial_bytes = vec![0x01];
        serial_bytes.extend_from_slice(cn.as_bytes().iter().take(8).copied().collect::<Vec<_>>().as_slice());
        let mut tbs = Vec::new();
        tbs.extend_from_slice(&tlv(0xA0, &tlv(0x02, &[0x02])));
        tbs.extend_from_slice(&tlv(0x02, &serial_bytes));
        tbs.extend_from_slice(&alg);
        tbs.extend_from_slice(&name);
        tbs.extend_from_slice(&validity);
        tbs.extend_from_slice(&name);
        tbs.extend_from_slice(&spki);
        let tbs_seq = tlv(0x30, &tbs);
        let mut cert = Vec::new();
        cert.extend_from_slice(&tbs_seq);
        cert.extend_from_slice(&alg);
        cert.extend_from_slice(&tlv(0x03, &[0x00, 0xAA, 0xBB, 0xCC]));
        tlv(0x30, &cert)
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

    unsafe fn read_lb_item(hdlg: HWND, id: i32, idx: usize) -> String {
        let len = dialog::SendDlgItemMessageW(hdlg, id, LB_GETTEXTLEN, idx, 0);
        if len <= 0 {
            return String::new();
        }
        let mut buf = vec![0u16; len as usize + 1];
        let n = dialog::SendDlgItemMessageW(hdlg, id, LB_GETTEXT, idx, buf.as_mut_ptr() as LPARAM);
        if n <= 0 {
            return String::new();
        }
        String::from_utf16_lossy(&buf[..(n as usize).min(len as usize)])
    }

    unsafe fn count_store_certs_with_cn(store_name: &str, needle: &str) -> usize {
        let Some(store) = OwnedStore::open_current_user(store_name) else {
            return 0;
        };
        let mut prev = null_mut();
        let mut count = 0usize;
        loop {
            prev = crypt32::CertEnumCertificatesInStore(store.as_ptr(), prev);
            if prev.is_null() {
                break;
            }
            if cert_simple_name(prev, false) == needle {
                count += 1;
            }
        }
        count
    }

    unsafe fn purge_store_certs_with_cn(store_name: &str, needle: &str) {
        let Some(store) = OwnedStore::open_current_user(store_name) else {
            return;
        };
        let mut matches = Vec::new();
        let mut prev = null_mut();
        loop {
            prev = crypt32::CertEnumCertificatesInStore(store.as_ptr(), prev);
            if prev.is_null() {
                break;
            }
            if cert_simple_name(prev, false) == needle {
                matches.push(crypt32::CertDuplicateCertificateContext(prev));
            }
        }
        for c in matches {
            let _ = crypt32::CertDeleteCertificateFromStore(c);
        }
    }

    // ---- CertMgr hook driver ----
    struct CertMgrHookState {
        fired: bool,
        caption: String,
        tab_count: isize,
        purpose_count: isize,
        my_items_before: Vec<String>,
        detail_after_view: String,
        addr_items: Vec<String>,
        my_items_after_remove: Vec<String>,
        remove_target: String,
        use_wm_close: bool,
    }

    impl CertMgrHookState {
        fn new(remove_target: &str, use_wm_close: bool) -> Self {
            Self {
                fired: false,
                caption: String::new(),
                tab_count: 0,
                purpose_count: 0,
                my_items_before: Vec::new(),
                detail_after_view: String::new(),
                addr_items: Vec::new(),
                my_items_after_remove: Vec::new(),
                remove_target: remove_target.to_string(),
                use_wm_close,
            }
        }
    }

    thread_local! {
        static TEST_CERTMGR_HOOK: RefCell<Option<CertMgrHookState>> = const { RefCell::new(None) };
    }

    unsafe extern "win64" fn test_certmgr_hook(
        code: i32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if code >= 0 && lparam != 0 {
            let cwp = read_unaligned(lparam as *const CWPSTRUCT);
            if cwp.message == wm::SHOWWINDOW && cwp.wparam != 0 {
                let hdlg = cwp.hwnd as HWND;
                let hlist = dialog::GetDlgItem(hdlg, IDC_CERTMGR_LIST);
                let htab = dialog::GetDlgItem(hdlg, IDC_CERTMGR_STORE_TAB);
                if !hlist.is_null() && !htab.is_null() {
                    let params = TEST_CERTMGR_HOOK.with(|slot| {
                        slot.borrow_mut().as_mut().and_then(|st| {
                            if st.fired {
                                None
                            } else {
                                st.fired = true;
                                Some((st.remove_target.clone(), st.use_wm_close))
                            }
                        })
                    });
                    if let Some((remove_target, use_wm_close)) = params {
                        let caption = read_window_text(hdlg);
                        let tab_count = dialog::SendDlgItemMessageW(
                            hdlg,
                            IDC_CERTMGR_STORE_TAB,
                            CB_GETCOUNT,
                            0,
                            0,
                        );
                        let purpose_count = dialog::SendDlgItemMessageW(
                            hdlg,
                            IDC_CERTMGR_PURPOSE,
                            CB_GETCOUNT,
                            0,
                            0,
                        );
                        let n_my = dialog::SendDlgItemMessageW(
                            hdlg,
                            IDC_CERTMGR_LIST,
                            LB_GETCOUNT,
                            0,
                            0,
                        )
                        .max(0) as usize;
                        let mut my_items_before = Vec::with_capacity(n_my);
                        let mut target_idx = None;
                        for i in 0..n_my {
                            let row = read_lb_item(hdlg, IDC_CERTMGR_LIST, i);
                            if !remove_target.is_empty() && row.starts_with(&remove_target) {
                                target_idx = Some(i);
                            }
                            my_items_before.push(row);
                        }
                        if let Some(idx) = target_idx {
                            dialog::SendDlgItemMessageW(hdlg, IDC_CERTMGR_LIST, LB_SETCURSEL, idx, 0);
                            let hview = dialog::GetDlgItem(hdlg, IDC_CERTMGR_VIEW);
                            message::SendMessageW(hview, wm::BM_CLICK, 0, 0);
                        }
                        let detail_after_view =
                            read_window_text(dialog::GetDlgItem(hdlg, IDC_CERTMGR_DETAIL));

                        // Switch to tab 1 ("Other People" -> "AddressBook").
                        dialog::SendDlgItemMessageW(hdlg, IDC_CERTMGR_STORE_TAB, CB_SETCURSEL, 1, 0);
                        let wp_tab =
                            ((CBN_SELCHANGE as usize) << 16) | (IDC_CERTMGR_STORE_TAB as usize);
                        message::SendMessageW(hdlg, wm::COMMAND, wp_tab, htab as LPARAM);
                        let n_addr = dialog::SendDlgItemMessageW(
                            hdlg,
                            IDC_CERTMGR_LIST,
                            LB_GETCOUNT,
                            0,
                            0,
                        )
                        .max(0) as usize;
                        let mut addr_items = Vec::with_capacity(n_addr);
                        for i in 0..n_addr {
                            addr_items.push(read_lb_item(hdlg, IDC_CERTMGR_LIST, i));
                        }

                        // Switch back to tab 0 ("Personal" -> "My") and remove target cert.
                        dialog::SendDlgItemMessageW(hdlg, IDC_CERTMGR_STORE_TAB, CB_SETCURSEL, 0, 0);
                        message::SendMessageW(hdlg, wm::COMMAND, wp_tab, htab as LPARAM);
                        let n_back = dialog::SendDlgItemMessageW(
                            hdlg,
                            IDC_CERTMGR_LIST,
                            LB_GETCOUNT,
                            0,
                            0,
                        )
                        .max(0) as usize;
                        for i in 0..n_back {
                            let row = read_lb_item(hdlg, IDC_CERTMGR_LIST, i);
                            if !remove_target.is_empty() && row.starts_with(&remove_target) {
                                dialog::SendDlgItemMessageW(
                                    hdlg,
                                    IDC_CERTMGR_LIST,
                                    LB_SETCURSEL,
                                    i,
                                    0,
                                );
                                let wp_sel = ((LBN_SELCHANGE as usize) << 16)
                                    | (IDC_CERTMGR_LIST as usize);
                                message::SendMessageW(hdlg, wm::COMMAND, wp_sel, hlist as LPARAM);
                                let hrem = dialog::GetDlgItem(hdlg, IDC_CERTMGR_REMOVE);
                                message::SendMessageW(hrem, wm::BM_CLICK, 0, 0);
                                break;
                            }
                        }

                        let n_after = dialog::SendDlgItemMessageW(
                            hdlg,
                            IDC_CERTMGR_LIST,
                            LB_GETCOUNT,
                            0,
                            0,
                        )
                        .max(0) as usize;
                        let mut my_items_after_remove = Vec::with_capacity(n_after);
                        for i in 0..n_after {
                            my_items_after_remove.push(read_lb_item(hdlg, IDC_CERTMGR_LIST, i));
                        }

                        TEST_CERTMGR_HOOK.with(|slot| {
                            if let Some(st) = slot.borrow_mut().as_mut() {
                                st.caption = caption;
                                st.tab_count = tab_count;
                                st.purpose_count = purpose_count;
                                st.my_items_before = my_items_before;
                                st.detail_after_view = detail_after_view;
                                st.addr_items = addr_items;
                                st.my_items_after_remove = my_items_after_remove;
                            }
                        });

                        if use_wm_close {
                            message::PostMessageW(hdlg, wm::CLOSE, 0, 0);
                        } else {
                            let hclose = dialog::GetDlgItem(hdlg, IDCANCEL);
                            message::PostMessageW(hclose, wm::BM_CLICK, 0, 0);
                        }
                    }
                }
            }
        }
        CallNextHookEx(0, code, wparam, lparam)
    }

    // ---- ACUI hook driver ----
    enum AcuiHookAction {
        ClickYes,
        ClickNo,
        ClickAlwaysAndYes,
        ClickNeverAndNo,
        TryYesThenNo,
        SendClose,
    }

    struct AcuiHookState {
        action: AcuiHookAction,
        owner: HWND,
        fired: bool,
        program: String,
        publisher: String,
        reason: String,
        more_info: String,
        yes_visible: bool,
        yes_enabled: bool,
        no_enabled_after_radio: bool,
        yes_enabled_after_radio: bool,
        owner_disabled: bool,
    }

    impl AcuiHookState {
        fn new(action: AcuiHookAction, owner: HWND) -> Self {
            Self {
                action,
                owner,
                fired: false,
                program: String::new(),
                publisher: String::new(),
                reason: String::new(),
                more_info: String::new(),
                yes_visible: false,
                yes_enabled: false,
                no_enabled_after_radio: false,
                yes_enabled_after_radio: false,
                owner_disabled: false,
            }
        }
    }

    thread_local! {
        static TEST_ACUI_HOOK: RefCell<Option<AcuiHookState>> = const { RefCell::new(None) };
    }

    unsafe extern "win64" fn test_acui_hook(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        if code >= 0 && lparam != 0 {
            let cwp = read_unaligned(lparam as *const CWPSTRUCT);
            if cwp.message == wm::WINDOWPOSCHANGED && window::IsWindowVisible(cwp.hwnd as HWND) != 0 {
                let hdlg = cwp.hwnd as HWND;
                let hprog = dialog::GetDlgItem(hdlg, IDC_ACUI_PROGRAM);
                if !hprog.is_null() {
                    let info = TEST_ACUI_HOOK.with(|slot| {
                        slot.borrow_mut().as_mut().and_then(|st| {
                            if st.fired {
                                None
                            } else {
                                st.fired = true;
                                let tag = match st.action {
                                    AcuiHookAction::ClickYes => 0u8,
                                    AcuiHookAction::ClickNo => 1,
                                    AcuiHookAction::ClickAlwaysAndYes => 2,
                                    AcuiHookAction::ClickNeverAndNo => 3,
                                    AcuiHookAction::TryYesThenNo => 4,
                                    AcuiHookAction::SendClose => 5,
                                };
                                Some((tag, st.owner))
                            }
                        })
                    });
                    if let Some((tag, owner)) = info {
                        let program = read_window_text(hprog);
                        let publisher =
                            read_window_text(dialog::GetDlgItem(hdlg, IDC_ACUI_PUBLISHER));
                        let reason = read_window_text(dialog::GetDlgItem(hdlg, IDC_ACUI_REASON));
                        let more_info =
                            read_window_text(dialog::GetDlgItem(hdlg, IDC_ACUI_MORE_INFO));
                        let h_yes = dialog::GetDlgItem(hdlg, IDYES);
                        let h_no = dialog::GetDlgItem(hdlg, IDNO);
                        let yes_visible = !h_yes.is_null() && window::IsWindowVisible(h_yes) != 0;
                        let yes_enabled = !h_yes.is_null() && window::IsWindowEnabled(h_yes) != 0;
                        let owner_disabled =
                            !owner.is_null() && window::IsWindowEnabled(owner) == 0;
                        let mut no_enabled_after_radio =
                            !h_no.is_null() && window::IsWindowEnabled(h_no) != 0;
                        let mut yes_enabled_after_radio = yes_enabled;

                        match tag {
                            0 => {
                                message::PostMessageW(h_yes, wm::BM_CLICK, 0, 0);
                            }
                            1 => {
                                message::PostMessageW(h_no, wm::BM_CLICK, 0, 0);
                            }
                            2 => {
                                let h_always = dialog::GetDlgItem(hdlg, IDC_ACUI_ALWAYS_TRUST);
                                message::SendMessageW(h_always, wm::BM_CLICK, 0, 0);
                                no_enabled_after_radio = window::IsWindowEnabled(h_no) != 0;
                                yes_enabled_after_radio = window::IsWindowEnabled(h_yes) != 0;
                                message::PostMessageW(h_yes, wm::BM_CLICK, 0, 0);
                            }
                            3 => {
                                let h_never = dialog::GetDlgItem(hdlg, IDC_ACUI_NEVER_TRUST);
                                message::SendMessageW(h_never, wm::BM_CLICK, 0, 0);
                                no_enabled_after_radio = window::IsWindowEnabled(h_no) != 0;
                                yes_enabled_after_radio = window::IsWindowEnabled(h_yes) != 0;
                                message::PostMessageW(h_no, wm::BM_CLICK, 0, 0);
                            }
                            4 => {
                                message::PostMessageW(hdlg, wm::COMMAND, IDYES as WPARAM, 0);
                                message::PostMessageW(h_no, wm::BM_CLICK, 0, 0);
                            }
                            5 => {
                                message::PostMessageW(hdlg, wm::CLOSE, 0, 0);
                            }
                            _ => unreachable!(),
                        }

                        TEST_ACUI_HOOK.with(|slot| {
                            if let Some(st) = slot.borrow_mut().as_mut() {
                                st.program = program;
                                st.publisher = publisher;
                                st.reason = reason;
                                st.more_info = more_info;
                                st.yes_visible = yes_visible;
                                st.yes_enabled = yes_enabled;
                                st.no_enabled_after_radio = no_enabled_after_radio;
                                st.yes_enabled_after_radio = yes_enabled_after_radio;
                                st.owner_disabled = owner_disabled;
                            }
                        });
                    }
                }
            }
        }
        CallNextHookEx(0, code, wparam, lparam)
    }

    // ---- Mock COM IPersonalTrustDB / IDisallowedTrustDB for native tests ----
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct MockTrustDbVtbl {
        _qi: usize,
        _add_ref: usize,
        _release: usize,
        _slot3: usize,
        _add_cert: usize,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct MockTrustDbObj {
        _vtbl: *const MockTrustDbVtbl,
        expected_iid: [u8; 16],
    }

    static MOCK_TRUST_QI: AtomicU32 = AtomicU32::new(0);
    static MOCK_TRUST_ADD: AtomicU32 = AtomicU32::new(0);
    static MOCK_TRUST_REL: AtomicU32 = AtomicU32::new(0);
    static MOCK_TRUST_CERT: AtomicUsize = AtomicUsize::new(0);

    unsafe extern "win64" fn mock_db_qi(
        this: *mut MockTrustDbObj,
        riid: *const [u8; 16],
        ppv: *mut usize,
    ) -> HRESULT {
        MOCK_TRUST_QI.fetch_add(1, Ordering::SeqCst);
        let obj = read_unaligned(this);
        let iid = read_unaligned(riid);
        if iid == obj.expected_iid {
            write_unaligned(ppv, this as usize);
            S_OK
        } else {
            write_unaligned(ppv, 0);
            0x8000_4002u32 as i32 // E_NOINTERFACE
        }
    }

    unsafe extern "win64" fn mock_db_addref(_this: *mut c_void) -> u32 {
        2
    }

    unsafe extern "win64" fn mock_db_release(_this: *mut c_void) -> u32 {
        MOCK_TRUST_REL.fetch_add(1, Ordering::SeqCst);
        1
    }

    unsafe extern "win64" fn mock_db_add_cert(_this: *mut c_void, cert: *mut c_void) -> HRESULT {
        MOCK_TRUST_ADD.fetch_add(1, Ordering::SeqCst);
        MOCK_TRUST_CERT.store(cert as usize, Ordering::SeqCst);
        S_OK
    }

    unsafe fn run_acui_with_hook<F: FnOnce() -> HRESULT>(
        state: AcuiHookState,
        f: F,
    ) -> (HRESULT, AcuiHookState) {
        TEST_ACUI_HOOK.with(|s| *s.borrow_mut() = Some(state));
        let hook_ptr = test_acui_hook as *const () as usize;
        crate::register_native_va(hook_ptr as u64, hook_ptr);
        let hhk = SetWindowsHookExW(
            misc::WH_CALLWNDPROC,
            hook_ptr,
            null_mut(),
            GetCurrentThreadId(),
        );
        assert_ne!(hhk, 0);
        let hr = f();
        assert_eq!(UnhookWindowsHookEx(hhk), TRUE);
        let st = TEST_ACUI_HOOK.with(|s| s.borrow_mut().take().unwrap());
        (hr, st)
    }

    #[test]
    fn certmgr_headless_refusal_and_modal_local_store_roundtrip() {
        unsafe {
            // 1. Headless without active guest hook must refuse honestly.
            set_last_error(0);
            assert_eq!(CryptUIStartCertMgr(), FALSE);
            assert_eq!(last_error(), ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION);

            // 2. Seed real certs in Current User "My" and "AddressBook" local stores.
            let cn_my = "Mgr290 Native My Cert";
            let cn_addr = "Mgr290 Native Addr Cert";
            purge_store_certs_with_cn("My", cn_my);
            purge_store_certs_with_cn("AddressBook", cn_addr);

            let der_my = build_der_cert(cn_my);
            let der_addr = build_der_cert(cn_addr);
            let my_w = to_wide_z("My");
            assert_eq!(
                crypt32::CertAddEncodedCertificateToSystemStoreW(
                    my_w.as_ptr(),
                    der_my.as_ptr(),
                    der_my.len() as u32,
                ),
                TRUE
            );
            // Attach a real Friendly Name property to the cert in "My".
            if let Some(st_my) = OwnedStore::open_current_user("My") {
                let mut prev = null_mut();
                loop {
                    prev = crypt32::CertEnumCertificatesInStore(st_my.as_ptr(), prev);
                    if prev.is_null() {
                        break;
                    }
                    if cert_simple_name(prev, false) == cn_my {
                        let friendly_w = to_wide_z("NativeFriendly290");
                        let blob = CryptDataBlob {
                            cb_data: (friendly_w.len() * 2) as u32,
                            pb_data: friendly_w.as_ptr() as *const u8,
                        };
                        assert_eq!(
                            crypt32::CertSetCertificateContextProperty(
                                prev,
                                CERT_FRIENDLY_NAME_PROP_ID,
                                0,
                                &blob as *const _ as *const c_void,
                            ),
                            TRUE
                        );
                    }
                }
            }
            let addr_store = OwnedStore::open_current_user("AddressBook").expect("AddressBook");
            let addr_ctx = OwnedCert::from_raw_encoded(&der_addr).expect("addr cert");
            assert_eq!(
                crypt32::CertAddCertificateContextToStore(
                    addr_store.as_ptr(),
                    addr_ctx.as_ptr(),
                    3, // CERT_STORE_ADD_REPLACE_EXISTING
                    null_mut(),
                ),
                TRUE
            );
            drop(addr_ctx);
            drop(addr_store);

            assert_eq!(count_store_certs_with_cn("My", cn_my), 1);
            assert_eq!(count_store_certs_with_cn("AddressBook", cn_addr), 1);

            // 3. Run genuine modal CryptUIStartCertMgr via WH_CALLWNDPROC hook.
            TEST_CERTMGR_HOOK
                .with(|s| *s.borrow_mut() = Some(CertMgrHookState::new(cn_my, false)));
            let hook_ptr = test_certmgr_hook as *const () as usize;
            crate::register_native_va(hook_ptr as u64, hook_ptr);
            let hhk = SetWindowsHookExW(
                misc::WH_CALLWNDPROC,
                hook_ptr,
                null_mut(),
                GetCurrentThreadId(),
            );
            assert_ne!(hhk, 0);

            set_last_error(999);
            assert_eq!(CryptUIStartCertMgr(), FALSE);
            assert_eq!(last_error(), 0);

            assert_eq!(UnhookWindowsHookEx(hhk), TRUE);
            let st = TEST_CERTMGR_HOOK.with(|s| s.borrow_mut().take().unwrap());
            assert!(st.fired);
            assert_eq!(st.caption, "Certificates");
            assert_eq!(st.tab_count, 6);
            assert_eq!(st.purpose_count, 5);
            assert!(st.my_items_before.iter().any(|r| r.starts_with(cn_my)));
            assert!(st.detail_after_view.contains(cn_my));
            assert!(st.detail_after_view.contains("NativeFriendly290"));
            assert!(st.addr_items.iter().any(|r| r.starts_with(cn_addr)));
            assert!(!st.my_items_after_remove.iter().any(|r| r.starts_with(cn_my)));

            // 4. Verify removal persisted in "My" while "AddressBook" retained its cert.
            assert_eq!(count_store_certs_with_cn("My", cn_my), 0);
            assert_eq!(count_store_certs_with_cn("AddressBook", cn_addr), 1);
            purge_store_certs_with_cn("AddressBook", cn_addr);
        }
    }

    #[test]
    fn acui_validation_guard_pages_and_headless_refusal() {
        unsafe {
            let pages = VirtualAlloc(
                null_mut(),
                PAGE_STRIDE * 2,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_READWRITE,
            ) as *mut u8;
            assert!(!pages.is_null());
            let guard = pages.add(PAGE_STRIDE);
            let mut old = 0u32;
            assert_eq!(
                VirtualProtect(guard as *mut c_void, PAGE_STRIDE, PAGE_NOACCESS, &mut old),
                TRUE
            );

            assert_eq!(ACUIProviderInvokeUI(null()), E_INVALIDARG);
            assert_eq!(ACUIProviderInvokeUI(guard as *const c_void), E_INVALIDARG);

            // Short 4-byte wrong cbSize right before guard page.
            let short_ptr = guard.sub(4);
            write_unaligned(short_ptr as *mut u32, 0x38);
            assert_eq!(ACUIProviderInvokeUI(short_ptr as *const c_void), E_INVALIDARG);

            // Valid cbSize=0x40 but truncated at guard page.
            let trunc_ptr = guard.sub(0x20);
            write_unaligned(trunc_ptr as *mut u32, 0x40);
            assert_eq!(ACUIProviderInvokeUI(trunc_ptr as *const c_void), E_INVALIDARG);

            // Invalid owner HWND.
            let mut info = AcuiInvokeInfo {
                _cb_size: size_of::<AcuiInvokeInfo>() as u32,
                _pad0: 0,
                h_display: 0xDEAD_BEEFusize as HWND,
                p_prov_data: null(),
                p_opus_info: null(),
                pwcs_alt_display_name: null(),
                hr_invoke_reason: S_OK,
                _pad1: 0,
                p_personal_trust_db: null_mut(),
                p_disallowed_db: null_mut(),
            };
            assert_eq!(
                ACUIProviderInvokeUI(&info as *const _ as *const c_void),
                hresult_from_win32(err::ERROR_INVALID_WINDOW_HANDLE)
            );

            // Guard-page alt display name, pOpusInfo, pProvData, and non-executable COM DB.
            info.h_display = null_mut();
            info.pwcs_alt_display_name = guard as LPCWSTR;
            assert_eq!(
                ACUIProviderInvokeUI(&info as *const _ as *const c_void),
                E_INVALIDARG
            );

            info.pwcs_alt_display_name = null();
            info.p_opus_info = guard as *const c_void;
            assert_eq!(
                ACUIProviderInvokeUI(&info as *const _ as *const c_void),
                E_INVALIDARG
            );

            info.p_opus_info = null();
            info.p_prov_data = guard as *const c_void;
            assert_eq!(
                ACUIProviderInvokeUI(&info as *const _ as *const c_void),
                E_INVALIDARG
            );

            info.p_prov_data = null();
            let bad_vtbl = [0x1234usize; 5];
            let bad_com_ptr = &bad_vtbl as *const [usize; 5] as usize;
            info.p_personal_trust_db = &bad_com_ptr as *const usize as *mut c_void;
            assert_eq!(
                ACUIProviderInvokeUI(&info as *const _ as *const c_void),
                E_INVALIDARG
            );

            // Headless without active guest hook refuses with ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION.
            info.p_personal_trust_db = null_mut();
            set_last_error(0);
            assert_eq!(
                ACUIProviderInvokeUI(&info as *const _ as *const c_void),
                hresult_from_win32(ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION)
            );
            assert_eq!(last_error(), ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION);

            assert_eq!(VirtualFree(pages as *mut c_void, 0, MEM_RELEASE), TRUE);
        }
    }

    #[test]
    fn acui_modal_verified_unverified_wintrust_producer_and_com_trust_db() {
        unsafe {
            // Produce a real CRYPT_PROVIDER_DATA via WinVerifyTrust(WTD_CHOICE_BLOB, PKCS7_SIGNED_DER).
            let mut wtd = [0u8; 88];
            let mut blob = [0u8; 64];
            write_unaligned(wtd.as_mut_ptr() as *mut u32, 88);
            write_unaligned(wtd.as_mut_ptr().add(32) as *mut u32, WTD_CHOICE_BLOB);
            write_unaligned(
                wtd.as_mut_ptr().add(40) as *mut *mut u8,
                blob.as_mut_ptr(),
            );
            write_unaligned(wtd.as_mut_ptr().add(48) as *mut u32, WTD_STATEACTION_VERIFY);
            write_unaligned(blob.as_mut_ptr() as *mut u32, 64);
            write_unaligned(
                blob.as_mut_ptr().add(32) as *mut u32,
                PKCS7_SIGNED_DER.len() as u32,
            );
            write_unaligned(
                blob.as_mut_ptr().add(40) as *mut *const u8,
                PKCS7_SIGNED_DER.as_ptr(),
            );
            let wvt_hr = WinVerifyTrust(
                null_mut(),
                WINTRUST_ACTION_GENERIC_VERIFY_V2.as_ptr(),
                wtd.as_mut_ptr() as *mut c_void,
            );
            assert_eq!(wvt_hr, CERT_E_UNTRUSTEDROOT as i32);
            let state_h = read_unaligned(wtd.as_ptr().add(56) as *const *mut c_void);
            assert!(!state_h.is_null());
            let prov_data = WTHelperProvDataFromStateData(state_h);
            assert!(!prov_data.is_null());

            let cls = to_wide_z("Static");
            let own_title = to_wide_z("AcuiOwner");
            let owner = window::CreateWindowExW(
                0,
                cls.as_ptr(),
                own_title.as_ptr(),
                ws::POPUP,
                0,
                0,
                100,
                40,
                null_mut(),
                0,
                null_mut(),
                null_mut(),
            );
            assert!(!owner.is_null());

            let prog_w = to_wide_z("PortFactory Installer");
            let url_w = to_wide_z("https://example.invalid/info");
            let link = SpcLinkView {
                dw_link_choice: 1,
                _pad0: 0,
                ptr: url_w.as_ptr(),
            };
            let opus = SpcSpOpusInfoView {
                pwsz_program_name: prog_w.as_ptr(),
                p_more_info: &link,
                _p_publisher_info: null(),
            };

            // Register native COM vtable methods for mock IPersonalTrustDB / IDisallowedTrustDB.
            let qi_va = mock_db_qi as *const () as usize;
            let ar_va = mock_db_addref as *const () as usize;
            let rel_va = mock_db_release as *const () as usize;
            let add_va = mock_db_add_cert as *const () as usize;
            crate::register_native_va(qi_va as u64, qi_va);
            crate::register_native_va(ar_va as u64, ar_va);
            crate::register_native_va(rel_va as u64, rel_va);
            crate::register_native_va(add_va as u64, add_va);
            let vtbl = MockTrustDbVtbl {
                _qi: qi_va,
                _add_ref: ar_va,
                _release: rel_va,
                _slot3: 0,
                _add_cert: add_va,
            };
            let mut trust_db = MockTrustDbObj {
                _vtbl: &vtbl,
                expected_iid: IID_IPERSONAL_TRUST_DB,
            };
            let mut disallowed_db = MockTrustDbObj {
                _vtbl: &vtbl,
                expected_iid: IID_IDISALLOWED_TRUST_DB,
            };

            // 1. Verified UI: Always Trust + IDYES -> invokes IPersonalTrustDB::AddTrustCert + returns S_OK.
            let mut info = AcuiInvokeInfo {
                _cb_size: size_of::<AcuiInvokeInfo>() as u32,
                _pad0: 0,
                h_display: owner,
                p_prov_data: prov_data,
                p_opus_info: &opus as *const _ as *const c_void,
                pwcs_alt_display_name: null(),
                hr_invoke_reason: S_OK,
                _pad1: 0,
                p_personal_trust_db: &mut trust_db as *mut _ as *mut c_void,
                p_disallowed_db: &mut disallowed_db as *mut _ as *mut c_void,
            };
            MOCK_TRUST_QI.store(0, Ordering::SeqCst);
            MOCK_TRUST_ADD.store(0, Ordering::SeqCst);
            MOCK_TRUST_REL.store(0, Ordering::SeqCst);
            MOCK_TRUST_CERT.store(0, Ordering::SeqCst);

            let (hr1, st1) = run_acui_with_hook(
                AcuiHookState::new(AcuiHookAction::ClickAlwaysAndYes, owner),
                || ACUIProviderInvokeUI(&info as *const _ as *const c_void),
            );
            assert_eq!(hr1, S_OK);
            assert!(st1.fired);
            assert!(st1.owner_disabled);
            assert_eq!(window::IsWindowEnabled(owner), TRUE);
            assert_eq!(st1.program, "PortFactory Installer");
            assert_eq!(st1.publisher, "PortFactory PFX Test");
            assert_eq!(st1.more_info, "https://example.invalid/info");
            assert!(!st1.no_enabled_after_radio);
            assert!(st1.yes_enabled_after_radio);
            assert_eq!(MOCK_TRUST_QI.load(Ordering::SeqCst), 1);
            assert_eq!(MOCK_TRUST_ADD.load(Ordering::SeqCst), 1);
            assert_eq!(MOCK_TRUST_REL.load(Ordering::SeqCst), 1);
            assert_ne!(MOCK_TRUST_CERT.load(Ordering::SeqCst), 0);

            // 2. Verified UI: Never Trust + IDNO -> invokes IDisallowedTrustDB + TRUST_E_SUBJECT_NOT_TRUSTED.
            MOCK_TRUST_QI.store(0, Ordering::SeqCst);
            MOCK_TRUST_ADD.store(0, Ordering::SeqCst);
            MOCK_TRUST_REL.store(0, Ordering::SeqCst);
            let (hr2, st2) = run_acui_with_hook(
                AcuiHookState::new(AcuiHookAction::ClickNeverAndNo, null_mut()),
                || ACUIProviderInvokeUI(&info as *const _ as *const c_void),
            );
            assert_eq!(hr2, TRUST_E_SUBJECT_NOT_TRUSTED);
            assert!(st2.fired);
            assert!(st2.no_enabled_after_radio);
            assert!(!st2.yes_enabled_after_radio);
            assert_eq!(MOCK_TRUST_QI.load(Ordering::SeqCst), 1);
            assert_eq!(MOCK_TRUST_ADD.load(Ordering::SeqCst), 1);
            assert_eq!(MOCK_TRUST_REL.load(Ordering::SeqCst), 1);

            // 3. Unverified UI with overridable CERT_E_UNTRUSTEDROOT: IDYES allowed -> S_OK, IDNO -> NOT_TRUSTED.
            info.hr_invoke_reason = CERT_E_UNTRUSTEDROOT as i32;
            let (hr3, st3) = run_acui_with_hook(
                AcuiHookState::new(AcuiHookAction::ClickYes, null_mut()),
                || ACUIProviderInvokeUI(&info as *const _ as *const c_void),
            );
            assert_eq!(hr3, S_OK);
            assert!(st3.fired && st3.yes_visible && st3.yes_enabled);
            assert!(st3.reason.contains("root certificate"));

            let (hr3_no, st3_no) = run_acui_with_hook(
                AcuiHookState::new(AcuiHookAction::ClickNo, null_mut()),
                || ACUIProviderInvokeUI(&info as *const _ as *const c_void),
            );
            assert_eq!(hr3_no, TRUST_E_SUBJECT_NOT_TRUSTED);
            assert!(st3_no.fired);

            // 4. Unverified UI with non-overridable TRUST_E_BAD_DIGEST: IDYES hidden/disabled & rejected.
            info.hr_invoke_reason = TRUST_E_BAD_DIGEST as i32;
            let (hr4, st4) = run_acui_with_hook(
                AcuiHookState::new(AcuiHookAction::TryYesThenNo, null_mut()),
                || ACUIProviderInvokeUI(&info as *const _ as *const c_void),
            );
            assert_eq!(hr4, TRUST_E_SUBJECT_NOT_TRUSTED);
            assert!(st4.fired && !st4.yes_visible && !st4.yes_enabled);

            // 5. Odd (+1) unaligned ACUI_INVOKE_INFO with fallback alt display filename + WM_CLOSE.
            let alt_w = to_wide_z(r"C:\Temp\demo_app.exe");
            let mut raw = [0xAAu8; size_of::<AcuiInvokeInfo>() + 4];
            let odd_info = AcuiInvokeInfo {
                _cb_size: size_of::<AcuiInvokeInfo>() as u32,
                _pad0: 0,
                h_display: window::GetDesktopWindow(),
                p_prov_data: null(),
                p_opus_info: null(),
                pwcs_alt_display_name: alt_w.as_ptr(),
                hr_invoke_reason: S_OK,
                _pad1: 0,
                p_personal_trust_db: null_mut(),
                p_disallowed_db: null_mut(),
            };
            write_unaligned(raw.as_mut_ptr().add(1) as *mut AcuiInvokeInfo, odd_info);
            let (hr5, st5) = run_acui_with_hook(
                AcuiHookState::new(AcuiHookAction::SendClose, null_mut()),
                || ACUIProviderInvokeUI(raw.as_ptr().add(1) as *const c_void),
            );
            assert_eq!(hr5, TRUST_E_SUBJECT_NOT_TRUSTED);
            assert!(st5.fired && st5.program == "demo_app.exe" && raw[0] == 0xAA);

            // Clean up WinVerifyTrust state and owner window.
            write_unaligned(wtd.as_mut_ptr().add(48) as *mut u32, WTD_STATEACTION_CLOSE);
            assert_eq!(
                WinVerifyTrust(
                    null_mut(),
                    WINTRUST_ACTION_GENERIC_VERIFY_V2.as_ptr(),
                    wtd.as_mut_ptr() as *mut c_void,
                ),
                S_OK
            );
            assert_eq!(window::DestroyWindow(owner), TRUE);
        }
    }
}
