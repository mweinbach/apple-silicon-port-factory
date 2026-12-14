//! Legacy shell ordinals. ABI from Wine 12.0-rc2 dlls/shell32/{shellord,
//! shellreg,pidl,shell32_main}.c (Copyright 1997–1998 Marcus Meissner,
//! 1998–2000 Jürgen Schmied, LGPL-2.1-or-later). These use the runtime's
//! shell namespace, registry, COM allocator and desktop.

use super::{
    alloc_cotask_bytes, append_pidl_guid_item, build_pidl_bytes_for_path, read_pidl_bytes,
    wine_paths, wine_redirect, ILFindChild, CSIDL_FLAG_DONT_VERIFY,
};
use crate::com::{com_call_release, guid, IID_IUnknown};
use crate::kernel32::file;
use crate::misc::ole32;
use crate::strings::to_wide_z;
use crate::teb::{last_error, set_last_error};
use crate::types::*;
use crate::user32::{window, RECT};
use std::ptr::null_mut;

pub(super) fn current_folder(id: i32) -> Option<String> {
    wine_redirect::csidl(id | CSIDL_FLAG_DONT_VERIFY, NULL, 0, "")
        .ok()?
        .or_else(|| super::csidl_path(id))
}

// Neither special-folder registry reads nor drive probes are cached here.
// Rereading the virtual mount map next time is the invalidation guarantee.
pub unsafe extern "win64" fn SHFlushSFCache() {}

/// `SHELL32.200` (`SHLocalAlloc`), `201` (`SHLocalFree`), `202` (`SHLocalReAlloc`):
/// Windows 4.0 shell local-heap wrappers (`shellp.h` `MEMMON` macros).
pub unsafe extern "win64" fn SHLocalAlloc(flags: u32, bytes: usize) -> HANDLE {
    crate::kernel32::memory::LocalAlloc(flags, bytes)
}

pub unsafe extern "win64" fn SHLocalFree(mem: HANDLE) -> HANDLE {
    crate::kernel32::memory::LocalFree(mem)
}

pub unsafe extern "win64" fn SHLocalReAlloc(mem: HANDLE, bytes: usize, flags: u32) -> HANDLE {
    crate::kernel32::memory::LocalReAlloc(mem, bytes, flags)
}

pub(super) unsafe extern "win64" fn InvalidateDriveType(index: i32) -> i32 {
    if !(-1..26).contains(&index) {
        set_last_error(err::ERROR_INVALID_PARAMETER);
    }
    0
}

// SHELL32.506–512 all have a 32-bit result. Return the registry status
// directly as in the adjacent SHRegOpenKey/SHRegQueryValue wrappers.
pub unsafe extern "win64" fn SHRegDeleteKeyW(root: HANDLE, name: LPCWSTR) -> i32 {
    let mut units = match wine_paths::checked_units(name, 32768) {
        Ok(units) if !units.is_empty() && units.len() < 32768 => units,
        _ => return err::ERROR_INVALID_PARAMETER as i32,
    };
    units.push(0);
    crate::advapi32::RegDeleteKeyW(root, units.as_ptr()) as i32
}

// SHELL32.95 maps a physical folder prefix to its logical shell identity.
// Keep the entire relative suffix intact (including extended Unicode data).
// Do not manufacture a second copy if there is no alias, e.g. This PC.
pub(super) unsafe extern "win64" fn SHLogILFromFSIL(pidl: *const u8) -> *mut u8 {
    let Some(source) = read_pidl_bytes(pidl) else {
        return null_mut();
    };
    for (csidl, id) in [
        (0x10, guid("b4bfcc3a-db2c-424c-b029-7fe99a87c641")),
        (0x19, guid("c4aa340d-f20f-4863-afef-f87ef2e6ba25")),
        (0x05, guid("fdd39ad0-238f-46af-adb4-6c85480369c7")),
        (0x2e, guid("ed4824af-dce4-45a8-81e2-fc7965083634")),
    ] {
        let Some(parent) =
            current_folder(csidl).and_then(|p| build_pidl_bytes_for_path(&p, true, 0, 0x10))
        else {
            continue;
        };
        let tail = ILFindChild(parent.as_ptr(), source.as_ptr());
        if tail.is_null() {
            continue;
        }
        let mut logical = Vec::new();
        append_pidl_guid_item(&mut logical, &id.to_bytes());
        logical.extend_from_slice(&source[tail as usize - source.as_ptr() as usize..]);
        return alloc_cotask_bytes(&logical);
    }
    null_mut()
}

