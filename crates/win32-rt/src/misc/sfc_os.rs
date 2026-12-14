//! Local Windows Resource Protection queries for the guest.
//!
//! Adapted from Wine 12.0-rc2 dlls/sfc_os/sfc_os.c, sfc_os.spec and
//! include/{sfc,srrestoreptapi}.h. Copyright 2006 Detlef Riekenberg,
//! 2008 Paul Vriens (LGPL-2.1-or-later).
//! Microsoft Learn's sfc.h contracts define the reserved RPC handle,
//! PROTECTED_FILE_DATA cursor and the four permitted registry roots.

use crate::kernel32::memory::{self, inaccessible, read_terminated_bytes};
use crate::strings::{write_wide_buf, wupper};
use crate::types::{err, BOOL, FALSE, HANDLE, LPCSTR, LPCWSTR, LPSTR, TRUE};

// These compatibility exports have exactly three behaviors in the
// Windows x64 SFC_OS 10.0.26100.1 export table (see WINE_BINDINGS.md).
// None of the three entry points reads arguments, writes memory, contacts
// a service, or changes LastError. In particular 120 is a returned DWORD.
// The two void entries have no defined return value. The SFC forwarders
// must not accidentally invoke an exception thunk or another DLL's API.
unsafe extern "win64" fn retired_status() -> u32 {
    err::ERROR_CALL_NOT_IMPLEMENTED
}

unsafe extern "win64" fn retired_cleanup() {}

unsafe extern "win64" fn retired_unavailable() -> u32 {
    0
}

use crate::{Export, Ptr};

#[rustfmt::skip]
pub static EXTRA_EXPORTS: &[Export] = &[
    Export { name: "SfcClose", ptr: Ptr(retired_cleanup as *const ()) },
    Export { name: "SfcFileException", ptr: Ptr(retired_unavailable as *const ()) },
    Export { name: "SfcInitProt", ptr: Ptr(retired_status as *const ()) },
    Export { name: "SfcInitiateScan", ptr: Ptr(retired_unavailable as *const ()) },
    Export { name: "SfcInstallProtectedFiles", ptr: Ptr(retired_unavailable as *const ()) },
    Export { name: "SfcTerminateWatcherThread", ptr: Ptr(retired_cleanup as *const ()) },
    Export { name: "SfpDeleteCatalog", ptr: Ptr(retired_status as *const ()) },
    Export { name: "SfpInstallCatalog", ptr: Ptr(retired_status as *const ()) },
];
pub static ORDINALS: &[(u16, &str)] = &[];

mod retail;
pub use retail::{BeginFileMapEnumeration, CloseFileMapEnumeration, GetNextFileMapContent};
// @exports BeginFileMapEnumeration CloseFileMapEnumeration GetNextFileMapContent

const MAX_PATH: usize = 260;
const MAX_NAME_UNITS: usize = 32_768; // UNICODE_STRING_MAX_CHARS plus the terminator
const KEY_WOW64_64KEY: u32 = 0x0100;
const KEY_WOW64_32KEY: u32 = 0x0200;
const HKEY_CLASSES_ROOT: u32 = 0x8000_0000;
const HKEY_USERS: u32 = 0x8000_0003;

#[repr(C)]
pub struct ProtectedFileData {
    file_name: [u16; MAX_PATH],
    file_number: u32,
}
const _: () = assert!(std::mem::size_of::<ProtectedFileData>() == 524);
const _: () = assert!(std::mem::offset_of!(ProtectedFileData, file_number) == 520);

struct ProtectedKey {
    root: u32,
    view: u32,
    path: &'static str,
}

struct Inventory {
    files: &'static [&'static str],
    keys: &'static [ProtectedKey],
}

// This runtime installs no guest WRP catalog. Host permissions, bundled
// DLLs and registry ACLs confer no Windows protection entries.
const LOCAL: Inventory = Inventory {
    files: &[],
    keys: &[],
};

fn fail(code: u32) -> BOOL {
    crate::teb::set_last_error(code);
    FALSE
}

