//! Idempotent driver-store operations on an existing guest package.
//! ABI and duplicate/copy contracts adapted from Wine 12.0-rc2
//! dlls/setupapi/{devinst.c,tests/devinst.c}, copyright (C) 2000 Andreas
//! Mohr for CodeWeavers and 2006 Christian Gmeiner. LGPL-2.1-or-later.
//! A byte match is never an authorization to install a driver.
use super::*;

const DELETE_SOURCE: u32 = 0x01;
const REPLACE_ONLY: u32 = 0x02;
const NO_OVERWRITE: u32 = 0x08;
const CATALOG_ONLY: u32 = 0x40000;
const NO_CATALOG: u32 = 0xe000_022f;
const NOT_OEM: u32 = 0xe000_023c;
const FILE_EXISTS: u32 = 80;
const CATALOG_ROOT: &str = r"catroot\{127d0a1d-4ef2-11d1-8608-00c04fc295ee}";

// The desktop token has no driver-install rights. If that changes, a
// real DRIVER_ACTION_VERIFY provider and package transaction are needed
// before new package registration or deletion can be allowed.
pub(in super::super::super) fn change_denied() -> u32 {
    if unsafe { IsUserAdmin() } == FALSE {
        ERROR_ACCESS_DENIED
    } else {
        log::warn!("driver store modification requires a supported driver verification provider");
        crate::types::err::ERROR_NOT_SUPPORTED
    }
}

struct Package {
    data: Vec<u8>,
    staged: Option<String>,
    catalog: Option<Vec<u8>>,
}

fn file(path: &str) -> Api<Vec<u8>> {
    read_file(&mapped(path)?, MAX_INF_BYTES)
}

fn catalog_bytes(path: &str) -> Api<Vec<u8>> {
    let bytes = file(path).map_err(|err| {
        if err == ERROR_FILE_NOT_FOUND {
            NO_CATALOG
        } else {
            err
        }
    })?;
    // Reject an arbitrary blob bearing a .cat extension. This only confirms
    // the subject format, it does not establish a valid signature or WHQL.
    let name = crate::strings::to_wide_z(path);
    if unsafe { crate::misc::wintrust::IsCatalogFile(std::ptr::null_mut(), name.as_ptr()) } == FALSE
    {
        return Err(ERROR_INVALID_DATA);
    }
    Ok(bytes)
}

impl Package {
    fn resolve(name: &str, installed: bool) -> Api<Self> {
        if name.is_empty() {
            return Err(ERROR_FILE_NOT_FOUND);
        }
        if !installed && !name.to_ascii_lowercase().ends_with(".inf") {
            mapped(&crate::path::absolute(name))?;
        }
        let full = source(name, installed)?;
        let data = file(&full)?;
        let inf = InfFile::parse(full.clone(), &data, None, 2).map_err(|(err, _)| err)?;
        let (parent, leaf) = full.rsplit_once('\\').ok_or(ERROR_INVALID_PARAMETER)?;
        let published = installed && is_published(leaf);
        let staged = if store_path(&full) {
            Some(full.clone())
        } else {
            let leaf = (!published).then_some(leaf);
            Catalog::open(leaf, &|| false)?.matching_path(&data, leaf, true, &|| false)?
        };
        let catalog = ["CatalogFile.NTamd64", "CatalogFile.NT", "CatalogFile"]
            .into_iter()
            .find_map(|key| inf.value("Version", key))
            .map(|name| {
                if !component(&name) || !name.to_ascii_lowercase().ends_with(".cat") {
                    return Err(ERROR_INVALID_DATA);
                }
                let catalog_path = if published {
                    installed_catalog(leaf)
                } else {
                    format!(r"{parent}\{name}")
                };
                let bytes = catalog_bytes(&catalog_path)?;
                if let Some(staged) = &staged {
                    let dir = staged.rsplit_once('\\').unwrap().0;
                    let target = format!(r"{dir}\{name}");
                    if !target.eq_ignore_ascii_case(&catalog_path)
                        && catalog_bytes(&target)? != bytes
                    {
                        return Err(ERROR_INVALID_DATA);
                    }
                }
                Ok(bytes)
            })
            .transpose()?;
        Ok(Self {
            data,
            staged,
            catalog,
        })
    }

