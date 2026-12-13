//! Power capability projection and guest registry access to legacy power policy.
//!
//! Registry lookup, access masks and spindown defaults adapted from Wine
//! 12.0-rc2 dlls/powrprof/powrprof.c, Copyright (C) 2005 Benjamin Cutler.
//! SPDX-License-Identifier: LGPL-2.1-or-later (see LICENSE-LGPL-2.1).
//!
//! Windows SDK powerbase.h, powrprof.h and winnt.h. No calls in this module
//! request a power transition or change the host's power preferences.

mod store;

use super::{accessible, battery::Batteries};
use crate::advapi32;
use crate::strings::to_wide_z;
use crate::types::*;
use std::ptr;

pub(super) const CAPABILITIES_SIZE: usize = 76;

// IOPM.h defines kAppleClamshellStateKey on the root power domain. Both
// boolean values imply a lid. An absent property does not. Modern model
// identifiers can be the same family for desktop and portable Macs.
#[cfg(target_os = "macos")]
pub(super) fn lid_present() -> bool {
    use std::ffi::{c_char, c_void};
    type CFRef = *const c_void;
    #[link(name = "IOKit", kind = "framework")]
    extern "C" {
        fn IOServiceMatching(name: *const c_char) -> CFRef;
        fn IOServiceGetMatchingService(port: u32, matching: CFRef) -> u32;
        fn IORegistryEntryCreateCFProperty(
            entry: u32,
            key: CFRef,
            alloc: CFRef,
            options: u32,
        ) -> CFRef;
        fn IOObjectRelease(object: u32) -> i32;
    }
    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        fn CFStringCreateWithCString(alloc: CFRef, string: *const c_char, encoding: u32) -> CFRef;
        fn CFGetTypeID(object: CFRef) -> usize;
        fn CFBooleanGetTypeID() -> usize;
        fn CFRelease(object: CFRef);
    }
    unsafe {
        let matching = IOServiceMatching(c"IOPMrootDomain".as_ptr());
        if matching.is_null() {
            return false;
        }
        let domain = IOServiceGetMatchingService(0, matching);
        if domain == 0 {
            return false;
        }
        let key =
            CFStringCreateWithCString(ptr::null(), c"AppleClamshellState".as_ptr(), 0x0800_0100);
        let property = if key.is_null() {
            ptr::null()
        } else {
            let property = IORegistryEntryCreateCFProperty(domain, key, ptr::null(), 0);
            CFRelease(key);
            property
        };
        IOObjectRelease(domain);
        if property.is_null() {
            return false;
        }
        let present = CFGetTypeID(property) == CFBooleanGetTypeID();
        CFRelease(property);
        present
    }
}

#[cfg(not(target_os = "macos"))]
pub(super) fn lid_present() -> bool {
    false
}

// These are the Windows-visible states, shared between the IsPwr* queries
// and SYSTEM_POWER_CAPABILITIES. Do not infer ACPI S1/S2, hibernation, soft-off,
// throttle percentages or a Windows hibernation file from the host model.
#[derive(Default)]
pub(super) struct PowerStates {
    standby: bool,
    hibernate: bool,
    soft_off: bool,
    hiber_file: bool,
}

impl PowerStates {
    pub(super) fn current() -> Self {
        #[cfg(target_os = "macos")]
        #[link(name = "IOKit", kind = "framework")]
        extern "C" {
            // IOPMLib.h: true for full sleep, false for doze-only hardware.
            fn IOPMSleepEnabled() -> u32;
        }
        Self {
            #[cfg(target_os = "macos")]
            standby: unsafe { IOPMSleepEnabled() != 0 },
            ..Self::default()
        }
    }

    pub(super) fn capabilities(&self, lid: bool, batteries: Batteries) -> [u8; CAPABILITIES_SIZE] {
        let mut caps = [0; CAPABILITIES_SIZE];
        caps[2] = lid as u8;
        caps[5] = self.standby as u8; // SystemS3, the full-sleep equivalent
        caps[6] = self.hibernate as u8;
        caps[7] = self.soft_off as u8;
        caps[8] = self.hiber_file as u8;
        caps[12] = batteries.ups as u8; // UpsPresent
        caps[30] = batteries.any() as u8; // SystemBatteriesPresent
        caps[31] = (batteries.ups && !batteries.internal) as u8; // BatteriesAreShortTerm
        caps
    }

    pub(super) fn can_suspend(&self) -> bool {
        self.standby
    }

    pub(super) fn can_hibernate(&self) -> bool {
        self.hibernate && self.hiber_file
    }

