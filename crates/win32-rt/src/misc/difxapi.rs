// Ported from Wine 11.23 dlls/difxapi/ (LGPL-2.1-or-later)
//! `difxapi.dll`: Driver Install Frameworks API (`DriverPackagePreinstallA/W`,
//! `DriverPackageInstallA/W`, `DriverPackageUninstallA/W`, `DriverPackageGetPathA/W`,
//! `DIFXAPISetLogCallbackA/W`, `SetDifxLogCallbackA/W`) with an in-memory DriverStore
//! tracking preinstalled/installed INF packages and synthesized DriverStore paths.

use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::{Mutex, OnceLock};

use crate::strings::{from_ansi_opt, from_wide_opt};
use crate::types::{err, BOOL, FALSE, LPCSTR, LPCWSTR, LPSTR, LPWSTR};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// Constants (difxapi.h)
// ---------------------------------------------------------------------------

pub const ERROR_DEPENDENT_APPLICATIONS_EXIST: u32 = 0xE000_0300;
pub const ERROR_NO_DEVICE_ID: u32 = 0xE000_0301;
pub const ERROR_DRIVER_PACKAGE_NOT_IN_STORE: u32 = 0xE000_0302;
pub const ERROR_MISSING_FILE: u32 = 0xE000_0303;
pub const ERROR_INVALID_CATALOG_DATA: u32 = 0xE000_0304;

pub const DRIVER_PACKAGE_REPAIR: u32 = 0x0000_0001;
pub const DRIVER_PACKAGE_SILENT: u32 = 0x0000_0002;
pub const DRIVER_PACKAGE_FORCE: u32 = 0x0000_0004;
pub const DRIVER_PACKAGE_ONLY_IF_DEVICE_PRESENT: u32 = 0x0000_0008;
pub const DRIVER_PACKAGE_LEGACY_MODE: u32 = 0x0000_0010;
pub const DRIVER_PACKAGE_DELETE_FILES: u32 = 0x0000_0020;

const ERROR_SUCCESS: u32 = 0;

// ---------------------------------------------------------------------------
// In-memory DriverStore & log callback state
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct DriverStoreEntry {
    store_path: String,
    installed: bool,
}

#[derive(Default)]
struct DifxState {
    /// Keyed by normalized lowercase INF path.
    packages: HashMap<String, DriverStoreEntry>,
    log_callback_va: usize,
    log_callback_ctx: usize,
    log_callback_wide: bool,
}

fn state() -> &'static Mutex<DifxState> {
    static S: OnceLock<Mutex<DifxState>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(DifxState::default()))
}

fn normalize_inf_key(inf: &str) -> String {
    inf.trim().replace('/', "\\").to_ascii_lowercase()
}

fn synthesize_store_path(inf: &str) -> String {
    let norm = inf.trim().replace('/', "\\");
    let filename = norm
        .rsplit('\\')
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or("driver.inf");
    // Deterministic FNV-1a 32-bit hash for stable DriverStore folder naming
    let mut h: u32 = 0x811C_9DC5;
    for b in norm.to_ascii_lowercase().bytes() {
        h ^= b as u32;
        h = h.wrapping_mul(0x0100_0193);
    }
    format!(
        "C:\\Windows\\System32\\DriverStore\\FileRepository\\{}_arm64_{h:08x}\\{filename}",
        filename.to_ascii_lowercase()
    )
}

fn preinstall_impl(inf: &str, _flags: u32) -> u32 {
    if inf.trim().is_empty() {
        return err::ERROR_INVALID_PARAMETER;
    }
    let key = normalize_inf_key(inf);
    let mut g = state().lock().unwrap_or_else(|e| e.into_inner());
    g.packages.entry(key).or_insert_with(|| DriverStoreEntry {
        store_path: synthesize_store_path(inf),
        installed: false,
    });
    ERROR_SUCCESS
}

