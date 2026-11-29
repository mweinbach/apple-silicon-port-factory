// Ported from Wine 11.23 dlls/aclui/ and include/aclui.h (LGPL-2.1-or-later)
//! `aclui.dll`: Windows Access Control List (ACL) Editor UI.
//!
//! Exports `CreateSecurityPage`, `EditSecurity`, `EditSecurityAdvanced`, and
//! the `IID_ISecurityInformation` data symbol (via `EXTRA_EXPORTS`).

use crate::com::{com_call_slot, guid, ComPtr, Guid};
use crate::strings::from_wide;
use crate::teb::set_last_error;
use crate::types::err::*;
use crate::types::*;
use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

// ---------------------------------------------------------------------------
// IIDs & Data Exports (aclui.h / aclui.spec)
// ---------------------------------------------------------------------------

pub const IID_ISECURITY_INFORMATION: Guid = guid("965fc360-16ff-11d0-91cb-00aa00bbb723");
pub const IID_ISECURITY_INFORMATION2: Guid = guid("c3ccfdb4-6f88-11d2-a3ce-00c04fb1782a");
pub const IID_IEFFECTIVE_PERMISSION: Guid = guid("3853dc76-9f35-407c-88a1-d19344365fbc");
pub const IID_ISECURITY_OBJECT_TYPE_INFO: Guid = guid("fc3066eb-79ef-444b-9111-d18a75ebf2fa");
pub const IID_ISECURITY_INFORMATION3: Guid = guid("e2cdc9cc-31bd-4f8f-8c8b-b641af516a1a");

static IID_ISECURITY_INFORMATION_DATA: Guid = IID_ISECURITY_INFORMATION;

pub static EXTRA_EXPORTS: &[crate::Export] = &[crate::Export {
    name: "IID_ISecurityInformation",
    ptr: crate::Ptr(&IID_ISECURITY_INFORMATION_DATA as *const Guid as *const ()),
}];

pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// Constants & ABI structures (aclui.h)
// ---------------------------------------------------------------------------

const ERROR_CANCELLED: u32 = 1223;
const HRESULT_CANCELLED: HRESULT = ((ERROR_CANCELLED & 0xFFFF) | 0x8007_0000) as HRESULT;

// SI_PAGE_TYPE
pub const SI_PAGE_PERM: u32 = 0;
pub const SI_PAGE_ADVPERM: u32 = 1;
pub const SI_PAGE_AUDIT: u32 = 2;
pub const SI_PAGE_OWNER: u32 = 3;
pub const SI_PAGE_EFFECTIVE: u32 = 4;
pub const SI_PAGE_TAKEOWNERSHIP: u32 = 5;

// Property sheet page callback notifications
const PSPCB_RELEASE: u32 = 1;
const PSPCB_CREATE: u32 = 2;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct SI_OBJECT_INFO {
    pub dwFlags: DWORD,
    pub hInstance: HINSTANCE,
    pub pszServerName: LPWSTR,
    pub pszObjectName: LPWSTR,
    pub pszPageTitle: LPWSTR,
    pub guidObjectType: Guid,
}
const _: () = assert!(std::mem::size_of::<SI_OBJECT_INFO>() == 56);

impl Default for SI_OBJECT_INFO {
    fn default() -> Self {
        Self {
            dwFlags: 0,
            hInstance: std::ptr::null_mut(),
            pszServerName: std::ptr::null_mut(),
            pszObjectName: std::ptr::null_mut(),
            pszPageTitle: std::ptr::null_mut(),
            guidObjectType: Guid::ZERO,
        }
    }
}

struct SecurityPageRecord {
    _security: Arc<ComPtr>,
    _flags: DWORD,
    _server_name: String,
    _object_name: String,
    _page_title: String,
    _guid_object_type: Guid,
}

static NEXT_PAGE_HANDLE: AtomicUsize = AtomicUsize::new(0xAC10_0001);

fn security_pages() -> &'static Mutex<HashMap<usize, SecurityPageRecord>> {
    static PAGES: OnceLock<Mutex<HashMap<usize, SecurityPageRecord>>> = OnceLock::new();
    PAGES.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Release a previously created `HPROPSHEETPAGE` from `CreateSecurityPage`.
