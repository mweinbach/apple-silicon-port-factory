// SPDX-License-Identifier: LGPL-2.1-or-later
//! Guest-only metadata servicing. Decode the MSPs, sequence them against the
//! actual installed database and execute both transforms on a private image.
//! Keep the unpatched MSI and original MSPs immutable. The visible Property
//! table and product/patch registrations are committed together and roll back
//! with the owning Installer transaction. No service, CAB or executable runs.
//!
//! Adapted from Wine 12.0-rc2 dlls/msi/{msi.c,action.c,patch.c}, copyright
//! 2002-2005 Mike McCormack, 2004-2005 Aric Stewart and 2010-2011 Hans
//! Leidekker for CodeWeavers. See LICENSE-LGPL-2.1 and THIRD_PARTY_NOTICES.md.

use self::registry::{Change, Registration, Versions};
use self::transform::Package;
use super::*;
use product::Scope;

mod arguments;
mod registry;
mod transform;

const ERROR_PATCH_PACKAGE_OPEN_FAILED: u32 = 1635;
const ERROR_PATCH_PACKAGE_INVALID: u32 = 1636;
const ERROR_PATCH_PACKAGE_UNSUPPORTED: u32 = 1637;
const ERROR_PATCH_TARGET_NOT_FOUND: u32 = 1642;
const ERROR_PATCH_PACKAGE_REJECTED: u32 = 1643;
const ERROR_PATCH_REMOVAL_UNSUPPORTED: u32 = 1646;
const ERROR_UNKNOWN_PATCH: u32 = 1647;
const ERROR_PATCH_NO_SEQUENCE: u32 = 1648;
const ERROR_PATCH_REMOVAL_DISALLOWED: u32 = 1649;
const SINGLE_INSTANCE: i32 = 2;
const MAX_PATCHES: usize = 256;
const MAX_BYTES: usize = 512 << 20;

pub(in crate::misc::msi) type Store = Arc<BTreeMap<Instance, Arc<Overlay>>>;

pub(in crate::misc::msi) struct Overlay {
    cache: String,
    hash: Vec<u8>,
    transforms: transforms::Identity,
    original: Versions,
    current: Versions,
    entries: Vec<Registration>,
    property: MsiTable,
}

fn policy(removing: bool) -> Result<(), u32> {
    let Some(key) = Key::open(HKLM, r"Software\Policies\Microsoft\Windows\Installer") else {
        return Ok(());
    };
    let (name, error) = if removing {
        ("DisablePatchUninstall", ERROR_PATCH_REMOVAL_DISALLOWED)
    } else {
        ("DisablePatch", ERROR_PATCH_PACKAGE_REJECTED)
    };
    if product::dword(&key, name)? == Some(1) {
        Err(error)
    } else {
        Ok(())
    }
}

/// The same product opened as a database remains the original MSI. Only a
/// registered product session observes its validated process-local patch set.
pub(in crate::misc::msi) fn opened(
    product: &str,
    cache: &str,
    db: &mut MsiDatabase,
) -> Result<(), u32> {
    let state = transaction::snapshot();
    let code = packed(product).ok_or(ERROR_INVALID_PARAMETER)?;
    let scope = Scope::locate(&code)?;
    let key = (scope.context, scope.sid.clone(), code.clone());
    let applied = state.patches.get(&key);
    let cached = state.transforms.get(&key);
    if applied.is_none() && cached.is_none() && transforms::registered(&scope, &code)?.is_empty() {
        return Ok(());
    }
    let image = db.image.clone().ok_or(ERROR_BAD_CONFIGURATION)?;
    let bytes = image.bytes().ok_or(ERROR_BAD_CONFIGURATION)?;
    let mut budget = MAX_BYTES
        .checked_sub(bytes.len())
        .ok_or(ERROR_OUTOFMEMORY)?;
    let identity = transforms::installed(
        &scope,
        &code,
        db,
        bytes,
        &mut budget,
        cached.map(AsRef::as_ref),
    )?;
    let Some(applied) = applied else {
        return Ok(());
    };
    if cache != applied.cache
        || transform::digest(bytes) != applied.hash
        || identity != applied.transforms
    {
        return Err(ERROR_BAD_CONFIGURATION);
    }
    registry::check(&scope, &code, Some(applied))?;
    db.tables
        .insert("Property".into(), applied.property.clone());
    Ok(())
}

