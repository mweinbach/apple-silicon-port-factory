// Software distribution contracts from Wine 12.0-rc2 dlls/urlmon/axinstall.c
// (Copyright 2012 Jacek Caban), umon.c (Copyright 1999 Ulrich Czekalla,
// 2002 Huw D M Davies, 2005 Jacek Caban), urlmon_main.c (Copyright 2000
// Patrik Stridvall) and include/{urlmon,wtypes}.idl. LGPL-2.1-or-later.
// See THIRD_PARTY_NOTICES.md. Additional ABI definitions from the Windows
// SDK urlmon.h, docobj.h and objbase.h.
//
// The guest can record which update notifications it has already displayed.
// That information is separate from installation, CDF content, and a package
// inventory. No installer, remote download or browser UI is started here.

mod active;

use super::*;
use std::collections::HashMap;
use std::ptr::{addr_of, null_mut, read_unaligned, write_unaligned};

const E_ACCESSDENIED: HRESULT = 0x8007_0005u32 as HRESULT;
const CS_E_PACKAGE_NOTFOUND: HRESULT = 0x8004_0164u32 as HRESULT;
const CLSID_NULL: Guid = Guid::from_bytes([0; 16]);

#[derive(Clone, Copy)]
struct Advertisement {
    state: u32,
    version_ms: u32,
    version_ls: u32,
}

static ADVERTISEMENTS: LazyLock<Mutex<HashMap<String, Advertisement>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

// https://learn.microsoft.com/windows/win32/api/urlmon/ns-urlmon-softdistinfo
#[repr(C)]
pub struct SOFTDISTINFO {
    size: u32,
    flags: u32,
    state: u32,
    title: LPWSTR,
    description: LPWSTR,
    href: LPWSTR,
    installed_ms: u32,
    installed_ls: u32,
    update_ms: u32,
    update_ls: u32,
    advertised_ms: u32,
    advertised_ls: u32,
    reserved: u32,
}

const _: () = {
    assert!(std::mem::size_of::<SOFTDISTINFO>() == 72);
    assert!(std::mem::offset_of!(SOFTDISTINFO, title) == 16);
    assert!(std::mem::offset_of!(SOFTDISTINFO, advertised_ms) == 56);
    assert!(std::mem::offset_of!(SOFTDISTINFO, reserved) == 64);
};

unsafe fn unit_key(unit: LPCWSTR) -> Option<String> {
    let key = strings::read_wide_z_opt(unit, strings::DEFAULT_MAX_STR_LEN)?;
    if key.is_empty()
        || key.contains(char::is_control)
        || key.encode_utf16().count() >= strings::DEFAULT_MAX_STR_LEN
    {
        return None;
    }
    Some(key)
}

pub unsafe extern "win64" fn SetSoftwareUpdateAdvertisementState(
    unit: LPCWSTR,
    state: u32,
    version_ms: u32,
    version_ls: u32,
) -> HRESULT {
    // SOFTDIST_ADSTATE_NONE through SOFTDIST_ADSTATE_INSTALLED.
    if state > 3 {
        return E_INVALIDARG;
    }
    let Some(key) = unit_key(unit) else {
        return E_INVALIDARG;
    };
    let mut records = ADVERTISEMENTS.lock().unwrap_or_else(|e| e.into_inner());
    if !records.contains_key(&key) && records.try_reserve(1).is_err() {
        return E_OUTOFMEMORY;
    }
    records.insert(
        key,
        Advertisement {
            state,
            version_ms,
            version_ls,
        },
    );
    S_OK
}

