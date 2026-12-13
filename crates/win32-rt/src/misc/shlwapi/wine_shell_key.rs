//! Shell registry paths and value helpers, adapted from Wine 12.0-rc2
//! dlls/shlwapi/ordinal.c, Copyright 1997 Marcus Meissner, 1998 Jürgen Schmied,
//! 2001-2003 Jon Griffiths.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::wine_com::valid_buffer;
use crate::advapi32 as reg;
use crate::kernel32::memory::{IsBadStringPtrW, LocalAlloc, LocalFree};
use crate::misc::shcore::SHQueryValueExW;
use crate::types::{
    err, BOOL, E_POINTER, FALSE, HANDLE, HRESULT, LPCVOID, LPCWSTR, LPVOID, S_OK, TRUE,
};
use std::ptr::null_mut;

const HKCU: HANDLE = 0x8000_0001usize as HANDLE;
const HKLM: HANDLE = 0x8000_0002usize as HANDLE;
const MAXIMUM_ALLOWED: u32 = 0x0200_0000;
const LMEM_ZEROINIT: u32 = 0x40;

unsafe fn shell_path(flags: u32, sub: LPCWSTR) -> Option<(HANDLE, Vec<u16>)> {
    // Vista's special selector uses the per-user non-roaming Shell key.
    let flags = if flags == 0x1ffff { 0x21 } else { flags };
    let hive = if flags & 0xf == 2 { HKLM } else { HKCU };
    let key = match flags & 0xff0 {
        0 => r"Software\Microsoft\Windows\CurrentVersion\Explorer\",
        0x10 => r"Software\Microsoft\Windows\Shell\",
        0x20 => r"Software\Microsoft\Windows\ShellNoRoam\",
        0x30 => r"Software\Classes\",
        _ => return None,
    };
    let branch = match flags & 0xff000 {
        0 => "",
        0x1000 => r"LocalizedResourceName\",
        0x2000 => r"Handlers\",
        0x3000 => r"Associations\",
        0x4000 => r"Volatile\",
        0x5000 => r"MUICache\",
        0x6000 => r"FileExts\",
        _ => return None,
    };
    if !sub.is_null() && IsBadStringPtrW(sub, usize::MAX) != FALSE {
        return None;
    }
    let len = crate::strings::wcslen(sub);
    let mut path = Vec::new();
    path.try_reserve_exact(key.len() + branch.len() + len + 1)
        .ok()?;
    path.extend(key.encode_utf16());
    path.extend(branch.encode_utf16());
    for i in 0..len {
        path.push(sub.add(i).read_unaligned());
    }
    path.push(0);
    Some((hive, path))
}

// The returned HKEY belongs to the caller. The value operations below
// acquire a fresh handle for each call and close it on every exit.
pub(super) unsafe extern "win64" fn SHGetShellKey(
    flags: u32,
    sub: LPCWSTR,
    create: BOOL,
) -> HANDLE {
    let Some((hive, path)) = shell_path(flags, sub) else {
        return null_mut();
    };
    let mut key = null_mut();
    let rc = if create != FALSE {
        reg::RegCreateKeyExW(
            hive,
            path.as_ptr(),
            0,
            null_mut(),
            0,
            MAXIMUM_ALLOWED,
            null_mut(),
            &mut key,
            null_mut(),
        )
    } else {
        reg::RegOpenKeyExW(hive, path.as_ptr(), 0, MAXIMUM_ALLOWED, &mut key)
    };
    if rc == err::ERROR_SUCCESS {
        key
    } else {
        null_mut()
    }
}

pub(super) fn registry_status(error: u32) -> HRESULT {
    if error == err::ERROR_SUCCESS {
        S_OK
    } else {
        (0x8007_0000 | (error & 0xffff)) as HRESULT
    }
}

unsafe fn with_key(
    flags: u32,
    sub: LPCWSTR,
    value: LPCWSTR,
    create: BOOL,
    op: impl FnOnce(HANDLE) -> u32,
) -> HRESULT {
    if !value.is_null() && IsBadStringPtrW(value, usize::MAX) != FALSE {
        return E_POINTER;
    }
    let key = SHGetShellKey(flags, sub, create);
    if key.is_null() {
        return registry_status(err::ERROR_FILE_NOT_FOUND);
    }
    let rc = op(key);
    reg::RegCloseKey(key);
    registry_status(rc)
}

