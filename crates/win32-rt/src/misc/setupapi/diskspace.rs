//! Read-only disk space accounting in the guest drive namespace.
//! Adapted from Wine 12.0-rc2 dlls/setupapi/diskspace.c (copyright 2004
//! CodeWeavers, Aric Stewart), include/setupapi.h and the Windows observations
//! in dlls/setupapi/tests/diskspace.c (copyright 2010 Andrew Nguyen).
//! Header copyright 2000 James Hatheway and 2007 Juan Lang.
//! SPDX-License-Identifier: LGPL-2.1-or-later
use super::cfgmgr::{copy_units, Unit};
use super::{set_err, ERROR_INSUFFICIENT_BUFFER, ERROR_INVALID_HANDLE, ERROR_INVALID_PARAMETER};
use crate::kernel32::file::{GetFileAttributesExW, FILE_ATTRIBUTE_DIRECTORY};
use crate::strings::to_wide_z;
use crate::types::*;
use std::collections::HashMap;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

mod sections;
pub use sections::*;

const SPDSL_IGNORE_DISK: u32 = 1;
const FILEOP_COPY: u32 = 0;
const FILEOP_DELETE: u32 = 2;
const ERROR_INVALID_DRIVE: u32 = 15;
const ERROR_ARITHMETIC_OVERFLOW: u32 = 534;

#[derive(Clone, Copy)]
struct Entry {
    op: u32,
    delta: i64,
}

#[derive(Clone)]
struct List {
    ignore_disk: bool,
    files: HashMap<String, Entry>,
    adjustments: HashMap<u8, i64>,
}

impl List {
    fn insert(&mut self, name: String, entry: Entry) {
        // A following delete does not cancel an already queued copy.
        if entry.op == FILEOP_DELETE
            && self
                .files
                .get(&name)
                .is_some_and(|old| old.op == FILEOP_COPY)
        {
            return;
        }
        self.files.insert(name, entry);
    }

    fn remove(&mut self, name: &str, op: u32) -> u32 {
        if self.files.get(name).is_some_and(|entry| entry.op == op) {
            self.files.remove(name);
            err::ERROR_SUCCESS
        } else if self.drives() & (1 << (name.as_bytes()[0] - b'A')) == 0 {
            ERROR_INVALID_DRIVE
        } else {
            err::ERROR_INVALID_NAME
        }
    }

    fn drives(&self) -> u32 {
        self.files
            .keys()
            .map(|file| file.as_bytes()[0])
            .chain(self.adjustments.keys().copied())
            .fold(0, |mask, drive| mask | (1 << (drive - b'A')))
    }

    fn required(&self, drive: u8) -> Result<i64, u32> {
        // Sum in a wider type so HashMap iteration order cannot affect overflow.
        let mut total = self.adjustments.get(&drive).copied().map(i128::from);
        for (file, entry) in &self.files {
            if file.as_bytes()[0] == drive {
                *total.get_or_insert(0i128) += i128::from(entry.delta);
            }
        }
        i64::try_from(total.ok_or(ERROR_INVALID_DRIVE)?).map_err(|_| ERROR_ARITHMETIC_OVERFLOW)
    }
}

fn lists() -> &'static Mutex<HashMap<usize, List>> {
    static LISTS: OnceLock<Mutex<HashMap<usize, List>>> = OnceLock::new();
    LISTS.get_or_init(Default::default)
}

fn register(list: List) -> HANDLE {
    static NEXT: AtomicUsize = AtomicUsize::new(0x4453_0000_0001);
    let handle = NEXT.fetch_add(1, Ordering::Relaxed);
    lists().lock().unwrap().insert(handle, list);
    handle as HANDLE
}

fn result(status: Result<(), u32>) -> BOOL {
    set_err(status.err().unwrap_or(0));
    status.is_ok() as BOOL
}

pub unsafe extern "win64" fn SetupCreateDiskSpaceListW(
    reserved: LPVOID,
    value: u32,
    flags: u32,
) -> HANDLE {
    if !reserved.is_null() || value != 0 || flags & !SPDSL_IGNORE_DISK != 0 {
        set_err(ERROR_INVALID_PARAMETER);
        return null_mut();
    }
    register(List {
        ignore_disk: flags & SPDSL_IGNORE_DISK != 0,
        files: HashMap::new(),
        adjustments: HashMap::new(),
    })
}