struct Target {
    scope: Scope,
    code: String,
    cache: String,
    previous: Option<Arc<Overlay>>,
    transforms: Option<Arc<transforms::Cached>>,
}

impl Target {
    fn find(
        product: &str,
        context: u32,
        before: &transaction::Registration,
    ) -> Result<Option<Self>, u32> {
        let code = packed(product).ok_or(ERROR_INVALID_PARAMETER)?;
        let scope = Scope::new(context, None)?;
        let Some(props) = scope.installed_properties(&code) else {
            return Ok(None);
        };
        let Some(cache) = props.text(scope.cache_name())?.filter(|s| !s.is_empty()) else {
            return Ok(None);
        };
        let key = (context, scope.sid.clone(), code.clone());
        let transforms = before.transforms.get(&key).cloned();
        let previous = before.patches.get(&key).cloned();
        Ok(Some(Self {
            scope,
            code,
            cache,
            transforms,
            previous,
        }))
    }

    fn select_removals(&self, ids: &BTreeMap<String, Option<Vec<u8>>>) -> Result<(), u32> {
        for (id, hash) in ids {
            let packed = packed(id).ok_or(ERROR_INVALID_PARAMETER)?;
            let key = self
                .scope
                .association(&self.code, &packed)
                .ok_or(ERROR_UNKNOWN_PATCH)?;
            if product::dword(&key, "State")? != Some(1) {
                return Err(ERROR_UNKNOWN_PATCH);
            }
            let removable = match product::dword(&key, "Uninstallable") {
                Ok(value) => value == Some(1),
                Err(ERROR_BAD_CONFIGURATION) => key.text("Uninstallable")?.as_deref() == Some("1"),
                Err(error) => return Err(error),
            };
            if !removable {
                return Err(ERROR_PATCH_REMOVAL_UNSUPPORTED);
            }
            let Some(patch) = self
                .previous
                .as_ref()
                .and_then(|previous| previous.entries.iter().find(|p| &p.id == id))
            else {
                // An external installer may have changed payloads and its
                // metadata alone cannot reconstruct those changes.
                return Err(ERROR_PATCH_REMOVAL_UNSUPPORTED);
            };
            if !patch.removable {
                return Err(ERROR_PATCH_REMOVAL_UNSUPPORTED);
            }
            if hash.as_ref().is_some_and(|h| *h != patch.hash) {
                return Err(ERROR_PATCH_PACKAGE_INVALID);
            }
        }
        Ok(())
    }

