//! Timer settings of the runtime's Balanced scheme.
//!
//! Windows SDK winnt.h (GUIDs), powrprof.h (POWER_DATA_ACCESSOR) and
//! powersetting.h. PowerWrite[AC/DC]ValueIndex stores a pending value in
//! the process-local Windows registry. It never activates a scheme or
//! changes native settings. Without a guest record, the host supplies
//! timers for its active power source only.

#[cfg(any(target_os = "macos", test))]
use super::battery::Supply;
use super::policy::{with_records, Hives, GUEST, REG_DWORD};
use super::{accessible, BALANCED_SCHEME, GUID_POWERSCHEME_PERSONALITY, GUID_TYPICAL_POWER_SAVINGS};
use crate::com::{guid, read_guid_bytes};
use crate::types::*;
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::ptr;
use std::sync::{Mutex, OnceLock};

const ACCESS_SCHEME: u32 = 16;
const ACCESS_SUBGROUP: u32 = 17;
const ACCESS_INDIVIDUAL_SETTING: u32 = 18;
const ERROR_ACCESS_DISABLED_BY_POLICY: u32 = 1260;
const ERROR_UNSUPPORTED_TYPE: u32 = 1630;
const SCHEMES: &str = r"SYSTEM\CurrentControlSet\Control\Power\User\PowerSchemes";
const OVERRIDES: &str = r"SOFTWARE\Policies\Microsoft\Power\PowerSettings";

pub(crate) type Id = [u8; 16];

pub(crate) fn format_guid_bare(id: &Id) -> String {
    let d1 = u32::from_le_bytes(id[0..4].try_into().unwrap());
    let d2 = u16::from_le_bytes(id[4..6].try_into().unwrap());
    let d3 = u16::from_le_bytes(id[6..8].try_into().unwrap());
    format!(
        "{d1:08x}-{d2:04x}-{d3:04x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        id[8], id[9], id[10], id[11], id[12], id[13], id[14], id[15]
    )
}

pub(crate) fn parse_guid_bare(text: &str) -> Option<Id> {
    let bytes = text.as_bytes();
    if bytes.len() != 36
        || !bytes.iter().enumerate().all(|(i, &b)| {
            if matches!(i, 8 | 13 | 18 | 23) {
                b == b'-'
            } else {
                b.is_ascii_hexdigit()
            }
        })
    {
        return None;
    }
    let d1 = u32::from_str_radix(&text[0..8], 16).ok()?;
    let d2 = u16::from_str_radix(&text[9..13], 16).ok()?;
    let d3 = u16::from_str_radix(&text[14..18], 16).ok()?;
    let mut out = [0u8; 16];
    out[0..4].copy_from_slice(&d1.to_le_bytes());
    out[4..6].copy_from_slice(&d2.to_le_bytes());
    out[6..8].copy_from_slice(&d3.to_le_bytes());
    out[8] = u8::from_str_radix(&text[19..21], 16).ok()?;
    out[9] = u8::from_str_radix(&text[21..23], 16).ok()?;
    for i in 0..6 {
        let start = 24 + i * 2;
        out[10 + i] = u8::from_str_radix(&text[start..start + 2], 16).ok()?;
    }
    Some(out)
}

fn deleted_defaults() -> &'static Mutex<HashSet<usize>> {
    static DELETED: OnceLock<Mutex<HashSet<usize>>> = OnceLock::new();
    DELETED.get_or_init(|| Mutex::new(HashSet::new()))
}

fn balanced_present(hives: &Hives) -> bool {
    !deleted_defaults()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains(&hives.machine_id())
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct AppliedSnapshot {
    scheme: Id,
    timers: [(Option<u32>, Option<u32>); TIMERS.len()],
}

fn applied_snapshots() -> &'static Mutex<HashMap<usize, AppliedSnapshot>> {
    static APPLIED: OnceLock<Mutex<HashMap<usize, AppliedSnapshot>>> = OnceLock::new();
    APPLIED.get_or_init(|| Mutex::new(HashMap::new()))
}

fn scheme_exists(hives: &Hives, id: Id) -> Result<bool, u32> {
    if id == GUID_TYPICAL_POWER_SAVINGS {
        return Ok(balanced_present(hives));
    }
    hives.machine_key_exists(&format!(r"{SCHEMES}\{}", format_guid_bare(&id)))
}

fn list_schemes(hives: &Hives) -> Result<Vec<Id>, u32> {
    let mut out = Vec::new();
    if balanced_present(hives) {
        out.push(GUID_TYPICAL_POWER_SAVINGS);
    }
    let mut custom: Vec<(String, Id)> = hives
        .machine_subkeys(SCHEMES)?
        .into_iter()
        .filter_map(|name| {
            let id = parse_guid_bare(&name)?;
            if id == GUID_TYPICAL_POWER_SAVINGS {
                None
            } else {
                Some((format_guid_bare(&id), id))
            }
        })
        .collect();
    custom.sort_by(|a, b| a.0.cmp(&b.0));
    custom.dedup_by(|a, b| a.1 == b.1);
    out.extend(custom.into_iter().map(|(_, id)| id));
    Ok(out)
}

fn active_scheme(hives: &Hives) -> Result<Id, u32> {
    match hives.machine_text(SCHEMES, "ActivePowerScheme") {
        Ok(None) => {
            if balanced_present(hives) {
                Ok(GUID_TYPICAL_POWER_SAVINGS)
            } else {
                Err(err::ERROR_FILE_NOT_FOUND)
            }
        }
        Ok(Some(wide)) => {
            let trimmed = match wide.last() {
                Some(&0) => &wide[..wide.len() - 1],
                _ => &wide[..],
            };
            let text = String::from_utf16(trimmed).map_err(|_| err::ERROR_INVALID_DATA)?;
            let id = parse_guid_bare(&text).ok_or(err::ERROR_INVALID_DATA)?;
            if scheme_exists(hives, id)? {
                Ok(id)
            } else {
                Err(err::ERROR_FILE_NOT_FOUND)
            }
        }
        Err(ERROR_UNSUPPORTED_TYPE) | Err(err::ERROR_INVALID_DATA) => Err(err::ERROR_INVALID_DATA),
        Err(rc) => Err(rc),
    }
}

fn encode_utf16_z(text: &str) -> Vec<u8> {
    text.encode_utf16()
        .chain([0])
        .flat_map(u16::to_le_bytes)
        .collect()
}

fn readable_id(pointer: *const c_void) -> bool {
    pointer.is_null() || accessible(pointer.cast::<Id>(), false)
}

struct Timer {
    subgroup: Id,
    subgroup_name: &'static str,
    setting: Id,
    name: &'static str,
    subgroup_key: &'static str,
    setting_key: &'static str,
}

