// SPDX-License-Identifier: LGPL-2.1-or-later
//! Direct advertisement in the guest Installer registry. Product layout
//! follows Wine 12.0-rc2 dlls/msi/{action.c,registry.c}, copyright 2002-2005
//! Mike McCormack and 2004-2005 Aric Stewart for CodeWeavers.
//! See LICENSE-LGPL-2.1 and THIRD_PARTY_NOTICES.md.
//!
//! The SDK's MsiAdvertiseProductEx distinguishes two small *pointer values*
//! from script filenames. Modern Windows still supports the first two cases
//! even though generation of the Windows 2000/XP scripts is unavailable.

use super::*;

mod components;

const ERROR_INSTALL_TRANSFORM_FAILURE: u32 = 1624;
const ERROR_FUNCTION_NOT_CALLED: u32 = 1626;
const ERROR_PRODUCT_VERSION: u32 = 1638;
const ERROR_INSTALL_LANGUAGE_UNSUPPORTED: u32 = 1623;
const INSTANCE: u32 = 1;
const SCRIPTFLAGS: u32 = 0x001 | 0x004 | 0x008 | 0x020 | 0x040 | 0x080 | 0x100;

fn selected(properties: &HashMap<String, String>, expression: Option<&str>) -> Result<bool, u32> {
    match condition::evaluate_properties(properties, expression.unwrap_or_default()) {
        MSICONDITION_NONE | MSICONDITION_TRUE => Ok(true),
        MSICONDITION_FALSE => Ok(false),
        _ => Err(ERROR_INSTALL_PACKAGE_INVALID),
    }
}

/// AdvtExecuteSequence is a list of conditional actions. Only an active
/// action with work in its corresponding table can need the shell or COM.
/// Do not register descriptors for launch mechanisms the guest lacks.
fn validate_actions(db: &MsiDatabase, properties: &HashMap<String, String>) -> Result<bool, u32> {
    let fallback = db.find_table_key("AdvtExecuteSequence").is_none();
    let mut active = std::collections::HashSet::new();
    for row in feature::rows(db, "AdvtExecuteSequence") {
        if row.number("Sequence").unwrap_or(0) <= 0 || !selected(properties, row.text("Condition"))?
        {
            continue;
        }
        let action = row.required("Action")?;
        match action {
            "PublishProduct"
            | "PublishFeatures"
            | "CostInitialize"
            | "CostFinalize"
            | "InstallValidate"
            | "InstallInitialize"
            | "InstallFinalize"
            | "CreateShortcuts"
            | "MsiPublishAssemblies"
            | "PublishComponents"
            | "RegisterClassInfo"
            | "RegisterExtensionInfo"
            | "RegisterMIMEInfo"
            | "RegisterProgIdInfo" => (),
            _ => return Err(ERROR_INSTALL_PACKAGE_INVALID),
        }
        if !active.insert(action) {
            return Err(ERROR_INSTALL_PACKAGE_INVALID);
        }
    }
    let run = |name: &str| fallback || active.contains(name);
    if !run("PublishProduct")
        || !run("PublishFeatures") && feature::rows(db, "Feature").next().is_some()
    {
        return Err(ERROR_INSTALL_PACKAGE_INVALID);
    }
    for (action, table) in [
        ("CreateShortcuts", "Shortcut"),
        ("RegisterClassInfo", "Class"),
        ("RegisterExtensionInfo", "Extension"),
        ("RegisterMIMEInfo", "MIME"),
        ("RegisterProgIdInfo", "ProgId"),
        ("MsiPublishAssemblies", "MsiAssembly"),
    ] {
        if run(action) && feature::rows(db, table).next().is_some() {
            log::warn!("MSI advertisement cannot publish guest {action} resources");
            return Err(ERROR_FUNCTION_NOT_CALLED);
        }
    }
    if properties
        .get("ARPPRODUCTICON")
        .is_some_and(|s| !s.is_empty())
    {
        // The executable shell path would require a persistent icon cache.
        return Err(ERROR_FUNCTION_NOT_CALLED);
    }
    Ok(run("PublishComponents"))
}

fn media(db: &MsiDatabase) -> Result<BTreeMap<i32, String>, u32> {
    let mut media = BTreeMap::new();
    for row in feature::rows(db, "Media") {
        let id = row
            .number("DiskId")
            .filter(|&id| id > 0)
            .ok_or(ERROR_INSTALL_PACKAGE_INVALID)?;
        let label = row.text("VolumeLabel").unwrap_or_default();
        let prompt = row.text("DiskPrompt").unwrap_or_default();
        if label.contains(';') || media.insert(id, format!("{label};{prompt}")).is_some() {
            return Err(ERROR_INSTALL_PACKAGE_INVALID);
        }
    }
    Ok(media)
}

