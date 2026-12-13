//! DOS name checks and filename-based metadata queries. Adapted from Wine
//! 12.0-rc2, dlls/kernel32/path.c, dlls/kernelbase/file.c, include/winbase.h.
//! Copyright 1993 Erik Bos and John Burton, 1996, 2004 Alexandre Julliard,
//! 2003 Eric Pouech, 2008 Jeff Zaroyko.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;
use crate::ntdll::{RtlInitUnicodeString, RtlIsNameLegalDOS8Dot3, ANSI_STRING, UNICODE_STRING};

pub unsafe extern "win64" fn CheckNameLegalDOS8Dot3W(
    name: LPCWSTR,
    oem: LPSTR,
    capacity: u32,
    spaces: *mut BOOL,
    legal: *mut BOOL,
) -> BOOL {
    if name.is_null() || legal.is_null() {
        return FALSE;
    }

    let mut unicode = UNICODE_STRING {
        len: 0,
        max: 0,
        buf: std::ptr::null_mut(),
    };
    RtlInitUnicodeString(&mut unicode, name);
    let mut output = ANSI_STRING {
        len: 0,
        max: capacity as u16,
        buf: oem,
    };
    let mut has_spaces = 0;
    // The counted OEM name has no terminator. An illegal name or a short
    // OEM buffer changes the legality result, not the API's BOOL return.
    let ok = RtlIsNameLegalDOS8Dot3(
        &unicode,
        if oem.is_null() {
            std::ptr::null_mut()
        } else {
            &mut output
        },
        &mut has_spaces,
    );
    legal.write_unaligned(i32::from(ok));
    if !spaces.is_null() {
        spaces.write_unaligned(i32::from(has_spaces));
    }
    TRUE
}

pub unsafe extern "win64" fn CheckNameLegalDOS8Dot3A(
    name: LPCSTR,
    oem: LPSTR,
    capacity: u32,
    spaces: *mut BOOL,
    legal: *mut BOOL,
) -> BOOL {
    if name.is_null() || legal.is_null() {
        return FALSE;
    }
    CheckNameLegalDOS8Dot3W(
        to_wide_z(&from_ansi(name)).as_ptr(),
        oem,
        capacity,
        spaces,
        legal,
    )
}

