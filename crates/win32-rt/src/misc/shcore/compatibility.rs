//! SHCore 10.0.26100.863 x64, matched symbols. #192 (RVA 213b0) takes
//! a mode index. The registry pass at 21548 checks the application key,
//! then its direct children; table 9d1f0 associates value names with modes.
//! #280 (2b910) takes a window, path, security attributes and UI flag.

use crate::advapi32 as reg;
use crate::kernel32::{memory, module};
use crate::misc::shell32;
use crate::strings::to_wide_z;
use crate::types::{BOOL, HANDLE, HWND, LPCWSTR};
use std::ffi::c_void;
use std::ptr::null_mut;

const APPLICATIONS: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\ShellCompatibility\Applications";
const MODES: [&str; 25] = [
    "CONTEXTMENU", "DOCOBJECT", "WIN95DEFVIEW", "MYCOMPUTERFIRST",
    "OLDREGITEMGDN", "STATICJUMPLISTSIZE", "LOADCOLUMNHANDLER", "ANSI",
    "STRIPFOLDERBIT", "WIN95SHLEXEC", "STAROFFICE5PRINTER", "NOVALIDATEFSIDS",
    "FORCELIBRARYPARSE", "WIN95BINDTOOBJECT", "IGNOREENUMRESET", "NOTHREADUSECHECKS",
    "ANSIDISPLAYNAMES", "FILEOPENBOGUSCTRLID", "FORCELFNIDLIST", "APPISOFFICE",
    "RETURNALLATTRIBS", "NODEFVIEWMSGPUMP", "RETURNNONURLSASURLS", "IGNOREDEFAULTTOKEN",
    "COINITIALIZE_COMPAREIDS",
];

unsafe fn has_value(key: HANDLE, name: &str) -> bool {
    let mut size = 0;
    reg::RegQueryValueExW(key, to_wide_z(name).as_ptr(), null_mut(), null_mut(), null_mut(), &mut size) == 0
}

// Skip conditional rules until their version and sibling-file checks can
// be applied. A present flag is enabled regardless of its DWORD contents.
unsafe fn enabled(key: HANDLE, name: &str) -> bool {
    has_value(key, name) && !has_value(key, "RequiredFile") && !has_value(key, "Version")
}

unsafe fn app_mode(root: HANDLE, image: &str, mode: u32) -> bool {
    let Some(name) = mode.checked_sub(1).and_then(|i| MODES.get(i as usize)) else {
        return false;
    };
    let base = image.rsplit(['\\', '/']).next().unwrap_or_default();
    if base.is_empty() { return false; }
    let path = to_wide_z(&format!("{APPLICATIONS}\\{base}"));
    let mut key = null_mut();
    if reg::RegOpenKeyExW(root, path.as_ptr(), 0, 9, &mut key) != 0 { return false; }
    let mut found = enabled(key, name);
    for index in 0..4096 {
        if found { break; }
        let mut sub = [0u16; 260];
        let mut n = sub.len() as u32;
        if reg::RegEnumKeyExW(key, index, sub.as_mut_ptr(), &mut n, null_mut(), null_mut(), null_mut(), null_mut()) != 0 {
            break;
        }
        let mut child = null_mut();
        if reg::RegOpenKeyExW(key, sub.as_ptr(), 0, 1, &mut child) == 0 {
            found = enabled(child, name);
            reg::RegCloseKey(child);
        }
    }
    reg::RegCloseKey(key);
    found
}

pub(super) unsafe extern "win64" fn IsAppCompatModeEnabled(mode: u32) -> BOOL {
    let mut image = [0u16; 128];
    let n = module::GetModuleFileNameW(null_mut(), image.as_mut_ptr(), image.len() as u32) as usize;
    if n == 0 || n >= image.len() { return 0; }
    let path = String::from_utf16_lossy(&image[..n]);
    app_mode(0x8000_0002usize as HANDLE, &path, mode) as BOOL
}

pub(super) unsafe extern "win64" fn create_directory_helper(
    hwnd: HWND, path: LPCWSTR, security: *mut c_void, ui: BOOL,
) -> i32 {
    if !security.is_null() || ui != 0 || !hwnd.is_null() {
        return 50; // ERROR_NOT_SUPPORTED: no interactive retry or custom ACL.
    }
    let Ok(text) = memory::read_terminated_text(path as usize, true, 32768) else {
        return 87;
    };
    let wide = to_wide_z(&text);
    if shell32::PathIsRelativeW(wide.as_ptr()) != 0 {
        crate::teb::set_last_error(161);
        return 161;
    }
    if !text.as_bytes().get(1..3).is_some_and(|s| s == b":\\" || s == b":/")
        || !text.as_bytes()[0].is_ascii_alphabetic()
    {
        return 50;
    }
    shell32::SHCreateDirectoryExW(hwnd, wide.as_ptr(), security)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn per_image_mode_uses_presence_and_checks_conditions() {
        unsafe {
            let user = 0x8000_0001usize as HANDLE;
            let image = format!("shcore-{}-compat.exe", std::process::id());
            let path = to_wide_z(&format!("{APPLICATIONS}\\{image}"));
            let mut key = null_mut();
            let mut disposition = 0;
            assert_eq!(reg::RegCreateKeyExW(user, path.as_ptr(), 0, null_mut(), 0, 0x2001f, null_mut(), &mut key, &mut disposition), 0);
            assert_eq!(disposition, 1);
            for field in ["WIN95DEFVIEW", "RequiredFile"] {
                assert_eq!(reg::RegSetValueExW(key, to_wide_z(field).as_ptr(), 0, 4, [0u8;4].as_ptr(), 4), 0);
                assert_eq!(app_mode(user, &image, 3), field == "WIN95DEFVIEW");
                assert!(!app_mode(user, &image, 2));
                assert!(!app_mode(user, &image, u32::MAX));
            }
            reg::RegCloseKey(key);
            assert_eq!(reg::RegDeleteKeyW(user, path.as_ptr()), 0);
        }
    }
}
