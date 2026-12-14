//! Read-only product, feature and component queries from the guest's MSI
//! registration. Adapted from Wine 12.0-rc2 dlls/msi/msi.c and registry.c.
//! Copyright 2002-2005 Mike McCormack and 2005 Aric Stewart for CodeWeavers.
//! LGPL-2.1-or-later.
use super::*;
use crate::strings::{from_ansi_opt, from_wide_opt};

pub(super) fn user_product(user: &str, code: &str, branch: &str) -> Option<Key> {
    Key::open(
        HKLM,
        &format!(r"{INSTALLER}\UserData\{user}\Products\{code}\{branch}"),
    )
}
fn component_key(user: &str, code: &str) -> Option<Key> {
    Key::open(
        HKLM,
        &format!(r"{INSTALLER}\UserData\{user}\Components\{code}"),
    )
}
fn registered(mode: Context, user: &str, kind: &str, product: &str) -> Option<Key> {
    let (root, path) = mode.key(user, kind, product);
    Key::open(root, &path)
}

pub(super) fn product_context(current: &str, code: &str) -> Option<Context> {
    [Context::Managed, Context::User, Context::Machine]
        .into_iter()
        .find(|&mode| {
            (!current.is_empty() || matches!(mode, Context::Machine))
                && registered(mode, current, "Products", code).is_some()
        })
}

pub(in crate::misc::msi) fn product_state(product: &str) -> INSTALLSTATE {
    let Some(code) = packed(product) else {
        return INSTALLSTATE_INVALIDARG;
    };
    let current = user_sid().unwrap_or_default();
    let mode = product_context(&current, &code);
    let sid = if matches!(mode, Some(Context::Machine)) {
        LOCAL_SYSTEM
    } else {
        current.as_str()
    };
    let props = user_product(sid, &code, "InstallProperties");
    if mode.is_none() {
        return if props.is_some() {
            INSTALLSTATE_ABSENT
        } else {
            INSTALLSTATE_UNKNOWN
        };
    }
    let Some(key) = props else {
        return INSTALLSTATE_ADVERTISED;
    };
    match windows_installer_value(&key) {
        Some(0) => INSTALLSTATE_UNKNOWN,
        Some(_) => INSTALLSTATE_DEFAULT,
        None => INSTALLSTATE_ADVERTISED,
    }
}

fn windows_installer_value(key: &Key) -> Option<u32> {
    product::dword(key, "WindowsInstaller").ok().flatten()
}

pub(super) fn is_source(path: &str) -> bool {
    let b = path.as_bytes();
    b.len() > 2 && b[0].is_ascii_digit() && b[1].is_ascii_digit() && b[2] != b':'
}

/// A run-from-source registration is relative to this product's source,
/// never to the installation cache or the host process's working directory.
pub(super) fn install_source(sid: &str, code: &str) -> Result<Option<String>, u32> {
    let Some(key) = user_product(sid, code, "InstallProperties") else {
        return Ok(None);
    };
    let Some(dir) = key.text("InstallSource")?.filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    let mut root = dir.replace('/', "\\");
    if !root.ends_with('\\') {
        root.push('\\');
    }
    if root.contains('%') || !filelist::valid_cache_path(&format!("{root}media")) {
        return Err(ERROR_BAD_CONFIGURATION);
    }
    Ok(Some(root))
}

pub(in crate::misc::msi) fn feature_state(
    product: &str,
    sid: Option<&str>,
    ctx: u32,
    feature: &str,
) -> Result<INSTALLSTATE, u32> {
    let code = packed(product).ok_or(ERROR_INVALID_PARAMETER)?;
    let (mode, user) = Context::resolve(ctx, sid)?;
    let _pin = install137::ContextPin::acquire(false)?;
    crate::misc::msi::cache238::cached_feature_state(ctx, &user, &code, feature, || {
        read_feature_state(mode, &user, &code, feature)
    })
}

