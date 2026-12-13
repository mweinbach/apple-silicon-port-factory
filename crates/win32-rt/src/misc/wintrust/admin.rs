//! Guest catalog administration. Adapted from Wine 12.0-rc2
//! dlls/wintrust/{crypt.c,wintrust.spec,tests/crypt.c} and include/mscat.h.
//! Copyright 2000-2002 Stuart Caie, 2002 Patrik Stridvall, 2003 Greg Turner,
//! 2004 Francois Gouget, 2006 James Hawkins, 2007 Paul Vriens, 2008 Hans Leidekker for CodeWeavers,
//! 2008 Juan Lang. LGPL-2.1-or-later, see LICENSE-LGPL-2.1.
//!
//! Contexts select an algorithm and an existing guest catroot namespace.
//! Acquiring a context never creates directories or installs a catalog.

use super::{catalog, catalog_guest_path, guest_wide_string, Digest};
use crate::handles::HandleTable;
use crate::kernel32::memory::{guest_io_accessible, read_guest_io_bytes, write_guest_io_bytes};
use crate::kernel32::{file, sysinfo::SYSTEM_DIR};
use crate::teb::{last_error, set_last_error};
use crate::types::{err, HANDLE, INVALID_HANDLE_VALUE};
use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::Arc;

mod install;
pub use install::{CryptCATAdminAddCatalog, CryptCATAdminRemoveCatalog};
mod hash;
pub(super) use hash::{digest as member_digest, read_pe_digest};

type Result<T> = std::result::Result<T, u32>;
pub(super) const NTE_BAD_ALGID: u32 = 0x8009_0008;
const MAX_PATH: usize = 260;
const INFO_SIZE: u32 = 4 + 2 * MAX_PATH as u32;
const DEFAULT_SUBSYSTEM: [u8; 16] = [
    0x1d, 0x0a, 0x7d, 0x12, 0xf2, 0x4e, 0xd1, 0x11, 0x86, 8, 0, 0xc0, 0x4f, 0xc2, 0x95, 0xee,
];

#[derive(Clone)]
struct Admin {
    directory: String,
    algorithm: Digest,
}

struct CatalogInfo {
    owner: usize,
    hash: Vec<u8>,
    paths: Arc<[String]>,
    index: usize,
}

// An HCATINFO is a search result, distinct from both the administrator
// and the open catalog handle returned by CryptCATOpen.
static ADMINS: HandleTable<Admin> = HandleTable::new(0x4341_4400_0000, 4);
static INFOS: HandleTable<CatalogInfo> = HandleTable::new(0x4341_4900_0000, 4);

