// Adapted from Wine 12.0-rc2 dlls/urlmon/sec_mgr.c and urlmon.inf,
// Copyright 2004 Huw D M Davies, 2004 Jacek Caban, 2009 Detlef Riekenberg,
// 2011 Thomas Mullaly for CodeWeavers. LGPL-2.1-or-later.
// See LICENSE-LGPL-2.1 and THIRD_PARTY_NOTICES.md.
//
// These read-only COM queries use the guest's protocol registrations,
// drive map and registry. They do not consult the host browser, fetch
// resources, mutate zone mappings or prompt for a policy decision.

use super::binding::invoke;
use super::callback::IID_IServiceProvider;
use super::protocol::PSU_SECURITY_URL_ONLY;
use super::zones::{HKCU, HKLM, ZONE_MAP};
use super::*;
use std::ptr::{addr_of_mut, null, null_mut, read_unaligned, write_unaligned};

const IID_IInternetSecurityManager: Guid = guid("79eac9ee-baf9-11ce-8c82-00aa004ba90b");
const IID_IInternetSecurityManagerEx: Guid = guid("f164edf1-cc7c-4f0d-9a94-34222625c393");
const IID_IInternetSecurityManagerEx2: Guid = guid("f1e50292-a795-4117-8e09-2b560a72ac60");

const INET_E_DEFAULT_ACTION: HRESULT = 0x800c_0011u32 as i32;
const E_NOT_SUFFICIENT_BUFFER: HRESULT = 0x8007_007au32 as i32;
const URLZONE_INVALID: u32 = u32::MAX;
const INVALID_RELATIVE_URL: HRESULT = 0x8004_1001u32 as i32;

const MAX_SIZE_SECURITY_ID: u32 = 512;

// Wine 12 sec_mgr.c defines the binary representation but leaves
// CompareSecurityIds unimplemented. Microsoft's CompareSecurityIds and
// IInternetSecurityManager::GetSecurityId contracts describe matching by
// the full domain and distinguish Mark of the Web from ordinary IDs.
// https://learn.microsoft.com/previous-versions/windows/internet-explorer/ie-developer/platform-apis/aa359661(v=vs.85)
// https://learn.microsoft.com/previous-versions/windows/internet-explorer/ie-developer/platform-apis/ms537122(v=vs.85)
//
// Accept only the canonical, ordinary Internet DNS subset emitted by our
// own manager. Reject additional metadata, ambiguous numeric/IP forms,
// local names, IDNs and non-Internet zones. Never compare a suffix alone.
fn ordinary_domain(id: &[u8]) -> Option<&[u8]> {
    let text = id.strip_suffix(&URLZONE_INTERNET.to_le_bytes())?;
    let colon = text.iter().position(|&b| b == b':')?;
    if !matches!(&text[..colon], b"http" | b"https" | b"ftp") {
        return None;
    }
    let host = &text[colon + 1..];
    if host.len() > 253 || !host.contains(&b'.') {
        return None;
    }
    let mut labels = host.split(|&b| b == b'.').peekable();
    while let Some(label) = labels.next() {
        if label.is_empty()
            || label.len() > 63
            || label.starts_with(b"-")
            || label.ends_with(b"-")
            || label.starts_with(b"xn--")
            || !label
                .iter()
                .all(|&b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        {
            return None;
        }
        if labels.peek().is_none() && !label.iter().all(u8::is_ascii_lowercase) {
            return None;
        }
    }
    Some(host)
}

pub unsafe extern "win64" fn CompareSecurityIds(
    first: *const u8,
    first_size: u32,
    second: *const u8,
    second_size: u32,
    reserved: u32,
) -> HRESULT {
    if reserved != 0
        || first.is_null()
        || second.is_null()
        || !(5..=MAX_SIZE_SECURITY_ID).contains(&first_size)
        || !(5..=MAX_SIZE_SECURITY_ID).contains(&second_size)
    {
        return E_INVALIDARG;
    }
    let left = ordinary_domain(std::slice::from_raw_parts(first, first_size as usize));
    let right = ordinary_domain(std::slice::from_raw_parts(second, second_size as usize));
    match (left, right) {
        (Some(a), Some(b)) if a == b => S_OK,
        (Some(_), Some(_)) => S_FALSE,
        _ => E_INVALIDARG,
    }
}

fn hierarchical(scheme: u32) -> bool {
    matches!(
        scheme,
        URL_SCHEME_HTTP
            | URL_SCHEME_HTTPS
            | URL_SCHEME_FTP
            | URL_SCHEME_FILE
            | URL_SCHEME_GOPHER
            | URL_SCHEME_NNTP
            | URL_SCHEME_TELNET
            | URL_SCHEME_WAIS
            | URL_SCHEME_RES
    )
}

// A leading "*." consumes exactly one non-empty domain component. At
// the first level only, an unmatched prefix may denote a registry subkey.
fn unmatched_prefix<'a>(host: &'a str, pattern: &str, first: bool) -> Option<&'a str> {
    if pattern.is_empty() || host.is_empty() {
        return None;
    }
    let wildcard = pattern.starts_with("*.");
    let suffix = pattern.strip_prefix("*.").unwrap_or(pattern);
    let prefix = host.strip_suffix(suffix)?;
    if prefix.is_empty() {
        return (!wildcard).then_some("");
    }
    let prefix = prefix.strip_suffix('.')?;
    if prefix.is_empty() {
        return None;
    }
    if wildcard {
        let (rest, label) = prefix.rsplit_once('.').unwrap_or(("", prefix));
        if label.is_empty() || (!rest.is_empty() && !first) {
            return None;
        }
        Some(rest)
    } else {
        first.then_some(prefix)
    }
}

fn domain_zone(root: HANDLE, key: &str, scheme: &str) -> Result<Option<u32>, HRESULT> {
    match zones::dword(root, key, scheme)? {
        Some(zone) => Ok(Some(zone)),
        None => zones::dword(root, key, "*"),
    }
}