pub unsafe extern "win64" fn GetSoftwareUpdateInfo(
    unit: LPCWSTR,
    out: *mut SOFTDISTINFO,
) -> HRESULT {
    if out.is_null()
        || read_unaligned(addr_of!((*out).size)) as usize != std::mem::size_of::<SOFTDISTINFO>()
        || read_unaligned(addr_of!((*out).reserved)) != 0
    {
        return E_INVALIDARG;
    }
    let Some(key) = unit_key(unit) else {
        return E_INVALIDARG;
    };
    let record = ADVERTISEMENTS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&key)
        .copied();
    let installed = match active::unit_guid(&key).map(active::component) {
        Some(Ok(active::Component::Installed(version))) => version,
        Some(Err(error)) => return error,
        _ => None,
    };
    if record.is_none() && installed.is_none() {
        // No known distribution unit. Wine also returns E_FAIL and leaves
        // the caller's structure alone in the absence of a provider.
        return E_FAIL;
    }
    let record = record.unwrap_or(Advertisement {
        state: 0,
        version_ms: 0,
        version_ls: 0,
    });
    let (installed_ms, installed_ls) = installed.unwrap_or_default();
    write_unaligned(
        out,
        SOFTDISTINFO {
            size: std::mem::size_of::<SOFTDISTINFO>() as u32,
            flags: 0,
            state: record.state,
            title: null_mut(),
            description: null_mut(),
            href: null_mut(),
            installed_ms,
            installed_ls,
            update_ms: 0,
            update_ls: 0,
            advertised_ms: record.version_ms,
            advertised_ls: record.version_ls,
            reserved: 0,
        },
    );
    S_OK
}

// https://learn.microsoft.com/previous-versions/windows/internet-explorer/ie-developer/platform-apis/cc197030(v=vs.85)
pub unsafe extern "win64" fn IEInstallScope(scope: *mut u32) -> HRESULT {
    if scope.is_null() {
        return E_POINTER;
    }
    // INSTALL_SCOPE_INVALID. No ActiveX installer is active in the runtime.
    write_unaligned(scope, 0);
    E_FAIL
}

unsafe fn install_location(url: LPCWSTR) -> HRESULT {
    if url.is_null() {
        return E_INVALIDARG;
    }
    let text = strings::from_wide(url);
    let Ok(uri) = ParsedUri::parse(&text, 0) else {
        return INET_E_INVALID_URL;
    };
    if uri.user_info.is_some() || text.contains(char::is_control) {
        return INET_E_INVALID_URL;
    }
    match uri.scheme {
        URL_SCHEME_HTTP | URL_SCHEME_HTTPS
            if uri.host.as_deref().is_some_and(|h| !h.is_empty()) => {}
        URL_SCHEME_FILE if local_file_path(&uri).is_ok() => {}
        _ => return INET_E_INVALID_URL,
    }
    // FEATURE_RESTRICT_ACTIVEXINSTALL and an explicit URL action denial
    // are independent of the local installer's availability. Evaluate
    // those first. A missing policy grants no right to execute code.
    if CoInternetIsFeatureEnabled(10, 2) == S_OK {
        return E_ACCESSDENIED;
    }
    if let Ok(zone) = security::map_zone(&uri) {
        // URLACTION_DOWNLOAD_UNSIGNED_ACTIVEX. No publisher is verified
        // before binding, so a signed-code exception cannot be assumed.
        if matches!(zones::action_policy(zone, 0x1004, 0), Ok(value) if value & 0xf == 3) {
            return E_ACCESSDENIED;
        }
    }
    media::INET_E_CODE_INSTALL_SUPPRESSED
}

pub unsafe extern "win64" fn AsyncInstallDistributionUnit(
    _unit: LPCWSTR,
    _kind: LPCWSTR,
    _ext: LPCWSTR,
    _version_ms: u32,
    _version_ls: u32,
    url: LPCWSTR,
    _context: *mut c_void,
    reserved: *mut c_void,
    flags: u32,
) -> HRESULT {
    if !reserved.is_null() || flags != 0 {
        return E_INVALIDARG;
    }
    // There is no code installer in the offline provider. Suppression
    // happens before creating a binding, executing code, or reporting a
    // successful asynchronous installation.
    install_location(url)
}

// uCLSSPEC starts with a DWORD TYSPEC followed by a pointer-aligned union.
unsafe fn valid_spec(spec: *const c_void) -> bool {
    !spec.is_null() && read_unaligned(spec.cast::<u32>()) <= 6
}

pub unsafe extern "win64" fn FaultInIEFeature(
    _owner: HWND,
    spec: *const c_void,
    query: *mut c_void,
    flags: u32,
) -> HRESULT {
    if !valid_spec(spec) || flags & !7 != 0 {
        return E_INVALIDARG;
    }
    active::feature(spec, query, flags)
}

