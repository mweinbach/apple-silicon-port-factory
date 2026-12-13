// SPDX-License-Identifier: LGPL-2.1-or-later
//! Publish both advertised and installed patch indices so existing Installer
//! enumeration and patch queries agree. Layout follows Wine 12.0-rc2
//! dlls/msi/action.c (publish_patches), copyright 2002-2005 Mike McCormack
//! and 2004-2005 Aric Stewart for CodeWeavers.
//! See LICENSE-LGPL-2.1 and THIRD_PARTY_NOTICES.md.

use super::*;
use transaction::Journal;

/// Keep the exact pre-patch state, including missing values, for uninstall.
/// Unsupported types are rejected before anything is published.
#[derive(Clone, Eq, PartialEq)]
pub(super) struct Versions {
    advertised: Option<u32>,
    version: Option<u32>,
    major: Option<u32>,
    minor: Option<u32>,
    display: Option<String>,
}

impl Versions {
    pub(super) fn read(scope: &Scope, code: &str) -> Result<Self, u32> {
        let published = scope.product(code).ok_or(ERROR_UNKNOWN_PRODUCT)?;
        let props = scope
            .installed_properties(code)
            .ok_or(ERROR_UNKNOWN_PRODUCT)?;
        props.wide_value("DisplayVersion", &[1])?;
        Ok(Self {
            advertised: product::dword(&published, "Version")?,
            version: product::dword(&props, "Version")?,
            major: product::dword(&props, "VersionMajor")?,
            minor: product::dword(&props, "VersionMinor")?,
            display: props.text("DisplayVersion")?,
        })
    }

    pub(super) fn from_version(version: String) -> Result<Self, u32> {
        let [major, minor, build] =
            interchange::validation::version(&version).ok_or(ERROR_PATCH_PACKAGE_INVALID)?;
        let packed_version = (major as u32) << 24 | (minor as u32) << 16 | build as u32;
        Ok(Self {
            advertised: Some(packed_version),
            version: Some(packed_version),
            major: Some(major.into()),
            minor: Some(minor.into()),
            display: Some(version),
        })
    }

    fn write(&self, j: &mut Journal, scope: &Scope, code: &str) -> Result<(), u32> {
        let (hive, product) = scope.mode.key(&scope.sid, "Products", code);
        let props = format!(
            r"{INSTALLER}\UserData\{}\Products\{code}\InstallProperties",
            scope.sid
        );
        for (root, key, name, value) in [
            (hive, &product, "Version", self.advertised),
            (HKLM, &props, "Version", self.version),
            (HKLM, &props, "VersionMajor", self.major),
            (HKLM, &props, "VersionMinor", self.minor),
        ] {
            match value {
                Some(n) => j.dword(root, key, name, n)?,
                None => j.clear(root, key, name)?,
            }
        }
        match &self.display {
            Some(text) => j.text(HKLM, &props, "DisplayVersion", text),
            None => j.clear(HKLM, &props, "DisplayVersion"),
        }
    }
}

#[derive(Clone)]
pub(super) struct Registration {
    pub(super) id: String,
    pub(super) packed: String,
    pub(super) path: String,
    pub(super) hash: Vec<u8>,
    pub(super) transforms: String,
    pub(super) removable: bool,
    date: String,
    display: Option<String>,
    url: Option<String>,
}

/// An MSP can target several products for the same user. Keep the cached
/// path and content identity, including entries created earlier in this
/// publication. Never adopt an unrelated cache left by another installer.
pub(super) type Caches = BTreeMap<(u32, String, String), (String, Vec<u8>)>;

pub(super) fn caches(store: &Store) -> Caches {
    let mut caches = Caches::new();
    for ((context, sid, _), overlay) in store.iter() {
        for patch in &overlay.entries {
            caches.insert(
                (*context, sid.clone(), patch.packed.clone()),
                (patch.path.clone(), patch.hash.clone()),
            );
        }
    }
    caches
}

impl Registration {
    pub(super) fn from_package(p: &Package, name: &str) -> Result<Self, u32> {
        let mut time = SYSTEMTIME::default();
        unsafe { crate::kernel32::time::GetLocalTime(&mut time) };
        Ok(Self {
            id: p.id.clone(),
            packed: packed(&p.id).ok_or(ERROR_PATCH_PACKAGE_INVALID)?,
            path: p.path.clone(),
            hash: p.hash.clone(),
            transforms: format!(":{name};:#{name}"),
            removable: p.removable,
            date: format!("{:04}{:02}{:02}", time.wYear, time.wMonth, time.wDay),
            display: p.display.clone(),
            url: p.url.clone(),
        })
    }