    pub(super) fn can_shutdown(&self) -> bool {
        self.soft_off
    }
}

const HKLM: HANDLE = 0x8000_0002usize as HANDLE;
const KEY_READ: u32 = 0x0002_0019;
const KEY_WRITE: u32 = 0x0002_0006;
const POWER_CFG: &str = r"Software\Microsoft\Windows\CurrentVersion\Controls Folder\PowerCfg";

struct Key(HANDLE);

impl Drop for Key {
    fn drop(&mut self) {
        unsafe { advapi32::RegCloseKey(self.0) };
    }
}

impl Key {
    fn open(root: HANDLE, subkey: &str, access: u32) -> Result<Self, u32> {
        let mut key = ptr::null_mut();
        let rc = unsafe {
            advapi32::RegOpenKeyExW(root, to_wide_z(subkey).as_ptr(), 0, access, &mut key)
        };
        if rc == 0 {
            Ok(Self(key))
        } else {
            Err(rc)
        }
    }

    fn spindown(&self, name: &str) -> Option<u32> {
        // Wine reads at most 40 bytes. Reserve a separate terminator so a
        // non-NUL-terminated registry string cannot escape this buffer.
        let mut value = [0u16; 21];
        let mut size = 40;
        let mut ty = 0;
        let rc = unsafe {
            advapi32::RegQueryValueExW(
                self.0,
                to_wide_z(name).as_ptr(),
                ptr::null_mut(),
                &mut ty,
                value.as_mut_ptr().cast(),
                &mut size,
            )
        };
        if rc != 0 || ty != 1 /* REG_SZ */ || size % 2 != 0 {
            return None;
        }
        Some(unsafe { crate::ucrt::convert::wcstol(value.as_ptr(), ptr::null_mut(), 10) as u32 })
    }
}

pub(super) fn can_write() -> BOOLEAN {
    let rc = Key::open(HKLM, POWER_CFG, KEY_READ | KEY_WRITE)
        .err()
        .unwrap_or(0);
    crate::teb::set_last_error(rc);
    (rc == 0) as BOOLEAN
}

fn disk_limits(key: Option<&Key>) -> (u32, u32) {
    let max = key
        .and_then(|k| k.spindown("DiskSpindownMax"))
        .unwrap_or(3600);
    let min = key.and_then(|k| k.spindown("DiskSpindownMin")).unwrap_or(3);
    (max, min)
}

pub(super) unsafe fn disk_spindown_range(max: *mut u32, min: *mut u32) -> BOOLEAN {
    if max.is_null() || min.is_null() {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return 0;
    }
    if !accessible(max, true) || !accessible(min, true) {
        return completed(Err(err::ERROR_NOACCESS));
    }
    let (high, low) = disk_limits(Key::open(HKLM, POWER_CFG, KEY_READ).ok().as_ref());
    max.write_unaligned(high);
    min.write_unaligned(low);
    crate::teb::set_last_error(0);
    1
}

// NT 5.x PowerCfg keeps the user and machine portions in separate hives.
// Keep its decimal scheme IDs distinct from the GUID-based PowerSettings API.
// Missing, truncated or mismatched registry data must never turn into an
// all-zero policy, even if only one of the two records was missing.
const HKCU: HANDLE = 0x8000_0001usize as HANDLE;
const USER_POWER_CFG: &str = r"Control Panel\PowerCfg";
// Group each policy read or update across the two hives. As with Wine's
// PowerProfileRegistrySemaphore, this only serializes power API callers.
// Direct edits through the registry APIs can still occur independently.
pub(super) fn with_records<T>(f: impl FnOnce() -> T) -> T {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    f()
}

pub(super) struct Hives {
    user: HANDLE,
    machine: HANDLE,
}

pub(super) const GUEST: Hives = Hives {
    user: HKCU,
    machine: HKLM,
};

const GLOBAL: &str = "GlobalPowerPolicy";
const SCHEMES: &str = "PowerPolicies";
const PROCESSORS: &str = "ProcessorPolicies";
const REG_BINARY: u32 = 3;
pub(super) const REG_DWORD: u32 = 4;
const RRF_RT_REG_SZ: u32 = 0x2;

// powrprof.h on Win64. The four SYSTEM_POWER_LEVEL entries are 24 bytes
// apiece. USER_POWER_POLICY includes two trailing bytes for DWORD alignment.
const GLOBAL_USER_BYTES: usize = 4 + 6 * 12 + 4 * 24 + 4;
const GLOBAL_MACHINE_BYTES: usize = 16;
const USER_BYTES: usize = 80;
const MACHINE_BYTES: usize = 64;
const PROCESSOR_BYTES: usize = 4 + 2 * super::PROCESSOR_POWER_POLICY_SIZE as usize;