impl Timer {
    const fn new(
        subgroup_key: &'static str,
        subgroup_name: &'static str,
        setting_key: &'static str,
        name: &'static str,
    ) -> Self {
        Self {
            subgroup: guid(subgroup_key).to_bytes(),
            setting: guid(setting_key).to_bytes(),
            subgroup_key,
            subgroup_name,
            setting_key,
            name,
        }
    }

    fn path_for(&self, scheme_key: &str) -> String {
        format!(
            r"{SCHEMES}\{scheme_key}\{}\{}",
            self.subgroup_key, self.setting_key
        )
    }

    fn enforced(&self, hives: &Hives, source: Source) -> Result<Option<u32>, u32> {
        let key = format!(r"{OVERRIDES}\{}", self.setting_key);
        hives.machine_dword(&key, source.key())
    }

    fn stored_for(&self, hives: &Hives, scheme_key: &str, source: Source) -> Result<Option<u32>, u32> {
        if let Some(enforced) = self.enforced(hives, source)? {
            return Ok(Some(enforced));
        }
        hives.machine_dword(&self.path_for(scheme_key), source.key())
    }

    fn read_for(
        &self,
        hives: &Hives,
        scheme_id: Id,
        source: Source,
        host: impl FnOnce() -> Timeouts,
    ) -> Result<u32, u32> {
        let scheme_key = format_guid_bare(&scheme_id);
        match self.stored_for(hives, &scheme_key, source)? {
            Some(value) => Ok(value),
            None if scheme_id == GUID_TYPICAL_POWER_SAVINGS => {
                host().value(source, Some(self.subgroup), self.setting)
            }
            None => Err(err::ERROR_FILE_NOT_FOUND),
        }
    }
}

// IOKit/pwr_mgt/IOPM.h, in order from kPMMinutesToDim (1) through
// kPMMinutesToSpinDown (2) and kPMMinutesToSleep (3). Windows powercfg
// reports 0..=0xffffffff seconds in one-second increments for VIDEODIM,
// DISKIDLE and STANDBYIDLE. Zero disables the timeout.
const TIMERS: [Timer; 3] = [
    Timer::new(
        "7516b95f-f776-4464-8c53-06167f40cc99",
        "Display",
        "17aaa29b-8b43-4b94-aafe-35f64daaf1ee",
        "Dim display after",
    ),
    Timer::new(
        "0012ee47-9041-4b5d-9b77-535fba8b1442",
        "Hard disk",
        "6738e2c4-e8a5-4a42-b16a-e040e769756e",
        "Turn off hard disk after",
    ),
    Timer::new(
        "238c9fa8-0aad-41ed-83f4-97be242c8f20",
        "Sleep",
        "29f6c1db-86da-48c5-9fdb-f2b67b1f44da",
        "Sleep after",
    ),
];

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Source {
    Ac,
    Dc,
}

impl Source {
    fn key(self) -> &'static str {
        match self {
            Self::Ac => "ACSettingIndex",
            Self::Dc => "DCSettingIndex",
        }
    }
}

#[derive(Default)]
struct Timeouts {
    source: Option<Source>,
    seconds: [Option<u32>; TIMERS.len()],
}

#[cfg(any(target_os = "macos", test))]
fn seconds(minutes: usize) -> Option<u32> {
    u32::try_from(minutes).ok()?.checked_mul(60)
}

// IOPowerSources.h distinguishes the actual provider from the list of
// connected power sources. A UPS or an unknown source is neither AC nor DC
// for our two-source policy queries.
#[cfg(any(target_os = "macos", test))]
fn provider(supply: Option<Supply>) -> Option<Source> {
    match supply? {
        Supply::Ac => Some(Source::Ac),
        Supply::Battery => Some(Source::Dc),
        Supply::Ups => None,
    }
}

#[cfg(target_os = "macos")]
fn source() -> Option<Source> {
    type CFRef = *const c_void;
    #[link(name = "IOKit", kind = "framework")]
    extern "C" {
        fn IOPSCopyPowerSourcesInfo() -> CFRef;
    }
    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        fn CFRelease(object: CFRef);
    }
    unsafe {
        let snapshot = IOPSCopyPowerSourcesInfo();
        if snapshot.is_null() {
            return None;
        }
        let source = provider(super::battery::supply(snapshot));
        CFRelease(snapshot);
        source
    }
}

#[cfg(target_os = "macos")]
fn load() -> Timeouts {
    #[link(name = "IOKit", kind = "framework")]
    extern "C" {
        fn IOPMFindPowerManagement(port: u32) -> u32;
        fn IOPMGetAggressiveness(connection: u32, kind: usize, value: *mut usize) -> i32;
        fn IOServiceClose(connection: u32) -> i32;
    }
    let Some(before) = source() else {
        return Timeouts::default();
    };
    let connection = unsafe { IOPMFindPowerManagement(0) };
    if connection == 0 {
        return Timeouts::default();
    }
    let values = std::array::from_fn(|i| {
        let mut minutes = 0;
        let result = unsafe { IOPMGetAggressiveness(connection, i + 1, &mut minutes) };
        if result == 0 {
            seconds(minutes)
        } else {
            None
        }
    });
    unsafe { IOServiceClose(connection) };
    // A power-source change during the read invalidates the attribution.
    Timeouts {
        source: (Some(before) == source()).then_some(before),
        seconds: values,
    }
}

#[cfg(not(target_os = "macos"))]
fn load() -> Timeouts {
    Timeouts::default()
}

pub(super) unsafe fn active_guid(root: HANDLE, active_policy_guid: *mut *mut c_void) -> u32 {
    if !root.is_null() || active_policy_guid.is_null() {
        return err::ERROR_INVALID_PARAMETER;
    }
    if !accessible(active_policy_guid, true) {
        return err::ERROR_NOACCESS;
    }
    let id = match with_records(|| active_scheme(&GUEST)) {
        Ok(id) => id,
        Err(rc) => return rc,
    };
    let mem = crate::kernel32::memory::LocalAlloc(0, 16) as *mut u8;
    if mem.is_null() {
        return err::ERROR_NOT_ENOUGH_MEMORY;
    }
    ptr::copy_nonoverlapping(id.as_ptr(), mem, 16);
    ptr::write_unaligned(active_policy_guid, mem.cast::<c_void>());
    0
}

pub(super) unsafe fn activate_guid(root: HANDLE, scheme: *const c_void) -> u32 {
    if !root.is_null() || scheme.is_null() {
        return err::ERROR_INVALID_PARAMETER;
    }
    if !readable_id(scheme) {
        return err::ERROR_NOACCESS;
    }
    let id = scheme.cast::<Id>().read_unaligned();
    set_active_in(&GUEST, id)
}