fn name_bytes(name: LPCWSTR) -> Result<Vec<u8>, u32> {
    read_terminated_bytes::<2>(name as usize, MAX_NAME_UNITS).map_err(|e| match e {
        err::ERROR_INSUFFICIENT_BUFFER => err::ERROR_INVALID_NAME,
        _ => e,
    })
}

fn units(name: &[u8]) -> impl Iterator<Item = u16> + '_ {
    name.chunks_exact(2)
        .map(|p| u16::from_le_bytes([p[0], p[1]]))
}

fn file_unit(c: u16) -> u16 {
    if c == b'/' as u16 {
        b'\\' as u16
    } else {
        wupper(c)
    }
}

impl Inventory {
    fn protects_file(&self, name: &[u8]) -> bool {
        self.files.iter().any(|file| {
            units(name)
                .map(file_unit)
                .eq(file.encode_utf16().map(file_unit))
        })
    }

    fn protects_key(&self, root: u32, view: u32, name: &[u8]) -> bool {
        // WRP also protects descendants of a protected key, even before
        // a particular child exists. Match whole registry components.
        self.keys.iter().any(|key| {
            if key.root != root || key.view != view {
                return false;
            }
            let mut rest = units(name).map(wupper);
            key.path.is_empty()
                || (key
                    .path
                    .encode_utf16()
                    .all(|u| rest.next() == Some(wupper(u)))
                    && matches!(rest.next(), None | Some(0x5c)))
        })
    }

    unsafe fn next_file(&self, data: *mut ProtectedFileData) -> BOOL {
        if data.is_null() {
            return fail(err::ERROR_INVALID_PARAMETER);
        }
        let len = std::mem::size_of::<ProtectedFileData>();
        if inaccessible(data as usize, len, false).is_some()
            || inaccessible(data as usize, len, true).is_some()
        {
            return fail(err::ERROR_NOACCESS);
        }
        // Read only the caller's cursor. FileName may be uninitialized.
        let number = std::ptr::addr_of_mut!((*data).file_number);
        let index = number.read_unaligned();
        let Some(file) = self.files.get(index as usize) else {
            return fail(err::ERROR_NO_MORE_FILES);
        };
        let Some(next) = index.checked_add(1) else {
            return fail(err::ERROR_NO_MORE_FILES);
        };
        let name = std::ptr::addr_of_mut!((*data).file_name).cast::<u16>();
        if !write_wide_buf(file, name, MAX_PATH).0 {
            return fail(err::ERROR_INSUFFICIENT_BUFFER);
        }
        number.write_unaligned(next);
        TRUE
    }
}

pub unsafe extern "win64" fn SfcGetNextProtectedFile(
    rpc: HANDLE,
    data: *mut ProtectedFileData,
) -> BOOL {
    if !rpc.is_null() {
        return fail(err::ERROR_INVALID_HANDLE);
    }
    LOCAL.next_file(data)
}