fn registered_zone(root: HANDLE, host: &str, scheme: &str) -> Result<Option<u32>, HRESULT> {
    let parent = format!(r"{ZONE_MAP}\Domains");
    let host = host.to_lowercase();
    for domain in zones::subkeys(root, &parent)? {
        let lower = domain.to_lowercase();
        let Some(prefix) = unmatched_prefix(&host, &lower, true) else {
            continue;
        };
        let key = format!(r"{parent}\{domain}");
        if !prefix.is_empty() {
            let mut matched = false;
            for pattern in zones::subkeys(root, &key)? {
                if unmatched_prefix(prefix, &pattern.to_lowercase(), false).is_some() {
                    if let Some(zone) = domain_zone(root, &format!(r"{key}\{pattern}"), scheme)? {
                        return Ok(Some(zone));
                    }
                    matched = true;
                    break;
                }
            }
            // Only the registrable domain key can apply implicitly to its
            // children. A TLD or a deeper name needs an explicit subkey.
            if matched || extract_domain_name(&lower).as_deref() != Some(lower.as_str()) {
                continue;
            }
        }
        if let Some(zone) = domain_zone(root, &key, scheme)? {
            return Ok(Some(zone));
        }
    }
    Ok(None)
}

pub(super) fn map_zone(uri: &ParsedUri) -> Result<u32, HRESULT> {
    let scheme = uri.scheme_name.as_deref().ok_or(E_INVALIDARG)?;
    let host = uri.string_prop(URI_PROPERTY_HOST).unwrap_or_default();
    if uri.scheme == URL_SCHEME_FILE && (uri.user_info.is_some() || uri.port.is_some()) {
        return Err(E_INVALIDARG);
    }
    if uri.scheme == URL_SCHEME_FILE && host.is_empty() {
        let path = uri.path.as_deref().unwrap_or_default();
        let path = path.strip_prefix('/').unwrap_or(path);
        if is_dos_drive_path(path) {
            let drive = path.as_bytes()[0].to_ascii_uppercase();
            let mask = unsafe { crate::kernel32::file::GetLogicalDrives() };
            if mask & (1 << (drive - b'A')) != 0 {
                let root = [drive as u16, b':' as u16, 0];
                match unsafe { crate::kernel32::file::GetDriveTypeW(root.as_ptr()) } {
                    2 | 3 | 5 | 6 => return Ok(URLZONE_LOCAL_MACHINE),
                    4 => return Ok(URLZONE_INTERNET),
                    _ => {}
                }
            }
        }
    }
    if uri.scheme != URL_SCHEME_FILE && hierarchical(uri.scheme) && host.is_empty() {
        return Ok(URLZONE_INVALID);
    }
    if uri.scheme != URL_SCHEME_UNKNOWN && !host.is_empty() {
        for root in [HKCU, HKLM] {
            if let Some(zone) = registered_zone(root, host, scheme)? {
                return Ok(zone);
            }
        }
    }
    let protocols = format!(r"{ZONE_MAP}\ProtocolDefaults");
    for root in [HKCU, HKLM] {
        if let Some(zone) = zones::dword(root, &protocols, scheme)? {
            return Ok(zone);
        }
    }
    // urlmon.inf defines Internet for file/ftp/http/https. sec_mgr.c
    // also assigns Internet for other unrecognized protocol names.
    Ok(URLZONE_INTERNET)
}

unsafe fn security_uri(url: LPCWSTR) -> Result<ParsedUri, HRESULT> {
    if url.is_null() {
        return Err(E_INVALIDARG);
    }
    let original = strings::from_wide(url);
    if original.chars().any(char::is_control) {
        return Err(E_INVALIDARG);
    }
    let name = protocol::security_url(original, PSU_SECURITY_URL_ONLY)?;
    if name.chars().any(char::is_control) {
        return Err(E_INVALIDARG);
    }
    match ParsedUri::parse(&name, URI_CREATE_ALLOW_IMPLICIT_FILE_SCHEME) {
        Err(_) if !name.contains(':') => Err(INVALID_RELATIVE_URL),
        other => other,
    }
}

// URLMON #111 asks whether this URL calls for Protected Mode. It is a
// zone-policy query only. It cannot assert isolation of the current process.
// URLACTION_LOWRIGHTS / URLPOLICY_ALLOW, Microsoft URL Action Flags:
// https://learn.microsoft.com/previous-versions/windows/internet-explorer/ie-developer/platform-apis/ms537178(v=vs.85)
pub(super) unsafe extern "win64" fn is_protected_mode_url(url: LPCWSTR) -> BOOL {
    let saved = crate::teb::last_error();
    let result = security_uri(url).and_then(|uri| map_zone(&uri));
    let enabled = match result {
        Err(_) | Ok(URLZONE_INVALID) => false,
        Ok(zone) => zones::low_rights(zone),
    };
    crate::teb::set_last_error(saved);
    enabled as BOOL
}

unsafe fn mapped_uri(input: *mut c_void) -> Result<OwnedComPtr, HRESULT> {
    // GetDisplayUri omits user information. Reject invalid file
    // authorities before that conversion could turn them into a drive URL.
    if let Some(native) = uri_ops::native(input) {
        if native.raw_uri.chars().any(char::is_control)
            || (native.scheme == URL_SCHEME_FILE
                && (native.user_info.is_some() || native.port.is_some()))
        {
            return Err(E_INVALIDARG);
        }
    }
    let mut uri = null_mut();
    let hr = CoInternetGetSecurityUrlEx(input, &mut uri, PSU_SECURITY_URL_ONLY, 0);
    if hr < 0 {
        return Err(hr);
    }
    if uri.is_null() {
        return Err(E_FAIL);
    }
    Ok(OwnedComPtr(uri))
}

unsafe fn write_zone(out: *mut u32, result: Result<u32, HRESULT>) -> HRESULT {
    match result {
        Ok(zone) => {
            write_unaligned(out, zone);
            S_OK
        }
        Err(hr) => {
            write_unaligned(out, URLZONE_INVALID);
            hr
        }
    }
}