#[repr(C)]
struct GlobalPolicy {
    user: [u8; GLOBAL_USER_BYTES],
    machine: [u8; GLOBAL_MACHINE_BYTES],
}

#[repr(C)]
struct Policy {
    user: [u8; USER_BYTES],
    machine: [u8; MACHINE_BYTES],
}

const _: () = assert!(std::mem::size_of::<GlobalPolicy>() == 192);
const _: () = assert!(std::mem::size_of::<Policy>() == 144);
const _: () = assert!(PROCESSOR_BYTES == 156);

impl Key {
    fn child(&self, subkey: &str) -> Result<Self, u32> {
        Self::open(self.0, subkey, KEY_READ)
    }

    fn binary<const N: usize>(&self, name: &str) -> Result<[u8; N], u32> {
        self.fixed(name, REG_BINARY)
    }

    fn fixed<const N: usize>(&self, name: &str, expected: u32) -> Result<[u8; N], u32> {
        let mut data = [0u8; N];
        let mut size = N as u32;
        let mut ty = 0;
        let rc = unsafe {
            advapi32::RegQueryValueExW(
                self.0,
                to_wide_z(name).as_ptr(),
                ptr::null_mut(),
                &mut ty,
                data.as_mut_ptr(),
                &mut size,
            )
        };
        if rc == err::ERROR_MORE_DATA || (rc == 0 && (ty != expected || size as usize != N)) {
            return Err(err::ERROR_INVALID_DATA);
        }
        if rc != 0 {
            return Err(rc);
        }
        Ok(data)
    }

    fn text(&self, name: &str) -> Result<Vec<u16>, u32> {
        let name = to_wide_z(name);
        let query = |buffer, bytes: &mut u32| unsafe {
            advapi32::RegGetValueW(
                self.0,
                ptr::null(),
                name.as_ptr(),
                RRF_RT_REG_SZ,
                ptr::null_mut(),
                buffer,
                bytes,
            )
        };
        let mut bytes = 0;
        let rc = query(ptr::null_mut(), &mut bytes);
        if rc != 0 {
            return Err(rc);
        }
        if bytes < 2 || bytes % 2 != 0 {
            return Err(err::ERROR_INVALID_DATA);
        }
        let mut wide = Vec::<u16>::new();
        let count = bytes as usize / 2;
        wide.try_reserve_exact(count)
            .map_err(|_| err::ERROR_NOT_ENOUGH_MEMORY)?;
        wide.resize(count, 0);
        let rc = query(wide.as_mut_ptr().cast(), &mut bytes);
        if rc != 0 {
            return Err(rc);
        }
        wide.truncate(bytes as usize / 2);
        if bytes % 2 != 0 || wide.last() != Some(&0) {
            return Err(err::ERROR_INVALID_DATA);
        }
        Ok(wide)
    }

    fn active(&self) -> Result<u32, u32> {
        let text = self.text("CurrentPowerPolicy")?;
        decimal_id(&text[..text.len() - 1]).ok_or(err::ERROR_INVALID_DATA)
    }

    fn scheme(&self, id: u32) -> Result<Self, u32> {
        self.child(&format!(r"{SCHEMES}\{id}"))
    }

    fn ids(&self) -> Result<Vec<u32>, u32> {
        let schemes = self.child(SCHEMES)?;
        let mut ids = Vec::new();
        for index in 0..=u32::MAX {
            let mut name = [0u16; 256];
            let mut chars = name.len() as u32;
            let rc = unsafe {
                advapi32::RegEnumKeyExW(
                    schemes.0,
                    index,
                    name.as_mut_ptr(),
                    &mut chars,
                    ptr::null_mut(),
                    ptr::null_mut(),
                    ptr::null_mut(),
                    ptr::null_mut(),
                )
            };
            match rc {
                err::ERROR_NO_MORE_ITEMS => break,
                err::ERROR_MORE_DATA => continue, // Too long to be a decimal UINT.
                0 => {
                    let digits = &name[..chars as usize];
                    if let Some(id) = decimal_id(digits) {
                        if digits.len() == 1 || digits[0] != b'0' as u16 {
                            ids.push(id);
                        }
                    }
                }
                error => return Err(error),
            }
        }
        Ok(ids)
    }

