//! Retail Windows x64 `nsi.dll` object security (`NsiSetObjectSecurity`,
//! `NsiGetObjectSecurity`) and live guest-local DACL enforcement for NSI tables.
//!
//! # Verified retail Windows x64 contract
//! Verified statically via read-only `llvm-objdump -d --print-imm-hex` and
//! matched Microsoft public PDB symbols against:
//! - `nsi.dll` `10.0.26100.1` (`sha256: 9743ccd89135f06c25ff86ad084bec263a29e3c019691eb115c5d2fdc47122e1`,
//!   `nsi.pdb`, 26 exports):
//!   - `NsiGetObjectSecurity` (ord `#14`, RVA `0x2b60`, IOCTL `0x120037`, `0x30`-byte struct)
//!   - `NsiSetObjectSecurity` (ord `#24`, RVA `0x2ba0`, IOCTL `0x12003b`, `0x30`-byte struct)
//!   - Note: Wine's `nsi.spec` ord `#14` `NsiObjectSecurity` is absent from retail `nsi.dll`
//!     and is intentionally not exported here.
//! - `netio.sys` `10.0.15063.608` (`sha256: 038fa5f774ebe00600790db0fd0d756b9cad2b23544e62cb05ffbd8593225ca3`,
//!   `netio.pdb`):
//!   - `NsiSetObjectSecurity` (`0x1c0021130`): validates `SecurityDescriptor` via
//!     `RtlValidSecurityDescriptor` (`NULL`/invalid -> `STATUS_INVALID_PARAMETER`),
//!     defaults `SecurityInformation == 0` to `DACL_SECURITY_INFORMATION` (`0x4`),
//!     computes desired access (`READ_CONTROL` + `WRITE_OWNER` for `OWNER|GROUP`,
//!     `WRITE_DAC` for `DACL`, `ACCESS_SYSTEM_SECURITY` for `SACL`), and applies the
//!     update to `\Registry\Machine\System\CurrentControlSet\Control\Nsi\<Guid>\<Table>`.
//!   - `NsiGetObjectSecurity` (`0x1c00445f0`): resolves `<Guid>\<Table>` -> `<Guid>` ->
//!     `Control\Nsi` -> `NsiDefaultSecurityDescriptor`, checks `READ_CONTROL`
//!     (`OWNER|GROUP|DACL`) / `ACCESS_SYSTEM_SECURITY` (`SACL`), returns
//!     `ERROR_INSUFFICIENT_BUFFER` (`STATUS_BUFFER_TOO_SMALL`) with required byte length
//!     written to `+0x28` when the output buffer is too small, otherwise copies the
//!     self-relative `SECURITY_DESCRIPTOR` and writes its length to `+0x28`.
//!   - `NsipAccessCheck` (`0x1c001a240`) & `NsipCreateDefaultSecurityDescriptor` (`0x1c001d074`):
//!     uses registry `GENERIC_MAPPING` `[0x20019, 0x20006, 0x20019, 0xF003F]` and checks
//!     `KEY_READ` (`0x20019`) for reads/enumerations/change notifications,
//!     `KEY_READ | KEY_WRITE` (`0x2001F`) for writes, and
//!     `DELETE | KEY_READ | KEY_WRITE` (`0x3001F`) for `NSI_SET_RESET`.
//!     Default SD has `Owner = LocalSystem (S-1-5-18)`, `Group = LocalSystem (S-1-5-18)`,
//!     and DACL granting `KEY_ALL_ACCESS` (`0xF003F`) to `LocalSystem` & `Administrators`,
//!     `0x3001F` to `Network Configuration Operators` (`S-1-5-32-556`), and `KEY_READ`
//!     (`0x20019`) to `Authenticated Users`, `Users`, and `Everyone`.
//!
//! # Scope and limits
//! - Strictly guest-local: evaluates real guest security descriptors against the
//!   effective guest token via `crate::advapi32::user_object_check` and reads optional
//!   parent/object descriptors from the virtual guest registry
//!   `HKLM\System\CurrentControlSet\Control\Nsi`.
//! - Zero host mutation, zero host ACL/network/sysctl writes.
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::{
    identify_module, NpiModuleId, NsiModuleKind, ERROR_INVALID_PARAMETER, ERROR_NOT_SUPPORTED,
    ERROR_SUCCESS, MIT_GUID, NPI_MS_IPV4_MODULEID, NPI_MS_IPV6_MODULEID, NPI_MS_NDIS_MODULEID,
    NPI_MS_TCP_MODULEID, NPI_MS_UDP_MODULEID, NSI_IP_COMPARTMENT_TABLE, NSI_IP_FORWARD_TABLE,
    NSI_IP_ICMPSTATS_TABLE, NSI_IP_INTERFACE_TABLE, NSI_IP_IPSTATS_TABLE, NSI_IP_NEIGHBOUR_TABLE,
    NSI_IP_UNICAST_TABLE, NSI_NDIS_IFINFO_TABLE, NSI_NDIS_INDEX_LUID_TABLE, NSI_TCP_ALL_TABLE,
    NSI_TCP_ESTAB_TABLE, NSI_TCP_LISTEN_TABLE, NSI_TCP_STATS_TABLE, NSI_UDP_ENDPOINT_TABLE,
    NSI_UDP_STATS_TABLE,
};
use crate::advapi32::{
    build_well_known_sid, descriptor, machine_security_snapshot, token_user_sid, user_object_check,
    RegistrySecuritySnapshot,
};
use crate::kernel32::memory::inaccessible;
use crate::misc::iphlpapi::admin;
use crate::ntdll::{STATUS_BUFFER_TOO_SMALL, STATUS_SUCCESS};
use crate::types::err::{ERROR_INSUFFICIENT_BUFFER, ERROR_NOACCESS, ERROR_PRIVILEGE_NOT_HELD};
use crate::types::{DWORD, GUID, LPVOID};
use std::collections::BTreeMap;
use std::mem::{offset_of, size_of};
use std::ptr::{addr_of_mut, copy_nonoverlapping, null_mut};
use std::sync::{LazyLock, Mutex};

const NSI_TCP_CLOSING_TABLE: DWORD = 16;

const ERROR_INVALID_OWNER: DWORD = 1307;
const ERROR_INVALID_SECURITY_DESCR: DWORD = 1338;

const OWNER_SECURITY_INFORMATION: DWORD = 0x0000_0001;
const GROUP_SECURITY_INFORMATION: DWORD = 0x0000_0002;
const DACL_SECURITY_INFORMATION: DWORD = 0x0000_0004;
const SACL_SECURITY_INFORMATION: DWORD = 0x0000_0008;
const PROTECTED_DACL_SECURITY_INFORMATION: DWORD = 0x8000_0000;
const UNPROTECTED_DACL_SECURITY_INFORMATION: DWORD = 0x2000_0000;

const SE_OWNER_DEFAULTED: u16 = 0x0001;
const SE_GROUP_DEFAULTED: u16 = 0x0002;
const SE_DACL_PRESENT: u16 = 0x0004;
const SE_DACL_DEFAULTED: u16 = 0x0008;
const SE_SACL_PRESENT: u16 = 0x0010;
const SE_DACL_PROTECTED: u16 = 0x1000;
const SE_SELF_RELATIVE: u16 = 0x8000;

const READ_CONTROL: DWORD = 0x0002_0000;
const WRITE_DAC: DWORD = 0x0004_0000;
const WRITE_OWNER: DWORD = 0x0008_0000;

/// Registry-key generic mapping verified from `netio!NsipAccessCheck` (`0x1c001a26c..0x1c001a295`).
const NSI_GENERIC_MAPPING: [DWORD; 4] = [0x0002_0019, 0x0002_0006, 0x0002_0019, 0x000F_003F];

/// Access rights checked by `netio!NsipAccessCheck`:
/// - Read / Enumerate / Notify: `KEY_READ` (`0x0002_0019`)
/// - Write (Create / Set / Delete): `KEY_READ | KEY_WRITE` (`0x0002_001F`)
/// - Reset (`NSI_SET_RESET`): `DELETE | KEY_READ | KEY_WRITE` (`0x0003_001F`)
pub(super) const NSI_ACCESS_READ: DWORD = 0x0002_0019;
pub(super) const NSI_ACCESS_WRITE: DWORD = 0x0002_001F;
pub(super) const NSI_ACCESS_RESET: DWORD = 0x0003_001F;

const NSI_REG_ROOT: &str = r"System\CurrentControlSet\Control\Nsi";
const RELATIVE_SD_HEADER_LEN: usize = 20;
const ABSOLUTE_SD_HEADER_LEN: usize = 40;
const MAX_SD_BYTES: usize = 65_536;

