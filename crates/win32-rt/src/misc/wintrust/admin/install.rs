//! Catalog installation and removal. See Wine 12.0-rc2
//! dlls/wintrust/{crypt.c,tests/crypt.c} and the attribution in admin.rs.
//! Installation indexes catalog metadata. Neither copying the catalog nor
//! acquiring its HCATINFO establishes trust in its members.

use super::*;
use crate::strings::to_wide_z;

const BAD_FORMAT: u32 = 11;

fn basename(directory: &str, name: &str) -> Result<String> {
    if name.ends_with([' ', '.']) {
        return Err(err::ERROR_INVALID_NAME);
    }
    catalog_path(directory, name)
}

unsafe fn install(
    admin: HANDLE,
    source: *const u16,
    selected: *const u16,
    flags: u32,
) -> Result<usize> {
    let owner = admin as usize;
    let context = ADMINS
        .get_cloned(owner)
        .ok_or(err::ERROR_INVALID_PARAMETER)?;
    if source.is_null() || flags != 0 {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let selected = if selected.is_null() {
        None
    } else {
        Some(basename(&context.directory, &guest_wide_string(selected)?)?)
    };
    let source = catalog_guest_path(&guest_wide_string(source)?)?;
    if selected
        .as_ref()
        .is_some_and(|name| source.eq_ignore_ascii_case(name))
    {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let bytes = catalog::read_catalog(&source)?;
    // Windows rejects malformed files with ERROR_BAD_FORMAT before making
    // changes. Use the same CTL parser as discovery and subsequent lookup.
    if catalog::catalog_format(&bytes) != Ok(true) {
        return Err(BAD_FORMAT);
    }
    catalog::publish::directory(&context.directory, true)?;
    let path = if let Some(target) = selected {
        catalog::publish::store(&target, &bytes, true, true)?;
        target
    } else {
        let mut target = None;
        for _ in 0..32 {
            let name = basename(&context.directory, &catalog::publish::fresh_name("cat"))?;
            match catalog::publish::store(&name, &bytes, false, true) {
                Ok(()) => {
                    target = Some(name);
                    break;
                }
                Err(err::ERROR_FILE_EXISTS | err::ERROR_ALREADY_EXISTS) => continue,
                Err(error) => return Err(error),
            }
        }
        target.ok_or(err::ERROR_FILE_EXISTS)?
    };
    ADMINS
        .with(owner, |_| {
            INFOS.insert(CatalogInfo {
                owner,
                hash: Vec::new(),
                paths: Arc::from([path]),
                index: 0,
            })
        })
        .ok_or(err::ERROR_INVALID_PARAMETER)
}

pub unsafe extern "win64" fn CryptCATAdminAddCatalog(
    admin: HANDLE,
    source: *const u16,
    selected: *const u16,
    flags: u32,
) -> HANDLE {
    match install(admin, source, selected, flags) {
        Ok(handle) => handle as HANDLE,
        Err(error) => {
            set_last_error(error);
            null_mut()
        }
    }
}

unsafe fn remove(admin: HANDLE, name: *const u16, flags: u32) -> Result<()> {
    let context = ADMINS
        .get_cloned(admin as usize)
        .ok_or(err::ERROR_INVALID_PARAMETER)?;
    if flags != 0 {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    if name.is_null() {
        return Ok(());
    }
    let name = guest_wide_string(name)?;
    // Wine and Windows accept a full path as a no-op. Only a basename can
    // ever select a file, and only within this admin's owned namespace.
    if name.is_empty() || name.contains(['\\', '/', ':']) {
        return Ok(());
    }
    let target = basename(&context.directory, &name)?;
    match catalog::publish::directory(&context.directory, false) {
        Err(err::ERROR_PATH_NOT_FOUND | err::ERROR_FILE_NOT_FOUND) => return Ok(()),
        result => result?,
    }
    let target = to_wide_z(&target);
    let attrs = file::GetFileAttributesW(target.as_ptr());
    if attrs != u32::MAX && attrs & (0x10 | 0x400) != 0 {
        return Err(err::ERROR_ACCESS_DENIED);
    }
    if file::DeleteFileW(target.as_ptr()) == 0
        && !matches!(
            last_error(),
            err::ERROR_FILE_NOT_FOUND | err::ERROR_PATH_NOT_FOUND
        )
    {
        return Err(last_error());
    }
    Ok(())
}

pub unsafe extern "win64" fn CryptCATAdminRemoveCatalog(
    admin: HANDLE,
    name: *const u16,
    flags: u32,
) -> i32 {
    status(remove(admin, name, flags))
}