    fn check(&self, scope: &Scope, code: &str, list: &Key) -> Result<(), u32> {
        let instance = scope
            .association(code, &self.packed)
            .ok_or(ERROR_BAD_CONFIGURATION)?;
        let cache = scope
            .cached_patch(&self.packed)
            .ok_or(ERROR_BAD_CONFIGURATION)?;
        if product::dword(&instance, "State")? != Some(1)
            || product::dword(&instance, "Uninstallable")? != Some(self.removable.into())
            || instance.text("Installed")?.as_ref() != Some(&self.date)
            || instance.text("DisplayName")? != self.display
            || instance.text("MoreInfoURL")? != self.url
            || cache.text(scope.cache_name())?.as_ref() != Some(&self.path)
            || list.text(&self.packed)?.as_ref() != Some(&self.transforms)
        {
            return Err(ERROR_BAD_CONFIGURATION);
        }
        Ok(())
    }

    fn add(
        &self,
        j: &mut Journal,
        branch: &Branches,
        scope: &Scope,
        caches: &mut Caches,
    ) -> Result<(), u32> {
        let id = &self.packed;
        let instance = format!(r"{}\{id}", branch.associations);
        let cache = format!(r"{}\{id}", branch.cache);
        if Key::open(HKLM, &instance).is_some() {
            return Err(ERROR_BAD_CONFIGURATION);
        }
        let identity = (scope.context, scope.sid.clone(), id.clone());
        match (Key::open(HKLM, &cache), caches.get(&identity)) {
            (Some(key), Some((path, digest))) => {
                if path != &self.path
                    || digest != &self.hash
                    || key.text(scope.cache_name())?.as_ref() != Some(path)
                {
                    return Err(ERROR_BAD_CONFIGURATION);
                }
            }
            (None, None) => {
                j.text(HKLM, &cache, scope.cache_name(), &self.path)?;
                caches.insert(identity, (self.path.clone(), self.hash.clone()));
            }
            (Some(key), None) => {
                // A foreign cache cannot be deleted on rollback/removal.
                // Distinguish a mismatched registration from a valid cache
                // for which this process holds no ownership information.
                if key.text(scope.cache_name())?.as_ref() != Some(&self.path) {
                    return Err(ERROR_BAD_CONFIGURATION);
                }
                return Err(ERROR_PATCH_PACKAGE_UNSUPPORTED);
            }
            (None, Some(_)) => return Err(ERROR_BAD_CONFIGURATION),
        }
        j.text(branch.hive, &branch.list, id, &self.transforms)?;
        j.dword(HKLM, &instance, "State", 1)?;
        j.dword(HKLM, &instance, "Uninstallable", self.removable.into())?;
        j.text(HKLM, &instance, "Installed", &self.date)?;
        if let Some(display) = &self.display {
            j.text(HKLM, &instance, "DisplayName", display)?;
        }
        if let Some(url) = &self.url {
            j.text(HKLM, &instance, "MoreInfoURL", url)?;
        }
        Ok(())
    }

    fn remove(&self, j: &mut Journal, branch: &Branches, scope: &Scope) -> Result<(), u32> {
        let id = &self.packed;
        let instance = format!(r"{}\{id}", branch.associations);
        j.clear(branch.hive, &branch.list, id)?;
        for name in [
            "State",
            "Uninstallable",
            "Installed",
            "DisplayName",
            "MoreInfoURL",
        ] {
            j.clear(HKLM, &instance, name)?;
        }
        j.remove_empty(HKLM, &instance)?;
        // A single MSP may target several products for this SID. Leave the
        // shared cache in place while any other association still exists.
        if let Some(products) = Key::open(
            HKLM,
            &format!(r"{INSTALLER}\UserData\{}\Products", scope.sid),
        ) {
            for code in products.packed_subkeys() {
                if scope.association(&code?, id).is_some() {
                    return Ok(());
                }
            }
        }
        let cache = format!(r"{}\{id}", branch.cache);
        j.clear(HKLM, &cache, scope.cache_name())?;
        j.remove_empty(HKLM, &cache)
    }
}

