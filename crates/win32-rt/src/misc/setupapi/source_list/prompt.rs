//! Read-only IDF_CHECKFIRST path of SetupPromptForDisk. Adapted from
//! Wine 12.0-rc2 dlls/setupapi/dialog.c and tests/dialog.c.
//! Copyright 2009 Ricardo Filipe and 2014 Michael Müller.
//! SPDX-License-Identifier: LGPL-2.1-or-later
use super::*;
use crate::kernel32::file::{
    GetDriveTypeW, GetFileAttributesW, FILE_ATTRIBUTE_DIRECTORY, INVALID_FILE_ATTRIBUTES,
};
use crate::misc::setupapi::cfgmgr::copy_units;
use crate::misc::setupapi::{compression::locate, file_sections::join, SetupGetNonInteractiveMode};
use crate::strings::to_wide_z;
use crate::teb::last_error;

const IDF_NOBROWSE: u32 = 1;
const IDF_NOCOMPRESSED: u32 = 8;
const IDF_CHECKFIRST: u32 = 0x100;
const DPROMPT_SUCCESS: u32 = 0;
const DPROMPT_CANCEL: u32 = 1;
const DPROMPT_BUFFERTOOSMALL: u32 = 3;
const DPROMPT_OUTOFMEMORY: u32 = 4;

// Retain the last successful explicit source within this process only.
// An active temporary list has priority and never leaks into this cache.
static LAST: Mutex<Option<String>> = Mutex::new(None);

fn present(path: String) -> Result<(), u32> {
    match unsafe { GetFileAttributesW(to_wide_z(&path).as_ptr()) } {
        INVALID_FILE_ATTRIBUTES => Err(last_error()),
        attrs if attrs & FILE_ATTRIBUTE_DIRECTORY != 0 => Err(ERROR_FILE_NOT_FOUND),
        _ => Ok(()),
    }
}

fn check(path: &str, name: &str, tag: Option<&str>, style: u32) -> Result<(), u32> {
    if let Some(tag) = tag {
        let absolute = crate::path::absolute(path);
        if let Some(root) = absolute.get(..3).filter(|root| root.ends_with(":\\")) {
            if unsafe { GetDriveTypeW(to_wide_z(root).as_ptr()) } == 2 {
                // Removable media can be recognized by its tag alone.
                return present(join(root, tag)).or_else(|_| present(join(path, tag)));
            }
        }
    }
    locate(&join(path, name), style & IDF_NOCOMPRESSED == 0, present)
}

fn filename(name: &str) -> bool {
    !matches!(name, "" | "." | "..")
        && !name.contains(['\\', '/', ':', '*', '?', '"', '|', '<', '>'])
}

fn dialog_unavailable(style: u32) -> u32 {
    log::warn!("SetupPromptForDisk cannot display the requested disk dialog (style={style:#x})");
    ERROR_NOT_SUPPORTED
}

unsafe fn find<T: Unit>(
    directory: *const T,
    file: *const T,
    tag: *const T,
    style: u32,
) -> Result<String, u32> {
    let file = T::input(file)
        .filter(|name| filename(name))
        .ok_or(ERROR_INVALID_PARAMETER)?;
    let tag = T::input(tag).filter(|name| !name.is_empty());
    if tag.as_deref().is_some_and(|name| !filename(name)) {
        return Err(ERROR_INVALID_PARAMETER);
    }
    if style & IDF_CHECKFIRST == 0 {
        return Err(dialog_unavailable(style));
    }
    let explicit = T::input(directory).filter(|s| !s.is_empty());
    let (candidates, temporary, no_browse) = {
        let lists = CURRENT.lock().unwrap();
        let list = lists.as_ref();
        let candidates = if let Some(path) = explicit {
            vec![path]
        } else if let Some(list) = list {
            list.entries
                .iter()
                .map(|entry| entry.display.clone())
                .collect()
        } else {
            LAST.lock().unwrap().iter().cloned().collect()
        };
        (
            candidates,
            list.is_some(),
            list.is_some_and(|l| l.no_browse),
        )
    };
    for candidate in candidates {
        match check(&candidate, &file, tag.as_deref(), style) {
            Ok(()) => {
                if !temporary {
                    *LAST.lock().unwrap() = Some(candidate.clone());
                }
                return Ok(candidate);
            }
            Err(ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND) => (),
            Err(code) => return Err(code),
        }
    }
    // No dialog is available. Distinguish a noninteractive miss from an
    // unsupported request to browse for another disk.
    if no_browse || style & IDF_NOBROWSE != 0 || SetupGetNonInteractiveMode() != FALSE {
        Err(ERROR_FILE_NOT_FOUND)
    } else {
        Err(dialog_unavailable(style))
    }
}