/// Verified `0x30`-byte parameter structure for `NsiGetObjectSecurity` (IOCTL `0x120037`)
/// and `NsiSetObjectSecurity` (IOCTL `0x12003b`).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct NsiObjectSecurityParams {
    pub module_handle: DWORD,
    pub _pad0: DWORD,
    pub module_id: *const NpiModuleId,
    pub object_index: DWORD,
    pub _pad1: DWORD,
    pub security_information: DWORD,
    pub _pad2: DWORD,
    pub security_descriptor: LPVOID,
    pub security_descriptor_length: DWORD,
    pub _pad3: DWORD,
}

const _: () = {
    assert!(size_of::<NsiObjectSecurityParams>() == 0x30);
    assert!(offset_of!(NsiObjectSecurityParams, module_handle) == 0x00);
    assert!(offset_of!(NsiObjectSecurityParams, module_id) == 0x08);
    assert!(offset_of!(NsiObjectSecurityParams, object_index) == 0x10);
    assert!(offset_of!(NsiObjectSecurityParams, security_information) == 0x18);
    assert!(offset_of!(NsiObjectSecurityParams, security_descriptor) == 0x20);
    assert!(offset_of!(NsiObjectSecurityParams, security_descriptor_length) == 0x28);
};

#[derive(Clone, PartialEq, Eq)]
struct ParsedSd {
    control: u16,
    owner: Vec<u8>,
    group: Vec<u8>,
    sacl: Vec<u8>,
    dacl: Vec<u8>,
}

impl ParsedSd {
    fn from_relative_bytes(bytes: &[u8]) -> Result<Self, DWORD> {
        if bytes.len() < RELATIVE_SD_HEADER_LEN || bytes[0] != 1 {
            return Err(ERROR_INVALID_SECURITY_DESCR);
        }
        let control = u16::from_le_bytes([bytes[2], bytes[3]]);
        if (control & SE_SELF_RELATIVE) == 0 {
            return Err(ERROR_INVALID_SECURITY_DESCR);
        }
        let read_u32 = |off: usize| -> usize {
            u32::from_le_bytes([bytes[off], bytes[off + 1], bytes[off + 2], bytes[off + 3]])
                as usize
        };
        let owner_off = read_u32(4);
        let group_off = read_u32(8);
        let sacl_off = read_u32(12);
        let dacl_off = read_u32(16);

        let owner = read_sid_at(bytes, owner_off)?;
        let group = read_sid_at(bytes, group_off)?;
        let sacl = if (control & SE_SACL_PRESENT) != 0 {
            read_acl_at(bytes, sacl_off)?
        } else {
            Vec::new()
        };
        let dacl = if (control & SE_DACL_PRESENT) != 0 {
            read_acl_at(bytes, dacl_off)?
        } else {
            Vec::new()
        };

        Ok(Self {
            control: control | SE_SELF_RELATIVE,
            owner,
            group,
            sacl,
            dacl,
        })
    }

    fn to_relative_bytes(&self) -> Vec<u8> {
        let mut out = vec![0u8; RELATIVE_SD_HEADER_LEN];
        out[0] = 1;
        out[1] = 0;
        out[2..4].copy_from_slice(&(self.control | SE_SELF_RELATIVE).to_le_bytes());

        let mut append_part = |part: &[u8], present: bool| -> u32 {
            if !present || part.is_empty() {
                return 0;
            }
            while out.len() % 4 != 0 {
                out.push(0);
            }
            let off = out.len() as u32;
            out.extend_from_slice(part);
            off
        };

        let owner_off = append_part(&self.owner, true);
        let group_off = append_part(&self.group, true);
        let sacl_off = append_part(&self.sacl, (self.control & SE_SACL_PRESENT) != 0);
        let dacl_off = append_part(&self.dacl, (self.control & SE_DACL_PRESENT) != 0);

        out[4..8].copy_from_slice(&owner_off.to_le_bytes());
        out[8..12].copy_from_slice(&group_off.to_le_bytes());
        out[12..16].copy_from_slice(&sacl_off.to_le_bytes());
        out[16..20].copy_from_slice(&dacl_off.to_le_bytes());
        out
    }

    fn merge(&mut self, info: DWORD, incoming: &ParsedSd) {
        if (info & OWNER_SECURITY_INFORMATION) != 0 {
            self.control =
                (self.control & !SE_OWNER_DEFAULTED) | (incoming.control & SE_OWNER_DEFAULTED);
            self.owner.clone_from(&incoming.owner);
        }
        if (info & GROUP_SECURITY_INFORMATION) != 0 {
            self.control =
                (self.control & !SE_GROUP_DEFAULTED) | (incoming.control & SE_GROUP_DEFAULTED);
            self.group.clone_from(&incoming.group);
        }
        if (info & DACL_SECURITY_INFORMATION) != 0 {
            const DACL_CONTROL_MASK: u16 = SE_DACL_PRESENT | SE_DACL_DEFAULTED | SE_DACL_PROTECTED;
            self.control =
                (self.control & !DACL_CONTROL_MASK) | (incoming.control & DACL_CONTROL_MASK);
            self.dacl.clone_from(&incoming.dacl);
        }
        if (info & PROTECTED_DACL_SECURITY_INFORMATION) != 0 {
            self.control |= SE_DACL_PROTECTED;
        } else if (info & UNPROTECTED_DACL_SECURITY_INFORMATION) != 0 {
            self.control &= !SE_DACL_PROTECTED;
        }
        self.control |= SE_SELF_RELATIVE;
    }
}

fn read_sid_at(bytes: &[u8], off: usize) -> Result<Vec<u8>, DWORD> {
    if off == 0 {
        return Ok(Vec::new());
    }
    if off < RELATIVE_SD_HEADER_LEN || off % 4 != 0 {
        return Err(ERROR_INVALID_SECURITY_DESCR);
    }
    let head_end = off.checked_add(8).ok_or(ERROR_INVALID_SECURITY_DESCR)?;
    let head = bytes
        .get(off..head_end)
        .ok_or(ERROR_INVALID_SECURITY_DESCR)?;
    if head[0] != 1 || head[1] > 15 {
        return Err(ERROR_INVALID_SECURITY_DESCR);
    }
    let len = 8usize + (head[1] as usize) * 4;
    let end = off.checked_add(len).ok_or(ERROR_INVALID_SECURITY_DESCR)?;
    let slice = bytes.get(off..end).ok_or(ERROR_INVALID_SECURITY_DESCR)?;
    Ok(slice.to_vec())
}

fn read_acl_at(bytes: &[u8], off: usize) -> Result<Vec<u8>, DWORD> {
    if off == 0 {
        return Ok(Vec::new());
    }
    if off < RELATIVE_SD_HEADER_LEN {
        return Err(ERROR_INVALID_SECURITY_DESCR);
    }
    let head_end = off.checked_add(8).ok_or(ERROR_INVALID_SECURITY_DESCR)?;
    let head = bytes
        .get(off..head_end)
        .ok_or(ERROR_INVALID_SECURITY_DESCR)?;
    let len = u16::from_le_bytes([head[2], head[3]]) as usize;
    if len < 8 {
        return Err(ERROR_INVALID_SECURITY_DESCR);
    }
    let end = off.checked_add(len).ok_or(ERROR_INVALID_SECURITY_DESCR)?;
    let slice = bytes.get(off..end).ok_or(ERROR_INVALID_SECURITY_DESCR)?;
    Ok(slice.to_vec())
}

fn build_allow_dacl(entries: &[(DWORD, Vec<u8>)]) -> Vec<u8> {
    let mut aces = Vec::new();
    for (mask, sid) in entries {
        let ace_size = (8 + sid.len()) as u16;
        aces.push(0u8); // ACCESS_ALLOWED_ACE_TYPE
        aces.push(0u8); // flags
        aces.extend_from_slice(&ace_size.to_le_bytes());
        aces.extend_from_slice(&mask.to_le_bytes());
        aces.extend_from_slice(sid);
    }
    let total_len = (8 + aces.len()) as u16;
    let mut acl = Vec::with_capacity(total_len as usize);
    acl.push(2u8); // ACL_REVISION
    acl.push(0u8); // Sbz1
    acl.extend_from_slice(&total_len.to_le_bytes());
    acl.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    acl.extend_from_slice(&0u16.to_le_bytes()); // Sbz2
    acl.extend_from_slice(&aces);
    acl
}

