//! Loader directory state and guest-owned search paths.
//!
//! Adapted from Wine 12.0-rc2 dlls/ntdll/{loader,rtlstr}.c,
//! dlls/kernel32/tests/{module,path}.c and include/winternl.h.
//! Copyright the Wine project
//! Copyright 1995, 2000, 2003 Alexandre Julliard
//! Copyright 1996-1998 Marcus Meissner
//! Copyright 2002 Dmitry Timoshkov for CodeWeavers
//! Copyright 2002 Geoffrey Hausheer
//! Copyright 2003 Thomas Mertes
//! Copyright 2004 Eric Pouech
//! Copyright 2006 Detlef Riekenberg
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::{
    loader_info::nul_terminated, win32_file_err_to_ntstatus, RtlDetermineDosPathNameType_U,
    STATUS_ACCESS_VIOLATION, STATUS_BUFFER_TOO_SMALL, STATUS_INVALID_PARAMETER, STATUS_NO_MEMORY,
    STATUS_SUCCESS, UNICODE_STRING,
};
use crate::kernel32::{
    file,
    memory::inaccessible,
    module,
    sysinfo::{SYSTEM_DIR, WINDOWS_DIR},
};
use crate::strings::{read_wide_slice, to_wide, to_wide_z, DEFAULT_MAX_STR_LEN};
use crate::types::{HMODULE, LPCWSTR, LPWSTR, NTSTATUS};
use crate::{heap, process, teb};
use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::{self, null_mut};

const STATUS_NAME_TOO_LONG: NTSTATUS = 0xc000_0106u32 as i32;
const STATUS_DLL_NOT_FOUND: NTSTATUS = 0xc000_0135u32 as i32;
const STATUS_BAD_NETWORK_PATH: NTSTATUS = 0xc000_00beu32 as i32;

// Share Win32's process-wide policy without leaking its LastError writes
// across the NT boundary.
fn from_win32(call: impl FnOnce() -> bool) -> NTSTATUS {
    let saved = teb::last_error();
    let status = if call() {
        STATUS_SUCCESS
    } else {
        match teb::last_error() {
            53 => STATUS_BAD_NETWORK_PATH,
            error => win32_file_err_to_ntstatus(error),
        }
    };
    teb::set_last_error(saved);
    status
}

// Validate output storage before changing a directory, retaining a
// module or transferring ownership of an allocated search path.
fn writable<T>(out: *mut T) -> Result<(), NTSTATUS> {
    if out.is_null() {
        Err(STATUS_INVALID_PARAMETER)
    } else if inaccessible(out as usize, size_of::<T>(), true).is_some() {
        Err(STATUS_ACCESS_VIOLATION)
    } else {
        Ok(())
    }
}