fn check_scheme_in(hives: &Hives, scheme: Option<Id>) -> Result<Id, u32> {
    match scheme {
        Some(id) => {
            if scheme_exists(hives, id)? {
                Ok(id)
            } else {
                Err(err::ERROR_FILE_NOT_FOUND)
            }
        }
        None => Err(err::ERROR_INVALID_PARAMETER),
    }
}

fn set_active_in(hives: &Hives, id: Id) -> u32 {
    with_records(|| {
        match scheme_exists(hives, id) {
            Ok(true) => (),
            Ok(false) => return err::ERROR_FILE_NOT_FOUND,
            Err(rc) => return rc,
        }
        hives.write_active_scheme_locked(SCHEMES, &format_guid_bare(&id))
    })
}

fn write_setting_in(
    hives: &Hives,
    source: Source,
    scheme_id: Id,
    subgroup: Id,
    setting: Id,
    value: u32,
) -> u32 {
    with_records(|| {
        match scheme_exists(hives, scheme_id) {
            Ok(true) => (),
            Ok(false) => return err::ERROR_FILE_NOT_FOUND,
            Err(rc) => return rc,
        }
        let Some(timer) = TIMERS
            .iter()
            .find(|t| t.subgroup == subgroup && t.setting == setting)
        else {
            return err::ERROR_FILE_NOT_FOUND;
        };
        match timer.enforced(hives, source) {
            Ok(None) => {
                hives.set_machine_dword(&timer.path_for(&format_guid_bare(&scheme_id)), source.key(), value)
            }
            Ok(Some(_)) => ERROR_ACCESS_DISABLED_BY_POLICY,
            Err(error) => error,
        }
    })
}

fn write_text_in(hives: &Hives, scheme_id: Id, value_name: &str, wide_z_bytes: &[u8]) -> u32 {
    with_records(|| {
        match scheme_exists(hives, scheme_id) {
            Ok(true) => (),
            Ok(false) => return err::ERROR_FILE_NOT_FOUND,
            Err(rc) => return rc,
        }
        hives.set_machine_text(
            &format!(r"{SCHEMES}\{}", format_guid_bare(&scheme_id)),
            value_name,
            wide_z_bytes,
        )
    })
}

fn allocate_unique_guid(hives: &Hives) -> Result<Id, u32> {
    for _ in 0..64 {
        let candidate = crate::misc::new_guid();
        if candidate != GUID_TYPICAL_POWER_SAVINGS && !scheme_exists(hives, candidate)? {
            return Ok(candidate);
        }
    }
    Err(err::ERROR_GEN_FAILURE)
}

fn duplicate_in(
    hives: &Hives,
    src: Id,
    dst: Option<Id>,
    host: impl FnOnce() -> Timeouts,
) -> Result<Id, u32> {
    with_records(|| {
        if !scheme_exists(hives, src)? {
            return Err(err::ERROR_FILE_NOT_FOUND);
        }
        let dest_id = match dst {
            Some(req) => {
                if scheme_exists(hives, req)? {
                    return Err(err::ERROR_ALREADY_EXISTS);
                }
                req
            }
            None => allocate_unique_guid(hives)?,
        };
        let src_key = format_guid_bare(&src);
        let dst_key = format_guid_bare(&dest_id);
        let src_root = format!(r"{SCHEMES}\{src_key}");
        let dst_root = format!(r"{SCHEMES}\{dst_key}");

        let rc = hives.create_machine_key(&dst_root);
        if rc != 0 {
            return Err(rc);
        }
        let result = (|| -> Result<(), u32> {
            match hives.machine_text(&src_root, "FriendlyName")? {
                Some(wide) => {
                    let bytes: Vec<u8> = wide.into_iter().flat_map(u16::to_le_bytes).collect();
                    let rc = hives.set_machine_text(&dst_root, "FriendlyName", &bytes);
                    if rc != 0 {
                        return Err(rc);
                    }
                }
                None if src == GUID_TYPICAL_POWER_SAVINGS => {
                    let rc = hives.set_machine_text(
                        &dst_root,
                        "FriendlyName",
                        &encode_utf16_z("Balanced"),
                    );
                    if rc != 0 {
                        return Err(rc);
                    }
                }
                None => (),
            }
            if let Some(wide) = hives.machine_text(&src_root, "Description")? {
                let bytes: Vec<u8> = wide.into_iter().flat_map(u16::to_le_bytes).collect();
                let rc = hives.set_machine_text(&dst_root, "Description", &bytes);
                if rc != 0 {
                    return Err(rc);
                }
            }
            // Copy all stored GUID subgroup/setting AC/DC values from the source scheme.
            for sub_name in hives.machine_subkeys(&src_root)? {
                let Some(sub_id) = parse_guid_bare(&sub_name) else {
                    continue;
                };
                let sub_key = format_guid_bare(&sub_id);
                let src_sub = format!(r"{src_root}\{sub_name}");
                for set_name in hives.machine_subkeys(&src_sub)? {
                    let Some(set_id) = parse_guid_bare(&set_name) else {
                        continue;
                    };
                    let set_key = format_guid_bare(&set_id);
                    let src_set = format!(r"{src_sub}\{set_name}");
                    let dst_set = format!(r"{dst_root}\{sub_key}\{set_key}");
                    for source in [Source::Ac, Source::Dc] {
                        if let Some(val) = hives.machine_dword(&src_set, source.key())? {
                            let rc = hives.set_machine_dword(&dst_set, source.key(), val);
                            if rc != 0 {
                                return Err(rc);
                            }
                        }
                    }
                }
            }
            // When duplicating Balanced, snapshot readable host timer defaults for any unset timer.
            if src == GUID_TYPICAL_POWER_SAVINGS {
                let timeouts = host();
                if let Some(active_src) = timeouts.source {
                    for timer in &TIMERS {
                        let dst_path = timer.path_for(&dst_key);
                        if hives.machine_dword(&dst_path, active_src.key())?.is_none() {
                            if let Ok(val) =
                                timeouts.value(active_src, Some(timer.subgroup), timer.setting)
                            {
                                let rc = hives.set_machine_dword(&dst_path, active_src.key(), val);
                                if rc != 0 {
                                    return Err(rc);
                                }
                            }
                        }
                    }
                }
            }
            Ok(())
        })();
        if let Err(rc) = result {
            let _ = hives.delete_machine_tree(&dst_root);
            return Err(rc);
        }
        if dest_id == GUID_TYPICAL_POWER_SAVINGS {
            deleted_defaults()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&hives.machine_id());
        }
        Ok(dest_id)
    })
}