pub unsafe extern "win64" fn SetupCreateDiskSpaceListA(
    reserved: LPVOID,
    value: u32,
    flags: u32,
) -> HANDLE {
    SetupCreateDiskSpaceListW(reserved, value, flags)
}

pub unsafe extern "win64" fn SetupDuplicateDiskSpaceListW(
    handle: HANDLE,
    reserved: LPVOID,
    value: u32,
    flags: u32,
) -> HANDLE {
    if !reserved.is_null() || value != 0 || flags != 0 {
        set_err(ERROR_INVALID_PARAMETER);
        return null_mut();
    }
    let copy = lists().lock().unwrap().get(&(handle as usize)).cloned();
    let Some(copy) = copy else {
        set_err(ERROR_INVALID_HANDLE);
        return null_mut();
    };
    register(copy)
}

pub unsafe extern "win64" fn SetupDuplicateDiskSpaceListA(
    handle: HANDLE,
    reserved: LPVOID,
    value: u32,
    flags: u32,
) -> HANDLE {
    SetupDuplicateDiskSpaceListW(handle, reserved, value, flags)
}

pub unsafe extern "win64" fn SetupDestroyDiskSpaceList(handle: HANDLE) -> BOOL {
    if lists().lock().unwrap().remove(&(handle as usize)).is_none() {
        set_err(ERROR_INVALID_HANDLE);
        return FALSE;
    }
    TRUE
}

