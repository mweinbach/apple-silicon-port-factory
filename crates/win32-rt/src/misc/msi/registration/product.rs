//! Product registration, shared with the read-only patch queries.
//! Adapted from Wine 12.0-rc2 dlls/msi/{msi.c,registry.c,action.c} and
//! include/msi.h, copyright 2002-2005 Mike McCormack and 2004-2005 Aric
//! Stewart for CodeWeavers. LGPL-2.1-or-later.

use super::*;

pub(super) struct Scope {
    pub(super) mode: Context,
    pub(super) context: u32,
    pub(super) sid: String,
}

impl Scope {
    pub(super) fn new(context: u32, requested: Option<&str>) -> Result<Self, u32> {
        let (mode, sid) = Context::resolve(context, requested)?;
        Ok(Self { mode, context, sid })
    }

    pub(super) fn product(&self, code: &str) -> Option<Key> {
        let (root, path) = self.mode.key(&self.sid, "Products", code);
        Key::open(root, &path)
    }

    pub(super) fn installed_properties(&self, code: &str) -> Option<Key> {
        state::user_product(&self.sid, code, "InstallProperties")
    }

    pub(super) fn cache_name(&self) -> &'static str {
        if matches!(self.mode, Context::Managed) {
            "ManagedLocalPackage"
        } else {
            "LocalPackage"
        }
    }

    pub(super) fn locate(code: &str) -> Result<Self, u32> {
        let current = user_sid().unwrap_or_default();
        let mode = state::product_context(&current, code).ok_or(ERROR_UNKNOWN_PRODUCT)?;
        let (context, sid) = match mode {
            Context::Managed => (1, current),
            Context::User => (2, current),
            Context::Machine => (4, LOCAL_SYSTEM.to_owned()),
        };
        Ok(Self { mode, context, sid })
    }
}

pub(super) fn dword(key: &Key, name: &str) -> Result<Option<u32>, u32> {
    let mut value = 0u32;
    let mut size = 4;
    let rc = unsafe {
        RegGetValueW(
            key.0,
            std::ptr::null(),
            to_wide_z(name).as_ptr(),
            0x10,
            null_mut(),
            (&mut value as *mut u32).cast(),
            &mut size,
        )
    };
    match rc {
        ERROR_SUCCESS if size == 4 => Ok(Some(value)),
        ERROR_FILE_NOT_FOUND => Ok(None),
        _ => Err(ERROR_BAD_CONFIGURATION),
    }
}

// Iterate actual product registrations, keeping the MSI context and user
// with each packed product code. The guest runtime models one user.
pub(super) fn visit_products<R>(
    requested: Option<&str>,
    user: Option<&str>,
    contexts: u32,
    mut visit: impl FnMut(&Scope, &str) -> Result<Option<R>, u32>,
) -> Result<Option<R>, u32> {
    let user = enumeration_user(user, contexts)?;
    for context in [1, 2, 4] {
        if contexts & context == 0 {
            continue;
        }
        let scope = Scope::new(context, if context == 4 { None } else { user })?;
        if let Some(product) = requested {
            if scope.product(product).is_some() {
                if let Some(found) = visit(&scope, product)? {
                    return Ok(Some(found));
                }
            }
            continue;
        }
        let Some(products) = scope.product("") else {
            continue;
        };
        for code in products.packed_subkeys() {
            let code = code?;
            if let Some(found) = visit(&scope, &code)? {
                return Ok(Some(found));
            }
        }
    }
    Ok(None)
}

/// One result per registered instance. Machine installations have no output SID.
pub(in crate::misc::msi) fn products(
    filter: Option<&str>,
    sid: Option<&str>,
    contexts: u32,
) -> Result<Vec<(String, u32, String)>, u32> {
    let code = filter
        .map(|s| packed(s).ok_or(ERROR_INVALID_PARAMETER))
        .transpose()?;
    let mut matches = Vec::new();
    visit_products::<()>(code.as_deref(), sid, contexts, |scope, code| {
        let product = unpacked(code).ok_or(ERROR_BAD_CONFIGURATION)?;
        let user = if scope.context == 4 {
            String::new()
        } else {
            scope.sid.clone()
        };
        matches.push((product, scope.context, user));
        Ok(None)
    })?;
    // MsiEnumProductsEx searches machine, unmanaged, then managed.
    // Within each group preserve registry enumeration order.
    matches.sort_by_key(|(_, context, _)| std::cmp::Reverse(*context));
    Ok(matches)
}