unsafe fn security_id(uri: &ParsedUri, id: *mut u8, len: *mut u32) -> HRESULT {
    let zone = match map_zone(uri) {
        Ok(URLZONE_INVALID) => return E_INVALIDARG,
        Ok(v) => v,
        Err(hr) => return hr,
    };
    let text = if hierarchical(uri.scheme) || uri.scheme == URL_SCHEME_WILDCARD {
        let host = uri.string_prop(URI_PROPERTY_HOST).unwrap_or_default();
        if host.is_empty() && uri.scheme == URL_SCHEME_WILDCARD {
            return E_INVALIDARG;
        }
        format!("{}:{host}", uri.scheme_name.as_deref().unwrap_or_default())
    } else {
        let Some(display) = &uri.display_uri else {
            return E_INVALIDARG;
        };
        display.clone()
    };
    // Security IDs are ACP bytes followed immediately by an unaligned
    // little-endian DWORD. The text has no separating NUL.
    let units = strings::to_wide_z(&text);
    let convert = |ptr, cap| {
        crate::kernel32::string::WideCharToMultiByte(
            0,
            0,
            units.as_ptr(),
            (units.len() - 1) as i32,
            ptr,
            cap,
            null(),
            null_mut(),
        )
    };
    let size = convert(null_mut(), 0);
    if size <= 0 {
        return E_FAIL;
    }
    let required = size as u32 + 4;
    if required > MAX_SIZE_SECURITY_ID {
        return E_INVALIDARG;
    }
    if read_unaligned(len) < required {
        return E_NOT_SUFFICIENT_BUFFER;
    }
    if convert(id, size) != size {
        return E_FAIL;
    }
    write_unaligned(id.add(size as usize).cast::<u32>(), zone.to_le());
    write_unaligned(len, required);
    S_OK
}

struct Site {
    object: OwnedComPtr,
    custom: Option<OwnedComPtr>,
}

type State = Mutex<Option<Arc<Site>>>;
type Security = ComObj<State>;

unsafe fn snapshot(this: *mut Security) -> Option<Arc<Site>> {
    Security::inner(this)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

unsafe fn delegate(this: *mut Security, method: usize, args: &[u64]) -> Option<HRESULT> {
    let site = snapshot(this)?;
    let custom = site.custom.as_ref()?;
    let hr = invoke(custom.0, method, args);
    (hr != INET_E_DEFAULT_ACTION).then_some(hr)
}

unsafe extern "win64" fn query(
    this: *mut Security,
    iid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    qi_helper(
        this,
        iid,
        out,
        &[
            IID_IInternetSecurityManager,
            IID_IInternetSecurityManagerEx,
            IID_IInternetSecurityManagerEx2,
        ],
    )
}

unsafe extern "win64" fn set_site(this: *mut Security, value: *mut c_void) -> HRESULT {
    if value == this.cast() {
        return E_INVALIDARG;
    }
    let next = if value.is_null() {
        None
    } else {
        let object = OwnedComPtr::retain(value);
        let custom = OwnedComPtr::query(value, &IID_IServiceProvider)
            .ok()
            .and_then(|services| {
                let mut manager = null_mut::<c_void>();
                let iid = &IID_IInternetSecurityManager as *const Guid as u64;
                let hr = invoke(services.0, 3, &[iid, iid, addr_of_mut!(manager) as u64]);
                if hr < 0 || manager.is_null() {
                    return None;
                }
                let manager = OwnedComPtr(manager);
                (manager.0 != this.cast()).then_some(manager)
            });
        Some(Arc::new(Site { object, custom }))
    };
    // Release old guest references outside the lock. QueryService and
    // Release may reenter SetSecuritySite on the very same object.
    let old = {
        let mut state = Security::inner(this)
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        std::mem::replace(&mut *state, next)
    };
    drop(old);
    S_OK
}

unsafe extern "win64" fn get_site(this: *mut Security, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let result = snapshot(this).map_or(null_mut(), |site| {
        OwnedComPtr::retain(site.object.0).into_raw()
    });
    write_unaligned(out, result);
    S_OK
}

unsafe extern "win64" fn map(
    this: *mut Security,
    url: LPCWSTR,
    out: *mut u32,
    flags: u32,
) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    if let Some(hr) = delegate(this, 5, &[url as u64, out as u64, flags as u64]) {
        return hr;
    }
    write_zone(out, security_uri(url).and_then(|uri| map_zone(&uri)))
}

unsafe extern "win64" fn get_id(
    this: *mut Security,
    url: LPCWSTR,
    id: *mut u8,
    len: *mut u32,
    reserved: usize,
) -> HRESULT {
    if let Some(hr) = delegate(
        this,
        6,
        &[url as u64, id as u64, len as u64, reserved as u64],
    ) {
        return hr;
    }
    if id.is_null() || len.is_null() {
        return E_INVALIDARG;
    }
    match security_uri(url) {
        Ok(uri) => security_id(&uri, id, len),
        Err(INVALID_RELATIVE_URL) => E_INVALIDARG,
        Err(hr) => hr,
    }
}

unsafe extern "win64" fn process(
    this: *mut Security,
    url: LPCWSTR,
    action: u32,
    policy: *mut u8,
    size: u32,
    context: *mut u8,
    length: u32,
    flags: u32,
    reserved: u32,
) -> HRESULT {
    if let Some(hr) = delegate(
        this,
        7,
        &[
            url as u64,
            action as u64,
            policy as u64,
            size as u64,
            context as u64,
            length as u64,
            flags as u64,
            reserved as u64,
        ],
    ) {
        return hr;
    }
    if url.is_null() || (policy.is_null() && size >= 4) {
        return E_INVALIDARG;
    }
    let result = security_uri(url)
        .and_then(|uri| map_zone(&uri))
        .and_then(|zone| {
            if zone == URLZONE_INVALID {
                Err(E_INVALIDARG)
            } else {
                zones::action_policy(zone, action, 0)
            }
        });
    let value = match result {
        Ok(value) => value,
        Err(hr) => return hr,
    };
    if size >= 4 {
        write_unaligned(policy.cast::<u32>(), value);
    }
    match value & 0x0f {
        // URLPOLICY_MASK_PERMISSIONS
        0 => S_OK,
        3 => S_FALSE,
        _ => E_FAIL, // no user prompt or implicit approval
    }
}

