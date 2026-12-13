//! Checked input and output for the guest-local Advapi32 providers.
//! Keep guest paths under a bounded local mount, even for metadata reads.

use crate::kernel32::memory;
use crate::types::{err::*, BOOL, FALSE, TRUE};
use std::path::PathBuf;

pub(super) fn boolean(result: Result<(), u32>) -> BOOL {
    match result {
        Ok(()) => TRUE,
        Err(error) => super::err(error, FALSE),
    }
}

pub(super) fn status(result: Result<(), u32>) -> u32 {
    result.err().unwrap_or(ERROR_SUCCESS)
}

pub(super) fn check(address: usize, size: usize, write: bool) -> Result<(), u32> {
    if address == 0 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    if !memory::guest_io_accessible(address, size, write) {
        return Err(ERROR_NOACCESS);
    }
    Ok(())
}

pub(super) fn output<T>(ptr: *mut T) -> Result<(), u32> {
    check(ptr as usize, std::mem::size_of::<T>(), true)
}

pub(super) unsafe fn write(dst: *mut u8, bytes: &[u8]) -> Result<(), u32> {
    check(dst as usize, bytes.len(), true)?;
    memory::write_guest_io_bytes(dst, bytes).map_err(|_| ERROR_NOACCESS)
}

pub(super) unsafe fn read<const N: usize>(ptr: *const u8) -> Result<[u8; N], u32> {
    let mut bytes = [0; N];
    check(ptr as usize, N, false)?;
    memory::read_guest_io_bytes(ptr, &mut bytes).map_err(|_| ERROR_NOACCESS)?;
    Ok(bytes)
}

pub(super) unsafe fn name(ptr: *const u8, wide: bool, limit: usize) -> Result<String, u32> {
    if ptr.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let units = if wide {
        memory::read_terminated_bytes::<2>(ptr as usize, limit)?
            .chunks_exact(2)
            .map(|b| u16::from_le_bytes([b[0], b[1]]))
            .collect()
    } else {
        let bytes = memory::read_terminated_bytes::<1>(ptr as usize, limit)?;
        crate::kernel32::string::mb_to_wide(0, 8, &bytes)?
    };
    String::from_utf16(&units).map_err(|_| ERROR_NO_UNICODE_TRANSLATION)
}

pub(super) fn io_error(e: std::io::Error) -> u32 {
    match e.raw_os_error() {
        Some(libc::ELOOP) => ERROR_ACCESS_DENIED,
        Some(code) => crate::types::errno_to_win32(code),
        None => ERROR_GEN_FAILURE,
    }
}

pub(super) fn local_path(name: &str, write: bool) -> Result<PathBuf, u32> {
    use crate::path;
    if name.is_empty() {
        return Err(ERROR_INVALID_NAME);
    }
    let guest = path::absolute(name);
    if !matches!(guest.as_bytes(), [letter, b':', b'\\', ..] if letter.is_ascii_alphabetic())
        || path::is_unc_path(name)
        || path::is_volume_guid_path(name)
        || name.replace('/', "\\").starts_with(r"\\.\")
        || guest[3..].split('\\').any(|s| {
            s.contains([':', '*', '?', '"', '<', '>', '|'])
                || s.chars().any(char::is_control)
                || s.ends_with(['.', ' '])
                || path::device_name(s).is_some()
        })
    {
        return Err(ERROR_NOT_SUPPORTED);
    }
    let (_, mount) = path::list_mounts()
        .into_iter()
        .find(|(prefix, _)| {
            guest
                .get(..prefix.len())
                .is_some_and(|p| p.eq_ignore_ascii_case(prefix))
                && (guest.len() == prefix.len() || guest.as_bytes()[prefix.len()] == b'\\')
        })
        .ok_or(ERROR_PATH_NOT_FOUND)?;
    let root = mount.canonicalize().map_err(io_error)?;
    if !mount.is_absolute() || root.parent().is_none() || path::is_host_private_keystore_path(&root)
    {
        return Err(ERROR_ACCESS_DENIED);
    }
    let host = path::to_host(&guest).ok_or(ERROR_PATH_NOT_FOUND)?;
    let suffix = host.strip_prefix(&mount).map_err(|_| ERROR_ACCESS_DENIED)?;
    let mut out = root;
    for part in suffix.components() {
        let std::path::Component::Normal(name) = part else {
            return Err(ERROR_ACCESS_DENIED);
        };
        out.push(name);
        if out.symlink_metadata().is_ok_and(|m| m.is_symlink()) {
            return Err(ERROR_ACCESS_DENIED);
        }
    }
    if path::is_host_private_keystore_path(&out)
        || (write && path::is_protected_host_open_for_write(&out))
    {
        return Err(ERROR_ACCESS_DENIED);
    }
    Ok(out)
}

/// Read a bounded guest log through a regular, single-link file descriptor.
/// Both PDH and classic event-log readers consume process-local snapshots.
/// Avoid devices, link traversal and special files even on read-only paths.
pub(crate) fn guest_log_input(name: &str, limit: usize) -> Result<Vec<u8>, u32> {
    use std::io::Read;
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    let path = local_path(name, false)?;
    let before = path.symlink_metadata().map_err(io_error)?;
    if !before.is_file() || before.nlink() != 1 {
        return Err(ERROR_ACCESS_DENIED);
    }
    if before.len() > limit as u64 {
        return Err(ERROR_FILE_TOO_LARGE_FOR_LOG);
    }
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW_ANY | libc::O_NONBLOCK)
        .open(path)
        .map_err(io_error)?;
    let current = file.metadata().map_err(io_error)?;
    if !current.is_file()
        || current.nlink() != 1
        || current.dev() != before.dev()
        || current.ino() != before.ino()
    {
        return Err(ERROR_ACCESS_DENIED);
    }
    let mut bytes = Vec::new();
    file.take(limit as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(io_error)?;
    if bytes.len() > limit {
        return Err(ERROR_FILE_TOO_LARGE_FOR_LOG);
    }
    Ok(bytes)
}
const ERROR_FILE_TOO_LARGE_FOR_LOG: u32 = 223;
