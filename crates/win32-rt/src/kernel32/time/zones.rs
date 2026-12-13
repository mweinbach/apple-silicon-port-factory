//! Windows time zones and Dynamic DST records in the guest registry.
//! Adapted from Wine 12.0-rc2 dlls/kernelbase/{locale.c,kernelbase.rgs}
//! and tools/make_unicode, LGPL-2.1-or-later. Copyright 1995 Martin von
//! Loewis, 1998 David Lee Lambert, 2000 Julio César Gázquez, 2000, 2002,
//! 2019 Alexandre Julliard, 2003 Jon Griffiths, 2005 Dmitry Timoshkov.

use super::zone_data::{RULES, TRANSITIONS, ZONES};
use crate::misc::tzres;

const TIME_ZONES: &str = r"Software\Microsoft\Windows NT\CurrentVersion\Time Zones";
const REG_SZ: u32 = 1;
const REG_BINARY: u32 = 3;
const REG_DWORD: u32 = 4;

// REG_TZI_FORMAT starts with three LONGs, followed by two SYSTEMTIMEs.
// Dates in Wine's registry table are recurring (wYear == 0).
fn encode_rule(index: u16) -> [u8; 44] {
    let (bias, daylight_bias, standard, daylight) = RULES[index as usize];
    let mut bytes = [0u8; 44];
    bytes[..4].copy_from_slice(&i32::from(bias).to_le_bytes());
    bytes[8..12].copy_from_slice(&i32::from(daylight_bias).to_le_bytes());
    for (start, date) in [(14, standard), (30, daylight)] {
        for (word, value) in bytes[start..]
            .chunks_exact_mut(2)
            .zip(TRANSITIONS[date as usize])
        {
            word.copy_from_slice(&value.to_le_bytes());
        }
    }
    bytes
}

/// Seed only the process-local registry before external configuration is
/// applied. The initializer must not call any registry API recursively.
pub(crate) fn for_each_zone_value(mut emit: impl FnMut(&str, &str, u32, &[u8])) {
    for zone in ZONES {
        let standard = tzres::load_resource_string(zone.resource).expect("time zone standard name");
        let key = if standard == "Coordinated Universal Time" {
            "UTC"
        } else {
            standard
        };
        let path = format!(r"HKLM\{TIME_ZONES}\{key}");
        for (offset, name) in ["Std", "Dlt", "Display"].into_iter().enumerate() {
            let id = zone.resource + offset as u16;
            let text = tzres::load_resource_string(id).expect("time zone resource");
            let mut string = |name: &str, text: &str| {
                let bytes: Vec<u8> = text
                    .encode_utf16()
                    .chain([0])
                    .flat_map(u16::to_le_bytes)
                    .collect();
                emit(&path, name, REG_SZ, &bytes);
            };
            string(name, text);
            string(&format!("MUI_{name}"), &format!("@tzres.dll,-{id}"));
        }
        emit(&path, "TZI", REG_BINARY, &encode_rule(zone.default));

        let Some(&(first, _)) = zone.changes.first() else {
            continue;
        };
        let last = zone.changes.last().unwrap().0;
        let dynamic = format!(r"{path}\Dynamic DST");
        emit(
            &dynamic,
            "FirstEntry",
            REG_DWORD,
            &u32::from(first).to_le_bytes(),
        );
        emit(
            &dynamic,
            "LastEntry",
            REG_DWORD,
            &u32::from(last).to_le_bytes(),
        );
        for (i, &(start, rule)) in zone.changes.iter().enumerate() {
            let end = zone.changes.get(i + 1).map_or(last, |next| next.0 - 1);
            let bytes = encode_rule(rule);
            for year in start..=end {
                emit(&dynamic, &year.to_string(), REG_BINARY, &bytes);
            }
        }
    }
}

// Registry readers. Do not cache these values across queries. The guest can
// install, override or remove a zone after the registry has been initialized.
use super::ZoneInfo;
use crate::advapi32::{
    RegCloseKey, RegEnumKeyExW, RegLoadMUIStringW, RegOpenKeyExW, RegQueryValueExW,
};
use crate::strings::to_wide_z;
use crate::types::{err, HANDLE, SYSTEMTIME};
use std::ptr::null_mut;

const HKLM: HANDLE = 0x8000_0002usize as HANDLE;
const KEY_READ: u32 = 0x0002_0019;

#[repr(C)]
struct RegistryRule {
    bias: i32,
    standard_bias: i32,
    daylight_bias: i32,
    standard_date: SYSTEMTIME,
    daylight_date: SYSTEMTIME,
}

const _: () = assert!(std::mem::size_of::<RegistryRule>() == 44);

struct Key(HANDLE);

impl Drop for Key {
    fn drop(&mut self) {
        unsafe { RegCloseKey(self.0) };
    }
}

impl Key {
    fn open(root: HANDLE, path: &str) -> Result<Self, u32> {
        let mut key = null_mut();
        let status =
            unsafe { RegOpenKeyExW(root, to_wide_z(path).as_ptr(), 0, KEY_READ, &mut key) };
        if status != err::ERROR_SUCCESS {
            return Err(status);
        }
        Ok(Self(key))
    }

    fn zone(name: &str) -> Result<Self, u32> {
        if name.is_empty() {
            return Err(err::ERROR_FILE_NOT_FOUND);
        }
        Self::open(HKLM, &format!(r"{TIME_ZONES}\{name}"))
    }