fn install_impl(inf: &str, _flags: u32) -> u32 {
    if inf.trim().is_empty() {
        return err::ERROR_INVALID_PARAMETER;
    }
    let key = normalize_inf_key(inf);
    let mut g = state().lock().unwrap_or_else(|e| e.into_inner());
    let entry = g.packages.entry(key).or_insert_with(|| DriverStoreEntry {
        store_path: synthesize_store_path(inf),
        installed: true,
    });
    entry.installed = true;
    ERROR_SUCCESS
}

fn uninstall_impl(inf: &str, flags: u32) -> u32 {
    if inf.trim().is_empty() {
        return err::ERROR_INVALID_PARAMETER;
    }
    let key = normalize_inf_key(inf);
    let mut g = state().lock().unwrap_or_else(|e| e.into_inner());
    if flags & DRIVER_PACKAGE_DELETE_FILES != 0 {
        g.packages.remove(&key);
    } else if let Some(entry) = g.packages.get_mut(&key) {
        entry.installed = false;
    }
    ERROR_SUCCESS
}

fn lookup_store_path(inf: &str) -> Option<String> {
    let key = normalize_inf_key(inf);
    let g = state().lock().unwrap_or_else(|e| e.into_inner());
    g.packages.get(&key).map(|e| e.store_path.clone())
}

// ---------------------------------------------------------------------------
// Exported Win64 functions
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn DriverPackagePreinstallA(inf: LPCSTR, flags: u32) -> u32 {
    let Some(s) = from_ansi_opt(inf) else {
        return err::ERROR_INVALID_PARAMETER;
    };
    preinstall_impl(&s, flags)
}

pub unsafe extern "win64" fn DriverPackagePreinstallW(inf: LPCWSTR, flags: u32) -> u32 {
    let Some(s) = from_wide_opt(inf) else {
        return err::ERROR_INVALID_PARAMETER;
    };
    preinstall_impl(&s, flags)
}

pub unsafe extern "win64" fn DriverPackageInstallA(
    inf: LPCSTR,
    flags: u32,
    _info: *const c_void,
    reboot: *mut BOOL,
) -> u32 {
    if !reboot.is_null() {
        std::ptr::write_unaligned(reboot, FALSE);
    }
    let Some(s) = from_ansi_opt(inf) else {
        return err::ERROR_INVALID_PARAMETER;
    };
    install_impl(&s, flags)
}

pub unsafe extern "win64" fn DriverPackageInstallW(
    inf: LPCWSTR,
    flags: u32,
    _info: *const c_void,
    reboot: *mut BOOL,
) -> u32 {
    if !reboot.is_null() {
        std::ptr::write_unaligned(reboot, FALSE);
    }
    let Some(s) = from_wide_opt(inf) else {
        return err::ERROR_INVALID_PARAMETER;
    };
    install_impl(&s, flags)
}

pub unsafe extern "win64" fn DriverPackageUninstallA(
    inf: LPCSTR,
    flags: u32,
    _info: *const c_void,
    reboot: *mut BOOL,
) -> u32 {
    if !reboot.is_null() {
        std::ptr::write_unaligned(reboot, FALSE);
    }
    let Some(s) = from_ansi_opt(inf) else {
        return err::ERROR_INVALID_PARAMETER;
    };
    uninstall_impl(&s, flags)
}

pub unsafe extern "win64" fn DriverPackageUninstallW(
    inf: LPCWSTR,
    flags: u32,
    _info: *const c_void,
    reboot: *mut BOOL,
) -> u32 {
    if !reboot.is_null() {
        std::ptr::write_unaligned(reboot, FALSE);
    }
    let Some(s) = from_wide_opt(inf) else {
        return err::ERROR_INVALID_PARAMETER;
    };
    uninstall_impl(&s, flags)
}

