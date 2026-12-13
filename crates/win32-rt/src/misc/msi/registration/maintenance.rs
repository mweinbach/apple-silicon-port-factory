// SPDX-License-Identifier: LGPL-2.1-or-later
//! Feature maintenance and first-run collection for a registered guest MSI.
//! Action order and mode bits follow Wine 12.0-rc2 dlls/msi/msi.c and
//! include/msi.h, copyright 2002-2005 Mike McCormack and 2004-2005 Aric
//! Stewart for CodeWeavers. See LICENSE-LGPL-2.1 and THIRD_PARTY_NOTICES.md.

use super::*;
use feature::maintenance::{prepare, Publication, Request};

struct Session {
    start: transaction::Registration,
    id: MSIHANDLE,
    scope: product::Scope,
    product: String,
    cache: String,
    source: Option<String>,
    transforms: String,
}

impl Drop for Session {
    fn drop(&mut self) {
        unsafe {
            MsiCloseHandle(self.id);
        }
    }
}

impl Session {
    fn open(name: &str) -> Result<Self, u32> {
        let product = packed(name).ok_or(ERROR_INVALID_PARAMETER)?;
        let start = transaction::snapshot();
        let scope = product::Scope::locate(&product)?;
        let cache = product::property(name, None, Some(scope.context), "LocalPackage").map_err(
            |error| {
                if error == ERROR_UNKNOWN_PROPERTY {
                    ERROR_UNKNOWN_PRODUCT
                } else {
                    error
                }
            },
        )?;
        if !filelist::valid_cache_path(&cache) {
            return Err(ERROR_INSTALL_PACKAGE_OPEN_FAILED);
        }
        let transforms = transforms::registered(&scope, &product)?;
        let mut id = 0;
        let rc = unsafe { MsiOpenProductW(to_wide_z(name).as_ptr(), &mut id) };
        if rc != ERROR_SUCCESS {
            return Err(rc);
        }
        let source = state::install_source(&scope.sid, &product).ok().flatten();
        Ok(Self {
            transforms,
            source,
            start,
            id,
            scope,
            product,
            cache,
        })
    }

    fn verify(&self) -> Result<(), u32> {
        let installed = self
            .scope
            .installed_properties(&self.product)
            .ok_or(ERROR_UNKNOWN_PRODUCT)?;
        if transforms::registered(&self.scope, &self.product)? != self.transforms
            || installed.text(self.scope.cache_name())?.as_deref() != Some(self.cache.as_str())
        {
            return Err(ERROR_BAD_CONFIGURATION);
        }
        Ok(())
    }

    fn publish(&self, changes: Vec<Publication>) -> Result<(), u32> {
        let product = &self.product;
        let sid = &self.scope.sid;
        let (root, features) = self.scope.mode.key(sid, "Features", product);
        let base = format!(r"{INSTALLER}\UserData\{sid}");
        let data = format!(r"{base}\Products\{product}\Features");
        self.start.publish(|journal| {
            self.verify()?;
            if self.source != state::install_source(sid, product).ok().flatten() {
                return Err(ERROR_BAD_CONFIGURATION);
            }
            for change in changes {
                for component in change.remove_sources {
                    let key = packed(&component).ok_or(ERROR_BAD_CONFIGURATION)?;
                    let target = format!(r"{base}\Components\{key}");
                    let current = Key::open(HKLM, &target).ok_or(ERROR_BAD_CONFIGURATION)?;
                    if !current
                        .text(product)?
                        .is_some_and(|path| state::is_source(&path))
                    {
                        return Err(ERROR_BAD_CONFIGURATION);
                    }
                    journal.clear(HKLM, &target, product)?;
                    let empty = current.name(0) == Err(ERROR_NO_MORE_ITEMS);
                    drop(current);
                    if empty {
                        journal.remove_empty(HKLM, &target)?;
                    }
                }
                for (component, path) in change.paths {
                    let key = packed(&component).ok_or(ERROR_BAD_CONFIGURATION)?;
                    let target = format!(r"{base}\Components\{key}");
                    if let Some(existing) = Key::open(HKLM, &target) {
                        if existing
                            .text(product)?
                            .is_some_and(|old| !old.eq_ignore_ascii_case(&path))
                        {
                            // A package must never redirect a registered component
                            // to a different file just because that file exists.
                            return Err(ERROR_BAD_CONFIGURATION);
                        }
                    }
                    journal.text(HKLM, &target, product, &path)?;
                }
                journal.text(root, &features, &change.name, &change.parent)?;
                if let Some(value) = change.data {
                    journal.text(HKLM, &data, &change.name, &value)?;
                } else {
                    journal.clear(HKLM, &data, &change.name)?;
                }
            }
            Ok(())
        })
    }

