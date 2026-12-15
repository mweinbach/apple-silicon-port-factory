//! WS03 SP2 AMD64 SHDOCVW #176, EnsureWebViewRegSettings (KB3065822,
//! SP2QFE, RVA 47630). The four entries at 595b0 all use flag 2.
//! IsRegSetInstalled (47660) checks presence, not equality. Only when
//! repair runs does InstallRegSet (be480) also replace empty defaults.

use crate::advapi32::{
    RegCloseKey, RegCreateKeyExA, RegOpenKeyExA, RegQueryValueExA, RegSetValueExA,
};
use crate::types::HANDLE;
use std::ptr::null_mut;

const EXTENSIONS: [&[u8]; 2] = [b".htm\0", b".html\0"];
const SETTINGS: [(&[u8], &[u8]); 2] = [(b"\0", b"htmlfile\0"), (b"Content Type\0", b"text/html\0")];

unsafe fn installed(root: HANDLE, ext: &[u8]) -> bool {
    let mut key = null_mut();
    if RegOpenKeyExA(root, ext.as_ptr(), 0, 0x20019, &mut key) != 0 {
        return false;
    }
    let mut data = [0u8; 1024];
    let present = SETTINGS.iter().all(|(name, _)| {
        let mut size = data.len() as u32;
        RegQueryValueExA(
            key,
            name.as_ptr(),
            null_mut(),
            null_mut(),
            data.as_mut_ptr(),
            &mut size,
        ) == 0
    });
    RegCloseKey(key);
    present
}

unsafe fn repair(root: HANDLE) {
    if EXTENSIONS.iter().all(|ext| installed(root, ext)) {
        return;
    }
    for ext in EXTENSIONS {
        let mut key = null_mut();
        if RegCreateKeyExA(
            root,
            ext.as_ptr(),
            0,
            null_mut(),
            0,
            3,
            null_mut(),
            &mut key,
            null_mut(),
        ) != 0
        {
            continue;
        }
        for (name, value) in SETTINGS {
            let mut size = 0;
            let status = RegQueryValueExA(
                key,
                name.as_ptr(),
                null_mut(),
                null_mut(),
                null_mut(),
                &mut size,
            );
            if status == 2 || (status == 0 && name[0] == 0 && size <= 1) {
                RegSetValueExA(key, name.as_ptr(), 0, 1, value.as_ptr(), value.len() as u32);
            }
        }
        RegCloseKey(key);
    }
}

pub(super) unsafe extern "win64" fn ensure_settings() {
    repair(0x8000_0000usize as HANDLE);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advapi32::{RegDeleteTreeA, RegDeleteValueA};

    #[test]
    fn repair_rechecks_values_and_preserves_existing_associations() {
        unsafe {
            let user = 0x8000_0001usize as HANDLE;
            let path = b"PortTestsWebView176\0".as_ptr();
            let mut root = null_mut();
            assert_eq!(
                RegCreateKeyExA(
                    user,
                    path,
                    0,
                    null_mut(),
                    0,
                    0xf003f,
                    null_mut(),
                    &mut root,
                    null_mut()
                ),
                0
            );
            repair(root);
            assert!(EXTENSIONS.iter().all(|ext| installed(root, ext)));
            let mut key = null_mut();
            assert_eq!(
                RegOpenKeyExA(root, EXTENSIONS[0].as_ptr(), 0, 3, &mut key),
                0
            );
            let default = SETTINGS[0].0.as_ptr();
            assert_eq!(RegSetValueExA(key, default, 0, 1, b"\0".as_ptr(), 1), 0);
            repair(root);
            let mut size = 0;
            assert_eq!(
                RegQueryValueExA(key, default, null_mut(), null_mut(), null_mut(), &mut size),
                0
            );
            assert_eq!(size, 1);
            assert_eq!(RegDeleteValueA(key, SETTINGS[1].0.as_ptr()), 0);
            repair(root);
            assert_eq!(
                RegQueryValueExA(key, default, null_mut(), null_mut(), null_mut(), &mut size),
                0
            );
            assert_eq!(size, 9);
            assert!(installed(root, EXTENSIONS[0]));
            RegCloseKey(key);
            RegCloseKey(root);
            assert_eq!(RegDeleteTreeA(user, path), 0);
        }
    }
}