    fn processor(&self, id: u32) -> Result<[u8; PROCESSOR_BYTES], u32> {
        // ProcessorPolicies is a sibling of PowerPolicies in the machine hive.
        self.child(&format!(r"{PROCESSORS}\{id}"))?
            .binary("Policies")
    }
}

fn decimal_id(digits: &[u16]) -> Option<u32> {
    if digits.is_empty() {
        return None;
    }
    digits.iter().try_fold(0u32, |value, &unit| {
        let digit = unit.checked_sub(b'0' as u16)?;
        if digit > 9 {
            return None;
        }
        value.checked_mul(10)?.checked_add(digit as u32)
    })
}

struct PowerCfg {
    user: Key,
    machine: Key,
}

impl PowerCfg {
    fn global(&self) -> Result<GlobalPolicy, u32> {
        Ok(GlobalPolicy {
            user: self.user.child(GLOBAL)?.binary("Policies")?,
            machine: self.machine.child(GLOBAL)?.binary("Policies")?,
        })
    }

    fn read(&self, id: u32) -> Result<Policy, u32> {
        Ok(Policy {
            user: self.user.scheme(id)?.binary("Policies")?,
            machine: self.machine.scheme(id)?.binary("Policies")?,
        })
    }

    unsafe fn current(&self, global: *mut u8, policy: *mut u8) -> Result<(), u32> {
        // Stage both reads before committing either output.
        let global_data = (!global.is_null()).then(|| self.global()).transpose()?;
        let active_data = (!policy.is_null())
            .then(|| self.read(self.user.active()?))
            .transpose()?;
        if let Some(data) = global_data {
            global.cast::<GlobalPolicy>().write_unaligned(data);
        }
        if let Some(data) = active_data {
            policy.cast::<Policy>().write_unaligned(data);
        }
        Ok(())
    }

    unsafe fn enumerate(&self, callback: usize, context: isize) -> Result<(), u32> {
        // Snapshot the IDs before the first callback. The guest can re-enter
        // the registry or the enumerator, so keep no registry lock across it.
        let ids = with_records(|| self.user.ids())?;
        for id in ids {
            let (mut name, mut description, mut policy) = with_records(|| {
                let user = self.user.scheme(id)?;
                Ok::<_, u32>((
                    user.text("Name")?,
                    user.text("Description")?,
                    self.read(id)?,
                ))
            })?;
            let keep_going = crate::call_guest8(
                callback,
                id as u64,
                (name.len() * 2) as u64,
                name.as_mut_ptr() as u64,
                (description.len() * 2) as u64,
                description.as_mut_ptr() as u64,
                ptr::addr_of_mut!(policy) as u64,
                context as u64,
                0,
            );
            if keep_going as BOOLEAN == 0 {
                break;
            }
        }
        Ok(())
    }
}

fn completed(result: Result<(), u32>) -> BOOLEAN {
    let error = result.err().unwrap_or(0);
    crate::teb::set_last_error(error);
    (error == 0) as BOOLEAN
}

unsafe fn output<T>(out: *mut T, read: impl FnOnce() -> Result<T, u32>) -> BOOLEAN {
    if out.is_null() {
        return completed(Err(err::ERROR_INVALID_PARAMETER));
    }
    if !accessible(out, true) {
        return completed(Err(err::ERROR_NOACCESS));
    }
    completed(with_records(read).map(|value| out.write_unaligned(value)))
}

impl Hives {
    // The GUID-based scheme store also lives under the guest HKLM. Preserve
    // a malformed setting as an error rather than falling through to an
    // unrelated live host timer.
    pub(super) fn machine_dword(&self, path: &str, name: &str) -> Result<Option<u32>, u32> {
        match Key::open(self.machine, path, KEY_READ).and_then(|key| key.fixed(name, REG_DWORD)) {
            Ok(value) => Ok(Some(u32::from_le_bytes(value))),
            Err(err::ERROR_FILE_NOT_FOUND) => Ok(None),
            Err(rc) => Err(rc),
        }
    }

    pub(super) fn set_machine_dword(&self, path: &str, name: &str, value: u32) -> u32 {
        match Key::create(self.machine, path) {
            Ok(key) => key.set(name, REG_DWORD, &value.to_le_bytes()),
            Err(rc) => rc,
        }
    }

    pub(super) fn machine_id(&self) -> usize {
        self.machine as usize
    }

    pub(super) fn machine_key_exists(&self, path: &str) -> Result<bool, u32> {
        match Key::open(self.machine, path, KEY_READ) {
            Ok(_) => Ok(true),
            Err(err::ERROR_FILE_NOT_FOUND) => Ok(false),
            Err(rc) => Err(rc),
        }
    }

