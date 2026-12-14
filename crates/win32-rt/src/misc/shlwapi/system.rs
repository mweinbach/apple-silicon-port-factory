//! Registry, INI, loader and shell version helpers adapted from Wine 12.0-rc2.
//! dlls/shlwapi/{reg,shlwapi_main,ordinal}.c, Copyright 1997–1998 Marcus
//! Meissner, 1998 Juergen Schmied, 2001 Guy Albertelli, 2001–2003 Jon Griffiths.
//! libs/winecrt0/dll_version.c, Copyright 2025 Alexandre Julliard.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use crate::advapi32 as reg;
use crate::kernel32::{module, profile};
use crate::misc::shcore;
use crate::misc::shell32::{accessible, checked_units};
use crate::strings::to_wide_z;
use crate::types::*;
use std::ptr::{null, null_mut};

// The builtin PE images have no VS_VERSION_INFO. Use the same versions
// Wine generates in dlls/{shlwapi,shell32}/Makefile.in. The two-struct
// forms differ at cbSize 20 / 32 (including the Win64 u64 alignment).
pub(in crate::misc) unsafe fn write_dll_version(info: *mut u8, build: u16, patch: u16) -> HRESULT {
    if !accessible(info, 4, false) {
        return E_INVALIDARG;
    }
    let size = info.cast::<u32>().read_unaligned();
    if !matches!(size, 20 | 32) || !accessible(info, size as usize, true) {
        return E_INVALIDARG;
    }
    info.add(4)
        .cast::<[u32; 4]>()
        .write_unaligned([6, 0, build.into(), 2]);
    if size == 32 {
        info.add(20).cast::<u32>().write_unaligned(0);
        let version = (6_u64 << 48) | (u64::from(build) << 16) | u64::from(patch);
        info.add(24).cast::<u64>().write_unaligned(version);
    }
    S_OK
}

pub unsafe extern "win64" fn DllGetVersion(info: *mut u8) -> HRESULT {
    write_dll_version(info, 2800, 1692)
}

const HKLM: HANDLE = 0x8000_0002usize as HANDLE;

unsafe fn update_browser_value(key: HANDLE, integrated: bool) {
    let name = b"IntegratedBrowser\0".as_ptr();
    let mut value = 0_u32;
    let mut size = 4;
    let status = reg::RegQueryValueExA(
        key,
        name,
        null_mut(),
        null_mut(),
        (&mut value as *mut u32).cast(),
        &mut size,
    );
    if status == 0 && !integrated {
        reg::RegDeleteValueA(key, name);
    } else if status == err::ERROR_FILE_NOT_FOUND && integrated {
        reg::RegSetValueExA(key, name, 0, 4, 1u32.to_le_bytes().as_ptr(), 4);
    }
}

pub unsafe extern "win64" fn WhichPlatform() -> u32 {
    // Wine asks whether SHELL32 exports DllGetVersion. Resolve the builtin
    // without re-entering the module loader from a process attach callback.
    static PLATFORM: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
    *PLATFORM.get_or_init(|| {
        let integrated = crate::lookup("shell32.dll", "DllGetVersion").is_some();
        let mut key = null_mut();
        let sub = b"Software\\Microsoft\\Internet Explorer\0".as_ptr();
        if reg::RegOpenKeyExA(HKLM, sub, 0, 0xf003f, &mut key) == 0 {
            update_browser_value(key, integrated);
            reg::RegCloseKey(key);
        }
        if integrated {
            2
        } else {
            1
        }
    })
}

pub unsafe extern "win64" fn SHDeleteOrphanKeyW(key: HANDLE, name: LPCWSTR) -> u32 {
    // Unlike SHDeleteEmptyKey, keep a leaf containing even a default value.
    // A non-orphan is a successful query with no deletion.
    const KEY_READ: u32 = 0x20019;
    let mut units = match checked_units(name, 32768) {
        Ok(units) if !units.is_empty() && units.len() < 32768 => units,
        Ok(_) => return err::ERROR_INVALID_PARAMETER,
        Err(code) => return code,
    };
    units.push(0);
    let name = units.as_ptr();
    let mut child = null_mut();
    let status = reg::RegOpenKeyExW(key, name, 0, KEY_READ, &mut child);
    if status != 0 {
        return status;
    }
    let (mut subkeys, mut values) = (0, 0);
    let status = shcore::SHQueryInfoKeyW(child, &mut subkeys, null_mut(), &mut values, null_mut());
    let result = if status == 0 && subkeys == 0 && values == 0 {
        reg::RegDeleteKeyW(key, name)
    } else {
        status as u32
    };
    reg::RegCloseKey(child);
    result
}

