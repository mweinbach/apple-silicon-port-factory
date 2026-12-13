//! Timer settings of the runtime's Balanced scheme.
//!
//! Windows SDK winnt.h (GUIDs), powrprof.h (POWER_DATA_ACCESSOR) and
//! powersetting.h. PowerWrite[AC/DC]ValueIndex stores a pending value in
//! the process-local Windows registry. It never activates a scheme or
//! changes native settings. Without a guest record, the host supplies
//! timers for its active power source only.

#[cfg(any(target_os = "macos", test))]
use super::battery::Supply;
use super::policy::{Hives, GUEST, REG_DWORD};
use super::{accessible, BALANCED_SCHEME, GUID_TYPICAL_POWER_SAVINGS};
use crate::com::{guid, read_guid_bytes};
use crate::types::*;
use std::ffi::c_void;
use std::ptr;

const ACCESS_SCHEME: u32 = 16;
const ACCESS_SUBGROUP: u32 = 17;
const ACCESS_INDIVIDUAL_SETTING: u32 = 18;
const ERROR_ACCESS_DISABLED_BY_POLICY: u32 = 1260;
const SCHEMES: &str = r"SYSTEM\CurrentControlSet\Control\Power\User\PowerSchemes";
const OVERRIDES: &str = r"SOFTWARE\Policies\Microsoft\Power\PowerSettings";