pub fn destroy_security_page(hpage: HANDLE) -> bool {
    if hpage.is_null() {
        return false;
    }
    let rec = security_pages()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&(hpage as usize));
    // Drop `Arc<ComPtr>` outside the Mutex so `ISecurityInformation::Release` never runs under lock.
    let existed = rec.is_some();
    drop(rec);
    existed
}

// ---------------------------------------------------------------------------
// Exported Win64 Functions (aclui.spec + aclui.h)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn CreateSecurityPage(psi: *mut c_void) -> HANDLE {
    if psi.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return std::ptr::null_mut();
    }
    let mut info = SI_OBJECT_INFO::default();
    // ISecurityInformation::GetObjectInformation is vtable slot 3.
    let hr = com_call_slot(psi, 3, &mut info as *mut SI_OBJECT_INFO as u64, 0, 0);
    if hr < 0 {
        set_last_error((hr as u32) & 0xFFFF);
        return std::ptr::null_mut();
    }
    let Some(retained) = ComPtr::retain(psi).map(Arc::new) else {
        set_last_error(ERROR_INVALID_PARAMETER);
        return std::ptr::null_mut();
    };
    let server_name = if info.pszServerName.is_null() {
        String::new()
    } else {
        from_wide(info.pszServerName)
    };
    let object_name = if info.pszObjectName.is_null() {
        String::new()
    } else {
        from_wide(info.pszObjectName)
    };
    let page_title = if info.pszPageTitle.is_null() {
        String::new()
    } else {
        from_wide(info.pszPageTitle)
    };
    let h = NEXT_PAGE_HANDLE.fetch_add(1, Ordering::Relaxed);
    security_pages()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(
            h,
            SecurityPageRecord {
                _security: retained,
                _flags: info.dwFlags,
                _server_name: server_name,
                _object_name: object_name,
                _page_title: page_title,
                _guid_object_type: info.guidObjectType,
            },
        );
    h as HANDLE
}

pub unsafe extern "win64" fn EditSecurity(hwndOwner: HWND, psi: *mut c_void) -> BOOL {
    if psi.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let mut info = SI_OBJECT_INFO::default();
    let hr = com_call_slot(psi, 3, &mut info as *mut SI_OBJECT_INFO as u64, 0, 0);
    if hr < 0 {
        set_last_error((hr as u32) & 0xFFFF);
        return FALSE;
    }
    // Notify ISecurityInformation::PropertySheetPageCallback (slot 9) create/release lifecycle.
    let _ = com_call_slot(psi, 9, hwndOwner as u64, PSPCB_CREATE as u64, SI_PAGE_PERM as u64);
    let _ = com_call_slot(psi, 9, hwndOwner as u64, PSPCB_RELEASE as u64, SI_PAGE_PERM as u64);

    // Interactive ACL editor UI is unavailable in headless/non-Win32-dialog mode; report cancelled.
    set_last_error(ERROR_CANCELLED);
    FALSE
}