pub unsafe extern "win64" fn SHDeleteOrphanKeyA(key: HANDLE, name: LPCSTR) -> u32 {
    let bytes = match checked_units(name, 32768) {
        Ok(bytes) if bytes.len() < 32768 => bytes,
        Ok(_) => return err::ERROR_INVALID_PARAMETER,
        Err(code) => return code,
    };
    let Ok(name) = String::from_utf8(bytes) else {
        return err::ERROR_NO_UNICODE_TRANSLATION;
    };
    SHDeleteOrphanKeyW(key, to_wide_z(&name).as_ptr())
}

const SM_CLEANBOOT: i32 = 67;

pub(in crate::misc) unsafe extern "win64" fn SHGetValueGoodBootW(
    key: HANDLE,
    sub: LPCWSTR,
    name: LPCWSTR,
    ty: *mut u32,
    data: LPVOID,
    bytes: *mut u32,
) -> u32 {
    if crate::user32::misc::GetSystemMetrics(SM_CLEANBOOT) != 0 {
        return err::ERROR_INVALID_FUNCTION;
    }
    shcore::SHGetValueW(key, sub, name, ty, data, bytes)
}

pub(in crate::misc) unsafe extern "win64" fn SHGetValueGoodBootA(
    key: HANDLE,
    sub: LPCSTR,
    name: LPCSTR,
    ty: *mut u32,
    data: LPVOID,
    bytes: *mut u32,
) -> u32 {
    if crate::user32::misc::GetSystemMetrics(SM_CLEANBOOT) != 0 {
        return err::ERROR_INVALID_FUNCTION;
    }
    shcore::SHGetValueA(key, sub, name, ty, data, bytes)
}

pub(in crate::misc) unsafe extern "win64" fn SHGetIniStringW(
    section: LPCWSTR,
    key: LPCWSTR,
    out: LPWSTR,
    size: u32,
    file: LPCWSTR,
) -> u32 {
    if size == 0 || !accessible(out, 1, true) {
        return 0;
    }
    // Profile enumeration can produce a MULTI_SZ. Only the first element
    // belongs to the caller. Grow with the data, not an untrusted capacity.
    let multi = section.is_null() || key.is_null();
    let mut cap = size.min(256);
    let mut buf = Vec::<u16>::new();
    loop {
        if buf.try_reserve_exact(cap as usize - buf.len()).is_err() {
            out.write_unaligned(0);
            return 0;
        }
        buf.resize(cap as usize, 0);
        let read =
            profile::GetPrivateProfileStringW(section, key, null(), buf.as_mut_ptr(), cap, file)
                .min(cap - 1);
        let first = buf[..read as usize].iter().position(|&x| x == 0);
        let clipped = cap.saturating_sub(if multi { 2 } else { 1 });
        if first.is_none() && read >= clipped && cap < size {
            cap = cap.saturating_mul(2).min(size);
            continue;
        }
        let len = first.unwrap_or(read as usize);
        if !accessible(out, len + 1, true) {
            out.write_unaligned(0);
            return 0;
        }
        std::ptr::copy_nonoverlapping(buf.as_ptr().cast::<u8>(), out.cast::<u8>(), len * 2);
        out.add(len).write_unaligned(0);
        return len as u32;
    }
}

const MODULE_CAP: usize = 2 * 260;

fn sibling_path<T: Copy + Eq + From<u8>>(file: &[T], name: &[T]) -> Option<Vec<T>> {
    let end = file.iter().rposition(|&v| v == T::from(b'\\'))? + 1;
    if name.is_empty() || end.checked_add(name.len())? >= MODULE_CAP {
        return None;
    }
    let mut path = file[..end].to_vec();
    path.extend_from_slice(name);
    path.push(0.into());
    Some(path)
}

// Windows SHLWAPI #429–431 manage one record per successful satellite load.
// See Geoff Chappell's MLSetMLHInstance / MLClearMLHInstance documentation.
// The 32-bit argument of Wine's #431 placeholder would truncate Win64 handles.
static SATELLITES: std::sync::Mutex<Vec<(usize, u16)>> = std::sync::Mutex::new(Vec::new());

pub(super) unsafe extern "win64" fn MLIsMLHInstance(instance: HINSTANCE) -> BOOL {
    SATELLITES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .any(|&(module, _)| module == instance as usize) as BOOL
}

