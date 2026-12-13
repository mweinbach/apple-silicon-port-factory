//! INF disk-space operations from include/setupapi.h in Wine 12.0-rc2
//! and Microsoft Learn's SetupAddSectionToDiskSpaceListW, SetupAddInstallSectionToDiskSpaceListA,
//! SetupRemoveSectionFromDiskSpaceListA and SetupRemoveInstallSectionFromDiskSpaceListA.
//! Header copyright 2000 James Hatheway and 2007 Juan Lang.
//! SPDX-License-Identifier: LGPL-2.1-or-later
use super::super::file_sections::{self, Action, Kind};
use super::super::inf::SetupGetSourceFileSizeW;
use super::*;
use crate::strings::to_wide_z;
use crate::teb::last_error;
use std::ptr::null;

fn source_size(inf: HANDLE, name: &str) -> Result<i64, u32> {
    let mut bytes = 0;
    let name = to_wide_z(name);
    if unsafe { SetupGetSourceFileSizeW(inf, null(), name.as_ptr(), null(), &mut bytes, 1) }
        == FALSE
    {
        return Err(last_error());
    }
    Ok(i64::from(bytes))
}

// For a file-list section the first INF supplies SourceDisksFiles and the
// optional second INF supplies the list. For an install section the primary
// INF supplies the directives and the second INF is the optional layout.
unsafe fn apply<T: Unit>(
    handle: HANDLE,
    inf: HANDLE,
    second: HANDLE,
    section: *const T,
    operation: Option<u32>,
    remove: bool,
    reserved: LPVOID,
    value: u32,
) -> Result<(), u32> {
    if !reserved.is_null() || value != 0 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let ignore = lists()
        .lock()
        .unwrap()
        .get(&(handle as usize))
        .ok_or(ERROR_INVALID_HANDLE)?
        .ignore_disk;
    let name = T::input(section).ok_or(ERROR_INVALID_PARAMETER)?;
    let (layout, files) = if let Some(op) = operation {
        let kind = match op {
            FILEOP_COPY => Kind::Copy,
            FILEOP_DELETE => Kind::Delete,
            _ => return Err(ERROR_INVALID_PARAMETER),
        };
        (
            if inf.is_null() { second } else { inf },
            file_sections::section(inf, second, &name, kind)?,
        )
    } else {
        (
            if second.is_null() { inf } else { second },
            file_sections::install(inf, &name, false)?,
        )
    };
    // Resolve every path and source size before taking the list lock. A bad
    // final entry must not leave a partially applied section behind.
    let mut entries = Vec::new();
    entries
        .try_reserve_exact(files.len())
        .map_err(|_| err::ERROR_NOT_ENOUGH_MEMORY)?;
    let mut bytes = 0;
    for item in files {
        let path = full_name(&file_sections::join(&item.directory, &item.target))?;
        file_sections::account_bytes(&mut bytes, path.len())?;
        let (op, size) = match item.action {
            Action::Copy { source, .. } => (
                FILEOP_COPY,
                if remove {
                    0
                } else {
                    source_size(layout, &source)?
                },
            ),
            Action::Delete => (FILEOP_DELETE, 0),
            Action::Rename { .. } => return Err(ERROR_INVALID_PARAMETER),
        };
        let existing = if ignore || remove {
            0
        } else {
            existing_size(&path)?
        };
        entries.push((path, make_entry(size, op, existing)?));
    }
    let mut guard = lists().lock().unwrap();
    let list = guard
        .get_mut(&(handle as usize))
        .ok_or(ERROR_INVALID_HANDLE)?;
    if !remove {
        list.files
            .try_reserve(entries.len())
            .map_err(|_| err::ERROR_NOT_ENOUGH_MEMORY)?;
    }
    for (path, entry) in entries {
        if remove {
            list.remove(&path, entry.op);
        } else {
            list.insert(path, entry);
        }
    }
    Ok(())
}

pub unsafe extern "win64" fn SetupAddSectionToDiskSpaceListA(
    handle: HANDLE,
    inf: HANDLE,
    list_inf: HANDLE,
    section: LPCSTR,
    op: u32,
    reserved: LPVOID,
    value: u32,
) -> BOOL {
    result(apply(
        handle,
        inf,
        list_inf,
        section,
        Some(op),
        false,
        reserved,
        value,
    ))
}

pub unsafe extern "win64" fn SetupAddSectionToDiskSpaceListW(
    handle: HANDLE,
    inf: HANDLE,
    list_inf: HANDLE,
    section: LPCWSTR,
    op: u32,
    reserved: LPVOID,
    value: u32,
) -> BOOL {
    result(apply(
        handle,
        inf,
        list_inf,
        section,
        Some(op),
        false,
        reserved,
        value,
    ))
}

pub unsafe extern "win64" fn SetupRemoveSectionFromDiskSpaceListA(
    handle: HANDLE,
    inf: HANDLE,
    list_inf: HANDLE,
    section: LPCSTR,
    op: u32,
    reserved: LPVOID,
    value: u32,
) -> BOOL {
    result(apply(
        handle,
        inf,
        list_inf,
        section,
        Some(op),
        true,
        reserved,
        value,
    ))
}