fn build_default_nsi_sd() -> ParsedSd {
    let local_system = build_well_known_sid(5, &[18]); // S-1-5-18 (SY)
    let administrators = build_well_known_sid(5, &[32, 544]); // S-1-5-32-544 (BA)
    let net_config_ops = build_well_known_sid(5, &[32, 556]); // S-1-5-32-556 (NO)
    let auth_users = build_well_known_sid(5, &[11]); // S-1-5-11 (AU)
    let users = build_well_known_sid(5, &[32, 545]); // S-1-5-32-545 (BU)
    let everyone = build_well_known_sid(1, &[0]); // S-1-1-0 (WD)

    let dacl = build_allow_dacl(&[
        (0x000F_003F, local_system.clone()),
        (0x000F_003F, administrators),
        (NSI_ACCESS_RESET, net_config_ops),
        (NSI_ACCESS_READ, auth_users),
        (NSI_ACCESS_READ, users),
        (NSI_ACCESS_READ, everyone),
    ]);

    ParsedSd {
        control: SE_SELF_RELATIVE | SE_DACL_PRESENT,
        owner: local_system.clone(),
        group: local_system,
        sacl: Vec::new(),
        dacl,
    }
}

static DEFAULT_NSI_SD: LazyLock<ParsedSd> = LazyLock::new(build_default_nsi_sd);

type RegSecuritySnapshot = Option<RegistrySecuritySnapshot>;

struct StoredSecurity {
    sd: ParsedSd,
    base_reg_sd: RegSecuritySnapshot,
}

static SECURITY_STORE: LazyLock<Mutex<BTreeMap<(u8, DWORD), StoredSecurity>>> =
    LazyLock::new(|| Mutex::new(BTreeMap::new()));

fn module_key(kind: NsiModuleKind) -> u8 {
    match kind {
        NsiModuleKind::Ndis => 0,
        NsiModuleKind::Ipv4 => 1,
        NsiModuleKind::Ipv6 => 2,
        NsiModuleKind::Tcp => 3,
        NsiModuleKind::Udp => 4,
    }
}

fn module_guid(kind: NsiModuleKind) -> GUID {
    match kind {
        NsiModuleKind::Ndis => NPI_MS_NDIS_MODULEID.guid,
        NsiModuleKind::Ipv4 => NPI_MS_IPV4_MODULEID.guid,
        NsiModuleKind::Ipv6 => NPI_MS_IPV6_MODULEID.guid,
        NsiModuleKind::Tcp => NPI_MS_TCP_MODULEID.guid,
        NsiModuleKind::Udp => NPI_MS_UDP_MODULEID.guid,
    }
}

fn supports_object_security(module: NsiModuleKind, table: DWORD) -> bool {
    match module {
        NsiModuleKind::Ndis => matches!(table, NSI_NDIS_IFINFO_TABLE | NSI_NDIS_INDEX_LUID_TABLE),
        NsiModuleKind::Ipv4 | NsiModuleKind::Ipv6 => matches!(
            table,
            NSI_IP_COMPARTMENT_TABLE
                | NSI_IP_ICMPSTATS_TABLE
                | NSI_IP_IPSTATS_TABLE
                | NSI_IP_INTERFACE_TABLE
                | NSI_IP_UNICAST_TABLE
                | NSI_IP_NEIGHBOUR_TABLE
                | NSI_IP_FORWARD_TABLE
        ),
        NsiModuleKind::Tcp => matches!(
            table,
            NSI_TCP_STATS_TABLE
                | NSI_TCP_ALL_TABLE
                | NSI_TCP_ESTAB_TABLE
                | NSI_TCP_LISTEN_TABLE
                | NSI_TCP_CLOSING_TABLE
        ),
        NsiModuleKind::Udp => matches!(table, NSI_UDP_STATS_TABLE | NSI_UDP_ENDPOINT_TABLE),
    }
}

fn format_guid(g: &GUID) -> String {
    format!(
        "{{{:08x}-{:04x}-{:04x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}}}",
        g.data1,
        g.data2,
        g.data3,
        g.data4[0],
        g.data4[1],
        g.data4[2],
        g.data4[3],
        g.data4[4],
        g.data4[5],
        g.data4[6],
        g.data4[7],
    )
}

/// Mirror `netio!NsipOpenInformationObjectKeyOrParent`: probe object key
/// `Control\Nsi\{guid}\{table}`, then module key `Control\Nsi\{guid}`, then
/// root `Control\Nsi` for an explicitly configured guest registry descriptor.
fn read_registry_security_hierarchy(guid: &GUID, table: DWORD) -> RegSecuritySnapshot {
    let guid_str = format_guid(guid);
    machine_security_snapshot(&[
        format!("{NSI_REG_ROOT}\\{guid_str}\\{table}"),
        format!("{NSI_REG_ROOT}\\{guid_str}"),
        NSI_REG_ROOT.to_string(),
    ])
}

fn resolve_effective_sd(
    store: &mut BTreeMap<(u8, DWORD), StoredSecurity>,
    kind: NsiModuleKind,
    guid: &GUID,
    table: DWORD,
) -> Result<(ParsedSd, RegSecuritySnapshot), DWORD> {
    let reg_snap = read_registry_security_hierarchy(guid, table);
    let key = (module_key(kind), table);
    if let Some(entry) = store.get(&key) {
        if entry.base_reg_sd == reg_snap {
            return Ok((entry.sd.clone(), reg_snap));
        }
        store.remove(&key);
    }
    let sd = match &reg_snap {
        Some(snapshot) => ParsedSd::from_relative_bytes(&snapshot.descriptor)?,
        None => DEFAULT_NSI_SD.clone(),
    };
    Ok((sd, reg_snap))
}

fn effective_sd(kind: NsiModuleKind, guid: &GUID, table: DWORD) -> Result<ParsedSd, DWORD> {
    let mut store = SECURITY_STORE.lock().unwrap_or_else(|e| e.into_inner());
    resolve_effective_sd(&mut store, kind, guid, table).map(|(sd, _)| sd)
}

fn evaluate_access(sd: &ParsedSd, desired: DWORD) -> Result<(), DWORD> {
    let bytes = sd.to_relative_bytes();
    // The effective token query cannot open anonymous impersonation tokens.
    // NSI returns the access decision, not the internal token-open error.
    const ERROR_BAD_IMPERSONATION_LEVEL: DWORD = 1346;
    const ERROR_CANT_OPEN_ANONYMOUS: DWORD = 1347;
    match user_object_check(&bytes, desired, NSI_GENERIC_MAPPING) {
        Ok(_) => Ok(()),
        Err(ERROR_BAD_IMPERSONATION_LEVEL | ERROR_CANT_OPEN_ANONYMOUS) => {
            Err(crate::types::err::ERROR_ACCESS_DENIED)
        }
        Err(code) => Err(code),
    }
}

/// Enforce `KEY_READ` (`0x20019`) against the object's effective guest DACL.
pub(super) fn check_read(module: NsiModuleKind, table: DWORD) -> Result<(), DWORD> {
    if !supports_object_security(module, table) {
        return Err(ERROR_NOT_SUPPORTED);
    }
    let guid = module_guid(module);
    let sd = effective_sd(module, &guid, table)?;
    evaluate_access(&sd, NSI_ACCESS_READ)
}

/// Enforce `KEY_READ | KEY_WRITE` (`0x2001F`) or `DELETE | KEY_READ | KEY_WRITE`
/// (`0x3001F`, for `NSI_SET_RESET`) against the object's effective guest DACL.
pub(super) fn check_write(
    module: NsiModuleKind,
    table: DWORD,
    is_reset: bool,
) -> Result<(), DWORD> {
    if !supports_object_security(module, table) {
        return Err(ERROR_NOT_SUPPORTED);
    }
    let guid = module_guid(module);
    let sd = effective_sd(module, &guid, table)?;
    let desired = if is_reset {
        NSI_ACCESS_RESET
    } else {
        NSI_ACCESS_WRITE
    };
    evaluate_access(&sd, desired)
}

fn spans_overlap(a_start: usize, a_len: usize, b_start: usize, b_len: usize) -> bool {
    if a_len == 0 || b_len == 0 {
        return false;
    }
    let Some(a_end) = a_start.checked_add(a_len) else {
        return true;
    };
    let Some(b_end) = b_start.checked_add(b_len) else {
        return true;
    };
    a_start < b_end && b_start < a_end
}