unsafe fn read<const N: usize>(src: *const u8) -> Result<[u8; N]> {
    if !guest_io_accessible(src as usize, N, false) {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let mut bytes = [0; N];
    read_guest_io_bytes(src, &mut bytes).map_err(|_| err::ERROR_INVALID_PARAMETER)?;
    Ok(bytes)
}

unsafe fn write(dst: *mut u8, bytes: &[u8]) -> Result<()> {
    if !guest_io_accessible(dst as usize, bytes.len(), true) {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    write_guest_io_bytes(dst, bytes).map_err(|_| err::ERROR_INVALID_PARAMETER)
}

fn status(result: Result<()>) -> i32 {
    match result {
        Ok(()) => 1,
        Err(error) => {
            set_last_error(error);
            0
        }
    }
}

fn directory(id: [u8; 16]) -> String {
    // A GUID's first three fields are little-endian in guest memory.
    let d1 = u32::from_le_bytes(id[..4].try_into().unwrap());
    let d2 = u16::from_le_bytes([id[4], id[5]]);
    let d3 = u16::from_le_bytes([id[6], id[7]]);
    let d4 = u16::from_be_bytes([id[8], id[9]]);
    let d5 = u64::from_be_bytes([0, 0, id[10], id[11], id[12], id[13], id[14], id[15]]);
    format!(r"{SYSTEM_DIR}\catroot\{{{d1:08x}-{d2:04x}-{d3:04x}-{d4:04x}-{d5:012x}}}")
}

unsafe fn acquire(
    output: *mut HANDLE,
    subsystem: *const u8,
    algorithm: *const u16,
    policy: *const c_void,
    flags: u32,
) -> Result<()> {
    if flags != 0 || !guest_io_accessible(output as usize, 8, true) {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    // Strong-signature policy negotiation requires provider support.
    if !policy.is_null() {
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    let algorithm = if algorithm.is_null() {
        Digest::Sha1
    } else {
        match guest_wide_string(algorithm)?.as_str() {
            "SHA1" => Digest::Sha1,
            "SHA256" => Digest::Sha256,
            _ => return Err(NTE_BAD_ALGID),
        }
    };
    let id = if subsystem.is_null() {
        DEFAULT_SUBSYSTEM
    } else {
        read(subsystem)?
    };
    let handle = ADMINS.insert(Admin {
        directory: directory(id),
        algorithm,
    });
    if let Err(error) = write(output.cast(), &handle.to_le_bytes()) {
        ADMINS.remove(handle);
        return Err(error);
    }
    Ok(())
}

pub unsafe extern "win64" fn CryptCATAdminAcquireContext(
    output: *mut HANDLE,
    subsystem: *const u8,
    flags: u32,
) -> i32 {
    status(acquire(
        output,
        subsystem,
        std::ptr::null(),
        std::ptr::null(),
        flags,
    ))
}

pub unsafe extern "win64" fn CryptCATAdminAcquireContext2(
    output: *mut HANDLE,
    subsystem: *const u8,
    algorithm: *const u16,
    policy: *const c_void,
    flags: u32,
) -> i32 {
    status(acquire(output, subsystem, algorithm, policy, flags))
}

pub unsafe extern "win64" fn CryptCATAdminReleaseContext(admin: HANDLE, flags: u32) -> i32 {
    let owner = admin as usize;
    if flags != 0 || ADMINS.remove(owner).is_none() {
        return status(Err(err::ERROR_INVALID_PARAMETER));
    }
    INFOS.retain(|_, info| info.owner != owner);
    1
}

pub unsafe extern "win64" fn CryptCATAdminCalcHashFromFileHandle(
    file: HANDLE,
    size: *mut u32,
    output: *mut u8,
    flags: u32,
) -> i32 {
    status(hash::calculate(Digest::Sha1, file, size, output, flags))
}

pub unsafe extern "win64" fn CryptCATAdminCalcHashFromFileHandle2(
    admin: HANDLE,
    file: HANDLE,
    size: *mut u32,
    output: *mut u8,
    flags: u32,
) -> i32 {
    let Some(algorithm) = ADMINS.with(admin as usize, |a| a.algorithm) else {
        return status(Err(err::ERROR_INVALID_PARAMETER));
    };
    status(hash::calculate(algorithm, file, size, output, flags))
}

fn catalog_path(directory: &str, name: &str) -> Result<String> {
    if name.is_empty() || matches!(name, "." | "..") || name.contains(['/', '\\', ':']) {
        return Err(err::ERROR_INVALID_NAME);
    }
    let full = catalog_guest_path(&format!(r"{directory}\{name}"))?;
    if full.encode_utf16().count() >= MAX_PATH {
        return Err(err::ERROR_INSUFFICIENT_BUFFER);
    }
    Ok(full)
}

unsafe fn write_info(output: *mut c_void, path: &str) -> Result<()> {
    let out = output.cast::<u8>();
    if u32::from_le_bytes(read(out)?) != INFO_SIZE {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let bytes: Vec<_> = path
        .encode_utf16()
        .chain([0])
        .flat_map(u16::to_le_bytes)
        .collect();
    if bytes.len() > 2 * MAX_PATH {
        return Err(err::ERROR_INSUFFICIENT_BUFFER);
    }
    write(out.wrapping_add(4), &bytes)
}

pub unsafe extern "win64" fn CryptCATAdminResolveCatalogPath(
    admin: HANDLE,
    name: *const u16,
    output: *mut c_void,
    flags: u32,
) -> i32 {
    if flags != 0 || name.is_null() || output.is_null() {
        return status(Err(err::ERROR_INVALID_PARAMETER));
    }
    let Some(context) = ADMINS.get_cloned(admin as usize) else {
        return status(Err(err::ERROR_INVALID_PARAMETER));
    };
    status(
        guest_wide_string(name)
            .and_then(|s| catalog_path(&context.directory, &s))
            .and_then(|path| write_info(output, &path)),
    )
}

pub unsafe extern "win64" fn CryptCATCatalogInfoFromContext(
    catalog: HANDLE,
    output: *mut c_void,
    flags: u32,
) -> i32 {
    if flags != 0 || output.is_null() {
        return status(Err(err::ERROR_INVALID_PARAMETER));
    }
    let path = INFOS.with(catalog as usize, |info| info.paths[info.index].clone());
    status(
        path.ok_or(err::ERROR_INVALID_PARAMETER)
            .and_then(|path| write_info(output, &path)),
    )
}

pub unsafe extern "win64" fn CryptCATAdminReleaseCatalogContext(
    admin: HANDLE,
    catalog: HANDLE,
    flags: u32,
) -> i32 {
    if flags != 0
        || !ADMINS.contains(admin as usize)
        || INFOS.with(catalog as usize, |info| info.owner) != Some(admin as usize)
        || INFOS.remove(catalog as usize).is_none()
    {
        return status(Err(err::ERROR_INVALID_PARAMETER));
    }
    1
}

struct Search(HANDLE);

impl Drop for Search {
    fn drop(&mut self) {
        unsafe {
            file::FindClose(self.0);
        }
    }
}

// Snapshot the VFS enumeration order, not file contents. No VFS handle
// survives the call, including on a malformed entry or failed enumeration.
fn candidates(directory: &str) -> Result<Arc<[String]>> {
    const DIRECTORY_OR_REPARSE: u32 = 0x10 | 0x400;
    let pattern: Vec<_> = format!(r"{directory}\*.cat")
        .encode_utf16()
        .chain([0])
        .collect();
    let mut data = [0u8; 592]; // WIN32_FIND_DATAW
    let raw = unsafe { file::FindFirstFileW(pattern.as_ptr(), data.as_mut_ptr()) };
    if raw == INVALID_HANDLE_VALUE {
        return Err(last_error());
    }
    let search = Search(raw);
    let mut paths = Vec::new();
    loop {
        let attributes = u32::from_le_bytes(data[..4].try_into().unwrap());
        if attributes & DIRECTORY_OR_REPARSE == 0 {
            let units = data[44..44 + 2 * MAX_PATH]
                .chunks_exact(2)
                .map(|x| u16::from_le_bytes([x[0], x[1]]))
                .take_while(|&u| u != 0);
            if let Ok(name) = char::decode_utf16(units).collect::<std::result::Result<String, _>>()
            {
                if name.to_ascii_lowercase().ends_with(".cat") {
                    if let Ok(path) = catalog_path(directory, &name) {
                        paths.try_reserve(1).map_err(|_| err::ERROR_OUTOFMEMORY)?;
                        paths.push(path);
                    }
                }
            }
        }
        if unsafe { file::FindNextFileW(search.0, data.as_mut_ptr()) } == 0 {
            return match last_error() {
                err::ERROR_NO_MORE_FILES => Ok(paths.into()),
                error => Err(error),
            };
        }
    }
}

unsafe fn enumerate(
    admin: HANDLE,
    hash: *const u8,
    length: u32,
    flags: u32,
    previous: *mut HANDLE,
) -> Result<usize> {
    let owner = admin as usize;
    let context = ADMINS
        .get_cloned(owner)
        .ok_or(err::ERROR_INVALID_PARAMETER)?;
    if flags != 0 || length as usize != context.algorithm.len() {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let hash = match length {
        20 => read::<20>(hash)?.to_vec(),
        32 => read::<32>(hash)?.to_vec(),
        _ => return Err(err::ERROR_INVALID_PARAMETER),
    };
    let previous = if previous.is_null() {
        0
    } else {
        usize::from_le_bytes(read(previous.cast())?)
    };
    let (paths, start) = if previous == 0 {
        (candidates(&context.directory)?, 0)
    } else {
        INFOS
            .with(previous, |info| {
                (info.owner == owner && info.hash == hash)
                    .then(|| (info.paths.clone(), info.index + 1))
            })
            .flatten()
            .ok_or(err::ERROR_INVALID_PARAMETER)?
    };
    for (index, path) in paths.iter().enumerate().skip(start) {
        // A missing, unreadable or unrelated catalog cannot yield a match.
        if catalog::contains_digest(path, &hash) != Ok(true) {
            continue;
        }
        // Check liveness again after I/O. ReleaseContext removes outstanding
        // results under the same lock order. Each HCATINFO can be released
        // independently, including the final one after a failed continuation.
        return ADMINS
            .with(owner, |_| {
                INFOS.insert(CatalogInfo {
                    owner,
                    hash,
                    paths: paths.clone(),
                    index,
                })
            })
            .ok_or(err::ERROR_INVALID_PARAMETER);
    }
    Err(err::ERROR_NO_MORE_FILES)
}

pub unsafe extern "win64" fn CryptCATAdminEnumCatalogFromHash(
    admin: HANDLE,
    hash: *const u8,
    length: u32,
    flags: u32,
    previous: *mut HANDLE,
) -> HANDLE {
    match enumerate(admin, hash, length, flags, previous) {
        Ok(handle) => {
            set_last_error(err::ERROR_SUCCESS);
            handle as HANDLE
        }
        Err(error) => {
            set_last_error(error);
            null_mut()
        }
    }
}

#[cfg(test)]
mod tests;
