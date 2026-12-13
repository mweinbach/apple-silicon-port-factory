// Adapted for the guest registry and native Win64 ABI from Wine 12.0-rc2,
// dlls/urlmon/internet.c (Copyright 2005 Jacek Caban, 2011 Thomas Mullaly)
// and dlls/urlmon/sec_mgr.c (Copyright 2004 Huw D M Davies, 2004 Jacek Caban,
// 2009 Detlef Riekenberg, 2011 Thomas Mullaly). LGPL-2.1-or-later.
// See LICENSE-LGPL-2.1 and THIRD_PARTY_NOTICES.md.

use super::*;

use super::zones::{HKCU, HKLM};
const FEATURE_ON_PROCESS: u32 = 2;
const FEATURE_ZONE_ELEVATION: u32 = 1;
const FEATURE_MIME_SNIFFING: u32 = 3;
const FEATURE_WINDOW_RESTRICTIONS: u32 = 4;

// Indexed by INTERNETFEATURELIST. A successful process override takes
// precedence over both the cached registry value and the built-in default.
const FEATURES: [(&str, bool); 28] = [
    ("FEATURE_OBJECT_CACHING", true),
    ("FEATURE_ZONE_ELEVATION", false),
    ("FEATURE_MIME_HANDLING", false),
    ("FEATURE_MIME_SNIFFING", false),
    ("FEATURE_WINDOW_RESTRICTIONS", false),
    ("FEATURE_WEBOC_POPUPMANAGEMENT", false),
    ("FEATURE_BEHAVIORS", true),
    ("FEATURE_DISABLE_MK_PROTOCOL", true),
    ("FEATURE_LOCALMACHINE_LOCKDOWN", false),
    ("FEATURE_SECURITYBAND", false),
    ("FEATURE_RESTRICT_ACTIVEXINSTALL", false),
    ("FEATURE_VALIDATE_NAVIGATE_URL", false),
    ("FEATURE_RESTRICT_FILEDOWNLOAD", false),
    ("FEATURE_ADDON_MANAGEMENT", false),
    ("FEATURE_PROTOCOL_LOCKDOWN", false),
    ("FEATURE_HTTP_USERNAME_PASSWORD_DISABLE", false),
    ("FEATURE_SAFE_BINDTOOBJECT", false),
    ("FEATURE_UNC_SAVEDFILECHECK", false),
    ("FEATURE_GET_URL_DOM_FILEPATH_UNENCODED", true),
    ("FEATURE_TABBED_BROWSING", false),
    ("FEATURE_SSLUX", false),
    ("FEATURE_DISABLE_NAVIGATION_SOUNDS", false),
    ("FEATURE_DISABLE_LEGACY_COMPRESSION", true),
    ("FEATURE_FORCE_ADDR_AND_STATUS", false),
    ("FEATURE_XMLHTTP", true),
    ("FEATURE_DISABLE_TELNET_PROTOCOL", false),
    ("FEATURE_FEEDS", false),
    ("FEATURE_BLOCK_INPUT_PROMPTS", false),
];

static FEATURE_FLAGS: Mutex<[Option<bool>; FEATURES.len()]> = Mutex::new([None; FEATURES.len()]);

fn registry_dword(root: HANDLE, key: &str, name: &str) -> Option<u32> {
    zones::dword(root, key, name).ok().flatten()
}

fn load_feature(name: &str, default: bool) -> bool {
    let key = format!(r"Software\Microsoft\Internet Explorer\Main\FeatureControl\{name}");
    let module = crate::try_loader().and_then(|loader| loader.module_path(None));
    let exe = module.as_deref().and_then(|p| p.rsplit(['\\', '/']).next());
    for root in [HKCU, HKLM] {
        let value = exe
            .and_then(|process| registry_dword(root, &key, process))
            .or_else(|| registry_dword(root, &key, "*"));
        if let Some(dword) = value {
            return dword == 1;
        }
    }
    default
}

// Zone mappings and action policies are read through the guest registry on
// every query. IEHarden is the only ZoneMap entry we retain between calls.
static ESC: Mutex<Option<bool>> = Mutex::new(None);

pub(in crate::misc) unsafe extern "win64" fn IsInternetESCEnabledLocal() -> BOOL {
    let mut cached = ESC.lock().unwrap_or_else(|e| e.into_inner());
    *cached
        .get_or_insert_with(|| registry_dword(HKCU, zones::ZONE_MAP, "IEHarden").unwrap_or(0) != 0)
        as BOOL
}