pub unsafe extern "win64" fn CreateHardLinkA(new: LPCSTR, existing: LPCSTR, sec: LPVOID) -> BOOL {
    if new.is_null() || existing.is_null() {
        set_err(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let new = to_wide_z(&from_ansi(new));
    let existing = to_wide_z(&from_ansi(existing));
    CreateHardLinkW(new.as_ptr(), existing.as_ptr(), sec)
}

pub unsafe extern "win64" fn CreateSymbolicLinkA(
    link: LPCSTR,
    target: LPCSTR,
    flags: u32,
) -> BOOLEAN {
    if link.is_null() || target.is_null() {
        set_err(err::ERROR_INVALID_PARAMETER);
        return 0;
    }
    let link = to_wide_z(&from_ansi(link));
    let target = to_wide_z(&from_ansi(target));
    CreateSymbolicLinkW(link.as_ptr(), target.as_ptr(), flags)
}

pub(super) fn symbolic_target(link: &str, target: &str) -> Result<PathBuf, u32> {
    // A relative target is relative to the link's parent. Resolve it in
    // guest space first so ".." cannot escape a host mount or bypass the
    // same alias-target checks as an absolute target.
    if !target.starts_with(['\\', '/']) && target.as_bytes().get(1) != Some(&b':') {
        let full = path::absolute(link);
        let (dir, _) = full.rsplit_once('\\').ok_or(err::ERROR_INVALID_NAME)?;
        host_path(&format!(r"{dir}\{target}"))
    } else {
        host_path(target)
    }
}

fn metadata(name: Option<String>) -> Result<std::fs::Metadata, u32> {
    let name = name
        .filter(|s| !s.is_empty())
        .ok_or(err::ERROR_PATH_NOT_FOUND)?;
    if path::device_name(&name).is_some()
        || normalize_pipe_name(&name).is_some()
        || is_raw_device(&name)?
    {
        return Err(err::ERROR_INVALID_NAME);
    }
    win_attrs(&name).map(|(_, m)| m)
}

unsafe fn compressed_size(name: Option<String>, high: *mut u32) -> u32 {
    // As for FileCompressionInfo on the guest volume, files are exposed as
    // uncompressed. Host allocation and host compression are not guest EOF.
    let size = match metadata(name) {
        Ok(m) if m.is_file() => m.len(),
        Ok(m) if m.is_dir() => 0,
        Ok(_) => {
            set_err(err::ERROR_INVALID_FUNCTION);
            return u32::MAX;
        }
        Err(code) => {
            set_err(code);
            return u32::MAX;
        }
    };
    if !high.is_null() {
        high.write_unaligned((size >> 32) as u32);
    }
    if size as u32 == u32::MAX {
        set_err(err::ERROR_SUCCESS);
    }
    size as u32
}

pub unsafe extern "win64" fn GetCompressedFileSizeW(name: LPCWSTR, high: *mut u32) -> u32 {
    compressed_size(from_wide_opt(name), high)
}

pub unsafe extern "win64" fn GetCompressedFileSizeA(name: LPCSTR, high: *mut u32) -> u32 {
    compressed_size(from_ansi_opt(name), high)
}

// Match the guest volume's FileStreamInfo. A regular file has precisely
// one unnamed data stream. Native resource forks and extended attributes
// are never presented as guest alternate data streams.
pub(super) struct StreamSearch;

impl KObject for StreamSearch {
    fn type_name(&self) -> &'static str {
        "FindStream"
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
}

pub unsafe extern "win64" fn FindFirstStreamW(
    name: LPCWSTR,
    level: u32,
    data: LPVOID,
    flags: u32,
) -> HANDLE {
    if name.is_null() || data.is_null() || level != 0 || flags != 0 {
        set_err(err::ERROR_INVALID_PARAMETER);
        return INVALID_HANDLE_VALUE;
    }
    let meta = match metadata(from_wide_opt(name)) {
        Ok(m) if m.is_file() => m,
        Ok(_) => {
            set_err(err::ERROR_HANDLE_EOF);
            return INVALID_HANDLE_VALUE;
        }
        Err(e) => {
            set_err(e);
            return INVALID_HANDLE_VALUE;
        }
    };
    // WIN32_FIND_STREAM_DATA = LARGE_INTEGER followed by WCHAR[296].
    data.cast::<u64>().write_unaligned(meta.len());
    write_wide_buf("::$DATA", data.cast::<u8>().add(8).cast(), 296);
    handles::insert(Arc::new(StreamSearch))
}

pub unsafe extern "win64" fn FindNextStreamW(search: HANDLE, data: LPVOID) -> BOOL {
    let error = if handles::get_as::<StreamSearch>(search).is_none() {
        err::ERROR_INVALID_HANDLE
    } else if data.is_null() {
        err::ERROR_INVALID_PARAMETER
    } else {
        err::ERROR_HANDLE_EOF
    };
    set_err(error);
    FALSE
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};

    #[test]
    fn file_bindings_and_atomic_std_handle_exchange() {
        let set: unsafe extern "win64" fn(u32, HANDLE, *mut HANDLE) -> BOOL = SetStdHandleEx;
        assert_eq!(
            crate::lookup("kernel32.dll", "SetStdHandleEx"),
            Some(set as *const ())
        );
        assert_eq!(
            crate::lookup("kernel32.dll", "ReplaceFile"),
            Some(ReplaceFileW as *const ())
        );
        let sym: unsafe extern "win64" fn(LPCSTR, LPCSTR, u32) -> BOOLEAN = CreateSymbolicLinkA;
        assert_eq!(
            crate::lookup("kernel32.dll", "CreateSymbolicLinkA"),
            Some(sym as *const ())
        );
        unsafe {
            let mut storage = [0xadu8; 10];
            let old = storage.as_mut_ptr().add(1).cast::<HANDLE>();
            let saved = GetStdHandle(STD_ERROR_HANDLE);
            let changed = set(STD_ERROR_HANDLE, null_mut(), old);
            let observed = GetStdHandle(STD_ERROR_HANDLE);
            let restored = set(STD_ERROR_HANDLE, saved, null_mut());
            assert_eq!((changed, observed, restored), (TRUE, null_mut(), TRUE));
            assert_eq!(old.read_unaligned(), saved);
            assert_eq!(set(0, null_mut(), old), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(old.read_unaligned(), saved);
            assert_eq!((storage[0], storage[9]), (0xad, 0xad));
        }
    }

    #[test]
    fn dos_check_distinguishes_invalid_input_and_illegal_names() {
        unsafe {
            let mut output = [0xabu8; 10];
            let spaces = output.as_mut_ptr().add(1).cast::<BOOL>();
            let legal = output.as_mut_ptr().add(5).cast::<BOOL>();
            let mut name = [0xabu8; 34];
            let wide = name.as_mut_ptr().add(1).cast::<u16>();
            let mut oem = [0xadu8; 13];
            write_wide_buf("test est.txt", wide, 16);
            assert_eq!(
                CheckNameLegalDOS8Dot3W(wide, oem.as_mut_ptr(), 12, spaces, legal),
                TRUE
            );
            assert_eq!(
                (spaces.read_unaligned(), legal.read_unaligned()),
                (TRUE, TRUE)
            );
            assert_eq!(&oem, b"TEST EST.TXT\xad");
            assert_eq!(
                CheckNameLegalDOS8Dot3W(wide, oem.as_mut_ptr(), 2, null_mut(), legal),
                TRUE
            );
            assert_eq!(legal.read_unaligned(), FALSE);
            for (name, expected) in [
                ("", TRUE),
                ("a.b.c", FALSE),
                ("foo.txt", TRUE),
                ("folder\\a", FALSE),
                ("long-name.ext", FALSE),
                (".", TRUE),
                ("file.bak1", FALSE),
            ] {
                let input = format!("{name}\0");
                assert_eq!(
                    CheckNameLegalDOS8Dot3A(input.as_ptr(), null_mut(), 0, spaces, legal),
                    TRUE
                );
                assert_eq!(legal.read_unaligned(), expected, "{name}");
            }
            assert_eq!(
                CheckNameLegalDOS8Dot3W(null(), null_mut(), 0, null_mut(), legal),
                FALSE
            );
            assert_eq!(
                CheckNameLegalDOS8Dot3A(b"a\0".as_ptr(), null_mut(), 0, spaces, null_mut()),
                FALSE
            );
            assert_eq!((output[0], output[9]), (0xab, 0xab));
        }
    }

    #[test]
    fn link_size_and_stream_queries_use_guest_mounts_and_typed_searches() {
        let dir = std::env::temp_dir().join(format!("port-file-names-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let _mount = path::tests::scoped_mount_for_test(r"Q:\port-file-names", &dir);
        let _guard = path::tests::snapshot_protected_native_for_test();
        let original = dir.join("original");
        std::fs::write(&original, b"1234567").unwrap();
        let src = b"Q:\\port-file-names\\original\0";
        let hard = b"Q:\\port-file-names\\hard\0";
        let link = b"Q:\\port-file-names\\link\0";
        let root = to_wide_z(r"Q:\port-file-names");
        let wide = to_wide_z(r"Q:\port-file-names\hard");
        unsafe {
            assert_eq!(
                CreateHardLinkA(hard.as_ptr(), src.as_ptr(), null_mut()),
                TRUE
            );
            assert_eq!(
                CreateSymbolicLinkA(link.as_ptr(), b"original\0".as_ptr(), 0),
                1
            );
            let mut data = [0xa5u8; 602];
            let out = data.as_mut_ptr().add(1);
            let high = out.cast::<u32>();
            assert_eq!(GetCompressedFileSizeA(link.as_ptr(), high), 7);
            assert_eq!(high.read_unaligned(), 0);
            assert_eq!(GetCompressedFileSizeW(wide.as_ptr(), null_mut()), 7);
            high.write_unaligned(42);
            assert_eq!(
                GetCompressedFileSizeA(b"Q:\\port-file-names\\gone\0".as_ptr(), high),
                u32::MAX
            );
            assert_eq!(teb::last_error(), err::ERROR_FILE_NOT_FOUND);
            assert_eq!(high.read_unaligned(), 42);
            let search = FindFirstStreamW(wide.as_ptr(), 0, out.cast(), 0);
            assert_ne!(search, INVALID_HANDLE_VALUE);
            assert_eq!(out.cast::<u64>().read_unaligned(), 7);
            assert_eq!(from_wide(out.add(8).cast()), "::$DATA");
            assert_eq!(FindNextFileW(search, out), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(FindNextStreamW(search, out.cast()), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_HANDLE_EOF);
            assert_eq!(FindClose(search), TRUE);
            assert_eq!(FindNextStreamW(search, out.cast()), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(
                FindFirstStreamW(root.as_ptr(), 0, out.cast(), 0),
                INVALID_HANDLE_VALUE
            );
            assert_eq!(teb::last_error(), err::ERROR_HANDLE_EOF);
            assert_eq!(
                FindFirstStreamW(wide.as_ptr(), 1, out.cast(), 0),
                INVALID_HANDLE_VALUE
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!((data[0], data[601]), (0xa5, 0xa5));
            path::protect_native_file(&original);
            let blocked = b"Q:\\port-file-names\\blocked\0";
            assert_eq!(
                CreateHardLinkA(blocked.as_ptr(), src.as_ptr(), null_mut()),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);
            assert_eq!(
                CreateSymbolicLinkA(blocked.as_ptr(), b"original\0".as_ptr(), 0),
                0
            );
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);
            assert!(!dir.join("blocked").exists());
        }
        for item in ["link", "hard", "original"] {
            std::fs::remove_file(dir.join(item)).unwrap();
        }
        std::fs::remove_dir(dir).unwrap();
    }
}
