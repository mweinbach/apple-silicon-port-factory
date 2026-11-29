// Ported from Wine 11.23 dlls/acledit/ (LGPL-2.1-or-later)
//! `acledit.dll`: Legacy Windows NT File Manager & Security Descriptor ACL Editor.
//!
//! Exports all 8 ordinals from `acledit.spec` (`FMExtensionProcW`, `DllMain`,
//! `EditAuditInfo`, `EditOwnerInfo`, `EditPermissionInfo`,
//! `SedDiscretionaryAclEditor`, `SedSystemAclEditor`, `SedTakeOwnership`).

use crate::teb::set_last_error;
use crate::types::err::*;
use crate::types::*;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];

pub static ORDINALS: &[(u16, &str)] = &[
    (1, "EditAuditInfo"),
    (2, "EditOwnerInfo"),
    (3, "EditPermissionInfo"),
    (4, "FMExtensionProcW"),
    (5, "DllMain"),
    (6, "SedDiscretionaryAclEditor"),
    (7, "SedSystemAclEditor"),
    (8, "SedTakeOwnership"),
];

pub unsafe extern "win64" fn EditAuditInfo(_hwnd: HWND) -> DWORD {
    set_last_error(ERROR_CALL_NOT_IMPLEMENTED);
    ERROR_CALL_NOT_IMPLEMENTED
}

pub unsafe extern "win64" fn EditOwnerInfo(_hwnd: HWND) -> DWORD {
    set_last_error(ERROR_CALL_NOT_IMPLEMENTED);
    ERROR_CALL_NOT_IMPLEMENTED
}

pub unsafe extern "win64" fn EditPermissionInfo(_hwnd: HWND) -> DWORD {
    set_last_error(ERROR_CALL_NOT_IMPLEMENTED);
    ERROR_CALL_NOT_IMPLEMENTED
}

pub unsafe extern "win64" fn FMExtensionProcW(
    _hWnd: HWND,
    _wEvent: ULONG_PTR,
    _lParam: LONG_PTR,
) -> LONG {
    0
}

pub unsafe extern "win64" fn DllMain(
    _hinst: HINSTANCE,
    _reason: DWORD,
    _reserved: LPVOID,
) -> BOOL {
    TRUE
}

pub unsafe extern "win64" fn SedDiscretionaryAclEditor() -> DWORD {
    set_last_error(ERROR_CALL_NOT_IMPLEMENTED);
    ERROR_CALL_NOT_IMPLEMENTED
}

pub unsafe extern "win64" fn SedSystemAclEditor() -> DWORD {
    set_last_error(ERROR_CALL_NOT_IMPLEMENTED);
    ERROR_CALL_NOT_IMPLEMENTED
}

pub unsafe extern "win64" fn SedTakeOwnership() -> DWORD {
    set_last_error(ERROR_CALL_NOT_IMPLEMENTED);
    ERROR_CALL_NOT_IMPLEMENTED
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn acledit_exports_and_error_codes() {
        unsafe {
            assert_eq!(FMExtensionProcW(std::ptr::null_mut(), 100, 0), 0);
            assert_eq!(DllMain(std::ptr::null_mut(), 1, std::ptr::null_mut()), TRUE);
            assert_eq!(EditAuditInfo(std::ptr::null_mut()), ERROR_CALL_NOT_IMPLEMENTED);
            assert_eq!(EditOwnerInfo(std::ptr::null_mut()), ERROR_CALL_NOT_IMPLEMENTED);
            assert_eq!(EditPermissionInfo(std::ptr::null_mut()), ERROR_CALL_NOT_IMPLEMENTED);
            assert_eq!(SedDiscretionaryAclEditor(), ERROR_CALL_NOT_IMPLEMENTED);
            assert_eq!(SedSystemAclEditor(), ERROR_CALL_NOT_IMPLEMENTED);
            assert_eq!(SedTakeOwnership(), ERROR_CALL_NOT_IMPLEMENTED);
        }
    }

    #[test]
    fn exports_present_in_acledit_table() {
        for sym in [
            "EditAuditInfo",
            "EditOwnerInfo",
            "EditPermissionInfo",
            "FMExtensionProcW",
            "DllMain",
            "SedDiscretionaryAclEditor",
            "SedSystemAclEditor",
            "SedTakeOwnership",
        ] {
            assert!(
                crate::lookup("acledit.dll", sym).is_some(),
                "missing export acledit.dll!{sym}"
            );
        }
        for (ord, name) in ORDINALS {
            assert!(
                crate::lookup_ordinal("acledit.dll", *ord).is_some(),
                "missing ordinal {ord} ({name}) in acledit.dll"
            );
        }
    }
}