    fn prepare(
        self,
        additions: &[Package],
        removals: &BTreeMap<String, Option<Vec<u8>>>,
        properties: &BTreeMap<String, String>,
        budget: &mut usize,
    ) -> Result<Option<Change>, u32> {
        let removing = !removals.is_empty();
        if removing {
            self.select_removals(removals)?;
        }
        let scope = &self.scope;
        let code = &self.code;
        let previous = self.previous.as_deref();
        registry::check(scope, code, previous)?;
        let expected = Versions::read(scope, code)?;
        let original = previous.map_or_else(|| expected.clone(), |p| p.original.clone());
        let bytes =
            filelist::package_bytes(&self.cache, budget, ERROR_INSTALL_PACKAGE_OPEN_FAILED)?;
        let hash = transform::digest(&bytes);
        if previous.is_some_and(|p| p.hash != hash || p.cache != self.cache) {
            return Err(ERROR_BAD_CONFIGURATION);
        }
        let mut db = compound::database(&bytes, None).ok_or(ERROR_INSTALL_PACKAGE_INVALID)?;
        let transforms = transforms::installed(
            scope,
            code,
            &mut db,
            &bytes,
            budget,
            self.transforms.as_deref(),
        )?;
        if previous.is_some_and(|p| p.transforms != transforms) {
            return Err(ERROR_BAD_CONFIGURATION);
        }
        let names = transforms.names.clone();
        drop(bytes);
        if db
            .get_property("ProductCode")
            .and_then(|s| packed(&s))
            .as_ref()
            != Some(code)
        {
            return Err(ERROR_BAD_CONFIGURATION);
        }
        let base_version = db
            .get_property("ProductVersion")
            .ok_or(ERROR_INSTALL_PACKAGE_INVALID)?;
        let mut inputs = Vec::new();
        let mut entries = Vec::new();
        if let Some(applied) = previous {
            for patch in &applied.entries {
                if removals.contains_key(&patch.id) {
                    continue;
                }
                let package = Package::load(&patch.path, budget)?;
                if package.id != patch.id || package.hash != patch.hash {
                    return Err(ERROR_BAD_CONFIGURATION);
                }
                inputs.push(package);
                entries.push(patch.clone());
            }
        }
        let retained = inputs.len();
        for package in additions {
            if let Some(earlier) = inputs.iter().find(|p| p.id == package.id) {
                if earlier.hash != package.hash {
                    return Err(ERROR_PATCH_NO_SEQUENCE);
                }
                continue;
            }
            inputs.push(package.clone());
        }
        let order = transform::project(&mut db, &inputs, retained, removing)?;
        for (n, (index, name)) in order.into_iter().enumerate() {
            if n < retained {
                if entries[n].transforms != format!(":{name};:#{name}") {
                    return Err(ERROR_PATCH_NO_SEQUENCE);
                }
            } else {
                entries.push(Registration::from_package(&inputs[index], &name)?);
            }
        }
        if !removing && entries.len() == retained {
            // All requested patches are already registered or inapplicable.
            return Ok(None);
        }
        run_actions(&db, properties, removals)?;
        let next = if entries.is_empty() {
            None
        } else {
            let version = db
                .get_property("ProductVersion")
                .ok_or(ERROR_PATCH_PACKAGE_INVALID)?;
            let property = db
                .tables
                .remove("Property")
                .ok_or(ERROR_PATCH_PACKAGE_INVALID)?;
            let current = if version == base_version {
                original.clone()
            } else {
                Versions::from_version(version)?
            };
            Some(Arc::new(Overlay {
                cache: self.cache.clone(),
                hash,
                transforms,
                original,
                current,
                entries,
                property,
            }))
        };
        Ok(Some(Change {
            scope: self.scope,
            code: self.code,
            cache: self.cache,
            transforms: names,
            previous: self.previous,
            next,
            expected,
        }))
    }
}

// Keep command-line properties and assignment actions session-local.
// Only transform results and validated patch registration enter the journal.
fn run_actions(
    db: &MsiDatabase,
    properties: &BTreeMap<String, String>,
    removals: &BTreeMap<String, Option<Vec<u8>>>,
) -> Result<(), u32> {
    for key in properties.keys() {
        if !matches!(
            key.as_str(),
            "REINSTALL" | "REINSTALLMODE" | "REBOOT" | "PATCH" | "MSIPATCHREMOVE"
        ) && db.get_property(key).is_none()
        {
            return Err(ERROR_PATCH_PACKAGE_UNSUPPORTED);
        }
    }
    if properties.contains_key("REINSTALL")
        && ["File", "Component", "Registry", "Shortcut"]
            .iter()
            .any(|name| feature::rows(db, name).next().is_some())
    {
        return Err(ERROR_PATCH_PACKAGE_UNSUPPORTED);
    }
    if [
        "InstallUISequence",
        "InstallExecuteSequence",
        "LaunchCondition",
    ]
    .iter()
    .all(|name| db.find_table_key(name).is_none())
    {
        return Ok(());
    }
    let mut handle = 0;
    let rc = unsafe {
        create_install_session(Arc::new(Mutex::new(db.clone())), None, true, &mut handle)
    };
    if rc != ERROR_SUCCESS {
        return Err(rc);
    }
    struct Session(MSIHANDLE);
    impl Drop for Session {
        fn drop(&mut self) {
            unsafe {
                MsiCloseHandle(self.0);
            }
        }
    }
    let _session = Session(handle);
    {
        let mut state = msi_state().lock().unwrap_or_else(|e| e.into_inner());
        let Some(MsiObject::Install(inst)) = state.handles.get_mut(&handle) else {
            return Err(ERROR_INVALID_HANDLE);
        };
        for (key, value) in properties {
            if value.is_empty() {
                inst.properties.remove(key);
            } else {
                inst.properties.insert(key.clone(), value.clone());
            }
        }
        if !removals.is_empty() {
            let ids = removals
                .keys()
                .map(String::as_str)
                .collect::<Vec<_>>()
                .join(";");
            inst.properties.insert("MsiPatchRemovalList".into(), ids);
        }
    }
    match execution::schedule(handle, true) {
        Ok(schedule) if schedule.product => Ok(()),
        Ok(_) | Err(1626) if !removals.is_empty() => Err(ERROR_PATCH_REMOVAL_UNSUPPORTED),
        Ok(_) | Err(1626) => Err(ERROR_PATCH_PACKAGE_UNSUPPORTED),
        Err(code) => Err(code),
    }
}