pub unsafe extern "win64" fn SfcIsFileProtected(rpc: HANDLE, file: LPCWSTR) -> BOOL {
    if !rpc.is_null() {
        return fail(err::ERROR_INVALID_HANDLE);
    }
    if file.is_null() {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    match name_bytes(file) {
        Err(code) => fail(code),
        Ok(name) if name.is_empty() => fail(err::ERROR_INVALID_NAME),
        Ok(name) if LOCAL.protects_file(&name) => TRUE,
        Ok(_) => fail(err::ERROR_FILE_NOT_FOUND),
    }
}

pub unsafe extern "win64" fn SfcIsKeyProtected(key: HANDLE, subkey: LPCWSTR, sam: u32) -> BOOL {
    // Match advapi32's sign- and zero-extended HKEY constants. SFC accepts
    // only HKCR, HKCU, HKLM and HKU, even if an open key handle is valid.
    let bits = key as usize;
    let root = bits as u32;
    if !matches!(bits >> 32, 0 | 0xffff_ffff) || !(HKEY_CLASSES_ROOT..=HKEY_USERS).contains(&root) {
        return fail(err::ERROR_INVALID_HANDLE);
    }
    let view = match sam {
        0 | KEY_WOW64_64KEY => KEY_WOW64_64KEY,
        KEY_WOW64_32KEY => KEY_WOW64_32KEY,
        _ => return fail(err::ERROR_INVALID_PARAMETER),
    };
    let name = if subkey.is_null() {
        Vec::new()
    } else {
        match name_bytes(subkey) {
            Ok(name) => name,
            Err(code) => return fail(code),
        }
    };
    if LOCAL.protects_key(root, view, &name) {
        TRUE
    } else {
        fail(err::ERROR_FILE_NOT_FOUND)
    }
}

// Wine has a DWORD argument and a zero return on the no-server path.
// This is the anonymous SFC #3 forward. Never return a live RPC handle.
pub unsafe extern "win64" fn SfcConnectToServer(_reserved: u32) -> u32 {
    // Windows x64 shares the unavailable entry with the retired scans.
    retired_unavailable()
}

pub unsafe extern "win64" fn SfpVerifyFile(file: LPCSTR, error: LPSTR, size: u32) -> BOOL {
    if file.is_null() || (size != 0 && error.is_null()) {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    match read_terminated_bytes::<1>(file as usize, MAX_NAME_UNITS) {
        Err(e) => return fail(e),
        Ok(name) if name.is_empty() => return fail(err::ERROR_INVALID_NAME),
        Ok(_) => (),
    }
    // No guest WRP catalog can verify this file. Respect the Wine failure
    // contract and leave the caller's error string untouched.
    log::warn!("SfpVerifyFile: no WRP catalog (ERROR_CALL_NOT_IMPLEMENTED)");
    fail(err::ERROR_CALL_NOT_IMPLEMENTED)
}

const ERROR_SERVICE_DISABLED: u32 = 1058;

// srrestoreptapi.h packs RESTOREPOINTINFO and STATEMGRSTATUS at one byte.
// Microsoft Learn, STATEMGRSTATUS: nStatus carries ERROR_SERVICE_DISABLED
// when System Restore is disabled. A sequence number exists only on success.
unsafe fn restore_point(spec: *const u8, size: usize, status: *mut u8) -> BOOL {
    if spec.is_null() || status.is_null() {
        return fail(err::ERROR_INVALID_PARAMETER);
    }
    if !memory::guest_io_accessible(spec as usize, size, false)
        || !memory::guest_io_accessible(status as usize, 12, true)
    {
        return fail(err::ERROR_NOACCESS);
    }
    let mut event = [0; 4];
    if memory::read_guest_io_bytes(spec, &mut event).is_err() {
        return fail(err::ERROR_NOACCESS);
    }
    let code = match u32::from_le_bytes(event) {
        100..=103 => ERROR_SERVICE_DISABLED, // BEGIN/END[_NESTED]_SYSTEM_CHANGE
        _ => err::ERROR_INVALID_PARAMETER,
    };
    if memory::write_guest_io_bytes(status, &code.to_le_bytes()).is_err() {
        return fail(err::ERROR_NOACCESS);
    }
    FALSE
}

pub unsafe extern "win64" fn SRSetRestorePointA(spec: *const u8, status: *mut u8) -> BOOL {
    restore_point(spec, 16 + 64, status)
}

pub unsafe extern "win64" fn SRSetRestorePointW(spec: *const u8, status: *mut u8) -> BOOL {
    restore_point(spec, 16 + 256 * 2, status)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::teb::last_error;
    use std::ptr::{null, null_mut};

    #[test]
    fn disabled_restore_reports_packed_status_without_fabricating_a_sequence() {
        unsafe {
            let mut spec = [0u8; 530];
            let mut out = [0xa5u8; 14];
            let raw = spec.as_mut_ptr().add(1);
            let status = out.as_mut_ptr().add(1);
            for call in [
                SRSetRestorePointA as unsafe extern "win64" fn(_, _) -> _,
                SRSetRestorePointW,
            ] {
                for event in [99u32, 100, 101, 102, 103, 104] {
                    raw.cast::<u32>().write_unaligned(event);
                    crate::teb::set_last_error(0xace);
                    assert_eq!(call(raw, status), FALSE);
                    assert_eq!(last_error(), 0xace);
                    let expected = if (100..=103).contains(&event) {
                        ERROR_SERVICE_DISABLED
                    } else {
                        err::ERROR_INVALID_PARAMETER
                    };
                    assert_eq!(status.cast::<u32>().read_unaligned(), expected);
                    assert_eq!(out[0], 0xa5);
                    assert_eq!(&out[5..], &[0xa5; 9]);
                }
                let before = out;
                assert_eq!(call(null(), status), FALSE);
                assert_eq!(last_error(), err::ERROR_INVALID_PARAMETER);
                assert_eq!(call(raw, null_mut()), FALSE);
                assert_eq!(last_error(), err::ERROR_INVALID_PARAMETER);
                assert_eq!(call(raw, usize::MAX as *mut _), FALSE);
                assert_eq!(last_error(), err::ERROR_NOACCESS);
                assert_eq!(out, before);
            }
        }
    }

    #[test]
    fn verification_rejects_empty_names_and_preserves_error_string() {
        unsafe {
            let mut error = [0xabu8; 12];
            assert_eq!(SfpVerifyFile(b"\0".as_ptr(), error.as_mut_ptr(), 12), FALSE);
            assert_eq!(last_error(), err::ERROR_INVALID_NAME);
            assert_eq!(
                SfpVerifyFile(b"local.txt\0".as_ptr(), error.as_mut_ptr(), 12),
                FALSE
            );
            assert_eq!(last_error(), err::ERROR_CALL_NOT_IMPLEMENTED);
            assert_eq!(error, [0xab; 12]);
        }
    }

    fn wide_bytes(text: &str) -> Vec<u8> {
        text.encode_utf16().flat_map(u16::to_le_bytes).collect()
    }

    #[test]
    fn file_query_checks_the_reserved_handle_and_bounded_wide_name() {
        unsafe {
            let mut bytes = vec![0xab];
            bytes.extend(wide_bytes("C:\\Windows\\System32\\kernel32.dll\0"));
            let name = bytes.as_ptr().add(1).cast();
            assert_eq!(SfcIsFileProtected(null_mut(), name), FALSE);
            assert_eq!(last_error(), err::ERROR_FILE_NOT_FOUND);

            let bad = usize::MAX as LPCWSTR;
            assert_eq!(SfcIsFileProtected(1usize as HANDLE, bad), FALSE);
            assert_eq!(last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(SfcIsFileProtected(null_mut(), bad), FALSE);
            assert_eq!(last_error(), err::ERROR_NOACCESS);
            assert_eq!(SfcIsFileProtected(null_mut(), null()), FALSE);
            assert_eq!(last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(SfcIsFileProtected(null_mut(), [0u16].as_ptr()), FALSE);
            assert_eq!(last_error(), err::ERROR_INVALID_NAME);
            let unterminated = vec![b'x' as u16; MAX_NAME_UNITS];
            assert_eq!(SfcIsFileProtected(null_mut(), unterminated.as_ptr()), FALSE);
            assert_eq!(last_error(), err::ERROR_INVALID_NAME);
        }
    }

    #[test]
    fn empty_enumeration_preserves_the_whole_unaligned_record() {
        unsafe {
            let mut bytes = [0xabu8; 526];
            let data = bytes.as_mut_ptr().add(1).cast::<ProtectedFileData>();
            for index in [0, 1, u32::MAX] {
                std::ptr::addr_of_mut!((*data).file_number).write_unaligned(index);
                let before = bytes;
                assert_eq!(SfcGetNextProtectedFile(null_mut(), data), FALSE);
                assert_eq!(last_error(), err::ERROR_NO_MORE_FILES);
                assert_eq!(bytes, before);
            }
            assert_eq!(SfcGetNextProtectedFile(1usize as HANDLE, data), FALSE);
            assert_eq!(last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(SfcGetNextProtectedFile(null_mut(), null_mut()), FALSE);
            assert_eq!(last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(
                SfcGetNextProtectedFile(null_mut(), usize::MAX as *mut _),
                FALSE
            );
            assert_eq!(last_error(), err::ERROR_NOACCESS);

            // The legacy record is in/out, including at the end of the list.
            static READ_ONLY: [u8; 524] = [0x77; 524];
            let data = READ_ONLY.as_ptr().cast_mut().cast();
            assert_eq!(SfcGetNextProtectedFile(null_mut(), data), FALSE);
            assert_eq!(last_error(), err::ERROR_NOACCESS);
        }
    }

    #[test]
    fn only_four_predefined_roots_and_the_two_registry_views_are_supported() {
        unsafe {
            let mut bytes = vec![0x55];
            bytes.extend(wide_bytes("Software\\Example\0"));
            let name = bytes.as_ptr().add(1).cast::<u16>();
            for root in HKEY_CLASSES_ROOT..=HKEY_USERS {
                for bits in [root as usize, root as i32 as usize] {
                    for view in [0, KEY_WOW64_32KEY, KEY_WOW64_64KEY] {
                        for subkey in [null(), name] {
                            assert_eq!(SfcIsKeyProtected(bits as HANDLE, subkey, view), FALSE);
                            assert_eq!(last_error(), err::ERROR_FILE_NOT_FOUND);
                        }
                    }
                }
            }
            for invalid in [0usize, 1, 0x8000_0004, 0x8000_0005, 0x1234_5678_8000_0002] {
                assert_eq!(SfcIsKeyProtected(invalid as HANDLE, null(), 0), FALSE);
                assert_eq!(last_error(), err::ERROR_INVALID_HANDLE);
            }
            let hklm = 0x8000_0002usize as HANDLE;
            for invalid in [1, 0x300, 0x20019, u32::MAX] {
                assert_eq!(SfcIsKeyProtected(hklm, null(), invalid), FALSE);
                assert_eq!(last_error(), err::ERROR_INVALID_PARAMETER);
            }
            assert_eq!(SfcIsKeyProtected(hklm, usize::MAX as LPCWSTR, 0), FALSE);
            assert_eq!(last_error(), err::ERROR_NOACCESS);
        }
    }

    #[test]
    fn private_inventory_exercises_cursor_and_key_inheritance() {
        // Synthetic records are confined to this test. The exported inventory
        // remains empty throughout.
        const ROOT: u32 = 0x8000_0002;
        const FILE: &str = r"C:\Example\File.ext";
        const INVENTORY: Inventory = Inventory {
            files: &[FILE],
            keys: &[ProtectedKey {
                root: ROOT,
                view: KEY_WOW64_64KEY,
                path: r"Software\Example",
            }],
        };
        assert!(INVENTORY.protects_file(&wide_bytes("c:/example/FILE.EXT")));
        assert!(!INVENTORY.protects_file(&wide_bytes("c:/example/file.ext2")));
        let key = |s: &str| INVENTORY.protects_key(ROOT, KEY_WOW64_64KEY, &wide_bytes(s));
        assert!(key(r"SOFTWARE\Example"));
        assert!(key(r"Software\example\Child"));
        assert!(!key(r"Software\Examples"));
        assert!(!key("Software"));
        let exact = wide_bytes(r"Software\Example");
        assert!(!INVENTORY.protects_key(ROOT, KEY_WOW64_32KEY, &exact));
        assert!(!INVENTORY.protects_key(HKEY_USERS, KEY_WOW64_64KEY, &exact));

        unsafe {
            let mut bytes = [0x44u8; 526];
            let data = bytes.as_mut_ptr().add(1).cast::<ProtectedFileData>();
            let cursor = std::ptr::addr_of_mut!((*data).file_number);
            cursor.write_unaligned(0);
            assert_eq!(INVENTORY.next_file(data), TRUE);
            assert_eq!(cursor.read_unaligned(), 1);
            assert_eq!(crate::strings::from_wide(data.cast()), FILE);
            assert_eq!([bytes[0], bytes[525]], [0x44; 2]);
            let before = bytes;
            assert_eq!(INVENTORY.next_file(data), FALSE);
            assert_eq!(last_error(), err::ERROR_NO_MORE_FILES);
            assert_eq!(bytes, before);
        }
    }
}
