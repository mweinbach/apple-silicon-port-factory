//! SetupAPI queries that borrow the runtime registry and read-only file handles.
//! Adapted from Wine 12.0-rc2 dlls/setupapi/misc.c and setupapi.spec.
//! Copyright 2005 Eric Kohl, 2007 Hans Leidekker.
//! SPDX-License-Identifier: LGPL-2.1-or-later
use super::strings::{MyFree, MyMalloc};
use super::{set_err, ERROR_INVALID_PARAMETER};
use crate::advapi32::RegQueryValueExW;
use crate::kernel32::file::{
    CreateFileMappingW, CreateFileW, FindClose, FindFirstFileW, GetFileSizeEx, MapViewOfFile,
    UnmapViewOfFile,
};
use crate::kernel32::memory::PAGE_READONLY;
use crate::kernel32::threads::CloseHandle;
use crate::teb::last_error;
use crate::types::*;
use std::ptr::{null, null_mut};

const GENERIC_READ: u32 = 0x8000_0000;
const FILE_SHARE_READ: u32 = 1;
const OPEN_EXISTING: u32 = 3;
const FILE_MAP_READ: u32 = 4;
const ERROR_FILE_TOO_LARGE: u32 = 223;

pub unsafe extern "win64" fn QueryRegistryValue(
    key: HANDLE,
    name: LPCWSTR,
    out: *mut *mut u8,
    kind: *mut u32,
    bytes: *mut u32,
) -> i32 {
    if out.is_null() || bytes.is_null() {
        return ERROR_INVALID_PARAMETER as i32;
    }
    let mut size = 0;
    let mut ty = 0;
    let status = RegQueryValueExW(key, name, null_mut(), &mut ty, null_mut(), &mut size);
    bytes.write_unaligned(size);
    if status != 0 {
        return status as i32;
    }
    let data = MyMalloc(size);
    if data.is_null() {
        return err::ERROR_NOT_ENOUGH_MEMORY as i32;
    }
    let status = RegQueryValueExW(key, name, null_mut(), &mut ty, data.cast(), &mut size);
    bytes.write_unaligned(size);
    if status != 0 {
        // The value may have grown or been removed between the two calls.
        MyFree(data);
        return status as i32;
    }
    if !kind.is_null() {
        kind.write_unaligned(ty);
    }
    out.write_unaligned(data.cast());
    err::ERROR_SUCCESS as i32
}