fn commit(
    before: transaction::Registration,
    changes: Vec<Change>,
    removing: bool,
) -> Result<(), u32> {
    let mut next = before.patches.clone();
    let items = Arc::make_mut(&mut next);
    for change in &changes {
        let key = (
            change.scope.context,
            change.scope.sid.clone(),
            change.code.clone(),
        );
        if let Some(overlay) = &change.next {
            items.insert(key, overlay.clone());
        } else {
            items.remove(&key);
        }
    }
    let mut caches = registry::caches(&before.patches);
    before.publish_with_patches(next, |journal| {
        policy(removing)?;
        for change in changes {
            change.publish(journal, &mut caches)?;
        }
        Ok(())
    })
}

fn apply<T>(
    paths: *const T,
    install: *const T,
    kind: i32,
    command: *const T,
    multiple: bool,
) -> Result<(), u32> {
    let raw = input::text(paths)?;
    let paths = arguments::list(&raw, !multiple)?;
    let target = input::optional(install)?;
    let (requested, network) = match (kind, target.as_deref()) {
        (0, None) => (None, None),
        (1, Some(file)) if !file.is_empty() && !multiple => (None, Some(file)),
        (SINGLE_INSTANCE, Some(id)) if is_valid_guid_braced(id) => (Some(id), None),
        _ => return Err(ERROR_INVALID_PARAMETER),
    };
    let mut properties = arguments::properties(input::optional(command)?, multiple)?;
    properties.insert("PATCH".into(), paths.join(";"));
    policy(false)?;
    let _operation = transaction::enter()?;
    let before = transaction::snapshot();
    let mut budget = MAX_BYTES;
    let packages = paths
        .iter()
        .map(|name| Package::load(name, &mut budget))
        .collect::<Result<Vec<_>, _>>()?;
    if let Some(network) = network {
        let bytes =
            filelist::package_bytes(network, &mut budget, ERROR_INSTALL_PACKAGE_OPEN_FAILED)?;
        let db = compound::database(&bytes, None).ok_or(ERROR_INSTALL_PACKAGE_INVALID)?;
        let inputs = packages
            .iter()
            .map(|p| p.bytes.as_ref())
            .collect::<Vec<_>>();
        if interchange::patch_plan(&db, &inputs)?.is_empty() {
            return Err(ERROR_PATCH_TARGET_NOT_FOUND);
        }
        // PID_WORDCOUNT bit 2 marks an expanded administrative image.
        // An ordinary client package cannot be converted into one by this
        // entry point. Servicing a true network image would require an
        // external write outside the per-product guest registration.
        return if matches!(db.summary.get(&15), Some(SummaryProp::Int(bits)) if *bits & 4 != 0) {
            Err(ERROR_PATCH_PACKAGE_UNSUPPORTED)
        } else {
            Err(ERROR_PATCH_TARGET_NOT_FOUND)
        };
    }
    let mut changes = Vec::new();
    let mut installed = false;
    let mut reapplied = false;
    for (product, context, _) in product::products(requested, None, ALL_CONTEXTS)? {
        let Some(instance) = Target::find(&product, context, &before)? else {
            continue;
        };
        installed = true;
        let candidates: Vec<_> = packages
            .iter()
            .filter(|p| p.products.contains(&product))
            .cloned()
            .collect();
        if candidates.is_empty() {
            continue;
        }
        reapplied |= instance.previous.as_ref().is_some_and(|old| {
            old.entries
                .iter()
                .any(|p| candidates.iter().any(|new| p.hash == new.hash))
        });
        if let Some(change) =
            instance.prepare(&candidates, &BTreeMap::new(), &properties, &mut budget)?
        {
            changes.push(change);
        }
    }
    if changes.is_empty() {
        // The SDK specifically defines a no-applicable-patch multiple call as
        // a successful no-op. The single-patch API reports a missing target.
        return if multiple || reapplied {
            Ok(())
        } else if requested.is_some() && !installed {
            Err(ERROR_UNKNOWN_PRODUCT)
        } else {
            Err(ERROR_PATCH_TARGET_NOT_FOUND)
        };
    }
    commit(before, changes, false)
}

