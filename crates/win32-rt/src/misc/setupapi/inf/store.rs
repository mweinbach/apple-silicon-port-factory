//! Read-only identification of packages already staged in the guest driver store.
//! Package matching and the DriverStoreFindDriverPackage ABI are adapted from
//! Wine 12.0-rc2 dlls/setupapi/devinst.c and tests/devinst.c, Copyright (C)
//! 2000 Andreas Mohr for CodeWeavers. LGPL-2.1-or-later.
//! SetupGetInfDriverStoreLocation additionally accepts a published OEMnnn.inf.
//! A matching name alone never establishes that a package is staged.

use super::*;
use std::fs;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

mod oem;
pub use oem::*;

const AMD64: u16 = 9; // GetSystemInfo().wProcessorArchitecture
const MAX_PATH: u32 = 260;
const ERROR_FILE_NOT_FOUND: u32 = 2;
const ERROR_ACCESS_DENIED: u32 = 5;
const ERROR_READ_FAULT: u32 = 30;
const ERROR_FILENAME_EXCED_RANGE: u32 = 206;

fn repository() -> String {
    format!(r"{SYSTEM_DIR}\DriverStore\FileRepository")
}

fn path_error(e: std::io::Error) -> u32 {
    match e.kind() {
        std::io::ErrorKind::NotFound => ERROR_FILE_NOT_FOUND,
        std::io::ErrorKind::PermissionDenied => ERROR_ACCESS_DENIED,
        _ => ERROR_READ_FAULT,
    }
}

pub(in super::super) fn component(name: &str) -> bool {
    !name.is_empty()
        && !name.ends_with(['.', ' '])
        && !name.contains(['/', '\\', ':', '*', '?', '"', '<', '>', '|', '%'])
        && !name.chars().any(char::is_control)
}