fn full_name(name: &str) -> Result<String, u32> {
    if name.is_empty() {
        return Err(err::ERROR_INVALID_NAME);
    }
    // Reject UNC and device prefixes before absolute() can strip them.
    if name.replace('/', "\\").starts_with("\\\\") || name.ends_with(['\\', '/']) {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let full = crate::path::absolute(name);
    let bytes = full.as_bytes();
    if bytes.len() <= 3 || !bytes[0].is_ascii_uppercase() || &bytes[1..3] != b":\\" {
        return Err(ERROR_INVALID_PARAMETER);
    }
    Ok(full)
}

fn aligned(size: i64) -> Result<i64, u32> {
    size.checked_add(4095)
        .map(|n| n & !4095)
        .ok_or(ERROR_ARITHMETIC_OVERFLOW)
}

fn existing_size(name: &str) -> Result<i64, u32> {
    // WIN32_FILE_ATTRIBUTE_DATA has a DWORD of attributes, three FILETIMEs
    // and the high and low DWORDs of the size. Go through the guest metadata
    // API so a list observes the same mappings as CreateFileW.
    let mut info = [0u32; 9];
    if unsafe { GetFileAttributesExW(to_wide_z(name).as_ptr(), 0, info.as_mut_ptr().cast()) }
        == FALSE
        || info[0] & FILE_ATTRIBUTE_DIRECTORY != 0
    {
        return Ok(0);
    }
    let length = (u64::from(info[7]) << 32) | u64::from(info[8]);
    i64::try_from(length).map_err(|_| ERROR_ARITHMETIC_OVERFLOW)
}

fn make_entry(size: i64, op: u32, existing: i64) -> Result<Entry, u32> {
    let new_size = match op {
        FILEOP_COPY => aligned(size)?,
        FILEOP_DELETE => 0,
        _ => return Err(ERROR_INVALID_PARAMETER),
    };
    let delta = new_size
        .checked_sub(aligned(existing)?)
        .ok_or(ERROR_ARITHMETIC_OVERFLOW)?;
    Ok(Entry { op, delta })
}

unsafe fn add<T: Unit>(
    handle: HANDLE,
    name: *const T,
    size: i64,
    op: u32,
    reserved: LPVOID,
    value: u32,
) -> Result<(), u32> {
    if !reserved.is_null() || value != 0 || !matches!(op, FILEOP_COPY | FILEOP_DELETE) {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let ignore = lists()
        .lock()
        .unwrap()
        .get(&(handle as usize))
        .ok_or(ERROR_INVALID_HANDLE)?
        .ignore_disk;
    let full = full_name(&T::input(name).ok_or(err::ERROR_INVALID_NAME)?)?;
    // Snapshot the allocation when the operation is added. Queries never
    // rescan the host, and SPDSL_IGNORE_DISK doesn't touch the filesystem.
    let existing = if ignore { 0 } else { existing_size(&full)? };
    let entry = make_entry(size, op, existing)?;
    lists()
        .lock()
        .unwrap()
        .get_mut(&(handle as usize))
        .ok_or(ERROR_INVALID_HANDLE)?
        .insert(full, entry);
    Ok(())
}

pub unsafe extern "win64" fn SetupAddToDiskSpaceListA(
    handle: HANDLE,
    name: LPCSTR,
    size: i64,
    op: u32,
    reserved: LPVOID,
    value: u32,
) -> BOOL {
    result(add(handle, name, size, op, reserved, value))
}

pub unsafe extern "win64" fn SetupAddToDiskSpaceListW(
    handle: HANDLE,
    name: LPCWSTR,
    size: i64,
    op: u32,
    reserved: LPVOID,
    value: u32,
) -> BOOL {
    result(add(handle, name, size, op, reserved, value))
}

// The Wine 12 spec marks adjustment and removal as stubs. Implement the
// SDK contracts from Microsoft Learn, SetupAdjustDiskSpaceListA and
// SetupRemoveFromDiskSpaceListW. Adjustments are signed byte counts, separate
// from aligned file allocations, and can introduce a previously absent drive.
unsafe fn adjust<T: Unit>(
    handle: HANDLE,
    drive: *const T,
    amount: i64,
    reserved: LPVOID,
    value: u32,
) -> Result<(), u32> {
    if !reserved.is_null() || value != 0 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let mut guard = lists().lock().unwrap();
    let list = guard
        .get_mut(&(handle as usize))
        .ok_or(ERROR_INVALID_HANDLE)?;
    let root = T::input(drive).ok_or(ERROR_INVALID_PARAMETER)?;
    let drive = match root.as_bytes() {
        [letter, b':'] | [letter, b':', b'\\'] if letter.is_ascii_alphabetic() => {
            letter.to_ascii_uppercase()
        }
        _ => return Err(ERROR_INVALID_DRIVE),
    };
    let previous = list.adjustments.get(&drive).copied().unwrap_or(0);
    let adjusted = previous
        .checked_add(amount)
        .ok_or(ERROR_ARITHMETIC_OVERFLOW)?;
    list.adjustments.insert(drive, adjusted);
    Ok(())
}

pub unsafe extern "win64" fn SetupAdjustDiskSpaceListA(
    handle: HANDLE,
    drive: LPCSTR,
    amount: i64,
    reserved: LPVOID,
    value: u32,
) -> BOOL {
    result(adjust(handle, drive, amount, reserved, value))
}

pub unsafe extern "win64" fn SetupAdjustDiskSpaceListW(
    handle: HANDLE,
    drive: LPCWSTR,
    amount: i64,
    reserved: LPVOID,
    value: u32,
) -> BOOL {
    result(adjust(handle, drive, amount, reserved, value))
}

unsafe fn remove<T: Unit>(
    handle: HANDLE,
    name: *const T,
    op: u32,
    reserved: LPVOID,
    value: u32,
) -> BOOL {
    if !reserved.is_null() || value != 0 || !matches!(op, FILEOP_COPY | FILEOP_DELETE) {
        return result(Err(ERROR_INVALID_PARAMETER));
    }
    let mut guard = lists().lock().unwrap();
    let Some(list) = guard.get_mut(&(handle as usize)) else {
        return result(Err(ERROR_INVALID_HANDLE));
    };
    let name = match T::input(name)
        .ok_or(err::ERROR_INVALID_NAME)
        .and_then(|name| full_name(&name))
    {
        Ok(name) => name,
        Err(code) => return result(Err(code)),
    };
    // A missing operation is a successful removal with a diagnostic LastError.
    set_err(list.remove(&name, op));
    TRUE
}

pub unsafe extern "win64" fn SetupRemoveFromDiskSpaceListA(
    handle: HANDLE,
    name: LPCSTR,
    op: u32,
    reserved: LPVOID,
    value: u32,
) -> BOOL {
    remove(handle, name, op, reserved, value)
}

pub unsafe extern "win64" fn SetupRemoveFromDiskSpaceListW(
    handle: HANDLE,
    name: LPCWSTR,
    op: u32,
    reserved: LPVOID,
    value: u32,
) -> BOOL {
    remove(handle, name, op, reserved, value)
}

unsafe fn query<T: Unit>(
    handle: HANDLE,
    drive: *const T,
    out: *mut i64,
    reserved: LPVOID,
    value: u32,
) -> Result<(), u32> {
    let guard = lists().lock().unwrap();
    let list = guard.get(&(handle as usize)).ok_or(ERROR_INVALID_HANDLE)?;
    let drive = T::input(drive).ok_or(ERROR_INVALID_PARAMETER)?;
    let [letter, b':'] = drive.as_bytes() else {
        return Err(ERROR_INVALID_DRIVE);
    };
    if !letter.is_ascii_alphabetic() {
        return Err(ERROR_INVALID_DRIVE);
    }
    if !reserved.is_null() || value != 0 || out.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    out.write_unaligned(list.required(letter.to_ascii_uppercase())?);
    Ok(())
}

pub unsafe extern "win64" fn SetupQuerySpaceRequiredOnDriveA(
    handle: HANDLE,
    drive: LPCSTR,
    out: *mut i64,
    reserved: LPVOID,
    value: u32,
) -> BOOL {
    // The ANSI entry checks the drive pointer before the handle.
    if drive.is_null() {
        return result(Err(ERROR_INVALID_PARAMETER));
    }
    result(query(handle, drive, out, reserved, value))
}

pub unsafe extern "win64" fn SetupQuerySpaceRequiredOnDriveW(
    handle: HANDLE,
    drive: LPCWSTR,
    out: *mut i64,
    reserved: LPVOID,
    value: u32,
) -> BOOL {
    result(query(handle, drive, out, reserved, value))
}

unsafe fn query_drives<T: Unit>(
    handle: HANDLE,
    out: *mut T,
    cap: u32,
    needed: *mut u32,
) -> Result<(), u32> {
    let mask = lists()
        .lock()
        .unwrap()
        .get(&(handle as usize))
        .ok_or(ERROR_INVALID_HANDLE)?
        .drives();
    // Return a lowercase MULTI_SZ in drive-letter order. A short buffer
    // receives complete names only and reports the size up to the first
    // name that did not fit, including space for the final terminator.
    let mut total = 1u32;
    for letter in b'a'..=b'z' {
        if mask & (1 << (letter - b'a')) == 0 {
            continue;
        }
        total += 3;
        if !out.is_null() {
            if cap < total {
                break;
            }
            let name = T::encode(&format!("{}:\0", letter as char));
            copy_units(out.add(total as usize - 4), &name);
        }
    }
    if !needed.is_null() {
        needed.write_unaligned(total);
    }
    if !out.is_null() {
        if cap < total {
            return Err(ERROR_INSUFFICIENT_BUFFER);
        }
        out.add(total as usize - 1).write_unaligned(T::default());
    }
    Ok(())
}

pub unsafe extern "win64" fn SetupQueryDrivesInDiskSpaceListA(
    handle: HANDLE,
    out: LPSTR,
    cap: u32,
    needed: *mut u32,
) -> BOOL {
    result(query_drives(handle, out, cap, needed))
}

pub unsafe extern "win64" fn SetupQueryDrivesInDiskSpaceListW(
    handle: HANDLE,
    out: LPWSTR,
    cap: u32,
    needed: *mut u32,
) -> BOOL {
    result(query_drives(handle, out, cap, needed))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::teb::last_error;
    use std::ptr::null;

    unsafe fn add_file(h: HANDLE, path: &str, size: i64, op: u32) -> BOOL {
        SetupAddToDiskSpaceListW(h, to_wide_z(path).as_ptr(), size, op, null_mut(), 0)
    }

    #[test]
    fn disk_lists_validate_handles_and_preserve_failed_outputs() {
        unsafe {
            assert!(SetupCreateDiskSpaceListW(null_mut(), 0, u32::MAX).is_null());
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);
            assert!(SetupCreateDiskSpaceListA(null_mut(), 1, 0).is_null());
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);
            assert!(SetupDuplicateDiskSpaceListA(null_mut(), null_mut(), 0, 1).is_null());
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);
            assert!(SetupDuplicateDiskSpaceListW(null_mut(), null_mut(), 0, 0).is_null());
            assert_eq!(last_error(), ERROR_INVALID_HANDLE);

            let mut value = -42;
            assert_eq!(
                SetupQuerySpaceRequiredOnDriveA(null_mut(), null(), &mut value, null_mut(), 0),
                FALSE
            );
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);
            assert_eq!(
                SetupQuerySpaceRequiredOnDriveW(null_mut(), null(), &mut value, null_mut(), 0),
                FALSE
            );
            assert_eq!(last_error(), ERROR_INVALID_HANDLE);
            let h = SetupCreateDiskSpaceListA(null_mut(), 0, SPDSL_IGNORE_DISK);
            for drive in ["", "c", "1:", "c:/", "c:"] {
                assert_eq!(
                    SetupQuerySpaceRequiredOnDriveW(
                        h,
                        to_wide_z(drive).as_ptr(),
                        &mut value,
                        null_mut(),
                        0
                    ),
                    FALSE
                );
                assert_eq!(last_error(), ERROR_INVALID_DRIVE, "{drive}");
                assert_eq!(value, -42);
            }
            for (path, op, code) in [
                ("", FILEOP_COPY, err::ERROR_INVALID_NAME),
                ("W:/file", 1, ERROR_INVALID_PARAMETER),
                ("W:/dir/", FILEOP_DELETE, ERROR_INVALID_PARAMETER),
                (r"\\unc\file", FILEOP_COPY, ERROR_INVALID_PARAMETER),
                (r"\\?\file", FILEOP_COPY, ERROR_INVALID_PARAMETER),
                (r"\\.\file", FILEOP_COPY, ERROR_INVALID_PARAMETER),
            ] {
                assert_eq!(add_file(h, path, 10, op), FALSE);
                assert_eq!(last_error(), code, "{path}");
            }
            assert_eq!(SetupDestroyDiskSpaceList(h), TRUE);
            assert_eq!(SetupDestroyDiskSpaceList(h), FALSE);
            assert_eq!(last_error(), ERROR_INVALID_HANDLE);
            assert_eq!(add_file(h, "W:/file", 10, FILEOP_COPY), FALSE);
            assert_eq!(last_error(), ERROR_INVALID_HANDLE);
        }
    }

    #[test]
    fn disk_lists_account_for_a_real_file_without_applying_operations() {
        use crate::misc::setupapi::file_sections::tests::TestMount;
        let mut mount = TestMount::new();
        let name = mount.write("existing.dat", &[0x17; 4097]);
        for (flags, deleted) in [(0, -8192), (SPDSL_IGNORE_DISK, 0)] {
            unsafe {
                let disk = SetupCreateDiskSpaceListA(NULL, 0, flags);
                assert_eq!(add_file(disk, &name, 0, FILEOP_DELETE), TRUE);
                let mut needed = 0;
                assert_eq!(
                    SetupQuerySpaceRequiredOnDriveA(disk, b"S:\0".as_ptr(), &mut needed, NULL, 0),
                    TRUE
                );
                assert_eq!(needed, deleted);
                assert_eq!(add_file(disk, &name, 1, FILEOP_COPY), TRUE);
                assert_eq!(
                    SetupQuerySpaceRequiredOnDriveA(disk, b"S:\0".as_ptr(), &mut needed, NULL, 0),
                    TRUE
                );
                assert_eq!(needed, deleted + 4096);
                assert_eq!(SetupDestroyDiskSpaceList(disk), TRUE);
            }
        }
        assert_eq!(
            std::fs::read(crate::path::to_host(&name).unwrap()).unwrap(),
            [0x17; 4097]
        );
    }

    #[test]
    fn operations_align_replace_and_duplicate_independently() {
        unsafe {
            let h = SetupCreateDiskSpaceListW(null_mut(), 0, SPDSL_IGNORE_DISK);
            assert_eq!(add_file(h, "C:/a", 10000, FILEOP_COPY), TRUE);
            assert_eq!(add_file(h, "C:/b", 13, FILEOP_COPY), TRUE);
            assert_eq!(add_file(h, "D:/a", 2000, FILEOP_COPY), TRUE);
            assert_eq!(
                SetupAddToDiskSpaceListA(h, b"c:\\a\0".as_ptr(), 5000, FILEOP_COPY, null_mut(), 0),
                TRUE
            );
            assert_eq!(add_file(h, "C:/a", 4000, FILEOP_DELETE), TRUE);
            let copy = SetupDuplicateDiskSpaceListA(h, null_mut(), 0, 0);
            assert!(!copy.is_null() && copy != h);
            assert_eq!(add_file(h, "C:/a", (1i64 << 32) + 1, FILEOP_COPY), TRUE);

            let mut raw = [0xa5u8; 10];
            let out = raw.as_mut_ptr().add(1).cast::<i64>();
            assert_eq!(
                SetupQuerySpaceRequiredOnDriveA(h, b"c:\0".as_ptr(), out, null_mut(), 0),
                TRUE
            );
            assert_eq!(out.read_unaligned(), (1i64 << 32) + 8192);
            assert_eq!(last_error(), 0);
            assert_eq!(SetupDestroyDiskSpaceList(h), TRUE);
            assert_eq!(
                SetupQuerySpaceRequiredOnDriveW(copy, to_wide_z("C:").as_ptr(), out, null_mut(), 0),
                TRUE
            );
            assert_eq!(out.read_unaligned(), 4096 * 3);
            assert_eq!((raw[0], raw[9]), (0xa5, 0xa5));
            assert_eq!(SetupDestroyDiskSpaceList(copy), TRUE);
        }
        assert_eq!(make_entry(10000, FILEOP_DELETE, 1025).unwrap().delta, -4096);
        assert_eq!(make_entry(4097, FILEOP_COPY, 1025).unwrap().delta, 4096);
    }

    #[test]
    fn drive_multisz_reports_partial_and_full_lengths_in_characters() {
        unsafe {
            let h = SetupCreateDiskSpaceListA(null_mut(), 0, SPDSL_IGNORE_DISK);
            let mut bytes = [0xabu8; 6];
            let needed = bytes.as_mut_ptr().add(1).cast::<u32>();
            let mut out = [0xccu8; 12];
            assert_eq!(
                SetupQueryDrivesInDiskSpaceListA(h, null_mut(), 0, needed),
                TRUE
            );
            assert_eq!(needed.read_unaligned(), 1);
            assert_eq!(
                SetupQueryDrivesInDiskSpaceListA(h, out.as_mut_ptr(), 0, needed),
                FALSE
            );
            assert_eq!(last_error(), ERROR_INSUFFICIENT_BUFFER);
            assert_eq!(
                SetupQueryDrivesInDiskSpaceListA(h, out.as_mut_ptr(), 1, needed),
                TRUE
            );
            assert_eq!(out[0], 0);
            for path in ["P:/one", "p:/two", "H:three", "R:/four"] {
                assert_eq!(add_file(h, path, 123, FILEOP_DELETE), TRUE);
            }
            assert_eq!(
                SetupQueryDrivesInDiskSpaceListW(h, null_mut(), 0, needed),
                TRUE
            );
            assert_eq!(needed.read_unaligned(), 10);
            let mut wide = [0xccu8; 24];
            let odd = wide.as_mut_ptr().add(1).cast::<u16>();
            assert_eq!(SetupQueryDrivesInDiskSpaceListW(h, odd, 4, needed), FALSE);
            assert_eq!(last_error(), ERROR_INSUFFICIENT_BUFFER);
            assert_eq!(needed.read_unaligned(), 7);
            assert_eq!(&wide[..8], &[0xcc, b'h', 0, b':', 0, 0, 0, 0xcc]);
            assert_eq!(
                SetupQueryDrivesInDiskSpaceListA(h, out.as_mut_ptr(), 8, needed),
                FALSE
            );
            assert_eq!(needed.read_unaligned(), 10);
            assert_eq!(&out[..8], b"h:\0p:\0\xcc\xcc");
            assert_eq!(
                SetupQueryDrivesInDiskSpaceListA(h, out.as_mut_ptr(), 10, needed),
                TRUE
            );
            assert_eq!(&out, b"h:\0p:\0r:\0\0\xcc\xcc");
            assert_eq!(bytes, [0xab, 10, 0, 0, 0, 0xab]);
            assert_eq!(SetupDestroyDiskSpaceList(h), TRUE);
        }
    }

    #[test]
    fn signed_adjustments_survive_remove_and_missing_operations_report_success_with_error() {
        unsafe {
            let h = SetupCreateDiskSpaceListW(null_mut(), 0, SPDSL_IGNORE_DISK);
            let mut out = 0;
            let file = to_wide_z("D:/copy");
            assert_eq!(
                SetupRemoveFromDiskSpaceListW(h, file.as_ptr(), FILEOP_COPY, null_mut(), 0),
                TRUE
            );
            assert_eq!(last_error(), ERROR_INVALID_DRIVE);
            assert_eq!(
                SetupAdjustDiskSpaceListA(h, b"d:\\\0".as_ptr(), -37, null_mut(), 0),
                TRUE
            );
            assert_eq!(
                SetupAdjustDiskSpaceListW(h, to_wide_z("D:").as_ptr(), 17, null_mut(), 0),
                TRUE
            );
            assert_eq!(add_file(h, "D:/copy", 2, FILEOP_COPY), TRUE);
            assert_eq!(
                SetupRemoveFromDiskSpaceListW(h, file.as_ptr(), FILEOP_DELETE, null_mut(), 0),
                TRUE
            );
            assert_eq!(last_error(), err::ERROR_INVALID_NAME);
            assert_eq!(
                SetupQuerySpaceRequiredOnDriveA(h, b"d:\0".as_ptr(), &mut out, null_mut(), 0),
                TRUE
            );
            assert_eq!(out, 4096 - 20);
            assert_eq!(
                SetupRemoveFromDiskSpaceListA(h, b"d:/copy\0".as_ptr(), FILEOP_COPY, null_mut(), 0),
                TRUE
            );
            assert_eq!(last_error(), 0);
            assert_eq!(
                SetupQuerySpaceRequiredOnDriveA(h, b"d:\0".as_ptr(), &mut out, null_mut(), 0),
                TRUE
            );
            assert_eq!(out, -20);
            assert_eq!(
                SetupAdjustDiskSpaceListA(h, b"d:\0".as_ptr(), i64::MIN, null_mut(), 0),
                FALSE
            );
            assert_eq!(last_error(), ERROR_ARITHMETIC_OVERFLOW);
            assert_eq!(
                SetupQuerySpaceRequiredOnDriveA(h, b"d:\0".as_ptr(), &mut out, null_mut(), 0),
                TRUE
            );
            assert_eq!(out, -20);
            assert_eq!(SetupDestroyDiskSpaceList(h), TRUE);
        }
    }

    #[test]
    fn disk_totals_do_not_wrap_or_truncate() {
        unsafe {
            let h = SetupCreateDiskSpaceListA(null_mut(), 0, SPDSL_IGNORE_DISK);
            assert_eq!(add_file(h, "D:/large", i64::MAX, FILEOP_COPY), FALSE);
            assert_eq!(last_error(), ERROR_ARITHMETIC_OVERFLOW);
            assert_eq!(add_file(h, "D:/large", 1 << 62, FILEOP_COPY), TRUE);
            assert_eq!(add_file(h, "D:/other", 1 << 62, FILEOP_COPY), TRUE);
            let mut out = -1;
            assert_eq!(
                SetupQuerySpaceRequiredOnDriveA(h, b"d:\0".as_ptr(), &mut out, null_mut(), 0),
                FALSE
            );
            assert_eq!(last_error(), ERROR_ARITHMETIC_OVERFLOW);
            assert_eq!(out, -1);
            assert_eq!(SetupDestroyDiskSpaceList(h), TRUE);
        }
        let _: unsafe extern "win64" fn(HANDLE, LPCSTR, i64, u32, LPVOID, u32) -> BOOL =
            SetupAddToDiskSpaceListA;
        let _: unsafe extern "win64" fn(HANDLE, LPCWSTR, *mut i64, LPVOID, u32) -> BOOL =
            SetupQuerySpaceRequiredOnDriveW;
        assert_eq!(
            crate::lookup("setupapi.dll", "SetupAddToDiskSpaceListA"),
            Some(SetupAddToDiskSpaceListA as *const ())
        );
    }
}