    fn read<const N: usize>(&self, name: &str, kind: u32) -> Result<([u8; N], usize), u32> {
        let mut size = N as u32;
        let mut ty = 0;
        let mut data = [0u8; N];
        let status = unsafe {
            RegQueryValueExW(
                self.0,
                to_wide_z(name).as_ptr(),
                null_mut(),
                &mut ty,
                data.as_mut_ptr(),
                &mut size,
            )
        };
        if status != err::ERROR_SUCCESS {
            return Err(status);
        }
        if ty != kind || size as usize > N || (kind != REG_SZ && size as usize != N) {
            return Err(err::ERROR_INVALID_DATA);
        }
        Ok((data, size as usize))
    }

    fn dword(&self, name: &str) -> Result<u32, u32> {
        self.read(name, REG_DWORD)
            .map(|(bytes, _)| u32::from_le_bytes(bytes))
    }

    fn rule(&self, name: &str) -> Result<RegistryRule, u32> {
        let (bytes, _) = self.read::<44>(name, REG_BINARY)?;
        // All fields are fixed-width integers on the little-endian targets.
        Ok(unsafe { bytes.as_ptr().cast::<RegistryRule>().read_unaligned() })
    }

    fn year_rule(&self, year: u16) -> Result<RegistryRule, u32> {
        let dynamic = Self::open(self.0, "Dynamic DST")?;
        // Wine selects the last entry above the range, the first one below
        // it, and the requested year in between. Bounds are independent.
        let year = u32::from(year);
        let selected =
            if let Some(last) = dynamic.dword("LastEntry").ok().filter(|&last| year >= last) {
                last
            } else {
                dynamic
                    .dword("FirstEntry")
                    .map_or(year, |first| year.max(first))
            };
        dynamic.rule(&selected.to_string())
    }

    fn read_string(&self, name: &str) -> Result<[u16; 32], u32> {
        let (bytes, size) = self.read::<64>(name, REG_SZ)?;
        if size % 2 != 0 {
            return Err(err::ERROR_INVALID_DATA);
        }
        let mut result = [0; 32];
        for (w, pair) in result.iter_mut().zip(bytes[..size].chunks_exact(2)) {
            *w = u16::from_le_bytes([pair[0], pair[1]]);
        }
        if !result.contains(&0) {
            return Err(err::ERROR_MORE_DATA);
        }
        Ok(result)
    }

    fn localized_name(&self, name: &str, mui: &str) -> Result<[u16; 32], u32> {
        let mut result = [0; 32];
        let status = unsafe {
            RegLoadMUIStringW(
                self.0,
                to_wide_z(mui).as_ptr(),
                result.as_mut_ptr(),
                64,
                null_mut(),
                0,
                to_wide_z(crate::kernel32::sysinfo::SYSTEM_DIR).as_ptr(),
            )
        };
        if status == err::ERROR_SUCCESS {
            Ok(result)
        } else {
            self.read_string(name)
        }
    }

    fn info(&self, year: u16, disabled: bool) -> Result<ZoneInfo, u32> {
        let rule = if disabled {
            self.rule("TZI")?
        } else {
            self.year_rule(year).or_else(|_| self.rule("TZI"))?
        };
        Ok(ZoneInfo {
            bias: rule.bias,
            standard_name: self.localized_name("Std", "MUI_Std")?,
            standard_date: rule.standard_date,
            standard_bias: rule.standard_bias,
            daylight_name: self.localized_name("Dlt", "MUI_Dlt")?,
            daylight_date: rule.daylight_date,
            daylight_bias: rule.daylight_bias,
        })
    }
}

pub(super) fn effective_years(name: &str) -> Result<(u32, u32), u32> {
    let key = Key::zone(name)?;
    let dynamic = Key::open(key.0, "Dynamic DST")?;
    Ok((dynamic.dword("FirstEntry")?, dynamic.dword("LastEntry")?))
}

pub(super) fn for_year(name: &str, year: u16, disabled: bool) -> Result<ZoneInfo, u32> {
    Key::zone(name)?.info(year, disabled)
}

pub(super) fn enumerate(index: u32) -> Result<(ZoneInfo, [u16; 128]), u32> {
    let root = Key::open(HKLM, TIME_ZONES)?;
    let mut name = [0u16; 128];
    let mut size = name.len() as u32;
    let status = unsafe {
        RegEnumKeyExW(
            root.0,
            index,
            name.as_mut_ptr(),
            &mut size,
            null_mut(),
            null_mut(),
            null_mut(),
            null_mut(),
        )
    };
    if status != err::ERROR_SUCCESS {
        return Err(status);
    }
    let subkey = String::from_utf16(&name[..size as usize]).map_err(|_| err::ERROR_INVALID_DATA)?;
    let key = Key::open(root.0, &subkey)?;
    Ok((key.info(0, true)?, name))
}

/// Ask ICU for the host's IANA ID, independently of the guest's mutable ICU
/// default. A local abbreviation such as CST cannot identify a Windows key.
/// Both symbols are optional on older hosts.
pub(super) fn host_key() -> Option<String> {
    use crate::misc::icu::{ucal_getHostTimeZone, ucal_getWindowsTimeZoneID};

    let mut status = 0;
    let mut iana = [0u16; 128];
    let n = unsafe { ucal_getHostTimeZone(iana.as_mut_ptr(), iana.len() as i32, &mut status) };
    if status > 0 || !(1..iana.len() as i32).contains(&n) {
        return None;
    }
    let mut windows = [0u16; 128];
    let n = unsafe {
        ucal_getWindowsTimeZoneID(
            iana.as_ptr(),
            n,
            windows.as_mut_ptr(),
            windows.len() as i32,
            &mut status,
        )
    };
    if status > 0 || !(1..windows.len() as i32).contains(&n) {
        return None;
    }
    String::from_utf16(&windows[..n as usize]).ok()
}