fn delete_in(hives: &Hives, id: Id) -> u32 {
    with_records(|| {
        if active_scheme(hives) == Ok(id) {
            return err::ERROR_ACCESS_DENIED;
        }
        match scheme_exists(hives, id) {
            Ok(true) => (),
            Ok(false) => return err::ERROR_FILE_NOT_FOUND,
            Err(rc) => return rc,
        }
        let path = format!(r"{SCHEMES}\{}", format_guid_bare(&id));
        if id == GUID_TYPICAL_POWER_SAVINGS {
            let rc = hives.delete_machine_tree(&path);
            if rc != 0 && rc != err::ERROR_FILE_NOT_FOUND {
                return rc;
            }
            deleted_defaults()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(hives.machine_id());
            0
        } else {
            hives.delete_machine_tree(&path)
        }
    })
}

fn restore_default_in(hives: &Hives, id: Id) -> u32 {
    with_records(|| {
        if id != GUID_TYPICAL_POWER_SAVINGS {
            return err::ERROR_FILE_NOT_FOUND;
        }
        let path = format!(r"{SCHEMES}\{BALANCED_SCHEME}");
        let rc = hives.delete_machine_tree(&path);
        if rc != 0 && rc != err::ERROR_FILE_NOT_FOUND {
            return rc;
        }
        deleted_defaults()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&hives.machine_id());
        0
    })
}

fn restore_all_in(hives: &Hives) -> u32 {
    with_records(|| {
        let subkeys = match hives.machine_subkeys(SCHEMES) {
            Ok(list) => list,
            Err(rc) => return rc,
        };
        for name in subkeys {
            if parse_guid_bare(&name).is_some() {
                let rc = hives.delete_machine_tree(&format!(r"{SCHEMES}\{name}"));
                if rc != 0 && rc != err::ERROR_FILE_NOT_FOUND {
                    return rc;
                }
            }
        }
        deleted_defaults()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&hives.machine_id());
        applied_snapshots()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&hives.machine_id());
        hives.write_active_scheme_locked(SCHEMES, BALANCED_SCHEME)
    })
}

fn import_in(
    hives: &Hives,
    dst: Option<Id>,
    friendly_name: Option<&[u8]>,
    description: Option<&[u8]>,
    settings: &[(Id, Id, Option<u32>, Option<u32>)],
) -> Result<Id, u32> {
    with_records(|| {
        let dest_id = match dst {
            Some(req) => {
                if scheme_exists(hives, req)? {
                    return Err(err::ERROR_ALREADY_EXISTS);
                }
                req
            }
            None => allocate_unique_guid(hives)?,
        };
        let dst_key = format_guid_bare(&dest_id);
        let dst_root = format!(r"{SCHEMES}\{dst_key}");
        let rc = hives.create_machine_key(&dst_root);
        if rc != 0 {
            return Err(rc);
        }
        let result = (|| -> Result<(), u32> {
            if let Some(name) = friendly_name {
                let rc = hives.set_machine_text(&dst_root, "FriendlyName", name);
                if rc != 0 {
                    return Err(rc);
                }
            }
            if let Some(desc) = description {
                let rc = hives.set_machine_text(&dst_root, "Description", desc);
                if rc != 0 {
                    return Err(rc);
                }
            }
            for &(sub_id, set_id, ac, dc) in settings {
                let set_path = format!(
                    r"{dst_root}\{}\{}",
                    format_guid_bare(&sub_id),
                    format_guid_bare(&set_id)
                );
                if let Some(v) = ac {
                    let rc = hives.set_machine_dword(&set_path, Source::Ac.key(), v);
                    if rc != 0 {
                        return Err(rc);
                    }
                }
                if let Some(v) = dc {
                    let rc = hives.set_machine_dword(&set_path, Source::Dc.key(), v);
                    if rc != 0 {
                        return Err(rc);
                    }
                }
            }
            Ok(())
        })();
        if let Err(rc) = result {
            let _ = hives.delete_machine_tree(&dst_root);
            return Err(rc);
        }
        if dest_id == GUID_TYPICAL_POWER_SAVINGS {
            deleted_defaults()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&hives.machine_id());
        }
        Ok(dest_id)
    })
}

fn apply_in(
    hives: &Hives,
    host: impl FnOnce() -> Timeouts,
    mut notify: impl FnMut(Id, &[u8]),
) -> Result<(), u32> {
    let pending: Vec<(Id, Vec<u8>)> = with_records(|| -> Result<_, u32> {
        let active = active_scheme(hives)?;
        let timeouts = host();
        let active_source = timeouts.source.unwrap_or(Source::Ac);
        let active_key = format_guid_bare(&active);
        let timers = std::array::from_fn(|i| {
            let timer = &TIMERS[i];
            let read_one = |src: Source| -> Option<u32> {
                match timer.stored_for(hives, &active_key, src) {
                    Ok(Some(v)) => Some(v),
                    Ok(None) if active == GUID_TYPICAL_POWER_SAVINGS => {
                        timeouts.value(src, Some(timer.subgroup), timer.setting).ok()
                    }
                    _ => None,
                }
            };
            (read_one(Source::Ac), read_one(Source::Dc))
        });
        let snapshot = AppliedSnapshot {
            scheme: active,
            timers,
        };
        let mut map = applied_snapshots()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let prev = map.get(&hives.machine_id()).cloned();
        let mut events = Vec::new();
        for (i, timer) in TIMERS.iter().enumerate() {
            let new_val = match active_source {
                Source::Ac => snapshot.timers[i].0,
                Source::Dc => snapshot.timers[i].1,
            };
            let old_val = prev.as_ref().and_then(|p| match active_source {
                Source::Ac => p.timers[i].0,
                Source::Dc => p.timers[i].1,
            });
            if let Some(v) = new_val {
                if old_val != Some(v) {
                    events.push((timer.setting, v.to_le_bytes().to_vec()));
                }
            }
        }
        if prev.as_ref().is_some_and(|p| p.scheme != active) {
            events.push((GUID_POWERSCHEME_PERSONALITY, GUID_TYPICAL_POWER_SAVINGS.to_vec()));
        }
        map.insert(hives.machine_id(), snapshot);
        Ok(events)
    })?;
    // Deliver callbacks strictly after all internal locks are released.
    for (guid, payload) in pending {
        notify(guid, &payload);
    }
    Ok(())
}

pub(crate) fn cm_set_active(id: Id) -> u32 {
    set_active_in(&GUEST, id)
}

pub(crate) fn cm_write_index(
    source: Source,
    scheme: Id,
    subgroup: Id,
    setting: Id,
    value: u32,
) -> u32 {
    write_setting_in(&GUEST, source, scheme, subgroup, setting, value)
}

