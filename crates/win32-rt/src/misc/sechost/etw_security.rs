//! Process-local in-memory ETW provider security descriptor metadata.
//!
//! Prototypes and operation values follow Windows SDK `evntcons.h`
//! (`EventAccessControl`, `EventAccessQuery`, `EventAccessRemove`,
//! `EVENTSECURITYOPERATION`) and Microsoft Learn documentation.
//! All state stays in-memory inside the guest process; no host registry or
//! host security permissions are modified.

use crate::advapi32::{build_well_known_sid, read_guest_sid};
use crate::kernel32::memory::inaccessible;
use crate::types::err::*;
use std::collections::BTreeMap;
use std::sync::{LazyLock, Mutex};

const EVENT_SECURITY_SET_DACL: u32 = 0;
const EVENT_SECURITY_SET_SACL: u32 = 1;
const EVENT_SECURITY_ADD_DACL: u32 = 2;
const EVENT_SECURITY_ADD_SACL: u32 = 3;

const ACCESS_ALLOWED_ACE_TYPE: u8 = 0;
const ACCESS_DENIED_ACE_TYPE: u8 = 1;
const SYSTEM_AUDIT_ACE_TYPE: u8 = 2;
const SUCCESSFUL_ACCESS_ACE_FLAG: u8 = 0x40;
const FAILED_ACCESS_ACE_FLAG: u8 = 0x80;

const SE_DACL_PRESENT: u16 = 0x0004;
const SE_SACL_PRESENT: u16 = 0x0010;
const SE_SELF_RELATIVE: u16 = 0x8000;

const MAX_PROVIDERS: usize = 4096;
const MAX_ACES: usize = 256;

#[derive(Clone)]
struct AceEntry {
    ace_type: u8,
    ace_flags: u8,
    rights: u32,
    sid: Vec<u8>,
}

#[derive(Clone)]
struct ProviderSecurity {
    dacl: Option<Vec<AceEntry>>,
    sacl: Option<Vec<AceEntry>>,
}

impl ProviderSecurity {
    fn default_descriptor() -> Self {
        let system = build_well_known_sid(5, &[18]);
        let admins = build_well_known_sid(5, &[32, 544]);
        let everyone = build_well_known_sid(1, &[0]);
        Self {
            dacl: Some(vec![
                AceEntry {
                    ace_type: ACCESS_ALLOWED_ACE_TYPE,
                    ace_flags: 0,
                    rights: 0x001F_0FFF,
                    sid: system,
                },
                AceEntry {
                    ace_type: ACCESS_ALLOWED_ACE_TYPE,
                    ace_flags: 0,
                    rights: 0x001F_0FFF,
                    sid: admins,
                },
                AceEntry {
                    ace_type: ACCESS_ALLOWED_ACE_TYPE,
                    ace_flags: 0,
                    rights: 0x0000_0800, // TRACELOG_REGISTER_GUIDS
                    sid: everyone,
                },
            ]),
            sacl: None,
        }
    }

    fn serialize_acl(aces: &[AceEntry]) -> Vec<u8> {
        let mut out = vec![0u8; 8];
        for ace in aces {
            let ace_len = (8 + ace.sid.len()).next_multiple_of(4);
            let start = out.len();
            out.push(ace.ace_type);
            out.push(ace.ace_flags);
            out.extend_from_slice(&(ace_len as u16).to_le_bytes());
            out.extend_from_slice(&ace.rights.to_le_bytes());
            out.extend_from_slice(&ace.sid);
            out.resize(start + ace_len, 0);
        }
        let acl_size = out.len() as u16;
        out[0] = 2; // ACL_REVISION
        out[2..4].copy_from_slice(&acl_size.to_le_bytes());
        out[4..6].copy_from_slice(&(aces.len() as u16).to_le_bytes());
        out
    }

    fn to_self_relative_sd(&self) -> Vec<u8> {
        let owner = build_well_known_sid(5, &[18]); // LocalSystem
        let group = build_well_known_sid(5, &[18]);
        let sacl_bytes = self.sacl.as_deref().map(Self::serialize_acl);
        let dacl_bytes = self.dacl.as_deref().map(Self::serialize_acl);

        let mut control = SE_SELF_RELATIVE;
        if sacl_bytes.is_some() {
            control |= SE_SACL_PRESENT;
        }
        if dacl_bytes.is_some() {
            control |= SE_DACL_PRESENT;
        }

        let mut sd = vec![0u8; 20];
        sd[0] = 1; // SECURITY_DESCRIPTOR_REVISION
        sd[2..4].copy_from_slice(&control.to_le_bytes());

        let sacl_off = if let Some(bytes) = &sacl_bytes {
            let off = sd.len() as u32;
            sd.extend_from_slice(bytes);
            off
        } else {
            0
        };
        let dacl_off = if let Some(bytes) = &dacl_bytes {
            let off = sd.len() as u32;
            sd.extend_from_slice(bytes);
            off
        } else {
            0
        };
        let owner_off = sd.len() as u32;
        sd.extend_from_slice(&owner);
        let group_off = sd.len() as u32;
        sd.extend_from_slice(&group);

        sd[4..8].copy_from_slice(&owner_off.to_le_bytes());
        sd[8..12].copy_from_slice(&group_off.to_le_bytes());
        sd[12..16].copy_from_slice(&sacl_off.to_le_bytes());
        sd[16..20].copy_from_slice(&dacl_off.to_le_bytes());
        sd
    }
}