// Only examine paths translated by the normal guest mount table. Resolve
// every candidate again through the VFS, reject any symlink below the mount,
// and never follow a nested mount out of the directory being enumerated.
pub(in super::super) fn mapped(guest: &str) -> Api<PathBuf> {
    let bytes = guest.as_bytes();
    if bytes.len() < 3
        || !bytes[0].is_ascii_alphabetic()
        || bytes[1..3] != *b":\\"
        || (bytes.len() > 3 && !guest[3..].split('\\').all(component))
    {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let host = crate::path::to_host(guest).ok_or(ERROR_FILE_NOT_FOUND)?;
    let (_, mount) = crate::path::list_mounts()
        .into_iter()
        .find(|(prefix, _)| {
            guest
                .get(..prefix.len())
                .is_some_and(|s| s.eq_ignore_ascii_case(prefix))
                && matches!(bytes.get(prefix.len()), None | Some(b'\\'))
        })
        .ok_or(ERROR_FILE_NOT_FOUND)?;
    let relative = host.strip_prefix(&mount).map_err(|_| ERROR_ACCESS_DENIED)?;
    let mut current = mount;
    for part in relative.components() {
        current.push(part);
        if fs::symlink_metadata(&current)
            .map_err(path_error)?
            .is_symlink()
        {
            return Err(ERROR_ACCESS_DENIED);
        }
    }
    Ok(host)
}

pub(super) fn read_file(host: &Path, max: u64) -> Api<Vec<u8>> {
    let attrs = fs::symlink_metadata(host).map_err(path_error)?;
    if !attrs.is_file() {
        return Err(ERROR_ACCESS_DENIED);
    }
    if attrs.len() > max {
        return Err(ERROR_NOT_ENOUGH_MEMORY);
    }
    // A replacement between checking the path and opening the file must
    // not silently redirect or block a lookup on another object.
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(host)
        .map_err(path_error)?;
    let opened = file.metadata().map_err(path_error)?;
    if !opened.is_file() || (opened.dev(), opened.ino()) != (attrs.dev(), attrs.ino()) {
        return Err(ERROR_ACCESS_DENIED);
    }
    let mut data = Vec::new();
    data.try_reserve_exact(attrs.len() as usize)
        .map_err(|_| ERROR_NOT_ENOUGH_MEMORY)?;
    file.take(max + 1)
        .read_to_end(&mut data)
        .map_err(path_error)?;
    if data.len() as u64 > max {
        return Err(ERROR_NOT_ENOUGH_MEMORY);
    }
    Ok(data)
}

fn is_inf(leaf: &str) -> bool {
    leaf.len() > 4 && leaf.to_ascii_lowercase().ends_with(".inf") && component(leaf)
}

fn is_published(leaf: &str) -> bool {
    let lower = leaf.to_ascii_lowercase();
    lower
        .strip_prefix("oem")
        .and_then(|n| n.strip_suffix(".inf"))
        .is_some_and(|n| !n.is_empty() && n.bytes().all(|c| c.is_ascii_digit()))
}

fn package_dir(dir: &str, leaf: &str) -> bool {
    if !is_inf(leaf) || !component(dir) {
        return false;
    }
    let lower = dir.to_ascii_lowercase();
    let name = leaf.to_ascii_lowercase();
    // Wine uses <base>.inf_<index>. Windows also uses names containing
    // the target architecture and a hash, with or without the extension.
    let Some(suffix) = lower
        .strip_prefix(&name)
        .or_else(|| lower.strip_prefix(&name[..name.len() - 4]))
        .and_then(|s| s.strip_prefix('_'))
    else {
        return false;
    };
    let hash = suffix.strip_prefix("amd64_").unwrap_or(suffix);
    let hash = hash.strip_prefix("neutral_").unwrap_or(hash);
    !hash.is_empty() && hash.bytes().all(|c| c.is_ascii_hexdigit())
}

fn store_path(path: &str) -> bool {
    let Some((parent, leaf)) = path.rsplit_once('\\') else {
        return false;
    };
    let Some((root, dir)) = parent.rsplit_once('\\') else {
        return false;
    };
    root.eq_ignore_ascii_case(&repository()) && package_dir(dir, leaf)
}

fn source(name: &str, installed: bool) -> Api<String> {
    if name.is_empty() {
        return Err(ERROR_FILE_NOT_FOUND);
    }
    if name.contains('%') || name.starts_with(['\\', '/']) && !name.starts_with(r"\\?\") {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let system_inf = format!(r"{WINDOWS_DIR}\inf");
    let full = if installed && !name.contains(['\\', '/', ':']) {
        format!(r"{system_inf}\{name}")
    } else {
        crate::path::absolute(name)
    };
    let (parent, leaf) = full.rsplit_once('\\').ok_or(ERROR_INVALID_PARAMETER)?;
    if !is_inf(leaf) {
        return Err(ERROR_INVALID_PARAMETER);
    }
    if installed && !parent.eq_ignore_ascii_case(&system_inf) && !store_path(&full) {
        return Err(ERROR_FILE_NOT_FOUND);
    }
    Ok(full)
}

struct Staged {
    guest: String,
    file: PathBuf,
}

// A per-request index avoids walking the store once per system INF. Size is
// only a prefilter. Full byte comparison establishes every positive match.
pub(super) struct Catalog {
    by_size: HashMap<u64, Vec<Staged>>,
    entries: usize,
    storage: usize,
    bytes_left: u64,
}

impl Catalog {
    fn step(&mut self, stop: &dyn Fn() -> bool) -> Api<()> {
        if stop() {
            return Err(driver_scan::ERROR_CANCELLED);
        }
        self.entries = self.entries.checked_sub(1).ok_or(ERROR_NOT_ENOUGH_MEMORY)?;
        Ok(())
    }

    fn directory(
        &mut self,
        root: &str,
        dir: &str,
        host: &Path,
        name: Option<&str>,
        stop: &dyn Fn() -> bool,
    ) -> Api<()> {
        let guest = format!(r"{root}\{dir}");
        if mapped(&guest)?.as_path() != host {
            return Ok(());
        }
        for entry in fs::read_dir(host).map_err(path_error)? {
            self.step(stop)?;
            let entry = entry.map_err(path_error)?;
            let Some(leaf) = entry.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            if name.is_some_and(|n| !leaf.eq_ignore_ascii_case(n))
                || !package_dir(dir, &leaf)
                || !entry.file_type().map_err(path_error)?.is_file()
            {
                continue;
            }
            let size = entry.metadata().map_err(path_error)?.len();
            if size > MAX_INF_BYTES {
                continue;
            }
            let path = format!(r"{guest}\{leaf}");
            let file = mapped(&path)?;
            if file != entry.path() {
                continue;
            }
            self.storage = self
                .storage
                .checked_sub(path.len() + file.as_os_str().len() + std::mem::size_of::<Staged>())
                .ok_or(ERROR_NOT_ENOUGH_MEMORY)?;
            self.by_size
                .entry(size)
                .or_default()
                .push(Staged { guest: path, file });
        }
        Ok(())
    }

    pub(super) fn open(name: Option<&str>, stop: &dyn Fn() -> bool) -> Api<Self> {
        let mut index = Self {
            by_size: HashMap::new(),
            entries: parse::MAX_ENTRIES,
            storage: MAX_INF_BYTES as usize * 4,
            bytes_left: MAX_INF_BYTES * 8,
        };
        let root = repository();
        let host = match mapped(&root) {
            Ok(host) => host,
            Err(ERROR_FILE_NOT_FOUND) => return Ok(index),
            Err(err) => return Err(err),
        };
        for item in fs::read_dir(host).map_err(path_error)? {
            index.step(stop)?;
            let item = item.map_err(path_error)?;
            let Some(dir) = item.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            if !component(&dir)
                || !item.file_type().map_err(path_error)?.is_dir()
                || name.is_some_and(|leaf| !package_dir(&dir, leaf))
            {
                continue;
            }
            index.directory(&root, &dir, &item.path(), name, stop)?;
        }
        Ok(index)
    }

    fn matching_path(
        &mut self,
        data: &[u8],
        leaf: Option<&str>,
        unique: bool,
        stop: &dyn Fn() -> bool,
    ) -> Api<Option<String>> {
        let mut result = None;
        let Some(files) = self.by_size.get(&(data.len() as u64)) else {
            return Ok(None);
        };
        for file in files {
            if stop() {
                return Err(driver_scan::ERROR_CANCELLED);
            }
            self.entries = self.entries.checked_sub(1).ok_or(ERROR_NOT_ENOUGH_MEMORY)?;
            if leaf.is_some_and(|name| {
                !name.eq_ignore_ascii_case(file.guest.rsplit('\\').next().unwrap())
            }) || mapped(&file.guest)? != file.file
            {
                continue;
            }
            let candidate = read_file(&file.file, self.bytes_left.min(MAX_INF_BYTES))?;
            self.bytes_left -= candidate.len() as u64;
            if data != candidate {
                continue;
            }
            if !unique {
                return Ok(Some(file.guest.clone()));
            }
            // A published name can conceal the original package identity.
            // Do not guess between distinct byte-identical staged records.
            if result.replace(file.guest.clone()).is_some() {
                return Err(ERROR_INVALID_DATA);
            }
        }
        Ok(result)
    }

    // DI_FLAGSEX_SEARCH_PUBLISHED_INFS only needs proof that a matching
    // package exists. Keep the system INF path in SP_DRVINFO_DETAIL_DATA.
    pub(super) fn published_inf(
        &mut self,
        name: &str,
        stop: &dyn Fn() -> bool,
    ) -> Api<Option<InfFile>> {
        let full = source(name, true)?;
        let data = read_file(&mapped(&full)?, self.bytes_left.min(MAX_INF_BYTES))?;
        self.bytes_left -= data.len() as u64;
        let leaf = full.rsplit('\\').next().unwrap();
        if self
            .matching_path(&data, (!is_published(leaf)).then_some(leaf), false, stop)?
            .is_none()
        {
            return Ok(None);
        }
        InfFile::parse(full, &data, None, 2)
            .map(Some)
            .map_err(|(err, _)| err)
    }
}

fn find(name: &str, installed: bool) -> Api<String> {
    let full = source(name, installed)?;
    let host = mapped(&full)?;
    let data = read_file(&host, MAX_INF_BYTES)?;
    // Validate the exact bytes that are compared. Never parse a second read
    // of a source that may have changed under us.
    InfFile::parse(full.clone(), &data, None, 2).map_err(|(err, _)| err)?;
    if store_path(&full) {
        return Ok(full);
    }
    let leaf = full.rsplit('\\').next().unwrap();
    let name = (!(installed && is_published(leaf))).then_some(leaf);
    Catalog::open(name, &|| false)?
        .matching_path(&data, name, true, &|| false)?
        .ok_or(ERROR_NOT_FOUND)
}

pub(in super::super) unsafe fn location(
    name: LPCWSTR,
    platform: *const c_void,
    locale: LPCWSTR,
    out: LPWSTR,
    capacity: u32,
    required: *mut u32,
) -> BOOL {
    if !required.is_null() {
        if !cfgmgr::accessible(required as usize, 4, true) {
            return devices::finish(Err(ERROR_INVALID_USER_BUFFER));
        }
        required.write_unaligned(0);
    }
    if name.is_null()
        || !platform.is_null()
        || !locale.is_null()
        || (out.is_null() && capacity != 0)
    {
        return devices::finish(Err(ERROR_INVALID_PARAMETER));
    }
    let Ok(name) = crate::kernel32::memory::read_terminated_text(name as usize, true, 32768) else {
        return devices::finish(Err(ERROR_INVALID_PARAMETER));
    };
    let result = find(&name, true)
        .map_err(|e| {
            if e == ERROR_NOT_FOUND {
                ERROR_FILE_NOT_FOUND
            } else {
                e
            }
        })
        .and_then(|path| {
            if path.encode_utf16().count() >= MAX_PATH as usize {
                return Err(ERROR_FILENAME_EXCED_RANGE);
            }
            let needed = path.encode_utf16().count() + 1;
            if capacity as usize >= needed && !cfgmgr::accessible(out as usize, needed * 2, true) {
                return Err(ERROR_INVALID_USER_BUFFER);
            }
            devices::write_text(&path, out, capacity, required)
        });
    devices::finish(result)
}

fn hresult(error: u32) -> HRESULT {
    if (error as i32) <= 0 {
        error as HRESULT
    } else {
        (0x8007_0000 | (error & 0xffff)) as HRESULT
    }
}

unsafe fn package<T: Unit>(
    name: *const T,
    reserved: [*const c_void; 3],
    architecture: u16,
    out: *mut T,
    length: *mut u32,
) -> HRESULT {
    if name.is_null()
        || !cfgmgr::accessible(out as usize, std::mem::size_of::<T>(), true)
        || !cfgmgr::accessible(length as usize, 4, true)
        || reserved.iter().any(|p| !p.is_null())
        || architecture != AMD64
    {
        return E_INVALIDARG;
    }
    let capacity = length.read_unaligned();
    if capacity < MAX_PATH {
        return E_INVALIDARG;
    }
    let wide = std::mem::size_of::<T>() == 2;
    let Ok(file) = crate::kernel32::memory::read_terminated_text(name as usize, wide, 32768) else {
        return E_INVALIDARG;
    };
    match find(&file, false) {
        Ok(path) => {
            let needed = if wide {
                path.encode_utf16().count()
            } else {
                path.len()
            } + 1;
            if capacity as usize >= needed
                && !cfgmgr::accessible(out as usize, needed * std::mem::size_of::<T>(), true)
            {
                return E_INVALIDARG;
            }
            match devices::write_text(&path, out, capacity, length) {
                Ok(()) => S_OK,
                Err(error) => hresult(error),
            }
        }
        Err(error) => {
            // Windows reports an empty result and zero length on a miss
            // (see the native expectations in setupapi/tests/devinst.c).
            out.write_unaligned(T::default());
            length.write_unaligned(0);
            hresult(error)
        }
    }
}

pub unsafe extern "win64" fn DriverStoreFindDriverPackageA(
    name: LPCSTR,
    first: *const c_void,
    second: *const c_void,
    architecture: u16,
    fourth: *const c_void,
    out: LPSTR,
    length: *mut u32,
) -> HRESULT {
    package(name, [first, second, fourth], architecture, out, length)
}

pub unsafe extern "win64" fn DriverStoreFindDriverPackageW(
    name: LPCWSTR,
    first: *const c_void,
    second: *const c_void,
    architecture: u16,
    fourth: *const c_void,
    out: LPWSTR,
    length: *mut u32,
) -> HRESULT {
    package(name, [first, second, fourth], architecture, out, length)
}

#[cfg(test)]
mod tests;
