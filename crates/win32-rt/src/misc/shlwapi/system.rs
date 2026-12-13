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

pub(super) unsafe extern "win64" fn SHGetValueGoodBootW(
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

pub(super) unsafe extern "win64" fn SHGetValueGoodBootA(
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

pub(super) unsafe extern "win64" fn SHGetIniStringW(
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
    module::LoadLibraryW(path.as_ptr())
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
    module::LoadLibraryA(path.as_ptr())
}

#[cfg(test)]
mod tests {
    use super::*;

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
