//! MSI registration queries. Adapted from Wine 12.0-rc2 dlls/msi/msi.c
//! and dlls/msi/registry.c, Copyright 2002-2005 Mike McCormack and 2005
//! Aric Stewart for CodeWeavers, LGPL-2.1-or-later.
use super::*;

const USERINFOSTATE_MOREDATA: i32 = -3;
const USERINFOSTATE_INVALIDARG: i32 = -2;
const USERINFOSTATE_UNKNOWN: i32 = -1;
const USERINFOSTATE_ABSENT: i32 = 0;
const USERINFOSTATE_PRESENT: i32 = 1;
const ERROR_INDEX_ABSENT: u32 = 1611;

unsafe fn elevated<T: Text>(product: *const T, result: *mut BOOL) -> u32 {
    if result.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let Some(code) = T::input(product).as_deref().and_then(packed) else {
        return ERROR_INVALID_PARAMETER;
    };
    let current = user_sid().unwrap_or_default();
    let Some(mode) = state::product_context(&current, &code) else {
        return ERROR_UNKNOWN_PRODUCT;
    };
    // Only the machine and managed per-user branches in the guest registry
    // represent managed installations. No token or privilege is elevated.
    result.write_unaligned(i32::from(matches!(
        mode,
        Context::Machine | Context::Managed
    )));
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn MsiIsProductElevatedA(product: LPCSTR, result: *mut BOOL) -> u32 {
    elevated(product, result)
}

pub unsafe extern "win64" fn MsiIsProductElevatedW(product: LPCWSTR, result: *mut BOOL) -> u32 {
    elevated(product, result)
}

unsafe fn user_info<T: Text>(
    product: *const T,
    owner: *mut T,
    owner_len: *mut u32,
    company: *mut T,
    company_len: *mut u32,
    serial: *mut T,
    serial_len: *mut u32,
) -> i32 {
    if (!owner.is_null() && owner_len.is_null())
        || (!company.is_null() && company_len.is_null())
        || (!serial.is_null() && serial_len.is_null())
    {
        return USERINFOSTATE_INVALIDARG;
    }
    let Some(code) = T::input(product).as_deref().and_then(packed) else {
        return USERINFOSTATE_INVALIDARG;
    };
    let current = user_sid().unwrap_or_default();
    let Some(mode) = state::product_context(&current, &code) else {
        return USERINFOSTATE_UNKNOWN;
    };
    let sid = if matches!(mode, Context::Machine) {
        LOCAL_SYSTEM
    } else {
        &current
    };
    let Some(props) = state::user_product(sid, &code, "InstallProperties") else {
        return USERINFOSTATE_ABSENT;
    };
    let user = props.text("RegOwner").ok().flatten();
    let org = props.text("RegCompany").ok().flatten();
    let id = props.text("ProductID").ok().flatten();

    // Windows processes the fields in order, stopping at the first short
    // buffer or missing required value. A missing company is an empty string.
    for (value, buf, size) in [
        (user.as_deref(), owner, owner_len),
        (
            Some(org.as_deref().unwrap_or_default()),
            company,
            company_len,
        ),
        (id.as_deref(), serial, serial_len),
    ] {
        if size.is_null() {
            continue;
        }
        let Some(value) = value else {
            size.write_unaligned(size.read_unaligned().saturating_sub(1));
            return USERINFOSTATE_ABSENT;
        };
        if output(value, buf, size).is_err() {
            return USERINFOSTATE_MOREDATA;
        }
    }
    if user.is_some() && id.is_some() {
        USERINFOSTATE_PRESENT
    } else {
        USERINFOSTATE_ABSENT
    }
}

pub unsafe extern "win64" fn MsiGetUserInfoA(
    product: LPCSTR,
    owner: LPSTR,
    owner_len: *mut u32,
    company: LPSTR,
    company_len: *mut u32,
    serial: LPSTR,
    serial_len: *mut u32,
) -> i32 {
    user_info(
        product,
        owner,
        owner_len,
        company,
        company_len,
        serial,
        serial_len,
    )
}

pub unsafe extern "win64" fn MsiGetUserInfoW(
    product: LPCWSTR,
    owner: LPWSTR,
    owner_len: *mut u32,
    company: LPWSTR,
    company_len: *mut u32,
    serial: LPWSTR,
    serial_len: *mut u32,
) -> i32 {
    user_info(
        product,
        owner,
        owner_len,
        company,
        company_len,
        serial,
        serial_len,
    )
}

// Published component groups live under Installer\Components. Their values
// are distinct from the component key paths in Installer\UserData.
fn qualifier_key(group: &str) -> Result<Key, u32> {
    let code = packed(group).ok_or(ERROR_UNKNOWN_COMPONENT)?;
    [Context::User, Context::Machine]
        .into_iter()
        .find_map(|ctx| {
            let (root, path) = ctx.key("", "Components", &code);
            Key::open(root, &path)
        })
        .ok_or(ERROR_UNKNOWN_COMPONENT)
}

fn advertisement(
    key: &Key,
    qualifier: &str,
    product: Option<&str>,
) -> Result<(Vec<u16>, usize), u32> {
    // Each REG_MULTI_SZ item has an advertised MSI descriptor followed by
    // the app's opaque data. Enumeration uses the first advertisement.
    // ProvideQualifiedComponentEx can instead request a specific product.
    let list = key.multi_text(qualifier)?.ok_or(ERROR_INDEX_ABSENT)?;
    if list.len() == 2 {
        return Err(ERROR_BAD_CONFIGURATION);
    }
    for item in list.split_inclusive(|&c| c == 0) {
        if item.len() == 1 {
            break;
        }
        if let Some(requested) = product {
            let code = descriptor::decode_guid(item).ok_or(ERROR_BAD_CONFIGURATION)?;
            if !requested.eq_ignore_ascii_case(&code) {
                continue;
            }
        }
        let mut used = 0;
        // split_inclusive ensures the descriptor parser sees a terminated
        // string. No app data can be read from the following entry.
        let rc = unsafe {
            MsiDecomposeDescriptorW(item.as_ptr(), null_mut(), null_mut(), null_mut(), &mut used)
        };
        if rc != ERROR_SUCCESS || used as usize >= item.len() {
            return Err(ERROR_BAD_CONFIGURATION);
        }
        return Ok((item[..item.len() - 1].to_vec(), used as usize));
    }
    Err(ERROR_INDEX_ABSENT)
}

pub(in crate::misc::msi) fn qualifier_descriptor(
    group: &str,
    qualifier: &str,
    product: Option<&str>,
) -> Result<String, u32> {
    if product.is_some_and(|s| !is_valid_guid_braced(s)) {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let (data, _) = advertisement(&qualifier_key(group)?, qualifier, product)?;
    String::from_utf16(&data).map_err(|_| ERROR_BAD_CONFIGURATION)
}

fn read_qualifier(key: &Key, index: u32, buffer: &mut [u16]) -> Result<(String, String), u32> {
    let name = key.value_name(index, buffer)?;
    let (data, used) = advertisement(key, &name, None)?;
    let app = String::from_utf16(&data[used..]).map_err(|_| ERROR_BAD_CONFIGURATION)?;
    Ok((name, app))
}

pub(in crate::misc::msi) fn qualifiers(group: &str) -> Result<Vec<(String, String)>, u32> {
    let key = qualifier_key(group)?;
    let mut buffer = vec![0u16; 16_384];
    collect_pairs(|index| read_qualifier(&key, index, &mut buffer))
}

unsafe fn enum_qualifiers<T: Text>(
    group: *const T,
    index: u32,
    qualifier: *mut T,
    qualifier_len: *mut u32,
    app: *mut T,
    app_len: *mut u32,
) -> Result<(), u32> {
    if qualifier_len.is_null() || (!app.is_null() && app_len.is_null()) {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let group = T::input(group).ok_or(ERROR_INVALID_PARAMETER)?;
    let key = qualifier_key(&group)?;
    // Qualifier names can exceed the 38-character GUID/feature limit.
    let (name, suffix) = read_qualifier(&key, index, &mut vec![0u16; 16_384])?;
    // Both size pointers are updated, even when the first buffer is short.
    let first = output(&name, qualifier, qualifier_len);
    let second = output(&suffix, app, app_len);
    first.and(second)
}

pub unsafe extern "win64" fn MsiEnumComponentQualifiersA(
    group: LPCSTR,
    index: u32,
    qualifier: LPSTR,
    qualifier_len: *mut u32,
    app: LPSTR,
    app_len: *mut u32,
) -> u32 {
    enum_qualifiers(group, index, qualifier, qualifier_len, app, app_len)
        .err()
        .unwrap_or(ERROR_SUCCESS)
}

pub unsafe extern "win64" fn MsiEnumComponentQualifiersW(
    group: LPCWSTR,
    index: u32,
    qualifier: LPWSTR,
    qualifier_len: *mut u32,
    app: LPWSTR,
    app_len: *mut u32,
) -> u32 {
    enum_qualifiers(group, index, qualifier, qualifier_len, app, app_len)
        .err()
        .unwrap_or(ERROR_SUCCESS)
}