fn advertise<T>(
    package: *const T,
    script: *const T,
    transforms: *const T,
    language: u16,
    platform: u32,
    options: u32,
) -> Result<(), u32> {
    let filename = input::text(package)?.replace('/', "\\");
    let transforms = input::optional(transforms)?.unwrap_or_default();
    if filename.is_empty()
        || (options & !INSTANCE != 0)
        || (options == INSTANCE && transforms.is_empty())
        || (!script.is_null() && !matches!(platform, 0 | 1 | 2 | 4))
    {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let context = match script as usize {
        0 => 4,
        1 => 2,
        _ => {
            if input::text(script)?.is_empty() {
                return Err(ERROR_INVALID_PARAMETER);
            }
            return Err(ERROR_CALL_NOT_IMPLEMENTED);
        }
    };
    let _operation = transaction::enter()?;
    let start = transaction::snapshot();
    let scope = product::Scope::new(context, None)?;
    let mut budget = 512usize << 20;
    let bytes = filelist::package_bytes(&filename, &mut budget, ERROR_INSTALL_PACKAGE_OPEN_FAILED)?;
    let (dir, leaf) = filename
        .rsplit_once('\\')
        .ok_or(ERROR_INSTALL_PACKAGE_OPEN_FAILED)?;
    let mut db = compound::database(&bytes, None).ok_or(ERROR_INSTALL_PACKAGE_INVALID)?;
    let original = db
        .get_property("ProductCode")
        .and_then(|s| packed(&s))
        .ok_or(ERROR_INSTALL_PACKAGE_INVALID)?;
    let package = match db.summary.get(&9) {
        Some(SummaryProp::Str(s)) => packed(s),
        _ => None,
    }
    .ok_or(ERROR_INSTALL_PACKAGE_INVALID)?;
    let images = transforms::advertise(&mut db, &bytes, &transforms, dir, &mut budget)?;
    let property = |key| {
        db.get_property(key)
            .filter(|s| !s.is_empty())
            .ok_or(ERROR_INSTALL_PACKAGE_INVALID)
    };
    let product = packed(&property("ProductCode")?).ok_or(ERROR_INSTALL_PACKAGE_INVALID)?;
    if (product != original) != (options == INSTANCE) {
        return Err(ERROR_INSTALL_TRANSFORM_FAILURE);
    }
    let name = property("ProductName")?;
    let [major, minor, build] = interchange::validation::version(&property("ProductVersion")?)
        .ok_or(ERROR_INSTALL_PACKAGE_INVALID)?;
    let version = (major as u32) << 24 | (minor as u32) << 16 | build as u32;
    let lang = property("ProductLanguage")?
        .parse::<u16>()
        .map_err(|_| ERROR_INSTALL_PACKAGE_INVALID)?;
    if language != 0 && lang != 0 && language != lang {
        return Err(ERROR_INSTALL_LANGUAGE_UNSUPPORTED);
    }
    let upgrade = db
        .get_property("UpgradeCode")
        .map(|s| packed(&s).ok_or(ERROR_INSTALL_PACKAGE_INVALID))
        .transpose()?;
    let mut properties = initial_properties(&db);
    properties.insert("ACTION".into(), "ADVERTISE".into());
    properties.insert("ADVERTISE".into(), "ALL".into());
    properties.insert("SourceDir".into(), format!("{dir}\\"));
    if context == 4 {
        properties.insert("ALLUSERS".into(), "1".into());
    } else {
        properties.remove("ALLUSERS");
    }
    let publish_components = validate_actions(&db, &properties)?;
    let features = feature::advertised_features(&db, &properties)?;
    let qualifiers =
        if publish_components && feature::rows(&db, "PublishComponent").next().is_some() {
            components::collect(&db, &properties, &features)?
        } else {
            Vec::new()
        };
    let media = media(&db)?;

    let (root, path) = scope.mode.key(&scope.sid, "Products", &product);
    let (froot, fpath) = scope.mode.key(&scope.sid, "Features", &product);
    let source = format!(r"{path}\SourceList");
    let current = user_sid().unwrap_or_default();
    let cache = transforms::update(
        &start.transforms,
        (context, scope.sid.clone(), product.clone()),
        images,
    )?;
    start.publish_updates(start.patches.clone(), cache, |j| {
        if scope.installed_properties(&product).is_some() {
            return Err(ERROR_PRODUCT_VERSION);
        }
        // A re-advertisement must not replace another version, instance, or
        // different transform set, including a registration in another scope.
        for mode in [Context::Machine, Context::Managed, Context::User] {
            let (hive, key) = mode.key(&current, "Products", &product);
            if let Some(existing) = Key::open(hive, &key) {
                if !existing
                    .text("Transforms")?
                    .unwrap_or_default()
                    .eq_ignore_ascii_case(&transforms)
                {
                    return Err(ERROR_INSTALL_TRANSFORM_FAILURE);
                }
                if existing.text("PackageCode")?.as_deref() != Some(package.as_str())
                    || product::dword(&existing, "Version")? != Some(version)
                {
                    return Err(ERROR_PRODUCT_VERSION);
                }
            }
        }
        j.text(root, &path, "ProductName", &name)?;
        j.text(root, &path, "PackageCode", &package)?;
        j.dword(root, &path, "Language", lang as u32)?;
        j.dword(root, &path, "Version", version)?;
        j.dword(root, &path, "Assignment", (context == 4) as u32)?;
        j.dword(root, &path, "InstanceType", options)?;
        j.dword(root, &path, "AuthorizedLUAApp", 0)?;
        if !transforms.is_empty() {
            j.text(root, &path, "Transforms", &transforms)?;
        }
        j.text(root, &source, "PackageName", leaf)?;
        j.text(root, &source, "LastUsedSource", &format!("n;1;{dir}\\"))?;
        j.text(root, &format!(r"{source}\Net"), "1", &format!("{dir}\\"))?;
        for (id, value) in media {
            j.text(root, &format!(r"{source}\Media"), &id.to_string(), &value)?;
        }
        for (feature, parent) in features {
            j.text(froot, &fpath, &feature, &parent)?;
        }
        for qualifier in qualifiers {
            qualifier.publish(&scope, j)?;
        }
        if let Some(upgrade) = upgrade {
            let (hive, key) = scope.mode.key(&scope.sid, "UpgradeCodes", &upgrade);
            j.text(hive, &key, &product, "")?;
        }
        Ok(())
    })
}

// No impersonation or elevation on behalf of the caller. The SDK requires
// a LocalSystem process, even when a caller supplies an alternate HKEY.
fn script_policy<T>(filename: *const T, flags: u32) -> u32 {
    if flags & !SCRIPTFLAGS != 0 || !input::text(filename).is_ok_and(|s| !s.is_empty()) {
        return ERROR_INVALID_PARAMETER;
    }
    if user_sid().as_deref() != Some(LOCAL_SYSTEM) {
        return ERROR_ACCESS_DENIED;
    }
    ERROR_CALL_NOT_IMPLEMENTED
}

pub unsafe extern "win64" fn MsiAdvertiseScriptA(
    script: LPCSTR,
    flags: u32,
    _registry: *mut HANDLE,
    _remove: BOOL,
) -> u32 {
    script_policy(script, flags)
}

pub unsafe extern "win64" fn MsiAdvertiseScriptW(
    script: LPCWSTR,
    flags: u32,
    _registry: *mut HANDLE,
    _remove: BOOL,
) -> u32 {
    script_policy(script, flags)
}

pub unsafe extern "win64" fn MsiProcessAdvertiseScriptA(
    script: LPCSTR,
    icons: LPCSTR,
    _registry: HANDLE,
    _shortcuts: BOOL,
    _remove: BOOL,
) -> u32 {
    if input::optional(icons).is_err() {
        return ERROR_INVALID_PARAMETER;
    }
    script_policy(script, 0)
}

pub unsafe extern "win64" fn MsiProcessAdvertiseScriptW(
    script: LPCWSTR,
    icons: LPCWSTR,
    _registry: HANDLE,
    _shortcuts: BOOL,
    _remove: BOOL,
) -> u32 {
    if input::optional(icons).is_err() {
        return ERROR_INVALID_PARAMETER;
    }
    script_policy(script, 0)
}

pub unsafe extern "win64" fn MsiAdvertiseProductA(
    package: LPCSTR,
    script: LPCSTR,
    transforms: LPCSTR,
    language: u16,
) -> u32 {
    advertise(package, script, transforms, language, 0, 0)
        .err()
        .unwrap_or(ERROR_SUCCESS)
}

pub unsafe extern "win64" fn MsiAdvertiseProductW(
    package: LPCWSTR,
    script: LPCWSTR,
    transforms: LPCWSTR,
    language: u16,
) -> u32 {
    advertise(package, script, transforms, language, 0, 0)
        .err()
        .unwrap_or(ERROR_SUCCESS)
}

pub unsafe extern "win64" fn MsiAdvertiseProductExA(
    package: LPCSTR,
    script: LPCSTR,
    transforms: LPCSTR,
    language: u16,
    platform: u32,
    options: u32,
) -> u32 {
    advertise(package, script, transforms, language, platform, options)
        .err()
        .unwrap_or(ERROR_SUCCESS)
}

pub unsafe extern "win64" fn MsiAdvertiseProductExW(
    package: LPCWSTR,
    script: LPCWSTR,
    transforms: LPCWSTR,
    language: u16,
    platform: u32,
    options: u32,
) -> u32 {
    advertise(package, script, transforms, language, platform, options)
        .err()
        .unwrap_or(ERROR_SUCCESS)
}

#[cfg(test)]
mod tests;
