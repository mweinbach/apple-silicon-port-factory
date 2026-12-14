//! Scoped ICC settings and associations in the guest session. The WCS
//! profile-management scope, inheritance and byte counts follow icm.h and
//! the Windows Color System Profile Management Functions documentation.
//! ICC settings do not change the host display calibration.

use super::*;
use crate::user32::guest::{text, valid};

const SYSTEM: u32 = 0;
const USER: u32 = 1;
const CLASS_SCANNER: u32 = u32::from_be_bytes(*b"scnr");
const CLASS_PRINTER: u32 = u32::from_be_bytes(*b"prtr");
const CLASS_COLORSPACE: u32 = u32::from_be_bytes(*b"spac");
const ET_DEVICECLASS: u32 = 0x0001_0000;
const ERROR_NOT_ASSOCIATED: u32 = 2015;
const ERROR_PROFILE_NOT_FOUND: u32 = 2016;
const CPT_ICC: u32 = 0;
const CPST_NONE: u32 = 4;
const CPST_RGB: u32 = 5;
const CPST_CUSTOM: u32 = 6;

type DefaultKey = (u32, String, u32, u32);

#[derive(Default)]
pub(super) struct Settings {
    enabled: HashSet<(String, u32)>,
    associations: HashMap<String, Vec<String>>,
    defaults: HashMap<DefaultKey, Option<String>>,
    intents: [Option<u32>; 2],
    calibration: bool,
}

impl Settings {
    pub(super) fn user_profiles(&self, key: &str) -> Vec<String> {
        self.associations.get(key).cloned().unwrap_or_default()
    }

    pub(super) fn rename_device(&mut self, old: &str, new: &str, class: u32) {
        if let Some(list) = self.associations.remove(old) {
            self.associations.insert(new.to_owned(), list);
        }
        if self.enabled.remove(&(old.to_owned(), class)) {
            self.enabled.insert((new.to_owned(), class));
        }
        let keys: Vec<_> = self
            .defaults
            .keys()
            .filter(|k| k.1 == old)
            .cloned()
            .collect();
        for mut key in keys {
            if let Some(value) = self.defaults.remove(&key) {
                key.1 = new.to_owned();
                self.defaults.insert(key, value);
            }
        }
    }

    pub fn forget(&mut self, profile: &str) {
        for list in self.associations.values_mut() {
            list.retain(|n| !n.eq_ignore_ascii_case(profile));
        }
        self.defaults.retain(|_, value| {
            !value
                .as_ref()
                .is_some_and(|n| n.eq_ignore_ascii_case(profile))
        });
    }

    fn enabled(&self, key: &str, class: Option<u32>) -> bool {
        self.enabled
            .iter()
            .any(|(device, ty)| device == key && class.is_none_or(|c| c == *ty))
    }

    fn clear_device_default(&mut self, scope: u32, device: &str) {
        self.defaults
            .retain(|(s, key, _, _), _| *s != scope || key != device);
    }
}

pub(super) fn replace_profiles(scope: u32, key: &str, profiles: Vec<String>) {
    let mut g = state().lock().unwrap_or_else(|e| e.into_inner());
    g.settings.clear_device_default(scope, key);
    if scope == USER {
        g.settings.associations.insert(key.to_owned(), profiles);
    } else {
        g.device_associations
            .insert(key.to_owned(), profiles.clone());
        drop(g);
        spool::publish(key, &profiles);
    }
}

fn fail(code: u32) -> BOOL {
    set_last_error(code);
    FALSE
}

fn class_ok(class: u32) -> bool {
    matches!(class, CLASS_MONITOR | CLASS_SCANNER | CLASS_PRINTER)
}

unsafe fn name(input: LPCWSTR) -> Option<String> {
    text(input.cast(), false, 32768).filter(|s| !s.is_empty())
}

unsafe fn device_key(input: LPCWSTR) -> Option<String> {
    name(input).map(|n| n.to_ascii_lowercase())
}