    pub(super) fn create_machine_key(&self, path: &str) -> u32 {
        Key::create(self.machine, path).err().unwrap_or(0)
    }

    pub(super) fn machine_text(&self, path: &str, name: &str) -> Result<Option<Vec<u16>>, u32> {
        match Key::open(self.machine, path, KEY_READ).and_then(|key| key.text(name)) {
            Ok(wide) => Ok(Some(wide)),
            Err(err::ERROR_FILE_NOT_FOUND) => Ok(None),
            Err(rc) => Err(rc),
        }
    }

    pub(super) fn set_machine_text(&self, path: &str, name: &str, wide_z_bytes: &[u8]) -> u32 {
        match Key::create(self.machine, path) {
            Ok(key) => key.set(name, 1 /* REG_SZ */, wide_z_bytes),
            Err(rc) => rc,
        }
    }

    pub(super) fn machine_subkeys(&self, path: &str) -> Result<Vec<String>, u32> {
        let key = match Key::open(self.machine, path, KEY_READ) {
            Ok(k) => k,
            Err(err::ERROR_FILE_NOT_FOUND) => return Ok(Vec::new()),
            Err(rc) => return Err(rc),
        };
        let mut names = Vec::new();
        for index in 0..=u32::MAX {
            let mut buf = [0u16; 256];
            let mut chars = buf.len() as u32;
            let rc = unsafe {
                advapi32::RegEnumKeyExW(
                    key.0,
                    index,
                    buf.as_mut_ptr(),
                    &mut chars,
                    ptr::null_mut(),
                    ptr::null_mut(),
                    ptr::null_mut(),
                    ptr::null_mut(),
                )
            };
            match rc {
                err::ERROR_NO_MORE_ITEMS => break,
                err::ERROR_MORE_DATA => continue,
                0 => {
                    if let Ok(s) = String::from_utf16(&buf[..chars as usize]) {
                        names.push(s);
                    }
                }
                error => return Err(error),
            }
        }
        Ok(names)
    }

    pub(super) fn delete_machine_tree(&self, path: &str) -> u32 {
        unsafe { advapi32::RegDeleteTreeW(self.machine, to_wide_z(path).as_ptr()) }
    }

    fn open(&self) -> Result<PowerCfg, u32> {
        Ok(PowerCfg {
            user: Key::open(self.user, USER_POWER_CFG, KEY_READ)?,
            machine: Key::open(self.machine, POWER_CFG, KEY_READ)?,
        })
    }

    pub(super) unsafe fn active(&self, out: *mut u32) -> BOOLEAN {
        output(out, || {
            Key::open(self.user, USER_POWER_CFG, KEY_READ)?.active()
        })
    }

    pub(super) unsafe fn global(&self, out: *mut u8) -> BOOLEAN {
        output(out.cast(), || self.open()?.global())
    }

    pub(super) unsafe fn read(&self, id: u32, out: *mut u8) -> BOOLEAN {
        output(out.cast(), || self.open()?.read(id))
    }

    pub(super) unsafe fn processor(&self, id: u32, out: *mut u8) -> BOOLEAN {
        output(out.cast(), || {
            Key::open(self.machine, POWER_CFG, KEY_READ)?.processor(id)
        })
    }

    pub(super) unsafe fn current(&self, global: *mut u8, policy: *mut u8) -> BOOLEAN {
        if global.is_null() && policy.is_null() {
            return completed(Err(err::ERROR_INVALID_PARAMETER));
        }
        if (!global.is_null() && !accessible(global.cast::<GlobalPolicy>(), true))
            || (!policy.is_null() && !accessible(policy.cast::<Policy>(), true))
        {
            return completed(Err(err::ERROR_NOACCESS));
        }
        // The two stored records for the selected index. This does not
        // apply them or affect CallNtPowerInformation's live host state.
        completed(with_records(|| self.open()?.current(global, policy)))
    }

