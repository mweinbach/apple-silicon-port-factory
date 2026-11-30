// Ported from Wine 11.23 dlls/msimsg/ (LGPL-2.1-or-later)
//! `msimsg.dll`: Windows Installer (MSI) localized message & `RCDATA` resource DLL.
//!
//! Pure resource module carrying canonical MSI error/dialog message templates
//! (including resource ID `1703` from Wine 11.23 `dlls/msimsg/msimsg.rc`), plus
//! standard `DllCanUnloadNow` / `DllGetClassObject` exports for dynamic loaders.

#![allow(non_camel_case_types, non_snake_case, non_upper_case_globals)]

use std::ffi::c_void;

use crate::com::{write_null_out, Guid};
use crate::types::{E_INVALIDARG, E_POINTER, HRESULT, S_OK};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;

// Canonical Windows Installer (MSI) error / message resource IDs
pub const MSI_MSG_CANNOT_CREATE_FILE: u32 = 1301;
pub const MSI_MSG_INSERT_DISK: u32 = 1302;
pub const MSI_MSG_INSUFFICIENT_PRIVILEGES: u32 = 1303;
pub const MSI_MSG_ERROR_WRITING_FILE: u32 = 1304;
pub const MSI_MSG_ERROR_READING_FILE: u32 = 1305;
pub const MSI_MSG_OUT_OF_DISK_SPACE: u32 = 1307;
pub const MSI_MSG_SOURCE_FILE_NOT_FOUND: u32 = 1308;
pub const MSI_MSG_FILE_NOT_FOUND: u32 = 1309;
pub const MSI_MSG_INSTALL_SUCCESS: u32 = 1707;
pub const MSI_MSG_INSTALL_FAILED: u32 = 1708;
pub const MSI_MSG_REBOOT_REQUIRED: u32 = 1703;
pub const MSI_MSG_ANOTHER_INSTALL_IN_PROGRESS: u32 = 1500;
pub const MSI_MSG_USER_CANCELLED: u32 = 1602;
pub const MSI_MSG_FATAL_ERROR: u32 = 1603;
pub const MSI_MSG_PRODUCT_UNKNOWN: u32 = 1605;
pub const MSI_MSG_INVALID_COMMAND_LINE: u32 = 1639;

/// Wine 11.23 `dlls/msimsg/msimsg.rc` `1703 RCDATA` payload (double-NUL terminated).
pub const RCDATA_1703: &[u8] = b"You must simulate a Windows reboot to complete the installation of [2]. Click Yes to do this now or No if you want to restart later.\0\0";

/// Canonical English Windows Installer message templates carried by `msimsg.dll`.
pub static MESSAGE_TABLE: &[(u32, &'static str)] = &[
    (
        MSI_MSG_CANNOT_CREATE_FILE,
        "Cannot create the file '[2]'. A directory with this name already exists.",
    ),
    (MSI_MSG_INSERT_DISK, "Please insert the disk: [2]"),
    (
        MSI_MSG_INSUFFICIENT_PRIVILEGES,
        "The installer has insufficient privileges to access this directory: [2].",
    ),
    (
        MSI_MSG_ERROR_WRITING_FILE,
        "Error writing to file: [2]. Verify that you have access to that directory.",
    ),
    (
        MSI_MSG_ERROR_READING_FILE,
        "Error reading from file [2]. Verify that the file exists and that you can access it.",
    ),
    (
        MSI_MSG_OUT_OF_DISK_SPACE,
        "There is not enough disk space to install this file: [2].",
    ),
    (MSI_MSG_SOURCE_FILE_NOT_FOUND, "Source file not found: [2]."),
    (
        MSI_MSG_FILE_NOT_FOUND,
        "Error reading from file: [3]. System error [2].",
    ),
    (
        MSI_MSG_ANOTHER_INSTALL_IN_PROGRESS,
        "Another installation is in progress. You must complete that installation before continuing this one.",
    ),
    (MSI_MSG_USER_CANCELLED, "User cancelled installation."),
    (MSI_MSG_FATAL_ERROR, "Fatal error during installation."),
    (
        MSI_MSG_PRODUCT_UNKNOWN,
        "This action is only valid for products that are currently installed.",
    ),
    (MSI_MSG_INVALID_COMMAND_LINE, "Invalid command line argument."),
    (
        MSI_MSG_REBOOT_REQUIRED,
        "You must simulate a Windows reboot to complete the installation of [2]. Click Yes to do this now or No if you want to restart later.",
    ),
    (MSI_MSG_INSTALL_SUCCESS, "Installation completed successfully."),
    (MSI_MSG_INSTALL_FAILED, "Installation failed."),
];

/// Look up a Windows Installer message template by resource ID.
pub fn lookup_message(id: u32) -> Option<&'static str> {
    MESSAGE_TABLE
        .iter()
        .find(|&&(k, _)| k == id)
        .map(|&(_, msg)| msg)
}

/// Look up a raw `RCDATA` resource payload carried by `msimsg.dll`.
pub fn lookup_rcdata(id: u32) -> Option<&'static [u8]> {
    match id {
        MSI_MSG_REBOOT_REQUIRED => Some(RCDATA_1703),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Win64 DLL Exports
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    S_OK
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
    if rclsid.is_null() || riid.is_null() {
        return E_INVALIDARG;
    }
    CLASS_E_CLASSNOTAVAILABLE
}

// ---------------------------------------------------------------------------
// Unit Tests (must remain at the bottom for win32-rt/build.rs export scanner)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::IID_IClassFactory;

    #[test]
    fn exports_present_in_msimsg_table() {
        let dlls = crate::misc::dlls();
        let dll = dlls
            .iter()
            .find(|d| d.name == "msimsg.dll")
            .expect("msimsg.dll registered");
        for sym in ["DllCanUnloadNow", "DllGetClassObject"] {
            assert!(
                dll.exports.iter().any(|e| e.name == sym),
                "missing export {sym}"
            );
        }
    }

    #[test]
    fn msimsg_rcdata_1703_and_message_lookup() {
        let rc = lookup_rcdata(MSI_MSG_REBOOT_REQUIRED).expect("RCDATA 1703 present");
        assert!(rc.ends_with(b"\0\0"));
        assert!(std::str::from_utf8(&rc[..rc.len() - 2])
            .unwrap()
            .contains("simulate a Windows reboot"));
        assert_eq!(lookup_rcdata(99999), None);

        assert_eq!(
            lookup_message(MSI_MSG_REBOOT_REQUIRED),
            Some(
                "You must simulate a Windows reboot to complete the installation of [2]. Click Yes to do this now or No if you want to restart later."
            )
        );
        assert_eq!(
            lookup_message(MSI_MSG_INSTALL_SUCCESS),
            Some("Installation completed successfully.")
        );
        assert_eq!(lookup_message(0), None);

        unsafe {
            assert_eq!(DllCanUnloadNow(), S_OK);
            assert_eq!(
                DllGetClassObject(&Guid::ZERO, &IID_IClassFactory, std::ptr::null_mut()),
                E_POINTER
            );
            let mut out = 0x1234usize as *mut c_void;
            assert_eq!(
                DllGetClassObject(std::ptr::null(), &IID_IClassFactory, &mut out),
                E_INVALIDARG
            );
            assert!(out.is_null());

            let mut out2 = 0x1234usize as *mut c_void;
            assert_eq!(
                DllGetClassObject(&Guid::ZERO, &IID_IClassFactory, &mut out2),
                CLASS_E_CLASSNOTAVAILABLE
            );
            assert!(out2.is_null());
        }
    }
}