fn remove<T>(list: *const T, product: *const T, kind: i32, command: *const T) -> Result<(), u32> {
    let product = input::text(product)?;
    let raw = input::text(list)?;
    let tokens = arguments::list(&raw, false)?;
    if kind != SINGLE_INSTANCE || !is_valid_guid_braced(&product) {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let mut properties = arguments::properties(input::optional(command)?, false)?;
    properties.insert("MSIPATCHREMOVE".into(), tokens.join(";"));
    policy(true)?;
    let _operation = transaction::enter()?;
    let before = transaction::snapshot();
    let mut target = None;
    for (_, context, _) in product::products(Some(&product), None, ALL_CONTEXTS)? {
        if let Some(found) = Target::find(&product, context, &before)? {
            target = Some(found);
            break;
        }
    }
    let target = target.ok_or(ERROR_UNKNOWN_PRODUCT)?;
    let mut ids = BTreeMap::new();
    let mut budget = MAX_BYTES;
    for token in tokens {
        let (id, hash) = if is_valid_guid_braced(token) {
            (token.to_ascii_uppercase(), None)
        } else {
            if !filelist::valid_cache_path(token) {
                return Err(ERROR_INVALID_PARAMETER);
            }
            let package = Package::load(token, &mut budget)?;
            (package.id, Some(package.hash))
        };
        if ids.insert(id, hash).is_some() {
            return Err(ERROR_INVALID_PARAMETER);
        }
    }
    let change = target
        .prepare(&[], &ids, &properties, &mut budget)?
        .ok_or(ERROR_UNKNOWN_PATCH)?;
    commit(before, vec![change], true)
}

pub unsafe extern "win64" fn MsiApplyPatchA(
    package: LPCSTR,
    install: LPCSTR,
    kind: i32,
    command: LPCSTR,
) -> u32 {
    apply(package, install, kind, command, false)
        .err()
        .unwrap_or(ERROR_SUCCESS)
}

pub unsafe extern "win64" fn MsiApplyPatchW(
    package: LPCWSTR,
    install: LPCWSTR,
    kind: i32,
    command: LPCWSTR,
) -> u32 {
    apply(package, install, kind, command, false)
        .err()
        .unwrap_or(ERROR_SUCCESS)
}

pub unsafe extern "win64" fn MsiApplyMultiplePatchesA(
    packages: LPCSTR,
    product: LPCSTR,
    properties: LPCSTR,
) -> u32 {
    let kind = if product.is_null() {
        0
    } else {
        SINGLE_INSTANCE
    };
    apply(packages, product, kind, properties, true)
        .err()
        .unwrap_or(ERROR_SUCCESS)
}

pub unsafe extern "win64" fn MsiApplyMultiplePatchesW(
    packages: LPCWSTR,
    product: LPCWSTR,
    properties: LPCWSTR,
) -> u32 {
    let kind = if product.is_null() {
        0
    } else {
        SINGLE_INSTANCE
    };
    apply(packages, product, kind, properties, true)
        .err()
        .unwrap_or(ERROR_SUCCESS)
}

pub unsafe extern "win64" fn MsiRemovePatchesA(
    list: LPCSTR,
    product: LPCSTR,
    kind: i32,
    properties: LPCSTR,
) -> u32 {
    remove(list, product, kind, properties)
        .err()
        .unwrap_or(ERROR_SUCCESS)
}

pub unsafe extern "win64" fn MsiRemovePatchesW(
    list: LPCWSTR,
    product: LPCWSTR,
    kind: i32,
    properties: LPCWSTR,
) -> u32 {
    remove(list, product, kind, properties)
        .err()
        .unwrap_or(ERROR_SUCCESS)
}

#[cfg(test)]
mod tests;