static ETW_SECURITY: LazyLock<Mutex<BTreeMap<[u8; 16], ProviderSecurity>>> =
    LazyLock::new(Mutex::default);

unsafe fn read_guid(ptr: *const u8) -> Result<[u8; 16], u32> {
    if ptr.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    if inaccessible(ptr as usize, 16, false).is_some() {
        return Err(ERROR_NOACCESS);
    }
    let mut out = [0u8; 16];
    for (i, b) in out.iter_mut().enumerate() {
        *b = ptr.add(i).read_unaligned();
    }
    Ok(out)
}

pub unsafe extern "win64" fn EventAccessControl(
    guid: *const u8,
    operation: u32,
    sid: *const u8,
    rights: u32,
    allow_or_deny: u8,
) -> u32 {
    let guid = match read_guid(guid) {
        Ok(g) => g,
        Err(e) => return e,
    };
    if operation > EVENT_SECURITY_ADD_SACL {
        return ERROR_INVALID_PARAMETER;
    }
    let sid_bytes = match read_guest_sid(sid) {
        Ok(s) => s,
        Err(e) => return e,
    };
    let ace = match operation {
        EVENT_SECURITY_SET_DACL | EVENT_SECURITY_ADD_DACL => AceEntry {
            ace_type: if allow_or_deny != 0 {
                ACCESS_ALLOWED_ACE_TYPE
            } else {
                ACCESS_DENIED_ACE_TYPE
            },
            ace_flags: 0,
            rights,
            sid: sid_bytes,
        },
        EVENT_SECURITY_SET_SACL | EVENT_SECURITY_ADD_SACL => AceEntry {
            ace_type: SYSTEM_AUDIT_ACE_TYPE,
            ace_flags: if allow_or_deny != 0 {
                SUCCESSFUL_ACCESS_ACE_FLAG
            } else {
                FAILED_ACCESS_ACE_FLAG
            },
            rights,
            sid: sid_bytes,
        },
        _ => return ERROR_INVALID_PARAMETER,
    };

    let mut map = ETW_SECURITY.lock().unwrap();
    if !map.contains_key(&guid) && map.len() >= MAX_PROVIDERS {
        return ERROR_NOT_ENOUGH_MEMORY;
    }
    let entry = map
        .entry(guid)
        .or_insert_with(ProviderSecurity::default_descriptor);
    match operation {
        EVENT_SECURITY_SET_DACL => {
            entry.dacl = Some(vec![ace]);
        }
        EVENT_SECURITY_SET_SACL => {
            entry.sacl = Some(vec![ace]);
        }
        EVENT_SECURITY_ADD_DACL => {
            let list = entry.dacl.get_or_insert_with(Vec::new);
            if list.len() >= MAX_ACES {
                return ERROR_NOT_ENOUGH_MEMORY;
            }
            if ace.ace_type == ACCESS_DENIED_ACE_TYPE {
                let pos = list
                    .iter()
                    .position(|a| a.ace_type != ACCESS_DENIED_ACE_TYPE)
                    .unwrap_or(list.len());
                list.insert(pos, ace);
            } else {
                list.push(ace);
            }
        }
        EVENT_SECURITY_ADD_SACL => {
            let list = entry.sacl.get_or_insert_with(Vec::new);
            if list.len() >= MAX_ACES {
                return ERROR_NOT_ENOUGH_MEMORY;
            }
            list.push(ace);
        }
        _ => return ERROR_INVALID_PARAMETER,
    }
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn EventAccessQuery(
    guid: *const u8,
    buffer: *mut u8,
    buffer_size: *mut u32,
) -> u32 {
    let guid = match read_guid(guid) {
        Ok(g) => g,
        Err(e) => return e,
    };
    if buffer_size.is_null() || inaccessible(buffer_size as usize, 4, true).is_some() {
        return ERROR_INVALID_PARAMETER;
    }
    let capacity = buffer_size.read_unaligned() as usize;
    let sd = {
        let map = ETW_SECURITY.lock().unwrap();
        map.get(&guid)
            .cloned()
            .unwrap_or_else(ProviderSecurity::default_descriptor)
            .to_self_relative_sd()
    };
    buffer_size.write_unaligned(sd.len() as u32);
    if buffer.is_null() || capacity < sd.len() {
        return ERROR_MORE_DATA;
    }
    if inaccessible(buffer as usize, sd.len(), true).is_some() {
        return ERROR_NOACCESS;
    }
    std::ptr::copy_nonoverlapping(sd.as_ptr(), buffer, sd.len());
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn EventAccessRemove(guid: *const u8) -> u32 {
    let guid = match read_guid(guid) {
        Ok(g) => g,
        Err(e) => return e,
    };
    ETW_SECURITY.lock().unwrap().remove(&guid);
    ERROR_SUCCESS
}