unsafe extern "win64" fn custom_policy(
    this: *mut Security,
    url: LPCWSTR,
    key: *const Guid,
    value: *mut *mut u8,
    size: *mut u32,
    context: *mut u8,
    length: u32,
    reserved: u32,
) -> HRESULT {
    delegate(
        this,
        8,
        &[
            url as u64,
            key as u64,
            value as u64,
            size as u64,
            context as u64,
            length as u64,
            reserved as u64,
        ],
    )
    .unwrap_or(0x8007_0490u32 as i32) // HRESULT_FROM_WIN32(ERROR_NOT_FOUND)
}

unsafe extern "win64" fn set_mapping(
    _this: *mut Security,
    _zone: u32,
    _pattern: LPCWSTR,
    _flags: u32,
) -> HRESULT {
    log::warn!("IInternetSecurityManager::SetZoneMapping cannot edit the read-only guest zone map");
    E_NOTIMPL
}

unsafe extern "win64" fn mappings(
    this: *mut Security,
    zone: u32,
    out: *mut *mut c_void,
    flags: u32,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    delegate(this, 10, &[zone as u64, out as u64, flags as u64]).unwrap_or_else(|| {
        log::warn!("IInternetSecurityManager::GetZoneMappings requires a guest mapping enumerator");
        E_NOTIMPL
    })
}

unsafe extern "win64" fn map_ex2(
    this: *mut Security,
    uri: *mut c_void,
    out: *mut u32,
    flags: u32,
    mapped: *mut LPWSTR,
    out_flags: *mut u32,
) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    if uri.is_null() {
        return write_zone(out, Err(E_INVALIDARG));
    }
    if let Some(site) = snapshot(this) {
        if let Some(manager) = &site.custom {
            let hr = if let Ok(v2) = OwnedComPtr::query(manager.0, &IID_IInternetSecurityManagerEx2)
            {
                invoke(
                    v2.0,
                    12,
                    &[
                        uri as u64,
                        out as u64,
                        flags as u64,
                        mapped as u64,
                        out_flags as u64,
                    ],
                )
            } else {
                let mut text = null_mut::<u16>();
                let hr = invoke(uri, 9, &[addr_of_mut!(text) as u64]);
                if hr < 0 {
                    return hr;
                }
                if text.is_null() {
                    return E_FAIL;
                }
                let hr = invoke(manager.0, 5, &[text as u64, out as u64, flags as u64]);
                SysFreeString(text);
                hr
            };
            if hr != INET_E_DEFAULT_ACTION {
                return hr;
            }
        }
    }
    let zone = mapped_uri(uri).and_then(|mapped| {
        let parsed = uri_ops::native(mapped.0).ok_or(E_NOINTERFACE)?;
        map_zone(parsed)
    });
    write_zone(out, zone)
}

unsafe extern "win64" fn get_id_ex2(
    _this: *mut Security,
    uri: *mut c_void,
    id: *mut u8,
    len: *mut u32,
    _reserved: usize,
) -> HRESULT {
    if uri.is_null() || id.is_null() || len.is_null() {
        return E_INVALIDARG;
    }
    let mapped = match mapped_uri(uri) {
        Ok(mapped) => mapped,
        Err(hr) => return hr,
    };
    match uri_ops::native(mapped.0) {
        Some(parsed) => security_id(parsed, id, len),
        None => E_NOINTERFACE,
    }
}

// Wine 12.0-rc2 has no built-in ProcessUrlActionEx or ProcessUrlActionEx2
// policy engine. A guest's explicit security site can supply either method.
// Microsoft requires a policy on S_OK and S_FALSE, and reserves S_OK for
// URLPOLICY_ALLOW. Publish the policy and PUAFOUT together after validation.
// https://learn.microsoft.com/previous-versions/windows/internet-explorer/ie-developer/platform-apis/ms537119(v=vs.85)
// https://learn.microsoft.com/previous-versions/windows/internet-explorer/ie-developer/platform-apis/ms537110(v=vs.85)
unsafe fn extended_action(
    this: *mut Security,
    use_uri: bool,
    target: u64,
    action: u32,
    policy: *mut u8,
    size: u32,
    context: *mut u8,
    length: u32,
    flags: u32,
    reserved: usize,
    out_flags: *mut u32,
) -> HRESULT {
    if target == 0
        || policy.is_null()
        || size < 4
        || out_flags.is_null()
        || reserved != 0
        || (context.is_null() && length != 0)
    {
        return E_INVALIDARG;
    }
    if size != 4 {
        log::warn!("URLMON extended URL actions require a DWORD policy");
        return E_NOTIMPL;
    }
    let (interface, slot) = if use_uri {
        (IID_IInternetSecurityManagerEx2, 13)
    } else {
        (IID_IInternetSecurityManagerEx, 11)
    };
    let site = snapshot(this);
    let Some(custom) = site.as_ref().and_then(|s| s.custom.as_ref()) else {
        log::warn!("URLMON has no guest security site for extended URL action {action:#x}");
        return E_NOTIMPL;
    };
    let manager = match OwnedComPtr::query(custom.0, &interface) {
        Ok(manager) if manager.0 != this.cast() => manager,
        Ok(_) => return E_FAIL,
        Err(E_NOINTERFACE) => {
            log::warn!("URLMON guest site lacks the requested extended security interface");
            return E_NOTIMPL;
        }
        Err(hr) => return hr,
    };
    let mut decision = u32::MAX;
    let mut reported_flags = u32::MAX;
    let hr = invoke(
        manager.0,
        slot,
        &[
            target,
            action as u64,
            addr_of_mut!(decision) as u64,
            size as u64,
            context as u64,
            length as u64,
            flags as u64,
            0,
            addr_of_mut!(reported_flags) as u64,
        ],
    );
    if hr == INET_E_DEFAULT_ACTION {
        log::warn!("URLMON has no offline default for extended URL action {action:#x}");
        return E_NOTIMPL;
    }
    if hr < 0 {
        return hr;
    }
    // Accept only an explicit allow, query, or denial. A guest failing
    // after writing URLPOLICY_ALLOW cannot change either caller output.
    if !matches!((hr, decision), (S_OK, 0) | (S_FALSE, 1 | 3)) || reported_flags > 1 {
        return E_FAIL;
    }
    write_unaligned(policy.cast::<u32>(), decision);
    write_unaligned(out_flags, reported_flags);
    hr
}

