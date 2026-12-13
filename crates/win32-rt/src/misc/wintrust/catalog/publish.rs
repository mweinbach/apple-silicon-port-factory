//! Publish already validated catalog bytes through the guest filesystem.
//! Open a fresh sibling, flush it, then rename. Failed writes never truncate
//! an existing catalog. The temporary handle and path never escape to callers.

use super::*;
use crate::strings::to_wide_z;
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT: AtomicU64 = AtomicU64::new(1);

pub(in crate::misc::wintrust) fn fresh_name(extension: &str) -> String {
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    format!("cat{:08x}{id:016x}.{extension}", std::process::id())
}

// Enumerate the guest components so a nested reparse point cannot be
// mistaken for the selected subsystem's ordinary directory.
pub(in crate::misc::wintrust) fn directory(path: &str, create: bool) -> Result<()> {
    let path = guest_path(path)?;
    let target = crate::path::to_host(&path).ok_or(err::ERROR_PATH_NOT_FOUND)?;
    let mut part = path[..2].to_owned();
    for component in path[3..].split('\\') {
        if component.is_empty() {
            continue;
        }
        part.push('\\');
        part.push_str(component);
        let Some(host) = crate::path::to_host(&part) else {
            // A narrower C: mount can start below the drive root.
            if part != path {
                continue;
            }
            return Err(err::ERROR_PATH_NOT_FOUND);
        };
        // The VFS mounts the user profile, AppData and TEMP separately.
        // A virtual ancestor such as C:\users may resolve under drive_c
        // without being a directory on the route to the selected mount.
        // Check every physical ancestor within the applicable mount.
        if part != path && !target.starts_with(&host) {
            continue;
        }
        if create && !host.exists() {
            let name = to_wide_z(&part);
            if unsafe { file::CreateDirectoryW(name.as_ptr(), null_mut()) } == 0
                && !matches!(
                    last_error(),
                    err::ERROR_ALREADY_EXISTS | err::ERROR_FILE_EXISTS
                )
            {
                return Err(last_error());
            }
        }
        let metadata = host.symlink_metadata().map_err(|error| {
            crate::types::errno_to_win32(error.raw_os_error().unwrap_or(libc::EIO))
        })?;
        if !metadata.is_dir() || metadata.file_type().is_symlink() {
            return Err(err::ERROR_ACCESS_DENIED);
        }
    }
    Ok(())
}

fn write_and_flush(handle: HANDLE, bytes: &[u8]) -> Result<()> {
    let mut written = 0;
    if unsafe {
        file::WriteFile(
            handle,
            bytes.as_ptr().cast(),
            bytes.len() as u32,
            &mut written,
            null_mut(),
        )
    } == 0
    {
        return Err(last_error());
    }
    if written as usize != bytes.len() {
        return Err(29); // ERROR_WRITE_FAULT
    }
    if unsafe { file::FlushFileBuffers(handle) } == 0 {
        return Err(last_error());
    }
    Ok(())
}

pub(in crate::misc::wintrust) fn store(
    name: &str,
    bytes: &[u8],
    replace: bool,
    system: bool,
) -> Result<()> {
    if bytes.len() > MAX_CATALOG_BYTES {
        return Err(CRYPT_E_ASN1_LARGE);
    }
    let name = guest_path(name)?;
    let (parent, _) = name.rsplit_once('\\').ok_or(err::ERROR_INVALID_NAME)?;
    if parent.len() > 2 {
        directory(parent, false)?;
    }
    let target = to_wide_z(&name);
    let attrs = unsafe { file::GetFileAttributesW(target.as_ptr()) };
    if attrs != u32::MAX && (attrs & (1 | 0x10 | 0x400)) != 0 {
        return Err(err::ERROR_ACCESS_DENIED);
    }
    for _ in 0..32 {
        let temp = guest_path(&format!(r"{parent}\{}", fresh_name("tmp")))?;
        if temp.eq_ignore_ascii_case(&name) {
            continue;
        }
        let handle = match file::create_file(&temp, 0x4000_0000, 1, 0) {
            Ok(handle) => handle,
            Err(err::ERROR_ALREADY_EXISTS | err::ERROR_FILE_EXISTS) => continue,
            Err(error) => return Err(error),
        };
        let result = write_and_flush(handle, bytes);
        crate::handles::close(handle);
        let temp = to_wide_z(&temp);
        let publish = result.and_then(|_| unsafe {
            if system && file::SetFileAttributesW(temp.as_ptr(), 4) == 0 {
                return Err(last_error());
            }
            if file::MoveFileExW(temp.as_ptr(), target.as_ptr(), u32::from(replace)) == 0 {
                return Err(last_error());
            }
            Ok(())
        });
        if publish.is_err() {
            unsafe {
                file::DeleteFileW(temp.as_ptr());
            }
        }
        return publish;
    }
    Err(err::ERROR_FILE_EXISTS)
}