fn path_is_under(root: &str, target: &str) -> bool {
    let normalized = crate::path::absolute(root).to_lowercase();
    let prefix = normalized.trim_end_matches('\\');
    target
        .strip_prefix(prefix)
        .is_some_and(|tail| tail.is_empty() || tail.starts_with('\\'))
}

// SHELL32.714. The guest TMP/TEMP search order matches GetTempPathW. A
// classification query must not create the directory. A missing file inside
// a temporary directory can still be recognized by its location.
pub(super) unsafe extern "win64" fn PathIsTemporaryW(input: LPCWSTR) -> BOOL {
    let saved = last_error();
    let Ok(name) = wine_paths::path_w(input) else {
        return FALSE;
    };
    if name.is_empty() {
        return FALSE;
    }
    let target = crate::path::absolute(&name).to_lowercase();
    let temp = crate::process::get_env("TMP")
        .or_else(|| crate::process::get_env("TEMP"))
        .unwrap_or_else(|| r"C:\Windows\Temp".to_owned());
    let attributes = file::GetFileAttributesW(to_wide_z(&name).as_ptr());
    let result = (attributes != file::INVALID_FILE_ATTRIBUTES && attributes & 0x100 != 0)
        || (!temp.is_empty() && path_is_under(&temp, &target))
        || [0x20, 0x3b]
            .into_iter()
            .filter_map(current_folder)
            .any(|root| path_is_under(&root, &target));
    set_last_error(saved);
    result as BOOL
}

// SHELL32.151 was the hand-off from Win95 mini-COM to OLE. This shell
// already uses OLE directly. Obtain the allocator so its real vtable is
// registered without changing the caller's apartment initialization count.
pub(super) unsafe extern "win64" fn SHLoadOLE(_param: isize) -> HRESULT {
    let mut allocator = null_mut();
    let hr = super::SHGetMalloc(&mut allocator);
    if !allocator.is_null() {
        com_call_release(allocator);
    }
    hr
}

pub unsafe extern "win64" fn SHLoadInProc(clsid: *const u8) -> HRESULT {
    const DISP_E_MEMBERNOTFOUND: HRESULT = 0x80020003u32 as HRESULT;
    if !wine_paths::readable(clsid, 16) {
        return E_INVALIDARG;
    }
    let mut obj = null_mut();
    let hr = ole32::CoCreateInstance(clsid, NULL, 1, IID_IUnknown.to_bytes().as_ptr(), &mut obj);
    if obj.is_null() {
        return DISP_E_MEMBERNOTFOUND;
    }
    com_call_release(obj);
    if hr < 0 {
        DISP_E_MEMBERNOTFOUND
    } else {
        S_OK
    }
}

// The shell dispatch path refuses process execution synchronously. There
// is consequently no pending InvokeCommand operation to cancel.
pub(super) unsafe extern "win64" fn SHAbortInvokeCommand() -> HRESULT {
    S_FALSE
}

// Wine documents the original Win98 export as a side-effect-free FALSE.
pub(super) unsafe extern "win64" fn shell32_243(_a: DWORD, _b: DWORD) -> BOOL {
    FALSE
}

