//! WinINet explicit cache files. Only files created by this guest through
//! CreateUrlCacheEntry are eligible for a commit, read or removal.
//!
//! Adapted from Wine 12.0-rc2 dlls/wininet/urlcache.c and include/wininet.h.
//! Copyright 2001, 2002 CodeWeavers (Eric Kohl and Aric Stewart),
//! 2003-2008 Robert Shearman, 2000 Ulrich Czekalla.
//! SPDX-License-Identifier: LGPL-2.1-or-later

mod transfer;
pub(in crate::misc) use transfer::TempFile;

use crate::kernel32::file::{
    self, CreateDirectoryW, CreateFileW, DeleteFileW, GetDiskFreeSpaceExA, ReadFile,
    SetFilePointerEx,
};
use crate::misc::shell32::SHGetSpecialFolderPathW;
use crate::strings;
use crate::types::{err, errno_to_win32, BOOL, FALSE, HANDLE, INVALID_HANDLE_VALUE, LPCSTR, TRUE};
use std::fs::Metadata;
use std::os::unix::fs::MetadataExt;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::SystemTime;

const MAX_PATH: usize = 260;
const GENERIC_READ: u32 = 0x8000_0000;
const FILE_FLAG_RANDOM_ACCESS: u32 = 0x1000_0000;
const CREATE_NEW: u32 = 1;
const OPEN_EXISTING: u32 = 3;
const FILE_CURRENT: u32 = 1;
const ERROR_FILENAME_EXCED_RANGE: u32 = 206;
static NEXT_FILE: AtomicU64 = AtomicU64::new(1);

fn io_error(e: std::io::Error) -> u32 {
    e.raw_os_error()
        .map(errno_to_win32)
        .unwrap_or(err::ERROR_GEN_FAILURE)
}

// Wine wininet.spec #102, urlcache.c:GetDiskInfoA. The unit is one
// byte because both sizes are byte counts. Request the volume's total
// free space, distinct from the caller's available space. The mapped
// kernel32 API validates the directory even when every output is null.
pub(super) unsafe extern "win64" fn get_disk_info_a(
    path: LPCSTR,
    unit: *mut u32,
    free: *mut u64,
    total: *mut u64,
) -> BOOL {
    if path.is_null() {
        return super::fail(err::ERROR_INVALID_PARAMETER);
    }
    let (mut disk_total, mut disk_free) = (0u64, 0u64);
    if GetDiskFreeSpaceExA(path, null_mut(), &mut disk_total, &mut disk_free) == FALSE {
        return FALSE;
    }
    if !unit.is_null() {
        unit.write_unaligned(1);
    }
    if !free.is_null() {
        free.write_unaligned(disk_free);
    }
    if !total.is_null() {
        total.write_unaligned(disk_total);
    }
    TRUE
}

pub(super) fn directory(csidl: i32) -> Result<String, u32> {
    let mut root = [0u16; MAX_PATH];
    if unsafe { SHGetSpecialFolderPathW(null_mut(), root.as_mut_ptr(), csidl, FALSE) } == FALSE {
        return Err(err::ERROR_PATH_NOT_FOUND);
    }
    let mut dir = unsafe { strings::read_wide_z(root.as_ptr(), MAX_PATH) };
    // Match the paths probed by Wine's test_GetUrlCacheConfigInfo. The
    // content directory uses the modern WinINet cache subdirectory.
    match csidl {
        0x20 => dir.push_str(r"\IE"),
        0x21 => (),
        0x22 => dir.push_str(r"\History.IE5"),
        _ => return Err(err::ERROR_INVALID_PARAMETER),
    }
    if dir.len() + 1 >= MAX_PATH {
        return Err(ERROR_FILENAME_EXCED_RANGE);
    }
    Ok(dir)
}

// The handle is internal and synchronous. Kernel32 performs mapping and
// protection checks, and ReadFile handles unaligned and write-watch pages.
pub(super) struct OpenFile(usize);