pub unsafe extern "win64" fn WcsGetUsePerUserProfiles(
    device: LPCWSTR,
    class: u32,
    enabled: *mut BOOL,
) -> BOOL {
    let Some(key) = device_key(device) else {
        return fail(ERROR_INVALID_PARAMETER);
    };
    if !class_ok(class) || !valid(enabled as usize, 4, true) {
        return fail(ERROR_INVALID_PARAMETER);
    }
    let value = state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .settings
        .enabled(&key, Some(class));
    enabled.write_unaligned(value as BOOL);
    TRUE
}

pub unsafe extern "win64" fn WcsSetUsePerUserProfiles(
    device: LPCWSTR,
    class: u32,
    enabled: BOOL,
) -> BOOL {
    let Some(key) = device_key(device) else {
        return fail(ERROR_INVALID_PARAMETER);
    };
    if !class_ok(class) {
        return fail(ERROR_INVALID_PARAMETER);
    }
    let mut g = state().lock().unwrap_or_else(|e| e.into_inner());
    if enabled != FALSE {
        let list = g.device_associations.get(&key).cloned().unwrap_or_default();
        g.settings.associations.entry(key.clone()).or_insert(list);
        g.settings.enabled.insert((key, class));
    } else {
        g.settings.enabled.remove(&(key, class));
    }
    TRUE
}

pub unsafe extern "win64" fn WcsGetDefaultRenderingIntent(scope: u32, out: *mut u32) -> BOOL {
    if scope > USER || !valid(out as usize, 4, true) {
        return fail(ERROR_INVALID_PARAMETER);
    }
    let intents = state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .settings
        .intents;
    out.write_unaligned(intents[scope as usize].or(intents[0]).unwrap_or(0));
    TRUE
}

pub unsafe extern "win64" fn WcsSetDefaultRenderingIntent(scope: u32, value: u32) -> BOOL {
    let intent = match (scope, value) {
        (SYSTEM | USER, 0..=3) => Some(value),
        (USER, u32::MAX) => None,
        _ => return fail(ERROR_INVALID_PARAMETER),
    };
    state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .settings
        .intents[scope as usize] = intent;
    TRUE
}

pub unsafe extern "win64" fn WcsGetCalibrationManagementState(out: *mut BOOL) -> BOOL {
    if !valid(out as usize, 4, true) {
        return fail(ERROR_INVALID_PARAMETER);
    }
    let enabled = state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .settings
        .calibration;
    out.write_unaligned(enabled as BOOL);
    TRUE
}

pub unsafe extern "win64" fn WcsSetCalibrationManagementState(enabled: BOOL) -> BOOL {
    state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .settings
        .calibration = enabled != FALSE;
    TRUE
}

fn associate(
    g: &mut MscmsState,
    scope: u32,
    key: &str,
    base: &str,
    add: bool,
) -> Result<Vec<String>, u32> {
    let associations = if scope == USER {
        &mut g.settings.associations
    } else {
        &mut g.device_associations
    };
    if !add
        && !associations
            .get(key)
            .is_some_and(|list| list.iter().any(|n| n.eq_ignore_ascii_case(base)))
    {
        return Err(ERROR_NOT_ASSOCIATED);
    }
    let list = associations.entry(key.to_string()).or_default();
    list.retain(|n| !n.eq_ignore_ascii_case(base));
    if add {
        list.push(base.to_string());
    }
    let updated = list.clone();
    // The last associated profile becomes the device default. Removing it
    // exposes the previous association, if any, without changing the other scope.
    g.settings.clear_device_default(scope, key);
    Ok(updated)
}

unsafe fn change(scope: u32, profile: LPCWSTR, device: LPCWSTR, add: bool) -> BOOL {
    let (Some(key), Some(filename)) = (device_key(device), name(profile)) else {
        return fail(ERROR_INVALID_PARAMETER);
    };
    if scope > USER {
        return fail(ERROR_INVALID_PARAMETER);
    }
    let Some((base, _)) = catalog::installed(&filename) else {
        return fail(ERROR_PROFILE_NOT_FOUND);
    };
    let mut g = state().lock().unwrap_or_else(|e| e.into_inner());
    let list = match associate(&mut g, scope, &key, &base, add) {
        Err(code) => return fail(code),
        Ok(list) => list,
    };
    drop(g);
    if scope == SYSTEM {
        spool::publish(&key, &list);
    }
    TRUE
}