pub unsafe extern "win64" fn EditSecurityAdvanced(
    hwndOwner: HWND,
    psi: *mut c_void,
    uSIPage: u32,
) -> HRESULT {
    if psi.is_null() || uSIPage > SI_PAGE_TAKEOWNERSHIP {
        return E_INVALIDARG;
    }
    let mut info = SI_OBJECT_INFO::default();
    let hr = com_call_slot(psi, 3, &mut info as *mut SI_OBJECT_INFO as u64, 0, 0);
    if hr < 0 {
        return hr;
    }
    let _ = com_call_slot(psi, 9, hwndOwner as u64, PSPCB_CREATE as u64, uSIPage as u64);
    let _ = com_call_slot(psi, 9, hwndOwner as u64, PSPCB_RELEASE as u64, uSIPage as u64);
    HRESULT_CANCELLED
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_add_ref, com_release, qi_helper, register_vtable_once, ComObj};
    use std::sync::atomic::AtomicU32;

    struct MockSecInfo {
        get_info_calls: AtomicU32,
        cb_calls: AtomicU32,
    }

    unsafe extern "win64" fn mock_qi(
        this: *mut ComObj<MockSecInfo>,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        qi_helper(this, riid, ppv, &[IID_ISECURITY_INFORMATION])
    }

    unsafe extern "win64" fn mock_get_object_info(
        this: *mut ComObj<MockSecInfo>,
        info: *mut SI_OBJECT_INFO,
    ) -> HRESULT {
        ComObj::inner(this).get_info_calls.fetch_add(1, Ordering::Relaxed);
        if info.is_null() {
            return E_POINTER;
        }
        let mut out = SI_OBJECT_INFO::default();
        out.dwFlags = 0x10; // SI_ADVANCED
        std::ptr::write_unaligned(info, out);
        S_OK
    }

    unsafe extern "win64" fn mock_not_impl(_this: *mut ComObj<MockSecInfo>) -> HRESULT {
        E_NOTIMPL
    }

    unsafe extern "win64" fn mock_ps_cb(
        this: *mut ComObj<MockSecInfo>,
        _hwnd: HWND,
        _msg: u32,
        _page: u32,
    ) -> HRESULT {
        ComObj::inner(this).cb_calls.fetch_add(1, Ordering::Relaxed);
        S_OK
    }

    fn mock_sec_info_vtbl() -> *const usize {
        static VTBL: OnceLock<[usize; 10]> = OnceLock::new();
        register_vtable_once(&VTBL, || {
            [
                mock_qi as *const () as usize,
                com_add_ref::<MockSecInfo> as *const () as usize,
                com_release::<MockSecInfo> as *const () as usize,
                mock_get_object_info as *const () as usize,
                mock_not_impl as *const () as usize,
                mock_not_impl as *const () as usize,
                mock_not_impl as *const () as usize,
                mock_not_impl as *const () as usize,
                mock_not_impl as *const () as usize,
                mock_ps_cb as *const () as usize,
            ]
        })
    }

    #[test]
    fn security_page_and_edit_security_lifecycle() {
        unsafe {
            assert!(CreateSecurityPage(std::ptr::null_mut()).is_null());
            assert_eq!(EditSecurity(std::ptr::null_mut(), std::ptr::null_mut()), FALSE);
            assert_eq!(
                EditSecurityAdvanced(std::ptr::null_mut(), std::ptr::null_mut(), SI_PAGE_PERM),
                E_INVALIDARG
            );

            let mock = ComObj::new(
                mock_sec_info_vtbl(),
                MockSecInfo {
                    get_info_calls: AtomicU32::new(0),
                    cb_calls: AtomicU32::new(0),
                },
            );
            assert_eq!(ComObj::ref_count(mock), 1);

            let hpage = CreateSecurityPage(mock as *mut c_void);
            assert!(!hpage.is_null());
            assert_eq!(ComObj::ref_count(mock), 2);
            assert_eq!(ComObj::inner(mock).get_info_calls.load(Ordering::Relaxed), 1);

            assert!(destroy_security_page(hpage));
            assert_eq!(ComObj::ref_count(mock), 1);

            assert_eq!(EditSecurity(std::ptr::null_mut(), mock as *mut c_void), FALSE);
            assert_eq!(crate::kernel32::process::GetLastError(), ERROR_CANCELLED);
            assert_eq!(ComObj::inner(mock).cb_calls.load(Ordering::Relaxed), 2);

            assert_eq!(
                EditSecurityAdvanced(std::ptr::null_mut(), mock as *mut c_void, SI_PAGE_ADVPERM),
                HRESULT_CANCELLED
            );
            assert_eq!(
                EditSecurityAdvanced(std::ptr::null_mut(), mock as *mut c_void, 99),
                E_INVALIDARG
            );

            assert_eq!(com_release(mock), 0);
        }
    }

    #[test]
    fn exports_present_in_aclui_table() {
        for sym in [
            "CreateSecurityPage",
            "EditSecurity",
            "EditSecurityAdvanced",
            "IID_ISecurityInformation",
        ] {
            assert!(
                crate::lookup("aclui.dll", sym).is_some(),
                "missing export aclui.dll!{sym}"
            );
        }
        let p = crate::lookup("aclui.dll", "IID_ISecurityInformation").unwrap() as *const Guid;
        unsafe {
            assert_eq!(std::ptr::read_unaligned(p), IID_ISECURITY_INFORMATION);
        }
    }
}