unsafe extern "win64" fn process_ex(
    this: *mut Security,
    url: LPCWSTR,
    action: u32,
    policy: *mut u8,
    size: u32,
    context: *mut u8,
    length: u32,
    flags: u32,
    reserved: u32,
    out_flags: *mut u32,
) -> HRESULT {
    extended_action(
        this,
        false,
        url as u64,
        action,
        policy,
        size,
        context,
        length,
        flags,
        reserved as usize,
        out_flags,
    )
}

unsafe extern "win64" fn process_ex2(
    this: *mut Security,
    uri: *mut c_void,
    action: u32,
    policy: *mut u8,
    size: u32,
    context: *mut u8,
    length: u32,
    flags: u32,
    reserved: usize,
    out_flags: *mut u32,
) -> HRESULT {
    extended_action(
        this, true, uri as u64, action, policy, size, context, length, flags, reserved, out_flags,
    )
}

unsafe extern "win64" fn custom_policy_ex2(
    _this: *mut Security,
    _uri: *mut c_void,
    _key: *const Guid,
    value: *mut *mut u8,
    size: *mut u32,
    _context: *mut u8,
    _length: u32,
    _reserved: usize,
) -> HRESULT {
    write_null_out(value);
    if !size.is_null() {
        write_unaligned(size, 0);
    }
    log::warn!(
        "IInternetSecurityManagerEx2::QueryCustomPolicyEx2 has no offline custom policy provider"
    );
    E_NOTIMPL
}