pub unsafe extern "win64" fn FileExists(name: LPCWSTR, find_data: *mut u8) -> BOOL {
    if name.is_null() {
        set_err(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let mut data = [0u8; 592]; // WIN32_FIND_DATAW
    let search = FindFirstFileW(name, data.as_mut_ptr());
    if search == INVALID_HANDLE_VALUE || FindClose(search) == FALSE {
        return FALSE;
    }
    if !find_data.is_null() {
        std::ptr::copy_nonoverlapping(data.as_ptr(), find_data, data.len());
    }
    TRUE
}

unsafe fn map_file(file: HANDLE) -> Result<(u32, HANDLE, LPVOID), u32> {
    let mut length = 0;
    if GetFileSizeEx(file, &mut length) == FALSE {
        return Err(last_error());
    }
    // SetupAPI's length is a DWORD. Never map just a truncated low word.
    let length = u32::try_from(length).map_err(|_| ERROR_FILE_TOO_LARGE)?;
    let section = CreateFileMappingW(file, null_mut(), PAGE_READONLY, 0, length, null());
    if section.is_null() {
        return Err(last_error());
    }
    let view = MapViewOfFile(section, FILE_MAP_READ, 0, 0, length as usize);
    if view.is_null() {
        let code = last_error();
        CloseHandle(section);
        return Err(code);
    }
    Ok((length, section, view))
}

pub unsafe extern "win64" fn OpenAndMapFileForRead(
    name: LPCWSTR,
    size: *mut u32,
    file: *mut HANDLE,
    section: *mut HANDLE,
    buffer: *mut LPVOID,
) -> u32 {
    if name.is_null() || size.is_null() || file.is_null() || section.is_null() || buffer.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let handle = CreateFileW(
        name,
        GENERIC_READ,
        FILE_SHARE_READ,
        null_mut(),
        OPEN_EXISTING,
        0,
        null_mut(),
    );
    if handle == INVALID_HANDLE_VALUE {
        file.write_unaligned(INVALID_HANDLE_VALUE);
        return last_error();
    }
    match map_file(handle) {
        Ok((length, mapping, view)) => {
            size.write_unaligned(length);
            file.write_unaligned(handle);
            section.write_unaligned(mapping);
            buffer.write_unaligned(view);
            err::ERROR_SUCCESS
        }
        Err(code) => {
            CloseHandle(handle);
            file.write_unaligned(INVALID_HANDLE_VALUE);
            set_err(code);
            code
        }
    }
}

pub unsafe extern "win64" fn UnmapAndCloseFile(
    file: HANDLE,
    section: HANDLE,
    buffer: LPVOID,
) -> BOOL {
    (UnmapViewOfFile(buffer) != FALSE
        && CloseHandle(section) != FALSE
        && CloseHandle(file) != FALSE) as BOOL
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advapi32::{RegCloseKey, RegOpenKeyExW};
    use crate::strings::{from_wide, to_wide_z};

    #[test]
    fn registry_query_allocates_typed_data_and_leaves_missing_value_unowned() {
        unsafe {
            let root = 0xffff_ffff_8000_0002usize as HANDLE;
            let path = to_wide_z(r"SOFTWARE\Microsoft\NET Framework Setup\NDP\v4\Full");
            let mut key = null_mut();
            assert_eq!(RegOpenKeyExW(root, path.as_ptr(), 0, 0x20019, &mut key), 0);
            let mut raw = [0x55u8; 18];
            let item = raw.as_mut_ptr().add(1).cast::<*mut u8>();
            let ty = raw.as_mut_ptr().add(9).cast::<u32>();
            let size = raw.as_mut_ptr().add(13).cast::<u32>();
            assert_eq!(
                QueryRegistryValue(key, to_wide_z("Release").as_ptr(), item, ty, size),
                0
            );
            assert_eq!((ty.read_unaligned(), size.read_unaligned()), (4, 4));
            let value = item.read_unaligned();
            assert_eq!(value.cast::<u32>().read_unaligned(), 528040);
            MyFree(value.cast());
            item.write_unaligned(null_mut());
            assert_eq!(
                QueryRegistryValue(key, to_wide_z("AbsentSetupValue").as_ptr(), item, ty, size),
                err::ERROR_FILE_NOT_FOUND as i32
            );
            assert_eq!(size.read_unaligned(), 0);
            assert!(item.read_unaligned().is_null());
            assert_eq!((raw[0], raw[17]), (0x55, 0x55));
            assert_eq!(RegCloseKey(key), 0);
        }
    }

    #[test]
    fn file_queries_map_a_read_only_fixture_and_release_both_handles() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let _mount = crate::path::tests::scoped_mount_for_test(r"Q:\SetupMap", root);
        let fixture = std::fs::read(root.join("Cargo.toml")).unwrap();
        let name = to_wide_z(r"Q:\SetupMap\Cargo.toml");
        let missing = to_wide_z(r"Q:\SetupMap\no-such-setup-map.data");
        unsafe {
            let mut data = [0xabu8; 594];
            let find = data.as_mut_ptr().add(1);
            assert_eq!(FileExists(missing.as_ptr(), find), FALSE);
            assert_eq!(data, [0xab; 594]);
            assert_eq!(FileExists(name.as_ptr(), null_mut()), TRUE);
            assert_eq!(FileExists(name.as_ptr(), find), TRUE);
            assert_eq!(from_wide(find.add(44).cast()), "Cargo.toml");
            assert_eq!(
                find.add(32).cast::<u32>().read_unaligned() as usize,
                fixture.len()
            );
            assert_eq!((data[0], data[593]), (0xab, 0xab));

            let mut outputs = [0xa5u8; 30];
            let size = outputs.as_mut_ptr().add(1).cast::<u32>();
            let file = outputs.as_mut_ptr().add(5).cast::<HANDLE>();
            let mapping = outputs.as_mut_ptr().add(13).cast::<HANDLE>();
            let buffer = outputs.as_mut_ptr().add(21).cast::<LPVOID>();
            assert_eq!(
                OpenAndMapFileForRead(name.as_ptr(), null_mut(), file, mapping, buffer),
                ERROR_INVALID_PARAMETER
            );
            assert_ne!(
                OpenAndMapFileForRead(missing.as_ptr(), size, file, mapping, buffer),
                0
            );
            assert_eq!(file.read_unaligned(), INVALID_HANDLE_VALUE);
            assert_eq!(
                OpenAndMapFileForRead(name.as_ptr(), size, file, mapping, buffer),
                0
            );
            let length = size.read_unaligned() as usize;
            let file = file.read_unaligned();
            let mapping = mapping.read_unaligned();
            let buffer = buffer.read_unaligned();
            assert_eq!(length, fixture.len());
            assert_eq!((outputs[0], outputs[29]), (0xa5, 0xa5));
            assert_eq!(
                std::slice::from_raw_parts(buffer.cast::<u8>(), length),
                fixture.as_slice()
            );
            assert_eq!(UnmapAndCloseFile(file, mapping, buffer), TRUE);
            assert_eq!(UnmapAndCloseFile(file, mapping, buffer), FALSE);
            assert_eq!(GetFileSizeEx(file, &mut 0i64), FALSE);
            assert_eq!(last_error(), err::ERROR_INVALID_HANDLE);
            assert!(MapViewOfFile(mapping, FILE_MAP_READ, 0, 0, 1).is_null());
        }
    }

    #[test]
    fn empty_files_report_mapping_failure_without_publishing_partial_outputs() {
        use crate::misc::setupapi::file_sections::tests::TestMount;
        let mut fixture = TestMount::new();
        let name = to_wide_z(&fixture.write("empty.bin", &[]));
        let mut length = 0x1234;
        let mut file = NULL;
        let mut section = 3usize as HANDLE;
        let mut view = 4usize as LPVOID;
        const ERROR_FILE_INVALID: u32 = 1006;
        unsafe {
            assert_eq!(
                OpenAndMapFileForRead(
                    name.as_ptr(),
                    &mut length,
                    &mut file,
                    &mut section,
                    &mut view
                ),
                ERROR_FILE_INVALID
            );
            assert_eq!(last_error(), ERROR_FILE_INVALID);
            assert_eq!(file, INVALID_HANDLE_VALUE);
            assert_eq!((length, section as usize, view as usize), (0x1234, 3, 4));
            assert_eq!(FileExists(name.as_ptr(), null_mut()), TRUE);
        }
    }

    #[test]
    fn setup_read_only_exports_use_pointer_sized_handles() {
        let _: unsafe extern "win64" fn(HANDLE, LPCWSTR, *mut *mut u8, *mut u32, *mut u32) -> i32 =
            QueryRegistryValue;
        let _: unsafe extern "win64" fn(
            LPCWSTR,
            *mut u32,
            *mut HANDLE,
            *mut HANDLE,
            *mut LPVOID,
        ) -> u32 = OpenAndMapFileForRead;
        for (name, target) in [
            ("FileExists", FileExists as *const ()),
            ("QueryRegistryValue", QueryRegistryValue as *const ()),
            ("OpenAndMapFileForRead", OpenAndMapFileForRead as *const ()),
            ("UnmapAndCloseFile", UnmapAndCloseFile as *const ()),
        ] {
            assert_eq!(crate::lookup("setupapi.dll", name), Some(target), "{name}");
        }
    }
}
