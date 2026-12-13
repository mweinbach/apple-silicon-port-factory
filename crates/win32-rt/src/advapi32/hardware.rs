//! Current guest hardware profile, shared with SetupAPI.
//!
//! ABI references: Wine 12.0-rc2 include/{winbase,regstr}.h and
//! dlls/advapi32/advapi.c, Copyright 1995 Sven Verdoolaege.
//! SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! Read IDConfigDB from the guest's current HKLM view. Do not return
//! Wine's fixed example identifier or infer a hardware ID from the host.

use super::{
    err, registry, resolve_key_with_access, RegValue, Registry, ERROR_FILE_NOT_FOUND,
    ERROR_INSUFFICIENT_BUFFER, ERROR_INVALID_PARAMETER, REG_DWORD, REG_SZ,
};
use crate::types::err::ERROR_INVALID_DATA;
use crate::types::{BOOL, FALSE, HANDLE, TRUE};

const IDCONFIGDB: &str = r"system\currentcontrolset\control\idconfigdb";
const HKLM: HANDLE = 0x8000_0002usize as HANDLE;
const DOCKINFO_USER_SUPPLIED: u32 = 4;

fn root() -> Result<String, u32> {
    // KEY_QUERY_VALUE on a predefined root, including remapped roots.
    Ok(format!(
        r"{}\{}",
        resolve_key_with_access(HKLM, 1)?,
        IDCONFIGDB
    ))
}

fn get<'a>(reg: &'a Registry, key: &str, name: &str) -> Result<&'a RegValue, u32> {
    reg.keys
        .get(key)
        .and_then(|k| k.get(name))
        .ok_or(ERROR_FILE_NOT_FOUND)
}

fn dword(value: &RegValue) -> Result<u32, u32> {
    if value.ty != REG_DWORD {
        return Err(ERROR_INVALID_DATA);
    }
    Ok(u32::from_le_bytes(
        value
            .data
            .as_slice()
            .try_into()
            .map_err(|_| ERROR_INVALID_DATA)?,
    ))
}

fn string(value: &RegValue, limit: usize) -> Result<String, u32> {
    if value.ty != REG_SZ || value.data.len() % 2 != 0 {
        return Err(ERROR_INVALID_DATA);
    }
    let units: Vec<_> = value
        .data
        .chunks_exact(2)
        .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
        .take_while(|&ch| ch != 0)
        .take(limit)
        .collect();
    if units.len() == limit {
        return Err(ERROR_INSUFFICIENT_BUFFER);
    }
    String::from_utf16(&units).map_err(|_| ERROR_INVALID_DATA)
}

fn current(reg: &Registry, base: &str) -> Result<u32, u32> {
    dword(get(reg, base, "currentconfig")?)
}

fn key(base: &str, id: u32) -> String {
    format!(r"{base}\hardware profiles\{id:04}")
}

fn name(reg: &Registry, key: &str) -> Result<String, u32> {
    string(get(reg, key, "friendlyname")?, 80)
}

pub(crate) fn current_hw_profile_id() -> Result<u32, u32> {
    let reg = registry().lock().unwrap();
    current(&reg, &root()?)
}

pub(crate) fn hardware_profile_name(id: u32) -> Result<String, u32> {
    let reg = registry().lock().unwrap();
    name(&reg, &key(&root()?, id))
}

struct Profile {
    dock: u32,
    guid: String,
    name: String,
}

fn snapshot(reg: &Registry, base: &str) -> Result<Profile, u32> {
    let profile = key(base, current(reg, base)?);
    let guid = string(get(reg, &profile, "hwprofileguid")?, 39)?;
    let name = name(reg, &profile)?;
    let dock = match get(reg, &profile, "dockstate").and_then(dword) {
        Err(ERROR_FILE_NOT_FOUND) | Ok(0) => DOCKINFO_USER_SUPPLIED,
        Ok(n) if n & !7 == 0 => n,
        Ok(_) => return Err(ERROR_INVALID_DATA),
        Err(e) => return Err(e),
    };
    Ok(Profile { dock, guid, name })
}