type Id = [u8; 16];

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

    fn path(&self) -> String {
        format!(
            r"{SCHEMES}\{BALANCED_SCHEME}\{}\{}",
            self.subgroup_key, self.setting_key
        )
    }

    fn enforced(&self, hives: &Hives, source: Source) -> Result<Option<u32>, u32> {
        let key = format!(r"{OVERRIDES}\{}", self.setting_key);
        hives.machine_dword(&key, source.key())
    }

    fn stored(&self, hives: &Hives, source: Source) -> Result<Option<u32>, u32> {
        if let Some(enforced) = self.enforced(hives, source)? {
            return Ok(Some(enforced));
        }
        hives.machine_dword(&self.path(), source.key())
    }

    fn read(
        &self,
        hives: &Hives,
        source: Source,
        host: impl FnOnce() -> Timeouts,
    ) -> Result<u32, u32> {
        match self.stored(hives, source)? {
            Some(value) => Ok(value),
            None => host().value(source, Some(self.subgroup), self.setting),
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
pub(super) enum Source {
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

pub(super) unsafe fn activate_guid(root: HANDLE, scheme: *const c_void) -> u32 {
    if !root.is_null() || scheme.is_null() {
        return err::ERROR_INVALID_PARAMETER;
    }
    if !readable_id(scheme) {
        return err::ERROR_NOACCESS;
    }
    if let Err(error) = check_scheme(Some(scheme.cast::<Id>().read_unaligned())) {
        return error;
    }
    super::policy::GUEST.select_balanced(SCHEMES, BALANCED_SCHEME)
}

fn check_scheme(scheme: Option<Id>) -> Result<(), u32> {
    match scheme {
        Some(GUID_TYPICAL_POWER_SAVINGS) => Ok(()),
        Some(_) => Err(err::ERROR_FILE_NOT_FOUND),
        None => Err(err::ERROR_INVALID_PARAMETER),
    }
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

fn available(hives: &Hives, host: Timeouts) -> Vec<&'static Timer> {
    TIMERS
        .iter()
        .zip(host.seconds)
        .filter_map(|(timer, seconds)| {
            // Only advertise entries for which at least one source has a
            // readable value. A provider transition can invalidate both.
            let visible = [Source::Ac, Source::Dc].into_iter().any(|source| {
                match timer.stored(hives, source) {
                    Ok(Some(_)) => true,
                    Ok(None) => host.source == Some(source) && seconds.is_some(),
                    Err(_) => false,
                }
            });
            visible.then_some(timer)
        })
        .collect()
}

unsafe fn timer(
    root: HANDLE,
    scheme: *const c_void,
    subgroup: *const c_void,
    setting: *const c_void,
) -> Result<&'static Timer, u32> {
    if !root.is_null() || setting.is_null() {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    if !readable_id(scheme) || !readable_id(subgroup) || !readable_id(setting) {
        return Err(err::ERROR_NOACCESS);
    }
    check_scheme(read_guid_bytes(scheme.cast()))?;
    let group = read_guid_bytes(subgroup.cast());
    let id = setting.cast::<Id>().read_unaligned();
    TIMERS
        .iter()
        .find(|t| group == Some(t.subgroup) && id == t.setting)
        .ok_or(err::ERROR_FILE_NOT_FOUND)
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
    let timer = match timer(root, scheme, subgroup, setting) {
        Ok(t) => t,
        Err(rc) => return rc,
    };
    match timer.enforced(hives, source) {
        Ok(None) => hives.set_machine_dword(&timer.path(), source.key(), value),
        Ok(Some(_)) => ERROR_ACCESS_DISABLED_BY_POLICY,
        Err(error) => error,
    }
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

fn select(
    scheme: Option<Id>,
    subgroup: Option<Id>,
    accessor: u32,
    index: u32,
    query: impl FnOnce() -> Vec<&'static Timer>,
) -> Result<Id, u32> {
    match accessor {
        ACCESS_SCHEME => {
            if index == 0 {
                Ok(GUID_TYPICAL_POWER_SAVINGS)
            } else {
                Err(err::ERROR_NO_MORE_ITEMS)
            }
        }
        ACCESS_SUBGROUP | ACCESS_INDIVIDUAL_SETTING => {
            check_scheme(scheme)?;
            let timers = query();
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
    match select(scheme, group, accessor, index, || available(&GUEST, load())) {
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
    if !scheme.is_null() || (subgroup.is_null() && setting.is_null()) {
        if let Err(error) = check_scheme(read_guid_bytes(scheme.cast())) {
            return error;
        }
    }
    let name = if subgroup.is_null() && setting.is_null() {
        "Balanced"
    } else {
        let group = read_guid_bytes(subgroup.cast());
        let id = read_guid_bytes(setting.cast());
        let timers = available(&GUEST, load());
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
        name
    };
    let wide: Vec<u8> = name
        .encode_utf16()
        .chain([0])
        .flat_map(u16::to_le_bytes)
        .collect();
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
    match timer(root, scheme, subgroup, setting).and_then(|t| t.read(&GUEST, source, load)) {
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
            assert!(available(hives, Timeouts::default()).is_empty());
            assert_eq!(
                sleep.read(hives, Source::Ac, measured),
                Err(err::ERROR_FILE_NOT_FOUND)
            );
            assert_eq!(sleep.read(hives, Source::Dc, measured), Ok(120));
            assert_eq!(write(Source::Ac, 0), 0);
            assert_eq!(sleep.read(hives, Source::Ac, no_host), Ok(0));
            assert_eq!(sleep.read(hives, Source::Dc, measured), Ok(120));
            let visible = || available(hives, Timeouts::default());
            assert_eq!(
                select(
                    Some(GUID_TYPICAL_POWER_SAVINGS),
                    None,
                    ACCESS_SUBGROUP,
                    0,
                    visible
                ),
                Ok(sleep.subgroup)
            );
            assert_eq!(
                select(
                    Some(GUID_TYPICAL_POWER_SAVINGS),
                    Some(sleep.subgroup),
                    ACCESS_INDIVIDUAL_SETTING,
                    0,
                    visible
                ),
                Ok(sleep.setting)
            );
            assert_eq!(write(Source::Dc, 306), 0);
            assert_eq!(sleep.read(hives, Source::Dc, no_host), Ok(306));
            let stored = r"SYSTEM\CurrentControlSet\Control\Power\User\PowerSchemes\381b4222-f694-41f0-9685-ff5bb260df2e\238c9fa8-0aad-41ed-83f4-97be242c8f20\29f6c1db-86da-48c5-9fdb-f2b67b1f44da";
            assert_eq!(hives.machine_dword(stored, "ACSettingIndex"), Ok(Some(0)));
            assert_eq!(hives.machine_dword(stored, "DCSettingIndex"), Ok(Some(306)));
            let enforced = r"Software\Policies\Microsoft\Power\PowerSettings\29F6C1DB-86DA-48C5-9FDB-F2B67B1F44DA";
            assert_eq!(hives.set_machine_dword(enforced, "DCSettingIndex", 900), 0);
            assert_eq!(sleep.read(hives, Source::Dc, no_host), Ok(900));
            assert_eq!(write(Source::Dc, 0), ERROR_ACCESS_DISABLED_BY_POLICY);
            assert_eq!(hives.machine_dword(stored, "DCSettingIndex"), Ok(Some(306)));
            assert_eq!(write(Source::Ac, u32::MAX), 0);
            assert_eq!(sleep.read(hives, Source::Ac, no_host), Ok(u32::MAX));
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
        let visible = || query().entries().map(|(timer, _)| timer).collect();
        let id = Some(GUID_TYPICAL_POWER_SAVINGS);
        policy::tests::fixture("Transition", |hives| {
            let interrupted = Timeouts {
                source: None,
                ..query()
            };
            assert!(available(hives, interrupted).is_empty());
            assert_eq!(available(hives, query()).len(), 2);
        });
        assert_eq!(seconds(usize::MAX), None);
        assert_eq!(seconds(u32::MAX as usize / 60 + 1), None);
        assert_eq!(
            select(id, None, ACCESS_SUBGROUP, 1, visible),
            Ok(TIMERS[2].subgroup)
        );
        assert_eq!(
            select(id, None, ACCESS_SUBGROUP, 2, visible),
            Err(err::ERROR_NO_MORE_ITEMS)
        );
        let group = Some(TIMERS[2].subgroup);
        let setting = TIMERS[2].setting;
        assert_eq!(
            select(id, group, ACCESS_INDIVIDUAL_SETTING, 0, visible),
            Ok(setting)
        );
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