pub(super) unsafe extern "win64" fn MLSetMLHInstance(instance: HINSTANCE, lang: u16) -> HRESULT {
    let mut records = SATELLITES.lock().unwrap_or_else(|e| e.into_inner());
    if instance.is_null() || records.try_reserve(1).is_err() {
        return E_OUTOFMEMORY;
    }
    records.push((instance as usize, lang));
    S_OK
}

pub(super) unsafe extern "win64" fn MLClearMLHInstance(instance: HINSTANCE) -> HRESULT {
    let mut records = SATELLITES.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(index) = records
        .iter()
        .position(|&(module, _)| module == instance as usize)
    {
        records.remove(index);
    }
    S_OK
}

pub(super) unsafe extern "win64" fn MLFreeLibrary(module: HMODULE) -> BOOL {
    MLClearMLHInstance(module);
    module::FreeLibrary(module)
}

unsafe fn record_sibling(module: HMODULE) -> HMODULE {
    if !module.is_null() {
        // The module-relative fallback uses the system's UI language.
        let lang = crate::kernel32::string::GetSystemDefaultUILanguage();
        if MLSetMLHInstance(module, lang) < 0 {
            log::warn!("MLLoadLibrary: out of memory recording module language");
        }
    }
    module
}

// As in Wine's ordinal.c, the requested library is relative to the
// supplied module's directory. Locale-specific substitutions are not made.
pub unsafe extern "win64" fn MLLoadLibraryW(
    name: LPCWSTR,
    base: HMODULE,
    _cross_code_page: u32,
) -> HMODULE {
    if name.is_null() {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return null_mut();
    }
    if crate::try_loader().is_none() {
        crate::teb::set_last_error(err::ERROR_MOD_NOT_FOUND);
        return null_mut();
    }
    let mut file = [0u16; MODULE_CAP];
    let len = module::GetModuleFileNameW(base, file.as_mut_ptr(), MODULE_CAP as u32) as usize;
    if len == 0 || len >= MODULE_CAP {
        return null_mut();
    }
    let Ok(name) = checked_units(name, MODULE_CAP) else {
        crate::teb::set_last_error(err::ERROR_INVALID_NAME);
        return null_mut();
    };
    let Some(path) = sibling_path(&file[..len], &name) else {
        crate::teb::set_last_error(err::ERROR_INVALID_NAME);
        return null_mut();
    };
    record_sibling(module::LoadLibraryW(path.as_ptr()))
}

pub unsafe extern "win64" fn MLLoadLibraryA(
    name: LPCSTR,
    base: HMODULE,
    _cross_code_page: u32,
) -> HMODULE {
    if name.is_null() {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return null_mut();
    }
    if crate::try_loader().is_none() {
        crate::teb::set_last_error(err::ERROR_MOD_NOT_FOUND);
        return null_mut();
    }
    let mut file = [0u8; MODULE_CAP];
    let len = module::GetModuleFileNameA(base, file.as_mut_ptr(), MODULE_CAP as u32) as usize;
    if len == 0 || len >= MODULE_CAP {
        return null_mut();
    }
    let Ok(name) = checked_units(name, MODULE_CAP) else {
        crate::teb::set_last_error(err::ERROR_INVALID_NAME);
        return null_mut();
    };
    let Some(path) = sibling_path(&file[..len], &name) else {
        crate::teb::set_last_error(err::ERROR_INVALID_NAME);
        return null_mut();
    };
    record_sibling(module::LoadLibraryA(path.as_ptr()))
}

// The SDK only defines ILMM_IE4 (0), and specifies FALSE on Windows XP.
// The legacy inclusive 16 MiB cutoff is also used by ReactOS shlwapi_main.c.
fn low_memory(kind: u32, version: u32, total: u64) -> BOOL {
    (kind == 0 && version & 0xffff != 0x0105 && (1..=16 * 1024 * 1024).contains(&total)) as BOOL
}

pub unsafe extern "win64" fn SHIsLowMemoryMachine(kind: u32) -> BOOL {
    use crate::kernel32::sysinfo;
    if kind != 0 {
        return FALSE;
    }
    let mut status: sysinfo::MEMORYSTATUSEX = std::mem::zeroed();
    status.dwLength = size_of::<sysinfo::MEMORYSTATUSEX>() as u32;
    if sysinfo::GlobalMemoryStatusEx(&mut status) == FALSE {
        return FALSE;
    }
    low_memory(kind, sysinfo::GetVersion(), status.ullTotalPhys)
}

