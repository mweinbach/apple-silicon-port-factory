//! Installer feature usage. MsiUseFeature[Ex] follows Wine 12.0-rc2
//! dlls/msi/msi.c, Copyright 2002-2005 Mike McCormack for CodeWeavers,
//! LGPL-2.1-or-later. Usage counts and DOS dates are tracked here for the
//! lifetime of the guest process. No host installer history is imported.
use super::*;

const INSTALLMODE_NODETECTION: u32 = (-2_i32) as u32;

#[derive(Hash, Eq, PartialEq)]
struct Feature {
    context: u32,
    product: String,
    name: String,
}

#[derive(Default, Copy, Clone)]
struct Usage {
    count: u32,
    date: Option<u16>,
}

fn metrics() -> &'static Mutex<HashMap<Feature, Usage>> {
    static USAGE: OnceLock<Mutex<HashMap<Feature, Usage>>> = OnceLock::new();
    USAGE.get_or_init(|| Mutex::new(HashMap::new()))
}

// Resolve through the same registry paths as MsiQueryFeatureState. A caller
// cannot create a feature or usage record by supplying an arbitrary name.
fn lookup(product: &str, name: &str) -> Result<(Feature, INSTALLSTATE), INSTALLSTATE> {
    if !is_valid_guid_braced(product) {
        return Err(INSTALLSTATE_INVALIDARG);
    }
    for context in [1, 2, 4] {
        match state::feature_state(product, None, context, name) {
            Ok(state) => {
                let feature = Feature {
                    context,
                    product: product.to_ascii_uppercase(),
                    name: name.to_ascii_lowercase(),
                };
                return Ok((feature, state));
            }
            Err(ERROR_BAD_CONFIGURATION) => return Err(INSTALLSTATE_BADCONFIG),
            Err(_) => (),
        }
    }
    Err(INSTALLSTATE_UNKNOWN)
}

fn dos_date(now: SYSTEMTIME) -> Option<u16> {
    if !(1980..=2107).contains(&now.wYear) {
        return None;
    }
    Some(((now.wYear - 1980) << 9) | (now.wMonth << 5) | now.wDay)
}

pub(in crate::misc::msi) fn record_feature_use(
    product: &str,
    feature: &str,
    mode: u32,
) -> INSTALLSTATE {
    let (key, state) = match lookup(product, feature) {
        Ok(entry) => entry,
        Err(state) => return state,
    };
    if mode != INSTALLMODE_NODETECTION && matches!(state, INSTALLSTATE_LOCAL | INSTALLSTATE_SOURCE)
    {
        let mut today = SYSTEMTIME::default();
        unsafe { crate::kernel32::time::GetLocalTime(&mut today) };
        let mut history = metrics().lock().unwrap_or_else(|e| e.into_inner());
        let usage = history.entry(key).or_default();
        usage.count = usage.count.saturating_add(1);
        usage.date = dos_date(today);
    }
    state
}

unsafe fn use_feature<T: Text>(
    product: *const T,
    feature: *const T,
    mode: u32,
    reserved: u32,
) -> INSTALLSTATE {
    if reserved != 0 || !matches!(mode, 0 | INSTALLMODE_NODETECTION) {
        return INSTALLSTATE_INVALIDARG;
    }
    let (Some(product), Some(feature)) = (T::input(product), T::input(feature)) else {
        return INSTALLSTATE_INVALIDARG;
    };
    record_feature_use(&product, &feature, mode)
}

unsafe fn get_usage<T: Text>(
    product: *const T,
    feature: *const T,
    count: *mut u32,
    date: *mut u16,
) -> u32 {
    if count.is_null() || date.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let (Some(product), Some(feature)) = (T::input(product), T::input(feature)) else {
        return ERROR_INSTALL_FAILURE;
    };
    let key = match lookup(&product, &feature) {
        Ok((key, _)) => key,
        Err(INSTALLSTATE_BADCONFIG) => return ERROR_BAD_CONFIGURATION,
        Err(_) => return ERROR_INSTALL_FAILURE,
    };
    let usage = metrics()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&key)
        .copied();
    // No usage information is ERROR_INSTALL_FAILURE. Never synthesize a
    // last-used date or modify either caller output when the query fails.
    let Some(Usage {
        count: total,
        date: Some(last),
    }) = usage
    else {
        return ERROR_INSTALL_FAILURE;
    };
    count.write_unaligned(total);
    date.write_unaligned(last);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn MsiGetFeatureUsageA(
    product: LPCSTR,
    feature: LPCSTR,
    count: *mut u32,
    date: *mut u16,
) -> u32 {
    get_usage(product, feature, count, date)
}

pub unsafe extern "win64" fn MsiGetFeatureUsageW(
    product: LPCWSTR,
    feature: LPCWSTR,
    count: *mut u32,
    date: *mut u16,
) -> u32 {
    get_usage(product, feature, count, date)
}

pub unsafe extern "win64" fn MsiUseFeatureExA(
    product: LPCSTR,
    feature: LPCSTR,
    mode: u32,
    reserved: u32,
) -> INSTALLSTATE {
    use_feature(product, feature, mode, reserved)
}

pub unsafe extern "win64" fn MsiUseFeatureExW(
    product: LPCWSTR,
    feature: LPCWSTR,
    mode: u32,
    reserved: u32,
) -> INSTALLSTATE {
    use_feature(product, feature, mode, reserved)
}