/// An installed product has an Installer\UpgradeCodes association. A
/// published advertisement may instead have only the per-user or Classes
/// association. Their value *names* are packed product codes, and the
/// Installer can publish the same product in more than one branch.
pub(in crate::misc::msi) fn related_products(upgrade: &str) -> Result<Vec<String>, u32> {
    let code = packed(upgrade).ok_or(ERROR_INVALID_PARAMETER)?;
    let mut seen = std::collections::HashSet::new();
    let mut result = Vec::new();
    for (root, path) in [
        (HKLM, format!(r"{INSTALLER}\UpgradeCodes\{code}")),
        Context::Machine.key("", "UpgradeCodes", &code),
        Context::User.key("", "UpgradeCodes", &code),
    ] {
        let Some(key) = Key::open(root, &path) else {
            continue;
        };
        for index in 0..=u32::MAX {
            let name = match key.name(index) {
                Ok(name) if !name.is_empty() => name,
                Ok(_) => continue,
                Err(ERROR_NO_MORE_ITEMS) => break,
                Err(ERROR_MORE_DATA) => return Err(ERROR_BAD_CONFIGURATION),
                Err(error) => return Err(error),
            };
            let product = unpacked(&name).ok_or(ERROR_BAD_CONFIGURATION)?;
            if seen.insert(product.clone()) {
                result.push(product);
            }
        }
    }
    Ok(result)
}

// Installer stores version and language numbers as DWORDs. The property
// APIs return their unsigned decimal representations to callers.
fn value(key: &Key, name: &str) -> Result<String, u32> {
    match key.text(name) {
        Ok(None) => Ok(String::new()),
        Ok(Some(text)) if name == "PackageCode" => unpacked(&text).ok_or(ERROR_BAD_CONFIGURATION),
        Ok(Some(text)) => Ok(text),
        Err(ERROR_BAD_CONFIGURATION) => dword(key, name)?
            .map(|n| n.to_string())
            .ok_or(ERROR_BAD_CONFIGURATION),
        Err(error) => Err(error),
    }
}

/// A context selects GetProductInfoEx. Legacy GetProductInfo instead locates
/// a registered instance and reads its InstallProperties if present.
pub(in crate::misc::msi) fn property(
    product: &str,
    sid: Option<&str>,
    context: Option<u32>,
    name: &str,
) -> Result<String, u32> {
    let code = packed(product).ok_or(ERROR_INVALID_PARAMETER)?;
    if context.is_some() && name.is_empty() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let scope = match context {
        Some(ctx) => Scope::new(ctx, sid)?,
        None => Scope::locate(&code)?,
    };
    let registered = scope.product(&code);
    let props = scope.installed_properties(&code);
    if registered.is_none() && props.is_none() {
        return Err(ERROR_UNKNOWN_PRODUCT);
    }

    let installed_name = match name {
        "InstalledProductName" => Some("DisplayName"),
        "VersionString" => Some("DisplayVersion"),
        "InstalledLanguage" => Some("Language"),
        "LocalPackage" => Some(scope.cache_name()),
        "HelpLink" | "HelpTelephone" | "InstallDate" | "InstallLocation" | "InstallSource"
        | "Publisher" | "URLInfoAbout" | "URLUpdateInfo" | "VersionMinor" | "VersionMajor"
        | "ProductID" | "RegCompany" | "RegOwner" => Some(name),
        "InstanceType" if context.is_some() => Some(name),
        _ => None,
    };
    if context.is_some() && (name == "State" || installed_name.is_some()) {
        // Per-user managed and unmanaged registrations share a UserData
        // branch. Only the matching cache value marks the requested context
        // as installed. An advertisement alone is still enumerable.
        let cache = props
            .as_ref()
            .map(|key| key.text(scope.cache_name()))
            .transpose()?
            .flatten();
        if name == "State" && cache.is_some() {
            return Ok(INSTALLSTATE_DEFAULT.to_string());
        }
        if cache.is_none() {
            if registered.is_none() {
                return Err(ERROR_UNKNOWN_PRODUCT);
            }
            if name == "State" {
                return Ok(INSTALLSTATE_ADVERTISED.to_string());
            }
            return Err(ERROR_UNKNOWN_PROPERTY);
        }
        if name == "LocalPackage" {
            return cache.ok_or(ERROR_UNKNOWN_PROPERTY);
        }
    }
    if let Some(key_name) = installed_name {
        return value(&props.ok_or(ERROR_UNKNOWN_PROPERTY)?, key_name);
    }
    let key = registered.ok_or(ERROR_UNKNOWN_PRODUCT)?;
    match name {
        "AssignmentType" => value(&key, "Assignment"),
        "PackageName" => {
            let source = Key::open(key.0, "SourceList").ok_or(ERROR_UNKNOWN_PRODUCT)?;
            value(&source, name)
        }
        "InstanceType" | "Transforms" | "Language" | "ProductName" | "PackageCode" | "Version"
        | "ProductIcon" | "AuthorizedLUAApp" => value(&key, name),
        _ => Err(ERROR_UNKNOWN_PROPERTY),
    }
}