fn terminated(input: LPCWSTR) -> Result<Vec<u16>, NTSTATUS> {
    if input.is_null() {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let bytes =
        nul_terminated::<2>(input as usize, DEFAULT_MAX_STR_LEN).ok_or(STATUS_ACCESS_VIOLATION)?;
    Ok(bytes
        .chunks_exact(2)
        .map(|u| u16::from_le_bytes([u[0], u[1]]))
        .collect())
}

unsafe fn counted(input: *const UNICODE_STRING) -> Result<Option<Vec<u16>>, NTSTATUS> {
    if input.is_null() {
        return Err(STATUS_INVALID_PARAMETER);
    }
    if inaccessible(input as usize, size_of::<UNICODE_STRING>(), false).is_some() {
        return Err(STATUS_ACCESS_VIOLATION);
    }
    let s = input.read_unaligned();
    if s.len > s.max || s.len & 1 != 0 || (s.buf.is_null() && s.len != 0) {
        return Err(STATUS_INVALID_PARAMETER);
    }
    if inaccessible(s.buf as usize, s.len as usize, false).is_some() {
        return Err(STATUS_ACCESS_VIOLATION);
    }
    Ok((!s.buf.is_null()).then(|| read_wide_slice(s.buf, s.len as usize / 2)))
}

enum NameKind {
    Directory,
    Module,
}

unsafe fn copy_name(out: *mut UNICODE_STRING, units: &[u16], kind: NameKind) -> NTSTATUS {
    if let Err(status) = writable(out) {
        return status;
    }
    let max = ptr::addr_of!((*out).max).read_unaligned() as usize;
    let buf = if max == 0 {
        null_mut()
    } else {
        ptr::addr_of!((*out).buf).read_unaligned()
    };
    if max != 0 && buf.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let bytes = std::mem::size_of_val(units);
    let fits = max >= bytes + 2;
    let length = ptr::addr_of_mut!((*out).len);
    if !fits && matches!(kind, NameKind::Directory) {
        // Directory queries report the required length including the NUL.
        let Ok(required) = u16::try_from(bytes + 2) else {
            return STATUS_NAME_TOO_LONG;
        };
        if max >= 2 {
            if let Err(status) = writable(buf) {
                return status;
            }
            buf.write_unaligned(0);
        }
        length.write_unaligned(required);
        return STATUS_BUFFER_TOO_SMALL;
    }

    // LdrGetDllFullName copies even a partial final WCHAR, and reports
    // only the number of bytes actually written, excluding any terminator.
    let copied = max.min(bytes);
    let written = if fits { bytes + 2 } else { copied };
    if inaccessible(buf as usize, written, true).is_some() {
        return STATUS_ACCESS_VIOLATION;
    }
    if copied != 0 {
        ptr::copy_nonoverlapping(units.as_ptr().cast::<u8>(), buf.cast(), copied);
    }
    length.write_unaligned(copied as u16);
    if fits {
        buf.add(units.len()).write_unaligned(0);
        STATUS_SUCCESS
    } else {
        STATUS_BUFFER_TOO_SMALL
    }
}

pub unsafe extern "win64" fn LdrGetDllDirectory(dir: *mut UNICODE_STRING) -> NTSTATUS {
    copy_name(dir, &module::dll_directory_units(), NameKind::Directory)
}

pub unsafe extern "win64" fn LdrSetDllDirectory(dir: *const UNICODE_STRING) -> NTSTATUS {
    let units = match counted(dir) {
        Ok(s) => s,
        Err(status) => return status,
    };
    if module::set_dll_directory_units(units) == 0 {
        STATUS_NAME_TOO_LONG
    } else {
        STATUS_SUCCESS
    }
}

pub unsafe extern "win64" fn LdrAddDllDirectory(
    dir: *const UNICODE_STRING,
    cookie: *mut *mut c_void,
) -> NTSTATUS {
    if let Err(status) = writable(cookie) {
        return status;
    }
    let mut name = match counted(dir) {
        Ok(Some(name)) => name,
        Ok(None) => return STATUS_INVALID_PARAMETER,
        Err(status) => return status,
    };
    if name.is_empty() || name.contains(&0) {
        return STATUS_INVALID_PARAMETER;
    }
    name.push(0);
    match RtlDetermineDosPathNameType_U(name.as_ptr()) {
        1 | 2 | 6 => {} // UNC, drive absolute, local device
        4 => {
            // Rooted names inherit the current drive or UNC share.
            name.pop();
            name = to_wide_z(&crate::path::absolute(&String::from_utf16_lossy(&name)));
        }
        _ => return STATUS_INVALID_PARAMETER,
    }

    from_win32(|| {
        // Wine queries the attributes of the target before publishing the
        // cookie. It permits an existing file as well as a directory.
        if file::GetFileAttributesW(name.as_ptr()) == u32::MAX {
            return false;
        }
        let result = module::AddDllDirectory(name.as_ptr());
        if result.is_null() {
            return false;
        }
        cookie.write_unaligned(result);
        true
    })
}

pub unsafe extern "win64" fn LdrRemoveDllDirectory(cookie: *mut c_void) -> NTSTATUS {
    from_win32(|| module::RemoveDllDirectory(cookie) != 0)
}

pub unsafe extern "win64" fn LdrSetDefaultDllDirectories(flags: u32) -> NTSTATUS {
    from_win32(|| module::SetDefaultDllDirectories(flags) != 0)
}

fn image_path() -> Option<String> {
    crate::try_loader()
        .and_then(|loader| loader.module_path(None))
        .or_else(|| process::try_config().map(|config| config.exe_path.clone()))
}

pub unsafe extern "win64" fn LdrGetDllFullName(
    module: HMODULE,
    name: *mut UNICODE_STRING,
) -> NTSTATUS {
    if name.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let full = if module.is_null() {
        image_path()
    } else {
        crate::try_loader()
            .filter(|loader| loader.is_module_live(module as usize))
            .and_then(|loader| loader.module_path(Some(module as usize)))
    };
    match full {
        Some(full) => copy_name(name, &to_wide(&full), NameKind::Module),
        None => STATUS_DLL_NOT_FOUND,
    }
}

pub unsafe extern "win64" fn LdrAddRefDll(flags: u32, module: HMODULE) -> NTSTATUS {
    const PIN: u32 = 1;
    if flags & !PIN != 0 || module.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    if crate::try_loader()
        .is_some_and(|loader| loader.add_ref_module(module as usize, flags & PIN != 0))
    {
        STATUS_SUCCESS
    } else {
        STATUS_INVALID_PARAMETER
    }
}

pub unsafe extern "win64" fn RtlSetSearchPathMode(flags: u32) -> NTSTATUS {
    from_win32(|| crate::kernel32::process::SetSearchPathMode(flags) != 0)
}

const BACKSLASH: u16 = b'\\' as u16;
const DOT: &[u16] = &[b'.' as u16];

fn directory_part(image: &[u16]) -> &[u16] {
    let mut end = image
        .iter()
        .rposition(|&unit| unit == BACKSLASH || unit == b'/' as u16)
        .unwrap_or(0);
    if image.get(1) == Some(&(b':' as u16)) {
        if end == 2 {
            end += 1; // Preserve the separator in a drive root.
        } else if end == 0 {
            end = 2;
        }
    }
    &image[..end]
}

fn append(path: &mut Vec<u16>, entry: &[u16]) {
    if !entry.is_empty() {
        path.extend_from_slice(entry);
        path.push(b';' as u16);
    }
}

fn legacy_path(image: &[u16], directory: Option<&[u16]>, safe: bool) -> Vec<u16> {
    let mut path = Vec::new();
    append(&mut path, directory_part(image));
    if let Some(dir) = directory {
        append(&mut path, dir);
    } else if !safe {
        append(&mut path, DOT);
    }
    append(&mut path, &to_wide(SYSTEM_DIR));
    append(&mut path, &to_wide(&format!(r"{WINDOWS_DIR}\system")));
    append(&mut path, &to_wide(WINDOWS_DIR));
    if directory.is_none() && safe {
        append(&mut path, DOT);
    }
    if let Some(env) = process::get_env("PATH") {
        path.extend(env.encode_utf16());
    }
    path
}

unsafe fn return_path(path: &[u16], out: *mut LPWSTR) -> NTSTATUS {
    if let Err(status) = writable(out) {
        return status;
    }
    let Some(bytes) = path.len().checked_add(1).and_then(|n| n.checked_mul(2)) else {
        return STATUS_NO_MEMORY;
    };
    let result = heap::alloc(bytes, false).cast::<u16>();
    if result.is_null() {
        return STATUS_NO_MEMORY;
    }
    ptr::copy_nonoverlapping(path.as_ptr().cast::<u8>(), result.cast(), bytes - 2);
    result.add(path.len()).write_unaligned(0);
    out.write_unaligned(result);
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn RtlReleasePath(path: LPWSTR) {
    heap::free(path.cast());
}

pub unsafe extern "win64" fn RtlGetSearchPath(out: *mut LPWSTR) -> NTSTATUS {
    let image = to_wide(&image_path().unwrap_or_default());
    return_path(
        &legacy_path(&image, None, file::search_path_safe_mode()),
        out,
    )
}

pub unsafe extern "win64" fn RtlGetExePath(name: LPCWSTR, out: *mut LPWSTR) -> NTSTATUS {
    let mut local = match terminated(name) {
        Ok(name) => name,
        Err(status) => return status,
    };
    local.push(0);
    let cwd = if file::NeedCurrentDirectoryForExePathW(local.as_ptr()) != 0 {
        DOT
    } else {
        &[]
    };
    let image = to_wide(&image_path().unwrap_or_default());
    return_path(&legacy_path(&image, Some(cwd), false), out)
}

pub unsafe extern "win64" fn LdrGetDllPath(
    name: LPCWSTR,
    mut flags: u32,
    out: *mut LPWSTR,
    unknown: *mut LPWSTR,
) -> NTSTATUS {
    use module::{
        LOAD_LIBRARY_SEARCH_APPLICATION_DIR as APP, LOAD_LIBRARY_SEARCH_DEFAULT_DIRS as DEFAULT,
        LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR as LOAD, LOAD_LIBRARY_SEARCH_FLAGS_MASK as MASK,
        LOAD_LIBRARY_SEARCH_SYSTEM32 as SYSTEM, LOAD_LIBRARY_SEARCH_USER_DIRS as USER,
        LOAD_WITH_ALTERED_SEARCH_PATH as ALTERED,
    };
    if out.is_null() || (out as usize).abs_diff(unknown as usize) < size_of::<LPWSTR>() {
        return STATUS_INVALID_PARAMETER;
    }
    if flags & ALTERED != 0 && flags & MASK != 0 {
        return STATUS_INVALID_PARAMETER;
    }
    if let Err(status) = writable(unknown) {
        return status;
    }
    unknown.write_unaligned(null_mut());
    let (defaults, legacy, extra) = module::dll_search_paths();
    if flags & MASK == 0 {
        if let Some(defaults) = defaults {
            flags |= defaults;
            if flags & ALTERED != 0 {
                flags |= LOAD;
            }
        }
    }
    if flags & DEFAULT != 0 {
        flags |= APP | SYSTEM | USER;
    }

    if flags & MASK == 0 {
        let mut image = if flags & ALTERED != 0 {
            match terminated(name) {
                Ok(name) => name,
                Err(status) => return status,
            }
        } else {
            Vec::new()
        };
        // The altered-path check looks specifically for a backslash.
        if !image.contains(&BACKSLASH) {
            image = to_wide(&image_path().unwrap_or_default());
        }
        // An explicitly empty DLL directory removes CWD from the search,
        // consistent with the PE loader's SetDllDirectoryW("") policy.
        return return_path(&legacy_path(&image, legacy.as_deref(), true), out);
    }

    let mut path = Vec::new();
    if flags & LOAD != 0 {
        let mut local = match terminated(name) {
            Ok(name) => name,
            Err(status) => return status,
        };
        local.push(0);
        if !matches!(RtlDetermineDosPathNameType_U(local.as_ptr()), 1 | 2 | 4 | 6) {
            return STATUS_INVALID_PARAMETER;
        }
        append(&mut path, directory_part(&local));
    }
    if flags & APP != 0 {
        let Some(image) = image_path() else {
            return STATUS_DLL_NOT_FOUND;
        };
        append(&mut path, directory_part(&to_wide(&image)));
    }
    if flags & USER != 0 {
        // Wine adds each new directory at the head of its list.
        for dir in extra.iter().rev() {
            append(&mut path, &to_wide(dir));
        }
        if let Some(dir) = legacy {
            append(&mut path, &dir);
        }
    }
    if flags & SYSTEM != 0 {
        path.extend(SYSTEM_DIR.encode_utf16());
        path.push(BACKSLASH);
    } else {
        path.pop(); // trailing semicolon, if any
    }
    return_path(&path, out)
}

pub unsafe extern "win64" fn LdrGetDllHandleEx(
    flags: u32,
    load_path: LPCWSTR,
    _characteristics: *mut u32,
    name: *const UNICODE_STRING,
    out: *mut HMODULE,
) -> NTSTATUS {
    // These two bits have the opposite assignments in GetModuleHandleEx.
    const UNCHANGED: u32 = 1;
    const PIN: u32 = 2;
    // Wine's module tests also exercise bit 2 with ordinary refcount semantics.
    if out.is_null()
        || flags & !(UNCHANGED | PIN | 4) != 0
        || flags & (UNCHANGED | PIN) == (UNCHANGED | PIN)
    {
        return STATUS_INVALID_PARAMETER;
    }
    if let Err(status) = writable(out) {
        return status;
    }
    let mut units = match counted(name) {
        Ok(Some(units)) => units,
        Ok(None) => return STATUS_INVALID_PARAMETER,
        Err(status) => return status,
    };
    while units.last() == Some(&0) {
        units.pop();
    }
    if units.is_empty() || units.contains(&0) {
        return STATUS_INVALID_PARAMETER;
    }
    let Ok(name) = String::from_utf16(&units) else {
        return STATUS_DLL_NOT_FOUND;
    };
    // Only a relative name with a directory component consults the
    // supplied search list. Absolute paths already identify an image.
    let relative = name.contains(['\\', '/'])
        && !name.starts_with(['\\', '/'])
        && name.as_bytes().get(1) != Some(&b':');
    let search = if relative && !load_path.is_null() {
        match terminated(load_path) {
            Ok(units) => Some(String::from_utf16_lossy(&units)),
            Err(status) => return status,
        }
    } else {
        None
    };
    // This operation only queries loaded images. It never loads a DLL, runs
    // initialization, or consults file contents to acquire a reference.
    let Some(base) = module::lookup_loaded_module(&name, search.as_deref()) else {
        return STATUS_DLL_NOT_FOUND;
    };
    if flags & UNCHANGED == 0
        && !crate::try_loader().is_some_and(|loader| loader.add_ref_module(base, flags & PIN != 0))
    {
        return STATUS_DLL_NOT_FOUND;
    }
    out.write_unaligned(base as HMODULE);
    STATUS_SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::read_wide_z;
    use std::ptr::null;

    #[test]
    fn loader_path_exports_have_win64_signatures_and_addresses() {
        type U = UNICODE_STRING;
        type Cookie = *mut c_void;
        macro_rules! check {
            ($name:ident, ($($arg:ty),*)) => {{
                let entry: unsafe extern "win64" fn($($arg),*) -> NTSTATUS = $name;
                assert_eq!(
                    crate::lookup("ntdll.dll", stringify!($name)),
                    Some(entry as *const ())
                );
            }};
        }
        check!(LdrSetDllDirectory, (*const U));
        check!(LdrGetDllDirectory, (*mut U));
        check!(LdrAddDllDirectory, (*const U, *mut Cookie));
        check!(LdrRemoveDllDirectory, (Cookie));
        check!(LdrSetDefaultDllDirectories, (u32));
        check!(LdrGetDllPath, (LPCWSTR, u32, *mut LPWSTR, *mut LPWSTR));
        check!(
            LdrGetDllHandleEx,
            (u32, LPCWSTR, *mut u32, *const U, *mut HMODULE)
        );
        check!(LdrAddRefDll, (u32, HMODULE));
        check!(LdrGetDllFullName, (HMODULE, *mut U));
        check!(RtlGetSearchPath, (*mut LPWSTR));
        check!(RtlGetExePath, (LPCWSTR, *mut LPWSTR));
        check!(RtlSetSearchPathMode, (u32));
        let release: unsafe extern "win64" fn(LPWSTR) = RtlReleasePath;
        assert_eq!(
            crate::lookup("ntdll.dll", "RtlReleasePath"),
            Some(release as *const ())
        );
    }

    struct DirectoryState(u32);
    impl DirectoryState {
        fn reset() -> Self {
            module::reset_dll_search_state();
            let saved = teb::last_error();
            teb::set_last_error(0x12345678);
            Self(saved)
        }
    }
    impl Drop for DirectoryState {
        fn drop(&mut self) {
            module::reset_dll_search_state();
            teb::set_last_error(self.0);
        }
    }

    unsafe fn take_path(out: LPWSTR) -> String {
        assert!(!out.is_null());
        let text = read_wide_z(out, DEFAULT_MAX_STR_LEN);
        assert_eq!(
            heap::size(out.cast()),
            Some((text.encode_utf16().count() + 1) * 2)
        );
        RtlReleasePath(out);
        text
    }

    #[test]
    fn counted_directory_round_trips_with_win32_and_distinguishes_empty_from_reset() {
        let _state = DirectoryState::reset();
        let original = to_wide("C:/tools/Ω/../plugins\\");
        let bytes = (original.len() * 2) as u16;
        let mut raw = [0xccu8; 18];
        let mut data = [0xccu8; 128];
        unsafe {
            let s = raw.as_mut_ptr().add(1).cast::<UNICODE_STRING>();
            let buf = data.as_mut_ptr().add(1).cast::<u16>();
            ptr::copy_nonoverlapping(original.as_ptr().cast::<u8>(), buf.cast(), bytes as usize);
            s.write_unaligned(UNICODE_STRING {
                len: bytes,
                max: bytes,
                buf,
            });
            assert_eq!(LdrSetDllDirectory(s), STATUS_SUCCESS);
            assert_eq!(
                module::GetDllDirectoryW(0, null_mut()),
                original.len() as u32 + 1
            );
            data.fill(0xcc);
            assert_eq!(LdrGetDllDirectory(s), STATUS_BUFFER_TOO_SMALL);
            assert_eq!(s.read_unaligned().len, bytes + 2);
            assert_eq!(&data[..4], &[0xcc, 0, 0, 0xcc]);
            ptr::addr_of_mut!((*s).max).write_unaligned(bytes + 2);
            assert_eq!(LdrGetDllDirectory(s), STATUS_SUCCESS);
            assert_eq!(s.read_unaligned().len, bytes);
            assert_eq!(read_wide_slice(buf, original.len()), original);
            assert_eq!(buf.add(original.len()).read_unaligned(), 0);
            assert_eq!(data[bytes as usize + 3], 0xcc);
            ptr::addr_of_mut!((*s).len).write_unaligned(3);
            assert_eq!(LdrSetDllDirectory(s), STATUS_INVALID_PARAMETER);
            assert_eq!(module::dll_directory_units(), original);
            s.write_unaligned(UNICODE_STRING {
                len: 0,
                max: 0,
                buf,
            });
            assert_eq!(LdrSetDllDirectory(s), STATUS_SUCCESS);
            assert_eq!(module::dll_search_paths().1, Some(Vec::new()));
            assert_eq!(LdrGetDllDirectory(s), STATUS_BUFFER_TOO_SMALL);
            assert_eq!(s.read_unaligned().len, 2);
            s.write_unaligned(UNICODE_STRING {
                len: 0,
                max: 0,
                buf: null_mut(),
            });
            assert_eq!(LdrSetDllDirectory(s), STATUS_SUCCESS);
            assert_eq!(module::dll_search_paths().1, None);
            assert_eq!((raw[0], raw[17]), (0xcc, 0xcc));
            assert_eq!(teb::last_error(), 0x12345678);
        }
    }

    #[test]
    fn dll_search_flags_share_user_directories_and_preserve_last_error() {
        let _state = DirectoryState::reset();
        unsafe {
            let mut dir = to_wide("relative");
            let relative = UNICODE_STRING {
                len: 16,
                max: 16,
                buf: dir.as_mut_ptr(),
            };
            let mut cookie = 0x1234usize as *mut c_void;
            assert_eq!(
                LdrAddDllDirectory(&relative, &mut cookie),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(cookie as usize, 0x1234);
            assert_eq!(LdrSetDefaultDllDirectories(0), STATUS_INVALID_PARAMETER);
            let one = module::AddDllDirectory(to_wide_z(r"C:\One").as_ptr());
            let two = module::AddDllDirectory(to_wide_z(r"C:\Two").as_ptr());
            assert!(!one.is_null() && !two.is_null());
            assert_ne!(
                module::SetDllDirectoryW(to_wide_z(r"C:\Legacy").as_ptr()),
                0
            );
            teb::set_last_error(0x12345678);
            assert_eq!(
                LdrSetDefaultDllDirectories(module::LOAD_LIBRARY_SEARCH_USER_DIRS),
                STATUS_SUCCESS
            );

            let mut raw = [0xccu8; 18];
            let out = raw.as_mut_ptr().add(1).cast::<LPWSTR>();
            let reserved = out.add(1);
            assert_eq!(LdrGetDllPath(null(), 0, out, reserved), STATUS_SUCCESS);
            assert!(reserved.read_unaligned().is_null());
            assert_eq!(take_path(out.read_unaligned()), r"C:\Two;C:\One;C:\Legacy");
            assert_eq!(LdrRemoveDllDirectory(two), STATUS_SUCCESS);
            assert_eq!(LdrRemoveDllDirectory(two), STATUS_INVALID_PARAMETER);
            assert_eq!(LdrRemoveDllDirectory(one), STATUS_SUCCESS);
            assert_eq!(LdrRemoveDllDirectory(null_mut()), STATUS_INVALID_PARAMETER);

            let load = module::LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR;
            let altered = module::LOAD_WITH_ALTERED_SEARCH_PATH;
            let name = to_wide_z(r"\\?\C:\file.dll");
            assert_eq!(
                LdrGetDllPath(name.as_ptr(), load, out, reserved),
                STATUS_SUCCESS
            );
            assert_eq!(take_path(out.read_unaligned()), r"\\?\C:");
            reserved.write_unaligned(0x1234usize as LPWSTR);
            assert_eq!(
                LdrGetDllPath(name.as_ptr(), load | altered, out, reserved),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(reserved.read_unaligned() as usize, 0x1234);
            assert_eq!(
                LdrGetDllPath(to_wide_z("x.dll").as_ptr(), load, out, reserved),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!((raw[0], raw[17]), (0xcc, 0xcc));
            assert_eq!(teb::last_error(), 0x12345678);
        }
    }

    #[test]
    fn executable_and_dll_search_policies_are_distinct() {
        let _state = DirectoryState::reset();
        let old_mode = file::search_path_safe_mode();
        let no_default = "NoDefaultCurrentDirectoryInExePath";
        let old_value = process::get_env(no_default);
        unsafe {
            let mut out = null_mut();
            assert_eq!(RtlSetSearchPathMode(0), STATUS_INVALID_PARAMETER);
            assert_eq!(RtlSetSearchPathMode(1), STATUS_SUCCESS);
            assert!(file::search_path_safe_mode());
            assert_eq!(RtlGetSearchPath(&mut out), STATUS_SUCCESS);
            let safe_path = take_path(out);
            if !old_mode {
                assert_eq!(RtlSetSearchPathMode(0x10000), STATUS_SUCCESS);
            }
            assert!(safe_path.contains(&format!("{WINDOWS_DIR};.;")));
            process::set_env(no_default, Some("1"));
            assert_eq!(
                RtlGetExePath(to_wide_z("app").as_ptr(), &mut out),
                STATUS_SUCCESS
            );
            let no_cwd = take_path(out);
            assert_eq!(
                RtlGetExePath(to_wide_z(r"bin\app").as_ptr(), &mut out),
                STATUS_SUCCESS
            );
            let with_cwd = take_path(out);
            process::set_env(no_default, old_value.as_deref());
            let image = to_wide(&image_path().unwrap_or_default());
            let dir = String::from_utf16_lossy(directory_part(&image));
            let prefix = if dir.is_empty() {
                String::new()
            } else {
                format!("{dir};")
            };
            assert!(no_cwd.starts_with(&format!("{prefix}{SYSTEM_DIR};")));
            assert!(with_cwd.starts_with(&format!("{prefix}.;{SYSTEM_DIR};")));
            assert_eq!(teb::last_error(), 0x12345678);
            assert_eq!(RtlGetSearchPath(null_mut()), STATUS_INVALID_PARAMETER);
            RtlReleasePath(null_mut());
        }
    }

    #[test]
    fn inaccessible_paths_and_outputs_leave_state_and_caller_data_intact() {
        let _state = DirectoryState::reset();
        let invalid = usize::MAX as *mut u16;
        let mut value = UNICODE_STRING {
            len: 2,
            max: 2,
            buf: invalid,
        };
        let mut out = 0x1234usize as LPWSTR;
        let mut handle = 0x5678usize as HMODULE;
        unsafe {
            assert_eq!(LdrSetDllDirectory(&value), STATUS_ACCESS_VIOLATION);
            assert_eq!(LdrSetDllDirectory(invalid.cast()), STATUS_ACCESS_VIOLATION);
            assert_eq!(LdrGetDllDirectory(&mut value), STATUS_ACCESS_VIOLATION);
            assert_eq!(LdrGetDllDirectory(invalid.cast()), STATUS_ACCESS_VIOLATION);
            assert_eq!(value.len, 2);
            assert_eq!(
                LdrAddDllDirectory(&value, &mut handle),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(
                LdrAddDllDirectory(&value, invalid.cast()),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(module::dll_search_paths(), (None, None, Vec::new()));
            assert_eq!(
                LdrGetDllHandleEx(0, null(), null_mut(), &value, &mut handle),
                STATUS_ACCESS_VIOLATION
            );
            let mut name = to_wide(r"dir\file.dll");
            value = UNICODE_STRING {
                len: (name.len() * 2) as u16,
                max: (name.len() * 2) as u16,
                buf: name.as_mut_ptr(),
            };
            assert_eq!(
                LdrGetDllHandleEx(0, invalid, null_mut(), &value, &mut handle),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(
                LdrGetDllHandleEx(0, null(), null_mut(), &value, invalid.cast()),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(RtlGetSearchPath(invalid.cast()), STATUS_ACCESS_VIOLATION);
            assert_eq!(RtlGetExePath(invalid, &mut out), STATUS_ACCESS_VIOLATION);
            assert_eq!(
                LdrGetDllPath(null(), 0, &mut out, invalid.cast()),
                STATUS_ACCESS_VIOLATION
            );
            let mut reserved = out;
            assert_eq!(
                LdrGetDllPath(
                    invalid,
                    module::LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR,
                    &mut out,
                    &mut reserved
                ),
                STATUS_ACCESS_VIOLATION
            );
            assert!(reserved.is_null());
            assert_eq!(out as usize, 0x1234);
            assert_eq!(handle as usize, 0x5678);
            assert_eq!(teb::last_error(), 0x12345678);
        }
    }

    #[test]
    fn module_names_copy_odd_byte_counts_and_reject_invalid_queries() {
        let mut data = [0x23u8; 32];
        let mut out = UNICODE_STRING {
            len: 0,
            max: 5,
            buf: unsafe { data.as_mut_ptr().add(1).cast() },
        };
        let text = to_wide(r"C:\dll");
        unsafe {
            assert_eq!(
                copy_name(&mut out, &text, NameKind::Module),
                STATUS_BUFFER_TOO_SMALL
            );
            assert_eq!(out.len, 5);
            assert_eq!(&data[..7], &[0x23, b'C', 0, b':', 0, b'\\', 0x23]);
            out.max = 14;
            assert_eq!(copy_name(&mut out, &text, NameKind::Module), STATUS_SUCCESS);
            assert_eq!(out.len, 12);
            assert_eq!(out.buf.add(6).read_unaligned(), 0);
            let mut base = 0x1234usize as HMODULE;
            for flags in [3, 7, 8, u32::MAX] {
                assert_eq!(
                    LdrGetDllHandleEx(flags, null(), null_mut(), &out, &mut base),
                    STATUS_INVALID_PARAMETER
                );
                assert_eq!(base as usize, 0x1234);
            }
            assert_eq!(
                LdrGetDllHandleEx(1, null(), null_mut(), null(), &mut base),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(LdrAddRefDll(0, null_mut()), STATUS_INVALID_PARAMETER);
            assert_eq!(LdrAddRefDll(2, base), STATUS_INVALID_PARAMETER);
            assert_eq!(
                LdrGetDllFullName(null_mut(), null_mut()),
                STATUS_INVALID_PARAMETER
            );
        }
    }
}