unsafe fn resolve_target(
    module_handle: DWORD,
    module_id: *const NpiModuleId,
    table: DWORD,
) -> Result<(NsiModuleKind, GUID), DWORD> {
    if module_handle != 0 {
        return Err(ERROR_NOT_SUPPORTED);
    }
    if module_id.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    if inaccessible(module_id as usize, size_of::<NpiModuleId>(), false).is_some() {
        return Err(ERROR_NOACCESS);
    }
    let id = module_id.read_unaligned();
    if usize::from(id.length) != size_of::<NpiModuleId>() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    if id.module_type != MIT_GUID {
        return Err(ERROR_NOT_SUPPORTED);
    }
    let kind = identify_module(&id).ok_or(ERROR_NOT_SUPPORTED)?;
    if !supports_object_security(kind, table) {
        return Err(ERROR_NOT_SUPPORTED);
    }
    Ok((kind, id.guid))
}

unsafe fn read_guest_sd(sd: LPVOID, declared_len: DWORD) -> Result<ParsedSd, DWORD> {
    if sd.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let sd_ptr = sd.cast::<u8>();
    if inaccessible(sd_ptr as usize, RELATIVE_SD_HEADER_LEN, false).is_some() {
        return Err(ERROR_NOACCESS);
    }
    let mut head = [0u8; 4];
    copy_nonoverlapping(sd_ptr, head.as_mut_ptr(), 4);
    if head[0] != 1 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let control = u16::from_le_bytes([head[2], head[3]]);
    let is_relative = (control & SE_SELF_RELATIVE) != 0;

    if !is_relative {
        if inaccessible(sd_ptr as usize, ABSOLUTE_SD_HEADER_LEN, false).is_some() {
            return Err(ERROR_NOACCESS);
        }
        if declared_len != 0 && (declared_len as usize) < ABSOLUTE_SD_HEADER_LEN {
            return Err(ERROR_INVALID_PARAMETER);
        }
        // Probe any non-null component pointers in an absolute SD so unreadable
        // guard pages report ERROR_NOACCESS cleanly.
        let mut ptrs = [0usize; 4];
        for (i, slot) in ptrs.iter_mut().enumerate() {
            let mut raw = [0u8; size_of::<usize>()];
            copy_nonoverlapping(sd_ptr.add(8 + i * 8), raw.as_mut_ptr(), size_of::<usize>());
            *slot = usize::from_le_bytes(raw);
        }
        let check_flags = [
            true,
            true,
            (control & SE_SACL_PRESENT) != 0,
            (control & SE_DACL_PRESENT) != 0,
        ];
        for (ptr, active) in ptrs.into_iter().zip(check_flags) {
            if active && ptr != 0 && inaccessible(ptr, 8, false).is_some() {
                return Err(ERROR_NOACCESS);
            }
        }
    } else if declared_len != 0 {
        let decl = declared_len as usize;
        if decl < RELATIVE_SD_HEADER_LEN || decl > MAX_SD_BYTES {
            return Err(ERROR_INVALID_PARAMETER);
        }
        if inaccessible(sd_ptr as usize, decl, false).is_some() {
            return Err(ERROR_NOACCESS);
        }
        if descriptor::valid_relative(sd_ptr, declared_len, 0) == 0 {
            return Err(ERROR_INVALID_PARAMETER);
        }
    } else if descriptor::valid(sd_ptr) == 0 {
        return Err(ERROR_INVALID_PARAMETER);
    }

    let mut needed: u32 = 0;
    let probe = descriptor::make_relative(sd_ptr, null_mut(), &mut needed, false);
    if probe != STATUS_BUFFER_TOO_SMALL {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let needed_usize = needed as usize;
    if needed_usize < RELATIVE_SD_HEADER_LEN || needed_usize > MAX_SD_BYTES {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let mut rel = vec![0u8; needed_usize];
    let rc = descriptor::make_relative(sd_ptr, rel.as_mut_ptr(), &mut needed, false);
    if rc != STATUS_SUCCESS {
        return Err(ERROR_INVALID_PARAMETER);
    }
    ParsedSd::from_relative_bytes(&rel).map_err(|_| ERROR_INVALID_PARAMETER)
}

fn validate_get_security_info(info: DWORD) -> Result<DWORD, DWORD> {
    if (info & SACL_SECURITY_INFORMATION) != 0 {
        return Err(ERROR_PRIVILEGE_NOT_HELD);
    }
    let allowed =
        OWNER_SECURITY_INFORMATION | GROUP_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION;
    if info == 0 || (info & !allowed) != 0 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    Ok(READ_CONTROL)
}

fn validate_set_security_info(raw_info: DWORD) -> Result<(DWORD, DWORD), DWORD> {
    // Verified `netio!NsiSetObjectSecurity` (`0x1c00211a4`): 0 defaults to DACL_SECURITY_INFORMATION.
    let info = if raw_info == 0 {
        DACL_SECURITY_INFORMATION
    } else {
        raw_info
    };
    if (info & SACL_SECURITY_INFORMATION) != 0 {
        return Err(ERROR_PRIVILEGE_NOT_HELD);
    }
    let prot_flags = PROTECTED_DACL_SECURITY_INFORMATION | UNPROTECTED_DACL_SECURITY_INFORMATION;
    let allowed = OWNER_SECURITY_INFORMATION
        | GROUP_SECURITY_INFORMATION
        | DACL_SECURITY_INFORMATION
        | prot_flags;
    if (info & !allowed) != 0 || (info & 0x7) == 0 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    if (info & prot_flags) != 0
        && ((info & DACL_SECURITY_INFORMATION) == 0 || (info & prot_flags) == prot_flags)
    {
        return Err(ERROR_INVALID_PARAMETER);
    }

    // Verified `netio!NsiSetObjectSecurity` (`0x1c00211ab..0x1c00211e5`):
    // READ_CONTROL is always required, plus WRITE_OWNER for OWNER|GROUP and WRITE_DAC for DACL.
    let mut desired = READ_CONTROL;
    if (info & (OWNER_SECURITY_INFORMATION | GROUP_SECURITY_INFORMATION)) != 0 {
        desired |= WRITE_OWNER;
    }
    if (info & DACL_SECURITY_INFORMATION) != 0 {
        desired |= WRITE_DAC;
    }
    Ok((info, desired))
}

// ---------------------------------------------------------------------------
// Exported Win64 APIs (re-exported via misc/nsi.rs `// @exports`)
// ---------------------------------------------------------------------------

/// Retail `nsi.dll` ord `#14` (`NsiGetObjectSecurity`, RVA `0x2b60`, IOCTL `0x120037`).
/// Queries the effective self-relative `SECURITY_DESCRIPTOR` of a guest NSI object.
pub unsafe extern "win64" fn NsiGetObjectSecurity(params: *mut NsiObjectSecurityParams) -> DWORD {
    if params.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    if inaccessible(params as usize, size_of::<NsiObjectSecurityParams>(), true).is_some() {
        return ERROR_NOACCESS;
    }
    let p = params.read_unaligned();
    let (kind, guid) = match resolve_target(p.module_handle, p.module_id, p.object_index) {
        Ok(v) => v,
        Err(rc) => return rc,
    };
    let desired = match validate_get_security_info(p.security_information) {
        Ok(v) => v,
        Err(rc) => return rc,
    };
    if p.security_descriptor.is_null() && p.security_descriptor_length != 0 {
        return ERROR_INVALID_PARAMETER;
    }

    let sd = match effective_sd(kind, &guid, p.object_index) {
        Ok(sd) => sd,
        Err(rc) => return rc,
    };
    if let Err(rc) = evaluate_access(&sd, desired) {
        return rc;
    }

    let bytes = sd.to_relative_bytes();
    let needed = bytes.len() as DWORD;
    if p.security_descriptor.is_null() || p.security_descriptor_length < needed {
        addr_of_mut!((*params).security_descriptor_length).write_unaligned(needed);
        return ERROR_INSUFFICIENT_BUFFER;
    }
    if spans_overlap(
        params as usize,
        size_of::<NsiObjectSecurityParams>(),
        p.security_descriptor as usize,
        bytes.len(),
    ) {
        return ERROR_INVALID_PARAMETER;
    }
    if inaccessible(p.security_descriptor as usize, bytes.len(), true).is_some() {
        return ERROR_NOACCESS;
    }
    copy_nonoverlapping(
        bytes.as_ptr(),
        p.security_descriptor.cast::<u8>(),
        bytes.len(),
    );
    addr_of_mut!((*params).security_descriptor_length).write_unaligned(needed);
    ERROR_SUCCESS
}

/// Retail `nsi.dll` ord `#24` (`NsiSetObjectSecurity`, RVA `0x2ba0`, IOCTL `0x12003b`).
/// Updates the guest-local `SECURITY_DESCRIPTOR` of an NSI object and enforces it on
/// subsequent NSI queries, mutations, and change notifications.
pub unsafe extern "win64" fn NsiSetObjectSecurity(params: *mut NsiObjectSecurityParams) -> DWORD {
    if params.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    if inaccessible(params as usize, size_of::<NsiObjectSecurityParams>(), false).is_some() {
        return ERROR_NOACCESS;
    }
    let p = params.read_unaligned();
    let incoming = match read_guest_sd(p.security_descriptor, p.security_descriptor_length) {
        Ok(sd) => sd,
        Err(rc) => return rc,
    };
    let (kind, guid) = match resolve_target(p.module_handle, p.module_id, p.object_index) {
        Ok(v) => v,
        Err(rc) => return rc,
    };
    let (info, desired) = match validate_set_security_info(p.security_information) {
        Ok(v) => v,
        Err(rc) => return rc,
    };

    if (info & OWNER_SECURITY_INFORMATION) != 0 && incoming.owner.is_empty() {
        return ERROR_INVALID_SECURITY_DESCR;
    }
    if (info & GROUP_SECURITY_INFORMATION) != 0 && incoming.group.is_empty() {
        return ERROR_INVALID_SECURITY_DESCR;
    }
    if (info & DACL_SECURITY_INFORMATION) != 0 && (incoming.control & SE_DACL_PRESENT) == 0 {
        return ERROR_INVALID_SECURITY_DESCR;
    }

    // Two writers must not both authorize against the pre-update descriptor.
    let mut store = SECURITY_STORE.lock().unwrap_or_else(|e| e.into_inner());
    let (current_sd, reg_snap) = match resolve_effective_sd(&mut store, kind, &guid, p.object_index)
    {
        Ok(pair) => pair,
        Err(rc) => return rc,
    };
    if let Err(rc) = evaluate_access(&current_sd, desired) {
        return rc;
    }
    if (info & OWNER_SECURITY_INFORMATION) != 0
        && incoming.owner != token_user_sid()
        && !admin::can_write()
    {
        return ERROR_INVALID_OWNER;
    }

    let mut updated = current_sd;
    updated.merge(info, &incoming);
    let key = (module_key(kind), p.object_index);
    store.insert(
        key,
        StoredSecurity {
            sd: updated,
            base_reg_sd: reg_snap,
        },
    );
    ERROR_SUCCESS
}

// ---------------------------------------------------------------------------
// Unit tests (must remain at the bottom for win32-rt/build.rs export scanner)
// ---------------------------------------------------------------------------

#[cfg(test)]
pub(super) struct ResetObjectSecurityGuard {
    key: (u8, DWORD),
    prev: Option<StoredSecurity>,
}

#[cfg(test)]
impl ResetObjectSecurityGuard {
    pub(super) fn new(module: NsiModuleKind, table: DWORD) -> Self {
        let key = (module_key(module), table);
        let prev = SECURITY_STORE
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&key);
        Self { key, prev }
    }
}

#[cfg(test)]
impl Drop for ResetObjectSecurityGuard {
    fn drop(&mut self) {
        let mut store = SECURITY_STORE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(prev) = self.prev.take() {
            store.insert(self.key, prev);
        } else {
            store.remove(&self.key);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advapi32::{RegCloseKey, RegOpenKeyExW};
    use crate::strings::to_wide_z;
    use crate::types::HANDLE;
    const HKEY_LOCAL_MACHINE: HANDLE = 0x8000_0002usize as HANDLE;

    struct RegKeyGuard(HANDLE);
    impl Drop for RegKeyGuard {
        fn drop(&mut self) {
            unsafe {
                RegCloseKey(self.0);
            }
        }
    }
    use crate::advapi32::{
        AddAccessAllowedAce, ConvertStringSecurityDescriptorToSecurityDescriptorW,
        GetSecurityDescriptorControl, GetSecurityDescriptorDacl, GetSecurityDescriptorOwner,
        InitializeAcl, InitializeSecurityDescriptor, IsValidSecurityDescriptor, RegCreateKeyExW,
        RegDeleteKeyW, RegDeleteValueW, RegSetKeySecurity, SetSecurityDescriptorDacl,
    };
    use crate::kernel32::memory::{LocalFree, VirtualAlloc, VirtualFree, VirtualProtect};
    use crate::misc::nsi::retail::{
        NsiAllocateAndGetPersistentDataWithMaskTable,
        NsiEnumerateObjectsAllPersistentParametersWithMask, NsiFreePersistentDataWithMaskTable,
        NsiGetAllPersistentParametersWithMask, NsiSetAllPersistentParametersWithMask,
    };
    use crate::types::err::ERROR_ACCESS_DENIED;
    use crate::types::{BOOL, FALSE, TRUE};
    use std::ptr::{null, null_mut};

    const MEM_COMMIT_RESERVE: u32 = 0x0000_3000;
    const MEM_RELEASE: u32 = 0x0000_8000;
    const PAGE_NOACCESS: u32 = 0x01;
    const PAGE_READONLY: u32 = 0x02;
    const PAGE_READWRITE: u32 = 0x04;
    const PAGE_STRIDE: usize = 0x4000;

    fn sddl_to_sd(sddl: &str) -> Vec<u8> {
        let wide = to_wide_z(sddl);
        let mut raw: LPVOID = null_mut();
        let mut len: DWORD = 0;
        unsafe {
            assert_eq!(
                ConvertStringSecurityDescriptorToSecurityDescriptorW(
                    wide.as_ptr(),
                    1,
                    &mut raw,
                    &mut len,
                ),
                TRUE,
                "SDDL parse failed for {sddl}"
            );
            assert!(!raw.is_null() && len >= 20);
            let mut out = vec![0u8; len as usize];
            copy_nonoverlapping(raw.cast::<u8>(), out.as_mut_ptr(), len as usize);
            assert!(LocalFree(raw).is_null());
            out
        }
    }

    #[test]
    fn anonymous_impersonation_denies_access_without_process_fallback() {
        let sd = ParsedSd::from_relative_bytes(&sddl_to_sd("O:SYG:SYD:(A;;0x20019;;;BU)")).unwrap();
        assert_eq!(evaluate_access(&sd, NSI_ACCESS_READ), Ok(()));
        unsafe {
            assert_ne!(
                crate::advapi32::ImpersonateAnonymousToken(crate::handles::CURRENT_THREAD),
                0
            );
            let result = evaluate_access(&sd, NSI_ACCESS_READ);
            assert_ne!(crate::advapi32::RevertToSelf(), 0);
            assert_eq!(result, Err(crate::types::err::ERROR_ACCESS_DENIED));
        }
        assert_eq!(evaluate_access(&sd, NSI_ACCESS_READ), Ok(()));
    }

    #[test]
    fn exports_registered_and_wine_typo_remains_stub() {
        let get_ptr = crate::lookup("nsi.dll", "NsiGetObjectSecurity")
            .expect("NsiGetObjectSecurity must be exported");
        assert_eq!(get_ptr, NsiGetObjectSecurity as *const ());
        assert!(!crate::is_wine_stub(get_ptr));

        let set_ptr = crate::lookup("nsi.dll", "NsiSetObjectSecurity")
            .expect("NsiSetObjectSecurity must be exported");
        assert_eq!(set_ptr, NsiSetObjectSecurity as *const ());
        assert!(!crate::is_wine_stub(set_ptr));

        let typo_ptr = crate::lookup("nsi.dll", "NsiObjectSecurity")
            .expect("Wine typo NsiObjectSecurity remains resolvable as stub");
        assert!(crate::is_wine_stub(typo_ptr));
    }

    #[test]
    fn negative_validation_guard_pages_and_default_acl_rejection() {
        let _guard = ResetObjectSecurityGuard::new(NsiModuleKind::Ipv4, NSI_IP_COMPARTMENT_TABLE);
        let unknown_mod = NpiModuleId {
            length: size_of::<NpiModuleId>() as u16,
            _pad: 0,
            module_type: MIT_GUID,
            guid: GUID {
                data1: 0xDEAD_BEEF,
                data2: 0x9B1A,
                data3: 0x11D4,
                data4: [0x91, 0x23, 0x00, 0x50, 0x04, 0x77, 0x59, 0xBC],
            },
        };
        let mut bad_len_mod = NPI_MS_IPV4_MODULEID;
        bad_len_mod.length = 8;

        let valid_sd = sddl_to_sd("D:(A;;0xF003F;;;BA)(A;;0x20019;;;WD)");

        unsafe {
            assert_eq!(NsiGetObjectSecurity(null_mut()), ERROR_INVALID_PARAMETER);
            assert_eq!(NsiSetObjectSecurity(null_mut()), ERROR_INVALID_PARAMETER);

            // Bad module_handle, null/unknown/bad-length module_id, unsupported table.
            let mut p = NsiObjectSecurityParams {
                module_handle: 1,
                _pad0: 0,
                module_id: &NPI_MS_IPV4_MODULEID,
                object_index: NSI_IP_COMPARTMENT_TABLE,
                _pad1: 0,
                security_information: DACL_SECURITY_INFORMATION,
                _pad2: 0,
                security_descriptor: valid_sd.as_ptr() as LPVOID,
                security_descriptor_length: valid_sd.len() as DWORD,
                _pad3: 0,
            };
            assert_eq!(NsiSetObjectSecurity(&mut p), ERROR_NOT_SUPPORTED);
            assert_eq!(NsiGetObjectSecurity(&mut p), ERROR_NOT_SUPPORTED);

            p.module_handle = 0;
            p.module_id = null();
            assert_eq!(NsiSetObjectSecurity(&mut p), ERROR_INVALID_PARAMETER);
            assert_eq!(NsiGetObjectSecurity(&mut p), ERROR_INVALID_PARAMETER);

            p.module_id = &bad_len_mod;
            assert_eq!(NsiSetObjectSecurity(&mut p), ERROR_INVALID_PARAMETER);
            assert_eq!(NsiGetObjectSecurity(&mut p), ERROR_INVALID_PARAMETER);

            p.module_id = &unknown_mod;
            assert_eq!(NsiSetObjectSecurity(&mut p), ERROR_NOT_SUPPORTED);
            assert_eq!(NsiGetObjectSecurity(&mut p), ERROR_NOT_SUPPORTED);

            p.module_id = &NPI_MS_IPV4_MODULEID;
            p.object_index = 999;
            assert_eq!(NsiSetObjectSecurity(&mut p), ERROR_NOT_SUPPORTED);
            assert_eq!(NsiGetObjectSecurity(&mut p), ERROR_NOT_SUPPORTED);

            // Bad security_information flags and SACL privilege check.
            p.object_index = NSI_IP_COMPARTMENT_TABLE;
            p.security_information = SACL_SECURITY_INFORMATION;
            assert_eq!(NsiSetObjectSecurity(&mut p), ERROR_PRIVILEGE_NOT_HELD);
            assert_eq!(NsiGetObjectSecurity(&mut p), ERROR_PRIVILEGE_NOT_HELD);

            p.security_information = 0x100;
            assert_eq!(NsiSetObjectSecurity(&mut p), ERROR_INVALID_PARAMETER);
            assert_eq!(NsiGetObjectSecurity(&mut p), ERROR_INVALID_PARAMETER);

            p.security_information = PROTECTED_DACL_SECURITY_INFORMATION;
            assert_eq!(NsiSetObjectSecurity(&mut p), ERROR_INVALID_PARAMETER);

            p.security_information = 0;
            assert_eq!(NsiGetObjectSecurity(&mut p), ERROR_INVALID_PARAMETER);

            // Null / bogus SD / missing SE_DACL_PRESENT / truncated length on Set.
            p.security_information = DACL_SECURITY_INFORMATION;
            p.security_descriptor = null_mut();
            p.security_descriptor_length = 0;
            assert_eq!(NsiSetObjectSecurity(&mut p), ERROR_INVALID_PARAMETER);

            let bogus = [0xFFu8; 32];
            p.security_descriptor = bogus.as_ptr() as LPVOID;
            p.security_descriptor_length = bogus.len() as DWORD;
            assert_eq!(NsiSetObjectSecurity(&mut p), ERROR_INVALID_PARAMETER);

            let mut no_dacl_sd = [0u8; 40];
            assert_eq!(
                InitializeSecurityDescriptor(no_dacl_sd.as_mut_ptr(), 1),
                TRUE
            );
            p.security_descriptor = no_dacl_sd.as_mut_ptr().cast();
            p.security_descriptor_length = 40;
            assert_eq!(NsiSetObjectSecurity(&mut p), ERROR_INVALID_SECURITY_DESCR);

            p.security_descriptor = valid_sd.as_ptr() as LPVOID;
            p.security_descriptor_length = (valid_sd.len() - 4) as DWORD;
            assert_eq!(NsiSetObjectSecurity(&mut p), ERROR_INVALID_PARAMETER);

            // Standard unprivileged guest token cannot NsiSetObjectSecurity on default SD.
            p.security_descriptor_length = valid_sd.len() as DWORD;
            assert_eq!(NsiSetObjectSecurity(&mut p), ERROR_ACCESS_DENIED);

            // Guard-page & read-only page checks (0x4000 ARM64 page stride).
            let region = VirtualAlloc(
                null_mut(),
                PAGE_STRIDE * 2,
                MEM_COMMIT_RESERVE,
                PAGE_READWRITE,
            )
            .cast::<u8>();
            assert!(!region.is_null());
            let page2 = region.add(PAGE_STRIDE);
            let mut old_prot = 0u32;
            assert_ne!(
                VirtualProtect(page2.cast(), PAGE_STRIDE, PAGE_NOACCESS, &mut old_prot),
                0
            );
            assert_eq!(NsiGetObjectSecurity(page2.sub(16).cast()), ERROR_NOACCESS);
            assert_eq!(NsiSetObjectSecurity(page2.sub(16).cast()), ERROR_NOACCESS);
            p.security_descriptor = page2.cast();
            p.security_descriptor_length = 256;
            assert_eq!(NsiSetObjectSecurity(&mut p), ERROR_NOACCESS);

            assert_ne!(
                VirtualProtect(page2.cast(), PAGE_STRIDE, PAGE_READONLY, &mut old_prot),
                0
            );
            assert_eq!(NsiGetObjectSecurity(page2.cast()), ERROR_NOACCESS);
            p.security_descriptor = page2.cast();
            p.security_descriptor_length = 512;
            assert_eq!(NsiGetObjectSecurity(&mut p), ERROR_NOACCESS);
            assert_ne!(VirtualFree(region.cast(), 0, MEM_RELEASE), 0);

            // Overlapping output buffer with params struct is rejected on Get.
            let mut buf = [0u8; 256];
            let p_ov = buf.as_mut_ptr().cast::<NsiObjectSecurityParams>();
            p_ov.write_unaligned(NsiObjectSecurityParams {
                module_handle: 0,
                _pad0: 0,
                module_id: &NPI_MS_IPV4_MODULEID,
                object_index: NSI_IP_COMPARTMENT_TABLE,
                _pad1: 0,
                security_information: DACL_SECURITY_INFORMATION,
                _pad2: 0,
                security_descriptor: buf.as_mut_ptr().add(16).cast(),
                security_descriptor_length: 240,
                _pad3: 0,
            });
            assert_eq!(NsiGetObjectSecurity(p_ov), ERROR_INVALID_PARAMETER);
        }
    }

    #[test]
    fn object_security_roundtrip_and_live_dacl_enforcement_on_persistent_tables() {
        let _guard_v4 =
            ResetObjectSecurityGuard::new(NsiModuleKind::Ipv4, NSI_IP_COMPARTMENT_TABLE);
        let _guard_v6 =
            ResetObjectSecurityGuard::new(NsiModuleKind::Ipv6, NSI_IP_COMPARTMENT_TABLE);

        let key: u32 = 0x7d21_5001;
        let rw = [0x42u8; 16];
        let mask = [0xFFu8; 16];
        let v4_subkey = format!(
            "{NSI_REG_ROOT}\\{}\\{NSI_IP_COMPARTMENT_TABLE}",
            format_guid(&NPI_MS_IPV4_MODULEID.guid)
        );

        struct CleanupValue(String, String);
        impl Drop for CleanupValue {
            fn drop(&mut self) {
                unsafe {
                    let sub_w = to_wide_z(&self.0);
                    let val_w = to_wide_z(&self.1);
                    let mut hkey: HANDLE = null_mut();
                    if RegOpenKeyExW(HKEY_LOCAL_MACHINE, sub_w.as_ptr(), 0, 0x0002, &mut hkey)
                        == ERROR_SUCCESS
                    {
                        let _g = RegKeyGuard(hkey);
                        let _ = RegDeleteValueW(hkey, val_w.as_ptr());
                    }
                }
            }
        }
        let _cleanup_val = CleanupValue(v4_subkey.clone(), "0150217d".to_string());

        unsafe {
            // 1. Default SD: unprivileged guest can query SD (odd-aligned params & buffer),
            //    cannot SetObjectSecurity, and cannot write persistent parameters.
            let mut raw_params = [0xA5u8; size_of::<NsiObjectSecurityParams>() + 2];
            let p_odd = raw_params
                .as_mut_ptr()
                .add(1)
                .cast::<NsiObjectSecurityParams>();
            p_odd.write_unaligned(NsiObjectSecurityParams {
                module_handle: 0,
                _pad0: 0,
                module_id: &NPI_MS_IPV4_MODULEID,
                object_index: NSI_IP_COMPARTMENT_TABLE,
                _pad1: 0,
                security_information: OWNER_SECURITY_INFORMATION
                    | GROUP_SECURITY_INFORMATION
                    | DACL_SECURITY_INFORMATION,
                _pad2: 0,
                security_descriptor: null_mut(),
                security_descriptor_length: 0,
                _pad3: 0,
            });
            assert_eq!(NsiGetObjectSecurity(p_odd), ERROR_INSUFFICIENT_BUFFER);
            let needed = p_odd.read_unaligned().security_descriptor_length as usize;
            assert!(needed >= 40);

            let mut sd_raw = vec![0x5Au8; needed + 2];
            let mut req = p_odd.read_unaligned();
            req.security_descriptor = sd_raw.as_mut_ptr().add(1).cast();
            req.security_descriptor_length = needed as DWORD;
            p_odd.write_unaligned(req);
            assert_eq!(NsiGetObjectSecurity(p_odd), ERROR_SUCCESS);
            assert_eq!(
                (raw_params[0], raw_params[raw_params.len() - 1]),
                (0xA5, 0xA5)
            );
            assert_eq!((sd_raw[0], sd_raw[needed + 1]), (0x5A, 0x5A));
            assert_eq!(IsValidSecurityDescriptor(sd_raw.as_ptr().add(1)), TRUE);

            let mut owner_ptr: *mut u8 = null_mut();
            let mut owner_def: BOOL = FALSE;
            assert_eq!(
                GetSecurityDescriptorOwner(sd_raw.as_ptr().add(1), &mut owner_ptr, &mut owner_def,),
                TRUE
            );
            let sys_sid = build_well_known_sid(5, &[18]);
            assert_eq!(
                std::slice::from_raw_parts(owner_ptr, sys_sid.len()),
                sys_sid.as_slice()
            );

            assert_eq!(
                NsiSetAllPersistentParametersWithMask(
                    2,
                    &NPI_MS_IPV4_MODULEID,
                    NSI_IP_COMPARTMENT_TABLE,
                    (&key as *const u32).cast(),
                    4,
                    rw.as_ptr().cast(),
                    mask.as_ptr().cast(),
                    16,
                ),
                ERROR_ACCESS_DENIED
            );

            // 2. Admin sets an ABSOLUTE SD with SecurityInformation == 0 (defaults to DACL)
            //    granting KEY_READ|KEY_WRITE (0x2001F, no DELETE) to Everyone + ALL to Admins.
            {
                let _admin = crate::advapi32::test_admin_token();
                let mut abs_sd = [0u8; 40];
                assert_eq!(InitializeSecurityDescriptor(abs_sd.as_mut_ptr(), 1), TRUE);
                let mut acl = [0u8; 128];
                assert_eq!(InitializeAcl(acl.as_mut_ptr(), acl.len() as u32, 2), TRUE);
                let wd = build_well_known_sid(1, &[0]);
                let ba = build_well_known_sid(5, &[32, 544]);
                assert_eq!(
                    AddAccessAllowedAce(acl.as_mut_ptr(), 2, NSI_ACCESS_WRITE, wd.as_ptr()),
                    TRUE
                );
                assert_eq!(
                    AddAccessAllowedAce(acl.as_mut_ptr(), 2, 0x000F_003F, ba.as_ptr()),
                    TRUE
                );
                assert_eq!(
                    SetSecurityDescriptorDacl(abs_sd.as_mut_ptr(), TRUE, acl.as_ptr(), FALSE),
                    TRUE
                );
                let mut set_p = NsiObjectSecurityParams {
                    module_handle: 0,
                    _pad0: 0,
                    module_id: &NPI_MS_IPV4_MODULEID,
                    object_index: NSI_IP_COMPARTMENT_TABLE,
                    _pad1: 0,
                    security_information: 0, // verified netio.sys default -> DACL
                    _pad2: 0,
                    security_descriptor: abs_sd.as_mut_ptr().cast(),
                    security_descriptor_length: 0,
                    _pad3: 0,
                };
                assert_eq!(NsiSetObjectSecurity(&mut set_p), ERROR_SUCCESS);
            }

            // 3. Unprivileged guest NOW succeeds creating/reading persistent row,
            //    while NSI_SET_RESET (needs DELETE 0x3001F) still fails ERROR_ACCESS_DENIED!
            assert_eq!(
                NsiSetAllPersistentParametersWithMask(
                    2, // NSI_SET_CREATE_OR_SET
                    &NPI_MS_IPV4_MODULEID,
                    NSI_IP_COMPARTMENT_TABLE,
                    (&key as *const u32).cast(),
                    4,
                    rw.as_ptr().cast(),
                    mask.as_ptr().cast(),
                    16,
                ),
                ERROR_SUCCESS
            );
            let mut got_rw = [0u8; 16];
            let mut got_mask = [0u8; 16];
            assert_eq!(
                NsiGetAllPersistentParametersWithMask(
                    &NPI_MS_IPV4_MODULEID,
                    NSI_IP_COMPARTMENT_TABLE,
                    (&key as *const u32).cast(),
                    4,
                    got_rw.as_mut_ptr().cast(),
                    got_mask.as_mut_ptr().cast(),
                    16,
                ),
                ERROR_SUCCESS
            );
            assert_eq!(got_rw, rw);
            assert_eq!(got_mask, mask);

            assert_eq!(
                NsiSetAllPersistentParametersWithMask(
                    4, // NSI_SET_RESET requires DELETE (0x3001F)
                    &NPI_MS_IPV4_MODULEID,
                    NSI_IP_COMPARTMENT_TABLE,
                    (&key as *const u32).cast(),
                    4,
                    null(),
                    mask.as_ptr().cast(),
                    16,
                ),
                ERROR_ACCESS_DENIED
            );

            // 4. Admin grants DELETE too + sets PROTECTED_DACL -> guest RESET succeeds!
            {
                let _admin = crate::advapi32::test_admin_token();
                let sd_reset = sddl_to_sd("D:(A;;0xF003F;;;BA)(A;;0x3001F;;;WD)");
                let mut set_p = NsiObjectSecurityParams {
                    module_handle: 0,
                    _pad0: 0,
                    module_id: &NPI_MS_IPV4_MODULEID,
                    object_index: NSI_IP_COMPARTMENT_TABLE,
                    _pad1: 0,
                    security_information: DACL_SECURITY_INFORMATION
                        | PROTECTED_DACL_SECURITY_INFORMATION,
                    _pad2: 0,
                    security_descriptor: sd_reset.as_ptr() as LPVOID,
                    security_descriptor_length: sd_reset.len() as DWORD,
                    _pad3: 0,
                };
                assert_eq!(NsiSetObjectSecurity(&mut set_p), ERROR_SUCCESS);

                // Verify SE_DACL_PROTECTED persisted on NsiGetObjectSecurity.
                let mut qbuf = [0u8; 256];
                let mut qp = NsiObjectSecurityParams {
                    module_handle: 0,
                    _pad0: 0,
                    module_id: &NPI_MS_IPV4_MODULEID,
                    object_index: NSI_IP_COMPARTMENT_TABLE,
                    _pad1: 0,
                    security_information: DACL_SECURITY_INFORMATION,
                    _pad2: 0,
                    security_descriptor: qbuf.as_mut_ptr().cast(),
                    security_descriptor_length: qbuf.len() as DWORD,
                    _pad3: 0,
                };
                assert_eq!(NsiGetObjectSecurity(&mut qp), ERROR_SUCCESS);
                let mut ctrl = 0u16;
                let mut rev = 0u32;
                assert_eq!(
                    GetSecurityDescriptorControl(qbuf.as_ptr(), &mut ctrl, &mut rev),
                    TRUE
                );
                assert_ne!(ctrl & SE_DACL_PROTECTED, 0);
                let mut present = FALSE;
                let mut defaulted = FALSE;
                let mut dacl_ptr: *mut u8 = null_mut();
                assert_eq!(
                    GetSecurityDescriptorDacl(
                        qbuf.as_ptr(),
                        &mut present,
                        &mut dacl_ptr,
                        &mut defaulted,
                    ),
                    TRUE
                );
                assert_eq!(present, TRUE);
                assert!(!dacl_ptr.is_null());
            }

            assert_eq!(
                NsiSetAllPersistentParametersWithMask(
                    4, // NSI_SET_RESET
                    &NPI_MS_IPV4_MODULEID,
                    NSI_IP_COMPARTMENT_TABLE,
                    (&key as *const u32).cast(),
                    4,
                    null(),
                    mask.as_ptr().cast(),
                    16,
                ),
                ERROR_SUCCESS
            );

            // 5. Admin sets empty DACL (D:) on IPv4 compartment -> guest denied on ALL
            //    persistent read/enum/alloc and GetObjectSecurity, while IPv6 stays unaffected!
            {
                let _admin = crate::advapi32::test_admin_token();
                let deny_sd = sddl_to_sd("D:(A;;0xF003F;;;BA)");
                let mut set_p = NsiObjectSecurityParams {
                    module_handle: 0,
                    _pad0: 0,
                    module_id: &NPI_MS_IPV4_MODULEID,
                    object_index: NSI_IP_COMPARTMENT_TABLE,
                    _pad1: 0,
                    security_information: DACL_SECURITY_INFORMATION,
                    _pad2: 0,
                    security_descriptor: deny_sd.as_ptr() as LPVOID,
                    security_descriptor_length: deny_sd.len() as DWORD,
                    _pad3: 0,
                };
                assert_eq!(NsiSetObjectSecurity(&mut set_p), ERROR_SUCCESS);
            }

            assert_eq!(
                NsiGetAllPersistentParametersWithMask(
                    &NPI_MS_IPV4_MODULEID,
                    NSI_IP_COMPARTMENT_TABLE,
                    (&key as *const u32).cast(),
                    4,
                    null_mut(),
                    null_mut(),
                    0,
                ),
                ERROR_ACCESS_DENIED
            );
            let mut cnt = 99u32;
            assert_eq!(
                NsiEnumerateObjectsAllPersistentParametersWithMask(
                    1,
                    &NPI_MS_IPV4_MODULEID,
                    NSI_IP_COMPARTMENT_TABLE,
                    null_mut(),
                    0,
                    null_mut(),
                    null_mut(),
                    0,
                    &mut cnt,
                ),
                ERROR_ACCESS_DENIED
            );
            assert_eq!(cnt, 99);
            let mut k_tbl: LPVOID = null_mut();
            assert_eq!(
                NsiAllocateAndGetPersistentDataWithMaskTable(
                    &NPI_MS_IPV4_MODULEID,
                    NSI_IP_COMPARTMENT_TABLE,
                    &mut k_tbl,
                    4,
                    null_mut(),
                    null_mut(),
                    0,
                    &mut cnt,
                ),
                ERROR_ACCESS_DENIED
            );
            assert!(k_tbl.is_null());

            let mut qp = NsiObjectSecurityParams {
                module_handle: 0,
                _pad0: 0,
                module_id: &NPI_MS_IPV4_MODULEID,
                object_index: NSI_IP_COMPARTMENT_TABLE,
                _pad1: 0,
                security_information: DACL_SECURITY_INFORMATION,
                _pad2: 0,
                security_descriptor: null_mut(),
                security_descriptor_length: 0,
                _pad3: 0,
            };
            assert_eq!(NsiGetObjectSecurity(&mut qp), ERROR_ACCESS_DENIED);

            // Unrelated IPv6 compartment remains readable.
            let mut v6_k: LPVOID = null_mut();
            let mut v6_cnt = 77u32;
            assert_eq!(
                NsiAllocateAndGetPersistentDataWithMaskTable(
                    &NPI_MS_IPV6_MODULEID,
                    NSI_IP_COMPARTMENT_TABLE,
                    &mut v6_k,
                    4,
                    null_mut(),
                    null_mut(),
                    0,
                    &mut v6_cnt,
                ),
                ERROR_SUCCESS
            );
            NsiFreePersistentDataWithMaskTable(v6_k, null_mut(), null_mut());
        }
    }

    #[test]
    fn registry_key_security_interop_and_deletion_invalidates_override() {
        let _guard = ResetObjectSecurityGuard::new(NsiModuleKind::Ipv6, NSI_IP_INTERFACE_TABLE);
        let subkey = format!(
            "{NSI_REG_ROOT}\\{}\\{NSI_IP_INTERFACE_TABLE}",
            format_guid(&NPI_MS_IPV6_MODULEID.guid)
        );
        let subkey_w = to_wide_z(&subkey);

        struct CleanupKey(Vec<u16>);
        impl Drop for CleanupKey {
            fn drop(&mut self) {
                unsafe {
                    let _ = RegDeleteKeyW(HKEY_LOCAL_MACHINE, self.0.as_ptr());
                }
            }
        }
        let _cleanup = CleanupKey(subkey_w.clone());

        unsafe {
            let mut hkey: HANDLE = null_mut();
            assert_eq!(
                RegCreateKeyExW(
                    HKEY_LOCAL_MACHINE,
                    subkey_w.as_ptr(),
                    0,
                    null_mut(),
                    0,
                    0x000F_003F,
                    null_mut(),
                    &mut hkey,
                    null_mut(),
                ),
                ERROR_SUCCESS
            );
            let _kh = RegKeyGuard(hkey);

            // Configure HKLM\...\Control\Nsi\{ipv6}\7 with WRITE_DAC for BUILTIN\Users.
            let grant_sd = sddl_to_sd("D:(A;;0xF003F;;;BU)");
            assert_eq!(
                RegSetKeySecurity(hkey, DACL_SECURITY_INFORMATION, grant_sd.as_ptr()),
                ERROR_SUCCESS
            );

            // Unprivileged guest now holds WRITE_DAC via the NSI registry key and can
            // tighten the object via NsiSetObjectSecurity (denying KEY_READ bits 0x19
            // while keeping READ_CONTROL|WRITE_DAC 0x60000 via OW).
            let deny_read = sddl_to_sd("D:(D;;0x19;;;WD)(A;;0x60019;;;WD)(A;;0x60000;;;OW)");
            let mut sp = NsiObjectSecurityParams {
                module_handle: 0,
                _pad0: 0,
                module_id: &NPI_MS_IPV6_MODULEID,
                object_index: NSI_IP_INTERFACE_TABLE,
                _pad1: 0,
                security_information: DACL_SECURITY_INFORMATION,
                _pad2: 0,
                security_descriptor: deny_read.as_ptr() as LPVOID,
                security_descriptor_length: deny_read.len() as DWORD,
                _pad3: 0,
            };
            assert_eq!(NsiSetObjectSecurity(&mut sp), ERROR_SUCCESS);
            assert_eq!(
                check_read(NsiModuleKind::Ipv6, NSI_IP_INTERFACE_TABLE),
                Err(ERROR_ACCESS_DENIED)
            );

            // Recreating a key with the same descriptor must not carry over
            // an override from the prior instance, even without an intervening read.
            drop(_kh);
            assert_eq!(
                RegDeleteKeyW(HKEY_LOCAL_MACHINE, subkey_w.as_ptr()),
                ERROR_SUCCESS
            );
            let mut replacement = null_mut();
            assert_eq!(
                RegCreateKeyExW(
                    HKEY_LOCAL_MACHINE,
                    subkey_w.as_ptr(),
                    0,
                    null_mut(),
                    0,
                    0x000F_003F,
                    null_mut(),
                    &mut replacement,
                    null_mut(),
                ),
                ERROR_SUCCESS
            );
            let replacement = RegKeyGuard(replacement);
            assert_eq!(
                RegSetKeySecurity(replacement.0, DACL_SECURITY_INFORMATION, grant_sd.as_ptr()),
                ERROR_SUCCESS
            );
            assert_eq!(
                check_read(NsiModuleKind::Ipv6, NSI_IP_INTERFACE_TABLE),
                Ok(())
            );
            assert_eq!(NsiSetObjectSecurity(&mut sp), ERROR_SUCCESS);
            drop(replacement);
            assert_eq!(
                RegDeleteKeyW(HKEY_LOCAL_MACHINE, subkey_w.as_ptr()),
                ERROR_SUCCESS
            );
            assert_eq!(
                check_read(NsiModuleKind::Ipv6, NSI_IP_INTERFACE_TABLE),
                Ok(())
            );
            assert_eq!(NsiSetObjectSecurity(&mut sp), ERROR_ACCESS_DENIED);
        }
    }
}