/// Resolve the cache path for MsiOpenProduct. Its caller must still validate
/// and open the package through the guest filesystem.
pub(in crate::misc::msi) fn open_product(product: &str) -> Result<HashMap<String, String>, u32> {
    let code = packed(product).ok_or(ERROR_INVALID_PARAMETER)?;
    let scope = Scope::locate(&code)?;
    let props = scope
        .installed_properties(&code)
        .ok_or(ERROR_UNKNOWN_PRODUCT)?;
    let name = scope.cache_name();
    let cached = props
        .text(name)?
        .filter(|path| !path.is_empty())
        .ok_or(ERROR_UNKNOWN_PRODUCT)?;
    Ok(HashMap::from([
        ("ProductCode".to_owned(), product.to_ascii_uppercase()),
        (name.to_owned(), cached),
    ]))
}

#[cfg(test)]
mod tests {
    use super::super::tests::Fixture;
    use super::*;

    const PRODUCT: &str = "{2A94DD5F-BBD5-46B6-8812-58CC8A01295F}";
    const PACKAGE: &str = "{47A88F91-73EA-4B6D-9D81-B567C38DEA74}";

    #[test]
    fn product_instances_keep_context_and_user_and_reject_invalid_filters() {
        let code = packed(PRODUCT).unwrap();
        let sid = user_sid().unwrap();
        let _instances = [Context::Managed, Context::Machine, Context::User].map(|mode| {
            let (hive, key) = mode.key(&sid, "Products", &code);
            unsafe { Fixture::new(hive, key) }
        });
        let expected = vec![
            (PRODUCT.to_owned(), 4, String::new()),
            (PRODUCT.to_owned(), 2, sid.clone()),
            (PRODUCT.to_owned(), 1, sid.clone()),
        ];
        assert_eq!(
            products(Some(&PRODUCT.to_ascii_lowercase()), None, 7),
            Ok(expected.clone())
        );
        assert_eq!(
            products(Some(PRODUCT), Some("S-1-1-0"), 7),
            Ok(expected.clone())
        );
        assert_eq!(
            products(Some(PRODUCT), Some(&sid), 3).unwrap(),
            &expected[1..]
        );
        assert_eq!(products(Some(PACKAGE), None, 7), Ok(vec![]));
        // Exercise enumeration without a product filter. Malformed keys
        // cannot turn into GUIDs and cannot hide valid siblings.
        let bad = "ZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZ";
        let (hive, key) = Context::User.key("", "Products", bad);
        let _malformed = unsafe { Fixture::new(hive, key) };
        let actual: Vec<_> = products(None, None, 7)
            .unwrap()
            .into_iter()
            .filter(|(guid, _, _)| guid == PRODUCT)
            .collect();
        assert_eq!(actual, expected);
        for (filter, user, contexts, error) in [
            (Some(""), None, 4, ERROR_INVALID_PARAMETER),
            (None, None, 0, ERROR_INVALID_PARAMETER),
            (None, None, 8, ERROR_INVALID_PARAMETER),
            (None, Some(LOCAL_SYSTEM), 7, ERROR_INVALID_PARAMETER),
            (None, Some(sid.as_str()), 4, ERROR_INVALID_PARAMETER),
            (None, Some("S-1-5-21-99999"), 1, ERROR_ACCESS_DENIED),
        ] {
            assert_eq!(products(filter, user, contexts), Err(error));
        }
    }

    #[test]
    fn upgrade_associations_are_distinct_across_installed_and_advertised_products() {
        const UPGRADE: &str = "{C49D5C29-65FA-45BB-ABA9-68D597EDC539}";
        let code = packed(UPGRADE).unwrap();
        let product = packed(PRODUCT).unwrap();
        let other = packed(PACKAGE).unwrap();
        assert_eq!(related_products(""), Err(ERROR_INVALID_PARAMETER));
        assert_eq!(related_products(UPGRADE), Ok(Vec::new()));
        unsafe {
            let installed = Fixture::new(HKLM, format!(r"{INSTALLER}\UpgradeCodes\{code}"));
            let machine = Fixture::new(HKLM, Context::Machine.key("", "UpgradeCodes", &code).1);
            let user = Fixture::new(HKCU, Context::User.key("", "UpgradeCodes", &code).1);
            installed.set(&product, 1, "");
            machine.set(&product.to_ascii_lowercase(), 1, "");
            user.set(&other, 1, "");
            let found = related_products(&UPGRADE.to_ascii_lowercase()).unwrap();
            assert_eq!(found, [PRODUCT, PACKAGE]);
            user.set("invalid-product", 1, "");
            assert_eq!(related_products(UPGRADE), Err(ERROR_BAD_CONFIGURATION));
        }
    }

