//! Read-only product, feature and component queries from the guest's MSI
//! registration. Adapted from Wine 12.0-rc2 dlls/msi/msi.c and registry.c.
//! Copyright 2002-2005 Mike McCormack and 2005 Aric Stewart for CodeWeavers.
//! LGPL-2.1-or-later.
use super::*;
use crate::strings::{from_ansi_opt, from_wide_opt};

fn user_product(user: &str, code: &str, branch: &str) -> Option<Key> {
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

pub(in crate::misc::msi) fn product_state(product: &str) -> INSTALLSTATE {
    let Some(code) = packed(product) else {
        return INSTALLSTATE_INVALIDARG;
    };
    let current = user_sid().unwrap_or_default();
    let mode = [Context::Managed, Context::User, Context::Machine]
        .into_iter()
        .find(|&mode| {
            (!current.is_empty() || matches!(mode, Context::Machine))
                && registered(mode, &current, "Products", &code).is_some()
        });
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
    let mut installed = 0u32;
    let mut bytes = 4;
    let rc = unsafe {
        RegGetValueW(
            key.0,
            std::ptr::null(),
            to_wide_z("WindowsInstaller").as_ptr(),
            0x10,
            null_mut(),
            (&mut installed as *mut u32).cast(),
            &mut bytes,
        )
    };
    (rc == ERROR_SUCCESS && bytes == 4).then_some(installed)
}

fn is_source(path: &str) -> bool {
    let b = path.as_bytes();
    b.len() > 2 && b[0].is_ascii_digit() && b[1].is_ascii_digit()
}

pub(in crate::misc::msi) fn feature_state(
    product: &str,
    sid: Option<&str>,
    ctx: u32,
    feature: &str,
) -> Result<INSTALLSTATE, u32> {
    let code = packed(product).ok_or(ERROR_INVALID_PARAMETER)?;
    let (mode, user) = Context::resolve(ctx, sid)?;
    let key = registered(mode, &user, "Features", &code).ok_or(ERROR_UNKNOWN_PRODUCT)?;
    let parent = key.text(feature)?.ok_or(ERROR_UNKNOWN_FEATURE)?;
    if parent.starts_with('\u{6}') {
        return Ok(INSTALLSTATE_ABSENT);
    }
    let Some(data) = user_product(&user, &code, "Features") else {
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
        let Some(key) = component_key(&user, &component) else {
            return Ok(INSTALLSTATE_ADVERTISED);
        };
        let Some(path) = key.text(&code)? else {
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

pub(in crate::misc::msi) fn component_path(
    product: &str,
    component: &str,
    sid: Option<&str>,
    context: u32,
) -> Result<(INSTALLSTATE, String), INSTALLSTATE> {
    let code = packed(product).ok_or(INSTALLSTATE_INVALIDARG)?;
    let comp = packed(component).ok_or(INSTALLSTATE_INVALIDARG)?;
    if context == 0 || context & !7 != 0 || (context == 4 && sid.is_some()) {
        return Err(INSTALLSTATE_INVALIDARG);
    }
    let user = if context & 3 != 0 { user_sid() } else { None };
    if let Some(sid) = sid {
        if !sid.eq_ignore_ascii_case("S-1-1-0")
            && !user.as_ref().is_some_and(|u| u.eq_ignore_ascii_case(sid))
        {
            return Err(INSTALLSTATE_UNKNOWN);
        }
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
        let present = installed
            && !path.is_empty()
            && crate::path::to_host(&path).is_some_and(|p| p.exists());
        return Ok((
            if present {
                INSTALLSTATE_LOCAL
            } else {
                INSTALLSTATE_ABSENT
            },
            path,
        ));
    }
    if context & 4 != 0 {
        let st = msi_state().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(path) = st
            .products
            .get(&product.to_ascii_uppercase())
            .and_then(|p| {
                p.components
                    .iter()
                    .find(|(k, _)| k.eq_ignore_ascii_case(component))
                    .map(|(_, v)| v.clone())
            })
        {
            return Ok((INSTALLSTATE_LOCAL, path));
        }
    }
    Err(INSTALLSTATE_UNKNOWN)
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
    } else if is_source(&path) && path.as_bytes()[2] != b':' {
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