pub(crate) fn cm_write_text(scheme: Id, value_name: &str, wide_z_bytes: &[u8]) -> u32 {
    write_text_in(&GUEST, scheme, value_name, wide_z_bytes)
}

pub(crate) fn cm_duplicate(src: Id, dst: Option<Id>) -> Result<Id, u32> {
    duplicate_in(&GUEST, src, dst, load)
}

pub(crate) fn cm_delete(id: Id) -> u32 {
    delete_in(&GUEST, id)
}

pub(crate) fn cm_restore_default(id: Id) -> u32 {
    restore_default_in(&GUEST, id)
}

pub(crate) fn cm_restore_all() -> u32 {
    restore_all_in(&GUEST)
}

pub(crate) fn cm_import(
    dst: Option<Id>,
    friendly_name: Option<&[u8]>,
    description: Option<&[u8]>,
    settings: &[(Id, Id, Option<u32>, Option<u32>)],
) -> Result<Id, u32> {
    import_in(&GUEST, dst, friendly_name, description, settings)
}

pub(crate) fn cm_apply(notify: impl FnMut(Id, &[u8])) -> Result<(), u32> {
    apply_in(&GUEST, load, notify)
}

impl Timeouts {
    fn entries(&self) -> impl Iterator<Item = (&'static Timer, u32)> + '_ {
        TIMERS
            .iter()
            .zip(self.seconds)
            .filter_map(|(timer, value)| value.map(|v| (timer, v)))
    }

    fn value(&self, source: Source, subgroup: Option<Id>, setting: Id) -> Result<u32, u32> {
        if Some(source) != self.source {
            return Err(err::ERROR_FILE_NOT_FOUND);
        }
        self.entries()
            .find(|(timer, _)| Some(timer.subgroup) == subgroup && timer.setting == setting)
            .map(|(_, value)| value)
            .ok_or(err::ERROR_FILE_NOT_FOUND)
    }
}

fn available_for(hives: &Hives, scheme_id: Id, host: Timeouts) -> Vec<&'static Timer> {
    let scheme_key = format_guid_bare(&scheme_id);
    let balanced = scheme_id == GUID_TYPICAL_POWER_SAVINGS;
    TIMERS
        .iter()
        .zip(host.seconds)
        .filter_map(|(timer, seconds)| {
            // Only advertise entries for which at least one source has a
            // readable value. A provider transition can invalidate both.
            let visible = [Source::Ac, Source::Dc].into_iter().any(|source| {
                match timer.stored_for(hives, &scheme_key, source) {
                    Ok(Some(_)) => true,
                    Ok(None) => balanced && host.source == Some(source) && seconds.is_some(),
                    Err(_) => false,
                }
            });
            visible.then_some(timer)
        })
        .collect()
}