// https://learn.microsoft.com/windows/win32/api/objbase/nf-objbase-coinstall
pub unsafe extern "win64" fn CoInstall(
    context: *mut c_void,
    flags: u32,
    spec: *const c_void,
    query: *const c_void,
    code_base: LPWSTR,
) -> HRESULT {
    if !context.is_null() || flags != 0 || !code_base.is_null() || spec.is_null() || query.is_null()
    {
        return E_INVALIDARG;
    }
    if spec.cast::<u32>().read_unaligned() != 0 {
        return CS_E_PACKAGE_NOTFOUND;
    }
    let clsctx = query.cast::<u32>().read_unaligned();
    let class = spec.cast::<u8>().add(8).cast::<Guid>().read_unaligned();
    if clsctx == 0 || class == CLSID_NULL {
        return E_INVALIDARG;
    }
    // No download or activation. A class already available through a
    // live guest class factory requires no additional installation. A
    // registry entry by itself is not evidence of an available server.
    let Some(factory) = crate::misc::ole32::find_registered_class_object(&class.to_bytes(), clsctx)
    else {
        return CS_E_PACKAGE_NOTFOUND;
    };
    let requested = active::query_version(query);
    if requested != (0, 0) {
        match active::component(class) {
            Ok(active::Component::Installed(Some(found))) if found >= requested => (),
            Err(error) => return error,
            _ => return CS_E_PACKAGE_NOTFOUND,
        }
    }
    match factory.query_interface(&IID_IClassFactory) {
        Ok(_) => S_OK,
        Err(error) => error,
    }
}

// Windows SDK urlmon.h: GetComponentIDFromCLSSPEC(uCLSSPEC*, LPSTR*)
pub unsafe extern "win64" fn GetComponentIDFromCLSSPEC(
    spec: *const c_void,
    out: *mut LPSTR,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_unaligned(out, null_mut());
    if !valid_spec(spec) {
        return E_INVALIDARG;
    }
    let id = match active::spec_class(spec) {
        Ok(Some(id)) if id != CLSID_NULL => id,
        Ok(Some(_)) => return E_INVALIDARG,
        Ok(None) => return S_FALSE,
        Err(hr) => return hr,
    };
    let name = match active::component_id(id) {
        Ok(Some(text)) => text,
        Ok(None) => return S_FALSE,
        Err(hr) => return hr,
    };
    let units = strings::to_wide(&name);
    let Ok((bytes, _)) = crate::kernel32::string::wide_to_mb(0, 0, &units, None) else {
        return E_FAIL;
    };
    let mem = CoTaskMemAlloc(bytes.len() + 1).cast::<u8>();
    if mem.is_null() {
        return E_OUTOFMEMORY;
    }
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), mem, bytes.len());
    write_unaligned(mem.add(bytes.len()), 0u8);
    write_unaligned(out, mem);
    S_OK
}