// RSH_DEREGISTER, RSH_REGISTER, RSH_REGISTER_PROGMAN, RSH_REGISTER_TASKMAN.
// Register on the virtual desktop only. USER32 cleans up destroyed windows.
pub(super) unsafe extern "win64" fn RegisterShellHook(hwnd: HWND, kind: DWORD) -> BOOL {
    if kind > 3 {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    if hwnd.is_null() || !window::exists(hwnd as usize) {
        set_last_error(err::ERROR_INVALID_WINDOW_HANDLE);
        return FALSE;
    }
    if kind == 0 {
        let mut removed = window::DeregisterShellHookWindow(hwnd);
        if window::GetProgmanWindow() == hwnd {
            window::SetProgmanWindow(NULL);
            removed = TRUE;
        }
        if window::GetTaskmanWindow() == hwnd {
            window::SetTaskmanWindow(NULL);
            removed = TRUE;
        }
        return removed;
    }
    if kind == 2 && window::SetProgmanWindow(hwnd) != hwnd {
        return FALSE;
    }
    if kind == 3 && window::SetTaskmanWindow(hwnd) != hwnd {
        return FALSE;
    }
    if window::RegisterShellHookWindow(hwnd) == FALSE {
        if kind == 2 && window::GetProgmanWindow() == hwnd {
            window::SetProgmanWindow(NULL);
        }
        if kind == 3 && window::GetTaskmanWindow() == hwnd {
            window::SetTaskmanWindow(NULL);
        }
        return FALSE;
    }
    TRUE
}

// The supported arrangement is USER32's default tile layout, restricted to
// guest children. The fourth argument in the shell API is a WORD.
pub(super) unsafe extern "win64" fn ArrangeWindows(
    parent: HWND,
    reserved: DWORD,
    bounds: *const RECT,
    count: WORD,
    children: *const HWND,
) -> WORD {
    if reserved != 0 || (count != 0 && children.is_null()) {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return 0;
    }
    window::TileWindows(parent, 0, bounds, count.into(), children)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null;

    #[test]
    fn folder_alias_preserves_its_suffix_and_rejects_virtual_roots() {
        unsafe {
            let docs = current_folder(5).unwrap();
            let path = format!(r"{docs}\Δ\one.dat");
            let physical = build_pidl_bytes_for_path(&path, false, 47, 32).unwrap();
            let logical = SHLogILFromFSIL(physical.as_ptr());
            assert!(!logical.is_null());
            let raw = read_pidl_bytes(logical).unwrap();
            assert_ne!(raw, physical);
            assert_eq!(
                super::super::decode_pidl_bytes_to_path(&raw).as_deref(),
                Some(path.as_str())
            );
            super::super::ILFree(logical);
            assert!(SHLogILFromFSIL(null()).is_null());
            assert!(SHLogILFromFSIL([0u8; 2].as_ptr()).is_null());
            let elsewhere = build_pidl_bytes_for_path(r"Q:\unrelated", true, 0, 16).unwrap();
            assert!(SHLogILFromFSIL(elsewhere.as_ptr()).is_null());
        }
    }

    #[test]
    fn locations_use_case_insensitive_component_boundaries() {
        unsafe {
            let cache = current_folder(0x20).unwrap();
            let nested = to_wide_z(&format!(r"{cache}\nested\..\missing"));
            let mut buf = vec![0xff];
            buf.extend(nested.into_iter().flat_map(u16::to_le_bytes));
            set_last_error(0x1234);
            assert_eq!(PathIsTemporaryW(buf.as_ptr().add(1).cast()), TRUE);
            assert_eq!(last_error(), 0x1234);
            assert_eq!(PathIsTemporaryW(null()), FALSE);
            assert!(path_is_under(r"Q:\Temp\", r"q:\temp\item.tmp"));
            assert!(!path_is_under(r"Q:\Temp", r"q:\template\item.tmp"));
        }
    }

    #[test]
    fn registry_deletion_preserves_children_and_returns_registry_status() {
        unsafe {
            let hive = 0x80000003usize as HANDLE;
            let key = to_wide_z(&format!(
                "ShellDelete_{}_{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            let mut dir = NULL;
            let child = to_wide_z("nested");
            assert_eq!(
                crate::advapi32::RegCreateKeyExW(
                    hive,
                    key.as_ptr(),
                    0,
                    NULL.cast(),
                    0,
                    0xf003f,
                    NULL,
                    &mut dir,
                    null_mut()
                ),
                0
            );
            let mut leaf = NULL;
            assert_eq!(
                crate::advapi32::RegCreateKeyExW(
                    dir,
                    child.as_ptr(),
                    0,
                    NULL.cast(),
                    0,
                    0xf003f,
                    NULL,
                    &mut leaf,
                    null_mut()
                ),
                0
            );
            crate::advapi32::RegCloseKey(leaf);
            assert_eq!(
                SHRegDeleteKeyW(hive, key.as_ptr()),
                err::ERROR_ACCESS_DENIED as i32
            );
            assert_eq!(
                SHRegDeleteKeyW(dir, null()),
                err::ERROR_INVALID_PARAMETER as i32
            );
            let mut odd = vec![0];
            odd.extend(child.into_iter().flat_map(u16::to_le_bytes));
            assert_eq!(SHRegDeleteKeyW(dir, odd.as_ptr().add(1).cast()), 0);
            assert_eq!(
                SHRegDeleteKeyW(dir, odd.as_ptr().add(1).cast()),
                err::ERROR_FILE_NOT_FOUND as i32
            );
            crate::advapi32::RegCloseKey(dir);
            assert_eq!(SHRegDeleteKeyW(hive, key.as_ptr()), 0);
        }
    }

    #[test]
    fn late_binding_and_desktop_registration_are_real() {
        unsafe {
            let _lock = crate::user32::TEST_SERIAL
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            assert_eq!(SHLoadOLE(0), S_OK);
            assert_eq!(SHLoadInProc(null()), E_INVALIDARG);
            let unknown = guid("7aaae489-8030-446d-bcd6-f00e3f09b431").to_bytes();
            assert_eq!(SHLoadInProc(unknown.as_ptr()) as u32, 0x80020003);
            assert_eq!(RegisterShellHook(NULL, 0), FALSE);
            assert_eq!(ArrangeWindows(NULL, 0, null(), 1, null()), 0);
            let hwnd = window::CreateWindowExW(
                0,
                to_wide_z("STATIC").as_ptr(),
                null(),
                0,
                0,
                0,
                100,
                100,
                (-3isize) as HWND,
                0,
                NULL,
                NULL,
            );
            assert!(!hwnd.is_null());
            assert_eq!(RegisterShellHook(hwnd, 4), FALSE);
            assert_eq!(RegisterShellHook(hwnd, 1), TRUE);
            assert_eq!(window::DeregisterShellHookWindow(hwnd), TRUE);
            assert_eq!(RegisterShellHook(hwnd, 0), FALSE);
            assert_eq!(RegisterShellHook(hwnd, 2), TRUE);
            assert_eq!(window::GetProgmanWindow(), hwnd);
            assert_eq!(RegisterShellHook(hwnd, 0), TRUE);
            assert!(window::GetProgmanWindow().is_null());
            assert_eq!(window::DestroyWindow(hwnd), TRUE);
            assert_eq!(RegisterShellHook(hwnd, 1), FALSE);
        }
    }

    #[test]
    fn sh_local_alloc_realloc_free_interop_with_local_heap() {
        unsafe {
            const LMEM_ZEROINIT: u32 = 0x0040;
            const LMEM_MOVEABLE: u32 = 0x0002;
            let mem = SHLocalAlloc(LMEM_ZEROINIT, 24);
            assert!(!mem.is_null());
            assert_eq!(crate::kernel32::memory::LocalSize(mem), 24);
            assert_eq!(std::slice::from_raw_parts(mem.cast::<u8>(), 24), &[0u8; 24]);
            mem.cast::<u8>().write_unaligned(0x5a);
            mem.cast::<u8>().add(23).write_unaligned(0xa5);

            let grown = SHLocalReAlloc(mem, 48, LMEM_ZEROINIT | LMEM_MOVEABLE);
            assert!(!grown.is_null());
            assert_eq!(crate::kernel32::memory::LocalSize(grown), 48);
            assert_eq!(grown.cast::<u8>().read_unaligned(), 0x5a);
            assert_eq!(grown.cast::<u8>().add(23).read_unaligned(), 0xa5);
            assert_eq!(grown.cast::<u8>().add(47).read_unaligned(), 0);
            assert!(SHLocalFree(grown).is_null());
            assert!(SHLocalFree(null_mut()).is_null());
        }
    }
}