    fn published(&self) -> Api<String> {
        let Some(staged) = self.staged.as_ref() else {
            return Err(ERROR_FILE_NOT_FOUND);
        };
        let original = staged.rsplit('\\').next().unwrap();
        let root = format!(r"{WINDOWS_DIR}\inf");
        let host = mapped(&root)?;
        let mut budget = MAX_INF_BYTES * 8;
        let mut result = None;
        for (index, item) in fs::read_dir(host).map_err(path_error)?.enumerate() {
            if index >= parse::MAX_ENTRIES {
                return Err(ERROR_NOT_ENOUGH_MEMORY);
            }
            let item = item.map_err(path_error)?;
            let Ok(leaf) = item.file_name().into_string() else {
                continue;
            };
            if !(is_published(&leaf) || original.eq_ignore_ascii_case(&leaf))
                || !item.file_type().map_err(path_error)?.is_file()
                || item.metadata().map_err(path_error)?.len() != self.data.len() as u64
            {
                continue;
            }
            let path = format!(r"{root}\{leaf}");
            let file = mapped(&path)?;
            if file != item.path() {
                continue;
            }
            let bytes = read_file(&file, budget.min(MAX_INF_BYTES))?;
            budget -= bytes.len() as u64;
            if bytes != self.data {
                continue;
            }
            if let Some(expected) = &self.catalog {
                if &catalog_bytes(&installed_catalog(&leaf))? != expected {
                    continue;
                }
            }
            if result.replace(path).is_some() {
                return Err(ERROR_INVALID_DATA);
            }
        }
        result.ok_or(ERROR_FILE_NOT_FOUND)
    }
}

fn installed_catalog(leaf: &str) -> String {
    let base = &leaf[..leaf.len() - 4];
    format!(r"{SYSTEM_DIR}\{CATALOG_ROOT}\{base}.cat")
}

unsafe fn add<T: Unit>(
    name: *const T,
    first: *const c_void,
    second: *const c_void,
    arch: u16,
    out: *mut T,
    length: *mut u32,
) -> HRESULT {
    if !first.is_null()
        || !second.is_null()
        || arch != AMD64
        || !cfgmgr::accessible(length as usize, 4, true)
        || !cfgmgr::accessible(out as usize, std::mem::size_of::<T>(), true)
    {
        return E_INVALIDARG;
    }
    let cap = length.read_unaligned();
    if cap < MAX_PATH {
        return E_INVALIDARG;
    }
    let Some(name) = T::input(name) else {
        return E_INVALIDARG;
    };
    let status = Package::resolve(&name, false).and_then(|package| {
        let staged = package.staged.ok_or_else(change_denied)?;
        let n = T::encode(&staged).len() + 1;
        if n <= cap as usize
            && !cfgmgr::accessible(out as usize, n * std::mem::size_of::<T>(), true)
        {
            return Err(ERROR_INVALID_PARAMETER);
        }
        devices::write_text(&staged, out, cap, length)
    });
    status.err().map_or(S_OK, hresult)
}

unsafe fn remove<T: Unit>(name: *const T, first: *const c_void, second: *const c_void) -> HRESULT {
    if !first.is_null() || !second.is_null() {
        return E_INVALIDARG;
    }
    let Some(name) = T::input(name) else {
        return E_INVALIDARG;
    };
    hresult(match Package::resolve(&name, false) {
        Err(err) => err,
        Ok(package) if package.staged.is_none() => ERROR_FILE_NOT_FOUND,
        Ok(_) => change_denied(),
    })
}

unsafe fn uninstall<T: Unit>(name: *const T, flags: u32, reserved: *const c_void) -> Api<()> {
    if !reserved.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    if flags & !1 != 0 {
        return Err(ERROR_INVALID_FLAGS);
    }
    let name = T::input(name).ok_or(ERROR_INVALID_PARAMETER)?;
    if name.is_empty() {
        return Err(ERROR_FILE_NOT_FOUND);
    }
    if !component(&name) {
        return Err(ERROR_INVALID_PARAMETER);
    }
    if !is_published(&name) {
        mapped(&format!(r"{WINDOWS_DIR}\inf\{name}"))?;
        return Err(NOT_OEM);
    }
    if Package::resolve(&name, true)?.staged.is_none() {
        return Err(ERROR_FILE_NOT_FOUND);
    }
    Err(change_denied())
}