// Wine's reg.c observes a file-dependent key under TemplateRegistry, and
// ReactOS zonechk.c describes the local-machine zone check. Refuse invalid
// and nonlocal files before consulting the VFS. Do not create a trust entry
// without a compatible digest and a proven interpretation of the BOOL.
pub unsafe extern "win64" fn SHRegisterValidateTemplate(filename: LPCWSTR, mode: BOOL) -> HRESULT {
    const ACCESS_DENIED: HRESULT = 0x8007_0005u32 as i32;
    let mut name = match checked_units(filename, 32768) {
        Ok(units) if !units.is_empty() && units.len() < 32768 => units,
        _ => return E_INVALIDARG,
    };
    let Ok(path) = String::from_utf16(&name) else {
        return E_INVALIDARG;
    };
    name.push(0);
    let manager = match super::zones::security_manager(null_mut()) {
        Ok(manager) => manager,
        Err(_) => return ACCESS_DENIED,
    };
    let mut zone = u32::MAX;
    let hr = crate::com::com_call_slot(
        manager.as_ptr(),
        5,
        name.as_ptr() as u64,
        (&raw mut zone) as u64,
        0,
    );
    if hr != S_OK || zone != 0 {
        return ACCESS_DENIED;
    }
    let host = match crate::misc::shell32::checked_host(&path, false) {
        Ok(host) => host,
        Err(code) => return (0x8007_0000 | (code & 0xffff)) as HRESULT,
    };
    match host.symlink_metadata() {
        Ok(meta) if meta.is_file() => {}
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return 0x8007_0002u32 as HRESULT,
        _ => return ACCESS_DENIED,
    }
    if let Err(err) = std::fs::File::open(&host) {
        return if err.kind() == std::io::ErrorKind::NotFound {
            0x8007_0002u32 as HRESULT
        } else {
            ACCESS_DENIED
        };
    }
    log::warn!(
        "shlwapi!SHRegisterValidateTemplate({path:?}, mode={mode:#x}): TemplateRegistry lacks a verified template digest contract"
    );
    E_NOTIMPL
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shell_low_memory_and_template_checks() {
        const LIMIT: u64 = 16 * 1024 * 1024;
        assert_eq!(low_memory(0, 4, LIMIT), TRUE);
        assert_eq!(low_memory(0, 4, LIMIT + 1), FALSE);
        assert_eq!(low_memory(0, 0x0105, LIMIT), FALSE);
        assert_eq!(low_memory(1, 4, LIMIT), FALSE);
        unsafe {
            assert_eq!(SHIsLowMemoryMachine(u32::MAX), FALSE);
            assert_eq!(SHRegisterValidateTemplate(null(), TRUE), E_INVALIDARG);
            assert_eq!(
                SHRegisterValidateTemplate([0u16].as_ptr(), FALSE),
                E_INVALIDARG
            );
            let remote = to_wide_z("https://example.invalid/template");
            assert_eq!(
                SHRegisterValidateTemplate(remote.as_ptr(), FALSE),
                0x8007_0005u32 as HRESULT
            );
            let dir =
                std::env::temp_dir().join(format!("port-shell-template-{}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            let file_path = dir.join("folder.htt");
            std::fs::write(&file_path, b"<html></html>").unwrap();
            let _mount = crate::path::tests::scoped_mount_for_test(r"Q:\ShellTpl", &dir);
            let missing = to_wide_z(r"Q:\ShellTpl\missing.htt");
            assert_eq!(
                SHRegisterValidateTemplate(missing.as_ptr(), TRUE),
                0x8007_0002u32 as HRESULT
            );
            let folder = to_wide_z(r"Q:\ShellTpl");
            assert_eq!(
                SHRegisterValidateTemplate(folder.as_ptr(), TRUE),
                0x8007_0005u32 as HRESULT
            );
            let existing = to_wide_z(r"Q:\ShellTpl\folder.htt");
            assert_eq!(SHRegisterValidateTemplate(existing.as_ptr(), TRUE), E_NOTIMPL);
            let _ = std::fs::remove_file(&file_path);
            let _ = std::fs::remove_dir(&dir);
        }
    }

    #[test]
    fn satellite_records_keep_full_handles_and_balance_each_load() {
        unsafe {
            let a = 0x1111_2233_4455usize as HINSTANCE;
            let b = 0x2222_2233_4455usize as HINSTANCE;
            assert_eq!(MLSetMLHInstance(null_mut(), 0x409), E_OUTOFMEMORY);
            assert_eq!(MLIsMLHInstance(null_mut()), FALSE);
            assert_eq!(MLSetMLHInstance(a, 0x409), S_OK);
            assert_eq!(MLSetMLHInstance(a, 0x411), S_OK);
            assert_eq!(MLIsMLHInstance(a), TRUE);
            assert_eq!(MLIsMLHInstance(b), FALSE);
            assert_eq!(MLClearMLHInstance(b), S_OK);
            assert_eq!(MLClearMLHInstance(a), S_OK);
            assert_eq!(MLIsMLHInstance(a), TRUE);
            assert_eq!(MLClearMLHInstance(a), S_OK);
            assert_eq!(MLIsMLHInstance(a), FALSE);
            assert_eq!(MLClearMLHInstance(a), S_OK);
        }
    }

    #[test]
    fn shell_dll_versions_are_unaligned_and_size_specific() {
        for (dll, target, build, patch) in [
            (
                "shlwapi.dll",
                DllGetVersion as *const (),
                2800_u32,
                1692_u64,
            ),
            (
                "shell32.dll",
                crate::misc::shell32::DllGetVersion as *const (),
                2900,
                6242,
            ),
        ] {
            assert_eq!(crate::lookup(dll, "DllGetVersion"), Some(target));
            unsafe {
                let call: unsafe extern "win64" fn(*mut u8) -> HRESULT =
                    std::mem::transmute(target);
                assert_eq!(call(null_mut()), E_INVALIDARG);
                for size in [20, 32, 28] {
                    let mut packed = [0xa5; 35];
                    let p = packed.as_mut_ptr().add(1);
                    p.cast::<u32>().write_unaligned(size);
                    if size == 28 {
                        assert_eq!(call(p), E_INVALIDARG);
                        assert!(packed[5..].iter().all(|&x| x == 0xa5));
                        continue;
                    }
                    assert_eq!(call(p), S_OK);
                    assert_eq!(
                        p.add(4).cast::<[u32; 4]>().read_unaligned(),
                        [6, 0, build, 2]
                    );
                    if size == 32 {
                        assert_eq!(p.add(20).cast::<u32>().read_unaligned(), 0);
                        assert_eq!(
                            p.add(24).cast::<u64>().read_unaligned(),
                            (6u64 << 48) | ((build as u64) << 16) | patch
                        );
                    }
                    assert_eq!(packed[0], 0xa5);
                    assert!(packed[size as usize + 1..].iter().all(|&x| x == 0xa5));
                }
            }
        }
    }

    #[test]
    fn ini_ordinals_use_only_first_element_and_bound_private_storage() {
        let dir = std::env::temp_dir().join(format!("port-shell-ini-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let _mount = crate::path::tests::scoped_mount_for_test(r"Q:\ShellIni", &dir);
        let file = to_wide_z(r"Q:\ShellIni\test.ini");
        let section = to_wide_z("Shell");
        let key = to_wide_z("first");
        let long = to_wide_z(&"z".repeat(490));
        unsafe {
            let read: unsafe extern "win64" fn(LPCWSTR, LPCWSTR, LPWSTR, u32, LPCWSTR) -> u32 =
                std::mem::transmute(crate::lookup_ordinal("shlwapi.dll", 294).unwrap());
            let write: unsafe extern "win64" fn(LPCWSTR, LPCWSTR, LPCWSTR, LPCWSTR) -> BOOL =
                std::mem::transmute(crate::lookup_ordinal("shlwapi.dll", 295).unwrap());
            assert_eq!(
                write(section.as_ptr(), key.as_ptr(), long.as_ptr(), file.as_ptr()),
                TRUE
            );
            assert_eq!(
                write(
                    section.as_ptr(),
                    to_wide_z("second").as_ptr(),
                    to_wide_z("b").as_ptr(),
                    file.as_ptr()
                ),
                TRUE
            );
            let mut bytes = [0xa5u8; 1024];
            let out = bytes.as_mut_ptr().add(1).cast::<u16>();
            assert_eq!(
                read(section.as_ptr(), key.as_ptr(), out, 0, file.as_ptr()),
                0
            );
            assert_eq!(bytes[1], 0xa5);
            assert_eq!(
                read(section.as_ptr(), key.as_ptr(), out, 1, file.as_ptr()),
                0
            );
            assert_eq!(&bytes[..4], &[0xa5, 0, 0, 0xa5]);
            assert_eq!(
                read(section.as_ptr(), null(), out, u32::MAX, file.as_ptr()),
                5
            );
            assert_eq!(crate::strings::from_wide(out), "first");
            assert_eq!(bytes[13], 0xa5);
            assert_eq!(read(section.as_ptr(), null(), out, 5, file.as_ptr()), 3);
            assert_eq!(crate::strings::from_wide(out), "fir");
            assert_eq!(
                read(section.as_ptr(), key.as_ptr(), out, 511, file.as_ptr()),
                490
            );
            assert_eq!(crate::strings::from_wide(out), "z".repeat(490));
            assert_eq!(bytes[983], 0xa5);
            let short = crate::misc::ole32::CoTaskMemAlloc(4).cast::<u16>();
            assert!(!short.is_null());
            short.cast::<u32>().write_unaligned(0xcccc_cccc);
            assert_eq!(
                read(section.as_ptr(), key.as_ptr(), short, 511, file.as_ptr()),
                0
            );
            assert_eq!(short.cast::<u32>().read_unaligned(), 0xcccc_0000);
            crate::misc::ole32::CoTaskMemFree(short.cast());
        }
        std::fs::remove_file(dir.join("test.ini")).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn ml_loader_uses_the_supplied_directory_and_requires_room_for_nul() {
        assert_eq!(
            sibling_path(br"C:\dir\shell.dll", b"ui.dll").unwrap(),
            b"C:\\dir\\ui.dll\0"
        );
        assert_eq!(sibling_path(b"program.exe", b"bad.dll"), None);
        assert!(sibling_path(br"C:\a", &[1; MODULE_CAP - 4]).is_some());
        assert!(sibling_path(br"C:\a", &[1; MODULE_CAP - 3]).is_none());
        assert_eq!(
            sibling_path(&[67_u16, 58, 92, 97], &[0x3b1, 0x3b2]).unwrap(),
            [67, 58, 92, 0x3b1, 0x3b2, 0]
        );
        unsafe {
            assert!(MLLoadLibraryW(null(), null_mut(), 0).is_null());
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
        }
    }

    #[test]
    fn orphan_deletion_distinguishes_values_children_and_missing_keys() {
        unsafe {
            const HKCU: HANDLE = 0x8000_0001usize as HANDLE;
            let root = to_wide_z("PortTestShellOrphans");
            let name = to_wide_z("OnlyValue");
            let mut key = null_mut();
            let mut child = null_mut();
            assert_eq!(reg::RegCreateKeyW(HKCU, root.as_ptr(), &mut key), 0);
            assert_eq!(reg::RegCreateKeyW(key, name.as_ptr(), &mut child), 0);
            assert_eq!(
                reg::RegSetValueExW(child, null(), 0, 4, 17u32.to_le_bytes().as_ptr(), 4),
                0
            );
            assert_eq!(SHDeleteOrphanKeyW(key, name.as_ptr()), 0);
            assert_eq!(reg::RegDeleteValueW(child, null()), 0);
            let mut inner = null_mut();
            let nested = to_wide_z("Nested");
            assert_eq!(reg::RegCreateKeyW(child, nested.as_ptr(), &mut inner), 0);
            reg::RegCloseKey(inner);
            assert_eq!(SHDeleteOrphanKeyA(key, b"OnlyValue\0".as_ptr()), 0);
            assert_eq!(SHDeleteOrphanKeyW(child, nested.as_ptr()), 0);
            reg::RegCloseKey(child);
            assert_eq!(SHDeleteOrphanKeyA(key, b"OnlyValue\0".as_ptr()), 0);
            assert_eq!(
                SHDeleteOrphanKeyW(key, name.as_ptr()),
                err::ERROR_FILE_NOT_FOUND
            );
            assert_eq!(
                SHDeleteOrphanKeyA(key, null()),
                err::ERROR_INVALID_PARAMETER
            );
            update_browser_value(key, true);
            let mut value = [0u8; 4];
            let mut size = 4;
            assert_eq!(
                SHGetValueGoodBootA(
                    key,
                    null(),
                    b"IntegratedBrowser\0".as_ptr(),
                    null_mut(),
                    value.as_mut_ptr().cast(),
                    &mut size
                ),
                0
            );
            assert_eq!(u32::from_le_bytes(value), 1);
            update_browser_value(key, false);
            assert_eq!(
                reg::RegDeleteValueA(key, b"IntegratedBrowser\0".as_ptr()),
                err::ERROR_FILE_NOT_FOUND
            );
            reg::RegCloseKey(key);
            reg::RegDeleteTreeW(HKCU, root.as_ptr());
        }
    }
}