pub unsafe extern "win64" fn SetupRemoveSectionFromDiskSpaceListW(
    handle: HANDLE,
    inf: HANDLE,
    list_inf: HANDLE,
    section: LPCWSTR,
    op: u32,
    reserved: LPVOID,
    value: u32,
) -> BOOL {
    result(apply(
        handle,
        inf,
        list_inf,
        section,
        Some(op),
        true,
        reserved,
        value,
    ))
}

pub unsafe extern "win64" fn SetupAddInstallSectionToDiskSpaceListA(
    handle: HANDLE,
    inf: HANDLE,
    layout: HANDLE,
    section: LPCSTR,
    reserved: LPVOID,
    value: u32,
) -> BOOL {
    result(apply(
        handle, inf, layout, section, None, false, reserved, value,
    ))
}

pub unsafe extern "win64" fn SetupAddInstallSectionToDiskSpaceListW(
    handle: HANDLE,
    inf: HANDLE,
    layout: HANDLE,
    section: LPCWSTR,
    reserved: LPVOID,
    value: u32,
) -> BOOL {
    result(apply(
        handle, inf, layout, section, None, false, reserved, value,
    ))
}

pub unsafe extern "win64" fn SetupRemoveInstallSectionFromDiskSpaceListA(
    handle: HANDLE,
    inf: HANDLE,
    layout: HANDLE,
    section: LPCSTR,
    reserved: LPVOID,
    value: u32,
) -> BOOL {
    result(apply(
        handle, inf, layout, section, None, true, reserved, value,
    ))
}

pub unsafe extern "win64" fn SetupRemoveInstallSectionFromDiskSpaceListW(
    handle: HANDLE,
    inf: HANDLE,
    layout: HANDLE,
    section: LPCWSTR,
    reserved: LPVOID,
    value: u32,
) -> BOOL {
    result(apply(
        handle, inf, layout, section, None, true, reserved, value,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use file_sections::tests::Fixture;

    #[test]
    fn inf_space_uses_per_file_rounding_and_rolls_back_bad_sections() {
        let fixture = Fixture::new();
        unsafe {
            let disk = SetupCreateDiskSpaceListA(NULL, 0, SPDSL_IGNORE_DISK);
            let mut size = 0;
            assert_eq!(
                SetupAddSectionToDiskSpaceListA(
                    disk,
                    fixture.inf,
                    NULL,
                    b"Copies\0".as_ptr(),
                    FILEOP_COPY,
                    NULL,
                    0
                ),
                TRUE
            );
            assert_eq!(
                SetupQuerySpaceRequiredOnDriveA(disk, b"M:\0".as_ptr(), &mut size, NULL, 0),
                TRUE
            );
            assert_eq!(size, 3 * 4096);
            assert_eq!(
                SetupAddSectionToDiskSpaceListW(
                    disk,
                    fixture.inf,
                    NULL,
                    to_wide_z("UnknownSize").as_ptr(),
                    FILEOP_COPY,
                    NULL,
                    0
                ),
                FALSE
            );
            assert_eq!(
                SetupQuerySpaceRequiredOnDriveA(disk, b"M:\0".as_ptr(), &mut size, NULL, 0),
                TRUE
            );
            assert_eq!(size, 3 * 4096);
            assert_eq!(
                SetupRemoveSectionFromDiskSpaceListW(
                    disk,
                    fixture.inf,
                    NULL,
                    to_wide_z("Copies").as_ptr(),
                    FILEOP_COPY,
                    NULL,
                    0
                ),
                TRUE
            );
            assert_eq!(
                SetupQuerySpaceRequiredOnDriveA(disk, b"M:\0".as_ptr(), &mut size, NULL, 0),
                FALSE
            );
            assert_eq!(last_error(), ERROR_INVALID_DRIVE);
            assert_eq!(
                SetupAddInstallSectionToDiskSpaceListW(
                    disk,
                    fixture.inf,
                    NULL,
                    to_wide_z("Install").as_ptr(),
                    NULL,
                    0
                ),
                TRUE
            );
            assert_eq!(
                SetupQuerySpaceRequiredOnDriveA(disk, b"m:\0".as_ptr(), &mut size, NULL, 0),
                TRUE
            );
            assert_eq!(size, 4 * 4096);
            assert_eq!(
                SetupRemoveInstallSectionFromDiskSpaceListA(
                    disk,
                    fixture.inf,
                    NULL,
                    b"Install\0".as_ptr(),
                    NULL,
                    0
                ),
                TRUE
            );
            assert_eq!(
                SetupQuerySpaceRequiredOnDriveA(disk, b"m:\0".as_ptr(), &mut size, NULL, 0),
                FALSE
            );
            assert_eq!(SetupDestroyDiskSpaceList(disk), TRUE);
        }
        let _: unsafe extern "win64" fn(HANDLE, HANDLE, HANDLE, LPCWSTR, u32, LPVOID, u32) -> BOOL =
            SetupAddSectionToDiskSpaceListW;
        assert_eq!(
            crate::lookup("setupapi.dll", "SetupAddInstallSectionToDiskSpaceListA"),
            Some(SetupAddInstallSectionToDiskSpaceListA as *const ())
        );
    }
}