pub unsafe extern "win64" fn DriverPackageGetPathA(
    inf: LPCSTR,
    dest: LPSTR,
    count: *mut u32,
) -> u32 {
    if count.is_null() {
        return err::ERROR_INVALID_PARAMETER;
    }
    let Some(s) = from_ansi_opt(inf) else {
        return err::ERROR_INVALID_PARAMETER;
    };
    if s.trim().is_empty() {
        return err::ERROR_INVALID_PARAMETER;
    }
    let Some(store_path) = lookup_store_path(&s) else {
        return ERROR_DRIVER_PACKAGE_NOT_IN_STORE;
    };
    let mut bytes = store_path.into_bytes();
    bytes.push(0);
    let needed = bytes.len() as u32;
    let cap = std::ptr::read_unaligned(count);
    std::ptr::write_unaligned(count, needed);
    if dest.is_null() || cap < needed {
        return err::ERROR_INSUFFICIENT_BUFFER;
    }
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), dest as *mut u8, bytes.len());
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn DriverPackageGetPathW(
    inf: LPCWSTR,
    dest: LPWSTR,
    count: *mut u32,
) -> u32 {
    if count.is_null() {
        return err::ERROR_INVALID_PARAMETER;
    }
    let Some(s) = from_wide_opt(inf) else {
        return err::ERROR_INVALID_PARAMETER;
    };
    if s.trim().is_empty() {
        return err::ERROR_INVALID_PARAMETER;
    }
    let Some(store_path) = lookup_store_path(&s) else {
        return ERROR_DRIVER_PACKAGE_NOT_IN_STORE;
    };
    let mut wide: Vec<u16> = store_path.encode_utf16().collect();
    wide.push(0);
    let needed = wide.len() as u32;
    let cap = std::ptr::read_unaligned(count);
    std::ptr::write_unaligned(count, needed);
    if dest.is_null() || cap < needed {
        return err::ERROR_INSUFFICIENT_BUFFER;
    }
    std::ptr::copy_nonoverlapping(
        wide.as_ptr() as *const u8,
        dest as *mut u8,
        wide.len() * 2,
    );
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn DIFXAPISetLogCallbackA(cb: *const c_void, ctx: *mut c_void) {
    let mut g = state().lock().unwrap_or_else(|e| e.into_inner());
    g.log_callback_va = cb as usize;
    g.log_callback_ctx = ctx as usize;
    g.log_callback_wide = false;
}

pub unsafe extern "win64" fn DIFXAPISetLogCallbackW(cb: *const c_void, ctx: *mut c_void) {
    let mut g = state().lock().unwrap_or_else(|e| e.into_inner());
    g.log_callback_va = cb as usize;
    g.log_callback_ctx = ctx as usize;
    g.log_callback_wide = true;
}

pub unsafe extern "win64" fn SetDifxLogCallbackA(cb: *const c_void, ctx: *mut c_void) {
    DIFXAPISetLogCallbackA(cb, ctx);
}

pub unsafe extern "win64" fn SetDifxLogCallbackW(cb: *const c_void, ctx: *mut c_void) {
    DIFXAPISetLogCallbackW(cb, ctx);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::to_wide_z;
    use crate::types::TRUE;

    #[test]
    fn difxapi_preinstall_get_path_install_uninstall_w() {
        unsafe {
            let inf = to_wide_z("C:\\Drivers\\PortFactoryTest\\sample_w.inf");

            // Not in store initially
            let mut cnt = 0u32;
            assert_eq!(
                DriverPackageGetPathW(inf.as_ptr(), std::ptr::null_mut(), &mut cnt),
                ERROR_DRIVER_PACKAGE_NOT_IN_STORE
            );

            // Preinstall
            assert_eq!(DriverPackagePreinstallW(inf.as_ptr(), 0), ERROR_SUCCESS);

            // Query required size
            cnt = 0;
            assert_eq!(
                DriverPackageGetPathW(inf.as_ptr(), std::ptr::null_mut(), &mut cnt),
                err::ERROR_INSUFFICIENT_BUFFER
            );
            assert!(cnt > 10);

            // Fetch full DriverStore path
            let mut buf = vec![0u16; cnt as usize];
            assert_eq!(
                DriverPackageGetPathW(inf.as_ptr(), buf.as_mut_ptr(), &mut cnt),
                ERROR_SUCCESS
            );
            let got = from_wide_opt(buf.as_ptr()).unwrap();
            assert!(got.contains("DriverStore\\FileRepository"));
            assert!(got.ends_with("sample_w.inf"));

            // Install & verify reboot = FALSE
            let mut reboot: BOOL = TRUE;
            assert_eq!(
                DriverPackageInstallW(
                    inf.as_ptr(),
                    DRIVER_PACKAGE_SILENT,
                    std::ptr::null(),
                    &mut reboot
                ),
                ERROR_SUCCESS
            );
            assert_eq!(reboot, FALSE);

            // Uninstall with DELETE_FILES removes from DriverStore
            reboot = TRUE;
            assert_eq!(
                DriverPackageUninstallW(
                    inf.as_ptr(),
                    DRIVER_PACKAGE_DELETE_FILES,
                    std::ptr::null(),
                    &mut reboot
                ),
                ERROR_SUCCESS
            );
            assert_eq!(reboot, FALSE);

            assert_eq!(
                DriverPackageGetPathW(inf.as_ptr(), std::ptr::null_mut(), &mut cnt),
                ERROR_DRIVER_PACKAGE_NOT_IN_STORE
            );
        }
    }

    #[test]
    fn difxapi_ansi_and_callbacks_and_validation() {
        unsafe {
            assert_eq!(DriverPackagePreinstallA(std::ptr::null(), 0), err::ERROR_INVALID_PARAMETER);
            assert_eq!(
                DriverPackageGetPathA(std::ptr::null(), std::ptr::null_mut(), std::ptr::null_mut()),
                err::ERROR_INVALID_PARAMETER
            );

            let inf_a = b"C:\\Drivers\\PortFactoryTest\\sample_a.inf\0";
            let mut reboot: BOOL = TRUE;
            assert_eq!(
                DriverPackageInstallA(
                    inf_a.as_ptr() as LPCSTR,
                    DRIVER_PACKAGE_FORCE,
                    std::ptr::null(),
                    &mut reboot
                ),
                ERROR_SUCCESS
            );
            assert_eq!(reboot, FALSE);

            let mut cnt = 0u32;
            assert_eq!(
                DriverPackageGetPathA(
                    inf_a.as_ptr() as LPCSTR,
                    std::ptr::null_mut(),
                    &mut cnt
                ),
                err::ERROR_INSUFFICIENT_BUFFER
            );
            let mut buf = vec![0u8; cnt as usize];
            assert_eq!(
                DriverPackageGetPathA(
                    inf_a.as_ptr() as LPCSTR,
                    buf.as_mut_ptr() as LPSTR,
                    &mut cnt
                ),
                ERROR_SUCCESS
            );
            let got = from_ansi_opt(buf.as_ptr() as LPCSTR).unwrap();
            assert!(got.ends_with("sample_a.inf"));

            // Log callback setters roundtrip cleanly
            DIFXAPISetLogCallbackW(0x1234usize as *const c_void, 0x5678usize as *mut c_void);
            {
                let g = state().lock().unwrap_or_else(|e| e.into_inner());
                assert_eq!(g.log_callback_va, 0x1234);
                assert_eq!(g.log_callback_ctx, 0x5678);
                assert!(g.log_callback_wide);
            }
            SetDifxLogCallbackA(std::ptr::null(), std::ptr::null_mut());
            {
                let g = state().lock().unwrap_or_else(|e| e.into_inner());
                assert_eq!(g.log_callback_va, 0);
                assert!(!g.log_callback_wide);
            }

            // Cleanup
            assert_eq!(
                DriverPackageUninstallA(
                    inf_a.as_ptr() as LPCSTR,
                    DRIVER_PACKAGE_DELETE_FILES,
                    std::ptr::null(),
                    &mut reboot
                ),
                ERROR_SUCCESS
            );
        }
    }
}