fn read_feature_state(
    mode: Context, user: &str, code: &str, feature: &str,
) -> Result<INSTALLSTATE, u32> {
    let key = registered(mode, user, "Features", code).ok_or(ERROR_UNKNOWN_PRODUCT)?;
    let parent = key.text(feature)?.ok_or(ERROR_UNKNOWN_FEATURE)?;
    if parent.starts_with('\u{6}') {
        return Ok(INSTALLSTATE_ABSENT);
    }
    let Some(data) = user_product(user, code, "Features") else {
        return Ok(INSTALLSTATE_ADVERTISED);
    };
    let Some(components) = data.text(feature)? else {
        return Ok(INSTALLSTATE_ADVERTISED);
    };
    let mut source = false;
    let units: Vec<_> = components.encode_utf16().take_while(|&u| u != 2).collect();
    for (i, chunk) in units.chunks(20).enumerate() {
        let Some(guid) = descriptor::decode_guid(chunk) else {
            if i == 0 {
                return Err(ERROR_BAD_CONFIGURATION);
            }
            break;
        };
        let component = packed(&guid).ok_or(ERROR_BAD_CONFIGURATION)?;
        let Some(key) = component_key(user, &component) else {
            return Ok(INSTALLSTATE_ADVERTISED);
        };
        let Some(path) = key.text(code)? else {
            return Ok(INSTALLSTATE_ADVERTISED);
        };
        source |= is_source(&path);
    }
    Ok(if source {
        INSTALLSTATE_SOURCE
    } else {
        INSTALLSTATE_LOCAL
    })
}

/// Return the Installer registration without touching the filesystem.
/// AppSearch and costing validate mount scope before checking a key path.
pub(in crate::misc::msi) fn component_registration(
    product: &str,
    component: &str,
    sid: Option<&str>,
    context: u32,
) -> Result<(bool, String), INSTALLSTATE> {
    let (installed, value, _) = registration_path(product, component, sid, context)?;
    Ok((installed, value))
}

fn registration_path(
    product: &str,
    component: &str,
    sid: Option<&str>,
    context: u32,
) -> Result<(bool, String, String), INSTALLSTATE> {
    let code = packed(product).ok_or(INSTALLSTATE_INVALIDARG)?;
    let comp = packed(component).ok_or(INSTALLSTATE_INVALIDARG)?;
    let sid = enumeration_user(sid, context).map_err(|_| INSTALLSTATE_INVALIDARG)?;
    let user = if context & 3 != 0 { user_sid() } else { None };
    if sid.is_some_and(|sid| !user.as_ref().is_some_and(|u| u.eq_ignore_ascii_case(sid))) {
        return Err(INSTALLSTATE_UNKNOWN);
    }
    // When both keys exist MSI resolves a machine component first.
    for candidate in [(context & 4 != 0).then_some(LOCAL_SYSTEM), user.as_deref()]
        .into_iter()
        .flatten()
    {
        let Some(key) = component_key(candidate, &comp) else {
            continue;
        };
        let Some(path) = key.text(&code).map_err(|_| INSTALLSTATE_BADCONFIG)? else {
            continue;
        };
        // Both user contexts share the same component value. An explicit
        // context must not resolve a product owned solely by the other one.
        if candidate != LOCAL_SYSTEM
            && context & 3 != 3
            && component::client_contexts(candidate, &code).map_err(|_| INSTALLSTATE_BADCONFIG)?
                & context
                == 0
        {
            continue;
        }
        let has_product = if candidate == LOCAL_SYSTEM {
            registered(Context::Machine, candidate, "Products", &code).is_some()
        } else {
            registered(Context::Managed, candidate, "Products", &code).is_some()
                || registered(Context::User, candidate, "Products", &code).is_some()
        };
        let installed = has_product
            || user_product(candidate, &code, "InstallProperties")
                .as_ref()
                .and_then(windows_installer_value)
                .is_some();
        return Ok((installed, path, candidate.to_owned()));
    }
    Err(INSTALLSTATE_UNKNOWN)
}

pub(in crate::misc::msi) fn component_path(
    product: &str,
    component: &str,
    sid: Option<&str>,
    context: u32,
) -> Result<(INSTALLSTATE, String), INSTALLSTATE> {
    let (installed, path, owner) = registration_path(product, component, sid, context)?;
    if installed && is_source(&path) {
        let code = packed(product).ok_or(INSTALLSTATE_INVALIDARG)?;
        let root = install_source(&owner, &code)
            .map_err(|_| INSTALLSTATE_BADCONFIG)?
            .ok_or(INSTALLSTATE_SOURCEABSENT)?;
        // Wine stores DD\relative. Older registrations can omit the slash.
        let suffix = path[2..].strip_prefix('\\').unwrap_or(&path[2..]);
        let full = format!("{root}{suffix}");
        if full.contains('%') || !filelist::valid_cache_path(&full) {
            return Err(INSTALLSTATE_BADCONFIG);
        }
        let state = if feature::installed_file_exists(&full) {
            INSTALLSTATE_SOURCE
        } else {
            INSTALLSTATE_SOURCEABSENT
        };
        return Ok((state, full));
    }
    let present = installed && feature::installed_path_exists(&path);
    let state = if present {
        INSTALLSTATE_LOCAL
    } else {
        INSTALLSTATE_ABSENT
    };
    Ok((state, path))
}