pub unsafe extern "win64" fn MsiUseFeatureA(product: LPCSTR, feature: LPCSTR) -> INSTALLSTATE {
    MsiUseFeatureExA(product, feature, 0, 0)
}

pub unsafe extern "win64" fn MsiUseFeatureW(product: LPCWSTR, feature: LPCWSTR) -> INSTALLSTATE {
    MsiUseFeatureExW(product, feature, 0, 0)
}

#[cfg(test)]
mod tests {
    use super::super::tests::Fixture;
    use super::*;
    use std::ptr::null;

    #[test]
    fn use_feature_updates_only_usable_registered_features_and_preserves_short_outputs() {
        let product = "{2CE68017-AC03-44A1-B7A0-BF9DF6ED8AC2}";
        let ansi = format!("{product}\0");
        let wide = to_wide_z(product);
        let wide_feature = to_wide_z("Core");
        let (a, w) = (ansi.as_ptr(), wide.as_ptr());
        let (f, wf) = (b"Core\0".as_ptr(), wide_feature.as_ptr());
        let code = packed(product).unwrap();
        let mut bytes = [0xccu8; 10];

        unsafe {
            let count = bytes.as_mut_ptr().add(1).cast::<u32>();
            let date = bytes.as_mut_ptr().add(7).cast::<u16>();
            assert_eq!(MsiUseFeatureW(w, null()), INSTALLSTATE_INVALIDARG);
            assert_eq!(MsiUseFeatureExA(a, f, 0, 1), INSTALLSTATE_INVALIDARG);
            assert_eq!(MsiUseFeatureA(a, f), INSTALLSTATE_UNKNOWN);
            assert_eq!(
                MsiGetFeatureUsageA(a, f, count, date),
                ERROR_INSTALL_FAILURE
            );
            let _product = Fixture::new(HKLM, Context::Machine.key("", "Products", &code).1);
            let registered =
                Fixture::with_value(Context::Machine.key("", "Features", &code).1, "Core", "");
            assert_eq!(MsiUseFeatureW(w, wf), INSTALLSTATE_ADVERTISED);
            let installed = Fixture::with_value(
                format!(r"{INSTALLER}\UserData\{LOCAL_SYSTEM}\Products\{code}\Features"),
                "Core",
                "broken",
            );
            assert_eq!(MsiUseFeatureW(w, wf), INSTALLSTATE_BADCONFIG);
            assert_eq!(
                MsiGetFeatureUsageW(w, wf, count, date),
                ERROR_BAD_CONFIGURATION
            );
            installed.set("Core", 1, "{vlQdpRj]=khdQ6uv{EQ");
            let component = Fixture::with_value(
                format!(
                    r"{INSTALLER}\UserData\{LOCAL_SYSTEM}\Components\E854A19BC08E16647BE188931552AA08"
                ),
                &code,
                r"01bin\fixture.dll",
            );
            assert_eq!(
                MsiUseFeatureExW(w, wf, INSTALLMODE_NODETECTION, 0),
                INSTALLSTATE_SOURCE
            );
            assert_eq!(
                MsiGetFeatureUsageW(w, wf, count, date),
                ERROR_INSTALL_FAILURE
            );
            assert_eq!(
                MsiGetFeatureUsageA(a, f, count, null_mut()),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(bytes, [0xcc; 10]);
            assert_eq!(MsiUseFeatureA(a, f), INSTALLSTATE_SOURCE);
            assert_eq!(MsiGetFeatureUsageW(w, wf, count, date), ERROR_SUCCESS);
            assert_eq!(count.read_unaligned(), 1);
            component.set(&code, 1, r"C:\fixture.dll");
            let mut before = SYSTEMTIME::default();
            let mut after = SYSTEMTIME::default();
            crate::kernel32::time::GetLocalTime(&mut before);
            assert_eq!(MsiUseFeatureExA(a, f, 0, 0), INSTALLSTATE_LOCAL);
            assert_eq!(
                MsiUseFeatureExW(w, wf, INSTALLMODE_NODETECTION, 0),
                INSTALLSTATE_LOCAL
            );
            assert_eq!(MsiGetFeatureUsageA(a, f, count, date), ERROR_SUCCESS);
            crate::kernel32::time::GetLocalTime(&mut after);
            assert_eq!(count.read_unaligned(), 2);
            assert!([dos_date(before), dos_date(after)].contains(&Some(date.read_unaligned())));
            registered.set("Core", 1, "\u{6}");
            assert_eq!(MsiUseFeatureW(w, wf), INSTALLSTATE_ABSENT);
            assert_eq!(MsiGetFeatureUsageW(w, wf, count, date), ERROR_SUCCESS);
            assert_eq!(count.read_unaligned(), 2);
            assert_eq!(
                (bytes[0], bytes[5], bytes[6], bytes[9]),
                (0xcc, 0xcc, 0xcc, 0xcc)
            );
            let (key, _) = lookup(product, "Core").unwrap();
            metrics()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&key);
        }
    }

    #[test]
    fn dos_dates_use_calendar_fields_and_a_1980_epoch() {
        let date = |year, month, day| {
            dos_date(SYSTEMTIME {
                wYear: year,
                wMonth: month,
                wDay: day,
                ..Default::default()
            })
        };
        assert_eq!(date(1979, 12, 31), None);
        assert_eq!(date(1980, 1, 1), Some(0x21));
        assert_eq!(date(2024, 2, 29), Some(0x585d));
        assert_eq!(date(2107, 12, 31), Some(0xff9f));
        assert_eq!(date(2108, 1, 1), None);
    }
}