unsafe fn prompt<T: Unit>(
    directory: *const T,
    file: *const T,
    tag: *const T,
    style: u32,
    out: *mut T,
    capacity: u32,
    required: *mut u32,
) -> u32 {
    let path = match find(directory, file, tag, style) {
        Ok(path) => path,
        Err(code) => {
            set_err(code);
            return if code == ERROR_NOT_ENOUGH_MEMORY {
                DPROMPT_OUTOFMEMORY
            } else {
                DPROMPT_CANCEL
            };
        }
    };
    let mut units = T::encode(&path);
    units.push(T::default());
    let Ok(needed) = u32::try_from(units.len()) else {
        set_err(ERROR_NOT_ENOUGH_MEMORY);
        return DPROMPT_OUTOFMEMORY;
    };
    if !required.is_null() {
        required.write_unaligned(needed);
    }
    if !out.is_null() {
        if capacity < needed {
            set_err(ERROR_INSUFFICIENT_BUFFER);
            return DPROMPT_BUFFERTOOSMALL;
        }
        copy_units(out, &units);
    }
    DPROMPT_SUCCESS
}

pub unsafe extern "win64" fn SetupPromptForDiskA(
    _owner: HWND,
    _title: LPCSTR,
    _disk: LPCSTR,
    directory: LPCSTR,
    file: LPCSTR,
    tag: LPCSTR,
    style: u32,
    out: LPSTR,
    capacity: u32,
    required: *mut u32,
) -> u32 {
    prompt(directory, file, tag, style, out, capacity, required)
}