impl Profile {
    fn encode(self, wide: bool) -> Result<Vec<u8>, u32> {
        let bare = self
            .guid
            .strip_prefix('{')
            .and_then(|s| s.strip_suffix('}'))
            .ok_or(ERROR_INVALID_DATA)?;
        if bare.len() != 36 || !bare.is_ascii() {
            return Err(ERROR_INVALID_DATA);
        }
        let mut text = [0u8; 37];
        text[..36].copy_from_slice(bare.as_bytes());
        let mut guid = [0u8; 16];
        if unsafe { crate::misc::rpcrt4::UuidFromStringA(text.as_ptr(), guid.as_mut_ptr()) } != 0 {
            return Err(ERROR_INVALID_DATA);
        }
        // HW_PROFILE_INFO has a DWORD and two fixed arrays of 39 and 80 TCHARs.
        let stride = if wide { 2 } else { 1 };
        let mut bytes = vec![0u8; (4usize + 119 * stride).next_multiple_of(4)];
        bytes[..4].copy_from_slice(&self.dock.to_le_bytes());
        for (start, limit, text) in [(4, 39, &self.guid), (4 + 39 * stride, 80, &self.name)] {
            if wide {
                for (i, unit) in text.encode_utf16().enumerate() {
                    if i + 1 >= limit {
                        return Err(ERROR_INSUFFICIENT_BUFFER);
                    }
                    bytes[start + 2 * i..start + 2 * i + 2].copy_from_slice(&unit.to_le_bytes());
                }
            } else {
                if text.len() >= limit {
                    return Err(ERROR_INSUFFICIENT_BUFFER);
                }
                bytes[start..start + text.len()].copy_from_slice(text.as_bytes());
            }
        }
        Ok(bytes)
    }
}

unsafe fn profile(output: *mut u8, wide: bool) -> BOOL {
    if output.is_null() {
        return err(ERROR_INVALID_PARAMETER, FALSE);
    }
    let profile = {
        let reg = registry().lock().unwrap();
        root().and_then(|base| snapshot(&reg, &base))
    };
    let bytes = match profile.and_then(|p| p.encode(wide)) {
        Ok(bytes) => bytes,
        Err(code) => return err(code, FALSE),
    };
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), output, bytes.len());
    TRUE
}

pub unsafe extern "win64" fn GetCurrentHwProfileA(output: *mut u8) -> BOOL {
    profile(output, false)
}

pub unsafe extern "win64" fn GetCurrentHwProfileW(output: *mut u8) -> BOOL {
    profile(output, true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guest_profile_layout_and_malformed_values() {
        let mut reg = Registry {
            keys: Default::default(),
            key_names: Default::default(),
            metadata: Default::default(),
            watchers: Vec::new(),
            open_paths: Default::default(),
        };
        let path = key(IDCONFIGDB, 7);
        assert_eq!(snapshot(&reg, IDCONFIGDB).err(), Some(ERROR_FILE_NOT_FOUND));
        reg.seed_dword(IDCONFIGDB, "CurrentConfig", 7);
        reg.seed_sz(&path, "FriendlyName", "Sample");
        assert_eq!(snapshot(&reg, IDCONFIGDB).err(), Some(ERROR_FILE_NOT_FOUND));
        reg.seed_sz(&path, "HwProfileGuid", "invalid");
        assert_eq!(
            snapshot(&reg, IDCONFIGDB).unwrap().encode(false),
            Err(ERROR_INVALID_DATA)
        );
        let id = "{13452234-BFE2-457A-9757-0123456789AB}";
        reg.seed_sz(&path, "HwProfileGuid", id);
        let ansi = snapshot(&reg, IDCONFIGDB).unwrap().encode(false).unwrap();
        assert_eq!(ansi.len(), 124);
        assert_eq!(&ansi[..4], &DOCKINFO_USER_SUPPLIED.to_le_bytes());
        assert_eq!(&ansi[4..42], id.as_bytes());
        assert_eq!(&ansi[42..50], b"\0Sample\0");
        reg.seed_dword(&path, "DockState", 2);
        reg.seed_sz(&path, "FriendlyName", "Desk §");
        let wide = snapshot(&reg, IDCONFIGDB).unwrap().encode(true).unwrap();
        assert_eq!(wide.len(), 244);
        assert_eq!(&wide[..4], &2u32.to_le_bytes());
        assert_eq!(
            unsafe { crate::strings::from_wide(wide.as_ptr().add(4).cast()) },
            id
        );
        assert_eq!(
            unsafe { crate::strings::from_wide(wide.as_ptr().add(82).cast()) },
            "Desk §"
        );
        reg.seed_sz(&path, "DockState", "bad DWORD");
        assert_eq!(snapshot(&reg, IDCONFIGDB).err(), Some(ERROR_INVALID_DATA));
    }

    #[test]
    fn win64_profile_bindings() {
        let a: unsafe extern "win64" fn(*mut u8) -> BOOL = GetCurrentHwProfileA;
        let w: unsafe extern "win64" fn(*mut u8) -> BOOL = GetCurrentHwProfileW;
        for (name, function) in [("GetCurrentHwProfileA", a), ("GetCurrentHwProfileW", w)] {
            assert_eq!(
                crate::lookup("advapi32.dll", name),
                Some(function as *const ())
            );
            assert_eq!(unsafe { function(std::ptr::null_mut()) }, FALSE);
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_PARAMETER);
        }
    }
}