// Wine 12.0-rc2 include/objidl.idl (IUrlMon::AsyncGetClassBits) and urlmon.spec.
pub unsafe extern "win64" fn AsyncGetClassBits(
    rclsid: *const Guid,
    psz_type: LPCWSTR,
    psz_ext: LPCWSTR,
    version_ms: u32,
    version_ls: u32,
    code_base: LPCWSTR,
    pbc: *mut c_void,
    clsctx: u32,
    riid: *const Guid,
    _flags: u32,
) -> HRESULT {
    let Some(iid) = read_guid(riid) else {
        return E_INVALIDARG;
    };
    let mut class = read_guid(rclsid).unwrap_or(CLSID_NULL);
    if class == CLSID_NULL {
        if psz_type.is_null() && psz_ext.is_null() {
            return E_INVALIDARG;
        }
        let mut resolved = CLSID_NULL;
        let hr = GetClassFileOrMime(pbc, psz_ext, std::ptr::null(), 0, psz_type, 0, &mut resolved);
        if hr == S_OK {
            class = resolved;
        } else if hr == E_INVALIDARG {
            return E_INVALIDARG;
        }
    }
    if class != CLSID_NULL && clsctx != 0 {
        if let Some(factory) =
            crate::misc::ole32::find_registered_class_object(&class.to_bytes(), clsctx)
        {
            let version_ok = if (version_ms, version_ls) == (0, 0) {
                true
            } else {
                match active::component(class) {
                    Ok(active::Component::Installed(Some(found))) => {
                        found >= (version_ms, version_ls)
                    }
                    Err(error) => return error,
                    _ => false,
                }
            };
            if version_ok {
                return match factory.query_interface(&iid) {
                    Ok(_) => S_OK,
                    Err(error) => error,
                };
            }
        }
    }
    if code_base.is_null() {
        return CS_E_PACKAGE_NOTFOUND;
    }
    install_location(code_base)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null;

    #[test]
    fn advertisement_readback_does_not_imply_installation() {
        unsafe {
            let unit = strings::to_wide_z("OfflineDistributionUnitTest");
            let mut bytes = [0xadu8; 74];
            let out = bytes.as_mut_ptr().add(1).cast::<SOFTDISTINFO>();
            let words = out.cast::<u32>();
            write_unaligned(words, 71);
            assert_eq!(GetSoftwareUpdateInfo(unit.as_ptr(), out), E_INVALIDARG);
            write_unaligned(words, 72);
            assert_eq!(GetSoftwareUpdateInfo(unit.as_ptr(), out), E_INVALIDARG);
            write_unaligned(words.add(16), 0);
            let before = bytes;
            assert_eq!(GetSoftwareUpdateInfo(unit.as_ptr(), out), E_FAIL);
            assert_eq!(bytes, before);
            assert_eq!(
                SetSoftwareUpdateAdvertisementState(unit.as_ptr(), 3, 0x12340003, 0x98760001),
                S_OK
            );
            assert_eq!(
                SetSoftwareUpdateAdvertisementState(unit.as_ptr(), 4, 1, 2),
                E_INVALIDARG
            );
            assert_eq!(GetSoftwareUpdateInfo(unit.as_ptr(), out), S_OK);
            let result = read_unaligned(out);
            assert_eq!(result.state, 3);
            assert_eq!(
                (result.advertised_ms, result.advertised_ls),
                (0x12340003, 0x98760001)
            );
            assert_eq!((result.installed_ms, result.update_ms), (0, 0));
            assert!(
                result.title.is_null() && result.description.is_null() && result.href.is_null()
            );
            assert_eq!((bytes[0], bytes[73]), (0xad, 0xad));
            assert_eq!(
                SetSoftwareUpdateAdvertisementState(unit.as_ptr(), 0, 7, 8),
                S_OK
            );
            assert_eq!(GetSoftwareUpdateInfo(unit.as_ptr(), out), S_OK);
            assert_eq!(read_unaligned(words.add(2)), 0);
            assert_eq!(read_unaligned(words.add(14)), 7);
            assert_eq!(read_unaligned(words.add(15)), 8);
            ADVERTISEMENTS
                .lock()
                .unwrap()
                .remove("OfflineDistributionUnitTest");
        }
    }

    #[test]
    fn installations_fail_before_any_guest_binding() {
        unsafe {
            let call = |url, reserved| {
                AsyncInstallDistributionUnit(
                    null(),
                    null(),
                    null(),
                    0,
                    0,
                    url,
                    null_mut(),
                    reserved,
                    0,
                )
            };
            let url = strings::to_wide_z("https://site.invalid/pkg.cab");
            assert_eq!(call(null(), null_mut()), E_INVALIDARG);
            assert_eq!(call(url.as_ptr(), std::ptr::dangling_mut()), E_INVALIDARG);
            assert_eq!(
                call(url.as_ptr(), null_mut()),
                media::INET_E_CODE_INSTALL_SUPPRESSED
            );
            for invalid in [
                "relative",
                "file://server/share/remote",
                "https://u@site.invalid/x",
            ] {
                assert_eq!(
                    call(strings::to_wide_z(invalid).as_ptr(), null_mut()),
                    INET_E_INVALID_URL
                );
            }
            let mut odd = [0xabu8; 42];
            let word = odd.as_mut_ptr().add(1).cast::<u32>();
            assert_eq!(IEInstallScope(word), E_FAIL);
            assert_eq!(read_unaligned(word), 0);
            assert_eq!((odd[0], odd[41]), (0xab, 0xab));
            assert_eq!(
                FaultInIEFeature(null_mut(), word.cast(), null_mut(), 2),
                S_FALSE
            );
            write_unaligned(word, 7);
            assert_eq!(
                FaultInIEFeature(null_mut(), word.cast(), null_mut(), 2),
                E_INVALIDARG
            );
            assert_eq!(
                CoInstall(null_mut(), 0, word.cast(), null(), null_mut()),
                E_INVALIDARG
            );
        }
    }

    #[test]
    fn component_id_and_async_get_class_bits_use_local_registry_and_policy() {
        let id = guid("2c541f4e-9269-4bc5-88c1-3f93684b9d12");
        let reg = format!(r"Software\Microsoft\Active Setup\Installed Components\{id:?}");
        let key = strings::to_wide_z(&reg);
        let comp_field = strings::to_wide_z("ComponentID");
        let comp_val = strings::to_wide_z("PortTestComponent");
        unsafe {
            let mut odd_spec = [0x33u8; 42];
            let spec = odd_spec.as_mut_ptr().add(1);
            spec.cast::<u32>().write_unaligned(0); // TYSPEC_CLSID
            spec.add(8).cast::<Guid>().write_unaligned(id);

            let mut odd_out = [0x77u8; 16];
            let out_ptr = odd_out.as_mut_ptr().add(1).cast::<LPSTR>();
            assert_eq!(GetComponentIDFromCLSSPEC(spec.cast(), null_mut()), E_POINTER);
            assert_eq!(GetComponentIDFromCLSSPEC(null(), out_ptr), E_INVALIDARG);
            assert!(read_unaligned(out_ptr).is_null());
            assert_eq!(GetComponentIDFromCLSSPEC(spec.cast(), out_ptr), S_FALSE);

            assert_eq!(
                crate::advapi32::RegSetKeyValueW(
                    zones::HKLM,
                    key.as_ptr(),
                    comp_field.as_ptr(),
                    1,
                    comp_val.as_ptr().cast(),
                    (comp_val.len() * 2) as u32
                ),
                0
            );
            assert_eq!(GetComponentIDFromCLSSPEC(spec.cast(), out_ptr), S_OK);
            let allocated = read_unaligned(out_ptr);
            assert!(!allocated.is_null());
            assert_eq!(strings::from_ansi(allocated), "PortTestComponent");
            crate::misc::ole32::CoTaskMemFree(allocated.cast());
            assert_eq!((odd_out[0], odd_out[9]), (0x77, 0x77));

            // AsyncGetClassBits validates args, rejects downloads offline, and checks URLs.
            let url = strings::to_wide_z("https://site.invalid/control.cab");
            let bad_url = strings::to_wide_z("not-a-url");
            assert_eq!(
                AsyncGetClassBits(
                    &id,
                    null(),
                    null(),
                    0,
                    0,
                    url.as_ptr(),
                    null_mut(),
                    1,
                    null(),
                    0
                ),
                E_INVALIDARG
            );
            assert_eq!(
                AsyncGetClassBits(
                    null(),
                    null(),
                    null(),
                    0,
                    0,
                    url.as_ptr(),
                    null_mut(),
                    1,
                    &IID_IClassFactory,
                    0
                ),
                E_INVALIDARG
            );
            assert_eq!(
                AsyncGetClassBits(
                    &id,
                    null(),
                    null(),
                    0,
                    0,
                    null(),
                    null_mut(),
                    1,
                    &IID_IClassFactory,
                    0
                ),
                CS_E_PACKAGE_NOTFOUND
            );
            assert_eq!(
                AsyncGetClassBits(
                    &id,
                    null(),
                    null(),
                    0,
                    0,
                    bad_url.as_ptr(),
                    null_mut(),
                    1,
                    &IID_IClassFactory,
                    0
                ),
                INET_E_INVALID_URL
            );
            assert_eq!(
                AsyncGetClassBits(
                    &id,
                    null(),
                    null(),
                    0,
                    0,
                    url.as_ptr(),
                    null_mut(),
                    1,
                    &IID_IClassFactory,
                    0
                ),
                media::INET_E_CODE_INSTALL_SUPPRESSED
            );

            assert_eq!(
                crate::advapi32::RegDeleteKeyValueW(zones::HKLM, key.as_ptr(), comp_field.as_ptr()),
                0
            );
            assert_eq!(crate::advapi32::RegDeleteKeyW(zones::HKLM, key.as_ptr()), 0);
        }
    }
}