    fn collect(&self) -> Result<(), u32> {
        // Run only the package's FirstRun action through the existing
        // non-executing action engine. No host identity or UI is synthesized.
        let rc = feature::do_action(self.id, "FirstRun");
        if rc != ERROR_SUCCESS {
            return Err(rc);
        }
        let values: Vec<_> = {
            let state = msi_state().lock().unwrap_or_else(|e| e.into_inner());
            let Some(MsiObject::Install(install)) = state.handles.get(&self.id) else {
                return Err(ERROR_INVALID_HANDLE);
            };
            [
                ("USERNAME", "RegOwner"),
                ("COMPANYNAME", "RegCompany"),
                ("ProductID", "ProductID"),
            ]
            .into_iter()
            .filter_map(|(name, key)| {
                install
                    .properties
                    .get(name)
                    .filter(|s| !s.is_empty())
                    .map(|s| (key, s.clone()))
            })
            .collect()
        };
        if values.is_empty() {
            return Err(ERROR_INSTALL_FAILURE);
        }
        let props = format!(
            r"{INSTALLER}\UserData\{}\Products\{}\InstallProperties",
            self.scope.sid, self.product
        );
        self.start.publish(|journal| {
            self.verify()?;
            for (name, value) in values {
                journal.text(HKLM, &props, name, &value)?;
            }
            Ok(())
        })
    }
}

fn collect<T>(product: *const T) -> Result<(), u32> {
    let name = input::text(product)?;
    let _operation = transaction::enter()?;
    let session = Session::open(&name).map_err(|_| ERROR_INVALID_PARAMETER)?;
    session.collect()
}

fn maintenance<T>(product: *const T, request: Request) -> Result<(), u32> {
    let name = input::text(product)?;
    let _operation = transaction::enter()?;
    let session = Session::open(&name)?;
    let changes = prepare(session.id, &request, session.source.as_deref())?;
    session.publish(changes)
}

fn configure<T>(product: *const T, feature: *const T, state: INSTALLSTATE) -> Result<(), u32> {
    let name = input::text(feature)?;
    if name.is_empty() || !(INSTALLSTATE_ADVERTISED..=INSTALLSTATE_DEFAULT).contains(&state) {
        return Err(ERROR_INVALID_PARAMETER);
    }
    maintenance(product, Request::Configure(name, state))
}

fn reinstall<T>(product: *const T, feature: *const T, mode: u32) -> Result<(), u32> {
    let name = input::text(feature)?;
    if name.is_empty() || mode & !0x7ff != 0 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    maintenance(product, Request::Reinstall(name, mode))
}

fn missing_component<T>(
    product: *const T,
    component: *const T,
    state: INSTALLSTATE,
) -> Result<(), u32> {
    let code = input::text(component)?;
    if !is_valid_guid_braced(&code)
        || !matches!(
            state,
            INSTALLSTATE_LOCAL | INSTALLSTATE_SOURCE | INSTALLSTATE_DEFAULT
        )
    {
        return Err(ERROR_INVALID_PARAMETER);
    }
    maintenance(product, Request::Component(code, state))
}

fn missing_file<T>(product: *const T, file: *const T) -> Result<(), u32> {
    let file = input::text(file)?;
    if file.is_empty() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    maintenance(product, Request::File(file))
}

pub unsafe extern "win64" fn MsiCollectUserInfoA(product: LPCSTR) -> u32 {
    collect(product).err().unwrap_or(ERROR_SUCCESS)
}

pub unsafe extern "win64" fn MsiCollectUserInfoW(product: LPCWSTR) -> u32 {
    collect(product).err().unwrap_or(ERROR_SUCCESS)
}

pub unsafe extern "win64" fn MsiConfigureFeatureA(
    product: LPCSTR,
    feature: LPCSTR,
    state: INSTALLSTATE,
) -> u32 {
    configure(product, feature, state)
        .err()
        .unwrap_or(ERROR_SUCCESS)
}

pub unsafe extern "win64" fn MsiConfigureFeatureW(
    product: LPCWSTR,
    feature: LPCWSTR,
    state: INSTALLSTATE,
) -> u32 {
    configure(product, feature, state)
        .err()
        .unwrap_or(ERROR_SUCCESS)
}

pub unsafe extern "win64" fn MsiReinstallFeatureA(
    product: LPCSTR,
    feature: LPCSTR,
    mode: u32,
) -> u32 {
    reinstall(product, feature, mode)
        .err()
        .unwrap_or(ERROR_SUCCESS)
}

pub unsafe extern "win64" fn MsiReinstallFeatureW(
    product: LPCWSTR,
    feature: LPCWSTR,
    mode: u32,
) -> u32 {
    reinstall(product, feature, mode)
        .err()
        .unwrap_or(ERROR_SUCCESS)
}

pub unsafe extern "win64" fn MsiInstallMissingComponentA(
    product: LPCSTR,
    component: LPCSTR,
    state: INSTALLSTATE,
) -> u32 {
    missing_component(product, component, state)
        .err()
        .unwrap_or(ERROR_SUCCESS)
}

pub unsafe extern "win64" fn MsiInstallMissingComponentW(
    product: LPCWSTR,
    component: LPCWSTR,
    state: INSTALLSTATE,
) -> u32 {
    missing_component(product, component, state)
        .err()
        .unwrap_or(ERROR_SUCCESS)
}

pub unsafe extern "win64" fn MsiInstallMissingFileA(product: LPCSTR, file: LPCSTR) -> u32 {
    missing_file(product, file).err().unwrap_or(ERROR_SUCCESS)
}

pub unsafe extern "win64" fn MsiInstallMissingFileW(product: LPCWSTR, file: LPCWSTR) -> u32 {
    missing_file(product, file).err().unwrap_or(ERROR_SUCCESS)
}

#[cfg(test)]
mod tests;