unsafe fn optional_output(p: *mut u32) -> bool {
    p.is_null() || valid_buffer(p, size_of::<u32>(), true)
}

pub(super) unsafe extern "win64" fn SKGetValueW(
    flags: u32,
    sub: LPCWSTR,
    value: LPCWSTR,
    ty: *mut u32,
    data: LPVOID,
    count: *mut u32,
) -> HRESULT {
    if !optional_output(ty)
        || !optional_output(count)
        || (!data.is_null()
            && !count.is_null()
            && !valid_buffer(data, count.read_unaligned() as usize, true))
    {
        return E_POINTER;
    }
    with_key(flags, sub, value, FALSE, |key| {
        SHQueryValueExW(key, value, null_mut(), ty, data, count)
    })
}

pub(super) unsafe extern "win64" fn SKSetValueW(
    flags: u32,
    sub: LPCWSTR,
    value: LPCWSTR,
    ty: u32,
    data: LPCVOID,
    count: u32,
) -> HRESULT {
    if !valid_buffer(data, count as usize, false) {
        return E_POINTER;
    }
    with_key(flags, sub, value, TRUE, |key| {
        reg::RegSetValueExW(key, value, 0, ty, data.cast(), count)
    })
}

pub(super) unsafe extern "win64" fn SKDeleteValueW(
    flags: u32,
    sub: LPCWSTR,
    value: LPCWSTR,
) -> HRESULT {
    with_key(flags, sub, value, FALSE, |key| {
        reg::RegDeleteValueW(key, value)
    })
}