unsafe fn copy<T: Unit>(
    name: *const T,
    location: *const T,
    media: u32,
    style: u32,
    out: *mut T,
    cap: u32,
    required: *mut u32,
    part: *mut *mut T,
) -> Api<()> {
    if media > 2
        || (media != 0 && T::input(location).is_none_or(|s| s.is_empty()))
        || (out.is_null() && cap != 0)
    {
        return Err(ERROR_INVALID_PARAMETER);
    }
    if style & !(NO_OVERWRITE | REPLACE_ONLY | CATALOG_ONLY | DELETE_SOURCE) != 0 {
        return Err(ERROR_INVALID_FLAGS);
    }
    if (!required.is_null() && !cfgmgr::accessible(required as usize, 4, true))
        || (!out.is_null()
            && !part.is_null()
            && !cfgmgr::accessible(part as usize, std::mem::size_of::<*mut T>(), true))
    {
        return Err(ERROR_INVALID_USER_BUFFER);
    }
    let source = T::input(name).ok_or(ERROR_INVALID_PARAMETER)?;
    let package = Package::resolve(&source, false)?;
    if style & CATALOG_ONLY != 0 && package.catalog.is_none() {
        return Err(NO_CATALOG);
    }
    if package.staged.is_none() && style & REPLACE_ONLY == 0 {
        return Err(change_denied());
    }
    let target = package.published()?;
    if style & DELETE_SOURCE != 0 {
        // A duplicate does not transfer ownership of the source. Do not
        // unlink the caller's file or the active package on a failed copy.
        return Err(change_denied());
    }
    let size = T::encode(&target).len() + 1;
    if !out.is_null()
        && cap as usize >= size
        && !cfgmgr::accessible(out as usize, size * std::mem::size_of::<T>(), true)
    {
        return Err(ERROR_INVALID_USER_BUFFER);
    }
    emit_string(&target, out, cap, required)?;
    if !out.is_null() && !part.is_null() {
        let base = target.rsplit_once('\\').unwrap().0;
        part.write_unaligned(out.add(T::encode(base).len() + 1));
    }
    if style & NO_OVERWRITE != 0 {
        Err(FILE_EXISTS)
    } else {
        Ok(())
    }
}

pub unsafe extern "win64" fn DriverStoreAddDriverPackageA(
    name: *const u8,
    first: *const c_void,
    second: *const c_void,
    arch: u16,
    out: *mut u8,
    length: *mut u32,
) -> HRESULT {
    add(name, first, second, arch, out, length)
}
pub unsafe extern "win64" fn DriverStoreDeleteDriverPackageA(
    name: *const u8,
    first: *const c_void,
    second: *const c_void,
) -> HRESULT {
    remove(name, first, second)
}
pub unsafe extern "win64" fn SetupCopyOEMInfA(
    name: *const u8,
    location: *const u8,
    media: u32,
    style: u32,
    out: *mut u8,
    cap: u32,
    required: *mut u32,
    part: *mut *mut u8,
) -> BOOL {
    result(copy(name, location, media, style, out, cap, required, part))
}
pub unsafe extern "win64" fn SetupUninstallOEMInfA(
    name: *const u8,
    flags: u32,
    reserved: *const c_void,
) -> BOOL {
    result(uninstall(name, flags, reserved))
}

pub unsafe extern "win64" fn DriverStoreAddDriverPackageW(
    name: *const u16,
    first: *const c_void,
    second: *const c_void,
    arch: u16,
    out: *mut u16,
    length: *mut u32,
) -> HRESULT {
    add(name, first, second, arch, out, length)
}
pub unsafe extern "win64" fn DriverStoreDeleteDriverPackageW(
    name: *const u16,
    first: *const c_void,
    second: *const c_void,
) -> HRESULT {
    remove(name, first, second)
}
pub unsafe extern "win64" fn SetupCopyOEMInfW(
    name: *const u16,
    location: *const u16,
    media: u32,
    style: u32,
    out: *mut u16,
    cap: u32,
    required: *mut u32,
    part: *mut *mut u16,
) -> BOOL {
    result(copy(name, location, media, style, out, cap, required, part))
}
pub unsafe extern "win64" fn SetupUninstallOEMInfW(
    name: *const u16,
    flags: u32,
    reserved: *const c_void,
) -> BOOL {
    result(uninstall(name, flags, reserved))
}