unsafe fn timer_with_scheme(
    hives: &Hives,
    root: HANDLE,
    scheme: *const c_void,
    subgroup: *const c_void,
    setting: *const c_void,
) -> Result<(Id, &'static Timer), u32> {
    if !root.is_null() || setting.is_null() {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    if !readable_id(scheme) || !readable_id(subgroup) || !readable_id(setting) {
        return Err(err::ERROR_NOACCESS);
    }
    let scheme_id = check_scheme_in(hives, read_guid_bytes(scheme.cast()))?;
    let group = read_guid_bytes(subgroup.cast());
    let id = setting.cast::<Id>().read_unaligned();
    let timer = TIMERS
        .iter()
        .find(|t| group == Some(t.subgroup) && id == t.setting)
        .ok_or(err::ERROR_FILE_NOT_FOUND)?;
    Ok((scheme_id, timer))
}

pub(super) unsafe fn write_index(
    hives: &Hives,
    source: Source,
    root: HANDLE,
    scheme: *const c_void,
    subgroup: *const c_void,
    setting: *const c_void,
    value: u32,
) -> u32 {
    if !root.is_null() || setting.is_null() {
        return err::ERROR_INVALID_PARAMETER;
    }
    if !readable_id(scheme) || !readable_id(subgroup) || !readable_id(setting) {
        return err::ERROR_NOACCESS;
    }
    let Some(scheme_id) = read_guid_bytes(scheme.cast()) else {
        return err::ERROR_INVALID_PARAMETER;
    };
    let Some(group) = read_guid_bytes(subgroup.cast()) else {
        return err::ERROR_FILE_NOT_FOUND;
    };
    let id = setting.cast::<Id>().read_unaligned();
    write_setting_in(hives, source, scheme_id, group, id, value)
}

unsafe fn write_bytes(data: &[u8], buf: *mut u8, size: *mut u32) -> u32 {
    if size.is_null() {
        return err::ERROR_INVALID_PARAMETER;
    }
    if !accessible(size, true) {
        return err::ERROR_NOACCESS;
    }
    let short = !buf.is_null() && (size.read_unaligned() as usize) < data.len();
    if !short
        && !buf.is_null()
        && crate::kernel32::memory::inaccessible(buf as usize, data.len(), true).is_some()
    {
        return err::ERROR_NOACCESS;
    }
    size.write_unaligned(data.len() as u32);
    if short {
        return err::ERROR_MORE_DATA;
    }
    if !buf.is_null() {
        ptr::copy_nonoverlapping(data.as_ptr(), buf, data.len());
    }
    0
}

fn select_in(
    hives: &Hives,
    scheme: Option<Id>,
    subgroup: Option<Id>,
    accessor: u32,
    index: u32,
    host: impl FnOnce() -> Timeouts,
) -> Result<Id, u32> {
    match accessor {
        ACCESS_SCHEME => list_schemes(hives)?
            .get(index as usize)
            .copied()
            .ok_or(err::ERROR_NO_MORE_ITEMS),
        ACCESS_SUBGROUP | ACCESS_INDIVIDUAL_SETTING => {
            let scheme_id = check_scheme_in(hives, scheme)?;
            let timers = available_for(hives, scheme_id, host());
            let result = timers
                .into_iter()
                .filter_map(|timer| {
                    if accessor == ACCESS_SUBGROUP {
                        Some(timer.subgroup)
                    } else if subgroup == Some(timer.subgroup) {
                        Some(timer.setting)
                    } else {
                        None
                    }
                })
                .nth(index as usize);
            result.ok_or(err::ERROR_NO_MORE_ITEMS)
        }
        _ => Err(err::ERROR_INVALID_PARAMETER),
    }
}

pub(super) unsafe fn enumerate(
    root: HANDLE,
    scheme: *const c_void,
    subgroup: *const c_void,
    accessor: u32,
    index: u32,
    buf: *mut u8,
    size: *mut u32,
) -> u32 {
    if !root.is_null() || size.is_null() {
        return err::ERROR_INVALID_PARAMETER;
    }
    // Do not touch GUID arguments ignored by this accessor.
    if !accessible(size, true)
        || (matches!(accessor, ACCESS_SUBGROUP | ACCESS_INDIVIDUAL_SETTING) && !readable_id(scheme))
        || (accessor == ACCESS_INDIVIDUAL_SETTING && !readable_id(subgroup))
    {
        return err::ERROR_NOACCESS;
    }
    let scheme = match accessor {
        ACCESS_SUBGROUP | ACCESS_INDIVIDUAL_SETTING => read_guid_bytes(scheme.cast()),
        _ => None,
    };
    let group = if accessor == ACCESS_INDIVIDUAL_SETTING {
        read_guid_bytes(subgroup.cast())
    } else {
        None
    };
    match with_records(|| select_in(&GUEST, scheme, group, accessor, index, load)) {
        // PowerEnumerate returns MORE_DATA on sizing probes. The related
        // PowerRead* APIs return SUCCESS for a null output buffer.
        Ok(id) if buf.is_null() => {
            size.write_unaligned(id.len() as u32);
            err::ERROR_MORE_DATA
        }
        Ok(id) => write_bytes(&id, buf, size),
        Err(error) => error,
    }
}

pub(super) unsafe fn friendly_name(
    root: HANDLE,
    scheme: *const c_void,
    subgroup: *const c_void,
    setting: *const c_void,
    buf: *mut u8,
    size: *mut u32,
) -> u32 {
    if !root.is_null() || size.is_null() {
        return err::ERROR_INVALID_PARAMETER;
    }
    if !accessible(size, true)
        || !readable_id(scheme)
        || !readable_id(subgroup)
        || !readable_id(setting)
    {
        return err::ERROR_NOACCESS;
    }
    let scheme_id = if !scheme.is_null() || (subgroup.is_null() && setting.is_null()) {
        match with_records(|| check_scheme_in(&GUEST, read_guid_bytes(scheme.cast()))) {
            Ok(id) => Some(id),
            Err(error) => return error,
        }
    } else {
        None
    };
    let wide: Vec<u8> = if subgroup.is_null() && setting.is_null() {
        let sid = scheme_id.unwrap();
        let path = format!(r"{SCHEMES}\{}", format_guid_bare(&sid));
        match with_records(|| GUEST.machine_text(&path, "FriendlyName")) {
            Ok(Some(units)) => units.into_iter().flat_map(u16::to_le_bytes).collect(),
            Ok(None) if sid == GUID_TYPICAL_POWER_SAVINGS => encode_utf16_z("Balanced"),
            Ok(None) => return err::ERROR_FILE_NOT_FOUND,
            Err(error) => return error,
        }
    } else {
        let group = read_guid_bytes(subgroup.cast());
        let id = read_guid_bytes(setting.cast());
        let sid = scheme_id.unwrap_or(GUID_TYPICAL_POWER_SAVINGS);
        let timers = with_records(|| available_for(&GUEST, sid, load()));
        let found = timers.into_iter().find_map(|timer| {
            if Some(timer.subgroup) != group {
                None
            } else if id.is_none() {
                Some(timer.subgroup_name)
            } else if id == Some(timer.setting) {
                Some(timer.name)
            } else {
                None
            }
        });
        let Some(name) = found else {
            return err::ERROR_FILE_NOT_FOUND;
        };
        encode_utf16_z(name)
    };
    write_bytes(&wide, buf, size)
}

pub(super) unsafe fn index(
    source: Source,
    root: HANDLE,
    scheme: *const c_void,
    subgroup: *const c_void,
    setting: *const c_void,
    out: *mut u32,
) -> u32 {
    if out.is_null() {
        return err::ERROR_INVALID_PARAMETER;
    }
    if !accessible(out, true) {
        return err::ERROR_NOACCESS;
    }
    let result = with_records(|| {
        let (scheme_id, t) = timer_with_scheme(&GUEST, root, scheme, subgroup, setting)?;
        t.read_for(&GUEST, scheme_id, source, load)
    });
    match result {
        Ok(value) => {
            out.write_unaligned(value);
            0
        }
        Err(error) => error,
    }
}

pub(super) unsafe fn value(
    source: Source,
    root: HANDLE,
    scheme: *const c_void,
    subgroup: *const c_void,
    setting: *const c_void,
    ty: *mut u32,
    buf: *mut u8,
    size: *mut u32,
) -> u32 {
    if size.is_null() {
        return err::ERROR_INVALID_PARAMETER;
    }
    let mut index_value = 0;
    let rc = index(source, root, scheme, subgroup, setting, &mut index_value);
    if rc != 0 {
        return rc;
    }
    write_value(index_value, ty, buf, size)
}

unsafe fn write_value(index_value: u32, ty: *mut u32, buf: *mut u8, size: *mut u32) -> u32 {
    if !ty.is_null() && !accessible(ty, true) {
        return err::ERROR_NOACCESS;
    }
    let rc = write_bytes(&index_value.to_le_bytes(), buf, size);
    if !ty.is_null() && matches!(rc, 0 | err::ERROR_MORE_DATA) {
        ty.write_unaligned(REG_DWORD);
    }
    rc
}

#[cfg(test)]
mod tests {
    use super::super::*;
    use super::*;

    #[test]
    fn writes_keep_sources_separate_and_respect_guest_policy() {
        policy::tests::fixture("Timers", |hives| unsafe {
            let sleep = &TIMERS[2];
            let mut ids = [0u8; 49];
            ids[1..17].copy_from_slice(&GUID_TYPICAL_POWER_SAVINGS);
            ids[17..33].copy_from_slice(&sleep.subgroup);
            ids[33..].copy_from_slice(&sleep.setting);
            let scheme = ids.as_ptr().add(1).cast();
            let group = ids.as_ptr().add(17).cast();
            let setting = ids.as_ptr().add(33).cast();
            let write =
                |source, value| write_index(hives, source, NULL, scheme, group, setting, value);
            let no_host =
                || -> Timeouts { panic!("explicit record must be read before host state") };
            let measured = || Timeouts {
                source: Some(Source::Dc),
                seconds: [None, None, Some(120)],
            };
            assert!(available_for(hives, GUID_TYPICAL_POWER_SAVINGS, Timeouts::default()).is_empty());
            assert_eq!(
                sleep.read_for(hives, GUID_TYPICAL_POWER_SAVINGS, Source::Ac, measured),
                Err(err::ERROR_FILE_NOT_FOUND)
            );
            assert_eq!(sleep.read_for(hives, GUID_TYPICAL_POWER_SAVINGS, Source::Dc, measured), Ok(120));
            assert_eq!(write(Source::Ac, 0), 0);
            assert_eq!(sleep.read_for(hives, GUID_TYPICAL_POWER_SAVINGS, Source::Ac, no_host), Ok(0));
            assert_eq!(sleep.read_for(hives, GUID_TYPICAL_POWER_SAVINGS, Source::Dc, measured), Ok(120));
            assert_eq!(
                select_in(
                    hives,
                    Some(GUID_TYPICAL_POWER_SAVINGS),
                    None,
                    ACCESS_SUBGROUP,
                    0,
                    Timeouts::default
                ),
                Ok(sleep.subgroup)
            );
            assert_eq!(
                select_in(
                    hives,
                    Some(GUID_TYPICAL_POWER_SAVINGS),
                    Some(sleep.subgroup),
                    ACCESS_INDIVIDUAL_SETTING,
                    0,
                    Timeouts::default
                ),
                Ok(sleep.setting)
            );
            assert_eq!(write(Source::Dc, 306), 0);
            assert_eq!(sleep.read_for(hives, GUID_TYPICAL_POWER_SAVINGS, Source::Dc, no_host), Ok(306));
            let stored = r"SYSTEM\CurrentControlSet\Control\Power\User\PowerSchemes\381b4222-f694-41f0-9685-ff5bb260df2e\238c9fa8-0aad-41ed-83f4-97be242c8f20\29f6c1db-86da-48c5-9fdb-f2b67b1f44da";
            assert_eq!(hives.machine_dword(stored, "ACSettingIndex"), Ok(Some(0)));
            assert_eq!(hives.machine_dword(stored, "DCSettingIndex"), Ok(Some(306)));
            let enforced = r"Software\Policies\Microsoft\Power\PowerSettings\29F6C1DB-86DA-48C5-9FDB-F2B67B1F44DA";
            assert_eq!(hives.set_machine_dword(enforced, "DCSettingIndex", 900), 0);
            assert_eq!(sleep.read_for(hives, GUID_TYPICAL_POWER_SAVINGS, Source::Dc, no_host), Ok(900));
            assert_eq!(write(Source::Dc, 0), ERROR_ACCESS_DISABLED_BY_POLICY);
            assert_eq!(hives.machine_dword(stored, "DCSettingIndex"), Ok(Some(306)));
            assert_eq!(write(Source::Ac, u32::MAX), 0);
            assert_eq!(sleep.read_for(hives, GUID_TYPICAL_POWER_SAVINGS, Source::Ac, no_host), Ok(u32::MAX));
            assert_eq!(hives.machine_dword(SCHEMES, "ActivePowerScheme"), Ok(None));
            let mut legacy_active = u32::MAX;
            assert_eq!(hives.active(&mut legacy_active), 0);
            assert_eq!(crate::teb::last_error(), err::ERROR_FILE_NOT_FOUND);
            assert_eq!(legacy_active, u32::MAX);
        });
    }

    #[test]
    fn timer_writer_exports_reject_unsupported_roots_schemes_and_settings() {
        type Writer = unsafe extern "win64" fn(
            HANDLE,
            *const c_void,
            *const c_void,
            *const c_void,
            u32,
        ) -> u32;
        let writers: [(&str, Writer); 2] = [
            ("PowerWriteACValueIndex", PowerWriteACValueIndex),
            ("PowerWriteDCValueIndex", PowerWriteDCValueIndex),
        ];
        let balanced = GUID_TYPICAL_POWER_SAVINGS.as_ptr().cast();
        let group = TIMERS[1].subgroup.as_ptr().cast();
        let setting = TIMERS[1].setting.as_ptr().cast();
        let other = TIMERS[0].subgroup.as_ptr().cast();
        for (name, writer) in writers {
            assert_eq!(
                crate::lookup("powrprof.dll", name),
                Some(writer as *const ())
            );
            unsafe {
                assert_eq!(
                    writer(INVALID_HANDLE_VALUE, balanced, group, setting, 20),
                    err::ERROR_INVALID_PARAMETER
                );
                assert_eq!(
                    writer(NULL, ptr::null(), group, setting, 20),
                    err::ERROR_INVALID_PARAMETER
                );
                assert_eq!(
                    writer(NULL, other, group, setting, 20),
                    err::ERROR_FILE_NOT_FOUND
                );
                assert_eq!(
                    writer(NULL, balanced, other, setting, 20),
                    err::ERROR_FILE_NOT_FOUND
                );
                assert_eq!(
                    writer(NULL, balanced, group, ptr::null(), 20),
                    err::ERROR_INVALID_PARAMETER
                );
            }
        }
    }

    #[test]
    fn inaccessible_outputs_and_ignored_guids_are_distinct() {
        unsafe {
            let bad = usize::MAX as *mut u8;
            let invalid = bad.cast::<c_void>().cast_const();
            let mut size = 18;
            let mut ty = 9;
            assert_eq!(
                write_value(120, &mut ty, bad, &mut size),
                err::ERROR_NOACCESS
            );
            assert_eq!((ty, size), (9, 18));
            assert_eq!(
                write_value(120, bad.cast(), ptr::null_mut(), &mut size),
                err::ERROR_NOACCESS
            );
            assert_eq!(size, 18);
            let mut bytes = [0xabu8; 18];
            let buf = bytes.as_mut_ptr();
            assert_eq!(
                PowerEnumerate(NULL, invalid, invalid, ACCESS_SUBGROUP, 0, buf, &mut size),
                err::ERROR_NOACCESS
            );
            assert_eq!(
                PowerReadFriendlyName(NULL, invalid, ptr::null(), ptr::null(), buf, &mut size),
                err::ERROR_NOACCESS
            );
            assert_eq!((bytes, size), ([0xab; 18], 18));
            assert_eq!(
                PowerEnumerate(NULL, invalid, invalid, ACCESS_SCHEME, 0, buf, &mut size),
                0
            );
            assert_eq!(bytes[..16], GUID_TYPICAL_POWER_SAVINGS);
            assert_eq!(bytes[16..], [0xab; 2]);
            assert_eq!(size, 16);
        }
    }

    #[test]
    fn value_sizing_and_unaligned_dword_writes() {
        unsafe {
            let mut raw = [0xa5u8; 16];
            let ty = raw.as_mut_ptr().add(1).cast::<u32>();
            let size = raw.as_mut_ptr().add(5).cast::<u32>();
            let buf = raw.as_mut_ptr().add(9);
            size.write_unaligned(0);
            assert_eq!(write_value(720, ty, ptr::null_mut(), size), 0);
            assert_eq!(ty.read_unaligned(), REG_DWORD);
            assert_eq!(size.read_unaligned(), 4);
            size.write_unaligned(3);
            assert_eq!(write_value(720, ty, buf, size), err::ERROR_MORE_DATA);
            assert_eq!(size.read_unaligned(), 4);
            assert_eq!(raw[9..], [0xa5; 7]);
            assert_eq!(write_value(720, ptr::null_mut(), buf, size), 0);
            assert_eq!(buf.cast::<u32>().read_unaligned(), 720);
            assert_eq!(raw[0], 0xa5);
            assert_eq!(raw[13..], [0xa5; 3]);
        }
    }

    #[test]
    fn settings_are_scoped_to_the_measured_source() {
        assert!(provider(Supply::from_name(b"AC Power")) == Some(Source::Ac));
        assert!(provider(Supply::from_name(b"Battery Power")) == Some(Source::Dc));
        assert!(provider(Supply::from_name(b"UPS Power")).is_none());
        assert!(provider(Supply::from_name(b"")).is_none());
        let query = || Timeouts {
            source: Some(Source::Dc),
            seconds: [seconds(0), None, seconds(12)],
        };
        let id = Some(GUID_TYPICAL_POWER_SAVINGS);
        policy::tests::fixture("Transition", |hives| {
            let interrupted = Timeouts {
                source: None,
                ..query()
            };
            assert!(available_for(hives, GUID_TYPICAL_POWER_SAVINGS, interrupted).is_empty());
            assert_eq!(available_for(hives, GUID_TYPICAL_POWER_SAVINGS, query()).len(), 2);
        });
        assert_eq!(seconds(usize::MAX), None);
        assert_eq!(seconds(u32::MAX as usize / 60 + 1), None);
        let group = Some(TIMERS[2].subgroup);
        let setting = TIMERS[2].setting;
        policy::tests::fixture("EnumerateTimers", |hives| {
            assert_eq!(
                select_in(hives, id, None, ACCESS_SUBGROUP, 1, query),
                Ok(TIMERS[2].subgroup)
            );
            assert_eq!(
                select_in(hives, id, None, ACCESS_SUBGROUP, 2, query),
                Err(err::ERROR_NO_MORE_ITEMS)
            );
            assert_eq!(
                select_in(hives, id, group, ACCESS_INDIVIDUAL_SETTING, 0, query),
                Ok(setting)
            );
        });
        assert_eq!(query().value(Source::Dc, group, setting), Ok(720));
        assert_eq!(
            query().value(Source::Ac, group, setting),
            Err(err::ERROR_FILE_NOT_FOUND)
        );
        assert_eq!(
            query().value(Source::Dc, Some(TIMERS[0].subgroup), TIMERS[0].setting),
            Ok(0)
        );
        assert_eq!(
            query().value(Source::Dc, Some(TIMERS[1].subgroup), TIMERS[1].setting),
            Err(err::ERROR_FILE_NOT_FOUND)
        );
    }

    #[test]
    fn enumerate_and_name_only_the_runtime_scheme() {
        unsafe {
            let null = ptr::null();
            let mut n = [0xcdu8; 6];
            let size = n.as_mut_ptr().add(1).cast::<u32>();
            let mut bytes = [0xcdu8; 20];
            let buf = bytes.as_mut_ptr().add(1);
            assert_eq!(
                PowerEnumerate(NULL, null, null, ACCESS_SCHEME, 0, ptr::null_mut(), size),
                err::ERROR_MORE_DATA
            );
            assert_eq!(size.read_unaligned(), 16);
            size.write_unaligned(15);
            assert_eq!(
                PowerEnumerate(NULL, null, null, ACCESS_SCHEME, 0, buf, size),
                err::ERROR_MORE_DATA
            );
            assert_eq!(size.read_unaligned(), 16);
            assert_eq!(bytes, [0xcd; 20]);
            assert_eq!(
                PowerEnumerate(NULL, null, null, ACCESS_SCHEME, 0, buf, size),
                0
            );
            assert_eq!(bytes[1..17], GUID_TYPICAL_POWER_SAVINGS);
            assert_eq!(
                PowerEnumerate(NULL, null, null, ACCESS_SCHEME, 1, buf, size),
                err::ERROR_NO_MORE_ITEMS
            );
            assert_eq!(
                PowerEnumerate(NULL, null, null, u32::MAX, 0, buf, size),
                err::ERROR_INVALID_PARAMETER
            );
            let id = buf.cast();
            assert_eq!(
                PowerReadFriendlyName(NULL, id, null, null, ptr::null_mut(), size),
                0
            );
            assert_eq!(size.read_unaligned(), 18);
            assert_eq!(PowerReadFriendlyName(NULL, id, null, null, buf, size), 0);
            assert_eq!(&bytes[1..19], b"B\0a\0l\0a\0n\0c\0e\0d\0\0\0");
            assert_eq!((n[0], n[5], bytes[0], bytes[19]), (0xcd, 0xcd, 0xcd, 0xcd));
            assert_eq!(
                PowerReadFriendlyName(NULL, id, null, null, buf, size),
                err::ERROR_FILE_NOT_FOUND
            );
        }
    }

    #[test]
    fn power_value_exports_reject_unknown_guids_without_writes() {
        type ReadValue = unsafe extern "win64" fn(
            HANDLE,
            *const c_void,
            *const c_void,
            *const c_void,
            *mut u32,
            *mut u8,
            *mut u32,
        ) -> u32;
        let exports: [(&str, ReadValue); 2] = [
            ("PowerReadACValue", PowerReadACValue),
            ("PowerReadDCValue", PowerReadDCValue),
        ];
        let id = GUID_TYPICAL_POWER_SAVINGS.as_ptr().cast();
        for (name, function) in exports {
            assert_eq!(
                crate::lookup("powrprof.dll", name),
                Some(function as *const ())
            );
            unsafe {
                let mut ty = 7;
                let mut buf = [0xaa; 4];
                let mut size = 4;
                assert_eq!(
                    function(NULL, id, id, id, &mut ty, buf.as_mut_ptr(), &mut size),
                    err::ERROR_FILE_NOT_FOUND
                );
                assert_eq!((ty, buf, size), (7, [0xaa; 4], 4));
                assert_eq!(
                    function(NULL, id, id, id, &mut ty, ptr::null_mut(), ptr::null_mut()),
                    err::ERROR_INVALID_PARAMETER
                );
            }
        }
        assert_eq!(
            crate::lookup("powrprof.dll", "PowerEnumerate"),
            Some(PowerEnumerate as *const ())
        );
    }
}
