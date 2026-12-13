//! Stage setup writes beside the target. Parsing and decompression errors
//! leave existing files intact. Publish through the guest file provider so
//! normal mount protection, sharing checks and handle tracking still apply.

use super::inf::store::{component, mapped};
use crate::kernel32::file::{
    CreateDirectoryW, CreateFileW, DeleteFileW, GetFileAttributesW, MoveFileExW, RemoveDirectoryW,
    WriteFile,
};
use crate::kernel32::threads::CloseHandle;
use crate::strings::to_wide_z;
use crate::teb::{last_error, set_last_error};
use crate::types::{err::*, FALSE, INVALID_HANDLE_VALUE, NULL};
use std::path::PathBuf;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicU64, Ordering};

type Outcome<T> = Result<T, u32>;

pub(super) fn target_path(path: &str) -> Outcome<PathBuf> {
    let (parent, name) = path.rsplit_once('\\').ok_or(ERROR_INVALID_PARAMETER)?;
    if !component(name) {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let parent = if parent.len() == 2 {
        &path[..3]
    } else {
        parent
    };
    let root = mapped(parent).map_err(|e| {
        if e == ERROR_FILE_NOT_FOUND {
            ERROR_PATH_NOT_FOUND
        } else {
            e
        }
    })?;
    let file = crate::path::to_host(path).ok_or(ERROR_PATH_NOT_FOUND)?;
    if file.parent() != Some(root.as_path())
        || crate::path::is_protected_host_remove_or_rename(&file)
    {
        return Err(ERROR_ACCESS_DENIED);
    }
    match file.symlink_metadata() {
        Ok(attrs) if attrs.is_file() => {
            let attr = unsafe { GetFileAttributesW(to_wide_z(path).as_ptr()) };
            if attr == u32::MAX {
                return Err(last_error());
            }
            if attr & 1 != 0 {
                return Err(ERROR_ACCESS_DENIED);
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        _ => return Err(ERROR_ACCESS_DENIED),
    }
    Ok(file)
}

pub(in super::super) struct Pending {
    pub directory: String,
    pub file: String,
    target: String,
    moved: bool,
}

impl Pending {
    pub fn new(target: &str, leaf: &str) -> Outcome<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        if !component(leaf) {
            return Err(ERROR_INVALID_PARAMETER);
        }
        let target = crate::path::absolute(target);
        let host = target_path(&target)?;
        let parent = target.rsplit_once('\\').ok_or(ERROR_INVALID_PARAMETER)?.0;
        for _ in 0..32 {
            let id = NEXT.fetch_add(1, Ordering::Relaxed);
            let directory = format!(r"{parent}\~sp{:x}-{id:x}", std::process::id());
            if directory.eq_ignore_ascii_case(&target) {
                continue;
            }
            let file = format!(r"{directory}\{leaf}");
            let dir_host = crate::path::to_host(&directory).ok_or(ERROR_PATH_NOT_FOUND)?;
            if dir_host.parent() != host.parent()
                || crate::path::to_host(&file).as_deref() != Some(dir_host.join(leaf).as_path())
            {
                return Err(ERROR_ACCESS_DENIED);
            }
            if unsafe { CreateDirectoryW(to_wide_z(&directory).as_ptr(), null_mut()) } != FALSE {
                return Ok(Self {
                    directory,
                    file,
                    target,
                    moved: false,
                });
            }
            let e = last_error();
            if e != ERROR_ALREADY_EXISTS {
                return Err(e);
            }
        }
        Err(ERROR_ALREADY_EXISTS)
    }

    pub fn write(&self, data: &[u8]) -> Outcome<()> {
        let len = u32::try_from(data.len()).map_err(|_| ERROR_NOT_ENOUGH_MEMORY)?;
        unsafe {
            let file = CreateFileW(
                to_wide_z(&self.file).as_ptr(),
                0x40000000,
                0,
                null_mut(),
                1,
                0,
                NULL,
            );
            if file == INVALID_HANDLE_VALUE {
                return Err(last_error());
            }
            let mut n = 0;
            let ok = WriteFile(file, data.as_ptr().cast(), len, &mut n, null_mut());
            let error = last_error();
            let closed = CloseHandle(file);
            if ok == FALSE {
                return Err(error);
            }
            if closed == FALSE {
                return Err(last_error());
            }
            if n != len {
                return Err(29);
            } // ERROR_WRITE_FAULT
        }
        Ok(())
    }

    pub fn publish(mut self, overwrite: bool) -> Outcome<()> {
        // Revalidate after any decode: a stale or newly redirected path
        // must not be used to replace an unrelated file.
        let source = mapped(&self.file)?;
        if !source.is_file() {
            return Err(ERROR_INVALID_DATA);
        }
        target_path(&self.target)?;
        if unsafe {
            MoveFileExW(
                to_wide_z(&self.file).as_ptr(),
                to_wide_z(&self.target).as_ptr(),
                u32::from(overwrite),
            )
        } == FALSE
        {
            return Err(last_error());
        }
        self.moved = true;
        Ok(())
    }
}

impl Drop for Pending {
    fn drop(&mut self) {
        let saved = last_error();
        unsafe {
            if !self.moved && mapped(&self.file).is_ok() {
                DeleteFileW(to_wide_z(&self.file).as_ptr());
            }
            if mapped(&self.directory).is_ok() {
                RemoveDirectoryW(to_wide_z(&self.directory).as_ptr());
            }
        }
        set_last_error(saved);
    }
}