pub unsafe extern "win64" fn CoInternetCreateSecurityManager(
    _provider: *mut c_void,
    out: *mut *mut c_void,
    _reserved: u32,
) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    static VTABLE: OnceLock<[usize; 16]> = OnceLock::new();
    let table = register_vtable_once(&VTABLE, || {
        [
            query as *const () as usize,
            com_add_ref::<State> as *const () as usize,
            com_release::<State> as *const () as usize,
            set_site as *const () as usize,
            get_site as *const () as usize,
            map as *const () as usize,
            get_id as *const () as usize,
            process as *const () as usize,
            custom_policy as *const () as usize,
            set_mapping as *const () as usize,
            mappings as *const () as usize,
            process_ex as *const () as usize,
            map_ex2 as *const () as usize,
            process_ex2 as *const () as usize,
            get_id_ex2 as *const () as usize,
            custom_policy_ex2 as *const () as usize,
        ]
    });
    write_unaligned(out, Security::new(table, Mutex::new(None)).cast());
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;

    unsafe fn create_manager() -> OwnedComPtr {
        let mut raw = [0x88u8; 10];
        let result = raw.as_mut_ptr().add(1).cast::<*mut c_void>();
        assert_eq!(CoInternetCreateSecurityManager(null_mut(), result, 0), S_OK);
        let ptr = read_unaligned(result);
        assert!(!ptr.is_null());
        assert_eq!((raw[0], raw[9]), (0x88, 0x88));
        OwnedComPtr(ptr)
    }

    #[test]
    fn domain_patterns_observe_label_boundaries_and_explicit_wildcards() {
        assert_eq!(
            unmatched_prefix("www.test.invalid", "test.invalid", true),
            Some("www")
        );
        assert_eq!(
            unmatched_prefix("nottest.invalid", "test.invalid", true),
            None
        );
        assert_eq!(
            unmatched_prefix("a.b.testing", "*.testing", true),
            Some("a")
        );
        assert_eq!(unmatched_prefix("a.b.testing", "*.testing", false), None);
        assert_eq!(unmatched_prefix("a.testing", "*.testing", false), Some(""));
        assert_eq!(unmatched_prefix("testing", "*.testing", true), None);
        assert_eq!(unmatched_prefix("testing.a", "testing.*", false), None);
        assert_eq!(unmatched_prefix("testing.*", "testing.*", false), Some(""));
    }

    #[test]
    fn maps_url_and_encodes_security_id_without_terminator() {
        unsafe {
            assert_eq!(
                CoInternetCreateSecurityManager(null_mut(), null_mut(), 0),
                E_INVALIDARG
            );
            let manager = create_manager();
            let mut fields = [0x58u8; 10];
            let zone = fields.as_mut_ptr().add(1).cast::<u32>();
            let count = zone.add(1);
            for (input, expected, label) in [
                (
                    "https://Example.invalid:8443/dir?x=1#y",
                    3,
                    "https:example.invalid",
                ),
                ("file:///C:/folder/entry", 0, "file:"),
                (r"C:\folder\entry", 0, "file:"),
                ("file://server.invalid/share/f", 3, "file:server.invalid"),
                ("file://server.invalid/C:/folder", 3, "file:server.invalid"),
                (
                    "ftp://ftp.example.invalid/path",
                    3,
                    "ftp:ftp.example.invalid",
                ),
                ("about:blank", 3, "about:blank"),
                ("res://mshtml.dll/blank.htm", 3, "res:mshtml.dll"),
                ("custom:abc/xyz", 3, "custom:abc/xyz"),
            ] {
                let url = strings::to_wide_z(input);
                let url = url.as_ptr() as u64;
                assert_eq!(
                    invoke(manager.0, 5, &[url, zone as u64, 0]),
                    S_OK,
                    "{input}"
                );
                assert_eq!(read_unaligned(zone), expected, "{input}");
                let mut id = [0x7eu8; 90];
                let size = label.len() + 4;
                let args = [url, id.as_mut_ptr().add(1) as u64, count as u64, 0];
                write_unaligned(count, size as u32 - 1);
                assert_eq!(invoke(manager.0, 6, &args), E_NOT_SUFFICIENT_BUFFER);
                assert_eq!(read_unaligned(count), size as u32 - 1);
                assert_eq!(id, [0x7e; 90]);
                write_unaligned(count, 80);
                assert_eq!(invoke(manager.0, 6, &args), S_OK, "{input}");
                assert_eq!(read_unaligned(count) as usize, size);
                assert_eq!(&id[1..size - 3], label.as_bytes());
                assert_eq!(&id[size - 3..size + 1], &expected.to_le_bytes());
                assert_eq!((id[0], id[size + 1]), (0x7e, 0x7e));
            }
            let relative = strings::to_wide_z("index.htm");
            assert_eq!(
                invoke(manager.0, 5, &[relative.as_ptr() as u64, zone as u64, 0]),
                INVALID_RELATIVE_URL
            );
            assert_eq!(read_unaligned(zone), URLZONE_INVALID);
            assert_eq!(invoke(manager.0, 5, &[0, zone as u64, 0]), E_INVALIDARG);
            assert_eq!(read_unaligned(zone), URLZONE_INVALID);
            assert_eq!((fields[0], fields[9]), (0x58, 0x58));
        }
    }

    #[test]
    fn security_comparison_uses_full_dns_names_and_rejects_ambiguous_or_marked_ids() {
        unsafe {
            let manager = create_manager();
            let id = |name: &str| {
                let url = strings::to_wide_z(name);
                let mut data = vec![0x34u8; MAX_SIZE_SECURITY_ID as usize + 1];
                let mut size = MAX_SIZE_SECURITY_ID;
                assert_eq!(
                    invoke(
                        manager.0,
                        6,
                        &[
                            url.as_ptr() as u64,
                            data.as_mut_ptr().add(1) as u64,
                            addr_of_mut!(size) as u64,
                            0
                        ]
                    ),
                    S_OK
                );
                data.truncate(size as usize + 1);
                data
            };
            let first = id("https://Sub.Example.invalid:8431/a");
            let left = &first[1..];
            let compare = |right: &[u8]| {
                CompareSecurityIds(
                    left.as_ptr(),
                    left.len() as u32,
                    right.as_ptr(),
                    right.len() as u32,
                    0,
                )
            };
            assert_eq!(compare(left), S_OK);
            assert_eq!(compare(&id("http://sub.example.invalid/b?q=x")[1..]), S_OK);
            assert_eq!(compare(&id("https://example.invalid/a")[1..]), S_FALSE);
            assert_eq!(
                compare(&id("https://other.example.invalid/a")[1..]),
                S_FALSE
            );
            for text in [
                "http:127.0.0.1",
                "https:0x7f.0x1",
                "ftp:host",
                "http:localhost",
                "http:sub.Example.invalid",
                "http:sub.example.invalid.",
                "https:sub..invalid",
                "http:sub.example.invalid:80",
                "http:sub%2eexample.invalid",
                "ftp:sub.example.invalid/",
                "https:sub.example.invalid\0",
                "https:sub.example.invalid\0marker",
                "http:xn--bcher-kva.example",
                "https:-host.invalid",
                "unknown:sub.example.invalid",
            ] {
                let mut right = text.as_bytes().to_vec();
                right.extend_from_slice(&3u32.to_le_bytes());
                assert_eq!(compare(&right), E_INVALIDARG, "{text:?}");
            }
            for zone in [0u32, 1, 2, 4, 0x10003, 0x80000003, u32::MAX] {
                let mut right = left.to_vec();
                right[left.len() - 4..].copy_from_slice(&zone.to_le_bytes());
                assert_eq!(compare(&right), E_INVALIDARG);
            }
            assert_eq!(compare(&left[..left.len() - 1]), E_INVALIDARG);
            assert_eq!(
                CompareSecurityIds(null(), 30, left.as_ptr(), left.len() as u32, 0),
                E_INVALIDARG
            );
            assert_eq!(
                CompareSecurityIds(
                    left.as_ptr(),
                    left.len() as u32,
                    left.as_ptr(),
                    left.len() as u32,
                    1
                ),
                E_INVALIDARG
            );
            assert_eq!(
                CompareSecurityIds(left.as_ptr(), u32::MAX, left.as_ptr(), left.len() as u32, 0),
                E_INVALIDARG
            );
        }
    }

    #[test]
    fn uri_zone_property_is_absent_and_remote_paths_never_infer_local_access() {
        unsafe {
            let manager = create_manager();
            let mut raw = [0x83u8; 6];
            let field = raw.as_mut_ptr().add(1).cast::<u32>();
            for text in [
                "file://server/C:/folder",
                "file://server.invalid/share",
                "file://127.0.0.1/C:/folder",
                "http://name/",
                "https://localhost/path",
                "https://[::1]/",
            ] {
                let url = strings::to_wide_z(text);
                let mut obj = null_mut();
                assert_eq!(CreateUri(url.as_ptr(), 0, 0, &mut obj), S_OK);
                let obj = OwnedComPtr(obj);
                assert_eq!(invoke(obj.0, 25, &[field as u64]), E_NOTIMPL);
                assert_eq!(read_unaligned(field), URLZONE_INVALID);
                assert_eq!(invoke(obj.0, 25, &[0]), E_INVALIDARG);
                assert_eq!(
                    invoke(obj.0, 6, &[URI_PROPERTY_ZONE as u64, field as u64]),
                    S_OK
                );
                assert_eq!(read_unaligned(field), 0);
                assert_eq!(invoke(obj.0, 26, &[field as u64]), S_OK);
                assert_eq!(read_unaligned(field) & (1 << URI_PROPERTY_ZONE), 0);
                let mut bstr = null_mut::<u16>();
                assert_eq!(
                    invoke(
                        obj.0,
                        3,
                        &[URI_PROPERTY_ZONE as u64, addr_of_mut!(bstr) as u64, 0]
                    ),
                    S_FALSE
                );
                assert!(!bstr.is_null());
                assert_eq!(SysStringLen(bstr), 0);
                SysFreeString(bstr);
                assert_eq!(
                    invoke(manager.0, 5, &[url.as_ptr() as u64, field as u64, 0]),
                    S_OK
                );
                assert_eq!(read_unaligned(field), URLZONE_INTERNET, "{text}");
                assert_eq!(
                    invoke(manager.0, 12, &[obj.0 as u64, field as u64, 0, 0, 0]),
                    S_OK
                );
                assert_eq!(read_unaligned(field), URLZONE_INTERNET, "{text}");
                assert_eq!((raw[0], raw[5]), (0x83, 0x83));
            }
            for text in [
                "file://name@/C:/folder",
                "file://:8000/C:/folder",
                "file:///C:/a\r\nb",
            ] {
                let url = strings::to_wide_z(text);
                assert_eq!(
                    invoke(manager.0, 5, &[url.as_ptr() as u64, field as u64, 0]),
                    E_INVALIDARG
                );
                assert_eq!(read_unaligned(field), URLZONE_INVALID);
                let mut value = 0x1234_5678u32;
                assert_eq!(
                    invoke(
                        manager.0,
                        7,
                        &[
                            url.as_ptr() as u64,
                            0x2101,
                            addr_of_mut!(value) as u64,
                            4,
                            0,
                            0,
                            1,
                            0
                        ]
                    ),
                    E_INVALIDARG
                );
                assert_eq!(value, 0x1234_5678);
            }
            let web = strings::to_wide_z("https://source.invalid/");
            let local = strings::to_wide_z("file:///C:/folder");
            assert_eq!(
                CoInternetIsFeatureZoneElevationEnabled(web.as_ptr(), local.as_ptr(), manager.0, 0),
                S_OK
            );
        }
    }

    #[test]
    fn iuri_security_identity_and_short_denial_policy() {
        unsafe {
            let manager = create_manager();
            let ex2 = OwnedComPtr::query(manager.0, &IID_IInternetSecurityManagerEx2).unwrap();
            assert_eq!(ex2.0, manager.0);
            let url = strings::to_wide_z("https://domain.invalid:8742/a/b");
            let mut obj = null_mut();
            assert_eq!(CreateUri(url.as_ptr(), 0, 0, &mut obj), S_OK);
            let mut zone = URLZONE_INVALID;
            let mut extra_flags = u32::MAX;
            assert_eq!(
                invoke(
                    ex2.0,
                    12,
                    &[
                        obj as u64,
                        addr_of_mut!(zone) as u64,
                        0,
                        0,
                        addr_of_mut!(extra_flags) as u64
                    ]
                ),
                S_OK
            );
            assert_eq!(zone, URLZONE_INTERNET);
            assert_eq!(extra_flags, u32::MAX);
            let mut id = [0u8; 64];
            let mut len = id.len() as u32;
            assert_eq!(
                invoke(
                    ex2.0,
                    14,
                    &[
                        obj as u64,
                        id.as_mut_ptr() as u64,
                        addr_of_mut!(len) as u64,
                        0
                    ]
                ),
                S_OK
            );
            assert_eq!(&id[..len as usize], b"https:domain.invalid\x03\0\0\0");
            assert_eq!(com_call_release(obj), 0);

            let mut raw = [0x5cu8; 6];
            let policy = raw.as_mut_ptr().add(1);
            let mut args = [url.as_ptr() as u64, 0x1401, policy as u64, 3, 0, 0, 1, 0];
            assert_eq!(invoke(manager.0, 7, &args), S_FALSE);
            assert_eq!(raw, [0x5c; 6]);
            args[3] = 4;
            assert_eq!(invoke(manager.0, 7, &args), S_FALSE);
            assert_eq!(raw, [0x5c, 3, 0, 0, 0, 0x5c]);
            args[1] = 0x1fff;
            assert_eq!(invoke(manager.0, 7, &args), E_FAIL);
            assert_eq!(raw, [0x5c, 3, 0, 0, 0, 0x5c]);
        }
    }

    #[repr(C)]
    struct Service {
        table: *const usize,
        refs: u32,
        owner: *mut c_void,
        seen: u32,
    }

    unsafe extern "win64" fn add(ptr: *mut Service) -> u32 {
        (*ptr).refs += 1;
        (*ptr).refs
    }
    unsafe extern "win64" fn release(ptr: *mut Service) -> u32 {
        (*ptr).refs -= 1;
        (*ptr).refs
    }
    unsafe extern "win64" fn find(
        ptr: *mut Service,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        if read_guid(iid) != Some(IID_IServiceProvider) {
            write_null_out(out);
            return E_NOINTERFACE;
        }
        add(ptr);
        write_unaligned(out, ptr.cast());
        S_OK
    }
    unsafe extern "win64" fn provide(
        ptr: *mut Service,
        service: *const Guid,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        if read_guid(service) != Some(IID_IInternetSecurityManager)
            || read_guid(iid) != Some(IID_IInternetSecurityManager)
        {
            write_null_out(out);
            return E_NOINTERFACE;
        }
        add(ptr);
        write_unaligned(out, ptr.cast());
        S_OK
    }
    unsafe extern "win64" fn map_custom(
        ptr: *mut Service,
        _url: LPCWSTR,
        out: *mut u32,
        flags: u32,
    ) -> HRESULT {
        (*ptr).seen += 1;
        if flags == 0 {
            return INET_E_DEFAULT_ACTION;
        }
        let hr = invoke((*ptr).owner, 3, &[0]);
        if hr < 0 || (*ptr).refs < 3 {
            return E_FAIL;
        }
        write_unaligned(out, 1007);
        S_OK
    }

    #[test]
    fn reentrant_site_replacement_keeps_guest_service_live_only_during_dispatch() {
        unsafe {
            let manager = create_manager();
            let methods = [
                find as *const () as usize,
                add as *const () as usize,
                release as *const () as usize,
                provide as *const () as usize,
                0,
                map_custom as *const () as usize,
            ];
            let mut service = Service {
                table: methods.as_ptr(),
                refs: 1,
                owner: manager.0,
                seen: 0,
            };
            let ptr = addr_of_mut!(service).cast::<c_void>();
            let mut active = null_mut::<c_void>();
            let get_args = [addr_of_mut!(active) as u64];
            assert_eq!(invoke(manager.0, 3, &[ptr as u64]), S_OK);
            assert_eq!(service.refs, 3);
            assert_eq!(invoke(manager.0, 4, &get_args), S_OK);
            assert_eq!(active, ptr);
            assert_eq!(com_call_release(active), 3);
            let url = strings::to_wide_z("https://domain.invalid/a");
            let mut zone = URLZONE_INVALID;
            let mut map_args = [url.as_ptr() as u64, addr_of_mut!(zone) as u64, 0];
            assert_eq!(invoke(manager.0, 5, &map_args), S_OK);
            assert_eq!(zone, URLZONE_INTERNET);
            map_args[2] = 1;
            assert_eq!(invoke(manager.0, 5, &map_args), S_OK);
            assert_eq!(zone, 1007);
            assert_eq!(service.seen, 2);
            assert_eq!(service.refs, 1);
            assert_eq!(invoke(manager.0, 4, &get_args), S_OK);
            assert!(active.is_null());
        }
    }
    unsafe extern "win64" fn extended_query(
        ptr: *mut Service,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        if matches!(
            read_guid(iid),
            Some(IID_IInternetSecurityManagerEx | IID_IInternetSecurityManagerEx2)
        ) {
            add(ptr);
            write_unaligned(out, ptr.cast());
            S_OK
        } else {
            find(ptr, iid, out)
        }
    }

    unsafe extern "win64" fn site_action(
        ptr: *mut Service,
        target: *mut c_void,
        action: u32,
        policy: *mut u32,
        size: u32,
        context: *const u8,
        length: u32,
        flags: u32,
        reserved: usize,
        out_flags: *mut u32,
    ) -> HRESULT {
        if target.is_null()
            || size != 4
            || length != 1
            || context.is_null()
            || *context != 0x49
            || flags != 1
            || reserved != 0
            || out_flags.is_null()
            || (*ptr).refs < 4
        {
            return E_INVALIDARG;
        }
        (*ptr).seen += 1;
        out_flags.write_unaligned(1);
        match action {
            1 => {
                policy.write_unaligned(0);
                S_OK
            }
            2 => {
                policy.write_unaligned(0);
                E_ABORT
            }
            3 => {
                policy.write_unaligned(0);
                INET_E_DEFAULT_ACTION
            }
            4 => S_OK,
            7 => {
                policy.write_unaligned(0xffff_fff0);
                S_OK
            }
            8 => {
                policy.write_unaligned(0);
                out_flags.write_unaligned(2);
                S_OK
            }
            5 => {
                policy.write_unaligned(3);
                S_OK
            }
            6 => {
                if invoke((*ptr).owner, 3, &[0]) != S_OK || (*ptr).refs < 4 {
                    return E_FAIL;
                }
                policy.write_unaligned(3);
                S_FALSE
            }
            _ => E_FAIL,
        }
    }

    #[test]
    fn extended_actions_require_explicit_site_decisions_and_preserve_failed_outputs() {
        unsafe {
            let manager = create_manager();
            let mut methods = [0usize; 16];
            methods[0] = extended_query as *const () as usize;
            methods[1] = add as *const () as usize;
            methods[2] = release as *const () as usize;
            methods[3] = provide as *const () as usize;
            methods[11] = site_action as *const () as usize;
            methods[13] = site_action as *const () as usize;
            let mut site = Service {
                table: methods.as_ptr(),
                refs: 1,
                owner: manager.0,
                seen: 0,
            };
            let text = strings::to_wide_z("https://offline.invalid/");
            let mut uri = null_mut();
            assert_eq!(CreateUri(text.as_ptr(), 0, 0, &mut uri), S_OK);
            let uri = OwnedComPtr(uri);
            let mut bytes = [0x5fu8; 11];
            let policy = bytes.as_mut_ptr().add(1).cast::<u32>();
            let flags = bytes.as_mut_ptr().add(6).cast::<u32>();
            let context = [0x49u8];
            for (slot, target) in [(11, text.as_ptr() as u64), (13, uri.0 as u64)] {
                let mut args = [
                    target,
                    1,
                    policy as u64,
                    4,
                    context.as_ptr() as u64,
                    1,
                    1,
                    0,
                    flags as u64,
                ];
                assert_eq!(invoke(manager.0, slot, &args), E_NOTIMPL);
                assert_eq!(invoke(manager.0, 3, &[addr_of_mut!(site) as u64]), S_OK);
                assert_eq!(site.refs, 3);
                args[7] = 1;
                assert_eq!(invoke(manager.0, slot, &args), E_INVALIDARG);
                args[7] = 0;
                args[3] = 8;
                assert_eq!(invoke(manager.0, slot, &args), E_NOTIMPL);
                args[3] = 4;
                for (action, hr) in [
                    (1, S_OK),
                    (2, E_ABORT),
                    (3, E_NOTIMPL),
                    (4, E_FAIL),
                    (5, E_FAIL),
                    (7, E_FAIL),
                    (8, E_FAIL),
                    (6, S_FALSE),
                ] {
                    args[1] = action;
                    bytes.fill(0x5f);
                    assert_eq!(invoke(manager.0, slot, &args), hr);
                    if hr < 0 {
                        assert_eq!(bytes, [0x5f; 11]);
                    } else {
                        assert_eq!(policy.read_unaligned(), if hr == S_OK { 0 } else { 3 });
                        assert_eq!(flags.read_unaligned(), 1);
                        assert_eq!((bytes[0], bytes[5], bytes[10]), (0x5f, 0x5f, 0x5f));
                    }
                }
                assert_eq!(site.refs, 1);
            }
            assert_eq!(site.seen, 16);
        }
    }

    #[test]
    fn absent_zone_enumerators_and_custom_policy_fail_without_owned_outputs() {
        unsafe {
            let manager = create_manager();
            let mut out = manager.0;
            let mut len = 0xccccccccu32;
            let mut ptr = addr_of_mut!(out) as u64;
            assert_eq!(invoke(manager.0, 9, &[3, 0, 0]), E_NOTIMPL);
            assert_eq!(invoke(manager.0, 10, &[3, 0, 0]), E_POINTER);
            assert_eq!(invoke(manager.0, 10, &[3, ptr, 0]), E_NOTIMPL);
            assert!(out.is_null());
            out = manager.0;
            ptr = addr_of_mut!(out) as u64;
            assert_eq!(
                invoke(
                    manager.0,
                    15,
                    &[0, 0, ptr, addr_of_mut!(len) as u64, 0, 0, 0]
                ),
                E_NOTIMPL
            );
            assert!(out.is_null());
            assert_eq!(len, 0);
        }
    }
}
