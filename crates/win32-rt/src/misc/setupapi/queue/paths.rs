//! Platform substitutions for queued sources and extended directory IDs.
//! Signatures from Wine 12.0-rc2 include/setupapi.h (Copyright 2000
//! James Hatheway and 2007 Juan Lang). Semantics from Microsoft Learn's
//! SetupSetPlatformPathOverrideA and SetupSetDirectoryIdExA.
//! SPDX-License-Identifier: LGPL-2.1-or-later
use super::*;
use crate::misc::setupapi::SetupSetDirectoryIdW;
use crate::strings::to_wide_z;
use std::ptr::null;

const SETDIRID_NOT_FULL_PATH: u32 = 1;
const DIRID_USER: u32 = 0x8000;
const DIRID_ABSOLUTE_16BIT: u32 = 0xffff;

static PLATFORM: Mutex<Option<String>> = Mutex::new(None);

unsafe fn set_platform<T: Unit>(value: *const T) -> BOOL {
    let text = T::input(value);
    // A replacement platform is one directory component, never a new root.
    if text
        .as_deref()
        .is_some_and(|name| matches!(name, "" | "." | "..") || name.contains(['/', '\\', ':']))
    {
        return result(Err(ERROR_INVALID_PARAMETER));
    }
    *PLATFORM.lock().unwrap() = text;
    TRUE
}

pub unsafe extern "win64" fn SetupSetPlatformPathOverrideA(value: LPCSTR) -> BOOL {
    set_platform(value)
}

pub unsafe extern "win64" fn SetupSetPlatformPathOverrideW(value: LPCWSTR) -> BOOL {
    set_platform(value)
}

pub(super) fn apply_platform(source: &mut String) {
    let Some(end) = source.rfind(['\\', '/']) else {
        return;
    };
    let start = source[..end]
        .rfind(['\\', '/'])
        .map_or(0, |index| index + 1);
    // This is the target platform of the x86-64 guest, matching the INF
    // SourceDisksFiles.amd64 lookup, regardless of the host architecture.
    if source[start..end].eq_ignore_ascii_case("amd64") {
        if let Some(replacement) = PLATFORM.lock().unwrap().as_deref() {
            source.replace_range(start..end, replacement);
        }
    }
}

unsafe fn set_dir<T: Unit>(
    inf: HANDLE,
    id: u32,
    directory: *const T,
    flags: u32,
    reserved1: u32,
    reserved2: LPVOID,
) -> BOOL {
    if reserved1 != 0
        || !reserved2.is_null()
        || flags & !SETDIRID_NOT_FULL_PATH != 0
        || (id != 0 && id < DIRID_USER)
        || id == DIRID_ABSOLUTE_16BIT
        || id == u32::MAX
    {
        return result(Err(ERROR_INVALID_PARAMETER));
    }
    if id == 0 || directory.is_null() {
        return SetupSetDirectoryIdW(inf, id, null());
    }
    let Some(mut dir) = T::input(directory) else {
        return result(Err(ERROR_INVALID_PARAMETER));
    };
    if flags & SETDIRID_NOT_FULL_PATH == 0 {
        dir = crate::path::absolute(&dir);
    }
    // Appended INFs share the root's user_dirs map and expand references on
    // demand. Reusing the existing association updates the whole graph.
    SetupSetDirectoryIdW(inf, id, to_wide_z(&dir).as_ptr())
}

pub unsafe extern "win64" fn SetupSetDirectoryIdExA(
    inf: HANDLE,
    id: u32,
    directory: LPCSTR,
    flags: u32,
    reserved1: u32,
    reserved2: LPVOID,
) -> BOOL {
    set_dir(inf, id, directory, flags, reserved1, reserved2)
}