pub unsafe extern "win64" fn WcsAssociateColorProfileWithDevice(
    scope: u32,
    profile: LPCWSTR,
    device: LPCWSTR,
) -> BOOL {
    change(scope, profile, device, true)
}

pub unsafe extern "win64" fn WcsDisassociateColorProfileFromDevice(
    scope: u32,
    profile: LPCWSTR,
    device: LPCWSTR,
) -> BOOL {
    change(scope, profile, device, false)
}

unsafe fn default_key(
    scope: u32,
    device: LPCWSTR,
    ty: u32,
    subtype: u32,
    id: u32,
) -> Result<DefaultKey, u32> {
    if scope > USER || ty > 3 || subtype > CPST_CUSTOM {
        return Err(ERROR_INVALID_PARAMETER);
    }
    if ty != CPT_ICC {
        // This runtime has an ICC engine. XML device models and gamut maps
        // do not have an ICC profile that can stand in for them.
        return Err(ERROR_NOT_SUPPORTED);
    }
    let key = if device.is_null() {
        if !matches!(subtype, CPST_RGB | CPST_CUSTOM) {
            return Err(ERROR_INVALID_PARAMETER);
        }
        String::new()
    } else {
        if subtype != CPST_NONE {
            return Err(ERROR_INVALID_PARAMETER);
        }
        device_key(device).ok_or(ERROR_INVALID_PARAMETER)?
    };
    Ok((scope, key, subtype, id))
}

pub unsafe extern "win64" fn WcsSetDefaultColorProfile(
    scope: u32,
    device: LPCWSTR,
    ty: u32,
    subtype: u32,
    id: u32,
    profile: LPCWSTR,
) -> BOOL {
    let key = match default_key(scope, device, ty, subtype, id) {
        Ok(key) => key,
        Err(code) => return fail(code),
    };
    if scope == USER && profile.is_null() {
        // A cleared override explicitly inherits the system default. Keep
        // the independent per-user association list for enumeration.
        state()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .settings
            .defaults
            .insert(key, None);
        return TRUE;
    }
    let Some(filename) = name(profile) else {
        return fail(ERROR_INVALID_PARAMETER);
    };
    let Some((base, header)) = catalog::installed(&filename) else {
        return fail(ERROR_PROFILE_NOT_FOUND);
    };
    if key.1.is_empty()
        && (header.ph_data_color_space != SPACE_RGB
            || !matches!(header.ph_class, CLASS_COLORSPACE | CLASS_MONITOR))
    {
        return fail(ERROR_INVALID_PROFILE);
    }
    let mut g = state().lock().unwrap_or_else(|e| e.into_inner());
    let list = if !key.1.is_empty() {
        match associate(&mut g, scope, &key.1, &base, true) {
            Ok(list) => Some(list),
            Err(code) => return fail(code),
        }
    } else {
        None
    };
    g.settings.defaults.insert(key.clone(), Some(base));
    drop(g);
    if let (SYSTEM, Some(profiles)) = (scope, list) {
        spool::publish(&key.1, &profiles);
    }
    TRUE
}

fn lookup(g: &MscmsState, key: &DefaultKey) -> Option<String> {
    if let Some(value) = g.settings.defaults.get(key) {
        return value.clone();
    }
    let (scope, device, _, _) = key;
    if *scope == USER {
        if !g.settings.enabled(device, None) {
            return None;
        }
        g.settings.associations.get(device)?.last().cloned()
    } else {
        g.device_associations.get(device)?.last().cloned()
    }
}

unsafe fn default_profile(
    scope: u32,
    device: LPCWSTR,
    ty: u32,
    mut subtype: u32,
    id: u32,
) -> Result<Vec<u16>, u32> {
    // Preserve legacy zero-initialized sRGB queries accepted by this DLL.
    if device.is_null() && ty == CPT_ICC && subtype == 0 && id == 0 {
        subtype = CPST_RGB;
    }
    let mut key = default_key(scope, device, ty, subtype, id)?;
    let chosen = {
        let g = state().lock().unwrap_or_else(|e| e.into_inner());
        lookup(&g, &key).or_else(|| {
            key.0 = SYSTEM;
            lookup(&g, &key)
        })
    };
    let base = if let Some(name) = chosen {
        name
    } else if subtype == CPST_CUSTOM {
        return Err(ERROR_PROFILE_NOT_FOUND);
    } else {
        let Some((name, _)) = catalog::installed(DEFAULT_SRGB_FILENAME) else {
            return Err(ERROR_PROFILE_NOT_FOUND);
        };
        name
    };
    Ok(strings::to_wide_z(&base))
}