    #[test]
    fn public_product_queries_report_context_and_size_through_unaligned_outputs() {
        let code = packed(PRODUCT).unwrap();
        let upgrade = packed(PACKAGE).unwrap();
        let sid = user_sid().unwrap();
        let product = to_wide_z(PRODUCT);
        let ansi = format!("{PRODUCT}\0");
        let mut bytes = [0xcdu8; 224];
        unsafe {
            let registered = Fixture::new(HKCU, Context::User.key("", "Products", &code).1);
            registered.set("ProductName", 1, "Démo");
            let association = Fixture::new(HKCU, Context::User.key("", "UpgradeCodes", &upgrade).1);
            association.set(&code, 1, "");
            let out = bytes.as_mut_ptr().add(1).cast::<u16>();
            let user = bytes.as_mut_ptr().add(81).cast::<u16>();
            let context = bytes.as_mut_ptr().add(211).cast::<u32>();
            let n = bytes.as_mut_ptr().add(217).cast::<u32>();
            n.write_unaligned(64);
            assert_eq!(
                MsiEnumProductsExW(
                    product.as_ptr(),
                    std::ptr::null(),
                    2,
                    0,
                    out,
                    context,
                    user,
                    n
                ),
                ERROR_SUCCESS
            );
            assert_eq!(context.read_unaligned(), 2);
            assert_eq!(read_wide_z(out, 39), PRODUCT);
            assert_eq!(read_wide_z(user, 64), sid);
            assert_eq!(n.read_unaligned() as usize, sid.len());
            assert_eq!(
                MsiEnumProductsExA(
                    ansi.as_ptr(),
                    std::ptr::null(),
                    2,
                    0,
                    out.cast(),
                    context,
                    user.cast(),
                    null_mut()
                ),
                ERROR_INVALID_PARAMETER
            );
            let attr = to_wide_z("ProductName");
            assert_eq!(
                MsiGetProductInfoExW(product.as_ptr(), user, 2, attr.as_ptr(), null_mut(), n),
                ERROR_SUCCESS
            );
            assert_eq!(n.read_unaligned(), 4);
            n.write_unaligned(5);
            assert_eq!(
                MsiGetProductInfoExW(product.as_ptr(), user, 2, attr.as_ptr(), out, n),
                ERROR_SUCCESS
            );
            assert_eq!(read_wide_z(out, 5), "Démo");
            n.write_unaligned(32);
            assert_eq!(
                MsiGetProductInfoA(ansi.as_ptr(), b"ProductName\0".as_ptr(), out.cast(), n),
                ERROR_SUCCESS
            );
            assert_eq!(read_ansi_z(out.cast(), 32), "Démo");
            assert_eq!(n.read_unaligned() as usize, "Démo".len());
            let upgrade = format!("{PACKAGE}\0");
            assert_eq!(
                MsiEnumRelatedProductsA(upgrade.as_ptr(), 0, 0, out.cast()),
                ERROR_SUCCESS
            );
            assert_eq!(read_ansi_z(out.cast(), 39), PRODUCT);
            assert_eq!(
                MsiEnumRelatedProductsA(upgrade.as_ptr(), 0, 1, out.cast()),
                ERROR_NO_MORE_ITEMS
            );
            assert_eq!(
                (bytes[0], bytes[79], bytes[209], bytes[215], bytes[221]),
                (0xcd, 0xcd, 0xcd, 0xcd, 0xcd)
            );
        }
    }