pub(super) unsafe extern "win64" fn flush_zones_cache() {
    // Do not invalidate feature overrides made by CoInternetSetFeatureEnabled.
    *ESC.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

pub unsafe extern "win64" fn CoInternetIsFeatureEnabled(feature: u32, flags: u32) -> HRESULT {
    let index = feature as usize;
    let Some(&(name, default)) = FEATURES.get(index) else {
        return E_FAIL;
    };
    if flags != FEATURE_ON_PROCESS {
        log::warn!("CoInternetIsFeatureEnabled only queries process features, flags {flags:#x}");
        return E_NOTIMPL;
    }
    let enabled = if let Some(cached) = {
        let cache = FEATURE_FLAGS.lock().unwrap_or_else(|e| e.into_inner());
        cache[index]
    } {
        cached
    } else {
        let initial = load_feature(name, default);
        let mut cache = FEATURE_FLAGS.lock().unwrap_or_else(|e| e.into_inner());
        *cache[index].get_or_insert(initial)
    };
    if enabled {
        S_OK
    } else {
        S_FALSE
    }
}

pub unsafe extern "win64" fn CoInternetSetFeatureEnabled(
    feature: u32,
    flags: u32,
    enable: BOOL,
) -> HRESULT {
    let index = feature as usize;
    if index >= FEATURES.len() {
        return E_FAIL;
    }
    if flags != FEATURE_ON_PROCESS {
        // Thread and registry changes are not implemented. Never report
        // that these succeeded or silently turn them into process changes.
        log::warn!("CoInternetSetFeatureEnabled only sets process features, flags {flags:#x}");
        return E_NOTIMPL;
    }
    FEATURE_FLAGS.lock().unwrap_or_else(|e| e.into_inner())[index] = Some(enable != FALSE);
    S_OK
}

unsafe fn feature_policy(
    feature: u32,
    flags: u32,
    url: LPCWSTR,
    manager: *mut c_void,
    zone_elevation_query: bool,
) -> HRESULT {
    if manager.is_null() || url.is_null() {
        return CoInternetIsFeatureEnabled(feature, flags);
    }
    let action = match feature {
        FEATURE_MIME_SNIFFING => 0x2100,
        FEATURE_ZONE_ELEVATION => 0x2101,
        FEATURE_WINDOW_RESTRICTIONS => 0x2102,
        _ => return CoInternetIsFeatureEnabled(feature, flags),
    };
    match flags {
        // GET_FEATURE_FROM_THREAD and the thread-specific zone requests.
        1 | 8 | 16 | 32 | 64 | 128 => {
            log::warn!("URLMON has no thread-specific URL feature store for flags {flags:#x}");
            return E_NOTIMPL;
        }
        FEATURE_ON_PROCESS => {
            let result = CoInternetIsFeatureEnabled(feature, flags);
            if result != S_OK {
                return result;
            }
        }
        _ => {}
    }

    // Query the guest's manager with PUAF_NOUI. The feature stays enabled
    // unless ProcessUrlAction explicitly returns URLPOLICY_ALLOW.
    let mut policy = 3u32; // URLPOLICY_DISALLOW
    let args = [
        url as u64,
        action,
        std::ptr::addr_of_mut!(policy) as u64,
        4,
        0,
        0,
        1,
        0,
    ];
    let Some(result) = com_call_slot(manager, 7, &args) else {
        log::warn!("URLMON could not dispatch the full ProcessUrlAction callback");
        return E_NOTIMPL;
    };
    let hr = result as HRESULT;
    if policy == 0 && (hr == S_OK || (zone_elevation_query && hr >= 0)) {
        S_FALSE
    } else {
        S_OK
    }
}

pub unsafe extern "win64" fn CoInternetIsFeatureEnabledForUrl(
    feature: u32,
    flags: u32,
    url: LPCWSTR,
    security_manager: *mut c_void,
) -> HRESULT {
    feature_policy(feature, flags, url, security_manager, false)
}

pub unsafe extern "win64" fn CoInternetIsFeatureZoneElevationEnabled(
    _from: LPCWSTR,
    to: LPCWSTR,
    manager: *mut c_void,
    flags: u32,
) -> HRESULT {
    feature_policy(FEATURE_ZONE_ELEVATION, flags, to, manager, true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};

    #[test]
    fn flushing_discards_the_cached_zone_map_value() {
        unsafe {
            let actual = IsInternetESCEnabledLocal();
            *ESC.lock().unwrap() = Some(actual == 0);
            assert_ne!(IsInternetESCEnabledLocal(), actual);
            flush_zones_cache();
            assert_eq!(IsInternetESCEnabledLocal(), actual);
        }
    }

    #[repr(C)]
    struct GuestManager {
        vtbl: *const usize,
        result: HRESULT,
        policy: u32,
        actions: Vec<u32>,
    }

    unsafe extern "win64" fn evaluate(
        this: *mut GuestManager,
        url: LPCWSTR,
        action: u32,
        policy: *mut u32,
        size: u32,
        context: *const u8,
        count: u32,
        flags: u32,
        reserved: u32,
    ) -> HRESULT {
        if !url.is_null()
            && size == 4
            && context.is_null()
            && count == 0
            && flags == 1
            && reserved == 0
            && !policy.is_null()
            && policy.read_unaligned() == 3
        {
            (*this).actions.push(action);
            policy.write_unaligned((*this).policy);
        }
        (*this).result
    }

    #[test]
    fn guest_manager_receives_action_and_ninth_slot() {
        unsafe {
            let mut slots = [0usize; 8];
            slots[7] = evaluate as *const () as usize;
            let mut state = GuestManager {
                vtbl: slots.as_ptr(),
                result: S_OK,
                policy: 0,
                actions: vec![],
            };
            let manager = std::ptr::addr_of_mut!(state).cast();
            let url = strings::to_wide_z("https://policy.invalid/");
            for (feature, action) in [
                (FEATURE_MIME_SNIFFING, 0x2100),
                (FEATURE_ZONE_ELEVATION, 0x2101),
                (FEATURE_WINDOW_RESTRICTIONS, 0x2102),
            ] {
                assert_eq!(
                    CoInternetIsFeatureEnabledForUrl(feature, 4, url.as_ptr(), manager),
                    S_FALSE
                );
                assert_eq!(state.actions.pop(), Some(action));
            }
            state.result = S_FALSE;
            assert_eq!(
                CoInternetIsFeatureEnabledForUrl(FEATURE_ZONE_ELEVATION, 4, url.as_ptr(), manager),
                S_OK
            );
            assert_eq!(
                CoInternetIsFeatureZoneElevationEnabled(null(), url.as_ptr(), manager, 4),
                S_FALSE
            );
            state.result = E_FAIL;
            assert_eq!(
                CoInternetIsFeatureZoneElevationEnabled(null(), url.as_ptr(), manager, 4),
                S_OK
            );
            state.result = S_OK;
            state.policy = 3;
            assert_eq!(
                CoInternetIsFeatureZoneElevationEnabled(null(), url.as_ptr(), manager, 4),
                S_OK
            );
            assert_eq!(
                CoInternetIsFeatureZoneElevationEnabled(null(), url.as_ptr(), manager, 8),
                E_NOTIMPL
            );
            assert_eq!(state.actions, [0x2101; 4]);
        }
    }

    #[test]
    fn process_feature_state_and_unsupported_scopes_are_distinct() {
        unsafe {
            let process = FEATURE_ON_PROCESS;
            let feature = FEATURE_ZONE_ELEVATION;
            let old = CoInternetIsFeatureEnabled(feature, process);
            let url = strings::to_wide_z("https://policy.invalid/");
            assert_eq!(CoInternetSetFeatureEnabled(feature, process, TRUE), S_OK);
            assert_eq!(
                CoInternetIsFeatureZoneElevationEnabled(null(), url.as_ptr(), null_mut(), process),
                S_OK
            );
            assert_eq!(CoInternetSetFeatureEnabled(feature, 1, FALSE), E_NOTIMPL);
            assert_eq!(CoInternetIsFeatureEnabled(feature, 1), E_NOTIMPL);
            assert_eq!(
                CoInternetIsFeatureEnabledForUrl(feature, process, null(), null_mut()),
                S_OK
            );
            assert_eq!(CoInternetSetFeatureEnabled(feature, process, FALSE), S_OK);
            assert_eq!(
                CoInternetIsFeatureEnabledForUrl(feature, process, url.as_ptr(), null_mut()),
                S_FALSE
            );
            assert_eq!(
                CoInternetIsFeatureZoneElevationEnabled(null(), null(), null_mut(), process),
                S_FALSE
            );
            assert_eq!(
                CoInternetSetFeatureEnabled(feature, process, (old == S_OK) as BOOL),
                S_OK
            );
            assert_eq!(
                CoInternetIsFeatureEnabledForUrl(28, process, null(), null_mut()),
                E_FAIL
            );
            assert_eq!(CoInternetSetFeatureEnabled(u32::MAX, process, TRUE), E_FAIL);
        }
    }

    #[test]
    fn registry_override_uses_guest_dword_and_per_feature_defaults() {
        let feature = "UrlmonFeatureUnitTest";
        let key = strings::to_wide_z(&format!(
            r"Software\Microsoft\Internet Explorer\Main\FeatureControl\{feature}"
        ));
        let wild = strings::to_wide_z("*");
        unsafe {
            let value = 1u32;
            assert_eq!(
                crate::advapi32::RegSetKeyValueW(
                    HKCU,
                    key.as_ptr(),
                    wild.as_ptr(),
                    4,
                    std::ptr::addr_of!(value).cast(),
                    4
                ),
                0
            );
            assert!(load_feature(feature, false));
            assert_eq!(
                crate::advapi32::RegDeleteKeyValueW(HKCU, key.as_ptr(), wild.as_ptr()),
                0
            );
            assert!(!load_feature(feature, false));
            assert!(load_feature(feature, true));
            assert_eq!(crate::advapi32::RegDeleteKeyW(HKCU, key.as_ptr()), 0);
        }
    }
}