pub(super) unsafe extern "win64" fn SKAllocValueW(
    flags: u32,
    sub: LPCWSTR,
    value: LPCWSTR,
    ty: *mut u32,
    data: *mut LPVOID,
    count: *mut u32,
) -> HRESULT {
    if !optional_output(ty)
        || !optional_output(count)
        || !valid_buffer(data, size_of::<LPVOID>(), true)
    {
        return E_POINTER;
    }
    with_key(flags, sub, value, FALSE, |key| {
        let mut size = 0;
        let rc = SHQueryValueExW(key, value, null_mut(), ty, null_mut(), &mut size);
        if rc != err::ERROR_SUCCESS {
            return rc;
        }
        // Leave space for a WCHAR terminator even for registry strings
        // stored without one. The reported size excludes this extra space.
        let Some(capacity) = size.checked_add(2) else {
            return err::ERROR_OUTOFMEMORY;
        };
        let buf = LocalAlloc(LMEM_ZEROINIT, capacity as usize);
        if buf.is_null() {
            return err::ERROR_OUTOFMEMORY;
        }
        size = capacity;
        let rc = SHQueryValueExW(key, value, null_mut(), ty, buf, &mut size);
        if !count.is_null() {
            count.write_unaligned(size);
        }
        if rc == err::ERROR_SUCCESS {
            data.write_unaligned(buf);
        } else {
            // Another writer can replace the value between the two reads.
            LocalFree(buf);
        }
        rc
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::to_wide_z;
    use std::ptr::null;

    const FLAGS: u32 = 0x31; // HKCU, Software\Classes
    const REG_DWORD: u32 = 4;

    #[test]
    fn shell_registry_helpers_only_publish_their_typed_private_ordinals() {
        let key: unsafe extern "win64" fn(u32, LPCWSTR, BOOL) -> HANDLE = SHGetShellKey;
        let read: unsafe extern "win64" fn(
            u32,
            LPCWSTR,
            LPCWSTR,
            *mut u32,
            LPVOID,
            *mut u32,
        ) -> HRESULT = SKGetValueW;
        let write: unsafe extern "win64" fn(u32, LPCWSTR, LPCWSTR, u32, LPCVOID, u32) -> HRESULT =
            SKSetValueW;
        let delete: unsafe extern "win64" fn(u32, LPCWSTR, LPCWSTR) -> HRESULT = SKDeleteValueW;
        let alloc: unsafe extern "win64" fn(
            u32,
            LPCWSTR,
            LPCWSTR,
            *mut u32,
            *mut LPVOID,
            *mut u32,
        ) -> HRESULT = SKAllocValueW;
        for (slot, label, address) in [
            (491, "SHGetShellKey", key as *const ()),
            (516, "SKGetValueW", read as *const ()),
            (517, "SKSetValueW", write as *const ()),
            (518, "SKDeleteValueW", delete as *const ()),
            (519, "SKAllocValueW", alloc as *const ()),
        ] {
            assert_eq!(crate::lookup_ordinal("shlwapi.dll", slot), Some(address));
            assert!(crate::lookup("shlwapi.dll", label).is_none());
        }
    }

    #[test]
    fn shell_key_selectors_cover_each_branch_and_the_nonroaming_alias() {
        unsafe {
            let mut odd = [0u8; 5];
            let name = odd.as_mut_ptr().add(1).cast::<u16>();
            name.write_unaligned(0x03c6);
            for (flags, hive, expected) in [
                (
                    0,
                    HKCU,
                    r"Software\Microsoft\Windows\CurrentVersion\Explorer\",
                ),
                (
                    0x1011,
                    HKCU,
                    r"Software\Microsoft\Windows\Shell\LocalizedResourceName\",
                ),
                (
                    0x2022,
                    HKLM,
                    r"Software\Microsoft\Windows\ShellNoRoam\Handlers\",
                ),
                (0x3032, HKLM, r"Software\Classes\Associations\"),
                (0x4031, HKCU, r"Software\Classes\Volatile\"),
                (0x5031, HKCU, r"Software\Classes\MUICache\"),
                (0x6031, HKCU, r"Software\Classes\FileExts\"),
                (0x1ffff, HKCU, r"Software\Microsoft\Windows\ShellNoRoam\"),
            ] {
                assert_eq!(shell_path(flags, null()), Some((hive, to_wide_z(expected))));
                assert_eq!(
                    shell_path(flags, name),
                    Some((hive, to_wide_z(&format!("{expected}φ"))))
                );
            }
            assert!(SHGetShellKey(0x41, null(), TRUE).is_null());
            assert!(SHGetShellKey(0x7001, null(), TRUE).is_null());
            assert!(SHGetShellKey(FLAGS, 1usize as LPCWSTR, TRUE).is_null());
        }
    }

    // A fresh per-test subtree in the virtual user registry. Remove only
    // ancestors this test actually created, and only when empty.
    struct Scratch {
        sub: Vec<u16>,
        full: Vec<u16>,
        created: Vec<Vec<u16>>,
    }
    impl Scratch {
        unsafe fn new() -> Self {
            let mut created = Vec::new();
            for path in ["Software", r"Software\Classes"] {
                let path = to_wide_z(path);
                let mut key = null_mut();
                let mut disposition = 0;
                assert_eq!(
                    reg::RegCreateKeyExW(
                        HKCU,
                        path.as_ptr(),
                        0,
                        null_mut(),
                        1,
                        MAXIMUM_ALLOWED,
                        null_mut(),
                        &mut key,
                        &mut disposition
                    ),
                    0
                );
                assert_eq!(reg::RegCloseKey(key), 0);
                if disposition == 1 {
                    created.push(path);
                }
            }
            let id = crate::misc::guid_string(crate::misc::new_guid().as_ptr());
            let name = format!("ShellKey-{id}");
            let sub = to_wide_z(&name);
            let full = to_wide_z(&format!(r"Software\Classes\{name}"));
            let mut key = null_mut();
            assert_eq!(
                reg::RegOpenKeyExW(HKCU, full.as_ptr(), 0, 1, &mut key),
                err::ERROR_FILE_NOT_FOUND
            );
            Self { sub, full, created }
        }
    }
    impl Drop for Scratch {
        fn drop(&mut self) {
            unsafe {
                reg::RegDeleteTreeW(HKCU, self.full.as_ptr());
                for key in self.created.iter().rev() {
                    reg::RegDeleteKeyW(HKCU, key.as_ptr());
                }
            }
        }
    }

    #[test]
    fn shell_default_value_size_probe_short_buffer_local_allocation_and_delete() {
        unsafe {
            let scratch = Scratch::new();
            let sub = scratch.sub.as_ptr();
            let mut raw = [0xccu8; 21];
            let ty = raw.as_mut_ptr().add(1).cast::<u32>();
            let n = raw.as_mut_ptr().add(5).cast::<u32>();
            let data = raw.as_mut_ptr().add(9).cast::<u32>();
            let slot = raw.as_mut_ptr().add(9).cast::<LPVOID>();
            let missing = registry_status(err::ERROR_FILE_NOT_FOUND);
            assert!(SHGetShellKey(FLAGS, sub, FALSE).is_null());
            assert_eq!(SKGetValueW(FLAGS, sub, null(), ty, null_mut(), n), missing);
            assert_eq!(
                SKSetValueW(FLAGS, sub, null(), REG_DWORD, null(), 4),
                E_POINTER
            );
            assert!(SHGetShellKey(FLAGS, sub, FALSE).is_null());
            assert_eq!(
                SKSetValueW(
                    FLAGS,
                    sub,
                    null(),
                    REG_DWORD,
                    1234u32.to_le_bytes().as_ptr().cast(),
                    4
                ),
                S_OK
            );
            let key = SHGetShellKey(FLAGS, sub, FALSE);
            assert!(!key.is_null());
            assert_eq!(SKGetValueW(FLAGS, sub, null(), ty, null_mut(), n), S_OK);
            assert_eq!((ty.read_unaligned(), n.read_unaligned()), (REG_DWORD, 4));
            n.write_unaligned(2);
            assert_eq!(
                SKGetValueW(FLAGS, sub, null(), ty, data.cast(), n),
                registry_status(err::ERROR_MORE_DATA)
            );
            assert_eq!(
                (data.read_unaligned(), n.read_unaligned()),
                (0xcccc_cccc, 4)
            );
            assert_eq!(
                SKGetValueW(FLAGS, sub, null(), null_mut(), data.cast(), n),
                S_OK
            );
            assert_eq!(data.read_unaligned(), 1234);
            assert_eq!(SKAllocValueW(FLAGS, sub, null(), ty, slot, n), S_OK);
            let owned = slot.read_unaligned();
            assert!(!owned.is_null());
            assert_eq!((ty.read_unaligned(), n.read_unaligned()), (REG_DWORD, 4));
            assert_eq!(owned.cast::<u32>().read_unaligned(), 1234);
            assert!(LocalFree(owned).is_null());
            assert_eq!(SKDeleteValueW(FLAGS, sub, null()), S_OK);
            assert_eq!(SKDeleteValueW(FLAGS, sub, null()), missing);
            assert_eq!(SKAllocValueW(FLAGS, sub, null(), ty, slot, n), missing);
            assert_eq!(
                reg::RegQueryValueExW(key, null(), null_mut(), ty, null_mut(), n),
                err::ERROR_FILE_NOT_FOUND
            );
            assert_eq!(reg::RegCloseKey(key), 0);
            assert_eq!([raw[0], raw[17], raw[20]], [0xcc; 3]);
        }
    }

    #[test]
    fn shell_alloc_value_uses_query_expansion_and_leaves_room_for_a_terminator() {
        unsafe {
            let scratch = Scratch::new();
            let sub = scratch.sub.as_ptr();
            let key = SHGetShellKey(FLAGS, sub, TRUE);
            assert!(!key.is_null());
            let value = to_wide_z("item");
            let name = value.as_ptr();
            let mut ty = 0u32;
            let mut out = null_mut();
            assert_eq!(
                reg::RegSetValueExW(key, name, 0, 1, b"A\0B\0".as_ptr(), 4),
                0
            );
            assert_eq!(
                SKAllocValueW(FLAGS, sub, name, &mut ty, &mut out, null_mut()),
                S_OK
            );
            assert_eq!(ty, 1);
            assert_eq!(out.cast::<[u8; 6]>().read_unaligned(), *b"A\0B\0\0\0");
            assert!(LocalFree(out).is_null());
            let text = to_wide_z("label");
            assert_eq!(
                reg::RegSetValueExW(key, name, 0, 2, text.as_ptr().cast(), 12),
                0
            );
            assert_eq!(reg::RegCloseKey(key), 0);
            let mut size = 0u32;
            assert_eq!(
                SKAllocValueW(FLAGS, sub, name, &mut ty, &mut out, &mut size),
                S_OK
            );
            assert_eq!((ty, size), (1, 12));
            assert_eq!(out.cast::<[u16; 6]>().read_unaligned(), text.as_slice());
            assert!(LocalFree(out).is_null());
            assert_eq!(
                SKAllocValueW(FLAGS, sub, name, &mut ty, null_mut(), &mut size),
                E_POINTER
            );
            assert_eq!(SKDeleteValueW(FLAGS, sub, name), S_OK);
        }
    }
}