struct Branches {
    hive: HANDLE,
    list: String,
    associations: String,
    cache: String,
}

impl Branches {
    fn new(scope: &Scope, code: &str) -> Self {
        let (hive, product) = scope.mode.key(&scope.sid, "Products", code);
        let data = format!(r"{INSTALLER}\UserData\{}", scope.sid);
        Self {
            hive,
            list: format!(r"{product}\Patches"),
            associations: format!(r"{data}\Products\{code}\Patches"),
            cache: format!(r"{data}\Patches"),
        }
    }
}

pub(super) fn check(scope: &Scope, code: &str, previous: Option<&Overlay>) -> Result<(), u32> {
    let paths = Branches::new(scope, code);
    let list = Key::open(paths.hive, &paths.list);
    let all = Key::open(HKLM, &paths.associations);
    let Some(old) = previous else {
        // No state imported from another installer is safe to overwrite.
        return if list.is_some() || all.is_some() {
            let registered = patch::codes(list.as_ref(), "Patches")?;
            let associated = patch::codes(all.as_ref(), "AllPatches")?;
            if registered != associated {
                return Err(ERROR_BAD_CONFIGURATION);
            }
            // A matching foreign list has no original per-property journal.
            Err(ERROR_PATCH_PACKAGE_UNSUPPORTED)
        } else {
            Ok(())
        };
    };
    let list = list.ok_or(ERROR_BAD_CONFIGURATION)?;
    let all = all.ok_or(ERROR_BAD_CONFIGURATION)?;
    let ids = old
        .entries
        .iter()
        .map(|entry| entry.packed.clone())
        .collect::<Vec<_>>();
    if patch::codes(Some(&list), "Patches")? != ids
        || patch::codes(Some(&all), "AllPatches")? != ids
        || Versions::read(scope, code)? != old.current
    {
        return Err(ERROR_BAD_CONFIGURATION);
    }
    for entry in &old.entries {
        entry.check(scope, code, &list)?;
    }
    Ok(())
}

pub(super) struct Change {
    pub(super) scope: Scope,
    pub(super) code: String,
    pub(super) cache: String,
    pub(super) transforms: String,
    pub(super) previous: Option<Arc<Overlay>>,
    pub(super) next: Option<Arc<Overlay>>,
    pub(super) expected: Versions,
}

impl Change {
    pub(super) fn publish(&self, j: &mut Journal, caches: &mut Caches) -> Result<(), u32> {
        let scope = &self.scope;
        let code = &self.code;
        let props = scope
            .installed_properties(code)
            .ok_or(ERROR_UNKNOWN_PRODUCT)?;
        if props.text(scope.cache_name())?.as_ref() != Some(&self.cache)
            || transforms::registered(scope, code)? != self.transforms
            || Versions::read(scope, code)? != self.expected
        {
            return Err(ERROR_BAD_CONFIGURATION);
        }
        check(scope, code, self.previous.as_deref())?;
        let branch = Branches::new(scope, code);
        let old = self
            .previous
            .as_ref()
            .map_or(&[][..], |v| v.entries.as_slice());
        let new = self.next.as_ref().map_or(&[][..], |v| v.entries.as_slice());
        for entry in old {
            if !new.iter().any(|p| p.id == entry.id) {
                entry.remove(j, &branch, scope)?;
            }
        }
        for entry in new {
            if !old.iter().any(|p| p.id == entry.id) {
                entry.add(j, &branch, scope, caches)?;
            }
        }
        if let Some(next) = &self.next {
            let ids = new.iter().map(|p| p.packed.as_str()).collect::<Vec<_>>();
            j.multi(branch.hive, &branch.list, "Patches", &ids)?;
            j.multi(HKLM, &branch.associations, "AllPatches", &ids)?;
            next.current.write(j, scope, code)
        } else {
            j.clear(branch.hive, &branch.list, "Patches")?;
            j.clear(HKLM, &branch.associations, "AllPatches")?;
            j.remove_empty(branch.hive, &branch.list)?;
            j.remove_empty(HKLM, &branch.associations)?;
            self.previous
                .as_ref()
                .ok_or(ERROR_UNKNOWN_PATCH)?
                .original
                .write(j, scope, code)
        }
    }
}