    pub(super) unsafe fn enumerate(&self, callback: usize, context: isize) -> BOOLEAN {
        if callback == 0 {
            return completed(Err(err::ERROR_INVALID_PARAMETER));
        }
        completed(self.open().and_then(|cfg| cfg.enumerate(callback, context)))
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::super::*;
    use super::*;

    // Substitute two private roots. Even on failure there is no change to
    // the process's predefined hives or its actual CurrentPowerPolicy.
    pub(in super::super) fn fixture(label: &str, test: impl FnOnce(&Hives)) {
        struct Cleanup(Vec<u16>);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let rc = unsafe { advapi32::RegDeleteTreeW(HKCU, self.0.as_ptr()) };
                assert_eq!(rc, 0);
            }
        }
        let sub = format!("PortFactory-PowerCfg-Storage-Test-{label}");
        assert!(matches!(
            Key::open(HKCU, &sub, KEY_READ),
            Err(err::ERROR_FILE_NOT_FOUND)
        ));
        let root = Key::create(HKCU, &sub).unwrap();
        let _cleanup = Cleanup(to_wide_z(&sub));
        let user = Key::create(root.0, "User").unwrap();
        let machine = Key::create(root.0, "Machine").unwrap();
        test(&Hives {
            user: user.0,
            machine: machine.0,
        });
    }

    #[test]
    fn power_states_match_winnt_layout() {
        let mut states = PowerStates {
            standby: true,
            hibernate: true,
            ..PowerStates::default()
        };
        assert!(states.can_suspend());
        assert!(!states.can_hibernate());
        assert!(!states.can_shutdown());
        let caps = states.capabilities(
            true,
            Batteries {
                internal: true,
                ups: false,
            },
        );
        assert_eq!(&caps[2..9], &[1, 0, 0, 1, 1, 0, 0]);
        assert_eq!(caps[10], 0);
        assert_eq!((caps[12], caps[30], caps[31]), (0, 1, 0));
        let ups = states.capabilities(
            false,
            Batteries {
                internal: false,
                ups: true,
            },
        );
        assert_eq!((ups[12], ups[30], ups[31]), (1, 1, 1));
        states.hiber_file = true;
        states.soft_off = true;
        assert!(states.can_hibernate());
        assert!(states.can_shutdown());
        assert_eq!(
            &states.capabilities(false, Batteries::default())[6..9],
            &[1, 1, 1]
        );
        unsafe {
            let mut short = [0xadu8; CAPABILITIES_SIZE];
            assert_eq!(
                CallNtPowerInformation(
                    SYSTEM_POWER_CAPABILITIES,
                    ptr::null(),
                    0,
                    short.as_mut_ptr().add(1).cast(),
                    (CAPABILITIES_SIZE - 1) as u32
                ),
                STATUS_BUFFER_TOO_SMALL
            );
            assert_eq!(short, [0xad; CAPABILITIES_SIZE]);
            assert_eq!(GetPwrCapabilities(ptr::null_mut()), 0);
            assert_eq!(crate::teb::last_error(), err::ERROR_INSUFFICIENT_BUFFER);
            assert_eq!(GetPwrCapabilities(usize::MAX as *mut _), 0);
            assert_eq!(crate::teb::last_error(), err::ERROR_NOACCESS);
            assert_eq!(crate::teb::last_status(), STATUS_ACCESS_VIOLATION as u32);
            let mut raw = [0xadu8; CAPABILITIES_SIZE + 2];
            let out = raw.as_mut_ptr().add(1).cast();
            let emit = |snapshot: Option<battery::BatterySnapshot>| {
                battery::write_snapshot(
                    "SystemPowerCapabilities",
                    out,
                    CAPABILITIES_SIZE as u32,
                    || snapshot,
                    |sample| states.capabilities(true, sample.batteries),
                )
            };
            assert_eq!(emit(None), STATUS_NOT_IMPLEMENTED);
            assert_eq!(raw, [0xad; CAPABILITIES_SIZE + 2]);
            assert_eq!(
                emit(battery::BatterySnapshot::mobile(1, 0.5)),
                STATUS_SUCCESS
            );
            assert_eq!((raw[0], raw[CAPABILITIES_SIZE + 1]), (0xad, 0xad));
            assert_eq!((raw[1 + 2], raw[1 + 30], raw[1 + 31]), (1, 1, 0));
        }
    }

    #[test]
    fn disk_range_and_power_registry_access() {
        unsafe {
            let mut raw = [0xbfu8; 10];
            let max = raw.as_mut_ptr().add(1).cast::<u32>();
            let min = raw.as_mut_ptr().add(5).cast::<u32>();
            assert_eq!(GetPwrDiskSpindownRange(max, ptr::null_mut()), 0);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(GetPwrDiskSpindownRange(ptr::null_mut(), min), 0);
            assert_eq!(GetPwrDiskSpindownRange(max, usize::MAX as *mut _), 0);
            assert_eq!(crate::teb::last_error(), err::ERROR_NOACCESS);
            assert_eq!(GetPwrDiskSpindownRange(usize::MAX as *mut _, min), 0);
            assert_eq!(crate::teb::last_error(), err::ERROR_NOACCESS);
            assert_eq!(raw, [0xbf; 10]);
            let key = Key::open(HKLM, POWER_CFG, KEY_READ).ok();
            let writable = Key::open(HKLM, POWER_CFG, KEY_READ | KEY_WRITE);
            let error = writable.as_ref().err().copied().unwrap_or(0);
            assert_eq!(CanUserWritePwrScheme(), writable.is_ok() as BOOLEAN);
            assert_eq!(crate::teb::last_error(), error);
            assert_eq!(GetPwrDiskSpindownRange(max, min), 1);
            assert_eq!(crate::teb::last_error(), 0);
            assert_eq!(
                (max.read_unaligned(), min.read_unaligned()),
                disk_limits(key.as_ref())
            );
            assert_eq!((raw[0], raw[9]), (0xbf, 0xbf));
            assert_eq!(disk_limits(None), (3600, 3));
        }
    }

    #[test]
    fn policy_exports_are_typed() {
        let no_args: [(&str, unsafe extern "win64" fn() -> BOOLEAN); 4] = [
            ("CanUserWritePwrScheme", CanUserWritePwrScheme),
            ("IsPwrHibernateAllowed", IsPwrHibernateAllowed),
            ("IsPwrShutdownAllowed", IsPwrShutdownAllowed),
            ("IsPwrSuspendAllowed", IsPwrSuspendAllowed),
        ];
        for (name, func) in no_args {
            assert_eq!(crate::lookup("powrprof.dll", name), Some(func as *const ()));
        }
        let range: unsafe extern "win64" fn(*mut u32, *mut u32) -> BOOLEAN =
            GetPwrDiskSpindownRange;
        assert_eq!(
            crate::lookup("powrprof.dll", "GetPwrDiskSpindownRange"),
            Some(range as *const ())
        );
    }

    unsafe fn create(parent: HANDLE, sub: &str) -> Key {
        let mut key = ptr::null_mut();
        let mut disposition = 0;
        assert_eq!(
            advapi32::RegCreateKeyExW(
                parent,
                to_wide_z(sub).as_ptr(),
                0,
                ptr::null_mut(),
                0,
                KEY_READ | KEY_WRITE,
                ptr::null_mut(),
                &mut key,
                &mut disposition
            ),
            0
        );
        assert_eq!(disposition, 1);
        Key(key)
    }

    unsafe fn set(key: &Key, name: &str, ty: u32, data: &[u8]) {
        assert_eq!(
            advapi32::RegSetValueExW(
                key.0,
                to_wide_z(name).as_ptr(),
                0,
                ty,
                data.as_ptr(),
                data.len() as u32,
            ),
            0
        );
    }

    unsafe fn set_text(key: &Key, name: &str, text: &str) {
        let data: Vec<u8> = to_wide_z(text)
            .into_iter()
            .flat_map(u16::to_le_bytes)
            .collect();
        set(key, name, 1, &data);
    }

    #[test]
    fn policy_records_stage_both_hives_and_preserve_callback_arguments() {
        #[derive(Default)]
        struct Record {
            id: u32,
            name: Vec<u16>,
            description: Vec<u16>,
            user: u8,
            machine: u8,
            count: usize,
        }
        unsafe extern "win64" fn inspect(
            id: u32,
            name_bytes: u32,
            name: *const u16,
            description_bytes: u32,
            description: *const u16,
            policy: *const u8,
            context: *mut Record,
        ) -> BOOLEAN {
            let read = |p: *const u16, bytes: u32| -> Vec<u16> {
                (0..(bytes as usize / 2))
                    .map(|i| p.add(i).read_unaligned())
                    .collect()
            };
            let record = &mut *context;
            record.count += 1;
            record.id = id;
            record.name = read(name, name_bytes);
            record.description = read(description, description_bytes);
            record.user = policy.read();
            record.machine = policy.add(USER_BYTES).read();
            0
        }
        // All fixture data lives below one test-only key in the process-local
        // registry. Never replace either of the application's PowerCfg keys.
        unsafe {
            let root = "PortFactory-PowerCfg-Query-Test";
            {
                let sandbox = create(HKCU, root);
                let cfg = PowerCfg {
                    user: create(sandbox.0, "User"),
                    machine: create(sandbox.0, "Machine"),
                };
                set_text(&cfg.machine, "DiskSpindownMax", "  +7200");
                assert_eq!(disk_limits(Some(&cfg.machine)), (7200, 3));
                set_text(&cfg.machine, "DiskSpindownMin", "42");
                assert_eq!(disk_limits(Some(&cfg.machine)), (7200, 42));
                set_text(&cfg.user, "CurrentPowerPolicy", "4294967296");
                assert_eq!(cfg.user.active(), Err(err::ERROR_INVALID_DATA));
                set_text(&cfg.user, "CurrentPowerPolicy", "42");
                assert_eq!(cfg.user.active(), Ok(42));
                set(
                    &create(cfg.user.0, GLOBAL),
                    "Policies",
                    REG_BINARY,
                    &[0xa1; GLOBAL_USER_BYTES],
                );
                set(
                    &create(cfg.machine.0, GLOBAL),
                    "Policies",
                    REG_BINARY,
                    &[0xa2; GLOBAL_MACHINE_BYTES],
                );
                let user = create(cfg.user.0, r"PowerPolicies\42");
                let machine = create(cfg.machine.0, r"PowerPolicies\42");
                set_text(&user, "Name", "Guest");
                set_text(&user, "Description", "Power 🌙");
                set(&user, "Policies", REG_BINARY, &[0xb1; USER_BYTES]);
                set(&machine, "Policies", REG_BINARY, &[0xb2; MACHINE_BYTES - 1]);
                let mut global = [0xcd; 194];
                let mut policy = [0xcd; 146];
                let g = global.as_mut_ptr().add(1);
                let p = policy.as_mut_ptr().add(1);
                assert_eq!(cfg.current(g, p), Err(err::ERROR_INVALID_DATA));
                assert_eq!((global, policy), ([0xcd; 194], [0xcd; 146]));
                set(&machine, "Policies", REG_BINARY, &[0xb2; MACHINE_BYTES]);
                assert_eq!(cfg.machine.processor(42), Err(err::ERROR_FILE_NOT_FOUND));
                set(
                    &create(cfg.machine.0, r"ProcessorPolicies\42"),
                    "Policies",
                    REG_BINARY,
                    &[0xce; PROCESSOR_BYTES],
                );
                assert_eq!(cfg.machine.processor(42), Ok([0xce; PROCESSOR_BYTES]));
                assert_eq!(cfg.current(g, p), Ok(()));
                assert_eq!(&global[1..177], &[0xa1; GLOBAL_USER_BYTES]);
                assert_eq!(&global[177..193], &[0xa2; GLOBAL_MACHINE_BYTES]);
                assert_eq!(&policy[1..81], &[0xb1; USER_BYTES]);
                assert_eq!(&policy[81..145], &[0xb2; MACHINE_BYTES]);
                assert_eq!(
                    (global[0], global[193], policy[0], policy[145]),
                    (0xcd, 0xcd, 0xcd, 0xcd)
                );
                crate::com::register_vtable_ptrs(&[inspect as *const () as usize]);
                let mut result = Record::default();
                let context = ptr::addr_of_mut!(result) as isize;
                assert_eq!(
                    cfg.enumerate(inspect as *const () as usize, context),
                    Ok(())
                );
                assert_eq!(
                    (result.count, result.id, result.user, result.machine),
                    (1, 42, 0xb1, 0xb2)
                );
                assert_eq!(result.name, to_wide_z("Guest"));
                assert_eq!(result.description, to_wide_z("Power 🌙"));
            }
            assert_eq!(advapi32::RegDeleteTreeW(HKCU, to_wide_z(root).as_ptr()), 0);
        }
    }

    #[test]
    fn legacy_queries_reject_missing_outputs_before_registry_access() {
        unsafe {
            for result in [
                GetActivePwrScheme(ptr::null_mut()),
                ReadPwrScheme(0, ptr::null_mut()),
                ReadGlobalPwrPolicy(ptr::null_mut()),
                ReadProcessorPwrScheme(0, ptr::null_mut()),
                GetCurrentPowerPolicies(ptr::null_mut(), ptr::null_mut()),
                EnumPwrSchemes(0, 0),
            ] {
                assert_eq!(result, 0);
            }
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
        }
        for (name, address) in [
            ("GetActivePwrScheme", GetActivePwrScheme as *const ()),
            ("ReadPwrScheme", ReadPwrScheme as *const ()),
            ("ReadGlobalPwrPolicy", ReadGlobalPwrPolicy as *const ()),
            (
                "ReadProcessorPwrScheme",
                ReadProcessorPwrScheme as *const (),
            ),
            (
                "GetCurrentPowerPolicies",
                GetCurrentPowerPolicies as *const (),
            ),
            ("EnumPwrSchemes", EnumPwrSchemes as *const ()),
        ] {
            assert_eq!(crate::lookup("powrprof.dll", name), Some(address));
        }
    }
}