pub unsafe extern "win64" fn SetupSetDirectoryIdExW(
    inf: HANDLE,
    id: u32,
    directory: LPCWSTR,
    flags: u32,
    reserved1: u32,
    reserved2: LPVOID,
) -> BOOL {
    set_dir(inf, id, directory, flags, reserved1, reserved2)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::setupapi::{file_sections, file_sections::tests::Fixture};
    use crate::teb::last_error;

    struct Restore(Option<String>);
    impl Drop for Restore {
        fn drop(&mut self) {
            *PLATFORM.lock().unwrap() = self.0.take();
        }
    }

    #[test]
    fn override_only_affects_future_copies_and_the_final_source_directory() {
        let _restore = Restore(PLATFORM.lock().unwrap().take());
        let fixture = Fixture::new();
        unsafe {
            let queue = SetupOpenFileQueue();
            let enqueue = |path| {
                SetupQueueCopyA(
                    queue,
                    b"R:\0".as_ptr(),
                    path,
                    b"x.dat\0".as_ptr(),
                    null(),
                    null(),
                    b"Q:\\dst\0".as_ptr(),
                    null(),
                    0,
                )
            };
            let native = b"src\\AMD64\0".as_ptr();
            assert_eq!(enqueue(native), TRUE);
            let mut value = *b"x86\0";
            assert_eq!(SetupSetPlatformPathOverrideA(value.as_ptr()), TRUE);
            value.fill(0);
            assert_eq!(enqueue(native), TRUE);
            assert_eq!(enqueue(b"amd64\\sub\0".as_ptr()), TRUE);
            assert_eq!(
                SetupSetPlatformPathOverrideW(to_wide_z("alpha").as_ptr()),
                TRUE
            );
            assert_eq!(SetupSetPlatformPathOverrideA(b"..\\bad\0".as_ptr()), FALSE);
            assert_eq!(
                SetupQueueDefaultCopyA(
                    queue,
                    fixture.inf,
                    b"S:\\amd64\0".as_ptr(),
                    b"loose\0".as_ptr(),
                    b"target\0".as_ptr(),
                    0
                ),
                TRUE
            );
            assert_eq!(SetupSetPlatformPathOverrideW(null()), TRUE);
            assert_eq!(enqueue(native), TRUE);
            let snapshot = with_queue(queue, |q| q.clone()).unwrap();
            let names = snapshot
                .copies
                .iter()
                .map(|entry| entry.source.as_str())
                .collect::<Vec<_>>();
            assert_eq!(
                names,
                [
                    r"R:\src\AMD64\x.dat",
                    r"R:\src\x86\x.dat",
                    r"R:\amd64\sub\x.dat",
                    r"S:\alpha\loose",
                    r"R:\src\AMD64\x.dat"
                ]
            );
            assert_eq!(SetupCloseFileQueue(queue), TRUE);
        }
    }

    #[test]
    fn extended_directory_ids_preserve_relative_paths_and_validate_reserved_arguments() {
        let fixture = Fixture::new();
        let inf = fixture.inf;
        let target = || file_sections::destination(inf, Some("Copies"));
        unsafe {
            assert_eq!(
                SetupSetDirectoryIdExA(
                    inf,
                    32769,
                    b"relative\0".as_ptr(),
                    SETDIRID_NOT_FULL_PATH,
                    0,
                    NULL
                ),
                TRUE
            );
            assert_eq!(&*target().unwrap(), r"relative\Extra");
            assert_eq!(
                SetupSetDirectoryIdExW(inf, 32769, to_wide_z(r"S:\stable").as_ptr(), 0, 0, NULL),
                TRUE
            );
            assert_eq!(
                SetupSetDirectoryIdExW(inf, 32769, null(), 0, 1, NULL),
                FALSE
            );
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);
            assert_eq!(SetupSetDirectoryIdExA(inf, 32769, null(), 0, 0, inf), FALSE);
            assert_eq!(
                SetupSetDirectoryIdExA(inf, DIRID_ABSOLUTE_16BIT, null(), 0, 0, NULL),
                FALSE
            );
            assert_eq!(&*target().unwrap(), r"S:\stable\Extra");
            assert_eq!(SetupSetDirectoryIdExW(inf, 0, null(), 0, 0, NULL), TRUE);
            assert!(target().is_err());
        }
        for (name, expected) in [
            (
                "SetupSetDirectoryIdExA",
                SetupSetDirectoryIdExA as *const (),
            ),
            (
                "SetupSetDirectoryIdExW",
                SetupSetDirectoryIdExW as *const (),
            ),
            (
                "SetupSetPlatformPathOverrideA",
                SetupSetPlatformPathOverrideA as *const (),
            ),
            (
                "SetupSetPlatformPathOverrideW",
                SetupSetPlatformPathOverrideW as *const (),
            ),
        ] {
            assert_eq!(
                crate::lookup("setupapi.dll", name),
                Some(expected),
                "{name}"
            );
        }
    }
}