pub unsafe extern "win64" fn SetupPromptForDiskW(
    _owner: HWND,
    _title: LPCWSTR,
    _disk: LPCWSTR,
    directory: LPCWSTR,
    file: LPCWSTR,
    tag: LPCWSTR,
    style: u32,
    out: LPWSTR,
    capacity: u32,
    required: *mut u32,
) -> u32 {
    prompt(directory, file, tag, style, out, capacity, required)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::setupapi::file_sections::tests::TestMount;
    use crate::strings::{from_ansi, from_wide};
    use std::ptr::null;

    #[test]
    fn a_temporary_source_does_not_replace_the_last_process_source() {
        struct RestoreLast(Option<String>);
        impl Drop for RestoreLast {
            fn drop(&mut self) {
                *LAST.lock().unwrap() = self.0.take();
            }
        }
        let _restore = super::super::tests::Restore(CURRENT.lock().unwrap().take());
        let _last = RestoreLast(LAST.lock().unwrap().take());
        let mut mount = TestMount::new();
        mount.write("one.dat", b"present");
        let explicit = format!("{}\\", mount.root);
        let first = to_wide_z(&explicit);
        let temporary = to_wide_z(&mount.root);
        unsafe {
            let mut result = [0u16; 260];
            let mut find = |dir| {
                SetupPromptForDiskW(
                    NULL,
                    null(),
                    null(),
                    dir,
                    to_wide_z("one.dat").as_ptr(),
                    null(),
                    IDF_CHECKFIRST | IDF_NOBROWSE,
                    result.as_mut_ptr(),
                    260,
                    null_mut(),
                )
            };
            assert_eq!(find(null()), DPROMPT_CANCEL);
            assert_eq!(last_error(), ERROR_FILE_NOT_FOUND);
            assert_eq!(find(first.as_ptr()), DPROMPT_SUCCESS);
            assert_eq!(find(null()), DPROMPT_SUCCESS);
            assert_eq!(SetupSetSourceListW(TEMPORARY, &temporary.as_ptr(), 1), TRUE);
            assert_eq!(find(null()), DPROMPT_SUCCESS);
            assert_eq!(from_wide(result.as_ptr()), mount.root);
            assert_eq!(SetupCancelTemporarySourceList(), TRUE);
            assert_eq!(
                SetupPromptForDiskW(
                    NULL,
                    null(),
                    null(),
                    null(),
                    to_wide_z("one.dat").as_ptr(),
                    null(),
                    IDF_CHECKFIRST | IDF_NOBROWSE,
                    result.as_mut_ptr(),
                    260,
                    null_mut()
                ),
                DPROMPT_SUCCESS
            );
            assert_eq!(from_wide(result.as_ptr()), explicit);
        }
    }

    #[test]
    fn check_first_uses_mru_compressed_names_and_exact_character_counts() {
        let mut mount = TestMount::new();
        mount.write("item.ex_", b"present");
        let source = to_wide_z(&mount.root);
        let filename = to_wide_z("item.exe");
        let ansi = format!("{}\0", mount.root);
        let _restore = super::super::tests::Restore(CURRENT.lock().unwrap().take());
        unsafe {
            let missing = format!("{}\\unavailable\0", mount.root);
            let list = [missing.as_ptr(), ansi.as_ptr()];
            assert_eq!(
                SetupSetSourceListA(TEMPORARY | NOBROWSE, list.as_ptr(), 2),
                TRUE
            );
            let mut result = [0xabu8; 522];
            let out = result.as_mut_ptr().add(1).cast::<u16>();
            let mut len = [0xcdu8; 6];
            let required = len.as_mut_ptr().add(1).cast::<u32>();
            let search = |style, dest, cap| {
                SetupPromptForDiskW(
                    NULL,
                    null(),
                    null(),
                    null(),
                    filename.as_ptr(),
                    null(),
                    style,
                    dest,
                    cap,
                    required,
                )
            };
            assert_eq!(search(IDF_CHECKFIRST, null_mut(), 0), DPROMPT_SUCCESS);
            let need = required.read_unaligned();
            assert_eq!(need as usize, source.len());
            assert_eq!(
                search(IDF_CHECKFIRST, out, need - 1),
                DPROMPT_BUFFERTOOSMALL
            );
            assert_eq!(result, [0xab; 522]);
            assert_eq!(search(IDF_CHECKFIRST, out, need), DPROMPT_SUCCESS);
            assert_eq!(from_wide(out), mount.root);
            assert_eq!((result[0], result[1 + source.len() * 2]), (0xab, 0xab));
            assert_eq!(
                search(IDF_CHECKFIRST | IDF_NOCOMPRESSED, out, 260),
                DPROMPT_CANCEL
            );
            assert_eq!(last_error(), ERROR_FILE_NOT_FOUND);
            result.fill(0x7b);
            required.write_unaligned(0x1212);
            assert_eq!(search(0, out, 260), DPROMPT_CANCEL);
            assert_eq!(last_error(), ERROR_NOT_SUPPORTED);
            assert_eq!(result, [0x7b; 522]);
            assert_eq!(required.read_unaligned(), 0x1212);
            assert_eq!((len[0], len[5]), (0xcd, 0xcd));
            mount.write("item.exe", b"ok");
            assert_eq!(
                SetupPromptForDiskA(
                    NULL,
                    null(),
                    null(),
                    ansi.as_ptr(),
                    b"item.exe\0".as_ptr(),
                    null(),
                    IDF_CHECKFIRST | IDF_NOCOMPRESSED,
                    result.as_mut_ptr(),
                    ansi.len() as u32,
                    required
                ),
                DPROMPT_SUCCESS
            );
            assert_eq!(from_ansi(result.as_ptr()), mount.root);
            assert_eq!(required.read_unaligned() as usize, ansi.len());
            assert_eq!(
                SetupPromptForDiskA(
                    NULL,
                    null(),
                    null(),
                    ansi.as_ptr(),
                    null(),
                    null(),
                    IDF_CHECKFIRST,
                    null_mut(),
                    0,
                    null_mut()
                ),
                DPROMPT_CANCEL
            );
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);
            assert_eq!(SetupCancelTemporarySourceList(), TRUE);
        }
        assert_eq!(
            crate::lookup("setupapi.dll", "SetupPromptForDiskW"),
            Some(SetupPromptForDiskW as *const ())
        );
        assert_eq!(
            crate::lookup("setupapi.dll", "SetupPromptForDiskA"),
            Some(SetupPromptForDiskA as *const ())
        );
    }
}