pub unsafe extern "win64" fn WcsGetDefaultColorProfileSize(
    scope: u32,
    device: LPCWSTR,
    ty: u32,
    subtype: u32,
    id: u32,
    size: *mut u32,
) -> BOOL {
    if !valid(size as usize, 4, true) {
        return fail(ERROR_INVALID_PARAMETER);
    }
    let wide = match default_profile(scope, device, ty, subtype, id) {
        Ok(wide) => wide,
        Err(code) => return fail(code),
    };
    size.write_unaligned((wide.len() * 2) as u32);
    TRUE
}

unsafe fn copy_multi(wide: &[u16], out: *mut u8, capacity: u32) -> BOOL {
    let bytes = wide.len() * 2;
    if (capacity as usize) < bytes {
        return fail(ERROR_INSUFFICIENT_BUFFER);
    }
    if !valid(out as usize, bytes, true) {
        return fail(ERROR_INVALID_PARAMETER);
    }
    std::ptr::copy_nonoverlapping(wide.as_ptr().cast::<u8>(), out, bytes);
    TRUE
}

pub unsafe extern "win64" fn WcsGetDefaultColorProfile(
    scope: u32,
    device: LPCWSTR,
    ty: u32,
    subtype: u32,
    id: u32,
    size: u32,
    out: LPWSTR,
) -> BOOL {
    if out.is_null() {
        return fail(ERROR_INVALID_PARAMETER);
    }
    let wide = match default_profile(scope, device, ty, subtype, id) {
        Ok(wide) => wide,
        Err(code) => return fail(code),
    };
    copy_multi(&wide, out.cast(), size)
}