    #[test]
    fn advertised_properties_use_the_product_and_source_list_not_install_properties() {
        let code = packed(PRODUCT).unwrap();
        let (hive, key) = Context::Machine.key("", "Products", &code);
        let get = |name| property(PRODUCT, None, Some(4), name);
        assert_eq!(get("State"), Err(ERROR_UNKNOWN_PRODUCT));
        assert_eq!(get(""), Err(ERROR_INVALID_PARAMETER));
        assert_eq!(
            property(PRODUCT, Some(LOCAL_SYSTEM), Some(4), "State"),
            Err(ERROR_INVALID_PARAMETER)
        );
        assert_eq!(
            property(PRODUCT, None, Some(7), "State"),
            Err(ERROR_INVALID_PARAMETER)
        );
        unsafe {
            let registered = Fixture::new(hive, key.clone());
            registered.set("ProductName", 1, "Demo");
            registered.dword("Assignment", 1);
            registered.dword("Version", 0xff00_0001);
            registered.set("PackageCode", 1, "invalid");
            registered.set("PackageName", 1, "invalid location");
            assert_eq!(get("State"), Ok("1".to_owned()));
            assert_eq!(get("ProductName"), Ok("Demo".to_owned()));
            assert_eq!(get("AssignmentType"), Ok("1".to_owned()));
            assert_eq!(get("Version"), Ok(0xff00_0001u32.to_string()));
            assert_eq!(get("ProductIcon"), Ok(String::new()));
            assert_eq!(get("PackageCode"), Err(ERROR_BAD_CONFIGURATION));
            assert_eq!(get("PackageName"), Err(ERROR_UNKNOWN_PRODUCT));
            assert_eq!(get("InstalledProductName"), Err(ERROR_UNKNOWN_PROPERTY));
            assert_eq!(get("productname"), Err(ERROR_UNKNOWN_PROPERTY));
            assert_eq!(open_product(PRODUCT), Err(ERROR_UNKNOWN_PRODUCT));
            registered.set("PackageCode", 1, &packed(PACKAGE).unwrap());
            let source = Fixture::new(hive, format!(r"{key}\SourceList"));
            source.set("PackageName", 1, "published.msi");
            for ctx in [None, Some(4)] {
                assert_eq!(
                    property(PRODUCT, None, ctx, "PackageCode"),
                    Ok(PACKAGE.to_owned())
                );
                assert_eq!(
                    property(PRODUCT, None, ctx, "PackageName"),
                    Ok("published.msi".to_owned())
                );
            }
        }
    }

    #[test]
    fn installed_values_and_cached_package_follow_the_requested_user_context() {
        let code = packed(PRODUCT).unwrap();
        let sid = user_sid().unwrap();
        let get = |context, name| property(PRODUCT, Some(&sid), Some(context), name);
        let props_path = format!(r"{INSTALLER}\UserData\{sid}\Products\{code}\InstallProperties");
        let unmanaged = r"C:\Cache\Unmanaged.msi";
        let managed = r"C:\Cache\Managed.msi";
        unsafe {
            let props = Fixture::with_value(props_path, "LocalPackage", unmanaged);
            props.set("DisplayName", 1, "Installed Demo");
            props.set("DisplayVersion", 1, "1.2.3");
            props.dword("Language", 1041);
            assert_eq!(get(2, "State"), Ok("5".to_owned()));
            assert_eq!(get(1, "State"), Err(ERROR_UNKNOWN_PRODUCT));
            assert_eq!(
                get(2, "InstalledProductName"),
                Ok("Installed Demo".to_owned())
            );
            assert_eq!(get(2, "VersionString"), Ok("1.2.3".to_owned()));
            assert_eq!(get(2, "InstalledLanguage"), Ok("1041".to_owned()));
            assert_eq!(get(2, "ProductName"), Err(ERROR_UNKNOWN_PRODUCT));
            assert_eq!(
                property(PRODUCT, None, None, "VersionString"),
                Err(ERROR_UNKNOWN_PRODUCT)
            );
            assert_eq!(open_product(PRODUCT), Err(ERROR_UNKNOWN_PRODUCT));
            let _user = Fixture::new(HKCU, Context::User.key("", "Products", &code).1);
            assert_eq!(open_product(PRODUCT).unwrap()["LocalPackage"], unmanaged);
            let _managed = Fixture::new(HKLM, Context::Managed.key(&sid, "Products", &code).1);
            assert_eq!(get(1, "State"), Ok("1".to_owned()));
            assert_eq!(get(1, "LocalPackage"), Err(ERROR_UNKNOWN_PROPERTY));
            assert_eq!(open_product(PRODUCT), Err(ERROR_UNKNOWN_PRODUCT));
            props.set("ManagedLocalPackage", 1, managed);
            assert_eq!(get(1, "State"), Ok("5".to_owned()));
            assert_eq!(get(1, "LocalPackage"), Ok(managed.to_owned()));
            assert_eq!(get(2, "LocalPackage"), Ok(unmanaged.to_owned()));
            assert_eq!(
                property(PRODUCT, None, None, "VersionString"),
                Ok("1.2.3".to_owned())
            );
            assert_eq!(
                open_product(&PRODUCT.to_ascii_lowercase()),
                Ok(HashMap::from([
                    ("ProductCode".to_owned(), PRODUCT.to_owned()),
                    ("ManagedLocalPackage".to_owned(), managed.to_owned()),
                ]))
            );
        }
    }
}