impl Drop for OpenFile {
    fn drop(&mut self) {
        crate::handles::close(self.0 as HANDLE);
    }
}

impl OpenFile {
    fn open(name: &str, create: bool, random: bool) -> Result<Self, u32> {
        let name = strings::to_wide_z(name);
        let disposition = if create { CREATE_NEW } else { OPEN_EXISTING };
        let flags = if random { FILE_FLAG_RANDOM_ACCESS } else { 0 };
        let handle = unsafe {
            CreateFileW(
                name.as_ptr(),
                GENERIC_READ,
                if create { 0 } else { 1 },
                null_mut(),
                disposition,
                flags,
                null_mut(),
            )
        };
        if handle == INVALID_HANDLE_VALUE {
            return Err(crate::teb::last_error());
        }
        Ok(Self(handle as usize))
    }

    fn stamp(&self) -> Result<Stamp, u32> {
        Stamp::from_handle(self.0 as HANDLE)
    }

    pub(super) unsafe fn read(&self, skip: u32, out: *mut u8, size: *mut u32) -> Result<(), u32> {
        if size.is_null() {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        let requested = size.read_unaligned();
        if requested != 0 && out.is_null() {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        // Wine ReadUrlCacheEntryStream seeks by a signed LONG relative to
        // the current position, then replaces the caller's requested length.
        if SetFilePointerEx(
            self.0 as HANDLE,
            skip as i32 as i64,
            null_mut(),
            FILE_CURRENT,
        ) == FALSE
            || ReadFile(self.0 as HANDLE, out.cast(), requested, size, null_mut()) == FALSE
        {
            return Err(crate::teb::last_error());
        }
        Ok(())
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Identity {
    device: u64,
    inode: u64,
    created: Option<SystemTime>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Stamp {
    identity: Identity,
    size: u64,
    modified: SystemTime,
}

impl Stamp {
    fn from_handle(handle: HANDLE) -> Result<Self, u32> {
        let object = file::get_file(handle).ok_or(err::ERROR_INVALID_HANDLE)?;
        Self::from_metadata(object.file().metadata().map_err(io_error)?)
    }

    fn from_metadata(meta: Metadata) -> Result<Self, u32> {
        if !meta.is_file() || meta.nlink() != 1 {
            return Err(err::ERROR_ACCESS_DENIED);
        }
        Ok(Self {
            identity: Identity {
                device: meta.dev(),
                inode: meta.ino(),
                created: meta.created().ok(),
            },
            size: meta.len(),
            modified: meta.modified().map_err(io_error)?,
        })
    }

    fn at(name: &str) -> Result<Self, u32> {
        let mapped = file::host_path(name)?;
        let (directory, _) = name.rsplit_once('\\').ok_or(err::ERROR_INVALID_NAME)?;
        let parent = mapped.parent().ok_or(err::ERROR_PATH_NOT_FOUND)?;
        if parent != file::host_path(directory)? {
            return Err(err::ERROR_ACCESS_DENIED);
        }
        validate_directory(directory, parent)?;
        Self::from_metadata(std::fs::symlink_metadata(mapped).map_err(io_error)?)
    }
}

#[derive(Clone)]
pub(super) struct CacheFile {
    pub(super) name: Arc<str>,
    stamp: Stamp,
}

// A case-insensitive guest lookup can traverse a symlink in a parent
// directory even if the final file name itself is regular. Walk only
// the path below the configured guest mount. Explicitly mounted profile
// subdirectories are valid roots in their own right.
fn validate_directory(name: &str, mapped: &std::path::Path) -> Result<(), u32> {
    let (_, mut root) = crate::path::list_mounts()
        .into_iter()
        .find(|(prefix, _)| {
            name.get(..prefix.len())
                .is_some_and(|s| s.eq_ignore_ascii_case(prefix))
                && (name.len() == prefix.len() || name.as_bytes().get(prefix.len()) == Some(&b'\\'))
        })
        .ok_or(err::ERROR_PATH_NOT_FOUND)?;
    let relative = mapped
        .strip_prefix(&root)
        .map_err(|_| err::ERROR_ACCESS_DENIED)?;
    for part in relative.components() {
        let std::path::Component::Normal(part) = part else {
            return Err(err::ERROR_ACCESS_DENIED);
        };
        root.push(part);
        match std::fs::symlink_metadata(&root) {
            Ok(meta) if meta.is_dir() => (),
            Ok(_) => return Err(err::ERROR_ACCESS_DENIED),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => break,
            Err(e) => return Err(io_error(e)),
        }
    }
    Ok(())
}

fn ensure_directory(name: &str, mapped: &std::path::Path) -> Result<(), u32> {
    if !mapped.exists() {
        let wide = strings::to_wide_z(name);
        if unsafe { CreateDirectoryW(wide.as_ptr(), null_mut()) } == FALSE
            && crate::teb::last_error() != err::ERROR_ALREADY_EXISTS
        {
            return Err(crate::teb::last_error());
        }
    }
    if !std::fs::symlink_metadata(mapped)
        .map_err(io_error)?
        .is_dir()
    {
        return Err(err::ERROR_ACCESS_DENIED);
    }
    Ok(())
}

impl CacheFile {
    pub(super) fn create(csidl: i32, extension: &str, wide: bool) -> Result<Self, u32> {
        if extension.contains(['/', '\\', ':']) || extension.chars().any(char::is_control) {
            return Err(err::ERROR_INVALID_NAME);
        }
        let mut suffix = extension.replace(['<', '>', '"', '|', '?', '*'], "_");
        if suffix.ends_with([' ', '.']) {
            suffix.pop();
            suffix.push('_');
        }
        if !suffix.is_empty() {
            suffix.insert(0, '.');
        }
        let root = directory(csidl)?;
        let mapped = file::host_path(&root)?;
        validate_directory(&root, &mapped)?;
        if !mapped.exists() && matches!(csidl, 0x20 | 0x22) {
            // The profile may predate the addition of the History folder.
            let (parent, _) = root.rsplit_once('\\').ok_or(err::ERROR_PATH_NOT_FOUND)?;
            let parent_dir = file::host_path(parent)?;
            if mapped.parent() != Some(parent_dir.as_path()) {
                return Err(err::ERROR_ACCESS_DENIED);
            }
            ensure_directory(parent, &parent_dir)?;
        }
        ensure_directory(&root, &mapped)?;
        // URLs, including any userinfo or query, never become filesystem
        // names. A new file is reserved atomically even across processes.
        for _ in 0..255 {
            let serial = NEXT_FILE.fetch_add(1, Ordering::Relaxed);
            let name = format!("{root}\\INet{:X}-{serial:X}{suffix}", std::process::id());
            // MAX_PATH counts WCHARs for W, bytes for A (UTF-8 ACP).
            // A Unicode name can fit W without fitting the narrow buffer.
            let length = if wide {
                name.encode_utf16().count()
            } else {
                name.len()
            };
            if length >= MAX_PATH {
                return Err(ERROR_FILENAME_EXCED_RANGE);
            }
            if file::host_path(&name)?.parent() != Some(mapped.as_path()) {
                return Err(err::ERROR_ACCESS_DENIED);
            }
            let opened = match OpenFile::open(&name, true, false) {
                Ok(opened) => opened,
                Err(err::ERROR_FILE_EXISTS | err::ERROR_ALREADY_EXISTS) => continue,
                Err(e) => return Err(e),
            };
            let stamp = opened.stamp()?;
            let file = Self {
                name: name.into(),
                stamp,
            };
            file.verify_open(&opened)?;
            return Ok(file);
        }
        Err(err::ERROR_FILE_EXISTS)
    }

    pub(super) fn size(&self) -> u64 {
        self.stamp.size
    }

    pub(super) fn committed(&self) -> Result<Self, u32> {
        let stamp = Stamp::at(&self.name)?;
        if stamp.identity != self.stamp.identity {
            return Err(err::ERROR_INVALID_DATA);
        }
        Ok(Self {
            name: self.name.clone(),
            stamp,
        })
    }

    pub(super) fn matches_handle(&self, handle: HANDLE) -> bool {
        Stamp::from_handle(handle) == Ok(self.stamp) && self.verify().is_ok()
    }

    // A URLMON writer reports each successful append to its exclusive
    // descriptor. Do not adopt a pathname's contents on abort, or accept
    // size or identity changes outside the declared writes.
    pub(super) fn record_write(&mut self, handle: HANDLE, total: u64) -> bool {
        let Ok(stamp) = Stamp::from_handle(handle) else {
            return false;
        };
        if stamp.identity != self.stamp.identity
            || stamp.size != total
            || total < self.stamp.size
            || (total == self.stamp.size && stamp != self.stamp)
        {
            return false;
        }
        self.stamp = stamp;
        true
    }

    pub(super) fn verify(&self) -> Result<(), u32> {
        if Stamp::at(&self.name)? != self.stamp {
            return Err(err::ERROR_INVALID_DATA);
        }
        Ok(())
    }

    pub(super) fn verify_open(&self, opened: &OpenFile) -> Result<(), u32> {
        self.verify()?;
        if opened.stamp()? != self.stamp {
            return Err(err::ERROR_INVALID_DATA);
        }
        Ok(())
    }

    pub(super) fn open(&self, random: bool) -> Result<OpenFile, u32> {
        self.verify()?;
        let opened = OpenFile::open(&self.name, false, random)?;
        self.verify_open(&opened)?;
        Ok(opened)
    }

    pub(super) fn retire(&self) -> Result<(), u32> {
        // A missing, changed or replaced file is no longer ours. Re-check
        // this on each cleanup attempt, not only when the index is updated.
        if self.verify().is_err() {
            return Ok(());
        }
        let name = strings::to_wide_z(&self.name);
        let saved = crate::teb::last_error();
        let error = if unsafe { DeleteFileW(name.as_ptr()) } == FALSE {
            crate::teb::last_error()
        } else {
            0
        };
        crate::teb::set_last_error(saved);
        match error {
            0 | err::ERROR_FILE_NOT_FOUND | err::ERROR_PATH_NOT_FOUND => Ok(()),
            _ => Err(error),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disk_ordinal_queries_the_mapped_directory_with_optional_unaligned_outputs() {
        let root = std::env::temp_dir();
        let _mount = crate::path::tests::scoped_mount_for_test(r"Q:\wininet-volume", &root);
        unsafe {
            let path = c"Q:\\wininet-volume".as_ptr().cast();
            let mut bytes = [0x4fu8; 24];
            let unit = bytes.as_mut_ptr().add(1).cast::<u32>();
            let free = bytes.as_mut_ptr().add(6).cast::<u64>();
            let total = bytes.as_mut_ptr().add(15).cast::<u64>();
            assert_eq!(get_disk_info_a(path, unit, free, total), TRUE);
            assert_eq!(unit.read_unaligned(), 1);
            assert!(total.read_unaligned() > 0 && free.read_unaligned() <= total.read_unaligned());
            for i in [0, 5, 14, 23] {
                assert_eq!(bytes[i], 0x4f);
            }
            let mut volume = 0;
            assert_eq!(
                GetDiskFreeSpaceExA(path, null_mut(), &mut volume, null_mut()),
                TRUE
            );
            assert_eq!(total.read_unaligned(), volume);
            assert_eq!(
                get_disk_info_a(path, null_mut(), null_mut(), null_mut()),
                TRUE
            );
            let kept = bytes;
            assert_eq!(get_disk_info_a(std::ptr::null(), unit, free, total), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            let missing = c"Q:\\wininet-volume\\wininet-missing-directory"
                .as_ptr()
                .cast();
            assert_eq!(get_disk_info_a(missing, unit, free, total), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_PATH_NOT_FOUND);
            assert_eq!(bytes, kept);
        }
    }
}