unsafe fn enumerate(scope: u32, record: *const ENUMTYPEW) -> Result<(Vec<u16>, u32), u32> {
    if scope > USER || !valid(record as usize, std::mem::size_of::<ENUMTYPEW>(), false) {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let rec = record.read_unaligned();
    if rec.dw_size != std::mem::size_of::<ENUMTYPEW>() as u32
        || rec.dw_version != ENUM_TYPE_VERSION
        || rec.dw_fields & !0x1ffff != 0
    {
        return Err(ERROR_INVALID_PARAMETER);
    }
    // ET_MEDIATYPE, ET_DITHERMODE, ET_RESOLUTION need the printer driver's
    // profile binding data. An ICC header cannot determine these fields.
    if rec.dw_fields & 0xe != 0 {
        return Err(ERROR_NOT_SUPPORTED);
    }
    let device = if rec.dw_fields & ET_DEVICENAME != 0 {
        Some(device_key(rec.p_device_name).ok_or(ERROR_INVALID_PARAMETER)?)
    } else {
        None
    };
    let class = (rec.dw_fields & ET_DEVICECLASS != 0).then_some(rec.dw_device_class);
    if class.is_some_and(|c| !class_ok(c)) {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let members = {
        let g = state().lock().unwrap_or_else(|e| e.into_inner());
        if scope == USER {
            let mut names = HashSet::new();
            for (key, profiles) in &g.settings.associations {
                if device.as_deref().is_none_or(|dev| dev == key) && g.settings.enabled(key, class)
                {
                    names.extend(profiles.iter().map(|n| n.to_ascii_lowercase()));
                }
            }
            Some(names)
        } else {
            device.as_ref().map(|key| {
                g.device_associations
                    .get(key)
                    .into_iter()
                    .flatten()
                    .map(|n| n.to_ascii_lowercase())
                    .collect::<HashSet<_>>()
            })
        }
    };
    let mut wide = Vec::new();
    let mut count = 0;
    let no_devices = HashMap::new();
    for (filename, hdr) in collect_candidate_profiles() {
        if members
            .as_ref()
            .is_some_and(|set| !set.contains(&filename.to_ascii_lowercase()))
            || class.is_some_and(|c| c != hdr.ph_class)
        {
            continue;
        }
        if match_enum_record(
            rec.dw_fields & !ET_DEVICENAME,
            None,
            rec.dw_cmm_type,
            rec.dw_class,
            rec.dw_data_color_space,
            rec.dw_connection_space,
            rec.dw_signature,
            rec.dw_platform,
            rec.dw_profile_flags,
            rec.dw_manufacturer,
            rec.dw_model,
            rec.dw_attributes,
            rec.dw_rendering_intent,
            rec.dw_creator,
            &hdr,
            &filename,
            &no_devices,
        ) {
            wide.extend(filename.encode_utf16());
            wide.push(0);
            count += 1;
        }
    }
    if count == 0 {
        wide.push(0);
    }
    wide.push(0);
    Ok((wide, count))
}

pub unsafe extern "win64" fn WcsEnumColorProfilesSize(
    scope: u32,
    record: *const ENUMTYPEW,
    size: *mut u32,
) -> BOOL {
    if !valid(size as usize, 4, true) {
        return fail(ERROR_INVALID_PARAMETER);
    }
    match enumerate(scope, record) {
        Ok((wide, _)) => {
            size.write_unaligned((wide.len() * 2) as u32);
            TRUE
        }
        Err(code) => fail(code),
    }
}

pub unsafe extern "win64" fn WcsEnumColorProfiles(
    scope: u32,
    record: *const ENUMTYPEW,
    out: *mut u8,
    size: u32,
    number: *mut u32,
) -> BOOL {
    if !number.is_null() && !valid(number as usize, 4, true) {
        return fail(ERROR_INVALID_PARAMETER);
    }
    let (wide, count) = match enumerate(scope, record) {
        Ok(result) => result,
        Err(code) => return fail(code),
    };
    if copy_multi(&wide, out, size) == FALSE {
        return FALSE;
    }
    if !number.is_null() {
        number.write_unaligned(count);
    }
    TRUE
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};

    #[test]
    fn scoped_profile_lists_copy_once_and_default_overrides_revert() {
        unsafe {
            let name = strings::to_wide_z("WCS test monitor");
            let dev = name.as_ptr();
            let base = strings::to_wide_z(DEFAULT_SRGB_FILENAME);
            let alternate = strings::to_wide_z("sRGB2014.icc");
            let rec = ENUMTYPEW {
                dw_size: 96,
                dw_version: ENUM_TYPE_VERSION,
                dw_fields: ET_DEVICENAME,
                p_device_name: dev,
                ..std::mem::zeroed()
            };
            let mut raw = [0x77u8; 513];
            let dest = raw.as_mut_ptr().add(1);
            let mut bytes = 0;
            let mut count = 0xdeadbeef;
            assert_eq!(
                WcsAssociateColorProfileWithDevice(2, base.as_ptr(), dev),
                FALSE
            );
            assert_eq!(
                WcsAssociateColorProfileWithDevice(SYSTEM, base.as_ptr(), dev),
                TRUE
            );
            assert_eq!(WcsEnumColorProfilesSize(USER, &rec, &mut bytes), TRUE);
            assert_eq!(bytes, 4);
            assert_eq!(
                WcsEnumColorProfiles(USER, &rec, dest, bytes, &mut count),
                TRUE
            );
            assert_eq!(count, 0);
            assert_eq!(&raw[..6], &[0x77, 0, 0, 0, 0, 0x77]);
            assert_eq!(WcsSetUsePerUserProfiles(dev, CLASS_MONITOR, TRUE), TRUE);
            let mut enabled = 0;
            assert_eq!(
                WcsGetUsePerUserProfiles(dev, CLASS_MONITOR, &mut enabled),
                TRUE
            );
            assert_eq!(enabled, TRUE);
            assert_eq!(
                WcsDisassociateColorProfileFromDevice(SYSTEM, base.as_ptr(), dev),
                TRUE
            );
            assert_eq!(
                WcsDisassociateColorProfileFromDevice(SYSTEM, base.as_ptr(), dev),
                FALSE
            );
            assert_eq!(WcsEnumColorProfilesSize(SYSTEM, &rec, &mut bytes), TRUE);
            assert_eq!(bytes, 4);
            assert_eq!(WcsEnumColorProfilesSize(USER, &rec, &mut bytes), TRUE);
            assert_eq!(bytes as usize, (base.len() + 1) * 2);
            raw.fill(0xa5);
            assert_eq!(
                WcsEnumColorProfiles(USER, &rec, dest, bytes - 1, &mut count),
                FALSE
            );
            assert_eq!(raw, [0xa5; 513]);
            assert_eq!(
                WcsEnumColorProfiles(USER, &rec, dest, bytes, &mut count),
                TRUE
            );
            assert_eq!(count, 1);
            assert_eq!(
                strings::read_wide_z(dest.cast(), 128),
                DEFAULT_SRGB_FILENAME
            );
            assert_eq!(
                WcsEnumColorProfiles(USER, &rec, dest, bytes, null_mut()),
                TRUE
            );
            let present = catalog::installed("sRGB2014.icc").is_some();
            assert_eq!(catalog::update_legacy("sRGB2014.icc", 1), TRUE);
            assert_eq!(
                WcsSetDefaultColorProfile(USER, dev, CPT_ICC, CPST_NONE, 0, alternate.as_ptr()),
                TRUE
            );
            assert_eq!(
                WcsGetDefaultColorProfileSize(USER, dev, CPT_ICC, CPST_NONE, 0, &mut bytes),
                TRUE
            );
            assert_eq!(bytes as usize, alternate.len() * 2);
            assert_eq!(
                WcsGetDefaultColorProfile(USER, dev, CPT_ICC, CPST_NONE, 0, bytes, dest.cast()),
                TRUE
            );
            assert_eq!(strings::read_wide_z(dest.cast(), 128), "sRGB2014.icc");
            assert_eq!(
                WcsSetDefaultColorProfile(USER, dev, CPT_ICC, CPST_NONE, 0, null()),
                TRUE
            );
            assert_eq!(
                WcsGetDefaultColorProfile(USER, dev, CPT_ICC, CPST_NONE, 0, 512, dest.cast()),
                TRUE
            );
            assert_eq!(
                strings::read_wide_z(dest.cast(), 128),
                DEFAULT_SRGB_FILENAME
            );
            assert_eq!(WcsSetUsePerUserProfiles(dev, CLASS_MONITOR, FALSE), TRUE);
            if !present {
                assert_eq!(catalog::update_legacy("sRGB2014.icc", 2), TRUE);
            }
        }
    }

    #[test]
    fn rendering_intent_inheritance_unaligned_output_and_calibration() {
        unsafe {
            let mut bytes = [0xccu8; 6];
            let out = bytes.as_mut_ptr().add(1).cast::<u32>();
            let intents = state()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .settings
                .intents;
            assert_eq!(WcsSetDefaultRenderingIntent(SYSTEM, 2), TRUE);
            assert_eq!(WcsSetDefaultRenderingIntent(USER, 3), TRUE);
            assert_eq!(WcsSetDefaultRenderingIntent(USER, 4), FALSE);
            assert_eq!(WcsSetDefaultRenderingIntent(SYSTEM, u32::MAX), FALSE);
            assert_eq!(WcsGetDefaultRenderingIntent(2, out), FALSE);
            assert_eq!(bytes, [0xcc; 6]);
            assert_eq!(WcsGetDefaultRenderingIntent(USER, out), TRUE);
            assert_eq!(out.read_unaligned(), 3);
            assert_eq!(WcsSetDefaultRenderingIntent(USER, u32::MAX), TRUE);
            assert_eq!(WcsGetDefaultRenderingIntent(USER, out), TRUE);
            assert_eq!(bytes, [0xcc, 2, 0, 0, 0, 0xcc]);
            state()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .settings
                .intents = intents;
            let mut old = FALSE;
            assert_eq!(WcsGetCalibrationManagementState(&mut old), TRUE);
            assert_eq!(WcsSetCalibrationManagementState(1 - old), TRUE);
            assert_eq!(WcsGetCalibrationManagementState(out.cast()), TRUE);
            assert_eq!(out.read_unaligned() as BOOL, 1 - old);
            assert_eq!(WcsSetCalibrationManagementState(old), TRUE);
        }
    }
}