unsafe fn query_component(
    product: Option<String>,
    sid: Option<String>,
    ctx: u32,
    component: Option<String>,
    out: *mut INSTALLSTATE,
) -> Result<(), u32> {
    if out.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let code = product
        .as_deref()
        .and_then(packed)
        .ok_or(ERROR_INVALID_PARAMETER)?;
    let component = component.as_deref().ok_or(ERROR_INVALID_PARAMETER)?;
    let (mode, user) = Context::resolve(ctx, sid.as_deref())?;
    let package = if ctx == 1 {
        "ManagedLocalPackage"
    } else {
        "LocalPackage"
    };
    let installed = match user_product(&user, &code, "InstallProperties") {
        Some(key) => key.text(package)?.is_some(),
        None => false,
    };
    if !installed {
        if registered(mode, &user, "Products", &code).is_none() {
            return Err(ERROR_UNKNOWN_PRODUCT);
        }
        out.write_unaligned(INSTALLSTATE_UNKNOWN);
        return Err(ERROR_UNKNOWN_COMPONENT);
    }
    out.write_unaligned(INSTALLSTATE_UNKNOWN);
    let comp = packed(component).ok_or(ERROR_UNKNOWN_COMPONENT)?;
    let key = component_key(&user, &comp).ok_or(ERROR_UNKNOWN_COMPONENT)?;
    let (path, size) = key.sized_text(&code)?.ok_or(ERROR_UNKNOWN_COMPONENT)?;
    let state = if size == 0 {
        INSTALLSTATE_NOTUSED
    } else if is_source(&path) {
        INSTALLSTATE_SOURCE
    } else {
        INSTALLSTATE_LOCAL
    };
    out.write_unaligned(state);
    Ok(())
}
pub unsafe extern "win64" fn MsiQueryComponentStateA(
    product: LPCSTR,
    sid: LPCSTR,
    ctx: u32,
    component: LPCSTR,
    out: *mut INSTALLSTATE,
) -> u32 {
    query_component(
        from_ansi_opt(product),
        from_ansi_opt(sid),
        ctx,
        from_ansi_opt(component),
        out,
    )
    .err()
    .unwrap_or(ERROR_SUCCESS)
}
pub unsafe extern "win64" fn MsiQueryComponentStateW(
    product: LPCWSTR,
    sid: LPCWSTR,
    ctx: u32,
    component: LPCWSTR,
    out: *mut INSTALLSTATE,
) -> u32 {
    query_component(
        from_wide_opt(product),
        from_wide_opt(sid),
        ctx,
        from_wide_opt(component),
        out,
    )
    .err()
    .unwrap_or(ERROR_SUCCESS)
}

#[cfg(test)]
mod tests {
    use super::super::tests::Fixture;
    use super::*;

    #[test]
    fn component_registration_respects_owner_context_before_any_file_lookup() {
        let product = "{DBCCE99F-DE12-4889-A3EC-A52027842B8D}";
        let component = "{F19D9643-8D14-402D-9395-3B05D07F6448}";
        let code = packed(product).unwrap();
        let id = packed(component).unwrap();
        let sid = user_sid().unwrap();
        let query = |user, mask| component_registration(product, component, user, mask);
        let user_path = r"Q:\User\tool.dll";
        let machine_path = r"Q:\Machine\tool.dll";
        let key = |user: &str| format!(r"{INSTALLER}\UserData\{user}\Components\{id}");
        unsafe {
            let _managed = Fixture::new(HKLM, Context::Managed.key(&sid, "Products", &code).1);
            let _user = Fixture::with_value(key(&sid), &code, user_path);
            assert_eq!(query(None, 2), Err(INSTALLSTATE_UNKNOWN));
            assert_eq!(query(Some(&sid), 1), Ok((true, user_path.to_owned())));
            assert_eq!(query(Some(LOCAL_SYSTEM), 7), Err(INSTALLSTATE_INVALIDARG));
            assert_eq!(query(Some(&sid), 4), Err(INSTALLSTATE_INVALIDARG));
            assert_eq!(query(None, 8), Err(INSTALLSTATE_INVALIDARG));
            let _machine = Fixture::with_value(key(LOCAL_SYSTEM), &code, machine_path);
            assert_eq!(query(None, 4), Ok((false, machine_path.to_owned())));
            let _product = Fixture::new(HKLM, Context::Machine.key("", "Products", &code).1);
            assert_eq!(
                query(Some("s-1-1-0"), 7),
                Ok((true, machine_path.to_owned()))
            );
            assert_eq!(query(None, 3), Ok((true, user_path.to_owned())));
        }
    }
}
